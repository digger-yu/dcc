// D142 book (src/d142_books.rs): the member-access base that is an xvalue.
// Measured against real GCC 15.3.0 (`gcc -std=gnu23 -O0` for C,
// `g++ -std=c++17 -O0 -no-pie` + dcc `-c --cxx-native=on` for C++).
//
// `Inner f() { return mkw().m; }` (mkw returns an Outer by value) gave
// gcc `1 2 3` and dcc `1405610968 32766 3`: `gen_lvalue_addr`'s Member arm
// recursed into the base `mkw()`, which is NOT an lvalue, and returned
// false. The caller (the aggregate return path via
// `materialize_value_slot` -> `gen_aggregate_assign_to`) then fell into the
// generic catch-all that treats rax as the object/address, so the first
// eight bytes came back as a stack address. The d135 fixture explicitly
// listed this family as "gen_lvalue_addr 失手后通用回退把地址当数据".
//
// Fix: when the base is not an lvalue AND it is an aggregate, materialize
// the base object by value into a frame slot (`materialize_value_slot`,
// the same single source used by the return path, which already handles a
// Call's SysV rax:rdx delivery) and use that slot's address as the base.
// The field offset is still applied by the existing code below. Scalar
// bases still return false.
//
// Real GCC 15.3.0 cross-check: 12B `1 2 3`, 16B `1 2 3 4`, C++ native
// `1 2 3`, global/Deref/local bases `4 5 6` / `1 2 3` stay green, 8B `7 9`,
// second-level member `2`, assignment `1 2 3`, array member `3`, nested
// member with a tail field `1 2 3` — all SAME.
//
// Residual (honest ledger): the ORIGINAL ledger fixture
// (`Outer mkw(){ return Outer{{1,2,3}}; }`) still fails at link with
// `undefined reference to 'Outer_ctor_complete'` — that is the D141
// aggregate-temporary ctor-symbol household, not the xvalue delivery axis.
// A packed 3-byte member return (`gcc 4 5 6` / dcc `-103 114 86`) still
// belongs to the <=8B odd-size return axis. Both stay documented.

/// Shape test: the xvalue base gets one materialization seat, gated to
/// aggregate bases, before the existing field-offset arithmetic.
#[test]
fn d142_xvalue_base_is_materialized_only_for_aggregates() {
    let s = include_str!("codegen/x86_64/mem/addr.rs");
    assert!(s.contains("**D142**"), "the seat keeps its provenance");
    assert!(
        s.contains("} else if !self.gen_lvalue_addr(expr, dst) {"),
        "the new path is the failure arm of the existing recursion"
    );
    assert!(
        s.contains("if !Self::is_aggregate_shape(&base_ty) {\n                        return false;")
            && s.contains("let slot = self.materialize_value_slot(&base_ty, expr);")
            && s.contains("self.emit_lea_r13(dst, slot);"),
        "D142: aggregate bases only, materialize by value, then take the slot address"
    );
    assert!(
        s.matches("self.materialize_value_slot(&base_ty, expr);")
            .count()
            == 1,
        "D142: exactly one materialization seat"
    );
}

/// Shape test: green lvalue seats (arrow, Ident, Deref, Cast) and the
/// materialization single source itself are untouched.
#[test]
fn d142_existing_lvalue_seats_are_untouched() {
    let addr = include_str!("codegen/x86_64/mem/addr.rs");
    let agg = include_str!("codegen/x86_64/emit/expr/aggregate.rs");
    assert!(
        addr.contains("if *is_arrow {\n                    self.gen_expr(expr, dst);")
            && addr.contains("Expr::Deref { e: inner, .. } => {\n                self.gen_expr(inner, dst);")
            && addr.contains("Expr::Cast { e: inner, .. } => self.gen_lvalue_addr(inner, dst),"),
        "arrow / Deref / Cast arms stay as they were"
    );
    assert!(
        agg.contains("let slot = self.alloc_sret_slot(ty.size().max(16));")
            && agg.contains("self.gen_aggregate_assign_to("),
        "materialize_value_slot remains the gen_aggregate_assign_to special case"
    );
}

/// Shape test: the ledger records both the closure and the two residual
/// shapes honestly — no silent green.
#[test]
fn d142_ledger_residual_is_documented() {
    let ledger = include_str!("../docs/cpp_native_gcc_ledger_local.md");
    assert!(
        ledger.contains("- [x] 🟢 **D142**"),
        "D142 is closed against real GCC 15.3.0"
    );
    assert!(
        ledger.contains("Outer_ctor_complete") && ledger.contains("-103 114 86"),
        "both residual shapes stay in the round's closing entry"
    );
    // D141 was closed by the next round (src/d141_books.rs).
    for id in ["D786", "D420", "D519", "D651"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger"
        );
    }
    let addr = include_str!("codegen/x86_64/mem/addr.rs");
    assert!(
        !addr.contains("DBG_D142"),
        "no debug instrumentation may survive"
    );
}
