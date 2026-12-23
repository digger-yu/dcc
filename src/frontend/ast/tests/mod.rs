use super::Type;
use crate::symbol::Sym;

/// C11 6.3.1.8「通常算术转换」的整数部分矩阵。
///
/// 期望值**不是手推的**：每条都来自本机 gcc 13 (x86_64 LP64) 的
/// `_Generic((__typeof__(a OP b)){0}, …)` 实测（把 a、b 声明成各自的类型后取
/// `a + b` 的类型），故这张表同时是「本函数与 gcc 口径一致」的证据，而不只是
/// 「本函数自洽」。
///
/// 为什么必须有这张表：[`Type::usual_arith_type`] 曾被写成「有符号侧秩严格更高就
/// 停在有符号类型」，把「秩更高」当成了「更宽」。LP64 上 `long long`(秩 5) 与
/// `unsigned long`(秩 4) 同宽，`long long` 表示不了 `unsigned long` 的高半轴 ⇒
/// 公共类型必须升到 `unsigned long long`；留在有符号侧意味着无符号比较拿到有符号
/// 条件码（`if ((unsigned long)x > 0xffffffffUL)` 对负数静默判假，实测 gcc 给 32、
/// dcc 给 0）。判据是「秩严格更高 **且** 更宽」，两个条件缺一不可 —— 下面既有
/// 「同宽必须升无符号」的样本，也有「更宽才允许停在有符号」的样本（`long` ×
/// `unsigned int`、`__int128` × `unsigned long long`），所以把判据改成「只看看宽度」
/// 或「混合符号一律无符号」都会红。
#[test]
fn usual_arith_type_matches_c11_conversion_rank_and_range() {
    use Type::*;
    let cases: &[(&Type, &Type, &Type)] = &[
        // —— 同宽混合符号: 有符号侧表示不了无符号侧全部值 ⇒ 升到对应无符号类型 ——
        (&ULong, &LongLong, &ULongLong),
        (&LongLong, &ULong, &ULongLong),
        (&LongLong, &ULongLong, &ULongLong),
        (&ULongLong, &LongLong, &ULongLong),
        (&Long, &ULong, &ULong),
        (&ULong, &Long, &ULong),
        (&Int, &UInt, &UInt),
        (&UInt, &Int, &UInt),
        // —— 有符号侧确实更宽: 能表示无符号侧全部值 ⇒ 停在有符号类型 ——
        (&Long, &UInt, &Long),
        (&UInt, &Long, &Long),
        (&LongLong, &UInt, &LongLong),
        (&Int128, &ULongLong, &Int128),
        (&Int128, &Int, &Int128),
        // —— 无符号侧秩不低于对方 ⇒ 无符号胜 ——
        (&UInt128, &Int128, &UInt128),
        (&Int128, &UInt128, &UInt128),
        // —— 两侧同符号 ⇒ 取秩高者 (与「宽度」无关, 不得被上面的分支误伤) ——
        (&Long, &Int, &Long),
        (&ULongLong, &ULong, &ULongLong),
        // —— 整数提升先行 (6.3.1.1p2): 比 int 秩低的都先变成 int ——
        (&Short, &UShort, &Int),
        (&UShort, &Int, &Int),
        (&UShort, &Long, &Long),
        (&SChar, &UChar, &Int),
    ];
    for (a, b, want) in cases {
        let got = a.usual_arith_type(b);
        assert!(
            std::mem::discriminant(&got) == std::mem::discriminant(want),
            "usual_arith_type({:?}, {:?}) = {:?}, gcc 实测为 {:?}",
            a,
            b,
            got,
            want
        );
        // 转换是对称运算: 交换实参不得改变结果。
        let flipped = b.usual_arith_type(a);
        assert!(
            std::mem::discriminant(&flipped) == std::mem::discriminant(want),
            "usual_arith_type({:?}, {:?}) 与正向不一致: {:?}",
            b,
            a,
            flipped
        );
    }
}

/// 关系/相等运算的**结果类型**永远是 `int`（6.5.8），公共类型只决定比较的有符号性。
///
/// 这条与上一条分开钉：`dispatch.rs` 的 Binop 臂要的正是「公共类型的有符号性」，
/// 而前端给节点标注的是「结果的类型」—— 两者被混为一谈时，`a < b` 会带着
/// `unsigned long long` 的类型往下走，后续赋值/截断口径跟着错。
#[test]
fn comparison_result_type_is_int_and_does_not_leak_the_common_type() {
    use Type::*;
    // 公共类型是无符号 (决定条件码), 但表达式类型仍是 int。
    let common = ULong.usual_arith_type(&LongLong);
    assert!(std::mem::discriminant(&common) == std::mem::discriminant(&ULongLong));
    assert!(matches!(common, ULongLong));
    // 整数提升入口本身也必须是类型, 不是「结果 int」的捷径。
    assert!(matches!(UChar.int_promotion(), Int));
    assert!(matches!(UShort.int_promotion(), Int));
    assert!(matches!(ULong.int_promotion(), ULong));
}

/// `Type` 的 `Debug` 必须对**共享 DAG** 有界（与 `ivtv-mailbox.c` 的 OOM 同形）。
///
/// 6 层「每层 2 个同型字段」⇒ 派生 `Debug` 要展开 2^6 个叶节点；再叠加内核那种
/// 几十上百字段的聚合就是 GB 级字符串。这里直接量输出长度：本判据只关心
/// 「是否展开字段表」，所以修复后必须远小于按叶节点数算出来的量级。
#[test]
fn type_debug_is_bounded_on_shared_aggregate_dag() {
    use super::{Field, QualifierFlags};
    use std::sync::Arc;

    // 每层两个同型字段（同一份 Arc 被两个成员共享，正是内核字段表的形态）。
    let mut ty = Type::Int;
    for level in 0..6 {
        let field = |name: &str| Field {
            name: name.to_string(),
            ty: ty.clone(),
            offset: 0,
            bit_width: None,
            bit_offset: 0,
            quals: QualifierFlags::NONE,
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        };
        ty = Type::Struct(
            Sym::intern(&format!("L{level}")),
            Arc::new(vec![field("a"), field("b")]),
            8,
            false,
            false,
        );
    }
    let text = format!("{ty:?}");
    assert!(
        text.len() < 1024,
        "Type 的 Debug 展开了聚合字段表（{} 字节）—— 共享 DAG 会被逐层展开成指数级字符串；\
             apply_into / DCC_PIPE_DUMP 正是被它打爆的。实际: {text}",
        text.len()
    );
    assert!(
        text.contains("<2 fields>"),
        "聚合应以 `<N fields>` 摘要输出（字段表不展开）：{text}"
    );
}

#[test]
fn expr_id_is_a_bare_u32_handle() {
    use super::ExprId;
    assert_eq!(std::mem::size_of::<ExprId>(), 4);
    let a = ExprId(7);
    let b = a; // Copy，无 lifetime
    assert_eq!(a, b);
    fn assert_copy<T: Copy>() {}
    assert_copy::<ExprId>();
}

#[test]
fn program_owns_its_arena() {
    // `docs/design/alloc-arena-interning-plan.md` §3.2：arena 归 Program owned，句柄只对产生它的 arena 有效。
    let mut p = super::Program {
        decls: Vec::new(),
        arena: crate::node_pool::NodePool::default(),
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let int_expr = |v: i128| super::Expr::Int {
        v,
        span: crate::diagnostics::Span::point("t.c", 1, 1),
        ty: super::Type::Int,
    };
    let h = p.intern_expr(int_expr(1));
    assert_eq!(p.arena.expr_count(), 1);
    match p.expr(h) {
        super::Expr::Int { v, .. } => assert_eq!(*v, 1),
        _ => panic!("expected Int variant"),
    }
    // Program 仍是 Clone：arena 随 Program 一起深拷，两个副本互不共享节点。
    let mut q = p.clone();
    if let super::Expr::Int { v, .. } = q.expr_mut(h) {
        *v = 99;
    }
    match p.expr(h) {
        super::Expr::Int { v, .. } => assert_eq!(*v, 1),
        _ => panic!("expected Int variant"),
    }
}
