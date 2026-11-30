// D531 book (src/d531_books.rs): `*(A + k) op= v` used to read correctly but drop
// the write. The root is **not** the array-to-pointer decay site (two earlier
// experiments there were both reverted, see docs/gcc_build_progress.md:16346).
//
// Chain of custody, measured on `/root/dcc`'s x86_64 native backend:
//   * HIR has no explicit [conv.array] node: `garr + 1` keeps the **array** type.
//   * `lower_binary_op` therefore gave the `InstKind::Bin` dest an `Array` type.
//   * `ssa/rebuild.rs` turns every dest-bearing instruction into an AST assignment
//     of that same type => `Assign { ty: Array(Int,4), .. }`.
//   * `value_is_whole_copy` sees an aggregate >8 bytes and emits `rep movsq`:
//     objdump showed `lea garr(%rip)` + `imul $4` (the pointer was correct), then
//     `mov %rax,-0xc8(%r13); mov %rdx,-0xc0(%r13); rep movsq` copying it as a
//     16-byte array into a stack slot. `Load`/`Store` shared that slot's address,
//     so `*(garr + 1) += 5` printed g++ `10` / dcc `5`.
//
// Fix: `lower_ir.rs::bin_result_ir_ty` normalizes a pointer-arithmetic `Bin` dest
// from `Array(elem, _)` to `Ptr(elem)` (preserving the element's cv). That is the
// same shape as `int* q = garr + 1`, a single-slot scalar pointer. Operand seats,
// element scaling (`imul $4`, still derived by `infer_binop_type` from the array
// operand) and sema's array cv bookkeeping are all deliberately untouched.
//
// dcc vs g++ (native, -O0): global/auto arrays, `+=`, postfix `++`, prefix `--`,
// assignment result, 2-D rows, member arrays, >8B elements all agree; pure
// assignment, `int*` bases, reference binding, pointer difference and read-only
// value faces stay green; `rep movsq` disappears from all eight probe objects.

/// Shape test: the one normalization seat must exist and must only rewrite the
/// **add/sub pointer-arithmetic** result, keeping the pointee cv.
#[test]
fn d531_bin_dest_is_normalized_to_a_pointer() {
    let s = include_str!("cpp/lower_ir.rs");
    assert!(
        s.contains("fn bin_result_ir_ty(op: BinaryOp, result_ty: &Type) -> Type"),
        "D531: the Bin dest type needs exactly one normalization seat"
    );
    assert!(
        s.contains(
            "(BinaryOp::Add | BinaryOp::Sub, Type::Array(elem, _)) => Type::Ptr(elem.clone())"
        ),
        "D531: array-typed pointer arithmetic must yield Ptr(elem), not Array"
    );
    assert_eq!(
        s.matches("fn bin_result_ir_ty(").count(),
        1,
        "D531: must not add a second normalization seat"
    );
}

/// Shape test: both Bin emitters must go through that seat. `emit_bin` is the
/// shared emitter (also used by the scalar compound-assignment fallback), and
/// `lower_binary_op` still emits its own instruction after the && / || dispatch.
#[test]
fn d531_both_bin_emitters_use_the_seat() {
    let s = include_str!("cpp/lower_ir.rs");
    assert_eq!(
        s.matches("fresh_syn(\"_tmp\", Self::bin_result_ir_ty(op, result_ty))")
            .count(),
        2,
        "D531: emit_bin and lower_binary_op must both normalize the dest type"
    );
    assert!(
        !s.contains("fresh_syn(\"_tmp\", result_ty.clone())"),
        "D531: no Bin emitter may keep the raw HIR result type"
    );
}

/// Green-seat regression: the decay-site experiments must stay reverted. In
/// particular `infer_binop_type` still decays only `Type::Func` and leaves an
/// array operand alone (that keeps `imul $4` element scaling intact), and the
/// backend's `value_is_whole_copy` predicate is unchanged.
#[test]
fn d531_decay_site_and_aggregate_predicate_untouched() {
    let rebuild = include_str!("ssa/expr_rebuild.rs");
    assert!(
        rebuild.contains("Type::Func(..) => Type::Ptr(Box::new(QualType::new(t.clone())))")
            && rebuild.contains("other => other.clone()"),
        "D531: infer_binop_type's decay must still leave Array operands alone"
    );
    let agg = include_str!("codegen/x86_64/emit/expr/aggregate.rs");
    assert!(
        agg.contains("ty.has_vla() || sz > 8") && !agg.contains("!matches!(sz, 1 | 2 | 4 | 8)"),
        "D531: value_is_whole_copy must not be widened as a workaround"
    );
    let lower = include_str!("cpp/lower_ir.rs");
    assert!(
        !lower.contains("fn decayed_array_operand("),
        "D531: the reverted shared-decay experiment must not come back"
    );
}

/// Green-seat regression: sema still reads `ca + 1`'s cv from the array operand
/// (D538 station); changing the SSA type identity must not move sema's seat.
#[test]
fn d531_sema_array_cv_seat_untouched() {
    let s = include_str!("cpp/sema.rs");
    assert!(
        s.contains("object_top_cv") && s.contains("D531"),
        "D531: sema's array-Add cv branch must stay as documented"
    );
}

/// Fixture test: the cross-check must keep the "write, then read the object back"
/// tooth. Reading only the value returned by the compound assignment would have
/// passed the broken build (D530 station learned this the hard way).
#[test]
fn d531_fixture_reads_the_object_back_after_the_write() {
    let f = include_str!(
        "../tests/fixtures/cpp_abi_lifecycle/d531_pointer_arithmetic_result_is_a_pointer.cpp"
    );
    assert!(
        f.contains("*(garr + 1) += 5;") && f.contains("printf(\"A %d\\n\", garr[1]);"),
        "D531: fixture must read garr[1] after the compound assignment"
    );
    assert!(
        f.contains("(*(garr + 2))++;") && f.contains("printf(\"B %d\\n\", garr[2]);"),
        "D531: postfix increment must be checked in memory too"
    );
    assert!(
        f.contains("int m = (*(garr + 2) += 5);")
            && f.contains("printf(\"M %d %d\\n\", m, garr[2]);"),
        "D531: the two-consumer shape (value + storage) is the broken one"
    );
    assert!(
        f.contains("(int)((garr + 2) - garr)") && f.contains("int *q = garr;"),
        "D531: element scaling and int*-based shapes are must-not-break controls"
    );
}

/// Residual (honest ledger): this seat only fixes the SSA type identity of a
/// pointer-arithmetic result. The 16 DIFF probes of the D530 sweep also include
/// D515 (named automatic storage delivery), the [expr]/4 unspecified-order faces
/// and other households; they are not claimed here.
#[test]
fn d531_residual_scope_is_documented() {
    let f = include_str!(
        "../tests/fixtures/cpp_abi_lifecycle/d531_pointer_arithmetic_result_is_a_pointer.cpp"
    );
    assert!(
        f.contains("不许动的对照格"),
        "D531 residual: the fixture must spell out the untouched control seats"
    );
    let lower = include_str!("cpp/lower_ir.rs");
    assert!(
        lower.contains("D531: [conv.array] 在 HIR 里没有显式节点"),
        "D531 residual: the fix must record why it stops at the dest type"
    );
}
