// 🔴 `D1007` 册（`src/d1007_books.rs`）—— 由 `.work_tmp/st_d1007/gen_v2.py`
// 从本轮 `c_arm4_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`include_str!("parser.rs")` 那几本只钉生产半）。

/// 档位读者：`c89_mode` / `permissive` 两张旗按参数给。
fn d1007_read_tier(src: &str, c89: bool, permissive: bool) -> Vec<(char, u32, u32, String)> {
    let opts = crate::parser::ParseOptions {
        is_c23: !c89,
        c89_mode: c89,
        permissive,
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
        .filter(|x| x.0 != 'N')
        .collect()
}

fn d1007_has(got: &[(char, u32, u32, String)], needle: &str) -> bool {
    got.iter().any(|x| x.3.contains(needle))
}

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
                d1007_read_tier(s, c89, perm).is_empty(),
                "D1007 合法的组参数表 declarator 被问出句子: {tag}"
            );
        }
    }
    let c8 = "int (*(g(void))(int)){ return 0; }";
    for (c89, perm) in [(false, false), (true, false), (false, true)] {
        let got = d1007_read_tier(c8, c89, perm);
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
        let hard = d1007_read_tier(s, false, false);
        assert!(hard.iter().all(|x| x.0 == 'E'), "D1007 {tag} 硬档没硬错: {hard:?}");
        assert!(
            d1007_has(&hard, "makes pointer from integer"),
            "D1007 {tag} 硬档缺 `ic_return` 那一句: {hard:?}"
        );
        for (c89, perm) in [(true, false), (false, true)] {
            let soft = d1007_read_tier(s, c89, perm);
            assert!(soft.iter().all(|x| x.0 == 'W'), "D1007 {tag} 软档没降回 warning: {soft:?}");
            assert!(
                d1007_has(&soft, "makes pointer from integer"),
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
        let got = d1007_read_tier(s, false, false);
        assert_eq!(got.len(), *want_n, "D1007 残面 {tag} 句数动了（户主 {owner}）: {got:?}");
        assert!(
            d1007_has(&got, needle),
            "D1007 残面 {tag} 首句/主句变了（户主 {owner}）: {got:?}"
        );
        assert!(got.iter().all(|x| x.0 == 'E'), "D1007 残面 {tag} 硬档被降软了（户主 {owner}）");
    }
}

/// 🔴 `D1007` 形状本：判据三条臂（函数定义 / star_chain / typedef）各一处、
/// 定义收尾助手一座、基类型/变参旗各一处（钉生产半，不许立第二户）。
#[test]
fn d1007_one_helper_three_arms_and_one_base_snapshot() {
    let src = include_str!("parser.rs");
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
