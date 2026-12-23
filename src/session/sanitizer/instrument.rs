fn instrument_stmt(
    stmt: &mut Stmt,
    flags: SanitizerFlags,
    ctx: &mut InstrumentCtx,
    guard_var: Option<&str>,
    guard_base: u32,
) {
    match stmt {
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                instrument_expr(e, flags, ctx, guard_var, guard_base);
            }
        },
        Stmt::Expr { e, .. } => {
            instrument_expr(e, flags, ctx, guard_var, guard_base);
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            instrument_expr(cond, flags, ctx, guard_var, guard_base);
            // 边覆盖:then / else / fall-through 各 1 - 在 then_ 之前注入 guard
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = then_.span();
                let new_then = wrap_stmt_with_guard(then_, gv, g, &span);
                **then_ = new_then;
            }
            instrument_stmt(then_, flags, ctx, guard_var, guard_base);
            if let Some(e) = else_ {
                if let Some(gv) = guard_var {
                    let g = ctx.next_guard();
                    let span = e.span();
                    let new_e = wrap_stmt_with_guard(e, gv, g, &span);
                    **e = new_e;
                }
                instrument_stmt(e, flags, ctx, guard_var, guard_base);
            }
        },
        Stmt::While { cond, body, .. } => {
            instrument_expr(cond, flags, ctx, guard_var, guard_base);
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = body.span();
                let new_body = wrap_stmt_with_guard(body, gv, g, &span);
                **body = new_body;
            }
            instrument_stmt(body, flags, ctx, guard_var, guard_base);
        },
        Stmt::Do { body, cond, .. } => {
            instrument_stmt(body, flags, ctx, guard_var, guard_base);
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = body.span();
                let new_body = wrap_stmt_with_guard(body, gv, g, &span);
                **body = new_body;
            }
            instrument_expr(cond, flags, ctx, guard_var, guard_base);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                instrument_stmt(i, flags, ctx, guard_var, guard_base);
            }
            if let Some(c) = cond {
                instrument_expr(c, flags, ctx, guard_var, guard_base);
            }
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = body.span();
                let new_body = wrap_stmt_with_guard(body, gv, g, &span);
                **body = new_body;
            }
            instrument_stmt(body, flags, ctx, guard_var, guard_base);
            if let Some(s) = step {
                instrument_expr(s, flags, ctx, guard_var, guard_base);
            }
        },
        Stmt::Block { b, .. } => {
            instrument_block(&mut b.items, flags, ctx, guard_var, guard_base);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            // switch dispatch trace:fuzzer 模式下,把 expr 与 cases[].val
            // 收集后 emit `__sanitizer_cov_trace_switch`.
            if flags.needs_switch_trace() {
                let arg_ty = expr.ty();
                let case_vals: Vec<i128> = cases
                    .iter()
                    .filter_map(|c| c.val.as_ref().and_then(|e| crate::const_eval::eval(e).ok()))
                    .collect();
                if !case_vals.is_empty() {
                    let span = expr.span();
                    let wrapper = switch_trace_wrapper(expr, &case_vals, &arg_ty, &span);
                    *expr = wrapper;
                }
            }
            instrument_expr(expr, flags, ctx, guard_var, guard_base);
            // prelude 是「第一个 case 之前那些会真的执行」的语句：漏掉它等于那一段
            // 代码永久不出现在插桩覆盖面里（实测同一个 walker 族在调用图上已经
            // 因为漏 prelude 删过只被 prelude 调用的 static 函数）。
            instrument_block(prelude, flags, ctx, guard_var, guard_base);
            for case in cases.iter_mut() {
                if let Some(gv) = guard_var {
                    let g = ctx.next_guard();
                    let span = case.span.clone();
                    inject_before_block(&mut case.body.items, guard_call_stmt(gv, g, &span));
                }
                instrument_block(&mut case.body.items, flags, ctx, guard_var, guard_base);
            }
        },
        Stmt::Label { stmt, .. } => {
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = stmt.span();
                let new_stmt = wrap_stmt_with_guard(stmt, gv, g, &span);
                **stmt = new_stmt;
            }
            instrument_stmt(stmt, flags, ctx, guard_var, guard_base);
        },
        Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. } => {
            if let Some(gv) = guard_var {
                let g = ctx.next_guard();
                let span = stmt.span();
                let wrapped = wrap_stmt_with_guard(stmt, gv, g, &span);
                *stmt = wrapped;
            }
        },
        Stmt::AsmGoto { .. } => {},
        Stmt::Fallthrough { .. } => {},
        // C++ 零成本 EH 由 C++ 后端自己生成, 不走 C 消毒插桩; 受保护调用的
        // 内部调用语句仍需递归插桩 (否则丢越界检查), 落地垫序言的两个槽写入
        // 是后端直接生成的 store, 不参与插桩。
        Stmt::Invoke { call, .. } => {
            instrument_stmt(call, flags, ctx, guard_var, guard_base);
        },
        Stmt::EhLandingPad { .. } => {},
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Return { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Do { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Block { span, .. }
        | Stmt::Switch { span, .. }
        | Stmt::Goto { span, .. }
        | Stmt::GotoIndirect { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Label { span, .. }
        | Stmt::AsmGoto { span, .. }
        | Stmt::Invoke { span, .. }
        | Stmt::EhLandingPad { span, .. }
        | Stmt::Fallthrough { span } => span.clone(),
    }
}

impl Stmt {
    fn span(&self) -> Span {
        stmt_span(self)
    }
}

/// 在 `block.items` 之前注入 `before` (按 guard 边序追加)。
fn inject_before_block(items: &mut Vec<BlockItem>, before: BlockItem) {
    items.insert(0, before);
}

/// 把 `stmt` 包成 `Stmt::Block { items: [guard_call, original] }`。
/// 用于在 if / while / do / for 的 `then_/body` 之前注入 guard 调用。
fn wrap_stmt_with_guard(stmt: &Stmt, guard_var: &str, idx: u32, span: &Span) -> Stmt {
    let guard_item = guard_call_stmt(guard_var, idx, span);
    Stmt::Block {
        b: Block {
            items: vec![guard_item, BlockItem::Stmt(stmt.clone())],
            span: span.clone(),
        },
        span: span.clone(),
    }
}

/// 处理单个表达式:KASAN/UBSAN/KCSAN/Fuzzer trace_cmp 注入。
fn instrument_expr(
    expr: &mut Expr,
    flags: SanitizerFlags,
    ctx: &mut InstrumentCtx,
    guard_var: Option<&str>,
    guard_base: u32,
) {
    let _ = guard_base;
    // 先复制出 enum 分支需要的数据
    let kind = match expr {
        Expr::Binop { op, l, r, .. } => {
            instrument_expr(l, flags, ctx, guard_var, guard_base);
            instrument_expr(r, flags, ctx, guard_var, guard_base);
            ExprKind::Binop(*op)
        },
        Expr::Unary { op, e, .. } => {
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::Unary(*op, e.ty())
        },
        Expr::Assign { l, r, .. } => {
            // 先插桩右值 (右值可能在求值时触发 load/store)
            instrument_expr(r, flags, ctx, guard_var, guard_base);
            // 复制出 classify_store_target 需要的 kind
            let target_kind = if flags.needs_load_store_check() || flags.needs_kcsan_check() {
                classify_store_target(l)
            } else {
                None
            };
            // 标量赋值的目标：本层访存是**写**（由上面的 target_kind 那一条 store 检查负责），
            // 不能再给顶层套一层 load 检查；只下探地址计算里嵌的读。
            // 旧写法直接 `instrument_expr(l)`，于是 `q->head = t` 的 LHS 被套成
            // `Comma{__asan_load4(&q->head), q->head}`，而 store 检查的入参是
            // `AddrOf{那个 Comma}` —— `AddrOf` 认不出这个形状，整条地址计算被吞掉，
            // `__asan_store4` 收到的是上一条指令留在 %rax 里的残值（实测值错但不报）。
            instrument_store_target(l, flags, ctx, guard_var, guard_base);
            ExprKind::Assign(target_kind)
        },
        Expr::Deref { e, ty, .. } => {
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::Deref(ty.size().max(1), e.as_ref().clone())
        },
        Expr::Index { arr, idx, ty, .. } => {
            instrument_expr(arr, flags, ctx, guard_var, guard_base);
            instrument_expr(idx, flags, ctx, guard_var, guard_base);
            ExprKind::Index(ty.size().max(1), arr.as_ref().clone())
        },
        Expr::Member {
            expr: base,
            ty,
            is_arrow,
            ..
        } => {
            instrument_expr(base, flags, ctx, guard_var, guard_base);
            if *is_arrow {
                ExprKind::ArrowMember(ty.size().max(1), base.as_ref().clone())
            } else {
                ExprKind::Trivial
            }
        },
        Expr::Call { callee, args, .. } => {
            instrument_expr(callee, flags, ctx, guard_var, guard_base);
            for a in args.iter_mut() {
                instrument_expr(a, flags, ctx, guard_var, guard_base);
            }
            // CFI: detect indirect call (callee is not a direct Ident)
            if flags.needs_cfi_icall() && !matches!(callee.as_ref(), Expr::Ident { .. }) {
                ExprKind::IndirectCall(callee.ty())
            } else {
                ExprKind::Trivial
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            instrument_expr(cond, flags, ctx, guard_var, guard_base);
            instrument_expr(then_, flags, ctx, guard_var, guard_base);
            instrument_expr(else_, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::Cast { e, ty: cast_ty, .. } => {
            // float→int cast: emit __ubsan_handle_float_cast_overflow.
            // NaN/范围检查在运行时做;本侧仅插入调用,cast 本身的值仍正确。
            //
            // 内核没有这个 handler（`lib/ubsan.h` 里没有声明），所以在
            // `-D__KERNEL__` 下不发射；否则 `-fsanitize=undefined` 会让内核链接失败。
            if flags.needs_ubsan_float_cast()
                && !flags.kernel_abi
                && is_float_to_int_cast(&e.ty(), cast_ty)
            {
                let inner_span = e.span();
                let original_inner = e.as_ref().clone();
                let check_expr =
                    float_cast_check(original_inner.clone(), cast_ty, &inner_span, ctx);
                **e = Expr::Comma {
                    l: Box::new(check_expr),
                    r: Box::new(original_inner),
                    span: inner_span,
                    ty: e.ty(),
                };
            }
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::Comma { l, r, .. } => {
            instrument_expr(l, flags, ctx, guard_var, guard_base);
            instrument_expr(r, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::StmtExpr { block, .. } => {
            instrument_block(&mut block.items, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::VaArg { ap, .. } => {
            instrument_expr(ap, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::VaArgPack { .. } => ExprKind::Trivial,
        Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => {
            // ++/-- 是读-改-写: 先对操作数走 load 检查 (instrument_expr),
            // 再为内存目标补一个 store 检查 (地址取插桩前的 lvalue)。
            let target_kind = if flags.needs_load_store_check() || flags.needs_kcsan_check() {
                classify_store_target(e)
            } else {
                None
            };
            let lhs = e.as_ref().clone();
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::IncDec(target_kind, Box::new(lhs))
        },
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            for item in inits.iter_mut() {
                match item {
                    InitItem::Expr(e) => instrument_expr(e, flags, ctx, guard_var, guard_base),
                    InitItem::Designated { value, .. } => {
                        instrument_expr(value, flags, ctx, guard_var, guard_base);
                    },
                }
            }
            ExprKind::Trivial
        },
        Expr::AddrOf { e, .. } => {
            // 地址语境：里面没有 load，KASAN/MSAN 的读写检查在 `e` 上不再适用。
            // 仍往下走一层：索引表达式里可能有别的检查（移位、除法……），而
            // UBSAN 的 null/对齐检查就是为 `&p->m` 这种形状存在的，照旧发。
            ctx.addr_of_depth += 1;
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ctx.addr_of_depth -= 1;
            ExprKind::Trivial
        },
        Expr::Ident { .. } => {
            // MSAN: 被 poison 过的局部变量，读取处也要检查。
            //
            // dcc 的 load 检查原本只挂在 `*p` / `a[i]` / `p->m` 上，像
            // `return x;` 这种普通变量读取一条都不发 —— 于是 poison 了也
            // 没人查。这里只对登记过 poison 的名字补检查（不是每个读取都塞
            // 一次调用），数组/函数名和取址语境跳过。
            if flags.needs_msan_check() && ctx.addr_of_depth == 0 {
                let (nm, ty_c) = match expr {
                    Expr::Ident { name, ty, .. } => (name.name.to_string(), ty.clone()),
                    _ => unreachable!("Expr::Ident 分支内必然是 Ident"),
                };
                let sz = ty_c.size();
                if ctx.msan_poisoned.contains(&nm)
                    && matches!(sz, 1 | 2 | 4 | 8 | 16)
                    && !matches!(ty_c, Type::Array(..))
                {
                    let sp = expr.span().clone();
                    let wrapped = wrap_with_msan_load_check(expr, sz, &sp);
                    *expr = wrapped;
                }
            }
            ExprKind::Trivial
        },
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. } => ExprKind::Trivial,
        Expr::Real { e, .. } | Expr::Imag { e, .. } => {
            // 实/虚部提取: 插桩内层表达式, 自身无内存访问
            instrument_expr(e, flags, ctx, guard_var, guard_base);
            ExprKind::Trivial
        },
        Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Offsetof { .. }
        | Expr::LabelAddr { .. }
        | Expr::AsmExpr { .. } => ExprKind::Trivial,
    };

    // 现在 expr 已经被 match 释放借,可以安全地 mutate
    let span = expr.span();
    match kind {
        ExprKind::Trivial => {},
        ExprKind::IndirectCall(ref callee_ty) => {
            // CFI indirect call type check: wrap callee with
            // `__cfi_check(callee, type_hash)` before the call executes.
            if let Expr::Call { callee, .. } = expr {
                let type_hash = cfi_type_hash(callee_ty);
                let wrapped_callee = wrap_with_cfi_check(callee, type_hash, &span);
                **callee = wrapped_callee;
            }
        },
        ExprKind::Binop(op) => {
            // 比较 trace (fuzzer)
            if flags.needs_compare_trace() && is_compare_op(op) {
                let wrapped = wrap_with_compare_trace(expr, &span, ctx.cmp_seq);
                ctx.cmp_seq += 1;
                *expr = wrapped;
            }
            // UBSAN 检查
            if flags.needs_ubsan() {
                if let Some(w) = try_wrap_ubsan(expr, op, flags, ctx) {
                    *expr = w;
                }
            }
        },
        ExprKind::Unary(op, ty) => {
            if flags.needs_ubsan_signed_overflow() && matches!(op, UnOp::Neg) && is_signed_int(&ty)
            {
                let wrapped = wrap_ubsan_negate(expr, &span, ctx);
                *expr = wrapped;
            }
        },
        ExprKind::Deref(sz, ptr) => {
            if ctx.addr_of_depth == 0
                && (flags.needs_load_store_check() || flags.needs_kcsan_check())
            {
                let wrapped =
                    wrap_with_mem_check(expr, MemCheckKind::Load(sz), &span, flags, ctx.arch);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_msan_check() {
                let wrapped = wrap_with_msan_load_check(expr, sz, &span);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_dfsan_check() {
                let wrapped = wrap_with_dfsan_load_label(expr, sz, &span);
                *expr = wrapped;
            }
            if flags.needs_ubsan_type_mismatch() {
                let align = expr.ty().align();
                let wrapped = wrap_with_null_check(expr, &ptr, align, &span, ctx);
                *expr = wrapped;
            }
        },
        ExprKind::Index(sz, ptr) => {
            if ctx.addr_of_depth == 0
                && (flags.needs_load_store_check() || flags.needs_kcsan_check())
            {
                let wrapped =
                    wrap_with_mem_check(expr, MemCheckKind::Load(sz), &span, flags, ctx.arch);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_msan_check() {
                let wrapped = wrap_with_msan_load_check(expr, sz, &span);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_dfsan_check() {
                let wrapped = wrap_with_dfsan_load_label(expr, sz, &span);
                *expr = wrapped;
            }
            if flags.needs_ubsan_type_mismatch() {
                let align = expr.ty().align();
                let wrapped = wrap_with_null_check(expr, &ptr, align, &span, ctx);
                *expr = wrapped;
            }
        },
        ExprKind::ArrowMember(sz, ptr) => {
            if ctx.addr_of_depth == 0
                && (flags.needs_load_store_check() || flags.needs_kcsan_check())
            {
                let wrapped =
                    wrap_with_mem_check(expr, MemCheckKind::Load(sz), &span, flags, ctx.arch);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_msan_check() {
                let wrapped = wrap_with_msan_load_check(expr, sz, &span);
                *expr = wrapped;
            }
            if ctx.addr_of_depth == 0 && flags.needs_dfsan_check() {
                let wrapped = wrap_with_dfsan_load_label(expr, sz, &span);
                *expr = wrapped;
            }
            if flags.needs_ubsan_type_mismatch() {
                let align = expr.ty().align();
                let wrapped = wrap_with_null_check(expr, &ptr, align, &span, ctx);
                *expr = wrapped;
            }
        },
        ExprKind::Assign(Some(check_kind)) => {
            // 对赋值,需要的是 LHS 的地址 (不读取),所以单独走
            // `wrap_with_mem_check_assign` 路径: 取 &lhs 当作
            // 检查入参,rhs 再赋值。
            let lhs_clone = if let Expr::Assign { l, .. } = expr {
                Some(l.clone())
            } else {
                None
            };
            if let Some(l) = lhs_clone {
                let wrapped =
                    wrap_with_mem_check_assign(&l, expr, check_kind, &span, flags, ctx.arch);
                *expr = wrapped;
            }
            // MSAN store check on assign target
            if flags.needs_msan_check() {
                if let Expr::Assign { l, .. } = expr {
                    let store_sz = l.ty().size().max(1);
                    let lhs_for_msan = l.as_ref().clone();
                    let wrapped = wrap_with_msan_store_check(&lhs_for_msan, expr, store_sz, &span);
                    *expr = wrapped;
                }
            }
            // DFSan store label on assign target
            if flags.needs_dfsan_check() {
                if let Expr::Assign { l, .. } = expr {
                    let store_sz = l.ty().size().max(1);
                    let lhs_for_dfsan = l.as_ref().clone();
                    let wrapped =
                        wrap_with_dfsan_store_label(&lhs_for_dfsan, expr, store_sz, &span);
                    *expr = wrapped;
                }
            }
            // 赋值前的 null check (UBSAN): 包在 LHS 之上
            if flags.needs_ubsan_type_mismatch() {
                let lhs_info = if let Expr::Comma { r, .. } = expr {
                    if let Expr::Assign { l, .. } = r.as_ref() {
                        Some((l.as_ref().clone(), l.ty()))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((lhs, lhs_ty)) = lhs_info {
                    // 与旧实现一样只发一条 handler 调用（是否为空指针由运行期判断），
                    // 但必须带上真实的数据对象与指针实参，不能再传 0/NULL。
                    let ptr_expr = Expr::AddrOf {
                        e: Box::new(lhs),
                        span: span.clone(),
                        ty: Type::Ptr(TyBox::new(ubsan_q(lhs_ty.clone()))),
                    };
                    let null_call = null_deref_check(&ptr_expr, lhs_ty.align(), 0, &span, ctx);
                    // (null_check, original) — original 已经是 (mem_check, assign)
                    let original_ty = expr.ty().clone();
                    let original = expr.clone();
                    *expr = Expr::Comma {
                        l: Box::new(Expr::Comma {
                            l: Box::new(null_call),
                            r: Box::new(Expr::Int {
                                v: 0,
                                span: span.clone(),
                                ty: Type::Int,
                            }),
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        r: Box::new(original),
                        span: span.clone(),
                        ty: original_ty,
                    };
                }
            }
        },
        ExprKind::Assign(None) => {
            // MSAN: 直接赋值给局部变量 = 初始化，解开 poison。
            // `check_store_N` 的运行时语义就是 unpoison，所以这里只是把调用
            // 补到「左值是 Ident」这条原本没有 store 检查的路径上；否则
            // `int x; x = 7; return x;` 会一直带着声明处的 poison 误报。
            if flags.needs_msan_check() {
                if let Expr::Assign { l, .. } = expr {
                    if let Expr::Ident { name, ty, .. } = l.as_ref() {
                        let nm = name.name.to_string();
                        let sz = ty.size();
                        if ctx.msan_poisoned.contains(&nm)
                            && matches!(sz, 1 | 2 | 4 | 8 | 16)
                            && !matches!(ty, Type::Array(..))
                        {
                            let lhs = l.as_ref().clone();
                            let wrapped = wrap_with_msan_store_check(&lhs, expr, sz, &span);
                            *expr = wrapped;
                        }
                    }
                }
            }
        },
        ExprKind::IncDec(Some(check_kind), lhs) => {
            // 对 ++/-- 内存目标 (Deref/Index/ArrowMember) 补 store 检查:
            // 用插桩前 lvalue 的地址作入参, 检查在自增/自减求值前执行。
            let wrapped =
                wrap_with_mem_check_assign(&lhs, expr, check_kind, &span, flags, ctx.arch);
            *expr = wrapped;
        },
        ExprKind::IncDec(None, _) => {},
    }
}

#[derive(Debug, Clone)]
enum ExprKind {
    Trivial,
    Binop(BinOp),
    Unary(UnOp, Type),
    Deref(usize, Expr),
    Index(usize, Expr),
    ArrowMember(usize, Expr),
    Assign(Option<MemCheckKind>),
    IncDec(Option<MemCheckKind>, Box<Expr>),
    /// Indirect call through function pointer — CFI type check.
    IndirectCall(Type),
}

fn expr_span(e: &Expr) -> Span {
    match e {
        Expr::Int { span, .. }
        | Expr::Float { span, .. }
        | Expr::ComplexLit { span, .. }
        | Expr::ComplexIntLit { span, .. }
        | Expr::Real { span, .. }
        | Expr::Imag { span, .. }
        | Expr::String { span, .. }
        | Expr::Char { span, .. }
        | Expr::Ident { span, .. }
        | Expr::Binop { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Call { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Cond { span, .. }
        | Expr::Cast { span, .. }
        | Expr::Index { span, .. }
        | Expr::Member { span, .. }
        | Expr::AddrOf { span, .. }
        | Expr::Deref { span, .. }
        | Expr::PostInc { span, .. }
        | Expr::PostDec { span, .. }
        | Expr::PreInc { span, .. }
        | Expr::PreDec { span, .. }
        | Expr::CompoundLit { span, .. }
        | Expr::InitList { span, .. }
        | Expr::StmtExpr { span, .. }
        | Expr::Comma { span, .. }
        | Expr::VaArg { span, .. }
        | Expr::VaArgPack { span, .. }
        | Expr::AsmExpr { span, .. }
        | Expr::LabelAddr { span, .. } => span.clone(),
        Expr::SizeofTy { span, .. }
        | Expr::AlignofTy { span, .. }
        | Expr::SizeofExpr { span, .. }
        | Expr::AlignofExpr { span, .. }
        | Expr::Offsetof { span, .. } => span.clone(),
    }
}

impl Expr {
    fn span(&self) -> Span {
        expr_span(self)
    }
}

/// 哪些二元运算算「比较」、要插 `__sanitizer_cov_trace_cmp*`。
///
/// **`&&`/`||` 不在其中**：GCC 的 `sancov_pass`（`gcc/sancov.cc`）只对
/// `TREE_CODE_CLASS(rhs_code) == tcc_comparison` 的赋值、`GIMPLE_COND` 与
/// `GIMPLE_SWITCH` 插桩 —— 逻辑与/或在 GIMPLE 里已经拆成两条条件跳转，不是比较指令；
/// clang 的 trace-cmp 同理只认 `icmp/fcmp/switch`。
///
/// 按「比较」插桩的代价在这里不是多几条回调，而是**把常量条件变成不可折的表达式**：
/// `if (__builtin_constant_p(pf) && __builtin_constant_p(hook) && …)` 会被包成
/// `({ int __dcc_cmp_a = 0; …; __dcc_cmp_a && __dcc_cmp_b; })`，`const_eval` 再也
/// 判不出这个 0 ⇒ 死臂里 `static_branch_unlikely(&nf_hooks_needed[pf][hook])` 留下的
/// `asm goto … "i" (__inl$_key)` 被真编出来（`ip_hook`/`NF_HOOK_LIST` 的外联副本里
/// `key` 是形参，立即数约束永远等不到常量）⇒ `net/ipv4/ip_input.o` 等整片 E0311。
/// 实测夹具：`dcc -O2 -fsanitize-coverage=trace-cmp` 编 nf_hook 那一形，去掉这两个
/// 运算符后死臂照 gcc 一样整块消失。
fn is_compare_op(op: BinOp) -> bool {
    matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge)
}

fn is_integer_ty(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Int128
            | Type::UInt128
            | Type::Enum(_, _, _)
    )
}

fn is_signed_int(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Char
            | Type::SChar
            | Type::Short
            | Type::Int
            | Type::Long
            | Type::LongLong
            | Type::Int128
            | Type::Enum(_, _, _)
    )
}

fn is_const_arith(e: &Expr) -> bool {
    crate::const_eval::eval(e).is_ok()
}

/// 内存访问分类:决定插入哪个 load/store 检查回调。
#[derive(Debug, Clone, Copy)]
enum MemCheckKind {
    /// `__asan_loadN(addr)`
    Load(usize),
    /// `__asan_storeN(addr)`
    Store(usize),
}

/// 判断 LHS 是否需要插入 store 前的检查 (deref / arrow-member / index)。
fn classify_store_target(l: &Expr) -> Option<MemCheckKind> {
    match l {
        Expr::Deref { ty, .. } => Some(MemCheckKind::Store(ty.size().max(1))),
        Expr::Index { ty, .. } => Some(MemCheckKind::Store(ty.size().max(1))),
        Expr::Member {
            ty, is_arrow: true, ..
        } => Some(MemCheckKind::Store(ty.size().max(1))),
        _ => None,
    }
}

// UBSan 诊断元数据对象
//
// 内核（以及 userspace libubsan）的 handler 第一个参数都是**数据指针**，一进去就
// 解引用：
//   * `lib/ubsan.c:suppress_report()` 读/写 `data->location.reported`；
//   * `ubsan_prologue()` 读 `location.file_name/line/column`；
//   * shift/overflow 读 `data->lhs_type->type_name` 与 `type_info`。
// 旧实现把这个参数写成常量 0，handler 必崩（实测 CR2=0x18）。所以这里在 AST 层
// 生成**真实存在**的静态元数据对象，布局严格对齐内核 `lib/ubsan.h`：
//
//   struct source_location { const char *file_name; u32 line; u32 column; }  // 16B
//   struct type_descriptor { u16 type_kind; u16 type_info; char type_name[]; }
//   struct shift_out_of_bounds_data { location; lhs_type*; rhs_type*; }      // 32B
//   struct overflow_data { location; type*; }                                // 24B
//   struct type_mismatch_data_v1 { location; type*; u8 log_align; u8 kind; } // 32B
//
// 注意：`location.reported` 会被内核 `test_and_set_bit()` **写**（它是去重位），
// 所以元数据不能放 `.rodata` / `.data.rel.ro`（vmlinux.lds 把它们并进只读的
// `.rodata` 输出段）。这里走默认的 `.data`（可写），与 GCC 把 `SourceLocation`
// 放进 `.data.rel.local` 同一考虑：可写、可重定位、不是 `.discard.*`。

fn ubsan_q(base: Type) -> QualType {
    QualType::new(base)
}

fn ubsan_field(name: &str, ty: Type, offset: usize) -> Field {
    Field {
        name: name.to_string(),
        ty,
        offset,
        bit_width: None,
        bit_offset: 0,
        quals: crate::ast::QualifierFlags::NONE,
        ptr_quals: Vec::new(),
        field_align: None,
        field_packed: false,
    }
}

fn ubsan_anon_struct(fields: Vec<Field>, align: usize) -> Type {
    Type::Struct(crate::symbol::Sym::EMPTY, Arc::new(fields), align, false, false)
}

fn ubsan_source_location_ty() -> Type {
    ubsan_anon_struct(
        vec![
            ubsan_field("file_name", Type::Ptr(TyBox::new(ubsan_q(Type::Char))), 0),
            ubsan_field("line", Type::UInt, 8),
            ubsan_field("column", Type::UInt, 12),
        ],
        8,
    )
}

fn ubsan_type_descriptor_ty(name_len: usize) -> Type {
    ubsan_anon_struct(
        vec![
            ubsan_field("type_kind", Type::UShort, 0),
            ubsan_field("type_info", Type::UShort, 2),
            ubsan_field(
                "type_name",
                Type::Array(TyBox::new(ubsan_q(Type::Char)), ArraySize::Const(name_len)),
                4,
            ),
        ],
        2,
    )
}

fn ubsan_type_desc_ptr_ty() -> Type {
    Type::Ptr(TyBox::new(ubsan_q(ubsan_type_descriptor_ty(1))))
}

fn ubsan_overflow_data_ty() -> Type {
    ubsan_anon_struct(
        vec![
            ubsan_field("location", ubsan_source_location_ty(), 0),
            ubsan_field("type", ubsan_type_desc_ptr_ty(), 16),
        ],
        8,
    )
}

fn ubsan_shift_data_ty() -> Type {
    ubsan_anon_struct(
        vec![
            ubsan_field("location", ubsan_source_location_ty(), 0),
            ubsan_field("lhs_type", ubsan_type_desc_ptr_ty(), 16),
            ubsan_field("rhs_type", ubsan_type_desc_ptr_ty(), 24),
        ],
        8,
    )
}

fn ubsan_type_mismatch_v1_ty() -> Type {
    ubsan_anon_struct(
        vec![
            ubsan_field("location", ubsan_source_location_ty(), 0),
            ubsan_field("type", ubsan_type_desc_ptr_ty(), 16),
            ubsan_field("log_alignment", Type::UChar, 24),
            ubsan_field("type_check_kind", Type::UChar, 25),
        ],
        8,
    )
}

/// 整数类型的 libubsan/clang TypeDescriptor 编码：`(name, type_kind, type_info)`。
/// 整型 `type_kind = 0`，`type_info = (log2(bit_width) << 1) | is_signed`。
fn ubsan_int_desc(ty: &Type) -> Option<(&'static str, u16, u16)> {
    Some(match ty {
        Type::Bool => ("_Bool", 0, 1),
        // 与 dcc 的 `Type::Char` 语义/既有 `ubsan_type_info` 保持一致：
        // dcc 不区分 `-funsigned-char`，`Char` 按 signed 处理（codegen 对
        // `char` 的移位/比较用符号扩展）。
        Type::Char => ("char", 0, (3 << 1) | 1),
        Type::SChar => ("signed char", 0, (3 << 1) | 1),
        Type::UChar => ("unsigned char", 0, 3 << 1),
        Type::Short => ("short", 0, (4 << 1) | 1),
        Type::UShort => ("unsigned short", 0, 4 << 1),
        Type::Int => ("int", 0, (5 << 1) | 1),
        Type::UInt => ("unsigned int", 0, 5 << 1),
        Type::Long => ("long", 0, (6 << 1) | 1),
        Type::ULong => ("unsigned long", 0, 6 << 1),
        Type::LongLong => ("long long", 0, (6 << 1) | 1),
        Type::ULongLong => ("unsigned long long", 0, 6 << 1),
        Type::Int128 => ("__int128", 0, (7 << 1) | 1),
        Type::UInt128 => ("unsigned __int128", 0, 7 << 1),
        // 枚举参与算术时按整型提升后的类型描述；有底层类型就跟着它。
        Type::Enum(_, _, Some(under)) => return ubsan_int_desc(&under.base),
        Type::Enum(_, _, None) => ("int", 0, (5 << 1) | 1),
        _ => return None,
    })
}

/// 非整数类型（指针/浮点/聚合）的可读名字，用于 type_mismatch 一类只打印
/// `type_name` 的通道。
fn ubsan_type_display_name(ty: &Type) -> String {
    match ty {
        Type::Void => "void".into(),
        Type::Float => "float".into(),
        Type::Double => "double".into(),
        Type::LongDouble => "long double".into(),
        Type::Ptr(inner) => format!("{} *", ubsan_type_display_name(&inner.base)),
        Type::Array(inner, _) => format!("{} []", ubsan_type_display_name(&inner.base)),
        Type::Struct(name, _, _, _, _) | Type::Union(name, _, _, _, _) | Type::Enum(name, _, _) => {
            if name.is_empty() {
                "struct".into()
            } else {
                name.to_string()
            }
        },
        other => ubsan_int_desc(other)
            .map(|(n, _, _)| n.to_string())
            .unwrap_or_else(|| "<unknown>".into()),
    }
}

fn ubsan_ident(name: &str, span: &Span) -> Ident {
    Ident {
        name: name.to_string().into(),
        span: span.clone(),
    }
}

fn ubsan_int_expr(v: i128, ty: Type, span: &Span) -> Expr {
    Expr::Int {
        v,
        span: span.clone(),
        ty,
    }
}

fn ubsan_zstr(s: &str, span: &Span) -> Expr {
    let mut data = s.as_bytes().to_vec();
    data.push(0);
    Expr::String {
        data,
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(ubsan_q(Type::Char))),
    }
}

fn ubsan_static_var(name: String, ty: Type, init: Expr, span: &Span) -> Decl {
    Decl::Var(Box::new(VarDecl {
        ty,
        name: ubsan_ident(&name, span),
        init: Some(init),
        span: span.clone(),
        is_extern: false,
        is_static: true,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: vec![],
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: crate::ast::QualifierFlags::NONE,
        addr_space: crate::ast::AddrSpace::None,
        tls_model: None,
        asm_label: None,
    }))
}

fn ubsan_location_init(span: &Span, line_map: &[crate::preproc::LineSpan]) -> InitItem {
    // `span` 来自预处理流坐标；写进目标文件的 source_location 必须是源文件坐标，
    // 否则运行期打印的是预处理行号（cgroup.c:6319 → 130146）。
    let mut located = span.clone();
    crate::driver::remap_span(&mut located, line_map);
    let span = &located;
    InitItem::Designated {
        designator: Box::new(Designator::Field(ubsan_ident("location", span))),
        value: Expr::InitList {
            ty: ubsan_source_location_ty(),
            inits: vec![
                InitItem::Designated {
                    designator: Box::new(Designator::Field(ubsan_ident("file_name", span))),
                    value: ubsan_zstr(span.file(), span),
                },
                InitItem::Designated {
                    designator: Box::new(Designator::Field(ubsan_ident("line", span))),
                    value: ubsan_int_expr(span.line as i128, Type::UInt, span),
                },
                InitItem::Designated {
                    designator: Box::new(Designator::Field(ubsan_ident("column", span))),
                    value: ubsan_int_expr(span.col as i128, Type::UInt, span),
                },
            ],
            span: span.clone(),
        },
    }
}

fn ubsan_addr_of_var(var: &str, span: &Span) -> Expr {
    Expr::AddrOf {
        e: Box::new(Expr::Ident {
            name: ubsan_ident(var, span),
            span: span.clone(),
            ty: ubsan_type_descriptor_ty(1),
        }),
        span: span.clone(),
        ty: ubsan_type_desc_ptr_ty(),
    }
}

/// 生成（或复用）一个 TypeDescriptor 全局对象，返回其符号名。
fn ubsan_type_desc_var(ctx: &mut InstrumentCtx, ty: &Type, span: &Span) -> String {
    let (name, kind, info) = match ubsan_int_desc(ty) {
        Some((n, k, i)) => (n.to_string(), k, i),
        None => (ubsan_type_display_name(ty), 0xffff, 0),
    };
    let key = (kind, info, name.clone());
    if let Some(v) = ctx.ubsan_type_descs.get(&key) {
        return v.clone();
    }
    let var = format!("__dcc_ubsan_type_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let mut zname = name.into_bytes();
    zname.push(0);
    let desc_ty = ubsan_type_descriptor_ty(zname.len());
    let init = Expr::InitList {
        ty: desc_ty.clone(),
        inits: vec![
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type_kind", span))),
                value: ubsan_int_expr(kind as i128, Type::UShort, span),
            },
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type_info", span))),
                value: ubsan_int_expr(info as i128, Type::UShort, span),
            },
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("type_name", span))),
                value: Expr::String {
                    data: zname,
                    span: span.clone(),
                    ty: Type::Ptr(TyBox::new(ubsan_q(Type::Char))),
                },
            },
        ],
        span: span.clone(),
    };
    ctx.ubsan_meta_decls
        .push(ubsan_static_var(var.clone(), desc_ty, init, span));
    ctx.ubsan_type_descs.insert(key, var.clone());
    var
}

/// `struct { source_location; type_descriptor *lhs; type_descriptor *rhs; }`
/// 全局对象（shift 与 float_cast 布局相同），返回符号名。
fn ubsan_pair_data_var(
    ctx: &mut InstrumentCtx,
    tag: &str,
    lhs_ty: &Type,
    rhs_ty: &Type,
    span: &Span,
) -> String {
    let (lhs_name, _, _) = match ubsan_int_desc(lhs_ty) {
        Some((n, k, i)) => (n.to_string(), k, i),
        None => (ubsan_type_display_name(lhs_ty), 0xffff, 0),
    };
    let (rhs_name, _, _) = match ubsan_int_desc(rhs_ty) {
        Some((n, k, i)) => (n.to_string(), k, i),
        None => (ubsan_type_display_name(rhs_ty), 0xffff, 0),
    };
    let key = format!(
        "{}\0{}\0{}\0{}\0{}\0{}",
        tag,
        span.file(),
        span.line,
        span.col,
        lhs_name,
        rhs_name
    );
    if let Some(v) = ctx.ubsan_data_objs.get(&key) {
        return v.clone();
    }
    let lhs_desc = ubsan_type_desc_var(ctx, lhs_ty, span);
    let rhs_desc = ubsan_type_desc_var(ctx, rhs_ty, span);
    let var = format!("__dcc_ubsan_data_{}", ctx.ubsan_seq);
    ctx.ubsan_seq += 1;
    let ty = ubsan_shift_data_ty();
    let init = Expr::InitList {
        ty: ty.clone(),
        inits: vec![
            ubsan_location_init(span, &ctx.line_map),
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("lhs_type", span))),
                value: ubsan_addr_of_var(&lhs_desc, span),
            },
            InitItem::Designated {
                designator: Box::new(Designator::Field(ubsan_ident("rhs_type", span))),
                value: ubsan_addr_of_var(&rhs_desc, span),
            },
        ],
        span: span.clone(),
    };
    ctx.ubsan_meta_decls
        .push(ubsan_static_var(var.clone(), ty, init, span));
    ctx.ubsan_data_objs.insert(key, var.clone());
    var
}
