// src/codegen/x86_64/mir/emit.rs - x86_64 encoder/emitter for selected MIR.
//
// The emitter is intentionally self-contained: it encodes the MIR instruction
// set directly (ModRM/SIB/REX, SSE scalar ops, branches, calls) and reuses the
// existing Codegen relocation/string/float/CFI plumbing so ET_REL, ET_EXEC,
// COFF and `-S` all see the same byte stream as the rest of the backend.

use crate::ast::{BlockItem, Decl, Expr, FuncDecl, Program, Stmt, Type};
use crate::codegen::x86_64::codegen::{AbiClass, DebugVarLoc, JumpKind};
use crate::codegen::x86_64::eh_tables::FuncCfi;
use crate::codegen::x86_64::insn::{imm32_short_mov_on, Insn};
use crate::codegen::x86_64::opcode::{MemOperand as OpcodeMemOperand, X86_64Opcode, X87Op};
use crate::codegen::x86_64::Codegen;
use crate::location::{Location, RegBank, RegId};
use std::sync::Arc;

use super::frame::{self, FrameLayout};
use super::ir::*;
use super::isel;
use super::lower;
use super::lower::ProgramSigs;
use super::regalloc::{self, AllocLoc};

const RAX: u8 = 0;
const RCX: u8 = 1;
const RDX: u8 = 2;
const RSP: u8 = 4;
const RBP: u8 = 5;
const R13: u8 = 13;

fn emit(cg: &mut Codegen, bytes: &[u8]) {
    if !bytes.is_empty() {
        cg.emit_insn(&Insn::raw_bytes(bytes));
    }
}

fn rex_prefix(w: bool, r: u8, x: u8, b: u8, force: bool) -> Option<u8> {
    let mut rex = 0x40u8;
    let mut needed = force;
    if w {
        rex |= 0x08;
        needed = true;
    }
    if r >= 8 {
        rex |= 0x04;
        needed = true;
    }
    if x >= 8 {
        rex |= 0x02;
        needed = true;
    }
    if b >= 8 {
        rex |= 0x01;
        needed = true;
    }
    if needed {
        Some(rex)
    } else {
        None
    }
}

fn push_rex(out: &mut Vec<u8>, w: bool, r: u8, x: u8, b: u8, force: bool) {
    if let Some(rex) = rex_prefix(w, r, x, b, force) {
        out.push(rex);
    }
}

fn modrm_reg(reg_field: u8, rm: u8) -> u8 {
    0xC0 | ((reg_field & 7) << 3) | (rm & 7)
}

fn push_modrm_mem(out: &mut Vec<u8>, reg_field: u8, base: u8, index: Option<(u8, u8)>, disp: i64) {
    let rm = base & 7;
    let need_sib = index.is_some() || rm == 4;
    let mod_bits: u8 = if disp == 0 && rm != 5 {
        0
    } else if (-128..=127).contains(&disp) {
        1
    } else {
        2
    };
    let rm_field = if need_sib { 4 } else { rm };
    out.push((mod_bits << 6) | ((reg_field & 7) << 3) | rm_field);
    if need_sib {
        let (scale, idx_field) = match index {
            Some((idx, scale)) => {
                let sc = match scale {
                    1 => 0,
                    2 => 1,
                    4 => 2,
                    8 => 3,
                    _ => 0,
                };
                (sc, idx & 7)
            },
            None => (0, 4),
        };
        out.push((scale << 6) | (idx_field << 3) | (base & 7));
    }
    match mod_bits {
        1 => out.push(disp as i8 as u8),
        2 => out.extend_from_slice(&(disp as i32).to_le_bytes()),
        _ => {},
    }
}

fn emit_mov_imm(cg: &mut Codegen, dst: u8, imm: i64, width: u8) {
    let mut out = Vec::new();
    // 64 位臂的选形与 legacy 同一真源（`Insn::mov_reg_imm_compact` /
    // `imm32_short_mov_on`）：非负 imm32 走 5/6 字节零扩展短形 `B8+r id`
    // （高 32 位清零，对 imm >= 0 是保值变换），负 imm32 走 7 字节符号扩展形，
    // 超出 i32 只能 movabs。MIR 此前绕过该判据恒发 7 字节形，正是体量档
    // 「分阶段缺口」的形状：legacy 两臂能省 2 字节/站点，MIR 臂省不下来。
    // 旋钮 `DCC_IMM32_SHORT_MOV=0` 退回一律 7 字节（量尺用；该旋钮本身在
    // `legacy_knob_set` 名单里，设了就整 TU 走 legacy，MIR 臂里它恒为开）。
    let mut gas: Option<String> = None;
    match width {
        1 => {
            let force = dst >= 4;
            push_rex(&mut out, false, 0, 0, dst, force);
            out.push(0xB0 + (dst & 7));
            out.push(imm as u8);
        },
        2 => {
            out.push(0x66);
            push_rex(&mut out, false, 0, 0, dst, false);
            out.push(0xB8 + (dst & 7));
            out.extend_from_slice(&(imm as u16).to_le_bytes());
        },
        4 => {
            push_rex(&mut out, false, 0, 0, dst, false);
            out.push(0xB8 + (dst & 7));
            out.extend_from_slice(&(imm as u32).to_le_bytes());
        },
        _ => {
            if imm >= 0 && imm <= i32::MAX as i64 && imm32_short_mov_on() {
                if dst >= 8 {
                    out.push(0x41); // REX.B
                }
                out.push(0xB8 + (dst & 7));
                out.extend_from_slice(&(imm as i32).to_le_bytes());
                gas = Some(format!(
                    "mov ${}, {}",
                    imm,
                    crate::codegen::x86_64::emit::gas::REG32[(dst & 15) as usize]
                ));
            } else if imm >= i32::MIN as i64 && imm <= i32::MAX as i64 {
                push_rex(&mut out, true, 0, 0, dst, false);
                out.push(0xC7);
                out.push(modrm_reg(0, dst));
                out.extend_from_slice(&(imm as i32).to_le_bytes());
            } else {
                push_rex(&mut out, true, 0, 0, dst, false);
                out.push(0xB8 + (dst & 7));
                out.extend_from_slice(&(imm as u64).to_le_bytes());
            }
        },
    }
    match gas {
        Some(g) => {
            cg.emit_insn(&Insn::raw_with_gas(&out, &g));
        },
        None => emit(cg, &out),
    }
}

fn gp_of(r: Reg) -> Option<u8> {
    match r {
        Reg::Phys(p) if p.class == RegClass::Gp => Some(p.num),
        _ => None,
    }
}

fn xmm_of(r: Reg) -> Option<u8> {
    match r {
        Reg::Phys(p) if p.class == RegClass::Xmm => Some(p.num),
        _ => None,
    }
}

fn emit_mov_rr(cg: &mut Codegen, dst: u8, src: u8, width: u8) {
    // `mov r32, r32` is not a no-op: it clears the upper 32 bits.  Only
    // 64-bit (and narrower low-part-preserving) self moves are droppable.
    if dst == src && width != 4 {
        return;
    }
    let mut out = Vec::new();
    match width {
        1 => {
            push_rex(&mut out, false, src, 0, dst, src >= 4 || dst >= 4);
            out.push(0x88);
            out.push(modrm_reg(src, dst));
        },
        2 => {
            out.push(0x66);
            push_rex(&mut out, false, src, 0, dst, false);
            out.push(0x89);
            out.push(modrm_reg(src, dst));
        },
        4 => {
            push_rex(&mut out, false, src, 0, dst, false);
            out.push(0x89);
            out.push(modrm_reg(src, dst));
        },
        _ => {
            push_rex(&mut out, true, src, 0, dst, false);
            out.push(0x89);
            out.push(modrm_reg(src, dst));
        },
    }
    emit(cg, &out);
}

fn emit_mov_xmm_rr(cg: &mut Codegen, dst: u8, src: u8, width: u8) {
    if dst == src {
        return;
    }
    let mut out = Vec::new();
    if width == 16 {
        // MOVDQU xmm, xmm (F3 0F 6F /r) copies a full 128-bit vector.
        out.push(0xF3);
    } else {
        out.push(if width == 4 { 0xF3 } else { 0xF2 });
    }
    push_rex(&mut out, false, dst, 0, src, false);
    out.extend_from_slice(&[
        0x0F,
        if width == 16 { 0x6F } else { 0x10 },
        modrm_reg(dst, src),
    ]);
    emit(cg, &out);
}

fn emit_x87_fixed(cg: &mut Codegen, escap: u8, modrm: u8) {
    cg.emit_insn(&Insn::new(
        X86_64Opcode::X87 {
            op: X87Op::Fixed { escap, modrm },
            mem: None,
        },
        &[],
    ));
}

fn emit_x87_mem_at(cg: &mut Codegen, op: X87Op, base: u8, disp: i64) {
    cg.emit_insn(&Insn::new(
        X86_64Opcode::X87 {
            op,
            mem: Some(OpcodeMemOperand {
                disp: disp as i32,
                base: Some(base),
                index: None,
                seg: None,
            }),
        },
        &[],
    ));
}

fn emit_x87_mem_op(cg: &mut Codegen, op: X87Op, m: &MemOperand) {
    let base = gp_of(m.base).unwrap_or(RSP);
    emit_x87_mem_at(cg, op, base, m.disp);
}

fn emit_gs_mem(
    cg: &mut Codegen,
    op: GsMemOp,
    dst: Option<Reg>,
    addr: Reg,
    src: Option<&Value>,
    width: u8,
    signed: bool,
) {
    emit(cg, &[0x65]);
    match op {
        GsMemOp::Load => {
            if let Some(d) = dst {
                emit_load(cg, d, addr, None, 0, width, signed);
            }
        },
        GsMemOp::Store => {
            if let Some(sv) = src {
                emit_store_mem(cg, &MemOperand::new(addr, None, 0, width, signed), sv);
            }
        },
        GsMemOp::Add => {
            let Some(a) = gp_of(addr) else { return };
            let Some(sv) = src else { return };
            let src_n = match sv {
                Value::Reg(r) => gp_of(*r).unwrap_or(0),
                Value::Imm(_) => 0,
            };
            let mut out = Vec::new();
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, src_n, 0, a, width == 1 && src_n >= 4);
            out.push(0x01);
            push_modrm_mem(&mut out, src_n, a, None, 0);
            emit(cg, &out);
        },
    }
}

fn emit_lock_cmpxchg(cg: &mut Codegen, addr: u8, src: u8, width: u8) {
    let mut out = Vec::new();
    out.push(0xF0);
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, src, 0, addr, width == 1 && src >= 4);
    out.extend_from_slice(&[0x0F, 0xB1]);
    push_modrm_mem(&mut out, src, addr, None, 0);
    emit(cg, &out);
}

fn emit_atomic_rmw(
    cg: &mut Codegen,
    layout: &FrameLayout,
    op: AtomicRmwOp,
    dst: Reg,
    addr_slot: u32,
    rhs_slot: u32,
    width: u8,
) {
    let base = Reg::Phys(layout.base);
    let addr_off = layout
        .slot_offsets
        .get(addr_slot as usize)
        .copied()
        .unwrap_or(0);
    let rhs_off = layout
        .slot_offsets
        .get(rhs_slot as usize)
        .copied()
        .unwrap_or(0);
    emit_load(cg, Reg::Phys(PhysReg::gp(2)), base, None, addr_off, 8, false);
    emit_load(cg, Reg::Phys(PhysReg::gp(0)), Reg::Phys(PhysReg::gp(2)), None, 0, width, false);
    if op != AtomicRmwOp::Xchg {
        emit_load(cg, Reg::Phys(PhysReg::gp(6)), base, None, rhs_off, width, false);
    } else {
        emit_load(cg, Reg::Phys(PhysReg::gp(1)), base, None, rhs_off, width, false);
    }
    let loop_lbl = cg.fresh_label();
    cg.label(&loop_lbl);
    if op != AtomicRmwOp::Xchg {
        emit_mov_rr(cg, 1, 0, width);
        match op {
            AtomicRmwOp::Add => emit_alu_reg(cg, AluOp::Add, 1, 6, width),
            AtomicRmwOp::Sub => emit_alu_reg(cg, AluOp::Sub, 1, 6, width),
            AtomicRmwOp::And => emit_alu_reg(cg, AluOp::And, 1, 6, width),
            AtomicRmwOp::Or => emit_alu_reg(cg, AluOp::Or, 1, 6, width),
            AtomicRmwOp::Xor => emit_alu_reg(cg, AluOp::Xor, 1, 6, width),
            AtomicRmwOp::Nand => {
                emit_alu_reg(cg, AluOp::And, 1, 6, width);
                emit_unary(cg, UnaryOp::Not, Reg::Phys(PhysReg::gp(1)), width);
            },
            AtomicRmwOp::Xchg => {},
        }
    }
    emit_lock_cmpxchg(cg, 2, 1, width);
    emit_jcc(cg, Cc::Ne, &loop_lbl);
    if let Some(d) = gp_of(dst) {
        if d != 0 {
            emit_mov_rr(cg, d, 0, width);
        }
    }
}

fn emit_atomic_cas(
    cg: &mut Codegen,
    layout: &FrameLayout,
    dst: Reg,
    addr_slot: u32,
    expected_slot: u32,
    desired_slot: u32,
    width: u8,
    bool_result: bool,
) {
    let base = Reg::Phys(layout.base);
    let addr_off = layout
        .slot_offsets
        .get(addr_slot as usize)
        .copied()
        .unwrap_or(0);
    let exp_off = layout
        .slot_offsets
        .get(expected_slot as usize)
        .copied()
        .unwrap_or(0);
    let des_off = layout
        .slot_offsets
        .get(desired_slot as usize)
        .copied()
        .unwrap_or(0);
    emit_load(cg, Reg::Phys(PhysReg::gp(2)), base, None, addr_off, 8, false);
    emit_load(cg, Reg::Phys(PhysReg::gp(0)), base, None, exp_off, width, false);
    emit_load(cg, Reg::Phys(PhysReg::gp(1)), base, None, des_off, width, false);
    emit_lock_cmpxchg(cg, 2, 1, width);
    if bool_result {
        emit_setcc(cg, Cc::E, dst);
    } else if let Some(d) = gp_of(dst) {
        if d != 0 {
            emit_mov_rr(cg, d, 0, width);
        }
    }
}

fn emit_x87_env(cg: &mut Codegen, op: X87EnvOp, dst: &Option<Reg>, mem: Option<&MemOperand>) {
    match op {
        X87EnvOp::StMxcsr => {
            if let Some(m) = mem {
                emit_x87_mem_op(cg, X87Op::MxcsrMem { store: true }, m);
            }
        },
        X87EnvOp::LdMxcsr => {
            if let Some(m) = mem {
                emit_x87_mem_op(cg, X87Op::MxcsrMem { store: false }, m);
            }
        },
        X87EnvOp::Fnclex => emit_x87_fixed(cg, 0xDB, 0xE2),
        X87EnvOp::Fwait => {
            cg.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Fwait));
        },
        X87EnvOp::FnstswAx => {
            emit_x87_fixed(cg, 0xDF, 0xE0);
            if let Some(d) = dst.and_then(gp_of) {
                let mut out = Vec::with_capacity(4);
                push_rex(&mut out, false, d, 0, 0, false);
                out.extend_from_slice(&[0x0F, 0xB7, modrm_reg(d, 0)]);
                emit(cg, &out);
            }
        },
    }
}

fn emit_x87_fcw(cg: &mut Codegen, store: bool, base: u8, disp: i64) {
    emit_x87_mem_at(cg, X87Op::FcwMem { store }, base, disp);
}

fn emit_x87_fld_ld(cg: &mut Codegen, m: &MemOperand) {
    emit_x87_mem_op(cg, X87Op::FldMem { width: 10 }, m);
}

fn emit_x87_fstp_ld(cg: &mut Codegen, m: &MemOperand) {
    emit_x87_mem_op(cg, X87Op::FstpMem { width: 10 }, m);
}

fn emit_and_reg32(cg: &mut Codegen, dst: u8, src: u8) {
    let mut out = Vec::new();
    push_rex(&mut out, false, src, 0, dst, false);
    out.push(0x21);
    out.push(modrm_reg(src, dst));
    emit(cg, &out);
}

fn emit_x87_cmp_set(cg: &mut Codegen, dst: Reg, op: X87CmpKind) {
    let Some(d) = gp_of(dst) else { return };
    let (cc_main, need_np, invert) = match op {
        X87CmpKind::Gt => (Cc::A, false, false),
        X87CmpKind::Ge => (Cc::Ae, false, false),
        X87CmpKind::Lt => (Cc::B, true, false),
        X87CmpKind::Le => (Cc::Be, true, false),
        X87CmpKind::Eq => (Cc::E, true, false),
        X87CmpKind::Ne => (Cc::E, true, true),
    };
    emit_setcc(cg, cc_main, dst);
    if need_np {
        let scratch = Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP));
        emit_setcc(cg, Cc::Np, scratch);
        emit_and_reg32(cg, d, 10);
    }
    if invert {
        emit_alu_imm(cg, AluOp::Xor, d, 1, 4);
    }
}

fn emit_x87_cvt(
    cg: &mut Codegen,
    kind: X87CvtKind,
    dst: &MemOperand,
    src: &MemOperand,
    scratch: Option<&MemOperand>,
) {
    match kind {
        X87CvtKind::FromF32 => {
            emit_x87_mem_op(cg, X87Op::FldMem { width: 4 }, src);
            emit_x87_fstp_ld(cg, dst);
        },
        X87CvtKind::FromF64 => {
            emit_x87_mem_op(cg, X87Op::FldMem { width: 8 }, src);
            emit_x87_fstp_ld(cg, dst);
        },
        X87CvtKind::FromI64 => {
            emit_x87_mem_op(cg, X87Op::FildMem { width: 8 }, src);
            emit_x87_fstp_ld(cg, dst);
        },
        X87CvtKind::FromU64 => {
            emit_load(
                cg,
                Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)),
                src.base,
                None,
                src.disp,
                8,
                false,
            );
            emit_test_self(cg, Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)), 8);
            let pos = cg.fresh_label();
            let done = cg.fresh_label();
            emit_jcc(cg, Cc::Ns, &pos);
            emit_x87_mem_op(cg, X87Op::FildMem { width: 8 }, src);
            cg.emit_x87_float_imm(
                crate::ast::FloatConst::LongDouble(crate::float80::from_i128(1i128 << 64)),
                &Type::LongDouble,
            );
            emit_x87_fixed(cg, 0xDE, 0xC1);
            emit_x87_fstp_ld(cg, dst);
            cg.jmp_rel32(&done, JumpKind::Jmp);
            cg.label(&pos);
            emit_x87_mem_op(cg, X87Op::FildMem { width: 8 }, src);
            emit_x87_fstp_ld(cg, dst);
            cg.label(&done);
        },
        X87CvtKind::ToF32 => {
            emit_x87_fld_ld(cg, src);
            emit_x87_mem_op(cg, X87Op::FstpMem { width: 4 }, dst);
        },
        X87CvtKind::ToF64 => {
            emit_x87_fld_ld(cg, src);
            emit_x87_mem_op(cg, X87Op::FstpMem { width: 8 }, dst);
        },
        X87CvtKind::ToI64 | X87CvtKind::ToU64 => {
            let Some(sc) = scratch else { return };
            let sbase = gp_of(sc.base).unwrap_or(RSP);
            emit_x87_fcw(cg, true, sbase, sc.disp);
            emit_store(
                cg,
                Reg::Phys(PhysReg::gp(sbase)),
                None,
                sc.disp + 16,
                &Value::Imm(0x0F3F),
                2,
            );
            emit_x87_fcw(cg, false, sbase, sc.disp + 16);
            emit_x87_fld_ld(cg, src);
            emit_x87_mem_op(cg, X87Op::FistpMem { width: 8 }, dst);
            emit_x87_fcw(cg, false, sbase, sc.disp);
            if matches!(kind, X87CvtKind::ToU64) {
                emit_load(
                    cg,
                    Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)),
                    dst.base,
                    None,
                    dst.disp,
                    8,
                    false,
                );
                emit_test_self(cg, Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)), 8);
                let done = cg.fresh_label();
                emit_jcc(cg, Cc::Ns, &done);
                emit_x87_fcw(cg, false, sbase, sc.disp + 16);
                emit_x87_fld_ld(cg, src);
                cg.emit_x87_float_imm(
                    crate::ast::FloatConst::LongDouble(crate::float80::from_i128(1i128 << 63)),
                    &Type::LongDouble,
                );
                emit_x87_fixed(cg, 0xDE, 0xE9);
                emit_x87_mem_op(cg, X87Op::FistpMem { width: 8 }, dst);
                emit_x87_fcw(cg, false, sbase, sc.disp);
                emit_load(
                    cg,
                    Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)),
                    dst.base,
                    None,
                    dst.disp,
                    8,
                    false,
                );
                emit(cg, &[0x49, 0x0F, 0xBA, 0xEA, 0x3F]);
                emit_store(
                    cg,
                    dst.base,
                    None,
                    dst.disp,
                    &Value::Reg(Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP))),
                    8,
                );
                cg.label(&done);
            }
        },
    }
}

fn emit_load(
    cg: &mut Codegen,
    dst: Reg,
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    signed: bool,
) {
    let base_n = gp_of(base).unwrap_or(RSP);
    let idx_n = index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let mut out = Vec::new();
    if let Some(xmm) = xmm_of(dst) {
        let vector = width == 16;
        out.push(if vector || width == 4 { 0xF3 } else { 0xF2 });
        let (ix, is) = idx_n.unwrap_or((0, 1));
        let x = if idx_n.is_some() { ix } else { 0 };
        let _ = is;
        push_rex(&mut out, false, xmm, x, base_n, false);
        out.extend_from_slice(&[0x0F, if vector { 0x6F } else { 0x10 }]);
        push_modrm_mem(&mut out, xmm, base_n, idx_n, disp);
        emit(cg, &out);
        return;
    }
    let Some(dst_n) = gp_of(dst) else { return };
    let (ix, _) = idx_n.unwrap_or((0, 1));
    let x = if idx_n.is_some() { ix } else { 0 };
    match width {
        1 if signed => {
            push_rex(&mut out, true, dst_n, x, base_n, false);
            out.extend_from_slice(&[0x0F, 0xBE]);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        1 => {
            push_rex(&mut out, false, dst_n, x, base_n, false);
            out.extend_from_slice(&[0x0F, 0xB6]);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        2 if signed => {
            push_rex(&mut out, true, dst_n, x, base_n, false);
            out.extend_from_slice(&[0x0F, 0xBF]);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        2 => {
            push_rex(&mut out, false, dst_n, x, base_n, false);
            out.extend_from_slice(&[0x0F, 0xB7]);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        4 if signed => {
            push_rex(&mut out, true, dst_n, x, base_n, false);
            out.push(0x63);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        4 => {
            push_rex(&mut out, false, dst_n, x, base_n, false);
            out.push(0x8B);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
        _ => {
            push_rex(&mut out, true, dst_n, x, base_n, false);
            out.push(0x8B);
            push_modrm_mem(&mut out, dst_n, base_n, idx_n, disp);
        },
    }
    emit(cg, &out);
}

fn emit_store(
    cg: &mut Codegen,
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    src: &Value,
    width: u8,
) {
    let base_n = gp_of(base).unwrap_or(RSP);
    let idx_n = index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    if let Value::Reg(r) = src {
        if let Some(xmm) = xmm_of(*r) {
            let mut out = Vec::new();
            let vector = width == 16;
            out.push(if vector || width == 4 { 0xF3 } else { 0xF2 });
            let x = idx_n.map(|(n, _)| n).unwrap_or(0);
            push_rex(&mut out, false, xmm, x, base_n, false);
            out.extend_from_slice(&[0x0F, if vector { 0x7F } else { 0x11 }]);
            push_modrm_mem(&mut out, xmm, base_n, idx_n, disp);
            emit(cg, &out);
            return;
        }
    }
    // Immediate store.
    if let Value::Imm(imm) = src {
        let mut out = Vec::new();
        let fits = width <= 4 || (*imm >= i32::MIN as i64 && *imm <= i32::MAX as i64);
        let use_imm64 = width == 8 && fits;
        if *imm < i32::MIN as i64 || *imm > i32::MAX as i64 {
            // Large 64-bit immediate store; should have been materialised by
            // frame rewrite.  Fall back to low 32 bits (would be a bug, so
            // assert in debug builds).
            debug_assert!(width != 8, "large immediate store was not materialised");
        }
        match width {
            1 => {
                push_rex(&mut out, false, 0, idx_n.map(|(n, _)| n).unwrap_or(0), base_n, false);
                out.push(0xC6);
                push_modrm_mem(&mut out, 0, base_n, idx_n, disp);
                out.push(*imm as u8);
            },
            2 => {
                out.push(0x66);
                push_rex(&mut out, false, 0, idx_n.map(|(n, _)| n).unwrap_or(0), base_n, false);
                out.push(0xC7);
                push_modrm_mem(&mut out, 0, base_n, idx_n, disp);
                out.extend_from_slice(&(*imm as u16).to_le_bytes());
            },
            4 => {
                push_rex(&mut out, false, 0, idx_n.map(|(n, _)| n).unwrap_or(0), base_n, false);
                out.push(0xC7);
                push_modrm_mem(&mut out, 0, base_n, idx_n, disp);
                out.extend_from_slice(&(*imm as u32).to_le_bytes());
            },
            _ => {
                let _ = use_imm64;
                if fits {
                    push_rex(&mut out, true, 0, idx_n.map(|(n, _)| n).unwrap_or(0), base_n, false);
                    out.push(0xC7);
                    push_modrm_mem(&mut out, 0, base_n, idx_n, disp);
                    out.extend_from_slice(&(*imm as i32).to_le_bytes());
                } else {
                    debug_assert!(false, "large immediate store was not materialised");
                }
            },
        }
        emit(cg, &out);
        return;
    }
    let Some(src_n) = src.reg().and_then(gp_of) else {
        return;
    };
    let mut out = Vec::new();
    let x = idx_n.map(|(n, _)| n).unwrap_or(0);
    match width {
        1 => {
            push_rex(&mut out, false, src_n, x, base_n, src_n >= 4);
            out.push(0x88);
            push_modrm_mem(&mut out, src_n, base_n, idx_n, disp);
        },
        2 => {
            out.push(0x66);
            push_rex(&mut out, false, src_n, x, base_n, false);
            out.push(0x89);
            push_modrm_mem(&mut out, src_n, base_n, idx_n, disp);
        },
        4 => {
            push_rex(&mut out, false, src_n, x, base_n, false);
            out.push(0x89);
            push_modrm_mem(&mut out, src_n, base_n, idx_n, disp);
        },
        _ => {
            push_rex(&mut out, true, src_n, x, base_n, false);
            out.push(0x89);
            push_modrm_mem(&mut out, src_n, base_n, idx_n, disp);
        },
    }
    emit(cg, &out);
}

fn push_sym_sib_modrm(out: &mut Vec<u8>, reg_field: u8, index: Option<(u8, u8)>, disp: i64) {
    let (scale, idx_field) = match index {
        Some((idx, scale)) => {
            let sc = match scale {
                1 => 0,
                2 => 1,
                4 => 2,
                8 => 3,
                _ => 0,
            };
            (sc, idx & 7)
        },
        None => (0, 4),
    };
    // mod=00, rm=100 (SIB), SIB base=101 (disp32 absolute), index/scale as given.
    out.push((reg_field & 7) << 3 | 4);
    out.push((scale << 6) | (idx_field << 3) | 5);
    out.extend_from_slice(&(disp as i32).to_le_bytes());
}

/// 符号内存操作数的 ModRM+位移。无变址走 RIP 相对（`mod=00 rm=101`，与 gcc 的
/// `sym+disp(%rip)` 同形，比绝对 SIB 短 1 字节且保 `-c` 产物可 PIE 链接）；
/// 有变址走 [`push_sym_sib_modrm`] 的绝对 disp32 —— x86-64 没有
/// `sym(%rip,%index,scale)` 这种编码，gcc 对 `arr[i]` 发的也是绝对 SIB。
fn push_sym_modrm(out: &mut Vec<u8>, reg_field: u8, index: Option<(u8, u8)>, disp: i64) {
    match index {
        None => {
            out.push(((reg_field & 7) << 3) | 5);
            out.extend_from_slice(&(disp as i32).to_le_bytes());
        },
        Some(_) => push_sym_sib_modrm(out, reg_field, index, disp),
    }
}

fn emit_sym_mem_insn(
    cg: &mut Codegen,
    sym: &str,
    out: &[u8],
    trailing_after_disp: usize,
    disp: i64,
    index: Option<(u8, u8)>,
) {
    let resolved = cg.resolve_global_key(sym).to_string();
    cg.emit_global_seg(&resolved);
    emit(cg, out);
    let disp_pos = cg.pos() - 4 - trailing_after_disp as u64;
    if index.is_some() {
        cg.pending_asm_abs32_rels
            .push((disp_pos, resolved, disp as i32));
    } else {
        cg.pending_sym_rip_rels
            .push((disp_pos, resolved, disp as i32, trailing_after_disp as u8));
    }
}

fn emit_lea_sym(
    cg: &mut Codegen,
    dst: Reg,
    sym: &str,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
) {
    if width != 4 && width != 8 {
        return;
    }
    if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
        debug_assert!(false, "symbol lea displacement does not fit i32");
        return;
    }
    let Some(d) = gp_of(dst) else { return };
    let idx_n = match index {
        Some((r, scale)) => {
            let Some(n) = gp_of(r) else { return };
            if n == 4 || !matches!(scale, 1 | 2 | 4 | 8) {
                return;
            }
            Some((n, scale))
        },
        None => None,
    };
    let x = idx_n.map(|(n, _)| n).unwrap_or(0);
    let mut out = Vec::new();
    push_rex(&mut out, width == 8, d, x, 0, false);
    out.push(0x8D);
    push_sym_modrm(&mut out, d, idx_n, disp);
    let resolved = cg.resolve_global_key(sym).to_string();
    // LEA 不做内存访问，段前缀对它无效（见 emit_global_addr 的长注），这里不调
    // emit_global_seg —— 与 gcc 的 `lea sym(%rip),%reg` 同形。
    emit(cg, &out);
    let disp_pos = cg.pos() - 4;
    if idx_n.is_some() {
        cg.pending_asm_abs32_rels
            .push((disp_pos, resolved, disp as i32));
    } else {
        cg.pending_sym_rip_rels
            .push((disp_pos, resolved, disp as i32, 0));
    }
}

fn emit_load_sym(
    cg: &mut Codegen,
    dst: Reg,
    sym: &str,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    signed: bool,
) {
    if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
        debug_assert!(false, "symbol load displacement does not fit i32");
        return;
    }
    let idx_n = index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx_n.map(|(n, _)| n).unwrap_or(0);
    let mut out = Vec::new();
    if let Some(xmm) = xmm_of(dst) {
        let vector = width == 16;
        out.push(if vector || width == 4 { 0xF3 } else { 0xF2 });
        push_rex(&mut out, false, xmm, x, 0, false);
        out.extend_from_slice(&[0x0F, if vector { 0x6F } else { 0x10 }]);
        push_sym_modrm(&mut out, xmm, idx_n, disp);
        emit_sym_mem_insn(cg, sym, &out, 0, disp, idx_n);
        return;
    }
    let Some(dst_n) = gp_of(dst) else { return };
    match width {
        1 if signed => {
            push_rex(&mut out, true, dst_n, x, 0, false);
            out.extend_from_slice(&[0x0F, 0xBE]);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        1 => {
            push_rex(&mut out, false, dst_n, x, 0, false);
            out.extend_from_slice(&[0x0F, 0xB6]);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        2 if signed => {
            push_rex(&mut out, true, dst_n, x, 0, false);
            out.extend_from_slice(&[0x0F, 0xBF]);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        2 => {
            push_rex(&mut out, false, dst_n, x, 0, false);
            out.extend_from_slice(&[0x0F, 0xB7]);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        4 if signed => {
            push_rex(&mut out, true, dst_n, x, 0, false);
            out.push(0x63);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        4 => {
            push_rex(&mut out, false, dst_n, x, 0, false);
            out.push(0x8B);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
        _ => {
            push_rex(&mut out, true, dst_n, x, 0, false);
            out.push(0x8B);
            push_sym_modrm(&mut out, dst_n, idx_n, disp);
        },
    }
    emit_sym_mem_insn(cg, sym, &out, 0, disp, idx_n);
}

fn emit_store_sym(
    cg: &mut Codegen,
    sym: &str,
    index: Option<(Reg, u8)>,
    disp: i64,
    src: &Value,
    width: u8,
) {
    if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
        debug_assert!(false, "symbol store displacement does not fit i32");
        return;
    }
    let idx_n = index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx_n.map(|(n, _)| n).unwrap_or(0);
    if let Value::Reg(r) = src {
        if let Some(xmm) = xmm_of(*r) {
            let mut out = Vec::new();
            let vector = width == 16;
            out.push(if vector || width == 4 { 0xF3 } else { 0xF2 });
            push_rex(&mut out, false, xmm, x, 0, false);
            out.extend_from_slice(&[0x0F, if vector { 0x7F } else { 0x11 }]);
            push_sym_modrm(&mut out, xmm, idx_n, disp);
            emit_sym_mem_insn(cg, sym, &out, 0, disp, idx_n);
            return;
        }
    }
    if let Value::Imm(imm) = src {
        let mut out = Vec::new();
        let fits = width <= 4 || (*imm >= i32::MIN as i64 && *imm <= i32::MAX as i64);
        if width == 8 && !fits {
            debug_assert!(false, "large immediate symbol store was not materialised");
            return;
        }
        let trailing = match width {
            1 => {
                push_rex(&mut out, false, 0, x, 0, false);
                out.push(0xC6);
                push_sym_modrm(&mut out, 0, idx_n, disp);
                out.push(*imm as u8);
                1
            },
            2 => {
                out.push(0x66);
                push_rex(&mut out, false, 0, x, 0, false);
                out.push(0xC7);
                push_sym_modrm(&mut out, 0, idx_n, disp);
                out.extend_from_slice(&(*imm as u16).to_le_bytes());
                2
            },
            4 => {
                push_rex(&mut out, false, 0, x, 0, false);
                out.push(0xC7);
                push_sym_modrm(&mut out, 0, idx_n, disp);
                out.extend_from_slice(&(*imm as u32).to_le_bytes());
                4
            },
            _ => {
                push_rex(&mut out, true, 0, x, 0, false);
                out.push(0xC7);
                push_sym_modrm(&mut out, 0, idx_n, disp);
                out.extend_from_slice(&(*imm as i32).to_le_bytes());
                4
            },
        };
        emit_sym_mem_insn(cg, sym, &out, trailing, disp, idx_n);
        return;
    }
    let Some(src_n) = src.reg().and_then(gp_of) else {
        return;
    };
    let mut out = Vec::new();
    match width {
        1 => {
            push_rex(&mut out, false, src_n, x, 0, src_n >= 4);
            out.push(0x88);
            push_sym_modrm(&mut out, src_n, idx_n, disp);
        },
        2 => {
            out.push(0x66);
            push_rex(&mut out, false, src_n, x, 0, false);
            out.push(0x89);
            push_sym_modrm(&mut out, src_n, idx_n, disp);
        },
        4 => {
            push_rex(&mut out, false, src_n, x, 0, false);
            out.push(0x89);
            push_sym_modrm(&mut out, src_n, idx_n, disp);
        },
        _ => {
            push_rex(&mut out, true, src_n, x, 0, false);
            out.push(0x89);
            push_sym_modrm(&mut out, src_n, idx_n, disp);
        },
    }
    emit_sym_mem_insn(cg, sym, &out, 0, disp, idx_n);
}

fn push_mem_modrm(
    out: &mut Vec<u8>,
    reg_field: u8,
    base: u8,
    idx: Option<(u8, u8)>,
    mem: &MemOperand,
) {
    if mem.sym.is_some() {
        push_sym_modrm(out, reg_field, idx, mem.disp);
    } else {
        push_modrm_mem(out, reg_field, base, idx, mem.disp);
    }
}

fn emit_mem_insn(cg: &mut Codegen, mem: &MemOperand, out: &[u8], trailing_after_disp: usize) {
    if let Some(sym) = mem.sym {
        let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
        emit_sym_mem_insn(cg, sym.as_str(), out, trailing_after_disp, mem.disp, idx);
    } else {
        emit(cg, out);
    }
}

fn emit_load_mem(cg: &mut Codegen, dst: Reg, mem: &MemOperand) {
    if let Some(sym) = mem.sym {
        emit_load_sym(cg, dst, sym.as_str(), mem.index, mem.disp, mem.width, mem.signed);
    } else {
        emit_load(cg, dst, mem.base, mem.index, mem.disp, mem.width, mem.signed);
    }
}

fn emit_store_mem(cg: &mut Codegen, mem: &MemOperand, src: &Value) {
    if let Some(sym) = mem.sym {
        emit_store_sym(cg, sym.as_str(), mem.index, mem.disp, src, mem.width);
    } else {
        emit_store(cg, mem.base, mem.index, mem.disp, src, mem.width);
    }
}

/// Memory-form ALU: `dst = dst op [mem]` (`op r, r/m`).
fn emit_alu_mem(cg: &mut Codegen, op: AluOp, dst: Reg, mem: &MemOperand) {
    let Some(d) = gp_of(dst) else { return };
    let Some(digit) = alu_digit(op) else { return };
    let sym = mem.sym.is_some();
    let base = if sym { 0 } else { gp_of(mem.base).unwrap_or(RSP) };
    let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx.map(|(n, _)| n).unwrap_or(0);
    let w = mem.width;
    let mut out = Vec::new();
    if w == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, w == 8, d, x, base, w == 1 && d >= 4);
    out.push(0x03 + digit * 8);
    push_mem_modrm(&mut out, d, base, idx, mem);
    emit_mem_insn(cg, mem, &out, 0);
}

/// Memory-destination ALU: `[mem] = [mem] op src` (`op r/m, r/imm`).
fn emit_mem_alu(cg: &mut Codegen, op: AluOp, mem: &MemOperand, src: &Value) {
    let Some(digit) = alu_digit(op) else { return };
    let sym = mem.sym.is_some();
    let base = if sym { 0 } else { gp_of(mem.base).unwrap_or(RSP) };
    let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx.map(|(n, _)| n).unwrap_or(0);
    let w = mem.width;
    let mut out = Vec::new();
    let trailing;
    match src {
        Value::Imm(imm) => {
            if w == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, w == 8, 0, x, base, false);
            if w == 1 {
                out.push(0x80);
                push_mem_modrm(&mut out, digit, base, idx, mem);
                out.push(*imm as u8);
                trailing = 1;
            } else if *imm >= i8::MIN as i64 && *imm <= i8::MAX as i64 {
                out.push(0x83);
                push_mem_modrm(&mut out, digit, base, idx, mem);
                out.push(*imm as i8 as u8);
                trailing = 1;
            } else {
                out.push(0x81);
                push_mem_modrm(&mut out, digit, base, idx, mem);
                if w == 2 {
                    out.extend_from_slice(&(*imm as u16).to_le_bytes());
                    trailing = 2;
                } else {
                    out.extend_from_slice(&(*imm as u32).to_le_bytes());
                    trailing = 4;
                }
            }
        },
        Value::Reg(Reg::Phys(PhysReg {
            class: RegClass::Gp,
            num: src_n,
        })) => {
            if w == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, w == 8, *src_n, x, base, w == 1 && *src_n >= 4);
            out.push(alu_reg_opcode(op, w));
            push_mem_modrm(&mut out, *src_n, base, idx, mem);
            trailing = 0;
        },
        _ => return,
    }
    emit_mem_insn(cg, mem, &out, trailing);
}

fn emit_cmp_mem(cg: &mut Codegen, lhs: &Value, mem: &MemOperand, width: u8) {
    let sym = mem.sym.is_some();
    let base = if sym { 0 } else { gp_of(mem.base).unwrap_or(RSP) };
    let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx.map(|(n, _)| n).unwrap_or(0);
    let mut out = Vec::new();
    let trailing;
    match lhs {
        Value::Reg(Reg::Phys(PhysReg {
            class: RegClass::Gp,
            num: lhs_n,
        })) => {
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, *lhs_n, x, base, false);
            // cmp r, r/m  (0x3B r32/64, r/m; 0x3A r8, r/m; 0x3B with 66 for r16)
            out.push(if width == 1 { 0x3A } else { 0x3B });
            push_mem_modrm(&mut out, *lhs_n, base, idx, mem);
            trailing = 0;
        },
        Value::Imm(imm) => {
            // Immediate lhs encodes `cmp imm, r/m`: flags correspond to
            // `mem cc imm`, which is what the fused CmpSet condition expects.
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, 0, x, base, false);
            if width == 1 {
                out.push(0x80);
                push_mem_modrm(&mut out, 7, base, idx, mem);
                out.push(*imm as u8);
                trailing = 1;
            } else if *imm >= i8::MIN as i64 && *imm <= i8::MAX as i64 {
                out.push(0x83);
                push_mem_modrm(&mut out, 7, base, idx, mem);
                out.push(*imm as i8 as u8);
                trailing = 1;
            } else {
                out.push(0x81);
                push_mem_modrm(&mut out, 7, base, idx, mem);
                if width == 2 {
                    out.extend_from_slice(&(*imm as u16).to_le_bytes());
                    trailing = 2;
                } else {
                    out.extend_from_slice(&(*imm as u32).to_le_bytes());
                    trailing = 4;
                }
            }
        },
        _ => return,
    }
    emit_mem_insn(cg, mem, &out, trailing);
}

fn emit_cmp_set_mem(
    cg: &mut Codegen,
    dst: Reg,
    lhs: &Value,
    mem: &MemOperand,
    width: u8,
    signed: bool,
    cc_in: Cc,
) {
    emit_cmp_mem(cg, lhs, mem, width);
    let cc = cc_for_cmp(false, signed, cc_in);
    emit_setcc(cg, cc, dst);
}

#[derive(Clone)]
enum FusedBranchCmp {
    Reg {
        lhs: Value,
        rhs: Value,
        width: u8,
        signed: bool,
        cc: Cc,
    },
    Mem {
        lhs: Value,
        mem: MemOperand,
        width: u8,
        signed: bool,
        cc: Cc,
    },
    Flags {
        cc: Cc,
    },
}

fn swap_branch_cc(cc: Cc) -> Option<Cc> {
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

fn alu_digit(op: AluOp) -> Option<u8> {
    match op {
        AluOp::Add => Some(0),
        AluOp::Or => Some(1),
        AluOp::And => Some(4),
        AluOp::Sub => Some(5),
        AluOp::Xor => Some(6),
    }
}

fn alu_reg_opcode(op: AluOp, width: u8) -> u8 {
    let base = match op {
        AluOp::Add => 0x01,
        AluOp::Or => 0x09,
        AluOp::And => 0x21,
        AluOp::Sub => 0x29,
        AluOp::Xor => 0x31,
    };
    if width == 1 {
        base - 1
    } else {
        base
    }
}

fn emit_alu_imm(cg: &mut Codegen, op: AluOp, dst: u8, imm: i64, width: u8) {
    let Some(digit) = alu_digit(op) else { return };
    let mut out = Vec::new();
    let width = width.max(1);
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, 0, 0, dst, width == 1 && dst >= 4);
    if width == 1 {
        out.push(0x80);
        out.push(modrm_reg(digit, dst));
        out.push(imm as u8);
    } else if imm >= i8::MIN as i64 && imm <= i8::MAX as i64 {
        out.push(0x83);
        out.push(modrm_reg(digit, dst));
        out.push(imm as i8 as u8);
    } else {
        out.push(0x81);
        out.push(modrm_reg(digit, dst));
        if width == 2 {
            out.extend_from_slice(&(imm as i16).to_le_bytes());
        } else {
            out.extend_from_slice(&(imm as i32).to_le_bytes());
        }
    }
    emit(cg, &out);
}

fn emit_alu_reg(cg: &mut Codegen, op: AluOp, dst: u8, src: u8, width: u8) {
    let mut out = Vec::new();
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, src, 0, dst, width == 1 && (src >= 4 || dst >= 4));
    out.push(alu_reg_opcode(op, width));
    out.push(modrm_reg(src, dst));
    emit(cg, &out);
}

fn emit_cmp(cg: &mut Codegen, lhs: Value, rhs: Value, width: u8) {
    let lhs = match lhs {
        Value::Reg(Reg::Phys(PhysReg {
            class: RegClass::Gp,
            num,
        })) => num,
        Value::Imm(_) => return,
        _ => return,
    };
    match rhs {
        Value::Imm(0) => {
            // `cmp r, 0` and `test r, r` set ZF/SF/PF identically and both
            // clear CF/OF, so use the shorter TST encoding (TEST r, r).
            emit_test_self(cg, Reg::Phys(PhysReg::gp(lhs)), width);
        },
        Value::Imm(imm) => {
            let mut out = Vec::new();
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, 0, 0, lhs, width == 1 && lhs >= 4);
            if width == 1 {
                out.push(0x80);
                out.push(modrm_reg(7, lhs));
                out.push(imm as u8);
            } else if imm >= i8::MIN as i64 && imm <= i8::MAX as i64 {
                out.push(0x83);
                out.push(modrm_reg(7, lhs));
                out.push(imm as i8 as u8);
            } else {
                out.push(0x81);
                out.push(modrm_reg(7, lhs));
                if width == 2 {
                    out.extend_from_slice(&(imm as i16).to_le_bytes());
                } else {
                    out.extend_from_slice(&(imm as i32).to_le_bytes());
                }
            }
            emit(cg, &out);
        },
        Value::Reg(Reg::Phys(PhysReg {
            class: RegClass::Gp,
            num: src,
        })) => {
            let mut out = Vec::new();
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, src, 0, lhs, width == 1 && (src >= 4 || lhs >= 4));
            out.push(if width == 1 { 0x38 } else { 0x39 });
            out.push(modrm_reg(src, lhs));
            emit(cg, &out);
        },
        _ => {},
    }
}

fn cc_code(cc: Cc) -> u8 {
    match cc {
        Cc::O => 0x90,
        Cc::No => 0x91,
        Cc::B => 0x92,
        Cc::Ae => 0x93,
        Cc::E => 0x94,
        Cc::Ne => 0x95,
        Cc::Be => 0x96,
        Cc::A => 0x97,
        Cc::S => 0x98,
        Cc::Ns => 0x99,
        Cc::P => 0x9A,
        Cc::Np => 0x9B,
        Cc::L => 0x9C,
        Cc::Ge => 0x9D,
        Cc::Le => 0x9E,
        Cc::G => 0x9F,
    }
}

fn emit_setcc(cg: &mut Codegen, cc: Cc, dst_reg: Reg) {
    let Some(dst) = gp_of(dst_reg) else { return };
    let mut out = Vec::new();
    // setcc r/m8: 0F 9x /0
    push_rex(&mut out, false, 0, 0, dst, dst >= 4);
    out.extend_from_slice(&[0x0F, cc_code(cc)]);
    out.push(modrm_reg(0, dst));
    // movzx dst32, dst8 (32-bit destination zeroes the upper half, so this
    // also produces the full 64-bit 0/1 value with a shorter encoding).
    // Registers 4..7 need a REX prefix to encode spl/bpl/sil/dil; without it
    // the same low-byte encoding decodes as ah/ch/dh/bh.
    push_rex(&mut out, false, dst, 0, dst, dst >= 4);
    out.extend_from_slice(&[0x0F, 0xB6]);
    out.push(modrm_reg(dst, dst));
    emit(cg, &out);
}

fn emit_test_self(cg: &mut Codegen, reg: Reg, width: u8) {
    let Some(n) = gp_of(reg) else { return };
    let mut out = Vec::new();
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, n, 0, n, width == 1 && n >= 4);
    out.push(if width == 1 { 0x84 } else { 0x85 });
    out.push(modrm_reg(n, n));
    emit(cg, &out);
}

fn emit_jcc(cg: &mut Codegen, cc: Cc, target: &str) {
    // Reuse Codegen::jmp_rel32 for the conditions it knows; parity variants
    // are emitted raw with the same rel32 pending-jump contract.
    let jk = match cc {
        Cc::E => Some(JumpKind::Je),
        Cc::Ne => Some(JumpKind::Jne),
        Cc::L => Some(JumpKind::Jl),
        Cc::Le => Some(JumpKind::Jle),
        Cc::G => Some(JumpKind::Jg),
        Cc::Ge => Some(JumpKind::Jge),
        Cc::B => Some(JumpKind::Jb),
        Cc::Ae => Some(JumpKind::Jae),
        Cc::A => Some(JumpKind::Ja),
        Cc::Be => Some(JumpKind::Jbe),
        Cc::Ns => Some(JumpKind::Jns),
        Cc::O => Some(JumpKind::Jo),
        _ => None,
    };
    if let Some(k) = jk {
        cg.jmp_rel32(target, k);
        return;
    }
    let at = cg.pos();
    let bytes = [0x0F, cc_code(cc) - 0x10, 0, 0, 0, 0];
    emit(cg, &bytes);
    cg.pending
        .push(crate::codegen::x86_64::codegen::PendingJump {
            at,
            target: target.to_string(),
            kind: JumpKind::Jne,
            disp_offset: at + 2,
            next_ip: at + 6,
            is_push_imm: false,
        });
}

fn emit_indirect_jmp(cg: &mut Codegen, target: Reg) {
    let Some(r) = gp_of(target) else {
        return;
    };
    if let Some(thunk) = cg.indirect_thunk_sym(r) {
        cg.jmp_external(&thunk);
        return;
    }
    let mut out = Vec::new();
    if r >= 8 {
        out.push(0x41);
    }
    out.push(0xFF);
    out.push(0xE0 | (r & 7)); // jmp *r64
    emit(cg, &out);
}

/// Memory-form indirect jump: `jmp *[mem]`, the shape gcc emits for a
/// computed-goto table dispatch.  `FF /4` selects the ModRM opcode group, so
/// the `reg_field` is 4 and only the memory addressing matters.
fn emit_indirect_jmp_mem(cg: &mut Codegen, mem: &MemOperand) {
    let sym = mem.sym.is_some();
    let base = if sym { 0 } else { gp_of(mem.base).unwrap_or(RSP) };
    let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx.map(|(n, _)| n).unwrap_or(0);
    let mut out = Vec::new();
    if sym || base >= 8 || x >= 8 {
        // 64-bit operand size is implicit for a jmp; the REX only extends the
        // addressing registers.
        push_rex(&mut out, false, 0, x, base, false);
    }
    out.push(0xFF);
    push_mem_modrm(&mut out, 4, base, idx, mem);
    emit_mem_insn(cg, mem, &out, 0);
}

fn emit_push(cg: &mut Codegen, reg: u8) {
    let mut out = Vec::new();
    if reg >= 8 {
        out.push(0x41);
    }
    out.push(0x50 + (reg & 7));
    emit(cg, &out);
}

fn emit_pop(cg: &mut Codegen, reg: u8) {
    let mut out = Vec::new();
    if reg >= 8 {
        out.push(0x41);
    }
    out.push(0x58 + (reg & 7));
    emit(cg, &out);
}

fn emit_le_frame(cg: &mut Codegen, dst: u8, base: u8, disp: i64) {
    let mut out = Vec::new();
    push_rex(&mut out, true, dst, 0, base, false);
    out.push(0x8D);
    push_modrm_mem(&mut out, dst, base, None, disp);
    emit(cg, &out);
}

/// Emit `lea` (width 4/8).  The selector guarantees GP base/index registers,
/// a non-RSP index, legal SIB scale (1/2/4/8) and an i32 displacement; this
/// defensive check keeps malformed IR from silently encoding "no index".
fn emit_lea(cg: &mut Codegen, dst: Reg, base: Reg, index: Option<(Reg, u8)>, disp: i64, width: u8) {
    if width != 4 && width != 8 {
        return;
    }
    if disp < i32::MIN as i64 || disp > i32::MAX as i64 {
        return;
    }
    let Some(d) = gp_of(dst) else { return };
    let Some(base_n) = gp_of(base) else { return };
    let idx_n = match index {
        Some((r, scale)) => {
            let Some(n) = gp_of(r) else { return };
            if n == 4 || !matches!(scale, 1 | 2 | 4 | 8) {
                return;
            }
            Some((n, scale))
        },
        None => None,
    };
    let mut out = Vec::new();
    push_rex(&mut out, width == 8, d, idx_n.map(|(n, _)| n).unwrap_or(0), base_n, false);
    out.push(0x8D);
    push_modrm_mem(&mut out, d, base_n, idx_n, disp);
    emit(cg, &out);
}

fn emit_sub_rsp(cg: &mut Codegen, bytes: i64) {
    if bytes == 0 {
        return;
    }
    if bytes >= i32::MIN as i64 && bytes <= i32::MAX as i64 {
        let mut out = Vec::new();
        push_rex(&mut out, true, 0, 0, RSP, false);
        if bytes <= i8::MAX as i64 {
            out.push(0x83);
            out.push(modrm_reg(5, RSP));
            out.push(bytes as i8 as u8);
        } else {
            out.push(0x81);
            out.push(modrm_reg(5, RSP));
            out.extend_from_slice(&(bytes as i32).to_le_bytes());
        }
        emit(cg, &out);
    }
}

fn emit_add_rsp(cg: &mut Codegen, bytes: i64) {
    if bytes == 0 {
        return;
    }
    if bytes >= i32::MIN as i64 && bytes <= i32::MAX as i64 {
        let mut out = Vec::new();
        push_rex(&mut out, true, 0, 0, RSP, false);
        if bytes <= i8::MAX as i64 {
            out.push(0x83);
            out.push(modrm_reg(0, RSP));
            out.push(bytes as i8 as u8);
        } else {
            out.push(0x81);
            out.push(modrm_reg(0, RSP));
            out.extend_from_slice(&(bytes as i32).to_le_bytes());
        }
        emit(cg, &out);
    }
}

fn emit_ret(cg: &mut Codegen) {
    cg.emit_insn(&Insn::raw_with_gas(&[0xC3], "ret"));
}

fn emit_ud2(cg: &mut Codegen) {
    emit(cg, &[0x0F, 0x0B]);
}

fn emit_imul(cg: &mut Codegen, dst: Reg, src: &Value, width: u8) {
    let Some(d) = gp_of(dst) else { return };
    match src {
        Value::Reg(r) => {
            let Some(s) = gp_of(*r) else { return };
            let mut out = Vec::new();
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, d, 0, s, false);
            out.extend_from_slice(&[0x0F, 0xAF]);
            out.push(modrm_reg(d, s));
            emit(cg, &out);
        },
        Value::Imm(imm) => {
            let mut out = Vec::new();
            if width == 2 {
                out.push(0x66);
            }
            push_rex(&mut out, width == 8, d, 0, d, false);
            if *imm >= i8::MIN as i64 && *imm <= i8::MAX as i64 {
                out.push(0x6B);
                out.push(modrm_reg(d, d));
                out.push(*imm as i8 as u8);
            } else {
                out.push(0x69);
                out.push(modrm_reg(d, d));
                if width == 2 {
                    out.extend_from_slice(&(*imm as i16).to_le_bytes());
                } else {
                    out.extend_from_slice(&(*imm as i32).to_le_bytes());
                }
            }
            emit(cg, &out);
        },
    }
}

fn emit_unary(cg: &mut Codegen, op: UnaryOp, dst: Reg, width: u8) {
    let Some(d) = gp_of(dst) else { return };
    let digit = match op {
        UnaryOp::Not => 2,
        UnaryOp::Neg => 3,
        UnaryOp::BitNot => 2,
    };
    let mut out = Vec::new();
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, 0, 0, d, width == 1 && d >= 4);
    out.push(if width == 1 { 0xF6 } else { 0xF7 });
    out.push(modrm_reg(digit, d));
    emit(cg, &out);
}

fn emit_shift(cg: &mut Codegen, op: ShiftOp, dst: Reg, count: &Value, width: u8) {
    let Some(d) = gp_of(dst) else { return };
    let digit = match op {
        ShiftOp::Shl => 4,
        ShiftOp::Shr => 5,
        ShiftOp::Sar => 7,
    };
    let imm = match count {
        Value::Imm(x) => Some(*x),
        _ => None,
    };
    let mut out = Vec::new();
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, 0, 0, d, width == 1 && d >= 4);
    if let Some(imm) = imm {
        out.push(if width == 1 { 0xC0 } else { 0xC1 });
        out.push(modrm_reg(digit, d));
        out.push(imm as u8);
    } else {
        out.push(if width == 1 { 0xD2 } else { 0xD3 });
        out.push(modrm_reg(digit, d));
    }
    emit(cg, &out);
}

fn emit_div(cg: &mut Codegen, signed: bool, width: u8, divisor: Reg) {
    let Some(d) = gp_of(divisor) else { return };
    let digit = if signed { 7 } else { 6 };
    let mut out = Vec::new();
    if width == 2 {
        out.push(0x66);
    }
    push_rex(&mut out, width == 8, 0, 0, d, false);
    out.push(if width == 1 { 0xF6 } else { 0xF7 });
    out.push(modrm_reg(digit, d));
    emit(cg, &out);
}

/// `mul r/m64`: `%rax * b` -> `%rdx:%rax`.
///
/// Same opcode family as `div` (`F7` with `/4` instead of `/6`) and the same
/// register-direct modrm, so no SIB is needed even when `b` is `%rbp`/`%r12`.
/// The instruction faults on nothing, which is why the lowering may feed it
/// `%rax` straight out of a live range instead of copying to a scratch.
fn emit_mul_wide(cg: &mut Codegen, b: Reg) {
    let Some(d) = gp_of(b) else { return };
    let mut out = Vec::new();
    push_rex(&mut out, true, 0, 0, d, false);
    out.push(0xF7);
    out.push(modrm_reg(4, d));
    emit(cg, &out);
}

fn emit_setrdx_sign(cg: &mut Codegen, width: u8) {
    if width >= 8 {
        emit(cg, &[0x48, 0x99]);
    } else {
        emit(cg, &[0x99]);
    }
}

fn emit_float_alu(cg: &mut Codegen, op: FloatAluOp, dst: Reg, src: Reg, width: u8) {
    let (Some(d), Some(s)) = (xmm_of(dst), xmm_of(src)) else {
        return;
    };
    let (prefix, opc) = match op {
        FloatAluOp::Add => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x58),
        FloatAluOp::Mul => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x59),
        FloatAluOp::Sub => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x5C),
        FloatAluOp::Div => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x5E),
        FloatAluOp::And => (if width == 8 { Some(0x66) } else { None }, 0x54),
        FloatAluOp::Xor => (if width == 8 { Some(0x66) } else { None }, 0x57),
        FloatAluOp::Sqrt => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x51),
        FloatAluOp::Min => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x5D),
        FloatAluOp::Max => (Some(if width == 4 { 0xF3 } else { 0xF2 }), 0x5F),
        // Packed 128-bit SSE2 forms.
        FloatAluOp::PaddB => (Some(0x66), 0xFC),
        FloatAluOp::PaddW => (Some(0x66), 0xFD),
        FloatAluOp::PaddD => (Some(0x66), 0xFE),
        FloatAluOp::PaddQ => (Some(0x66), 0xD4),
        FloatAluOp::PsubB => (Some(0x66), 0xF8),
        FloatAluOp::PsubW => (Some(0x66), 0xF9),
        FloatAluOp::PsubD => (Some(0x66), 0xFA),
        FloatAluOp::PsubQ => (Some(0x66), 0xFB),
        FloatAluOp::Pmullw => (Some(0x66), 0xD5),
        FloatAluOp::Pand => (Some(0x66), 0xDB),
        FloatAluOp::Por => (Some(0x66), 0xEB),
        FloatAluOp::Pxor => (Some(0x66), 0xEF),
        FloatAluOp::AddPs => (None, 0x58),
        FloatAluOp::SubPs => (None, 0x5C),
        FloatAluOp::MulPs => (None, 0x59),
        FloatAluOp::DivPs => (None, 0x5E),
        FloatAluOp::AddPd => (Some(0x66), 0x58),
        FloatAluOp::SubPd => (Some(0x66), 0x5C),
        FloatAluOp::MulPd => (Some(0x66), 0x59),
        FloatAluOp::DivPd => (Some(0x66), 0x5E),
    };
    let mut out = Vec::new();
    if let Some(p) = prefix {
        out.push(p);
    }
    push_rex(&mut out, false, d, 0, s, false);
    out.extend_from_slice(&[0x0F, opc, modrm_reg(d, s)]);
    emit(cg, &out);
}

fn emit_bswap(cg: &mut Codegen, dst: Reg, width: u8, upper_zero: bool) {
    let Some(d) = gp_of(dst) else {
        return;
    };
    let mut out = Vec::new();
    match width {
        2 => {
            out.push(0x66);
            if d >= 8 {
                out.push(0x41);
            }
            out.push(0xC1);
            out.push(0xC0 | (d & 7));
            out.push(0x08);
            if !upper_zero {
                if d >= 8 {
                    out.push(0x45);
                }
                out.push(0x0F);
                out.push(0xB7);
                out.push(0xC0 | ((d & 7) << 3) | (d & 7));
            }
        },
        4 => {
            if d >= 8 {
                out.push(0x41);
            }
            out.push(0x0F);
            out.push(0xC8 + (d & 7));
        },
        _ => {
            out.push(if d >= 8 { 0x49 } else { 0x48 });
            out.push(0x0F);
            out.push(0xC8 + (d & 7));
        },
    }
    emit(cg, &out);
}

fn emit_fence(cg: &mut Codegen) {
    emit(cg, &[0x0F, 0xAE, 0xF0]);
}

fn emit_load_gp_bytes(cg: &mut Codegen, dst: u8, base: Reg, disp: i64, len: u8) {
    if matches!(len, 1 | 2 | 4 | 8) {
        emit_load(cg, Reg::Phys(PhysReg::gp(dst)), base, None, disp, len, false);
        return;
    }
    let mut off = 0i64;
    for w in [4u8, 2, 1] {
        if (len as i64) - off < w as i64 {
            continue;
        }
        if off == 0 {
            emit_load(cg, Reg::Phys(PhysReg::gp(dst)), base, None, disp, w, false);
        } else {
            emit_load(cg, Reg::Phys(PhysReg::gp(11)), base, None, disp + off, w, false);
            emit_shift(cg, ShiftOp::Shl, Reg::Phys(PhysReg::gp(11)), &Value::Imm(off * 8), 8);
            emit_alu_reg(cg, AluOp::Or, dst, 11, 8);
        }
        off += w as i64;
    }
}

fn emit_prefetch(cg: &mut Codegen, base: Reg, write: bool, locality: u8) {
    let Some(d) = gp_of(base) else { return };
    let mut out = Vec::new();
    push_rex(&mut out, false, 0, 0, d, false);
    if write {
        // 0F 0D /1 = prefetchw
        out.push(0x0F);
        out.push(0x0D);
        push_modrm_mem(&mut out, 1, d, None, 0);
    } else {
        // 0F 18 /0=n ta, /1=t0, /2=t1, /3=t2
        let digit = match locality {
            0 => 0,
            1 => 3,
            2 => 2,
            _ => 1,
        };
        out.push(0x0F);
        out.push(0x18);
        push_modrm_mem(&mut out, digit, d, None, 0);
    }
    emit(cg, &out);
}

fn emit_bit_scan(cg: &mut Codegen, dst: Reg, width: u8, leading: bool) {
    let Some(d) = gp_of(dst) else { return };
    let mut out = Vec::new();
    push_rex(&mut out, width == 8, 0, 0, d, false);
    out.extend_from_slice(&[0x0F, if leading { 0xBD } else { 0xBC }]);
    out.push(modrm_reg(d, d));
    emit(cg, &out);
}

fn emit_overflow_op(
    cg: &mut Codegen,
    op: OverflowOpKind,
    result: Reg,
    overflow: Reg,
    lhs: &Value,
    rhs: &Value,
    width: u8,
    signed: bool,
) {
    let Some(d) = gp_of(result) else { return };
    let Some(ovf) = gp_of(overflow) else { return };
    match lhs {
        Value::Reg(r) => {
            if let Some(s) = gp_of(*r) {
                emit_mov_rr(cg, d, s, width);
            }
        },
        Value::Imm(v) => emit_mov_imm(cg, d, *v, width),
    }
    match op {
        OverflowOpKind::Add | OverflowOpKind::Sub => {
            let aop = if matches!(op, OverflowOpKind::Add) {
                AluOp::Add
            } else {
                AluOp::Sub
            };
            match rhs {
                Value::Imm(v) => emit_alu_imm(cg, aop, d, *v, width),
                Value::Reg(r) => {
                    if let Some(s) = gp_of(*r) {
                        emit_alu_reg(cg, aop, d, s, width);
                    }
                },
            }
        },
        OverflowOpKind::Mul => {
            emit_imul(cg, Reg::Phys(PhysReg::gp(d)), rhs, width);
        },
    }
    let cc = if signed { Cc::O } else { Cc::B };
    emit_setcc(cg, cc, Reg::Phys(PhysReg::gp(ovf)));
}

fn emit_float_abs(cg: &mut Codegen, dst: Reg, width: u8) {
    let Some(d) = xmm_of(dst) else { return };
    let mut out = Vec::new();
    if width == 4 {
        out.extend_from_slice(&[0x66, 0x41, 0x0F, 0x7E, modrm_reg(d, 10)]);
        out.extend_from_slice(&[0x41, 0x81, 0xE2]);
        out.extend_from_slice(&0x7fff_ffffu32.to_le_bytes());
        out.extend_from_slice(&[0x66, 0x41, 0x0F, 0x6E, modrm_reg(d, 10)]);
    } else {
        out.extend_from_slice(&[0x66, 0x49, 0x0F, 0x7E, modrm_reg(d, 10)]);
        out.extend_from_slice(&[0x49, 0x0F, 0xBA, 0xF2, 0x3F]); // btr r10, 63
        out.extend_from_slice(&[0x66, 0x49, 0x0F, 0x6E, modrm_reg(d, 10)]);
    }
    emit(cg, &out);
}

fn emit_float_round(cg: &mut Codegen, dst: Reg, width: u8, mode: u8) {
    let Some(d) = xmm_of(dst) else { return };
    let mut out = Vec::new();
    // roundsd/roundss: 66 [REX.R] 0F 3A 0B/0A /r imm8
    out.push(0x66);
    if d >= 8 {
        out.push(0x44);
    }
    out.extend_from_slice(&[0x0F, 0x3A, if width == 4 { 0x0A } else { 0x0B }]);
    out.push(modrm_reg(d, d));
    out.push(mode);
    emit(cg, &out);
}

fn emit_float_neg(cg: &mut Codegen, dst: Reg, width: u8) {
    let Some(d) = xmm_of(dst) else { return };
    // Move the scalar through reserved scratch %r10 and toggle the sign bit.
    // This avoids an aligned 16-byte SSE memory operand (rodata constants are
    // not guaranteed 16-byte aligned) and never touches live allocated regs.
    let mut out = Vec::new();
    if width == 4 {
        // movd r10d, xmm_d : 66 41 0F 7E /r (reg=xmm, rm=r10) -- store form
        out.extend_from_slice(&[0x66, 0x41, 0x0F, 0x7E, modrm_reg(d, 10)]);
        // xor r10d, 0x80000000 : 41 81 F2 imm32
        out.extend_from_slice(&[0x41, 0x81, 0xF2]);
        out.extend_from_slice(&0x8000_0000u32.to_le_bytes());
        // movd xmm_d, r10d : 66 41 0F 6E /r
        out.extend_from_slice(&[0x66, 0x41, 0x0F, 0x6E, modrm_reg(d, 10)]);
        emit(cg, &out);
    } else {
        // movq r10, xmm_d : 66 49 0F 7E /r
        out.extend_from_slice(&[0x66, 0x49, 0x0F, 0x7E, modrm_reg(d, 10)]);
        // btc r10, 63 : 49 0F BA FA 3F
        out.extend_from_slice(&[0x49, 0x0F, 0xBA, 0xFA, 0x3F]);
        // movq xmm_d, r10 : 66 49 0F 6E /r
        out.extend_from_slice(&[0x66, 0x49, 0x0F, 0x6E, modrm_reg(d, 10)]);
        emit(cg, &out);
    }
}

fn emit_float_const(cg: &mut Codegen, dst: Reg, bits: u64, width: u8) {
    let Some(d) = xmm_of(dst) else { return };
    let bytes_data: Vec<u8> = if width == 4 {
        (bits as u32).to_le_bytes().to_vec()
    } else {
        bits.to_le_bytes().to_vec()
    };
    let key = format!(
        "f_{}",
        bytes_data
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>()
    )
    .into_bytes();
    if !cg.string_pool.contains_key(&key) {
        let o = cg.rodata.len() as u64;
        cg.rodata.extend_from_slice(&bytes_data);
        cg.string_pool.insert(key.clone(), o);
    }
    let off = cg.string_pool[&key];
    let prefix = if width == 4 { 0xF3 } else { 0xF2 };
    let bytes = [prefix, 0x0F, 0x10, 0x05 | ((d & 7) << 3), 0, 0, 0, 0];
    if let Some(at) = cg.emit_insn_head(&Insn::raw_bytes(&bytes)) {
        cg.float_refs.push((at, off));
    }
}

fn emit_int_extend(
    cg: &mut Codegen,
    dst: u8,
    src: u8,
    from_width: u8,
    from_signed: bool,
    to_width: u8,
    to_signed: bool,
) {
    let mut out = Vec::new();
    if to_width > from_width {
        match from_width {
            1 if from_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xBE, modrm_reg(dst, src)]);
            },
            1 => {
                // movzbl r/m8, r32: only the source byte operand needs the
                // existence REX prefix for spl/bpl/sil/dil; the destination
                // reg field is 32-bit and r8..r15 get REX.R automatically.
                push_rex(&mut out, false, dst, 0, src, src >= 4);
                out.extend_from_slice(&[0x0F, 0xB6, modrm_reg(dst, src)]);
            },
            2 if from_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xBF, modrm_reg(dst, src)]);
            },
            2 => {
                push_rex(&mut out, false, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xB7, modrm_reg(dst, src)]);
            },
            4 if from_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.push(0x63);
                out.push(modrm_reg(dst, src));
            },
            4 => {
                push_rex(&mut out, false, dst, 0, src, false);
                out.push(0x8B);
                out.push(modrm_reg(dst, src));
            },
            _ => {
                push_rex(&mut out, true, src, 0, dst, false);
                out.push(0x89);
                out.push(modrm_reg(src, dst));
            },
        }
    } else {
        match to_width {
            1 if to_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xBE, modrm_reg(dst, src)]);
            },
            1 => {
                push_rex(&mut out, false, dst, 0, src, src >= 4);
                out.extend_from_slice(&[0x0F, 0xB6, modrm_reg(dst, src)]);
            },
            2 if to_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xBF, modrm_reg(dst, src)]);
            },
            2 => {
                push_rex(&mut out, false, dst, 0, src, false);
                out.extend_from_slice(&[0x0F, 0xB7, modrm_reg(dst, src)]);
            },
            4 if to_signed => {
                push_rex(&mut out, true, dst, 0, src, false);
                out.push(0x63);
                out.push(modrm_reg(dst, src));
            },
            4 => {
                push_rex(&mut out, false, dst, 0, src, false);
                out.push(0x8B);
                out.push(modrm_reg(dst, src));
            },
            _ => {
                push_rex(&mut out, true, src, 0, dst, false);
                out.push(0x89);
                out.push(modrm_reg(src, dst));
            },
        }
    }
    emit(cg, &out);
}

fn emit_convert(cg: &mut Codegen, dst: Reg, src: &Value, from: CvtType, to: CvtType) {
    let src = match src {
        Value::Reg(r) => *r,
        Value::Imm(imm) => {
            // Materialise integer constant directly into destination.
            if !to.is_float {
                if let Some(d) = gp_of(dst) {
                    emit_mov_imm(cg, d, *imm, to.width);
                }
            }
            return;
        },
    };
    if !from.is_float && !to.is_float {
        let (Some(d), Some(s)) = (gp_of(dst), gp_of(src)) else {
            return;
        };
        emit_int_extend(cg, d, s, from.width, from.signed, to.width, to.signed);
        return;
    }
    if from.is_float && to.is_float {
        let (Some(d), Some(s)) = (xmm_of(dst), xmm_of(src)) else {
            return;
        };
        if from.width == to.width {
            emit_mov_xmm_rr(cg, d, s, to.width);
        } else if from.width == 4 {
            // cvtss2sd xmm, xmm: F3 0F 5A /r
            let mut out = Vec::new();
            out.push(0xF3);
            push_rex(&mut out, false, d, 0, s, false);
            out.extend_from_slice(&[0x0F, 0x5A, modrm_reg(d, s)]);
            emit(cg, &out);
        } else {
            // cvtsd2ss xmm, xmm: F2 0F 5A /r
            let mut out = Vec::new();
            out.push(0xF2);
            push_rex(&mut out, false, d, 0, s, false);
            out.extend_from_slice(&[0x0F, 0x5A, modrm_reg(d, s)]);
            emit(cg, &out);
        }
        return;
    }
    if !from.is_float && to.is_float {
        let (Some(d), Some(s)) = (xmm_of(dst), gp_of(src)) else {
            return;
        };
        // cvtsi2ss/sd xmm, r/m32/64.  Unsigned 32-bit values need a 64-bit
        // signed operand: zero-extend into the reserved caller-saved scratch
        // %r10 first so values >= 2^31 stay positive.
        let mut src_reg = s;
        let mut wide = from.width == 8;
        if !from.signed && from.width <= 4 {
            emit_mov_rr(cg, 10, s, 4);
            src_reg = 10;
            wide = true;
        }
        let mut out = Vec::new();
        out.push(if to.width == 4 { 0xF3 } else { 0xF2 });
        push_rex(&mut out, wide, d, 0, src_reg, false);
        out.extend_from_slice(&[0x0F, 0x2A, modrm_reg(d, src_reg)]);
        emit(cg, &out);
        return;
    }
    if from.is_float && !to.is_float {
        let (Some(d), Some(s)) = (gp_of(dst), xmm_of(src)) else {
            return;
        };
        let mut out = Vec::new();
        out.push(if from.width == 4 { 0xF3 } else { 0xF2 });
        let wide = to.width == 8 || (!to.signed && to.width == 4);
        push_rex(&mut out, wide, d, 0, s, false);
        out.extend_from_slice(&[0x0F, 0x2C, modrm_reg(d, s)]);
        emit(cg, &out);
    }
}

fn emit_mov(cg: &mut Codegen, dst: Reg, src: &Value, width: u8) {
    match src {
        Value::Imm(imm) => {
            if let Some(d) = gp_of(dst) {
                emit_mov_imm(cg, d, *imm, width);
            }
        },
        Value::Reg(Reg::Phys(p)) => match (dst, p.class) {
            (Reg::Phys(dp), RegClass::Xmm) if dp.class == RegClass::Xmm => {
                emit_mov_xmm_rr(cg, dp.num, p.num, width);
            },
            (Reg::Phys(dp), RegClass::Gp) if dp.class == RegClass::Gp => {
                emit_mov_rr(cg, dp.num, p.num, width);
            },
            _ => {},
        },
        _ => {},
    }
}

fn cvt_from_reg(mir: &MirFunction, r: Reg) -> CvtType {
    match r {
        Reg::Virt(v) => {
            let info = &mir.vregs[v as usize];
            CvtType {
                width: info.width,
                signed: info.ty.as_ref().map(|_| true).unwrap_or(false),
                is_float: info.class == RegClass::Xmm,
            }
        },
        Reg::Phys(p) => CvtType {
            width: p.class_width(),
            signed: p.class == RegClass::Gp,
            is_float: p.class == RegClass::Xmm,
        },
    }
}

fn arg_cc_for_float(cc: Cc) -> Cc {
    match cc {
        Cc::L => Cc::B,
        Cc::Le => Cc::Be,
        Cc::G => Cc::A,
        Cc::Ge => Cc::Ae,
        other => other,
    }
}

fn ceil_imm(imm: i64, width: u8) -> i64 {
    if width == 8 {
        imm
    } else {
        imm as i32 as i64
    }
}

fn prepare_cmp(cc_in: Cc, lhs: Value, rhs: Value, width: u8, signed: bool) -> (Cc, Value, Value) {
    let (cc, lhs, rhs) = match (&lhs, &rhs) {
        (Value::Imm(_), Value::Reg(_)) => {
            let rev = match cc_in {
                Cc::L => Cc::G,
                Cc::Le => Cc::Ge,
                Cc::G => Cc::L,
                Cc::Ge => Cc::Le,
                Cc::B => Cc::A,
                Cc::Be => Cc::Ae,
                Cc::A => Cc::B,
                Cc::Ae => Cc::Be,
                other => other,
            };
            (rev, rhs, lhs)
        },
        _ => (cc_in, lhs, rhs),
    };
    let cc = if signed {
        cc
    } else {
        match cc {
            Cc::L => Cc::B,
            Cc::Le => Cc::Be,
            Cc::G => Cc::A,
            Cc::Ge => Cc::Ae,
            other => other,
        }
    };
    let rhs = match rhs {
        Value::Imm(x) if width == 8 => Value::Imm(ceil_imm(x, 8)),
        other => other,
    };
    (cc, lhs, rhs)
}

fn emit_cmp_prepared(cg: &mut Codegen, lhs: Value, rhs: Value, width: u8) -> Value {
    let lhs = if let Value::Imm(x) = lhs {
        // Both sides immediate: materialise the left one in the reserved
        // scratch register so flags are actually produced.
        emit_mov_imm(cg, 10, x, if width == 8 { 8 } else { 4 });
        Value::Reg(Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)))
    } else {
        lhs
    };
    emit_cmp(cg, lhs.clone(), rhs, width);
    lhs
}

fn emit_cmp_set(
    cg: &mut Codegen,
    dst: Reg,
    lhs: Value,
    rhs: Value,
    width: u8,
    signed: bool,
    is_float: bool,
    cc_in: Cc,
) {
    if is_float {
        let (
            Value::Reg(Reg::Phys(PhysReg {
                class: RegClass::Xmm,
                num: l,
            })),
            Value::Reg(Reg::Phys(PhysReg {
                class: RegClass::Xmm,
                num: r,
            })),
        ) = (lhs, rhs)
        else {
            return;
        };
        let Some(d) = gp_of(dst) else { return };
        // Select an ordered single-condition encoding where possible.
        // UCOMISD sets CF=ZF=PF=1 on unordered, so SETA/SETAE already
        // reject NaN.  For `<`/`<=` swap the operands and use SETA/SETAE.
        let (cl, cr, single_cc, need_parity) = match cc_in {
            Cc::G | Cc::A => (l, r, Cc::A, false),
            Cc::Ge | Cc::Ae => (l, r, Cc::Ae, false),
            Cc::L | Cc::B => (r, l, Cc::A, false),
            Cc::Le | Cc::Be => (r, l, Cc::Ae, false),
            Cc::P => (l, r, Cc::P, false),
            Cc::Np => (l, r, Cc::Np, false),
            Cc::E | Cc::Ne => (l, r, cc_in, true),
            _ => (l, r, arg_cc_for_float(cc_in), false),
        };
        let mut out = Vec::new();
        if width == 8 {
            // ucomisd is 66 0F 2E /r
            out.push(0x66);
        }
        push_rex(&mut out, false, cl, 0, cr, false);
        out.extend_from_slice(&[0x0F, 0x2E, modrm_reg(cl, cr)]);
        emit(cg, &out);
        if need_parity {
            // Ordered equality/inequality: only the rare NaN path differs
            // from the single SETcc result.  Keep the common ordered path
            // straight-line and avoid a GP scratch register.
            let ordered = cg.fresh_label();
            let done = cg.fresh_label();
            emit_jcc(cg, Cc::Np, &ordered);
            let cold = if matches!(cc_in, Cc::Ne) { 1 } else { 0 };
            emit_mov_imm(cg, d, cold, 4);
            cg.jmp_rel32(&done, JumpKind::Jmp);
            cg.label(&ordered);
            emit_setcc(cg, single_cc, dst);
            cg.label(&done);
        } else {
            emit_setcc(cg, single_cc, dst);
        }
        return;
    }
    let (cc, lhs, rhs) = prepare_cmp(cc_in, lhs, rhs, width, signed);
    let _ = emit_cmp_prepared(cg, lhs, rhs, width);
    emit_setcc(cg, cc, dst);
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

fn emit_cmov_rr(cg: &mut Codegen, cc: Cc, dst: u8, src: u8, width: u8) {
    let mut out = Vec::new();
    // CMOVcc r, r/m: destination is the ModRM.reg field, source is r/m.
    push_rex(&mut out, width == 8, dst, 0, src, false);
    out.push(0x0F);
    out.push(0x40 | (cc_code(cc) - 0x90));
    out.push(modrm_reg(dst, src));
    emit(cg, &out);
}

fn emit_cmov_mem(cg: &mut Codegen, cc: Cc, dst: u8, mem: &MemOperand) {
    let sym = mem.sym.is_some();
    let base = if sym { 0 } else { gp_of(mem.base).unwrap_or(RSP) };
    let idx = mem.index.and_then(|(r, s)| gp_of(r).map(|n| (n, s)));
    let x = idx.map(|(n, _)| n).unwrap_or(0);
    let mut out = Vec::new();
    push_rex(&mut out, mem.width == 8, dst, x, base, false);
    out.push(0x0F);
    out.push(0x40 | (cc_code(cc) - 0x90));
    push_mem_modrm(&mut out, dst, base, idx, mem);
    emit_mem_insn(cg, mem, &out, 0);
}

fn emit_cmov_value(cg: &mut Codegen, dst: Reg, cc: Cc, then_: &Value, else_: &Value, width: u8) {
    let Some(d) = gp_of(dst) else { return };
    let opw = if width == 8 { 8 } else { 4 };
    let alias_then = match then_ {
        Value::Reg(r) => gp_of(*r) == Some(d),
        _ => false,
    };
    if alias_then {
        let inv = invert_cc(cc);
        match else_ {
            Value::Reg(r) => {
                if let Some(s) = gp_of(*r) {
                    emit_cmov_rr(cg, inv, d, s, opw);
                }
            },
            Value::Imm(x) => {
                emit_mov_imm(cg, 10, *x, opw);
                emit_cmov_rr(cg, inv, d, 10, opw);
            },
        }
        return;
    }
    match else_ {
        Value::Reg(r) => {
            if let Some(s) = gp_of(*r) {
                // When dst already aliases the else arm, any self move is
                // redundant (even width-4: value bits are already there and
                // the following cmov/return only observes the configured
                // width).
                if s != d {
                    emit_mov_rr(cg, d, s, opw);
                }
            }
        },
        Value::Imm(x) => emit_mov_imm(cg, d, *x, opw),
    }
    match then_ {
        Value::Reg(r) => {
            if let Some(s) = gp_of(*r) {
                emit_cmov_rr(cg, cc, d, s, opw);
            }
        },
        Value::Imm(x) => {
            emit_mov_imm(cg, 10, *x, opw);
            emit_cmov_rr(cg, cc, d, 10, opw);
        },
    }
}

fn emit_prologue(cg: &mut Codegen, layout: &FrameLayout) -> u64 {
    let start = cg.pos();
    let frame_base = Reg::Phys(layout.base);
    if layout.base.num == RSP {
        emit_sub_rsp(cg, layout.frame_size);
    } else if layout.frame_pointer {
        emit_push(cg, RBP);
        emit_push(cg, R13);
        emit_mov_rr(cg, R13, RSP, 8);
        emit_sub_rsp(cg, layout.frame_size);
    } else {
        emit_push(cg, R13);
        emit_mov_rr(cg, R13, RSP, 8);
        emit_sub_rsp(cg, layout.frame_size);
    }
    for (reg, off) in &layout.saved_regs {
        if reg.class == RegClass::Gp {
            emit_store(cg, frame_base, None, *off, &Value::Reg(Reg::Phys(*reg)), 8);
        }
    }
    cg.pos() - start
}

fn emit_epilogue(cg: &mut Codegen, layout: &FrameLayout) {
    if layout.prologue_block.is_none() {
        return;
    }
    let frame_base = Reg::Phys(layout.base);
    for (reg, off) in layout.saved_regs.iter().rev() {
        if reg.class == RegClass::Gp {
            emit_load(cg, Reg::Phys(*reg), frame_base, None, *off, 8, false);
        }
    }
    // The MIR frame has no dynamic stack adjustments, so the epilogue can
    // always restore rsp by a tracked `add` (objtool-friendly).
    emit_add_rsp(cg, layout.frame_size);
    if layout.base.num != RSP {
        emit_pop(cg, R13);
        if layout.frame_pointer {
            emit_pop(cg, RBP);
        }
    }
}

fn dwarf_reg_of_gp(n: u8) -> Option<u8> {
    // SysV x86_64 DWARF register numbers.
    match n {
        0 => Some(0),      // rax
        2 => Some(1),      // rdx
        1 => Some(2),      // rcx
        3 => Some(3),      // rbx
        6 => Some(4),      // rsi
        7 => Some(5),      // rdi
        5 => Some(6),      // rbp
        4 => Some(7),      // rsp
        8..=15 => Some(n), // r8..r15
        _ => None,
    }
}

fn tail_call_parts(
    mir: &MirFunction,
    layout: &FrameLayout,
    inst: &MirInst,
    ret_val: &Option<Value>,
) -> Option<(Option<String>, Option<Reg>)> {
    if mir.is_variadic
        || mir.is_noreturn
        || layout.escaped_frame_addr
        || (!matches!(mir.ret_ty, Type::Void) && lower::scalar_of(&mir.ret_ty).is_none())
    {
        return None;
    }
    let MirInstKind::Call {
        direct,
        indirect,
        stack_bytes,
        ret,
        ..
    } = &inst.kind
    else {
        return None;
    };
    if *stack_bytes != 0 {
        return None;
    }
    let ret_ok = match ret_val {
        None => true,
        Some(Value::Reg(Reg::Phys(p))) => ret.as_ref().is_some_and(|r| r == p),
        _ => false,
    };
    let target_ok = direct.is_some()
        || indirect.is_some_and(|r| {
            matches!(
                r,
                Reg::Phys(p)
                    if p.class == RegClass::Gp
                        && matches!(p.num, 0 | 1 | 2 | 6 | 7 | 8 | 9 | 10 | 11)
            )
        });
    if ret_ok && target_ok {
        Some((direct.clone(), *indirect))
    } else {
        None
    }
}

/// Outermost natural-loop headers (targets of DFS back edges).  Inner-loop
/// headers are intentionally left unaligned: their padding executes on every
/// outer iteration when entered by fallthrough, costing more than the
/// alignment saves on small loops.
fn mir_loop_headers(mir: &MirFunction) -> Vec<bool> {
    let n = mir.blocks.len();
    let mut headers = vec![false; n];
    if n == 0 || (mir.entry as usize) >= n {
        return headers;
    }
    let mut color = vec![0u8; n];
    let mut back_edges: Vec<(u32, u32)> = Vec::new();
    fn dfs(u: u32, mir: &MirFunction, color: &mut [u8], back_edges: &mut Vec<(u32, u32)>) {
        color[u as usize] = 1;
        for v in mir.succs(u) {
            if (v as usize) >= color.len() {
                continue;
            }
            match color[v as usize] {
                0 => dfs(v, mir, color, back_edges),
                1 => back_edges.push((u, v)),
                _ => {},
            }
        }
        color[u as usize] = 2;
    }
    dfs(mir.entry, mir, &mut color, &mut back_edges);
    let mut all: Vec<u32> = back_edges.iter().map(|&(_, h)| h).collect();
    all.sort_unstable();
    all.dedup();
    if all.len() <= 1 {
        for h in all {
            if (h as usize) < n {
                headers[h as usize] = true;
            }
        }
        return headers;
    }
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for b in 0..n {
        for s in mir.succs(b as u32) {
            if (s as usize) < n {
                preds[s as usize].push(b as u32);
            }
        }
    }
    for &h in &all {
        if (h as usize) < n {
            headers[h as usize] = true;
        }
    }
    for &(latch, header) in &back_edges {
        let mut seen = vec![false; n];
        seen[header as usize] = true;
        if latch != header {
            seen[latch as usize] = true;
            let mut stack = vec![latch];
            while let Some(b) = stack.pop() {
                if (b as usize) >= n {
                    continue;
                }
                for &p in &preds[b as usize] {
                    if (p as usize) < n && !seen[p as usize] {
                        seen[p as usize] = true;
                        stack.push(p);
                    }
                }
            }
        }
        for &h2 in &all {
            if h2 != header && seen[h2 as usize] {
                headers[h2 as usize] = false;
            }
        }
    }
    headers
}

/// Emit x86 multi-byte NOPs so alignment padding costs one decode slot per
/// 9 bytes instead of one per byte.
fn emit_align_nops(cg: &mut Codegen, alignment: u32) {
    if alignment <= 1 {
        return;
    }
    let pos = cg.code.len();
    let misalign = pos % alignment as usize;
    if misalign == 0 {
        return;
    }
    let mut pad = alignment as usize - misalign;
    while pad > 0 {
        let n = pad.min(9);
        let seq: &[u8] = match n {
            1 => &[0x90],
            2 => &[0x66, 0x90],
            3 => &[0x0F, 0x1F, 0x00],
            4 => &[0x0F, 0x1F, 0x40, 0x00],
            5 => &[0x0F, 0x1F, 0x44, 0x00, 0x00],
            6 => &[0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
            7 => &[0x0F, 0x1F, 0x80, 0x00, 0x00, 0x00, 0x00],
            8 => &[0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
            _ => &[0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        };
        cg.code.extend_from_slice(seq);
        pad -= n;
    }
}

fn emit_function_body(
    cg: &mut Codegen,
    mir: &MirFunction,
    layout: &FrameLayout,
    func_start: u64,
) -> u64 {
    let mut prologue_end = 0u64;
    let order = &layout.emit_order;
    let loop_headers = mir_loop_headers(mir);
    static ALIGN_ENV: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let env_align = *ALIGN_ENV.get_or_init(|| {
        std::env::var("DCC_MIR_ALIGN_LOOPS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
    });
    let loop_align: u32 = if cg.target.align_loops > 1 {
        cg.target.align_loops
    } else if let Some(a) = env_align {
        if a <= 1 {
            1
        } else {
            a.min(32).next_power_of_two()
        }
    } else if cg.opt_level >= 2
        && cg.debug_level == 0
        && !mir.is_cold
        && (mir.blocks.len() >= 256 || mir.is_hot)
    {
        // Default-align loop headers in large dispatch functions and in
        // PGO-hot functions.  In small unprofiled functions the layout and
        // padding perturbation can cost more than it saves; cold functions
        // stay compact.  `-falign-loops` remains the explicit per-TU override.
        16
    } else {
        1
    };
    if mir.is_naked {
        for &bid in order {
            let bb = &mir.blocks[bid as usize];
            for inst in &bb.insts {
                emit_inst(cg, mir, layout, inst, bb);
            }
        }
        return cg.pos().saturating_sub(func_start);
    }
    let mut prologue_done = layout.prologue_block.is_none();
    let fallthrough_equiv = |idx: usize| -> Option<u32> {
        let j = idx + 1;
        if j >= order.len() {
            return None;
        }
        let b = &mir.blocks[order[j] as usize];
        let has_prologue = layout.prologue_block == Some(order[j]);
        let has_epilogue = layout.restore_blocks.contains(&order[j]);
        if has_prologue || has_epilogue || !b.insts.is_empty() {
            return Some(order[j]);
        }
        match &b.term {
            MirTerm::Jmp(t) => Some(*t),
            _ => Some(order[j]),
        }
    };
    for (order_idx, &bid) in order.iter().enumerate() {
        let bb = &mir.blocks[bid as usize];
        if loop_align > 1
            && loop_headers.get(bid as usize).copied().unwrap_or(false)
            && bid != mir.entry
            && layout.prologue_block != Some(bid)
            && !layout.restore_blocks.contains(&bid)
        {
            emit_align_nops(cg, loop_align);
        }
        cg.label(&bb.label);
        // Source-level label blocks (`label.<name>` after SSA linearisation) may
        // be referenced from static jump tables via `&&label` (pre-registered
        // by the ELF backend under `.Ll_<func>_.<label>`).  Register that alias
        // at the same code offset so data->text relocations resolve.
        if let Some(src_label) = bb.name.strip_prefix("label.") {
            if let Some(&off) = cg.labels.get(&bb.label) {
                // Depending on whether the AST label rewrite ran before static
                // local analysis, `&&label` initializers reference either the
                // original source name or the `label.`-prefixed block name.
                cg.labels
                    .insert(format!(".Ll_{}_.{}", mir.name, bb.name), off);
                cg.labels
                    .insert(format!(".Ll_{}_.{}", mir.name, src_label), off);
            }
        }
        if !prologue_done && layout.prologue_block == Some(bid) {
            let _ = emit_prologue(cg, layout);
            prologue_end = cg.pos().saturating_sub(func_start);
            prologue_done = true;
        }
        let inst_len = bb.insts.len();
        let mut fused_cmp = match (&bb.term, bb.insts.last()) {
            (MirTerm::Branch { cond, .. }, Some(inst)) if inst.branch_only => match &inst.kind {
                MirInstKind::CmpSet {
                    dst,
                    lhs,
                    rhs,
                    width,
                    signed,
                    is_float: false,
                    cc,
                } if dst == cond => Some(FusedBranchCmp::Reg {
                    lhs: lhs.clone(),
                    rhs: rhs.clone(),
                    width: *width,
                    signed: *signed,
                    cc: *cc,
                }),
                MirInstKind::CmpSetMem {
                    dst,
                    lhs,
                    mem,
                    width,
                    signed,
                    cc,
                } if dst == cond => Some(FusedBranchCmp::Mem {
                    lhs: lhs.clone(),
                    mem: *mem,
                    width: *width,
                    signed: *signed,
                    cc: *cc,
                }),
                _ => None,
            },
            _ => None,
        };
        // `and/or/xor dst, ...` already sets SF/ZF/CF/OF exactly as
        // `cmp dst, 0` would (CF=OF=0, SF/ZF/PF from the result), so a
        // branch-only zero compare immediately after it can reuse the flags
        // and avoid the extra `cmp $0`.
        if let (
            MirTerm::Branch { .. },
            Some(FusedBranchCmp::Reg {
                lhs,
                rhs,
                width,
                signed,
                cc,
            }),
        ) = (&bb.term, fused_cmp.as_ref())
        {
            if inst_len >= 2 && bb.insts[inst_len - 2].call_group.is_none() {
                let (reg, cc0) = match (lhs, rhs) {
                    (Value::Reg(r), Value::Imm(0)) => Some((*r, *cc)),
                    (Value::Imm(0), Value::Reg(r)) => swap_branch_cc(*cc).map(|c| (*r, c)),
                    _ => None,
                }
                .unwrap_or((Reg::Virt(u32::MAX), *cc));
                let is_zero_cmp = matches!(
                    (lhs, rhs),
                    (Value::Reg(_), Value::Imm(0)) | (Value::Imm(0), Value::Reg(_))
                );
                // `cond` is the compare's own result register (the fusion above
                // only builds `FusedBranchCmp` when `dst == cond`), so the only
                // register identity that matters here is that the ALU wrote the
                // value the compare tests.  Requiring `cond == adst` asked for
                // the bool result and the arithmetic result to be the same
                // virtual register, which never holds: it silently disabled this
                // fusion everywhere, leaving `and r,imm` followed by a separate
                // `test r,r` instead of the single branch gcc emits.
                //
                // A comparison against zero reads only ZF/SF (and CF for the
                // unsigned forms), and `and`/`or`/`xor` set ZF/SF/PF from the
                // result with CF=OF=0 — which is exactly what `cmp r, 0` would
                // have produced, including the trivially-false `B` and
                // trivially-true `Ae` a zero compare degenerates to.
                // Measured on sqlite3 -O2 (pinned core, interleaved `perf stat -e
                // cycles`, 24 rounds): dropping the redundant flags-consuming
                // `cmp r, 0` is worth ~1% of total cycles and 918 static
                // instructions.  An earlier reading of "slower" came from
                // comparing a build where this fusion *partly fired* — the old
                // criterion also required `cond == adst`, which happened to be
                // satisfiable only after register allocation collapsed the
                // AND's destination, the compare and the branch condition onto
                // one physical register.  With the criterion fixed the fusion
                // fires uniformly, so the honest comparison is on-vs-off on the
                // same build; `DCC_MIR_ALU_FLAGS=0` disables it for A/B.
                static ALU_FLAGS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                let alu_flags_on = *ALU_FLAGS
                    .get_or_init(|| std::env::var("DCC_MIR_ALU_FLAGS").as_deref() != Ok("0"));
                if is_zero_cmp && alu_flags_on {
                    if let MirInstKind::Alu {
                        op: AluOp::And | AluOp::Or | AluOp::Xor,
                        dst: adst,
                        width: aw,
                        ..
                    } = &bb.insts[inst_len - 2].kind
                    {
                        if *adst == reg && *aw == *width {
                            fused_cmp = Some(FusedBranchCmp::Flags {
                                cc: cc_for_cmp(false, *signed, cc0),
                            });
                        }
                    }
                }
            }
        }
        let (tail_call, tail_restore) = match (&bb.term, bb.insts.last()) {
            (MirTerm::Ret { val, .. }, Some(inst)) if inst_len > 0 => {
                match tail_call_parts(mir, layout, inst, val) {
                    Some(tc) => (Some(tc), layout.restore_blocks.contains(&bid)),
                    None => (None, false),
                }
            },
            (MirTerm::Jmp(t), Some(inst)) if inst_len > 0 => {
                let mut found = (None, false);
                if let Some(tb) = mir.blocks.get(*t as usize) {
                    if tb.insts.is_empty() && layout.prologue_block != Some(*t) {
                        if let MirTerm::Ret { val: tval, .. } = &tb.term {
                            let restore_b = layout.restore_blocks.contains(&bid);
                            let restore_t = layout.restore_blocks.contains(t);
                            // If only the shared ret block restores, tail-calling
                            // from here would duplicate its epilogue at every
                            // predecessor; leave those paths on the shared tail.
                            if (restore_b || !restore_t)
                                && layout.restore_blocks.contains(&bid) == restore_b
                            {
                                if let Some(tc) = tail_call_parts(mir, layout, inst, tval) {
                                    found = (Some(tc), restore_b || restore_t);
                                }
                            }
                        }
                    }
                }
                found
            },
            _ => (None, false),
        };
        for (i, inst) in bb.insts.iter().enumerate() {
            if (fused_cmp.is_some() || tail_call.is_some()) && i + 1 == inst_len {
                continue;
            }
            emit_inst(cg, mir, layout, inst, bb);
        }
        match &bb.term {
            MirTerm::Jmp(t) => {
                if let Some((direct, indirect)) = tail_call {
                    if tail_restore {
                        emit_epilogue(cg, layout);
                    }
                    if let Some(name) = direct {
                        cg.jmp_external(&name);
                    } else if let Some(r) = indirect {
                        emit_indirect_jmp(cg, r);
                    }
                    continue;
                }
                let restore = layout.restore_blocks.contains(&bid);
                if restore {
                    emit_epilogue(cg, layout);
                }
                if !restore && fallthrough_equiv(order_idx) == Some(*t) {
                    // fallthrough
                } else {
                    let target = &mir.blocks[*t as usize].label;
                    cg.jmp_rel32(target, JumpKind::Jmp);
                }
            },
            MirTerm::Branch { cond, width, t, f } => {
                let tl = &mir.blocks[*t as usize].label;
                let fl = &mir.blocks[*f as usize].label;
                let next = fallthrough_equiv(order_idx);
                if let Some(fc) = fused_cmp.clone() {
                    let pcc = match fc {
                        FusedBranchCmp::Reg {
                            lhs,
                            rhs,
                            width,
                            signed,
                            cc,
                        } => {
                            let (pcc, pl, pr) = prepare_cmp(cc, lhs, rhs, width, signed);
                            let _ = emit_cmp_prepared(cg, pl, pr, width);
                            pcc
                        },
                        FusedBranchCmp::Mem {
                            lhs,
                            mem,
                            width,
                            signed,
                            cc,
                        } => {
                            emit_cmp_mem(cg, &lhs, &mem, width);
                            cc_for_cmp(false, signed, cc)
                        },
                        FusedBranchCmp::Flags { cc } => cc,
                    };
                    if t == f {
                        if next != Some(*t) {
                            cg.jmp_rel32(tl, JumpKind::Jmp);
                        }
                    } else if next == Some(*t) {
                        // Fall through on true; jump to false when condition is inverted.
                        emit_jcc(cg, invert_cc(pcc), fl);
                    } else if next == Some(*f) {
                        emit_jcc(cg, pcc, tl);
                    } else {
                        // Prefer the inverted condition to the false edge so unsigned
                        // comparisons surface as `jae`/`jnb` directly.
                        emit_jcc(cg, invert_cc(pcc), fl);
                        cg.jmp_rel32(tl, JumpKind::Jmp);
                    }
                } else {
                    // No `CmpSet` fed this branch: the condition register *is*
                    // the value being tested (`if (x & 0x80)`, `if (a | b)`).
                    // The emitter would otherwise add `test cond, cond`, and
                    // because RA often lands the ALU's destination, the tested
                    // value and the branch condition on one physical register,
                    // that `test` is a pure duplicate.
                    //
                    // `and`/`or`/`xor` set ZF from the result exactly as
                    // `test r, r` does, at the same operand width, so the flags
                    // the branch is about to read are already correct.  Two
                    // conditions keep this sound: the ALU must be the *last*
                    // instruction of the block (anything after it may clobber
                    // flags), and the block must not emit an epilogue in
                    // between (`add rsp, frame_size` clobbers flags).  Width
                    // must match exactly: `and rcx,imm` flags the full 64-bit
                    // result, while `test ecx,ecx` would flag only the low half
                    // and disagree for values like 0x1_0000_0000.
                    //
                    // Despite removing ~1k static instructions and ~375M dynamic
                    // ones, this is measured *slower* on sqlite3 -O2 (quiet
                    // machine, 24 interleaved pinned-core `perf stat -e cycles`
                    // rounds, same source tree): 27.17G with only the ALU-flags
                    // fusion above vs 27.53G when this fold is also on.  On Zen
                    // `test r, r` + `jcc` fuse into a single macro-op, so the
                    // `test` this pass deletes was already free; dropping it
                    // leaves a standalone `jcc` whose flags come from a wider
                    // ALU, costing a reservation slot and a longer dependency.
                    // Kept behind `DCC_MIR_TEST_FLAGS=1` for re-measurement.
                    let flags_from_alu = !layout.restore_blocks.contains(&bid)
                        && inst_len > 0
                        && {
                            static TEST_FLAGS: std::sync::OnceLock<bool> =
                                std::sync::OnceLock::new();
                            *TEST_FLAGS.get_or_init(|| {
                                std::env::var("DCC_MIR_TEST_FLAGS").as_deref() == Ok("1")
                            })
                        }
                        && matches!(
                            bb.insts[inst_len - 1].kind,
                            MirInstKind::Alu {
                                op: AluOp::And | AluOp::Or | AluOp::Xor,
                                dst,
                                width: aw,
                                ..
                            } if dst == *cond && aw == *width
                        );
                    if !flags_from_alu {
                        emit_test_self(cg, *cond, *width);
                    }
                    if t == f {
                        if next != Some(*t) {
                            cg.jmp_rel32(tl, JumpKind::Jmp);
                        }
                    } else if next == Some(*t) {
                        emit_jcc(cg, Cc::E, fl);
                    } else if next == Some(*f) {
                        emit_jcc(cg, Cc::Ne, tl);
                    } else {
                        emit_jcc(cg, Cc::Ne, tl);
                        cg.jmp_rel32(fl, JumpKind::Jmp);
                    }
                }
            },
            MirTerm::Ret { val, ret_ty } => {
                if matches!(ret_ty, Type::Complex(c) if matches!(c.base, Type::LongDouble)) {
                    if let Some(Value::Reg(r)) = val {
                        let base = gp_of(*r).unwrap_or(RAX);
                        emit_x87_mem_at(cg, X87Op::FldMem { width: 10 }, base, 16);
                        emit_x87_mem_at(cg, X87Op::FldMem { width: 10 }, base, 0);
                    }
                    if layout.restore_blocks.contains(&bid) {
                        emit_epilogue(cg, layout);
                    }
                    if mir.is_noreturn {
                        emit_ud2(cg);
                    }
                    emit_ret(cg);
                    continue;
                }
                if matches!(ret_ty, Type::LongDouble) {
                    if let Some(Value::Reg(r)) = val {
                        let base = gp_of(*r).unwrap_or(RAX);
                        emit_x87_mem_at(cg, X87Op::FldMem { width: 10 }, base, 0);
                    }
                    if layout.restore_blocks.contains(&bid) {
                        emit_epilogue(cg, layout);
                    }
                    if mir.is_noreturn {
                        emit_ud2(cg);
                    }
                    emit_ret(cg);
                    continue;
                }
                if (lower::aggregate_ty(ret_ty) || lower::is_128_ty(ret_ty))
                    && !Codegen::needs_memory_return(ret_ty)
                {
                    let classes = Codegen::abi_classes(ret_ty);
                    let size = ret_ty.size();
                    if size > 0 {
                        let src = match val {
                            Some(Value::Reg(r)) => *r,
                            _ => Reg::Phys(PhysReg::gp(RAX)),
                        };
                        // Save the aggregate address in reserved r10 before loading
                        // return registers; r11 is a scratch for odd byte counts.
                        emit_mov_rr(cg, 10, gp_of(src).unwrap_or(RAX), 8);
                        let base = Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP));
                        let gp_ret = [RAX, RDX];
                        let mut gp_i = 0usize;
                        let mut xmm_i = 0usize;
                        let mut k = 0usize;
                        while k < classes.len() {
                            let off = (k as i64) * 8;
                            let rem = (size as i64 - off).clamp(0, 8) as u8;
                            if rem == 0 {
                                k += 1;
                                continue;
                            }
                            match classes[k] {
                                AbiClass::Integer => {
                                    let dst = *gp_ret.get(gp_i).unwrap_or(&RAX);
                                    gp_i += 1;
                                    emit_load_gp_bytes(cg, dst, base, off, rem);
                                    k += 1;
                                },
                                AbiClass::Sse => {
                                    let xnum = xmm_i.min(1) as u8;
                                    xmm_i += 1;
                                    let mut up = 0usize;
                                    while k + 1 + up < classes.len()
                                        && classes[k + 1 + up] == AbiClass::SseUp
                                    {
                                        up += 1;
                                    }
                                    let total = (rem as i64 + (up as i64) * 8)
                                        .min(size as i64 - off)
                                        .min(16)
                                        as u8;
                                    let w = if total > 8 {
                                        16
                                    } else if total <= 4 {
                                        4
                                    } else {
                                        8
                                    };
                                    emit_load(
                                        cg,
                                        Reg::Phys(PhysReg::xmm(xnum)),
                                        base,
                                        None,
                                        off,
                                        w,
                                        false,
                                    );
                                    k += 1 + up;
                                },
                                _ => {
                                    k += 1;
                                },
                            }
                        }
                    }
                    if layout.restore_blocks.contains(&bid) {
                        emit_epilogue(cg, layout);
                    }
                    if mir.is_noreturn {
                        emit_ud2(cg);
                    }
                    emit_ret(cg);
                    continue;
                }
                if let Some((direct, indirect)) = tail_call {
                    if tail_restore {
                        emit_epilogue(cg, layout);
                    }
                    if let Some(name) = direct {
                        cg.jmp_external(&name);
                    } else if let Some(r) = indirect {
                        emit_indirect_jmp(cg, r);
                    }
                    continue;
                }
                if let Some(v) = val {
                    if let Some(r) = v.reg() {
                        match r {
                            Reg::Phys(p) if p.class == RegClass::Xmm => {
                                emit_mov_xmm_rr(cg, 0, p.num, 8);
                            },
                            Reg::Phys(p) => {
                                emit_mov_rr(cg, RAX, p.num, 8);
                            },
                            _ => {},
                        }
                    } else if let Value::Imm(imm) = v {
                        emit_mov_imm(cg, RAX, *imm, 4);
                    }
                } else if mir.name == "main" && matches!(ret_ty, Type::Int) {
                    emit_mov_imm(cg, RAX, 0, 4);
                }
                if layout.restore_blocks.contains(&bid) {
                    emit_epilogue(cg, layout);
                }
                if mir.is_noreturn {
                    emit_ud2(cg);
                }
                emit_ret(cg);
            },
            MirTerm::IndirectJump { target, mem, .. } => {
                if layout.restore_blocks.contains(&bid) {
                    emit_epilogue(cg, layout);
                }
                match mem {
                    // A folded dispatch keeps the speculation barrier shape by
                    // materialising the target and jumping through the thunk.
                    Some(m)
                        if gp_of(*target)
                            .and_then(|n| cg.indirect_thunk_sym(n))
                            .is_some() =>
                    {
                        emit_load_mem(cg, *target, m);
                        emit_indirect_jmp(cg, *target);
                    },
                    Some(m) => emit_indirect_jmp_mem(cg, m),
                    None => emit_indirect_jmp(cg, *target),
                }
            },
            MirTerm::Unreachable => {
                if layout.restore_blocks.contains(&bid) {
                    emit_epilogue(cg, layout);
                }
                emit_ud2(cg);
                if mir.is_noreturn {
                    emit_ret(cg);
                }
            },
        }
    }
    if mir.is_noreturn
        && !mir
            .blocks
            .iter()
            .any(|b| matches!(b.term, MirTerm::Ret { .. } | MirTerm::Unreachable))
    {
        // Legacy fallthrough trap block for a noreturn function whose body
        // ends in an infinite loop (jmp self).  Unreachable at runtime, but
        // the ud2/ret shape is part of the function's CFI/ABI contract.
        emit_ud2(cg);
        emit_ret(cg);
    }
    prologue_end
}

fn asm_gp_operand_name(reg: u8, width: u8, is_float: bool) -> String {
    if crate::codegen::x86_64::emit::expr::int32_model() && width == 4 && !is_float {
        if let Some(name) = crate::codegen::x86_64::abi::regnames::bare_name_of_num(reg, 32) {
            return name.to_string();
        }
    }
    crate::codegen::x86_64::abi::regnames::gp_name_of_num(reg)
        .unwrap_or("rax")
        .to_string()
}

fn normalize_asm_matching(raw: &str, names: &std::collections::HashMap<String, usize>) -> String {
    if !raw.contains('[') {
        return raw.to_string();
    }
    let t = raw.trim();
    let mut prefix = String::new();
    let mut rest = t;
    while let Some(c) = rest.chars().next() {
        if matches!(c, '=' | '+' | '&' | '%') {
            prefix.push(c);
            rest = &rest[1..];
        } else {
            break;
        }
    }
    for part in rest.split(',') {
        let p = part.trim();
        if let Some(after) = p.strip_prefix('[') {
            if let Some((name, _)) = after.split_once(']') {
                if let Some(idx) = names.get(name) {
                    return format!("{prefix}{idx}");
                }
            }
        }
    }
    raw.to_string()
}

fn asm_pick_reg(cand: &[u8], avoid: &std::collections::HashSet<u8>) -> Option<u8> {
    cand.iter().copied().find(|r| !avoid.contains(r))
}

fn emit_inline_asm(cg: &mut Codegen, layout: &FrameLayout, ia: &MirInlineAsm, naked: bool) {
    use std::collections::{HashMap, HashSet};
    let nout = ia.outputs.len();
    let nin = ia.inputs.len();
    let total = nout + nin;
    let ops: Vec<&InlineAsmOperand> = ia.outputs.iter().chain(ia.inputs.iter()).collect();
    let mut name_index: HashMap<String, usize> = HashMap::new();
    for (i, op) in ia.outputs.iter().enumerate() {
        if let Some(n) = &op.name {
            name_index.entry(n.clone()).or_insert(i);
        }
    }
    for (i, op) in ia.inputs.iter().enumerate() {
        if let Some(n) = &op.name {
            name_index.entry(n.clone()).or_insert(nout + i);
        }
    }
    let norm: Vec<String> = ops
        .iter()
        .map(|op| normalize_asm_matching(&op.constraint, &name_index))
        .collect();
    let flags: Vec<(bool, bool, bool, Option<u32>)> = norm
        .iter()
        .map(|c| Codegen::parse_asm_constraint_flags(c))
        .collect();
    let mut matches = vec![None; nin];
    for j in 0..nin {
        if let Some(d) = flags[nout + j].3 {
            if (d as usize) < nout {
                matches[j] = Some(d as usize);
            }
        }
    }
    let fixed: Vec<Option<u8>> = (0..total)
        .map(|idx| {
            if idx >= nout && matches[idx - nout].is_some() {
                return None;
            }
            if ops[idx].kind == InlineAsmKind::Gp {
                Codegen::fixed_gp_of_constraint(&norm[idx])
            } else {
                None
            }
        })
        .collect();
    let (clob_gp, clob_xmm, _) = Codegen::parse_clobber_registers(&ia.clobbers);
    let order = [0u8, 1, 2, 6, 7, 8, 9, 10, 11, 3, 5, 12, 14, 15];
    let gp_cand: Vec<u8> = order
        .iter()
        .copied()
        .filter(|&r| r != 4 && r != ia.frame_base && !clob_gp.contains(&r))
        .collect();
    let gp_all: Vec<u8> = order
        .iter()
        .copied()
        .filter(|&r| r != 4 && r != ia.frame_base)
        .collect();
    let xmm_cand: Vec<u8> = (0..16u8).filter(|r| !clob_xmm.contains(r)).collect();
    let xmm_all: Vec<u8> = (0..16u8).collect();
    let q_cand: Vec<u8> = [0u8, 3, 1, 2, 6, 7]
        .iter()
        .copied()
        .filter(|r| *r != 4 && *r != ia.frame_base && !clob_gp.contains(r))
        .collect();
    let is_q = |idx: usize| -> bool {
        let raw = norm[idx].as_str();
        let digits = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
        let core = raw
            .trim_start_matches(['=', '+', '&', '%'])
            .trim_start_matches(digits);
        !core.contains('{') && core.chars().any(|c| c == 'q' || c == 'Q')
    };
    let mem_order = [3u8, 12, 14, 15, 0, 1, 2, 6, 7, 8, 9, 10, 11];
    let mem_cand: Vec<u8> = mem_order
        .iter()
        .copied()
        .filter(|&r| r != 4 && r != ia.frame_base && !clob_gp.contains(&r))
        .collect();
    let mem_all: Vec<u8> = mem_order
        .iter()
        .copied()
        .filter(|&r| r != 4 && r != ia.frame_base)
        .collect();
    let fixed_reserved: HashSet<u8> = fixed.iter().flatten().copied().collect();
    let mut regs: Vec<Option<u8>> = vec![None; total];
    let mut mem_regs: Vec<Option<u8>> = vec![None; total];
    let mut used_gp: HashSet<u8> = HashSet::new();
    let mut used_xmm: HashSet<u8> = HashSet::new();
    let mut early_gp: HashSet<u8> = HashSet::new();
    // Outputs first.
    for i in 0..nout {
        match ops[i].kind {
            InlineAsmKind::Gp => {
                let r = if let Some(r) = fixed[i] {
                    r
                } else {
                    let mut avoid = used_gp.clone();
                    avoid.extend(fixed_reserved.iter().copied());
                    let prim = if is_q(i) { &q_cand } else { &gp_cand };
                    asm_pick_reg(prim, &avoid)
                        .or_else(|| asm_pick_reg(&gp_all, &used_gp))
                        .unwrap_or(0)
                };
                regs[i] = Some(r);
                used_gp.insert(r);
                if flags[i].2 {
                    early_gp.insert(r);
                }
            },
            InlineAsmKind::Xmm => {
                let r = asm_pick_reg(&xmm_cand, &used_xmm)
                    .or_else(|| asm_pick_reg(&xmm_all, &used_xmm))
                    .unwrap_or(0);
                regs[i] = Some(r);
                used_xmm.insert(r);
            },
            _ => {},
        }
    }
    // Inputs.
    for j in 0..nin {
        let idx = nout + j;
        match ops[idx].kind {
            InlineAsmKind::Gp => {
                if let Some(m) = matches[j] {
                    if let Some(r) = regs[m] {
                        regs[idx] = Some(r);
                        continue;
                    }
                }
                let r = if let Some(r) = fixed[idx] {
                    r
                } else {
                    let mut avoid = used_gp.clone();
                    avoid.extend(fixed_reserved.iter().copied());
                    let prim = if is_q(idx) { &q_cand } else { &gp_cand };
                    asm_pick_reg(prim, &avoid).unwrap_or_else(|| {
                        let mut avoid2 = early_gp.clone();
                        avoid2.extend(fixed_reserved.iter().copied());
                        avoid2.extend(used_gp.iter().copied());
                        asm_pick_reg(&gp_all, &avoid2)
                            .or_else(|| asm_pick_reg(&gp_all, &early_gp))
                            .unwrap_or(0)
                    })
                };
                regs[idx] = Some(r);
                used_gp.insert(r);
            },
            InlineAsmKind::Xmm => {
                if let Some(m) = matches[j] {
                    if let Some(r) = regs[m] {
                        regs[idx] = Some(r);
                        continue;
                    }
                }
                let r = asm_pick_reg(&xmm_cand, &used_xmm)
                    .or_else(|| asm_pick_reg(&xmm_all, &used_xmm))
                    .unwrap_or(0);
                regs[idx] = Some(r);
                used_xmm.insert(r);
            },
            _ => {},
        }
    }
    // Memory operand address scratch registers.
    for idx in 0..total {
        if ops[idx].kind == InlineAsmKind::Mem && ops[idx].mem_addr.is_none() {
            let mut avoid = used_gp.clone();
            avoid.extend(fixed_reserved.iter().copied());
            let r = asm_pick_reg(&mem_cand, &avoid)
                .or_else(|| asm_pick_reg(&mem_all, &used_gp))
                .unwrap_or(0);
            mem_regs[idx] = Some(r);
            used_gp.insert(r);
        }
    }
    // Build template operand substitution map.
    let mut map: HashMap<String, String> = HashMap::new();
    let mut map_values: Vec<Option<String>> = vec![None; total];
    for idx in 0..total {
        let op = ops[idx];
        let val = match op.kind {
            InlineAsmKind::Gp => {
                let reg = regs[idx].unwrap_or(0);
                if idx >= nout {
                    if let Some(m) = matches[idx - nout] {
                        if let Some(v) = map_values[m].clone() {
                            map_values[idx] = Some(v);
                            continue;
                        }
                    }
                }
                if let Some(eri) = Codegen::asm_parse_explicit_reg(&norm[idx]) {
                    if matches!(eri.kind, crate::codegen::x86_64::asm::ExplicitRegKind::Gp) {
                        eri.att_name.to_string()
                    } else {
                        asm_gp_operand_name(reg, op.width, op.is_float)
                    }
                } else {
                    asm_gp_operand_name(reg, op.width, op.is_float)
                }
            },
            InlineAsmKind::Xmm => {
                let reg = regs[idx].unwrap_or(0);
                if idx >= nout {
                    if let Some(m) = matches[idx - nout] {
                        if let Some(v) = map_values[m].clone() {
                            map_values[idx] = Some(v);
                            continue;
                        }
                    }
                }
                format!("xmm{}", reg)
            },
            InlineAsmKind::X87 => {
                if idx >= nout {
                    if let Some(m) = matches[idx - nout] {
                        if let Some(v) = map_values[m].clone() {
                            map_values[idx] = Some(v);
                            continue;
                        }
                    }
                }
                let st = Codegen::asm_constraint_wants_x87(&norm[idx]).unwrap_or(0);
                if st == 0 {
                    "st".to_string()
                } else {
                    "%st(1)".to_string()
                }
            },
            InlineAsmKind::Mem => {
                if let Some((sym, off)) = &op.mem_addr {
                    if *off != 0 {
                        format!("{}{:+}(%rip)", sym, off)
                    } else {
                        format!("{}(%rip)", sym)
                    }
                } else {
                    let reg = mem_regs[idx].unwrap_or(0);
                    let name =
                        crate::codegen::x86_64::abi::regnames::gp_name_of_num(reg).unwrap_or("rax");
                    format!("(%{})", name)
                }
            },
            InlineAsmKind::Imm => op.imm.clone().unwrap_or_default(),
            InlineAsmKind::Cc => {
                continue;
            },
        };
        map_values[idx] = Some(val);
    }
    for idx in 0..total {
        if let Some(v) = &map_values[idx] {
            map.insert(format!("%{}", idx), v.clone());
        }
        if let Some(name) = &ops[idx].name {
            if let Some(v) = &map_values[idx] {
                map.insert(format!("%[{}]", name), v.clone());
            }
        }
        let raw = &ops[idx].constraint;
        if let (Some(a), Some(b)) = (raw.find('['), raw.find(']')) {
            if b > a + 1 {
                if let Some(v) = &map_values[idx] {
                    map.entry(format!("%[{}]", &raw[a + 1..b]))
                        .or_insert_with(|| v.clone());
                }
            }
        }
    }
    let explicit = nout + nin;
    let mut plus_ord = 0usize;
    for i in 0..nout {
        if ia.outputs[i].constraint.trim().starts_with('+') {
            if let Some(v) = &map_values[i] {
                map.insert(format!("%{}", explicit + plus_ord), v.clone());
            }
            plus_ord += 1;
        }
    }
    let frame_base = Reg::Phys(layout.base);
    let slot_off =
        |slot: u32| -> i64 { layout.slot_offsets.get(slot as usize).copied().unwrap_or(0) };
    // Stage x87 operands (pointers to long double objects) before GP/XMM
    // operands so loading them cannot clobber a staged GP operand.
    let x87_ptr = Reg::Phys(PhysReg::gp(0));
    for i in 0..nout {
        let op = &ia.outputs[i];
        if op.kind == InlineAsmKind::X87 {
            if let Some(sl) = op.init_slot {
                if op.is_float {
                    emit_x87_mem_at(
                        cg,
                        X87Op::FldMem { width: op.width },
                        layout.base.num,
                        slot_off(sl),
                    );
                } else {
                    emit_load(cg, x87_ptr, frame_base, None, slot_off(sl), 8, false);
                    emit_x87_mem_op(
                        cg,
                        X87Op::FldMem { width: op.width },
                        &MemOperand::new(x87_ptr, None, 0, op.width, false),
                    );
                }
            }
        }
    }
    for i in 0..nin {
        let op = &ia.inputs[i];
        if op.kind == InlineAsmKind::X87 {
            if op.is_float {
                emit_x87_mem_at(
                    cg,
                    X87Op::FldMem { width: op.width },
                    layout.base.num,
                    slot_off(op.slot),
                );
            } else {
                emit_load(cg, x87_ptr, frame_base, None, slot_off(op.slot), 8, false);
                emit_x87_mem_op(
                    cg,
                    X87Op::FldMem { width: op.width },
                    &MemOperand::new(x87_ptr, None, 0, op.width, false),
                );
            }
        }
    }
    // Stage initial values into operand registers.
    for idx in 0..total {
        let op = ops[idx];
        match op.kind {
            InlineAsmKind::Gp => {
                let reg = regs[idx].unwrap_or(0);
                let slot = if idx < nout { op.init_slot } else { Some(op.slot) };
                if let Some(sl) = slot {
                    emit_load(
                        cg,
                        Reg::Phys(PhysReg::gp(reg)),
                        frame_base,
                        None,
                        slot_off(sl),
                        op.width,
                        !op.is_float && op.signed,
                    );
                } else if idx < nout {
                    if let Some(sl) = op.init_addr_slot {
                        let dst = Reg::Phys(PhysReg::gp(reg));
                        emit_load(cg, dst, frame_base, None, slot_off(sl), 8, false);
                        emit_load(cg, dst, dst, None, 0, op.width, !op.is_float && op.signed);
                    }
                }
            },
            InlineAsmKind::Xmm => {
                let reg = regs[idx].unwrap_or(0);
                let slot = if idx < nout { op.init_slot } else { Some(op.slot) };
                if let Some(sl) = slot {
                    emit_load(
                        cg,
                        Reg::Phys(PhysReg::xmm(reg)),
                        frame_base,
                        None,
                        slot_off(sl),
                        op.width,
                        false,
                    );
                } else if idx < nout {
                    if let Some(sl) = op.init_addr_slot {
                        let scratch = (0..16u8)
                            .find(|n| *n != 4 && *n != ia.frame_base && !used_gp.contains(n))
                            .map(|n| Reg::Phys(PhysReg::gp(n)))
                            .unwrap_or(x87_ptr);
                        emit_load(cg, scratch, frame_base, None, slot_off(sl), 8, false);
                        emit_load(
                            cg,
                            Reg::Phys(PhysReg::xmm(reg)),
                            scratch,
                            None,
                            0,
                            op.width,
                            false,
                        );
                    }
                }
            },
            InlineAsmKind::Mem => {
                if op.mem_addr.is_none() {
                    let reg = mem_regs[idx].unwrap_or(0);
                    emit_load(
                        cg,
                        Reg::Phys(PhysReg::gp(reg)),
                        frame_base,
                        None,
                        slot_off(op.slot),
                        8,
                        false,
                    );
                }
            },
            InlineAsmKind::Imm | InlineAsmKind::Cc | InlineAsmKind::X87 => {},
        }
    }
    // Resolve template text.
    let asm_owned = if ia.goto_labels.is_empty() {
        ia.asm_str.clone()
    } else {
        let mut owned = ia.asm_str.clone();
        let label_base = nout + nin;
        for (i, (name, sym)) in ia.goto_labels.iter().enumerate().rev() {
            owned = Codegen::asm_replace_label_idx(&owned, i, sym);
            owned = Codegen::asm_replace_label_idx(&owned, label_base + i, sym);
            owned = owned.replace(&format!("%l[{}]", name), sym);
            owned = owned.replace(&format!("%c[{}]", name), sym);
            owned = owned.replace(&format!("{}:", name), &format!("{}:", sym));
        }
        owned
    };
    let asm_str = &asm_owned;
    let s = if asm_str.starts_with('"') && asm_str.ends_with('"') && asm_str.len() >= 2 {
        &asm_str[1..asm_str.len() - 1]
    } else {
        asm_str.as_str()
    };
    let raw_lines: Vec<String> = s
        .split(['\n', ';'])
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let raw_lines = Codegen::merge_standalone_prefixes(raw_lines);
    let dummy_outputs = vec![
        Expr::Int {
            v: 0,
            span: crate::diagnostics::Span::point("", 1, 1),
            ty: Type::Int,
        };
        nout
    ];
    let dummy_inputs = vec![
        Expr::Int {
            v: 0,
            span: crate::diagnostics::Span::point("", 1, 1),
            ty: Type::Int,
        };
        nin
    ];
    let output_names: Vec<Option<String>> = ia.outputs.iter().map(|o| o.name.clone()).collect();
    let input_names: Vec<Option<String>> = ia.inputs.iter().map(|o| o.name.clone()).collect();
    let resolved_lines: Vec<String> = raw_lines
        .iter()
        .map(|line| {
            cg.resolve_asm_template(
                line.trim(),
                &dummy_outputs,
                &output_names,
                &dummy_inputs,
                &input_names,
                &map,
            )
        })
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut expander = crate::codegen::x86_64::asm::AsmDirectiveExpander::new();
    let expanded_lines = expander.expand(&resolved_lines);
    let resolved_lines =
        crate::codegen::x86_64::asm::AsmLocalLabels::expand_label_insn_lines(expanded_lines);
    cg.mark_asm_stack_effects(&resolved_lines);
    let memory_clobber = ia.clobbers.iter().any(|c| c == "memory");
    if ia.volatile && !naked {
        let code_len = cg.pos() as usize;
        let already_fenced = code_len >= 3 && {
            let bytes = &cg.code;
            bytes[code_len - 3] == 0x0F
                && bytes[code_len - 2] == 0xAE
                && bytes[code_len - 1] == 0xF0
        };
        if !already_fenced {
            emit(cg, &[0x0F, 0xAE, 0xF0]);
        }
    }
    // The frame base is deliberately excluded from the asm clobber/def set,
    // so a template that names it in its clobber list would otherwise destroy
    // every subsequent frame-relative access.  Guard it with the same
    // aligned push/pop pair the legacy emitter uses.  Escaping asm goto
    // cannot be guarded (jump-out paths skip the pop); such functions are
    // rejected before MIR lowering.
    let (clob_gp, _, _) = Codegen::parse_clobber_registers(&ia.clobbers);
    let guard_frame_base = !naked
        && ia.goto_labels.is_empty()
        && layout.base.class == RegClass::Gp
        && clob_gp.contains(&layout.base.num);
    if guard_frame_base {
        // Keep the stack 16-byte aligned across the asm body: one push plus
        // a compensating 8-byte pad leaves the pre-asm alignment intact.
        emit(cg, &[0x48, 0x83, 0xEC, 0x08]);
        emit_push(cg, layout.base.num);
    }
    let prev_line = cg.current_asm_src_line;
    if ia.src_line > 0 {
        cg.current_asm_src_line = ia.src_line;
    }
    let asm_pc_start = cg.pos();
    cg.emit_resolved_asm_lines(&resolved_lines, false);
    let asm_pc_end = cg.pos();
    if cg.debug_level > 0 && ia.src_line > 0 && asm_pc_end > asm_pc_start {
        cg.asm_line_entries
            .push((asm_pc_start, asm_pc_end, ia.src_line));
    }
    cg.current_asm_src_line = prev_line;
    if guard_frame_base {
        emit_pop(cg, layout.base.num);
        emit(cg, &[0x48, 0x83, 0xC4, 0x08]);
    }
    // Write back register outputs.
    for i in 0..nout {
        let op = &ia.outputs[i];
        match op.kind {
            InlineAsmKind::Gp => {
                if let Some(reg) = regs[i] {
                    emit_store(
                        cg,
                        frame_base,
                        None,
                        slot_off(op.slot),
                        &Value::Reg(Reg::Phys(PhysReg::gp(reg))),
                        op.width,
                    );
                }
            },
            InlineAsmKind::Xmm => {
                if let Some(reg) = regs[i] {
                    emit_store(
                        cg,
                        frame_base,
                        None,
                        slot_off(op.slot),
                        &Value::Reg(Reg::Phys(PhysReg::xmm(reg))),
                        op.width,
                    );
                }
            },
            InlineAsmKind::Cc | InlineAsmKind::Mem | InlineAsmKind::Imm | InlineAsmKind::X87 => {},
        }
    }
    // Condition-code outputs use %al/%eax as scratch, so store them only
    // after every register output has been written back.
    for i in 0..nout {
        let op = &ia.outputs[i];
        if op.kind != InlineAsmKind::Cc {
            continue;
        }
        let letters = Codegen::asm_parse_cc_constraint(&norm[i]).unwrap_or("e");
        let opcode = crate::codegen::x86_64::asm::expansion::cc_letter_to_setcc_opcode(letters)
            .unwrap_or(0x94);
        emit(cg, &[0x0F, opcode, 0xC0]);
        emit(cg, &[0x0F, 0xB6, 0xC0]);
        emit_store(
            cg,
            frame_base,
            None,
            slot_off(op.slot),
            &Value::Reg(Reg::Phys(PhysReg::gp(0))),
            8,
        );
    }
    for i in 0..nout {
        let op = &ia.outputs[i];
        if op.kind != InlineAsmKind::X87 {
            continue;
        }
        if op.is_float {
            emit_x87_mem_at(
                cg,
                X87Op::FstpMem { width: op.width },
                layout.base.num,
                slot_off(op.slot),
            );
        } else {
            emit_load(cg, x87_ptr, frame_base, None, slot_off(op.slot), 8, false);
            emit_x87_mem_op(
                cg,
                X87Op::FstpMem { width: op.width },
                &MemOperand::new(x87_ptr, None, 0, op.width, false),
            );
        }
    }
    if (memory_clobber || ia.volatile) && !naked {
        emit(cg, &[0x0F, 0xAE, 0xF0]);
    }
}

fn emit_inst(
    cg: &mut Codegen,
    mir: &MirFunction,
    layout: &FrameLayout,
    inst: &MirInst,
    bb: &MirBlock,
) {
    use MirInstKind::*;
    let _ = bb;
    match &inst.kind {
        Mov { dst, src, width } => emit_mov(cg, *dst, src, *width),
        AddrOf { dst, sym, is_func } => {
            if sym == crate::codegen::x86_64::ifunc::CPU_MODEL_NAME {
                cg.cpu_builtin_used = true;
            }
            if let Some(d) = gp_of(*dst) {
                if *is_func {
                    cg.emit_func_addr(d, sym);
                } else {
                    cg.emit_global_addr(d, sym);
                }
            }
        },
        StringAddr { dst, data } => {
            if let Some(d) = gp_of(*dst) {
                let data = data.clone();
                if !cg.string_pool.contains_key(&data) {
                    let o = cg.rodata.len() as u64;
                    cg.rodata.extend_from_slice(&data);
                    cg.string_pool.insert(data.clone(), o);
                }
                if let Some(at) = cg.emit_insn_head(&Insn::lea_rip(d)) {
                    cg.string_refs.push((at, data));
                }
            }
        },
        FrameAddr { dst, slot, addend } => {
            if let Some(d) = gp_of(*dst) {
                let off = layout
                    .slot_offsets
                    .get(*slot as usize)
                    .copied()
                    .unwrap_or(0)
                    + *addend;
                emit_le_frame(cg, d, layout.base.num, off);
            }
        },
        Lea {
            dst,
            base,
            index,
            disp,
            width,
        } => emit_lea(cg, *dst, *base, *index, *disp, *width),
        FloatConst { dst, bits, width } => emit_float_const(cg, *dst, *bits, *width),
        Load {
            dst,
            base,
            index,
            disp,
            width,
            signed,
            volatile: _,
        } => emit_load_mem(cg, *dst, &MemOperand::new(*base, *index, *disp, *width, *signed)),
        Store {
            base,
            index,
            disp,
            src,
            width,
            volatile: _,
        } => emit_store_mem(cg, &MemOperand::new(*base, *index, *disp, *width, false), src),
        LoadSym {
            dst,
            sym,
            index,
            disp,
            width,
            signed,
            volatile: _,
        } => emit_load_sym(cg, *dst, sym, *index, *disp, *width, *signed),
        StoreSym {
            sym,
            index,
            disp,
            src,
            width,
            volatile: _,
        } => emit_store_sym(cg, sym, *index, *disp, src, *width),
        LeaSym {
            dst,
            sym,
            index,
            disp,
            width,
        } => emit_lea_sym(cg, *dst, sym, *index, *disp, *width),
        AluMem { op, dst, mem } => emit_alu_mem(cg, *op, *dst, mem),
        MemAlu { op, mem, src } => emit_mem_alu(cg, *op, mem, src),
        CmpSetMem {
            dst,
            lhs,
            mem,
            width,
            signed,
            cc,
        } => emit_cmp_set_mem(cg, *dst, lhs, mem, *width, *signed, *cc),
        CmovMem {
            dst,
            cond,
            cond_width,
            mem,
            else_,
            width,
        } => {
            let Some(d) = gp_of(*dst) else { return };
            let opw = if *width == 8 { 8 } else { 4 };
            if let Value::Reg(r) = cond {
                emit_test_self(cg, *r, *cond_width);
            } else if let Value::Imm(x) = cond {
                // Constant condition: selected branch is known statically.
                if *x != 0 {
                    emit_load_mem(cg, *dst, mem);
                } else {
                    match else_ {
                        Value::Reg(r) => {
                            if let Some(s) = gp_of(*r) {
                                emit_mov_rr(cg, d, s, opw);
                            }
                        },
                        Value::Imm(v) => emit_mov_imm(cg, d, *v, opw),
                    }
                }
                return;
            }
            match else_ {
                Value::Reg(r) => {
                    if let Some(s) = gp_of(*r) {
                        emit_mov_rr(cg, d, s, opw);
                    }
                },
                Value::Imm(x) => emit_mov_imm(cg, d, *x, opw),
            }
            emit_cmov_mem(cg, Cc::Ne, d, mem);
        },
        Alu {
            op,
            dst,
            src,
            width,
        } => {
            let Some(d) = gp_of(*dst) else { return };
            match src {
                Value::Imm(imm) => emit_alu_imm(cg, *op, d, *imm, *width),
                Value::Reg(r) => {
                    let Some(s) = gp_of(*r) else { return };
                    emit_alu_reg(cg, *op, d, s, *width);
                },
            }
        },
        Unary { op, dst, width } => emit_unary(cg, *op, *dst, *width),
        Imul { dst, src, width } => emit_imul(cg, *dst, src, *width),
        MulWide { b } => emit_mul_wide(cg, *b),
        Shift {
            op,
            dst,
            count,
            width,
        } => emit_shift(cg, *op, *dst, count, *width),
        Div {
            signed,
            width,
            divisor,
        } => emit_div(cg, *signed, *width, *divisor),
        SetRdxSign { width } => emit_setrdx_sign(cg, *width),
        CmpSet {
            dst,
            lhs,
            rhs,
            width,
            signed,
            is_float,
            cc,
        } => emit_cmp_set(cg, *dst, lhs.clone(), rhs.clone(), *width, *signed, *is_float, *cc),
        FloatAlu {
            op,
            dst,
            src,
            width,
        } => emit_float_alu(cg, *op, *dst, *src, *width),
        FloatNeg { dst, width } => emit_float_neg(cg, *dst, *width),
        Bswap { dst, width } => emit_bswap(cg, *dst, *width, inst.flags.narrow_upper_zero),
        Fence => emit_fence(cg),
        Prefetch {
            base,
            write,
            locality,
        } => emit_prefetch(cg, *base, *write, *locality),
        Trap { int3 } => {
            if *int3 {
                emit(cg, &[0xCC]);
            } else {
                emit_ud2(cg);
            }
        },
        BitScan {
            leading,
            dst,
            width,
        } => emit_bit_scan(cg, *dst, *width, *leading),
        OverflowOp {
            op,
            result,
            overflow,
            lhs,
            rhs,
            width,
            signed,
        } => emit_overflow_op(cg, *op, *result, *overflow, lhs, rhs, *width, *signed),
        FloatAbs { dst, width } => emit_float_abs(cg, *dst, *width),
        FloatRound { dst, width, mode } => emit_float_round(cg, *dst, *width, *mode),
        Convert { dst, src, from, to } => emit_convert(cg, *dst, src, *from, *to),
        X87Bin { op, dst, lhs, rhs } => {
            emit_x87_fld_ld(cg, lhs);
            emit_x87_fld_ld(cg, rhs);
            let (escap, modrm) = match op {
                X87BinKind::Add => (0xDE, 0xC1),
                X87BinKind::Sub => (0xDE, 0xE9),
                X87BinKind::Mul => (0xDE, 0xC9),
                X87BinKind::Div => (0xDE, 0xF9),
            };
            emit_x87_fixed(cg, escap, modrm);
            emit_x87_fstp_ld(cg, dst);
        },
        X87Un { op, dst, src } => {
            emit_x87_fld_ld(cg, src);
            match op {
                X87UnKind::Neg => emit_x87_fixed(cg, 0xD9, 0xE0),
                X87UnKind::Abs => emit_x87_fixed(cg, 0xD9, 0xE1),
            }
            emit_x87_fstp_ld(cg, dst);
        },
        X87Cmp { dst, op, lhs, rhs } => {
            emit_x87_fld_ld(cg, rhs);
            emit_x87_fld_ld(cg, lhs);
            let signaling =
                matches!(op, X87CmpKind::Lt | X87CmpKind::Le | X87CmpKind::Gt | X87CmpKind::Ge);
            emit_x87_fixed(cg, 0xDF, if signaling { 0xF1 } else { 0xE9 });
            emit_x87_fixed(cg, 0xDD, 0xD8);
            emit_x87_cmp_set(cg, *dst, *op);
        },
        X87Cvt {
            kind,
            dst,
            src,
            scratch,
        } => emit_x87_cvt(cg, *kind, dst, src, scratch.as_ref()),
        X87StoreSt0 { dst } => emit_x87_fstp_ld(cg, dst),
        X87Env { op, dst, mem } => emit_x87_env(cg, *op, dst, mem.as_ref()),
        AtomicRmw {
            op,
            dst,
            addr_slot,
            rhs_slot,
            width,
        } => emit_atomic_rmw(cg, layout, *op, *dst, *addr_slot, *rhs_slot, *width),
        AtomicCas {
            dst,
            addr_slot,
            expected_slot,
            desired_slot,
            width,
            bool_result,
        } => emit_atomic_cas(
            cg,
            layout,
            *dst,
            *addr_slot,
            *expected_slot,
            *desired_slot,
            *width,
            *bool_result,
        ),
        GsMem {
            op,
            dst,
            addr,
            src,
            width,
            signed,
        } => emit_gs_mem(cg, *op, *dst, *addr, src.as_ref(), *width, *signed),
        InlineAsm(ia) => emit_inline_asm(cg, layout, ia, mir.is_naked),
        LabelAddr { dst, label } => {
            if let Some(d) = gp_of(*dst) {
                cg.emit_insn(&Insn::new(
                    X86_64Opcode::Lea {
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            d,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        mem: OpcodeMemOperand {
                            disp: 0,
                            base: None,
                            index: None,
                            seg: None,
                        },
                        rip_relative: true,
                    },
                    &[],
                ));
                let disp32_pos = cg.pos().saturating_sub(4);
                cg.label_addr_refs.push((disp32_pos, label.clone()));
            }
        },
        Cmov {
            dst,
            cond,
            cond_width,
            then_,
            else_,
            width,
        } => {
            if let Value::Imm(x) = cond {
                let chosen = if *x != 0 { then_ } else { else_ };
                let opw = if *width == 8 { 8 } else { 4 };
                match chosen {
                    Value::Reg(r) => {
                        if let (Some(d), Some(s)) = (gp_of(*dst), gp_of(*r)) {
                            emit_mov_rr(cg, d, s, opw);
                        }
                    },
                    Value::Imm(v) => {
                        if let Some(d) = gp_of(*dst) {
                            emit_mov_imm(cg, d, *v, opw);
                        }
                    },
                }
            } else {
                if let Value::Reg(r) = cond {
                    emit_test_self(cg, *r, *cond_width);
                }
                emit_cmov_value(cg, *dst, Cc::Ne, then_, else_, *width);
            }
        },
        CmovCmp {
            dst,
            lhs,
            rhs,
            cmp_width,
            signed,
            cc,
            then_,
            else_,
            width,
        } => {
            let (pcc, pl, pr) = prepare_cmp(*cc, lhs.clone(), rhs.clone(), *cmp_width, *signed);
            let _ = emit_cmp_prepared(cg, pl, pr, *cmp_width);
            emit_cmov_value(cg, *dst, pcc, then_, else_, *width);
        },
        Select { .. } | CallRaw { .. } => {
            debug_assert!(false, "pseudo instruction reached emitter");
        },
        Call {
            direct,
            indirect,
            sse_vararg_count,
            ..
        } => {
            if *sse_vararg_count == 0 {
                // %al only needed for variadic calls; isel already set it.
            }
            if let Some(name) = direct {
                if name == crate::codegen::x86_64::ifunc::CPU_INIT_NAME {
                    cg.cpu_builtin_used = true;
                }
                cg.call_label(name);
            } else if let Some(r) = indirect {
                if let Some(n) = gp_of(*r) {
                    if let Some(thunk) = cg.indirect_thunk_sym(n) {
                        cg.call_label(&thunk);
                    } else {
                        let mut out = Vec::new();
                        push_rex(&mut out, false, 0, 0, n, false);
                        out.push(0xFF);
                        out.push(modrm_reg(2, n));
                        emit(cg, &out);
                    }
                }
            }
        },
        StoreOutgoing {
            offset,
            src,
            width,
            is_float,
        } => {
            let _ = is_float;
            emit_store(cg, Reg::Phys(PhysReg::gp(RSP)), None, *offset, src, *width);
        },
        SpillLoad {
            dst,
            slot,
            width,
            signed,
        } => {
            let off = layout
                .spill_offsets
                .get(*slot as usize)
                .copied()
                .unwrap_or(0);
            emit_load(cg, *dst, Reg::Phys(layout.base), None, off, *width, *signed);
        },
        SpillStore { slot, src, width } => {
            let off = layout
                .spill_offsets
                .get(*slot as usize)
                .copied()
                .unwrap_or(0);
            emit_store(cg, Reg::Phys(layout.base), None, off, src, *width);
        },
        Nop => {},
    }
}

fn find_decl_line(f: &FuncDecl, name: &str) -> u32 {
    fn walk_items(items: &[BlockItem], name: &str) -> Option<u32> {
        for it in items {
            match it {
                BlockItem::Decl(Decl::Var(v)) if v.name.name == name => {
                    return Some(v.span.line);
                },
                BlockItem::Stmt(s) => {
                    if let Some(l) = walk_stmt(s, name) {
                        return Some(l);
                    }
                },
                _ => {},
            }
        }
        None
    }
    fn walk_stmt(s: &Stmt, name: &str) -> Option<u32> {
        match s {
            Stmt::Block { b, .. } => walk_items(&b.items, name),
            Stmt::If { then_, else_, .. } => {
                walk_stmt(then_, name).or_else(|| else_.as_ref().and_then(|e| walk_stmt(e, name)))
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => walk_stmt(body, name),
            Stmt::For { init, body, .. } => init
                .as_ref()
                .and_then(|i| walk_stmt(i, name))
                .or_else(|| walk_stmt(body, name)),
            Stmt::Label { stmt, .. } => walk_stmt(stmt, name),
            Stmt::Switch { cases, .. } => {
                cases.iter().find_map(|c| walk_items(&c.body.items, name))
            },
            _ => None,
        }
    }
    for p in &f.params {
        if let Some(n) = &p.name {
            if n.name == name {
                return p.span.line;
            }
        }
    }
    f.body
        .as_ref()
        .and_then(|b| walk_items(&b.items, name))
        .unwrap_or(f.span.line)
}

fn collect_debug_facts(
    cg: &mut Codegen,
    f: &FuncDecl,
    mir: &MirFunction,
    alloc: &regalloc::RegAllocResult,
    layout: &FrameLayout,
) {
    if cg.debug_level == 0 {
        return;
    }
    let mut by_vreg_name: std::collections::HashMap<String, Location> =
        std::collections::HashMap::new();
    for (id, info) in mir.vregs.iter().enumerate() {
        let Some(name) = &info.debug_name else {
            continue;
        };
        if let Some(loc) = alloc.locs.get(id) {
            let l = match loc {
                AllocLoc::Phys(p) => Location::Reg(RegId {
                    bank: if p.class == RegClass::Xmm {
                        RegBank::Simd
                    } else {
                        RegBank::Gp
                    },
                    n: p.num,
                }),
                AllocLoc::Spill(slot) => {
                    let off = layout
                        .spill_offsets
                        .get(*slot as usize)
                        .copied()
                        .unwrap_or(0);
                    Location::Stack(off)
                },
                AllocLoc::Remat(_) => continue,
            };
            by_vreg_name.insert(name.clone(), l);
        }
    }
    let stack_by_name: std::collections::HashMap<String, i64> = mir
        .debug_slots
        .iter()
        .filter_map(|(n, _, slot)| {
            layout
                .slot_offsets
                .get(*slot as usize)
                .map(|off| (n.clone(), *off))
        })
        .collect();
    let mut out: Vec<DebugVarLoc> = Vec::new();
    for (name, ty) in &mir.debug_vars {
        let loc = if let Some(off) = stack_by_name.get(name) {
            Location::Stack(*off)
        } else if let Some(l) = by_vreg_name.get(name) {
            *l
        } else {
            continue;
        };
        out.push(DebugVarLoc {
            name: name.clone(),
            loc,
            ranges: Vec::new(),
            ty: ty.clone(),
            decl_line: find_decl_line(f, name),
        });
    }
    cg.debug_var_facts.push((f.name.name.to_string(), out));
}

fn build_cfi(layout: &FrameLayout, prologue_end: u64) -> FuncCfi {
    let mut saved = [(0u8, 0u64); 6];
    let mut len = 0usize;
    let mut push_saved = |dwarf: u8, dist: u64| {
        if len < saved.len() {
            saved[len] = (dwarf, dist);
            len += 1;
        }
    };
    if layout.prologue_block.is_some() {
        let cfa = layout.cfa_offset;
        let rsp_base = layout.base.num == RSP;
        if !rsp_base {
            // Saved r13 at [r13] = CFA - cfa.
            push_saved(13, cfa);
        }
        if !rsp_base && layout.frame_pointer {
            // rbp saved at [r13 + 8] = CFA - 16.
            push_saved(6, 16);
        }
        for (reg, off) in &layout.saved_regs {
            if reg.class != RegClass::Gp {
                continue;
            }
            if let Some(dwarf) = dwarf_reg_of_gp(reg.num) {
                let dist = cfa as i64 + (-*off);
                if dist > 0 {
                    push_saved(dwarf, dist as u64);
                }
            }
        }
        FuncCfi {
            prologue_end,
            callee_saved_used: 0,
            frame_pointer: layout.frame_pointer,
            rbp_saved: false,
            mir: true,
            cfa_reg: if rsp_base { 7 } else { 13 },
            cfa_offset: cfa,
            saved_len: len as u8,
            saved,
        }
    } else {
        FuncCfi {
            prologue_end: 0,
            callee_saved_used: 0,
            frame_pointer: layout.frame_pointer,
            rbp_saved: false,
            mir: true,
            cfa_reg: 0,
            cfa_offset: 0,
            saved_len: 0,
            saved,
        }
    }
}

fn strip_auto_homes_in_block(b: &mut crate::ast::Block) {
    use crate::ast::{BlockItem, Decl, Stmt};
    fn stmt(s: &mut Stmt) {
        match s {
            Stmt::Block { b, .. } => strip_auto_homes_in_block(b),
            Stmt::If { then_, else_, .. } => {
                stmt(then_);
                if let Some(e) = else_ {
                    stmt(e);
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt(body),
            Stmt::For { init, body, .. } => {
                if let Some(i) = init {
                    stmt(i);
                }
                stmt(body);
            },
            Stmt::Label { stmt: inner, .. } => stmt(inner),
            Stmt::Switch { cases, prelude, .. } => {
                for c in cases {
                    strip_auto_homes_in_block(&mut c.body);
                }
                for it in prelude {
                    if let BlockItem::Decl(Decl::Var(v)) = it {
                        if v.home.is_some() {
                            v.home = None;
                            v.register_name = None;
                        }
                    }
                }
            },
            Stmt::Invoke { call, .. } => stmt(call),
            _ => {},
        }
    }
    for it in &mut b.items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.home.is_some() {
                    v.home = None;
                    // Auto register homes written by ssa::regalloc carry a
                    // synthetic register_name; user-written register asm has
                    // no home field set at this point.
                    v.register_name = None;
                }
            },
            BlockItem::Stmt(s) => stmt(s),
            _ => {},
        }
    }
}

fn strip_auto_homes(f: &mut FuncDecl) {
    for p in &mut f.params {
        p.home = None;
    }
    if let Some(b) = &mut f.body {
        strip_auto_homes_in_block(b);
    }
}

fn mir_verify_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_MIR_VERIFY")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

fn mir_stage_dump(
    mir: &MirFunction,
    fname: &str,
    stage: &str,
    locs: Option<&[super::regalloc::AllocLoc]>,
) {
    let Some(sel) = mir_dump_env("DCC_MIR_DUMP") else {
        return;
    };
    if !(sel == "1" || sel == fname) {
        return;
    }
    let stages = std::env::var("DCC_MIR_DUMP_STAGE").unwrap_or_else(|_| "all".to_string());
    let wanted = stages
        .split(',')
        .map(str::trim)
        .any(|s| s == "all" || s == stage);
    if wanted {
        eprintln!(
            "==== MIR {} [{}] ====\n{}",
            fname,
            stage,
            super::print::print_function(mir, locs)
        );
    }
}

fn mir_check(mir: &MirFunction, fname: &str, stage: &str) -> Result<(), String> {
    if !mir_verify_enabled() {
        return Ok(());
    }
    super::verify::check(mir, stage).map_err(|e| {
        eprintln!("MIR verify failed fn={} stage={}: {}", fname, stage, e);
        e
    })
}

fn mir_fn_filter(name: &str) -> bool {
    static ONLY: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    static SKIP: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    let parse = |v: Option<Vec<String>>| v;
    let only = parse(
        ONLY.get_or_init(|| {
            std::env::var("DCC_MIR_ONLY").ok().map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
        })
        .clone(),
    );
    if let Some(list) = only {
        if !list.iter().any(|n| n == name) {
            return false;
        }
    }
    let skip = parse(
        SKIP.get_or_init(|| {
            std::env::var("DCC_MIR_SKIP").ok().map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
        })
        .clone(),
    );
    if let Some(list) = skip {
        if list.iter().any(|n| n == name) {
            return false;
        }
    }
    true
}

fn mir_time_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_MIR_TIME").is_some())
}

fn mir_stats_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_MIR_STATS").is_some())
}

/// Per-function wall-clock budget for the MIR pipeline, in microseconds.
/// Zero disables the check.  A function that exceeds the budget before
/// emitting bytes falls back to the legacy emitter, so an unexpectedly slow
/// MIR path can never dominate a build or leave partial output behind.
fn mir_budget_us() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| match std::env::var("DCC_MIR_BUDGET_US") {
        Ok(v) => v.trim().parse::<u64>().unwrap_or(5_000_000),
        Err(_) => 5_000_000,
    })
}

/// True once the per-function MIR time budget is exhausted.  Exposed to the
/// inline pass so it can stop lowering/splicing callees and keep the remaining
/// call sites rather than overrunning the stage budget.
pub(crate) fn mir_budget_exceeded(t_start: std::time::Instant) -> bool {
    let budget_us = mir_budget_us();
    budget_us > 0 && t_start.elapsed().as_micros() as u64 > budget_us
}

/// Per-TU RSS budget for continuing MIR work, in MiB.  Zero disables it.
/// Once the process exceeds the budget, remaining functions take the legacy
/// path instead of allocating more MIR/SSA state on top of an already large
/// heap.
fn mir_rss_budget_mb() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| match std::env::var("DCC_MIR_RSS_BUDGET_MB") {
        Ok(v) => v.trim().parse::<u64>().unwrap_or(1536),
        Err(_) => 1536,
    })
}

fn mir_dump_env(name: &'static str) -> Option<String> {
    match name {
        "DCC_MIR_AST_DUMP" => {
            static CACHE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
            CACHE.get_or_init(|| std::env::var(name).ok()).clone()
        },
        "DCC_MIR_SSA_DUMP" => {
            static CACHE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
            CACHE.get_or_init(|| std::env::var(name).ok()).clone()
        },
        "DCC_MIR_DUMP" => {
            static CACHE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
            CACHE.get_or_init(|| std::env::var(name).ok()).clone()
        },
        _ => None,
    }
}

/// Whether MIR is enabled for a given optimization level.
///
/// `DCC_MIR=0/false/off/no` is the explicit legacy fallback; `DCC_MIR=1/true/on`
/// forces MIR at every level (useful for O0/O1 testing); unset defaults to MIR
/// at -O2/-O3 and legacy at -O0/-O1.
pub(crate) fn is_enabled_at(opt_level: u8) -> bool {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    let mode = *MODE.get_or_init(|| match std::env::var("DCC_MIR").unwrap_or_default().as_str() {
        "0" | "false" | "off" | "no" => 0,
        "1" | "true" | "on" => 1,
        _ => 2,
    });
    match mode {
        0 => false,
        1 => true,
        _ => {
            // -O0 uses MIR by default for runtime quality, except when the
            // caller opted into legacy-compatible fallback/diagnostic mode.
            opt_level >= 1 || std::env::var_os("DCC_MIR_FALLBACK").is_none()
        },
    }
}

pub(crate) fn is_enabled() -> bool {
    is_enabled_at(2)
}

/// Whether MIR is allowed to fall back to the legacy emitter when it rejects
/// a function.
///
/// Default is `false`: MIR rejection is a hard error (E0323).  Set
/// `DCC_MIR_FALLBACK=1/true/on/yes` to opt back into the legacy silent
/// fallback.
pub(crate) fn mir_fallback_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| {
        matches!(
            std::env::var("DCC_MIR_FALLBACK")
                .unwrap_or_default()
                .as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

/// Report a MIR rejection.
///
/// `DCC_MIR_DIAG=1` prints the machine-readable `MIRDIAG` line.  Unless
/// `DCC_MIR_FALLBACK` explicitly opts in, the rejection is reported as a hard
/// error (E0323) so the fallback is no longer silent.
pub(crate) fn report_mir_reject(cg: &mut Codegen, f: &FuncDecl, reason: &str) {
    if std::env::var_os("DCC_MIR_DIAG").is_some() {
        eprintln!("MIRDIAG fallback fn={} reason={}", f.name.name, reason);
    }
    if mir_fallback_allowed() {
        return;
    }
    let mut d = crate::diagnostics::Diagnostic::err(
        "E0323",
        format!(
            "MIR backend rejected function '{}' (reason: {}); legacy fallback is disabled",
            f.name.name, reason
        ),
        f.span.clone(),
    );
    d.hint = Some("set DCC_MIR_FALLBACK=1 to allow falling back to the legacy emitter".to_string());
    cg.diagnostics.push(d);
}

/// Reason a function is filtered out before the MIR pipeline.
///
/// Returns `None` when the function is a MIR candidate.  Keeps the existing
/// MIRTIME/MIRSTAT logging for cheap rejections so the coverage scoreboard
/// sees the same reasons as before.
pub(crate) fn candidate_reject_reason(cg: &Codegen, f: &FuncDecl) -> Option<&'static str> {
    if !mir_fn_filter(&f.name.name) {
        return Some("not-in-mir-subset");
    }
    if cg.mir_tu_eligible != Some(true) {
        return Some("tu-not-eligible");
    }
    if let Some(r) = crate::ssa::structure::ssa_admission_reject(f) {
        if mir_time_enabled() {
            eprintln!("MIRTIME fn={} ok=0 stage=admission({r}) us=0", f.name.name);
        }
        if mir_stats_enabled() {
            eprintln!("MIRSTAT fn={} ok=0 reason=admission({r}) us=0", f.name.name);
        }
        return Some(r);
    }
    if let Some(r) = lower::function_early_reject(f) {
        if std::env::var_os("DCC_MIR_DIAG").is_some()
            && (r == "underscore-call" || r.contains("aggregate") || r.contains("init"))
        {
            eprintln!("MIRDIAG early reject fn={} reason={}", f.name.name, r);
        }
        if mir_time_enabled() {
            eprintln!("MIRTIME fn={} ok=0 stage={r} us=0", f.name.name);
        }
        if mir_stats_enabled() {
            eprintln!("MIRSTAT fn={} ok=0 reason={r} us=0", f.name.name);
        }
        return Some(r);
    }
    None
}

/// Cheap pre-filter for functions that may be handled by MIR.  Functions
/// rejected here never need a MIR probe before the legacy L1 path.
pub(crate) fn function_candidate(cg: &Codegen, f: &FuncDecl) -> bool {
    candidate_reject_reason(cg, f).is_none()
}

fn legacy_knob_set() -> bool {
    static SET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        const LEGACY_KNOBS: &[&str] = &[
            "DCC_IMM32_SHORT_MOV",
            "DCC_FRAME_TEMP_ZERO",
            "DCC_RHS_WHY",
            "DCC_RHS_CONST_CNT",
            "DCC_L1",
            "DCC_MEM_TRUTH",
            "DCC_REGION_STAT",
            "DCC_REGION_CALLEE",
            "DCC_IFCONV",
            "DCC_INT32",
            "DCC_INT32_RMW",
        ];
        LEGACY_KNOBS.iter().any(|k| std::env::var_os(k).is_some())
    })
}

fn tu_eligible(cg: &Codegen, prog: &Program) -> bool {
    // Preserve the legacy path for C++ (where IR carries EH / RTTI / builtins)
    // and for translation units with user-pinned global registers.
    let src_lower = cg.source_name.to_ascii_lowercase();
    if src_lower.ends_with(".cpp")
        || src_lower.ends_with(".cc")
        || src_lower.ends_with(".cxx")
        || src_lower.ends_with(".c++")
        || src_lower.ends_with(".hpp")
    {
        return false;
    }
    for d in &prog.decls {
        match d {
            Decl::Func(fd) => {
                let n = fd.name.name.as_str();
                if n.starts_with("_Z") || n.contains("::") {
                    return false;
                }
            },
            Decl::Var(v)
                if v.register_name.is_some()
                    || v.home.is_some()
                    || v.is_thread_local
                    || !matches!(v.addr_space, crate::ast::AddrSpace::None) =>
            {
                return false;
            },
            _ => {},
        }
    }
    // Features that the MIR path deliberately leaves to the legacy emitter.
    if cg.target.instrument_functions
        || cg.kasan
        || cg.bounds_check
        || cg.trapv
        || cg.stack_depth_min.is_some()
        || cg.target.auto_var_init_zero
        || cg.target.stack_protector
        || cg.target.record_mcount
        || cg.target.function_return_thunk_extern
        || cg.fp_contract
        || !matches!(cg.target.ftrace_mode, crate::cli::FtraceMode::None)
    {
        return false;
    }
    !legacy_knob_set()
}

/// Drop blocks unreachable from `mir.entry` and renumber ids/indices so the
/// verifier invariant `block.id == block index` still holds.
///
/// The SSA builder always appends a `*.dead` block after `return`/`goto`, so a
/// trivial straight-line callee lowers to two blocks (entry + dead).  Inline
/// candidate selection counts reachable blocks, hence pruning here.
fn prune_unreachable_blocks(mir: &mut MirFunction) {
    use std::collections::{HashMap, HashSet};
    let mut reachable: HashSet<u32> = HashSet::new();
    let mut roots = vec![mir.entry];
    let addr_prefix = format!(".Ll_{}_.", mir.name);
    let mut addr_labels: HashSet<String> = HashSet::new();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            match &inst.kind {
                MirInstKind::LabelAddr { label, .. } => {
                    if let Some(src) = label.strip_prefix(&addr_prefix) {
                        addr_labels.insert(src.to_string());
                    }
                },
                MirInstKind::InlineAsm(ia) => {
                    for (name, sym) in &ia.goto_labels {
                        if sym.strip_prefix(&addr_prefix).is_some() {
                            addr_labels.insert(name.clone());
                        }
                    }
                },
                _ => {},
            }
        }
    }
    for bb in &mir.blocks {
        if let Some(src) = bb.name.strip_prefix("label.") {
            if addr_labels.contains(src) {
                roots.push(bb.id);
            }
        }
        if addr_labels.contains(&bb.name) {
            roots.push(bb.id);
        }
    }
    let mut stack = roots;
    while let Some(id) = stack.pop() {
        if !reachable.insert(id) {
            continue;
        }
        let Some(bb) = mir.blocks.get(id as usize) else {
            continue;
        };
        match &bb.term {
            MirTerm::Jmp(t) => stack.push(*t),
            MirTerm::Branch { t, f, .. } => {
                stack.push(*t);
                stack.push(*f);
            },
            MirTerm::IndirectJump { targets, .. } => {
                stack.extend(targets.iter().copied());
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
    }
    if reachable.len() == mir.blocks.len() {
        return;
    }
    let mut remap: HashMap<u32, u32> = HashMap::new();
    let mut new_blocks = Vec::with_capacity(reachable.len());
    for bb in &mir.blocks {
        if reachable.contains(&bb.id) {
            let new_id = new_blocks.len() as u32;
            remap.insert(bb.id, new_id);
            let mut nb = bb.clone();
            nb.id = new_id;
            new_blocks.push(nb);
        }
    }
    for nb in &mut new_blocks {
        match &mut nb.term {
            MirTerm::Jmp(t) => {
                if let Some(&n) = remap.get(t) {
                    *t = n;
                }
            },
            MirTerm::Branch { t, f, .. } => {
                if let Some(&n) = remap.get(t) {
                    *t = n;
                }
                if let Some(&n) = remap.get(f) {
                    *f = n;
                }
            },
            MirTerm::IndirectJump { targets, .. } => {
                *targets = targets
                    .iter()
                    .filter_map(|t| remap.get(t).copied())
                    .collect();
            },
            _ => {},
        }
    }
    mir.blocks = new_blocks;
    if let Some(&e) = remap.get(&mir.entry) {
        mir.entry = e;
    }
}

/// P2: optimizer skipped the AST-roundtrip SSA pipeline for MIR-owned
/// functions; run the same inner SSA passes directly on the SSA built here,
/// then lower that single SSA to MIR (one SSA construction per function).
fn optimize_mir_ssa(
    ssa: &mut crate::ssa::ir::Function,
    f: &FuncDecl,
    cg: &Codegen,
    sigs: &ProgramSigs,
) {
    let t = std::time::Instant::now();
    let mut ran = false;
    // AST admission cannot predict the CFG size after switch and goto lowering.
    // Apply the same block budget as the AST round trip before VRP allocates
    // per-edge range maps (e.g. sqlite3VdbeExec). MIR lowering still runs.
    if sigs.ssa_pass_funcs.contains(f.name.name.as_str())
        && (cg.opt_level == 0 || ssa.blocks.len() <= crate::ssa::structure::MAX_SSA_BLOCKS)
    {
        ssa.fenv_access = sigs.fenv_access;
        // O1 gets the full per-function SSA pipeline in MIR as well; the old
        // contract only ran die/dbe, which left O1 1.3-1.4x slower than gcc.
        // O0 keeps only the linear-time cleanup subset inside
        // run_mir_ssa_passes so compile time and debuggability stay O0-like.
        let pass_level = cg.opt_level;
        crate::ssa::passes::run_mir_ssa_passes(
            ssa,
            pass_level,
            cg.target.strict_aliasing,
            &sigs.ssa_return_ranges,
            &sigs.ssa_no_write_calls,
        );
        ran = true;
    }
    crate::ssa::known_bits::run(ssa);
    if mir_time_enabled() && ran {
        eprintln!(
            "MIRSSA fn={} pass_us={} blocks={} insts={}",
            f.name.name,
            t.elapsed().as_micros(),
            ssa.blocks.len(),
            ssa.blocks.values().map(|b| b.insts.len()).sum::<usize>()
        );
    }
}

/// Lower a callee `f` to MIR for inlining into a caller.  Unlike the full
/// `try_emit_function` pipeline this stops after lowering: no isel, no RA, no
/// frame pass.  The inlined callee MIR is spliced into the caller and then the
/// caller's own isel/RA/frame pass handles everything uniformly.
///
/// Returns `None` when the function cannot be lowered (e.g. SSA rejection,
/// static-local init failure, or `lower_function` decline), so the call site
/// is simply kept as-is.
pub(crate) fn lower_mir_for_inline(
    cg: &Codegen,
    f: &FuncDecl,
    sigs: &Arc<ProgramSigs>,
) -> Option<MirFunction> {
    let mut cf = f.clone();
    strip_auto_homes(&mut cf);
    if !lower::rewrite_static_locals(&mut cf, sigs) {
        return None;
    }
    let mut ssa = crate::ssa::build_from_func_mir_with_tables(
        &cf,
        Some(&sigs.static_table_labels),
        Some(&sigs.volatile_globals),
    )?;
    optimize_mir_ssa(&mut ssa, f, cg, sigs);
    let mut mir = lower::lower_function(&cf, &ssa, sigs, cg.target.frame_pointer)?;
    prune_unreachable_blocks(&mut mir);
    Some(mir)
}

/// Compute TU-wide MIR facts once (eligibility + program symbol/param tables)
/// and stash them on the Codegen snapshot for workers/L1 reuse.
pub(crate) fn prepare_tu(cg: &mut Codegen, prog: &Program) {
    if !is_enabled_at(cg.opt_level) {
        return;
    }
    // Per-TU cache clear: a callee lowered for one caller may be reused by
    // every later caller in the same TU.
    super::inline::clear_cache();
    if cg.mir_tu_eligible.is_none() {
        cg.mir_tu_eligible = Some(tu_eligible(cg, prog));
    }
    if cg.mir_tu_eligible == Some(true) && cg.mir_program_sigs.is_none() {
        cg.mir_program_sigs = Some(std::sync::Arc::new(lower::ProgramSigs::build_with_static_map(
            prog,
            Some(&cg.static_local_map),
            cg.opt_level,
            cg.ssa_pass_funcs.as_deref(),
        )));
    }
}

/// Attempt to compile `f` through the MIR pipeline.  Returns `false` without
/// emitting any bytes if lowering/selection/RA/preparation declined the
/// function, so the legacy AST emitter can handle it unchanged.
///
/// If the function is rejected by the MIR pipeline (as opposed to being
/// explicitly disabled at the current opt level), a diagnostic is emitted
/// when `DCC_MIR_DIAG` is set, so the fallback is no longer "silent".
pub(crate) fn try_emit_function(
    cg: &mut Codegen,
    f: &FuncDecl,
    prog: &Program,
    func_start: u64,
    pending_start: usize,
) -> bool {
    if !is_enabled_at(cg.opt_level) {
        return false;
    }
    if !mir_fn_filter(&f.name.name) {
        // Explicit DCC_MIR_ONLY/SKIP selection: not a MIR failure, no hard error.
        if std::env::var_os("DCC_MIR_DIAG").is_some() {
            eprintln!("MIRDIAG fallback fn={} reason=not-in-mir-subset", f.name.name);
        }
        return false;
    }
    if cg.mir_tu_eligible.is_none() || cg.mir_program_sigs.is_none() {
        prepare_tu(cg, prog);
    }
    if cg.mir_tu_eligible != Some(true) {
        report_mir_reject(cg, f, "tu-not-eligible");
        return false;
    }
    let sigs = cg
        .mir_program_sigs
        .clone()
        .expect("prepare_tu populates MIR program signatures");
    let timeit = mir_time_enabled();
    let t_start = std::time::Instant::now();
    macro_rules! mir_bail {
        ($stage:expr) => {{
            if timeit || mir_stats_enabled() {
                eprintln!(
                    "MIRSTAT fn={} ok=0 reason={} us={}",
                    f.name.name,
                    $stage,
                    t_start.elapsed().as_micros()
                );
            }
            if timeit {
                eprintln!(
                    "MIRTIME fn={} ok=0 stage={} us={}",
                    f.name.name,
                    $stage,
                    t_start.elapsed().as_micros()
                );
            }
            report_mir_reject(cg, f, $stage);
            return false;
        }};
    }
    macro_rules! mir_budget_check {
        ($stage:expr) => {{
            let budget_us = mir_budget_us();
            if budget_us > 0 && t_start.elapsed().as_micros() as u64 > budget_us {
                // P0-4: Budget exceeded is a compile-time diagnostic only,
                // not a codepath switch to legacy.  Report and continue with
                // unified SSA/MIR path so performance numbers are comparable.
                if std::env::var_os("DCC_MIR_DIAG").is_some() {
                    eprintln!(
                        "MIRBUDGET fn={} stage={} us={} budget={}",
                        f.name.name,
                        $stage,
                        t_start.elapsed().as_micros(),
                        budget_us
                    );
                }
                // Do NOT call mir_bail! / report_mir_reject here; that would
                // silently fall back to legacy and mask the real cost problem.
            }
        }};
    }
    macro_rules! mir_rss_check {
        ($stage:expr) => {{
            let rss_limit = mir_rss_budget_mb();
            if rss_limit > 0 && crate::debug::dbg_rss_kb() / 1024 > rss_limit {
                mir_bail!(concat!("rss-", $stage));
            }
        }};
    }
    // Cheap structural rejection before cloning the whole function AST.
    if crate::ssa::structure::ssa_admission_reject(f).is_some() {
        mir_bail!("admission");
    }
    if let Some(reason) = lower::function_early_reject(f) {
        mir_bail!(reason);
    }
    let precheck_us = t_start.elapsed().as_micros();
    mir_budget_check!("pre");
    mir_rss_check!("pre");
    // Work on a clone so the MIR attempt can (a) strip register homes that
    // the legacy SSA regalloc already delivered into the AST (our own MIR RA
    // is the single allocation authority here) and (b) lower AST switches at
    // -O0 without mutating the original function on fallback.
    let t = std::time::Instant::now();
    let mut cf = f.clone();
    strip_auto_homes(&mut cf);
    lower::prune_noreturn_dead_code(&mut cf);
    if !lower::rewrite_static_locals(&mut cf, &sigs) {
        mir_bail!("static-local-init");
    }
    if mir_dump_env("DCC_MIR_AST_DUMP")
        .as_deref()
        .is_some_and(|v| v == "1" || v == f.name.name.as_str())
    {
        eprintln!("==== AST {} ====\n{:#?}", f.name.name, cf.body);
    }
    let clone_us = t.elapsed().as_micros();
    mir_budget_check!("clone");
    let t = std::time::Instant::now();
    let mut ssa = crate::ssa::build_from_func_mir_with_tables(
        &cf,
        Some(&sigs.static_table_labels),
        Some(&sigs.volatile_globals),
    );
    if ssa.is_none() {
        let mut sw = cf.clone();
        let mut lowered = crate::ssa::structure::lower_switches_in_func(&mut sw);
        if !lowered {
            lowered = crate::ssa::structure::lower_fallthrough_switches_for_ssa_in_func(&mut sw);
        }
        if lowered {
            if let Some(s) = crate::ssa::build_from_func_mir_with_tables(
                &sw,
                Some(&sigs.static_table_labels),
                Some(&sigs.volatile_globals),
            ) {
                cf = sw;
                ssa = Some(s);
            }
        }
    }
    let ssa_us = t.elapsed().as_micros();
    mir_budget_check!("ssa");
    mir_rss_check!("ssa");
    let Some(mut ssa) = ssa else {
        mir_bail!("ssa");
    };
    optimize_mir_ssa(&mut ssa, f, cg, &sigs);
    let effective_name = f.name.name.as_str();
    if mir_dump_env("DCC_MIR_SSA_DUMP")
        .as_deref()
        .is_some_and(|v| v == "1" || v == effective_name)
    {
        eprintln!("==== MIR SSA {} ====\n{}", effective_name, crate::ssa::dump_function(&ssa));
    }
    let effective_f = &cf;
    let t = std::time::Instant::now();
    let Some(mut mir) = lower::lower_function(effective_f, &ssa, &sigs, cg.target.frame_pointer)
    else {
        mir_bail!("lower");
    };
    mir.no_write_calls = sigs.ssa_no_write_calls.clone();
    if !mir.diagnostics.is_empty() {
        cg.diagnostics.append(&mut mir.diagnostics);
    }
    if mir_check(&mir, effective_name, "lower").is_err() {
        mir_bail!("verify-lower");
    }
    mir_stage_dump(&mir, effective_name, "lower", None);
    let lower_us = t.elapsed().as_micros();
    mir_budget_check!("lower");
    // The cloned AST and SSA are dead once MIR lowering finishes.  Release
    // them before isel/RA/frame/emit so peak RSS does not retain both
    // representations for the whole function pipeline.
    drop(ssa);
    drop(cf);
    // MIR-level inlining of small direct callees (opt-in via DCC_MIR_INLINE=1).
    // Runs after lowering and before isel, while calls are still CallRaw.
    if super::inline::enabled() {
        super::inline::selectively_inline(&mut mir, cg, prog, &sigs, t_start);
        if mir_check(&mir, effective_name, "inline").is_err() {
            mir_bail!("verify-inline");
        }
        mir_stage_dump(&mir, effective_name, "inline", None);
        mir_budget_check!("inline");
        mir_rss_check!("inline");
    }
    let t = std::time::Instant::now();
    isel::select(&mut mir, cg.target.frame_pointer, cg.debug_level > 0);
    if mir_check(&mir, effective_name, "isel").is_err() {
        mir_bail!("verify-isel");
    }
    mir_stage_dump(&mir, effective_name, "isel", None);
    let isel_us = t.elapsed().as_micros();
    mir_budget_check!("isel");
    let t = std::time::Instant::now();
    let alloc = regalloc::allocate(&mir, cg.target.frame_pointer);
    if alloc.locs.len() != mir.vregs.len() && mir_verify_enabled() {
        eprintln!(
            "MIR verify failed fn={} stage=ra: locs.len={} vregs.len={}",
            effective_name,
            alloc.locs.len(),
            mir.vregs.len()
        );
        mir_bail!("verify-ra");
    }
    if mir_check(&mir, effective_name, "ra").is_err() {
        mir_bail!("verify-ra");
    }
    mir_stage_dump(&mir, effective_name, "ra", Some(&alloc.locs));
    let ra_us = t.elapsed().as_micros();
    mir_budget_check!("ra");
    let t = std::time::Instant::now();
    let Some(layout) = frame::prepare(&mut mir, &alloc, cg.target.frame_pointer) else {
        mir_bail!("frame");
    };
    if std::env::var_os("DCC_MIR_GLOBAL_ADDR_FOLD").is_none_or(|v| v != "0") {
        let allow = |sym: &str, is_func: bool| -> bool {
            if is_func {
                return false;
            }
            let resolved = cg.resolve_global_key(sym);
            if cg.is_tls_global(resolved) {
                return false;
            }
            // The folded form is RIP-relative (`sym+disp(%rip)` + R_X86_64_PC32),
            // which is valid in PIE but not for preemptible symbols in PIC/shared
            // outputs (those must go through GOT).  Keep the PIC exclusion: in a
            // shared build the address path already uses GOT, and folding around
            // it would drop the GOT indirection.
            if cg.target.pic || cg.pic_needs_got(resolved) {
                return false;
            }
            if cg.target.kernel_code_model {
                return false;
            }
            let is_defined_global = cg.globals_raw.contains_key(resolved);
            if !cg.relocatable {
                return is_defined_global || cg.labels.contains_key(resolved);
            }
            if Codegen::is_internal_label(resolved) && !is_defined_global {
                return false;
            }
            true
        };
        frame::fold_single_use_global_addrs(&mut mir, &allow);
    }
    if std::env::var_os("DCC_MIR_IJMP_FOLD").is_none_or(|v| v != "0") {
        frame::fold_indirect_jump_loads(&mut mir, &layout.restore_blocks);
    }
    if mir_check(&mir, effective_name, "frame").is_err() {
        mir_bail!("verify-frame");
    }
    mir_stage_dump(&mir, effective_name, "frame", None);
    let frame_us = t.elapsed().as_micros();
    // Final checkpoint: keep the legacy emitter as the authority whenever the
    // MIR pipeline has blown its time or memory budget before touching output.
    mir_budget_check!("frame");
    let t = std::time::Instant::now();
    let prologue_end = emit_function_body(cg, &mir, &layout, func_start);
    let emit_us = t.elapsed().as_micros();
    let func_end = cg.pos();
    std::sync::Arc::make_mut(&mut cg.func_sizes)
        .insert(f.name.name.to_string(), func_end.saturating_sub(func_start));
    let cfi = build_cfi(&layout, prologue_end);
    cg.func_cfi.insert(f.name.name.to_string(), cfi);
    collect_debug_facts(cg, f, &mir, &alloc, &layout);
    cg.check_pending_labels_closed_from(&f.name.name, pending_start);
    if mir_stats_enabled() {
        let pixels = mir.name.len();
        let _ = pixels;
        eprintln!("MIRSTAT fn={} ok=1 reason=ok us={}", f.name.name, t_start.elapsed().as_micros());
    }
    if timeit {
        eprintln!(
            "MIRTIME fn={} ok=1 stage=ok pre={} clone={} ssa={} lower={} isel={} ra={} frame={} emit={} total={}",
            f.name.name,
            precheck_us,
            clone_us,
            ssa_us,
            lower_us,
            isel_us,
            ra_us,
            frame_us,
            emit_us,
            t_start.elapsed().as_micros()
        );
    }
    true
}
