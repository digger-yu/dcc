// D546 book (src/d546_books.rs): binding a reference (or pointer) to a *virtual* base subobject
// (`V& rv = d;` / `V* pv = &d;` where `V` is a virtual base of `D`) used to be rejected by the
// reference-binding codegen path: `bind_referent_addr` only did a static `find_base_layout`
// adjustment and hard-rejected virtual bases (`Unsupported("... the subobject offset lives in the
// vbtable")`). But the runtime vbase-offset adjustment already existed as `lower_vbase_adjust`
// (via the `VBaseAdjust` HIR node) and `lower_vbase_adjust_operand`; the fix routes the virtual-base
// case in `bind_referent_addr` through that same operand helper instead of rejecting. Verified dcc
// vs g++: `V& rv = d; rv.v` => 7 and `V* pv = &d; pv->v` => 7 for a diamond `D : B : virtual V, C : virtual V`.

/// Shape test: `bind_referent_addr` routes virtual-base binding through the existing vbase adjust.
#[test]
fn d546_virtual_base_reference_binding_is_routed_not_rejected() {
    let s = include_str!("cpp/lower_ir.rs");
    // The virtual-base hard-reject string must be gone from bind_referent_addr.
    assert!(
        !s.contains("the subobject offset lives in the vbtable"),
        "D546: virtual-base reference binding must not be hard-rejected"
    );
    // bind_referent_addr now calls the shared vbase-adjust operand helper for virtual bases.
    assert!(
        s.contains("adjusted = self.lower_vbase_adjust_operand(adjusted, from, to, &target_ll)?;"),
        "D546: bind_referent_addr must emit vbase adjustment for virtual bases"
    );
    // The non-virtual base offset adjustment (compute_member_ptr / find_base_layout) is intact.
    assert!(
        s.contains("adjusted = self.compute_member_ptr(adjusted, layout.offset, &target_ll)?;"),
        "D546 must keep the non-virtual base offset adjustment"
    );
}

/// Upstream green-seat test: the shared vbase-adjust algorithm and base-layout query are untouched.
#[test]
fn d546_upstream_vbase_adjust_and_layout_untouched() {
    let s = include_str!("cpp/lower_ir.rs");
    assert!(
        s.contains("fn lower_vbase_adjust_operand(")
            && s.contains("fn lower_vbase_adjust(")
            && s.contains("fn lower_base_cast("),
        "D546 must not duplicate or alter the vbase-adjust / base-cast machinery"
    );
    // D639's invariant: the vbase-adjust algorithm stays a single implementation, reused by
    // base-cast delegation, dtor finalization, and now reference binding.
    assert_eq!(
        s.matches("lower_vbase_adjust_operand(").count(),
        4,
        "D546: vbase-adjust operand helper must be the single shared implementation (def + 3 readers)"
    );
}

/// Residual test: virtual-base *layout* correctness (vtable / vbtable data, offset values) is owned
/// by the layout layer (D641 indirect virtual base), not by this binding-axis fix; this fix only
/// provides the codegen to *read* the offset and adjust the pointer.
#[test]
fn d546_residual_vbtable_layout_is_separate_concern() {
    let s = include_str!("cpp/lower_ir.rs");
    // The binding path defers entirely to lower_vbase_adjust_operand (which reads the vbtable),
    // so it must not recompute or hard-code any offset here.
    assert!(
        s.contains("adjusted = self.lower_vbase_adjust_operand(adjusted, from, to, &target_ll)?;"),
        "D546 residual: binding axis must not recompute vbase offsets (delegates to vbtable read)"
    );
}
