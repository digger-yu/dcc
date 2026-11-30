// 🔴 `D682` 册（`src/d682_books.rs`）—— `sizeof` / `alignof` 落到「引用类型的表达式」上
// 时按 [expr.sizeof]/1、[expr.alignof]/2 取**被引用类型**的大小/对齐（g++：`int& r;
// sizeof(r)` 得 4 而非引用本身的 8）。修复只在解析实参→类型的一座里剥一层引用，不增诊断码、
// 不另立宽度表。逐字读数只在命令行腿里钉（见 `scripts/...` 的 C++ native 探针）。

/// 形状本：一座判据（`ty_of_unary_type_operand` 里剥引用层），且只剥一层；类型形
/// `sizeof(int&)` 经 [`Sema::fold_sizeof_type`] → `size_of_cxx_type` 早已正确，不在本户动。
#[test]
fn d682_one_seat_strip_single_reference_layer() {
    let s = include_str!("cpp/sema.rs");
    // D682 判据注释唯一存在，且就在这座实参→类型函数里。
    assert!(s.contains("D682: [expr.sizeof]/1 + [expr.alignof]/2"), "D682 判据座注释缺失");
    // 剥引用的那一支：`let referenced = match &sym.ty {` 唯一一处，且产出 `(**to).clone()`。
    assert_eq!(
        s.matches("let referenced = match &sym.ty {").count(),
        1,
        "D682 剥引用座位不唯一"
    );
    assert_eq!(
        s.matches(
            "CxxType::LValueRef { to, .. } | CxxType::RValueRef { to, .. } => (**to).clone(),"
        )
        .count(),
        3,
        "D682 剥引用臂计数漂移（既有两处 + 本户一处）"
    );
}

/// 上游绿座连坐本：`ty_of_unary_type_operand` 里 D65/D66 的字符串字面量原位保住数组类型、
/// `elem_of` 的数组/指针取元素分支一枚不少；[expr.sizeof]/1 的类型形路径不受本户改动。
#[test]
fn d682_upstream_green_seats_are_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("crate::cpp::parser::string_lit_parts(e)"),
        "D682 不许摘掉 D65/D66 字符串字面量分支"
    );
    assert!(
        s.contains("D65/D66 [expr.sizeof]/1 + [expr.unary.op]"),
        "D682 不许摘掉 D65/D66 注释"
    );
    assert!(
        s.contains("CxxType::Array { to: inner, .. } | CxxType::Pointer { to: inner, .. } => {"),
        "D682 不许摘掉 elem_of 的数组/指针取元素分支"
    );
    assert!(s.contains("fn fold_sizeof_type("), "D682 不许摘掉类型形 sizeof 路径");
    assert!(s.contains("fn fold_sizeof_expr("), "D682 不许摘掉表达式形 sizeof 路径");
}

/// 残面本：D682 只改「表达式实参是引用」这一格。引用本身尺寸（运行期 codegen 的引用落地、
/// 引用作形参/返回等）与 `[expr.sizeof]/1` 类型形（已由 `size_of_cxx_type` 处理）不在本户范围。
#[test]
fn d682_residual_scope_is_pinned() {
    let s = include_str!("cpp/sema.rs");
    // 类型形走既有真源：`size_of_cxx_type` 仍认引用（本户未动它）。
    assert!(
        s.contains("fn size_of_cxx_with_layout("),
        "D682 不许摘掉 size_of_cxx_with_layout 闸门"
    );
    assert!(
        s.contains("fn align_of_cxx_with_layout("),
        "D682 不许摘掉 align_of_cxx_with_layout 闸门"
    );
}
