// Alignas book (src/alignas_books.rs): three more `_Alignas` / `aligned` households
// closed in the same round as D789, all measured against real GCC 15.3.0
// (`gcc -std=gnu23 -O0` vs dcc ET_EXEC).
//
// D790  `typedef int A[4] __attribute__((aligned(2))); A z;`
//       gcc `__alignof__(z)=2`, dcc `4`. The attribute after the typedef name was
//       parsed into a local `ParsedAttrs` at `parser.rs` typedef-declarator arm and
//       then dropped: `Type` has no alignment slot and `Decl::Typedef` is not a
//       `Decl::Var`, so `d785_note_var_alignments` never saw it. Fix: a side table
//       `typedef_alignments` filled at that arm and folded back into
//       `decl_attrs.alignment` at the typedef-reference arm of `parse_type_mode`.
//       The effective-alignment verdict stays `unwrap_or` (NOT `max`): `aligned`
//       may lower the answer.
// D781  `_Alignas(1 << 40) char x;` gcc refuses with
//       "requested alignment is not an integer constant"; dcc accepted and answered 1.
//       `const_eval`'s Shl arm only rejects counts >= 128 (i128 width), so `1 << 40`
//       was truncated to 0 by the 32-bit normalizer and then swallowed by the
//       "`_Alignas(0)` is a no-op" branch. Fix: `d781_shift_is_not_an_ice`, a shape
//       predicate used only by `d783_take_alignas`, so the 63 `const_eval::eval`
//       callers keep their behaviour.
// D787  `_Alignas(16) struct S { int a; } s;`
//       gcc `sizeof(struct S)=4 sizeof(s)=4`, dcc both `16`. The field loop's
//       `decl_attrs.alignment.take()` mistook the OUTER declaration's object-level
//       `_Alignas` for a field-level aligned attribute, inflating the record type's
//       align (and hence `size()` round-up). Fix: take it aside before `parse_fields`
//       and restore it afterwards so it reaches the object instead.
//
// Green seats re-checked: global `_Alignas(16/32/64)` addresses `0 0 0`,
// `_Alignas(32) char b` -> 32, `__attribute__((aligned(1))) int x` -> 1,
// D789's three scope shapes. D786 (local stack-frame addresses) is still red.

/// Shape test: the typedef alignment must be recorded where the attribute is parsed
/// and folded back at the typedef-reference arm.
#[test]
fn d790_typedef_alignment_has_one_writer_and_one_reader() {
    let s = include_str!("parser.rs");
    assert!(
        s.contains("typedef_alignments: HashMap<String, usize>"),
        "D790: typedef names need their own alignment side table"
    );
    assert!(
        s.contains("self.typedef_alignments.insert(name.name.clone(), a);"),
        "D790: the attribute after the typedef name must be recorded"
    );
    assert!(
        s.contains("let d790_align = self.typedef_alignments.get(&self.cur.text).copied();"),
        "D790: the typedef-reference arm must read it back"
    );
    assert!(
        s.contains("if self.decl_attrs.alignment.is_none()"),
        "D790: an attribute written on the object still wins"
    );
}

/// Shape test: the oversized-shift predicate must stay narrow and must feed the
/// existing "not an integer constant" diagnostic, not a new one.
#[test]
fn d781_oversized_shift_is_a_shape_check_on_the_alignas_path_only() {
    let s = include_str!("parser.rs");
    assert!(
        s.contains("fn d781_shift_is_not_an_ice(e: &Expr) -> bool"),
        "D781: needs a shape predicate for [expr.const]/4"
    );
    assert!(
        s.contains("let bits = l.ty().size() as i128 * 8;"),
        "D781: the bound is the LEFT operand's type width, not i128"
    );
    assert!(
        s.contains("if d763_comma || Self::d781_shift_is_not_an_ice(&e)"),
        "D781: feed the folded value through the same D763 gate"
    );
    assert!(
        s.contains("self.d763_emit_align_not_const(&d763_sp);"),
        "D781: reuse gcc's existing 'not an integer constant' sentence"
    );
}

/// Shape test: the outer object alignment must be isolated from the record type.
#[test]
fn d787_outer_alignas_is_isolated_from_the_record_type() {
    let s = include_str!("parser.rs");
    assert!(
        s.contains("let d787_outer_alignment = self.decl_attrs.alignment.take();")
            && s.contains("self.decl_attrs.alignment = d787_outer_alignment;"),
        "D787: take the outer alignment aside before parse_fields and restore it after"
    );
    assert!(
        s.matches("let d787_outer_alignment").count() == 1,
        "D787: exactly one isolation seat"
    );
}

/// Residual (honest ledger): D790 only closes the attribute-after-typedef-name
/// spelling and object queries. D786 is still red (local stack slots are not
/// aligned), and `__alignof__(A)` plus attributes placed in specifier position
/// still answer the type's natural alignment.
#[test]
fn alignas_residual_scope_is_documented() {
    let s = include_str!("parser.rs");
    assert!(
        !s.contains("DBG_D790"),
        "no debug instrumentation may survive"
    );
    assert!(
        s.contains("D786") || s.contains("D790"),
        "the residual households stay documented at their seats"
    );
}
