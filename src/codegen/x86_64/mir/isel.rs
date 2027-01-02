// src/codegen/x86_64/mir/isel.rs - x86_64 instruction selection / ABI lowering.
//
// The lowerer emits a small number of target-independent/MIR pseudo ops
// (`CallRaw`, `Select`, wide moves, ...).  This pass turns them into concrete
// x86_64-oriented MIR:
//   * SysV argument classification, argument setup moves and outgoing stack
//     stores;
//   * explicit fixed-register definitions/clobbers for calls;
//   * Select expanded to a diamond CFG;
//   * return values remain in the terminator and are moved to %rax/%xmm0 by
//     the emitter (no branch follows `ret`).
//
// Register allocation runs after this pass, so every fixed physical register
// introduced here is visible to liveness and interferes with virtual values.

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::collections::VecDeque;

use super::cfgopt;
use super::gvn;
use super::ir::*;
use super::licm;
use super::lower::{aggregate_ty, is_128_ty, scalar_of};
use crate::ast::Type;
use crate::codegen::x86_64::codegen::AbiClass;
use crate::diagnostics::Span;

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn new_label(mir: &MirFunction, suffix: &str, id: u32) -> String {
    format!(".Lmir_{}_{}_{}", sanitize(&mir.name), suffix, id)
}

fn mir_pass_time_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_MIR_PASS_TIME").is_some())
}

/// Promote non-escaping scalar stack locals (SROA / mem2reg at MIR level).
///
/// Address-taken local scalars are represented as `FrameAddr` + `Load`/`Store`
/// even when the address never leaves the function.  Keeping such a local in
/// memory costs an address computation plus load/store traffic in every hot
/// loop iteration.  When every use of a slot's address is a direct constant
/// `Load`/`Store` at one offset/width/class, and the slot is definitely stored
/// before every load, replace the accesses with a single virtual register.
#[derive(Clone)]
struct LocalAcc {
    offset: i64,
    width: u8,
    signed: bool,
    reads: bool,
    writes: bool,
    class: Option<RegClass>,
    ty: Option<Type>,
}

fn local_location_must_defined(
    mir: &MirFunction,
    addr_of: &HashMap<Reg, (u32, i64)>,
    slot: u32,
    offset: i64,
    width: u8,
    escape_groups: &HashSet<u32>,
) -> Option<HashMap<u32, bool>> {
    let n = mir.blocks.len();
    if n == 0 {
        return None;
    }
    let access = |kind: &MirInstKind| -> Option<(u32, i64, u8, bool, bool)> {
        match kind {
            MirInstKind::Load {
                base,
                index: None,
                disp,
                width,
                volatile: false,
                ..
            } => addr_of
                .get(base)
                .map(|&(s, bo)| (s, bo.wrapping_add(*disp), *width, true, false)),
            MirInstKind::AluMem {
                mem:
                    MemOperand {
                        base,
                        index: None,
                        disp,
                        width,
                        ..
                    },
                ..
            }
            | MirInstKind::CmpSetMem {
                mem:
                    MemOperand {
                        base,
                        index: None,
                        disp,
                        width,
                        ..
                    },
                ..
            }
            | MirInstKind::CmovMem {
                mem:
                    MemOperand {
                        base,
                        index: None,
                        disp,
                        width,
                        ..
                    },
                ..
            } => addr_of
                .get(base)
                .map(|&(s, bo)| (s, bo.wrapping_add(*disp), *width, true, false)),
            MirInstKind::Store {
                base,
                index: None,
                disp,
                width,
                volatile: false,
                ..
            } => addr_of
                .get(base)
                .map(|&(s, bo)| (s, bo.wrapping_add(*disp), *width, false, true)),
            MirInstKind::MemAlu {
                mem:
                    MemOperand {
                        base,
                        index: None,
                        disp,
                        width,
                        ..
                    },
                ..
            } => addr_of
                .get(base)
                .map(|&(s, bo)| (s, bo.wrapping_add(*disp), *width, true, true)),
            _ => None,
        }
    };
    let mut in_def = vec![true; n];
    if (mir.entry as usize) < n {
        in_def[mir.entry as usize] = false;
    }
    loop {
        let mut changed = false;
        for bid in 0..n {
            let mut d = in_def[bid];
            for inst in &mir.blocks[bid].insts {
                if inst.call_group.is_some_and(|g| escape_groups.contains(&g)) {
                    d = true;
                    continue;
                }
                if let Some((s, o, w, _, writes)) = access(&inst.kind) {
                    if s == slot && o == offset && w == width && writes {
                        d = true;
                    }
                }
            }
            for s in mir.succs(bid as u32) {
                let si = s as usize;
                if si < n {
                    let nd = in_def[si] && d;
                    if nd != in_def[si] {
                        in_def[si] = nd;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut store_before: HashMap<u32, bool> = HashMap::default();
    for bid in 0..n {
        let mut d = in_def[bid];
        for inst in &mir.blocks[bid].insts {
            if let Some(g) = inst.call_group {
                if escape_groups.contains(&g) {
                    store_before.insert(g, d);
                    d = true;
                    continue;
                }
            }
            if let Some((s, o, w, reads, writes)) = access(&inst.kind) {
                if s == slot && o == offset && w == width {
                    if reads && !d {
                        return None;
                    }
                    if writes {
                        d = true;
                    }
                }
            }
        }
    }
    Some(store_before)
}

fn promote_stack_locals(mir: &mut MirFunction, preserve_debug: bool) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_SROA").as_deref() != Ok("0"))
        || mir.stack_slots.is_empty()
    {
        return false;
    }
    let mut debug_slots: HashSet<u32> = HashSet::default();
    if preserve_debug {
        for &(_, _, slot) in &mir.debug_slots {
            debug_slots.insert(slot);
        }
    }
    let mut def_count: HashMap<Reg, usize> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_, defs) = super::regalloc::inst_uses_defs_raw(inst);
            for r in defs {
                *def_count.entry(r).or_insert(0) += 1;
            }
        }
    }
    // Abstract address map: vreg -> (slot, byte offset).
    let mut addr_of: HashMap<Reg, (u32, i64)> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::FrameAddr {
                dst: Reg::Virt(_),
                slot,
                addend,
            } = &inst.kind
            {
                let dst = match &inst.kind {
                    MirInstKind::FrameAddr { dst, .. } => *dst,
                    _ => unreachable!(),
                };
                let slot_ok = mir
                    .stack_slots
                    .get(*slot as usize)
                    .is_some_and(|s| s.kind == StackObjectKind::Local)
                    && !debug_slots.contains(slot);
                if slot_ok && def_count.get(&dst).copied() == Some(1) {
                    addr_of.insert(dst, (*slot, *addend));
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for bb in &mir.blocks {
            for inst in &bb.insts {
                match &inst.kind {
                    MirInstKind::Mov {
                        dst: Reg::Virt(d),
                        src: Value::Reg(Reg::Virt(s)),
                        width: 8,
                    } if def_count.get(&Reg::Virt(*d)).copied() == Some(1)
                        && !addr_of.contains_key(&Reg::Virt(*d)) =>
                    {
                        if let Some(&loc) = addr_of.get(&Reg::Virt(*s)) {
                            addr_of.insert(Reg::Virt(*d), loc);
                            changed = true;
                        }
                    },
                    MirInstKind::Lea {
                        dst: Reg::Virt(d),
                        base: Reg::Virt(b),
                        index: None,
                        disp,
                        width: 8,
                    } if def_count.get(&Reg::Virt(*d)).copied() == Some(1)
                        && !addr_of.contains_key(&Reg::Virt(*d)) =>
                    {
                        if let Some(&(slot, off)) = addr_of.get(&Reg::Virt(*b)) {
                            addr_of.insert(Reg::Virt(*d), (slot, off.wrapping_add(*disp)));
                            changed = true;
                        }
                    },
                    _ => {},
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut bad: HashSet<u32> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::FrameAddr { dst, slot, .. } = &inst.kind {
                if !addr_of.contains_key(dst) && bad.insert(*slot) {
                    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                    if *TRACE.get_or_init(|| std::env::var_os("DCC_MIR_SROA_TRACE").is_some()) {
                        eprintln!(
                            "SROA-BAD fn={} bb={} slot={} kind=unmapped FrameAddr",
                            mir.name, bb.name, slot
                        );
                    }
                }
            } else {
                match &inst.kind {
                    MirInstKind::InlineAsm(ia) => {
                        for op in ia.outputs.iter().chain(ia.inputs.iter()) {
                            bad.insert(op.slot);
                            if let Some(s) = op.init_slot {
                                bad.insert(s);
                            }
                            if let Some(s) = op.init_addr_slot {
                                bad.insert(s);
                            }
                        }
                    },
                    MirInstKind::AtomicRmw {
                        addr_slot,
                        rhs_slot,
                        ..
                    } => {
                        bad.insert(*addr_slot);
                        bad.insert(*rhs_slot);
                    },
                    MirInstKind::AtomicCas {
                        addr_slot,
                        expected_slot,
                        desired_slot,
                        ..
                    } => {
                        bad.insert(*addr_slot);
                        bad.insert(*expected_slot);
                        bad.insert(*desired_slot);
                    },
                    _ => {},
                }
            }
        }
    }
    let mut accesses: HashMap<u32, Vec<LocalAcc>> = HashMap::default();
    // Call groups to which a slot's address escapes (e.g. `&local` passed as
    // a call argument).  Such a slot can still be promoted for its direct
    // load/store accesses: we synchronise the value to memory only around the
    // escaping call, instead of keeping the scalar in memory on every path.
    let mut escape_groups: HashMap<u32, HashSet<u32>> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let mut handled = false;
            match &inst.kind {
                MirInstKind::FrameAddr { dst, .. } if addr_of.contains_key(dst) => {
                    handled = true;
                },
                MirInstKind::Mov {
                    dst: Reg::Virt(d),
                    src: Value::Reg(Reg::Virt(s)),
                    width: 8,
                } if addr_of.contains_key(&Reg::Virt(*d))
                    && addr_of.get(&Reg::Virt(*s)) == addr_of.get(&Reg::Virt(*d)) =>
                {
                    handled = true;
                },
                MirInstKind::Lea {
                    dst: Reg::Virt(d),
                    base: Reg::Virt(b),
                    index: None,
                    disp,
                    width: 8,
                } if addr_of.contains_key(&Reg::Virt(*d))
                    && addr_of
                        .get(&Reg::Virt(*b))
                        .map(|&(slot, off)| (slot, off.wrapping_add(*disp)))
                        == addr_of.get(&Reg::Virt(*d)).copied() =>
                {
                    handled = true;
                },
                MirInstKind::Load {
                    dst,
                    base,
                    index: None,
                    disp,
                    width,
                    signed,
                    volatile: false,
                } if addr_of.contains_key(base) => {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let ty = match dst {
                        Reg::Virt(v) => mir.vregs.get(*v as usize).and_then(|i| i.ty.clone()),
                        _ => None,
                    };
                    accesses.entry(slot).or_default().push(LocalAcc {
                        offset: off.wrapping_add(*disp),
                        width: *width,
                        signed: *signed,
                        reads: true,
                        writes: false,
                        class: Some(mir.vreg_class(*dst)),
                        ty,
                    });
                    handled = true;
                },
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src,
                    width,
                    volatile: false,
                } if addr_of.contains_key(base) => {
                    let escapes = matches!(src, Value::Reg(r) if addr_of.contains_key(r));
                    if !escapes {
                        let &(slot, off) = addr_of.get(base).unwrap();
                        let class = match src {
                            Value::Reg(r) => Some(mir.vreg_class(*r)),
                            Value::Imm(_) => None,
                        };
                        accesses.entry(slot).or_default().push(LocalAcc {
                            offset: off.wrapping_add(*disp),
                            width: *width,
                            signed: false,
                            reads: false,
                            writes: true,
                            class,
                            ty: None,
                        });
                        handled = true;
                    }
                },
                MirInstKind::AluMem {
                    op: _,
                    dst,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width,
                            ..
                        },
                } if addr_of.contains_key(base)
                    && !addr_of.contains_key(dst)
                    && mir.vreg_class(*dst) == RegClass::Gp =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    accesses.entry(slot).or_default().push(LocalAcc {
                        offset: off.wrapping_add(*disp),
                        width: *width,
                        signed: false,
                        reads: true,
                        writes: false,
                        class: Some(RegClass::Gp),
                        ty: None,
                    });
                    handled = true;
                },
                MirInstKind::CmpSetMem {
                    lhs,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width,
                            ..
                        },
                    width: cw,
                    ..
                } if addr_of.contains_key(base)
                    && !matches!(lhs, Value::Reg(r) if addr_of.contains_key(r))
                    && *cw == *width =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    accesses.entry(slot).or_default().push(LocalAcc {
                        offset: off.wrapping_add(*disp),
                        width: *width,
                        signed: false,
                        reads: true,
                        writes: false,
                        class: Some(RegClass::Gp),
                        ty: None,
                    });
                    handled = true;
                },
                MirInstKind::MemAlu {
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width,
                            ..
                        },
                    src,
                    ..
                } if addr_of.contains_key(base)
                    && !matches!(src, Value::Reg(r) if addr_of.contains_key(r)) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let class = match src {
                        Value::Reg(r) => Some(mir.vreg_class(*r)),
                        Value::Imm(_) => None,
                    };
                    accesses.entry(slot).or_default().push(LocalAcc {
                        offset: off.wrapping_add(*disp),
                        width: *width,
                        signed: false,
                        reads: true,
                        writes: true,
                        class,
                        ty: None,
                    });
                    handled = true;
                },
                MirInstKind::CmovMem {
                    dst,
                    cond,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width: mw,
                            ..
                        },
                    else_,
                    width,
                    ..
                } if addr_of.contains_key(base)
                    && *mw == *width
                    && !matches!(cond, Value::Reg(r) if addr_of.contains_key(r))
                    && !matches!(else_, Value::Reg(r) if addr_of.contains_key(r))
                    && !addr_of.contains_key(dst)
                    && mir.vreg_class(*dst) == RegClass::Gp =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    accesses.entry(slot).or_default().push(LocalAcc {
                        offset: off.wrapping_add(*disp),
                        width: *width,
                        signed: false,
                        reads: true,
                        writes: false,
                        class: Some(RegClass::Gp),
                        ty: None,
                    });
                    handled = true;
                },
                _ => {},
            }
            if !handled {
                let (uses, defs) = super::regalloc::inst_uses_defs_raw(inst);
                let mut use_slots: Vec<u32> = Vec::new();
                for r in uses.iter() {
                    if let Some(&(slot, _)) = addr_of.get(r) {
                        if !use_slots.contains(&slot) {
                            use_slots.push(slot);
                        }
                    }
                }
                let mut def_has_mapped = false;
                for r in defs.iter() {
                    if addr_of.contains_key(r) {
                        def_has_mapped = true;
                    }
                }
                let escape_ok =
                    inst.call_group.is_some() && !def_has_mapped && !use_slots.is_empty();
                if escape_ok {
                    let g = inst.call_group.unwrap();
                    for slot in use_slots {
                        escape_groups.entry(slot).or_default().insert(g);
                    }
                } else {
                    for r in uses.iter().chain(defs.iter()) {
                        if let Some(&(slot, _)) = addr_of.get(r) {
                            let fresh = bad.insert(slot);
                            if fresh {
                                static TRACE: std::sync::OnceLock<bool> =
                                    std::sync::OnceLock::new();
                                if *TRACE.get_or_init(|| {
                                    std::env::var_os("DCC_MIR_SROA_TRACE").is_some()
                                }) {
                                    eprintln!(
                                        "SROA-BAD fn={} bb={} slot={} kind={:?}",
                                        mir.name, bb.name, slot, inst.kind
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut term_uses = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut term_uses);
        for r in term_uses {
            if let Some(&(slot, _)) = addr_of.get(&r) {
                bad.insert(slot);
            }
        }
    }

    struct GroupSpan {
        bid: usize,
        start: usize,
        end: usize,
        valid: bool,
    }
    let mut group_spans: HashMap<u32, GroupSpan> = HashMap::default();
    for (bid, bb) in mir.blocks.iter().enumerate() {
        for (idx, inst) in bb.insts.iter().enumerate() {
            let Some(g) = inst.call_group else { continue };
            match group_spans.get_mut(&g) {
                Some(span) => {
                    if span.bid != bid || idx != span.end + 1 {
                        span.valid = false;
                    } else {
                        span.end = idx;
                    }
                },
                None => {
                    group_spans.insert(
                        g,
                        GroupSpan {
                            bid,
                            start: idx,
                            end: idx,
                            valid: true,
                        },
                    );
                },
            }
        }
    }
    // Validate escape groups: contiguous span in one block, and no direct
    // access to the same slot inside the call setup (which would need to see
    // the synchronised memory value mid-group).
    for (&slot, groups) in &escape_groups {
        let mut ok = true;
        for &g in groups {
            let Some(span) = group_spans.get(&g) else {
                ok = false;
                break;
            };
            if !span.valid {
                ok = false;
                break;
            }
            for inst in &mir.blocks[span.bid].insts[span.start..=span.end] {
                let touches = match &inst.kind {
                    MirInstKind::Load {
                        base,
                        index: None,
                        volatile: false,
                        ..
                    }
                    | MirInstKind::Store {
                        base,
                        index: None,
                        volatile: false,
                        ..
                    } => addr_of.get(base).is_some_and(|&(s, _)| s == slot),
                    MirInstKind::AluMem {
                        mem:
                            MemOperand {
                                base, index: None, ..
                            },
                        ..
                    }
                    | MirInstKind::CmpSetMem {
                        mem:
                            MemOperand {
                                base, index: None, ..
                            },
                        ..
                    }
                    | MirInstKind::CmovMem {
                        mem:
                            MemOperand {
                                base, index: None, ..
                            },
                        ..
                    }
                    | MirInstKind::MemAlu {
                        mem:
                            MemOperand {
                                base, index: None, ..
                            },
                        ..
                    } => addr_of.get(base).is_some_and(|&(s, _)| s == slot),
                    _ => false,
                };
                if touches {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
        }
        if !ok {
            bad.insert(slot);
        }
    }
    let mut escape_plans: HashMap<u32, Vec<(usize, usize, usize, u32, bool)>> = HashMap::default();
    let mut promotions: HashMap<(u32, i64), (Reg, RegClass, u8)> = HashMap::default();
    let mut promoted_slots: HashSet<u32> = HashSet::default();
    for (&slot, accs) in &accesses {
        if bad.contains(&slot) || accs.is_empty() {
            continue;
        }
        let groups = escape_groups.get(&slot).cloned().unwrap_or_default();
        if !groups.is_empty() {
            // Escaping slots are kept to a single scalar location; synchronise
            // it to/from memory around the call groups where its address escapes.
            let first = &accs[0];
            if !matches!(first.width, 1 | 2 | 4 | 8)
                || accs
                    .iter()
                    .any(|a| a.offset != first.offset || a.width != first.width)
            {
                continue;
            }
            let mut class: Option<RegClass> = None;
            let mut ty: Option<Type> = None;
            let mut has_load = false;
            let mut has_store = false;
            let mut ok = true;
            for a in accs {
                if let Some(c) = a.class {
                    match class {
                        None => class = Some(c),
                        Some(prev) if prev != c => {
                            ok = false;
                            break;
                        },
                        _ => {},
                    }
                }
                if a.reads {
                    has_load = true;
                    if ty.is_none() {
                        ty = a.ty.clone();
                    }
                }
                if a.writes {
                    has_store = true;
                }
            }
            if !ok || !has_load || !has_store {
                continue;
            }
            let Some(class) = class else { continue };
            if class == RegClass::Xmm
                && (!matches!(first.width, 4 | 8)
                    || accs.iter().any(|a| a.writes && a.class.is_none()))
            {
                continue;
            }
            let Some(store_before) = local_location_must_defined(
                mir,
                &addr_of,
                slot,
                first.offset,
                first.width,
                &groups,
            ) else {
                continue;
            };
            let mut plans = Vec::new();
            let mut plans_ok = true;
            for &g in &groups {
                let Some(span) = group_spans.get(&g) else {
                    plans_ok = false;
                    break;
                };
                if !span.valid {
                    plans_ok = false;
                    break;
                }
                plans.push((
                    span.bid,
                    span.start,
                    span.end,
                    g,
                    store_before.get(&g).copied().unwrap_or(false),
                ));
            }
            if !plans_ok {
                continue;
            }
            plans.sort_unstable();
            if !plans.is_empty() {
                escape_plans.insert(slot, plans);
            }
            let reg = mir.new_vreg(class, first.width, ty);
            promotions.insert((slot, first.offset), (reg, class, first.width));
            promoted_slots.insert(slot);
            continue;
        }
        // Non-escaping slot: promote each non-overlapping constant field
        // location independently (SROA).  This covers local structs/arrays
        // whose fields are initialized and read without their address escaping.
        let mut by_offset: HashMap<i64, Vec<&LocalAcc>> = HashMap::default();
        for a in accs {
            by_offset.entry(a.offset).or_default().push(a);
        }
        let mut offsets: Vec<i64> = by_offset.keys().copied().collect();
        offsets.sort_unstable();
        let mut ok = true;
        let mut ranges: Vec<(i64, i64)> = Vec::new();
        for &off in &offsets {
            let list = &by_offset[&off];
            let w = list[0].width;
            if !matches!(w, 1 | 2 | 4 | 8) || list.iter().any(|a| a.width != w) {
                ok = false;
                break;
            }
            if off < 0 || off.checked_add(w as i64).is_none() {
                ok = false;
                break;
            }
            let lo = off;
            let hi = off + w as i64;
            if let Some(&(plo, phi)) = ranges.last() {
                if plo < hi && lo < phi {
                    ok = false;
                    break;
                }
            }
            ranges.push((lo, hi));
        }
        if !ok {
            continue;
        }
        let mut slot_promos = Vec::new();
        for &off in &offsets {
            let list = &by_offset[&off];
            let first = list[0];
            let mut class: Option<RegClass> = None;
            let mut ty: Option<Type> = None;
            let mut has_read = false;
            for a in list {
                if let Some(c) = a.class {
                    match class {
                        None => class = Some(c),
                        Some(prev) if prev != c => {
                            ok = false;
                            break;
                        },
                        _ => {},
                    }
                }
                if a.reads {
                    has_read = true;
                    if ty.is_none() {
                        ty = a.ty.clone();
                    }
                }
            }
            if !ok {
                break;
            }
            let class = class.unwrap_or(RegClass::Gp);
            if class == RegClass::Xmm
                && (!matches!(first.width, 4 | 8)
                    || list.iter().any(|a| a.writes && a.class.is_none()))
            {
                ok = false;
                break;
            }
            if has_read
                && local_location_must_defined(
                    mir,
                    &addr_of,
                    slot,
                    off,
                    first.width,
                    &HashSet::default(),
                )
                .is_none()
            {
                ok = false;
                break;
            }
            slot_promos.push((off, class, first.width, ty));
        }
        if !ok {
            continue;
        }
        for (off, class, width, ty) in slot_promos {
            let reg = mir.new_vreg(class, width, ty);
            promotions.insert((slot, off), (reg, class, width));
        }
        promoted_slots.insert(slot);
    }
    {
        static STATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *STATS.get_or_init(|| std::env::var_os("DCC_MIR_SROA_STATS").is_some()) {
            for (&slot, accs) in &accesses {
                if promoted_slots.contains(&slot) {
                    continue;
                }
                let first = &accs[0];
                let offs: HashSet<(i64, u8)> = accs.iter().map(|a| (a.offset, a.width)).collect();
                let name = mir
                    .stack_slots
                    .get(slot as usize)
                    .and_then(|s| s.name.as_deref())
                    .unwrap_or("?");
                eprintln!(
                    "SROA-REJECT fn={} slot={} name={} size={} bad={} n={} shapes={:?} reads={} writes={}",
                    mir.name,
                    slot,
                    name,
                    mir.stack_slots.get(slot as usize).map(|s| s.size).unwrap_or(-1),
                    bad.contains(&slot),
                    accs.len(),
                    offs,
                    first.reads,
                    first.writes
                );
            }
        }
    }
    if promotions.is_empty() {
        return false;
    }
    // Synchronise promoted values around address-escaping call groups.
    let mut before_inserts: HashMap<(usize, usize), Vec<MirInst>> = HashMap::default();
    let mut after_inserts: HashMap<(usize, usize), Vec<MirInst>> = HashMap::default();
    for (&slot, plans) in &escape_plans {
        let acc = &accesses[&slot][0];
        let Some(&(val, _, _)) = promotions.get(&(slot, acc.offset)) else {
            continue;
        };
        for &(bid, start, _end, _g, store_before) in plans {
            if !store_before {
                continue;
            }
            let span = mir.blocks[bid].insts[start].span.clone();
            let addr = mir.new_vreg(RegClass::Gp, 8, None);
            let fa = MirInst::new(
                MirInstKind::FrameAddr {
                    dst: addr,
                    slot,
                    addend: acc.offset,
                },
                span.clone(),
            );
            let st = MirInst::new(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: 0,
                    src: Value::Reg(val),
                    width: acc.width,
                    volatile: false,
                },
                span,
            );
            before_inserts
                .entry((bid, start))
                .or_default()
                .extend([fa, st]);
        }
    }
    for (&slot, plans) in &escape_plans {
        let acc = &accesses[&slot][0];
        let Some(&(val, _, _)) = promotions.get(&(slot, acc.offset)) else {
            continue;
        };
        for &(bid, _start, end, _g, store_before) in plans {
            let _ = store_before;
            let span = mir.blocks[bid].insts[end].span.clone();
            let addr = mir.new_vreg(RegClass::Gp, 8, None);
            let fa = MirInst::new(
                MirInstKind::FrameAddr {
                    dst: addr,
                    slot,
                    addend: acc.offset,
                },
                span.clone(),
            );
            let ld = MirInst::new(
                MirInstKind::Load {
                    dst: val,
                    base: addr,
                    index: None,
                    disp: 0,
                    width: acc.width,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            after_inserts
                .entry((bid, end))
                .or_default()
                .extend([fa, ld]);
        }
    }
    let mut changed = false;
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            let replacement = match &inst.kind {
                MirInstKind::Load {
                    dst,
                    base,
                    index: None,
                    disp,
                    width,
                    signed,
                    volatile: false,
                } if addr_of.get(base).is_some_and(|&(slot, off)| {
                    promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, class, _) =
                        promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    let dst = *dst;
                    let width = *width;
                    let signed = *signed;
                    Some(if class == RegClass::Xmm || width == 8 {
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(prom),
                            width,
                        }
                    } else if class == RegClass::Gp {
                        let to_width = if signed && width == 4 { 8 } else { 4 };
                        MirInstKind::Convert {
                            dst,
                            src: Value::Reg(prom),
                            from: CvtType {
                                width,
                                signed,
                                is_float: false,
                            },
                            to: CvtType {
                                width: to_width,
                                signed,
                                is_float: false,
                            },
                        }
                    } else {
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(prom),
                            width,
                        }
                    })
                },
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src,
                    width,
                    volatile: false,
                } if addr_of.get(base).is_some_and(|&(slot, off)| {
                    promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, _, _) = promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    Some(MirInstKind::Mov {
                        dst: prom,
                        src: src.clone(),
                        width: *width,
                    })
                },
                MirInstKind::AluMem {
                    op,
                    dst,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width,
                            ..
                        },
                } if addr_of.get(base).is_some_and(|&(slot, off)| {
                    promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, _, _) = promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    Some(MirInstKind::Alu {
                        op: *op,
                        dst: *dst,
                        src: Value::Reg(prom),
                        width: *width,
                    })
                },
                MirInstKind::CmpSetMem {
                    dst,
                    lhs,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width: mw,
                            ..
                        },
                    width,
                    signed,
                    cc,
                } if *mw == *width
                    && addr_of.get(base).is_some_and(|&(slot, off)| {
                        promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                    }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, _, _) = promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    Some(MirInstKind::CmpSet {
                        dst: *dst,
                        lhs: lhs.clone(),
                        rhs: Value::Reg(prom),
                        width: *width,
                        signed: *signed,
                        is_float: false,
                        cc: *cc,
                    })
                },
                MirInstKind::MemAlu {
                    op,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width,
                            ..
                        },
                    src,
                } if addr_of.get(base).is_some_and(|&(slot, off)| {
                    promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, _, _) = promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    Some(MirInstKind::Alu {
                        op: *op,
                        dst: prom,
                        src: src.clone(),
                        width: *width,
                    })
                },
                MirInstKind::CmovMem {
                    dst,
                    cond,
                    mem:
                        MemOperand {
                            base,
                            index: None,
                            disp,
                            width: mw,
                            ..
                        },
                    else_,
                    width,
                    cond_width,
                } if mw == width
                    && addr_of.get(base).is_some_and(|&(slot, off)| {
                        promotions.contains_key(&(slot, off.wrapping_add(*disp)))
                    }) =>
                {
                    let &(slot, off) = addr_of.get(base).unwrap();
                    let &(prom, _, _) = promotions.get(&(slot, off.wrapping_add(*disp))).unwrap();
                    Some(MirInstKind::Cmov {
                        dst: *dst,
                        cond: cond.clone(),
                        cond_width: *cond_width,
                        then_: Value::Reg(prom),
                        else_: else_.clone(),
                        width: *width,
                    })
                },
                _ => None,
            };
            if let Some(kind) = replacement {
                inst.kind = kind;
                inst.remat = None;
                inst.branch_only = false;
                changed = true;
            }
        }
    }
    if !before_inserts.is_empty() || !after_inserts.is_empty() {
        for (bid, bb) in mir.blocks.iter_mut().enumerate() {
            let old = std::mem::take(&mut bb.insts);
            let mut out = Vec::with_capacity(old.len() + 4);
            for (idx, inst) in old.into_iter().enumerate() {
                if let Some(pre) = before_inserts.remove(&(bid, idx)) {
                    out.extend(pre);
                }
                out.push(inst);
                if let Some(post) = after_inserts.remove(&(bid, idx)) {
                    out.extend(post);
                }
            }
            bb.insts = out;
        }
        changed = true;
    }
    changed
}

pub(crate) fn select(mir: &mut MirFunction, _frame_pointer: bool, preserve_debug: bool) {
    let timing = mir_pass_time_enabled();
    let fn_name = mir.name.clone();
    macro_rules! timed_pass {
        ($label:literal, $body:expr) => {{
            let t = std::time::Instant::now();
            let result = $body;
            if timing {
                eprintln!(
                    "MIRPASS fn={} phase=isel pass={} us={}",
                    fn_name,
                    $label,
                    t.elapsed().as_micros()
                );
            }
            result
        }};
    }
    timed_pass!("lower_selects", lower_selects(mir));
    timed_pass!("lower_calls", lower_calls(mir));
    timed_pass!("select_instructions", select_instructions(mir));
    timed_pass!("promote_locals", promote_stack_locals(mir, preserve_debug));
    timed_pass!("frame_memory", optimize_frame_memory(mir, preserve_debug));
    timed_pass!("cleanup_pre_gvn", cleanup_machine(mir));
    let gvn_changed = timed_pass!("gvn", gvn::optimize(mir));
    let licm_changed = timed_pass!("licm", licm::optimize(mir));
    if gvn_changed || licm_changed {
        timed_pass!("cleanup_post_gvn", cleanup_machine(mir));
    }
    let cfgopt_changed = timed_pass!("cfgopt", cfgopt::optimize(mir));
    if cfgopt_changed {
        timed_pass!("cleanup_post_cfgopt", cleanup_machine(mir));
        timed_pass!("cfgopt_cleanup", cfgopt::cleanup_cfg(mir));
    }
    timed_pass!("fuse_memory_ops", fuse_memory_ops(mir));
    timed_pass!("fuse_mem_rmw", fuse_mem_rmw(mir));
    timed_pass!("fuse_address_ops", fuse_address_ops(mir));
    timed_pass!("fuse_lea_chains", fuse_lea_chains(mir));
    // fuse_lea_chains can turn Mov+Shift into a two-address Lea whose base is
    // still the preceding copy destination; collapse the now-redundant copy.
    fold_mov_lea_pairs(mir);
    timed_pass!("fuse_memory_lookahead", fuse_memory_ops_lookahead(mir));
    if timed_pass!("fuse_narrow_cmp", fuse_narrow_load_cmp_copies(mir)) {
        timed_pass!("cleanup_post_narrow_cmp", cleanup_machine(mir));
    }
    timed_pass!("if_convert_returns", if_convert_returns(mir));
    timed_pass!("mark_nonnegative_loop_iv", mark_nonnegative_loop_iv(mir));
    timed_pass!("narrow_sext_loads", narrow_sign_extend_loads(mir));
    timed_pass!("strip_converts", strip_redundant_converts_pre_ra(mir));
    timed_pass!("simplify_compare_truth", simplify_compare_truth(mir));
    timed_pass!("mark_branch_cmps", mark_branch_only_cmps(mir));
    if timed_pass!("endian", super::endian::fold(mir)) {
        timed_pass!("cleanup_post_endian", cleanup_machine(mir));
    }
    timed_pass!("finalize_flags", finalize_operand_flags(mir));
}

fn reg_use_def_counts(mir: &MirFunction) -> (HashMap<Reg, usize>, HashMap<Reg, usize>) {
    let mut uses = HashMap::default();
    let mut defs = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (u, d) = super::regalloc::inst_uses_defs(mir, inst);
            for r in u {
                *uses.entry(r).or_insert(0) += 1;
            }
            for r in d {
                *defs.entry(r).or_insert(0) += 1;
            }
        }
        match &bb.term {
            MirTerm::Branch { cond, .. } => {
                *uses.entry(*cond).or_insert(0) += 1;
            },
            MirTerm::Ret {
                val: Some(Value::Reg(r)),
                ..
            } => {
                *uses.entry(*r).or_insert(0) += 1;
            },
            MirTerm::IndirectJump { target, .. } => {
                *uses.entry(*target).or_insert(0) += 1;
            },
            _ => {},
        }
    }
    (uses, defs)
}

/// Machine-level cleanup pass: no-op Convert legalisation, self-move removal,
/// conservative single-use copy propagation, and dead pure-def elimination.
/// All rewrites are block-local and only touch value registers, never memory
/// or ABI-visible side effects.
/// Collapse `(u32)s` lowering artefacts shaped as
/// `Mov t64, s; Alu32.And t, 0xffffffff; Mov32 d, t` into a single
/// `Mov32 d, s`.  The 32-bit move already truncates and zero-extends the low
/// half; keeping the temporary mask sequence costs two extra instructions on
/// hot conversion paths (e.g. sqlite3VdbeExec record serialization).
fn fold_narrow_mask_copies(mir: &mut MirFunction) {
    let (uses, defs) = reg_use_def_counts(mir);
    for bb in &mut mir.blocks {
        let mut insts = std::mem::take(&mut bb.insts);
        let mut i = 0usize;
        while i + 2 < insts.len() {
            let pat = match (&insts[i].kind, &insts[i + 1].kind, &insts[i + 2].kind) {
                (
                    MirInstKind::Mov {
                        dst: Reg::Virt(t),
                        src: Value::Reg(Reg::Virt(s)),
                        width: 8,
                    },
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: Reg::Virt(at),
                        src: Value::Imm(k),
                        width: 4,
                    },
                    MirInstKind::Mov {
                        dst: Reg::Virt(d),
                        src: Value::Reg(Reg::Virt(mt)),
                        width: 4,
                    },
                ) if at == t
                    && mt == t
                    && t != s
                    && t != d
                    && (*k as u32) == u32::MAX
                    && insts[i].call_group.is_none()
                    && insts[i + 1].call_group.is_none()
                    && insts[i + 2].call_group.is_none()
                    && !insts[i].branch_only
                    && !insts[i + 1].branch_only
                    && !insts[i + 2].branch_only
                    && uses.get(&Reg::Virt(*t)).copied().unwrap_or(0) == 2
                    && defs.get(&Reg::Virt(*t)).copied().unwrap_or(0) == 2 =>
                {
                    Some((*t, *s, *d))
                },
                _ => None,
            };
            if let Some((_t, s, d)) = pat {
                insts[i].kind = MirInstKind::Nop;
                insts[i + 1].kind = MirInstKind::Nop;
                insts[i + 2].kind = MirInstKind::Mov {
                    dst: Reg::Virt(d),
                    src: Value::Reg(Reg::Virt(s)),
                    width: 4,
                };
                insts[i + 2].remat = None;
                i += 3;
            } else {
                i += 1;
            }
        }
        insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
        bb.insts = insts;
    }
}

/// Fold `Mov d, s; Lea d, [.. d ..]` into a single `Lea d, [.. s ..]`.
/// Lowering's two-address arithmetic emits the copy before constant-multiply
/// LEA selection; using `s` directly avoids a hot extra register move.
fn fold_mov_lea_pairs(mir: &mut MirFunction) {
    for bb in &mut mir.blocks {
        let mut insts = std::mem::take(&mut bb.insts);
        let mut i = 0usize;
        while i + 1 < insts.len() {
            let mut fold = None;
            if !insts[i].branch_only
                && !insts[i + 1].branch_only
                && insts[i].call_group.is_none()
                && insts[i + 1].call_group.is_none()
            {
                if let (
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(s),
                        width: mw,
                    },
                    MirInstKind::Lea {
                        dst: ld,
                        base,
                        index,
                        disp,
                        width: lw,
                    },
                ) = (&insts[i].kind, &insts[i + 1].kind)
                {
                    if dst == ld && mw == lw {
                        fold = Some((*dst, *s, *base, *index, *disp, *lw));
                    }
                }
            }
            if let Some((dst, s, base, index, disp, width)) = fold {
                let new_base = if base == dst { s } else { base };
                let new_index = index.map(|(r, sc)| if r == dst { (s, sc) } else { (r, sc) });
                insts[i].kind = MirInstKind::Nop;
                insts[i + 1].kind = MirInstKind::Lea {
                    dst,
                    base: new_base,
                    index: new_index,
                    disp,
                    width,
                };
                insts[i + 1].remat = None;
                i += 2;
            } else {
                i += 1;
            }
        }
        insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
        bb.insts = insts;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum MemSlotKey {
    Frame { slot: u32, off: i64 },
    Ptr { base: Reg, disp: i64 },
}

#[derive(Clone, Copy)]
struct CachedMem {
    key: MemSlotKey,
    width: u8,
    src: Reg,
}

/// Collect the single-definition FrameAddr-derived address registers and the
/// stack slots whose addresses never escape.  Only those slots are eligible
/// for local store-to-load forwarding and dead-store removal.
fn collect_frame_addr_info(
    mir: &MirFunction,
    preserve_debug: bool,
) -> (HashMap<Reg, (u32, i64)>, HashSet<u32>) {
    let mut def_count: HashMap<Reg, usize> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_, defs) = super::regalloc::inst_uses_defs_raw(inst);
            for d in defs.iter() {
                if matches!(d, Reg::Virt(_)) {
                    *def_count.entry(*d).or_insert(0) += 1;
                }
            }
        }
    }
    let mut debug_slots: HashSet<u32> = HashSet::default();
    if preserve_debug {
        for &(_, _, slot) in &mir.debug_slots {
            debug_slots.insert(slot);
        }
    }
    let mut slots_all: HashSet<u32> = HashSet::default();
    let mut unsafe_slots: HashSet<u32> = HashSet::default();
    let mut addr_of: HashMap<Reg, (u32, i64)> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::FrameAddr {
                dst: Reg::Virt(_),
                slot,
                addend,
            } = &inst.kind
            {
                slots_all.insert(*slot);
                let slot_ok = mir
                    .stack_slots
                    .get(*slot as usize)
                    .is_some_and(|s| s.kind == StackObjectKind::Local)
                    && !debug_slots.contains(slot)
                    && def_count
                        .get(&Reg::Virt(match &inst.kind {
                            MirInstKind::FrameAddr {
                                dst: Reg::Virt(v), ..
                            } => *v,
                            _ => unreachable!(),
                        }))
                        .copied()
                        .unwrap_or(0)
                        == 1;
                if !slot_ok {
                    unsafe_slots.insert(*slot);
                    continue;
                }
                let dst = match &inst.kind {
                    MirInstKind::FrameAddr { dst, .. } => *dst,
                    _ => unreachable!(),
                };
                addr_of.insert(dst, (*slot, *addend));
            }
        }
    }
    loop {
        let mut changed = false;
        for bb in &mir.blocks {
            for inst in &bb.insts {
                match &inst.kind {
                    MirInstKind::Mov {
                        dst: Reg::Virt(d),
                        src: Value::Reg(Reg::Virt(s)),
                        width: 8,
                    } if !addr_of.contains_key(&Reg::Virt(*d))
                        && def_count.get(&Reg::Virt(*d)).copied() == Some(1) =>
                    {
                        if let Some(&(slot, off)) = addr_of.get(&Reg::Virt(*s)) {
                            addr_of.insert(Reg::Virt(*d), (slot, off));
                            changed = true;
                        }
                    },
                    MirInstKind::Lea {
                        dst: Reg::Virt(d),
                        base: Reg::Virt(b),
                        index: None,
                        disp,
                        width: 8,
                    } if !addr_of.contains_key(&Reg::Virt(*d))
                        && def_count.get(&Reg::Virt(*d)).copied() == Some(1) =>
                    {
                        if let Some(&(slot, off)) = addr_of.get(&Reg::Virt(*b)) {
                            addr_of.insert(Reg::Virt(*d), (slot, off + *disp));
                            changed = true;
                        }
                    },
                    _ => {},
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Check every use of an address register: it must be a direct base of a
    // non-volatile Load/Store (no index, not the stored value) or an address
    // propagation instruction that kept the derived register in `addr_of`.
    // Instructions that reference a slot id directly (atomics, inline asm,
    // spills) bypass FrameAddr completely and therefore disable the slot.
    for bb in &mir.blocks {
        for inst in &bb.insts {
            match &inst.kind {
                MirInstKind::AtomicRmw {
                    addr_slot,
                    rhs_slot,
                    ..
                } => {
                    unsafe_slots.insert(*addr_slot);
                    unsafe_slots.insert(*rhs_slot);
                },
                MirInstKind::AtomicCas {
                    addr_slot,
                    expected_slot,
                    desired_slot,
                    ..
                } => {
                    unsafe_slots.insert(*addr_slot);
                    unsafe_slots.insert(*expected_slot);
                    unsafe_slots.insert(*desired_slot);
                },
                MirInstKind::InlineAsm(ia) => {
                    for op in ia.outputs.iter().chain(ia.inputs.iter()) {
                        unsafe_slots.insert(op.slot);
                        if let Some(s) = op.init_slot {
                            unsafe_slots.insert(s);
                        }
                        if let Some(s) = op.init_addr_slot {
                            unsafe_slots.insert(s);
                        }
                    }
                },
                MirInstKind::SpillLoad { slot, .. } | MirInstKind::SpillStore { slot, .. } => {
                    unsafe_slots.insert(*slot);
                },
                _ => {},
            }
            let (uses, _) = super::regalloc::inst_uses_defs_raw(inst);
            for u in uses.iter() {
                let Some(&(slot, _)) = addr_of.get(u) else {
                    continue;
                };
                let legal = match &inst.kind {
                    MirInstKind::Load {
                        base,
                        index,
                        volatile: false,
                        ..
                    } => *base == *u && index.is_none(),
                    MirInstKind::Store {
                        base,
                        index,
                        src,
                        volatile: false,
                        ..
                    } => {
                        *base == *u && index.is_none() && !matches!(src, Value::Reg(r) if *r == *u)
                    },
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(s),
                        width: 8,
                    } => *s == *u && addr_of.contains_key(dst),
                    MirInstKind::Lea {
                        dst,
                        base,
                        index: None,
                        width: 8,
                        ..
                    } => *base == *u && addr_of.contains_key(dst),
                    _ => false,
                };
                if !legal {
                    unsafe_slots.insert(slot);
                }
            }
        }
        super::regalloc::visit_term_uses(&bb.term, |u| {
            if let Some(&(slot, _)) = addr_of.get(&u) {
                unsafe_slots.insert(slot);
            }
        });
    }
    for slot in &unsafe_slots {
        slots_all.remove(slot);
    }
    (addr_of, slots_all)
}

fn canonical_mem_key(
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    addr_of: &HashMap<Reg, (u32, i64)>,
    safe_slots: &HashSet<u32>,
) -> Option<MemSlotKey> {
    if index.is_some() {
        return None;
    }
    if let Some(&(slot, addend)) = addr_of.get(&base) {
        if safe_slots.contains(&slot) {
            return Some(MemSlotKey::Frame {
                slot,
                off: addend + disp,
            });
        }
        return None;
    }
    match base {
        Reg::Virt(_) => Some(MemSlotKey::Ptr { base, disp }),
        _ => None,
    }
}

fn forward_memory_loads(mir: &mut MirFunction, preserve_debug: bool) -> bool {
    let (addr_of, safe_slots) = collect_frame_addr_info(mir, preserve_debug);
    let vreg_meta: Vec<(RegClass, u8)> = mir.vregs.iter().map(|v| (v.class, v.width)).collect();
    let mut changed = false;
    for bb in &mut mir.blocks {
        let mut cache: HashMap<MemSlotKey, CachedMem> = HashMap::default();
        for idx in 0..bb.insts.len() {
            // 1) Store-to-load forwarding for an exact matching memory key.
            let mut replacement: Option<(Reg, Reg, u8)> = None;
            if let MirInstKind::Load {
                dst,
                base,
                index,
                disp,
                width,
                volatile: false,
                ..
            } = &bb.insts[idx].kind
            {
                if let Some(key) = canonical_mem_key(*base, *index, *disp, &addr_of, &safe_slots) {
                    if let Some(entry) = cache.get(&key).copied() {
                        if entry.width == *width {
                            let dm = match dst {
                                Reg::Virt(v) => vreg_meta.get(*v as usize).copied(),
                                _ => None,
                            };
                            let sm = match entry.src {
                                Reg::Virt(v) => vreg_meta.get(v as usize).copied(),
                                _ => None,
                            };
                            if let (Some((dc, dw)), Some((sc, sw))) = (dm, sm) {
                                let ok = dc == sc
                                    && match *width {
                                        16 => dc == RegClass::Xmm && dw >= 16 && sw >= 16,
                                        8 => dw >= 8 && sw >= 8,
                                        _ => false,
                                    };
                                if ok {
                                    replacement = Some((*dst, entry.src, *width));
                                }
                            }
                        }
                    }
                }
            }
            if let Some((dst, src, width)) = replacement {
                if dst == src {
                    bb.insts[idx].kind = MirInstKind::Nop;
                } else {
                    bb.insts[idx].kind = MirInstKind::Mov {
                        dst,
                        src: Value::Reg(src),
                        width,
                    };
                    bb.insts[idx].remat = None;
                    bb.insts[idx].phi_copy = false;
                    bb.insts[idx].branch_only = false;
                }
                changed = true;
            }
            // 2) Maintain the block-local store cache.
            if matches!(bb.insts[idx].kind, MirInstKind::Store { .. }) {
                let (volatile, key, src_virt, width, base, index) = match &bb.insts[idx].kind {
                    MirInstKind::Store {
                        base,
                        index,
                        disp,
                        src,
                        width,
                        volatile,
                    } => (
                        *volatile,
                        canonical_mem_key(*base, *index, *disp, &addr_of, &safe_slots),
                        match src {
                            Value::Reg(Reg::Virt(v)) => Some(Reg::Virt(*v)),
                            _ => None,
                        },
                        *width,
                        *base,
                        *index,
                    ),
                    _ => (false, None, None, 0, Reg::Virt(0), None),
                };
                if volatile {
                    cache.clear();
                } else if let Some(key) = key {
                    match key {
                        MemSlotKey::Frame { slot, .. } => {
                            cache.retain(|k, _| {
                                !matches!(k, MemSlotKey::Frame { slot: s, .. } if *s == slot)
                            });
                            if matches!(width, 8 | 16) {
                                if let Some(src) = src_virt {
                                    cache.insert(key, CachedMem { key, width, src });
                                }
                            }
                        },
                        MemSlotKey::Ptr { .. } => {
                            cache.retain(|k, _| matches!(k, MemSlotKey::Frame { .. }));
                            if matches!(width, 8 | 16) {
                                if let Some(src) = src_virt {
                                    cache.insert(key, CachedMem { key, width, src });
                                }
                            }
                        },
                    }
                } else if index.is_some() || addr_of.contains_key(&base) {
                    cache.clear();
                } else {
                    cache.retain(|k, _| matches!(k, MemSlotKey::Frame { .. }));
                }
                continue;
            }
            // 3) Calls, atomics, asm, fused memory RMW and barriers invalidate
            // all cached memory facts.  (Frame slots are non-escaping, but
            // clearing everything keeps this pass trivially conservative.)
            let fe = bb.insts[idx].kind.flag_effect();
            if fe.writes_memory || fe.memory_barrier {
                cache.clear();
            }
            let (_, defs) = super::regalloc::inst_uses_defs_raw(&bb.insts[idx]);
            if !defs.is_empty() {
                for d in defs.iter() {
                    if d.virt().is_none() {
                        continue;
                    }
                    let d = *d;
                    cache.retain(|k, e| {
                        if e.src == d {
                            return false;
                        }
                        if let MemSlotKey::Ptr { base, .. } = k {
                            if *base == d {
                                return false;
                            }
                        }
                        true
                    });
                }
            }
        }
    }
    changed
}

fn remove_dead_frame_slot_stores(mir: &mut MirFunction, preserve_debug: bool) -> bool {
    let (addr_of, safe_slots) = collect_frame_addr_info(mir, preserve_debug);
    if safe_slots.is_empty() {
        return false;
    }
    let mut loads: HashMap<u32, usize> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Load {
                base, index: None, ..
            } = &inst.kind
            {
                if let Some(&(slot, _)) = addr_of.get(base) {
                    if safe_slots.contains(&slot) {
                        *loads.entry(slot).or_insert(0) += 1;
                    }
                }
            }
        }
    }
    let dead: HashSet<u32> = safe_slots
        .iter()
        .copied()
        .filter(|s| loads.get(s).copied().unwrap_or(0) == 0)
        .collect();
    if dead.is_empty() {
        return false;
    }
    let mut changed = false;
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Store {
                base,
                index: None,
                volatile: false,
                ..
            } = &inst.kind
            {
                if let Some(&(slot, _)) = addr_of.get(base) {
                    if dead.contains(&slot) {
                        inst.kind = MirInstKind::Nop;
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

fn optimize_frame_memory(mir: &mut MirFunction, preserve_debug: bool) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_MEM_FWD").as_deref() != Ok("0")) {
        return false;
    }
    let a = forward_memory_loads(mir, preserve_debug);
    let b = remove_dead_frame_slot_stores(mir, preserve_debug);
    a || b
}

fn cleanup_machine(mir: &mut MirFunction) {
    fold_narrow_mask_copies(mir);
    fold_mov_lea_pairs(mir);
    let vreg_meta: Vec<(u8, RegClass)> = mir.vregs.iter().map(|v| (v.width, v.class)).collect();
    // 1. Legalise identical-type Convert to plain Mov, fold identity LEAs to
    // Movs (so coalescing/copy propagation can remove them), and remove
    // self-moves.
    for bb in &mut mir.blocks {
        let mut insts = std::mem::take(&mut bb.insts);
        for inst in &mut insts {
            if let MirInstKind::Convert { dst, src, from, to } = &inst.kind {
                if from == to {
                    inst.kind = MirInstKind::Mov {
                        dst: *dst,
                        src: src.clone(),
                        width: to.width.max(4),
                    };
                    inst.remat = None;
                }
            }
            if let MirInstKind::Lea {
                dst,
                base,
                index: None,
                disp: 0,
                width,
            } = &inst.kind
            {
                let base_meta = match base {
                    Reg::Virt(v) => vreg_meta.get(*v as usize).copied(),
                    Reg::Phys(p) => Some((8, p.class)),
                };
                if base_meta.is_some_and(|(bw, bc)| bc == RegClass::Gp && bw == *width) {
                    inst.kind = MirInstKind::Mov {
                        dst: *dst,
                        src: Value::Reg(*base),
                        width: *width,
                    };
                    inst.remat = None;
                }
            }
        }
        insts.retain(|inst| {
            !matches!(
                inst.kind,
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(s),
                    width,
                } if dst == s && width != 4
            ) && !matches!(inst.kind, MirInstKind::Nop)
        });
        bb.insts = insts;
    }
    // 2. Adjacent single-use copy propagation.
    let (uses, defs) = reg_use_def_counts(mir);
    let mut propagated = false;
    for bb in &mut mir.blocks {
        let mut insts = std::mem::take(&mut bb.insts);
        let mut i = 0usize;
        while i < insts.len() {
            if let MirInstKind::Mov {
                dst: Reg::Virt(d),
                src: Value::Reg(Reg::Virt(s)),
                width,
            } = insts[i].kind
            {
                if d != s
                    && i + 1 < insts.len()
                    && uses.get(&Reg::Virt(d)).copied().unwrap_or(0) == 1
                    && defs.get(&Reg::Virt(d)).copied().unwrap_or(0) == 1
                    && insts[i + 1].call_group.is_none()
                    && insts[i].call_group.is_none()
                    && !matches!(
                        insts[i + 1].kind,
                        MirInstKind::CallRaw { .. }
                            | MirInstKind::Call { .. }
                            | MirInstKind::Store { .. }
                    )
                {
                    let (nu, _nd) = super::regalloc::inst_uses_defs_raw(&insts[i + 1]);
                    let next_uses = nu.contains(&Reg::Virt(d));
                    let w = vreg_meta.get(d as usize).map(|x| x.0).unwrap_or(8);
                    let same_class = vreg_meta.get(d as usize).map(|x| x.1)
                        == vreg_meta.get(s as usize).map(|x| x.1);
                    if next_uses && same_class && w == width {
                        let mut candidate = insts[i + 1].clone();
                        super::ir::map_use_regs_in_kind(&mut candidate.kind, width, &mut |r| {
                            if *r == Reg::Virt(d) {
                                *r = Reg::Virt(s);
                            }
                        });
                        let (cu, cd) = super::regalloc::inst_uses_defs_raw(&candidate);
                        // Only drop the copy if every use of d was narrow enough
                        // to read s directly and the consumer does not clobber s.
                        if !cu.contains(&Reg::Virt(d)) && !cd.contains(&Reg::Virt(s)) {
                            insts[i + 1].kind = candidate.kind;
                            insts.remove(i);
                            propagated = true;
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
        bb.insts = insts;
    }
    // 3. Dead pure-definition elimination.  Recompute use counts only when
    // copy propagation actually removed a copy; otherwise the first table is
    // still exact and we save a full-function scan.
    let recomputed;
    let uses2 = if propagated {
        recomputed = reg_use_def_counts(mir).0;
        &recomputed
    } else {
        &uses
    };
    for bb in &mut mir.blocks {
        let mut insts = std::mem::take(&mut bb.insts);
        insts.retain(|inst| {
            if matches!(inst.kind, MirInstKind::Nop) {
                return false;
            }
            if inst.call_group.is_some() {
                return true;
            }
            let dead_nonvolatile_load = matches!(
                &inst.kind,
                MirInstKind::Load {
                    volatile: false,
                    ..
                }
            );
            if !inst.kind.flag_effect().pure && !dead_nonvolatile_load {
                return true;
            }
            let (_u, ds) = super::regalloc::inst_uses_defs_raw(inst);
            if ds.is_empty() {
                return true;
            }
            !ds.iter()
                .all(|d| d.virt().is_some() && uses2.get(d).copied().unwrap_or(0) == 0)
        });
        bb.insts = insts;
    }
}

/// Fuse non-volatile load/ALU/store chains into x86 memory-destination ALU
/// operations (`alu [mem], r/imm`).
///
/// Two shapes are handled:
///   * `Load tmp,[addr]; [Mov acc,tmp;] Alu acc,src...; Store [addr],acc`
///     -> one `MemAlu` per ALU step.  The temporary and accumulator must be
///     private to the chain (exact use/def counts) so the load disappears.
///   * `AluMem acc,[addr]; Store [addr],acc` with a commutative op and a dead
///     accumulator -> `MemAlu [addr], acc` (the argument register keeps its
///     old value).
fn fuse_mem_rmw(mir: &mut MirFunction) {
    let (uses, defs) = reg_use_def_counts(mir);
    for bb in &mut mir.blocks {
        let old = std::mem::take(&mut bb.insts);
        let mut out: Vec<MirInst> = Vec::with_capacity(old.len());
        let mut i = 0usize;
        while i < old.len() {
            let mut fused = false;
            // Shape 1: load -> optional move -> ALU chain -> store.
            if let MirInstKind::Load {
                dst,
                base: lbase,
                index: lidx,
                disp: ldisp,
                width: lw,
                signed: _,
                volatile: false,
            } = old[i].kind
            {
                if matches!(lw, 4 | 8)
                    && old[i].call_group.is_none()
                    && !old[i].branch_only
                    && dst.virt().is_some()
                {
                    let tmp = dst;
                    let mut j = i + 1;
                    let (acc, has_mov) = if j < old.len() {
                        match &old[j].kind {
                            MirInstKind::Mov {
                                dst: a,
                                src: Value::Reg(s),
                                width,
                            } if *s == tmp
                                && *width == lw
                                && a.virt().is_some()
                                && *a != tmp
                                && old[j].call_group.is_none()
                                && !old[j].branch_only =>
                            {
                                let a = *a;
                                j += 1;
                                (a, true)
                            },
                            _ => (tmp, false),
                        }
                    } else {
                        (tmp, false)
                    };
                    let mut chain: Vec<(AluOp, Value)> = Vec::new();
                    while j < old.len() {
                        match &old[j].kind {
                            MirInstKind::Alu {
                                op,
                                dst: d,
                                src,
                                width,
                            } if *d == acc
                                && *width == lw
                                && old[j].call_group.is_none()
                                && !old[j].branch_only
                                && !matches!(src, Value::Reg(r) if *r == acc || *r == tmp) =>
                            {
                                chain.push((*op, src.clone()));
                                j += 1;
                            },
                            _ => break,
                        }
                    }
                    if !chain.is_empty() && j < old.len() {
                        if let MirInstKind::Store {
                            base: sbase,
                            index: sidx,
                            disp: sdisp,
                            src: Value::Reg(s),
                            width: sw,
                            volatile: false,
                        } = &old[j].kind
                        {
                            let mem_ok =
                                *sbase == lbase && *sidx == lidx && *sdisp == ldisp && *sw == lw;
                            let addr_ok = !(lbase == tmp)
                                && !(lbase == acc)
                                && !lidx.is_some_and(|(r, _)| r == tmp || r == acc);
                            let tmp_counts_ok = if has_mov {
                                uses.get(&tmp).copied().unwrap_or(0) == 1
                                    && defs.get(&tmp).copied().unwrap_or(0) == 1
                            } else {
                                true
                            };
                            let counts_ok = tmp_counts_ok
                                && uses.get(&acc).copied().unwrap_or(0) == chain.len() + 1
                                && defs.get(&acc).copied().unwrap_or(0) == chain.len() + 1;
                            if mem_ok
                                && addr_ok
                                && *s == acc
                                && counts_ok
                                && old[j].call_group.is_none()
                                && !old[j].branch_only
                            {
                                let mem = MemOperand::new(lbase, lidx, ldisp, lw, false);
                                for (op, src) in chain {
                                    out.push(MirInst::new(
                                        MirInstKind::MemAlu { op, mem, src },
                                        old[j].span.clone(),
                                    ));
                                }
                                i = j + 1;
                                fused = true;
                            }
                        }
                    }
                }
            }
            if !fused && i + 2 < old.len() {
                // Shape 1b: `Load tmp,[addr]; Lea dst,[tmp+disp/idx]; Store [addr],dst`
                if let (
                    MirInstKind::Load {
                        dst: tmp,
                        base: lbase,
                        index: lidx,
                        disp: ldisp,
                        width: lw,
                        signed: _,
                        volatile: false,
                    },
                    MirInstKind::Lea {
                        dst,
                        base: lbbase,
                        index: lidx2,
                        disp: ldisp2,
                        width: lw2,
                    },
                    MirInstKind::Store {
                        base: sbase,
                        index: sidx,
                        disp: sdisp,
                        src: Value::Reg(s),
                        width: sw,
                        volatile: false,
                    },
                ) = (&old[i].kind, &old[i + 1].kind, &old[i + 2].kind)
                {
                    let add_src = if lidx2.is_none() {
                        Some(Value::Imm(*ldisp2))
                    } else if *ldisp2 == 0 {
                        lidx2
                            .filter(|(r, scale)| *scale == 1 && *r != *tmp && *r != *dst)
                            .map(|(r, _)| Value::Reg(r))
                    } else {
                        None
                    };
                    if matches!(lw, 4 | 8)
                        && *lw2 == *lw
                        && *sbase == *lbase
                        && *sidx == *lidx
                        && *sdisp == *ldisp
                        && *sw == *lw
                        && *lbbase == *tmp
                        && *s == *dst
                        && tmp.virt().is_some()
                        && dst.virt().is_some()
                        && *dst != *tmp
                        && !lidx.is_some_and(|(r, _)| r == *tmp || r == *dst)
                        && *lbase != *tmp
                        && *lbase != *dst
                        && !old[i].call_group.is_some()
                        && !old[i].branch_only
                        && !old[i + 1].call_group.is_some()
                        && !old[i + 1].branch_only
                        && !old[i + 2].call_group.is_some()
                        && !old[i + 2].branch_only
                        && uses.get(tmp).copied().unwrap_or(0) == 1
                        && defs.get(tmp).copied().unwrap_or(0) == 1
                        && uses.get(dst).copied().unwrap_or(0) == 1
                        && defs.get(dst).copied().unwrap_or(0) == 1
                    {
                        if let Some(src) = add_src {
                            out.push(MirInst::new(
                                MirInstKind::MemAlu {
                                    op: AluOp::Add,
                                    mem: MemOperand::new(*lbase, *lidx, *ldisp, *lw, false),
                                    src,
                                },
                                old[i + 2].span.clone(),
                            ));
                            i += 3;
                            fused = true;
                        }
                    }
                }
            }
            if !fused {
                // Shape 2: `AluMem acc,[addr]; Store [addr],acc` for a
                // commutative op.  The accumulator must not be observed after
                // the store; deleting AluMem leaves its incoming value intact
                // for the source operand of MemAlu.
                if i + 1 < old.len() {
                    if let (
                        MirInstKind::AluMem { op, dst: d, mem },
                        MirInstKind::Store {
                            base: sbase,
                            index: sidx,
                            disp: sdisp,
                            src: Value::Reg(s),
                            width: sw,
                            volatile: false,
                        },
                    ) = (&old[i].kind, &old[i + 1].kind)
                    {
                        if matches!(op, AluOp::Add | AluOp::And | AluOp::Or | AluOp::Xor)
                            && d.virt().is_some()
                            && matches!(d, Reg::Virt(_))
                            && *s == *d
                            && *sbase == mem.base
                            && *sidx == mem.index
                            && *sdisp == mem.disp
                            && *sw == mem.width
                            && matches!(mem.width, 4 | 8)
                            && !old[i].branch_only
                            && !old[i + 1].branch_only
                            && old[i].call_group.is_none()
                            && old[i + 1].call_group.is_none()
                            && !mem.regs().contains(d)
                            && uses.get(d).copied().unwrap_or(0) == 2
                        {
                            let mem = *mem;
                            out.push(MirInst::new(
                                MirInstKind::MemAlu {
                                    op: *op,
                                    mem,
                                    src: Value::Reg(*d),
                                },
                                old[i + 1].span.clone(),
                            ));
                            i += 2;
                            fused = true;
                        }
                    }
                }
            }
            if !fused {
                out.push(old[i].clone());
                i += 1;
            }
        }
        bb.insts = out;
    }
}

/// Fold a single-use `Lea` into the addressing mode of its consuming memory
/// operation (`Load`, `Store`, `Lea`, or a fused memory-form ALU/compare).
fn fold_mem_use_lea(
    inst: &mut MirInst,
    prev: Reg,
    base: Reg,
    index: Option<(Reg, u8)>,
    off: i64,
) -> bool {
    fn fits(d: i64) -> bool {
        d >= i32::MIN as i64 && d <= i32::MAX as i64
    }
    fn fold(
        b: &mut Reg,
        idx: &mut Option<(Reg, u8)>,
        disp: &mut i64,
        prev: Reg,
        base: Reg,
        index: Option<(Reg, u8)>,
        off: i64,
    ) -> bool {
        if *b == prev && !idx.is_some_and(|(r, _)| r == prev) && fits(*disp + off) {
            if index.is_some() {
                if idx.is_some() {
                    return false;
                }
                *idx = index;
            }
            *b = base;
            *disp += off;
            return true;
        }
        // A single-use address `lea t, [base + off]` consumed as a scaled
        // index (`[x + t*scale]`) can be rewritten to `[x + base*scale +
        // off*scale]` when scale is a legal SIB scale and the scaled offset
        // still fits the displacement.  This folds `a[i + 1]` and similar
        // index arithmetic into the memory operand without a separate LEA.
        if index.is_none() && base != prev {
            if let Some((ir, scale)) = *idx {
                if ir == prev && matches!(scale, 1 | 2 | 4 | 8) {
                    if let Some(delta) = off.checked_mul(scale as i64) {
                        if fits(*disp + delta) {
                            *idx = Some((base, scale));
                            *disp += delta;
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
    let ok_index = match index {
        None => true,
        Some((r, scale)) => matches!(scale, 1 | 2 | 4 | 8) && r != prev,
    };
    if !ok_index {
        return false;
    }
    match &mut inst.kind {
        MirInstKind::Load {
            base: b,
            index: idx,
            disp,
            ..
        }
        | MirInstKind::Store {
            base: b,
            index: idx,
            disp,
            ..
        }
        | MirInstKind::Lea {
            base: b,
            index: idx,
            disp,
            ..
        } => fold(b, idx, disp, prev, base, index, off),
        MirInstKind::AluMem { mem, .. }
        | MirInstKind::MemAlu { mem, .. }
        | MirInstKind::CmpSetMem { mem, .. }
        | MirInstKind::CmovMem { mem, .. } => {
            fold(&mut mem.base, &mut mem.index, &mut mem.disp, prev, base, index, off)
        },
        _ => false,
    }
}

/// Pre-RA address folding: remove single-use `Lea` temporaries by splicing
/// their base/index/displacement into the consumer's memory operand.  This
/// works on virtual registers before allocation, so address intermediates do
/// not consume registers or split memory-fusion opportunities.  FrameAddrs
/// are resolved and folded post-RA once the frame base is known.
fn fuse_address_ops(mir: &mut MirFunction) {
    let (uses, defs) = reg_use_def_counts(mir);
    for bb in &mut mir.blocks {
        let mut old = std::mem::take(&mut bb.insts);
        let len = old.len();
        for i in 0..len {
            let (dst, base, index, disp) = match old[i].kind {
                MirInstKind::Lea {
                    dst,
                    base,
                    index,
                    disp,
                    width: 8,
                } if base != dst && !index.is_some_and(|(r, _)| r == dst) => {
                    (dst, base, index, disp)
                },
                _ => continue,
            };
            if old[i].call_group.is_some() || old[i].branch_only {
                continue;
            }
            if defs.get(&dst).copied().unwrap_or(0) != 1
                || uses.get(&dst).copied().unwrap_or(0) == 0
            {
                continue;
            }
            let total_uses = uses[&dst];
            let mut use_positions: Vec<usize> = Vec::new();
            let mut local_uses = 0usize;
            for j in 0..len {
                if j == i || matches!(old[j].kind, MirInstKind::Nop) {
                    continue;
                }
                let (u, _) = super::regalloc::inst_uses_defs_raw(&old[j]);
                let c = u.iter().filter(|&&r| r == dst).count();
                if c > 0 {
                    if j < i || c > 1 {
                        local_uses = usize::MAX;
                        break;
                    }
                    local_uses += c;
                    use_positions.push(j);
                }
            }
            // All uses must be in this block, after the Lea, and each use
            // instruction must fold exactly one occurrence.
            if local_uses != total_uses || use_positions.is_empty() {
                continue;
            }
            let inputs = [Some(base), index.map(|(r, _)| r)];
            let mut ok = true;
            let mut prev = i + 1;
            for &j in &use_positions {
                if old[j].call_group.is_some() || old[j].branch_only {
                    ok = false;
                    break;
                }
                for k in prev..j {
                    if matches!(old[k].kind, MirInstKind::Nop) {
                        continue;
                    }
                    let (_u, d) = super::regalloc::inst_uses_defs_raw(&old[k]);
                    if inputs.iter().flatten().any(|r| d.contains(r)) {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
                let mut candidate = old[j].clone();
                if !fold_mem_use_lea(&mut candidate, dst, base, index, disp) {
                    ok = false;
                    break;
                }
                old[j] = candidate;
                prev = j + 1;
            }
            if ok {
                old[i].kind = MirInstKind::Nop;
                old[i].remat = None;
                for j in use_positions {
                    old[j].remat = None;
                }
            }
        }
        old.retain(|inst| !matches!(inst.kind, MirInstKind::Nop));
        bb.insts = old;
    }
}

/// Fuse simple LEA chains into one address computation:
///   lea t, [base + index*s + d1]; lea out, [t + d2]
///     -> lea out, [base + index*s + d1 + d2]
/// and
///   shl d, 1; lea out, [d + disp] -> lea out, [d + d*1 + disp]
/// (the representable subset of `x*2 + disp`; wider powers need a no-base
/// LEA form that MIR does not currently represent).
fn fuse_lea_chains(mir: &mut MirFunction) {
    // `x << 1` is a 3-operand LEA (`x + x`) on x86; doing it in place also
    // keeps the source register alive for the other arm of an if-converted
    // diamond.  Wider shifts need a no-base LEA form and stay as SHL.
    let vclasses: Vec<RegClass> = mir.vregs.iter().map(|v| v.class).collect();
    let is_gp = |r: Reg| match r {
        Reg::Virt(v) => vclasses.get(v as usize).copied() == Some(RegClass::Gp),
        Reg::Phys(p) => p.class == RegClass::Gp,
    };
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst,
                count: Value::Imm(1),
                width: w,
            } = &inst.kind
            {
                if matches!(w, 4 | 8) && is_gp(*dst) {
                    inst.kind = MirInstKind::Lea {
                        dst: *dst,
                        base: *dst,
                        index: Some((*dst, 1)),
                        disp: 0,
                        width: *w,
                    };
                }
            }
        }
    }
    let (uses, defs) = reg_use_def_counts(mir);
    for bb in &mut mir.blocks {
        let mut i = 0usize;
        while i + 1 < bb.insts.len() {
            if bb.insts[i].call_group.is_some()
                || bb.insts[i + 1].call_group.is_some()
                || bb.insts[i].branch_only
                || bb.insts[i + 1].branch_only
            {
                i += 1;
                continue;
            }
            let first = bb.insts[i].kind.clone();
            let second = bb.insts[i + 1].kind.clone();
            let combined = match (&first, &second) {
                (
                    MirInstKind::Lea {
                        dst: d1,
                        base,
                        index,
                        disp: d1_disp,
                        width: w1,
                    },
                    MirInstKind::Lea {
                        dst: d2,
                        base: b2,
                        index: None,
                        disp: d2_disp,
                        width: w2,
                    },
                ) if b2 == d1
                    && w1 == w2
                    && defs.get(d1).copied().unwrap_or(0) == 1
                    && uses.get(d1).copied().unwrap_or(0) == 1
                    && *base != *d1
                    && !index.is_some_and(|(r, _)| r == *d1)
                    && *base != *d2 =>
                {
                    let disp = *d1_disp + *d2_disp;
                    if (disp as i32 as i64) == disp {
                        Some(MirInstKind::Lea {
                            dst: *d2,
                            base: *base,
                            index: *index,
                            disp,
                            width: *w2,
                        })
                    } else {
                        None
                    }
                },
                (
                    MirInstKind::Shift {
                        op: ShiftOp::Shl,
                        dst,
                        count: Value::Imm(1),
                        width: w1,
                    },
                    MirInstKind::Lea {
                        dst: out,
                        base,
                        index: None,
                        disp,
                        width: w2,
                    },
                ) if base == dst
                    && w1 == w2
                    && *dst != *out
                    && defs.get(dst).copied().unwrap_or(0) == 1
                    && uses.get(dst).copied().unwrap_or(0) == 2 =>
                {
                    Some(MirInstKind::Lea {
                        dst: *out,
                        base: *dst,
                        index: Some((*dst, 1)),
                        disp: *disp,
                        width: *w2,
                    })
                },
                _ => None,
            };
            if let Some(kind) = combined {
                bb.insts[i].kind = MirInstKind::Nop;
                bb.insts[i + 1].kind = kind;
                i += 2;
            } else {
                i += 1;
            }
        }
        bb.insts
            .retain(|inst| !matches!(inst.kind, MirInstKind::Nop));
    }
}

/// Fuse adjacent single-use loads into ALU / compare operations using the
/// shared `MemOperand` addressing description.
fn fuse_memory_ops(mir: &mut MirFunction) {
    let (uses, defs) = reg_use_def_counts(mir);
    let mut gp_regs: HashSet<Reg> = HashSet::default();
    for (i, info) in mir.vregs.iter().enumerate() {
        if info.class == RegClass::Gp {
            gp_regs.insert(Reg::Virt(i as u32));
        }
    }
    for n in 0..16u8 {
        if n != 4 {
            gp_regs.insert(Reg::Phys(PhysReg::gp(n)));
        }
    }
    for bb in &mut mir.blocks {
        let mut out: Vec<MirInst> = Vec::with_capacity(bb.insts.len());
        let mut i = 0usize;
        while i < bb.insts.len() {
            if i + 2 < bb.insts.len()
                && bb.insts[i].call_group.is_none()
                && bb.insts[i + 1].call_group.is_none()
                && bb.insts[i + 2].call_group.is_none()
            {
                let triple = match (&bb.insts[i].kind, &bb.insts[i + 1].kind, &bb.insts[i + 2].kind)
                {
                    (
                        MirInstKind::Load {
                            dst: ldst,
                            base,
                            index,
                            disp,
                            width: lw,
                            signed: lsigned,
                            volatile: false,
                        },
                        MirInstKind::Convert {
                            dst: cdst,
                            src: Value::Reg(Reg::Virt(csrc)),
                            from,
                            to,
                        },
                        MirInstKind::CmpSet {
                            dst,
                            lhs,
                            rhs,
                            width: cw,
                            signed: csigned,
                            is_float: false,
                            cc,
                        },
                    ) if *ldst == Reg::Virt(*csrc)
                        && *lw == from.width
                        && *lsigned == from.signed
                        && !from.is_float
                        && !to.is_float
                        && to.width > from.width
                        && *cw == to.width
                        && matches!(cc, Cc::E | Cc::Ne)
                        && uses.get(ldst).copied().unwrap_or(0) == 1
                        && defs.get(ldst).copied().unwrap_or(0) == 1
                        && uses.get(cdst).copied().unwrap_or(0) == 1
                        && defs.get(cdst).copied().unwrap_or(0) == 1
                        && gp_regs.contains(base)
                        && index.is_none_or(|(r, _)| gp_regs.contains(&r)) =>
                    {
                        let imm = if *lhs == Value::Reg(*cdst) {
                            match rhs {
                                Value::Imm(x) => Some(*x),
                                _ => None,
                            }
                        } else if *rhs == Value::Reg(*cdst) {
                            match lhs {
                                Value::Imm(x) => Some(*x),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let in_range = imm.is_some_and(|x| match *lw {
                            1 if *lsigned => (-128..=127).contains(&x),
                            1 => (0..=255).contains(&x),
                            2 if *lsigned => (-32768..=32767).contains(&x),
                            2 => (0..=65535).contains(&x),
                            4 if *lsigned => x >= i32::MIN as i64 && x <= i32::MAX as i64,
                            4 => (0..=u32::MAX as i64).contains(&x),
                            _ => false,
                        });
                        if in_range {
                            Some(MirInstKind::CmpSetMem {
                                dst: *dst,
                                lhs: Value::Imm(imm.unwrap_or(0)),
                                mem: MemOperand::new(*base, *index, *disp, *lw, *lsigned),
                                width: *lw,
                                signed: *csigned,
                                cc: *cc,
                            })
                        } else {
                            None
                        }
                    },
                    _ => None,
                };
                if let Some(kind) = triple {
                    let mut n = bb.insts[i + 2].clone();
                    n.kind = kind;
                    n.remat = None;
                    out.push(n);
                    i += 3;
                    continue;
                }
            }
            if i + 1 < bb.insts.len()
                && bb.insts[i].call_group.is_none()
                && bb.insts[i + 1].call_group.is_none()
            {
                // Load + two-address LEA add:
                //   tmp = [mem]; dst = tmp + acc  ->  dst = acc; dst += [mem]
                // (when dst == acc the move disappears and this becomes a
                // single memory-source ADD).  Keep the pair as Mov+AluMem so
                // register allocation can coalesce dst with acc.
                if let (
                    MirInstKind::Load {
                        dst: tmp,
                        base,
                        index,
                        disp,
                        width: lw,
                        signed,
                        volatile: false,
                    },
                    MirInstKind::Lea {
                        dst,
                        base: lbase,
                        index: Some((lidxe, scale)),
                        disp: 0,
                        width: lw2,
                    },
                ) = (&bb.insts[i].kind, &bb.insts[i + 1].kind)
                {
                    let acc = if *lbase == *tmp && *scale == 1 {
                        Some(*lidxe)
                    } else if *lidxe == *tmp && *scale == 1 {
                        Some(*lbase)
                    } else {
                        None
                    };
                    if let Some(acc) = acc {
                        if (*lw == 4 || *lw == 8)
                            && *lw2 == *lw
                            && *dst != *tmp
                            && uses.get(tmp).copied().unwrap_or(0) == 1
                            && defs.get(tmp).copied().unwrap_or(0) == 1
                            && gp_regs.contains(base)
                            && index.is_none_or(|(r, _)| gp_regs.contains(&r))
                            && gp_regs.contains(&acc)
                            && !index.is_some_and(|(r, _)| r == acc)
                        {
                            if *dst != acc {
                                out.push(MirInst {
                                    kind: MirInstKind::Mov {
                                        dst: *dst,
                                        src: Value::Reg(acc),
                                        width: *lw,
                                    },
                                    remat: None,
                                    span: bb.insts[i + 1].span.clone(),
                                    call_group: None,
                                    tail_call: false,
                                    branch_only: false,
                                    keep_diamond: false,
                                    phi_copy: false,
                                    flags: Default::default(),
                                });
                            }
                            let mut n = bb.insts[i + 1].clone();
                            n.kind = MirInstKind::AluMem {
                                op: AluOp::Add,
                                dst: *dst,
                                mem: MemOperand::new(*base, *index, *disp, *lw, *signed),
                            };
                            n.remat = None;
                            out.push(n);
                            i += 2;
                            continue;
                        }
                    }
                }
            }
            if i + 1 < bb.insts.len() {
                let can_fuse = match (&bb.insts[i].kind, &bb.insts[i + 1].kind) {
                    (
                        MirInstKind::Load {
                            dst: tmp,
                            base,
                            index,
                            disp,
                            width: lw,
                            signed,
                            volatile: false,
                        },
                        MirInstKind::Alu {
                            op,
                            dst,
                            src: Value::Reg(s),
                            width: aw,
                        },
                    ) => {
                        let ok = *s == *tmp
                            && *dst != *s
                            && *lw == *aw
                            && (*lw == 4 || *lw == 8)
                            && uses.get(tmp).copied().unwrap_or(0) == 1
                            && defs.get(tmp).copied().unwrap_or(0) == 1
                            && bb.insts[i].call_group.is_none()
                            && bb.insts[i + 1].call_group.is_none()
                            && !bb.insts[i + 1].branch_only
                            && gp_regs.contains(base)
                            && index.is_none_or(|(r, _)| gp_regs.contains(&r));
                        if ok {
                            Some(MirInstKind::AluMem {
                                op: *op,
                                dst: *dst,
                                mem: MemOperand::new(*base, *index, *disp, *lw, *signed),
                            })
                        } else {
                            None
                        }
                    },
                    (
                        MirInstKind::Load {
                            dst: tmp,
                            base,
                            index,
                            disp,
                            width: lw,
                            signed,
                            volatile: false,
                        },
                        MirInstKind::CmpSet {
                            dst,
                            lhs,
                            rhs,
                            width: cw,
                            signed: csigned,
                            is_float: false,
                            cc,
                        },
                    ) => {
                        // A load of `lw` bytes with `signed=false` provably holds
                        // a value in `[0, 2^lw - 1]`; a signed load holds the
                        // signed range.  A compare at width `lw` against an
                        // immediate inside that range is the exact ordering of
                        // the two mathematical values (a same-width CPU compare
                        // is exact for values representable at that width),
                        // which is what the original wider compare produced.
                        // The loaded value never has to be materialised: this is
                        // the byte-dispatch shape `if (p[0] >= 0x80)`, where C
                        // integer promotion made the MIR compare 64-bit signed
                        // although the value is an unsigned byte.
                        let same_width = *lw == *cw && matches!(*lw, 1 | 2 | 4 | 8);
                        let fuse_signed_opt = narrow_compare_form(*lw, *signed, *cw, *csigned);
                        let narrow_ok = fuse_signed_opt.is_some();
                        let fuse_signed = fuse_signed_opt.unwrap_or(*csigned);
                        let fuse_width = if narrow_ok { *lw } else { *cw };
                        let ok = (same_width || narrow_ok)
                            && cc_is_ordering(*cc)
                            && uses.get(tmp).copied().unwrap_or(0) == 1
                            && defs.get(tmp).copied().unwrap_or(0) == 1
                            && bb.insts[i].call_group.is_none()
                            && bb.insts[i + 1].call_group.is_none()
                            && gp_regs.contains(base)
                            && index.is_none_or(|(r, _)| gp_regs.contains(&r));
                        let imm_fits = |v: &Value| -> bool {
                            match v {
                                Value::Imm(x) => {
                                    if narrow_ok {
                                        imm_in_narrow_range(*x, *lw, *signed)
                                    } else if *cw < 8 {
                                        true
                                    } else {
                                        *x >= i32::MIN as i64 && *x <= i32::MAX as i64
                                    }
                                },
                                _ => false,
                            }
                        };
                        // A register operand is only safe when both sides
                        // already had the same width: nothing proves the other
                        // register's value fits the loaded width.
                        if !ok {
                            None
                        } else if *lhs == Value::Reg(*tmp) {
                            let mem = MemOperand::new(*base, *index, *disp, *lw, *signed);
                            if let Value::Reg(r) = rhs {
                                if narrow_ok {
                                    None
                                } else {
                                    swap_cc(*cc).map(|sc| MirInstKind::CmpSetMem {
                                        dst: *dst,
                                        lhs: Value::Reg(*r),
                                        mem,
                                        width: fuse_width,
                                        signed: fuse_signed,
                                        cc: sc,
                                    })
                                }
                            } else if imm_fits(rhs) {
                                Some(MirInstKind::CmpSetMem {
                                    dst: *dst,
                                    lhs: rhs.clone(),
                                    mem,
                                    width: fuse_width,
                                    signed: fuse_signed,
                                    cc: *cc,
                                })
                            } else {
                                None
                            }
                        } else if *rhs == Value::Reg(*tmp) {
                            let mem = MemOperand::new(*base, *index, *disp, *lw, *signed);
                            if let Value::Reg(r) = lhs {
                                if narrow_ok {
                                    None
                                } else {
                                    Some(MirInstKind::CmpSetMem {
                                        dst: *dst,
                                        lhs: Value::Reg(*r),
                                        mem,
                                        width: fuse_width,
                                        signed: fuse_signed,
                                        cc: *cc,
                                    })
                                }
                            } else if imm_fits(lhs) {
                                swap_cc(*cc).map(|sc| MirInstKind::CmpSetMem {
                                    dst: *dst,
                                    lhs: lhs.clone(),
                                    mem,
                                    width: fuse_width,
                                    signed: fuse_signed,
                                    cc: sc,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    },
                    (
                        MirInstKind::Load {
                            dst: tmp,
                            base,
                            index,
                            disp,
                            width: lw,
                            signed,
                            volatile: false,
                        },
                        MirInstKind::Cmov {
                            dst,
                            cond,
                            cond_width,
                            then_,
                            else_,
                            width: mw,
                        },
                    ) => {
                        let ok = *then_ == Value::Reg(*tmp)
                            && *lw == *mw
                            && (*lw == 4 || *lw == 8)
                            && uses.get(tmp).copied().unwrap_or(0) == 1
                            && defs.get(tmp).copied().unwrap_or(0) == 1
                            && bb.insts[i].call_group.is_none()
                            && bb.insts[i + 1].call_group.is_none()
                            && gp_regs.contains(base)
                            && index.is_none_or(|(r, _)| gp_regs.contains(&r))
                            && *base != *dst
                            && !index.is_some_and(|(r, _)| r == *dst);
                        if ok {
                            Some(MirInstKind::CmovMem {
                                dst: *dst,
                                cond: cond.clone(),
                                cond_width: *cond_width,
                                mem: MemOperand::new(*base, *index, *disp, *lw, *signed),
                                else_: else_.clone(),
                                width: *mw,
                            })
                        } else {
                            None
                        }
                    },
                    _ => None,
                };
                if let Some(kind) = can_fuse {
                    let mut n = bb.insts[i + 1].clone();
                    n.kind = kind;
                    n.remat = None;
                    out.push(n);
                    i += 2;
                    continue;
                }
            }
            out.push(bb.insts[i].clone());
            i += 1;
        }
        bb.insts = out;
    }
}

/// Fold a single-use `Load` into its consumer even when a few pure
/// instructions (copies, address arithmetic, other loads) sit between them.
/// The adjacent-only matcher in `fuse_memory_ops` misses the common shape
/// produced by SSA phi copies and argument setup.
fn fuse_memory_ops_lookahead(mir: &mut MirFunction) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_MEM_LOOK").as_deref() != Ok("0")) {
        return false;
    }
    let (uses, defs) = reg_use_def_counts(mir);
    let mut changed = false;
    for bb in &mut mir.blocks {
        let len = bb.insts.len();
        let mut remove: HashSet<usize> = HashSet::default();
        for i in 0..len {
            if remove.contains(&i) {
                continue;
            }
            if bb.insts[i].call_group.is_some() {
                continue;
            }
            let (tmp, mem) = match &bb.insts[i].kind {
                MirInstKind::Load {
                    dst,
                    base,
                    index,
                    disp,
                    width,
                    signed,
                    volatile: false,
                } if matches!(dst, Reg::Virt(_))
                    && uses.get(dst).copied() == Some(1)
                    && defs.get(dst).copied() == Some(1) =>
                {
                    (*dst, MemOperand::new(*base, *index, *disp, *width, *signed))
                },
                _ => continue,
            };
            let mut j = i + 1;
            while j < len {
                if remove.contains(&j) || matches!(bb.insts[j].kind, MirInstKind::Nop) {
                    j += 1;
                    continue;
                }
                if bb.insts[j].call_group.is_some()
                    || matches!(
                        bb.insts[j].kind,
                        MirInstKind::Call { .. }
                            | MirInstKind::CallRaw { .. }
                            | MirInstKind::InlineAsm(_)
                            | MirInstKind::Fence
                            | MirInstKind::Store { .. }
                            | MirInstKind::MemAlu { .. }
                            | MirInstKind::StoreOutgoing { .. }
                            | MirInstKind::AtomicRmw { .. }
                            | MirInstKind::AtomicCas { .. }
                            | MirInstKind::X87Bin { .. }
                            | MirInstKind::X87Un { .. }
                            | MirInstKind::X87Cmp { .. }
                            | MirInstKind::X87Cvt { .. }
                            | MirInstKind::X87StoreSt0 { .. }
                            | MirInstKind::GsMem { .. }
                            | MirInstKind::Trap { .. }
                    )
                    || matches!(bb.insts[j].kind, MirInstKind::Load { volatile: true, .. })
                {
                    break;
                }
                let (u, d) = super::regalloc::inst_uses_defs_raw(&bb.insts[j]);
                if d.as_slice().contains(&mem.base)
                    || mem.index.is_some_and(|(r, _)| d.as_slice().contains(&r))
                    || d.as_slice().contains(&tmp)
                {
                    break;
                }
                let tmp_uses = u.iter().filter(|&&r| r == tmp).count();
                if tmp_uses == 0 {
                    j += 1;
                    continue;
                }
                if tmp_uses == 1 {
                    let folded = match (&bb.insts[j].kind, mem.width) {
                        (
                            MirInstKind::Alu {
                                op,
                                dst,
                                src: Value::Reg(s),
                                width,
                            },
                            lw,
                        ) if *s == tmp && *dst != tmp && *width == lw && matches!(lw, 4 | 8) => {
                            Some(MirInstKind::AluMem {
                                op: *op,
                                dst: *dst,
                                mem,
                            })
                        },
                        (
                            MirInstKind::CmpSet {
                                dst,
                                lhs,
                                rhs,
                                width,
                                signed,
                                is_float: false,
                                cc,
                            },
                            lw,
                        ) => {
                            // Same value-range argument as `fuse_memory_ops`:
                            // a narrow load whose range contains the immediate
                            // can be compared at the loaded width.
                            // Same value-range argument as `fuse_memory_ops`:
                            // a narrow load whose range contains the immediate
                            // can be compared at the loaded width.
                            let narrow_opt = narrow_compare_form(lw, mem.signed, *width, *signed);
                            let narrow = narrow_opt.is_some();
                            let fuse_signed = narrow_opt.unwrap_or(*signed);
                            let fuse_width = if narrow { lw } else { *width };
                            let ok_width =
                                (matches!(lw, 1 | 2 | 4 | 8) && *width == lw) || narrow;
                            let imm_fits = |v: &Value| match v {
                                Value::Imm(x) => {
                                    if narrow {
                                        imm_in_narrow_range(*x, lw, mem.signed)
                                    } else if *width < 8 {
                                        true
                                    } else {
                                        *x >= i32::MIN as i64 && *x <= i32::MAX as i64
                                    }
                                },
                                _ => false,
                            };
                            if !ok_width || !cc_is_ordering(*cc) {
                                None
                            } else if matches!(lhs, Value::Reg(r) if *r == tmp) {
                                if matches!(rhs, Value::Reg(_)) {
                                    if narrow {
                                        None
                                    } else {
                                        swap_cc(*cc).map(|sc| MirInstKind::CmpSetMem {
                                            dst: *dst,
                                            lhs: rhs.clone(),
                                            mem,
                                            width: fuse_width,
                                            signed: fuse_signed,
                                            cc: sc,
                                        })
                                    }
                                } else if imm_fits(rhs) {
                                    Some(MirInstKind::CmpSetMem {
                                        dst: *dst,
                                        lhs: rhs.clone(),
                                        mem,
                                        width: fuse_width,
                                        signed: fuse_signed,
                                        cc: *cc,
                                    })
                                } else {
                                    None
                                }
                            } else if matches!(rhs, Value::Reg(r) if *r == tmp) {
                                if matches!(lhs, Value::Reg(_)) {
                                    if narrow {
                                        None
                                    } else {
                                        Some(MirInstKind::CmpSetMem {
                                            dst: *dst,
                                            lhs: lhs.clone(),
                                            mem,
                                            width: fuse_width,
                                            signed: fuse_signed,
                                            cc: *cc,
                                        })
                                    }
                                } else if imm_fits(lhs) {
                                    swap_cc(*cc).map(|sc| MirInstKind::CmpSetMem {
                                        dst: *dst,
                                        lhs: lhs.clone(),
                                        mem,
                                        width: fuse_width,
                                        signed: fuse_signed,
                                        cc: sc,
                                    })
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        },
                        (
                            MirInstKind::Cmov {
                                dst,
                                cond,
                                cond_width,
                                then_,
                                else_,
                                width,
                            },
                            lw,
                        ) if *then_ == Value::Reg(tmp)
                            && *width == lw
                            && matches!(lw, 4 | 8)
                            && *dst != tmp =>
                        {
                            Some(MirInstKind::CmovMem {
                                dst: *dst,
                                cond: cond.clone(),
                                cond_width: *cond_width,
                                mem,
                                else_: else_.clone(),
                                width: *width,
                            })
                        },
                        _ => None,
                    };
                    if let Some(kind) = folded {
                        bb.insts[j].kind = kind;
                        bb.insts[j].remat = None;
                        bb.insts[j].branch_only = false;
                        remove.insert(i);
                        changed = true;
                    }
                }
                break;
            }
        }
        if !remove.is_empty() {
            for i in remove {
                bb.insts[i].kind = MirInstKind::Nop;
                bb.insts[i].remat = None;
            }
            bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
        }
    }
    changed
}

/// Fuse `d = [mem]` (narrow) + `t = d` (widened copy) + `cmp t, imm` into a
/// single memory-source compare.
///
/// The lowering of a promoted C comparison (`if (p[0] >= 0x80)` on a `u8`)
/// materialises the byte, widens it with a `mov32`, and compares at the wide
/// width; the byte-dispatch loops of the btree layer are full of this shape.
/// `fuse_memory_ops` cannot reach it because the loaded value has another use
/// (e.g. the varint payload accumulation), so the single-use requirement fails.
/// Here only the *copy* must be single-use: the load itself stays for its other
/// users, and the compare re-reads the same address.  No store or call sits
/// between them (the pattern is adjacent), so the second access sees the same
/// value.  Equivalence rests on the same range argument as
/// [`narrow_compare_form`].
fn fuse_narrow_load_cmp_copies(mir: &mut MirFunction) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_NARROW_CMP").as_deref() != Ok("0")) {
        return false;
    }
    let (uses, defs) = reg_use_def_counts(mir);
    let mut gp_regs: HashSet<Reg> = HashSet::default();
    for (i, info) in mir.vregs.iter().enumerate() {
        if info.class == RegClass::Gp {
            gp_regs.insert(Reg::Virt(i as u32));
        }
    }
    for n in 0..16u8 {
        if n != 4 {
            gp_regs.insert(Reg::Phys(PhysReg::gp(n)));
        }
    }
    let is_write = |inst: &MirInst| {
        matches!(
            inst.kind,
            MirInstKind::Store { .. }
                | MirInstKind::StoreSym { .. }
                | MirInstKind::StoreOutgoing { .. }
                | MirInstKind::SpillStore { .. }
        )
    };
    let inst_reads_reg = |inst: &MirInst, r: Reg| {
        super::regalloc::inst_uses_defs_raw(inst)
            .0
            .iter()
            .any(|u| *u == r)
    };
    let mut changed = false;
    for bb in &mut mir.blocks {
        let mut remove: HashSet<usize> = HashSet::default();
        let len = bb.insts.len();
        for i in 0..len {
            if remove.contains(&i) {
                continue;
            }
            if bb.insts[i].call_group.is_some() {
                continue;
            }
            let (ldst, base, index, disp, lw, lsigned) = match &bb.insts[i].kind {
                MirInstKind::Load {
                    dst,
                    base,
                    index,
                    disp,
                    width,
                    signed,
                    volatile: false,
                } if matches!(dst, Reg::Virt(_))
                    && matches!(*width, 1 | 2 | 4)
                    && defs.get(dst).copied().unwrap_or(0) == 1 =>
                {
                    (*dst, *base, *index, *disp, *width, *signed)
                },
                _ => continue,
            };
            if !gp_regs.contains(&base) || index.is_some_and(|(r, _)| !gp_regs.contains(&r)) {
                continue;
            }
            let addr_regs: [Option<Reg>; 2] = [Some(base), index.map(|(r, _)| r)];
            // Relocating the compare down the block is only sound while nothing
            // redefines the address registers: the folded access must hit the
            // same address the load did.  `upto` is exclusive.
            let addr_stable = |upto: usize| -> bool {
                for m in (i + 1)..upto {
                    if remove.contains(&m) {
                        continue;
                    }
                    let (_, d) = super::regalloc::inst_uses_defs_raw(&bb.insts[m]);
                    for a in addr_regs.iter().flatten() {
                        if d.iter().any(|x| x == a) {
                            return false;
                        }
                    }
                }
                true
            };
            // Locate the widened copy of the loaded value.  Two-address
            // lowering and register allocation interleave unrelated `mov`s, so
            // the copy need not be adjacent — but nothing that can change the
            // loaded memory (a call or a store) may sit between them.
            let mut copy = None;
            for j in (i + 1)..len {
                if remove.contains(&j) {
                    continue;
                }
                if bb.insts[j].call_group.is_some() || is_write(&bb.insts[j]) {
                    break;
                }
                if !addr_stable(j) {
                    break;
                }
                // Two-address lowering often copies the loaded byte several
                // times (once per promoted use).  Take the copy whose result is
                // consumed exactly once, and keep looking at the others.
                let cand = match &bb.insts[j].kind {
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(s),
                        width: mw,
                    } if *s == ldst && matches!(*mw, 4 | 8) => Some(*dst),
                    MirInstKind::Convert {
                        dst,
                        src: Value::Reg(s),
                        from,
                        to,
                    } if *s == ldst
                        && from.width == lw
                        && from.signed == lsigned
                        && !from.is_float
                        && !to.is_float
                        && to.width > lw
                        && matches!(to.width, 4 | 8) =>
                    {
                        Some(*dst)
                    },
                    _ => None,
                };
                if let Some(dst) = cand {
                    if uses.get(&dst).copied().unwrap_or(0) == 1
                        && defs.get(&dst).copied().unwrap_or(0) == 1
                    {
                        copy = Some((j, dst));
                        break;
                    }
                }
            }
            let (cj, copy_dst) = match copy {
                Some(c) => c,
                None => continue,
            };
            if !addr_stable(cj + 1) {
                continue;
            }
            // The copy has exactly one use in the function: find it, staying in
            // this block and not past anything that could rewrite the loaded
            // memory.
            let mut cmp = None;
            for k in (cj + 1)..len {
                if remove.contains(&k) {
                    continue;
                }
                if bb.insts[k].call_group.is_some() || is_write(&bb.insts[k]) {
                    break;
                }
                if !addr_stable(k) {
                    break;
                }
                if !inst_reads_reg(&bb.insts[k], copy_dst) {
                    continue;
                }
                match &bb.insts[k].kind {
                    MirInstKind::CmpSet {
                        dst,
                        lhs,
                        rhs,
                        width: cw,
                        signed: csigned,
                        is_float: false,
                        cc,
                    } if cc_is_ordering(*cc) => {
                        // `swap` records that the loaded value was the rhs
                        // operand of the original compare: the memory-source
                        // form always computes `flags(mem - imm)`, so the
                        // condition must be reversed when the original computed
                        // `flags(imm - copy)`.
                        let imm_side = if *lhs == Value::Reg(copy_dst) {
                            match rhs {
                                Value::Imm(x) => Some((*x, false)),
                                _ => None,
                            }
                        } else if *rhs == Value::Reg(copy_dst) {
                            match lhs {
                                Value::Imm(x) => Some((*x, true)),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        match (narrow_compare_form(lw, lsigned, *cw, *csigned), imm_side) {
                            (Some(fs), Some((x, swap))) if imm_in_narrow_range(x, lw, lsigned) => {
                                let cc_out = if swap { swap_cc(*cc) } else { Some(*cc) };
                                cmp = cc_out.map(|c| {
                                    (
                                        k,
                                        MirInstKind::CmpSetMem {
                                            dst: *dst,
                                            lhs: Value::Imm(x),
                                            mem: MemOperand::new(base, index, disp, lw, lsigned),
                                            width: lw,
                                            signed: fs,
                                            cc: c,
                                        },
                                    )
                                });
                            }
                            _ => {}
                        }
                        break;
                    },
                    _ => break,
                }
            }
            if let Some((ck, kind)) = cmp {
                let mut n = bb.insts[ck].clone();
                n.kind = kind;
                n.remat = None;
                bb.insts[ck] = n;
                remove.insert(cj);
                // The load is only worth keeping while something else still
                // consumes the loaded value.
                if uses.get(&ldst).copied().unwrap_or(0) == 1 {
                    remove.insert(i);
                }
                changed = true;
            }
        }
        if !remove.is_empty() {
            for i in remove.clone() {
                bb.insts[i].kind = MirInstKind::Nop;
                bb.insts[i].remat = None;
            }
            bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
        }
    }
    changed
}

fn invert_cc(cc: Cc) -> Cc {
    match cc {
        Cc::E => Cc::Ne,
        Cc::Ne => Cc::E,
        Cc::L => Cc::Ge,
        Cc::Le => Cc::G,
        Cc::G => Cc::Le,
        Cc::Ge => Cc::L,
        Cc::B => Cc::Ae,
        Cc::Ae => Cc::B,
        Cc::A => Cc::Be,
        Cc::Be => Cc::A,
        Cc::S => Cc::Ns,
        Cc::Ns => Cc::S,
        Cc::O => Cc::No,
        Cc::No => Cc::O,
        Cc::P => Cc::Np,
        Cc::Np => Cc::P,
    }
}

/// Fuse a *narrow* load into a comparison that consumes it.
///
/// A load of `lw` bytes establishes a provable value range: an unsigned load
/// holds `[0, 2^lw - 1]`, a signed load `[-2^(lw-1), 2^(lw-1) - 1]`.  If the
/// other compared operand (an immediate) lies inside that range, then the
/// comparison at width `lw` yields exactly the same ordering result as the
/// original wider compare — provided the flags are read with the
/// interpretation matching that range:
///
/// * zero-extending load → unsigned flags (both operands are provably
///   non-negative, so a signed wide compare and an unsigned narrow compare
///   agree; this is the `if (p[0] >= 0x80)` byte-dispatch shape, where C
///   integer promotion made the MIR compare signed);
/// * sign-extending load plus an already-signed compare → signed flags.
///
/// Returns the `signed` flag the fused compare must use, or `None` when the
/// narrow form is not provably equivalent.
fn narrow_compare_form(lw: u8, lsigned: bool, cw: u8, csigned: bool) -> Option<bool> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_NARROW_CMP").as_deref() != Ok("0")) {
        return None;
    }
    if lw >= cw || !matches!(lw, 1 | 2 | 4) || !matches!(cw, 2 | 4 | 8) {
        return None;
    }
    if !lsigned {
        Some(false)
    } else if csigned {
        Some(true)
    } else {
        None
    }
}

fn imm_in_narrow_range(x: i64, lw: u8, signed: bool) -> bool {
    match (lw, signed) {
        (1, false) => (0..=0xffi64).contains(&x),
        (1, true) => (-0x80i64..=0x7f).contains(&x),
        (2, false) => (0..=0xffffi64).contains(&x),
        (2, true) => (-0x8000i64..=0x7fff).contains(&x),
        (4, false) => (0..=0xffff_ffffi64).contains(&x),
        (4, true) => (i32::MIN as i64..=i32::MAX as i64).contains(&x),
        _ => false,
    }
}

/// Only ordering/equality conditions: a narrow compare's sign/overflow/parity
/// flags are not a faithful model of the wider compare for those.
fn cc_is_ordering(cc: Cc) -> bool {
    matches!(
        cc,
        Cc::E | Cc::Ne | Cc::L | Cc::Le | Cc::G | Cc::Ge | Cc::B | Cc::Be | Cc::A | Cc::Ae
    )
}

/// Condition code for `cc(a,b)` rewritten as `cc'(b,a)`.  Unlike
/// `invert_cc` (logical negation), this preserves equality and reverses
/// ordering predicates; conditions not expressible on swapped operands return
/// None and keep the unfused load+compare form.
pub(super) fn swap_cc(cc: Cc) -> Option<Cc> {
    Some(match cc {
        Cc::E => Cc::E,
        Cc::Ne => Cc::Ne,
        Cc::L => Cc::G,
        Cc::Le => Cc::Ge,
        Cc::G => Cc::L,
        Cc::Ge => Cc::Le,
        Cc::B => Cc::A,
        Cc::Be => Cc::Ae,
        Cc::A => Cc::B,
        Cc::Ae => Cc::Be,
        _ => return None,
    })
}

fn finalize_operand_flags(mir: &mut MirFunction) {
    let (uses, _defs) = reg_use_def_counts(mir);
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            let derived = inst.kind.derive_operand_flags();
            inst.flags.early_clobber |= derived.early_clobber;
            inst.flags.tied_def |= derived.tied_def;
            inst.flags.implicit |= derived.implicit;
            let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
            let killed = u
                .iter()
                .any(|r| r.virt().is_some() && uses.get(r).copied().unwrap_or(0) == 1);
            let dead = !d.is_empty()
                && d.iter()
                    .all(|r| r.virt().is_some() && uses.get(r).copied().unwrap_or(0) == 0);
            inst.flags.killed = killed;
            inst.flags.dead = dead && inst.kind.flag_effect().pure;
        }
    }
}

fn is_gp_index_reg(mir: &MirFunction, r: Reg) -> bool {
    if mir.vreg_class(r) != RegClass::Gp {
        return false;
    }
    !matches!(r, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4)
}

fn inst_uses_count(mir: &MirFunction) -> HashMap<Reg, usize> {
    let mut uses = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (u, _) = super::regalloc::inst_uses_defs(mir, inst);
            for r in u {
                *uses.entry(r).or_insert(0) += 1;
            }
        }
        match &bb.term {
            MirTerm::Branch { cond, .. } => {
                *uses.entry(*cond).or_insert(0) += 1;
            },
            MirTerm::Ret {
                val: Some(Value::Reg(r)),
                ..
            } => {
                *uses.entry(*r).or_insert(0) += 1;
            },
            _ => {},
        }
    }
    uses
}

/// Complete local instruction selection on concrete MIR:
///   * fold an immediate-materialisation temp into an immediately following
///     `imul` when the temp has a single use;
///   * select constant multiplies 3/5/9 as safe LEA, powers of two as shl,
///     and identity 1 as no-op;
///   * fold `Mov d, base; Alu Add/Sub d, imm|idx` into a single safe LEA
///     (width 4/8, GP operands, non-RSP index, i32 displacement only).
/// `x & mask` on a 64-bit GP value with `0 <= mask <= u32::MAX` is exactly a
/// 32-bit operation: both clear the upper 32 bits of the result and set
/// identical ZF/SF/PF/CF/OF flags.  Lowering may first materialise the mask in
/// a single-use virtual register, so this must also run after immediate
/// folding; otherwise RA materialises a 64-bit movabs that later becomes dead.
fn narrow_u32_and_masks(mir: &mut MirFunction) {
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Alu {
                op: AluOp::And,
                dst,
                src: Value::Imm(k),
                width: 8,
            } = &inst.kind
            {
                if *k >= 0 && (*k as u64) <= u32::MAX as u64 {
                    inst.kind = MirInstKind::Alu {
                        op: AluOp::And,
                        dst: *dst,
                        src: Value::Imm(*k),
                        width: 4,
                    };
                }
            }
        }
    }
}

fn select_instructions(mir: &mut MirFunction) {
    narrow_u32_and_masks(mir);
    let uses = inst_uses_count(mir);
    let mut gp_index_ok: HashSet<Reg> = HashSet::default();
    for (i, info) in mir.vregs.iter().enumerate() {
        if info.class == RegClass::Gp {
            gp_index_ok.insert(Reg::Virt(i as u32));
        }
    }
    for n in 0..16u8 {
        if n != 4 {
            gp_index_ok.insert(Reg::Phys(PhysReg::gp(n)));
        }
    }
    // Single-definition immediate virtuals can be consumed directly as
    // immediates by a following ALU/imul/shift, even when their defining Mov
    // is not adjacent (SSA constants are often laid down earlier in the block).
    let mut def_count: HashMap<Reg, usize> = HashMap::default();
    let mut imm_def: HashMap<Reg, (i64, u8)> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_, defs) = super::regalloc::inst_uses_defs(mir, inst);
            for d in defs {
                *def_count.entry(d).or_insert(0) += 1;
            }
            if inst.call_group.is_none() {
                if let MirInstKind::Mov {
                    dst,
                    src: Value::Imm(k),
                    width,
                } = &inst.kind
                {
                    imm_def.insert(*dst, (*k, *width));
                }
            }
        }
    }
    imm_def.retain(|r, _| {
        *def_count.get(r).unwrap_or(&0) == 1 && uses.get(r).copied().unwrap_or(0) == 1
    });
    for bb in &mut mir.blocks {
        // 0. Fold single-use immediate virtuals into immediate-capable ops.
        let mut consumed_imm: HashSet<Reg> = HashSet::default();
        let mut insts = std::mem::take(&mut bb.insts);
        for inst in &mut insts {
            if inst.call_group.is_some() {
                continue;
            }
            // Rewrite operands with a second match to avoid borrowing the
            // instruction kind while assigning the Value.
            let mut replace: Option<(Reg, i64)> = None;
            // `(is_lhs, reg, value)` for CmpSet immediate folding.  Keeping a
            // pointer null-check as `cmp reg, 0` / `test reg, reg` avoids
            // pinning a zero constant in a callee-saved register across calls.
            let mut cmp_replace: Option<(bool, Reg, i64)> = None;
            match &inst.kind {
                MirInstKind::Imul {
                    src: Value::Reg(r),
                    width,
                    ..
                }
                | MirInstKind::Alu {
                    src: Value::Reg(r),
                    width,
                    ..
                } => {
                    if let Some(&(k, mw)) = imm_def.get(r) {
                        if mw == *width {
                            replace = Some((*r, k));
                        }
                    }
                },
                MirInstKind::Shift {
                    count: Value::Reg(r),
                    ..
                } => {
                    if let Some(&(k, _)) = imm_def.get(r) {
                        replace = Some((*r, k));
                    }
                },
                MirInstKind::CmpSet {
                    lhs,
                    rhs,
                    width,
                    is_float: false,
                    ..
                } => {
                    let fits =
                        |k: i64| *width != 8 || (k >= i32::MIN as i64 && k <= i32::MAX as i64);
                    if let Value::Reg(r) = lhs {
                        if let Some(&(k, mw)) = imm_def.get(r) {
                            if mw == *width && fits(k) {
                                cmp_replace = Some((true, *r, k));
                            }
                        }
                    }
                    if cmp_replace.is_none() {
                        if let Value::Reg(r) = rhs {
                            if let Some(&(k, mw)) = imm_def.get(r) {
                                if mw == *width && fits(k) {
                                    cmp_replace = Some((false, *r, k));
                                }
                            }
                        }
                    }
                },
                _ => {},
            }
            if let Some((r, k)) = replace {
                consumed_imm.insert(r);
                match &mut inst.kind {
                    MirInstKind::Imul { src, .. } | MirInstKind::Alu { src, .. } => {
                        *src = Value::Imm(k);
                    },
                    MirInstKind::Shift { count, .. } => {
                        *count = Value::Imm(k);
                    },
                    _ => {},
                }
            }
            if let Some((is_lhs, r, k)) = cmp_replace {
                consumed_imm.insert(r);
                if let MirInstKind::CmpSet { lhs, rhs, .. } = &mut inst.kind {
                    if is_lhs {
                        *lhs = Value::Imm(k);
                    } else {
                        *rhs = Value::Imm(k);
                    }
                }
            }
        }
        insts.retain(|inst| {
            !matches!(
                &inst.kind,
                MirInstKind::Mov {
                    dst,
                    src: Value::Imm(_),
                    ..
                } if consumed_imm.contains(dst)
            )
        });
        bb.insts = insts;

        // 2. Constant multiply selection: LEA for 3/5/9, shift for powers of 2,
        //    remove *1.  Only widths 4/8 have a matching LEA/shift encoding.
        let mut selected = Vec::with_capacity(bb.insts.len());
        for inst in bb.insts.drain(..) {
            let replacement = match &inst.kind {
                MirInstKind::Imul {
                    dst,
                    src: Value::Imm(k),
                    width,
                } if (*width == 4 || *width == 8) && gp_index_ok.contains(dst) => match *k {
                    1 => Some(None),
                    2 | 4 | 8 => {
                        let sh = match *k {
                            2 => 1,
                            4 => 2,
                            _ => 3,
                        };
                        Some(Some(MirInstKind::Shift {
                            op: ShiftOp::Shl,
                            dst: *dst,
                            count: Value::Imm(sh),
                            width: *width,
                        }))
                    },
                    3 | 5 | 9 => Some(Some(MirInstKind::Lea {
                        dst: *dst,
                        base: *dst,
                        index: Some((*dst, (*k - 1) as u8)),
                        disp: 0,
                        width: *width,
                    })),
                    _ => None,
                },
                _ => None,
            };
            if let Some(rep) = replacement {
                if let Some(kind) = rep {
                    let mut out = inst;
                    out.kind = kind;
                    selected.push(out);
                }
                continue; // None => remove identity multiply
            }
            selected.push(inst);
        }
        bb.insts = selected;

        // 3. Fold `Mov d, Reg(base); Alu Add/Sub d, imm|reg` into LEA.
        let mut out: Vec<MirInst> = Vec::with_capacity(bb.insts.len());
        let mut i = 0usize;
        while i < bb.insts.len() {
            if i + 1 < bb.insts.len()
                && bb.insts[i].call_group.is_none()
                && bb.insts[i + 1].call_group.is_none()
            {
                let pair = match (&bb.insts[i].kind, &bb.insts[i + 1].kind) {
                    (
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(x),
                            width: mw,
                        },
                        MirInstKind::Lea {
                            dst: ldst,
                            base,
                            index: Some((idx, scale)),
                            disp: 0,
                            width: aw,
                        },
                    ) if dst == ldst
                        && base == dst
                        && idx == dst
                        && mw == aw
                        && (*aw == 4 || *aw == 8)
                        && gp_index_ok.contains(x)
                        && matches!(*scale, 2 | 4 | 8) =>
                    {
                        Some(MirInstKind::Lea {
                            dst: *dst,
                            base: *x,
                            index: Some((*x, *scale)),
                            disp: 0,
                            width: *aw,
                        })
                    },
                    (
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(base),
                            width: mw,
                        },
                        MirInstKind::Alu {
                            op,
                            dst: adst,
                            src,
                            width: aw,
                        },
                    ) if dst == adst
                        && mw == aw
                        && (*aw == 4 || *aw == 8)
                        && gp_index_ok.contains(dst)
                        && gp_index_ok.contains(base) =>
                    {
                        let lea = match (op, src) {
                            (AluOp::Add, Value::Imm(v)) => {
                                if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                                    Some((None, *v))
                                } else {
                                    None
                                }
                            },
                            (AluOp::Sub, Value::Imm(v)) => {
                                let d = v.checked_neg();
                                d.filter(|x| *x >= i32::MIN as i64 && *x <= i32::MAX as i64)
                                    .map(|x| (None, x))
                            },
                            (AluOp::Add, Value::Reg(idx)) if gp_index_ok.contains(idx) => {
                                Some((Some((*idx, 1)), 0))
                            },
                            _ => None,
                        };
                        lea.map(|(index, disp)| MirInstKind::Lea {
                            dst: *adst,
                            base: *base,
                            index,
                            disp,
                            width: *aw,
                        })
                    },
                    _ => None,
                };
                if let Some(kind) = pair {
                    let mut l = bb.insts[i + 1].clone();
                    l.kind = kind;
                    out.push(l);
                    i += 2;
                    continue;
                }
            }
            out.push(bb.insts[i].clone());
            i += 1;
        }
        bb.insts = out;
    }
    // Immediate-folded masks (`mov mask; and reg, mask` -> `and reg, imm`)
    // are only visible now; narrow them before RA can materialise a wide
    // immediate into a scratch register.
    narrow_u32_and_masks(mir);
}

/// Clone a straight-line pure arm block into fresh virtual registers so it
/// can be evaluated speculatively in the predecessor before a Cmov.  Returns
/// the cloned instructions and the remapped return value.
fn clone_if_arm(
    mir: &mut MirFunction,
    insts: &[MirInst],
    result: &Value,
) -> Option<(Vec<MirInst>, Value)> {
    let mut map: HashMap<u32, Reg> = HashMap::default();
    let map_reg = |map: &HashMap<u32, Reg>, r: Reg| -> Reg {
        match r {
            Reg::Virt(v) => map.get(&v).copied().unwrap_or(r),
            p => p,
        }
    };
    let map_val = |map: &HashMap<u32, Reg>, v: &Value| -> Value {
        match v {
            Value::Reg(r) => Value::Reg(map_reg(map, *r)),
            Value::Imm(x) => Value::Imm(*x),
        }
    };
    let mut out: Vec<MirInst> = Vec::new();
    for inst in insts {
        if inst.call_group.is_some() || inst.branch_only {
            return None;
        }
        let fe = inst.kind.flag_effect();
        if !fe.pure
            || fe.side_effect
            || fe.reads_memory
            || fe.writes_memory
            || fe.reads_eflags
            || fe.may_trap
            || fe.memory_barrier
        {
            return None;
        }
        let span = inst.span.clone();
        let mk = |kind: MirInstKind| MirInst::new(kind, span.clone());
        let cloned: Vec<MirInst> = match &inst.kind {
            MirInstKind::Mov { dst, src, width } => {
                let mapped_src = map_val(&map, src);
                let d = match dst {
                    Reg::Virt(v) => {
                        let nd = mir.new_vreg(RegClass::Gp, *width, None);
                        map.insert(*v, nd);
                        nd
                    },
                    _ => return None,
                };
                vec![mk(MirInstKind::Mov {
                    dst: d,
                    src: mapped_src,
                    width: *width,
                })]
            },
            MirInstKind::Lea {
                dst,
                base,
                index,
                disp,
                width,
            } => {
                // Source operands are read before the new destination is
                // bound: an in-place LEA has dst == base and must still read
                // the original register, not the fresh temp.
                let mapped_base = map_reg(&map, *base);
                let mapped_index = index.map(|(r, s)| (map_reg(&map, r), s));
                let d = match dst {
                    Reg::Virt(v) => {
                        let nd = mir.new_vreg(RegClass::Gp, *width, None);
                        map.insert(*v, nd);
                        nd
                    },
                    _ => return None,
                };
                vec![mk(MirInstKind::Lea {
                    dst: d,
                    base: mapped_base,
                    index: mapped_index,
                    disp: *disp,
                    width: *width,
                })]
            },
            MirInstKind::Convert { dst, src, from, to } => {
                let mapped_src = map_val(&map, src);
                let d = match dst {
                    Reg::Virt(v) => {
                        let nd = mir.new_vreg(RegClass::Gp, to.width.max(4), None);
                        map.insert(*v, nd);
                        nd
                    },
                    _ => return None,
                };
                vec![mk(MirInstKind::Convert {
                    dst: d,
                    src: mapped_src,
                    from: *from,
                    to: *to,
                })]
            },
            MirInstKind::Alu {
                op,
                dst,
                src,
                width,
            } => {
                let v = match dst {
                    Reg::Virt(v) => *v,
                    _ => return None,
                };
                let d = if let Some(&nd) = map.get(&v) {
                    nd
                } else {
                    let nd = mir.new_vreg(RegClass::Gp, *width, None);
                    map.insert(v, nd);
                    out.push(mk(MirInstKind::Mov {
                        dst: nd,
                        src: Value::Reg(*dst),
                        width: *width,
                    }));
                    nd
                };
                vec![mk(MirInstKind::Alu {
                    op: *op,
                    dst: d,
                    src: map_val(&map, src),
                    width: *width,
                })]
            },
            MirInstKind::Imul { dst, src, width } => {
                let v = match dst {
                    Reg::Virt(v) => *v,
                    _ => return None,
                };
                let d = if let Some(&nd) = map.get(&v) {
                    nd
                } else {
                    let nd = mir.new_vreg(RegClass::Gp, *width, None);
                    map.insert(v, nd);
                    out.push(mk(MirInstKind::Mov {
                        dst: nd,
                        src: Value::Reg(*dst),
                        width: *width,
                    }));
                    nd
                };
                vec![mk(MirInstKind::Imul {
                    dst: d,
                    src: map_val(&map, src),
                    width: *width,
                })]
            },
            MirInstKind::Shift {
                op,
                dst,
                count,
                width,
            } => {
                let v = match dst {
                    Reg::Virt(v) => *v,
                    _ => return None,
                };
                let d = if let Some(&nd) = map.get(&v) {
                    nd
                } else {
                    let nd = mir.new_vreg(RegClass::Gp, *width, None);
                    map.insert(v, nd);
                    out.push(mk(MirInstKind::Mov {
                        dst: nd,
                        src: Value::Reg(*dst),
                        width: *width,
                    }));
                    nd
                };
                vec![mk(MirInstKind::Shift {
                    op: *op,
                    dst: d,
                    count: map_val(&map, count),
                    width: *width,
                })]
            },
            MirInstKind::Unary { op, dst, width } => {
                let v = match dst {
                    Reg::Virt(v) => *v,
                    _ => return None,
                };
                let d = if let Some(&nd) = map.get(&v) {
                    nd
                } else {
                    let nd = mir.new_vreg(RegClass::Gp, *width, None);
                    map.insert(v, nd);
                    out.push(mk(MirInstKind::Mov {
                        dst: nd,
                        src: Value::Reg(*dst),
                        width: *width,
                    }));
                    nd
                };
                vec![mk(MirInstKind::Unary {
                    op: *op,
                    dst: d,
                    width: *width,
                })]
            },
            _ => return None,
        };
        out.extend(cloned);
    }
    let rv = map_val(&map, result);
    Some((out, rv))
}

/// If-convert tiny pure return diamonds:
///   if (cond) { pure computation; return a; } else { pure; return b; }
/// into a single block computing both arms into fresh temps plus Cmov(Cmp).
/// Only arms with exactly one predecessor and pure, non-trapping, non-memory
/// value instructions are accepted; calls/loads/volatile/side effects keep the
/// branch.
fn if_convert_returns(mir: &mut MirFunction) -> bool {
    let n = mir.blocks.len();
    if n == 0 {
        return false;
    }
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for bb in &mir.blocks {
        let mut succ = Vec::new();
        super::licm::term_succs(&bb.term, &mut succ);
        for s in succ {
            if (s as usize) < n && !preds[s as usize].contains(&bb.id) {
                preds[s as usize].push(bb.id);
            }
        }
    }
    struct Cand {
        bid: u32,
        cond: Reg,
        cond_width: u8,
        t: u32,
        f: u32,
        ret_ty: Type,
        width: u8,
        cmpset_idx: Option<usize>,
        cmpset: Option<(Value, Value, u8, bool, Cc)>,
        then_insts: Vec<MirInst>,
        else_insts: Vec<MirInst>,
        then_val: Value,
        else_val: Value,
    }
    let mut cands: Vec<Cand> = Vec::new();
    for bb in &mir.blocks {
        let MirTerm::Branch {
            cond: Reg::Virt(cond),
            width: cond_width,
            t,
            f,
        } = &bb.term
        else {
            continue;
        };
        if t == f || (*t as usize) >= n || (*f as usize) >= n {
            continue;
        }
        let tb = &mir.blocks[*t as usize];
        let fb = &mir.blocks[*f as usize];
        if preds[*t as usize] != vec![bb.id] || preds[*f as usize] != vec![bb.id] {
            continue;
        }
        let (
            MirTerm::Ret {
                val: Some(tv),
                ret_ty: tty,
            },
            MirTerm::Ret {
                val: Some(fv),
                ret_ty: fty,
            },
        ) = (&tb.term, &fb.term)
        else {
            continue;
        };
        if tty != fty {
            continue;
        }
        let Some(sc) = scalar_of(tty) else { continue };
        if sc.is_float || sc.width > 8 {
            continue;
        }
        let width = if sc.width == 8 { 8 } else { 4 };
        // Condition producer in this header, only used by the branch.
        let mut cmpset_idx = None;
        let mut cmpset = None;
        for (idx, inst) in bb.insts.iter().enumerate() {
            if let MirInstKind::CmpSet {
                dst: Reg::Virt(cd),
                lhs,
                rhs,
                width: cw,
                signed,
                is_float: false,
                cc,
            } = &inst.kind
            {
                if cd == cond {
                    cmpset_idx = Some(idx);
                    cmpset = Some((lhs.clone(), rhs.clone(), *cw, *signed, *cc));
                }
            }
        }
        if cmpset.is_some() {
            // Only fuse/remove the CmpSet if the condition register is dead
            // elsewhere (branch is its single use).
            let mut uses = 0usize;
            for ib in &mir.blocks {
                for inst in &ib.insts {
                    let (u, _) = super::regalloc::inst_uses_defs_raw(inst);
                    uses += u.iter().filter(|&&r| r == Reg::Virt(*cond)).count();
                }
                let mut tu = Vec::new();
                super::regalloc::term_uses(&ib.term, &mut tu);
                uses += tu.iter().filter(|&&r| r == Reg::Virt(*cond)).count();
            }
            if uses != 1 {
                cmpset_idx = None;
                cmpset = None;
            }
        }
        cands.push(Cand {
            bid: bb.id,
            cond: Reg::Virt(*cond),
            cond_width: *cond_width,
            t: *t,
            f: *f,
            ret_ty: tty.clone(),
            width,
            cmpset_idx,
            cmpset,
            then_insts: tb.insts.clone(),
            else_insts: fb.insts.clone(),
            then_val: tv.clone(),
            else_val: fv.clone(),
        });
    }
    if cands.is_empty() {
        return false;
    }
    let mut changed = false;
    for c in cands {
        let Some((mut ti, tv)) = clone_if_arm(mir, &c.then_insts, &c.then_val) else {
            continue;
        };
        let Some((mut fi, fv)) = clone_if_arm(mir, &c.else_insts, &c.else_val) else {
            continue;
        };
        let dst = mir.new_vreg(RegClass::Gp, c.width, None);
        let span = mir.blocks[c.bid as usize]
            .insts
            .last()
            .or_else(|| mir.blocks[c.bid as usize].insts.first())
            .map(|i| i.span.clone())
            .unwrap_or_else(Span::unknown);
        if let Some(idx) = c.cmpset_idx {
            mir.blocks[c.bid as usize].insts.remove(idx);
        }
        let mut new_insts = Vec::new();
        new_insts.append(&mut ti);
        new_insts.append(&mut fi);
        let sel = if let Some((lhs, rhs, cw, signed, cc)) = c.cmpset {
            MirInst::new(
                MirInstKind::CmovCmp {
                    dst,
                    lhs,
                    rhs,
                    cmp_width: cw,
                    signed,
                    cc,
                    then_: tv,
                    else_: fv,
                    width: c.width,
                },
                span,
            )
        } else {
            MirInst::new(
                MirInstKind::Cmov {
                    dst,
                    cond: Value::Reg(c.cond),
                    cond_width: c.cond_width,
                    then_: tv,
                    else_: fv,
                    width: c.width,
                },
                span,
            )
        };
        new_insts.push(sel);
        mir.blocks[c.bid as usize].insts.extend(new_insts);
        mir.blocks[c.bid as usize].term = MirTerm::Ret {
            val: Some(Value::Reg(dst)),
            ret_ty: c.ret_ty,
        };
        for arm in [c.t, c.f] {
            let ab = &mut mir.blocks[arm as usize];
            ab.insts.clear();
            ab.term = MirTerm::Unreachable;
        }
        changed = true;
    }
    if changed {
        let _ = cfgopt::remove_unreachable(mir);
    }
    changed
}

/// Prove the common counted-loop induction variable nonnegative and turn its
/// signed 32→64 index extension into an unsigned zero-extension.  The proof is
/// deliberately narrow and sound under dcc's default `-fno-strict-overflow`:
///
///   * a natural loop whose latch jumps back to the header;
///   * the header branch continues to the latch only when `i + 1 < bound`
///     (signed 32-bit comparison), with `bound` itself a signed 32-bit value;
///   * `i` has only nonnegative constant definitions outside the loop and the
///     single latch update `i = next`, where `next = i + 1` is defined once
///     in the loop header;
///   * `i` is therefore always in `[0, INT_MAX-1]` on the continue path, so
///     its 32-bit value fits in a nonnegative signed/unsigned extension.
///
/// Once marked unsigned, the existing redundant-Convert pass removes the
/// sign-extension, letting x86 use the 32-bit zero-extended register directly
/// as a 64-bit SIB index.
fn mark_nonnegative_loop_iv(mir: &mut MirFunction) -> bool {
    let n = mir.blocks.len();
    if n == 0 || (mir.entry as usize) >= n {
        return false;
    }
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
    let mut color = vec![0u8; n];
    let mut back_edges: Vec<(u32, u32)> = Vec::new();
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
    if back_edges.is_empty() {
        return false;
    }
    let dom = super::licm::compute_dominators(n, mir.entry, &succs, &preds);
    let mut changed = false;
    let mut loops_by_header: HashMap<u32, Vec<(u32, HashSet<u32>)>> = HashMap::default();
    for &(latch, header) in &back_edges {
        if !dom.dominates(header, latch) {
            continue;
        }
        let mut body: HashSet<u32> = HashSet::default();
        body.insert(header);
        body.insert(latch);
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
        loops_by_header
            .entry(header)
            .or_default()
            .push((latch, body));
    }
    // Definitions of each virtual register (block, instruction kind).
    let mut def_sites: HashMap<u32, Vec<(u32, MirInstKind)>> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_u, defs) = super::regalloc::inst_uses_defs_raw(inst);
            for d in defs.as_slice() {
                if let Reg::Virt(v) = *d {
                    def_sites
                        .entry(v)
                        .or_default()
                        .push((bb.id, inst.kind.clone()));
                }
            }
        }
    }
    let mut to_rewrite: HashSet<u32> = HashSet::default();
    for (header, loops) in &loops_by_header {
        let hb = &mir.blocks[*header as usize];
        let MirTerm::Branch {
            cond: cond_r, t, f, ..
        } = &hb.term
        else {
            continue;
        };
        for (latch, body) in loops {
            // The latch must be the true/continue target and jump straight
            // back to the header.
            if t != latch
                || !matches!(mir.blocks[*latch as usize].term, MirTerm::Jmp(x) if x == *header)
                || body.contains(f)
            {
                continue;
            }
            // Header branch condition must be `next < bound` (signed 32-bit).
            let mut cmp_next: Option<u32> = None;
            for inst in &hb.insts {
                if let MirInstKind::CmpSet {
                    dst,
                    lhs: Value::Reg(Reg::Virt(next)),
                    rhs,
                    width: 4,
                    signed: true,
                    is_float: false,
                    cc: Cc::L,
                } = &inst.kind
                {
                    if dst == cond_r && matches!(rhs, Value::Reg(r) if mir.vreg_width(*r) == 4) {
                        cmp_next = Some(*next);
                    }
                }
            }
            let Some(next) = cmp_next else { continue };
            // `next = i + 1` in header.
            let mut iv_opt: Option<u32> = None;
            for inst in &hb.insts {
                let is_inc = match &inst.kind {
                    MirInstKind::Lea {
                        dst,
                        base: Reg::Virt(base),
                        index: None,
                        disp: 1,
                        width: 4,
                    } if *dst == Reg::Virt(next) => Some(*base),
                    _ => None,
                };
                if let Some(base) = is_inc {
                    iv_opt = Some(base);
                    break;
                }
            }
            let Some(iv) = iv_opt else { continue };
            if iv == next {
                continue;
            }
            // Latch must copy next -> iv exactly once.
            let mut latch_ok = false;
            for inst in &mir.blocks[*latch as usize].insts {
                if let MirInstKind::Mov {
                    dst: Reg::Virt(d),
                    src: Value::Reg(Reg::Virt(s)),
                    width: 4,
                } = &inst.kind
                {
                    if *d == iv && *s == next {
                        latch_ok = true;
                    }
                }
            }
            if !latch_ok {
                continue;
            }
            // All definitions of iv: nonnegative constants outside the loop,
            // and only the latch copy inside.
            let Some(sites) = def_sites.get(&iv) else {
                continue;
            };
            let mut ok = true;
            for (bid, kind) in sites {
                if body.contains(bid) {
                    let is_latch_copy = *bid == *latch
                        && matches!(
                            kind,
                            MirInstKind::Mov {
                                dst: Reg::Virt(d),
                                src: Value::Reg(Reg::Virt(s)),
                                width: 4,
                            } if *d == iv && *s == next
                        );
                    if !is_latch_copy {
                        ok = false;
                        break;
                    }
                } else {
                    let is_nonneg_const = matches!(
                        kind,
                        MirInstKind::Mov {
                            dst: Reg::Virt(d),
                            src: Value::Imm(k),
                            width: 4,
                        } if *d == iv && *k >= 0
                    );
                    if !is_nonneg_const {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            to_rewrite.insert(iv);
        }
    }
    if to_rewrite.is_empty() {
        return false;
    }
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Convert {
                src: Value::Reg(Reg::Virt(src)),
                from,
                to,
                ..
            } = &mut inst.kind
            {
                if to_rewrite.contains(src)
                    && !from.is_float
                    && !to.is_float
                    && from.width == 4
                    && from.signed
                    && to.width > 4
                {
                    from.signed = false;
                    to.signed = false;
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Narrow 32-bit sign-extending loads when their result is only consumed as a
/// 32-bit value.  C `int` arithmetic is 32-bit; emitting `movsxd` for every
/// `int` load needlessly forces a 64-bit operation and larger encodings.
/// Keep `signed=true` (i.e. `movsxd`) when the value feeds a 64-bit operation
/// or a widening signed Convert; explicit Convert instructions remain the
/// single source of truth for int→long sign extension.
fn narrow_sign_extend_loads(mir: &mut MirFunction) -> bool {
    let mut cands: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Load {
                dst,
                width: 4,
                signed: true,
                ..
            } = &inst.kind
            {
                if dst.virt().is_some() {
                    cands.insert(*dst);
                }
            }
        }
    }
    if cands.is_empty() {
        return false;
    }
    let mut wide_used: HashSet<Reg> = HashSet::default();
    let mut signed_convert: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (uses, _) = super::regalloc::inst_uses_defs_raw(inst);
            let mut totals: HashMap<Reg, usize> = HashMap::default();
            for u in uses.as_slice() {
                if cands.contains(u) {
                    *totals.entry(*u).or_insert(0) += 1;
                }
            }
            if totals.is_empty() {
                continue;
            }
            if let MirInstKind::Convert {
                src: Value::Reg(r),
                from,
                to,
                ..
            } = &inst.kind
            {
                if cands.contains(r)
                    && !from.is_float
                    && !to.is_float
                    && from.width == 4
                    && from.signed
                    && to.width > 4
                {
                    signed_convert.insert(*r);
                }
            }
            let mut clone = inst.kind.clone();
            let mut mapped: HashMap<Reg, usize> = HashMap::default();
            map_use_regs_in_kind(&mut clone, 4, &mut |r| {
                if cands.contains(r) {
                    *mapped.entry(*r).or_insert(0) += 1;
                }
            });
            // `map_use_regs_in_kind` only reports source operands for
            // two-address ALU/shift/unary forms.  Their in-place destination
            // is also a use; for width-4 operations that use only reads the
            // low 32 bits and does not require a sign-extended load.
            match &inst.kind {
                MirInstKind::Alu { dst, width: 4, .. }
                | MirInstKind::Imul { dst, width: 4, .. }
                | MirInstKind::Unary { dst, width: 4, .. }
                | MirInstKind::Bswap { dst, width: 4, .. } => {
                    if cands.contains(dst) {
                        *mapped.entry(*dst).or_insert(0) += 1;
                    }
                },
                MirInstKind::Shift {
                    dst,
                    count,
                    width: 4,
                    ..
                } => {
                    if cands.contains(dst) {
                        *mapped.entry(*dst).or_insert(0) += 1;
                    }
                    if let Value::Reg(c) = count {
                        if cands.contains(c) {
                            *mapped.entry(*c).or_insert(0) += 1;
                        }
                    }
                },
                MirInstKind::AluMem { dst, mem, .. } if mem.width == 4 && cands.contains(dst) => {
                    *mapped.entry(*dst).or_insert(0) += 1;
                },
                _ => {},
            }
            // `map_use_regs_in_kind` treats LEA base/index as 64-bit address
            // operands.  For a 32-bit LEA destination only the low 32 bits of
            // the sum are observed, so a 32-bit load feeding it is not a wide
            // use.  Other address operands (memory base/index) really do read
            // the full 64-bit register and stay wide uses.
            let mut lea32_addr: HashMap<Reg, usize> = HashMap::default();
            if let MirInstKind::Lea {
                base,
                index,
                width: 4,
                ..
            } = &inst.kind
            {
                if cands.contains(base) {
                    *lea32_addr.entry(*base).or_insert(0) += 1;
                }
                if let Some((r, _)) = index {
                    if cands.contains(r) {
                        *lea32_addr.entry(*r).or_insert(0) += 1;
                    }
                }
            }
            for (r, total) in totals {
                let eligible = total.saturating_sub(lea32_addr.get(&r).copied().unwrap_or(0));
                if mapped.get(&r).copied().unwrap_or(0) != eligible {
                    wide_used.insert(r);
                }
            }
        }
        let mut tu = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut tu);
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
                // A 32-bit integer return only observes the low 32 bits.
                let narrow_ret = matches!(
                    &bb.term,
                    MirTerm::Ret { ret_ty, .. } if ret_ty.size() <= 4
                );
                let got = mapped.get(&r).copied().unwrap_or(0);
                if got != total && !narrow_ret {
                    wide_used.insert(r);
                }
            }
        }
    }
    let mut changed = false;
    for bb in &mut mir.blocks {
        for inst in &mut bb.insts {
            if let MirInstKind::Load {
                dst,
                width: 4,
                signed,
                ..
            } = &mut inst.kind
            {
                if *signed && !wide_used.contains(dst) && !signed_convert.contains(dst) {
                    *signed = false;
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Remove integer widening Convert instructions that are already implied by
/// the source value's upper-bit state.  Unlike the post-RA cleanup in the
/// frame pass, this runs while registers are still virtual so the resulting
/// Mov copies can participate in register-allocation coalescing and vanish
/// completely when the two values share a colour.
fn strip_redundant_converts_pre_ra(mir: &mut MirFunction) {
    fn lookup_prop(
        local: &HashMap<Reg, Option<(u8, bool)>>,
        global: &HashMap<Reg, Option<(u8, bool)>>,
        r: Reg,
    ) -> Option<(u8, bool)> {
        match local.get(&r) {
            Some(v) => *v,
            None => global.get(&r).copied().flatten(),
        }
    }

    fn inst_dst_prop(
        kind: &MirInstKind,
        local: &HashMap<Reg, Option<(u8, bool)>>,
        global: &HashMap<Reg, Option<(u8, bool)>>,
    ) -> Option<(Reg, Option<(u8, bool)>)> {
        match kind {
            MirInstKind::Load {
                dst, width, signed, ..
            }
            | MirInstKind::SpillLoad {
                dst, width, signed, ..
            } => Some((*dst, Some((*width, *signed)))),
            MirInstKind::Mov { dst, src, width } => {
                // A 32-bit mov (including an immediate move) writes the low
                // 32 bits and clears the upper half on x86_64.
                let p = if *width == 4 {
                    Some((4, false))
                } else {
                    match src {
                        Value::Reg(r) if *width == 8 => lookup_prop(local, global, *r),
                        Value::Imm(_) => Some((8, false)),
                        _ => None,
                    }
                };
                Some((*dst, p))
            },
            MirInstKind::Alu { dst, width, .. }
            | MirInstKind::Imul { dst, width, .. }
            | MirInstKind::Shift { dst, width, .. }
            | MirInstKind::Unary { dst, width, .. } => {
                let p = match *width {
                    4 => Some((4, false)),
                    8 => Some((8, false)),
                    _ => None,
                };
                Some((*dst, p))
            },
            MirInstKind::AluMem { dst, mem, .. } => {
                let p = match mem.width {
                    4 => Some((4, false)),
                    8 => Some((8, false)),
                    _ => None,
                };
                Some((*dst, p))
            },
            MirInstKind::Lea { dst, width, .. } => {
                let p = match *width {
                    4 => Some((4, false)),
                    8 => Some((8, false)),
                    _ => None,
                };
                Some((*dst, p))
            },
            MirInstKind::CmpSet { dst, .. } | MirInstKind::CmpSetMem { dst, .. } => {
                Some((*dst, Some((1, false))))
            },
            MirInstKind::Convert { dst, from, to, .. } => {
                if from.is_float || to.is_float {
                    Some((*dst, None))
                } else if to.width > from.width {
                    Some((*dst, Some((from.width, from.signed))))
                } else if to.width >= 8 {
                    Some((*dst, Some((8, false))))
                } else {
                    Some((*dst, Some((to.width, to.signed))))
                }
            },
            MirInstKind::FrameAddr { dst, .. }
            | MirInstKind::AddrOf { dst, .. }
            | MirInstKind::StringAddr { dst, .. } => Some((*dst, Some((8, false)))),
            _ => None,
        }
    }

    // Initial cross-block facts are only trusted for single-definition
    // vregs; two-address lowering reuses a vreg for a chain of definitions,
    // which is tracked locally inside each block below.
    let empty: HashMap<Reg, Option<(u8, bool)>> = HashMap::default();
    let mut prop_sets: HashMap<Reg, Vec<Option<(u8, bool)>>> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_uses, all_defs) = super::regalloc::inst_uses_defs_raw(inst);
            let modeled = inst_dst_prop(&inst.kind, &empty, &empty);
            for d in all_defs {
                if let Reg::Virt(_) = d {
                    let p = match modeled {
                        Some((dst, p)) if dst == d => p,
                        _ => None,
                    };
                    prop_sets.entry(d).or_default().push(p);
                }
            }
        }
    }
    let mut global_props: HashMap<Reg, Option<(u8, bool)>> = HashMap::default();
    for (r, ps) in prop_sets {
        let first = ps.first().copied().flatten();
        if let Some(p) = first {
            // Multiple definitions are safe when every def establishes the
            // same extension fact (e.g. loop induction variables updated by
            // 32-bit zero-extending operations and copied on the backedge).
            if ps.iter().all(|q| *q == Some(p)) {
                global_props.insert(r, Some(p));
            }
        }
    }

    for bb in &mut mir.blocks {
        let mut state: HashMap<Reg, Option<(u8, bool)>> = HashMap::default();
        let mut out = Vec::with_capacity(bb.insts.len());
        for mut inst in bb.insts.drain(..) {
            let mut remove = false;
            let replace = match &inst.kind {
                MirInstKind::Convert {
                    dst,
                    src: Value::Reg(s),
                    from,
                    to,
                } if !from.is_float && !to.is_float => {
                    let same = if to.width >= 8 && from.width >= 8 {
                        true
                    } else if let Some((kw, ks)) = lookup_prop(&state, &global_props, *s) {
                        let (target_w, target_signed) = if to.width > from.width {
                            (from.width, from.signed)
                        } else {
                            (to.width, to.signed)
                        };
                        kw <= target_w && ks == target_signed
                    } else {
                        false
                    };
                    if same {
                        if dst == s {
                            remove = true;
                            None
                        } else {
                            Some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Reg(*s),
                                width: if to.width >= 8 { 8 } else { 4 },
                            })
                        }
                    } else {
                        None
                    }
                },
                _ => None,
            };
            if remove {
                continue;
            }
            if let Some(kind) = replace {
                inst.kind = kind;
                inst.remat = None;
            }
            let modeled = inst_dst_prop(&inst.kind, &state, &global_props);
            let (_uses, all_defs) = super::regalloc::inst_uses_defs_raw(&inst);
            for d in all_defs {
                if let Reg::Virt(_) = d {
                    let p = match modeled {
                        Some((dst, p)) if dst == d => p,
                        _ => None,
                    };
                    state.insert(d, p);
                }
            }
            out.push(inst);
        }
        bb.insts = out;
    }
}

/// Collapse `CmpSet r = a < b; CmpSet d = r != 0` (and `r == 0`) into a
/// single comparison producing `d` (with the condition inverted for `== 0`).
/// `condition_reg` naively tests every boolean condition with a second
/// CmpSet; when the condition came from a comparison this emitted two
/// setcc+movzx pairs per branch.  Only collapse when the intermediate result
/// has exactly one definition and one use in the whole function.
fn simplify_compare_truth(mir: &mut MirFunction) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var("DCC_MIR_CMP_TRUTH").as_deref() == Ok("0")) {
        return false;
    }
    let mut use_count: HashMap<Reg, usize> = HashMap::default();
    let mut def_count: HashMap<Reg, usize> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            super::regalloc::visit_inst_uses_defs(
                &inst.kind,
                |u| *use_count.entry(u).or_insert(0) += 1,
                |d| *def_count.entry(d).or_insert(0) += 1,
            );
        }
        super::regalloc::visit_term_uses(&bb.term, |u| {
            *use_count.entry(u).or_insert(0) += 1;
        });
    }
    let mut changed = false;
    for bb in &mut mir.blocks {
        let inst_defs: Vec<Vec<Reg>> = bb
            .insts
            .iter()
            .map(|i| {
                let (_, d) = super::regalloc::inst_uses_defs_raw(i);
                d.iter().copied().collect()
            })
            .collect();
        // `(defining index, comparison kind, origin boolean register)`.
        // Integer Mov/Convert chains preserve the 0/1 truth value of a
        // CmpSet, so a truth comparison can look through them; only
        // single-definition/single-use alias steps are removable.
        let mut cmp_defs: HashMap<Reg, (usize, MirInstKind, Reg)> = HashMap::default();
        let mut alias_step: HashMap<Reg, (usize, Reg)> = HashMap::default();
        let mut remove: Vec<usize> = Vec::new();
        for (idx, inst) in bb.insts.iter_mut().enumerate() {
            let mut transformed: Option<(MirInstKind, usize, Reg, Reg)> = None;
            if let MirInstKind::CmpSet {
                dst,
                lhs: Value::Reg(src),
                rhs: Value::Imm(0),
                width: _,
                signed: _,
                is_float: false,
                cc,
            } = &inst.kind
            {
                if matches!(cc, Cc::Ne | Cc::E)
                    && def_count.get(src).copied() == Some(1)
                    && use_count.get(src).copied() == Some(1)
                {
                    if let Some((def_idx, first, origin)) = cmp_defs.get(src).cloned() {
                        if def_idx < idx {
                            if let MirInstKind::CmpSet {
                                lhs: flhs,
                                rhs: frhs,
                                width: fwidth,
                                signed: fsigned,
                                is_float: false,
                                cc: fcc,
                                ..
                            } = first
                            {
                                let clobbered = inst_defs[def_idx + 1..idx].iter().any(|defs| {
                                    matches!(&flhs, Value::Reg(r) if defs.contains(r))
                                        || matches!(&frhs, Value::Reg(r) if defs.contains(r))
                                });
                                if !clobbered {
                                    let new_cc = if *cc == Cc::Ne { fcc } else { invert_cc(fcc) };
                                    transformed = Some((
                                        MirInstKind::CmpSet {
                                            dst: *dst,
                                            lhs: flhs,
                                            rhs: frhs,
                                            width: fwidth,
                                            signed: fsigned,
                                            is_float: false,
                                            cc: new_cc,
                                        },
                                        def_idx,
                                        origin,
                                        *src,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if let Some((kind, def_idx, origin, src)) = transformed {
                let dst = match &kind {
                    MirInstKind::CmpSet { dst, .. } => *dst,
                    _ => continue,
                };
                inst.kind = kind.clone();
                inst.remat = None;
                cmp_defs.insert(dst, (idx, kind, origin));
                // Remove the alias chain feeding this truth compare only from
                // the tail: an alias whose result is used elsewhere (or a
                // source that also feeds such an alias) must stay alive.
                let mut removable: Vec<usize> = Vec::new();
                let mut cur = src;
                let mut fully_dead = true;
                while let Some(&(aidx, prev)) = alias_step.get(&cur) {
                    if def_count.get(&cur).copied() == Some(1)
                        && use_count.get(&cur).copied() == Some(1)
                        && aidx > def_idx
                        && aidx < idx
                    {
                        removable.push(aidx);
                        cur = prev;
                    } else {
                        fully_dead = false;
                        break;
                    }
                }
                if fully_dead
                    && cur == origin
                    && def_count.get(&origin).copied() == Some(1)
                    && use_count.get(&origin).copied() == Some(1)
                {
                    remove.push(def_idx);
                }
                remove.extend(removable);
                changed = true;
                continue;
            }
            match &inst.kind {
                MirInstKind::CmpSet {
                    dst,
                    is_float: false,
                    ..
                } => {
                    cmp_defs.insert(*dst, (idx, inst.kind.clone(), *dst));
                },
                // Boolean value copy/widening/narrowing inside integer
                // registers preserves 0/1 truth semantics.
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(s),
                    ..
                } if def_count.get(dst).copied() == Some(1)
                    && use_count.get(dst).copied() == Some(1) =>
                {
                    if let Some((def_idx, kind, origin)) = cmp_defs.get(s).cloned() {
                        alias_step.insert(*dst, (idx, *s));
                        cmp_defs.insert(*dst, (def_idx, kind, origin));
                    }
                },
                MirInstKind::Convert {
                    dst,
                    src: Value::Reg(s),
                    from,
                    to,
                } if !from.is_float
                    && !to.is_float
                    && def_count.get(dst).copied() == Some(1)
                    && use_count.get(dst).copied() == Some(1) =>
                {
                    if let Some((def_idx, kind, origin)) = cmp_defs.get(s).cloned() {
                        alias_step.insert(*dst, (idx, *s));
                        cmp_defs.insert(*dst, (def_idx, kind, origin));
                    }
                },
                _ => {},
            }
        }
        if !remove.is_empty() {
            remove.sort_unstable();
            remove.dedup();
            for idx in remove {
                if let Some(old) = bb.insts.get_mut(idx) {
                    old.kind = MirInstKind::Nop;
                    old.remat = None;
                }
            }
        }
    }
    changed
}

/// Whether moving a compare across this instruction preserves semantics.
/// Non-memory compares can cross any instruction that does not call, trap,
/// fence, or write memory; memory compares additionally cannot cross memory
/// reads (they might alias or reorder volatile accesses).
fn cmp_sink_safe(kind: &MirInstKind, mem_cmp: bool) -> bool {
    match kind {
        MirInstKind::Mov { .. }
        | MirInstKind::AddrOf { .. }
        | MirInstKind::StringAddr { .. }
        | MirInstKind::FrameAddr { .. }
        | MirInstKind::Lea { .. }
        | MirInstKind::FloatConst { .. }
        | MirInstKind::Alu { .. }
        | MirInstKind::Unary { .. }
        | MirInstKind::Imul { .. }
        | MirInstKind::Shift { .. }
        | MirInstKind::SetRdxSign { .. }
        | MirInstKind::FloatAlu { .. }
        | MirInstKind::FloatNeg { .. }
        | MirInstKind::Bswap { .. }
        | MirInstKind::BitScan { .. }
        | MirInstKind::OverflowOp { .. }
        | MirInstKind::FloatAbs { .. }
        | MirInstKind::FloatRound { .. }
        | MirInstKind::Convert { .. }
        | MirInstKind::Cmov { .. }
        | MirInstKind::CmovCmp { .. }
        | MirInstKind::LabelAddr { .. }
        | MirInstKind::Nop => true,
        MirInstKind::AluMem { .. } | MirInstKind::CmovMem { .. } => !mem_cmp,
        MirInstKind::CmpSet { .. } => true,
        MirInstKind::CmpSetMem { .. } => false,
        _ => false,
    }
}

fn mark_branch_only_cmps(mir: &mut MirFunction) {
    // Count uses of every virtual register across instructions and
    // terminators (defs excluded).
    let mut uses: HashMap<Reg, usize> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (u, _) = super::regalloc::inst_uses_defs(mir, inst);
            for r in u {
                *uses.entry(r).or_insert(0) += 1;
            }
        }
        match &bb.term {
            MirTerm::Branch { cond, .. } => {
                *uses.entry(*cond).or_insert(0) += 1;
            },
            MirTerm::Ret {
                val: Some(Value::Reg(r)),
                ..
            } => {
                *uses.entry(*r).or_insert(0) += 1;
            },
            _ => {},
        }
    }
    for bb in &mut mir.blocks {
        let cond = match &bb.term {
            MirTerm::Branch { cond, .. } => *cond,
            _ => continue,
        };
        if bb.insts.is_empty() {
            continue;
        }
        // Find the reaching definition of `cond` in this block.  A compare
        // does not have to be the literal last instruction: phi/cleanup moves
        // are routinely inserted between the compare and the branch.  Sink
        // the compare to the branch when all intervening instructions are
        // pure and do not overwrite its operands, so the emitter can still
        // fold it into `cmp; jcc` without materialising a 0/1 boolean.
        let def_idx = (0..bb.insts.len()).rev().find(|&i| {
            let (_, d) = super::regalloc::inst_uses_defs_raw(&bb.insts[i]);
            d.as_slice().contains(&cond)
        });
        let Some(idx) = def_idx else { continue };
        let is_cmp = match &bb.insts[idx].kind {
            MirInstKind::CmpSet {
                dst,
                is_float: false,
                ..
            }
            | MirInstKind::CmpSetMem { dst, .. } => *dst == cond,
            _ => false,
        };
        if !is_cmp || uses.get(&cond).copied().unwrap_or(0) != 1 {
            continue;
        }
        let mem_cmp = matches!(bb.insts[idx].kind, MirInstKind::CmpSetMem { .. });
        let mut cmp_uses: Vec<Reg> = Vec::new();
        super::regalloc::visit_inst_uses_defs(&bb.insts[idx].kind, |r| cmp_uses.push(r), |_| {});
        let can_sink = (idx + 1..bb.insts.len()).all(|j| {
            let (_, defs) = super::regalloc::inst_uses_defs_raw(&bb.insts[j]);
            let clobbers_operand = cmp_uses.iter().any(|r| defs.as_slice().contains(r));
            !clobbers_operand && cmp_sink_safe(&bb.insts[j].kind, mem_cmp)
        });
        if !can_sink {
            continue;
        }
        if idx + 1 != bb.insts.len() {
            static SINK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if !*SINK.get_or_init(|| std::env::var("DCC_MIR_SINK_CMP").as_deref() != Ok("0")) {
                continue;
            }
            let inst = bb.insts.remove(idx);
            bb.insts.push(inst);
        }
        if let Some(last) = bb.insts.last_mut() {
            last.branch_only = true;
        }
    }
}

fn lower_selects(mir: &mut MirFunction) {
    let mut work: VecDeque<u32> = (0..mir.blocks.len() as u32).collect();
    while let Some(bid) = work.pop_front() {
        let pos = mir.blocks[bid as usize]
            .insts
            .iter()
            .position(|i| matches!(i.kind, MirInstKind::Select { .. }));
        let Some(i) = pos else { continue };
        let (dst0, cond0, then0, else0) = match &mir.blocks[bid as usize].insts[i].kind {
            MirInstKind::Select {
                dst,
                cond,
                then_,
                else_,
            } => (*dst, *cond, then_.clone(), else_.clone()),
            _ => unreachable!(),
        };
        // Fast path: integer GP selects of 4/8-byte width lower directly to a
        // branchless Cmov (cond != 0), avoiding the three-block diamond.
        // Floating-point or narrow selects keep the diamond below.
        let arms_gp = |v: &Value| match v {
            Value::Imm(_) => true,
            Value::Reg(r) => mir.vreg_class(*r) == RegClass::Gp,
        };
        let width = mir.vreg_width(dst0);
        if !mir.blocks[bid as usize].insts[i].keep_diamond
            && matches!(dst0, Reg::Virt(_))
            && mir.vreg_class(dst0) == RegClass::Gp
            && matches!(width, 4 | 8)
            && mir.vreg_class(cond0) == RegClass::Gp
            && arms_gp(&then0)
            && arms_gp(&else0)
        {
            let cond_width = mir.vreg_width(cond0);
            mir.blocks[bid as usize].insts[i].kind = MirInstKind::Cmov {
                dst: dst0,
                cond: Value::Reg(cond0),
                cond_width,
                then_: then0,
                else_: else0,
                width,
            };
            // There may be more Selects later in the same block.
            work.push_front(bid);
            continue;
        }
        let sel = mir.blocks[bid as usize].insts.remove(i);
        let (dst, cond, then_, else_) = match sel.kind {
            MirInstKind::Select {
                dst,
                cond,
                then_,
                else_,
            } => (dst, cond, then_, else_),
            _ => unreachable!(),
        };
        let span = sel.span.clone();
        let old_insts = std::mem::take(&mut mir.blocks[bid as usize].insts);
        // `sel` was removed from old_insts already; split remaining suffix.
        let mut suffix = Vec::new();
        let mut prefix = Vec::new();
        let mut it = old_insts.into_iter();
        for inst in it.by_ref().take(i) {
            prefix.push(inst);
        }
        suffix.extend(it);
        let old_term = mir.blocks[bid as usize].term.clone();
        mir.blocks[bid as usize].insts = prefix;

        let tid = mir.blocks.len() as u32;
        let fid = tid + 1;
        let jid = tid + 2;
        let width = mir.vreg_width(dst);
        let l1 = new_label(mir, "sel", tid);
        let l2 = new_label(mir, "sel", fid);
        let l3 = new_label(mir, "sel", jid);
        let mut tb = MirBlock::new(tid, format!("__sel_t_{}", tid), l1);
        tb.insts.push(MirInst::new(
            MirInstKind::Mov {
                dst,
                src: then_,
                width,
            },
            span.clone(),
        ));
        tb.term = MirTerm::Jmp(jid);
        let mut fb = MirBlock::new(fid, format!("__sel_f_{}", fid), l2);
        fb.insts.push(MirInst::new(
            MirInstKind::Mov {
                dst,
                src: else_,
                width,
            },
            span.clone(),
        ));
        fb.term = MirTerm::Jmp(jid);
        let mut jb = MirBlock::new(jid, format!("__sel_j_{}", jid), l3);
        jb.insts = suffix;
        jb.term = old_term;
        let cw = mir.vreg_width(cond);
        mir.blocks[bid as usize].term = MirTerm::Branch {
            cond,
            width: cw,
            t: tid,
            f: fid,
        };
        mir.blocks.push(tb);
        mir.blocks.push(fb);
        mir.blocks.push(jb);
        work.push_back(jid);
    }
}

fn emit_call_load_gp_bytes(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    dst: Reg,
    base: Reg,
    disp: i64,
    len: u8,
    span: &Span,
    group: u32,
) {
    if matches!(len, 1 | 2 | 4 | 8) {
        out.push(
            MirInst::new(
                MirInstKind::Load {
                    dst,
                    base,
                    index: None,
                    disp,
                    width: len,
                    signed: false,
                    volatile: false,
                },
                span.clone(),
            )
            .with_call_group(group),
        );
        return;
    }
    let mut off = 0i64;
    for w in [4u8, 2, 1] {
        if (len as i64) - off < w as i64 {
            continue;
        }
        if off == 0 {
            out.push(
                MirInst::new(
                    MirInstKind::Load {
                        dst,
                        base,
                        index: None,
                        disp,
                        width: w,
                        signed: false,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
        } else {
            let extra = mir.new_vreg(RegClass::Gp, 8, None);
            out.push(
                MirInst::new(
                    MirInstKind::Load {
                        dst: extra,
                        base,
                        index: None,
                        disp: disp + off,
                        width: w,
                        signed: false,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            if off > 0 {
                out.push(
                    MirInst::new(
                        MirInstKind::Shift {
                            op: ShiftOp::Shl,
                            dst: extra,
                            count: Value::Imm(off * 8),
                            width: 8,
                        },
                        span.clone(),
                    )
                    .with_call_group(group),
                );
            }
            out.push(
                MirInst::new(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst,
                        src: Value::Reg(extra),
                        width: 8,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
        }
        off += w as i64;
    }
}

fn emit_call_store_gp_bytes(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    src: Reg,
    base: Reg,
    disp: i64,
    len: u8,
    span: &Span,
    group: u32,
) {
    if matches!(len, 1 | 2 | 4 | 8) {
        out.push(
            MirInst::new(
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src: Value::Reg(src),
                    width: len,
                    volatile: false,
                },
                span.clone(),
            )
            .with_call_group(group),
        );
        return;
    }
    if len == 0 || len > 8 {
        return;
    }
    let tmp = mir.new_vreg(RegClass::Gp, 8, None);
    out.push(
        MirInst::new(
            MirInstKind::Mov {
                dst: tmp,
                src: Value::Reg(src),
                width: 8,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
    let mut off = 0i64;
    let mut rem = len;
    for w in [4u8, 2, 1] {
        if rem >= w {
            out.push(
                MirInst::new(
                    MirInstKind::Store {
                        base,
                        index: None,
                        disp: disp + off,
                        src: Value::Reg(tmp),
                        width: w,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            off += w as i64;
            rem -= w;
            if rem > 0 {
                out.push(
                    MirInst::new(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: tmp,
                            count: Value::Imm((w as i64) * 8),
                            width: 8,
                        },
                        span.clone(),
                    )
                    .with_call_group(group),
                );
            }
        }
    }
}

fn emit_call_store_mem_to_outgoing(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    base: Reg,
    src_disp: i64,
    out_off: i64,
    len: i64,
    span: &Span,
    group: u32,
) {
    let tmp = mir.new_vreg(RegClass::Gp, 8, None);
    let mut off = 0i64;
    let mut rem = len;
    for w in [8i64, 4, 2, 1] {
        while rem >= w {
            out.push(
                MirInst::new(
                    MirInstKind::Load {
                        dst: tmp,
                        base,
                        index: None,
                        disp: src_disp + off,
                        width: w as u8,
                        signed: false,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            out.push(
                MirInst::new(
                    MirInstKind::StoreOutgoing {
                        offset: out_off + off,
                        src: Value::Reg(tmp),
                        width: w as u8,
                        is_float: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            off += w;
            rem -= w;
        }
    }
}

fn emit_call_copy_mem_bytes(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    src_base: Reg,
    src_disp: i64,
    dst_base: Reg,
    dst_disp: i64,
    len: i64,
    span: &Span,
    group: u32,
) {
    let tmp = mir.new_vreg(RegClass::Gp, 8, None);
    let mut off = 0i64;
    let mut rem = len;
    for w in [8i64, 4, 2, 1] {
        while rem >= w {
            out.push(
                MirInst::new(
                    MirInstKind::Load {
                        dst: tmp,
                        base: src_base,
                        index: None,
                        disp: src_disp + off,
                        width: w as u8,
                        signed: false,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            out.push(
                MirInst::new(
                    MirInstKind::Store {
                        base: dst_base,
                        index: None,
                        disp: dst_disp + off,
                        src: Value::Reg(tmp),
                        width: w as u8,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            off += w;
            rem -= w;
        }
    }
}

fn emit_call_store_mem_to_base(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    src_base: Reg,
    src_disp: i64,
    dst_base: Reg,
    dst_disp: i64,
    len: i64,
    span: &Span,
    group: u32,
) {
    let tmp = mir.new_vreg(RegClass::Gp, 8, None);
    let mut off = 0i64;
    let mut rem = len;
    for w in [8i64, 4, 2, 1] {
        while rem >= w {
            out.push(
                MirInst::new(
                    MirInstKind::Load {
                        dst: tmp,
                        base: src_base,
                        index: None,
                        disp: src_disp + off,
                        width: w as u8,
                        signed: false,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            out.push(
                MirInst::new(
                    MirInstKind::Store {
                        base: dst_base,
                        index: None,
                        disp: dst_disp + off,
                        src: Value::Reg(tmp),
                        width: w as u8,
                        volatile: false,
                    },
                    span.clone(),
                )
                .with_call_group(group),
            );
            off += w;
            rem -= w;
        }
    }
}

fn emit_call_store_xmm_bytes(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    src: PhysReg,
    base: Reg,
    disp: i64,
    len: u8,
    span: &Span,
    group: u32,
) {
    if matches!(len, 4 | 8 | 16) {
        out.push(
            MirInst::new(
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src: Value::Reg(Reg::Phys(src)),
                    width: len,
                    volatile: false,
                },
                span.clone(),
            )
            .with_call_group(group),
        );
        return;
    }
    if len == 0 || len > 16 {
        return;
    }
    let slot = mir.new_stack_slot(16, 16, None);
    let tmp_base = mir.new_vreg(RegClass::Gp, 8, None);
    out.push(
        MirInst::new(
            MirInstKind::FrameAddr {
                dst: tmp_base,
                slot,
                addend: 0,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
    out.push(
        MirInst::new(
            MirInstKind::Store {
                base: tmp_base,
                index: None,
                disp: 0,
                src: Value::Reg(Reg::Phys(src)),
                width: 16,
                volatile: false,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
    emit_call_copy_mem_bytes(mir, out, tmp_base, 0, base, disp, len as i64, span, group);
}

fn emit_call_load_xmm_bytes(
    mir: &mut MirFunction,
    out: &mut Vec<MirInst>,
    dst: PhysReg,
    base: Reg,
    disp: i64,
    len: u8,
    span: &Span,
    group: u32,
) {
    if matches!(len, 4 | 8 | 16) {
        out.push(
            MirInst::new(
                MirInstKind::Load {
                    dst: Reg::Phys(dst),
                    base,
                    index: None,
                    disp,
                    width: len,
                    signed: false,
                    volatile: false,
                },
                span.clone(),
            )
            .with_call_group(group),
        );
        return;
    }
    if len == 0 || len > 16 {
        return;
    }
    let slot = mir.new_stack_slot(16, 16, None);
    let tmp_base = mir.new_vreg(RegClass::Gp, 8, None);
    out.push(
        MirInst::new(
            MirInstKind::FrameAddr {
                dst: tmp_base,
                slot,
                addend: 0,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
    let zero = mir.new_vreg(RegClass::Gp, 8, None);
    out.push(
        MirInst::new(
            MirInstKind::Mov {
                dst: zero,
                src: Value::Imm(0),
                width: 8,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
    for d in [0i64, 8] {
        out.push(
            MirInst::new(
                MirInstKind::Store {
                    base: tmp_base,
                    index: None,
                    disp: d,
                    src: Value::Reg(zero),
                    width: 8,
                    volatile: false,
                },
                span.clone(),
            )
            .with_call_group(group),
        );
    }
    emit_call_copy_mem_bytes(mir, out, base, disp, tmp_base, 0, len as i64, span, group);
    out.push(
        MirInst::new(
            MirInstKind::Load {
                dst: Reg::Phys(dst),
                base: tmp_base,
                index: None,
                disp: 0,
                width: 16,
                signed: false,
                volatile: false,
            },
            span.clone(),
        )
        .with_call_group(group),
    );
}

fn lower_calls(mir: &mut MirFunction) {
    let mut next_group = 0u32;
    for bid in 0..mir.blocks.len() {
        let mut out: Vec<MirInst> = Vec::new();
        let insts = std::mem::take(&mut mir.blocks[bid].insts);
        for inst in insts {
            match inst.kind {
                MirInstKind::CallRaw {
                    dst,
                    direct,
                    indirect,
                    args,
                    ret_ty,
                    is_variadic,
                } => {
                    let group = next_group;
                    next_group += 1;
                    let span = inst.span.clone();
                    let clobbers = call_clobber_phys();
                    let gp_regs = gp_arg_regs();
                    let ret_agg = aggregate_ty(&ret_ty) || is_128_ty(&ret_ty);
                    let needs_sret =
                        ret_agg && crate::codegen::x86_64::Codegen::needs_memory_return(&ret_ty);
                    let mut gp_i = 0usize;
                    let mut xmm_i = 0usize;
                    let mut stack_off = 0i64;
                    let mut arg_phys = Vec::new();
                    let mut setup = Vec::new();
                    let mut store_stack = Vec::new();
                    let mut dyn_cursor: Option<Reg> = None;
                    let mut dyn_reserve = 0i64;
                    if needs_sret {
                        if let Some(addr) = dst {
                            let p = PhysReg::gp(gp_regs[0]);
                            setup.push(
                                MirInst::new(
                                    MirInstKind::Mov {
                                        dst: Reg::Phys(p),
                                        src: Value::Reg(addr),
                                        width: 8,
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                            arg_phys.push(p);
                        }
                        gp_i = 1;
                    }
                    for (val, ty) in &args {
                        if aggregate_ty(ty) || is_128_ty(ty) {
                            let Value::Reg(addr) = val else { continue };
                            let size = ty.size() as i64;
                            let classes = crate::codegen::x86_64::Codegen::abi_classes(ty);
                            let force_mem =
                                crate::codegen::x86_64::Codegen::aggregate_forces_memory(
                                    &classes,
                                    gp_regs.len().saturating_sub(gp_i),
                                    8usize.saturating_sub(xmm_i),
                                );
                            if force_mem {
                                let align = ty.align().max(8) as i64;
                                let step = ((size + 7) / 8) * 8;
                                if is_variadic {
                                    let cur = match dyn_cursor {
                                        Some(c) => c,
                                        None => {
                                            let c = mir.new_vreg(RegClass::Gp, 8, None);
                                            setup.push(
                                                MirInst::new(
                                                    MirInstKind::Lea {
                                                        dst: c,
                                                        base: Reg::Phys(PhysReg::gp(4)),
                                                        index: None,
                                                        disp: 0,
                                                        width: 8,
                                                    },
                                                    span.clone(),
                                                )
                                                .with_call_group(group),
                                            );
                                            c
                                        },
                                    };
                                    let arg_base = if align > 8 {
                                        let t = mir.new_vreg(RegClass::Gp, 8, None);
                                        setup.push(
                                            MirInst::new(
                                                MirInstKind::Mov {
                                                    dst: t,
                                                    src: Value::Reg(cur),
                                                    width: 8,
                                                },
                                                span.clone(),
                                            )
                                            .with_call_group(group),
                                        );
                                        setup.push(
                                            MirInst::new(
                                                MirInstKind::Alu {
                                                    op: AluOp::Add,
                                                    dst: t,
                                                    src: Value::Imm(align - 1),
                                                    width: 8,
                                                },
                                                span.clone(),
                                            )
                                            .with_call_group(group),
                                        );
                                        setup.push(
                                            MirInst::new(
                                                MirInstKind::Alu {
                                                    op: AluOp::And,
                                                    dst: t,
                                                    src: Value::Imm(-align),
                                                    width: 8,
                                                },
                                                span.clone(),
                                            )
                                            .with_call_group(group),
                                        );
                                        t
                                    } else {
                                        cur
                                    };
                                    if size > 0 {
                                        emit_call_store_mem_to_base(
                                            mir, &mut setup, *addr, 0, arg_base, 0, size, &span,
                                            group,
                                        );
                                    }
                                    let next = mir.new_vreg(RegClass::Gp, 8, None);
                                    setup.push(
                                        MirInst::new(
                                            MirInstKind::Mov {
                                                dst: next,
                                                src: Value::Reg(arg_base),
                                                width: 8,
                                            },
                                            span.clone(),
                                        )
                                        .with_call_group(group),
                                    );
                                    setup.push(
                                        MirInst::new(
                                            MirInstKind::Alu {
                                                op: AluOp::Add,
                                                dst: next,
                                                src: Value::Imm(step),
                                                width: 8,
                                            },
                                            span.clone(),
                                        )
                                        .with_call_group(group),
                                    );
                                    dyn_cursor = Some(next);
                                    dyn_reserve += (align - 1) + step;
                                } else {
                                    stack_off = ((stack_off + align - 1) / align) * align;
                                    if size > 0 {
                                        emit_call_store_mem_to_outgoing(
                                            mir,
                                            &mut store_stack,
                                            *addr,
                                            0,
                                            stack_off,
                                            size,
                                            &span,
                                            group,
                                        );
                                    }
                                    stack_off += step;
                                }
                                continue;
                            }
                            let mut k = 0usize;
                            while k < classes.len() {
                                let disp = (k as i64) * 8;
                                let rem = (size - disp).clamp(0, 8) as u8;
                                if rem == 0 {
                                    k += 1;
                                    continue;
                                }
                                match classes[k] {
                                    AbiClass::Integer if gp_i < gp_regs.len() => {
                                        let p = PhysReg::gp(gp_regs[gp_i]);
                                        gp_i += 1;
                                        let tmp = mir.new_vreg(RegClass::Gp, 8, None);
                                        emit_call_load_gp_bytes(
                                            mir, &mut setup, tmp, *addr, disp, rem, &span, group,
                                        );
                                        setup.push(
                                            MirInst::new(
                                                MirInstKind::Mov {
                                                    dst: Reg::Phys(p),
                                                    src: Value::Reg(tmp),
                                                    width: 8,
                                                },
                                                span.clone(),
                                            )
                                            .with_call_group(group),
                                        );
                                        arg_phys.push(p);
                                        k += 1;
                                    },
                                    AbiClass::Sse if xmm_i < 8 => {
                                        let p = PhysReg::xmm(xmm_i as u8);
                                        xmm_i += 1;
                                        let mut up = 0usize;
                                        while k + 1 + up < classes.len()
                                            && classes[k + 1 + up] == AbiClass::SseUp
                                        {
                                            up += 1;
                                        }
                                        let total =
                                            (rem as i64 + (up as i64) * 8).min(size - disp).min(16)
                                                as u8;
                                        emit_call_load_xmm_bytes(
                                            mir, &mut setup, p, *addr, disp, total, &span, group,
                                        );
                                        arg_phys.push(p);
                                        k += 1 + up;
                                    },
                                    _ => {
                                        k += 1;
                                    },
                                }
                            }
                            continue;
                        }
                        let Some(sc) = scalar_of(ty) else { continue };
                        let mut reg_loc: Option<PhysReg> = None;
                        if sc.is_float {
                            if xmm_i < 8 {
                                reg_loc = Some(PhysReg::xmm(xmm_i as u8));
                                xmm_i += 1;
                            }
                        } else if gp_i < gp_regs.len() {
                            reg_loc = Some(PhysReg::gp(gp_regs[gp_i]));
                            gp_i += 1;
                        }
                        if let Some(p) = reg_loc {
                            arg_phys.push(p);
                            setup.push(
                                MirInst::new(
                                    MirInstKind::Mov {
                                        dst: Reg::Phys(p),
                                        src: val.clone(),
                                        width: if sc.is_float { sc.width } else { 8 },
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                        } else if is_variadic {
                            let cur = match dyn_cursor {
                                Some(c) => c,
                                None => {
                                    let c = mir.new_vreg(RegClass::Gp, 8, None);
                                    setup.push(
                                        MirInst::new(
                                            MirInstKind::Lea {
                                                dst: c,
                                                base: Reg::Phys(PhysReg::gp(4)),
                                                index: None,
                                                disp: 0,
                                                width: 8,
                                            },
                                            span.clone(),
                                        )
                                        .with_call_group(group),
                                    );
                                    c
                                },
                            };
                            setup.push(
                                MirInst::new(
                                    MirInstKind::Store {
                                        base: cur,
                                        index: None,
                                        disp: 0,
                                        src: val.clone(),
                                        width: if sc.is_float { sc.width } else { 8 },
                                        volatile: false,
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                            let next = mir.new_vreg(RegClass::Gp, 8, None);
                            setup.push(
                                MirInst::new(
                                    MirInstKind::Mov {
                                        dst: next,
                                        src: Value::Reg(cur),
                                        width: 8,
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                            setup.push(
                                MirInst::new(
                                    MirInstKind::Alu {
                                        op: AluOp::Add,
                                        dst: next,
                                        src: Value::Imm(8),
                                        width: 8,
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                            dyn_cursor = Some(next);
                            dyn_reserve += 8;
                        } else {
                            store_stack.push(
                                MirInst::new(
                                    MirInstKind::StoreOutgoing {
                                        offset: stack_off,
                                        src: val.clone(),
                                        width: if sc.is_float { sc.width } else { 8 },
                                        is_float: sc.is_float,
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                            stack_off += 8;
                        }
                    }
                    let stack_bytes = if dyn_cursor.is_some() {
                        ((dyn_reserve + 15) / 16) * 16
                    } else {
                        stack_off
                    };
                    out.extend(store_stack);
                    out.extend(setup);
                    let sse_vararg_count = if is_variadic {
                        let n = xmm_i.min(8) as u8;
                        out.push(
                            MirInst::new(
                                MirInstKind::Mov {
                                    dst: Reg::Phys(PhysReg::gp(0)),
                                    src: Value::Imm(n as i64),
                                    width: 4,
                                },
                                span.clone(),
                            )
                            .with_call_group(group),
                        );
                        n
                    } else {
                        0
                    };
                    let ret_scalar = scalar_of(&ret_ty);
                    let ret =
                        ret_scalar.map(
                            |sc| {
                                if sc.is_float {
                                    PhysReg::xmm(0)
                                } else {
                                    PhysReg::gp(0)
                                }
                            },
                        );
                    let ret_for_call = if ret_agg {
                        if needs_sret {
                            Some(PhysReg::gp(0))
                        } else {
                            None
                        }
                    } else {
                        ret
                    };
                    out.push(
                        MirInst::new(
                            MirInstKind::Call {
                                direct,
                                indirect,
                                args: arg_phys,
                                stack_bytes,
                                ret: ret_for_call,
                                clobbers,
                                sse_vararg_count,
                            },
                            span.clone(),
                        )
                        .with_call_group(group),
                    );
                    if matches!(ret_ty, Type::LongDouble) {
                        if let Some(dst_addr) = dst {
                            out.push(
                                MirInst::new(
                                    MirInstKind::X87StoreSt0 {
                                        dst: MemOperand::new(dst_addr, None, 0, 16, false),
                                    },
                                    span.clone(),
                                )
                                .with_call_group(group),
                            );
                        }
                    } else if matches!(
                        &ret_ty,
                        Type::Complex(c) if matches!(c.base, Type::LongDouble)
                    ) {
                        if let Some(dst_addr) = dst {
                            for disp in [0i64, 16] {
                                out.push(
                                    MirInst::new(
                                        MirInstKind::X87StoreSt0 {
                                            dst: MemOperand::new(dst_addr, None, disp, 16, false),
                                        },
                                        span.clone(),
                                    )
                                    .with_call_group(group),
                                );
                            }
                        }
                    } else if ret_agg && !needs_sret {
                        if let Some(dst_addr) = dst {
                            let classes = crate::codegen::x86_64::Codegen::abi_classes(&ret_ty);
                            let size = ret_ty.size() as i64;
                            let mut gp_i = 0usize;
                            let mut xmm_i = 0usize;
                            let gp_ret = [PhysReg::gp(0), PhysReg::gp(2)];
                            let xmm_ret = [PhysReg::xmm(0), PhysReg::xmm(1)];
                            let mut k = 0usize;
                            while k < classes.len() {
                                let disp = (k as i64) * 8;
                                let rem = (size - disp).clamp(0, 8) as u8;
                                if rem == 0 {
                                    k += 1;
                                    continue;
                                }
                                match classes[k] {
                                    AbiClass::Integer => {
                                        if let Some(&p) = gp_ret.get(gp_i) {
                                            gp_i += 1;
                                            emit_call_store_gp_bytes(
                                                mir,
                                                &mut out,
                                                Reg::Phys(p),
                                                dst_addr,
                                                disp,
                                                rem,
                                                &span,
                                                group,
                                            );
                                        }
                                        k += 1;
                                    },
                                    AbiClass::Sse => {
                                        if let Some(&p) = xmm_ret.get(xmm_i) {
                                            xmm_i += 1;
                                            let mut up = 0usize;
                                            while k + 1 + up < classes.len()
                                                && classes[k + 1 + up] == AbiClass::SseUp
                                            {
                                                up += 1;
                                            }
                                            let total = (rem as i64 + (up as i64) * 8)
                                                .min(size - disp)
                                                .min(16)
                                                as u8;
                                            emit_call_store_xmm_bytes(
                                                mir, &mut out, p, dst_addr, disp, total, &span,
                                                group,
                                            );
                                            k += 1 + up;
                                        } else {
                                            k += 1;
                                        }
                                    },
                                    _ => {
                                        k += 1;
                                    },
                                }
                            }
                        }
                    } else if let (Some(dst), Some(sc)) = (dst, ret_scalar) {
                        out.push(
                            MirInst::new(
                                MirInstKind::Mov {
                                    dst,
                                    src: Value::Reg(Reg::Phys(if sc.is_float {
                                        PhysReg::xmm(0)
                                    } else {
                                        PhysReg::gp(0)
                                    })),
                                    width: if sc.is_float { sc.width } else { 8 },
                                },
                                span.clone(),
                            )
                            .with_call_group(group),
                        );
                    }
                },
                _ => out.push(inst),
            }
        }
        mir.blocks[bid].insts = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Type;
    use crate::diagnostics::Span;

    fn sp() -> Span {
        Span::point("isel_test.c", 1, 1)
    }

    #[test]
    fn folds_single_use_lea_into_memory_operand() {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let base = f.new_vreg(RegClass::Gp, 8, None);
        let idx = f.new_vreg(RegClass::Gp, 8, None);
        let tmp = f.new_vreg(RegClass::Gp, 8, None);
        let dst = f.new_vreg(RegClass::Gp, 4, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::Lea {
                    dst: tmp,
                    base,
                    index: Some((idx, 4)),
                    disp: 8,
                    width: 8,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Load {
                    dst,
                    base: tmp,
                    index: None,
                    disp: 16,
                    width: 4,
                    signed: false,
                    volatile: false,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(dst)),
            ret_ty: Type::Int,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        fuse_address_ops(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
        match &f.blocks[0].insts[0].kind {
            MirInstKind::Load {
                base: b,
                index,
                disp,
                ..
            } => {
                assert_eq!(*b, base);
                assert_eq!(*index, Some((idx, 4)));
                assert_eq!(*disp, 24);
            },
            other => panic!("expected fused load, got {other:?}"),
        }
    }
    #[test]
    fn fuses_load_lea_store_into_mem_alu() {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let ptr = f.new_vreg(RegClass::Gp, 8, None);
        let tmp = f.new_vreg(RegClass::Gp, 4, None);
        let acc = f.new_vreg(RegClass::Gp, 4, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::Load {
                    dst: tmp,
                    base: ptr,
                    index: None,
                    disp: 0,
                    width: 4,
                    signed: true,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Lea {
                    dst: acc,
                    base: tmp,
                    index: None,
                    disp: 3,
                    width: 4,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Store {
                    base: ptr,
                    index: None,
                    disp: 0,
                    src: Value::Reg(acc),
                    width: 4,
                    volatile: false,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: None,
            ret_ty: Type::Void,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        fuse_mem_rmw(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
        assert!(matches!(
            &f.blocks[0].insts[0].kind,
            MirInstKind::MemAlu {
                op: AluOp::Add,
                src: Value::Imm(3),
                mem,
            } if mem.base == ptr && mem.disp == 0 && mem.width == 4
        ));
    }

    #[test]
    fn folds_multi_use_lea_into_block_consumers() {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let base = f.new_vreg(RegClass::Gp, 8, None);
        let idx = f.new_vreg(RegClass::Gp, 8, None);
        let tmp = f.new_vreg(RegClass::Gp, 8, None);
        let d1 = f.new_vreg(RegClass::Gp, 4, None);
        let d2 = f.new_vreg(RegClass::Gp, 4, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::Lea {
                    dst: tmp,
                    base,
                    index: Some((idx, 4)),
                    disp: 8,
                    width: 8,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Load {
                    dst: d1,
                    base: tmp,
                    index: None,
                    disp: 0,
                    width: 4,
                    signed: false,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Load {
                    dst: d2,
                    base: tmp,
                    index: None,
                    disp: 4,
                    width: 4,
                    signed: false,
                    volatile: false,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(d1)),
            ret_ty: Type::Int,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        let _ = d2;
        fuse_address_ops(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 2);
        for inst in &f.blocks[0].insts {
            match &inst.kind {
                MirInstKind::Load {
                    base: b,
                    index,
                    disp,
                    ..
                } => {
                    assert_eq!(*b, base);
                    assert_eq!(*index, Some((idx, 4)));
                    assert!(*disp == 8 || *disp == 12);
                },
                other => panic!("expected folded load, got {other:?}"),
            }
        }
    }

    #[test]
    fn select_lowers_to_cmov_for_gp() {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let cond = f.new_vreg(RegClass::Gp, 4, None);
        let a = f.new_vreg(RegClass::Gp, 4, None);
        let b = f.new_vreg(RegClass::Gp, 4, None);
        let dst = f.new_vreg(RegClass::Gp, 4, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![MirInst::new(
            MirInstKind::Select {
                dst,
                cond,
                then_: Value::Reg(a),
                else_: Value::Reg(b),
            },
            sp(),
        )];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(dst)),
            ret_ty: Type::Int,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        lower_selects(&mut f);
        assert_eq!(f.blocks.len(), 1, "GP select must not split the CFG");
        match &f.blocks[0].insts[0].kind {
            MirInstKind::Cmov {
                dst: d,
                cond: c,
                then_,
                else_,
                width,
                ..
            } => {
                assert_eq!(*d, dst);
                assert_eq!(*c, Value::Reg(cond));
                assert_eq!(*then_, Value::Reg(a));
                assert_eq!(*else_, Value::Reg(b));
                assert_eq!(*width, 4);
            },
            other => panic!("expected Cmov, got {other:?}"),
        }
    }

    #[test]
    fn select_keeps_diamond_for_xmm() {
        let mut f = MirFunction::new("t".to_string(), Type::Double, Vec::new(), false);
        let cond = f.new_vreg(RegClass::Gp, 4, None);
        let a = f.new_vreg(RegClass::Xmm, 8, None);
        let b = f.new_vreg(RegClass::Xmm, 8, None);
        let dst = f.new_vreg(RegClass::Xmm, 8, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![MirInst::new(
            MirInstKind::Select {
                dst,
                cond,
                then_: Value::Reg(a),
                else_: Value::Reg(b),
            },
            sp(),
        )];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(dst)),
            ret_ty: Type::Double,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        lower_selects(&mut f);
        assert_eq!(f.blocks.len(), 4, "XMM select must keep the diamond CFG");
        assert!(f.blocks.iter().all(|b| !b
            .insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Cmov { .. }))));
    }

    #[test]
    fn folds_mov_into_two_address_lea() {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let s = f.new_vreg(RegClass::Gp, 4, None);
        let d = f.new_vreg(RegClass::Gp, 4, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::Mov {
                    dst: d,
                    src: Value::Reg(s),
                    width: 4,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Lea {
                    dst: d,
                    base: d,
                    index: Some((d, 1)),
                    disp: 0,
                    width: 4,
                },
                sp(),
            ),
        ];
        f.blocks = vec![bb];
        f.entry = 0;
        fold_mov_lea_pairs(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
        match &f.blocks[0].insts[0].kind {
            MirInstKind::Lea {
                dst, base, index, ..
            } => {
                assert_eq!(*dst, d);
                assert_eq!(*base, s);
                assert_eq!(*index, Some((s, 1)));
            },
            other => panic!("expected folded Lea, got {other:?}"),
        }
    }

    #[test]
    fn folds_u32_mask_into_width4_and() {
        let mut f = MirFunction::new("t".to_string(), Type::Long, Vec::new(), false);
        let d = f.new_vreg(RegClass::Gp, 8, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![MirInst::new(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: d,
                src: Value::Imm(u32::MAX as i64),
                width: 8,
            },
            sp(),
        )];
        f.blocks = vec![bb];
        f.entry = 0;
        narrow_u32_and_masks(&mut f);
        assert!(matches!(
            f.blocks[0].insts[0].kind,
            MirInstKind::Alu {
                op: AluOp::And,
                width: 4,
                ..
            }
        ));
    }

    #[test]
    fn forwards_16byte_frame_store_load_and_drops_dead_store() {
        let mut f = MirFunction::new("t".to_string(), Type::Void, Vec::new(), false);
        let slot = f.new_stack_slot(16, 16, Some("vec_tmp".into()));
        let a = f.new_vreg(RegClass::Gp, 8, None);
        let b = f.new_vreg(RegClass::Gp, 8, None);
        let v0 = f.new_vreg(RegClass::Xmm, 16, None);
        let v1 = f.new_vreg(RegClass::Xmm, 16, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::FrameAddr {
                    dst: a,
                    slot,
                    addend: 0,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Store {
                    base: a,
                    index: None,
                    disp: 0,
                    src: Value::Reg(v0),
                    width: 16,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::FrameAddr {
                    dst: b,
                    slot,
                    addend: 0,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Load {
                    dst: v1,
                    base: b,
                    index: None,
                    disp: 0,
                    width: 16,
                    signed: false,
                    volatile: false,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(v1)),
            ret_ty: Type::Void,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        assert!(optimize_frame_memory(&mut f, false));
        let insts = &f.blocks[0].insts;
        assert!(
            insts.iter().any(|i| matches!(
                i.kind,
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(s),
                    width: 16
                } if dst == v1 && s == v0
            )),
            "expected forwarded 16-byte mov: {insts:?}"
        );
        assert!(
            !insts
                .iter()
                .any(|i| matches!(i.kind, MirInstKind::Load { .. })),
            "all loads from the dead slot should be forwarded: {insts:?}"
        );
        assert!(
            insts.iter().any(|i| matches!(i.kind, MirInstKind::Nop)),
            "store into a slot with no remaining loads must be removed: {insts:?}"
        );
    }

    #[test]
    fn does_not_forward_or_drop_escaped_slot() {
        let mut f = MirFunction::new("t".to_string(), Type::Void, Vec::new(), false);
        let slot = f.new_stack_slot(16, 16, Some("escaped".into()));
        let a = f.new_vreg(RegClass::Gp, 8, None);
        let b = f.new_vreg(RegClass::Gp, 8, None);
        let p = f.new_vreg(RegClass::Gp, 8, None);
        let v0 = f.new_vreg(RegClass::Xmm, 16, None);
        let v1 = f.new_vreg(RegClass::Xmm, 16, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::FrameAddr {
                    dst: a,
                    slot,
                    addend: 0,
                },
                sp(),
            ),
            // Pass the frame address as a stored value: the slot escapes.
            MirInst::new(
                MirInstKind::Store {
                    base: p,
                    index: None,
                    disp: 0,
                    src: Value::Reg(a),
                    width: 8,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Store {
                    base: a,
                    index: None,
                    disp: 0,
                    src: Value::Reg(v0),
                    width: 16,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::FrameAddr {
                    dst: b,
                    slot,
                    addend: 0,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Load {
                    dst: v1,
                    base: b,
                    index: None,
                    disp: 0,
                    width: 16,
                    signed: false,
                    volatile: false,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(v1)),
            ret_ty: Type::Void,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        assert!(!optimize_frame_memory(&mut f, false));
        let insts = &f.blocks[0].insts;
        assert!(insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Load { .. })));
        assert_eq!(
            insts
                .iter()
                .filter(|i| matches!(i.kind, MirInstKind::Store { width: 16, .. }))
                .count(),
            1
        );
    }

    #[test]
    fn atomic_slot_use_keeps_frame_stores() {
        let mut f = MirFunction::new("t".to_string(), Type::Void, Vec::new(), false);
        let slot = f.new_stack_slot(8, 8, Some("atom".into()));
        let other = f.new_stack_slot(8, 8, Some("rhs".into()));
        let a = f.new_vreg(RegClass::Gp, 8, None);
        let v = f.new_vreg(RegClass::Gp, 8, None);
        let dst = f.new_vreg(RegClass::Gp, 8, None);
        let mut bb = MirBlock::new(0, "entry".into(), ".L0".into());
        bb.insts = vec![
            MirInst::new(
                MirInstKind::FrameAddr {
                    dst: a,
                    slot,
                    addend: 0,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::Store {
                    base: a,
                    index: None,
                    disp: 0,
                    src: Value::Reg(v),
                    width: 8,
                    volatile: false,
                },
                sp(),
            ),
            MirInst::new(
                MirInstKind::AtomicRmw {
                    op: AtomicRmwOp::Add,
                    dst,
                    addr_slot: slot,
                    rhs_slot: other,
                    width: 8,
                },
                sp(),
            ),
        ];
        bb.term = MirTerm::Ret {
            val: Some(Value::Reg(dst)),
            ret_ty: Type::Void,
        };
        f.blocks = vec![bb];
        f.entry = 0;
        assert!(!optimize_frame_memory(&mut f, false));
        assert!(f.blocks[0]
            .insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Store { .. })));
    }
}
