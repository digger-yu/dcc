use super::*;
use crate::ast::{ArraySize, Type};
use crate::diagnostics::Span;
use std::sync::Arc;

fn int(v: i128) -> Expr {
    Expr::Int {
        v,
        span: Span::point("test.c", 1, 1),
        ty: Type::Int128,
    }
}

fn bin(op: BinOp, l: i128, r: i128) -> Expr {
    Expr::Binop {
        op,
        l: Box::new(int(l)),
        r: Box::new(int(r)),
        span: Span::point("test.c", 1, 1),
        ty: Type::Int128,
    }
}

#[test]
fn evaluates_full_width_mul_div_mod() {
    assert_eq!(eval(&bin(BinOp::Mul, 1i128 << 80, 17)), Ok((1i128 << 80) * 17));
    assert_eq!(eval(&bin(BinOp::Div, (1i128 << 100) + 9, 3)), Ok(((1i128 << 100) + 9) / 3));
    assert_eq!(eval(&bin(BinOp::Mod, (1i128 << 100) + 9, 7)), Ok(((1i128 << 100) + 9) % 7));
}

#[test]
fn division_by_zero_is_not_zero() {
    assert_eq!(eval(&bin(BinOp::Div, 4, 0)), Err(ConstEvalError::DivisionByZero));
}

#[test]
fn object_size_of_local_int() {
    let x = Expr::Ident {
        name: crate::ast::Ident {
            name: "x".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    let addr = Expr::AddrOf {
        e: Box::new(x),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Int.into())),
    };
    assert_eq!(object_size(&addr, 0), Some(4));
}

#[test]
fn object_size_array_mode1() {
    let buf = Expr::Ident {
        name: crate::ast::Ident {
            name: "buf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(16)),
    };
    assert_eq!(object_size(&buf, 0), Some(16));
    // 数组退化到 `&buf[0]` 后，最近包围子对象仍是数组本身（gcc 实测 mode 1 = 16），
    // 不是元素大小 1。
    assert_eq!(object_size(&buf, 1), Some(16));
}

#[test]
fn object_size_incomplete_array_is_unknown() {
    // `extern char ext[];`：不完整数组的大小未知。mode 0/1 → (size_t)-1，
    // mode 2/3 → 0（gcc 13 实测）。
    let ext = Expr::Ident {
        name: crate::ast::Ident {
            name: "ext".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(0)),
    };
    assert_eq!(object_size(&ext, 0), None);
    assert_eq!(object_size_value(&ext, 0), u64::MAX as i128);
    assert_eq!(object_size_value(&ext, 1), u64::MAX as i128);
    assert_eq!(object_size_value(&ext, 2), 0);
    assert_eq!(object_size_value(&ext, 3), 0);
}

#[test]
fn object_size_pointer_array_element_is_unknown() {
    // `char *xbuf[8];` 的 `xbuf[0]` 求值得到指针值，所指对象大小未知：
    // gcc 13 对 mode 0/1 答 `(size_t)-1`，mode 2/3 答 0。旧实现按数组扣减
    // 答成 64，内核 FORTIFY 因此把 `memcpy(xbuf[0], m, 128)` 判成越界。
    let xbuf = Expr::Ident {
        name: crate::ast::Ident {
            name: "xbuf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(
            TyBox::new(Type::Ptr(TyBox::new(Type::Char.into())).into()),
            ArraySize::Const(8),
        ),
    };
    let elem = Expr::Index {
        arr: Box::new(xbuf.clone()),
        idx: Box::new(int(0)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Char.into())),
    };
    for mode in 0..4 {
        assert_eq!(object_size(&elem, mode), None, "mode {mode}");
    }
    assert_eq!(object_size_value(&elem, 0), u64::MAX as i128);
    assert_eq!(object_size_value(&elem, 2), 0);
    // 数组本身仍是 8 * 8 = 64；`&xbuf[0]` 的那个指针对象就在数组里，也答 64。
    assert_eq!(object_size(&xbuf, 0), Some(64));
    let addr = Expr::AddrOf {
        e: Box::new(elem),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Ptr(TyBox::new(Type::Char.into())).into())),
    };
    assert_eq!(object_size(&addr, 0), Some(64));
}

#[test]
fn object_size_flexible_array_member_is_unknown() {
    // struct flex { int n; char buf[]; };
    let fields = Arc::new(vec![
        crate::ast::Field {
            name: "n".into(),
            ty: Type::Int,
            offset: 0,
            bit_width: None,
            bit_offset: 0,
            quals: Default::default(),
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        },
        crate::ast::Field {
            name: "buf".into(),
            ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(0)),
            offset: 4,
            bit_width: None,
            bit_offset: 0,
            quals: Default::default(),
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        },
    ]);
    let flex_ty = Type::Struct("flex".into(), fields, 4, false, false);
    let field_ty = Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(0));
    // `p->buf`（p 是形参指针）：父对象未知 ⇒ mode 0/1 未知，mode 2/3 为 0。
    let p = Expr::Ident {
        name: crate::ast::Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(flex_ty.clone().into())),
    };
    let via_ptr = Expr::Member {
        expr: Box::new(p),
        field: crate::ast::Ident {
            name: "buf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: field_ty.clone(),
        is_arrow: true,
    };
    for mode in 0..4 {
        assert_eq!(object_size(&via_ptr, mode), None, "mode {mode}");
    }
    assert_eq!(object_size_value(&via_ptr, 0), u64::MAX as i128);
    assert_eq!(object_size_value(&via_ptr, 2), 0);
    // `g.buf`（已知对象）：父对象剩余量为 0，gcc 对 mode 0/1 都答 0。
    let g = Expr::Ident {
        name: crate::ast::Ident {
            name: "g".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: flex_ty,
    };
    let via_obj = Expr::Member {
        expr: Box::new(g),
        field: crate::ast::Ident {
            name: "buf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: field_ty,
        is_arrow: false,
    };
    assert_eq!(object_size(&via_obj, 0), Some(0));
    assert_eq!(object_size(&via_obj, 1), Some(0));
}

#[test]
fn object_size_member_array_and_scalar() {
    // struct S { char a[8]; int b; };
    let fields = Arc::new(vec![
        crate::ast::Field {
            name: "a".into(),
            ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(8)),
            offset: 0,
            bit_width: None,
            bit_offset: 0,
            quals: Default::default(),
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        },
        crate::ast::Field {
            name: "b".into(),
            ty: Type::Int,
            offset: 8,
            bit_width: None,
            bit_offset: 0,
            quals: Default::default(),
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        },
    ]);
    let s_ty = Type::Struct("S".into(), fields, 4, false, false);
    let obj = Expr::Ident {
        name: crate::ast::Ident {
            name: "s".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: s_ty.clone(),
    };
    let member = |name: &str, ty: Type| Expr::Member {
        expr: Box::new(obj.clone()),
        field: crate::ast::Ident {
            name: name.into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty,
        is_arrow: false,
    };
    let a = member("a", Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(8)));
    let b = member("b", Type::Int);
    // `s.a`：整体 = 12（结构体），子对象 = 8（整个数组成员）。
    assert_eq!(object_size(&a, 0), Some(12));
    assert_eq!(object_size(&a, 1), Some(8));
    assert_eq!(object_size(&a, 2), Some(12));
    assert_eq!(object_size(&a, 3), Some(8));
    // `&s.b`：整体剩余 = 12-8 = 4，子对象 = 4。
    let addr_b = Expr::AddrOf {
        e: Box::new(b),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Int.into())),
    };
    assert_eq!(object_size(&addr_b, 0), Some(4));
    assert_eq!(object_size(&addr_b, 1), Some(4));
}

#[test]
fn object_size_param_pointer_member_subobject() {
    // `struct S *p`（形参）上的 `p->a`：整体未知，但数组成员子对象仍可求（8）。
    let fields = Arc::new(vec![crate::ast::Field {
        name: "a".into(),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(8)),
        offset: 0,
        bit_width: None,
        bit_offset: 0,
        quals: Default::default(),
        ptr_quals: Vec::new(),
        field_align: None,
        field_packed: false,
    }]);
    let p = Expr::Ident {
        name: crate::ast::Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Struct("S".into(), fields, 4, false, false).into())),
    };
    let a = Expr::Member {
        expr: Box::new(p),
        field: crate::ast::Ident {
            name: "a".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(8)),
        is_arrow: true,
    };
    assert_eq!(object_size(&a, 0), None);
    assert_eq!(object_size_value(&a, 0), u64::MAX as i128);
    assert_eq!(object_size(&a, 1), Some(8));
    assert_eq!(object_size_value(&a, 2), 0);
    assert_eq!(object_size(&a, 3), Some(8));
}

#[test]
fn object_size_string_literal() {
    let s = Expr::String {
        data: b"abcd\0".to_vec(),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Char.into())),
    };
    for mode in 0..4 {
        assert_eq!(object_size(&s, mode), Some(5));
    }
}

#[test]
fn object_size_pointer_arithmetic() {
    let buf = Expr::Ident {
        name: crate::ast::Ident {
            name: "buf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(16)),
    };
    let add = Expr::Binop {
        op: BinOp::Add,
        l: Box::new(buf),
        r: Box::new(int(2)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Char.into())),
    };
    for mode in 0..4 {
        assert_eq!(object_size(&add, mode), Some(14));
    }
}

fn float(v: f64, ty: Type) -> Expr {
    let c = match ty {
        Type::LongDouble => FloatConst::LongDouble(crate::float80::from_f64(v)),
        Type::Float => FloatConst::F32(v as f32),
        _ => FloatConst::F64(v),
    };
    Expr::Float {
        c,
        span: Span::point("t.c", 1, 1),
        ty,
    }
}

#[test]
fn float_arithmetic_eval() {
    // 浮点 + 浮点
    let a = bin_f(BinOp::Add, 1.5, 2.25, Type::Double, Type::Double);
    assert_eq!(eval_full(&a, false), Ok(ConstValue::Float(FloatConst::F64(3.75))));
    // 浮点 * 浮点
    let m = bin_f(BinOp::Mul, 2.0, 3.0, Type::Double, Type::Double);
    assert_eq!(eval_full(&m, false), Ok(ConstValue::Float(FloatConst::F64(6.0))));
    // 浮点 / 0 返回有限 NaN/inf, 不报错 (符合 IEEE 754)
    let d = bin_f(BinOp::Div, 1.0, 0.0, Type::Double, Type::Double);
    assert!(matches!(eval_full(&d, false), Ok(ConstValue::Float(_))));
}

#[test]
fn float_comparison_eval() {
    let a = bin_f(BinOp::Lt, 1.0, 2.0, Type::Double, Type::Double);
    assert_eq!(eval_full(&a, false), Ok(ConstValue::Int(1)));
    let b = bin_f(BinOp::Ge, 2.0, 2.0, Type::Double, Type::Double);
    assert_eq!(eval_full(&b, false), Ok(ConstValue::Int(1)));
}

#[test]
fn int_float_mixed_eval() {
    // 1.5 + 2 (整型) -> 3.5 浮点
    let e = Expr::Binop {
        op: BinOp::Add,
        l: Box::new(float(1.5, Type::Double)),
        r: Box::new(int(2)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    };
    assert_eq!(eval_full(&e, false), Ok(ConstValue::Float(FloatConst::F64(3.5))));
}

fn bin_f(op: BinOp, l: f64, r: f64, lt: Type, rt: Type) -> Expr {
    Expr::Binop {
        op,
        l: Box::new(float(l, lt)),
        r: Box::new(float(r, rt)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    }
}

#[test]
fn string_literal_eval_returns_str_value() {
    let s = Expr::String {
        data: b"hello\0".to_vec(),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Char.into())),
    };
    match eval_full(&s, false) {
        Ok(ConstValue::Str { data, label }) => {
            assert_eq!(data, b"hello\0");
            assert!(label.starts_with(".L.str.const."));
        },
        other => panic!("expected Str, got {:?}", other),
    }
}

#[test]
fn address_of_ident_eval() {
    let id = Expr::Ident {
        name: crate::ast::Ident {
            name: "arr".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Int.into()), ArraySize::Const(8)),
    };
    let addr = Expr::AddrOf {
        e: Box::new(id),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Int.into())),
    };
    match eval_full(&addr, false) {
        Ok(ConstValue::Addr { name, offset }) => {
            assert_eq!(name, "arr");
            assert_eq!(offset, 0);
        },
        other => panic!("expected Addr, got {:?}", other),
    }
}

#[test]
fn address_of_index_eval() {
    let arr = Expr::Ident {
        name: crate::ast::Ident {
            name: "buf".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Array(TyBox::new(Type::Char.into()), ArraySize::Const(16)),
    };
    let idx = int(4);
    let indexed = Expr::Index {
        arr: Box::new(arr),
        idx: Box::new(idx),
        span: Span::point("t.c", 1, 1),
        ty: Type::Char,
    };
    let addr = Expr::AddrOf {
        e: Box::new(indexed),
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Char.into())),
    };
    match eval_full(&addr, false) {
        Ok(ConstValue::Addr { name, offset }) => {
            assert_eq!(name, "buf");
            assert_eq!(offset, 4);
        },
        other => panic!("expected Addr, got {:?}", other),
    }
}

#[test]
fn label_address_eval() {
    let e = Expr::LabelAddr {
        label: crate::ast::Ident {
            name: "my_label".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Void,
    };
    match eval_full(&e, false) {
        Ok(ConstValue::Addr { name, offset }) => {
            assert_eq!(name, "my_label");
            assert_eq!(offset, 0);
        },
        other => panic!("expected Addr, got {:?}", other),
    }
}

#[test]
fn legacy_eval_truncates_float_to_int() {
    let e = float(3.7, Type::Double);
    // 旧 eval API: 浮点截断为整数 (3)
    assert_eq!(eval(&e), Ok(3));
}

#[test]
fn complex_lit_real_extract() {
    // __real__ (3.0 + 4.0i) == 3.0
    let c = Expr::ComplexLit {
        real: FloatConst::F64(3.0),
        imag: FloatConst::F64(4.0),
        span: Span::point("t.c", 1, 1),
        ty: Type::Complex(TyBox::new(Type::Double.into())),
    };
    let r = Expr::Real {
        e: Box::new(c),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    };
    assert_eq!(eval_full(&r, false), Ok(ConstValue::Float(FloatConst::F64(3.0))));
}

#[test]
fn complex_lit_imag_extract() {
    // __imag__ (3.0 + 4.0i) == 4.0
    let c = Expr::ComplexLit {
        real: FloatConst::F64(3.0),
        imag: FloatConst::F64(4.0),
        span: Span::point("t.c", 1, 1),
        ty: Type::Complex(TyBox::new(Type::Double.into())),
    };
    let im = Expr::Imag {
        e: Box::new(c),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    };
    assert_eq!(eval_full(&im, false), Ok(ConstValue::Float(FloatConst::F64(4.0))));
}

#[test]
fn scalar_real_returns_self() {
    // __real__ 5.0 == 5.0 (标量的 __real__ 返回自身)
    let f = float(5.0, Type::Double);
    let r = Expr::Real {
        e: Box::new(f),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    };
    assert_eq!(eval_full(&r, false), Ok(ConstValue::Float(FloatConst::F64(5.0))));
}

#[test]
fn scalar_imag_returns_zero() {
    // __imag__ 5 == 0 (标量的 __imag__ 返回 0)
    let i = int(5);
    let im = Expr::Imag {
        e: Box::new(i),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    assert_eq!(eval_full(&im, false), Ok(ConstValue::Int(0)));
}

#[test]
fn stmt_expr_single_expr() {
    // ({ 42; }) == 42
    let block = Block {
        items: vec![BlockItem::Stmt(Stmt::Expr {
            e: int(42),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    };
    let se = Expr::StmtExpr {
        block: Box::new(block),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    assert_eq!(eval_full(&se, false), Ok(ConstValue::Int(42)));
}

#[test]
fn stmt_expr_multi_stmt() {
    // ({ 1 + 2; 3 * 4; }) == 12 (最后一个表达式的值)
    let block = Block {
        items: vec![
            BlockItem::Stmt(Stmt::Expr {
                e: bin(BinOp::Add, 1, 2),
                span: Span::point("t.c", 1, 1),
            }),
            BlockItem::Stmt(Stmt::Expr {
                e: bin(BinOp::Mul, 3, 4),
                span: Span::point("t.c", 1, 1),
            }),
        ],
        span: Span::point("t.c", 1, 1),
    };
    let se = Expr::StmtExpr {
        block: Box::new(block),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    assert_eq!(eval_full(&se, false), Ok(ConstValue::Int(12)));
}

#[test]
fn stmt_expr_empty() {
    // ({}) == 0 (GCC 扩展: 空语句表达式结果为 0)
    let block = Block {
        items: vec![],
        span: Span::point("t.c", 1, 1),
    };
    let se = Expr::StmtExpr {
        block: Box::new(block),
        span: Span::point("t.c", 1, 1),
        ty: Type::Void,
    };
    assert_eq!(eval_full(&se, false), Ok(ConstValue::Int(0)));
}

/// 折叠一枚比较时，两侧的值必须先落到**常见算术转换**的那一枚类型里。
///
/// 🔴 `D972` 正面本（期望值 = 宿主 gcc 现量，尺面 `forms_zt_all.tsv` 26 形 × `-std=gnu23` × 两档，
/// 机读 `.work_tmp/st_d972/value_pre_all.json` ⇒ `value_post_all.json`；生成器 `gen_d972.py`）。
/// 修前十枚不齐：ZT1 gcc=0 本站修前=1 / ZT12 gcc=0 本站修前=1 / ZT2 gcc=1 本站修前=0 / ZT23 gcc=1 本站修前=0 / ZT24 gcc=1 本站修前=0 / ZT25 gcc=0 本站修前=1 / ZT26 gcc=0 本站修前=1 / ZT3 gcc=1 本站修前=0 / ZT4 gcc=1 本站修前=0 / ZT7 gcc=0 本站修前=1。
/// 旧臂两枚缺陷各照一角：判据「任一操作数无符号」在 `ZT15`/`ZT16` 那一族把**该按带符号**的
/// `long long` 拉去按无符号；`v as u128 as i128` 是位模式恒等 ⇒ 无符号臂空转，混符号那七枚
/// 全部按带符号出结果。`__uint128_t` 三枚（`ZT23`/`ZT24`/`ZT25`）要的是**单调键**那一臂。
#[test]
fn d972_a_folded_comparison_is_evaluated_in_the_common_arithmetic_type() {
    let cases: Vec<(&str, BinOp, i128, Type, i128, Type, i128)> = vec![
        ("ZT1", BinOp::Gt, 1, Type::ULongLong, -1, Type::Long, 0), // 混符号：`unsigned long long` 对 `long` ⇒ 公共类型是无符号那枚
        ("ZT2", BinOp::EqEq, 4294967295, Type::UInt, -1, Type::Int, 1), // `unsigned` 对 `-1` ⇒ `-1` 折成 4294967295
        ("ZT3", BinOp::Gt, -1, Type::Int, 1, Type::UInt, 1), // `int -1` 对 `unsigned 1` ⇒ 无符号侧赢
        ("ZT4", BinOp::Lt, 0, Type::ULong, -1, Type::Long, 1), // `unsigned long` 对 `long -1` ⇒ 零扩展
        ("ZT5", BinOp::Ge, 5, Type::ULong, 5, Type::Long, 1),  // 同值反面锚
        ("ZT6", BinOp::Ne, 0, Type::ULongLong, -1, Type::ULongLong, 1), // 两侧同无符号（旧臂的 `as u128 as i128` 在此空转）
        ("ZT7", BinOp::Gt, 3, Type::UInt, -4, Type::SChar, 0), // 窄带符号侧：提升后仍落公共类型 `unsigned int`
        ("ZT8", BinOp::Gt, 200, Type::UChar, -1, Type::SChar, 1), // 反面锚：两侧都提升成 `int` ⇒ 该按带符号比
        ("ZT9", BinOp::Gt, 200, Type::Short, -1, Type::SChar, 1), // 反面锚：同上（`short`/`signed char` 都进 `int`）
        ("ZT10", BinOp::Gt, 2, Type::UInt, 3, Type::UInt, 0),     // 反面锚：两侧同号
        ("ZT11", BinOp::Gt, -2, Type::Int, 3, Type::Int, 0),      // 反面锚：两侧同号
        ("ZT12", BinOp::Lt, -1, Type::Long, 0, Type::ULong, 0), // `long -1` 对 `unsigned long 0` ⇒ 公共类型无符号
        ("ZT13", BinOp::Le, 7, Type::ULong, 8, Type::Long, 1), // 公共类型 `unsigned long`（同秩取无符号）
        ("ZT15", BinOp::Lt, 1, Type::UInt, -1, Type::LongLong, 0), // **旧判据那一面**：`long long` 秩高且装得下 ⇒ 按带符号
        ("ZT16", BinOp::Lt, -1, Type::LongLong, 1, Type::UInt, 1), // 与 `ZT15` 同一枚比较的左右互换 ⇒ 公共类型仍是 `long long`（带符号）
        ("ZT17", BinOp::Gt, 4294967295, Type::UInt, 1000, Type::UInt, 1), // `0u - 1u` 折出的无符号回绕值
        ("ZT18", BinOp::Gt, 18446744073709551615, Type::ULong, 1000, Type::ULong, 1), // `0UL - 1UL` 折出的 64 位回绕值
        ("ZT19", BinOp::Gt, -1, Type::ULong, 1000, Type::ULong, 1), // `char -1` 经 `(unsigned long)` 后零扩展
        ("ZT20", BinOp::EqEq, 3, Type::Int, 3, Type::UInt, 1),      // 同值混符号反面锚
        ("ZT23", BinOp::Gt, (1i128 << 127), Type::UInt128, 1, Type::UInt128, 1), // `__uint128_t` 跨 i128 分界 ⇒ 须单调键
        ("ZT24", BinOp::Gt, -1, Type::UInt128, 5, Type::Int, 1), // 无符号 128 位对带符号小值
        ("ZT25", BinOp::Gt, 3, Type::Int, -1, Type::UInt128, 0), // 同一枚的左右互换
        ("ZT26", BinOp::Lt, -1, Type::Int128, 1, Type::UInt128, 0), // 有符号 128 位对无符号 128 位 ⇒ 公共类型无符号
    ];
    for (tag, op, a, lt, b, rt, want) in cases {
        let lit = |v: i128, t: Type| Expr::Int {
            v,
            span: Span::point("t.c", 1, 1),
            ty: t,
        };
        let e = Expr::Binop {
            op,
            l: Box::new(lit(a, lt)),
            r: Box::new(lit(b, rt)),
            span: Span::point("t.c", 1, 1),
            ty: Type::Int,
        };
        assert_eq!(
            eval(&e),
            Ok(want),
            "{}: 折叠比较没按常见算术转换取值（期望 = 宿主 gcc 现量）",
            tag
        );
    }
}

/// 反面：比较的两侧**不是**整数类型（指针位模式那一族）时，本枚新臂不许碰旧口径。
/// 尺面 `ZT21`（`int arr[2]; int *p = arr; p > (int *)0;`，宿主与本站逐档同读 = 0，
/// 机读同上 JSON）⇒ 新臂的类型守卫（两侧都要 `int_type_bits` 有值）必须留在。
#[test]
fn d972_the_non_integer_operand_pair_keeps_the_previous_folding_path() {
    let p = |v: i128| Expr::Int {
        v,
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(Type::Int))),
    };
    let e = Expr::Binop {
        op: BinOp::Gt,
        l: Box::new(p(16)),
        r: Box::new(p(0)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    assert_eq!(eval(&e), Ok(1), "指针两侧的位模式比较不该被整数那一臂改写");
}

/// 带类型的整型字面量（比较的符号性由**两个操作数**的公共类型决定，
/// 所以构造测例必须能分别指定左右类型，不能共用 `int()` 助手）。
fn typed(v: i128, ty: Type) -> Expr {
    Expr::Int {
        v,
        span: Span::point("t.c", 1, 1),
        ty,
    }
}

/// 折叠一条比较：外层 `Expr::Binop.ty` 故意给 `Int`（C 的比较结果恒为 `int`），
/// 以此钉住「折叠器不能拿结果类型当符号性依据」这一点。
fn fold_cmp(op: BinOp, l: (i128, Type), r: (i128, Type)) -> ConstValue {
    let e = Expr::Binop {
        op,
        l: Box::new(typed(l.0, l.1)),
        r: Box::new(typed(r.0, r.1)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    eval_full(&e, false).expect("比较应可折叠")
}

#[test]
fn cmp_folds_in_usual_arith_type_of_operands() {
    // 同宽混合符号（LP64: `unsigned long` 秩 4 / `long long` 秩 5 但同为 64 位）
    // ⇒ `long long` 表示不了 [2^63, 2^64) ⇒ 公共类型 `unsigned long long` ⇒ -1 变最大值。
    // 旧判据「任一操作数自身无符号」也会选到无符号，但 `a as u128 as i128` 是
    // 往返恒等（负数原样带回），两者任修其一都仍是 0。
    assert_eq!(fold_cmp(BinOp::Gt, (-1, Type::LongLong), (1, Type::ULong)), ConstValue::Int(1));
    assert_eq!(fold_cmp(BinOp::Lt, (-1, Type::Int), (1, Type::ULong)), ConstValue::Int(0));
    assert_eq!(
        fold_cmp(BinOp::Ge, (-1, Type::Int), (0xffffffff, Type::ULong)),
        ConstValue::Int(1)
    );
    assert_eq!(
        fold_cmp(BinOp::Le, (-1, Type::Int), (0xffffffff, Type::ULong)),
        ConstValue::Int(0)
    );

    // 反向探针：有符号侧**确实更宽**时必须停在有符号类型 —— 旧判据在这里翻车
    // （`1U` 自身无符号 ⇒ 走无符号域），当时没暴走纯属往返恒等把两个负数都原样
    // 退回有符号比较。`-1L > 1U` 的公共类型是 `long` ⇒ 0。
    assert_eq!(fold_cmp(BinOp::Gt, (-1, Type::Long), (1, Type::UInt)), ConstValue::Int(0));
    assert_eq!(fold_cmp(BinOp::Gt, (-1, Type::LongLong), (1, Type::UInt)), ConstValue::Int(0));
    assert_eq!(fold_cmp(BinOp::Gt, (1, Type::UInt), (-1, Type::LongLong)), ConstValue::Int(1));

    // 整数提升 (6.3.1.1p2)：`unsigned char`/`unsigned short` 提升为 `int` 后
    // 自然留在有符号侧，不需要另列例外 —— 正如 gcc: `(unsigned char)200 < -1` 为假。
    assert_eq!(fold_cmp(BinOp::Lt, (200, Type::UChar), (-1, Type::Int)), ConstValue::Int(0));
    assert_eq!(fold_cmp(BinOp::Gt, (200, Type::UShort), (-1, Type::Int)), ConstValue::Int(1));

    // 同类型无符号：按值比（顺带钉住「非负值不受映射影响」）。
    assert_eq!(
        fold_cmp(BinOp::Gt, (0xffffffff, Type::UInt), (1, Type::UInt)),
        ConstValue::Int(1)
    );
}

#[test]
fn cmp_folds_left_operand_in_its_own_width_first() {
    // `0U - 1` 的子表达式结果是**未截断的** -1，只有按 `unsigned int` 规范化才回到
    // 4294967295；因此比较要先把两侧各自规范化到自身类型，再截断到公共类型。
    let sub = Expr::Binop {
        op: BinOp::Sub,
        l: Box::new(typed(0, Type::UInt)),
        r: Box::new(typed(1, Type::UInt)),
        span: Span::point("t.c", 1, 1),
        ty: Type::UInt,
    };
    let e = Expr::Binop {
        op: BinOp::Gt,
        l: Box::new(sub),
        r: Box::new(typed(0, Type::Int)),
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    assert_eq!(eval_full(&e, false), Ok(ConstValue::Int(1)));
}

#[test]
fn unsigned_order_preserves_full_u128_ordering() {
    // `unsigned_order` 必须是对「按无符号解释的位模式」的单调嵌入：
    // 窄宽度（上一步已截断 ⇒ 非负）与 `UInt128`（在 i128 里以补码负数承载）
    // 共用同一个比较器，只有异或最高位这一种映射对两类宽度同时保序。
    let samples: [i128; 9] = [
        0,
        1,
        -1,
        i128::MIN,
        i128::MIN + 1,
        i128::MAX,
        i128::MAX - 1,
        1i128 << 126,
        -(1i128 << 126),
    ];
    for a in samples {
        for b in samples {
            let u = |v: i128| v as u128;
            assert_eq!(u(a) < u(b), unsigned_order(a) < unsigned_order(b), "保序破坏于 {a} vs {b}");
            assert_eq!(
                u(a) == u(b),
                unsigned_order(a) == unsigned_order(b),
                "相等性破坏于 {a} vs {b}"
            );
        }
    }
}

/// `eval_int_lit` 必须在**所有进制**上先摘后缀再解析：旧实现只在十进制
/// 分支摘，十六进制的 `0x11223344u` 直接返回 None，parser 的
/// `__builtin_bswap*` 直折因此落空并把 `)` 吃掉了（附带修复）。
#[test]
fn eval_int_lit_strips_suffix_in_every_radix() {
    assert_eq!(super::eval_int_lit("0x11223344u"), Some(0x11223344));
    assert_eq!(super::eval_int_lit("0xC03B3998U"), Some(0xc03b3998));
    assert_eq!(super::eval_int_lit("0x11223344ul"), Some(0x11223344));
    assert_eq!(super::eval_int_lit("0x11223344ULL"), Some(0x11223344));
    assert_eq!(super::eval_int_lit("0x11223344"), Some(0x11223344));
    assert_eq!(super::eval_int_lit("0b1010u"), Some(10));
    assert_eq!(super::eval_int_lit("0777u"), Some(511));
    assert_eq!(super::eval_int_lit("42u"), Some(42));
    // 十六进制数字里的 b/e/f 不能被当成后缀剥掉。
    assert_eq!(super::eval_int_lit("0xbeeff"), Some(0xbeeff));
    assert_eq!(super::eval_int_lit("0x123wb"), Some(0x123));
}
