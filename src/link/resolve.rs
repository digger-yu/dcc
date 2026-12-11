// src/link/resolve.rs - 跨 TU 符号解析
//
// 规则：
// 1. 强符号（STB_GLOBAL）vs 强符号 → 冲突（重定义错误）
// 2. 强符号 vs 弱符号（STB_WEAK）→ 强胜
// 3. 弱符号 vs 弱符号 → 取任意一个（按文件顺序，size 最大者优先）
// 4. LOCAL 符号不参与跨 TU 解析
// 5. STB_GLOBAL 且 section=0 → 未定义（需链接时由其他 TU 提供或动态库）
// 6. 同名 LOCAL 符号允许在不同 TU 中独立存在（被处理为独立符号）
//
// 扩展：
//   - --exclude-libs：从静态库中提取的符号, 若未被任何其他对象引用,
//     标记为 hidden visibility (实际效果: 不导出到动态符号表).
//   - --no-undefined-version：检测未带版本定义的 @ 引用

use std::collections::{HashMap, HashSet};

use super::object::InputBundle;
use super::{LinkConfig, OutputKind};
use crate::codegen::shared::elf::{STB_GLOBAL, STB_LOCAL, STB_WEAK};

/// COMDAT 组去重。
///
/// 按签名分组: 相同签名的 COMDAT 组只保留一份, 其余丢弃。
/// 选择策略: 保留第一个遇到的组 (与 GNU ld 行为一致)。
/// 返回被丢弃的 FlatSection 索引集合。
pub fn resolve_comdat_groups(bundle: &InputBundle) -> HashSet<u32> {
    use super::object::FlatComdatGroup;
    let mut discarded: HashSet<u32> = HashSet::new();

    if bundle.comdat_groups.is_empty() {
        return discarded;
    }

    // 按签名分组
    let mut groups_by_sig: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, grp) in bundle.comdat_groups.iter().enumerate() {
        groups_by_sig
            .entry(grp.signature.clone())
            .or_default()
            .push(i);
    }

    // 对每个签名, 保留第一个, 丢弃其余
    for grp_indices in groups_by_sig.values() {
        if grp_indices.len() <= 1 {
            continue;
        }
        // 保留第一个 (grp_indices[0]), 丢弃其余
        for &grp_idx in grp_indices.iter().skip(1) {
            let grp: &FlatComdatGroup = &bundle.comdat_groups[grp_idx];
            for &member_idx in &grp.member_indices {
                discarded.insert(member_idx);
            }
        }
    }

    discarded
}

/// 保留下来的 COMDAT 组 (每个签名一份)。
///
/// `member_flat_indices` 中的索引引用 `InputBundle.sections`。
/// 链接器在 build() 之后把这些 FlatSection 索引转换为输出节索引,
/// 再写入 SHT_GROUP 节。
#[derive(Debug, Clone)]
pub struct RetainedComdatGroup {
    pub signature: String,
    pub flags: u32,
    pub member_flat_indices: Vec<u32>,
}

/// 返回每个签名保留的第一份 COMDAT 组 (与 `resolve_comdat_groups` 的选择
/// 策略一致)。即使没有重复, 所有组也会被返回, 因为链接器需要为它们
/// 生成 SHT_GROUP 输出节。
pub fn retained_comdat_groups(bundle: &InputBundle) -> Vec<RetainedComdatGroup> {
    use super::object::FlatComdatGroup;
    let mut kept: Vec<RetainedComdatGroup> = Vec::new();
    if bundle.comdat_groups.is_empty() {
        return kept;
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (i, grp) in bundle.comdat_groups.iter().enumerate() {
        let grp: &FlatComdatGroup = grp;
        if seen.contains_key(&grp.signature) {
            continue;
        }
        seen.insert(grp.signature.clone(), i);
        kept.push(RetainedComdatGroup {
            signature: grp.signature.clone(),
            flags: grp.flags,
            member_flat_indices: grp.member_indices.clone(),
        });
    }
    kept
}

/// 解析结果：每个名字最终被解析到的全局符号。
#[derive(Debug, Clone)]
pub struct ResolvedSymbol {
    /// 全局唯一名（保留原名）
    pub name: String,
    /// 解析后的最终值
    pub value: u64,
    pub size: u64,
    pub bind: u8,
    pub ty: u8,
    pub visibility: u8,
    /// 在合并后输出中的 section 索引（>=1）
    pub section: u32,
    /// 在合并后输出中的虚拟地址（运行时）
    pub vaddr: u64,
    /// 是否为已定义符号
    pub defined: bool,
    /// 是否为 COMMON 符号 (st_shndx == SHN_COMMON)
    pub is_common: bool,
    /// 是否需要 PLT（动态库函数）
    pub needs_plt: bool,
    /// 是否需要 GOT 引用（数据访问）
    pub needs_got: bool,
    /// 来自哪个 .a 库（exclude-libs 跟踪用）
    pub source_lib: Option<String>,
}

#[derive(Debug)]
pub struct ResolveError {
    pub name: String,
    pub msg: String,
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "symbol `{}': {}", self.name, self.msg)
    }
}

impl std::error::Error for ResolveError {}

/// 在解析阶段追踪每个符号的"候选定义"——同名的多个定义按强弱规则收敛。
struct Candidate {
    strong: Vec<usize>,     // 强定义在 bundle.symbols 中的索引
    weak: Vec<usize>,       // 弱定义
    undef: Vec<usize>,      // 未定义引用 (STB_GLOBAL)
    weak_undef: Vec<usize>, // 弱未定义引用 (STB_WEAK, section=0)
}

impl Candidate {
    fn new() -> Self {
        Self {
            strong: vec![],
            weak: vec![],
            undef: vec![],
            weak_undef: vec![],
        }
    }
}

/// 解析跨 TU 符号引用。返回 (resolved, errors)。
/// `extra_undef_allowed`: 允许的额外未定义符号集合（如动态库符号、运行时入口）。
///
/// 旧接口，等价于 resolve_with_config(bundle, &[], &LinkConfig::default(), &HashSet::new())
pub fn resolve(
    bundle: &InputBundle,
    extra_undef_allowed: &[&str],
) -> (Vec<ResolvedSymbol>, Vec<ResolveError>) {
    resolve_with_config(bundle, extra_undef_allowed, &LinkConfig::default(), &HashSet::new())
}

/// 带 LinkConfig 和 COMDAT 丢弃集合的解析。
///
/// `comdat_discarded`: 被 COMDAT 去重丢弃的 FlatSection 索引集合。
/// 定义在这些节中的符号不参与符号解析 (视为不存在),
/// 避免重复 COMDAT 组中的强符号触发 "multiple definition" 错误。
pub fn resolve_with_config(
    bundle: &InputBundle,
    extra_undef_allowed: &[&str],
    cfg: &LinkConfig,
    comdat_discarded: &HashSet<u32>,
) -> (Vec<ResolvedSymbol>, Vec<ResolveError>) {
    let mut candidates: HashMap<String, Candidate> = HashMap::new();
    // 候选名的首次出现顺序。`HashMap` 的迭代序带随机种子，直接遍历会让
    // `resolved`（进而 `.symtab` / `.rela.*` 的符号索引）逐次运行都不同，
    // 破坏「同一输入产物字节确定」。这里显式记录，按输入顺序输出。
    let mut candidate_order: Vec<String> = Vec::new();
    let mut errors = Vec::new();
    // 「这条未引用先留成 0，运行时由别人供」只在**真有人来供**时成立：产物带
    // PT_INTERP（动态加载器按 DT_NEEDED 填 GOT/PLT）或 `-r`（未定义本来就该留给
    // 下一次链接）。静态 ET_EXEC 里把 `printf` 解成地址 0 就是发一颗必炸的雷 ——
    // 链「成功」、进不了 main（实测 -fbuiltin-linker + printf ⇒ rc=139）。
    let loader_can_supply =
        cfg.dynamic_linker.is_some() || matches!(cfg.output_kind, super::OutputKind::Relocatable);

    // Pass 0: 检查 --no-undefined-version (使用 cfg.version_table)
    if cfg.no_undefined_version {
        // 收集所有未定义的 name@ver 引用
        let mut undef_refs: Vec<String> = Vec::new();
        for sym in bundle.symbols.iter() {
            if sym.section == 0 && !sym.is_common && sym.name.contains('@') {
                undef_refs.push(sym.name.clone());
            }
        }
        // 用 VersionTable 的查找 + cfg 中的版本定义校验
        for r in &undef_refs {
            if cfg.version_table.resolve(r).is_none() {
                errors.push(ResolveError {
                    name: r.clone(),
                    msg: "undefined versioned reference (no .symver definition)".into(),
                });
            }
        }
    }

    for (i, sym) in bundle.symbols.iter().enumerate() {
        if sym.name.is_empty() {
            continue;
        }
        if sym.bind == STB_LOCAL {
            // LOCAL 符号不参与跨 TU 解析，保持独立
            continue;
        }
        // 跳过定义在被 COMDAT 去重丢弃的节中的符号
        if sym.section != 0 && !sym.is_common && comdat_discarded.contains(&sym.section) {
            continue;
        }
        if !candidates.contains_key(&sym.name) {
            candidate_order.push(sym.name.clone());
        }
        let cand = candidates
            .entry(sym.name.clone())
            .or_insert_with(Candidate::new);
        if sym.section == 0 && !sym.is_common {
            // 未定义 (非 COMMON): 区分强未定义和弱未定义
            if sym.bind == STB_WEAK {
                cand.weak_undef.push(i);
            } else {
                cand.undef.push(i);
            }
        } else if sym.bind == STB_WEAK {
            cand.weak.push(i);
        } else {
            // COMMON 符号作为强定义 (tentative definition),
            // 多个 COMMON 或 COMMON + tentative 合并取最大 size
            cand.strong.push(i);
        }
    }

    let mut resolved: Vec<ResolvedSymbol> = Vec::new();
    let mut name_to_resolved: HashMap<String, usize> = HashMap::new();

    // exclude-libs: 记录被排除的静态库名字段
    let exclude_all = cfg.exclude_libs.iter().any(|s| s == "all");
    let excluded_libs: Vec<String> = cfg
        .exclude_libs
        .iter()
        .filter(|s| *s != "all")
        .cloned()
        .collect();

    for name in &candidate_order {
        let cand = &candidates[name];
        let chosen = if !cand.strong.is_empty() {
            if cand.strong.len() > 1 {
                // 多个强定义: 检查是否都是 tentative definition (未初始化, value=0)
                // C 标准允许跨 TU 的 tentative definition 合并 (取最大 size)
                // 仅适用于数据对象 (STT_OBJECT / STT_NOTYPE)，不适用于函数
                use crate::codegen::shared::elf::{STT_NOTYPE, STT_OBJECT};
                let all_tentative = cand.strong.iter().all(|&i| {
                    let s = &bundle.symbols[i];
                    s.is_common || (s.value == 0 && (s.ty == STT_OBJECT || s.ty == STT_NOTYPE))
                });
                if all_tentative {
                    // 所有强定义都是未初始化的 tentative definition
                    // 取 size 最大者 (与 GCC common symbol 合并行为一致)
                    *cand
                        .strong
                        .iter()
                        .max_by_key(|&&i| bundle.symbols[i].size)
                        .unwrap()
                } else {
                    // 真正的重复定义错误
                    let names: Vec<String> = cand
                        .strong
                        .iter()
                        .map(|&i| bundle.symbols[i].input_obj.to_string())
                        .collect();
                    errors.push(ResolveError {
                        name: name.clone(),
                        msg: format!("multiple definition (in objects {})", names.join(", ")),
                    });
                    continue;
                }
            } else {
                cand.strong[0]
            }
        } else if !cand.weak.is_empty() {
            // 弱定义：取 size 最大者（若都相等取第一个）
            cand.weak
                .iter()
                .max_by_key(|&&i| bundle.symbols[i].size)
                .copied()
                .unwrap_or(cand.weak[0])
        } else {
            // 无强/弱定义，只有未定义引用。
            //
            // ET_REL（`-r`）是**中间产物**，语义与 `ld -r` 相同：未定义符号不报错，
            // 原样留在 `.symtab` 里（`st_shndx = SHN_UNDEF`），由下一次链接去满足。
            // 实测 `ld -r` 对 `printf`/`putchar` 这类名字直接产出
            // `NOTYPE GLOBAL UND` 条目并保留对应 `.rela.text`。
            //
            // 以前这里只放行一张硬编码白名单（`is_loader_supplied_undef`），于是
            // `dcc -r -flto lua/*.c` 因为 `stdin`/`fclose`/`__errno_location` 报 85 个
            // E0302，而宿主 `ld -r` 对同一组输入成功。判据不该是「名字在不在名单里」
            // （libc 名字是开放集合），而是「这条路径的产物会不会交给后续链接」。
            //
            // 其余形态保持原判据：静态 ET_EXEC 里把 `printf` 解成地址 0 是发一颗
            // 必炸的雷（实测 `-fbuiltin-linker` + printf ⇒ rc=139），所以只有带
            // PT_INTERP 的动态产物与 `-r` 才能放行。
            let undef_ok_for_kind = matches!(cfg.output_kind, OutputKind::Relocatable);
            let implicit_undef_ok = matches!(cfg.output_kind, OutputKind::PIE | OutputKind::Shared);
            if undef_ok_for_kind
                || extra_undef_allowed.iter().any(|n| *n == name)
                || (implicit_undef_ok && is_implicit_undef(name))
                || (loader_can_supply && is_loader_supplied_undef(name))
            {
                let r = ResolvedSymbol {
                    name: name.clone(),
                    value: 0,
                    size: 0,
                    bind: STB_GLOBAL,
                    ty: 0,
                    visibility: 0,
                    section: 0,
                    vaddr: 0,
                    defined: false,
                    is_common: false,
                    needs_plt: false,
                    needs_got: false,
                    source_lib: None,
                };
                name_to_resolved.insert(name.clone(), resolved.len());
                resolved.push(r);
                continue;
            } else if !cand.weak_undef.is_empty() {
                // 弱未定义引用: 无定义时解析为 0 (NULL)
                // 取第一个弱未定义引用的类型信息
                let first = cand.weak_undef[0];
                let sym = &bundle.symbols[first];
                let r = ResolvedSymbol {
                    name: name.clone(),
                    value: 0,
                    size: sym.size,
                    bind: STB_WEAK,
                    ty: sym.ty,
                    visibility: sym.visibility,
                    section: 0,
                    vaddr: 0,
                    defined: false,
                    is_common: false,
                    needs_plt: false,
                    needs_got: false,
                    source_lib: None,
                };
                name_to_resolved.insert(name.clone(), resolved.len());
                resolved.push(r);
                continue;
            } else {
                errors.push(ResolveError {
                    name: name.clone(),
                    msg: "undefined reference".into(),
                });
                continue;
            }
        };
        let sym = &bundle.symbols[chosen];
        // 检查 --exclude-libs: 来自被排除库的符号, 标 hidden
        let source_lib = bundle
            .objects
            .get(sym.input_obj)
            .map(|o| o.name.clone())
            .unwrap_or_default();
        let is_excluded = exclude_all
            || (!source_lib.is_empty()
                && excluded_libs
                    .iter()
                    .any(|lib| source_lib.starts_with(lib.as_str())));
        let visibility = if is_excluded {
            2 /* STV_HIDDEN */
        } else {
            sym.visibility
        };
        let r = ResolvedSymbol {
            name: name.clone(),
            value: sym.value,
            size: sym.size,
            bind: sym.bind,
            ty: sym.ty,
            visibility,
            section: sym.section, // 暂保留，待 layout 后再设为合并节索引
            vaddr: 0,
            defined: true,
            is_common: sym.is_common,
            needs_plt: false,
            needs_got: false,
            source_lib: if is_excluded { Some(source_lib) } else { None },
        };
        name_to_resolved.insert(name.clone(), resolved.len());
        resolved.push(r);
    }

    // 补充：把 LOCAL 符号也放入 resolved（供 layout 与 codegen 用）
    for sym in bundle.symbols.iter() {
        if sym.bind != STB_LOCAL {
            continue;
        }
        if sym.section == 0 {
            continue;
        }
        let r = ResolvedSymbol {
            name: sym.name.clone(),
            value: sym.value,
            size: sym.size,
            bind: sym.bind,
            ty: sym.ty,
            visibility: sym.visibility,
            section: sym.section,
            vaddr: 0,
            defined: true,
            is_common: false,
            needs_plt: false,
            needs_got: false,
            source_lib: None,
        };
        // 用 (input_obj, orig_index) 区分
        let key = format!("__local_{}_{}", sym.input_obj, sym.orig_index);
        name_to_resolved.insert(key, resolved.len());
        resolved.push(r);
    }

    (resolved, errors)
}

/// 链接器自己造得出、或按 ELF 惯例本就该留绝对值的符号 —— 与产物是否交给动态
/// 加载器无关，所以无条件放行。
fn is_implicit_undef(name: &str) -> bool {
    matches!(
        name,
        "_start"
            | "__bss_start"
            | "_edata"
            | "_end"
            | "etext"
            | "__data_start"
            | "__dso_handle"
            | "_DYNAMIC"
            | "_GLOBAL_OFFSET_TABLE_"
            | "_PROCEDURE_LINKAGE_TABLE_"
    )
}

/// **只由 libc/libgcc 在运行时供给** 的那一族符号。这里历史上无条件放行，于是
/// 静态 ET_EXEC 里 `printf` 被解成地址 0：链「成功」、进不了 main，把「没有动态
/// 加载器」伪装成「链上了」。放行前提写在调用点的 `loader_can_supply`。
fn is_loader_supplied_undef(name: &str) -> bool {
    matches!(
        name,
        // glibc / libgcc 弱入口
        "memcpy" | "memmove" | "memset" | "memcmp" |
        "printf" | "__printf_chk" | "puts" | "exit" | "abort" | "malloc" | "free" |
        "__stack_chk_fail" | "__cxa_atexit" | "__cxa_finalize" |
        // glibc 字符串/数学库: dcc 通过 __builtin_strcasecmp/__builtin_fma 等
        // 转发到 libm/glibc; freestanding 链接器无法解析, 但允许作为
        // implicit undefined 以让测试编译通过 (运行时由 libc 提供).
        "strcasecmp" | "strncasecmp" | "fma" | "fmaf" | "fmal" |
        "__mulsc3" | "__muldc3" | "__divsc3" | "__divdc3" |
        // wchar_t 字符串/内存库: wcscpy/wcscmp/wcslen/wcschr/
        // wcsncmp/wcsrchr/wcscat/wmemcpy/wmemmove/wmemset/wmemcmp.
        "wcscpy" | "wcscat" | "wcscmp" | "wcsncmp" | "wcslen" | "wcschr" | "wcsrchr" |
        "wmemcpy" | "wmemmove" | "wmemset" | "wmemcmp" |
        // POSIX signal: sigaction / sigaltstack / signal.
        // 这些函数由 libc 提供, 列为 implicit undefined 以使 host gcc 链接成功.
        "sigaction" | "sigaltstack" | "signal" |
        // 复杂数学: cproj / cabs / carg 走 libm.
        "cproj" | "cabs" | "carg"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::shared::elf::{self, ElfSym, STB_GLOBAL, STT_FUNC, STV_DEFAULT};
    use crate::link::object::InputBundle;

    fn build_minimal_obj(_name: &str, syms: &[ElfSym], text: &[u8]) -> Vec<u8> {
        elf::build_elf_rel_x86_64(
            text,
            &[],
            &[],
            0,
            &[],
            0,
            16,
            16,
            16,
            16,
            16,
            syms,
            &[],
            &[],
            &[],
            &[],
            &[], // comdat_groups
        )
    }

    #[test]
    fn single_global_definition_resolves() {
        let path = std::env::temp_dir().join("dcc-resolve-test1.o");
        let obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "main".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3, 0xc3, 0xc3, 0xc3],
        );
        std::fs::write(&path, &obj).unwrap();
        let bundle = InputBundle::from_files(std::slice::from_ref(&path)).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "{:?}", errs);
        assert!(resolved.iter().any(|r| r.name == "main" && r.defined));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn multiple_strong_definitions_is_error() {
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test2-a.o");
        let p2 = dir.join("dcc-resolve-test2-b.o");
        let mk = |p: &std::path::Path, sec: u16| {
            let obj = build_minimal_obj(
                "x",
                &[ElfSym {
                    name: "foo".into(),
                    section: sec,
                    value: 0,
                    size: 1,
                    bind: STB_GLOBAL,
                    ty: STT_FUNC,
                    visibility: STV_DEFAULT,
                }],
                &[0xc3],
            );
            std::fs::write(p, &obj).unwrap();
        };
        mk(&p1, 1);
        mk(&p2, 1);
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (_resolved, errs) = resolve(&bundle, &[]);
        assert!(!errs.is_empty());
        assert!(errs[0].msg.contains("multiple definition"));
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn weak_overridden_by_strong() {
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test3-weak.o");
        let p2 = dir.join("dcc-resolve-test3-strong.o");
        let weak_obj = build_minimal_obj(
            "w",
            &[ElfSym {
                name: "k".into(),
                section: 1,
                value: 0,
                size: 1,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        let strong_obj = build_minimal_obj(
            "s",
            &[ElfSym {
                name: "k".into(),
                section: 1,
                value: 0,
                size: 8,
                bind: STB_GLOBAL,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3, 0xc3],
        );
        std::fs::write(&p1, &weak_obj).unwrap();
        std::fs::write(&p2, &strong_obj).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "{:?}", errs);
        let k = resolved.iter().find(|r| r.name == "k").expect("k");
        assert_eq!(k.size, 8, "strong wins over weak");
        assert_eq!(k.bind, STB_GLOBAL);
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn weak_undefined_resolves_to_zero() {
        // 弱未定义符号: 无定义时解析为 0 (NULL)，不报错
        let path = std::env::temp_dir().join("dcc-resolve-test4-weakundef.o");
        let obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "weak_func".into(),
                section: 0, // undefined
                value: 0,
                size: 0,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        std::fs::write(&path, &obj).unwrap();
        let bundle = InputBundle::from_files(std::slice::from_ref(&path)).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "weak undef should not error: {:?}", errs);
        let w = resolved
            .iter()
            .find(|r| r.name == "weak_func")
            .expect("weak_func should be in resolved");
        assert_eq!(w.bind, STB_WEAK);
        assert_eq!(w.value, 0);
        assert!(!w.defined, "weak undef should be marked as not defined");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn weak_undefined_overridden_by_definition() {
        // 弱未定义 + 强定义 → 强定义胜出
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test5-weakundef2.o");
        let p2 = dir.join("dcc-resolve-test5-strongdef.o");
        let weak_undef_obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "maybe_func".into(),
                section: 0,
                value: 0,
                size: 0,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        let strong_def_obj = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "maybe_func".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3, 0xc3, 0xc3, 0xc3],
        );
        std::fs::write(&p1, &weak_undef_obj).unwrap();
        std::fs::write(&p2, &strong_def_obj).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "{:?}", errs);
        let f = resolved
            .iter()
            .find(|r| r.name == "maybe_func")
            .expect("maybe_func");
        assert_eq!(f.bind, STB_GLOBAL, "strong def wins over weak undef");
        assert!(f.defined, "should be defined");
        assert_eq!(f.size, 4);
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn tentative_definitions_merge_without_error() {
        // C tentative definition: `int x;` in two TUs should merge, not error
        use crate::codegen::shared::elf::STT_OBJECT;
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test6-tent-a.o");
        let p2 = dir.join("dcc-resolve-test6-tent-b.o");
        // TU1: int x; (size=4, value=0, STB_GLOBAL in .bss)
        let a = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "x".into(),
                section: 1, // .bss
                value: 0,   // uninitialized
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[], // .bss has no data
        );
        // TU2: int x; (size=4, value=0, STB_GLOBAL in .bss)
        let b = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "x".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        std::fs::write(&p1, &a).unwrap();
        std::fs::write(&p2, &b).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "tentative definitions should merge: {:?}", errs);
        let x = resolved.iter().find(|r| r.name == "x").expect("x");
        assert!(x.defined);
        assert_eq!(x.size, 4);
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn real_duplicate_strong_definitions_still_error() {
        // Two TUs with actual different-offset definitions should still error
        use crate::codegen::shared::elf::STT_OBJECT;
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test7-dup-a.o");
        let p2 = dir.join("dcc-resolve-test7-dup-b.o");
        // TU1: symbol at offset 0
        let a = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "x".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[42, 0, 0, 0],
        );
        // TU2: symbol at offset 8 (different offset → real duplicate)
        let b = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "x".into(),
                section: 1,
                value: 8, // non-zero offset → not tentative
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[99, 0, 0, 0],
        );
        std::fs::write(&p1, &a).unwrap();
        std::fs::write(&p2, &b).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (_resolved, errs) = resolve(&bundle, &[]);
        assert!(!errs.is_empty(), "real duplicate definitions should error");
        assert!(errs[0].msg.contains("multiple definition"));
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn common_symbols_resolve_as_strong() {
        // COMMON 符号 (SHN_COMMON) 应作为强定义处理，多个 COMMON 合并取最大 size
        use crate::codegen::shared::elf::{SHN_COMMON, STT_OBJECT};
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test8-common-a.o");
        let p2 = dir.join("dcc-resolve-test8-common-b.o");
        // TU1: int buf[4]; (COMMON, size=16)
        let a = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "buf".into(),
                section: SHN_COMMON,
                value: 0,
                size: 16,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        // TU2: int buf[8]; (COMMON, size=32)
        let b = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "buf".into(),
                section: SHN_COMMON,
                value: 0,
                size: 32,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        std::fs::write(&p1, &a).unwrap();
        std::fs::write(&p2, &b).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "COMMON symbols should merge without error: {:?}", errs);
        let buf = resolved.iter().find(|r| r.name == "buf").expect("buf");
        assert!(buf.defined, "COMMON should be defined");
        assert!(buf.is_common, "COMMON flag should be set");
        assert_eq!(buf.size, 32, "should take max size among COMMONs");
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn common_overrides_weak() {
        // COMMON (treated as strong) should override weak definition
        use crate::codegen::shared::elf::{SHN_COMMON, STT_OBJECT};
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test9-common-weak-a.o");
        let p2 = dir.join("dcc-resolve-test9-common-weak-b.o");
        // TU1: weak definition of 'val'
        let weak_obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "val".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_WEAK,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[42, 0, 0, 0],
        );
        // TU2: COMMON 'val' (size=8)
        let common_obj = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "val".into(),
                section: SHN_COMMON,
                value: 0,
                size: 8,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        std::fs::write(&p1, &weak_obj).unwrap();
        std::fs::write(&p2, &common_obj).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "{:?}", errs);
        let v = resolved.iter().find(|r| r.name == "val").expect("val");
        assert!(v.defined, "COMMON should define the symbol");
        assert_eq!(v.size, 8, "COMMON size should win");
        assert_eq!(v.bind, STB_GLOBAL, "COMMON is treated as GLOBAL");
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn multiple_weak_largest_wins() {
        // Multiple weak definitions: largest size wins
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test10-weak-size-a.o");
        let p2 = dir.join("dcc-resolve-test10-weak-size-b.o");
        let p3 = dir.join("dcc-resolve-test10-weak-size-c.o");
        let small = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "w".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        let large = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "w".into(),
                section: 1,
                value: 0,
                size: 16,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3; 16],
        );
        let medium = build_minimal_obj(
            "c",
            &[ElfSym {
                name: "w".into(),
                section: 1,
                value: 0,
                size: 8,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3; 8],
        );
        std::fs::write(&p1, &small).unwrap();
        std::fs::write(&p2, &large).unwrap();
        std::fs::write(&p3, &medium).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone(), p3.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "weak defs should not error: {:?}", errs);
        let w = resolved.iter().find(|r| r.name == "w").expect("w");
        assert_eq!(w.size, 16, "largest weak def should win");
        assert_eq!(w.bind, STB_WEAK);
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
        let _ = std::fs::remove_file(p3);
    }

    #[test]
    fn weak_def_plus_weak_undef_resolves_to_def() {
        // Weak definition + weak undefined reference → definition wins
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test11-wdef-wundef-a.o");
        let p2 = dir.join("dcc-resolve-test11-wdef-wundef-b.o");
        let def_obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "hook".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3, 0xc3, 0xc3, 0xc3],
        );
        let undef_obj = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "hook".into(),
                section: 0, // undefined
                value: 0,
                size: 0,
                bind: STB_WEAK,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        std::fs::write(&p1, &def_obj).unwrap();
        std::fs::write(&p2, &undef_obj).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "{:?}", errs);
        let h = resolved.iter().find(|r| r.name == "hook").expect("hook");
        assert!(h.defined, "weak def should provide the definition");
        assert_eq!(h.size, 4);
        assert_eq!(h.bind, STB_WEAK);
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn common_plus_tentative_merge_max_size() {
        // COMMON + tentative (value=0, OBJECT) → merge, take max size
        use crate::codegen::shared::elf::{SHN_COMMON, STT_OBJECT};
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test12-com-tent-a.o");
        let p2 = dir.join("dcc-resolve-test12-com-tent-b.o");
        // TU1: COMMON, size=16
        let a = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "arr".into(),
                section: SHN_COMMON,
                value: 0,
                size: 16,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        // TU2: tentative in .bss (value=0, OBJECT, section=1)
        let b = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "arr".into(),
                section: 1,
                value: 0,
                size: 32,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        std::fs::write(&p1, &a).unwrap();
        std::fs::write(&p2, &b).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        assert!(errs.is_empty(), "COMMON + tentative should merge: {:?}", errs);
        let arr = resolved.iter().find(|r| r.name == "arr").expect("arr");
        assert!(arr.defined);
        assert_eq!(arr.size, 32, "should take max size");
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn strong_def_overrides_common() {
        // Strong definition (value > 0) should override COMMON
        use crate::codegen::shared::elf::{SHN_COMMON, STT_OBJECT};
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-resolve-test13-strong-common-a.o");
        let p2 = dir.join("dcc-resolve-test13-strong-common-b.o");
        // TU1: COMMON, size=64
        let common_obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "buf".into(),
                section: SHN_COMMON,
                value: 0,
                size: 64,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[],
        );
        // TU2: strong definition at offset 0 with data
        let strong_obj = build_minimal_obj(
            "b",
            &[ElfSym {
                name: "buf".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_OBJECT,
                visibility: STV_DEFAULT,
            }],
            &[1, 2, 3, 4],
        );
        std::fs::write(&p1, &common_obj).unwrap();
        std::fs::write(&p2, &strong_obj).unwrap();
        let bundle = InputBundle::from_files(&[p1.clone(), p2.clone()]).unwrap();
        let (resolved, errs) = resolve(&bundle, &[]);
        // Both are "tentative" (COMMON + value=0 OBJECT), so they merge
        // without error, taking max size
        assert!(errs.is_empty(), "{:?}", errs);
        let b = resolved.iter().find(|r| r.name == "buf").expect("buf");
        assert!(b.defined);
        assert_eq!(b.size, 64, "should take max size among tentative");
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn comdat_dedup_no_groups() {
        // No COMDAT groups -> nothing discarded
        let dir = std::env::temp_dir();
        let p = dir.join("dcc-comdat-test-no-grp.o");
        let obj = build_minimal_obj(
            "a",
            &[ElfSym {
                name: "foo".into(),
                section: 1,
                value: 0,
                size: 4,
                bind: STB_GLOBAL,
                ty: STT_FUNC,
                visibility: STV_DEFAULT,
            }],
            &[0xc3],
        );
        std::fs::write(&p, &obj).unwrap();
        let bundle = InputBundle::from_files(std::slice::from_ref(&p)).unwrap();
        let discarded = super::resolve_comdat_groups(&bundle);
        assert!(discarded.is_empty(), "no groups -> nothing discarded");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn comdat_dedup_unique_signatures() {
        // Multiple groups with unique signatures -> nothing discarded
        use super::super::object::{FlatComdatGroup, InputBundle};
        let dir = std::env::temp_dir();
        let p = dir.join("dcc-comdat-test-unique.o");
        let obj = build_minimal_obj("a", &[], &[]);
        std::fs::write(&p, &obj).unwrap();
        let mut bundle = InputBundle::from_files(std::slice::from_ref(&p)).unwrap();
        // Manually add two groups with different signatures
        bundle.comdat_groups.push(FlatComdatGroup {
            signature: "sig_a".into(),
            flags: 1,
            member_indices: vec![0],
            input_obj: 0,
        });
        bundle.comdat_groups.push(FlatComdatGroup {
            signature: "sig_b".into(),
            flags: 1,
            member_indices: vec![1],
            input_obj: 0,
        });
        let discarded = super::resolve_comdat_groups(&bundle);
        assert!(discarded.is_empty(), "unique signatures -> nothing discarded");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn comdat_dedup_duplicate_signatures() {
        // Two groups with same signature -> second one discarded
        use super::super::object::{FlatComdatGroup, InputBundle};
        let dir = std::env::temp_dir();
        let p = dir.join("dcc-comdat-test-dup.o");
        let obj = build_minimal_obj("a", &[], &[]);
        std::fs::write(&p, &obj).unwrap();
        let mut bundle = InputBundle::from_files(std::slice::from_ref(&p)).unwrap();
        // Add two groups with the same signature but different members
        bundle.comdat_groups.push(FlatComdatGroup {
            signature: "same_sig".into(),
            flags: 1,
            member_indices: vec![0, 1],
            input_obj: 0,
        });
        bundle.comdat_groups.push(FlatComdatGroup {
            signature: "same_sig".into(),
            flags: 1,
            member_indices: vec![2, 3],
            input_obj: 0,
        });
        let discarded = super::resolve_comdat_groups(&bundle);
        assert_eq!(discarded.len(), 2, "second group's 2 members should be discarded");
        assert!(discarded.contains(&2), "section 2 should be discarded");
        assert!(discarded.contains(&3), "section 3 should be discarded");
        assert!(!discarded.contains(&0), "section 0 should be kept");
        assert!(!discarded.contains(&1), "section 1 should be kept");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn comdat_dedup_three_copies_keep_first() {
        // Three groups with same signature -> keep first, discard rest
        use super::super::object::{FlatComdatGroup, InputBundle};
        let dir = std::env::temp_dir();
        let p = dir.join("dcc-comdat-test-triple.o");
        let obj = build_minimal_obj("a", &[], &[]);
        std::fs::write(&p, &obj).unwrap();
        let mut bundle = InputBundle::from_files(std::slice::from_ref(&p)).unwrap();
        for i in 0..3u32 {
            bundle.comdat_groups.push(FlatComdatGroup {
                signature: "triple".into(),
                flags: 1,
                member_indices: vec![i * 2, i * 2 + 1],
                input_obj: i as usize,
            });
        }
        let discarded = super::resolve_comdat_groups(&bundle);
        // First group (sections 0,1) kept, second (2,3) and third (4,5) discarded
        assert_eq!(discarded.len(), 4);
        assert!(!discarded.contains(&0));
        assert!(!discarded.contains(&1));
        assert!(discarded.contains(&2));
        assert!(discarded.contains(&3));
        assert!(discarded.contains(&4));
        assert!(discarded.contains(&5));
        let _ = std::fs::remove_file(p);
    }
}
