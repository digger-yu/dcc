#[test]
fn d865_missing_member_of_a_complete_record_is_a_hard_error_at_the_operator() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`/.work_tmp/st_d865/gcc_gnu23.log`
    // + `gcc_gnu89.log`，两档逐枚比过；本站读数记 `.work_tmp/st_d865/post_gnu23.log`
    // / `post_gnu89.log`）。落点是 `.`/`->` 那一枚**运算符 token**：`.` 那一枚退一格、
    // `->` 退两格（实测 `A1` 1:49、`A3` 1:50、`A17` 1:58）⇒ 座位必须在解析器。
    // 下面每一形都是**两档同读**的实测形，整串诊断一起钉（多一句也算错）。
    let read = |src: &str| -> Vec<(u32, u32, String, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.code.to_string(), d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
            (
                "struct S { int a; }; int f(struct S s){ return s.b; }",
                &[(49, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct S s; int f(void){ return s.b; }",
                &[(55, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S *p){ return p->b; }",
                &[(50, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "union U { int a; }; int f(union U u){ return u.b; }",
                &[(47, "‘union U’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S s){ return s.b + s.c; }",
                &[
                    (49, "‘struct S’ has no member named ‘b’"),
                    (55, "‘struct S’ has no member named ‘c’"),
                ],
            ),
            (
                "struct S { int a; }; struct T { int b; }; int f(struct S s, struct T t){ return s.x + t.y; }",
                &[
                    (82, "‘struct S’ has no member named ‘x’"),
                    (88, "‘struct T’ has no member named ‘y’"),
                ],
            ),
            (
                "struct S { int a; }; int f(void){ struct S s; return s.b; }",
                &[(55, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct S g[2]; int f(void){ return g[0].b; }",
                &[(61, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(void){ struct S s; return (&s)->b; }",
                &[(58, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct { int a; } x; int f(void){ return x.b; }",
                &[(43, "‘struct <anonymous>’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S s){ s.b = 1; return s.a; }",
                &[(42, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S s){ return ((struct S){1}).b; }",
                &[(63, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct S *f(struct S s){ return &s.b; }",
                &[(56, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct T { int a; }; int f(struct S s, struct T t){ return s.x; }",
                &[(82, "‘struct S’ has no member named ‘x’")],
            ),
            (
                "struct S { int a; }; int f(struct S *p){ return p->b; } int g(struct S *q){ return q->c; }",
                &[
                    (50, "‘struct S’ has no member named ‘b’"),
                    (85, "‘struct S’ has no member named ‘c’"),
                ],
            ),
            (
                "struct S { int alpha; }; int f(struct S s){ return s.a; }",
                &[(53, "‘struct S’ has no member named ‘a’")],
            ),
            (
                "struct S { int alpha; int beta; }; int f(struct S s){ return s.gam; }",
                &[(63, "‘struct S’ has no member named ‘gam’")],
            ),
            (
                "struct S { int abcdefgh; }; int f(struct S s){ return s.a; }",
                &[(56, "‘struct S’ has no member named ‘a’")],
            ),
            (
                "struct S { int a; }; typedef struct S S; int f(void){ struct S x; return x.b; }",
                &[(75, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct S *p; int f(void){ return p->b; }",
                &[(56, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(void){ struct S x[2]; return x[1].b; }",
                &[(61, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(void){ struct S *x; return x[1].b; }",
                &[(59, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct Outer { struct { int c; } in; }; int f(void){ struct Outer o; return o.in.b; }",
                &[(81, "‘struct <anonymous>’ has no member named ‘b’")],
            ),
            (
                // 匿名那一枚**有名**（`in`）⇒ C 不做成员提升，`o.c` 就是缺成员（实测 gcc 同句同列）
                "struct Outer { struct { int c; } in; }; int f(struct Outer o){ return o.c; }",
                &[(72, "‘struct Outer’ has no member named ‘c’")],
            ),
            (
                "struct S { int a; }; struct T { int a; }; int f(void){ struct T t; return t.b; }",
                &[(76, "‘struct T’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(void){ struct S s = {1}; return s.a + s.b; }",
                &[(67, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S s){ return s.b; } struct S g; int h(void){ return g.b; }",
                &[
                    (49, "‘struct S’ has no member named ‘b’"),
                    (88, "‘struct S’ has no member named ‘b’"),
                ],
            ),
            (
                "struct S { int a; }; int f(void){ return ((struct S){1}).b; }",
                &[(57, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; int f(struct S s){ int b = s.b; return b; }",
                &[(50, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; void f(void){ struct S s; s.b; }",
                &[(49, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; struct S s; void f(void){ s.b = 1; }",
                &[(49, "‘struct S’ has no member named ‘b’")],
            ),
            (
                "struct S { int a; }; _Static_assert(1,\"x\"); int f(struct S s){ return s.b; }",
                &[(72, "‘struct S’ has no member named ‘b’")],
            ),
            (
                // 名册回填那一格（腿 L2）：tag 先前声明、定义在后 ⇒ 嵌进来的那一枚字段是空的，
                // 得按 `struct_defs` 的最新定义回填才问得到（实测 `X1` 两档同读 1:66）。
                "struct S; struct S { int a; }; int f(void){ struct S *p; return p->b; }",
                &[(66, "‘struct S’ has no member named ‘b’")],
            ),
            (
                // 定义之后再来一枚裸 tag（`X3`）：名册还在 ⇒ 照问。
                "struct S { int a; }; struct S; int f(void){ struct S *p; return p->b; }",
                &[(66, "‘struct S’ has no member named ‘b’")],
            ),
            (
                // 同一枚缺成员在两枚函数里各问一句（`X8`，实测与 `B24` 同形同读）
                "struct S { int a; }; int f(struct S p){ return p.b; } int g(struct S q){ return q.b; }",
                &[
                    (49, "‘struct S’ has no member named ‘b’"),
                    (82, "‘struct S’ has no member named ‘b’"),
                ],
            ),
        ];
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, "E1160".to_string(), m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D865: 这一形的整串诊断不对: {src}");
    }
}

#[test]
fn d865_record_side_and_neighbors_do_not_ask_this_question() {
    // 反面（过拒那一面，实测 30 形两档同读 `.work_tmp/st_d865/post3_gnu23.log`：
    // 站里成员都在 ⇒ 一句不交）+ 邻居那一面：类型**明确不是记录**归 🟢 `D745`/🟢 `D753`，
    // 本站不许叠第二句。
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.code == "E1160")
            .map(|d| d.msg.clone())
            .collect()
    };
    let clean: &[&str] = &[
        "struct S { int a; }; int f(struct S s){ return s.a; }",
        "typedef struct S { int a; } S_t; int f(S_t s){ return s.a; }",
        "struct S { int b : 1; }; int f(struct S s){ return s.b; }",
        "struct S { int a; }; struct S g[2]; int f(void){ return g[0].a; }",
        "union U { int a; float f; }; int f(union U u){ return u.a; }",
        "struct S { int a; } *p; int f(void){ return p->a; }",
        "struct S { struct S *next; int a; }; int f(struct S *s){ return s->next->a; }",
        "struct S; extern struct S es; int f(struct S *p){ return 0; }",
        // 回填那一格的反面（`X2`，实测 gcc 收、本站也收）：成员在名册上 ⇒ 一句不交。
        "struct S; struct S { int a; }; int f(void){ struct S *p; return p->a; }",
        "typedef struct { int a; } A; int f(A x){ return x.a; }",
        "struct S { int a; }; struct T { struct S s; }; int f(struct T t){ return t.s.a; }",
        "struct S { int a[2]; }; int f(struct S s){ return s.a[1]; }",
        "struct S { char n[4]; }; int f(struct S *p){ return p->n[0]; }",
        "struct S { int a; }; int f(void){ struct S arr[3]; return arr->a; }",
        "struct S { int : 3; int a; }; int f(struct S s){ return s.a; }",
        "struct S { union { int i; float f; }; }; int f(struct S s){ return s.i; }",
        "struct S { int a; }; int f(void){ struct S s = {1}; return s.a; }",
        "struct S { int a; }; typedef struct S S; int f(S s){ return s.a; }",
        "struct S { volatile const int a; }; int f(struct S s){ return s.a; }",
        "struct S { int a; }; int f(struct S *p){ return p[1].a; }",
        "struct node { struct node *next; }; int f(struct node *n){ return n->next == 0; }",
        "struct S { struct { int x; } ; int a; }; int f(struct S s){ return s.x + s.a; }",
        "typedef struct S S_t; struct S { int a; }; int f(S_t s){ return s.a; }",
        "struct S { long a; }; int f(struct S *p, struct S *q){ return p->a < q->a; }",
        "struct S { int a; } arr[2]; int f(void){ return arr[1].a; }",
        "struct S { struct S *a; }; struct S s; int f(void){ return s.a->a == &s; }",
        // 邻居那一面：不是记录 ⇒ 🟢 `D745`/🟢 `D753` 那两句各自答完，本站不叠。
        "struct S { int a; }; int f(int n){ return n.b; }",
        "struct S { int a; }; int f(struct S s){ return s.a.b; }",
        "struct S { int a; }; int f(struct S *p){ return p->a->b; }",
        "struct S { int a; }; int s; int f(void){ return s.b; }",
        "enum E { E1 }; int f(enum E e){ return e.b; }",
    ];
    for src in clean {
        assert!(read(src).is_empty(), "D865: 过拒真程序或叠了邻居那一句: {src}");
    }
}

#[test]
fn d865_one_seat_one_code_and_one_copy_of_the_sentence() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn d865_missing_member(").count(), 1, "D865: 那一问只许一座");
    assert_eq!(
        code_only.matches("self.d865_missing_member(").count(),
        2,
        "D865: 只许 `.` 与 `->` 两臂各一枚读者（少则漏臂，多则另算一句）"
    );
    // 两枚读者必须是**裸语句**：包进 `if false`/`let _ =` 那一类会骗过上面那一枚计数
    assert_eq!(
        code_only
            .matches("\n                    self.d865_missing_member(&e, &f, false, &d745_op);")
            .count(),
        1,
        "D865: `.` 那一臂的读者得站在原地（实测腿 L4 把它包进 `if false` ⇒ 探针全红而计数不动）"
    );
    assert_eq!(
        code_only
            .matches("\n                    self.d865_missing_member(&e, &f, true, &d745_op);")
            .count(),
        1,
        "D865: `->` 那一臂的读者得站在原地"
    );
    assert_eq!(code_only.matches("\"E1160\"").count(), 1, "D865: 一枚码一处分配");
    assert_eq!(code_only.matches("has no member named").count(), 1, "D865: gcc 那句只许一抄本");
    // 成员名册的读者必须与 `type_of_member` 同一位（前向声明回填那一格），且那一格**逐字**是
    // 「查最新名册」：包成 `true || …`（腿 L2 量的就是这一枚）计数不动而牙掉光
    // ——tag 先行那一族（`A11`/`B17`/`X5`/`X6`/`D10`/`D14`）当场从「同侧不同句」
    // 退回「假收非法程序 + 落产物」。
    assert_eq!(
            code_only
                .matches(
                    "            match self.struct_defs.get(nm.as_str()) {\n                Some((defs, _, _, _, _)) => find_field(defs, &field.name).is_some(),"
                )
                .count(),
            1,
            "D865: 回填那一格必须是「查最新名册」，只许一处"
        );
}

#[test]
fn d879_missing_member_at_a_designated_initializer_is_a_hard_error_at_the_name() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d879/post_gnu23.log`
    // 与 `post_gnu89.log`，两档逐枚比过：`mode-diff: []`）。落点是**指定位的那一枚名子**（实测
    // `E1` 1:38、`E4` 1:66、`E20` 1:68、`E27` 1:64）——与 🟢 `D865`（点在 `.`/`->` 运算符上）差一整格，
    // 所以那是另一枚判据、本座是另一位读者。下面每一形都钉**整串错误**诊断（多一句也算错）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        (
            "struct S { int a; }; struct S s = { .b = 1 };",
            &[(38, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 数组里的嵌套初值列（位置项 ⇒ 逐位往元素类型走下去）
            "struct S { int a; }; struct S arr[1] = { { .b = 1 } };",
            &[(45, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 链式指定位：只问**最后那一枚**名子（`.s` 有名册、`b` 没有）
            "struct S { int a; }; struct T { struct S s; }; struct T t = { .s.b = 1 };",
            &[(66, "‘struct S’ has no member named ‘b’")],
        ),
        (
            "struct S { int a; }; int f(void){ struct S s = { .b = 1 }; return s.a; }",
            &[(51, "‘struct S’ has no member named ‘b’")],
        ),
        (
            "union U { int a; }; union U u = { .b = 1 };",
            &[(36, "‘union U’ has no member named ‘b’")],
        ),
        (
            // 文件作用域与块作用域同一位读者
            "struct S { int a; }; struct S gs = { .b = 1 }; int f(void){ return gs.a; }",
            &[(39, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 复合字面量：字面量自己带着类型 ⇒ 另一臂的读者答得到
            "struct S { int a; }; struct S f(void){ return (struct S){ .b = 1 }; }",
            &[(60, "‘struct S’ has no member named ‘b’")],
        ),
        (
            "struct S { int a; }; struct S f(void){ return (struct S){ .b = 1, .a = 2 }; }",
            &[(60, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 匿名成员那一枚**名子**也走指定位（`in` 是名册上的字段）
            "struct S { int a; }; struct T { struct S in; }; struct T t = { .in.b = 1 };",
            &[(68, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 下标指定位之后嵌套初值列里的缺成员照样问，`[1] = { .a = 2 }` 那一枚合法的**不许**问
            "struct S { int a; }; struct S arr[2] = { [0] = { .b = 1 }, [1] = { .a = 2 } };",
            &[(51, "‘struct S’ has no member named ‘b’")],
        ),
        (
            "struct S { int a; }; union U { struct S s; }; union U u = { .s.b = 1 };",
            &[(64, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 大小写敏感：`B` 不在名册上（`a` 在）⇒ 照问，且抄本用写下的名子
            "struct S { int a; }; struct S s = { .B = 1 };",
            &[(38, "‘struct S’ has no member named ‘B’")],
        ),
        (
            // 名册回填（腿 L4）：tag 先行、定义在后 ⇒ 初值那一枚仍按**最新名册**问，主语是定义后的 tag
            "struct S; struct S { int a; }; struct S s = { .b = 1 };",
            &[(48, "‘struct S’ has no member named ‘b’")],
        ),
        (
            // 同一枚回填在块作用域那一臂也问得到（实测 `E33` 1:61）
            "struct S; struct S { int a; }; int f(void){ struct S s = { .b = 1 }; return 0; }",
            &[(61, "‘struct S’ has no member named ‘b’")],
        ),
    ];
    assert_eq!(cases.len(), 14, "D879: 两档同读的实测十四形，一枚不许掉");
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D879: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d879_legit_designators_and_neighbor_questions_do_not_ask_this_question() {
    // 反面按**码**过滤（本座只许 `E1160` 零枚）：邻居那一族的句子属于 🟢 `D883`/🟢 `D884`/🔴 `D872`，
    // 本站当前的读数与 gcc 不同是**那些格子**的债，本座不许抢答（抢答=多一句）。
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.code == "E1160")
            .map(|d| d.msg.clone())
            .collect()
    };
    let clean: &[&str] = &[
        // 名册上有的名子（重复指定位是另一问，本站与 gcc 都收 ⇒ 不许在这里抢答）
        "struct S { int a; }; struct S s = { .a = 1 };",
        "struct S { int a; }; struct S s = { .a = 1, .a = 2 };",
        // 匿名成员提升（C11 6.7.2.1）：`.a` 有名 ⇒ 一句不交（实测 `E24` 两侧同 `rc=0` 落产物）
        "struct S { struct { int a; }; }; struct S s = { .a = 1 };",
        // 两层匿名照样提升（腿 L5 把摊平改成只认一层 ⇒ 这一形当场被硬拒 = 过拒真程序）
        "struct S { struct { struct { int a; }; }; }; struct S s = { .a = 1 };",
        // 嵌套合法链
        "struct S { int a; }; struct T { struct S s; }; struct T t = { .s.a = 1 };",
        // 位段无名子不参与指定位
        "struct S { int : 3; int a; }; struct S s = { .a = 1 };",
        // 下标指定位打在非数组上 ⇒ 🟢 `D883`（另一枚判据、另一座读者）
        "struct S { int a; }; struct S s = { [0] = 1 };",
        // 指定位一路点下去吃的不是记录 ⇒ 🟢 `D884`（另一枚判据、另一座读者）
        "struct S { int a; }; struct S s = { .a.b = 1 };",
        "struct S { int a; }; struct S s = { .a = { .b = 1 } };",
        // 位置初值（没有指定位）⇒ 本座无话
        "struct S { int a; }; struct S s = { 1 };",
        "struct S { int a; }; struct S arr[1] = { { 1 } };",
        // 数组下标本身合法
        "int arr[2] = { [0] = 1, [1] = 2 };",
        // 标量初值
        "int v = 1;",
    ];
    for src in clean {
        assert_eq!(read(src), Vec::<String>::new(), "D879: 这一形不该由本座答: {src}");
    }
    // 只有 tag、名册为空（前向声明）那一族**照问**（实测 `E23` 两侧同 `1:27 ‘struct Q’ has no member
    // named ‘b’`）⇒ 本座不因为「记录不完整」而哑；那一形其余的句子（`variable ‘q’ has initializer
    // but incomplete type` 的落点、`excess elements`、`(near initialization for …)`）分别归
    // 🔴 `D872`/⚪ `D776`/⚪ `D856`，不在本座尺内 ⇒ 这里只按码核本座那一句。
    let (_p, diags) = super::parse_with_opts(
        b"struct Q; struct Q q = { .b = 1 };",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    let mine: Vec<(u32, u32, String)> = diags
        .iter()
        .filter(|d| d.code == "E1160")
        .map(|d| (d.span.line, d.span.col, d.msg.clone()))
        .collect();
    assert_eq!(
        mine,
        vec![(1u32, 27u32, "‘struct Q’ has no member named ‘b’".to_string())],
        "D879: 前向声明那一族本座也要问一句，且只问在自己那一枚名子上"
    );
}

#[test]
fn d879_one_seat_one_emitter_and_the_roster_is_read_from_the_declaration_itself() {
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
        code_only.matches("fn d879_check_designated(").count(),
        1,
        "D879: 那一问只许一座"
    );
    // 声明位一枚外壳读者 + 复合字面量两臂各一枚（少一枚 ⇒ 那一族哑，实测腿 L2/L3 分别打这两侧）
    assert_eq!(
        code_only.matches("self.d879_check_decl(item);").count(),
        1,
        "D879: 声明完成那一格只许一枚读者"
    );
    assert_eq!(
        code_only
            .matches("self.d879_check_designated(&ty, &compound);")
            .count(),
        1,
        "D879: 复合字面量那一臂只许一枚读者"
    );
    assert_eq!(
        code_only
            .matches("self.d879_check_designated(&ty, &d879_cl);")
            .count(),
        1,
        "D879: `return`/表达式位那一臂只许一枚读者"
    );
    assert_eq!(
        code_only
            .matches("self.d879_check_designated(&arr_ty")
            .count(),
        0,
        "D879: 声明符尾巴那一臂的读者已撤（留下就是两位读者、同一枚名子会多一句）"
    );
    // 码与抄本都只许住在发射位（🟢 `D865` 的读者与 🔴 `D879` 的链共用同一枚发射位）
    assert_eq!(code_only.matches("\"E1160\"").count(), 1, "D879/D865: 一枚码一处分配");
    assert_eq!(code_only.matches("has no member named").count(), 1, "D879/D865: 一句一抄本");
    assert_eq!(
            code_only
                .matches("fn d865_emit_missing_member(&mut self, kind: &str, subject: &str, field: &str, sp: &Span)")
                .count(),
            1,
            "D879: 发射位只许一处"
        );
    // 名册那一格必须**逐字**是「自己的字段 → 否则查最新定义」（腿 L4 撤回填 ⇒ tag 先行那一族哑）
    assert_eq!(
            code_only
                .matches(
                    "            match self.struct_defs.get(nm.as_str()) {\n                Some((defs, _, _, _, _)) => Self::d879_flatten(defs),"
                )
                .count(),
            1,
            "D879: 回填那一格必须是「查最新名册」，只许一处"
        );
    // 匿名提升那一格必须**摊平**（腿 L5 改成只认具名字段 ⇒ `E24` 那形当场变成硬拒 = 过拒真程序）
    assert_eq!(
        code_only.matches("go(inner, Some(top), out, map);").count(),
        1,
        "D879: 匿名成员摊平只许一处"
    );
    // 同一枚名子只一句：去重名册一处记名、一处读
    assert_eq!(code_only.matches("self.d879_asked.push(at);").count(), 1, "D879: 记名一处");
    assert_eq!(
        code_only
            .matches("if !self.d879_asked.contains(&at) {")
            .count(),
        1,
        "D879: 去重一处"
    );
}

#[test]
fn d883_array_index_designator_on_a_non_array_slot_asks_at_the_index_expression() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d883/post2_gnu23.log`
    // 与 `post2_gnu89.log`：五十二形两档逐枚比过，本座那两句的句与列两档**无一枚不同**）。
    // 落点是**出错那一步的下标表达式自己**那一枚 token：`F1` `[0]` ⇒ 1:38 是里面的 `0`（不是那枚
    // `[` 的 1:37）、`F24` `[0 ... 1]` ⇒ 1:38 是范围左端点、`F25` `.a[0]` ⇒ 1:40（也不是指定位起手
    // 那枚 `.` 的 1:36）。一枚初值项只一句、逐枚各一句（`F22` 1:38 + 1:47）。
    // 下面每一形钉**整串错误**诊断（多一句、少一句、顺序错都算错）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        (
            "struct S { int a; }; struct S s = { [0] = 1 };",
            &[(38, "array index in non-array initializer")],
        ),
        (
            // 数组元素是标量：里侧那一枚 `[0]` 才是问的对象，外侧合法 ⇒ 只一句
            "int v = 1; int arr[1] = { [0] = { [0] = 1 } };",
            &[(36, "array index in non-array initializer")],
        ),
        (
            // 数组元素是记录：外侧合法、里侧那枚 `[0]` 问在记录上
            "struct S { int a; }; struct S arr[1] = { [0] = { [0] = 1 } };",
            &[(51, "array index in non-array initializer")],
        ),
        (
            // union 同记录一侧（实测 `F5`）
            "union U { int a; }; union U u = { [0] = 1 };",
            &[(36, "array index in non-array initializer")],
        ),
        (
            // 链上第一步就错 ⇒ 只交下标那一句，`.a` 那一问不再问（实测 `F8`）
            "struct S { int a; }; struct S s = { [0].a = 1 };",
            &[(38, "array index in non-array initializer")],
        ),
        (
            // 位置项在前、指定位在后：各问各的
            "struct S { int a; }; struct S s = { .a = 1, [0] = 2 };",
            &[(46, "array index in non-array initializer")],
        ),
        (
            // 标量对象吃花括号初值（实测 `F14`）
            "int v = { [0] = 1 };",
            &[(12, "array index in non-array initializer")],
        ),
        (
            // 文件作用域同一位读者（实测 `F15`）
            "struct S { int a; }; struct S gs = { [0] = 1 }; int f(void){ return gs.a; }",
            &[(39, "array index in non-array initializer")],
        ),
        (
            // 下标是别的数一样问（判据是「非数组」，不是「越界」；越界那一问是另一格）
            "struct S { int a; }; struct S s = { [2] = 1 };",
            &[(38, "array index in non-array initializer")],
        ),
        (
            // union 里侧那一枚成员是记录：外侧 `.s` 合法、里侧 `[0]` 问在花括号那一格上
            "struct S { int a; }; union U { struct S s; }; union U u = { .s = { [0] = 1 } };",
            &[(69, "array index in non-array initializer")],
        ),
        (
            // 一枚初值列里的两枚指定位各一句（dedup 按落点、不按句）
            "struct S { int a; }; struct S s = { [0] = 1, [1] = 2 };",
            &[
                (38, "array index in non-array initializer"),
                (47, "array index in non-array initializer"),
            ],
        ),
        (
            // GNU 范围指定位：落在左端点那一枚 token 上
            "struct S { int a; }; struct S s = { [0 ... 1] = 1 };",
            &[(38, "array index in non-array initializer")],
        ),
        (
            // 链里侧的下标步：落点是这一步自己的 `0`，不是整枚指定位起手的 `.`
            "struct S { int a; }; struct S s = { .a[0] = 1 };",
            &[(40, "array index in non-array initializer")],
        ),
        (
            // 标量槽里侧再套花括号：外侧合法（数组元素是 `int`）、里侧那一枚问在 `int` 上
            "struct S { int a; }; struct S s = { .a = { [0] = 1 } };",
            &[(45, "array index in non-array initializer")],
        ),
        (
            // 位置项与指针成员同座：只有指定位那一枚问
            "struct S { int a; struct S *n; }; struct S s = { .n = 0, [1] = 2 };",
            &[(59, "array index in non-array initializer")],
        ),
        (
            // 两句先后 = 两枚初值项的先后（先下标句，后 🟢 `D879` 的缺成员句）
            "struct S { int a; }; struct S s = { [0] = 1, .b = 2 };",
            &[
                (38, "array index in non-array initializer"),
                (47, "‘struct S’ has no member named ‘b’"),
            ],
        ),
    ];
    assert_eq!(cases.len(), 16, "D883: 两档同读的实测十六形，一枚不许掉");
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D883: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d884_field_designator_on_a_non_record_slot_asks_at_the_designator_start() {
    // 尺同上（`.work_tmp/st_d883/post2_gnu23.log` 与 `post2_gnu89.log`）。落点是**整枚指定位的
    // 起手 token**，与出错的那一步在第几枚无关：`F9` `.a.b` ⇒ 1:37（第一个 `.`，不是 `.b` 的 1:39）、
    // `F11` `.s.a.b` ⇒ 1:63、`F19` `[0].x` ⇒ 1:19（那枚 `[`，不是 `.` 的 1:22）、`F10` 里侧那一枚
    // 落在**里侧指定位**自己的 `.`（1:44）⇒ 起手 = 第一枚成分的首 token 往前退一格，只退一次
    // （早先递归里退了两格，全体比 gcc 偏左一格：实测 `F9` 1:36 对 1:37、`F19` 1:18 对 1:19）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        (
            "struct S { int a; }; struct S s = { .a.b = 1 };",
            &[(37, "field name not in record or union initializer")],
        ),
        (
            // 里侧花括号那一枚指定位：起手是里侧的 `.`
            "struct S { int a; }; struct S s = { .a = { .b = 1 } };",
            &[(44, "field name not in record or union initializer")],
        ),
        (
            "struct S { int a; }; struct T { struct S s; }; struct T t = { .s.a.b = 1 };",
            &[(63, "field name not in record or union initializer")],
        ),
        (
            // 数组元素是标量：下标合法、`.x` 那一问落在整枚指定位起手的 `[` 上
            "int arr[2][2] = { [0].x = 1 };",
            &[(19, "field name not in record or union initializer")],
        ),
        (
            // 数组成员名册里有，但 `.c` 那一枚吃的是一维数组 ⇒ 起手 `.` 一句
            "struct S { int a; int b[2]; }; struct S s = { .b.c = 1 };",
            &[(47, "field name not in record or union initializer")],
        ),
        (
            "int arr[2] = { [0].x = 1 };",
            &[(16, "field name not in record or union initializer")],
        ),
        (
            // 范围指定位起手：`[0 ... 1].x` 的起手是那枚 `[`
            "int arr[2][2] = { [0 ... 1].x = 1 };",
            &[(19, "field name not in record or union initializer")],
        ),
        (
            // 干净的一层成员：落点仍是那枚起手 `.`（实测 `F36` 1:70）
            "struct T { int b; }; struct S { int a; struct T t; }; struct S s = { .t.b.c = 2 };",
            &[(70, "field name not in record or union initializer")],
        ),
        (
            // 两枚初值项各一句，先后 = 项的先后（名子句 → 下标句）
            "struct S { int a; }; struct T { struct S x; }; struct T t = { .x.a.b = 1, [0] = 2 };",
            &[
                (63, "field name not in record or union initializer"),
                (76, "array index in non-array initializer"),
            ],
        ),
    ];
    assert_eq!(cases.len(), 9, "D884: 两档同读的实测九形，一枚不许掉");
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D884: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d883_d884_the_fall_walks_the_value_side_and_legit_designators_stay_silent() {
    // 正反面都按**码**数（本座只许 `E1162`/`E1163` 两句，多一句=抢答，少一句=那一家哑）。
    // 实测的「走错之后往哪走」：链上第一步错就停（`F8`/`F52` 里侧的 `.a` 不再问），但**值那一侧的
    // 花括号照旧走**，改用「那一格的第一枚成员」（记录）或「那一格自己」（非记录）继续问
    // （`F29`/`F32`/`F33`/`F37`/`F38`/`F42`/`F52`）。`F41` 是这一判据的反证：`struct T` 的第一枚成员
    // `v` 是 `struct V`、里侧 `.y` 恰是它的真成员 ⇒ 本座一句不交（gcc 的
    // `note: (near initialization for …)` 正主也正是那一枚成员）。
    // 尺 = gcc 15.3.0 两档同读（`post2_gnu23.log`/`post2_gnu89.log`）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let mine = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.code == "E1162" || d.code == "E1163")
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
            (
                // 外侧下标句 + 里侧下标句（两枚初值项，值那一侧照走）
                "struct S { int a; }; struct S s = { [0] = { [0] = 1 } };",
                &[
                    (38, "array index in non-array initializer"),
                    (46, "array index in non-array initializer"),
                ],
            ),
            (
                // 名子句（起手 `.`）+ 里侧下标句
                "struct S { int a; }; struct S s = { .a.b = { [0] = 1 } };",
                &[
                    (37, "field name not in record or union initializer"),
                    (47, "array index in non-array initializer"),
                ],
            ),
            (
                // 下标句 + 链停（`.a` 那一问不问）+ 里侧下标句
                "struct S { int a; }; struct S s = { [0].a = { [1] = 2 } };",
                &[
                    (38, "array index in non-array initializer"),
                    (48, "array index in non-array initializer"),
                ],
            ),
            (
                // 里侧那一枚 `.a` 明明是 `struct S` 的真成员，走错之后照样问（判据是「那一格不再是记录」）
                "struct S { int a; }; struct S s = { [0] = { .a = 1 } };",
                &[
                    (38, "array index in non-array initializer"),
                    (45, "field name not in record or union initializer"),
                ],
            ),
            (
                // 🟢 `D865` 的缺成员句（名子上）+ 里侧下标句：走错之后按第一枚成员（`int b`）继续走
                "struct T { int b; }; struct S { int a; struct T t; }; struct S s = { .t.z = { [0] = 1 } };",
                &[
                    (73, "‘struct T’ has no member named ‘z’"),
                    (80, "array index in non-array initializer"),
                ],
            ),
            (
                // 同一格换成第一枚成员是 `int` ⇒ 里侧 `.y` 落在里侧指定位的起手 `.` 上
                "struct V { int y; }; struct T { int n; }; struct S { struct T t; }; struct S s = { .t.z = { .y = 1 } };",
                &[
                    (87, "‘struct T’ has no member named ‘z’"),
                    (93, "field name not in record or union initializer"),
                ],
            ),
            (
                // 反证：第一枚成员 `v` 是记录、里侧 `.y` 是真成员 ⇒ 本座零句（整串诊断仍钉那枚缺成员句）
                "struct V { int y; }; struct T { struct V v; }; struct S { struct T t; }; struct S s = { .t.z = { .y = 1 } };",
                &[(92, "‘struct T’ has no member named ‘z’")],
            ),
            (
                // 链 + 花括号：下标句在 `0` 上、名子句在里侧指定位的起手 `.` 上
                "struct S { int a; }; struct S s = { [0].a = { .b = 1 } };",
                &[
                    (38, "array index in non-array initializer"),
                    (47, "field name not in record or union initializer"),
                ],
            ),
        ];
    for (src, want) in cases {
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(read(src), want_v, "D883/D884: 这一形的整串错误诊断不对: {src}");
    }
    // 指针槽那一形（实测 `F44`）整串诊断里还夹着一枚 `-Wint-conversion`（另一格的句子）⇒ 只按码
    // 核本座那两句：落点与 gcc 同（下标句 1:39、名子句 1:46）。
    assert_eq!(
        mine("struct S { int a; }; struct S *p = { [0] = { .a = 1 } };"),
        vec![
            (1u32, 39u32, "array index in non-array initializer".to_string()),
            (1u32, 46u32, "field name not in record or union initializer".to_string()),
        ],
        "D883/D884: 指针槽那一形的两句落点"
    );
    let clean: &[&str] = &[
        // 数组的正面对：逐枚下标、范围下标、多维链（实测 `F6`/`F7`/`F18` 两侧同 `rc=0` 落产物）
        "int arr[2] = { [0] = 1, [1] = 2 };",
        "int arr[2] = { [0 ... 1] = 1 };",
        "int arr[2][2] = { [0][1] = 1 };",
        // 记录成员是数组 ⇒ 指定位链与花括号两侧都合法（`F45`/`F46`/`F47`）
        "struct S { int a[2]; }; struct S s = { .a = { [0] = 1 } };",
        "struct S { int a[2]; }; struct S s = { .a[0] = 1 };",
        "struct S { int a; }; struct S arr[2] = { [0] = { .a = 1 }, [1] = { .a = 2 } };",
        // 合法名子（重复指定位是另一问）与匿名成员提升
        "union U { int a; }; union U u = { .a = 1 };",
        "struct S { int a; }; struct S arr[1] = { { .a = 1 } };",
        "struct S { int a; }; struct S s = { .a = 1, .a = 2 };",
        // 与本座无关的一族：数组声明 + 指针初始化 + 记录定义
        "int arr[2]; int *p = arr; struct S { int a; };",
    ];
    for src in clean {
        assert_eq!(mine(src), Vec::new(), "D883/D884: 这一形不该由本座答: {src}");
    }
}

#[test]
fn d883_d884_one_emitter_two_codes_and_the_fall_has_one_reader_per_arm() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 一枚码一处分配、一句一抄本（🔴 `D883` 与 🔴 `D884` 是同一座位的两句，各一枚码）
    assert_eq!(code_only.matches("\"E1162\"").count(), 1, "D883: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("\"array index in non-array initializer\"")
            .count(),
        1,
        "D883: 一句一抄本"
    );
    assert_eq!(code_only.matches("\"E1163\"").count(), 1, "D884: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("\"field name not in record or union initializer\"")
            .count(),
        1,
        "D884: 一句一抄本"
    );
    assert_eq!(
        code_only
            .matches("fn d879_emit_step_mismatch(&mut self, which: u8, sp: &Span)")
            .count(),
        1,
        "D883/D884: 发射位只许一处"
    );
    // 两位读者：名子那一臂落「整枚指定位的起手」，下标那一臂落「这一步自己的下标表达式」
    assert_eq!(
        code_only
            .matches("self.d879_emit_step_mismatch(1, top);")
            .count(),
        1,
        "D884: 起手那一枚读者只许一处"
    );
    assert_eq!(
        code_only
            .matches("self.d879_emit_step_mismatch(0, &at);")
            .count(),
        1,
        "D883: 下标那一枚读者只许一处"
    );
    // 起手 span 只退一格：`chain_start` 一位、`first_token` 一位，`chain_start` 只读 `first_token`
    assert_eq!(
        code_only
            .matches("fn d879_chain_start(designator: &Designator) -> Span {")
            .count(),
        1,
        "D883/D884: 起手 span 一位"
    );
    let chain = code_only
        .split("fn d879_chain_start(")
        .nth(1)
        .expect("D883/D884: 起手 span 一位")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert_eq!(
        count_source_tokens(chain, "let sp = Self::d879_first_token(designator);"),
        1,
        "D883/D884: 起手 span 只读一次首 token"
    );
    assert_eq!(
        count_source_tokens(chain, "Span { line: sp.line, col: sp.col.saturating_sub(1), ..sp }"),
        1,
        "D883/D884: 退格只做一次（早先在递归里退了两格 ⇒ 名子那一句全体偏左一格）"
    );
    assert_eq!(
        code_only
            .matches("let top = Self::d879_chain_start(designator);")
            .count(),
        1,
        "D883/D884: 起手 span 只由初值项算一次，链上的步不许各算各的"
    );
    // 走错之后那一格只由 `d879_fall` 算一处，三臂各读一次（名子非记录、缺成员、下标非数组）
    assert_eq!(
        code_only
            .matches("fn d879_fall(&mut self, start: &Type) -> D879Slot {")
            .count(),
        1,
        "D883/D884: 走错之后那一格只许一位算法"
    );
    assert_eq!(
        code_only.matches("self.d879_fall(&start)").count(),
        2,
        "D883/D884: 名子那一臂两问各读一次（非记录、缺成员）"
    );
    assert_eq!(code_only.matches("self.d879_fall(&other)").count(), 1, "D883: 下标那一臂读一次");
    // `Fall` 与 `Slot` 在读者那一格同走（少一枚臂 ⇒ 值那一侧哑）；记名共用一位
    assert_eq!(
        code_only
            .matches("D879Slot::Slot(next) | D879Slot::Fall(next) => {")
            .count(),
        1,
        "D883/D884: 值那一侧只许一枚读者"
    );
    assert_eq!(
        code_only.matches("D879Slot::Poison").count(),
        0,
        "D883/D884: 代罪那一格已换成按实测的第一枚成员（`Poison` 留着就是没人读的臂）"
    );
    assert_eq!(
        code_only
            .matches("fn d879_remember(&mut self, sp: &Span) -> bool {")
            .count(),
        1,
        "D879/D865/D883/D884: 记名去重只许一处"
    );
    assert_eq!(
        code_only.matches("self.d879_remember(").count(),
        2,
        "D883/D884: 两句共用发射位那一枚记名，缺成员那一句自己一枚 ⇒ 共两处"
    );
}

#[test]
fn d870_alignof_of_a_bare_expression_is_accepted_and_folds_the_value() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d870/forms_all.tsv`
    // 二十九形两档逐枚比过，`probe_op56zqvd.log`/`probe_x3knjgeb.log`）。判据是**括号之后是不是类型**，
    // 不是拼法：`__alignof__ q`／`_Alignof x`／`__alignof__ a[1]`／`__alignof__ s.a`／`__alignof__ *p`
    // ／`__alignof__ -x`／`__alignof__ 5` 一律收（实测 gcc 全 `rc=0` 落产物），修前本站每一形都
    // `expected '(' after _Alignof` 硬拒 ⇒ **过拒真程序**（本电池里 19 形是这一条红线）。
    // 值也要对：`_Static_assert` 那一族把折出来的常量钉死（`__alignof__ x == 4`、`__alignof__ c == 1`、
    // `__alignof__ d == 8`、`__alignof__ 5 == 4`、`__alignof__ a[1] == 4`），反面 `__alignof__ *p == 8`
    // 必须**断言失败**（`int` 的对齐是 4）⇒ 那一形钉的是「表达式真的被当表达式走了」。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "extern struct Q q; int f(void){ return __alignof__ q; }",
        "int f(void){ int x; return __alignof__ x; }",
        "int f(void){ int a[4]; return __alignof__ a[1]; }",
        "struct S { int a; }; int f(void){ struct S s; return __alignof__ s.a; }",
        "int f(void){ int *p; return __alignof__ *p; }",
        "int f(void){ int x; return __alignof__ -x; }",
        "int f(void){ int x; return __alignof__ x + 1; }",
        "int f(void){ return __alignof__ 5; }",
        "int f(void){ double d; return __alignof__ d; }",
        "int f(void){ int x; return _Alignof x; }",
        "int f(void){ int x; return alignof x; }",
        "int f(void){ int x; return __alignof__ +2; }",
        "extern int arr[]; int f(void){ return __alignof__ arr[0]; }",
        // 值：折出来的常量必须是那一格的对齐，`== 8` 那一枚要断言失败
        "int f(void){ int x; _Static_assert(__alignof__ x == 4, \"\"); return 0; }",
        "int f(void){ char c; _Static_assert(__alignof__ c == 1, \"\"); return 0; }",
        "int f(void){ double d; _Static_assert(__alignof__ d == 8, \"\"); return 0; }",
        "int f(void){ int x; _Static_assert(_Alignof x == 4, \"\"); return 0; }",
        "int f(void){ _Static_assert(__alignof__ 5 == 4, \"\"); return 0; }",
        "int f(void){ int a[4]; _Static_assert(__alignof__ a[1] == 4, \"\"); return 0; }",
        // 一元那一格：`__alignof__ x + 1` 是 `(__alignof__ x) + 1`（= 5），不是 `__alignof__ (x + 1)`（= 4）
        "int f(void){ int x; _Static_assert(__alignof__ x + 1 == 5, \"\"); return 0; }",
    ] {
        assert_eq!(
            read(src),
            Vec::new(),
            "D870: 不带括号的 `__alignof__` 被硬拒 = 过拒真程序: {src}"
        );
    }
    assert_eq!(
        read("int f(void){ int *p; _Static_assert(__alignof__ *p == 8, \"\"); return 0; }"),
        vec![(1u32, 22u32, "static assertion failed: \"\"".to_string())],
        "D870: 表达式臂没把 `*p` 折成 `int` 的对齐"
    );
}

#[test]
fn d870_the_bare_alignof_spelling_is_c23_only_while_the_other_two_are_mode_free() {
    // 现量的拼法分界（`.work_tmp/st_d870/`）：裸写的 `alignof` 在 `-std=gnu89`/`gnu99`/`gnu11`/`gnu17`
    // 四档 gcc 都不认（`‘alignof’ undeclared`、`rc=1`），只 `-std=gnu23` 认；`__alignof__` 与 `_Alignof`
    // 两拼**每一档**都认（`V1`/`W1` 两档同读）。⇒ 本臂按 `is_c23` 让 `alignof` 那一拼回旧路。
    let read = |src: &str, c23: bool| -> Vec<String> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: c23,
                c89_mode: !c23,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    for c23 in [true, false] {
        for src in [
            "int f(void){ int x; return __alignof__ x; }",
            "int f(void){ int x; return _Alignof x; }",
        ] {
            assert_eq!(read(src, c23), Vec::<String>::new(), "D870: 两拼不吃档位: {src} c23={c23}");
        }
    }
    assert_eq!(
        read("int f(void){ int x; return alignof x; }", true),
        Vec::<String>::new(),
        "D870: C23 的 `alignof` 要收"
    );
    assert_eq!(
        read("int f(void){ int x; return alignof x; }", false),
        vec!["expected '(' after _Alignof".to_string()],
        "D870: 非 C23 的裸 `alignof` 不许当关键字（gcc 在那里只认一枚未声明的标识符）"
    );
}

#[test]
fn d870_one_fold_two_arms_and_the_c23_gate_is_one_line() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 折位只有一座、两臂各读一次（括号里的表达式臂 + 不带括号那一臂）
    assert_eq!(
        code_only
            .matches("fn d870_fold_alignof_operand(&mut self, e: Expr, sp: Span) -> Expr {")
            .count(),
        1,
        "D870: 折位只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d870_fold_alignof_operand(e, sp)")
            .count(),
        2,
        "D870: 两臂共用同一座折位（少一枚 ⇒ 某一臂的对象属性对齐折不出来）"
    );
    let fold = code_only
        .split("fn d870_fold_alignof_operand(")
        .nth(1)
        .expect("D870: 折位一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert_eq!(
        count_source_tokens(fold, "Expr::AlignofExpr { e: Box::new(e), span: sp, }"),
        1,
        "D870: 表达式那一枚只许在折位里搭一处"
    );
    assert_eq!(
        code_only.matches("\"expected '(' after _Alignof\"").count(),
        1,
        "D870: 旧那句只留在 C23 那一枚让位上（一句一抄本）"
    );
    assert_eq!(
        code_only
            .matches("if d870_kw == \"alignof\" && !self.opts.is_c23 {")
            .count(),
        1,
        "D870: 拼法×档位的让位只许一处"
    );
    assert_eq!(
            count_source_tokens(
                &code_only,
                "self.d1018_complain = d1018_saved;\n                    Some(self.d870_fold_alignof_operand(e, sp))"
            ),
            1,
            "D870: 不带括号那一臂吃的是**一元表达式**（不是整枚表达式，`__alignof__ x + 1` 实测分成两截）"
        );
}

#[test]
fn d866_block_scope_array_written_without_a_bound_and_without_an_init_is_a_hard_error() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d866/forms_all.tsv`
    // 四十形两档逐枚比过，`probe_x8tnct_4.log`：40 形里 34 形两侧**一字不差**、零枚红线）。
    // 落点是**声明符自己的标识符**（`A8` 1:18、`A15` 1:19、`A20` 1:27、`B4` 1:20 嵌套块、
    // `B12` 1:44 记录元素、`B13` 1:18 带属性、`B20` 1:24 带限定符）；一枚声明符一句
    // （`B8` 两枚各一句、`B2`/`B3`/`B18` 里非数组或有初值的那一枚不问）；
    // `static` 换的是 🟢 `D712` 那一句 `storage size of ‘a’ isn’t known`（`A12`/`B16`）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        ("int f(void){ int a[]; }", &[(18, "array size missing in ‘a’")]),
        (
            "int f(void){ int a[]; int b[2]; a[0]=1; return b[0]; }",
            &[(18, "array size missing in ‘a’")],
        ),
        ("int f(int n){ int a[]; return n; }", &[(19, "array size missing in ‘a’")]),
        (
            "int f(void){ int a[]; typedef int T[]; return 0; }",
            &[(18, "array size missing in ‘a’")],
        ),
        ("void f(void){ int a[]; }", &[(19, "array size missing in ‘a’")]),
        (
            "int f(void){ register int a[]; return 0; }",
            &[(27, "array size missing in ‘a’")],
        ),
        (
            "int f(void){ int a[]; int b[] = { 1 }; return 0; }",
            &[(18, "array size missing in ‘a’")],
        ),
        ("int f(void){ int a[], b; return 0; }", &[(18, "array size missing in ‘a’")]),
        ("int f(void){ int a[2], b[]; return 0; }", &[(24, "array size missing in ‘b’")]),
        ("int f(void){ { int a[]; } return 0; }", &[(20, "array size missing in ‘a’")]),
        (
            "int f(void){ int a[]; int b[]; return 0; }",
            &[
                (18, "array size missing in ‘a’"),
                (27, "array size missing in ‘b’"),
            ],
        ),
        ("int f(void){ char s[]; return 0; }", &[(19, "array size missing in ‘s’")]),
        (
            "int f(void){ int a[3]; typeof(int[]) x; return 0; }",
            &[(38, "array size missing in ‘x’")],
        ),
        (
            "int f(void){ extern int a[]; int b[]; return 0; }",
            &[(34, "array size missing in ‘b’")],
        ),
        (
            "struct S { int x; }; int f(void){ struct S s[]; return 0; }",
            &[(44, "array size missing in ‘s’")],
        ),
        (
            "int f(void){ int a[] __attribute__((unused)); return 0; }",
            &[(18, "array size missing in ‘a’")],
        ),
        (
            "int main(void){ int arr[]; arr[0]=1; return 0; }",
            &[(21, "array size missing in ‘arr’")],
        ),
        ("int f(void){ int a[][2]; return 0; }", &[(18, "array size missing in ‘a’")]),
        (
            "int f(void){ int a[] = { 1 }, b[]; return 0; }",
            &[(31, "array size missing in ‘b’")],
        ),
        ("int f(void){ const int a[]; return 0; }", &[(24, "array size missing in ‘a’")]),
        // `static` 那一面换句子（复用 🟢 `D712` 的抄本与那座，本站不另立）
        ("int f(void){ static int a[]; }", &[(25, "storage size of ‘a’ isn’t known")]),
        (
            "int f(void){ static int a[][2]; return 0; }",
            &[(25, "storage size of ‘a’ isn’t known")],
        ),
    ];
    assert_eq!(cases.len(), 22, "D866: 两档同读的实测二十二形，一枚不许掉");
    for (src, want) in cases {
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(read(src), want_v, "D866: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d866_bounds_from_a_real_bound_an_init_extern_a_parameter_and_file_scope_stay_clean() {
    // 反面按整串**错误**钉（四十形里这十六形两侧零错误、同 `rc=0` 落产物）：
    // `int a[0]` 与 `[]` 折出来同形 ⇒ 只认**写下的空括号**那一枚旗，不然 GNU 的零长数组被硬拒；
    // `int (*p)[]` 的对象是指针 ⇒ 不问（`B5`）；形参衰减成指针 ⇒ 不问（`B7`）；
    // 文件作用域 `int a[];` 是试探定义那一族 ⇒ 只伴 ⚪ 的 `array ‘a’ assumed to have one element`（`A2`/`A19`/`B19`）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "int a[];",
        "int a[] = { 1, 2 };",
        "int f(void){ int a[] = { 1, 2 }; return a[1]; }",
        "extern int a[];",
        "int f(void){ extern int a[]; return 0; }",
        "void f(int a[]);",
        "typedef int T[];",
        "int a[]; int a[3];",
        "struct S { int a[]; };",
        "int g(void); int a[] = { 1 }; int f(void){ return a[0] + g(); }",
        "extern int a[] = { 1, 2 };",
        "int arr[]; int f(void){ return arr[0]; }",
        "int f(void){ int (*p)[]; return 0; }",
        "int f(void){ int a[] = {}; return 0; }",
        "void f(int a[]) { }",
        "int a[]; int f(void){ return a[0]; }",
    ] {
        assert_eq!(read(src), Vec::new(), "D866: 这一形不该由本座答: {src}");
    }
    // 零长数组那一面（gcc 收、本站收）：判据必须是「写下的那一枚」而不是形状
    assert_eq!(
        read("int f(void){ int a[0]; return 0; }"),
        Vec::new(),
        "D866: GNU 零长数组被硬拒 = 过拒真程序"
    );
}

#[test]
fn d866_one_seat_two_readers_and_the_static_face_reuses_the_existing_copy() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("\"E1164\"").count(), 1, "D866: 一枚码一处分配");
    assert_eq!(
        code_only.matches("array size missing in").count(),
        1,
        "D866: 一句一抄本（抄本只在 `d866_missing_bound_msg` 一处）"
    );
    assert_eq!(
        code_only.matches("fn d866_ask_missing_bound(").count(),
        1,
        "D866: 那一问只许一座"
    );
    assert_eq!(
            code_only.matches("self.d866_ask_missing_bound(").count(),
            2,
            "D866: 声明符的两臂各一笔（数组、普通）；括号声明符那一臂没有实测顾客（腿 L6 量过 ⇒ 不留空臂）"
        );
    // 判据的四条形必须逐字在同一格里（少一条 ⇒ 文件作用域/有初值/extern 那一族被硬拒）
    assert_eq!(
        code_only
            .matches("if name.is_empty() || !self.in_function || has_init || is_extern {")
            .count(),
        1,
        "D866: 四条让位逐字一处"
    );
    assert_eq!(
            code_only
                .matches("!self.array_suffix_written_unsized || !matches!(ty, Type::Array(_, ArraySize::Const(0)))")
                .count(),
            1,
            "D866: 只认**写下的空括号**（形状单认会把 GNU 的 `int a[0]` 硬拒）"
        );
    // `static` 那一面必须复用 🟢 `D712` 的发射位，不许再造一份句子
    assert_eq!(
        code_only
            .matches("        if is_static {\n            self.push_storage_size_diag(name, sp);")
            .count(),
        1,
        "D866: static 那一面走已有那座"
    );
    assert_eq!(
        code_only
            .matches("storage size of ‘{}’ isn’t known")
            .count(),
        1,
        "D712: 那一句的抄本仍只一处（本座只多一位读者）"
    );
    // 本座的读者必须在 `d861_record_written_unsized` 之前：那一格把旗取走即清
    let at_d866 = code_only
        .find("fn d866_ask_missing_bound(")
        .unwrap_or_default();
    assert!(at_d866 > 0, "D866: 本座在本文件里");
}

#[test]
fn d880_incomplete_parameter_in_a_definition_asks_gccs_sentence_at_the_declarator() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d880/probe_gnu23.log`
    // / `probe_gnu89.log`：六十三形两档逐枚比过，两档读数**无一枚不同**）。这一本钉
    // **参数那一臂**的二十四形：整串**错误**诊断一起钉（多一句、少一句、顺序错都算错），
    // 因此 `G15`/`G31` 那两形的「参数句 → 大小句」先后也被钉住（实测 `G15` 1:26 → 1:40）。
    // 落点：有名那一枚点在**形参自己的标识符**上（`G1` 1:26、`G6` 1:33、`G18` 1:32、`H19` 1:45），
    // 无名那一枚点在**形参起点**（`G5` 1:17、`H11` 1:18）⇒ 抄本同时少掉 ` (‘x’)` 那半截；
    // 编号按形参表里的**位序**、每枚函数各自从 1 起（`G20` 两枚都叫 parameter 1）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        (
            "struct S; int f(struct S s){ return 0; }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; int f(struct S s){ return 0; } void g(void){ }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; enum E; int f(struct S s, enum E e){ return 0; }",
            &[
                (34, "parameter 1 (‘s’) has incomplete type"),
                (44, "parameter 2 (‘e’) has incomplete type"),
            ],
        ),
        (
            // 无名形参：落点从标识符退到**形参起点**，抄本同时退掉名字那一截（腿 L5 量的
            // 就是这一枚的落点——把 `Param.span` 改回「当前 token」时 1:17 → 1:25）
            "struct S; int f(struct S){ return 0; }",
            &[(17, "parameter 1 has incomplete type")],
        ),
        (
            // 位序（腿 L6）：`int n` 占第 1 位，不完整那一枚是 parameter 2
            "struct S; int f(int n, struct S s){ return 0; }",
            &[(33, "parameter 2 (‘s’) has incomplete type")],
        ),
        (
            "union U; int f(union U u){ return 0; }",
            &[(24, "parameter 1 (‘u’) has incomplete type")],
        ),
        (
            "enum E; int f(enum E e){ return 0; }",
            &[(22, "parameter 1 (‘e’) has incomplete type")],
        ),
        (
            // typedef 名要吃**它背后的 tag**（`incomplete_tag_type` 的 typedef 臂）
            "typedef struct S S_t; int f(S_t s){ return 0; }",
            &[(33, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            // 两句的先后（实测 `G15`）：参数句在体之前，故 1:26 早于 1:40 的「大小句」
            "struct S; int f(struct S s) { struct T t; return 0; }",
            &[
                (26, "parameter 1 (‘s’) has incomplete type"),
                (40, "storage size of ‘t’ isn’t known"),
            ],
        ),
        (
            "struct S; int f(const struct S s){ return 0; }",
            &[(32, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; int f(struct S s){ return 0; } int f2(struct S t){ return 0; }",
            &[
                (26, "parameter 1 (‘s’) has incomplete type"),
                (58, "parameter 1 (‘t’) has incomplete type"),
            ],
        ),
        (
            "struct S; typedef struct S S; int f(S s, S t){ return 0; }",
            &[
                (39, "parameter 1 (‘s’) has incomplete type"),
                (44, "parameter 2 (‘t’) has incomplete type"),
            ],
        ),
        (
            "struct S; _Static_assert(1,\"x\"); int f(struct S s){ return 0; }",
            &[(49, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            // 形参表里混一枚无名**完整**形参：只问不完整的那一位，编号不许跳
            "struct S; int f(struct S s, int){ return 0; }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; int f(struct S s){ struct S y; return 0; }",
            &[
                (26, "parameter 1 (‘s’) has incomplete type"),
                (39, "storage size of ‘y’ isn’t known"),
            ],
        ),
        (
            // tag 在**本 TU 之后**才定义，定义体仍按「当时不完整」答（实测 `H7` 1:26）
            "struct S; int f(struct S s){ return 0; } struct S { int a; };",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; typedef struct S S_t; int f(S_t s){ return 0; }",
            &[(43, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "struct S; int f(struct S s, struct S t){ return 0; }",
            &[
                (26, "parameter 1 (‘s’) has incomplete type"),
                (38, "parameter 2 (‘t’) has incomplete type"),
            ],
        ),
        ("struct S; void f(struct S) {}", &[(18, "parameter 1 has incomplete type")]),
        (
            "struct S; int f(struct S s) { struct S *p = &s; return 0; }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            "enum E; int f(enum E e){ return 0; }",
            &[(22, "parameter 1 (‘e’) has incomplete type")],
        ),
        (
            // 三位里的第 3 位（第 2 位 `int t` 完整 ⇒ 不许各问一句，也不许报成 parameter 2）
            "struct S; int f(struct S s, int t, struct S u){ return 0; }",
            &[
                (26, "parameter 1 (‘s’) has incomplete type"),
                (45, "parameter 3 (‘u’) has incomplete type"),
            ],
        ),
        (
            "struct S; int f(struct S s){ return (int)&s; }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
        (
            // 变参表：`...` 不占编号，位序仍按有名/无名形参数
            "struct S; int f(struct S s, ...){ return 0; }",
            &[(26, "parameter 1 (‘s’) has incomplete type")],
        ),
    ];
    assert_eq!(cases.len(), 24, "D880: 参数那一臂实测二十四形，一枚不许掉");
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D880: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d885_incomplete_array_element_of_a_parameter_is_asked_before_the_decay() {
    // 同座的**另一判据**（故另一本尺）：形参写下的数组，其元素吃不完整类型 ⇒ gcc 交的是
    // 🟢 `D685` 那句 `array type has incomplete element type ‘…’`，而这一问**原型也问**
    // （实测 `H2`/`H21`/`H34` 三枚只声明的形，`rc=1` 不落产物）。座位因此不能与参数那一臂
    // 同位——那一臂看 `defines`，这一臂不看。第二格：必须在 `Type::Array → Type::Ptr`
    // **退化之前**问，退化后 `struct S a[2]` 与 `struct S *a` 同形、再也分不出（腿 L4）。
    // 落点：有名点标识符（`G8` 1:26、`H15` 1:33），无名点**第一枚 `[`**（`H26` 1:26、
    // `H27` 1:27、`H28` 1:33、`H36` 1:27——这四形的列本站还差一格，另登 ⚪ `D887`）。
    // **一枚声明符只一句**（`H5`/`H37` 两维、`H39` 三维、`H41` 匿名都只一句）⇒ 退化位答过的，
    // 本座的元素那一臂让位；藏在指针后面的那一层（`G30`/`H21`/`H30`/`H38`）只有本座答得到。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, &str)])] = &[
        (
            "struct S; int f(struct S s[2]){ return 0; }",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S (*p)[2]){ return 0; }",
            &[(28, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S a[]){ return 0; }",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            // 只有原型：这一问照问（与参数那一臂的分界，腿 L3 量的正是这一形）
            "struct S; int f(struct S a[]);",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "union U; int f(union U a[2]){return 0;}",
            &[(24, "array type has incomplete element type ‘union U’")],
        ),
        (
            // VLA 边界那一侧同样先问元素（`H15`）
            "struct S; int f(int n, struct S a[n]){return 0;}",
            &[(33, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S a[3]){}",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S (*p)[2]);",
            &[(28, "array type has incomplete element type ‘struct S’")],
        ),
        (
            // 两枚函数各问一句，逐枚各一句（🟢 `D709` 那一条「不许被去重并掉」在这里也钉住）
            "struct S; int f(struct S a[2]){ return 0; } int g(struct S b[]){ return 0; }",
            &[
                (26, "array type has incomplete element type ‘struct S’"),
                (60, "array type has incomplete element type ‘struct S’"),
            ],
        ),
        (
            "struct S; int f(struct S (*p)[2]){}",
            &[(28, "array type has incomplete element type ‘struct S’")],
        ),
        (
            // 嵌套函数指针形参里的数组：递归进 `parse_params_inner` ⇒ 同一臂问得到
            "struct S; int f(void (*g)(struct S a[2])){ return 0; }",
            &[(36, "array type has incomplete element type ‘struct S’")],
        ),
        (
            // typedef 的 declarator 里也一样问
            "struct S; typedef void (*T)(struct S a[]); T v; int h(void){ return 0; }",
            &[(38, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S a[2], struct S b[3]){ return 0; }",
            &[
                (26, "array type has incomplete element type ‘struct S’"),
                (41, "array type has incomplete element type ‘struct S’"),
            ],
        ),
        (
            "struct S; void f(struct S a[]);",
            &[(27, "array type has incomplete element type ‘struct S’")],
        ),
        // ==== 一枚声明符只一句（`H5`/`H37`/`H39`/`H41`：多维 ⇒ 退化位答过、本座让位；
        //       `H38`：数组藏在指针后面 ⇒ 只有本座答得到；实测两档同读）====
        (
            "struct S; int f(struct S a[2][3]){ return 0; }",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S (*p)[2][3]){ return 0; }",
            &[(28, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(struct S a[2][3][4]){ return 0; }",
            &[(26, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "struct S; int f(void (*g)(struct S a[2][3])){ return 0; }",
            &[(36, "array type has incomplete element type ‘struct S’")],
        ),
        (
            "union U; int f(union U a[2][3]){ return 0; }",
            &[(24, "array type has incomplete element type ‘union U’")],
        ),
        (
            // 形参一枚 + 体内对象一枚 ⇒ 两枚声明符各一句（🟢 `D709` 那条「逐枚各一句」在这里也钉住）
            "struct S; int f(struct S a[]){ struct S b[2]; return 0; }",
            &[
                (26, "array type has incomplete element type ‘struct S’"),
                (41, "array type has incomplete element type ‘struct S’"),
            ],
        ),
        (
            // 形参表里混一枚无名标量形参：只问数组那一枚
            "struct S; void f(struct S a[2], int);",
            &[(27, "array type has incomplete element type ‘struct S’")],
        ),
    ];
    assert_eq!(
        cases.len(),
        21,
        "D885: 元素那一臂实测二十一形（含多维/指针后那一族），一枚不许掉"
    );
    for (src, want) in cases {
        let got = read(src);
        let want_v: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(c, m)| (1u32, *c, m.to_string()))
            .collect();
        assert_eq!(got, want_v, "D885: 这一形的整串错误诊断不对: {src}");
    }
}

#[test]
fn d880_prototype_nested_and_complete_parameters_do_not_ask_this_question() {
    // 反面（过拒那一侧，全部实测 `rc=0` 落产物）：本站只许**零枚错误**。
    // `H16`/`G19`/`G10`/`G24` 四形 gcc 还交一句 `declared inside parameter list` 的
    // **warning**（本站还没交 ⇒ ⚪ `D886`），那一截不在本本尺内（`read` 只收错误）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let clean: &[&str] = &[
        // 原型那一臂不问（腿 L2 把 `defines` 改成恒真时，这一族当场变成假收→硬拒）
        "struct S; void f(struct S s);",
        "struct S; int f(struct S s); int g(void){ return 0; }",
        "struct S; int f(struct S s);",
        // tag 第一次出现在形参表里、函数体在这一枚之后：gcc 只 warning，不拒
        "void f(struct S); struct S { int a; };",
        "int f(struct { int a; } x){ return 0; }",
        "int f(int a, struct { int b; } c){ return 0; }",
        // 嵌套 declarator 里的形参（那是**内层函数**的原型，不是本函数的定义）
        "struct S; int f(void (*g)(struct S s)){ return 0; }",
        "struct S; int f(struct S (*g)(void)){ return 0; }",
        // 类型完整 / 指针形参 / 标量数组形参
        "struct S { int a; }; int f(struct S s){ return 0; }",
        "struct Q; struct Q { int a; }; int f(struct Q q){ return 0; }",
        "struct S; int f(struct S *s){ return 0; }",
        "int f(int a[]){ return 0; }",
        "int f(int a[2][3]){ return 0; }",
        // typedef 出来的数组形参，其元素类型**完整** ⇒ 元素那一问不许问（实测 `H45` `rc=0` 落产物）
        "typedef struct S S_t; struct S { int x; }; int f(S_t a[2]){ return 0; }",
    ];
    for src in clean {
        assert_eq!(read(src), vec![], "D880: 过拒——这一形 gcc 收、本站却硬拒: {src}");
    }
}

#[test]
fn d880_one_seat_one_code_and_one_copy_of_each_sentence() {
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
        code_only.matches("fn d880_ask_incomplete_params(").count(),
        1,
        "D880: 那一问只许一座"
    );
    assert_eq!(
            code_only
                .matches("self.d880_ask_incomplete_params(&params, d838_defines);")
                .count(),
            1,
            "D880: 只许一枚读者，且必须递 🟢 D838 的既有 `defines` 事实（另造一枚旗就没人守原型那一侧）"
        );
    assert_eq!(code_only.matches("\"E1161\"").count(), 1, "D880: 一枚码一处分配");
    // 两截抄本：有名 / 无名各一枚，各只一抄本（腿 L7 把无名那一截并成有名那一句 ⇒ 计数不动、
    // 但 `G5`/`H11` 当场从「同句同列」退回「差一句」）
    assert_eq!(
        code_only
            .matches("parameter {} (‘{}’) has incomplete type")
            .count(),
        1,
        "D880: 有名那一截只许一抄本"
    );
    assert_eq!(
        code_only
            .matches("parameter {} has incomplete type")
            .count(),
        1,
        "D880: 无名那一截只许一抄本"
    );
    // `defines` 那一枚闸必须**逐字**在前（腿 L2/L3 分别把它折成恒假/恒真，计数都不动）
    assert_eq!(
        code_only
            .matches("            if !defines || self.incomplete_tag_type(&p.ty).is_none() {")
            .count(),
        1,
        "D880: 「只有定义才问」那一格必须是闸，只许一处"
    );
    // 元素那一臂：必须在退化**之前**、且落在 `parse_params_inner` 的数组后缀环之后（腿 L4）
    assert_eq!(
            code_only
                .matches(
                    "            if matches!(&ty, Type::Array(..)) {\n                if let Some(tag) = self.incomplete_array_element(&ty) {"
                )
                .count(),
            1,
            "D885: 元素那一臂必须是退化前那一格，只许一处"
        );
    // 落点那一格：有名→标识符、无名→形参起点（腿 L5 把 `p.span` 换回当前 token 时列会漂）
    assert_eq!(
            code_only
                .matches(
                    "            let at = match &p.name {\n                Some(n) => n.span.clone(),\n                None => p.span.clone(),"
                )
                .count(),
            1,
            "D880: 落点那一格必须逐字如此，只许一处"
        );
    // 「一枚声明符只一句」那一格：退化位**记名**一处、本座**让位**一处（实测腿 L8 把让位那一枚
    // 折成恒不让 ⇒ 多维那一族当场多交一句，`H5`/`H37`/`H39`/`H41` 四形从两档同读退回 DIFF-sent）
    assert_eq!(
        count_source_tokens(
            &code_only,
            "self.d885_element_asked.push((param_span.line, param_span.col));"
        ),
        1,
        "D885: 退化位的记名处只许一处"
    );
    assert_eq!(
        count_source_tokens(
            &code_only,
            "if !self.d885_element_asked.contains(&(p.span.line, p.span.col)) {"
        ),
        1,
        "D885: 本座的让位那一格必须是条件、只许一处"
    );
    assert_eq!(
        code_only
            .matches("d885_element_asked: Vec<(u32, u32)>,")
            .count(),
        1,
        "D885: 名册一处声明"
    );
    assert_eq!(
        code_only.matches("d885_element_asked: Vec::new(),").count(),
        1,
        "D885: 名册一处初始化"
    );
}

#[test]
fn d862_one_seat_one_code_and_the_generic_boundary_is_a_split_not_a_flag() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("\"E1159\"").count(), 1, "D862: 一枚码一处分配");
    assert_eq!(
        code_only.matches("expected expression before ‘{}’").count(),
        1,
        "D862: 一句一抄本"
    );
    // 发射位就在值位那一名自己（本站唯一读者是 `parse_primary` 的 Ident 那一臂）
    assert_eq!(
        code_only
            .matches("self.typedefs.contains_key(t.as_str())")
            .count(),
        1,
        "D862: 值位那一臂是本站唯一读者"
    );
    // 🟢 `D877` 把这一位从「一枚旗豁免」改成了 `_Generic` 那一臂的类型/表达式**分流** ⇒
    // 那枚旗必须整枚撤掉（实测控制位走表达式臂时 typedef 名照问，界不在豁免上而在分流上）。
    assert_eq!(
        code_only.matches("d862_generic_control").count(),
        0,
        "D862: 那一枚旗已随 🟢 D877 撤掉，不留向后兼容的旗"
    );
}

#[test]
fn d861_sizeof_and_alignof_ask_incomplete_types_like_the_host_gcc() {
    let size = |n: &str| format!("invalid application of ‘sizeof’ to incomplete type ‘{}’", n);
    let align =
        |n: &str| format!("invalid application of ‘__alignof__’ to incomplete type ‘{}’", n);
    let read = |src: &str| {
        let (_, ds) = super::parse(src.as_bytes(), "d861.c");
        ds.iter()
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Warning => "warning",
                    crate::diagnostics::Severity::Note => "note",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .filter(|(_, _, _, m)| {
                m.contains("incomplete type") || m.contains("incomplete element type")
            })
            .collect::<Vec<_>>()
    };
    let want = |v: &[(&str, u32, u32, String)]| -> Vec<(String, u32, u32, String)> {
        v.iter()
            .map(|(k, l, c, m)| (k.to_string(), *l, *c, m.clone()))
            .collect()
    };
    let cases: &[(&str, &[(&str, u32, u32, String)])] = &[
        // ① tag 只有声明没有定义（落点 = 类型的第一枚 token，实测宿主 gcc 15.3.0 逐字同）。
        ("int v = sizeof (struct Q);", &[("error", 1, 17, size("struct Q"))]),
        (
            "struct S; int f(void){ return sizeof(struct S); }",
            &[("error", 1, 38, size("struct S"))],
        ),
        (
            "int f(void){ return sizeof (struct Q); }",
            &[("error", 1, 29, size("struct Q"))],
        ),
        (
            "union U; unsigned long f(void){ return sizeof (union U); }",
            &[("error", 1, 48, size("union U"))],
        ),
        (
            "enum E; unsigned long f(void){ return sizeof (enum E); }",
            &[("error", 1, 47, size("enum E"))],
        ),
        // ② 写成 typedef 名 ⇒ 点**那一名**，不点折出来的 tag（实测 S6/S25）。
        (
            "typedef struct T T; int f(void){ return sizeof(T); }",
            &[("error", 1, 48, size("T"))],
        ),
        (
            "struct Q; typedef struct Q Q; int f(void){ return sizeof (Q); }",
            &[("error", 1, 59, size("Q"))],
        ),
        // ③ 空括号 `[]` 那一面：`[]` 与 GNU 的 `[0]` 折出来同形 ⇒ 只能按写下的记。
        ("int f(void){ return sizeof (int[]); }", &[("error", 1, 29, size("int[]"))]),
        (
            "extern int arr[]; int f(void){ return sizeof arr; }",
            &[("error", 1, 46, size("int[]"))],
        ),
        (
            "extern unsigned long arr[]; unsigned f(void){ return sizeof arr; }",
            &[("error", 1, 61, size("long unsigned int[]"))],
        ),
        (
            "extern int *a[]; int f(void){ return sizeof a; }",
            &[("error", 1, 45, size("int *[]"))],
        ),
        (
            "extern int arr[][3]; int f(void){ return sizeof arr; }",
            &[("error", 1, 49, size("int[][3]"))],
        ),
        // ④ 位置：文件作用域的边界位、以及「后面补上定义」都不改答案（实测 S7/S18）。
        ("int arr[sizeof (struct Q)];", &[("error", 1, 17, size("struct Q"))]),
        (
            "struct Q; int f(void){ return sizeof (struct Q); } struct Q { int a; };",
            &[("error", 1, 39, size("struct Q"))],
        ),
        // ⑤ 逐枚各一句（实测 S29：同一函数两枚 `sizeof` ⇒ 两句、两个落点）。
        (
            "int f(void){ return sizeof (struct Q) + sizeof (struct R); }",
            &[
                ("error", 1, 29, size("struct Q")),
                ("error", 1, 49, size("struct R")),
            ],
        ),
        // ⑥ 表达式臂：落点是操作数的第一枚 token，点名按**类型**（实测 S16/S27/T13）。
        (
            "int f(void){ struct Q *p; return sizeof *p; }",
            &[("error", 1, 41, size("struct Q"))],
        ),
        (
            "extern struct Q q; int f(void){ return sizeof q; }",
            &[("error", 1, 47, size("struct Q"))],
        ),
        // ⑦ `__alignof__`：只有写在括号里的那一枚类型要问，词换成 `__alignof__`（实测 S17/V9）。
        (
            "int f(void){ return _Alignof (struct Q); }",
            &[("error", 1, 31, align("struct Q"))],
        ),
        ("int f(void){ return _Alignof (int[]); }", &[("error", 1, 31, align("int[]"))]),
        // ⑧ 元素那一问先答、答完就回（实测 S24 gcc 只交那一句）。本站落点比 gcc 少 9 列
        // （gcc 指数组那一枚 `[`、本站指类型起点）⇒ 句子/种类/`rc`/产物同，位置差记在台账。
        (
            "int f(void){ return sizeof (struct Q [2]); }",
            &[(
                "error",
                1,
                29,
                String::from("array type has incomplete element type ‘struct Q’"),
            )],
        ),
    ];
    assert!(cases.len() >= 18, "D861: 本不许空转（{} 枚）", cases.len());
    for (src, w) in cases {
        assert_eq!(read(src), want(w), "D861: 那一句不对: {src}");
    }
    // 豁免面（实测 gcc 全收 `rc=0` 落产物）⇒ 本座一枚不许多问。
    let clean: &[&str] = &[
        "struct Q { int a; }; int f(void){ return sizeof (struct Q); }",
        "int f(void){ static int x[0]; return sizeof x; }",
        "int f(void){ return sizeof (int[0]); }",
        "int f(void){ return sizeof (void); }",
        "int f(int a[]){ return sizeof a; }",
        "extern int arr[]; int arr[10]; int f(void){ return sizeof arr; }",
        "int f(void){ int a[] = {1,2}; return sizeof a; }",
        "extern struct Q q; int f(void){ return _Alignof (q); }",
        "extern int arr[]; int f(void){ return _Alignof (arr); }",
        "struct S { int a[]; }; int f(void){ return sizeof (struct S); }",
        "int f(void){ return sizeof (struct Q *); }",
        "void f(void); int g(void){ return sizeof f; }",
        "struct Q { int a; }; int f(void){ struct Q q; return sizeof q; }",
        "extern struct Q *qa[2]; int f(void){ return sizeof qa; }",
    ];
    for src in clean {
        assert_eq!(read(src), Vec::<(String, u32, u32, String)>::new(), "D861: 过拒真程序: {src}");
    }
    // 复合字面量那一臂不归本座（实测 S26 gcc 交的是另一族句子 ⇒ 归 🔴 `D868`）。
    let lit = "int f(void){ return sizeof (struct Q){1}; }";
    assert!(
        !read(lit)
            .iter()
            .any(|(_, _, _, m)| m.contains("invalid application")),
        "D861: 复合字面量的那一问不归本座: {lit}"
    );
}

#[test]
fn d861_one_seat_one_code_and_the_written_flag_recorded_everywhere() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn d861_ask_size(").count(), 1, "D861: 发射位只许一座");
    assert_eq!(code_only.matches("\"E1158\"").count(), 1, "D861: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("invalid application of ‘{}’ to incomplete type")
            .count(),
        1,
        "D861: 一句一抄本（两面只差 `op` 那一枚词）"
    );
    // 读者：类型操作数两臂（sizeof + `_Alignof`）＋表达式臂一枚
    assert_eq!(
        code_only.matches("self.d861_ask_type_operand(").count(),
        2,
        "D861: `sizeof (T)` 与 `_Alignof (T)` 各一臂"
    );
    assert_eq!(
        code_only.matches("self.d861_ask_size(").count(),
        2,
        "D861: 类型臂 delegate + 表达式臂直问"
    );
    assert_eq!(
        code_only.matches("\"__alignof__\",").count(),
        1,
        "D861: 只有 `_Alignof` 的**类型**臂递这个词（表达式臂实测 gcc 不问 ⇒ 不许多一处）"
    );
    // 名册：三臂 + typedef 一座读者；记号在每一圈空括号那一支都落（从前只落两圈 ⇒ 变量/typedef 那十几圈从来没记）
    assert_eq!(
        code_only
            .matches("self.d861_record_written_unsized(")
            .count(),
        4,
        "D861: 对象三臂各一笔 + typedef 一笔（形参不进名册）"
    );
    assert_eq!(
        code_only
            .matches("self.d861_written_unsized_size()")
            .count(),
        14,
        "D861: 写下过 `[]` 的那十几圈各记一笔"
    );
    assert_eq!(
        code_only
            .matches("self.array_suffix_written_unsized = true;")
            .count(),
        3,
        "D861: 记号的三处住处（本座 + `parse_array_suffix` + 字段那一圈）"
    );
}

#[test]
fn d828_one_seat_two_readers_and_the_note_copy_once() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn d828_ask(").count(), 1, "D828: 发射位只许一座");
    assert_eq!(code_only.matches("\"E1156\"").count(), 1, "D828: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("each undeclared identifier is reported only once")
            .count(),
        1,
        "D828: 那枚伴句的抄本只许一份"
    );
    assert_eq!(
        code_only.matches("self.d828_declared(").count(),
        2,
        "D828: 名册只许两位读者（本枚的闸 + 🟢 D805 的隐式声明闸），别各算一遍"
    );
    assert_eq!(
        code_only.matches("self.d828_ask(").count(),
        1,
        "D828: 值位只有一个消费点（parse_primary 的 Ident 那一臂）"
    );
    assert_eq!(
        code_only.matches("self.locals.contains_key(name)").count(),
        1,
        "D828: 「声明过没有」那一问只有一座"
    );
}

#[test]
fn d877_a_type_in_the_generic_control_slot_asks_the_missing_comma_at_the_type_tail() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d877/{forms,forms2,
    // forms3,forms4}.tsv` 七十七形两档逐枚比过）。判据：`_Generic` 的**控制位**按「类型或表达式」解析，
    // 一枚类型读完**必须紧跟 `,`** ⇒ 少那一枚就硬拒，落点在**类型尾端紧挨着的那一格**（隔着几枚空格
    // 往左退几格：`forms3.tsv` `C1`-`C4`/`C6`/`C7` 实测；tab 那一形按制表位展开 ⇒ ⚪ `D895`）。
    // 修前读数（同一把尺）：`forms` + `forms2` 两电池 **23 形红线** = 11 形**假收非法程序 + 落产物**
    // （`_Generic(T + 0, …)` 那一族）+ 12 形**过拒真程序**（`_Generic(int, …)`／`_Generic(struct S, …)`
    // 那一族）。修后本电池只剩 ⚪ 差文五形（`B4`/`B5` 那一问归 🔴 `D894`、`B26`/`D6` 的 declarator
    // 句、`B23` 的 recovery 串、`C5` 的 tab ⇒ ⚪ `D895`）。
    let read = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let seat = |src: &str| -> Vec<(u32, u32, String)> {
        read(src)
            .into_iter()
            .filter(|(_, _, m)| m.starts_with("expected ‘,’"))
            .collect()
    };
    for (src, want) in [
            ("typedef int T; int f(void){ return _Generic(T + 0, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T * 2, int: 1, default: 2); }", &[(1u32, 48u32, "expected ‘,’ before numeric constant")]),
            ("typedef int T; int f(void){ return _Generic(T = 1, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘=’ token")]),
            ("typedef int T; typedef int U; int f(void){ return _Generic(T U, int: 1, default: 2); }", &[(1u32, 61u32, "expected ‘,’ before ‘U’")]),
            ("typedef int T; int f(void){ return _Generic(T ? 1 : 2, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘?’ token")]),
            ("typedef int T; int f(void){ return _Generic(T == 1, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘==’ token")]),
            ("typedef struct S { int a; } S; int f(void){ return _Generic(S .a, int: 1, default: 2); }", &[(1u32, 62u32, "expected ‘,’ before ‘.’ token")]),
            ("typedef int T; int f(void){ return _Generic(T); }", &[(1u32, 46u32, "expected ‘,’ before ‘)’ token")]),
            ("typedef int T; int f(void){ return _Generic(T + 0 * 1, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T \"abc\", int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before string constant")]),
            ("typedef int T; int f(void){ return _Generic(T 'x', int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before 'x'")]),
            ("typedef int T; int f(void){ return _Generic(T 1.5, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before numeric constant")]),
            ("typedef int T; int f(void){ return _Generic(T int, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘int’")]),
            ("typedef int T; int f(void){ return _Generic(T struct S, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘struct’")]),
            ("typedef int T; int f(void){ int x; return _Generic(T &x, int: 1, default: 2); }", &[(1u32, 53u32, "expected ‘,’ before ‘&’ token")]),
            ("typedef int T; int f(void){ int x; return _Generic(T | x, int: 1, default: 2); }", &[(1u32, 53u32, "expected ‘,’ before ‘|’ token")]),
            ("typedef int T; int f(void){ return _Generic(T : 1, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘:’ token")]),
            ("typedef int T; int f(void){ return _Generic(T ..., int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘...’ token")]),
            ("typedef int T; int f(void){ return _Generic(T a, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘a’")]),
            ("typedef int T; int f(void){ return _Generic(T + +, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T 5, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before numeric constant")]),
            ("typedef int T; int f(void){ return _Generic(T }, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘}’ token")]),
            ("typedef int T; int f(void){ return _Generic(T ; , int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘;’ token")]),
            ("typedef int T; int f(void){ return _Generic(T !, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘!’ token")]),
            ("typedef int T; int f(void){ return _Generic(T(1), int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘(’ token")]),
            ("typedef int T; int f(void){ return _Generic(T+0, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T  + 0, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T +0, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T ); }", &[(1u32, 46u32, "expected ‘,’ before ‘)’ token")]),
            ("typedef int T; int f(void){ return _Generic(T	+ 0, int: 1, default: 2); }", &[(1u32, 47u32, "expected ‘,’ before ‘+’ token")]),
            ("typedef int T; int f(void){ return _Generic(T   a, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘a’")]),
            ("typedef int T; int f(void){ return _Generic(unsigned  int  x, int: 1, default: 2); }", &[(1u32, 58u32, "expected ‘,’ before ‘x’")]),
            ("typedef int T; int f(void){ return _Generic(T ", &[(1u32, 46u32, "expected ‘,’ at end of input")]),
            ("typedef int T; int f(void){ return _Generic(T sizeof, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘sizeof’")]),
            ("typedef int T; int f(void){ return _Generic(T return 1, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘return’")]),
            ("typedef int T; int f(void){ return _Generic(T(3), int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘(’ token")]),
            ("typedef int T; int f(void){ return _Generic(T   +   0, int: 1, default: 2); }", &[(1u32, 46u32, "expected ‘,’ before ‘+’ token")]),
        ] {
            let want: Vec<(u32, u32, String)> =
                want.iter().map(|(l, c, m)| (*l, *c, m.to_string())).collect();
            let got = seat(src);
            assert_eq!(got.len(), 1, "D877: 一枚 `_Generic` 只一句: {src}");
            assert_eq!(got, want, "D877: {src}");
        }
    // 反面对照：控制位**是**类型（typedef 名、关键字类型、tag、带 `*`/`[]`/参数表的抽象声明符）
    // 且后面紧跟 `,` ⇒ 一句都不许多（过拒那一面 37 形逐枚钉过）
    for src in [
        "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }",
        "typedef int T; int f(void){ int x = 1; return _Generic(x + 1, int: 1, default: 2); }",
        "int f(void){ return _Generic(1 + 2, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T[2], int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic((T){0}, int: 1, default: 2); }",
        "typedef int T; int f(void){ int T = 1; return _Generic(T + 1, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T, T: 1); }",
        "int f(void){ return _Generic(int, int: 1, default: 2); }",
        "struct S; int f(void){ return _Generic(struct S, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T(), int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }",
        "typedef struct S { int a; } S; int f(void){ return _Generic(S, S: 1, default: 2); }",
        "typedef int T; int v = _Generic(T, int: 1, default: 2);",
        "int f(void){ int x; return _Generic(x, int: 1, default: 2); }",
        "typedef int T[3]; int f(void){ return _Generic(T, int *: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2) + 1; }",
        "typedef int T; int f(void){ int a[2]; return _Generic(a, int *: 1, default: 2); }",
        "int f(void){ return _Generic(unsigned, int: 1, default: 2); }",
        "int f(void){ return _Generic(unsigned char, int: 1, default: 2); }",
        "int f(void){ return _Generic(long, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(const T, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T *, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T **, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T [2], int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T (*)(void), int: 1, default: 2); }",
        "int f(void){ return _Generic(void, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic((T) + 0, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T[2][3], int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T * *, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T(void), int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T(int), int: 1, default: 2); }",
        "typedef int T; int f(void){ int T = 1; return _Generic(T + 1, int: 1, default: 2); }",
        "typedef int T; int g(int T){ return _Generic(T + 1, int: 1, default: 2); }",
        "typedef int T; int v = _Generic(T * , int: 1, default: 2);",
        "typedef int T; int f(void){ return _Generic(const T * , int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(T[2], int: 1, default: 2); }",
        "int f(void){ return _Generic(struct { int a; }, int: 1, default: 2); }",
    ] {
        assert!(read(src).is_empty(), "D877: 本座不许多句: {src}");
    }
}

#[test]
fn d877_the_expression_arm_of_the_control_slot_still_asks_the_typedef_at_a_value_position() {
    // 🟢 `D862` 那一枚「控制位里 typedef 名合法」的旗整枚撤掉：实测 gcc 的界是**这一位走没走类型臂**，
    // 不是「控制位豁免」。控制位走表达式臂时，typedef 名照旧交 🟢 `D862` 那一句、列逐枚同
    // （`A14` `sizeof T` 1:52、`A21` `-T` 1:46、`D12` `0 ? T : 1` 1:49）。
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for (src, want) in [
        (
            "typedef int T; int f(void){ return _Generic(sizeof T, int: 1, default: 2); }",
            ("E1159", 1u32, 52u32, "expected expression before ‘T’"),
        ),
        (
            "typedef int T; int f(void){ return _Generic(-T, int: 1, default: 2); }",
            ("E1159", 1u32, 46u32, "expected expression before ‘T’"),
        ),
        (
            "typedef int T; int f(void){ return _Generic(0 ? T : 1, int: 1, default: 2); }",
            ("E1159", 1u32, 49u32, "expected expression before ‘T’"),
        ),
    ] {
        let want = vec![(want.0.to_string(), want.1, want.2, want.3.to_string())];
        assert_eq!(read(src), want, "D877: 表达式臂那一问: {src}");
    }
}

#[test]
fn d877_one_seat_one_code_and_the_shared_token_descriptor_has_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("\"E1165\"").count(), 1, "D877: 一枚新码只许一处分配");
    assert_eq!(code_only.matches("\"expected ‘,’\"").count(), 1, "D877: 那一问的主干只许一份");
    assert_eq!(
        code_only
            .matches("Self::gcc_expected_msg(\"expected ‘,’\"")
            .count(),
        1,
        "D877: 措辞走 🟢 D698 那座共享的助手，不另立第二份"
    );
    assert_eq!(
        code_only
            .matches("fn d877_ask_comma_after_type(&mut self) {")
            .count(),
        1,
        "D877: 一座发射位"
    );
    assert_eq!(
        code_only
            .matches("self.d877_control_is_type_slot()")
            .count(),
        1,
        "D877: 分流只一位读"
    );
    assert_eq!(
        code_only
            .matches("self.d877_parens_are_declarator()")
            .count(),
        1,
        "D877: 抽象声明符那一问只一位读"
    );
    assert_eq!(
        code_only
            .matches("self.d877_skip_to_paren_close(0)")
            .count(),
        1,
        "D877: 声明符那一组吃一次"
    );
    assert_eq!(
        code_only
            .matches("self.d877_skip_to_paren_close(1)")
            .count(),
        1,
        "D877: 问后把尾巴吃一次（一句之后不再补句）"
    );
    // token 的拼法不另立第二份表：🟢 `D698` 那座 `gcc_token_descriptor` 现在是两位读者
    assert_eq!(
            code_only.matches("self.gcc_token_descriptor()").count(),
            3,
            "D877: 共享的 descriptor 三位读者（🟢 D698 的文法滑句 + 本座的少逗号 + 🔴 D809 的缺括号拒句）"
        );
    assert_eq!(
        code_only.matches("\"numeric constant\"").count(),
        1,
        "D877: 那一档拼法只一份抄本（别在座里另抄一份）"
    );
    assert_eq!(
        code_only.matches("\"string constant\"").count(),
        1,
        "D877: 那一档拼法只一份抄本（别在座里另抄一份）"
    );
    assert_eq!(
        code_only.matches("d862_generic_control").count(),
        0,
        "D877: 🟢 D862 那一枚「控制位豁免」的旗必须整枚撤掉，不留向后兼容的旗"
    );
}
#[test]
fn d895_a_name_redeclared_in_a_different_kind_asks_gccs_two_sentences() {
    // 尺 = gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` **同读数**（`.work_tmp/st_d895/{forms,forms2,
    // forms3}.tsv` 四十六形两档逐枚比过）。判据：一枚名子在**同一作用域**里换了种类重声明
    // （typedef ↔ 对象 ↔ 函数 ↔ 枚举常量）。两句：硬错点在**这一枚新声明符的标识符**上、伴句点在
    // **先前那一枚名子**上。修前三十形一句不交、`rc=0` **落产物**（往一枚已是 typedef 的名字上发对象）。
    // 伴句里那个类型按实测三种拼法：先前是 typedef ⇒ `‘T’ {aka ‘int’}`（`F6` `{aka ‘long int’}`、
    // `F7`/`F4` `void(void)`、`F11` `{aka ‘int[]’}`）；先前是对象/函数 ⇒ 直接拼（`int`／`int[2]`／
    // `struct S`／`enum E`）；`definition` 与 `declaration` 按「带不带初值／有没有函数体」分
    // （`G1`/`G2`/`G10`/`G5` 是 definition，`E2`/`G7`/`G9`/`G3` 是 declaration）。
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let seat = |src: &str| -> Vec<(String, u32, u32, String)> {
        read(src)
            .into_iter()
            .filter(|(c, _, _, _)| c == "E1166" || c == "E1167")
            .collect()
    };
    let table: &[(&str, &[(&str, u32, u32, &str)])] = &[
        (
            "typedef int T; int T = 1;",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "int v; void v(void);",
            &[
                ("E1166", 1u32, 13u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "extern int v; typedef int v; int v;",
            &[
                ("E1166", 1u32, 27u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 12u32, "previous declaration of ‘v’ with type ‘int’"),
                ("E1166", 1u32, 34u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 27u32, "previous declaration of ‘v’ with type ‘v’ {aka ‘int’}"),
            ],
        ),
        (
            "int v; typedef int v; extern int v;",
            &[
                ("E1166", 1u32, 20u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
                ("E1166", 1u32, 34u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 20u32, "previous declaration of ‘v’ with type ‘v’ {aka ‘int’}"),
            ],
        ),
        (
            "int T; typedef int T;",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘T’ with type ‘int’"),
            ],
        ),
        (
            "typedef int T; int T, U;",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "typedef int T; int T;",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "int f(void); typedef int f;",
            &[
                ("E1166", 1u32, 26u32, "‘f’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘f’ with type ‘int(void)’"),
            ],
        ),
        (
            "typedef int T; int T(void);",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "enum { T }; typedef int T;",
            &[
                ("E1166", 1u32, 25u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 8u32, "previous definition of ‘T’ with type ‘enum <anonymous>’"),
            ],
        ),
        (
            "int f(void){ typedef int T; int T = 1; return 0; }",
            &[
                ("E1166", 1u32, 33u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 26u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "typedef int AA[]; int AA[2];",
            &[
                ("E1166", 1u32, 23u32, "‘AA’ redeclared as different kind of symbol"),
                (
                    "E1167",
                    1u32,
                    13u32,
                    "previous declaration of ‘AA’ with type ‘AA’ {aka ‘int[]’}",
                ),
            ],
        ),
        (
            "typedef int T; T T = 1;",
            &[
                ("E1166", 1u32, 18u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "int f(void){ int T = 1; typedef int T; return 0; }",
            &[
                ("E1166", 1u32, 37u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 18u32, "previous definition of ‘T’ with type ‘int’"),
            ],
        ),
        (
            "typedef int T; void T(void);",
            &[
                ("E1166", 1u32, 21u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "void T(void); typedef int T;",
            &[
                ("E1166", 1u32, 27u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘T’ with type ‘void(void)’"),
            ],
        ),
        (
            "typedef int T; int T[2];",
            &[
                ("E1166", 1u32, 20u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "typedef long L; long L = 1;",
            &[
                ("E1166", 1u32, 22u32, "‘L’ redeclared as different kind of symbol"),
                (
                    "E1167",
                    1u32,
                    14u32,
                    "previous declaration of ‘L’ with type ‘L’ {aka ‘long int’}",
                ),
            ],
        ),
        (
            "typedef void FT(void); int FT(void);",
            &[
                ("E1166", 1u32, 28u32, "‘FT’ redeclared as different kind of symbol"),
                (
                    "E1167",
                    1u32,
                    14u32,
                    "previous declaration of ‘FT’ with type ‘FT’ {aka ‘void(void)’}",
                ),
            ],
        ),
        (
            "typedef int T; extern int T, T;",
            &[
                ("E1166", 1u32, 27u32, "‘T’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "int v = 1; typedef int v;",
            &[
                ("E1166", 1u32, 24u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous definition of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "int f(void){ return 0; } typedef int f;",
            &[
                ("E1166", 1u32, 38u32, "‘f’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous definition of ‘f’ with type ‘int(void)’"),
            ],
        ),
        (
            "typedef unsigned char U8; U8 U8;",
            &[
                ("E1166", 1u32, 30u32, "‘U8’ redeclared as different kind of symbol"),
                (
                    "E1167",
                    1u32,
                    23u32,
                    "previous declaration of ‘U8’ with type ‘U8’ {aka ‘unsigned char’}",
                ),
            ],
        ),
        (
            "static int v; typedef int v;",
            &[
                ("E1166", 1u32, 27u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 12u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "void f(void){} typedef int f;",
            &[
                ("E1166", 1u32, 28u32, "‘f’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 6u32, "previous definition of ‘f’ with type ‘void(void)’"),
            ],
        ),
        (
            "struct S { int a; } s; typedef int s;",
            &[
                ("E1166", 1u32, 36u32, "‘s’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 21u32, "previous declaration of ‘s’ with type ‘struct S’"),
            ],
        ),
        (
            "enum E { A }; typedef int A;",
            &[
                ("E1166", 1u32, 27u32, "‘A’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 10u32, "previous definition of ‘A’ with type ‘enum E’"),
            ],
        ),
        (
            "int v[2]; typedef int v;",
            &[
                ("E1166", 1u32, 23u32, "‘v’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int[2]’"),
            ],
        ),
        (
            "void f(); typedef int f;",
            &[
                ("E1166", 1u32, 23u32, "‘f’ redeclared as different kind of symbol"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘f’ with type ‘void(void)’"),
            ],
        ),
    ];
    for (src, want) in table {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(c, l, col, m)| (c.to_string(), *l, *col, m.to_string()))
            .collect();
        assert_eq!(seat(src), want, "D895: {src}");
    }
}

#[test]
fn d895_shadowing_same_kind_and_other_namespaces_do_not_ask_this_question() {
    // 三面都不问（每一面都有实测的形）：①**遮蔽**——块作用域同名对象/形参/嵌套块把 typedef 遮掉
    // （`E12`/`E13`/`G4`：`int f(void){ typedef int T; { int T = 1; } }` 里两枚的深度不同 ⇒ 不问）；
    // ②**同种类**重声明（`F12` `void f(void); void f(void);`、`F13` `int v; extern int v;`、
    // `G8` `typedef int T; T x; int x;`）——那一族问的是类型冲突 ⇒ 🔴 `D896`；
    // ③**别的名词空间**（`F8` 记录成员与 typedef 同名、`G6` `enum T` 这个 tag 与 typedef 同名、
    // `E8` `struct S; int S;`）⇒ 一句不许多。
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "typedef int T; int f(void){ int T = 1; return T; }",
        "typedef int T; int g(int T){ return T; }",
        "typedef int T; struct S { int T; };",
        "int T; int T;",
        "struct S; int S;",
        "void f(void); void f(void);",
        "int v; extern int v;",
        "typedef int T; struct S { int T; } s;",
        "int f(void){ typedef int T; { int T = 1; } return 0; }",
        "typedef int T; enum T { X };",
        "typedef int T; T x; int x;",
    ] {
        assert!(read(src).is_empty(), "D895: 本座一句都不许多: {src}");
    }
}

#[test]
fn d895_one_seat_two_codes_and_the_kind_roster_has_four_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("\"E1166\"").count(), 1, "D895: 硬错那一枚码只许一处分配");
    assert_eq!(code_only.matches("\"E1167\"").count(), 1, "D895: 伴句那一枚码只许一处分配");
    assert_eq!(
        code_only
            .matches("redeclared as different kind of symbol")
            .count(),
        1,
        "D895: 硬错抄本只一份"
    );
    assert_eq!(
        code_only
            .matches("previous {} of ‘{}’ with type {}")
            .count(),
        1,
        "D895: 伴句抄本只一份"
    );
    assert_eq!(code_only.matches("fn d895_ask_cross_kind(").count(), 1, "D895: 一座发射位");
    assert_eq!(
        code_only.matches("self.d895_ask_cross_kind(").count(),
        4,
        "D895: 四枚读者（typedef 臂 / 收口的对象臂 / 收口的函数臂 / 枚举常量臂）各问一次"
    );
    assert_eq!(
        code_only
            .matches("self.d895_check_decl(item, d896_asked)")
            .count(),
        1,
        "D895: 声明那一族的读者只挂在 parse_decl 的收口，不在九枚声明符臂上各抄一份；\
             🔴 `D896` 站把「本枚刚问过」那一枚旗递给主账，仍是一处"
    );
    assert_eq!(
        code_only.matches("&mut self.d895_kind,").count(),
        1,
        "D895: 种类那张账只有一个变更点"
    );
    assert_eq!(
            code_only.matches("d936_pick(&self.d895_kind,").count(),
            3,
            "D895: 账只有一个变更点；读者在 🔴 `D921` 站升到三位（换种类那一问 + 同种类而类型冲突那一问 +\
             枚常量重名那一问「这名子如今还是不是枚常量」那一格），三问读同一枚 prev ⇒ 不许各立一张账"
        );
    assert_eq!(
        code_only.matches("self.locals.cur_id()").count(),
        2,
        "D895: 作用域身份的真源仍只有 `cur_id` 一座，读者两枚 —— 本站 D895 与 🟢 `D789`\
             （对齐层栈记它所属的块身份，问的是同一座 `cur_id`，不另立第二张作用域表）；\
             🔴 `D896` 站按实测把**深度**换成**块身份**\
             （两枚兄弟 `for` 的 init 块同深度 ⇒ 误报 `conflicting types`）"
    );
    assert_eq!(
        code_only.matches("fn cur_id(&self) -> usize").count(),
        1,
        "D789: 两位读者共用同一座块身份真源，不许复制一份"
    );
    assert_eq!(
            // 🔴 `D905` 站改钉（读者搬家，不是第二座表）：`Decl::Var` 的记账拼法与 `; have ‘…’` 两处
            // 读者挪进 `d905_zero_bound_spelling`，那座**只转口**这一座 ⇒ 直接读者 5→4。
            code_only.matches("self.d895_type_spelling(").count(),
            4,
            "D895: 拼法座的读者（typedef 臂 + 收口的函数臂 + 🟢 `D902` 的成员签名 + 🔴 `D905` 那一座转口），\
             两问共用同一份抄本 ⇒ 类型拼法只有一座表"
        );
    assert_eq!(
        code_only.matches("fn d895_type_spelling(").count(),
        1,
        "D895: 类型拼法只许一座表 —— 🔴 `D905` 不许长出第二份"
    );
}

#[test]
fn d896_a_samename_redeclaration_with_a_conflicting_type_asks_gccs_two_sentences() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let seat = |src: &str| -> Vec<(String, u32, u32, String)> {
        read(src)
            .into_iter()
            .filter(|(c, _, _, _)| c == "E0007" || c == "E1167")
            .collect()
    };
    for (src, want) in [
        (
            "int v; int v[2];",
            &[
                ("E0007", 1u32, 12u32, "conflicting types for ‘v’; have ‘int[2]’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "float f; double f;",
            &[
                ("E0007", 1u32, 17u32, "conflicting types for ‘f’; have ‘double’"),
                ("E1167", 1u32, 7u32, "previous declaration of ‘f’ with type ‘float’"),
            ],
        ),
        (
            "int *p; long *p;",
            &[
                ("E0007", 1u32, 15u32, "conflicting types for ‘p’; have ‘long int *’"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘p’ with type ‘int *’"),
            ],
        ),
        (
            "unsigned u; signed int u;",
            &[
                ("E0007", 1u32, 24u32, "conflicting types for ‘u’; have ‘int’"),
                ("E1167", 1u32, 10u32, "previous declaration of ‘u’ with type ‘unsigned int’"),
            ],
        ),
        (
            "typedef int T; typedef long T;",
            &[
                ("E0007", 1u32, 29u32, "conflicting types for ‘T’; have ‘long int’"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}"),
            ],
        ),
        (
            "typedef struct S { int a; } T; typedef int T;",
            &[
                ("E0007", 1u32, 44u32, "conflicting types for ‘T’; have ‘int’"),
                (
                    "E1167",
                    1u32,
                    29u32,
                    "previous declaration of ‘T’ with type ‘T’ {aka ‘struct S’}",
                ),
            ],
        ),
        (
            "int v; extern long v;",
            &[
                ("E0007", 1u32, 20u32, "conflicting types for ‘v’; have ‘long int’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "void f(void); void f(int);",
            &[
                ("E0007", 1u32, 20u32, "conflicting types for ‘f’; have ‘void(int)’"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘f’ with type ‘void(void)’"),
            ],
        ),
        (
            "struct S; struct S { int a; }; struct S v; int v;",
            &[
                ("E0007", 1u32, 48u32, "conflicting types for ‘v’; have ‘int’"),
                ("E1167", 1u32, 41u32, "previous declaration of ‘v’ with type ‘struct S’"),
            ],
        ),
        (
            "int v; int v; int v[2];",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘v’; have ‘int[2]’"),
                ("E1167", 1u32, 12u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "int f(int); int f(void);",
            &[
                ("E0007", 1u32, 17u32, "conflicting types for ‘f’; have ‘int(void)’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘f’ with type ‘int(int)’"),
            ],
        ),
        (
            "int a[3]; int a[2];",
            &[
                ("E0007", 1u32, 15u32, "conflicting types for ‘a’; have ‘int[2]’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘a’ with type ‘int[3]’"),
            ],
        ),
        (
            "int v; long v;",
            &[
                ("E0007", 1u32, 13u32, "conflicting types for ‘v’; have ‘long int’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "struct S { int a; }; struct S v; struct T { int a; }; struct T v;",
            &[
                ("E0007", 1u32, 64u32, "conflicting types for ‘v’; have ‘struct T’"),
                ("E1167", 1u32, 31u32, "previous declaration of ‘v’ with type ‘struct S’"),
            ],
        ),
        (
            "typedef unsigned char u8; typedef signed char u8;",
            &[
                ("E0007", 1u32, 47u32, "conflicting types for ‘u8’; have ‘signed char’"),
                (
                    "E1167",
                    1u32,
                    23u32,
                    "previous declaration of ‘u8’ with type ‘u8’ {aka ‘unsigned char’}",
                ),
            ],
        ),
        (
            "int f(void){ int v; long v; return 0; }",
            &[
                ("E0007", 1u32, 26u32, "conflicting types for ‘v’; have ‘long int’"),
                ("E1167", 1u32, 18u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "int v[2]; extern int v;",
            &[
                ("E0007", 1u32, 22u32, "conflicting types for ‘v’; have ‘int’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int[2]’"),
            ],
        ),
        (
            "unsigned long v; unsigned v;",
            &[
                ("E0007", 1u32, 27u32, "conflicting types for ‘v’; have ‘unsigned int’"),
                (
                    "E1167",
                    1u32,
                    15u32,
                    "previous declaration of ‘v’ with type ‘long unsigned int’",
                ),
            ],
        ),
        (
            "long double v; double v;",
            &[
                ("E0007", 1u32, 23u32, "conflicting types for ‘v’; have ‘double’"),
                ("E1167", 1u32, 13u32, "previous declaration of ‘v’ with type ‘long double’"),
            ],
        ),
        (
            "int f(int a); int f(int a, int b);",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘f’; have ‘int(int,  int)’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘f’ with type ‘int(int)’"),
            ],
        ),
        (
            "_Bool v; int v;",
            &[
                ("E0007", 1u32, 14u32, "conflicting types for ‘v’; have ‘int’"),
                ("E1167", 1u32, 7u32, "previous declaration of ‘v’ with type ‘_Bool’"),
            ],
        ),
        (
            "long long v; long v;",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘v’; have ‘long int’"),
                ("E1167", 1u32, 11u32, "previous declaration of ‘v’ with type ‘long long int’"),
            ],
        ),
        (
            "double v; _Complex double v;",
            &[
                ("E0007", 1u32, 27u32, "conflicting types for ‘v’; have ‘complex double’"),
                ("E1167", 1u32, 8u32, "previous declaration of ‘v’ with type ‘double’"),
            ],
        ),
        (
            "int v; unsigned int v;",
            &[
                ("E0007", 1u32, 21u32, "conflicting types for ‘v’; have ‘unsigned int’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "struct { int a; } v; struct { int b; } v;",
            &[
                ("E0007", 1u32, 40u32, "conflicting types for ‘v’; have ‘struct <anonymous>’"),
                (
                    "E1167",
                    1u32,
                    19u32,
                    "previous declaration of ‘v’ with type ‘struct <anonymous>’",
                ),
            ],
        ),
        (
            "int (*p)[3]; int *p;",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘p’; have ‘int *’"),
                ("E1167", 1u32, 7u32, "previous declaration of ‘p’ with type ‘int (*)[3]’"),
            ],
        ),
        (
            "int (*p)(void); int (*p)(int);",
            &[
                ("E0007", 1u32, 23u32, "conflicting types for ‘p’; have ‘int (*)(int)’"),
                ("E1167", 1u32, 7u32, "previous declaration of ‘p’ with type ‘int (*)(void)’"),
            ],
        ),
        (
            "int (*p)[3]; int (*p)[4];",
            &[
                ("E0007", 1u32, 20u32, "conflicting types for ‘p’; have ‘int (*)[4]’"),
                ("E1167", 1u32, 7u32, "previous declaration of ‘p’ with type ‘int (*)[3]’"),
            ],
        ),
        (
            "int f(int a); int f(unsigned a);",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘f’; have ‘int(unsigned int)’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘f’ with type ‘int(int)’"),
            ],
        ),
        (
            "int v; long v; int v;",
            &[
                ("E0007", 1u32, 13u32, "conflicting types for ‘v’; have ‘long int’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "long f(void); int f(void);",
            &[
                ("E0007", 1u32, 19u32, "conflicting types for ‘f’; have ‘int(void)’"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘f’ with type ‘long int(void)’"),
            ],
        ),
        (
            "int a[2][3]; int a[3];",
            &[
                ("E0007", 1u32, 18u32, "conflicting types for ‘a’; have ‘int[3]’"),
                ("E1167", 1u32, 5u32, "previous declaration of ‘a’ with type ‘int[2][3]’"),
            ],
        ),
        (
            "int *a[3]; int (*a)[3];",
            &[
                ("E0007", 1u32, 18u32, "conflicting types for ‘a’; have ‘int (*)[3]’"),
                ("E1167", 1u32, 6u32, "previous declaration of ‘a’ with type ‘int *[3]’"),
            ],
        ),
        (
            "enum E { A }; enum E v; int v;",
            &[
                ("E0007", 1u32, 29u32, "conflicting types for ‘v’; have ‘int’"),
                ("E1167", 1u32, 22u32, "previous declaration of ‘v’ with type ‘enum E’"),
            ],
        ),
        (
            "int (*p)(int, int); int *p;",
            &[
                ("E0007", 1u32, 26u32, "conflicting types for ‘p’; have ‘int *’"),
                (
                    "E1167",
                    1u32,
                    7u32,
                    "previous declaration of ‘p’ with type ‘int (*)(int,  int)’",
                ),
            ],
        ),
    ] {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(c, l, col, m)| (c.to_string(), *l, *col, m.to_string()))
            .collect();
        assert_eq!(seat(src), want, "D896: {src}");
    }
}

#[test]
fn d896_compatible_redeclarations_and_shadowing_ask_nothing() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
                "int a[3]; extern int a[];",
                "int f(void); int f(void){ return 1; }",
                "int a; int a;",
                "typedef int T; typedef int T;",
                "extern int a[]; int a[3];",
                "int f(); int f(void);",
                "int f(int a); int f(int b);",
                "int v = 1; int v;",
                "int v; int v = 1;",
                "int f(void){ int v; { long v; } return 0; }",
                "int v; int f(void){ long v; return 0; }",
                "int arr[]; extern int arr[5];",
                "struct S { int a; }; struct S v; struct S v;",
                "void f(void); void f(void) {}",
                "unsigned v; unsigned v;",
                "int v; typeof(int) w;",
                "int a[3]; int a[];",
                "int v[3]; int v[];",
                "typedef int Int; Int x; int x;",
                "typedef int T; T v; int v;",
                "extern int a[]; int a[3];",
                "typedef int T; int f(void){ typedef long T; return 0; }",
                // 🔴 `D896` 判据的第二格（同 tag 而任一方不完整）：内核那一族（腿 L5 的牙）
                "struct S; extern struct S *p; struct S { int a; }; struct S *p;",
                "struct S; extern struct S v; struct S { int a; }; struct S v;",
                "union U; extern union U *p; union U { int a; }; union U *p;",
                "int a[3]; int f(void){ int a[2]; return a[0]; }",
                "int v[2]; int v[2];",
                "void *p; void *p;",
                "int f(void); int f(void); int f(void);",
                // 🔴 `D896` 判据的第三格（具名 tag 的折算元数据）：下面三形是 libiberty
                // `pex-unix.c`/`pex-common.c`/`simple-object.c` 的骨架，本表钉的是「原型 + 定义同 tag
                // 一句不许问」这一面。注意：**「判据要钻进函数的返回与参数」这一格的牙不在这三形上**
                // —— 单文件里两处 `Type` 本来就相等（腿 L9 实测：撤掉钻入，`T1`/`T2`/`T3` 仍 SAME），
                // 真文件的元数据差才看得见 ⇒ 那一格由门链第 8 步钉（撤钻入 ⇒ libiberty 121 → 118）
                "struct pex_obj { int a; }; extern struct pex_obj *pex_init (int f, const char *p, const char *t); struct pex_obj *pex_init (int f, const char *p, const char *t) { return 0; }",
                "struct so { int a; }; extern struct so *sr (int a, long b, const char *c, const char * const *d, int *e); struct so *sr (int a, long b, const char *c, const char * const *d, int *e) { return 0; }",
                "struct S { int a; }; extern struct S *m (struct S *p); struct S *m (struct S *p) { return p; }",
            ] {
                assert!(read(src).is_empty(), "D896: 本座一句都不许多: {src}");
            }
}

#[test]
fn d896_one_seat_one_have_clause_and_two_readers() {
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
            .matches("conflicting types for ‘{}’; have ‘{}’")
            .count(),
        1,
        "D896: 硬错抄本只一份"
    );
    assert_eq!(
        code_only.matches("\"E0007\"").count(),
        1,
        "D896: 那一枚码只许一处分配（旧 `check_var_redecl` 那一座已撤）"
    );
    assert_eq!(code_only.matches("fn d896_ask_conflicting(").count(), 1, "D896: 一座发射位");
    assert_eq!(
                code_only.matches("self.d896_ask_conflicting(").count(),
                3,
                "D896: 三枚读者（typedef 臂 + 收口的对象臂 + 收口的函数臂），旧写法只在九枚声明符臂的\
                 标量臂上判一次 ⇒ 数组/指针/函数那几臂一句不交（实测 H1/J13/K6 修前 `rc=0` 落产物）"
            );
    assert_eq!(
        code_only.matches("self.d896_check_decl(item)").count(),
        1,
        "D896: 声明那一族的读者只挂在 parse_decl 的收口"
    );
    assert_eq!(code_only.matches("fn d896_conflicting(").count(), 1, "D896: 相容判据只一座");
    assert_eq!(
            code_only.matches("self.d896_conflicting(").count(),
            9,
            "D896: 判据的自问位共九处（数组元素 + 函数返回 + 函数参数逐位 + 形参指针钻入 + 透明联合首成员两向 + \
                 `d896_ask_conflicting` 的入口一枚 + 🔴 `D1027` 放行格三枚：旗枚剥指针比返回、非旗枚逐位、外层返回），\
                 `types_compatible` 那一座不参与"
        );
    assert_eq!(
        code_only.matches("fn d896_same_named_tag(").count(),
        1,
        "D896: 第三格（具名 tag 同一枚）只一座"
    );
    assert_eq!(
        code_only.matches("d896_unspec_proto.insert(").count(),
        1,
        "D896: 「先前那枚括号什么参数都没写」只有一个登记位"
    );
    assert_eq!(
        code_only
            .matches("d896_params_unspecified && !self.opts.is_c23")
            .count(),
        3,
        "D896: 空括号那一枚事实按档分，三处读（让路 + 登记 + `D1012` 的别名在册），腿 L8 的牙"
    );
    assert_eq!(
        code_only.matches("&mut self.d896_main,").count(),
        1,
        "D896: 主账只有一个变更点（与 🟢 `D895` 同一位读者）"
    );
    assert_eq!(
        code_only.matches("d936_pick(&self.d896_main,").count(),
        1,
        "D896: 主账只有一个读者位"
    );
    assert_eq!(
        code_only.matches("check_var_redecl").count(),
        0,
        "D896: 旧的「数组臂不判」那一座整枚撤掉，不留兼容臂"
    );
    assert_eq!(
        code_only.matches("is_integer_typedef").count(),
        0,
        "D896: typedef 的整数别名 laxity 撤干净（实测 H2/J16 gcc 都问两句）"
    );
    assert_eq!(
        code_only.matches("typedef_redef_allowed").count(),
        0,
        "D896: typedef 的 Named/Ptr laxity 撤干净（实测 H3 gcc 问两句）"
    );
    assert_eq!(
        code_only.matches("duplicate typedef").count(),
        0,
        "D896: `duplicate typedef` 那一枚句由本枚两句接手（E0005 只留枚成员那一面）"
    );
}

#[test]
fn d897_a_label_at_statement_position_is_not_a_declaration() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "typedef int T; int f(void){ T: return 1; }",
        "typedef int T; int f(void){ T: ; goto T; return 0; }",
        "typedef int T; int f(void){ goto T; T: return 1; }",
        "typedef int T; int f(void){ T: ; } int g(void){ T: ; return 0; }",
        "typedef struct S S; int f(void){ S: return 1; }",
        "typedef union U { int a; } U; int f(void){ U: return 1; }",
        "enum E { A }; int f(void){ A: return 1; }",
        "int f(int a){ a: return 1; }",
        "typedef int T; int f(void){ int T; T: goto T2; T2: return T; }",
        "typedef int T; int f(void){ if (1) T: return 1; return 0; }",
        "typedef int T; int f(void){ { T: return 1; } return 0; }",
        "typedef int T; int g(void); int f(void){ T: return 1; }",
        "typedef int T; typedef int U; int f(void){ T: U: goto T; }",
        "int f(void){ T: return 1; }",
        "typedef int T[3]; int f(void){ T: return 1; }",
        "typedef int (*T)(void); int f(void){ T: return 1; }",
        "typedef int T; int f(void){ T: ; return sizeof(T); }",
        "typedef int T; int f(void){ return (T){0}; }",
        "typedef int T; int f(void){ T x = 1; return x; }",
        "typedef int T; int f(void){ T: ; return 1; }",
        "typedef int T; int f(void){ for (;;) T: break; return 1; }",
        "typedef int T; int f(void){ if (0) T: ; goto T; return 0; }",
        "int f(void){ int a; a: goto a; return 0; }",
        "typedef int T; int f(void){ switch(1){ case 1: T: return 1; } return 0; }",
        "typedef int T; int f(void){ T: T t = 1; return t; }",
    ] {
        assert_eq!(read(src), Vec::new(), "D897: 语句位的 label 不许被读成声明: {src}");
    }
}

/// 🟢 GNU `__label__`：块内声明的标签**局部到该块**，兄弟块可以各自重开同名
/// （内核 `__get_user` 一族每次展开都 `__label__ local_label;`，函数级判重会把第二枚
/// 展开当成重复定义 ⇒ `kernel/sched/core.i` 整枚编不动，三个档全 SKIP）。
#[test]
fn d1168_a_block_scoped_label_can_be_reopened_in_a_sibling_block() {
    let read = |src: &str| -> Vec<(String, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.msg.clone()))
            .collect()
    };
    let count = |code: &'static str, src: &str| -> usize {
        read(src).into_iter().filter(|(c, _)| c == code).count()
    };
    let two_uses = concat!(
        "void f(void){ do { __label__ L; if (0) { L: goto efault; } } while (0);",
        " do { __label__ L; if (0) { L: goto efault; } efault: ; } while (0); }"
    );
    assert_eq!(
        count("E1168", two_uses),
        0,
        "__label__ 声明过的同名标签在兄弟块里各自一枚，不许报 duplicate"
    );
    assert_eq!(
        count("E1169", "void f(void){ do { __label__ L; goto L; L: ; } while (0); }"),
        0,
        "块内 goto 要认到本块声明的那一枚"
    );
    assert_eq!(
        count("E1168", "void f(void){ { L: ; } { L: ; } }"),
        1,
        "没走 __label__ 的兄弟块同名标签仍是函数作用域判重（D2 那格不变）"
    );
    assert_eq!(
        count("E1168", "void f(void){ __label__ L; L: ; L: ; }"),
        1,
        "同一枚 __label__ 实例里两枚定义仍是 duplicate"
    );
}

#[test]
fn d897_the_value_slot_and_the_cross_kind_pair_stay_put() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    assert_eq!(
        read("typedef int T; int f(void){ return T; }"),
        vec![("E1159".to_string(), 1, 36, "expected expression before ‘T’".to_string())],
        "D897: 值位那一面归 🟢 `D862`，本座不许把它吞掉"
    );
    assert_eq!(
        read("typedef int T; int T(void){ L: return 1; }"),
        vec![
            (
                "E1166".to_string(),
                1,
                20,
                "‘T’ redeclared as different kind of symbol".to_string()
            ),
            (
                "E1167".to_string(),
                1,
                13,
                "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}".to_string()
            ),
        ],
        "D897: 种类换了那一面归 🟢 `D895`，函数体里的 label 不许牵连它"
    );
    assert_eq!(
        read("typedef int T; int f(void){ T x = 1; return x; }"),
        Vec::new(),
        "D897: 真写声明的那一面照旧收"
    );
}

#[test]
fn d897_one_guard_one_label_arm_and_no_new_code() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let guard = "if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {\n            return false;";
    assert_eq!(
        code_only.matches(guard).count(),
        1,
        "D897: 语句位的 label 让路只许一处（闸在 `is_decl_start`，不在九枚调用位各抄一份）"
    );
    let head = code_only.find("fn is_decl_start(&self) -> bool").unwrap();
    let body = &code_only[head..head + 2600];
    assert!(
        body.find(guard) < body.find("self.is_type_start()"),
        "D897: 让路要在 `is_type_start()` 之前，否则 typedef 名在块派发里还是先被读成声明"
    );
    assert_eq!(
        code_only
            .matches("TokKind::Ident if self.peek.kind == TokKind::Colon => {")
            .count(),
        1,
        "D897: `Ident :` 的读者只有 `parse_stmt` 那一枚 label 臂"
    );
    for (one, want, seat) in [
        ("duplicate label", 1, "self.d911_note_label_def("),
        ("used but not defined", 1, "self.d911_finish_label_frame();"),
        ("not within a switch", 2, "if self.in_switch_depth == 0 {"),
    ] {
        assert_eq!(
            code_only.matches(one).count(),
            want,
            "D897: label 那一句的抄本份数（`case` 与 `default` 是两句，各一份）: {one}"
        );
        assert!(
            code_only.matches(seat).count() >= 1,
            "D897: {one} 的座位要在名册那一位上: {seat}"
        );
    }
}

#[test]
fn d860_the_label_roster_asks_the_measured_sentences() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for (src, want) in [
        // U1
        (
            "void f(void){ goto lab2; }",
            vec![("E1169", 1, 20, "label ‘lab2’ used but not defined".to_string())],
        ),
        // U2
        (
            "void f(void){ goto lab3; goto lab2; }",
            vec![
                ("E1169", 1, 31, "label ‘lab2’ used but not defined".to_string()),
                ("E1169", 1, 20, "label ‘lab3’ used but not defined".to_string()),
            ],
        ),
        // U4
        (
            "int f(void){ return (int)&&lab2; }",
            vec![("E1169", 1, 28, "label ‘lab2’ used but not defined".to_string())],
        ),
        // U6
        (
            "void f(void){ goto lab; } void g(void){ lab: ; }",
            vec![("E1169", 1, 20, "label ‘lab’ used but not defined".to_string())],
        ),
        // D1
        (
            "void f(void){ a: ; a: ; goto a; }",
            vec![
                ("E1168", 1, 20, "duplicate label ‘a’".to_string()),
                ("E1167", 1, 15, "previous definition of ‘a’ with type ‘void’".to_string()),
            ],
        ),
        // D2
        (
            "void f(void){ { a: ; } { a: ; } goto a; }",
            vec![
                ("E1168", 1, 26, "duplicate label ‘a’".to_string()),
                ("E1167", 1, 17, "previous definition of ‘a’ with type ‘void’".to_string()),
            ],
        ),
        // D4
        (
            "void f(void){ a: ; goto a; a: ; }",
            vec![
                ("E1168", 1, 28, "duplicate label ‘a’".to_string()),
                ("E1167", 1, 15, "previous definition of ‘a’ with type ‘void’".to_string()),
            ],
        ),
        // D5
        (
            "typedef int T; void f(void){ T: ; T: ; goto T; }",
            vec![
                ("E1168", 1, 35, "duplicate label ‘T’".to_string()),
                ("E1167", 1, 30, "previous definition of ‘T’ with type ‘void’".to_string()),
            ],
        ),
        // S1
        (
            "void f(int n){ default: ; }",
            vec![("E1170", 1, 16, "‘default’ label not within a switch statement".to_string())],
        ),
        // S2
        (
            "void f(int n){ case 1: ; }",
            vec![("E1171", 1, 16, "case label not within a switch statement".to_string())],
        ),
        // S5
        (
            "void f(int n){ if(n) default: ; }",
            vec![("E1170", 1, 22, "‘default’ label not within a switch statement".to_string())],
        ),
        // S7
        (
            "void f(int n){ switch(n){} default: ; }",
            vec![("E1170", 1, 28, "‘default’ label not within a switch statement".to_string())],
        ),
    ] {
        let got = read(src);
        let want: Vec<(String, u32, u32, String)> = want
            .into_iter()
            .map(|(c, l, k, m)| (c.to_string(), l, k, m))
            .collect();
        assert_eq!(got, want, "D860/D911/D918: 整串不同:\n{src}");
    }
}

#[test]
fn d860_the_label_roster_asks_nothing_for_legal_labels() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "void f(void){ goto lab2; lab2: ; }",
        "int f(void){ int x = (int)&&lab2; lab2: return x; }",
        "void f(void){ { goto lab2; } lab2: ; }",
        "void f(void){ if (0) goto lab2; return; lab2: ; }",
        "void f(void){ lab2: ; }",
        "void f(void){ a: ; goto a; } void g(void){ a: ; goto a; }",
        "void f(void){ a: ; goto a; } void g(void){ b: ; goto b; }",
        "void f(int n){ switch(n){ default: ; } }",
        "void f(int n){ switch(n){ { default: ; } } }",
        "int f(void){ return ({ lab: 1; }); }",
        "void f(void){ ({ lab9: ; goto lab9; }); }",
    ] {
        assert_eq!(read(src), Vec::new(), "label 名册: 本座一句都不许多: {src}");
    }
}

#[test]
fn d860_one_roster_three_seats_and_four_codes() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d911_note_label_def(", 1),
        ("fn d911_note_label_use(", 1),
        ("fn d911_finish_label_frame(", 1),
        ("self.d911_note_label_def(", 1),
        ("self.d911_note_label_use(", 2),
        ("self.d911_finish_label_frame();", 1),
        ("\"E1168\"", 1),
        ("\"E1169\"", 1),
        ("\"E1170\"", 1),
        ("\"E1171\"", 1),
        ("duplicate label", 1),
        ("used but not defined", 1),
        ("not within a switch", 2),
        ("d895_previous_note(&prev, name)", 5),
    ] {
        assert_eq!(
            code_only.matches(seat).count(),
            want,
            "label 名册的形状: {seat} 应当是 {want} 处"
        );
    }
}

#[test]
fn d901_storage_class_conflict_asks_gccs_two_sentences() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let two = |c: &str, l: u32, o: u32, m: &str| (c.to_string(), l, o, m.to_string());
    let note = |l: u32, o: u32| two("E1167", l, o, "previous declaration of ‘v’ with type ‘int’");
    for (src, hard, hl, ho, nl, no) in [
        (
            "static int v; int v;",
            "non-static declaration of ‘v’ follows static declaration",
            1,
            19,
            1,
            12,
        ),
        (
            "int v; static int v;",
            "static declaration of ‘v’ follows non-static declaration",
            1,
            19,
            1,
            5,
        ),
        (
            "extern int v; static int v;",
            "static declaration of ‘v’ follows non-static declaration",
            1,
            26,
            1,
            12,
        ),
        (
            "static int v; int v = 1;",
            "non-static declaration of ‘v’ follows static declaration",
            1,
            19,
            1,
            12,
        ),
        (
            "int v; static int v = 1;",
            "static declaration of ‘v’ follows non-static declaration",
            1,
            19,
            1,
            5,
        ),
    ] {
        let code = if hard.starts_with("static") { "E1177" } else { "E1176" };
        assert_eq!(
            read(src),
            vec![two(code, hl, ho, hard), note(nl, no)],
            "D901: 那两句整串钉: {src}"
        );
    }
    assert_eq!(
        read("static int v; int v; static int v;"),
        vec![
            two("E1176", 1, 19, "non-static declaration of ‘v’ follows static declaration"),
            note(1, 12),
            two("E1177", 1, 33, "static declaration of ‘v’ follows non-static declaration"),
            note(1, 19),
        ],
        "D901: 存储类那张账每枚声明都挪"
    );
}

#[test]
fn d901_same_storage_extern_and_shadowing_ask_nothing() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    for src in [
        "static int v; extern int v;",
        "static int v; static int v;",
        "int v; int v;",
        "extern int v; extern int v;",
        "void f(void){ static int v; } int v;",
        "static int v; void f(void){ int v = 1; }",
        "static int v; char v;",
        "static const int v; int v;",
    ] {
        let got = read(src);
        let storage: Vec<_> = got
            .iter()
            .filter(|(c, _, _, _)| c == "E1176" || c == "E1177")
            .collect();
        assert!(storage.is_empty(), "D901: 本座那两句不许抢先: {src} ⇒ {got:?}");
    }
}

#[test]
fn d901_two_codes_one_change_point_and_the_roster_always_moves() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("\"E1176\"", 1),
        ("\"E1177\"", 1),
        ("declaration of ‘{}’ follows non-static declaration", 1),
        ("declaration of ‘{}’ follows static declaration", 1),
        ("&mut self.d901_main_static,", 1),
        ("d936_pick(&self.d901_main_static,", 2),
        ("d895_previous_note(&p2, name)", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D901 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d929_a_tag_defined_with_another_kind_asks_the_measured_sentence() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let one = |nm: &str, o: u32| {
        (
            "E1178".to_string(),
            1u32,
            o,
            format!("\u{2018}{}\u{2019} defined as wrong kind of tag", nm),
        )
    };
    for (src, want) in [
        ("struct S { int a; }; enum S { A };", vec![one("S", 27)]),
        ("union E { int a; }; enum E { A };", vec![one("E", 26)]),
        ("struct S { int a; }; union S { int a; };", vec![one("S", 28)]),
        ("union S { int a; }; struct S { int a; };", vec![one("S", 28)]),
        ("struct S; union S { int a; };", vec![one("S", 17)]),
        ("enum E; struct E { int a; };", vec![one("E", 16)]),
        ("enum E { A }; struct E { int a; };", vec![one("E", 22)]),
        ("struct S { int a; }; struct S v; union S { int a; } v;", vec![one("S", 40)]),
        ("union U { int a; }; struct U { int a; } u;", vec![one("U", 28)]),
        ("struct S { int a; }; enum S e;", vec![one("S", 27)]),
        ("struct S { int a; }; union S { int a; } v;", vec![one("S", 28)]),
        ("enum E { A }; enum E { A }; union E { int x; };", vec![one("E", 35)]),
        (
            "struct S { int a; }; struct S { int a; }; union S { int a; };",
            vec![one("S", 49)],
        ),
        ("typedef struct S { int a; } S; enum S { A };", vec![one("S", 37)]),
        ("union S { int a; }; struct S;", vec![one("S", 28)]),
        ("struct S; union S;", vec![one("S", 17)]),
        ("union S { int a; } s; struct S s;", vec![one("S", 30)]),
        ("struct S; union S; enum S { A };", vec![one("S", 17), one("S", 25)]),
        ("union S { int a; }; struct S; union S;", vec![one("S", 28), one("S", 37)]),
        ("struct S { int a; }; struct S; enum S;", vec![one("S", 37)]),
        ("struct T { int a; }; typedef struct T T; enum T x;", vec![one("T", 47)]),
        ("struct S { int a; }; int n = sizeof (union S);", vec![one("S", 44)]),
    ] {
        let got: Vec<_> = read(src).into_iter().filter(|d| d.0 == "E1178").collect();
        assert_eq!(got, want, "D929: 那一句不符: {src}");
    }
}

#[test]
fn d929_the_same_kind_and_a_different_scope_ask_nothing() {
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| d.msg.clone())
            .filter(|m| m.contains("wrong kind of tag"))
            .collect()
    };
    for src in [
        "struct S { int a; }; struct S;",
        "struct S; struct S { int a; };",
        "enum E { A }; enum E e;",
        "struct S { int a; }; void f(void){ union S { int a; } x; }",
        "int f(void){ struct S { int a; }; } enum S { A };",
        "struct S { int a; }; int f(void){ union S { int b; } x; }",
        "enum E { A }; int f(void){ enum E { B }; }",
        "int f(void){ struct { int a; } x; struct { int b; } y; }",
    ] {
        assert!(read(src).is_empty(), "D929 反面: 本座多问了一句: {src} ⇒ {:?}", read(src));
    }
}
