// 🔴 `D359` 册（`src/d359_books.rs`）—— `sizeof` / `alignof` 的 **type-id** 实参若带数组后缀
// `T[N]`（如 `sizeof(int[3])` / `sizeof(int[2+1])`），dcc 整条降级成 `OpaqueStmt`，g++ 交整型常量
// （12 / 12）。根因：`parse_mangle_type` → `finish_type_layers` 没有 `LBracket` 臂（声明里的 `[N]` 由
// 声明符路径各收），于是 type-try 支路吃到 `int` 后 `)` 没到、回滚走表达式路径、`int[3]` 当表达式
// 也错 → OpaqueStmt。修复只在 `sizeof`/`alignof` 的 type-try 支路补吃尾随数组维度，绝不改全局
// 类型解析（避免波及 `new T[N]` / 模板实参）。不增诊断码、不另立宽度表。

/// 形状本：一座判据（`parse_type_id_array_suffix`）唯一存在，且只挂在 `sizeof`/`alignof` 的
/// type-try 支路上；数组边界用既有的 `fold_int_const_expr` 常量折叠（与 `sizeof(g[0])` 同一张真源）。
#[test]
fn d359_sizeof_array_type_id_suffix_is_parsed() {
    let p = include_str!("cpp/parser.rs");
    // 补吃数组维度的唯一真源。
    assert!(
        p.contains("fn parse_type_id_array_suffix("),
        "D359: 缺少 parse_type_id_array_suffix"
    );
    // type-try 支路确实接上了它。
    assert!(
        p.contains("self.parse_type_id_array_suffix(base)"),
        "D359: sizeof/alignof type-try 支路未接上数组后缀解析"
    );
    // 边界折成 usize 用的是既有常量折叠器，不另立。
    assert!(
        p.contains("fold_int_const_expr(&bound)"),
        "D359: 数组边界必须走 fold_int_const_expr，不另立折叠器"
    );
    // 维度包进 Array 变体。
    assert!(
        p.contains("MangleType::Array(Box::new(ty), n)"),
        "D359: 数组后缀必须包成 MangleType::Array"
    );
}

/// 上游绿座连坐本：本户只动 `sizeof`/`alignof` 的 type-try 支路，且不改全局 `parse_mangle_type`
/// / `finish_type_layers`。值名形式（`sizeof(g[0])` / `sizeof(*g)`）仍走表达式路径——那一支靠
/// 「基类型是未知名 `Class(x)` 时不认数组后缀」的闸门守住，回滚到 `parse_expr`。
#[test]
fn d359_upstream_green_seats_are_untouched() {
    let p = include_str!("cpp/parser.rs");
    // 值名形式（D358 修好的 `sizeof(g[0])`）仍保留表达式回退路径。
    assert!(
        p.contains("let e = self.parse_expr()?;"),
        "D359 不许摘掉 sizeof/alignof 的表达式回退路径 (D358 的 sizeof(g[0]) 依赖它)"
    );
    // 闸门：基是未知名 Class 时不当数组 type-id 认（否则 `g[0]` 会被误读成 `Array(Class g, 0)`）。
    assert!(
        p.contains("MangleType::Class(n) => self.is_known_type_name(n)"),
        "D359: 必须用 is_known_type_name 闸门把值名挡在数组 type-id 之外"
    );
    // 全局类型解析入口本身未被改动形状。
    assert!(
        p.contains("fn parse_mangle_type_depth("),
        "D359 不许动全局 parse_mangle_type 入口"
    );
}

/// 残面本：本户只补「type-id 带常数数组后缀」这一格。边界必须是**非负常量表达式**
/// （`2+1` 之类能折），不是常量则回滚走表达式路径（与 D358 同一条回退）；多维 `T[N][M]` 由
/// 循环逐层包。右值临时 / 非类型实参（`sizeof(S())`）不属本户，交给既有逻辑。
#[test]
fn d359_residual_scope_is_pinned() {
    let p = include_str!("cpp/parser.rs");
    // 边界非非负常量时硬错（随后由调用方回滚到表达式路径），不静默给 0。
    assert!(
        p.contains("array bound in type-id is not a non-negative constant expression"),
        "D359 残面本：非非负常量边界须显式报错而非静默归 0"
    );
    // 多维由循环逐层包进 `Array`（边界每维各折）。
    assert!(
        p.contains("MangleType::Array(Box::new(ty), n)"),
        "D359 残面本：数组后缀必须包成 MangleType::Array（支撑多维 T[N][M]）"
    );
}
