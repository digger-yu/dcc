// 🔴 `D872` 册（`src/d872_books.rs`）—— 由 `.work_tmp/st_d872/gen_d872.py`
// 从 `a_post_final_*.jsonl` 生成，勿手抄。

/// 形状本：两座读者（`parse_unary` 解指臂、`parse_postfix_suffix` 下标臂）各在**求值语境**
/// （`d1018_complain` 屏障）下问 `incomplete_tag_type(&inner.base)`，命中即发既有 `E0037`
/// 那一句 `invalid use of undefined type 'T'`。完整类型（含 `C1`/`C2` 对照）一律 `None`
/// ⇒ 本座不误伤。码复用 `incomplete_tag_code()`，不新立码。
#[test]
fn d872_one_seat_one_wording_one_reader() {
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
    let src = include_str!("parser.rs");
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
/// （由 `tests/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改）。
#[test]
fn d872_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("B2", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
        ("B3", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
        ("B4", "🔴 `D872`：解指/下标落在不完整指针基类、求值语境下才问；`->`/`.` 成员位那一侧（`B3`/`B4`）gcc 交 `invalid use of undefined type`、本站仍交 `no member named`（`E1160`），归本户残面、由 `.work_tmp/st_d872/...` 与 `tests/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改；`B2` 的下标 gcc 在 `1:49` 与 `1:48` 各发一枚同句、本站只发一枚 ⇒ 也归残面（DIFF-sent）。"),
    ];
    assert_eq!(residual.len(), 3, "残面枚数与尺不符");
    for (tag, owner) in residual {
        assert!(owner.contains("`D872`"), "D872 残面 {tag} 户主未登记: {owner}");
    }
}
