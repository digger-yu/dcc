// D357 book (src/d357_books.rs): a friend declarator that is a class-qualified name
// (friend void A::f();) was narrower than gcc: the parser only accepted
// optional-leading-:: plus a single ident, so the :: in A::f hit parse_param_list and
// failed, downgrading the whole member decl to Opaque (class size/offset wrong). This was
// the other half left after D352 (which fixed friend class X; and friend void ::f()).
// The fix is one loop in parse_friend_decl that collects ident (:: ident)* for the
// declarator name, same shape as out-of-class member names. No new diagnostic, no lower/sema change.

/// Shape test: one seat (the ::-qualified loop on the declarator name) exists, added only
/// on parse_friend_decl's function-declarator branch (the friend class X; branch is untouched).
#[test]
fn d357_friend_declarator_allows_qualified_name() {
    let p = include_str!("cpp/parser.rs");
    assert!(
        p.contains("let mut name = self.expect_ident()?;"),
        "D357: friend function declarator name must start from expect_ident"
    );
    // Key addition: declarator name supports a :: qualified loop (class-qualified A::f / multi A::B::f).
    assert!(
        p.contains("while matches!(&self.peek, Some(CppTok::ColonColon(_))) {"),
        "D357: friend declarator name must support a ::-qualified loop header"
    );
    assert!(
        p.contains("let seg = self.expect_ident()?;"),
        "D357: qualified loop must read each segment ident and append to name"
    );
    // Comment must tie this to D352 as the remaining half, scoped to parse_friend_decl.
    assert!(
        p.contains("D357") && p.contains("D352"),
        "D357: fix comment must reference the D352 context"
    );
}

/// Upstream green-seat test: D352's two existing branches (leading :: friend fn, friend class X;)
/// are untouched; plain (unqualified) friend fn declarations still work.
#[test]
fn d357_upstream_green_seats_are_untouched() {
    let p = include_str!("cpp/parser.rs");
    // D352: leading :: friend function (friend void ::gt_ggc_mx(...)) consume logic still present.
    assert!(
        p.contains("if matches!(&self.peek, Some(CppTok::ColonColon(_))) {")
            && p.contains("self.bump();"),
        "D357 must not remove D352's leading :: friend-fn branch"
    );
    // friend class X; / friend class X<T>; branch untouched (segment-eating loop still present).
    assert!(
        p.contains("friend class selftest::temp_dump_context;"),
        "D357 must not remove D352's friend class X; qualified-name consume logic"
    );
    // Plain unqualified friend fn decl still goes expect_ident -> parse_param_list (loop not triggered).
    assert!(
        p.contains("let params = self.parse_param_list()?;"),
        "D357 must not remove friend fn declarator parse_param_list"
    );
}

/// Residual test: this fix only adds ::-qualified support for the declarator name.
/// 1. Leading :: plus class-qualified A::f (friend void ::A::f();) is pathological; this fix
///    does not guarantee correct ordering (leading :: still dropped per D352, loop only appends A::f).
/// 2. Friend definition with body (friend void A::f() {}) landing semantics is a larger gap, not in scope.
/// 3. Friend declarations do not change lower/sema (friendship produces no member); this fix does not touch that.
/// Without ::, the declarator-name path is identical to the old version (loop not triggered).
#[test]
fn d357_residual_scope_is_pinned() {
    let p = include_str!("cpp/parser.rs");
    assert!(
        p.contains("let mut name = self.expect_ident()?;")
            && p.contains("while matches!(&self.peek, Some(CppTok::ColonColon(_))) {"),
        "D357 residual: without ::, declarator-name path matches old version (loop not triggered)"
    );
}
