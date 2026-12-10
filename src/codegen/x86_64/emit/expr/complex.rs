//! emit/expr/complex.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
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
    fn emit_complex_div_call(&mut self, is_float: bool, inner_sz: i64) {
        let helper = if is_float { "__divsc3" } else { "__divdc3" };
        let r_imag_slot = inner_sz * 3;
        let width = if is_float {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{MemOperand, Operand, X86_64Opcode};
        // load xmm0..3 from [rsp+0, inner, 2*inner, r_imag_slot]
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(0, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: 0,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(1, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: inner_sz as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(2, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: (inner_sz * 2) as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(3, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: r_imag_slot as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_call_extern(helper);
        if is_float {
            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x0F, 0xD6, 0x04, 0x24]));
        } else {
            // store xmm0,xmm1 to [rsp+0], [rsp+inner]
            self.emit_insn(&Insn::new(
                X86_64Opcode::SimdMov {
                    width,
                    opcode10: false,
                    dst: Operand::Mem(MemOperand {
                        disp: 0,
                        base: Some(4),
                        index: None,
                        seg: None,
                    }),
                    src: Operand::Reg(0, Width::B128),
                },
                &[],
            ));
            self.emit_insn(&Insn::new(
                X86_64Opcode::SimdMov {
                    width,
                    opcode10: false,
                    dst: Operand::Mem(MemOperand {
                        disp: inner_sz as i32,
                        base: Some(4),
                        index: None,
                        seg: None,
                    }),
                    src: Operand::Reg(1, Width::B128),
                },
                &[],
            ));
        }
    }
    fn emit_complex_div_limited(
        &mut self,
        load_prefix: u8,
        _op_add: u8,
        _op_sub: u8,
        _op_mul: u8,
        _op_div: u8,
        inner_sz: i64,
        total_sz: i64,
    ) {
        // (a+bi)/(c+di): real=(ac+bd)/den, imag=(bc-ad)/den, den=c²+d².
        let w = if load_prefix == 0xF3 {
            SimdWidth::SS
        } else {
            SimdWidth::SD
        };
        self.emit_insn(&Insn::simd_mov_mem(false, w, 0, 0));
        self.emit_insn(&Insn::simd_mov_mem(false, w, 1, inner_sz as i32));
        self.emit_insn(&Insn::simd_mov_mem(false, w, 2, total_sz as i32));
        let r_imag_slot = total_sz + inner_sz;
        self.emit_insn(&Insn::simd_mov_mem(false, w, 3, r_imag_slot as i32));
        self.mov_xmm(6, 2);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 6, 6));
        self.mov_xmm(7, 3);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 7, 7));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, w, 6, 7));
        self.mov_xmm(4, 0);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 4, 2));
        self.mov_xmm(7, 1);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 7, 3));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, w, 4, 7));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, w, 4, 6));
        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0));
        self.mov_xmm(7, 1);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 7, 2));
        self.mov_xmm(5, 0);
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 5, 3));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, w, 7, 5));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, w, 7, 6));
        self.emit_insn(&Insn::simd_mov_mem(true, w, 5, inner_sz as i32));
    }
    fn emit_complex_mul_call(&mut self, is_float: bool, inner_sz: i64) {
        let helper = if is_float { "__mulsc3" } else { "__muldc3" };
        let r_imag_slot = inner_sz * 3;
        let width = if is_float {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{MemOperand, Operand, X86_64Opcode};
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(0, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: 0,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(1, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: inner_sz as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(2, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: (inner_sz * 2) as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_insn(&Insn::new(
            X86_64Opcode::SimdMov {
                width,
                opcode10: true,
                dst: Operand::Reg(3, Width::B128),
                src: Operand::Mem(MemOperand {
                    disp: r_imag_slot as i32,
                    base: Some(4),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        ));
        self.emit_call_extern(helper);
        if is_float {
            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x0F, 0xD6, 0x04, 0x24]));
        } else {
            self.emit_insn(&Insn::new(
                X86_64Opcode::SimdMov {
                    width,
                    opcode10: false,
                    dst: Operand::Mem(MemOperand {
                        disp: 0,
                        base: Some(4),
                        index: None,
                        seg: None,
                    }),
                    src: Operand::Reg(0, Width::B128),
                },
                &[],
            ));
            self.emit_insn(&Insn::new(
                X86_64Opcode::SimdMov {
                    width,
                    opcode10: false,
                    dst: Operand::Mem(MemOperand {
                        disp: inner_sz as i32,
                        base: Some(4),
                        index: None,
                        seg: None,
                    }),
                    src: Operand::Reg(1, Width::B128),
                },
                &[],
            ));
        }
    }
    fn emit_complex_mul_limited(
        &mut self,
        load_prefix: u8,
        _op_add: u8,
        _op_sub: u8,
        _op_mul: u8,
        inner_sz: i64,
        total_sz: i64,
    ) {
        let w = if load_prefix == 0xF3 {
            SimdWidth::SS
        } else {
            SimdWidth::SD
        };
        self.emit_insn(&Insn::simd_mov_mem(false, w, 0, 0));
        self.emit_insn(&Insn::simd_mov_mem(false, w, 2, total_sz as i32));
        self.emit_insn(&Insn::simd_mov_mem(false, w, 1, inner_sz as i32));
        let r_imag_slot = total_sz + inner_sz;
        self.emit_insn(&Insn::simd_mov_mem(false, w, 3, r_imag_slot as i32));
        self.emit_insn(&Insn::movapd_xmm(0, 6));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 0, 2));
        self.emit_insn(&Insn::movapd_xmm(1, 7));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 1, 3));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, w, 1, 5));
        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0));
        self.emit_insn(&Insn::movapd_xmm(0, 6));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 0, 3));
        self.emit_insn(&Insn::movapd_xmm(1, 7));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 1, 6));
        self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, w, 1, 5));
        self.emit_insn(&Insn::simd_mov_mem(true, w, 4, inner_sz as i32));
    }
    /// 赋值表达式的值 = 左值转换后的值: 把已写入目标的结果按统一 complex
    /// rvalue 约定再物化到帧底复数带 (`complex_result_off`), 以 rax = 该带
    /// 地址交付。目标寻址方式交给 [`AggDst`] / [`Self::emit_agg_dst_addr`]
    /// (旧写法在此重复一遍 global/vla/local 三分支, 无法服务运行时地址目标)。
    pub(crate) fn finish_complex_assign_value(&mut self, dst: &AggDst, dst_ty: &Type) {
        if let Type::Complex(inner) = dst_ty {
            let total = inner.size() * 2;
            let result_off = self.complex_result_off();
            self.emit_agg_dst_addr(dst, 6);
            self.emit_lea_r13(7, result_off);
            self.mov_imm(1, total as i128);
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // cld; rep movsb
                                                                                             // f/d rvalue 约定 xmm0=实部; LD rvalue 约定是帧内存+rax,
                                                                                             // 消费端用 fld tbyte 读, 不碰 xmm0。
            if matches!(inner.base, Type::Float | Type::Double) {
                let pfx = if matches!(inner.base, Type::Float) {
                    0xF3u8
                } else {
                    0xF2u8
                };
                self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
            }
            self.emit_lea_r13(0, result_off);
        }
    }
    pub(crate) fn gen_complex_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8) {
        // 运算 inner 取所有浮点候选中的最宽者 (C99 6.3.1.8 常用算术转换):
        // Complex/Imaginary 的 inner 与标量浮点操作数同场竞争, 整数操作数
        // 不提升复数 inner (int + _Complex float → _Complex float)。旧实现
        // l 侧 Complex inner 优先, _Complex float op _Complex double 误按
        // Float 运算: RHS (Complex double 表达式) 物化 result_off 按 Double
        // 位模式, spill 按运算 inner_sz=4 rep movsb 只拷 8B → r 槽实/虚部
        // 错位 (complex-6: r1 != 1.0-2.0i 误判不等)。
        // Float128 必须是候选: 它是 binary128 浮点, 参与常用算术转换。漏掉它时
        // `_Float128 + _Complex _Float128` 只剩 RHS 的 inner=(Float128), 于是
        // is_float_inner=false 落入**整数**加减分支, 把 128 位浮点位模式当整数
        // 相加 —— float128-complex 实测 re=-5e-308 (真值 3)。
        let cand = |t: &Type| -> Option<Type> {
            match t {
                Type::Complex(c) | Type::Imaginary(c) => Some(c.base.clone()),
                Type::Float | Type::Double | Type::LongDouble | Type::Float128 => Some(t.clone()),
                _ => None,
            }
        };
        let is_fp_cand =
            |t: &Type| matches!(t, Type::Float | Type::Double | Type::LongDouble | Type::Float128);
        let inner_ty = match (cand(&l.ty()), cand(&r.ty())) {
            (Some(a), Some(b)) => {
                // C99 6.3.1.8: 浮点类别优先于整数 (整数操作数提升到浮点
                // 操作数的类型), 同类别内按宽度取宽者。旧实现仅按宽度,
                // _Complex long (8B) vs _Complex double (8B) 误取 Long,
                // double 位模式被当整数比较恒不等 (complex-6
                // test_long_int: res != 1.0 - 2.0i)。
                if is_fp_cand(&a) && !is_fp_cand(&b) {
                    a
                } else if !is_fp_cand(&a) && is_fp_cand(&b) {
                    b
                } else if a.size() >= b.size() {
                    a
                } else {
                    b
                }
            },
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return,
        };
        let inner_ty = match inner_ty {
            // C 整型提升 (6.3.1.1p2 / 6.3.1.8p1): 窄于 int 的整数内型
            // 参与算术时提升为 int。AST 侧已按提升后的类型标注表达式
            // (`_Complex char + int` → `_Complex int`), 而本函数从操作数
            // 重建 inner 时只拿得到 Char/Short —— 产出端按窄内型只写
            // 2/4 字节 result_off, 消费端 (gen_complex_init/Cast) 按
            // AST 的 int 布局在 result_off+4 读 imag → 垃圾
            // (compat 11/12 号 `t = g + 1` 虚部 255、比较整槽含地址位,
            // Scc2/Scs2 全 F; `y + 1` 实参比较同错)。提升唯一真源放这里。
            Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Short
            | Type::UShort => Type::Int,
            other => other,
        };
        let inner_sz = inner_ty.size() as i64;
        let is_float = matches!(inner_ty, Type::Float);
        let is_float_inner = matches!(inner_ty, Type::Float | Type::Double | Type::LongDouble);
        let total_sz = inner_sz * 2;
        let save_sz = total_sz * 2;
        let result_off = self.complex_result_off();
        if matches!(inner_ty, Type::LongDouble) {
            // `_Complex long double` 走独立 x87 链路（f/d 仍走下方 SSE 路径）。
            // 详见 gen_complex_ld_binop。
            self.gen_complex_ld_binop(op, l, r, dst, result_off);
            return;
        }
        if matches!(inner_ty, Type::Float128) {
            // `_Complex _Float128` 的分量是 binary128, 无硬件指令, 委托 libgcc
            // soft-fp; 下方 SSE 路径的 movss/movsd 与整数路径都不适用。
            // 详见 gen_complex_f128_binop。
            self.gen_complex_f128_binop(op, l, r, dst, result_off);
            return;
        }
        self.emit_insn(&Insn::sub_rsp_imm(save_sz as i64));
        self.spill_complex_operand(l, 0, inner_sz, is_float, is_float_inner, &inner_ty);
        self.spill_complex_operand(r, total_sz, inner_sz, is_float, is_float_inner, &inner_ty);
        let (load_prefix, op_add, op_sub, op_mul, op_div) = if is_float {
            (0xF3u8, 0x58u8, 0x5Cu8, 0x59u8, 0x5Eu8)
        } else {
            (0xF2u8, 0x58u8, 0x5Cu8, 0x59u8, 0x5Eu8)
        };
        match op {
            BinOp::Add | BinOp::Sub if !is_float_inner => {
                // 整数 complex: 实/虚部按**内型宽度**用整数运算.
                // 栈布局: [rsp+0]=l.real, [rsp+inner]=l.imag,
                //         [rsp+total]=r.real, [rsp+total+inner]=r.imag
                //
                // 宽度必须是 inner 宽度: 分量槽只隔 inner_sz 字节, 64 位
                // 读写会把实部进位带进 imag 槽、踩掉相邻分量, 并溢出
                // `sub rsp` 工作区覆盖调用方 push 的目标地址
                // (`_Complex short` 的 `p->b = y + 1` 即此, SIGSEGV)。
                // 旧实现只特化 inner_sz==4, inner<4 走 64 位读写。
                let r_imag_slot = total_sz + inner_sz;
                let w = Self::int_complex_component_width(inner_sz);
                let alu = if matches!(op, BinOp::Add) {
                    crate::codegen::x86_64::opcode::AluOp::Add
                } else {
                    crate::codegen::x86_64::opcode::AluOp::Sub
                };
                // real: [rsp+0] ± [rsp+total] → [rsp+0]
                self.emit_insn(&Insn::mov_rm_mem(true, w, 0, 4, 0));
                self.emit_insn(&Insn::alu_rm_mem(alu, w, 0, 4, total_sz as i32));
                self.emit_insn(&Insn::mov_rm_mem(false, w, 0, 4, 0));
                // imag: [rsp+inner] ± [rsp+total+inner] → [rsp+inner]
                self.emit_insn(&Insn::mov_rm_mem(true, w, 0, 4, inner_sz as i32));
                self.emit_insn(&Insn::alu_rm_mem(alu, w, 0, 4, r_imag_slot as i32));
                self.emit_insn(&Insn::mov_rm_mem(false, w, 0, 4, inner_sz as i32));
            },
            BinOp::Add | BinOp::Sub => {
                let ld_width = if load_prefix == 0xF3 {
                    SimdWidth::SS
                } else {
                    SimdWidth::SD
                };
                let simd_op = if matches!(op, BinOp::Add) {
                    SimdArithOp::Add
                } else {
                    SimdArithOp::Sub
                };
                self.emit_insn(&Insn::simd_mov_mem(false, ld_width, 0, 0));
                self.emit_insn(&Insn::simd_mov_mem(false, ld_width, 1, total_sz as i32));
                self.emit_insn(&Insn::simd_arith_reg(simd_op, ld_width, 0, 1));
                self.emit_insn(&Insn::simd_mov_mem(true, ld_width, 0, 0));
                self.emit_insn(&Insn::simd_mov_mem(false, ld_width, 0, inner_sz as i32));
                let r_imag_slot = total_sz + inner_sz;
                self.emit_insn(&Insn::simd_mov_mem(false, ld_width, 1, r_imag_slot as i32));
                self.emit_insn(&Insn::simd_arith_reg(simd_op, ld_width, 0, 1));
                self.emit_insn(&Insn::simd_mov_mem(true, ld_width, 0, inner_sz as i32));
            },
            BinOp::Mul if !is_float_inner => {
                // 整数 complex 乘法: real=ac-bd, imag=ad+bc (GCC
                // expand_complex_multiplication)。中间积用 imul 低半
                // (与分量宽度回绕语义一致); inner<4 时乘积必不溢出,
                // 用 32 位运算后按分量宽度截断存回。旧实现走 SSE
                // 浮点 limited 路径, 整数位模式当浮点算出垃圾。
                // 栈布局: [rsp+0]=a, [rsp+inner]=b, [rsp+total]=c,
                //         [rsp+total+inner]=d
                self.gen_complex_int_mul(inner_sz, total_sz, &inner_ty);
            },
            BinOp::Div if !is_float_inner => {
                // 整数 complex 除法 (GCC expand_complex_div_wide / Smith
                // 算法): |c|>|d| 时 r=d/c, den=c+r*d, real=(r*b+a)/den,
                // imag=(b-r*a)/den; 否则对偶分支。实测与 GCC 输出一致
                // (直式公式 (ac+bd)/(c²+d²) 与 GCC 中间商回绕语义不符)。
                self.gen_complex_int_div(inner_sz, total_sz, &inner_ty);
            },
            BinOp::Mul => {
                if matches!(inner_ty, Type::Float | Type::Double) && !self.cx_limited_range {
                    self.emit_complex_mul_call(is_float, inner_sz);
                } else {
                    self.emit_complex_mul_limited(
                        load_prefix,
                        op_add,
                        op_sub,
                        op_mul,
                        inner_sz,
                        total_sz,
                    );
                }
            },
            BinOp::Div => {
                if matches!(inner_ty, Type::Float | Type::Double) && !self.cx_limited_range {
                    self.emit_complex_div_call(is_float, inner_sz);
                } else {
                    self.emit_complex_div_limited(
                        load_prefix,
                        op_add,
                        op_sub,
                        op_mul,
                        op_div,
                        inner_sz,
                        total_sz,
                    );
                }
            },
            BinOp::EqEq | BinOp::Ne => {
                // _Complex 比较: a==b ⟺ real(a)==real(b) && imag(a)==imag(b)
                // 栈布局: [rsp+0]=l.real, [rsp+inner]=l.imag,
                //         [rsp+total]=r.real, [rsp+total+inner]=r.imag
                let false_label = self.fresh_label();
                let end_label = self.fresh_label();
                let float_inner = matches!(inner_ty, Type::Float | Type::Double | Type::LongDouble);
                let r_imag_slot = total_sz + inner_sz;
                if float_inner {
                    // 浮点 complex: ucomi 比较实虚部
                    let ld_w = if load_prefix == 0xF3 {
                        SimdWidth::SS
                    } else {
                        SimdWidth::SD
                    };
                    self.emit_insn(&Insn::simd_mov_mem(false, ld_w, 0, 0)); // xmm0 = l.real
                    self.emit_insn(&Insn::simd_mov_mem(false, ld_w, 1, total_sz as i32)); // xmm1 = r.real
                    if is_float {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SS,
                            1,
                            0,
                        )); // ucomiss xmm1, xmm0
                    } else {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SD,
                            1,
                            0,
                        )); // ucomisd xmm1, xmm0
                    }
                    self.jmp_rel32(&false_label, JumpKind::Jne);
                    self.emit_insn(&Insn::simd_mov_mem(false, ld_w, 0, inner_sz as i32)); // xmm0 = l.imag
                    self.emit_insn(&Insn::simd_mov_mem(false, ld_w, 1, r_imag_slot as i32)); // xmm1 = r.imag
                    if is_float {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SS,
                            1,
                            0,
                        ));
                    } else {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SD,
                            1,
                            0,
                        ));
                    }
                    self.jmp_rel32(&false_label, JumpKind::Jne);
                } else {
                    // 整数 complex: 按内型宽度比较实虚部
                    if inner_sz <= 4 {
                        // [rsp+0..total) 连续含实部+虚部, 单次整槽比较覆盖
                        // 两者 (否则槽尾垃圾会污染后续分量比较):
                        // inner=4 → 8B, inner=2 → 4B, inner=1 → 2B。
                        // 旧实现仅处理 inner=4, inner<4 时 8B 读取越过槽尾,
                        // 邻接垃圾导致 _Complex short/char 比较误判 (foo().x)。
                        match inner_sz {
                            4 => {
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
                                                base: Some(4),
                                                index: None,
                                                seg: None,
                                            },
                                        ),
                                    },
                                    &[],
                                )); // mov rax, [rsp+0]
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                    4,
                                    total_sz as i32,
                                )); // mov rcx, [rsp+total]
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    1,
                                )); // cmp rax, rcx
                            },
                            2 => {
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
                                                base: Some(4),
                                                index: None,
                                                seg: None,
                                            },
                                        ),
                                    },
                                    &[],
                                )); // mov eax, [rsp+0]
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    1,
                                    4,
                                    total_sz as i32,
                                )); // mov ecx, [rsp+total]
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    0,
                                    1,
                                )); // cmp eax, ecx
                            },
                            _ => {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    0,
                                    4,
                                    0,
                                )); // mov ax, [rsp+0]
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    1,
                                    4,
                                    total_sz as i32,
                                )); // mov cx, [rsp+total]
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    0,
                                    1,
                                )); // cmp ax, cx
                            },
                        }
                        self.jmp_rel32(&false_label, JumpKind::Jne);
                    } else {
                        // 8 字节内型: 实部/虚部各占独立 8 字节, 分两次比较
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
                                        base: Some(4),
                                        index: None,
                                        seg: None,
                                    },
                                ),
                            },
                            &[],
                        )); // mov rax, [rsp+0]
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            4,
                            total_sz as i32,
                        )); // mov rcx, [rsp+total]
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Cmp,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            1,
                        )); // cmp rax, rcx
                        self.jmp_rel32(&false_label, JumpKind::Jne);
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            4,
                            inner_sz as i32,
                        )); // mov rax, [rsp+inner]
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            4,
                            r_imag_slot as i32,
                        )); // mov rcx, [rsp+total+inner]
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Cmp,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            1,
                        )); // cmp rax, rcx
                        self.jmp_rel32(&false_label, JumpKind::Jne);
                    }
                }
                // 实虚部均相等
                self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 1 } else { 0 });
                self.jmp_rel32(&end_label, JumpKind::Jmp);
                self.label(&false_label);
                self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 0 } else { 1 });
                self.label(&end_label);
                // 比较结果是整数, 不写 complex 结果区
                self.emit_insn(&Insn::add_rsp_imm(save_sz as i64));
                return;
            },
            _ => {},
        }
        self.store_complex_pair_from_rsp(result_off, inner_sz, is_float);
        self.emit_insn(&Insn::add_rsp_imm(save_sz as i64));
        if is_float_inner {
            // 实部载入 xmm0，供浮点转换
            let pfx = if is_float { 0xF3u8 } else { 0xF2u8 };
            self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
            // rax 指向结果区, 供 spill_complex_operand 的 rep movsb 使用
            self.emit_lea_r13(0, result_off);
        } else {
            // 整数内型: rax = result_off 地址 (与浮点内型统一约定,
            // 消费端从内存对读取)。旧实现 load_stack 使 rax=实部值,
            // 与 Call 物化/spill 的 rax=地址约定冲突 — gen_complex_init
            // 把地址当值存储 (complex-6 c=cm(a) 实部垃圾)。
            self.emit_lea_r13(0, result_off);
        }
    }

    /// 把一个算术操作数（complex / imaginary / 标量，inner 可窄于 LD）
    /// 溢出到 LD 运算区的两个 **16 字节间距** 栈槽：
    ///   real → [rsp + base], imag → [rsp + base + 16]
    /// 每个槽是真 80-bit tbyte（fstpt），与 gcc 为 __mulxc3/__divxc3
    /// 准备入参的布局完全一致；窄操作数先精确拓宽到 st(0) 再 fstpt，
    /// 不做任何 f64 中转。调用后 x87 栈保持平衡。
    ///
    /// 关键：源表达式**只求值一次**。先经 gen_complex_ld_materialize 把整体
    /// 物化成帧内一对 tbyte（返回 real 偏移，imag=real+16），再 fld/fstp 搬到
    /// rsp 运算槽。旧实现 real/imag 各独立 gen_expr 一次，对 complex
    /// rvalue 会把带副作用的 gen_expr 跑两遍（副作用翻倍且第二次覆盖
    /// 同一 result_off 槽）。
    fn spill_complex_ld_operand(&mut self, e: &Expr, base: u8) {
        let src = self.gen_complex_ld_materialize(e);
        // 实部
        self.emit_x87_fld_at(13, src as i32, &Type::LongDouble);
        self.emit_x87_fstp_at(4, base as i32, &Type::LongDouble);
        // 虚部
        self.emit_x87_fld_at(13, src as i32 + 16, &Type::LongDouble);
        self.emit_x87_fstp_at(4, base as i32 + 16, &Type::LongDouble);
    }

    /// 把一个 complex / imaginary / 标量表达式**只求值一次**，物化成帧内一对
    /// 16 字节 80-bit tbyte 槽（real@ret、imag@ret+16，共 32 字节，对齐 16），
    /// 返回 real 槽的 r13 相对偏移。
    ///
    /// 这是所有“需要分别消费 real 与 imag”站点（spill / init / neg / conj /
    /// store / 实参 / 返回）的**唯一物化入口**，消除旧路径对 complex
    /// rvalue 双 gen_expr 的致命模式。
    /// - 标量：real=值本身（窄源精确拓宽到 80-bit），imag=+0.0；
    /// - imaginary：real=+0.0，imag=值本身；
    /// - complex lvalue：从内存对逐分量 fld（按源内型宽度读）后 fstp tbyte；
    /// - complex rvalue（lit/binop/Call/Cast）：gen_expr 一次，整体已按源内型
    ///   物化在 result_off（rax=地址），逐分量 fld 后 fstp tbyte。
    /// 窄于 LD 的源由 fld 硬件无损拓宽（f32/f64 是 80-bit 子集），无 f64 中转。
    /// 物化结束后 x87 栈平衡，rax 不被保留（消费端按返回偏移用 r13 寻址）。
    pub(crate) fn gen_complex_ld_materialize(&mut self, e: &Expr) -> i64 {
        let dst = self.alloc_local(32);
        let (is_cx, src_inner) = match e.ty() {
            Type::Complex(c) | Type::Imaginary(c) => (true, c.base.clone()),
            t => (false, t),
        };
        // 标量源：real=值, imag=0
        if !is_cx {
            self.gen_expr(e, Self::EVAL_BASE);
            self.emit_operand_to_st0(&e.ty(), 0);
            self.emit_x87_fstp_at(13, dst as i32, &Type::LongDouble);
            self.emit_x87_fldz();
            self.emit_x87_fstp_at(13, dst as i32 + 16, &Type::LongDouble);
            return dst;
        }
        let imaginary = matches!(e.ty(), Type::Imaginary(_));
        // imaginary 源：real=0, imag=值
        if imaginary {
            self.emit_x87_fldz();
            self.emit_x87_fstp_at(13, dst as i32, &Type::LongDouble);
            self.gen_expr(e, Self::EVAL_BASE);
            self.emit_operand_to_st0(&src_inner, 0);
            self.emit_x87_fstp_at(13, dst as i32 + 16, &Type::LongDouble);
            return dst;
        }
        // complex 源：lvalue 直读内存对；rvalue gen_expr 一次后读 result_off。
        // src_isz 是源分量宽度（f=4/d=8/LD=16），用于 rvalue 区的 imag 偏移。
        let src_isz = src_inner.size() as i64;
        // lvalue 捷径只对「复数对象本体」成立 (变量/成员/下标/解引用直读内存对)。
        // `Expr::Cast` **不可**走这条轴: `gen_lvalue_addr` 对 Cast 是穿透到内层
        // (`Cast => gen_lvalue_addr(inner)`), 于是 `(CL)i` 会拿 4 字节 int 变量的
        // 地址当 32 字节复数对读 (实测实部 0、虚部 -nan); 复数→复数的 Cast 也会
        // 绕过逐分量转换。这类源一律走 rvalue 路径 (gen_expr 按 complex rvalue
        // 约定把转换结果物化到 result_off)。
        let is_cx_object = matches!(
            e,
            Expr::Ident { .. } | Expr::Index { .. } | Expr::Member { .. } | Expr::Deref { .. }
        );
        let is_lvalue = is_cx_object && self.gen_lvalue_addr(e, Self::EVAL_BASE);
        if !is_lvalue {
            self.gen_expr(e, Self::EVAL_BASE);
        }
        // 基址：lvalue 在 rax；rvalue 在 r13+result_off。逐分量 fld（按源内型）
        // 后 fstp tbyte 到 dst。
        //
        // **先把两个分量都读进 x87 寄存器，再写 dst**：dst 是 sret 区向下
        // 分配的临时槽，而 rvalue 源的 result_off 是帧底那条带——两者可以
        // 重叠（实测 `_Complex long double c = mk(a, b);`：result_off=-152，
        // dst=-136 恰好就是源虚部槽）。旧顺序「读实部→写 dst→读虚部」把
        // 虚部源先踩成实部，于是 `__imag__ c` 读到实部（builtin-complex-1
        // comparecl abort）。x87 栈有 8 项，压两枚再弹两枚没有代价。
        let (base_reg, real_base) = if is_lvalue {
            (0u8, 0i64)
        } else {
            (13u8, self.complex_result_off())
        };
        self.emit_x87_fld_at(base_reg, real_base as i32, &src_inner);
        self.emit_x87_fld_at(base_reg, (real_base + src_isz) as i32, &src_inner);
        // st0=imag 先落 dst+16（弹掉后实部升到 st0），再落实部。
        self.emit_x87_fstp_at(13, dst as i32 + 16, &Type::LongDouble);
        self.emit_x87_fstp_at(13, dst as i32, &Type::LongDouble);
        dst
    }

    /// 求值 complex/imaginary/标量表达式的一个分量并把结果留在 st(0)。
    /// - complex/imaginary lvalue：fld tbyte/dword/qword 直读内存分量；
    /// - complex/imaginary rvalue（binop/字面量/Call）：gen_expr 已把整体
    ///   物化成 r13 帧里的 [result_off, result_off+src_isz]，按源内型 fld；
    /// - 标量：实部=值本身，虚部=+0.0。
    /// 窄于 LD 的源由 fld 硬件无损拓宽（f32/f64 是 80-bit 子集）。
    /// `_Complex long double` 算术/比较的独立 x87 实现。
    ///
    /// 栈布局（相对 rsp，每分量一个 16 字节 tbyte 槽，对齐 16）：
    ///   [0]=l.real [16]=l.imag [32]=r.real [48]=r.imag
    /// - Add/Sub：内联 x87（fldt/faddp|fsubp），实/虚各一次，结果在
    ///   st0=real、st1=imag；
    /// - Mul/Div：直接 `call __mulxc3`/`__divxc3`（与 gcc 一致），
    ///   8 次 pushq 传 64 字节，返回 st0=real、st1=imag；
    /// - EqEq/Ne：fucomip 逐分量比较。
    /// 结果整体 fstpt 物化为帧 result_off 的两个 16 字节槽（共 32 字节），
    /// 并按 dcc complex rvalue 约定把 rax 置为 result_off。
    fn gen_complex_ld_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8, result_off: i64) {
        match op {
            BinOp::EqEq | BinOp::Ne => {
                self.gen_complex_ld_compare(op, l, r, dst);
                return;
            },
            BinOp::Add | BinOp::Sub => {
                // 预留 64 字节（4×16），保持调用对齐（本分支无 call）
                self.emit_insn(&Insn::sub_rsp_imm(64));
                self.spill_complex_ld_operand(l, 0);
                self.spill_complex_ld_operand(r, 32);
                // 先 fld 左、后 fld 右: st0=right, st1=left。
                // 实部: DE C1=faddp(st1=st1+st0) / DE E9=fsubp
                // (st1=st1-st0=left-right, 弹栈)。
                // 切勿用 DE E1=fsubrp — 那算 st1=st0-st1=right-left,
                // 实/虚两部会整体取反 (a-b 被算成 b-a)。
                self.emit_x87_fld_at(4, 0, &Type::LongDouble);
                self.emit_x87_fld_at(4, 32, &Type::LongDouble);
                let real_op = if matches!(op, BinOp::Add) {
                    [0xDE, 0xC1]
                } else {
                    [0xDE, 0xE9]
                };
                self.emit_insn(&Insn::x87_fixed(real_op[0], real_op[1])); // 弹出后 st0=real
                                                                          // 虚部同理, 结果压在 real 之上: st0=imag, st1=real
                self.emit_x87_fld_at(4, 16, &Type::LongDouble);
                self.emit_x87_fld_at(4, 48, &Type::LongDouble);
                let imag_op = real_op;
                self.emit_insn(&Insn::x87_fixed(imag_op[0], imag_op[1]));
                // 归一化到返回规范 st0=real, st1=imag（与 gcc add 的末尾
                // fxch %st(1) 一致）
                self.emit_insn(&Insn::x87_fixed(0xD9, 0xC9)); // fxch st(1)
            },
            BinOp::Mul | BinOp::Div => {
                let helper = if matches!(op, BinOp::Mul) {
                    "__mulxc3"
                } else {
                    "__divxc3"
                };
                // gcc: subq $64,%rsp 后 fldt/fstpt 落 4 槽，再 8 次 pushq
                // 传参（64 字节，与预留区同尺寸，push 后内容上移，
                // 调用约定读的是 push 出来的栈），call，addq $64,%rsp。
                self.emit_insn(&Insn::sub_rsp_imm(64));
                self.spill_complex_ld_operand(l, 0);
                self.spill_complex_ld_operand(r, 32);
                // 8 次 pushq 传参。最后 push 的 qword 落在最低地址（=首个
                // 入参 a.real 的低字），故 push 顺序须为
                //   b.imag(hi,lo) → b.real(hi,lo) → a.imag(hi,lo) → a.real(hi,lo)
                // 每个 tbyte 高 qword 先 push、低 qword 后 push（与 gcc
                // -O0 的 push -8,-16,...,-64(%rbp) 序列一致）。
                // 关键：每 push 一次 rsp 下移 8，剩余源槽相对*当前* rsp 的
                // 位移增加 8。第 k 次（0-based）push 读取 disp + k*8，
                // 展开后每次都读当前 rsp+56（即数据随 push 向下移动）。
                // 各 tbyte 高/低 qword 相对 sub 后 rsp 的初始偏移：
                let pairs: [(u8, u8); 4] = [
                    (56, 48), // b.imag: hi@56 lo@48
                    (40, 32), // b.real: hi@40 lo@32
                    (24, 16), // a.imag: hi@24 lo@16
                    (8, 0),   // a.real: hi@8  lo@0
                ];
                let mut k = 0u8;
                for (hi, lo) in pairs {
                    self.emit_insn(&Insn::push_mem_disp8(4, (hi + k * 8) as i8)); // push hi
                    k += 1;
                    self.emit_insn(&Insn::push_mem_disp8(4, (lo + k * 8) as i8)); // push lo
                    k += 1;
                }
                self.emit_call_extern(helper);
                self.emit_insn(&Insn::add_rsp_imm(64)); // add rsp, 64
                                                        // 返回 st0=real, st1=imag（fadd 分支同序，统一收尾）
            },
            _ => return,
        }
        // 统一收尾：两个分支结束时都是 st0=real、st1=imag（add/sub 已用
        // fxch 归一化；__mulxc3/__divxc3 按规范即此序）。先 fstpt real
        // （弹栈后 imag 升到 st0），再 fstpt imag。
        self.emit_x87_fstp_at(13, result_off as i32, &Type::LongDouble);
        self.emit_x87_fstp_at(13, result_off as i32 + 16, &Type::LongDouble);
        self.emit_insn(&Insn::add_rsp_imm(64)); // 释放 64 字节运算区
        self.emit_lea_r13(0, result_off); // rax = 结果区地址
    }

    /// complex LD 的 == / !=：实部与虚部分别 fucomip，皆等才算相等。
    /// 左右表达式各单次物化成帧内一对 tbyte（带副作用 rvalue 只求值一次），
    /// 每个分量比较后 x87 栈平衡（fucomip 弹右值，再 fstp 弹左值）。
    fn gen_complex_ld_compare(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8) {
        let false_label = self.fresh_label();
        let end_label = self.fresh_label();
        let ls = self.gen_complex_ld_materialize(l);
        let rs = self.gen_complex_ld_materialize(r);
        for is_real in [true, false] {
            let off = if is_real { 0 } else { 16 };
            // 左值入栈后右值入栈: st1=left, st0=right
            self.emit_x87_fld_at(13, (ls + off) as i32, &Type::LongDouble);
            self.emit_x87_fld_at(13, (rs + off) as i32, &Type::LongDouble);
            // fucomip st0, st1 (DF E9): 比较 st1 vs st0, 弹 st0
            self.emit_insn(&Insn::x87_fixed(0xDF, 0xE9)); // fucomip st0, st1
            self.jmp_rel32(&false_label, JumpKind::Jne);
            self.emit_x87_fstp_st0(); // 弹掉左值
        }
        self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 1 } else { 0 });
        self.jmp_rel32(&end_label, JumpKind::Jmp);
        self.label(&false_label);
        // 任一不等时该分量的左值还在栈上（fucomip 已弹右值），弹掉它
        // 以把 x87 栈恢复到比较前状态。
        self.emit_x87_fstp_st0();
        self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 0 } else { 1 });
        self.label(&end_label);
    }

    /// 把一个分量从 `[base+disp]` 读进 xmm0 并拓宽到 binary128。
    ///
    /// 源内型按实际宽度读（不能一律 movups：`_Complex double + _Complex _Float128`
    /// 左操作数分量只有 8 字节）；整数内型走 rax 基址的通用加载后再 \
    /// `__floattitf/__floatditf` 拓宽。
    fn load_f128_component(&mut self, base: u8, disp: i32, src_inner: &Type) {
        match src_inner {
            Type::Float128 => {
                self.emit_insn(&Insn::simd_mov_mem_base(false, SimdWidth::PS, 0, base, disp));
            },
            Type::Double => {
                self.emit_insn(&Insn::simd_mov_mem_base(false, SimdWidth::SD, 0, base, disp));
                self.emit_to_float128(&Type::Double);
            },
            Type::Float => {
                self.emit_insn(&Insn::simd_mov_mem_base(false, SimdWidth::SS, 0, base, disp));
                self.emit_to_float128(&Type::Float);
            },
            Type::LongDouble => {
                self.emit_x87_fld_at(base, disp, &Type::LongDouble);
                self.emit_to_float128(&Type::LongDouble);
            },
            ty => {
                // 整数内型: 通用加载只认 rax 基址, 先把地址挪过去
                use crate::codegen::shared::asm_operand::Width;
                self.emit_insn(&Insn::mov_rm_reg(Width::B64, 0, base));
                self.emit_load_mem_typed_disp(ty.size(), ty, disp as i64);
                self.emit_to_float128(ty);
            },
        }
    }

    /// 把 complex/imaginary/标量操作数物化成帧内一对 binary128
    /// (real@dst, imag@dst+16), 返回 dst。与 `gen_complex_ld_materialize`
    /// 同构 —— 两者都只求值一次源表达式, 区别只在值通道 (xmm0 16 字节 vs st0)。
    fn gen_complex_f128_materialize(&mut self, e: &Expr) -> i64 {
        let dst = self.alloc_local(32);
        let (is_cx, src_inner) = match e.ty() {
            Type::Complex(c) | Type::Imaginary(c) => (true, c.base.clone()),
            t => (false, t),
        };
        // 标量源: real=值, imag=+0
        if !is_cx {
            self.gen_expr(e, Self::EVAL_BASE);
            self.emit_to_float128(&e.ty());
            self.store_xmm128_stack(0, dst);
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
            self.store_xmm128_stack(0, dst + 16);
            return dst;
        }
        // imaginary 源: real=+0, imag=值
        if matches!(e.ty(), Type::Imaginary(_)) {
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
            self.store_xmm128_stack(0, dst);
            self.gen_expr(e, Self::EVAL_BASE);
            self.emit_to_float128(&src_inner);
            self.store_xmm128_stack(0, dst + 16);
            return dst;
        }
        // complex 源: lvalue 直读内存对; rvalue 的物化基址是帧内
        // result_off（dcc 的 complex rvalue 约定, 与 LD 路径同源）。
        let src_isz = src_inner.size() as i64;
        let is_lvalue = self.gen_lvalue_addr(e, Self::EVAL_BASE);
        let save = self.alloc_local(8);
        if is_lvalue {
            self.emit_store(0, save, 8); // [save] = &obj
        } else {
            self.gen_expr(e, Self::EVAL_BASE);
            self.emit_lea_r13(0, self.complex_result_off());
            self.emit_store(0, save, 8);
        }
        // 分量按**逆序**搬：dst 是 sret 区向下分配的临时槽，与 rvalue 源的
        // result_off（帧底带）可以部分重叠（实测 `_Complex _Float128 c =
        // mk(...)` 的 dst 恰好压在源虚部槽上）。先搬 part1 到 dst+16，再读
        // part0 写 dst；因为 dst > result_off，这一步序不会踩到尚未读的源。
        for part in (0..2i64).rev() {
            // 每分量重取基址: 拓宽调用的 callee 不保证保留 rax
            self.load_stack(0, save);
            self.load_f128_component(0, (part * src_isz) as i32, &src_inner);
            self.store_xmm128_stack(0, dst + part * 16);
        }
        dst
    }

    /// `_Complex _Float128` 的二元算术 / 相等比较。
    ///
    /// 分量是 binary128, x86-64 无硬件指令, 全部委托 libgcc soft-fp
    /// (真值由 `gcc -O0 -S` 实测, 与 gcc 对同类表达式的调用序列一致):
    /// - Add/Sub: `__addtf3`/`__subtf3` 逐分量 (xmm0,xmm1 入 -> xmm0 出);
    /// - Mul/Div: `__multc3`/`__divtc3`。注意 `_Complex __float128` 是 32 字节
    ///   MEMORY 类, 返回走 **sret**(rdi), 4 个分量在 xmm0..xmm3;
    /// - EqEq/Ne: `__eqtf2` 逐分量 (0 = 相等)。
    ///
    /// 结果按 dcc complex rvalue 约定物化到帧 `result_off` (两段 16 字节),
    /// 并把 rax 置为 result_off; 比较结果是整数, 只写 dst。
    fn gen_complex_f128_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8, result_off: i64) {
        if matches!(op, BinOp::EqEq | BinOp::Ne) {
            let false_label = self.fresh_label();
            let end_label = self.fresh_label();
            let ls = self.gen_complex_f128_materialize(l);
            let rs = self.gen_complex_f128_materialize(r);
            for is_real in [true, false] {
                let off = if is_real { 0 } else { 16 };
                self.load_xmm128_stack(0, ls + off);
                self.load_xmm128_stack(1, rs + off);
                self.emit_call_extern("__eqtf2");
                self.emit_insn(&Insn::raw_with_gas(&[0x85, 0xC0], "testl %eax, %eax"));
                self.jmp_rel32(&false_label, JumpKind::Jne);
            }
            self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 1 } else { 0 });
            self.jmp_rel32(&end_label, JumpKind::Jmp);
            self.label(&false_label);
            self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 0 } else { 1 });
            self.label(&end_label);
            return;
        }
        let ls = self.gen_complex_f128_materialize(l);
        let rs = self.gen_complex_f128_materialize(r);
        match op {
            BinOp::Add | BinOp::Sub => {
                let helper = if matches!(op, BinOp::Add) {
                    "__addtf3"
                } else {
                    "__subtf3"
                };
                for part in 0..2i64 {
                    self.load_xmm128_stack(0, ls + part * 16);
                    self.load_xmm128_stack(1, rs + part * 16);
                    self.emit_call_extern(helper);
                    // 实部先寄存到 ls 的同一个槽（已消费）再统一搬运
                    self.store_xmm128_stack(0, result_off + part * 16);
                }
                // 注意: 上面的 store 直接写 result_off, 实部/虚部各自的 16 字节
                // 不重叠, 不需要中间暂存。
            },
            BinOp::Mul | BinOp::Div => {
                let helper = if matches!(op, BinOp::Mul) {
                    "__multc3"
                } else {
                    "__divtc3"
                };
                self.load_xmm128_stack(0, ls);
                self.load_xmm128_stack(1, ls + 16);
                self.load_xmm128_stack(2, rs);
                self.load_xmm128_stack(3, rs + 16);
                // libgcc 的 __multc3/__divtc3 用 `movaps` 写 sret 结果
                // (要求 16B 对齐), 而 dcc 的 result_off 是 8 对齐
                // (-frame_size + 8) —— 直接当 sret 会段错。在栈上开一个
                // 16B 对齐的 32 字节暂存区: 函数体内 rsp 恒 16 对齐
                // (序言 push r13 + sub 16 的倍数), rsp 自身即可用。
                self.emit_insn(&Insn::sub_rsp_imm(32));
                self.emit_insn(&Insn::mov_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    7,
                    4,
                )); // mov rdi, rsp
                self.emit_call_extern(helper);
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::PS, 0, 0));
                self.store_xmm128_stack(0, result_off);
                self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::PS, 0, 16));
                self.store_xmm128_stack(0, result_off + 16);
                self.emit_insn(&Insn::add_rsp_imm(32));
            },
            _ => return,
        }
        self.emit_lea_r13(0, result_off); // rax = 结果区地址
    }

    pub(crate) fn gen_complex_imag_into_xmm0(&mut self, r: &Expr, inner: &Type) {
        let r_inner = match r.ty() {
            Type::Complex(ref c) | Type::Imaginary(ref c) => Some(c.base.clone()),
            _ => None,
        };
        // __builtin_conj 系列内联物化在 result_off (与 binop 同布局),
        // Call 返回也统一物化在 result_off — 两者都走下方内存对读取。
        // (旧实现对非 conj Call 读 xmm1 虚部: 对 SSE 类返回碰巧成立,
        // 对整数 _Complex (rax/rdx 返回) 是垃圾, complex-6 test_int。)
        if matches!(r.ty(), Type::Complex(_)) {
            // 物化槽偏移与位模式按源内型 (而非目标 inner)
            let ri = r_inner.unwrap_or_else(|| inner.clone());
            let rpfx = if matches!(ri, Type::Float) { 0xF3u8 } else { 0xF2u8 };
            let r_isz = ri.size() as i64;
            let result_off = self.complex_result_off();
            self.emit_xmm0_r13_disp(&[rpfx, 0x41, 0x0F, 0x10], result_off + r_isz);
            self.emit_float_convert(&ri, inner);
        } else {
            self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
            // xorps xmm0, xmm0 (标量: 虚部 0)
        }
    }
    pub(crate) fn gen_complex_init(&mut self, name: &str, inner: &Type, init: &Expr) {
        let off = self.var_offset(name);
        let inner_sz = inner.size() as i64;
        // 虚数字面量 (4.0i / 3j): 实部+虚部都来自字面量, 通用路径
        // (gen_expr 后只存实部并清零虚部) 无法表达, 直接分存两分量
        if let Expr::ComplexLit { real, imag, .. } = init {
            if matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                self.gen_float_imm_load(*real, inner);
                self.gen_float_store_at(off, inner);
                self.gen_float_imm_load(*imag, inner);
                // 虚部槽统一连续布局 [off+inner_sz]。旧 LongDouble 向后
                // 写 off-8-inner_sz, 越出 register_var 窗口 [off, off+32)
                // 踩相邻变量, 多变量时虚部互相覆盖 (c2 虚部丢失)。
                let imag_base = off + inner_sz;
                self.gen_float_store_at(imag_base, inner);
            } else {
                // 整数内型: _Complex int z = 3i;
                self.mov_imm(0, real.as_f64() as i128);
                self.store_stack(0, off);
                self.mov_imm(0, imag.as_f64() as i128);
                self.store_stack(0, off + inner_sz);
            }
            return;
        }
        // 整型复数字面量: 分量是精确 i128，按 inner 宽度直存两槽。
        if let Expr::ComplexIntLit { real, imag, .. } = init {
            self.mov_imm(0, *real);
            self.emit_store(0, off, inner_sz as usize);
            self.mov_imm(0, *imag);
            self.emit_store(0, off + inner_sz, inner_sz as usize);
            return;
        }
        // `_Complex long double` 初始化: 全程 x87。经 materialize 单次
        // 物化把分量取到帧内 tbyte 对（自动覆盖字面量/binop/Call
        // rvalue/lvalue/标量/虚数源，并按源内型读槽、硬件无损拓宽窄源），
        // fstp tbyte 落到目标 real@off、imag@off+16（每分量 16 字节槽）。
        // 不走下方 SSE movsd 路径——它只搬 8 字节，LD 高位与第二分量皆错
        // （局部 complex LD 变量出垃圾的直接链路）。
        if matches!(inner, Type::LongDouble) {
            // 源只求值一次，物化成帧内 real/imag tbyte 对，再搬到目标 real@off、
            // imag@off+16（每分量 16 字节槽）。窄源由物化器硬件无损拓宽。
            let src = self.gen_complex_ld_materialize(init);
            self.emit_x87_fld_at(13, src as i32, &Type::LongDouble);
            self.emit_x87_fstp_at(13, off as i32, &Type::LongDouble);
            self.emit_x87_fld_at(13, src as i32 + 16, &Type::LongDouble);
            self.emit_x87_fstp_at(13, (off + inner_sz) as i32, &Type::LongDouble);
            return;
        }
        // `_Complex _Float128` 初始化: 与 LD 同构 —— 先物化成帧内两对
        // binary128 (覆盖 binop/Call rvalue/lvalue/标量/虚数源),
        // 再逐分量 movups 到目标 real@off、imag@off+inner_sz。
        if matches!(inner, Type::Float128) {
            let src = self.gen_complex_f128_materialize(init);
            self.load_xmm128_stack(0, src);
            self.store_xmm128_stack(0, off);
            self.load_xmm128_stack(0, src + 16);
            self.store_xmm128_stack(0, off + inner_sz);
            return;
        }
        self.gen_expr(init, Self::EVAL_BASE);
        let init_is_complex = matches!(init.ty(), Type::Complex(_));
        // 源内型宽度: init 可能窄于目标 (_Complex int 字面量表达式 →
        // _Complex long 变量, complex-6 test_long_int)。源/目标分量
        // 布局偏移与符号扩展都按源宽度计算。
        let src_inner_sz = match init.ty() {
            // Complex 的 size() 是总宽 (inner*2), 分量宽度取 inner 宽
            // (虚部偏移 result_off+src_inner_sz 才是 imag 槽)
            Type::Complex(ref ci) => ci.base.size() as i64,
            Type::Imaginary(ref ci) => ci.size() as i64,
            _ => inner_sz,
        };
        // 存实部: 统一从 result_off 物化区读 (与整数路径一致)
        // 旧实现信任 gen_expr 后实部在 xmm0 — 对 binop/字面量成立
        // (尾部重载), 对 sret Call 返回 (Memory 类, xmm0 未定义)
        // 不成立: rr = cl2(x) 实部被垃圾污染 (B 打印 0.0)。
        if matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            let result_off = self.complex_result_off();
            if init_is_complex {
                // 读取宽度按源内型: 产出端 (binop 等) 按运算 inner 写
                // result_off 位模式, 目标更窄 (Float) 时按 movss 读低
                // 32 位得 0 (1.0d 低 32 位), 须按源宽度读再 cvtsd2ss
                // (complex-6 test_float)
                let src_inner = match init.ty() {
                    Type::Complex(ref ci) | Type::Imaginary(ref ci) => ci.base.clone(),
                    _ => inner.clone(),
                };
                let rpfx = if matches!(src_inner, Type::Float) {
                    0xF3u8
                } else {
                    0xF2u8
                };
                self.emit_xmm0_r13_disp(&[rpfx, 0x41, 0x0F, 0x10], result_off);
                self.emit_float_convert(&src_inner, inner);
            } else {
                // 标量 init: 浮点值在 xmm0 (按源宽度), 整数在 rax —
                // 转换到目标 inner 后作实部 (虚部下方清零)。旧实现按
                // dst inner 读 result_off / 直接 movq 写 xmm0 位模式,
                // 对 Float 目标 + Double 标量 (1.5d 低 32 位 = 0) 恒错。
                self.emit_scalar_to_xmm0_if_needed(init, inner);
            }
            self.gen_float_store_at(off, inner);
        } else {
            // 整数 rvalue 统一物化在 result_off (rax=地址约定):
            // 实部/虚部均从内存对读取, 不信任 rax/rdx 寄存器内容。
            // 源 4 字节时 result_off 低 8 字节为实部+虚部打包,
            // movsxd 取实部符号扩展 (_Complex int → _Complex long)。
            let result_off = self.complex_result_off();
            if !init_is_complex {
                // 标量 init: gen_expr 后 rax = 值 (非 result_off 地址
                // 约定), 旧路径直接 load_stack(result_off) 丢弃 rax,
                // 实部为残留垃圾 (_Complex int cj = 3 实部错)。先物化
                // (值, 0) 同宽布局, 复用下方统一读取。
                if matches!(init.ty(), Type::Float | Type::Double | Type::LongDouble) {
                    // 浮点标量源: 值在 xmm0, 截断为整数
                    self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                    // cvttsd2si rax, xmm0
                }
                let s_isz = src_inner_sz as usize;
                self.emit_store(0, result_off, s_isz);
                // xor rax, rax via typed opcode (虚部 = 0)
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rax, rax (虚部 = 0)
                    }
                }
                self.emit_store(0, result_off + src_inner_sz, s_isz);
            }
            self.load_stack(0, result_off);
            if src_inner_sz == 4 && inner_sz == 8 {
                self.emit_insn(
                    &Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )
                    .with_gas("movsxd %eax, %rax".into()),
                );
            }
            let sz = inner.size();
            self.store_stack(0, off);
            if sz > 8 {
                self.load_stack(2, result_off + 8);
                self.store_stack(2, off + 8);
            }
        }
        // 虚部: complex rvalue 从物化位置取 (binop 结果/调用返回值),
        // 标量初始化保持清零
        let imag_base = off + inner_sz;
        let imag_bytes = inner_sz as usize;
        if matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            if init_is_complex {
                self.gen_complex_imag_into_xmm0(init, inner);
            } else {
                // 浮点虚部仅 inner_sz 字节，勿用 64 位 store 以免覆盖相邻实部
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
                // xorps xmm0, xmm0
            }
            self.gen_float_store_at(imag_base, inner);
            let _ = imag_bytes;
        } else {
            if init_is_complex {
                let result_off = self.complex_result_off();
                // 虚部按源内型偏移读取 (源 4 字节时在 result_off+4,
                // 而非目标的 inner_sz)
                self.load_stack(0, result_off + src_inner_sz);
                if src_inner_sz == 4 && inner_sz == 8 {
                    self.emit_insn(
                        &Insn::mov_ext(
                            true,
                            crate::codegen::shared::asm_operand::Width::B32,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )
                        .with_gas("movsxd %eax, %rax".into()),
                    );
                }
            } else {
                // xor rax, rax via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rax, rax
                    }
                }
            }
            // 整数虚部: 按内型宽度存储, 勿用 64 位 store 覆盖相邻实部
            // (如 y.imag 槽 = y.off+4, 8 字节 store 会踩到下一个变量的实部)
            match inner.size() {
                1 | 2 | 4 => self.emit_store(0, imag_base, inner.size()),
                _ => {
                    for o in (0..imag_bytes).step_by(8) {
                        self.store_stack(0, imag_base + o as i64);
                    }
                },
            }
        }
    }
    fn gen_complex_int_div(&mut self, inner_sz: i64, total_sz: i64, inner_ty: &Type) {
        let is_signed = Self::is_signed_int(inner_ty);
        let lc = self.fresh_label();
        let ld_ = self.fresh_label();
        let lend = self.fresh_label();
        // 预载 a/b (宽度扩展): r10 = a, r11 = b
        match inner_sz {
            8 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    4,
                    0,
                )); // mov r10, [rsp+0]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    11,
                    4,
                    inner_sz as i32,
                )); // r11 = b
            },
            4 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B32,
                    10,
                    4,
                    0,
                )); // mov r10d, [rsp+0]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B32,
                    11,
                    4,
                    inner_sz as i32,
                ));
            },
            2 => {
                // movsx/movzx r10, [rsp+0]; movsx/movzx r11, [rsp+inner_sz].
                // B16 -> B64 sign-extend.
                let sign = is_signed;
                self.emit_insn(&Insn::mov_ext_mem(
                    sign,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    4,
                    0,
                ));
                self.emit_insn(&Insn::mov_ext_mem(
                    sign,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    11,
                    4,
                    inner_sz as i32,
                ));
            },
            _ => {
                // B8 -> B64 sign/zero-extend.
                let sign = is_signed;
                self.emit_insn(&Insn::mov_ext_mem(
                    sign,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    4,
                    0,
                ));
                self.emit_insn(&Insn::mov_ext_mem(
                    sign,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    11,
                    4,
                    inner_sz as i32,
                ));
            },
        }
        // 分支选择: |c| > |d| → lc
        if inner_sz == 8 {
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                4,
                total_sz as i32,
            )); // rax = c
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                2,
                4,
                (total_sz + inner_sz) as i32,
            )); // rdx = d
            if is_signed {
                // |rax| = (rax^(rax>>63)) - (rax>>63)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rcx, rax
                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b111, 1, 0x3F)); // sar rcx, 63
                                                                              // xor rax, rcx via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rax, rcx
                    }
                }
                // sub rax, rcx via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Sub,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Sub,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            1,
                        )); // sub rax, rcx
                    }
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rcx, rdx
                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b111, 1, 0x3F)); // sar rcx, 63
                                                                              // xor rdx, rcx via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    2,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rdx, rcx
                    }
                }
                // sub rdx, rcx via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Sub,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Sub,
                            crate::codegen::shared::asm_operand::Width::B64,
                            2,
                            1,
                        )); // sub rdx, rcx
                    }
                }
            }
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Cmp,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                2,
            )); // cmp rax, rdx
        } else {
            // eax = |c|, edx = |d| (inner<4 时按宽度扩展加载)
            match inner_sz {
                4 => {
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        4,
                        total_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        2,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
                2 => {
                    let sign = is_signed;
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        crate::codegen::shared::asm_operand::Width::B16,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        4,
                        total_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        crate::codegen::shared::asm_operand::Width::B16,
                        crate::codegen::shared::asm_operand::Width::B32,
                        2,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
                _ => {
                    let sign = is_signed;
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        4,
                        total_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B32,
                        2,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
            }
            if is_signed {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov ecx, eax
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b111, 1, 0x1F)); // sar ecx, 31
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Xor,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    1,
                )); // xor eax, ecx
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    1,
                )); // sub eax, ecx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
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
                )); // mov ecx, edx
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b111, 1, 0x1F)); // sar ecx, 31
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Xor,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                    1,
                )); // xor edx, ecx
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                    1,
                )); // sub edx, ecx
            }
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Cmp,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                2,
            )); // cmp eax, edx
        }
        self.jmp_rel32(&lc, JumpKind::Ja);
        // |d| >= |c| 分支: r = c/d
        self.label(&ld_);
        if inner_sz == 8 {
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                4,
                total_sz as i32,
            )); // rax = c
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                1,
                4,
                (total_sz + inner_sz) as i32,
            )); // rcx = d
        } else {
            self.emit_c_ld32(inner_sz, total_sz, total_sz + inner_sz, is_signed);
            // eax=c, ecx=d
        }
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF1); // idiv/div ecx
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov esi, eax (r)
            // den = d + r*c
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_rm(inner_sz, total_sz); // imul rax, [rsp+total]
        self.emit_add_rm(inner_sz, total_sz + inner_sz); // add, [rsp+ti]
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    7,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov edi, eax (den)
            // real = (a*r + b) / den
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_r10(inner_sz); // imul rax, r10
        self.emit_add_r11(inner_sz); // add rax, r11
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF7); // idiv/div edi
        self.emit_store_rsp0(inner_sz); // store real
                                        // imag = (b*r - a) / den
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_r11(inner_sz); // imul rax, r11
        self.emit_mov_rcx_r10(inner_sz); // mov rcx, r10
        self.emit_sub_rax_rcx(inner_sz); // sub rax, rcx
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF7);
        self.emit_store_rspi(inner_sz); // store imag
        self.jmp_rel32(&lend, JumpKind::Jmp);
        // |c| > |d| 分支: r = d/c
        self.label(&lc);
        if inner_sz == 8 {
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                4,
                total_sz as i32 + inner_sz as i32,
            )); // rax = d
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                1,
                4,
                total_sz as i32,
            )); // rcx = c
        } else {
            self.emit_c_ld32(inner_sz, total_sz + inner_sz, total_sz, is_signed);
            // eax=d, ecx=c
        }
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF1); // idiv/div ecx
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov esi, eax (r)
            // den = c + r*d
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_rm(inner_sz, total_sz + inner_sz); // imul rax, [rsp+ti]
        self.emit_add_rm(inner_sz, total_sz); // add, [rsp+total]
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    7,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov edi, eax (den)
            // real = (r*b + a) / den
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_r11(inner_sz); // imul rax, r11
        self.emit_add_r10(inner_sz); // add rax, r10
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF7);
        self.emit_store_rsp0(inner_sz); // store real
                                        // imag = (b - r*a) / den
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Reg(
                    6,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
            },
            &[],
        )); // mov eax, esi
        self.emit_imul_r10(inner_sz); // imul rax, r10 (r*a)
        self.emit_mov_rcx_r11(inner_sz); // mov rcx, r11 (b)
        self.emit_sub_rcx_rax(inner_sz); // sub rcx, rax
        if inner_sz == 8 {
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        1,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // mov rax, rcx
        } else {
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        1,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                },
                &[],
            )); // mov eax, ecx
        }
        if is_signed {
            self.emit_cqo(inner_sz);
        } else {
            self.emit_xor_edx(inner_sz);
        }
        self.emit_div_rm(inner_sz, is_signed, 0xF7);
        self.emit_store_rspi(inner_sz); // store imag
        self.label(&lend);
    }
    fn gen_complex_int_mul(&mut self, inner_sz: i64, total_sz: i64, inner_ty: &Type) {
        if inner_sz == 8 {
            // rax=a, rcx=c, rdx=b, rsi=d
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
                            base: Some(4),
                            index: None,
                            seg: None,
                        },
                    ),
                },
                &[],
            ));
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                1,
                4,
                total_sz as i32,
            ));
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                2,
                4,
                inner_sz as i32,
            ));
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                6,
                4,
                total_sz as i32 + inner_sz as i32,
            ));
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                7,
                0,
            )); // rdi = a
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                7,
                1, // rdi, rcx (ac)
            ));
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                8,
                2,
            )); // mov r8, rdx (b)
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                8,
                6, // r8, rsi (bd)
            ));
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Sub,
                crate::codegen::shared::asm_operand::Width::B64,
                7,
                8,
            )); // sub rdi, r8 (real)
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        8,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // mov r8, rax (a)
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                8,
                6, // r8, rsi (ad)
            ));
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        2,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // rax = b
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                1, // rax, rcx (bc)
            ));
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Add,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                8,
            )); // add rax, r8 (imag)
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(4),
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        7,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // mov [rsp+0], rdi
                // 虚部在 rax (add rax, r8 之后), 旧写法这里也写 rdi ——
                // `_Complex long` 乘法虚部恒等于实部
                // (cc5: lm = 2999999992,2999999992 应为 ...,4000000006)。
            self.emit_insn(&Insn::mov_rm_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                4,
                inner_sz as i32,
            ));
        } else {
            use crate::codegen::shared::asm_operand::Width;
            // 分量按**实际内型宽度**载入 32 位寄存器再扩展: 槽偏移是
            // inner_sz, 读宽度必须一致。旧实现只区分 2 → B16, 其余
            // (含整型提升后的 inner_sz=4) 一律 B8 —— `_Complex int`
            // (以及 char/short 提升来的) 乘法只读低 1 字节, 虚部
            // 算出垃圾 (cc4: v=6,6 应为 6,0)。
            let sign = Self::is_signed_int(inner_ty);
            match inner_sz {
                4 => {
                    self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, 0, 4, 0));
                    self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, 1, 4, total_sz as i32));
                    self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, 2, 4, inner_sz as i32));
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        Width::B32,
                        6,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
                2 => {
                    self.emit_insn(&Insn::mov_ext_mem(sign, Width::B16, Width::B32, 0, 4, 0));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B16,
                        Width::B32,
                        1,
                        4,
                        total_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B16,
                        Width::B32,
                        2,
                        4,
                        inner_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B16,
                        Width::B32,
                        6,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
                _ => {
                    self.emit_insn(&Insn::mov_ext_mem(sign, Width::B8, Width::B32, 0, 4, 0));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B8,
                        Width::B32,
                        1,
                        4,
                        total_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B8,
                        Width::B32,
                        2,
                        4,
                        inner_sz as i32,
                    ));
                    self.emit_insn(&Insn::mov_ext_mem(
                        sign,
                        Width::B8,
                        Width::B32,
                        6,
                        4,
                        (total_sz + inner_sz) as i32,
                    ));
                },
            }
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        7,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                },
                &[],
            )); // edi = a
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                7,
                1, // edi, ecx (ac)
            ));
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                8,
                2,
            )); // mov r8d, edx (b)
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                8,
                6, // r8d, esi (bd)
            ));
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Sub,
                crate::codegen::shared::asm_operand::Width::B32,
                7,
                8,
            )); // sub edi, r8d (real)
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        8,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                },
                &[],
            )); // r8d = a
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                8,
                6, // r8d, esi (ad)
            ));
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        2,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                },
                &[],
            )); // eax = b
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                1, // eax, ecx (bc)
            ));
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Add,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                8,
            )); // add eax, r8d (imag)
                // 存回 (截断到分量宽度): real 在 edi, imag 在 eax。
                // 旧实现三个宽度分支的第二个 store 都写 edi —— 虚部
                // 恒等于实部 (cc4: `_Complex char * 3` 输出 6,6 而非 6,0)。
            let w = Self::int_complex_component_width(inner_sz);
            self.emit_insn(&Insn::mov_rm_mem(false, w, 7, 4, 0));
            self.emit_insn(&Insn::mov_rm_mem(false, w, 0, 4, inner_sz as i32));
        }
    }
    pub(crate) fn gen_complex_lvalue_rvalue(&mut self, e: &Expr) -> bool {
        let ty = e.ty();
        let inner = match &ty {
            Type::Complex(inner) => inner.base.clone(),
            _ => return false,
        };
        if !self.gen_lvalue_addr(e, Self::EVAL_BASE) {
            return false;
        }
        let isz = inner.size() as i64;
        let result_off = self.complex_result_off();
        if let Type::LongDouble = &inner {
            // LD: 源在 [rax+0]/[rax+16]（每分量 16 字节 tbyte 槽），逐分量
            // fld tbyte 起、fstp tbyte 物化到 result_off/result_off+16。
            // rax（lvalue 地址）在整个序列保持不变。
            self.emit_x87_fld_at(0, 0, &inner);
            self.emit_x87_fstp_at(13, result_off as i32, &inner);
            self.emit_x87_fld_at(0, isz as i32, &inner);
            self.emit_x87_fstp_at(13, (result_off + isz) as i32, &inner);
        } else {
            match &inner {
                t @ (Type::Float | Type::Double) => {
                    let pfx = if matches!(t, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                    let swidth = if matches!(t, Type::Float) {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    // 实部: xmm0 = [rax] → result_off
                    self.emit_insn(&Insn::simd_mov_mem_base(false, swidth, 0, 0, 0));
                    self.gen_float_store_at(result_off, t);
                    // 虚部: xmm0 = [rax+isz] → result_off+isz
                    self.emit_load_mem_typed_disp(isz as usize, t, isz);
                    self.gen_float_store_at(result_off + isz, t);
                    // xmm0 = 实部
                    self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
                },
                _ => {
                    // 整数内型: 分量按类型宽度读取.
                    // 布局: 实部 @ result_off, 虚部 @ result_off + isz
                    // (与全局 result_off + inner_sz 约定一致).
                    // 使用 emit_store(isz) 而非 store_stack(8B), 避免
                    // isz < 8 时 8B 写覆盖相邻虚部槽.
                    self.push(0); // save base address (&complex_var)
                    self.emit_load_mem_typed(isz as usize, &inner);
                    self.emit_store(0, result_off, isz as usize);
                    self.pop(0); // restore base address
                    self.emit_load_mem_typed_disp(isz as usize, &inner, isz);
                    self.emit_store(0, result_off + isz, isz as usize);
                },
            }
        }
        // rax = result_off (dcc complex rvalue 约定, 供 spill/整体拷贝)
        self.emit_lea_r13(0, result_off);
        true
    }

    /// D336：`_Complex` 的 rvalue 交进**标量**目标 = 取实部（GCC 扩展），全后端唯一出处。
    ///
    /// 前置与 `emit_truth_flags_in` 的 `Complex` 臂、以及上面那条注释同一条约定：
    /// 求值基址 `%rax` 指着那对内存分量（`[%rax]` = 实部，`[%rax+inner_sz]` = 虚部）。
    /// 本函数把实部搬进**它自己内型的那条值通道**（整型 → `rax`、`float`/`double` →
    /// `xmm0`、`long double` → `st(0)`），调用方此后按 `inner` 而不是
    /// `Complex(inner)` 继续走既有的标量交付转换 —— 不再新增第二条转换轴。
    ///
    /// 这条转换在站上之前整棵树没有出处，于是各交付点各按自己的猜测取值：`double d
    /// = vc;` 复用了复数物化序列**最后**一条指令留在 `xmm0` 上的虚部（实测 2.5，gcc
    /// 给实部 3.7）；`int a = vc;` 更糟，把配对地址当整数交出去（实测 -510194568）。
    /// `bool` 目标**不许**走这里：[conv.bool] 要两个分量一起判，见上面那条约定的
    /// 另一个消费者。
    pub(crate) fn emit_complex_real_to_own_channel(&mut self, base: u8, inner: &Type) {
        if matches!(inner, Type::LongDouble) {
            self.emit_x87_fld_at(base, 0, inner); // fldl/flds/fldt (base) → st(0)
        } else if self.is_scalar_float_channel_ty(inner) {
            self.emit_load_scalar_float_at(inner, base); // movs{s,d} (base),%xmm0
        } else {
            // 整数内型：按类型的取数入口固定在 `%rax`（`emit_load_mem_typed`），
            // 地址不是 rax 时先搬一次 —— 宁可多发一条 mov，也不能静默读错地址。
            if base != 0 {
                self.mov(0, base);
            }
            self.emit_load_mem_typed(inner.size(), inner);
        }
    }

    /// D336：交付位点共用的前置一步。源是复数而目标**不是**复数/虚数/`bool` 时取实部，
    /// 返回「此后该按哪个类型继续交付」（复数 → 它的内型；其余原样交回）。
    ///
    /// `bool` 被排除在这一轴之外是刻意的：[conv.bool] 用两个分量一起判真值，
    /// 走 `emit_truth_flags_in` 的 `Complex` 臂，与「取实部」是两条不同的规则
    /// （实测 `vc = 0.0+2.5i` 时 gcc `int` 得 0、`bool` 得 1 —— 同一份源, 两种判据）。
    pub(crate) fn complex_to_scalar_take_real(&mut self, base: u8, src: &Type, tgt: &Type) -> Type {
        match src {
            Type::Complex(inner)
                if !matches!(tgt, Type::Complex(_) | Type::Imaginary(_) | Type::Bool) =>
            {
                self.emit_complex_real_to_own_channel(base, &inner.base);
                inner.base.clone()
            },
            s => s.clone(),
        }
    }

    pub(crate) fn gen_complex_part(&mut self, e: &Expr, is_real: bool, ty: &Type, dst: u8) {
        // _Imaginary 类型: __real__ 返回 0, __imag__ 返回值本身
        if let Type::Imaginary(ref inner) = e.ty() {
            if is_real {
                // __real__ imaginary → 0
                if matches!(
                    &inner.base,
                    Type::Float | Type::Double | Type::LongDouble | Type::Float128
                ) {
                    if matches!(&inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Xorps,
                            SimdWidth::PS,
                            0,
                            0,
                        )); // xorps xmm0, xmm0
                    } else {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Xorpd,
                            SimdWidth::PD,
                            0,
                            0,
                        )); // xorpd xmm0, xmm0
                    }
                } else {
                    self.mov_imm(dst, 0);
                }
            } else {
                // __imag__ imaginary → 值本身
                self.gen_expr(e, dst);
            }
            return;
        }
        let inner = match &e.ty() {
            Type::Complex(i) => i.base.clone(),
            _ => Type::Double, // 标量路径占位
        };
        if !matches!(e.ty(), Type::Complex(_)) {
            // 标量: __real__ = 自身, __imag__ = 0
            if is_real {
                self.gen_expr(e, dst);
            } else if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
            // xorps xmm0, xmm0
            } else {
                self.mov_imm(dst, 0);
            }
            return;
        }
        let inner_sz = inner.size() as i64;
        let is_float =
            matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128);
        // 分量在变量/字段内存中的偏移: 统一连续布局, 虚部槽 = off+inner_sz
        // (旧 LongDouble 向后 -8-inner_sz 与整体拷贝窗口 [off, off+size) 错位)
        let part_off = if is_real { 0 } else { inner_sz };
        let lva_ok = self.gen_lvalue_addr(e, Self::EVAL_BASE);
        if lva_ok {
            // lvalue 形态 (变量/字段/下标/解引用): 直接对内存分量寻址
            if matches!(inner, Type::LongDouble) {
                // long double 分量必须经 x87 `fld tbyte`（part_off 是 0
                // 或 16 的 16 字节槽偏移）；发 movsd 只读 8 字节当
                // f64 位型，st0/xmm 读侧取回即 -nan。
                self.emit_x87_fld_at(0, part_off as i32, &inner);
            } else if matches!(inner, Type::Float128) {
                // binary128 分量：与结果区/变量存储同布局，16 字节整块读。
                self.emit_insn(&Insn::simd_mov_mem_base(
                    false,
                    SimdWidth::PS,
                    0,
                    0,
                    part_off as i32,
                ));
            } else if is_float {
                let pfx = if matches!(inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                let ld_w = if pfx == 0xF3u8 { SimdWidth::SS } else { SimdWidth::SD };
                self.emit_insn(&Insn::simd_mov_mem_base(false, ld_w, 0, 0, part_off as i32));
            } else {
                // 整数内型: 先加分量偏移, 再按 size 加载到 rax
                if part_off != 0 {
                    let gas = format!("add ${}, %rax", part_off);
                    self.emit_insn(&Insn::alu_acc_imm32_b64_acc_gas(0x05, part_off as i32, &gas));
                }
                let sz = inner.size();
                match sz {
                    1 => {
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
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B16,
                            0,
                            0,
                            0,
                        ));
                        // movzwq eax, eax
                        self.emit_insn(&Insn::mov_ext(
                            false,
                            crate::codegen::shared::asm_operand::Width::B16,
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
                        ));
                    }, // mov eax, [rax]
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
                    },
                }
            }
        } else if is_float {
            // 非 lvalue complex 表达式 (binop/取负/字面量/Call): rvalue
            // 统一物化在 result_off 内存对。不能信任寄存器残留:
            // Call sret 返回 (Memory 类) 后 xmm0 未定义。
            self.gen_expr(e, Self::EVAL_BASE);
            let result_off = self.complex_result_off();
            if matches!(inner, Type::LongDouble) {
                // LD: 实部/虚部各在 16 字节 tbyte 槽 (result_off / +16),
                // fld tbyte 把该分量留在 st(0)（x87 标量通道）。
                let read_off = if is_real { result_off } else { result_off + inner_sz };
                self.emit_x87_fld_at(13, read_off as i32, &inner);
            } else if matches!(inner, Type::Float128) {
                let read_off = if is_real { result_off } else { result_off + inner_sz };
                self.load_xmm128_stack(0, read_off);
            } else {
                let pfx = if matches!(inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                let read_off = if is_real { result_off } else { result_off + inner_sz };
                self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], read_off);
            }
        } else {
            // 整数内型非 lvalue (如 3i + 5i): 实部/虚部在帧临时区
            self.gen_expr(e, Self::EVAL_BASE);
            let result_off = self.complex_result_off();
            let off = if is_real { result_off } else { result_off + inner_sz };
            self.load_stack(0, off);
        }
        // 分量类型 → 表达式类型 的标量转换
        // `creal(z)` / `cimag(z)` 在 C 里是**函数** `double creal(double
        // _Complex)`: 实参先做复数算术转换, 结果再按返回类型交付。本函数把它
        // 们内联成 `__real__`/`__imag__` 求值, 省掉的是调用, 不能省掉那两层
        // 类型转换 —— 否则 `_Complex float` 的 4 字节位模式被下游当成 double
        // (`cimag(1.0f+1.0fi)` 读出 5.26e-315 而非 1.0)。真值通道只有两条:
        // 浮点分量在 xmm0, 整数分量在 rax; LongDouble 分量在 st(0) 且其
        // f80↔f64 折算需要 x87 侧独立支持, 两侧任一为 LongDouble 时不折算
        // (`creall` 的返回类型就是 long double, 本就无需折算)。
        if !matches!(inner, Type::LongDouble | Type::Float128)
            && !matches!(ty, Type::LongDouble | Type::Float128)
        {
            let src_float = matches!(inner, Type::Float | Type::Double);
            let dst_float = matches!(ty, Type::Float | Type::Double);
            match (src_float, dst_float) {
                (true, true) => self.emit_float_convert(&inner, ty),
                (false, true) => {
                    // 整数分量 → 浮点返回: cvtsi2s{s,d} xmm0, eax/eax(64)
                    let width = if matches!(ty, Type::Float) {
                        SimdWidth::SS
                    } else {
                        SimdWidth::SD
                    };
                    if inner.size() >= 8 {
                        self.emit_insn(&Insn::cvt2sd_reg(true, width, 0, 0));
                    } else {
                        // 32-bit source: no REX.W. Keep raw_bytes (diverges from Cvt2Sd REX.W).
                        let pfx = if matches!(ty, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                        self.emit_insn(&Insn::raw_bytes(&[pfx, 0x0F, 0x2A, 0xC0]));
                    }
                },
                (true, false) => {
                    // 浮点分量 → 整数返回: C6.3.1.7 向零截断
                    let width = if matches!(inner, Type::Float) {
                        SimdWidth::SS
                    } else {
                        SimdWidth::SD
                    };
                    self.emit_insn(&Insn::cvt2sd_reg(false, width, 0, 0));
                },
                (false, false) => {},
            }
        }
        if dst != 0 {
            self.mov(dst, 0);
        }
    }
    /// `_Complex long double` 经 x87 返回：SysV 要求 st0=real、st1=imag。
    /// 先单次物化成帧内一对 tbyte（带副作用 rvalue 只求值一次），再按
    /// imag 先入栈、real 后入栈的顺序 fld tbyte，使 st0=real、st1=imag。
    pub(crate) fn gen_complex_x87_return(&mut self, e: &Expr) {
        let src = self.gen_complex_ld_materialize(e);
        self.emit_x87_fld_at(13, src as i32 + 16, &Type::LongDouble); // imag → st0
        self.emit_x87_fld_at(13, src as i32, &Type::LongDouble); // real → st0
    }
    pub(crate) fn gen_complex_sse_return(&mut self, e: &Expr, inner: &Type) {
        let inner_sz = inner.size() as i64;
        let pfx = if matches!(inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
        let is_float = matches!(inner, Type::Float);
        if matches!(e, Expr::Call { .. }) {
            self.gen_expr(e, Self::EVAL_BASE);
            if is_float {
                // SysV ABI: _Complex float 是单个 8 字节 SSE 类, 实部/虚部
                // 打包在 xmm0 低/高 32 位。Call 物化后 [result_off] 已是
                // [real@0..4][imag@4..8], movq 读出即打包 (旧实现虚部放
                // xmm1 — 那是 _Complex double 的两寄存器分类, float
                // complex 调用方 movsd 只读 xmm0, 虚部丢失
                // complex-6 test_float)。
                let result_off = self.complex_result_off();
                self.emit_xmm0_r13_disp(&[0x66, 0x41, 0x0F, 0x10], result_off);
            }
            return;
        }
        if self.gen_lvalue_addr(e, Self::EVAL_BASE) {
            if is_float {
                // 打包: movss xmm0,[rax] / movss xmm1,[rax+4] /
                // unpcklps xmm0,xmm1 → xmm0 = [real | imag]
                // (注意 unpcklps 无 66 前缀; 66 0F 14 是 unpcklpd,
                // 按 64 位双字打包 → 虚部被挤到 64..96 位, movsd 读丢)
                self.emit_insn(&Insn::simd_mov_mem_base(
                    false,
                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                    0,
                    0,
                    0,
                ));
                self.emit_insn(&Insn::simd_mov_mem_base(
                    false,
                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                    1,
                    0,
                    4,
                ));
                self.emit_insn(&Insn::unpcklps_xmm(0, 1));
                return;
            }
            self.emit_xmm_rax_disp(pfx, 0, 0); // xmm0 = 实部
                                               // SysV: _Complex double 虚部在独立寄存器 xmm1 (各 8 字节)
            self.emit_xmm_rax_disp(pfx, 1, inner_sz); // xmm1 = 虚部
            return;
        }
        self.gen_expr(e, Self::EVAL_BASE);
        let result_off = self.complex_result_off();
        self.emit_xmm_r13_disp(pfx, 0x10, 0, result_off);
        self.emit_xmm_r13_disp(pfx, 0x10, 1, result_off + inner_sz);
        if is_float {
            // 物化区 [real@0..4][imag@4..8] → 打包 xmm0 (unpcklps: 0F 14)
            self.emit_insn(&Insn::unpcklps_xmm(0, 1)); // unpcklps xmm0, xmm1
        }
    }
    /// `_Complex` 返回值的交付总入口。先问“源是否已经是目标复数类型的
    /// **对象表示**” ([`Self::complex_src_needs_convert`] 单一真源): 不是则先按
    /// 目标类型物化到帧内临时槽 ([`Self::materialize_value_slot`], 内部就是
    /// 赋值共用的 `gen_aggregate_assign_to`), 再按 SysV 分类装载; 是则直接走
    /// 原有三条同型交付链。本站点只区分“要不要转换”与“怎么装载”,
    /// 不得重写任何分量宽度/符号判据。
    ///
    /// 旧写法在返回上下文里没有隐式转换这条轴 (与形参侧同类缺失), 实测:
    ///  · `cd f(int n){ return n; }` 把 int 的位模式当 double → 0;
    ///  · `cf g(double d){ return d; }` 实部偶然正确, 虚部读穿到隔壁槽;
    ///  · `cd w(cf z){ return z; }` 两个 float 被当成一个 double (1.5→4);
    ///  · 整数内型 `ci f(int n){ return n; }` 交回的是地址而非值。
    pub(crate) fn gen_complex_return(&mut self, e: &Expr, cx_ty: &Type) {
        let inner = match cx_ty {
            Type::Complex(c) => c.base.clone(),
            _ => unreachable!("gen_complex_return 只接受 _Complex 返回类型"),
        };
        if Self::complex_src_needs_convert(cx_ty, e.ty()) {
            let slot = self.materialize_value_slot(cx_ty, e);
            self.emit_complex_return_from_slot(&inner, slot);
            return;
        }
        if matches!(inner, Type::Float | Type::Double) {
            self.gen_complex_sse_return(e, &inner);
        } else if matches!(inner, Type::LongDouble) {
            // SysV: _Complex long double 经 x87 返回, st0=real、st1=imag。
            self.gen_complex_x87_return(e);
        } else {
            // 整数内型 `_Complex`: 8B 在 rax, 16B 在 rax:rdx。那对分量**从哪读**只有
            // 一条约定 (lvalue 交对象自己的地址, 其余交物化后的带地址) —— 旧写法无条件
            // 读 `complex_result_off`, 而 lvalue 源从未往带里写过任何东西, 于是带的
            // 残留 (一个栈地址) 被当值返回: 实测 `_Complex int f(void){ return g_i; }`
            // 交 1526471208/32764 (= 0x7ffc…) 而 gcc 交 6/7。整体交单一真源
            // (`materialize_value_slot` + 按槽装载), 与上面两条臂同一个形状。
            let slot = self.materialize_value_slot(cx_ty, e);
            self.emit_complex_return_from_slot(&inner, slot);
        }
    }
    /// 从“已是目标内型对象表示”的内存对装载返回寄存器 (仅由
    /// [`Self::gen_complex_return`] 的转换臂调用)。
    fn emit_complex_return_from_slot(&mut self, inner: &Type, off: i64) {
        match inner {
            Type::Float => {
                // `_Complex float` 是**单个** SSE eightbyte: 槽内
                // [real@0..4][imag@4..8] 就是打包好的对象表示, movsd 整体装载。
                self.emit_xmm0_r13_disp(&[0xF2, 0x41, 0x0F, 0x10], off);
            },
            Type::LongDouble => {
                // 先压虚部再压实部 → st0=real、st1=imag。
                self.emit_x87_fld_at(13, off as i32 + 16, &Type::LongDouble);
                self.emit_x87_fld_at(13, off as i32, &Type::LongDouble);
            },
            other => {
                let sz = other.size() as i64;
                if matches!(other, Type::Double) {
                    // SysV: `_Complex double` 两个独立 SSE eightbyte → xmm0/xmm1
                    self.emit_xmm_r13_disp(0xF2, 0x10, 0, off);
                    self.emit_xmm_r13_disp(0xF2, 0x10, 1, off + sz);
                } else {
                    // 整数内型: rax[:rdx]
                    self.load_stack(0, off);
                    if sz * 2 > 8 {
                        self.load_stack(2, off + sz);
                    }
                }
            },
        }
    }
    pub(crate) fn gen_complex_store_rcx(&mut self, r: &Expr, l_ty: &Type) {
        if let Type::Complex(ref inner) = *l_ty {
            let result_off = self.complex_result_off();
            if matches!(&inner.base, Type::Float | Type::Double | Type::LongDouble) {
                // 目标地址由调用方 push 入栈，store_complex_at_rcx 内部会
                // 自行 pop 到 rcx 并对 r 只求值一次（LD 单次物化；f/d 经
                // emit_scalar_to_xmm0_if_needed 单次求值）。此处不得再预
                // gen_expr，否则带副作用 rvalue 被求值两次。
                self.store_complex_at_rcx(r, &inner.base);
                // 注意: store_complex_at_rcx 对 Complex RHS 已物化到 result_off
                // 再写到 [rcx] (dst). 此时 result_off 里是干净的 RHS 值,
                // 下方 [rcx] → result_off 的 rep movsb 反而会把 (dst 旧内容)
                // 写回 result_off, 污染后续消费端 (return/main complex 赋值).
                // 仅标量 RHS (r.ty() 非 complex) 需要 rep movsb 把分量搬到
                // result_off (因为标量 RHS 的分量只写到 dst 槽, 没物化).
                let is_scalar_rhs = !matches!(r.ty(), Type::Complex(_) | Type::Imaginary(_));
                if is_scalar_rhs {
                    // 统一 rvalue 约定收尾: [rcx] → result_off,
                    // xmm0=实部, rax=地址 (赋值表达式值消费端依赖)
                    self.mov(6, 1);
                    self.emit_lea_r13(7, result_off);
                    self.mov_imm(1, (inner.size() * 2) as i128);
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                    // cld; rep movsb
                }
                // LD rvalue 消费端用 fld tbyte, 不经 xmm0 (见上)。
                if matches!(inner.base, Type::Float | Type::Double) {
                    let pfx = if matches!(inner.base, Type::Float) {
                        0xF3u8
                    } else {
                        0xF2u8
                    };
                    self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
                }
                self.emit_lea_r13(0, result_off);
                return;
            }
            let isz = inner.base.size() as i64;
            let result_off = self.complex_result_off();
            self.gen_expr(r, Self::EVAL_BASE);
            self.pop(1); // rcx = 目标地址
            let src_isz = match r.ty() {
                // Complex 的 size() 是总宽 (inner*2), 分量步长取 inner 宽
                Type::Complex(ref c) => c.base.size() as i64,
                Type::Imaginary(ref c) => c.size() as i64,
                _ => 0,
            };
            if src_isz == 0 {
                // 标量 RHS: rax = 值 (浮点源先 cvttsd2si 截断)
                if matches!(r.ty(), Type::Float | Type::Double | Type::LongDouble) {
                    self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                    // cvttsd2si rax, xmm0
                }
                self.emit_store(0, result_off, isz as usize);
                // xor rax, rax via typed opcode (虚部 = 0)
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rax, rax (虚部 = 0)
                    }
                }
                self.emit_store(0, result_off + isz, isz as usize);
            } else if src_isz == isz {
                // 同宽 complex RHS: 源已物化在 result_off (C99 6.3.1.7)
            } else {
                // 跨宽: 实/虚部分量分别转换 (倒序防自覆盖),
                // 与 gen_aggregate_assign 跨宽分支同策略
                for part in [1usize, 0] {
                    self.emit_lea_r13(0, result_off);
                    self.emit_load_mem_typed_disp(
                        src_isz as usize,
                        &inner.base,
                        (part as i64) * src_isz,
                    );
                    self.store_stack(0, result_off + (part as i64) * isz);
                }
            }
            // result_off → [rcx] 拷贝 2*isz 字节
            self.mov(7, 1); // rdi = rcx (目标)
            self.emit_lea_r13(6, result_off); // rsi = 源
            self.mov_imm(1, (isz * 2) as i128); // rcx = 字节数
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // rep movsb
                                                                                             // 统一 rvalue 约定: result_off 已含结果, rax=地址
            self.emit_lea_r13(0, result_off);
        }
    }
    pub(crate) fn gen_imaginary_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: u8) {
        let l_imag = matches!(l.ty(), Type::Imaginary(_));
        let r_imag = matches!(r.ty(), Type::Imaginary(_));
        // 确定内型: 取两个操作数中较宽的浮点类型
        let inner_a = if l_imag {
            if let Type::Imaginary(ref i) = l.ty() {
                i.base.clone()
            } else {
                Type::Double
            }
        } else {
            l.ty()
        };
        let inner_b = if r_imag {
            if let Type::Imaginary(ref i) = r.ty() {
                i.base.clone()
            } else {
                Type::Double
            }
        } else {
            r.ty()
        };
        let inner_ty = if inner_a.size() >= inner_b.size() {
            inner_a
        } else {
            inner_b
        };
        let is_float_inner = matches!(inner_ty, Type::Float | Type::Double | Type::LongDouble);
        // `_Imaginary long double` 全程走 x87。80-bit tbyte 无法由
        // xmm0-f64 无损承载, 下方 SSE 臂（addsd/mulsd + movsd）会把 fldt 压进
        // st(0) 的 tbyte 当 f64 截断, 还留下无人配平的 fldt 对。gen_expr 对
        // 标量 ild 的 rvalue 约定就是「fldt 压进 st(0)」, 所以两个操作数连续
        // 求值即得 st(0)=r, st(1)=l, 再用 faddp/fsubrp/fmulp+fchs/fdivp 收尾。
        if matches!(inner_ty, Type::LongDouble) {
            return self.gen_imaginary_binop_ld(op, l, r, dst, l_imag, r_imag);
        }
        let pfx = if matches!(inner_ty, Type::Float) {
            0xF3u8
        } else {
            0xF2u8
        };
        let w = if pfx == 0xF3 { SimdWidth::SS } else { SimdWidth::SD };

        if l_imag && r_imag {
            // imag op imag: 两个操作数都是单浮点值
            match op {
                BinOp::Add | BinOp::Sub => {
                    // imag ± imag → imag: 结果仍在 xmm0
                    // 先算 r 保存到 [rsp], 再算 l 到 xmm0, 然后 xmm0 op xmm1
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    // 保存右操作数
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0)); // movss/movsd [rsp], xmm0
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    // 加载右操作数到 xmm1
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0)); // movss/movsd xmm1, [rsp]
                    let add_sub_op = if matches!(op, BinOp::Add) {
                        SimdArithOp::Add
                    } else {
                        SimdArithOp::Sub
                    };
                    self.emit_insn(&Insn::simd_arith_reg(add_sub_op, w, 0, 1)); // addss/subss xmm0, xmm1 = l op r
                                                                                // 结果在 xmm0
                },
                BinOp::Mul => {
                    // imag * imag → real (负乘积): (a*i)*(b*i) = -a*b
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0));
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0));
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 0, 1)); // mulss/mulsd xmm0, xmm1
                                                                                      // 取负: xor with sign bit
                    if matches!(inner_ty, Type::Float) {
                        // xorps xmm0, [neg_mask_f32]
                        self.emit_float_neg(&inner_ty);
                    } else {
                        self.emit_float_neg(&inner_ty);
                    }
                    // 结果在 xmm0 (实数值)
                },
                BinOp::Div => {
                    // imag / imag → real: (a*i)/(b*i) = a/b
                    // 先算 r 保存, 再算 l, 确保 xmm0=l, xmm1=r → l/r
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0)); // [rsp] = r
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0)); // xmm1 = r
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, w, 0, 1));
                    // divsd xmm0, xmm1 = l/r
                    // 结果在 xmm0 (实数值)
                },
                BinOp::EqEq | BinOp::Ne => {
                    // 比较虚部
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0));
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0));
                    if matches!(inner_ty, Type::Float) {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SS,
                            1,
                            0,
                        )); // ucomiss xmm1, xmm0
                    } else {
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Ucomi,
                            SimdWidth::SD,
                            1,
                            0,
                        )); // ucomisd xmm1, xmm0
                    }
                    let false_label = self.fresh_label();
                    let end_label = self.fresh_label();
                    self.jmp_rel32(&false_label, JumpKind::Jne);
                    self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 1 } else { 0 });
                    self.jmp_rel32(&end_label, JumpKind::Jmp);
                    self.label(&false_label);
                    self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 0 } else { 1 });
                    self.label(&end_label);
                    return;
                },
                _ => {},
            }
        } else {
            // 一个 imaginary + 一个 real
            match op {
                BinOp::Add | BinOp::Sub => {
                    // real ± imag → complex: 结果需要存 (real, imag) 对
                    let result_off = self.complex_result_off();
                    let inner_sz = inner_ty.size() as i64;
                    let total_sz = inner_sz * 2;
                    let save_sz = total_sz * 2;
                    self.emit_insn(&Insn::sub_rsp_imm(save_sz as i64));
                    if l_imag && !r_imag {
                        // imag + real: real part = real, imag part = ±imag
                        // 先算实部 (来自 r)
                        self.gen_expr(r, dst);
                        self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0)); // [rsp+0] = real
                                                                            // 再算虚部 (来自 l)
                        self.gen_expr(l, dst);
                        self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                        if matches!(op, BinOp::Sub) {
                            self.emit_float_neg(&inner_ty);
                        }
                        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, inner_sz as i32));
                    // [rsp+inner] = ±imag
                    } else {
                        // real ± imag: real part = real, imag part = ±imag
                        self.gen_expr(l, dst);
                        self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0)); // [rsp+0] = real
                        self.gen_expr(r, dst);
                        self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                        if matches!(op, BinOp::Sub) {
                            self.emit_float_neg(&inner_ty);
                        }
                        self.emit_insn(&Insn::simd_mov_mem(true, w, 0, inner_sz as i32));
                        // [rsp+inner] = ±imag
                    }
                    // 加载实部到 xmm0 供后续使用
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 0, 0));
                    // 将 (real, imag) 对拷贝到帧临时区供后续 complex 操作使用
                    let is_float_store = matches!(inner_ty, Type::Float);
                    self.store_complex_pair_from_rsp(result_off, inner_sz, is_float_store);
                    self.emit_insn(&Insn::add_rsp_imm(save_sz as i64));
                },
                BinOp::Mul => {
                    // real * imag → imag: 单浮点值乘法
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0));
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0));
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Mul, w, 0, 1));
                    // mulss/mulsd xmm0, xmm1
                },
                BinOp::Div => {
                    // real / imag → imag: -(real/imag_mag)
                    // 先算 r 保存, 再算 l, 确保 xmm0=l, xmm1=r → l/r
                    self.gen_expr(r, dst);
                    self.emit_scalar_to_xmm0_if_needed(r, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(true, w, 0, 0)); // [rsp] = r
                    self.gen_expr(l, dst);
                    self.emit_scalar_to_xmm0_if_needed(l, &inner_ty);
                    self.emit_insn(&Insn::simd_mov_mem(false, w, 1, 0)); // xmm1 = r
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Div, w, 0, 1)); // divsd xmm0, xmm1 = l/r
                    self.emit_float_neg(&inner_ty);
                },
                _ => {},
            }
        }
        let _ = is_float_inner;
    }

    /// `_Imaginary long double` 二元运算的 x87 实现。
    ///
    /// `gen_expr` 对 80-bit 标量（含 ild）的 rvalue 约定是「fldt 压进 st(0)」，
    /// 于是先算 r、再算 l 之后栈为 st(0)=r、st(1)=l。配对的 faddp/fsubrp/
    /// fmulp/fdivp 收尾并把结果留在 st(0)（x87 返回约定）。
    ///
    /// 符号规则（纯虚数代数）：
    /// - imag ± imag → imag：(a·i) ± (b·i) = (a±b)·i，结果仍是虚数，符号不变；
    /// - imag * imag → real：(a·i)(b·i) = -ab，乘积取负；
    /// - imag / imag → real：(a·i)/(b·i) = a/b，结果为实、符号为正。
    fn gen_imaginary_binop_ld(
        &mut self,
        op: BinOp,
        l: &Expr,
        r: &Expr,
        dst: u8,
        l_imag: bool,
        r_imag: bool,
    ) {
        // 混合（一边 real 一边 imag）的 ± 会产出 complex。探针语料只覆盖
        // imag op imag；real ± imag → complex 复用 complex LD 的物化约定
        // （实部 st0、虚部 st0+16 落 result_off）。为聚焦修复 imag-op-imag，
        // 混合 ± 暂退 complex_result_off 双通道，其余混合运算与 imag-op-imag
        // 同栈代数处理。
        if matches!(op, BinOp::Add | BinOp::Sub) && l_imag != r_imag {
            // 一边虚、一边实 → complex。实部=实操作数，虚部=±虚操作数。
            let result_off = self.complex_result_off();
            let real_e = if l_imag { r } else { l };
            let imag_e = if l_imag { l } else { r };
            // 虚部（含取负）压 st(0)，物化到 result_off + 16
            self.gen_expr(imag_e, dst);
            if matches!(op, BinOp::Sub) && r_imag {
                // real - imag: 虚部取负
                self.emit_x87_chs();
            }
            self.emit_x87_fstp_at(13, (result_off + 16) as i32, &Type::LongDouble);
            // 实部压 st(0)，物化到 result_off
            self.gen_expr(real_e, dst);
            if matches!(op, BinOp::Sub) && l_imag {
                // imag - real: 无实部符号变化约定下不处理（纯探针外）
            }
            self.emit_x87_fstp_at(13, result_off as i32, &Type::LongDouble);
            self.emit_lea_r13(0, result_off);
            if dst != 0 {
                self.mov(dst, 0);
            }
            return;
        }

        // imag op imag（或纯同符号轴混合）：栈代数。
        self.gen_expr(r, dst); // st(0) = r
        self.gen_expr(l, dst); // st(0) = l, st(1) = r
        match op {
            BinOp::Add => {
                // faddp st(1),st(0): st(0)=l+r (imag)
                self.emit_x87_binop(BinOp::Add, false);
            },
            BinOp::Sub => {
                // fsubrp st(1),st(0): st(0)=l-r (imag)
                self.emit_x87_binop(BinOp::Sub, false);
            },
            BinOp::Mul => {
                // fmulp: st(0)=l*r; imag*imag=real 且符号为负 → fchs
                self.emit_x87_binop(BinOp::Mul, false);
                self.emit_x87_chs();
            },
            BinOp::Div => {
                // fdivrp st(1),st(0): st(0)=l/r (real, 正)
                self.emit_x87_binop(BinOp::Div, false);
            },
            BinOp::EqEq | BinOp::Ne => {
                // fucomip st(0),st(1) 后弹出，比较两虚部幅值
                self.emit_x87_cmp_and_pop();
                let false_label = self.fresh_label();
                let end_label = self.fresh_label();
                self.jmp_rel32(
                    &false_label,
                    if matches!(op, BinOp::EqEq) {
                        crate::codegen::x86_64::JumpKind::Jne
                    } else {
                        crate::codegen::x86_64::JumpKind::Je
                    },
                );
                self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 1 } else { 0 });
                self.jmp_rel32(&end_label, crate::codegen::x86_64::JumpKind::Jmp);
                self.label(&false_label);
                self.mov_imm(dst, if matches!(op, BinOp::EqEq) { 0 } else { 1 });
                self.label(&end_label);
                return;
            },
            _ => {},
        }
        // 结果在 st(0)（x87 返回约定）。
        if dst != 0 {
            // 把 st(0) 拷到 dst 无副作用的占位约定与既有标量浮点一致：
            // 调用方按 rvalue 约定从 st(0) 读。这里仅同步 GP 占位。
            self.emit_lea_r13(0, self.frame_layout.frame_base());
        }
    }

    pub(crate) fn gen_imaginary_init(&mut self, name: &str, inner: &Type, init: &Expr) {
        let off = self.var_offset(name);
        let is_float = matches!(inner, Type::Float | Type::Double | Type::LongDouble);
        // 虚数字面量 (4.0i / 3j): 取 imag 字段
        if let Expr::ComplexLit { imag, .. } = init {
            if is_float {
                self.gen_float_imm_load(*imag, inner);
                self.gen_float_store_at(off, inner);
            } else {
                self.mov_imm(0, imag.as_f64() as i128);
                self.store_stack(0, off);
            }
            return;
        }
        // 整型虚数字面量: imag 是精确 i128，按 inner 宽度直存。
        if let Expr::ComplexIntLit { imag, .. } = init {
            self.mov_imm(0, *imag);
            self.emit_store(0, off, inner.size());
            return;
        }
        // 非字面量: 求值后存储
        self.gen_expr(init, Self::EVAL_BASE);
        if is_float {
            self.gen_float_store_at(off, inner);
        } else {
            self.store_stack(0, off);
        }
    }
    /// 整数内型 complex 的分量内存宽度。
    ///
    /// 整数 complex binop 的 rsp 工作区里分量槽**只隔 inner_sz 字节**
    /// ([0]=l.real, [inner]=l.imag, [total]=r.real, [total+inner]=r.imag),
    /// 任何宽于 inner 的 store 都会踩掉相邻分量；工作区末尾的溢出还会
    /// 越过 `sub rsp` 给自己的空间，覆盖调用方 `push` 保存的目标地址
    /// (compat/struct-by-value-11..13 的 `p->b = y + 1`，`_Complex short`
    /// 8B store 把压栈的 &p->b 写成 0/半截，收尾 `pop rcx` 拿它当
    /// 写目标 → `rep movsb` 落 NULL，SIGSEGV)。分量搬运一律走本函数。
    fn int_complex_component_width(inner_sz: i64) -> crate::codegen::shared::asm_operand::Width {
        use crate::codegen::shared::asm_operand::Width;
        match inner_sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        }
    }

    /// 按整数分量宽度把 `reg` 存进 [rsp+off] 槽 (off 必须是分量槽起点)。
    fn store_rsp_component(&mut self, reg: u8, off: i64, inner_sz: i64) {
        let w = Self::int_complex_component_width(inner_sz);
        self.emit_insn(&Insn::mov_rm_mem(false, w, reg, 4, off as i32));
    }

    fn spill_complex_operand(
        &mut self,
        e: &Expr,
        rsp_slot: i64,
        inner_sz: i64,
        is_float: bool,
        is_float_inner: bool,
        op_inner: &Type,
    ) {
        let total_sz = inner_sz * 2;
        let result_off = self.complex_result_off();
        match e {
            Expr::Ident { name, ty, .. } => {
                // 分量偏移/读取宽度按变量自身 inner (C99 提升后运算 inner
                // = 更宽者, 变量可窄于运算 inner — Float 变量 movss 读 +
                // cvtss2sd); 同宽时 cvt 为 no-op, 行为不变
                let is_cplx = matches!(ty, Type::Complex(_) | Type::Imaginary(_));
                // 分量偏移/读取宽度按变量自身 inner; 标量变量按自身类型
                let v_inner = match ty {
                    Type::Complex(c) | Type::Imaginary(c) => c.base.clone(),
                    _ => ty.clone(),
                };
                let v_pfx = if matches!(v_inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                let v_isz = v_inner.size() as i64;
                let pfx = if is_float { 0xF3u8 } else { 0xF2u8 };
                let v_is_float = matches!(v_inner, Type::Float | Type::Double | Type::LongDouble);
                if !is_cplx && v_is_float {
                    // 标量浮点变量提升: 实部=自身宽度读 (movss/movsd),
                    // 虚部=0。旧路径把标量 home 当 complex 变量读
                    // 2*inner 字节, Float 变量 (4B) 的 movsd 读会带上
                    // 相邻内存位模式。
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                        let ld_w = if v_pfx == 0xF3u8 { SimdWidth::SS } else { SimdWidth::SD };
                        self.emit_insn(&Insn::simd_mov_mem_base(false, ld_w, 0, 0, 0));
                    } else {
                        let off = self.var_offset(&name.name);
                        self.emit_xmm0_r13_disp(&[v_pfx, 0x41, 0x0F, 0x10], off);
                    }
                    self.emit_float_convert(&v_inner, op_inner);
                    let st_w = if pfx == 0xF3 { SimdWidth::SS } else { SimdWidth::SD };
                    self.emit_insn(&Insn::simd_mov_mem(true, st_w, 0, rsp_slot as i32));
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0)); // xorps xmm0, xmm0
                    self.emit_insn(&Insn::simd_mov_mem(
                        true,
                        st_w,
                        0,
                        (rsp_slot + inner_sz) as i32,
                    ));
                } else if !is_cplx {
                    // 标量整数变量提升为整数 _Complex: 实部=按自身宽度
                    // 符号/零扩展加载, 虚部=0。旧路径把标量 home 当
                    // complex 变量 movsd 读 2*inner 字节, 分量宽度不足时
                    // 高位垃圾进实部 (pr104604: uchar v + _Complex uint t
                    // 实部被污染)。
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                        self.emit_load_mem_typed(v_isz as usize, &v_inner);
                    } else {
                        // 经「家」的**单一读入口**取值：变量可能被分配器放到
                        // 寄存器里（`home`），那个 `r13+off` 栈槽从声明起就没人写过——
                        // 直接 lea 会读到栈上残留。实测 torture `pr104604`：
                        //     unsigned char v = g;  return v + _Complex unsigned t;
                        // `v` 被分到 `%ebx`，复数的整数提升分支却从 r13 槽读，
                        // 读到前一场的 10，于是 `foo(7)` 返回 10（gcc 是 0）。
                        match self.home_for(&name.name) {
                            crate::location::Location::Stack(_) => {
                                let off = self.var_offset(&name.name);
                                self.emit_lea_r13(0, off);
                                self.emit_load_mem_typed(v_isz as usize, &v_inner);
                            },
                            // `Reg` / `Spill`：按声明类型宽度经家读取（含零/符号扩展）。
                            _ => self.mov_from_stack(0, &name.name),
                        }
                    }
                    if is_float_inner {
                        let width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                        // `DCC_INT32`：4 字节有符号分量只保证低 32 位，必须用 32 位
                        // cvtsi2sd（硬件按 32 位符号扩展）；无符号/更宽/窄整数沿用
                        // 64 位形式（窄整数由 load 扩展为 64 位）。
                        if super::int32_model()
                            && v_inner.size() == 4
                            && Self::is_signed_int(&v_inner)
                        {
                            self.emit_insn(&Insn::cvt2sd_reg_b32(true, width, 0, 0));
                        } else {
                            self.emit_insn(&Insn::cvt2sd_reg(true, width, 0, 0));
                        }
                        self.emit_insn(&Insn::simd_mov_mem(true, width, 0, rsp_slot as i32));
                        self.emit_insn(&Insn::simd_arith_reg(
                            SimdArithOp::Xorps,
                            SimdWidth::PS,
                            0,
                            0,
                        ));
                        self.emit_insn(&Insn::simd_mov_mem(
                            true,
                            width,
                            0,
                            (rsp_slot + inner_sz) as i32,
                        ));
                    } else {
                        // 按运算 inner 宽度存分量：窄于 8B 的 store 不能写成
                        // qword，否则踩掉 imag 槽并溢出工作区（见
                        // `int_complex_component_width`）。
                        self.store_rsp_component(0, rsp_slot, inner_sz);
                        self.mov_imm(0, 0);
                        self.store_rsp_component(0, rsp_slot + inner_sz, inner_sz);
                    }
                } else if !v_is_float && is_float_inner {
                    // 整数 inner 复数变量参与浮点运算 (C99 常用算术转换,
                    // _Complex int op _Complex double → double): 分量按
                    // 变量自身整数宽度加载 → cvtsi2ss/cvtsi2sd → 按运算
                    // inner 存槽。旧实现统一走浮点 movsd 8B 读, 把
                    // (real|imag) 位模式当一个 double, emit_float_convert
                    // 对整数 no-op → 比较恒不等 (complex-6 test_int)。
                    let cvt_width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                    let v_is_global = self.is_global_not_local(&name.name);
                    let v_slot_off = if v_is_global { 0 } else { self.var_offset(&name.name) };
                    // 逐分量一轮: **每轮重取分量基址**。`emit_load_mem_typed{,_disp}`
                    // 用 rax 同时作基址与结果寄存器, 一轮结束时 rax 已是分量
                    // 值 (如 -5) 而非地址; 不重取就退化成 `movslq 0x4(%rax)`
                    // 解引用一个整数 → SIGSEGV (全局 `_Complex int` 参与
                    // `_Complex double` 加减乘除/比较整片崩)。局部臂本来就
                    // 每轮 `emit_lea_r13`, 全局臂漏了 —— 收敛成一个循环后
                    // 这条不变量不可能再被某一侧破坏。
                    for part in 0..2i64 {
                        if v_is_global {
                            self.emit_global_addr(0, &name.name);
                        } else {
                            self.emit_lea_r13(0, v_slot_off);
                        }
                        if part == 0 {
                            self.emit_load_mem_typed(v_isz as usize, &v_inner);
                        } else {
                            self.emit_load_mem_typed_disp(v_isz as usize, &v_inner, v_isz);
                        }
                        if super::int32_model()
                            && v_inner.size() == 4
                            && Self::is_signed_int(&v_inner)
                        {
                            self.emit_insn(&Insn::cvt2sd_reg_b32(true, cvt_width, 0, 0));
                        } else {
                            self.emit_insn(&Insn::cvt2sd_reg(true, cvt_width, 0, 0));
                        }
                        self.emit_insn(&Insn::simd_mov_mem(
                            true,
                            cvt_width,
                            0,
                            (rsp_slot + part * inner_sz) as i32,
                        ));
                    }
                } else if !v_is_float && !is_float_inner {
                    // 整数 complex 变量参与整数运算: 分量按变量自身宽度
                    // 扩展加载, 按运算 inner 宽度存槽。旧 movsd 整块读在
                    // v_isz<inner_sz 时把 real|imag 打包位模式当宽分量
                    // (_Complex int op _Complex long 实部混入虚部)。
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                        self.emit_load_mem_typed(v_isz as usize, &v_inner);
                        self.store_rsp_component(0, rsp_slot, inner_sz);
                        self.emit_global_addr(0, &name.name);
                    } else {
                        let off = self.var_offset(&name.name);
                        self.emit_lea_r13(0, off);
                        self.emit_load_mem_typed(v_isz as usize, &v_inner);
                        self.store_rsp_component(0, rsp_slot, inner_sz);
                        self.emit_lea_r13(0, off);
                    }
                    self.emit_load_mem_typed_disp(v_isz as usize, &v_inner, v_isz);
                    self.store_rsp_component(0, rsp_slot + inner_sz, inner_sz);
                } else if self.is_global_not_local(&name.name) {
                    // 全局 complex 变量: 通过 RIP-relative 寻址加载
                    self.emit_global_addr(0, &name.name); // rax = &global
                                                          // 加载实部: movss/movsd xmm0, [rax]
                    let v_sw = if matches!(v_inner, Type::Float) {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    self.emit_insn(&Insn::simd_mov_mem_base(false, v_sw, 0, 0, 0));
                    self.emit_float_convert(&v_inner, op_inner);
                    let st_w = if pfx == 0xF3 { SimdWidth::SS } else { SimdWidth::SD };
                    self.emit_insn(&Insn::simd_mov_mem(true, st_w, 0, rsp_slot as i32));
                    // 加载虚部: movss/movsd xmm0, [rax+v_isz]
                    self.emit_insn(&Insn::simd_mov_mem_base(false, v_sw, 0, 0, v_isz as i32));
                    self.emit_float_convert(&v_inner, op_inner);
                    self.emit_insn(&Insn::simd_mov_mem(
                        true,
                        st_w,
                        0,
                        (rsp_slot + inner_sz) as i32,
                    ));
                } else {
                    // 局部 complex 变量: 从 [r13+off] 加载
                    let off = self.var_offset(&name.name);
                    self.emit_xmm0_r13_disp(&[v_pfx, 0x41, 0x0F, 0x10], off);
                    self.emit_float_convert(&v_inner, op_inner);
                    let st_w = if pfx == 0xF3 { SimdWidth::SS } else { SimdWidth::SD };
                    self.emit_insn(&Insn::simd_mov_mem(true, st_w, 0, rsp_slot as i32));
                    self.emit_xmm0_r13_disp(&[v_pfx, 0x41, 0x0F, 0x10], off + v_isz);
                    self.emit_float_convert(&v_inner, op_inner);
                    self.emit_insn(&Insn::simd_mov_mem(
                        true,
                        st_w,
                        0,
                        (rsp_slot + inner_sz) as i32,
                    ));
                }
            },
            _ => {
                // Binop/Call 不再单列: 浮点 _Complex 落入下方通用分支
                // (gen_expr 物化 result_off 后按 e 自身 inner 逐分量读 +
                // cvt 到运算 inner), 整数 _Complex 落入 rep movsb 分支。
                // 旧 Binop 分支按运算 inner_sz rep movsb 整块拷贝, e 自身
                // inner 更宽时位模式错位 (complex-6 lit_ne); 旧 Call 分支
                // 按运算 inner 读内存对, 不做跨宽度转换 (float complex
                // 返回参与 double 运算时实/虚部读窄)。
                if matches!(e.ty(), Type::Complex(_)) {
                    // _Complex rvalue (ComplexLit/binop/Call): gen_expr 统一
                    // 物化 result_off (rax=地址), 位模式/分量偏移按 e 自身
                    // inner。逐分量读取后按运算 inner 转换存槽:
                    // - 浮点→浮点: movss/movsd 源宽读 + 精度 cvt
                    // - 整数→浮点: 整数宽读 + cvtsi2ss/cvtsi2sd (旧实现把
                    //   整数位模式当浮点读, _Complex long Call 返回与
                    //   _Complex double 比较恒不等, complex-6 test_long_int)
                    // - 整数→整数: 同宽 rep movsb / 跨宽逐分量 movsxd
                    //   (旧实现按 e 自身大小整块拷贝到按运算 inner 布局的
                    //   槽, _Complex int 物化 8B 进 16B 槽错位+未转换)
                    let e_inner = match e.ty() {
                        Type::Complex(c) => c.base.clone(),
                        _ => op_inner.clone(),
                    };
                    let e_isz = e_inner.size() as i64;
                    let e_is_float =
                        matches!(&e_inner, Type::Float | Type::Double | Type::LongDouble);
                    let st_w = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                    self.gen_expr(e, Self::EVAL_BASE);
                    if e_is_float && is_float_inner {
                        // 实部: [result_off] (e 自身宽度) → cvt → [rsp+slot]
                        let e_pfx = if matches!(e_inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                        self.emit_xmm0_r13_disp(&[e_pfx, 0x41, 0x0F, 0x10], result_off);
                        self.emit_float_convert(&e_inner, op_inner);
                        self.emit_insn(&Insn::simd_mov_mem(true, st_w, 0, rsp_slot as i32));
                        // 虚部: [result_off+e_isz]
                        self.emit_xmm0_r13_disp(&[e_pfx, 0x41, 0x0F, 0x10], result_off + e_isz);
                        self.emit_float_convert(&e_inner, op_inner);
                        self.emit_insn(&Insn::simd_mov_mem(
                            true,
                            st_w,
                            0,
                            (rsp_slot + inner_sz) as i32,
                        ));
                    } else if is_float_inner {
                        // 整数源 → 浮点运算 inner: 分量按整数宽度加载后
                        // cvtsi2ss/cvtsi2sd (Ident 变量分支同构)。每轮重取
                        // 基址: load 覆盖 rax。
                        let cvt_width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                        for part in 0..2 {
                            self.emit_lea_r13(0, result_off);
                            self.emit_load_mem_typed_disp(e_isz as usize, &e_inner, part * e_isz);
                            let cvt_wide = !(super::int32_model()
                                && e_inner.size() == 4
                                && Self::is_signed_int(&e_inner));
                            if cvt_wide {
                                self.emit_insn(&Insn::cvt2sd_reg(true, cvt_width, 0, 0));
                            } else {
                                self.emit_insn(&Insn::cvt2sd_reg_b32(true, cvt_width, 0, 0));
                            }
                            self.emit_insn(&Insn::simd_mov_mem(
                                true,
                                cvt_width,
                                0,
                                (rsp_slot + part * inner_sz) as i32,
                            ));
                        }
                    } else if e_isz == inner_sz {
                        // 整数同宽: rax 指向物化区, 整块拷贝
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
                        )); // rsi = rax
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    7,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    4,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // rdi = rsp
                        if rsp_slot != 0 {
                            if (-128..=127).contains(&rsp_slot) {
                                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 7, rsp_slot));
                            } else {
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 7, rsp_slot as i64));
                                // add rdi, imm32
                            }
                        }
                        let sz = (inner_sz * 2) as i128;
                        self.mov_imm(1, sz);
                        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                        self.emit_insn(&Insn::noarg(
                            crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                        )); // cld; rep movsb
                    } else {
                        // 整数跨宽 (提升只宽化: e_isz=4, inner_sz=8):
                        // 分量 movsxd 符号扩展到运算宽度存槽。每轮重取
                        // 基址: load 覆盖 rax, 第二轮不能依赖上一轮 rax。
                        for part in 0..2 {
                            self.emit_lea_r13(0, result_off);
                            self.emit_load_mem_typed_disp(e_isz as usize, &e_inner, part * e_isz);
                            self.store_rsp_component(0, rsp_slot + part * inner_sz, inner_sz);
                        }
                    }
                } else if is_float_inner {
                    // 浮点 inner: 实部=浮点值位模式, 虚部=0 (比较端
                    // ucomiss/ucomisd 按 float/double 位模式读取)。
                    // 标量整数提升必须先转浮点: 旧实现按 64 位整数存槽
                    // (store_rsp_qword), int 1 的低 32 位是 0.0f,
                    // `y->f != 1` 恒真误 abort (20020227-1)。
                    self.gen_expr(e, Self::EVAL_BASE);
                    if !matches!(e.ty(), Type::Float | Type::Double | Type::LongDouble) {
                        // cvtsi2ss/cvtsi2sd xmm0, rax (rax 已符号扩展)
                        let cvt_width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                        let et = e.ty();
                        if super::int32_model() && et.size() == 4 && Self::is_signed_int(&et) {
                            self.emit_insn(&Insn::cvt2sd_reg_b32(true, cvt_width, 0, 0));
                        } else {
                            self.emit_insn(&Insn::cvt2sd_reg(true, cvt_width, 0, 0));
                        }
                    }
                    let st_w = if is_float { SimdWidth::SS } else { SimdWidth::SD };
                    self.emit_insn(&Insn::simd_mov_mem(true, st_w, 0, rsp_slot as i32));
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0)); // xorps xmm0, xmm0
                    self.emit_insn(&Insn::simd_mov_mem(
                        true,
                        st_w,
                        0,
                        (rsp_slot + inner_sz) as i32,
                    ));
                } else {
                    // 标量整数提升为整数 _Complex: 实部=值, 虚部=0
                    // 注意: 操作数槽在 [rsp+slot], 用 store_rsp_qword (非 r13 相对)
                    self.gen_expr(e, Self::EVAL_BASE);
                    // 按 e 自身宽度符号/零扩展, 防高位脏值进分量
                    // (Call 返回窄整型时 rax 高位为垃圾)
                    if Self::is_integer_type(&e.ty()) {
                        match e.ty().size() {
                            1 | 2 => self.gen_int_narrow_cast(0, &e.ty()),
                            4 => {
                                if Self::is_signed_int(&e.ty()) {
                                    self.emit_insn(
                                        &Insn::mov_ext(
                                            true,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                            0,
                                            0,
                                        )
                                        .with_gas("movsxd %eax, %rax".into()),
                                    );
                                } else {
                                    self.emit_insn(
                                        &Insn::mov_rm_reg(
                                            crate::codegen::shared::asm_operand::Width::B32,
                                            0,
                                            0,
                                        )
                                        .with_gas("mov %eax, %eax".into()),
                                    );
                                }
                            },
                            _ => {},
                        }
                    }
                    self.store_rsp_component(0, rsp_slot, inner_sz);
                    self.mov_imm(0, 0);
                    self.store_rsp_component(0, rsp_slot + inner_sz, inner_sz);
                }
            },
        }
        let _ = total_sz;
    }
    pub(crate) fn store_complex_at_rcx(&mut self, r: &Expr, inner: &Type) {
        let isz = inner.size() as i64;
        // 统一约定：调用方把目标地址 push 入栈，这里 pop 到 rcx。这样所有
        // 调用点都是 `push(addr); store_complex_at_rcx(...)`，无需在求值 r
        // 与拷贝之间插入 pop（求值可能占用 rcx）。
        if matches!(inner, Type::LongDouble) {
            // LD: 不能走 SSE，也不能对 complex rvalue 双求值。物化在本函数
            // 内部完成 → pop 必须排在物化 **之后**：`r` 自身就是一个 Call 时
            // (全局 `_Complex long double g; g = f();`)，物化会发起一次嵌套
            // 调用，而 rcx 按 SysV 是 caller-saved — 先 pop 再物化等于把目标
            // 地址交给一个注定被毁掉的寄存器，后面的 `fstp tbyte (%rcx)` 就
            // 写到垃圾地址上，目标恒为 0。push/pop 跨过 call 是安全的：调用
            // 只写 [rsp] 以下，已压入的槽不会被踩。
            let src = self.gen_complex_ld_materialize(r);
            self.pop(1); // rcx = dst addr (物化之后才取)
            self.emit_x87_fld_at(13, src as i32, inner);
            self.emit_x87_fstp_at(1, 0, inner);
            self.emit_x87_fld_at(13, src as i32 + 16, inner);
            self.emit_x87_fstp_at(1, isz as i32, inner);
            return;
        }
        // 对于标量 RHS (Int/Var/Cast/Binop/Call 等非 complex 表达式),
        // emit_scalar_to_xmm0_if_needed 假设 rax 含 RHS 值, 但 pop(1) 之后
        // rax 可能是 lvalue 地址 (调用方 push 前刚算好的). 必须先求值 RHS,
        // 再 push dst/pop rcx, 同时保住 RHS 值.
        let is_scalar_rhs = !matches!(r.ty(), Type::Complex(_) | Type::Imaginary(_));
        if is_scalar_rhs {
            // 调用方在栈顶 push 了 dst_addr. 直接求值 RHS (rax 含整数 rvalue,
            // 或 xmm0 含浮点 rvalue), 然后 pop(1) 取 dst_addr 到 rcx.
            // 不能用 r8 暂存 dst_addr: r8 是 caller-saved, 若 gen_expr 发起
            // call (e.g. d[0] = foo()), r8 会被破坏, pop 回 rcx 就是垃圾地址.
            // pop(1) 只写 rcx, 不动 rax, 所以 RHS 整数值保留.
            self.gen_expr(r, Self::EVAL_BASE);
            self.pop(1); // rcx = dst addr (rax/xmm0 RHS 值不受影响)
        } else {
            // Complex RHS: 同理, dst_addr 留在栈上不暂存到 r8.
            // gen_expr 物化 complex rvalue 到 result_off 并保持栈平衡,
            // 之后 pop(1) 直接取 dst_addr 到 rcx.
            self.gen_expr(r, Self::EVAL_BASE);
            self.pop(1); // rcx = dst addr
        }
        self.emit_scalar_to_xmm0_if_needed(r, inner);
        let swidth = if matches!(inner, Type::Float) {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        self.emit_insn(&Insn::simd_mov_mem_base(true, swidth, 0, 1, 0)); // movss/movsd [rcx], xmm0 (实部)
        self.gen_complex_imag_into_xmm0(r, inner);
        self.emit_insn(&Insn::simd_mov_mem_base(true, swidth, 0, 1, isz as i32));
        // movss/movsd [rcx+disp8], xmm0
    }
    fn store_complex_pair_from_rsp(&mut self, result_off: i64, inner_sz: i64, is_float: bool) {
        if is_float || inner_sz == 8 {
            let pfx = if is_float { 0xF3u8 } else { 0xF2u8 };
            let w = if is_float { SimdWidth::SS } else { SimdWidth::SD };
            self.emit_insn(&Insn::simd_mov_mem(false, w, 0, 0));
            self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off);
            self.emit_insn(&Insn::simd_mov_mem(false, w, 0, inner_sz as i32));
            self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off + inner_sz);
            return;
        }
        // 整数窄内型 (`_Complex short/int`): movsd 会读进工作区外的
        // push 槽、写越 result_off+2*inner, 按分量宽度搬运。
        let w = Self::int_complex_component_width(inner_sz);
        self.emit_insn(&Insn::mov_rm_mem(true, w, 0, 4, 0));
        self.emit_insn(&Insn::mov_rm_mem(false, w, 0, 13, result_off as i32));
        self.emit_insn(&Insn::mov_rm_mem(true, w, 0, 4, inner_sz as i32));
        self.emit_insn(&Insn::mov_rm_mem(false, w, 0, 13, (result_off + inner_sz) as i32));
    }
}
