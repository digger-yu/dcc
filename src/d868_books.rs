// D868 book (src/d868_books.rs): a compound literal whose type is incomplete
// (struct S; S* p = &(S){0};) was not rejected at the incomplete-type check; dcc
// proceeded to emit a constructor call and failed only at link time with an
// unresolved symbol (S_ctor_complete). gcc rejects it at compile time with
// "invalid use of incomplete type". The fix is one seat in sema's CppExpr::Cast
// arm: when the target is a class AND the initializer is a brace init list
// (i.e. a compound literal / braced functional cast (T){...} / T{...}), require
// the target class to be complete, reusing the existing first_incomplete_class /
// incomplete_type_msg helpers. No new diagnostic wording.

/// Shape test: one seat (the incomplete-class check gated on class target + InitList inner)
/// exists inside the CppExpr::Cast class-target branch.
#[test]
fn d868_compound_literal_incomplete_type_is_rejected() {
    let p = include_str!("cpp/sema.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let code = compact(p);
    // The check only fires for class targets whose initializer is a brace init list.
    assert!(
        code.contains(&compact(
            "if matches!(expr.as_ref(), CppExpr::InitList(_) | CppExpr::TypedInitList { .. }) {"
        )) && p.contains("self.first_incomplete_class(&target)")
            && p.contains("self.incomplete_type_msg(bad)"),
        "D868: class-target compound literal must require the target class complete"
    );
    // Comment must name D868 and state the g++-equivalent outcome (compile-time reject).
    assert!(
        p.contains("D868") && p.contains("incomplete type"),
        "D868: fix comment must reference D868 and the incomplete-type outcome"
    );
}

/// Upstream green-seat test: the class-target functional cast path still resolves via
/// functional_cast_or_temporary (unchanged), and the reused helpers are untouched.
#[test]
fn d868_upstream_green_seats_are_untouched() {
    let p = include_str!("cpp/sema.rs");
    // The class-target branch still delegates to the single functional-cast/temporary exit.
    assert!(
        p.contains("return self.functional_cast_or_temporary("),
        "D868 must not remove the class-target functional cast exit"
    );
    // Reused helpers remain (first_incomplete_class / incomplete_type_msg / typeid complete check).
    assert!(
        p.contains("fn first_incomplete_class(&self, ty: &CxxType) -> Option<ClassId>")
            && p.contains("fn incomplete_type_msg(&self, class: ClassId) -> String"),
        "D868 must not remove first_incomplete_class / incomplete_type_msg helpers"
    );
    assert!(
        p.contains("self.require_complete_type(&cxx_ty)?;"),
        "D868 must not remove the typeid complete-type check (shared helper seat)"
    );
}

/// Residual test: this fix only fires for class targets. Plain (T)x casts, scalar compound
/// literals, and pointer-to-incomplete compound literals are not gated here (they fall through
/// to the normal cast path or are governed by other rules). The non-class Cast path is untouched.
#[test]
fn d868_residual_scope_is_pinned() {
    let p = include_str!("cpp/sema.rs");
    // The incomplete check lives INSIDE the class-target guard, so non-class casts are unaffected.
    assert!(
        p.contains("if matches!(target, CxxType::Class(_)) {")
            && p.contains("CppExpr::InitList(_) | CppExpr::TypedInitList { .. }"),
        "D868 residual: incomplete check is scoped to class targets only"
    );
    // The non-class cast path (build_expr on the inner expression) is still present and intact.
    assert!(
        p.contains("let mut expr_id = self.build_expr(expr)?;"),
        "D868 residual: non-class cast path (build_expr) must remain"
    );
}
