//! asm/enc_alu.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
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
    pub(crate) fn emit_asm_alu(&mut self, src: &AsmOperand, dst: &AsmOperand, op: u8, bits: u8) {
        let w = bits == 64;
        if Self::asm_operands_have_non_gpr_regs(&[src, dst]) {
            self.emit_unsupported_asm_operands("ALU");
            return;
        }
        // 段前缀 mem: emit 段前缀 + 普通 mem ALU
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
                self.emit_rex_if_used(w, *d, index.unwrap_or(0), *base, bits == 8 && *d >= 4);
                // 8 位是 `op r8, r/m8`：add=0x02、cmp=0x3A…；
                // 32/64 位才是 0x03+op*8。发 0x03 会把读到的字节当成 dword。
                self.emit_insn(&Insn::raw(&[(if bits == 8 { 0x02 } else { 0x03 }) + op * 8]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            }
            return;
        }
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
            if let AsmOperand::Reg(s, _) = src {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                // 8 位是 `op r/m8, r8`：add=0x00、cmp=0x38…
                self.emit_insn(&Insn::raw(&[(if bits == 8 { 0x00 } else { 0x01 }) + op * 8]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                if bits == 8 {
                    if *s >= 4 || *d >= 4 {
                        self.emit_insn(&Insn::raw(&[Self::rex(false, *s, 0, *d)]));
                    }
                    self.emit_insn(&Insn::raw(&[(op * 8), Self::modrm_reg_reg(*s, *d)]));
                } else {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    // 16/32/64 位支：src 在 reg、dst 在 r/m，谁 >=8 才扩谁。
                    // 两个都在低 8 个时旧代码仍发一枚裸 0x40（objdump 标成 `rex add %ebx,%eax`）。
                    self.emit_rex_if_used(w, *s, 0, *d, false);
                    self.emit_insn(&Insn::raw(&[0x01 + op * 8, Self::modrm_reg_reg(*s, *d)]));
                }
            },
            (AsmOperand::Imm(v), AsmOperand::Reg(d, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                if bits == 8 {
                    // `80 /digit ib`: ModRM.reg 装的是 **opcode 扩展**(/0..7)，绝不可被
                    // REX.R 扩成 /8..15（未定义操作码，真机 #UD）；目的寄存器在 r/m 上，
                    // d>=8 需要 REX.B，而 d∈4..7(%spl..%dil) 只需要「存在 REX」。
                    // 旧代码 8 位一支一个前缀都不发，实测 `addb $16, "+D"` 被编成
                    // `80 c7 10` = `add $0x10,%bh`（改的是 %rdi 的 8..15 位）。
                    if *d >= 4 {
                        self.emit_insn(&Insn::raw(&[0x40 | if *d >= 8 { 0x01 } else { 0 }]));
                    }
                } else {
                    self.emit_rex_if_used(w, 0, 0, *d, false);
                }
                if bits == 8 && *v >= 0 && *v <= 255 {
                    // 8 位 ALU: `80 /digit ib`。操作码**只有 0x80**，八个运算全部靠
                    // ModRM.reg(/digit) 区分；写 `0x80 + op*8` 会把 opcode 撞到其他指令上：
                    // orb→0x88(mov r/m8,r8)、adcb→0x90(nop)、andb→0xA0(mov al,moffs16)、
                    // cmpb→0xB8(mov eax,imm32) —— 整条指令流从此错位。
                    self.emit_insn(&Insn::raw(&[0x80, Self::modrm_reg_reg(op, *d), *v as u8]));
                } else if *v >= -128 && *v <= 127 {
                    // 8 位: `80 /digit ib`; 16/32/64: `83 /digit ib`（imm8 符号扩展）
                    if bits == 8 {
                        self.emit_insn(&Insn::raw(&[0x80, Self::modrm_reg_reg(op, *d), *v as u8]));
                    } else {
                        self.emit_insn(&Insn::raw(&[0x83, Self::modrm_reg_reg(op, *d), *v as u8]));
                    }
                } else if bits == 8 {
                    // 8 位但 imm 越界: 报错
                    self.asm_reject(&format!("8-bit ALU immediate out of range ({})", v));
                    self.emit_insn(&Insn::raw(&[0x90]));
                } else if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    self.emit_insn(&Insn::raw(&[0x81, Self::modrm_reg_reg(op, *d)]));
                    self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                } else {
                    // 64 位立即数: movabs rax, imm; op rax, rax (无 op reg, reg 模式用 addq)
                    self.emit_insn(&Insn::raw(&[0x48, 0xB8]));
                    self.emit_insn(&Insn::raw(&v.to_le_bytes()));
                    if *d != 0 {
                        // mov d, rax
                        if bits == 64 {
                            self.emit_insn(&Insn::raw(&[
                                Self::rex(true, 0, 0, *d),
                                0x89,
                                Self::modrm_reg_reg(0, *d),
                            ]));
                        }
                        // 现在 rax 是 imm; dst 是 d: op d, rax
                        self.emit_rex_if_used(w, *d, 0, 0, false);
                        self.emit_insn(&Insn::raw(&[0x01 + op * 8, Self::modrm_reg_reg(*d, 0)]));
                    } else {
                        // op rax, rax
                        self.emit_rex_if_used(w, 0, 0, 0, false);
                        self.emit_insn(&Insn::raw(&[0x01 + op * 8, Self::modrm_reg_reg(0, 0)]));
                    }
                }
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
                self.emit_rex_if_used(w, *d, index.unwrap_or(0), *base, bits == 8 && *d >= 4);
                self.emit_insn(&Insn::raw(&[if bits == 8 {
                    0x02 + op * 8
                } else {
                    0x03 + op * 8
                }]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[if bits == 8 {
                    0x00 + op * 8
                } else {
                    0x01 + op * 8
                }]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Imm(v),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                // `cmp mem, imm8` 的 0x83 /7 只适用于 16/32/64 位（imm8 符号扩展）；
                // 8 位必须走下面的 `0x80 /digit ib`，否则会把 dword 当比较宽度。
                if bits != 8 && *v >= -128 && *v <= 127 && op == 7 {
                    self.emit_insn(&Insn::raw(&[0x83]));
                    self.emit_asm_modrm_mem_only(7, *disp, *base, *index, *scale);
                    self.emit_insn(&Insn::raw(&[*v as u8]));
                } else if bits == 8 {
                    // 同上：内存目的也是 `80 /digit ib`，opcode 不随 op 变。
                    self.emit_insn(&Insn::raw(&[0x80]));
                    self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                    self.emit_insn(&Insn::raw(&[*v as u8]));
                } else {
                    self.emit_insn(&Insn::raw(&[0x81]));
                    self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                    self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                }
            },
            _ => {
                // 符号+寄存器寻址（`cmpb $0, 16+steal_time(%rax)` / `addq sym(%rdx), %rax`）：
                // 地址 = 符号**绝对地址**(R_X86_64_32S) + base + index*scale。
                // 旧解析把符号位移折成 SymDisp（RIP 相对 PC32），base/index 被丢 ——
                // 内核 `arch/x86/kernel/kvm.c` 的 PV_VCPU_PREEMPTED_ASM 即此形状。
                if let (
                    AsmOperand::Imm(v),
                    AsmOperand::SymMem {
                        sym,
                        addend,
                        base,
                        index,
                        scale,
                    },
                ) = (src, dst)
                {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(
                        w,
                        0,
                        index.unwrap_or(0),
                        Self::asm_mem_rex_base(*base),
                        false,
                    );
                    // `cmp mem, imm8` 的 0x83 /7 只适用于 16/32/64 位；
                    // 8 位宽度只能 `80 /digit ib`。
                    if bits != 8 && (-128..=127).contains(v) {
                        self.emit_insn(&Insn::raw(&[0x83]));
                        self.emit_asm_symmem_modrm(op, sym, *addend, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&[*v as u8]));
                    } else if bits == 8 {
                        self.emit_insn(&Insn::raw(&[0x80]));
                        self.emit_asm_symmem_modrm(op, sym, *addend, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&[*v as u8]));
                    } else {
                        self.emit_insn(&Insn::raw(&[0x81]));
                        self.emit_asm_symmem_modrm(op, sym, *addend, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                    }
                } else if let (
                    AsmOperand::SymMem {
                        sym,
                        addend,
                        base,
                        index,
                        scale,
                    },
                    AsmOperand::Reg(d, _),
                ) = (src, dst)
                {
                    // 装载形态：03+op*8 /r（add/cmp/... r, r/m）
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(
                        w,
                        *d,
                        index.unwrap_or(0),
                        Self::asm_mem_rex_base(*base),
                        bits == 8 && *d >= 4,
                    );
                    self.emit_insn(&Insn::raw(&[0x03 + op * 8]));
                    self.emit_asm_symmem_modrm(*d, sym, *addend, *base, *index, *scale);
                } else if let (
                    AsmOperand::Reg(s, _),
                    AsmOperand::SymMem {
                        sym,
                        addend,
                        base,
                        index,
                        scale,
                    },
                ) = (src, dst)
                {
                    // 写回形态：01+op*8 /r（add/cmp/... r/m, r）
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(
                        w,
                        *s,
                        index.unwrap_or(0),
                        Self::asm_mem_rex_base(*base),
                        bits == 8 && *s >= 4,
                    );
                    self.emit_insn(&Insn::raw(&[0x01 + op * 8]));
                    self.emit_asm_symmem_modrm(*s, sym, *addend, *base, *index, *scale);
                } else if let (AsmOperand::SymDisp(sym, _), AsmOperand::Reg(d, _)) = (src, dst) {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(w, *d, 0, 0, false);
                    self.emit_insn(&Insn::raw(&[0x03 + op * 8]));
                    self.emit_asm_modrm_mem_only(*d, 0, ASM_BASE_RIP, None, 1);
                    let pos = self.pos() - 4;
                    self.pending_data_rels.push((pos, sym.clone()));
                } else if let (AsmOperand::Reg(s, _), AsmOperand::SymDisp(sym, _)) = (src, dst) {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(w, *s, 0, 0, bits == 8 && *s >= 4);
                    self.emit_insn(&Insn::raw(&[0x01 + op * 8]));
                    self.emit_asm_modrm_mem_only(*s, 0, ASM_BASE_RIP, None, 1);
                    let pos = self.pos() - 4;
                    self.pending_data_rels.push((pos, sym.clone()));
                } else if let (AsmOperand::Imm(v), AsmOperand::SymDisp(sym, _)) = (src, dst) {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    if bits == 8 {
                        // 8 位宽度的 opcode 只有 `80 /digit ib`：0x81/0x83 是 16/32/64 位，
                        // 对 `addb $3, g(%rip)` 发 0x83 会把一个字节的加变成 DWORD 写
                        // （实测写掉邻接的 3 个字节，只是静态变量之间的 padding 掩盖了）。
                        self.emit_insn(&Insn::raw(&[0x80]));
                        self.emit_asm_modrm_mem_only(op, 0, ASM_BASE_RIP, None, 1);
                        let pos = self.pos() - 4;
                        self.emit_insn(&Insn::raw(&[*v as u8]));
                        self.push_rip_data_rel(pos, sym.clone(), 1);
                    } else {
                        self.emit_rex_if_used(w, 0, 0, 0, false);
                        let (opcode, imm_size): (u8, u8) =
                            if *v >= -128 && *v <= 127 { (0x83, 1) } else { (0x81, 4) };
                        self.emit_insn(&Insn::raw(&[opcode]));
                        self.emit_asm_modrm_mem_only(op, 0, ASM_BASE_RIP, None, 1);
                        let pos = self.pos() - 4;
                        if imm_size == 1 {
                            self.emit_insn(&Insn::raw(&[*v as u8]));
                        } else {
                            self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                        }
                        self.push_rip_data_rel(pos, sym.clone(), imm_size);
                    }
                } else {
                    self.asm_reject("unsupported ALU operand pattern");
                }
            },
        }
    }
    pub(crate) fn emit_asm_bit(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        opcode: u8,
        bits: u8,
    ) {
        let w = bits == 64;
        if bits == 16 {
            self.emit_insn(&Insn::raw(&[0x66]));
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                self.emit_rex_if_used(w, *s, 0, *d, bits == 8 && (*s >= 4 || *d >= 4));
                self.emit_insn(&Insn::raw(&[0x0F, opcode, Self::modrm_reg_reg(*s, *d)]));
            },
            (AsmOperand::Imm(v), AsmOperand::Reg(d, _)) => {
                let ext = match opcode {
                    0xA3 => 4,
                    0xAB => 5,
                    0xB3 => 6,
                    0xBB => 7,
                    _ => 4,
                };
                self.emit_rex_if_used(w, 0, 0, *d, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xBA, Self::modrm_reg_reg(ext, *d), *v as u8]));
            },
            (
                AsmOperand::Imm(v),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                let ext = match opcode {
                    0xA3 => 4,
                    0xAB => 5,
                    0xB3 => 6,
                    0xBB => 7,
                    _ => 4,
                };
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xBA]));
                self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[*v as u8]));
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            // SegMem dst: 发射段前缀后走普通 mem 路径
            (
                AsmOperand::Imm(v),
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xBA]));
                let ext = match opcode {
                    0xA3 => 4,
                    0xAB => 5,
                    0xB3 => 6,
                    0xBB => 7,
                    _ => 4,
                };
                self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[*v as u8]));
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::SegMem {
                    seg,
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[pfx]));
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported bit-test operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_bswap(&mut self, op: &AsmOperand, bits: u8) {
        if let AsmOperand::Reg(r, _) = op {
            if bits == 64 {
                if *r >= 8 {
                    self.emit_insn(&Insn::raw(&[0x49]));
                } else {
                    self.emit_insn(&Insn::raw(&[0x48]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xC8 + (r & 7)]));
            } else if bits == 32 {
                if *r >= 8 {
                    self.emit_insn(&Insn::raw(&[0x41]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xC8 + (r & 7)]));
            } else if bits == 16 {
                self.asm_reject("bswap on 16-bit register not supported");
            } else {
                if *r >= 8 {
                    self.emit_insn(&Insn::raw(&[0x41]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xC8 + (r & 7)]));
            }
        } else {
            self.asm_reject("unsupported bswap operand pattern");
        }
    }
    pub(crate) fn emit_asm_cmov(&mut self, src: &AsmOperand, dst: &AsmOperand, cc: u8, bits: u8) {
        let w = bits == 64;
        if bits == 16 {
            self.emit_insn(&Insn::raw(&[0x66]));
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *d, 0, *s),
                    0x0F,
                    cc,
                    Self::modrm_reg_reg(*d, *s),
                ]));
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
                self.emit_rex_if_used(w, *d, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, cc]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, cc]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported cmov operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_cmpxchg(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
        let w = bits == 64;
        // cmpxchg 编码: 8位 0F B0, 16位 66 0F B1, 32/64位 0F B1
        let opcode = if bits == 8 { 0xB0 } else { 0xB1 };
        // 段前缀 mem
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
            if let AsmOperand::Reg(s, _) = src {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                self.emit_rex_if_used(w, *s, 0, *d, bits == 8 && (*s >= 4 || *d >= 4));
                self.emit_insn(&Insn::raw(&[0x0F, opcode, Self::modrm_reg_reg(*s, *d)]));
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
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
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *d, index.unwrap_or(0), *base, bits == 8 && *d >= 4);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (AsmOperand::Reg(s, _), AsmOperand::SymDisp(sym, disp)) => {
                // cmpxchg reg, sym(%rip): 0F B1 /r with RIP-relative memory
                self.emit_rex_if_used(w, *s, 0, 0, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, ASM_BASE_RIP, None, 1);
                let pos = self.pos() - 4;
                self.pending_code_rels.push(PendingCodeRel {
                    offset: pos,
                    symbol: sym.clone(),
                    rel_type: R_X86_64_PC32,
                    addend: -4,
                });
            },
            _ => {
                self.asm_reject("unsupported cmpxchg operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_cmpxchg16b(&mut self, op: &AsmOperand) {
        // `0F C7 /1` 的 16 字节形式**必须带 REX.W**：不带 W 就是 cmpxchg8b
        // （只比较/交换 8 字节 EDX:EAX，高 8 字节不动）。旧实现 `rex(false, …)`
        // 发的是 `f0 40 0f c7 08`，SLUB 的 freelist+counters 双字更新实际只换了
        // 低 64 位（§5.20）。GAS: `lock cmpxchg16b (%rax)` → `f0 48 0f c7 08`。
        match op {
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(true, 0, index.unwrap_or(0), *base),
                    0x0F,
                    0xC7,
                ]));
                self.emit_asm_modrm_mem_only(1, *disp, *base, *index, *scale);
            },
            AsmOperand::SegMem {
                seg,
                disp,
                base,
                index,
                scale,
            } => {
                let (_code, pfx) = Self::seg_meta(*seg);
                self.emit_insn(&Insn::raw(&[
                    pfx,
                    Self::rex(true, 0, index.unwrap_or(0), *base),
                    0x0F,
                    0xC7,
                ]));
                self.emit_asm_modrm_mem_only(1, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("cmpxchg16b requires a memory operand");
            },
        }
    }
    pub(crate) fn emit_asm_cmpxchg8b(&mut self, op: &AsmOperand) {
        match op {
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                let rex = Self::rex(false, 0, index.unwrap_or(0), *base);
                if rex != 0x40 {
                    self.emit_insn(&Insn::raw(&[rex]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xC7]));
                self.emit_asm_modrm_mem_only(1, *disp, *base, *index, *scale);
            },
            AsmOperand::SegMem {
                seg,
                disp,
                base,
                index,
                scale,
            } => {
                let (_code, pfx) = Self::seg_meta(*seg);
                let rex = Self::rex(false, 0, index.unwrap_or(0), *base);
                self.emit_insn(&Insn::raw(&[pfx]));
                if rex != 0x40 {
                    self.emit_insn(&Insn::raw(&[rex]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xC7]));
                self.emit_asm_modrm_mem_only(1, *disp, *base, *index, *scale);
            },
            AsmOperand::SymDisp(sym, _) => {
                // RIP-relative: 0F C7 /1 mod=00 r/m=101 + disp32
                self.emit_insn(&Insn::raw(&[0x0F, 0xC7, 0x0D, 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("cmpxchg8b requires a memory operand");
            },
        }
    }
    /// 双操作数 `imul r, r/m`：`0F AF /r`。宽度由 `bits` 给定（16 位要 66 前缀，
    /// 只有 64 位才带 REX.W）。以前这里写死 REX.W —— `imulw %dx, %ax` 会被编成
    /// 64 位乘法，既错宽度又砸了高 32 位（`arch/x86/kvm/emulate.c` 的 `EM_ASM_2W(imul)`）。
    pub(crate) fn emit_asm_imul2(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
        let w = bits == 64;
        if bits == 8 {
            // 8 位没有双操作数形式（那是不带 reg 的 `F6 /5`），宁错不静默：
            // 宁可报 E0311 也不要发一条宽度错的指令。
            self.asm_reject("imul r/m8, r8 has no 0F AF form");
            return;
        }
        let prefix = |cg: &mut Self| {
            if bits == 16 {
                cg.emit_insn(&Insn::raw(&[0x66]));
            }
        };
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                prefix(self);
                self.emit_rex_if_used(w, *d, 0, *s, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xAF, Self::modrm_reg_reg(*d, *s)]));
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
                prefix(self);
                self.emit_rex_if_used(w, *d, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xAF]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                prefix(self);
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0x0F, 0xAF]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            (AsmOperand::SymDisp(sym, _), AsmOperand::Reg(d, _)) => {
                // imul src=*(sym(%rip)), dst=%reg: 0F AF /r
                prefix(self);
                self.emit_rex_if_used(w, *d, 0, 0, false);
                let modrm = 0x05 | ((d & 7) << 3);
                self.emit_insn(&Insn::raw(&[0x0F, 0xAF, modrm, 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            (AsmOperand::Reg(s, _), AsmOperand::SymDisp(sym, _)) => {
                // imul src=%reg, dst=sym(%rip): 0F AF /r — %reg is modrm.reg, sym is modrm.r/m
                let modrm = 0x05 | ((s & 7) << 3);
                self.emit_insn(&Insn::raw(&[0x48, 0x0F, 0xAF, modrm, 0, 0, 0, 0]));
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("unsupported imul2 operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_imul3(
        &mut self,
        src1: &AsmOperand,
        src2: &AsmOperand,
        dst: &AsmOperand,
    ) {
        // AT&T: imul $imm, src, dst  =>  src1=$imm, src2=src(reg/mem), dst=reg
        if let (AsmOperand::Imm(v), AsmOperand::Reg(d, _)) = (src1, dst) {
            match src2 {
                AsmOperand::Reg(s, _) => {
                    if *v >= -128 && *v <= 127 {
                        self.emit_insn(&Insn::raw(&[
                            Self::rex(true, *d, 0, *s),
                            0x6B,
                            Self::modrm_reg_reg(*d, *s),
                            *v as u8,
                        ]));
                    } else {
                        self.emit_insn(&Insn::raw(&[
                            Self::rex(true, *d, 0, *s),
                            0x69,
                            Self::modrm_reg_reg(*d, *s),
                        ]));
                        self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                    }
                },
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                } => {
                    if *v >= -128 && *v <= 127 {
                        self.emit_insn(&Insn::raw(&[
                            Self::rex(true, *d, index.unwrap_or(0), *base),
                            0x6B,
                        ]));
                        self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&[*v as u8]));
                    } else {
                        self.emit_insn(&Insn::raw(&[
                            Self::rex(true, *d, index.unwrap_or(0), *base),
                            0x69,
                        ]));
                        self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                    }
                },
                AsmOperand::SymDisp(sym, _) => {
                    // imul $imm, sym(%rip), %reg: 6B /r ib / 69 /r id
                    let rex = Self::rex(true, *d, 0, 0);
                    let modrm = 0x05 | ((d & 7) << 3);
                    if *v >= -128 && *v <= 127 {
                        self.emit_insn(&Insn::raw(&[rex, 0x6B, modrm, 0, 0, 0, 0, *v as u8]));
                        let pos = self.pos() - 5;
                        self.push_rip_data_rel(pos, sym.clone(), 1);
                    } else {
                        self.emit_insn(&Insn::raw(&[rex, 0x69, modrm, 0, 0, 0, 0]));
                        let pos = self.pos() - 4;
                        self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                        self.push_rip_data_rel(pos, sym.clone(), 4);
                    }
                },
                _ => {
                    self.asm_reject("unsupported imul3 src operand pattern");
                },
            }
        } else {
            self.asm_reject("unsupported imul3 operand pattern");
        }
    }
    pub(crate) fn emit_asm_popcnt(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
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
                self.emit_insn(&Insn::raw(&[0xF3]));
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *d, index.unwrap_or(0), *base),
                    0x0F,
                    0xB8,
                ]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                let r = Self::rex(w, *d, 0, *s);
                self.emit_insn(&Insn::raw(&[0xF3]));
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xB8, Self::modrm_reg_reg(*d, *s)]));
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
                self.emit_insn(&Insn::raw(&[0xF3]));
                if r != 0x40 {
                    self.emit_insn(&Insn::raw(&[r]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, 0xB8]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported popcnt operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_rotate(&mut self, src: &AsmOperand, dst: &AsmOperand, op: u8, bits: u8) {
        self.emit_asm_shift(src, dst, op, bits);
    }
    pub(crate) fn emit_asm_setcc(&mut self, op: &AsmOperand, cc: u8) {
        match op {
            AsmOperand::Reg(r, _) => {
                // `0F 90+cc /0`：目的在 ModRM.r/m。本仓库的寄存器名表把 %ah/%ch/%dh/%bh
                // 折叠到 0..3（见 asm/expansion.rs 与 emit/expr/utils.rs），所以 8 位上下文
                // 里出现 4..7 **只可能**是 %spl/%bpl/%sil/%dil —— 与「旧式高 8 位寄存器」
                // 无关。旧代码正是把这个方向理解反了，对 4..7 不发 REX，实测
                // `sete %sil` 被编成 `0f 94 c6` = `sete %dh`（写的是 %rsi 的 8..15 位）。
                // >=8 需要的是 REX.B（r/m 字段）。
                if *r >= 4 {
                    self.emit_insn(&Insn::raw(&[0x40 | if *r >= 8 { 0x01 } else { 0 }]));
                }
                self.emit_insn(&Insn::raw(&[0x0F, cc, 0xC0 | (r & 7)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(false, 0, index.unwrap_or(0), *base),
                    0x0F,
                    cc,
                ]));
                self.emit_asm_modrm_mem_only(0, *disp, *base, *index, *scale);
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
                self.emit_insn(&Insn::raw(&[
                    Self::rex(false, 0, index.unwrap_or(0), *base),
                    0x0F,
                    cc,
                ]));
                self.emit_asm_modrm_mem_only(0, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported setcc operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_shift(&mut self, src: &AsmOperand, dst: &AsmOperand, op: u8, bits: u8) {
        let w = bits == 64;
        // 段前缀 mem: 段前缀 + 普通 mem shift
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
            match src {
                AsmOperand::Imm(v) => {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                    if *v == 1 {
                        self.emit_insn(&Insn::raw(&[0xD1]));
                        self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                    } else {
                        self.emit_insn(&Insn::raw(&[0xC1]));
                        self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                        self.emit_insn(&Insn::raw(&[*v as u8]));
                    }
                },
                AsmOperand::Reg(c, _) if *c == 1 => {
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                    }
                    self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                    self.emit_insn(&Insn::raw(&[0xD3]));
                    self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                },
                _ => {
                    self.asm_reject("shift SegMem: only $imm or %cl supported");
                },
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Imm(v), AsmOperand::Reg(d, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, 0, *d, bits == 8 && *d >= 4);
                // 8 位移位用的是**不带 imm 后缀的那一族**：D0 /digit（移位 1）与
                // C0 /digit ib。D1/C1 是 16/32/64 位的，拿来做 8 位会把整个
                // 32 位移过去（实测解码回来的是 %eax 而不是 %al）。
                if *v == 1 {
                    self.emit_insn(&Insn::raw(if bits == 8 { &[0xD0] } else { &[0xD1] }));
                    self.emit_insn(&Insn::raw(&[Self::modrm_reg_reg(op, *d)]));
                } else {
                    self.emit_insn(&Insn::raw(if bits == 8 { &[0xC0] } else { &[0xC1] }));
                    self.emit_insn(&Insn::raw(&[Self::modrm_reg_reg(op, *d), *v as u8]));
                }
            },
            // 兼容: shift $cl 实际语义是 shl/sar/shr/r 任意 reg 作为 count 来源
            // 但 x86 仅支持 %cl; 这里扩展为任意 GP (mov 到 cl 后 D3 /4)
            (AsmOperand::Reg(c, _), AsmOperand::Reg(d, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                if *c != 1 {
                    // 任意 reg: 先 mov c, cl 再 D3 /4（AT&T 的 `mov %src, %dst`：src 在
                    // ModRM.reg、rcx 在 r/m）。所以扩展 c 的是 **REX.R**，不是 REX.B：
                    // 旧代码发 0x49(W|B) 会把两个字段读成 `mov %rcx,%r9` —— 方向颠倒，
                    // 既砸了 %r9，cl 也仍然没设置。
                    self.emit_insn(&Insn::raw(&[0x48 | if *c >= 8 { 0x04 } else { 0 }]));
                    self.emit_insn(&Insn::raw(&[0x89, Self::modrm_reg_reg(*c, 1)]));
                }
                self.emit_rex_if_used(w, 0, 0, *d, bits == 8 && *d >= 4);
                // 同上：寄存器计数（%cl）的 8 位形式是 `D2 /digit`，不是 `D3`。
                self.emit_insn(&Insn::raw(&[
                    if bits == 8 { 0xD2 } else { 0xD3 },
                    Self::modrm_reg_reg(op, *d),
                ]));
            },
            (
                AsmOperand::Imm(v),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                if *v == 1 {
                    self.emit_insn(&Insn::raw(&[0xD1]));
                    self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                } else {
                    self.emit_insn(&Insn::raw(&[0xC1]));
                    self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
                    self.emit_insn(&Insn::raw(&[*v as u8]));
                }
            },
            (
                AsmOperand::Reg(c, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *c == 1 => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0xD3]));
                self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Reg(c, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                // 任意 reg: 先 mov cl, c 再 D3
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                if *c >= 8 {
                    self.emit_insn(&Insn::raw(&[0x49]));
                } else {
                    self.emit_insn(&Insn::raw(&[0x48]));
                }
                self.emit_insn(&Insn::raw(&[0x89, Self::modrm_reg_reg(*c, 1)]));
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, false);
                self.emit_insn(&Insn::raw(&[0xD3]));
                self.emit_asm_modrm_mem_only(op, *disp, *base, *index, *scale);
            },
            (AsmOperand::Imm(count), AsmOperand::SymDisp(sym, _)) if (0..=255).contains(count) => {
                // `sarq $5, sym(%rip)`：移位指令对内存目标只有 `C1 /id ib` 这一族（imm8），
                // 编码与上面 `(Imm, SymDisp)` 那条 ALU 形状同一家。以前这里没有分支，
                // 直接 `asm_reject("unsupported shift operand pattern")`（E0311）——
                // 但长期以来没人看见：数据 pushsection 里的指令整体被丢弃（见
                // `elf/output.rs::encode_insn_into_data_pushsection`），而
                // `arch/x86/kernel/callthunks.c:70` 的 `INCREMENT_CALL_DEPTH` 正是
                // `sarq $5, PER_CPU_VAR(__x86_call_depth)` 这一形。不丢弃之后必须把它能编出来，
                // 否则就从「静默缺代码」变成「静默错代码」（更坏）。
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, 0, 0, false);
                self.emit_insn(&Insn::raw(&[0xC1]));
                self.emit_asm_modrm_mem_only(op, 0, ASM_BASE_RIP, None, 1);
                let pos = self.pos() - 4;
                self.emit_insn(&Insn::raw(&[*count as u8]));
                self.push_rip_data_rel(pos, sym.clone(), 1);
            },
            _ => {
                self.asm_reject("unsupported shift operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_shld_shrd(
        &mut self,
        src: &AsmOperand,
        dst: &AsmOperand,
        count: &AsmOperand,
        is_shld: bool,
        bits: u8,
    ) {
        let w = bits == 64;
        let op = if is_shld { 0xA5u8 } else { 0xADu8 };
        let op_imm = if is_shld { 0xA4u8 } else { 0xACu8 };
        if bits == 16 {
            self.emit_insn(&Insn::raw(&[0x66]));
        }
        match (src, dst, count) {
            // shld %cl, %src, %dst: src=Reg(%cl), dst=Reg(src), count=Reg(dst)
            (AsmOperand::Reg(c, _), AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) if *c == 1 => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, 0, *d),
                    0x0F,
                    op,
                    Self::modrm_reg_reg(*s, *d),
                ]));
            },
            // shld $imm, %src, %dst: src=Imm(count), dst=Reg(src), count=Reg(dst)
            (AsmOperand::Imm(v), AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, 0, *d),
                    0x0F,
                    op_imm,
                    Self::modrm_reg_reg(*s, *d),
                    *v as u8,
                ]));
            },
            // shldq $imm, %src, (%mem): src=Imm(count), dst=Reg(src), count=Mem(dst)
            (
                AsmOperand::Imm(v),
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, index.unwrap_or(0), *base),
                    0x0F,
                    op_imm,
                ]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
                self.emit_insn(&Insn::raw(&[*v as u8]));
            },
            // shldq %cl, %src, (%mem): src=Reg(%cl), dst=Reg(src), count=Mem(dst)
            (
                AsmOperand::Reg(c, _),
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) if *c == 1 => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, index.unwrap_or(0), *base),
                    0x0F,
                    op,
                ]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported shld/shrd operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_test(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
        let w = bits == 64;
        // `sym`（无偏移）与 `sym+N` 是同一个内存操作数，只是偏移不同：先归一成
        // `SymDisp(_, 0)`，下面的符号臂就不必每个都写两遍。
        let norm = |op: &AsmOperand| -> AsmOperand {
            match op {
                AsmOperand::Sym(sym) => AsmOperand::SymDisp(sym.clone(), 0),
                other => other.clone(),
            }
        };
        let src = norm(src);
        let dst = norm(dst);
        let src = &src;
        let dst = &dst;
        // 段前缀 mem: 段前缀 + 普通 mem test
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
                    if bits == 8 { 0x84 } else { 0x85 },
                ]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            }
            return;
        }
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
            if let AsmOperand::Reg(s, _) = src {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, index.unwrap_or(0), *base),
                    if bits == 8 { 0x84 } else { 0x85 },
                ]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, 0, *d, bits == 8);
                self.emit_insn(&Insn::raw(&[
                    if bits == 8 { 0x84 } else { 0x85 },
                    Self::modrm_reg_reg(*s, *d),
                ]));
            },
            (AsmOperand::Imm(v), AsmOperand::Reg(d, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, 0, *d, bits == 8);
                if bits == 8 {
                    if *v >= 0 && *v <= 255 {
                        self.emit_insn(&Insn::raw(&[0xF6, Self::modrm_reg_reg(0, *d), *v as u8]));
                    } else if *v >= -128 && *v <= -1 {
                        // 负值: 0xF6 /0 ib 接受 unsigned 8-bit, 负值截断为 u8
                        self.emit_insn(&Insn::raw(&[0xF6, Self::modrm_reg_reg(0, *d), *v as u8]));
                    } else {
                        self.asm_reject(&format!("8-bit test immediate out of range ({})", v));
                        self.emit_insn(&Insn::raw(&[0x90]));
                    }
                } else if *v >= -128 && *v <= 127 && (*d & 7) == 0 {
                    // test $imm8, %al/ax/eax/rax 优化形式: A8 ib / 66 A9 iw / A9 id / 48 A9 id
                    let opcode = if bits == 16 { 0x66A9u16 } else { 0xA9u16 };
                    if bits == 16 {
                        self.emit_insn(&Insn::raw(&[0x66]));
                        self.emit_insn(&Insn::raw(&[0xA9]));
                        self.emit_insn(&Insn::raw(&(*v as i16).to_le_bytes()));
                    } else if *v >= i8::MIN as i64 && *v <= i8::MAX as i64 {
                        self.emit_insn(&Insn::raw(&[0xA8, *v as u8]));
                    } else if bits == 32 {
                        self.emit_insn(&Insn::raw(&[0xA9]));
                        self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                    } else {
                        // 64 位 + 大 imm
                        if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                            self.emit_insn(&Insn::raw(&[0xA9]));
                            self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                        } else {
                            // 64 位 imm: 走通用 modrm 形式
                            self.emit_insn(&Insn::raw(&[0xF7, Self::modrm_reg_reg(0, *d)]));
                            self.emit_insn(&Insn::raw(&v.to_le_bytes()));
                        }
                    }
                    let _ = opcode;
                } else if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0xF7, Self::modrm_reg_reg(0, *d)]));
                    self.emit_insn(&Insn::raw(&(*v as i16).to_le_bytes()));
                } else if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    self.emit_insn(&Insn::raw(&[0xF7, Self::modrm_reg_reg(0, *d)]));
                    self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                } else {
                    // 64 位 imm 走 movabs + test
                    self.emit_insn(&Insn::raw(&[0x48, 0xB8]));
                    self.emit_insn(&Insn::raw(&v.to_le_bytes()));
                    self.emit_insn(&Insn::raw(&[
                        Self::rex(w, 0, 0, 0),
                        0x85,
                        Self::modrm_reg_reg(0, *d),
                    ]));
                }
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, index.unwrap_or(0), *base),
                    if bits == 8 { 0x84 } else { 0x85 },
                ]));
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
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *d, index.unwrap_or(0), *base),
                    if bits == 8 { 0x84 } else { 0x85 },
                ]));
                self.emit_asm_modrm_mem_only(*d, *disp, *base, *index, *scale);
            },
            (
                AsmOperand::Imm(v),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                // 8 位 (testb) 必须发 F6 /0 ib：F7 是 TEST r/m32, imm32，
                // 按 32 位读立即数会把后面 3 字节指令当 imm 吞掉，整段错位。
                // 内核 `constant_test_bit_acquire` 的 `asm("testb %2,%1" : "=@ccnz" :
                // "m" (byte), "i" (mask))` 就落在这个臂，错位后 objtool 报
                // `unannotated intra-function call`。
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, 0, index.unwrap_or(0), *base),
                    if bits == 8 { 0xF6 } else { 0xF7 },
                ]));
                self.emit_asm_modrm_mem_only(0, *disp, *base, *index, *scale);
                if bits == 8 {
                    self.emit_insn(&Insn::raw(&[*v as u8]));
                } else if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                } else {
                    self.asm_reject(&format!("32/64-bit test mem immediate out of range ({})", v));
                    self.emit_insn(&Insn::raw(&[0x90]));
                }
            },
            // `testb $imm, sym(%rip)` / `testl $imm, sym+8(%rip)`：内核
            // `_static_cpu_has` 的 `testb %[bitnum], %a[cap_byte]` 就是这个形。
            // `%a[...]` 把「只能接立即数」的地址常量渲染成裸符号（不带 `$`），
            // 于是操作数对是 `(Imm, Sym|SymDisp)` 而不是 `(Imm, Mem)`；不接它就是
            // `unsupported test operand pattern`。接了才与 GAS 一致：
            // F6/F7 /0 + RIP 相对 ModRM + `R_X86_64_PC32`（`-mcmodel=kernel` 下数据符号
            // 超出 32 位绝对地址，只能 PC 相对）。
            (AsmOperand::Imm(v), AsmOperand::SymDisp(sym, disp)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                // 立即数形式没有寄存器操作数，ModRM 的 reg 域是 `/0` 扩展：GAS 在这里
                // 不发 REX（`testb $4, foo(%rip)` = `F6 05 rel32 04`），所以上下两个
                // `0` 也不能因为「8 位上下文」而强垫一个 `0x40`。
                self.emit_rex_if_used(w, 0, 0, 0, false);
                self.emit_insn(&Insn::raw(&[if bits == 8 { 0xF6 } else { 0xF7 }]));
                self.emit_asm_modrm_mem_only(0, *disp, ASM_BASE_RIP, None, 1);
                // disp32 就压在刚写的 ModRM 后面：重定位位置要在立即数之前算。
                let pos = self.pos() - 4;
                // addend 必须按「disp32 后面还有没有字节」算：PC32 的 A = off - 4 - imm_size。
                // testb/testl 的立即数紧跟在 disp32 后面，CPU 从 P+4+imm_size 处取 RIP：
                // 沿用 `-4` 会让有效地址整体偏 imm_size（实测 `_static_cpu_has` 的
                // `testb $1, boot_cpu_data+114` 得到 `boot_cpu_data+0x73`，GCC 是 `+0x72` ——
                // 读的是相邻的另一个 capability bit，运行期 CPU 特性判定就错了）。
                let imm_size: i64 = if bits == 8 { 1 } else { 4 };
                self.pending_code_rels.push(PendingCodeRel {
                    offset: pos,
                    symbol: sym.clone(),
                    rel_type: R_X86_64_PC32,
                    addend: -4 - imm_size,
                });
                if bits == 8 {
                    self.emit_insn(&Insn::raw(&[*v as u8]));
                } else if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    self.emit_insn(&Insn::raw(&(*v as i32).to_le_bytes()));
                } else {
                    self.asm_reject(&format!(
                        "32/64-bit test symbol immediate out of range ({})",
                        v
                    ));
                    self.emit_insn(&Insn::raw(&[0x90]));
                }
            },
            // `test %reg, sym(%rip)` 与它的 AT&T 逆序写法（`test` 两侧可交换）。
            (AsmOperand::Reg(s, _), AsmOperand::SymDisp(sym, disp))
            | (AsmOperand::SymDisp(sym, disp), AsmOperand::Reg(s, _)) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                // 8 位只有在 reg 是 4..7（%spl/%bpl/%sil/%dil）时才必须要 REX：没它
                // 那四个编码会被读成 %ah/%ch/%dh/%bh。%al..%dl 与 GAS 一样不发前缀。
                let need_byte_rex = bits == 8 && (4..8).contains(&(*s & 15));
                self.emit_rex_if_used(w, *s, 0, 0, need_byte_rex);
                self.emit_insn(&Insn::raw(&[if bits == 8 { 0x84 } else { 0x85 }]));
                self.emit_asm_modrm_mem_only(*s, *disp, ASM_BASE_RIP, None, 1);
                let pos = self.pos() - 4;
                self.pending_code_rels.push(PendingCodeRel {
                    offset: pos,
                    symbol: sym.clone(),
                    rel_type: R_X86_64_PC32,
                    addend: -4,
                });
            },
            _ => {
                self.asm_reject("unsupported test operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_unary_rm(&mut self, op: &AsmOperand, ext: u8, bits: u8) {
        let w = bits == 64;
        // 操作码组: INC/DEC (ext 0/1) 用 0xFE (8位) / 0xFF (16+位);
        // 其他单操作数组 (NOT/NEG/MUL/IMUL/DIV/IDIV, ext 2-7) 用 0xF6 (8位) / 0xF7 (16+位)
        let opcode = if bits == 8 {
            if ext <= 1 {
                0xFE
            } else {
                0xF6
            }
        } else {
            if ext <= 1 {
                0xFF
            } else {
                0xF7
            }
        };
        match op {
            AsmOperand::Reg(r, _) => {
                // 16 位寄存器操作数（`notw %ax` / `negw %ax` / `mulw %cx`）要 66 前缀：
                // 缺它发出去的是 32 位形式，改的是 %eax 而不是 %ax。Mem 分支一直有这一句，
                // Reg 分支漏了 —— `arch/x86/kvm/emulate.c` 的 `EM_ASM_1(not/neg)` 与
                // `EM_ASM_1SRC2(mul/div)` 都按宽度展开，一撞就到。
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, 0, *r, bits == 8);
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(ext, *r)]));
            },
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            } => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, 0, index.unwrap_or(0), *base, bits == 8);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(ext, *disp, *base, *index, *scale);
            },
            AsmOperand::SymDisp(sym, _) => {
                // Symbolic RIP-relative: inc/dec/not/neg sym(%rip)
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                // RIP 相对的 modrm 是 `mod=00 rm=101`，它由 opcode 的 ext 与 rm=5 构成，
                // 没有任何字段需要扩展 ⇒ 64 位以下不该发前缀（旧代码发的是裸 0x40，
                // 产物被 objdump 标成 `rex incl %gs:0x0(%rip)`）。
                self.emit_rex_if_used(w, 0, 0, 0, bits == 8);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(ext, 0, ASM_BASE_RIP, None, 1);
                let pos = self.pos() - 4;
                self.pending_data_rels.push((pos, sym.clone()));
            },
            _ => {
                self.asm_reject("unsupported unary operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_xadd(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
        let w = bits == 64;
        // xadd 编码: 8位 0F C0, 16位 66 0F C1, 32/64位 0F C1
        let opcode = if bits == 8 { 0xC0 } else { 0xC1 };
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
            if let AsmOperand::Reg(s, _) = src {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[0x0F, opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            }
            return;
        }
        match (src, dst) {
            (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) => {
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, 0, *d),
                    0x0F,
                    opcode,
                    Self::modrm_reg_reg(*s, *d),
                ]));
            },
            (
                AsmOperand::Reg(s, _),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_insn(&Insn::raw(&[
                    Self::rex(w, *s, index.unwrap_or(0), *base),
                    0x0F,
                    opcode,
                ]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            },
            _ => {
                self.asm_reject("unsupported xadd operand pattern");
            },
        }
    }
    pub(crate) fn emit_asm_xchg(&mut self, src: &AsmOperand, dst: &AsmOperand, bits: u8) {
        let w = bits == 64;
        if Self::asm_operands_have_non_gpr_regs(&[src, dst]) {
            self.emit_unsupported_asm_operands("xchg");
            return;
        }
        // xchg 编码: 8位 86 /r, 16位 66 86 /r, 32位 87 /r, 64位 REX.W 87 /r
        let opcode = if bits == 8 { 0x86 } else { 0x87 };
        // 段前缀 mem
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
            if let AsmOperand::Reg(s, _) = src {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
                self.emit_insn(&Insn::raw(&[opcode]));
                self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
            }
            return;
        }
        if let (AsmOperand::Reg(s, _), AsmOperand::Reg(d, _)) = (src, dst) {
            if bits >= 32 {
                if *s == 0 {
                    // xchg eax, reg 快捷编码 90+rd
                    if *d >= 8 {
                        self.emit_insn(&Insn::raw(&[0x41]));
                    }
                    self.emit_insn(&Insn::raw(&[0x90 + (d & 7)]));
                } else if *d == 0 {
                    if *s >= 8 {
                        self.emit_insn(&Insn::raw(&[0x41]));
                    }
                    self.emit_insn(&Insn::raw(&[0x90 + (s & 7)]));
                } else {
                    self.emit_rex_if_used(w, *s, 0, *d, bits == 8 && (*s >= 4 || *d >= 4));
                    self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*s, *d)]));
                }
            } else {
                if bits == 16 {
                    self.emit_insn(&Insn::raw(&[0x66]));
                }
                self.emit_rex_if_used(w, *s, 0, *d, bits == 8 && (*s >= 4 || *d >= 4));
                self.emit_insn(&Insn::raw(&[opcode, Self::modrm_reg_reg(*s, *d)]));
            }
        } else if let (
            AsmOperand::Reg(s, _),
            AsmOperand::Mem {
                disp,
                base,
                index,
                scale,
            },
        ) = (src, dst)
        {
            if bits == 16 {
                self.emit_insn(&Insn::raw(&[0x66]));
            }
            self.emit_rex_if_used(w, *s, index.unwrap_or(0), *base, bits == 8 && *s >= 4);
            self.emit_insn(&Insn::raw(&[opcode]));
            self.emit_asm_modrm_mem_only(*s, *disp, *base, *index, *scale);
        } else {
            self.asm_reject("unsupported xchg operand pattern");
        }
    }
    pub(crate) fn parse_cmov_cond(cond: &str) -> (Option<u8>, u8) {
        // 剥离可选宽度后缀 w/l/q
        let (cc_str, bits) = if let Some(stripped) = cond.strip_suffix('w') {
            (stripped, 16u8)
        } else if let Some(stripped) = cond.strip_suffix('l') {
            (stripped, 32u8)
        } else if let Some(stripped) = cond.strip_suffix('q') {
            (stripped, 64u8)
        } else {
            (cond, 64u8)
        };
        let cc = match cc_str {
            "z" | "ze" | "e" => 0x44,
            "nz" | "ne" => 0x45,
            "a" | "nbe" => 0x47,
            "ae" | "nb" | "nc" => 0x43,
            "b" | "c" | "nae" => 0x42,
            "be" | "na" => 0x46,
            "l" | "nge" => 0x4C,
            "le" | "ng" => 0x4E,
            "g" | "nle" => 0x4F,
            "ge" | "nl" => 0x4D,
            "s" => 0x48,
            "ns" => 0x49,
            "o" => 0x40,
            "no" => 0x41,
            "p" | "pe" => 0x4A,
            "np" | "po" => 0x4B,
            _ => return (None, bits),
        };
        (Some(cc), bits)
    }
}
