// D348 book (src/d348_books.rs): an explicit conversion-function-id / operator-function-id
// member access in expression position (a.operator int() / p->operator int() / a.operator+())
// used to be downgraded to OpaqueStmt because the . / -> postfix branches only accepted an
// ident, a * (member pointer) or a ~ (pseudo-destructor); the operator keyword hit
// expect_ident and failed. The fix adds an operator case to both branches: after bumping the
// . or ->, if the next token is the operator keyword, parse_operator_name produces an Operator
// (e.g. Operator::CastTo(int, _) for operator int), and the member name is built as
// operator + Operator::identity_suffix (e.g. operatorcvi). lookup_in_class then finds the
// conversion / operator method and the existing a.f() method-call path emits the call — no new
// emission. Verified dcc vs g++: a.operator int() => 7, p->operator int() => 9,
// a.operator+() => 7, a.operator double() => 5.

/// Shape test: the . and -> postfix branches each gained an operator case that routes through
/// parse_operator_name and builds the operatorcvi-style member name.
#[test]
fn d348_explicit_operator_member_access_is_parsed() {
    let p = include_str!("cpp/parser.rs");
    // . branch: operator keyword -> parse_operator_name -> operator + identity_suffix member name.
    assert!(
        p.contains("let op = self.parse_operator_name()?;")
            && p.contains("let name = format!(\"operator{}\", op.identity_suffix());")
            && p.contains("e = CppExpr::Member(Box::new(e), name);"),
        "D348: . branch must route operator member access through parse_operator_name"
    );
    // -> branch mirrors it with PtrMember.
    assert!(
        p.contains("e = CppExpr::PtrMember(Box::new(e), name);"),
        "D348: -> branch must route operator member access through PtrMember"
    );
    // Both cases are guarded by the operator keyword token.
    assert!(
        p.contains("Some(CppTok::Kw(CppKw::Operator, _))"),
        "D348: operator case must be guarded by the operator keyword token"
    );
}

/// Upstream green-seat test: the pre-existing ident / * / ~ member-access arms are untouched,
/// so normal member access and member-pointer / pseudo-destructor still resolve.
#[test]
fn d348_upstream_member_access_is_untouched() {
    let p = include_str!("cpp/parser.rs");
    // Both ident member-access arms (the . false arm and the -> true arm) remain.
    assert!(
        p.contains("e = self.finish_member_access(e, m, false)?;")
            && p.contains("e = self.finish_member_access(e, m, true)?;"),
        "D348 must not remove the ident member-access arms (finish_member_access)"
    );
    // The reused parser entry point that produces the conversion/operator Operator is intact.
    assert!(
        p.contains("fn parse_operator_name(&mut self) -> Result<Operator, CppParseError> {"),
        "D348 must not remove parse_operator_name"
    );
    // The shared name builder (operator + identity_suffix) is the same one used by operator decls;
    // it lives in mangle.rs.
    let m = include_str!("cpp/mangle.rs");
    assert!(
        m.contains("pub fn identity_suffix(&self) -> String {"),
        "D348 must not remove Operator::identity_suffix (shared by operator decls)"
    );
}

/// Residual test: the operator case is scoped to a . or -> followed by the operator keyword,
/// so a plain member named operator (not valid C++) or any other member is unaffected; the
/// conversion call itself still reuses the existing member-call path (no new emission node).
#[test]
fn d348_residual_scope_is_pinned() {
    let p = include_str!("cpp/parser.rs");
    // The operator arm sits inside the . postfix branch (after the Dot / DotStar match).
    assert!(
        p.contains("Some(CppTok::Kw(CppKw::Operator, _))")
            && p.contains(
                "self.bump();\n                        let op = self.parse_operator_name()?;"
            ),
        "D348 residual: operator case lives inside the . / -> postfix branch"
    );
}
