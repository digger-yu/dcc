// src/ssa/home_cost.rs - P2 立项的影子代价模型（只诊断，不改产物）
//
// 放什么：`maybe_report` —— 在 `DCC_HOME_COST_MODEL=shadow` 时按 IR 逐基名/合成临时
//   值输出可校准的访问形态、循环加权、干涉度与当前家账本。
// 不放什么：任何分配决定（仍在 regalloc.rs）；这里不写回 Plan/AST，也不改变产物。
//
// 模型口径（首版，供后续用 A/B 读数校准）：
//   收益 ≈ 加权内存访问次数（Reg 家把每次帧访存变成寄存器读/写）
//   代价 ≈ 0.5 × 加权 call 实参使用（家挤占实参暂存/调用窗口）
//          + 版本分裂的 phi 复制（0.5 × 加权 phi incoming + 0.25 × 新局部数）
//          + caller-saved 延伸池的每 call 存取（2 × 加权 call 点；callee-saved 不记）
// 单位是「加权访存/指令代价」的估计值，不是最终产品权重；阴影模式先让它能对
// 既有三次临时值负收益实验给出负号，再用单值/小组 A/B 回归系数。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::ssa::ir::{
    for_each_inst_operand, kind_operand_ssa_vars, term_operand_ssa_vars, Function, InstKind,
    Operand, SsaVar, Terminator,
};
use crate::ssa::regalloc::{
    bindable_ty, block_loop_depth, block_loop_depth_by_order, loop_weighted_accesses, Plan,
};

/// 诊断开关：`DCC_HOME_COST_MODEL=shadow` 输出逐值账本。默认未设置 ⇒ 零副作用。
pub fn shadow_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_COST_MODEL")
            .map(|v| v.trim() == "shadow" || v.trim() == "1")
            .unwrap_or(false)
    })
}

#[derive(Default)]
struct Agg {
    versions: BTreeSet<String>,
    ty_size: usize,
    bindable: Option<bool>,
    raw_accesses: usize,
    weighted_accesses: usize,
    raw_defs: usize,
    raw_uses: usize,
    w_defs: usize,
    w_uses: usize,
    w_phi_uses: usize,
    w_call_uses: usize,
    w_mem_uses: usize,
    w_alu_uses: usize,
    w_term_uses: usize,
    w_other_uses: usize,
    w_asm_uses: usize,
    addr_defs: usize,
    call_defs: usize,
}

fn base_of(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ver))
            if !base.is_empty() && !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        },
        _ => name,
    }
}

fn kind_class(kind: &InstKind) -> &'static str {
    match kind {
        InstKind::Call { .. } | InstKind::Invoke { .. } => "call",
        InstKind::Load { .. }
        | InstKind::Store { .. }
        | InstKind::IndexLoad { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberLoad { .. }
        | InstKind::MemberStore { .. }
        | InstKind::MemberAddr { .. }
        | InstKind::IndexAddr { .. } => "mem",
        InstKind::Bin { .. }
        | InstKind::Un { .. }
        | InstKind::Cast { .. }
        | InstKind::Select { .. } => "alu",
        InstKind::InlineAsm { .. } => "asm",
        _ => "other",
    }
}

fn ensure<'a>(map: &'a mut BTreeMap<String, Agg>, v: &SsaVar) -> &'a mut Agg {
    let e = map.entry(v.base.clone()).or_default();
    e.versions.insert(v.name());
    e.ty_size = e.ty_size.max(v.ty.size());
    let b = bindable_ty(&v.ty);
    e.bindable = Some(e.bindable.map_or(b, |old| old && b));
    e
}

fn bump_def(map: &mut BTreeMap<String, Agg>, v: &SsaVar, w: usize, kind: &InstKind) {
    let e = ensure(map, v);
    e.raw_defs += 1;
    e.raw_accesses += 1;
    e.weighted_accesses += w;
    e.w_defs += w;
    if matches!(
        kind,
        InstKind::AddrOf { .. } | InstKind::MemberAddr { .. } | InstKind::IndexAddr { .. }
    ) {
        e.addr_defs += 1;
    }
    if matches!(kind, InstKind::Call { .. } | InstKind::Invoke { .. }) {
        e.call_defs += 1;
    }
}

fn bump_use(map: &mut BTreeMap<String, Agg>, v: &SsaVar, w: usize, class: &str) {
    let e = ensure(map, v);
    e.raw_uses += 1;
    e.raw_accesses += 1;
    e.weighted_accesses += w;
    e.w_uses += w;
    match class {
        "phi" => e.w_phi_uses += w,
        "call" => e.w_call_uses += w,
        "mem" => e.w_mem_uses += w,
        "alu" => e.w_alu_uses += w,
        "term" => e.w_term_uses += w,
        "asm" => e.w_asm_uses += w,
        _ => e.w_other_uses += w,
    }
}

/// 收集逐基名的访问形态统计与加权 call 点数（影子账本和候选打分共用同一份遍历）。
fn collect_agg(func: &Function, depth: &HashMap<String, u32>) -> (BTreeMap<String, Agg>, usize) {
    let mut map: BTreeMap<String, Agg> = BTreeMap::new();
    let mut call_site_weight: usize = 0;
    for p in &func.params {
        ensure(&mut map, p);
    }
    for bname in &func.block_order {
        let Some(bb) = func.blocks.get(bname) else {
            continue;
        };
        let w = 1usize << depth.get(bname).copied().unwrap_or(0).min(3);
        for phi in &bb.phis {
            ensure(&mut map, &phi.dest);
            for (src, _) in &phi.incoming {
                bump_use(&mut map, src, w, "phi");
            }
        }
        for inst in &bb.insts {
            if matches!(inst.kind, InstKind::Call { .. } | InstKind::Invoke { .. }) {
                call_site_weight += w;
            }
            let class = kind_class(&inst.kind);
            for v in kind_operand_ssa_vars(&inst.kind) {
                bump_use(&mut map, &v, w, class);
            }
            if let Some(d) = &inst.dest {
                bump_def(&mut map, d, w, &inst.kind);
            }
        }
        for v in term_operand_ssa_vars(&bb.term) {
            bump_use(&mut map, &v, w, "term");
        }
    }
    (map, call_site_weight)
}

/// 影子模型的候选排序分（`DCC_HOME_COST_DRIVE=1` 用）：与账本里的 `net`
/// 同一口径（callee-saved 池，不含延伸池的 `ext_call_cost`），返回 基名 → 分值。
/// 未开影子诊断也能调用；只在显式实验开关下参与分配排序。
#[derive(Clone, Copy)]
struct ModelCoeffs {
    mem_w: f64,
    alu_w: f64,
    call_w: f64,
    call_gain_w: f64,
    call_ratio_w: f64,
    temp_scale: f64,
    temp_ext: f64,
}

fn coeff(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

/// 标定后的默认系数（2026-12-17 SQLite main/testset A/B）：
/// - `mem_w=+0.5` / `alu_w=-0.25`：发射形态加权；内存基址/指针访问收益高，
///   纯 ALU 右值收益低（Stack 下已有内存源折叠）。
/// - `call_w=0.5`：普通 call 使用压力。
/// - `call_gain_w=0`：局部变量的 call 实参使用不计入家收益（形参保留，如
///   getPageNormal 的 `pgno`）；配合 `call_ratio_w=1.5`（按加权 call/w 占比，
///   不再混用 raw 访问作分母）把 `sqlite3BtreeTransferRow` 的 `aIn` 压到
///   `pBt` 之下（该函数动态 Ir 由 +1.4M 转 −2.1M），同时修复旧口径在
///   `luaV_execute` 上因循环加权分母不一致误杀 `rc/result/t` 的问题。
/// - `temp_scale=0` / `temp_ext=1`：三次合成临时值进家实验（质量文档
///   §2.23–§2.25）全负；当前发射器下临时值读写仍经求值寄存器，直接收益折 0，
///   再计占用外部性 1，确保模型对合成临时值给负分。
fn default_coeffs() -> ModelCoeffs {
    ModelCoeffs {
        mem_w: 0.5,
        alu_w: 0.25,
        call_w: 0.5,
        call_gain_w: 0.0,
        call_ratio_w: 1.5,
        temp_scale: 0.0,
        temp_ext: 1.0,
    }
}

fn model_coeffs() -> ModelCoeffs {
    static C: std::sync::OnceLock<ModelCoeffs> = std::sync::OnceLock::new();
    let d = default_coeffs();
    *C.get_or_init(|| ModelCoeffs {
        mem_w: coeff("DCC_HOME_MEM_W", d.mem_w),
        alu_w: coeff("DCC_HOME_ALU_W", d.alu_w),
        call_w: coeff("DCC_HOME_CALL_W", d.call_w),
        call_gain_w: coeff("DCC_HOME_CALL_GAIN_W", d.call_gain_w),
        call_ratio_w: coeff("DCC_HOME_CALL_RATIO_W", d.call_ratio_w),
        temp_scale: coeff("DCC_HOME_TEMP_SCALE", d.temp_scale),
        temp_ext: coeff("DCC_HOME_TEMP_EXT", d.temp_ext),
    })
}

/// 单个值的模型分。账本与排序共用这一份口径，避免诊断与决策漂移。
fn value_cost_core(
    is_user: bool,
    is_param: bool,
    w_access: f64,
    w_phi: usize,
    w_call: usize,
    w_mem: usize,
    w_alu: usize,
    version_count: usize,
    shape: bool,
    c: ModelCoeffs,
) -> (f64, f64, f64, f64) {
    // 形参的 call 使用常是热路径传参（如 getPageNormal 的 pgno）；局部变量的
    // call 实参暂存反而稀释家收益。`call_gain_w` 只折局部变量的 call 收益。
    let call_gain = if is_param {
        0.0
    } else {
        (c.call_gain_w - 1.0) * w_call as f64
    };
    let raw_gain = if shape {
        w_access + call_gain + c.mem_w * w_mem as f64 - c.alu_w.abs() * w_alu as f64
    } else {
        w_access + call_gain
    };
    let gain = if is_user {
        raw_gain
    } else {
        raw_gain * c.temp_scale - c.temp_ext
    };
    let mut pressure = c.call_w * w_call as f64;
    if w_access > 0.0 {
        let ratio = w_call as f64 / w_access;
        if ratio > 0.5 {
            pressure += c.call_ratio_w * w_call as f64 * (ratio - 0.5);
        }
    }
    let split = if version_count > 1 {
        0.5 * w_phi as f64 + 0.25 * (version_count - 1) as f64
    } else {
        0.0
    };
    (gain, pressure, split, gain - pressure - split)
}

fn value_cost(
    is_user: bool,
    is_param: bool,
    w_access: f64,
    a: &Agg,
    shape: bool,
    c: ModelCoeffs,
) -> (f64, f64, f64, f64) {
    value_cost_core(
        is_user,
        is_param,
        w_access,
        a.w_phi_uses,
        a.w_call_uses,
        a.w_mem_uses,
        a.w_alu_uses,
        a.versions.len(),
        shape,
        c,
    )
}

/// 候选打分专用的轻量聚合：避免旧 `collect_agg` 在每个操作数上
/// `base.clone()` + `SsaVar::name()` 分配，也把循环加权并入同一遍扫描。
#[derive(Default)]
struct FastAgg {
    first_version: Option<u32>,
    more_versions: Vec<u32>,
    raw_accesses: usize,
    weighted_accesses: usize,
    w_phi_uses: usize,
    w_call_uses: usize,
    w_mem_uses: usize,
    w_alu_uses: usize,
}

impl FastAgg {
    fn note_version(&mut self, v: u32) {
        match self.first_version {
            None => self.first_version = Some(v),
            Some(first) => {
                if first != v && !self.more_versions.contains(&v) {
                    self.more_versions.push(v);
                }
            },
        }
    }

    fn version_count(&self) -> usize {
        if self.first_version.is_some() {
            1 + self.more_versions.len()
        } else {
            0
        }
    }
}

fn fast_ensure<'a, 'b>(map: &'a mut HashMap<&'b str, FastAgg>, v: &'b SsaVar) -> &'a mut FastAgg {
    if !map.contains_key(v.base.as_str()) {
        map.insert(v.base.as_str(), FastAgg::default());
    }
    let e = map.get_mut(v.base.as_str()).unwrap();
    e.note_version(v.version);
    e
}

fn fast_bump_use<'b>(map: &mut HashMap<&'b str, FastAgg>, v: &'b SsaVar, w: usize, class: &str) {
    let e = fast_ensure(map, v);
    e.raw_accesses += 1;
    e.weighted_accesses += w;
    match class {
        "phi" => e.w_phi_uses += w,
        "call" => e.w_call_uses += w,
        "mem" => e.w_mem_uses += w,
        "alu" => e.w_alu_uses += w,
        _ => {},
    }
}

fn fast_bump_def<'b>(map: &mut HashMap<&'b str, FastAgg>, v: &'b SsaVar, w: usize) {
    let e = fast_ensure(map, v);
    e.raw_accesses += 1;
    e.weighted_accesses += w;
}

fn for_each_term_ssa_var<'a>(t: &'a Terminator, mut f: impl FnMut(&'a SsaVar)) {
    let mut take = |o: &'a Operand| match o {
        Operand::Var(v) => f(v),
        Operand::Phi(pairs) => {
            for (v, _) in pairs {
                f(v);
            }
        },
        _ => {},
    };
    match t {
        Terminator::Ret { val: Some(o) }
        | Terminator::Branch { cond: o, .. }
        | Terminator::SwitchTable { idx: o, .. }
        | Terminator::Dispatch { target: o, .. } => take(o),
        _ => {},
    }
}

/// 无环函数所有块循环深度恒为 0；省掉支配树计算。
/// 用稠密下标做 Kahn 拓扑，避免给每个块分配后继 Vec/字符串键。
fn cfg_has_cycle(func: &Function) -> bool {
    let n = func.blocks.len();
    if n < 2 {
        return false;
    }
    let names: Vec<&str> = func.blocks.keys().map(|k| k.as_str()).collect();
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, name) in names.iter().enumerate() {
        index.insert(*name, i);
    }
    let mut indeg = vec![0u32; n];
    fn for_each_succ<'a>(t: &'a Terminator, mut f: impl FnMut(&'a str)) {
        match t {
            Terminator::Jump(s) => f(s),
            Terminator::Branch { t, f: ff, .. } => {
                f(t);
                f(ff);
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for x in targets {
                    f(x);
                }
                if !targets.iter().any(|x| x == default) {
                    f(default);
                }
            },
            Terminator::Dispatch { targets, .. } => {
                for x in targets {
                    f(x);
                }
            },
            _ => {},
        }
    }
    for name in &names {
        if let Some(bb) = func.blocks.get(*name) {
            for_each_succ(&bb.term, |s| {
                if let Some(&j) = index.get(s) {
                    indeg[j] += 1;
                }
            });
        }
    }
    let mut stack: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut seen = 0usize;
    while let Some(i) = stack.pop() {
        seen += 1;
        if let Some(bb) = func.blocks.get(names[i]) {
            for_each_succ(&bb.term, |s| {
                if let Some(&j) = index.get(s) {
                    indeg[j] -= 1;
                    if indeg[j] == 0 {
                        stack.push(j);
                    }
                }
            });
        }
    }
    seen < n
}

pub(crate) fn candidate_score_map(func: &Function) -> HashMap<&str, f64> {
    let cyclic = cfg_has_cycle(func);
    let depth: Option<Vec<u32>> = if cyclic {
        Some(block_loop_depth_by_order(func))
    } else {
        None
    };
    let shape = home_cost_shape_enabled();
    let c = model_coeffs();
    static DUMP_FN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let dump_fn = DUMP_FN.get_or_init(|| std::env::var("DCC_HOME_COST_SCORE_FN").ok());
    let dump = dump_fn.as_deref() == Some(func.name.as_str());
    let mut map: HashMap<&str, FastAgg> = HashMap::new();
    for p in &func.params {
        fast_ensure(&mut map, p);
    }
    for (bi, bname) in func.block_order.iter().enumerate() {
        let Some(bb) = func.blocks.get(bname) else {
            continue;
        };
        let w = match &depth {
            Some(d) => 1usize << d.get(bi).copied().unwrap_or(0).min(3),
            None => 1,
        };
        for phi in &bb.phis {
            fast_ensure(&mut map, &phi.dest).weighted_accesses += w;
            for (src, _) in &phi.incoming {
                fast_bump_use(&mut map, src, w, "phi");
            }
        }
        for inst in &bb.insts {
            let class = kind_class(&inst.kind);
            for_each_inst_operand(&inst.kind, |o| {
                if let Operand::Var(v) = o {
                    fast_bump_use(&mut map, v, w, class);
                }
            });
            if let Some(d) = &inst.dest {
                fast_bump_def(&mut map, d, w);
            }
        }
        for_each_term_ssa_var(&bb.term, |v| fast_bump_use(&mut map, v, w, "term"));
    }
    let is_param = |name: &str| func.params.iter().any(|p| p.base == name);
    let mut out = HashMap::with_capacity(map.len());
    if dump {
        let mut names: Vec<&str> = map.keys().copied().collect();
        names.sort();
        for name in names {
            let a = &map[name];
            let w_access = a.weighted_accesses as f64;
            let param = is_param(name);
            let is_user = func.original_locals.contains(name) || param;
            let (_, _, _, net) = value_cost_core(
                is_user,
                param,
                w_access,
                a.w_phi_uses,
                a.w_call_uses,
                a.w_mem_uses,
                a.w_alu_uses,
                a.version_count(),
                shape,
                c,
            );
            eprintln!(
                "[home-cost-score] fn={} name={} user={} raw={} w={} mem={} alu={} call={} phi={}                  versions={} score={:.3}",
                func.name,
                name,
                is_user as u8,
                a.raw_accesses,
                w_access as usize,
                a.w_mem_uses,
                a.w_alu_uses,
                a.w_call_uses,
                a.w_phi_uses,
                a.version_count(),
                net
            );
            out.insert(name, net);
        }
        return out;
    }
    for (name, a) in &map {
        let w_access = a.weighted_accesses as f64;
        let param = is_param(name);
        let is_user = func.original_locals.contains(name) || param;
        let (_, _, _, net) = value_cost_core(
            is_user,
            param,
            w_access,
            a.w_phi_uses,
            a.w_call_uses,
            a.w_mem_uses,
            a.w_alu_uses,
            a.version_count(),
            shape,
            c,
        );
        out.insert(*name, net);
    }
    out
}

fn home_cost_shape_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_COST_SHAPE")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// 输出函数级影子账本。调用方只在 `shadow_enabled()` 时调，未开时零成本。
pub fn maybe_report(
    func: &Function,
    plan: &Plan,
    cross_bases: &std::collections::HashSet<String>,
    unstructured: bool,
) {
    if !shadow_enabled() {
        return;
    }
    let depth = block_loop_depth(func);
    let weighted = loop_weighted_accesses(func, &depth);
    let (map, call_site_weight) = collect_agg(func, &depth);
    let shape = home_cost_shape_enabled();
    let c = model_coeffs();

    // 当前家（按基名聚合；版本分裂时取第一个绑定名作展示，账本仍按基名汇总）。
    let mut kind_by_base: HashMap<&str, &'static str> = HashMap::new();
    for (name, reg) in &plan.bindings {
        kind_by_base
            .entry(base_of(name))
            .and_modify(|old| {
                if *old != "Reg(split)" && *old != *reg {
                    *old = "Reg(split)";
                }
            })
            .or_insert(reg);
    }
    for (name, _slot) in &plan.spilled {
        kind_by_base.entry(base_of(name)).or_insert("Spill");
    }

    // 合成临时值只有「重建后仍需落成真实局部」的那些才可能拿到家（其余会被内联进
    // 使用点，AST 里根本没有声明）；用重建器同一份内联计划过滤，避免把 5k+ 个
    // 不进 AST 的 IR 临时值算进候选总量。
    let inline_plan = super::inline_temps::plan_inlined_temps(func);

    // 先钉住「可能落成 AST 局部/值」的基名集合，干涉度只在这个集合内统计。
    let kept_bases: BTreeSet<String> = map
        .keys()
        .filter(|name| {
            if func.original_locals.contains(name.as_str())
                || func.params.iter().any(|p| p.base == **name)
            {
                true
            } else {
                !super::inline_temps::is_synthetic_temp_base(func, name)
                    || inline_plan.kept_temp_bases.contains(name)
            }
        })
        .cloned()
        .collect();

    // 干涉度：union 各版本的冲突基名集合（排除自己基名）。
    let iv = crate::ssa::liveness::compute(func);

    struct Row {
        name: String,
        class: &'static str,
        versions: usize,
        access: usize,
        weighted_access: usize,
        ty_size: usize,
        bindable: bool,
        cross_call: bool,
        current: String,
        raw_defs: usize,
        raw_uses: usize,
        w_defs: usize,
        w_uses: usize,
        w_phi: usize,
        w_call: usize,
        w_mem: usize,
        w_alu: usize,
        w_term: usize,
        w_other: usize,
        w_asm: usize,
        addr_defs: usize,
        call_defs: usize,
        conflicts: usize,
        gain: f64,
        pressure_cost: f64,
        split_cost: f64,
        ext_call_cost: f64,
        net: f64,
    }
    let mut rows: Vec<Row> = Vec::with_capacity(kept_bases.len());
    for (name, a) in &map {
        if !kept_bases.contains(name) {
            continue;
        }
        let class = if func.original_locals.contains(name) {
            "user"
        } else if func.params.iter().any(|p| p.base == *name) {
            "param"
        } else if super::inline_temps::is_synthetic_temp_base(func, name) {
            "synth"
        } else {
            "other"
        };
        let mut conflicts: BTreeSet<&str> = BTreeSet::new();
        for ver in &a.versions {
            for other in iv.conflicts_with(ver) {
                let ob = base_of(other);
                if ob != name.as_str() && kept_bases.contains(ob) {
                    conflicts.insert(ob);
                }
            }
        }
        let weighted_access = weighted.get(name).copied().unwrap_or(a.weighted_accesses);
        let is_user = class == "user" || class == "param";
        let (gain, pressure_cost, split_cost, base_net) =
            value_cost(is_user, class == "param", weighted_access as f64, a, shape, c);
        let cross_call = cross_bases.contains(name);
        let ext_call_cost = if cross_call { 2.0 * call_site_weight as f64 } else { 0.0 };
        // 净收益按 callee-saved 池估计：延伸池的每 call 存取单列 `ext_call_cost`，
        // 不混进当前默认池的排序里（默认延伸池关闭）。
        let net = base_net;
        rows.push(Row {
            name: name.clone(),
            class,
            versions: a.versions.len(),
            access: a.raw_accesses,
            weighted_access,
            ty_size: a.ty_size,
            bindable: a.bindable.unwrap_or(false),
            cross_call,
            current: kind_by_base
                .get(name.as_str())
                .copied()
                .unwrap_or("Stack")
                .to_string(),
            raw_defs: a.raw_defs,
            raw_uses: a.raw_uses,
            w_defs: a.w_defs,
            w_uses: a.w_uses,
            w_phi: a.w_phi_uses,
            w_call: a.w_call_uses,
            w_mem: a.w_mem_uses,
            w_alu: a.w_alu_uses,
            w_term: a.w_term_uses,
            w_other: a.w_other_uses,
            w_asm: a.w_asm_uses,
            addr_defs: a.addr_defs,
            call_defs: a.call_defs,
            conflicts: conflicts.len(),
            gain,
            pressure_cost,
            split_cost,
            ext_call_cost,
            net,
        });
    }
    rows.sort_by(|x, y| y.net.total_cmp(&x.net).then_with(|| x.name.cmp(&y.name)));
    let top: usize = std::env::var("DCC_HOME_COST_TOP")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let shown = if top == 0 { rows.len() } else { rows.len().min(top) };
    let bound_reg = rows
        .iter()
        .filter(|r| r.current != "Stack" && r.current != "Spill")
        .count();
    let spilled = rows.iter().filter(|r| r.current == "Spill").count();
    let stack_like = rows.len().saturating_sub(bound_reg + spilled);
    let total_net: f64 = rows.iter().map(|r| r.net).sum();
    eprintln!(
        "[home-cost-summary] fn={} chan={} values={} user={} synth={} reg={} spill={} stack={} \
         call_sites_w={} total_net={:.2}",
        func.name,
        if unstructured { "unstructured" } else { "structured" },
        rows.len(),
        rows.iter().filter(|r| r.class == "user").count(),
        rows.iter().filter(|r| r.class == "synth").count(),
        bound_reg,
        spilled,
        stack_like,
        call_site_weight,
        total_net
    );
    for r in rows.iter().take(shown) {
        eprintln!(
            "[home-cost-value] fn={} name={} class={} versions={} size={} bindable={} \
             access={} w_access={} defs={}/{} uses={}/{} phi={} call={} mem={} alu={} \
             term={} other={} asm={} addrdefs={} calldefs={} cross_call={} conflicts={} \
             cur={} gain={:.2} pressure={:.2} split={:.2} ext_call={:.2} net={:.2}",
            func.name,
            r.name,
            r.class,
            r.versions,
            r.ty_size,
            r.bindable,
            r.access,
            r.weighted_access,
            r.raw_defs,
            r.w_defs,
            r.raw_uses,
            r.w_uses,
            r.w_phi,
            r.w_call,
            r.w_mem,
            r.w_alu,
            r.w_term,
            r.w_other,
            r.w_asm,
            r.addr_defs,
            r.call_defs,
            r.cross_call,
            r.conflicts,
            r.current,
            r.gain,
            r.pressure_cost,
            r.split_cost,
            r.ext_call_cost,
            r.net
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agg(
        versions: usize,
        raw_accesses: usize,
        w_accesses: usize,
        w_call: usize,
        w_mem: usize,
        w_alu: usize,
    ) -> Agg {
        let mut vers = BTreeSet::new();
        for i in 0..versions {
            vers.insert(format!("v{i}"));
        }
        Agg {
            versions: vers,
            ty_size: 4,
            bindable: Some(true),
            raw_accesses,
            weighted_accesses: w_accesses,
            raw_defs: 1,
            raw_uses: raw_accesses.saturating_sub(1),
            w_defs: 1,
            w_uses: w_accesses.saturating_sub(1),
            w_phi_uses: 0,
            w_call_uses: w_call,
            w_mem_uses: w_mem,
            w_alu_uses: w_alu,
            w_term_uses: 0,
            w_other_uses: 0,
            w_asm_uses: 0,
            addr_defs: 0,
            call_defs: 0,
        }
    }

    fn net(is_user: bool, w_accesses: usize, a: &Agg) -> f64 {
        let c = default_coeffs();
        let (_, _, _, net) = value_cost(is_user, false, w_accesses as f64, a, true, c);
        net
    }

    /// 历史质量文档 §2.23–§2.25 的三次临时值进家实验全是负收益；标定后的
    /// 影子模型必须对三种准入口径都给出负分（否则默认门控会再次放行）。
    #[test]
    fn model_reproduces_three_negative_temp_home_experiments() {
        // §2.23 朴素加入全部合成临时值：最高分样例 `_tpost_1383`（w=24, mem=16）
        // 在用户局部口径下是明显正收益，但作为合成临时值必须为负。
        let hot_temp = agg(1, 3, 24, 0, 16, 0);
        assert!(net(true, 24, &hot_temp) > 0.0);
        assert!(net(false, 24, &hot_temp) < 0.0);

        // §2.24 只复用用户已占号槽（单版本、无 call/phi 外部性）：即使不新增
        // callee-saved 占号，临时值本身经求值寄存器搬运仍无直接收益，分数为负。
        let reused = agg(1, 3, 12, 0, 8, 0);
        assert_eq!(net(false, 12, &reused), -1.0);

        // §2.25 再排除 Call/Invoke 实参与跨 call 基名（call=0、无 phi）：模型
        // 仍不能把剩余临时值转正。
        let filtered = agg(1, 2, 4, 0, 0, 0);
        assert!(net(false, 4, &filtered) < 0.0);
    }

    /// `call_gain_w=0` + `call_ratio_w=1.5` 的标定靶点：TransferRow 的 `aIn`
    /// 必须低于 `pBt`，而 getPageNormal 的形参 `pgno` 保留 call 收益不被误伤。
    #[test]
    fn call_ratio_penalty_reorders_transfer_row_without_hurting_pgno() {
        let c = default_coeffs();
        let a_in = agg(1, 11, 32, 9, 0, 10);
        let p_bt = agg(1, 12, 17, 4, 12, 0);
        let pgno = agg(1, 12, 14, 6, 0, 8);
        let score = |a: &Agg, is_param: bool| {
            value_cost(true, is_param, a.weighted_accesses as f64, a, true, c).3
        };
        assert!(
            score(&a_in, false) < score(&p_bt, false),
            "aIn={} pBt={}",
            score(&a_in, false),
            score(&p_bt, false)
        );
        assert!(score(&pgno, true) > 0.0);
        // 同样的 call 占比，形参保留 call 收益（pgno 不被误伤），局部变量被折价。
        let a_local = agg(1, 12, 14, 6, 0, 8);
        assert!(score(&a_local, true) > score(&a_local, false));
    }
}
