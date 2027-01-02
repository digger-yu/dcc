use super::*;
use crate::ast::{Ident, TyBox, Type};
use crate::diagnostics::Span;
use crate::ir;

fn int_ty() -> Type {
    Type::Int
}

#[test]
fn body_splice_budget_distinguishes_exhausted_from_unlimited() {
    for (caller, tu) in [(5, 0), (0, 5), (5, 8), (8, 5), (5, 5), (0, 0)] {
        CALLER_SPLICE_NODES_TOTAL.set(caller);
        CALLER_SPLICE_NODES_LEFT.set(caller);
        BODY_SPLICE_NODES_TOTAL.set(tu);
        BODY_SPLICE_NODES_LEFT.set(tu);
        let unlimited = caller == 0 && tu == 0;
        assert!(charge_body_splice(3));
        assert_eq!(charge_body_splice(3), unlimited);
        assert!(charge_body_splice(2));
        assert_eq!(charge_body_splice(1), unlimited);
        assert_eq!(CALLER_SPLICE_NODES_LEFT.get(), caller.saturating_sub(5));
        assert_eq!(BODY_SPLICE_NODES_LEFT.get(), tu.saturating_sub(5));
    }
}

fn assert_nonnull_condition(src: &str, expected: Option<bool>) {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<nonnull-aggregate-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    let changed = fold_nonnull_aggregate_conditions(&mut module);
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let cond = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .expect("if");
    match expected {
        Some(value) => {
            assert!(changed, "非空指针条件必须折叠：{src}");
            assert!(
                matches!(cond, Expr::Int { v, .. } if *v == i128::from(value)),
                "条件折叠结果不对：{cond:?}"
            );
        },
        None => {
            assert!(!changed, "不安全的事实不该折叠：{src}");
            assert!(!matches!(cond, Expr::Int { .. }), "条件被错误折叠：{cond:?}");
        },
    }
}

#[test]
fn nonnull_aggregate_conditions_fold_only_proven_nonnull_loads() {
    let prefix = r#"
            int ga = 1, gb = 2, gc = 3;
            void link_error(void);
            static const int *vars[3] = {&ga, &gb, &gc};
        "#;
    assert_nonnull_condition(
        &format!("{prefix} void foo(int i) {{ const int *p = vars[i]; if (!p) link_error(); }}"),
        Some(false),
    );
    assert_nonnull_condition(
        &format!("{prefix} void foo(int i) {{ const int *p = vars[i]; if (p) link_error(); }}"),
        Some(true),
    );

    let cases = [
        r#"int ga; void link_error(void); static const int *vars[2] = {&ga, 0};
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
        r#"void link_error(void); static void *vars[1] = {&vars[0]};
               void mutate(void **p) { *p = 0; }
               void foo(void) { void **q = (void **)vars[0]; mutate(q);
                                void *p = vars[0]; if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               void mutate(int i) { vars[i] = &ga; }
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               const int **escape(void) { return &vars[0]; }
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               extern const int *vars_alias[1] __asm__("vars");
               void mutate(void) { vars_alias[0] = 0; }
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
        r#"extern int weak_value __attribute__((weak)); void link_error(void);
               static const int *vars[1] = {&weak_value};
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               void foo(int i) { const int *p = vars[i]; p = 0; if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               void foo(int i) { const int *volatile p = vars[i];
                                 if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               void cleanup_ptr(int **p) { *p = 0; }
               void foo(int i) { const int *p __attribute__((cleanup(cleanup_ptr))) = vars[i];
                                 if (!p) link_error(); }"#,
        r#"int ga; void link_error(void); static const int *vars[1] = {&ga};
               void foo(int n) { int a[(vars[0] = &ga, 1)]; const int *p = vars[0];
                                 if (!p) link_error(); }"#,
        r#"int ga; const int *p = 0; void link_error(void);
               static const int *vars[1] = {&ga};
               void foo(int i) { ({ const int *p = vars[0]; (void)p; });
                                 if (!p) link_error(); }"#,
        r#"int ga; const int *p = 0; void link_error(void);
               static const int *vars[1] = {&ga};
               void foo(int i) { for (const int *p = vars[0]; ; ) { break; }
                                 if (!p) link_error(); }"#,
        r#"void link_error(void); static const int *vars[1] = {(const int *)1};
               void foo(int i) { const int *p = vars[i]; if (!p) link_error(); }"#,
    ];
    for src in cases {
        assert_nonnull_condition(src, None);
    }
}

#[test]
fn nonnull_param_conditions_fold_only_unchanged_pointer_params() {
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull(1), nonnull(3))) foo(char *s, int *p, char *q)
               { if (s == 0 || q == 0) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull)) foo(char *s, int *p)
               { if (!s) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull(1, 3))) foo(char *s, int *p, char *q)
               { if (0 == s) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull(1, 3))) foo(char *s, int *p, char *q)
               { if (p) link_error(); }"#,
        None,
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull(1))) foo(char *s)
               { s = 0; if (!s) link_error(); }"#,
        None,
    );
    assert_aggregate_value_condition(
        r#"void escape(char **p); void link_error(void);
               void __attribute__((nonnull(1))) foo(char *s)
               { escape(&s); if (!s) link_error(); }"#,
        None,
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               void __attribute__((nonnull(1, 2))) foo(char *s, char *q)
               { if (s == q) link_error(); }"#,
        None,
    );
    assert_aggregate_value_condition(
        r#"void side_effect(void); void link_error(void);
               void __attribute__((nonnull(1))) foo(char *s)
               { if ((side_effect(), s == 0)) link_error(); }"#,
        None,
    );
}

#[test]
fn static_zero_scalars_accept_unwritten_local_pointer_chains() {
    let names = static_zero_names(
        r#"void link_error(void); static int c, d;
               void foo(void) {
                   if (c) link_error();
                   int *g = &c;
                   int **h = &g;
                   int ***h1 = &h;
                   int **a[1] = {&g};
                   (void)h1;
                   (void)a;
               }
               int bar(void) { return d; }"#,
    );
    assert_eq!(names, HashSet::from(["c".to_string(), "d".to_string()]));
}

#[test]
fn static_zero_scalars_keep_global_when_local_shadows_it() {
    let names = static_zero_names(
        r#"static int c; int foo(void) { int c = 1; return c; }
               int bar(void) { return c; }"#,
    );
    assert_eq!(names, HashSet::from(["c".to_string()]));
}

#[test]
fn static_zero_scalars_reject_writes_and_escaping_addresses() {
    let cases = [
        r#"static int c; void set(void) { c = 1; } int foo(void) { return c; }"#,
        r#"static int c; void set(void) { c++; } int foo(void) { return c; }"#,
        r#"static int c; void set(int *p) { *p = 1; } int foo(void) { return c; }"#,
        r#"static int c; void escape(int *p); void foo(void) { escape(&c); }
               int bar(void) { return c; }"#,
        r#"static int c; void escape(int *p); void foo(void) { int *g = &c; escape(g); }
               int bar(void) { return c; }"#,
        r#"static int c; int *foo(void) { return &c; }"#,
        r#"static int c; int *p = &c; int foo(void) { return c; }"#,
        r#"static int c; void foo(void) { static int *p = &c; (void)p; }
               int bar(void) { return c; }"#,
        r#"static int c; int *p; void foo(void) { int *g = &c; p = g; }
               int bar(void) { return c; }"#,
        r#"static int c; int *p; void foo(void) { p = &c; }
               int bar(void) { return c; }"#,
        r#"static int c; void use(int x); void foo(void) { int *g = &c; int x = 1; use(x); }
               int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { __asm__(""); } int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { int x __asm__("c") = 1; (void)x; }
               int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { int a[c++]; (void)a; }
               int bar(void) { return c; }"#,
        r#"static int c; void foo(int a[c++]) { (void)a; }
               int bar(void) { return c; }"#,
        r#"static int c; int *foo(int a[c++]); int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { typedef int arr[c++]; arr *p; (void)p; }
               int bar(void) { return c; }"#,
        r#"static int c;
               void foo(void) { struct S { int a[c++]; }; struct S s; (void)sizeof s; }
               int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { (void)sizeof(int[c++]); }
               int bar(void) { return c; }"#,
        r#"static int c; int escape(int *p);
               void foo(void) { int a[escape(&c)]; (void)a; }
               int bar(void) { return c; }"#,
        r#"static int c; int escape(int *p);
               void foo(void) { int a[({ int *g = &c; escape(g); 1; })]; (void)a; }
               int bar(void) { return c; }"#,
        r#"static int c; int escape(int *p);
               void foo(int x) {
                   switch (x) {
                       int *g = &c;
                       case 1: escape(g); break;
                   }
               }
               int bar(void) { return c; }"#,
        r#"static int c; void foo(void) { int a[1] = {[c++] = 7}; (void)a; }
               int bar(void) { return c; }"#,
        r#"static int c; int foo(int c) { return c; }"#,
        r#"static volatile int c; int foo(void) { return c; }"#,
        r#"static int c = 1; int foo(void) { return c; }"#,
        r#"extern int c; int foo(void) { return c; }"#,
        r#"static _Thread_local int c; int foo(void) { return c; }"#,
        r#"int c; int foo(void) { return c; }"#,
        r#"static int c; extern int alias __asm__("c"); int foo(void) { return c; }"#,
    ];
    for src in cases {
        assert!(static_zero_names(src).is_empty(), "不应接受：{src}");
    }
}

fn static_zero_names(src: &str) -> HashSet<String> {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<static-zero-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (module, _) = ir::lower(prog).expect("lower");
    static_zero_scalar_values(module.source())
        .into_keys()
        .collect()
}

fn assert_memory_forward_condition(src: &str, expected: Option<bool>) {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<memory-forward-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    forward_memory_values(&mut module, true);
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let cond = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .expect("if");
    let cond = fold_expr(cond.clone(), false);
    match expected {
        Some(value) => assert!(
            matches!(cond, Expr::Int { v, .. } if v == i128::from(value)),
            "条件折叠结果不对：{cond:?}"
        ),
        None => assert!(!matches!(cond, Expr::Int { .. }), "可能别名的存储不该折叠：{cond:?}"),
    }
}

#[test]
fn memory_forwarding_keeps_values_across_fresh_allocation_stores() {
    let prefix =
        "extern void *malloc(unsigned long); extern void *calloc(unsigned long, unsigned long);";
    assert_memory_forward_condition(
            &format!(
                "{prefix} void link_error(void); void foo(int *p) {{ int *q = (int *)malloc(sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }}"
            ),
            Some(false),
        );
    assert_memory_forward_condition(
            &format!(
                "{prefix} void link_error(void); void foo(int *p) {{ int *q = calloc(1, sizeof(int)); *p = 1; q[0] = 2; if (*p != 1) link_error(); }}"
            ),
            Some(false),
        );
    assert_memory_forward_condition(
            "extern void *allocate(unsigned long) __attribute__((malloc)); void link_error(void); void foo(int *p) { int *q = allocate(sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }",
            Some(false),
        );

    let cases = [
            format!("{prefix} void link_error(void); void foo(int *p) {{ int *q = malloc(sizeof(int)); int *r = q; *p = 1; *r = 2; if (*p != 1) link_error(); }}"),
            format!("{prefix} void link_error(void); void foo(int *p) {{ int *q = malloc(sizeof(int)); q = p; *p = 1; *q = 2; if (*p != 1) link_error(); }}"),
            format!("{prefix} void link_error(void); void foo(int *p) {{ int *q = malloc(sizeof(int)); p = q; *p = 1; *q = 2; if (*p != 1) link_error(); }}"),
            format!("{prefix} void link_error(void); void foo(int *p) {{ int *q = malloc(sizeof(int)); int **r = &q; (void)r; *p = 1; *q = 2; if (*p != 1) link_error(); }}"),
            format!("{prefix} void link_error(void); void foo(int *p) {{ int *volatile q = malloc(sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }}"),
            "extern void *allocate(unsigned long); void link_error(void); void foo(int *p) { int *q = allocate(sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }".to_string(),
            "extern void *realloc(void *, unsigned long); void link_error(void); void foo(int *p) { int *q = realloc(p, sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }".to_string(),
            "extern int *identity(int *); void link_error(void); void foo(int *p) { int *(*malloc)(int *) = identity; int *q = malloc(p); *p = 1; *q = 2; if (*p != 1) link_error(); }".to_string(),
            "int *saved; static int *malloc(unsigned long n) { (void)n; return saved; } void link_error(void); void foo(int *p) { saved = p; int *q = malloc(sizeof(int)); *p = 1; *q = 2; if (*p != 1) link_error(); }".to_string(),
        ];
    for src in cases {
        assert_memory_forward_condition(&src, None);
    }
}

#[test]
fn memory_forwarding_separates_locals_from_unchanged_params() {
    assert_memory_forward_condition(
            "extern void g(int *); void link_error(void); void foo(int *a) { int b; b = 1; g(&b); b = 2; *a = 1; if (b != 2) link_error(); }",
            Some(false),
        );

    let cases = [
            "extern void g(int *); void link_error(void); void foo(int *a) { int b; b = 1; g(&b); b = 2; a = &b; *a = 1; if (b != 2) link_error(); }",
            "extern void g(int *); void link_error(void); void foo(int *a) { static int b; b = 1; g(&b); b = 2; *a = 1; if (b != 2) link_error(); }",
            "extern void g(int *); void link_error(void); void foo(int *a) { int b; b = 1; g(&b); b = 2; int *q = a; *q = 1; if (b != 2) link_error(); }",
            "extern void escape(int **); void link_error(void); void foo(int *a) { int b; escape(&a); b = 2; *a = 1; if (b != 2) link_error(); }",
        ];
    for src in cases {
        assert_memory_forward_condition(src, None);
    }
}

/// 前置扫描断言每次 `forward_memory_values` 都会跑（debug 构建）；这里再显式
/// 证明被八趟判据拒掉的函数不仅不误报，连AST 都逐字节不变。
fn assert_fwd_scan_noop_fixture(src: &str) {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<fwd-scan-noop-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    let before = format!("{:?}", module.source());
    assert!(!forward_memory_values(&mut module, true), "该夹具应被前置判据跳过");
    assert_eq!(before, format!("{:?}", module.source()), "跳过路径不应改 AST");
}

#[test]
fn forward_scan_equivalence_straight_line_fixture() {
    // `x = 1` 后无别名/asm/call 破坏，生产路径必须仍然折掉比较；断言不误报。
    assert_memory_forward_condition(
        "void link_error(void); void foo(void) { int x = 1; if (x != 1) link_error(); }",
        Some(false),
    );
}

#[test]
fn forward_scan_equivalence_volatile_asm_cleanup_fixture() {
    // volatile + asm-label + 内联 asm 都不会触发 continue，等价断言本身必须跑到。
    assert_memory_forward_condition(
        "void link_error(void);
             void foo(void) {
                 volatile int x = 1;
                 int y __asm__(\"yreg\") = 2;
                 __asm__(\"\" : : \"r\"(y));
                 if (x != 1) link_error();
             }",
        None,
    );
    // cleanup 命中提前 continue：这里验证被跳过的函数不误报且生产产物不变。
    let cleanup_src = "void link_error(void); void cleanup_fn(int *p) { (void)p; }
                           void foo(void) {
                               int x __attribute__((cleanup(cleanup_fn))) = 1;
                               if (x != 1) link_error();
                           }";
    assert_fwd_scan_noop_fixture(cleanup_src);
}

#[test]
fn forward_scan_equivalence_nested_func_and_switch_fixture() {
    // 嵌套函数先让 `opaque_call` 置位；`switch` 的 case 不算 goto，外层直线事实
    // 仍应折掉。这条同时覆盖融合收集器对嵌套体和 switch 分支的递归。
    assert_memory_forward_condition(
        "void link_error(void);
             void foo(int n) {
                 int inner(int m) { switch (m) { case 1: return 1; default: return 0; } }
                 int x = 1;
                 if (x != 1) link_error();
                 (void)inner(n);
             }",
        Some(false),
    );
}

/// 这条 pass 之后，`foo` 里第一个 `if` 的条件是否已被折成常量。
fn fwd_condition_is_folded(src: &str) -> bool {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<memory-forward-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    forward_memory_values(&mut module, true);
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let cond = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .expect("if");
    matches!(fold_expr(cond.clone(), false), Expr::Int { .. })
}

#[test]
fn forward_scan_equivalence_stmt_expr_goto_fixture() {
    // 语句表达式**内部**的 goto/标号不改变生产口径：C 语义下 goto 不能跨出语句
    // 表达式（跳进语句表达式是未定义行为），因此它绕不过语句表达式之外的存储，
    // 外层的直线位置轴依然成立，函数不该被整函数放弃。
    // 这里断言的是「加不加这条 goto，处理结果一致」——口径本身不因 goto 改变。
    //
    // 这条同时钉住融合收集器的 goto 判定范围：它必须与
    // `block_mentions_goto_or_label` 一致（都只看语句层、都不下降进语句表达式），
    // 否则等价断言会在这类形状上误报（实测 35 个夹具因此分歧）。
    let without_goto = "void link_error(void);
             void foo(void) {
                 int x = 1;
                 int r = ({
                     int i = 0;
                     i++;
                     x;
                 });
                 (void)r;
                 if (x != 1) link_error();
             }";
    let with_goto = "void link_error(void);
             void foo(void) {
                 int x = 1;
                 int r = ({
                     int i = 0;
                 L:
                     i++;
                     if (i < 2) goto L;
                     x;
                 });
                 (void)r;
                 if (x != 1) link_error();
             }";
    assert_eq!(
        fwd_condition_is_folded(with_goto),
        fwd_condition_is_folded(without_goto),
        "语句表达式内部的 goto 不得改变 forward_memory_values 的处理口径"
    );
}

fn assert_pointer_origin_condition(src: &str, expected: Option<bool>) {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<pointer-origin-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    let changed = fold_pointer_origin_comparisons(&mut module);
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let cond = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .expect("if");
    match expected {
        Some(value) => {
            assert!(changed, "指针来源条件必须折叠：{src}");
            assert!(
                matches!(cond, Expr::Int { v, .. } if *v == i128::from(value)),
                "条件折叠结果不对：{cond:?}"
            );
        },
        None => {
            assert!(!changed, "不安全或不定的事实不该折叠：{src}");
            assert!(!matches!(cond, Expr::Int { .. }), "条件被错误折叠：{cond:?}");
        },
    }
}

#[test]
fn pointer_origin_return_load_folds_proven_addresses() {
    assert_pointer_origin_condition(
        r#"void link_error(void); __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int val; int *a = &val; int *b = load(&a);
                                if (b == (int *)&a) link_error(); }"#,
        Some(false),
    );
    assert_pointer_origin_condition(
        r#"void link_error(void); __attribute__((noinline))
               int *load(int **p) { return (int *)*p; }
               void foo(void) { int val; int *a = &val; int *b = load(&a);
                                if (b != (int *)&a) link_error(); }"#,
        Some(true),
    );
    assert_pointer_origin_condition(
        r#"void link_error(void);
               void foo(void) { int val; int *a = &val;
                                if (a != &val) link_error(); }"#,
        Some(false),
    );
}

#[test]
fn pointer_origin_return_load_rejects_unsafe_or_unknown_values() {
    let cases = [
        r#"void link_error(void); __attribute__((noinline))
               void *bad(int **p) { return &p; }
               void foo(void) { int val; int *a = &val; void *b = bad(&a);
                                if (b == (void *)&a) link_error(); }"#,
        r#"void link_error(void); __attribute__((noinline))
               int *bad(int **p) { *p = 0; return *p; }
               void foo(void) { int val; int *a = &val; int *b = bad(&a);
                                if (b == (int *)&a) link_error(); }"#,
        r#"void link_error(void); __attribute__((noinline))
               int *bad(int * volatile *p) { return *p; }
               void foo(void) { int val; int *a = &val; int *b = bad(&a);
                                if (b == (int *)&a) link_error(); }"#,
        r#"void link_error(void); void clobber(void); __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int val; int *a = &val; clobber(); int *b = load(&a);
                                if (b == (int *)&a) link_error(); }"#,
        r#"void link_error(void); __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int val; int *a = &val; *a = (int)&a;
                                int *b = load(&a); if (b != (int *)&a) link_error(); }"#,
        r#"void link_error(void); __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int val; int *a = &val; int *b = load(&a);
                                if ((b = a) == (int *)&a) link_error(); }"#,
        r#"void link_error(void); int val; __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int *a = &val; int *b = load(&a);
                                if (b == (int *)&a) link_error(); }"#,
        r#"void link_error(void);
               void foo(void) { int val; int *a = &val;
                                { int val; (void)val; }
                                if (a == (int *)&a) link_error(); }"#,
        r#"void link_error(void);
               void foo(void) { int val;
                                int __seg_gs *a = (int __seg_gs *)&val;
                                if (a == (int *)&val) link_error(); }"#,
        r#"void link_error(void); int *other(int **p); __attribute__((noinline))
               int *load(int **p) { return *p; }
               void foo(void) { int val; int *a = &val;
                                int *(*load)(int **) = other;
                                int *b = load(&a);
                                if (b == (int *)&a) link_error(); }"#,
    ];
    for src in cases {
        assert_pointer_origin_condition(src, None);
    }
}

fn assert_aggregate_value_condition(src: &str, expected: Option<bool>) {
    assert_aggregate_value_condition_with_fenv(src, expected, false);
}

fn assert_aggregate_value_condition_with_fenv(
    src: &str,
    expected: Option<bool>,
    fenv_access: bool,
) {
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<aggregate-value-test>");
    let errs: Vec<String> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .map(|d| d.msg.clone())
        .collect();
    assert!(errs.is_empty(), "夹具不该有错：{errs:?}\n源：{src}");
    let (mut module, _) = ir::lower(prog).expect("lower");
    module.source_mut().fenv_access = fenv_access;
    let changed = fold_aggregate_value_conditions(&mut module);
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let cond = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .expect("if");
    match expected {
        Some(value) => {
            assert!(changed, "聚合值条件必须折叠：{src}");
            assert!(
                matches!(cond, Expr::Int { v, .. } if *v == i128::from(value)),
                "条件折叠结果不对：{cond:?}"
            );
        },
        None => {
            assert!(!changed, "不安全或不定的事实不该折叠：{src}");
            assert!(!matches!(cond, Expr::Int { .. }), "条件被错误折叠：{cond:?}");
        },
    }
}

#[test]
fn aggregate_value_conditions_fold_only_proven_integer_loads() {
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[3] = {5, 7, 11};
               void foo(int i) { const int v = values[i];
                                 if (v <= 2 || v > 11) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[3] = {5, 7, 11};
               void foo(int i) { const int v = values[i];
                                 if (v >= 5 && v <= 11) link_error(); }"#,
        Some(true),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[25] = {5, 7, 11};
               void foo(int i) { const int v = values[i];
                                 if (v <= -2 || v > 11) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct { int a; int b; } values[2][2] = {
                   {{1000, 1}, {1001, 2}}, {{1003, 1}, {1004, 2}}
               };
               void foo(int i, int j) { const int v = values[i][j].b;
                                        if (v <= 0 || v > 2) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct { int a; int b; } values[2][2] = {
                   {{1000, 1}, {1001, 2}}, {{1003, 1}, {1004, 2}}
               };
               void foo(int i) { const int v = values[0][i].b;
                                 if (v <= 0 || v > 2) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct { int a; int b; } values[2] = {{1000, 1}};
               void foo(int i) { const int v = values[i].b;
                                 if (v < 0 || v > 2) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[8] = {[2] = 5, [5] = 9};
               void foo(int i) { const int v = values[i];
                                 if (v != 0 && v != 5 && v != 9) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const int values[8] = {[1 ... 3] = 5, [6] = 9};
               void foo(int i) { const int v = values[i];
                                 if (v != 0 && v != 5 && v != 9) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[8] = {[2] = 5, 9};
               void foo(int i) { const int v = values[i];
                                 if (v != 0 && v != 5 && v != 9) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct { int a; int b; } values[2] = {{.b = 2}, {.b = 4}};
               void foo(int i) { const int v = values[i].b;
                                 if (v <= 0 || v > 4) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct { int a; int b; } values[1] = {{.a = 1, 3}};
               void foo(void) { const int v = values[0].b;
                                if (v != 3) link_error(); }"#,
        Some(false),
    );

    let cases = [
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(int i) { const int v = values[i]; if (v <= 2) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {5, 7};
               void mutate(int i) { *(int *)&values[i] = 0; }
               void foo(int i) { const int v = values[i]; if (v > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {5, 7};
               const int *escape(void) { return &values[0]; }
               void foo(int i) { const int v = values[i]; if (v > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {5, 7};
               extern const int values_alias[2] __asm__("values");
               void mutate(void) { *(int *)&values_alias[0] = 0; }
               void foo(int i) { const int v = values[i]; if (v > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {5, 7};
               void foo(int i) { int v = values[i]; v = 0;
                                 if (v > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {5, 7};
               void foo(int i) { volatile int v = values[i];
                                 if (v > 11) link_error(); }"#,
        r#"void side_effect(void); void link_error(void);
               static const int values[2] = {5, 7};
               void foo(int i) { const int v = values[i];
                                 if ((side_effect(), v > 11)) link_error(); }"#,
        r#"void link_error(void);
               static const struct { int a; int b; } values[1][1] = {{{1000, 1}}};
               void mutate(int i, int j) { *(int *)&values[i][j].b = 0; }
               void foo(int i, int j) { const int v = values[i][j].b;
                                        if (v <= 0 || v > 2) link_error(); }"#,
        r#"void link_error(void);
               static const struct { int a : 4; int b; } values[1] = {{1, 2}};
               void foo(int i) { const int v = values[i].b;
                                 if (v <= 0 || v > 2) link_error(); }"#,
        r#"void link_error(void);
               static const struct { int a; int b; } values[1] = {{1000, 1}};
               void foo(void) { const int v = values[9].b;
                                if (v <= 0 || v > 2) link_error(); }"#,
        r#"void link_error(void);
               static const struct { int a; int b; } values[2] = {{1000, 1}, {1001, 3}};
               void foo(int i) { const int v = values[i].b;
                                 if (v <= 2) link_error(); }"#,
    ];
    for src in cases {
        assert_aggregate_value_condition(src, None);
    }
}

#[test]
fn aggregate_value_conditions_fold_only_all_null_pointer_loads() {
    assert_aggregate_value_condition(
        r#"void link_error(void);
               struct op { int code; void (*handler)(void); };
               static const struct op ops[3] = {{1, 0}, {2}, {3, 0}};
               void foo(int i) { if (ops[i].handler) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static void *const fns[4] = {0};
               void foo(int i) { if (fns[i]) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static void *const fns[2] = {0};
               void foo(int i) { if (!fns[i]) link_error(); }"#,
        Some(true),
    );

    let cases = [
        r#"void link_error(void); static void handle(void) { }
               static void *const fns[2] = {0, handle};
               void foo(int i) { if (fns[i]) link_error(); }"#,
        r#"int value; void link_error(void);
               static int *const ptrs[1] = {&value};
               void foo(int i) { if (ptrs[i]) link_error(); }"#,
        r#"void link_error(void);
               static int *const ptrs[1] = {(int *)1};
               void foo(int i) { if (ptrs[i]) link_error(); }"#,
    ];
    for src in cases {
        assert_aggregate_value_condition(src, None);
    }
}

#[test]
fn aggregate_value_conditions_fold_direct_constant_paths() {
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const struct car { int speed; int tire_pressure[4]; } cars[] = {
                   {75, {10, 20, 30, 40}}, {35, {12, 34, 56, 78}}, {40, {19, 28, 37, 46}}
               };
               void foo(void) { if (cars[1].tire_pressure[2] != 56) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const int values[3] = {5, 7, 11};
               void foo(void) { if (values[1] == 7) link_error(); }"#,
        Some(true),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void foo(void) { if (values[1] != 3.0) link_error(); }"#,
        Some(false),
    );

    let cases = [
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(int i) { if (values[i] > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(int i) { if (values[i = 1] > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(void) { if (values[0] == values[1]) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(void) { if (__builtin_constant_p(values[0])) link_error(); }"#,
        r#"void link_error(void); static const volatile int values[2] = {1, 5};
               void foo(void) { if (values[0] > 11) link_error(); }"#,
        r#"void link_error(void); static const int values[2] = {1, 5};
               void foo(void) { if (values[9] > 11) link_error(); }"#,
    ];
    for src in cases {
        assert_aggregate_value_condition(src, None);
    }
    assert_aggregate_value_condition_with_fenv(
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void foo(void) { if (values[1] != 3.0) link_error(); }"#,
        None,
        true,
    );
}

#[test]
fn aggregate_value_conditions_fold_only_proven_float_loads() {
    let mut negative_zero = [0u8; 16];
    negative_zero[15] = 0x80;
    assert!(crate::ast::FloatConst::Float128(negative_zero).is_zero());

    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const double values[4] = {0.5, 1.5, 2.5, 3.5};
               void foo(int i) { const double v = values[i];
                                 if (v < 0.5 || v > 3.5) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const double values[4] = {0.5, 1.5, 2.5, 3.5};
               void foo(int i) { const double v = values[i];
                                 if (v != v) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const long double values[2] = {0.5L, 3.5L};
               void foo(int i) { const long double v = values[i];
                                 if (v < 0.5L || v > 3.5L) link_error(); }"#,
        Some(false),
    );
    assert_aggregate_value_condition(
        r#"void link_error(void);
               static const long double values[1] = {0x1p-16382L};
               void foo(void) { const long double v = values[0];
                                if (v) link_error(); }"#,
        Some(true),
    );

    let cases = [
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void foo(int i) { const double v = values[i];
                                 if (v < 2.0) link_error(); }"#,
        r#"void link_error(void); static const double values[2] = {0.5, 1.5};
               void foo(int i) { const double v = values[i];
                                 if ((int)v > 0) link_error(); }"#,
        r#"void link_error(void); static const double values[4] = {0.5, 1.5};
               void foo(int i) { const double v = values[i];
                                 if (v < 0.5 || v > 3.5) link_error(); }"#,
        r#"void link_error(void);
               static const double values[2] = {1.0, __builtin_nan("")};
               void foo(int i) { const double v = values[i];
                                 if (v != v) link_error(); }"#,
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void mutate(int i) { *(double *)&values[i] = 0.0; }
               void foo(int i) { const double v = values[i];
                                 if (v < 0.5 || v > 3.5) link_error(); }"#,
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void foo(int i) { volatile double v = values[i];
                                 if (v < 0.5 || v > 3.5) link_error(); }"#,
    ];
    for src in cases {
        assert_aggregate_value_condition(src, None);
    }
    assert_aggregate_value_condition_with_fenv(
        r#"void link_error(void); static const double values[2] = {1.0, 3.0};
               void foo(int i) { const double v = values[i];
                                 if (v < 0.5 || v > 3.5) link_error(); }"#,
        None,
        true,
    );

    let src = r#"void link_error(void);
            static const double values[4] = {0.5, 1.5, 2.5, 3.5};
            void foo(int i) {
                const double v = values[i];
                if (v < 0.5 || v > 3.5) link_error();
                if (v != v) link_error();
            }"#;
    let (prog, diags) = crate::parser::parse(src.as_bytes(), "<aggregate-float-test>");
    assert!(!diags
        .iter()
        .any(|d| matches!(d.sev, crate::diagnostics::Severity::Error)));
    let (mut module, _) = ir::lower(prog).expect("lower");
    assert!(fold_aggregate_value_conditions(&mut module));
    let f = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "foo" => Some(f),
            _ => None,
        })
        .expect("foo");
    let conds: Vec<_> = f
        .body
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter_map(|item| match item {
            BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
            _ => None,
        })
        .collect();
    assert_eq!(conds.len(), 2);
    assert!(conds
        .iter()
        .all(|cond| matches!(cond, Expr::Int { v: 0, .. })));
}

/// 共享类型 DAG 上 `type_has_vla_dim` 必须只访问每个字段表一次：每层两个
/// 字段指向**同一个** `Arc<Vec<Field>>`，朴素递归的代价是路径数 2^levels。
/// `net/sctp/sm_statefuns.c` 的 `InlineTable::build -> count_direct_call_sites
/// -> scan_items` 实测就卡在这里（CPU 100%、RSS 恒定、栈深有界），64 层
/// = 2^64 条路径，只有带 visited 才跑得完。同时钉住「真命中不能被剪掉」。
#[test]
fn type_has_vla_dim_visits_shared_field_dag_once() {
    fn field(name: &str, ty: Type) -> crate::ast::Field {
        crate::ast::Field {
            name: name.into(),
            ty,
            offset: 0,
            bit_width: None,
            bit_offset: 0,
            quals: QualifierFlags::NONE,
            ptr_quals: vec![],
            field_align: None,
            field_packed: false,
        }
    }
    fn diamond(leaf: Type) -> Type {
        let mut ty = Type::Struct(
            "leaf".into(),
            std::sync::Arc::new(vec![field("v", leaf)]),
            8,
            false,
            false,
        );
        for i in 0..64 {
            let next = ty.clone();
            let fields = std::sync::Arc::new(vec![field("a", next.clone()), field("b", next)]);
            ty =
                Type::Struct(crate::symbol::Sym::intern(&format!("l{i}")), fields, 8, false, false);
        }
        ty
    }

    assert!(!type_has_vla_dim(&diamond(Type::Int)), "整棵树里没有 VLA 维度");

    // 叶子换成 `int[n]`（非常量维度）后，沿共享路径仍必须报命中。
    let n = Expr::Ident {
        name: Ident {
            name: "n".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Int,
    };
    let vla =
        Type::Array(TyBox::new(crate::ast::QualType::new(Type::Int)), ArraySize::Var(Box::new(n)));
    assert!(type_has_vla_dim(&diamond(vla)), "叶子里的 VLA 必须被找到");
}

#[test]
fn o2_folds_constant_if() {
    let prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(Box::new(FuncDecl {
            ret_ty: int_ty(),
            name: Ident {
                name: "main".into(),
                span: Span::point("t.c", 1, 1),
            },
            params: vec![],
            body: Some(Block {
                items: vec![BlockItem::Stmt(Stmt::If {
                    cond: Expr::Int {
                        v: 1,
                        span: Span::point("t.c", 2, 1),
                        ty: int_ty(),
                    },
                    then_: Box::new(Stmt::Return {
                        val: Some(Expr::Int {
                            v: 7,
                            span: Span::point("t.c", 3, 1),
                            ty: int_ty(),
                        }),
                        span: Span::point("t.c", 3, 1),
                    }),
                    else_: None,
                    span: Span::point("t.c", 2, 1),
                })],
                span: Span::point("t.c", 1, 1),
            }),
            span: Span::point("t.c", 1, 1),
            is_static: false,
            is_extern: false,
            is_variadic: false,
            is_weak: false,
            is_constructor: false,
            is_destructor: false,
            is_nested: false,
            is_cold: false,
            is_hot: false,
            section: None,
            alignment: None,
            visibility: None,
            alias_name: None,
            upvars: vec![],
            is_unused: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_old_style: false,
            format_kind: None,
            format_string_idx: None,
            format_first_arg: None,
            no_sanitize: vec![],
            target_clones: vec![],
            returns_nonnull: false,
            nonnull_params: Vec::new(),
            ctor_priority: None,
            dtor_priority: None,
            is_retain: false,
            is_used_attr: false,
            is_flatten: false,
            error_msg: None,
            warning_msg: None,
            deprecated_msg: None,
            ifunc_resolver: None,
            asm_output_template: None,
            is_global: false,
            is_device: false,
            is_host: false,
            is_naked: false,
            is_noreturn: false,
            is_pure: false,
            is_const_attr: false,
            returns_twice: false,
            no_instrument: false,
            is_malloc: false,
            malloc_dealloc: None,
            malloc_dealloc_argno: None,
            alloc_size: None,
            assume_aligned: None,
            warn_unused_result: false,
            is_sentinel: false,
            format_arg_idx: None,
            is_nodiscard: false,
            asm_label: None,
        }))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, 2);
    let body = &module.source().decls[0];
    if let Decl::Func(f) = body {
        assert_eq!(f.body.as_ref().unwrap().items.len(), 1);
        assert!(matches!(
            f.body.as_ref().unwrap().items[0],
            BlockItem::Stmt(Stmt::Return { .. })
        ));
    }
}

#[test]
fn o2_float_fold_respects_fenv_access() {
    let float_expr = || Expr::Binop {
        op: BinOp::Add,
        l: Box::new(Expr::Float {
            c: crate::ast::FloatConst::F64(1.5),
            span: Span::point("t.c", 1, 1),
            ty: Type::Double,
        }),
        r: Box::new(Expr::Float {
            c: crate::ast::FloatConst::F64(2.25),
            span: Span::point("t.c", 1, 1),
            ty: Type::Double,
        }),
        span: Span::point("t.c", 1, 1),
        ty: Type::Double,
    };
    // 默认 (FENV_ACCESS OFF): 浮点常量运算被折叠
    let folded = fold_expr(float_expr(), false);
    assert!(
        matches!(folded, Expr::Float { c: crate::ast::FloatConst::F64(v), .. } if (v - 3.75).abs() < 1e-12),
        "float binop should fold without FENV_ACCESS, got {folded:?}"
    );
    // FENV_ACCESS ON: 保留运行时二元运算 (舍入模式可能在运行时改变)
    let kept = fold_expr(float_expr(), true);
    assert!(
        matches!(kept, Expr::Binop { .. }),
        "float binop must not fold under FENV_ACCESS, got {kept:?}"
    );
}

#[test]
fn o2_preserves_goto_label_after_return() {
    let prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(Box::new(FuncDecl {
            ret_ty: int_ty(),
            name: Ident {
                name: "f".into(),
                span: Span::point("t.c", 1, 1),
            },
            params: vec![],
            body: Some(Block {
                items: vec![
                    BlockItem::Stmt(Stmt::If {
                        cond: Expr::Ident {
                            name: Ident {
                                name: "x".into(),
                                span: Span::point("t.c", 2, 1),
                            },
                            span: Span::point("t.c", 2, 1),
                            ty: int_ty(),
                        },
                        then_: Box::new(Stmt::Goto {
                            target: Ident {
                                name: "found".into(),
                                span: Span::point("t.c", 3, 1),
                            },
                            span: Span::point("t.c", 3, 1),
                        }),
                        else_: None,
                        span: Span::point("t.c", 2, 1),
                    }),
                    BlockItem::Stmt(Stmt::Return {
                        val: Some(Expr::Int {
                            v: 0,
                            span: Span::point("t.c", 4, 1),
                            ty: int_ty(),
                        }),
                        span: Span::point("t.c", 4, 1),
                    }),
                    BlockItem::Stmt(Stmt::Label {
                        name: Ident {
                            name: "found".into(),
                            span: Span::point("t.c", 5, 1),
                        },
                        stmt: Box::new(Stmt::Return {
                            val: Some(Expr::Int {
                                v: 1,
                                span: Span::point("t.c", 6, 1),
                                ty: int_ty(),
                            }),
                            span: Span::point("t.c", 6, 1),
                        }),
                        span: Span::point("t.c", 5, 1),
                    }),
                ],
                span: Span::point("t.c", 1, 1),
            }),
            span: Span::point("t.c", 1, 1),
            is_static: false,
            is_extern: false,
            is_variadic: false,
            is_weak: false,
            is_constructor: false,
            is_destructor: false,
            is_nested: false,
            is_cold: false,
            is_hot: false,
            section: None,
            alignment: None,
            visibility: None,
            alias_name: None,
            upvars: vec![],
            is_unused: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_old_style: false,
            format_kind: None,
            format_string_idx: None,
            format_first_arg: None,
            no_sanitize: vec![],
            target_clones: vec![],
            returns_nonnull: false,
            nonnull_params: Vec::new(),
            ctor_priority: None,
            dtor_priority: None,
            is_retain: false,
            is_used_attr: false,
            is_flatten: false,
            error_msg: None,
            warning_msg: None,
            deprecated_msg: None,
            ifunc_resolver: None,
            asm_output_template: None,
            is_global: false,
            is_device: false,
            is_host: false,
            is_naked: false,
            is_noreturn: false,
            is_pure: false,
            is_const_attr: false,
            returns_twice: false,
            no_instrument: false,
            is_malloc: false,
            malloc_dealloc: None,
            malloc_dealloc_argno: None,
            alloc_size: None,
            assume_aligned: None,
            warn_unused_result: false,
            is_sentinel: false,
            format_arg_idx: None,
            is_nodiscard: false,
            asm_label: None,
        }))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, 2);
    let body = &module.source().decls[0];
    if let Decl::Func(f) = body {
        let body = f.body.as_ref().unwrap();
        // 只钉**语义不变量**：`goto found` 的目标标签与 `found` 之后的返回体都还在。
        //
        // 形状随通道而变，不能钉 items 计数：默认（`DCC_SSA_UNSTRUCT` 开）下这类
        // 可约的 goto CFG 第一次进完整 SSA 往返，`rebuild_flat` 把块按序展开成
        // `entry` / `if.then` / `if.else` / `if.end` / `label.found` 五个顶层标签；
        // 退回 AST 通道（开关置 0）时用户标签保持原名 `found`。两条路径下
        // 共同成立的只有「标签存在、每条 goto 都有对应标签、返回体没被清掉」。
        fn walk_items(items: &[BlockItem], f: &mut dyn FnMut(&Stmt)) {
            for item in items {
                if let BlockItem::Stmt(s) = item {
                    walk_stmt(s, f);
                }
            }
        }
        fn walk_stmts(b: &Block, f: &mut dyn FnMut(&Stmt)) {
            walk_items(&b.items, f);
        }
        fn walk_stmt(s: &Stmt, f: &mut dyn FnMut(&Stmt)) {
            f(s);
            match s {
                Stmt::Label { stmt, .. } => walk_stmt(stmt, f),
                Stmt::If { then_, else_, .. } => {
                    walk_stmt(then_, f);
                    if let Some(e) = else_ {
                        walk_stmt(e, f);
                    }
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } => walk_stmt(body, f),
                Stmt::For { body, .. } => walk_stmt(body, f),
                Stmt::Block { b, .. } => walk_stmts(b, f),
                Stmt::Switch { prelude, cases, .. } => {
                    walk_items(prelude, f);
                    for c in cases {
                        walk_stmts(&c.body, f);
                    }
                },
                _ => {},
            }
        }
        let mut labels: Vec<String> = Vec::new();
        let mut gotos: Vec<String> = Vec::new();
        walk_stmts(body, &mut |s| match s {
            Stmt::Label { name, .. } => labels.push(name.name.to_string()),
            Stmt::Goto { target, .. } => gotos.push(target.name.to_string()),
            _ => {},
        });
        assert!(
            labels.iter().any(|l| l == "found" || l.ends_with(".found")),
            "label after return must survive DCE: labels={labels:?}"
        );
        assert!(!gotos.is_empty(), "`goto found` 本身不该被清：labels={labels:?}");
        for g in &gotos {
            assert!(labels.contains(g), "goto {g} 的目标标签不见了: labels={labels:?}");
        }
    }
}

/// `dce_block` 不得把 Label 后面到本 block 末尾（或下一个顶层 Return）
/// 之间的顶层 item 当不可达清掉。旧实现只保 Label 本身、把 `out: <body>; return s;`
/// 里的 `return s;` 清掉 ⇒ `goto out` 从 out 直落进 late 再从函数尾 fall-off。
///
/// 直接对 `dce_block` 单元测（不走完整 `optimize`），避免其他 pass 混进信号。
/// 修复前：items.len()==5（两个顶层 Return 被清）；修复后：items.len()==7。
#[test]
fn dce_block_retains_items_after_label() {
    let src = b"int f(int n) {\n\
                      int s = n;\n\
                      goto out;\n\
                      return 999;\n\
                    out:\n\
                      s -= 3;\n\
                      return s;\n\
                    late:\n\
                      s -= 5;\n\
                      return s;\n\
                  }\n";
    let (prog, diags) = crate::parser::parse(src, "g2-dce.c");
    assert!(
        diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "parse errors: {:?}",
        diags
    );
    let f = prog
        .decls
        .iter()
        .find_map(|d| {
            if let Decl::Func(f) = d {
                if f.name.name == "f" {
                    Some(f)
                } else {
                    None
                }
            } else {
                None
            }
        })
        .expect("func f");
    let mut items = f.body.as_ref().unwrap().items.clone();
    // 预处理：确认入参形状已如预期（Goto + Return + Label + Return + Label + Return）。
    let pre_returns = items
        .iter()
        .filter(|it| matches!(it, BlockItem::Stmt(Stmt::Return { .. })))
        .count();
    let pre_labels = items
        .iter()
        .filter(|it| matches!(it, BlockItem::Stmt(Stmt::Label { .. })))
        .count();
    assert_eq!(pre_labels, 2, "夹具应含 out: / late: 两个 Label");
    assert!(pre_returns >= 3, "夹具应有 ≥ 3 个顶层 Return (999/s/s)，实得 {pre_returns}");

    dce_block(&mut items);

    let post_returns = items
        .iter()
        .filter(|it| matches!(it, BlockItem::Stmt(Stmt::Return { .. })))
        .count();
    let post_labels = items
        .iter()
        .filter(|it| matches!(it, BlockItem::Stmt(Stmt::Label { .. })))
        .count();
    assert_eq!(post_labels, 2, "两个 Label 必须保留");
    // 原始诉求仍然成立：`out:`/`late:` **之后**各自的 `return s;` 必须还在
    // （落到函数尾 fall-off 会让 `%eax` 取到上一个标签里的残值）。
    //
    // 而 `goto out;` 与 `out:` 之间那条 `return 999;` 现在是**真不可达**、会被删掉：
    // 本轮给 `stopped` 补了 `goto`/`break`/`continue` 三条终止判据（内联会把被调方的
    // `return;` 改写成 `goto __inl<N>__end;`，只认 `Return` 时死尾段根本删不掉 ——
    // `arch/x86/mm/ioremap.o` 那 7 行 `efi_mem_type` 就是这个机制）。旧断言
    // 「≥ 3 个 Return」是那个实现缺口的产物，gcc 同样不发这条 `return 999`。
    assert_eq!(
            post_returns, 2,
            "Label 之后各自的顶层 Return 必须保留（out后/late后各一条），而 goto 与首个 Label 之间的 `return 999` 属于不可达，实得 {post_returns} 个 Return"
        );
}

/// 修复后仍须确保：**没有 Label** 时，Return 后的真不可达仍被清掉（dce 不能完全不删）。
#[test]
fn dce_block_still_prunes_pure_dead_after_return() {
    let src = b"int f(int n) {\n\
                      if (n == 0) {\n\
                          return 1;\n\
                          n = 42;\n\
                          n = 43;\n\
                      }\n\
                      return 2;\n\
                  }\n";
    let (prog, _diags) = crate::parser::parse(src, "g2-dce-still.c");
    let f = prog
        .decls
        .iter()
        .find_map(|d| {
            if let Decl::Func(f) = d {
                if f.name.name == "f" {
                    Some(f)
                } else {
                    None
                }
            } else {
                None
            }
        })
        .expect("func f");
    // 直接将 内层 If-then block 拉出来 dce。
    // 入参 then_ block: [Return 1, n=42, n=43] → dce 后: [Return 1] (1 个)。
    let mut found_then_items: Option<Vec<BlockItem>> = None;
    for it in &f.body.as_ref().unwrap().items {
        if let BlockItem::Stmt(Stmt::If { then_, .. }) = it {
            if let Stmt::Block { b, .. } = &**then_ {
                found_then_items = Some(b.items.clone());
                break;
            }
        }
    }
    let mut then_items = found_then_items.expect("if-then block");
    assert!(
        then_items.len() >= 3,
        "夹具内部预期 [Return 1, n=42, n=43], 实得 len={}",
        then_items.len()
    );
    dce_block(&mut then_items);
    assert_eq!(
        then_items.len(),
        1,
        "修后仍需将 Return 后的**非 Label** 不可达清掉 (len 应为 1)"
    );
}

#[test]
fn o1_inlines_always_inline_with_params() {
    let span = Span::point("t.c", 1, 1);
    let int = int_ty();
    let x_ident = || Expr::Ident {
        name: Ident {
            name: "x".into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: int.clone(),
    };
    let sq = Decl::Func(Box::new(FuncDecl {
        ret_ty: int.clone(),
        name: Ident {
            name: "sq".into(),
            span: span.clone(),
        },
        params: vec![crate::ast::Param {
            quals: crate::ast::QualifierFlags::NONE,
            ty: int.clone(),
            name: Some(Ident {
                name: "x".into(),
                span: span.clone(),
            }),
            span: span.clone(),
            vla_dim: None,
            home: None,
            unproto_params: false,
        }],
        body: Some(Block {
            items: vec![BlockItem::Stmt(Stmt::Return {
                val: Some(Expr::Binop {
                    op: BinOp::Mul,
                    l: Box::new(x_ident()),
                    r: Box::new(x_ident()),
                    span: span.clone(),
                    ty: int.clone(),
                }),
                span: span.clone(),
            })],
            span: span.clone(),
        }),
        span: span.clone(),
        is_static: true,
        is_extern: false,
        is_variadic: false,
        is_weak: false,
        is_constructor: false,
        is_destructor: false,
        is_nested: false,
        is_cold: false,
        is_hot: false,
        section: None,
        alignment: None,
        visibility: None,
        alias_name: None,
        upvars: vec![],
        is_unused: false,
        is_noinline: false,
        is_always_inline: true,
        is_inline: false,
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: vec![],
        target_clones: vec![],
        returns_nonnull: false,
        nonnull_params: Vec::new(),
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: false,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    }));
    let main_fn = Decl::Func(Box::new(FuncDecl {
        ret_ty: int.clone(),
        name: Ident {
            name: "main".into(),
            span: span.clone(),
        },
        params: vec![],
        body: Some(Block {
            items: vec![BlockItem::Stmt(Stmt::Return {
                val: Some(Expr::Call {
                    callee: Box::new(Expr::Ident {
                        name: Ident {
                            name: "sq".into(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                        ty: int.clone(),
                    }),
                    args: vec![Expr::Int {
                        v: 5,
                        span: span.clone(),
                        ty: int.clone(),
                    }],
                    span: span.clone(),
                    ty: int.clone(),
                }),
                span: span.clone(),
            })],
            span: span.clone(),
        }),
        span: span.clone(),
        is_static: false,
        is_extern: false,
        is_variadic: false,
        is_weak: false,
        is_constructor: false,
        is_destructor: false,
        is_nested: false,
        is_cold: false,
        is_hot: false,
        section: None,
        alignment: None,
        visibility: None,
        alias_name: None,
        upvars: vec![],
        is_unused: false,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: vec![],
        target_clones: vec![],
        returns_nonnull: false,
        nonnull_params: Vec::new(),
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: false,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    }));
    let prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![sq, main_fn],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, 1);
    // 内联后 `sq`（static && always_inline）已无引用，DCE 会把它整个删掉，
    // 因此 `main` 不再固定在下标 1。按名字查找，不假设声明顺序。
    let main_body = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) if f.name.name == "main" => f.body.as_ref(),
            _ => None,
        })
        .expect("main not found after inlining");
    match &main_body.items[0] {
        BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Int { v: 25, .. }),
            ..
        }) => {},
        other => panic!("expected inlined constant 25, got {other:?}"),
    }
}

#[test]
fn o2_preserves_label_in_dead_if_branch() {
    // `if (0) { lbl: ... }` 中的标签可被 goto 跳入,
    // 常量分支折叠不能丢弃它 (否则 codegen unresolved label 崩溃)。
    let span = Span::point("t.c", 1, 1);
    let int = int_ty();
    let func = Decl::Func(Box::new(FuncDecl {
        ret_ty: int.clone(),
        name: Ident {
            name: "f".into(),
            span: span.clone(),
        },
        params: vec![],
        body: Some(Block {
            items: vec![BlockItem::Stmt(Stmt::If {
                cond: Expr::Int {
                    v: 0,
                    span: span.clone(),
                    ty: int.clone(),
                },
                then_: Box::new(Stmt::Block {
                    b: Block {
                        items: vec![BlockItem::Stmt(Stmt::Label {
                            name: Ident {
                                name: "undo".into(),
                                span: span.clone(),
                            },
                            stmt: Box::new(Stmt::Expr {
                                e: Expr::Int {
                                    v: 1,
                                    span: span.clone(),
                                    ty: int.clone(),
                                },
                                span: span.clone(),
                            }),
                            span: span.clone(),
                        })],
                        span: span.clone(),
                    },
                    span: span.clone(),
                }),
                else_: None,
                span: span.clone(),
            })],
            span: span.clone(),
        }),
        span: span.clone(),
        is_static: false,
        is_extern: false,
        is_variadic: false,
        is_weak: false,
        is_constructor: false,
        is_destructor: false,
        is_nested: false,
        is_cold: false,
        is_hot: false,
        section: None,
        alignment: None,
        visibility: None,
        alias_name: None,
        upvars: vec![],
        is_unused: false,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: vec![],
        target_clones: vec![],
        returns_nonnull: false,
        nonnull_params: Vec::new(),
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: false,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    }));
    let prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![func],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, 2);
    let body = &module.source().decls[0];
    if let Decl::Func(f) = body {
        let items = f.body.as_ref().unwrap().items.clone();
        let has_label = items.iter().any(|item| match item {
            BlockItem::Stmt(Stmt::If { then_, .. }) => stmt_has_label(then_),
            BlockItem::Stmt(s) => stmt_has_label(s),
            _ => false,
        });
        assert!(has_label, "label in dead if branch must survive -O2 fold");
    }
}

// Inline policy tests (parser-driven for conciseness)

/// Helper: parse source, lower, optimize at given level, return Program.
fn optimize_src(src: &[u8], level: u8) -> Program {
    let (prog, diags) = crate::parser::parse(src, "inline-test.c");
    assert!(
        diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "parse errors: {:?}",
        diags
    );
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, level);
    module.source().clone()
}

/// Check if main() body contains a Call expression (i.e. not inlined).
fn main_has_call(prog: &Program) -> bool {
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.name.name == "main" {
                if let Some(b) = &f.body {
                    return block_has_call(b);
                }
            }
        }
    }
    false
}

fn block_has_call(b: &Block) -> bool {
    b.items.iter().any(|it| match it {
        BlockItem::Stmt(s) => stmt_has_call(s),
        _ => false,
    })
}

fn stmt_has_call(s: &Stmt) -> bool {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => expr_has_call(e),
        Stmt::Block { b, .. } => block_has_call(b),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_call(cond)
                || stmt_has_call(then_)
                || else_.as_ref().is_some_and(|e| stmt_has_call(e))
        },
        _ => false,
    }
}

fn expr_has_call(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } => true,
        Expr::Binop { l, r, .. } => expr_has_call(l) || expr_has_call(r),
        Expr::Unary { e, .. } | Expr::Cast { e, .. } => expr_has_call(e),
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_has_call(cond) || expr_has_call(then_) || expr_has_call(else_),
        _ => false,
    }
}

#[test]
fn noinline_is_respected_at_o1() {
    // noinline function must NOT be inlined even if small
    let prog = optimize_src(
        b"__attribute__((noinline)) static int f(int x) { return x + 1; }\n\
              int main(void) { return f(5); }\n",
        1,
    );
    assert!(main_has_call(&prog), "noinline function should not be inlined");
}

#[test]
fn always_inline_large_body_inlined_at_o0() {
    // always_inline with body > 8 items must still be inlined at O0
    let prog = optimize_src(
        b"__attribute__((always_inline)) static inline int big(int x) {\n\
              int a = x+1; int b = a+2; int c = b+3; int d = c+4;\n\
              int e = d+5; int f = e+6; int g = f+7; int h = g+8;\n\
              int i = h+9; return i;\n\
              }\n\
              int main(void) { return big(0); }\n",
        0,
    );
    assert!(
        !main_has_call(&prog),
        "always_inline must be inlined at O0 regardless of body size"
    );
}

#[test]
fn always_inline_plus_noinline_always_inline_wins() {
    // When both always_inline and noinline are set, always_inline wins (GCC)
    let prog = optimize_src(
        b"__attribute__((always_inline, noinline)) static inline int f(int x) {\n\
              return x * 2;\n\
              }\n\
              int main(void) { return f(3); }\n",
        1,
    );
    assert!(!main_has_call(&prog), "always_inline should win over noinline");
}

#[test]
fn o0_does_not_inline_regular_static_inline() {
    // Regular static inline must NOT be inlined at O0
    let prog = optimize_src(
        b"static inline int f(int x) { return x + 1; }\n\
              int main(void) { return f(5); }\n",
        0,
    );
    assert!(main_has_call(&prog), "regular static inline should not be inlined at O0");
}

/// 只给下面三条用例用的计数器：递归数一个函数体里 `Stmt::Label` / `Stmt::Goto` 各几条。
/// 不在生产代码里复用，也不拿它当任何优化判据（生产代码的同一事实由
/// [`rewrite_returns_to_dest`] 自己报）。
fn count_labels_gotos(prog: &crate::ast::Program, fname: &str) -> (usize, usize) {
    fn count_block(b: &Block) -> (usize, usize) {
        let (mut l, mut g) = (0usize, 0usize);
        for it in &b.items {
            let (dl, dg) = match it {
                BlockItem::Stmt(s) => count_stmt(s),
                BlockItem::Decl(Decl::Func(f)) => {
                    f.body.as_ref().map(count_block).unwrap_or((0, 0))
                },
                _ => (0, 0),
            };
            l += dl;
            g += dg;
        }
        (l, g)
    }
    fn count_stmt(s: &Stmt) -> (usize, usize) {
        let mut sres = match s {
            Stmt::Label { stmt, .. } => {
                let (l, g) = count_stmt(stmt);
                return (l + 1, g);
            },
            Stmt::Goto { .. } => (0usize, 1usize),
            _ => (0usize, 0usize),
        };
        match s {
            Stmt::If { then_, else_, .. } => {
                sres.0 += count_stmt(then_).0;
                sres.1 += count_stmt(then_).1;
                if let Some(e) = else_ {
                    let (l, g) = count_stmt(e);
                    sres.0 += l;
                    sres.1 += g;
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                let (l, g) = count_stmt(body);
                sres.0 += l;
                sres.1 += g;
            },
            Stmt::Block { b, .. } => {
                let (l, g) = count_block(b);
                sres.0 += l;
                sres.1 += g;
            },
            Stmt::Switch { cases, prelude, .. } => {
                for it in prelude {
                    if let BlockItem::Stmt(st) = it {
                        let (l, g) = count_stmt(st);
                        sres.0 += l;
                        sres.1 += g;
                    }
                }
                for c in cases {
                    let (l, g) = count_block(&c.body);
                    sres.0 += l;
                    sres.1 += g;
                }
            },
            _ => {},
        }
        sres
    }
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.name.name == fname {
                return f.body.as_ref().map(count_block).unwrap_or((0, 0));
            }
        }
    }
    (0, 0)
}

/// 拼接一个体内**没有 `return`** 的 `__always_inline` 助手时，不得留下
/// 「没人引用的出口标签」。多发一条死标签会让整个 caller 函数被
/// `ssa/structure.rs::stmt_has_unstructured_flow` 归为非结构化，而 `run_ssa_passes` 对
/// 非结构化函数只走 analysis-only 分支（不回写 AST）⇒ 它的常量 `switch` 进不了
/// SCCP，内核那族尺寸检查宏的 `default:` 陷阱调用就这么活到了链接期。
#[test]
fn general_inline_of_void_body_without_return_emits_no_exit_label() {
    let prog = optimize_src(
        b"extern void trap_v(void);\n\
              static inline __attribute__((always_inline)) void sw(int size) {\n\
              \tswitch (size) { case 4: break; case 8: break; default: trap_v(); break; }\n\
              }\n\
              void r(const volatile long *p) { sw((int)sizeof(*p)); }\n",
        2,
    );
    let (labels, gotos) = count_labels_gotos(&prog, "r");
    assert_eq!(
        (labels, gotos),
        (0, 0),
        "无 return 的 callee 拼接完不该有出口标签/跳转（实测旧行为是 1/0：\
             那条死标签把 r 踢出 SCCP 通道，trap_v 因此活到产物里）"
    );
}

/// 反向护栏（防「矫枉过正」）：callee 体内**有** `return` 时，出口标签与跳转必须还在 ——
/// 否则目的地语句会被 callee 的提前跳出绕过。与 `g2_dce_block_retains_items_after_label`
/// 正反成对写法同纪律。调用点用 `t = half(t);`（`x = f(...)` 是已被接的形状），
/// 不能写成 `return half(y) + 1;` —— 嵌在更大表达式里的调用根本不展开。
#[test]
fn general_inline_of_body_with_return_keeps_exit_label() {
    let prog = optimize_src(
        b"static inline __attribute__((always_inline)) int half(int x) {\n\
              \tif (x < 0) { return -1; }\n\treturn x / 2;\n}\n\
              int h(int y) { int t = y; t = half(t); return t + 1; }\n",
        2,
    );
    let (labels, gotos) = count_labels_gotos(&prog, "h");
    assert!(
        labels >= 1 && gotos >= 1,
        "有 return 的被拼接体必须保留出口标签与指向它的 goto（得 labels={labels} gotos={gotos}）"
    );
}

/// -O0/-O1 契约：这两个档位本就不走 `try_static_inline_general`（门在 `level < 2` 直接
/// return false），所以出口标签/跳转都该是 0，caller 仍是一次真调用。
#[test]
fn general_inline_exit_label_gates_are_absent_below_o2() {
    let src = b"extern void trap_v(void);\n\
                    static inline __attribute__((always_inline)) void sw(int size) {\n\
                    \tswitch (size) { case 4: break; default: trap_v(); break; }\n\
                    }\n\
                    void r(const volatile long *p) { sw((int)sizeof(*p)); }\n";
    for level in [0u8, 1u8] {
        let prog = optimize_src(src, level);
        let (labels, gotos) = count_labels_gotos(&prog, "r");
        assert_eq!(
            (labels, gotos),
            (0, 0),
            "-O{level} 不应发生函数体级拼接（出口标签/跳转必为 0）"
        );
    }
}

/// `return f(...);` 且 callee 返回 **void**：callee 的体里没有 `return`（走完体就是
/// 返回），展开块末尾必须补回 `return;`。丢掉的后果不是少一条优化 —— kbuild22 的
/// `--boot` 就是死在 `lib/maple_tree.c::mas_topiary_replace` 的
/// `if (mte_is_leaf(old_enode)) return mas_free(mas, old_enode);`：释放旧叶之后落入
/// 第二循环，用死叶做 `mas_find_child`，读到叶的 `slots[15]`（NULL）后解引用地址 0。
#[test]
fn general_inline_void_callee_at_return_site_keeps_return() {
    let prog = optimize_src(
        b"extern int g;\n\
              static void f(int x) { g += x; }\n\
              void t(int leaf) { if (leaf) return f(1); g += 100; }\n",
        2,
    );
    let body = func_body(&prog, "t");
    assert!(
        block_has_valueless_return(body),
        "return f(); 展开后必须补回 return（否则会落进后面的 `g += 100;`）"
    );
}

/// 反向护栏：callee 返回**非 void** 时，展开块末尾不得画蛇添足地补 `return;` ——
/// 那会把「callee 没走到 return 的路径」（UB 但不该改变其它路径的产物）变成
/// 「提前归还一个未定义值」。
#[test]
fn general_inline_nonvoid_callee_at_return_site_keeps_value_return() {
    let prog = optimize_src(
        b"extern int g;\n\
              static int f(int x) { if (x) return 1; g += x; return 2; }\n\
              int t(int leaf) { if (leaf) return f(1); return 0; }\n",
        2,
    );
    let body = func_body(&prog, "t");
    assert!(
            !block_has_valueless_return(body),
            "非 void callee 的展开块末尾不该出现无值 return（callee 自己的 `return e;` 才是本层的返回）"
        );
}

/// 上面两条护栏取函数体用。
fn func_body<'a>(prog: &'a crate::ast::Program, name: &str) -> &'a Block {
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.name.name == name {
                return f.body.as_ref().expect("函数体");
            }
        }
    }
    panic!("找不到函数 {name}");
}

/// 函数体（含嵌套块/分支/循环/switch）里是否有无值 `return;`。写成递归而不是钉
/// 某一层形状：`run_ssa_passes` 在 -O2 会重建 caller，块嵌套层数不是内联器的契约。
fn block_has_valueless_return(b: &Block) -> bool {
    fn in_stmt(s: &Stmt) -> bool {
        match s {
            Stmt::Return { val: None, .. } => true,
            Stmt::Return { .. } | Stmt::Expr { .. } | Stmt::Goto { .. } => false,
            Stmt::GotoIndirect { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Fallthrough { .. }
            | Stmt::EhLandingPad { .. }
            | Stmt::AsmGoto { .. } => false,
            Stmt::If { then_, else_, .. } => {
                in_stmt(then_) || else_.as_ref().is_some_and(|e| in_stmt(e))
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                in_stmt(body)
            },
            Stmt::Label { stmt, .. } => in_stmt(stmt),
            Stmt::Invoke { call, .. } => in_stmt(call),
            Stmt::Block { b, .. } => block_has_valueless_return(b),
            Stmt::Switch { cases, prelude, .. } => {
                prelude.iter().any(|it| match it {
                    BlockItem::Stmt(s) => in_stmt(s),
                    _ => false,
                }) || cases.iter().any(|c| block_has_valueless_return(&c.body))
            },
        }
    }
    b.items.iter().any(|it| match it {
        BlockItem::Stmt(s) => in_stmt(s),
        _ => false,
    })
}

#[test]
fn expr_node_count_simple() {
    // 5 + 3 => Binop(5, 3) = 3 nodes
    let e = Expr::Binop {
        op: BinOp::Add,
        l: Box::new(Expr::Int {
            v: 5,
            span: Span::point("t", 1, 1),
            ty: int_ty(),
        }),
        r: Box::new(Expr::Int {
            v: 3,
            span: Span::point("t", 1, 1),
            ty: int_ty(),
        }),
        span: Span::point("t", 1, 1),
        ty: int_ty(),
    };
    assert_eq!(expr_node_count(&e), 3);
}

#[test]
fn expr_node_count_ident() {
    let e = Expr::Ident {
        name: Ident {
            name: "x".into(),
            span: Span::point("t", 1, 1),
        },
        span: Span::point("t", 1, 1),
        ty: int_ty(),
    };
    assert_eq!(expr_node_count(&e), 1);
}

/// 臂体展开预算：小函数放行、巨大函数挡住。
///
/// 这一条盯的是本轮实测到的那件事：WALK 全开让 `sqlite3.c` 的峰值 RSS 推到 6.77GB
/// 并被 OOM 杀死。预算不看展开次数（那要隐式全局状态，并行分块下不可复现），只看
/// caller 体量 —— 一个纯函数，所以可单测、也不依赖 `OnceLock` 里那个上限的具体值。
#[test]
fn arm_budget_allows_small_callers_and_blocks_giant_ones() {
    // 取第一个 FuncDecl（文件作变量不在 `decls` 里，按名字找比按下标稳）。
    fn first_func(prog: &crate::ast::Program) -> &crate::ast::FuncDecl {
        prog.decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.body.is_some() => Some(f),
                _ => None,
            })
            .expect("夹具里应有一个带体的函数")
    }
    let (prog, _) = crate::parser::parse(
        b"int g; int f(int x){ if (x) g = 1; else g = 2; return g; }\n",
        "budget-small.c",
    );
    assert!(
        arm_budget_ok_for(first_func(&prog).body.as_ref().unwrap()),
        "几行的小函数必须能走臂体展开"
    );
    // 造一个巨大的 caller：6000 条独立赋值，节点数远超默认上限
    let mut src = String::from("int big(int x){ int a = 0;");
    for i in 0..6000 {
        src.push_str(&format!("a = a + {};", i % 7 + 1));
    }
    src.push_str("return a;}");
    let (prog, _) = crate::parser::parse(src.as_bytes(), "budget-big.c");
    let body = first_func(&prog).body.as_ref().unwrap();
    let nodes: usize = body.items.iter().map(item_node_count).sum();
    assert!(
        nodes > INLINE_ARM_BODY_NODES_DEFAULT,
        "夹具得真的超过上限才能测出拒绝（实得 {nodes}）"
    );
    assert!(!arm_budget_ok_for(body), "巨大 caller 必须被预算挡住（那是 OOM 的来源）");
}

/// 预算的量尺必须递归进**标签包住的体**。
///
/// 这是评审直测出来的那个 fail-open：`stmt_node_count` 以前带 `_ => 1`，于是一个
/// 把整段体括在 `L:{...}` 里的 caller 只被计成几个节点。Lua 的 `vmcase(l)` 展开就是
/// `L_OP_MOVE: {…}`，所以「按 caller 体量限住才敢默认开」这句话在标签形语料上
/// 完全不成立。本例就是钉这一条的回归判据。
#[test]
fn arm_budget_counts_statements_wrapped_in_a_label() {
    fn first_func(prog: &crate::ast::Program) -> &crate::ast::FuncDecl {
        prog.decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.body.is_some() => Some(f),
                _ => None,
            })
            .expect("夹具里应有一个带体的函数")
    }
    // 同样的体，一种直接平铺、一种括在标签下：两者节点数必须同一量级。
    let mut flat = String::from("int f(int x){ int a = 0;");
    let mut labeled = String::from("int f(int x){ int a = 0; L0: {");
    for i in 0..1200 {
        let s = format!("a = a + {};", i % 7 + 1);
        flat.push_str(&s);
        labeled.push_str(&s);
    }
    flat.push_str("return a;}");
    labeled.push_str("} return a;}");
    let (pf, _) = crate::parser::parse(flat.as_bytes(), "budget-flat.c");
    let (pl, _) = crate::parser::parse(labeled.as_bytes(), "budget-label.c");
    let n_flat = arm_body_nodes(
        pf.decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) => f.body.as_ref(),
                _ => None,
            })
            .unwrap(),
    );
    let body_l = first_func(&pl).body.as_ref().unwrap();
    let n_label = arm_body_nodes(body_l);
    assert!(
        n_label.saturating_mul(2) >= n_flat,
        "标签形不得只量出平铺形的一半以下（实得 标签={n_label} 平铺={n_flat}）"
    );
    assert!(n_label > INLINE_ARM_BODY_NODES_DEFAULT, "夹具得真的超上限（实得 {n_label}）");
    assert!(!arm_budget_ok_for(body_l), "括在标签里的巨大体同样必须被预算挡住");
}

/// `switch` 的 `prelude` 也是 caller 体的一部分，不得从预算量尺里漏掉。
#[test]
fn arm_budget_counts_switch_prelude() {
    fn body_of(prog: &crate::ast::Program) -> &Block {
        prog.decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) => f.body.as_ref(),
                _ => None,
            })
            .expect("夹具里应有一个带体的函数")
    }
    let pad: String = (0..1200)
        .map(|i| format!("a = a + {};\n", i % 7 + 1))
        .collect();
    // 两份同体积的体：一份平铺在 switch 之前，一份真的放进 `prelude`。漏计 `prelude`
    // 时两者的节点数会差出一整个 pad（而不是像旧版本那样只测平铺那一份 —— 它对
    // 「prelude 进不进账」零约束）。
    let flat =
        format!("int f(int x){{ int a = 0; {pad} switch (a) {{ case 1: return 2; }} return a;}}");
    let pre =
        format!("int f(int x){{ int a = 0; switch (a) {{ {pad} case 1: return 2; }} return a;}}");
    let (pf, _) = crate::parser::parse(flat.as_bytes(), "budget-flat2.c");
    let (pp, _) = crate::parser::parse(pre.as_bytes(), "budget-prelude.c");
    let n_flat = arm_body_nodes(body_of(&pf));
    let n_pre = arm_body_nodes(body_of(&pp));
    assert!(
            n_pre.saturating_mul(2) >= n_flat,
            "prelude 里那 1200 条必须与平铺同量级（实得 prelude={n_pre} 平铺={n_flat} ⇒ prelude 被漏计）"
        );
    assert!(n_pre > INLINE_ARM_BODY_NODES_DEFAULT, "夹具得真的超上限（实得 {n_pre}）");
    assert!(!arm_budget_ok_for(body_of(&pp)), "prelude 巨大的 caller 必须被预算挡住");
}

#[test]
fn estimate_inline_cost_small_func() {
    // A simple return x+1 function should have low cost
    let (prog, _) = crate::parser::parse(b"static int f(int x) { return x + 1; }\n", "cost-test.c");
    if let Decl::Func(f) = &prog.decls[0] {
        let body = f.body.as_ref().unwrap();
        let args = vec![Expr::Int {
            v: 5,
            span: Span::point("t", 1, 1),
            ty: int_ty(),
        }];
        let cost = estimate_inline_cost(f, body, &args);
        assert!(
            cost <= INLINE_COST_LIMIT_STMT,
            "small function cost {} should be <= {}",
            cost,
            INLINE_COST_LIMIT_STMT
        );
    } else {
        panic!("expected FuncDecl");
    }
}

/// Profile-guided inline: hot caller at O2 should relax the
/// heuristic (allow non-static, higher cost threshold).
#[test]
fn profile_guided_inline_hot_caller_relaxed_threshold() {
    let sp = Span::point("t.c", 1, 1);
    // callee: non-static, 2 params, body cost = 3 (return x+y)
    let callee = FuncDecl {
        ret_ty: int_ty(),
        name: Ident {
            name: "add".into(),
            span: sp.clone(),
        },
        params: vec![
            crate::ast::Param {
                quals: crate::ast::QualifierFlags::NONE,
                name: Some(Ident {
                    name: "x".into(),
                    span: sp.clone(),
                }),
                ty: int_ty(),
                span: sp.clone(),
                vla_dim: None,
                home: None,
                unproto_params: false,
            },
            crate::ast::Param {
                quals: crate::ast::QualifierFlags::NONE,
                name: Some(Ident {
                    name: "y".into(),
                    span: sp.clone(),
                }),
                ty: int_ty(),
                span: sp.clone(),
                vla_dim: None,
                home: None,
                unproto_params: false,
            },
        ],
        body: Some(Block {
            items: vec![BlockItem::Stmt(Stmt::Return {
                val: Some(Expr::Binop {
                    op: BinOp::Add,
                    l: Box::new(Expr::Ident {
                        name: Ident {
                            name: "x".into(),
                            span: sp.clone(),
                        },
                        span: sp.clone(),
                        ty: int_ty(),
                    }),
                    r: Box::new(Expr::Ident {
                        name: Ident {
                            name: "y".into(),
                            span: sp.clone(),
                        },
                        span: sp.clone(),
                        ty: int_ty(),
                    }),
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
            })],
            span: sp.clone(),
        }),
        span: sp.clone(),
        is_static: false,
        is_extern: false,
        is_variadic: false,
        is_weak: false,
        is_constructor: false,
        is_destructor: false,
        is_nested: false,
        is_cold: false,
        is_hot: false,
        section: None,
        alignment: None,
        visibility: None,
        alias_name: None,
        upvars: vec![],
        is_unused: false,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: vec![],
        target_clones: vec![],
        returns_nonnull: false,
        nonnull_params: Vec::new(),
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: false,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    };

    // 内联表存的是 `Arc` 函数体快照；测试侧按同口径构造单元素表。
    let mut funcs: HashMap<String, std::sync::Arc<FuncDecl>> = HashMap::new();
    funcs.insert("add".into(), std::sync::Arc::new(callee.clone()));
    let table = InlineTable {
        funcs,
        sites: HashMap::new(),
        asm_names: std::collections::HashSet::new(),
        // 事实表留空：判决会回落到逐次重算的旧路径（本测试只关心档位/成本）。
        facts: HashMap::new(),
        reaches: HashMap::new(),
    };
    let args = vec![
        Expr::Int {
            v: 1,
            span: sp.clone(),
            ty: int_ty(),
        },
        Expr::Int {
            v: 2,
            span: sp.clone(),
            ty: int_ty(),
        },
    ];

    // O2 + caller_is_hot=false: non-static with params should REJECT
    let result_cold = try_inline_call("add", &args, &table, 2, false, false, 0);
    assert!(
        result_cold.is_none(),
        "O2 cold caller should reject non-static callee with params"
    );

    // O2 + caller_is_hot=true: profile-relaxed should ACCEPT
    let result_hot = try_inline_call("add", &args, &table, 2, false, true, 0);
    assert!(
        result_hot.is_some(),
        "O2 hot caller should inline non-static callee (profile-relaxed)"
    );

    // O2 + non-hot caller + hot callee: PGO 热度阈值下发到被调方，放宽成立。
    let mut hot_body = callee.clone();
    hot_body.is_hot = true;
    let mut hot_funcs: HashMap<String, std::sync::Arc<FuncDecl>> = HashMap::new();
    hot_funcs.insert("add".into(), std::sync::Arc::new(hot_body));
    let hot_table = InlineTable {
        funcs: hot_funcs,
        sites: HashMap::new(),
        asm_names: std::collections::HashSet::new(),
        facts: HashMap::new(),
        reaches: HashMap::new(),
    };
    let result_hot_callee = try_inline_call("add", &args, &hot_table, 2, false, false, 0);
    assert!(result_hot_callee.is_some(), "O2 hot callee should relax expression inlining");

    // hot caller 不得借道放宽 cold callee。
    let mut cold_body = callee.clone();
    cold_body.is_cold = true;
    let mut cold_funcs: HashMap<String, std::sync::Arc<FuncDecl>> = HashMap::new();
    cold_funcs.insert("add".into(), std::sync::Arc::new(cold_body));
    let cold_table = InlineTable {
        funcs: cold_funcs,
        sites: HashMap::new(),
        asm_names: std::collections::HashSet::new(),
        facts: HashMap::new(),
        reaches: HashMap::new(),
    };
    let result_cold_callee = try_inline_call("add", &args, &cold_table, 2, false, true, 0);
    assert!(result_cold_callee.is_none(), "hot caller must not relax cold callee");
}
#[test]
fn dce_roots_follow_addresses_in_static_initializers() {
    // D366: `.init_array` 的那一枚 entry 是 `AddrOf { e: Ident { ty: Ptr(Void) } }`
    // (C++ 端把初始化函数的类型擦成 `void (*)()` 再取地址)。旧判据只认
    // `Ident { ty: Func(..) }`, 于是这条真实引用不进根集合, -O2 的跨函数 DCE 把
    // 被引用的合成函数删掉, `.init_array` 留下悬空重定位 ⇒ 链接期
    // `undefined reference to '__dcc_global_init_g_p'` (-O0 没有这条 pass 所以绿)。
    let ptr_void = || Type::Ptr(TyBox::new(crate::ast::QualType::new(Type::Void)));
    let ident = |name: &str, ty: Type| Expr::Ident {
        name: Ident {
            name: name.into(),
            span: Span::point("t.cpp", 1, 1),
        },
        span: Span::point("t.cpp", 1, 1),
        ty,
    };
    // 承重形: 地址之下、类型被擦成 `void (*)()` —— 必须算引用
    let erased = Expr::AddrOf {
        e: Box::new(ident("__dcc_global_init_g_p", ptr_void())),
        span: Span::point("t.cpp", 1, 1),
        ty: ptr_void(),
    };
    let mut roots = Vec::new();
    collect_global_func_roots(&erased, &mut roots);
    assert_eq!(
        roots,
        vec!["__dcc_global_init_g_p".to_string()],
        "静态初始化器里 `&Ident` 必须当跨函数 DCE 的根 (D366 的现场形状)"
    );
    // 反向件: 裸 `Ident` 的 ty 是 `int` 时**不**进根集合, 否则把变量名当函数根
    let mut bare = Vec::new();
    collect_global_func_roots(&ident("some_int_global", Type::Int), &mut bare);
    assert!(
        bare.is_empty(),
        "非 AddrOf 之下、类型不是函数的 Ident 不该当函数根, 实得 {bare:?}"
    );
    // 数组初值列表里的地址 (init_array 就是 `Array[1] = { &fn }`) 也要穿透
    let mut in_list = Vec::new();
    collect_global_func_roots(
        &Expr::InitList {
            inits: vec![crate::ast::InitItem::Expr(erased)],
            span: Span::point("t.cpp", 1, 1),
            ty: Type::Array(
                TyBox::new(crate::ast::QualType::new(ptr_void())),
                crate::ast::ArraySize::Const(1),
            ),
        },
        &mut in_list,
    );
    assert_eq!(
        in_list,
        vec!["__dcc_global_init_g_p".to_string()],
        "`InitList` 里的 `&fn` 同样必须算引用"
    );
}

/// `push_asm_idents` 只收「符号位」上的名字：助记符（含 `rep`/`ds` 这类指令前缀）、
/// 标号定义、`#` 注释内容都不算。
///
/// 这条判据决定跨函数 DCE 的根集：收多了会把整个 TU 的 `static inline` 钉活。
/// 实测 vDSO 因此死在 `undefined reference to do_trace_write_msr` —— `wrmsr` 指令
/// 与 `special_insns.h` 里的 `static inline void wrmsr()` 同名。
#[test]
fn asm_ident_scan_skips_mnemonics_prefixes_and_comments() {
    let mut out = std::collections::HashSet::new();
    push_asm_idents(
        "1: wrmsr\n2:\n .pushsection __ex_table, \"a\"\n .long (1b) - .\n .popsection\n",
        &mut out,
    );
    push_asm_idents("rep insb", &mut out);
    push_asm_idents("771:\n\tds clflush %0\n", &mut out);
    push_asm_idents("1: # ALT: oldinstr\n772:\n", &mut out);
    push_asm_idents("jmp l_yes", &mut out);
    push_asm_idents(".quad my_target + 8", &mut out);
    push_asm_idents("call *%rax", &mut out);
    for gone in [
        "wrmsr", "insb", "clflush", "oldinstr", "ALT", "rep", "ds", "rax", "b",
    ] {
        assert!(!out.contains(gone), "{gone} 不该被当成符号引用：{out:?}");
    }
    for kept in ["__ex_table", "l_yes", "my_target"] {
        assert!(out.contains(kept), "{kept} 是符号引用，不能被跳掉：{out:?}");
    }
}

#[test]
fn pgo_hot_caller_lifts_multi_site_static_body_inline_cost() {
    let mut body = String::from("int s = x;");
    for _ in 0..60 {
        body.push_str(" s = s + 1;");
    }
    body.push_str(" return s;");
    let src = format!(
        "static int big(int x) {{ {body} }}\n\
         int caller(int a) {{ int s = 1; s = big(a); s = big(s); return s; }}\n"
    );
    // Cold caller: two call sites push the body over the normal 200-node
    // statement-inline limit, so the calls remain.
    let (prog, _) = crate::parser::parse(src.as_bytes(), "pgo-inline.c");
    let (mut module, _) = ir::lower(prog).expect("lower");
    optimize(&mut module, 2);
    let cold_dump = format!("{:?}", func_body(module.source(), "caller"));
    assert!(
        cold_dump.contains("Call {"),
        "cold caller should keep both big() calls: {cold_dump}"
    );

    // Hot caller: PGO hotness propagation through try_static_inline_general
    // lifts the limit to INLINE_COST_LIMIT_HOT_STMT (400), so both calls inline.
    let (prog, _) = crate::parser::parse(src.as_bytes(), "pgo-inline.c");
    let (mut module, _) = ir::lower(prog).expect("lower");
    for d in &mut module.source_mut().decls {
        if let Decl::Func(f) = d {
            if f.name.name == "caller" {
                f.is_hot = true;
            }
        }
    }
    optimize(&mut module, 2);
    let hot_dump = format!("{:?}", func_body(module.source(), "caller"));
    assert!(
        !hot_dump.contains("Call {"),
        "hot caller should inline multi-site callee under hot cost limit: {hot_dump}"
    );
}
