//! asm/enc_simd.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan §3.1 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::Codegen;
use crate::codegen::x86_64::*;
use crate::const_eval::{self, ConstValue};
use crate::debug::*;
use crate::diagnostics::{Diagnostic, Severity, Span};
use crate::ir::{self, *};
use crate::semantics::{self, *};
use crate::target::Target;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
impl Codegen {
    /// Emit SSE instruction header with correct prefix order.
    /// Order: legacy prefix (66/F2/F3 if any) -> REX (if any) -> opcode.
    /// `prefix` is 0x66/0xF2/0xF3/0x0F (0x0F means no legacy prefix).
    pub(crate) fn emit_sse_header(&mut self, prefix: u8, rex: u8) {
        if prefix == 0x66 || prefix == 0xF2 || prefix == 0xF3 {
            self.emit_insn(&Insn::raw(&[prefix]));
        }
        if rex != 0 {
            self.emit_insn(&Insn::raw(&[0x40 | rex]));
        }
        self.emit_insn(&Insn::raw(&[0x0F]));
    }
    pub(crate) fn emit_asm_amx_3op(
        &mut self,
        dst: &AsmOperand,
        src1: &AsmOperand,
        src2: &AsmOperand,
        opcode: u8,
        pp: u8,
    ) {
        let (d, s1, s2) = match (dst, src1, src2) {
            (AsmOperand::Reg(d, ds), AsmOperand::Reg(s, ss), AsmOperand::Reg(t, ts))
                if *ds == ASM_REG_TMM && *ss == ASM_REG_TMM && *ts == ASM_REG_TMM =>
            {
                (*d, *s, *t)
            },
            _ => {
                self.asm_reject("AMX tdp* needs tmm regs");
                return;
            },
        };
        self.emit_vex4_prefix(d, s2, 2, 0, s1, 0, pp);
        self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(d, s2)]));
    }
    /// 操作数里是否带 zmm —— AVX-512 助记符（vmovdqa64/vpxorq/vpsraw...）必须走 EVEX。
    pub(crate) fn asm_op_is_zmm(op: &AsmOperand) -> bool {
        matches!(op, AsmOperand::Reg(_, c) if *c == ASM_REG_ZMM)
    }
    pub(crate) fn asm_any_zmm(ops: &[AsmOperand]) -> bool {
        ops.iter().any(Self::asm_op_is_zmm)
    }
    /// 由操作数里最宽的向量寄存器类决定 EVEX/VEX 的 L 值（128/256/512）。
    pub(crate) fn asm_vec_width(ops: &[AsmOperand]) -> u16 {
        let mut w = 128u16;
        for op in ops {
            if let AsmOperand::Reg(_, c) = op {
                if *c == ASM_REG_ZMM {
                    return 512;
                }
                if *c == ASM_REG_YMM {
                    w = 256;
                }
            }
        }
        w
    }
    /// 目的是掩码寄存器 `%k0-%k7`（vpcmpgtb %zmm4,%zmm1,%k1 这类 EVEX 写 k）。
    pub(crate) fn asm_op_is_mask(op: &AsmOperand) -> bool {
        matches!(op, AsmOperand::Reg(_, c) if *c == ASM_REG_K)
    }
    pub(crate) fn emit_asm_evex_2op(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        l: u16,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        let l_bits: u8 = if l >= 512 {
            2u8
        } else if l >= 256 {
            1u8
        } else {
            0u8
        };
        // 目的是内存 → 用 store 形态（vmovdqa64 的 6F → 7F 等），与 VEX 路径一致。
        let opcode: u8 = if matches!(
            dst,
            AsmOperand::Mem { .. } | AsmOperand::SegMem { .. } | AsmOperand::SymDisp(..)
        ) {
            match (map, opcode) {
                (1, 0x10) => 0x11,
                (1, 0x28) => 0x29,
                (1, 0x6F) => 0x7F,
                _ => opcode,
            }
        } else {
            opcode
        };
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds)) if *ss >= 128 && *ds >= 128 => {
                self.emit_evex_prefix(*d, *s, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if *ds >= 128 => {
                self.emit_evex_prefix_x(*d, index.unwrap_or(0), *base, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if *ds >= 128 => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_evex_prefix_x(*d, index.unwrap_or(0), *base, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *ss >= 128 => {
                self.emit_evex_prefix_x(*s, index.unwrap_or(0), *base, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *ss >= 128 => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_evex_prefix_x(*s, index.unwrap_or(0), *base, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::SymDisp(sym, _), AsmOperand::Reg(d, ds)) if *ds >= 128 => {
                self.emit_evex_prefix(*d, 0, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((*d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            (AsmOperand::Reg(s, ss), AsmOperand::SymDisp(sym, _)) if *ss >= 128 => {
                self.emit_evex_prefix(*s, 0, map, w, 0, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((*s & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject(&format!(
                    "unsupported evex 2-op operand pattern: src={:?} dst={:?}",
                    src, dst
                ));
            },
        }
    }
    pub(crate) fn emit_asm_evex_3op_reg(
        &mut self,
        dst: u8,
        src1: u8,
        src2: u8,
        l: u16,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        let l_bits: u8 = if l >= 512 {
            2u8
        } else if l >= 256 {
            1u8
        } else {
            0u8
        };
        self.emit_evex_prefix(dst, src2, map, w, src1, l_bits, pp, 0);
        self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(dst, src2)]));
    }
    /// EVEX 三操作数：AT&T 顺序 `(rm, vvvv, dst)` —— rm 是 Intel 的 src1（可内存），
    /// vvvv 是 Intel 的 src2，dst 可以是向量寄存器或掩码 %k。
    /// 内存源的 index ≥ 8 时通过 X' 扩展编码。
    pub(crate) fn emit_asm_evex_3op(
        &mut self,
        rm: &AsmOperand,
        vvvv: &AsmOperand,
        dst: &AsmOperand,
        l: u16,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        let l_bits: u8 = if l >= 512 {
            2u8
        } else if l >= 256 {
            1u8
        } else {
            0u8
        };
        let d = match dst {
            AsmOperand::Reg(d, ds) if *ds >= 128 => *d,
            _ => {
                self.asm_reject(&format!(
                    "unsupported evex 3-op dst pattern: dst={:?} vvvv={:?} rm={:?}",
                    dst, vvvv, rm
                ));
                return;
            },
        };
        let v = match vvvv {
            AsmOperand::Reg(s, ss) if *ss >= 128 => *s,
            _ => {
                self.asm_reject("unsupported evex 3-op vvvv pattern");
                return;
            },
        };
        match rm {
            AsmOperand::Reg(s2, sz2) if *sz2 >= 128 => {
                self.emit_evex_prefix(d, *s2, map, w, v, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(d, *s2)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_evex_prefix_x(d, index.unwrap_or(0), *base, map, w, v, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            AsmOperand::SegMem {
                seg,
                disp,
                base,
                index,
                scale,
            } => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_evex_prefix_x(d, index.unwrap_or(0), *base, map, w, v, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            AsmOperand::SymDisp(sym, _) => {
                self.emit_evex_prefix(d, 0, map, w, v, l_bits, pp, 0);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject(&format!(
                    "unsupported evex 3-op dst pattern: dst={:?} vvvv={:?} rm={:?}",
                    dst, vvvv, rm
                ));
            },
        }
    }
    pub(crate) fn emit_asm_fma_3op(
        &mut self,
        src1: &AsmOperand,
        src2: &AsmOperand,
        dst: &AsmOperand,
        l: u8,
        pp: u8,
        opcode: u8,
        w: u8,
        _is_scalar: bool,
    ) {
        // AT&T: src1=ops[0] (Intel src2=modrm.r/m), src2=ops[1] (Intel src1=VEX.vvvv), dst=ops[2] (Intel dst=modrm.reg)
        let d = match dst {
            AsmOperand::Reg(d, ds) if *ds >= 128 => *d,
            _ => {
                self.asm_reject("unsupported FMA dst pattern");
                return;
            },
        };
        let s1 = match src2 {
            AsmOperand::Reg(s, ss) if *ss >= 128 => *s,
            _ => {
                self.asm_reject("unsupported FMA src1 pattern");
                return;
            },
        };
        // src1 (AT&T first) = Intel src2 = modrm.r/m
        match src1 {
            AsmOperand::Reg(s2, sz2) if *sz2 >= 128 => {
                // reg-reg-reg: all three are registers
                self.emit_vex4_prefix(d, *s2, 2, w, s1, l, pp);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(d, *s2)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                // reg-reg-mem: memory is in AT&T first operand
                self.emit_vex4_prefix(d, *base, 2, w, s1, l, pp);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            AsmOperand::SegMem {
                seg,
                disp,
                base,
                index,
                scale,
            } => {
                // reg-reg-segmem: 段前缀 + VEX + modrm
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_vex4_prefix(d, *base, 2, w, s1, l, pp);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            AsmOperand::SymDisp(sym, _) => {
                // reg-reg-sym: RIP-relative
                self.emit_vex4_prefix(d, 0, 2, w, s1, l, pp);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("unsupported FMA src2 pattern");
            },
        }
    }
    pub(crate) fn emit_asm_fpu_load(
        &mut self,
        op: &AsmOperand,
        opcode: u8,
        ext: u8,
        has_0f: bool,
        rex_w: bool,
    ) {
        if let AsmOperand::Mem {
            disp,
            base,
            index,
            scale,
        } = op
        {
            self.emit_insn(&Insn::raw(&[Self::rex(rex_w, 0, index.unwrap_or(0), *base)]));
            if has_0f {
                self.emit_insn(&Insn::raw(&[0x0F]));
            }
            self.emit_insn(&Insn::raw(&[opcode]));
            self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
        } else if let AsmOperand::SegMem {
            seg,
            disp,
            base,
            index,
            scale,
        } = op
        {
            let (_code, pfx) = Self::seg_meta(*seg);
            self.emit_insn(&Insn::raw(&[pfx, Self::rex(false, 0, index.unwrap_or(0), *base)]));
            if has_0f {
                self.emit_insn(&Insn::raw(&[0x0F]));
            }
            self.emit_insn(&Insn::raw(&[opcode]));
            self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
        } else if let AsmOperand::SymDisp(sym, _) = op {
            // 全局变量 RIP-relative: mod=00 r/m=101
            self.emit_insn(&Insn::raw(&[Self::rex(false, 0, 0, 0)]));
            if has_0f {
                self.emit_insn(&Insn::raw(&[0x0F]));
            }
            self.emit_insn(&Insn::raw(&[opcode, 0x05 | (ext << 3), 0, 0, 0, 0]));
            let pos = self.pos() - 4;
            self.pending_data_rels.push((pos, sym.clone()));
        } else {
            self.asm_reject("fpu_load only supports mem operand");
        }
    }
    /// 打包整数 SIMD 双操作指令（`pxor`/`pand`/`paddb`/`pmullw` 以及移位的
    /// 变量计数形式等）。MMX 与 SSE2 共用同一套 0F 操作码：目的寄存器是 mm
    /// 时不带前缀，是 xmm 时补 0x66。旧实现只认 MMX，内核实测
    /// `lib/raid6/recov_ssse3.c` 的 `pxor %0,%%xmm1`、`pand %xmm7,%xmm3` 全被
    /// 判成 "unsupported MMX operand pattern"（同一 TU 报了几十条）。
    pub(crate) fn emit_asm_mmx_2op(&mut self, src: &AsmOperand, dst: &AsmOperand, opcode: u8) {
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if *ss == ASM_REG_MMX && *ds == ASM_REG_MMX =>
            {
                self.emit_insn(&Insn::raw(&[0x0F, opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if *ds == ASM_REG_MMX => {
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds)) if *ss == 128 && *ds == 128 => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04; // REX.R = ModRM.reg
                }
                if *s >= 8 {
                    rex |= 0x01; // REX.B = ModRM.rm
                }
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if *ds == 128 => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *ss == 128 => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym), AsmOperand::Reg(d, ds))
                if *ds == 128 =>
            {
                // RIP-relative 源: mod=00 r/m=101 + disp32 重定位
                let rex = if *d >= 8 { 0x04 } else { 0 };
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((*d & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                ]));
                let pos = self.pos() - 4;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("unsupported MMX/SSE2 packed-integer operand pattern");
            },
        }
    }

    /// 打包整数移位指令的立即数形式：`psraw $4, %xmm1`。
    ///
    /// 编码不是「变量计数操作码 + Imm 操作数」，而是独立的组指令
    /// `66 0F 71 /4 ib`（xmm）/ `0F 71 /4 ib`（mm）。`group_opcode` 是
    /// 71/72/73，`ext` 是组号 /2 /4 /6（psrldq/pslldq 是 /3 /7）。
    /// 内核实测 `lib/raid6/recov_ssse3.c` 的 `psraw $4,%xmm1` 以前落到双操作
    /// 分支被拒。
    pub(crate) fn emit_asm_packed_shift_imm(
        &mut self,
        imm: i64,
        dst: &AsmOperand,
        group_opcode: u8,
        ext: u8,
    ) {
        match dst {
            AsmOperand::Reg(d, ds) if *ds == 128 => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x01; // REX.B 扩 ModRM.rm（reg 字段是组号）
                }
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[
                    group_opcode,
                    0xC0 | ((ext & 7) << 3) | (d & 7),
                    imm as u8,
                ]));
            },
            AsmOperand::Reg(d, ds) if *ds == ASM_REG_MMX => {
                self.emit_insn(&Insn::raw(&[
                    0x0F,
                    group_opcode,
                    0xC0 | ((ext & 7) << 3) | (d & 7),
                    imm as u8,
                ]));
            },
            _ => {
                self.asm_reject("packed shift imm needs mmx/xmm register");
            },
        }
    }

    /// `psllw/psrlw/psraw/pslld/psrld/psrad/psllq/psrlq` 的两种形态：
    /// 源是立即数走组指令 imm8 形式，否则走变量计数的双操作形式。
    pub(crate) fn emit_asm_packed_shift(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        var_opcode: u8,
        group_opcode: u8,
        ext: u8,
    ) {
        if let AsmOperand::Imm(v) = src {
            self.emit_asm_packed_shift_imm(*v, dst, group_opcode, ext);
        } else {
            self.emit_asm_mmx_2op(src, dst, var_opcode);
        }
    }
    pub(crate) fn emit_asm_pextr_imm8(
        &mut self,
        imm: i64,
        src_xmm: u8,
        dst: &AsmOperand,
        opcode: u8,
        w: u8,
    ) {
        match dst {
            AsmOperand::Reg(r, sz) if *sz < 128 => {
                self.emit_vex4_prefix(src_xmm, *r, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(src_xmm, *r), imm as u8]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_vex4_prefix(src_xmm, *base, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(src_xmm, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm as u8]));
            },
            AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym) => {
                // RIP-relative dest: mod=00 r/m=101
                self.emit_vex4_prefix(src_xmm, 0, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((src_xmm & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                    imm as u8,
                ]));
                let pos = self.pos() - 5;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("pextr dst must be gpr or mem");
            },
        }
    }
    pub(crate) fn emit_asm_pinsr_imm8(
        &mut self,
        imm: i64,
        src: &AsmOperand,
        dst_xmm: u8,
        opcode: u8,
        w: u8,
    ) {
        match src {
            AsmOperand::Reg(r, sz) if *sz < 128 => {
                self.emit_vex4_prefix(dst_xmm, *r, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(dst_xmm, *r), imm as u8]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_vex4_prefix(dst_xmm, *base, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(dst_xmm, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm as u8]));
            },
            AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym) => {
                // RIP-relative source: mod=00 r/m=101
                self.emit_vex4_prefix(dst_xmm, 0, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((dst_xmm & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                    imm as u8,
                ]));
                let pos = self.pos() - 5;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("pinsr src must be gpr or mem");
            },
        }
    }
    pub(crate) fn emit_asm_scan(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        opcode: u8,
        bits: u8,
    ) {
        let w = bits == 64;
        if let AsmOperand::SegMem {
            seg,
            disp,
            base,
            index,
            scale,
        } = src
        {
            let (_code, pfx) = Self::seg_meta(*seg);
            self.emit_insn(&Insn::raw(&[pfx]));
            if let AsmOperand::Reg(d, _) = dst {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *d, index.unwrap_or(0), *base),
                    0x0F,
                    opcode,
                ]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                // 16 位操作数（`bsfw %dx, %ax`）与下面的 Mem→Reg 分支同一条规矩：
                // 缺 66 前缀发出去的是 32 位形式，写的是 %eax 而不是 %ax。
                // "`bits == 16` 只在 Mem 分支发前缀"这个不对称是历史遗留，被
                // `arch/x86/kvm/emulate.c` 的 `EM_ASM_2W(bsf/bsr)` 撞上。
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                let r = Self::rex(w, *d, 0, *s);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, _),
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                let r = Self::rex(w, *d, index.unwrap_or(0), *base);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported scan operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_sse_2op_imm_mem(
        &mut self,
        dst: u8,
        src: &AsmOperand,
        map: u8,
        w: u8,
        vvvv: u8,
        l: u8,
        pp: u8,
        opcode: u8,
        imm: i64,
    ) {
        match src {
            AsmOperand::Reg(s, ss) if *ss == 128 => {
                self.emit_vex4_prefix(dst, *s, map, w, vvvv, l, pp);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(dst, *s), imm as u8]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_vex4_prefix(dst, *base, map, w, vvvv, l, pp);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(dst, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm as u8]));
            },
            AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym) => {
                // RIP-relative source: mod=00 r/m=101
                if map == 1 {
                    self.emit_vex3_prefix(dst, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(dst, 0, map, w, vvvv, l, pp);
                }
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((dst & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                    imm as u8,
                ]));
                let pos = self.pos() - 5;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("src must be xmm or mem");
            },
        }
    }
    pub(crate) fn emit_asm_sse_arith(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        prefix: u8,
        opcode: u8,
    ) {
        let is_xmm = |_r: u8, sz: u8| sz == 128;
        // 段前缀 mem src: 段前缀 + 普通 mem sse arith
        if let AsmOperand::SegMem {
            seg,
            disp,
            base,
            index,
            scale,
        } = src
        {
            let (_code, pfx) = Self::seg_meta(*seg);
            self.emit_insn(&Insn::raw(&[pfx]));
            if let AsmOperand::Reg(d, ds) = dst {
                if is_xmm(*d, *ds) {
                    let mut rex = 0u8;
                    if *d >= 8 {
                        rex |= 0x04;
                    }
                    if *base >= 8 {
                        rex |= 0x01;
                    }
                    if index.unwrap_or(0) >= 8 {
                        rex |= 0x02;
                    }
                    self.emit_sse_header(prefix, rex);
                    self.emit_insn(&Insn::raw(&[opcode]));
                    self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
                }
            }
            return;
        }
        // 段前缀 mem dst
        if let AsmOperand::SegMem {
            seg,
            disp,
            base,
            index,
            scale,
        } = dst
        {
            let (_code, pfx) = Self::seg_meta(*seg);
            self.emit_insn(&Insn::raw(&[pfx]));
            if let AsmOperand::Reg(s, ss) = src {
                if is_xmm(*s, *ss) {
                    let mut rex = 0u8;
                    if *s >= 8 {
                        rex |= 0x04;
                    }
                    if *base >= 8 {
                        rex |= 0x01;
                    }
                    if index.unwrap_or(0) >= 8 {
                        rex |= 0x02;
                    }
                    self.emit_sse_header(prefix, rex);
                    self.emit_insn(&Insn::raw(&[opcode]));
                    self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
                }
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if is_xmm(*s, *ss) && is_xmm(*d, *ds) =>
            {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *s >= 8 {
                    rex |= 0x01;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if is_xmm(*s, *ss) => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported sse arith operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_sse_cmp_packed(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        imm_op: &AsmOperand,
        prefix: u8,
        opcode: u8,
    ) {
        let imm8 = match imm_op {
            AsmOperand::Imm(v) => *v as u8,
            _ => 0,
        };
        let is_xmm = |_r: u8, sz: u8| sz == 128;
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if is_xmm(*s, *ss) && is_xmm(*d, *ds) =>
            {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *s >= 8 {
                    rex |= 0x01;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s), imm8]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm8]));
            },
            _ => {
                self.asm_reject("unsupported sse cmp/shuffle operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_sse_mov(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        single: bool,
        to_xmm64: bool,
    ) {
        let prefix = if single && !to_xmm64 { 0xF3u8 } else { 0xF2u8 };
        let is_xmm = |_r: u8, sz: u8| sz == 128;
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if is_xmm(*s, *ss) && is_xmm(*d, *ds) =>
            {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *s >= 8 {
                    rex |= 0x01;
                }
                self.emit_insn(&Insn::raw(&[prefix]));
                if rex != 0 {
                    self.emit_insn(&Insn::raw(&[0x40 | rex]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x10, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_insn(&Insn::raw(&[prefix]));
                if rex != 0 {
                    self.emit_insn(&Insn::raw(&[0x40 | rex]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x10]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if is_xmm(*s, *ss) => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_insn(&Insn::raw(&[prefix]));
                if rex != 0 {
                    self.emit_insn(&Insn::raw(&[0x40 | rex]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x11]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported sse mov operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_sse_mov_packed(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        prefix: u8,
        load_op: u8,
        store_op: u8,
    ) {
        let is_xmm = |_r: u8, sz: u8| sz == 128;
        match (src, dst) {
            // mem -> xmm (load)
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[load_op]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            // xmm -> mem (store)
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if is_xmm(*s, *ss) => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[store_op]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            // xmm -> xmm (reg-reg move, use load_op)
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if is_xmm(*s, *ss) && is_xmm(*d, *ds) =>
            {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *s >= 8 {
                    rex |= 0x01;
                }
                self.emit_sse_header(prefix, rex);
                self.emit_insn(&Insn::raw(&[load_op, Self::modrm_reg_reg(*d, *s)]));
            },
            _ => {
                self.asm_reject("unsupported sse packed mov operand pattern");
            },
        }
    }
    /// `movntdqa xmm, m128` —— SSE4.1 的三字节 opcode（`66 0F 38 2A /r`）。
    ///
    /// `emit_asm_sse_mov_packed` 只发二字节 opcode（`0F xx`），所以这条不能
    /// 复用它。`drivers/gpu/drm/i915/i915_memcpy.c` 的 `__memcpy_ntdqa()` 用
    /// 它做 16 字节流式读，四路展开的形式也一并覆盖。只有 mem → xmm 一种
    /// 形状（GAS 不接受寄存器源），其余形状照旧走拒绝路径。
    pub(crate) fn emit_asm_movntdqa(&mut self, src: &AsmOperand, dst: &AsmOperand) {
        match (src, dst) {
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if *ds == 128 => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                self.emit_sse_header(0x66, rex);
                self.emit_insn(&Insn::raw(&[0x38, 0x2A]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("movntdqa needs mem -> xmm");
            },
        }
    }
    pub(crate) fn emit_asm_tileloadd(&mut self, op0: &AsmOperand, op1: &AsmOperand) {
        let (tmm, disp, base, index, scale) = match (op0, op1) {
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, sz),
            ) if *sz == ASM_REG_TMM => (*d, *disp, *base, *index, *scale),
            (
                AsmOperand::Reg(d, sz),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *sz == ASM_REG_TMM => (*d, *disp, *base, *index, *scale),
            _ => {
                self.asm_reject("tileloadd needs tmm and mem");
                return;
            },
        };
        self.emit_insn(&Insn::raw(&[0xC4, 0xE2, 0x7B, 0x4B]));
        self.emit_asm_modrm_mem_only(tmm, disp, base, index, scale);
    }
    pub(crate) fn emit_asm_tilestored(&mut self, op0: &AsmOperand, op1: &AsmOperand) {
        let (tmm, disp, base, index, scale) = match (op0, op1) {
            (
                AsmOperand::Reg(s, sz),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *sz == ASM_REG_TMM => (*s, *disp, *base, *index, *scale),
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(s, sz),
            ) if *sz == ASM_REG_TMM => (*s, *disp, *base, *index, *scale),
            _ => {
                self.asm_reject("tilestored needs tmm and mem");
                return;
            },
        };
        self.emit_insn(&Insn::raw(&[0xC4, 0xE2, 0x7A, 0x4B]));
        self.emit_asm_modrm_mem_only(tmm, disp, base, index, scale);
    }
    /// 向量寄存器类判定：`AsmOperand::Reg` 的第二字段对 GPR 是位宽(8/16/32/64)，
    /// 对向量/其它寄存器是**类码**（xmm=ASM_REG_XMM，ymm=ASM_REG_YMM，zmm=ASM_REG_ZMM）。
    fn vex_vec_class(c: u8) -> bool {
        c == ASM_REG_XMM || c == ASM_REG_YMM
    }
    /// VEX 2-op 编码（vmovdqa/vmovups/vsqrtps/vbroadcast*/crc32 等共用一个入口）。
    ///
    /// 旧实现有三处系统性缺陷，都会产出「能写出来但语义错」的字节：
    ///   1. 每个 SIMD 臂都写死 `*ss == 128 && *ds == 128`（只认 xmm），ymm 形态一个
    ///      都匹配不上，全部落到函数末尾的 crc32 兜底臂 —— 那里只看 `pp <= 1`，于是
    ///      `vmovdqa %0, %%ymm0`（pp=1、map=1、opcode=0x6F）被当成 crc32w，发出
    ///      `66 0F 38 6F /r` 这条根本不存在的指令。实测 `arch/x86/kvm/emulate.c` 经
    ///      `arch/x86/kvm/fpu.h` 的 `_kvm_read/write_avx_reg` 命中：objdump 从该条起
    ///      整段错位（`66 0f 38 6f (bad)`），objtool 报 `.Lasm_local_*(): can't find
    ///      starting instruction`。
    ///   2. 不分方向。搬运族的 store 形态要和 load 分开选（0x10/0x11、0x28/0x29、
    ///      0x6F/0x7F、0x12/0x13、0x16/0x17 —— 注意 6F 的 store 是 7F，不是 +1），
    ///      旧实现让 `vmovdqa %%ymm0, mem` 也发 0x6F（load 编码）。
    ///   3. 3 字节 VEX（C5）只有 R 位，rm/base 为 r8-r15 时必须改用 4 字节 VEX（C4）的 B 位；
    ///      旧实现只按 map 选前缀，高编号寄存器被静默编成低编号。
    pub(crate) fn emit_asm_vex_2op(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        l: u8,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        // VEX.L 由操作数的寄存器类决定（xmm=0、ymm=1）；没有向量寄存器时沿用调用方
        // 给的值 —— 老调用点有传字节宽 128 的（按 u8 参与 `l << 2` 时本来就截断成 0）。
        // 源/目的类别可能不同（vpbroadcastb xmm→ymm、vcvtpd2ps ymm→xmm），取较宽者：
        // L 只描述「这条指令处理多少位」，两者不一致时必有一侧是 YMM。
        let src_cls: u8 = match src {
            AsmOperand::Reg(_, c) if Self::vex_vec_class(*c) => *c,
            _ => 0,
        };
        let dst_cls: u8 = match dst {
            AsmOperand::Reg(_, c) if Self::vex_vec_class(*c) => *c,
            _ => 0,
        };
        let vec_class: u8 = if src_cls == ASM_REG_YMM || dst_cls == ASM_REG_YMM {
            ASM_REG_YMM
        } else if src_cls == ASM_REG_XMM || dst_cls == ASM_REG_XMM {
            ASM_REG_XMM
        } else {
            0
        };
        let l: u8 = if vec_class == ASM_REG_YMM {
            1
        } else if vec_class == ASM_REG_XMM {
            0
        } else if l >= 128 {
            0
        } else {
            l.min(1)
        };
        // 目的操作数是内存 → 用 store 形态（见上面第 2 条）。
        let opcode: u8 = if matches!(
            dst,
            AsmOperand::Mem { .. } | AsmOperand::SegMem { .. } | AsmOperand::SymDisp(..)
        ) {
            match (map, opcode) {
                (1, 0x10) => 0x11,
                (1, 0x28) => 0x29,
                (1, 0x6F) => 0x7F,
                (1, 0x12) => 0x13,
                (1, 0x16) => 0x17,
                _ => opcode,
            }
        } else {
            opcode
        };
        // 3 字节 VEX 只带得动 0-7 的 rm/base；r8-r15 走 4 字节 VEX（见上面第 3 条）。
        let use_vex3 = |rm: u8| map == 1 && rm < 8;
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if Self::vex_vec_class(*ss) && Self::vex_vec_class(*ds) =>
            {
                if use_vex3(*s) {
                    self.emit_vex3_prefix(*d, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*d, *s, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if Self::vex_vec_class(*ds) => {
                if use_vex3(*base) {
                    self.emit_vex3_prefix(*d, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*d, *base, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if Self::vex_vec_class(*ss) => {
                if use_vex3(*base) {
                    self.emit_vex3_prefix(*s, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*s, *base, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::SymDisp(sym, _), AsmOperand::Reg(d, ds)) if Self::vex_vec_class(*ds) => {
                // VEX RIP-relative load: 走 mod=00 r/m=101 + disp32 (与标量 mov 一致)
                if use_vex3(0) {
                    self.emit_vex3_prefix(*d, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*d, 0, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            // SegMem → Reg: 段前缀 + VEX + mem
            (
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if Self::vex_vec_class(*ds) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                if use_vex3(*base) {
                    self.emit_vex3_prefix(*d, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*d, *base, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            // Reg → SegMem: 段前缀 + VEX + mem
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if Self::vex_vec_class(*ss) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                if use_vex3(*base) {
                    self.emit_vex3_prefix(*s, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*s, *base, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::Reg(s, ss), AsmOperand::SymDisp(sym, _)) if Self::vex_vec_class(*ss) => {
                if use_vex3(0) {
                    self.emit_vex3_prefix(*s, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*s, 0, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((s & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            // ldtilecfg / sttilecfg 形式: (None, Reg) 或 (Reg, None) — vvvv=0
            (AsmOperand::None, AsmOperand::Reg(d, ds)) if *ds >= 128 => {
                if use_vex3(*d) {
                    self.emit_vex3_prefix(*d, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*d, 0, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(0, *d)]));
            },
            (AsmOperand::Reg(s, ss), AsmOperand::None) if *ss >= 128 => {
                if use_vex3(*s) {
                    self.emit_vex3_prefix(*s, 0, l, pp);
                } else {
                    self.emit_vex4_prefix(*s, 0, map, w, 0, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(0, *s)]));
            },
            // crc32 类 GPR-GPR / GPR-Mem: 无 VEX 前缀, 0F 38 F0/F1 + ModR/M
            // pp=0 → F2 (crc32b/crc32l/crc32q), pp=1 → 66 (crc32w); w=1 → REX.W (crc32q)
            //
            // 守卫必须同时看 map 和 opcode：旧代码只判 `pp <= 1`，把 vmovdqa 的
            // mem→reg（pp=1、opcode=0x6F）也吃了进来。crc32 的调用点传的 map 是 0。
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _))
                if map == 0 && (opcode == 0xF0 || opcode == 0xF1) =>
            {
                let prefix: u8 = if pp == 0 { 0xF2 } else { 0x66 };
                // mandatory prefix must precede REX
                self.emit_insn(&Insn::raw(&[prefix]));
                if w == 1 {
                    self.emit_insn(&Insn::raw(&[0x48]));
                } // REX.W
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if map == 0 && (opcode == 0xF0 || opcode == 0xF1) => {
                let prefix: u8 = if pp == 0 { 0xF2 } else { 0x66 };
                self.emit_insn(&Insn::raw(&[prefix]));
                if w == 1 {
                    self.emit_insn(&Insn::raw(&[0x48]));
                } // REX.W
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, _),
            ) if map == 0 && (opcode == 0xF0 || opcode == 0xF1) => {
                let prefix: u8 = if pp == 0 { 0xF2 } else { 0x66 };
                self.emit_insn(&Insn::raw(&[prefix]));
                if w == 1 {
                    self.emit_insn(&Insn::raw(&[0x48]));
                } // REX.W
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject(&format!(
                    "unsupported vex 2-op operand pattern (l:{}, pp:{}, map:{}, opcode:0x{:02x}, w:{}), src:{:?}, dst:{:?}",
                    l, pp, map, opcode, w, src, dst
                ));
                self.emit_insn(&Insn::raw(&[0x90]));
            },
        }
    }
    pub(crate) fn emit_asm_vex_3op_imm8_check(
        &mut self,
        src1: &AsmOperand,
        src2: &AsmOperand,
        dst: &AsmOperand,
        pp: u8,
        opcode: u8,
        map: u8,
        _is_scalar: bool,
    ) {
        // 参数归一化。调用点历史上混用两套约定:
        //   浮点组传 (w, opcode, pp) —— vaddss (0, 0x58, 2)、vaddsd (1, 0x58, 3);
        //   整数组传 (pp, opcode, map) —— vpmulld (1, 0x40, 2)、vpaddb (1, 0xFC, 0)。
        // 先按第 6 个数字把两组分开, 再归一成 VEX 前缀的 (w, pp, map):
        //   3 → sd 族 (F2 前缀, W=1, 0F 映射); 2 → 0F38 映射 (pp 恒为 66);
        //   0 → 0F 映射 (此时第 4 参数就是 pp: ps=0, pd/整数=1)。
        // 旧实现把 map 原样写进 VEX.mmmmm, 而 0 是该字段的保留值 → 产出
        // `c4 c0 ...` 这条非法 VEX; objdump/objtool 从该字节起整段错位
        // (内核 lib/raid/xor/x86/xor-avx.c 的 `vxorps %0, %%ymm0, %%ymm0` 命中,
        //  objtool 报 `can't decode instruction at .text:0x131`)。
        let (w, pp, map) = match map {
            3 => (1u8, 3u8, 1u8),
            2 => (0u8, 1u8, 2u8),
            _ => (0u8, pp, 1u8),
        };
        // L 位以前硬编码 0: `%ymm` 操作数被编成 128 位, 只算一半/只搬一半。
        // VEX.L 必须跟着目的操作数的寄存器类走。
        let l: u8 = match dst {
            AsmOperand::Reg(_, ds) if *ds == ASM_REG_YMM => 1,
            _ => 0,
        };
        // AT&T: src1=ops[0] (Intel src2=modrm.r/m), src2=ops[1] (Intel src1=VEX.vvvv), dst=ops[2] (Intel dst=modrm.reg)
        let d = match dst {
            AsmOperand::Reg(d, ds) if *ds >= 128 => *d,
            _ => {
                self.asm_reject("unsupported VEX 3-op dst pattern");
                return;
            },
        };
        let s1 = match src2 {
            AsmOperand::Reg(s, ss) if *ss >= 128 => *s,
            _ => {
                self.asm_reject("unsupported VEX 3-op src1 pattern");
                return;
            },
        };
        match src1 {
            AsmOperand::Reg(s2, sz2) if *sz2 >= 128 => {
                self.emit_asm_vex_3op_reg(d, s1, *s2, l, pp, map, opcode, w);
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_asm_vex_3op_mem(
                    d, s1, *disp, *base, *index, *scale, l, pp, map, opcode, w,
                );
            },
            AsmOperand::SegMem {
                seg,
                disp,
                base,
                index,
                scale,
            } => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_asm_vex_3op_mem(
                    d, s1, *disp, *base, *index, *scale, l, pp, map, opcode, w,
                );
            },
            AsmOperand::SymDisp(sym, _) => {
                // VEX 3-op RIP-relative: mod=00 r/m=101 + disp32
                if map == 1 && d < 8 {
                    self.emit_vex3_prefix(d, s1, l, pp);
                } else {
                    self.emit_vex4_prefix(d, 0, map, w, s1, l, pp);
                }
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("unsupported VEX 3-op src2 pattern");
            },
        }
    }
    fn emit_asm_vex_3op_mem(
        &mut self,
        dst: u8,
        src1: u8,
        disp: i32,
        base: u8,
        index: Option<u8>,
        scale: u8,
        l: u8,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        // VEX3 (C5) 带不动 B/X 扩展: base/index ≥ 8 时必须走 VEX4, 否则
        // `vxorps %ymm0, %ymm0, m(%r12)` 会把 r12 当 rsp 编出去 (实测 xor-avx.o)。
        if map == 1 && dst < 8 && base < 8 && index.unwrap_or(0) < 8 {
            self.emit_vex3_prefix(dst, src1, l, pp);
        } else {
            self.emit_vex4_prefix_x(dst, index.unwrap_or(0), base, map, w, src1, l, pp);
        }
        self.emit_insn(&Insn::raw(&[opcode]));
        self.emit_asm_modrm_mem_only(dst, disp, base, index, scale);
    }
    fn emit_asm_vex_3op_reg(
        &mut self,
        dst: u8,
        src1: u8,
        src2: u8,
        l: u8,
        pp: u8,
        map: u8,
        opcode: u8,
        w: u8,
    ) {
        // 同上: VEX3 无法编码 r/m 的 B 扩展 (src2 ≥ 8)。
        if map == 1 && dst < 8 && src2 < 8 {
            self.emit_vex3_prefix(dst, src1, l, pp);
        } else {
            self.emit_vex4_prefix(dst, src2, map, w, src1, l, pp);
        }
        self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(dst, src2)]));
    }
    /// 非 VEX 的传统 SSE 双操作编码：`[66/F2/F3] [REX] 0F [38] opcode /r`。
    ///
    /// pshufb / aes* / sha* / pabs* / pmulld / pmovsx* 这些助记符都属于 SSE
    /// 时代指令，内核在 SSSE3/AES-NI/SHA-NI 运行时探测后才调用它们。走 VEX 编
    /// 码虽然结果等价（vvvv=1111 视作未用、高 128 位清零），但整条指令变成
    /// AVX 指令 —— 在只有 SSSE3 没有 AVX 的 CPU 上（Core 2、Westmere 等）会
    /// 直接 #UD。所以这批助记符必须按传统编码发出。
    /// `map`: 1 → `0F xx`，2 → `0F 38 xx`。`pp`: 0 无前缀、1 = 0x66。
    pub(crate) fn emit_asm_sse_2op(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        pp: u8,
        map: u8,
        opcode: u8,
    ) {
        let is_xmm = |_r: u8, sz: u8| sz == ASM_REG_XMM;
        // 这里的 `pp` 用语义码（1=66/2=F2/3=F3），emit_sse_header 要的是真实前缀字节。
        let prefix: u8 = match pp {
            1 => 0x66,
            2 => 0xF2,
            3 => 0xF3,
            _ => 0,
        };
        let header = |this: &mut Self, rex: u8| {
            this.emit_sse_header(prefix, rex);
            if map == 2 {
                this.emit_insn(&Insn::raw(&[0x38]));
            }
        };
        match (src, dst) {
            (AsmOperand::Reg(s, ss), AsmOperand::Reg(d, ds))
                if is_xmm(*s, *ss) && is_xmm(*d, *ds) =>
            {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *s >= 8 {
                    rex |= 0x01;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*d, *s)]));
            },
            // 存形态：`movntdq %xmm2,(%rbx)` 这类「源寄存器 → 内存」。
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if is_xmm(*s, *ss) => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, ss),
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if is_xmm(*s, *ss) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::Reg(s, ss), AsmOperand::SymDisp(sym, _)) if is_xmm(*s, *ss) => {
                let mut rex = 0u8;
                if *s >= 8 {
                    rex |= 0x04;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((*s & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.push_rip_data_rel(pos, sym.clone(), 0);
            },
            (
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
                AsmOperand::Reg(d, ds),
            ) if is_xmm(*d, *ds) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                if *base >= 8 {
                    rex |= 0x01;
                }
                if index.unwrap_or(0) >= 8 {
                    rex |= 0x02;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (AsmOperand::SymDisp(sym, _), AsmOperand::Reg(d, ds)) if is_xmm(*d, *ds) => {
                let mut rex = 0u8;
                if *d >= 8 {
                    rex |= 0x04;
                }
                header(self, rex);
                self.emit_insn(&Insn::raw(&[opcode, 0x05 | ((d & 7) << 3), 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.push_rip_data_rel(pos, sym.clone(), 0);
            },
            _ => {
                self.asm_reject(&format!(
                    "unsupported SSE 2-op operand pattern (pp:{}, map:{}, opcode:0x{:02x}), src:{:?}, dst:{:?}",
                    pp, map, opcode, src, dst
                ));
            },
        }
    }
    /// VEX 打包移位立即数形式 `vpsraw $imm8, %xmm/ymm, %xmm/ymm`。
    ///
    /// 编码 `VEX.128/256.66.0F <group> /ext ib`。注意这组指令的 VEX 形状是
    /// **目的在 vvvv、源在 r/m**（AVX1 的 NDD 写法，与普通 NDS 指令相反）：
    /// GAS 把 `vpsraw $4,%ymm1,%ymm3` 编为 `c5 e5 71 e1 04`，即 vvvv=3(目的)、
    /// rm=1(源)、reg=4(扩展)。ModRM.reg 不编码寄存器，所以 R' 恒为 1。
    pub(crate) fn emit_asm_vex_shift_imm(
        &mut self,
        imm: &AsmOperand,
        src: &AsmOperand,
        dst: &AsmOperand,
        group: u8,
        ext: u8,
    ) {
        // zmm 目的/源 → EVEX 同形状（vvvv=目的、rm=源），只换前缀。
        if Self::asm_op_is_zmm(dst) || Self::asm_op_is_zmm(src) {
            self.emit_asm_evex_shift_imm(imm, src, dst, group, ext);
            return;
        }
        let imm = match imm {
            AsmOperand::Imm(v) => *v as u8,
            _ => {
                self.asm_reject("VEX packed shift-by-imm expects imm8");
                return;
            }
        };
        let (s, ss) = match src {
            AsmOperand::Reg(s, c) if Self::vex_vec_class(*c) => (*s, *c),
            _ => {
                self.asm_reject("VEX packed shift-by-imm src must be vector reg");
                return;
            }
        };
        let (d, ds) = match dst {
            AsmOperand::Reg(d, c) if Self::vex_vec_class(*c) => (*d, *c),
            _ => {
                self.asm_reject("VEX packed shift-by-imm dst must be vector reg");
                return;
            }
        };
        let l: u8 = if ds == ASM_REG_YMM || ss == ASM_REG_YMM { 1 } else { 0 };
        if s < 8 {
            self.emit_vex3_prefix(ext, d, l, 1);
        } else {
            self.emit_vex4_prefix(ext, s, 1, 0, d, l, 1);
        }
        self.emit_insn(&Insn::raw(&[
            group,
            0xC0 | ((ext & 7) << 3) | (s & 7),
            imm,
        ]));
    }
    /// EVEX 打包移位立即数：`62 .. <group> /ext ib`，vvvv=目的、rm=源（同 VEX NDD）。
    /// GAS 真值：`vpsraw $4,%zmm1,%zmm12` = `62 f1 1d 48 71 e1 04`。
    pub(crate) fn emit_asm_evex_shift_imm(
        &mut self,
        imm: &AsmOperand,
        src: &AsmOperand,
        dst: &AsmOperand,
        group: u8,
        ext: u8,
    ) {
        let imm = match imm {
            AsmOperand::Imm(v) => *v as u8,
            _ => {
                self.asm_reject("EVEX packed shift-by-imm expects imm8");
                return;
            },
        };
        let (s, ss) = match src {
            AsmOperand::Reg(s, c) if *c >= 128 => (*s, *c),
            _ => {
                self.asm_reject("EVEX packed shift-by-imm src must be vector reg");
                return;
            },
        };
        let (d, ds) = match dst {
            AsmOperand::Reg(d, c) if *c >= 128 => (*d, *c),
            _ => {
                self.asm_reject("EVEX packed shift-by-imm dst must be vector reg");
                return;
            },
        };
        let l_bits: u8 = if ds == ASM_REG_ZMM || ss == ASM_REG_ZMM {
            2
        } else if ds == ASM_REG_YMM || ss == ASM_REG_YMM {
            1
        } else {
            0
        };
        // ModRM.reg 只放组扩展（/ext），目的在 vvvv，所以 r=ext 恒 < 8；无 SIB，X' 置 1。
        self.emit_evex_prefix_x(ext, 0, s, 1, 0, d, l_bits, 1, 0);
        self.emit_insn(&Insn::raw(&[
            group,
            0xC0 | ((ext & 7) << 3) | (s & 7),
            imm,
        ]));
    }
    /// VEX 打包移位总入口：`$imm` 走组指令形式，寄存器计数走
    /// `VEX.NDS.66.0F <var_opcode> /r`（vpsllw 的 0xF1 等）。
    pub(crate) fn emit_asm_vex_packed_shift(
        &mut self,
        first: &AsmOperand,
        src: &AsmOperand,
        dst: &AsmOperand,
        var_opcode: u8,
        group: u8,
        ext: u8,
    ) {
        match first {
            AsmOperand::Imm(_) => self.emit_asm_vex_shift_imm(first, src, dst, group, ext),
            AsmOperand::Reg(..) if Self::asm_op_is_zmm(dst) || Self::asm_op_is_zmm(src) => {
                // EVEX 变址计数形式：rm=计数、vvvv=数据、reg=目的。
                self.emit_asm_evex_3op(first, src, dst, 512, 1, 1, var_opcode, 0)
            },
            AsmOperand::Reg(..) => {
                self.emit_asm_vex_3op_imm8_check(first, src, dst, 1, var_opcode, 0, false)
            },
            _ => self.asm_reject("VEX packed shift needs imm8 or vector reg count"),
        }
    }
    /// INVVPID/INVEPT: `66 0F 38 8x /r`。AT&T 操作数序 `m128, r64`:
    /// 128 位描述符在 r/m，扩展类型寄存器在 ModRM.reg（内核 vmx_asm2 把
    /// `"r"(ext)` 放 %rax、`"m"(operand)` 放描述符地址）。
    pub(crate) fn emit_asm_vpid_mem(&mut self, desc: &AsmOperand, ext: &AsmOperand, opcode: u8) {
        let d = match ext {
            AsmOperand::Reg(r, _) => *r,
            _ => {
                self.asm_reject("invvpid/invept need r64 as 2nd operand");
                return;
            },
        };
        match desc {
            AsmOperand::Reg(s, _) => {
                self.emit_insn(&Insn::raw(&[0x66]));
                let r = Self::rex(true, d, 0, *s);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, opcode, Self::modrm_reg_reg(d, *s)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_insn(&Insn::raw(&[0x66]));
                let r = Self::rex(true, d, index.unwrap_or(0), *base);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, opcode]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            _ => self.asm_reject("invvpid/invept need m128 as 1st operand"),
        }
    }
    /// ADCX/ADOX: 前缀(66/F3) + `0F 38 F6 /r`。AT&T 操作数序 `src, dst`,
    /// dst 进 ModRM.reg。内核 lib/crypto/x86/curve25519.h 用它做进位链加法。
    pub(crate) fn emit_asm_adx(&mut self, src: &AsmOperand, dst: &AsmOperand, pfx: u8, bits: u8) {
        let w = bits == 64;
        let d = match dst {
            AsmOperand::Reg(r, _) => *r,
            _ => {
                self.asm_reject("adcx/adox need register destination");
                return;
            },
        };
        self.emit_insn(&Insn::raw(&[pfx]));
        match src {
            AsmOperand::Reg(s, _) => {
                let r = Self::rex(w, d, 0, *s);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, 0xF6, Self::modrm_reg_reg(d, *s)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                let r = Self::rex(w, d, index.unwrap_or(0), *base);
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0x38, 0xF6]));
                self.emit_asm_modrm_mem_only(d, *disp, *base, *index, *scale);
            },
            _ => self.asm_reject("adcx/adox need register or memory source"),
        }
    }
    pub(crate) fn emit_asm_vmread(&mut self, src: &AsmOperand, dst: &AsmOperand) {
        if let (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) = (src, dst) {
            self.emit_insn(&Insn::raw(&[
                Self::rex(true, *d, 0, *s),
                0x0F,
                0x78,
                Self::modrm_reg_reg(*d, *s),
            ]));
        } else {
            self.asm_reject("vmread only supports reg,reg operands");
        }
    }
    pub(crate) fn emit_asm_vmwrite(&mut self, src: &AsmOperand, dst: &AsmOperand) {
        if let (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) = (src, dst) {
            self.emit_insn(&Insn::raw(&[
                Self::rex(true, *s, 0, *d),
                0x0F,
                0x79,
                Self::modrm_reg_reg(*s, *d),
            ]));
        } else {
            self.asm_reject("vmwrite only supports reg,reg operands");
        }
    }
    pub(crate) fn emit_asm_vpextr_imm8(
        &mut self,
        imm: i64,
        src_xmm: u8,
        dst: &AsmOperand,
        opcode: u8,
        w: u8,
    ) {
        match dst {
            AsmOperand::Reg(r, sz) if *sz < 128 => {
                self.emit_vex4_prefix(src_xmm, *r, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(src_xmm, *r), imm as u8]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_vex4_prefix(src_xmm, *base, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(src_xmm, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm as u8]));
            },
            AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym) => {
                // RIP-relative dest: mod=00 r/m=101
                self.emit_vex4_prefix(src_xmm, 0, 3, w, 0, 0, 1);
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((src_xmm & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                    imm as u8,
                ]));
                let pos = self.pos() - 5;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("vpextr dst must be gpr or mem");
            },
        }
    }
    pub(crate) fn emit_asm_vpinsr_imm8(
        &mut self,
        imm: i64,
        src: &AsmOperand,
        vvvv: u8,
        dst: u8,
        opcode: u8,
        w: u8,
    ) {
        match src {
            AsmOperand::Reg(r, sz) if *sz < 128 => {
                self.emit_vex4_prefix(dst, *r, 3, w, vvvv, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(dst, *r), imm as u8]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_vex4_prefix(dst, *base, 3, w, vvvv, 0, 1);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(dst, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[imm as u8]));
            },
            AsmOperand::SymDisp(sym, _) | AsmOperand::Sym(sym) => {
                // RIP-relative source: mod=00 r/m=101
                self.emit_vex4_prefix(dst, 0, 3, w, vvvv, 0, 1);
                self.emit_insn(&Insn::raw(&[
                    opcode,
                    0x05 | ((dst & 7) << 3),
                    0,
                    0,
                    0,
                    0,
                    imm as u8,
                ]));
                let pos = self.pos() - 5;
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("vpinsr src must be gpr or mem");
            },
        }
    }
    pub(crate) fn emit_asm_x87_mem(&mut self, op: &AsmOperand, esc: u8, ext: u8, no_modrm: bool) {
        self.emit_asm_x87_op(op, (esc, ext), (esc, ext), no_modrm);
    }
    /// x87 单操作数编码。内存形式与 st(i) 形式的 ESC/ext 可以**不同**：
    /// `fst (%r13)` 是 `D9 /2`（m32）而 `fst %st(1)` 是 `DD D1`，`fstpl` 是
    /// `DD /3` 而 `fstpt` 是 `DB /7`。旧实现把两套表合成一套（`"fst"|"fsts"|"fstl"`
    /// 全走 `D9 /2`），`fldl`/`fldt`/`fdivl`/`fmull` 都被编成 32 位载入/运算，
    /// 每个都只读写 4 个字节 —— 内核 `arch/x86/kernel/fpu/bugs.c` 的 FDIV 自检
    /// （`fldl x` / `fdivl y` / `fmull y` / `fistpl fdiv_bug`）正撞在这组形状上。
    pub(crate) fn emit_asm_x87_op(
        &mut self,
        op: &AsmOperand,
        mem: (u8, u8),
        st: (u8, u8),
        no_modrm: bool,
    ) {
        // x87 内存操作数编码: ESC opcode + ModRM (reg 字段 = ext, rm = 操作数)
        match op {
            AsmOperand::Reg(r, _) => {
                let (esc, ext) = st;
                // 寄存器操作数: st(i) 或 %ax (fnstsw)
                if no_modrm {
                    // fnstsw %ax: DF E0
                    self.emit_insn(&Insn::raw(&[esc, 0xE0]));
                } else {
                    // st(i) 操作数: 编码为 ESC C0+reg (mod=11, rm=reg)
                    self.emit_insn(&Insn::raw(&[esc, 0xC0 | (ext << 3) | (r & 7)]));
                }
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                let (esc, ext) = mem;
                // REX 必须在 ESC **之前**：`fistpl -0x40(%r13)` = `41 DF 5D C0`。
                // 漏了 REX.B 时 r13 的 r/m=101 被解码成 rbp —— dcc 的帧基址正是
                // %r13，实测那 4 个字节写到了调用者的栈上（fistpl 的输出操作数）。
                let rex_b = *base >= 8 && *base != ASM_BASE_RIP;
                let rex_x = index.is_some_and(|i| i >= 8);
                let rex = 0x40 | (u8::from(rex_x) << 1) | u8::from(rex_b);
                if rex != 0x40 {
                    self.emit_insn(&Insn::raw(&[rex]));
                }
                self.emit_insn(&Insn::raw(&[esc]));
                self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
            },
            AsmOperand::Sym(sym) | AsmOperand::SymDisp(sym, _) => {
                let (esc, ext) = mem;
                // RIP 相对内存形式（`fldl x(%rip)`）：mod=00、r/m=101、disp32 重定位。
                // `-O0` 一直这么印（`Ident` 操作数），`-O2` 在 §5.39-e 之后也这么印；
                // 没有这条臂，内核 `arch/x86/kernel/fpu/bugs.c` 的 `fldl %1`/`fdivl %2`/
                // `fmull %2`/`fistpl %0` 四个操作数全部以 E0311 拒编 —— 而 GAS 对同一
                // 形状发 `DD 05 <disp32>`，所以缺的是编码而不是源程序的写法。
                self.emit_insn(&Insn::raw(&[esc, ((ext & 7) << 3) | 5, 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("unsupported x87 operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_x87_st(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        rev_esc: u8,
        rev_ext: u8,
        fwd_esc: u8,
        fwd_ext: u8,
    ) {
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                // AT&T: fadd %st(1), %st  →  st = st + st(1)
                // dst 是 %st (0), src 是 %st(i)
                if *d == 0 {
                    // st, st(i) 形式: 使用 fwd 编码
                    self.emit_insn(&Insn::raw(&[fwd_esc, 0xC0 | (fwd_ext << 3) | (s & 7)]));
                } else {
                    // st(i), st 形式: 使用 rev 编码
                    self.emit_insn(&Insn::raw(&[rev_esc, 0xC0 | (rev_ext << 3) | (d & 7)]));
                }
            },
            _ => {
                self.asm_reject("unsupported x87 st operand pattern");
            },
        }
    }
}
