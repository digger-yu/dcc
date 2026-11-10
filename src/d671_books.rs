// 🔴 `D671` 册（`src/d671_books.rs`）—— 返回类型写成右值引用 `T&&` 时，`return` 的绑定不问
// 「交出去的是不是左值」：dcc 旧版把左值 x 静默绑到 `T&&` 写出产物，g++ 交
// "cannot bind rvalue reference of type 'T&&' to lvalue of type 'T'"。修复只在 return 语句一座里
// 加「返回类型是 RValueRef 且返回表达式是源左值 ⇒ 拒」，不增诊断码、不另立宽度表。

/// 形状本：一座判据（`build_stmt` 的 Return 臂里 `RValueRef` + 源左值判定）唯一存在，且判定靠
/// `cpp_expr_is_glvalue`（源表达式左值性，避开 HIR 把类纯右值物化成 Local 的坑）。
#[test]
fn d671_rvalue_ref_return_rejects_lvalue() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("if let Some(CxxType::RValueRef { to, .. }) = &fn_ret_ty {"),
        "D671: return 臂里 '返回类型是 RValueRef' 判据缺失"
    );
    assert!(
        s.contains("if Self::cpp_expr_is_glvalue(e) {"),
        "D671: return 臂里 '源表达式是左值' 判据缺失"
    );
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D671: 源左值判定辅助函数缺失"
    );
    // xvalue 形态（cast 成 T&& / std::move）必须**不在**判据枚举里，否则会误伤合法返回；
    // 而真正的左值形态 `*p` 须在枚举里。
    assert!(
        s.contains("CppExpr::UnaryOp(UnaryOpKind::Deref, _)"),
        "D671: 判据枚举须含 '*p' 左值"
    );
    assert!(
        s.contains("CppExpr::BinOp(BinOpKind::Index, ..)"),
        "D671: 判据枚举须含 'a[i]' 左值"
    );
}

/// 上游绿座连坐本：`coerce_scalar_dest` 的 return 强制路线保留；`T&` / `const T&` 返回仍合法
/// （只钉 RValueRef 这一支，不波及左值引用），既有引用绑定逻辑一枚未摘。
#[test]
fn d671_upstream_green_seats_are_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("coerce_scalar_dest(id, &tgt, \"return\")"),
        "D671 不许摘掉 return 的 coerce_scalar_dest 路线"
    );
    // RValueRef 判据只在 return 臂这一处（不泛化到赋值/形参绑定——那是别的红线）。
    assert_eq!(
        s.matches("if Self::cpp_expr_is_glvalue(e) {").count(),
        1,
        "D671: 源左值判据只许在 return 臂出现一次"
    );
}

/// 残面本：本户只看「返回表达式是源左值」这一格。`return g();` 且 `g` 返回 `T&`（函数调用结果是
/// 左值引用）那种左值，源表达式是 `Call` 不在枚举里，本户不收——那条属于「调用返回左值引用的
/// 整体左值性」红线，留给别处。类型侧（RValueRef 已是 g++ 交 'cannot bind' 的那一枚）无误伤。
#[test]
fn d671_residual_scope_is_pinned() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D671 残面本：源左值判定函数须存在"
    );
    // 判据只针对 RValueRef：说明写明了「只钉 RValueRef 这一支」，故同一函数里不应出现
    // 对 LValueRef 返回做同类左值拒绝的代码（那会误伤合法的 T& 返回）。
    assert!(
        !s.contains("if let Some(CxxType::LValueRef { .. }) = &fn_ret_ty {"),
        "D671: 不许把同类左值拒绝泛化到 LValueRef 返回（T& 返回仍合法）"
    );
}
