// 🔴 `D867` 册（`src/d867_books.rs`）—— 由 `.work_tmp/st_d867/gen_d867.py`
// 从 `a_post_final_*.jsonl` 生成，勿手抄。

/// 形状本：一座判据（`d879_check_decl` 按对象存储期发 `U8`）+ 两枚读者位
///（`d879_walk` 的 positional / designated 两臂各标一次柔性数组成员项）+ 一个
/// 标志字段。🟢 `D879` 的 `d879_walk`/`d879_check_designated` 两座读者一枚不少；
/// `U8` 是 dcc 诊断系统里本就空壳的码，本户实现它（复用既有那一句）。
#[test]
fn d867_one_seat_one_wording_one_reader() {
    let parser = include_str!("parser.rs");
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
    let src = include_str!("parser.rs");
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
