// src/codegen/x86_64/l1.rs — L1：整函数帧槽死存储消除
//
// 为什么需要它：发射器里大量合成临时量（`_tsubaddr_*` / `_tcall_*`）先落一次帧槽，
// 紧随其后的读又被块内转发成寄存器搬运，于是那条存槽在最终机器码里没有任何读者。
// 块内事实表只能看见「后面还有没有同槽读」，看不见**整函数范围内**有没有；
// 删掉已发字节又会移动后续所有位置，所以本模块走「预演一遍 → 建表 → 重放」：
//
//   1. 在子 Codegen 上按原样编译一遍函数，拿到最终机器指令流（`insn_records`）；
//   2. 用 `region::frame_use` 按字节区间算「写过但从未被读过」的帧槽范围；
//      地址逃逸 / 不可定形访问 / volatile / 内联汇编一律放弃整个函数；
//   3. 在真正的 Codegen 上重放同一函数。重放时只在**编码前**跳过那些落在死区间
//      里的纯存储字节，但照常 `observe_block`、照常更新窥孔窗口 —— 这样后续
//      前递/窥孔看到的指令流与预演完全一致，不会出现「删了存槽，后面却真的从
//      未写过的槽读」。
//
// 位置不需要符号化：第二遍是从头重新编码，标签、重定位、行号、`-S` 文本都按
// 缩减后的真实字节重新生成。

use crate::ast::{FuncDecl, Program};
use crate::codegen::x86_64::blockopt::{CallPolicy, Verdict, R_LOADSLOT, R_SLOT};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
use crate::codegen::x86_64::region;
use std::collections::{HashMap, HashSet};

fn l1_enabled(cg: &crate::codegen::x86_64::Codegen) -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| {
        std::env::var("DCC_L1")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    });
    // 只接优化档：-O0/-O1 的产物字节保持历史形状。调试信息 + 消毒器不在本层动，
    // 它们对「槽里有没有值」有自己的可观察约定。
    on && cg.opt_level >= 2
        && cg.debug_level == 0
        && !cg.kasan
        && !cg.bounds_check
        && cg.l1_depth == 0
}

impl crate::codegen::x86_64::Codegen {
    /// 顶层函数发射入口。启用 L1 时先在子实例上预演一遍，再在原实例上重放。
    pub(crate) fn compile_func_l1(&mut self, f: &FuncDecl, prog: &Program) {
        // MIR emits its own complete frame/spill code and does not consume L1
        // replay tables.  Probe MIR once first: on success we avoid compiling
        // the function twice under L1; on failure we roll back the header
        // bytes and run the normal legacy L1 dry/replay path (preserving
        // byte-identical legacy fallback output).
        if crate::codegen::x86_64::mir::is_enabled_at(self.opt_level) && !self.mir_suppress {
            match crate::codegen::x86_64::mir::candidate_reject_reason(self, f) {
                None => {
                    let code_len = self.code.len();
                    let pending_len = self.pending.len();
                    let asm_insn_len = self.asm_insn_log.len();
                    let insn_rec_len = self.insn_records.len();
                    let next_label = self.next_label;
                    let sym_name = self.resolve_asm_label(&f.name.name).to_string();
                    let old_label = self.labels.get(&sym_name).copied();
                    self.mir_probe_succeeded = false;
                    self.mir_probe_only = true;
                    self.compile_func(f, prog);
                    self.mir_probe_only = false;
                    if self.mir_probe_succeeded {
                        return;
                    }
                    self.code.truncate(code_len);
                    self.pending.truncate(pending_len);
                    self.asm_insn_log.truncate(asm_insn_len);
                    self.insn_records.truncate(insn_rec_len);
                    self.next_label = next_label;
                    match old_label {
                        Some(v) => {
                            self.labels.insert(sym_name, v);
                        },
                        None => {
                            self.labels.remove(&sym_name);
                        },
                    }
                },
                Some(reason) if reason == "not-in-mir-subset" => {
                    // Explicit DCC_MIR_ONLY/SKIP filter: not a MIR failure.
                    if std::env::var_os("DCC_MIR_DIAG").is_some() {
                        eprintln!("MIRDIAG fallback fn={} reason={}", f.name.name, reason);
                    }
                },
                Some(reason) => {
                    crate::codegen::x86_64::mir::report_mir_reject(self, f, reason);
                },
            }
        }
        // Any function reaching the legacy path cannot be handled by MIR
        // (failed probe or cheap pre-filter); suppress the duplicate MIR
        // attempts during legacy dry/replay and nested function emission.
        let mir_was_suppressed = self.mir_suppress;
        if crate::codegen::x86_64::mir::is_enabled_at(self.opt_level) {
            self.mir_suppress = true;
        }
        if !l1_enabled(self) {
            self.compile_func(f, prog);
            self.mir_suppress = mir_was_suppressed;
            return;
        }
        self.l1_depth = 1;
        self.l1_dropped = 0;
        // 预演实例跨函数复用：逐函数新建会整份克隆 string_pool/rodata/全局表。
        let mut dry = match self.l1_dry.take() {
            Some(d) => d,
            None => Box::new(self.l1_dry_child()),
        };
        dry.mir_suppress = self.mir_suppress;
        let rec_start = dry.insn_records.len();
        let pending_start = dry.pending.len();
        let trace_start = dry.l1_trace.len();
        let asm_start = dry.asm_insn_log.len();
        let passthrough_start = dry.asm_passthrough_regions.len();
        dry.l1_ordinal = 0;
        dry.l1_collect = true;
        dry.compile_func(f, prog);
        let has_asm = dry.asm_insn_log.len() != asm_start
            || dry.asm_passthrough_regions.len() != passthrough_start;
        let records = &dry.insn_records[rec_start..];
        let trace = &dry.l1_trace[trace_start..];
        let safe = dead_slot_ranges(&dry, records, has_asm);
        let (ranges, forward) = match safe {
            Some(r) => {
                let forward =
                    forward_plan(&dry, records, trace, &dry.pending[pending_start..], has_asm);
                (r, forward)
            },
            None => (Vec::new(), HashMap::new()),
        };
        if std::env::var_os("DCC_L1_TRACE").is_some() {
            eprintln!(
                "dcc: l1 {} dead_ranges={} forward={} records={}",
                f.name.name,
                ranges.len(),
                forward.len(),
                records.len()
            );
        }
        let (lea_drop, mem_replace) =
            lea_mem_plan(&dry, trace, &dry.pending[pending_start..], has_asm);
        let mdrop = movslq_drop_plan(trace);
        dry.insn_records.truncate(rec_start);
        dry.l1_trace.truncate(trace_start);
        let prev = std::mem::take(&mut self.l1_dead_ranges);
        self.l1_dead_ranges = ranges;
        self.l1_ordinal = 0;
        self.l1_forward = forward;
        self.l1_lea_drop = lea_drop;
        self.l1_mem_replace = mem_replace;
        self.l1_movslq_drop = mdrop;
        self.compile_func(f, prog);
        self.l1_forward.clear();
        self.l1_lea_drop.clear();
        self.l1_mem_replace.clear();
        self.l1_movslq_drop.clear();
        self.l1_dead_ranges = prev;
        self.l1_dry = Some(dry);
        if std::env::var_os("DCC_L1_STAT").is_some() && self.l1_dropped != 0 {
            eprintln!("dcc: l1-drop {} stores={}", f.name.name, self.l1_dropped);
        }
        self.l1_depth = 0;
        self.mir_suppress = mir_was_suppressed;
    }

    fn l1_dry_child(&self) -> Self {
        let mut dry = Self::codegen_from_parallel(self.parallel_emit_ctx());
        dry.parallel_codegen = false;
        dry.bounds_check = self.bounds_check;
        dry.trapv = self.trapv;
        dry.kasan = self.kasan;
        dry.stack_depth_min = self.stack_depth_min;
        dry.fenv_access = self.fenv_access;
        dry.fp_contract = self.fp_contract;
        dry.cx_limited_range = self.cx_limited_range;
        dry.l1_depth = 1;
        dry
    }

    /// 重放时核对：当前自然指令仍是预演里那条帧槽读。
    pub(crate) fn l1_same_frame_load(&self, cur: &Insn, expected: &Insn) -> bool {
        match (&cur.op, &expected.op) {
            (
                X86_64Opcode::MovRm {
                    width: a,
                    dst: O::Reg(ad, _),
                    src: O::Mem(am),
                    rip_relative: false,
                    ..
                },
                X86_64Opcode::MovRm {
                    width: b,
                    dst: O::Reg(bd, _),
                    src: O::Mem(bm),
                    rip_relative: false,
                    ..
                },
            ) => a == b && ad == bd && am == bm,
            (
                X86_64Opcode::MovExt {
                    sign: asgn,
                    from: af,
                    to: at,
                    dst: O::Reg(ad, _),
                    src: O::Mem(am),
                    ..
                },
                X86_64Opcode::MovExt {
                    sign: bsgn,
                    from: bf,
                    to: bt,
                    dst: O::Reg(bd, _),
                    src: O::Mem(bm),
                    ..
                },
            ) => asgn == bsgn && af == bf && at == bt && ad == bd && am == bm,
            _ => false,
        }
    }

    /// 当前这条最终指令是不是「对死帧槽的纯存储」。
    ///
    /// 只认 `mov [r13+disp], reg/imm`：这是编译器临时量落槽的唯一形态，也避免
    /// `pop [槽]` 一类同时改 `%rsp` 的指令被误删。写入区间必须**全部**落在死区间；
    /// 任何一次读、地址逃逸或不可定形访问都直接放弃。
    pub(crate) fn l1_store_is_dead(&self, insn: &crate::codegen::x86_64::insn::Insn) -> bool {
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        if self.l1_dead_ranges.is_empty() {
            return false;
        }
        match &insn.op {
            X86_64Opcode::MovRm {
                dst: O::Mem(_),
                src: O::Reg(_, _) | O::Imm(_),
                rip_relative: false,
                ..
            } => {},
            _ => return false,
        }
        let u = region::frame_use(insn);
        if u.opaque || u.addr_escape {
            return false;
        }
        let mut saw_store = false;
        for a in &u.exact {
            if a.len == 0 || a.dir.reads() {
                return false;
            }
            if !a.dir.writes() {
                continue;
            }
            saw_store = true;
            let lo = a.slot;
            let hi = lo + a.len as i64;
            if !self
                .l1_dead_ranges
                .iter()
                .any(|&(dlo, dhi)| dlo <= lo && hi <= dhi)
            {
                return false;
            }
        }
        saw_store
    }
}

/// 预演产物里「写过、但整个函数没有任何读与它相交」的帧槽字节区间。
///
/// 返回空 = 本函数不参与 L1（有地址逃逸 / 不可定形访问 / volatile / 内联 asm）。
fn dead_slot_ranges(
    cg: &crate::codegen::x86_64::Codegen,
    records: &[(u64, Insn)],
    has_asm: bool,
) -> Option<Vec<(i64, i64)>> {
    let fg = &cg.frame_guard;
    if has_asm
        || !cg.volatile_frames.is_empty()
        || cg.cur_func_has_alloca
        || fg.vla
        || fg.inline_asm
        || fg.returns_twice
        || fg.volatile_obj
        || fg.nested_fn
        || fg.variadic
    {
        return None;
    }
    let mut reads: Vec<(i64, i64)> = Vec::new();
    let mut writes: Vec<(i64, i64)> = Vec::new();
    for (_, insn) in records {
        if let crate::codegen::x86_64::opcode::X86_64Opcode::Raw { bytes, .. } = &insn.op {
            if crate::codegen::x86_64::blockopt::raw_frame_addr_escape(bytes) {
                return None;
            }
        }
        let u = region::frame_use(insn);
        if u.opaque || u.addr_escape {
            return None;
        }
        for a in u.exact {
            if a.len == 0 {
                return None;
            }
            let r = (a.slot, a.slot + a.len as i64);
            if a.dir.reads() {
                reads.push(r);
            }
            if a.dir.writes() {
                writes.push(r);
            }
        }
    }
    let overlaps = |a: (i64, i64), b: (i64, i64)| a.0 < b.1 && b.0 < a.1;
    let mut dead: Vec<(i64, i64)> = writes
        .into_iter()
        .filter(|w| !reads.iter().any(|r| overlaps(*w, *r)))
        .collect();
    dead.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (lo, hi) in dead {
        match merged.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    Some(merged)
}

/// 预演产物的前向跨块槽事实：在每条仍为「帧槽读」的指令上，若所有前驱路径都
/// 证明该槽等于某个号，就记录「调用序号 -> 寄存器搬运」。只沿**前向**边传播；
/// 有回边 / 间接跳转 / 内联汇编的函数整体放弃。调用一律清槽（`no_relax`），
/// 地址逃逸的写会由 `BlockState::observe` 的 foreign-store 通道清掉。
fn forward_plan(
    cg: &crate::codegen::x86_64::Codegen,
    records: &[(u64, Insn)],
    trace: &[(usize, Insn)],
    pending: &[crate::codegen::x86_64::PendingJump],
    has_asm: bool,
) -> HashMap<usize, (Insn, Insn)> {
    use crate::codegen::x86_64::blockopt::BlockState;
    use crate::codegen::x86_64::JumpKind;
    use std::collections::VecDeque;

    if has_asm || records.is_empty() || trace.len() != records.len() {
        return HashMap::new();
    }
    let first = records[0].0;
    let last = records[records.len() - 1].0;
    let index_at_or_after = |pc: u64| -> Option<usize> {
        let i = records.partition_point(|(p, _)| *p < pc);
        (i < records.len()).then_some(i)
    };
    let index_of = |pc: u64| -> Option<usize> {
        let i = records.partition_point(|(p, _)| *p < pc);
        (i < records.len() && records[i].0 == pc).then_some(i)
    };

    let mut jump_at: HashMap<usize, (usize, JumpKind)> = HashMap::new();
    let mut starts: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    starts.insert(0);
    for p in pending {
        if p.at < first || p.at > last {
            continue;
        }
        let Some(src) = index_of(p.at) else {
            return HashMap::new();
        };
        let target = cg.labels.get(&p.target).copied();
        match target {
            Some(tpc) if (first..=last).contains(&tpc) => {
                let Some(dst) = index_at_or_after(tpc) else {
                    return HashMap::new();
                };
                jump_at.insert(src, (dst, p.kind));
                starts.insert(dst);
            },
            None if matches!(p.kind, JumpKind::Jmp) => {
                // 外部尾跳：本函数内没有后继，作为终止边处理。
                jump_at.insert(src, (usize::MAX, p.kind));
            },
            _ => return HashMap::new(),
        }
        starts.insert(src + 1);
    }
    // 终止指令也切块；间接跳转的目标集不可见，跨块前递整体放弃。
    for (i, (_, insn)) in records.iter().enumerate() {
        match &insn.op {
            X86_64Opcode::Jmp {
                pending_rel: false, ..
            }
            | X86_64Opcode::JmpRmMem { .. } => {
                return HashMap::new();
            },
            X86_64Opcode::Jcc { .. } => {
                if !jump_at.contains_key(&i) {
                    return HashMap::new();
                }
            },
            X86_64Opcode::Ret { .. } => {
                starts.insert(i + 1);
            },
            _ => {},
        }
        if jump_at.contains_key(&i) {
            starts.insert(i + 1);
        }
    }
    let starts: Vec<usize> = starts.into_iter().filter(|&i| i < records.len()).collect();
    let nblocks = starts.len();
    if nblocks == 0 {
        return HashMap::new();
    }
    let block_of = |idx: usize| -> usize {
        match starts.binary_search(&idx) {
            Ok(b) => b,
            Err(b) => b - 1,
        }
    };
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for b in 0..nblocks {
        let e = if b + 1 < nblocks { starts[b + 1] } else { records.len() };
        let last_i = e - 1;
        if let Some(&(dst, kind)) = jump_at.get(&last_i) {
            if dst != usize::MAX {
                succ[b].push(block_of(dst));
                if !matches!(kind, JumpKind::Jmp) {
                    // 条件跳转的落空边。
                    if e < records.len() {
                        succ[b].push(block_of(e));
                    }
                }
            }
            continue;
        }
        if matches!(records[last_i].1.op, X86_64Opcode::Ret { .. }) {
            continue;
        }
        if e < records.len() {
            succ[b].push(block_of(e));
        }
    }

    let rules = R_SLOT | R_LOADSLOT;
    let volatiles = &cg.volatile_frames;
    // 终止跳转本身不改槽/寄存器；边出口就是它执行前的状态。若在这里喂给
    // `observe`，raw jump 会在没有 R_RAW 的情况下走 catch-all `kill_all`，把刚
    // 建好的事实全擦掉（实测 11791 条指令的 VdbeExec 因此一条前递都没有）。
    let is_terminal = |i: usize| {
        jump_at.contains_key(&i)
            || matches!(records[i].1.op, X86_64Opcode::Ret { .. } | X86_64Opcode::JmpRmMem { .. })
    };
    let transfer = |from: usize, to: usize, mut st: BlockState| -> BlockState {
        for i in from..to {
            if is_terminal(i) {
                continue;
            }
            st.observe_at_call(&records[i].1, volatiles, CallPolicy::no_relax(), rules);
        }
        st
    };
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for b in 0..nblocks {
        for &s in &succ[b] {
            preds[s].push(b);
        }
    }
    let mut in_state: Vec<Option<BlockState>> = vec![None; nblocks];
    in_state[0] = Some(BlockState::default());
    let mut out_state: Vec<Option<BlockState>> = vec![None; nblocks];
    let mut queue: VecDeque<usize> = VecDeque::new();
    queue.push_back(0);
    while let Some(b) = queue.pop_front() {
        let Some(inp) = in_state[b] else { continue };
        let s = starts[b];
        let e = if b + 1 < nblocks { starts[b + 1] } else { records.len() };
        let out = transfer(s, e, inp);
        if out_state[b] == Some(out) {
            continue;
        }
        out_state[b] = Some(out);
        for &succ_b in &succ[b] {
            let new_in = match in_state[succ_b] {
                None => out,
                Some(cur) => {
                    let mut st = cur;
                    st.intersect_with(&out, false);
                    st
                },
            };
            if in_state[succ_b] != Some(new_in) {
                in_state[succ_b] = Some(new_in);
                queue.push_back(succ_b);
            }
        }
    }

    let mut plan = HashMap::new();
    for b in 0..nblocks {
        let s = starts[b];
        let e = if b + 1 < nblocks { starts[b + 1] } else { records.len() };
        let mut state = in_state[b].unwrap_or_default();
        for i in s..e {
            let insn = &records[i].1;
            if is_terminal(i) {
                continue;
            }
            if let Verdict::Replace(n) = state.decide(insn, volatiles, rules) {
                if is_frame_load(insn) && is_reg_move(&n) {
                    plan.insert(trace[i].0, (insn.clone(), *n));
                }
            }
            state.observe_at_call(insn, volatiles, CallPolicy::no_relax(), rules);
        }
    }
    // `preds` 只用于构图校验前的可读性；真正的前驱交集在入队更新里完成。
    let _ = preds;
    plan
}

/// 这条最终指令是不是一次可被前递的帧槽读。
fn is_frame_load(insn: &Insn) -> bool {
    match &insn.op {
        X86_64Opcode::MovRm {
            dst: O::Reg(_, _),
            src: O::Mem(m),
            rip_relative: false,
            ..
        } => m.base == Some(13) && m.index.is_none() && m.seg.is_none(),
        X86_64Opcode::MovExt {
            dst: O::Reg(_, _),
            src: O::Mem(m),
            ..
        } => m.base == Some(13) && m.index.is_none() && m.seg.is_none(),
        _ => false,
    }
}

/// `BlockState::decide` 的前递结果只该是寄存器到寄存器的搬运/扩展。
fn is_reg_move(insn: &Insn) -> bool {
    matches!(
        insn.op,
        X86_64Opcode::MovRm {
            dst: O::Reg(_, _),
            src: O::Reg(_, _),
            ..
        } | X86_64Opcode::MovExt {
            dst: O::Reg(_, _),
            src: O::Reg(_, _),
            ..
        }
    )
}

/// 单使用地址临时量折叠（`DCC_LEA_MEM_FOLD=0` 可回退）。
///
/// 预演产物里若 `lea disp(base),tmp` 的下一条调用正好是一条以 `tmp` 为基址、
/// 无 index/段的标量访存，且 `gp_reads_writes()` 能证明 `tmp` 在那条访存之后
/// **先被改写、没有任何读者**，那么这条 lea 的结果只有这一次使用：把它的
/// base/disp 并进访存操作数、删掉 lea 不改变任何寄存器最终值。
///
/// 与发射期 `fold_lea_self_load` 的分工：那条只看相邻两条且要求装载目的就是
/// lea 目的（自反）；本表看整函数活性，接住非自反的 load/store，这也是
/// SQLite 里 `lea -off(%r13),%rcx; mov %rax,(%rcx)` 这一大类的来源。
/// 有内联汇编 / 不可建模指令 / 间接跳转的函数整体放弃。
fn lea_mem_plan(
    cg: &crate::codegen::x86_64::Codegen,
    trace: &[(usize, Insn)],
    pending: &[crate::codegen::x86_64::PendingJump],
    has_asm: bool,
) -> (std::collections::HashSet<usize>, HashMap<usize, Insn>) {
    use crate::codegen::shared::asm_operand::Width;
    let mut drops = std::collections::HashSet::new();
    let mut repl = HashMap::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| {
        std::env::var("DCC_LEA_MEM_FOLD")
            .map(|v| v.trim() != "0")
            .unwrap_or(cg.opt_level >= 2)
    }) || has_asm
        || trace.len() < 2
        || cg.cur_func_has_alloca
    {
        return (drops, repl);
    }
    // 间接跳转的目标集不可见：跨越它的活性一律不可信。直接跳转/返回只是块
    // 边界：我们只在该 lea 到访存之间要求「相邻调用序号」，后面的读者扫描
    // 遇到不可建模指令就整条否决，所以不需要拒绝整函数。
    if trace
        .iter()
        .any(|(_, i)| matches!(i.op, X86_64Opcode::JmpRmMem { .. }))
    {
        let _ = pending;
        return (drops, repl);
    }
    let _ = pending;
    // 一条指令是否读某号：能建模的用读集；不能建模（call / Raw / 跳转 / SIMD）
    // 一律当屏障——保守放弃本条候选，不拿猜的读写集改机器码。
    let reads = |insn: &Insn, reg: u8| -> Option<bool> {
        let (r, _) = insn.op.gp_reads_writes()?;
        Some((r >> (reg & 15)) & 1 != 0)
    };
    let writes = |insn: &Insn, reg: u8| -> Option<bool> {
        let (_, w) = insn.op.gp_reads_writes()?;
        Some((w >> (reg & 15)) & 1 != 0)
    };

    for k in 0..trace.len() - 1 {
        let (ord_lea, lea) = &trace[k];
        let (ord_mem, mem) = &trace[k + 1];
        if *ord_mem != ord_lea + 1 {
            continue;
        }
        let (dst, base, disp) = match &lea.op {
            X86_64Opcode::Lea {
                dst: O::Reg(d, Width::B64),
                mem: m,
                rip_relative: false,
            } if m.index.is_none() && m.seg.is_none() => match m.base {
                Some(b) => (*d, b, m.disp),
                None => continue,
            },
            _ => continue,
        };
        if base == 4 || base == 13 || (base & 15) == (dst & 15) {
            // rsp/rbp 帧基交给已有的 emit 期折叠；base==dst 的自反 lea 会改 dst
            // 本身，删掉后访存拿到的是旧值，必须放弃。
            continue;
        }
        // 访存必须以 dst 为唯一基址、无 index/段/RIP；另一操作数不许读 dst。
        let mem_owned = match &mem.op {
            X86_64Opcode::MovRm {
                dst: O::Reg(_, _),
                src: O::Mem(m),
                rip_relative: false,
                ..
            }
            | X86_64Opcode::MovExt {
                dst: O::Reg(_, _),
                src: O::Mem(m),
                ..
            } if m.base == Some(dst) && m.index.is_none() && m.seg.is_none() => m.clone(),
            X86_64Opcode::MovRm {
                dst: O::Mem(m),
                src: O::Reg(s, _),
                rip_relative: false,
                ..
            } if m.base == Some(dst)
                && m.index.is_none()
                && m.seg.is_none()
                && (*s & 15) != (dst & 15) =>
            {
                m.clone()
            },
            _ => continue,
        };
        // 活到访存之后就不能删：向后扫到 dst 被改写为止；任何读（含不能建模的
        // 指令）都否决。lea 本身在访存前，控制流边界已经由上面的整函数扫描排除。
        let mut live = false;
        for (_, later) in &trace[k + 2..] {
            let Some(r) = reads(later, dst) else {
                live = true;
                break;
            };
            if r {
                live = true;
                break;
            }
            if writes(later, dst).unwrap_or(true) {
                break;
            }
        }
        if live {
            continue;
        }
        let Some(nd) = disp.checked_add(mem_owned.disp) else {
            continue;
        };
        let mut out = mem.clone();
        match &mut out.op {
            X86_64Opcode::MovRm { src: O::Mem(m), .. }
            | X86_64Opcode::MovExt { src: O::Mem(m), .. }
            | X86_64Opcode::MovRm { dst: O::Mem(m), .. } => {
                m.base = Some(base);
                m.disp = nd;
            },
            _ => unreachable!(),
        }
        out.gas_text = None; // 让 -S 渲染从改后的操作数重新生成
        drops.insert(*ord_lea);
        repl.insert(*ord_mem, out);
    }
    (drops, repl)
}

/// consumer-aware 的 32→64 符号扩展消除（`DCC_MOVSLQ_DROP=0` 可回退）。
///
/// 只收「自反 `movslq %eX,%rX` + 紧随其后的窄存 `%eX -> [mem]`」，并且整函数
/// 活性证明 `%rX` 在那次窄存之后、下一次改写之前没有读者。窄存只写低
/// 1/2/4 字节，扩展出来的高 32 位没有任何观察者；省掉它不改变任何后续值。
/// 这正是 SQLite 里 `movslq` 最大一块「存了就死」的形状；其余消费者（索引
/// 缩放、64 位 ALU、调用）仍需扩展，一律不动。
fn movslq_drop_plan(trace: &[(usize, Insn)]) -> std::collections::HashSet<usize> {
    use crate::codegen::shared::asm_operand::Width;
    let mut drops = std::collections::HashSet::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| {
        std::env::var("DCC_MOVSLQ_DROP")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    }) || trace.len() < 2
    {
        return drops;
    }
    let reads = |insn: &Insn, reg: u8| -> Option<bool> {
        let (r, _) = insn.op.gp_reads_writes()?;
        Some((r >> (reg & 15)) & 1 != 0)
    };
    let writes = |insn: &Insn, reg: u8| -> Option<bool> {
        let (_, w) = insn.op.gp_reads_writes()?;
        Some((w >> (reg & 15)) & 1 != 0)
    };
    // 只有**整字**写才让被扩展的号重新可用：8/16 位写留着高半的旧值，
    // 之后一次 64 位读仍会看见「省掉符号扩展」的残值。
    let full_write = |insn: &Insn, reg: u8| -> bool {
        let hit = |d: &O| matches!(d, O::Reg(d, _) if (d & 15) == (reg & 15));
        match &insn.op {
            X86_64Opcode::MovRm {
                width: Width::B32 | Width::B64,
                dst,
                ..
            }
            | X86_64Opcode::ImulRm {
                width: Width::B32 | Width::B64,
                dst,
                ..
            } => hit(dst),
            X86_64Opcode::AluRm {
                op,
                width: Width::B32 | Width::B64,
                dst,
                ..
            } if !matches!(
                op,
                crate::codegen::x86_64::opcode::AluOp::Cmp
                    | crate::codegen::x86_64::opcode::AluOp::Test
            ) =>
            {
                hit(dst)
            },
            X86_64Opcode::MovExt {
                to: Width::B32 | Width::B64,
                dst,
                ..
            } => hit(dst),
            X86_64Opcode::Lea {
                dst: O::Reg(d, Width::B64),
                ..
            } => (d & 15) == (reg & 15),
            _ => false,
        }
    };
    for k in 0..trace.len() - 1 {
        let (ord_ext, ext) = &trace[k];
        let (ord_store, store) = &trace[k + 1];
        if *ord_store != ord_ext + 1 {
            continue;
        }
        let reg = match &ext.op {
            X86_64Opcode::MovExt {
                sign: true,
                from: Width::B32,
                to: Width::B64,
                dst: O::Reg(d, _),
                src: O::Reg(s, _),
                rip_relative: false,
            } if d == s => *d,
            _ => continue,
        };
        // 紧随者必须是窄存：mem <- 同一个号的 32/16/8 位视图。
        let narrow = match &store.op {
            X86_64Opcode::MovRm {
                width: Width::B8 | Width::B16 | Width::B32,
                dst: O::Mem(m),
                src: O::Reg(s, _),
                rip_relative: false,
            } => {
                // `%eX -> (%rX)` 这一类里 rX 还是**地址基址**：省掉扩展会
                // 改变访存地址，绝不能折。index 同理。
                *s == reg
                    && m.base.map(|b| (b & 15) != (reg & 15)).unwrap_or(true)
                    && m.index.map(|i| (i.0 & 15) != (reg & 15)).unwrap_or(true)
            },
            _ => false,
        };
        if !narrow {
            continue;
        }
        let mut live = false;
        for (_, later) in &trace[k + 2..] {
            let Some(r) = reads(later, reg) else {
                live = true;
                break;
            };
            if r {
                live = true;
                break;
            }
            if full_write(later, reg) {
                break;
            }
            // 不能证明整字改写：当作仍有读者，保守放弃。
            if writes(later, reg).unwrap_or(true) {
                live = true;
                break;
            }
        }
        if !live {
            drops.insert(*ord_ext);
        }
    }
    drops
}

#[cfg(test)]
mod tests {
    use super::dead_slot_ranges;
    use crate::codegen::shared::asm_operand::Width;
    use crate::codegen::x86_64::insn::Insn;
    use crate::codegen::x86_64::opcode::X86_64Opcode;

    fn x86() -> crate::codegen::x86_64::Codegen {
        crate::codegen::x86_64::Codegen::new(crate::target::Target::resolve(
            &crate::cli::TargetTriple {
                arch: crate::cli::Arch::X86_64,
                vendor: "unknown".into(),
                os: crate::cli::Os::Linux,
                abi: crate::cli::Abi::Gnu,
                x86_bits: crate::cli::TargetTriple::NATIVE_BITS,
            },
        ))
    }

    #[test]
    fn dead_range_requires_no_overlapping_read() {
        // [r13-16] 写过两次、没有任何读 -> 死；[r13-8] 有同宽读 -> 活。
        let mut cg = x86();
        cg.insn_records.push((
            0,
            Insn::new(
                X86_64Opcode::MovRm {
                    width: Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            base: Some(13),
                            disp: -16,
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(0, Width::B64),
                    rip_relative: false,
                },
                &[],
            ),
        ));
        cg.insn_records.push((
            7,
            Insn::new(
                X86_64Opcode::MovRm {
                    width: Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            base: Some(13),
                            disp: -8,
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(1, Width::B64),
                    rip_relative: false,
                },
                &[],
            ),
        ));
        cg.insn_records.push((
            14,
            Insn::new(
                X86_64Opcode::MovRm {
                    width: Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(2, Width::B64),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            base: Some(13),
                            disp: -8,
                            index: None,
                            seg: None,
                        },
                    ),
                    rip_relative: false,
                },
                &[],
            ),
        ));
        assert_eq!(dead_slot_ranges(&cg, &cg.insn_records, false), Some(vec![(-16, -8)]));
    }

    #[test]
    fn opaque_frame_access_bails_whole_function() {
        let mut cg = x86();
        cg.insn_records.push((
            0,
            Insn::new(
                X86_64Opcode::Lea {
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(0, Width::B64),
                    mem: crate::codegen::x86_64::opcode::MemOperand {
                        base: Some(13),
                        disp: -8,
                        index: None,
                        seg: None,
                    },
                    rip_relative: false,
                },
                &[],
            ),
        ));
        assert_eq!(dead_slot_ranges(&cg, &cg.insn_records, false), None);
    }
}
