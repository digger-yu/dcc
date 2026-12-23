use super::*;
use crate::ast::Ident;
use crate::diagnostics::Span;

fn id(name: &str, ty: Type) -> Expr {
    let sp = Span::point("t", 1, 1);
    Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: sp.clone(),
        },
        span: sp,
        ty,
    }
}

fn round_call(name: &str, arg: Expr, ty: Type) -> Expr {
    let sp = Span::point("t", 1, 1);
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![arg],
        span: sp,
        ty,
    }
}

fn cast(ty: Type, e: Expr) -> Expr {
    let sp = Span::point("t", 1, 1);
    Expr::Cast {
        ty,
        e: Box::new(e),
        span: sp,
    }
}

fn folds(call: &Expr, other: &Expr) -> bool {
    fold_integral_cmp(BinOp::Ne, call, other, &Type::Int, &Span::point("t", 1, 1)).is_some()
}

#[test]
fn rounding_identity_on_int_arg() {
    let i1 = id("i1", Type::Int);
    // CHECK_FN 形态：取整调用与实参比较（ceilf 的实参经隐式 Float 转换）。
    assert!(folds(&round_call("__builtin_ceil", i1.clone(), Type::Double), &i1));
    assert!(folds(&round_call("__builtin_ceilf", i1.clone(), Type::Float), &i1));
    assert!(folds(&round_call("__builtin_ceill", i1.clone(), Type::LongDouble), &i1));
    // CHECK_FN_RET 形态：另一侧是 (RET)(FP)i1 显式转换链。
    assert!(folds(&round_call("__builtin_lround", i1.clone(), Type::Long), &i1));
    assert!(folds(
        &round_call("__builtin_lroundf", i1.clone(), Type::Long),
        &cast(Type::Long, cast(Type::Float, i1.clone()))
    ));
    assert!(folds(
        &round_call("__builtin_lroundl", i1.clone(), Type::Long),
        &cast(Type::Long, cast(Type::LongDouble, i1.clone()))
    ));
}

#[test]
fn rounding_lroundf_wide_arg_not_folded() {
    // lroundf 的实参超出 f32 精确整数范围时，先转 float 会改变值，
    // `lroundf(i1) != i1` 不是恒等。
    let i1 = id("i1", Type::Int);
    assert!(!folds(&round_call("__builtin_lroundf", i1.clone(), Type::Long), &i1));
}

#[test]
fn rounding_lroundl_fabs_arg() {
    // CHECK_EXPR(fabs(i1)) 的 lroundl 侧：实参是内建调用。
    let i1 = id("i1", Type::Int);
    let fabs = round_call("__builtin_fabs", i1.clone(), Type::Double);
    let call = round_call("__builtin_lroundl", fabs.clone(), Type::Long);
    let other = cast(Type::Long, cast(Type::LongDouble, fabs.clone()));
    assert!(is_rounding_call(&call));
    let param = rounding_param_ty(&call).unwrap();
    assert_eq!(param, Type::LongDouble);
    let common = Type::Long.common_real_type(&other.ty());
    assert_eq!(common, Type::Long);
    assert!(int_valued(&fabs).is_some());
    assert!(int_valued(&other).is_some());
    assert!(can_drop(&call));
    assert!(can_drop(&other));
    assert!(int_valued_cmp_equal(&fabs, &param, &other, &common));
    assert!(folds(&call, &other));
}

#[test]
fn rounding_non_integral_not_folded() {
    // 实参不是整值：不折。
    let xf = id("xf", Type::Float);
    assert!(!folds(&round_call("__builtin_ceilf", xf.clone(), Type::Float), &xf));
}

// ---- isinf_sign 展开与整数布尔化化简 ----

fn int_lit(v: i128) -> Expr {
    Expr::Int {
        v,
        span: Span::point("t", 1, 1),
        ty: Type::Int,
    }
}

fn cond(c: Expr, t: Expr, e: Expr, ty: Type) -> Expr {
    Expr::Cond {
        cond: Box::new(c),
        then_: Box::new(t),
        else_: Box::new(e),
        span: Span::point("t", 1, 1),
        ty,
    }
}

fn is_call(e: &Expr, name: &str) -> bool {
    matches!(e, Expr::Call { callee, .. }
            if matches!(&**callee, Expr::Ident { name: n, .. } if n.name == name))
}

#[test]
fn isinf_sign_expands_to_isinf_signbit_cond() {
    // isinf_sign(xf) 展开为 isinf(xf) ? (signbit(xf) ? -1 : 1) : 0。
    let xf = id("xf", Type::Double);
    let e = expand_isinf_sign(&[xf], &Type::Int, &Span::point("t", 1, 1)).unwrap();
    let Expr::Cond {
        cond: outer_c,
        then_,
        else_,
        ..
    } = &e
    else {
        panic!("expect Cond")
    };
    assert!(is_call(outer_c, "__builtin_isinf"));
    assert!(matches!(&**else_, Expr::Int { v: 0, .. }));
    let Expr::Cond {
        cond: inner_c,
        then_: neg,
        else_: pos,
        ..
    } = &**then_
    else {
        panic!("expect nested Cond")
    };
    assert!(is_call(inner_c, "__builtin_signbit"));
    assert!(matches!(&**neg, Expr::Unary { op: UnOp::Neg, .. }));
    assert!(matches!(&**pos, Expr::Int { v: 1, .. }));
}

#[test]
fn isinf_sign_side_effect_arg_not_expanded() {
    // 实参有副作用时不能展开：展开会把实参求值两次。
    let xf = id("xf", Type::Double);
    let inc = Expr::PreInc {
        e: Box::new(xf),
        span: Span::point("t", 1, 1),
        ty: Type::Double,
    };
    assert!(expand_isinf_sign(&[inc], &Type::Int, &Span::point("t", 1, 1)).is_none());
}

#[test]
fn bool_context_cond_folds() {
    // (c ? 1 : 0) != 0 -> c != 0；(_Bool)(c ? 1 : 0) -> c != 0；
    // (c ? 1 : 0) ? a : b -> c ? a : b。
    let c = id("c", Type::Int);
    let b = cond(c.clone(), int_lit(1), int_lit(0), Type::Int);
    let z = int_lit(0);
    let r = cond_bool_cmp(BinOp::Ne, &b, &z, &Span::point("t", 1, 1)).unwrap();
    assert!(matches!(&r, Expr::Binop { op: BinOp::Ne, l, .. }
            if matches!(&**l, Expr::Ident { name, .. } if name.name == "c")));
    let r = bool_cast_cond(&Type::Bool, &b, &Span::point("t", 1, 1)).unwrap();
    assert!(matches!(&r, Expr::Binop { op: BinOp::Ne, l, .. }
            if matches!(&**l, Expr::Ident { name, .. } if name.name == "c")));
    let outer = cond(b, int_lit(5), int_lit(6), Type::Int);
    let Expr::Cond {
        cond: oc,
        then_,
        else_,
        span,
        ty,
    } = &outer
    else {
        panic!("expect Cond")
    };
    let r = flatten_cond_bool(oc, then_, else_, span, ty).unwrap();
    assert!(matches!(&r, Expr::Cond { cond, .. }
            if matches!(&**cond, Expr::Ident { name, .. } if name.name == "c")));
    // 非零分支不恒真（`c ? x : 0 == 0` 形态）时不化简。
    let b2 = cond(c, id("x", Type::Int), int_lit(0), Type::Int);
    assert!(cond_bool_cmp(BinOp::Ne, &b2, &z, &Span::point("t", 1, 1)).is_none());
}

#[test]
fn same_shape_int_cmp_folds() {
    // (isinf(x) ? -1 : 1) == (isinf(x) ? -1 : 1) 折成常量。
    let xf = id("xf", Type::Double);
    let neg = Expr::Unary {
        op: UnOp::Neg,
        e: Box::new(int_lit(1)),
        span: Span::point("t", 1, 1),
        ty: Type::Int,
    };
    let v = cond(round_call("__builtin_isinf", xf.clone(), Type::Int), neg, int_lit(1), Type::Int);
    let sp = Span::point("t", 1, 1);
    assert!(matches!(
        self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, false),
        Some(Expr::Int { v: 0, .. })
    ));
    assert!(matches!(
        self_cmp(BinOp::EqEq, &v, &v, &Type::Int, &sp, false),
        Some(Expr::Int { v: 1, .. })
    ));
    // 浮点结果的三元比较不折。
    let fv = cond(
        round_call("__builtin_isinf", xf, Type::Int),
        id("a", Type::Double),
        id("b", Type::Double),
        Type::Double,
    );
    assert!(self_cmp(BinOp::Ne, &fv, &fv, &Type::Int, &sp, false).is_none());
}

// ---- power 代数规范化 ----

fn pw_call(name: &str, x: Expr, y: Expr, ty: Type) -> Expr {
    let sp = Span::point("t", 1, 1);
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![x, y],
        span: sp,
        ty,
    }
}

fn fabs_of(x: Expr) -> Expr {
    round_call("fabs", x, Type::Double)
}

#[test]
fn power_root_root_fold() {
    let d1 = id("d1", Type::Double);
    let sp = Span::point("t", 1, 1);
    // sqrt(sqrt(x)) / sqrt(cbrt(x)) / cbrt(sqrt(x)) 都折成 pow。
    for (out, inn) in [("sqrt", "sqrt"), ("sqrt", "cbrt"), ("cbrt", "sqrt")] {
        let e = root_fold(out, &[round_call(inn, d1.clone(), Type::Double)], &Type::Double, &sp)
            .unwrap();
        assert!(matches!(&e, Expr::Call { callee, args, .. }
                if matches!(&**callee, Expr::Ident { name, .. } if name.name == "pow")
                    && args.len() == 2));
    }
    // cbrt(cbrt(x)) 对负底不成立，只有 fabs 底才折。
    let cc = round_call("cbrt", d1.clone(), Type::Double);
    assert!(
        root_fold("cbrt", &[round_call("cbrt", cc.clone(), Type::Double)], &Type::Double, &sp)
            .is_none()
    );
    let ccf = round_call("cbrt", fabs_of(d1.clone()), Type::Double);
    assert!(root_fold("cbrt", &[ccf], &Type::Double, &sp).is_some());
}

#[test]
fn power_pow_fold() {
    let d1 = id("d1", Type::Double);
    let d2 = id("d2", Type::Double);
    let d3 = id("d3", Type::Double);
    let sp = Span::point("t", 1, 1);
    // pow(root(x), y) -> pow(x, y/n)；cbrt 非 fabs 底拒绝。
    let e =
        pow_fold(&[round_call("sqrt", d1.clone(), Type::Double), d2.clone()], &Type::Double, &sp)
            .unwrap();
    assert!(matches!(&e, Expr::Call { args, .. }
            if matches!(&args[1], Expr::Binop { op: BinOp::Div, .. })));
    assert!(pow_fold(
        &[round_call("cbrt", d1.clone(), Type::Double), d2.clone()],
        &Type::Double,
        &sp
    )
    .is_none());
    assert!(pow_fold(
        &[
            round_call("cbrt", fabs_of(d1.clone()), Type::Double),
            d2.clone()
        ],
        &Type::Double,
        &sp
    )
    .is_some());
    // pow(pow(fabs(x), y), z) -> pow(fabs(x), y*z)；非 fabs 底拒绝。
    let inner = pw_call("pow", fabs_of(d1.clone()), d2.clone(), Type::Double);
    assert!(pow_fold(&[inner, d3.clone()], &Type::Double, &sp).is_some());
    let inner2 = pw_call("pow", d1.clone(), d2.clone(), Type::Double);
    assert!(pow_fold(&[inner2, d3.clone()], &Type::Double, &sp).is_none());
}

#[test]
fn power_mul_fold() {
    let d1 = id("d1", Type::Double);
    let d2 = id("d2", Type::Double);
    let d3 = id("d3", Type::Double);
    let sp = Span::point("t", 1, 1);
    // root(a)*root(b) -> root(a*b)：不同 root 族不合并。
    let ls = round_call("sqrt", d1.clone(), Type::Double);
    let rs = round_call("sqrt", d2.clone(), Type::Double);
    assert!(root_mul_fold(BinOp::Mul, &ls, &rs, &Type::Double, &sp).is_some());
    let rc = round_call("cbrt", d2.clone(), Type::Double);
    assert!(root_mul_fold(BinOp::Mul, &ls, &rc, &Type::Double, &sp).is_none());
    // pow(a,b)*pow(a,c) -> pow(a,b+c)：底数不同不合并。
    let p1 = pw_call("pow", d1.clone(), d2.clone(), Type::Double);
    let p2 = pw_call("pow", d1.clone(), d3.clone(), Type::Double);
    let p3 = pw_call("pow", id("e1", Type::Double), d3.clone(), Type::Double);
    assert!(pow_mul_fold(BinOp::Mul, &p1, &p2, &Type::Double, &sp).is_some());
    assert!(pow_mul_fold(BinOp::Mul, &p1, &p3, &Type::Double, &sp).is_none());
}

#[test]
fn float_self_cmp_needs_fast_math() {
    // 浮点 `A != A` 只有 -ffast-math（无 NaN 假设）下才能折。
    let v = pw_call("pow", id("d1", Type::Double), id("d2", Type::Double), Type::Double);
    let sp = Span::point("t", 1, 1);
    assert!(matches!(
        self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, true),
        Some(Expr::Int { v: 0, .. })
    ));
    assert!(self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, false).is_none());
}
