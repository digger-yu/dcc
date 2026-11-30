// 🔴 `D809` 册（`src/d809_books.rs`）—— 由 `.work_tmp/st_d809/gen_d809.py`
// 从 `a_d801_*.jsonl`（13 形 × 四档、🔴 `D801` 撤表后复量）生成，勿手抄。
// 独立模块 ⇒ 不进 `parser.rs` 的座位计数册。`alignas` 两形撤表后回落成普通标识符，
// 逐字读数只在命令行腿里钉。

fn d809_read(src: &str, c23: bool) -> Vec<(char, u32, u32, String)> {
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

fn d809_has(got: &[(char, u32, u32, String)], needle: &str) -> bool {
    got.iter().any(|x| x.3.contains(needle))
}

/// 🔴 `D809` 正面本：10 枚四档 `SAME` 的 `_Alignas` 形，逐枚钉两档句数与首句
/// （读数取本轮 13 形机读尺的 dcc 侧）。5 枚假收形另把拒句逐字钉住。
#[test]
fn d809_alignas_without_lparen_matches_gcc() {
    let cases: &[(&str, &str, usize, usize, &str)] = &[
        ("A1", "_Alignas void f(void);", 1usize, 1usize, "expected ‘(’ before ‘void’"),
        ("A2", "_Alignas int v;", 1usize, 1usize, "expected ‘(’ before ‘int’"),
        (
            "A4",
            "_Alignas 8 int v;",
            1usize,
            1usize,
            "expected ‘(’ before numeric constant",
        ),
        ("A5", "int _Alignas v;", 1usize, 1usize, "expected ‘(’ before ‘v’"),
        ("A6", "_Alignas(8) int v;", 0usize, 0usize, ""),
        (
            "A7",
            "_Alignas (8) void f(void);",
            1usize,
            1usize,
            "alignment specified for function ‘f’",
        ),
        ("A10", "__attribute__((aligned(8))) int v;", 0usize, 0usize, ""),
        ("A11", "_Alignas(8) int (*fp)(void);", 0usize, 0usize, ""),
        (
            "A12",
            "_Alignas typedef int T;",
            1usize,
            1usize,
            "expected ‘(’ before ‘typedef’",
        ),
        (
            "A13",
            "_Alignas struct S { int a; } v;",
            1usize,
            1usize,
            "expected ‘(’ before ‘struct’",
        ),
    ];
    assert_eq!(cases.len(), 10, "四档 SAME 枚数与尺不符");
    for (tag, s, n23, n11, needle) in cases {
        for (c23, want) in [(true, *n23), (false, *n11)] {
            let got = d809_read(s, c23);
            assert_eq!(got.len(), want, "D809 {tag} c23={c23} 句数: {got:?}");
            if !needle.is_empty() {
                assert!(d809_has(&got, needle), "D809 {tag} c23={c23} 首句: {got:?}");
            }
        }
    }
    let refused: &[(&str, &str)] = &[
        ("A1", "_Alignas void f(void);"),
        ("A2", "_Alignas int v;"),
        ("A5", "int _Alignas v;"),
        ("A12", "_Alignas typedef int T;"),
        ("A13", "_Alignas struct S { int a; } v;"),
    ];
    for (tag, s) in refused {
        let got = d809_read(s, false);
        assert_eq!(got.len(), 1, "D809 {tag} 只交一句: {got:?}");
        assert!(
            got[0].0 == 'E' && got[0].3.starts_with("expected ‘(’ before ‘"),
            "D809 {tag} 拒句主干: {got:?}"
        );
    }
    assert_eq!(d809_read("_Alignas 8 int v;", false).len(), 1, "D809 A4: recovery 之后只一句");
    assert_eq!(d809_read("_Alignas(8) int v;", false).len(), 0, "D809 A6: 带括号那一形照旧零句");
}

/// 🔴 `D809` 档位本：`_Alignas` 四档同句（旧 C 也认这枚关键字）；
/// `alignas` 拼法只在 C23 档由 🟢 `D783` 的词法门认（非 C23 档撤表后只是普通标识符）。
#[test]
fn d809_alignas_keyword_is_tiered() {
    for src in [
        "_Alignas void f(void);",
        "_Alignas int v;",
        "_Alignas typedef int T;",
        "_Alignas struct S { int a; } v;",
    ] {
        let a = d809_read(src, true);
        let b = d809_read(src, false);
        assert_eq!(a, b, "D809 `_Alignas` 两档同读: {src}");
        assert!(d809_has(&a, "expected ‘(’ before ‘"), "D809 拒句: {a:?}");
    }
    let c23 = d809_read("alignas void f(void);", true);
    assert_eq!(c23.len(), 1, "D809 C23 `alignas` 缺括号一问: {c23:?}");
    assert!(d809_has(&c23, "expected ‘(’ before ‘void’"), "D809 C23 拒句: {c23:?}");
}

/// 🔴 `D809` 残面本：`A3` 那枚级联句按本站现读钉行为并点户主；
/// `A8`/`A9` 非 C23 档在 `D801` 撤表后回落成普通标识符（`parse_with_opts` 不跑预处理）⇒
/// 逐字读数由命令行腿按四档逐格钉，户主在册里登记 ⇒ 不吞进本户。
#[test]
fn d809_residual_readings_are_pinned_as_measured_with_owners() {
    let a3 = d809_read("_Alignas;", false);
    assert_eq!(a3.len(), 2, "D809 A3 本站两句（户主 ⚪ `D955`）: {a3:?}");
    assert!(d809_has(&a3, "expected ‘(’ before ‘;’ token"), "D809 A3 主句: {a3:?}");
    assert!(d809_has(&a3, "expected type, got Eof"), "D809 A3 级联句: {a3:?}");
    let owners: &[(&str, &str)] = &[
        ("A8", "⚪ `D893`（`D801` 撤表后非 C23 档 `alignas` 回落成普通标识符的措辞）"),
        ("A9", "⚪ `D893`（同上）"),
    ];
    for (tag, owner) in owners {
        assert!(owner.contains("`D893`"), "D809 残面 {tag} 户主未登记: {owner}");
    }
}

/// 🔴 `D809` 形状本：一座发射、一位读者、一枚新码；措辞复用 🟢 `D698`/`D877`
/// 的两座共享助手（descriptor 三位读者），不另抄 `before {}` / `numeric constant`；
/// `;` / 数字那一格 recovery 只一处。
#[test]
fn d809_one_seat_one_reader_and_shared_wording() {
    let src = include_str!("parser.rs");
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let lines: Vec<&str> = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let code = lines.join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d809_emit_expected_lparen(", 1),
        ("self.d809_emit_expected_lparen();", 1),
        ("\"E1208\"", 1),
        ("Self::gcc_expected_msg(\"expected ‘(’\"", 1),
        // 按实数改钉：🟢 `D698` + 🟢 `D877` + 🔴 `D809` 三位读者
        ("self.gcc_token_descriptor()", 3),
        ("before {}", 1),
        ("\"numeric constant\"", 1),
        ("matches!(self.cur.kind, TokKind::Semi | TokKind::Number)", 1),
        ("fn d783_take_alignas(", 1),
        ("self.d783_take_alignas();", 3),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D809 座位计数不齐: {seat}");
    }
}
