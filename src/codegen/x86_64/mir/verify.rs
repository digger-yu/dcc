// src/codegen/x86_64/mir/verify.rs - lightweight MIR verifier.
//
// Inspired by LLVM's `-verify-machineinstrs`: checks structural invariants
// after lowering/instruction selection/register allocation/frame lowering.
// It intentionally works on the compact dcc MIR representation instead of a
// full MachineOperand list, but it is driven by the same `inst_uses_defs`
// single source of truth used by the allocator.

use super::ir::*;
use super::regalloc::inst_uses_defs;
use std::collections::HashSet;

fn valid_reg(mir: &MirFunction, r: Reg) -> Result<(), String> {
    match r {
        Reg::Virt(v) => {
            if (v as usize) < mir.vregs.len() {
                Ok(())
            } else {
                Err(format!("virtual register %{} out of range (vregs={})", v, mir.vregs.len()))
            }
        },
        Reg::Phys(p) => match p.class {
            RegClass::Gp => {
                if p.num < 16 {
                    Ok(())
                } else {
                    Err(format!("bad physical GP register {}", p.num))
                }
            },
            RegClass::Xmm => {
                if p.num < 16 {
                    Ok(())
                } else {
                    Err(format!("bad physical XMM register {}", p.num))
                }
            },
        },
    }
}

fn check_value(mir: &MirFunction, v: &Value) -> Result<(), String> {
    if let Value::Reg(r) = v {
        valid_reg(mir, *r)?;
    }
    Ok(())
}

fn check_mem(mir: &MirFunction, m: &MemOperand, after_ra: bool) -> Result<(), String> {
    if m.sym.is_none() && mir.vreg_class(m.base) != RegClass::Gp {
        return Err("memory operand base is not a GP register".to_string());
    }
    if m.sym.is_some()
        && (m.disp < i32::MIN as i64 || m.disp > i32::MAX as i64)
    {
        return Err("symbol memory displacement does not fit i32".to_string());
    }
    if let Some((idx, scale)) = m.index {
        if mir.vreg_class(idx) != RegClass::Gp {
            return Err("memory operand index is not a GP register".to_string());
        }
        if after_ra && matches!(idx, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4) {
            return Err("memory operand uses %rsp as SIB index".to_string());
        }
        if !matches!(scale, 1 | 2 | 4 | 8) {
            return Err(format!("invalid SIB scale {}", scale));
        }
    }
    if !matches!(m.width, 1 | 2 | 4 | 8 | 16) {
        return Err(format!("invalid memory operand width {}", m.width));
    }
    Ok(())
}

fn validate_slots(mir: &MirFunction) -> Result<(), String> {
    for (i, slot) in mir.stack_slots.iter().enumerate() {
        if slot.size <= 0 {
            return Err(format!("stack slot {} has non-positive size {}", i, slot.size));
        }
        if slot.align == 0 || !slot.align.is_power_of_two() {
            return Err(format!("stack slot {} has invalid alignment {}", i, slot.align));
        }
    }
    Ok(())
}

fn reachable_blocks(mir: &MirFunction) -> Vec<bool> {
    let n = mir.blocks.len();
    let mut seen = vec![false; n];
    let mut stack = vec![mir.entry];
    while let Some(b) = stack.pop() {
        let bi = b as usize;
        if bi >= n || seen[bi] {
            continue;
        }
        seen[bi] = true;
        match &mir.blocks[bi].term {
            MirTerm::Jmp(t) => stack.push(*t),
            MirTerm::Branch { t, f, .. } => {
                stack.push(*t);
                stack.push(*f);
            },
            MirTerm::IndirectJump { targets, .. } => stack.extend(targets.iter().copied()),
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
    }
    seen
}

fn bit_get(bits: &[u64], idx: u32) -> bool {
    let w = (idx as usize) / 64;
    bits.get(w)
        .is_some_and(|v| (v & (1u64 << ((idx as usize) % 64))) != 0)
}

fn bit_set(bits: &mut [u64], idx: u32) {
    let w = (idx as usize) / 64;
    if let Some(v) = bits.get_mut(w) {
        *v |= 1u64 << ((idx as usize) % 64);
    }
}

/// Check that every virtual register use is definitely defined on all paths
/// from the entry block.  This catches operand-descriptor omissions and
/// malformed hand-written MIR tests without requiring strict SSA form (MIR
/// deliberately permits multi-definition phi copies).
fn check_virtual_def_use(mir: &MirFunction) -> Result<(), String> {
    let nblocks = mir.blocks.len();
    let nregs = mir.vregs.len();
    if nregs == 0 || nblocks == 0 {
        return Ok(());
    }
    let words = nregs.div_ceil(64);
    let reach = reachable_blocks(mir);
    let mut succs: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    for (bid, bb) in mir.blocks.iter().enumerate() {
        succs[bid] = mir.succs(bb.id);
        for &s in &succs[bid] {
            if (s as usize) < nblocks {
                preds[s as usize].push(bb.id);
            }
        }
    }
    // Optimistic "definitely defined" dataflow.  Non-entry blocks start at
    // top (all bits set); the meet is intersection at merges.
    let top = if words == 0 { Vec::new() } else { vec![u64::MAX; words] };
    let empty = vec![0u64; words];
    let mut in_def = vec![top.clone(); nblocks];
    for (bid, b) in in_def.iter_mut().enumerate() {
        if !reach[bid] || bid == mir.entry as usize {
            *b = empty.clone();
        }
    }
    let mut out_def = in_def.clone();
    for _ in 0..(nblocks + 2) {
        let mut changed = false;
        for bid in 0..nblocks {
            if !reach[bid] {
                out_def[bid] = empty.clone();
                continue;
            }
            if bid != mir.entry as usize {
                let mut new_in = top.clone();
                let mut any = false;
                for &p in &preds[bid] {
                    if !reach[p as usize] {
                        continue;
                    }
                    any = true;
                    for w in 0..words {
                        new_in[w] &= out_def[p as usize][w];
                    }
                }
                if !any {
                    new_in = empty.clone();
                }
                if new_in != in_def[bid] {
                    in_def[bid] = new_in;
                    changed = true;
                }
            }
            let mut cur = in_def[bid].clone();
            let bb = &mir.blocks[bid];
            for inst in &bb.insts {
                let mut defs = Vec::new();
                super::regalloc::visit_inst_uses_defs(
                    &inst.kind,
                    |_| {},
                    |r| {
                        if let Reg::Virt(v) = r {
                            defs.push(v);
                        }
                    },
                );
                for v in defs {
                    bit_set(&mut cur, v);
                }
            }
            if cur != out_def[bid] {
                out_def[bid] = cur;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for bid in 0..nblocks {
        if !reach[bid] {
            continue;
        }
        let mut cur = in_def[bid].clone();
        let bb = &mir.blocks[bid];
        for (iidx, inst) in bb.insts.iter().enumerate() {
            let mut uses = Vec::new();
            let mut defs = Vec::new();
            super::regalloc::visit_inst_uses_defs(
                &inst.kind,
                |r| {
                    if let Reg::Virt(v) = r {
                        uses.push(v);
                    }
                },
                |r| {
                    if let Reg::Virt(v) = r {
                        defs.push(v);
                    }
                },
            );
            for v in uses {
                if !bit_get(&cur, v) {
                    return Err(format!(
                        "block {} inst {} uses virtual %{} before a dominating definition",
                        bid, iidx, v
                    ));
                }
            }
            for v in defs {
                bit_set(&mut cur, v);
            }
        }
        let mut term_uses = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut term_uses);
        for v in term_uses {
            if let Reg::Virt(id) = v {
                if !bit_get(&cur, id) {
                    return Err(format!(
                        "block {} terminator uses virtual %{} before a dominating definition",
                        bid, id
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn check(mir: &MirFunction, phase: &str) -> Result<(), String> {
    let mut ids: HashSet<u32> = HashSet::new();
    for (i, bb) in mir.blocks.iter().enumerate() {
        if bb.id as usize != i {
            return Err(format!("block id {} is not its index {}", bb.id, i));
        }
        if !ids.insert(bb.id) {
            return Err(format!("duplicate block id {}", bb.id));
        }
    }
    if (mir.entry as usize) >= mir.blocks.len() {
        return Err(format!("entry block {} out of range", mir.entry));
    }
    for (i, v) in mir.vregs.iter().enumerate() {
        let expected = RegWidthClass::from_class_width(v.class, v.width);
        if v.reg_class != expected {
            return Err(format!(
                "vreg %{} reg_class {:?} mismatches class/width {:?}/{}",
                i, v.reg_class, v.class, v.width
            ));
        }
        if v.width == 0 {
            return Err(format!("vreg %{} has zero width", i));
        }
    }
    validate_slots(mir)?;
    let after_ra = phase == "frame";
    if !after_ra {
        check_virtual_def_use(mir)?;
    }
    if after_ra {
        // Nothing may still reference an unallocated virtual register once
        // register allocation has run.
        for (bid, bb) in mir.blocks.iter().enumerate() {
            for inst in &bb.insts {
                let (u, d) = inst_uses_defs(mir, inst);
                for r in u.into_iter().chain(d) {
                    if let Reg::Virt(v) = r {
                        return Err(format!(
                            "block {} still references virtual %{} after RA",
                            bid, v
                        ));
                    }
                }
                if let MirInstKind::FrameAddr { slot, .. } = &inst.kind {
                    if (*slot as usize) >= mir.stack_slots.len() {
                        return Err(format!(
                            "block {} FrameAddr references stack slot {} (slots={})",
                            bid,
                            slot,
                            mir.stack_slots.len()
                        ));
                    }
                }
                if let Some(RematKind::FrameAddr { slot, .. }) = &inst.remat {
                    if (*slot as usize) >= mir.stack_slots.len() {
                        return Err(format!(
                            "block {} remat FrameAddr references stack slot {} (slots={})",
                            bid,
                            slot,
                            mir.stack_slots.len()
                        ));
                    }
                }
                if let Some(m) = inst.kind.mem_operand() {
                    check_mem(mir, &m, after_ra)?;
                }
            }
            match &bb.term {
                MirTerm::Jmp(t) => {
                    if (*t as usize) >= mir.blocks.len() {
                        return Err(format!("block {} jumps to invalid block {}", bid, t));
                    }
                },
                MirTerm::Branch { cond, t, f, .. } => {
                    valid_reg(mir, *cond)?;
                    if (*t as usize) >= mir.blocks.len() || (*f as usize) >= mir.blocks.len() {
                        return Err(format!("block {} branch has invalid target", bid));
                    }
                },
                MirTerm::Ret { val, .. } => {
                    if let Some(v) = val {
                        check_value(mir, v)?;
                    }
                },
                MirTerm::Unreachable => {},
                MirTerm::IndirectJump {
                    target,
                    mem: Some(m),
                    targets,
                } => {
                    valid_reg(mir, *target)?;
                    check_mem(mir, m, after_ra)?;
                    for t in targets {
                        if (*t as usize) >= mir.blocks.len() {
                            return Err(format!("block {} dispatch has invalid target {}", bid, t));
                        }
                    }
                },
                MirTerm::IndirectJump {
                    target,
                    mem: None,
                    targets,
                } => {
                    valid_reg(mir, *target)?;
                    for t in targets {
                        if (*t as usize) >= mir.blocks.len() {
                            return Err(format!("block {} dispatch has invalid target {}", bid, t));
                        }
                    }
                },
            }
        }
        for (v, info) in mir.vregs.iter().enumerate() {
            let _ = (v, info);
        }
        if let Some(fi) = &mir.frame_info {
            for &(slot, _, size, _) in &fi.stack_objects {
                if (slot as usize) >= mir.stack_slots.len() && slot < 1_000_000 {
                    // spill slots are also reported; only check object slots
                    // that came from FrameAddr above.
                    let _ = size;
                }
            }
        }
        return Ok(());
    }

    for (bid, bb) in mir.blocks.iter().enumerate() {
        if bb.label.is_empty() {
            return Err(format!("block {} has empty label", bid));
        }
        for inst in &bb.insts {
            let (u, d) = inst_uses_defs(mir, inst);
            for r in u.into_iter().chain(d) {
                valid_reg(mir, r)?;
            }
            match &inst.kind {
                MirInstKind::FrameAddr { slot, .. } => {
                    if (*slot as usize) >= mir.stack_slots.len() {
                        return Err(format!(
                            "block {} FrameAddr references stack slot {} (slots={})",
                            bid,
                            slot,
                            mir.stack_slots.len()
                        ));
                    }
                },
                MirInstKind::AluMem { mem, .. }
                | MirInstKind::MemAlu { mem, .. }
                | MirInstKind::CmpSetMem { mem, .. }
                | MirInstKind::CmovMem { mem, .. } => check_mem(mir, mem, after_ra)?,
                MirInstKind::LoadSym { index, .. }
                | MirInstKind::StoreSym { index, .. }
                | MirInstKind::LeaSym { index, .. } => {
                    if let Some((idx, scale)) = index {
                        if mir.vreg_class(*idx) != RegClass::Gp {
                            return Err("symbol memory index is not a GP register".to_string());
                        }
                        if after_ra
                            && matches!(idx, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4)
                        {
                            return Err("symbol memory uses %rsp as SIB index".to_string());
                        }
                        if !matches!(scale, 1 | 2 | 4 | 8) {
                            return Err(format!("invalid SIB scale {}", scale));
                        }
                    }
                },
                MirInstKind::X87Bin { dst, lhs, rhs, .. } => {
                    check_mem(mir, dst, after_ra)?;
                    check_mem(mir, lhs, after_ra)?;
                    check_mem(mir, rhs, after_ra)?;
                },
                MirInstKind::X87Un { dst, src, .. } => {
                    check_mem(mir, dst, after_ra)?;
                    check_mem(mir, src, after_ra)?;
                },
                MirInstKind::X87Cmp { lhs, rhs, .. } => {
                    check_mem(mir, lhs, after_ra)?;
                    check_mem(mir, rhs, after_ra)?;
                },
                MirInstKind::X87Cvt {
                    dst, src, scratch, ..
                } => {
                    check_mem(mir, dst, after_ra)?;
                    check_mem(mir, src, after_ra)?;
                    if let Some(sc) = scratch {
                        check_mem(mir, sc, after_ra)?;
                    }
                },
                MirInstKind::X87StoreSt0 { dst } => check_mem(mir, dst, after_ra)?,
                MirInstKind::SpillLoad { slot, .. } | MirInstKind::SpillStore { slot, .. } => {
                    // Spill slots are validated after allocation; before RA
                    // they must not exist (they are inserted by frame rewriting).
                    return Err(format!(
                        "block {} contains SpillLoad/SpillStore before RA (slot {})",
                        bid, slot
                    ));
                },
                _ => {},
            }
            if let Some(RematKind::FrameAddr { slot, .. }) = &inst.remat {
                if (*slot as usize) >= mir.stack_slots.len() {
                    return Err(format!(
                        "block {} remat FrameAddr references stack slot {} (slots={})",
                        bid,
                        slot,
                        mir.stack_slots.len()
                    ));
                }
            }
        }
        match &bb.term {
            MirTerm::Jmp(t) => {
                if (*t as usize) >= mir.blocks.len() {
                    return Err(format!("block {} jumps to invalid block {}", bid, t));
                }
            },
            MirTerm::Branch { cond, t, f, .. } => {
                valid_reg(mir, *cond)?;
                if (*t as usize) >= mir.blocks.len() || (*f as usize) >= mir.blocks.len() {
                    return Err(format!("block {} branch has invalid target", bid));
                }
            },
            MirTerm::Ret { val, .. } => {
                if let Some(v) = val {
                    check_value(mir, v)?;
                }
            },
            MirTerm::Unreachable => {},
            MirTerm::IndirectJump {
                target,
                mem: Some(m),
                targets,
            } => {
                valid_reg(mir, *target)?;
                check_mem(mir, m, after_ra)?;
                for t in targets {
                    if (*t as usize) >= mir.blocks.len() {
                        return Err(format!("block {} dispatch has invalid target {}", bid, t));
                    }
                }
            },
            MirTerm::IndirectJump {
                target,
                mem: None,
                targets,
            } => {
                valid_reg(mir, *target)?;
                for t in targets {
                    if (*t as usize) >= mir.blocks.len() {
                        return Err(format!("block {} dispatch has invalid target {}", bid, t));
                    }
                }
            },
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Type;
    use crate::diagnostics::Span;

    fn sp() -> Span {
        Span::point("verify_test.c", 1, 1)
    }

    fn init() -> MirFunction {
        MirFunction::new("verify_test".to_string(), Type::Void, Vec::new(), false)
    }

    fn block(id: u32, insts: Vec<MirInstKind>, term: MirTerm) -> MirBlock {
        let mut b = MirBlock::new(id, format!("bb{id}"), format!(".L{id}"));
        b.insts = insts.into_iter().map(|k| MirInst::new(k, sp())).collect();
        b.term = term;
        b
    }

    #[test]
    fn accepts_join_defined_virtual_register() {
        let mut f = init();
        let v = f.new_vreg(RegClass::Gp, 4, None);
        let arg = Reg::Phys(PhysReg::gp(7));
        f.blocks = vec![
            block(
                0,
                vec![],
                MirTerm::Branch {
                    cond: arg,
                    width: 8,
                    t: 1,
                    f: 2,
                },
            ),
            block(
                1,
                vec![MirInstKind::Mov {
                    dst: v,
                    src: Value::Imm(1),
                    width: 4,
                }],
                MirTerm::Jmp(3),
            ),
            block(
                2,
                vec![MirInstKind::Mov {
                    dst: v,
                    src: Value::Imm(2),
                    width: 4,
                }],
                MirTerm::Jmp(3),
            ),
            block(
                3,
                vec![],
                MirTerm::Ret {
                    val: Some(Value::Reg(v)),
                    ret_ty: Type::Int,
                },
            ),
        ];
        assert!(check(&f, "lower").is_ok(), "{:?}", check(&f, "lower"));
    }

    #[test]
    fn rejects_use_before_dominating_definition() {
        let mut f = init();
        let use_v = f.new_vreg(RegClass::Gp, 4, None);
        let def_v = f.new_vreg(RegClass::Gp, 4, None);
        f.blocks = vec![block(
            0,
            vec![MirInstKind::Mov {
                dst: def_v,
                src: Value::Reg(use_v),
                width: 4,
            }],
            MirTerm::Ret {
                val: Some(Value::Reg(def_v)),
                ret_ty: Type::Int,
            },
        )];
        let err = check(&f, "lower").unwrap_err();
        assert!(err.contains("before a dominating definition"), "{err}");
    }

    #[test]
    fn flags_descriptor_marks_memory_effects() {
        let load = MirInstKind::Load {
            dst: Reg::Phys(PhysReg::gp(0)),
            base: Reg::Phys(PhysReg::gp(7)),
            index: None,
            disp: 0,
            width: 4,
            signed: false,
            volatile: false,
        };
        let eff = load.flag_effect();
        assert!(eff.reads_memory && !eff.writes_memory && !eff.memory_barrier);

        let store = MirInstKind::Store {
            base: Reg::Phys(PhysReg::gp(7)),
            index: None,
            disp: 0,
            src: Value::Imm(1),
            width: 4,
            volatile: true,
        };
        let eff = store.flag_effect();
        assert!(eff.writes_memory && eff.memory_barrier);
    }
}
