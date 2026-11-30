// ⚪ `D543` 的 C++ 侧册（`src/d543_cxx_books.rs`，2026-11-08）。
// 本户只有一座判据：`build_expr` 的内建二元运算落点把 [expr.add]/4.2 的
// `i + p` 规范成 `p + i`，结果类型与指针缩放都复用既有真源，不另立一份。

/// 形状本：两枚 swap（操作数 id / 类型）恰好一处；判据只在 `BinaryOp::Add`
/// 且「左整型、右指针/数组」时开；[ptr.sub]/1 的 Sub 臂不许被摘。
#[test]
fn d543_cxx_one_seat_normalize_add_order() {
    let s = include_str!("cpp/sema.rs");
    assert_eq!(
        s.matches("std::mem::swap(&mut lhs_id, &mut rhs_id);")
            .count(),
        1,
        "D543(C++) 操作数换序座位不唯一"
    );
    assert_eq!(
        s.matches("std::mem::swap(&mut lhs_ty, &mut rhs_ty);")
            .count(),
        1,
        "D543(C++) 类型换序座位不唯一"
    );
    assert_eq!(
        s.matches("if matches!(bin_op, BinaryOp::Add)").count(),
        1,
        "D543(C++) 只补 Add 一格"
    );
    assert!(s.contains("D543（C++ 侧）[expr.add]/4.2"), "D543(C++) 判据注释在");
    assert!(
        s.contains("[ptr.sub]/1: 两枚**对象指针**相减"),
        "D543(C++) 不许摘掉 🟢 D478 的指针相减结果类型臂"
    );
    assert!(s.contains("fn is_int_like_ty("), "D543(C++) 复用既有整型判据");
}

/// 残面本：本户只管 `i + p`。`p + i` 的兜底、`p - q` 的 `ptrdiff_t` 记账、
/// 复合赋值与下标各自仍走原有分支；`nullptr + 1` 等形由 `nullptr_binop_rejection`
/// 负责，不在本户改动范围。
#[test]
fn d543_cxx_residual_scope_is_pinned() {
    let s = include_str!("cpp/sema.rs");
    assert!(s.contains("CxxType::integer(IntKind::Long)"), "p - q 的 ptrdiff_t 记账仍在");
    assert!(s.contains("fn nullptr_binop_rejection("), "nullptr 二元运算硬拒仍在");
    assert!(s.contains("HirExprKind::CompoundAssign"), "复合赋值独立分支仍在");
}
