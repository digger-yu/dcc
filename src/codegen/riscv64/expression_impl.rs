// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{find_field, BinOp, Type, UnOp};
use crate::codegen::riscv64::codegen::{
    float_bits, is_aggregate, is_complex_ty, is_float_ty, is_vector_ty, trunc_i32,
    value_type_align, value_type_size, Riscv64Codegen,
};
use crate::ir::{ExprKind, ExprLiteral, TypedExpr, ValueType};

impl Riscv64Codegen {
    /// 聚合字面量在栈上的实际字节数（按成员自然对齐递归推导）。
    ///
    /// IR 里嵌套初始化（`{{1,2},{3,4}}`）的子节点可能带 `Aggregate` 的
    /// kind 但 ty 仍是标量 —— 只信 ty 会把子聚合算成 4 字节并写成 `sw`。
    pub(crate) fn agg_literal_size(&self, e: &TypedExpr) -> usize {
        let is_union = matches!(&e.ty, ValueType::Aggregate { is_union: true, .. });
        let mut off = 0usize;
        let mut maxal = 1usize;
        for c in &e.children {
            let cal = value_type_align(&c.ty).max(1);
            maxal = maxal.max(cal);
            if !is_union {
                off = (off + cal - 1) & !(cal - 1);
            }
            let csz = if matches!(c.kind, ExprKind::Aggregate) {
                self.agg_literal_size(c)
            } else {
                value_type_size(&c.ty).max(1)
            };
            if is_union {
                off = off.max(csz);
            } else {
                off += csz;
            }
        }
        let sz = (off + maxal - 1) & !(maxal - 1);
        sz.max(1)
    }

    /// 把聚合字面量的成员逐层写入以 `base` 为基的栈区。
    ///
    /// 成员偏移/宽度优先取**声明类型**的布局：`struct {int v; char *p;}` 的
    /// `{3, 0}` 里第二个 0 是 int 字面量，但成员是 8 字节指针，按字面量宽度
    /// 只写 4 字节会留下高位垃圾（链表尾指针就变成非空 → 段错误）。
    pub(crate) fn store_agg_literal(&mut self, e: &TypedExpr, base: i32) {
        // 先按 8 字节步长整体清零: 成员的 write 可能比槽位窄（`{3, 0}` 里的
        // 0 是 int 字面量而成员是 8 字节指针），不清零会留下栈上的垃圾高位。
        let mut cleared = 0usize;
        let total = self.agg_literal_size(e).max(1);
        while cleared < total {
            self.emit_sd(0, 2, base + cleared as i32);
            cleared += 8;
        }
        let is_union = matches!(&e.ty, ValueType::Aggregate { is_union: true, .. });
        let layout: Option<Vec<(usize, usize)>> = match &e.ty {
            ValueType::Aggregate { name, .. } => {
                self.aggregate_fields.get(name).map(|(fields, _)| {
                    fields
                        .iter()
                        .map(|f| (f.offset, f.ty.size().max(1)))
                        .collect()
                })
            },
            _ => None,
        };
        let mut off = 0usize;
        for (i, c) in e.children.iter().enumerate() {
            // 有声明布局就用它（字段顺序与初始化列表一致），否则按自然对齐
            // 顺序摆放（数组/朴素聚合）。
            let (at, csz) = match layout.as_ref().and_then(|l| l.get(i)) {
                Some((f_off, f_sz)) => (*f_off, (*f_sz).max(1)),
                None => {
                    let cal = value_type_align(&c.ty).max(1);
                    off = if is_union { 0 } else { (off + cal - 1) & !(cal - 1) };
                    let sz = if matches!(c.kind, ExprKind::Aggregate) {
                        self.agg_literal_size(c)
                    } else {
                        value_type_size(&c.ty).max(1)
                    };
                    (off, sz)
                },
            };
            if matches!(c.kind, ExprKind::Aggregate) {
                self.store_agg_literal(c, base + at as i32);
            } else if is_float_ty(&c.ty) {
                let bits = float_bits(&c.ty);
                self.gen_float_operand(c, bits);
                if bits == 64 {
                    self.emit_fsd(10, 2, base + at as i32);
                } else {
                    self.emit_fsw(10, 2, base + at as i32);
                }
            } else {
                self.gen_expr(c);
                self.emit_store_sz(10, 2, base + at as i32, csz);
            }
            if layout.is_none() && !is_union {
                off = at + csz;
            }
        }
    }

    /// 按**声明类型**物化聚合初始化（`struct P p = {3,4}`）。
    ///
    /// 顺序摆放无法体现成员偏移（`{char,int}` 的第 2 个成员在 +4），
    /// 所以这里以 AST 类型的字段表为准；数组则按元素类型递归。
    pub(crate) fn store_agg_typed(&mut self, e: &TypedExpr, base: i32, decl: &Type) {
        use crate::ast::Type as T;
        let fields: Option<Vec<(usize, usize)>> = match decl {
            T::Struct(name, _, _, _, _) | T::Union(name, _, _, _, _) => self
                .aggregate_fields
                .get(name.as_str())
                .map(|(fs, _)| fs.iter().map(|f| (f.offset, f.ty.size().max(1))).collect()),
            _ => None,
        };
        let elem_ty: Option<T> = match decl {
            T::Array(inner, _) => Some(inner.base.clone()),
            _ => None,
        };
        let mut seq = 0usize;
        for (i, c) in e.children.iter().enumerate() {
            let (at, csz) = match (&fields, &elem_ty) {
                (Some(fs), _) => fs.get(i).copied().unwrap_or((seq, 8)),
                (None, Some(t)) => (i * t.size().max(1), t.size().max(1)),
                _ => (seq, value_type_size(&c.ty).max(1)),
            };
            let child_decl = match (&fields, &elem_ty, decl) {
                (_, Some(t), _) => Some(t.clone()),
                (Some(_), None, T::Struct(name, _, _, _, _) | T::Union(name, _, _, _, _)) => self
                    .aggregate_fields
                    .get(name.as_str())
                    .and_then(|(fs, _)| fs.get(i).map(|f| f.ty.clone())),
                _ => None,
            };
            if matches!(c.kind, ExprKind::Aggregate) {
                match &child_decl {
                    Some(d) => self.store_agg_typed(c, base + at as i32, d),
                    None => self.store_agg_literal(c, base + at as i32),
                }
            } else if is_float_ty(&c.ty) {
                let bits = float_bits(&c.ty);
                self.gen_float_operand(c, bits);
                if bits == 64 {
                    self.emit_fsd(10, 2, base + at as i32);
                } else {
                    self.emit_fsw(10, 2, base + at as i32);
                }
            } else {
                self.gen_expr(c);
                self.emit_store_sz(10, 2, base + at as i32, csz);
            }
            seq = at + csz;
        }
    }

    /// 同上，但目标类型来自 AST（局部声明初始化用）。
    pub(crate) fn widen_int_a0_to_ast(&mut self, src: &ValueType, dst: &crate::ast::Type) {
        if !matches!(dst, crate::ast::Type::ULong | crate::ast::Type::ULongLong) {
            return;
        }
        if let ValueType::Integer {
            bits,
            signed: false,
        } = src
        {
            if *bits <= 32 {
                self.emit_slli(10, 10, 32);
                self.emit_srli(10, 10, 32);
            }
        }
    }

    /// 32 位不变量: 寄存器里的 32 位整数值是**符号扩展**的。当这个值要落到
    /// 更宽(>32 位)的**无符号**目标上时，必须再零扩展一次，否则
    /// `unsigned long ul = 0xFFFFFFFFu` 会得到 (unsigned long)-1。
    pub(crate) fn widen_int_a0_to(&mut self, src: &ValueType, dst: &ValueType) {
        if let (
            ValueType::Integer {
                bits: sb,
                signed: false,
            },
            ValueType::Integer {
                bits: db,
                signed: _,
            },
        ) = (src, dst)
        {
            if *sb <= 32 && *db > 32 {
                self.emit_slli(10, 10, 32);
                self.emit_srli(10, 10, 32);
            }
        }
    }

    pub(crate) fn gen_expr(&mut self, expr: &TypedExpr) -> bool {
        if is_vector_ty(&expr.ty) {
            return self.gen_vector_expr(expr);
        }
        // `__int128`/`unsigned __int128`: 本后端只有 64 位寄存器，尚未实现
        // 128 位值的寄存器对表示。**以前这里静默按 64 位生成**，于是
        // `(__int128)a * b` 只算低 64 位（高 64 位等于低 64 位的垃圾）。
        // 与其产出错值，不如明确报错（每个 TU 只报一次）。
        if matches!(&expr.ty, ValueType::Integer { bits: 128, .. })
            && !self.reported_i128_unsupported
        {
            self.reported_i128_unsupported = true;
            let mut diag = crate::diagnostics::Diagnostic::err(
                "E0322",
                "__int128 is not supported by the riscv64 backend yet".to_string(),
                expr.span.clone(),
            );
            diag.hint = Some(
                "128-bit integers need a register-pair representation (a0:a1) plus mulh/mulhu; \
                 not implemented yet"
                    .to_string(),
            );
            self.diagnostics.push(diag);
        }
        // Handle Assign before float/complex dispatch to avoid
        // infinite recursion (Assign node ty may be float/aggregate).
        if let ExprKind::Assign = &expr.kind {
            if expr.children.len() >= 2
                && !is_float_ty(&expr.children[1].ty)
                && !is_complex_ty(&expr.children[1].ty)
                && !is_vector_ty(&expr.children[1].ty)
            {
                // Check for bitfield write before normal assignment
                let lhs = &expr.children[0];
                if let ExprKind::Member(ref field_name) = lhs.kind {
                    if !lhs.children.is_empty() {
                        let child = &lhs.children[0];
                        let sn = match &child.ty {
                            ValueType::Aggregate { name, .. } => Some(name.clone()),
                            ValueType::Pointer(inner) => {
                                if let ValueType::Aggregate { name, .. } = inner.as_ref() {
                                    Some(name.clone())
                                } else {
                                    None
                                }
                            },
                            _ => None,
                        };
                        let bf = sn.as_ref().and_then(|n| {
                            self.aggregate_fields.get(n).and_then(|(fields, _)| {
                                find_field(fields, field_name).and_then(|(f, extra)| {
                                    f.bit_width.map(|bw| {
                                        (f.offset + extra, bw, f.bit_offset, f.ty.clone())
                                    })
                                })
                            })
                        });
                        if let Some((f_off, bw, b_off, cty)) = bf {
                            if bw < (cty.size() * 8) as u32 {
                                self.gen_bitfield_store_riscv64(
                                    &lhs.children[0],
                                    &expr.children[1],
                                    f_off,
                                    bw,
                                    b_off,
                                    &cty,
                                );
                                return true;
                            }
                        }
                    }
                }
                // Normal (non-bitfield) assignment
                // Evaluate rhs -> a0
                self.gen_expr(&expr.children[1]);
                // 隐式整型加宽（前端不给赋值插 Cast 节点）：`unsigned long ul = u;`
                // 里的 u 是 32 位无符号，寄存器中是符号扩展的，必须零扩展。
                self.widen_int_a0_to(&expr.children[1].ty, &expr.children[0].ty);
                // Save rhs value to stack
                let save_off = self.alloc_local("<asgn>", 8);
                self.emit_sd(10, 2, save_off); // sd a0, [sp+save_off]
                let lhs = &expr.children[0];
                match &lhs.kind {
                    ExprKind::Local(ref name) => {
                        // Reload rhs
                        self.emit_ld(10, 2, save_off); // a0 = rhs
                        if let Some(&off) = self.locals.get(name) {
                            let sz = value_type_size(&lhs.ty).max(1);
                            self.emit_store_sz(10, 2, off, sz);
                        } else {
                            // 本 TU 的全局或**别的 TU** 的全局（`extern int g;`
                            // 之前在这里被静默丢弃，赋值根本没写进内存）
                            self.load_global_addr_a0(name); // a0 = global addr
                            self.emit_ld(11, 2, save_off); // a1 = rhs
                            let sz = value_type_size(&lhs.ty).max(1);
                            self.emit_store_sz(11, 10, 0, sz);
                        }
                    },
                    _ => {
                        self.gen_lvalue_addr(lhs); // a0 = addr
                        self.emit_addi(12, 10, 0); // a2 = addr (save)
                        self.emit_ld(11, 2, save_off); // a1 = rhs
                        let sz = value_type_size(&expr.ty).max(1);
                        if sz <= 8 {
                            self.emit_store_sz(11, 12, 0, sz);
                        } else {
                            // Aggregate: word-by-word copy
                            let mut off: i32 = 0;
                            while (off as usize) + 8 <= sz {
                                self.emit_ld(13, 11, off);
                                self.emit_sd(13, 12, off);
                                off += 8;
                            }
                            if (off as usize) < sz {
                                self.emit_ld(13, 11, off);
                                self.emit_store_sz(13, 12, off, sz - off as usize);
                            }
                        }
                    },
                }
                // Result of assignment is the rhs value
                self.emit_ld(10, 2, save_off); // a0 = rhs
                return true;
            }
        }
        // expr.ty 自身是 float/vector 时走 gen_float_expr.
        // 注意: 不能用 children 检查 (float 子节点会让 gen_expr 反复调
        // gen_float_expr 形成死循环). 例如 (int)sum(double) 这个 Cast
        // children[0]=Double 但 expr.ty=Integer, 应走 gen_expr 主路径,
        // 内层 Call(Double) 再递归调 gen_expr -> gen_float_expr.
        if is_float_ty(&expr.ty) {
            return self.gen_float_expr(expr);
        }
        // Complex type: dispatch to gen_complex_expr
        // Complex values are stored as pairs (real, imag) in consecutive
        // stack slots or register pairs (fa0, fa1).
        if is_complex_ty(&expr.ty) {
            return self.gen_complex_expr(expr);
        }
        match &expr.kind {
            ExprKind::Constant => {
                if let Some(ExprLiteral::Str(ref bytes)) = expr.literal {
                    // 字符串字面量: 落进 .rodata 并取地址（此前直接给 0）
                    self.load_string_a0(bytes);
                    return true;
                }
                if let Some(ExprLiteral::Int(v)) = expr.literal {
                    // 宽度由**字面量自己的类型**决定，不是由数值大小决定：
                    //  - 64 位类型才需要 `load_const64_a0`（否则 `5497558138880LL`
                    //    会被 trunc 成 0）；
                    //  - 32 位及以下一律 `li` 截断成 i32 并**符号扩展**，这是本后端的
                    //    32 位不变量（gcc 同款，"32 位值在寄存器里符号扩展"）。
                    //    之前按数值判大小，`0xFFFFFFFFu` 走了 64 位零扩展装载，与
                    //    按 `lw` 读出来的 -1 对不上，`u == 0xFFFFFFFFu` 判假。
                    let is64 = matches!(&expr.ty, ValueType::Integer { bits, .. } if *bits > 32)
                        || matches!(&expr.ty, ValueType::Pointer(..))
                        || matches!(&expr.ty, ValueType::Function { .. });
                    if !is64 || (v >= i128::from(i32::MIN) && v <= i128::from(i32::MAX)) {
                        self.li_a0(trunc_i32(v) as i32);
                    } else {
                        self.load_const64_a0(v as u64);
                    }
                    return true;
                }
                if let Some(ExprLiteral::Float(v)) = expr.literal {
                    self.load_float_fa0(v.as_f64() as f32);
                    return true;
                }
                self.li_a0(0);
            },
            ExprKind::Local(ref name) => {
                if let Some(&off) = self.locals.get(name) {
                    // 按局部变量真实宽度载入: 64-bit 类型必须用 ld,
                    // 否则 long/指针会被 lw 截断到 32 位。
                    let sz = value_type_size(&expr.ty).clamp(1, 8);
                    self.emit_load_sz(10, 2, off, sz);
                    // 整数提升: char/short → int
                    self.gen_int_promote_ir(&expr.ty);
                    return true;
                }
                if self.global_rodata.contains_key(name) {
                    self.load_global_addr_a0(name);
                    // 全局变量在**值**位置必须真正读出内容: 漏掉这一步，
                    // `if (g != 5)` 会拿 `&g` 去比（之前全局从没跑起来过，
                    // 所以谁也没发现）。聚合/数组作值 = 首地址（数组退化）。
                    // 数组/聚合作值 = 首地址（数组退化），只有标量才读内容
                    if !is_aggregate(&expr.ty) && !matches!(expr.ty, ValueType::Array(..)) {
                        let sz = value_type_size(&expr.ty).clamp(1, 8);
                        self.emit_load_sz(10, 10, 0, sz);
                        self.gen_int_promote_ir(&expr.ty);
                    }
                    return true;
                }
                // 函数指示符作为值使用（赋给函数指针、实参传递）:
                // 语义上等价于函数首地址，而不是 0。
                self.load_symbol_addr_a0(name);
                // 不认识的**非函数**名字只能是别的 TU 定义的外部全局对象:
                // 光取址就丢掉了内容（`extern int shared; if (shared)` 会拿地址
                // 去比）。聚合/数组仍按首地址（数组退化）。
                if !self.func_names.contains(name)
                    && !is_aggregate(&expr.ty)
                    && !matches!(expr.ty, ValueType::Array(..))
                {
                    let sz = value_type_size(&expr.ty).clamp(1, 8);
                    self.emit_load_sz(10, 10, 0, sz);
                    self.gen_int_promote_ir(&expr.ty);
                }
            },
            ExprKind::Binary(op) if expr.children.len() >= 2 => {
                // Float comparison: children are float, result is integer
                if is_float_ty(&expr.children[0].ty)
                    && is_float_ty(&expr.children[1].ty)
                    && matches!(
                        op,
                        BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    )
                {
                    // Evaluate left float -> fa0
                    // 任一操作数是 double 就按双精度比较（混合类型会提升）
                    let is_d = matches!(&expr.children[0].ty, ValueType::Float { bits: 64 })
                        || matches!(&expr.children[1].ty, ValueType::Float { bits: 64 });
                    let cmp_bits = if is_d { 64 } else { 32 };
                    self.gen_float_operand(&expr.children[0], cmp_bits);
                    // 左值落栈（fa1 是 caller-saved，右侧若有调用会被破坏）
                    let lhs_slot = self.alloc_local("<fcmp_lhs>", 8);
                    self.emit_fsd(10, 2, lhs_slot);
                    self.gen_float_operand(&expr.children[1], cmp_bits);
                    self.emit_fld(11, 2, lhs_slot);
                    // Now fa0 = right, fa1 = left
                    // Compare and set a0 from result
                    let cmp_ty = ValueType::Float {
                        bits: cmp_bits as u16,
                    };
                    self.float_cmp_a0_fa1_fa0(*op, &cmp_ty);
                    return true;
                }
                // Float binary arithmetic: children are float, result is float
                if is_float_ty(&expr.children[0].ty)
                    && is_float_ty(&expr.children[1].ty)
                    && is_float_ty(&expr.ty)
                {
                    return self.gen_float_expr(expr);
                }
                // 左操作数先落栈: 右子树里若含函数调用, a1 是 caller-saved,
                // 会被 clobber（`fib(n-1)+fib(n-2)` 此前就因此算出垃圾）。
                self.gen_expr(&expr.children[0]);
                let lhs_slot = self.alloc_local("<bin_lhs>", 8);
                self.emit_sd(10, 2, lhs_slot);
                self.gen_expr(&expr.children[1]);
                self.emit_ld(11, 2, lhs_slot);
                self.binop_a0_a1(
                    *op,
                    matches!(&expr.children[0].ty, ValueType::Integer { signed: true, .. }),
                );
                return true;
            },
            // 聚合初始化 (`struct P p = {3,4}` / `int a[] = {1,2}`):
            // 直接在栈上按成员自然对齐摆放，最后把该区地址放回 a0
            // （调用方按 size 整块拷走）。
            ExprKind::Aggregate => {
                let declared = value_type_size(&expr.ty);
                let size = declared.max(self.agg_literal_size(expr)).max(1);
                let slot = self.alloc_local("<agg>", size as i32);
                self.store_agg_literal(expr, slot);
                self.emit_addi(10, 2, slot);
                return true;
            },
            ExprKind::Unary(op) if !expr.children.is_empty() => {
                self.gen_expr(&expr.children[0]);
                match op {
                    UnOp::Neg => self.neg_a0(),
                    UnOp::Plus => {},
                    // 逻辑非: `!x` 是 `x == 0`（seqz），不是 `x != 0`。
                    // `cmp_a0_zero` 是**布尔化**（sltu a0,zero,a0 → x!=0），
                    // 只适合 `&&`/`||` 的结果归一化；这里错用会把所有
                    // `if (!p)` 判反（实测 `int *p = malloc(...); if (!p)` 恒真）。
                    UnOp::Not => {
                        let child = &expr.children[0];
                        if is_float_ty(&child.ty) {
                            // 浮点取非: fa0 已是 x 的值，与 0.0 做 feq。
                            // NaN 由 feq 天然处理（feq 对 NaN 给 0）。
                            let bits = float_bits(&child.ty);
                            if bits == 64 {
                                self.emit_fcvt_d_w(11, 0); // fa1 = (double)0
                                self.emit_feq_d(10, 10, 11);
                            } else {
                                self.emit_fcvt_s_w(11, 0);
                                self.emit_feq_s(10, 10, 11);
                            }
                        } else {
                            self.emit_seqz(10, 10);
                        }
                    },
                    UnOp::BitNot => self.not_a0(),
                }
                return true;
            },
            ExprKind::Cast if !expr.children.is_empty() => {
                let child = &expr.children[0];
                if is_float_ty(&child.ty) && !is_float_ty(&expr.ty) {
                    // Float → Int: child eval puts float in fa0,
                    // emit FCVT.W.S/FCVT.WU.S to convert to int in a0
                    self.gen_expr(child);
                    // 目标整数宽度与符号性共同决定 fcvt 变体:
                    // 之前一律用 .w 形式, 导致 (long)d / (unsigned long)d 被截断到 32 位。
                    let (dst_bits, dst_signed) = match &expr.ty {
                        ValueType::Integer { bits, signed } => (*bits as u32, *signed),
                        _ => (32, true),
                    };
                    let src_double = matches!(&child.ty, ValueType::Float { bits: 64 });
                    match (dst_bits <= 32, dst_signed, src_double) {
                        (true, true, false) => self.emit_fcvt_w_s(10, 10),
                        (true, false, false) => self.emit_fcvt_wu_s(10, 10),
                        (false, true, false) => self.emit_fcvt_l_s(10, 10),
                        (false, false, false) => self.emit_fcvt_lu_s(10, 10),
                        (true, true, true) => self.emit_fcvt_w_d(10, 10),
                        (true, false, true) => self.emit_fcvt_wu_d(10, 10),
                        (false, true, true) => self.emit_fcvt_l_d(10, 10),
                        (false, false, true) => self.emit_fcvt_lu_d(10, 10),
                    }
                } else {
                    self.gen_expr(child);
                    // 32 位 → 64 位宽化: 寄存器里的 32 位值按后端不变量是**符号
                    // 扩展**的，所以无符号源必须再零扩展一次，否则
                    // `unsigned long x = 0xFFFFFFFFu;` 会得到 (unsigned long)-1。
                    if let (
                        ValueType::Integer {
                            bits: sb,
                            signed: false,
                        },
                        ValueType::Integer { bits: db, .. },
                    ) = (&child.ty, &expr.ty)
                    {
                        if *sb <= 32 && *db > 32 {
                            self.emit_slli(10, 10, 32);
                            self.emit_srli(10, 10, 32);
                        }
                    }
                }
                return true;
            },
            ExprKind::VaArg { ap, ref arg_ty, .. } => {
                // __builtin_va_arg(ap, T)
                // 聚合类型走 gen_va_arg_struct, 整数/指针走 gen_va_arg_int
                if is_aggregate(arg_ty) {
                    self.gen_va_arg_struct(ap, arg_ty);
                } else {
                    self.gen_va_arg_int(ap);
                }
                return true;
            },
            ExprKind::Call if !expr.children.is_empty() => {
                self.gen_call(expr);
                return true;
            },
            ExprKind::Conditional if expr.children.len() >= 3 => {
                self.gen_expr(&expr.children[0]);
                let lbl_else = self.fresh_label("Lc0");
                let lbl_end = self.fresh_label("Lc1");
                self.beqz_a0(&lbl_else);
                self.gen_expr(&expr.children[1]);
                self.j(&lbl_end);
                self.label(&lbl_else);
                self.gen_expr(&expr.children[2]);
                self.label(&lbl_end);
                return true;
            },
            ExprKind::Address if !expr.children.is_empty() => {
                // Extended: support &member, &deref, &index via gen_lvalue_addr
                match &expr.children[0].kind {
                    ExprKind::Local(ref name) => {
                        if let Some(&off) = self.locals.get(name) {
                            self.mov_a0_sp_off(off);
                            return true;
                        }
                        if self.global_rodata.contains_key(name) {
                            self.load_global_addr_a0(name);
                            return true;
                        }
                        // `&func`：取函数符号地址
                        self.load_symbol_addr_a0(name);
                        return true;
                    },
                    _ => {
                        self.gen_lvalue_addr(&expr.children[0]);
                        return true;
                    },
                }
            },
            ExprKind::Dereference if !expr.children.is_empty() => {
                // *ptr: evaluate pointer, load value
                self.gen_expr(&expr.children[0]);
                let sz = value_type_size(&expr.ty).max(1);
                self.emit_load_sz(10, 10, 0, sz);
                return true;
            },
            ExprKind::Member(ref field_name) if !expr.children.is_empty() => {
                let child = &expr.children[0];
                // 与 lvalue 路径一致: `q->x` 是指针解引用, 要 q 的值而不是 &q
                let ptr_to_agg = match &child.ty {
                    ValueType::Pointer(inner) => {
                        matches!(inner.as_ref(), ValueType::Aggregate { .. })
                    },
                    _ => false,
                };
                if matches!(child.kind, ExprKind::Dereference) {
                    self.gen_expr(&child.children[0]);
                } else if ptr_to_agg {
                    self.gen_expr(child);
                } else {
                    self.gen_lvalue_addr(child);
                }
                // a0 = base address
                let struct_name = match &child.ty {
                    ValueType::Aggregate { name, .. } => Some(name.clone()),
                    ValueType::Pointer(inner) | ValueType::Array(inner, _) => {
                        if let ValueType::Aggregate { name, .. } = inner.as_ref() {
                            Some(name.clone())
                        } else {
                            None
                        }
                    },
                    _ => None,
                };
                let field_info = struct_name.as_ref().and_then(|n| {
                    self.aggregate_fields.get(n).and_then(|(fields, _)| {
                        find_field(fields, field_name).map(|(f, extra)| {
                            (f.offset + extra, f.bit_width, f.bit_offset, f.ty.clone())
                        })
                    })
                });
                let field_off = field_info.as_ref().map(|(off, _, _, _)| *off).unwrap_or(0);
                // Check if this is a bitfield read
                let bf_info = field_info
                    .as_ref()
                    .and_then(|(_, bw, bo, fty)| bw.map(|w| (w, *bo, fty.clone())));
                if let Some((bit_width, bit_offset, container_ty)) = bf_info {
                    if bit_width < (container_ty.size() * 8) as u32 {
                        // Bitfield extraction
                        if field_off != 0 {
                            self.emit_addi(10, 10, field_off as i32);
                        }
                        // a0 = container address, load container value
                        let csz = container_ty.size();
                        self.emit_load_sz(10, 10, 0, csz);
                        // SRLI a0, a0, bit_offset
                        if bit_offset > 0 {
                            self.emit_srli(10, 10, bit_offset as u8);
                        }
                        // Mask: a0 &= (1 << bit_width) - 1
                        if bit_width < 64 {
                            let mask: u64 = (1u64 << bit_width) - 1;
                            if mask <= 0x7FF {
                                self.emit_andi(10, 10, mask as i32);
                            } else {
                                // Save shifted value, load mask to a1, reload, AND
                                let sv = self.alloc_local("<bf_m>", 8);
                                self.emit_sd(10, 2, sv); // save
                                self.load_const64_a0(mask); // a0 = mask
                                self.emit_addi(11, 10, 0); // a1 = mask
                                self.emit_ld(10, 2, sv); // a0 = shifted
                                self.emit_and(10, 10, 11); // a0 &= mask
                            }
                        }
                        // Sign extend for signed bitfields
                        let is_unsigned =
                            matches!(&expr.ty, ValueType::Integer { signed: false, .. });
                        if !is_unsigned && bit_width < 64 {
                            let sign_bit = 1u64 << (bit_width - 1);
                            let inv_mask: u64 = !((1u64 << bit_width) - 1);
                            let sv2 = self.alloc_local("<bf_v>", 8);
                            self.emit_sd(10, 2, sv2); // save masked value
                                                      // Test sign bit
                            if sign_bit <= 0x7FF {
                                self.emit_andi(10, 10, sign_bit as i32);
                            } else {
                                let sv3 = self.alloc_local("<bf_t>", 8);
                                self.emit_sd(10, 2, sv3);
                                self.load_const64_a0(sign_bit);
                                self.emit_addi(11, 10, 0);
                                self.emit_ld(10, 2, sv3);
                                self.emit_and(10, 10, 11);
                            }
                            let lbl_end = format!(".Lbf_end_{}", self.pos());
                            // BNEZ a0, do_ext (sign bit set -> extend)
                            let lbl_do = format!(".Lbf_do_{}", self.pos());
                            self.emit_bnez(10, &lbl_do);
                            // Sign bit NOT set: reload value, skip extension
                            self.emit_ld(10, 2, sv2); // a0 = masked value
                            self.j(&lbl_end);
                            // Sign bit set: OR with inv_mask
                            self.label(&lbl_do);
                            self.load_const64_a0(inv_mask); // a0 = inv_mask
                            self.emit_addi(11, 10, 0); // a1 = inv_mask
                            self.emit_ld(10, 2, sv2); // a0 = masked value
                            self.emit_or(10, 10, 11); // a0 |= inv_mask
                            self.label(&lbl_end);
                        }
                        return true;
                    }
                }
                // Normal (non-bitfield) field read
                if field_off != 0 {
                    self.emit_addi(10, 10, field_off as i32);
                }
                // 聚合/数组成员作值时是**首地址**（`it->name` 是 char[16]，
                // 读 8 字节内容当指针用会直接把 strcpy 送进 SIGSEGV）
                if is_aggregate(&expr.ty) || matches!(expr.ty, ValueType::Array(..)) {
                    return true;
                }
                let sz = value_type_size(&expr.ty).max(1);
                self.emit_load_sz(10, 10, 0, sz);
                return true;
            },
            ExprKind::Index if expr.children.len() >= 2 => {
                let arr = &expr.children[0];
                let idx = &expr.children[1];
                match &arr.ty {
                    ValueType::Array(_, _) => {
                        self.gen_lvalue_addr(arr);
                    },
                    _ => {
                        self.gen_expr(arr);
                    },
                }
                // a0 = base address
                self.emit_addi(12, 10, 0); // a2 = base (save)
                self.gen_expr(idx); // a0 = index
                let elem_sz = value_type_size(&expr.ty).max(1);
                if elem_sz != 1 {
                    self.emit_addi(11, 10, 0); // a1 = index
                    self.li_a0(elem_sz as i32);
                    self.emit_mul(10, 11, 10); // a0 = idx * elem_sz
                }
                // a2 = base, a0 = scaled offset
                self.emit_add(10, 12, 10); // a0 = base + offset
                                           // 元素是聚合/数组时保持地址（`struct P a[3]; a[i]` 作值/取址）
                if is_aggregate(&expr.ty) || matches!(expr.ty, ValueType::Array(..)) {
                    return true;
                }
                // Load value
                let sz = value_type_size(&expr.ty).max(1);
                self.emit_load_sz(10, 10, 0, sz);
                return true;
            },
            ExprKind::Opaque => {
                // Opaque represents inline asm or label addresses that cannot be
                // represented in the typed IR. These should be handled at the AST
                // level via gen_expr_from_ast. For now, return 0 as a placeholder.
                self.li_a0(0);
                return true;
            },
            ExprKind::Aggregate => {
                // Aggregate expressions (struct/array values) are not yet fully
                // supported in the riscv64 backend. Return 0 as a placeholder.
                self.li_a0(0);
                return true;
            },
            _ => {
                // Unhandled IR expression: emit diagnostic instead of
                // silently producing wrong code (li a0, 0).
                let span = expr.span.clone();
                let mut diag = crate::diagnostics::Diagnostic::err(
                    "E0312",
                    format!("unsupported IR expression on riscv64: {:?}", expr.kind),
                    span,
                );
                diag.hint = Some("add handling in gen_expr or lower in SSA pass".to_string());
                self.diagnostics.push(diag);
                self.li_a0(0);
            },
        }
        false
    }
}
