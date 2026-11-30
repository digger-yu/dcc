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
//
// Later (hash-table/vec) this helper gained a second axis: a **by-value** conversion operator
// returning the target class, whose result is a prvalue temporary that `const T &` / `T &&` may
// bind ([dcl.init.ref]/5 + [class.temporary]/1). `hash_map::iterator::reference_pair`'s
// `template<typename K, typename V> operator std::pair<K,V>() const` (gcc/hash-map.h:277) is that
// shape. The original D350 guard — by-value conversions must NOT bind a non-const lvalue
// reference — is preserved on the new axis too.

/// Shape test: `coerce_to` gained a reference-binding-via-conversion-operator branch,
/// and the helper still carries both axes with their own value-category guards.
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
    // Axis (a): reference-returning conversion operator, with the original value-category guard
    // (rvalue-ref target needs an rvalue-ref conversion; non-const lvalue-ref target an lvalue-ref
    // conversion).
    assert!(
        s.contains("if let Some(CxxType::Class(ret_class)) = ret.pointee() {")
            && s.contains("if !to_cv.is_const && !matches!(ret, CxxType::LValueRef { .. })"),
        "D350: helper must keep the reference-returning axis and honor value category"
    );
    // Axis (b): by-value conversion operator is a separate branch, not a widening of (a).
    assert!(
        s.contains("} else if let Some(ret_class) = by_value_class {"),
        "D350+: by-value conversion operators must be a distinct, explicitly guarded axis"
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
        s.contains(
            "if let Some(tmp) = self.convert_source_to_class_target(src, target, false, ctx)? {"
        ) && s.contains("return Ok(tmp);"),
        "D350 must keep the converting-ctor fallback for reference targets"
    );
}

/// Residual test: a *by-value* conversion operator (`operator vrange()`) still does NOT satisfy a
/// non-const lvalue reference (binding a non-const lvalue ref to a temporary is illegal in C++).
/// On axis (b) this is an explicit early `continue`, not an incidental consequence of skipping all
/// by-value returns — the helper now does accept them, but only for const lvalue / rvalue refs.
#[test]
fn d350_residual_by_value_conversion_to_nonconst_lvalue_ref_still_rejected() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("CxxType::LValueRef { to_cv, .. } if !to_cv.is_const => continue"),
        "D350 residual: the by-value axis must explicitly reject non-const lvalue refs"
    );
    // And the reference-returning axis keeps its own non-const-lvalue-ref guard.
    assert!(
        s.contains("if !to_cv.is_const && !matches!(ret, CxxType::LValueRef { .. })"),
        "D350 residual: the reference axis keeps its value-category guard"
    );
}
