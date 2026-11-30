// 🔴 `D806` 册（`src/d806_books.rs`）—— 由 `.work_tmp/st_d806/gen_d806.py`
// 从 `a_post_final_*.jsonl`（24 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一张独立的表 + 一座档门判据 + 六位读者；🟢 `D777` 的三位读者一枚不少，
/// 🟢 `D796` 钉的「`parser.rs` 生产半里 `static_assert` 字面量只许一份」也保持 1。
#[test]
fn d806_one_table_one_predicate_six_readers() {
    let parser = include_str!("parser.rs");
    let prod = parser
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or("");
    let code: String = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn is_reserved(", 0),
        ("crate::c23_keywords::is_reserved(", 1),
        ("fn d806_c23_reserved_name(", 1),
        ("self.d806_c23_reserved_name()", 6),
        ("fn d777_reserved_declarator_name(", 1),
        ("self.d777_reserved_declarator_name()", 3),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D806 表/座位/读者计数不齐: {seat}");
    }
    assert_eq!(
        count("\"static_assert\""),
        1,
        "D806 不许在 `parser.rs` 再抄一份 C23 拼法（🟢 `D796` 形状本钉 1）"
    );
    let table = include_str!("c23_keywords.rs");
    assert_eq!(table.matches("\"static_assert\"").count(), 1, "D806 表只许一份");
    assert_eq!(table.matches("\"typeof_unqual\"").count(), 1, "D806 表按实数只装 typeof_unqual");
    assert!(!table.contains("\"typeof\""), "D806 表不许把 typeof 并进来（别户读数会动）");
}

/// 档门本：`gnu23` 档保留字落在名字位必须真问句，非 C23 三档同一批拼法仍是普通标识符；
/// 串首断言 / `bool` 类型 / `constexpr` 声明 / 表达式位 `true` / 相似拼写一枚不误伤。
#[test]
fn d806_mode_gate_and_legal_names_are_not_blocked() {
    let opts = |c23: bool| crate::parser::ParseOptions {
        is_c23: c23,
        ..Default::default()
    };
    for src in [
        "int static_assert_x;",
        "int true_x;",
        "bool x;",
        "static_assert(1, \"x\"); int ok;",
        "constexpr int c = 7;",
        "int f(void){ return true; }",
        "int (*fp)(void);",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(true));
        assert!(ds.is_empty(), "D806 C23 合法形 {src} 被误拦: {ds:?}");
    }
    for src in ["int static_assert = 1;", "int true;", "int bool;"] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(true));
        assert!(!ds.is_empty(), "D806 C23 保留字落在名字位 {src} 又被静默收下: {ds:?}");
        let (_p, pre) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(false));
        assert!(pre.is_empty(), "D806 非 C23 档 {src} 应是普通标识符: {pre:?}");
    }
}

/// 上游绿座连坐本：🟢 `D777` / `D796` / `D783` / `D812` / `D943` 的座位一枚不少。
#[test]
fn d806_upstream_green_seats_are_untouched() {
    let src = include_str!("parser.rs");
    assert!(
        src.contains("fn d777_reserved_declarator_name("),
        "D806 不许摘掉 🟢 `D777` 的判据座"
    );
    assert!(src.contains("fn d796_static_assert_ahead("), "D806 不许摘掉 🟢 `D796` 的判据座");
    assert!(src.contains("fn d783_alignas_ahead("), "D806 不许摘掉 🟢 `D783` 的对齐入口");
    assert!(src.contains("fn d812_prefix_conflicts("), "D806 不许摘掉 🟢 `D812` 的判据座");
    assert!(
        src.contains("fn is_type_specifier_ident("),
        "D806 不许改写 🟢 `D943` 的按档词表"
    );
    let fixture = include_str!("../tests/fixtures/c/c23_char8_t.c");
    assert!(fixture.contains("char8_t"), "D806 不许改写 🟢 `D800` 的绿件");
}

/// 残面本：22 枚非全档 `SAME` 的形逐枚点户主；8 枚移出尺的形按实数点既有 🔴/⚪ 户。
#[test]
fn d806_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("C1", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C2", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C3", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C4", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C5", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C6", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C7", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C8", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C9", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C10", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C12", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C13", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C15", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C18", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C19", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C22", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C23", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C24", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C25", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C26", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C27", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
        ("C28", "⚪ `D955`（宿主 `expected identifier or ‘(’ before …` / `expected ‘{’ before …` / `‘constexpr’ in empty declaration` 等句族与本站 `expected identifier, got Ident` 措辞不同，且本站另多自家级联句；`C13`/`C15` 是同一户的级联句与空声明列差面）"),
    ];
    assert_eq!(residual.len(), 22, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(owner.contains("`D955`"), "D806 差文 {tag} 户主未登记: {owner}");
    }
    let external: &[(&str, &str)] = &[
        ("C11", "🔴 `D819`（`typeof` 那一圈：gnu23/gnu89 两档宿主都要求 `(`、本站仍收）"),
        (
            "C14",
            "⚪ `D893`（`alignof` 拼法在非 C23 三档被本站当关键字过拒、gnu23 只差措辞）",
        ),
        ("C16", "🔴 `D811` 同族（`_BitInt` 这一枚 C 拼法四档都被本站当类型词收下）"),
        ("C17", "🔴 `D811` 同族（`auto` 在说明符位四档被收成空声明）"),
        ("C29", "🔴 `D811` 同族（`_Decimal32` 这一枚 C 拼法四档都被本站当类型词收下）"),
        ("C30", "🔴 `D811`（裸 `char8_t` 拼法，四档差文）"),
        ("C31", "🔴 `D811`（`_Bool` 走类型说明符路径：gcc 四档拒、本站仍收）"),
        ("C32", "⚪ `D955`（🟢 `D777` 修后 `int * _Alignas;` 的既有残面）"),
    ];
    assert_eq!(external.len(), 8, "移出尺的形数不符");
    for (tag, owner) in external {
        assert!(
            owner.contains("`D811`")
                || owner.contains("`D819`")
                || owner.contains("`D893`")
                || owner.contains("`D955`"),
            "D806 别户形 {tag} 户主未登记: {owner}"
        );
    }
}
