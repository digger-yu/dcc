// 🔴 `D654` 册（`src/d654_books.rs`）—— 与 🔴 `D681` 同一座 bug 的**重复登记**：
// `decltype((x))` 少加一层引用——括号包住的左值被折成「声明类型」，别名变量建成了独立对象
// （`decltype((x)) r = x; r = 7;` 本应改到 `x` 的同一枚对象，dcc 旧版交 `0`）。根因与 `D681`
// 完全相同：parse 阶段把外层括号剥掉，`decltype((x))` 与 `decltype(x)` 落到同一 `CppExpr::Ident`，
// 于是 `[expr.decltype]/1` 值类别一支（左值补 `T&`）对「未加括号实体」与「加括号实体」分不清。
// 因此本户**不另立 fix**，直接复用 `D681` 同一座座位（`decl_type_of_expr` 的 fallthrough
// 引用支 + 解析期 `DeferredDecltype::is_unparenthesized_entity` 钉死「未加括号实体」）。
// 本册只作**审计追踪**：钉死这同一座 seat 仍在，去掉它则 D654 与 D681 同时回退。不增诊断码、不另立宽度表。

/// 形状本：D654 的触发形态（`decltype((x))` 左值补引用）由 `D681` 同一座座位收口。
/// 钉死「未加括号实体」由解析期 `is_unparenthesized_entity` 还原，并据此在 `decl_type_of_expr`
/// fallthrough 补引用——这两个钉点任一丢失，D654 与 D681 同时失效。
#[test]
fn d654_shares_d681_reference_seat() {
    let sema = include_str!("cpp/sema.rs");
    let mangle = include_str!("cpp/mangle.rs");
    // 解析期把「未加括号实体」这一信息钉死在节点上（D681 同一座）。
    assert!(
        mangle.contains("pub fn is_unparenthesized_entity(&self) -> bool {"),
        "D654: 与 D681 共享的 is_unparenthesized_entity 不得被摘（摘则 D654 回退）"
    );
    // 该函数靠源码原文是否以 '(' 开头区分加括号/未加括号（D681 同一座）。
    assert!(
        mangle.contains("if self.text.starts_with('(') {"),
        "D654: is_unparenthesized_entity 必须靠 text 是否以 '(' 开头还原加括号信息"
    );
    // fallthrough 据此补引用：未加括号实体不补，左值（源形状）补 T&（D681 同一座）。
    // 这正是 D654 的「括号左值被折成声明类型」根因的反向钉点。
    assert!(
        sema.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D654: 与 D681 共享的 decl_type_of_expr fallthrough 引用支不得被摘（摘则 D654 回退）"
    );
    // 两个消费方（嵌套名前缀 / DecltypeOf 类型键）都把该信息喂给 decl_type_of_expr。
    assert!(
        sema.matches("d.is_unparenthesized_entity())").count() >= 2,
        "D654: is_unparenthesized_entity 须接进全部消费方（前缀 + 类型键）"
    );
}

/// 上游绿座连坐本：D654 与 D681 共用同一组真源，本户钉死它们一枚未摘。
/// `cpp_expr_is_glvalue`（D671 源左值判据唯一真源）被复用、不另立；D674 的逗号表达式值类别
/// 一支（`last` 子表达式递归 + `CxxType::lref` 包）一枚未摘；D652 的 `QualifiedAccess` 声明类型
/// 一支也仍在。既有引用/成员访问逻辑既存路径不动。
#[test]
fn d654_upstream_green_seats_are_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D654 不许摘掉 D671 的源左值判定函数"
    );
    // D674: 逗号子表达式递归仍走值类别一支（传 false，不复用「未加括号实体」豁免）。
    assert!(
        s.contains("let ty = self.decl_type_of_expr(last, false)?;"),
        "D654 不许摘掉 D674 的逗号子表达式值类别处理"
    );
    assert!(
        s.contains("CxxType::lref(Box::new(to))"),
        "D654 不许摘掉 D674 的左值补引用包"
    );
    // D652: 限定名访问仍按声明类型（不补引用）。
    assert!(
        s.contains("if let CppExpr::QualifiedAccess(path, name) = e {"),
        "D654 不许摘掉 D652 的 QualifiedAccess 声明类型一支"
    );
}
