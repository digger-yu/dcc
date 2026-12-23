/// 判据的轴是**被取址者**有没有 TLS 存储期，不是取址方自己的存储期，也不是「有没有取址」。
/// 这一本一枚都不许红：收的那一侧全是量出来的（`.work_tmp/st_d823/b/` 的 A6/A7/A8/A15/B5/B6/C1/C4/C6/C7/C10）。
#[test]
fn d823_does_not_ask_about_addresses_it_must_accept() {
    for src in [
        "extern int ext; _Thread_local int *p = &ext;",
        "static int loc = 9; _Thread_local int *p = &loc;",
        "int g; int *p = &g;",
        "int g; long d = (long)&g;",
        "int g; void *v = &g;",
        "int g; int *arr[2] = { &g, 0 };",
        "void f(void); int g; long d = (long)&f;",
        "_Thread_local int ta; int n = sizeof(&ta);",
        "_Thread_local int ta; typeof(&ta) q = 0;",
        "_Thread_local int ta; void f(void){ int *q = &ta; (void)q; }",
        "int g; void f(void){ static int *p = &g; }",
        "int g; int *p = &g; _Thread_local int *tp = &g;",
    ] {
        assert_eq!(d823_hits(src), vec![], "这一形 gcc 收: {src}");
    }
}

/// 同一枚初值只许一句：上面那几问（`D734`/`D748`/`D752`/原有的常量问）有落点时，
/// 本站这一问闭嘴。`?:` 那一格实测仍由原有的问答，且**仍带它自己的异位**（⚪ 新登的那一枚）。
#[test]
fn d823_never_double_answers_the_same_initializer() {
    for (src, want) in [
        // `?:` 那一格：本站仍只一句，落点仍是 `?`（异位归新登的 ⚪）
        ("_Thread_local int ta; int *p = &ta ? &ta : 0;", vec![(1, 45)]),
        ("int g; int *p = g==0 ? 0 : &g;", vec![(1, 30)]),
        // 值位那几问的落点不许被本站抢走（`D734` 那一问有落点时本站闭嘴；那一枚的异位另登）
        ("_Thread_local int ta; long v = (long)(int){7} + (long)&ta;", vec![(1, 58)]),
        ("_Thread_local int ta; int *p = (int*)(1, &ta);", vec![(1, 32)]),
        ("int f(void); int u = f();", vec![(1, 22)]),
        ("long v = (int){7};", vec![(1, 10)]),
        ("int a[2]; int v = a[0];", vec![(1, 19)]),
    ] {
        assert_eq!(d823_hits(src), want, "一句都不许多: {src}");
    }
}

/// 聚合体的元素位各问各的：本站那一句不许被同枚里别枚元素的句子挤掉。
/// gcc 在这一形还多交一句**类型不匹配**（`initialization of \u{2018}int *\u{2019} from \u{2018}long int\u{2019} …`），
/// 那一句属于初值位的类型问族（本站全树没有 ⇒ 另登），本站本枚只管自己那一句在不在。
/// 聚合体里的两问并存那一格**本站不收**：别问（`D734` 的值位复合字面量）已有句子时，
/// 本站这一问被门槛挡住 ⇒ gcc 两句都交、本站只交一句。实测（`.work_tmp/st_d823/b/`）：
/// `{ (int[]){0}, &ta }` 两侧同交 1:51（别问没句子 ⇒ 本站这一问走到）；
/// `{ &ta, (long)(int){7} }` gcc 交 1:39 + 1:44，本站只交 1:44 ⇒ 门槛在聚合体那一圈偏粗，另登 ⚪。
#[test]
fn d823_aggregate_gate_records_its_own_coarseness() {
    assert_eq!(
        d823_hits("_Thread_local int ta; int *tbl[2] = { (int[]){0}, &ta };"),
        vec![(1, 51)],
        "别问没句子时本站这一问要走到"
    );
    assert_eq!(
        d823_hits("_Thread_local int ta; int *tbl[2] = { &ta, (long)(int){7} };"),
        vec![(1, 44)],
        "别问已有句子时本站闭嘴（gcc 这一形两句，那一句的户头另登）"
    );
}

/// 本站不收的三格，逐枚钉住**现在那张坏脸**（每一枚在台账上都有户头）；
/// 第一枚曾经也是不收的一格，🟢 `D829` 之后反过来钉住它现在收的那一句。
#[test]
fn d823_records_its_open_neighbors() {
    // 🟢 `D829`：块作用域 TLS 的名字另有按函数分圈的那一本 ⇒ 这一形现在同句同位。
    // 撤那本名册 ⇒ 这一枚回到 `vec![]`（本站收非法程序、落坏产物）。
    assert_eq!(
            d823_hits("_Thread_local int ta; void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }"),
            vec![(1, 81)],
            "块作用域 TLS 那一形已由 🟢 D829 答（gcc 同位 1:81，量于本文件上方）"
        );
    // 🔴 新登（名字查找那一族，与 ⚪ `D757` 同句不同位）：取一枚还没声明的对象的地址
    assert_eq!(
        d823_hits("int *r = &g; int g;"),
        vec![],
        "未声明的名字本站现在整条不交（假收非法程序那一格归它自己的户头）"
    );
    // 🟢 `D827`：同一座的**严重度**臂已由那一枚本站收掉 ⇒ 反着钉住现在这张好脸
    // （`int g; int arr[(long)&g ? 2 : 3];` gcc 一句 warning@1:1 且落产物）
    let (program, perr) = crate::parser::parse(b"int g; int arr[(long)&g ? 2 : 3];", "d823-vla.c");
    let mut diags: Vec<Diagnostic> = perr;
    match lower(program) {
        Ok((_, w)) => diags.extend(w),
        Err(e) => diags.extend(e),
    }
    assert!(
        !diags.iter().any(|d| d.code == "E1141")
            && diags.iter().any(|d| d.code == "E1151"
                && d.sev == crate::diagnostics::Severity::Warning
                && (d.span.line, d.span.col) == (1, 1)),
        "D827 已收 ⇒ 这一形要 warning@1:1（E1151）而不是 error：{diags:?}"
    );
    // `int g; int x = g;` 那一格原本归 🔴 `D742`（本枚不许替它答），🟢 `D742` 站落地后**它也答**：
    // 实测 `int g; _Thread_local int x = g;` 交一句 `E1006`、落在初值那一枚名字 `g` 上（`1:30`）
    // ⇒ 本枚 TLS 那一问照旧闭嘴（TLS 那一格由 🟢 `D823` 自己答，两问不并成一格）。
    assert_eq!(d823_hits("int g; _Thread_local int x = g;"), vec![(1, 30)]);
}

/// 形状账：一座判据、一份抄本、一枚码、两圈读者都走同一座发射。
#[test]
fn d823_one_seat_one_copy_and_two_readers() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for name in [
        "fn d823_tls_object_names(",
        "fn d823_tls_addr_spans(",
        "fn d823_addr_is_tls(",
        "fn d823_offense_span(",
        "fn d823_addr_chain(",
        "fn e1006_emit(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D823: {name} 只许一座");
    }
    assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D823: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("initializer element is not constant\".to_string()")
            .count(),
        1,
        "D823: 那句只许一抄本（两圈读者汇进同一座发射）"
    );
    assert_eq!(
            code_only.matches("e1006_emit(&mut cx, ").count(),
            3,
            "D823: 发射位仍一座，读者三位（文件作用域 + 块作用域 static 的值位那一问 + 块作用域 static 的 TLS 那一问）\n
             —— 第三位是 🟢 `D742` 站按实测加的本函数名册那一问，两问共用同一座发射，不许各写一份句子"
        );
    assert_eq!(
        code_only.matches("d823_tls_addr_spans(init, ").count(),
        2,
        "D823: 这一问的 walk 只许两圈读者各叫一次"
    );
    assert_eq!(
        code_only.matches("d829_tls_names_by_function(").count(),
        2,
        "D829: 按函数分圈的名册只许一座定义 + 一处取用"
    );
}

/// `D829` 判据本体：块作用域 `_Thread_local static` 的地址当静态初值 ⇒ 同一句、同落点。
/// 每一枚列都是 gcc 15.3.0 的 caret（`.work_tmp/st_d829/ruler.py`，14 形 × 两侧同尺；
/// 修前的脸是本站 `rc=0` 落产物，那一枚指针铺的是零／绝对地址）。
#[test]
fn d829_address_of_a_block_scope_thread_local_static_is_refused() {
    for (src, want) in [
            (
                "void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
                vec![(1, 59)],
            ),
            (
                "void f(void){ _Thread_local static int x; static int *tbl[1] = { &x }; (void)tbl; }",
                vec![(1, 66)],
            ),
            (
                "void f(void){ static _Thread_local int x = 5; static int *p = &x; (void)p; }",
                vec![(1, 63)],
            ),
            (
                "void f(void){ _Thread_local static int arr[4]; static int *p = arr; (void)p; }",
                vec![(1, 64)],
            ),
            (
                "void f(void){ _Thread_local static int x; static int *p = &x + 1; (void)p; }",
                vec![(1, 59)],
            ),
            (
                "void f(void){ _Thread_local static int x; static long d = (long)&x; (void)d; }",
                vec![(1, 59)],
            ),
            (
                "int x; void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
                vec![(1, 66)],
            ),
            (
                "int x; void f(void){ { _Thread_local static int x; static int *p = &x; (void)p; (void)x; } }",
                vec![(1, 68)],
            ),
            // 文件作用域的 TLS 名在块作用域那圈也照得到（🟢 `D823` 的第二位读者）
            (
                "_Thread_local int ta; void f(void){ static int *p = &ta; (void)p; }",
                vec![(1, 53)],
            ),
        ] {
            assert_eq!(d823_hits(src), want, "D829: {src}");
        }
}

/// `D829` 的界：名册**按函数**分圈 ⇒ 别的函数里的同名 TLS、本函数里没有 TLS 的那一枚、
/// 以及内层块的 TLS 渗到外层块，都不许判死。撤分岔（并成一本全局名册）⇒ 前两形当场红；
/// 撤按函数取圈 ⇒ 内层块那一形当场红。每形都是 gcc 收的（`.work_tmp/st_d829/`）。
/// 注：N4（别的函数里的同名 TLS 且**没有**文件作用域同名）gcc 那句是 `‘x’ undeclared`
/// ⇒ 那一格归 🔴 `D828`（未声明名），不在这一问里。
#[test]
fn d829_tls_names_are_scoped_per_function_and_do_not_over_refuse() {
    for src in [
            "int x; void g(void){ _Thread_local static int x; (void)x; } void f(void){ static int *p = &x; }",
            "void f(void){ static int x; static int *p = &x; (void)p; }",
            "void f(void){ _Thread_local static int x; static long s = sizeof(&x); (void)s; }",
            "int g; void f(void){ _Thread_local static int x; static int *p = &g; (void)p; (void)x; }",
            "int x; void f(void){ { _Thread_local static int x; (void)x; } static int *p = &x; (void)p; }",
        ] {
            assert_eq!(d823_hits(src), vec![], "D829 过拒: {src}");
        }
}

// ── `D851`：被调用的那枚东西不是函数/函数指针（gcc 那句 `called object …`）──────

/// 判据尺：`.work_tmp/st_d851/b_forms.sh` 二十六形 × `-std=gnu23` / `-std=gnu89` / `-fpermissive`
/// 三档，读数 `.work_tmp/st_d851/ruler_std-gnu23.log`、`ruler_std-gnu89.log`、`ruler_perm.log`
/// ⇒ 三档都 **`MISMATCH` 零条**（`rc`、产物在不在、能不能链接三样两侧同档）。
fn d851_ask(src: &str) -> Vec<(u32, u32, String)> {
    let (program, _perr) = crate::parser::parse(src.as_bytes(), "d851.c");
    let (module, _) = lower(program).unwrap_or_else(|d| panic!("D851 lower {src}: {d:?}"));
    match validate(&module) {
        Ok(()) => Vec::new(),
        Err(diags) => diags
            .iter()
            .filter(|d| d.code == "E1155")
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect(),
    }
}

fn d851_named(n: &str) -> String {
    format!("called object ‘{n}’ is not a function or function pointer")
}

fn d851_anon() -> String {
    "called object is not a function or function pointer".to_string()
}

/// 点名那一臂（实测同尺 P1/P2/P3/P9/P10/P13/P15/Q1 八形，三档同判）：`int`、`char *`、数组、
/// `double`、struct 变量、typedef 名、`typeof` 变量、`void *` 在调用位 ⇒ 各一句，**行与列都和 gcc 同**。
#[test]
fn d851_a_non_callable_named_callee_is_asked_with_the_gcc_sentence() {
    for (src, col, name) in [
        ("int main(void){ int x; return x(1); }", 31, "x"),
        ("int main(void){ char *s; return s(1); }", 33, "s"),
        ("int main(void){ int arr[2]; return arr(0); }", 36, "arr"),
        ("int main(void){ double d; d(1); return 0; }", 27, "d"),
        ("struct S { int a; }; int main(void){ struct S s; s(1); return 0; }", 50, "s"),
        ("typedef int T; int main(void){ T t; return t(1); }", 44, "t"),
        ("int main(void){ int x; typeof(x) y; y(1); return 0; }", 37, "y"),
        ("int main(void){ void *p; return p(1); }", 33, "p"),
    ] {
        let want = vec![(1, col, d851_named(name))];
        assert_eq!(d851_ask(src), want, "D851 点名那一臂: {src}");
    }
}

/// 不点名那一臂（实测同尺 P4/P14/Q4）：被调用者不是具名对象（`f()(2)`、`f` 的前向声明、`s.a(1)`）
/// ⇒ **同一句但不带名字**，列也和 gcc 同。
#[test]
fn d851_a_non_ident_callee_says_the_same_sentence_without_a_name() {
    for (src, col) in [
        ("int f(void){ return 1; } int main(void){ return f()(2); }", 49),
        ("int f(void); int main(void){ return f()(2); }", 37),
        ("struct S { int a; }; int main(void){ struct S s; return s.a(1); }", 57),
    ] {
        assert_eq!(d851_ask(src), vec![(1, col, d851_anon())], "D851 不点名: {src}");
    }
}

/// 每一枚调用点各一句（实测同尺 P11：`x(1); x(2);` ⇒ gcc `1:28` 与 `1:34` 两句，本站同）。
/// 这一本锁的是「句数跟着调用点走、不按名字去重」那一格。
#[test]
fn d851_asks_one_sentence_per_call_site() {
    assert_eq!(
        d851_ask("int main(void){ int x = 0; x(1); x(2); return 0; }"),
        vec![(1, 28, d851_named("x")), (1, 34, d851_named("x"))],
        "D851: 两个调用点不许并成一句"
    );
}

/// 那一句只落在**最内侧那一层非法应用**上（gcc 交 `error_mark_node` 后外层不再检查）：
/// 实测同尺 R2/R3（`g()(2)("y")`、再套一层）都只有一句 `1:44`，R4（`x(1)(2)`）只有一句 `1:31` 点名 `x`。
/// 撤 `d851_asked_deeper` 那道闸 ⇒ 本尺三形当场各多一句（本站修前实测交两句）。
#[test]
fn d851_the_sentence_lands_only_on_the_innermost_illegal_application() {
    for (src, want) in [
        (
            "int g(void){return 1;} int h(void){ return g()(2)(\"y\"); }",
            vec![(1, 44, d851_anon())],
        ),
        (
            "int g(void){return 1;} int h(void){ return g()(2)(\"y\")(\"z\"); }",
            vec![(1, 44, d851_anon())],
        ),
        ("int main(void){ int x; return x(1)(2); }", vec![(1, 31, d851_named("x"))]),
    ] {
        assert_eq!(d851_ask(src), want, "D851 最内侧那一层: {src}");
    }
}

/// 反面（过拒控制，实测同尺 P6/P7/P8/Q2/Q3/Q6 全 `rc=0` 且落产物、一句不交）：函数指针、
/// 退化出的函数指针数组元素、cast 到函数指针、具原型调用都不许问这一句。
#[test]
fn d851_callable_shapes_are_not_asked() {
    for src in [
        "void (*fp)(void); int main(void){ fp(); return 0; }",
        "int (*g)(int); int main(void){ return g(1); }",
        "int f(int a){ return a; } int main(void){ return f(1); }",
        "void (*tab[2])(void); int main(void){ tab[0](); return 0; }",
        "int f(void){return 1;} int main(void){ return ((int(*)(void))f)(); }",
        "typedef int FT(int); FT *fp; int main(void){ return fp(1); }",
    ] {
        assert_eq!(d851_ask(src), vec![], "D851 过拒: {src}");
    }
}

/// 🔴 `D851` 的另一面：隐式声明进来的名字在 gcc 眼里是 `int ()` ⇒ **可调用**（实测同尺 R1 在
/// `-std=gnu23 -fpermissive` 与 `-std=gnu89` 两支都 `rc=0` 落产物），链上去那一层才问、且不点名。
/// 撤 `d851_stamp_implicit_callee` ⇒ R1 当场多一句点名 `undef_fn` 且 `rc=1` 不落产物（本站修前实测）。
#[test]
fn d851_an_implicitly_declared_callee_stays_callable() {
    assert_eq!(
        d851_ask("int main(void){ return undef_fn(1); }"),
        vec![],
        "D851: 隐式声明的 callee 是可调用形，不许问那一句"
    );
    assert_eq!(
        d851_ask("int main(void){ return undef_fn(1)(\"x\"); }"),
        vec![(1, 24, d851_anon())],
        "D851: 链上去的那一层问一句、不点名"
    );
}

/// `__builtin_*` 那一族不走 `Function` 类型 ⇒ 不问（实测同尺 Q5 `rc=0` 落产物）。
#[test]
fn d851_builtin_callees_are_not_asked() {
    for src in [
        "int main(void){ return __builtin_abs(-1); }",
        "int main(void){ return __builtin_popcount(7); }",
    ] {
        assert_eq!(d851_ask(src), vec![], "D851 内置调用过拒: {src}");
    }
}

/// 一句一抄本 + 一枚码一处分配 + 每一道闸一座：本枚改动的四张判据位各一座，句子只有一份。
#[test]
fn d851_one_sentence_one_copy_and_every_gate_one_site() {
    let code = crate::ir::IR_SOURCE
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
            .matches("is not a function or function pointer")
            .count(),
        1,
        "D851: 一句一抄本（点名与不点名共用同一份句子）"
    );
    assert_eq!(code_only.matches("\"E1155\"").count(), 1, "D851: 一枚码一处分配");
    for name in [
        "fn d851_is_callable(",
        "fn d851_callee_needs_sentence(",
        "fn d851_asked_deeper(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D851: 那道闸只许一座（{name}）");
    }
    let pcode = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let pcode_only: String = pcode
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        pcode_only.matches("fn d851_stamp_implicit_callee(").count(),
        1,
        "D851: 打函数类型那一座"
    );
    assert_eq!(
        pcode_only
            .matches("Self::d851_stamp_implicit_callee(")
            .count(),
        1,
        "D851: 读者只许一位（隐式声明那一闸之后）"
    );
}

// ── `D742`：取值位的标识符在文件作用域初值里不是常量 ────────────────────────────

/// 采集器：只收 `E1006` 的 (行, 列)。档走 C23 —— `constexpr` 那一形只在 C23 档是关键字。
fn d742_hits(src: &str) -> Vec<(u32, u32)> {
    d823_hits_mode(src, true)
}

/// 拒侧（实测宿主 gcc 15.3.0 `-std=gnu23` 同一句、同一列）：声明过、非 `const`、又不是退化的对象名
/// 在初值里是**取值** ⇒ 不是链接期常量。修前这四形本站全 `rc=0` 落产物 ⇒ 坏 `.o` 那一格。
#[test]
fn d742_a_declared_non_const_object_name_is_not_a_constant() {
    for (src, col) in [
        ("int g; int h = g;", 16),
        ("extern int e; int v = e;", 23),
        ("int g; int h = -g;", 16),
        ("int g; long v = (long)g;", 17),
    ] {
        assert_eq!(d742_hits(src), vec![(1, col)], "D742 拒侧: {src}");
    }
}

/// 那一问跟着名字**走进**表达式（加法/取负/逗号/数组元素/指定元素/结构体元素/复合字面量），
/// 每一枚初值各一句。列的粒度与 gcc 差一档（gcc 落整枚初值起点、本站落它内部那一枚名字）
/// ⇒ 那一格已在 ⚪ `D741`，不在这里锁成假象。
#[test]
fn d742_the_question_follows_the_name_into_expressions() {
    for (src, col) in [
        ("int g; int h = g + 1;", 21),
        ("int g; int v = (1, g);", 18),
        ("int g; int arr[2] = { g, 1 };", 21),
        ("struct S { int a; }; int g; struct S s = { g };", 42),
        ("int g; int arr[2] = { [1] = g };", 21),
        ("int g; int v = (int){g};", 16),
    ] {
        let hits = d742_hits(src);
        assert_eq!(hits.len(), 1, "D742 逐枚各一句: {src} → {hits:?}");
        assert_eq!(hits[0], (1, col), "D742 落点: {src}");
    }
}

/// 豁免面（实测同尺与 gcc 同收 `rc=0` 落产物）：枚举常量、`const` 与 `static const` 常量对象的
/// 取值在文件作用域初值里合法 ⇒ 一枚都不许多拒。撤名册的 `value` 那一档 ⇒ 本尺当场红。
#[test]
fn d742_enum_constants_and_const_objects_may_be_taken_as_values() {
    for src in [
        "enum { E = 3 }; int v = E;",
        "const int k = 1; int v = k;",
        "static const int k = 4; int v = k;",
    ] {
        assert_eq!(d742_hits(src), vec![], "D742 过拒: {src}");
    }
}

/// C23 `constexpr` 隐含 `const`：`constexpr int c = 7; int v = c;` gcc `rc=0` 落产物。
/// `parse_type_mode` 每次解析类型说明符都把 `spec_quals` 洗成 `NONE`，CONST 只剩在 `decl_attrs` 里
/// ⇒ 靠 `parser::d742_decl_quals` 那座补回 `VarDecl.quals`。反面（`int g = 5; int h = g;` 照拒）
/// 钉住这不是一枚一律放行。
#[test]
fn d742_constexpr_implies_const_for_the_value_question() {
    assert_eq!(
        d742_hits("constexpr int c = 7; int v = c;"),
        vec![],
        "D742: constexpr 的隐含 const 丢了就会多拒"
    );
    assert_eq!(d742_hits("int g = 5; int h = g;"), vec![(1, 20)], "D742: 非 const 的对象名照拒");
}

/// 另一面（实测同尺与 gcc 同收）：函数名与数组名在初值里退化 ⇒ 链接期**地址**常量，本枚不许问；
/// 显式取址那一族由 🟢 `D823` 答，也不归这里。撤名册的 `addr` 那一档 ⇒ 前两形当场红。
#[test]
fn d742_function_and_array_names_decay_to_address_constants() {
    for src in [
        "int f(void); int (*fp)(void) = f;",
        "extern char msg[]; char *p = msg;",
        "int g; int *p = &g;",
    ] {
        assert_eq!(d742_hits(src), vec![], "D742 退化那一档过拒: {src}");
    }
}

/// 名册里**没有**的名字（未声明那一族）本枚闭嘴：gcc 那句是 `‘zz’ undeclared`，归 🔴 `D828`
/// ⇒ 本枚不替那一格答，也不许把它算成自己的读数。
#[test]
fn d742_undeclared_names_are_not_this_cells_question() {
    assert_eq!(d742_hits("int v = zz;"), vec![], "D742: 未声明名归 D828，不在这一问里");
}

/// 形状账：名册一座、constexpr 那一座一处、十一处 VarDecl 的 `quals` 同一个读者，
/// 而取值那一臂不再「凡是名字都放行」（剩下的两枚 `Expr::Ident { .. } => true` 属地址目标那一族）。
#[test]
fn d742_one_name_table_one_constexpr_seat_and_no_blanket_pass() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn d742_names(").count(), 1, "D742: 名册只许一座");
    assert_eq!(
        code_only
            .matches("fn is_static_initializer(expr: &Expr, names: &D742Names) -> bool {")
            .count(),
        1,
        "D742: 判据一座且只接一名册"
    );
    assert_eq!(
        code_only.matches("Expr::Ident { .. } => true,").count(),
        2,
        "D742: 取值那一臂不许留「凡是名字都放行」"
    );
    let pcode = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let pcode_only: String = pcode
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        pcode_only
            .matches("fn d742_decl_quals_with(&self, is_constexpr: bool)")
            .count(),
        1,
        "D742: 补 CONST 那一座判据只许一份"
    );
    assert_eq!(
        // 合并后 `parse_func_ptr_inner_inner` 并进 `process_star_chain_iterative`，
        // 两处同形的 VarDecl 收成一处 ⇒ 11 → 9（仍覆盖所有 VarDecl 构造点）。
        pcode_only.matches("quals: self.d742_decl_quals").count(),
        9,
        "D742: 十一处 VarDecl 的 quals 全走这座（九处带本条声明自己的 attrs 快照、两处读旗）"
    );
}

// ── `D742` 的第二位读者：块作用域 `static` 的初值 ─────────────────────────

/// 同一句判据、第二个座位（实测宿主 gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` 同判，
/// `.work_tmp/st_d742c/b_forms.sh`）：块作用域 `static` 的初值里取值一枚不带常量值的名字 ⇒ 同一句、同一列。
/// 修前这十形一律 `rc=0` **落产物**（`.work_tmp/st_d742c/ruler_std=gnu23.log` 修前 `MISMATCH 8`）⇒ 坏 `.o` 那一格。
#[test]
fn d742_block_scope_statics_ask_the_same_value_question() {
    for (src, col) in [
        ("void f(void){ static int g; static int h = g; }", 44),
        ("void f(void){ int g; static int h = g; }", 37),
        ("void f(void){ extern int e; static int h = e; }", 44),
        ("int g; void f(void){ static int h = g; }", 37),
        ("void f(void){ static int g; static int h = -g; }", 44),
        ("void f(void){ static int g; static long h = (long)g; }", 45),
        ("void f(int p){ static int h = p; }", 31),
        ("int g; void f(void){ static int h = g; static int *p = &g; }", 37),
        ("void f(void){ int a[4]; static int h = a[0]; }", 40),
        (
            "void f(void){ static int g; void g2(void){ static int h = 5; } static int k = g; }",
            79,
        ),
        ("int arr[4]; void f(void){ static int *p = arr; static int h = arr[0]; }", 63),
    ] {
        assert_eq!(d742_hits(src), vec![(1, col)], "D742 块作用域值位: {src}");
    }
}

/// 块作用域的**豁免面**（实测同尺 E1-E9 与 gcc 两侧同收 `rc=0`）：字面量、枚举常量、
/// `static const` 常量对象、显式取址、函数名退化、块作用域数组名退化、`constexpr`、复合字面量。
/// 撤名册的 `value` 那一档 ⇒ `static const` 与 `constexpr` 两形当场红（多拒）。
#[test]
fn d742_block_scope_exemptions_stay_accepted() {
    for src in [
        "void f(void){ static int h = 5; }",
        "enum { E = 3 }; void f(void){ static int h = E; }",
        "void f(void){ static const int k = 1; static int h = k; }",
        "int g; void f(void){ static int *p = &g; }",
        "int f2(void); void f(void){ static int (*fp)(void) = f2; }",
        "void f(void){ static int arr[4]; static int *p = arr; }",
        "constexpr int c = 7; void f(void){ static int h = c; }",
        "void f(void){ static int h = (int){2}; }",
        "void f(void){ static int h; static int *p = &h; }",
    ] {
        assert_eq!(d742_hits(src), vec![], "D742 块作用域过拒: {src}");
    }
}

/// 名册按**函数分圈、遮蔽不是并集**（与 🟢 `D829` 同一位口径）：`f` 里的 auto `k` 遮蔽文件作用域的
/// `const int k` ⇒ `f` 那一形拒（实测 gcc `1:54`），而**别的函数**里同一枚文件名册照旧可取值
/// （`g` 那一形两侧同收）。撤分圈（只并用文件名册）⇒ 前两形红；撤遮蔽 ⇒ 第一形红。
#[test]
fn d742_block_scope_table_is_shadowed_per_function_not_merged() {
    assert_eq!(
            d742_hits("const int k = 1; void f(void){ int k; static int h = k; } void g(void){ static int j = k; }"),
            vec![(1, 54)],
            "D742: 遮蔽要生效，但只在本函数那一圈"
        );
    assert_eq!(
            d742_hits("void f(void){ int k; static int h = 1; } const int q = 2; void g(void){ static int j = q; }"),
            vec![],
            "D742: 别的函数里的 const 文件名册不许被 f 的局部名污染"
        );
}

/// 座位账：块作用域那一圈只添「读名册的那一问」，句子仍走同一座发射（🟢 `D823` 的 `e1006_emit`），
/// 三座名字收集器各一座。
#[test]
fn d742_block_scope_seats_are_one_each() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for name in [
        // 改钉（12-02）：两枚「克隆回来再改」的方法换成就地改 / 还原三件套，
        // 判据仍是「一处规则一处座位」。
        "fn d742_apply_function(",
        "fn d742_mark(",
        "fn d742_restore(",
        "fn d742_plain_local_names(",
        "fn d742_walk_block(",
        "fn d742_walk_stmt(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D742: {name} 只许一座");
    }
    assert_eq!(
        code_only
            .matches("is_static_initializer(init, d742_here)")
            .count(),
        1,
        "D742: 块作用域那一圈只叫一次值位问"
    );
}
