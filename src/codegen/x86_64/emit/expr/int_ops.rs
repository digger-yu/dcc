//! emit/expr/int_ops.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{SimdArithOp, SimdWidth};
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
    pub(crate) fn emit_float_to_int_saturate(&mut self, dst: u8, float_ty: &Type, is_64bit: bool) {
        // 截断转换 (cvtt*2si) 已把结果写进 `dst`；范围外与 NaN 都得到整数 indefinite
        // (INT_MIN)。这里把「正溢出」夹到 INT_MAX —— 负溢出本就该是 INT_MIN，无需改。
        //
        // 判据（不依赖任何额外 GPR 暂存，因此 `dst` 是任意号都成立，含高 8 号）：
        //   * 源值 (xmm0) >= 0 而截断结果 (dst) < 0，只可能是正溢出 ⇒ dst = INT_MAX；
        //   * 源值 < 0 而结果 == INT_MIN ⇒ 负溢出，INT_MIN 正是期望值；
        //   * NaN：ucomisd 无序比较置 CF=1，落到下一条 Jb 出口 ⇒ 保留 INT_MIN
        //     （与旧实现 setc→负支→保留 indefinite 的结果一致）；
        //   * 其余情形结果在范围内，原样保留。
        //
        // 旧实现按 `dst == 1`（%rcx）分两支并把 r8/r9/r10 当空闲暂存：右操作数
        // 暂存号参数化以后 `dst` 可以是高 8 号（实测 method_overloads.cpp：dst=%r8 走进
        // else 支，r8 既是 dst 又被当暂存 ⇒ 2.5→int 得 0x80000004 而不是 10）。
        // xorps xmm1, xmm1；ucomis{s,d} xmm0, xmm1（ModRM 0xC1：reg=xmm0, r/m=xmm1）。
        // xmm1 是本后端浮点比较的约定 scratch（见 special/builtins.rs 同族站点）。
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 1, 1));
        // ucomiss/ucomisd xmm1, xmm0 via SimdArith typed (ModRM C1 matches handwritten).
        let ucomis_w = if matches!(float_ty, Type::Float) {
            SimdWidth::SS
        } else {
            SimdWidth::SD
        };
        let ucomis_gas = if matches!(float_ty, Type::Float) {
            "ucomiss %xmm1, %xmm0"
        } else {
            "ucomisd %xmm1, %xmm0"
        };
        let insn = Insn::simd_arith_reg(SimdArithOp::Ucomi, ucomis_w, 0, 1)
            .with_gas(ucomis_gas.to_string());
        self.emit_insn(&insn);

        let l_done = self.fresh_label();
        // CF=1（源 < 0，或 NaN 的无序比较）⇒ 结果要么是合法负数、要么是负溢出的
        // INT_MIN（NaN 同样保留 indefinite），都不需要动 dst。
        self.jmp_rel32(&l_done, JumpKind::Jb);

        // 源 >= 0。test dst, dst：SF=1（结果为负）即正溢出（正值截断不可能为负）。
        // test r/m, r 编码 85 /r：dst 同时在 reg 与 r/m 两字段，高 8 号时 REX.R 与
        // REX.B 必须各自独立置位（与 instructions.rs::mov 同一口径）。
        // test dst, dst via AluRm typed.
        let test_width = if is_64bit {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        let test_gas_reg = crate::codegen::x86_64::abi::regnames::att_name_of_num(
            dst,
            if is_64bit { 64 } else { 32 },
        )
        .unwrap_or_else(|| "%eax".to_string());
        let test_gas = format!("test {}, {}", test_gas_reg, test_gas_reg);
        self.emit_insn(&Insn::test_rm_reg(test_width, dst, dst).with_gas(test_gas));
        // 结果非负 ⇒ 在范围内，保留。
        self.jmp_rel32(&l_done, JumpKind::Jns);

        // 正溢出：dst = INT_MAX。32 位目标用 mov $imm32, r32（0xC7 /0），64 位目标
        // i64::MAX 超出 imm32，走 mov_imm 的 movabs 路径。
        //
        // 注意: 手写固定 C7 /0 id 形式 (不是 B8+r accumulator 形式), 快照
        // 依赖此字节数, 不能用 MovRm B32+Imm (走 B8+r) 替换.
        if is_64bit {
            self.mov_imm(dst, i64::MAX as i128);
        } else {
            let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(dst, 32)
                .unwrap_or_else(|| "%eax".to_string());
            let gas = format!("mov $2147483647, {}", dst_name);
            // 复用 mov_reg_imm32_b64 的 C7 /0 编码逻辑 —— 但手写是 B32
            // (无 REX.W), 仅在 dst>=8 时发 REX.B (0x41). 用专门的 C7 构造器.
            let rex: u8 = if dst >= 8 { 0x41 } else { 0 };
            let modrm = 0xC0 | (dst & 7);
            let imm = i32::MAX.to_le_bytes();
            let mut bytes = Vec::with_capacity(7);
            if rex != 0 {
                bytes.push(rex);
            }
            bytes.push(0xC7);
            bytes.push(modrm);
            bytes.extend_from_slice(&imm);
            self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        }
        self.label(&l_done);
    }
    pub(crate) fn emit_implicit_float_to_int(&mut self, dst: u8, float_ty: &Type, int_ty: &Type) {
        // binary128 → 整数: 值通道是 xmm0 的 16 字节, 没有 cvttss2si 这类硬件指令
        // 可用, 整条转换交给 libgcc 的 `__fixtf*` / `__fixunstf*`。`emit_from_float128`
        // 已按有符号/无符号、32/64/128 位正确路由 (含 rdx 处理), 这里统一委托,
        // 不必再区分 signed/unsigned 两条分支。`dst` 的 rax→dst 收尾由
        // `emit_from_float128` 内部完成。
        if matches!(float_ty, Type::Float128) {
            self.emit_from_float128(int_ty);
            return;
        }
        // `_Bool` 目标：C11 6.3.1.2p1 是 `(value != 0)`，不是「截断到 8 位」。
        // 0.5 属于必须为真的情形，任何「先转整数再归一化」的实现都会把它判假
        // （夹具 `boolwide.c` 第 7 项）。判据与发射在 `emit_xmm0_to_bool` 一处。
        if matches!(int_ty, Type::Bool) {
            if self.float_in_st0(float_ty) {
                self.emit_x87_to_xmm0();
            }
            self.emit_xmm0_to_bool(dst, float_ty);
            return;
        }
        // 无符号目标: 不能沿用「有符号截断转换 + INT_MAX 饱和」—— 见
        // `emit_float_to_unsigned` 的根因说明。值通道与有符号路径同一条
        // (long double 从 x87 st(0) 落 f64 到 xmm0), 因此先跳一次再分流。
        if matches!(
            int_ty,
            Type::Bool | Type::UChar | Type::UShort | Type::UInt | Type::ULong | Type::ULongLong
        ) {
            if matches!(float_ty, Type::LongDouble)
                && !matches!(int_ty, Type::ULong | Type::ULongLong)
            {
                // 无符号 64 位走 emit_x87_long_double_to_uint64，需保持 st(0) 不变；
                // 其余无符号型值可先落到 f64 (xmm0) 再走 xmm 通道。
                self.emit_x87_to_xmm0();
            }
            self.emit_float_to_unsigned(dst, float_ty, int_ty);
            return;
        }
        let wide = matches!(int_ty, Type::Long | Type::ULong | Type::LongLong | Type::ULongLong);
        match float_ty {
            Type::Float => {
                // cvttss2si dst, xmm0 (F3 REX 0F 2C /r)
                // cvt 的 REX 只在真的扩了字段时才发：`0x40 | 0 | 0` 是什么也不扩的裸前缀，
                // 多占一字节并被 objdump 标成 `rex cvttsd2si`（多余位的唯一读数）。
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttss2si %xmm0, {}", dst_name);
                // typed cvt2sd (gpr_64=wide) — encoder now omits bare REX
                // when no field is extended, matching handwritten byte layout.
                let insn = if wide {
                    Insn::cvt2sd_reg(false, crate::codegen::x86_64::opcode::SimdWidth::SS, dst, 0)
                } else {
                    Insn::cvt2sd_reg_b32(
                        false,
                        crate::codegen::x86_64::opcode::SimdWidth::SS,
                        dst,
                        0,
                    )
                }
                .with_gas(gas);
                self.emit_insn(&insn);
            },
            Type::Double => {
                // cvttsd2si dst, xmm0 (F2 REX 0F 2C /r)
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttsd2si %xmm0, {}", dst_name);
                let insn = if wide {
                    Insn::cvt2sd_reg(false, crate::codegen::x86_64::opcode::SimdWidth::SD, dst, 0)
                } else {
                    Insn::cvt2sd_reg_b32(
                        false,
                        crate::codegen::x86_64::opcode::SimdWidth::SD,
                        dst,
                        0,
                    )
                }
                .with_gas(gas);
                self.emit_insn(&insn);
            },
            Type::LongDouble => {
                // long double 的值通道是 **x87 st(0)** (80-bit 值模型, 见
                // `Codegen::float_in_st0`), 不在 xmm0 里。旧实现照搬 Double 的
                // `cvttsd2si %xmm0` —— 读的是一个从未写入的 xmm0, 于是所有
                // 「常见算术转换后隐式截断成整数」的表达式 (`int r = 2030 + 12.0L;`
                // `int q = ld;`) 静默得 0, 而显式 `(int)ld` 因为走
                // `gen_expr_cast` 的 st(0) 分流倒是正确。
                // 现在与显式转换共用同一个 Layer0 原语: 先把 st(0) 硬件舍入
                // 落成 f64 到 xmm0, 再走按 xmm0 取值的 cvttsd2si。
                // 例外：64 位有符号同样受 80→64 舍入影响 (2^63-2 会被舍入成
                // 2^63 再饱和成 2^63-1)，改走精确的 x87 整数转换。
                if wide {
                    self.emit_x87_long_double_to_int64(dst);
                    return;
                }
                self.emit_x87_to_xmm0();
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttsd2si %xmm0, {}", dst_name);
                let insn = if wide {
                    Insn::cvt2sd_reg(false, crate::codegen::x86_64::opcode::SimdWidth::SD, dst, 0)
                } else {
                    Insn::cvt2sd_reg_b32(
                        false,
                        crate::codegen::x86_64::opcode::SimdWidth::SD,
                        dst,
                        0,
                    )
                }
                .with_gas(gas);
                self.emit_insn(&insn);
            },
            _ => {},
        }
        // Saturate out-of-range results to INT_MAX/INT_MIN
        // instead of x86 "integer indefinite" value.
        self.emit_float_to_int_saturate(dst, float_ty, wide);
    }

    /// 浮点 → **无符号**整型的唯一实现 (显式转型 `cast.rs` 与初始化/赋值/实参/
    /// 返回值等隐式收敛转换都走这里)。
    ///
    /// 根因: 照带有符号目标那套 `cvttsd2si` (32 位目的地) + INT_MAX 饱和, 会把
    /// `[2^31, 2^32)` 区间当成溢出静默夹成 `2147483647` —— `unsigned u =
    /// 4000000000.0L;` 在 gcc 真值里是 `4000000000`, dcc 给 `2147483647`。
    /// 正解是**用比目标宽一档的有符号截断转换再按目标宽度截断**:
    ///   * ≤32 位目标 → 64 位 `cvttt*2si` (该区间能精确表示) → 截到低 32 位;
    ///   * 64 位目标 → 64 位 cvtt 后若为负 (原值 ≥ 2^63) 加 2^64 校正
    ///     ([`Codegen::emit_float_to_ulong`])。
    ///
    /// 调用前浮点值已在 xmm0。负源值转无符号在 C 里是 UB, 保持与旧显式路径
    /// 一致地钳到 0。
    pub(crate) fn emit_float_to_unsigned(&mut self, dst: u8, float_ty: &Type, int_ty: &Type) {
        let is_single = matches!(float_ty, Type::Float);
        // long double 交付在 x87 st(0)：经 f64 通道 (emit_float_to_ulong) 会因
        // 80→64 舍入丢失 >= 2^52 的精度 (例如 0xFFFFFFFFFFFFFFFF 四舍五入成 2^64)，
        // 故无符号 64 位走精确的 x87 整数转换 (st(0) 信道).
        if matches!(float_ty, Type::LongDouble) && matches!(int_ty, Type::ULong | Type::ULongLong) {
            self.emit_x87_long_double_to_uint64(dst);
            return;
        }
        if matches!(int_ty, Type::ULong | Type::ULongLong) {
            self.emit_float_to_ulong(dst, !is_single);
            return;
        }
        // cvttrunc 到 64 位有符号 (REX.W): [2^31, 2^32) 不会触发 indefinite
        let width = if is_single { SimdWidth::SS } else { SimdWidth::SD };
        self.emit_insn(&Insn::cvt2sd_reg(false, width, dst, 0));
        // 负值钳 0: 先把 scratch 清零 (xor 会破坏 flags), 再 test 设 SF,
        // 最后 cmovs 选 0。
        let zero_reg = if dst == 0 { 2 } else { 0 };
        // xor reg,reg via typed opcode (zero_reg is always <8 here).
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    zero_reg,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    zero_reg,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
            },
            &[],
        ));
        // test dst, dst via AluRm typed (B64 自反).
        self.emit_insn(&Insn::test_rm_reg(
            crate::codegen::shared::asm_operand::Width::B64,
            dst,
            dst,
        ));
        // cmovs dst, zero_reg via cmovcc_reg_reg_b64 typed.
        self.emit_insn(&Insn::cmovcc_reg_reg_b64(0x48, dst, zero_reg));
        self.emit_truncate_to_unsigned(dst, int_ty);
    }
    pub(crate) fn gen_compound_assign_single_eval(
        &mut self,
        target: &Expr,
        rhs: &Expr,
        binop_op: BinOp,
        dst: u8,
    ) {
        let lv_ty = target.ty();
        let lv_sz = lv_ty.size();
        // 1. 计算 lvalue 地址 → rax
        let got_addr = self.gen_lvalue_addr(target, Self::EVAL_BASE);
        if !got_addr {
            // 无法取地址, 退回普通路径 (直接走原有 Assign codegen)
            // 注意: 这里不克隆表达式, 而是让调用方走原始路径.
            // 由于我们已经匹配了 compound pattern, 但无法取地址,
            // 直接按普通赋值处理 (读取 target 值, 计算 binop, 存回).
            self.gen_expr(target, Self::EVAL_BASE); // 读取 target 当前值 → rax
            self.push(0); // 保存旧值
            self.gen_expr_decay(rhs, Self::EVAL_BASE); // RHS → rax
            self.pop(1); // rcx = 旧值 (pop to rcx, not rdx!)
                         // rax = rhs, rcx = old → binop(rax=old, rcx=rhs)
                         // 交换: rax=rcx(old), rcx=rax(rhs)
                         // typed xchg rax, rcx B64 (ModRM form = 48 87 C1).
            self.emit_insn(&Insn::xchg_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                1,
                false,
            ));
            let is_signed = Self::is_signed_int(&lv_ty);
            self.binop(binop_op, 0, 1, is_signed, &lv_ty, &rhs.ty());
            if dst != 0 {
                self.mov(dst, 0);
            }
            return;
        }
        // rax = lvalue 地址
        // 2. 保存地址到栈
        self.push(0); // push rax (address)
                      // 3. 读取旧值
        match lv_sz {
            1 => {
                // movzx eax, byte [rax] via MovExt typed.
                self.emit_insn(&Insn::mov_ext_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    0,
                    0,
                ));
            }, // movzx eax, byte [rax]
            2 => {
                // mov ax,[rax] via mov_rm_mem typed (B16, load=true).
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    0,
                    0,
                ));
                // movzx rax,ax via mov_ext typed (B16->B64, REX.W=1 → 4 bytes, matches handwritten [0x48,0x0F,0xB7,0xC0]).
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    0,
                ));
            }, // mov ax,[rax]; movzx rax,ax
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
                ));
            }, // mov eax, [rax]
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
                ));
            }, // mov rax, [rax]
            _ => {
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
                ));
            }, // default: 8 bytes
        }
        // rax = old value
        // 4. 保存旧值, 求值 RHS
        self.push(0); // push rax (old value)
        self.expr_depth += 1;
        self.gen_expr_decay(rhs, dst); // RHS → dst (typically 0=rax)
        self.expr_depth -= 1;
        // rax = RHS value
        // 5. pop 旧值到 rcx (register 1, NOT register 2/rdx!)
        self.pop(1); // pop rcx (old value)
                     // rcx = old value, rax = RHS
                     // 6. 计算 binop: result = old_value op rhs
                     // 需要: rax = old, rcx = rhs for binop.
                     // 当前: rcx = old, rax = rhs.
                     // 交换: xchg rax, rcx → rax=old, rcx=rhs
                     // typed xchg rax, rcx B64 (ModRM form = 48 87 C1).
        self.emit_insn(&Insn::xchg_reg(
            crate::codegen::shared::asm_operand::Width::B64,
            0,
            1,
            false,
        ));
        let is_signed = Self::is_signed_int(&lv_ty);
        self.binop(binop_op, 0, 1, is_signed, &lv_ty, &rhs.ty());
        // rax = result
        // 7. 归约到左值类型：赋值表达式的值是左值转换后的左值 (C11 6.5.16p3)。
        //    旧写法只在 `lv_sz == 4 && 有符号 int` 时发一枚 `mov eax, eax`，
        //    1/2 字节左值完全不归约（`u8 *q; long v = (*q += 300)` 实测 gcc 44 /
        //    dcc 300），且 4 字节无符号左值漏掉零扩展。
        //    `rty` 是「结果此刻躺在哪」：本路径的 `binop` 只有整型臂（无 SSE/x87），
        //    结果就是一个 64 位寄存器里的整数，所以 `bool` 左值按 64 位判非零
        //    （`b += 3L` 的 `0x1_0000_0000` 按 32 位判会答「假」）。
        self.reduce_assign_value_to_lvalue(0, &lv_ty, &Type::Long);
        // 8. 恢复地址并存储
        self.pop(1); // pop rcx (address)
        match lv_sz {
            1 => {
                // mov [rcx], al via mov_rm_mem typed.
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    1,
                    0,
                ));
            }, // mov [rcx], al
            2 => {
                // mov [rcx], ax via mov_rm_mem typed.
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    1,
                    0,
                ));
            }, // mov [rcx], ax
            4 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(1),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                ));
            }, // mov [rcx], eax
            _ => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(1),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
            }, // mov [rcx], rax
        }
        // 8b. 窄类型 (1/2 字节) 的结果必须是**存回内存的截断值**: C11 6.5.16p3
        // 让复合赋值的值等于左侧对象的新值, 而 rax 里此时还是 64 位运算和
        // (250+10=260)。`if( (buf[4] += 6)==0 )` 一类的判断因此永远不成立。
        // 与 ++/-- 的内存 lvalue 路径同构: 存回后按原类型重新加载。
        if lv_sz < 4 {
            self.mov(0, 1); // rax = 目标地址 (rcx 仍握着它)
            self.emit_load_mem_typed(lv_sz, &lv_ty);
        }
        // 9. 结果到 dst
        if dst != 0 {
            self.mov(dst, 0);
        }
    }
    /// `值 → _Bool` 的唯一真源：C11 6.3.1.2p1 —— 任何标量转换为 `_Bool` 的结果是
    /// `(value != 0)`，**不是按宽度截断**。`_Bool` 只占 1 字节，于是「截断到 8 位」
    /// （`movzbq %al`）看着像同一个转换，实际是另一个运算：`0x200` 的低字节是 0，
    /// 截断把它变成「假」。
    ///
    /// 内核里的实际后果：`irq_data.state` 的 `IRQD_ACTIVATED` 是 bit 9
    /// （0x200），`chip.c::irqd_is_activated()` 的本地副本被编成
    /// `and $0x200, %rax; movzbq %al, %rax`，恒返回 false ⇒ `irq_startup()` 的
    /// `WARN_ON_ONCE(!irqd_is_activated(d))` 每次启动中断都触发 ⇒ timer 退回
    /// 8259A/ExtINT ⇒ `kernel BUG at kernel/irq/matrix.c:196`。
    ///
    /// 所有「值 → _Bool」的站点只调这一个函数：
    ///   * `gen_int_narrow_cast`（显式 cast 与内部窄化）
    ///   * `reduce_assign_value_to_lvalue`（赋值左值路径的值归约）
    ///   * `emit_truncate_to_unsigned`（浮点→无符号窄化）
    ///   * `mov_to_stack`（具名变量的所有 store，含声明初始化）
    ///   * `stmt.rs` 返回值宽度截断块（`return` 到 `_Bool` 返回类型）
    ///   * `abi/call.rs` 标量实参（形参为 `_Bool` 的赋值语义）
    pub(crate) fn emit_normalize_bool(&mut self, dst: u8) {
        use crate::codegen::shared::asm_operand::Width;
        // test dst64, dst64
        self.emit_insn(&Insn::test_rm_reg(Width::B64, dst, dst));
        // setne dst8：`0F 95 /r` 的目的在 r/m ⇒ dst>=8 需要 REX.B（编码层处理）。
        // 不用 `setne %al` 再搬：`dst` 可以是任意号（归约轴允许 dst=%rax/%rcx/…）。
        self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Ne, dst));
        // movzbq dst8, dst64：0/1 落到整个 64 位寄存器，后续按任意宽度读都对。
        self.emit_insn(&Insn::mov_ext(false, Width::B8, Width::B64, dst, dst));
    }
    /// `_BitInt(N)`（N < 64）的**值截断**：左移 `64-N` 再按符号性右移回去。
    /// 一对移位同时完成「截到 N 位」与「按 N 位符号/零扩展」，不用物化掩码常量。
    ///
    /// 为什么不能靠承载整型的窄化：`_BitInt(3)` 的承载是 `SChar`，`(signed char)7`
    /// 仍然是 7，而 `(_BitInt(3))7` 必须是 -1（值域 {-4..3}）。
    pub(crate) fn gen_bitint_truncate(&mut self, dst: u8, bits: u32, signed: bool) {
        if bits == 0 || bits >= 64 {
            return;
        }
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{
            Operand as OpcodeOperand, ShiftAmount, ShiftOp, X86_64Opcode,
        };
        let sh = (64 - bits) as u8;
        for op in [
            ShiftOp::Shl,
            if signed { ShiftOp::Sar } else { ShiftOp::Shr },
        ] {
            let insn = Insn::new(
                X86_64Opcode::Shift {
                    op,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(dst, Width::B64),
                    amount: ShiftAmount::Imm8(sh),
                },
                &[],
            );
            self.emit_insn(&insn);
        }
    }
    pub(crate) fn gen_int_narrow_cast(&mut self, dst: u8, target_ty: &Type) {
        // `_Bool` 不是「无符号 1 字节整数」：宽度截断会把 0x200 变成 0，必须先归一化。
        // 旧写法把 Bool 并进下面 `UChar` 分支（`movzbq %al`），这正是 根因。
        if matches!(target_ty, Type::Bool) {
            self.emit_normalize_bool(dst);
            return;
        }
        // `_BitInt(N)`：语义宽度是 N 而不是承载整型的 8/16/32 位。
        if let Type::BitInt { bits, unsigned } = target_ty {
            self.gen_bitint_truncate(dst, *bits, !*unsigned);
            return;
        }
        let is_signed = Self::is_signed_int(target_ty) || matches!(target_ty, Type::Char);
        match target_ty {
            Type::Char | Type::SChar | Type::UChar => {
                if is_signed {
                    // movsbq dst_low8, dst: 截断到 8 位并符号扩展
                    self.emit_insn(&Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                    ));
                } else {
                    // movzbq dst_low8, dst: 截断到 8 位并零扩展
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                    ));
                }
            },
            Type::Short | Type::UShort => {
                if is_signed {
                    // movswq dst_low16, dst: 截断到 16 位并符号扩展
                    self.emit_insn(&Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B16,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                    ));
                } else {
                    // movzwl: 32 位 mov 零扩展高 32 位, 再 and 0xFFFF
                    // 自反 ModRM: dst 同时在 ModRM.reg 与 r/m ⇒ >=8 必须同时置 REX.R 与 REX.B(0x05)，
                    // <8 时一个前缀都不发.
                    // mov dst32, dst32 via MovRm typed.
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        dst,
                        dst,
                    ));
                    // and dst64, 0xFFFF via AluRm typed (imm32 超出 i8 走 0x81 /id).
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::And,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Imm(0xFFFF),
                        },
                        &[],
                    ));
                }
            },
            Type::Int | Type::UInt => {
                if !is_signed {
                    // 无符号 int: mov dst32, dst32 零扩展到 64 位
                    // mov dst32, dst32 via MovRm typed.
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        dst,
                        dst,
                    ));
                }
                // 有符号 int: 64 位寄存器低 32 位已正确, 无需操作
            },
            Type::Long | Type::ULong | Type::LongLong | Type::ULongLong if !is_signed => {
                // 无符号 long: 已经是 64 位, 无需操作
                // (64 位有符号和无符号的位模式相同)
            },
            // 有符号 long: 同上, 无需操作
            _ => {},
        }
    }

    /// 把留在 `reg` 里的赋值结果归约到**左值类型**的取值域。
    ///
    /// C11 6.5.16p3: 赋值表达式的值是「左值转换后的左值」，即已经带上了左值类型的
    /// 宽度与符号性；而内存左值的 store 只写低 n 字节，寄存器里留着的仍是右值在
    /// int/更宽精度下的位模式。具名变量路径早就补了这一步（`dispatch.rs` 赋值分支
    /// 里的重扩展），下标 / 解引用 / 成员 / 单次求值复合赋值四条路径都没有，实测
    /// （-O0 与 -O2 同）：
    ///   `u8 a[8]; a[3]=0; long v = (a[3] = 300);`  gcc 44 / dcc 300
    ///   `u8 a[8]; long v = (a[3] += 300);`         gcc 44 / dcc 300
    ///   `unsigned int ui[8]; long v = (ui[0] = 0x100000005ULL);`  gcc 5 / dcc 4294967301
    /// 与 `gen_int_narrow_cast` 的 `Type::Int` 分支不同，这里不能「什么都不做」：
    /// 那一支假定后续按 4 字节重新读取，而本函数的结果会原样交给更宽的使用点。
    ///
    /// `rty` 是**结果值此刻的类型**（宽度决定整型判据的 `test` 尺寸，种类决定
    /// `bool` 目标问哪条通道：GP / `xmm0` / `st(0)` / 复数内存对），不是左值类型。
    pub(crate) fn reduce_assign_value_to_lvalue(&mut self, reg: u8, lty: &Type, rty: &Type) {
        if !Self::is_integer_type(lty) && !matches!(lty, Type::Enum(..)) {
            // 浮点 / 复数 / 聚合 / 指针左值各有自己的值模型（值通道不同），不在此列
            return;
        }
        // `_Bool` 左值不是「无符号 1 字节整数」：C11 6.3.1.2p1 要求把右值归一化成
        // 0/1 再作为赋值结果交付（`bool b; long v = (b = 0x200);` 的值必须是 1，
        // 而 `movzbq` 会给 0 —— 与内核 同一个根因）。
        //
        // D332 [conv.bool]：`bool` 不是「1 字节的整数」，它是**真值** 0/1。
        // 按宽度截断对它不成立 —— `bool a = 5;` 存 5、`bool a = 3.5;` 存 3
        // （两条都 rc=0、无警告），而 [conv.bool]/1 要 1。判据与语句/分支条件
        // 共用 `emit_truth_flags_in`（「与同类型的零不相等」），这里只把它的结果
        // 变成落槽用的 0/1。宽度取 64 位：`0x1_0000_0000` 的低字节是 0，按 8 位
        // 判会答「假」，而 C 说它非零 ⇒ 真。
        //
        // D336 补的那一步：判据必须问**源类型**。只按左值类型再判一次，读的是
        // 源通道里的残值 —— 复数源的寄存器里躺的是配对地址，实测
        // `g_bool = vc;`（`vc = 0.0+0.0i`）得 **1** 而 gcc 得 0；`float`/`double`
        // 源更糟，值根本不在 GP 里。上游的 `emit_normalize_bool` 只按当前 GP
        // 寄存器归一，接不住这两种源；交付到 `bool` 目标的唯一出口是
        // `convert_implicit_value_in_reg`，这里把 `bool` 那一支整个交给它。
        if matches!(lty, Type::Bool) {
            self.convert_implicit_value_in_reg(reg, lty, rty);
            return;
        }
        // `_BitInt(N)`：赋值结果也要按 N 位回绕（值域随 N 收窄，不是承载整型的宽度）。
        if let Type::BitInt { bits, unsigned } = lty {
            self.gen_bitint_truncate(reg, *bits, !*unsigned);
            return;
        }
        let signed = match lty {
            Type::Enum(_, _, Some(u)) => Self::is_signed_int(&u.base),
            Type::UChar | Type::UShort | Type::UInt => false,
            _ => true,
        };
        // `DCC_INT32`：4 字节值在寄存器里已经是「低 32 位是值」的规范形态，赋值
        // 归约对它是恒等 —— 旧模型在这里补的 `movsxd`/`mov r32,r32` 全部省掉。
        // 反过来，**把 4 字节有符号值写进 8 字节目标**是新的宽化点：必须补一条
        // `movsxd`，否则旧模型白送的「64 位符号扩展」在新模型下不存在
        // （`long y = i;` 会把 -1 存成 4294967295）。
        if super::int32_model() {
            // 只有源也 ≤4 字节时，寄存器里的低 32 位已经是赋值结果的规范形态。
            // 源更宽（`u32 g = 0x100000005ULL;` 的赋值表达式值）时必须回落到下面的
            // 宽度归约：写侧只截了内存，结果值要按左值宽度重新截断/扩展。
            if lty.size() == 4 && rty.size() <= 4 {
                return;
            }
            let src_signed32 = (Self::is_signed_int(rty) || matches!(rty, Type::Enum(..)))
                && Self::is_integer_type(rty)
                && rty.size() <= 4;
            if lty.size() == 8 && src_signed32 {
                use crate::codegen::shared::asm_operand::Width;
                use crate::codegen::x86_64::emit::gas::{REG32 as GAS_REG32, REG64 as GAS_REG64};
                let gas = format!(
                    "movsxd {}, {}",
                    GAS_REG32[(reg & 15) as usize],
                    GAS_REG64[(reg & 15) as usize]
                );
                self.emit_insn(
                    &Insn::mov_ext(true, Width::B32, Width::B64, reg, reg).with_gas(gas),
                );
                return;
            }
        }
        use crate::codegen::shared::asm_operand::Width;
        // 三条自反扩展都得挂 gas（理由同下面 `mov %e<reg>,%e<reg>` 那一段）：
        // luaV_execute 里 `movsxd r9,r9d` 有 403 条、`movsxd rax,r15d` 84 条，全部来
        // 自本函数，而窥孔的幂等移动判据只认带文本的指令。
        use crate::codegen::x86_64::emit::gas::{
            REG16 as GAS_REG16, REG32 as GAS_REG32, REG64 as GAS_REG64, REG8 as GAS_REG8,
        };
        let r8 = GAS_REG8[(reg & 15) as usize];
        let r16 = GAS_REG16[(reg & 15) as usize];
        let r32 = GAS_REG32[(reg & 15) as usize];
        let r64 = GAS_REG64[(reg & 15) as usize];
        let insn = match (lty.size(), signed) {
            (1, s) => {
                let m = if s { "movsbq" } else { "movzbq" };
                Insn::mov_ext(s, Width::B8, Width::B64, reg, reg)
                    .with_gas(format!("{m} {r8}, {r64}"))
            },
            (2, s) => {
                let m = if s { "movswq" } else { "movzwq" };
                Insn::mov_ext(s, Width::B16, Width::B64, reg, reg)
                    .with_gas(format!("{m} {r16}, {r64}"))
            },
            (4, true) => Insn::mov_ext(true, Width::B32, Width::B64, reg, reg)
                .with_gas(format!("movsxd {r32}, {r64}")),
            (4, false) => {
                // mov reg32, reg32: 32 位自拷贝即零扩展到高 32 位
                //
                // gas 文本不能省：发射层窥孔的「幂等移动」判据是以 gas 文本为凭的
                // （`instructions.rs::is_idempotent_move`），这里不挂文本，相邻同字节的
                // 自反 `mov %eax,%eax` 就永远看不见（luaV_execute 里那 2 条尾巴
                // 就是这么漏下的）。文本与字节同源于 `cast.rs` 的同形窄化写法。
                use crate::codegen::x86_64::emit::gas::REG32 as GAS_REG32;
                let gas = format!(
                    "mov {}, {}",
                    GAS_REG32[(reg & 15) as usize],
                    GAS_REG32[(reg & 15) as usize]
                );
                self.emit_insn_expect(&Insn::mov_rm_reg(Width::B32, reg, reg).with_gas(gas));
                return;
            },
            _ => return,
        };
        self.emit_insn_expect(&insn);
    }

    /// D332：「一个值此刻在寄存器里，要按**目标类型**交付」的唯一出口。
    ///
    /// `bool` 目标不是「截断到 1 字节」，而是真值归一：判据仍然只有一份
    /// （`emit_truth_flags_in`，即「与同类型的零不相等」），所以源的通道
    /// （GP / `xmm0` / x87 `st(0)` / 复数内存对 / `rax:rdx`）由那个函数自己去认，
    /// 这里只负责把标志变成落槽用的 0/1。其余目标类型沿用
    /// [`convert_assign_rhs_in_reg`](Self::convert_assign_rhs_in_reg) 的
    /// 「浮点→整型 + 按左值宽度归约」。
    pub(crate) fn convert_implicit_value_in_reg(&mut self, reg: u8, tgt: &Type, src: &Type) {
        if !matches!(tgt, Type::Bool) {
            self.convert_assign_rhs_in_reg(reg, tgt, src);
            return;
        }
        if matches!(src, Type::Bool) {
            return; // 已经是 bool, 恒等
        }
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::emit::gas::{REG64 as GAS_REG64, REG8 as GAS_REG8};
        self.emit_truth_flags_in(src, reg);
        if self.is_scalar_float_channel_ty(src) && reg != 0 {
            // 浮点臂把 0/1 交付在求值基址上 (那是它唯一的落点); `mov` 不碰标志,
            // 下面的 setne 仍然读得到刚才那次 test 的 ZF。
            self.mov(reg, 0);
        }
        let n64 = &GAS_REG64[(reg & 15) as usize];
        let n8 = &GAS_REG8[(reg & 15) as usize];
        self.emit_insn_expect(
            &Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Ne, reg)
                .with_gas(format!("setne {n8}")),
        );
        self.emit_insn_expect(
            &Insn::mov_ext(false, Width::B8, Width::B64, reg, reg)
                .with_gas(format!("movzbq {n8}, {n64}")),
        );
    }

    /// D332：声明初始化「右值 → 新建对象」这一步的唯一出口。
    ///
    /// 与 [`convert_implicit_value_in_reg`](Self::convert_implicit_value_in_reg) 的
    /// 差别只在**宽度归约**那一步：赋值的目的可能是寄存器、结果紧接着还要被当值复用，
    /// 所以必须先规范化；声明初始化下一步就是 `mov_to_stack`，而那条存本身已按对象宽度
    /// 截断（1/2/4 → `emit_store`，寄存器家 → `mov_reg_truncate` 的 movzbl/movzwl/movl），
    /// 于是归约在这里要么冗余、要么无效（窄存本来就把高位丢掉）。实测把赋值版接上去的
    /// 代价：每个 `int` 局部初始化前多一条 `movslq %eax,%rax`（反汇编快照
    /// `va_arg_simple`、`nested_func` 两枚因此变红）。保留的仍是那两类真正的隐式转换：
    /// [conv.fpint]（浮点→整型）与 [conv.bool]（真值归一）。
    pub(crate) fn convert_implicit_init_value_in_reg(&mut self, reg: u8, tgt: &Type, src: &Type) {
        if matches!(tgt, Type::Bool) {
            self.convert_implicit_value_in_reg(reg, tgt, src);
            return;
        }
        // D336: 复数初值交进标量对象 = 先取实部, 此后源就是它的内型。
        let src = self.complex_to_scalar_take_real(reg, src, tgt);
        if matches!(src, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
            && Self::is_integer_type(tgt)
        {
            self.emit_implicit_float_to_int(reg, &src, tgt);
        }
        // `DCC_INT32`：4 字节有符号源写进 8 字节对象（`long x = i;` / `unsigned long
        // u = i;`）是宽化点。旧模型靠「每个 int 值都已在 64 位里符号扩展」白送这一步，
        // 新模型只保证低 32 位，必须在这里补 `movsxd`（`emit_store` 只搬 8 字节原样）。
        if super::int32_model() && tgt.size() == 8 && Self::is_signed_int(&src) && src.size() <= 4 {
            use crate::codegen::shared::asm_operand::Width;
            use crate::codegen::x86_64::emit::gas::{REG32 as GAS_REG32, REG64 as GAS_REG64};
            let gas = format!(
                "movsxd {}, {}",
                GAS_REG32[(reg & 15) as usize],
                GAS_REG64[(reg & 15) as usize]
            );
            self.emit_insn(&Insn::mov_ext(true, Width::B32, Width::B64, reg, reg).with_gas(gas));
        }
        // `_BitInt(N)`：初值也要按**语义宽度** N 截断（`_BitInt(3) c = 6;` 存 -2），
        // 承载整型的 1/2/4/8 字节宽度不够。浮点源这一步之前已转成整数载体。
        if let Type::BitInt { bits, unsigned } = tgt {
            self.gen_bitint_truncate(reg, *bits, !*unsigned);
        }
    }

    /// 标量内存左值（Index / Deref / Member / 通用回退）在 store 之后把赋值表达式
    /// 值交付到调用方请求的 `dst`。
    ///
    /// C11 6.5.16p3：赋值表达式有值。store 只写内存，归约后的值留在 `rax`；而
    /// 调用方可能点名别的号——数组下标的消费者固定用 `rcx`（`gen_expr(idx, 1)`），
    /// 移位计数、部分函数实参也各自点名。旧写法只有 Deref 臂在 `dst==1` 时补了
    /// 一条 `mov rcx, rax`，Member / Index 两条主力臂没有：`g[s->n = c]` 于是把
    /// **左值地址**当索引缩放（`imul $4,%rcx,%rcx`，rcx=&s->n），kbuild23 在
    /// `seq_create_client1` 的 `clienttab[client->number = c] = client` 首次执行
    /// 即 GPF（dcc -O0/-O1 段错误的最小复现）。
    ///
    /// 只收单寄存器标量（`stage_scalar_ty` 加枚举）：浮点值通道是 xmm0/st(0)，
    /// 复数/聚合/int128 各有自己的交付约定，调用点本来也不经过这条臂。
    pub(crate) fn deliver_scalar_assign_value(&mut self, dst: u8, lty: &Type) {
        if dst == Self::EVAL_BASE {
            return;
        }
        if !Self::stage_scalar_ty(lty) && !matches!(lty, Type::Enum(..)) {
            return;
        }
        self.mov(dst, 0);
    }

    /// 赋值右值进内存左值之前的完整归约：先把浮点右值按左值内型截断，再按左值宽度
    /// 归约结果。内存左值路径原先两者都缺，于是 `u8 a[1]; a[0] = 300.5;` 把 double
    /// 位模式的低字节当整数写进内存（实测 dcc 读出 0x18，gcc 读出 44）。
    pub(crate) fn convert_assign_rhs_in_reg(&mut self, reg: u8, lty: &Type, rty: &Type) {
        // D336：源是复数而左值是标量时，先按 GCC 扩展取**实部**，之后每一步看到的
        // 源类型就是那个内型 —— 复数→标量这条轴只有一份出处
        // (`complex_to_scalar_take_real`)，本站不在这里再写第二条。
        let src = self.complex_to_scalar_take_real(reg, rty, lty);
        self.emit_implicit_int_to_float(reg, &src, lty);
        self.convert_assign_rhs_float_to_int(reg, lty, &src);
        self.reduce_assign_value_to_lvalue(reg, lty, &src);
    }

    /// 只为**存进内存**而做的右值转换（值没人要时省掉宽度归约）。
    ///
    /// 能省的只有按左值宽度归约那一段：store 自己就按左值字节数截断。浮点→整数那一
    /// 段不能省：那是**值语义**的一部分（`int i = 2.7;` 存的必须是 2 而不是 2.7 的位模式
    /// 低 4 字节），与后面有没有人读这个值无关；复数取实部同理，仍问同一座。
    /// 两个入口共用 `convert_assign_rhs_float_to_int`，不在这里重写判据。
    pub(crate) fn convert_assign_rhs_in_reg_for_store(&mut self, reg: u8, lty: &Type, rty: &Type) {
        let src = self.complex_to_scalar_take_real(reg, rty, lty);
        self.convert_assign_rhs_float_to_int(reg, lty, &src);
        // `_BitInt(N)` 左值：store 只按对象字节数截断，N 位回绕没人替它做 ⇒
        // `_BitInt(3) g; g = 6;` 会存 6 而不是 -2，这里补上。
        if let Type::BitInt { bits, unsigned } = lty {
            self.gen_bitint_truncate(reg, *bits, !*unsigned);
        }
    }

    /// 浮点右值 → 整数左值的那一段转换（上面两个入口共用）。
    ///
    /// `bool` 左值**不能**先截断再判：`is_integer_type` 把 `bool` 算作整型，于是
    /// 这条 [conv.fpint] 臂会先把 0.4 截成 0，真值判据读到的是这个 0。
    /// 实测（`-O0`/`-O2` 同）：`bool b; b = 0.4;` dcc 0 / gcc 1，而声明形
    /// `bool b = 0.4;` 走 `convert_implicit_value_in_reg` 直接拿源类型问真值 ——
    /// 这里跳过该臂即把两形并成一形。
    fn convert_assign_rhs_float_to_int(&mut self, reg: u8, lty: &Type, rty: &Type) {
        if matches!(rty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
            && (Self::is_integer_type(lty) || matches!(lty, Type::Enum(..)))
            && !matches!(lty, Type::Bool)
        {
            self.emit_implicit_float_to_int(reg, rty, lty);
        }
    }

    pub(crate) fn gen_int_promote(&mut self, dst: u8, ty: &Type) {
        // `_BitInt(N)` 的值通道就是承载整型（`bitint_base`: SChar/UChar/…），
        // 扩展规则也跟着承载整型走。缺这一臂时 1 字节的 `_BitInt(2)` 值
        // `0xFE` 不扩展，赋值/打印按 254 而不是 -2 传出去（bitint-101）。
        if let Type::BitInt { .. } = ty {
            if let Some(base) = ty.bitint_base() {
                self.gen_int_promote(dst, &base);
            }
            return;
        }
        match ty {
            Type::Char | Type::SChar | Type::Bool => {
                // movsbq dst, dst_low8
                self.emit_insn(&Insn::mov_ext(
                    true,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            Type::Short => {
                // movswq dst, dst_low16
                self.emit_insn(&Insn::mov_ext(
                    true,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            Type::UChar => {
                // movzbq dst, dst_low8
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            Type::UShort => {
                // movzwq dst, dst_low16
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            _ => {}, // int/long/ptr 等不需要提升
        }
    }
    pub(crate) fn zero_extend_for_cmp(&mut self, dst: u8, ty: &Type) {
        let (mask, is_32bit, is_signed) = match ty {
            Type::Bool | Type::UChar | Type::Char | Type::SChar => {
                (0xFFu32, false, matches!(ty, Type::Char | Type::SChar))
            },
            Type::UShort | Type::Short => (0xFFFFu32, false, matches!(ty, Type::Short)),
            Type::UInt | Type::Int => (0, true, matches!(ty, Type::Int)),
            _ => return, // Long/ULong/ULongLong/Ptr 已是 64 位, 无需扩展
        };
        // 有符号类型: 符号扩展已在存储时完成, 无需额外处理
        // 无符号类型: 需要零扩展清除高位符号位
        if is_signed {
            return;
        }
        if is_32bit {
            // mov dst32, dst32: 32 位写自动零扩展高 32 位
            // mov dst32, dst32 via MovRm typed.
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                dst,
                dst,
            ));
        } else {
            // and dst64, mask via AluRm typed.
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::And,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        dst,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
                },
                &[],
            ));
        }
    }
}
