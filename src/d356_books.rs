// 🔴 `D356` 册（`src/d356_books.rs`）—— `::`-限定声明符（变量定义的限定名形式
// `int N::y = 1;` / `int V::cnt = 0;`）不要求实体已声明：dcc 修前对未声明的 `int N::y = 1;`
// 静默落一枚凭空符号 `N::y`（零诊断、产出 `.o`），g++ 报
// `'N::y' should have been declared inside 'N'`。根因：`out_of_class_member_from_parts` 的
// 静态数据成员 / 限定全局变量定义支路（`format!("{}::{}", class, name)` → `finish_global_var`）
// 只负责拼名，从不核验实体是否存在。修复只在 sema 的 `CppDecl::GlobalVar` 支路收口一座判据。
// 不增诊断码、不另立符号表。

/// 形状本：一座判据（`require_qualified_var_entity_declared`）唯一存在，且在 `GlobalVar` 支路被调用。
#[test]
fn d356_qualified_var_def_entity_check_is_wired() {
    let p = include_str!("cpp/sema.rs");
    // 判据函数存在。
    assert!(
        p.contains("fn require_qualified_var_entity_declared("),
        "D356: 缺少 require_qualified_var_entity_declared"
    );
    // 在 `GlobalVar` 支路被调用（限定名定义入口）。
    assert!(
        p.contains("self.require_qualified_var_entity_declared(name)?;"),
        "D356: GlobalVar 支路未接上限定名实体存在性核验"
    );
    // 先复用类静态数据成员的既有专用链路（命中即合法），再回退到通用限定名解析核验命名空间成员。
    assert!(
        p.contains("self.static_data_member_def_linkage_name(name).is_some()"),
        "D356: 必须先保留类静态数据成员的既有合法链路"
    );
    assert!(
        p.contains("self.resolve_qualified_syms(&[qual.to_string()], member)"),
        "D356: 命名空间成员须走既有 resolve_qualified_syms 核验存在性"
    );
    // qual 是类但没过 static 判据（非静态成员不能这样定义）同样判非法。
    assert!(
        p.contains("self.class_symbol_named(qual).is_some()"),
        "D356: 类限定但非静态成员的定义必须被拒"
    );
    // 诊断口径与 g++ 同形。
    assert!(
        p.contains("should have been declared inside"),
        "D356: 诊断须为 'should have been declared inside' 口径"
    );
}

/// 上游绿座连坐本：本户只补「实体必须已声明」这一格，既有的合法链路与解析器一枚未碰。
/// 类静态数据成员 (`int V::cnt = 0;`) 仍走 `static_data_member_def_linkage_name`（与
/// 使用侧 `static_data_member_symbol` 同约定）；命名空间成员解析复用 `resolve_qualified_syms`
/// （命名空间 / 类 / 枚作限定符的既有实现）。
#[test]
fn d356_upstream_green_seats_are_untouched() {
    let p = include_str!("cpp/sema.rs");
    // 类静态数据成员的既有专用链路实体仍在。
    assert!(
        p.contains("fn static_data_member_def_linkage_name("),
        "D356 不许摘掉 static_data_member_def_linkage_name（合法类静态成员定义依赖它）"
    );
    // 通用限定名解析器实体仍在（命名空间成员核验依赖它）。
    assert!(
        p.contains("fn resolve_qualified_syms("),
        "D356 不许摘掉 resolve_qualified_syms（命名空间成员核验依赖它）"
    );
    // 调用点在 `compute_linkage_name` 里（合法链路被复用）一枚未动。
    assert!(
        p.contains("if let Some(ln) = self.static_data_member_def_linkage_name(name) {"),
        "D356 不许改动 compute_linkage_name 对合法类静态成员链路的调用"
    );
}

/// 残面本：本户只收口「全局 / 命名空间级、名字带 `::` 的变量定义」这一格。
/// ① 块作用域里的 `int ::y = 1;`（g++ 报 "qualified-id in declaration"）不属于本户——
/// 它是 `LocalVar` 而非 `GlobalVar`，仍由局部声明解析的 `expect_ident` 撞 `::` 失败走
/// OpaqueStmt（已经是一则错误，只是消息不如 g++ 精确），本户不重排局部路径。
/// ② 名字不带 `::` 的普通全局变量一律放行（判据首行 `!name.contains("::")` 直接返回）。
#[test]
fn d356_residual_scope_is_pinned() {
    let p = include_str!("cpp/sema.rs");
    let q = include_str!("cpp/parser.rs");
    // 普通（非限定名）全局变量不受影响：判据首行 early-return。
    assert!(
        p.contains("if !name.contains(\"::\") {") && p.contains("return Ok(());"),
        "D356 残面本：非限定名变量定义必须 early-return 放行"
    );
    // 块作用域限定声明符仍由局部声明解析的 `expect_ident` 截住（本户不碰局部路径）。
    assert!(
        q.contains("let name = self.expect_ident()?;"),
        "D356 残面本：局部变量声明解析的 expect_ident 路径一枚未动（块作用域 :: 限定仍走 OpaqueStmt）"
    );
}
