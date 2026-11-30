// 🔴 `D1005` 册（`src/d1005_books.rs`）—— 由 `.work_tmp/st_d1005/gen_v2.py`
// 从本轮 `y_arm4_*.jsonl` 四档机读尺生成，勿手抄。独立模块 ⇒ 不进 `parser.rs`
// 的座位计数册（`include_str!("parser.rs")` 那几本只钉生产半）。

/// 档位读者：`c89_mode` / `permissive` 两张旗按参数给（软硬那一岔只在 ①②族）。
fn d1005_read_tier(src: &str, c89: bool, permissive: bool) -> Vec<(char, u32, u32, String)> {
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

fn d1005_has_own_sentence(got: &[(char, u32, u32, String)]) -> bool {
    got.iter()
        .any(|x| x.3.contains("returning ‘") || x.3.contains("incompatible types when returning"))
}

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
        assert_eq!(d1005_read_tier(s, false, false), exp, "D1005 硬档句子/落点与宿主不齐: {tag}");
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
        assert_eq!(d1005_read_tier(s, true, false), exp, "D1005 `gnu89` 档没降回 warning: {tag}");
        assert_eq!(
            d1005_read_tier(s, false, true),
            exp,
            "D1005 `-fpermissive` 没降回 warning: {tag}"
        );
        let hard = d1005_read_tier(s, false, false);
        assert!(hard.iter().all(|x| x.0 == 'E'), "D1005 硬档被降成 warning: {tag}");
    }
    let hard_cases: &[(&str, &str)] = &[("Y21", "double f(void){ int *p; return p; }")];
    for (tag, s) in hard_cases {
        for (c89, perm) in [(false, false), (true, false), (false, true), (true, true)] {
            let got = d1005_read_tier(s, c89, perm);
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
            assert!(d1005_read_tier(s, c89, perm).is_empty(), "D1005 合法的返回被问出句子: {tag}");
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
            d1005_read_tier(s, false, false),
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
        let got = d1005_read_tier(s, false, false);
        assert!(
            !d1005_has_own_sentence(&got),
            "D1005 让位格漏了本户的句子: {tag}（{why}）⇒ {got:?}"
        );
    }
    // 一枚反面锚：真的不兼容的指针 ⇒ 本户**必须**作答（撤掉第二族就哑）。
    let got = d1005_read_tier("char *f(int *p){ return p; }", false, false);
    assert!(d1005_has_own_sentence(&got), "C：不兼容指针那一族被一并让掉了");
    // 收窄那一格的行为读数（🔴 `D1007` 的 `C12` 撞出来的）：callee 是正常函数 ⇒
    // 本户**必须**问；把 `!callable || unknown_ret` 焊死成 `true` 就哑（牙 K）。
    // 宿主 `gnu23` 实测 «returning ‘int’ … makes pointer from integer»（硬错 `rc=1`）。
    let got = d1005_read_tier("int *f(void){ int g(void); return g(); }", false, false);
    assert!(d1005_has_own_sentence(&got), "D1005 收窄格漏了 callable 的那一问");
}

/// 🔴 `D1005` 形状本：判据一枚、三族抄本各一枚、软硬旗一枚、读者一枚、
/// 一枚闸门与五格让位各一枚（钉生产半，不许立第二户）。
#[test]
fn d1005_one_predicate_three_copies_one_soft_flag_and_one_reader() {
    let src = include_str!("parser.rs");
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
    assert_eq!(
        count("self.opts.permissive || self.opts.c89_mode"),
        3,
        "软硬旗复用同一枚方言旗（🟢 `D863` + 🟢 `D1024` + 本户），不另立档位判断"
    );
    // ①②两句在 🟢 `D1024`（`ic_argpass`）与本户（`ic_return`）各一份抄本 ⇒ 实数 2；
    // ③句是 `ic_return` 专有 ⇒ 1。两户不同 errtype，不并成一枚。
    for (s, want) in [
        ("makes integer from pointer without a cast", 2),
        ("makes pointer from integer without a cast", 2),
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
