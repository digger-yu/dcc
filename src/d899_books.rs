// 🔴 `D899` 册（`src/d899_books.rs`）—— 由 `.work_tmp/st_d899/gen_d899.py`
// 从本轮 `q_post_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`include_str!("parser.rs")` 那几本只钉生产半）。

/// 本户读数：默认档（gnu23 一侧）逐字拿 `Diagnostic`，note 一并留着（伴句是承重面）。
fn d899_read(src: &str) -> Vec<(char, u32, u32, String)> {
    let opts = crate::parser::ParseOptions::default();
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

/// 档位读者：`is_c23` / `c89_mode` 两张旗按参数给。
fn d899_read_tier(src: &str, c23: bool, c89: bool) -> Vec<(char, u32, u32, String)> {
    let opts = crate::parser::ParseOptions {
        is_c23: c23,
        c89_mode: c89,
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

fn d899_has(got: &[(char, u32, u32, String)], needle: &str) -> bool {
    got.iter().any(|x| x.3.contains(needle))
}

/// 🔴 `D899` 正面本：18 枚 `SAME` —— 5 枚零句、9 枚 `E1172` 顶层限定符那一对、
/// 4 枚 `E0007` 类型那一对。本轮新修的两枚（`Q4` `_Atomic` 前缀 / `Q7` 内联 tag 定义）
/// 另把伴句的类型拼法逐字钉住。
#[test]
fn d899_top_level_qualifier_conflicts_match_gcc() {
    let zero: &[(&str, &str)] = &[
        ("Q5", "const int v; const int v;"),
        ("Q6", "int v; int v;"),
        ("Q9", "const int f(void); int f(void) { return 1; }"),
        ("Q10", "int f(const int x); int f(int x) { return x; }"),
        ("Q18", "_Atomic int v; _Atomic int v;"),
    ];
    assert_eq!(zero.len(), 5, "零句正面枚数与尺不符");
    for (tag, s) in zero {
        assert!(d899_read(s).is_empty(), "D899 合法形被问出句子: {tag}");
    }
    let qual: &[(&str, &str)] = &[
        ("Q1", "const int v; int v;"),
        ("Q2", "int v; const int v;"),
        ("Q3", "volatile int v; int v;"),
        ("Q4", "_Atomic int v; int v;"),
        ("Q7", "const struct S { int a; } v; struct S { int a; } v;"),
        ("Q8", "int v; extern const int v;"),
        ("Q19", "const int v = 1; int v = 2;"),
        ("Q20", "volatile int v; const int v;"),
        ("Q22", "struct S { int a; }; const struct S v; struct S v;"),
    ];
    assert_eq!(qual.len(), 9, "E1172 枚数与尺不符");
    for (tag, s) in qual {
        let got = d899_read(s);
        assert!(
            got.iter()
                .any(|x| x.0 == 'E' && x.3.contains("conflicting type qualifiers for ‘v’")),
            "D899 {tag} 缺顶层限定符那一句: {got:?}"
        );
        assert!(
            got.iter()
                .any(|x| x.0 == 'N' && x.3.contains("previous declaration of ‘v’"))
                || got
                    .iter()
                    .any(|x| x.0 == 'N' && x.3.contains("previous definition of ‘v’")),
            "D899 {tag} 缺 `E1167` 伴句: {got:?}"
        );
    }
    let types: &[(&str, &str)] = &[
        ("Q11", "const int *p; int *p;"),
        ("Q12", "int *p; const int *p;"),
        ("Q13", "char v; signed char v;"),
        ("Q14", "int v; unsigned int v;"),
    ];
    assert_eq!(types.len(), 4, "E0007 枚数与尺不符");
    for (tag, s) in types {
        let got = d899_read(s);
        assert!(
            got.iter()
                .any(|x| x.0 == 'E' && x.3.contains("conflicting types for")),
            "D899 {tag} 缺类型那一句: {got:?}"
        );
        assert!(
            got.iter()
                .any(|x| x.0 == 'N' && x.3.contains("previous declaration of")),
            "D899 {tag} 缺伴句: {got:?}"
        );
    }
    // 本轮两枚红线：先前都 `rc=0` 落产物（第一枚顶层 qual 没进 `var_quals`）。
    let q4 = d899_read("_Atomic int v; int v;");
    assert!(d899_has(&q4, "conflicting type qualifiers for ‘v’"), "Q4 主句: {q4:?}");
    assert!(d899_has(&q4, "with type ‘int’"), "Q4 伴句该把顶层 qual 折掉: {q4:?}");
    let q7 = d899_read("const struct S { int a; } v; struct S { int a; } v;");
    assert!(d899_has(&q7, "conflicting type qualifiers for ‘v’"), "Q7 主句: {q7:?}");
    assert!(d899_has(&q7, "with type ‘const struct S’"), "Q7 伴句该留着顶层 qual: {q7:?}");
}

/// 🔴 `D899` 档位本：`Q7` 那枚 tag 重定义在 C23 之外另带 `redefinition of ‘struct S’`
/// 一对句子 ⇒ 四档两侧 `rc`/产物逐格 SAME，句数按档分（腿里另按四档逐格比）。
#[test]
fn d899_q7_tag_redefinition_pair_is_tiered() {
    let src = "const struct S { int a; } v; struct S { int a; } v;";
    // `ParseOptions::default()` 的 `is_c23 = false` ⇒ 默认读者是「C23 之前」那一档。
    let pre_c23 = d899_read(src);
    assert_eq!(pre_c23.len(), 4, "D899 Q7 非 C23 档四句: {pre_c23:?}");
    assert!(
        d899_has(&pre_c23, "redefinition of ‘struct S’"),
        "D899 Q7 非 C23 档主句: {pre_c23:?}"
    );
    assert!(
        d899_has(&pre_c23, "with type ‘const struct S’"),
        "D899 Q7 非 C23 档伴句拼法: {pre_c23:?}"
    );
    let c23 = d899_read_tier(src, true, false);
    assert_eq!(c23.len(), 2, "D899 Q7 C23 档只剩本户两句: {c23:?}");
    assert!(
        d899_has(&c23, "conflicting type qualifiers for ‘v’"),
        "D899 Q7 C23 主句: {c23:?}"
    );
    assert!(d899_has(&c23, "with type ‘const struct S’"), "D899 Q7 C23 伴句: {c23:?}");
    for (c23, c89) in [(false, true), (true, true)] {
        let got = d899_read_tier(src, c23, c89);
        assert!(
            got.iter()
                .any(|x| x.0 == 'E' && x.3.contains("conflicting type qualifiers")),
            "D899 Q7 档位 ({c23},{c89}) 本户主句被档位吃了: {got:?}"
        );
    }
}

/// 🔴 `D899` 残面本：四枚 `DIFF-sent` 按本站现读钉**行为**（逐字读数在腿里按机读尺钉），
/// 并点名户主 ⇒ 别户的格子不许重标。四档 `rc`/产物与宿主逐枚 SAME，只差文字/落点。
#[test]
fn d899_residual_readings_are_pinned_as_measured_with_owners() {
    let cases: &[(&str, &str, &str, &str, usize)] = &[
        (
            "Q15",
            "typedef int T; const T v; T v;",
            "conflicting type qualifiers for ‘v’",
            "⚪ `D917`（别名伴句少 `{aka ‘const int’}`）",
            1usize,
        ),
        (
            "Q16",
            "const int arr[3]; int arr[3];",
            "conflicting type qualifiers for ‘arr’",
            "⚪ `D1049`（数组元素那一层不进 `Type` ⇒ 应走 `conflicting types`）",
            1usize,
        ),
        (
            "Q17",
            "int v[3]; const int v[3];",
            "conflicting type qualifiers for ‘v’",
            "⚪ `D1049`（同上）",
            1usize,
        ),
        (
            "Q21",
            "const int *const p; int *p;",
            "conflicting types for ‘p’; have ‘int *’",
            "⚪ `D1049`（指针顶层 `const` 那一格的句子与伴句拼法）",
            1usize,
        ),
    ];
    for (tag, s, needle, owner, want_n) in cases {
        let got = d899_read(s);
        let n = got.iter().filter(|x| x.0 != 'N').count();
        assert_eq!(n, *want_n, "D899 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(d899_has(&got, needle), "D899 残面 {tag} 主句变了（户主 {owner}）: {got:?}");
        assert!(got.iter().all(|x| x.0 != 'W'), "D899 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D899` 形状本：一枚「写下的顶层 qual」判据座 + 四位读者；`_Atomic` 旗只并进
/// 非指针那一格；struct/union 定义体进出各一枚 qual 快照；发射位仍只一座。
#[test]
fn d899_one_written_qual_seat_four_readers_and_one_outer_snapshot() {
    let src = include_str!("parser.rs");
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let lines: Vec<&str> = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let code = lines.join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d899_written_quals(", 1),
        ("self.d899_written_quals(", 4),
        ("fn d899_with_typeof(", 1),
        ("self.d899_with_typeof(", 4),
        // 两枚读者：本户判据座里并 `ATOMIC` 那一格 + 🟡 `D919` 返回 qual 折叠里的同形 `if`。
        ("if self.atomic_spec_written {", 2),
        (
            "let d899_outer = (self.spec_quals, self.decl_quals, self.atomic_spec_written);",
            1,
        ),
        ("self.spec_quals = d899_outer.0;", 1),
        ("self.decl_quals = d899_outer.1;", 1),
        ("self.atomic_spec_written = d899_outer.2;", 1),
        ("if new_q != prev_q && matches!(kind, D895Kind::Object)", 1),
        ("fn d899_note_keeps_qual(", 1),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D899 座位计数不齐: {seat}");
    }
}
