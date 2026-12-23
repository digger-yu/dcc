use super::*;
use crate::ast::{Ident, Type};
use crate::diagnostics::Span;

fn int_ty() -> Type {
    Type::Int
}

/// Hot function: trip count 10 should be unrolled (max=16).
/// Cold function: trip count 10 should NOT be unrolled (max=4).
#[test]
fn hot_func_max_trip_16_accepts_trip_10() {
    let sp = Span::point("t.c", 1, 1);
    let init = Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add, // plain assign uses any BinOp
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: "i".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        },
        span: sp.clone(),
    };
    let cond = Expr::Binop {
        op: BinOp::Lt,
        l: Box::new(Expr::Ident {
            name: Ident {
                name: "i".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        }),
        r: Box::new(Expr::Int {
            v: 10,
            span: sp.clone(),
            ty: int_ty(),
        }),
        span: sp.clone(),
        ty: int_ty(),
    };
    let step = Expr::PostInc {
        e: Box::new(Expr::Ident {
            name: Ident {
                name: "i".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        }),
        span: sp.clone(),
        ty: int_ty(),
    };

    // max_trip=4 should reject trip=10
    let r_cold = parse_counted_for(Some(&init), Some(&cond), Some(&step), 4);
    assert!(r_cold.is_none(), "cold func max_trip=4 should reject trip=10");

    // max_trip=16 should accept trip=10
    let r_hot = parse_counted_for(Some(&init), Some(&cond), Some(&step), 16);
    assert!(r_hot.is_some(), "hot func max_trip=16 should accept trip=10");
    let (ivar, trip) = r_hot.unwrap();
    assert_eq!(ivar, "i");
    assert_eq!(trip, 10);
}

/// Trip count within default limit (<=4) should always be accepted.
#[test]
fn small_trip_always_accepted() {
    let sp = Span::point("t.c", 1, 1);
    let init = Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: "j".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        },
        span: sp.clone(),
    };
    let cond = Expr::Binop {
        op: BinOp::Lt,
        l: Box::new(Expr::Ident {
            name: Ident {
                name: "j".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        }),
        r: Box::new(Expr::Int {
            v: 3,
            span: sp.clone(),
            ty: int_ty(),
        }),
        span: sp.clone(),
        ty: int_ty(),
    };
    let step = Expr::PostInc {
        e: Box::new(Expr::Ident {
            name: Ident {
                name: "j".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        }),
        span: sp.clone(),
        ty: int_ty(),
    };

    // Both cold and hot should accept trip=3
    let r_cold = parse_counted_for(Some(&init), Some(&cond), Some(&step), 4);
    assert!(r_cold.is_some());
    assert_eq!(r_cold.unwrap().1, 3);

    let r_hot = parse_counted_for(Some(&init), Some(&cond), Some(&step), 16);
    assert!(r_hot.is_some());
    assert_eq!(r_hot.unwrap().1, 3);
}
