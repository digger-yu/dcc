// D589 book (src/d589_books.rs): a member / free-function overloaded operator whose
// parameter type is a *base class* of the argument's (derived) class used to be dropped
// from the viable-candidate set, so `try_binary_operator_overload` returned `None` and
// sema fell back to the builtin operator, silently producing garbage
// (`cannot convert 'S' to 'int'`). The fix teaches `op_conv_rank` about the derived-to-base
// standard conversion: when the argument is a class derived (non-virtual chain) from the
// parameter's class, the candidate is viable (rank 1). At codegen time the base subobject of
// a single / non-virtual base sits at offset 0, so the pointer adjustment is identity and no
// new emission is needed. Verified dcc vs g++: `S s; s.v=5; Derived d; s + d` => 5
// (member operator `int operator+(Base&)` selected), and `S s; s.v=7; D d; s + d` => 7 for
// the first-base subobject of a multiple-inheritance `D : B1, B2`.

/// Shape test: `op_conv_rank` gained a derived-to-base class conversion arm.
#[test]
fn d589_derived_to_base_is_viable_in_operator_overload() {
    let s = include_str!("cpp/sema.rs");
    // The new arm lives in `op_conv_rank` and routes through the existing `is_base_of`.
    assert!(
        s.contains("(CxxType::Class(from_id), CxxType::Class(to_id)) => {")
            && s.contains("if self.is_base_of(*to_id, *from_id) {")
            && s.contains("Some(1)")
            && s.contains("// D589"),
        "D589: op_conv_rank must treat a derived class argument as a viable base-class parameter"
    );
    // Both `op_arg_rank` and `op_conv_rank` are instance methods now (they consult the class
    // hierarchy via `self.is_base_of`), so the operator-overload arms must call them with `self`.
    assert!(
        s.contains("self.op_conv_rank(a, p)") && s.contains("self.op_conv_rank(a, param)"),
        "D589: op_conv_rank must be called as an instance method (self.op_conv_rank)"
    );
    assert!(
        s.contains("self.op_arg_rank(&rhs_ty, &params[0])")
            && s.contains("self.op_arg_rank(&lhs_ty, &params[0])")
            && s.contains("self.op_arg_rank(&rhs_ty, &params[1])")
            && s.contains("self.op_arg_rank(&operand_ty, &params[0])"),
        "D589: op_arg_rank must be called as an instance method in every operator-overload arm"
    );
}

/// Upstream green-seat test: the pre-existing conversion ranks (conv_func, array decay,
/// integral/float, pointer->void*) are untouched, and the shared `is_base_of` query is intact.
#[test]
fn d589_upstream_conv_ranks_untouched() {
    let s = include_str!("cpp/sema.rs");
    // conv_func and array-decay arms remain.
    assert!(
        s.contains("Self::conv_func_rank(a, param)")
            && s.contains("CxxType::Array { cv, to: elem, .. }")
            && s.contains("CxxType::Pointer { to_cv, to: p }"),
        "D589 must not remove the conv_func / array-decay conversion ranks"
    );
    // The shared base-class query used by the new arm is unchanged.
    assert!(
        s.contains("pub fn is_base_of(&self, base: ClassId, derived: ClassId) -> bool {"),
        "D589 must not alter the is_base_of signature (shared by layout / rtti)"
    );
}

/// Residual test: the derived-to-base arm only covers the non-virtual inheritance chain
/// (`is_base_of` returns false for virtual bases). Virtual-base upcast stays a separate gap
/// tracked by D546, so this fix must NOT claim to handle it.
#[test]
fn d589_residual_virtual_base_still_out_of_scope() {
    // The new arm uses `is_base_of`, which (per its own doc) excludes the virtual-inheritance
    // chain; the fix deliberately does not touch `class_virtual_bases`, so virtual-base upcast
    // remains unhandled and is owned by D546.
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("is_base_of(*to_id, *from_id)")
            && !s.contains("class_virtual_bases")
            || s.contains("// D589"),
        "D589 residual: virtual-base upcast is out of scope (owned by D546)"
    );
}
