// src/codegen/x86_64/mir/inline.rs - selective MIR-level function inlining.
//
// The AST inliner has its own node budget and deliberately stops before many
// tiny helper calls remain.  Those calls are cheap to inline at machine level
// but expensive to keep: each one still needs argument moves, a call window
// and a return copy.  This pass runs after lowering and before isel, when the
// call is still a `CallRaw` and no physical registers / call groups exist yet.
//
// Safety comes from a bounded candidate set: no calls, no variadics, no
// indirect jumps, register-passed scalar parameters only, a block/instruction
// cap and a hard MIR cost model.  Multi-block callees are supported because
// lowering already expands SSA phis into explicit `__edge_*` blocks with Mov
// copies; stack slots are renumbered into fresh caller slots and callee debug
// facts are dropped instead of being mis-attributed.  The callee is lowered
// through the same SSA/MIR front end as a normal MIR function; anything the
// front end rejects simply keeps its call site.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::ast::{Decl, FuncDecl, Program, Type};
use crate::codegen::x86_64::codegen::Codegen;

use super::emit::lower_mir_for_inline;
use super::ir::*;
use super::lower::ProgramSigs;

thread_local! {
    static LOWERED_CALLEES: RefCell<HashMap<String, Option<(Rc<MirFunction>, usize)>>> =
        RefCell::new(HashMap::new());
}

/// `prepare_tu` clears this before each translation unit; a helper lowered for
/// one caller is then reused by every later caller in the same TU.
pub(crate) fn clear_cache() {
    LOWERED_CALLEES.with(|cache| cache.borrow_mut().clear());
}

pub(crate) fn enabled() -> bool {
    matches!(
        std::env::var("DCC_MIR_INLINE").ok().as_deref(),
        Some("1") | Some("true") | Some("on")
    )
}

fn cost_limit() -> usize {
    std::env::var("DCC_MIR_INLINE_COST")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(96)
}

/// Total expanded MIR instruction budget per caller function.  Guards against
/// many distinct tiny callees each passing the per-symbol limit and together
/// bloating one function (and its isel/RA/frame time).
fn total_cost_limit() -> usize {
    std::env::var("DCC_MIR_INLINE_TOTAL_COST")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(512)
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn find_func<'a>(prog: &'a Program, name: &str) -> Option<&'a FuncDecl> {
    prog.decls.iter().find_map(|decl| match decl {
        Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
        _ => None,
    })
}

fn candidate(callee: &MirFunction) -> Option<usize> {
    if callee.is_variadic || callee.is_noreturn {
        return None;
    }
    // Every parameter must arrive from a register ABI slot.  Stack-passed
    // scalars lower to `Load [r13+off]` and aggregate params lower to stores,
    // neither of which can be spliced into a caller's frame; `param_movs`
    // returns `None` for those shapes.
    param_movs(callee)?;
    const MAX_BLOCKS: usize = 16;
    const MAX_INSTS: usize = 48;
    let mut insts = 0usize;
    let mut blocks = 0usize;
    for bb in &callee.blocks {
        blocks += 1;
        if blocks > MAX_BLOCKS {
            return None;
        }
        if matches!(bb.term, MirTerm::IndirectJump { .. }) {
            return None;
        }
        for inst in &bb.insts {
            if matches!(
                inst.kind,
                MirInstKind::CallRaw { .. }
                    | MirInstKind::Call { .. }
                    | MirInstKind::StoreOutgoing { .. }
                    | MirInstKind::SpillLoad { .. }
                    | MirInstKind::SpillStore { .. }
            ) {
                return None;
            }
            insts += 1;
        }
    }
    if insts > MAX_INSTS {
        return None;
    }
    // Multi-block callees already carry explicit edge blocks with Mov copies
    // for SSA phis (lowering emits `__edge_*`), so cloning blocks and remapping
    // their terminators handles CFG, phi/edge copies, loops, memory access and
    // stack locals uniformly.
    Some(insts + blocks * 2 + 4)
}

fn replace_value_reg(value: &mut Value, map: &HashMap<Reg, Reg>) {
    if let Value::Reg(r) = value {
        if let Some(&new) = map.get(r) {
            *r = new;
        }
    }
}

/// Shift every stack-slot reference in a cloned callee instruction into the
/// caller's slot namespace.
fn remap_slot_in_inst(inst: &mut MirInst, base: u32) {
    if base == 0 {
        return;
    }
    match &mut inst.kind {
        MirInstKind::FrameAddr { slot, .. }
        | MirInstKind::SpillLoad { slot, .. }
        | MirInstKind::SpillStore { slot, .. } => *slot += base,
        _ => {},
    }
    if let Some(RematKind::FrameAddr { slot, .. }) = inst.remat.as_mut() {
        *slot += base;
    }
}

/// Entry code produced by `lower_function` copies each scalar parameter out of
/// its ABI physical register.  Inlined calls supply the value directly, so
/// those copies are dropped from the cloned body.
fn param_movs(callee: &MirFunction) -> Option<Vec<usize>> {
    let mut found = Vec::new();
    let bb = callee.blocks.get(callee.entry as usize)?;
    for (idx, inst) in bb.insts.iter().enumerate() {
        if found.len() == callee.params.len() {
            break;
        }
        if matches!(
            inst.kind,
            MirInstKind::Mov {
                dst: Reg::Virt(_),
                src: Value::Reg(Reg::Phys(_)),
                ..
            }
        ) {
            found.push(idx);
        }
    }
    if found.len() == callee.params.len() {
        Some(found)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn inline_one(
    mir: &mut MirFunction,
    callee: &MirFunction,
    bid: usize,
    pos: usize,
    seq: usize,
) -> bool {
    let (dst, args, ret_ty, call_span) = {
        let inst = &mir.blocks[bid].insts[pos];
        match &inst.kind {
            MirInstKind::CallRaw {
                dst,
                args,
                ret_ty,
                is_variadic: false,
                ..
            } => (*dst, args.clone(), ret_ty.clone(), inst.span.clone()),
            _ => return false,
        }
    };
    let Some(old_param_movs) = param_movs(callee) else {
        return false;
    };
    if args.len() != callee.params.len() {
        return false;
    }

    let entry_bb = &callee.blocks[callee.entry as usize];
    let mut param_regs: HashMap<Reg, Reg> = HashMap::new();
    let mut prefix_extra = Vec::new();
    for (i, &idx) in old_param_movs.iter().enumerate() {
        let old_dst = match entry_bb.insts[idx].kind {
            MirInstKind::Mov {
                dst: Reg::Virt(v), ..
            } => Reg::Virt(v),
            _ => return false,
        };
        let info = &callee.vregs[old_dst.virt().unwrap() as usize];
        // Always materialise the argument into a fresh caller vreg: the callee
        // may write its parameter vreg (bool normalisation, address-taken
        // parameter spill, edge copies) and must never clobber the caller's
        // argument register.
        let tmp = mir.new_vreg(info.class, info.width, Some(callee.params[i].clone()));
        prefix_extra.push(MirInst::new(
            MirInstKind::Mov {
                dst: tmp,
                src: args[i].0.clone(),
                width: info.width.max(4),
            },
            call_span.clone(),
        ));
        param_regs.insert(old_dst, tmp);
    }

    let mut vmap: HashMap<Reg, Reg> = HashMap::new();
    for (v, info) in callee.vregs.iter().enumerate() {
        let old = Reg::Virt(v as u32);
        let new = if let Some(&target) = param_regs.get(&old) {
            target
        } else {
            mir.new_vreg(info.class, info.width, info.ty.clone())
        };
        vmap.insert(old, new);
    }

    // Stack slots of the callee become fresh slots in the caller frame; frame
    // layout, spills and DWARF facts are computed on the combined function
    // after inlining.  Callee debug_slots/debug_vars are intentionally dropped
    // (no DW_TAG_inlined_subroutine is emitted, so registering them would
    // point at the wrong scope/offset).
    let slot_base = mir.stack_slots.len() as u32;
    mir.stack_slots.extend(callee.stack_slots.iter().cloned());

    let ret_width = dst.map(|r| mir.vreg_width(r)).unwrap_or(8);
    // Split the caller block in place instead of cloning prefix+suffix into
    // new vectors: the prefix stays in the block even when several calls in
    // the same block are inlined in sequence.
    let mut prefix = std::mem::take(&mut mir.blocks[bid].insts);
    let suffix = prefix.split_off(pos + 1);
    prefix.pop(); // consume the original CallRaw
    let old_term = mir.blocks[bid].term.clone();
    prefix.extend(prefix_extra);

    let cont_id = mir.blocks.len() as u32;
    let block_map: HashMap<u32, u32> = callee
        .blocks
        .iter()
        .enumerate()
        .map(|(i, _)| (callee.blocks[i].id, cont_id + 1 + i as u32))
        .collect();

    mir.blocks[bid].insts = prefix;
    // Enter the lowered callee body (mapped to `cont_id + 1 + entry`), not
    // the continuation: the callee's `Ret` will jump to `cont_id` itself.
    let callee_entry_id = callee.blocks[callee.entry as usize].id;
    let callee_entry_new = block_map
        .get(&callee_entry_id)
        .copied()
        .unwrap_or(cont_id + 1);
    mir.blocks[bid].term = MirTerm::Jmp(callee_entry_new);

    let mut cont = MirBlock::new(
        cont_id,
        format!("__mir_inline_cont_{}", seq),
        format!(".Lmir_{}_inl{}_cont", sanitize(&mir.name), seq),
    );
    cont.insts = suffix;
    cont.term = old_term;
    mir.blocks.push(cont);

    for (i, cb) in callee.blocks.iter().enumerate() {
        let mut nb = MirBlock::new(
            cont_id + 1 + i as u32,
            format!("{}__inl{}_{}", cb.name, seq, i),
            format!(".Lmir_{}_inl{}_{}", sanitize(&mir.name), seq, i),
        );
        for (j, inst) in cb.insts.iter().enumerate() {
            if cb.id == callee.entry && old_param_movs.contains(&j) {
                continue;
            }
            let mut ni = inst.clone();
            // Simultaneous substitution: look each register up once in the
            // original map instead of applying per-entry rewrites, which would
            // chain whenever a fresh caller vreg index also appears as a callee
            // vreg key (HashMap iteration order would then leak into output).
            map_regs_in_kind(&mut ni.kind, &mut |r| {
                if let Some(&new) = vmap.get(r) {
                    *r = new;
                }
            });
            remap_slot_in_inst(&mut ni, slot_base);
            nb.insts.push(ni);
        }
        nb.term = match &cb.term {
            MirTerm::Jmp(t) => MirTerm::Jmp(*block_map.get(t).unwrap_or(t)),
            MirTerm::Branch { cond, width, t, f } => {
                let mut c = *cond;
                if let Some(&new) = vmap.get(&c) {
                    c = new;
                }
                MirTerm::Branch {
                    cond: c,
                    width: *width,
                    t: *block_map.get(t).unwrap_or(t),
                    f: *block_map.get(f).unwrap_or(f),
                }
            },
            MirTerm::IndirectJump {
                target,
                mem: _,
                targets,
            } => {
                let mut t = *target;
                if let Some(&new) = vmap.get(&t) {
                    t = new;
                }
                MirTerm::IndirectJump {
                    target: t,
                    // MIR splice inlining only runs pre-RA, where no folded
                    // memory dispatch exists yet.
                    mem: None,
                    targets: targets
                        .iter()
                        .map(|b| *block_map.get(b).unwrap_or(b))
                        .collect(),
                }
            },
            MirTerm::Ret { val, .. } => {
                let mut v = val.clone();
                if let Some(v) = &mut v {
                    replace_value_reg(v, &vmap);
                }
                if let (Some(d), Some(v)) = (dst, v) {
                    nb.insts.push(MirInst::new(
                        MirInstKind::Mov {
                            dst: d,
                            src: v,
                            width: ret_width,
                        },
                        call_span.clone(),
                    ));
                }
                MirTerm::Jmp(cont_id)
            },
            MirTerm::Unreachable => MirTerm::Unreachable,
        };
        mir.blocks.push(nb);
    }
    let _ = ret_ty;
    true
}

/// Inline small direct calls in `mir`.  The cost model is
/// `callee_mir_cost * call_sites <= DCC_MIR_INLINE_COST`, so a hot tiny helper
/// can be inlined more aggressively than a large one called once.  A per-caller
/// total budget (`DCC_MIR_INLINE_TOTAL_COST`) and the MIR stage wall-clock
/// budget bound worst-case compile time.
pub(crate) fn selectively_inline(
    mir: &mut MirFunction,
    cg: &Codegen,
    prog: &Program,
    sigs: &Arc<ProgramSigs>,
    t_start: std::time::Instant,
) {
    if !enabled() {
        return;
    }
    // Weight call sites by block hotness (loop nesting) so the shared total
    // budget is spent on hot callees first instead of alphabetically.
    let block_weights = super::regalloc::compute_block_weights(mir);
    let mut freq: HashMap<String, (usize, f64)> = HashMap::new();
    for (bid, bb) in mir.blocks.iter().enumerate() {
        let bw = block_weights.get(bid).copied().unwrap_or(1.0);
        for inst in &bb.insts {
            if let MirInstKind::CallRaw {
                direct: Some(name), ..
            } = &inst.kind
            {
                let e = freq.entry(name.clone()).or_insert((0, 0.0));
                e.0 += 1;
                e.1 += bw;
            }
        }
    }
    let limit = cost_limit();
    let total_limit = total_cost_limit();
    let mut total_spent = 0usize;
    let mut names: Vec<String> = freq.keys().cloned().collect();
    names.sort_by(|a, b| {
        let wa = freq[a].1;
        let wb = freq[b].1;
        wb.total_cmp(&wa).then_with(|| a.cmp(b))
    });
    for name in names {
        if super::emit::mir_budget_exceeded(t_start) {
            break;
        }
        if name == mir.name {
            continue;
        }
        let Some(f) = find_func(prog, &name) else {
            continue;
        };
        if f.is_noinline {
            continue;
        }
        // Cheap AST prefilter before cloning/lowering: a huge source body can
        // never pass the MIR instruction cap and would only inflate compile
        // time and the per-TU callee cache.
        if f.body
            .as_ref()
            .is_none_or(|b| b.items.len() > 64 || b.span.len > 4096)
        {
            continue;
        }
        let lowered = LOWERED_CALLEES.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some(v) = cache.get(&name) {
                v.clone()
            } else {
                // Only cache callees that actually pass the candidate cap;
                // caching rejected large functions was the main RSS spike.
                let v = lower_mir_for_inline(cg, f, sigs)
                    .map(Rc::new)
                    .and_then(|m| candidate(&m).map(|cost| (m, cost)));
                cache.insert(name.clone(), v.clone());
                v
            }
        });
        let Some((callee_rc, cost)) = lowered else {
            continue;
        };
        let callee = callee_rc.as_ref();
        let call_count = freq[&name].0;
        let projected = cost.saturating_mul(call_count);
        if projected > limit || total_spent.saturating_add(projected) > total_limit {
            continue;
        }
        let original_blocks = mir.blocks.len();
        let mut inlined_here = 0usize;
        for bid in (0..original_blocks).rev() {
            if super::emit::mir_budget_exceeded(t_start) {
                break;
            }
            let positions: Vec<usize> = mir.blocks[bid]
                .insts
                .iter()
                .enumerate()
                .filter_map(|(i, inst)| match &inst.kind {
                    MirInstKind::CallRaw {
                        direct: Some(n), ..
                    } if n == &name => Some(i),
                    _ => None,
                })
                .collect();
            for pos in positions.into_iter().rev() {
                let seq = mir.blocks.len();
                if inline_one(mir, callee, bid, pos, seq) {
                    inlined_here += 1;
                }
            }
        }
        total_spent = total_spent.saturating_add(cost.saturating_mul(inlined_here));
    }
}
