// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::BinOp;
use crate::codegen::riscv64::codegen::{
    float_bits, is_complex_ty, is_float_ty, is_vector_ty, trunc_i32, value_type_size,
    Riscv64Codegen,
};
use crate::ir::{ExprKind, ExprLiteral, TypedExpr, ValueType};

/// 求值期间是否会破坏 `fa1`（浮点二元运算的"左值寄存器"）。
///
/// `fa1` 是 caller-saved：右子树里只要有函数调用，我们摆在 `fa1` 的左值就没了；
/// 而右子树自己若含浮点二元运算，它内部也要用 `fa1` 当左值暂存。两种情况下
/// 左值都必须先落栈，其余情况直接 `fsgnj` 搬一下即可 —— 省掉一次
/// `fsd`+`fld` 往返（`dadd` 的 `fld` 条数因此从 3 回到 2）。
fn rhs_clobbers_fa1(expr: &TypedExpr) -> bool {
    if matches!(expr.kind, ExprKind::Call | ExprKind::VaArg { .. }) {
        return true;
    }
    if matches!(expr.kind, ExprKind::Binary(_)) && is_float_ty(&expr.ty) {
        return true;
    }
    expr.children.iter().any(rhs_clobbers_fa1)
}

impl Riscv64Codegen {
    pub(crate) fn gen_float_expr(&mut self, expr: &TypedExpr) -> bool {
        match &expr.kind {
            ExprKind::Constant => {
                match &expr.literal {
                    Some(ExprLiteral::Float(v)) => {
                        // 按目标格式装载: double 字面量必须是 8 字节 + fld,
                        // 否则 fadd.d 读到的会是按 f32 截断的位型。
                        if float_bits(&expr.ty) == 64 {
                            self.load_double_fa0(v.as_f64());
                        } else {
                            self.load_float_fa0(v.as_f64() as f32);
                        }
                        return true;
                    },
                    // 整型字面量出现在浮点上下文（`(double)3` 常量折叠后的形态）:
                    // 先按整数装进 a0, 再按数值范围选 fcvt 变体。
                    Some(ExprLiteral::Int(v)) => {
                        let v = *v;
                        let d = float_bits(&expr.ty) == 64;
                        if v >= i128::from(i32::MIN) && v <= i128::from(i32::MAX) {
                            self.li_a0(v as i32);
                            if d {
                                self.emit_fcvt_d_w(10, 10)
                            } else {
                                self.emit_fcvt_s_w(10, 10)
                            }
                        } else if v >= 0 && v <= i128::from(u32::MAX) {
                            self.li_a0(v as u32 as i32);
                            if d {
                                self.emit_fcvt_d_wu(10, 10)
                            } else {
                                self.emit_fcvt_s_wu(10, 10)
                            }
                        } else if v >= 0 && v <= i128::from(u64::MAX) {
                            self.load_const64_a0(v as u64);
                            if d {
                                self.emit_fcvt_d_lu(10, 10)
                            } else {
                                self.emit_fcvt_s_lu(10, 10)
                            }
                        } else {
                            self.load_const64_a0(v as i64 as u64);
                            if d {
                                self.emit_fcvt_d_l(10, 10)
                            } else {
                                self.emit_fcvt_s_l(10, 10)
                            }
                        }
                        return true;
                    },
                    // 字符串常量出现在浮点上下文属前端异常：按整数路径给地址
                    Some(ExprLiteral::Str(_)) => {
                        return self.gen_expr(expr);
                    },
                    None => {},
                }
            },
            // 浮点一元负号/绝对值: -x 用 fsgnjn fd, x, x（不需要 fsub）
            ExprKind::Unary(op) if !expr.children.is_empty() => {
                self.gen_float_expr(&expr.children[0]);
                if matches!(op, crate::ast::UnOp::Neg) {
                    if float_bits(&expr.ty) == 64 {
                        self.emit_fneg_d(10, 10);
                    } else {
                        self.emit_fneg_s(10, 10);
                    }
                }
                return true;
            },
            ExprKind::Binary(op) if expr.children.len() >= 2 => {
                let bits = float_bits(&expr.ty);
                // 两侧都归一化到本节点格式: 混合算术里的整数操作数
                // (`d * 2`) 与单双混用都靠这一步转对。
                // 侧别归一化后才搬左值：`fsgnj.s` 只搬低 32 位，混用格式时会丢
                // 高位，所以这里必须按本节点的 `bits` 选 .s / .d 形式。
                self.gen_float_operand(&expr.children[0], bits);
                if rhs_clobbers_fa1(&expr.children[1]) {
                    // 右子树会动 fa1（含调用或含浮点二元）：左值先落栈，
                    // 右值求完再取回 fa1。
                    let lhs_slot = self.alloc_local("<fbin_lhs>", 8);
                    self.emit_fsd(10, 2, lhs_slot);
                    self.gen_float_operand(&expr.children[1], bits);
                    self.emit_fld(11, 2, lhs_slot);
                } else {
                    // 右子树不碰 fa1：直接搬过去，省掉 fsd/fld 往返。
                    if bits == 64 {
                        self.emit_fsgnj_d(11, 10, 10);
                    } else {
                        self.emit_fsgnj_s(11, 10, 10);
                    }
                    self.gen_float_operand(&expr.children[1], bits);
                }
                // Now fa0 = right, fa1 = left
                self.float_binop_fa0(*op, &expr.ty);
                return true;
            },
            // 浮点型 __builtin_va_arg(ap, double) — fa0..fa7 已在入口保存到 va_save_base+64
            ExprKind::VaArg { ap, .. } => {
                self.gen_va_arg_float(ap);
                return true;
            },
            // 浮点返回值沿用普通调用路径；RISC-V ABI 约定结果留在 fa0。
            ExprKind::Call if !expr.children.is_empty() => {
                self.gen_call(expr);
                return true;
            },
            // Float local variable: load from stack to fa0
            ExprKind::Local(ref name) => {
                if let Some(&off) = self.locals.get(name) {
                    // Use FLW for 32-bit float, FLD for 64-bit double
                    let bits = match &expr.ty {
                        ValueType::Float { bits } => *bits,
                        _ => 32,
                    };
                    if bits <= 32 {
                        // FLW fa0, off(sp)
                        let imm = off as u32 & 0xfff;
                        let insn = imm << 20 | 2 << 15 | 0b010 << 12 | 10 << 7 | 0x07;
                        self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn));
                    } else {
                        self.emit_fld(10, 2, off);
                    }
                    return true;
                }
                // 全局浮点对象: 取地址后按格式装载（此前落到下面"给 0.0"的兜底，
                // 读 `double gd` 恒得 0）
                if self.global_rodata.contains_key(name) {
                    self.load_global_addr_a0(name);
                    if float_bits(&expr.ty) == 64 {
                        self.emit_fld(10, 10, 0);
                    } else {
                        self.emit_flw(10, 10, 0);
                    }
                    return true;
                }
                // Local not found in locals map - might be a function parameter
                // or global. Fall through to gen_expr for handling.
                if !is_float_ty(&expr.ty) && !is_vector_ty(&expr.ty) && self.gen_expr(expr) {
                    self.emit_fcvt_s_w_fa0();
                    return true;
                }
                // For float-typed locals not in map, just load 0.0
                self.load_float_fa0(0.0);
                return true;
            },
            // Float conditional: cond ? true_val : false_val
            ExprKind::Conditional if expr.children.len() >= 3 => {
                let lbl_false = self.fresh_label(".Lflt_cond_f");
                let lbl_end = self.fresh_label(".Lflt_cond_end");
                self.gen_expr(&expr.children[0]);
                self.beqz_a0(&lbl_false);
                self.gen_float_expr(&expr.children[1]);
                self.j(&lbl_end);
                self.label(&lbl_false);
                self.gen_float_expr(&expr.children[2]);
                self.label(&lbl_end);
                return true;
            },
            // Float assignment: evaluate rhs and store to lhs
            ExprKind::Assign if expr.children.len() >= 2 => {
                self.gen_float_expr(&expr.children[1]);
                let lhs = &expr.children[0];
                let bits = match &lhs.ty {
                    ValueType::Float { bits } => *bits,
                    _ => 32,
                };
                // 快路径: 局部标量 / 局部结构体成员（地址是编译期常量偏移）
                if let ExprKind::Local(ref name) = &lhs.kind {
                    if let Some(&off) = self.locals.get(name) {
                        if bits <= 32 {
                            // 别手搓 S 型编码: FSW 的 imm 要拆成 [11:5]/[4:0]，
                            // 整段 `imm << 20` 会写进 rs2 字段（旧写法把值存到
                            // 固定的 10(sp)，于是 `s += x` 永远不落到 s 的槽）。
                            self.emit_fsw(10, 2, off);
                        } else {
                            self.emit_fsd(10, 2, off);
                        }
                        return true;
                    }
                }
                // 快路径只适用于"结构体**值**局部"的成员（地址 = sp+off+field）。
                // `it->price`（局部是**指针**）必须走下面的通用左值路径，
                // 否则会写进指针变量自己的栈槽，把栈写坏。
                if let ExprKind::Member(ref field_name) = &lhs.kind {
                    if !lhs.children.is_empty()
                        && matches!(lhs.children[0].ty, ValueType::Aggregate { .. })
                    {
                        if let ExprKind::Local(ref name) = &lhs.children[0].kind {
                            if let Some(&off) = self.locals.get(name) {
                                let struct_name = match &lhs.children[0].ty {
                                    ValueType::Aggregate { name, .. } => Some(name.clone()),
                                    _ => None,
                                };
                                let field_off = struct_name
                                    .and_then(|name| {
                                        self.aggregate_fields.get(&name).and_then(|(fields, _)| {
                                            crate::ast::find_field(fields, field_name)
                                                .map(|(f, extra)| f.offset + extra)
                                        })
                                    })
                                    .unwrap_or(0);
                                if bits <= 32 {
                                    self.emit_fsw(10, 2, off + field_off as i32);
                                } else {
                                    self.emit_fsd(10, 2, off + field_off as i32);
                                }
                                return true;
                            }
                        }
                    }
                }
                // 通用左值（全局标量/下标/解引用/指针成员）: 值先落栈
                // （求地址的过程可能破坏 fa0），再按左值地址写回。
                let slot = self.alloc_local("<fasgn>", 8);
                self.emit_fsd(10, 2, slot);
                self.gen_lvalue_addr(lhs);
                self.emit_fld(10, 2, slot);
                if bits <= 32 {
                    self.emit_fsw(10, 10, 0);
                } else {
                    self.emit_fsd(10, 10, 0);
                }
                return true;
            },
            // Float member access: load from struct field
            ExprKind::Member(ref field_name) if !expr.children.is_empty() => {
                let child = &expr.children[0];
                // 只有"结构体**值**局部 + 编译期字段偏移"才能直接用 sp+off。
                // `it->price`（局部是指针）必须走下面的左值地址路径。
                if let ExprKind::Local(ref name) = child.kind {
                    if matches!(child.ty, ValueType::Aggregate { .. }) {
                        if let Some(&off) = self.locals.get(name) {
                            let struct_name = match &child.ty {
                                ValueType::Aggregate { name, .. } => Some(name.clone()),
                                _ => None,
                            };
                            let field_off = struct_name
                                .and_then(|name| {
                                    self.aggregate_fields.get(&name).and_then(|(fields, _)| {
                                        crate::ast::find_field(fields, field_name)
                                            .map(|(f, extra)| f.offset + extra)
                                    })
                                })
                                .unwrap_or(0);
                            let bits = match &expr.ty {
                                ValueType::Float { bits } => *bits,
                                _ => 32,
                            };
                            if bits <= 32 {
                                self.emit_flw(10, 2, off + field_off as i32);
                            } else {
                                self.emit_fld(10, 2, off + field_off as i32);
                            }
                            return true;
                        }
                    }
                }
                // 非"局部结构体"的成员访问（`p[i].f`、`(*p).f`、全局结构体成员）:
                // 一律走左值地址再按格式装载。
                self.gen_lvalue_addr(expr);
                if float_bits(&expr.ty) == 64 {
                    self.emit_fld(10, 10, 0);
                } else {
                    self.emit_flw(10, 10, 0);
                }
                return true;
            },
            // 浮点下标/解引用 (`double a[]; a[i]`、`*p`): 先算地址再装载
            ExprKind::Index | ExprKind::Dereference => {
                self.gen_lvalue_addr(expr);
                if float_bits(&expr.ty) == 64 {
                    self.emit_fld(10, 10, 0);
                } else {
                    self.emit_flw(10, 10, 0);
                }
                return true;
            },
            // Cast: float→float / float→int / int→float
            ExprKind::Cast if !expr.children.is_empty() => {
                let child = &expr.children[0];
                if is_float_ty(&child.ty) && !is_float_ty(&expr.ty) {
                    // Float → Int: 交给 gen_expr（按目标整数宽度选 fcvt）
                    return self.gen_expr(expr);
                }
                if is_float_ty(&child.ty) && is_float_ty(&expr.ty) {
                    // Float → Float: (float)d 要 fcvt.s.d, (double)f 要 fcvt.d.s
                    self.gen_float_expr(child);
                    let src_bits = float_bits(&child.ty);
                    let dst_bits = float_bits(&expr.ty);
                    if src_bits == 64 && dst_bits <= 32 {
                        self.emit_fcvt_s_d(10, 10);
                    } else if src_bits <= 32 && dst_bits == 64 {
                        self.emit_fcvt_d_s(10, 10);
                    }
                    return true;
                }
                // Target is float: evaluate child (integer in a0)
                self.gen_expr(child);
                if is_float_ty(&expr.ty) {
                    // Int → Float: 宽度(32/64) × 符号 × 目标格式(.s/.d) 共 8 种
                    let (src_bits, src_signed) = match &child.ty {
                        ValueType::Integer { bits, signed } => (*bits as u32, *signed),
                        ValueType::Pointer(_) => (64, false),
                        _ => (32, true),
                    };
                    let dst_double = float_bits(&expr.ty) == 64;
                    match (src_bits <= 32, src_signed, dst_double) {
                        (true, true, false) => self.emit_fcvt_s_w(10, 10),
                        (true, false, false) => self.emit_fcvt_s_wu(10, 10),
                        (false, true, false) => self.emit_fcvt_s_l(10, 10),
                        (false, false, false) => self.emit_fcvt_s_lu(10, 10),
                        (true, true, true) => self.emit_fcvt_d_w(10, 10),
                        (true, false, true) => self.emit_fcvt_d_wu(10, 10),
                        (false, true, true) => self.emit_fcvt_d_l(10, 10),
                        (false, false, true) => self.emit_fcvt_d_lu(10, 10),
                    }
                }
                return true;
            },
            _ => {
                // expr.ty 已是 float/vector 时不能再回 gen_expr (死循环).
                if !is_float_ty(&expr.ty) && !is_vector_ty(&expr.ty) && self.gen_expr(expr) {
                    self.emit_fcvt_s_w_fa0();
                    return true;
                }
            },
        }
        // Unsupported float expression: emit diagnostic and load 0.0
        let span = expr.span.clone();
        let mut diag = crate::diagnostics::Diagnostic::err(
            "E0314",
            format!("unsupported float IR expression on riscv64: {:?}", expr.kind),
            span,
        );
        diag.hint = Some("add handling in gen_float_expr".to_string());
        self.diagnostics.push(diag);
        self.load_float_fa0(0.0);
        false
    }

    pub(crate) fn gen_vector_expr(&mut self, expr: &TypedExpr) -> bool {
        match &expr.kind {
            ExprKind::Binary(op) if expr.children.len() >= 2 => {
                self.gen_vector_expr(&expr.children[0]);
                self.mv_a1_a0();
                self.gen_vector_expr(&expr.children[1]);
                self.binop_a0_a1(
                    *op,
                    matches!(&expr.children[0].ty, ValueType::Integer { signed: true, .. }),
                );
                return true;
            },
            ExprKind::Local(ref name) => {
                if let Some(&off) = self.locals.get(name) {
                    let sz = value_type_size(&expr.ty).clamp(1, 8);
                    self.emit_load_sz(10, 2, off, sz);
                } else {
                    self.li_a0(0);
                }
                return true;
            },
            ExprKind::Constant => {
                if let Some(ExprLiteral::Int(v)) = expr.literal {
                    self.li_a0(trunc_i32(v) as i32);
                } else {
                    self.li_a0(0);
                }
                return true;
            },
            ExprKind::Cast if !expr.children.is_empty() => {
                let child = &expr.children[0];
                if is_vector_ty(&child.ty) {
                    self.gen_vector_expr(child);
                } else {
                    self.gen_expr(child);
                }
                return true;
            },
            ExprKind::Assign if expr.children.len() >= 2 => {
                self.gen_vector_expr(&expr.children[1]);
                if let ExprKind::Local(ref name) = expr.children[0].kind {
                    if let Some(&off) = self.locals.get(name) {
                        self.store_a0(off);
                    }
                }
                return true;
            },
            ExprKind::Call if !expr.children.is_empty() => {
                self.gen_call(expr);
                return true;
            },
            ExprKind::Conditional if expr.children.len() >= 3 => {
                let false_label = self.fresh_label("Lvec_false");
                let end_label = self.fresh_label("Lvec_end");
                self.gen_expr(&expr.children[0]);
                self.beqz_a0(&false_label);
                self.gen_vector_expr(&expr.children[1]);
                self.j(&end_label);
                self.label(&false_label);
                self.gen_vector_expr(&expr.children[2]);
                self.label(&end_label);
                return true;
            },
            _ => {
                self.li_a0(0);
            },
        }
        false
    }

    /// Generate code for complex type expressions.
    /// Complex values are stored as (real, imag) pairs:
    /// - Function return: fa0 = real, fa1 = imag
    /// - Local variable: [sp, #off] = real, [sp, #off+inner_size] = imag
    /// - Memory layout: real at lower address, imag at higher address
    pub(crate) fn gen_complex_expr(&mut self, expr: &TypedExpr) -> bool {
        let inner_size = match &expr.ty {
            ValueType::Complex(inner) => value_type_size(inner),
            _ => return false,
        };
        match &expr.kind {
            // Complex local variable: load both parts into fa0, fa1
            ExprKind::Local(ref name) => {
                if let Some(&off) = self.locals.get(name) {
                    // Load real part into fa0
                    if inner_size <= 4 {
                        // FLW fa0, off(sp)
                        let imm = off as u32 & 0xfff;
                        let insn = imm << 20 | 2 << 15 | 0b010 << 12 | 10 << 7 | 0x07;
                        self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn));
                        // FLW fa1, off+inner_size(sp)
                        let imm2 = (off + inner_size as i32) as u32 & 0xfff;
                        let insn2 = imm2 << 20 | 2 << 15 | 0b010 << 12 | 11 << 7 | 0x07;
                        self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn2));
                    } else {
                        self.emit_fld(10, 2, off);
                        self.emit_fld(11, 2, off + inner_size as i32);
                    }
                    return true;
                }
                // Unknown local: zero both parts
                self.load_float_fa0(0.0);
                self.mv_fa1_fa0();
                self.load_float_fa0(0.0);
                return true;
            },
            // Complex constant: real = literal, imag = 0
            ExprKind::Constant => {
                if let Some(ExprLiteral::Float(v)) = expr.literal {
                    self.load_float_fa0(v.as_f64() as f32);
                    self.mv_fa1_fa0(); // save real to fa1
                    self.load_float_fa0(0.0); // imag = 0
                                              // Swap: fa0 should be real, fa1 should be imag
                                              // Actually we need: fa0=real, fa1=imag=0
                                              // Current: fa0=0, fa1=real
                                              // Need to swap
                    self.mv_fa2_fa1(); // fa2 = real
                    self.load_float_fa0(0.0); // fa0 = 0 (imag)
                                              // Now swap fa2 and fa0: fa0=real, fa1=0
                                              // Use fa1 as temp
                    self.mv_fa1_fa0(); // fa1 = 0
                                       // Hmm, this is getting complex. Let me simplify:
                                       // Just load real to fa0, zero to fa1
                    self.load_float_fa0(v.as_f64() as f32);
                    // Zero fa1: FSGNJ.S fa1, fa0, fa0 then zero it
                    // Actually just load 0.0 to fa1
                    self.mv_fa1_fa0(); // save real to fa1
                    self.load_float_fa0(0.0); // fa0 = 0
                                              // Now swap fa0 and fa1
                                              // Use FSGNJ to copy: fa2 = fa1 (real), fa1 = fa0 (0), fa0 = fa2 (real)
                    self.emit_fsgnj_s(12, 11, 11); // fa2 = fa1 (real)
                    self.emit_fsgnj_s(11, 10, 10); // fa1 = fa0 (0)
                    self.emit_fsgnj_s(10, 12, 12); // fa0 = fa2 (real)
                    return true;
                }
                if let Some(ExprLiteral::Int(v)) = expr.literal {
                    self.li_a0(trunc_i32(v) as i32);
                    // int to float: FCVT.S fa0, a0
                    self.emit_fcvt_s_w_fa0();
                    self.mv_fa1_fa0(); // save real to fa1
                    self.load_float_fa0(0.0); // fa0 = 0 (imag)
                                              // Swap fa0 and fa1
                    self.emit_fsgnj_s(12, 11, 11); // fa2 = fa1 (real)
                    self.emit_fsgnj_s(11, 10, 10); // fa1 = fa0 (0)
                    self.emit_fsgnj_s(10, 12, 12); // fa0 = fa2 (real)
                    return true;
                }
                self.load_float_fa0(0.0);
                self.mv_fa1_fa0();
                self.load_float_fa0(0.0);
                return true;
            },
            // Complex binary ops: component-wise add/sub
            ExprKind::Binary(op) if expr.children.len() >= 2 => {
                // Evaluate left -> (fa0, fa1)
                self.gen_complex_expr(&expr.children[0]);
                // Save left real/imag to stack temp
                let tmp_real = self.alloc_local("<cxr>", inner_size as i32);
                let tmp_imag = self.alloc_local("<cxi>", inner_size as i32);
                if inner_size <= 4 {
                    // FSW fa0, tmp_real(sp)
                    let imm = tmp_real as u32;
                    let insn = ((imm >> 5) & 0x7f) << 25
                        | 10_u32 << 20
                        | 2_u32 << 15
                        | 0b010 << 12
                        | (imm & 0x1f) << 7
                        | 0x27;
                    self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn));
                    // FSW fa1, tmp_imag(sp)
                    let imm2 = tmp_imag as u32;
                    let insn2 = ((imm2 >> 5) & 0x7f) << 25
                        | 11_u32 << 20
                        | 2_u32 << 15
                        | 0b010 << 12
                        | (imm2 & 0x1f) << 7
                        | 0x27;
                    self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn2));
                } else {
                    self.emit_fsd(10, 2, tmp_real);
                    self.emit_fsd(11, 2, tmp_imag);
                }
                // Evaluate right -> (fa0, fa1)
                self.gen_complex_expr(&expr.children[1]);
                // Load left back into fa2, fa3
                if inner_size <= 4 {
                    // FLW fa2, tmp_real(sp)
                    let imm = tmp_real as u32 & 0xfff;
                    let insn = imm << 20 | 2 << 15 | 0b010 << 12 | 12 << 7 | 0x07;
                    self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn));
                    // FLW fa3, tmp_imag(sp)
                    let imm2 = tmp_imag as u32 & 0xfff;
                    let insn2 = imm2 << 20 | 2 << 15 | 0b010 << 12 | 13 << 7 | 0x07;
                    self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(insn2));
                } else {
                    self.emit_fld(12, 2, tmp_real);
                    self.emit_fld(13, 2, tmp_imag);
                }
                // Now: fa0,fa1 = right; fa2,fa3 = left
                // Component-wise operation
                match op {
                    BinOp::Add => {
                        // real: fa0 = fa2 + fa0
                        self.emit_fadd_s(10, 12, 10);
                        // imag: fa1 = fa3 + fa1
                        self.emit_fadd_s(11, 13, 11);
                    },
                    BinOp::Sub => {
                        // real: fa0 = fa2 - fa0
                        self.emit_fsub_s(10, 12, 10);
                        // imag: fa1 = fa3 - fa1
                        self.emit_fsub_s(11, 13, 11);
                    },
                    _ => {
                        // Unsupported complex binop: zero result
                        self.load_float_fa0(0.0);
                        self.mv_fa1_fa0();
                        self.load_float_fa0(0.0);
                    },
                }
                return true;
            },
            // Complex cast: component-wise cast
            ExprKind::Cast if !expr.children.is_empty() => {
                let child = &expr.children[0];
                if is_complex_ty(&child.ty) {
                    // Complex -> Complex: load both parts
                    self.gen_complex_expr(child);
                } else {
                    // Scalar -> Complex: real = scalar, imag = 0
                    self.gen_expr(child);
                    // Convert int/float in a0/fa0 to complex
                    if is_float_ty(&child.ty) {
                        // fa0 already has the value
                    } else {
                        // int in a0 -> float in fa0
                        self.emit_fcvt_s_w_fa0();
                    }
                    self.mv_fa1_fa0(); // save real to fa1
                    self.load_float_fa0(0.0); // fa0 = 0 (imag)
                                              // Swap fa0 and fa1
                    self.emit_fsgnj_s(12, 11, 11);
                    self.emit_fsgnj_s(11, 10, 10);
                    self.emit_fsgnj_s(10, 12, 12);
                }
                return true;
            },
            // Complex call: result in (fa0, fa1)
            ExprKind::Call => {
                self.gen_call(expr);
                return true;
            },
            // Complex conditional: branch-based
            ExprKind::Conditional if expr.children.len() >= 3 => {
                let lbl_false = self.fresh_label(".Lcx_cond_f");
                let lbl_end = self.fresh_label(".Lcx_cond_end");
                self.gen_expr(&expr.children[0]);
                self.beqz_a0(&lbl_false);
                self.gen_complex_expr(&expr.children[1]);
                self.j(&lbl_end);
                self.label(&lbl_false);
                self.gen_complex_expr(&expr.children[2]);
                self.label(&lbl_end);
                return true;
            },
            _ => {},
        }
        // Fallback: zero both parts
        let span = expr.span.clone();
        let mut diag = crate::diagnostics::Diagnostic::err(
            "E0315",
            format!("unsupported complex IR expression on riscv64: {:?}", expr.kind),
            span,
        );
        diag.hint = Some("add handling in gen_complex_expr".to_string());
        self.diagnostics.push(diag);
        self.load_float_fa0(0.0);
        self.mv_fa1_fa0();
        self.load_float_fa0(0.0);
        false
    }
}
