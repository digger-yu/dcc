// 🔴 `D922` 册（`src/d922_books.rs`）—— 由 `.work_tmp/st_d922/gen_d922.py`
// 从本轮 `g_post_*.jsonl`（26 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`include_str!("parser.rs")` 那几本只钉生产半）。

/// 档位读者：只换 `is_c23` 一枚旗，余按 `ParseOptions::default()`。
fn d922_read(src: &str, c23: bool) -> Vec<(char, u32, u32, String)> {
    let opts = crate::parser::ParseOptions {
        is_c23: c23,
        ..Default::default()
    };
    let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
    ds.iter()
        .map(|d| {
            let k = match d.sev {
                crate::diagnostics::Severity::Error => 'E',
                crate::diagnostics::Severity::Warning => 'W',
                crate::diagnostics::Severity::Note => 'N',
            };
            (k, d.span.line, d.span.col, d.msg.clone())
        })
        .collect()
}

fn d922_has(got: &[(char, u32, u32, String)], needle: &str) -> bool {
    got.iter().any(|x| x.3.contains(needle))
}

/// 🔴 `D922` 正面本：24 枚四档 `SAME` 形，逐枚钉 C23 / C17 及以前两档的句数与首句
/// （读数取本轮 26 形机读尺的 dcc 侧）。`G4`/`G5`/`H3` 另把本户那一对句子逐字钉住。
#[test]
fn d922_tag_redefinition_matches_gcc() {
    let cases: &[(&str, &str, usize, usize, &str)] = &[
        (
            "G1",
            "struct S { int a; }; struct S { int a; };",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G2",
            "union U { int a; }; union U { int a; };",
            0usize,
            2usize,
            "redefinition of ‘union U’",
        ),
        ("G3", "enum E { A }; enum E { A };", 0usize, 4usize, "redeclaration of ‘enum E’"),
        (
            "G4",
            "struct S { int a; } v; struct S { int a; } v;",
            0usize,
            4usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G5",
            "typedef struct S { int a; } T; typedef struct S { int a; } T;",
            0usize,
            4usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G6",
            "struct S { int a; }; struct S { int b; };",
            2usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G7",
            "struct S { int a; }; struct S s; struct S { int a; };",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G8",
            "struct S; struct S { int a; }; struct S { int a; };",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G10",
            "void f(void){ struct L { int a; }; } void g(void){ struct L { int a; }; }",
            0usize,
            0usize,
            "",
        ),
        (
            "G11",
            "struct S { int a; }; struct S { int a; } v;",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G12",
            "struct S { int a; } v; struct S { int a; };",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G13",
            "struct S { int a; }; typedef struct S S; typedef struct S S;",
            0usize,
            0usize,
            "",
        ),
        (
            "G14",
            "struct O { struct I { int x; } i; }; struct I { int y; };",
            2usize,
            2usize,
            "redefinition of ‘struct I’",
        ),
        (
            "G15",
            "struct S { int a; }; const struct S { int a; } w;",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "G16",
            "union U { int a; }; union U { int a; } u;",
            0usize,
            2usize,
            "redefinition of ‘union U’",
        ),
        (
            "G17",
            "enum E { A }; enum E e; enum E { A };",
            0usize,
            4usize,
            "redeclaration of ‘enum E’",
        ),
        (
            "G18",
            "struct S { int a; }; struct S { int a; }; struct S { int a; };",
            0usize,
            4usize,
            "redefinition of ‘struct S’",
        ),
        (
            "H1",
            "struct S { int a; }; struct S { int a; }; struct S v; struct S v;",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "H2",
            "struct S; struct S v; struct S { int a; }; struct S v;",
            0usize,
            0usize,
            "",
        ),
        (
            "H3",
            "union U { int a; } u; union U { int a; } u;",
            0usize,
            4usize,
            "redefinition of ‘union U’",
        ),
        (
            "H4",
            "struct S { int a; } v; const struct S { int a; } v;",
            2usize,
            4usize,
            "redefinition of ‘struct S’",
        ),
        (
            "H5",
            "struct S { int a; }; struct S { int a; } v; struct S v;",
            0usize,
            2usize,
            "redefinition of ‘struct S’",
        ),
        (
            "H7",
            "struct S { int a; } v; struct S { int b; } v;",
            4usize,
            4usize,
            "redefinition of ‘struct S’",
        ),
        (
            "H8",
            "union U { int a; } u; union U { int b; } u;",
            4usize,
            4usize,
            "redefinition of ‘union U’",
        ),
    ];
    assert_eq!(cases.len(), 24, "四档 SAME 枚数与尺不符");
    for (tag, s, n23, n11, needle) in cases {
        let c23 = d922_read(s, true);
        assert_eq!(c23.len(), *n23, "D922 {tag} C23 档句数: {c23:?}");
        let pre = d922_read(s, false);
        assert_eq!(pre.len(), *n11, "D922 {tag} C17 及以前句数: {pre:?}");
        if !needle.is_empty() {
            assert!(d922_has(&pre, needle), "D922 {tag} 首句: {pre:?}");
        }
    }
    let pair: &[(&str, &str)] = &[
        ("G4", "struct S { int a; } v; struct S { int a; } v;"),
        ("G5", "typedef struct S { int a; } T; typedef struct S { int a; } T;"),
        ("H3", "union U { int a; } u; union U { int a; } u;"),
    ];
    for (tag, s) in pair {
        assert!(d922_read(s, true).is_empty(), "D922 {tag} C23 档该零句");
        let pre = d922_read(s, false);
        assert_eq!(pre.len(), 4, "D922 {tag} 非 C23 四句: {pre:?}");
        assert!(d922_has(&pre, "conflicting types for"), "D922 {tag} 主句: {pre:?}");
        assert!(d922_has(&pre, "previous declaration of"), "D922 {tag} 伴句: {pre:?}");
    }
}

/// 🔴 `D922` 档位本：档位线**不住在判据座里**（`H7`/`H8` 六档实测）。
/// C23 且成员一字不差 ⇒ `D902` 不发射、名册不写 ⇒ 零句；C23 成员不同 ⇒
/// 仍交 `redefinition of struct or union` + `conflicting types` 四句；
/// C17 及以前任意重定义 ⇒ `redefinition of ‘struct S’` + 四句。
/// 反面三形证明本户判据不过宽：重定义之后两枚对象、前向声明补全、
/// 重定义之后的第二枚同型声明都不许被问出 `conflicting types`。
#[test]
fn d922_tag_identity_is_tiered_and_not_overbroad() {
    for src in [
        "struct S { int a; } v; struct S { int a; } v;",
        "typedef struct S { int a; } T; typedef struct S { int a; } T;",
        "union U { int a; } u; union U { int a; } u;",
    ] {
        assert!(d922_read(src, true).is_empty(), "D922 C23 档该收: {src}");
        let pre = d922_read(src, false);
        assert_eq!(pre.len(), 4, "D922 非 C23 档四句: {src} ⇒ {pre:?}");
        assert!(d922_has(&pre, "conflicting types for"), "D922 非 C23 主句: {pre:?}");
    }
    for src in [
        "struct S { int a; } v; struct S { int b; } v;",
        "union U { int a; } u; union U { int b; } u;",
    ] {
        let c23 = d922_read(src, true);
        assert_eq!(c23.len(), 4, "D922 C23 成员不同该四句: {src} ⇒ {c23:?}");
        assert!(d922_has(&c23, "redefinition of struct or union"), "D922 C23 主句: {c23:?}");
        assert!(d922_has(&c23, "conflicting types for"), "D922 C23 本户两句: {c23:?}");
        let pre = d922_read(src, false);
        assert_eq!(pre.len(), 4, "D922 非 C23 成员不同四句: {src} ⇒ {pre:?}");
        assert!(d922_has(&pre, "conflicting types for"), "D922 非 C23 本户两句: {pre:?}");
    }
    // 顶层限定符不同时 🟢 `D899` 那一问抢在本户之前（`H4` 四档 SAME）。
    let h4 = d922_read("struct S { int a; } v; const struct S { int a; } v;", false);
    assert!(
        d922_has(&h4, "conflicting type qualifiers for ‘v’"),
        "D922 H4 qual 抢先: {h4:?}"
    );
    assert!(!d922_has(&h4, "conflicting types for"), "D922 H4 不许被本户抢掉: {h4:?}");
    for src in [
        "struct S { int a; }; struct S { int a; }; struct S v; struct S v;",
        "struct S; struct S v; struct S { int a; }; struct S v;",
        "struct S { int a; }; struct S { int a; } v; struct S v;",
    ] {
        let pre = d922_read(src, false);
        assert!(!d922_has(&pre, "conflicting types for"), "D922 反面锚被过拒: {src} ⇒ {pre:?}");
    }
}

/// 🔴 `D922` 残面本：两枚 `DIFF-sent` 按本站现读钉行为并点名户主，
/// 四档 `rc`/产物与宿主逐枚 SAME，差的只是文字/伴句去重 ⇒ 不吞进本户。
#[test]
fn d922_residual_readings_are_pinned_as_measured_with_owners() {
    let cases: &[(&str, &str, &str, &str, usize)] = &[

        ("G9", "void f(void){ struct L { int a; }; struct L { int a; } }", "redefinition of ‘struct L’", "⚪ `D913`（坏 C 的 recovery 措辞：宿主 «expected identifier or ‘(’ before ‘}’»，本站 «expected identifier, got RBrace»）", 3usize),

        ("H6", "struct S { int a; } v; struct S { int a; } v; struct S { int a; } v;", "redefinition of ‘struct S’", "⚪ `D1031`（三轮连写时第三枚伴句被发射面去重丢掉，四档 rc/产物同）", 4usize),

    ];
    for (tag, s, needle, owner, want_n) in cases {
        let got = d922_read(s, false);
        let n = got.iter().filter(|x| x.0 != 'N').count();
        assert_eq!(n, *want_n, "D922 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(d922_has(&got, needle), "D922 残面 {tag} 首句变了（户主 {owner}）: {got:?}");
        assert!(got.iter().all(|x| x.0 != 'W'), "D922 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D922` 形状本：一座判据、两位读者、一本名册；判据排在两枚内容短路之前，
/// 名册写在 🟢 `D902` 发射 `redefinition` 的同一格。
#[test]
fn d922_one_seat_two_readers_and_one_roster() {
    let src = include_str!("parser.rs");
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let lines: Vec<&str> = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let code = lines.join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d922_tag_redefined_pair(", 1),
        ("self.d922_tag_redefined_pair(", 2),
        ("d922_redefined_tags", 4),
        ("fn d896_conflicting(", 1),
        ("fn d896_same_named_tag(", 1),
        ("fn d902_note_tag_def(", 1),
        ("if !conflicting || self.d922_tag_redefined_pair(&prev.5, new)", 1),
        // 档位线由 🟢 `D902` 的发射条件承载，判据座里不许再立第二枚 `is_c23` 门。
        ("if !self.opts.is_c23 || !same", 1),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D922 座位计数不齐: {seat}");
    }
    let seat_body = code
        .split("fn d922_tag_redefined_pair(")
        .nth(1)
        .unwrap_or("")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert!(!seat_body.contains("self.opts.is_c23"), "D922 判据座里不许另立档位门");
    let body = code
        .split("fn d896_conflicting(")
        .nth(1)
        .unwrap_or("")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    let a = body
        .find("if self.d922_tag_redefined_pair(prev, new)")
        .unwrap_or(usize::MAX);
    let b = body.find("if prev == new {").unwrap_or(usize::MAX);
    assert!(a < b, "D922 判据必须排在 `prev == new` 短路之前");
}
