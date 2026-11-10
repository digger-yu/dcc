// D141 book (src/d141_books.rs): the pure-aggregate temporary that arrives
// with ONE braced argument. Measured against real g++ 15.3.0
// (`g++ -std=c++17 -O0 -no-pie` + dcc `-c --cxx-native=on`).
//
// `P f() { return (P){7,9}; }` and `Outer mkw(){ return Outer{{1,2,3}}; }`
// both failed at link with `undefined reference to '<class>_ctor_complete'`.
// Root: `functional_cast_or_temporary` passes the whole brace list as ONE
// argument (`std::slice::from_ref(expr)`), and the `TypedInitList` path also
// leaves one `InitList` shell inside `elems`. `build_class_temporary` never
// unnested it and never sent a pure aggregate down the member-wise path, so
// it emitted `Construct{ctor: None}`; `lower_ir::try_trivial_place_init`
// then declined the brace-elision shape and the lowering emitted a call to a
// ctor symbol that was never defined.
//
// Fix: a very narrow guard — pure aggregate (`class_is_aggregate` &&
// !`class_needs_construction`), a usable `aggregate_field_slots` table, and
// exactly one bare `CppExpr::InitList` argument — unnests that list and reuses
// D405's `elide_clauses_into` + `place_aggregate_members`. Everything else
// keeps the old D405 / `ctor_init_expr` path. The previous round widened the
// whole aggregate condition with no guard and regressed 4 lib / 2 cpp_abi /
// 5 integration seats; that experiment stays reverted.
//
// Real g++ 15.3.0 cross-check (14 shapes): `return (Q){7,9}` `7 9`,
// `Outer{{1,2,3}}` `1 2 3`, the original ledger fixture
// `Inner f(){return mkw().m;}` `1 2 3`, `P{1,2}` `1 2`, `S{7}` `7`,
// `N{1,2,3}` `1 2 3`, `N{1}` `1 0 0`, `H{5,6}` (D405) `5 6`,
// `A{{1,2,3}}` `1 2 3`, NSDMI `9 0`, `S()` `0 0` — all SAME. Green seats
// from D142's xvalue matrix (6 shapes) also stay SAME.
//
// Residual: `Outer{Inner{{1,2,3}}}` (a typed nested temporary as the clause)
// is deliberately not accepted by the guard and still fails at link; D400
// (aggregate `new P{7,9}`), D786 and the C++ construction households stay red.

/// Shape test: the unnesting guard must be narrow and must keep the reverted
/// widening out of the code.
#[test]
fn d141_aggregate_clauses_is_narrow_and_unnests_one_bare_list() {
    let s = include_str!("cpp/sema.rs");
    assert!(s.contains("fn d141_aggregate_clauses("), "one guard seat");
    assert!(
        s.contains("if !self.class_is_aggregate(class_id) || self.class_needs_construction(class_id)")
            && s.contains("self.aggregate_field_slots(class_id)?;")
            && s.contains("let [one] = args else")
            && s.contains("CppExpr::InitList(elems) => Some(elems.clone()),"),
        "D141: pure aggregate + usable slot table + exactly one bare InitList"
    );
    assert!(
        !s.contains("} else if self.class_is_aggregate(class_id) {"),
        "the unguarded widening from the reverted experiment must not return"
    );
}

/// Shape test: the new arm reuses D405's two single sources; the D405
/// condition itself and `ctor_init_expr` stay put.
#[test]
fn d141_the_new_arm_reuses_the_d405_single_sources() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("} else if let Some(clauses) = self.d141_aggregate_clauses(class_id, args) {"),
        "the new arm sits between D405 and ctor_init_expr"
    );
    assert!(
        s.contains("let elided = self.elide_clauses_into(&class_ty, &clauses)?;")
            && s.contains("self.place_aggregate_members("),
        "D141: no second shape roster"
    );
    assert!(
        s.contains("} else if self.class_is_aggregate(class_id) && self.class_needs_construction(class_id) {"),
        "D405's condition is untouched"
    );
    assert!(
        s.contains("self.ctor_init_expr(class_id, place, ctor, hir_args, true)"),
        "the fallback is untouched"
    );
}

/// Shape test: the ledger closes D141, records the residual shapes, and the
/// still-red households stay red.
#[test]
fn d141_ledger_residual_is_documented() {
    let ledger = include_str!("../docs/cpp_native_gcc_ledger_local.md");
    assert!(
        ledger.contains("- [x] 🟢 **D141**"),
        "D141 is closed against real g++ 15.3.0"
    );
    assert!(
        ledger.contains("Outer{Inner{{1,2,3}}}") && ledger.contains("-103 114 86"),
        "both residual shapes stay in the closing entries"
    );
    for id in ["D786", "D420", "D519", "D651", "D532"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger"
        );
    }
}
