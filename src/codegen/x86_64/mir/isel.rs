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

use std::collections::VecDeque;

use super::ir::*;
use super::lower::scalar_of;
use crate::ast::Type;

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn new_label(mir: &MirFunction, suffix: &str, id: u32) -> String {
    format!(".Lmir_{}_{}_{}", sanitize(&mir.name), suffix, id)
}

pub(crate) fn select(mir: &mut MirFunction, _frame_pointer: bool) {
    lower_selects(mir);
    lower_calls(mir);
    mark_branch_only_cmps(mir);
}

fn mark_branch_only_cmps(mir: &mut MirFunction) {
    // Count uses of every virtual register across instructions and
    // terminators (defs excluded).
    use std::collections::HashMap;
    let mut uses: HashMap<Reg, usize> = HashMap::new();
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
        let Some(last) = bb.insts.last_mut() else {
            continue;
        };
        let is_cmp_branch = match &last.kind {
            MirInstKind::CmpSet {
                dst,
                is_float: false,
                ..
            } => *dst == cond && uses.get(&cond).copied().unwrap_or(0) == 1,
            _ => false,
        };
        if is_cmp_branch {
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
                    let clobbers = call_clobber_phys();
                    let mut gp_i = 0usize;
                    let mut xmm_i = 0usize;
                    let mut stack_off = 0i64;
                    let mut arg_phys = Vec::new();
                    let mut setup = Vec::new();
                    let mut store_stack = Vec::new();
                    let gp_regs = gp_arg_regs();
                    // Stack arguments first: their stores do not clobber
                    // argument registers, and keeping them before reg moves
                    // makes the generated sequence easy to audit.
                    for (val, ty) in &args {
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
                                    inst.span.clone(),
                                )
                                .with_call_group(group),
                            );
                        } else {
                            store_stack.push(
                                MirInst::new(
                                    MirInstKind::StoreOutgoing {
                                        offset: stack_off,
                                        src: val.clone(),
                                        // GP stack argument slots are 8 bytes wide;
                                        // always store the full slot so upper bytes
                                        // cannot leak into a 64-bit consumer (e.g.
                                        // variadic `%zu`).  SSE scalars keep their
                                        // natural width.
                                        width: if sc.is_float { sc.width } else { 8 },
                                        is_float: sc.is_float,
                                    },
                                    inst.span.clone(),
                                )
                                .with_call_group(group),
                            );
                            stack_off += 8;
                        }
                    }
                    out.extend(store_stack);
                    out.extend(setup);
                    // `%al` carries the number of vector registers used for
                    // variadic calls (SysV AMD64 ABI 3.5.7).
                    let sse_vararg_count = if is_variadic {
                        let n = xmm_i.min(8) as u8;
                        out.push(
                            MirInst::new(
                                MirInstKind::Mov {
                                    dst: Reg::Phys(PhysReg::gp(0)),
                                    src: Value::Imm(n as i64),
                                    width: 4,
                                },
                                inst.span.clone(),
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
                    out.push(
                        MirInst::new(
                            MirInstKind::Call {
                                direct,
                                indirect,
                                args: arg_phys,
                                stack_bytes: stack_off,
                                ret,
                                clobbers,
                                sse_vararg_count,
                            },
                            inst.span.clone(),
                        )
                        .with_call_group(group),
                    );
                    if let (Some(dst), Some(sc)) = (dst, ret_scalar) {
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
                                inst.span.clone(),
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
