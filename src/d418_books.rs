// D418 book (src/d418_books.rs): scalar new initialization, measured against
// real g++ 15.3.0 (`g++ -std=c++17 -O0 -no-pie` vs dcc
// `-c --cxx-native=on` linked by host g++).
//
// `new int(7)` read 0 with dcc and 7 with g++: `lower_new` only handled
// `CxxType::Class`, so the whole `args` slice was dropped on the non-class
// branch and `dccpp_new` returned untouched storage. `new int()` reading 0
// was luck (fresh zero pages) — the disassembly had no Store at all.
// Fix: one extra `else` arm on the scalar (non-array, non-class) new path:
// cast the raw pointer to `T*`, then `InstKind::Store` the initializer, or a
// type-correct zero from `zero_scalar_operand` when the arg list is empty.
// Bare `new T` and `new T()` are the same HIR shape (`CppExpr::New` carries
// only the argument list); writing zero for both is harmless for the former
// (its read is UB) and makes the latter a real value-initialization.
//
// Real g++ 15.3.0 cross-check (12 shapes): `new int(7)` 7, `new int{7}` 7,
// `new int()` 0, `new int` 0, `new double(3.5)` 3.5, `new char(65)` A,
// `new int[3]` `1 2 3`, `new S(7,9)` `7 9`, `new int(1+2*3)` 7,
// `new int*(&x)` 7 — all SAME. `new P{7,9}` (aggregate) is still D400 and
// placement `new (buf) int(7)` is blocked by an unrelated OpaqueStmt.
//
// This round also investigated D141/D142 (`<class>_ctor_complete` unresolved
// at link): widening sema's `build_class_temporary` aggregate condition to
// plain aggregates fixed `Outer{{1,2,3}}` but regressed 4 lib / 2 cpp_abi /
// 5 integration seats (`place_aggregate_members` hard-rejects classes whose
// slot table is unavailable), so that experiment was fully reverted.

/// Shape test: the scalar new arm must write either the initializer or a
/// type-correct zero, through the same `InstKind::Store` axis as the rest of
/// the lowering.
#[test]
fn d418_scalar_new_writes_the_initializer_or_a_typed_zero() {
    let s = include_str!("cpp/lower_ir.rs");
    let code = s.split("\n#[cfg(test)]\nmod tests").next().unwrap_or("");
    assert!(code.contains("**D418**"), "the scalar new seat keeps its provenance");
    assert!(
        code.contains("Some(init_id) => self.lower_expr(*init_id)?")
            && code.contains("None => zero_scalar_operand(&ir_ty).ok_or_else("),
        "D418: both the direct-initializer and the value-initialization half"
    );
    // placement new 另有一座（另一条语义），D418 自己只许一座。
    assert!(
        code.matches("D418: no zero operand").count() == 1,
        "D418: exactly one typed-zero seat"
    );
    assert!(
        code.contains("let ir_ty = self.lowerer.lower_type(ty)?;")
            && code.contains("Type::Ptr(Box::new(QualType::new(ir_ty.clone())))"),
        "D418: Store width comes from the target pointer type"
    );
}

/// Shape test: the class-construction and array-allocation arms stay intact;
/// this round only adds the non-class scalar arm.
#[test]
fn d418_class_and_array_new_arms_are_untouched() {
    let s = include_str!("cpp/lower_ir.rs");
    let code = s.split("\n#[cfg(test)]\nmod tests").next().unwrap_or("");
    assert!(
        code.contains("if elided_src.is_some()")
            && code.contains(
                "self.ctor_call_required(*class_id, ctor, CtorVariant::Complete, args)?"
            ),
        "the class ctor gate must stay, now via the shared ctor_call_required"
    );
    assert!(
        code.contains("// array new: size = sizeof(T) * count") && code.contains("if !is_array {"),
        "array new keeps its own size path; the new arm is scalar-only"
    );
    assert!(
        code.contains("fn ctor_call_required(")
            && code.contains("self.has_ctor_definition(class, variant)"),
        "no undefined <class>_ctor_complete symbol may be introduced without sema's ctor"
    );
}

/// Shape test: the D141/D142 sema experiment is fully reverted — a widening
/// of `build_class_temporary` regressed 11 seats and must not come back
/// silently.
#[test]
fn d418_the_reverted_sema_experiment_left_no_trace() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("} else if self.class_is_aggregate(class_id) && self.class_needs_construction(class_id) {"),
        "D405's condition stays as it was; D141/D142 need a dedicated round"
    );
    assert!(
        !s.contains("**D141 / D142**"),
        "no leftover comment from the reverted widening"
    );
}

/// Residual (honest ledger): D418 is green, the still-red households stay
/// recorded rather than being silently closed.
#[test]
fn d418_residual_households_are_documented() {
    let ledger = include_str!("../docs/cpp_native_gcc_ledger_local.md");
    assert!(
        ledger.contains("- [x] 🟢 **D418**"),
        "D418 is closed against real g++ 15.3.0"
    );
    // D142 and D141 were closed by the following rounds (d142_books.rs /
    // d141_books.rs).
    for id in ["D420", "D519", "D651", "D786"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger and must not be silently closed"
        );
    }
}
