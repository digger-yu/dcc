/// `struct overflow_data` 全局对象（divrem / add/sub/mul / vla 共用布局），
/// 返回符号名。`tag` 只参与去重键，避免不同通道复用同一对象。
fn ubsan_overflow_data_var(ctx: &mut InstrumentCtx, tag: &str, ty: &Type, span: &Span) -> String {
    let type_name = match ubsan_int_desc(ty) {
        Some((n, _, _)) => n.to_string(),
        None => ubsan_type_display_name(ty),
    };
    let key = format!("{}\0{}\0{}\0{}\0{}", tag, span.file(), span.line, span.col, type_name);
    if let Some(v) = ctx.ubsan_data_objs.get(&key) {
        return v.clone();
    }
    let desc = ubsan_type_desc_var(ctx, ty, span);
    let var = format!("__dcc_ubsan_data_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let data_ty = ubsan_overflow_data_ty();
    let init = Expr::InitList {
        ty: data_ty.clone(),
        inits: vec![
            ubsan_location_init(span, &ctx.line_map),
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type", span))),
                value: ubsan_addr_of_var(&desc, span),
            },
        ],
        span: span.clone(),
    };
    ctx.ubsan_meta_decls
        .push(ubsan_static_var(var.clone(), data_ty, init, span));
    ctx.ubsan_data_objs.insert(key, var.clone());
    var
}

/// `struct type_mismatch_data_v1` 全局对象，返回符号名。
fn ubsan_type_mismatch_data_var(
    ctx: &mut InstrumentCtx,
    ptr_ty: &Type,
    log_align: u8,
    check_kind: u8,
    span: &Span,
) -> String {
    let type_name = match ubsan_int_desc(ptr_ty) {
        Some((n, _, _)) => n.to_string(),
        None => ubsan_type_display_name(ptr_ty),
    };
    let key = format!(
        "tm\0{}\0{}\0{}\0{}\0{}\0{}",
        span.file(),
        span.line,
        span.col,
        type_name,
        log_align,
        check_kind
    );
    if let Some(v) = ctx.ubsan_data_objs.get(&key) {
        return v.clone();
    }
    let desc = ubsan_type_desc_var(ctx, ptr_ty, span);
    let var = format!("__dcc_ubsan_data_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let data_ty = ubsan_type_mismatch_v1_ty();
    let init = Expr::InitList {
        ty: data_ty.clone(),
        inits: vec![
            ubsan_location_init(span, &ctx.line_map),
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type", span))),
                value: ubsan_addr_of_var(&desc, span),
            },
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("log_alignment", span))),
                value: ubsan_int_expr(log_align as i128, Type::UChar, span),
            },
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type_check_kind", span))),
                value: ubsan_int_expr(check_kind as i128, Type::UChar, span),
            },
        ],
        span: span.clone(),
    };
    ctx.ubsan_meta_decls
        .push(ubsan_static_var(var.clone(), data_ty, init, span));
    ctx.ubsan_data_objs.insert(key, var.clone());
    var
}

fn ubsan_handler_call(name: &str, params: Vec<QualType>, args: Vec<Expr>, span: &Span) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: ubsan_ident(name, span),
            span: span.clone(),
            ty: Type::Func(TyBox::new(Type::Void.into()), params),
        }),
        args,
        span: span.clone(),
        ty: Type::Void,
    }
}

fn ubsan_data_arg(var: &str, data_ty: &Type, span: &Span) -> Expr {
    Expr::AddrOf {
        e: Box::new(Expr::Ident {
            name: ubsan_ident(var, span),
            span: span.clone(),
            ty: data_ty.clone(),
        }),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(ubsan_q(data_ty.clone()))),
    }
}

/// 把操作数转换成 handler 形参的类型（同类型时不插入 cast）。
fn ubsan_cast_to(e: &Expr, ty: &Type, span: &Span) -> Expr {
    if crate::ast::type_equal(&e.ty(), ty) {
        e.clone()
    } else {
        Expr::Cast {
            ty: ty.clone(),
            e: Box::new(e.clone()),
            span: span.clone(),
        }
    }
}

/// 根据 `op` 决定是否需要 UBSAN 包装。
fn try_wrap_ubsan(
    expr: &Expr,
    op: BinOp,
    flags: SanitizerFlags,
    ctx: &mut InstrumentCtx,
) -> Option<Expr> {
    let span = expr.span();
    match op {
        BinOp::Div | BinOp::Mod => {
            if !flags.needs_ubsan_divrem() {
                return None;
            }
            if let Expr::Binop { l, r, .. } = expr {
                let wrapped = wrap_ubsan_divrem(expr, l, r, &span, ctx);
                return Some(wrapped);
            }
            None
        },
        BinOp::Shl | BinOp::Shr => {
            if !flags.needs_ubsan_shift() {
                return None;
            }
            if let Expr::Binop { l, r, .. } = expr {
                if is_integer_ty(&l.ty()) && is_integer_ty(&r.ty()) {
                    // 两侧都是编译期常量：移位量在编译期已确定，运行期没有可检查的
                    // 东西。**不能**包成语句表达式 —— 那会把 `1 << 14` 从常量表达式
                    // 变成运行期临时量，外层 `_IOC_TYPECHECK` 的三元再也折不动，
                    // 死臂里的 `extern unsigned int __invalid_size_argument_for_IOC`
                    // 就留成一条未定义引用（实测 `arch/x86/kvm/{cpuid,x86,kvm}.o`）。
                    if is_const_arith(l.as_ref()) && is_const_arith(r.as_ref()) {
                        return None;
                    }
                    // 右操作数是编译期常量且在位宽内：clang 也不再发检查（恒不越界）。
                    // 这条只针对 rhs，lhs 仍可以是运行期值；不折掉它就会给
                    // `x << 3` 留下一段永远走不到的 handler 调用块。
                    if let Ok(v) = crate::const_eval::eval(r) {
                        let bits = (expr.ty().size().saturating_mul(8)) as i128;
                        if v >= 0 && v < bits {
                            return None;
                        }
                    }
                    let wrapped = wrap_ubsan_shift(expr, l, r, &span, ctx);
                    return Some(wrapped);
                }
            }
            None
        },
        BinOp::Add | BinOp::Sub | BinOp::Mul => {
            if !flags.needs_ubsan_signed_overflow() {
                return None;
            }
            if let Expr::Binop { l, r, .. } = expr {
                if is_signed_int(&l.ty()) && is_signed_int(&r.ty()) && !is_const_arith(expr) {
                    let sym = match op {
                        BinOp::Add => "__ubsan_handle_add_overflow",
                        BinOp::Sub => "__ubsan_handle_sub_overflow",
                        BinOp::Mul => "__ubsan_handle_mul_overflow",
                        _ => unreachable!(),
                    };
                    let wrapped = wrap_ubsan_overflow(expr, l, r, sym, &span, ctx);
                    return Some(wrapped);
                }
            }
            None
        },
        _ => None,
    }
}

/// 生成 shift-out-of-bounds 的**守卫式**包装：
///
/// ```c
/// (rhs < 0 || rhs >= bitwidth(lhs)) ? (__ubsan_handle_shift_out_of_bounds(&data, lhs, rhs), lhs << rhs)
///                                  (lhs << rhs)
/// ```
///
/// 只有越界时才调 handler（clang 语义）。操作数不是无副作用的廉价表达式时先落
/// 临时量，保证每个操作数只求值一次。
fn wrap_ubsan_shift(expr: &Expr, l: &Expr, r: &Expr, span: &Span, ctx: &mut InstrumentCtx) -> Expr {
    let op = if let Expr::Binop { op, .. } = expr {
        *op
    } else {
        BinOp::Shl
    };
    let result_ty = expr.ty();
    let lhs_ty = result_ty.clone();
    let rhs_ty = r.ty();
    let bits = (lhs_ty.size().saturating_mul(8)) as i128;
    let data_var = ubsan_pair_data_var(ctx, "shift", &lhs_ty, &rhs_ty, span);
    let data_ty = ubsan_shift_data_ty();

    let mk_call = |lhs_arg: &Expr, rhs_arg: &Expr| {
        ubsan_handler_call(
            "__ubsan_handle_shift_out_of_bounds",
            vec![
                Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
                lhs_ty.clone().into(),
                rhs_ty.clone().into(),
            ],
            vec![
                ubsan_data_arg(&data_var, &data_ty, span),
                ubsan_cast_to(lhs_arg, &lhs_ty, span),
                ubsan_cast_to(rhs_arg, &rhs_ty, span),
            ],
            span,
        )
    };
    let mk_guard = |rhs_arg: &Expr| -> Expr {
        let ge = Expr::Binop {
            op: BinOp::Ge,
            l: Box::new(rhs_arg.clone()),
            r: Box::new(ubsan_int_expr(bits, rhs_ty.clone(), span)),
            span: span.clone(),
            ty: Type::Int,
        };
        if is_signed_int(&rhs_ty) {
            Expr::Binop {
                op: BinOp::OrOr,
                l: Box::new(Expr::Binop {
                    op: BinOp::Lt,
                    l: Box::new(rhs_arg.clone()),
                    r: Box::new(ubsan_int_expr(0, rhs_ty.clone(), span)),
                    span: span.clone(),
                    ty: Type::Int,
                }),
                r: Box::new(ge),
                span: span.clone(),
                ty: Type::Int,
            }
        } else {
            ge
        }
    };

    // 无副作用、可安全重复求值：条件保持为普通比较，便于后续常量折叠。
    if is_cheap_repeatable(l) && is_cheap_repeatable(r) {
        let then_ = Expr::Comma {
            l: Box::new(mk_call(l, r)),
            r: Box::new(expr.clone()),
            span: span.clone(),
            ty: result_ty.clone(),
        };
        return Expr::Cond {
            cond: Box::new(mk_guard(r)),
            then_: Box::new(then_),
            else_: Box::new(expr.clone()),
            span: span.clone(),
            ty: result_ty,
        };
    }

    // 有副作用：先落临时量，handler 与真正的移位共用同一份值。
    let lname = format!("__dcc_shl_l_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let rname = format!("__dcc_shl_r_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let tl = Expr::Ident {
        name: ubsan_ident(&lname, span),
        span: span.clone(),
        ty: l.ty(),
    };
    let tr = Expr::Ident {
        name: ubsan_ident(&rname, span),
        span: span.clone(),
        ty: rhs_ty.clone(),
    };
    let check_stmt = Expr::Cond {
        cond: Box::new(mk_guard(&tr)),
        then_: Box::new(Expr::Comma {
            l: Box::new(mk_call(&tl, &tr)),
            r: Box::new(ubsan_int_expr(0, Type::Int, span)),
            span: span.clone(),
            ty: Type::Int,
        }),
        else_: Box::new(ubsan_int_expr(0, Type::Int, span)),
        span: span.clone(),
        ty: Type::Int,
    };
    let tail = Expr::Binop {
        op,
        l: Box::new(tl),
        r: Box::new(tr),
        span: span.clone(),
        ty: result_ty.clone(),
    };
    stmt_expr_with_temps(
        vec![(&lname, l.clone()), (&rname, r.clone())],
        vec![check_stmt],
        tail,
        result_ty,
        span,
    )
}

/// divrem 的 ABI 包装：`handler(&overflow_data, lhs, rhs)`。
fn wrap_ubsan_divrem(
    expr: &Expr,
    l: &Expr,
    r: &Expr,
    span: &Span,
    ctx: &mut InstrumentCtx,
) -> Expr {
    wrap_ubsan_overflow(expr, l, r, "__ubsan_handle_divrem_overflow", span, ctx)
}

/// 加减乘/除模共用 `overflow_data`：`(location, type)`。
fn wrap_ubsan_overflow(
    expr: &Expr,
    l: &Expr,
    r: &Expr,
    sym: &str,
    span: &Span,
    ctx: &mut InstrumentCtx,
) -> Expr {
    let ty = expr.ty();
    let data_var = ubsan_overflow_data_var(ctx, sym, &ty, span);
    let data_ty = ubsan_overflow_data_ty();
    let call = ubsan_handler_call(
        sym,
        vec![
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
            ty.clone().into(),
            ty.clone().into(),
        ],
        vec![
            ubsan_data_arg(&data_var, &data_ty, span),
            ubsan_cast_to(l, &ty, span),
            ubsan_cast_to(r, &ty, span),
        ],
        span,
    );
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(expr.clone()),
        span: span.clone(),
        ty,
    }
}

/// 检测 VLA 声明并返回其边界表达式。
/// 仅对 `Type::Array(_, ArraySize::Var(_))` 返回 `Some(bound)`。
fn vla_bound_expr(v: &VarDecl) -> Option<Box<Expr>> {
    if let Type::Array(_, ArraySize::Var(bound)) = &v.ty {
        // 仅当 bound 是非平凡表达式 (避免对常量 0 之类的纯 stub 重复插入)
        Some(bound.clone())
    } else {
        None
    }
}

/// 生成 `__ubsan_handle_vla_bound_not_positive(&data, bound)` 调用表达式。
/// runtime 会判断 bound 是否为正。内核 `lib/ubsan.h` 没有这个入口，因此只在
/// 非内核环境发射（见调用点的 `kernel_abi` 判据）。
fn vla_bound_check(bound: Box<Expr>, span: &Span, ctx: &mut InstrumentCtx) -> Expr {
    let bound_ty = bound.ty();
    let data_var = ubsan_overflow_data_var(ctx, "vla", &bound_ty, span);
    let data_ty = ubsan_overflow_data_ty();
    ubsan_handler_call(
        "__ubsan_handle_vla_bound_not_positive",
        vec![
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
            bound_ty.clone().into(),
        ],
        vec![
            ubsan_data_arg(&data_var, &data_ty, span),
            ubsan_cast_to(&bound, &bound_ty, span),
        ],
        span,
    )
}

/// 生成 `__ubsan_handle_type_mismatch_v1(&data, ptr)` 调用表达式。
/// libubsan 没有独立 null-deref 入口；空指针解引用通过 type_mismatch_v1 report。
/// 数据对象布局与内核 `struct type_mismatch_data_v1` 完全一致。
fn null_deref_check(
    ptr: &Expr,
    align: usize,
    check_kind: u8,
    span: &Span,
    ctx: &mut InstrumentCtx,
) -> Expr {
    let log_align = if align <= 1 {
        0
    } else {
        align.trailing_zeros().min(63) as u8
    };
    let ptr_ty = ptr.ty();
    let data_var = ubsan_type_mismatch_data_var(ctx, &ptr_ty, log_align, check_kind, span);
    let data_ty = ubsan_type_mismatch_v1_ty();
    ubsan_handler_call(
        "__ubsan_handle_type_mismatch_v1",
        vec![
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
        ],
        vec![
            ubsan_data_arg(&data_var, &data_ty, span),
            ubsan_cast_to(ptr, &Type::Ptr(TyBox::new(ubsan_q(Type::Void))), span),
        ],
        span,
    )
}

/// 生成 `__ubsan_handle_float_cast_overflow(&data, from, to)` 表达式。
///
/// 数据对象是 `{ source_location; from_type*; to_type*; }`（与 shift 同一布局）。
/// 注意：内核根本没有实现这个 handler，调用点已在 `kernel_abi` 下关闭。
fn float_cast_check(value: Expr, target_ty: &Type, span: &Span, ctx: &mut InstrumentCtx) -> Expr {
    let val_ty = value.ty();
    let data_var = ubsan_pair_data_var(ctx, "float_cast", &val_ty, target_ty, span);
    let data_ty = ubsan_shift_data_ty();
    ubsan_handler_call(
        "__ubsan_handle_float_cast_overflow",
        vec![
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
            val_ty.clone().into(),
            target_ty.clone().into(),
        ],
        vec![
            ubsan_data_arg(&data_var, &data_ty, span),
            value,
            ubsan_int_expr(0, target_ty.clone(), span),
        ],
        span,
    )
}

/// 返回目标整型的 (最小值, 最大值)。
fn int_range(ty: &Type) -> (i128, i128) {
    match ty {
        Type::Bool => (0, 1),
        Type::Char | Type::SChar => (i8::MIN as i128, i8::MAX as i128),
        Type::UChar => (0, u8::MAX as i128),
        Type::Short => (i16::MIN as i128, i16::MAX as i128),
        Type::UShort => (0, u16::MAX as i128),
        Type::Int => (i32::MIN as i128, i32::MAX as i128),
        Type::UInt => (0, u32::MAX as i128),
        Type::Long => (i64::MIN as i128, i64::MAX as i128),
        Type::ULong => (0, u64::MAX as i128),
        Type::LongLong => (i64::MIN as i128, i64::MAX as i128),
        Type::ULongLong => (0, u64::MAX as i128),
        Type::Int128 => (i128::MIN, i128::MAX),
        Type::UInt128 => (0, u128::MAX as i128),
        _ => (i64::MIN as i128, i64::MAX as i128),
    }
}

/// 判断类型是否为 float/double/long double。
fn is_float_ty(ty: &Type) -> bool {
    matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
}

/// 判断 cast 是否为 float→int (UBSAN float-cast 触发条件)。
fn is_float_to_int_cast(from: &Type, to: &Type) -> bool {
    is_float_ty(from) && is_integer_ty(to) && !matches!(to, Type::Bool)
}

/// negate 溢出：`__ubsan_handle_negate_overflow(&overflow_data, old_val)`。
fn wrap_ubsan_negate(expr: &Expr, span: &Span, ctx: &mut InstrumentCtx) -> Expr {
    let ty = expr.ty();
    let data_var = ubsan_overflow_data_var(ctx, "negate", &ty, span);
    let data_ty = ubsan_overflow_data_ty();
    let call = ubsan_handler_call(
        "__ubsan_handle_negate_overflow",
        vec![
            Type::Ptr(TyBox::new(ubsan_q(Type::Void))).into(),
            ty.clone().into(),
        ],
        vec![
            ubsan_data_arg(&data_var, &data_ty, span),
            ubsan_cast_to(expr, &ty, span),
        ],
        span,
    );
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(expr.clone()),
        span: span.clone(),
        ty,
    }
}

/// 把 `expr` 包成 `Expr::Comma { l: side_effect_call, r: expr }`。
/// `kind` 决定插入 `__asan_loadN` / `__asan_storeN` / `__kcsan_check_access`。
/// `addr_lhs` 是表达式的"lvalue 子表达式" — 对 Deref/Index/Member
/// 而言是 `expr` 自身 (其 AddrOf 在 codegen 中得到正确地址);
/// 对 Assign 而言是 LHS (本函数不处理 Assign,见
/// `wrap_with_mem_check_assign`)。
fn wrap_with_mem_check(
    expr: &Expr,
    kind: MemCheckKind,
    span: &Span,
    flags: SanitizerFlags,
    arch: Arch,
) -> Expr {
    let inner_ty = expr.ty();
    // AddrOf(&expr) → codegen 支持 Deref/Index/Member/Ident,
    // 返回 lvalue 地址,不读取。
    let addr_expr = Expr::AddrOf {
        e: Box::new(expr.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(inner_ty.clone().into())),
    };
    let size = match kind {
        MemCheckKind::Load(sz) | MemCheckKind::Store(sz) => sz,
    };
    let is_write = matches!(kind, MemCheckKind::Store(_));
    let checks = make_mem_check_calls(addr_expr, size, is_write, span, flags, arch);
    chain_mem_checks(checks, expr.clone(), span, inner_ty)
}

/// 赋值专用:用 LHS 的 AddrOf 作为检查入参 (避免 AddrOf(Assign) 的
/// codegen 退化)。`lhs` 必须是 Deref / Index / ArrowMember 之一
/// (在 `classify_store_target` 中已分类)。
fn wrap_with_mem_check_assign(
    lhs: &Expr,
    assign: &Expr,
    kind: MemCheckKind,
    span: &Span,
    flags: SanitizerFlags,
    arch: Arch,
) -> Expr {
    let inner_ty = assign.ty();
    let addr_expr = Expr::AddrOf {
        e: Box::new(lhs.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(inner_ty.clone().into())),
    };
    let size = match kind {
        MemCheckKind::Load(sz) | MemCheckKind::Store(sz) => sz,
    };
    let is_write = matches!(kind, MemCheckKind::Store(_));
    let checks = make_mem_check_calls(addr_expr, size, is_write, span, flags, arch);
    chain_mem_checks(checks, assign.clone(), span, inner_ty)
}

/// 把若干顺序执行的检查调用链成 `(c1, (c2, ... (cN, inner)))`。
fn chain_mem_checks(checks: Vec<Expr>, inner: Expr, span: &Span, ty: Type) -> Expr {
    let mut acc = inner;
    for c in checks.into_iter().rev() {
        acc = Expr::Comma {
            l: Box::new(c),
            r: Box::new(acc),
            span: span.clone(),
            ty: ty.clone(),
        };
    }
    acc
}

/// 赋值/自增目标的插桩：**顶层那一层的访存是写**（已有 store 检查负责），不得再
/// 包一层 load 检查；但地址计算里嵌的读（`q->p[i] = x` 里对 `q->p` 的读、下标表达式
/// 里的访存）必须照常插桩。
///
/// 点成员（`s.f` / `a[i].f`）的基座是 lvalue 而不是读，故同样下探；类型转换不改变
/// 「是不是读」这个事实，跟着穿透。其余形状（`Ident` 等）本就没有顶层访存，直接走
/// 通用路径。
fn instrument_store_target(
    l: &mut Expr,
    flags: SanitizerFlags,
    ctx: &mut InstrumentCtx,
    guard_var: Option<&str>,
    guard_base: u32,
) {
    match l {
        // `*p = v`：读 `p` 本身不是访存（p 是个变量值），但 `p` 的表达式里可能有。
        Expr::Deref { e, .. } => instrument_expr(e, flags, ctx, guard_var, guard_base),
        Expr::Index { arr, idx, .. } => {
            instrument_expr(arr, flags, ctx, guard_var, guard_base);
            instrument_expr(idx, flags, ctx, guard_var, guard_base);
        },
        // `->`：基座是指针变量的**值**，不是访存；`.`：基座是 lvalue，也不是访存。
        // 两者同处理，所以这里不拆开 `is_arrow`（它在本臂里用不到）。
        Expr::Member { expr, .. } => {
            instrument_expr(expr, flags, ctx, guard_var, guard_base);
        },
        Expr::Cast { e, .. } => instrument_store_target(e, flags, ctx, guard_var, guard_base),
        // 直接变量左值（`x = v`）：这是**写**，不是读。若走下面的 `other` 分支，
        // MSAN 的 Ident 读取检查会把左值包成 `(check_load(&x), x)`，于是
        // 赋值前先读一遍 poison 变量 —— 未初始化的 `x = 7` 反而误报。
        Expr::Ident { .. } => {},
        other => instrument_expr(other, flags, ctx, guard_var, guard_base),
    }
}

/// 根据当前启用的 sanitizer 生成内存访问检查调用列表 (按序执行)。
///
/// 5.3 注: KCSAN 使用完全独立的专用路径，不依赖 KASAN:
/// - KCSAN kernel mode: `__kcsan_check_access(addr, size, is_write)`
///   三参调用，LLVM runtime 签名 (const volatile void*, size_t, int)。
/// - KCSAN user mode (TSan): `__tsan_readN/writeN(addr)` 或
///   `__tsan_read_range/write_range(addr, size)` libtsan 兼容接口。
/// - KASAN: 独立的 `__asan_loadN/storeN` 或内联 shadow 检查。
///
/// 当仅启用 KCSAN 时 (kasan=false)，不会发射任何 __asan_* 调用。
/// 当同时启用 KCSAN + KASAN 时，两组调用都会发射 (线程安全 + 内存安全)。
/// KCSAN 初始化也使用独立的 `__kcsan_init` / `__tsan_init`，不复用 KASAN。
///
/// - ThreadSanitizer user mode: `__tsan_readN/writeN(addr)` or
///   `__tsan_read_range/write_range(addr, size)`.
/// - KCSAN kernel mode: `__kcsan_check_access(addr, size, is_write)`.
/// - KASAN/HWASAN user mode: `__asan_loadN` / `__asan_storeN` 运行时函数。
/// - KASAN kernel mode: 内联 shadow 地址计算 (shadow = (addr >> 3) + offset)。
fn make_mem_check_calls(
    addr: Expr,
    size: usize,
    is_write: bool,
    span: &Span,
    flags: SanitizerFlags,
    arch: Arch,
) -> Vec<Expr> {
    let mut out = Vec::new();
    if flags.kcsan {
        if flags.kernel_mode {
            out.push(make_kcsan_check_call(addr.clone(), size, is_write, span));
        } else {
            out.push(make_tsan_check_call(addr.clone(), size, is_write, span));
        }
    }
    if flags.kasan || flags.hwasan {
        if flags.kasan && flags.kernel_mode {
            // 内核模式 KASAN: 内联 shadow 地址计算 (架构感知)。
            //
            // 只有 16 字节以内的访问才展开内联检查：`__asan_report_loadN`
            // 本身就只有 1/2/4/8/16 这几个入口，而按 granule 展开大访问会让
            // AST 随访问大小线性膨胀（内核里一次 4KB 结构体拷贝就是 500+ 个
            // granule 分支，const_eval 递归深度直接上万）。大访问改调运行时
            // `__asan_loadN/storeN(addr, size)`（mm/kasan/generic.c 提供）。
            if size <= 16 {
                out.push(make_kernel_kasan_check(addr, size, is_write, span, arch));
            } else {
                out.push(make_asan_call(addr, size, is_write, span, flags));
            }
        } else if flags.hwasan && flags.kernel_mode {
            // 内核模式 HWASAN: 内联 tag 检查 (AArch64 MTE 软件 tag)
            out.push(make_kernel_hwasan_check(addr, size, is_write, span));
        } else {
            // 用户态 KASAN/HWASAN: 调运行时函数
            out.push(make_asan_call(addr, size, is_write, span, flags));
        }
    }
    out
}

/// libtsan-compatible memory access callback.
fn make_tsan_check_call(addr: Expr, size: usize, is_write: bool, span: &Span) -> Expr {
    let fn_name = match (is_write, size) {
        (false, 1) => "__tsan_read1",
        (false, 2) => "__tsan_read2",
        (false, 4) => "__tsan_read4",
        (false, 8) => "__tsan_read8",
        (false, 16) => "__tsan_read16",
        (false, _) => "__tsan_read_range",
        (true, 1) => "__tsan_write1",
        (true, 2) => "__tsan_write2",
        (true, 4) => "__tsan_write4",
        (true, 8) => "__tsan_write8",
        (true, 16) => "__tsan_write16",
        (true, _) => "__tsan_write_range",
    };
    let args = if matches!(size, 1 | 2 | 4 | 8 | 16) {
        vec![addr]
    } else {
        vec![
            addr,
            Expr::Int {
                v: size as i128,
                span: span.clone(),
                ty: Type::ULong,
            },
        ]
    };
    let param_tys = if matches!(size, 1 | 2 | 4 | 8 | 16) {
        vec![Type::Ptr(TyBox::new(Type::Void.into()))]
    } else {
        vec![Type::Ptr(TyBox::new(Type::Void.into())), Type::ULong]
    };
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                param_tys
                    .into_iter()
                    .map(|p: Type| p.into())
                    .collect::<Vec<QualType>>(),
            ),
        }),
        args,
        span: span.clone(),
        ty: Type::Void,
    }
}

/// `__kcsan_check_access(addr, size, is_write)` 三参调用
/// (LLVM runtime 签名: const volatile void*, size_t, int)。
fn make_kcsan_check_call(addr: Expr, size: usize, is_write: bool, span: &Span) -> Expr {
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: "__kcsan_check_access".to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![
                    Type::Ptr(TyBox::new(Type::Void.into())).into(),
                    Type::ULong.into(),
                    Type::Int.into(),
                ],
            ),
        }),
        args: vec![
            addr,
            Expr::Int {
                v: size as i128,
                span: span.clone(),
                ty: Type::ULong,
            },
            Expr::Int {
                v: if is_write { 1 } else { 0 },
                span: span.clone(),
                ty: Type::Int,
            },
        ],
        span: span.clone(),
        ty: Type::Void,
    }
}

/// `__asan_loadN/storeN(addr[, size])` 运行时调用。
/// N in {1,2,4,8,16} 使用固定大小接口；其他大小使用
/// `__asan_loadN(addr, size_t)` / `__asan_storeN(addr, size_t)` 通用接口。
///
/// 5.2 注: 16 字节以上聚合类型 (struct/array > 16B) 正确回退到通用
/// `__asan_loadN`/`__asan_storeN` 接口，这是 libasan/compiler-rt 的
/// 标准行为。固定大小接口 {1,2,4,8,16} 由运行时直接提供；其他大小
/// 走通用 N 接口并携带 size_t 第二参。不需要为每个大小生成专用代码。
fn make_asan_call(
    addr: Expr,
    size: usize,
    is_write: bool,
    span: &Span,
    flags: SanitizerFlags,
) -> Expr {
    let fn_name = if is_write {
        if flags.hwasan {
            hwasan_store_fn(size)
        } else {
            kasan_store_fn(size)
        }
    } else {
        if flags.hwasan {
            hwasan_load_fn(size)
        } else {
            kasan_load_fn(size)
        }
    };
    // libasan/hwasan 只提供固定大小 {1,2,4,8,16} 单参接口；
    // 其他大小走通用 N 接口并携带 size_t 第二参。
    let has_fixed_size_runtime = matches!(size, 1 | 2 | 4 | 8 | 16);
    let args = if has_fixed_size_runtime {
        vec![addr]
    } else {
        vec![
            addr,
            Expr::Int {
                v: size as i128,
                span: span.clone(),
                ty: Type::ULong,
            },
        ]
    };
    let param_tys = if has_fixed_size_runtime {
        vec![Type::Ptr(TyBox::new(Type::Void.into()))]
    } else {
        vec![Type::Ptr(TyBox::new(Type::Void.into())), Type::ULong]
    };
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                param_tys
                    .into_iter()
                    .map(|p: Type| p.into())
                    .collect::<Vec<QualType>>(),
            ),
        }),
        args,
        span: span.clone(),
        ty: Type::Void,
    }
}

/// KASAN-kernel shadow 偏移量按架构选择。
///
/// 每个架构的内核虚拟地址空间布局不同, shadow 基址也不同:
/// - x86_64:     `(addr >> 3) + 0xdffffc0000000000`
/// - AArch64:    `(addr >> 3) + 0xdfff600000000000` (VA_BITS=48)
/// - RISC-V 64:  `(addr >> 3) + 0xdffffe0000000000` (SV39/SV48)
/// - 其他:        回退到 x86_64 偏移
pub fn kasan_shadow_offset_for_arch(arch: Arch) -> i128 {
    match arch {
        Arch::X86_64 => 0xdffffc0000000000u64 as i128,
        Arch::AArch64 => 0xdfff600000000000u64 as i128,
        Arch::RiscV64 => 0xdffffe0000000000u64 as i128,
        _ => 0xdffffc0000000000u64 as i128,
    }
}

/// 内核模式 KASAN 内联 shadow 检查。
///
/// 每个 shadow 字节覆盖 8 字节 granule:
/// - `0`: 整 granule 可访问
/// - `1..7`: 仅前 N 字节可访问
/// - `>= 128` (即负的 signed 值): 已毒化
///
/// 对访问 `[addr, addr+size)` (size 为编译期常量), 记
/// `need = (addr & 7) + size` (以 granule 首字节为原点的末偏移),
/// granule g 的 shadow 值 `v_g = *(u8*)(shadow + (addr >> 3) + g)`:
/// `poisoned_g = (need > 8g) && (v_g >= 128 || (v_g > 0 && need - 8g > v_g))`。
/// (`v_g >= 128` 即负值毒化;`v_g > 0` 且覆盖超过可达前缀即部分毒化越界)
/// 任一 granule 毒化即调 `__asan_report_loadN/storeN(addr)`。
///
/// shadow 偏移按架构选择:
/// - x86_64:     `0xdffffc0000000000`
/// - AArch64:    `0xdfff600000000000` (VA_BITS=48)
/// - RISC-V 64:  `0xdffffe0000000000` (SV39/SV48)
/// - 其他:        回退到 x86_64 偏移
fn make_kernel_kasan_check(
    addr: Expr,
    size: usize,
    is_write: bool,
    span: &Span,
    arch: Arch,
) -> Expr {
    let shadow_offset = kasan_shadow_offset_for_arch(arch);

    let ul = |v: i128| Expr::Int {
        v,
        span: span.clone(),
        ty: Type::ULong,
    };
    let bop = |op: BinOp, l: Expr, r: Expr, ty: Type| Expr::Binop {
        op,
        l: Box::new(l),
        r: Box::new(r),
        span: span.clone(),
        ty,
    };
    let cmp = |op: BinOp, l: Expr, r: Expr| bop(op, l, r, Type::Int);
    let var = |name: &str, ty: Type| Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty,
    };
    let local = |name: &str, ty: Type, init: Expr| local_decl_with_init(name, ty, init, span);
    let zero = || Expr::Int {
        v: 0,
        span: span.clone(),
        ty: Type::Int,
    };

    // 地址表达式只求值一次，落进语句表达式的临时变量；所有阴影检查都引用临时量。
    // 旧写法把 `addr` 直接复制进每个 granule 的子表达式（每个 granule 约 3 份），
    // 于是「地址表达式里还嵌着带检查的访存」时节点数随嵌套层数指数膨胀：实测
    // ipc/ipc_sysctl.c 单 TU 峰值 RSS 15.6GB 被 OOM 杀掉。现在每个检查的规模
    // 只与访问大小有关，与地址表达式多大无关。
    let a_var = var("__dcc_kasan_a", Type::ULong);
    let b_var = var("__dcc_kasan_b", Type::ULong);
    let n_var = var("__dcc_kasan_n", Type::ULong);

    let mut items: Vec<BlockItem> = Vec::new();
    // unsigned long __dcc_kasan_a = (unsigned long)(addr);
    items.push(local(
        "__dcc_kasan_a",
        Type::ULong,
        Expr::Cast {
            e: Box::new(addr),
            ty: Type::ULong,
            span: span.clone(),
        },
    ));
    // unsigned long __dcc_kasan_b = (a >> 3) + KASAN_SHADOW_OFFSET;
    items.push(local(
        "__dcc_kasan_b",
        Type::ULong,
        bop(
            BinOp::Add,
            bop(BinOp::Shr, a_var.clone(), ul(3), Type::ULong),
            ul(shadow_offset),
            Type::ULong,
        ),
    ));
    // unsigned long __dcc_kasan_n = (a & 7) + size;
    items.push(local(
        "__dcc_kasan_n",
        Type::ULong,
        bop(
            BinOp::Add,
            bop(BinOp::And, a_var.clone(), ul(7), Type::ULong),
            ul(size as i128),
            Type::ULong,
        ),
    ));

    // 访问可能触及的 granule 数: need 最大 size + 7
    let granules = (size + 14) / 8;
    let mut poisoned: Option<Expr> = None;
    for g in 0..granules {
        // unsigned char __dcc_kasan_vG = *((unsigned char *)b + G);  值域 0..=255
        let vname = format!("__dcc_kasan_v{}", g);
        items.push(local(
            &vname,
            Type::UChar,
            Expr::Deref {
                e: Box::new(Expr::Cast {
                    e: Box::new(bop(BinOp::Add, b_var.clone(), ul(g as i128), Type::ULong)),
                    ty: Type::Ptr(TyBox::new(Type::UChar.into())),
                    span: span.clone(),
                }),
                span: span.clone(),
                ty: Type::UChar,
            },
        ));
        let v = var(&vname, Type::UChar);
        // 本 granule 毒化判定:
        //   v >= 128 (负值) 或 (v > 0 && need - 8g > v)
        let pg = cmp(
            BinOp::OrOr,
            cmp(BinOp::Gt, v.clone(), ul(127)),
            cmp(
                BinOp::AndAnd,
                cmp(BinOp::Gt, v.clone(), ul(0)),
                cmp(
                    BinOp::Gt,
                    bop(BinOp::Sub, n_var.clone(), ul((8 * g) as i128), Type::ULong),
                    Expr::Cast {
                        e: Box::new(v),
                        ty: Type::ULong,
                        span: span.clone(),
                    },
                ),
            ),
        );
        // 仅当 need > 8g 时 granule g 被触及 (g=0 恒触及, 跳过条件)
        let term = if g == 0 {
            pg
        } else {
            cmp(BinOp::AndAnd, cmp(BinOp::Gt, n_var.clone(), ul((8 * g) as i128)), pg)
        };
        poisoned = Some(match poisoned {
            None => term,
            Some(acc) => cmp(BinOp::OrOr, acc, term),
        });
    }

    let report_name = format!("__asan_report_{}{}", if is_write { "store" } else { "load" }, size);
    let report_call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: report_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![Type::Ptr(TyBox::new(Type::Void.into())).into()],
            ),
        }),
        args: vec![Expr::Cast {
            e: Box::new(a_var.clone()),
            ty: Type::Ptr(TyBox::new(Type::Void.into())),
            span: span.clone(),
        }],
        span: span.clone(),
        ty: Type::Void,
    };

    // poisoned ? (report_call(a), 0) : 0
    items.push(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Cond {
            cond: Box::new(poisoned.unwrap_or_else(zero)),
            then_: Box::new(Expr::Comma {
                l: Box::new(report_call),
                r: Box::new(zero()),
                span: span.clone(),
                ty: Type::Int,
            }),
            else_: Box::new(zero()),
            span: span.clone(),
            ty: Type::Int,
        },
        span: span.clone(),
    }));

    Expr::StmtExpr {
        block: Box::new(Block {
            items,
            span: span.clone(),
        }),
        span: span.clone(),
        ty: Type::Int,
    }
}
