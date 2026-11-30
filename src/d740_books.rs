// D740 book (src/d740_books.rs): array compound literals decaying at an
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
    let s = include_str!("cpp/parser.rs");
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
    let s = include_str!("cpp/lower_ir.rs");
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
    let s = include_str!("cpp/lower_ir.rs");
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
    let s = include_str!("cpp/lower_ir.rs");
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
    let s = include_str!("parser.rs");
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
        s.contains("designator: Designator::Field(f)") && s.contains("fld.name == f.name"),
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
    let code = include_str!("parser.rs")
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
    let cpp = include_str!("cpp/lower_ir.rs");
    assert!(
        cpp.contains("is not yet supported"),
        "D740 residual: unsupported aggregate-element shapes must fail loudly"
    );
}
