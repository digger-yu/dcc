// D789 book (src/d789_books.rs): `__alignof__(object)` used to keep the most
// recent same-named declaration after its block had ended.
//
// `var_alignments` was a flat `HashMap<String, usize>`: `d785_note_var_alignments`
// overwrote by name, and `d870_fold_alignof_operand` folded `__alignof__` to that
// value during parsing. Measured against real GCC 15.3.0:
//   char c; void f(void) { _Alignas(64) char c; ... }   gcc `in 64 / out 1`, dcc `64 / 64`
//   reverse (outer _Alignas(32), inner plain char)       gcc `in 1 / out 32`, dcc `1 / 1`
//
// Fix: the table is now a stack of `(scope_id, align)` layers. Writing appends the
// current `ScopeChain::cur_id()`; reading walks the layers backwards and only
// accepts one whose block identity is still on `locals.ids`. No push/pop hook
// changes are needed -- an exited block simply stops being visible, and the read
// falls back to the enclosing declaration (or to `AlignofExpr` / `Type::align()`
// when no layer survives). `func_alignments` keeps its priority.
//
// Verified with real gcc 15.3.0 (-std=gnu23 -O0, dcc ET_EXEC):
//   `in 64 / out 1`, `in 1 / out 32`, siblings `a 64 / b 8 / out 1` all SAME,
//   plus the D785 green seats `_Alignas(32) char b` -> 32 and
//   `__attribute__((aligned(1))) int x` -> 1 unchanged.

/// Shape test: the alignment table must be scoped, not flat.
#[test]
fn d789_alignment_table_is_a_layer_stack() {
    let s = include_str!("parser.rs");
    let code = s.split("\n#[cfg(test)]").next().unwrap_or("");
    assert!(
        code.contains("var_alignments: HashMap<String, Vec<(usize, usize)>>"),
        "D789: a flat name table permanently overwrites the enclosing declaration"
    );
    assert_eq!(
        code.matches("var_alignments: HashMap<String, Vec<(usize, usize)>>")
            .count(),
        1,
        "D789: exactly one table declaration"
    );
    assert!(
        s.contains(".push((scope_id, eff));"),
        "D789: writing must append a layer rather than insert by name"
    );
}

/// Shape test: reading must filter by a still-live block identity, and that
/// predicate must come from the existing scope chain (no second scope book).
#[test]
fn d789_read_skips_exited_blocks() {
    let s = include_str!("parser.rs");
    assert!(
        s.contains("fn has_scope(&self, id: usize) -> bool")
            && s.contains("self.ids.contains(&id)"),
        "D789: visibility must be asked of the one scope chain, not a parallel table"
    );
    assert!(
        s.contains("self.locals.has_scope(*scope_id)")
            && s.contains("layers.iter().rev().find_map"),
        "D789: pick the innermost layer whose block is still on the stack"
    );
    assert!(
        s.contains("let scope_id = self.locals.cur_id();"),
        "D789: each declaration must record the block it was written in"
    );
    assert!(
        s.contains(".unwrap_or_else(|| Expr::AlignofExpr"),
        "D789: with no visible layer, fall back to the type's natural alignment"
    );
}

/// Green-seat regression: D785's "one table, two readers, one fold site" bookkeeping
/// must survive the change (the readers still sit in the two declarator loops).
#[test]
fn d789_d785_green_seats_untouched() {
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
            .matches("self.d785_note_var_alignments(&ds);")
            .count(),
        2,
        "D789: must not add a third reader"
    );
    assert_eq!(
        code_only.matches("fn d785_note_var_alignments(").count(),
        1,
        "D789: must not add a second writing seat"
    );
    assert_eq!(
        code_only.matches("fn d870_fold_alignof_operand(").count(),
        1,
        "D789: must not add a second fold site"
    );
    assert_eq!(
        code_only
            .matches("let eff = v.alignment.unwrap_or_else(|| v.ty.align()).max(1);")
            .count(),
        1,
        "D789: effective-alignment verdict stays single-seated (not max)"
    );
}

/// Residual (honest ledger): this fixes only the flat-table lookup. The other
/// `_Alignas` households measured in the same round are still red: D781
/// (`_Alignas(1 << 40)` should be rejected), D786 (local stack-frame addresses),
/// D787 (`_Alignas` inflates the recorded type's sizeof), D790 (aligned attribute
/// on a typedef). D765 (global layout) was re-measured as already matching gcc.
#[test]
fn d789_residual_alignas_households_are_documented() {
    let s = include_str!("parser.rs");
    assert!(s.contains("D789"), "D789 residual: the fix must record its scope in the parser");
    assert!(
        !s.contains("self.var_alignments.insert(v.name.name.clone(), eff);"),
        "D789 residual: the flat overwrite-by-name write must not come back"
    );
}
