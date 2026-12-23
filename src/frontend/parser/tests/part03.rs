#[test]
fn d753_arrow_on_non_pointer_gets_gccs_sentence_with_printed_name() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -Wall -c -O0`（`.work_tmp/st_d753/b/d1.sh` → `pre_d1.log`，
    // 40 枚形逐枚上尺）；落点是 `->` 那一枚**运算符 token**，`(have ‘T’)` 里是**提升后的底层打印名**。
    let sent = |name: &str| format!("invalid type argument of ‘->’ (have ‘{name}’)");
    let errs = |src: &str| -> Vec<(u32, u32, String, String)> {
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
    let cases: &[(&str, u32, &str)] = &[
        ("int x = 7; int v = x->a;", 21, "int"),
        ("char c = 1; int v = c->a;", 22, "int"),
        ("short s = 1; int v = s->a;", 23, "int"),
        ("_Bool b = 1; int v = b->a;", 23, "int"),
        ("signed char sc = 1; int v = sc->a;", 31, "int"),
        ("unsigned char uc = 1; int v = uc->a;", 33, "int"),
        ("unsigned short us = 1; int v = us->a;", 34, "int"),
        ("int v = (7)->a;", 12, "int"),
        ("int x; int main(void){ return x->a; }", 32, "int"),
        ("double d = 1; int v = d->a;", 24, "double"),
        ("float f = 1; int v = f->a;", 23, "float"),
        ("long double ld = 1; int v = ld->a;", 31, "long double"),
        ("long l = 1; int v = l->a;", 22, "long int"),
        ("long long ll = 1; int v = ll->a;", 29, "long long int"),
        ("unsigned u = 1; int v = u->a;", 26, "unsigned int"),
        ("unsigned long ul = 1; int v = ul->a;", 33, "long unsigned int"),
        ("unsigned long long ull = 1; int v = ull->a;", 40, "long long unsigned int"),
        ("__int128 q; int v = q->a;", 22, "__int128"),
        ("unsigned __int128 q; int v = q->a;", 31, "__int128 unsigned"),
        ("_Complex double cd; int v = cd->a;", 31, "complex double"),
        ("_Atomic(int) ai; int v = ai->a;", 28, "int"),
        ("enum E { E1 } e; int v = e->a;", 27, "unsigned int"),
        ("enum H { H1 }; enum H h; int v = h->a;", 35, "unsigned int"),
        (
            "enum F { F0, F9 = 4000000000000000000 } f; int v = f->a;",
            53,
            "long unsigned int",
        ),
        ("enum G { Gm = -1 } g; int v = g->a;", 32, "int"),
        ("struct S { int a; } s; int v = s->a;", 33, "struct S"),
        ("union U { int a; } u; int v = u->a;", 32, "union U"),
        ("struct { int a; } an; int v = an->a;", 33, "struct <anonymous>"),
    ];
    assert!(cases.len() >= 28, "D753: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, col, name) in cases {
        let got = errs(src);
        let hit = got
            .iter()
            .filter(|d| d.2 == "E1142")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            hit,
            vec![(1u32, *col, "E1142".to_string(), sent(name))],
            "D753: 这一形的句子/落点/印名不对: {src}"
        );
    }
}

#[test]
fn d753_decay_side_keeps_the_member_sentence() {
    // 界：数组/函数名/指针**先衰减** ⇒ 那一侧仍归 🟢 `D745` 那句，本站不许抢
    let sent = || "request for member ‘a’ in something not a structure or union".to_string();
    let errs = |src: &str| -> Vec<(u32, u32, String, String)> {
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
    let cases: &[(&str, u32)] = &[
        ("int arr[2]; int v = arr->a;", 24),
        ("void *p; int v = p->a;", 19),
        ("char *s; int v = s->a;", 19),
        ("int f(void); int v = f->a;", 23),
        ("int (*fp)(void); int v = fp->a;", 28),
        ("int *pp; int v = pp->a;", 20),
        ("int (**ppp)(void); int v = ppp->a;", 31),
        ("double (*pd)[2]; int v = pd->a;", 28),
    ];
    for (src, col) in cases {
        let got = errs(src);
        let e1140: Vec<(u32, u32, String, String)> =
            got.iter().filter(|d| d.2 == "E1140").cloned().collect();
        assert_eq!(
            e1140,
            vec![(1u32, *col, "E1140".to_string(), sent())],
            "D753: 衰减侧那句被抢走了: {src}"
        );
        assert_eq!(
            got.iter().filter(|d| d.2 == "E1142").count(),
            0,
            "D753: 衰减侧不许交带印名那一句: {src}"
        );
    }
}

#[test]
fn d753_valid_and_unmeasured_sides_stay_silent() {
    // 界：正常成员访问、只有 tag 的记录（⚪ `D754`）、已给底层类型的枚举、
    // 本站拿不出印名的形状（typedef 名/`Named`/`_BitInt`/向量）⇒ 那一枚 `E1142` 不许开口。
    // `void` 对象那一枚**不在本列**：本站实测 dcc 把 `void v2;` 的对象按**非 void** 交出去
    // （否则这一枚不会开口）⇒ 那是 ⚪ `D759` 的形状，已登记。
    let cases: &[&str] = &[
        "struct S { int a; } s; int v = s.a;",
        "struct S { int a; } *ps; int v = ps->a;",
        "struct S; struct S *p; int v = p->a;",
        "struct S { int a; }; struct S ss[2]; int v = ss->a;",
        "typedef struct { int a; } T; T t; int v = t.a;",
        "int main(void){ struct S { int a; } s; return s.a; }",
        "enum W e; int v = e->a;",
        "int main(void){ int x = 7; return x.a; }",
    ];
    for src in cases {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        assert_eq!(
            diags.iter().filter(|d| d.code == "E1142").count(),
            0,
            "D753: 这一形不许交那一句: {src}"
        );
    }
}

#[test]
fn d753_one_seat_one_code_and_one_copy_of_the_sentence() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d753_arrow_on_non_pointer(").count(),
        1,
        "D753: 那一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d753_arrow_on_non_pointer(&other, op_sp);")
            .count(),
        1,
        "D753: 只许 `->` 那一臂一枚读者"
    );
    assert_eq!(
        code_only.matches("fn d753_promoted_print_name(").count(),
        1,
        "D753: 那张印名表只许一处"
    );
    assert_eq!(
        code_only.matches("fn d753_enum_compat_name(").count(),
        1,
        "D753: 枚举行为那一格只许一处"
    );
    assert_eq!(code_only.matches("\"E1142\"").count(), 1, "D753: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("invalid type argument of ‘->’ (have ‘{name}’)")
            .count(),
        1,
        "D753: gcc 那句只许一抄本"
    );
}

/// 本站那一问的取错误本（🟢 `D746` 同一座那句，落点是**声明符的名字**那一枚 token）
fn d756_errs(src: &str) -> Vec<(u32, u32, String, String)> {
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
}

#[test]
fn d756_file_scope_comma_bound_is_not_a_constant_bound() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -Wall -c -O0`（`.work_tmp/st_d756/b/c1.sh` → `post_c1.log`）。
    // 修前这些形**全部 `rc=0` 落产物**（红线：求值器把逗号照折 ⇒ `ArraySize::Const` ⇒ 没得问）。
    let sent = |name: &str| format!("variably modified ‘{name}’ at file scope");
    let cases: &[(&str, u32, &str)] = &[
        ("int arr[(1,2)];", 5, "arr"),
        ("int arr[(0,2)];", 5, "arr"),
        ("int arr[(1,2) ? 3 : 4];", 5, "arr"),
        ("int arr[(1,(2,3))];", 5, "arr"),
        ("int arr[2][(1,2)];", 5, "arr"),
        ("int arr[(1,2)][3];", 5, "arr"),
        ("typedef int T[(1,2)];", 13, "T"),
        ("int k = 2; int arr[(1,k)];", 16, "arr"),
        ("int n = 2; int arr[(1,n)];", 16, "arr"),
        ("struct S { int a[(1,2)]; };", 16, "a"),
    ];
    assert!(cases.len() >= 10, "D756: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, col, name) in cases {
        let got = d756_errs(src);
        assert_eq!(
            got,
            vec![(1u32, *col, "E1141".to_string(), sent(name))],
            "D756: 这一形的句子/落点不对: {src}"
        );
    }
}

#[test]
fn d756_accepted_bounds_and_block_scope_side_stay_clean() {
    // 界：不求值操作数是屏障、块作用域的变长边界是合法扩展、形参位不算文件作用域那一问
    let cases: &[&str] = &[
        "int arr[2];",
        "int arr[(0 ? 1 : 2)];",
        "enum { N = 3 }; int arr[N];",
        "int arr[(1 + 2)];",
        "int arr[sizeof (1,2)];",
        "int arr[0];",
        "int k = 2; void f(int x[(1,2)]);",
        "int main(void){ int k = 2; int arr[k]; return arr[0]; }",
        "int main(void){ int a[(1,2)]; return a[0]; }",
        "int main(void){ int n = 2; int a[(0,n)]; return a[0] + n; }",
        "void f(void){ int k = 2; struct S { int a[k]; }; }",
        "int k = 2; void f(void){ struct S { int a[k]; }; }",
        "struct S { int a[4]; }; struct S s;",
    ];
    for src in cases {
        let got = d756_errs(src);
        assert_eq!(
            got.iter().filter(|d| d.2 == "E1141").count(),
            0,
            "D756: 这一形不许交那一句: {src}"
        );
    }
}

#[test]
fn d755_and_d756_share_one_emitter_one_code_and_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d746_emit_vla_sentence(").count(),
        1,
        "D755/D756: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1141\"").count(), 1, "D755/D756: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("variably modified ‘{name}’ at file scope")
            .count(),
        1,
        "D755/D756: gcc 那句只许一抄本"
    );
    assert_eq!(
        code_only
            .matches("self.d746_emit_vla_sentence(name, sp, false);")
            .count(),
        2,
        "D755/D756: 只许两枚读者（文件作用域的声明 + 成员位），不许第三枚"
    );
    assert_eq!(
        code_only
            .matches("if crate::ir::d748_eats_comma_value(&e) {")
            .count(),
        1,
        "D756: 折之前那一眼只许一处，且必须复用 🟢 D748 那一枚 walk（不许另立第二份）"
    );
    assert_eq!(
        code_only.matches("fn d755_check_member_vla(").count(),
        1,
        "D755: 成员位那一问只许一座"
    );
}

// ── `D763`：对齐位（`_Alignas(表达式)`）的整数常量那一问 ────────────

fn d763_errs(src: &str) -> Vec<(u32, u32, String, String)> {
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
}

#[test]
fn d763_alignas_that_is_not_an_integer_constant_is_refused_with_gccs_sentence() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -c -O0`（`.work_tmp/st_d763/b/c1.sh`）。修前这些形**全部 `rc=0`
    // 落产物**（旧臂是 `if let Ok(v) = const_eval::eval(&e)`：折不出来就一声不响地不设对齐）。
    let sent = "requested alignment is not an integer constant".to_string();
    let cases: &[(&str, u32)] = &[
        ("int k = 2; _Alignas(k) int v;", 1),
        ("extern int e; _Alignas(e) int v;", 1),
        ("static int s = 8; _Alignas(s) int v;", 1),
        ("int *p; _Alignas(p) int v;", 1),
        ("int a[4]; _Alignas(a[1]) int v;", 1),
        ("int k = 2; _Alignas(k + 6) int v;", 1),
        ("const int c = 8; _Alignas(c) int v;", 1),
        ("int k = 2; _Alignas((1, 8)) int v;", 1),
        ("typedef int T; int k = 2; _Alignas(T) int v; _Alignas(k) int w;", 1),
        ("int k = 2; alignas(k) int v;", 1),
        ("int k = 2;\n_Alignas(k) int v;", 2),
        ("int a1 = 1;\nint a2 = 2;\nint k = 2; _Alignas(k) int v;", 3),
    ];
    assert!(cases.len() >= 10, "D763: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, line) in cases {
        assert_eq!(
            d763_errs(src),
            vec![(*line, 1u32, "E1143".to_string(), sent.clone())],
            "D763: 这一形的句子/落点不对: {src}"
        );
    }
}

#[test]
fn d763_accepted_alignments_are_not_touched_by_the_seat() {
    // 反证面：gcc 全收的那些形一枚都不许多拒（实测 `st_d763/b/c1.sh` 二本 + 三本的 gcc 侧）。
    let clean: &[&str] = &[
        "_Alignas(8) int v;",
        "_Alignas(0) int v;",
        // 原先这一格放的是 `_Alignas(1) int v;` —— 那是**记错了对面**：那一形 gcc 是拒的
        // （`1:17 ‘_Alignas’ specifiers cannot reduce alignment of ‘v’`，🟢 `D767` 的拒侧，
        // 实测 `st_d767/b/c1.sh` 的 `R1`）⇒ 收侧换成一枚真收的抬位形。
        "_Alignas(4) char v;",
        "_Alignas(2 + 6) int v;",
        "enum { E = 8 }; _Alignas(E) int v;",
        "enum { E = 8, F = 16 }; _Alignas(E) char a; _Alignas(F) char b;",
        "_Alignas(long) int v;",
        "_Alignas(sizeof (long)) int v;",
        "_Alignas(__alignof__ (long)) int v;",
        "typedef long L; _Alignas(L) int v;",
        "_Alignas(int) struct S { int a; } s;",
        "_Alignas(8) char b; int v;",
        "int k = 2; _Alignas(8) char pad; int v;",
        "_Alignas(32) char big; _Alignas(64) char bigger;",
        "alignas(16) char buf[4];",
    ];
    assert!(clean.len() >= 12, "D763: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(d763_errs(src), vec![], "D763: gcc 收的形被本站判死了: {src}");
    }
}

#[test]
fn d763_has_one_emitter_one_code_and_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d763_emit_align_not_const(").count(),
        1,
        "D763: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1143\"").count(), 1, "D763: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("requested alignment is not an integer constant")
            .count(),
        1,
        "D763: gcc 那句只许一抄本"
    );
    assert_eq!(
        code_only
            .matches("self.d763_emit_align_not_const(&d763_sp);")
            .count(),
        1,
        "D763: 发射实体只许一座（🟢 `D783` 站把两圈重复的臂抽成 `d783_take_alignas` ⇒ 2 → 1；\
             读者仍是三枚，见 🟢 `D783` 的形状本）"
    );
    assert_eq!(
        code_only
            .matches("let d763_sp = self.cur.span.clone();")
            .count(),
        1,
        "D763: 落点那一枚 span 只许在一处取（🟢 `D783` 抽座之后 2 → 1；三枚读者都走同一实体）"
    );
    assert_eq!(
        code_only
            .matches("crate::ir::d748_eats_comma_value(&e)")
            .count(),
        2,
        "D763: 值位 walk 的读者之一就是对齐位那一座，不许另立第二张逗号表\
             （🟢 `D783` 把两圈重复的臂抽成一座 ⇒ 对齐位的读法从两枚并成一枚，3 → 2）"
    );
}

// ── `D764`：块作用域的 `_Alignas` 是说明符 ────────────────────────

fn d764_diags(src: &str) -> Vec<(u32, u32, String, String)> {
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
}

#[test]
fn d764_block_scope_alignas_is_a_specifier_and_parses() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d764/b/c1.sh` 一本 + 三本）。修前这些形本站全判死：
    // `is_decl_start` 不认 `_Alignas` ⇒ 落进表达式语句那一路，报
    // `implicit declaration of ‘_Alignas’ (assumed int)` + `expected ‘;’, got KwInt`。
    let clean: &[&str] = &[
        "void f(void) { _Alignas(8) int v; (void)v; }",
        "void f(void) { int k = 2; _Alignas(8) int v; (void)v; (void)k; }",
        "void f(void) { _Alignas(long) char b; (void)b; }",
        "void f(void) { _Alignas(16) char buf[4]; (void)buf; }",
        "void f(void) { static _Alignas(16) int v; (void)v; }",
        "void f(void) { _Alignas(8) int a, b; (void)a; (void)b; }",
        "void f(void) { _Alignas(sizeof (long)) int v; (void)v; }",
        "void f(void) { enum { E = 16 }; _Alignas(E) int v; (void)v; }",
        "void f(void) { _Alignas(int) struct S { int a; } s; (void)s; }",
        "void f(void) { _Alignas(0) int v; (void)v; }",
        "void f(void) { _Alignas(8) int v = 3; (void)v; }",
        "void f(void) { alignas(8) int v; (void)v; }",
        "void f(void) { int _Alignas(8) v; (void)v; }",
        "typedef int T[4]; void f(void) { _Alignas(16) T t; (void)t; }",
        "_Thread_local _Alignas(8) int v;",
        "void f(void) { _Alignas(8) int v; { _Alignas(16) int w; (void)w; } (void)v; }",
    ];
    assert!(clean.len() >= 14, "D764: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(
            d764_diags(src),
            Vec::<(u32, u32, String, String)>::new(),
            "D764: gcc 收的块作用域形被本站判死: {src}"
        );
    }
}

#[test]
fn d764_block_scope_alignas_still_asks_the_constant_question() {
    // 接通说明符那半之后，🟢 `D763` 那一句在块作用域也照问（实测 gcc 单行形同句同位：行首列 1）。
    let sent = "requested alignment is not an integer constant".to_string();
    let cases: &[(&str, u32)] = &[
        ("void f(void) { int k = 2; _Alignas(k) int v; (void)v; }", 1),
        ("void f(void) { int *p; _Alignas(p) int v; (void)v; }", 1),
        ("void f(void) { extern int e; _Alignas(e) int v; (void)v; }", 1),
        ("void f(void) { int k = 2; _Alignas((1, 8)) int v; (void)v; }", 1),
        // 🔴 `D828` 之后补一枚声明：这一形要问的是 `alignas`（不带下划线）那一枚拼法在块作用域
        // 也照问常量那一问；从前 `k` 根本没声明，那一问被 🟢 `D828` 的新句抢在前面（实测
        // `alignas(k)` 无 `k` ⇒ gcc 只交 `‘k’ undeclared`、本站还多交一句 E1143 ⇒ 归新登的
        // error-mark 那一族 ⚪ 行）。
        ("void f(void) { int k; alignas(k) int v; (void)v; }", 1),
        ("void f(void) {\n  int k = 2;\n  _Alignas(k) int v;\n  (void)v;\n}", 3),
    ];
    assert!(cases.len() >= 5, "D764: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, line) in cases {
        assert_eq!(
            d764_diags(src),
            vec![(*line, 1u32, "E1143".to_string(), sent.clone())],
            "D764: 块作用域那一句的句子/落点不对: {src}"
        );
    }
}

#[test]
fn d764_opens_one_gate_and_leaves_d763_one_emitter() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("self.cur.text == \"_Alignas\"").count(),
        2,
        "D764: 语句位那一枚闸门 + 🟢 `D783` 的判据座一处（两圈重复的文本判据抽成一座 ⇒ 3 → 2）"
    );
    assert_eq!(
        code_only.matches("fn is_decl_start(&self)").count(),
        1,
        "D764: 声明起始那一问只许一座（闸门接进去，不另设第二判据）"
    );
    assert_eq!(
        code_only.matches("fn d763_emit_align_not_const(").count(),
        1,
        "D764: 那一句仍只一座发射（本站没设第二座）"
    );
    assert_eq!(code_only.matches("\"E1143\"").count(), 1, "D764: 一枚码一处分配");
}

// ── `D766`：对齐位折得出数但不是 2 的正幂 ────────────────────────

#[test]
fn d766_alignment_that_is_not_a_positive_power_of_two_is_refused_with_gccs_sentence() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d766/b/c1.sh` 一本 + 三本，读数 `pre2_c1.log` → `post_c1.log`）。
    // 修前这些形**全部 `rc=0` 落产物**（旧臂只问 `v > 0`：正数一律收下当对齐）。
    let sent = |v: &str| format!("requested alignment ‘{v}’ is not a positive power of 2");
    let cases: &[(&str, u32, &str)] = &[
        ("_Alignas(3) int v;", 1, "3"),
        ("_Alignas(-8) int v;", 1, "-8"),
        ("_Alignas(6) int v;", 1, "6"),
        ("_Alignas(2 + 3) int v;", 1, "5"),
        ("_Alignas(100) int v;", 1, "100"),
        ("_Alignas(12) char v;", 1, "12"),
        ("_Alignas(3) int v, w;", 1, "3"),
        ("int k = 2; _Alignas(3) char v;", 1, "3"),
        ("void f(void) { _Alignas(3) int v; (void)v; }", 1, "3"),
        ("enum { E = 12 }; _Alignas(E * 1) int v;", 1, "12"),
        ("_Alignas(2 + 2) _Alignas(2 + 4) int v;", 1, "6"),
    ];
    assert!(cases.len() >= 10, "D766: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, line, v) in cases {
        let got = d764_diags(src);
        assert_eq!(
            got,
            vec![(*line, 1u32, "E1144".to_string(), sent(v))],
            "D766: 这一形的句子/落点不对: {src}"
        );
    }
    // 两枚 `_Alignas` 各问一次（实测 gcc 两句同位）
    assert_eq!(
        d764_diags("_Alignas(6) _Alignas(3) int v;"),
        vec![
            (1u32, 1u32, "E1144".to_string(), sent("6")),
            (1u32, 1u32, "E1144".to_string(), sent("3")),
        ],
        "D766: 两枚说明符各问一次，不许并成一句"
    );
}

#[test]
fn d766_powers_of_two_and_the_default_stay_clean() {
    // 反证面：2 的正幂、`_Alignas(0)`（默认对齐）、类型形、下钻算术 —— 一枚都不许多拒。
    let clean: &[&str] = &[
        "_Alignas(1) char v;",
        "_Alignas(2) short v;",
        "_Alignas(4) int v;",
        "_Alignas(8) long v;",
        "_Alignas(0) int v;",
        "_Alignas(0) char v;",
        "_Alignas(1024) char v;",
        "_Alignas(1 << 10) char v;",
        "_Alignas(2 + 2) int v;",
        "_Alignas(64) struct S { char a; } s;",
        "_Alignas(16) union U { int a; } u;",
        "void f(void) { _Alignas(8) int v; (void)v; }",
        "void f(void) { _Alignas(1024) char buf[4]; (void)buf; }",
        "static _Alignas(32) int v;",
        "_Alignas(2) _Alignas(8) int v;",
        "_Alignas(long long) long long v;",
        "enum { E = 16 }; _Alignas(E) int v;",
    ];
    assert!(clean.len() >= 14, "D766: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(
            d764_diags(src),
            Vec::<(u32, u32, String, String)>::new(),
            "D766: gcc 收的形被本站判死: {src}"
        );
    }
}

#[test]
fn d766_shares_the_landing_with_d763_and_has_one_emitter_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("fn d766_emit_align_not_power_of_two(")
            .count(),
        1,
        "D766: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1144\"").count(), 1, "D766: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("requested alignment ‘{}’ is not a positive power of 2")
            .count(),
        1,
        "D766: 那句带值的句子只许一抄本"
    );
    assert_eq!(
        code_only
            .matches("self.d766_emit_align_not_power_of_two(&d763_sp, v);")
            .count(),
        1,
        "D766: 发射实体只许一座（🟢 `D783` 抽座之后 2 → 1，两圈共用同一实体）"
    );
    // 落点那一枚事实**一处分配**：两句共用 `d763_align_landing`，`Span::range` 只许出现一次
    assert_eq!(
        code_only.matches("fn d763_align_landing(").count(),
        1,
        "D766: 对齐那两句的落点规则只许一座"
    );
    assert_eq!(
            code_only
                .matches("Span::range(sp.file(), sp.line, 1, 1)")
                .count(),
            3,
            "D766: 对齐那三句仍共用 `d763_align_landing` 那一座；另两座是 🟢 `D827` 的降档落点与 🔴 `D842` 的行首落点（各自判据、不并座）"
        );
    assert_eq!(
        code_only.matches("Self::d763_align_landing(sp)").count(),
        3,
        "D766: 发射位各读那一座落点一次；`D780` 站把上界那句也挂到同一枚事实上 ⇒ 三枚"
    );
    assert_eq!(
        code_only.matches("if v == 0 {").count(),
        1,
        "D766: `_Alignas(0)` 闭嘴那一格只许在一处（🟢 `D783` 抽座之后 2 → 1）"
    );
}

// ── `D780`：对齐的上界那一问 ──────────────────────────────────────

#[test]
fn d780_positive_power_of_two_above_the_maximum_is_refused() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d780/b/c1.sh`，读数 `post_c1.log`）。修前这些形静默进布局：
    // 小到 `rc=0` 落产物，大到撞本站自己的 OOM 护栏（`E1137 … allocating 4503599627371504 bytes`、
    // 进程 `Aborted (core dumped)`）。
    let sent = |v: i64| format!("requested alignment ‘{v}’ exceeds maximum 268435456");
    let cases: &[(&str, i64)] = &[
        ("_Alignas(536870912) int v;", 536870912),
        ("_Alignas(2147483648) int v;", 2147483648),
        ("_Alignas(268435456 * 2) int v;", 536870912),
        ("_Alignas(1073741824) char buf[4];", 1073741824),
        ("_Alignas(1 << 29) int v;", 536870912),
        ("_Alignas(1L << 33) char w;", 8589934592),
        ("_Alignas(4503599627370496) int v;", 4503599627370496),
        ("_Alignas(1099511627776) char v;", 1099511627776),
        ("void f(void) { _Alignas(536870912) int v; (void)v; }", 536870912),
        ("static _Alignas(536870912) int v;", 536870912),
    ];
    assert!(cases.len() >= 8, "D780: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, v) in cases {
        assert_eq!(
            d764_diags(src),
            vec![(1u32, 1u32, "E1145".to_string(), sent(*v))],
            "D780: 这一形的句子/落点不对: {src}"
        );
    }
}

#[test]
fn d780_the_power_of_two_question_runs_first_and_the_two_are_per_specifier() {
    // 实测先后：既超界又不是正幂的那些数，gcc 交的是 🟢 `D766` 那一句（不是本句）。
    let pow2 = |v: i64| format!("requested alignment ‘{v}’ is not a positive power of 2");
    for (src, v) in [
        ("_Alignas(3000000000) int v;", 3000000000i64),
        ("_Alignas(536870913) int v;", 536870913),
        ("_Alignas(2147483651) int v;", 2147483651),
    ] {
        assert_eq!(
            d764_diags(src),
            vec![(1u32, 1u32, "E1144".to_string(), pow2(v))],
            "D780: 先后不对（正幂那一问要在前）: {src}"
        );
    }
    // 两枚说明符各问各的（实测 gcc 两句：`‘3’` 是正幂问、`‘536870912’` 是上界问）
    assert_eq!(
        d764_diags("_Alignas(3) int v; _Alignas(536870912) int w;"),
        vec![
            (1u32, 1u32, "E1144".to_string(), pow2(3)),
            (
                1u32,
                1u32,
                "E1145".to_string(),
                "requested alignment ‘536870912’ exceeds maximum 268435456".to_string()
            ),
        ],
        "D780: 两枚 `_Alignas` 各问一次，不许互相吞"
    );
}

#[test]
fn d780_the_maximum_itself_and_everything_below_stay_clean() {
    let clean: &[&str] = &[
        "_Alignas(268435456) char v;",
        "_Alignas(268435456) char b;",
        "_Alignas(1 << 27) char v;",
        "_Alignas(65536) char v;",
        "_Alignas(4096) int v;",
        "void f(void) { _Alignas(1048576) char b; (void)b; }",
        "static _Alignas(268435456) char v;",
        "_Alignas(268435456) struct S { char a; } s;",
        "enum { M = 1048576 }; _Alignas(M) char v;",
        "void f(void) { _Alignas(268435456) int v; (void)v; }",
    ];
    assert!(clean.len() >= 8, "D780: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(
            d764_diags(src),
            Vec::<(u32, u32, String, String)>::new(),
            "D780: gcc 收的形被本站判死: {src}"
        );
    }
}

#[test]
fn d780_has_one_emitter_two_readers_and_one_copy_of_the_bound() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d780_emit_align_exceeds_max(").count(),
        1,
        "D780: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1145\"").count(), 1, "D780: 一枚码一处分配");
    assert_eq!(code_only.matches("exceeds maximum {}").count(), 1, "D780: 那句只许一抄本");
    assert_eq!(
        code_only.matches("268435456").count(),
        1,
        "D780: 上界那枚数字只许一处分配（问它一次、印它一次都走 `d780_max_align`）"
    );
    assert_eq!(
        code_only
            .matches("self.d780_emit_align_exceeds_max(&d763_sp, v);")
            .count(),
        1,
        "D780: 发射实体只许一座（🟢 `D783` 抽座之后 2 → 1）"
    );
    assert_eq!(
        code_only.matches("v > Self::d780_max_align()").count(),
        1,
        "D780: 那一问只许在一处（🟢 `D783` 抽座之后 2 → 1），不许别处再问"
    );
    assert_eq!(
        code_only.matches("Self::d763_align_landing(sp)").count(),
        3,
        "D780: 三句对齐的话共用同一枚落点（D763 / D766 / D780）"
    );
}

// ── `D767`：`_Alignas` 不许把对齐降低 ─────────────────────────────

/// 那句报文（打印位只许一处，故书本也只用这一座构造器）。
fn d767_sent(name: &str) -> String {
    format!("‘_Alignas’ specifiers cannot reduce alignment of ‘{name}’")
}

#[test]
fn d767_asking_less_than_the_natural_alignment_is_refused() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d767/b/c1.sh`，读数 `post_c1.log`）。
    // 修前这些形**一句不交且 `rc=0` 落产物**（16 形红线）；落点是声明符名那一枚 token。
    let cases: &[(&str, u32, &str)] = &[
        ("_Alignas(1) int v;", 17, "v"),
        ("_Alignas(2) int v;", 17, "v"),
        ("_Alignas(1) int v = 0;", 17, "v"),
        ("_Alignas(1) long v;", 18, "v"),
        ("_Alignas(1) long double v;", 25, "v"),
        ("_Alignas(1) extern int v;", 24, "v"),
        ("_Alignas(1) _Thread_local int v;", 31, "v"),
        ("_Alignas(2) _Atomic int v;", 25, "v"),
        ("_Alignas(1) int arr[4];", 17, "arr"),
        ("void f(void) { _Alignas(1) int v; (void)v; }", 32, "v"),
        ("void f(void) { static _Alignas(1) int v; (void)v; }", 39, "v"),
        ("struct S { _Alignas(1) int a; };", 28, "a"),
        ("union U { _Alignas(1) long a; };", 28, "a"),
        ("struct L { long l; }; _Alignas(1) struct L s;", 44, "s"),
        ("enum E { X }; _Alignas(1) enum E v;", 34, "v"),
        ("typedef int T; _Alignas(1) T v;", 30, "v"),
        ("typedef int A[4]; _Alignas(1) A v;", 33, "v"),
        ("_Alignas(char) int v;", 20, "v"),
        ("void f(void) { _Alignas(char) int v; (void)v; }", 35, "v"),
        ("struct S { _Alignas(char) int a; };", 31, "a"),
        // 声明符**之后**的属性不参与那一问（实测 gcc 照样一句）⇒ 索取值必须单独一枚载体。
        ("_Alignas(1) int v __attribute__((aligned(8)));", 17, "v"),
        // 类型自己的对齐被属性抬上去 ⇒ 天然对齐那张表要读得到它。
        (
            "struct __attribute__((aligned(32))) L1 { long l; }; _Alignas(1) struct L1 s;",
            75,
            "s",
        ),
    ];
    assert!(cases.len() >= 16, "D767: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, col, name) in cases {
        assert_eq!(
            d764_diags(src),
            vec![(1u32, *col, "E1146".to_string(), d767_sent(name))],
            "D767: 这一形的句子/落点不对: {src}"
        );
    }
}

#[test]
fn d767_asking_at_least_the_natural_alignment_stays_clean() {
    let clean: &[&str] = &[
        "_Alignas(4) int v;",
        "_Alignas(8) char v;",
        "_Alignas(0) int v;",
        "_Alignas(int) char v;",
        "_Alignas(long double) int v;",
        "_Alignas(4) short v;",
        "_Alignas(8) _Complex double v;",
        "struct P { char a; int b; } __attribute__((packed)); _Alignas(1) struct P p;",
        "_Alignas(8) int v __attribute__((aligned(1)));",
        "_Alignas(1) _Alignas(8) int v;",
        // 反序那一形同样要**先并成最大**：last-wins 的载体在这里会假拒（`L2` 腿的判据）。
        "_Alignas(8) _Alignas(1) int v;",
        "void f(void) { _Alignas(8) int v; (void)v; }",
        "struct S { _Alignas(8) long a; };",
        "_Alignas(16) struct Q { char c; } q;",
        "int v; _Alignas(4) int w;",
        // 无名那一位不问（实测 gcc 只交 `declaration does not declare anything` 那枚警告，
        // 见 ⚪ `D784`）⇒ 本站在无名位也不许开口点名。
        "struct S { _Alignas(1) int; };",
    ];
    assert!(clean.len() >= 10, "D767: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(
            d764_diags(src),
            Vec::<(u32, u32, String, String)>::new(),
            "D767: gcc 收的形被本站判死: {src}"
        );
    }
}

#[test]
fn d767_asks_once_per_declarator_and_only_about_the_max_of_the_specifiers() {
    // 逐枚声明符各一句（实测 `_Alignas(1) int v, w;` ⇒ `1:17` 与 `1:20`）。
    assert_eq!(
        d764_diags("_Alignas(1) int v, w;"),
        vec![
            (1u32, 17u32, "E1146".to_string(), d767_sent("v")),
            (1u32, 20u32, "E1146".to_string(), d767_sent("w")),
        ],
        "D767: 声明符要逐枚各问，不许并成一句"
    );
    // 多枚 `_Alignas` 先取最大值再问一次（实测两句都不交，只一句在名上）。
    for src in [
        "_Alignas(1) _Alignas(1) int v;",
        "_Alignas(2) _Alignas(1) int v;",
    ] {
        assert_eq!(
            d764_diags(src),
            vec![(1u32, 29u32, "E1146".to_string(), d767_sent("v"))],
            "D767: 索取值要先并成最大再问: {src}"
        );
    }
    // 与其它两问同场：坏的那一枚不喂载体，有效的那一枚照样问降位。
    assert_eq!(
        d764_diags("_Alignas(1) _Alignas(3) int v;"),
        vec![
            (
                1u32,
                1u32,
                "E1144".to_string(),
                "requested alignment ‘3’ is not a positive power of 2".to_string()
            ),
            (1u32, 29u32, "E1146".to_string(), d767_sent("v")),
        ],
        "D767: 非正幂那枚被弃掉之后，剩下的 1 照样要问降位"
    );
    assert_eq!(
        d764_diags("_Alignas(1) _Alignas(536870912) int v;"),
        vec![
            (
                1u32,
                1u32,
                "E1145".to_string(),
                "requested alignment ‘536870912’ exceeds maximum 268435456".to_string()
            ),
            (1u32, 37u32, "E1146".to_string(), d767_sent("v")),
        ],
        "D767: 超界那枚被弃掉之后，剩下的 1 照样要问降位"
    );
}

#[test]
fn d767_has_one_emitter_a_single_carrier_and_a_landing_of_its_own() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d767_emit_align_reduces(").count(),
        1,
        "D767: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1146\"").count(), 1, "D767: 一枚码一处分配");
    assert_eq!(
        code_only.matches("cannot reduce alignment of").count(),
        1,
        "D767: 那句只许一抄本"
    );
    // 载体只在一处被写（`max` 一笔），喂它的是 `_Alignas` 那一座的两次调用（常量形与类型形各一枚）。
    assert_eq!(
        code_only
            .matches("attrs.alignas_asked = Some(attrs.alignas_asked.unwrap_or(0).max(v));")
            .count(),
        1,
        "D767: 索取值并最大那一笔只许一处"
    );
    assert_eq!(
            code_only.matches("Self::d767_note_alignas_asked(").count(),
            2,
            "D767: 喂这枚载体的实体只许两回（常量形 + 类型形各一枚；🟢 `D783` 把两圈重复的臂抽成一座 ⇒ 4 → 2）。\
             属性与 __declspec 仍不许喂这一格"
        );
    assert_eq!(
        code_only
            .matches("self.decl_attrs.alignas_asked.take()")
            .count(),
        1,
        "D767: 成员位读那枚载体只许一处"
    );
    assert_eq!(
        code_only
            .matches("self.d767_ask_decls(attrs.alignas_asked, &ds);")
            .count(),
        2,
        "D767: 对象那一圈只许两枚读者（`parse_decl` 的两条声明符循环）"
    );
    // 落点与那三句**不同位**：本站落在声明符名上，不许并到「行首列 1」那一座。
    assert_eq!(
        code_only.matches("Self::d763_align_landing(sp)").count(),
        3,
        "D767: 降位那句没并进去（仍是 🟢 D763/D766/D780 三句共用那一座）"
    );
}

// ── `D785`：`__alignof__(对象)` 读声明的那一枚对齐 ─────────────────

/// 读出一枚声明的初值被折成的整型字面量（剥掉 `Cast`）。
/// 本站那一问的证据面就在**折出来的那个数**上 ⇒ 本尺不数句子，数数。
fn d785_init_int(src: &str, want: &str) -> Option<i128> {
    let (prog, _diags) = super::parse_with_opts(
        src.as_bytes(),
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    for d in &prog.decls {
        if let crate::ast::Decl::Var(v) = d {
            if v.name.name != want {
                continue;
            }
            let mut e = v.init.as_ref()?;
            loop {
                match e {
                    crate::ast::Expr::Cast { e: inner, .. } => e = inner,
                    crate::ast::Expr::Int { v: n, .. } => return Some(*n),
                    _ => return None,
                }
            }
        }
    }
    None
}

#[test]
fn d785_alignof_an_object_answers_the_declared_alignment() {
    // 尺 = gcc 15.3.0 编译+链接+跑（`.work_tmp/st_d765/b/q1.sh`，`pre_q1.log` → `post_q1.log`）。
    // 修前十形全答**类型的**对齐（`_Alignas(32) char b;` ⇒ 1 而不是 32）。
    let cases: &[(&str, i128)] = &[
        ("_Alignas(32) char b; int n = __alignof__(b);", 32),
        ("_Alignas(8) int arr[3]; int n = __alignof__(arr);", 8),
        ("_Alignas(long double) char c; int n = __alignof__(c);", 16),
        ("_Alignas(16) _Thread_local char t; int n = __alignof__(t);", 16),
        ("_Alignas(16) char m; int n = __alignof__(m);", 16),
        ("__attribute__((aligned(64))) char g; int n = __alignof__(g);", 64),
        // 属性可以**降低**这一问（实测 gcc 答 1、尺寸仍是 4）⇒ 生效值不是 `max`。
        ("__attribute__((aligned(1))) int x; int n = __alignof__(x);", 1),
        // 查询值被喂回说明符：那一枚也得跟着对。
        (
            "_Alignas(32) char b; _Alignas(__alignof__(b)) char c2; int n = __alignof__(c2);",
            32,
        ),
        // 没写声明的那一枚不许被带坏。
        ("int x; int n = __alignof__(x);", 4),
        ("struct S { int a; } s; int n = __alignof__(s);", 4),
        ("char c; int n = __alignof__(c);", 1),
        // 本子里**没有** `typedef int A[4] __attribute__((aligned(2))); A z;`（gcc 答 2、本站答 4）：
        // 贴在 typedef 上的属性不进类型也不进对象 ⇒ 那是另一格，见 🔴 `D790`。
    ];
    assert!(cases.len() >= 10, "D785: 查询本不许空转（本数 {} 枚）", cases.len());
    for (src, want) in cases {
        assert_eq!(d785_init_int(src, "n"), Some(*want), "D785: 这一形折出来的数不对: {src}");
    }
}

#[test]
fn d785_folds_only_the_object_name_and_leaves_the_other_shapes_as_expressions() {
    // 这枚表只接「对象名」那一格。类型形、`sizeof`、没名字可查的那一枚都必须
    // **还是表达式**（被折成字面量就说明本站越界把它们也劫了）⇒ `d785_init_int` 读不出 `Int` 才算对。
    for src in [
        "int n = __alignof__(int);",
        "int n = _Alignof(long double);",
        "int n = sizeof (int);",
        "_Alignas(32) char b; int n = sizeof (b);",
        "struct S { char x; } s; int n = sizeof (s);",
        "int n = __alignof__(undeclared_thing);",
    ] {
        assert_eq!(
            d785_init_int(src, "n"),
            None,
            "D785: 这一形不许被折成字面量（本站只补对象名那一格）: {src}"
        );
    }
    // 反向对照：同一段里对象名那一格确实被折了 —— 上面那些 `None` 不是因为整座表没生效。
    assert_eq!(
        d785_init_int("_Alignas(32) char b; int n = __alignof__(b);", "n"),
        Some(32),
        "D785: 反证面要有牙（本形的对象名那一格必须被折出 32）"
    );
}

#[test]
fn d785_has_one_table_two_readers_and_one_fold_site() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("var_alignments: HashMap<String, Vec<(usize, usize)>>")
            .count(),
        1,
        "D789: 那张表只许一处声明，且必须是按块身份叠层的层栈"
    );
    assert_eq!(
        code_only
            .replace(char::is_whitespace, "")
            .matches("self.var_alignments.get(name.name.as_str())")
            .count(),
        1,
        "D785: 折那一位只许一处读表"
    );
    assert_eq!(
        code_only
            .matches("self.locals.has_scope(*scope_id)")
            .count(),
        1,
        "D789: 读表必须按「块身份仍在作用域栈上」筛层"
    );
    assert_eq!(
        code_only.matches(".push((scope_id, eff));").count(),
        1,
        "D789: 记表必须叠层而不是按名字覆盖"
    );
    assert_eq!(
        code_only
            .matches("self.d785_note_var_alignments(&ds);")
            .count(),
        2,
        "D785: 只许两枚读者（`parse_decl` 的两条声明符循环）"
    );
    assert_eq!(
        code_only
            .matches("let eff = v.alignment.unwrap_or_else(|| v.ty.align()).max(1);")
            .count(),
        1,
        "D785: 生效对齐那一枚判据只许一笔"
    );
    assert_eq!(
        code_only.matches("fn d785_note_var_alignments(").count(),
        1,
        "D785: 记表只许一座"
    );
}

// ── `D778`：块作用域 `_Thread_local` 既无 `static` 也无 `extern` ────

#[test]
fn d778_function_scope_thread_local_without_static_is_refused() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d778/b/c1.sh`，`pre_c1.log` → `post_c1.log`）。
    // 修前这九形一句不交且 `rc=0` 落产物（红线）。落点=声明符名那一枚 token。
    let sent = |name: &str, kw: &str| {
        format!("function-scope ‘{name}’ implicitly auto and declared ‘{kw}’")
    };
    let cases: &[(&str, u32, &str)] = &[
        ("void f(void) { _Thread_local int v; (void)v; }", 34, "v"),
        ("void f(void) { _Alignas(8) _Thread_local int v; (void)v; }", 46, "v"),
        ("void f(void) { _Thread_local int v = 1; (void)v; }", 34, "v"),
        ("void f(void) { __thread int v; (void)v; }", 29, "v"),
        ("void f(void) { _Thread_local _Alignas(16) char c; (void)c; }", 48, "c"),
        ("typedef int T; void f(void) { _Thread_local T v; (void)v; }", 47, "v"),
        ("void f(void) { _Thread_local int v; } int main(void){f();return 0;}", 34, "v"),
        ("void f(void) { _Thread_local long arr[4]; (void)arr; }", 35, "arr"),
        (
            "struct S { int a; }; void f(void) { _Thread_local struct S s; (void)s; }",
            60,
            "s",
        ),
    ];
    assert!(cases.len() >= 8, "D778: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, col, name) in cases {
        let want_thread = src.contains("__thread");
        let kw = if want_thread { "__thread" } else { "_Thread_local" };
        assert_eq!(
            d764_diags(src),
            vec![(1u32, *col, "E1147".to_string(), sent(name, kw))],
            "D778: 这一形的句子/落点不对: {src}"
        );
    }
    // 逐枚声明符各一句（实测 gcc 两句，`1:34` 与 `1:37`）。
    assert_eq!(
        d764_diags("void f(void) { _Thread_local int v, w; }"),
        vec![
            (1u32, 34u32, "E1147".to_string(), sent("v", "_Thread_local")),
            (1u32, 37u32, "E1147".to_string(), sent("w", "_Thread_local")),
        ],
        "D778: 声明符要逐枚各问，不许并成一句"
    );
}

#[test]
fn d778_the_surviving_storage_classes_and_file_scope_stay_clean() {
    let clean: &[&str] = &[
        "void f(void) { static _Thread_local int v; (void)v; }",
        "void f(void) { _Thread_local static int v; (void)v; }",
        "void f(void) { extern _Thread_local int v; }",
        "void f(void) { _Thread_local extern int v; }",
        "_Thread_local int v;",
        "__thread int v;",
        "_Thread_local int v, w;",
        "void f(void) { _Thread_local; }",
        "void f(void) { int v; (void)v; }",
        "void f(void) { static int v; (void)v; }",
        "_Thread_local _Alignas(32) char pool[64];",
        "void f(void) { _Alignas(8) int v; (void)v; }",
    ];
    assert!(clean.len() >= 10, "D778: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        let hits: Vec<_> = d764_diags(src)
            .into_iter()
            .filter(|d| d.2 == "E1147")
            .collect();
        assert!(hits.is_empty(), "D778: gcc 收的形被本站判死: {src} -> {hits:?}");
    }
}

#[test]
fn d778_the_sentence_names_the_spelling_gcc_prints() {
    // 实测拼法：`__thread` 点名 `‘__thread’`；C23 的 `thread_local` 与 `_Thread_local` 都点名
    // `‘_Thread_local’`（与 🟢 `D679` 那条「相容表也这样并」同格）。
    assert_eq!(
        d764_diags("void f(void) { __thread int v; (void)v; }"),
        vec![(
            1u32,
            29u32,
            "E1147".to_string(),
            "function-scope ‘v’ implicitly auto and declared ‘__thread’".to_string()
        )],
        "D778: `__thread` 那一枚要点名 `__thread`"
    );
    assert_eq!(
        d764_diags("void f(void) { thread_local int v; (void)v; }"),
        vec![(
            1u32,
            33u32,
            "E1147".to_string(),
            "function-scope ‘v’ implicitly auto and declared ‘_Thread_local’".to_string()
        )],
        "D778: C23 的 `thread_local` 要点名 `_Thread_local`（实测 gcc 如此）"
    );
}

#[test]
fn d778_has_one_emitter_two_readers_and_one_spelling_bit() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("fn d778_emit_implicit_auto_thread_local(")
            .count(),
        1,
        "D778: 那一句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1147\"").count(), 1, "D778: 一枚码一处分配");
    assert_eq!(
        code_only.matches("implicitly auto and declared").count(),
        1,
        "D778: 那句只许一抄本"
    );
    assert_eq!(
        code_only
            .matches("self.d778_ask_decls(&ds, storage.tls_named_thread, storage.is_extern);")
            .count(),
        2,
        "D778: 只许两枚读者（`parse_decl` 的两条声明符循环）"
    );
    assert_eq!(
        code_only
            .matches("self.decl_storage.tls_named_thread = spelling == \"__thread\";")
            .count(),
        1,
        "D778: 拼法那一枚位只许一处写"
    );
    // 落点与 🟢 `D767` 同位（声明符名），不许并到「行首列 1」那一座。
    assert_eq!(
        code_only.matches("Self::d763_align_landing(sp)").count(),
        3,
        "D778: 本站那句没并进对齐那三句的落点（仍是 D763/D766/D780 三枚）"
    );
}

#[test]
fn d788_false_condition_is_a_hard_error_with_gccs_sentence() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d788/b/c1.sh`，`pre_c1.log` → `post_c1.log`）。
    // 修前这些形只交一枚警告 W0010 且 `rc=0` 落产物（红线：假收非法程序）。
    // 落点 = `_Static_assert` 那一枚 token（实测 `1:15` / `1:19` 那些位），不是条件、也不是消息。
    let sent = |m: &str| format!("static assertion failed: \"{m}\"");
    let cases: &[(&str, u32, &str)] = &[
        ("_Static_assert(0, \"boom\");", 1, "boom"),
        ("void f(void){ _Static_assert(0, \"in\"); }", 15, "in"),
        ("_Static_assert(2>3, \"cmp\");", 1, "cmp"),
        ("_Static_assert(1-1, \"arith\");", 1, "arith"),
        ("_Static_assert((int)(long)0, \"cast\");", 1, "cast"),
        ("_Static_assert(1 ? 0 : 1, \"tern\");", 1, "tern"),
        ("static_assert(0, \"c23\");", 1, "c23"),
        ("struct S { int a; _Static_assert(0, \"in-struct\"); };", 19, "in-struct"),
        ("enum { E = 4 }; _Static_assert(E == 5, \"e\");", 17, "e"),
        ("_Alignas(32) char b; _Static_assert(__alignof__(b) == 1, \"x\");", 22, "x"),
    ];
    assert!(cases.len() >= 9, "D788: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, col, msg) in cases {
        assert_eq!(
            d764_diags(src),
            vec![(1u32, *col, "E1148".to_string(), sent(msg))],
            "D788: 这一形的句子/落点不对: {src}"
        );
    }
    // 逐枚各问，不许并成一句（实测 gcc 两句 `1:1` 与 `1:26`）。
    assert_eq!(
        d764_diags("_Static_assert(0, \"b1\"); _Static_assert(0, \"b2\");"),
        vec![
            (1u32, 1u32, "E1148".to_string(), sent("b1")),
            (1u32, 26u32, "E1148".to_string(), sent("b2")),
        ],
        "D788: 两枚断言要各问一句，不许并"
    );
    // 同一句消息重复两形也各问（实测 gcc `1:1` 与 `1:28`）。
    assert_eq!(
        d764_diags("_Static_assert(0, \"boom\"); _Static_assert(0, \"boom\");").len(),
        2,
        "D788: 同消息的重复断言不许被并掉"
    );
}

#[test]
fn d788_true_conditions_and_the_accepted_spellings_are_not_refused() {
    // 收侧：gcc 全收（`rc=0` 落产物）。本站把降级撤成硬拒之后，最要命的反面是**反过来多拒**。
    let clean: &[&str] = &[
        "_Static_assert(1, \"ok\");",
        "_Static_assert(2 + 2 == 4);",
        "_Static_assert(2 > 1);",
        "_Static_assert(sizeof(int) == 4, \"sz\");",
        "struct S { char c; int n; }; _Static_assert(sizeof(struct S) >= 5, \"lay\");",
        "enum { E = 4 }; _Static_assert(E == 4, \"e\");",
        "_Alignas(32) char b; _Static_assert(__alignof__(b) == 32, \"al\");",
        "static_assert(1, \"c23\");",
        "void f(void){ _Static_assert(1, \"blk\"); }",
        "_Static_assert(1, \"a\" \"b\");",
        "char a[1]; _Static_assert(sizeof a, \"s\");",
        "_Static_assert(1, \"ok\"); int main(void){ return 0; }",
    ];
    assert!(clean.len() >= 10, "D788: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        let hits: Vec<_> = d764_diags(src)
            .into_iter()
            .filter(|d| d.2 == "E1148")
            .collect();
        assert!(
            hits.is_empty(),
            "D788: gcc 收的断言被本站判死了（过拒真程序）: {src} -> {hits:?}"
        );
    }
}

#[test]
fn d788_the_message_slot_is_the_only_difference_between_the_two_sentences() {
    // 无消息那一形交整句、**没有冒号**；带消息那一形才有 `: "msg"`。
    // 「没写消息」不许拿默认文本顶上（那是本站旧形做的事）。
    let bare = "static assertion failed".to_string();
    assert_eq!(
        d764_diags("_Static_assert(0);"),
        vec![(1u32, 1u32, "E1148".to_string(), bare.clone())],
        "D788: 无消息那一形只交整句"
    );
    assert_eq!(
        d764_diags("void f(void){ _Static_assert(0); }"),
        vec![(1u32, 15u32, "E1148".to_string(), bare)],
        "D788: 块作用域的无消息形也同句、落点仍是 token"
    );
    // 空消息是「写了」的一格：句子里要留 `: ""`（实测 gcc 如此）。
    assert_eq!(
        d764_diags("_Static_assert(0, \"\");"),
        vec![(1u32, 1u32, "E1148".to_string(), "static assertion failed: \"\"".to_string())],
        "D788: 空消息不等于没写消息"
    );
    // 相邻字面量先拼成一条，再进那句（拼接口径与 🟢 `D72` 那族一致，但那是 C++ 侧）。
    assert_eq!(
        d764_diags("_Static_assert(0, \"a\" \"b\" \"c\");"),
        vec![(1u32, 1u32, "E1148".to_string(), "static assertion failed: \"abc\"".to_string())],
        "D788: 消息位要按拼接后的文本点名"
    );
}

#[test]
fn d788_has_one_emitter_one_base_text_and_no_downgrade_left() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d788_emit_assert_failed(").count(),
        1,
        "D788: 那句只许一座发射"
    );
    assert_eq!(code_only.matches("\"E1148\"").count(), 1, "D788: 一枚码一处分配");
    assert_eq!(
        code_only.matches("\"static assertion failed\"").count(),
        1,
        "D788: 底文只许定义一处（其余都得读那枚常量）"
    );
    assert_eq!(
        code_only.matches("D788_ASSERT_BASE").count(),
        4,
        "D788: 一枚定义 + 三枚读者（发射两臂 + E0011 的默认文本）"
    );
    // 降级整条撤掉：那句不许再有第二枚码，也不许留下 W0010 的发射位。
    assert_eq!(
        code_only.matches("\"W0010\"").count(),
        0,
        "D788: 降级位必须拆干净，不许留「警告着继续」那条臂"
    );
    assert_eq!(
        code_only.matches("(evaluates to: {})\", message").count(),
        0,
        "D788: 那句的措辞不接本站自己的尾巴（gcc 那一句到此为止）"
    );
}

#[test]
fn d783_alignas_after_a_typedef_name_is_a_specifier() {
    // 尺 = gcc 15.3.0（`.work_tmp/st_d783/b/c1.sh`，`pre_c1.log` → `post_c1.log`：SAME 3 → 22、MISMATCH 18 → 3）。
    // 修前这些形本站交三句语法连锁（`expected type, got Number` + `expected type, got RParen` +
    // `type defaults to ‘int’`）且 `rc=1` **不落产物** = 过拒真程序。
    let accepted: &[&str] = &[
        "typedef int T; T _Alignas(4) v;",
        "typedef int T; T _Alignas(4) v = 1;",
        "typedef long L; L _Alignas(16) v;",
        "typedef int T; _Alignas(4) T v;",
        "typedef int T; T _Alignas(8) v[4];",
        "typedef int T; T _Alignas(T) v;",
        "struct S { int a; }; typedef struct S SS; SS _Alignas(8) s;",
        "typedef int T; T _Alignas(4) v, w;",
        "typedef unsigned char U8; U8 _Alignas(32) buf[64];",
        "typedef int T; extern T _Alignas(4) ev;",
        "typedef int T; static T _Alignas(4) sv;",
        "typedef int T; T _Alignas(268435456) big;",
        "typedef int T; T _Alignas(0) v;",
        "typedef int T; T alignas(4) v;",
        "typedef int T; const T _Alignas(8) cv;",
        "void f(void) { typedef int T; T _Alignas(32) v; (void)v; }",
        "typedef int T; T _Alignas(4);",
    ];
    assert!(accepted.len() >= 12, "D783: 收本不许空转（本数 {} 枚）", accepted.len());
    for src in accepted {
        assert_eq!(d764_diags(src), vec![], "D783: gcc 收的形在本站被判死或走偏: {src}");
    }
}

#[test]
fn d783_the_alignment_questions_still_fire_from_the_new_position() {
    // 换了座不许闭嘴：正幂问（🟢 D766）、上界问（🟢 D780）、降低问（🟢 D767）、非常量问（🟢 D763）
    // 都要在「typedef 名之后」这一格照交。落点口径与前置那一格逐字同。
    assert_eq!(
        d764_diags("typedef int T; T _Alignas(3) v;"),
        vec![(
            1u32,
            1u32,
            "E1144".to_string(),
            "requested alignment ‘3’ is not a positive power of 2".to_string()
        )],
        "D783: 正幂那一问在新位要照交、落点仍是行首列 1"
    );
    assert_eq!(
        d764_diags("typedef int T; T _Alignas(536870912) over;"),
        vec![(
            1u32,
            1u32,
            "E1145".to_string(),
            "requested alignment ‘536870912’ exceeds maximum 268435456".to_string()
        )],
        "D783: 上界那一问在新位要照交"
    );
    assert_eq!(
        d764_diags("typedef int T; T _Alignas(1) v;"),
        vec![(
            1u32,
            30u32,
            "E1146".to_string(),
            "‘_Alignas’ specifiers cannot reduce alignment of ‘v’".to_string()
        )],
        "D783: 降低那一问在新位要点名声明符名（列 30 = `v` 那一枚 token，实测 gcc `1:30`）"
    );
    // 操作数折不出 ⇒ 🟢 D763 那句。名字未声明那一形 gcc 先交 undeclared（那半自 🟢 `D828`
    // 起本站也交，实测 gcc 只那一句、本站还多一句 E1143 ⇒ 多句那一半归新登的 error-mark ⚪ 行）。
    assert_eq!(
        d764_diags("typedef int T; T _Alignas(x) bad;"),
        vec![
            (
                1u32,
                27u32,
                "E1156".to_string(),
                "‘x’ undeclared here (not in a function)".to_string()
            ),
            (
                1u32,
                1u32,
                "E1143".to_string(),
                "requested alignment is not an integer constant".to_string()
            )
        ],
        "D783: 名字未声明那一形现在两句（gcc 只前一句 ⇒ 后一句是 ⚪ 那族多句）"
    );
}

#[test]
fn d783_the_new_position_feeds_the_same_alignment_carrier() {
    // 那句不是「能吃掉就行」：索取值要真的进 `decl_attrs.alignment`，否则布局照旧 ⇒ 静默错值。
    // 判据走 🟢 D785 那把折尺（`__alignof__(对象)` 读声明写下的那一枚）。
    let cases: &[(&str, &str, i128)] = &[
        ("typedef int T; T _Alignas(64) v; int a = __alignof__(v);", "a", 64),
        ("typedef long L; L _Alignas(16) v; int a = __alignof__(v);", "a", 16),
        ("typedef int T; T _Alignas(T) v; int a = __alignof__(v);", "a", 4),
        ("typedef unsigned char U8; U8 _Alignas(32) v; int a = __alignof__(v);", "a", 32),
    ];
    assert!(cases.len() >= 4, "D783: 载体本不许空转（本数 {} 枚）", cases.len());
    for (src, name, want) in cases {
        assert_eq!(
            d785_init_int(src, name),
            Some(*want),
            "D783: 新位的索取值没进载体（布局会照旧）: {src}"
        );
    }
    // `_Alignas(0)`：实测两侧同收 = 问了但回落默认对齐（🟢 `D766` 站量的那一格），新位不许把它当 0 用。
    assert_eq!(
        d785_init_int("typedef int T; T _Alignas(0) v; int a = __alignof__(v);", "a"),
        Some(4),
        "D783: `_Alignas(0)` 回落默认对齐"
    );
    assert_eq!(
        d785_init_int("typedef int T; T _Alignas(8) v; int a = __alignof__(v);", "a"),
        Some(8),
        "D783: 抬高那一形在新位要真的抬起来"
    );
    // 反向一形（**没写** `_Alignas` 时不许凭空抬）：同一枚 typedef 名的自然对齐是 4。
    assert_eq!(
        d785_init_int("typedef int T; T v; int a = __alignof__(v);", "a"),
        Some(4),
        "D783: 不吃 `_Alignas` 时生效值仍是类型天然的 4（本站没把新位变成默认索取）"
    );
}

#[test]
fn d783_has_one_alignas_body_three_readers_and_one_guard() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d783_take_alignas(").count(),
        1,
        "D783: 吃 `_Alignas` 的实体只许一座"
    );
    assert_eq!(
        code_only.matches("self.d783_take_alignas();").count(),
        3,
        "D783: 三枚读者 —— 说明符的两圈 + typedef 名之后那一圈"
    );
    assert_eq!(
        code_only.matches("fn d783_alignas_ahead(").count(),
        1,
        "D783: 「这一枚是不是 alignas」的判据只许一处"
    );
    assert_eq!(
        code_only.matches("self.d783_alignas_ahead()").count(),
        3,
        "D783: 判据三枚读者 —— 两圈各一枚闸门 + typedef 那一圈的 while"
    );
    assert_eq!(
        code_only
            .matches("Self::d767_note_alignas_asked(&mut self.decl_attrs,")
            .count(),
        2,
        "D783: 索取值只从座里记两回（常量形与类型形各一枚），抽座后不许再翻倍"
    );
    assert_eq!(
        code_only.matches("Self::d763_align_landing(sp)").count(),
        3,
        "D783: 对齐那三句的落点座仍是三枚读者（本站没并座、也没多一枚）"
    );
    // 三问的发射位各一枚，抽座后不许变成两枚
    assert_eq!(
        code_only
            .matches("self.d766_emit_align_not_power_of_two(&d763_sp, v);")
            .count(),
        1,
        "D783: 正幂那一问只许一座发射"
    );
    assert_eq!(
        code_only
            .matches("self.d780_emit_align_exceeds_max(&d763_sp, v);")
            .count(),
        1,
        "D783: 上界那一问只许一座发射"
    );
    assert_eq!(
        code_only
            .matches("self.d763_emit_align_not_const(&d763_sp);")
            .count(),
        1,
        "D783: 非常量那一问只许一座发射"
    );
}

/// `D796` 的读数尺：同一枚源码跑两档 —— `is_c23` 真/假。
fn d796_diags(src: &str, is_c23: bool) -> Vec<(u32, u32, String, String)> {
    let (_program, diags) = super::parse_with_opts(
        src.as_bytes(),
        "t.c",
        super::ParseOptions {
            is_c23,
            ..Default::default()
        },
    );
    diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| (d.span.line, d.span.col, d.code.to_string(), d.msg.clone()))
        .collect()
}

/// 只取「断言那一问」的句子：证明非 C23 档根本没问，而不是证明它交了别的句。
fn d796_assert_fail_lines(src: &str, is_c23: bool) -> Vec<(u32, u32)> {
    d796_diags(src, is_c23)
        .into_iter()
        .filter(|(_, _, _, m)| m.starts_with("static assertion failed"))
        .map(|(l, c, _, _)| (l, c))
        .collect()
}

#[test]
fn d796_the_c23_spelling_asks_the_assertion_question_only_in_c23() {
    let false_forms = [
        "static_assert(0, \"f\");",
        "void f(void){ static_assert(0, \"b\"); }",
        "struct S { static_assert(0, \"m\"); int x; };",
        "static_assert(2 > 3, \"cmp\");",
    ];
    for src in false_forms {
        assert_eq!(
            d796_assert_fail_lines(src, true).len(),
            1,
            "D796: C23 档里 `static_assert` 必须真问条件：{src}"
        );
        assert!(
            d796_assert_fail_lines(src, false).is_empty(),
            "D796: 非 C23 档不许把 `static_assert` 当断言问（那是假收非法程序）：{src} ⇒ {:?}",
            d796_diags(src, false)
        );
    }
    // 同一段里两枚真断言：C23 一枚不问，非 C23 也不问（不许把「收」做成「半收」）。
    assert_eq!(d796_assert_fail_lines("static_assert(1, \"ok\");", true), vec![]);
}

#[test]
fn d796_a_non_c23_static_assert_still_names_an_ordinary_identifier() {
    // 反面（必须先量，否则本站会把「假收」换成「过拒」）：
    // 实测 gcc 15.3.0 `-std=gnu11`/`gnu17` 对这八形一律 `rc=0` 落产物（`post_c1.log` 的 R1–R11）。
    let forms = [
        "int static_assert = 1; int use(void){ return static_assert; }",
        "void static_assert(int x, const char *s);",
        "int static_assert(int a){ return a; }",
        "int static_assert; void f(void){ static_assert = 1; }",
        "struct static_assert { int a; }; struct static_assert s;",
        "int f(int static_assert){ return static_assert; }",
        "int static_assert_other = 1;",
        "void f(void){ struct S { int static_assert; }; }",
    ];
    for src in forms {
        assert_eq!(
            d796_diags(src, false),
            vec![],
            "D796: 非 C23 档里 `static_assert` 是普通标识符，gcc `rc=0`：{src}"
        );
    }
    // 一枚参数的形（C23 允许无消息）：实测 `S15` = gcc `gnu2x` `rc=0`、`S16` = gcc `gnu11` `rc=1`。
    assert_eq!(
        d796_diags("static_assert(1);", true),
        vec![],
        "D796: C23 的无消息断言仍要收 —— 旗只关拼法，不许把消息位一起吃掉"
    );
    assert!(
        d796_assert_fail_lines("static_assert(0);", false).is_empty(),
        "D796: 非 C23 的无消息形也不许问断言那一问"
    );
}

#[test]
fn d796_c23_keeps_the_landing_of_every_assertion_question() {
    // 🟢 `D788` 的落点口径不许因为本站换了闸门而变。
    assert_eq!(
        d796_diags("static_assert(0, \"file\");", true),
        vec![(1, 1, "E1148".to_string(), "static assertion failed: \"file\"".to_string())],
        "D796: C23 拼法在文件作用域的落点"
    );
    assert_eq!(
        d796_diags("void f(void){ static_assert(0, \"blk\"); }", true),
        vec![(1, 15, "E1148".to_string(), "static assertion failed: \"blk\"".to_string())],
        "D796: C23 拼法在块作用域的落点"
    );
    assert_eq!(
        d796_diags("struct S { static_assert(0, \"mem\"); int x; };", true),
        vec![(1, 12, "E1148".to_string(), "static assertion failed: \"mem\"".to_string())],
        "D796: C23 拼法在结构成员位的落点"
    );
    // 同一枚位置换回 `_Static_assert` 拼法：两档都问（旗只管 `static_assert` 那一枚拼法）。
    for flag in [true, false] {
        assert_eq!(
            d796_diags("_Static_assert(0, \"c11\");", flag),
            vec![(1, 1, "E1148".to_string(), "static assertion failed: \"c11\"".to_string())],
            "D796: `_Static_assert` 各模式都问（is_c23={flag}）"
        );
    }
    assert_eq!(d796_diags("static_assert(1, \"ok\");", true), vec![]);
}

#[test]
fn d796_has_one_predicate_three_readers_and_no_second_spelling_gate() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d796_static_assert_ahead(").count(),
        1,
        "D796: 「这一枚拼法是不是断言起始」的判据只许一处"
    );
    assert_eq!(
        code_only.matches("self.d796_static_assert_ahead()").count(),
        3,
        "D796: 三枚读者 —— 声明起始 / 结构成员位 / `is_type_start` 谓词"
    );
    assert_eq!(
        code_only.matches("\"static_assert\"").count(),
        1,
        "D796: C23 那一枚拼法只许在判据里出现一次 —— 再有一处就是又写死一枚不看旗的闸门"
    );
    assert_eq!(
        code_only
            .matches("self.opts.is_c23 && self.cur.text == \"static_assert\"")
            .count(),
        1,
        "D796: 模式旗只从判据里读一次"
    );
    // 语句位那一枚形只写 `_Static_assert`（本站没动它）：C23 的拼法走声明路径进断言。
    assert_eq!(
        code_only
            .matches("self.cur.kind == TokKind::Ident && self.cur.text == \"_Static_assert\"")
            .count(),
        1,
        "D796: 语句位那一枚 `if` 仍是单拼法 —— 本站没把它并成第二枚判据读者"
    );
}

/// `D802` 的读数尺：只取本站那一问（`E1149`），邻居问句由别的本钉。
fn d802_lines(src: &str) -> Vec<(u32, u32, String)> {
    d764_diags(src)
        .into_iter()
        .filter(|(_, _, code, _)| code == "E1149")
        .map(|(l, c, _, m)| (l, c, m))
        .collect()
}

#[test]
fn d802_alignas_on_a_function_declarator_is_refused_at_the_name() {
    // 逐形的列都是 `b/c1.sh` 与邻格量里 gcc 的同列（落点 = 函数名那一枚 token）。
    let cases: &[(&str, u32, &str)] = &[
        ("_Alignas(8) void f(void);", 18, "f"),
        ("typedef int T; T _Alignas(8) f(void);", 30, "f"),
        ("_Alignas(8) void f(void){}", 18, "f"),
        ("typedef int T; T _Alignas(8) f(void){return 0;}", 30, "f"),
        ("void f(void) { _Alignas(8) void g(void); }", 33, "g"),
        ("alignas(8) void f(void);", 17, "f"),
        ("extern _Alignas(8) void f(void);", 25, "f"),
        ("_Alignas(8) static inline void f(void){}", 32, "f"),
        // `_Alignas(0)`：🟢 `D766` 那一格让 0 在**对象**那一侧闭嘴，本站问的是「写过没有」⇒ 仍要问。
        ("_Alignas(0) void f(void);", 18, "f"),
        // typedef 出来的函数类型：树里落进 `Var`，gcc 照样点名（实测 `1:38`）。
        ("typedef int FT(void); FT _Alignas(8) f;", 38, "f"),
    ];
    for (src, col, name) in cases {
        assert_eq!(
            d802_lines(src),
            vec![(1u32, *col, format!("alignment specified for function ‘{name}’"))],
            "D802: `{src}` 的那一句只许一枚、落在名字那一枚 token 上"
        );
    }
    // 逐枚声明符各问一句（实测 `1:17` 与 `1:26` 两句）。
    assert_eq!(
        d802_lines("_Alignas(8) int f(void), g(void);"),
        vec![
            (1, 17, "alignment specified for function ‘f’".to_string()),
            (1, 26, "alignment specified for function ‘g’".to_string())
        ],
        "D802: 一条声明里的两枚函数声明符各问一句，不许并成一句"
    );
    assert_eq!(
        d802_lines("typedef int T; T _Alignas(8) f(void); typedef int U; U _Alignas(4) h(void);"),
        vec![
            (1, 30, "alignment specified for function ‘f’".to_string()),
            (1, 68, "alignment specified for function ‘h’".to_string())
        ],
        "D802: 两条声明各问一句（夹位在 typedef 名之后那一圈也要问 —— 🟢 `D783` 的座）"
    );
}

#[test]
fn d802_asks_its_own_question_once_even_where_the_tree_stores_a_function_in_a_var() {
    // `typedef int FT(void); FT _Alignas(8) f;` —— 树里落进 `Var`（类型是函数），本站那一句仍只一枚。
    assert_eq!(
        d802_lines("typedef int FT(void); FT _Alignas(8) f;"),
        vec![(1, 38, "alignment specified for function ‘f’".to_string())],
        "D802: typedef 的函数类型那一形只许一枚本站的句子"
    );
    // 实测缺口留档（**不在本站判据内**）：同一形里 🟢 `D767` 的「不许降低」也被问了一次
    // （`_Alignas(1)` ⇒ 本站两句 E1146 + E1149、gcc 只一句 E1149）⇒ 登 ⚪ `D810`。
    let two: Vec<String> = d764_diags("typedef int FT(void); FT _Alignas(1) f;")
        .into_iter()
        .map(|(_, _, code, _)| code)
        .collect();
    assert_eq!(
        two,
        vec!["E1146".to_string(), "E1149".to_string()],
        "D802: 这一形的多句是 ⚪ `D810` 的读数，本站不改它 —— 改了就不是本站那一问"
    );
}

#[test]
fn d802_objects_pointer_to_functions_and_attributes_are_not_asked() {
    // 反面：问的是「这一枚声明符**最终**是不是函数」，不是「这条声明里有没有函数」。
    let clean: &[&str] = &[
        "_Alignas(8) int v;",
        "typedef int T; T _Alignas(8) v;",
        "_Alignas(8) int arr[4];",
        "typedef int T; T _Alignas(16) v = 3;",
        "_Alignas(8) int (*fp)(void);",
        "typedef int T; T _Alignas(8) *vp;",
        "struct S { _Alignas(8) void (*op)(void); };",
        "__attribute__((aligned(8))) void f(void);",
        "__attribute__((aligned(8))) int v;",
        "void f(void) __attribute__((aligned(32)));",
        "_Alignas(8) int v; void f(void);",
        "typedef int FT(void); FT *fp;",
        "void f(void) { _Alignas(8) int v; (void)v; }",
    ];
    for src in clean {
        assert_eq!(d802_lines(src), vec![], "D802: 「不许多问」那一形被本站问掉了：{src}");
    }
}

#[test]
fn d802_the_question_is_independent_of_the_value_and_of_the_neighbours() {
    // 值非法（非正幂）时 gcc 两句各在其位：`1:1` 那句是 🟢 `D766`，`1:18` 那句是本站。
    let diags = d764_diags("_Alignas(3) void f(void);");
    assert_eq!(
        diags
            .iter()
            .map(|d| (d.0, d.1, d.2.clone()))
            .collect::<Vec<_>>(),
        vec![(1, 1, "E1144".to_string()), (1, 18, "E1149".to_string())],
        "D802: 本站那句不许顶掉 🟢 `D766` 那句，也不许并成一句"
    );
    // 上界那一问同理（🟢 `D780` 在前、本站在后，两枚各在其位）。
    assert_eq!(
        d764_diags("_Alignas(536870912) void f(void);")
            .iter()
            .map(|d| (d.0, d.1, d.2.clone()))
            .collect::<Vec<_>>(),
        vec![(1, 1, "E1145".to_string()), (1, 26, "E1149".to_string())],
        "D802: 超上界那一问与本站这一问各交一句（实测 gcc 也是 1:1 与 1:26 两句）"
    );
    // 「降低」那一问（🟢 `D767`）问的是对象 ⇒ 函数那一侧由本站这一句接手，两问不叠。
    assert_eq!(
        d802_lines("_Alignas(1) void f(void);"),
        vec![(1, 18, "alignment specified for function ‘f’".to_string())],
        "D802: 函数那一侧只交本站这一句（🟢 `D767` 那句问的是对象）"
    );
    // 这一枚断言由 **`D808` 站改判**：修前本站对 `_Alignas(8) _Thread_local void f(void);` 只交对齐那一句
    // （存储类那一问没人问 ⇒ 🔴 `D808`），当时钉的是「本站不多占别人的格」。`D808` 收下那一问之后
    // 同一形该交**两句**（实测 gcc 也是 `1:32` 两句：alignment specified + invalid storage class），
    // 于是这一枚从「只许一句」改判成「两句各归各座」—— 既不许顶替，也不许合并。
    let tls = d764_diags("_Alignas(8) _Thread_local void f(void);");
    assert_eq!(
        tls.iter().map(|d| d.2.as_str()).collect::<Vec<_>>(),
        vec!["E1149", "E0048"],
        "D802/D808: 对齐那一问与存储类那一问各交一句，同一列（实测 gcc 1:32 两句）"
    );
}

#[test]
fn d802_has_one_emitter_one_carrier_and_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d802_emit_align_on_function(").count(),
        1,
        "D802: 发射实体只许一座"
    );
    assert_eq!(code_only.matches("\"E1149\"").count(), 1, "D802: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("alignment specified for function")
            .count(),
        1,
        "D802: 那句底文只许出现在发射座里"
    );
    assert_eq!(
        code_only
            .matches("self.d802_emit_align_on_function(")
            .count(),
        2,
        "D802: 两枚声明符形状（`Func` 与「类型是函数的 `Var`」）各一读，别处不许再抄一句"
    );
    assert_eq!(code_only.matches("fn d802_ask_decls(").count(), 1, "D802: 读者实体只一座");
    assert_eq!(
            code_only.matches("self.d802_ask_decls(").count(),
            1,
            "D802: 读者位只一枚 —— tag 那一臂实测是空臂（摘掉它之后本尺 15 枚探针读数一字不差，见 legs5d.log）⇒ 不留空臂"
        );
    assert_eq!(
        code_only.matches("fn d802_is_function_declarator(").count(),
        1,
        "D802: 「最终是不是函数」的判据只一处"
    );
    // 载体：记笔一处、并合一处、读笔只从 `written` 读（`alignas_asked` 不许被本站读走）。
    assert_eq!(
        code_only
            .matches("self.decl_attrs.alignas_written = true;")
            .count(),
        1,
        "D802: 「写过」只从座里记一笔"
    );
    assert_eq!(
        code_only.matches("mb!(alignas_written);").count(),
        1,
        "D802: 并合只一笔（永不清除）"
    );
    assert_eq!(
        code_only
            .matches("self.d802_ask_decls(attrs.alignas_written")
            .count(),
        1,
        "D802: 两枚读者位各读一次载体"
    );
}

/// `D800` 的读数尺：把一枚初值表达式按编译期常量折出来（与 `sizeof`/`_Alignof` 在断言里走的是同一条折）。
fn d800_fold(src: &str, name: &str) -> Option<i128> {
    let (prog, diags) = super::parse_with_opts(
        src.as_bytes(),
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    assert!(
        diags
            .iter()
            .all(|d| d.sev != crate::diagnostics::Severity::Error),
        "D800: 尺子自己不许带错（{src}）：{:?}",
        diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
    );
    for d in &prog.decls {
        if let crate::ast::Decl::Var(v) = d {
            if v.name.name != name {
                continue;
            }
            let e = v.init.as_ref()?;
            return crate::const_eval::eval(e).ok();
        }
    }
    None
}

#[test]
fn d800_char8_t_reads_the_one_size_table() {
    // 修前实测（`.work_tmp/st_d800/pre_v1.log`）：这四枚分别答 4/4/16/4（`sizeof(struct S8)`）。
    let cases: &[(&str, &str, i128)] = &[
        ("int a = sizeof(char8_t);", "a", 1),
        ("int a = _Alignof(char8_t);", "a", 1),
        ("int a = sizeof(char8_t[4]);", "a", 4),
        ("int a = sizeof(char8_t *);", "a", 8),
        ("struct S8 { char8_t a; char8_t b; }; int s = sizeof(struct S8);", "s", 2),
        (
            "struct P8 { char8_t a; char8_t b; }; int o = __builtin_offsetof(struct P8, b);",
            "o",
            1,
        ),
        (
            "struct Q8 { char8_t a; int b; }; int o = __builtin_offsetof(struct Q8, b);",
            "o",
            4,
        ),
        ("struct Q8 { char8_t a; int b; }; int s = sizeof(struct Q8);", "s", 8),
        (
            "struct B8 { char8_t f : 3; char8_t g : 3; }; int s = sizeof(struct B8);",
            "s",
            1,
        ),
    ];
    for (src, name, want) in cases {
        assert_eq!(
            d800_fold(src, name),
            Some(*want),
            "D800: `{src}` 折出的不是 {want} —— `char8_t` 又在读另一张表"
        );
    }
}

#[test]
fn d800_the_other_specifiers_do_not_move() {
    // 同一张表的其余臂一枚都不许跟着动（腿 `L2` 的牙在这一枚本上：把臂换成 `Type::UChar` 尺寸不变、
    // 但 `unsigned`/`signed` 那一列与 `char16_t` 的臂都会被这枚本照出来）。
    let cases: &[(&str, &str, i128)] = &[
        ("int a = sizeof(char);", "a", 1),
        ("int a = sizeof(signed char);", "a", 1),
        ("int a = sizeof(unsigned char);", "a", 1),
        ("int a = sizeof(short);", "a", 2),
        ("int a = sizeof(unsigned short);", "a", 2),
        ("int a = sizeof(char16_t);", "a", 2),
        ("int a = sizeof(char32_t);", "a", 4),
        ("int a = sizeof(int);", "a", 4),
        ("int a = sizeof(unsigned);", "a", 4),
        ("int a = sizeof(long);", "a", 8),
        ("int a = sizeof(long long);", "a", 8),
        ("int a = sizeof(float);", "a", 4),
        ("int a = sizeof(double);", "a", 8),
        ("struct SC { char a; char b; }; int s = sizeof(struct SC);", "s", 2),
        ("struct S16 { char16_t a; char16_t b; }; int s = sizeof(struct S16);", "s", 4),
    ];
    for (src, name, want) in cases {
        assert_eq!(
            d800_fold(src, name),
            Some(*want),
            "D800: 邻居 `{src}` 被本站的改动带着走了（期望 {want}）"
        );
    }
}

#[test]
fn d800_the_resolved_type_is_char8_not_an_int_nor_a_uchar() {
    // 尺寸对上了还不够：那一枚臂必须**留下类型**。修前 `char8_t` 在 `resolve_base` 里掉进
    // `=> Type::Int`，于是 `sizeof` 与 `typeof` 两条读法同时错。
    let named = |src: &str| -> Vec<String> {
        let (prog, _d) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        prog.decls
            .iter()
            .filter_map(|d| match d {
                crate::ast::Decl::Var(v) => Some(v.ty.to_string()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(named("char8_t g;"), vec!["char8_t".to_string()]);
    // 组合形（`unsigned char8_t`）在**声明符位**就被拒（实测两侧同 `rc=1`，只差句子）⇒
    // 本枚本只钉「幸存下来的那一枚类型是 Char8」，组合那一族另登 🔴 `D812`。
    // 相邻两枚关键字各自的臂不受影响。
    assert_eq!(named("char16_t g;"), vec!["char16_t".to_string()]);
    assert_eq!(named("char32_t g;"), vec!["char32_t".to_string()]);
}

#[test]
fn d800_has_one_char8_arm_and_it_sits_before_the_implicit_int_default() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let seat = code
        .split("fn resolve_base(")
        .nth(1)
        .unwrap_or("")
        .split("\n    fn ")
        .next()
        .unwrap_or("")
        .to_string();
    let code_only: String = seat
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for arm in [
        "(Some(Type::Char8), ..) => Type::Char8,",
        "(Some(Type::Char16), ..) => Type::Char16,",
        "(_, false, 0, false) => Type::Int,",
    ] {
        assert_eq!(code_only.matches(arm).count(), 1, "D800: `resolve_base` 里 `{arm}` 只许一枚");
    }
    assert!(
        code_only.find("(Some(Type::Char8), ..)").unwrap()
            < code_only.find("(_, false, 0, false) => Type::Int").unwrap(),
        "D800: 那一枚臂必须在隐式 `int` 的默认之前 —— 放在之后就是死臂"
    );
}
/// `D808`：TLS 三枚拼法贴函数 declarator ⇒ 三臂各归各位，落点都是**名字那一枚 token**。
#[test]
fn d808_tls_on_function_asks_the_three_arms_at_the_name_token() {
    let refused: [(&str, bool, u32, &str, &str); 11] = [
        (
            "_Thread_local void f(void);",
            true,
            20,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "__thread void f(void);",
            true,
            15,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "thread_local void f(void);",
            true,
            19,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "_Thread_local void f(void) { }",
            true,
            20,
            "E1150",
            "function definition declared ‘_Thread_local’",
        ),
        (
            "__thread void f(void) { }",
            true,
            15,
            "E1150",
            "function definition declared ‘__thread’",
        ),
        (
            "thread_local void f(void) { }",
            true,
            19,
            "E1150",
            "function definition declared ‘_Thread_local’",
        ),
        (
            "extern _Thread_local void f(void);",
            true,
            27,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "static _Thread_local void f(void);",
            true,
            27,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "_Thread_local inline void f(void);",
            true,
            27,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "_Thread_local _Noreturn void f(void);",
            true,
            30,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "_Thread_local void f(int, void (*)(int));",
            true,
            20,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
    ];
    for (src, c23, col, code, msg) in refused {
        let got = d796_diags(src, c23);
        let hit = got.iter().find(|d| d.2 == code && d.1 == col);
        assert!(hit.is_some(), "{src}: 该在 1:{col} 交 {code}，实得 {got:?}");
        assert_eq!(hit.unwrap().3, msg, "{src}: 措辞不对");
        assert_eq!(got.len(), 1, "{src}: 只该交那一句，实得 {got:?}");
    }
    // 逐枚声明符各一句，不合并（实测 `_Thread_local void f(void), g(void);` ⇒ 两句，各指本枚名字）
    let two = d796_diags("_Thread_local void f(void), g(void);", true);
    assert_eq!(
        two.iter().map(|d| (d.1, d.2.as_str())).collect::<Vec<_>>(),
        vec![(20, "E0048"), (29, "E0048")],
        "D808: 多声明符该逐枚各一句"
    );
    // 函数 declarator 经 typedef 折出来也算函数（判据读类型，不读拼法）
    for (src, col, name) in [
        ("typedef void FT(void); _Thread_local FT fp;", 41, "fp"),
        ("struct S { int a; }; _Thread_local struct S f(void);", 45, "f"),
        // 🔴 `D816`（存储类写在**类型名之后**）由 🔴 `D937` 那枚排水一起收下：实测两档同读、
        // 只此一句、`rc=1` 不落产物（`.work_tmp/st_d937/now_forms_x_gnu23.txt` `X1`）。
        ("typedef int T; T _Thread_local f(void);", 32, "f"),
    ] {
        let got = d796_diags(src, true);
        assert!(
            got.iter().any(|d| d.2 == "E0048"
                && d.1 == col
                && d.3 == format!("invalid storage class for function ‘{name}’")),
            "{src}: 该在 1:{col} 指 ‘{name}’，实得 {got:?}"
        );
    }
    // 存储类夹在**类型名之后**那一臂从前到不了（本站先交三句语法错）⇒ 那一格 🔴 `D816`
    // 与 🔴 `D937` 共用同一枚排水，实测已收 ⇒ 上头那一圈按 gcc 同句同位钉住。

    // 块作用域那一格的两臂：没写 static/extern ⇒ D778 那句；写了 ⇒ invalid storage class
    let block = d796_diags("void g(void) { _Thread_local void f(void); }", true);
    assert_eq!(
        block
            .iter()
            .map(|d| (d.1, d.2.as_str()))
            .collect::<Vec<_>>(),
        vec![(35, "E1147")],
        "D808: 块作用域的函数 declarator 走 D778 那句"
    );
    assert_eq!(block[0].3, "function-scope ‘f’ implicitly auto and declared ‘_Thread_local’");
    for (src, col, code) in [
        ("void g(void) { extern _Thread_local void f(void); }", 42, "E0048"),
        ("void g(void) { static _Thread_local void f(void); }", 42, "E0048"),
        (
            "void g(void) { typedef void FT(void); extern _Thread_local FT fp; }",
            63,
            "E0048",
        ),
    ] {
        let got = d796_diags(src, true);
        assert!(
            got.iter().any(|d| d.2 == code
                && d.1 == col
                && d.3.contains("invalid storage class for function")),
            "{src}: 该在 1:{col} 交 {code}，实得 {got:?}"
        );
    }
    // `__thread` 拼写在块作用域点名 ‘__thread’（与 D778 同一套规矩）
    let bt = d796_diags("void g(void) { __thread void f(void); }", true);
    assert_eq!(bt[0].3, "function-scope ‘f’ implicitly auto and declared ‘__thread’");
    // 块作用域 + **经 typedef 折出的函数类型**：那一格 D778 的读者已经问过（它按 `Decl::Var`
    // + `v.is_thread_local` 问，与类型无关）⇒ 本站再问就是多占别人的格。本站曾交**两句** E1147，
    // gcc 一句 `1:56 function-scope ‘fp’ implicitly auto and declared ‘_Thread_local’`。
    let dup = d796_diags("void g(void) { typedef void FT(void); _Thread_local FT fp; }", true);
    assert_eq!(
        dup.iter().map(|d| (d.1, d.2.as_str())).collect::<Vec<_>>(),
        vec![(56, "E1147")],
        "D808: 块作用域的 typedef 函数类型归 D778 那一圈，本站不许问第二次"
    );
    // 块作用域 + 写了 `static`/`extern` 的 typedef 函数类型 ⇒ 回到本站那一臂（gcc 同形两句：
    // `invalid storage class` + `nested function ‘fp’ declared but never defined`，后一句属 🔴 `D817`）
    let bext =
        d796_diags("void g(void) { typedef void FT(void); extern _Thread_local FT fp; }", true);
    assert!(
        bext.iter().any(|d| d.2 == "E0048"
            && d.1 == 63
            && d.3 == "invalid storage class for function ‘fp’"),
        "D808: 块作用域写了 extern 的 typedef 函数类型该由本站问，实得 {bext:?}"
    );
    // tag 先行那一臂（`src/parser.rs` 的 `parse_decl` 里第二枚读者位）：三枚拼法 + 定义 +
    // 块作用域都该问，逐枚各一句。修前那一臂的说明符循环**吃掉 `_Thread_local` 却不记账**
    // ⇒ 本问整圈问不到（实测四形 `rc=0` 落产物，见 🔴 `D820` 的同一根子）。
    for (src, col, code, msg) in [
        (
            "struct S { int a; }; struct S _Thread_local f(void);",
            45,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "struct S { int a; }; struct S __thread f(void);",
            40,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "struct S { int a; }; struct S thread_local f(void);",
            44,
            "E0048",
            "invalid storage class for function ‘f’",
        ),
        (
            "struct S { int a; }; struct S _Thread_local v, g(void);",
            48,
            "E0048",
            "invalid storage class for function ‘g’",
        ),
        (
            "struct S { int a; }; struct S _Thread_local f(void) { return (struct S){0}; }",
            45,
            "E1150",
            "function definition declared ‘_Thread_local’",
        ),
        (
            "void g(void) { struct S { int a; }; struct S _Thread_local f(void); }",
            60,
            "E1147",
            "function-scope ‘f’ implicitly auto and declared ‘_Thread_local’",
        ),
    ] {
        let got = d796_diags(src, true);
        assert!(
            got.iter().any(|d| d.2 == code && d.1 == col && d.3 == msg),
            "{src}: 该在 1:{col} 交 {code}，实得 {got:?}"
        );
    }
}

/// `D820`：tag 打头那条声明里，`_Thread_local` 记的是**本条声明自己的**账。
/// 修前那一臂把 token 吃掉却不写 `storage.is_thread_local` ⇒ 对象静默落 `.data`/`.bss`
/// （跨线程共用一块，🟢 `D795` 的跨线程本在另一侧量过同一形状），函数侧的 🔴 `D808` 那一问也整圈落空。
#[test]
fn d820_tag_first_tls_storage_is_recorded_in_this_declaration() {
    for (src, name) in [
        ("struct S { int a; }; struct S _Thread_local v;", "v"),
        ("union U { int a; }; union U _Thread_local u;", "u"),
        ("enum E { EA }; enum E _Thread_local e;", "e"),
        ("struct S { int a; }; struct S __thread v;", "v"),
        ("struct S { int a; }; struct S _Thread_local v, w;", "w"),
    ] {
        let (prog, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        assert!(diags.is_empty(), "{src}: 合法 TLS 对象被多问 {diags:?}");
        let hit = prog
            .decls
            .iter()
            .find(|d| matches!(d, super::Decl::Var(v) if v.name.name == name));
        match hit {
            Some(super::Decl::Var(v)) => assert!(
                v.is_thread_local,
                "{src}: ‘{name}’ 没记进本条声明的 TLS 账 ⇒ 会静默落 .data/.bss"
            ),
            other => panic!("{src}: ‘{name}’ 没落成 Decl::Var，实得 {other:?}"),
        }
    }
    // C23 的 `thread_local` 拼法在同一臂（gcc `struct S thread_local v;` 收）
    let (prog, diags) = super::parse_with_opts(
        b"struct S { int a; }; struct S thread_local v;",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    assert!(diags.is_empty(), "thread_local 那一臂被多问 {diags:?}");
    assert!(
        prog.decls.iter().any(|d| matches!(d, super::Decl::Var(v)
                if v.name.name == "v" && v.is_thread_local)),
        "C23 的 thread_local 在 tag 先行那一臂没记账"
    );
    // 反面：`extern` 打头时那一臂的循环整体跳过（gcc `struct S { int a; } extern __thread a;`
    // 收且**不是** TLS ⇒ 本站不许因此多问一句）
    let (_, diags) = super::parse_with_opts(
        b"struct S { int a; } extern __thread a;",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    assert!(diags.is_empty(), "extern 那一臂被多问 {diags:?}");
}

/// `D808` 的反面：合法形一枚都不许多问（指针位、对象位、`extern`/`static` 单用都合法）。
#[test]
fn d808_legal_shapes_stay_accepted() {
    let accepted: [&str; 8] = [
        "extern void f(void);",
        "static void f(void);",
        "void f(void);",
        "_Thread_local void (*fp)(void);",
        "_Thread_local int v;",
        "static _Thread_local void (* volatile vfp)(void);",
        "__thread void (*volatile tp)(void);",
        "struct S { int a; }; _Thread_local struct S s, *sp;",
    ];
    for src in accepted {
        let got = d796_diags(src, true);
        assert!(got.is_empty(), "{src}: 合法形被多问，实得 {got:?}");
    }
}

/// `D808` 的形状本：一座两读者、措辞不另抄、`E1150` 只一枚。
#[test]
fn d808_one_seat_two_readers_and_reuses_the_d719_wording() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("///"))
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn d808_ask_decls(").count(), 1, "D808: 那一问只许一座");
    assert_eq!(
        code_only
            .matches("self.d808_ask_decls(&ds, storage);")
            .count(),
        2,
        "D808: 两臂各一笔（tag 先行的多声明符臂 + 一般臂），少一臂就有一形静默"
    );
    assert_eq!(code.matches("\"E1150\"").count(), 1, "D808: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("invalid storage class for function \u{2018}{}\u{2019}")
            .count(),
        1,
        "D808: 那句话只许 D719 的那一份抄本（本站共用它，不另抄）"
    );
    assert_eq!(
        code_only
            .matches("function definition declared \u{2018}register\u{2019}")
            .count(),
        1,
        "D808: register 那份字面不许与 TLS 那份合并"
    );
    // 闸门读的是**写过**（presence），不是幸存的那枚存储类：实测 `static _Thread_local void f(void);` 仍拒
    assert!(
        code_only.contains("if !storage.is_thread_local {"),
        "D808: 闸门该读 is_thread_local（presence），不许换成 survivor"
    );
}

/// `D827` 的采集器：`parse` 之后的全部诊断，按 `(种类, 行:列, 码)` 收（句子另比）。
fn d827_diags(src: &str) -> Vec<(crate::diagnostics::Severity, u32, u32, String)> {
    let (_program, diags) = super::parse(src.as_bytes(), "t.c");
    diags
        .iter()
        .map(|d| (d.sev.clone(), d.span.line, d.span.col, d.code.to_string()))
        .collect()
}

/// 降档之后**写回类型的那些长度**（外层到内层逐枚）：布局就按它们算
/// —— gcc 同形 `arr` 的 size = 各枚之积 × 元素宽度（实测 8/12/24/12/12/8/24）。
fn d827_arr_dims(prog_src: &str, name: &str) -> Vec<usize> {
    fn walk(ty: &crate::ast::Type, out: &mut Vec<usize>) {
        if let crate::ast::Type::Array(elem, size) = ty {
            if let crate::ast::ArraySize::Const(n) = size {
                out.push(*n);
            }
            walk(&elem.base, out);
        }
    }
    let (program, _diags) = super::parse(prog_src.as_bytes(), "t.c");
    let mut out = Vec::new();
    for d in &program.decls {
        if let crate::ast::Decl::Var(v) = d {
            if v.name.name == name {
                walk(&v.ty, &mut out);
            }
        }
    }
    out
}

/// 判据本体：边界折得出定长、但折的过程吃了一枚址常量 ⇒ 同一句降成 **warning@行首第 1 列**、
/// 落产物、长度按折出的分支算（逐枚量于 `.work_tmp/st_d827/ruler.py`：`sz` 与 gcc 同）。
#[test]
fn d827_symbolic_folded_bounds_downgrade_to_a_warning_and_fix_the_length() {
    let sent = String::from("variably modified ‘arr’ at file scope");
    for (src, dims) in [
        ("int g; int arr[(long)&g ? 2 : 3];", vec![2]),
        ("int g; int arr[(long)&g == 0 ? 2 : 3];", vec![3]),
        ("int g; int arr[(long)&g != 0 ? 2 : 3];", vec![2]),
        ("int g; int arr[(unsigned long)&g ? 2 : 3];", vec![2]),
        ("int g; int arr[1 + ((long)&g ? 2 : 3)];", vec![3]),
        ("int g; int arr[((long)&g ? 2 : 3) + 1];", vec![3]),
        ("int g; int arr[3][(long)&g ? 2 : 3];", vec![3, 2]),
    ] {
        let got = d827_diags(src);
        assert_eq!(
            got,
            vec![(crate::diagnostics::Severity::Warning, 1, 1, "E1151".to_string())],
            "D827 降档格：{src} ⇒ {got:?}（gcc 只一句 warning@1:1）"
        );
        assert_eq!(d827_arr_dims(src, "arr"), dims, "D827 折出的长度要写回类型：{src}");
        let _ = &sent;
    }
}

/// error 那一档一枚都不许跟着降：址当**值**用、条件折不出（`> 0`/`== 1`/址再加减）、
/// `extern` 只有声明、读值条件、非 ICE 的 `const int` —— 全部仍 E1141 落声明符名字。
#[test]
fn d827_leaves_every_error_grade_arm_untouched() {
    for (src, col) in [
        ("int g; int arr[(long)&g];", 12),
        ("int g; int arr[(long)&g == 1 ? 2 : 3];", 12),
        ("int g; int arr[(long)&g > 0 ? 2 : 3];", 12),
        ("int g; int arr[(long)&g + 1 ? 2 : 3];", 12),
        ("extern int ext; int arr[(long)&ext ? 2 : 3];", 21),
        ("int g; int arr[g ? 2 : 3];", 12),
        ("int g; int arr[(g > 0) ? 2 : 3];", 12),
        ("const int k = 2; int arr[k];", 22),
        ("int k; int arr[k];", 12),
    ] {
        let got = d827_diags(src);
        assert_eq!(
            got,
            vec![(crate::diagnostics::Severity::Error, 1, col, "E1141".to_string())],
            "D827 不许把这一档降下来：{src} ⇒ {got:?}"
        );
    }
}

/// 形状账：句子仍是一份抄本（严重度在唯一发射位里分岔）、两枚码各只分配一次、
/// 折的三枚辅助各一座、名册只在一处登记。
#[test]
fn d827_one_emitter_two_codes_and_one_defined_registry() {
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
            .matches("variably modified ‘{name}’ at file scope")
            .count(),
        1,
        "D827: 那句只许一抄本（两档共用唯一发射位）"
    );
    for name in ["\"E1141\"", "\"E1151\""] {
        assert_eq!(code_only.matches(name).count(), 1, "D827: 一枚码一处分配（{name}）");
    }
    for name in [
        "fn d827_fold_dims(",
        "fn d827_bound_symbolic(",
        "fn d827_fold(",
        "fn d827_cond_truth(",
        "fn d827_is_sym_addr(",
        "fn d827_warn_landing(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D827: {name} 只许一座");
    }
    assert_eq!(
        code_only.matches("Self::d827_warn_landing(sp)").count(),
        1,
        "D827: 降档那一句的落点只许一处取（本站那一座）"
    );
    assert_eq!(
        code_only.matches("Self::d763_align_landing(").count(),
        3,
        "D827: 本站不许给对齐那一座添新读者（🟢 D763/D766/D780 三句自用）"
    );
    assert_eq!(
        code_only.matches("self.d827_defined.insert(").count(),
        1,
        "D827: 定义名册只许一处登记"
    );
    assert_eq!(
        code_only
            .matches("self.d746_emit_vla_sentence(name, sp, ")
            .count(),
        3,
        "D827: 唯一发射位只许三位叫（降档 + 原有 error + 🔴 D755 的成员位）"
    );
}

/// `D721` 判据本体：implicit-int 那一句要**点名、弯引号、带 `[-Wimplicit-int]`、档位 error**，
/// 落点是**声明符名字那一枚 token**。每一枚 `(列, 名)` 都抄自 gcc 15.3.0
/// （`.work_tmp/st_d721b/ruler.py`，12 形 × 两侧同尺 × `-std=gnu17`/`-std=gnu23` 两轮读数逐行相同）。
#[test]
fn d721_implicit_int_names_the_declarator_and_is_an_error() {
    let errs = |src: &str| -> Vec<(u32, u32, String, String)> {
        let opts = crate::parser::ParseOptions {
            allow_implicit_int: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.code.to_string(), d.msg.clone()))
            .collect()
    };
    for (src, col, name) in [
        ("x; int main(void){ return 0; }", 1, "x"),
        ("const c; int main(void){ return 0; }", 7, "c"),
        ("int g; extern x; int main(void){ return 0; }", 15, "x"),
        ("y = 1; int main(void){ return y; }", 1, "y"),
        ("enum E { EA }; EB = 1; int main(void){ return 0; }", 16, "EB"),
        ("static s; int main(void){ return 0; }", 8, "s"),
        ("volatile v; int main(void){ return 0; }", 10, "v"),
        ("* p; int main(void){ return 0; }", 3, "p"),
    ] {
        let got = errs(src);
        assert_eq!(
            got[0],
            (
                1,
                col,
                "E1152".to_string(),
                format!("type defaults to ‘int’ in declaration of ‘{name}’ [-Wimplicit-int]")
            ),
            "D721: {src} ⇒ {got:?}"
        );
    }
}

/// 反面（过拒控制）：裸 `signed`/`unsigned` 本身就是 `int` ⇒ 一枚都不许问；
/// 写了类型的形也不许问。gcc 这几形都 `rc=0` 落产物（同尺量于 `.work_tmp/st_d721b/` 的 I7/I8）。
#[test]
fn d721_does_not_ask_where_signed_unsigned_is_already_int() {
    for src in [
        "signed s; int main(void){ return 0; }",
        "unsigned u; int main(void){ return 0; }",
        "signed long sl; int main(void){ return 0; }",
        "int x; int main(void){ return x; }",
    ] {
        let (_program, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E1152" || d.code == "W0001"),
            "D721 过拒: {src} ⇒ {diags:?}"
        );
    }
}

/// 形状账：两圈读者汇进**一座发射**，那份不点名的旧抄本在产出代码里必须清零，一枚码一处分配。
#[test]
fn d721_two_readers_one_emitter_and_the_old_unnamed_copy_is_gone() {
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
            .matches("type defaults to 'int' in declaration without a type specifier")
            .count(),
        0,
        "D721: 那份不点名的直引号抄本必须一处不剩"
    );
    assert_eq!(code_only.matches("\"E1152\"").count(), 1, "D721: 一枚码一处分配");
    assert_eq!(
        code_only.matches("fn d721_emit_implicit_int(").count(),
        1,
        "D721: 点名那句只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d721_emit_implicit_int(Some(")
            .count(),
        2,
        "D721: 点名那句只许两圈读者（对象位 + `* p;` 那一形）"
    );
    assert_eq!(
        code_only.matches("\"W0001\"").count(),
        1,
        "D721: `-fpermissive` 那一臂降回的那枚码也只许一处"
    );
}

/// 🔴 `D838`/`D842`/`D844` 四本共用的小尺：按 `(c23 档, permissive 档)` 解析并把逐条诊断
/// 摊成 `(严重度, 行, 列, 码, 句子)`。每一枚读数抄自 gcc 15.3.0（`.work_tmp/st_d838/ruler.py`，
/// `-std=gnu17`/`-std=gnu23`/裸档/`-fpermissive` 四轮，两侧同一把尺）。
fn d838_ask(src: &str, c23: bool, perm: bool) -> Vec<(u8, u32, u32, String, String)> {
    let opts = crate::parser::ParseOptions {
        is_c23: c23,
        permissive: perm,
        allow_implicit_int: true,
        ..Default::default()
    };
    let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
    diags
        .iter()
        .map(|d| {
            (
                match d.sev {
                    crate::diagnostics::Severity::Error => 0u8,
                    crate::diagnostics::Severity::Warning => 1u8,
                    _ => 2u8,
                },
                d.span.line,
                d.span.col,
                d.code.to_string(),
                d.msg.clone(),
            )
        })
        .collect()
}

const D838_OLD: &str = "old-style function definition [-Wold-style-definition]";
const D842_PNW: &str = "parameter names (without types) in function declaration \
                                    [-Wdeclaration-missing-parameter-type]";
fn d838_typof(n: &str) -> String {
    format!("type of ‘{n}’ defaults to ‘int’ [-Wimplicit-int]")
}

/// 🔴 `D838` 判据本体：老式名字表的**定义**那一形，每枚无名形参各一句
/// `type of ‘NAME’ defaults to ‘int’`，落点恒在**函数名**那一枚 token（不是形参自己）；
/// C23 档在它**之前**多交一句 `old-style function definition`（同一枚落点），C17 档不交。
#[test]
fn d838_definition_asks_each_defaulted_param_at_the_function_name() {
    for (src, col, names, c23) in [
        ("int f(a) { return a; }", 5u32, vec!["a"], false),
        ("int f(a, b) { return a + b; }", 5, vec!["a", "b"], false),
        ("static int f(a) { return a; }", 12, vec!["a"], false),
        ("int f(a) { return a; } int main(void){ return f(1); }", 5, vec!["a"], false),
        ("int f(a) { return a; }", 5, vec!["a"], true),
        ("int f(a, b) { return a + b; }", 5, vec!["a", "b"], true),
        ("int f(void){ int g2(a) { return a; } return 0; }", 18, vec!["a"], true),
    ] {
        let mut want = vec![];
        if c23 {
            want.push((1u8, 1, col, "W0031".to_string(), D838_OLD.to_string()));
        }
        for n in names {
            want.push((0u8, 1, col, "E1153".to_string(), d838_typof(n)));
        }
        assert_eq!(d838_ask(src, c23, false), want, "D838: {src}");
    }
}

/// 🔴 `D842` 判据本体：声明（无体）里形参只给名不给类型 ⇒ gcc **一句**（不逐枚形参）、
/// 落**本行第 1 列**（不是函数名 token）、两档同判且 `rc=1` 不落产物。
/// 与 🔴 `D838` 是两枚判据：差别只在「体在不在」那一枚事实。
#[test]
fn d842_declaration_says_one_sentence_at_column_one() {
    for (src, c23) in [
        ("int f(a, b);", false),
        ("int f(a);", false),
        ("int f(a, b);", true),
        ("int f(a);", true),
    ] {
        assert_eq!(
            d838_ask(src, c23, false),
            vec![(0u8, 1, 1, "E1154".to_string(), D842_PNW.to_string())],
            "D842: {src}"
        );
    }
}

/// 🔴 `D844`（同一座的另一半）：形参类型写在 K&R 类型表里 ⇒ 那一枚形参**不再被问**，
/// 只有没写到的那枚要问；`type of …` 与 old-style 那一句在此各归各位（gcc 逐名点，实测
/// `void g(x, y) int x; { }` 只交 `y` 那一句）。
#[test]
fn d838_kr_type_list_answers_a_param_and_stops_asking_it() {
    for (src, names, c23) in [
        ("void g(x) int x; { }", vec![], false),
        ("void g(x) int x; { }", vec![], true),
        ("void g(x, y) int x, y; { }", vec![], true),
        ("void g(x) char *x; { }", vec![], true),
        ("void g(x, y) int x; { }", vec!["y"], false),
        ("void g(x, y) int x; { }", vec!["y"], true),
    ] {
        let mut want = vec![];
        if c23 {
            want.push((1u8, 1, 6, "W0031".to_string(), D838_OLD.to_string()));
        }
        for n in names {
            want.push((0u8, 1, 6, "E1153".to_string(), d838_typof(n)));
        }
        assert_eq!(d838_ask(src, c23, false), want, "D844/D838: {src}");
    }
}

/// 反面（过拒控制）：原型形参、空形参表、`(void)`、typedef 名贴形参、混合但都写了类型
/// ⇒ 三句一枚都不许问。gcc 这几形两档都 `rc=0` 落产物（同尺 I6/I7/I8/I18/I19）。
#[test]
fn d838_does_not_ask_where_the_parameter_list_already_has_types() {
    for src in [
        "int f(int a, int b) { return a + b; }",
        "int f(void) { return 0; }",
        "int f() { return 0; }",
        "typedef int T; int f(T a) { return a; }",
        "void g(char *s, int n) { }",
        "int f(int a, ...);",
        "int f(int a, int b); int f(int a, int b) { return a + b; }",
    ] {
        for c23 in [false, true] {
            let got = d838_ask(src, c23, false);
            assert!(
                !got.iter().any(|d| d.3 == "E1153"
                    || d.3 == "E1154"
                    || d.3 == "W0031"
                    || d.3 == "W0032"
                    || d.3 == "W0033"),
                "D838/D842 过拒: {src} (c23={c23}) ⇒ {got:?}"
            );
        }
    }
}

/// `-fpermissive` 那一臂：实测 gcc 15.3.0 把这两句 error 各降回 warning 且 `rc=0` 落产物
/// （`gcc -std=gnu17 -fpermissive -c` 与 `-std=gnu23` 同）⇒ 与 🟢 `D721` 同一档规则。
#[test]
fn d838_permissive_downgrades_both_sentences() {
    assert_eq!(
        d838_ask("int f(a) { return a; }", false, true),
        vec![(1u8, 1, 5, "W0032".to_string(), d838_typof("a"))]
    );
    assert_eq!(
        d838_ask("int f(a) { return a; }", true, true),
        vec![
            (1u8, 1, 5, "W0031".to_string(), D838_OLD.to_string()),
            (1u8, 1, 5, "W0032".to_string(), d838_typof("a")),
        ]
    );
    assert_eq!(
        d838_ask("int f(a, b);", false, true),
        vec![(1u8, 1, 1, "W0033".to_string(), D842_PNW.to_string())]
    );
}

/// 形状账：三句各一抄本、五枚码各只分配一次、判据三座辅助各一座、
/// K&R 类型表那一账只许在三个声明符臂各登记一次。
#[test]
fn d838_three_sentences_one_copy_each_and_five_codes_one_site_each() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for name in [
        "\"E1153\"",
        "\"E1154\"",
        "\"W0031\"",
        "\"W0032\"",
        "\"W0033\"",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D838/D842: 一枚码一处分配（{name}）");
    }
    for sent in [
        "type of ‘{n}’ defaults to ‘int’ [-Wimplicit-int]",
        "parameter names (without types) in function declaration",
        "old-style function definition [-Wold-style-definition]",
    ] {
        assert_eq!(code_only.matches(sent).count(), 1, "D838/D842: 一句一抄本（{sent}）");
    }
    for name in [
        "fn d838_ask_params(",
        "fn d838_is_defaulted_param(",
        "fn d838_decl_landing(",
        "self.d838_ask_params(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D838/D842: {name} 只许一处");
    }
    assert_eq!(
        code_only.matches("d838_typed.insert(").count(),
        3,
        "D838/D844: K&R 类型表那一账只许在三个声明符臂各登记一次（多一处就是把同一枚形参问两遍）"
    );
}
/// 🔴 `D845` 判据本体：**指针 declarator**（`int (*fp)(a);`）、**形参位里的抽象函数类型**
/// （`int f(int (*g)(a)) {…}`）、**初值位**（`int (*g)(a) = 0;`）那些不可能带体的形参表 ⇒
/// gcc 交的是与 🟢 `D842` **同一句**、同一落点（本行第 1 列），两档同判、`rc=1` 不落产物。
/// 读数抄自 `.work_tmp/st_d845/ruler.py` 十六形 × 两侧同尺（修前十形全 `rc=0` 落产物）。
#[test]
fn d845_pointer_declarators_ask_the_same_declaration_sentence() {
    for src in [
        "int (*fp)(a);",
        "int (*fp)(a, b);",
        "void (*h)(x, y);",
        "int (*fp[2])(a);",
        "void g(fp) int (*fp)(a); { }",
        "typedef int F; F (*fp)(a);",
        "int (*(*fp)(a))(void);",
        "int (*g)(a) = 0;",
        "int f(int (*h)(a)) { return 0; }",
        "int f(int (*g)(a)) { return 0; }",
    ] {
        for c23 in [false, true] {
            let want = if c23 && src.starts_with("void g(fp)") {
                vec![
                    (0u8, 1, 1, "E1154".to_string(), D842_PNW.to_string()),
                    (1u8, 1, 6, "W0031".to_string(), D838_OLD.to_string()),
                ]
            } else {
                vec![(0u8, 1, 1, "E1154".to_string(), D842_PNW.to_string())]
            };
            assert_eq!(d838_ask(src, c23, false), want, "D845: {src} (c23={c23})");
        }
    }
}

/// 反面（过拒控制）：指针 declarator 里写了类型、写了 `(void)`、或空形参表 ⇒ 一枚都不许问；
/// 记录成员位那一格本站交同一句、但落**行首列 1** 而 gcc 落 declarator 起点（`1:8`）⇒
/// 同档不同列，那一格另登 ⚪ `D848`（本站不硬凑列，先把假收关掉）。
#[test]
fn d845_does_not_ask_a_prototyped_pointer_declarator() {
    for src in [
        "int (*fp)(int a);",
        "int (*fp)(void);",
        "int (*fp)();",
        "void (*sig)(int code);",
        "int (*fp)(const char *, int);",
        "int f(int (*g)(int a)) { return 0; }",
    ] {
        for c23 in [false, true] {
            let got = d838_ask(src, c23, false);
            assert!(
                !got.iter()
                    .any(|d| d.3 == "E1154" || d.3 == "E1153" || d.3 == "W0033"),
                "D845 过拒: {src} (c23={c23}) ⇒ {got:?}"
            );
        }
    }
    let member = d838_ask("struct S { void (*op)(a); };", false, false);
    assert_eq!(
        member,
        vec![(0u8, 1, 1, "E1154".to_string(), D842_PNW.to_string())],
        "D845/⚪ D848: 成员位这一格本站交同一句、落行首列 1（gcc 落 1:8 ⇒ 列差另记一枚）"
    );
}

/// 形状账：那一句仍只有一抄本（两座读者共用同一枚发射位）、那一枚旗只许**取一次**
/// （`std::mem::take` ⇒ 嵌套那一层看不到头的旗，实测 `int f(int (*g)(a))` 才交得出句）。
#[test]
fn d845_one_emitter_two_readers_and_a_flag_consumed_once() {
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
        code_only.matches("\"E1154\"").count(),
        1,
        "D845: 一枚码一处分配（`E1154` 只在唯一发射位里）"
    );
    assert_eq!(
        code_only
            .matches("parameter names (without types) in function declaration")
            .count(),
        1,
        "D845: 一句一抄本（两座读者共用那一枚发射）"
    );
    assert_eq!(
        code_only.matches("fn d842_emit_param_names(").count(),
        1,
        "D845: 发射位只许一座"
    );
    assert_eq!(
        code_only.matches("self.d842_emit_param_names(").count(),
        2,
        "D845: 两位读者（函数 declarator 那一臂 + `parse_params` 的老式名字表那一臂）各叫一次"
    );
    assert_eq!(
        code_only
            .matches("std::mem::take(&mut self.d845_func_declarator_head)")
            .count(),
        1,
        "D845: 那一枚旗只许在 `parse_params` 开局取一次"
    );
    assert_eq!(
        code_only
            .matches("self.d845_func_declarator_head = true;")
            .count(),
        1,
        "D845: 立旗的那一臂只有一处（可能带体的函数 declarator 头）"
    );
}
/// 🔴 `D846` 判据本体：`-fpermissive` **只降 permerror 那一族**（🟢 `D721` 的 implicit-int、
/// 🟢 `D838`/`D842`/`D845` 那三句），「这一枚 Ident 不是类型」那一枚语法事实不降 ——
/// 实测 gcc 15.3.0 加 `-fpermissive` 后 `int f(int a, b) {…}`、`undef_t x;`、`T (*fp)` 那几形仍
/// `error: unknown type name …`、`rc=1` 不落产物（`.work_tmp/st_d846/ruler.py` K1/K2/K10 两档四组）。
#[test]
fn d846_permissive_does_not_invent_an_int_for_an_unknown_type() {
    for src in [
        "int f(int a, b) { return a + b; }",
        "undef_t x;",
        "typedef int T; int f(T a, b) { return a; }",
    ] {
        let strict = d838_ask(src, true, false);
        let perm = d838_ask(src, true, true);
        assert!(
            strict.iter().any(|d| d.3 == "E0009"),
            "D846: 严格档该由 `E0009` 答 ⇒ {src} {strict:?}"
        );
        assert!(
            perm.iter().any(|d| d.3 == "E0009") && !perm.iter().any(|d| d.0 == 1 && d.3 == "W0002"),
            "D846: `-fpermissive` 不许把这一枚降成 warning ⇒ {src} {perm:?}"
        );
        assert_eq!(
            strict.iter().filter(|d| d.3 == "E0009").count(),
            perm.iter().filter(|d| d.3 == "E0009").count(),
            "D846: 同一句在两档各答一次，不该因档位增减 ⇒ {src}"
        );
    }
}

/// 形状账：那份降档抄本在产出代码里必须一处不剩（`W0002` 全树不再被发射）。
#[test]
fn d846_the_downgrade_copy_is_gone() {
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
        code_only.matches("\"W0002\"").count(),
        0,
        "D846: 降档那枚码在 `parser.rs` 的产出代码里一处不剩"
    );
    assert_eq!(
        code_only.matches("treated as 'int' (-fpermissive)").count(),
        0,
        "D846: 那句降档报文也一处不剩"
    );
}
/// 🔴 `D849` 判据本体：形参表里**挨着写**的两枚 Ident 不是两枚形参名 —— 前一枚占的是「类型」那一格。
/// 实测 gcc 15.3.0（`.work_tmp/st_d849/ruler.py` 三组：`-std=gnu23`/`-std=gnu17`/`+ -fpermissive`）
/// `int f(undef_t a) {…}`、`int f(a b) {…}`、`int f(undef_t a, b) {…}` 一律
/// `error: unknown type name …`、`rc=1` 不落产物；修前本站把 `undef_t` 也当一枚形参名 ⇒
/// 只交 🟢 `D838` 那两句，`-fpermissive` 下两句全降 warning ⇒ `rc=0` 落产物（假收）。
#[test]
fn d849_paired_identifiers_are_a_missing_type_not_another_param_name() {
    for (src, col, nm) in [
        ("int f(undef_t a) { return 0; }", 7u32, "undef_t"),
        ("int f(undef_t a);", 7, "undef_t"),
        ("int f(a b) { return 0; }", 7, "a"),
        ("int f(undef_t a, int b) { return 0; }", 7, "undef_t"),
        ("int f(undef_t a, b) { return 0; }", 7, "undef_t"),
    ] {
        for perm in [false, true] {
            let got = d838_ask(src, true, perm);
            assert_eq!(
                got[0],
                (0u8, 1, col, "E0009".to_string(), format!("unknown type or typedef '{nm}'")),
                "D849: {src} (perm={perm}) ⇒ {got:?}"
            );
            assert!(
                !got.iter()
                    .any(|d| d.3 == "E1153" || d.3 == "E1154" || d.3 == "W0033"),
                "D849: 那一臂不许再把「类型」那一格当一枚形参名来问 ⇒ {src} {got:?}"
            );
        }
    }
}

/// 反面（过拒控制）：真正的老式名字表（一枚或靠 `,` 分隔）照旧交 🟢 `D838`/`D842` 那几句；
/// 写了说明符或 typedef 名的形参照旧一句不问。gcc 这几形两档逐位同（同尺 M5/M6/M7/M8/M10/M11）。
#[test]
fn d849_keeps_the_real_identifier_list_and_prototyped_params() {
    for (src, want_codes) in [
        ("int f(a) { return a; }", vec!["W0031", "E1153"]),
        ("int f(a, b) { return a + b; }", vec!["W0031", "E1153"]),
        ("void g(x, y) int x; { }", vec!["W0031", "E1153"]),
        ("typedef int T; int f(T a) { return a; }", vec![]),
        ("int f(unsigned a) { return a; }", vec![]),
        ("int f(short a) { return a; }", vec![]),
    ] {
        let got = d838_ask(src, true, false);
        assert!(!got.iter().any(|d| d.3 == "E0009"), "D849 过拒: {src} ⇒ {got:?}");
        for code in want_codes {
            assert!(got.iter().any(|d| d.3 == code), "D849: {src} 该交 {code} 那一句 ⇒ {got:?}");
        }
    }
}

/// 形状账：`E0009` 那句由**一座发射**、两处读者（`parse_type` 那一位 + 形参表「类型 + 名」那一位）。
#[test]
fn d849_one_unknown_type_emitter_two_readers() {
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
        code_only.matches("\"E0009\"").count(),
        1,
        "D849: 一枚码一处分配（本站那五枚里已并成一座）"
    );
    assert_eq!(code_only.matches("unknown type or typedef").count(), 1, "D849: 一句一抄本");
    assert_eq!(
        code_only.matches("fn d849_emit_unknown_type(").count(),
        1,
        "D849: 发射位只许一座"
    );
    assert_eq!(
        code_only.matches("self.d849_emit_unknown_type(").count(),
        2,
        "D849: 两处读者各叫一次（类型位 + 形参表的「类型 + 名」位）"
    );
}
/// 🔴 `D805` 判据本体：隐式函数声明在 **`-std=gnu11`/`-std=gnu17`/`-std=gnu23`/裸档四组同判**都是
/// `error: implicit declaration of function ‘X’ [-Wimplicit-function-declaration]`、`rc=1` 不落产物；
/// 只有 `-fpermissive` 降回**同一句** warning。落点是**被调用的那一枚名字**（实测 N1 `1:24`、N3 `1:17`、
/// N4 两句各在自己的名字上）。读数抄自 `.work_tmp/st_d805/ruler.py`（十一形 × 五组旗 × 两侧同尺）。
#[test]
fn d805_implicit_function_declaration_is_an_error_in_every_mode() {
    let msg = |n: &str| {
        format!("implicit declaration of function ‘{n}’ [-Wimplicit-function-declaration]")
    };
    for (src, col, name) in [
        ("int main(void){ return undef_fn(1); }", 24u32, "undef_fn"),
        ("int main(void){ return undef_fn(); }", 24, "undef_fn"),
        ("int main(void){ undef_fn(1); return 0; }", 17, "undef_fn"),
        ("int main(void){ long q = undef_fn(1); return 0; }", 26, "undef_fn"),
        ("int main(void){ return 0; } void h(void){ undef_fn(1); }", 43, "undef_fn"),
        ("int main(void){ return g(1); } int g(int a){ return a; }", 24, "g"),
    ] {
        for c23 in [false, true] {
            let got = d838_ask(src, c23, false);
            assert_eq!(
                got[0],
                (0u8, 1, col, "E0017".to_string(), msg(name)),
                "D805: {src} (c23={c23}) ⇒ {got:?}"
            );
        }
        // 反面（同尺 N6）：先声明后用 ⇒ 一枚都不许问
        assert!(
            !d838_ask(src, true, true)
                .iter()
                .any(|d| d.3 == "E0017" && d.0 == 0),
            "D805: `-fpermissive` 那一臂不许还留 error ⇒ {src}"
        );
    }
    let two = d838_ask("int main(void){ return undef_fn(1) + second_fn(2); }", true, false);
    assert_eq!(
        two.iter()
            .filter(|d| d.3 == "E0017")
            .map(|d| (d.2, d.4.clone()))
            .collect::<Vec<_>>(),
        vec![(24u32, msg("undef_fn")), (38, msg("second_fn"))],
        "D805: 两枚不同的隐式调用 ⇒ 两句、各在自己的名字上 ⇒ {two:?}"
    );
    // `-fpermissive` 那一臂：同一句降回 warning（实测 gcc `rc=0` 落产物）
    let perm = d838_ask("int main(void){ return undef_fn(1); }", true, true);
    assert_eq!(
        perm[0],
        (1u8, 1, 24, "W1000".to_string(), msg("undef_fn")),
        "D805: permissive 那一臂 ⇒ {perm:?}"
    );
}

/// 反面（过拒控制）：先声明、`__builtin_` 前缀、已登记的 typedef/枚举常量都不许问这一句
/// （实测 `.work_tmp/st_d805/ruler.py` 的 N6 与 `note_implicit_function_call` 开头那六道闸同档）。
#[test]
fn d805_does_not_ask_a_declared_or_builtin_callee() {
    for src in [
        "int f(int a){ return a; } int main(void){ return f(1); }",
        "int main(void){ return __builtin_abs(-1); }",
        "int main(void){ unsigned long q = 0; return (int)q; }",
        "enum E { EA = 3 }; int main(void){ return EA; }",
    ] {
        for perm in [false, true] {
            let got = d838_ask(src, true, perm);
            assert!(
                !got.iter().any(|d| d.3 == "E0017" || d.3 == "W1000"),
                "D805 过拒: {src} (perm={perm}) ⇒ {got:?}"
            );
        }
    }
}

/// 形状账：一句一抄本、两枚码各只分配一次、发射位一座，且那份 `(assumed int)` 的旧抄本清零；
/// 档位那一岔只看 `permissive`（`allow_implicit_function_decl` 不再参与这一问）。
#[test]
fn d805_one_sentence_two_codes_and_the_gnu_mode_gate_is_gone() {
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
        code_only.matches("(assumed int)").count(),
        0,
        "D805: 那份「assumed int」旧句子必须一处不剩"
    );
    assert_eq!(
        code_only
            .matches("implicit declaration of function ‘{name}’")
            .count(),
        1,
        "D805: 一句一抄本"
    );
    for name in ["\"E0017\"", "\"W1000\""] {
        assert_eq!(code_only.matches(name).count(), 1, "D805: 一枚码一处分配（{name}）");
    }
    assert_eq!(
        code_only
            .matches("fn d805_emit_implicit_function_decl(")
            .count(),
        1,
        "D805: 发射位只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d805_emit_implicit_function_decl(")
            .count(),
        1,
        "D805: 读者只许一位（`note_implicit_function_call` 那一闸之后）"
    );
    assert_eq!(
        code_only
            .matches("self.opts.allow_implicit_function_decl")
            .count(),
        1,
        "D805: 那道闸只剩 C89/GNU89 一档（`src/driver.rs` 按实测收窄），不再当「GNU 档」通行证"
    );
}

/// `-Wno-implicit-int` / `-Wno-implicit-function-declaration` 这两枚开关必须被**发射点**
/// 消费，不许只解析不读 —— 修前正是这样：`cli` 把 `-Wno-implicit-function-declaration`
/// 记进 `warn_implicit_decl` 却没有任何读者，`E0017` 照旧无条件发射；`-Wno-implicit-int`
/// 连解析都没有，被当未知选项吞掉。
/// 宿主 gcc 14.2.0 实测（GCC 14 起这一族在 C99+ 默认按 error 交，`-Wno-` 是关闭手段）：
/// `-std=gnu11`/`c11`/`gnu23`/`c23` 四档加 `-Wno-` 都**零诊断、`rc=0` 落产物**，
/// 而 `-fpermissive` 是另一档（同一句降成 warning）—— 两条路不许互相顶替。
#[test]
fn wno_implicit_switches_silence_their_own_emitters() {
    let codes = |src: &str, opts: super::ParseOptions| {
        let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags.iter().map(|d| d.code.to_string()).collect::<Vec<_>>()
    };
    // 反面：默认（抑制旗都关）照旧发射 —— 放宽只发生在用户显式关的时候
    assert_eq!(
        codes("static x;", super::ParseOptions::default()),
        vec!["E1152".to_string()],
        "默认档位是 error（GCC 14+ 口径）"
    );
    assert_eq!(
        codes("int f (void) { return g (); }", super::ParseOptions::default()),
        vec!["E0017".to_string()],
        "默认档位是 error（GCC 14+ 口径）"
    );
    // 正面：两枚 `-Wno-` 各关各那一句，且是**量子**（不是降成 warning）
    let int_off = super::ParseOptions {
        suppress_implicit_int: true,
        ..Default::default()
    };
    assert!(
        codes("static x;", int_off.clone()).is_empty(),
        "-Wno-implicit-int：E1152 要整句不问"
    );
    assert_eq!(
        codes("int f (void) { return g (); }", int_off),
        vec!["E0017".to_string()],
        "-Wno-implicit-int 不许顺带关掉另一族"
    );
    let decl_off = super::ParseOptions {
        suppress_implicit_function_decl: true,
        ..Default::default()
    };
    assert!(
        codes("int f (void) { return g (); }", decl_off.clone()).is_empty(),
        "-Wno-implicit-function-declaration：E0017 要整句不问"
    );
    assert_eq!(
        codes("static x;", decl_off),
        vec!["E1152".to_string()],
        "-Wno-implicit-function-declaration 不许顺带关掉另一族"
    );
}

// ============ 🔴 `D828`：未声明标识符那一问（三圈：函数体位／文件作用域位／作用域按位置） ====
//
// 电池 `.work_tmp/st_d828/forms{,2,3,4,5}.tsv` 共 142 形，尺 `.work_tmp/st_d828/probe.py`
// （同一把尺量两侧：rc／产物在不在／逐条 `(种类, 行:列, 文本)`）。三档读数
// `.work_tmp/st_d828/post_all_{gnu23,gnu89,perm}.log` = `SAME 119/118/118`。

/// 两侧同尺的本站那一位读者：`(种类, 行, 列, 文本)` 全串，note 也进比对
/// （这一族的伴句本身就是判据的一半）。
fn d828_asks(src: &str) -> Vec<(String, u32, u32, String)> {
    let (_, diags) = crate::parser::parse(src.as_bytes(), "d828_test.c");
    diags
        .iter()
        .map(|d| {
            let kind = match d.sev {
                crate::diagnostics::Severity::Error => "error",
                crate::diagnostics::Severity::Warning => "warning",
                crate::diagnostics::Severity::Note => "note",
            };
            (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
        })
        .collect()
}

#[test]
fn d828_two_rings_ask_their_own_sentence_at_the_name_itself() {
    // 实测 gcc 15.3.0：函数体位 `‘X’ undeclared (first use in this function)`、文件作用域位
    // `‘X’ undeclared here (not in a function)`，两者都落在**那一枚名字自己的** `(行:列)`，
    // 且只有函数体位伴那枚 note（`.work_tmp/st_d828/post_all_gnu23.log` 的 R1/R14/R16/R18/R21/R24/N34）。
    const NOTE: &str =
        "each undeclared identifier is reported only once for each function it appears in";
    let cases: &[(&str, Vec<(&str, u32, u32, &str)>)] = &[
        (
            "int f(void){ return zz; }",
            vec![
                ("error", 1, 21, "‘zz’ undeclared (first use in this function)"),
                ("note", 1, 21, NOTE),
            ],
        ),
        (
            "void f(void){ zz = 5; }",
            vec![
                ("error", 1, 15, "‘zz’ undeclared (first use in this function)"),
                ("note", 1, 15, NOTE),
            ],
        ),
        (
            "int f(void){ return sizeof zz; }",
            vec![
                ("error", 1, 28, "‘zz’ undeclared (first use in this function)"),
                ("note", 1, 28, NOTE),
            ],
        ),
        (
            "void f(void){ int y = zz; (void)y; }",
            vec![
                ("error", 1, 23, "‘zz’ undeclared (first use in this function)"),
                ("note", 1, 23, NOTE),
            ],
        ),
        (
            "void gx(void){ _Thread_local static int x; } void f(void){ static int *p = &x; }",
            vec![
                ("error", 1, 77, "‘x’ undeclared (first use in this function)"),
                ("note", 1, 77, NOTE),
            ],
        ),
        (
            "int *q = &zz;",
            vec![("error", 1, 11, "‘zz’ undeclared here (not in a function)")],
        ),
        ("int g = zz;", vec![("error", 1, 9, "‘zz’ undeclared here (not in a function)")]),
        (
            "int *r = &g2; int g2;",
            vec![("error", 1, 11, "‘g2’ undeclared here (not in a function)")],
        ),
        (
            "enum { E = zz };",
            vec![("error", 1, 12, "‘zz’ undeclared here (not in a function)")],
        ),
        (
            "int v = zz, w = yy;",
            vec![
                ("error", 1, 9, "‘zz’ undeclared here (not in a function)"),
                ("error", 1, 17, "‘yy’ undeclared here (not in a function)"),
            ],
        ),
        (
            "struct S { int a; } s = { zz };",
            vec![("error", 1, 27, "‘zz’ undeclared here (not in a function)")],
        ),
    ];
    assert!(cases.len() >= 10, "D828: 拒本不许空转（{} 枚）", cases.len());
    for (src, want) in cases {
        let got = d828_asks(src);
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (k.to_string(), *l, *c, m.to_string()))
            .collect();
        assert_eq!(got, want, "D828: 两句之一的种类/落点/抄本不对: {src}\n got {got:?}");
    }
}

#[test]
fn d828_dedups_per_function_and_poisons_after_a_file_scope_report() {
    // 每函数每名一句（N2/N32/N57）；那枚 note 全 TU 只伴**第一枚函数体内**的报句（N5/N32）。
    const NOTE: &str =
        "each undeclared identifier is reported only once for each function it appears in";
    let per_caller = d828_asks("int f(void){ return zz + zz; }");
    assert_eq!(
        per_caller.len(),
        2,
        "D828: 同一枚函数里同一枚名只一句（实测 gcc 两句 ⇒ error+note）: {per_caller:?}"
    );
    let two_fns =
        d828_asks("int f(void){ return zz; } int g(void){ return zz; } int h(void){ return zz; }");
    assert_eq!(
        two_fns,
        vec![
            (
                "error".to_string(),
                1u32,
                21u32,
                "‘zz’ undeclared (first use in this function)".to_string()
            ),
            ("note".to_string(), 1u32, 21u32, NOTE.to_string()),
            (
                "error".to_string(),
                1u32,
                47u32,
                "‘zz’ undeclared (first use in this function)".to_string()
            ),
            (
                "error".to_string(),
                1u32,
                73u32,
                "‘zz’ undeclared (first use in this function)".to_string()
            ),
        ],
        "D828: 三枚函数各一句、note 只在第一枚（实测同 gcc）"
    );
    // 文件作用域报过的那枚名字全 TU 闭嘴（N31/N59），反向不成立（N41：函数先报、文件照报）。
    let poisoned = d828_asks("int v1 = zz; int v2 = zz; int f(void){ return zz; }");
    assert_eq!(
        poisoned,
        vec![(
            "error".to_string(),
            1u32,
            10u32,
            "‘zz’ undeclared here (not in a function)".to_string()
        )],
        "D828: 文件作用域那一句之后这个名字不许再报（实测 gcc 一句）"
    );
    let reverse = d828_asks("int f(void){ return zz; } int v = zz;");
    assert_eq!(
        reverse,
        vec![
            (
                "error".to_string(),
                1u32,
                21u32,
                "‘zz’ undeclared (first use in this function)".to_string()
            ),
            ("note".to_string(), 1u32, 21u32, NOTE.to_string()),
            (
                "error".to_string(),
                1u32,
                35u32,
                "‘zz’ undeclared here (not in a function)".to_string()
            ),
        ],
        "D828: 函数体里的报句不毒化文件作用域那一圈（实测 gcc 两句 + 一伴句）"
    );
}

#[test]
fn d828_scopes_answer_by_position_not_by_name() {
    // 按位置答：先用后声明（文件作用域 N54/形参 M5 除外）、块一出即失效（N52/N53）、
    // 函数体之后才写的文件作用域声明不算（N42）、`for` 的 init 声明只活到那一条语句（M2）。
    let cases: &[(&str, &[(u32, u32, &str)])] = &[
        ("void f(void){ int a[4]; static int h = a[0]; }", &[]),
        (
            "void f(void){ g2 = x; int x; (void)g2; } int g2;",
            &[
                (1, 15, "‘g2’ undeclared (first use in this function)"),
                (1, 20, "‘x’ undeclared (first use in this function)"),
            ],
        ),
        (
            "int f(void){ int x = 1; { int y = x; } return y; }",
            &[(1, 47, "‘y’ undeclared (first use in this function)")],
        ),
        (
            "void f(void){ int x; { x = 1; int y; } y = 2; }",
            &[(1, 40, "‘y’ undeclared (first use in this function)")],
        ),
        (
            "int f(void){ int n; for (int i = 0; i < n; i++); return i; }",
            &[(1, 57, "‘i’ undeclared (first use in this function)")][..],
        ),
        (
            "int v = T2; typedef int T2;",
            &[(1, 9, "‘T2’ undeclared here (not in a function)")],
        ),
        (
            "struct S {int a;}; int v = S;",
            &[(1, 28, "‘S’ undeclared here (not in a function)")],
        ),
        (
            "enum E2 { A1 }; int v = E2;",
            &[(1, 25, "‘E2’ undeclared here (not in a function)")],
        ),
        (
            "int f(void){ a: return 1; return a; }",
            &[(1, 34, "‘a’ undeclared (first use in this function)")],
        ),
    ];
    for (src, want) in cases {
        let got: Vec<(u32, u32, String)> = d828_asks(src)
            .into_iter()
            .filter(|(k, _, _, _)| k == "error")
            .map(|(_, l, c, m)| (l, c, m))
            .collect();
        let want: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(l, c, m)| (*l, *c, m.to_string()))
            .collect();
        assert_eq!(got, want, "D828: 作用域/位置那一问不对: {src}\n got {got:?}");
    }
    // 形参表的边界位看得见先写的形参（实测 gcc 收）。
    assert!(
        d828_asks("int f(int n, int a[n]) { return a[0]; }")
            .iter()
            .all(|(_, _, _, m)| !m.contains("undeclared")),
        "D828: `int f(int n, int a[n])` 的边界位不许算未声明"
    );
}

#[test]
fn d828_exempt_face_stays_silent() {
    // 豁免面（实测 gcc 全收 `rc=0` 落产物）：typedef/tag/enum 常量/label 与 goto/形参/
    // `__func__`/`__builtin_*` 调用/`__atomic_*`/`__sync_*`/复合字面量/块作用域 `extern`/
    // `_Thread_local`/语句表达式里的 `&&label`/属性表 —— 一枚不许多拒。
    let clean: &[&str] = &[
        "typedef int T; T f(void){ T x = 1; return x; }",
        "struct S { int a; }; struct S s = {1}; int f(void){ return s.a; }",
        "enum Color { RED }; int f(void){ return RED; }",
        "int f(void){ goto done; done: return 1; }",
        "int f(int x){ return x; }",
        "static int s = 1; int f(void){ return s; }",
        "extern int e; int *p = &e;",
        "void f(void){ const char *s = __func__; (void)s; }",
        "int f(void){ return __builtin_abs(-1); }",
        "int f(void){ return sizeof(long); }",
        // 注：`__LINE__`/`__FILE__`/`__DATE__` 是**预处理器**展的（`src/preproc.rs`），
        // 这一本绕过预处理器直取解析器 ⇒ 那一族形只能在 integration 那本真 CLI 尺上量
        // （实测 `.work_tmp/st_d828/post_all_gnu23.log` 的 E13：`int f(void){ return __LINE__ > 0; }` 两侧同收）。
        "int arr[3]; int f(void){ return arr[1]; }",
        "union U { int i; }; int f(void){ union U u; u.i = 2; return u.i; }",
        "_Thread_local int t; int *p = &t; int f(void){ return t; }",
        "int f(void){ int i; for (i = 0; i < 3; i++) {} return i; }",
        "int f(void){ int i; for (int j = 0; j < 3; j++) { i = j; } return i; }",
        "void f(void) __attribute__((weak)); void f(void){ }",
        "int main(void){ return 0; }",
        "void f(void){ switch(1){ case 1: break; default: break; } }",
        "void f(void){ int a; int *b = &a; *b = 1; return; }",
        "__int128 x; int f(void){ return 1; }",
        "__asm__(\"nop\"); int f(void){ return 1; }",
        "int f(void){ extern int q; return q; }",
        "struct S { int a, b; } ss; int f(void){ return ss.b; }",
        "int f(void){ static int s; return s; }",
        "int f(void){ int arr[2][3]; return arr[1][2]; }",
        "struct S { int a; }; int f(void){ struct S s; return s.a; }",
        "void f(void){ void *p = &&lab; (void)p; lab: return; }",
        "int f(void){ return (int[]){1}[0]; }",
        "void f(void){ __sync_synchronize(); }",
        "int f(void){ int v = 1; return __atomic_load_n(&v, 0); }",
        "int f(void){ return (int){2}; }",
        "int g; void f(void){ int g; (void)g; }",
    ];
    for src in clean {
        let got = d828_asks(src);
        assert!(
            got.iter().all(|(_, _, _, m)| !m.contains("undeclared")),
            "D828: gcc 收的形被本站判死: {src}\n got {got:?}"
        );
    }
}

// ============ 🔴 `D864`：`for` 的 init 声明只在 C99 以后合法 ====================
//
// 电池 `.work_tmp/st_d864/forms.tsv` 十形，尺同一把（`.work_tmp/st_d828/probe.py` 的副本）；
// 读数 `.work_tmp/st_d864/post_{gnu89,c89,gnu23}.log`：`gnu89`/`c89` 各 `SAME 8 / DIFF-sent 2`、
// `gnu23` `SAME 9 / DIFF-sent 1`。剩下那几形都不属本枚：`F5`（本站在 C89 那句之后还交 🟢 `D828`
// 那句 `‘i’ undeclared`，gcc 停）与 `F9`（`for (int i : {1,2})` 的解析连锁多句）⇒ 归 ⚪ `D857`。
#[test]
fn d864_for_init_declaration_is_refused_only_in_c89_modes() {
    const SENT: &str = "‘for’ loop initial declarations are only allowed in C99 or C11 mode";
    const NOTE: &str =
        "use option ‘-std=c99’, ‘-std=gnu99’, ‘-std=c11’ or ‘-std=gnu11’ to compile your code";
    let c89 = super::ParseOptions {
        c89_mode: true,
        ..Default::default()
    };
    let c99 = super::ParseOptions {
        c89_mode: false,
        ..Default::default()
    };
    let read = |src: &str, o: &super::ParseOptions| {
        let (_, ds) = super::parse_with_opts(src.as_bytes(), "d864.c", o.clone());
        ds.iter()
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Warning => "warning",
                    crate::diagnostics::Severity::Note => "note",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect::<Vec<_>>()
    };
    let want = |v: &[(&str, u32, u32, &str)]| -> Vec<(String, u32, u32, String)> {
        v.iter()
            .map(|(k, l, c, m)| (k.to_string(), *l, *c, m.to_string()))
            .collect()
    };
    let cases: &[(&str, &[(&str, u32, u32, &str)])] = &[
            (
                "void f(void){ for (int i = 0; i < 2; i++) {} }",
                &[("error", 1, 15, SENT), ("note", 1, 15, NOTE)],
            ),
            (
                "void f(void){ for (int i = 0; i < 2; i++) {} for (int j = 0; j < 2; j++) {} }",
                &[
                    ("error", 1, 15, SENT),
                    ("note", 1, 15, NOTE),
                    ("error", 1, 46, SENT),
                ],
            ),
            (
                "void f(void){ for (int i = 0; i < 2; i++) {} } void g(void){ for (int k = 0; k < 2; k++) {} }",
                &[
                    ("error", 1, 15, SENT),
                    ("note", 1, 15, NOTE),
                    ("error", 1, 62, SENT),
                ],
            ),
            (
                "void f(void){ for (register int i = 0; i < 2; i++) {} }",
                &[("error", 1, 15, SENT), ("note", 1, 15, NOTE)],
            ),
            (
                "void f(void){ for (int i = 0, j = 1; i < 2; j++) {} }",
                &[("error", 1, 15, SENT), ("note", 1, 15, NOTE)],
            ),
            (
                "void f(void){ for (int i = 0; i < 2; i++) { int a = i; } }",
                &[("error", 1, 15, SENT), ("note", 1, 15, NOTE)],
            ),
            (
                "void f(void){ while (1) { for (int i = 0; i < 2; i++) {} } }",
                &[("error", 1, 27, SENT), ("note", 1, 27, NOTE)],
            ),
            // 豁免面：init 不是声明（先声明后使用）⇒ C89 档也一句不交。
            (
                "void f(void){ int i; for (i = 0; i < 2; i++) {} }",
                &[],
            ),
        ];
    assert!(cases.len() >= 8, "D864: 本不许空转（{} 枚）", cases.len());
    for (src, w) in cases {
        assert_eq!(read(src, &c89), want(w), "D864: C89 档那一句不对: {src}");
        if w.iter().any(|(k, _, _, m)| *k == "error" && *m == SENT) {
            assert_eq!(
                read(src, &c99),
                Vec::<(String, u32, u32, String)>::new(),
                "D864: C99 档以后这一形 gcc 收 ⇒ 本站一枚不许多拒: {src}"
            );
        }
    }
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
            // 改钉留痕（🟢 `D863` 站）：本旗又多两枚读者 ⇒ 五枚改七枚。两枚都真读**同一枚**方言旗，
            // 没有另立档位判断：①`d863_return_mismatch` 的「无值进非 void」那一臂在 pre-C99 **零句**
            // （宿主 `gnu89` 实测零句 ⇒ 抄 warning 就是过报）；②`d863_check_return` 的软硬那一岔
            // （`opts.permissive | opts.c89_mode` ⇒ `E1196`/`W1196`）。
            // 改钉留痕（🔴 `D1024` 收口那一轮）：本旗又多一枚读者 ⇒ 七枚改八枚。那一枚真读
            // **同一枚**方言旗（`d1024_ask_arg_types` 的软硬那一岔：指针/整数互喂在 `gnu89` 是
            // warning、其余档是 error —— 实测 `A5`/`A6`/`A7`/`A12`/`A14`/`B1`/`B3`/`B7`/`B10`/
            // `B13`/`B14`/`B19`/`C1`/`C2`/`C6` 逐枚），没另立档位判断。
            // 改钉留痕（🔴 `D1005` 收口那一轮）：本旗又多一枚读者 ⇒ 八枚改九枚。那一枚真读
            // **同一枚**方言旗（`d1005_ask_return` 的软硬那一岔：指针↔整数、指针↔不兼容指针
            // 在 `gnu89`/`-fpermissive` 是 warning、其余档是 error —— `.work_tmp/st_d1005/`
            // 的 `y_host_*.jsonl` 四档 22 形逐枚量过），没另立档位判断。
            code_only.matches("self.opts.c89_mode").count(),
            9,
            "D864: 档位旗的读者数变了 ⇒ 必须逐枚认领。现为九枚：本站那一座（for-init 声明）+ 🟢 `D954` 两座（老式名字表按档）+ 🟢 `D968` 两座（发射位的 pre-C99 沉默 + 闸门的严格档 `c89` 那一臂）\n                 + 🟢 `D954` 站按实测添的两座（老式名字表的定义侧不问、声明侧降档）\n                 + 🟢 `D863` 站按实测添的两座（`return` 无值那一臂的 pre-C99 零句 + 主句软硬那一岔）+ 🔴 `D1024` 一枚（实参类型的软硬那一岔）+ 🔴 `D1005` 一枚（`ic_return` 的软硬那一岔）\n                 + 注：赋值的 `ic_assign`/`ic_init` 新户**不读**这枚旗（`-Wint-conversion` 在赋值/初始化上恒为 warning）。\n                 新增读者必须真读同一枚方言旗，不许再另立一份档位判断。"
        );
    assert_eq!(
        code_only
            .matches("loop initial declarations are only allowed")
            .count(),
        1,
        "D864: 一句一抄本"
    );
}

// ============ 🔴 `D861`：`sizeof` / `__alignof__` 吃不完整类型 ============
//
// 电池 `.work_tmp/st_d861/forms*.tsv`（35 + 20 + 14 + 16 + 14 + 10 + 4 = 七批 92 形，尺是
// 🟢 `D828` 同一把 `probe.py`）；读数 `.work_tmp/st_d861/pre*.log` 与 `post*.log`：
// 主电池十形里 **20 形假收 + 落产物** ⇒ 修后 `SAME 31 / DIFF-sent 3 / DIFF-rc/obj 1`；
// 邻面电池 **32 形假收 + 1 形过拒** ⇒ 修后 `SAME 36 / DIFF-sent 11 / DIFF-rc/obj 5`。
// 剩下的红各归别格：`S26`（复合字面量吃不完整类型）、`U4`（块作用域 `int a[]` 的
// `array size missing`）、`U8`（`non-static initialization of a flexible array member`）、
// `V13`（`int arr[3][]` 的两句）、`V7`（`__alignof__ expr` 不带括号的过拒）、
// `U11`（对象从带空括号的 typedef 折来 ⇒ 名册断在类型折叠那一层）。
// ============ 🔴 `D862`：typedef 名写在表达式位 ============
//
// 电池 `.work_tmp/st_d862/forms.tsv`（28 形）+ `forms_g.tsv`（`_Generic` 那一界 5 形），尺是
// 🟢 `D828` 同一把；读数 `.work_tmp/st_d862/pre_{gnu23,gnu89}.log`（修前两档都
// `DIFF-rc/obj 13 / DIFF-sent 5 / SAME 10`）与 `post_{gnu23,gnu89}.log`（修后主电池
// `SAME 24 / DIFF-sent 4`、边界五形 `SAME 4 / DIFF-rc/obj 1` ⇒ 那一枚是新格 🔴 `D877`）。
#[test]
fn d862_typedef_name_in_a_value_position_asks_the_expression_question() {
    let read = |src: &str| {
        let (_, ds) = super::parse(src.as_bytes(), "d862.c");
        ds.iter()
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Warning => "warning",
                    crate::diagnostics::Severity::Note => "note",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect::<Vec<_>>()
    };
    let want = |v: &[(&str, u32, u32, &str)]| -> Vec<(String, u32, u32, String)> {
        v.iter()
            .map(|(k, l, c, m)| (k.to_string(), *l, *c, m.to_string()))
            .collect()
    };
    let cases: &[(&str, &[(&str, u32, u32, &str)])] = &[
        (
            "typedef int T; int f(void){ return T; }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return T + 1; }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return sizeof T; }",
            &[("error", 1, 43, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return T(); }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ int *p; return *p = T, 0; }",
            &[("error", 1, 49, "expected expression before ‘T’")],
        ),
        (
            "typedef struct S S; int f(void){ return S; }",
            &[("error", 1, 41, "expected expression before ‘S’")],
        ),
        (
            "typedef int T; int v = T;",
            &[("error", 1, 24, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return T[0]; }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return -T; }",
            &[("error", 1, 37, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return T ? 1 : 2; }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return (int)T; }",
            &[("error", 1, 41, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return T = 1; }",
            &[("error", 1, 36, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return &T; }",
            &[("error", 1, 37, "expected expression before ‘T’")],
        ),
        (
            "typedef int T; int f(void){ return 1 + T; }",
            &[("error", 1, 40, "expected expression before ‘T’")],
        ),
    ];
    assert!(cases.len() >= 12, "D862: 本不许空转（{} 枚）", cases.len());
    for (src, w) in cases {
        assert_eq!(read(src), want(w), "D862: 那一句不对: {src}");
    }
    // 豁免面（实测 gcc 全收 `rc=0` 落产物）⇒ 本枚一句都不许多：声明位、cast 位、
    // 块作用域同名对象遮蔽、形参同名、`for` 的 init 声明位、`_Generic` 的控制位与关联位。
    let clean: &[&str] = &[
        "typedef int T; int f(void){ T x; return 0; }",
        "typedef int T; int f(void){ return (T)1; }",
        "typedef int T; int f(void){ { int T = 1; return T; } }",
        "typedef int T; int f(void){ int T = 1; return T; }",
        "typedef int T; int f(int T){ return T; }",
        "typedef int T; int f(void){ for (T i = 0; i < 1; i++); return 0; }",
        "typedef int T; int f(void){ return _Generic(T, int: 1); }",
        "typedef int arr5[5]; int f(void){ arr5 a; return a[0]; }",
        "typedef int T; int f(void){ return _Generic(T, int: 1, default: 2); }",
        "typedef int T; int f(void){ int x = 1; return _Generic(x, T: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic((T){0}, int: 1, default: 2); }",
        "typedef int T; int f(void){ return _Generic(1, T: 1, default: 2); }",
    ];
    for src in clean {
        assert!(
            !read(src)
                .iter()
                .any(|(_, _, _, m)| m.contains("expected expression before")),
            "D862: 过拒真程序: {src}"
        );
    }
}
