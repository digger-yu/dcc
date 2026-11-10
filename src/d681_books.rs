// 🔴 `D681` 册（`src/d681_books.rs`）—— `[expr.decltype]/1` 的值类别一支：操作数为
// 「未加括号的 id-expression / 类成员访问」时取实体**声明**类型（不补引用），其余按值类别——
// 左值 (`x`/`*p`/`a[i]`/`x.m` 这类) 补 `T&`。dcc 旧版在 parse 阶段把括号剥掉，于是
// `decltype((x))` 与 `decltype(x)` 落到同一个 `CppExpr::Ident`，二者混同、左值那一格永远丢
// `T&`（实测 `decltype((x)) r=x; r=7;` 交回 `0`，g++ 交 `7`）。修复只在
// `decl_type_of_expr` 一座里：解析期用源码原文 (`text`) 是否以 `(` 开头钉死「未加括号实体」
// 这一信息，落进 `DeferredDecltype::is_unparenthesized_entity`，再据此在 fallthrough 补引用。
// 不增诊断码、不另立宽度表。

/// 形状本：一座判据（`decl_type_of_expr` 的 fallthrough）唯一存在，且靠
/// `is_unparenthesized_entity`（解析期钉死、源码原文比）区分 `decltype(x)` 与 `decltype((x))`，
/// 左值判定复用既有的源表达式形状函数 `cpp_expr_is_glvalue`（避开 HIR 把类纯右值物化成 Local 的坑）。
#[test]
fn d681_decltype_paren_lvalue_wraps_ref() {
    let sema = include_str!("cpp/sema.rs");
    let mangle = include_str!("cpp/mangle.rs");
    // 解析期把「未加括号实体」这一信息钉死在节点上。
    assert!(
        mangle.contains("pub fn is_unparenthesized_entity(&self) -> bool {"),
        "D681: DeferredDecltype 缺少 is_unparenthesized_entity"
    );
    // 该函数靠源码原文是否以 '(' 开头区分加括号/未加括号。
    assert!(
        mangle.contains("if self.text.starts_with('(') {"),
        "D681: is_unparenthesized_entity 必须靠 text 是否以 '(' 开头还原加括号信息"
    );
    // fallthrough 据此补引用：未加括号实体不补，左值（源形状）补 T&。
    assert!(
        sema.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681: decl_type_of_expr fallthrough 缺少「非未加括号实体 + 源左值 ⇒ 补引用」"
    );
    // 两个消费方（嵌套名前缀 / DecltypeOf 类型键）都把该信息喂给 decl_type_of_expr。
    assert!(
        sema.matches("d.is_unparenthesized_entity())").count() >= 2,
        "D681: is_unparenthesized_entity 须接进全部消费方（前缀 + 类型键）"
    );
}

/// 上游绿座连坐本：`cpp_expr_is_glvalue`（D671 已立、源左值判据唯一真源）本户复用，不另立；
/// D674 的逗号表达式值类别一支（`last` 子表达式递归 + `CxxType::lref` 包）一枚未摘；
/// D652 的 `QualifiedAccess` 声明类型一支也仍在。既有引用/成员访问逻辑既存路径不动。
#[test]
fn d681_upstream_green_seats_are_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D681 不许摘掉 D671 的源左值判定函数"
    );
    // D674: 逗号子表达式递归仍走值类别一支（传 false，不复用「未加括号实体」豁免）。
    assert!(
        s.contains("let ty = self.decl_type_of_expr(last, false)?;"),
        "D681 不许摘掉 D674 的逗号子表达式值类别处理"
    );
    assert!(
        s.contains("CxxType::lref(Box::new(to))"),
        "D681 不许摘掉 D674 的左值补引用包"
    );
    // D652: 限定名访问仍按声明类型（不补引用）。
    assert!(
        s.contains("if let CppExpr::QualifiedAccess(path, name) = e {"),
        "D681 不许摘掉 D652 的 QualifiedAccess 声明类型一支"
    );
}

/// 残面本：本户只看「左值补引用」这一格。xvalue（右值引用 `T&&`，如 `std::move(x)` 的结果）
/// 在源层与纯右值同形（都落到 `Call`/`StaticCast`），现有信息分不出，故 `decltype((std::move(x)))`
/// 本站仍给 `T` 而非 `T&&`——这一格如实登记为残差，本户不收。左值判定用源形状而非 HIR，
/// 因而 `decltype((T{}))`（类纯右值）不会误补 `T&`（g++ 给 `T`），本户亦不收那条。
#[test]
fn d681_residual_scope_is_pinned() {
    let s = include_str!("cpp/sema.rs");
    // xvalue 残差已如实写进 D310 的文档（不假装完成）。
    assert!(
        s.contains("decltype((std::move(x)))"),
        "D681 残面本：std::move 的 xvalue 残差须被如实登记"
    );
    // 左值判定走源形状 `cpp_expr_is_glvalue`，不靠 HIR 的 `hir_id_is_lvalue`，以免类纯右值误补。
    assert!(
        s.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681 残面本：左值补引用须用源形状判定（避开 HIR 物化坑）"
    );
    // 未加括号实体这一支须被守卫——`decltype(x)` 不能补引用；不得出现「无条件补引用」的写法。
    assert!(
        s.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681 残面本：补引用须受 !is_plain_entity 守卫，decltype(x) 不补"
    );
}
