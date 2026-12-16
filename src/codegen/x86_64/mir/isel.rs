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
    select_instructions(mir);
    mark_branch_only_cmps(mir);
}

fn is_gp_index_reg(mir: &MirFunction, r: Reg) -> bool {
    if mir.vreg_class(r) != RegClass::Gp {
        return false;
    }
    !matches!(r, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4)
}

fn inst_uses_count(mir: &MirFunction) -> std::collections::HashMap<Reg, usize> {
    let mut uses = std::collections::HashMap::new();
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
fn select_instructions(mir: &mut MirFunction) {
    let uses = inst_uses_count(mir);
    let mut gp_index_ok: std::collections::HashSet<Reg> = std::collections::HashSet::new();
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
    let mut def_count: std::collections::HashMap<Reg, usize> = std::collections::HashMap::new();
    let mut imm_def: std::collections::HashMap<Reg, (i64, u8)> = std::collections::HashMap::new();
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
        let mut consumed_imm: std::collections::HashSet<Reg> = std::collections::HashSet::new();
        let mut insts = std::mem::take(&mut bb.insts);
        for inst in &mut insts {
            if inst.call_group.is_some() {
                continue;
            }
            // Rewrite operands with a second match to avoid borrowing the
            // instruction kind while assigning the Value.
            let mut replace: Option<(Reg, i64)> = None;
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
