// 册 `cpp_lower_ir`：new 初始化、复合赋值写回、虚基调整、条件表达式赋值、复合字面量。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// D418 book (src/books/cpp_lower_ir.rs): scalar new initialization, measured against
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
    let s = include_str!("../cpp/lower_ir.rs");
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
            && code.contains("Type::Ptr(TyBox::new(QualType::new(ir_ty.clone())))"),
        "D418: Store width comes from the target pointer type"
    );
}

/// Shape test: the class-construction and array-allocation arms stay intact;
/// this round only adds the non-class scalar arm.
#[test]
fn d418_class_and_array_new_arms_are_untouched() {
    let s = include_str!("../cpp/lower_ir.rs");
    let code = s.split("\n#[cfg(test)]\nmod tests").next().unwrap_or("");
    assert!(
        code.contains("if elided_src.is_some()")
            && code
                .contains("self.ctor_call_required(*class_id, ctor, CtorVariant::Complete, args)?"),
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
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("} else if self.class_is_aggregate(class_id) && self.class_needs_construction(class_id) {"),
        "D405's condition stays as it was; D141/D142 need a dedicated round"
    );
    assert!(!s.contains("**D141 / D142**"), "no leftover comment from the reverted widening");
}

/// Residual (honest ledger): D418 is green, the still-red households stay
/// recorded rather than being silently closed.
#[test]
fn d418_residual_households_are_documented() {
    let ledger = include_str!("../../docs/reference/cpp_native_gcc_ledger_local.md");
    assert!(ledger.contains("- [x] 🟢 **D418**"), "D418 is closed against real g++ 15.3.0");
    // D142 and D141 were closed by the following rounds (d142_books.rs /
    // d141_books.rs).
    for id in ["D420", "D519", "D651", "D786"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger and must not be silently closed"
        );
    }
}

// D531 book (src/books/cpp_lower_ir.rs): `*(A + k) op= v` used to read correctly but drop
// the write. The root is **not** the array-to-pointer decay site (two earlier
// experiments there were both reverted, see docs/reference/cpp_native_gcc_ledger_local.md D531).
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let rebuild = include_str!("../ssa/expr_rebuild.rs");
    assert!(
        rebuild.contains("Type::Func(..) => Type::Ptr(TyBox::new(QualType::new(t.clone())))")
            && rebuild.contains("other => other.clone()"),
        "D531: infer_binop_type's decay must still leave Array operands alone"
    );
    let agg = include_str!("../codegen/x86_64/emit/expr/aggregate.rs");
    assert!(
        agg.contains("ty.has_vla() || sz > 8") && !agg.contains("!matches!(sz, 1 | 2 | 4 | 8)"),
        "D531: value_is_whole_copy must not be widened as a workaround"
    );
    let lower = include_str!("../cpp/lower_ir.rs");
    assert!(
        !lower.contains("fn decayed_array_operand("),
        "D531: the reverted shared-decay experiment must not come back"
    );
}

/// Green-seat regression: sema still reads `ca + 1`'s cv from the array operand
/// (D538 station); changing the SSA type identity must not move sema's seat.
#[test]
fn d531_sema_array_cv_seat_untouched() {
    let s = include_str!("../cpp/sema.rs");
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
        "../../tests/fixtures/cpp_abi_lifecycle/d531_pointer_arithmetic_result_is_a_pointer.cpp"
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
        "../../tests/fixtures/cpp_abi_lifecycle/d531_pointer_arithmetic_result_is_a_pointer.cpp"
    );
    assert!(
        f.contains("不许动的对照格"),
        "D531 residual: the fixture must spell out the untouched control seats"
    );
    let lower = include_str!("../cpp/lower_ir.rs");
    assert!(
        lower.contains("D531: [conv.array] 在 HIR 里没有显式节点"),
        "D531 residual: the fix must record why it stops at the dest type"
    );
}

// D546 book (src/books/cpp_lower_ir.rs): binding a reference (or pointer) to a *virtual* base subobject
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let s = include_str!("../cpp/lower_ir.rs");
    // The binding path defers entirely to lower_vbase_adjust_operand (which reads the vbtable),
    // so it must not recompute or hard-code any offset here.
    assert!(
        s.contains("adjusted = self.lower_vbase_adjust_operand(adjusted, from, to, &target_ll)?;"),
        "D546 residual: binding axis must not recompute vbase offsets (delegates to vbtable read)"
    );
}

// D636 book (src/books/cpp_lower_ir.rs): a conditional expression used as an assignment target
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let s = include_str!("../cpp/lower_ir.rs");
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
    let s = include_str!("../cpp/lower_ir.rs");
    // The arm returns the written value (rhs); it does not synthesize a phi of branch addresses,
    // so address-of-conditional-lvalue (a constraint-violating edge) is not newly claimed here.
    assert!(
        s.contains("return Ok(rhs);"),
        "D636 residual: conditional-lvalue assignment delivers the written value (no address phi)"
    );
}

// D740 book (src/books/cpp_lower_ir.rs): array compound literals decaying at an
// **initializer element position**, plus the C++ native compound-literal path.
//
// The original D740 (logged at the D735 station) is the **C front end**: D730/D735
// put the "same type => fold to its init list / pointer eats array => take its own
// address" verdict only on a *declarator's* initializer (three readers). An array
// compound literal nested inside an initializer list was never visited, so
//   int *a[2] = { (int[]){1,2}, (int[]){3,4} };
// emitted a bare literal into static storage => SIGSEGV on first access (gcc emits
// `__compound_literal.N` + a `.quad` relocation). `d730_unwrap_direct_compound_lit`
// now descends into `Expr::InitList` items using the element/field target type,
// reusing the one verdict via `d730_fold_one_compound_lit`.
//
// The same round also fixed the C++ native backend's compound literals (a separate
// shape that was previously `OpaqueStmt` / segfaulting) -- see below.
//
// Before this fix `int* p = (int[]){1,2,3};` degraded the whole declaration to
// `OpaqueStmt` (parser could not parse an array type-id with an empty `[]` bound),
// and even the scalar form `int x = (int){5};` parsed but segfaulted at runtime.
//
// Four disjoint causes, all now fixed:
//   1. `parse_mangle_type` has no `[N]` arm (declarator paths own array dims), so
//      the cast-detection branch now parses trailing `[N]` / empty `[]` itself and
//      keeps the `Cast(Array, InitList)` shape (TypedInitList is rejected by sema's
//      initialization check as «invalid conversion from 'int' to 'int *'»).
//   2. `CxxType::Array(_, None)` decays to `Ptr(elem)` via `lower_type`, so the
//      `HirExprKind::Cast` arm rebuilds `Type::Array` explicitly and infers the
//      bound from the initializer element count.
//   3. `lower_init_list` used `IndexStore`+`AddrOf` even for a scalar target; the
//      scalar form is a prvalue and now simply yields its single element value.
//   4. `AddrOf { base }` rebuilds the `Ident` with a scalar pointee type, so the
//      decay produced the first element value instead of the address; `IndexAddr`
//      (= `&tmp[0]`) keeps the array operand type and codegen takes a real address.
//
// Verified dcc vs g++ (native built-in linker; return value as exit status):
//   `(int[]){1,2,3}` -> 3, `(int[]){10,20,30,40}` -> 50, `(int[3]){5,6,7}` -> 6,
//   `(int){7}` -> 7, two compound literals -> 25, expression elements -> 12,
//   function argument `f((int[]){7,8,9})` -> 8, `(char[]){65,66,0}` -> 66.
// Regressions checked: `int arr[3]={1,2,3}` -> 2, `int m[2][2]={{1,2},{3,4}}` -> 4,
// `S arr[2]={{1,2},{3,4}}` -> 4, `char l1[]="hello"` -> 101, D638 `static int&` -> 42.

/// Shape test: the parser must accept an array type-id with an (optionally empty)
/// bound in cast/composite-literal position, and keep the `Cast` node shape.
#[test]
fn d740_parser_accepts_array_type_id_in_compound_literal() {
    let s = include_str!("../cpp/parser.rs");
    assert!(
        s.contains("fn parse_type_id_array_bounds_from_bracket"),
        "D740: cast detection needs a trailing array-bound parser (parse_mangle_type has no [N] arm)"
    );
    assert!(
        s.contains("kind: TokKind::LBracket,")
            && s.contains("self.parse_type_id_array_bounds_from_bracket(ty)")
            && s.contains("if let Ok(arr_ty) ="),
        "D740: cast detection must parse `[N]`/`[]` after the base type"
    );
    assert!(
        s.contains("0 // 空 '[]': 不完整数组, 边界由初值列推断")
            || s.contains("// 空 '[]': 不完整数组"),
        "D740: empty `[]` must fold to an incomplete array bound (inferred later)"
    );
    assert!(
        s.contains("return Ok(CppExpr::Cast(arr_ty, Box::new(elems)));"),
        "D740: keep `Cast(Array, InitList)`; `TypedInitList` trips sema's init check"
    );
}

/// Shape test: the `HirExprKind::Cast` arm must rebuild the array IR type from the
/// CxxType target rather than using `expr_ty` (which is already decayed to a pointer).
#[test]
fn d740_cast_arm_rebuilds_array_type_and_infers_bound() {
    let s = include_str!("../cpp/lower_ir.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let code = compact(s);
    assert!(
        code.contains(&compact("if let CxxType::Array { to: elem, len: bound, .. } = target")),
        "D740: array compound literal must be recognized from the Cast target"
    );
    assert!(
        code.contains(&compact("let n = (*bound).unwrap_or(elems.len());")),
        "D740: incomplete bound must be inferred from the initializer element count"
    );
    assert!(
        code.contains(&compact("crate::ast::ArraySize::Const(n)")),
        "D740: an explicit `Type::Array` must be built (not `expr_ty` = Ptr)"
    );
    assert!(
        code.contains(&compact("return self.lower_init_list(&elems, &arr_ty);")),
        "D740: must materialize the temporary array and decay it to a pointer"
    );
}

/// Shape test: `lower_init_list` must (a) infer an incomplete bound, (b) treat a
/// scalar target as a prvalue value, and (c) take the address with `IndexAddr`.
#[test]
fn d740_init_list_scalar_value_and_index_addr_decay() {
    let s = include_str!("../cpp/lower_ir.rs");
    assert!(
        s.contains("Type::Array(inner, crate::ast::ArraySize::Const(0))")
            || s.contains("Type::Array(inner, 0)"),
        "D740: zero/incomplete bound must be replaced by the element count"
    );
    assert!(
        s.contains("Some(e) => self.lower_value(*e)?,"),
        "D740: a scalar compound literal must yield its single element value"
    );
    assert!(
        s.contains("kind: InstKind::IndexAddr {") && s.contains("idx: Operand::Int(0),"),
        "D740: decay must use `&tmp[0]` (IndexAddr), not AddrOf-by-name on a scalar Ident"
    );
}

/// Residual test: aggregate (braced) elements, multi-dimensional array compound
/// literals, and `sizeof` of a compound literal are out of scope. They must fail
/// loudly rather than silently writing the first element of each sub-list.
#[test]
fn d740_residual_aggregate_elements_fail_loudly() {
    let s = include_str!("../cpp/lower_ir.rs");
    assert!(
        s.contains("let has_nested_list = elems.iter().any")
            && s.contains("array compound literal with aggregate (braced) elements"),
        "D740 residual: nested braced elements must be rejected loudly, not silently miscompiled"
    );
}

/// C front end (D740 proper): the D730/D735 verdict must descend into initializer
/// **elements**, using each element's target type (array element / struct field).
#[test]
fn d740_c_initializer_elements_reuse_the_d730_verdict() {
    let s = crate::parser::PARSER_SOURCE;
    assert!(
        s.contains("if let Expr::InitList { inits, span, ty } = init {"),
        "D740: the verdict must visit initializer-list element positions"
    );
    assert!(
        s.contains("Type::Array(inner, _) => vec![inner.base.clone(); inits.len()]"),
        "D740: array elements all take the array's element type"
    );
    assert!(
        s.contains("Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _)"),
        "D740: struct/union element positions must resolve a field type"
    );
    assert!(
        s.contains("let Designator::Field(f) = &**designator else {")
            && s.contains("fld.name.as_str() == f.name.as_str()"),
        "D740: a `.field = ...` designator must use the named field's type, not position"
    );
    assert!(
        s.contains("fn d730_fold_one_compound_lit("),
        "D740: descent must reuse the single D730/D735 verdict, not add a second one"
    );
}

/// Green-seat regression: the D730 "one verdict, three readers" bookkeeping must
/// survive the descent (no new `Self::d730_unwrap_direct_compound_lit(` call sites).
#[test]
fn d740_d730_one_seat_three_readers_untouched() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("fn d730_unwrap_direct_compound_lit(")
            .count(),
        1,
        "D740: must not add a second verdict seat"
    );
    assert_eq!(
        code_only
            .matches("Self::d730_unwrap_direct_compound_lit(")
            .count(),
        3,
        "D740: element descent must not add a fourth reader"
    );
    assert_eq!(
        code_only
            .matches("if matches!(obj, Type::Ptr(_)) && matches!(cl, Type::Array(_, _)) {")
            .count(),
        1,
        "D740: decay-to-address still has exactly one emission site"
    );
}

/// Residual (honest ledger): C++ native aggregate-element / multi-dimensional /
/// sizeof(compound literal) shapes are rejected loudly and remain out of scope.
/// Verified C shapes in this round (dcc == gcc): `int *a[2]={(int[]){1,2},...}`,
/// `struct S s={(int[]){7,8}}`, designated `.p` in a union, plain arrays,
/// nested braces, designated initializers, strings, and D735's declarator form.
#[test]
fn d740_residual_scope_is_documented() {
    let cpp = include_str!("../cpp/lower_ir.rs");
    assert!(
        cpp.contains("is not yet supported"),
        "D740 residual: unsupported aggregate-element shapes must fail loudly"
    );
}
