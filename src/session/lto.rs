// src/lto.rs - 跨翻译单元 LTO 摘要容器
//
// 设计边界：维护 `.llvm.lto` 文本摘要（defined/referenced/size），供：
//   1) `link.rs` 在 `ld -r --gc-sections` 后做 dead symbol 诊断与 objcopy strip
//   2) 外部工具（如 GCC ld）探测 LTO 信息
//   3) `-r` 合并路径跨 TU 保留 LTO 元数据
//
// 注意：`.llvm.lto` 与 `.dcc.lto` (DBC 位码) 并存，两者职责不同：
//   - `.llvm.lto`: 文本摘要，兼容外部工具和 ld -r 合并
//   - `.dcc.lto`: DBC 位码，供自研链接器做 IR 级跨 TU 优化
//
// 不做 IR/bitcode 级跨 TU 内联、常量传播或全局 DCE（那是 .dcc.lto 的职责）。

use std::collections::{HashMap, HashSet};

/// Current `.llvm.lto` summary payload version.
const LTO_SUMMARY_MAGIC: &[u8; 8] = b"DCC_LTO\0";
/// v2 增加 `@R`/`@J`/`@C` 记录（调用边、jump function、虚拟 clone）；
/// v1 载荷仍可读，缺失的字段按「未知」处理。
const LTO_SUMMARY_VERSION: u8 = 2;

/// GCC jump function 的最小可用形态：形参 `param` 在全程序所有调用点都是 `value`。
/// 只记**精确可判**的常量；拿不准就不记（WPA 的结论只会更保守）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JumpFunction {
    pub param: u32,
    pub value: i128,
}

/// WPA 生成的虚拟 clone：原函数 `origin` 的一个特化版本，形参表中的若干位固化为常量。
/// `symbol` 是 LTRANS 阶段才会用到的名字；WPA 本身不读函数体。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VirtualClone {
    pub symbol: String,
    pub origin: String,
    pub const_args: Vec<(u32, i128)>,
}

/// 单个函数在 LTO 阶段的摘要。
#[derive(Debug, Clone, Default)]
pub struct FunctionSummary {
    pub name: String,
    pub defined: bool,
    pub referenced: bool,
    pub size_hint: u64,
    /// 直接被调函数名（WPA 建调用图用；按名字排序去重）。
    pub callees: Vec<String>,
    /// 常量返回 jump function：函数所有 `return` 都返回该字面量。
    pub return_const: Option<i128>,
    /// 形参常量 jump function。
    pub jumps: Vec<JumpFunction>,
    /// WPA 产出的虚拟 clone（未运行 WPA 时为空）。
    pub clones: Vec<VirtualClone>,
}

/// 单个 TU 的 LTO 摘要块。
#[derive(Debug, Clone, Default)]
pub struct LtoUnit {
    pub path: String,
    pub functions: HashMap<String, FunctionSummary>,
}

/// 从函数列表构建 TU 摘要。
pub fn build_unit(path: &str, functions: &[(&str, u64, bool)]) -> LtoUnit {
    let mut unit = LtoUnit {
        path: path.to_string(),
        ..Default::default()
    };
    for (name, size, defined) in functions {
        unit.functions.insert(
            (*name).to_string(),
            FunctionSummary {
                name: (*name).to_string(),
                defined: *defined,
                referenced: !defined,
                size_hint: *size,
                ..Default::default()
            },
        );
    }
    unit
}

/// 带 jump function / 调用边的摘要构建（`.dcc.lto` 序列化侧调用）。
pub fn build_unit_with_ipa(
    path: &str,
    functions: &[(&str, u64, bool)],
    callees: &[(&str, Vec<String>)],
    jumps: &[(&str, Vec<JumpFunction>)],
    return_consts: &[(&str, i128)],
) -> LtoUnit {
    let mut unit = build_unit(path, functions);
    for (name, cs) in callees {
        if let Some(s) = unit.functions.get_mut(*name) {
            let mut v = cs.clone();
            v.sort();
            v.dedup();
            s.callees = v;
        }
    }
    for (name, js) in jumps {
        if let Some(s) = unit.functions.get_mut(*name) {
            s.jumps = js.clone();
        }
    }
    for (name, v) in return_consts {
        if let Some(s) = unit.functions.get_mut(*name) {
            s.return_const = Some(*v);
        }
    }
    unit
}

/// 解析/合并 LTO 摘要。
pub fn merge_units(mut units: Vec<LtoUnit>) -> LtoUnit {
    let mut merged = LtoUnit::default();
    for unit in units.drain(..) {
        for (name, summary) in unit.functions {
            merged
                .functions
                .entry(name)
                .and_modify(|existing| {
                    existing.defined |= summary.defined;
                    existing.referenced |= summary.referenced;
                    if summary.size_hint > existing.size_hint {
                        existing.size_hint = summary.size_hint;
                    }
                    for c in &summary.callees {
                        if !existing.callees.contains(c) {
                            existing.callees.push(c.clone());
                        }
                    }
                    for j in &summary.jumps {
                        if !existing.jumps.contains(j) {
                            existing.jumps.push(j.clone());
                        }
                    }
                    if existing.return_const.is_none() {
                        existing.return_const = summary.return_const;
                    }
                    for c in &summary.clones {
                        if !existing.clones.iter().any(|x| x.symbol == c.symbol) {
                            existing.clones.push(c.clone());
                        }
                    }
                })
                .or_insert(summary);
        }
    }
    merged
}

pub fn is_lto_enabled(args: &[String]) -> bool {
    args.iter().any(|a| a == "-flto" || a.starts_with("-flto="))
}

/// 将 LTO 摘要序列化为链接器可消费的节载荷（逐行文本，`@` 开头为扩展记录）。
///
/// 主表：`name:size:defined:referenced`
/// 扩展：`@R:caller:callee`、`@J:fn:param:value`、`@C:symbol:origin:p=v,…`
pub fn serialize_summary(unit: &LtoUnit) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(LTO_SUMMARY_MAGIC);
    out.push(LTO_SUMMARY_VERSION);
    out.extend_from_slice(unit.path.as_bytes());
    out.push(0);
    let mut names: Vec<&String> = unit.functions.keys().collect();
    names.sort();
    for name in &names {
        let s = &unit.functions[*name];
        out.extend_from_slice(
            format!("{}:{}:{}:{}\n", name, s.size_hint, s.defined as u8, s.referenced as u8)
                .as_bytes(),
        );
    }
    for name in &names {
        let s = &unit.functions[*name];
        for callee in &s.callees {
            out.extend_from_slice(format!("@R:{}:{}\n", name, callee).as_bytes());
        }
        for j in &s.jumps {
            out.extend_from_slice(format!("@J:{}:{}:{}\n", name, j.param, j.value).as_bytes());
        }
        if let Some(v) = s.return_const {
            out.extend_from_slice(format!("@J:{}:r:{}\n", name, v).as_bytes());
        }
        for c in &s.clones {
            let args = c
                .const_args
                .iter()
                .map(|(p, v)| format!("{}={}", p, v))
                .collect::<Vec<_>>()
                .join(",");
            out.extend_from_slice(format!("@C:{}:{}:{}\n", c.symbol, c.origin, args).as_bytes());
        }
    }
    out
}

/// 从 `.llvm.lto` / `.dcc.lto` 节载荷解析摘要（供链接器探测）。
/// v1 与 v2 都接受：v1 没有 `referenced` 与扩展记录，按旧口径推导。
pub fn parse_summary(data: &[u8]) -> Option<LtoUnit> {
    if !data.starts_with(LTO_SUMMARY_MAGIC) {
        return None;
    }
    let version = *data.get(8)?;
    if version == 0 || version > LTO_SUMMARY_VERSION {
        return None;
    }
    let rest = &data[9..];
    let nul = rest.iter().position(|&b| b == 0)?;
    let path = String::from_utf8_lossy(&rest[..nul]).to_string();
    let mut unit = LtoUnit {
        path,
        ..Default::default()
    };
    let body = std::str::from_utf8(&rest[nul + 1..]).ok()?;
    for line in body.lines() {
        if line.is_empty() {
            continue;
        }
        if let Some(rec) = line.strip_prefix("@R:") {
            let mut it = rec.split(':');
            let caller = it.next()?.to_string();
            let callee = it.next()?.to_string();
            if let Some(s) = unit.functions.get_mut(&caller) {
                if !s.callees.contains(&callee) {
                    s.callees.push(callee);
                }
            }
            continue;
        }
        if let Some(rec) = line.strip_prefix("@J:") {
            let mut it = rec.split(':');
            let name = it.next()?.to_string();
            let param = it.next()?;
            let value: i128 = it.next()?.parse().ok()?;
            if let Some(s) = unit.functions.get_mut(&name) {
                if param == "r" {
                    s.return_const = Some(value);
                } else {
                    s.jumps.push(JumpFunction {
                        param: param.parse().ok()?,
                        value,
                    });
                }
            }
            continue;
        }
        if let Some(rec) = line.strip_prefix("@C:") {
            let mut it = rec.split(':');
            let symbol = it.next()?.to_string();
            let origin = it.next()?.to_string();
            let mut const_args = Vec::new();
            for pair in it.next()?.split(',') {
                if pair.is_empty() {
                    continue;
                }
                let mut kv = pair.split('=');
                const_args.push((kv.next()?.parse().ok()?, kv.next()?.parse().ok()?));
            }
            if let Some(s) = unit.functions.get_mut(&origin) {
                s.clones.push(VirtualClone {
                    symbol,
                    origin: origin.clone(),
                    const_args,
                });
            }
            continue;
        }
        let mut parts = line.split(':');
        let name = parts.next()?.to_string();
        let size: u64 = parts.next()?.parse().ok()?;
        let defined: u8 = parts.next()?.parse().ok()?;
        let referenced = if version >= 2 {
            parts.next()?.parse().ok()?
        } else {
            1 - defined
        };
        unit.functions.insert(
            name.clone(),
            FunctionSummary {
                name,
                defined: defined != 0,
                referenced: referenced != 0,
                size_hint: size,
                ..Default::default()
            },
        );
    }
    Some(unit)
}

/// 从单个 ET_REL 目标文件提取 `.llvm.lto` 摘要。
pub fn extract_from_object(elf: &[u8]) -> Option<LtoUnit> {
    let data = crate::codegen::shared::elf::read_section_data(elf, ".llvm.lto")?;
    parse_summary(&data)
}

/// 合并多个目标文件的 LTO 摘要（链接器入口）。
pub fn collect_from_objects(objects: &[&[u8]]) -> LtoUnit {
    let units: Vec<LtoUnit> = objects
        .iter()
        .filter_map(|obj| extract_from_object(obj))
        .collect();
    merge_units(units)
}

/// 为 `ld -r --gc-sections` 选取保留根符号（须为已定义；优先 referenced）。
pub fn gc_sections_root(merged: &LtoUnit, dead: &[String]) -> Option<String> {
    let is_dead = |name: &str| dead.iter().any(|d| d == name);
    merged
        .functions
        .values()
        .find(|s| s.defined && s.referenced && !is_dead(&s.name))
        .or_else(|| {
            merged
                .functions
                .values()
                .find(|s| s.defined && s.referenced)
        })
        .or_else(|| {
            merged
                .functions
                .values()
                .find(|s| s.defined && !is_dead(&s.name))
        })
        .or_else(|| merged.functions.values().find(|s| s.defined))
        .map(|s| s.name.clone())
}

/// 在合并摘要上标记跨 TU 引用，返回可安全丢弃的本地定义符号。
pub fn dead_local_functions(merged: &LtoUnit) -> Vec<String> {
    merged
        .functions
        .values()
        .filter(|s| s.defined && !s.referenced && s.size_hint > 0)
        .map(|s| s.name.clone())
        .collect()
}

/// 根据输入目标文件的重定位表，将引用的符号标记为 referenced。
pub fn mark_references_from_objects(merged: &mut LtoUnit, objects: &[&[u8]]) {
    for obj in objects {
        for name in crate::codegen::shared::elf::referenced_symbol_names(obj) {
            if let Some(summary) = merged.functions.get_mut(&name) {
                summary.referenced = true;
            } else {
                merged.functions.insert(
                    name.clone(),
                    FunctionSummary {
                        name: name.clone(),
                        defined: false,
                        referenced: true,
                        size_hint: 0,
                        ..Default::default()
                    },
                );
            }
        }
    }
}

// ─────────────────────────── WPA / LTRANS 边界 ───────────────────────────
//
// WPA (Whole Program Analysis) 只看摘要：调用图、jump function、虚拟 clone 都从
// `FunctionSummary` 算，**绝不反序列化函数体**。LTRANS 才按 `WpaPlan` 读数并落地。
// 这就是 GCC 的 WPA/LTRANS 分界；把它写成类型边界，调用方就没法「顺手」在 WPA 里
// 遍历 body（以前 `run_cross_tu_lto_with_config` 就是顺序全量扫函数体）。

/// 全程序摘要视图（由若干 TU 的摘要合并而来，不含函数体）。
#[derive(Debug, Clone, Default)]
pub struct WpaSummary {
    pub functions: HashMap<String, FunctionSummary>,
    /// 调用者 -> 被调者（已排序去重）。
    pub call_graph: HashMap<String, Vec<String>>,
}

/// WPA 给 LTRANS 的计划。
#[derive(Debug, Clone, Default)]
pub struct WpaPlan {
    /// 从入口可达的函数（LTRANS 只需读这些函数体）。
    pub live: HashSet<String>,
    /// 定义但不可达的函数（LTRANS 可以整段跳过）。
    pub dead: Vec<String>,
    /// WPA 生成的虚拟 clone；LTRANS 落地时才给它们造函数体。
    pub clones: Vec<VirtualClone>,
    /// 原函数名 -> 虚拟 clone 符号名（调用点重定向表）。
    pub clone_targets: HashMap<String, String>,
}

/// 只从摘要构建全程序视图。输入可以是 `.llvm.lto` 文本摘要，也可以是
/// `.dcc.lto` 的摘要前缀（见 `lto_bitcode::deserialize_summaries`）。
pub fn build_wpa(units: Vec<LtoUnit>) -> WpaSummary {
    let merged = merge_units(units);
    let mut call_graph: HashMap<String, Vec<String>> = HashMap::new();
    for (name, s) in &merged.functions {
        let mut cs = s.callees.clone();
        cs.sort();
        cs.dedup();
        call_graph.insert(name.clone(), cs);
    }
    WpaSummary {
        functions: merged.functions,
        call_graph,
    }
}

/// WPA 主入口：可达性 + jump function 驱动的虚拟 clone 生成。
///
/// `roots` 是外部可见入口（链接脚本入口、导出的全局符号等）。调用者不可见但
/// 被可达函数调用的函数会经调用图传递可达；其余定义记为 dead。
pub fn plan(wpa: &WpaSummary, roots: &[String]) -> WpaPlan {
    let mut live: HashSet<String> = HashSet::new();
    let mut work: Vec<String> = roots.to_vec();
    while let Some(name) = work.pop() {
        if !live.insert(name.clone()) {
            continue;
        }
        if let Some(callees) = wpa.call_graph.get(&name) {
            for c in callees {
                if !live.contains(c) {
                    work.push(c.clone());
                }
            }
        }
    }
    // 没有摘要的调用边仍可能是真函数：WPA 的 dead 只收「有定义且确实不可达」。
    let mut dead: Vec<String> = wpa
        .functions
        .values()
        .filter(|s| s.defined && !live.contains(&s.name))
        .map(|s| s.name.clone())
        .collect();
    dead.sort();

    let mut clones = Vec::new();
    let mut clone_targets = HashMap::new();
    for (name, s) in &wpa.functions {
        if s.jumps.is_empty() {
            continue;
        }
        let mut args: Vec<(u32, i128)> = s.jumps.iter().map(|j| (j.param, j.value)).collect();
        args.sort();
        let symbol = format!("{}.__dcc_clone", name);
        clones.push(VirtualClone {
            symbol: symbol.clone(),
            origin: name.clone(),
            const_args: args,
        });
        clone_targets.insert(name.clone(), symbol);
    }
    WpaPlan {
        live,
        dead,
        clones,
        clone_targets,
    }
}

/// 判定一个 TU 是否值得进入 LTRANS：只有它定义了 live 函数时才需要读函数体。
pub fn module_needed(unit: &LtoUnit, plan: &WpaPlan) -> bool {
    unit.functions
        .values()
        .any(|s| s.defined && plan.live.contains(&s.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_and_parse_roundtrip() {
        let unit = build_unit("foo.c", &[("bar", 64, true), ("baz", 0, false)]);
        let data = serialize_summary(&unit);
        assert_eq!(&data[..8], LTO_SUMMARY_MAGIC);
        assert_eq!(data[8], LTO_SUMMARY_VERSION);
        let parsed = parse_summary(&data).expect("parse LTO summary");
        assert_eq!(parsed.path, "foo.c");
        assert!(parsed.functions["bar"].defined);
        assert!(!parsed.functions["baz"].defined);
    }

    #[test]
    fn parse_summary_rejects_unsupported_version() {
        let unit = build_unit("foo.c", &[("bar", 64, true)]);
        let mut data = serialize_summary(&unit);
        data[8] = LTO_SUMMARY_VERSION + 1;
        assert!(parse_summary(&data).is_none());
    }

    #[test]
    fn merge_units_unions_functions() {
        let a = build_unit("a.c", &[("f", 10, true)]);
        let b = build_unit("b.c", &[("g", 20, true)]);
        let merged = merge_units(vec![a, b]);
        assert_eq!(merged.functions.len(), 2);
        assert!(merged.functions.contains_key("f"));
        assert!(merged.functions.contains_key("g"));
    }

    #[test]
    fn extract_from_elf_section() {
        use crate::codegen::shared::elf::{self, ElfSection, SHT_PROGBITS};
        let unit = build_unit("unit.c", &[("entry", 48, true)]);
        let payload = serialize_summary(&unit);
        let obj = elf::build_elf_rel_x86_64(
            &[0xc3],
            &[],
            &[],
            0,
            &[],
            0,
            1,
            1,
            1,
            8,
            8,
            &[],
            &[],
            &[ElfSection {
                name: ".llvm.lto".to_string(),
                data: payload,
                ty: SHT_PROGBITS,
                flags: 0,
                align: 1,
                group_name: None,
            }],
            &[],
            &[],
            &[], // comdat_groups
        );
        let parsed = extract_from_object(&obj).expect("extract LTO from ELF");
        assert_eq!(parsed.path, "unit.c");
        assert_eq!(parsed.functions["entry"].size_hint, 48);
    }

    #[test]
    fn dead_local_excludes_referenced() {
        let mut merged = build_unit("a.c", &[("used", 10, true), ("unused", 20, true)]);
        merged.functions.get_mut("used").unwrap().referenced = true;
        let dead = dead_local_functions(&merged);
        assert_eq!(dead, vec!["unused".to_string()]);
    }

    #[test]
    fn gc_sections_root_prefers_referenced() {
        let mut merged = build_unit("a.c", &[("used", 10, true), ("unused", 20, true)]);
        merged.functions.get_mut("used").unwrap().referenced = true;
        let dead = dead_local_functions(&merged);
        assert_eq!(gc_sections_root(&merged, &dead).as_deref(), Some("used"));
    }

    #[test]
    fn gc_sections_root_fallback_when_all_dead() {
        let merged = build_unit("a.c", &[("foo", 10, true), ("bar", 20, true)]);
        let dead = dead_local_functions(&merged);
        assert!(dead.contains(&"foo".to_string()));
        assert!(gc_sections_root(&merged, &dead).is_some());
    }

    #[test]
    fn summary_roundtrip_carries_jump_functions_and_clones() {
        let mut unit = build_unit_with_ipa(
            "ipa.c",
            &[("callee", 32, true), ("caller", 64, true)],
            &[("caller", vec!["callee".to_string()])],
            &[("callee", vec![JumpFunction { param: 0, value: 7 }])],
            &[("callee", 42)],
        );
        unit.functions
            .get_mut("callee")
            .unwrap()
            .clones
            .push(VirtualClone {
                symbol: "callee.__dcc_clone".to_string(),
                origin: "callee".to_string(),
                const_args: vec![(0, 7)],
            });
        let parsed = parse_summary(&serialize_summary(&unit)).unwrap();
        assert_eq!(parsed.functions["caller"].callees, vec!["callee".to_string()]);
        assert_eq!(parsed.functions["callee"].jumps.len(), 1);
        assert_eq!(parsed.functions["callee"].return_const, Some(42));
        assert_eq!(parsed.functions["callee"].clones.len(), 1);
    }

    #[test]
    fn wpa_reads_only_summaries_and_emits_clones() {
        let a = build_unit_with_ipa(
            "a.c",
            &[("main", 40, true), ("helper", 16, true), ("dead", 8, true)],
            &[("main", vec!["helper".to_string()])],
            &[("helper", vec![JumpFunction { param: 0, value: 3 }])],
            &[],
        );
        let b = build_unit("b.c", &[("external", 0, false)]);
        let wpa = build_wpa(vec![a, b]);
        assert_eq!(wpa.call_graph["main"], vec!["helper".to_string()]);
        let p = plan(&wpa, &["main".to_string()]);
        assert!(p.live.contains("main"));
        assert!(p.live.contains("helper"));
        assert!(!p.live.contains("dead"));
        assert!(p.dead.contains(&"dead".to_string()));
        assert_eq!(p.clone_targets["helper"], "helper.__dcc_clone");
    }

    #[test]
    fn module_needed_skips_dead_only_units() {
        let unit = build_unit("dead.c", &[("dead", 8, true)]);
        let wpa = build_wpa(vec![unit.clone()]);
        let p = plan(&wpa, &["main".to_string()]);
        assert!(!module_needed(&unit, &p));
    }

    #[test]
    fn mark_references_from_rela_marks_cross_tu() {
        use crate::codegen::shared::elf::{self, ElfRela, ElfSym};
        let caller_obj = elf::build_elf_rel_x86_64(
            &[0xe8, 0, 0, 0, 0, 0xc3], // call rel32 + ret
            &[],
            &[],
            0,
            &[],
            0,
            1,
            1,
            1,
            8,
            8,
            &[
                ElfSym {
                    name: "caller".to_string(),
                    section: 1,
                    value: 0,
                    size: 6,
                    bind: 0,
                    ty: 2,
                    visibility: 0,
                },
                ElfSym {
                    name: "helper".to_string(),
                    section: 0,
                    value: 0,
                    size: 0,
                    bind: 1,
                    ty: 2,
                    visibility: 0,
                },
            ],
            &[ElfRela {
                offset: 1,
                sym_index: 1,
                rel_type: 4,
                addend: -4,
            }],
            &[],
            &[],
            &[],
            &[], // comdat_groups
        );
        let mut merged = build_unit("caller.c", &[("caller", 16, true)]);
        mark_references_from_objects(&mut merged, &[&caller_obj]);
        assert!(merged.functions["helper"].referenced);
    }
}
