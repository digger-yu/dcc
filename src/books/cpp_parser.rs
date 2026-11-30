// 册 `cpp_parser`：转换函数 id、限定名声明符、type-id 数组后缀、重复 cv 限定符。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// D348 book (src/books/cpp_parser.rs): an explicit conversion-function-id / operator-function-id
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
    let p = include_str!("../cpp/parser.rs");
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
    let p = include_str!("../cpp/parser.rs");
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
    let m = include_str!("../cpp/mangle.rs");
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
    let p = include_str!("../cpp/parser.rs");
    // The operator arm sits inside the . postfix branch (after the Dot / DotStar match).
    assert!(
        p.contains("Some(CppTok::Kw(CppKw::Operator, _))")
            && p.contains(
                "self.bump();\n                        let op = self.parse_operator_name()?;"
            ),
        "D348 residual: operator case lives inside the . / -> postfix branch"
    );
}

// D357 book (src/books/cpp_parser.rs): a friend declarator that is a class-qualified name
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
    let p = include_str!("../cpp/parser.rs");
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
    let p = include_str!("../cpp/parser.rs");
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
    let p = include_str!("../cpp/parser.rs");
    assert!(
        p.contains("let mut name = self.expect_ident()?;")
            && p.contains("while matches!(&self.peek, Some(CppTok::ColonColon(_))) {"),
        "D357 residual: without ::, declarator-name path matches old version (loop not triggered)"
    );
}

// 🔴 `D359` 册（`src/books/cpp_parser.rs`）—— `sizeof` / `alignof` 的 **type-id** 实参若带数组后缀
// `T[N]`（如 `sizeof(int[3])` / `sizeof(int[2+1])`），dcc 整条降级成 `OpaqueStmt`，g++ 交整型常量
// （12 / 12）。根因：`parse_mangle_type` → `finish_type_layers` 没有 `LBracket` 臂（声明里的 `[N]` 由
// 声明符路径各收），于是 type-try 支路吃到 `int` 后 `)` 没到、回滚走表达式路径、`int[3]` 当表达式
// 也错 → OpaqueStmt。修复只在 `sizeof`/`alignof` 的 type-try 支路补吃尾随数组维度，绝不改全局
// 类型解析（避免波及 `new T[N]` / 模板实参）。不增诊断码、不另立宽度表。

/// 形状本：一座判据（`parse_type_id_array_suffix`）唯一存在，且只挂在 `sizeof`/`alignof` 的
/// type-try 支路上；数组边界用既有的 `fold_int_const_expr` 常量折叠（与 `sizeof(g[0])` 同一张真源）。
#[test]
fn d359_sizeof_array_type_id_suffix_is_parsed() {
    let p = include_str!("../cpp/parser.rs");
    // 补吃数组维度的唯一真源。
    assert!(
        p.contains("fn parse_type_id_array_suffix("),
        "D359: 缺少 parse_type_id_array_suffix"
    );
    // type-try 支路确实接上了它。
    assert!(
        p.contains("self.parse_type_id_array_suffix(base)"),
        "D359: sizeof/alignof type-try 支路未接上数组后缀解析"
    );
    // 边界折成 usize 用的是既有常量折叠器，不另立。
    assert!(
        p.contains("fold_int_const_expr(&bound)"),
        "D359: 数组边界必须走 fold_int_const_expr，不另立折叠器"
    );
    // 维度包进 Array 变体。
    assert!(
        p.contains("MangleType::Array(Box::new(ty), n)"),
        "D359: 数组后缀必须包成 MangleType::Array"
    );
}

/// 上游绿座连坐本：本户只动 `sizeof`/`alignof` 的 type-try 支路，且不改全局 `parse_mangle_type`
/// / `finish_type_layers`。值名形式（`sizeof(g[0])` / `sizeof(*g)`）仍走表达式路径——那一支靠
/// 「基类型是未知名 `Class(x)` 时不认数组后缀」的闸门守住，回滚到 `parse_expr`。
#[test]
fn d359_upstream_green_seats_are_untouched() {
    let p = include_str!("../cpp/parser.rs");
    // 值名形式（D358 修好的 `sizeof(g[0])`）仍保留表达式回退路径。
    assert!(
        p.contains("let e = self.parse_expr()?;"),
        "D359 不许摘掉 sizeof/alignof 的表达式回退路径 (D358 的 sizeof(g[0]) 依赖它)"
    );
    // 闸门：基是未知名 Class 时不当数组 type-id 认（否则 `g[0]` 会被误读成 `Array(Class g, 0)`）。
    assert!(
        p.contains("MangleType::Class(n) => self.is_known_type_name(n)"),
        "D359: 必须用 is_known_type_name 闸门把值名挡在数组 type-id 之外"
    );
    // 全局类型解析入口本身未被改动形状。
    assert!(
        p.contains("fn parse_mangle_type_depth("),
        "D359 不许动全局 parse_mangle_type 入口"
    );
}

/// 残面本：本户只补「type-id 带常数数组后缀」这一格。边界必须是**非负常量表达式**
/// （`2+1` 之类能折），不是常量则回滚走表达式路径（与 D358 同一条回退）；多维 `T[N][M]` 由
/// 循环逐层包。右值临时 / 非类型实参（`sizeof(S())`）不属本户，交给既有逻辑。
#[test]
fn d359_residual_scope_is_pinned() {
    let p = include_str!("../cpp/parser.rs");
    // 边界非非负常量时硬错（随后由调用方回滚到表达式路径），不静默给 0。
    assert!(
        p.contains("array bound in type-id is not a non-negative constant expression"),
        "D359 残面本：非非负常量边界须显式报错而非静默归 0"
    );
    // 多维由循环逐层包进 `Array`（边界每维各折）。
    assert!(
        p.contains("MangleType::Array(Box::new(ty), n)"),
        "D359 残面本：数组后缀必须包成 MangleType::Array（支撑多维 T[N][M]）"
    );
}

// 🔴 `D670` 册（`src/books/cpp_parser.rs`）—— 同一 cv 限定符序列里重复同一限定符
// （`int * __restrict __restrict` / `int const const` / `int * const const`）dcc 旧版静默收下并
// 写出产物，g++ 交 `duplicate cv-qualifier` / `duplicate 'const'`。修复只在「说明符圈」与
// 「声明符层循环」两座里加重复检测，不增诊断码、不另立宽度表。

/// 形状本：两座判据（说明符前置圈 + `finish_type_layers` 层循环）都加了重复检测，且 `__restrict`
/// 用独立 `seen_restrict` / 同层 `pending` 跟踪、随每层 `*` 清零。
#[test]
fn d670_duplicate_cv_detected_in_both_seats() {
    let s = include_str!("../cpp/parser.rs");
    // D670 三枚错误信息唯一存在（一套在说明符前置圈、一套在层循环）。
    assert!(s.contains("duplicate cv-qualifier"), "D670: 重复 __restrict 信息缺失");
    assert!(s.contains("duplicate 'const'"), "D670: 重复 const 信息缺失");
    assert!(s.contains("duplicate 'volatile'"), "D670: 重复 volatile 信息缺失");
    // 层循环里 const/volatile 同层重复靠 pending 的位检测（与 M30.2 同一 pending）。
    assert!(
        s.contains(
            "if (cv.is_const && pending.is_const) || (cv.is_volatile && pending.is_volatile)"
        ),
        "D670: finish_type_layers 里同层 const/volatile 重复检测缺失"
    );
    // __restrict 不占 CvBits，单独 seen_restrict 跟踪，且每层 `*` 清零（与 pending 同边界）。
    assert!(
        s.contains("seen_restrict = false; // 新的一层"),
        "D670: 每层清零 seen_restrict 缺失"
    );
    // 说明符前置圈也用 seen_cv 跟踪，保证 `const const int` 这类被拒。
    assert!(
        s.contains("seen_cv = seen_cv.union_with(CvBits::CONST)"),
        "D670: 前置圈 seen_cv 跟踪缺失"
    );
}

/// 上游绿座连坐本：D661 钉的「`const`/`volatile` 合进同一圈、`finish_type_layers` 一义两读者」
/// 不被本户破坏（那一条由 `d661_*_books` 自己钉，本户不重钉以免与测试模块内的字符串字面量冲突）；
/// D665 的「restrict 只限定指针」问句仍在两座里，既有 cv 合并逻辑 (`pending.union_with`) 保留。
#[test]
fn d670_upstream_green_seats_are_untouched() {
    let s = include_str!("../cpp/parser.rs");
    // D665 问句在两座里都还在（非指针说明符上的 __restrict 仍交 invalid use）。
    assert!(
        s.contains("invalid use of '__restrict': 它限定的类型说明符"),
        "D665: restrict 落非指针的问句不许被本户摘掉"
    );
    // 既有 cv 合并逻辑保留：const/volatile 仍走 CvBits::union_with。
    assert!(
        s.contains("pending = pending.union_with(cv)"),
        "D670 不许摘掉 M30.2 的 cv 合并逻辑"
    );
    // 层循环里 __restrict 臂的 D665 非指针问句仍排在重复检测之后（先查重复、再查非指针）。
    assert!(
        s.contains("non_pointer_spec.as_deref().filter(|_| !pointer_layer_seen)"),
        "D665: 指针层上的非指针问句不许被本户摘掉"
    );
}

/// 残面本：局部声明 lookahead（`is_local_var_decl_start_impl`）的声明符形状判定也要跳过
/// `__restrict`，否则 `int * __restrict p` 会被判成「不是声明」而降级 OpaqueStmt——这是让本户
/// 在局部作用域能走到 `finish_type_layers` 检测的前提。原型 `int * __restrict gp`（全局）本就
/// 走通；此处只钉「局部 lookahead 也认得它」。
#[test]
fn d670_local_lookahead_also_skips_restrict() {
    let s = include_str!("../cpp/parser.rs");
    let fn_start = s
        .find("fn is_local_var_decl_start_impl")
        .expect("D670: 局部声明 lookahead 函数缺失");
    let fn_end = s[fn_start..]
        .find("\n    #[test]")
        .map(|o| fn_start + o)
        .unwrap_or(s.len());
    let body = &s[fn_start..fn_end];
    // 声明符形状那一圈现在把 KwRestrict 也算进「可跳过」集合。
    assert!(
        body.contains("kind: TokKind::KwRestrict,"),
        "D670: 局部 lookahead 的声明符形状判定不许漏掉 __restrict"
    );
}
