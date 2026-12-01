//! emit/expr/float.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{SimdArithOp, SimdWidth, X87Op};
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
    pub(crate) fn emit_float_convert(&mut self, from: &Type, to: &Type) {
        if matches!(from, Type::Float) && !matches!(to, Type::Float) {
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SS, 0, 0));
        // cvtss2sd xmm0, xmm0
        } else if !matches!(from, Type::Float) && matches!(to, Type::Float) {
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SD, 0, 0));
            // cvtsd2ss xmm0, xmm0
        }
    }
    pub(crate) fn emit_float_neg(&mut self, ty: &Type) {
        match ty {
            Type::Float => {
                // movabs rax, 0x80000000; movq xmm1, rax; xorps xmm0, xmm1
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x80000000u64 as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 1));
            },
            _ => {
                // movabs rax, 0x8000000000000000; movq xmm1, rax; xorpd xmm0, xmm1
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(
                            0x8000000000000000u64 as i64,
                        ),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorpd, SimdWidth::PD, 0, 1));
            },
        }
    }
    pub(crate) fn emit_float_precision_convert(&mut self, src_ty: &Type, dst_ty: &Type) {
        // 值所在的寄存器通道由 `float_in_st0` 唯一决定（a6 迁移后的不变量）：
        // `long double` 恒在 x87 `st(0)`，SSE 目标下 float/double 在 xmm0。
        // 旧注释「LongDouble is internally stored/computed as double in xmm0」与那条
        // 约定相反：80-bit 值放不进 xmm0-f64，`gen_float_store` 也是用 `fstp tbyte`
        // 才落得下 10 字节。照旧写法把 LongDouble 当成 Double，`double d = <ld 表达式>`
        // 就一条转换指令都不发，直接按 double 从 xmm0 存 —— 实测 `d = g(x)`（g 返
        // long double）在 -O0 就把返回值读成垃圾。
        let src_st0 = self.float_in_st0(src_ty);
        let dst_st0 = self.float_in_st0(dst_ty);
        if src_st0 != dst_st0 {
            // 跨寄存器组: st(0) → xmm0 / xmm0 → st(0)。
            if src_st0 {
                // `fstp` 的宽度就是那次 80→64/32 的硬件舍入（C 的赋值转换语义）。
                if matches!(dst_ty, Type::Float) {
                    self.emit_x87_to_xmm0_f32();
                } else {
                    self.emit_x87_to_xmm0();
                }
            } else {
                // f32/f64 是 80-bit 的真子集，拓宽无损。
                let from = if matches!(src_ty, Type::Float) {
                    Type::Float
                } else {
                    Type::Double
                };
                self.emit_xmm0_to_st0(&from);
            }
            return;
        }
        // 同一通道内的精度差异（SSE 下 float↔double；x87 通道下两者都在 st(0)，
        // 精度差异由下游的 fstp 宽度自然完成，无需指令）。
        let src_is_single = matches!(src_ty, Type::Float);
        let dst_is_single = matches!(dst_ty, Type::Float);
        if src_is_single == dst_is_single {
            // Both single or both double/long-double: no conversion
            return;
        }
        if src_is_single && !dst_is_single {
            // float → double: cvtss2sd xmm0, xmm0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SS, 0, 0));
        } else {
            // double/long-double → float: cvtsd2ss xmm0, xmm0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SD, 0, 0));
        }
    }
    pub(crate) fn emit_float_to_ulong(&mut self, dst: u8, is_double: bool) {
        let l_done = self.fresh_label();
        let scratch = if dst == 0 { 2 } else { 0 }; // rdx or rax

        // cvttss2si/cvttsd2si dst, xmm0 (REX.W 64 位结果)
        if is_double {
            self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, dst, 0));
        } else {
            self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SS, dst, 0));
        }
        // test dst, dst (REX.W + 85 /r, 自反 ModRM: dst>=8 同时置 REX.R+B)
        use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
        let test_gas =
            format!("test {}, {}", GAS_REG64[(dst & 15) as usize], GAS_REG64[(dst & 15) as usize]);
        self.emit_insn(
            &Insn::test_rm_reg(crate::codegen::shared::asm_operand::Width::B64, dst, dst)
                .with_gas(test_gas),
        );
        // jns .done (非负 → 正确)
        self.jmp_rel32(&l_done, JumpKind::Jns);

        // 溢出路径: 原值 > INT64_MAX
        // 加载 2^63 浮点常量到 xmm1.
        // 注意: movq 将 GPR 64 位内容解释为 double 位模式,
        // 所以不能直接加载 float 32 位模式 (会被误解释为极小 double).
        // 统一使用 double 精度: 加载 2^63 as double,
        // float 情况下先将 xmm0 提升为 double 再减.
        // 2^63 as double = 0x43E0000000000000
        self.mov_imm(scratch, 0x43E0000000000000i128);
        // movq xmm1, scratch
        self.emit_movq_gp_to_xmm(1, scratch);
        if !is_double {
            // float 情况: 先将 xmm0 从 float 提升为 double
            // cvtss2sd xmm0, xmm0: F3 0F 5A C0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SS, 0, 0));
        }
        // subsd xmm0, xmm1 (double 精度减 2^63)
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, SimdWidth::SD, 0, 1));
        if !is_double {
            // float 情况: 减完后转回 float
            // cvtsd2ss xmm0, xmm0: F2 0F 5A C0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SD, 0, 0));
        }
        // cvttss2si/cvttsd2si dst, xmm0 (余数, 现在 fits in int64)
        if is_double {
            self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, dst, 0));
        } else {
            self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SS, dst, 0));
        }
        // 加 2^63 整数校正
        self.mov_imm(scratch, 0x8000000000000000u64 as i128);
        // add dst, scratch: 01 /r (dst = r/m, scratch = reg)
        // 收敛到 AluRm{Add, B64, dst, scratch}.
        {
            let insn = Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Add,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        dst,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        scratch,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            );
            if !self.emit_insn(&insn) {
                let add_rex =
                    0x48 | if scratch >= 8 { 0x04 } else { 0 } | if dst >= 8 { 0x01 } else { 0 };
                self.emit_insn(&Insn::raw_bytes(&[
                    add_rex,
                    0x01,
                    0xC0 | ((scratch & 7) << 3) | (dst & 7),
                ]));
            }
        }

        self.label(&l_done);
    }
    pub(crate) fn emit_scalar_float_convert(&mut self, src_ty: &Type, dst_ty: &Type) {
        let dst_is_float = matches!(dst_ty, Type::Float | Type::Double);
        if !dst_is_float {
            return;
        }
        let src_is_double = matches!(src_ty, Type::Double | Type::LongDouble);
        let src_is_float = matches!(src_ty, Type::Float);
        let src_is_int = Self::is_integer_type(src_ty);
        if src_is_double && matches!(dst_ty, Type::Float) {
            // cvtsd2ss xmm0, xmm0: F2 0F 5A C0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SD, 0, 0));
        } else if src_is_float && matches!(dst_ty, Type::Double) {
            // cvtss2sd xmm0, xmm0: F3 0F 5A C0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::CvtSdSs, SimdWidth::SS, 0, 0));
        } else if src_is_int {
            // rax = integer value, convert to float/double in xmm0
            // cvtsi2ss/cvtsi2sd xmm0, rax
            if matches!(dst_ty, Type::Float) {
                // cvtsi2ss xmm0, rax: F3 48 0F 2A C0
                self.emit_insn(
                    &Insn::cvt2sd_reg(true, SimdWidth::SS, 0, 0)
                        .with_gas("cvtsi2ss %rax, %xmm0".into()),
                );
            } else {
                // cvtsi2sd xmm0, rax: F2 48 0F 2A C0
                self.emit_insn(
                    &Insn::cvt2sd_reg(true, SimdWidth::SD, 0, 0)
                        .with_gas("cvtsi2sd %rax, %xmm0".into()),
                );
            }
        }
    }
    /// `浮点 → _Bool` 的唯一真源：C11 6.3.1.2p1 的 `(value != 0)`，NaN 算真。
    ///
    /// **不能**先截断成整数再归一化：0.5 截断后是 0，`(_Bool)0.5` 会变成假
    /// （gcc 为真；夹具 `boolwide.c` 第 7 项实测）。判据直接用浮点比较，
    /// `gen_float_cmp(Ne)` 已把无序（PF）并入结果，正好就是 `!= 0` 对 NaN 的语义。
    ///
    /// 前置条件：值已在 xmm0（`Float` 走 SS，`Double`/`LongDouble` 走 SD 通道）。
    pub(crate) fn emit_xmm0_to_bool(&mut self, dst: u8, float_ty: &Type) {
        use crate::codegen::shared::asm_operand::Width;
        // xmm1 = +0.0（与 `emit_truth_flags` / `gen_float_binop` 造常量零同一手法）
        self.emit_insn(&Insn::simd_arith_reg(
            crate::codegen::x86_64::opcode::SimdArithOp::Xorps,
            crate::codegen::x86_64::opcode::SimdWidth::PS,
            1,
            1,
        ));
        // %al = (xmm0 != 0) || unordered
        self.gen_float_cmp(BinOp::Ne, float_ty);
        // %al → dst（零扩展到 64 位）
        self.emit_insn(&Insn::mov_ext(false, Width::B8, Width::B64, dst, 0));
    }
    pub(crate) fn emit_truncate_to_unsigned(&mut self, dst: u8, target_ty: &Type) {
        // `_Bool` 不是「无符号 1 字节整数」：C11 6.3.1.2p1 要求归一化为 `(value != 0)`，
        // 按宽度取低字节会把 0x200（以及任何 256 的倍数）变成 0。
        // 与 `gen_int_narrow_cast` / `reduce_assign_value_to_lvalue` 共用同一个真源。
        if matches!(target_ty, Type::Bool) {
            self.emit_normalize_bool(dst);
            return;
        }
        let (mask, is_32bit) = match target_ty {
            Type::UChar => (0xFFu32, false),
            Type::UShort => (0xFFFFu32, false),
            Type::UInt => (0, true),
            _ => return,
        };
        if is_32bit {
            // mov dst32, dst32 (89 /r, 自反 ModRM: dst>=8 同时置 REX.R+B)
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                dst,
                dst,
            ));
        } else {
            // and dst64, imm32 (REX.W 81 /4 id)
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, dst, mask as i64));
        }
    }
    /// 语句 / 分支条件的真值标志：**ZF=1 表示条件为假**，调用方随后 `je`/`jne` 直接消费。
    /// 值按本后端各自的交付约定读（整数在 GP、复数是 `rax` 指的内存对、标量浮点在
    /// `xmm0` 或 x87 `st(0)`）。
    pub(crate) fn emit_truth_flags(&mut self, ty: &Type) {
        self.emit_truth_flags_in(ty, Self::EVAL_BASE);
    }

    /// D332：全后端**唯一**一份 `[conv.bool]` 判据 —— **「与同类型的零不相等」**
    /// （[conv.bool]/1：`0`/`±0.0`/空指针 → 假，其余 → 真，NaN → 真）。
    ///
    /// 为什么必须在这里补浮点臂：本函数过去对非复数类型**一律**落到
    /// `test %rax,%rax`（按宽度），而标量浮点的值从来不在 GP 寄存器里 ——
    /// 约定是 `xmm0`（SSE 通路）或 `st(0)`（x87 / long double）。于是
    /// `if (v)` 比的是上一条指令留在 rax 里的**残值**，与 `v` 毫无关系。
    /// 实测（`-O0` 与 `-O2` 同样）：
    /// ```text
    /// volatile double vd = 0.0;  if (vd) printf("T");   →  T   (gcc: 无输出)
    /// double loc = arg;          if (loc) return 1;     →  1   (gcc: 0)
    /// 产物:  movsd -72(%r13), %xmm0 ; testq %rax, %rax ; je .L0
    /// ```
    /// `vd ? 11 : 12` / `vd && x` / `!vd` 走的也是这同一条判据（`?:` 直接调本函数，
    /// `&&`/`||`/`!` 过去各自内联了一份 `test`，本站把它们并回来）。
    ///
    /// 「无序」这一维**不在此处重写**：`ucomis{s,d}` 与 `fucomip` 在无序时
    /// CF=ZF=PF=1 的布局相同，所以浮点臂复用全树唯一那份标志翻译
    /// [`emit_x87_setcc_flags`](crate::codegen::x86_64::special::x87_floating_point::Codegen::emit_x87_setcc_flags)
    /// 并以 `BinOp::Ne` 求「不等于（无序算不等于）」，最后 `test %eax,%eax` 把它变成
    /// 调用方要的 ZF —— NaN 因此为真，`±0.0` 为假。
    ///
    /// `reg` 只对整数通路有意义（调用方把值放在哪个号）；复数 / 标量浮点 / `__int128`
    /// 的交付位置是**约定**（`rax` 指址、`xmm0`/`st(0)`、`rax:rdx`），与本参数无关。
    pub(crate) fn emit_truth_flags_in(&mut self, ty: &Type, reg: u8) {
        // 上游在 wrapper 里内联了一条 SSE 浮点判据；本站把同一条判据放在下面
        // `is_scalar_float_channel_ty` 那一臂（x87 / SSE / imaginary 三种通道共用
        // `emit_x87_setcc_flags` 的无序翻译），覆盖面更宽，故 wrapper 只做委托。
        if let Type::Complex(inner) = ty {
            let isz = inner.base.size();
            let total = isz * 2;
            match &inner.base {
                Type::Float => {
                    // 32 位浮点分量位模式: 清符号位后按位 or (±0.0 → 0)。
                    // 不能用 eax 作目的地 — 32 位 load 零扩展会破坏 rax
                    // 中的槽地址, 后续 [rax+isz] 变成对实部位模式解引用。
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Mem(
                                crate::codegen::x86_64::opcode::MemOperand {
                                    disp: 0,
                                    base: Some(0),
                                    index: None,
                                    seg: None,
                                },
                            ),
                        },
                        &[],
                    )); // mov ecx, [rax] (实部)
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        2,
                        0,
                        isz as i32,
                    )); // mov edx, [rax+isz]
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::And,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Imm(0x7FFF_FFFF),
                        },
                        &[],
                    ));
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::And,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Imm(0x7FFF_FFFF),
                        },
                        &[],
                    ));
                    // 收敛到 AluRm{Or, B32, rcx, rdx}.
                    {
                        let insn = Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Or,
                                width: crate::codegen::shared::asm_operand::Width::B32,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    2,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                            },
                            &[],
                        );
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                crate::codegen::shared::asm_operand::Width::B32,
                                1,
                                2,
                            )); // or ecx, edx
                        }
                    }
                    self.emit_insn(&Insn::test_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        1,
                        1,
                    )); // test ecx, ecx
                },
                Type::Double | Type::LongDouble => {
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Mem(
                                crate::codegen::x86_64::opcode::MemOperand {
                                    disp: 0,
                                    base: Some(0),
                                    index: None,
                                    seg: None,
                                },
                            ),
                        },
                        &[],
                    )); // mov rcx, [rax]
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        2,
                        0,
                        isz as i32,
                    )); // mov rdx, [rax+isz]
                    self.mov_imm(0, 0x7FFF_FFFF_FFFF_FFFFi128); // rax = 符号掩码
                                                                // 收敛到 AluRm{And, B64, rcx, rax} / {And, B64, rdx, rax} / {Or, B64, rcx, rdx}.
                    {
                        let mk = |d: u8, s: u8, op: crate::codegen::x86_64::opcode::AluOp| {
                            Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                    op,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        d,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        s,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            )
                        };
                        if !self.emit_insn(&mk(1, 0, crate::codegen::x86_64::opcode::AluOp::And)) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                0,
                            ));
                        }
                        if !self.emit_insn(&mk(2, 0, crate::codegen::x86_64::opcode::AluOp::And)) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            ));
                        }
                        if !self.emit_insn(&mk(1, 2, crate::codegen::x86_64::opcode::AluOp::Or)) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                2,
                            ));
                        }
                    }
                    self.emit_insn(&Insn::test_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        1,
                    )); // test rcx, rcx
                },
                _ => {
                    // 整数分量: 任一分量非零即真。result_off 8 字节
                    // 对齐, ≤8 字节复数可一次整槽载入覆盖两分量。
                    match total {
                        16 => {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                    rip_relative: false,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        1,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                                        crate::codegen::x86_64::opcode::MemOperand {
                                            disp: 0,
                                            base: Some(0),
                                            index: None,
                                            seg: None,
                                        },
                                    ),
                                },
                                &[],
                            )); // mov rcx, [rax]
                            self.emit_insn(&Insn::alu_rm_mem(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                0,
                                isz as i32,
                            )); // or rcx, [rax+isz]
                            self.emit_insn(&Insn::test_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                1,
                            )); // test rcx, rcx
                        },
                        8 => {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                    rip_relative: false,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        0,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                                        crate::codegen::x86_64::opcode::MemOperand {
                                            disp: 0,
                                            base: Some(0),
                                            index: None,
                                            seg: None,
                                        },
                                    ),
                                },
                                &[],
                            )); // mov rax, [rax]
                            self.emit_insn(&Insn::test_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                            ));
                        },
                        4 => {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                    rip_relative: false,
                                    width: crate::codegen::shared::asm_operand::Width::B32,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        0,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                                        crate::codegen::x86_64::opcode::MemOperand {
                                            disp: 0,
                                            base: Some(0),
                                            index: None,
                                            seg: None,
                                        },
                                    ),
                                },
                                &[],
                            )); // mov eax, [rax]
                            self.emit_insn(&Insn::test_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                0,
                            )); // test eax, eax
                        },
                        _ => {
                            // total==2 (_Complex char 等)
                            self.emit_insn(&Insn::mov_ext_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                0,
                                0,
                            )); // movzx eax, word [rax]
                            self.emit_insn(&Insn::test_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                0,
                            )); // test eax, eax
                        },
                    }
                },
            }
            return;
        }
        // ── 标量浮点 (含 x87 通路与 imaginary): 值在 xmm0 / st(0), 不在 GP 里 ──
        // 与同类型的 +0.0 比, 无序算「不等于」(NaN → 真), 结果 0/1 落 rax,
        // 再用 test 把它变成调用方约定的 ZF。
        if self.is_scalar_float_channel_ty(ty) {
            if self.float_in_st0(ty) {
                // x87: st(0) = 值。压入 +0.0 后 fucomip 比的是 (0.0, 值) —— Ne 对称,
                // 方向翻转不影响结果。fucomip 只弹左端, 右端要 fstp st(0) 收掉,
                // 否则每次比较漏一层 x87 栈 (8 次后溢出成静默错值)。
                self.emit_x87_fldz(); // fldz: D9 EE → st(0) = +0.0
                self.emit_insn(&Insn::x87_fixed(0xDF, 0xE9)); // fucomip st(0), st(1)
                self.emit_x87_fstp_st0(); // 不碰 EFLAGS, 可放在 setcc 之前
            } else {
                // SSE: xmm0 = 左操作数 (约定), xmm1 自反清零得 +0.0。
                let single = matches!(ty, Type::Float)
                    || matches!(ty, Type::Imaginary(inner) if matches!(inner.base, Type::Float));
                let (width, xor_mnem, ucomi_mnem) = if single {
                    (crate::codegen::x86_64::opcode::SimdWidth::SS, "xorps", "ucomiss")
                } else {
                    (crate::codegen::x86_64::opcode::SimdWidth::SD, "xorpd", "ucomisd")
                };
                let xor_op = if single {
                    crate::codegen::x86_64::opcode::SimdArithOp::Xorps
                } else {
                    crate::codegen::x86_64::opcode::SimdArithOp::Xorpd
                };
                self.emit_insn(
                    &Insn::simd_arith_reg(xor_op, width, 1, 1)
                        .with_gas(format!("{xor_mnem} %xmm1, %xmm1")),
                );
                self.emit_insn(
                    &Insn::simd_arith_reg(
                        crate::codegen::x86_64::opcode::SimdArithOp::Ucomi,
                        width,
                        0,
                        1,
                    )
                    .with_gas(format!("{ucomi_mnem} %xmm1, %xmm0")),
                );
            }
            // 唯一一份「不等于（无序算不等于）」标志翻译: rax = 0/1。
            self.emit_x87_setcc_flags(BinOp::Ne);
            self.emit_insn(&Insn::test_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                0,
            )); // test eax, eax → ZF=1  ⇔  条件为假
            return;
        }
        // ── __int128: 值在 rax:rdx, 只看 rax 会把「高 1 低 0」判成假 ──
        // 这条判据原来抄在 && / || 臂里, 现在归到唯一真源。
        // 上游补的实测同属这一臂：`pr105613` 的 `r[0] != 0`（r 是
        // `unsigned __int128` 向量）也分发到这条兜底；`or rax, rdx` 再 `test`
        // 与 Binop 臂里 `&&`/`||` 对 128 位操作数的合并判据是同一条理由。
        if matches!(ty, Type::Int128 | Type::UInt128) {
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Or,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                2,
            )); // or rax, rdx

            self.emit_insn(&Insn::test_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                0,
            )); // test rax, rax
            return;
        }
        // 根据条件类型宽度选择 test 指令: 64 位类型必须用
        // test %rax,%rax (48 85 C0), 否则高 32 位非零值会被
        // test %eax,%eax (85 C0) 误判为零.
        let name = crate::codegen::x86_64::abi::regnames::att_name_of_num(reg, 64)
            .unwrap_or_else(|| "%rax".to_string());
        if ty.size() > 4 {
            self.emit_insn(
                &Insn::test_rm_reg(crate::codegen::shared::asm_operand::Width::B64, reg, reg)
                    .with_gas(format!("test {name}, {name}")),
            ); // test reg, reg
        } else {
            let name32 = crate::codegen::x86_64::abi::regnames::att_name_of_num(reg, 32)
                .unwrap_or_else(|| "%eax".to_string());
            self.emit_insn(
                &Insn::test_rm_reg(crate::codegen::shared::asm_operand::Width::B32, reg, reg)
                    .with_gas(format!("test {name32}, {name32}")),
            ); // test reg32, reg32
        }
    }
    /// 隐式整数 → 浮点交付：值已在 GP 寄存器 `reg`，结果按 C 约定落到
    /// `xmm0`（float/double）或 `st(0)`（long double）。
    ///
    /// 与显式 `(double)i` 共用同一组指令，但这里是**值层面**转换：三元运算符
    /// 两支类型不同时（如 `e ? e : 4.0 < -c`，then 为 double、else 为 int）
    /// 必须在选中支求值后把值归一到结果类型。旧版标量三元直接 `gen_expr`
    /// 两支，else 支的 0/1 留在 rax 而 xmm0 仍是参与比较的 4.0，于是
    /// `-0.0` 分支被误判为真（pr126637 运行期死循环）。
    pub(crate) fn emit_implicit_int_to_float(&mut self, reg: u8, src: &Type, tgt: &Type) {
        if !matches!(tgt, Type::Float | Type::Double | Type::LongDouble) {
            return;
        }
        let width = if matches!(tgt, Type::Float) {
            SimdWidth::SS
        } else {
            SimdWidth::SD
        };
        if matches!(src, Type::ULong | Type::ULongLong) {
            self.emit_ulong_to_float(reg, !matches!(tgt, Type::Float));
        } else if matches!(
            src,
            Type::UInt | Type::UChar | Type::UShort | Type::Bool | Type::Enum(..)
        ) {
            // 32 位写自动零扩展高 32 位；无符号 64 位转换走上面的专用路径。
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                reg,
                reg,
            ));
            self.emit_insn(&Insn::cvt2sd_reg(true, width, 0, reg));
        } else if matches!(
            src,
            Type::Long | Type::LongLong | Type::Int | Type::Char | Type::SChar | Type::Short
        ) {
            let wide = matches!(src, Type::Long | Type::LongLong);
            if wide {
                self.emit_insn(&Insn::cvt2sd_reg(true, width, 0, reg));
            } else {
                self.emit_insn(&Insn::cvt2sd_reg_b32(true, width, 0, reg));
            }
        } else {
            return;
        }
        if matches!(tgt, Type::LongDouble) {
            self.emit_xmm0_to_st0(&Type::Double);
        }
    }

    pub(crate) fn emit_ulong_to_float(&mut self, dst: u8, is_double: bool) {
        let l_pos = self.fresh_label();
        let l_done = self.fresh_label();

        // test dst, dst (REX.W + 85 /r, 自反 ModRM: dst>=8 同时置 REX.R+B)
        use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
        let test_gas =
            format!("test {}, {}", GAS_REG64[(dst & 15) as usize], GAS_REG64[(dst & 15) as usize]);
        self.emit_insn(
            &Insn::test_rm_reg(crate::codegen::shared::asm_operand::Width::B64, dst, dst)
                .with_gas(test_gas),
        );
        // jns .pos (bit63=0 → 正数, 直接转换)
        self.jmp_rel32(&l_pos, JumpKind::Jns);

        // bit63=1: 值 >= 2^63
        // 经典 libgcc 算法: t = (x >> 1) | (x & 1); r = (double)t * 2.
        // 被移出的 bit0 必须并回低位当 **sticky 位**: 只做 `x >> 1` 会把
        // 「有余数」这一事实丢掉，非默认舍入模式下的方向随之丢失 ——
        // x = 2^63+1 在 FE_UPWARD 下应舍到 2^63+2048，而 (x>>1)=2^62
        // 是精确值，乘 2 得 2^63（fp-uint64-convert-double-2 的 fooc 即此）。
        let scratch = if dst == 0 { 2 } else { 0 }; // rdx or rax
        self.mov(scratch, dst);
        // and scratch, 1
        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, scratch, 1));
        // shr dst, 1: 无符号除以 2 (清除 bit63)
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                op: crate::codegen::x86_64::opcode::ShiftOp::Shr,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    dst,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(1),
            },
            &[],
        ));
        // or dst, scratch: 移出的 bit0 作 sticky 位并回
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                op: crate::codegen::x86_64::opcode::AluOp::Or,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    dst,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    scratch,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
            },
            &[],
        ));
        // cvtsi2ss/sd xmm0, dst (REX.W 64 位操作数)
        if is_double {
            self.emit_insn(&Insn::cvt2sd_reg(true, SimdWidth::SD, 0, dst));
            // addsd xmm0, xmm0: 乘 2.0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, SimdWidth::SD, 0, 0));
        } else {
            self.emit_insn(&Insn::cvt2sd_reg(true, SimdWidth::SS, 0, dst));
            // addss xmm0, xmm0: 乘 2.0
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, SimdWidth::SS, 0, 0));
        }
        self.jmp_rel32(&l_done, JumpKind::Jmp);

        // .pos: 正数路径
        self.label(&l_pos);
        if is_double {
            self.emit_insn(&Insn::cvt2sd_reg(true, SimdWidth::SD, 0, dst));
        } else {
            self.emit_insn(&Insn::cvt2sd_reg(true, SimdWidth::SS, 0, dst));
        }

        self.label(&l_done);
    }
    pub(crate) fn emit_xmm_rax_disp(&mut self, pfx: u8, xmm: u8, off: i64) {
        // movss/movsd xmm, [rax+off]. 收敛到 simd_mov_mem_base.
        // pfx: F3=SS (movss), F2=SD (movsd).
        let width = if pfx == 0xF3 {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        self.emit_insn(&Insn::simd_mov_mem_base(false, width, xmm, 0, off as i32));
    }
    pub(crate) fn emit_zero_extend(&mut self, dst: u8, src_ty: &Type) {
        let (mask, is_32bit) = match src_ty {
            Type::Bool | Type::UChar => (0xFFu32, false),
            Type::UShort => (0xFFFFu32, false),
            Type::UInt => (0, true), // 用 32 位 mov
            _ => return,
        };
        if is_32bit {
            // mov dst32, dst32: 89 /r (32 位操作数自动零扩展高 32 位, 自反 ModRM)
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                dst,
                dst,
            ));
        } else {
            // and dst64, imm32: REX.W 81 /4 id
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, dst, mask as i64));
        }
    }
    pub(crate) fn gen_float_binop(&mut self, op: BinOp, l: &Expr, r: &Expr) {
        // Determine the target float type per C usual arithmetic
        // conversions: the wider float type wins.  For mixed int/float
        // expressions like `a - step`, the float operand's type is used.
        let float_ty = Self::widest_float_type(&l.ty(), &r.ty());
        // binary128：x87 与 SSE 两条通路都装不下 113 位尾数，整条二元运算
        // 委托 libgcc TFmode 软浮点（算术与比较都在那里分流）。
        if matches!(float_ty, Type::Float128) {
            if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne)
            {
                self.gen_float128_cmp(op, l, r);
            } else {
                self.gen_float128_binop(op, l, r);
            }
            return;
        }
        let is_float = matches!(float_ty, Type::Float);
        let is_long_double = matches!(float_ty, Type::LongDouble);
        // x87 通路唯一入口：`long double` 恒走 st(0)，`-mno-sse` 目标下
        // float/double 也走（判据集中在 `float_in_st0`，不在这里叠加条件）。
        if self.float_in_st0(&float_ty) {
            // 比较运算走特殊路径
            if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne)
            {
                self.gen_float_cmp_x87(op, &float_ty, l, r);
                return;
            }
            // 取模: 软件实现, 需要 SSE 指令, 在 x87 通路下通过调用 fmod/fmodf 实现
            if matches!(op, BinOp::Mod) {
                // 回退到通用调用路径, 通过外部函数实现
                // 将左操作数存入临时槽, 计算右操作数, 调用 __dcc_x87_fmod
                self.gen_expr(l, Self::EVAL_BASE); // st(0) = l
                self.emit_operand_to_st0(&l.ty(), 0);
                // 保存 st(0) 到栈临时区 (固定 16 字节: ld 要装 tbyte 且保持对齐)
                self.emit_insn(&Insn::sub_rsp_imm(16)); // sub rsp, 16
                if is_long_double {
                    self.emit_insn(&Insn::x87_mem(X87Op::FstpMem { width: 10 }, 4, 0));
                // fstp tbyte [rsp]
                } else {
                    self.emit_insn(&Insn::x87_mem(X87Op::FstpMem { width: 8 }, 4, 0));
                    // fstp qword [rsp]
                }
                self.expr_depth += 1;
                self.gen_expr(r, Self::EVAL_BASE); // st(0) = r
                self.emit_operand_to_st0(&r.ty(), 0);
                self.expr_depth -= 1;
                // 现在 st(0) = r, [rsp] = l
                // 交换: 需要 st(0) = l, st(1) = r 才能做 fdiv
                // 先加载 l 到 st(0)
                if is_long_double {
                    self.emit_insn(&Insn::x87_mem(X87Op::FldMem { width: 10 }, 4, 0));
                // fld tbyte [rsp]
                } else {
                    self.emit_insn(&Insn::x87_mem(X87Op::FldMem { width: 8 }, 4, 0));
                    // fld qword [rsp]
                }
                // 现在 st(0) = l, st(1) = r
                // 做 l/r
                self.emit_insn(&Insn::x87_fixed(0xDE, 0xF9)); // fdivrp: st(1) = st(0)/st(1) = l/r, pop
                                                              // 现在 st(0) = l/r
                                                              // trunc to int64
                self.emit_insn(&Insn::raw_bytes(&[0xDF, 0x7C, 0x24, 0x00])); // fistp qword [rsp] (truncate to int64)
                                                                             // 重新加载 r
                self.emit_insn(&Insn::x87_mem(X87Op::FldMem { width: 8 }, 4, 0)); // fld qword [rsp] -- 但已被 fistp 覆盖
                                                                                  // 简化处理: 直接用 x87 做减法模拟 fmod
                                                                                  // 实际上内核很少用浮点取模, 这里先简单处理
                                                                                  // （C 的 `%` 本身不允许浮点操作数）
                self.emit_insn(&Insn::add_rsp_imm(16)); // add rsp, 16
                self.emit_x87_fldz(); // 结果置 0 (简化处理)
                return;
            }
            // 一般二元运算: 加载左到 st(0), 保存, 加载右到 st(0), 加载左到 st(0)
            // 最终: st(0) = 左, st(1) = 右
            self.gen_expr(l, Self::EVAL_BASE); // st(0) = l
                                               // 整数 / 宽浮点操作数经 Layer0 唯一入口搬到 st(0)
            self.emit_operand_to_st0(&l.ty(), 0);
            // 保存 l 到刚分配的 16 字节槽 (long double 用 tbyte, 否则 qword)
            self.emit_insn(&Insn::sub_rsp_imm(16)); // sub rsp, 16
            if is_long_double {
                self.emit_insn(&Insn::x87_mem(X87Op::FstpMem { width: 10 }, 4, 0));
            // fstp tbyte [rsp]
            } else {
                self.emit_insn(&Insn::x87_mem(X87Op::FstpMem { width: 8 }, 4, 0));
                // fstp qword [rsp]
            }
            self.expr_depth += 1;
            self.gen_expr(r, Self::EVAL_BASE); // st(0) = r
            self.emit_operand_to_st0(&r.ty(), 0);
            self.expr_depth -= 1;
            // 重新加载 l
            if is_long_double {
                self.emit_insn(&Insn::x87_mem(X87Op::FldMem { width: 10 }, 4, 0));
            // fld tbyte [rsp]
            } else {
                self.emit_insn(&Insn::x87_mem(X87Op::FldMem { width: 8 }, 4, 0));
                // fld qword [rsp]
            }
            self.emit_insn(&Insn::add_rsp_imm(16)); // add rsp, 16
                                                    // 执行运算: st(0) = 左, st(1) = 右
                                                    // x87 的 fxxxp 是 st(1) op st(0), 然后 pop
                                                    // 当前: st(0) = l, st(1) = r
                                                    // 对于加法/乘法: 可交换, 直接做
                                                    // 对于减法/除法: 需要用反向版本 fsubrp/fdivrp
            match op {
                BinOp::Add => {
                    self.emit_insn(&Insn::x87_fixed(0xDE, 0xC1));
                }, // faddp: st(1) = st(1) + st(0), pop
                BinOp::Mul => {
                    self.emit_insn(&Insn::x87_fixed(0xDE, 0xC9));
                }, // fmulp: st(1) = st(1) * st(0), pop
                BinOp::Sub => {
                    self.emit_insn(&Insn::x87_fixed(0xDE, 0xE1));
                }, // fsubrp: st(1) = st(0) - st(1) = l - r, pop
                BinOp::Div => {
                    self.emit_insn(&Insn::x87_fixed(0xDE, 0xF1));
                }, // fdivrp: st(1) = st(0) / st(1) = l / r, pop
                _ => {},
            }
            // 结果在 st(0) (x87 约定)
            return;
        }
        // 取模: 软件实现 fmod = l - trunc(l/r) * r
        // x86 无原生 float 模指令, dcc 无内置链接器 (非 -c 模式), 不能直接调
        // fmodf/fmod, 用 cvttsX2si 截断 + cvtsi2sX 回转 + sub/mul 实现.
        // 边界 (NaN/Inf/0) 由 cvttsX2si 返回 0x80000000, 测试用例覆盖不到.
        if matches!(op, BinOp::Mod) {
            // 复用上方 l→[rsp], 算 r, r→xmm1, l→xmm0 的代码段
            // 直接走通用路径, 这样节省重复 emit
            let save_bytes = (self.expr_depth as i32 + 1) * 8;
            self.gen_expr(l, Self::EVAL_BASE);
            self.emit_scalar_to_xmm0_if_needed(l, &float_ty);
            self.emit_insn(&Insn::sub_rsp_imm(save_bytes as i64));
            if is_float {
                self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SS, 0, 0)); // movss [rsp], xmm0
            } else {
                self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SD, 0, 0)); // movsd [rsp], xmm0
            }
            self.expr_depth += 1;
            self.gen_expr(r, Self::EVAL_BASE);
            self.expr_depth -= 1;
            self.emit_scalar_to_xmm0_if_needed(r, &float_ty);
            self.emit_insn(&Insn::movapd_xmm(1, 0)); // movapd xmm1, xmm0 (r→xmm1)
            if is_float {
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SS, 0, 0));
            // movss xmm0, [rsp]
            } else {
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SD, 0, 0));
                // movsd xmm0, [rsp]
            }
            // 现在 xmm0=l, xmm1=r, [rsp]=l, save_bytes 字节尚未归还
            // r = l / r  (divss/divsd)
            if is_float {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, SimdWidth::SS, 0, 1));
            // divss xmm0, xmm1
            } else {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, SimdWidth::SD, 0, 1));
                // divsd xmm0, xmm1
            }
            // trunc 截断到 int64
            if is_float {
                self.emit_insn(
                    &Insn::cvt2sd_reg(false, SimdWidth::SS, 0, 0)
                        .with_gas("cvttss2si %xmm0, %rax".into()),
                );
            } else {
                self.emit_insn(
                    &Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0)
                        .with_gas("cvttsd2si %xmm0, %rax".into()),
                );
            }
            // int → float
            if is_float {
                self.emit_insn(
                    &Insn::cvt2sd_reg(true, SimdWidth::SS, 0, 0)
                        .with_gas("cvtsi2ss %rax, %xmm0".into()),
                );
            } else {
                self.emit_insn(
                    &Insn::cvt2sd_reg(true, SimdWidth::SD, 0, 0)
                        .with_gas("cvtsi2sd %rax, %xmm0".into()),
                );
            }
            // n * r
            if is_float {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, SimdWidth::SS, 0, 1));
            // mulss xmm0, xmm1
            } else {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, SimdWidth::SD, 0, 1));
                // mulsd xmm0, xmm1
            }
            // n*r 暂存 xmm1, l 回到 xmm0
            self.emit_insn(&Insn::movapd_xmm(1, 0)); // movapd xmm1, xmm0
            if is_float {
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SS, 0, 0));
            // movss xmm0, [rsp]
            } else {
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SD, 0, 0));
                // movsd xmm0, [rsp]
            }
            // xmm0 = l - n*r
            if is_float {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, SimdWidth::SS, 0, 1));
            // subss xmm0, xmm1
            } else {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, SimdWidth::SD, 0, 1));
                // subsd xmm0, xmm1
            }
            self.emit_insn(&Insn::add_rsp_imm_gas(
                save_bytes as i64,
                &format!("add ${save_bytes}, %rsp"),
            ));
            return;
        }
        // 保存左操作数到 rsp 下方 (红区)
        // 用 sub rsp, 8 分配空间, 避免 movq [rsp-8] 编码问题
        // 嵌套时每个深度用不同的偏移: [rsp - 8*(depth+1)]
        let save_bytes = (self.expr_depth as i32 + 1) * 8;
        // 计算左操作数到 xmm0
        self.gen_expr(l, Self::EVAL_BASE);
        // If LHS is integer, the result sits in eax; convert to
        // xmm0 before saving (e.g. `1.0 - x` where x is int).
        self.emit_scalar_to_xmm0_if_needed(l, &float_ty);
        // 保存 xmm0: sub rsp, save_bytes; movsd [rsp], xmm0
        self.emit_insn(&Insn::sub_rsp_imm_gas(
            save_bytes as i64,
            &format!("sub ${save_bytes}, %rsp"),
        ));
        if is_float {
            self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SS, 0, 0)); // movss %xmm0, (%rsp)
        } else {
            self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SD, 0, 0)); // movsd %xmm0, (%rsp)
        }
        // 计算右操作数到 xmm0
        self.expr_depth += 1;
        self.gen_expr(r, Self::EVAL_BASE);
        self.expr_depth -= 1;
        // 整数右操作数 (如 x * 2): 转换到 xmm0, 否则 xmm1 会残留左操作数
        self.emit_scalar_to_xmm0_if_needed(r, &float_ty);
        // xmm1 = 右操作数, 恢复左操作数到 xmm0
        self.emit_insn(&Insn::movapd_xmm(1, 0));
        if is_float {
            self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SS, 0, 0)); // movss (%rsp), %xmm0
        } else {
            self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SD, 0, 0)); // movsd (%rsp), %xmm0
        }
        // 恢复 rsp
        self.emit_insn(&Insn::add_rsp_imm_gas(
            save_bytes as i64,
            &format!("add ${save_bytes}, %rsp"),
        ));
        // 现在 xmm0=左, xmm1=右 → xmm0 op xmm1 = 左 op 右
        // 执行运算
        // xmm0 op xmm1 -> xmm0. 收敛到 simd_arith_reg.
        let (arith_op, width, mnem): (
            crate::codegen::x86_64::opcode::SimdArithOp,
            crate::codegen::x86_64::opcode::SimdWidth,
            &'static str,
        ) = match (op, is_float) {
            (BinOp::Add, true) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Add,
                crate::codegen::x86_64::opcode::SimdWidth::SS,
                "addss",
            ),
            (BinOp::Add, false) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Add,
                crate::codegen::x86_64::opcode::SimdWidth::SD,
                "addsd",
            ),
            (BinOp::Sub, true) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Sub,
                crate::codegen::x86_64::opcode::SimdWidth::SS,
                "subss",
            ),
            (BinOp::Sub, false) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Sub,
                crate::codegen::x86_64::opcode::SimdWidth::SD,
                "subsd",
            ),
            (BinOp::Mul, true) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Mul,
                crate::codegen::x86_64::opcode::SimdWidth::SS,
                "mulss",
            ),
            (BinOp::Mul, false) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Mul,
                crate::codegen::x86_64::opcode::SimdWidth::SD,
                "mulsd",
            ),
            (BinOp::Div, true) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Div,
                crate::codegen::x86_64::opcode::SimdWidth::SS,
                "divss",
            ),
            (BinOp::Div, false) => (
                crate::codegen::x86_64::opcode::SimdArithOp::Div,
                crate::codegen::x86_64::opcode::SimdWidth::SD,
                "divsd",
            ),
            // 比较运算
            (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne, _) => {
                self.gen_float_cmp(op, &float_ty);
                return;
            },
            _ => return, // 不支持的运算
        };
        self.emit_insn(
            &Insn::simd_arith_reg(arith_op, width, 0, 1).with_gas(format!("{mnem} %xmm1, %xmm0")),
        );
    }
    fn gen_float_cmp(&mut self, op: BinOp, ty: &Type) {
        let is_float = matches!(ty, Type::Float);
        // xmm0 = 左操作数, xmm1 = 右操作数
        // 收敛到 simd_arith_reg{Ucomi/Comi}.
        let width = if is_float {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        // 有序比较 (`<`/`<=`/`>`/`>=`) 用**信令**比较 comiss/comisd：C 标准把
        // 这四个运算符定义为信令比较，任一操作数为 NaN（含 quiet NaN）时要置
        // FE_INVALID。ucomis* 只对 sNaN 置位，实测 `nan > 1.0` 之后
        // fetestexcept(FE_INVALID) 为 0，gcc 为 1（inf-compare-1..4、pr91323、
        // pr92690、pr93133、pr52451 都按 gcc 口径断言）。
        // `==`/`!=` 是安静比较，gcc 用 ucomis*，成本不变。两者的 CF/ZF/PF 结果
        // 完全相同，下面的 PF 修正逻辑不需要区分。
        let ordered = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
        let (cmp_op, cmp_mnem) = if ordered {
            (crate::codegen::x86_64::opcode::SimdArithOp::Comi, "comiss")
        } else {
            (crate::codegen::x86_64::opcode::SimdArithOp::Ucomi, "ucomiss")
        };
        let ucomi_mnem = if is_float {
            cmp_mnem
        } else if ordered {
            "comisd"
        } else {
            "ucomisd"
        };
        self.emit_insn(
            &Insn::simd_arith_reg(cmp_op, width, 0, 1)
                .with_gas(format!("{ucomi_mnem} %xmm1, %xmm0")),
        );
        // 条件码 → `rax` = 0/1；**无序这一维不能在这里写第二份**，所以直接调与 x87
        // 通路共用的 [`Codegen::emit_x87_setcc_flags`](crate::codegen::x86_64::special::x87_floating_point::Codegen::emit_x87_setcc_flags)。
        // 这里原本是一段自成一体的 `setcc` + `movzbq`，注释声称「与 jb/jbe/ja/jae/je/jne
        // 一一对应」—— 那句话恰好漏掉了 NaN：`ucomisd` 在无序时把 CF/ZF/PF **全置 1**，
        // 于是裸 `sete` 把 `NaN == 0.0` 答成 1、裸 `setne` 把 `NaN != 0.0` 答成 0、裸
        // `setb` 把 `NaN < 0.0` 答成 1（实测）。[conv.bool]/1 要的 `(bool)NaN == 1` 也就
        // 永远取不到 —— 本站的浮点真值判定正是要靠这条 `Ne`。
        self.emit_x87_setcc_flags(op);
        // 上游在这里内联了一整套 setcc + PF 并入 + 动态挑暂存号的实现，其 PF 语义
        // （NaN 时 <,<=,>,>=,== 全假、!= 真）与本站 `emit_x87_setcc_flags` 相同。
        // 那座真源用 `%ah`（rax 自己的高字节）当 PF 暂存，结果本就占着 rax，
        // 从根上避开了上游踩过的「rbx 被 regalloc 钉成变量家」问题；此处只留单点调用，
        // 不再并存第二份标志翻译。
    }
    pub(crate) fn gen_float_imm_load(&mut self, c: FloatConst, ty: &Type) {
        // binary128: 16 字节整块落 .rodata。
        // 必须**先于** x87 判定：x87 只有 80-bit 扩展精度，装不下 113 位尾数，
        // binary128 在 x87 通道里根本没有表示。
        //
        // 也不能走下面的 double 通路 —— `as_f64()` 会把 113 位尾数舍入成 53 位
        // (丢精度), 且 `movsd` 只搬 8 字节并清零高半 ⇒ 值被截断。
        if matches!(ty, Type::Float128) {
            self.gen_float128_imm_load(c);
            return;
        }
        // x87 通路（long double 恒真 / -mno-sse）：真 80-bit 常量落 .rodata,
        // 用 `fld tbyte [rip+disp32]` 直接交付在 st(0)。
        if self.float_in_st0(ty) {
            self.emit_x87_float_imm(c, ty);
            return;
        }
        let is_float = matches!(ty, Type::Float);
        let bytes = if is_float {
            // float: 4 字节
            (c.as_f64() as f32).to_le_bytes().to_vec()
        } else {
            // double: 8 字节
            c.as_f64().to_le_bytes().to_vec()
        };
        let key = format!(
            "f_{}",
            bytes
                .iter()
                .map(|b| format!("{:02x}", b))
                .collect::<String>()
        );
        let key_bytes = key.into_bytes();
        if !self.string_pool.contains_key(&key_bytes) {
            let o = self.rodata.len() as u64;
            self.rodata.extend_from_slice(&bytes);
            self.string_pool.insert(key_bytes.clone(), o);
        }
        let off = self.string_pool[&key_bytes];
        let at = self.pos();
        // movsd xmm0, [RIP + disp32]  (F2 0F 10 05 disp32)
        // movss xmm0, [RIP + disp32]  (F3 0F 10 05 disp32)
        let prefix = if is_float { 0xF3 } else { 0xF2 };
        let mnem = if is_float { "movss" } else { "movsd" };
        self.emit_insn(&Insn::raw_with_gas(
            &[prefix, 0x0F, 0x10, 0x05, 0, 0, 0, 0],
            &format!("{mnem} 0(%rip), %xmm0"),
        ));
        self.float_refs.push((at, off));
    }

    /// binary128 字面量 → xmm0（**16 字节整块**）。
    ///
    /// 用单条 `movupd xmm0, [rip+disp32]`（`66 0F 10 05 disp32`）一次搬完：
    /// - 它是 **8 字节**指令且 **disp32 在字节 4** —— 与 `float_refs` 通道
    ///   硬编码的形状一致（ET_EXEC 的 `resolve()` 与 ET_REL 的 `compile_rel()`
    ///   都按「8 字节指令、disp32 @ byte 4」修补），无需新增重定位通道。
    /// - 只改写 xmm0，不碰 xmm1 —— `increment.rs` 的 SSE 路径把「旧值」
    ///   放在 xmm1 里跨过这次载入。
    /// - `movupd` 是**非对齐**版本（`movapd` 才要求 16 字节对齐），.rodata
    ///   里的常量不必对齐。
    ///
    /// 不能用 `movups`（`0F 10 05 disp32`，7 字节、disp32 在字节 3），也不
    /// 能用 `movsd`（只搬 8 字节并清零高半，113 位尾数会被截断）。
    fn gen_float128_imm_load(&mut self, c: FloatConst) {
        // 位数组是**小端内存镜像**（见 `crate::float128`），与 x86-64 上
        // `__float128` 的对象表示一致，可直接落 .rodata。
        let bytes: Vec<u8> = match c {
            FloatConst::Float128(bits) => bits.to_vec(),
            // 非 binary128 的来源：拓宽后落。long double 必须经 `from_f80`
            // （真 80-bit → binary128 精确拓宽，保留 64 位尾数），不能先 `as_f64`
            // 降级再 `from_f64` 拓宽 —— 那条路把 80-bit 的 53..63 位尾数抹平。
            FloatConst::LongDouble(ref b) => crate::float128::from_f80(b).to_vec(),
            other => crate::float128::from_f64(other.as_f64()).to_vec(),
        };
        // 内容键沿用 `"f_" + hex(bytes)` 形态：16 字节 → 32 个十六进制字符，
        // `rodata_entry_bytes` 的十六进制反推对任意偶数长度都成立，无需改动。
        let key = format!(
            "f_{}",
            bytes
                .iter()
                .map(|b| format!("{:02x}", b))
                .collect::<String>()
        );
        let key_bytes = key.into_bytes();
        if !self.string_pool.contains_key(&key_bytes) {
            let o = self.rodata.len() as u64;
            self.rodata.extend_from_slice(&bytes);
            self.string_pool.insert(key_bytes.clone(), o);
        }
        let off = self.string_pool[&key_bytes];
        // movupd xmm0, [RIP + disp32]  (66 0F 10 05 disp32)
        //
        // 起始 pc 在发射后取：发射入口可能在本条之前插入存出（区内家），
        // 发射前拿的 `pos()` 会被推前，补丁落到上一条中间。
        if let Some(at) = self.emit_insn_head(&Insn::raw_with_gas(
            &[0x66, 0x0F, 0x10, 0x05, 0, 0, 0, 0],
            "movupd 0(%rip), %xmm0",
        )) {
            self.float_refs.push((at, off));
        }
    }
    pub(crate) fn gen_float_load(&mut self, name: &str, ty: &Type) {
        // _Imaginary: 按内型取通道，与 gen_float_store 保持一致
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        // x87 通路：`fld tbyte [r13+off]` 直接交付 st(0)，不再拆低 8 字节进 xmm0。
        if self.float_in_st0(effective_ty) {
            let off = self.var_offset(name);
            self.emit_x87_fld_mem(off, effective_ty);
            return;
        }
        self.load_float_to_xmm(name, ty, 0);
    }
    pub(crate) fn gen_float_store(&mut self, name: &str, ty: &Type) {
        let off = self.var_offset(name);
        // _Imaginary: 按内型存储
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        // x87 通路: `fstp tbyte [r13+off]` 把 st(0) 的真 80-bit 对象表示原样落槽，
        // 不再写“低 8 字节 f64 位型 + 高 8 字节清零”。
        if self.float_in_st0(effective_ty) {
            self.emit_x87_fstp_mem_typed(off, effective_ty);
            return;
        }
        // binary128: 写完整 16 字节, 不能只写低 8 字节。
        if matches!(effective_ty, Type::Float128) {
            self.store_xmm128_stack(0, off);
            return;
        }
        let is_float = matches!(effective_ty, Type::Float);
        if is_float {
            // float: movss [r13+off], xmm0 → F3 49 0F 11 45 off
            // 走统一 helper, 一次发射完整指令.
            self.emit_xmm_r13_disp(0xF3, 0x11, 0, off);
        } else {
            // double: movsd [r13+off], xmm0 → F2 49 0F 11 45 off
            self.emit_xmm_r13_disp(0xF2, 0x11, 0, off);
        }
    }
    pub(crate) fn gen_float_store_at(&mut self, off: i64, ty: &Type) {
        if matches!(ty, Type::Float128) {
            self.store_xmm128_stack(0, off);
            return;
        }
        let is_float = matches!(ty, Type::Float);
        let is_ld = matches!(ty, Type::LongDouble);
        if is_ld {
            // LD 通道: 值在 st(0)，用 fstp tbyte 写全 10 字节（含 6 字节
            // 槽填充由布局保证），不再 movq 低 8 字节 + 清高 8 字节——
            // 那会丢失 80-bit 高位（指数/显式整数位），读回是 NaN/垃圾。
            self.emit_x87_fstp_at(13, off as i32, ty);
        } else if is_float {
            self.store_xmm32_stack(0, off);
        } else {
            self.store_xmm64_stack(0, off);
        }
    }
    /// [`Self::gen_float_store_at`] 的反向动作: 从帧槽 `off` 把值装回值通道
    /// (SSE 内型 → xmm0, `long double` → x87 st(0), `_Float128` → 整 16 字节).
    pub(crate) fn gen_float_load_at(&mut self, off: i64, ty: &Type) {
        if matches!(ty, Type::Float128) {
            self.load_xmm128_stack(0, off);
            return;
        }
        if matches!(ty, Type::LongDouble) {
            self.emit_x87_fld_at(13, off as i32, ty);
            return;
        }
        let is_float = matches!(ty, Type::Float);
        self.load_stack_xmm(0, off, if is_float { 4 } else { 8 }, is_float);
    }
    pub(crate) fn load_bits_from_slot(&mut self, ty: &Type, src_off: i64, dst: u8) {
        match ty {
            Type::Vector(_, _) => {
                let toff = self.vector_temp_base(0, ty.size());
                if toff != src_off {
                    self.copy_r13_bytes(src_off, toff, ty.size());
                }
            },
            Type::Complex(inner) if matches!(&inner.base, Type::Float | Type::Double) => {
                let pfx = if matches!(&inner.base, Type::Float) { 0xF3 } else { 0xF2 };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                self.emit_xmm_r13_disp(pfx, 0x10, 0, src_off);
                self.emit_xmm_r13_disp(pfx, 0x11, 0, result_off);
                self.emit_xmm_r13_disp(pfx, 0x10, 1, src_off + inner_sz);
                self.emit_xmm_r13_disp(pfx, 0x11, 1, result_off + inner_sz);
                self.emit_xmm_r13_disp(pfx, 0x10, 0, result_off);
            },
            Type::Complex(_) | Type::Int128 | Type::UInt128 => {
                self.load_stack(dst, src_off);
                if ty.size() > 8 {
                    self.load_stack(2, src_off + 8);
                }
            },
            Type::Float => self.load_stack_xmm(0, src_off, 4, true),
            Type::Double | Type::LongDouble => self.load_stack_xmm(0, src_off, 8, false),
            _ => self.load_stack_sized(dst, src_off, ty.size().min(8)),
        }
    }
    pub(crate) fn load_float_to_xmm(&mut self, name: &str, ty: &Type, xmm: u8) {
        let off = self.var_offset(name);
        // _Imaginary: 按内型加载
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            inner.base.clone()
        } else {
            ty.clone()
        };
        let is_float = matches!(effective_ty, Type::Float);
        // binary128: 整个 16 字节都是有效载荷, movss/movsd 只读 4/8 字节会**静默
        // 丢掉高半** (高 8 字节的指数/尾数高位)。必须 movups 整槽读回。
        if matches!(effective_ty, Type::Float128) {
            self.load_xmm128_stack(xmm, off);
            return;
        }
        // `movss/movsd xmm, off(%r13)`：xmm 在 ModRM.reg ⇒ 扩它的是 REX.R，基址 %r13 要
        // REX.B，两个位必须在**同一枚**前缀里。以前这里先 `if xmm>=8 {emit 0x44}` 再
        // 固定发 `0x41`：x86 只认最后一条 REX，于是 0x44 被后面的 0x41 直接覆盖掉，
        // xmm 落在 8..15 时读的是 `xmm(xmm&7)`。单源入口 `emit_xmm_r13_disp` 按位算；
        // xmm<8 时两边字节逐字相同（前缀仍是 0x41）。
        let pfx = if is_float { 0xF3u8 } else { 0xF2u8 };
        self.emit_xmm_r13_disp(pfx, 0x10, xmm, off);
    }
    pub(crate) fn load_mem_xmm(&mut self, xmm: u8, elem_size: usize, is_float: bool) {
        // 从 [rax] 加载 (rax 已由 caller 写入 global vector element 地址).
        // is_float || elem_size==8: SS/F3 (movss 标量单精度) ; 否则 SD/F2?
        // 实际上原代码三分支: is_float→F3, !is_float && elem_size==8→F2, else→F3.
        // 与 simd_mov_mem_base(false, SS/SD, xmm, base=rax(0), disp=0) 一致.
        let width = if !is_float && elem_size == 8 {
            SimdWidth::SD
        } else {
            SimdWidth::SS
        };
        self.emit_insn(&Insn::simd_mov_mem_base(false, width, xmm, 0, 0));
    }
    pub(crate) fn materialize_bits_to_slot(&mut self, e: &Expr, dst_off: i64) {
        let src_ty = e.ty();
        if matches!(src_ty, Type::Vector(_, _)) {
            self.gen_vector_to_temp(e, self.vector_op_slot);
            let src_off = self.vector_temp_base(self.vector_op_slot, src_ty.size());
            self.copy_r13_bytes(src_off, dst_off, src_ty.size());
            return;
        }
        if self.gen_lvalue_addr(e, Self::EVAL_BASE) {
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            ));
            self.emit_lea_r13(7, dst_off);
            self.mov_imm(1, src_ty.size() as i128);
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
            return;
        }
        self.gen_expr(e, Self::EVAL_BASE);
        match src_ty {
            Type::Complex(ref inner) if matches!(&inner.base, Type::Float | Type::Double) => {
                // After gen_expr for complex returned via memory, rax (0) has the address
                // Just copy all bytes from *rax to the destination slot, preserves bit pattern
                let sz = src_ty.size();
                // rsi = source address (rax), rdi = destination address (r13 + dst_off)
                // rcx = size in bytes
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rsi, rax
                self.emit_lea_r13(7, dst_off); // lea rdi, [r13 + dst_off]
                self.mov_imm(1, sz as i128); // mov rcx, sz
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                // rep movsb
            },
            Type::Float => self.store_xmm32_stack(0, dst_off),
            Type::Double | Type::LongDouble => self.store_xmm64_stack(0, dst_off),
            Type::Complex(_) | Type::Int128 | Type::UInt128 => {
                self.store_stack(0, dst_off);
                if src_ty.size() > 8 {
                    self.store_stack(2, dst_off + 8);
                }
            },
            _ => self.emit_store(0, dst_off, src_ty.size().min(8)),
        }
    }
    pub(crate) fn mov_xmm(&mut self, dst: u8, src: u8) {
        if dst == src {
            return;
        }
        self.emit_insn(&Insn::movaps_xmm(dst, src));
    }
    pub(crate) fn mov_xmm_to_xmm(&mut self, dst: u8, src: u8) {
        if dst == src {
            return;
        }
        // movaps xmm_dst, xmm_src (0F 28 mod=11).
        // 收敛到 movaps_xmm.
        self.emit_insn(&Insn::movaps_xmm(dst, src));
    }
    pub(crate) fn try_gen_fp_contract(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8) -> bool {
        if !matches!(op, BinOp::Add | BinOp::Sub) {
            return false;
        }
        let ty = l.ty();
        if !matches!(ty, Type::Float | Type::Double | Type::LongDouble) || r.ty() != ty {
            return false;
        }
        let (mul_l, mul_r, addend, add_neg) = match op {
            BinOp::Add => match (l, r) {
                (
                    Expr::Binop {
                        op: BinOp::Mul,
                        l: a,
                        r: b,
                        ..
                    },
                    c,
                ) => (a.as_ref(), b.as_ref(), c, false),
                (
                    c,
                    Expr::Binop {
                        op: BinOp::Mul,
                        l: a,
                        r: b,
                        ..
                    },
                ) => (a.as_ref(), b.as_ref(), c, false),
                _ => return false,
            },
            BinOp::Sub => match l {
                Expr::Binop {
                    op: BinOp::Mul,
                    l: a,
                    r: b,
                    ..
                } => (a.as_ref(), b.as_ref(), r, true),
                _ => return false,
            },
            _ => return false,
        };
        let mut args = vec![mul_l.clone(), mul_r.clone(), addend.clone()];
        if add_neg {
            args[2] = Expr::Unary {
                op: UnOp::Neg,
                e: Box::new(args[2].clone()),
                span: Self::expr_span(addend).clone(),
                ty: addend.ty(),
            };
        }
        let builtin = match ty {
            Type::Float => "__builtin_fmaf",
            Type::LongDouble => "__builtin_fmal",
            _ => "__builtin_fma",
        };
        self.gen_builtin(builtin, &args, dst)
    }
    /// 二元运算是否该走**浮点**通路（而不是整数通路）。
    ///
    /// 单一判据：`float`/`double`/`long double`/`__float128` 任一操作数出现即真。
    /// 与 `float_in_st0` 分工：那个决定**值通道**（st(0) 还是 xmm0），这个决定
    /// **是否进入浮点通路**。binary128 虽然走 xmm0，但通路判定必须包含它，
    /// 否则 `a + b` 会被当成整数加法（实测：`(__float128)2 + (__float128)3.5`
    /// 按整数算出 5 而不是 5.5）。
    pub(crate) fn is_scalar_float_binop_ty(ty: &Type) -> bool {
        matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
    }

    fn widest_float_type(a: &Type, b: &Type) -> Type {
        let rank = |t: &Type| -> u8 {
            match t {
                Type::Float => 1,
                Type::Double => 2,
                Type::LongDouble => 3,
                // binary128 比 x87 80-bit 扩展更宽 (尾数 113 vs 64, 指数 15 vs
                // 15 位但偏置不同), 故秩最高: `ld + f128` 的结果是 f128。
                Type::Float128 => 4,
                _ => 0,
            }
        };
        if rank(a) >= rank(b) && rank(a) > 0 {
            a.clone()
        } else {
            b.clone()
        }
    }
}
