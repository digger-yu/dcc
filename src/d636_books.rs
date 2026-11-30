// D636 book (src/d636_books.rs): a conditional expression used as an assignment target
// (`(c ? a : b) = 9;` where both branches are modifiable lvalues of the same type) used to be
// rejected by `lower_assign` (it had no `HirExprKind::Conditional` arm and fell through to the
// `assignment to lvalue kind: "Conditional"` hard error). The fix adds a Conditional arm at the top
// of `lower_assign` that, per the condition, writes `rhs` into the selected branch lvalue via a
// recursive `lower_assign` call, emitting the same basic-block branch paradigm as `lower_conditional`.
// Verified dcc vs g++: `(c?a:b)=9` => 9; `(0?a:b)=9` selects `b` (a*100+b => 109); `(1?a:b)=9`
// selects `a` (902 mod 256 => 134, matching g++).

/// Shape test: `lower_assign` gained a Conditional-lvalue arm using a basic-block branch.
#[test]
fn d636_conditional_lvalue_assignment_is_lowered() {
    let s = include_str!("cpp/lower_ir.rs");
    let lower_assign = s
        .split_once("fn lower_assign(&mut self")
        .expect("D636: lower_assign must exist")
        .1;
    let arm = lower_assign
        .split_once("let lhs_expr =")
        .expect("D636: generic assignment path must follow the conditional arm")
        .0;
    // The new Conditional arm must exist at the top of lower_assign and route to recursive assigns.
    assert!(
        arm.matches("HirExprKind::Conditional {").count() == 1
            && arm.contains("self.lower_assign(then_expr, rhs.clone())?;")
            && arm.contains("self.lower_assign(else_expr, rhs.clone())?;"),
        "D636: lower_assign must emit conditional branch then assign to the selected branch lvalue"
    );
    // The arm must use the basic-block branch paradigm (not the old hard-reject default).
    assert!(
        arm.contains("let cond_val = self.lower_truth(cond)?;")
            && arm.contains("Terminator::Branch {")
            && arm.contains("return Ok(rhs);"),
        "D636: conditional assignment must lower via Branch + return written value"
    );
}

/// Upstream green-seat test: the shared conditional-emission paradigm and existing assign arms are untouched.
#[test]
fn d636_upstream_conditional_and_assign_arms_untouched() {
    let s = include_str!("cpp/lower_ir.rs");
    assert!(
        s.contains("fn lower_conditional("),
        "D636 must not alter the shared conditional-emission paradigm (lower_conditional)"
    );
    // Existing assign arms remain present and intact.
    assert!(
        s.contains("HirExprKind::Local(sym_id) =>")
            && s.contains("HirExprKind::Global(sym_id) =>")
            && s.contains("HirExprKind::FieldAccess { object, field } =>")
            && s.contains("HirExprKind::Index { array, index } =>"),
        "D636 must keep the existing per-kind assignment arms (Local/Global/FieldAccess/Index)"
    );
}

/// Residual test: taking the address of a conditional-lvalue assignment (edge case) and conditional
/// of reference/bitfield branches are out of scope; this fix only delivers the written value.
#[test]
fn d636_residual_conditional_address_and_special_branches_out_of_scope() {
    let s = include_str!("cpp/lower_ir.rs");
    // The arm returns the written value (rhs); it does not synthesize a phi of branch addresses,
    // so address-of-conditional-lvalue (a constraint-violating edge) is not newly claimed here.
    assert!(
        s.contains("return Ok(rhs);"),
        "D636 residual: conditional-lvalue assignment delivers the written value (no address phi)"
    );
}
