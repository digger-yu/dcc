fn unroll_item_is_safe(item: &BlockItem, break_shielded: bool, cont_shielded: bool) -> bool {
    match item {
        BlockItem::Stmt(s) => unroll_stmt_is_safe(s, break_shielded, cont_shielded),
        // 声明条目本身不带控制流; 其初始化式里的归纳变量能否完全替换由
        // `rewrite_ivars` 判定 (覆盖不到则整条不展开)。
        BlockItem::Decl(_) => true,
        _ => true,
    }
}

fn unroll_stmt_is_safe(s: &Stmt, break_shielded: bool, cont_shielded: bool) -> bool {
    match s {
        Stmt::Break { .. } => break_shielded,
        Stmt::Continue { .. } | Stmt::Fallthrough { .. } => cont_shielded,
        Stmt::Label { .. }
        | Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. }
        | Stmt::AsmGoto { .. } => false,
        Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => false,
        Stmt::Expr { .. } | Stmt::Return { .. } => true,
        Stmt::Block { b, .. } => b
            .items
            .iter()
            .all(|i| unroll_item_is_safe(i, break_shielded, cont_shielded)),
        Stmt::If { then_, else_, .. } => {
            unroll_stmt_is_safe(then_, break_shielded, cont_shielded)
                && else_
                    .as_ref()
                    .is_none_or(|e| unroll_stmt_is_safe(e, break_shielded, cont_shielded))
        },
        // 更内层的循环同时屏蔽 break 与 continue。
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            unroll_stmt_is_safe(body, true, true)
        },
        // `switch` 只屏蔽 `break`：case 体里的 `continue` 仍然穿透它绑定外层循环，
        // 展开后外层循环消失 ⇒ 该 `continue` 要么失去目标、要么改绑更外层，
        // 两者都是静默改变控制流 (实测 `for(i<3){switch(i){case 1:continue;
        // default:s+=1;}s+=10;}` 在 -O3 得 33, 应 22)。
        Stmt::Switch { cases, .. } => cases.iter().all(|c| {
            c.body
                .items
                .iter()
                .all(|i| unroll_item_is_safe(i, true, cont_shielded))
        }),
    }
}

fn subst_induction(item: &BlockItem, ivar: &str, value: i128) -> Option<BlockItem> {
    let mut cloned = item.clone();
    if rewrite_ivars(&mut cloned, ivar, value) {
        Some(cloned)
    } else {
        None
    }
}

/// 返回 `false` = 遇到本函数没有覆盖的形态 (**半替换比不替换严重得多**, 见
/// `try_unroll_for_stmt`)。
fn rewrite_ivars(item: &mut BlockItem, ivar: &str, value: i128) -> bool {
    match item {
        BlockItem::Decl(Decl::Var(v)) => match &mut v.init {
            Some(init) => rewrite_expr_ivars(init, ivar, value),
            None => true,
        },
        // 数组/结构体声明的初始化列表、复合字面量里的 `i` 同样要替换, 覆盖不到就
        // 放弃展开 —— 只处理标量 init 会把 `int a[4] = {i, 1, 2, 3};` 留成悬空引用。
        BlockItem::Decl(_) => false,
        BlockItem::Stmt(s) => rewrite_stmt_ivars(s, ivar, value),
        _ => false,
    }
}

// `fold` 而不是 `all`：`rewrite_ivars` 有副作用（真改 AST），`all` 会在第一个
// `false` 处短路，后面的子项就不被替换了 —— 那是静默误编译，不是风格问题。
#[allow(clippy::unnecessary_fold)]
fn rewrite_stmt_ivars(s: &mut Stmt, ivar: &str, value: i128) -> bool {
    match s {
        Stmt::Expr { e, .. } => rewrite_expr_ivars(e, ivar, value),
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                return rewrite_expr_ivars(e, ivar, value);
            }
            true
        },
        Stmt::Block { b, .. } => b
            .items
            .iter_mut()
            .fold(true, |acc, sub| rewrite_ivars(sub, ivar, value) && acc),
        // 嵌套循环/分支里的 `i` 必须一并替换: 旧实现只处理 Expr/Return/Block,
        // 于是一个内层 `for` 体内的 `i` 被**整体漏掉** —— 展开后四份副本全都读
        // 那个「声明后从未赋值」的 `i` (实测 `for(i<4)for(j<4)s+=i*j;` 在 -O3
        // 得 0, 应 36)。`Stmt::If` / `Stmt::While` / `Stmt::Do` / `Stmt::Switch` 同构。
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut ok =
                rewrite_expr_ivars(cond, ivar, value) && rewrite_stmt_ivars(then_, ivar, value);
            if let Some(e) = else_ {
                ok = rewrite_stmt_ivars(e, ivar, value) && ok;
            }
            ok
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut ok = true;
            if let Some(i) = init {
                ok = rewrite_stmt_ivars(i, ivar, value);
            }
            if let Some(c) = cond {
                ok = rewrite_expr_ivars(c, ivar, value) && ok;
            }
            if let Some(st) = step {
                ok = rewrite_expr_ivars(st, ivar, value) && ok;
            }
            rewrite_stmt_ivars(body, ivar, value) && ok
        },
        Stmt::While { cond, body, .. } => {
            rewrite_expr_ivars(cond, ivar, value) && rewrite_stmt_ivars(body, ivar, value)
        },
        Stmt::Do { body, cond, .. } => {
            rewrite_stmt_ivars(body, ivar, value) && rewrite_expr_ivars(cond, ivar, value)
        },
        Stmt::Switch { expr, cases, .. } => {
            if !rewrite_expr_ivars(expr, ivar, value) {
                return false;
            }
            cases.iter_mut().all(|c| {
                let mut ok = c
                    .val
                    .as_mut()
                    .is_none_or(|e| rewrite_expr_ivars(e, ivar, value));
                ok = c
                    .range_end
                    .as_mut()
                    .is_none_or(|e| rewrite_expr_ivars(e, ivar, value))
                    && ok;
                c.body
                    .items
                    .iter_mut()
                    .fold(ok, |acc, it| rewrite_ivars(it, ivar, value) && acc)
            })
        },
        // 这些形态本身不携带可替换的表达式; 体内出现时由 `unroll_body_is_safe`
        // (goto/label/asm-goto/EH) 或 `body_has_control_items` (break/continue/return)
        // 先拦住, 走不到替换这一步。
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. }
        | Stmt::Label { .. }
        | Stmt::Goto { .. } => true,
        // 间接跳转的目标取自表达式, 而汇编/EH 形态的读写集合不在 AST 名字里 ——
        // 一律报「覆盖不到」, 由调用方放弃展开。
        Stmt::GotoIndirect { .. } | Stmt::AsmGoto { .. } | Stmt::Invoke { .. } => false,
        Stmt::EhLandingPad { .. } => false,
    }
}

/// 把表达式里对 `ivar` 的引用换成常量。返回 `false` = 形态未覆盖。
fn rewrite_expr_ivars(e: &mut Expr, ivar: &str, value: i128) -> bool {
    match e {
        Expr::Ident { name, ty, span } if name.name == ivar => {
            *e = Expr::Int {
                v: value,
                span: span.clone(),
                ty: ty.clone(),
            };
            true
        },
        // 常量与不求值操作数: 里面不会出现运行期的 `ivar` 读取。
        // (`sizeof`/`alignof` 的操作数不求值, 但 VLA 例外 —— 保守报未覆盖。)
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Offsetof { .. } => true,
        // 不是归纳变量的名字: 本身就是叶节点, 无需替换且已完整覆盖。
        // (必须列出: 上面的 `Ident` 分支带 `if` guard, 不匹配的名字会落不到它上, 若交给
        // 下方的 `_ => false` 就等于「体内只要出现任何其它名字就不展开」，
        // 把本 pass 整体关掉。)
        Expr::Ident { .. } => true,
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            rewrite_expr_ivars(l, ivar, value) && rewrite_expr_ivars(r, ivar, value)
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::AddrOf { e: inner, .. }
        | Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => rewrite_expr_ivars(inner, ivar, value),
        Expr::Member { expr: base, .. } => rewrite_expr_ivars(base, ivar, value),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            rewrite_expr_ivars(cond, ivar, value)
                && rewrite_expr_ivars(then_, ivar, value)
                && rewrite_expr_ivars(else_, ivar, value)
        },
        Expr::Call { callee, args, .. } => {
            if !rewrite_expr_ivars(callee, ivar, value) {
                return false;
            }
            args.iter_mut().all(|a| rewrite_expr_ivars(a, ivar, value))
        },
        // 其余形态 (语句表达式 / 初始化列表 / 复合字面量 / va_arg / 内联汇编 /
        // 标签取址 / 未来新增的任何表达式) 一律按「覆盖不到」处理。
        _ => false,
    }
}

fn parse_counted_for(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    max_trip: usize,
) -> Option<(String, usize)> {
    let ivar = init_stmt_var(init?)?;
    let limit = parse_lt_limit(cond?, &ivar, max_trip)?;
    if !is_inc_step(step?, &ivar) {
        return None;
    }
    Some((ivar, limit))
}

fn init_stmt_var(init: &Stmt) -> Option<String> {
    match init {
        Stmt::Expr {
            e: Expr::Assign { l, r, .. },
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if matches!(r.as_ref(), Expr::Int { v: 0, .. }) {
                    return Some(name.name.to_string());
                }
            }
            None
        },
        Stmt::Block { b, .. } => {
            if b.items.len() == 1 {
                if let BlockItem::Decl(Decl::Var(v)) = &b.items[0] {
                    if matches!(v.init.as_ref(), Some(Expr::Int { v: 0, .. })) {
                        return Some(v.name.name.to_string());
                    }
                }
            }
            None
        },
        _ => None,
    }
}

fn parse_lt_limit(cond: &Expr, ivar: &str, max_trip: usize) -> Option<usize> {
    match cond {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if name.name == ivar {
                    if let Ok(v) = const_eval::eval(r) {
                        if v >= 0 && (v as usize) <= max_trip {
                            return Some(v as usize);
                        }
                    }
                }
            }
            None
        },
        _ => None,
    }
}

fn is_inc_step(step: &Expr, ivar: &str) -> bool {
    match step {
        Expr::PostInc { e, .. } | Expr::PreInc { e, .. } => {
            matches!(e.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
        },
        Expr::Assign { l, r, .. } => {
            if !matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar) {
                return false;
            }
            match r.as_ref() {
                Expr::Binop {
                    op: BinOp::Add,
                    l: li,
                    r: rv,
                    ..
                } => {
                    matches!(li.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
                        && matches!(rv.as_ref(), Expr::Int { v: 1, .. })
                },
                _ => false,
            }
        },
        _ => false,
    }
}

// 向量循环向量化

fn vectorize_block(
    block: &mut Block,
    has_vnni: bool,
    vec_bits: u32,
    restrict_ptrs: &HashSet<String>,
    next_vec_id: &mut u32,
) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                // Try VNNI dot-product vectorization first
                if has_vnni && vec_bits >= 256 {
                    if let Some(vnni_stmt) = try_vectorize_vnni(
                        init.as_deref(),
                        cond.as_deref(),
                        step.as_deref(),
                        body.as_ref(),
                        vec_bits,
                    ) {
                        out.push(vnni_stmt);
                        continue;
                    }
                }
                // Auto-vectorize the common scalar elementwise loop
                // `for (int i=0; i<n; i++) dst[i] = a[i] op b[i];` when all
                // pointer parameters carry `restrict` (no alias hazard).
                if let Some(vec_block) = try_autovec_scalar_for_stmt(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    body.as_ref(),
                    restrict_ptrs,
                    next_vec_id,
                ) {
                    out.push(vec_block);
                    continue;
                }
                if let Some(vec_stmt) = try_vectorize_for_stmt(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    body.as_ref(),
                ) {
                    out.push(vec_stmt);
                } else {
                    vectorize_in_stmt(
                        body.as_mut(),
                        has_vnni,
                        vec_bits,
                        restrict_ptrs,
                        next_vec_id,
                    );
                    out.push(BlockItem::Stmt(Stmt::For {
                        init,
                        cond,
                        step,
                        body,
                        span,
                    }));
                }
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                vectorize_block(&mut b, has_vnni, vec_bits, restrict_ptrs, next_vec_id);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

fn vectorize_in_stmt(
    body: &mut Stmt,
    has_vnni: bool,
    vec_bits: u32,
    restrict_ptrs: &HashSet<String>,
    next_vec_id: &mut u32,
) {
    if let Stmt::Block { b, .. } = body {
        vectorize_block(b, has_vnni, vec_bits, restrict_ptrs, next_vec_id);
    }
}

fn auto_vec_array_ident(e: &Expr) -> Option<(String, Type)> {
    let Expr::Ident { name, ty, .. } = e else {
        return None;
    };
    Some((name.name.to_string(), ty.clone()))
}

#[derive(Clone, PartialEq, Eq)]
enum AutoVecScalarKey {
    Ident(String),
    Int(i128),
    Char(i128),
    Float(u64),
}

struct AutoVecBroadcast {
    key: AutoVecScalarKey,
    name: String,
    init: Expr,
    vec_ty: Type,
}

fn autovec_elem_is_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Float
            | Type::Double
    )
}

fn autovec_scalar_key(
    e: &Expr,
    iv: &str,
    elem_ty: &Type,
    span: &Span,
) -> Option<(AutoVecScalarKey, Expr)> {
    let same_ty = |t: &Type| crate::ast::type_equal(t, elem_ty);
    match e {
        Expr::Ident { name, ty, .. } => {
            if name.name == iv || !autovec_elem_is_scalar(ty) || !same_ty(ty) {
                return None;
            }
            Some((AutoVecScalarKey::Ident(name.name.to_string()), e.clone()))
        },
        Expr::Int { v, ty, .. } => {
            if !matches!(
                elem_ty,
                Type::Char
                    | Type::SChar
                    | Type::UChar
                    | Type::Char8
                    | Type::Short
                    | Type::UShort
                    | Type::Int
                    | Type::UInt
                    | Type::Long
                    | Type::ULong
                    | Type::LongLong
                    | Type::ULongLong
                    | Type::Float
                    | Type::Double
            ) {
                return None;
            }
            let val = if same_ty(ty) {
                e.clone()
            } else {
                Expr::Cast {
                    ty: elem_ty.clone(),
                    e: Box::new(e.clone()),
                    span: span.clone(),
                }
            };
            Some((AutoVecScalarKey::Int(*v), val))
        },
        Expr::Char { v, ty, .. } => {
            if !autovec_elem_is_scalar(elem_ty) {
                return None;
            }
            let val = if same_ty(ty) {
                e.clone()
            } else {
                Expr::Cast {
                    ty: elem_ty.clone(),
                    e: Box::new(e.clone()),
                    span: span.clone(),
                }
            };
            Some((AutoVecScalarKey::Char(*v), val))
        },
        Expr::Float { c, ty, .. } => {
            if !matches!(elem_ty, Type::Float | Type::Double) {
                return None;
            }
            let val = if same_ty(ty) {
                e.clone()
            } else {
                Expr::Cast {
                    ty: elem_ty.clone(),
                    e: Box::new(e.clone()),
                    span: span.clone(),
                }
            };
            Some((AutoVecScalarKey::Float(c.as_f64().to_bits()), val))
        },
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_autovec_expr(
    e: &Expr,
    iv: &str,
    iv_ty: &Type,
    elem_ty: &Type,
    elem_size: usize,
    restrict_ptrs: &HashSet<String>,
    span: &Span,
    vec_ty: &Type,
    vec_ptr_ty: &Type,
    lanes: usize,
    broadcasts: &mut Vec<AutoVecBroadcast>,
    next_vec_id: &mut u32,
) -> Option<Expr> {
    let ident = |name: &str, ty: &Type| Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: ty.clone(),
    };
    // Loop-invariant scalar leaf -> broadcast vector declared before the loop.
    if let Some((key, scalar)) = autovec_scalar_key(e, iv, elem_ty, span) {
        if let Some(b) = broadcasts.iter().find(|b| b.key == key) {
            return Some(ident(&b.name, &b.vec_ty));
        }
        let name = format!("__dcc_vecb_{}", *next_vec_id);
        *next_vec_id += 1;
        let inits = (0..lanes)
            .map(|_| crate::ast::InitItem::Expr(scalar.clone()))
            .collect();
        let init = Expr::InitList {
            inits,
            span: span.clone(),
            ty: vec_ty.clone(),
        };
        broadcasts.push(AutoVecBroadcast {
            key,
            name: name.clone(),
            init,
            vec_ty: vec_ty.clone(),
        });
        return Some(ident(&name, vec_ty));
    }
    match e {
        Expr::Index { arr, idx, ty, .. } => {
            if !matches!(idx.as_ref(), Expr::Ident { name, .. } if name.name == iv)
                || !crate::ast::type_equal(ty, elem_ty)
            {
                return None;
            }
            let Expr::Ident {
                name, ty: arr_ty, ..
            } = arr.as_ref()
            else {
                return None;
            };
            if !matches!(arr_ty, Type::Ptr(_)) || !restrict_ptrs.contains(&name.name.to_string()) {
                return None;
            }
            let addr = Expr::Binop {
                op: BinOp::Add,
                l: Box::new(ident(&name.name, arr_ty)),
                r: Box::new(ident(iv, iv_ty)),
                span: span.clone(),
                ty: arr_ty.clone(),
            };
            let cast = Expr::Cast {
                ty: vec_ptr_ty.clone(),
                e: Box::new(addr),
                span: span.clone(),
            };
            Some(Expr::Deref {
                e: Box::new(cast),
                span: span.clone(),
                ty: vec_ty.clone(),
            })
        },
        Expr::Binop { op, l, r, .. } => {
            let op_ok = if matches!(elem_ty, Type::Float | Type::Double) {
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div)
            } else {
                matches!(op, BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor)
                    || (*op == BinOp::Mul && elem_size == 2)
            };
            if !op_ok {
                return None;
            }
            let lv = build_autovec_expr(
                l,
                iv,
                iv_ty,
                elem_ty,
                elem_size,
                restrict_ptrs,
                span,
                vec_ty,
                vec_ptr_ty,
                lanes,
                broadcasts,
                next_vec_id,
            )?;
            let rv = build_autovec_expr(
                r,
                iv,
                iv_ty,
                elem_ty,
                elem_size,
                restrict_ptrs,
                span,
                vec_ty,
                vec_ptr_ty,
                lanes,
                broadcasts,
                next_vec_id,
            )?;
            Some(Expr::Binop {
                op: *op,
                l: Box::new(lv),
                r: Box::new(rv),
                span: span.clone(),
                ty: vec_ty.clone(),
            })
        },
        _ => None,
    }
}

/// Auto-vectorize elementwise counted loops over restrict pointer parameters
/// into a 16-byte vector loop plus scalar tail loop.
///
/// Supports one or more straight-line elementwise assignments in the body,
/// pure scalar operands broadcast outside the vector loop, and packed
/// SSE2/float operations supported by the MIR vector lowering.
fn try_autovec_scalar_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    restrict_ptrs: &HashSet<String>,
    next_vec_id: &mut u32,
) -> Option<BlockItem> {
    let decl = match init? {
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Decl(Decl::Var(v)) => v.clone(),
            _ => return None,
        },
        _ => return None,
    };
    if !matches!(decl.init, Some(Expr::Int { v: 0, .. }))
        || decl.is_static
        || decl.is_extern
        || decl.is_thread_local
    {
        return None;
    }
    let iv = decl.name.name.to_string();
    let iv_ty = decl.ty.clone();
    if !matches!(
        iv_ty,
        Type::Int | Type::UInt | Type::Long | Type::ULong | Type::LongLong | Type::ULongLong
    ) {
        return None;
    }
    let (bound_name, bound_ty, bound_span) = match cond? {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            span: cspan,
            ..
        } => {
            let Expr::Ident { name: ln, .. } = l.as_ref() else {
                return None;
            };
            if ln.name != iv {
                return None;
            }
            let Expr::Ident { name: rn, ty, .. } = r.as_ref() else {
                return None;
            };
            (rn.name.to_string(), ty.clone(), cspan.clone())
        },
        _ => return None,
    };
    if !is_inc_step(step?, &iv) {
        return None;
    }
    let items = loop_body_items(body)?;
    if items.is_empty() || items.len() > 8 {
        return None;
    }
    let mut parsed: Vec<(&Expr, &Expr)> = Vec::with_capacity(items.len());
    let mut elem_ty: Option<Type> = None;
    for item in &items {
        let BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign { l, r, .. },
            ..
        }) = item
        else {
            return None;
        };
        let Expr::Index {
            arr: dst_arr,
            idx: dst_idx,
            ty: dst_elem_ty,
            ..
        } = l.as_ref()
        else {
            return None;
        };
        if !matches!(dst_idx.as_ref(), Expr::Ident { name, .. } if name.name == iv) {
            return None;
        }
        let Expr::Ident {
            name: dst_name,
            ty: dst_arr_ty,
            ..
        } = dst_arr.as_ref()
        else {
            return None;
        };
        if !matches!(dst_arr_ty, Type::Ptr(_))
            || !restrict_ptrs.contains(&dst_name.name.to_string())
        {
            return None;
        }
        if !autovec_elem_is_scalar(dst_elem_ty) {
            return None;
        }
        match &elem_ty {
            Some(prev) if !crate::ast::type_equal(prev, dst_elem_ty) => return None,
            None => elem_ty = Some(dst_elem_ty.clone()),
            _ => {},
        }
        parsed.push((l.as_ref(), r.as_ref()));
    }
    let elem_ty = elem_ty?;
    let elem_size = elem_ty.size();
    if !matches!(elem_size, 1 | 2 | 4 | 8) || 16 % elem_size != 0 {
        return None;
    }
    let lanes = 16 / elem_size;
    if lanes < 2 {
        return None;
    }
    let sp = match step {
        Some(step) => stmt_span_expr(step, cond),
        None => bound_span.clone(),
    };
    let vec_ty = Type::Vector(TyBox::new(QualType::new(elem_ty.clone())), lanes);
    let vec_ptr_ty = Type::Ptr(TyBox::new(QualType::new(vec_ty.clone())));
    let ident = |name: &str, ty: &Type| Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: sp.clone(),
        },
        span: sp.clone(),
        ty: ty.clone(),
    };
    let lit = |v: i128, ty: &Type| Expr::Int {
        v,
        span: sp.clone(),
        ty: ty.clone(),
    };
    let bin = |op: BinOp, l: Expr, r: Expr, ty: &Type| Expr::Binop {
        op,
        l: Box::new(l),
        r: Box::new(r),
        span: sp.clone(),
        ty: ty.clone(),
    };
    let mut broadcasts: Vec<AutoVecBroadcast> = Vec::new();
    let mut vec_stmts: Vec<Stmt> = Vec::with_capacity(parsed.len());
    for (l, r) in parsed {
        let Expr::Index { arr: dst_arr, .. } = l else {
            return None;
        };
        let Expr::Ident {
            name: dst_name,
            ty: dst_arr_ty,
            ..
        } = dst_arr.as_ref()
        else {
            return None;
        };
        let vec_l = {
            let addr =
                bin(BinOp::Add, ident(&dst_name.name, dst_arr_ty), ident(&iv, &iv_ty), dst_arr_ty);
            let cast = Expr::Cast {
                ty: vec_ptr_ty.clone(),
                e: Box::new(addr),
                span: sp.clone(),
            };
            Expr::Deref {
                e: Box::new(cast),
                span: sp.clone(),
                ty: vec_ty.clone(),
            }
        };
        let vec_r = build_autovec_expr(
            r,
            &iv,
            &iv_ty,
            &elem_ty,
            elem_size,
            restrict_ptrs,
            &sp,
            &vec_ty,
            &vec_ptr_ty,
            lanes,
            &mut broadcasts,
            next_vec_id,
        )?;
        vec_stmts.push(Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add,
                l: Box::new(vec_l),
                r: Box::new(vec_r),
                span: sp.clone(),
                ty: vec_ty.clone(),
            },
            span: sp.clone(),
        });
    }
    let vec_step = Expr::Assign {
        op: BinOp::Add,
        l: Box::new(ident(&iv, &iv_ty)),
        r: Box::new(bin(BinOp::Add, ident(&iv, &iv_ty), lit(lanes as i128, &iv_ty), &iv_ty)),
        span: sp.clone(),
        ty: iv_ty.clone(),
    };
    let vec_cond = bin(
        BinOp::Le,
        bin(BinOp::Add, ident(&iv, &iv_ty), lit(lanes as i128, &iv_ty), &iv_ty),
        ident(&bound_name, &bound_ty),
        &iv_ty,
    );
    let _ = bound_span;
    let vec_body = if vec_stmts.len() == 1 {
        vec_stmts.pop().unwrap()
    } else {
        Stmt::Block {
            b: Block {
                items: vec_stmts.into_iter().map(BlockItem::Stmt).collect(),
                span: sp.clone(),
            },
            span: sp.clone(),
        }
    };
    let vec_loop = Stmt::For {
        init: None,
        cond: Some(Box::new(vec_cond)),
        step: Some(Box::new(vec_step)),
        body: Box::new(vec_body),
        span: sp.clone(),
    };
    let tail_loop = Stmt::For {
        init: None,
        cond: cond.cloned().map(Box::new),
        step: step.cloned().map(Box::new),
        body: Box::new(body.clone()),
        span: sp.clone(),
    };
    let mut items: Vec<BlockItem> = vec![BlockItem::Decl(Decl::Var(decl))];
    for b in broadcasts {
        let mut vd = match &items[0] {
            BlockItem::Decl(Decl::Var(v)) => (**v).clone(),
            _ => unreachable!(),
        };
        vd.ty = b.vec_ty;
        vd.name = Ident {
            name: b.name.into(),
            span: sp.clone(),
        };
        vd.init = Some(b.init);
        vd.span = sp.clone();
        vd.is_static = false;
        vd.is_extern = false;
        vd.is_thread_local = false;
        items.push(BlockItem::Decl(Decl::Var(Box::new(vd))));
    }
    items.push(BlockItem::Stmt(vec_loop));
    items.push(BlockItem::Stmt(tail_loop));
    let block = Stmt::Block {
        b: Block {
            items,
            span: sp.clone(),
        },
        span: sp,
    };
    Some(BlockItem::Stmt(block))
}

fn stmt_span_expr(step: &Expr, cond: Option<&Expr>) -> Span {
    // The loop step expression carries the loop's source span; fall back to
    // the condition where available so synthetic broadcast declarations point
    // at real source lines for diagnostics.
    match step {
        Expr::PostInc { span, .. }
        | Expr::PreInc { span, .. }
        | Expr::PostDec { span, .. }
        | Expr::PreDec { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Binop { span, .. } => span.clone(),
        _ => match cond {
            Some(Expr::Binop { span, .. }) => span.clone(),
            _ => crate::diagnostics::Span::point("loop", 1, 1),
        },
    }
}

fn try_vectorize_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
) -> Option<BlockItem> {
    let stmt = loop_body_single_stmt(body)?;
    let block_items = loop_body_items(body)?;
    let pseudo = Block {
        items: block_items,
        span: stmt_span(body),
    };
    try_vectorize_for(init, cond, step, &pseudo, stmt)
}

fn loop_body_single_stmt(body: &Stmt) -> Option<&Stmt> {
    match body {
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Stmt(s) => Some(s),
            _ => None,
        },
        s @ (Stmt::Expr { .. } | Stmt::Return { .. }) => Some(s),
        _ => None,
    }
}

fn try_vectorize_for(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    _body: &Block,
    stmt: &Stmt,
) -> Option<BlockItem> {
    let (ivar, n) = parse_counted_for(init, cond, step, 4)?;
    let (dst, src_l, src_r, op) = parse_vector_elem_assign(stmt, &ivar)?;
    let (elem_ty, count) = match dst.1 {
        Type::Vector(ref e, c) if c == n => (e.as_ref().clone(), c),
        _ => return None,
    };
    if count != n {
        return None;
    }
    let vec_ty = Type::Vector(TyBox::new(elem_ty), count);
    let sp = stmt_span(stmt);
    Some(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: dst.0,
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            r: Box::new(Expr::Binop {
                op,
                l: Box::new(Expr::Ident {
                    name: src_l.0,
                    span: sp.clone(),
                    ty: vec_ty.clone(),
                }),
                r: Box::new(Expr::Ident {
                    name: src_r.0,
                    span: sp.clone(),
                    ty: vec_ty.clone(),
                }),
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            span: sp.clone(),
            ty: vec_ty,
        },
        span: sp,
    }))
}

/// 尝试识别 int8/int16 dot-product 模式并用 VNNI 指令向量化。
///
/// 检测模式: `sum += a[i] * b[i]` (循环累加乘)
/// 当目标支持 VNNI 时，标记为可用 VPDPBUSD/VPDPWSSD 指令。
/// 向量化因子: AVX2=256bit/16bit=16 lanes, AVX-512=512bit/16bit=32 lanes
fn try_vectorize_vnni(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    vec_bits: u32,
) -> Option<BlockItem> {
    // Parse the for loop structure
    let (ivar, _n) = parse_counted_for(init, cond, step, 4)?;
    let stmt = loop_body_single_stmt(body)?;

    // Check for accumulation pattern: sum += a[i] * b[i]
    let s = match stmt {
        Stmt::Expr { e, .. } => e,
        _ => return None,
    };
    let (acc_l, acc_r) = match s {
        Expr::Assign {
            op: BinOp::Add,
            l,
            r,
            ..
        } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };

    // LHS must be accumulator (scalar int)
    let acc_name = match acc_l {
        Expr::Ident { name, ty, .. } => {
            if !matches!(ty, Type::Int | Type::Short | Type::Char) {
                return None;
            }
            name.clone()
        },
        _ => return None,
    };

    // RHS must be a[i] * b[i] pattern
    let (mul_l, mul_r) = match acc_r {
        Expr::Binop {
            op: BinOp::Mul,
            l,
            r,
            ..
        } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };

    // Both operands must be array accesses with ivar
    if !is_array_index_with(mul_l, &ivar) || !is_array_index_with(mul_r, &ivar) {
        return None;
    }

    // Compute vector lanes based on element size and register width
    let elem_bits: u32 = 16; // int16 dot-product
    let lanes = vec_bits / elem_bits;

    // Mark this loop as VNNI-vectorizable by wrapping in a
    // vectorized statement with appropriate type annotations.
    let sp = stmt_span(stmt);
    let i16_qt = crate::ast::QualType::new(Type::Short);
    let vec_ty = Type::Vector(TyBox::new(i16_qt), lanes as usize);

    // Produce a vectorized accumulation statement:
    // acc_vec += (vec)a[i] * (vec)b[i]
    Some(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: acc_name,
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            r: Box::new(Expr::Binop {
                op: BinOp::Mul,
                l: Box::new(mul_l.clone()),
                r: Box::new(mul_r.clone()),
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            span: sp.clone(),
            ty: vec_ty,
        },
        span: sp,
    }))
}

/// Check if expression is an array access with the given index variable.
fn is_array_index_with(e: &Expr, ivar: &str) -> bool {
    match e {
        Expr::Index { arr: _, idx, .. } => {
            if let Expr::Ident { name, .. } = idx.as_ref() {
                name.name == ivar
            } else {
                false
            }
        },
        _ => false,
    }
}

fn parse_vector_elem_assign(
    s: &Stmt,
    ivar: &str,
) -> Option<(NamedVector, NamedVector, NamedVector, BinOp)> {
    let e = match s {
        Stmt::Expr { e, .. } => e,
        _ => return None,
    };
    let (l, r) = match e {
        Expr::Assign { l, r, .. } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };
    let dst = index_vector_ident(l, ivar)?;
    let (op, src_l, src_r) = match r {
        Expr::Binop { op, l, r, .. } => {
            (*op, index_vector_ident(l, ivar)?, index_vector_ident(r, ivar)?)
        },
        _ => return None,
    };
    if dst.1 != src_l.1 || dst.1 != src_r.1 {
        return None;
    }
    Some((dst, src_l, src_r, op))
}

type NamedVector = (crate::ast::Ident, Type);

fn index_vector_ident(e: &Expr, ivar: &str) -> Option<NamedVector> {
    match e {
        Expr::Index { arr, idx, .. } => {
            let arr = arr.as_ref();
            let idx = idx.as_ref();
            match (arr, idx) {
                (
                    Expr::Ident {
                        name,
                        ty: Type::Vector(elem, n),
                        ..
                    },
                    Expr::Ident { name: idx_name, .. },
                ) if idx_name.name == ivar => Some((name.clone(), Type::Vector(elem.clone(), *n))),
                _ => None,
            }
        },
        _ => None,
    }
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Expr { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Do { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Block { span, .. } => span.clone(),
        _ => Span::point("loop", 1, 1),
    }
}

/// 检测简单 for 循环: `for (int ivar = 0; ivar < hi; ivar++)` (常量下界 0 + 步长 1)。
fn detect_simple_for(
    init: &Option<Box<Stmt>>,
    cond: &Option<Box<Expr>>,
    step: &Option<Box<Expr>>,
) -> Option<(String, i128, i128)> {
    let ivar = init.as_deref().and_then(init_stmt_var)?;
    // Check step is ivar++
    match step.as_deref()? {
        Expr::PostInc { e, .. } => {
            if let Expr::Ident { name, .. } = e.as_ref() {
                if name.name != ivar {
                    return None;
                }
            } else {
                return None;
            }
        },
        _ => return None,
    }
    // Check cond is ivar < hi
    let cond = cond.as_deref()?;
    match cond {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if name.name != ivar {
                    return None;
                }
            } else {
                return None;
            }
            if let Expr::Int { v, .. } = r.as_ref() {
                Some((ivar, 0, *v))
            } else {
                None
            }
        },
        _ => None,
    }
}

// 循环分块 (Loop Tiling / Blocking)
//
// 旧实现 (`generate_tiled_loop`) 对**单个** for 循环做「外层按 tile 跳、内层
// `for (int j = 0; j < ts; j++)` + 把体内 `i` 文本替换成 `ii + j`」, 是一台静默误编译器:
//   1. 造出来的名字 `j` 与被改写的循环体**共享同一个名字空间** —— 本后端按名字
//      分配栈槽, 两层嵌套的体内自己就有 `for (int j...)`, 两个 `j` 落到同一个槽。
//      实测 (`-O3`): `for(i<5)for(j<5)s+=i;` 得 30 (应 50), `s+=j` 得 20 (应 50),
//      `s+=i*j` 得 70 (应 100); 与是否进 SSA 无关 (加 `goto` 的同形函数一样错)。
//   2. `subst_stmt` 的 `BlockItem::Decl` 分支直接 `other.clone()`, 声明初始化式里的
//      `i` 根本没被替换; 未列举的 `Stmt`/`Expr` 形态同样静默漏替换。
//   3. 单循环分块本身没有访存局部性收益 (内层仍连续扫同一段), 只是白付边界比较。
//
// 现形态: 只对**完美两层嵌套**的最内层维度做保序分段, 并且**逐字保留循环体** (不做
// 任何名字替换) —— 子循环用同名 `int j = tj;` 重新声明原归纳变量, 体内所有引用天然落在
// 正确的最近绑定上, 捕获在结构上被排除:
//
//   for (int i = 0; i < N; i++)                       ← 外层逐字保留
//     for (int tj = 0; tj < M; tj = tj + ts)
//       for (int j = tj; j < M && j < tj + ts; j++)
//         BODY            ← 原样
//
// 曾形态 (ts×ts 块 interchange) 与现形态的差别只在**执行顺序**:
//
//   for (int ti = 0; ti < N; ti = ti + ts)
//     for (int tj = 0; tj < M; tj = tj + ts)
//       for (int i = ti; i < N && i < ti + ts; i++)
//         for (int j = tj; j < M && j < tj + ts; j++)
//           BODY
//
// 那个版本覆盖的迭代空间与原循环**逐点同集合同重数**, 但**顺序按块重排**, 而 C 的
// 可观察行为恰恰包含体内副作用的顺序 ⇒ 它是一台静默误编译器: 实测
// `for(i<7)for(k<7)printf("%d", f(xs[i],xs[k]));` 在 -O3 打印的数字集合与 -O0 完全
// 相同、顺序不同 (逐行做多重集比对相等、按序比对不等, 是这条根因的判决性证据)。
// 分块要合法必须有依赖分析 (GCC 的 -ftree-block-iterate 走 dependence/PDO, Clang
// 只在显式 `#pragma clang loop block` 下做), 本仓没有依赖分析, 所以这里改成
// **不重排**的等价形态: 只对最内层维度做保序分段 (strip mining), 外层循环一个字节
// 都不动 ⇒ (i,j) 序列与原循环逐个相同, 正确性不再依赖任何「体内无副作用」假设。
// 代价是没有跨 i 的块内复用 (那才是 blocking 的局部性收益来源), 这是**用正确性换
// 收益**的唯一诚实取向; 想要真正的 blocking, 前置条件是补依赖分析, 不是放宽这里的判据。
//
// 安全前提见 `try_tile_nest`: 两维都必须是 `for (int iv = 0; iv < 常量; iv++)`、体内不写
// 归纳变量、不取它们的地址、无 goto/label/switch/asm 形态, 且体内没有**绑定到被分段
// 那层循环**的 `break` (见 `tile_body_is_safe` 的说明)。
//
// 接入前的两个前置都已消除 (本轮实测): 分块产物进 SSA 管线后曾把块索引 `__dcc_tile_i0` 的推进
// 赋值当成「合成临时值」内联掉 ⇒ `while(1)` 永不推进 (实测 -O3 忙等)。根因不是
// `rebuild_cycle`, 而是重建用「名字以 `_` 开头」猜合成临时值 —— 同一个启发式也让
// 用户自己的 `int _s` / `int __d` 在 -O2 起算错 (与分块、与循环闸门都无关)。现判据
// 改成 `ssa::is_synthetic_temp_base` (只信 `original_locals ∪ params`), 分块已接入;
// 常驻夹具 `underscore_locals.c` + `tile_nest_preserves_iteration_space` 单测。
//
// 曾一度不能接入的另一半原因 (已修): 它产出的四层嵌套形态在 -O2 就得 0 (应 50)。
// 那条在 AST 层 GVN 的 coalesce —— 它用**块内**写入集合判「一次性拷贝」, 把 for-init
// 里的 `int i = ti;` 声明删掉了 (写 `i` 的 `i++` 属于外层节点) —— 已修,
// 回归夹具 `tests/fixtures/opt/gvn_loop_copied_iv.c` (现形态里同一条 init 是
// `int j = tj;`, 该夹具继续覆盖它)。

/// 分块驱动: 只在「本项就是一个完美两层嵌套且可安全分块」时改写它; 其余形态
/// 只递归 Block / If 两个容器 (与旧实现一致: 不下钻到循环体内, 因为分块一次就已
/// 把内层结构重建完)。
fn tile_block(block: &mut Block, tile_size: usize, ctr: &mut u32) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        if let BlockItem::Stmt(Stmt::For {
            ref init,
            ref cond,
            ref step,
            ref body,
            ref span,
        }) = item
        {
            if let Some(tiled) = try_tile_nest(init, cond, step, body, tile_size, ctr, span) {
                out.push(tiled);
                continue;
            }
        }
        match item {
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                tile_block(&mut b, tile_size, ctr);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
            }) => {
                let mut then_b = match *then_ {
                    Stmt::Block { b, .. } => b,
                    s => Block {
                        items: vec![BlockItem::Stmt(s)],
                        span: span.clone(),
                    },
                };
                tile_block(&mut then_b, tile_size, ctr);
                let else_b = else_.map(|e| -> Box<Stmt> {
                    match *e {
                        Stmt::Block { b, span } => {
                            let mut bb = b;
                            tile_block(&mut bb, tile_size, ctr);
                            Box::new(Stmt::Block { b: bb, span })
                        },
                        s => Box::new(s),
                    }
                });
                out.push(BlockItem::Stmt(Stmt::If {
                    cond,
                    then_: Box::new(Stmt::Block {
                        b: then_b,
                        span: span.clone(),
                    }),
                    else_: else_b,
                    span,
                }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 检测「可安全分块」的计数 for: `for (int ivar = 0; ivar < 常量; ivar++)`。
///
/// 与 `detect_simple_for` 的差别: 本函数**把声明节点与边界/推进表达式节点原样返回**。
/// 分块要重新声明归纳变量并复用它们的类型/字面量形态, 自己造 `Type::Int` 会把
/// `char`/`long`/`unsigned` 循环变量换成另一种宽度; 而 `for (i = 0; ...)` (无声明)
/// 形式里 `i` 声明在外层作用域、循环之后还可能被读, 重新声明会改变它的可见性。
fn tile_detect_counted(
    init: &Option<Box<Stmt>>,
    cond: &Option<Box<Expr>>,
    step: &Option<Box<Expr>>,
) -> Option<(crate::ast::VarDecl, Expr, Expr)> {
    let decl = match init.as_deref()? {
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Decl(Decl::Var(v)) => v.clone(),
            _ => return None,
        },
        _ => return None,
    };
    // 只接受「初始化为常量 0」的计数循环 (与 `init_stmt_var` 同一保守约定)。
    if !matches!(decl.init, Some(Expr::Int { v: 0, .. })) {
        return None;
    }
    // static / _Thread_local / extern / 带 asm 标签的声明不是「每轮重初始化」的循环变量。
    if decl.is_static || decl.is_thread_local || decl.is_extern || decl.asm_label.is_some() {
        return None;
    }
    let bound = match cond.as_deref()? {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            match l.as_ref() {
                Expr::Ident { name, .. } if name.name == decl.name.name => {},
                _ => return None,
            }
            match r.as_ref() {
                e @ Expr::Int { .. } => e.clone(),
                _ => return None,
            }
        },
        _ => return None,
    };
    match step.as_deref()? {
        Expr::PostInc { e, .. } => match e.as_ref() {
            Expr::Ident { name, .. } if name.name == decl.name.name => {},
            _ => return None,
        },
        _ => return None,
    }
    Some((*decl, bound, (*step.as_deref().unwrap()).clone()))
}

/// 该语句是否「就是且只是一个 for 循环」(完美嵌套判据)。
///
/// `for (int i ...) for (int j ...) BODY` 的外层体直接是 `Stmt::For`; 带花括号时是
/// 只含一条语句的 `Stmt::Block`。外层体还包含其它语句时不能分块 —— 那些语句原本
/// 每 `i` 轮只执行一次, 分块后会被块循环重排到不同的轮次里。
fn single_for_stmt(body: &Stmt) -> Option<&Stmt> {
    match body {
        s @ Stmt::For { .. } => Some(s),
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Stmt(s @ Stmt::For { .. }) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// 体内是否存在让「重新声明归纳变量」或「分段后接取得不上的控制流」失去等价性的形态。
///
/// 直接复用 LICM 的穷举名字扫描器 [`scan_stmt`]: 它对 `goto` / `label` / `switch`
/// / 内联汇编 / 无法判定写入目标的左值一律置 `reject_all` (fail-safe), 并给出
/// 「被写名字集合」与「地址逃逸集合」。分块要求:
///   * 体内不写两个归纳变量 (写它就是在改子循环自己的推进变量 —— 原语义里一次
///     内循环里写 `i` 会影响后续所有轮次, 而块形式下它只作当前子循环);
///   * 归纳变量没被取址 (别名可能指向被换掉的那份存储);
///   * 没有出现名字栅栏表达不了的构造。
///   * 体内**绑定到最内层循环**的 `break` 全部被更内层的循环/switch 屏蔽。
///     本 pass 把原来只有一个循环体的 `for (j…)` 拆成「块计数器 `tj` + 子循环 `j`」
///     两层, 未屏蔽的 `break` 原来退出 `j` 循环后直接进下一轮 `i`, 现在却退出子
///     循环后还要把 `tj` 再往上推一段 ⇒ 多跑若干部本不该跑的迭代 (与
///     `unroll_stmt_is_safe` 拦住的那条是同一类静默改变控制流)。`continue` 无需
///     拦住: 它绑定的仍是最内层子循环, 下一轮 `j` 与原序列逐个相同。
fn tile_body_is_safe(body: &Stmt, ivars: &[&str]) -> bool {
    let mut scan = NameScan::default();
    scan_stmt(&mut scan, body, Site::Body);
    if scan.reject_all || scan.poison || scan.gives_up {
        return false;
    }
    // break/continue 的屏蔽关系沿用展开那套同一个行走器 (单一定义处):
    // `break_shielded = false` 意为「目前没有任何循环/switch 能接住 break」。
    if !unroll_stmt_is_safe(body, false, true) {
        return false;
    }
    ivars.iter().all(|v| {
        !scan.written.contains_key(*v)
            && !scan.escaped.contains(*v)
            && !scan.control.contains(*v)
            && !scan.persistent.contains(*v)
            && !scan.volatiles.contains(*v)
    })
}

/// 两层计数循环的分块入口: 命中则返回改写后的语句, 否则 `None` (不动原循环)。
fn try_tile_nest(
    init: &Option<Box<Stmt>>,
    cond: &Option<Box<Expr>>,
    step: &Option<Box<Expr>>,
    body: &Stmt,
    tile_size: usize,
    ctr: &mut u32,
    span: &Span,
) -> Option<BlockItem> {
    if tile_size < 2 {
        return None;
    }
    // 外层条件节点原样透传给 `build_blocked_nest`: 「外层逐字保留」是本 pass 的正确性
    // 地基, 重新拼装条件等于再引入一处类型/形态漂移的站点 (实测把 `obound` 单独当条件
    // 用会得到 `while (7)` —— 外层永不退出)。
    let outer_cond = cond.as_deref().cloned()?;
    let outer = tile_detect_counted(init, cond, step)?;
    let inner_stmt = single_for_stmt(body)?;
    let inner = match inner_stmt {
        Stmt::For {
            init, cond, step, ..
        } => tile_detect_counted(init, cond, step)?,
        _ => return None,
    };
    let inner_body = match inner_stmt {
        Stmt::For { body, .. } => body,
        _ => return None,
    };
    if outer.0.name.name == inner.0.name.name {
        return None;
    }
    let trip = |e: &Expr| -> Option<i128> {
        match e {
            Expr::Int { v, .. } => Some(*v),
            _ => None,
        }
    };
    let ts = tile_size as i128;
    let (n, m) = (trip(&outer.1)?, trip(&inner.1)?);
    // 两个维度至少各要装得下两个块, 否则分块只是白加边界比较。
    if n <= ts || m <= ts {
        return None;
    }
    if !tile_body_is_safe(inner_body, &[outer.0.name.name.as_str(), inner.0.name.name.as_str()]) {
        return None;
    }
    Some(BlockItem::Stmt(build_blocked_nest(
        &outer,
        &inner,
        &outer_cond,
        inner_body,
        tile_size,
        ctr,
        span,
    )))
}

/// 生成保序分段的三层循环 (外层逐字保留 + 一个块计数器 + 一个子循环, 体逐字保留)。
///
/// 所有新建节点的类型/字面量都从**原循环节点** clone 而来 (见
/// [`tile_detect_counted`] 的理由): 块索引 `tj` 复用内层声明的类型与「初始化为 0」
/// 常量节点。
fn build_blocked_nest(
    outer: &(crate::ast::VarDecl, Expr, Expr),
    inner: &(crate::ast::VarDecl, Expr, Expr),
    outer_cond: &Expr,
    inner_body: &Stmt,
    tile_size: usize,
    ctr: &mut u32,
    span: &Span,
) -> Stmt {
    let (odecl, _obound, ostep) = outer;
    let (idecl, ibound, istep) = inner;
    let id = *ctr;
    *ctr += 1;
    let tj_name = format!("__dcc_tile_j{}", id);

    let ident = |name: &str, ty: &Type| Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: ty.clone(),
    };
    // 与原 `ivar = 0` 同一形态的整型字面量 (保留前端算好的类型)。
    let lit = |proto: &crate::ast::VarDecl, v: i128| -> Expr {
        match &proto.init {
            Some(Expr::Int { span: s, ty, .. }) => Expr::Int {
                v,
                span: s.clone(),
                ty: ty.clone(),
            },
            _ => Expr::Int {
                v,
                span: span.clone(),
                ty: Type::Int,
            },
        }
    };
    let bin = |op: BinOp, l: Expr, r: Expr, ty: &Type| Expr::Binop {
        op,
        l: Box::new(l),
        r: Box::new(r),
        span: span.clone(),
        ty: ty.clone(),
    };
    let stmt_for = |decl: crate::ast::VarDecl, cond: Expr, step: Expr, body: Stmt| -> Stmt {
        Stmt::For {
            init: Some(Box::new(Stmt::Block {
                b: Block {
                    items: vec![BlockItem::Decl(Decl::Var(Box::new(decl)))],
                    span: span.clone(),
                },
                span: span.clone(),
            })),
            cond: Some(Box::new(cond)),
            step: Some(Box::new(step)),
            body: Box::new(body),
            span: span.clone(),
        }
    };
    let re_decl = |base: &crate::ast::VarDecl, name: &str, init: Expr| -> crate::ast::VarDecl {
        let mut dv = base.clone();
        dv.name = Ident {
            name: name.to_string().into(),
            span: span.clone(),
        };
        dv.init = Some(init);
        dv
    };
    // `ti = ti + ts`: 前端把复合赋值展成 `l = l op r` 并保留 `op`, 与其他 pass 同一
    // 约定 (只看 `r` 里的算术, `op` 字段不参与求值)。
    let stride_step = |name: &str, proto: &crate::ast::VarDecl| -> Expr {
        Expr::Assign {
            op: BinOp::Add,
            l: Box::new(ident(name, &proto.ty)),
            r: Box::new(bin(
                BinOp::Add,
                ident(name, &proto.ty),
                lit(proto, tile_size as i128),
                &proto.ty,
            )),
            span: span.clone(),
            ty: proto.ty.clone(),
        }
    };
    // 子循环条件: `i < N && i < ti + ts` (右端是块内上界, 左端保证不越总量)。
    // `ts` 字面量取块索引变量自己的类型, 避免 `long i` 与 `char j` 混用时宽度错位。
    let sub_cond = |name: &str, ty: &Type, bound: &Expr, blk: &str, blk_ty: &Type| -> Expr {
        bin(
            BinOp::And,
            bin(BinOp::Lt, ident(name, ty), bound.clone(), ty),
            bin(
                BinOp::Lt,
                ident(name, ty),
                bin(
                    BinOp::Add,
                    ident(blk, blk_ty),
                    Expr::Int {
                        v: tile_size as i128,
                        span: span.clone(),
                        ty: blk_ty.clone(),
                    },
                    blk_ty,
                ),
                ty,
            ),
            ty,
        )
    };

    // `j_loop`: 被分段的内层维。它仍是最内层循环, 体内语句逐字不动。
    let j_loop = stmt_for(
        re_decl(idecl, &idecl.name.name, ident(&tj_name, &idecl.ty)),
        sub_cond(&idecl.name.name, &idecl.ty, ibound, &tj_name, &idecl.ty),
        istep.clone(),
        inner_body.clone(),
    );
    // `tj_loop`: 内层维的块计数器 `for (int tj = 0; tj < M; tj = tj + ts)`。
    let tj_loop = stmt_for(
        re_decl(idecl, &tj_name, lit(idecl, 0)),
        bin(BinOp::Lt, ident(&tj_name, &idecl.ty), ibound.clone(), &idecl.ty),
        stride_step(&tj_name, idecl),
        j_loop,
    );
    // 外层**逐字保留** (同一个声明、同一个条件节点、同一个推进表达式)。这条不重排的
    // 保证就是本 pass 的正确性地基: 外层不动 ⇒ (i, j) 序列与原嵌套逐个相同。
    stmt_for(odecl.clone(), outer_cond.clone(), ostep.clone(), tj_loop)
}

// 自动并行化标注

/// 检测可并行化的 for 循环，并在**该目标能编码它**时插入 `#pragma omp simd` 标注。
///
/// 这条 `asm volatile` 是一个「注释式标注」：没有任何 pass 消费它，x86_64 的汇编器
/// 会静默丢弃（产物里连一行都没有）。但它并非无副作用 —— 它带 `volatile`，会让后续
/// SSA 通道跳过该函数。曾经试过直接删掉插入，`ssa_pipe_reduction` 夹具在 `-O3`
/// 立刻暴露出 `red8_scaled=70`（gcc 是 56）的误编译：也就是说这条标注一直在**掩盖**
/// 某个 SSA 误编译。所以本轮**不动 x86_64 的产物**，只把它按目标能力关掉：
/// 非 x86_64 后端把 `#pragma omp simd` 当未知助记符，直接报 `E0311`
/// （实测 `--target aarch64-linux-gnu -O3` 对任何常量上界循环都编不过）。
/// 掩盖的那个 SSA 缺陷另行立账，不在这里顺手打开。
fn parallelize_block(block: &mut Block, emit_marker: bool) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            }) => {
                if emit_marker && is_parallelizable_for(&init, &cond, &step, &body) {
                    // 插入并行化标注: asm volatile("#pragma omp simd")
                    out.push(BlockItem::Stmt(Stmt::Expr {
                        e: Expr::AsmExpr {
                            data: Box::new(crate::ast::AsmPayload {
                                asm_str: "#pragma omp simd".to_string(),
                                outputs: vec![],
                                output_names: vec![],
                                output_constraints: vec![],
                                inputs: vec![],
                                input_names: vec![],
                                input_constraints: vec![],
                                clobbers: vec![],
                                volatile: true,
                            }),
                            span: span.clone(),
                            ty: Type::Void,
                        },
                        span: span.clone(),
                    }));
                }
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                parallelize_block(&mut b, emit_marker);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 检测 for 循环是否可并行化: 无函数调用、无间接访问、线性归纳变量
fn is_parallelizable_for(
    init: &Option<Box<Stmt>>,
    cond: &Option<Box<Expr>>,
    step: &Option<Box<Expr>>,
    body: &Stmt,
) -> bool {
    // 必须有简单归纳变量
    if detect_simple_for(init, cond, step).is_none() {
        return false;
    }
    // 循环体无函数调用
    !stmt_has_call(body)
}

fn stmt_has_call(s: &Stmt) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_has_call(e),
        Stmt::Block { b, .. } => b.items.iter().any(|i| match i {
            BlockItem::Stmt(s) => stmt_has_call(s),
            _ => false,
        }),
        Stmt::If { then_, else_, .. } => {
            stmt_has_call(then_) || else_.as_ref().is_some_and(|e| stmt_has_call(e))
        },
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            stmt_has_call(body)
        },
        _ => false,
    }
}

fn expr_has_call(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } => true,
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => expr_has_call(l) || expr_has_call(r),
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => expr_has_call(e),
        Expr::Assign { l, r, .. } => expr_has_call(l) || expr_has_call(r),
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_has_call(cond) || expr_has_call(then_) || expr_has_call(else_),
        Expr::Index { arr, idx, .. } => expr_has_call(arr) || expr_has_call(idx),
        _ => false,
    }
}

// 工具函数

fn make_ident(name: &str, span: &Span) -> Expr {
    Expr::Ident {
        name: Ident {
            name: name.into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: int_ty(),
    }
}

fn make_var_decl(name: &str, val: i128, span: &Span) -> Stmt {
    Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: name.into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: val,
                span: span.clone(),
                ty: int_ty(),
            }),
            span: span.clone(),
            ty: int_ty(),
        },
        span: span.clone(),
    }
}

fn int_ty() -> Type {
    Type::Int
}

/// 替换循环体中的索引变量为新的表达式
fn subst_index_var(body: &Stmt, old_var: &str, new_expr: &Expr) -> Box<Stmt> {
    Box::new(subst_stmt(body, old_var, new_expr))
}

fn subst_stmt(s: &Stmt, old: &str, new_e: &Expr) -> Stmt {
    match s {
        Stmt::Expr { e, span } => Stmt::Expr {
            e: subst_expr(e, old, new_e),
            span: span.clone(),
        },
        Stmt::Return { val, span } => Stmt::Return {
            val: val.as_ref().map(|e| subst_expr(e, old, new_e)),
            span: span.clone(),
        },
        Stmt::Block { b, span } => Stmt::Block {
            b: Block {
                items: b
                    .items
                    .iter()
                    .map(|i| match i {
                        BlockItem::Stmt(s) => BlockItem::Stmt(subst_stmt(s, old, new_e)),
                        other => other.clone(),
                    })
                    .collect(),
                span: b.span.clone(),
            },
            span: span.clone(),
        },
        Stmt::If {
            cond,
            then_,
            else_,
            span,
        } => Stmt::If {
            cond: subst_expr(cond, old, new_e),
            then_: Box::new(subst_stmt(then_, old, new_e)),
            else_: else_.as_ref().map(|e| Box::new(subst_stmt(e, old, new_e))),
            span: span.clone(),
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            span,
        } => Stmt::For {
            init: init.as_ref().map(|i| Box::new(subst_stmt(i, old, new_e))),
            cond: cond.as_deref().map(|c| Box::new(subst_expr(c, old, new_e))),
            step: step.as_deref().map(|s| Box::new(subst_expr(s, old, new_e))),
            body: Box::new(subst_stmt(body, old, new_e)),
            span: span.clone(),
        },
        Stmt::While { cond, body, span } => Stmt::While {
            cond: subst_expr(cond, old, new_e),
            body: Box::new(subst_stmt(body, old, new_e)),
            span: span.clone(),
        },
        Stmt::Do { body, cond, span } => Stmt::Do {
            body: Box::new(subst_stmt(body, old, new_e)),
            cond: subst_expr(cond, old, new_e),
            span: span.clone(),
        },
        other => other.clone(),
    }
}

fn subst_expr(e: &Expr, old: &str, new_e: &Expr) -> Expr {
    match e {
        Expr::Ident { name, span, ty } if name.name == old => {
            let mut ne = new_e.clone();
            // 保留原始 span
            match &mut ne {
                Expr::Ident { span: s, .. } => *s = span.clone(),
                Expr::Binop { span: s, .. } => *s = span.clone(),
                _ => {},
            }
            ne
        },
        Expr::Binop { op, l, r, span, ty } => Expr::Binop {
            op: *op,
            l: Box::new(subst_expr(l, old, new_e)),
            r: Box::new(subst_expr(r, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Assign { op, l, r, span, ty } => Expr::Assign {
            op: *op,
            l: Box::new(subst_expr(l, old, new_e)),
            r: Box::new(subst_expr(r, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Index { arr, idx, span, ty } => Expr::Index {
            arr: Box::new(subst_expr(arr, old, new_e)),
            idx: Box::new(subst_expr(idx, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Call {
            callee,
            args,
            span,
            ty,
        } => Expr::Call {
            callee: Box::new(subst_expr(callee, old, new_e)),
            args: args.iter().map(|a| subst_expr(a, old, new_e)).collect(),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Unary {
            op,
            e: inner,
            span,
            ty,
        } => Expr::Unary {
            op: *op,
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Cast { ty, e: inner, span } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
        },
        Expr::Cond {
            cond,
            then_,
            else_,
            span,
            ty,
        } => Expr::Cond {
            cond: Box::new(subst_expr(cond, old, new_e)),
            then_: Box::new(subst_expr(then_, old, new_e)),
            else_: Box::new(subst_expr(else_, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::PostInc { e: inner, span, ty } => Expr::PostInc {
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        other => other.clone(),
    }
}
