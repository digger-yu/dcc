#[test]
fn d1003_void_value_sentences_land_where_gcc_puts_them() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "V1",
            "int f(void){ return (void)0; }",
            &[('E', 1u32, 21u32, "void value not ignored as it ought to be")],
        ),
        (
            "V2",
            "int f(void){ void g(void); return g(); }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "V4",
            "int f(void){ return ({ (void)0; }); }",
            &[('E', 1u32, 24u32, "void value not ignored as it ought to be")],
        ),
        (
            "V5",
            "void f(void){ int x = (void)0; }",
            &[('E', 1u32, 23u32, "void value not ignored as it ought to be")],
        ),
        (
            "V6",
            "void g(void); void f(void){ int x = g(); }",
            &[('E', 1u32, 37u32, "void value not ignored as it ought to be")],
        ),
        (
            "V7",
            "int x; void g(void); void f(void){ x = g(); }",
            &[('E', 1u32, 38u32, "invalid use of void expression")],
        ),
        (
            "V10",
            "void g(void); int f(void){ return g() + 1; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "V12",
            "void g(void); int f(void){ return *g(); }",
            &[('E', 1u32, 36u32, "void value not ignored as it ought to be")],
        ),
        (
            "V14",
            "void g(void); int f(void){ if (g()) return 1; return 0; }",
            &[('E', 1u32, 32u32, "void value not ignored as it ought to be")],
        ),
        (
            "V15",
            "void g(void); int f(void){ return !g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "V16",
            "int f(void){ void g(void); return (void) g(); }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W1",
            "void g(void); int f(void){ return 1 + g(); }",
            &[('E', 1u32, 39u32, "void value not ignored as it ought to be")],
        ),
        (
            "W2",
            "void g(void); long f(void){ return g() << 2; }",
            &[('E', 1u32, 36u32, "void value not ignored as it ought to be")],
        ),
        (
            "W3",
            "void g(void); int f(void){ return g() == 1; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W4",
            "void g(void); int f(void){ return g() && 1; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W5",
            "void g(void); int f(void){ return 0 && g(); }",
            &[('E', 1u32, 40u32, "void value not ignored as it ought to be")],
        ),
        (
            "W6",
            "void g(void); int f(void){ return g() || 1; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W7",
            "void g(void); int f(void){ return g() ? 1 : 2; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W9",
            "void g(void); int f(void){ return -g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "W11",
            "void g(void); int h(int); int f(void){ return h(g()); }",
            &[('E', 1u32, 49u32, "invalid use of void expression")],
        ),
        (
            "W12",
            "void g(void); int f(void){ return (int) g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "W13",
            "void g(void); int x; void f(void){ x += g(); }",
            &[('E', 1u32, 38u32, "invalid use of void expression")],
        ),
        (
            "W14",
            "void g(void); int f(void){ return g() & 1; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W20",
            "void g(void); int f(void){ while (g()) return 1; return 0; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "W21",
            "void g(void); int f(void){ do return 1; while (g()); return 0; }",
            &[('E', 1u32, 48u32, "void value not ignored as it ought to be")],
        ),
        (
            "W22",
            "void g(void); int f(void){ for (;g();) return 1; return 0; }",
            &[('E', 1u32, 34u32, "void value not ignored as it ought to be")],
        ),
        (
            "W30",
            "void g(void); int f(void){ int x = g(); return x; }",
            &[('E', 1u32, 36u32, "void value not ignored as it ought to be")],
        ),
        (
            "W31",
            "void g(void); int x = g();",
            &[('E', 1u32, 23u32, "void value not ignored as it ought to be")],
        ),
        (
            "W32",
            "void g(void); int a[2] = { g(), 1 };",
            &[('E', 1u32, 28u32, "void value not ignored as it ought to be")],
        ),
        (
            "W33",
            "void g(void); struct S { int m; } s = { .m = g() };",
            &[('E', 1u32, 46u32, "void value not ignored as it ought to be")],
        ),
        (
            "W40",
            "void g(void); int x; void f(void){ x = (void) 0; }",
            &[('E', 1u32, 38u32, "invalid use of void expression")],
        ),
        (
            "W41",
            "void g(void); int *p; void f(void){ p = g(); }",
            &[('E', 1u32, 39u32, "invalid use of void expression")],
        ),
        (
            "W42",
            "void g(void); int x; void f(void){ x = !g(); }",
            &[('E', 1u32, 40u32, "invalid use of void expression")],
        ),
        (
            "W50",
            "void g(void); int f(void){ if (!g()) return 1; return 0; }",
            &[('E', 1u32, 32u32, "invalid use of void expression")],
        ),
        (
            "W51",
            "void g(void); char *s; int f(void){ return (int) (void) s; }",
            &[('E', 1u32, 44u32, "invalid use of void expression")],
        ),
        (
            "W80",
            "void g(void); int f(void){ return ~g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "W81",
            "void g(void); int f(void){ return +g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "W82",
            "void g(void); int f(void){ return *g(); }",
            &[('E', 1u32, 36u32, "void value not ignored as it ought to be")],
        ),
        (
            "W84",
            "void g(void); int *p = g();",
            &[('E', 1u32, 24u32, "void value not ignored as it ought to be")],
        ),
        (
            "W85",
            "void g(void); int x, y; void f(void){ y = x = g(); }",
            &[('E', 1u32, 45u32, "invalid use of void expression")],
        ),
        (
            "W86",
            "void g(void); int h(int, int); int f(void){ return h(1, g()); }",
            &[('E', 1u32, 57u32, "invalid use of void expression")],
        ),
        (
            "W88",
            "void g(void); int f(void){ return 1 + (void) 0; }",
            &[('E', 1u32, 39u32, "void value not ignored as it ought to be")],
        ),
        (
            "W89",
            "void g(void); int f(void){ if ((void) 0) return 1; return 0; }",
            &[('E', 1u32, 32u32, "void value not ignored as it ought to be")],
        ),
        (
            "W93",
            "void g(void); int f(void){ return (g(), g()); }",
            &[('E', 1u32, 39u32, "void value not ignored as it ought to be")],
        ),
        (
            "W94",
            "void g(void); int f(void){ return --g(); }",
            &[('E', 1u32, 35u32, "invalid use of void expression")],
        ),
        (
            "W96",
            "void g(void); int f(void){ return 1 ? g() : 2; }",
            &[('E', 1u32, 43u32, "void value not ignored as it ought to be")],
        ),
        (
            "W97",
            "void g(void); int f(void){ return 0 ? 1 : g(); }",
            &[('E', 1u32, 41u32, "void value not ignored as it ought to be")],
        ),
        (
            "W98",
            "void g(void); int x; void f(void){ x = g()++; }",
            &[('E', 1u32, 43u32, "invalid use of void expression")],
        ),
        (
            "W99",
            "void g(void); int f(void){ int x = (int) g(); return x; }",
            &[('E', 1u32, 36u32, "invalid use of void expression")],
        ),
        (
            "W100",
            "void g(void); int x; void f(void){ x = (void) 0 + 1; }",
            &[('E', 1u32, 40u32, "void value not ignored as it ought to be")],
        ),
        (
            "W102",
            "void g(void); int f(void){ return (int[2]){g(), 1}[0]; }",
            &[('E', 1u32, 44u32, "void value not ignored as it ought to be")],
        ),
        (
            "W103",
            "void g(void); int f(void){ return ({ g(); }); }",
            &[('E', 1u32, 38u32, "void value not ignored as it ought to be")],
        ),
        (
            "W104",
            "void g(void); int h(int); int f(void){ return h((void) 0); }",
            &[('E', 1u32, 49u32, "invalid use of void expression")],
        ),
        (
            "W105",
            "void g(void); int k; int f(void){ return k ? g() : 2; }",
            &[('E', 1u32, 50u32, "void value not ignored as it ought to be")],
        ),
        (
            "W107",
            "void g(void); int k; int a[2]; int f(void){ return k ? a[0] : g(); }",
            &[('E', 1u32, 61u32, "void value not ignored as it ought to be")],
        ),
    ];
    assert_eq!(cases.len(), 55, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1003 句子族/落点/句数与宿主不齐: {tag}");
    }
}

#[test]
fn d1003_void_value_anchors_never_ask() {
    let cases: &[&str] = &[
        "void f(void){ return (void)1; }",
        "void g(void); void f(void){ return g(); }",
        "void g(void); int f(void){ return (g(), 1); }",
        "void g(void); int f(void){ return sizeof(g()); }",
        "void g(void); void f(void){ g(); }",
        "void g(void); int f(void){ return (g(), g(), 1); }",
        "void g(void); int f(void){ return sizeof (g()); }",
        "void f(void){ return (void) 1; }",
        "void g(void); void f(void){ return g(); }",
        "void g(void); void f(void){ (void) g(); }",
        "void g(void); int f(void){ return ({ (void) 0; 1; }); }",
        "void g(void); void f(void){ 1 ? g() : 2; }",
        "void g(void); int k; void f(void){ k ? g() : 2; }",
    ];
    assert_eq!(cases.len(), 13, "反面锚枚数与尺不符");
    for s in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        assert!(got.is_empty(), "D1003 把合法形问出来了: {{s}} ⇒ {got:?}");
    }
}

#[test]
fn d1003_one_seat_two_sentences_and_their_readers() {
    let raw = crate::parser::PARSER_SOURCE;
    let code_only: String = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1003_void_val(e: &Expr) -> Option<Span> {", 1usize), // 判据座只一份
        ("self.diags.push(Diagnostic::err(\"E1198\"", 1usize),     // 发射座只一份
        ("\"E1198\"", 1usize),                                     // 一枚码一处分配
        ("fn d1003_emit(&mut self, msg: &str, at: Span) {", 1usize), // 发射座签名
        ("fn d1003_ask_ignored(&mut self, e: &Expr) {", 1usize),   // ①族抄本一枚
        ("fn d1003_ask_use(&mut self, e: &Expr, at: Span) {", 1usize), // ②族抄本一枚
        ("fn d1003_ask_arg(&mut self, e: &Expr) {", 1usize),       // ②族实参那一臂
        ("fn d1003_ask_return(&mut self, val: &Option<Expr>) {", 1usize), // return 那一臂
        ("fn d1003_check_decl(&mut self, d: &mut Decl) {", 1usize), // 初值唯一声明位读者
        ("fn d1003_mute(e: &mut Expr) {", 1usize),                 // 让位座一枚
        ("fn d1003_void_is_borrowed(e: &Expr) -> bool {", 1usize), // 不作答那一格一枚
        ("Expr::AsmExpr { data, .. } => !data.outputs.is_empty(),", 1usize), // asm 带输出 ⇒ 值另有类型那一格一枚
        ("fn d1003_respan(e: &mut Expr, sp: Span) {", 1usize), // 节点位交出去那一格一枚
        ("self.d1003_emit(\"void value not ignored as it ought to be\"", 1usize), // ①句抄本只一枚（一句一抄本）
        ("self.d1003_emit(\"invalid use of void expression\"", 1usize), // ②句抄本只一处（实参那一臂经 ask_arg）
        ("self.d1003_ask_return(&val);", 1usize),                       // return 读者
        ("self.d1003_ask_ignored(&cond);", 4usize), // 条件臂读者（if/while/do/三元条件）
        ("self.d1003_ask_use(&r, assign_sp.clone());", 1usize), // 赋值右端读者
        ("self.d1003_ask_use(&r, compound_sp.clone());", 1usize), // 复合赋值右端读者
        ("self.d1003_ask_ignored(&e);", 1usize),    // 间接读者
        ("self.d1003_ask_use(&e, sp.clone());", 7usize), // 一元/cast 读者
        ("self.d1003_ask_use(&e, op_sp.clone());", 2usize), // 前后缀读者
        ("self.d1003_ask_ignored(&lhs);", 1usize),  // 二元左操作数读者
        ("self.d1003_ask_arg(", 1usize),            // 实参读者
        ("self.d1003_check_decl(item);", 1usize),   // 声明位读者
    ];
    for (seat, want) in pins.iter() {
        let got = count_source_tokens(&code_only, seat);
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

#[test]
fn d1003_void_value_residuals_are_pinned() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "W115",
            "int f(void *vp, int i){ return vp[i]; }",
            &[
                ('W', 1u32, 34u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 32u32, "void value not ignored as it ought to be"),
            ],
        ),
        (
            "W116",
            "int f(void *vp){ return *vp; }",
            &[
                ('W', 1u32, 25u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 25u32, "void value not ignored as it ought to be"),
            ],
        ),
        (
            "W117",
            "void vp_init(void *vp, int i){ int x = vp[i]; (void)x; }",
            &[
                ('W', 1u32, 42u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 40u32, "void value not ignored as it ought to be"),
            ],
        ),
        (
            "W118",
            "int f(void *vp, int i){ return vp[i] + 1; }",
            &[
                ('W', 1u32, 34u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 32u32, "void value not ignored as it ought to be"),
            ],
        ),
        (
            "W119",
            "int f(void *vp){ return !*vp; }",
            &[
                ('W', 1u32, 26u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 25u32, "invalid use of void expression"),
            ],
        ),
    ];
    assert_eq!(cases.len(), 5, "残面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1003 残面读数平移: {tag}");
    }
}

#[test]
fn d1006_old_style_table_after_prototype_is_rejected() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "X1",
            "int f(int x) int x; { return 1; }",
            &[(
                'E',
                1u32,
                5u32,
                "old-style parameter declarations in prototyped function definition",
            )],
        ),
        (
            "X4",
            "int f(int x) int x; { return x; }",
            &[(
                'E',
                1u32,
                5u32,
                "old-style parameter declarations in prototyped function definition",
            )],
        ),
    ];
    assert_eq!(cases.len(), 2, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true)
            .into_iter()
            .filter(|d| d.0 != 'N')
            .collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1006 句子/落点与宿主不齐: {tag}");
    }
}

#[test]
fn d1006_pure_knr_lists_are_never_rejected() {
    let cases: &[&str] = &[
        "int (*f(int x, int y))(int, int) { return 0; }",
        "int f(int x, ...) { return x; }",
    ];
    assert_eq!(cases.len(), 2, "反面锚枚数与尺不符");
    for s in cases {
        let bad = "old-style parameter decl";
        assert!(
            !d869_read_opts(s, true).iter().any(|d| d.3.contains(bad)),
            "D1006 把合法的纯 K&R 定义硬拒了: {s}"
        );
    }
}

#[test]
fn d1006_one_seat_one_reader_and_one_code() {
    let raw = crate::parser::PARSER_SOURCE;
    let body = raw.split("#[cfg(test)]").next().unwrap();
    let code_only: String = body
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with("//") && !t.starts_with("///")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1006_emit(&mut self, at: &Span) {", 1usize), // 发射座只一份
        ("\"E1199\"", 1usize),                             // 一枚码一处分配
        ("Self::d1006_mixed_list(&params, true)", 1usize), // 读者位（K&R 入口那一臂）
        ("fn d1006_mixed_list(params: &[Param], kr_type_list: bool) -> bool {", 1usize), // 判据座只一份
        ("Self::d1006_mixed_list(&params, true)", 1usize), // 读者①：K&R 入口那一臂
        ("Self::d1006_mixed_list(params, kr_type_list)", 1usize), // 读者②：🟢 `D844` 的 C23 那句让位
    ];
    for (seat, want) in pins.iter() {
        let got = code_only.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

#[test]
fn d1020_function_returning_function_is_rejected_by_name() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "R3",
            "int f(void) (void);",
            &[('E', 1u32, 5u32, "‘f’ declared as function returning a function")],
        ),
        (
            "R4",
            "int g(void) (int);",
            &[('E', 1u32, 5u32, "‘g’ declared as function returning a function")],
        ),
        (
            "R5",
            "typedef int F(void);  F h(void);",
            &[('E', 1u32, 25u32, "‘h’ declared as function returning a function")],
        ),
        (
            "R6",
            "int h(void)(int);",
            &[('E', 1u32, 5u32, "‘h’ declared as function returning a function")],
        ),
    ];
    assert_eq!(cases.len(), 4, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1020 句子/落点与宿主不齐: {tag}");
    }
}

#[test]
fn d1020_valid_function_types_are_never_asked() {
    let cases: &[&str] = &[
        "int (*bad(void))(int) { return 0; }",
        "int f(void){ return 0; }",
        "int (*fp)(void);",
        "typedef int FT(int);  FT *fp2;",
    ];
    assert_eq!(cases.len(), 4, "反面锚枚数与尺不符");
    for s in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        assert!(got.is_empty(), "D1020 把合法形问出来了: {s} ⇒ {got:?}");
    }
}

#[test]
fn d1020_residual_cascade_readings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[(
        "R2",
        "int (*(g(void))(int)){ return 0; }",
        &[('E', 1u32, 8u32, "‘g’ declared as function returning a function")],
    )];
    assert_eq!(cases.len(), 1, "残面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1020 残面读数平移: {tag}");
    }
}

#[test]
fn d1020_one_seat_one_copy_and_three_readers() {
    let raw = crate::parser::PARSER_SOURCE;
    let code_only: String = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1020_return_is_function(&self, ty: &Type) -> bool {", 1usize), // 判据座只一份
        ("\"E1200\"", 1usize),                                               // 一枚码一处分配
        ("fn d1020_emit(&mut self, name: &str, at: Span) {", 1usize),        // 抄本一枚
        ("fn d1020_eat_paren_group(&mut self) {", 1usize),                   // 恢复那一格一枚
        ("fn d1020_check_decl(&mut self, d: &Decl) {", 1usize),              // 声明位读者一枚
        ("\"‘{}’ declared as function returning a function\"", 1usize),      // 一句一抄本
        ("self.d1020_check_decl(item);", 1usize),                            // 读者现读
        ("self.d1020_emit(&name_for_decl.name, name_for_decl.span.clone());", 1usize), // 读者现读
        ("self.d1020_emit(&name.name, name.span.clone());", 1usize),         // 读者现读
    ];
    for (seat, want) in pins.iter() {
        let got = code_only.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

#[test]
fn d1011_switch_quantity_lands_on_the_operand_where_gcc_puts_it() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "S1",
            "int f(void){ switch (1.5) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 22u32, "switch quantity not an integer")],
        ),
        (
            "S10",
            "int f(void){ void *p; switch (p) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 31u32, "switch quantity not an integer")],
        ),
        (
            "S14",
            "void g(void); int f(void){ switch (g()) {} return 0; }",
            &[('E', 1u32, 36u32, "switch quantity not an integer")],
        ),
        (
            "S17",
            "int f(void){ double d; switch (d) {} return 0; }",
            &[('E', 1u32, 32u32, "switch quantity not an integer")],
        ),
        (
            "S2",
            "int f(void){ switch (\"abc\") { case 1: return 1; } return 0; }",
            &[('E', 1u32, 22u32, "switch quantity not an integer")],
        ),
        (
            "S24",
            "int f(void){ switch (1.5L) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 22u32, "switch quantity not an integer")],
        ),
        (
            "S26",
            "int (*fp)(void); int f(void){ switch (fp) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 39u32, "switch quantity not an integer")],
        ),
        (
            "S28",
            "int f(void){ int i; switch (&i) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 29u32, "switch quantity not an integer")],
        ),
        (
            "S6",
            "int f(void){ struct S{int a;} s; switch (s) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 42u32, "switch quantity not an integer")],
        ),
        (
            "S7",
            "int f(void){ switch (1.5f) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 22u32, "switch quantity not an integer")],
        ),
        (
            "S9",
            "int f(void){ int a[2]; switch (a) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 32u32, "switch quantity not an integer")],
        ),
        (
            "W23",
            "void g(void); int f(void){ switch (g()) { case 1: return 1; } return 0; }",
            &[('E', 1u32, 36u32, "switch quantity not an integer")],
        ),
    ];
    assert_eq!(cases.len(), 12, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1011 句子/落点与宿主不齐: {tag}");
    }
}

#[test]
fn d1011_valid_switch_quantities_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("S11", "int f(void){ switch (1L) { case 1: return 1; } return 0; }"),
        ("S12", "int f(void){ switch (1u) { case 1: return 1; } return 0; }"),
        ("S13", "int f(void){ long long x; switch (x) { case 1: return 1; } return 0; }"),
        ("S15", "int f(void){ _Bool b; switch (b) { case 1: return 1; } return 0; }"),
        ("S16", "int f(void){ switch (0) { case 0: return 1; } return 0; }"),
        ("S18", "int f(void){ struct T{int a;} t; switch (t.a) { case 1: return 1; } return 0; }"),
        ("S19", "int f(void){ int i; switch (i+1) { case 1: return 1; } return 0; }"),
        ("S20", "int f(void){ short s; switch (s) { case 1: return 1; } return 0; }"),
        ("S21", "int f(void){ enum E { A } e; switch (e) { case 1: return 1; } return 0; }"),
        ("S22", "int f(void){ enum E : unsigned char { A } e; switch (e) { case 1: return 1; } return 0; }"),
        ("S23", "typedef enum EP { B } EP; int f(void){ EP p; switch (p) { case 1: return 1; } return 0; }"),
        ("S3", "int f(void){ char c; switch (c) { case 1: return 1; } return 0; }"),
        ("S4", "int f(void){ int i; switch (i) { case 1: return 1; } return 0; }"),
        ("S5", "int f(void){ enum E { A }; switch (A) { case 1: return 1; } return 0; }"),
        ("S8", "typedef int T; int f(void){ T v; switch (v) { case 1: return 1; } return 0; }"),
    ];
    assert_eq!(cases.len(), 15, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        assert!(d1003_read(s).is_empty(), "D1011 合法的量被问出句子: {tag}");
    }
}

#[test]
fn d1011_residual_readings_from_other_houses_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        ("S25", "void g(void); int f(void){ void v = g(); switch (v) {} return 0; }", &[('E', 1u32, 33u32, "variable or field ‘v’ declared void"), ('E', 1u32, 50u32, "‘v’ undeclared (first use in this function)")], "🟢 `D1003` 的初值那一格（本站报完 `void` 初值把声明整个丢了 ⇒ 第二句是自己的、`switch` 那一问轮不到）"),
        // 改钉留痕（🔴 `D1022` 收口这一轮，机读 `.work_tmp/st_d1022/nb_d1011w_*.jsonl` × 四档）：
        // `?:` 的类型折对了之后，本户那一问在 `S27` 上**合法地响了** —— 句子与宿主一字不差、同 `rc=1`
        // 不落产物，只差落点（宿主 1:29 = 那枚量的**起点**，本站 1:40 = `switch` 括弧的收尾）⇒ 落点
        // 归新立的 ⚪ `D1027`（`Expr::Cond` 节点自己的 span），本行按现读钉死。
        ("S27", "int f(void){ int i; switch (i ? 1 : 2.5) { case 1: return 1; } return 0; }",
         &[('E', 1u32, 40u32, "switch quantity not an integer")],
         "🟢 `D1022` 收下类型那一半；落点差的那一格是新立的 ⚪ `D1027`"),
    ];
    assert_eq!(cases.len(), 2, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> =
            d1003_read(s).into_iter().filter(|d| d.0 != 'N').collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1011 残面现读动了（户主 {owner}）: {tag}");
        assert!(
            got.iter()
                .filter(|x| x.3.contains("switch quantity not an integer"))
                .all(|x| x.3 == "switch quantity not an integer"),
            "D1011 在残面形上自创了句子（户主 {owner}）: {tag}"
        );
    }
}

#[test]
fn d1011_one_seat_one_copy_and_one_reader() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1011_switch_quantity_is_integer(&self, ty: &Type) -> bool {", 1usize), // 判据座一枚
        ("fn d1011_emit(&mut self, at: Span) {", 1usize),                            // 抄本一枚
        ("self.d1011_emit(at);", 1usize),                                            // 读者一处现读
        ("t.is_int(),", 1usize), // 整数名册只由判据座引用一次（复用 `Type::is_int()`）
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
    assert_eq!(
        prod.matches("\"switch quantity not an integer\"").count(),
        1,
        "一句一抄本 ⇒ 文字只许一枚"
    );
}

#[test]
fn d1012_arity_mismatch_lands_where_gcc_puts_it() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "P1",
            "void h(void); void f(void){ h(1); }",
            &[
                ('E', 1u32, 29u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P2",
            "void h(int); void f(void){ h(1, 2); }",
            &[
                ('E', 1u32, 28u32, "too many arguments to function ‘h’; expected 1, have 2"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P3",
            "void h(int, int); void f(void){ h(1); }",
            &[
                ('E', 1u32, 33u32, "too few arguments to function ‘h’; expected 2, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P4",
            "void h(int, int); void f(void){ h(1, 2, 3); }",
            &[
                ('E', 1u32, 33u32, "too many arguments to function ‘h’; expected 2, have 3"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P6",
            "typedef void FT(void); FT h; void f(void){ h(1); }",
            &[
                ('E', 1u32, 44u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 27u32, "declared here"),
            ],
        ),
        (
            "P7",
            "void (*hp)(void); void f(void){ hp(1); }",
            &[('E', 1u32, 33u32, "too many arguments to function ‘hp’; expected 0, have 1")],
        ),
        (
            "P10",
            "void h(int i); void f(void){ h(); }",
            &[
                ('E', 1u32, 30u32, "too few arguments to function ‘h’; expected 1, have 0"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P13",
            "int h(void); int i; void f(void){ i = h(1); }",
            &[
                ('E', 1u32, 39u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 5u32, "declared here"),
            ],
        ),
        (
            "P14",
            "void h(int, int); void f(void){ h(1, 2); h(1); }",
            &[
                ('E', 1u32, 42u32, "too few arguments to function ‘h’; expected 2, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P15",
            "int h(int, ...); void f(void){ h(); }",
            &[
                (
                    'E',
                    1u32,
                    32u32,
                    "too few arguments to function ‘h’; expected at least 1, have 0",
                ),
                ('N', 1u32, 5u32, "declared here"),
            ],
        ),
        (
            "P17",
            "void (*fp)(void); void f(void){ (*fp)(1); }",
            &[('E', 1u32, 34u32, "too many arguments to function ‘fp’; expected 0, have 1")],
        ),
        (
            "P18",
            "void h(void); void f(void){ (h)(1); }",
            &[
                ('E', 1u32, 29u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "P22",
            "void g(void); int f(void){ void g(void); g(1); return 0; }",
            &[
                ('E', 1u32, 42u32, "too many arguments to function ‘g’; expected 0, have 1"),
                ('N', 1u32, 33u32, "declared here"),
            ],
        ),
        (
            "P24",
            "void h(int); void f(void){ h(1, 2, 3); }",
            &[
                ('E', 1u32, 28u32, "too many arguments to function ‘h’; expected 1, have 3"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        (
            "W62",
            "void g(void); void h(void); void f(void){ h(g()); }",
            &[
                ('E', 1u32, 43u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 20u32, "declared here"),
            ],
        ),
    ];
    assert_eq!(cases.len(), 15, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        for c23 in [true, false] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1012 句子/落点/伴句与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1012_argument_counts_gcc_accepts_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("P8", "int h(int, ...); void f(void){ h(1); }"),
        ("P9", "int h(int, ...); void f(void){ h(1, 2.5, \"x\"); }"),
        ("P20", "void h(void); void f(void){ h(); }"),
        ("P23", "void h(); void f(void){ h(); }"),
    ];
    assert_eq!(cases.len(), 4, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1012 合法的枚数被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1012_empty_paren_prototype_line_follows_the_tier() {
    let cases: &[(&str, &str, bool, &[(char, u32, u32, &str)])] = &[
        (
            "P5",
            "void h(); void f(void){ h(1, 2); }",
            true,
            &[
                ('E', 1u32, 25u32, "too many arguments to function ‘h’; expected 0, have 2"),
                ('N', 1u32, 6u32, "declared here"),
            ],
        ),
        ("P5", "void h(); void f(void){ h(1, 2); }", false, &[]),
        (
            "P19",
            "void h(); void h(int); void f(void){ h(1, 2); }",
            true,
            &[
                ('E', 1u32, 16u32, "conflicting types for ‘h’; have ‘void(int)’"),
                ('N', 1u32, 6u32, "previous declaration of ‘h’ with type ‘void(void)’"),
                ('E', 1u32, 38u32, "too many arguments to function ‘h’; expected 1, have 2"),
                ('N', 1u32, 16u32, "declared here"),
            ],
        ),
        (
            "P19",
            "void h(); void h(int); void f(void){ h(1, 2); }",
            false,
            &[
                ('E', 1u32, 38u32, "too many arguments to function ‘h’; expected 1, have 2"),
                ('N', 1u32, 16u32, "declared here"),
            ],
        ),
        (
            "P21",
            "typedef void FT(); FT h; void f(void){ h(1); }",
            true,
            &[
                ('E', 1u32, 40u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 23u32, "declared here"),
            ],
        ),
        ("P21", "typedef void FT(); FT h; void f(void){ h(1); }", false, &[]),
    ];
    assert_eq!(cases.len(), 6, "档位枚数与尺不符");
    for (tag, s, c23, want) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, *c23).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1012 档位线读数动了（c23={c23}）: {tag}");
    }
}

#[test]
fn d1012_residual_readings_from_other_houses_are_pinned_as_measured() {
    let cases: &[(&str, &str, bool, &[(char, u32, u32, &str)], &str)] = &[
        (
            "P11",
            "struct S{int a;} s; void h(int); void f(void){ h(s); }",
            true,
            &[
                ('E', 1u32, 50u32, "incompatible type for argument 1 of ‘h’"),
                ('N', 1u32, 28u32, "expected ‘int’ but argument is of type ‘struct S’"),
            ],
            "🔴 `D1024`（已收：实参类型那一问）",
        ),
        (
            "P11",
            "struct S{int a;} s; void h(int); void f(void){ h(s); }",
            false,
            &[
                ('E', 1u32, 50u32, "incompatible type for argument 1 of ‘h’"),
                ('N', 1u32, 28u32, "expected ‘int’ but argument is of type ‘struct S’"),
            ],
            "🔴 `D1024`（已收：实参类型那一问）",
        ),
        (
            "P12",
            "void f(void){ printf(1); }",
            true,
            &[(
                'E',
                1u32,
                15u32,
                "implicit declaration of function ‘printf’ [-Wimplicit-function-declaration]",
            )],
            "新立 ⚪ `D1025`（隐式声明的伴句 + 内建那一枚 warning）",
        ),
        (
            "P12",
            "void f(void){ printf(1); }",
            false,
            &[(
                'E',
                1u32,
                15u32,
                "implicit declaration of function ‘printf’ [-Wimplicit-function-declaration]",
            )],
            "新立 ⚪ `D1025`（隐式声明的伴句 + 内建那一枚 warning）",
        ),
        (
            "P25",
            "void h(void); void f(void){ h(1)(2); }",
            true,
            &[
                ('E', 1u32, 29u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
            "新立 ⚪ `D1026`（«called object is not a function or function pointer» 的后续）",
        ),
        (
            "P25",
            "void h(void); void f(void){ h(1)(2); }",
            false,
            &[
                ('E', 1u32, 29u32, "too many arguments to function ‘h’; expected 0, have 1"),
                ('N', 1u32, 6u32, "declared here"),
            ],
            "新立 ⚪ `D1026`（«called object is not a function or function pointer» 的后续）",
        ),
    ];
    assert_eq!(cases.len(), 6, "残面枚数与尺不符");
    for (tag, s, c23, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, *c23).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1012 残面现读动了（户主 {owner}）: {tag}");
    }
}

#[test]
fn d1012_one_account_three_writers_one_reader_and_a_shared_note_copy() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("d1012_decls: HashMap<String, (Span, u8, bool)>,", 1usize),
        ("d1012_decls: HashMap::new(),", 1usize),
        ("fn d1012_note_proto_site(", 1usize),
        ("self.d1012_note_proto_site(", 2usize),
        ("self.d1012_decls", 4usize),
        (".insert(name.to_string(), (sp.clone(), proto, variadic));", 1usize),
        ("self.d1012_decls.get(&name)", 2usize),
        ("fn d1012_proto_of(ty: &Type) -> Type {", 1usize),
        ("fn d1012_callee_name(e: &Expr) -> Option<String> {", 1usize),
        ("fn d1012_arity_clash(", 1usize),
        ("fn d1012_ask_arity(", 1usize),
        ("fn dcc_note_declared_here(&mut self, at: Span) {", 1usize),
        ("\"E1202\"", 1usize),
        ("\"declared here\"", 1usize),
        ("\"N0003\"", 1usize),
        ("too many arguments to function", 1usize),
        ("self.d1012_ask_arity(&callee_expr, args.len(), &sp);", 1usize),
        ("proto == 2 || (proto == 1 && !self.opts.is_c23)", 1usize),
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
    assert_eq!(
        prod.matches("too few arguments to function").count(),
        2,
        "少/多两族各一枚抄本 ⇒ 措辞只在发射座里"
    );
}

#[test]
fn d1022_ternary_result_type_follows_the_usual_arithmetic_conversions() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        ("C5", "int v; unsigned long u; int f(void){ switch (v ? 1 : u) {} return 0; }", &[]),
        ("C6", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.5), double), \"C6\");", &[]),
        ("C7", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 2), float), \"C7\");", &[]),
        ("C8", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.0l), long double), \"C8\");", &[]),
        ("C9", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1u : -1l), long), \"C9\");", &[]),
        ("C13", "int v; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0 : z), double _Complex), \"C13\");", &[]),
        ("C14", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2), int), \"C14\");", &[]),
        ("C15", "int v; int f(void){ switch (v ? 1 : 2) {} return 0; }", &[]),
        ("C16", "int v; short s; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? s : 2), int), \"C16\");", &[]),
        ("C17", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2.0), double), \"C17\");", &[]),
        ("C18", "int v; int *p; void *q; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? p : q), void *), \"C18\");", &[]),
        ("C19", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.5), int), \"C19\");", &[('E', 1u32, 8u32, "static assertion failed: \"C19\"")]),
        ("C21", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 1.0i), double _Complex), \"C21\");", &[]),
        ("C22", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 1.0i), double _Complex), \"C22\");", &[]),
        ("C23", "int v; float x; _Static_assert(sizeof (v ? x : 1.0i) == 16, \"C23\");", &[]),
        ("C24", "int v; float x; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : z), double _Complex), \"C24\");", &[]),
        ("C25", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0i : 2.0), double _Complex), \"C25\");", &[]),
        ("C26", "int v; _Static_assert(sizeof (1.0i) == 16, \"C26\");", &[]),
        ("C27", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2), float), \"C27\");", &[]),
    ];
    assert_eq!(cases.len(), 19, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        for c23 in [true, false] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1022 类型折法与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1022_ternaries_gcc_accepts_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("C5", "int v; unsigned long u; int f(void){ switch (v ? 1 : u) {} return 0; }"),
        ("C6", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.5), double), \"C6\");"),
        ("C7", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 2), float), \"C7\");"),
        ("C8", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2.0l), long double), \"C8\");"),
        ("C9", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1u : -1l), long), \"C9\");"),
        ("C13", "int v; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0 : z), double _Complex), \"C13\");"),
        ("C14", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1 : 2), int), \"C14\");"),
        ("C15", "int v; int f(void){ switch (v ? 1 : 2) {} return 0; }"),
        ("C16", "int v; short s; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? s : 2), int), \"C16\");"),
        ("C17", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2.0), double), \"C17\");"),
        ("C18", "int v; int *p; void *q; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? p : q), void *), \"C18\");"),
        ("C21", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 1.0i), double _Complex), \"C21\");"),
        ("C22", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0f : 1.0i), double _Complex), \"C22\");"),
        ("C23", "int v; float x; _Static_assert(sizeof (v ? x : 1.0i) == 16, \"C23\");"),
        ("C24", "int v; float x; double _Complex z; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : z), double _Complex), \"C24\");"),
        ("C25", "int v; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? 1.0i : 2.0), double _Complex), \"C25\");"),
        ("C26", "int v; _Static_assert(sizeof (1.0i) == 16, \"C26\");"),
        ("C27", "int v; float x; _Static_assert(__builtin_types_compatible_p(__typeof__(v ? x : 2), float), \"C27\");"),
    ];
    assert_eq!(cases.len(), 18, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1022 合法的三元被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1022_residual_landings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        (
            "C1",
            "int v; int f(void){ switch (v ? 1 : 2.5) {} return 0; }",
            &[('E', 1u32, 40u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C2",
            "int v; int f(void){ switch (v ? 1 : 2.5f) {} return 0; }",
            &[('E', 1u32, 41u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C3",
            "int v; float x; int f(void){ switch (v ? 1 : x) {} return 0; }",
            &[('E', 1u32, 47u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C4",
            "int v; long double d; int f(void){ switch (v ? 1 : d) {} return 0; }",
            &[('E', 1u32, 53u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C11",
            "int v; char c; int f(void){ switch (v ? c : 2.5) {} return 0; }",
            &[('E', 1u32, 48u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C12",
            "int v; enum E { A } e; int f(void){ switch (v ? e : 2.5) {} return 0; }",
            &[('E', 1u32, 56u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
        (
            "C20",
            "int v; _Decimal64 d; int f(void){ switch (v ? 1 : d) {} return 0; }",
            &[('E', 1u32, 52u32, "switch quantity not an integer")],
            "⚪ `D1027`（三元节点的落点）",
        ),
    ];
    assert_eq!(cases.len(), 7, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1022 残面现读动了（户主 {owner}）: {tag}");
        assert_eq!(
            got.len(),
            exp.len(),
            "D1022 残面句数与宿主不同 ⇒ 类型那一问不许再退化（{owner}）: {tag}"
        );
    }
}

#[test]
fn d1022_one_small_seat_one_reader_and_no_new_code() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1022_complex_result(", 1usize),
        ("Self::d1022_complex_result(&then_ty, &else_ty)", 1usize),
        ("then_ty.common_real_type(&else_ty)", 1usize),
        ("Self::usual_arith_type(&then_ty, &else_ty)", 0usize),
        ("E1203", 0usize),
        ("E1204", 0usize),
    ];
    for (needle, want) in pins {
        assert_eq!(count_source_tokens(&prod, needle), *want, "座位枚数动了: {needle}");
    }
}

#[test]
fn d1024_argument_types_match_gcc_reading() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &[(char, u32, u32, &str)])] = &[
        ("A1", "struct S{int a;} s; void h(int); void f(void){ h(s); }", &[('E', 1u32, 50u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 28u32, "expected ‘int’ but argument is of type ‘struct S’")], &[('E', 1u32, 50u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 28u32, "expected ‘int’ but argument is of type ‘struct S’")]),
        ("A2", "struct S{int a;} s; void h(struct S); void f(void){ h(1); }", &[('E', 1u32, 55u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 28u32, "expected ‘struct S’ but argument is of type ‘int’")], &[('E', 1u32, 55u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 28u32, "expected ‘struct S’ but argument is of type ‘int’")]),
        ("A3", "void h(int); int g(double d){ h(d); return 0; }", &[], &[]),
        ("A4", "void h(double); int g(int i){ h(i); return 0; }", &[], &[]),
        ("A5", "void h(int); int g(int *p){ h(p); return 0; }", &[('E', 1u32, 31u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 31u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")], &[('E', 1u32, 31u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 31u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")]),
        ("A6", "void h(int *); int g(int i){ h(i); return 0; }", &[('E', 1u32, 32u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 32u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], &[('E', 1u32, 32u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 32u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")]),
        ("A7", "void h(int *); int g(char *q){ h(q); return 0; }", &[('E', 1u32, 34u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘char *’")], &[('E', 1u32, 34u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘char *’")]),
        ("A8", "void h(int *); int g(void *v){ h(v); return 0; }", &[], &[]),
        ("A9", "void h(void *); int i_; int g(void){ h(&i_); return 0; }", &[], &[]),
        ("A11", "void h(const int *); int g(int *p){ h(p); return 0; }", &[], &[]),
        ("A13", "void h(int *); int a[4]; int g(void){ h(a); return 0; }", &[], &[]),
        ("A14", "void h(int); int g(void){ h(\"x\"); return 0; }", &[('E', 1u32, 29u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 29u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("A15", "struct S{int a;} s; void h(); int g(void){ h(s); return 0; }", &[('E', 1u32, 44u32, "too many arguments to function ‘h’; expected 0, have 1"), ('N', 1u32, 26u32, "declared here")], &[]),
        ("A16", "void h(int, ...); int g(int i){ h(i, 1.5, \"x\"); return 0; }", &[], &[]),
        ("A17", "struct S{int a;} s; struct T{int a;} t; void h(struct S); int g(void){ h(t); return 0; }", &[('E', 1u32, 74u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 48u32, "expected ‘struct S’ but argument is of type ‘struct T’")], &[('E', 1u32, 74u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 48u32, "expected ‘struct S’ but argument is of type ‘struct T’")]),
        ("A18", "union U{int a;} u; void h(int); int g(void){ h(u); return 0; }", &[('E', 1u32, 48u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 27u32, "expected ‘int’ but argument is of type ‘union U’")], &[('E', 1u32, 48u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 27u32, "expected ‘int’ but argument is of type ‘union U’")]),
        ("A19", "enum E{EA}; void h(int); int g(enum E e){ h(e); return 0; }", &[], &[]),
        ("A20", "enum E{EA}; void h(enum E); int g(int i){ h(i); return 0; }", &[], &[]),
        ("A21", "void h(double); int g(float x){ h(x); return 0; }", &[], &[]),
        ("A22", "void h(double); double _Complex z; int g(void){ h(z); return 0; }", &[], &[]),
        ("A23", "int g(int); char *q; int f(void){ return g(q); }", &[('E', 1u32, 44u32, "passing argument 1 of ‘g’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 7u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 44u32, "passing argument 1 of ‘g’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 7u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("A24", "void (*fp)(int); char *q; int f(void){ fp(q); return 0; }", &[('E', 1u32, 43u32, "passing argument 1 of ‘fp’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 43u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 43u32, "passing argument 1 of ‘fp’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 43u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("A25", "void h(char *); int a[4]; int g(void){ h(a); return 0; }", &[('E', 1u32, 42u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘char *’ but argument is of type ‘int *’")], &[('E', 1u32, 42u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘char *’ but argument is of type ‘int *’")]),
        ("A26", "void h(int, int); char *q; double d; int g(void){ h(q, d); return 0; }", &[('E', 1u32, 53u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 53u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("B1", "void h(char *); int i_; int g(void){ h(i_); return 0; }", &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘char *’ but argument is of type ‘int’")], &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘char *’ but argument is of type ‘int’")]),
        ("B2", "void h(long); int i_; int g(void){ h(&i_); return 0; }", &[('E', 1u32, 38u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘long int’ but argument is of type ‘int *’")], &[('E', 1u32, 38u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘long int’ but argument is of type ‘int *’")]),
        ("B4", "void h(const char *); char *c_; int g(void){ h(c_); return 0; }", &[], &[]),
        ("B7", "void h(int[3]); char *q; int g(void){ h(q); return 0; }", &[('E', 1u32, 41u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘char *’")], &[('E', 1u32, 41u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘char *’")]),
        ("B8", "void h(int); long double d; int g(void){ h(d); return 0; }", &[], &[]),
        ("B9", "void h(int); _Bool b; int g(void){ h(b); return 0; }", &[], &[]),
        ("B10", "void h(int *); _Bool b; int g(void){ h(b); return 0; }", &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘_Bool’")], &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘_Bool’")]),
        ("B11", "void h(int); enum E{EA} e; int g(void){ h(e); return 0; }", &[], &[]),
        ("B13", "void h(int, int); double d; char *q; int g(void){ h(d, q); return 0; }", &[('E', 1u32, 56u32, "passing argument 2 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 13u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 56u32, "passing argument 2 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 13u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("B14", "void h(int); void f(void); int g(void){ h(f); return 0; }", &[('E', 1u32, 43u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘void (*)(void)’")], &[('E', 1u32, 43u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘void (*)(void)’")]),
        ("B15", "void h(void(*)(int)); void k(int); int g(void){ h(&k); return 0; }", &[], &[]),
        ("B16", "void h(int); int g(int i){ h(({i;})); return 0; }", &[], &[]),
        ("B17", "struct S{int a;}; struct S s; void h(int); int g(void){ return h(s), 0; }", &[('E', 1u32, 66u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 38u32, "expected ‘int’ but argument is of type ‘struct S’")], &[('E', 1u32, 66u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 38u32, "expected ‘int’ but argument is of type ‘struct S’")]),
        ("B18", "void h(int); void g(void){ h((1, 2)); }", &[], &[]),
        ("C1", "void h(int); char *q; int g(void){ h(q, 1); return 0; }", &[('E', 1u32, 38u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’"), ('E', 1u32, 36u32, "too many arguments to function ‘h’; expected 1, have 2"), ('N', 1u32, 6u32, "declared here")], &[('E', 1u32, 38u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’"), ('E', 1u32, 36u32, "too many arguments to function ‘h’; expected 1, have 2"), ('N', 1u32, 6u32, "declared here")]),
        ("C2", "void h(int a){ } int g(char *q){ h(q); return 0; }", &[('E', 1u32, 36u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 12u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 36u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 12u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("C4", "struct S{int a;}; void h(int, ...); int g(struct S s){ h(1, s); return 0; }", &[], &[]),
        ("C6", "void (*fp)(int); char *q; int g(void){ (*fp)(q); return 0; }", &[('E', 1u32, 46u32, "passing argument 1 of ‘fp’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 46u32, "expected ‘int’ but argument is of type ‘char *’")], &[('E', 1u32, 46u32, "passing argument 1 of ‘fp’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 46u32, "expected ‘int’ but argument is of type ‘char *’")]),
        ("C9", "void h(const int *); int *p; int g(void){ h(p); return 0; }", &[], &[]),
        ("C10", "void h(volatile int *); int *p; int g(void){ h(p); return 0; }", &[], &[]),
        ("C11", "void h(int); float f; int g(void){ h(f); return 0; }", &[], &[]),
        ("C12", "void h(int *); float *pf; int g(void){ h(pf); return 0; }", &[('E', 1u32, 42u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘float *’")], &[('E', 1u32, 42u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘float *’")]),
        ("C13", "void h(void); struct S{int a;} s; int g(void){ h(s); return 0; }", &[('E', 1u32, 48u32, "too many arguments to function ‘h’; expected 0, have 1"), ('N', 1u32, 6u32, "declared here")], &[('E', 1u32, 48u32, "too many arguments to function ‘h’; expected 0, have 1"), ('N', 1u32, 6u32, "declared here")]),
        ("D1", "void g(void); int h(int); int f(void){ return h((void) 0); }", &[('E', 1u32, 49u32, "invalid use of void expression")], &[('E', 1u32, 49u32, "invalid use of void expression")]),
        ("D2", "void g(void); int h(int); int f(void){ return h(g()); }", &[('E', 1u32, 49u32, "invalid use of void expression")], &[('E', 1u32, 49u32, "invalid use of void expression")]),
        ("D3", "void g(void); int h(char *); int f(void){ return h(g()); }", &[('E', 1u32, 52u32, "invalid use of void expression")], &[('E', 1u32, 52u32, "invalid use of void expression")]),
        ("E1", "void h(int *); int g(void){ h(0); return 0; }", &[], &[]),
        ("E2", "void h(int *); int g(void){ h((void *) 0); return 0; }", &[], &[]),
        ("E3", "void h(int *); int g(void){ h((int) 0); return 0; }", &[], &[]),
        ("E4", "void h(int *); int i_; int g(void){ h(1); return 0; }", &[('E', 1u32, 39u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], &[('E', 1u32, 39u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")]),
        ("E5", "void h(int); int g(void){ h((int *) 0); return 0; }", &[('E', 1u32, 29u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 29u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")], &[('E', 1u32, 29u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 29u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")]),
        ("E6", "void h(int); int p_[2]; int g(void){ h(p_); return 0; }", &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 40u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")], &[('E', 1u32, 40u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 40u32, "possible fix: dereference with ‘*’"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘int *’")]),
        ("E7", "void h(int); int g(void){ h(0); return 0; }", &[], &[]),
        ("F1", "typedef union { void *ptr; int *iptr; } __attribute__((transparent_union)) any_ptr; int take(any_ptr p); int g(void *v){ return take(v); }", &[], &[]),
    ];
    assert_eq!(cases.len(), 58, "正面枚数与尺不符");
    for (tag, s, w23, w11) in cases {
        for (c23, want) in [(true, w23), (false, w11)] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1024 实参类型那一问与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1024_arguments_gcc_accepts_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("A3", "void h(int); int g(double d){ h(d); return 0; }"),
        ("A4", "void h(double); int g(int i){ h(i); return 0; }"),
        ("A8", "void h(int *); int g(void *v){ h(v); return 0; }"),
        ("A9", "void h(void *); int i_; int g(void){ h(&i_); return 0; }"),
        ("A11", "void h(const int *); int g(int *p){ h(p); return 0; }"),
        ("A13", "void h(int *); int a[4]; int g(void){ h(a); return 0; }"),
        ("A16", "void h(int, ...); int g(int i){ h(i, 1.5, \"x\"); return 0; }"),
        ("A19", "enum E{EA}; void h(int); int g(enum E e){ h(e); return 0; }"),
        ("A20", "enum E{EA}; void h(enum E); int g(int i){ h(i); return 0; }"),
        ("A21", "void h(double); int g(float x){ h(x); return 0; }"),
        ("A22", "void h(double); double _Complex z; int g(void){ h(z); return 0; }"),
        ("B4", "void h(const char *); char *c_; int g(void){ h(c_); return 0; }"),
        ("B8", "void h(int); long double d; int g(void){ h(d); return 0; }"),
        ("B9", "void h(int); _Bool b; int g(void){ h(b); return 0; }"),
        ("B11", "void h(int); enum E{EA} e; int g(void){ h(e); return 0; }"),
        ("B15", "void h(void(*)(int)); void k(int); int g(void){ h(&k); return 0; }"),
        ("B16", "void h(int); int g(int i){ h(({i;})); return 0; }"),
        ("B18", "void h(int); void g(void){ h((1, 2)); }"),
        ("C4", "struct S{int a;}; void h(int, ...); int g(struct S s){ h(1, s); return 0; }"),
        ("C9", "void h(const int *); int *p; int g(void){ h(p); return 0; }"),
        ("C10", "void h(volatile int *); int *p; int g(void){ h(p); return 0; }"),
        ("C11", "void h(int); float f; int g(void){ h(f); return 0; }"),
        ("E1", "void h(int *); int g(void){ h(0); return 0; }"),
        ("E2", "void h(int *); int g(void){ h((void *) 0); return 0; }"),
        ("E3", "void h(int *); int g(void){ h((int) 0); return 0; }"),
        ("E7", "void h(int); int g(void){ h(0); return 0; }"),
        ("F1", "typedef union { void *ptr; int *iptr; } __attribute__((transparent_union)) any_ptr; int take(any_ptr p); int g(void *v){ return take(v); }"),
        ("G1", "void h(_Bool); int g(int *p){ h(p); return 0; }"),
    ];
    assert_eq!(cases.len(), 28, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1024 合法的实参被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1024_residual_landings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        ("A10", "void h(int *); int g(const int *ci){ h(ci); return 0; }", &[], "⚪ `D989`（只差限定符那一族在实参位的句子）"),
        ("A12", "void h(void (*fp)(int)); void k(char); int g(void){ h(k); return 0; }", &[('E', 1u32, 55u32, "passing argument 1 of ‘h’ from incompatible pointer type [-Wincompatible-pointer-types]"), ('N', 1u32, 15u32, "expected ‘void (*)(int)’ but argument is of type ‘void (*)(char)’")], "⚪ `D1029`（实参是函数设计符时 «‘k’ declared here» 没交）"),
        ("B3", "void h(int *); int i_; int g(void){ h(i_ + 0); return 0; }", &[('E', 1u32, 45u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 45u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], "⚪ `D1028`（复合实参的落点：宿主要运算位）"),
        ("B5", "typedef int myint; struct S{int a;} s; void h(myint); int g(void){ h(s); return 0; }", &[('E', 1u32, 70u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 47u32, "expected ‘int’ but argument is of type ‘struct S’")], "⚪ `D1030`（typedef 的 ‘X’ {aka ‘Y’} 拼法）"),
        ("B6", "typedef struct T{int a;} T; T t; void h(int); int g(void){ h(t); return 0; }", &[('E', 1u32, 62u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 41u32, "expected ‘int’ but argument is of type ‘struct T’")], "⚪ `D1030`（typedef 名当实际类型时的拼法）"),
        ("B19", "void h(int *); int i_; int g(void){ h(&i_ == 0 ? 0 : i_); return 0; }", &[('E', 1u32, 56u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 56u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], "⚪ `D1028`（复合实参的落点：宿主要运算位）"),
        ("C3", "void h(); int g(struct S{int a;} s){ h(s); return 0; }", &[('E', 1u32, 38u32, "too many arguments to function ‘h’; expected 0, have 1"), ('N', 1u32, 6u32, "declared here")], "⚪ `D886`（`declared inside parameter list` 那一句）"),
        ("C5", "void h(int); char *q; int g(void){ h(q) ; return h(q), 0; }", &[('E', 1u32, 38u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’"), ('E', 1u32, 52u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")], "⚪ `D1031`（同一枚伴句在第二次调用被去重丢掉）"),
        ("C7", "void h(int); int g(void){ h(0 ? 1 : (char*)0); return 0; }", &[('E', 1u32, 37u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 8u32, "expected ‘int’ but argument is of type ‘char *’")], "⚪ `D1032`（三元里指针/整数不配那一句）"),
        ("C8", "typedef void FH(int); FH h; void k(char*q){ h(q); }", &[('E', 1u32, 47u32, "passing argument 1 of ‘h’ makes integer from pointer without a cast [-Wint-conversion]"), ('N', 1u32, 47u32, "expected ‘int’ but argument is of type ‘char *’")], "⚪ `D1030`（typedef 出来的函数类型：伴句该落 typedef 里的形参）"),
        ("E8", "void h(int *); int i_; int g(void){ h(i_+1); return 0; }", &[('E', 1u32, 43u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 43u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], "⚪ `D1033`（«possible fix» 的 ‛&’ 臂要 `lvalue_p`，本站只按整枚字面量划）"),
        ("E9", "void h(int *); int g(void){ h(1+1); return 0; }", &[('E', 1u32, 34u32, "passing argument 1 of ‘h’ makes pointer from integer without a cast [-Wint-conversion]"), ('N', 1u32, 34u32, "possible fix: take the address with ‘&’"), ('N', 1u32, 8u32, "expected ‘int *’ but argument is of type ‘int’")], "⚪ `D1033`（«possible fix» 的 ‛&’ 臂要 `lvalue_p`，本站只按整枚字面量划）"),
        ("F2", "typedef union { void *a; void *b; } uu; void h(uu); int g(void *v){ h(v); return 0; }", &[('E', 1u32, 71u32, "incompatible type for argument 1 of ‘h’"), ('N', 1u32, 48u32, "expected ‘union ’ but argument is of type ‘void *’")], "⚪ `D1030`（伴句的类型拼法该打 typedef 名 ‘uu’、本站打 ‘union ’）—— 原 🔴 `D1034` 的代理哨兵：属性真接到类型之后这一形回到「与宿主同句同位」，红线摘掉 ⇒ 按实数改钉"),
    ];
    assert_eq!(cases.len(), 13, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1024 残面现读动了（户主 {owner}）: {tag}");
    }
}

#[test]
fn d1024_seats_reader_and_codes() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1024_decay(", 1usize),
        ("fn d1024_is_arith(", 1usize),
        ("fn d1024_is_scalar(", 1usize),
        ("fn d1024_indirection_note(", 1usize),
        ("fn d1024_spell(", 1usize),
        ("fn d1024_ask_arg_types(", 1usize),
        ("self.d1024_ask_arg_types(&callee_expr, &args, &sp);", 1usize),
        ("self.d1024_params.insert(", 2usize),
        ("E1205", 1usize),
        ("W1002", 1usize),
        ("N0005", 1usize),
        ("N0006", 1usize),
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
}

#[test]
fn d1010_member_on_void_value_matches_gcc_reading() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "M1",
            "void g(void); struct S { int m; }; int f(void){ return g().m; }",
            &[('E', 1u32, 59u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M2",
            "void g(void); int f(void){ return g().m; }",
            &[('E', 1u32, 38u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M3",
            "void g(void); int f(void){ g().m = 1; return 0; }",
            &[('E', 1u32, 31u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M4",
            "void g(void); int f(void){ return g()->m; }",
            &[('E', 1u32, 35u32, "void value not ignored as it ought to be")],
        ),
        (
            "M5",
            "void g(void); int f(void){ (g().m, 1); return 0; }",
            &[('E', 1u32, 32u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M6",
            "void g(void); int f(void){ return (0 ? g() : g()).m; }",
            &[('E', 1u32, 50u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M9",
            "void *p; int f(void){ return p->m; }",
            &[
                ('W', 1u32, 31u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 31u32, "request for member ‘m’ in something not a structure or union"),
            ],
        ),
        (
            "M10",
            "void *p; int f(void){ return p.m; }",
            &[('E', 1u32, 31u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M11",
            "int i; int f(void){ return i.m; }",
            &[('E', 1u32, 29u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M12",
            "double d; int f(void){ return d->m; }",
            &[('E', 1u32, 32u32, "invalid type argument of ‘->’ (have ‘double’)")],
        ),
        (
            "M13",
            "int a[2]; int f(void){ return a.b; }",
            &[('E', 1u32, 32u32, "request for member ‘b’ in something not a structure or union")],
        ),
        (
            "M14",
            "int a[2]; int f(void){ return a->b; }",
            &[('E', 1u32, 32u32, "request for member ‘b’ in something not a structure or union")],
        ),
        (
            "M15",
            "int q(void); int f(void){ return q.a; }",
            &[('E', 1u32, 35u32, "request for member ‘a’ in something not a structure or union")],
        ),
        (
            "M16",
            "void g(void); int f(void){ return unknown().m; }",
            &[
                (
                    'E',
                    1u32,
                    35u32,
                    "implicit declaration of function ‘unknown’ [-Wimplicit-function-declaration]",
                ),
                ('E', 1u32, 44u32, "request for member ‘m’ in something not a structure or union"),
            ],
        ),
        (
            "M17",
            "int f(void){ return unknown()->m; }",
            &[
                (
                    'E',
                    1u32,
                    21u32,
                    "implicit declaration of function ‘unknown’ [-Wimplicit-function-declaration]",
                ),
                ('E', 1u32, 30u32, "invalid type argument of ‘->’ (have ‘int’)"),
            ],
        ),
        (
            "M20",
            "enum E { E0 } e; int f(void){ return e.m; }",
            &[('E', 1u32, 39u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M21",
            "_Bool b; int f(void){ return b.m; }",
            &[('E', 1u32, 31u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M22",
            "void g(void); struct S { int m; } s; int f(void){ return (g(), s).m; }",
            &[],
        ),
        (
            "M23",
            "void g(void); int f(void){ return sizeof (g().m); }",
            &[('E', 1u32, 46u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M24",
            "void g(void); int f(void){ return -g().m; }",
            &[('E', 1u32, 39u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M25",
            "struct S { int m; }; void g(void); int f(void){ return g().m + 1; }",
            &[('E', 1u32, 59u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M29",
            "void g(void); int f(void){ return g().m == 0; }",
            &[('E', 1u32, 38u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M30",
            "void g(void); int f(void){ return (int) g().m; }",
            &[('E', 1u32, 44u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M31",
            "void g(void); int f(void){ g().m; return 0; }",
            &[('E', 1u32, 31u32, "request for member ‘m’ in something not a structure or union")],
        ),
        (
            "M32",
            "struct S { int m; }; void g(void); int f(void){ return g()->m; }",
            &[('E', 1u32, 56u32, "void value not ignored as it ought to be")],
        ),
        (
            "M35",
            "void g(void); struct S { int m; }; int f(void){ struct S s = { g().m }; return s.m; }",
            &[('E', 1u32, 67u32, "request for member ‘m’ in something not a structure or union")],
        ),
    ];
    assert_eq!(cases.len(), 26, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        for c23 in [true, false] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1010 void 值那一问与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1010_member_forms_gcc_accepts_are_never_asked() {
    let cases: &[(&str, &str)] =
        &[("M22", "void g(void); struct S { int m; } s; int f(void){ return (g(), s).m; }")];
    assert_eq!(cases.len(), 1, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1010 合法的成员访问被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1010_residual_landings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        ("M7", "void v; int f(void){ return v.m; }", &[('E', 1u32, 29u32, "‘v’ undeclared (first use in this function)"), ('N', 1u32, 29u32, "each undeclared identifier is reported only once for each function it appears in"), ('E', 1u32, 30u32, "request for member ‘m’ in something not a structure or union")], "⚪ `D1035`（`void v;` 在声明处被丢 ⇒ 多交 undeclared + note）"),
        ("M8", "typedef void V; V v; int f(void){ return v.m; }", &[('E', 1u32, 42u32, "‘v’ undeclared (first use in this function)"), ('N', 1u32, 42u32, "each undeclared identifier is reported only once for each function it appears in"), ('E', 1u32, 43u32, "request for member ‘m’ in something not a structure or union")], "⚪ `D1035`（typedef 出来的 `void` 同格）"),
        ("M18", "struct S; int f(void){ struct S s; return s.m; }", &[('E', 1u32, 33u32, "storage size of ‘s’ isn’t known"), ('E', 1u32, 44u32, "‘struct S’ has no member named ‘m’")], "🔴 `D872`（不完整类型那一问：宿主答完 storage size 就收，本站多答成员名）"),
        ("M19", "struct S; int f(void){ struct S *p; return p->m; }", &[('E', 1u32, 45u32, "‘struct S’ has no member named ‘m’")], "🔴 `D872`（不完整类型那一问：«invalid use of undefined type ‘struct S’» 没交）"),
        ("M26", "struct N { int n; }; struct S { struct N m; }; void g(void); int f(void){ return g().m.n; }", &[('E', 1u32, 85u32, "request for member ‘m’ in something not a structure or union"), ('E', 1u32, 87u32, "request for member ‘n’ in something not a structure or union")], "⚪ `D1037`（成员那一问之后的 cascade 没收住）"),
        ("M28", "struct S { int m; } *p; int f(void){ return p.m; }", &[('E', 1u32, 46u32, "request for member ‘m’ in something not a structure or union")], "⚪ `D1038`（指针用 `.` 时宿主那句 «is a pointer; did you mean to use ‘->’?»）"),
        ("M33", "void g(void); int f(void){ return unknown().m.m; }", &[('E', 1u32, 35u32, "implicit declaration of function ‘unknown’ [-Wimplicit-function-declaration]"), ('E', 1u32, 44u32, "request for member ‘m’ in something not a structure or union"), ('E', 1u32, 46u32, "request for member ‘m’ in something not a structure or union")], "⚪ `D1037`（成员那一问之后的 cascade 没收住）"),
    ];
    assert_eq!(cases.len(), 7, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1010 残面现读动了（户主 {owner}）: {tag}");
        assert_eq!(got.len(), exp.len(), "D1010 残面句数不许再退化（{owner}）: {tag}");
    }
}

#[test]
fn d1010_reuses_d745_seat_and_d1003_reader() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("let d1010_void_value = matches!(base.ty(), Type::Void);", 1usize),
        ("if d1010_void_value && arrow {", 1usize),
        ("self.d1003_ask_ignored(base);", 1usize),
        (
            "void_via_ptr || d1010_void_value || Self::d745_definitely_not_record(&agg)",
            1usize,
        ),
        ("fn d745_member_on_non_record(", 1usize),
        ("request for member ‘{field}’ in something not a structure or union", 1usize),
        ("E1140", 1usize),
        ("E1206", 0usize),
        ("W1011", 0usize),
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
}
#[test]
fn d1018_void_pointer_deref_warning_matches_gcc_reading() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        ("N1", "void f(void *vp, int i){ vp[i]; }", &[('W', 1u32, 28u32, "dereferencing ‘void *’ pointer")]),
        ("N2", "int f(void *vp, int i){ return (vp[i], 1); }", &[('W', 1u32, 35u32, "dereferencing ‘void *’ pointer")]),
        ("N5", "int f(void *vp, int i){ return sizeof vp[i]; }", &[]),
        ("N6", "void f(void *vp){ *vp; }", &[('W', 1u32, 19u32, "dereferencing ‘void *’ pointer")]),
        ("N8", "int f(void *vp){ return *vp; }", &[('W', 1u32, 25u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 25u32, "void value not ignored as it ought to be")]),
        ("N10", "void f(void *vp, int i){ (void)vp[i]; }", &[('W', 1u32, 34u32, "dereferencing ‘void *’ pointer")]),
        ("N11", "struct S{int m;}; void f(void *p){ p->m; }", &[('W', 1u32, 37u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 37u32, "request for member ‘m’ in something not a structure or union")]),
        ("N12", "void g(void); int f(void){ g(); return 0; }", &[]),
        ("N13", "void g(void); int f(void){ (g(), 1); return 0; }", &[]),
        ("N14", "void f(int *ip, int i){ ip[i]; }", &[]),
        ("N15", "void f(const void *vp, int i){ vp[i]; }", &[('W', 1u32, 34u32, "dereferencing ‘void *’ pointer")]),
        ("N16", "void f(void *vp, int i){ vp[i], 1; }", &[('W', 1u32, 28u32, "dereferencing ‘void *’ pointer")]),
        ("N17", "void f(void *vp, int i){ if (vp[i]) {} }", &[('W', 1u32, 32u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 30u32, "void value not ignored as it ought to be")]),
        ("N18", "void f(void *vp, int i){ while (vp[i]) break; }", &[('W', 1u32, 35u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 33u32, "void value not ignored as it ought to be")]),
        ("N19", "void f(void *vp, int i){ for (;vp[i];) break; }", &[('W', 1u32, 34u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 32u32, "void value not ignored as it ought to be")]),
        ("N21", "void f(void *vp, int i){ vp[i]++; }", &[('W', 1u32, 28u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 31u32, "invalid use of void expression")]),
        ("N26", "int f(void *vp, int i){ return vp ? vp[i] : 0; }", &[('W', 1u32, 39u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 43u32, "void value not ignored as it ought to be")]),
        ("N28", "void f(void **pp, int i){ pp[i]; }", &[]),
        ("N30", "void f(void *vp, int i){ q = vp[i]; }", &[('E', 1u32, 26u32, "‘q’ undeclared (first use in this function)"), ('N', 1u32, 26u32, "each undeclared identifier is reported only once for each function it appears in"), ('W', 1u32, 32u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 28u32, "invalid use of void expression")]),
        ("N32", "int f(void *vp){ return sizeof *vp; }", &[]),
        ("N33", "int f(void *vp, int i){ return _Alignof (vp[i]); }", &[]),
        ("N34", "int f(int *ip){ return sizeof *ip; }", &[]),
        ("N35", "struct S{int m;}; void f(void *p){ p->m; }", &[('W', 1u32, 37u32, "dereferencing ‘void *’ pointer"), ('E', 1u32, 37u32, "request for member ‘m’ in something not a structure or union")]),
        ("N36", "void f(const void *cp){ *cp; }", &[('W', 1u32, 25u32, "dereferencing ‘void *’ pointer")]),
        ("N37", "void f(void *vp){ *(vp + 1); }", &[('W', 1u32, 19u32, "dereferencing ‘void *’ pointer")]),
        ("N39", "void f(void *vp, int i){ return vp[i]; }", &[('W', 1u32, 35u32, "dereferencing ‘void *’ pointer")]),
    ];
    assert_eq!(cases.len(), 26, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        for c23 in [true, false] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1018 `void *` 那一问与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1018_legal_void_pointer_forms_are_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("N5", "int f(void *vp, int i){ return sizeof vp[i]; }"),
        ("N12", "void g(void); int f(void){ g(); return 0; }"),
        ("N13", "void g(void); int f(void){ (g(), 1); return 0; }"),
        ("N14", "void f(int *ip, int i){ ip[i]; }"),
        ("N28", "void f(void **pp, int i){ pp[i]; }"),
        ("N32", "int f(void *vp){ return sizeof *vp; }"),
        ("N33", "int f(void *vp, int i){ return _Alignof (vp[i]); }"),
        ("N34", "int f(int *ip){ return sizeof *ip; }"),
    ];
    assert_eq!(cases.len(), 8, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1018 合法的 `void *` 形被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1018_residual_landings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        (
            "N3",
            "int f(void *vp, int i){ return vp[i]; }",
            &[
                ('W', 1u32, 34u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 32u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（下标节点的落点：宿主的句子指 `[`，本站指节点起点）",
        ),
        (
            "N9",
            "void *vp; int f(void){ return vp[0] + 1; }",
            &[
                ('W', 1u32, 33u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 31u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（同上）",
        ),
        (
            "N23",
            "void f(void *vp, int i){ 1 + vp[i]; }",
            &[
                ('W', 1u32, 32u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 30u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（同上）",
        ),
        (
            "N24",
            "void f(void *vp, int i){ (void)(vp[i] + 1); }",
            &[
                ('W', 1u32, 35u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 33u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（同上）",
        ),
        (
            "N25",
            "void f(void *vp, int i){ vp[i] ? 1 : 2; }",
            &[
                ('W', 1u32, 28u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 26u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（同上）",
        ),
        (
            "N29",
            "void f(void *vp, int i){ vp[i] == 0; }",
            &[
                ('W', 1u32, 28u32, "dereferencing ‘void *’ pointer"),
                ('E', 1u32, 26u32, "void value not ignored as it ought to be"),
            ],
            "⚪ `D1039`（同上）",
        ),
    ];
    assert_eq!(cases.len(), 6, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1018 残面现读动了（户主 {owner}）: {tag}");
        assert_eq!(got.len(), exp.len(), "D1018 残面句数不许再退化（{owner}）: {tag}");
    }
}

#[test]
fn d1018_one_warning_seat_three_calls_and_three_arms_muted() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1018_warn_void_pointee(&mut self, ty: &Type, at: &Span) {", 1usize),
        ("self.d1018_warn_void_pointee(&e.ty(), &sp);", 1usize),
        ("self.d1018_warn_void_pointee(&arr_expr.ty(), &d1018_br);", 1usize),
        ("self.d1018_warn_void_pointee(&e.ty(), &d745_op);", 1usize),
        ("std::mem::replace(&mut self.d1018_complain, false)", 4usize),
        ("d1018_complain: bool", 1usize),
        ("d1018_complain: true", 1usize),
        ("W1003", 1usize),
        ("dereferencing ‘void *’ pointer", 1usize),
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
    let ir = crate::ir::IR_SOURCE;
    assert_eq!(
        ir.matches("matches!(lhs.ty, ValueType::Void)").count(),
        1,
        "赋值左端那一问一枚（🔴 `D1018`）"
    );
    assert_eq!(
        ir.matches("is_void_ptr(&l.ty) || is_void_ptr(&r.ty)")
            .count(),
        0,
        "下标的 `void *` 旧硬错臂不许复活"
    );
}

#[test]
fn d1017_asm_in_expression_position_matches_gcc_reading() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "G1",
            "int f(int x){ int r; r = __asm__(\"nop\" : \"=r\"(x) : \"0\"(x)); return r; }",
            &[('E', 1u32, 26u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G2",
            "int f(int x){ return __asm__(\"nop\" : \"=r\"(x) : \"0\"(x)); }",
            &[('E', 1u32, 22u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G3",
            "int f(void){ int r; r = __asm__(\"nop\"); return r; }",
            &[('E', 1u32, 25u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G5",
            "int f(int x){ int r; r = __asm__(\"nop\" : \"=r\"(x)); return r; }",
            &[('E', 1u32, 26u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G6",
            "int f(int x){ int r; r = 1 + __asm__(\"nop\"); return r; }",
            &[('E', 1u32, 30u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G7",
            "int f(int x){ if (__asm__(\"nop\")) return 1; return x; }",
            &[('E', 1u32, 19u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G8",
            "int f(void){ return sizeof __asm__(\"nop\"); }",
            &[('E', 1u32, 28u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G12",
            "int f(void){ int r; r = __asm__ __volatile__(\"nop\"); return r; }",
            &[('E', 1u32, 25u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G13",
            "int v = __asm__(\"nop\");",
            &[('E', 1u32, 9u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G14",
            "struct S{int a;}; struct S s = { .a = __asm__(\"nop\") };",
            &[('E', 1u32, 39u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G15",
            "int f(int x){ int a[] = { __asm__(\"nop\") }; return a[0] + x; }",
            &[('E', 1u32, 27u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G16",
            "void f(void){ int (*p)(void); p = __asm__(\"nop\"); }",
            &[('E', 1u32, 35u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G17",
            "int f(int x){ return (__asm__(\"nop\"), x); }",
            &[('E', 1u32, 23u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G18",
            "void f(int x){ switch (__asm__(\"nop\")) { case 1: break; } }",
            &[('E', 1u32, 24u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G19",
            "int f(int x){ int r; r = (int) __asm__(\"nop\"); return r + x; }",
            &[('E', 1u32, 32u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G21",
            "void f(int x){ __asm__(\"nop\"); x = __asm__(\"nop\"); }",
            &[('E', 1u32, 36u32, "expected expression before ‘__asm__’")],
        ),
        (
            "G26",
            "int v = ({ __asm__(\"nop\"); 1; });",
            &[('E', 1u32, 9u32, "braced-group within expression allowed only inside a function")],
        ),
        (
            "G28",
            "void f(int x){ __asm__(\"nop\" : \"=r\"(__asm__(\"x\"))); }",
            &[('E', 1u32, 37u32, "expected expression before ‘__asm__’")],
        ),
    ];
    assert_eq!(cases.len(), 18, "正面枚数与尺不符");
    for (tag, s, want) in cases {
        for c23 in [true, false] {
            let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, c23).into_iter().collect();
            let exp: Vec<(char, u32, u32, String)> = want
                .iter()
                .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
                .collect();
            assert_eq!(got, exp, "D1017 表达式位的 asm 与宿主不齐（c23={c23}）: {tag}");
        }
    }
}

#[test]
fn d1017_asm_statement_at_head_of_statement_is_never_asked() {
    let cases: &[(&str, &str)] = &[
        ("G9", "void f(void){ __asm__(\"nop\"); }"),
        ("G10", "void f(int x){ __asm__(\"nop\" : \"=r\"(x)); }"),
        ("G11", "void f(void){ __asm__ __volatile__(\"nop\"); }"),
        ("G22", "void f(int x){ __asm__(\"nop\" : \"=r\"(x)); x = x; }"),
        ("G23", "int f(int x){ return ({ __asm__(\"nop\"); 0; }); }"),
        (
            "G27",
            "void f(int x){ if (x) __asm__(\"nop\"); else __asm__(\"nop\" : \"=r\"(x)); }",
        ),
    ];
    assert_eq!(cases.len(), 6, "反面锚枚数与尺不符");
    for (tag, s) in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1017 语句位的合法 asm 被问出句子（c23={c23}）: {tag}"
            );
        }
    }
}

#[test]
fn d1017_residual_landings_are_pinned_as_measured() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)], &str)] = &[
        ("G4", "int f(void){ int r; r = asm(\"nop\"); return r; }", &[('E', 1u32, 25u32, "expected expression before ‘asm’")], "⚪ `D1041`（严格档 `c11`/`c99` 里裸 `asm` 不是关键字 ⇒ 宿主把它当标识符读，交 «implicit declaration of function ‘asm’»；本站一律按关键字问语法错：rc/产物/列全同，只文字）"),
        ("G20", "void f(void){ extern int q; q = asm volatile (\"nop\"); }", &[('E', 1u32, 33u32, "expected expression before ‘asm’")], "⚪ `D1041`（同上：宿主在 `c11`/`c99` 交 «‘asm’ undeclared» + note + «expected ‘;’ before ‘volatile’» 两错一注；本站一枚语法错 ⇒ 句数与文字少，rc/产物/首列同）"),
        ("G24", "void f(void){ asm(\"nop\"); }", &[], "⚪ `D1041`（语句位的裸 `asm`：严格档宿主当标识符调用读 ⇒ `rc=1` 不落产物，本站按关键字收成 asm 语句 ⇒ `rc=0` 落产物 = **假收红线仍在**，修前修后同格，与本户那一问无关）"),
        ("G25", "int f(int x){ int y = ({ __asm__(\"nop\" : \"=r\"(x)); }); return y; }", &[], "⚪ `D1042`（🟢 `D1003` 的「不作答」那一格过了头：语句表达式 `({ asm(\"nop\" : \"=r\"(x)); })` 的**末位是一枚 asm 语句**时宿主照问 ①族 «void value not ignored as it ought to be»（1:23、`rc=1` 不落产物，四档同判），本站因那格让位 ⇒ 零句 + 落产物 = 假收红线；**修前既存**、与本户那一问无关（本户只把表达式位的 asm 换成语法错，值读者根本见不到 `AsmExpr`））"),
    ];
    assert_eq!(cases.len(), 4, "残面枚数与尺不符");
    for (tag, s, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, true).into_iter().collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1017 残面现读动了（户主 {owner}）: {tag}");
        assert_eq!(got.len(), exp.len(), "D1017 残面句数不许再退化（{owner}）: {tag}");
    }
}

#[test]
fn d1017_one_seat_two_callers_and_statement_flag_pair() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod: Vec<&str> = raw
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    let prod = prod.join("\n");
    let pins: &[(&str, usize)] = &[
        ("fn d1017_say_expected_expr(&mut self, t: &str, sp: &Span) {", 1usize),
        ("format!(\"expected expression before ‘{}’\", t),", 1usize),
        ("\"E1159\"", 1usize),
        ("self.d1017_say_expected_expr(&t, &sp);", 1usize),
        ("self.d1017_say_expected_expr(&d1017_t, &sp);", 1usize),
        ("let d1017_stmt = self.d1017_asm_stmt;", 1usize),
        ("return self.parse_asm_expr(sp, d1017_volatile);", 1usize),
        ("self.d1017_asm_stmt = true;", 1usize),
        ("self.d1017_asm_stmt = false;", 2usize),
        ("d1017_asm_stmt: bool,", 1usize),
        ("d1017_asm_stmt: false,", 1usize),
        ("if self.d1017_mute {", 1usize),
        ("self.d1017_mute = true;", 1usize),
        ("self.d1017_mute = false;", 1usize),
        ("d1017_mute: bool,", 1usize),
        ("d1017_mute: false,", 1usize),
    ];
    for (needle, want) in pins {
        assert_eq!(prod.matches(needle).count(), *want, "座位枚数动了: {needle}");
    }
}

#[test]
fn d1034_transparent_union_rejects_ask_exactly_like_gcc() {
    let cases: Vec<(&str, &str, Vec<(char, u32, u32, String)>)> = vec![
        ("T11", "union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h2(union U); int g(void *v){ h2(v); return 0; }", vec![('E', 1u32, 124u32, "incompatible type for argument 1 of ‘h2’".to_string()), ('N', 1u32, 95u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())]),
        ("T12", "union U { void *a; void *b; }; typedef union U uu __attribute__((transparent_union)); void h2(union U); int g(void *v){ h2(v); return 0; }", vec![('E', 1u32, 124u32, "incompatible type for argument 1 of ‘h2’".to_string()), ('N', 1u32, 95u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())]),
        ("T18", "__attribute__((transparent_union)) typedef union U { void *a; void *b; } uu; void h2(union U); int g(void *v){ h2(v); return 0; }", vec![('E', 1u32, 115u32, "incompatible type for argument 1 of ‘h2’".to_string()), ('N', 1u32, 86u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())]),
        ("T20", "union U { void *a; void *b; }; union __attribute__((transparent_union)) U; void h2(union U); int g(void *v){ h2(v); return 0; }", vec![('E', 1u32, 113u32, "incompatible type for argument 1 of ‘h2’".to_string()), ('N', 1u32, 84u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())]),
    ];
    assert_eq!(cases.len(), 4, "正面形数与尺不符");
    for (tag, src, want) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(src, true).into_iter().collect();
        assert_eq!(got, want, "D1034 正面现读动了: {tag}");
    }
}

#[test]
fn d1034_transparent_union_instances_are_never_asked() {
    let cases: Vec<(&str, &str)> = vec![
        ("T1", "typedef union { void *a; void *b; } __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"),
        ("T4", "typedef union { void *a; char *c; int i; } __attribute__((transparent_union)) uu3; void h(uu3); int g(void *v){ h(v); return 0; }"),
        ("T5", "union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"),
        ("T6", "typedef union { void *a; long b; } __attribute__((transparent_union)) uu; void h(uu); int g(int *p){ h(p); return 0; }"),
        ("T7", "typedef union { const void *a; void *b; } __attribute__((transparent_union)) uu; void h(uu); int g(void *v){ h(v); return 0; }"),
        ("T8", "typedef union { void *a; int i; } __attribute__((transparent_union)) uu; void h(uu, uu); int g(void *v, int i){ h(v, i); return 0; }"),
        ("T10", "typedef union { void *p; } __attribute__((transparent_union)) uu1; void h(uu1); int g(void *v){ h(v); return 0; }"),
        ("T14", "union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; typedef uu uu2; void h(uu2); int g(void *v){ h(v); return 0; }"),
        ("T17", "__attribute__((transparent_union)) typedef union U { void *a; void *b; } uu; void h(uu); int g(void *v){ h(v); return 0; }"),
        ("T19", "union __attribute__((transparent_union)) U { void *a; void *b; }; void h2(union U); int g(void *v){ h2(v); return 0; }"),
    ];
    assert_eq!(cases.len(), 10, "反面锚形数与尺不符");
    for (tag, src) in cases {
        let got = d869_read_opts(src, true);
        assert!(got.is_empty(), "D1034 反面锚被问了（宿主零句）: {tag} ⇒ {got:?}");
    }
}

#[test]
fn d1034_residual_readings_are_pinned_as_measured() {
    let cases: Vec<(&str, &str, Vec<(char, u32, u32, String)>, &str)> = vec![
        ("T2", "typedef union { void *a; void *b; } uu; void h(uu); int g(void *v){ h(v); return 0; }", vec![('E', 1u32, 71u32, "incompatible type for argument 1 of ‘h’".to_string()), ('N', 1u32, 48u32, "expected ‘union ’ but argument is of type ‘void *’".to_string())], "⚪ `D1030`（typedef 的类型拼法不带 {aka} ⇒ 伴句该打 ‘uu’、本站打 ‘union ’）"),
        ("T9", "typedef union { void *a; void *b; } uu_plain; typedef union { void *a; void *b; } __attribute__((transparent_union)) uu_trans; void h( uu_plain ); void k( uu_trans ); int g(void *v){ h(v); k(v); return 0; }", vec![('E', 1u32, 186u32, "incompatible type for argument 1 of ‘h’".to_string()), ('N', 1u32, 136u32, "expected ‘union ’ but argument is of type ‘void *’".to_string())], "⚪ `D1030`（同上：伴句该打 ‘uu_plain’）"),
        ("T13", "union U { void *a; void *b; }; typedef union U __attribute__((transparent_union)) uu; void h(uu); int g(union U u){ h(u); return 0; }", vec![], "⚪ `D1044`（C23 才把 attributed variant 折进 tag 类型的等价类 ⇒ c11/c99/gnu89 宿主硬错、本站四档都放行 = 假收；修前既存、与本户那一问无关）"),
        ("T15", "union U { void *a; void *b; }; union U __attribute__((transparent_union)) x; void h2(union U); int g(void *v){ h2(v); return 0; }", vec![('E', 1u32, 115u32, "incompatible type for argument 1 of ‘h2’".to_string()), ('N', 1u32, 86u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())], "⚪ `D1043`（«‘transparent_union’ attribute ignored» 那枚 -Wattributes 警告没交）"),
        ("T16", "union U { void *a; void *b; }; void h(__attribute__((transparent_union)) union U); int g(void *v){ h(v); return 0; }", vec![('E', 1u32, 102u32, "incompatible type for argument 1 of ‘h’".to_string()), ('N', 1u32, 39u32, "expected ‘union U’ but argument is of type ‘void *’".to_string())], "⚪ `D1043`（同上一枚警告）+ ⚪ `D1030`（伴句落点：宿主指形参声明 1:74、本站落回实参 1:39）"),
    ];
    assert_eq!(cases.len(), 5, "残面形数与尺不符");
    for (tag, src, want, owner) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(src, true).into_iter().collect();
        assert_eq!(got, want, "D1034 残面现读动了（户主 {owner}）: {tag}");
    }
}

#[test]
fn d1034_roster_seats_and_retired_proxies() {
    let raw = crate::parser::PARSER_SOURCE;
    let prod = raw.split("\n#[cfg(test)]\n").next().unwrap();
    let code: String = prod
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let count = |needle: &str| count_source_tokens(&code, needle);
    assert_eq!(
        count("d1034_transparent_unions: std::collections::HashSet<usize>"),
        1,
        "名册字段一枚"
    );
    assert_eq!(
        count("self.d1034_transparent_unions"),
        4,
        "名册两读两写（类型位那一写 + typedef 实例那一写；实参一座、声明相容判据一座）"
    );
    assert_eq!(count("fn d1034_mark_typedef"), 1, "写手第三臂一座");
    assert_eq!(
        count("d1034_spec_tail"),
        2,
        "第三臂落点甲（说明符尾巴那一枚属性：一次解析 + 一次判）"
    );
    assert_eq!(
        count("leading_attrs.transparent_union"),
        1,
        "第四臂：串首那一枚属性记回本条的账"
    );
    assert_eq!(
        count("self.decl_attrs.transparent_union"),
        4,
        "三个 typedef 声明位写旗 + 一座闸门读旗"
    );
    assert_eq!(
        count("contains(&(Arc::as_ptr(fields) as usize))"),
        2,
        "读者两座（实参相容一座 + 声明相容判据一座）"
    );
    assert_eq!(count("d1024_union_members_uniform"), 0, "旧代理不许复活");
    assert_eq!(count("d1034_tag_key"), 0, "记 tag 的 `Arc` 那一臂不许复活");
    let seat_lines: Vec<&str> = prod
        .lines()
        .filter(|l| l.contains("transparent_union") || l.contains("d1034"))
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    assert!(
        seat_lines
            .iter()
            .all(|l| !l.contains("Diagnostic") && !l.contains("diags.push")),
        "本户只改判据，不发句子 ⇒ {seat_lines:?}"
    );
}

#[test]
fn local_var_quals_preserve_pointer_volatile() {
    let src = "void f(void) { const int *volatile p = 0; const int *q = 0; }";
    let (prog, diags) = super::parse(src.as_bytes(), "t.c");
    assert!(diags.is_empty(), "不该有诊断: {:?}", diags);
    let f = prog
        .decls
        .iter()
        .find_map(|d| match d {
            crate::ast::Decl::Func(f) => Some(f),
            _ => None,
        })
        .expect("函数声明");
    let vars: Vec<_> = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter_map(|item| match item {
            crate::ast::BlockItem::Decl(crate::ast::Decl::Var(v)) => Some(v),
            _ => None,
        })
        .collect();
    assert!(vars[0].quals.is_volatile(), "指针本身的 volatile 不能丢");
    assert!(!vars[1].quals.is_volatile(), "所指对象的 const 不是指针 volatile");
}

/// 形参的 `quals` 必须真的被填上。
///
/// 为什么单独钉这一条：六个 `Param { ... }` 构造点曾经全部硬写
/// `quals: QualifierFlags::NONE`，于是四个消费者（`opt.rs::func_refs_volatile`、
/// `ast_gvn.rs` 的 volatile 门、`loop_opt.rs`、`ssa/build.rs` 的 `param_quals`）
/// 读的是一个**恒空**字段 —— 判据存在但永不成立，比没有判据更难发现。
/// 口径与局部变量一致：属于指针本身的才算（`*` 之后的 `decl_quals`），
/// 属于所指对象的走 `Type::Ptr(QualType{quals})` 那条道。
#[test]
fn param_quals_records_the_pointer_distinction() {
    let src = "void f(volatile int n, volatile int *p, int *volatile q, volatile int a[]) {}\n";
    let (prog, diags) = super::parse(src.as_bytes(), "t.c");
    assert!(diags.is_empty(), "不该有诊断: {:?}", diags);
    let fd = prog
        .decls
        .iter()
        .find_map(|d| match d {
            crate::ast::Decl::Func(f) => Some(f),
            _ => None,
        })
        .expect("函数声明");
    let got: Vec<bool> = fd.params.iter().map(|p| p.quals.is_volatile()).collect();
    assert_eq!(
        got,
        vec![true, false, true, false],
        "n=对象 volatile ⇒ 算；*p=所指 volatile ⇒ 不算；*volatile q=指针 volatile ⇒ 算；\
             a[] 退化成指针 ⇒ 不算"
    );
}
