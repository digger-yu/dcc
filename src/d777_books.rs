// 🔴 `D777` 册（`src/d777_books.rs`）—— 由 `.work_tmp/st_d777/gen_d777.py`
// 从 `a_post_final_*.jsonl`（25 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一座判据 + 三位名字位读者；四枚拼法精确匹配，不按前缀拦。
#[test]
fn d777_one_seat_three_readers_and_shape_intact() {
    let src = include_str!("parser.rs");
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let code: String = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d777_reserved_declarator_name(", 1),
        ("self.d777_reserved_declarator_name()", 3),
        ("\"_Alignas\" | \"_Static_assert\" | \"_Noreturn\" | \"_Generic\"", 1),
        ("fn parse_ident(", 1),
        ("fn parse_typedef_name(", 1),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D777 座位/读者计数不齐: {seat}");
    }
    assert_eq!(count("fn d777_"), 1, "D777 不许再起第二座发射函数");
    assert_eq!(
        count("expected identifier or ‘(’ before ‘{}’"),
        1,
        "D777 不许另抄 gcc 措辞（既有那一座保持 1 处，本户复用 `E0004` 硬拒）"
    );
}

/// 合法名本：相似拼写、串首断言、串首 `_Alignas(...)`、函数指针正例一枚不误伤；
/// 四枚保留字落在名字位时必须真的问句（不是只换个名字继续收）。
#[test]
fn d777_legal_names_are_not_blocked() {
    let opts = || crate::parser::ParseOptions {
        ..Default::default()
    };
    for src in [
        "int _Alignas_x;",
        "int _Static_assert_x;",
        "int _Noreturn_x;",
        "int _Generic_x;",
        "int x_Generic;",
        "_Static_assert(1, \"x\"); int ok;",
        "_Alignas(8) int x;",
        "int (*fp)(void);",
        "typedef int T;",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts());
        assert!(ds.is_empty(), "D777 合法名 {src} 被误拦: {ds:?}");
    }
    for src in [
        "int * _Alignas;",
        "int _Static_assert;",
        "int _Noreturn;",
        "int _Generic;",
        "typedef int _Generic;",
        "typedef int (*_Generic)(void);",
        "int (*_Generic)(void);",
        "void f(void){ int _Generic = 1; }",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts());
        assert!(!ds.is_empty(), "D777 保留字落在名字位 {src} 又被静默收下: {ds:?}");
    }
}

/// 上游绿座连坐本：串首两个入口与 🟢 `D812` 的判据座一枚不少、绿件不改。
#[test]
fn d777_upstream_green_seats_are_untouched() {
    let src = include_str!("parser.rs");
    assert!(src.contains("fn d783_alignas_ahead("), "D777 不许摘掉 🟢 `D783` 的对齐入口");
    assert!(
        src.contains("fn d796_static_assert_ahead("),
        "D777 不许摘掉 🟢 `D796` 的断言入口"
    );
    assert!(src.contains("fn d812_prefix_conflicts("), "D777 不许摘掉 🟢 `D812` 的判据座");
    let fixture = include_str!("../tests/fixtures/c/c23_char8_t.c");
    assert!(fixture.contains("char8_t"), "D777 不许改写 🟢 `D800` 的绿件");
}

/// 残面本：18 枚 `DIFF-sent` 逐枚点户主；8 枚移出尺的形按实数点既有 🔴/⚪ 户。
#[test]
fn d777_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("A5", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A6", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A7", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A8", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A9", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A10", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A11", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A12", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A13", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A14", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A15", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A16", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A17", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A18", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A19", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A20", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
        ("A21", "⚪ `D893`（`_Alignof` 那一句本站 `expected identifier, got KwAlignof`，与 `D801` 撤表后的 `alignof` 残面同族）"),
        ("A25", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `‘_Noreturn’ in empty declaration` 与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句）"),
    ];
    assert_eq!(residual.len(), 18, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(
            owner.contains("`D955`") || owner.contains("`D893`"),
            "D777 差文 {tag} 户主未登记: {owner}"
        );
    }
    let external: &[(&str, &str)] = &[
        ("B1", "🔴 `D811` 同族（`_Bool` 走类型说明符路径：gcc 四档拒、本站仍收；与裸 `charN_t` 同一枚「C 拼法被收」）"),
        ("B2", "⚪ `D955`（`expected identifier, got KwBool` 与宿主措辞差；`rc`/产物两侧同）"),
        ("B3", "🔴 `D806`（C23 保留字：gnu23 差文、非 C23 三档 `SAME`）"),
        ("B4", "🔴 `D806`（C23 关键字 `bool`：gnu23 红线、非 C23 三档 `SAME`）"),
        ("B5", "🔴 `D806` 同族（C23 关键字 `constexpr`）"),
        ("B6", "🔴 `D811` / ⚪ `D955`（裸 `char8_t` 拼法，四档差文）"),
        ("B7", "⚪ `D955`（空声明 warn 的列/句差）"),
        ("B8", "⚪ `D955`（空声明 warn 的列/句差）"),
    ];
    assert_eq!(external.len(), 8, "移出尺的形数不符");
    for (tag, owner) in external {
        assert!(
            owner.contains("`D811`") || owner.contains("`D806`") || owner.contains("`D955`"),
            "D777 别户形 {tag} 户主未登记: {owner}"
        );
    }
}
