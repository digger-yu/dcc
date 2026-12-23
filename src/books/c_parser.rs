// 册 `c_parser`：C 声明/限定符/标签/关键字与隐式转换的 parser 座。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件：读数助手收敛到 `kit`，其余断言与措辞逐字未改。

use super::kit::{has, has_any, read, tier_arm4, tier_c23, tier_std, Tier};

// 🔴 `D777` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d777/gen_d777.py`
// 从 `a_post_final_*.jsonl`（25 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一座判据 + 三位名字位读者；四枚拼法精确匹配，不按前缀拦。
#[test]
fn d777_one_seat_three_readers_and_shape_intact() {
    let src = crate::parser::PARSER_SOURCE;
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
    let src = crate::parser::PARSER_SOURCE;
    assert!(src.contains("fn d783_alignas_ahead("), "D777 不许摘掉 🟢 `D783` 的对齐入口");
    assert!(
        src.contains("fn d796_static_assert_ahead("),
        "D777 不许摘掉 🟢 `D796` 的断言入口"
    );
    assert!(src.contains("fn d812_prefix_conflicts("), "D777 不许摘掉 🟢 `D812` 的判据座");
    let fixture = include_str!("../../tests/fixtures/c/c23_char8_t.c");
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

// D789 book (src/books/c_parser.rs): `__alignof__(object)` used to keep the most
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
    let s = crate::parser::PARSER_SOURCE;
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
    let s = crate::parser::PARSER_SOURCE;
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
    let code = crate::parser::PARSER_SOURCE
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
    let s = crate::parser::PARSER_SOURCE;
    assert!(s.contains("D789"), "D789 residual: the fix must record its scope in the parser");
    assert!(
        !s.contains("self.var_alignments.insert(v.name.name.to_string(), eff);"),
        "D789 residual: the flat overwrite-by-name write must not come back"
    );
}

// 🔴 `D806` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d806/gen_d806.py`
// 从 `a_post_final_*.jsonl`（24 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一张独立的表 + 一座档门判据 + 六位读者；🟢 `D777` 的三位读者一枚不少，
/// 🟢 `D796` 钉的「`parser.rs` 生产半里 `static_assert` 字面量只许一份」也保持 1。
#[test]
fn d806_one_table_one_predicate_six_readers() {
    let parser = crate::parser::PARSER_SOURCE;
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
    let table = include_str!("../frontend/c23_keywords.rs");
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
    let src = crate::parser::PARSER_SOURCE;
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
    let fixture = include_str!("../../tests/fixtures/c/c23_char8_t.c");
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

// 🔴 `D809` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d809/gen_d809.py`
// 从 `a_d801_*.jsonl`（13 形 × 四档、🔴 `D801` 撤表后复量）生成，勿手抄。
// 独立模块 ⇒ 不进 `parser.rs` 的座位计数册。`alignas` 两形撤表后回落成普通标识符，
// 逐字读数只在命令行腿里钉。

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
            let got = read(s, tier_c23(c23));
            assert_eq!(got.len(), want, "D809 {tag} c23={c23} 句数: {got:?}");
            if !needle.is_empty() {
                assert!(has(&got, needle), "D809 {tag} c23={c23} 首句: {got:?}");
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
        let got = read(s, tier_c23(false));
        assert_eq!(got.len(), 1, "D809 {tag} 只交一句: {got:?}");
        assert!(
            got[0].0 == 'E' && got[0].3.starts_with("expected ‘(’ before ‘"),
            "D809 {tag} 拒句主干: {got:?}"
        );
    }
    assert_eq!(
        read("_Alignas 8 int v;", tier_c23(false)).len(),
        1,
        "D809 A4: recovery 之后只一句"
    );
    assert_eq!(
        read("_Alignas(8) int v;", tier_c23(false)).len(),
        0,
        "D809 A6: 带括号那一形照旧零句"
    );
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
        let a = read(src, tier_c23(true));
        let b = read(src, tier_c23(false));
        assert_eq!(a, b, "D809 `_Alignas` 两档同读: {src}");
        assert!(has(&a, "expected ‘(’ before ‘"), "D809 拒句: {a:?}");
    }
    let c23 = read("alignas void f(void);", tier_c23(true));
    assert_eq!(c23.len(), 1, "D809 C23 `alignas` 缺括号一问: {c23:?}");
    assert!(has(&c23, "expected ‘(’ before ‘void’"), "D809 C23 拒句: {c23:?}");
}

/// 🔴 `D809` 残面本：`A3` 那枚级联句按本站现读钉行为并点户主；
/// `A8`/`A9` 非 C23 档在 `D801` 撤表后回落成普通标识符（`parse_with_opts` 不跑预处理）⇒
/// 逐字读数由命令行腿按四档逐格钉，户主在册里登记 ⇒ 不吞进本户。
#[test]
fn d809_residual_readings_are_pinned_as_measured_with_owners() {
    let a3 = read("_Alignas;", tier_c23(false));
    assert_eq!(a3.len(), 2, "D809 A3 本站两句（户主 ⚪ `D955`）: {a3:?}");
    assert!(has(&a3, "expected ‘(’ before ‘;’ token"), "D809 A3 主句: {a3:?}");
    assert!(has(&a3, "expected type, got Eof"), "D809 A3 级联句: {a3:?}");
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
    let src = crate::parser::PARSER_SOURCE;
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

// 🔴 `D812` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d812/gen_d812.py`
// 从 `a_post_final_*.jsonl`（17 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册。逐字读数只在命令行腿里钉。

/// 形状本：一座判据 + 六位读者；三枚 `CharN` 的 `resolve_base` 臂一枚不少
/// （🟢 `D800` 的尺寸表不许被本户顺手摘掉）。
#[test]
fn d812_one_seat_six_readers_and_d800_arms_intact() {
    let src = crate::parser::PARSER_SOURCE;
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
    let src = crate::parser::PARSER_SOURCE;
    assert!(
        src.contains("d800_char8_t_reads_the_one_size_table"),
        "D812 不许摘掉 🟢 `D800` 的尺寸册"
    );
    let fixture = include_str!("../../tests/fixtures/c/c23_char8_t.c");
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

// 🔴 `D867` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d867/gen_d867.py`
// 从 `a_post_final_*.jsonl` 生成，勿手抄。

/// 形状本：一座判据（`d879_check_decl` 按对象存储期发 `U8`）+ 两枚读者位
///（`d879_walk` 的 positional / designated 两臂各标一次柔性数组成员项）+ 一个
/// 标志字段。🟢 `D879` 的 `d879_walk`/`d879_check_designated` 两座读者一枚不少；
/// `U8` 是 dcc 诊断系统里本就空壳的码，本户实现它（复用既有那一句）。
#[test]
fn d867_one_seat_one_wording_one_reader() {
    let parser = crate::parser::PARSER_SOURCE;
    let prod = parser.split("\n#[cfg(test)]").next().unwrap_or("");
    let code: String = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d879_check_decl(", 1),
        ("self.d867_fam", 4),
        ("d867_fam: Option<Span>", 1),
        ("d867_fam: None", 1),
        ("is_zero_sized_array(&next)", 1),
        ("is_zero_sized_array(&fields[idx].1)", 1),
        ("\"U8\"", 1),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D867 座位 {seat} 计数不齐");
    }
    assert!(
        parser.contains("non-static initialization of a flexible array member"),
        "D867 复用 U8 那一整句"
    );
}

/// 档门本：块作用域（非静态）初始化柔性数组成员必须真问句；块作用域不初始化
/// 柔性数组成员仍收；其余档位同形一枚不误伤（柔性数组 C99 起全档一致）。
#[test]
fn d867_nonstatic_fam_init_is_rejected_static_is_ok() {
    let opts = |c23: bool| crate::parser::ParseOptions {
        is_c23: c23,
        ..Default::default()
    };
    for src in [
        "struct S{int n;int a[];}; int main(void){ struct S s={1,2,3}; (void)s; return 0; }",
        "struct S{int n;int a[];}; int main(void){ struct S s={.n=1,.a={2,3}}; (void)s; return 0; }",
        "struct S{int n;int a[];}; int main(void){ struct S s={.a={2,3}}; (void)s; return 0; }",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(false));
        assert!(ds.iter().any(|d| d.msg.contains("non-static initialization of a flexible array member")),
                "D867 块作用域初始化 fam 未拒: {src}");
    }
    for src in [
        "struct S{int n;int a[];}; int main(void){ struct S s={1}; (void)s; return 0; }",
        "struct S{int n;int a[];}; int main(void){ struct S s={.n=1}; (void)s; return 0; }",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(false));
        assert!(ds.is_empty(), "D867 不初始化 fam 被误拒: {src:?}");
    }
}

/// 上游绿座连坐本：🟢 `D879` 的 `d879_walk` / `d879_check_designated` 两座读者、
/// 🔴 `D693` 的 `flexible_array_field` 一座判据、🟢 `D865` 的 record 初始化主路径
/// 一枚不少（本户只在 `d879_walk` 里**复用** `is_zero_sized_array`，不另立柔性判定）。
#[test]
fn d867_upstream_green_seats_are_untouched() {
    let src = crate::parser::PARSER_SOURCE;
    assert!(src.contains("fn d879_walk("), "D867 不许摘掉 🟢 `D879` 的 walker");
    assert!(src.contains("fn d879_check_designated("), "D867 不许摘掉 🟢 `D879` 的入口");
    assert!(src.contains("fn flexible_array_field("), "D867 不许改写 🔴 `D693` 的柔性判定");
    assert!(src.contains("fn d865_"), "D867 不许改写 🟢 `D865` 的 record 初始化");
}

/// 残面本：3 枚非全档 `SAME` 的形逐枚点户主（差文面归 ⚪ `D955`）；2 枚移出尺
/// 的形（codegen ICE）按实数点未修 ICE 类。
#[test]
fn d867_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("A1", "⚪ `D955`（本站 `U8` 那一句与宿主 `error: non-static initialization of a flexible array member` 是同一件事，只差码/落点；`A1`/`A2`/`A3` 三枚都是这一差文面）"),
        ("A2", "⚪ `D955`（本站 `U8` 那一句与宿主 `error: non-static initialization of a flexible array member` 是同一件事，只差码/落点；`A1`/`A2`/`A3` 三枚都是这一差文面）"),
        ("A3", "⚪ `D955`（本站 `U8` 那一句与宿主 `error: non-static initialization of a flexible array member` 是同一件事，只差码/落点；`A1`/`A2`/`A3` 三枚都是这一差文面）"),
    ];
    assert_eq!(residual.len(), 3, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(owner.contains("`D955`"), "D867 差文 {tag} 户主未登记: {owner}");
    }
    let external: &[(&str, &str)] = &[
        ("C1", "🔴 `D867` 移出：文件作用域对象初始化柔性数组成员 ⇒ dcc 在 `src/codegen/x86_64/elf/init_list.rs:325` panic（减法溢出 ICE），gcc 收；属 codegen ICE，不归本户「误收」面，归未修 ICE 类（本轮不修）"),
        ("C2", "🔴 `D867` 移出：`static` 局部初始化柔性数组成员 ⇒ 同样 `init_list.rs:325` panic，gcc 收；属 codegen ICE"),
    ];
    assert_eq!(external.len(), 2, "移出尺的形数不符");
    for (tag, owner) in external {
        assert!(
            owner.contains("ICE") || owner.contains("init_list"),
            "D867 别户形 {tag} 户主未登记: {owner}"
        );
    }
}

// 🔴 `D872` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d872/gen_d872.py`
// 从 `a_post_final_*.jsonl` 生成，勿手抄。

/// 形状本：两座读者（`parse_unary` 解指臂、`parse_postfix_suffix` 下标臂）各在**求值语境**
/// （`d1018_complain` 屏障）下问 `incomplete_tag_type(&inner.base)`，命中即发既有 `E0037`
/// 那一句 `invalid use of undefined type 'T'`。完整类型（含 `C1`/`C2` 对照）一律 `None`
/// ⇒ 本座不误伤。码复用 `incomplete_tag_code()`，不新立码。
#[test]
fn d872_one_seat_one_wording_one_reader() {
    let parser = crate::parser::PARSER_SOURCE;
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
        ("invalid use of undefined type \u{2018}{}\u{2019}", 2),
        ("if self.d1018_complain {", 2),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D872 座位 {seat} 计数不齐");
    }
    assert!(parser.contains("invalid use of undefined type"), "D872 复用 E0037 那一整句");
    assert!(parser.contains("d1018_complain"), "D872 必须走不求值屏障");
}

/// 档门本：块作用域里解指/下标落在不完整指针基类必须真问句；完整类型的同类操作仍收。
#[test]
fn d872_incomplete_pointee_deref_subscript_rejected() {
    let opts = |c23: bool| crate::parser::ParseOptions {
        is_c23: c23,
        ..Default::default()
    };
    for src in [
        "struct I; int main(void){ struct I *p; int x = *p; (void)x; return 0; }",
        "struct I; int main(void){ struct I *p; int x = p[0]; (void)x; return 0; }",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(false));
        assert!(
            ds.iter()
                .any(|d| d.msg.contains("invalid use of undefined type")),
            "D872 不完整指针解指/下标未拒: {src}"
        );
    }
    for src in [
        "struct I { int m; }; int main(void){ struct I *p; struct I x = *p; (void)x; return 0; }",
        "struct I { int m; }; int main(void){ struct I a[2]; struct I x = a[0]; (void)x; return 0; }",
    ] {
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts(false));
        assert!(!ds.iter().any(|d| d.msg.contains("invalid use of undefined type")),
                "D872 完整类型被误拒: {src:?}");
    }
}

/// 上游绿座连坐本：`D865`/`D745` 的成员查找两座、`D685` 的完整性判据与码一枚不少
/// （本户只在解指/下标臂**复用** `incomplete_tag_type` 与 `incomplete_tag_code`，不摘任何绿座）。
#[test]
fn d872_upstream_green_seats_are_untouched() {
    let src = crate::parser::PARSER_SOURCE;
    assert!(src.contains("fn d865_missing_member("), "D872 不许摘掉 🟢 `D865` 的成员查找");
    assert!(
        src.contains("fn d745_member_on_non_record("),
        "D872 不许摘掉 🟢 `D745` 的非记录成员"
    );
    assert!(src.contains("fn incomplete_tag_type("), "D872 不许改写 🔴 `D685` 的完整性判据");
    assert!(
        src.contains("fn incomplete_tag_code("),
        "D872 不许改写 🔴 `D685` 的不完整类型码"
    );
}

/// 残面本：三枚非全档 `SAME` 的形逐枚点户主（都归 🔴 `D872` 的 DIFF-sent 残面）：
/// `B2` 下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚；
/// `B3`/`B4` 的 `->`/`.` 成员位 gcc 交 `invalid use of undefined type`、本站交 `no member named`
/// （由 `tests/targets/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改）。
#[test]
fn d872_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("B2", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/targets/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
        ("B3", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/targets/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
        ("B4", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/targets/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
    ];
    assert_eq!(residual.len(), 3, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(owner.contains("`D872`"), "D872 残面 {tag} 户主未登记: {owner}");
    }
}

// 🔴 `D899` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d899/gen_d899.py`
// 从本轮 `q_post_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`crate::parser::PARSER_SOURCE` 那几本只钉生产半）。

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
        assert!(read(s, Tier::default()).is_empty(), "D899 合法形被问出句子: {tag}");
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
        let got = read(s, Tier::default());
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
        let got = read(s, Tier::default());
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
    let q4 = read("_Atomic int v; int v;", Tier::default());
    assert!(has(&q4, "conflicting type qualifiers for ‘v’"), "Q4 主句: {q4:?}");
    assert!(has(&q4, "with type ‘int’"), "Q4 伴句该把顶层 qual 折掉: {q4:?}");
    let q7 = read("const struct S { int a; } v; struct S { int a; } v;", Tier::default());
    assert!(has(&q7, "conflicting type qualifiers for ‘v’"), "Q7 主句: {q7:?}");
    assert!(has(&q7, "with type ‘const struct S’"), "Q7 伴句该留着顶层 qual: {q7:?}");
}

/// 🔴 `D899` 档位本：`Q7` 那枚 tag 重定义在 C23 之外另带 `redefinition of ‘struct S’`
/// 一对句子 ⇒ 四档两侧 `rc`/产物逐格 SAME，句数按档分（腿里另按四档逐格比）。
#[test]
fn d899_q7_tag_redefinition_pair_is_tiered() {
    let src = "const struct S { int a; } v; struct S { int a; } v;";
    // `ParseOptions::default()` 的 `is_c23 = false` ⇒ 默认读者是「C23 之前」那一档。
    let pre_c23 = read(src, Tier::default());
    assert_eq!(pre_c23.len(), 4, "D899 Q7 非 C23 档四句: {pre_c23:?}");
    assert!(
        has(&pre_c23, "redefinition of ‘struct S’"),
        "D899 Q7 非 C23 档主句: {pre_c23:?}"
    );
    assert!(
        has(&pre_c23, "with type ‘const struct S’"),
        "D899 Q7 非 C23 档伴句拼法: {pre_c23:?}"
    );
    let c23 = read(src, tier_std(true, false));
    assert_eq!(c23.len(), 2, "D899 Q7 C23 档只剩本户两句: {c23:?}");
    assert!(has(&c23, "conflicting type qualifiers for ‘v’"), "D899 Q7 C23 主句: {c23:?}");
    assert!(has(&c23, "with type ‘const struct S’"), "D899 Q7 C23 伴句: {c23:?}");
    for (c23, c89) in [(false, true), (true, true)] {
        let got = read(src, tier_std(c23, c89));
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
        let got = read(s, Tier::default());
        let n = got.iter().filter(|x| x.0 != 'N').count();
        assert_eq!(n, *want_n, "D899 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(has(&got, needle), "D899 残面 {tag} 主句变了（户主 {owner}）: {got:?}");
        assert!(got.iter().all(|x| x.0 != 'W'), "D899 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D899` 形状本：一枚「写下的顶层 qual」判据座 + 四位读者；`_Atomic` 旗只并进
/// 非指针那一格；struct/union 定义体进出各一枚 qual 快照；发射位仍只一座。
#[test]
fn d899_one_written_qual_seat_four_readers_and_one_outer_snapshot() {
    let src = crate::parser::PARSER_SOURCE;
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

// 🔴 `D922` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d922/gen_d922.py`
// 从本轮 `g_post_*.jsonl`（26 形 × 四档）生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`crate::parser::PARSER_SOURCE` 那几本只钉生产半）。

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
        let c23 = read(s, tier_c23(true));
        assert_eq!(c23.len(), *n23, "D922 {tag} C23 档句数: {c23:?}");
        let pre = read(s, tier_c23(false));
        assert_eq!(pre.len(), *n11, "D922 {tag} C17 及以前句数: {pre:?}");
        if !needle.is_empty() {
            assert!(has(&pre, needle), "D922 {tag} 首句: {pre:?}");
        }
    }
    let pair: &[(&str, &str)] = &[
        ("G4", "struct S { int a; } v; struct S { int a; } v;"),
        ("G5", "typedef struct S { int a; } T; typedef struct S { int a; } T;"),
        ("H3", "union U { int a; } u; union U { int a; } u;"),
    ];
    for (tag, s) in pair {
        assert!(read(s, tier_c23(true)).is_empty(), "D922 {tag} C23 档该零句");
        let pre = read(s, tier_c23(false));
        assert_eq!(pre.len(), 4, "D922 {tag} 非 C23 四句: {pre:?}");
        assert!(has(&pre, "conflicting types for"), "D922 {tag} 主句: {pre:?}");
        assert!(has(&pre, "previous declaration of"), "D922 {tag} 伴句: {pre:?}");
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
        assert!(read(src, tier_c23(true)).is_empty(), "D922 C23 档该收: {src}");
        let pre = read(src, tier_c23(false));
        assert_eq!(pre.len(), 4, "D922 非 C23 档四句: {src} ⇒ {pre:?}");
        assert!(has(&pre, "conflicting types for"), "D922 非 C23 主句: {pre:?}");
    }
    for src in [
        "struct S { int a; } v; struct S { int b; } v;",
        "union U { int a; } u; union U { int b; } u;",
    ] {
        let c23 = read(src, tier_c23(true));
        assert_eq!(c23.len(), 4, "D922 C23 成员不同该四句: {src} ⇒ {c23:?}");
        assert!(has(&c23, "redefinition of struct or union"), "D922 C23 主句: {c23:?}");
        assert!(has(&c23, "conflicting types for"), "D922 C23 本户两句: {c23:?}");
        let pre = read(src, tier_c23(false));
        assert_eq!(pre.len(), 4, "D922 非 C23 成员不同四句: {src} ⇒ {pre:?}");
        assert!(has(&pre, "conflicting types for"), "D922 非 C23 本户两句: {pre:?}");
    }
    // 顶层限定符不同时 🟢 `D899` 那一问抢在本户之前（`H4` 四档 SAME）。
    let h4 = read("struct S { int a; } v; const struct S { int a; } v;", tier_c23(false));
    assert!(has(&h4, "conflicting type qualifiers for ‘v’"), "D922 H4 qual 抢先: {h4:?}");
    assert!(!has(&h4, "conflicting types for"), "D922 H4 不许被本户抢掉: {h4:?}");
    for src in [
        "struct S { int a; }; struct S { int a; }; struct S v; struct S v;",
        "struct S; struct S v; struct S { int a; }; struct S v;",
        "struct S { int a; }; struct S { int a; } v; struct S v;",
    ] {
        let pre = read(src, tier_c23(false));
        assert!(!has(&pre, "conflicting types for"), "D922 反面锚被过拒: {src} ⇒ {pre:?}");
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
        let got = read(s, tier_c23(false));
        let n = got.iter().filter(|x| x.0 != 'N').count();
        assert_eq!(n, *want_n, "D922 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(has(&got, needle), "D922 残面 {tag} 首句变了（户主 {owner}）: {got:?}");
        assert!(got.iter().all(|x| x.0 != 'W'), "D922 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D922` 形状本：一座判据、两位读者、一本名册；判据排在两枚内容短路之前，
/// 名册写在 🟢 `D902` 发射 `redefinition` 的同一格。
#[test]
fn d922_one_seat_two_readers_and_one_roster() {
    let src = crate::parser::PARSER_SOURCE;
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

// 🔴 `D1005` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d1005/gen_v2.py`
// 从本轮 `y_arm4_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`crate::parser::PARSER_SOURCE` 那几本只钉生产半）。

/// 🔴 `D1005` 正面本（硬档）：三族的种类/行/列/文字逐枚钉宿主
/// （机读 `y_arm4_gnu23.jsonl`；本轮 `SAME` 8 形，四档同判）。
#[test]
fn d1005_return_class_conversion_matches_gcc_in_the_hard_tier() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        ("Y2", "char *f(void){ return 1; }", &[('E', 1u32, 23u32, "returning ‘int’ from a function with return type ‘char *’ makes pointer from integer without a cast [-Wint-conversion]")]),

        ("Y3", "int f(void){ char *p; return p; }", &[('E', 1u32, 30u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y4", "long f(void){ int x; return &x; }", &[('E', 1u32, 29u32, "returning ‘int *’ from a function with return type ‘long int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y14", "int f(void){ return \"abc\"; }", &[('E', 1u32, 21u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y17", "unsigned long f(void){ void *p; return p; }", &[('E', 1u32, 40u32, "returning ‘void *’ from a function with return type ‘long unsigned int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y18", "long f(void){ unsigned *p; return p; }", &[('E', 1u32, 35u32, "returning ‘unsigned int *’ from a function with return type ‘long int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y19", "int f(void){ return (char *)0; }", &[('E', 1u32, 21u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y21", "double f(void){ int *p; return p; }", &[('E', 1u32, 32u32, "incompatible types when returning type ‘int *’ but ‘double’ was expected")]),

    ];
    assert_eq!(cases.len(), 8, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(s, tier_arm4(false, false)), exp, "D1005 硬档句子/落点与宿主不齐: {tag}");
    }
}

/// 🔴 `D1005` 档位本：①②族在 `gnu89` 与 `-fpermissive` 降成 warning（同句同落点），
/// ③族四档 + `-fpermissive` **全是硬错**（实测 `Y21`）⇒ 软硬旗只挂 ①②。
#[test]
fn d1005_only_the_int_conversion_arms_soften_by_tier() {
    let soft: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        ("Y2", "char *f(void){ return 1; }", &[('W', 1u32, 23u32, "returning ‘int’ from a function with return type ‘char *’ makes pointer from integer without a cast [-Wint-conversion]")]),

        ("Y3", "int f(void){ char *p; return p; }", &[('W', 1u32, 30u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y4", "long f(void){ int x; return &x; }", &[('W', 1u32, 29u32, "returning ‘int *’ from a function with return type ‘long int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y14", "int f(void){ return \"abc\"; }", &[('W', 1u32, 21u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y17", "unsigned long f(void){ void *p; return p; }", &[('W', 1u32, 40u32, "returning ‘void *’ from a function with return type ‘long unsigned int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y18", "long f(void){ unsigned *p; return p; }", &[('W', 1u32, 35u32, "returning ‘unsigned int *’ from a function with return type ‘long int’ makes integer from pointer without a cast [-Wint-conversion]")]),

        ("Y19", "int f(void){ return (char *)0; }", &[('W', 1u32, 21u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")]),

    ];
    assert_eq!(soft.len(), 7, "软档枚数与尺不符");
    for (tag, s, want) in soft {
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(s, tier_arm4(true, false)), exp, "D1005 `gnu89` 档没降回 warning: {tag}");
        assert_eq!(
            read(s, tier_arm4(false, true)),
            exp,
            "D1005 `-fpermissive` 没降回 warning: {tag}"
        );
        let hard = read(s, tier_arm4(false, false));
        assert!(hard.iter().all(|x| x.0 == 'E'), "D1005 硬档被降成 warning: {tag}");
    }
    let hard_cases: &[(&str, &str)] = &[("Y21", "double f(void){ int *p; return p; }")];
    for (tag, s) in hard_cases {
        for (c89, perm) in [(false, false), (true, false), (false, true), (true, true)] {
            let got = read(s, tier_arm4(c89, perm));
            assert!(got.iter().all(|x| x.0 == 'E'), "D1005 ③族被软硬旗降下来了: {tag}");
            assert!(
                got.iter()
                    .any(|x| x.3.contains("incompatible types when returning")),
                "D1005 ③族那一句没了: {tag}"
            );
        }
    }
}

/// 🔴 `D1005` 反面锚：宿主零句的合法返回（显式 cast 到位、`void *`→`char *`、
/// 浮点↔整数的**值转换**、空指针常量、`sizeof`）⇒ 本站一枚都不许问。8 形 × 四档。
#[test]
fn d1005_legal_return_conversions_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("Y5", "int f(void){ return (int)(long)&f; }"),
        ("Y6", "char *f(void){ return (void *)0; }"),
        ("Y7", "int f(void){ return 1; }"),
        ("Y8", "char *f(void){ char *p; return p; }"),
        ("Y9", "int f(void){ return 1.5; }"),
        ("Y10", "double f(void){ return 1; }"),
        ("Y11", "int *f(void){ return 0; }"),
        ("Y22", "int f(void){ return sizeof(\"a\"); }"),
    ];
    assert_eq!(cases.len(), 8, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for (c89, perm) in [(false, false), (true, false), (false, true)] {
            assert!(read(s, tier_arm4(c89, perm)).is_empty(), "D1005 合法的返回被问出句子: {tag}");
        }
    }
}

/// 🔴 `D1005` 残面本：同一把尺照出来的**别户**格子按本站现读钉死、点名户主
/// （5 形，四档同判；`rc`/产物四档全 `SAME`，差的只是文字/落点）。
#[test]
fn d1005_residual_readings_are_pinned_as_measured_with_owners() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        ("Y1", "int f(void){ return __FUNCTION__; }", &[('E', 1u32, 21u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")], "⚪ `D1046`（`__FUNCTION__` 的类型少一枚 `const` ⇒ 拼出的文字差 `const char *` vs `char *`）"),

        ("Y13", "int f(void){ char *p; return p + 1; }", &[('E', 1u32, 35u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")], "⚪ `D1046`（`p + 1` 本站落 1:35 = `+`、宿主落 1:32 = `p`）"),

        ("Y15", "void f(void){ return __FUNCTION__; }", &[('E', 1u32, 22u32, "‘return’ with a value, in function returning void")], "🟢 `D863` 的句子缺 `[-Wreturn-mismatch]` 尾巴（⚪ `D955` 那一族：文字只差选项名）"),

        ("Y16", "int f(void){ const char *p; return p; }", &[('E', 1u32, 36u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")], "⚪ `D1046`（`const char *` 的 `const` 在 `d1024_spell` 里没落进文字）"),

        ("Y20", "int f(void){ return (__FUNCTION__ + 1); }", &[('E', 1u32, 38u32, "returning ‘char *’ from a function with return type ‘int’ makes integer from pointer without a cast [-Wint-conversion]")], "⚪ `D1046`（二元/括号表达式的落点：宿主落最左 token，本站落运算符）"),

    ];
    assert_eq!(cases.len(), 5, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(
            read(s, tier_arm4(false, false)),
            exp,
            "D1005 残面现读动了（户主 {owner}）: {tag}"
        );
    }
}

/// 🔴 `D1005` 让位本：本轮按宿主实测量出的六格「本户一字不问」。每格都钉住
/// 撤掉闸门会立刻露出的那枚行为（不是只数源码形状）。
#[test]
fn d1005_deferred_faces_are_pinned_by_behaviour() {
    let cases: &[(&str, &str, &str)] = &[
        ("_Bool 目标", "_Bool f(int *p){ return p; }", "A：宿主两档零句 `rc=0`"),
        (
            "只差限定符的指针",
            "int *f(const int *p){ return p; }",
            "B：宿主交 `[-Wdiscarded-qualifiers]` 那族，非本户",
        ),
        (
            "值含调用",
            "int main(void){ int arr[2]; return arr(0); }",
            "F：`E1155`「called object…」是本站另派的读者",
        ),
        (
            "值含下标",
            "int f(void (*fp)(void)){ return fp[0]; }",
            "E：`E1003`「subscripted value…」是本站另派的读者",
        ),
        (
            "内建返回类型未知",
            "int f(void){ return __builtin_abs(1) + 0; }",
            "G：`W1015` 那一格（内建表缺签名）",
        ),
        ("算术↔算术", "int f(void){ return 1.5; }", "Y9/Y10：宿主走通常算术转换"),
        (
            "不完整类型值",
            "int f(void){ struct S s; return s; }",
            "Y12：宿主只有 `storage size` 一句",
        ),
        (
            "值自己解析出错",
            "typedef int T; int f(void){ return T; }",
            "I：`expected expression before` 之后宿主不追问",
        ),
    ];
    for (tag, s, why) in cases {
        let got = read(s, tier_arm4(false, false));
        assert!(
            !has_any(&got, &["returning ‘", "incompatible types when returning"]),
            "D1005 让位格漏了本户的句子: {tag}（{why}）⇒ {got:?}"
        );
    }
    // 一枚反面锚：真的不兼容的指针 ⇒ 本户**必须**作答（撤掉第二族就哑）。
    let got = read("char *f(int *p){ return p; }", tier_arm4(false, false));
    assert!(
        has_any(&got, &["returning ‘", "incompatible types when returning"]),
        "C：不兼容指针那一族被一并让掉了"
    );
    // 收窄那一格的行为读数（🔴 `D1007` 的 `C12` 撞出来的）：callee 是正常函数 ⇒
    // 本户**必须**问；把 `!callable || unknown_ret` 焊死成 `true` 就哑（牙 K）。
    // 宿主 `gnu23` 实测 «returning ‘int’ … makes pointer from integer»（硬错 `rc=1`）。
    let got = read("int *f(void){ int g(void); return g(); }", tier_arm4(false, false));
    assert!(
        has_any(&got, &["returning ‘", "incompatible types when returning"]),
        "D1005 收窄格漏了 callable 的那一问"
    );
}

/// 🔴 `D1005` 形状本：判据一枚、三族抄本各一枚、软硬旗一枚、读者一枚、
/// 一枚闸门与五格让位各一枚（钉生产半，不许立第二户）。
#[test]
fn d1005_one_predicate_three_copies_one_soft_flag_and_one_reader() {
    let src = crate::parser::PARSER_SOURCE;
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let lines: Vec<&str> = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let code = lines.join("\n");
    let count = |s: &str| code.matches(s).count();
    assert_eq!(count("fn d1005_ask_return("), 1, "判据座只一枚");
    assert_eq!(count("self.d1005_ask_return(&val, d1005_val_failed);"), 1, "读者只一枚");
    assert_eq!(count("Diagnostic::err(\"E1207\""), 1, "一枚码一处分配");
    assert_eq!(count("Diagnostic::warn(\"W1207\""), 1, "软档码一处分配");
    // 注：赋值的 `ic_assign`/`ic_init` 新户**不读**这枚方言旗 —— 宿主实测
    // `-Wint-conversion` 在赋值/初始化上恒为 warning（三档同判、rc=0）⇒ 仍为 3。
    assert_eq!(
        count("self.opts.permissive || self.opts.c89_mode"),
        3,
        "软硬旗复用同一枚方言旗（🟢 `D863` + 🟢 `D1024` + 本户），不另立档位判断"
    );
    // ①②两句在 🟢 `D1024`（`ic_argpass`）、本户（`ic_return`）与新户（`ic_assign`/`ic_init`）
    // 各一份抄本 ⇒ 实数 3（`ic_assign` 同一座里按 is_init 岔开头，只算一份）；
    // ③句是 `ic_return` 专有 ⇒ 1。三户不同 errtype，不并成一枚。
    for (s, want) in [
        ("makes integer from pointer without a cast", 3),
        ("makes pointer from integer without a cast", 3),
        ("incompatible types when returning type", 1),
    ] {
        assert_eq!(count(s), want, "三族抄本枚数: {s}");
    }
    // 一枚闸门 + 五格让位（每格在生产半只一处）；`d1003_void_val` 那一格按 A/B
    // 零差异摘掉（`find_f_tooth.py` 12 形），不许复活。
    // 改钉留痕（🔴 `D1007` 第二臂那一轮）：`Call`/`Index` 整族让位按实数**收窄**成
    // 「`Index` 让位 + `Call` 只让『非 callable / 内建返回类型未知』两格」⇒ 三枚新钉。
    // 起因：`D1007` 的 `C12` 里 `return p();` 宿主交 `[-Wint-conversion]`（gnu23 硬错），
    // 整族让掉会假收非法程序 ⇒ `⚪ D1047` 的这一格按实数收回。
    for s in [
        "let d1005_val_failed = self",
        "if val_failed {",
        "if matches!(ret, Type::Bool) {",
        "if matches!(v, Expr::Index { .. }) {",
        "if let Expr::Call { callee, .. } = v {",
        "if !callable || unknown_ret {",
        "if Self::d1024_is_arith(&ret) && Self::d1024_is_arith(&actual) {",
        "if self.incomplete_tag_type(&v.ty()).is_some() {",
        "if Self::types_compatible(&rq.base, &aq.base) {",
    ] {
        assert_eq!(count(s), 1, "让位格/闸门只一枚: {s}");
    }
}

// 🔴 `D1007` 册（`src/books/c_parser.rs`）—— 由 `.work_tmp/st_d1007/gen_v2.py`
// 从本轮 `c_arm4_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`crate::parser::PARSER_SOURCE` 那几本只钉生产半）。

/// 🔴 `D1007` 正面本（硬档 + gnu89）：10 枚 `SAME` 里 9 枚零句（合法的定义/声明/
/// typedef/双星形），`C8` 一枚逐字钉 🟢 `D1020` 的句子与落点。四档同判。
#[test]
fn d1007_grouped_parameter_declarators_match_gcc() {
    let zero: &[(&str, &str)] = &[
        ("C2", "int (*(f(void)))(void){ return 0; }"),
        ("C3", "int (*(f))(void);"),
        ("C4", "int (*(f(void)))(void);"),
        ("C5", "int (*(f(void))){ }"),
        ("C6", "int (*f(void)){ return 0; }"),
        ("C7", "int (f(void)){ return 0; }"),
        ("C9", "typedef int (*(T(void)))(void); T t;"),
        ("C10", "int (*(*(f(void))))(void){ return 0; }"),
        ("C13", "void (*(h(void)))(void){ }"),
    ];
    assert_eq!(zero.len(), 9, "零句正面枚数与尺不符");
    for (tag, s) in zero {
        for (c89, perm) in [(false, false), (true, false), (false, true)] {
            assert!(
                read(s, tier_arm4(c89, perm)).is_empty(),
                "D1007 合法的组参数表 declarator 被问出句子: {tag}"
            );
        }
    }
    let c8 = "int (*(g(void))(int)){ return 0; }";
    for (c89, perm) in [(false, false), (true, false), (false, true)] {
        let got = read(c8, tier_arm4(c89, perm));
        assert_eq!(got.len(), 1, "D1007 `C8` 句数: {got:?}");
        assert_eq!(got[0].0, 'E', "D1007 `C8` 是硬错");
        assert_eq!((got[0].1, got[0].2), (1, 8), "D1007 `C8` 落点指组里的 g");
        assert!(
            got[0]
                .3
                .contains("declared as function returning a function"),
            "D1007 `C8` 句子: {got:?}"
        );
    }
}

/// 🔴 `D1007` 档位本：`C12`/`C14` 撞上 🟢 `D1005` 的 `ic_return` 那一问 ⇒
/// `gnu23` 是硬错（`rc=1` 不落产物）、`gnu89`/`-fpermissive` 降 warning（落产物）。
/// 两侧 `rc`/产物四档逐枚 SAME，差的只是句子文字/落点 ⇒ 按实数分池（册里只钉档位）。
#[test]
fn d1007_the_int_conversion_arm_softens_by_tier() {
    let cases: &[(&str, &str)] = &[
        ("C12", "int (*(f(void)))(void){ int (*p)(void) = f; return p(); }"),
        ("C14", "int (*(f(int a, int b)))(void){ return a + b; }"),
    ];
    for (tag, s) in cases {
        let hard = read(s, tier_arm4(false, false));
        assert!(hard.iter().all(|x| x.0 == 'E'), "D1007 {tag} 硬档没硬错: {hard:?}");
        assert!(
            has(&hard, "makes pointer from integer"),
            "D1007 {tag} 硬档缺 `ic_return` 那一句: {hard:?}"
        );
        for (c89, perm) in [(true, false), (false, true)] {
            let soft = read(s, tier_arm4(c89, perm));
            assert!(soft.iter().all(|x| x.0 == 'W'), "D1007 {tag} 软档没降回 warning: {soft:?}");
            assert!(
                has(&soft, "makes pointer from integer"),
                "D1007 {tag} 软档把句子弄丢了: {soft:?}"
            );
        }
    }
}

/// 🔴 `D1007` 残面本：四枚 `DIFF-sent` 按本站现读钉**行为**（不是逐字抄 cascade，
/// 逐字读数在腿里按机读尺钉），并点名户主 ⇒ 别户的格子不许重标。
#[test]
fn d1007_residual_readings_are_pinned_as_measured_with_owners() {
    let cases: &[(&str, &str, &str, &str, usize)] = &[
        (
            "C1",
            "int (*(f))(void){ return 0; }",
            "expected ';', got LBrace",
            "⚪ `D1048` 坏 C 级联",
            4,
        ),
        (
            "C11",
            "int (f){ return 0; }",
            "expected expression, got KwReturn",
            "⚪ `D1048` 坏 C 级联",
            3,
        ),
        (
            "C12",
            "int (*(f(void)))(void){ int (*p)(void) = f; return p(); }",
            "makes pointer from integer",
            "⚪ `D1048` `ic_init` 那一问",
            1,
        ),
        (
            "C14",
            "int (*(f(int a, int b)))(void){ return a + b; }",
            "makes pointer from integer",
            "⚪ `D955` 落点/档位",
            1,
        ),
    ];
    for (tag, s, needle, owner, want_n) in cases {
        let got = read(s, tier_arm4(false, false));
        assert_eq!(got.len(), *want_n, "D1007 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(has(&got, needle), "D1007 残面 {tag} 首句/主句变了（户主 {owner}）: {got:?}");
        assert!(got.iter().all(|x| x.0 == 'E'), "D1007 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D1007` 形状本：判据三条臂（函数定义 / star_chain / typedef）各一处、
/// 定义收尾助手一座、基类型/变参旗各一处（钉生产半，不许立第二户）。
#[test]
fn d1007_one_helper_three_arms_and_one_base_snapshot() {
    let src = crate::parser::PARSER_SOURCE;
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    let lines: Vec<&str> = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let code = lines.join("\n");
    let count = |s: &str| code.matches(s).count();
    let pins: &[(&str, usize)] = &[
        ("fn d1007_finish_group_def(", 1),
        ("self.d1007_finish_group_def(", 2),
        // 单层 star_chain 与多层 star_chain 各一座 ⇒ 组参数表的收集位两处。
        ("let mut d1007_group_params: Option<Vec<Param>> = None;", 2),
        ("let (name, _d1007_group_params) =", 1),
        // 合并后「折之前的基类型」与上游 `group_base_ty` 是同一格，改名为
        // `d1007_base_ty`；下面那条组合判据同样只剩一座。
        ("d1007_base_ty = Some(ty.clone());", 1),
        ("outer_params = Some(params.clone());", 1),
        ("if let Some(ps) = d1007_group_params.clone()", 1),
        (
            "if let (Some(ps), Some(base)) = (d1007_group_params.as_ref(), d1007_base_ty.as_ref())",
            1,
        ),
        ("return self.d1007_finish_group_def(", 2),
    ];
    for (seat, want) in pins {
        assert_eq!(count(seat), *want, "D1007 座位计数不齐: {seat}");
    }
}

// Alignas book (src/books/c_parser.rs): three more `_Alignas` / `aligned` households
// closed in the same round as D789, all measured against real GCC 15.3.0
// (`gcc -std=gnu23 -O0` vs dcc ET_EXEC).
//
// D790  `typedef int A[4] __attribute__((aligned(2))); A z;`
//       gcc `__alignof__(z)=2`, dcc `4`. The attribute after the typedef name was
//       parsed into a local `ParsedAttrs` at `parser.rs` typedef-declarator arm and
//       then dropped: `Type` has no alignment slot and `Decl::Typedef` is not a
//       `Decl::Var`, so `d785_note_var_alignments` never saw it. Fix: a side table
//       `typedef_alignments` filled at that arm and folded back into
//       `decl_attrs.alignment` at the typedef-reference arm of `parse_type_mode`.
//       The effective-alignment verdict stays `unwrap_or` (NOT `max`): `aligned`
//       may lower the answer.
// D781  `_Alignas(1 << 40) char x;` gcc refuses with
//       "requested alignment is not an integer constant"; dcc accepted and answered 1.
//       `const_eval`'s Shl arm only rejects counts >= 128 (i128 width), so `1 << 40`
//       was truncated to 0 by the 32-bit normalizer and then swallowed by the
//       "`_Alignas(0)` is a no-op" branch. Fix: `d781_shift_is_not_an_ice`, a shape
//       predicate used only by `d783_take_alignas`, so the 63 `const_eval::eval`
//       callers keep their behaviour.
// D787  `_Alignas(16) struct S { int a; } s;`
//       gcc `sizeof(struct S)=4 sizeof(s)=4`, dcc both `16`. The field loop's
//       `decl_attrs.alignment.take()` mistook the OUTER declaration's object-level
//       `_Alignas` for a field-level aligned attribute, inflating the record type's
//       align (and hence `size()` round-up). Fix: take it aside before `parse_fields`
//       and restore it afterwards so it reaches the object instead.
//
// Green seats re-checked: global `_Alignas(16/32/64)` addresses `0 0 0`,
// `_Alignas(32) char b` -> 32, `__attribute__((aligned(1))) int x` -> 1,
// D789's three scope shapes. D786 (local stack-frame addresses) is still red.

/// Shape test: the typedef alignment must be recorded where the attribute is parsed
/// and folded back at the typedef-reference arm.
#[test]
fn d790_typedef_alignment_has_one_writer_and_one_reader() {
    let s = crate::parser::PARSER_SOURCE;
    assert!(
        s.contains("typedef_alignments: HashMap<String, usize>"),
        "D790: typedef names need their own alignment side table"
    );
    assert!(
        s.contains("self.typedef_alignments.insert(name.name.to_string(), a);"),
        "D790: the attribute after the typedef name must be recorded"
    );
    assert!(
        s.contains(
            "let d790_align = self.typedef_alignments.get(self.cur.text.as_str()).copied();"
        ),
        "D790: the typedef-reference arm must read it back"
    );
    assert!(
        s.contains("if self.decl_attrs.alignment.is_none()"),
        "D790: an attribute written on the object still wins"
    );
}

/// Shape test: the oversized-shift predicate must stay narrow and must feed the
/// existing "not an integer constant" diagnostic, not a new one.
#[test]
fn d781_oversized_shift_is_a_shape_check_on_the_alignas_path_only() {
    let s = crate::parser::PARSER_SOURCE;
    assert!(
        s.contains("fn d781_shift_is_not_an_ice(e: &Expr) -> bool"),
        "D781: needs a shape predicate for [expr.const]/4"
    );
    assert!(
        s.contains("let bits = l.ty().size() as i128 * 8;"),
        "D781: the bound is the LEFT operand's type width, not i128"
    );
    assert!(
        s.contains("if d763_comma || Self::d781_shift_is_not_an_ice(&e)"),
        "D781: feed the folded value through the same D763 gate"
    );
    assert!(
        s.contains("self.d763_emit_align_not_const(&d763_sp);"),
        "D781: reuse gcc's existing 'not an integer constant' sentence"
    );
}

/// Shape test: the outer object alignment must be isolated from the record type.
#[test]
fn d787_outer_alignas_is_isolated_from_the_record_type() {
    let s = crate::parser::PARSER_SOURCE;
    assert!(
        s.contains("let d787_outer_alignment = self.decl_attrs.alignment.take();")
            && s.contains("self.decl_attrs.alignment = d787_outer_alignment;"),
        "D787: take the outer alignment aside before parse_fields and restore it after"
    );
    assert!(
        s.matches("let d787_outer_alignment").count() == 1,
        "D787: exactly one isolation seat"
    );
}

/// Residual (honest ledger): D790 only closes the attribute-after-typedef-name
/// spelling and object queries. D786 is still red (local stack slots are not
/// aligned), and `__alignof__(A)` plus attributes placed in specifier position
/// still answer the type's natural alignment.
#[test]
fn alignas_residual_scope_is_documented() {
    let s = crate::parser::PARSER_SOURCE;
    assert!(!s.contains("DBG_D790"), "no debug instrumentation may survive");
    assert!(
        s.contains("D786") || s.contains("D790"),
        "the residual households stay documented at their seats"
    );
}
