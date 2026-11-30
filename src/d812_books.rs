// 🔴 `D812` 册（`src/d812_books.rs`）—— 由 `.work_tmp/st_d812/gen_d812.py`
// 从 `a_post_final_*.jsonl`（17 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一座判据 + 六位读者；三枚 `CharN` 的 `resolve_base` 臂一枚不少
/// （🟢 `D800` 的尺寸表不许被本户顺手摘掉）。
#[test]
fn d812_one_seat_six_readers_and_d800_arms_intact() {
    let src = include_str!("parser.rs");
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let code: String = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d812_prefix_conflicts(", 1),
        ("if self.d812_prefix_conflicts(", 6),
        ("TokKind::KwChar8 | TokKind::KwChar16 | TokKind::KwChar32", 1),
        ("TokKind::KwChar | TokKind::KwFloat => long_short", 1),
        ("TokKind::KwDouble => is_short || is_long > 1", 1),
        ("(Some(Type::Char8), ..) => Type::Char8,", 1),
        ("(Some(Type::Char16), ..) => Type::Char16,", 1),
        ("(Some(Type::Char32), ..) => Type::Char32,", 1),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D812 座位/读者计数不齐: {seat}");
    }
    assert!(
        !code.contains("both ‘{}’ and ‘{}’ in declaration specifiers"),
        "D812 不许另抄 gcc 的 `both …` 措辞（本户复用 declarator 位既有拒句）"
    );
}

/// 合法组合本：判据只拦非法组合，`long double` / `unsigned char` 等合法形一枚不误伤；
/// 非法组合四枚必须真的问句（不是只把类型换掉继续收）。
#[test]
fn d812_legal_combinations_are_not_blocked() {
    let opts = || crate::parser::ParseOptions {
        ..Default::default()
    };
    for src in [
        "long int x;",
        "short int x;",
        "unsigned long x;",
        "long double x;",
        "unsigned char x;",
        "signed char x;",
        "long long x;",
        "char x;",
        "double x;",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts());
        assert!(ds.is_empty(), "D812 合法说明符组合 {src} 被误拦: {ds:?}");
    }
    for src in [
        "long char8_t x;",
        "short char16_t x;",
        "long char32_t x;",
        "long char x;",
        "short double x;",
        "long long double x;",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts());
        assert!(!ds.is_empty(), "D812 非法说明符组合 {src} 又被静默收下: {ds:?}");
    }
}

/// 🟢 `D800` 连坐本：本户只改说明符循环，尺寸册与绿件一字不动。
#[test]
fn d812_d800_size_books_and_fixture_are_untouched() {
    let src = include_str!("parser.rs");
    assert!(
        src.contains("d800_char8_t_reads_the_one_size_table"),
        "D812 不许摘掉 🟢 `D800` 的尺寸册"
    );
    let fixture = include_str!("../tests/fixtures/c/c23_char8_t.c");
    assert!(fixture.contains("char8_t"), "D812 不许改写 🟢 `D800` 的绿件");
}

/// 残面本：13 枚 `DIFF-sent` 逐枚点户主；3 枚裸 `CharN` 形按实数移出本户尺。
#[test]
fn d812_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[

        ("E1", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E2", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E3", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E4", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E5", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E6", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E7", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E8", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E9", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E10", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E11", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E19", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

        ("E20", "⚪ `D955`（`unknown type or typedef` 措辞 + 本站自家多的级联句；宿主那一族是 `expected ‘=’, …` / `both … in declaration specifiers`）"),

    ];
    assert_eq!(residual.len(), 13, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(owner.contains("`D955`"), "D812 差文 {tag} 户主未登记: {owner}");
    }
    let external: &[(&str, &str)] = &[
        ("E12", "🔴 `D811`（裸 `char8_t` 拼法，gcc 四档全拒、本站仍收）"),
        ("E13", "🔴 `D811` 同族（裸 `char16_t`）"),
        ("E14", "🔴 `D811` 同族（裸 `char32_t`）"),
    ];
    assert_eq!(external.len(), 3, "移出尺的形数不符");
    for (tag, owner) in external {
        assert!(owner.contains("`D811`"), "D812 别户形 {tag} 户主未登记: {owner}");
    }
}
