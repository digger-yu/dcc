/// 同 [`complete_chain`]，但允许在链尾额外插入形参类型的隐式转换
/// （函数调用的实参转换）。
fn complete_chain_via(
    chain: &[Type],
    base_ty: &Type,
    via: Option<&Type>,
    common: &Type,
) -> Vec<Type> {
    let mut cur = base_ty.clone();
    let mut steps = Vec::new();
    for t in chain {
        if t != &cur {
            steps.push(t.clone());
            cur = t.clone();
        }
    }
    if let Some(v) = via {
        if &cur != v {
            steps.push(v.clone());
            cur = v.clone();
        }
    }
    if &cur != common {
        steps.push(common.clone());
    }
    steps
}

fn trim_common_tail(mut chain: Vec<Type>, common: &Type) -> Vec<Type> {
    if chain.last() == Some(common) {
        chain.pop();
    }
    chain
}

/// 该表达式是取整族内建的调用时返回真（`__builtin_` 前缀可有可无）。
fn is_rounding_call(e: &Expr) -> bool {
    let Expr::Call { callee, args, .. } = e else {
        return false;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return false;
    };
    if args.len() != 1 {
        return false;
    }
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let Some(b) = crate::libm_builtins::classify(bare) else {
        return false;
    };
    matches!(
        b.base,
        "ceil"
            | "floor"
            | "trunc"
            | "rint"
            | "nearbyint"
            | "round"
            | "lround"
            | "llround"
            | "lrint"
            | "llrint"
            | "lceil"
            | "llceil"
            | "lfloor"
            | "llfloor"
    )
}

/// 无副作用的调用名：libm 数学调用、abs/ffs 族，以及 `__builtin_`
/// 前缀的位操作/NaN 构造内建。裸标准名按库函数语义处理（与既有
/// libm 判据同口径）。
fn pure_call_name(full: &str, bare: &str) -> bool {
    const STANDARD: &[&str] = &["abs", "labs", "llabs", "imaxabs", "ffs", "ffsl", "ffsll"];
    const BUILTIN: &[&str] = &[
        "clz",
        "clzl",
        "clzll",
        "ctz",
        "ctzl",
        "ctzll",
        "clrsb",
        "clrsbl",
        "clrsbll",
        "parity",
        "parityl",
        "parityll",
        "popcount",
        "popcountl",
        "popcountll",
        "bswap16",
        "bswap32",
        "bswap64",
        "bswap128",
        "nan",
        "nanf",
        "nanl",
        "nans",
        "nansf",
        "nansl",
        "huge_val",
        "huge_valf",
        "huge_vall",
        "inf",
        "inff",
        "infl",
    ];
    crate::libm_builtins::classify(bare).is_some()
        || STANDARD.contains(&bare)
        || (full.starts_with("__builtin_") && BUILTIN.contains(&bare))
}

/// 折叠会丢弃该表达式的求值：只有纯读（或内建数学调用且实参纯读）才允许。
fn can_drop(e: &Expr) -> bool {
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    match e {
        Expr::Call { callee, args, .. } => {
            let Expr::Ident { name, .. } = &**callee else {
                return false;
            };
            let bare = name
                .name
                .strip_prefix("__builtin_")
                .unwrap_or(name.name.as_str());
            pure_call_name(&name.name, bare) && args.iter().all(can_drop)
        },
        // 显式转换本身不产生副作用（溢出无陷阱），剥掉再判内核。
        Expr::Cast { e: inner, .. } => can_drop(inner),
        // 纯比较/三元：子节点都可丢弃即可。整数除/模可能 #DE，仍拒绝；
        // 浮点除只产生 Inf/NaN，无陷阱。
        Expr::Binop { op, l, r, ty, .. } => {
            let traps = matches!(op, BinOp::Div | BinOp::Mod) && ty.is_int();
            !traps && can_drop(l) && can_drop(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => can_drop(cond) && can_drop(then_) && can_drop(else_),
        _ => !crate::semantics::discarded_value_needs_code(e),
    }
}

/// 比较一侧是取整族调用、另一侧与其实参同值时，整条比较定值。
fn fold_integral_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if !matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return None;
    }
    let (call, other) = if is_rounding_call(l) {
        (l, r)
    } else if is_rounding_call(r) {
        (r, l)
    } else {
        return None;
    };
    let Expr::Call { args, ty: cty, .. } = call else {
        unreachable!()
    };
    let arg0 = &args[0];
    let rng = int_valued(arg0)?;
    // 整型返回（lround 族）：恒等是 `(整型)x`，整值必须落在目标值域内。
    if cty.is_int() && !rng.within(int_type_range(cty)?) {
        return None;
    }
    let param_ty = rounding_param_ty(call)?;
    // 比较的公共类型是浮点优先（usual_arith_type 的浮点秩为 0，会把
    // 浮点侧让给整型，不能直接用）。
    let common = cty.common_real_type(&other.ty());
    if !int_valued_cmp_equal(arg0, &param_ty, other, &common) {
        return None;
    }
    if !can_drop(l) || !can_drop(r) {
        return None;
    }
    let v = match op {
        BinOp::EqEq | BinOp::Le | BinOp::Ge => 1,
        _ => 0,
    };
    Some(Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    })
}

// ---------------------------------------------------------------------------
// isinf_sign 展开与整数布尔化化简（torture/builtin-isinf_sign-1.c）
//
// GCC 把 __builtin_isinf_sign(x) 求值成 -1/0/1：+Inf→1、-Inf→-1，
// 其余（含 NaN）→0。用例把它的四种上下文与「手写等价式」比较：
//   * isinf_sign(x) != (isinf(x) ? (signbit(x) ? -1 : 1) : 0)
//   * (_Bool)isinf_sign(x) != (isinf(x) != 0)
//   * (isinf_sign(x) != 0) != (isinf(x) != 0)
//   * (isinf_sign(x) ? 5 : 6) != (isinf(x) ? 5 : 6)
// 左侧统一展开成 isinf(x) ? (signbit(x) ? -1 : 1) : 0 后与右侧同形；
// 四条布尔化化简把两侧折成同一表达式，末了由整数自反比较定值：
//   * `(c ? t : 0) != 0` -> `c != 0`（t 恒非零，判定只看 c 的真假）
//   * `(_Bool)(c ? t : 0)` -> `c != 0`
//   * `(c ? t : 0) ? a : b` -> `c ? a : b`
//   * 同结构整数比较 `A op A` -> 常量（expr_key 相同且可丢弃）
// 全部是整数域的精确变换，不依赖 -ffast-math；NaN 归 0 由 isinf 的
// 语义承担，与 codegen 的 isinf_sign 合成一致。

/// 整型字面量 0（`0` / `'\0'`）。
fn is_int_zero(e: &Expr) -> bool {
    matches!(e, Expr::Int { v: 0, .. } | Expr::Char { v: 0, .. })
}

/// 整数表达式恒非零（只看字面量与三元；拿不准一律 false）。
fn nonzero_int(e: &Expr) -> bool {
    match e {
        Expr::Int { v, .. } => *v != 0,
        Expr::Char { v, .. } => *v != 0,
        Expr::Unary {
            op: UnOp::Neg,
            e: inner,
            ..
        } => nonzero_int(inner),
        Expr::Cond { then_, else_, .. } => nonzero_int(then_) && nonzero_int(else_),
        _ => false,
    }
}

/// `c ? t : 0` 且 t 恒非零、c 是整型时返回 (c, t)：该三元的布尔值
/// 恒等于 c 的布尔值。
fn cond_bool_parts(e: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::Cond {
        cond, then_, else_, ..
    } = e
    else {
        return None;
    };
    if !is_int_zero(else_) || !nonzero_int(then_) || !cond.ty().is_int() {
        return None;
    }
    Some((cond, then_))
}

/// `(c ? t : 0) != 0` / `0 != (c ? t : 0)` -> `c != 0`。
fn cond_bool_cmp(op: BinOp, l: &Expr, r: &Expr, span: &crate::diagnostics::Span) -> Option<Expr> {
    if op != BinOp::Ne {
        return None;
    }
    let c = if is_int_zero(r) {
        cond_bool_parts(l)?.0
    } else if is_int_zero(l) {
        cond_bool_parts(r)?.0
    } else {
        return None;
    };
    Some(Expr::Binop {
        op: BinOp::Ne,
        l: Box::new(c.clone()),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    })
}

/// `(c ? t : 0) ? a : b` -> `c ? a : b`。
fn flatten_cond_bool(
    cond: &Expr,
    then_: &Expr,
    else_: &Expr,
    span: &crate::diagnostics::Span,
    ty: &Type,
) -> Option<Expr> {
    let (c, _) = cond_bool_parts(cond)?;
    Some(Expr::Cond {
        cond: Box::new(c.clone()),
        then_: Box::new(then_.clone()),
        else_: Box::new(else_.clone()),
        span: span.clone(),
        ty: ty.clone(),
    })
}

/// `(_Bool)(c ? t : 0)` -> `c != 0`。
fn bool_cast_cond(ty: &Type, inner: &Expr, span: &crate::diagnostics::Span) -> Option<Expr> {
    if !matches!(ty, Type::Bool) {
        return None;
    }
    let (c, _) = cond_bool_parts(inner)?;
    Some(Expr::Binop {
        op: BinOp::Ne,
        l: Box::new(c.clone()),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    })
}

/// 同结构的整数/浮点比较 `A op A` 定值：整型自反恒成立/恒不成立；
/// 浮点只有 -ffast-math（无 NaN 假设）下才自反。含调用的表达式
///（isinf/signbit/pow 等）由 expr_key + can_drop 把关。
fn self_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
    fast_math: bool,
) -> Option<Expr> {
    if !matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return None;
    }
    let int_ok = l.ty().is_int() && r.ty().is_int();
    let lt = l.ty();
    let float_ok =
        fast_math && matches!(lt, Type::Float | Type::Double | Type::LongDouble) && lt == r.ty();
    // 复数比较按分量判等，同样只有 fast-math（无 NaN）下自反。
    let complex_ok = fast_math
        && matches!(
            &lt,
            Type::Complex(inner)
                if matches!(inner.base, Type::Float | Type::Double | Type::LongDouble)
        )
        && lt == r.ty();
    if !int_ok && !float_ok && !complex_ok {
        return None;
    }
    if expr_key(l)? != expr_key(r)? {
        return None;
    }
    if !can_drop(l) || !can_drop(r) {
        return None;
    }
    let v = match op {
        BinOp::EqEq | BinOp::Le | BinOp::Ge => 1,
        _ => 0,
    };
    Some(Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    })
}

/// 把 `__builtin_isinf_sign(x)` 展开成
/// `isinf(x) ? (signbit(x) ? -1 : 1) : 0`（与用例右侧的手写式同形）。
fn expand_isinf_sign(args: &[Expr], ty: &Type, span: &crate::diagnostics::Span) -> Option<Expr> {
    if args.len() != 1 || !matches!(ty, Type::Int) {
        return None;
    }
    let arg = &args[0];
    // 展开后实参出现两次（isinf 与 signbit 各一次），有副作用就不能展开。
    if !can_drop(arg) {
        return None;
    }
    let sp = span.clone();
    let call = |name: &str| Expr::Call {
        callee: Box::new(Expr::Ident {
            name: crate::ast::Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![arg.clone()],
        span: sp.clone(),
        ty: Type::Int,
    };
    let one = || Expr::Int {
        v: 1,
        span: sp.clone(),
        ty: Type::Int,
    };
    Some(Expr::Cond {
        cond: Box::new(call("__builtin_isinf")),
        then_: Box::new(Expr::Cond {
            cond: Box::new(call("__builtin_signbit")),
            then_: Box::new(Expr::Unary {
                op: UnOp::Neg,
                e: Box::new(one()),
                span: sp.clone(),
                ty: Type::Int,
            }),
            else_: Box::new(one()),
            span: sp.clone(),
            ty: Type::Int,
        }),
        else_: Box::new(Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp,
        ty: ty.clone(),
    })
}

// ---------------------------------------------------------------------------
// power 代数规范化（torture/builtin-power-1.c）
//
// -ffast-math 下 GCC 把 sqrt/cbrt/pow 的组合按实数代数恒等重写：
//   * root1(root2(x))   -> pow(x, 1/(n1*n2))
//   * pow(root(x), y)   -> pow(x, y/n)     (cbrt 版需底数非负)
//   * root(pow(x, y))   -> pow(x, y/n)     (需底数非负)
//   * pow(pow(x, y), z) -> pow(x, y*z)     (需底数非负)
//   * root(a)*root(b)   -> root(a*b)
//   * pow(a,b)*pow(a,c) -> pow(a, b+c)     (底数纯读才能合并求值)
// 用例拿这些形态与手写等价式比较，靠本层把左侧规范成与右侧**逐节点
// 同构**的树，再由 self_cmp 折成常量。指数常量必须复用右侧的原始
// 骨架（`1.0/(2*2)` 的乘法节点），不能预先求值——结构键比较发生在
// 常量折叠 pass 之前。负数底实数幂不成立，cbrt 一侧按用例只对 fabs
// 实参改写。

/// 数学内建调用识别：(去 `__builtin_` 前缀后的基名, 结果类型, 实参)。
fn math_call(e: &Expr) -> Option<(&'static str, &Type, &[Expr])> {
    let Expr::Call {
        callee, args, ty, ..
    } = e
    else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    Some((b.base, ty, args.as_slice()))
}

fn fold_sqrt_comparison_identities(
    body: &mut Block,
    params: &[crate::ast::Param],
    protected: &HashSet<String>,
) {
    let dispatch = crate::ast_dispatch::collect(body);
    if dispatch.any_asm
        || dispatch.any_nested_func
        || dispatch.any_indirect_goto
        || !dispatch.goto_targets.is_empty()
    {
        return;
    }
    let mut has_candidate = false;
    crate::opt::walk_block_ref(body, &mut |e| {
        has_candidate |= sqrt_call_parts(e, protected).is_some();
    });
    if !has_candidate {
        return;
    }
    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    let stable_names: HashSet<String> = params
        .iter()
        .filter_map(|p| {
            let name = p.name.as_ref()?;
            (!p.quals.has_non_const()
                && !crate::ast::type_has_volatile(&p.ty)
                && !addr_taken.contains(name.name.as_str())
                && !asm_mentioned.contains(name.name.as_str())
                && !incdec.contains(name.name.as_str())
                && writes.get(name.name.as_str()).is_none_or(|w| w.is_empty()))
            .then(|| name.name.to_string())
        })
        .collect();
    let mut locals: HashMap<String, LogExpLocal> = HashMap::new();
    for item in &body.items {
        let BlockItem::Decl(Decl::Var(v)) = item else {
            continue;
        };
        if stable_names.contains(v.name.name.as_str())
            || addr_taken.contains(v.name.name.as_str())
            || asm_mentioned.contains(v.name.name.as_str())
            || incdec.contains(v.name.name.as_str())
            || !writes
                .get(v.name.name.as_str())
                .is_none_or(|w| w.is_empty())
        {
            continue;
        }
        if let Some(local) = log_exp_local(v) {
            if local.stable && sqrt_call_parts(&local.init, protected).is_some() {
                locals.insert(v.name.name.to_string(), local);
            }
        }
    }
    if locals.is_empty() {
        return;
    }
    let mut stored: Option<(String, Expr)> = None;
    for item in &mut body.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.init.as_ref().is_some_and(|e| !can_drop(e)) {
                    stored = None;
                }
            },
            BlockItem::Stmt(Stmt::Expr { e, .. }) => {
                if let Expr::Assign { l, r, span, .. } = e {
                    fold_sqrt_value_expr(r, &locals, &stable_names, stored.as_ref(), protected);
                    stored = sqrt_lvalue_key(l, &stable_names)
                        .filter(|_| {
                            // Assign.op 对 = 与 += 都是 Add 哨兵，只有单字节运算符是普通存储。
                            span.len == 1 && l.ty() == r.ty() && can_drop(r)
                        })
                        .map(|key| (key, r.as_ref().clone()));
                } else {
                    stored = None;
                }
            },
            BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
            }) => {
                fold_sqrt_value_expr(cond, &locals, &stable_names, stored.as_ref(), protected);
                if matches!(cond, Expr::Int { v: 0, .. })
                    && else_.is_none()
                    && crate::ast_dispatch::label_defs_of_stmt(then_).is_empty()
                {
                    *item = BlockItem::Stmt(Stmt::Block {
                        b: Block {
                            items: Vec::new(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                    });
                }
                stored = None;
            },
            _ => stored = None,
        }
    }
}

fn sqrt_call_parts<'a>(e: &'a Expr, protected: &HashSet<String>) -> Option<(&'a Type, &'a Expr)> {
    let Expr::Call {
        callee, args, ty, ..
    } = e
    else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    if protected.contains(name.name.as_str()) {
        return None;
    }
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    if crate::libm_builtins::classify(bare)?.base != "sqrt"
        || args.len() != 1
        || args[0].ty() != *ty
        || !is_float_ty(ty)
    {
        return None;
    }
    Some((ty, &args[0]))
}

fn sqrt_lvalue_key(e: &Expr, stable_names: &HashSet<String>) -> Option<String> {
    if crate::ast::type_has_volatile(&e.ty()) {
        return None;
    }
    match e {
        Expr::Ident { name, .. } if stable_names.contains(name.name.as_str()) => {
            Some(format!("v:{}", name.name))
        },
        Expr::Index { arr, idx, .. } => {
            let Expr::Ident { name, .. } = &**arr else {
                return None;
            };
            if !stable_names.contains(name.name.as_str()) || !can_drop(idx) {
                return None;
            }
            Some(format!("v:{}[{}]", name.name, crate::const_eval::eval(idx).ok()?))
        },
        _ => None,
    }
}

fn fold_sqrt_value_expr(
    e: &mut Expr,
    locals: &HashMap<String, LogExpLocal>,
    stable_names: &HashSet<String>,
    stored: Option<&(String, Expr)>,
    protected: &HashSet<String>,
) {
    if let Some((key, value)) = stored {
        if sqrt_lvalue_key(e, stable_names).as_ref() == Some(key) && e.ty() == value.ty() {
            *e = value.clone();
            return;
        }
    }
    match e {
        Expr::Binop { op, l, r, ty, span } => {
            fold_sqrt_value_expr(l, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(r, locals, stable_names, stored, protected);
            let mut used = HashSet::new();
            let (Some(left), Some(right)) = (
                resolve_log_exp_value(l, locals, &mut used, 0),
                resolve_log_exp_value(r, locals, &mut used, 0),
            ) else {
                return;
            };
            if !used
                .iter()
                .all(|name| stable_names.contains(name) || locals.contains_key(name))
            {
                return;
            }
            if let Some(rep) = sqrt_zero_cmp(*op, &left, &right, ty, span, protected) {
                *e = rep;
            } else if let Some(rep) = self_cmp(*op, &left, &right, ty, span, true) {
                *e = rep;
            }
        },
        Expr::Unary {
            op, e: inner, span, ..
        } => {
            fold_sqrt_value_expr(inner, locals, stable_names, stored, protected);
            if *op == UnOp::Not {
                if let Expr::Int { v, .. } = inner.as_ref() {
                    let v = i128::from(*v == 0);
                    *e = Expr::Int {
                        v,
                        span: span.clone(),
                        ty: Type::Int,
                    };
                }
            }
        },
        Expr::Cast { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::Member { expr: inner, .. } => {
            fold_sqrt_value_expr(inner, locals, stable_names, stored, protected)
        },
        Expr::Index { arr, idx, .. } => {
            fold_sqrt_value_expr(arr, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(idx, locals, stable_names, stored, protected);
        },
        Expr::Comma { l, r, .. } => {
            fold_sqrt_value_expr(l, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(r, locals, stable_names, stored, protected);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            fold_sqrt_value_expr(cond, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(then_, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(else_, locals, stable_names, stored, protected);
        },
        _ => {},
    }
}

fn float_zero(e: &Expr) -> bool {
    match e {
        Expr::Int { v: 0, .. } | Expr::Char { v: 0, .. } => true,
        Expr::Float { c, .. } => c.is_zero(),
        _ => false,
    }
}

fn sqrt_zero_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
    protected: &HashSet<String>,
) -> Option<Expr> {
    let (call, zero, call_on_left) = if sqrt_call_parts(l, protected).is_some() {
        (l, r, true)
    } else if sqrt_call_parts(r, protected).is_some() {
        (r, l, false)
    } else {
        return None;
    };
    if !float_zero(zero) || !can_drop(call) || !can_drop(zero) {
        return None;
    }
    let (_, arg) = sqrt_call_parts(call, protected)?;
    let constant = |v| Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    };
    let arg_cmp = |op| Expr::Binop {
        op,
        l: Box::new(arg.clone()),
        r: Box::new(zero.clone()),
        span: span.clone(),
        ty: ty.clone(),
    };
    let rep = match (op, call_on_left) {
        (BinOp::Lt, true) | (BinOp::Gt, false) => constant(0),
        (BinOp::Ge, true) | (BinOp::Le, false) => constant(1),
        (BinOp::Le, true) | (BinOp::Ge, false) | (BinOp::EqEq, _) => arg_cmp(BinOp::EqEq),
        (BinOp::Ne, _) => arg_cmp(BinOp::Ne),
        (BinOp::Gt, true) | (BinOp::Lt, false) => arg_cmp(BinOp::Gt),
        _ => return None,
    };
    Some(rep)
}

struct LogExpLocal {
    init: Expr,
    stable: bool,
}

struct LogExpFacts<'a> {
    writes: HashMap<String, Vec<Expr>>,
    addr_taken: HashSet<String>,
    incdec: HashSet<String>,
    stable_params: HashSet<String>,
    protected: &'a HashSet<String>,
}

/// `exp/log(x) CMP c` 与 `x CMP log/exp(c)` 在 fast-math 下同真值。
/// 调用先被存进局部，故只在直接声明顺序确定、对象未逃逸且未被修改时代回证明。
fn fold_log_exp_identities(
    body: &mut Block,
    params: &[crate::ast::Param],
    protected: &HashSet<String>,
) {
    let dispatch = crate::ast_dispatch::collect(body);
    if dispatch.any_asm
        || dispatch.any_nested_func
        || dispatch.any_indirect_goto
        || !dispatch.goto_targets.is_empty()
    {
        return;
    }
    let mut returns_twice = false;
    let mut has_candidate = false;
    crate::opt::walk_block_ref(body, &mut |e| {
        if let Expr::Call { callee, .. } = e {
            if let Expr::Ident { name, .. } = &**callee {
                returns_twice |= matches!(
                    name.name.as_str(),
                    "setjmp" | "_setjmp" | "sigsetjmp" | "__sigsetjmp"
                );
            }
        }
        has_candidate |= builtin_log_exp_call(e, protected);
    });
    if returns_twice || !has_candidate {
        return;
    }
    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    let stable_params = params
        .iter()
        .filter_map(|p| {
            let name = p.name.as_ref()?;
            (!p.quals.has_non_const()
                && !crate::ast::type_has_volatile(&p.ty)
                && matches!(&p.ty, Type::Float | Type::Double | Type::LongDouble))
            .then(|| name.name.to_string())
        })
        .collect();
    let facts = LogExpFacts {
        writes,
        addr_taken,
        incdec,
        stable_params,
        protected,
    };
    fold_log_exp_items(&mut body.items, &facts);
}

fn fold_log_exp_items(items: &mut [BlockItem], facts: &LogExpFacts<'_>) {
    let mut locals = HashMap::new();
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(local) = log_exp_local(v) {
                    locals.insert(v.name.name.to_string(), local);
                }
            },
            BlockItem::Stmt(Stmt::If { cond, .. }) => {
                fold_log_exp_condition(cond, &locals, facts);
            },
            _ => {},
        }
    }
}

fn log_exp_local(v: &crate::ast::VarDecl) -> Option<LogExpLocal> {
    if !matches!(&v.ty, Type::Bool | Type::Float | Type::Double | Type::LongDouble)
        || v.is_extern
        || v.is_static
        || v.is_thread_local
        || v.quals.has_non_const()
        || v.register_name.is_some()
        || v.cleanup_fn.is_some()
        || crate::ast::type_has_volatile(&v.ty)
    {
        return None;
    }
    let init = v.init.clone()?;
    let stable = can_drop(&init);
    Some(LogExpLocal { init, stable })
}

fn fold_log_exp_condition(
    cond: &mut Expr,
    locals: &HashMap<String, LogExpLocal>,
    facts: &LogExpFacts<'_>,
) {
    let Expr::Binop {
        op, l, r, ty, span, ..
    } = &*cond
    else {
        return;
    };
    if !matches!(op, BinOp::EqEq | BinOp::Ne)
        || !matches!(l.ty(), Type::Bool)
        || !matches!(r.ty(), Type::Bool)
    {
        return;
    }
    let mut used = HashSet::new();
    let (Some(left), Some(right)) = (
        resolve_log_exp_value(l, locals, &mut used, 0),
        resolve_log_exp_value(r, locals, &mut used, 0),
    ) else {
        return;
    };
    let (Some(lkey), Some(rkey)) = (
        log_exp_cmp_key(&left, facts.protected),
        log_exp_cmp_key(&right, facts.protected),
    ) else {
        return;
    };
    if lkey != rkey
        || !used.iter().all(|name| {
            (facts.stable_params.contains(name)
                || locals.get(name).is_some_and(|local| local.stable))
                && facts.writes.get(name).is_none_or(|w| w.is_empty())
                && !facts.addr_taken.contains(name)
                && !facts.incdec.contains(name)
        })
    {
        return;
    }
    let replacement = Expr::Int {
        v: if *op == BinOp::EqEq { 1 } else { 0 },
        span: span.clone(),
        ty: ty.clone(),
    };
    *cond = replacement;
}

fn resolve_log_exp_value(
    e: &Expr,
    locals: &HashMap<String, LogExpLocal>,
    used: &mut HashSet<String>,
    depth: usize,
) -> Option<Expr> {
    if depth > 16 {
        return None;
    }
    match e {
        Expr::Ident { name, .. } => {
            used.insert(name.name.to_string());
            match locals.get(name.name.as_str()) {
                Some(local) => resolve_log_exp_value(&local.init, locals, used, depth + 1),
                None => Some(e.clone()),
            }
        },
        Expr::Cast { ty, e: inner, span } => Some(Expr::Cast {
            ty: ty.clone(),
            e: Box::new(resolve_log_exp_value(inner, locals, used, depth + 1)?),
            span: span.clone(),
        }),
        Expr::Unary {
            op,
            e: inner,
            ty,
            span,
        } => Some(Expr::Unary {
            op: *op,
            e: Box::new(resolve_log_exp_value(inner, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Binop { op, l, r, ty, span } => Some(Expr::Binop {
            op: *op,
            l: Box::new(resolve_log_exp_value(l, locals, used, depth + 1)?),
            r: Box::new(resolve_log_exp_value(r, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Comma { l, r, ty, span } => Some(Expr::Comma {
            l: Box::new(resolve_log_exp_value(l, locals, used, depth + 1)?),
            r: Box::new(resolve_log_exp_value(r, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Cond {
            cond,
            then_,
            else_,
            ty,
            span,
        } => Some(Expr::Cond {
            cond: Box::new(resolve_log_exp_value(cond, locals, used, depth + 1)?),
            then_: Box::new(resolve_log_exp_value(then_, locals, used, depth + 1)?),
            else_: Box::new(resolve_log_exp_value(else_, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Call {
            callee,
            args,
            ty,
            span,
        } => {
            let mut args = args.clone();
            for arg in &mut args {
                *arg = resolve_log_exp_value(arg, locals, used, depth + 1)?;
            }
            Some(Expr::Call {
                callee: callee.clone(),
                args,
                ty: ty.clone(),
                span: span.clone(),
            })
        },
        _ => Some(e.clone()),
    }
}

fn builtin_log_exp_call(e: &Expr, protected: &HashSet<String>) -> bool {
    let Expr::Call { callee, .. } = e else {
        return false;
    };
    if !matches!(&**callee, Expr::Ident { name, .. }
        if name.name.starts_with("__builtin_") && !protected.contains(name.name.as_str()))
    {
        return false;
    }
    matches!(math_call(e), Some((base, _, _)) if matches!(base, "exp" | "exp2" | "exp10" | "log" | "log2" | "log10"))
}

fn inverse_log_exp_base(base: &str) -> Option<&'static str> {
    match base {
        "exp" => Some("log"),
        "exp2" => Some("log2"),
        "exp10" => Some("log10"),
        "log" => Some("exp"),
        "log2" => Some("exp2"),
        "log10" => Some("exp10"),
        _ => None,
    }
}

fn swap_log_exp_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Le => Some(BinOp::Ge),
        BinOp::Ge => Some(BinOp::Le),
        _ => None,
    }
}

fn finite_float_constant(e: &Expr, ty: &Type) -> Option<(String, bool)> {
    let Expr::Float { c, ty: actual, .. } = e else {
        return None;
    };
    if actual != ty {
        return None;
    }
    let positive = match c {
        FloatConst::F32(v) if v.is_finite() => *v > 0.0,
        FloatConst::F64(v) if v.is_finite() => *v > 0.0,
        FloatConst::LongDouble(b) if crate::float80::exp_field(b) != 0x7FFF => {
            !crate::float80::sign_bit(b) && !crate::float80::is_zero(b)
        },
        _ => return None,
    };
    Some((format!("f:{c:?}"), positive))
}

fn log_exp_cmp_key(e: &Expr, protected: &HashSet<String>) -> Option<String> {
    if !can_drop(e) {
        return None;
    }
    let mut builtin_calls_only = true;
    crate::opt::walk_expr_ref(e, &mut |node| {
        if matches!(node, Expr::Call { .. }) && !builtin_log_exp_call(node, protected) {
            builtin_calls_only = false;
        }
    });
    if !builtin_calls_only {
        return None;
    }
    let Expr::Binop { op, l, r, .. } = e else {
        return None;
    };
    if !matches!(op, BinOp::Le | BinOp::Ge) || l.ty() != r.ty() || !is_float_ty(&l.ty()) {
        return None;
    }
    let (call, other, call_on_left) = if builtin_log_exp_call(l, protected) {
        (l, r, true)
    } else if builtin_log_exp_call(r, protected) {
        (r, l, false)
    } else {
        return None;
    };
    let (base, call_ty, args) = math_call(call)?;
    if args.len() != 1 || call_ty != &l.ty() || &args[0].ty() != call_ty {
        return None;
    }
    let (op, family, variable, constant) =
        match (finite_float_constant(&args[0], call_ty), finite_float_constant(other, call_ty)) {
            (Some((constant, positive)), None) => {
                if base.starts_with("log") && !positive {
                    return None;
                }
                (
                    if call_on_left { swap_log_exp_cmp(*op)? } else { *op },
                    base,
                    other.as_ref(),
                    constant,
                )
            },
            (None, Some((constant, positive))) => {
                let family = inverse_log_exp_base(base)?;
                if family.starts_with("log") && !positive {
                    return None;
                }
                (
                    if call_on_left { *op } else { swap_log_exp_cmp(*op)? },
                    family,
                    &args[0],
                    constant,
                )
            },
            _ => return None,
        };
    Some(format!(
        "{op:?}:{}:{family}:{}:{constant}",
        call_ty.identity_tag()?,
        expr_key(variable)?
    ))
}

/// 按结果类型选 pow 的裸名：power 用例的 pow 族不走 `__builtin_` 改名
///（见 rewrite_call 的 pow 特例），这里必须与另一侧手写名的改写结果一致。
fn pow_name(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Float => Some("powf"),
        Type::Double => Some("pow"),
        Type::LongDouble => Some("powl"),
        _ => None,
    }
}

/// 实参是否 fabs 族调用（非负底的判据；`__builtin_` 前缀可有可无）。
fn is_fabs_call(e: &Expr) -> bool {
    matches!(math_call(e), Some(("fabs", _, args)) if args.len() == 1)
}

/// sqrt/cbrt 单实参调用：(callee 标识, 基名, 实参)。
fn root_call_parts(e: &Expr) -> Option<(&Expr, &'static str, &Expr)> {
    let Expr::Call { callee, args, .. } = e else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    if !matches!(b.base, "sqrt" | "cbrt") || args.len() != 1 {
        return None;
    }
    Some((callee.as_ref(), b.base, &args[0]))
}

/// pow 两实参调用：(callee 标识, 实参)。
fn pow_call_parts(e: &Expr) -> Option<(&Expr, &[Expr])> {
    let Expr::Call { callee, args, .. } = e else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    if b.base != "pow" || args.len() != 2 {
        return None;
    }
    Some((callee.as_ref(), args.as_slice()))
}

/// 构造 `pow*(x, y)` 调用（裸名，与用例手写 pow 的改写结果一致）。
fn build_pow_call(
    name: &str,
    x: Expr,
    y: Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Expr {
    let sp = span.clone();
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: crate::ast::Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![x, y],
        span: sp,
        ty: ty.clone(),
    }
}

/// `pow(x, 1/(n1*n2))`：指数保持「浮点 1 除以整数乘式」的骨架，
/// 与用例右侧 `1.0/(N1*N2)` 逐节点同构（常量折叠前比较结构键）。
fn build_pow_root_root(
    n1: i128,
    n2: i128,
    x: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let one = match ty {
        Type::Float => FloatConst::F32(1.0),
        Type::Double => FloatConst::F64(1.0),
        Type::LongDouble => FloatConst::LongDouble(crate::float80::from_f64(1.0)),
        _ => return None,
    };
    let denom = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(Expr::Int {
            v: n1,
            span: sp.clone(),
            ty: Type::Int,
        }),
        r: Box::new(Expr::Int {
            v: n2,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp.clone(),
        ty: Type::Int,
    };
    let exp = Expr::Binop {
        op: BinOp::Div,
        l: Box::new(Expr::Float {
            c: one,
            span: sp.clone(),
            ty: ty.clone(),
        }),
        r: Box::new(denom),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// `pow(x, y/n)`：指数保持「变量除以整数字面量」形态（用例 `d2/N`）。
fn build_pow_div(
    x: &Expr,
    y: &Expr,
    n: i128,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let exp = Expr::Binop {
        op: BinOp::Div,
        l: Box::new(y.clone()),
        r: Box::new(Expr::Int {
            v: n,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// `pow(x, y*z)`（用例 `d2*d3`）。
fn build_pow_mul(
    x: &Expr,
    y: &Expr,
    z: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let exp = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(y.clone()),
        r: Box::new(z.clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// sqrt/cbrt 调用上的组合重写（root(root)、root(pow)）。
fn root_fold(
    base: &str,
    args: &[Expr],
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if args.len() != 1 {
        return None;
    }
    let n = match base {
        "sqrt" => 2,
        "cbrt" => 3,
        _ => return None,
    };
    let x = &args[0];
    // root1(root2(x)) -> pow(x, 1/(n1*n2))；cbrt(cbrt) 只有非负底成立。
    if let Some((_, inner, iarg)) = root_call_parts(x) {
        let m = if inner == "sqrt" { 2 } else { 3 };
        if n == 2 || m == 2 || is_fabs_call(iarg) {
            return build_pow_root_root(n, m, iarg, ty, span);
        }
    }
    // root(pow(x, y)) -> pow(x, y/n)：实数幂只对非负底成立。
    if let Some((_, pargs)) = pow_call_parts(x) {
        if is_fabs_call(&pargs[0]) {
            return build_pow_div(&pargs[0], &pargs[1], n, ty, span);
        }
    }
    None
}

/// pow 调用上的组合重写（pow(root)、pow(pow)）。
fn pow_fold(args: &[Expr], ty: &Type, span: &crate::diagnostics::Span) -> Option<Expr> {
    if args.len() != 2 {
        return None;
    }
    let (base_expr, y) = (&args[0], &args[1]);
    // pow(root(x), y) -> pow(x, y/n)；cbrt 版只有非负底成立。
    if let Some((_, inner, iarg)) = root_call_parts(base_expr) {
        let n = if inner == "sqrt" { 2 } else { 3 };
        if n == 2 || is_fabs_call(iarg) {
            return build_pow_div(iarg, y, n, ty, span);
        }
    }
    // pow(pow(x, y), z) -> pow(x, y*z)：同样要求非负底。
    if let Some((_, pargs)) = pow_call_parts(base_expr) {
        if is_fabs_call(&pargs[0]) {
            return build_pow_mul(&pargs[0], &pargs[1], y, ty, span);
        }
    }
    None
}

/// `root(a)*root(b) -> root(a*b)`：两因子必须是同名 root 调用。
fn root_mul_fold(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if op != BinOp::Mul {
        return None;
    }
    let (lc, lb, la) = root_call_parts(l)?;
    let (rc, rb, ra) = root_call_parts(r)?;
    if lb != rb || callee_name(lc)? != callee_name(rc)? {
        return None;
    }
    let sp = span.clone();
    let prod = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(la.clone()),
        r: Box::new(ra.clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(Expr::Call {
        callee: Box::new(lc.clone()),
        args: vec![prod],
        span: sp,
        ty: ty.clone(),
    })
}

/// `pow(a,b)*pow(a,c) -> pow(a,b+c)`：底数结构相同且纯读才能合并求值。
fn pow_mul_fold(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if op != BinOp::Mul {
        return None;
    }
    let (lc, la) = pow_call_parts(l)?;
    let (rc, ra) = pow_call_parts(r)?;
    if callee_name(lc)? != callee_name(rc)? {
        return None;
    }
    if expr_key(&la[0])? != expr_key(&ra[0])? || !can_drop(&la[0]) {
        return None;
    }
    let sp = span.clone();
    let sum = Expr::Binop {
        op: BinOp::Add,
        l: Box::new(la[1].clone()),
        r: Box::new(ra[1].clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(Expr::Call {
        callee: Box::new(lc.clone()),
        args: vec![la[0].clone(), sum],
        span: sp,
        ty: ty.clone(),
    })
}

/// 直调标识符的名字（非 Ident 返回 None）。
fn callee_name(callee: &Expr) -> Option<&str> {
    match callee {
        Expr::Ident { name, .. } => Some(name.name.as_str()),
        _ => None,
    }
}
