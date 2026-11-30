// 册 `cpp_template`：偏特化包吸收与模板实参摊平。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// 🔴 `D334` 册（`src/books/cpp_template.rs`）—— 由 `.work_tmp/st_d334/gen_d334.py` 生成，勿手抄。
// 本户两座判据：① 偏特模式里 `Nrest...` 的 `PatternArg::Pack` + `pick_partial`
// 末段吸收；② 类内静态成员初值里 template-id 实参表的 `expand_tpl_args` 摊平。

use crate::cpp::mangle::MangleType;
use crate::cpp::parser::{CppDecl, CppExpr, CppParser};
use crate::cpp::template::TemplateRegistry;

/// 形状本：偏特模式只多**一格** `Pack`，其读者恰好是「解析 / 打印 / 形参名 /
/// 塑型 / 结构化匹配 / 择偏特」六处；摊平只在 `expand_tpl_args` 一座，由
/// `expand_decl` 的 `MemberVar` 臂引入。上游 G12/M52 的 `in_pattern` 语境不得摘。
#[test]
fn d334_one_seat_two_arms() {
    let tpl = include_str!("../cpp/template.rs");
    let pe = include_str!("../cpp/pack_expand.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let pins: &[(&str, &str, usize)] = &[
        ("variant", "    Pack(Box<PatternArg>),", 1),
        ("parse", "return Some(PatternArg::Pack(Box::new(parse_pattern_arg(", 1),
        ("parse_suffix", "if let Some(rest) = s.strip_suffix(\"...\") {", 1),
        ("pick", "let pack_tail = matches!(pats.last(), Some(PatternArg::Pack(_)));", 1),
        ("match_pack", "            PatternArg::Pack(inner) => {", 1),
        (
            "match_pack_bind",
            "return bind(name, &MangleType::VariadicPack(vec![arg.clone()]), bindings);",
            1,
        ),
        ("absorb", "let rest = MangleType::VariadicPack(args[fixed..].to_vec());", 1),
        ("membervar", "=> expand_expr(init, ctx),", 1),
        ("flatten", "fn expand_tpl_args(targs: &mut Vec<MangleType>, ctx: &PackCtx) {", 1),
        ("tplstatic", "CppExpr::TplStaticAccess { args: targs, tail, .. } => {", 1),
    ];
    for (what, seat, want) in pins {
        let src = if matches!(*what, "membervar" | "flatten" | "tplstatic") {
            pe
        } else {
            tpl
        };
        let code = compact(src);
        let needle = compact(seat);
        assert_eq!(
            code.matches(needle.as_str()).count(),
            *want,
            "D334 {what} 座位计数不齐: {seat}"
        );
    }
    // 上游绿座连坐：`substitute_type_ex` 在包模式里保留形参名的那一格不许动
    // (G12/M52)，`expand_list` 的 `CppExpr` 列表语境仍是唯一入口。
    assert!(
        tpl.contains("if in_pattern && matches!(a, MangleType::VariadicPack(_))"),
        "D334 不许摘掉 G12/M52 的 in_pattern 语境"
    );
    assert!(
        pe.contains("fn expand_list(list: &mut Vec<CppExpr>, ctx: &mut PackCtx)"),
        "D334 不许摘掉既有参数列表语境"
    );
    assert!(tpl.contains("fn pad_pattern_args("), "D334 不许改写模式补齐真源");
}

/// 行为本：`sum<N1toN...>::value` 在 `N1toN = {2, 3}` 的实例里必须摊成
/// `sum<2, 3>::value`；包为空 (`{ }`) 时摊成 `sum<>::value`。摊不开的形状
/// (没有任何包长可依) 必须原样保留, 不能悄悄丢掉实参。
#[test]
fn d334_expand_tpl_static_access_pack_args() {
    let src = "template<int N0, int... N1toN> struct sum { \
               static constexpr auto value = sum<N1toN...>::value; };";
    let mut p = CppParser::new(src.as_bytes(), "d334.cpp");
    let decls = p.parse_top_level().expect("parse ok");
    let class = decls
        .iter()
        .find_map(|d| match d {
            CppDecl::Template { decl, .. } => match &**decl {
                CppDecl::Class(_) => Some((**decl).clone()),
                _ => None,
            },
            CppDecl::Class(_) => Some(d.clone()),
            _ => None,
        })
        .expect("sum 类体");
    let args_of = |d: &CppDecl| -> Vec<MangleType> {
        let CppDecl::Class(c) = d else {
            panic!("不是类体")
        };
        let CppDecl::MemberVar {
            init: Some(CppExpr::TplStaticAccess { args, .. }),
            ..
        } = &c.members[0]
        else {
            panic!("初值不是 TplStaticAccess")
        };
        args.clone()
    };
    let before = args_of(&class);
    assert!(
        matches!(before.as_slice(), [MangleType::VariadicPack(_)]),
        "夹具的包形态被 parser 改了: {before:?}"
    );

    let mut inst = class.clone();
    crate::cpp::pack_expand::expand_packs_in(
        &mut inst,
        &["N0".to_string(), "N1toN".to_string()],
        &[
            MangleType::NonType(1),
            MangleType::VariadicPack(vec![MangleType::NonType(2), MangleType::NonType(3)]),
        ],
    )
    .expect("摊平");
    let after = args_of(&inst);
    assert_eq!(
        after,
        vec![MangleType::NonType(2), MangleType::NonType(3)],
        "D334 包展开没摊成具体实参: {after:?}"
    );

    let mut empty = class.clone();
    crate::cpp::pack_expand::expand_packs_in(
        &mut empty,
        &["N0".to_string(), "N1toN".to_string()],
        &[MangleType::NonType(1), MangleType::VariadicPack(vec![])],
    )
    .expect("空包摊平");
    let after_empty = args_of(&empty);
    assert!(after_empty.is_empty(), "D334 空包必须摊成 sum<>: {after_empty:?}");

    // 没有包实参的实例不该被改写 (入口门: 「没有包实参时不改动 AST」)。
    let mut plain = class;
    crate::cpp::pack_expand::expand_packs_in(
        &mut plain,
        &["N0".to_string(), "N1toN".to_string()],
        &[MangleType::NonType(1), MangleType::NonType(2)],
    )
    .expect("非包实例");
    assert!(
        matches!(args_of(&plain).as_slice(), [MangleType::VariadicPack(_)]),
        "D334 非包实例被误改写"
    );
}

/// 残面本：本户只管「偏特模式里的包展开」与「类内初值实参表的包摊平」两处。
/// 函数模板的 `args...` 列表展开、`sizeof...(Args)` 与 `A... args` 形参摊平
/// 仍由既有 G12/M52 三处判据负责, 不在本户改动范围。
#[test]
fn d334_residual_scope_is_pinned() {
    let pe = include_str!("../cpp/pack_expand.rs");
    assert!(pe.contains("fn expand_fn("), "G12 形参包摊平仍在");
    assert!(pe.contains("CppExpr::Sizeof(SizeofArg::Pack(n))"), "G12 sizeof... 仍在");
    assert!(pe.contains("CppExpr::PackExpansion(pat) => {"), "G12 列表语境展开仍在");
}

/// 行为本（择偏特）：`sum<N0, N1toN...>` 对 `<1,2>` / `<5,5,11>` 必须命中
/// 偏特并把剩余实参绑成一枚 `VariadicPack`；`<>` 由全特快路负责，不该命中
/// 这条带 `N0` 的模式。牙 A（摘掉 `...` 解析格）会让这枚断言先红。
#[test]
fn d334_pick_partial_binds_trailing_pack() {
    let src = "template <int...> struct sum; \
               template <int N0, int... N1toN> struct sum<N0, N1toN...> { \
                 static constexpr auto value = N0 + sum<N1toN...>::value; }; \
               template <> struct sum<> { static constexpr auto value = 0; };";
    let mut p = CppParser::new(src.as_bytes(), "d334.cpp");
    let decls = p.parse_top_level().expect("parse ok");
    let mut reg = TemplateRegistry::default();
    for d in &decls {
        match d {
            CppDecl::Template {
                params,
                requires,
                decl,
                ..
            } => {
                reg.register(params, requires, decl);
            },
            CppDecl::PartialSpec {
                params,
                pattern_text,
                decl,
                ..
            } => {
                let names: Vec<String> = params.params.iter().map(|x| x.name.clone()).collect();
                if let CppDecl::Class(c) = &**decl {
                    reg.register_partial(c.name.clone(), &names, pattern_text.clone(), decl);
                }
            },
            _ => {},
        }
    }
    let got = reg.pick_partial("sum", &[MangleType::NonType(1), MangleType::NonType(2)]);
    assert!(got.is_some(), "D334 偏特化没被选中 (包展开模式没匹配上)");
    let (_decl, pnames, bound) = got.unwrap();
    assert_eq!(
        pnames,
        vec!["N0".to_string(), "N1toN".to_string()],
        "D334 偏特形参表不齐: {pnames:?}"
    );
    assert!(
        matches!(bound.get(1), Some(MangleType::VariadicPack(v)) if v.len() == 1),
        "D334 尾部包没吸收剩余实参: {bound:?}"
    );
    let long = reg.pick_partial(
        "sum",
        &[
            MangleType::NonType(5),
            MangleType::NonType(5),
            MangleType::NonType(11),
        ],
    );
    assert!(
        matches!(long.as_ref().and_then(|x| x.2.get(1)),
                     Some(MangleType::VariadicPack(v)) if v.len() == 2),
        "D334 三元包吸收枚数不对: {long:?}"
    );
    assert!(
        reg.pick_partial("sum", &[]).is_none(),
        "D334 `sum<>` 不该命中带 N0 的偏特 (全特快路负责)"
    );
}
