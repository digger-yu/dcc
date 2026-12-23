// 册 `c_preproc`：内建宏表与头文件宏的归属。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// 🔴 `D801` 册（`src/books/c_preproc.rs`）—— 由 `.work_tmp/st_d801/gen_d801.py`
// 从本轮 `b_post_*.jsonl`（9 形 × 四档）生成，勿手抄。判据在预处理器宏表，
// `parse_with_opts` 不跑预处理 ⇒ 含宏的逐字读数只在命令行腿里钉。

/// 宏表本：`<stdalign.h>` / `<stdnoreturn.h>` 的内容**不住**在内建宏表里。
#[test]
fn d801_header_macros_are_not_mode_defaults() {
    let src = crate::preproc::PREPROC_SOURCE;
    let prod = src.split("\n#[cfg(test)]").next().unwrap_or("");
    for name in ["alignas", "alignof", "noreturn"] {
        let seat = format!("pp.macros.insert(\"{}\"", name);
        assert_eq!(
            prod.matches(&seat).count(),
            0,
            "D801: `{name}` 不许再按模式无条件注入内建宏表（gcc 要显式 include）"
        );
    }
    assert_eq!(src.matches("🔴 `D801`").count(), 1, "D801: 撤表留痕只一处");
    assert_eq!(
        prod.matches("C11 <stdalign.h>: alignas/alignof 宏").count(),
        0,
        "D801: 旧的按模式注入注释也一并撤掉"
    );
    // 对照：其它内建宏照旧由同一座写入，不因撤表连坐。
    assert!(
        prod.matches("pp.define_builtin(\"__STDC__\"").count() == 1,
        "D801: 别的内建宏不许被一起撤掉"
    );
}

/// 绿件本：依赖这三枚宏的夹具改为**源码自己定义**（gcc 与本站一致）。
#[test]
fn d801_fixture_defines_the_three_header_macros_itself() {
    let src = include_str!("../../tests/fixtures/c/c11_std_headers.c");
    for (m, body) in [
        ("noreturn", "_Noreturn"),
        ("alignas", "_Alignas"),
        ("alignof", "_Alignof"),
    ] {
        let line = format!("#define {} {}", m, body);
        assert_eq!(src.matches(&line).count(), 1, "D801 绿件缺 `{line}`");
    }
    assert!(src.contains("🔴 `D801` 改钉"), "D801 绿件改钉要留痕");
}

/// 对照本：不带宏的 C11 拼法与 C23 关键字拼法，两档各自照旧。
#[test]
fn d801_control_forms_are_unchanged() {
    for src in ["_Alignas(8) int a;", "int b = _Alignof(int);"] {
        for c23 in [true, false] {
            let opts = crate::parser::ParseOptions {
                is_c23: c23,
                ..Default::default()
            };
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            assert!(ds.is_empty(), "D801 对照形 {src} c23={c23} 不该问句: {ds:?}");
        }
    }
    // C23 的 `alignas` 拼法仍由 🟢 `D783` 的词法门认（不经宏表）。
    {
        let opts = crate::parser::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_p, ds) = crate::parser::parse_with_opts(b"alignas(8) int y;", "t.c", opts);
        assert!(ds.is_empty(), "D801 C23 关键字形不该问句: {ds:?}");
    }
    // 非 C23 档 `alignas` 是普通标识符（不经宏展开也不该被 lexer 吃成关键字）。
    for c23 in [true, false] {
        let opts = crate::parser::ParseOptions {
            is_c23: c23,
            ..Default::default()
        };
        let (_p, ds) = crate::parser::parse_with_opts(b"int alignas;", "t.c", opts);
        if c23 {
            assert!(!ds.is_empty(), "D801 C23 档 `alignas` 是关键字，该拒");
        } else {
            assert!(ds.is_empty(), "D801 非 C23 档 `alignas` 是标识符，该收");
        }
    }
}

/// 残面本：本站正式尺上的差文逐枚点户主；三枚 `alignof` 形按实数移出本户尺
/// （`b_pre_*` ↔ `b_ext_post_*` 四档逐字复量确认不变，根子在 `src/tokens.rs`
/// 的关键字表 ⇒ ⚪ `D893` 的 `‘alignof’ undeclared` 残面）。
#[test]
fn d801_residual_and_external_owners_are_pinned() {
    let residual: &[(&str, &str)] = &[
        ("B1", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B2", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B6", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B8", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B9", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B10", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
        ("B12", "⚪ `D955`（`unknown type …` 措辞 + 本站自家多的级联句）"),
    ];
    for (tag, owner) in residual {
        assert!(owner.contains("`D955`"), "D801 差文 {tag} 户主未登记: {owner}");
    }
    let external: &[(&str, &str)] = &[

        ("B3", "⚪ `D893`（非 C23 档 `‘alignof’ undeclared` 措辞；根子 `src/tokens.rs:41` 的无条件关键字，与 `D801` 撤表无关）"),

        ("B7", "⚪ `D893`（同上）"),

        ("B11", "⚪ `D893`（同上）"),

    ];
    assert_eq!(external.len(), 3, "D801 移出尺的形数不符");
    for (tag, owner) in external {
        assert!(owner.contains("`D893`"), "D801 别户形 {tag} 户主未登记: {owner}");
    }
}
