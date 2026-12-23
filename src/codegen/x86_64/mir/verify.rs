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

fn check_mem(mir: &MirFunction, m: &MemOperand) -> Result<(), String> {
    if mir.vreg_class(m.base) != RegClass::Gp {
        return Err("memory operand base is not a GP register".to_string());
    }
    if let Some((idx, scale)) = m.index {
        if mir.vreg_class(idx) != RegClass::Gp {
            return Err("memory operand index is not a GP register".to_string());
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
    }
    let after_ra = phase == "frame";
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
                    check_mem(mir, &m)?;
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
                MirTerm::IndirectJump { target, targets } => {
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
                | MirInstKind::CmovMem { mem, .. } => check_mem(mir, mem)?,
                MirInstKind::X87Bin { dst, lhs, rhs, .. } => {
                    check_mem(mir, dst)?;
                    check_mem(mir, lhs)?;
                    check_mem(mir, rhs)?;
                },
                MirInstKind::X87Un { dst, src, .. } => {
                    check_mem(mir, dst)?;
                    check_mem(mir, src)?;
                },
                MirInstKind::X87Cmp { lhs, rhs, .. } => {
                    check_mem(mir, lhs)?;
                    check_mem(mir, rhs)?;
                },
                MirInstKind::X87Cvt {
                    dst, src, scratch, ..
                } => {
                    check_mem(mir, dst)?;
                    check_mem(mir, src)?;
                    if let Some(sc) = scratch {
                        check_mem(mir, sc)?;
                    }
                },
                MirInstKind::X87StoreSt0 { dst } => check_mem(mir, dst)?,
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
            MirTerm::IndirectJump { target, targets } => {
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
