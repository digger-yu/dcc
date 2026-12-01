// src/codegen/x86_64/emit/expr/compound.rs
// 复合/组合表达式 codegen (gen_expr 中的 Expr::Comma / Expr::Cond / ComplexLit /
// CompoundLit / InitList rvalue arm)。
//
// 本文件由 mod.rs 逐字搬迁而来 (batch F3~F8): arm body 原样剪切进 `impl Codegen`
// 新方法, 缩进层级与 gen_expr 内层 match 完全一致, 语义 diff 为 0。
// 旧影子 `gen_compound_expr` / `gen_ternary_operator` 自由函数 (unimplemented!
// 占位, 与生产 Cond arm 的 emit_truth_flags 约定不一致) 已按"以生产代码为准"作废。

use crate::ast::{Expr, InitItem, Type};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AggDst, Codegen, JumpKind};

impl Codegen {
    /// gen_expr Comma 分支 (batch F3 逐字搬迁: Expr::Comma arm)。
    pub fn gen_expr_comma(&mut self, e: &Expr, dst: u8) {
        if let Expr::Comma { l, r, .. } = e {
            // 逗号运算符: 求值 lhs 丢弃, 求值 rhs 结果放入 dst
            self.gen_expr(l, Self::EVAL_BASE);
            self.gen_expr(r, dst);
        }
    }

    /// gen_expr 三元条件分支 (batch F4 逐字搬迁: Expr::Cond arm)。
    pub fn gen_expr_cond(&mut self, e: &Expr, dst: u8) {
        if let Expr::Cond {
            cond, then_, else_, ..
        } = e
        {
            let ty = e.ty();
            // 聚合三元 (`c ? s1 : s2`) 的值是一整个对象, 装不进 rax(:rdx)。
            // 交付形态与复合字面量 / 链式赋值 / 语句表达式同一条轴
            // (`rvalue_is_buffer_addr`): 选中支整块拷进帧内临时槽, dst = 槽地址。
            // 旧分发把两支按标量落进 dst, 只有首个 8 字节是真数据, 其余是残值:
            // lemon parser 的
            // `yymsp[-10].minor.yy0 = (…n==0 ? yymsp[-7].minor.yy0 : yymsp[-6].minor.yy0);`
            // 于是把 `Token.n` 留成垃圾, sqlite3 的 CREATE TRIGGER 按 7.9MB
            // 调 sqlite3DbStrNDup (段错误或假 OOM)。
            if Self::cond_materializes_aggregate(&ty) {
                let slot = self.alloc_sret_slot(ty.size());
                let agg = AggDst::Local {
                    off: slot,
                    vla: None,
                };
                let le = self.fresh_label();
                let lend = self.fresh_label();
                self.gen_cond_jump_to(cond, &le, false);
                self.gen_aggregate_assign_to(&agg, &ty, then_);
                self.jmp_rel32(&lend, JumpKind::Jmp);
                self.label(&le);
                self.gen_aggregate_assign_to(&agg, &ty, else_);
                self.label(&lend);
                self.emit_lea_r13(dst, slot);
                return;
            }
            let le = self.fresh_label();
            let lend = self.fresh_label();
            let then_ty = then_.ty();
            let else_ty = else_.ty();
            self.gen_cond_jump_to(cond, &le, false);
            self.gen_expr(then_, dst);
            // 两支类型不同时必须各自归一到 `?:` 的结果类型。旧版直接落 dst，
            // `e ? e : 4.0 < -c` 的 int 分支把 0/1 留在 rax 而 xmm0 仍是 4.0，
            // 于是 -0.0 分支被误判为真（pr126637 运行期死循环）。
            self.convert_implicit_value_in_reg(dst, &ty, &then_ty);
            self.jmp_rel32(&lend, JumpKind::Jmp);
            self.label(&le);
            self.gen_expr(else_, dst);
            self.convert_implicit_value_in_reg(dst, &ty, &else_ty);
            self.label(&lend);
        }
    }

    /// gen_expr 复合字面量分支 (batch F7 逐字搬迁: Expr::CompoundLit arm)。
    /// (type){...}: 栈上分配可变内存, 初始化后返回地址到 dst。
    pub fn gen_expr_compound_lit(&mut self, e: &Expr, dst: u8) {
        if let Expr::CompoundLit { ty, inits, span } = e {
            if let Type::Vector(elem_ty, n) = ty {
                self.gen_vector_init_rvalue(inits, &elem_ty.base, *n, 0);
                let vec_size = elem_ty.base.size() * n;
                let temp_off = self.vector_temp_base(0, vec_size);
                self.emit_lea_r13(dst, temp_off);
                return;
            }
            // 复合字面量: (type){...} - 在栈上分配可变内存, 初始化后返回地址
            // 用唯一名称注册到 var_map, 复用 register_var 的栈分配逻辑。名字后缀用发射序
            // 而不是 `pos()`（已发射字节数），见 `Codegen::next_late_site` 的注释。
            let compound_name = format!("__compound_lit_{}", self.next_late_site());
            if std::env::var_os("DCC_LATE_ALLOC").is_some() {
                eprintln!(
                    "CFLIT func={} at {}:{} ty={:?} slots={}",
                    self.current_func_name,
                    span.line,
                    span.col,
                    ty,
                    Self::var_alloc_slots(ty)
                );
            }
            let base_offset = self.register_var(&compound_name, ty);
            // 生成初始化代码
            self.gen_init_list_at(base_offset, ty, inits);
            // dst = r13 + base_offset (compound lit address)
            self.emit_lea_r13(dst, base_offset);
        }
    }

    /// gen_expr 初始化列表 rvalue 分支 (batch F7 逐字搬迁: Expr::InitList arm)。
    /// 向量 / 标量 brace 初始化 / 不支持类型 (ud2) 三路由。
    pub fn gen_expr_init_list(&mut self, e: &Expr, dst: u8) {
        if let Expr::InitList { inits, .. } = e {
            if let Type::Vector(elem_ty, n) = e.ty() {
                self.gen_vector_init_rvalue(inits, &elem_ty.base, n, 0);
                // rax 指向临时槽, 供后续 aggregate_assign 使用
                let vec_size = elem_ty.base.size() * n;
                let temp_off = self.vector_temp_base(0, vec_size);
                self.emit_lea_r13(0, temp_off);
            } else if e.ty().is_arith() || e.ty().is_ptr() || matches!(e.ty(), Type::Bool) {
                // 标量初始化列表 (如 `int x = {1};` 或带 brace 的复合字面量):
                // 第一个元素就是要赋的值, 后续 (C99 6.7.8/11) 只能是 0
                if let Some(first) = inits.first() {
                    let v = match first {
                        InitItem::Expr(ex) => ex,
                        InitItem::Designated { value, .. } => value,
                    };
                    self.gen_expr(v, dst);
                } else {
                    self.mov_imm(dst, 0);
                }
            } else {
                self.expr_warn(
                    e,
                    &format!(
                        "codegen unsupported InitList rvalue for {:?}; emitted as ud2",
                        e.ty()
                    ),
                );
                self.emit_insn(&Insn::ud2()); // ud2
                self.mov_imm(dst, 0);
            }
        }
    }

    /// gen_expr 复数字面量分支 (batch F9 逐字搬迁: Expr::ComplexLit arm)。
    pub fn gen_expr_complex_lit(&mut self, e: &Expr, _dst: u8) {
        match e {
            Expr::ComplexLit { real, imag, ty, .. } => {
                // C99 虚数字面量 (4.0i / 3j): 实部 → xmm0, 整个复数对写入
                // 帧临时区 result_off (与 gen_complex_binop 结果布局一致),
                // 供后续整体赋值 / __real__ / __imag__ 读取。
                let inner = match ty {
                    Type::Complex(i) => i.base.clone(),
                    _ => Type::Double,
                };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                if matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                    self.gen_float_imm_load(*real, &inner); // xmm0 = 实部
                    self.gen_float_store_at(result_off, &inner);
                    self.gen_float_imm_load(*imag, &inner); // xmm0 = 虚部
                    self.gen_float_store_at(result_off + inner_sz, &inner);
                    // 实部重新载入结果通道 (结果约定)。SSE 内型 (f/d/_Float128)
                    // 这一步是 `movss/movsd/movupd xmm0, [rip+c]`，无副作用；
                    // `long double` 的值通道是 **x87 st(0)**，`gen_float_imm_load`
                    // 发的是 `fldt`（压栈），而这里没有任何消费方会把 st(0) 弹掉
                    // —— 分量握手全走 result_off 内存对。于是每求值一个复数字面量
                    // 就永久漏 1 枚 x87 栈项（8 项满后回绕，后续 `fstpt` 写出
                    // 0xFFFFC000… 的 indefinite 值）。实测 `_Complex long double`
                    // s3.c = 11+12i 的虚部读到 -nan；连续 6 个复数字面量赋值后
                    // 触发（compat/struct-by-value-18 的 testva 第三分量）。
                    if !self.float_in_st0(&inner) {
                        self.gen_float_imm_load(*real, &inner);
                    }
                } else {
                    // 整数内型 (_Complex int/short/char):
                    // 实部/虚部按类型宽度存储, 避免 store_stack(8B)
                    // 在 isz < 8 时覆盖相邻虚部槽.
                    self.mov_imm(0, real.as_f64() as i128);
                    self.emit_store(0, result_off, inner_sz as usize);
                    self.mov_imm(0, imag.as_f64() as i128);
                    self.emit_store(0, result_off + inner_sz, inner_sz as usize);
                    self.mov_imm(0, real.as_f64() as i128);
                }
                // rax = 指向 complex 值 (spill_complex_operand / 整体赋值
                // 从 rax rep movsb 物化; 浮点路径 rax 已被 imm 加载破坏)
                self.emit_lea_r13(0, result_off);
            },
            Expr::ComplexIntLit { real, imag, ty, .. } => {
                // 整型虚数字面量 (3j / 9007199254740993j): 分量是精确
                // i128，按类型宽度直存，严禁经 f64 中转（|i| >= 2^53 丢精度）。
                let inner = match ty {
                    Type::Complex(i) => i.base.clone(),
                    other => other.clone(),
                };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                self.mov_imm(0, *real);
                self.emit_store(0, result_off, inner_sz as usize);
                self.mov_imm(0, *imag);
                self.emit_store(0, result_off + inner_sz, inner_sz as usize);
                self.mov_imm(0, *real);
                self.emit_lea_r13(0, result_off);
            },
            _ => {},
        }
    }
}
