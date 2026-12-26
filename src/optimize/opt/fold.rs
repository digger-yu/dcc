fn item_has_unresolved_constp(it: &BlockItem) -> bool {
    match it {
        BlockItem::Stmt(s) => stmt_has_unresolved_constp(s),
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .map(expr_has_unresolved_constp)
            .unwrap_or(false),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .map(|b| b.items.iter().any(item_has_unresolved_constp))
            .unwrap_or(false),
        _ => false,
    }
}

fn stmt_has_unresolved_constp(s: &Stmt) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_has_unresolved_constp(e),
        Stmt::Return { val, .. } => val
            .as_ref()
            .map(expr_has_unresolved_constp)
            .unwrap_or(false),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_unresolved_constp(cond)
                || stmt_has_unresolved_constp(then_)
                || else_
                    .as_ref()
                    .map(|e| stmt_has_unresolved_constp(e))
                    .unwrap_or(false)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            expr_has_unresolved_constp(cond) || stmt_has_unresolved_constp(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .map(|i| stmt_has_unresolved_constp(i))
                .unwrap_or(false)
                || cond
                    .as_deref()
                    .map(expr_has_unresolved_constp)
                    .unwrap_or(false)
                || step
                    .as_deref()
                    .map(expr_has_unresolved_constp)
                    .unwrap_or(false)
                || stmt_has_unresolved_constp(body)
        },
        Stmt::Block { b, .. } => b.items.iter().any(item_has_unresolved_constp),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            expr_has_unresolved_constp(expr)
                || prelude.iter().any(item_has_unresolved_constp)
                || cases
                    .iter()
                    .any(|c| c.body.items.iter().any(item_has_unresolved_constp))
        },
        Stmt::Label { stmt, .. } => stmt_has_unresolved_constp(stmt),
        _ => false,
    }
}

/// 折叠表达式的入口。
///
/// 折叠规则仍然只有 `fold_expr` 一份，这里只决定「子树怎么交给它」：
///   * **默认（clone）**：`*e = fold_expr(e.clone(), fenv_access)`。
///   * **`DCC_FOLD_INPLACE=1`（move）**：把子树 move 出来交给 `fold_expr`，折完再放回。
///
/// 为什么默认是 clone 而不是 move（实测，非直觉）：move 路径确实省掉了整棵深拷
/// （`fs/open.i` 单次 `-O2` 少分配约 5.3e5 次 Box、总字节 5.20 GB → 4.89 GB），
/// 但**产物逐字节相同的前提下更慢**：
///   * `fs/open.i` CPU 时间：move 8.26 s vs clone 7.61 s（×1.086）；
///   * torture 60 单元：move 795 ms vs clone 755 ms（×1.05）；
///   * 差异不在编译逻辑本身（`_int_malloc` 自身耗时涨 3 倍，`ast_gvn` 1934 → 1197 ms，
///     而 `ast_gvn` 根本不调折叠）。最可信的解释是**空间局部性**：move 路径把刚释放的
///     旧节点箱子立刻复用给新树，AST 被摊成「新旧交织」的碎块；clone 路径一次性拿到
///     连续的新段，后续指针追逐型 pass（ast_gvn 的 DFS）缓存命中率高得多。
/// 两个路径的 `.o` 在 6 个内核热点 TU + 60 个 torture 单元上 sha256 全等
/// （`tmpx/bytecheck.sh`），所以默认选的只是快慢，不是语义。
fn fold_expr_mut(e: &mut Expr, fenv_access: bool) {
    static INPLACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let inplace =
        *INPLACE.get_or_init(|| std::env::var_os("DCC_FOLD_INPLACE").is_some_and(|v| v == "1"));
    if !inplace {
        *e = fold_expr(e.clone(), fenv_access);
        return;
    }
    // 占位节点会在同一语句末被 `fold_expr` 的结果覆盖，不会逃逸出去。
    let placeholder = Expr::Int {
        v: 0,
        span: Span::point("", 0, 0),
        ty: crate::ast::Type::Int,
    };
    let owned = std::mem::replace(e, placeholder);
    *e = fold_expr(owned, fenv_access);
}

fn fold_expr(e: Expr, fenv_access: bool) -> Expr {
    let e = match e {
        Expr::Binop { op, l, r, span, ty } => {
            let l = Box::new(fold_expr(*l, fenv_access));
            let r = Box::new(fold_expr(*r, fenv_access));
            // 短路求值：`0 && R` 恒为 0、`1 || R` 恒为 1，而 **R 根本不会被求值** ⇒ R 里有
            // 函数调用也照样能丢。这一条不是顺手优化：内核里 `RCU_LOCKDEP_WARN(...)` 展开就
            // 是 `do { } while (0 && (!(lockdep_is_held(&l->m) || rcu_read_lock_held())));`，
            // 而 `lockdep_is_held`/`lock_is_held` 在 `!CONFIG_PROVE_LOCKING` 下只有 `extern`
            // 声明（`include/linux/lockdep.h` 注释自己写「depend on dead code elimination」），
            // 不丢 R 就变成链接期 `undefined reference to 'lockdep_is_held'`（实测 94 + 17 处）。
            // 反面：选择子 L 非常量时绝不能动 R（会改变到底调不调用）。
            match op {
                crate::ast::BinOp::AndAnd => {
                    if let Expr::Int { v, .. } = l.as_ref() {
                        if *v == 0 {
                            return Expr::Int { v: 0, span, ty };
                        }
                    }
                    // 【`X && 常量0` 的吸收】`l` 求值、`r` 定值：`r` 的值恒 0 时整式恒 0。
                    //
                    // 为什么不能只靠上面的「左零」：常量桩代回把实参求值写成
                    // `Comma{实参, 常量}`（见 `fold_const_return_calls`），值在逗号右边，
                    // 而 `const_eval::eval` 要求逗号**左边也是常量** ⇒ 整条 `&&` 链折不下来。
                    // 实测 `mm/memory.o`：
                    //     else if (details && details->single_folio
                    //              && folio_test_pmd_mappable(details->single_folio)  // THP 关 ⇒ return false 桩
                    //              && next - addr == HPAGE_PMD_SIZE && pmd_none(*pmd))
                    // 死臂里的 `__compiletime_assert_521` 就卡在这（gcc 那一侧整条链是常量假）。
                    if const_eval_through_comma(&r) == Some(0) {
                        return and_or_result(*l, 0, span, ty);
                    }
                },
                crate::ast::BinOp::OrOr => {
                    if let Expr::Int { v, .. } = l.as_ref() {
                        if *v != 0 {
                            return Expr::Int { v: 1, span, ty };
                        }
                    }
                    // 对称的一条：`r` 的值恒非 0 ⇒ 整式恒 1（`l` 的求值照保）。
                    if let Some(v) = const_eval_through_comma(&r) {
                        if v != 0 {
                            return and_or_result(*l, 1, span, ty);
                        }
                    }
                },
                _ => {},
            }
            // 【一侧是 0 的位运算恒等式】`const_eval` 只在**两侧都能求值**时才给答案，
            // 而内核里大量这一形：
            //     ia32_frame &= (IS_ENABLED(CONFIG_X86_32) || IS_ENABLED(CONFIG_IA32_EMULATION));
            // 右半边折成字面量 0，整条却留在运行时，于是紧随其后的
            // `if (ia32_frame && use_fxsr())` 也折不掉；死支里只有 CONFIG_IA32_EMULATION
            // 才存在的 `convert_from_fxsr`/`convert_to_fxsr` 于是成了链接期 undefined
            // reference（实测 `arch/x86/kernel/fpu/signal.o`：各一条，gcc 那一侧整块消失）。
            // 只在「被吸收的那一侧不需要发代码」时做：`f(&x) & 0` 仍必须调用 f，
            // volatile 读也仍必须读（用 `discarded_value_needs_code` 而不是
            // `expr_has_side_effects`：后者对 volatile 读和 StmtExpr 都不敏感）。
            if ty.is_int() {
                let zero = |e: &Expr| matches!(e, Expr::Int { v: 0, .. });
                // `x & 0` / `x * 0` ⇒ 0
                if matches!(op, crate::ast::BinOp::And | crate::ast::BinOp::Mul) {
                    let other = if zero(&l) {
                        Some(&r)
                    } else if zero(&r) {
                        Some(&l)
                    } else {
                        None
                    };
                    if let Some(o) = other {
                        if !crate::semantics::discarded_value_needs_code(o) {
                            return Expr::Int { v: 0, span, ty };
                        }
                    }
                }
                // `x | 0` / `x ^ 0` / `x << 0` / `x >> 0` ⇒ x（结果类型一致时才收，
                // 否则整型提升/转换的类型得留着）
                if zero(&r)
                    && matches!(
                        op,
                        crate::ast::BinOp::Or
                            | crate::ast::BinOp::Xor
                            | crate::ast::BinOp::Shl
                            | crate::ast::BinOp::Shr
                    )
                    && l.ty() == ty
                {
                    return *l;
                }
                // 交换律那一形：`0 | x` / `0 ^ x`。parser 的复合赋值展开把可交换
                // 运算的 RHS 摆在左边（`x |= 0` ⇒ `Binop{ Or, l: 0, r: x }`，
                // 让 RHS 先求值），所以恒等式必须两侧都试。
                if zero(&l)
                    && matches!(op, crate::ast::BinOp::Or | crate::ast::BinOp::Xor)
                    && r.ty() == ty
                {
                    return *r;
                }
                // 【移位：常量左操作数】
                //   `0 << x` / `0 >> x` ⇒ 0；
                //   `(-1) >> x` ⇒ -1 —— C 的移位**只对左操作数**做整型提升，结果类型
                //   就是左操作数提升后的类型；左操作数为有符号全 1 时算术右移恒补 1。
                //   `~0u >> x` 那种无符号左操作数是逻辑右移，不在此列（结果不是全 1）。
                // 右操作数仍可能被求值（`0 << f()` 必须调 f、`0 << vvol` 必须读），
                // 只在它不需要发代码时才丢。execute/shiftopt-1.c 的 `0<<x`/`0>>x`/
                // `-1>>x`/`~0>>x` 四条就靠它折掉，否则 `link_error` 活到链接期。
                if matches!(op, crate::ast::BinOp::Shl | crate::ast::BinOp::Shr) {
                    let lhs_zero = matches!(l.as_ref(), Expr::Int { v: 0, .. });
                    let lhs_all_ones_signed = matches!(
                        l.as_ref(),
                        Expr::Int { v: -1, ty: lt, .. }
                            if matches!(
                                lt,
                                crate::ast::Type::Char
                                    | crate::ast::Type::SChar
                                    | crate::ast::Type::Short
                                    | crate::ast::Type::Int
                                    | crate::ast::Type::Long
                                    | crate::ast::Type::LongLong
                            )
                    );
                    let foldable =
                        lhs_zero || (matches!(op, crate::ast::BinOp::Shr) && lhs_all_ones_signed);
                    if foldable && !crate::semantics::discarded_value_needs_code(&r) {
                        return Expr::Int {
                            v: if lhs_zero { 0 } else { -1 },
                            span,
                            ty,
                        };
                    }
                }
            }
            // 整数常量折叠: 优先使用 const_eval (类型感知, 正确处理
            // 无符号类型宽度和溢出语义).
            if let (Expr::Int { .. }, Expr::Int { .. }) = (l.as_ref(), r.as_ref()) {
                // 借用求值，不再为调 eval_full 构造 Binop 副本。
                if let Ok(v) = const_eval::eval_binop(op, l.as_ref(), r.as_ref(), &ty, fenv_access)
                {
                    if let Some(iv) = v.as_int() {
                        return Expr::Int { v: iv, span, ty };
                    }
                }
            }
            // FENV_ACCESS ON: 不折叠浮点常量运算 (舍入模式可能被 fesetround
            // 在运行时改变, 编译期折叠将按默认舍入求值, 语义错误).
            // 无符号 `x / 2^N` → `x >> N`、`x % 2^N` → `x & (2^N - 1)`（AST 层）。
            // 与 SSA `strength_reduction` 同口径：只看结果类型无符号，避免有符号
            // 除法向零取整 / 取模符号带来的语义差异。放在 SSA 之前是因为严格构建
            // 退避到 analysis-only 的函数（短路右操作数带副作用等）不会再过 SSA
            // 强度削减，而 `% 128` 这类写法仍应落成 `and` 而不是 `div`。
            let unsigned_result = matches!(
                ty,
                Type::UChar
                    | Type::UShort
                    | Type::UInt
                    | Type::ULong
                    | Type::ULongLong
                    | Type::UInt128
                    | Type::Bool
            );
            if unsigned_result && matches!(op, BinOp::Div | BinOp::Mod) {
                if let Expr::Int { v, .. } = r.as_ref() {
                    if *v > 0 && (*v & (*v - 1)) == 0 {
                        let span_c = span.clone();
                        let ty_c = ty.clone();
                        match op {
                            BinOp::Mod => {
                                return Expr::Binop {
                                    op: BinOp::And,
                                    l,
                                    r: Box::new(Expr::Int {
                                        v: *v - 1,
                                        span: span_c,
                                        ty: ty_c,
                                    }),
                                    span,
                                    ty,
                                };
                            },
                            BinOp::Div => {
                                return Expr::Binop {
                                    op: BinOp::Shr,
                                    l,
                                    r: Box::new(Expr::Int {
                                        v: v.trailing_zeros() as i128,
                                        span: span_c,
                                        ty: ty_c,
                                    }),
                                    span,
                                    ty,
                                };
                            },
                            _ => {},
                        }
                    }
                }
            }
            if !fenv_access {
                if let (Expr::Float { c: lc, .. }, Expr::Float { c: rc, .. }) =
                    (l.as_ref(), r.as_ref())
                {
                    // LongDouble / Float128 不做编译期折叠：宿主无 80-bit /
                    // 128-bit 运算，f64 中转会把 binary128 的低位舍掉——
                    // `1.0f128 - FLT128_EPSILON * 0.5f128` 的正确值
                    // 1 - 2^-113 在 f64 里就是 1.0，整条比较因此恒真
                    // (float128-floath.c 最后一条检查 abort)。
                    if lc.is_long_double()
                        || rc.is_long_double()
                        || lc.is_float128()
                        || rc.is_float128()
                    {
                        // fall through, keep original expression
                    } else if let Some(v) = eval_float_binop(op, lc.as_f64(), rc.as_f64()) {
                        // 结果精度必须匹配目标类型: Float 结果截为 f32
                        let c = if matches!(ty, crate::ast::Type::Float) {
                            crate::ast::FloatConst::F32(v as f32)
                        } else {
                            crate::ast::FloatConst::F64(v)
                        };
                        return Expr::Float { c, span, ty };
                    }
                }
            }
            Expr::Binop { op, l, r, span, ty }
        },
        Expr::Unary { op, e, span, ty } => {
            let e = Box::new(fold_expr(*e, fenv_access));
            // 整数一元运算折叠: 使用 const_eval (类型感知, 正确处理
            // BitNot 的类型宽度掩码).
            if let Expr::Int { .. } = e.as_ref() {
                // 借用求值，不再构造 Unary 副本。
                if let Ok(v) = const_eval::eval_unary(op, e.as_ref(), fenv_access) {
                    if let Some(iv) = v.as_int() {
                        return Expr::Int { v: iv, span, ty };
                    }
                }
            }
            Expr::Unary { op, e, span, ty }
        },
        // 显式转换包着的子表达式同样要折：`(int)((r + a) % 128)` 的 `% 128`
        // 以前整棵留在 Cast 里面（`fold_expr` 没这一臂 ⇒ 落进 `other => other`），
        // AST 强度削减、常量折叠与语句表达式回填都进不去。
        Expr::Cast { ty, e, span } => {
            let e = Box::new(fold_expr(*e, fenv_access));
            Expr::Cast { ty, e, span }
        },
        Expr::Call {
            callee,
            args,
            span,
            ty,
        } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if name.name == "__builtin_constant_p" && args.len() == 1 {
                    // 参数本身是编译期常量 (字面量或可完全折叠的表达式) 时直接折 1,
                    // 与 GCC 及后端兜底一致 (`constp.c`/`builtins.c` 等夹具)。
                    // 但变量参数**不在此急切折 0**: 留给后续 -O2 的 SCCP —— 参数被
                    // 常量传播成常量后这里应折 1 (修复 modref-2)；若没有 SCCP
                    // (如 -O0) 则保留调用，由后端兜底 (变量参数 → 0)。
                    if const_eval::is_constant_p_arg(&args[0]) {
                        return Expr::Int { v: 1, span, ty };
                    }
                    // 非常量参数: 保留调用, 不折 0.
                }
            }
            Expr::Call {
                callee: Box::new(fold_expr(*callee, fenv_access)),
                args: args
                    .into_iter()
                    .map(|a| fold_expr(a, fenv_access))
                    .collect(),
                span,
                ty,
            }
        },
        // 三元 `?:`：先把三个子表达式各自折叠，**再**判条件常量。
        // 缺这一步就不是「少一个优化」而是「语义留住运行时」：内核
        // `static_cpu_has(bit)`/`cpu_feature_enabled(bit)` 展开就是
        // `(__builtin_constant_p(...) && REQUIRED_MASK_BIT_SET(...)) ? 1 : _static_cpu_has(bit)`，
        // 条件原本不是 `Int`，只有子表达式折完才变成 `Int`。条件不折，整个三元留在
        // 运行时，里面的 `__always_inline` 调用点就永远嵌在表达式里不被展开
        // ⇒ `try_static_inline_general` 的 `call_site_shape` 不接这一形，callee 另发一份
        // 独立副本，而它自己的 `"i"` 操作数只能是寄存器（硬失败）。
        Expr::Cond {
            cond,
            then_,
            else_,
            span,
            ty,
        } => {
            let cond = Box::new(fold_expr(*cond, fenv_access));
            let then_ = Box::new(fold_expr(*then_, fenv_access));
            let else_ = Box::new(fold_expr(*else_, fenv_access));
            // 条件到底是不是编译期值：先认「折完就是 `Int`」，再走 `const_eval` 整体求值。
            // 只认 `Int` 会漏掉一整类条件：`__builtin_constant_p(内联临时量)` 在 parser 与
            // 上面那条 `Call` 臂里都是「不急切折 0」（要把机会留给 SCCP/modref），于是它
            // 永远不是 `Int`，三元就留在运行时 ⇒ 两个分支都被编，而非常量的那一支里带
            // `"i"(形参)` 的 asm 根本编不出（实测 `kernel/ptrace.o`：`include/linux/wait_bit.h`
            // `wait_on_bit` 展开就是 `__builtin_constant_p(bit) ? 常量写法 : 运行时写法`，
            // 报 `impossible constraint in 'asm' … (1 << (__inl3151$_nr & 7))`）。
            // 判据不另起一份：`fold_branches_block` 折 `Stmt::If` 用的就是同一条 `const_eval`，
            // 而 `__builtin_constant_p` 的答案也由 `const_eval` 自己在同一个地方给。
            // 条件里还挂着未解析的 `__builtin_constant_p` 时**不折**这一条：`const_eval`
            // 此刻只能答 0，折下去就选错边（现场见 [`expr_has_unresolved_constp`]）。
            let taken_is_then = match cond.as_ref() {
                Expr::Int { v, .. } => Some(*v != 0),
                _ if expr_has_unresolved_constp(&cond) => None,
                _ => const_eval::eval_full(&cond, fenv_access)
                    .ok()
                    .and_then(|v| v.as_int())
                    .map(|v| v != 0),
            };
            if let Some(taken_then) = taken_is_then {
                // 【死臂里定义了源标号就不能折】`1 ? 1 : ({ a : 1; })` 被丢的是 else 臂，
                // 而 `a` 的定义就在那个语句表达式里，外面的 `&&a` 仍指向它 ⇒ 发射期
                // `E1103: references internal label '.Ll_f_a' which has no entry in this
                // TU's symtab`（`tests/gcc-torture` 的 `compile/pr17913.c`）。
                // 判据与语句级拦网同一条口径：非内联器自造的标号一律保守留住
                // （[`is_inliner_label`]）；`&&label` 不进 `live_refs`，所以这里
                // 不区分「臂外真有没有人引用」。
                let dropped: &Expr = if taken_then { &else_ } else { &then_ };
                let dropped_has_src_label = crate::ast_dispatch::label_defs_of_expr(dropped)
                    .iter()
                    .any(|d| !is_inliner_label(d));
                if !dropped_has_src_label {
                    let taken = if taken_then { then_ } else { else_ };
                    // 结果类型还是原三元的 `ty`：C 的 `?:` 已做过通常算术转换，直接搬
                    // 分支会把那次转换弄丢（`c ? 5 : 7.5` 这类的 `ty` 是 double，
                    // 取 `5` 那一支时必须按 `ty` 转，不能留成 int 的 5）。
                    let taken_ty = taken.ty();
                    let e = if taken_ty == ty {
                        taken
                    } else {
                        Box::new(Expr::Cast {
                            ty: ty.clone(),
                            e: taken,
                            span: span.clone(),
                        })
                    };
                    // 【条件求值不能随分支一起丢】`?:` 的条件**总是先求值一次**
                    // （C11 6.5.15p4）：条件本身带副作用（赋值/自增/调用）时，把三元
                    // 折成选中分支等于把那次求值删掉。实测 `int y = (x = 0) ? 1 : 2;`
                    // 在 -O1/-O2 让 x 停在 1（-O0 正常）。做法与 [`and_or_result`]
                    // 同源：留成 `(cond, taken)`，值只看右侧。
                    let e = if crate::semantics::discarded_value_needs_code(&cond) {
                        Box::new(Expr::Comma {
                            l: cond,
                            r: e,
                            span: span.clone(),
                            ty: ty.clone(),
                        })
                    } else {
                        e
                    };
                    return fold_expr(*e, fenv_access);
                }
            }
            Expr::Cond {
                cond,
                then_,
                else_,
                span,
                ty,
            }
        },
        // 赋值右值与逗号两侧都要下探。
        //
        // 这两形以前整个落在 `other => other` 里，而**内联展开的产物就是它们**：
        // `__inlN$rv += (条件 ? A : B)`、`__inlN$rv += ({ … })`。以前不暴露是因为
        // `inline_expr` 每层自己会调 `fold_expr`；一旦某一次折叠被「条件里挂着未解析的
        // `__builtin_constant_p` 就延后」这条推开（见 [`expr_has_unresolved_constp`]），
        // 它就**必须**有第二次机会 —— `fold_constants` 跑在 `ipa_modref` 之后，constp
        // 此时已经是 `Int`，正好接得住。没有这一支，延后的三元会永远留在运行时：
        // integration 用例 `builtin_constant_p_ternary_condition_is_decided_at_compile_time`
        // 当场变红（`use_rt` 里 `ctba` 的 `"i"(1 << (__inl6$_nr & 7))` 被编出来 ⇒ E0311）。
        // 两侧都不搬、只折子节点，所以不会把赋值表达式折成一个值（`const_eval` 对
        // `Assign` 的宽松口径仍然只能用在「值语境」的调用方，如 `const_eval_through_comma`）。
        Expr::Assign { op, l, r, span, ty } => {
            let r = Box::new(fold_expr(*r, fenv_access));
            // 【`x op= 0` 的恒等式】复合赋值不走 [`fold_expr`] 的 `Binop` 臂（AST 里它是
            // `Assign` 带 `op`），所以上面那套「一侧是 0」的化简接不住它。内核现场：
            //     ia32_frame &= (IS_ENABLED(CONFIG_X86_32) || IS_ENABLED(CONFIG_IA32_EMULATION));
            // 右边是字面量 0，整条却留在运行时 ⇒ `if (ia32_frame && use_fxsr())` 折不掉
            // ⇒ 死支里 `convert_from_fxsr`/`convert_to_fxsr` 变成链接期 undefined
            // reference（`arch/x86/kernel/fpu/signal.o`）。
            // `&=`/`*=` ⇒ 退化成 `x = 0`（交给 fwd 的常量存储表）；`|=`/`^=`/移位的
            // 0 是恒等 ⇒ 整个赋值退化成一次读。左值带 volatile 时不动（写是可观察效果）。
            if !crate::ast::type_has_volatile(&l.ty()) && l.ty().is_int() {
                if let Expr::Int { v: 0, .. } = r.as_ref() {
                    match op {
                        // 普通 `=` 在 AST 里也是 `Assign`，`op` 用 `Add` 当哨兵
                        // （判据与 `store_const_stmt` 同源），所以不会撞进下面两臂。
                        crate::ast::BinOp::And | crate::ast::BinOp::Mul => {
                            return Expr::Assign {
                                op: crate::ast::BinOp::Add,
                                l,
                                r: Box::new(Expr::Int {
                                    v: 0,
                                    span: span.clone(),
                                    ty: ty.clone(),
                                }),
                                span,
                                ty,
                            };
                        },
                        crate::ast::BinOp::Or
                        | crate::ast::BinOp::Xor
                        | crate::ast::BinOp::Shl
                        | crate::ast::BinOp::Shr
                            if l.ty() == ty =>
                        {
                            return *l;
                        },
                        _ => {},
                    }
                }
            }
            // 【自赋值削掉】上面两条恒等式把 `x |= 0` 这类复合赋值退化成 `x = x`。
            // 留着它没有语义问题，但 `propagate_const_stores_forward` 会把它当成
            // 「给 x 存了一个非恒量」而把 x 从常量表里清掉 —— 于是紧随其后的
            // `if (!x)` 又折不动了。只在两侧是同一个裸名字、且无 volatile 时削掉。
            if !crate::ast::type_has_volatile(&l.ty()) {
                if let (Expr::Ident { name: ln, .. }, Expr::Ident { name: rn, .. }) =
                    (l.as_ref(), r.as_ref())
                {
                    if ln.name == rn.name && l.ty() == r.ty() {
                        return *l;
                    }
                }
            }
            Expr::Assign { op, l, r, span, ty }
        },
        // 【纯左操作数削掉】`(l, r)` 里 `l` 的值本来就被丢弃，所以它只要**没有可观察效果**
        // 就可以整条省成 `r` —— 判据与 [`and_or_result`] 造逗号时用的是同一个
        // [`discarded_value_needs_code`]（一侧造、一侧削，方向必须互补，不能各定一套）。
        //
        // 为什么必须由折叠层来做而不是 `const_eval` 的 Comma 臂：那一臂的 `eval(l)?` 服务的是
        // 「C 常量表达式」语境（数组维度、初始化器），那里 `(x, 0)` 按标准确实**不是**常量，
        // 放开会改变 `__builtin_constant_p` 一类判据的答案。而运行期代码里的逗号是普通表达式。
        //
        // 现场（`mm/swap.o` 的 `free_zone_device_folio`、`mm/gup.o` 的
        // `migrate_device_coherent_folio`）：`CONFIG_ZONE_DEVICE=n` 时
        // `memdesc_is_zone_device(mdf) { return 0; }` 被常量桩代回，桩的实参求值留在逗号左侧，
        // 于是条件长成
        //     __builtin_expect(!!({ folio->flags 那次纯读 }, (Bool)0), 0)
        // `__builtin_expect` 这一层已经会透传，但透传进去的 `!!(Comma)` 因为 `eval(l)` 失败而
        // 整条判不成常量 ⇒ 死分支里的调用照发 ⇒ 那函数只在 `#ifdef CONFIG_ZONE_DEVICE` 里有
        // 定义 ⇒ 链接期 undefined reference。
        Expr::Comma { l, r, span, ty } => {
            let l = Box::new(fold_expr(*l, fenv_access));
            let r = Box::new(fold_expr(*r, fenv_access));
            if crate::semantics::discarded_value_needs_code(&l) {
                Expr::Comma { l, r, span, ty }
            } else {
                *r
            }
        },
        // 【offsetof 的下标】`offsetof(struct blob, arr[i][ilog2(m)])` 在 kernel 里是
        // 「运行时偏移计算」（`indices` 就是为此保留的），但折叠器以前不进这些下标 ⇒
        // 下标里的表达式带着未折的三元被原样发射。现场（实测
        // `drivers/gpu/drm/i915/gt/uc/intel_guc_ads.o` 的
        // `intel_guc_engine_usage_record_map`）：
        //     offsetof(struct __guc_ads_blob,
        //              engine_usage.engines[guc_class][ilog2(engine->logical_mask)])
        // 而 `ilog2()` 是（`include/linux/log2.h:156`）
        //     __builtin_constant_p(n) ? … : (sizeof(n) <= 4) ? __ilog2_u32(n) : __ilog2_u64(n)
        // 不折的结果是两条臂都发出去，产物里同时出现 `__ilog2_u32` 与 `__ilog2_u64`
        // 两个引用——它们在头里是 `static __always_inline`，gcc 全部内联掉，
        // 一个外部引用都不留。
        Expr::Offsetof { ty, data, span } => {
            let crate::ast::OffsetofPayload {
                member,
                indices,
                result_ty,
                ..
            } = &*data;
            let folded: Vec<Box<Expr>> = indices
                .iter()
                .map(|ix| Box::new(fold_expr((**ix).clone(), fenv_access)))
                .collect();
            Expr::Offsetof {
                ty,
                data: Box::new(crate::ast::OffsetofPayload {
                    member: member.clone(),
                    indices: folded,
                    result_ty: result_ty.clone(),
                }),
                span,
            }
        },
        // **语句表达式整块就地折**。`fold_expr` 以前没有这一臂，落进 `other => other`，
        // 而 `fold_stmt` 又靠 `fold_expr` 才能进入表达式位置上的块 —— 于是所有
        // **内联展开出来的 `({ … })` 体里一个常量都没折过**：
        // 实测 `kernel/sched/build_utility.c` 的 `__wait_on_bit`：
        // `__inlN$rv += (__builtin_constant_p(len) ? ({ "i"(1 << (len & 7)) 那条 asm }) : ({ 运行时 asm }))`
        // 套在 `({ ... if (...) { ... } })` 里；`ipa_modref` 已把 constp 折成 `Int(0)`，
        // 但 `fold_constants` 走不进这个 StmtExpr ⇒ 三元一直不选边 ⇒ 死支里那条
        // `"i"` 操作数被当成活代码编，报
        // `E0311: … (expression: (1 << (__inl8226$_nr & 7)), in function __wait_on_bit)`。
        // 逐项折不动形状（语句表达式的值仍是最后一个表达式），所以原地折是等价的。
        Expr::StmtExpr {
            block: mut b,
            span,
            ty,
        } => {
            fold_block(&mut b.items, fenv_access);
            Expr::StmtExpr { block: b, span, ty }
        },
        // 初始化器里的常量表达式同样从来没折过（`{ .a = 1 + 2 }` 在内核 asm 模板
        // 偏移量里到处都是）。同上面：只搬子节点，不改形状。
        Expr::CompoundLit {
            ty: cty,
            mut inits,
            span,
        } => {
            fold_init_items(&mut inits, fenv_access);
            Expr::CompoundLit {
                ty: cty,
                inits,
                span,
            }
        },
        Expr::InitList {
            mut inits,
            span,
            ty,
        } => {
            fold_init_items(&mut inits, fenv_access);
            Expr::InitList { inits, span, ty }
        },
        // sizeof / _Alignof 是整数常量表达式，AST 层以前没有这一臂 ⇒ 含 sizeof 的
        // 常量式（`(52 / sizeof(unsigned long)) * 8`）折不下来，只有后端着色时才算成
        // 常量。内核 FORTIFY 的 `memcmp(p, q, EBITMAP_SIZE / 8)` 正是这个形状：
        // `__builtin_constant_p(size)` 经 const_eval 已判成 1，而同一表达式里的
        // `(p_size) < (size)` 折不成常量，死支里的 `__compiletime_error` 桩
        // （`__read_overflow` / `__read_overflow2`）被发射 ⇒ 链接期
        // undefined reference（security/selinux/ss/ebitmap.o）。sizeof 的操作数本来
        // 就不求值（C11 6.5.3.4p2），含 VLA 的情形 const_eval 会拒绝、保留原节点。
        Expr::SizeofTy { ty, span } => {
            if ty.has_vla() {
                Expr::SizeofTy { ty, span }
            } else {
                Expr::Int {
                    v: ty.size() as i128,
                    span,
                    ty: Type::ULong,
                }
            }
        },
        Expr::SizeofExpr { e, span } => {
            if e.ty().has_vla() {
                Expr::SizeofExpr { e, span }
            } else {
                // sizeof(expr) 的细节（数组退化、字符串字面量含 NUL、位域）交给
                // const_eval 统一出答案。
                let node = Expr::SizeofExpr {
                    e,
                    span: span.clone(),
                };
                match const_eval::eval_full(&node, fenv_access) {
                    Ok(crate::const_eval::ConstValue::Int(v)) => Expr::Int {
                        v,
                        span,
                        ty: Type::ULong,
                    },
                    _ => node,
                }
            }
        },
        Expr::AlignofTy { ty, span } => Expr::Int {
            v: ty.align() as i128,
            span,
            ty: Type::ULong,
        },
        Expr::AlignofExpr { e, span } => Expr::Int {
            v: e.ty().align() as i128,
            span,
            ty: Type::ULong,
        },
        other => other,
    };
    // 【语句表达式的整体回填】下面那条通用折叠只在 `e` **已经是字面量**时才生效，于是
    // 「原本不是字面量、但可求值」的节点永远折不掉。内核 `__always_inline` 助手被搬进
    // 调用方后正长成一个语句表达式：`field_mask(0xffff)` 求得出 0xffff，却因为节点形状
    // 不是 Int 而原样留在树里 ⇒ 外层 `if (__builtin_constant_p(v) && (v & ~field_mask(f)))`
    // 判不成常量 ⇒ 死支里那个「只有声明没有定义」的 trap 调用发进 `.text` ⇒
    // `LD .tmp_vmlinux1` 报 undefined reference（实测 localmodconfig 全树
    // `__field_overflow` 21 / `__bad_mask` 8 / `__bad_udelay` 3 条，同配置 gcc 一条没有）。
    //
    // 只对语句表达式开这个口子：[`const_eval`] 的解释器已经把「写外层变量」判成拒绝，
    // 所以求值成功的语句表达式必然没有逃逸的副作用，换成常量是等价的。其余形状
    // （含 Assign / ++-- / 真函数调用）走原来的臂，不在这里动。
    if let Expr::StmtExpr { span, ty, .. } = &e {
        if let Ok(crate::const_eval::ConstValue::Int(i)) = const_eval::eval_full(&e, fenv_access) {
            return Expr::Int {
                v: i,
                span: span.clone(),
                ty: ty.clone(),
            };
        }
    }
    if let Ok(v) = const_eval::eval(&e) {
        if let Expr::Int { span, ty, .. } = &e {
            return Expr::Int {
                v,
                span: span.clone(),
                ty: ty.clone(),
            };
        }
    }
    e
}

fn eval_binop(op: BinOp, l: i128, r: i128) -> Option<i128> {
    Some(match op {
        BinOp::Add => l.checked_add(r)?,
        BinOp::Sub => l.checked_sub(r)?,
        BinOp::Mul => l.checked_mul(r)?,
        BinOp::Div => {
            if r == 0 {
                return None;
            } else {
                l / r
            }
        },
        BinOp::Mod => {
            if r == 0 {
                return None;
            } else {
                l % r
            }
        },
        BinOp::And => l & r,
        BinOp::Or => l | r,
        BinOp::Xor => l ^ r,
        BinOp::Shl => l << (r as u32),
        BinOp::Shr => l >> (r as u32),
        _ => return None,
    })
}

fn eval_unary(op: crate::ast::UnOp, v: i128) -> Option<i128> {
    Some(match op {
        crate::ast::UnOp::Neg => v.checked_neg()?,
        crate::ast::UnOp::Not => {
            if v == 0 {
                1
            } else {
                0
            }
        },
        crate::ast::UnOp::BitNot => !v,
        _ => return None,
    })
}

fn eval_float_binop(op: BinOp, l: f64, r: f64) -> Option<f64> {
    Some(match op {
        BinOp::Add => l + r,
        BinOp::Sub => l - r,
        BinOp::Mul => l * r,
        BinOp::Div => {
            if r == 0.0 {
                return None;
            } else {
                l / r
            }
        },
        BinOp::Mod => {
            if r == 0.0 {
                return None;
            } else {
                // C fmod semantics: l - trunc(l/r) * r
                // Rust f64 % f64 matches C fmod()
                l % r
            }
        },
        _ => return None,
    })
}

/// 返回值 = 是否删掉了东西（沿用 `pass_probe::probe_fn` 的 bool 口径，
/// 供「上游改了才跑」这类驱动用）。
fn prune_dead_stores(module: &mut Module) -> bool {
    let prog = module.source_mut();
    // 文件作用域的可观察对象（volatile / _Atomic / 段限定）先把名字收齐。
    // 为什么只能按**名字**收：限定符记在 `VarDecl::quals`/`addr_space` 上，而
    // `Expr::Ident` 只带名字与裸类型 —— 拿着表达式永远看不出「这条读是不是 volatile」。
    // 发射器侧试过同一个判据（`emit/expr/cast.rs` 的 void 臂），结果把
    // `(void)(vglob)` 这一读误删了（实测：对 volatile 全局的引用从 1 条变成 0 条）。
    let global_observable: std::collections::HashSet<String> = prog
        .decls
        .iter()
        .filter_map(|d| match d {
            Decl::Var(v) if crate::ast::var_decl_access_is_observable(v) => {
                Some(v.name.name.to_string())
            },
            _ => None,
        })
        .collect();
    let mut changed = false;
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                // 本函数的可观察局部：整棵树扫一遍再传下去。名字级并集是**保守方向**：
                // 内层同名遮蔽只会让该删的多留一条，不会让不该删的被删。
                let mut observable = global_observable.clone();
                collect_observable_names_items(&body.items, &mut observable);
                changed |= prune_block(&mut body.items, &observable);
            }
        }
    }
    changed
}

/// 死局部声明的删除：名字在整个函数体里**一次都没被表达式提到**、且初始化式求值没有
/// 副作用的局部声明，整条删掉（连同它在帧里的那一格）。
///
/// 为什么必须删：帧槽在规划期按**声明**分配
/// （`func_setup::pre_register_vars`），而 [`prune_dead_stores`] 已经把死写削掉了 —— 于是
/// 槽留着、读写一条也没有。实测 `__schedule` 的变量区 77 槽里只有 19 个偏移被真正触及；
/// 同一函数 gcc 的帧是 96 B，dcc 是 832 B。
///
/// 判据为什么是「整函数体一个引用都没有」而不是「本作用域内没有引用」：名字解析要看
/// 作用域链，而按**全函数**收名字只会多留（外层同名会让内层那条也不删），不会把某个引用
/// 解析到另一个对象上。
///
/// 两条已知的漏判（方向都是「仍然占槽」，不是错值）：
///   * 语句表达式 `({ int x = …; })` 里的声明：本 pass 不穿进表达式（那里没有可用的
///     安全递归），所以那一族一条都不删；
///   * 只经 `x = …` 赋值、从不被读的写法：赋值左值会作为 `Expr::Ident` 进 `used` 集合。
fn prune_dead_locals(module: &mut Module) {
    let dbg = std::env::var_os("DCC_DEAD_DECL_DUMP").is_some();
    let prog = module.source_mut();
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            let Some(body) = &mut f.body else { continue };
            // 名字按**整函数体**收一次：这是本 pass 唯一的语义输入。
            let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
            walk_block_ref(body, &mut |e| {
                if let Expr::Ident { name, .. } = e {
                    used.insert(name.name.to_string());
                }
            });
            // 类型里的变量引用也要收：见 [`collect_vla_dim_names_items`] 的注释。
            collect_vla_dim_names_items(&body.items, &mut used);
            let before = count_local_decls(&body.items);
            prune_dead_local_items(&mut body.items, &used);
            let after = count_local_decls(&body.items);
            if dbg && before != after {
                eprintln!("DEAD_DECL {} {before} -> {after}", f.name.name);
            }
        }
    }
}

/// 把**类型里**的变量引用也收进 `out`。
///
/// VLA 的维度表达式住在 `Type::Array(_, ArraySize::Var(e))` 里，不是语句树上的
/// `Expr`
/// —— [`walk_block_ref`] 看不到它。而 `fold_constants` / `propagate_*` 会把体内对那个
/// 名字的读全部代回常量，于是「整函数体一次引用都没有」成立、声明被 [`prune_dead_locals`]
/// 删掉，而 VLA 在运行期仍要读那个名字来算尺寸：实测
/// `int n = 4; int a[n];` 的 `n` 被删后编出 `E1134: frame slot for 'n' was never
/// planned`（夹具 `cold_outline_blocked_by_vla_in_body`）。
fn collect_vla_dim_names_items(items: &[BlockItem], out: &mut std::collections::HashSet<String>) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => collect_vla_dim_names_ty(&v.ty, out),
            // `typedef struct { char val[size]; } block;` 里的 VLA 维度住在
            // **Typedef 的 ty** 上，不在任何语句树上；`walk_block_ref` 也不看 Typedef。
            // 漏掉它时 `size` 被判成「整函数体无引用」删掉，而嵌套函数
            // `block retframe_block() { return *(block*)0; }` 仍要按它算帧尺寸 ⇒
            // `E1134: frame slot for 'size' was never planned`
            // （gcc-torture compile/20010605-1.c，-O1 起必现）。
            BlockItem::Decl(Decl::Typedef { ty, .. }) => collect_vla_dim_names_ty(ty, out),
            BlockItem::Decl(Decl::StructDef(sd)) | BlockItem::Decl(Decl::UnionDef(sd)) => {
                for f in &sd.fields {
                    collect_vla_dim_names_ty(&f.ty, out);
                }
            },
            BlockItem::Stmt(s) => collect_vla_dim_names_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_vla_dim_names_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => collect_vla_dim_names_items(&b.items, out),
        Stmt::If { then_, else_, .. } => {
            collect_vla_dim_names_stmt(then_, out);
            if let Some(e) = else_ {
                collect_vla_dim_names_stmt(e, out);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => collect_vla_dim_names_stmt(body, out),
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_vla_dim_names_stmt(i, out);
            }
            collect_vla_dim_names_stmt(body, out);
        },
        Stmt::Switch { cases, prelude, .. } => {
            collect_vla_dim_names_items(prelude, out);
            for c in cases {
                collect_vla_dim_names_items(&c.body.items, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_vla_dim_names_stmt(stmt, out),
        Stmt::Invoke { call, .. } => collect_vla_dim_names_stmt(call, out),
        _ => {},
    }
}

/// 类型里所有 VLA 维度表达式提到的名字。
fn collect_vla_dim_names_ty(ty: &Type, out: &mut std::collections::HashSet<String>) {
    match ty {
        Type::Array(elem, sz) => {
            if let crate::ast::ArraySize::Var(e) = sz {
                walk_expr_ref(e, &mut |x| {
                    if let Expr::Ident { name, .. } = x {
                        out.insert(name.name.to_string());
                    }
                });
            }
            collect_vla_dim_names_ty(&elem.base, out);
        },
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            for f in fields.iter() {
                collect_vla_dim_names_ty(&f.ty, out);
            }
        },
        _ => {},
    }
}

/// 一棵语句树里还有多少个局部声明（只用于 `DCC_DEAD_DECL_DUMP` 的读数）。
fn count_local_decls(items: &[BlockItem]) -> usize {
    let mut n = 0usize;
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(_)) => n += 1,
            BlockItem::Stmt(s) => n += count_local_decls_stmt(s),
            _ => {},
        }
    }
    n
}

fn count_local_decls_stmt(s: &Stmt) -> usize {
    match s {
        Stmt::Block { b, .. } => count_local_decls(&b.items),
        Stmt::If { then_, else_, .. } => {
            count_local_decls_stmt(then_) + else_.as_ref().map_or(0, |e| count_local_decls_stmt(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => count_local_decls_stmt(body),
        Stmt::For { init, body, .. } => {
            init.as_ref().map_or(0, |i| count_local_decls_stmt(i)) + count_local_decls_stmt(body)
        },
        Stmt::Switch { cases, prelude, .. } => {
            count_local_decls(prelude)
                + cases
                    .iter()
                    .map(|c| count_local_decls(&c.body.items))
                    .sum::<usize>()
        },
        Stmt::Label { stmt, .. } => count_local_decls_stmt(stmt),
        Stmt::Invoke { call, .. } => count_local_decls_stmt(call),
        _ => 0,
    }
}

/// 初始化式求值有没有副作用。`InitItem` 的两种形状都要下去：`int a[2] = {f(), 1}` 里的
/// `f()` 是必须保留的副作用，把它当纯的就会把整条声明删掉、调用消失。
fn decl_init_is_pure(e: &Expr) -> bool {
    match e {
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            inits.iter().all(|it| match it {
                crate::ast::InitItem::Expr(x) => decl_init_is_pure(x),
                crate::ast::InitItem::Designated { value, .. } => decl_init_is_pure(value),
            })
        },
        _ => !crate::semantics::expr_has_side_effects(e),
    }
}

/// 这一条声明能不能整条删。
fn dead_local_decl(v: &VarDecl, used: &std::collections::HashSet<String>) -> bool {
    // 有静态存储期/可观察读写的声明一律不动：它们不占帧，删了还会改语义。
    if v.is_static || v.is_extern || v.quals.is_volatile() || v.cleanup_fn.is_some() {
        return false;
    }
    // 已经绑了家的（`register asm` 与 SSA 交付的寄存器家）不动：删声明会把
    // 「序言保存哪个号」与绑定表拆开。
    if v.register_name.is_some() || v.home.is_some() {
        return false;
    }
    if used.contains(v.name.name.as_str()) {
        return false;
    }
    match &v.init {
        None => true,
        Some(e) => decl_init_is_pure(e),
    }
}

fn prune_dead_local_items(items: &mut Vec<BlockItem>, used: &std::collections::HashSet<String>) {
    items.retain(|it| !matches!(it, BlockItem::Decl(Decl::Var(v)) if dead_local_decl(v, used)));
    for it in items.iter_mut() {
        // 只走语句：声明里的初始化式（可能含语句表达式块）与嵌套函数的体留给别的 pass。
        if let BlockItem::Stmt(s) = it {
            prune_dead_local_stmt(s, used);
        }
    }
}

fn prune_dead_local_stmt(s: &mut Stmt, used: &std::collections::HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => prune_dead_local_items(&mut b.items, used),
        Stmt::If { then_, else_, .. } => {
            prune_dead_local_stmt(then_, used);
            if let Some(e) = else_ {
                prune_dead_local_stmt(e, used);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => prune_dead_local_stmt(body, used),
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                prune_dead_local_stmt(i, used);
            }
            prune_dead_local_stmt(body, used);
        },
        // switch 的 `prelude`（第一个 case 之前的声明）与每个 case 体都是一个块。
        Stmt::Switch { cases, prelude, .. } => {
            prune_dead_local_items(prelude, used);
            for c in cases {
                prune_dead_local_items(&mut c.body.items, used);
            }
        },
        Stmt::Label { stmt, .. } => prune_dead_local_stmt(stmt, used),
        Stmt::Invoke { call, .. } => prune_dead_local_stmt(call, used),
        _ => {},
    }
}

/// 扫描一片语句/声明，把「每次访问都可观察」的名字并进 `out`（含嵌套块与嵌套函数体）。
fn collect_observable_names_items(
    items: &[BlockItem],
    out: &mut std::collections::HashSet<String>,
) {
    for item in items {
        match item {
            BlockItem::Decl(d) => collect_observable_names_decl(d, out),
            BlockItem::Stmt(s) => collect_observable_names_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_observable_names_decl(d: &Decl, out: &mut std::collections::HashSet<String>) {
    match d {
        Decl::Var(v) => {
            if crate::ast::var_decl_access_is_observable(v) {
                out.insert(v.name.name.to_string());
            }
        },
        // 嵌套函数的体不在调用方的语句树里，得递进去收；它的局部名与外层同名时
        // 只会多留不少留，方向安全。
        Decl::Func(f) => {
            if let Some(body) = &f.body {
                collect_observable_names_items(&body.items, out);
            }
        },
        _ => {},
    }
}

fn collect_observable_names_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => collect_observable_names_items(&b.items, out),
        Stmt::If { then_, else_, .. } => {
            collect_observable_names_stmt(then_, out);
            if let Some(e) = else_ {
                collect_observable_names_stmt(e, out);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            collect_observable_names_stmt(body, out)
        },
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_observable_names_stmt(i, out);
            }
            collect_observable_names_stmt(body, out);
        },
        Stmt::Switch { cases, prelude, .. } => {
            // switch 的两堆语句体都得扫：`prelude`（第一个 case 之前的声明/标签）与
            // 每条 case 自己的 `Block`。
            collect_observable_names_items(prelude, out);
            for c in cases {
                collect_observable_names_items(&c.body.items, out);
            }
        },
        _ => {},
    }
}

/// 一条「值被丢弃」的表达式语句（裸 `e;` 与 `(void)e;` 是同一个语境）能不能整条删掉。
///
/// 两道闸都要过：
///   1. `semantics::discarded_value_needs_code` —— 结构性黑名单（只承认「结构上确定
///      碰不到世界」的形状），它处理 call/赋值/volatile **类型**的读/会陷入的除模；
///   2. 本函数 —— 结构上过了再按**声明**问一遍：根名字里只要有一个是可观察对象
///      （volatile / _Atomic / 段限定），就不删。这一道是 1. 看不见的（表达式不带限定符）。
///
/// 本规则要拿下的现场（内核全树未定义引用之一）：
/// `include/linux/compiler-context-analysis.h:242` 的 `token_context_lock(RCU, …)` 只发
/// `extern const struct __ctx_lock_RCU *RCU;`，注释明写「not backed by a real data
/// structure (**linker error if accidentally referenced**)」—— 这类名字天生没有定义；
/// 而 `rcupdate.h:456` 把 `lockdep_assert_in_rcu_read_lock()` 定成
/// `do { (void)(RCU); } while (0)`。gcc 一个字节都不发，dcc 以前发 `mov RCU(%rip),%rax`
/// ⇒ 值虽丢但**重定位留下**，最终链接报 `undefined reference to 'RCU'`（实测
/// `io_uring/tw.o`）。与 GAS 口径一致的另一面：没有重定位就没有 UND 条目。
fn discarded_statement_is_dead(e: &Expr, observable: &std::collections::HashSet<String>) -> bool {
    if crate::semantics::discarded_value_needs_code(e) {
        return false;
    }
    let mut names = Vec::new();
    discarded_read_root_names(e, &mut names);
    names.iter().all(|n| !observable.contains(n))
}

/// 收出「纯读」表达式碰到的根名字。只走 `discarded_value_needs_code` 判为「不需发码」
/// 那几个臂；认不得的形态什么都不收（不删）——但那种情况在上面已被拦下，这里
/// 默认臂只负责「字面量类没有名字」。
fn discarded_read_root_names(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Ident { name, .. } => out.push(name.name.to_string()),
        Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Unary { e, .. }
        | Expr::Deref { e, .. } => discarded_read_root_names(e, out),
        Expr::Member { expr, .. } => discarded_read_root_names(expr, out),
        Expr::Index { arr, idx, .. } => {
            discarded_read_root_names(arr, out);
            discarded_read_root_names(idx, out);
        },
        Expr::Binop { l, r, .. } => {
            discarded_read_root_names(l, out);
            discarded_read_root_names(r, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            discarded_read_root_names(cond, out);
            discarded_read_root_names(then_, out);
            discarded_read_root_names(else_, out);
        },
        Expr::Comma { l, r, .. } => {
            discarded_read_root_names(l, out);
            discarded_read_root_names(r, out);
        },
        _ => {},
    }
}

fn prune_block(items: &mut Vec<BlockItem>, observable: &std::collections::HashSet<String>) -> bool {
    let before = items.len();
    items.retain(
        |item| !matches!(item, BlockItem::Stmt(Stmt::Expr { e, .. }) if discarded_statement_is_dead(e, observable)),
    );
    let mut changed = items.len() != before;
    for item in items.iter_mut() {
        match item {
            BlockItem::Stmt(s) => changed |= prune_stmt(s, observable),
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &mut f.body {
                    let mut inner = observable.clone();
                    collect_observable_names_items(&body.items, &mut inner);
                    changed |= prune_block(&mut body.items, &inner);
                }
            },
            _ => {},
        }
    }
    changed
}

fn prune_stmt(s: &mut Stmt, observable: &std::collections::HashSet<String>) -> bool {
    match s {
        Stmt::If { then_, else_, .. } => {
            let mut changed = prune_stmt(then_, observable);
            if let Some(e) = else_ {
                changed |= prune_stmt(e, observable);
            }
            changed
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => prune_stmt(body, observable),
        Stmt::For { init, body, .. } => {
            let mut changed = false;
            if let Some(i) = init {
                changed |= prune_stmt(i, observable);
            }
            changed |= prune_stmt(body, observable);
            changed
        },
        Stmt::Block { b, .. } => prune_block(&mut b.items, observable),
        _ => false,
    }
}

/// 折叠由不可变、未逃逸的静态指针数组非空元素初始化的局部指针条件；返回是否有表达式改变。
fn fold_nonnull_aggregate_conditions(module: &mut Module) -> bool {
    let defined = nonnull_defined_symbols(module.source());
    let mut arrays = HashSet::new();
    for decl in &module.source().decls {
        if let Decl::Var(v) = decl {
            if let Some(name) = nonnull_pointer_array_name(v, &defined) {
                arrays.insert(name);
            }
        }
    }
    if arrays.is_empty() {
        return false;
    }
    // 工作集：提到过候选名的函数。名字出现是逃逸与折叠的**共同必要条件** ——
    // 数组的地址只有写出来才会被取走，元素也只有写出来才会被读，所以没提到候选名的
    // 函数既逃不掉也折不掉。用缩水前的**超集**算一次，逃逸后候选变少只会多算不会漏算。
    let mentioning = nonnull_mentioning_decls(module.source(), &arrays);
    if mentioning.is_empty() {
        return false;
    }
    let escaped = nonnull_aggregate_escapees(module.source(), &arrays, &mentioning);
    arrays.retain(|name| !escaped.contains(name));
    if arrays.is_empty() {
        return false;
    }

    let mut changed = false;
    for (idx, decl) in module.source_mut().decls.iter_mut().enumerate() {
        let Decl::Func(f) = decl else { continue };
        let Some(body_ref) = &f.body else { continue };
        // 此前这里对**每个**函数都要走 dispatch 事实 + 声明计数 + copy 事实 + 折叠
        // 四遍整树；sqlite3.c 的 2629 个有体函数里实际提到候选名的只有 6 个，
        // 其余四遍遍历全是白跑（实测 0.2 s）。
        if !mentioning.contains(&idx) {
            continue;
        }
        let dispatch = crate::ast_dispatch::collect(body_ref);
        if dispatch.any_asm
            || dispatch.any_nested_func
            || dispatch.any_indirect_goto
            || !dispatch.goto_targets.is_empty()
            || !dispatch.labels.is_empty()
            || nonnull_function_has_runtime_dim(f)
            || crate::frame_guard::self_has_returns_twice(f)
        {
            continue;
        }
        let params: HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
            .collect();
        let mut decl_counts = HashMap::new();
        count_var_decls(&body_ref.items, &mut decl_counts);
        if params.iter().any(|name| arrays.contains(name))
            || decl_counts.keys().any(|name| arrays.contains(name))
        {
            continue;
        }
        let mut writes = HashMap::new();
        let mut addr_taken = HashSet::new();
        let mut asm_mentioned = HashSet::new();
        let mut incdec = HashSet::new();
        scan_copy_facts_items(
            &body_ref.items,
            &mut writes,
            &mut addr_taken,
            &mut asm_mentioned,
            &mut incdec,
        );
        let body = &mut f.body.as_mut().unwrap();
        let mut ctx = NonnullAggregateCtx {
            arrays: &arrays,
            params: &params,
            decl_counts: &decl_counts,
            writes: &writes,
            addr_taken: &addr_taken,
            asm_mentioned: &asm_mentioned,
            incdec: &incdec,
            locals: HashSet::new(),
        };
        ctx.fold_items(&mut body.items, &mut changed);
    }
    changed
}

/// 提到任一候选名的顶层函数（按 `prog.decls` 的下标）。
///
/// 遍历不分配、命中即停，用的是 [`walk_block_ref`] 这张穷尽分派的表（`asm goto`
/// 的操作数、`switch` 前导声明都在内）；嵌套函数体随外层体一起看。
fn nonnull_mentioning_decls(prog: &Program, candidates: &HashSet<String>) -> HashSet<usize> {
    let mut out = HashSet::new();
    for (idx, decl) in prog.decls.iter().enumerate() {
        let Decl::Func(f) = decl else { continue };
        let Some(body) = &f.body else { continue };
        if nonnull_body_mentions(body, candidates) {
            out.insert(idx);
        }
    }
    out
}

/// 函数体（含嵌套函数与语句表达式）里是否出现过任一候选名。
fn nonnull_body_mentions(body: &Block, candidates: &HashSet<String>) -> bool {
    let mut hit = false;
    walk_block_ref(body, &mut |e| {
        if hit {
            return;
        }
        if let Expr::Ident { name, .. } = e {
            hit = candidates.contains(name.name.as_str());
        }
    });
    hit
}

fn nonnull_defined_symbols(prog: &Program) -> HashSet<String> {
    let mut defined = HashSet::new();
    for decl in &prog.decls {
        match decl {
            Decl::Var(v)
                if !v.is_extern
                    && !v.is_weak
                    && !v.is_thread_local
                    && !v.addr_space.is_segment()
                    && v.alias_name.is_none()
                    && v.copy_fn.is_none()
                    && v.register_name.is_none() =>
            {
                defined.insert(v.name.name.to_string());
            },
            Decl::Func(f)
                if f.body.is_some()
                    && !f.is_extern
                    && !f.is_weak
                    && f.alias_name.is_none()
                    && f.ifunc_resolver.is_none() =>
            {
                defined.insert(f.name.name.to_string());
            },
            _ => {},
        }
    }
    defined
}

fn nonnull_pointer_array_name(v: &VarDecl, defined: &HashSet<String>) -> Option<String> {
    if !v.is_static
        || v.is_extern
        || v.is_weak
        || v.is_thread_local
        || v.alias_name.is_some()
        || v.copy_fn.is_some()
        || v.asm_label.is_some()
        || v.register_name.is_some()
        || v.section.is_some()
        || v.quals.has_non_const()
        || v.addr_space.is_segment()
        || crate::ast::type_has_volatile(&v.ty)
    {
        return None;
    }
    let Type::Array(elem, ArraySize::Const(len)) = &v.ty else {
        return None;
    };
    if *len == 0
        || !matches!(elem.base, Type::Ptr(_))
        || elem.quals.has_non_const()
        || elem.addr_space.is_segment()
    {
        return None;
    }
    let Expr::InitList { inits, .. } = v.init.as_ref()? else {
        return None;
    };
    if inits.len() != *len
        || !inits.iter().all(|init| match init {
            InitItem::Expr(e) => match const_eval::eval_full(e, false) {
                Ok(const_eval::ConstValue::Addr { name, .. }) => defined.contains(&name),
                Ok(const_eval::ConstValue::Str { .. }) => true,
                _ => false,
            },
            _ => false,
        })
    {
        return None;
    }
    Some(v.name.name.to_string())
}

/// 程序里是否有任何 asm（文件级 `Decl::GlobalAsm` 或任一函数体内的语句级/表达式级 asm）。
///
/// **短路**是重点：`fold_nonnull_aggregate_conditions` 的语义是「见到 asm 就让全部
/// 候选逃逸」，所以只要找到一处就能停，不必把整棵 AST 走完。复用的是
/// `ast_dispatch::collect` 的同一张分派表 —— 不另起一个只认部分 asm 形态的 walker。
fn nonnull_program_has_asm(prog: &Program) -> bool {
    for decl in &prog.decls {
        match decl {
            Decl::GlobalAsm { .. } => return true,
            Decl::Func(f) => {
                if let Some(body) = &f.body {
                    if crate::ast_dispatch::collect(body).any_asm {
                        return true;
                    }
                }
            },
            _ => {},
        }
    }
    false
}

fn nonnull_aggregate_escapees(
    prog: &Program,
    candidates: &HashSet<String>,
    mentioning: &HashSet<usize>,
) -> HashSet<String> {
    // 廉价总闸：文件级 asm 或**任何**函数体里的 asm（含 `asm goto` / 表达式 asm）
    // 都让全部候选逃逸 —— 这是下面两个分支原有的 `extend` 语义。头文件密集的 TU
    // （内核 `dev.i` 这类）里 asm 是常态，为了得出「全部逃逸」把每个函数体先 collect
    // 一遍、再由主循环 collect 一遍，是 1 s 级的白跑；这里短路后就停在第一个 asm。
    if nonnull_program_has_asm(prog) {
        return candidates.iter().cloned().collect();
    }
    let mut escaped = HashSet::new();
    for (idx, decl) in prog.decls.iter().enumerate() {
        // 已经全部逃逸就没有继续扫的意义（后面的插入只会在同一集合里打转）。
        if escaped.len() == candidates.len() {
            return escaped;
        }
        let aliases = match decl {
            Decl::Var(v) => [
                v.alias_name.as_deref(),
                v.copy_fn.as_deref(),
                v.asm_label.as_deref(),
            ],
            Decl::Func(f) => [f.alias_name.as_deref(), f.asm_label.as_deref(), None],
            _ => [None, None, None],
        };
        for target in aliases.into_iter().flatten() {
            if candidates.contains(target) {
                escaped.insert(target.to_string());
            }
        }
        match decl {
            Decl::Var(v) => {
                let Some(init) = &v.init else { continue };
                let mut index_bases = HashSet::new();
                walk_expr_ref(init, &mut |e| {
                    collect_nonnull_aggregate_index_base(e, candidates, &mut index_bases)
                });
                walk_expr_ref(init, &mut |e| {
                    mark_nonnull_aggregate_escapes(e, candidates, &index_bases, &mut escaped)
                });
            },
            Decl::Func(f) => {
                let Some(body) = &f.body else { continue };
                // 函数体 asm 已在开头的总闸里排除（有 asm 就直接全部逃逸返回），
                // 这里只剩 VLA 一种「整函数不可分析」的判据。
                if nonnull_function_has_runtime_dim(f) {
                    escaped.extend(candidates.iter().cloned());
                    continue;
                }
                // 没提到候选名的函数既取不走数组的地址，也读/写不到它的元素
                // ⇒ 不可能让它逃逸。此前这里对**每个**函数都要走两遍整树
                // （先收下标基址、再标逃逸），sqlite3.c 上 2629 个有体函数里
                // 真正提到候选名的只有 13 个。
                if !mentioning.contains(&idx) {
                    continue;
                }
                let mut index_bases = HashSet::new();
                walk_block_ref(body, &mut |e| {
                    collect_nonnull_aggregate_index_base(e, candidates, &mut index_bases)
                });
                walk_block_ref(body, &mut |e| {
                    mark_nonnull_aggregate_escapes(e, candidates, &index_bases, &mut escaped)
                });
            },
            Decl::GlobalAsm { .. } => {
                escaped.extend(candidates.iter().cloned());
            },
            _ => {},
        }
    }
    escaped
}

fn nonnull_function_has_runtime_dim(f: &FuncDecl) -> bool {
    if type_has_vla_dim(&f.ret_ty)
        || f.params
            .iter()
            .any(|p| p.vla_dim.is_some() || type_has_vla_dim(&p.ty))
    {
        return true;
    }
    let Some(body) = &f.body else { return false };
    if nonnull_block_decl_types_have_runtime_dim(body) {
        return true;
    }
    // 声明侧（含嵌套函数与语句表达式里的声明）已经查完。表达式里**剩下的**变长类型
    // 只能来自本身携带类型写法的结点：`sizeof(T)`/`_Alignof(T)`/复合字面量/初始化
    // 列表/`offsetof`/强制转换/`va_arg`。其余表达式的类型都由操作数与声明推导出来
    // —— `int a[n]` 读一次仍是 `int`，`&a` 的 `int (*)[n]` 里那枚 `n` 也是声明的。
    //
    // 旧写法对**每个**表达式都跑一次 `type_has_vla_dim(&e.ty())`（先把整棵类型克隆
    // 一份，再递归进去做 `const_eval`）：sqlite3.c 的 7600 个函数上实测 0.24 s，
    // 而这条判据的全部作用只是「有任何 VLA 就让本 pass 让位」的保守闸。
    let mut found = false;
    walk_block_ref(body, &mut |e| {
        if found {
            return;
        }
        found = match e {
            Expr::SizeofTy { ty, .. }
            | Expr::AlignofTy { ty, .. }
            | Expr::CompoundLit { ty, .. }
            | Expr::InitList { ty, .. }
            | Expr::Offsetof { ty, .. }
            | Expr::Cast { ty, .. }
            | Expr::VaArg { ty, .. } => type_has_vla_dim(ty),
            _ => false,
        };
        if let Expr::StmtExpr { block, .. } = e {
            found |= nonnull_block_decl_types_have_runtime_dim(block);
        }
    });
    found
}

fn nonnull_block_decl_types_have_runtime_dim(b: &Block) -> bool {
    b.items.iter().any(|item| match item {
        BlockItem::Decl(Decl::Var(v)) => type_has_vla_dim(&v.ty),
        BlockItem::Decl(Decl::Func(f)) => nonnull_function_has_runtime_dim(f),
        BlockItem::Stmt(s) => nonnull_stmt_decl_types_have_runtime_dim(s),
        _ => false,
    })
}

fn nonnull_stmt_decl_types_have_runtime_dim(s: &Stmt) -> bool {
    match s {
        Stmt::Block { b, .. } => nonnull_block_decl_types_have_runtime_dim(b),
        Stmt::If { then_, else_, .. } => {
            nonnull_stmt_decl_types_have_runtime_dim(then_)
                || else_
                    .as_ref()
                    .is_some_and(|e| nonnull_stmt_decl_types_have_runtime_dim(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            nonnull_stmt_decl_types_have_runtime_dim(body)
        },
        Stmt::For { init, body, .. } => {
            init.as_ref()
                .is_some_and(|i| nonnull_stmt_decl_types_have_runtime_dim(i))
                || nonnull_stmt_decl_types_have_runtime_dim(body)
        },
        Stmt::Switch { prelude, cases, .. } => {
            prelude.iter().any(|item| match item {
                BlockItem::Decl(Decl::Var(v)) => type_has_vla_dim(&v.ty),
                BlockItem::Decl(Decl::Func(f)) => nonnull_function_has_runtime_dim(f),
                BlockItem::Stmt(s) => nonnull_stmt_decl_types_have_runtime_dim(s),
                _ => false,
            }) || cases
                .iter()
                .any(|c| nonnull_block_decl_types_have_runtime_dim(&c.body))
        },
        Stmt::Label { stmt, .. } => nonnull_stmt_decl_types_have_runtime_dim(stmt),
        Stmt::Invoke { call, .. } => nonnull_stmt_decl_types_have_runtime_dim(call),
        _ => false,
    }
}

fn collect_nonnull_aggregate_index_base(
    expr: &Expr,
    candidates: &HashSet<String>,
    index_bases: &mut HashSet<usize>,
) {
    if let Expr::Index { arr, .. } = expr {
        if let Expr::Ident { name, .. } = arr.as_ref() {
            if candidates.contains(name.name.as_str()) {
                index_bases.insert(arr.as_ref() as *const Expr as usize);
            }
        }
    }
}

fn mark_nonnull_aggregate_escapes(
    expr: &Expr,
    candidates: &HashSet<String>,
    index_bases: &HashSet<usize>,
    escaped: &mut HashSet<String>,
) {
    match expr {
        Expr::Assign { l, .. } => {
            let mut names = HashSet::new();
            collect_expr_idents(l, &mut names);
            for name in names {
                if candidates.contains(&name) {
                    escaped.insert(name);
                }
            }
        },
        Expr::AddrOf { .. }
        | Expr::AsmExpr { .. }
        | Expr::PostInc { .. }
        | Expr::PostDec { .. }
        | Expr::PreInc { .. }
        | Expr::PreDec { .. } => {
            let mut names = HashSet::new();
            collect_expr_idents(expr, &mut names);
            for name in names {
                if candidates.contains(&name) {
                    escaped.insert(name);
                }
            }
        },
        _ => {},
    }
    if let Expr::Ident { name, .. } = expr {
        if candidates.contains(name.name.as_str())
            && !index_bases.contains(&(expr as *const Expr as usize))
        {
            escaped.insert(name.name.to_string());
        }
    }
}

struct NonnullAggregateCtx<'a> {
    arrays: &'a HashSet<String>,
    params: &'a HashSet<String>,
    decl_counts: &'a HashMap<String, usize>,
    writes: &'a HashMap<String, Vec<Expr>>,
    addr_taken: &'a HashSet<String>,
    asm_mentioned: &'a HashSet<String>,
    incdec: &'a HashSet<String>,
    locals: HashSet<String>,
}

impl NonnullAggregateCtx<'_> {
    fn fold_items(&mut self, items: &mut [BlockItem], changed: &mut bool) {
        for item in items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    let name = &v.name.name;
                    self.locals.remove(name.as_str());
                    if matches!(&v.ty, Type::Ptr(elem)
                        if !matches!(elem.base,
                            Type::Ptr(_) | Type::Array(..) | Type::Vector(..)
                            | Type::Struct(..) | Type::Union(..) | Type::Func(..)
                            | Type::Named(_)))
                        && !v.quals.is_volatile()
                        && !crate::ast::type_has_volatile(&v.ty)
                        && v.cleanup_fn.is_none()
                        && !self.params.contains(name.as_str())
                        && self.decl_counts.get(name.as_str()).copied() == Some(1)
                        && self.writes.get(name.as_str()).is_none_or(|w| w.is_empty())
                        && !self.addr_taken.contains(name.as_str())
                        && !self.asm_mentioned.contains(name.as_str())
                        && !self.incdec.contains(name.as_str())
                        && v.init.as_ref().is_some_and(|e| self.aggregate_load(e))
                    {
                        self.locals.insert(name.to_string());
                    }
                },
                BlockItem::Stmt(stmt) => self.fold_stmt(stmt, changed),
                _ => {},
            }
        }
    }

    fn fold_stmt(&mut self, stmt: &mut Stmt, changed: &mut bool) {
        match stmt {
            Stmt::If {
                cond,
                then_,
                else_,
                span,
            } => {
                self.fold_cond(cond, span.clone(), changed);
                let outer = self.locals.clone();
                self.fold_stmt(then_, changed);
                self.locals = outer.clone();
                if let Some(else_) = else_ {
                    self.fold_stmt(else_, changed);
                }
                self.locals = outer;
            },
            Stmt::While {
                cond, body, span, ..
            }
            | Stmt::Do {
                body, cond, span, ..
            } => {
                self.fold_cond(cond, span.clone(), changed);
                let outer = self.locals.clone();
                self.fold_stmt(body, changed);
                self.locals = outer;
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                span,
                ..
            } => {
                let outer = self.locals.clone();
                if let Some(init) = init {
                    self.fold_stmt(init, changed);
                }
                if let Some(cond) = cond {
                    self.fold_cond(cond, span.clone(), changed);
                }
                if let Some(step) = step {
                    self.fold_expr_conditions(step, changed);
                }
                self.fold_stmt(body, changed);
                self.locals = outer;
            },
            Stmt::Block { b, .. } => {
                let outer = self.locals.clone();
                self.fold_items(&mut b.items, changed);
                self.locals = outer;
            },
            Stmt::Label { stmt, .. } => self.fold_stmt(stmt, changed),
            Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
                self.fold_expr_conditions(e, changed)
            },
            _ => {},
        }
    }

    fn fold_expr_conditions(&mut self, expr: &mut Expr, changed: &mut bool) {
        match expr {
            Expr::Cond { cond, span, .. } => self.fold_cond(cond, span.clone(), changed),
            Expr::StmtExpr { block, .. } => {
                let outer = self.locals.clone();
                self.fold_items(&mut block.items, changed);
                self.locals = outer;
            },
            _ => {},
        }
    }

    fn fold_cond(&self, cond: &mut Expr, span: Span, changed: &mut bool) {
        if expr_side_effects(cond) {
            return;
        }
        let Some(truth) = self.truth(cond) else {
            return;
        };
        *cond = Expr::Int {
            v: i128::from(truth),
            ty: Type::Int,
            span,
        };
        *changed = true;
    }

    fn aggregate_load(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Index { arr, ty, .. } => {
                matches!(ty, Type::Ptr(_))
                    && matches!(arr.as_ref(), Expr::Ident { name, .. } if self.arrays.contains(name.name.as_str()))
            },
            Expr::Cast { ty, e, .. }
                if matches!(ty, Type::Ptr(_)) && matches!(e.ty(), Type::Ptr(_)) =>
            {
                self.aggregate_load(e)
            },
            _ => false,
        }
    }

    fn nonnull_pointer(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Ident { name, ty, .. } => {
                matches!(ty, Type::Ptr(_)) && self.locals.contains(name.name.as_str())
            },
            Expr::Cast { ty, e, .. }
                if matches!(ty, Type::Ptr(_)) && matches!(e.ty(), Type::Ptr(_)) =>
            {
                self.nonnull_pointer(e)
            },
            _ => false,
        }
    }

    fn truth(&self, expr: &Expr) -> Option<bool> {
        match expr {
            Expr::Ident { name, .. } if self.locals.contains(name.name.as_str()) => Some(true),
            Expr::Unary {
                op: UnOp::Not, e, ..
            } => self.truth(e).map(|value| !value),
            Expr::Cast { ty, e, .. }
                if matches!(ty, Type::Ptr(_)) && matches!(e.ty(), Type::Ptr(_)) =>
            {
                self.truth(e)
            },
            Expr::Binop { op, l, r, .. } if matches!(op, BinOp::EqEq | BinOp::Ne) => {
                for (value, other) in [(l.as_ref(), r.as_ref()), (r.as_ref(), l.as_ref())] {
                    if self.nonnull_pointer(value) && matches!(const_eval::eval(other), Ok(0)) {
                        return Some(*op == BinOp::Ne);
                    }
                }
                None
            },
            _ => None,
        }
    }
}

fn fold_aggregate_values_after_loops(module: &mut Module) -> bool {
    let mut aggregates = HashSet::new();
    for decl in &module.source().decls {
        if let Decl::Var(v) = decl {
            if aggregate_value_array(v).is_some() {
                aggregates.insert(v.name.name.to_string());
            }
        }
    }
    if aggregates.is_empty() {
        return false;
    }
    let mentioning = nonnull_mentioning_decls(module.source(), &aggregates);
    let escaped = nonnull_aggregate_escapees(module.source(), &aggregates, &mentioning);
    aggregates.retain(|name| !escaped.contains(name.as_str()));
    if aggregates.is_empty() {
        return false;
    }
    let unrolled = crate::loop_opt::unroll_aggregate_loops(module.source_mut(), &aggregates);
    let folded = fold_aggregate_value_conditions(module);
    unrolled || folded
}

/// 折叠由不可变静态标量聚合加载或非空形参证明的条件。
fn fold_aggregate_value_conditions(module: &mut Module) -> bool {
    let mut arrays = HashMap::new();
    for decl in &module.source().decls {
        if let Decl::Var(v) = decl {
            if let Some((name, values)) = aggregate_value_array(v) {
                arrays.insert(name, values);
            }
        }
    }
    let has_nonnull_params = module.source().decls.iter().any(
        |decl| matches!(decl, Decl::Func(f) if f.body.is_some() && !f.nonnull_params.is_empty()),
    );
    if arrays.is_empty() && !has_nonnull_params {
        return false;
    }
    let candidates: HashSet<String> = arrays.keys().cloned().collect();
    let mentioning = if candidates.is_empty() {
        HashSet::new()
    } else {
        nonnull_mentioning_decls(module.source(), &candidates)
    };
    if !candidates.is_empty() {
        let escaped = nonnull_aggregate_escapees(module.source(), &candidates, &mentioning);
        arrays.retain(|name, _| !escaped.contains(name));
    }
    if arrays.is_empty() && !has_nonnull_params {
        return false;
    }
    let fenv_access = module.source().fenv_access;

    let mut changed = false;
    for (idx, decl) in module.source_mut().decls.iter_mut().enumerate() {
        let Decl::Func(f) = decl else { continue };
        let Some(body_ref) = &f.body else { continue };
        // 折叠数组候选必须提到候选名，折叠 `nonnull` 形参必须真的带该属性。
        // 这两个必要条件都很便宜，先筛掉无关函数，避免对它做 dispatch、
        // 声明计数和 copy-facts 四次全树扫描。mentioning 用的是逃逸前的
        // 超集，所以只会多算不会漏算（与 `fold_nonnull_aggregate_conditions`
        // 同一准则）。
        if !mentioning.contains(&idx) && f.nonnull_params.is_empty() {
            continue;
        }
        let dispatch = crate::ast_dispatch::collect(body_ref);
        if dispatch.any_asm
            || dispatch.any_nested_func
            || dispatch.any_indirect_goto
            || !dispatch.goto_targets.is_empty()
            || !dispatch.labels.is_empty()
            || nonnull_function_has_runtime_dim(f)
            || crate::frame_guard::self_has_returns_twice(f)
        {
            continue;
        }
        let params: HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
            .collect();
        let mut decl_counts = HashMap::new();
        count_var_decls(&body_ref.items, &mut decl_counts);
        if params.iter().any(|name| arrays.contains_key(name))
            || decl_counts.keys().any(|name| arrays.contains_key(name))
        {
            continue;
        }
        let mut writes = HashMap::new();
        let mut addr_taken = HashSet::new();
        let mut asm_mentioned = HashSet::new();
        let mut incdec = HashSet::new();
        scan_copy_facts_items(
            &body_ref.items,
            &mut writes,
            &mut addr_taken,
            &mut asm_mentioned,
            &mut incdec,
        );
        let mut nonnull_params = HashSet::new();
        for index in &f.nonnull_params {
            let Some(param) = f.params.get(*index) else {
                continue;
            };
            let Some(name) = &param.name else {
                continue;
            };
            if !matches!(&param.ty, Type::Ptr(_))
                || decl_counts.contains_key(name.name.as_str())
                || writes
                    .get(name.name.as_str())
                    .is_some_and(|w| !w.is_empty())
                || addr_taken.contains(name.name.as_str())
                || asm_mentioned.contains(name.name.as_str())
                || incdec.contains(name.name.as_str())
            {
                continue;
            }
            nonnull_params.insert(name.name.to_string());
        }
        let body = &mut f.body.as_mut().unwrap();
        let mut ctx = AggregateValueCtx {
            arrays: &arrays,
            params: &params,
            nonnull_params: &nonnull_params,
            decl_counts: &decl_counts,
            writes: &writes,
            addr_taken: &addr_taken,
            asm_mentioned: &asm_mentioned,
            incdec: &incdec,
            fenv_access,
            locals: HashMap::new(),
        };
        ctx.fold_items(&mut body.items, &mut changed);
    }
    changed
}

#[derive(Clone)]
enum AggregateValueTree {
    Int(i128),
    Float(crate::ast::FloatConst),
    Array(Vec<AggregateValueTree>),
    Struct(Vec<(String, AggregateValueTree)>),
}

#[derive(Clone, PartialEq, Eq)]
enum AggregatePathPart {
    Index(Option<usize>),
    Field(String),
}

fn aggregate_value_array(v: &VarDecl) -> Option<(String, AggregateValueTree)> {
    if !v.is_static
        || v.is_extern
        || v.is_weak
        || v.is_thread_local
        || v.quals.has_non_const()
        || v.alias_name.is_some()
        || v.copy_fn.is_some()
        || v.asm_label.is_some()
        || v.register_name.is_some()
        || v.section.is_some()
        || v.addr_space.is_segment()
        || !matches!(&v.ty, Type::Array(..))
        || crate::ast::type_has_volatile(&v.ty)
    {
        return None;
    }
    let mut budget = 256;
    let tree = aggregate_value_tree(&v.ty, v.init.as_ref(), &mut budget)?;
    Some((v.name.name.to_string(), tree))
}

fn aggregate_value_tree(
    ty: &Type,
    init: Option<&Expr>,
    budget: &mut usize,
) -> Option<AggregateValueTree> {
    match ty {
        Type::Int => {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let value = match init {
                None => 0,
                Some(e) => match const_eval::eval_full(e, false) {
                    Ok(const_eval::ConstValue::Int(value)) => value,
                    _ => return None,
                },
            };
            Some(AggregateValueTree::Int(value))
        },
        ty if ty.is_real_float() => {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let value = match init {
                None => crate::ast::FloatConst::zero(ty),
                Some(e) => match const_eval::eval_full(e, false) {
                    Ok(const_eval::ConstValue::Int(value)) => {
                        crate::ast::FloatConst::from_int(ty, value)
                    },
                    Ok(const_eval::ConstValue::Float(value)) => value.coerce_to(ty),
                    _ => return None,
                },
            };
            Some(AggregateValueTree::Float(value))
        },
        Type::Ptr(_) => {
            // 只证明空指针；地址可能来自弱符号，不能据此折叠。
            if *budget == 0 || pointer_origin_addr_space(ty) != Some(AddrSpace::None) {
                return None;
            }
            *budget -= 1;
            let value = match init {
                None => 0,
                Some(e) => match const_eval::eval_full(e, false) {
                    Ok(const_eval::ConstValue::Int(0)) => 0,
                    _ => return None,
                },
            };
            Some(AggregateValueTree::Int(value))
        },
        Type::Array(elem, ArraySize::Const(len)) => {
            if *len > 256 || elem.quals.has_non_const() || elem.addr_space.is_segment() {
                return None;
            }
            let inits = aggregate_init_list(init)?;
            let mut values = Vec::with_capacity(*len);
            for _ in 0..*len {
                values.push(aggregate_value_tree(&elem.base, None, budget)?);
            }
            let mut tree = AggregateValueTree::Array(values);
            apply_array_inits(&mut tree, ty, inits)?;
            Some(tree)
        },
        Type::Struct(_, fields, ..) => {
            let inits = aggregate_init_list(init)?;
            let mut values = Vec::with_capacity(fields.len());
            for field in fields.iter() {
                if field.bit_width.is_some() || field.quals.has_non_const() {
                    return None;
                }
                values.push((field.name.clone(), aggregate_value_tree(&field.ty, None, budget)?));
            }
            let mut tree = AggregateValueTree::Struct(values);
            apply_struct_inits(&mut tree, ty, inits)?;
            Some(tree)
        },
        _ => None,
    }
}

fn aggregate_init_list(init: Option<&Expr>) -> Option<&[InitItem]> {
    let Some(init) = init else {
        return Some(&[]);
    };
    let Expr::InitList { inits, .. } = init else {
        return None;
    };
    Some(inits)
}

fn apply_array_inits(tree: &mut AggregateValueTree, ty: &Type, inits: &[InitItem]) -> Option<()> {
    let Type::Array(elem, _) = ty else {
        return None;
    };
    let mut cursor = 0usize;
    for item in inits {
        match item {
            InitItem::Expr(value) => {
                let AggregateValueTree::Array(values) = tree else {
                    return None;
                };
                apply_aggregate_init_value(values.get_mut(cursor)?, &elem.base, value)?;
                cursor += 1;
            },
            InitItem::Designated {
                designator, value, ..
            } => {
                apply_designated_chain(tree, ty, std::slice::from_ref(designator), value)?;
                cursor = aggregate_designator_next_slot(ty, designator)?;
            },
        }
    }
    Some(())
}

fn apply_struct_inits(tree: &mut AggregateValueTree, ty: &Type, inits: &[InitItem]) -> Option<()> {
    let Type::Struct(_, fields, ..) = ty else {
        return None;
    };
    let mut cursor = 0usize;
    for item in inits {
        match item {
            InitItem::Expr(value) => {
                let field = fields.get(cursor)?;
                let AggregateValueTree::Struct(values) = tree else {
                    return None;
                };
                apply_aggregate_init_value(&mut values[cursor].1, &field.ty, value)?;
                cursor += 1;
            },
            InitItem::Designated {
                designator, value, ..
            } => {
                apply_designated_chain(tree, ty, std::slice::from_ref(designator), value)?;
                cursor = aggregate_designator_next_slot(ty, designator)?;
            },
        }
    }
    Some(())
}

fn apply_aggregate_init_value(
    tree: &mut AggregateValueTree,
    ty: &Type,
    value: &Expr,
) -> Option<()> {
    let mut budget = usize::MAX;
    *tree = aggregate_value_tree(ty, Some(value), &mut budget)?;
    Some(())
}

fn aggregate_index(expr: &Expr) -> Option<usize> {
    match const_eval::eval_full(expr, false) {
        Ok(const_eval::ConstValue::Int(value)) => usize::try_from(value).ok(),
        _ => None,
    }
}

fn apply_designated_chain(
    tree: &mut AggregateValueTree,
    ty: &Type,
    parts: &[crate::ast::Designator],
    value: &Expr,
) -> Option<()> {
    let Some((first, rest)) = parts.split_first() else {
        return apply_aggregate_init_value(tree, ty, value);
    };
    match first {
        crate::ast::Designator::Field(name) => {
            let Type::Struct(_, fields, ..) = ty else {
                return None;
            };
            let index = fields.iter().position(|field| *field.name == *name.name)?;
            let AggregateValueTree::Struct(values) = tree else {
                return None;
            };
            apply_designated_chain(&mut values.get_mut(index)?.1, &fields[index].ty, rest, value)
        },
        crate::ast::Designator::Index(index) => {
            let Type::Array(elem, _) = ty else {
                return None;
            };
            let index = aggregate_index(index)?;
            let AggregateValueTree::Array(values) = tree else {
                return None;
            };
            apply_designated_chain(values.get_mut(index)?, &elem.base, rest, value)
        },
        crate::ast::Designator::Range(first, last) => {
            let Type::Array(elem, _) = ty else {
                return None;
            };
            let first = aggregate_index(first)?;
            let last = aggregate_index(last)?;
            if last < first {
                return None;
            }
            let AggregateValueTree::Array(values) = tree else {
                return None;
            };
            let elements = values.get_mut(first..=last)?;
            for value_tree in elements {
                apply_designated_chain(value_tree, &elem.base, rest, value)?;
            }
            Some(())
        },
        crate::ast::Designator::Chain(chain) => {
            let mut parts = Vec::with_capacity(chain.len() + rest.len());
            parts.extend_from_slice(chain);
            parts.extend_from_slice(rest);
            apply_designated_chain(tree, ty, &parts, value)
        },
    }
}

fn aggregate_designator_next_slot(ty: &Type, designator: &crate::ast::Designator) -> Option<usize> {
    let first = match designator {
        crate::ast::Designator::Chain(parts) => parts.first()?,
        other => other,
    };
    match (ty, first) {
        (Type::Array(_, ArraySize::Const(len)), crate::ast::Designator::Index(index)) => {
            let index = aggregate_index(index)?;
            (index < *len).then_some(index + 1)
        },
        (Type::Array(_, ArraySize::Const(len)), crate::ast::Designator::Range(first, last)) => {
            let first = aggregate_index(first)?;
            let last = aggregate_index(last)?;
            (last >= first && last < *len).then_some(last + 1)
        },
        (Type::Struct(_, fields, ..), crate::ast::Designator::Field(name)) => fields
            .iter()
            .position(|field| *field.name == *name.name)
            .map(|index| index + 1),
        _ => None,
    }
}

fn aggregate_value_path(expr: &Expr, path: &mut Vec<AggregatePathPart>) -> Option<String> {
    match expr {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Index { arr, idx, .. } => {
            let root = aggregate_value_path(arr, path)?;
            let index = match const_eval::eval_full(idx, false) {
                Ok(const_eval::ConstValue::Int(value)) => {
                    Some(usize::try_from(value).unwrap_or(usize::MAX))
                },
                Ok(_) => return None,
                Err(_) => None,
            };
            path.push(AggregatePathPart::Index(index));
            Some(root)
        },
        Expr::Member {
            expr,
            field,
            is_arrow: false,
            ..
        } => {
            let root = aggregate_value_path(expr, path)?;
            path.push(AggregatePathPart::Field(field.name.to_string()));
            Some(root)
        },
        Expr::Cast { ty, e, .. }
            if ty == &e.ty() && (matches!(ty, Type::Int) || ty.is_real_float()) =>
        {
            aggregate_value_path(e, path)
        },
        _ => None,
    }
}

fn replace_aggregate_load(
    expr: &mut Expr,
    name: &str,
    path: &[AggregatePathPart],
    value: &const_eval::ConstValue,
    ty: &Type,
    span: &Span,
) -> bool {
    if matches!(expr, Expr::Index { .. } | Expr::Member { .. }) {
        let mut found = Vec::new();
        if aggregate_value_path(expr, &mut found).as_deref() == Some(name) && found == path {
            match value {
                const_eval::ConstValue::Int(v) => {
                    *expr = Expr::Int {
                        v: *v,
                        span: span.clone(),
                        ty: ty.clone(),
                    };
                    return true;
                },
                const_eval::ConstValue::Float(c) => {
                    *expr = Expr::Float {
                        c: *c,
                        span: span.clone(),
                        ty: ty.clone(),
                    };
                    return true;
                },
                _ => return false,
            }
        }
    }
    match expr {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            replace_aggregate_load(l, name, path, value, ty, span)
                || replace_aggregate_load(r, name, path, value, ty, span)
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. } => replace_aggregate_load(e, name, path, value, ty, span),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            replace_aggregate_load(cond, name, path, value, ty, span)
                || replace_aggregate_load(then_, name, path, value, ty, span)
                || replace_aggregate_load(else_, name, path, value, ty, span)
        },
        Expr::Index { arr, idx, .. } => {
            replace_aggregate_load(arr, name, path, value, ty, span)
                || replace_aggregate_load(idx, name, path, value, ty, span)
        },
        Expr::Member { expr: e, .. } => replace_aggregate_load(e, name, path, value, ty, span),
        Expr::Call { callee, args, .. } => {
            if is_syntactic_query_callee(callee) {
                return false;
            }
            replace_aggregate_load(callee, name, path, value, ty, span)
                || args
                    .iter_mut()
                    .any(|arg| replace_aggregate_load(arg, name, path, value, ty, span))
        },
        _ => false,
    }
}

fn collect_aggregate_values(
    node: &AggregateValueTree,
    path: &[AggregatePathPart],
    out: &mut Vec<const_eval::ConstValue>,
) -> Option<()> {
    let Some(part) = path.first() else {
        match node {
            AggregateValueTree::Int(value) => out.push(const_eval::ConstValue::Int(*value)),
            AggregateValueTree::Float(value) => out.push(const_eval::ConstValue::Float(*value)),
            _ => return None,
        }
        return Some(());
    };
    match (node, part) {
        (AggregateValueTree::Array(values), AggregatePathPart::Index(None)) => {
            for value in values {
                collect_aggregate_values(value, &path[1..], out)?;
            }
            Some(())
        },
        (AggregateValueTree::Array(values), AggregatePathPart::Index(Some(index))) => {
            collect_aggregate_values(values.get(*index)?, &path[1..], out)
        },
        (AggregateValueTree::Struct(fields), AggregatePathPart::Field(name)) => {
            let (_, value) = fields.iter().find(|(field, _)| field == name)?;
            collect_aggregate_values(value, &path[1..], out)
        },
        _ => None,
    }
}

struct AggregateValueCtx<'a> {
    arrays: &'a HashMap<String, AggregateValueTree>,
    params: &'a HashSet<String>,
    nonnull_params: &'a HashSet<String>,
    decl_counts: &'a HashMap<String, usize>,
    writes: &'a HashMap<String, Vec<Expr>>,
    addr_taken: &'a HashSet<String>,
    asm_mentioned: &'a HashSet<String>,
    incdec: &'a HashSet<String>,
    fenv_access: bool,
    locals: HashMap<String, Vec<const_eval::ConstValue>>,
}

impl AggregateValueCtx<'_> {
    fn fold_items(&mut self, items: &mut [BlockItem], changed: &mut bool) {
        for item in items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    let name = &v.name.name;
                    self.locals.remove(name.as_str());
                    let values = v.init.as_ref().and_then(|e| self.aggregate_values(e));
                    if let Some(values) = values.filter(|_| {
                        (matches!(&v.ty, Type::Int) || v.ty.is_real_float())
                            && (!self.fenv_access || matches!(&v.ty, Type::Int))
                            && !v.is_static
                            && !v.is_extern
                            && !v.is_thread_local
                            && !v.quals.is_volatile()
                            && !crate::ast::type_has_volatile(&v.ty)
                            && v.cleanup_fn.is_none()
                            && v.register_name.is_none()
                            && v.asm_label.is_none()
                            && !self.params.contains(name.as_str())
                            && self.decl_counts.get(name.as_str()).copied() == Some(1)
                            && self.writes.get(name.as_str()).is_none_or(|w| w.is_empty())
                            && !self.addr_taken.contains(name.as_str())
                            && !self.asm_mentioned.contains(name.as_str())
                            && !self.incdec.contains(name.as_str())
                    }) {
                        self.locals.insert(name.to_string(), values);
                    }
                },
                BlockItem::Stmt(stmt) => self.fold_stmt(stmt, changed),
                _ => {},
            }
        }
    }

    fn fold_stmt(&mut self, stmt: &mut Stmt, changed: &mut bool) {
        match stmt {
            Stmt::If {
                cond,
                then_,
                else_,
                span,
            } => {
                self.fold_cond(cond, span.clone(), changed);
                let outer = self.locals.clone();
                self.fold_stmt(then_, changed);
                self.locals = outer.clone();
                if let Some(else_) = else_ {
                    self.fold_stmt(else_, changed);
                }
                self.locals = outer;
            },
            Stmt::While {
                cond, body, span, ..
            }
            | Stmt::Do {
                body, cond, span, ..
            } => {
                self.fold_cond(cond, span.clone(), changed);
                let outer = self.locals.clone();
                self.fold_stmt(body, changed);
                self.locals = outer;
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                span,
                ..
            } => {
                let outer = self.locals.clone();
                if let Some(init) = init {
                    self.fold_stmt(init, changed);
                }
                if let Some(cond) = cond {
                    self.fold_cond(cond, span.clone(), changed);
                }
                if let Some(step) = step {
                    self.fold_expr_conditions(step, changed);
                }
                self.fold_stmt(body, changed);
                self.locals = outer;
            },
            Stmt::Block { b, .. } => {
                let outer = self.locals.clone();
                self.fold_items(&mut b.items, changed);
                self.locals = outer;
            },
            Stmt::Label { stmt, .. } => self.fold_stmt(stmt, changed),
            Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
                self.fold_expr_conditions(e, changed)
            },
            _ => {},
        }
    }

    fn fold_expr_conditions(&mut self, expr: &mut Expr, changed: &mut bool) {
        match expr {
            Expr::Cond { cond, span, .. } => self.fold_cond(cond, span.clone(), changed),
            Expr::StmtExpr { block, .. } => {
                let outer = self.locals.clone();
                self.fold_items(&mut block.items, changed);
                self.locals = outer;
            },
            _ => self.fold_aggregate_loads(expr, changed),
        }
    }

    fn fold_aggregate_loads(&self, expr: &mut Expr, changed: &mut bool) {
        let mut loads = Vec::new();
        walk_expr_ref(expr, &mut |e| {
            if !matches!(e, Expr::Index { .. } | Expr::Member { .. }) {
                return;
            }
            let mut path = Vec::new();
            let Some(name) = aggregate_value_path(e, &mut path) else {
                return;
            };
            if path
                .iter()
                .any(|part| matches!(part, AggregatePathPart::Index(None)))
            {
                return;
            }
            let Some(values) = self.aggregate_values(e) else {
                return;
            };
            if values.len() != 1
                || (self.fenv_access && matches!(values[0], const_eval::ConstValue::Float(_)))
            {
                return;
            }
            let (ty, load_span) = match e {
                Expr::Index { ty, span, .. } | Expr::Member { ty, span, .. } => {
                    (ty.clone(), span.clone())
                },
                _ => unreachable!(),
            };
            loads.push((name, path, values[0].clone(), ty, load_span));
        });
        for (name, path, value, ty, load_span) in loads {
            if replace_aggregate_load(expr, &name, &path, &value, &ty, &load_span) {
                *changed = true;
            }
        }
    }

    fn fold_cond(&self, cond: &mut Expr, span: Span, changed: &mut bool) {
        if !crate::semantics::dropping_value_is_safe(cond) {
            return;
        }
        let mut unsupported_cast = false;
        walk_expr_ref(cond, &mut |e| {
            if let Expr::Cast { ty, e, .. } = e {
                unsupported_cast |= !matches!(ty, Type::Bool) && ty != &e.ty();
            }
        });
        if unsupported_cast {
            return;
        }
        let mut idents = HashSet::new();
        collect_expr_idents(cond, &mut idents);
        if idents.iter().any(|name| self.nonnull_params.contains(name)) {
            if let Some(truth) = nonnull_condition_truth(cond, self.nonnull_params) {
                *cond = Expr::Int {
                    v: i128::from(truth),
                    ty: Type::Int,
                    span,
                };
                *changed = true;
                return;
            }
        }
        if self.fold_direct_aggregate_cond(cond, span.clone(), changed) {
            return;
        }
        if self.locals.len() != 1 {
            return;
        }
        let (name, values) = self.locals.iter().next().unwrap();
        let mut idents = HashSet::new();
        collect_expr_idents(cond, &mut idents);
        if !idents.contains(name) {
            return;
        }
        let mut expected = None;
        for value in values {
            let mut locals = HashMap::new();
            locals.insert(name.clone(), value.clone());
            let Ok(truth) = const_eval::eval_truth_with_env(cond, &locals, false) else {
                return;
            };
            if expected.is_some_and(|old| old != truth) {
                return;
            }
            expected = Some(truth);
        }
        let Some(truth) = expected else {
            return;
        };
        *cond = Expr::Int {
            v: i128::from(truth),
            ty: Type::Int,
            span,
        };
        *changed = true;
    }

    fn fold_direct_aggregate_cond(&self, cond: &mut Expr, span: Span, changed: &mut bool) -> bool {
        let mut loads = Vec::new();
        walk_expr_ref(cond, &mut |e| {
            if !matches!(e, Expr::Index { .. } | Expr::Member { .. }) {
                return;
            }
            let mut path = Vec::new();
            let Some(name) = aggregate_value_path(e, &mut path) else {
                return;
            };
            let Some(values) = self.aggregate_values(e) else {
                return;
            };
            if self.fenv_access
                && values
                    .iter()
                    .any(|value| matches!(value, const_eval::ConstValue::Float(_)))
            {
                return;
            }
            let (ty, load_span) = match e {
                Expr::Index { ty, span, .. } | Expr::Member { ty, span, .. } => {
                    (ty.clone(), span.clone())
                },
                _ => unreachable!(),
            };
            loads.push((name, path, values, ty, load_span));
        });
        // 多条不定下标 load 可能相关；只枚举一个加载的值域。
        if loads.len() != 1 {
            return false;
        }
        let (name, path, values, ty, load_span) = loads.pop().unwrap();
        if values.len() != 1 && !matches!(ty, Type::Ptr(_)) {
            return false;
        }
        let mut expected = None;
        for value in values {
            let mut candidate = cond.clone();
            if !replace_aggregate_load(&mut candidate, &name, &path, &value, &ty, &load_span) {
                return false;
            }
            let Ok(truth) = const_eval::eval_truth_with_env(&candidate, &HashMap::new(), false)
            else {
                return false;
            };
            if expected.is_some_and(|old| old != truth) {
                return false;
            }
            expected = Some(truth);
        }
        let Some(truth) = expected else {
            return false;
        };
        *cond = Expr::Int {
            v: i128::from(truth),
            ty: Type::Int,
            span,
        };
        *changed = true;
        true
    }

    fn aggregate_values(&self, expr: &Expr) -> Option<Vec<const_eval::ConstValue>> {
        let mut path = Vec::new();
        let name = aggregate_value_path(expr, &mut path)?;
        let tree = self.arrays.get(&name)?;
        let mut values = Vec::new();
        collect_aggregate_values(tree, &path, &mut values)?;
        if values.is_empty()
            || values.iter().any(
                |value| matches!(value, const_eval::ConstValue::Float(f) if f.as_f64().is_nan()),
            )
        {
            None
        } else {
            Some(values)
        }
    }
}

fn nonnull_condition_truth(expr: &Expr, nonnull_params: &HashSet<String>) -> Option<bool> {
    match expr {
        Expr::Ident { name, .. } => nonnull_params.contains(name.name.as_str()).then_some(true),
        Expr::Int { v, .. } => Some(*v != 0),
        Expr::Unary {
            op: crate::ast::UnOp::Not,
            e,
            ..
        } => nonnull_condition_truth(e, nonnull_params).map(|truth| !truth),
        Expr::Binop { op, l, r, .. } => match op {
            BinOp::AndAnd => match nonnull_condition_truth(l, nonnull_params)? {
                false => Some(false),
                true => nonnull_condition_truth(r, nonnull_params),
            },
            BinOp::OrOr => match nonnull_condition_truth(l, nonnull_params)? {
                true => Some(true),
                false => nonnull_condition_truth(r, nonnull_params),
            },
            BinOp::EqEq | BinOp::Ne => {
                let nonnull = |e: &Expr| matches!(e, Expr::Ident { name, .. } if nonnull_params.contains(name.name.as_str()));
                let null_side = if nonnull(l) && !nonnull(r) {
                    r.as_ref()
                } else if nonnull(r) && !nonnull(l) {
                    l.as_ref()
                } else {
                    return None;
                };
                if !matches!(
                    const_eval::eval_full(null_side, false),
                    Ok(const_eval::ConstValue::Int(0))
                ) {
                    return None;
                }
                Some(*op == BinOp::Ne)
            },
            _ => None,
        },
        _ => None,
    }
}

fn fold_constant_branches(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let fenv_access = prog.fenv_access;
    let changed = std::sync::atomic::AtomicBool::new(false);
    crate::optimize::par::par_for_decls(&mut prog.decls, |decl| {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                // 先把「只写过一次、初值能折成常量」的局部代回读取点，再折分支。
                //
                // 为什么必须先代回：强制内联拼接会把形参实体化成 `__inlN$_x` 临时量，
                // 于是内核那一族尺寸检查宏在拼好的代码里长成
                //   `int __inl0$_size = (int)sizeof(*p); switch (__inl0$_size) { … }`
                // ——选择子是 `Ident` 而不是 `Int`，常量 switch 折叠根本看不到它（实测
                // `DCC_FOLD_TRACE` 打的就是 `bail=selector-not-const sel=Ident(__inl0$_size)`）。
                // gcc 靠早期内联后的常量传播消除这一步；dcc 里这一段复用与
                // `prune_spliced_items`/`fold_asm_immediate_consts` **同一个**候选判定与
                // 代回器（只写一次 + 初值可常量折叠 + 作用域内 + 被写过就标脏），
                // 不另升第二套规则。
                let mut cands: HashMap<String, Cand> = HashMap::new();
                let mut dirty = std::collections::HashSet::new();
                subst_cand_reads_items(&mut body.items, &mut cands, &mut dirty);
                // 死分支折叠要问「丢掉的臂里的标号，臂外还有没有人跳」（`asm goto` 的
                // `%l[...]` 落点也算引用）。名字缺失就是 E1103，所以这里预先收全。
                let live_refs: std::collections::HashSet<String> =
                    crate::ast_dispatch::collect(body)
                        .goto_targets
                        .into_iter()
                        .collect();
                let mut local = false;
                fold_branches_block(&mut body.items, fenv_access, &live_refs, &mut local);
                if local {
                    changed.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    });
    changed.load(std::sync::atomic::Ordering::Relaxed)
}

/// 语句（递归）内是否含**可能被外部 `goto` 跳进来**的标号。
///
/// goto 可跳入常量死分支中的标签（C 里标号是函数级作用域），折叠时若丢弃标签会导致
/// codegen 报 `unresolved label`。内联器自造的标号例外，理由见 [`is_inliner_label`]：
/// 那里必须用**同一个**谓词，不能各写一份文法 —— 实测教训：本函数原先用只认
/// `__inl<N>__end`（及其嵌套形）的 `is_inline_exit_label`，于是被 `__inl<N>__l` 前缀
/// 改名的**源标签 / `asm goto` 落点**（`__inl5__ll_yes`）不算自造标号，拦网白白触发：
/// `include/linux/jump_label.h` 的 `static_branch_unlikely()` 里 `arch_static_branch_jump()`
/// 一被内联，死臂里就带上了这个标号，`branch = ____wrong_branch_error()` 那条恒假支
/// 永远塌不掉（实测 `drivers/tty/serial/8250/8250_platform.o`、`net/ipv4/route.o` 等 10 个
/// 对象留 `undefined reference to ____wrong_branch_error`，而 gcc 一个都不留）。
fn stmt_has_label(s: &Stmt) -> bool {
    match s {
        Stmt::Label { name, stmt, .. } => !is_inliner_label(&name.name) || stmt_has_label(stmt),
        Stmt::Block { b, .. } => block_has_label(b),
        Stmt::If { then_, else_, .. } => {
            stmt_has_label(then_) || else_.as_ref().map(|e| stmt_has_label(e)).unwrap_or(false)
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            stmt_has_label(body)
        },
        Stmt::Switch { cases, prelude, .. } => {
            items_have_label(prelude) || cases.iter().any(|c| block_has_label(&c.body))
        },
        _ => false,
    }
}

/// 项列表层面（`switch` 的 `prelude` 里也能有标号：`switch (x) { out: case 1: … }`）。
fn items_have_label(items: &[BlockItem]) -> bool {
    items.iter().any(|item| match item {
        BlockItem::Stmt(s) => stmt_has_label(s),
        BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().map(block_has_label).unwrap_or(false),
        _ => false,
    })
}

fn block_has_label(b: &Block) -> bool {
    b.items.iter().any(|item| match item {
        BlockItem::Stmt(s) => stmt_has_label(s),
        BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().map(block_has_label).unwrap_or(false),
        _ => false,
    })
}

/// 「这条语句里定义了**任意**标号（含内联自造的出口标号）」—— [`stmt_has_label`] 的
/// 不豁免版。给两条「按位置整段删项」的机制用：本文件的不可达截除与 `dce_block`/`dce_stmt`。
///
/// 方向与 `stmt_has_label` 相反：那里「认不准就当没标号」只会少折一个死分支（不破坏正确性，
/// 因为删掉的臂带着自己的落点一起消失）；这里「认不准就当有标号」才安全，删错了是把一个
/// 还有 `goto` 指向的定义弄丢，当场编译失败（E1102）而不是默默生成错码。
fn stmt_has_any_label(s: &Stmt) -> bool {
    match s {
        Stmt::Label { .. } => true,
        Stmt::Block { b, .. } => block_has_any_label(b),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_any_label(cond)
                || stmt_has_any_label(then_)
                || else_
                    .as_ref()
                    .map(|e| stmt_has_any_label(e))
                    .unwrap_or(false)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_has_any_label(cond) || stmt_has_any_label(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .map(|i| stmt_has_any_label(i))
                .unwrap_or(false)
                || cond.as_deref().map(expr_has_any_label).unwrap_or(false)
                || step.as_deref().map(expr_has_any_label).unwrap_or(false)
                || stmt_has_any_label(body)
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            expr_has_any_label(expr)
                || prelude.iter().any(item_has_any_label)
                || cases.iter().any(|c| block_has_any_label(&c.body))
        },
        Stmt::Expr { e, .. } => expr_has_any_label(e),
        Stmt::Return { val, .. } => val.as_ref().map(expr_has_any_label).unwrap_or(false),
        // 跳转本身不定义标号，删掉只会少一条引用。
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Goto { .. } => false,
        // `asm goto` 的跳出目标、`&&label` 取到的落点、C++ 的 invoke/landingpad：
        // 本函数不拆它们里面的引用，一律当「这里有标号相关的事」不肯删。
        _ => true,
    }
}

fn block_has_any_label(b: &Block) -> bool {
    b.items.iter().any(item_has_any_label)
}

fn item_has_any_label(item: &BlockItem) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_has_any_label(s),
        // 块里声明的变量不定义标号；嵌套函数定义（clang 扩展）里可能有，宁可当有。
        BlockItem::Decl(Decl::Func(_)) => true,
        BlockItem::Decl(_) => false,
    }
}

/// 表达式里是否藏着「能定义标号的语句」。C 里表达式只能是值的计算，而 GCC 语句表达式
/// `({ … })` 可以携带整块语句，那里面就能写 `out: …` —— 所以本函数唯一真正的入口是
/// `Expr::StmtExpr`，其余形状必须递归下去看（调用实参里就能藏 `({...})`）。
///
/// 为什么不写成「一律 false」：那会把 `({ a: ; })` 这种定义弄丢，同样是一条悬空跳转。
/// 为什么不写成「一律 true」：那会把每一条普通函数调用都当成有标号，截除与死代码清理
/// 一起失效（实测本族要删的就是 `rv = (item == 3 || item == 9);` 这类普通赋值/表达式语句）。
fn expr_has_any_label(e: &Expr) -> bool {
    fn inits_has(items: &[crate::ast::InitItem]) -> bool {
        items.iter().any(|it| match it {
            crate::ast::InitItem::Expr(x) => expr_has_any_label(x),
            crate::ast::InitItem::Designated {
                value,
                designator: _,
            } => expr_has_any_label(value),
        })
    }
    match e {
        // 字面量、名字、类型形的 `sizeof`/`_Alignof`/`offsetof`、`&&label`：都不带块。
        // `sizeof(expr)`/`_Alignof(expr)` 的操作数按 C 不被求值，也不会有人把它当入口。
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Ident { .. }
        | Expr::LabelAddr { .. }
        | Expr::SizeofTy { .. }
        | Expr::SizeofExpr { .. }
        | Expr::AlignofTy { .. }
        | Expr::AlignofExpr { .. }
        | Expr::VaArgPack { .. } => false,
        Expr::StmtExpr { block, .. } => block_has_any_label(block),
        Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Unary { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => expr_has_any_label(e),
        Expr::Member { expr, .. } => expr_has_any_label(expr),
        Expr::VaArg { ap, .. } => expr_has_any_label(ap),
        Expr::Offsetof { data, .. } => data.indices.iter().any(|i| expr_has_any_label(i)),
        Expr::Index { arr, idx, .. } => expr_has_any_label(arr) || expr_has_any_label(idx),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_has_any_label(l) || expr_has_any_label(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_has_any_label(cond) || expr_has_any_label(then_) || expr_has_any_label(else_),
        Expr::Call { callee, args, .. } => {
            expr_has_any_label(callee) || args.iter().any(expr_has_any_label)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => inits_has(inits),
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs.iter().any(expr_has_any_label) || inputs.iter().any(expr_has_any_label)
        },
    }
}

/// `if (({ …; TAIL }))` 的真值：只认「块内某个常量局部原样当尾值」这一类。
///
/// 为什么需要它：`WARN_ON()` / `BUG_ON()` 一族都是
/// ```text
/// ({ int __ret_warn_on = !!(c);
///    if (unlikely(__ret_warn_on)) __WARN();      ← 体里坐着 `asm goto` 的 ud2
///    unlikely(__ret_warn_on); })
/// ```
/// 整块常量求值器过不去（中间那条 `if` 折不出来），而 `subst_cprop` 的契约只覆盖
/// 条件与选择子、**不代回**普通表达式位置，于是尾值里的 `__ret_warn_on` 一直是 Ident。
/// gcc 靠 SSA 常量传播把初值代进尾值再选边。dcc 缺这一步的后果是「整片后继代码
/// 不可达」判不出来：实测 `drivers/iommu/iommu.o` 的 `pci_device_group()` 里
/// `if (WARN_ON(!dev_is_pci(dev)))`（CONFIG_PCI=n ⇒ `dev_is_pci()` 是 `(false)`）
/// 没选边，后面的 `pci_for_each_dma_alias()` / `pci_acs_path_enabled()` 整片保留 ⇒
/// 两条链接期 undefined reference —— 那两个函数的定义在这份 config 下根本没编。
///
/// 安全性：调用方（[`fold_branches_block`]）把条件原样留成一条语句，这里只回答
/// 「哪一臂」。判据要求尾值就是那个常量局部本身（只剥 `!` / 转型 / `__builtin_expect`，
/// 三者都保持真值），并且块内**没有任何语句写它/取它地址/在 asm 里操作它** ——
/// 任一条不满足就答 None，退回原来的保守折法。
fn stmt_expr_branch_truth(e: &Expr) -> Option<bool> {
    let trace = std::env::var_os("DCC_SX_TRACE").is_some();
    macro_rules! bail {
        ($($t:tt)*) => {{
            if trace {
                eprintln!("SX| BAIL {}", format!($($t)*));
            }
            return None;
        }};
    }
    macro_rules! note {
        ($($t:tt)*) => {{
            if trace {
                eprintln!("SX| {}", format!($($t)*));
            }
        }};
    }
    let Expr::StmtExpr { block, .. } = e else {
        bail!("not-stmtexpr");
    };
    let Some((last, init)) = block.items.split_last() else {
        bail!("empty block");
    };
    let BlockItem::Stmt(Stmt::Expr { e: tail, .. }) = last else {
        bail!("tail not expr-stmt");
    };
    let Some((name, negate)) = stmt_expr_tail_bool(tail) else {
        bail!("tail not name");
    };
    note!("name={name} negate={negate} init_items={}", init.len());
    let mut init_val: Option<i128> = None;
    for it in init {
        match it {
            // 同名声明只能是那一条；重复声明说明有作用域把名字遮住了，不判。
            BlockItem::Decl(Decl::Var(v)) if v.name.name == name => {
                if init_val.is_some() {
                    bail!("dup decl {name}");
                }
                let Some(init_expr) = v.init.as_ref() else {
                    bail!("decl no init {name}");
                };
                let Ok(v0) = const_eval::eval(init_expr) else {
                    bail!("decl init not const {name}");
                };
                init_val = Some(v0);
            },
            BlockItem::Stmt(s) if stmt_writes_local(s, &name) => {
                bail!("written {name}");
            },
            _ => {},
        }
    }
    let Some(v0) = init_val else {
        bail!("no init seen for {name}");
    };
    note!("ok {name}={v0} negate={negate}");
    Some((v0 != 0) ^ negate)
}

/// 尾值剥壳到「一个局部名」：`x`、`!x`、`!!x`、`(int)x`、`__builtin_expect(x, c)`。
/// 返回 `(名字, 是否按真值取反)` —— 这几形都保持 C 的真值语义（`!` 逐层翻转）。
fn stmt_expr_tail_bool(e: &Expr) -> Option<(String, bool)> {
    match e {
        Expr::Ident { name, .. } => Some((name.name.to_string(), false)),
        Expr::Unary {
            op: crate::ast::UnOp::Not,
            e: x,
            ..
        } => stmt_expr_tail_bool(x).map(|(n, b)| (n, !b)),
        Expr::Cast { e: x, .. } => stmt_expr_tail_bool(x),
        Expr::Call { callee, args, .. } => {
            let Expr::Ident { name, .. } = callee.as_ref() else {
                return None;
            };
            if name.name != "__builtin_expect" {
                return None;
            }
            stmt_expr_tail_bool(args.first()?)
        },
        _ => None,
    }
}

/// 语句 `s` 会不会写、或者交出局部 `name`：赋值目标 / 自增自减 / `&name` /
/// `asm` 操作数。答 true 只是让 [`stmt_expr_branch_truth`] 放弃，不改变任何求值。
fn stmt_writes_local(s: &Stmt, name: &str) -> bool {
    let mut hit = false;
    walk_stmt_ref(s, &mut |e| match e {
        Expr::Assign { l, .. } => hit |= lvalue_root_is_name(l, name),
        Expr::PreInc { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostDec { e, .. } => hit |= lvalue_root_is_name(e, name),
        Expr::AddrOf { e, .. } => hit |= lvalue_root_is_name(e, name),
        // `asm("…" : "+m"(x))` 的操作数就是 `x` 本身（没有 `&`），上面那条拦不住。
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            hit |= outputs
                .iter()
                .chain(inputs.iter())
                .any(|x| lvalue_root_is_name(x, name));
        },
        _ => {},
    });
    hit
}

/// `e` 当左值时根是不是局部 `name`（剥成员/下标/解引用/转换）。
fn lvalue_root_is_name(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Ident { name: n, .. } => n.name == name,
        Expr::Member { expr, .. } => lvalue_root_is_name(expr, name),
        Expr::Index { arr, .. } => lvalue_root_is_name(arr, name),
        Expr::Deref { e, .. } | Expr::Cast { e, .. } => lvalue_root_is_name(e, name),
        _ => false,
    }
}

/// 丢掉一条死分支时，里面定义、且**臂外还有引用**的标号会不会丢？
///
/// 判据分两半：
///   * 源标签（不带 `__inl<N>__` 前缀）：一律拦阻。C 的标号是函数级作用域，本层
///     看不见函数别处的 `goto`，宁可少折一条死分支。
///   * 内联器改名的标号（`__inl<N>__l…`）：**只有**在分支外还有 `goto`/`asm goto`
///     引用时才拦阻。这一半是 `include/linux/uaccess.h` 的 `unsafe_get_user()` 逼出来的：
///     ```c
///     __label__ local_label;
///     arch_unsafe_get_user(x, ptr, local_label);   /* asm goto(... : : : : local_label) */
///     if (0) { local_label: goto label; }          /* 定义在死块里，引用在活代码里 */
///     ```
///     按 `is_inliner_label` 的旧口径（前缀 ⇒ 自造 ⇒ 可删）会把定义连同死块一起删掉，
///     而 `asm goto` 的落点还在 ⇒ 发射期
///     `E1103: relocation … references internal label '.Ll_<fn>___inl<N>__llocal_label'
///     which has no entry in this TU's symtab`（实测 `arch/x86/kernel/signal_64.c`）。
///     反过来，`jump_label.h` 那族「`asm goto` 与落点同坐一条被丢的臂」必须仍然能删，
///     否则 `____wrong_branch_error` 的恒假支又塌不掉 —— 所以判据是「分支**外**的引用」，
///     不是「有人跳」。
///
/// `live_refs` 是本轮折叠开始时函数级「有 goto 指向」的标号集合
/// （[`crate::ast_dispatch::DispatchFacts::goto_targets`]，含 `asm goto` 的 `%l[...]`
/// 落点）。折叠过程中它只可能变旧（删掉的引用不从集合里消失），变旧只会让我们多留
/// 一条死分支（方向保守），不会造成悬空引用。`&&label` 不在这个集合里：源标签那一半
/// 已经保守拦住了，而内联器改名的标号被 `&&label` 引用的形状在本树里不存在。
fn branch_drop_loses_live_label(s: &Stmt, live_refs: &std::collections::HashSet<String>) -> bool {
    let defs = crate::ast_dispatch::label_defs_of_stmt(s);
    if defs.is_empty() {
        return false;
    }
    let (inner_refs, _) = crate::ast_dispatch::goto_facts_of_stmt(s);
    defs.iter().any(|d| {
        if !is_inliner_label(d) {
            return true;
        }
        live_refs.contains(d) && !inner_refs.iter().any(|r| r == d)
    })
}

fn fold_branches_block(
    items: &mut Vec<BlockItem>,
    fenv_access: bool,
    live_refs: &std::collections::HashSet<String>,
    changed: &mut bool,
) {
    let mut i = 0;
    while i < items.len() {
        // 【逗号条件的左操作数提句】`if ((l, r)) S` 的值只看 `r`，但 `l` 的求值不能丢。
        //
        // 为什么必须有这一步：`fold_const_return_calls` 把常量桩代回时，**不在纯读白名单里**
        // 实参要保持求值，方式是拼成 `Comma { l: 实参, r: 常量 }`。于是内核里
        //     if (pmd_is_huge(*pmd)) {                // THP 关闭时 pmd_is_huge() 是 `return 0` 桩
        //         if (next - addr != HPAGE_PMD_SIZE)  // HPAGE_PMD_ORDER = ({ BUILD_BUG_ON(1); 0; })
        // 在代回后成了 `if ((*pmd, 0))`；而 `const_eval::eval` 要求逗号**左边也是常量**
        // ⇒ 判不出这个 0 ⇒ 死臂里那条**无条件**的 `__compiletime_assert_NNN()` 留在产物里
        // （实测 `mm/memory.o` 的 466/467/468/520/521/522 六条，`zap_pmd_range` 的 AST 里
        // 形状就是 `1UL << ({ do { … if (!(!(1))) __compiletime_assert_520(); } while (0); 0; })`）。
        //
        // 拆一层就够：`(a, (b, c))` 右递归，下一轮循环接着拆。
        if let Some(BlockItem::Stmt(Stmt::If { cond, .. })) = items.get_mut(i) {
            if matches!(cond, Expr::Comma { .. }) {
                let item = items.remove(i);
                let BlockItem::Stmt(Stmt::If {
                    cond,
                    then_,
                    else_,
                    span,
                }) = item
                else {
                    unreachable!()
                };
                let Expr::Comma { l, r, .. } = cond else {
                    unreachable!()
                };
                items.insert(
                    i,
                    BlockItem::Stmt(Stmt::Expr {
                        e: *l,
                        span: span.clone(),
                    }),
                );
                items.insert(
                    i + 1,
                    BlockItem::Stmt(Stmt::If {
                        cond: *r,
                        then_,
                        else_,
                        span,
                    }),
                );
                *changed = true;
                i += 1;
                continue;
            }
        }
        // 【区间真值】条件折不成常量，但**值域**能定案。
        //
        // 现场（`mm/vmstat.o` 2 条 + `fs/proc/task_mmu.o` 1 条 `__compiletime_assert_NNN`）：
        // `BUILD_BUG_ON(SWP_TYPE_SHIFT < SWP_PFN_BITS)` 展开成
        // `if (!(!(58 < (pgtable_l5_enabled() ? 52 : 46) - 12)))`；选择子内联后是带
        // `asm goto` 的语句表达式，常量求值器判不出真值，但两臂的值域 [34,40] 与 58
        // 无交 ⇒ 恒假。GCC 同样是按值域（VRP）消掉的。
        //
        // 与上面常量折法的一处关键差别：**条件本身的求值要留下来当语句**。
        // gcc 编的 `fs/proc/task_mmu.o` 里 `softleaf_has_pfn` 开头那条 `jmp` 就是这段
        // ALT 序列——它保留了 `asm goto`，只删了不可达分支。所以这里同样不能把条件整条
        // 丢掉，否则会削掉 `.altinstructions` 条目（条件经 [`discarded_value_needs_code`]
        // 确认无副作用时才直接丢）。
        let range_if = match items.get(i) {
            Some(BlockItem::Stmt(Stmt::If { cond, .. }))
                if !expr_has_unresolved_constp(cond) && const_eval::eval(cond).is_err() =>
            {
                const_eval::truth_by_int_range(cond)
            },
            _ => None,
        };
        // 【语句表达式尾值】`if (({ …; EXPR }))`：块内语句折不出来（中间常坐着
        // `asm goto`），但 EXPR 自己就是常量 ⇒ 选边确定。判据与安全性见
        // [`stmt_expr_branch_truth`] 的头注；条件求值仍原样保留成一条语句
        // (`discarded_value_needs_code` 对 `StmtExpr` 一律答「需要代码」)。
        let stmt_expr_if = match items.get(i) {
            Some(BlockItem::Stmt(Stmt::If { cond, .. }))
                if !expr_has_unresolved_constp(cond) && const_eval::eval(cond).is_err() =>
            {
                stmt_expr_branch_truth(cond)
            },
            _ => None,
        };
        // 条件里挂着未解析的 `__builtin_constant_p` 时不折这一条 if：`const_eval` 此刻
        // 只能答 0，折下去会把「编译期检查」判成「该报错」（现场见
        // [`expr_has_unresolved_constp`]，`prune_spliced_items` 就在这条路上）。
        let fold_if = match items.get(i) {
            Some(BlockItem::Stmt(Stmt::If { cond, .. })) if !expr_has_unresolved_constp(cond) => {
                const_eval::eval(cond).is_ok()
            },
            _ => false,
        };
        if fold_if {
            let item = items.remove(i);
            if let BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
                ..
            }) = item
            {
                let v = const_eval::eval(&cond).unwrap_or(0);
                // 被丢弃的臂里若定义了「臂外还有人跳」的标号就不能折：判据见
                // [`branch_drop_loses_live_label`]（源标签一律拦，内联前缀标号只看臂外引用）。
                let has_label = if v != 0 {
                    else_
                        .as_ref()
                        .map(|e| branch_drop_loses_live_label(e, live_refs))
                        .unwrap_or(false)
                } else {
                    branch_drop_loses_live_label(&then_, live_refs)
                };
                if has_label {
                    // 分支本身留下来了，但分支**里面**的常量 if/switch 还要继续折：
                    // 现场（`kernel/rseq.o` 的 `__put_user_bad`）里 `switch (sizeof(*p))`
                    // 正坐在 `unsafe_put_user` 自造的 `if (0) { label: … }` 死臂里，
                    // 这里直接 continue 会让那条 switch 永远进不了 `fold_branches_stmt`。
                    let mut then_ = then_;
                    let mut else_ = else_;
                    fold_branches_stmt(&mut then_, fenv_access, live_refs, changed);
                    if let Some(el) = else_.as_mut() {
                        fold_branches_stmt(el, fenv_access, live_refs, changed);
                    }
                    items.insert(
                        i,
                        BlockItem::Stmt(Stmt::If {
                            cond,
                            then_,
                            else_,
                            span,
                        }),
                    );
                    i += 1;
                    continue;
                }
                let taken = if v != 0 {
                    *then_
                } else {
                    else_.map(|e| *e).unwrap_or(Stmt::Block {
                        b: Block {
                            items: vec![],
                            span: span.clone(),
                        },
                        span: span.clone(),
                    })
                };
                // 【条件求值不能随未选中臂一起丢】与 `collapse_const_if_operand` /
                // `range_if` 两支同一条做法：`if` 的条件总是先求值一次，它本身需要
                // 发码时（赋值/自增/调用……）先留成一条语句，再接选中臂。
                // 旧版直接只插选中臂，于是 `while ((x = 0));` 这类条件里的 store
                // 被整条删除（实测 `while` / `for` 两支同此）。
                //
                // 但「编译期折叠型纯内建」例外：`dropping_value_is_safe` 放行
                // const_eval 能算出常量的直接调用（如 `__builtin_roundeven(0.5)`），
                // 它们没有可观察副作用。保留下来只会让 -O2 的 .o 残留 libm
                // 符号引用（builtin-round-roundeven.c 的 dg-do link 判据）。
                let mut out: Vec<BlockItem> = Vec::new();
                if crate::semantics::discarded_value_needs_code(&cond)
                    && !crate::semantics::dropping_value_is_safe(&cond)
                {
                    out.push(BlockItem::Stmt(Stmt::Expr {
                        e: cond,
                        span: span.clone(),
                    }));
                }
                match taken {
                    Stmt::Block { b, .. } => out.extend(b.items),
                    other => out.push(BlockItem::Stmt(other)),
                }
                fold_branches_block(&mut out, fenv_access, live_refs, changed);
                for it in out.into_iter().rev() {
                    items.insert(i, it);
                }
                *changed = true;
                continue;
            }
        } else if let Some(truth) = range_if.or(stmt_expr_if) {
            let item = items.remove(i);
            let BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
            }) = item
            else {
                unreachable!()
            };
            // 被丢弃的臂里若定义了「臂外还有人跳」的标号就不能折
            // （与上面常量折法同一条判据）。
            let dropped_has_label = if truth {
                else_
                    .as_ref()
                    .map(|e| branch_drop_loses_live_label(e, live_refs))
                    .unwrap_or(false)
            } else {
                branch_drop_loses_live_label(&then_, live_refs)
            };
            if dropped_has_label {
                // 同上：if 整体保留，但两臂内部仍要下探折叠。
                let mut then_ = then_;
                let mut else_ = else_;
                fold_branches_stmt(&mut then_, fenv_access, live_refs, changed);
                if let Some(el) = else_.as_mut() {
                    fold_branches_stmt(el, fenv_access, live_refs, changed);
                }
                items.insert(
                    i,
                    BlockItem::Stmt(Stmt::If {
                        cond,
                        then_,
                        else_,
                        span,
                    }),
                );
                i += 1;
                continue;
            }
            let kept = if truth {
                *then_
            } else {
                else_.map(|e| *e).unwrap_or(Stmt::Block {
                    b: Block {
                        items: vec![],
                        span: span.clone(),
                    },
                    span: span.clone(),
                })
            };
            let mut out: Vec<BlockItem> = Vec::new();
            // 条件在原文里本来就被求值一次，这里原样保留成一条语句，语义等价。
            // 与常量折法同一道闸门：能安全顶替的纯内建调用不再留码。
            if crate::semantics::discarded_value_needs_code(&cond)
                && !crate::semantics::dropping_value_is_safe(&cond)
            {
                out.push(BlockItem::Stmt(Stmt::Expr {
                    e: cond,
                    span: span.clone(),
                }));
            }
            match kept {
                Stmt::Block { b, .. } => out.extend(b.items),
                other => out.push(BlockItem::Stmt(other)),
            }
            fold_branches_block(&mut out, fenv_access, live_refs, changed);
            for it in out.into_iter().rev() {
                items.insert(i, it);
            }
            *changed = true;
            continue;
        } else if let BlockItem::Stmt(s) = &mut items[i] {
            fold_branches_stmt(s, fenv_access, live_refs, changed);
        } else if let BlockItem::Decl(Decl::Var(v)) = &mut items[i] {
            // 声明的初值里同样可能坐着 `({...})`（`int ret = ({ switch …; });` 就是本族宏
            // 最常见的用法之一），不补这一支还是看不到那个 switch。
            if let Some(e) = &mut v.init {
                fold_branches_in_expr(e, fenv_access, live_refs, changed);
            }
        }
        // 【不可达截除】无条件跳转之后、下一个标签之前的项不可达。
        //
        // 为什么必须有这一步：内联把 `return e;` 改写成 `rv = e; goto end;`，而
        // **`return` 的终止性没被带上** —— 源码里其后的语句就以「普通项」的身份紧跟在
        // `goto end;` 后面。`if (IS_ENABLED(X)) return false;`（X 关 ⇒ 条件恒真）折完后是
        // `rv = 0; goto end;` 后跟 `rv = (item == ...);`，于是 `rv` 有两个写入，
        // `if (rv)` 就折不成常量，死块里的 `BUILD_BUG()` 整片留下
        // （实测 `mm/vmstat.o` 的 `__compiletime_assert_483/485`）。
        //
        // 边界：
        //   * 遇到**任何**标号定义就停 —— `goto` 可能从别处跳进来（包括本条 goto 自己的目标：
        //     `goto end; end: …` 那种形状里 end: 后面是活代码）。用的必须是
        //     [`stmt_has_any_label`] 而不是 [`stmt_has_label`]：后者把内联自造的出口标号
        //     （`__inl<N>__l__inl<N>__end`）当透明，那是为「折叠这条臂会不会丢落点」服务的，
        //     那里对（落点和臂一起消失）。截除是按位置删后面一整段，它看不见函数里**别处**的
        //     `goto` —— 实测 `fs/pidfs.o`、`kernel/sched/fair.o`：把 `end:` 的定义删了而
        //     `goto end;` 还在 ⇒ codegen 报 `E1102: internal label … referenced by a jump …
        //     are never defined`，整个 TU 编译失败；
        //   * 遇到声明也停（不碰作用域）。
        let jump_target = match items.get(i) {
            Some(BlockItem::Stmt(Stmt::Goto { target, .. })) => Some(target.name),
            Some(BlockItem::Stmt(
                Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. },
            )) => Some(crate::symbol::Sym::EMPTY),
            _ => None,
        };
        if let Some(target) = jump_target {
            loop {
                match items.get(i + 1) {
                    Some(BlockItem::Stmt(Stmt::Label { name, .. })) if name.name == target => break,
                    Some(BlockItem::Stmt(s)) if !stmt_has_any_label(s) => {
                        items.remove(i + 1);
                        *changed = true;
                    },
                    _ => break,
                }
            }
        }
        i += 1;
    }
}

/// 表达式树里下探到所有 `({...})` 块体，对它们跑同一趟分支折叠。
///
/// 为什么需要它：内核那一族尺寸检查宏是 `#define __raw_cmpxchg(ptr, old, new, size, lock)
/// ({ … switch (size) … })`，展开后 switch 坐在**语句表达式**里；而调用点几乎总是把宏的
/// 值再参进更大的表达式（`if (cmpxchg(...) == old)`）或赋给变量，于是只看 `Stmt::Expr`
/// 顶层一个 `StmtExpr` 根本碰不到它（实测 `drivers/tty/tty_ldsem.o` 有 13 条对故意不存在的
/// `__xadd_wrong_size`/`__cmpxchg_wrong_size` 的真引用）。
///
/// 臂表与 `rename_idents_in_expr` 保持同一份形状：两个walkers 一旦覆盖不一致，就会出现
/// 「同一个构造一条路径看得到、另一条看不到」这种最难查的不对称（本轮已付过几次学费）。
fn fold_branches_in_expr(
    e: &mut Expr,
    fenv_access: bool,
    live_refs: &std::collections::HashSet<String>,
    changed: &mut bool,
) {
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } => {
            fold_branches_in_expr(l, fenv_access, live_refs, changed);
            fold_branches_in_expr(r, fenv_access, live_refs, changed);
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => fold_branches_in_expr(x, fenv_access, live_refs, changed),
        Expr::Call { callee, args, .. } => {
            fold_branches_in_expr(callee, fenv_access, live_refs, changed);
            for a in args {
                fold_branches_in_expr(a, fenv_access, live_refs, changed);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            fold_branches_in_expr(cond, fenv_access, live_refs, changed);
            fold_branches_in_expr(then_, fenv_access, live_refs, changed);
            fold_branches_in_expr(else_, fenv_access, live_refs, changed);
        },
        Expr::Index { arr, idx, .. } => {
            fold_branches_in_expr(arr, fenv_access, live_refs, changed);
            fold_branches_in_expr(idx, fenv_access, live_refs, changed);
        },
        Expr::Member { expr, .. } => fold_branches_in_expr(expr, fenv_access, live_refs, changed),
        Expr::Comma { l, r, .. } => {
            fold_branches_in_expr(l, fenv_access, live_refs, changed);
            fold_branches_in_expr(r, fenv_access, live_refs, changed);
        },
        Expr::VaArg { ap, .. } => fold_branches_in_expr(ap, fenv_access, live_refs, changed),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for i in indices {
                fold_branches_in_expr(i, fenv_access, live_refs, changed);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => fold_branches_in_expr(x, fenv_access, live_refs, changed),
                    InitItem::Designated {
                        value,
                        designator: _,
                    } => fold_branches_in_expr(value, fenv_access, live_refs, changed),
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            for o in outputs {
                fold_branches_in_expr(o, fenv_access, live_refs, changed);
            }
            for i in inputs {
                fold_branches_in_expr(i, fenv_access, live_refs, changed);
            }
        },
        Expr::StmtExpr { block, .. } => {
            // 块体走与函数体完全同一条路径：里面的语句再进 `fold_branches_stmt`，
            // 所以嵌套的 `({...})` 与 `switch` 都能被看到。
            fold_branches_block(&mut block.items, fenv_access, live_refs, changed);
        },
        _ => {},
    }
}

/// 「这条语句确定不会落到下一条」的判据：常量 switch 只保留命中那条臂的前提。
/// 除了 `break`，内核那一族宏里大量的臂是以 `return`/`goto` 收尾的（只看 `break`
/// 就折不掉它们：实测 `tty_ldsem.o` 13 条陷阱引用里剩下 6 条就是这种形状）。
fn stmt_stops_control(s: &Stmt) -> bool {
    match s {
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Return { .. }
        | Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. } => true,
        Stmt::Block { b, .. } => match b.items.last() {
            Some(BlockItem::Stmt(ss)) => stmt_stops_control(ss),
            _ => false,
        },
        // 两条分支都停才算停；缺 else 时假分支会落空，不算。
        Stmt::If {
            then_,
            else_: Some(el),
            ..
        } => stmt_stops_control(then_) && stmt_stops_control(el),
        _ => false,
    }
}

/// 只给 `DCC_FOLD_TRACE` 诊断用的表达式形状摘要（不参与任何判据）。
fn expr_fold_trace_shape(e: &Expr) -> String {
    match e {
        Expr::Ident { name, .. } => format!("Ident({})", name.name),
        Expr::Member { expr, .. } => format!("Member({})", expr_fold_trace_shape(expr)),
        Expr::Deref { e, .. } => format!("Deref({})", expr_fold_trace_shape(e)),
        Expr::Cast { e, .. } => format!("Cast({})", expr_fold_trace_shape(e)),
        Expr::Call { callee, args, .. } => {
            format!("Call({}, {})", expr_fold_trace_shape(callee), args.len())
        },
        Expr::Binop { op, .. } => format!("Binop({op:?})"),
        Expr::SizeofTy { .. } => "SizeofTy".to_string(),
        Expr::SizeofExpr { .. } => "SizeofExpr".to_string(),
        Expr::StmtExpr { .. } => "StmtExpr".to_string(),
        Expr::Int { v, .. } => format!("Int({v})"),
        other => format!("{other:?}").chars().take(40).collect(),
    }
}

/// 递归 + 就地塌缩一条 `if` 的分支操作数（`then_`/`else_` 这些**不是块内一项**的位置）。
fn fold_branches_operand(
    s: &mut Stmt,
    fenv_access: bool,
    live_refs: &std::collections::HashSet<String>,
    changed: &mut bool,
) {
    fold_branches_stmt(s, fenv_access, live_refs, changed);
    collapse_const_if_operand(s, fenv_access, live_refs, changed);
}

/// 【`else if (常量)` 就地塌缩】[`fold_branches_block`] 只能删「作为块内一项」的 `if`
/// （删/替需要拿 `Vec<BlockItem>` 的下标），而
/// ```c
/// if (lru_gen_enabled() && …) { … }            /* 运行时条件，折不动 */
/// else if (pvmw.pte) { … }
/// else if (IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE)) {   /* THP 关 ⇒ 恒假 */
///         if (pmdp_clear_flush_young_notify(vma, address, pvmw.pmd))
///                 referenced++;
/// } else { WARN_ON_ONCE(1); }
/// ```
/// 第三支是**外层 `if` 的 `else_` 操作数**，不是块项 ⇒ 以前永远删不掉。现场后果
/// （实测 `mm/rmap.o` 的 `folio_referenced_one`）：THP 关时这个 API 只有
/// `include/linux/pgtable.h:546` 的 `BUILD_BUG()` 占位实现，占位里的调用发进 `.text`
/// ⇒ 链接期 `undefined reference to 'pmdp_clear_flush_young'`。同一机制还罩着
/// `drivers/md/dm.o` 的 `dax_get_private`/`dm_zone_endio` 与
/// `drivers/iommu/generic_pt/**.o` 的 `__pt_no_sw_bit`（都是恒假支里的占位陷阱）。
///
/// 安全性与块级折叠同口径：条件里挂着未解析的 `__builtin_constant_p` 时不动；
/// 条件本身需要代码（[`crate::semantics::discarded_value_needs_code`]）时原样留成
/// 一条语句，不偷偷丢副作用。
fn collapse_const_if_operand(
    s: &mut Stmt,
    fenv_access: bool,
    live_refs: &std::collections::HashSet<String>,
    changed: &mut bool,
) {
    // 先算出替代树再赋值：手里拿着 `s` 内部字段的可变借用时不能改 `*s`。
    let replacement: Option<Stmt> = match s {
        Stmt::If {
            cond,
            then_,
            else_,
            span,
        } => {
            if expr_has_unresolved_constp(cond) {
                None
            } else {
                match const_eval::eval(cond) {
                    Ok(v) => {
                        let taken: Option<&Stmt> =
                            if v != 0 { Some(then_.as_ref()) } else { else_.as_deref() };
                        // 被丢掉的另一臂里如果定义了「臂外还有人跳」的标号，就不能就塌缩：
                        // 标号是函数级作用域，删了定义而留了引用就是发射期 E1103
                        // （判据见 [`branch_drop_loses_live_label`]；`unsafe_get_user()`
                        // `if (0) { local_label: … }` 正是坐在 `else`/`then` 操作数位上）。
                        let dropped: Option<&Stmt> =
                            if v != 0 { else_.as_deref() } else { Some(then_.as_ref()) };
                        if dropped
                            .map(|d| branch_drop_loses_live_label(d, live_refs))
                            .unwrap_or(false)
                        {
                            return;
                        }
                        let mut items: Vec<BlockItem> = Vec::new();
                        if crate::semantics::discarded_value_needs_code(cond)
                            && !crate::semantics::dropping_value_is_safe(cond)
                        {
                            items.push(BlockItem::Stmt(Stmt::Expr {
                                e: cond.clone(),
                                span: span.clone(),
                            }));
                        }
                        if let Some(b) = taken {
                            items.push(BlockItem::Stmt(b.clone()));
                        }
                        Some(Stmt::Block {
                            b: Block {
                                items,
                                span: span.clone(),
                            },
                            span: span.clone(),
                        })
                    },
                    Err(_) => None,
                }
            }
        },
        _ => None,
    };
    if let Some(r) = replacement {
        *s = r;
        *changed = true;
        // 塌缩后可能又露出一条常量 `if`（`else if (0) … else if (0) …` 连着写），
        // 交给同一个入口继续；每步都取更小的子树，终止性由此保证。
        fold_branches_stmt(s, fenv_access, live_refs, changed);
    }
}
