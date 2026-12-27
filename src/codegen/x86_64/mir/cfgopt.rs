// src/codegen/x86_64/mir/cfgopt.rs - machine-level CFG and copy cleanup.
//
// The lowerer keeps SSA edge blocks (phi copies) and switch/select scaffolding
// so that liveness and register allocation see an explicit CFG.  A lot of that
// scaffolding is dead weight by the time instruction selection finishes:
// unreachable blocks, empty jump chains, duplicated return tails and copies
// whose source dies immediately.  Leaving them in place costs code size, extra
// branches and (because the register allocator sees needless interference)
// spill traffic.
//
// This pass runs after `select_instructions` and before register allocation:
//   * remove unreachable blocks;
//   * fold branches on single-definition constants;
//   * thread and merge empty / single-predecessor blocks;
//   * tail-merge identical empty return blocks;
//   * fold `Mov d,s; Alu d,u` into the dying operand (two-address rewrite);
//   * propagate single-definition copies whose source is dead afterwards.
//
// Every rewrite is conservative: blocks reachable through a computed-goto
// dispatch table or carrying a source label alias are pinned, and dataflow
// rewrites require single definitions so no value is merged across paths.

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet, FastStrBuildHasher};
use std::collections::{BTreeSet, VecDeque};

use super::ir::*;
use super::regalloc::{
    inst_uses_defs, inst_uses_defs_kind, term_uses, visit_inst_defs, visit_inst_uses_defs,
    visit_term_uses,
};

/// Maximum number of CFG fixpoint rounds.  Real functions settle in two or
/// three rounds; the bound only guards against a pathological rewrite cycle.
const MAX_ROUNDS: usize = 8;

pub(crate) fn optimize(mir: &mut MirFunction) -> bool {
    let mut any_changed = remove_redundant_narrow_self_moves(mir);
    any_changed |= cfg_fixpoint(mir);
    let (mut live_after, mut defs) = compute_live_and_defs(mir);
    // Phi copies are often routed through an intermediate merge block (and
    // its single-predecessor successor), producing a copy into the merge phi
    // at every incoming edge plus another copy from that phi into the loop
    // header phi.  When the intermediate phi has a single use at the next
    // copy, redirect all of its definitions straight to the final destination;
    // unchanged incoming edges then become self-moves and vanish.
    for _ in 0..4 {
        if !fold_phi_copy_chains(mir, &live_after) {
            break;
        }
        any_changed = true;
        let next = compute_live_and_defs(mir);
        live_after = next.0;
        defs = next.1;
    }
    for _ in 0..4 {
        let mut changed = false;
        if fold_two_address(mir, &live_after, &defs) {
            changed = true;
            any_changed |= cfg_fixpoint(mir);
            let next = compute_live_and_defs(mir);
            live_after = next.0;
            defs = next.1;
        }
        if copy_propagate(mir, &live_after, &defs) {
            changed = true;
            any_changed |= cfg_fixpoint(mir);
            let next = compute_live_and_defs(mir);
            live_after = next.0;
            defs = next.1;
        }
        if propagate_path_available_copies(mir) {
            changed = true;
            any_changed |= cfg_fixpoint(mir);
            let next = compute_live_and_defs(mir);
            live_after = next.0;
            defs = next.1;
        }
        if !changed {
            break;
        }
        any_changed = true;
    }
    if remove_redundant_narrow_self_moves(mir) {
        any_changed |= cfg_fixpoint(mir);
    }
    any_changed |= remove_unreachable(mir);
    any_changed
}

/// Re-run only the structural CFG cleanup.  `isel` calls this after
/// `cleanup_machine` has folded away the last instructions of an SSA edge
/// block, so the now-empty block is threaded or merged before RA.
pub(crate) fn cleanup_cfg(mir: &mut MirFunction) -> bool {
    cfg_fixpoint(mir)
}

fn cfg_fixpoint(mir: &mut MirFunction) -> bool {
    let mut any = false;
    for _ in 0..MAX_ROUNDS {
        let mut changed = false;
        changed |= remove_unreachable(mir);
        changed |= fold_const_branches(mir);
        changed |= thread_empty_blocks(mir);
        changed |= merge_blocks(mir);
        changed |= tail_merge(mir);
        if !changed {
            break;
        }
        any = true;
    }
    any
}

fn pinned_blocks(mir: &MirFunction) -> HashSet<u32> {
    let mut pinned = HashSet::default();
    pinned.insert(mir.entry);
    for bb in &mir.blocks {
        if let MirTerm::IndirectJump { targets, .. } = &bb.term {
            pinned.extend(targets.iter().copied());
        }
        // `label.*` blocks back `&&label` address constants and computed-goto
        // tables; their labels are referenced from data relocations.
        if bb.name.starts_with("label.") {
            pinned.insert(bb.id);
        }
    }
    pinned
}

fn def_counts(mir: &MirFunction) -> Vec<u32> {
    let mut defs = vec![0u32; mir.vregs.len()];
    for bb in &mir.blocks {
        for inst in &bb.insts {
            visit_inst_uses_defs(
                &inst.kind,
                |_| {},
                |r| {
                    if let Reg::Virt(v) = r {
                        if let Some(c) = defs.get_mut(v as usize) {
                            *c += 1;
                        }
                    }
                },
            );
        }
    }
    defs
}

/// Definition counts treating `Mov d,x; Alu d,y` as one logical definition of
/// `d` (the two-address op writes the value the move produced in place).
fn accumulate_logical_defs(
    insts: &[super::ir::MirInst],
    defs: &mut [u32],
    updated: &mut [u32],
    gen: u32,
) {
    for inst in insts {
        let mut first_def = None;
        super::regalloc::visit_inst_defs(&inst.kind, |d| {
            if first_def.is_none() {
                first_def = Some(d);
            }
        });
        let two_addr = match &inst.kind {
            MirInstKind::Alu { dst, .. }
            | MirInstKind::AluMem { dst, .. }
            | MirInstKind::Imul { dst, .. }
            | MirInstKind::Shift { dst, .. }
            | MirInstKind::Unary { dst, .. }
            | MirInstKind::FloatAlu { dst, .. }
            | MirInstKind::FloatNeg { dst, .. }
            | MirInstKind::Bswap { dst, .. }
            | MirInstKind::FloatAbs { dst, .. }
            | MirInstKind::FloatRound { dst, .. }
            | MirInstKind::BitScan { dst, .. } => first_def == Some(*dst),
            MirInstKind::Lea {
                dst, base, index, ..
            } => {
                first_def == Some(*dst) && (*base == *dst || index.is_some_and(|(r, _)| r == *dst))
            },
            _ => false,
        };
        super::regalloc::visit_inst_defs(&inst.kind, |d| {
            let Reg::Virt(v) = d else { return };
            let Some(slot) = updated.get_mut(v as usize) else {
                return;
            };
            if two_addr && *slot == gen {
                return;
            }
            *slot = gen;
            if let Some(c) = defs.get_mut(v as usize) {
                *c += 1;
            }
        });
    }
}

fn predecessors(mir: &MirFunction) -> Vec<Vec<u32>> {
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); mir.blocks.len()];
    for bb in &mir.blocks {
        for s in mir.succs(bb.id) {
            if let Some(list) = preds.get_mut(s as usize) {
                list.push(bb.id);
            }
        }
    }
    preds
}

fn reachable(mir: &MirFunction) -> Vec<bool> {
    let mut seen = vec![false; mir.blocks.len()];
    let mut q = VecDeque::new();
    if (mir.entry as usize) < seen.len() {
        seen[mir.entry as usize] = true;
        q.push_back(mir.entry);
    }
    let prefix = format!(".Ll_{}_.", mir.name);
    let mut addr_labels: HashSet<String> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            match &inst.kind {
                MirInstKind::LabelAddr { label, .. } => {
                    if let Some(src) = label.strip_prefix(&prefix) {
                        addr_labels.insert(src.to_string());
                    }
                },
                MirInstKind::InlineAsm(ia) => {
                    for (name, sym) in &ia.goto_labels {
                        if sym.strip_prefix(&prefix).is_some() {
                            addr_labels.insert(name.clone());
                        }
                    }
                },
                _ => {},
            }
        }
    }
    for bb in &mir.blocks {
        let wanted = bb
            .name
            .strip_prefix("label.")
            .is_some_and(|s| addr_labels.contains(s))
            || addr_labels.contains(&bb.name);
        if wanted && !seen[bb.id as usize] {
            seen[bb.id as usize] = true;
            q.push_back(bb.id);
        }
    }
    while let Some(b) = q.pop_front() {
        for s in mir.succs(b) {
            if let Some(flag) = seen.get_mut(s as usize) {
                if !*flag {
                    *flag = true;
                    q.push_back(s);
                }
            }
        }
    }
    seen
}

/// Drop blocks that cannot be reached from the entry, renumbering the rest.
/// Returns `true` when at least one block was removed.
pub(crate) fn remove_unreachable(mir: &mut MirFunction) -> bool {
    let keep = reachable(mir);
    if keep.iter().all(|&k| k) {
        return false;
    }
    compact(mir, &keep);
    true
}

fn compact(mir: &mut MirFunction, keep: &[bool]) {
    let entry = mir.entry;
    let mut map: Vec<Option<u32>> = vec![None; mir.blocks.len()];
    let mut next = 0u32;
    for (old, &k) in keep.iter().enumerate() {
        if k {
            map[old] = Some(next);
            next += 1;
        }
    }
    let remap = |id: u32| -> u32 { map.get(id as usize).copied().flatten().unwrap_or(entry) };
    let old_blocks = std::mem::take(&mut mir.blocks);
    let mut blocks = Vec::with_capacity(next as usize);
    for (old, mut bb) in old_blocks.into_iter().enumerate() {
        if !keep[old] {
            continue;
        }
        bb.id = map[old].unwrap_or(0);
        match &mut bb.term {
            MirTerm::Jmp(t) => *t = remap(*t),
            MirTerm::Branch { t, f, .. } => {
                *t = remap(*t);
                *f = remap(*f);
            },
            MirTerm::IndirectJump { targets, .. } => {
                for t in targets.iter_mut() {
                    *t = remap(*t);
                }
                targets.sort_unstable();
                targets.dedup();
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
        blocks.push(bb);
    }
    mir.entry = remap(mir.entry);
    mir.blocks = blocks;
}

fn const_defs(mir: &MirFunction) -> HashMap<Reg, i64> {
    let defs = def_counts(mir);
    let mut out = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Imm(v),
                width,
            } = &inst.kind
            {
                if defs.get(*d as usize).copied() == Some(1) {
                    let masked = match width {
                        1 => (*v as u64) & 0xff,
                        2 => (*v as u64) & 0xffff,
                        4 => (*v as u64) & 0xffff_ffff,
                        _ => *v as u64,
                    };
                    out.insert(Reg::Virt(*d), masked as i64);
                }
            }
        }
    }
    out
}

/// Fold `br cond` when `cond` has exactly one definition and it is a constant.
fn fold_const_branches(mir: &mut MirFunction) -> bool {
    let consts = const_defs(mir);
    if consts.is_empty() {
        return false;
    }
    let mut changed = false;
    for bb in &mut mir.blocks {
        let MirTerm::Branch { cond, t, f, .. } = bb.term else {
            continue;
        };
        if t == f {
            bb.term = MirTerm::Jmp(t);
            changed = true;
            continue;
        }
        let Some(&v) = consts.get(&cond) else {
            continue;
        };
        bb.term = MirTerm::Jmp(if v != 0 { t } else { f });
        changed = true;
    }
    changed
}

fn redirect_predecessors(mir: &mut MirFunction, from: u32, to: u32) {
    if from == to {
        return;
    }
    for bb in &mut mir.blocks {
        match &mut bb.term {
            MirTerm::Jmp(t) => {
                if *t == from {
                    *t = to;
                }
            },
            MirTerm::Branch { t, f, .. } => {
                if *t == from {
                    *t = to;
                }
                if *f == from {
                    *f = to;
                }
            },
            MirTerm::IndirectJump { targets, .. } => {
                for t in targets.iter_mut() {
                    if *t == from {
                        *t = to;
                    }
                }
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
    }
}

/// Bypass empty blocks whose only content is a jump.  The block must not be
/// pinned: computed-goto tables and `&&label` constants address its label.
fn term_targets(term: &MirTerm, out: &mut Vec<u32>) {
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

fn thread_empty_blocks(mir: &mut MirFunction) -> bool {
    let pinned = pinned_blocks(mir);
    let preds = predecessors(mir);
    let n = mir.blocks.len();
    let mut is_candidate = vec![false; n];
    for bb in &mir.blocks {
        let id = bb.id as usize;
        if id >= n || !bb.insts.is_empty() || pinned.contains(&bb.id) || preds[id].is_empty() {
            continue;
        }
        if let MirTerm::Jmp(t) = bb.term {
            if t != bb.id && (t as usize) < n {
                is_candidate[id] = true;
            }
        }
    }
    if !is_candidate.iter().any(|&c| c) {
        return false;
    }
    let mut resolved: Vec<Option<u32>> = vec![None; n];
    let mut visiting = vec![false; n];
    fn resolve(
        id: u32,
        mir: &MirFunction,
        is_candidate: &[bool],
        resolved: &mut [Option<u32>],
        visiting: &mut [bool],
    ) -> Option<u32> {
        let i = id as usize;
        if !is_candidate.get(i).copied().unwrap_or(false) {
            return Some(id);
        }
        if let Some(v) = resolved[i] {
            return Some(v);
        }
        if visiting[i] {
            return None;
        }
        visiting[i] = true;
        let next = match mir.blocks[i].term {
            MirTerm::Jmp(t) => t,
            _ => id,
        };
        let out = resolve(next, mir, is_candidate, resolved, visiting);
        visiting[i] = false;
        if let Some(v) = out {
            resolved[i] = Some(v);
        }
        out
    }
    let mut map: HashMap<u32, u32> = HashMap::default();
    for bb in &mir.blocks {
        let id = bb.id;
        if !is_candidate[id as usize] {
            continue;
        }
        if let Some(target) = resolve(id, mir, &is_candidate, &mut resolved, &mut visiting)
            .filter(|&target| target != id)
        {
            map.insert(id, target);
        }
    }
    if map.is_empty() {
        return false;
    }
    for bb in &mut mir.blocks {
        match &mut bb.term {
            MirTerm::Jmp(t) => {
                if let Some(&to) = map.get(t) {
                    *t = to;
                }
            },
            MirTerm::Branch { t, f, .. } => {
                if let Some(&to) = map.get(t) {
                    *t = to;
                }
                if let Some(&to) = map.get(f) {
                    *f = to;
                }
            },
            MirTerm::IndirectJump { targets, .. } => {
                for t in targets.iter_mut() {
                    if let Some(&to) = map.get(t) {
                        *t = to;
                    }
                }
                targets.sort_unstable();
                targets.dedup();
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
    }
    for from in map.keys() {
        if let Some(bb) = mir.blocks.get_mut(*from as usize) {
            bb.term = MirTerm::Unreachable;
        }
    }
    remove_unreachable(mir);
    true
}

/// Merge a block into its unique predecessor when the edge is a plain jump.
/// This collapses SSA edge blocks and exposes adjacent instructions to the
/// peepholes and the register allocator.
fn merge_blocks(mir: &mut MirFunction) -> bool {
    let pinned = pinned_blocks(mir);
    let n = mir.blocks.len();
    let mut preds = predecessors(mir);
    let mut changed = false;
    let mut queue: VecDeque<u32> = (0..n as u32).collect();
    while let Some(a) = queue.pop_front() {
        let ai = a as usize;
        if ai >= mir.blocks.len() {
            continue;
        }
        let t = match mir.blocks[ai].term {
            MirTerm::Jmp(t) => t,
            _ => continue,
        };
        if t == a || t == mir.entry || (t as usize) >= mir.blocks.len() {
            continue;
        }
        if pinned.contains(&t) {
            continue;
        }
        let self_ref = matches!(
            &mir.blocks[t as usize].term,
            MirTerm::Jmp(x) if *x == t
        ) || matches!(
            &mir.blocks[t as usize].term,
            MirTerm::Branch { t: x, f: y, .. } if *x == t || *y == t
        );
        if self_ref
            || !preds
                .get(t as usize)
                .is_some_and(|p| p.len() == 1 && p[0] == a)
        {
            continue;
        }
        let b = t;
        let b_term = std::mem::replace(&mut mir.blocks[b as usize].term, MirTerm::Unreachable);
        let b_insts = std::mem::take(&mut mir.blocks[b as usize].insts);
        let a_term = b_term.clone();
        let mut b_succ = Vec::new();
        term_targets(&b_term, &mut b_succ);
        {
            let a_bb = &mut mir.blocks[ai];
            a_bb.insts.extend(b_insts);
            a_bb.term = a_term;
        }
        // The edge a->b disappears and b's outgoing edges become a's.
        preds[b as usize].clear();
        for s in b_succ {
            if let Some(list) = preds.get_mut(s as usize) {
                list.retain(|&p| p != b);
                if !list.contains(&a) {
                    list.push(a);
                }
            }
            if s != a && !pinned.contains(&s) {
                queue.push_back(a);
            }
        }
        changed = true;
    }
    if changed {
        remove_unreachable(mir);
    }
    changed
}

fn same_empty_term(a: &MirTerm, b: &MirTerm) -> bool {
    match (a, b) {
        (MirTerm::Ret { val: va, .. }, MirTerm::Ret { val: vb, .. }) => va == vb,
        (MirTerm::Jmp(ta), MirTerm::Jmp(tb)) => ta == tb,
        _ => false,
    }
}

/// Merge blocks with identical empty terminators (typically the duplicated
/// return tails created by SSA edge splitting).
fn tail_merge(mir: &mut MirFunction) -> bool {
    let pinned = pinned_blocks(mir);
    let mut changed = false;
    let mut canon: Vec<(u32, MirTerm)> = Vec::new();
    let mut redirect: Vec<(u32, u32)> = Vec::new();
    for bb in &mir.blocks {
        if !bb.insts.is_empty() || pinned.contains(&bb.id) {
            continue;
        }
        if !matches!(bb.term, MirTerm::Ret { .. } | MirTerm::Jmp(_)) {
            continue;
        }
        if let Some((c, _)) = canon.iter().find(|(_, t)| same_empty_term(t, &bb.term)) {
            redirect.push((bb.id, *c));
        } else {
            canon.push((bb.id, bb.term.clone()));
        }
    }
    if !redirect.is_empty() {
        let map: HashMap<u32, u32> = redirect.iter().copied().collect();
        for bb in &mut mir.blocks {
            match &mut bb.term {
                MirTerm::Jmp(t) => {
                    if let Some(&to) = map.get(t) {
                        *t = to;
                    }
                },
                MirTerm::Branch { t, f, .. } => {
                    if let Some(&to) = map.get(t) {
                        *t = to;
                    }
                    if let Some(&to) = map.get(f) {
                        *f = to;
                    }
                },
                MirTerm::IndirectJump { targets, .. } => {
                    for t in targets.iter_mut() {
                        if let Some(&to) = map.get(t) {
                            *t = to;
                        }
                    }
                    targets.sort_unstable();
                    targets.dedup();
                },
                MirTerm::Ret { .. } | MirTerm::Unreachable => {},
            }
        }
        for (from, _) in redirect {
            if let Some(bb) = mir.blocks.get_mut(from as usize) {
                bb.term = MirTerm::Unreachable;
            }
            changed = true;
        }
        remove_unreachable(mir);
    }
    if changed {
        remove_unreachable(mir);
    }
    changed
}

/// Per-instruction live-after sets (indexed by block then instruction).
struct PhiCopyCandidate {
    src: u32,
    dst: u32,
    defs: Vec<(usize, usize)>,
    use_site: (usize, usize),
}

/// Eliminate multi-definition copy intermediates (lowered phi nodes) whose
/// result is only consumed by one final `Mov dst, src`.  Redirecting every
/// definition of the intermediate register to the final destination preserves
/// SSA dataflow because each definition site is checked to occur where the
/// final destination is dead, and the unique consumer is removed.  Copy chains
/// are processed from the end backwards over several rounds.
/// Per-instruction live-after sets for virtual registers, stored as dense
/// bitsets.  All cfgopt consumers only query `Reg::Virt` membership.
struct LiveAfter {
    words: usize,
    blocks: Vec<Vec<u64>>,
}

impl LiveAfter {
    fn contains(&self, block: usize, idx: usize, r: Reg) -> bool {
        let Reg::Virt(v) = r else {
            return false;
        };
        let v = v as usize;
        let w = v >> 6;
        if w >= self.words {
            return false;
        }
        let Some(flat) = self.blocks.get(block) else {
            return false;
        };
        let base = idx * self.words;
        flat.get(base + w)
            .is_some_and(|bits| bits & (1u64 << (v & 63)) != 0)
    }
}

fn fold_phi_copy_chains(mir: &mut MirFunction, live_after: &LiveAfter) -> bool {
    let nv = mir.vregs.len();
    if nv == 0 {
        return false;
    }
    let mut use_count = vec![0u32; nv];
    let mut use_site: Vec<Option<(usize, usize)>> = vec![None; nv];
    let mut use_bad = vec![false; nv];
    let mut def_count = vec![0u32; nv];
    let mut def_head = vec![u32::MAX; nv];
    let mut def_next: Vec<u32> = Vec::new();
    let mut def_pos: Vec<(usize, usize)> = Vec::new();
    let mut def_bad = vec![false; nv];

    for (bi, bb) in mir.blocks.iter().enumerate() {
        for (ii, inst) in bb.insts.iter().enumerate() {
            let call_group = inst.call_group.is_some();
            visit_inst_uses_defs(
                &inst.kind,
                |u| {
                    if let Reg::Virt(v) = u {
                        let vi = v as usize;
                        if vi >= nv {
                            return;
                        }
                        use_count[vi] += 1;
                        if use_count[vi] == 1 {
                            use_site[vi] = Some((bi, ii));
                        } else {
                            use_bad[vi] = true;
                        }
                        if call_group {
                            use_bad[vi] = true;
                        }
                    }
                },
                |d| {
                    if let Reg::Virt(v) = d {
                        let vi = v as usize;
                        if vi >= nv {
                            return;
                        }
                        def_count[vi] += 1;
                        let slot = def_pos.len() as u32;
                        def_pos.push((bi, ii));
                        def_next.push(def_head[vi]);
                        def_head[vi] = slot;
                        if call_group {
                            def_bad[vi] = true;
                        }
                        match &inst.kind {
                            MirInstKind::Mov {
                                dst: Reg::Virt(dd), ..
                            } if *dd == v => {},
                            _ => {
                                def_bad[vi] = true;
                            },
                        }
                    }
                },
            );
        }
        visit_term_uses(&bb.term, |u| {
            if let Reg::Virt(v) = u {
                let vi = v as usize;
                if vi < nv {
                    use_count[vi] += 1;
                    use_bad[vi] = true;
                }
            }
        });
    }

    let mut cands: Vec<PhiCopyCandidate> = Vec::new();
    for t in 0..nv {
        if use_count[t] != 1
            || use_bad[t]
            || def_bad[t]
            || def_count[t] < 2
            || use_site[t].is_none()
        {
            continue;
        }
        let (ub, ui) = use_site[t].expect("checked use site");
        // A unique static use can still be reached repeatedly from a loop
        // backedge.  If t is live after its copy site, t's value must survive
        // across iterations (e.g. a loop-invariant mask copied into a temp at
        // the top of the loop).  Redirecting t's definitions into the copy
        // destination d would make the consumer's write to d clobber that
        // carried value, so keep the copy in that case.
        if live_after.contains(ub, ui, Reg::Virt(t as u32)) {
            continue;
        }
        let inst = &mir.blocks[ub].insts[ui];
        let MirInstKind::Mov {
            dst: Reg::Virt(d),
            src: Value::Reg(Reg::Virt(s)),
            width,
        } = &inst.kind
        else {
            continue;
        };
        let (d, s) = (*d as usize, *s as usize);
        if s != t || d == t || d >= nv {
            continue;
        }
        let ti = &mir.vregs[t];
        let di = &mir.vregs[d];
        if ti.width != di.width || ti.class != di.class || *width != ti.width {
            continue;
        }
        let mut ok = true;
        let mut defs = Vec::with_capacity(def_count[t] as usize);
        let mut slot = def_head[t];
        while slot != u32::MAX {
            let (db, di_idx) = def_pos[slot as usize];
            defs.push((db, di_idx));
            let def_inst = &mir.blocks[db].insts[di_idx];
            match &def_inst.kind {
                MirInstKind::Mov {
                    dst: Reg::Virt(dd),
                    width: w,
                    ..
                } if *dd == t as u32 && *w == ti.width => {},
                _ => {
                    ok = false;
                    break;
                },
            }
            if live_after.contains(db, di_idx, Reg::Virt(d as u32)) {
                ok = false;
                break;
            }
            slot = def_next[slot as usize];
        }
        if !ok {
            continue;
        }
        cands.push(PhiCopyCandidate {
            src: t as u32,
            dst: d as u32,
            defs,
            use_site: (ub, ui),
        });
    }
    // Follow copy chains (t -> d -> f) to the final destination and redirect
    // every definition in the chain directly there.  A cycle cannot be
    // simplified this way and is left untouched.
    let by_src: HashMap<u32, usize> = cands.iter().enumerate().map(|(i, c)| (c.src, i)).collect();
    let mut final_dst: Vec<Option<u32>> = vec![None; cands.len()];
    for i in 0..cands.len() {
        let mut seen = HashSet::default();
        let mut chain = Vec::new();
        let mut cur = i;
        let mut resolved = None;
        loop {
            if !seen.insert(cur) {
                break;
            }
            chain.push(cur);
            let d = cands[cur].dst;
            if let Some(&next) = by_src.get(&d) {
                cur = next;
            } else {
                resolved = Some(d);
                break;
            }
        }
        if let Some(f) = resolved {
            for ci in chain {
                final_dst[ci] = Some(f);
            }
        }
    }
    let mut safe = vec![true; cands.len()];
    for (i, c) in cands.iter().enumerate() {
        let Some(f) = final_dst[i] else { continue };
        let freg = Reg::Virt(f);
        for &(db, di) in &c.defs {
            if live_after.contains(db, di, freg) {
                safe[i] = false;
                break;
            }
        }
    }
    let mut changed = false;
    for (i, c) in cands.iter().enumerate() {
        if !safe[i] {
            continue;
        }
        let Some(f) = final_dst[i] else { continue };
        let dst = Reg::Virt(f);
        for &(db, di) in &c.defs {
            let kind = &mut mir.blocks[db].insts[di].kind;
            if let MirInstKind::Mov {
                dst: dslot,
                src,
                width,
            } = kind
            {
                *dslot = dst;
                if matches!(src, Value::Reg(r) if *r == dst) && *width != 4 {
                    *kind = MirInstKind::Nop;
                }
            }
        }
        let (ub, ui) = c.use_site;
        mir.blocks[ub].insts[ui].kind = MirInstKind::Nop;
        changed = true;
    }
    if changed {
        return true;
    }

    // Multi-definition copy temporaries (phi nodes of exit/error paths) often
    // carry the *same* source version on the vast majority of incoming edges,
    // with a handful of paths supplying a different version.  Merge such a
    // temporary into its majority source register when the two values never
    // need distinct registers: every differing definition must occur where
    // the source is dead, and every source definition must occur where the
    // temporary is dead.  All majority copies then become self-moves.
    let mut merges: Vec<(u32, u32)> = Vec::new();
    let mut used_regs: HashSet<u32> = HashSet::default();
    for t in 0..nv {
        if def_bad[t] || def_count[t] < 2 {
            continue;
        }
        let width_t = mir.vregs[t].width;
        // Narrow (32-bit) copies carry a zero-extension side effect, so do not
        // merge them away by renaming the destination to the source.
        if width_t != 8 {
            continue;
        }
        let class_t = mir.vregs[t].class;
        let mut ok = true;
        let mut src_counts: HashMap<u32, u32> = HashMap::default();
        let mut slot = def_head[t];
        while slot != u32::MAX {
            let (db, di) = def_pos[slot as usize];
            match &mir.blocks[db].insts[di].kind {
                MirInstKind::Mov {
                    dst: Reg::Virt(dd),
                    src,
                    width,
                } if *dd == t as u32 && *width == width_t => {
                    if let Value::Reg(Reg::Virt(s)) = src {
                        *src_counts.entry(*s).or_insert(0) += 1;
                    }
                },
                _ => {
                    ok = false;
                    break;
                },
            }
            slot = def_next[slot as usize];
        }
        if !ok {
            continue;
        }
        let mut srcs: Vec<(u32, u32)> = src_counts
            .into_iter()
            .filter(|(s, c)| {
                *c >= 2
                    && *s as usize != t
                    && (*s as usize) < nv
                    && mir.vregs[*s as usize].width == width_t
                    && mir.vregs[*s as usize].class == class_t
            })
            .collect();
        srcs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (s, _) in srcs {
            if used_regs.contains(&(t as u32)) || used_regs.contains(&s) {
                continue;
            }
            let sreg = Reg::Virt(s);
            let treg = Reg::Virt(t as u32);
            let mut safe = true;
            let mut slot = def_head[t];
            while slot != u32::MAX {
                let (db, di) = def_pos[slot as usize];
                if let MirInstKind::Mov { src, .. } = &mir.blocks[db].insts[di].kind {
                    let src_is_s = matches!(src, Value::Reg(r) if *r == sreg);
                    if !src_is_s && live_after.contains(db, di, sreg) {
                        safe = false;
                        break;
                    }
                }
                slot = def_next[slot as usize];
            }
            if !safe {
                continue;
            }
            let mut sslot = def_head[s as usize];
            while sslot != u32::MAX {
                let (db, di) = def_pos[sslot as usize];
                if live_after.contains(db, di, treg) {
                    safe = false;
                    break;
                }
                sslot = def_next[sslot as usize];
            }
            if !safe {
                continue;
            }
            merges.push((t as u32, s));
            used_regs.insert(t as u32);
            used_regs.insert(s);
            break;
        }
    }
    if merges.is_empty() {
        return false;
    }
    let rename: HashMap<Reg, Reg> = merges
        .iter()
        .map(|&(t, s)| (Reg::Virt(t), Reg::Virt(s)))
        .collect();
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if !rename.is_empty() {
                map_regs_in_kind(&mut inst.kind, &mut |r| {
                    if let Some(&new) = rename.get(r) {
                        *r = new;
                    }
                });
            }
            if let MirInstKind::Mov {
                dst,
                src: Value::Reg(src),
                width,
            } = &inst.kind
            {
                if dst == src && *width != 4 {
                    inst.kind = MirInstKind::Nop;
                }
            }
        }
        if !rename.is_empty() {
            map_term_regs(&mut bb.term, &mut |r| {
                if let Some(&new) = rename.get(r) {
                    *r = new;
                }
            });
        }
    }
    true
}

fn compute_live_and_defs(mir: &MirFunction) -> (LiveAfter, Vec<u32>) {
    let nblocks = mir.blocks.len();
    let nv = mir.vregs.len();
    let mut defs = vec![0u32; nv];
    let mut updated = vec![0u32; nv];
    let words = nv.div_ceil(64);
    if words == 0 {
        return (
            LiveAfter {
                words: 0,
                blocks: vec![Vec::new(); nblocks],
            },
            defs,
        );
    }
    let mut block_use: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let mut block_def: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let set_bit = |bits: &mut [u64], v: u32| {
        bits[(v as usize) >> 6] |= 1u64 << ((v as usize) & 63);
    };
    let has_bit =
        |bits: &[u64], v: u32| bits[(v as usize) >> 6] & (1u64 << ((v as usize) & 63)) != 0;
    for (bid, bb) in mir.blocks.iter().enumerate() {
        let mut defined = vec![0u64; words];
        let mut uses_set = vec![0u64; words];
        accumulate_logical_defs(&bb.insts, &mut defs, &mut updated, bid as u32 + 1);
        for inst in &bb.insts {
            super::regalloc::visit_inst_uses(&inst.kind, |u| {
                if let Reg::Virt(v) = u {
                    if !has_bit(&defined, v) {
                        set_bit(&mut uses_set, v);
                    }
                }
            });
            super::regalloc::visit_inst_defs(&inst.kind, |d| {
                if let Reg::Virt(v) = d {
                    set_bit(&mut defined, v);
                }
            });
        }
        visit_term_uses(&bb.term, |u| {
            if let Reg::Virt(v) = u {
                if !has_bit(&defined, v) {
                    set_bit(&mut uses_set, v);
                }
            }
        });
        block_use[bid] = uses_set;
        block_def[bid] = defined;
    }
    let mut live_in: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let mut live_out: Vec<Vec<u64>> = vec![vec![0u64; words]; nblocks];
    let mut tmp_out = vec![0u64; words];
    let mut tmp_in = vec![0u64; words];
    loop {
        let mut changed = false;
        for bid in (0..nblocks).rev() {
            for w in tmp_out.iter_mut() {
                *w = 0;
            }
            for s in mir.succs(bid as u32) {
                if let Some(si) = live_in.get(s as usize) {
                    for (dst, src) in tmp_out.iter_mut().zip(si.iter()) {
                        *dst |= *src;
                    }
                }
            }
            for w in 0..words {
                tmp_in[w] = block_use[bid][w] | (tmp_out[w] & !block_def[bid][w]);
            }
            if tmp_out != live_out[bid] {
                live_out[bid].copy_from_slice(&tmp_out);
                changed = true;
            }
            if tmp_in != live_in[bid] {
                live_in[bid].copy_from_slice(&tmp_in);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut blocks: Vec<Vec<u64>> = Vec::with_capacity(nblocks);
    let mut live = vec![0u64; words];
    for bid in 0..nblocks {
        let bb = &mir.blocks[bid];
        live.copy_from_slice(&live_out[bid]);
        visit_term_uses(&bb.term, |u| {
            if let Reg::Virt(v) = u {
                set_bit(&mut live, v);
            }
        });
        let mut flat = vec![0u64; bb.insts.len() * words];
        for idx in (0..bb.insts.len()).rev() {
            let base = idx * words;
            flat[base..base + words].copy_from_slice(&live);
            let kind = &bb.insts[idx].kind;
            super::regalloc::visit_inst_defs(kind, |d| {
                if let Reg::Virt(v) = d {
                    live[(v as usize) >> 6] &= !(1u64 << ((v as usize) & 63));
                }
            });
            super::regalloc::visit_inst_uses(kind, |u| {
                if let Reg::Virt(v) = u {
                    live[(v as usize) >> 6] |= 1u64 << ((v as usize) & 63);
                }
            });
        }
        blocks.push(flat);
    }
    (LiveAfter { words, blocks }, defs)
}

fn map_term_regs(term: &mut MirTerm, map: &mut dyn FnMut(&mut Reg)) {
    match term {
        MirTerm::Branch { cond, .. } => map(cond),
        MirTerm::IndirectJump { target, .. } => map(target),
        MirTerm::Ret {
            val: Some(Value::Reg(reg)),
            ..
        } => map(reg),
        _ => {},
    }
}

fn replace_reg_in_term(term: &mut MirTerm, old: Reg, new: Reg) {
    map_term_regs(term, &mut |x| {
        if *x == old {
            *x = new;
        }
    });
}

fn apply_rename(mir: &mut MirFunction, map: &HashMap<Reg, Reg>) {
    let resolve = |mut r: Reg| -> Reg {
        let mut guard = 0;
        while let Some(&next) = map.get(&r) {
            if next == r || guard > 16 {
                break;
            }
            r = next;
            guard += 1;
        }
        r
    };
    // Pre-resolve the rename table once so every operand rewrite is a single
    // HashMap lookup instead of walking use/def lists with repeated matches.
    let resolved: HashMap<Reg, Reg> = map.keys().map(|&r| (r, resolve(r))).collect();
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            map_regs_in_kind(&mut inst.kind, &mut |r| {
                if let Some(&nr) = resolved.get(r) {
                    *r = nr;
                }
            });
        }
        map_term_regs(&mut bb.term, &mut |r| {
            if let Some(&nr) = resolved.get(r) {
                *r = nr;
            }
        });
    }
}

fn is_commutative(op: AluOp) -> bool {
    matches!(op, AluOp::Add | AluOp::And | AluOp::Or | AluOp::Xor)
}

/// Fold `Mov d, s; Alu d, op, u` into `Alu u, op, s` when the destination
/// operand `u` dies at the ALU and has a single definition.  This is the
/// canonical SSA pattern for a loop-carried update (`y = x ^ y`) and removes
/// both the copy and the edge-block phi copy that follows it.
fn def_sites(mir: &MirFunction) -> HashMap<Reg, Vec<(u32, usize)>> {
    let mut defs: HashMap<Reg, Vec<(u32, usize)>> = HashMap::default();
    for bb in &mir.blocks {
        for (idx, inst) in bb.insts.iter().enumerate() {
            visit_inst_defs(&inst.kind, |r| {
                defs.entry(r).or_default().push((bb.id, idx));
            });
        }
    }
    defs
}

fn is_copy_to(inst: &MirInst, dst: Reg, src: Reg) -> bool {
    matches!(
        &inst.kind,
        MirInstKind::Mov {
            dst: d,
            src: Value::Reg(s),
            ..
        } if *d == dst && *s == src
    )
}

/// Fold `Mov d, s; Alu d, op, t` into `t = t op s` when `t` dies at the ALU.
/// The transformation is the SSA form of an in-place loop update
/// (`y = x ^ y` -> `y ^= x`) and removes the copy plus the phi copy that
/// writes `t` back on the back edge.  It is only applied when every use of
/// `d` is either in the same block after the ALU or a `Mov t,d` edge copy,
/// and no reachable block redefines `t` except through those copies.
fn fold_two_address(mir: &mut MirFunction, live_after: &LiveAfter, defs: &[u32]) -> bool {
    let def_sites = def_sites(mir);
    let mut reach_cache: HashMap<u32, HashSet<u32>> = HashMap::default();
    let mut renames: HashMap<Reg, Reg> = HashMap::default();
    let mut changed = false;
    let mut consumed: HashSet<Reg> = HashSet::default();

    for bid in 0..mir.blocks.len() as u32 {
        let len = mir.blocks[bid as usize].insts.len();
        if len < 2 {
            continue;
        }
        for i in (0..len - 1).rev() {
            let (d, s, mov_w) = match &mir.blocks[bid as usize].insts[i].kind {
                MirInstKind::Mov {
                    dst: Reg::Virt(d),
                    src: Value::Reg(Reg::Virt(s)),
                    width,
                } if mir.blocks[bid as usize].insts[i].call_group.is_none() => (*d, *s, *width),
                _ => continue,
            };
            let d_reg = Reg::Virt(d);
            if defs.get(d as usize).copied() != Some(1)
                || consumed.contains(&d_reg)
                || consumed.contains(&Reg::Virt(s))
                || renames.contains_key(&d_reg)
            {
                continue;
            }
            // The logical definition of `d` is exactly this move plus its
            // two-address continuation at i+1.
            let Some(d_defs) = def_sites.get(&d_reg) else {
                continue;
            };
            if d_defs.len() != 2
                || !d_defs.iter().any(|&(b, idx)| b == bid && idx == i)
                || !d_defs.iter().any(|&(b, idx)| b == bid && idx == i + 1)
            {
                continue;
            }
            let (op, alu_src, alu_w) = match &mir.blocks[bid as usize].insts[i + 1].kind {
                MirInstKind::Alu {
                    op,
                    dst: Reg::Virt(dst),
                    src,
                    width,
                } if *dst == d && is_commutative(*op) => (*op, src.clone(), *width),
                _ => continue,
            };
            if alu_w != mov_w {
                continue;
            }
            let Value::Reg(Reg::Virt(t)) = alu_src else {
                continue;
            };
            if t == d
                || t == s
                || consumed.contains(&Reg::Virt(t))
                || renames.contains_key(&Reg::Virt(t))
            {
                continue;
            }
            // `t` must be dead after the ALU: its old value has no further
            // uses, so writing it is safe.
            if live_after.contains(bid as usize, i + 1, Reg::Virt(t)) {
                continue;
            }
            // Every reachable definition of `t` must be either before the move
            // in this block or a `Mov t,d` edge copy that disappears with `d`.
            let reach = reach_cache.entry(bid).or_insert_with(|| {
                let mut seen = HashSet::default();
                let mut q = VecDeque::new();
                q.push_back(bid);
                seen.insert(bid);
                while let Some(b) = q.pop_front() {
                    for s in mir.succs(b) {
                        if seen.insert(s) {
                            q.push_back(s);
                        }
                    }
                }
                seen
            });
            let mut defs_ok = true;
            for &(b, idx) in def_sites.get(&Reg::Virt(t)).into_iter().flatten() {
                if b == bid {
                    if idx > i {
                        defs_ok = false;
                        break;
                    }
                } else if reach.contains(&b) {
                    let inst = &mir.blocks[b as usize].insts[idx];
                    if !is_copy_to(inst, Reg::Virt(t), d_reg) {
                        defs_ok = false;
                        break;
                    }
                }
            }
            if !defs_ok {
                continue;
            }
            // `d` has a single logical definition, so every use is dominated
            // by the ALU.  After the rewrite `t` carries the same value and the
            // only reachable redefinitions of `t` are the removable `Mov t,d`
            // copies, so renaming `d` to `t` is safe on every path.
            // Rewrite `d = s op t` to `t = t op s`; `d` is renamed to `t`
            // everywhere after the ALU.
            mir.blocks[bid as usize].insts[i + 1].kind = MirInstKind::Alu {
                op,
                dst: Reg::Virt(t),
                src: Value::Reg(Reg::Virt(s)),
                width: alu_w,
            };
            mir.blocks[bid as usize].insts[i].kind = MirInstKind::Nop;
            renames.insert(d_reg, Reg::Virt(t));
            consumed.insert(Reg::Virt(t));
            changed = true;
        }
    }
    if !renames.is_empty() {
        apply_rename(mir, &renames);
        for bb in &mut mir.blocks {
            bb.insts.retain(|inst| {
                !matches!(inst.kind, MirInstKind::Nop)
                    && !matches!(
                        inst.kind,
                        MirInstKind::Mov {
                            dst: Reg::Virt(d),
                            src: Value::Reg(Reg::Virt(s)),
                            width,
                        } if d == s && width != 4
                    )
            });
        }
    }
    changed
}

/// Propagate `Mov d, s` when both sides have a single definition and `s` is
/// dead after the copy.  The source value is unchanged on every path, so all
/// uses of `d` can read `s` directly.
fn inst_def_is_zero_extended(mir: &MirFunction, kind: &MirInstKind, dst: Reg) -> bool {
    let mut count = 0usize;
    let mut only = None;
    visit_inst_defs(kind, |r| {
        count += 1;
        only = Some(r);
    });
    if count != 1 || only != Some(dst) {
        return false;
    }
    let width4 = |r: Reg| mir.vreg_width(r) == 4;
    match kind {
        MirInstKind::Mov {
            dst: d, width: 4, ..
        }
        | MirInstKind::Lea {
            dst: d, width: 4, ..
        }
        | MirInstKind::Alu {
            dst: d, width: 4, ..
        }
        | MirInstKind::Imul {
            dst: d, width: 4, ..
        }
        | MirInstKind::Shift {
            dst: d, width: 4, ..
        }
        | MirInstKind::Unary {
            dst: d, width: 4, ..
        }
        | MirInstKind::Bswap {
            dst: d, width: 4, ..
        } => *d == dst,
        MirInstKind::AluMem { dst: d, mem, .. } => *d == dst && mem.width == 4,
        MirInstKind::Cmov {
            dst: d, width: 4, ..
        }
        | MirInstKind::CmovCmp {
            dst: d, width: 4, ..
        } => *d == dst,
        MirInstKind::CmpSet { dst: d, .. } | MirInstKind::CmpSetMem { dst: d, .. } => {
            *d == dst && width4(dst)
        },
        MirInstKind::Load {
            dst: d,
            width,
            signed,
            ..
        }
        | MirInstKind::SpillLoad {
            dst: d,
            width,
            signed,
            ..
        } => *d == dst && ((*width == 4 && !*signed) || (*width < 4 && !*signed)),
        _ => false,
    }
}

fn collect_zero_ext_defs(mir: &MirFunction) -> HashMap<Reg, bool> {
    let mut def_zero: HashMap<Reg, bool> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            visit_inst_defs(&inst.kind, |d| {
                if matches!(d, Reg::Virt(_)) {
                    let ok = inst_def_is_zero_extended(mir, &inst.kind, d);
                    let slot = def_zero.entry(d).or_insert(true);
                    *slot &= ok;
                }
            });
        }
    }
    def_zero
}

/// Remove width-4 self moves that cannot be observed as a zero-extension:
/// either every definition of the register already zero-extends full 64 bits,
/// or every use reads at most 32 bits.  Keeping semantically needed width-4
/// self moves is required, but removing provably redundant ones lets empty
/// phi-edge blocks merge and avoids an extra jump on hot loop backedges.
fn remove_redundant_narrow_self_moves(mir: &mut MirFunction) -> bool {
    let mut cands: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Reg(Reg::Virt(s)),
                width: 4,
            } = &inst.kind
            {
                if d == s {
                    cands.insert(Reg::Virt(*d));
                }
            }
        }
    }
    if cands.is_empty() {
        return false;
    }
    let def_zero = collect_zero_ext_defs(mir);
    let mut wide_used: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (uses, _) = inst_uses_defs(mir, inst);
            let mut totals: HashMap<Reg, usize> = HashMap::default();
            for u in &uses {
                if cands.contains(u) {
                    *totals.entry(*u).or_insert(0) += 1;
                }
            }
            if totals.is_empty() {
                continue;
            }
            let mut clone = inst.kind.clone();
            let mut mapped: HashMap<Reg, usize> = HashMap::default();
            map_use_regs_in_kind(&mut clone, 4, &mut |r| {
                if cands.contains(r) {
                    *mapped.entry(*r).or_insert(0) += 1;
                }
            });
            for (r, total) in totals {
                if mapped.get(&r).copied().unwrap_or(0) != total {
                    wide_used.insert(r);
                }
            }
        }
        let mut tu = Vec::new();
        term_uses(&bb.term, &mut tu);
        let mut totals: HashMap<Reg, usize> = HashMap::default();
        for u in &tu {
            if cands.contains(u) {
                *totals.entry(*u).or_insert(0) += 1;
            }
        }
        if !totals.is_empty() {
            let mut clone = bb.term.clone();
            let mut mapped: HashMap<Reg, usize> = HashMap::default();
            map_use_regs_in_term(&mut clone, 4, &mut |r| {
                if cands.contains(r) {
                    *mapped.entry(*r).or_insert(0) += 1;
                }
            });
            for (r, total) in totals {
                if mapped.get(&r).copied().unwrap_or(0) != total {
                    wide_used.insert(r);
                }
            }
        }
    }
    let mut changed = false;
    let removable: HashSet<Reg> = cands
        .into_iter()
        .filter(|r| !wide_used.contains(r) || def_zero.get(r).copied().unwrap_or(false))
        .collect();
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Reg(Reg::Virt(s)),
                width: 4,
            } = &inst.kind
            {
                if d == s && removable.contains(&Reg::Virt(*d)) {
                    inst.kind = MirInstKind::Nop;
                    changed = true;
                }
            }
        }
        bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
    changed
}

/// Forward a single-definition copy `d = s` past a CFG region when `s` is
/// provably unchanged on every path from the copy to all uses of `d` in one
/// other block.  Unlike [`copy_propagate`], the source may have multiple
/// definitions elsewhere in the function — only the paths between the copy
/// and its uses need to preserve the value.  This removes copy/spill pairs
/// placed at a loop/dispatch header to feed a single branch arm.
fn propagate_path_available_copies(mir: &mut MirFunction) -> bool {
    let n = mir.blocks.len();
    if n < 2 {
        return false;
    }
    let nv = mir.vregs.len();
    let mut succs: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for bb in &mir.blocks {
        let i = bb.id as usize;
        if i >= n {
            continue;
        }
        let mut out = Vec::new();
        super::licm::term_succs(&bb.term, &mut out);
        out.retain(|&s| (s as usize) < n);
        out.sort_unstable();
        out.dedup();
        for &s in &out {
            preds[s as usize].push(bb.id);
        }
        succs[i] = out;
    }
    let doms = super::licm::compute_dominators(n, mir.entry, &succs, &preds);

    let mut def_count = vec![0u32; nv];
    let mut use_count = vec![0u32; nv];
    let mut use_block: Vec<Option<usize>> = vec![None; nv];
    let mut use_bad = vec![false; nv];
    for (bi, bb) in mir.blocks.iter().enumerate() {
        for inst in &bb.insts {
            let in_call = inst.call_group.is_some();
            visit_inst_uses_defs(
                &inst.kind,
                |u| {
                    if let Reg::Virt(v) = u {
                        let vi = v as usize;
                        if vi < nv {
                            use_count[vi] += 1;
                            if in_call {
                                use_bad[vi] = true;
                            }
                            match use_block[vi] {
                                None => use_block[vi] = Some(bi),
                                Some(prev) if prev == bi => {},
                                Some(_) => use_bad[vi] = true,
                            }
                        }
                    }
                },
                |d| {
                    if let Reg::Virt(v) = d {
                        let vi = v as usize;
                        if vi < nv {
                            def_count[vi] += 1;
                        }
                    }
                },
            );
        }
        visit_term_uses(&bb.term, |u| {
            if let Reg::Virt(v) = u {
                let vi = v as usize;
                if vi < nv {
                    use_count[vi] += 1;
                    match use_block[vi] {
                        None => use_block[vi] = Some(bi),
                        Some(prev) if prev == bi => {},
                        Some(_) => use_bad[vi] = true,
                    }
                }
            }
        });
    }

    struct Cand {
        bid: usize,
        idx: usize,
        dst: Reg,
        src: Reg,
        use_bid: usize,
        width: u8,
    }
    let mut cands: Vec<Cand> = Vec::new();
    let mut cand_dsts: HashSet<Reg> = HashSet::default();
    for (bid, bb) in mir.blocks.iter().enumerate() {
        for (idx, inst) in bb.insts.iter().enumerate() {
            if inst.call_group.is_some() || inst.branch_only {
                continue;
            }
            let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Reg(Reg::Virt(s)),
                width,
            } = &inst.kind
            else {
                continue;
            };
            if d == s || !matches!(*width, 4 | 8) {
                continue;
            }
            let (dr, sr) = (Reg::Virt(*d), Reg::Virt(*s));
            let (di, si) = (*d as usize, *s as usize);
            if di >= nv || si >= nv || def_count[di] != 1 || use_bad[di] || use_count[di] == 0 {
                continue;
            }
            let Some(ub) = use_block[di] else { continue };
            if ub == bid {
                continue;
            }
            if !doms.dominates(bid as u32, ub as u32) {
                continue;
            }
            if mir.vreg_class(dr) != mir.vreg_class(sr)
                || mir.vreg_width(dr) != mir.vreg_width(sr)
                || mir.vreg_width(dr) != *width
            {
                continue;
            }
            // A 32-bit copy zero-extends the upper half; substituting its
            // source into a 64-bit use is only safe when every use in U is
            // at most 32 bits wide.
            if *width == 4 {
                let mut total = 0usize;
                let mut mapped = 0usize;
                let ub_bb = &mir.blocks[ub];
                for inst in &ub_bb.insts {
                    let (uses, _) = super::regalloc::inst_uses_defs_raw(inst);
                    total += uses.iter().filter(|&&r| r == dr).count();
                    let mut clone = inst.kind.clone();
                    super::ir::map_use_regs_in_kind(&mut clone, 4, &mut |r| {
                        if *r == dr {
                            mapped += 1;
                        }
                    });
                }
                let mut tu = Vec::new();
                term_uses(&ub_bb.term, &mut tu);
                total += tu.iter().filter(|&&r| r == dr).count();
                let mut tclone = ub_bb.term.clone();
                super::ir::map_use_regs_in_term(&mut tclone, 4, &mut |r| {
                    if *r == dr {
                        mapped += 1;
                    }
                });
                if total != mapped {
                    continue;
                }
            }
            cands.push(Cand {
                bid,
                idx,
                dst: dr,
                src: sr,
                use_bid: ub,
                width: *width,
            });
            cand_dsts.insert(dr);
        }
    }
    if cands.is_empty() {
        return false;
    }
    cands.retain(|c| !cand_dsts.contains(&c.src));

    let defines = |kind: &MirInstKind, r: Reg| -> bool {
        let mut found = false;
        visit_inst_defs(kind, |d| {
            if d == r {
                found = true;
            }
        });
        found
    };

    let mut changed = false;
    let mut removals: Vec<(usize, usize)> = Vec::new();
    for c in cands {
        let b = c.bid;
        let u = c.use_bid;
        // Restrict analysis to nodes on a path from B to U that do not
        // re-enter B: re-entering B re-establishes `d = s`, so prefixes before
        // that point are irrelevant.
        let mut can_reach_u = vec![false; n];
        let mut bstack = vec![u];
        can_reach_u[u] = true;
        while let Some(x) = bstack.pop() {
            if x == b {
                continue;
            }
            for &p in &preds[x] {
                let pi = p as usize;
                if !can_reach_u[pi] {
                    can_reach_u[pi] = true;
                    bstack.push(pi);
                }
            }
        }
        let mut reach = vec![false; n];
        let mut stack = vec![b];
        reach[b] = true;
        while let Some(x) = stack.pop() {
            for &sx in &succs[x] {
                let si = sx as usize;
                if si != b && can_reach_u[si] && !reach[si] {
                    reach[si] = true;
                    stack.push(si);
                }
            }
        }
        if !reach[u] {
            continue;
        }
        let after_copy_clean = !mir.blocks[b].insts[c.idx + 1..]
            .iter()
            .any(|inst| defines(&inst.kind, c.src));
        let clean_in_block = |bid: usize, d: &dyn Fn(&MirInstKind) -> bool| -> bool {
            !mir.blocks[bid].insts.iter().any(|inst| d(&inst.kind))
        };
        // Greatest fixpoint on the relevant subgraph.
        let mut in_safe = vec![true; n];
        let mut out_safe = vec![true; n];
        for bid in 0..n {
            if !reach[bid] {
                in_safe[bid] = false;
                out_safe[bid] = false;
            }
        }
        out_safe[b] = after_copy_clean;
        let mut rounds = 0usize;
        loop {
            let mut changed_iter = false;
            for bid in 0..n {
                if bid == b || !reach[bid] {
                    continue;
                }
                let mut v = true;
                let mut any = false;
                for &p in &preds[bid] {
                    let pi = p as usize;
                    if pi == b || reach[pi] {
                        any = true;
                        if !out_safe[pi] {
                            v = false;
                            break;
                        }
                    }
                }
                let v = v && any;
                if in_safe[bid] != v {
                    in_safe[bid] = v;
                    changed_iter = true;
                }
                let out_v = v && clean_in_block(bid, &|k| defines(k, c.src));
                if out_safe[bid] != out_v {
                    out_safe[bid] = out_v;
                    changed_iter = true;
                }
            }
            if !changed_iter {
                break;
            }
            rounds += 1;
            if rounds >= 64 {
                return false;
            }
        }
        let mut safe = in_safe[u];
        if !safe {
            continue;
        }
        // Pre-validate all uses in the destination block before rewriting.
        let mut valid = true;
        {
            let bb = &mir.blocks[u];
            for inst in &bb.insts {
                let (uses, _) = super::regalloc::inst_uses_defs_raw(inst);
                if uses.contains(&c.dst) && !safe {
                    valid = false;
                    break;
                }
                if defines(&inst.kind, c.src) {
                    safe = false;
                }
            }
            if valid {
                let mut tu = Vec::new();
                term_uses(&bb.term, &mut tu);
                if tu.contains(&c.dst) && !safe {
                    valid = false;
                }
            }
        }
        if !valid {
            continue;
        }
        // Apply the rewrite in U.
        {
            let bb = &mut mir.blocks[u];
            for inst in &mut bb.insts {
                let (uses, _) = super::regalloc::inst_uses_defs_raw(inst);
                if uses.contains(&c.dst) {
                    let mut clone = inst.kind.clone();
                    super::ir::map_use_regs_in_kind(&mut clone, 8, &mut |r| {
                        if *r == c.dst {
                            *r = c.src;
                        }
                    });
                    inst.kind = clone;
                }
            }
            let mut tu = Vec::new();
            term_uses(&bb.term, &mut tu);
            if tu.contains(&c.dst) {
                replace_reg_in_term(&mut bb.term, c.dst, c.src);
            }
        }
        removals.push((b, c.idx));
        changed = true;
    }
    if !removals.is_empty() {
        removals.sort_unstable_by(|a, b| b.cmp(a));
        for (bid, idx) in removals {
            if let Some(bb) = mir.blocks.get_mut(bid) {
                if idx < bb.insts.len() {
                    bb.insts.remove(idx);
                }
            }
        }
    }
    changed
}

fn copy_propagate(mir: &mut MirFunction, live_after: &LiveAfter, defs: &[u32]) -> bool {
    struct Cand {
        bid: usize,
        idx: usize,
        dst: Reg,
        src: Reg,
        width: u8,
        fold_wide: bool,
    }
    let def_zero = collect_zero_ext_defs(mir);
    let mut cands: Vec<Cand> = Vec::new();
    let mut self_copies: Vec<(usize, usize)> = Vec::new();
    let mut map: HashMap<Reg, Reg> = HashMap::default();
    let mut widths: HashMap<Reg, u8> = HashMap::default();
    for (bid, bb) in mir.blocks.iter().enumerate() {
        for (idx, inst) in bb.insts.iter().enumerate() {
            if inst.call_group.is_some() {
                continue;
            }
            let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Reg(Reg::Virt(s)),
                width,
            } = &inst.kind
            else {
                continue;
            };
            if d == s {
                // Keep 32-bit self moves: they zero-extend the upper half.
                if *width != 4 {
                    self_copies.push((bid, idx));
                }
                continue;
            }
            if !matches!(*width, 4 | 8) {
                continue;
            }
            if defs.get(*d as usize).copied() != Some(1)
                || defs.get(*s as usize).copied() != Some(1)
            {
                continue;
            }
            if mir.vreg_class(Reg::Virt(*d)) != mir.vreg_class(Reg::Virt(*s))
                || mir.vreg_width(Reg::Virt(*d)) != mir.vreg_width(Reg::Virt(*s))
            {
                continue;
            }
            if live_after.contains(bid, idx, Reg::Virt(*s)) {
                continue;
            }
            let dreg = Reg::Virt(*d);
            let sreg = Reg::Virt(*s);
            map.insert(dreg, sreg);
            widths.insert(dreg, *width);
            let fold_wide = *width == 4
                && bb.insts.get(idx + 1).is_some_and(|next| {
                    next.call_group.is_none()
                        && matches!(
                            &next.kind,
                            MirInstKind::Alu {
                                dst: Reg::Virt(nd),
                                width: 4,
                                ..
                            }
                            | MirInstKind::Imul {
                                dst: Reg::Virt(nd),
                                width: 4,
                                ..
                            }
                            | MirInstKind::Shift {
                                dst: Reg::Virt(nd),
                                width: 4,
                                ..
                            }
                            | MirInstKind::Unary {
                                dst: Reg::Virt(nd),
                                width: 4,
                                ..
                            } if *nd == *d
                        )
                });
            cands.push(Cand {
                bid,
                idx,
                dst: dreg,
                src: sreg,
                width: *width,
                fold_wide,
            });
        }
    }
    if map.is_empty() && self_copies.is_empty() {
        return false;
    }
    // Do not try to resolve copy chains here: the rewrite below is a direct
    // one-step map, so drop any candidate whose source is itself being
    // removed.
    loop {
        let drop: Vec<Reg> = map
            .iter()
            .filter_map(|(&d, &s)| map.contains_key(&s).then_some(d))
            .collect();
        if drop.is_empty() {
            break;
        }
        for d in drop {
            map.remove(&d);
            widths.remove(&d);
        }
    }
    let fold_wide_set: HashSet<Reg> = cands
        .iter()
        .filter_map(|c| (map.get(&c.dst) == Some(&c.src) && c.fold_wide).then_some(c.dst))
        .collect();
    let narrow_set: HashSet<Reg> = map
        .iter()
        .filter_map(|(&d, &s)| {
            (widths.get(&d).copied() == Some(4)
                && !def_zero.get(&s).copied().unwrap_or(false)
                && !fold_wide_set.contains(&d))
            .then_some(d)
        })
        .collect();
    // A 32-bit copy value may only replace uses that read at most 32 bits;
    // any wide use (address, 64-bit arithmetic, return/argument, ...) must
    // keep the explicit zero-extending copy.
    let mut narrow_bad: HashSet<Reg> = HashSet::default();
    if !narrow_set.is_empty() {
        for bb in &mir.blocks {
            for inst in &bb.insts {
                let (uses, _) = inst_uses_defs(mir, inst);
                let mut totals: HashMap<Reg, usize> = HashMap::default();
                for u in &uses {
                    if narrow_set.contains(u) {
                        *totals.entry(*u).or_insert(0) += 1;
                    }
                }
                if totals.is_empty() {
                    continue;
                }
                let mut clone = inst.kind.clone();
                let mut mapped: HashMap<Reg, usize> = HashMap::default();
                map_use_regs_in_kind(&mut clone, 4, &mut |r| {
                    if narrow_set.contains(r) {
                        *mapped.entry(*r).or_insert(0) += 1;
                    }
                });
                for (r, total) in totals {
                    if mapped.get(&r).copied().unwrap_or(0) != total {
                        narrow_bad.insert(r);
                    }
                }
            }
            let mut tu = Vec::new();
            term_uses(&bb.term, &mut tu);
            let mut totals: HashMap<Reg, usize> = HashMap::default();
            for u in &tu {
                if narrow_set.contains(u) {
                    *totals.entry(*u).or_insert(0) += 1;
                }
            }
            if !totals.is_empty() {
                let mut clone = bb.term.clone();
                let mut mapped: HashMap<Reg, usize> = HashMap::default();
                map_use_regs_in_term(&mut clone, 4, &mut |r| {
                    if narrow_set.contains(r) {
                        *mapped.entry(*r).or_insert(0) += 1;
                    }
                });
                for (r, total) in totals {
                    if mapped.get(&r).copied().unwrap_or(0) != total {
                        narrow_bad.insert(r);
                    }
                }
            }
        }
    }
    let mut wide_map: HashMap<Reg, Reg> = HashMap::default();
    let mut narrow_map: HashMap<Reg, Reg> = HashMap::default();
    let mut active: Vec<(usize, usize)> = Vec::new();
    for c in &cands {
        let Some(&s) = map.get(&c.dst) else {
            continue;
        };
        let source_zero = def_zero.get(&s).copied().unwrap_or(false);
        if c.width == 4 && !source_zero && !c.fold_wide && narrow_bad.contains(&c.dst) {
            continue;
        }
        if c.width == 4 && !source_zero && !c.fold_wide {
            narrow_map.insert(c.dst, s);
        } else {
            wide_map.insert(c.dst, s);
        }
        active.push((c.bid, c.idx));
    }
    if wide_map.is_empty() && narrow_map.is_empty() && self_copies.is_empty() {
        return false;
    }
    if !wide_map.is_empty() {
        apply_rename(mir, &wide_map);
    }
    if !narrow_map.is_empty() {
        for bb in &mut mir.blocks {
            for inst in &mut bb.insts {
                map_use_regs_in_kind(&mut inst.kind, 4, &mut |r| {
                    if let Some(&s) = narrow_map.get(r) {
                        *r = s;
                    }
                });
            }
            map_use_regs_in_term(&mut bb.term, 4, &mut |r| {
                if let Some(&s) = narrow_map.get(r) {
                    *r = s;
                }
            });
        }
    }
    for (bid, idx) in active.into_iter().chain(self_copies) {
        if let Some(inst) = mir.blocks[bid].insts.get_mut(idx) {
            inst.kind = MirInstKind::Nop;
        }
    }
    // Remove Nops and copies that became self-moves, except width-4 self
    // moves which carry a zero-extension.
    for bb in &mut mir.blocks {
        bb.insts.retain(|inst| {
            !matches!(inst.kind, MirInstKind::Nop)
                && !matches!(
                    inst.kind,
                    MirInstKind::Mov {
                        dst: Reg::Virt(d),
                        src: Value::Reg(Reg::Virt(s)),
                        width,
                    } if d == s && width != 4
                )
        });
    }
    true
}
