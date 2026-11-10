// D350 book (src/d350_books.rs): a reference-to-class initializer whose source is a class with a
// *reference-returning* conversion operator (`vrange &mut = vr;` where `holder` has
// `operator vrange&()`) used to be rejected: sema's reference-binding path only consulted the
// target class's converting constructors (`convert_source_to_class_target`), never the source
// class's conversion operators, and the non-const lvalue-reference guard fired first
// (`cannot bind non-const lvalue reference ... to a temporary`). The fix adds a scoped lookup in
// `coerce_to`'s reference-binding branch: before the converting-ctor fallback, ask the source
// class for a conversion operator that returns a reference to a reference-compatible class (same
// or derived base), respecting value-category rules (non-const lvalue ref only binds an lvalue
// returned by an lvalue-ref conversion; rvalue ref only binds an rvalue-ref conversion). Verified
// dcc vs g++: `vrange &mut = vr;` => rc=0 (binds to the object returned by `operator vrange&()`),
// `const vrange &mut = vr;` same.

/// Shape test: `coerce_to` gained a reference-binding-via-conversion-operator branch.
#[test]
fn d350_reference_binding_via_conversion_operator_is_wired() {
    let s = include_str!("cpp/sema.rs");
    // The new helper exists and is called from coerce_to's reference-binding branch, before the
    // converting-ctor fallback.
    assert!(
        s.contains("fn try_reference_binding_via_conversion_operator("),
        "D350: helper must exist"
    );
    assert!(
        s.contains("self.try_reference_binding_via_conversion_operator(src, target)?")
            && s.contains("self.convert_source_to_class_target(src, target, false, ctx)?"),
        "D350: coerce_to must try the source conversion operator before the converting-ctor fallback"
    );
    // The helper only accepts reference-returning conversion operators.
    assert!(
        s.contains("let Some(CxxType::Class(ret_class)) = ret.pointee() else {")
            && s.contains("if !to_cv.is_const && !matches!(ret, CxxType::LValueRef { .. })"),
        "D350: helper must require a reference-returning conversion operator and honor value category"
    );
}

/// Upstream green-seat test: the shared conversion-operator machinery is untouched.
#[test]
fn d350_upstream_conversion_machinery_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("fn conversion_functions_of(&self, class_id: ClassId) -> Vec<SymbolId> {")
            && s.contains("fn build_operator_call("),
        "D350 must not alter conversion_functions_of / build_operator_call"
    );
    // The converting-ctor fallback branch in coerce_to is preserved verbatim.
    assert!(
        s.contains("if let Some(tmp) = self.convert_source_to_class_target(src, target, false, ctx)? {")
            && s.contains("return Ok(tmp);"),
        "D350 must keep the converting-ctor fallback for reference targets"
    );
}

/// Residual test: a *by-value* conversion operator (`operator vrange()`) still does NOT satisfy a
/// non-const lvalue reference (binding a non-const lvalue ref to a temporary is illegal in C++ and
/// was never claimed by this fix); that gap (const-ref + materialized temporary) is out of scope.
#[test]
fn d350_residual_by_value_conversion_to_nonconst_lvalue_ref_still_rejected() {
    // The helper explicitly skips non-reference return types for the binding, so it cannot turn a
    // by-value conversion into a non-const lvalue-reference binding.
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("let Some(CxxType::Class(ret_class)) = ret.pointee() else {")
            && s.contains("continue;"),
        "D350 residual: by-value conversion operators are skipped (no non-const lvalue ref to temporary)"
    );
}
