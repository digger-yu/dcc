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

/// PGO 热度阈值传递到循环展开：hot 函数在 -O2 就会展开常量 trip 循环。
#[test]
fn pgo_hot_function_unrolls_at_o2() {
    let src = "int f(int n){ int s=0; for(int i=0;i<4;i++) s += n; return s; }\n";
    let (mut prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
    for d in &mut prog.decls {
        if let Decl::Func(f) = d {
            f.is_hot = true;
        }
    }
    let (mut module, _w) = crate::ir::lower(prog).unwrap();
    run_with_target(&mut module, 2, false, 0, true);
    let body = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "f" => f.body.clone(),
            _ => None,
        })
        .expect("f body");
    let dump = format!("{body:?}");
    assert!(!dump.contains("For {"), "hot 函数在 -O2 应展开常量 trip 循环: {dump}");
}

fn autovec_dump(src: &str) -> String {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "autovec-test.c");
    assert!(
        diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "parse errors: {diags:?}"
    );
    let (mut module, _) = crate::ir::lower(prog).expect("lower");
    run_with_target(&mut module, 3, false, 0, true);
    format!("{:?}", module.source())
}

#[test]
fn autovec_multi_statement_with_broadcast() {
    let dump = autovec_dump(
        "void f(int * restrict d, int * restrict e, const int * restrict a, int b, int n) {\n\
         for (int i = 0; i < n; i++) { d[i] = a[i] + b; e[i] = a[i] ^ b; }\n\
         }\n",
    );
    assert!(dump.contains("Vector("), "expected vectorized AST: {dump}");
    assert!(dump.contains("__dcc_vecb_"), "expected hoisted scalar broadcast: {dump}");
}

#[test]
fn autovec_int16_mul_and_float_scale() {
    let mul16 = autovec_dump(
        "void f(short * restrict d, const short * restrict a, const short * restrict b, int n) {\n\
         for (int i = 0; i < n; i++) d[i] = a[i] * b[i];\n}\n",
    );
    assert!(mul16.contains("Vector("), "expected short mul vectorization: {mul16}");
    let scale = autovec_dump(
        "void f(float * restrict d, const float * restrict a, int n) {\n\
         for (int i = 0; i < n; i++) d[i] = a[i] * 2.5f;\n}\n",
    );
    assert!(scale.contains("Vector("), "expected float broadcast vectorization: {scale}");
    assert!(scale.contains("__dcc_vecb_"), "expected hoisted float broadcast: {scale}");
}

#[test]
fn autovec_requires_restrict_and_pure_body() {
    let alias = autovec_dump(
        "void f(int *d, int *e, const int *a, int n) {\n\
         for (int i = 0; i < n; i++) d[i] = a[i] + e[i];\n}\n",
    );
    assert!(!alias.contains("Vector("), "non-restrict pointers must not vectorize: {alias}");
    let impure = autovec_dump(
        "int g(int);\nvoid f(int * restrict d, const int * restrict a, int n) {\n\
         for (int i = 0; i < n; i++) d[i] = g(a[i]);\n}\n",
    );
    assert!(!impure.contains("Vector("), "calls in body must not vectorize: {impure}");
}
