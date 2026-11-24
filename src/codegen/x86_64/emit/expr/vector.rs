//! emit/expr/vector.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan §3.1 原则 1）。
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
    fn emit_global_vector_elem_load(&mut self, name: &str, elem_idx: usize, elem_size: usize) {
        self.emit_global_addr(0, name);
        let byte_off = (elem_idx * elem_size) as i64;
        if byte_off != 0 {
            if (-128..=127).contains(&byte_off) {
                let gas = format!("add ${}, %rax", byte_off);
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 0, byte_off).with_gas(gas));
            } else {
                let gas = format!("add ${}, %rax", byte_off);
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 0, byte_off).with_gas(gas));
            }
        }
        self.emit_load_mem(elem_size);
    }
    fn emit_global_vector_elem_store(
        &mut self,
        name: &str,
        elem_idx: usize,
        elem_size: usize,
        is_float: bool,
        is_double: bool,
    ) {
        self.emit_global_addr(1, name); // rcx = &global
        let byte_off = (elem_idx * elem_size) as i64;
        if byte_off != 0 {
            if (-128..=127).contains(&byte_off) {
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 1, byte_off));
            } else {
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 1, byte_off));
            }
        }
        // 浮点元素的值在 xmm0（调用方 `gen_vector_store` 已按宽度 load_stack_xmm），
        // 不能走下面的 GP 存储：那时 rax 里是地址，会把**地址**当元素值写进全局。
        // vshuf-v2sf 的 `c = __builtin_shuffle(a, mask)`（c 是全局 float 向量）
        // 两个分量因此都成了缓冲区地址，主程序比较时 abort。
        if is_float || is_double {
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                1,
            )); // mov rax, rcx
                // movss/movsd [rax], xmm0 (store=true 才是存储方向；
                // emit_xmm_rax_disp 是加载方向，会把全局值读进 xmm0 覆盖结果)
            let width = if is_float {
                crate::codegen::x86_64::opcode::SimdWidth::SS
            } else {
                crate::codegen::x86_64::opcode::SimdWidth::SD
            };
            self.emit_insn(&Insn::simd_mov_mem_base(true, width, 0, 0, 0));
            return;
        }
        // mov [rcx], rax (按元素宽度)
        match elem_size {
            1 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    1,
                    0,
                ));
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    1,
                    0,
                ));
            },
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
            },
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
                if elem_size == 16 {
                    // 128 位元素: 高 64 位在 rdx (emit_load_mem(16) 的约定),
                    // 上面只写了低半部, 全局向量赋值的元素高半部会丢。
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                crate::codegen::x86_64::opcode::MemOperand {
                                    disp: 8,
                                    base: Some(1),
                                    index: None,
                                    seg: None,
                                },
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // mov %rdx, 8(%rcx)
                }
            },
        }
    }
    fn gen_scalar_vector_load(&mut self, e: &Expr, elem_idx: usize, elem_size: usize) {
        let is_float = matches!(e.ty(), Type::Vector(ref inner, _) if matches!(inner.base, Type::Float | Type::Double));
        if is_float {
            self.gen_scalar_vector_load_sse(
                e,
                elem_idx,
                elem_size,
                matches!(e.ty(), Type::Vector(ref inner, _) if matches!(inner.base, Type::Float)),
            );
            return;
        }
        if let Some((elem_ty, n, inits)) = Self::vector_init_from_expr(e) {
            let vec_size = elem_size * n;
            self.gen_vector_init_rvalue(inits, elem_ty, n, self.vector_op_slot);
            let temp_off = self.vector_temp_base(self.vector_op_slot, vec_size)
                + (elem_idx * elem_size) as i64;
            self.load_stack_sized(0, temp_off, elem_size);
            return;
        }
        match e {
            Expr::Ident { name, .. } => {
                // 局部优先: 参数/局部向量变量可遮蔽同名全局 (判据与 lvalue 路径同源)。
                if self.is_global_not_local(&name.name) {
                    self.emit_global_vector_elem_load(&name.name, elem_idx, elem_size);
                } else {
                    let off = self.var_offset(&name.name) + (elem_idx * elem_size) as i64;
                    self.load_stack_sized(0, off, elem_size);
                }
            },
            _ if matches!(e.ty(), Type::Vector(_, _)) => {
                let count = match e.ty() {
                    Type::Vector(_, n) => n,
                    _ => 0,
                };
                let vec_size = elem_size * count;
                self.gen_vector_to_temp(e, self.vector_op_slot);
                let temp_off = self.vector_temp_base(self.vector_op_slot, vec_size)
                    + (elem_idx * elem_size) as i64;
                self.load_stack_sized(0, temp_off, elem_size);
            },
            _ => {
                self.gen_expr(e, Self::EVAL_BASE);
                let off = (elem_idx * elem_size) as i64;
                if off != 0 {
                    if (-128..=127).contains(&off) {
                        let gas = format!("add ${}, %rax", off);
                        self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 0, off).with_gas(gas));
                    } else {
                        let gas = format!("add ${}, %rax", off);
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 0, off).with_gas(gas));
                    }
                }
                self.emit_load_mem(elem_size);
            },
        }
    }
    fn gen_scalar_vector_load_sse(
        &mut self,
        e: &Expr,
        elem_idx: usize,
        elem_size: usize,
        is_float: bool,
    ) {
        if let Some((elem_ty, n, inits)) = Self::vector_init_from_expr(e) {
            let vec_size = elem_size * n;
            self.gen_vector_init_rvalue(inits, elem_ty, n, self.vector_op_slot);
            let temp_off = self.vector_temp_base(self.vector_op_slot, vec_size)
                + (elem_idx * elem_size) as i64;
            self.load_stack_xmm(0, temp_off, elem_size, is_float);
            return;
        }
        match e {
            Expr::Ident { name, .. } => {
                if self.is_global_not_local(&name.name) {
                    self.emit_global_addr(0, &name.name);
                    let byte_off = (elem_idx * elem_size) as i64;
                    if byte_off != 0 {
                        if (-128..=127).contains(&byte_off) {
                            let gas = format!("add ${}, %rax", byte_off);
                            self.emit_insn(
                                &Insn::alu_rm_reg_imm8_b64(0, 0, byte_off).with_gas(gas),
                            );
                        } else {
                            let gas = format!("add ${}, %rax", byte_off);
                            self.emit_insn(
                                &Insn::alu_rm_reg_imm32_b64(0, 0, byte_off).with_gas(gas),
                            );
                        }
                    }
                    self.load_mem_xmm(0, elem_size, is_float);
                } else {
                    let off = self.var_offset(&name.name) + (elem_idx * elem_size) as i64;
                    self.load_stack_xmm(0, off, elem_size, is_float);
                }
            },
            _ if matches!(e.ty(), Type::Vector(_, _)) => {
                let count = match e.ty() {
                    Type::Vector(_, n) => n,
                    _ => 0,
                };
                let vec_size = elem_size * count;
                self.gen_vector_to_temp(e, self.vector_op_slot);
                let temp_off = self.vector_temp_base(self.vector_op_slot, vec_size)
                    + (elem_idx * elem_size) as i64;
                self.load_stack_xmm(0, temp_off, elem_size, is_float);
            },
            _ => {
                self.gen_expr(e, Self::EVAL_BASE);
            },
        }
    }
    pub(crate) fn gen_vector_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, result_slot: usize) {
        // 从任一向量操作数获取元素类型; 标量操作数需广播 (broadcast)
        let l_is_vec = matches!(l.ty(), Type::Vector(_, _));
        let r_is_vec = matches!(r.ty(), Type::Vector(_, _));
        if !l_is_vec && !r_is_vec {
            return;
        }
        let (elem_ty, count) = if l_is_vec {
            match l.ty() {
                Type::Vector(ref elem, n) => (elem.base.clone(), n),
                _ => unreachable!(),
            }
        } else {
            match r.ty() {
                Type::Vector(ref elem, n) => (elem.base.clone(), n),
                _ => unreachable!(),
            }
        };
        let elem_size = elem_ty.size();
        let vec_size = elem_size * count;
        let result_off = self.vector_temp_base(result_slot, vec_size);
        let is_float = matches!(elem_ty, Type::Float);
        let is_double = matches!(elem_ty, Type::Double);

        // SIMD 快速路径: 128-bit 纯向量运算使用 XMM 打包指令
        // 有标量操作数时走下方逐元素广播路径
        if l_is_vec
            && r_is_vec
            && vec_size == 16
            && self.try_vector_binop_xmm(
                op,
                l,
                r,
                result_slot,
                result_off,
                &elem_ty,
                count,
                elem_size,
                is_float,
                is_double,
            )
        {
            // SIMD 快速路径: 结果已写入 result_off, rax = &result[0]
            self.emit_insn(&Insn::lea_reg_base_disp(0, 13, result_off as i32));
            return;
        }

        // 标量回退路径 (支持标量广播: 标量操作数逐元素复用同一值)
        // 操作数物化槽 = 结果槽+1: 内层子 binop 结果写入更深的槽,
        // 不会覆盖本层已写入结果槽的元素 (pr23135 链式运算)
        let saved_op_slot = self.vector_op_slot;
        self.vector_op_slot = result_slot + 1;
        if is_float || is_double {
            if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne)
            {
                // 向量浮点比较 (GCC 扩展): cmpss/cmpsd 逐元素比较,
                // 结果全 1/0。谓词: eq=0, lt=1, le=2, neq=4, nlt=5,
                // nle=6。SSE 无直接大于谓词, 用 nlt/nle 取反表达:
                // Gt → nle = !(xmm0<=xmm1) = xmm0>xmm1; NaN 时
                // lt/le 为假 (ordered 数值语义)
                let pred: u8 = match op {
                    BinOp::EqEq => 0,
                    BinOp::Ne => 4,
                    BinOp::Lt => 1,
                    BinOp::Le => 2,
                    BinOp::Gt => 6, // nle: !(xmm0<=xmm1) 即 xmm0>xmm1
                    _ => 5,         // nlt: !(xmm0<xmm1) 即 xmm0>=xmm1
                };
                for i in 0..count {
                    // 加载左操作数: 向量按元素取, 标量直接求值 (广播)
                    if l_is_vec {
                        self.gen_scalar_vector_load_sse(l, i, elem_size, is_float);
                    } else {
                        self.gen_expr(l, Self::EVAL_BASE);
                        self.emit_scalar_float_convert(&l.ty(), &elem_ty);
                    }
                    self.emit_sub_rsp(8);
                    let swidth = if is_float {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    self.emit_insn(&Insn::simd_mov_mem(true, swidth, 0, 0));
                    // 加载右操作数: 向量按元素取, 标量直接求值 (广播)
                    if r_is_vec {
                        self.gen_scalar_vector_load_sse(r, i, elem_size, is_float);
                    } else {
                        self.gen_expr(r, Self::EVAL_BASE);
                        self.emit_scalar_float_convert(&r.ty(), &elem_ty);
                    }
                    // movss/movsd xmm1, xmm0: spfx=SS(0xF3)/SD(0xF2), 0F 10 C8.
                    match swidth {
                        crate::codegen::x86_64::opcode::SimdWidth::SS => {
                            self.emit_insn(&Insn::movss_xmm(1, 0));
                        },
                        crate::codegen::x86_64::opcode::SimdWidth::SD => {
                            self.emit_insn(&Insn::movsd_xmm(1, 0));
                        },
                        _ => unreachable!(),
                    }
                    self.emit_insn(&Insn::simd_mov_mem(false, swidth, 0, 0)); // xmm0 = left
                    self.emit_add_rsp(8);
                    // xmm0=left, xmm1=right → cmpss/cmpsd xmm0, xmm1, pred
                    let cmp_width = if is_float {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    self.emit_insn(&Insn::simd_cmp_imm8(cmp_width, pred, 0, 1));
                    self.emit_insn(&Insn::gpr_xmm(
                        false,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movq rax, xmm0
                    let off = result_off + (i * elem_size) as i64;
                    self.emit_store(0, off, elem_size);
                }
                self.vector_op_slot = saved_op_slot;
                self.emit_insn(&Insn::lea_reg_base_disp(0, 13, result_off as i32));
                return;
            }
            let (prefix, opcode) = match op {
                BinOp::Add => (if is_float { 0xF3 } else { 0xF2 }, 0x58),
                BinOp::Sub => (if is_float { 0xF3 } else { 0xF2 }, 0x5C),
                BinOp::Mul => (if is_float { 0xF3 } else { 0xF2 }, 0x59),
                BinOp::Div => (if is_float { 0xF3 } else { 0xF2 }, 0x5E), // divss/divsd
                _ => return,
            };
            // P11 Bucket AF: 通过 SimdArith typed 编码 scalar ss/sd arith.
            let simd_op = match op {
                BinOp::Add => SimdArithOp::Add,
                BinOp::Sub => SimdArithOp::Sub,
                BinOp::Mul => SimdArithOp::Mul,
                BinOp::Div => SimdArithOp::Div,
                _ => unreachable!(),
            };
            let simd_width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
            let _ = (prefix, opcode);
            for i in 0..count {
                // 加载左操作数: 向量按元素取, 标量直接求值 (广播)
                if l_is_vec {
                    self.gen_scalar_vector_load_sse(l, i, elem_size, is_float);
                } else {
                    self.gen_expr(l, Self::EVAL_BASE);
                    // 标量精度转换: 匹配向量元素类型
                    self.emit_scalar_float_convert(&l.ty(), &elem_ty);
                }
                self.emit_sub_rsp(8);
                if is_float {
                    self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SS, 0, 0));
                } else {
                    self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SD, 0, 0));
                }
                // 加载右操作数: 向量按元素取, 标量直接求值 (广播)
                if r_is_vec {
                    self.gen_scalar_vector_load_sse(r, i, elem_size, is_float);
                } else {
                    self.gen_expr(r, Self::EVAL_BASE);
                    // 标量精度转换: 匹配向量元素类型
                    self.emit_scalar_float_convert(&r.ty(), &elem_ty);
                }
                if is_float {
                    self.emit_insn(&Insn::movss_xmm(1, 0)); // movss xmm1, xmm0
                } else {
                    self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0
                }
                if is_float {
                    self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SS, 0, 0));
                } else {
                    self.emit_insn(&Insn::simd_mov_mem(false, SimdWidth::SD, 0, 0));
                }
                self.emit_add_rsp(8);
                self.emit_insn(&Insn::simd_arith_reg(simd_op, simd_width, 0, 1)); // xmm0 = left op right
                self.store_vector_elem_xmm(
                    0,
                    result_off + (i * elem_size) as i64,
                    elem_size,
                    is_float,
                );
            }
            self.vector_op_slot = saved_op_slot;
            self.emit_insn(&Insn::lea_reg_base_disp(0, 13, result_off as i32));
            return;
        }
        // __int128 / 16-byte 整数元素: GP 寄存器无法承载, 用 XMM 处理
        // (pr105613: unsigned __int128 vector 比较)
        if elem_size == 16 && !is_float && !is_double {
            self.gen_vector_binop_int128(
                op,
                l,
                r,
                result_slot,
                result_off,
                &elem_ty,
                count,
                elem_size,
                l_is_vec,
                r_is_vec,
                saved_op_slot,
            );
            self.emit_insn(&Insn::lea_reg_base_disp(0, 13, result_off as i32));
            return;
        }
        // 向量操作数**一次性物化**进专用槽, 循环内只做纯槽加载: 带副作用的
        // 向量 rvalue (`*v++` 等) 若逐 lane 求值会被重复执行 (指针多次前移,
        // 每 lane 从不同内存取值), pr52407 的 `*u++ = *v++ * w` 即此根因。
        // 先 l 后 r: l 若是嵌套 binop 会暂用 result_slot+2/+3, 其结果落定在
        // result_slot+1, 之后 r 物化进 +2 不会破坏它。标量 (广播) 操作数不
        // 预物化, 仍按 lane gen_expr (广播语义不变)。
        let l_vec_off = if l_is_vec {
            let s = result_slot + 1;
            self.gen_vector_load_into_slot(l, s);
            Some(self.vector_temp_base(s, vec_size))
        } else {
            None
        };
        let r_vec_off = if r_is_vec {
            let s = result_slot + 2;
            self.gen_vector_load_into_slot(r, s);
            Some(self.vector_temp_base(s, vec_size))
        } else {
            None
        };
        for i in 0..count {
            // 加载左操作数: 向量从预物化槽按元素取, 标量直接求值 (广播)
            // l 值经栈暂存 (push/pop): r 求值 (嵌套 binop/调用) 会
            // 破坏 rcx, 旧 mov rcx,rax 暂存在 r 为复杂表达式时踩 l 值
            // (pr109040: 6 > ((V){...} & m) 外层比较读到内层中间值)
            if let Some(off) = l_vec_off {
                self.load_stack_sized(0, off + (i * elem_size) as i64, elem_size);
                // 向量移位 (Shl/Shr): 左操作数必须先做**符号扩展**再移位。
                // load_stack_sized 一律零扩展 (movzx), 有符号元素被当成正数:
                // (schar)-1 读出 0xFF, `sar` 得 127 而正确结果是 -1
                // (vector-shift2.c: `vchar1 >> vuchar` 逐元素错值)。
                // 语义对齐 C 整数提升: 元素先提升为 (至少) int, 移位,
                // 存回时按元素宽度截断 (emit_store 已做)。
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(
                        elem_ty,
                        // plain `char` 元素：值表示有符号（与 `signed char` 同），符号性判据
                        // 必须把它算进来，否则 `vector char` 的 `>>` 会走逻辑移位那条臂。
                        Type::Char
                            | Type::SChar
                            | Type::Short
                            | Type::Int
                            | Type::Long
                            | Type::LongLong
                    )
                {
                    let from = match elem_size {
                        1 => crate::codegen::shared::asm_operand::Width::B8,
                        2 => crate::codegen::shared::asm_operand::Width::B16,
                        4 => crate::codegen::shared::asm_operand::Width::B32,
                        _ => crate::codegen::shared::asm_operand::Width::B64,
                    };
                    if from != crate::codegen::shared::asm_operand::Width::B64 {
                        self.emit_insn(&Insn::mov_ext(
                            true,
                            from,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )); // movsxq rax, eax/ax/al
                    }
                }
            } else {
                self.gen_expr(l, Self::EVAL_BASE);
            }
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                    op: crate::codegen::x86_64::opcode::StackOp::Push,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // push rax (暂存 l 值)
                // 加载右操作数: 向量从预物化槽按元素取, 标量直接求值 (广播)
            if let Some(off) = r_vec_off {
                self.load_stack_sized(0, off + (i * elem_size) as i64, elem_size);
            } else {
                self.gen_expr(r, Self::EVAL_BASE);
            }
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                    op: crate::codegen::x86_64::opcode::StackOp::Pop,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        1,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // pop rcx (恢复 l 值)
            match op {
                BinOp::Add => {
                    // P11: 收敛到 AluRm{Add, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Add,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            0,
                        ));
                    }
                },
                BinOp::Sub => {
                    // P11: 收敛到 AluRm{Sub, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Sub,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Sub,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            0,
                        ));
                    }
                },
                BinOp::Mul => {
                    self.emit_insn(&Insn::imul_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        0, // rcx, rax
                    ));
                }, // imul rcx, rax
                BinOp::Div | BinOp::Mod => {
                    // 整数除法: xchg 后 rax=被除数, rcx=除数
                    let is_mod = matches!(op, BinOp::Mod);
                    // P11 Bucket AH: typed xchg rax, rcx B64 (shortcut form = 48 91).
                    self.emit_insn(&Insn::xchg_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                        true,
                    ));
                    let signed = matches!(
                        elem_ty,
                        Type::Char
                            | Type::SChar
                            | Type::Short
                            | Type::Int
                            | Type::Long
                            | Type::LongLong
                            | Type::Int128
                    );
                    match elem_size {
                        8 => {
                            if signed {
                                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                )); // cqo
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Idiv,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                )); // idiv rcx
                            } else {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                        op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                        width: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            2,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            2,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                    },
                                    &[],
                                )); // xor rdx, rdx
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Div,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                )); // div rcx
                            }
                        },
                        4 => {
                            if signed {
                                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                    crate::codegen::shared::asm_operand::Width::B32,
                                )); // cdq
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Idiv,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    1,
                                )); // idiv ecx
                            } else {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    2,
                                    2,
                                )); // xor edx, edx
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Div,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    1,
                                )); // div ecx
                            }
                        },
                        2 => {
                            if signed {
                                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                    crate::codegen::shared::asm_operand::Width::B16,
                                )); // cwd
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Idiv,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    1,
                                )); // idiv cx
                            } else {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    2,
                                    2,
                                )); // xor edx, edx
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Div,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    1,
                                )); // div cx
                            }
                        },
                        _ => {
                            if signed {
                                self.emit_insn(&Insn::raw_bytes(&[0x66, 0x98])); // cbw
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Idiv,
                                    crate::codegen::shared::asm_operand::Width::B8,
                                    1,
                                )); // idiv cl
                            } else {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    2,
                                    2,
                                )); // xor edx, edx
                                self.emit_insn(&Insn::unary_rm_reg(
                                    crate::codegen::x86_64::opcode::UnaryOp::Div,
                                    crate::codegen::shared::asm_operand::Width::B8,
                                    1,
                                )); // div cl
                            }
                        },
                    }
                    if is_mod {
                        if elem_size == 1 {
                            // 8 位除法余数在 ah (非 rdx): ror rax,8
                            // 后取低字节
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b001, 0, 0x08)); // ror rax, 8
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
                        } else {
                            // 余数在 rdx, 移到 rcx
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
                        }
                    } else {
                        self.mov(1, 0); // rcx = 商 (rax)
                    }
                },
                BinOp::Xor => {
                    // P11: 收敛到 AluRm{Xor, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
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
                        )); // xor rcx, rax
                    }
                },
                BinOp::And => {
                    // P11: 收敛到 AluRm{And, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::And,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::And,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            0,
                        )); // and rcx, rax
                    }
                },
                BinOp::Or => {
                    // P11: 收敛到 AluRm{Or, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Or,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Or,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            0,
                        )); // or rcx, rax
                    }
                },
                BinOp::Shl | BinOp::Shr => {
                    // rcx=l_val, rax=r_val. x86 shift: shl/sar r/m, cl
                    // xchg -> rax=l, rcx=r; shift rax by cl; mov rcx,rax
                    // P11 Bucket AH: typed xchg rax, rcx B64 (shortcut form = 48 91).
                    self.emit_insn(&Insn::xchg_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                        true,
                    ));
                    let signed = matches!(
                        elem_ty,
                        Type::Char
                            | Type::SChar
                            | Type::Short
                            | Type::Int
                            | Type::Long
                            | Type::LongLong
                    );
                    match op {
                        BinOp::Shl => {
                            self.emit_insn(&Insn::shift_reg_cl_b64(0b100, 0)); // shl rax, cl
                        },
                        BinOp::Shr if signed => {
                            self.emit_insn(&Insn::shift_reg_cl_b64(0b111, 0)); // sar rax, cl
                        },
                        BinOp::Shr => {
                            self.emit_insn(&Insn::shift_reg_cl_b64(0b101, 0)); // shr rax, cl
                        },
                        _ => unreachable!(),
                    }
                    self.mov(1, 0); // mov rcx, rax
                },
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne => {
                    // 向量比较 (GCC 扩展): 逐元素比较, 结果全 1 (真) /
                    // 0 (假), 元素类型同操作数 (真值 -1 按元素宽度截断)
                    let signed = matches!(
                        elem_ty,
                        Type::Char
                            | Type::SChar
                            | Type::Short
                            | Type::Int
                            | Type::Long
                            | Type::LongLong
                            | Type::Int128
                    );
                    // rcx=left, rax=right → cmp rcx, rax
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        0,
                    ));
                    let cc = match op {
                        BinOp::EqEq => crate::codegen::x86_64::opcode::CondCode::Eq,
                        BinOp::Ne => crate::codegen::x86_64::opcode::CondCode::Ne,
                        BinOp::Lt => {
                            if signed {
                                crate::codegen::x86_64::opcode::CondCode::Lt
                            } else {
                                crate::codegen::x86_64::opcode::CondCode::B
                            }
                        },
                        BinOp::Le => {
                            if signed {
                                crate::codegen::x86_64::opcode::CondCode::Le
                            } else {
                                crate::codegen::x86_64::opcode::CondCode::Be
                            }
                        },
                        BinOp::Gt => {
                            if signed {
                                crate::codegen::x86_64::opcode::CondCode::Gt
                            } else {
                                crate::codegen::x86_64::opcode::CondCode::A
                            }
                        },
                        _ => {
                            if signed {
                                crate::codegen::x86_64::opcode::CondCode::Ge
                            } else {
                                crate::codegen::x86_64::opcode::CondCode::Ae
                            }
                        },
                    };
                    self.emit_insn(&Insn::setcc_reg(cc, 0)); // setcc al
                                                             // movzbq al, al
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    ));
                    self.emit_insn(&Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Neg,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                    )); // neg rax (0/1 → 0/all-ones)
                    self.mov(1, 0); // rcx = 结果 (循环尾统一存 rcx)
                },
                _ => {
                    // P11: 收敛到 AluRm{Add, B64, rcx, rax}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Add,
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
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            0,
                        ));
                    }
                },
            }
            let off = result_off + (i * elem_size) as i64;
            // add/sub/imul 结果在 rcx，按元素宽度写入临时区
            self.emit_store(1, off, elem_size);
        }
        self.vector_op_slot = saved_op_slot;
        // rax = &result[0]: 聚合/向量返回值需要调用者能拿到结果地址
        // (gen_expr → gen_sret_return 兜底分支用 rax 作为 rep movsq 源指针)
        self.emit_insn(&Insn::lea_reg_base_disp(0, 13, result_off as i32));
    }
    pub(crate) fn gen_vector_init_rvalue(
        &mut self,
        inits: &[InitItem],
        elem_ty: &Type,
        count: usize,
        temp_slot: usize,
    ) {
        let elem_size = elem_ty.size();
        let vec_size = elem_size * count;
        let temp_off = self.vector_temp_base(temp_slot, vec_size);
        for i in 0..count {
            let value = inits.get(i).and_then(|item| match item {
                InitItem::Expr(e) => Some(e),
                _ => None,
            });
            let off = temp_off + (i * elem_size) as i64;
            let v_ty_opt = value.as_ref().map(|v| v.ty());
            if let Some(v) = value {
                self.gen_expr(v, Self::EVAL_BASE);
                // 浮点源 → 整数元素：C 的截断转换必须显式做。gen_expr 把浮点值
                // 交付在 xmm0/st(0)，下面的 emit_store 存的却是 rax 残值 ——
                // pr92690 的 `(v4si){src[0], src[1], 3, 4}` 因此把两个地址量
                // 写进向量。复用隐式转换的单源实现（含饱和与无符号口径）。
                let v_ty = v.ty();
                if matches!(v_ty, Type::Float | Type::Double | Type::LongDouble)
                    && !matches!(elem_ty, Type::Float | Type::Double | Type::LongDouble)
                    && elem_size != 16
                {
                    self.emit_implicit_float_to_int(0, &v_ty, elem_ty);
                } else {
                    self.emit_scalar_to_xmm0_if_needed(v, elem_ty);
                }
            } else {
                if matches!(elem_ty, Type::Float | Type::Double) {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0));
                // xorps xmm0, xmm0
                } else {
                    self.mov_imm(0, 0);
                    if elem_size == 16 {
                        // __int128 元素零初始化: rax 已置 0, 但 rdx (高 64) 是垃圾,
                        // 必须一并清零, 否则未指定元素的高半部会残留未定义寄存器值.
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    2,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    2,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rdx, rdx
                    }
                }
            }
            if matches!(elem_ty, Type::Float) {
                self.store_xmm32_stack(0, off);
            } else if matches!(elem_ty, Type::Double) {
                self.store_xmm64_stack(0, off);
            } else if elem_size == 16 {
                // 128-bit 元素 (__int128/__uint128): rax=低64, rdx=高64.
                // 初始化表达式若不是 128 位类型 (如向量初值里的 `-1` 仍是 int),
                // gen_expr 只填了 rax, 高 64 位 rdx 是垃圾. 此时按源类型把 rax
                // 零扩展/符号扩展进 rdx (与 cast.rs 的 src→Int128 分支口径一致),
                // 否则 -1 这类值的高半部会是未定义寄存器值.
                if let Some(ref vt) = v_ty_opt {
                    if !matches!(vt, Type::Int128 | Type::UInt128) {
                        let src_unsigned = matches!(
                            vt,
                            Type::Bool
                                | Type::UChar
                                | Type::UShort
                                | Type::UInt
                                | Type::ULong
                                | Type::ULongLong
                        );
                        if src_unsigned {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                    op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        2,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        2,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            )); // xor rdx, rdx (零扩展)
                        } else {
                            self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                crate::codegen::shared::asm_operand::Width::B64,
                            )); // cqo (符号扩展)
                        }
                    }
                }
                self.store_stack(0, off);
                self.store_stack(2, off + 8);
            } else {
                self.emit_store(0, off, elem_size);
            }
        }
    }
    pub(crate) fn gen_vector_load(&mut self, e: &Expr) {
        self.gen_vector_load_into_slot(e, 0);
    }
    pub(crate) fn gen_vector_load_into_slot(&mut self, e: &Expr, temp_slot: usize) {
        // 同尺寸向量重解释 cast (`(U)d`: V→U 等) 不改变字节布局: 先剥掉, 之后
        // 一律按内层向量的元素布局加载进同一槽 (总字节数相同)。否则 Cast 落入
        // 下方 `_ =>` 通用臂, gen_expr 的交付被当成缓冲区地址 rep movsb, 拷错/
        // 拷 0 (pr69909: `f -= (U)d` 整项变 0, 而单独读 `(U)d[1]` 却正确)。
        let e: &Expr = match e {
            Expr::Cast { ty, e: inner, .. }
                if matches!(ty, Type::Vector(..))
                    && matches!(inner.ty(), Type::Vector(..))
                    && ty.size() == inner.ty().size() =>
            {
                inner.as_ref()
            },
            _ => e,
        };
        let (elem_ty, count) = match e.ty() {
            Type::Vector(ref elem, n) => {
                let et = elem.base.clone();
                (et, n)
            },
            _ => return,
        };
        if let Some((et, n, inits)) = Self::vector_init_from_expr(e) {
            self.gen_vector_init_rvalue(inits, et, n, temp_slot);
            return;
        }
        let elem_size = elem_ty.size();
        let vec_size = elem_size * count;
        let temp_off = self.vector_temp_base(temp_slot, vec_size);
        // 128-bit integer (__int128) 元素: GP 寄存器无法承载, 用 movdqu 处理
        let is_int128_elem = elem_size == 16 && !matches!(elem_ty, Type::Float | Type::Double);
        match e {
            Expr::Ident { name, .. } => {
                if self.is_global_not_local(&name.name) {
                    for i in 0..count {
                        self.emit_global_vector_elem_load(&name.name, i, elem_size);
                        let dst_off = temp_off + (i * elem_size) as i64;
                        // emit_store 的宽度表只到 8B, 16B 元素会被静默丢弃,
                        // 临时槽读到旧值 (pr119318: 全局 __int128 向量参与
                        // `u + c` 时读出错误值)。128 位元素 rax:rdx 分两次存。
                        if elem_size == 16 {
                            self.emit_store(0, dst_off, 8);
                            self.emit_store(2, dst_off + 8, 8);
                        } else {
                            self.emit_store(0, dst_off, elem_size);
                        }
                    }
                    return;
                }
                let var_off = self.var_offset(&name.name);
                if is_int128_elem {
                    // __int128 元素向量: 逐元素拷贝完整 128 位 (rax=低64, rdx=高64).
                    // 之前用单条 movdqu 只搬了 16 字节, 对 256-bit 向量 (2 个元素)
                    // 元素 1 根本没进临时槽, 导致整向量运算读到的元素 1 是陈旧的 0.
                    for i in 0..count {
                        let src_off = var_off + (i * elem_size) as i64;
                        let dst_off = temp_off + (i * elem_size) as i64;
                        self.load_stack_sized(0, src_off, 16); // rax=低64, rdx=高64
                        self.emit_store(0, dst_off, 8); // 低 64
                        self.emit_store(2, dst_off + 8, 8); // 高 64
                    }
                    return;
                }
                let is_float_elem = matches!(elem_ty, Type::Float);
                let is_double_elem = matches!(elem_ty, Type::Double);
                for i in 0..count {
                    let src_off = var_off + (i * elem_size) as i64;
                    if is_float_elem || is_double_elem {
                        self.load_stack_xmm(0, src_off, elem_size, is_float_elem);
                    } else {
                        self.emit_lea_r13(0, src_off);
                        self.emit_load_mem(elem_size);
                    }
                    let dst_off = temp_off + (i * elem_size) as i64;
                    if is_float_elem {
                        self.store_xmm32_stack(0, dst_off);
                    } else if is_double_elem {
                        self.store_xmm64_stack(0, dst_off);
                    } else {
                        self.emit_store(0, dst_off, elem_size);
                    }
                }
            },
            Expr::Binop { op, l, r, .. } => {
                self.gen_vector_binop(*op, l, r, temp_slot);
            },
            Expr::Unary { op, e: inner, .. }
                if matches!(inner.ty(), Type::Vector(_, _))
                    && matches!(op, UnOp::Neg | UnOp::BitNot) =>
            {
                // 一元向量运算: 显式传槽 (嵌套在 binop 操作数求值中时,
                // 顶层硬编码槽 0 会覆盖外层逐元素已写入的结果)
                if let Type::Vector(ref elem_ty, n) = inner.ty() {
                    self.gen_vector_unary_into_slot(*op, inner, &elem_ty.base, n, temp_slot);
                }
            },
            Expr::InitList { inits, .. } => {
                self.gen_vector_init_rvalue(inits, &elem_ty, count, temp_slot);
            },
            Expr::Member { .. } | Expr::Index { .. } | Expr::Deref { .. } => {
                // vector lvalue: 取地址后整块拷贝到临时槽
                // (不能回退 gen_expr: 会递归回本函数)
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
                    )); // mov rsi, rax
                    self.emit_lea_r13(7, temp_off); // rdi = 临时槽
                    self.mov_imm(1, vec_size as i128);
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                    // rep movsb
                }
            },
            Expr::Call { .. } => {
                // vector 返回值有两条交付通道:
                //   - <=16B: xmm0, gen_expr 已存入向量临时槽 0;
                //   - >16B (sret): 结果在 gen_expr 分配的 sret 缓冲,
                //     返回后 rax = 缓冲地址, **槽 0 里什么都没有**。
                // 旧实现无条件按“值已在槽 0”搬运, `bar(...)[0]` 这类
                // sret 向量结果的下标于是读到栈垃圾 (pr117938: 复合字面量
                // 里的 `bar(...)[0]` 得 0xffffffff 而非 0)。
                let mem_ret = Self::needs_memory_return(&e.ty());
                self.gen_expr(e, Self::EVAL_BASE);
                if mem_ret {
                    // rax = sret 缓冲地址: 整块搬到目标槽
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
                    self.emit_lea_r13(7, temp_off); // rdi = 临时槽
                    self.mov_imm(1, vec_size as i128);
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                    // rep movsb
                } else if temp_slot != 0 {
                    let src_off = self.vector_temp_base(0, vec_size);
                    let n_qwords = vec_size.div_ceil(8);
                    for q in 0..n_qwords {
                        self.load_stack(0, src_off + (q * 8) as i64);
                        self.emit_store(0, temp_off + (q * 8) as i64, 8);
                    }
                }
            },
            _ => {
                self.gen_expr(e, Self::EVAL_BASE);
                let total_bytes = elem_size * count;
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
                self.emit_lea_r13(7, temp_off); // rdi = 临时区
                self.mov_imm(1, total_bytes as i128);
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                // rep movsb
            },
        }
    }
    pub(crate) fn gen_vector_store(&mut self, name: &str) {
        let ty = self
            .var_map
            .get(name)
            .map(|(_, ty)| ty.clone())
            .or_else(|| self.lookup_global_info(name).map(|g| g.ty.clone()))
            .unwrap_or(Type::Int);
        let (elem_ty, count) = match ty {
            Type::Vector(ref elem, n) => {
                let et = elem.base.clone();
                (et, n)
            },
            _ => return,
        };
        let elem_size = elem_ty.size();
        let vec_size = elem_size * count;
        let temp_off = self.vector_temp_base(0, vec_size);
        // 局部优先: 参数/局部向量变量可遮蔽同名全局。
        let is_global = self.is_global_not_local(name);
        let is_float_elem = matches!(elem_ty, Type::Float);
        let is_double_elem = matches!(elem_ty, Type::Double);
        for i in 0..count {
            let src_off = temp_off + (i * elem_size) as i64;
            if is_float_elem || is_double_elem {
                self.load_stack_xmm(0, src_off, elem_size, is_float_elem);
            } else {
                self.emit_insn(&Insn::lea_reg_base_disp(0, 13, src_off as i32)); // lea rax, [r13 + src_off]
                self.emit_load_mem(elem_size);
            }
            if is_global {
                self.emit_global_vector_elem_store(
                    name,
                    i,
                    elem_size,
                    is_float_elem,
                    is_double_elem,
                );
            } else {
                let var_off = self.var_offset(name);
                let dst_off = var_off + (i * elem_size) as i64;
                if is_float_elem {
                    self.store_xmm32_stack(0, dst_off);
                } else if is_double_elem {
                    self.store_xmm64_stack(0, dst_off);
                } else {
                    self.emit_store(0, dst_off, elem_size);
                }
            }
        }
    }
    pub(crate) fn gen_vector_to_temp(&mut self, e: &Expr, temp_slot: usize) {
        if let Some((elem_ty, n, inits)) = Self::vector_init_from_expr(e) {
            self.gen_vector_init_rvalue(inits, elem_ty, n, temp_slot);
            return;
        }
        match e {
            Expr::Binop { op, l, r, .. } if matches!(e.ty(), Type::Vector(_, _)) => {
                self.gen_vector_binop(*op, l, r, temp_slot);
            },
            Expr::InitList { inits, .. } => {
                if let Type::Vector(elem_ty, n) = e.ty() {
                    self.gen_vector_init_rvalue(inits, &elem_ty.base, n, temp_slot);
                }
            },
            _ => self.gen_vector_load_into_slot(e, temp_slot),
        }
    }
    pub(crate) fn gen_vector_unary_into_slot(
        &mut self,
        op: UnOp,
        e: &Expr,
        elem_ty: &Type,
        count: usize,
        result_slot: usize,
    ) {
        let elem_size = elem_ty.size();
        let vec_size = elem_size * count;
        let result_off = self.vector_temp_base(result_slot, vec_size);
        if self.gen_lvalue_addr(e, Self::EVAL_BASE) {
            // 保存源地址到 rcx (后续 load/store 会破坏 rax)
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
        } else {
            // rvalue 内层 (如 -(-a)): 物化到更深的槽, 逐元素从那里读
            self.gen_vector_load_into_slot(e, result_slot + 1);
            let src_off = self.vector_temp_base(result_slot + 1, vec_size);
            self.emit_lea_r13(6, src_off); // rsi = 源
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        1,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )); // mov rcx, rsi
        }
        for i in 0..count {
            let off = (i * elem_size) as i64;
            // 加载元素到 rax: 从 [rcx+off]
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                1,
                off as i32,
            )); // mov rax, [rcx+off]
                // 应用操作
            match op {
                UnOp::Neg => {
                    self.emit_insn(&Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Neg,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                    )); // neg rax
                },
                UnOp::BitNot => {
                    self.emit_insn(&Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Not,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                    )); // not rax
                },
                _ => {},
            }
            // 存储到结果槽
            self.emit_store(0, result_off + off, elem_size);
        }
        // rax 指向结果
        self.emit_lea_r13(0, result_off);
    }
    fn store_vector_elem_xmm(&mut self, xmm: u8, off: i64, elem_size: usize, is_float: bool) {
        if is_float {
            self.store_xmm32_stack(xmm, off);
        } else if elem_size == 8 {
            self.store_xmm64_stack(xmm, off);
        } else {
            self.store_xmm32_stack(xmm, off);
        }
    }
    fn try_vector_binop_xmm(
        &mut self,
        op: BinOp,
        l: &Expr,
        r: &Expr,
        result_slot: usize,
        result_off: i64,
        _elem_ty: &Type,
        count: usize,
        elem_size: usize,
        is_float: bool,
        is_double: bool,
    ) -> bool {
        let vec_size = elem_size * count;
        // 先**判定**走哪条 SSE 打包指令 (纯判定, 无副作用); 不支持就在物化
        // 操作数之前返回 false。绝不可先物化再判定: 物化会求值带副作用的向量
        // rvalue (`*v++`), 先物化后知 unsupported 已让副作用发生, 回退标量路径
        // 会再次物化 ⇒ 指针多移 / 取值错位 (pr52407: (8,Mul) 无 pmullq, SSE2
        // 不支持 64 位打包乘, 必须整路回退标量, 且一次副作用都不该发生)。
        enum Plan {
            Arith(SimdArithOp, SimdWidth),
            Pmulld,
        }
        let plan: Plan = if is_float {
            // packed single: addps/subps/mulps/divps (P11 Bucket B typed).
            match op {
                BinOp::Add => Plan::Arith(SimdArithOp::Addps, SimdWidth::PS),
                BinOp::Sub => Plan::Arith(SimdArithOp::Subps, SimdWidth::PS),
                BinOp::Mul => Plan::Arith(SimdArithOp::Mulps, SimdWidth::PS),
                BinOp::Div => Plan::Arith(SimdArithOp::Divps, SimdWidth::PS),
                _ => return false,
            }
        } else if is_double {
            // packed double: addpd/subpd/mulpd/divpd (P11 Bucket B typed).
            match op {
                BinOp::Add => Plan::Arith(SimdArithOp::Addpd, SimdWidth::PD),
                BinOp::Sub => Plan::Arith(SimdArithOp::Subpd, SimdWidth::PD),
                BinOp::Mul => Plan::Arith(SimdArithOp::Mulpd, SimdWidth::PD),
                BinOp::Div => Plan::Arith(SimdArithOp::Divpd, SimdWidth::PD),
                _ => return false,
            }
        } else {
            // 整数向量: SSE2 packed integer
            match (elem_size, op) {
                (4, BinOp::Add) => Plan::Arith(SimdArithOp::PAdd, SimdWidth::D), // paddd
                (4, BinOp::Sub) => Plan::Arith(SimdArithOp::PSub, SimdWidth::D), // psubd
                (4, BinOp::Mul) => Plan::Pmulld,                                 // pmulld
                (8, BinOp::Add) => Plan::Arith(SimdArithOp::PAdd, SimdWidth::Q), // paddq
                (8, BinOp::Sub) => Plan::Arith(SimdArithOp::PSub, SimdWidth::Q), // psubq
                (2, BinOp::Add) => Plan::Arith(SimdArithOp::PAdd, SimdWidth::W), // paddw
                (2, BinOp::Sub) => Plan::Arith(SimdArithOp::PSub, SimdWidth::W), // psubw
                (1, BinOp::Add) => Plan::Arith(SimdArithOp::PAdd, SimdWidth::B), // paddb
                (1, BinOp::Sub) => Plan::Arith(SimdArithOp::PSub, SimdWidth::B), // psubb
                (_, BinOp::And) => Plan::Arith(SimdArithOp::Pand, SimdWidth::O), // pand
                (_, BinOp::Or) => Plan::Arith(SimdArithOp::Por, SimdWidth::O),   // por
                (_, BinOp::Xor) => Plan::Arith(SimdArithOp::Pxor, SimdWidth::O), // pxor
                _ => return false, // 不支持的组合回退标量路径
            }
        };
        // 支持: 这才物化左右操作数 (副作用在此发生, 且整路只此一次)。
        // 临时槽 = 结果槽+1 / 结果槽+2: 嵌套 binop 时操作数自身结果写入更深
        // 槽, 不会覆盖本层已物化的另一个操作数或结果槽。
        let l_slot = result_slot + 1;
        let r_slot = result_slot + 2;
        self.gen_vector_load_into_slot(l, l_slot);
        self.gen_vector_load_into_slot(r, r_slot);
        let left_off = self.vector_temp_base(l_slot, vec_size);
        let right_off = self.vector_temp_base(r_slot, vec_size);

        // movdqu xmm0, [r13 + left_off]
        self.emit_movdqu_r13_to_xmm(0, left_off);
        // movdqu xmm1, [r13 + right_off]
        self.emit_movdqu_r13_to_xmm(1, right_off);

        match plan {
            Plan::Arith(sop, w) => {
                self.emit_insn(&Insn::simd_arith_reg(sop, w, 0, 1));
            },
            Plan::Pmulld => {
                self.emit_insn(&Insn::pmulld_xmm(0, 1)); // pmulld xmm0, xmm1
            },
        }

        // movdqu [r13 + result_off], xmm0
        self.emit_movdqu_xmm_to_r13(0, result_off);
        true
    }
    fn vector_init_from_expr(e: &Expr) -> Option<(&Type, usize, &[InitItem])> {
        // 递归剥掉 Cast 包装: (V2SI_d)(V2SI_u){0,1} → Cast → Cast → InitList
        let mut cur = e;
        loop {
            break match cur {
                Expr::CompoundLit {
                    ty: Type::Vector(elem, n),
                    inits,
                    ..
                } => Some((&elem.base, *n, inits.as_slice())),
                Expr::InitList {
                    inits,
                    ty: Type::Vector(elem, n),
                    ..
                } => Some((&elem.base, *n, inits.as_slice())),
                Expr::Cast { e: inner, .. } => {
                    cur = inner.as_ref();
                    continue;
                },
                _ => None,
            };
        }
    }
}
