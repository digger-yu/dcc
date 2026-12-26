// src/codegen/x86_64/mir/licm.rs - MIR loop-invariant code motion.
//
// The AST-level LICM (`src/optimize/loop_opt/licm.rs`) runs before lowering and
// only sees source-level declarations.  After instruction selection and GVN
// the MIR still contains loop-invariant value computations that the AST pass
// could not see (constant moves, conversions, floating-point arithmetic), and
// they are recomputed on every iteration.
//
// This pass hoists those instructions out of natural loops into a unique
// preheader.  It is deliberately conservative:
//
//   * only pure value computations are moved - no memory access, no flag
//     reads/writes, no traps, no side effects (see `MirInstKind::flag_effect`);
//   * only a loop whose header has exactly one outside predecessor ending in
//     an unconditional `jmp header` gets hoisted into;
//   * the instruction must define exactly one virtual register whose only
//     definition inside the loop is this instruction;
//   * every source operand must be either defined outside the loop or already
//     hoisted from the same loop;
//   * the defining block must dominate every use of the destination in the
//     function, and the destination must not be used earlier in that block.
//
// Because a pure non-trapping instruction cannot be observed, executing it
// unconditionally in the preheader (including the zero-iteration case) is
// semantically identical to executing it inside the loop.

use std::collections::{HashMap, HashSet};

use super::ir::*;
use super::regalloc::{visit_inst_uses_defs, visit_term_uses};

pub(crate) fn term_succs(term: &MirTerm, out: &mut Vec<u32>) {
    out.clear();
    match term {
        MirTerm::Jmp(t) => out.push(*t),
        MirTerm::Branch { t, f, .. } => {
            out.push(*t);
            if *f != *t {
                out.push(*f);
            }
        },
        MirTerm::IndirectJump { targets, .. } => out.extend(targets.iter().copied()),
        MirTerm::Ret { .. } | MirTerm::Unreachable => {},
    }
}

/// Whether an instruction may be moved out of a loop: pure value computation
/// with no flags, memory, trap or side effect.
///
/// Address formation (`FrameAddr` / `AddrOf` / `StringAddr` / `Lea`) is
/// excluded on purpose: it is a single cheap instruction, and keeping its
/// result live across the whole loop increases register pressure (measured on
/// `scoped_frame_reuse`: hoisting the volatile-slot addresses inflated the
/// frame from 256B to 400B).  Only real value computations are hoisted.
fn is_hoistable_kind(kind: &MirInstKind) -> bool {
    if matches!(
        kind,
        MirInstKind::FrameAddr { .. }
            | MirInstKind::AddrOf { .. }
            | MirInstKind::StringAddr { .. }
            | MirInstKind::Lea { .. }
            // Rematerialisable constants are cheaper to recreate at the use
            // than to keep live across a huge loop (switch case constants in
            // sqlite3VdbeExec otherwise occupy dozens of frame spill slots).
            | MirInstKind::Mov {
                src: Value::Imm(_),
                ..
            }
            | MirInstKind::FloatConst { .. }
            // One-instruction integer conversions (e.g. repeated u8->int
            // widening of an invariant encoding byte in VdbeExec cases) are
            // cheap to redo locally and disastrous to keep live across a
            // large dispatch switch.
            | MirInstKind::Convert { .. }
    ) {
        return false;
    }
    let fe = kind.flag_effect();
    fe.pure
        && !fe.reads_eflags
        && !fe.writes_eflags
        && !fe.reads_memory
        && !fe.writes_memory
        && !fe.side_effect
        && !fe.may_trap
        && !fe.memory_barrier
}

fn licm_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_MIR_LICM").as_deref() != Ok("0"))
}

/// Dominator information over the reachable CFG (Cooper-Harvey-Kennedy
/// iterative immediate dominators, plus DFS intervals for dominance queries).
pub(crate) struct Dominators {
    reachable: Vec<bool>,
    tin: Vec<u32>,
    tout: Vec<u32>,
}

impl Dominators {
    pub(crate) fn dominates(&self, a: u32, b: u32) -> bool {
        let (ai, bi) = (a as usize, b as usize);
        if ai >= self.reachable.len() || bi >= self.reachable.len() {
            return false;
        }
        self.reachable[ai]
            && self.reachable[bi]
            && self.tin[ai] <= self.tin[bi]
            && self.tout[bi] <= self.tout[ai]
    }
}

fn intersect_dom(mut a: u32, mut b: u32, idom: &[Option<u32>], rpo_num: &[usize]) -> u32 {
    while a != b {
        while rpo_num[a as usize] > rpo_num[b as usize] {
            match idom[a as usize] {
                Some(p) => a = p,
                None => return b,
            }
        }
        while rpo_num[b as usize] > rpo_num[a as usize] {
            match idom[b as usize] {
                Some(p) => b = p,
                None => return a,
            }
        }
    }
    a
}

pub(crate) fn compute_dominators(
    n: usize,
    entry: u32,
    succs: &[Vec<u32>],
    preds: &[Vec<u32>],
) -> Dominators {
    let mut reachable = vec![false; n];
    let mut post: Vec<u32> = Vec::new();
    if (entry as usize) < n {
        reachable[entry as usize] = true;
        let mut stack: Vec<(u32, usize)> = vec![(entry, 0)];
        while let Some(frame) = stack.last_mut() {
            let b = frame.0;
            if frame.1 < succs[b as usize].len() {
                let s = succs[b as usize][frame.1];
                frame.1 += 1;
                if (s as usize) < n && !reachable[s as usize] {
                    reachable[s as usize] = true;
                    stack.push((s, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
    }
    let rpo: Vec<u32> = post.into_iter().rev().collect();
    let mut rpo_num = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        rpo_num[b as usize] = i;
    }
    let mut idom: Vec<Option<u32>> = vec![None; n];
    if (entry as usize) < n {
        idom[entry as usize] = Some(entry);
    }
    loop {
        let mut changed = false;
        for &b in &rpo {
            if b == entry {
                continue;
            }
            let mut new_idom: Option<u32> = None;
            for &p in &preds[b as usize] {
                if p as usize >= n || !reachable[p as usize] || idom[p as usize].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect_dom(p, cur, &idom, &rpo_num),
                });
            }
            if let Some(new_idom) = new_idom {
                if idom[b as usize] != Some(new_idom) {
                    idom[b as usize] = Some(new_idom);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); n];
    for &b in &rpo {
        if b == entry {
            continue;
        }
        if let Some(p) = idom[b as usize] {
            children[p as usize].push(b);
        }
    }
    let mut tin = vec![0u32; n];
    let mut tout = vec![0u32; n];
    let mut timer = 0u32;
    if (entry as usize) < n {
        let mut stack: Vec<(u32, usize)> = vec![(entry, 0)];
        while let Some(frame) = stack.last_mut() {
            let b = frame.0 as usize;
            if frame.1 == 0 {
                tin[b] = timer;
                timer += 1;
            }
            if frame.1 < children[b].len() {
                let c = children[b][frame.1];
                frame.1 += 1;
                stack.push((c, 0));
            } else {
                tout[b] = timer;
                timer += 1;
                stack.pop();
            }
        }
    }
    Dominators {
        reachable,
        tin,
        tout,
    }
}

pub(crate) fn optimize(mir: &mut MirFunction) -> bool {
    if !licm_enabled() {
        return false;
    }
    let n = mir.blocks.len();
    if n == 0 {
        return false;
    }
    // Block ids are kept equal to their index by the lowering and cfg passes.
    let mut succs: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for bb in &mir.blocks {
        let i = bb.id as usize;
        if i >= n {
            continue;
        }
        let mut out = Vec::new();
        term_succs(&bb.term, &mut out);
        out.retain(|&s| s < n as u32);
        out.sort_unstable();
        out.dedup();
        for &s in &out {
            preds[s as usize].push(bb.id);
        }
        succs[i] = out;
    }

    // Find back edges with a DFS that tracks the active stack (gray nodes).
    let mut color = vec![0u8; n];
    let mut back_edges: Vec<(u32, u32)> = Vec::new();
    if (mir.entry as usize) < n {
        let mut stack: Vec<(u32, usize)> = vec![(mir.entry, 0)];
        color[mir.entry as usize] = 1;
        while let Some(frame) = stack.last_mut() {
            let u = frame.0;
            if frame.1 < succs[u as usize].len() {
                let v = succs[u as usize][frame.1];
                frame.1 += 1;
                match color[v as usize] {
                    0 => {
                        color[v as usize] = 1;
                        stack.push((v, 0));
                    },
                    1 => back_edges.push((u, v)),
                    _ => {},
                }
            } else {
                color[u as usize] = 2;
                stack.pop();
            }
        }
    }
    if back_edges.is_empty() {
        return false;
    }

    let dom = compute_dominators(n, mir.entry, &succs, &preds);

    // Blocks that use each register (instructions and terminators).  A
    // body-block candidate may only be hoisted when its block dominates every
    // one of these: otherwise a path that bypasses the block would observe
    // the preheader value instead of the previous definition.
    let mut use_blocks: HashMap<Reg, Vec<u32>> = HashMap::new();
    for bb in &mir.blocks {
        let mut regs: Vec<Reg> = Vec::new();
        for inst in &bb.insts {
            visit_inst_uses_defs(&inst.kind, |u| regs.push(u), |_| {});
        }
        visit_term_uses(&bb.term, |u| regs.push(u));
        for r in regs {
            let list = use_blocks.entry(r).or_default();
            if list.last().copied() != Some(bb.id) {
                list.push(bb.id);
            }
        }
    }

    // Group natural loops by header.  All backedges to the same header share
    // one loop body union (the natural-loop construction per backedge).
    let mut loops: HashMap<u32, HashSet<u32>> = HashMap::new();
    for &(latch, header) in &back_edges {
        let body = loops.entry(header).or_insert_with(|| {
            let mut s = HashSet::new();
            s.insert(header);
            s
        });
        if body.insert(latch) {
            let mut work = vec![latch];
            while let Some(b) = work.pop() {
                if b == header {
                    continue;
                }
                for &p in &preds[b as usize] {
                    if body.insert(p) {
                        work.push(p);
                    }
                }
            }
        }
    }

    let mut headers: Vec<u32> = loops.keys().copied().collect();
    headers.sort_unstable();
    let mut changed = false;

    for header in headers {
        let body = loops[&header].clone();
        // Dominance guard: the header must dominate every block in the loop
        // body.  A loop-body block reachable from entry without passing the
        // header means an irreducible entry (or a mis-grouped backedge); skip
        // such loops rather than hoist into a path that may not execute the
        // header.
        let mut reach = vec![false; n];
        if (mir.entry as usize) < n && mir.entry != header {
            let mut stack = vec![mir.entry];
            reach[mir.entry as usize] = true;
            while let Some(b) = stack.pop() {
                for &s in &succs[b as usize] {
                    if s == header || reach[s as usize] {
                        continue;
                    }
                    reach[s as usize] = true;
                    stack.push(s);
                }
            }
        }
        if body
            .iter()
            .any(|&b| b != header && reach.get(b as usize).copied().unwrap_or(false))
        {
            continue;
        }
        // Unique preheader: exactly one predecessor outside the loop, and it
        // must end with an unconditional jump to the header.
        let ext: Vec<u32> = preds[header as usize]
            .iter()
            .copied()
            .filter(|p| !body.contains(p))
            .collect();
        if ext.len() != 1 {
            continue;
        }
        let pre = ext[0];
        if pre == header || body.contains(&pre) {
            continue;
        }
        if !matches!(mir.blocks[pre as usize].term, MirTerm::Jmp(t) if t == header) {
            continue;
        }

        // Count definitions inside the loop (all blocks).
        let mut loop_def_counts: HashMap<Reg, usize> = HashMap::new();
        for &bid in &body {
            for inst in &mir.blocks[bid as usize].insts {
                visit_inst_uses_defs(
                    &inst.kind,
                    |_| {},
                    |d| {
                        *loop_def_counts.entry(d).or_insert(0) += 1;
                    },
                );
            }
        }

        // Select hoistable instructions from every loop block.  A candidate
        // from block B may be hoisted when its operands are loop-invariant
        // (or already hoisted), its destination has a single definition in
        // the loop, and B dominates every use of that destination in the
        // function.  A destination used earlier in B (before its defining
        // instruction) reads the pre-loop value, so such a destination must
        // not be hoisted: overwriting it in the preheader would change what
        // that earlier use observes.
        let mut body_blocks: Vec<u32> = body.iter().copied().collect();
        body_blocks.sort_unstable();
        let mut hoisted_defs: HashSet<Reg> = HashSet::new();
        let mut hoist_by_block: HashMap<u32, HashSet<usize>> = HashMap::new();
        let mut hoist_order: Vec<(u32, usize)> = Vec::new();
        loop {
            let mut progress = false;
            for &bid in &body_blocks {
                let insts = &mir.blocks[bid as usize].insts;
                let mut used_so_far: HashSet<Reg> = HashSet::new();
                for (idx, inst) in insts.iter().enumerate() {
                    let mut uses: Vec<Reg> = Vec::new();
                    let mut defs: Vec<Reg> = Vec::new();
                    visit_inst_uses_defs(&inst.kind, |u| uses.push(u), |d| defs.push(d));
                    let already = hoist_by_block.get(&bid).is_some_and(|s| s.contains(&idx));
                    if !already
                        && !inst.branch_only
                        && inst.call_group.is_none()
                        && is_hoistable_kind(&inst.kind)
                        && defs.len() == 1
                        && matches!(defs[0], Reg::Virt(_))
                        && !used_so_far.contains(&defs[0])
                        // The destination must have exactly this one definition
                        // in the loop: otherwise another iteration could write
                        // it and the value would not be invariant.
                        && loop_def_counts.get(&defs[0]).copied().unwrap_or(0) == 1
                        && uses.iter().all(|u| {
                            hoisted_defs.contains(u) || !loop_def_counts.contains_key(u)
                        })
                    {
                        let dreg = defs[0];
                        let uses_dominated = use_blocks
                            .get(&dreg)
                            .map(|blocks| blocks.iter().all(|&ub| dom.dominates(bid, ub)))
                            .unwrap_or(true);
                        if uses_dominated {
                            hoist_by_block.entry(bid).or_default().insert(idx);
                            hoist_order.push((bid, idx));
                            hoisted_defs.insert(dreg);
                            progress = true;
                        }
                    }
                    for u in uses {
                        used_so_far.insert(u);
                    }
                }
            }
            if !progress {
                break;
            }
        }
        if hoist_order.is_empty() {
            continue;
        }

        // Build the moved list in hoist order, which is a valid topological
        // order: a candidate is only accepted after its operands were
        // hoisted (or proven loop-invariant).
        let moved: Vec<MirInst> = hoist_order
            .iter()
            .map(|&(bid, idx)| mir.blocks[bid as usize].insts[idx].clone())
            .collect();
        for &bid in &body_blocks {
            let Some(sel) = hoist_by_block.get(&bid) else {
                continue;
            };
            let old = std::mem::take(&mut mir.blocks[bid as usize].insts);
            mir.blocks[bid as usize].insts = old
                .into_iter()
                .enumerate()
                .filter_map(|(i, inst)| (!sel.contains(&i)).then_some(inst))
                .collect();
        }
        mir.blocks[pre as usize].insts.extend(moved);
        changed = true;
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Type;
    use crate::diagnostics::Span;

    fn sp() -> Span {
        Span::point("licm_test.c", 1, 1)
    }

    fn function(widths: &[u8]) -> (MirFunction, Vec<Reg>) {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let mut regs = Vec::new();
        for &w in widths {
            regs.push(f.new_vreg(RegClass::Gp, w, None));
        }
        (f, regs)
    }

    fn block(id: u32, kinds: Vec<MirInstKind>, term: MirTerm) -> MirBlock {
        let mut b = MirBlock::new(id, format!("bb{id}"), format!(".L{id}"));
        b.insts = kinds.into_iter().map(|k| MirInst::new(k, sp())).collect();
        b.term = term;
        b
    }

    fn mov(dst: Reg, src: Value, width: u8) -> MirInstKind {
        MirInstKind::Mov { dst, src, width }
    }

    fn lea(dst: Reg, base: Reg, index: Reg) -> MirInstKind {
        MirInstKind::Lea {
            dst,
            base,
            index: Some((index, 1)),
            disp: 0,
            width: 4,
        }
    }

    fn ret_reg(r: Reg) -> MirTerm {
        MirTerm::Ret {
            val: Some(Value::Reg(r)),
            ret_ty: Type::Int,
        }
    }

    fn count_movs(f: &MirFunction) -> usize {
        f.blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Mov { .. }))
            .count()
    }

    fn count_frame_addrs(f: &MirFunction) -> usize {
        f.blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::FrameAddr { .. }))
            .count()
    }

    #[test]
    fn hoists_invariant_mov_out_of_loop_header() {
        // entry(0) -> header(1) -> body(2) -> header(1), header exits to 3.
        // r4 = mov(r0) in header uses only a loop-invariant reg (r0).
        let (mut f, r) = function(&[4, 4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![
                    mov(r[4], Value::Reg(r[0]), 4),
                    MirInstKind::Alu {
                        dst: r[2],
                        op: AluOp::Add,
                        src: Value::Reg(r[4]),
                        width: 4,
                    },
                ],
                MirTerm::Branch {
                    cond: r[3],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(2, vec![], MirTerm::Jmp(1)),
            block(3, vec![], ret_reg(r[2])),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert_eq!(count_movs(&f), 1);
        assert!(
            f.blocks[0]
                .insts
                .iter()
                .any(|i| matches!(i.kind, MirInstKind::Mov { .. })),
            "the invariant mov should move to the preheader"
        );
        assert!(
            f.blocks[1]
                .insts
                .iter()
                .all(|i| !matches!(i.kind, MirInstKind::Mov { .. })),
            "the mov should no longer be in the loop header"
        );
    }

    #[test]
    fn hoists_invariant_mov_from_body_block() {
        // entry(0) -> header(1); header branches to body(2) or exit(3);
        // body(2) computes r3 = mov(r0) and uses it before looping back.
        // Block 2 dominates the only use of r3, so r3 is hoisted.
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![],
                MirTerm::Branch {
                    cond: r[1],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(
                2,
                vec![
                    mov(r[3], Value::Reg(r[0]), 4),
                    MirInstKind::Alu {
                        dst: r[2],
                        op: AluOp::Add,
                        src: Value::Reg(r[3]),
                        width: 4,
                    },
                ],
                MirTerm::Jmp(1),
            ),
            block(3, vec![], ret_reg(r[2])),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert!(f.blocks[0]
            .insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Mov { .. })));
        assert!(f.blocks[2]
            .insts
            .iter()
            .all(|i| !matches!(i.kind, MirInstKind::Mov { .. })));
    }

    #[test]
    fn does_not_hoist_body_mov_whose_uses_escape_its_dominance() {
        // body block 2 defines r3; exit block 3 also uses r3 without going
        // through block 2 on the header->exit edge.  Block 2 does not
        // dominate that use, so hoisting would overwrite the value seen by
        // the exit path and must be rejected.
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![],
                MirTerm::Branch {
                    cond: r[1],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(
                2,
                vec![
                    mov(r[3], Value::Reg(r[0]), 4),
                    MirInstKind::Alu {
                        dst: r[2],
                        op: AluOp::Add,
                        src: Value::Reg(r[3]),
                        width: 4,
                    },
                ],
                MirTerm::Jmp(1),
            ),
            block(3, vec![], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(!optimize(&mut f));
        assert!(matches!(f.blocks[2].insts[0].kind, MirInstKind::Mov { .. }));
    }

    #[test]
    fn does_not_hoist_loop_variant_mov() {
        // r2 is defined inside the loop (body block 2), so mov(r2) is not
        // invariant and must stay in the header.
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![mov(r[3], Value::Reg(r[2]), 4)],
                MirTerm::Branch {
                    cond: r[1],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(
                2,
                vec![MirInstKind::Alu {
                    dst: r[2],
                    op: AluOp::Add,
                    src: Value::Imm(1),
                    width: 4,
                }],
                MirTerm::Jmp(1),
            ),
            block(3, vec![], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(!optimize(&mut f));
        assert_eq!(count_movs(&f), 1);
        assert!(matches!(f.blocks[1].insts[0].kind, MirInstKind::Mov { .. }));
    }

    #[test]
    fn does_not_hoist_address_formation() {
        // FrameAddr and Lea are cheap address formation; hoisting them extends
        // live ranges and can inflate spill slots, so they stay in the loop.
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![
                    MirInstKind::FrameAddr {
                        dst: r[2],
                        slot: 3,
                        addend: 0,
                    },
                    lea(r[3], r[0], r[1]),
                ],
                MirTerm::Branch {
                    cond: r[1],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(
                2,
                vec![MirInstKind::Alu {
                    dst: r[0],
                    op: AluOp::Add,
                    src: Value::Imm(1),
                    width: 4,
                }],
                MirTerm::Jmp(1),
            ),
            block(3, vec![], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(!optimize(&mut f));
        assert_eq!(count_frame_addrs(&f), 1);
        assert!(f.blocks[1]
            .insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Lea { .. })));
    }

    #[test]
    fn does_not_hoist_when_dst_used_before_def_in_header() {
        // Header uses r4 first (reading the incoming value), then defines
        // r4 = mov(r0).  Hoisting the mov would overwrite r4 before the
        // earlier use observes the incoming value.
        let (mut f, r) = function(&[4, 4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![], MirTerm::Jmp(1)),
            block(
                1,
                vec![
                    MirInstKind::Alu {
                        dst: r[2],
                        op: AluOp::Add,
                        src: Value::Reg(r[4]),
                        width: 4,
                    },
                    mov(r[4], Value::Reg(r[0]), 4),
                ],
                MirTerm::Branch {
                    cond: r[3],
                    width: 4,
                    t: 2,
                    f: 3,
                },
            ),
            block(2, vec![], MirTerm::Jmp(1)),
            block(3, vec![], ret_reg(r[2])),
        ];
        f.entry = 0;
        assert!(!optimize(&mut f));
        assert_eq!(count_movs(&f), 1);
        assert!(matches!(f.blocks[1].insts[1].kind, MirInstKind::Mov { .. }));
    }

    #[test]
    fn does_not_hoist_without_unique_preheader() {
        // Two outside predecessors for header 2: no preheader, no hoist.
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(
                0,
                vec![],
                MirTerm::Branch {
                    cond: r[3],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![], MirTerm::Jmp(2)),
            block(
                2,
                vec![mov(r[2], Value::Reg(r[0]), 4)],
                MirTerm::Branch {
                    cond: r[3],
                    width: 4,
                    t: 3,
                    f: 4,
                },
            ),
            block(3, vec![], MirTerm::Jmp(2)),
            block(4, vec![], ret_reg(r[2])),
        ];
        f.entry = 0;
        assert!(!optimize(&mut f));
        assert!(matches!(f.blocks[2].insts[0].kind, MirInstKind::Mov { .. }));
    }
}
