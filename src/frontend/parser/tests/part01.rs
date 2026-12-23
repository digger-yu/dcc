use super::{parse_wide_str, strip_float_suffix};
use crate::ast::Type;

fn compact_source(code: &str) -> String {
    code.split_whitespace().collect()
}

fn count_source_tokens(code: &str, needle: &str) -> usize {
    compact_source(code)
        .matches(&compact_source(needle))
        .count()
}

/// 回归：字段声明符里「函数指针返回函数指针」的外层 `(args)` 必须落在**返回类型**上。
/// 修前 `parse_field_declarator` 把它当成最外层的形参表，两级签名对调，
/// `return p->xDlSym(p,h,s);` 的结果被算成被调者自身类型 ⇒ 误报 E1207
/// （`sqlite3.c:27932` 因此编不过，得靠 `-Wno-incompatible-pointer-types` 绕）。
#[test]
fn fnptr_field_returning_fnptr_keeps_the_outer_suffix_on_the_return_type() {
    let src = "struct V { void (*(*xDlSym)(struct V*, void*, const char*))(void); };\n\
                   void (*f(struct V *p, void *h, const char *s))(void)\n\
                   { return p->xDlSym(p, h, s); }";
    let (_prog, diags) = super::parse(src.as_bytes(), "t.c");
    let errs: Vec<&str> = diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| d.msg.as_str())
        .collect();
    assert!(errs.is_empty(), "成员函数指针的返回类型被推导错了：{errs:?}");

    // 同一枚声明放在文件作用域（无成员嵌套）时本来就对；两处必须给同一枚类型。
    let plain = "void (*(*g)(struct V*, void*, const char*))(void);";
    let (_p, d2) = super::parse(plain.as_bytes(), "t.c");
    assert!(
        d2.iter()
            .all(|d| d.sev != crate::diagnostics::Severity::Error),
        "对照声明不该报错"
    );
}

/// 回归：赋值/初始化器里的指针↔整数此前**一条判据都没有**（静默落产物）。
/// 现在交 `W1211 [-Wint-conversion]`；级别与宿主实测一致（三档皆 warning，rc=0）。
#[test]
fn int_conversion_on_assign_and_init_warns_like_the_host() {
    let src = "int main(void){ int i; int *p = 0; i = p; p = i; return i; }";
    let (_prog, diags) = super::parse(src.as_bytes(), "t.c");
    let warns: Vec<&str> = diags
        .iter()
        .filter(|d| d.code == "W1211")
        .map(|d| d.msg.as_str())
        .collect();
    assert_eq!(warns.len(), 2, "赋值两向各一句：{warns:?}");
    assert!(warns
        .iter()
        .any(|m| m.contains("makes integer from pointer")));
    assert!(warns
        .iter()
        .any(|m| m.contains("makes pointer from integer")));
    assert!(
        diags
            .iter()
            .all(|d| d.sev != crate::diagnostics::Severity::Error),
        "宿主对这两句只警告，不拒编译"
    );
}

#[test]
fn wide_str_ascii() {
    // L"a" -> 'a' 编码为 UTF-32LE 0x61 (不含 null, 由调用方添加)
    let bytes = parse_wide_str(r#"L"a""#, false);
    assert_eq!(bytes, vec![0x61, 0, 0, 0]);
}

#[test]
fn float_literal_suffix_maps_to_type() {
    let cases = [
        ("1.5f", Type::Float),
        ("1.5F", Type::Float),
        ("1.5f16", Type::Float),
        ("1.5f32", Type::Float),
        ("1.5f64", Type::Double),
        // `_Float128` / `_Float128x` 是 binary128（113 位尾数），不是 x87
        // 80-bit 扩展精度 ⇒ 后缀必须与关键字 `_Float128` 的类型一致
        // （parser.rs 的类型映射同样是 Type::Float128）。
        ("1.5f128", Type::Float128),
        ("1.5f32x", Type::Double),
        ("1.5f64x", Type::LongDouble),
        ("1.5f128x", Type::Float128),
        ("1.5L", Type::LongDouble),
        // GCC 扩展 binary128 字面量后缀 q/Q
        ("1.5q", Type::Float128),
        ("1.5Q", Type::Float128),
    ];
    for (input, want) in cases {
        let (rest, ty) = strip_float_suffix(input).expect(input);
        assert_eq!(ty, want, "{input}");
        assert_eq!(rest, "1.5", "{input}: 后缀未正确剥离");
    }
    // 多字符后缀不可被单字符误剥: 1.5f128 不能当作 1.5f + 128
    assert_eq!(strip_float_suffix("1.5f128").unwrap().0, "1.5");
    // 无后缀返回 None (调用方据此回落为 double)
    assert!(strip_float_suffix("1.5").is_none());
}

/// `[[gnu::...]]` 命名空间形式映射到与 `__attribute__((...))` 相同的字段；
/// 无命名空间的未知属性交 W0505（gcc 对未知标准属性也是 warning）；一条 `[[...]]`
/// 里的多条属性逐条生效。
#[test]
fn gnu_namespace_std_attributes_and_unknown_diagnostic() {
    use crate::ast::Decl;
    let src = b"[[gnu::always_inline]] static inline int f(void) { return 1; }\n\
                    [[deprecated(\"old\"), nodiscard]] int g(void);\n\
                    [[frobnicate]] int h(void);\n";
    let (prog, diags) = crate::parser::parse(src, "std-attr.c");
    let unknown: Vec<&str> = diags
        .iter()
        .filter(|d| d.code == "W0505")
        .map(|d| d.msg.as_str())
        .collect();
    assert_eq!(
        unknown,
        vec!["'frobnicate' attribute directive ignored"],
        "only the unknown standard attribute may warn: {:?}",
        diags
    );
    let f = prog
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(fd) if fd.name.as_str() == "f" => Some(fd),
            _ => None,
        })
        .expect("f must parse");
    assert!(f.is_always_inline, "[[gnu::always_inline]] must set is_always_inline");
    let g = prog
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(fd) if fd.name.as_str() == "g" => Some(fd),
            _ => None,
        })
        .expect("g must parse");
    assert!(g.is_nodiscard, "second attribute in the list must apply");
    assert_eq!(g.deprecated_msg.as_deref(), Some("old"));
}

/// C23 `constexpr` 初值判据：聚合逐元素、指针只许空指针、标量走常量折叠。
/// 三个反向锚都是「旧实现错/误拒」的那几形。
#[test]
fn constexpr_initializer_rules_match_gcc() {
    let opts = || crate::parser::ParseOptions {
        is_c23: true,
        ..Default::default()
    };
    for (src, want) in [
        // 聚合初值全常量 ⇒ 合法（旧实现把整个 InitList 丢给 eval_full ⇒ 误拒）
        (&b"struct S { int a; }; constexpr struct S s = { 1 };"[..], 0usize),
        (&b"constexpr int arr[2] = { 1, 2 };"[..], 0),
        // 空指针初值合法；非空指针不许（null 之外的指针常量一律拒）
        (&b"constexpr int *p = 0;"[..], 0),
        (&b"int g; constexpr int *p = &g;"[..], 1),
        // 非恒定标量初值
        (&b"int f(void); constexpr int y = f();"[..], 1),
    ] {
        let (_prog, diags) = crate::parser::parse_with_opts(src, "cx.c", opts());
        let n = diags.iter().filter(|d| d.code == "E0011").count();
        assert_eq!(
            n,
            want,
            "{}: {}",
            String::from_utf8_lossy(src),
            diags
                .iter()
                .map(|d| d.msg.clone())
                .collect::<Vec<_>>()
                .join(" | ")
        );
    }
}

#[test]
fn wide_str_escape() {
    // L"\n" -> '\n' 编码为 0x0a (不含 null)
    let bytes = parse_wide_str(r#"L"\n""#, false);
    assert_eq!(bytes, vec![0x0a, 0, 0, 0]);
}

#[test]
fn wide_str_unicode() {
    // L"\u{e9}" -> U+00E9 (UTF-32LE: e9 00 00 00) (不含 null)
    let bytes = parse_wide_str(r#"L"\u{e9}""#, false);
    assert_eq!(bytes, vec![0xe9, 0, 0, 0]);
}

#[test]
fn wide_str_multiple_chars() {
    // L"abc" -> 3 字符, 各 4 字节 (不含 null)
    let bytes = parse_wide_str(r#"L"abc""#, false);
    assert_eq!(bytes.len(), 12);
    assert_eq!(&bytes[0..4], &[0x61, 0, 0, 0]);
    assert_eq!(&bytes[4..8], &[0x62, 0, 0, 0]);
    assert_eq!(&bytes[8..12], &[0x63, 0, 0, 0]);
}

/// `D668` 行为件：C 前端里「`restrict` 落在哪一枚类型说明符上」这一问必须**存在**，
/// 并且与 gcc 的 C 侧**同侧同句**。登记给的六形此前逐形 `rc=0` 且写出产物
/// （非法程序被静默收下 —— 红线那一档，不是措辞分歧）。
/// 判据按实测量清成一格：**说明符自己**必须是指针 ——
/// `__restrict int *p` 拒（指针层属于声明符），
/// `typedef int *ip; __restrict ip x;` 收（`ip` 折出来就是指针），
/// `typedef int arr[3]; __restrict arr *ap;` 拒（`arr` 折出来是数组）。
/// 后两形只在 typedef 表上才有答案，所以 C 侧这座**必须**查 typedef 表，
/// 与 C++ 侧那座「语法层不许猜」的界线不同 —— 这是本站单立一座的理由。
#[test]
fn d668_c_restrict_question_asks_where_the_qualifier_lands() {
    let reject = [
        // 登记的六形
        "__restrict int x;",
        "int __restrict p;",
        "typedef __restrict char *cb;",
        "void f3 (__restrict int *p);",
        "unsigned __restrict int y;",
        "struct T { __restrict int m; };",
        // 本站补量：同一问的另一些住处（形参 / 静态 / 外部 / 返回类型 / 数组 / 嵌套成员）
        "typedef int arr[3]; __restrict arr *ap;",
        "void f (__restrict void *p);",
        "static __restrict int *sp;",
        "void f (const __restrict int *p);",
        "extern __restrict int er;",
        "__restrict int *fr (void) { return 0; }",
        "__restrict int ar[3];",
        "typedef int arr3[3]; __restrict arr3 g5;",
        "void f (__restrict int p[4]);",
        "struct T { struct { __restrict int m; } in; };",
        "__restrict unsigned long long gl;",
        // 交错拼写：`restrict` 与 cv 混着写，答案落在后面第一枚类型说明符上
        "__restrict const int q;",
        "const __restrict unsigned v2;",
    ];
    for src in reject {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E0031" && d.msg.contains("invalid use of 'restrict'")),
            "D668: 这一形必须点名 `invalid use of 'restrict'`: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 正向件：`restrict` 写在声明符的 `*` 那一圈、或写在**自己就是指针**的说明符上 ⇒ 收。
    // 这一族是本站唯一的过收风险（判据宽一格就会把合法拼写一起拦掉）。
    let accept = [
        "int * __restrict p;",
        "void f (int * restrict p);",
        "typedef int *ip; __restrict ip x;",
        "int *restrict a[3];",
        "void f (int * const __restrict p);",
        "int * restrict * restrict pp;",
        "struct S { int *restrict m; };",
        "typedef int *ip; ip fr2 (void) { return 0; }",
        "void f (int p[static 2]);",
        "typedef int *ip; __restrict ip g7;",
        // 交错 cv 之后仍是指针 typedef / restrict 落在声明符那一圈
        "typedef int *ip; __restrict const ip cq;",
        "typedef int *ip; void fx (ip __restrict p);",
    ];
    for src in accept {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errors: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert!(
            errors.is_empty(),
            "D668: 合法拼写被过收/换道: {src} -> 错误 {errors:?}（逐条形如 {:?}）",
            diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
        );
    }
}

/// `D668` 形状件：一问一座一句措辞一处读者，触发处三格。
/// 「一处读者」是本站与 `D665`（两圈读者）的差别：C 侧所有说明符序列都从
/// `finish_type` 这一个收口过 —— 若将来某条臂绕开它，读者数就会不等于 1，
/// 而那一绕开正是「同一问长出第二座」的形状。
#[test]
fn d668_c_restrict_question_has_one_seat_and_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    assert_eq!(
        code.matches("fn restrict_specifier_is_pointer(").count(),
        1,
        "D668: 「那一枚说明符自己是不是指针」只许有一座答案"
    );
    assert_eq!(
        code.matches("Self::restrict_specifier_is_pointer(").count(),
        1,
        "D668: 一座答案只有一处读者（`finish_type` 那个收口）"
    );
    assert_eq!(
        code.matches("fn invalid_use_of_restrict_msg(").count(),
        1,
        "D668: 那句拒辞只许一份措辞"
    );
    assert_eq!(
        code.matches("Self::invalid_use_of_restrict_msg(").count(),
        1,
        "D668: 措辞的一份副本之外不许再手写那句话"
    );
    assert_eq!(
        code.matches("self.spec_restrict_span = Some(").count(),
        2,
        "D668: 触发处两圈 —— `restrict` 关键字在声明说明符的**两圈**循环里各一次。\
             少一圈就是那一圈里的拼写照旧被静默收下。\
             第三圈不存在（按实测）：C 词法器早把 `__restrict` / `__restrict__` 映射成\
             `TokKind::KwRestrict`（`src/tokens.rs:35`），说明符循环里那条 Ident 分支\
             永远收不到 restrict 拼写 —— 计数要以真能走到的那一格为准"
    );
    assert_eq!(
        code.matches("self.spec_restrict_span.take()").count(),
        1,
        "D668: 读者一处，`take()` 保证同一条说明符序列只问一次"
    );
    // D676: 那一问的**前置**判据（这一格后面还有声明符吗）同样一座两读者
    assert_eq!(
        code.matches("fn declarator_can_follow(").count(),
        1,
        "D676: 「这条声明后面还有声明符吗」只许有一座问法（空声明那一档不许问上一问）"
    );
    assert_eq!(
        code.matches("self.declarator_can_follow()").count(),
        2,
        "D676: 读者就是 D668 那两处触发处，两处都要问 —— 少一处就有一圈仍把空声明拦成拒"
    );
    let table_of = |head: &str| -> String {
        let i = code
            .find(head)
            .unwrap_or_else(|| panic!("D676: 找不到 {head}"));
        let rest = &code[i..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert_eq!(
        table_of("fn is_type_start(&self) -> bool {")
            .matches("TokKind::KwRestrict")
            .count(),
        1,
        "D676: 块作用域那张「能不能起手一枚声明」的起始表里 `restrict` 只许补一次（补两遍=\
             两张表漂移）"
    );
    assert_eq!(
        table_of("fn is_peek_type_start(&self) -> bool {")
            .matches("TokKind::KwRestrict")
            .count(),
        0,
        "D676: `peek` 那张表本站**刻意没动** —— 没有任何一枚实测形走到它那里；\
             顺手补进去等于造一枚没有读者的判据（与 `D669` 的 `allow_dyn` 同一课）"
    );
    // 实测记下一件不好看的事：C 前端有三张「能不能起手一枚类型」的表，
    // 补的类别各自不同 —— `unsigned` 之后那张**早就含** `restrict`，起手这张不含。
    // 本站只按实测补起手这一张；把三张并成一座是另一问（`D677` 一族的真源问题）。
    assert_eq!(
        table_of("fn is_peek_type_start_after_unsigned(&self) -> bool {")
            .matches("TokKind::KwRestrict")
            .count(),
        1,
        "D676: `unsigned` 之后那张表本来就含 `restrict` —— 三张表的分岔按实测钉住，\
             不许悄悄把它当成「已经补过」"
    );
}

/// `D676` 行为件：块作用域那条「这是声明还是表达式」的分流必须以 type qualifier 起手。
/// 修前实测（`gcc -std=gnu11` vs dcc）：
/// `typedef int *ip; void h (void) { __restrict ip lx = 0; }` —— gcc **收**，
///   dcc `error[E0006]: expected expression, got KwRestrict` ⇒ **合法程序被响亮拒绝**；
/// `void g (void) { __restrict int lx; }` —— 两侧同拒但**问的不是同一件事**
///   （gcc `invalid use of 'restrict'`，dcc 同一句 E0006）：那一形撞在起始表上，
///   永远走不到 `D668` 那座。
/// 正向件钉的是「那一形真被建模」：声明出来的指针要能写能读，不是整条静默丢掉。
#[test]
fn d676_block_scope_declarations_start_with_a_type_qualifier() {
    // 合法形：零枚 error 级诊断
    let legal = [
        "typedef int *ip; void h (void) { __restrict ip lx = 0; }",
        "typedef int *ip; void f (void) { __restrict ip a = 0; }",
        "typedef int *ip; int gv; void f (void) { __restrict ip a = &gv; *a = 3; }",
        "typedef int *ip; void f (void) { __restrict const ip a = 0; }",
        "typedef int *ip; void f (void) { const __restrict ip a = 0; }",
        // 起始表本来就有的一半（本站不许把它们换道）：
        "void f (void) { const int a = 1; }",
        "void f (void) { volatile int a = 1; }",
        "void f (void) { register int a = 1; }",
        "void f (void) { static int a = 1; }",
        "void f (void) { _Atomic int a = 1; }",
    ];
    for src in legal {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errors: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert!(
            errors.is_empty(),
            "D676: 块作用域的合法声明被拒/换道: {src} -> 错误 {errors:?}（{:?}）",
            diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
        );
    }

    // 非法形：必须由 **D668 那一问**回答（`E0031` + 同一句措辞），不许停在 E0006 上
    let reject = [
        "void g (void) { __restrict int lx; }",
        "void f (void) { restrict int a; }",
        "void f (void) { __restrict__ int a; }",
        "void f (void) { __restrict int a[2]; }",
        "typedef int arr[2]; void f (void) { __restrict arr *a; }",
        "void h (void) { int __restrict x; }",
        "void k (void) { unsigned __restrict int m; }",
        "void f (void) { const __restrict int q; }",
        "void f (void) { _Atomic __restrict int q; }",
        "typedef int *ip; void g (int restrict p);",
    ];
    for src in reject {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            diags
                .iter()
                .any(|d| d.code == "E0031" && d.msg.contains("invalid use of 'restrict'")),
            "D676: 这一形要由 `D668` 那一问回答，不许停在起始表上: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
}

/// `D676` 第二问：`restrict` 之后**没有声明符**时那一格不是限定符，而是一条空声明的尾巴。
/// 这一格是 `D668` 落地后按实测照出的**过收**（修前那座把 `int restrict;` 一并拦成拒），
/// 本站按实测撤掉那一问；剩下的与 gcc 之差属于「空声明本身没建模」那一问（`D677` ⚪，
/// 裸 `int;` 同读数），不在本站射程 —— 所以这一格钉的是「**不许由 E0031 回答**」，
/// 而不是「必须收」。
#[test]
fn d676_restrict_without_a_declarator_is_not_a_qualifier() {
    let tail = [
        "int restrict;",
        "void f (void) { int restrict; }",
        "typedef int *ip; ip restrict;",
        "struct S { int restrict; };",
        "typedef int *ip; void f (void) { ip restrict; }",
    ];
    for src in tail {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let hit = diags
            .iter()
            .any(|d| d.code == "E0031" && d.msg.contains("invalid use of 'restrict'"));
        assert!(
            !hit,
            "D676: 空声明的那一格不许由 `restrict` 那一问回答（那一格写的不是限定符）: {src}"
        );
    }
    // 对照：同一问在**有声明符**时照旧要答（防本站把判据整个关掉）
    let (_, diags) = super::parse(b"int __restrict x;", "t.c");
    assert!(
        diags
            .iter()
            .any(|d| d.code == "E0031" && d.msg.contains("invalid use of 'restrict'")),
        "D676: 有声明符时那一问必须照旧开火: {:?}",
        diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
    );
}

/// `D677` 行为件：C 的一条声明可以「只有说明符、没有声明符」地成立。
/// 修前实测（`gcc -std=gnu11 -Wall -c` vs 干净树上的 dcc，16 形一本）：**9 形不同侧**
/// —— gcc 每形 `rc=0` + `warning: useless type name in empty declaration`，
/// dcc 每形 `error[E0004]: expected identifier, got Semi`（合法程序被响亮拒绝）。
/// 本站按 gcc 的口径收下并**同句** warn；正向件还要求空声明**不吞掉**后面那一枚真声明
/// （`int; int real = 7;` 里 `real` 必须还在 `Program` 里）。
/// 反向件是本站唯一的过收风险，逐形量过才敢钉：`int *;`（声明符残缺≠没有声明符）、
/// `int x, ;`（只有整条声明的**首枚**可空）、`int x = ;`、`int , x;`、`int restrict = 4;`。
#[test]
fn d677_empty_declaration_is_taken_with_gccs_warning() {
    let warn = "useless type name in empty declaration";
    // 登记的 9 形（修前 MISMATCH）+ 加宽电池里同一问的别的住处（块作用域 / 二次出现 /
    // 只有 `void`、`long`、`signed`、`_Bool` 的说明符 / 空声明后紧跟空声明）
    let empty = [
        "int;",
        "char;",
        "unsigned;",
        "const int;",
        "void f(void) { int; }",
        "void f(void) { int ; }",
        "typedef int T; T;",
        "int restrict;",
        "typedef int *ip; ip restrict;",
        "void;",
        "long;",
        "signed;",
        "_Bool;",
        "int; int;",
        "typedef int T; T; T;",
        "void f(void) { typedef int T; T; }",
        "void f(void) { const int; }",
        "void f(void) { unsigned; }",
        "void f(void) { int ; ; int x = 1; }",
        "typedef int *ip; void f(void) { ip restrict; }",
    ];
    for src in empty {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errors: Vec<(&str, String)> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()))
            .collect();
        assert!(errors.is_empty(), "D677: 空声明仍被拒: {src} -> 错误 {errors:?}");
        assert!(
            diags
                .iter()
                .any(|d| d.sev == crate::diagnostics::Severity::Warning
                    && d.code == "W0503"
                    && d.msg == warn),
            "D677: gcc 那句 warn 必须同句在场（收下≠静默丢掉）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 空声明不许把紧跟其后的那一枚真声明吞掉（「收下」与「整条丢掉」落不到同一读数上）
    let (prog, diags) = super::parse(b"int; int real = 7; char; int more;", "t.c");
    assert!(
        !diags
            .iter()
            .any(|d| d.sev == crate::diagnostics::Severity::Error),
        "D677: 夹杂空声明的合法程序被拒: {:?}",
        diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
    );
    let named = prog
            .decls
            .iter()
            .filter(|d| matches!(d, crate::ast::Decl::Var(v) if v.name.name == "real" || v.name.name == "more"))
            .count();
    assert_eq!(named, 2, "D677: 空声明两侧的真声明都要留下（少了就是被吞掉一枚）");

    // 反向件：本站一个都不许放开
    let reject = [
        "int *;",   // 有声明符（残缺），问的不是同一件事
        "int x, ;", // 只有首枚可空
        "void f(void) { int x = 1, ; }",
        "int , x;",
        "int x = ;",
        "int restrict = 4;",
        "void f(void) { int *; }",
        "typedef int T; T x = 1, ;",
    ];
    for src in reject {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            diags
                .iter()
                .any(|d| d.sev == crate::diagnostics::Severity::Error),
            "D677: 这一形两侧同拒，本站不许放开: {src} -> 诊断 {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 正向控制：真声明符一族照旧零诊断
    let fine = [
        "int a[3] = {1,2,3};",
        "int (*fp)(void);",
        "typedef int T; T x = 5;",
        "struct S { int a; } s;",
        "void f(int); void f(int x) { (void)x; }",
        "typedef int *ip; ip p; int g; void f(void) { p = &g; }",
    ];
    for src in fine {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errors: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert!(errors.is_empty(), "D677: 真声明被空声明那一问误吞: {src} -> {errors:?}");
    }
}

/// `D677` 形状件：一问一座一句措辞一处读者，外加**读者的位置**——
/// 实测把读者钉在 `skip_ptr_qualifiers` 之后、`parse_ptr_suffix` 之前：
/// 再往前看不见 `ip restrict;` 那一圈（typedef 名在 `parse_type_mode` 里提前返回），
/// 往后跨过 `parse_ptr_suffix` 就把 `int *;` 读成空声明（实测 gcc 拒）。
/// 第一版读者就落在取名那一格，`int *;` 当场过收 ⇒ 这一格是本站自己的坑，按位置钉死。
#[test]
fn d677_empty_declaration_has_one_seat_and_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    assert_eq!(
        code.matches("fn declarator_may_be_empty(").count(),
        1,
        "D677: 「这一条声明有声明符吗」只许有一座问法"
    );
    assert_eq!(
        code.matches("self.declarator_may_be_empty()").count(),
        3,
        "D677: 两座读者——空声明的收口 + 无名 typedef 那一臂（同一问不许有第二座判据）。\
             `D678` 站把同一问的「`;` 就在眼前」那一半借给它的探针当**第三枚**读者 ⇒ 2 ⇒ 3，\
             新增的那一站不许另立一份 `Semi` 判据（形状件在 `d678_*` 里钉这一枚）"
    );
    assert_eq!(
        code.matches("_ if self.declarator_may_be_empty() => None")
            .count(),
        1,
        "D677: 无名 typedef 那一臂必须改读这一座，而不是留一份自己的 `Semi` 判据"
    );
    assert_eq!(
        code.matches("fn eat_empty_declaration(").count(),
        1,
        "D677: 收下那一格只许有一座"
    );
    assert_eq!(
        code.matches("self.eat_empty_declaration()").count(),
        1,
        "D677: 一处读者；读者变多就是「空声明」这一问散成了多座"
    );
    assert_eq!(
        code.matches("if first && self.eat_empty_declaration()")
            .count(),
        1,
        "D677: 读者必须由 `first` 把关（逗号续读的那一枚不可空）"
    );
    assert_eq!(
        code.matches("fn useless_type_name_msg(").count(),
        1,
        "D677: 那句 warn 只许一份措辞"
    );
    assert_eq!(
        code.matches("Self::useless_type_name_msg(").count(),
        1,
        "D677: 措辞的一份副本之外不许再手写那句话"
    );
    assert_eq!(code.matches("\"W0503\"").count(), 1, "D677: warn 码一处分配");
    // 两条声明符循环都要把 `first` 传下去，并承认「空声明也算已消费」
    assert_eq!(
        code.matches("self.parse_var_or_func(ty.clone(), attrs.clone(), storage, first)")
            .count(),
        2,
        "D677: tag 臂与一般臂两条循环都问同一座（少一条就是那条臂上 `int;` 换道）"
    );
    assert_eq!(
        code.matches("empty_taken |= ds.is_empty()").count(),
        2,
        "D677: 空声明的账两处都要记"
    );
    assert_eq!(
        code.matches("if decls.is_empty() && !empty_taken").count(),
        2,
        "D677: 「一条声明已消费」与「一条声明都没产出」在两处都要分开"
    );
    // 位置件：读者夹在 skip_ptr_qualifiers 与 parse_ptr_suffix 之间，且**紧邻**声明符本体之前。
    // 这一格按 M2 亲证改写过一次：只按「整份文件里的序关系」判，读者挪到
    // `parse_ptr_suffix` 之后仍然绿（因为下一处同名那一格在**另一个函数**里）
    // ⇒ 必须把窗口收到 `parse_var_or_func` 的函数体内，再要求两侧之间只剩注释。
    let fn_start = code.find("fn parse_var_or_func(").unwrap();
    let body = &code[fn_start..fn_start + code[fn_start..].find("\n    fn ").unwrap()];
    let skip = body.find("self.skip_ptr_qualifiers();").unwrap();
    let seat = body
        .find("if first && self.eat_empty_declaration()")
        .unwrap();
    let suffix = body.find("let ty = self.parse_ptr_suffix(ty);").unwrap();
    assert!(
        skip < seat && seat < suffix,
        "D677: 读者的位置=「说明符尾巴之后、声明符本体之前」（同一函数体内），跨过任一侧\
             分别漏掉 `ip restrict;` / 过收 `int *;`"
    );
    let guard_end = seat + body[seat..].find("\n        }\n").unwrap() + "\n        }\n".len();
    let between = &body[guard_end..suffix];
    assert!(
        between.lines().all(|l| {
            let t = l.trim();
            t.is_empty() || t.starts_with("//")
        }),
        "D677: 读者与声明符本体之间不许有别的语句（先吃 `*` 再问『有没有声明符』就是过收）:\
             {between:?}"
    );
}

/// `D677` 的**另一问**（登记时不在本站射程，现由 `D678` 站改写一次）：一条声明连类型
/// 说明符都没有。`D677` 站修前实测那一族停在 `E0003 expected type, got Semi`；
/// `D678` 站落地后 `static;` / `extern;` / `const;` / `_Thread_local;` 那一半已由
/// 那一座按 gcc 同句收下。剩下的「两枚 storage class」那一族**已由 `D679` 站答**：
/// `extern extern;` 交 `duplicate ‘extern’`、`static extern;` / `typedef extern;`
/// 交 `multiple storage classes in declaration specifiers`（首错不再是 `E0003`）⇒
/// 这一格已随 `D679` 的落地搬成了正向件。
#[test]
fn d677_empty_declaration_without_a_type_specifier_asks_another_question() {
    for (src, msg) in [
        ("extern extern;", "duplicate ‘extern’"),
        ("static extern;", "multiple storage classes in declaration specifiers"),
        ("typedef extern;", "multiple storage classes in declaration specifiers"),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0036", msg.to_string())),
            "D679 站落地后这一族由那张相容表先答（`D677` 站搬来的正向件）: \
                 {src} -> {diags:?}"
        );
    }
    // 对照①：`D677` 那一座收的一半（有类型说明符、没有声明符）
    let (_, diags) = super::parse(b"int;", "t.c");
    assert!(
        !diags.iter().any(|d| d.code == "E0003"),
        "D677: `int;` 不许再撞在「没有类型说明符」那一问上"
    );
    // 对照②：`D678` 那一座收的一半（没有类型说明符，只有一枚 storage class / 限定符）
    // —— 防的是 `D678` 被撤掉之后这一枚件无声地退回「三形全绿」
    for src in ["static;", "extern;", "const;", "_Thread_local;"] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0003"),
            "D678 已收下的一半不许换道: {src} -> {:?}",
            diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
        );
    }
}

/// `D678` 行为件：一条「既没有类型、也没有声明符」的声明，按那一枚说明符分档作答，
/// **逐句与 gcc 同文**（44 形两本电池：`.work_tmp/st_d678/b/c1.sh` + `c2.sh`，
/// 修前 **27 形 MISMATCH**，dcc 一律 `E0003`；另 `c3.sh` 18 形管 C23 那一档与探针的射程）。
/// 四句收下的：storage class / type qualifier / 按拼写点名的 `_Thread_local`·`__thread`；
/// 三句拒下的：`inline` 两档同一句、文件作用域的 `register`·`auto`（C23 的 `auto`
/// 两档同一句，短那半）。两枚 storage class 一律**不答**（那是 `D679` 那一问，
/// 答了就是把 gcc 的 `rc=1` 抬成 `rc=0`）。
#[test]
fn d678_empty_declaration_answers_by_specifier_class() {
    let accept = [
        // 一枚 storage class ⇒ `useless storage class specifier …`
        ("static;", "useless storage class specifier in empty declaration"),
        ("extern;", "useless storage class specifier in empty declaration"),
        ("typedef;", "useless storage class specifier in empty declaration"),
        (
            "void f(void) { static; }",
            "useless storage class specifier in empty declaration",
        ),
        (
            "void f(void) { extern; }",
            "useless storage class specifier in empty declaration",
        ),
        (
            "void f(void) { register; }",
            "useless storage class specifier in empty declaration",
        ),
        ("void f(void) { auto; }", "useless storage class specifier in empty declaration"),
        ("static; int x;", "useless storage class specifier in empty declaration"),
        ("static const volatile;", "useless storage class specifier in empty declaration"),
        ("static _Thread_local;", "useless storage class specifier in empty declaration"),
        // 只有限定符 ⇒ `useless type qualifier …`
        ("const;", "useless type qualifier in empty declaration"),
        ("volatile;", "useless type qualifier in empty declaration"),
        ("restrict;", "useless type qualifier in empty declaration"),
        ("_Atomic;", "useless type qualifier in empty declaration"),
        ("void f(void) { const; }", "useless type qualifier in empty declaration"),
        ("void f(void) { _Atomic; }", "useless type qualifier in empty declaration"),
        // 只有 thread_local ⇒ 那一句按拼写点名
        ("_Thread_local;", "useless ‘_Thread_local’ in empty declaration"),
        ("__thread;", "useless ‘__thread’ in empty declaration"),
    ];
    for (src, msg) in accept {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errors: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert!(
                errors.is_empty()
                    && diags
                        .iter()
                        .any(|d| d.code == "W0504" && d.msg == msg && d.sev == crate::diagnostics::Severity::Warning),
                "D678: 这一形要**收下并交 gcc 那句**（零枚 error）: {src} -> 错误 {errors:?} / 诊断 {:?}",
                diags.iter().map(|d| (d.code, d.msg.clone())).collect::<Vec<_>>()
            );
    }

    let reject = [
        ("register;", "‘register’ in file-scope empty declaration"),
        ("auto;", "‘auto’ in file-scope empty declaration"),
        ("inline;", "‘inline’ in empty declaration"),
        ("__inline;", "‘inline’ in empty declaration"),
        ("__inline__;", "‘inline’ in empty declaration"),
        ("static inline;", "‘inline’ in empty declaration"),
        ("extern inline;", "‘inline’ in empty declaration"),
        ("void f(void) { inline; }", "‘inline’ in empty declaration"),
    ];
    for (src, msg) in reject {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0032", msg.to_string())),
            "D678: 这一形要由本站那一座**拒**、且交 gcc 那句（不是 `E0003`）: {src}"
        );
    }

    // C23 那一档（实测 `-std=gnu2x`：`auto` 两档同一句短报文）
    let c23 = super::ParseOptions {
        is_c23: true,
        ..Default::default()
    };
    for src in ["auto;", "void f(void) { auto; }"] {
        let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", c23.clone());
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0032", "‘auto’ in empty declaration".to_string())),
            "D678: C23 的 `auto` 两档同一句: {src}"
        );
    }
    // C23 里 `auto x = 1;` 是真声明（推导），探针不许走过去
    let (_, diags) = super::parse_with_opts(b"auto x = 1;", "t.c", c23);
    assert!(
        !diags.iter().any(|d| d.code == "E0032" || d.code == "W0504"),
        "D678: C23 的推导声明不许被空声明那一座吞掉: {:?}",
        diags.iter().map(|d| d.msg.clone()).collect::<Vec<_>>()
    );

    // 两枚 storage class ⇒ 本站不答（那一问是 `D679`，**现已由那一站以 `E0036` 答**：
    // 首错是那张相容表的句子，`W0504`/`E0032` 都不许出现 ⇒ 读者顺序钉死在这里）。
    // 后六形是 **M2 亲证补出来的**：两枚 storage 单独写时 `storage == 1` 那一格本来就挡得住，
    // 撤掉早退那一格读不出差别（null 变异）；只有**再混一枚限定符 / `_Atomic`** 的那一形
    // 会从早退漏到限定符那一格 ⇒ 牙齿要钉的是这一族（`.work_tmp/st_d678/b/c5.sh` 八形全同侧拒）。
    for src in [
        "extern extern;",
        "static extern;",
        "typedef extern;",
        "static register;",
        "static static;",
        "typedef typedef;",
        "extern extern const;",
        "static extern volatile;",
        "extern static _Atomic;",
        "void f(void) { static extern const; }",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "W0504" || d.code == "E0032"),
            "D678: 两枚 storage class 不归本站答（gcc 那句是 multiple/duplicate）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
        assert!(
            diags
                .iter()
                .any(|d| d.sev == crate::diagnostics::Severity::Error),
            "D678: 撤掉这一格不等于放开它: {src}"
        );
    }

    // 探针不许走到的臂：真声明与 `D677` 那一座（同树实测两侧同收）
    for src in [
        "static int g = 1;",
        "extern int e;",
        "_Thread_local int t;",
        "int;",
        "char;",
        "typedef int T; T;",
        "int restrict;",
        "void f(void) { int; }",
        "struct S { static; };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "W0504" || d.code == "E0032"),
            "D678: 这一形不归那一座（`int;` 一族属 `D677`）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
}

/// `D678` 形状件：一问一座一句措辞一处读者；角色的白名单只含量过的拼写，
/// 且**不许给词法器收不来的 spelling 造分支**（`__inline` / `__restrict` / `__const` /
/// `__volatile` 在 `src/tokens.rs:25-39` 已折成 `Kw*` ⇒ Ident 臂只留 `__thread` /
/// `_Thread_local` 两枚，这一格是 `D668` 那一课的计数规矩）。
/// 读者的位置也钉住：在 `parse_decl` 的**分发之前**（三条臂 `typedef` / tag / 一般 之前），
/// 所以 `self.declarator_may_be_empty()` 的读者由 `D677` 的两枚抬到三枚 —— 同一问共用一座。
#[test]
fn d678_storage_only_empty_declaration_has_one_seat_one_wording_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    assert_eq!(
        code.matches("fn storage_only_empty_declaration(").count(),
        1,
        "D678: 「连类型都没有的那条空声明按哪一档答」只许有一座"
    );
    assert_eq!(
        code.matches("self.storage_only_empty_declaration()")
            .count(),
        1,
        "D678: 一处读者（`parse_decl` 分发之前）"
    );
    assert_eq!(code.matches("fn empty_decl_msg(").count(), 1, "D678: 那四句报文只许一份措辞");
    assert_eq!(
        code.matches("Self::empty_decl_msg(").count(),
        7,
        "D678: 措辞的一份副本 = 座里那六条答案路径 + `D777` 的 `_Noreturn` 空声明一条 \
             （它同样走这一份措辞，不在别处手写句子）"
    );
    assert_eq!(code.matches("fn empty_decl_spec_role(").count(), 1, "D678: 角色表只许一座");
    assert_eq!(code.matches("self.empty_decl_spec_role()").count(), 1, "D678: 探针每格问一次");
    assert_eq!(code.matches("\"W0504\"").count(), 1, "D678: warn 码一处分配");
    assert_eq!(code.matches("\"E0032\"").count(), 1, "D678: error 码一处分配");
    assert_eq!(
        code.matches("let ends_at_semi = self.declarator_may_be_empty();")
            .count(),
        1,
        "D678: 「`;` 就在眼前」借 `D677` 那一座问，不许另立一份 `Semi` 判据"
    );
    assert_eq!(
        code.matches("if !accepted {\n                return None;")
            .count(),
        1,
        "D678: 拒的那一半交回原有恢复（只换报文，不动控制流 ⇒ `rc` 与修前同档）"
    );
    // 白名单按实测：Ident 臂只留真走得到的两枚 spelling
    let role_start = code
        .find("fn empty_decl_spec_role(")
        .unwrap_or_else(|| panic!("D678: 找不到角色表"));
    let rest = &code[role_start..];
    let role_end = rest[1..]
        .find("\n    fn ")
        .map(|n| n + 1)
        .unwrap_or(rest.len());
    let role = &rest[..role_end];
    assert_eq!(
        role.matches("\"__thread\" | \"_Thread_local\"").count(),
        1,
        "D678: Ident 那一臂的 spelling 表 = 实测的两枚"
    );
    for dead in ["__inline", "__restrict", "__const", "__volatile"] {
        assert!(
            !role.contains(&format!("\"{dead}\"")),
            "D678: 词法器已把 `{dead}` 折成 `Kw*`（`src/tokens.rs:25-39`）⇒ \
                 角色表里不许为它造分支（`D668` 那一课）"
        );
    }
}

/// `D680` 行为件：形参位与成员位各问一次「这一位的说明符集合里有没有这一枚 storage class」，
/// 两句报文**逐字同 gcc**（45 形逐文本电池 `.work_tmp/st_d680/b/c5.sh`：修前 **28 形 MISMATCH**
/// —— 非法程序被静默收下并写出 `.o`，红线方向；修后 MISMATCH **0 形**、首错文本逐字节同）。
/// 两位的允许集合**差一枚 `register`**（C99 6.7.1/2）⇒ 正向件把那一枚钉在「收」的那一侧，
/// 反向件把 `D679` 那一族（两枚 storage class）钉在「仍要拒」的那一侧。
#[test]
fn d680_storage_class_in_param_and_member_position_is_rejected() {
    let param = [
        ("void f (static int x);", "storage class specified for parameter ‘x’"),
        ("void f (extern int x);", "storage class specified for parameter ‘x’"),
        ("void f (auto int x);", "storage class specified for parameter ‘x’"),
        ("void f (_Thread_local int x);", "storage class specified for parameter ‘x’"),
        ("void f (__thread int x);", "storage class specified for parameter ‘x’"),
        ("void f (typedef int x);", "storage class specified for parameter ‘x’"),
        ("void f (static int);", "storage class specified for unnamed parameter"),
        (
            "void f (int a, extern int b, int c);",
            "storage class specified for parameter ‘b’",
        ),
        (
            "int g (static int x) { return x; }",
            "storage class specified for parameter ‘x’",
        ),
        ("void f (x) static int x; {}", "storage class specified for parameter ‘x’"),
        ("typedef void (F)(static int x);", "storage class specified for parameter ‘x’"),
        (
            "void g (void (*h)(static int x)) { (void) h; }",
            "storage class specified for parameter ‘x’",
        ),
        (
            "struct S { int (*fn)(static int x); };",
            "storage class specified for parameter ‘x’",
        ),
        // 加宽腿：那一枚不在说明符串的串首也算（`W1`-`W5`/`W16`，实测同句）
        ("void f (const static int x);", "storage class specified for parameter ‘x’"),
        ("void f (volatile auto int x);", "storage class specified for parameter ‘x’"),
        (
            "void f (int a, const static int b);",
            "storage class specified for parameter ‘b’",
        ),
        (
            "void f (const _Thread_local int x);",
            "storage class specified for parameter ‘x’",
        ),
        ("void f (x) const static int x; {}", "storage class specified for parameter ‘x’"),
    ];
    for (src, msg) in param {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0033", msg.to_string())),
            "D680: 形参位那一枚要由读者①/③答、且逐字同 gcc 那句: {src} -> {first:?}"
        );
    }

    let field = [
        (
            "struct S { static int a; };",
            "expected specifier-qualifier-list before ‘static’",
        ),
        (
            "struct S { register int a; };",
            "expected specifier-qualifier-list before ‘register’",
        ),
        (
            "struct S { extern int a; };",
            "expected specifier-qualifier-list before ‘extern’",
        ),
        ("struct S { auto int a; };", "expected specifier-qualifier-list before ‘auto’"),
        (
            "struct S { typedef int a; };",
            "expected specifier-qualifier-list before ‘typedef’",
        ),
        (
            "struct S { _Thread_local int a; };",
            "expected specifier-qualifier-list before ‘_Thread_local’",
        ),
        (
            "struct S { __thread int a; };",
            "expected specifier-qualifier-list before ‘__thread’",
        ),
        ("struct S { static; };", "expected specifier-qualifier-list before ‘static’"),
        ("struct S { register; };", "expected specifier-qualifier-list before ‘register’"),
        (
            "union U { static int a; };",
            "expected specifier-qualifier-list before ‘static’",
        ),
        (
            "struct S { const int b; static int c; };",
            "expected specifier-qualifier-list before ‘static’",
        ),
        (
            "typedef struct S { static int a; } T;",
            "expected specifier-qualifier-list before ‘static’",
        ),
        (
            "struct S { static const int a; };",
            "expected specifier-qualifier-list before ‘static’",
        ),
    ];
    for (src, msg) in field {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0034", msg.to_string())),
            "D680: 成员位那一枚要由读者②答、且交**语法错**那句: {src} -> {first:?}"
        );
    }

    // 成员位的**第二句**（`W9`-`W13`）：说明符串已吃过、文法在等声明符 ⇒ 同一问换一句报文。
    let field2 = [
        (
            "struct S { const static int a; };",
            "expected identifier or ‘(’ before ‘static’",
        ),
        (
            "struct S { volatile extern int a; };",
            "expected identifier or ‘(’ before ‘extern’",
        ),
        ("struct S { int register a; };", "expected identifier or ‘(’ before ‘register’"),
        (
            "struct S { unsigned typedef int a; };",
            "expected identifier or ‘(’ before ‘typedef’",
        ),
    ];
    for (src, msg) in field2 {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let first = diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code, d.msg.clone()));
        assert_eq!(
            first,
            Some(("E0035", msg.to_string())),
            "D680: 那一枚不在串首时，成员位要交**第二句**（位置决定句子）: {src} -> {first:?}"
        );
    }

    // 恢复：拒之后跳到本条的 `;`，后面的字段与后面的声明照旧读 ⇒ 只许报一句。
    let (_, diags) = super::parse(b"struct S { static int a; int b; }; int later = 7;", "t.c");
    let hits: Vec<&str> = diags
        .iter()
        .filter(|d| d.code == "E0034")
        .map(|d| d.code)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "D680: 一条字段被拒不等于整截类体作废（实测 gcc 也只交一句）: {:?}",
        diags
            .iter()
            .map(|d| (d.code, d.msg.clone()))
            .collect::<Vec<_>>()
    );

    // 正向控制：两位的允许集合差一枚 `register`，其余「不算 storage class」的拼写都不归这一问。
    let ok = [
        "void f (register int x);",
        "int g (register int x) { return x; }",
        "typedef int T; void f (register T x);",
        "void f (const register int x);",
        "struct S { unsigned long int a; };",
        "struct S { const int a; };",
        "void f (void) { static int y; (void) y; }",
        "void f (void) { register int y; (void) y; }",
        "static void f (int x);",
        "extern int e;",
        "struct S { int a; };",
        "struct S { const int a; volatile int b; };",
        "struct S { _Atomic int a; };",
        "struct S { int a; } s;",
        "struct S { struct T { int a; }; };",
    ];
    for src in ok {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0033" || d.code == "E0034"),
            "D680: 这一形不归本站那一问（过收 = 合法程序被拒）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // `D679` 那一族落在形参位：**已由那一站以 `E0036` 答**（本站的回放在先、`E0033` 在后，
    // 实测 `b/c4.sh` 的 H1/H2 两侧同句同序）。本件钉的是「两句都在」——
    // 相容表答了不等于放开形参位那一问。
    for (src, msg) in [
        (
            "void f (static register int x);",
            "multiple storage classes in declaration specifiers",
        ),
        (
            "void f (static auto int x);",
            "multiple storage classes in declaration specifiers",
        ),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let codes: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert_eq!(
            diags
                .iter()
                .find(|d| d.sev == crate::diagnostics::Severity::Error)
                .map(|d| (d.code, d.msg.clone())),
            Some(("E0036", msg.to_string())),
            "D680: 形参位的首错现在由相容表先答（`D679` 站落地后搬来的正向件）: {src}"
        );
        assert!(
            codes.contains(&"E0033"),
            "D680: 本站那一句仍要在（相容不等于放开形参位）: {src} -> {codes:?}"
        );
    }
}

/// `D680` 形状件：一座判据（带位置，不带布尔旗）、两句措辞、三处读者、一份收口。
/// 钉的三件实测事：① `register` 只许出现在**成员位**那一臂（形参位收它 = C99 6.7.1/2）；
/// ② 前瞻那张说明符表**必须含 `KwInt`** —— 电池第一次就是把它漏掉，于是
/// `void f (static int x)` 点不出名、报文整本退成 `unnamed parameter`（同侧不同句）；
/// ③ 白名单只含量过的两枚 Ident 拼写，且**不读 `opts.is_c23`**（C23 的 `auto` 形参实测同句）。
#[test]
fn d680_storage_class_site_has_one_seat_two_wordings_three_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let slice_fn = |head: &str| -> String {
        let start = code
            .find(head)
            .unwrap_or_else(|| panic!("D680: 找不到 `{head}`"));
        let rest = &code[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };

    assert_eq!(
        code.matches("fn storage_class_rejected_here(").count(),
        1,
        "D680: 「这一位收不收这一枚 storage class」只许有一座"
    );
    assert_eq!(
            count_source_tokens(code, "self.storage_class_rejected_here("),
            3,
            "D680: 两座读者各问一次（成员位那一圈 + 形参位的收口），第三处是 `D679` 的回放腿借同一座认拼写（不留第二份表）"
        );
    assert_eq!(
        code.matches("fn eat_rejected_param_storage_class(").count(),
        1,
        "D680: 形参位「问→探名→答→消费」只许一份收口"
    );
    assert_eq!(
        code.matches("self.eat_rejected_param_storage_class()")
            .count(),
        2,
        "D680: 同一问在两圈形参声明各有一个读者（`parse_params` 与 K&R 那一圈声明表）"
    );
    assert_eq!(
        code.matches("fn param_storage_class_msg(").count(),
        1,
        "D680: 形参位那句报文只许一份措辞"
    );
    assert_eq!(code.matches("Self::param_storage_class_msg(").count(), 2);
    assert_eq!(
        code.matches("fn field_specifier_list_msg(").count(),
        1,
        "D680: 成员位那句报文只许一份措辞"
    );
    assert_eq!(code.matches("Self::field_specifier_list_msg(").count(), 1);
    assert_eq!(code.matches("\"E0033\"").count(), 1, "D680: 形参位 error 码一处分配");
    assert_eq!(code.matches("\"E0034\"").count(), 1, "D680: 成员位 error 码一处分配");

    let seat = slice_fn("fn storage_class_rejected_here(");
    assert_eq!(
        seat.matches("TokKind::KwRegister if site == StorageSpecSite::Field")
            .count(),
        1,
        "D680: `register` 只在成员位算这一问（形参位收它）"
    );
    assert!(
        !seat.contains("TokKind::KwRegister if site == StorageSpecSite::Param"),
        "D680: 把 `register` 挪进形参位那一臂就是放开 C99 6.7.1/2 的那一枚例外"
    );
    assert_eq!(
        seat.matches("\"_Thread_local\" | \"__thread\"").count(),
        1,
        "D680: Ident 那一臂的 spelling 表 = 实测的两枚"
    );
    for unmeasured in ["thread_local", "_Nullable", "_Nonnull"] {
        assert!(
            !seat.contains(&format!("\"{unmeasured}\"")),
            "D680: `{unmeasured}` 没在电池里量过 ⇒ 白名单不许为它造分支（`D678` 那一课）"
        );
    }
    assert!(
        !seat.contains("self.opts.is_c23"),
        "D680: C23 的 `auto` 形参实测仍交 parameter 那一句 ⇒ 这一问不读方言旗"
    );

    let probe = slice_fn("fn param_declarator_name_ahead(");
    assert_eq!(
        probe.matches("self.restore_parse_state(&sv)").count(),
        1,
        "D680: 探完必须还原位置（与 `D678` 那座同一做法）"
    );
    // 两张「走说明符串」的探针共用一座谓词 ⇒ 任何一张自己再列一份表都算漂移
    assert_eq!(
        probe.matches("self.is_declaration_specifier()").count(),
        1,
        "D680: 前瞻取名字要走说明符串 ⇒ 读那张唯一表"
    );
    for kw in ["TokKind::KwInt", "TokKind::KwConst", "TokKind::KwStatic"] {
        assert!(
            !probe.contains(kw),
            "D680: 前瞻里不许自己列 `{kw}` —— 两份表漂移就是 `W5` 那一形的成因"
        );
    }
    assert_eq!(
        code.matches("fn scan_storage_class_in_specifier_run(")
            .count(),
        1,
        "D680: 「串里任何一格撞禁」只许有一座扫描腿"
    );
    assert_eq!(
        code.matches("self.scan_storage_class_in_specifier_run(")
            .count(),
        2,
        "D680: 扫描腿的两个读者 = 形参位收口 + 成员位那一圈"
    );
    let pred = slice_fn("fn is_declaration_specifier(&self) -> bool {");
    assert_eq!(
        pred.matches("TokKind::KwInt").count(),
        1,
        "D680: 那张唯一的说明符表漏掉 `int` 时，整本报文退成 `unnamed parameter`（本站实测踩过）"
    );
    assert_eq!(
        pred.matches("self.typedefs.contains_key(self.cur.text.as_str())")
            .count(),
        1,
        "D680: 名字那一格要靠 typedef 表区分「类型名」与「声明符名」"
    );
    assert_eq!(
        count_source_tokens(&pred, "self.storage_class_rejected_here(StorageSpecSite::Field)"),
        1,
        "D680: 「这是不是一枚 storage class」借那一座问一次，不留第二份拼写表"
    );
    // 成员位的第二句（声明符那一格）：一座措辞、一枚码、一处读者
    assert_eq!(
        code.matches("fn field_declarator_msg(").count(),
        1,
        "D680: 成员位声明符那一格那句只许一份措辞"
    );
    assert_eq!(code.matches("Self::field_declarator_msg(").count(), 1);
    assert_eq!(code.matches("\"E0035\"").count(), 1, "D680: 第二句的 error 码一处分配");
    assert_eq!(
            code.matches("self.is_declaration_specifier()").count(),
            5,
            "D680: 一张谓词表只有五枚读者（前瞻 + 扫描 + `D679` 的回放腿 + 🟢 `D958`/🟢 `D975` 的成员位 `constexpr` 扫描 + 🟢 `D976` 的成员声明符之后那一格），都不自立第二份表 —— 读者加一枚可以，**表**只许一份"
        );
}

/// `D679` 行为件：一张相容表、七句报文，逐句按 `.work_tmp/st_d679/b/c1.sh`+`c2.sh`+`c3.sh`
/// 的实测要求「首错码 = `E0036` 且文本逐字同 gcc」。三件实测事各钉一格：
/// ① 相容那一侧（`static _Thread_local` 一族、`inline`、限定符）零枚 `E0036`；
/// ② 形参位那一族 `E0036` 必须**在** `D680` 那句 `E0033` **之前**（gcc 同一序）；
/// ③ 成员位**不许**问这一句（那一位只交 `D680` 的语法错，实测 F1-F6 一句不多）。
/// 外加「一串 = 一条声明」的清账控制：两条各写 `static` 的声明不是 `duplicate ‘static’`。
#[test]
fn d679_two_storage_classes_in_one_specifier_sequence_answer_by_measured_table() {
    let first_err = |src: &str, opts: Option<super::ParseOptions>| -> Option<(String, String)> {
        let (_, diags) = match &opts {
            Some(o) => super::parse_with_opts(src.as_bytes(), "t.c", o.clone()),
            None => super::parse(src.as_bytes(), "t.c"),
        };
        diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
    };
    let check = |label: &str, cases: &[(&str, &str)], opts: Option<super::ParseOptions>| {
        for (src, msg) in cases {
            let got = first_err(src, opts.clone());
            assert_eq!(
                got,
                Some(("E0036".to_string(), msg.to_string())),
                "D679 [{label}]: 这一形要由那张相容表答、且逐字同 gcc 那句: {src} -> {got:?}"
            );
        }
    };

    // 一本：同一枚写两遍（`duplicate ‘X’`；thread 那一枚换固定那句、混拼写也算）
    check(
        "duplicate",
        &[
            ("extern extern;", "duplicate ‘extern’"),
            ("static static;", "duplicate ‘static’"),
            ("typedef typedef;", "duplicate ‘typedef’"),
            ("register register;", "duplicate ‘register’"),
            ("auto auto;", "duplicate ‘auto’"),
            ("void f (void) { static static; }", "duplicate ‘static’"),
            ("void f (void) { extern extern int x; }", "duplicate ‘extern’"),
            ("void f (void) { register register int x; }", "duplicate ‘register’"),
            ("void f (void) { auto auto int x; }", "duplicate ‘auto’"),
            ("extern extern extern int x;", "duplicate ‘extern’"),
            ("__thread __thread int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            ("_Thread_local _Thread_local int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            ("_Thread_local __thread int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            ("__thread _Thread_local int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            // 形参位：`register` 在那一位**合法**，但写两遍仍撞本站这一问（实测 P8）
            ("void f (register register int x);", "duplicate ‘register’"),
            // 说明符循环**第二圈**那一格（`int` 之后写的 storage class）同问同一座
            ("int static static x;", "duplicate ‘static’"),
        ],
        None,
    );

    // 二本：两枚**不同**的真 storage class（一句 `multiple`，且首枚留档 ⇒ 三名交两句）
    check(
        "multiple",
        &[
            ("static extern;", "multiple storage classes in declaration specifiers"),
            ("static register;", "multiple storage classes in declaration specifiers"),
            ("register static;", "multiple storage classes in declaration specifiers"),
            ("auto extern;", "multiple storage classes in declaration specifiers"),
            (
                "static const volatile extern;",
                "multiple storage classes in declaration specifiers",
            ),
            ("static extern int x;", "multiple storage classes in declaration specifiers"),
            (
                "static extern register int x;",
                "multiple storage classes in declaration specifiers",
            ),
            (
                "void f (void) { static extern const; }",
                "multiple storage classes in declaration specifiers",
            ),
            // `typedef` 在串首由 `parse_decl` 那一臂记账、在串中由循环那一臂记账
            ("typedef extern int T;", "multiple storage classes in declaration specifiers"),
            ("extern typedef int T;", "multiple storage classes in declaration specifiers"),
            ("static typedef int T;", "multiple storage classes in declaration specifiers"),
            (
                "void f (static extern int x);",
                "multiple storage classes in declaration specifiers",
            ),
            (
                "void f (extern register int x);",
                "multiple storage classes in declaration specifiers",
            ),
            (
                "void f (static register int x);",
                "multiple storage classes in declaration specifiers",
            ),
            (
                "void f (const static auto int x);",
                "multiple storage classes in declaration specifiers",
            ),
            // 第二圈（`int` 之后）那一格同问同一座
            ("int extern static x;", "multiple storage classes in declaration specifiers"),
        ],
        None,
    );

    // 三本：GNU 那一枚拼写写在 `extern`/`static` 之前（`_Thread_local` 与 C23 拼写都不撞）
    check(
        "thread-before",
        &[
            ("__thread extern int x;", "‘__thread’ before ‘extern’"),
            ("__thread static int x;", "‘__thread’ before ‘static’"),
            ("static __thread extern int x;", "‘__thread’ before ‘extern’"),
            ("extern __thread static int x;", "‘__thread’ before ‘static’"),
            ("__thread static extern int x;", "‘__thread’ before ‘static’"),
            ("void f (const __thread extern int x);", "‘__thread’ before ‘extern’"),
        ],
        None,
    );

    // 四本：thread 族撞 `auto`/`register`/`typedef`（报文点名的是**已记下**的那一枚 thread 拼写）
    check(
        "thread-with",
        &[
            ("register _Thread_local int x;", "‘_Thread_local’ used with ‘register’"),
            ("_Thread_local register int x;", "‘_Thread_local’ used with ‘register’"),
            ("typedef _Thread_local int T;", "‘_Thread_local’ used with ‘typedef’"),
            ("_Thread_local typedef int T;", "‘_Thread_local’ used with ‘typedef’"),
            ("__thread typedef int T;", "‘__thread’ used with ‘typedef’"),
            ("typedef __thread int T;", "‘__thread’ used with ‘typedef’"),
            ("__thread auto int x;", "‘__thread’ used with ‘auto’"),
            ("auto __thread int x;", "‘__thread’ used with ‘auto’"),
            ("_Thread_local auto int x;", "‘_Thread_local’ used with ‘auto’"),
            ("auto _Thread_local int x;", "‘_Thread_local’ used with ‘auto’"),
            // 实测 U5：臂内那一句先答（`__thread` 撞已记下的 `register`），随后才是 multiple
            ("register __thread extern int x;", "‘__thread’ used with ‘register’"),
            ("void f (__thread register int x);", "‘__thread’ used with ‘register’"),
        ],
        None,
    );

    // 五本：`auto` 在非 C23 那一档**总是** storage class（gcc 的门是方言旗，不是「下一枚是不是类型」）
    for src in [
        "auto _Thread_local int x;",
        "auto __thread int x;",
        "auto register int x;",
    ] {
        let got = first_err(src, None);
        assert!(
            got.as_ref().map(|c| c.0.as_str()) == Some("E0036"),
            "D679 [auto 那一档]: 非 C23 的 `auto` 不许当成推导: {src} -> {got:?}"
        );
    }

    // 六本：C23 那一档（`-std=gnu2x` 实测：`thread_local` 与 `_Thread_local` 同格，
    // 但报文里点名的是 `_Thread_local`；`auto` 写两遍仍是 duplicate）
    let c23 = super::ParseOptions {
        is_c23: true,
        ..Default::default()
    };
    check(
        "c23",
        &[
            ("thread_local thread_local int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            ("_Thread_local thread_local int x;", "duplicate ‘_Thread_local’ or ‘__thread’"),
            ("thread_local register int x;", "‘_Thread_local’ used with ‘register’"),
            // 实测 K10：臂内那一句按**写下的**拼写点名（与 tail 那一格折成 `_Thread_local` 不同）
            ("register thread_local int x;", "‘thread_local’ used with ‘register’"),
            ("thread_local typedef int T;", "‘_Thread_local’ used with ‘typedef’"),
            ("auto auto x;", "duplicate ‘auto’"),
            ("auto auto int q;", "duplicate ‘auto’"),
            ("static auto int q;", "multiple storage classes in declaration specifiers"),
        ],
        Some(c23.clone()),
    );
    // C23 的推导那一支仍要放行（`auto x = 1;` 是真声明，不是 storage class 相撞）
    for src in [
        "auto x = 1;",
        "extern thread_local int x;",
        "thread_local extern int x;",
    ] {
        let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", c23.clone());
        assert!(
            !diags.iter().any(|d| d.code == "E0036"),
            "D679 [c23 控制]: 这一形一枚都不撞: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 相容那一侧（实测 B1-B3/B6/C1-C4/Z2-Z3/Z8：gcc `rc=0`）⇒ 本站一枚都不许答
    let ok = [
        "static _Thread_local int x;",
        "_Thread_local static int x;",
        "extern _Thread_local int x;",
        "_Thread_local extern int x;",
        "static __thread int x;",
        "extern __thread int x;",
        "extern inline void f (void);",
        "static inline void g (void) {}",
        "extern __inline__ void h (void);",
        "static const volatile int q = 1;",
        "static int a;",
        "extern int b;",
        "typedef int T; T c;",
        "void f (register int x);",
        "void f (void) { static int s; (void) s; }",
        // 清账控制：两条各写一枚 `static` 的声明**不是**同一串
        "static int a; static int b;",
        "extern int e; extern int f;",
        "void f (void) { static int a; static int b; (void) a; (void) b; }",
        "void g (void) { register int r; register int q; (void) r; (void) q; }",
        // K&R 那一圈：两条形参类型声明也各是一串（各自撞形参位那一问，不撞本站这一问）
        "void f(a, b) static int a; int b; {}",
        // 实测 L3/L4/L5：一枚 `register`（合法、不触发回放）后面跟一枚被拒的拼写，
        // 两枚不在同一串 ⇒ 不许读成 `multiple`（撤掉那一处开局就漏这一形）
        "void f(a, b) register int a; static int b; {}",
        "void f (register int a, extern int b);",
        "void f (register int a, register int b) { }",
    ];
    for src in ok {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0036"),
            "D679: 这一形不相容表里一枚都不撞（过收 = 合法程序被拒）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 形参位：本站那句必须在 `D680` 那句**之前**（实测 P2/P5 的两句同序）
    for (src, msg) in [
        (
            "void f (static register int x);",
            "multiple storage classes in declaration specifiers",
        ),
        ("void f (static static int x);", "duplicate ‘static’"),
    ] {
        let got = first_err(src, None);
        assert_eq!(
            got,
            Some(("E0036".to_string(), msg.to_string())),
            "D679 [形参位次序]: 相容表先答、`D680` 那句随后: {src} -> {got:?}"
        );
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            diags.iter().any(|d| d.code == "E0033"),
            "D679 [形参位次序]: 答完相容表不等于放开形参位那一问: {src}"
        );
    }

    // 成员位：那一位**不问这一句**（实测 F1-F6 只交 `D680` 的语法错，一句不多）
    for src in [
        "struct S { static static int a; };",
        "struct S { static extern int a; };",
        "struct S { register register int a; };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0036"),
            "D679: 成员位那一问归 `D680`，本站这一句在那一位不许交: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
        let got = first_err(src, None);
        assert_eq!(
            got.as_ref().map(|c| c.0.as_str()),
            Some("E0034"),
            "D679: 首错仍是 `D680` 那句语法错（读者顺序钉死）: {src} -> {got:?}"
        );
    }

    // 一枚串可以撞**两句** ⇒ 只比首错的尺读不出「`seen` 留档」那一格（实测 `b/c5.sh`）。
    // 逐条按 gcc 的句子与次序钉死：两枚不同时 gcc **不覆盖**首枚，于是第三枚回头撞成 duplicate。
    let combo_msgs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == "E0036")
            .map(|d| d.msg.clone())
            .collect()
    };
    for (src, want) in [
        (
            "static extern static int x;",
            vec![
                "multiple storage classes in declaration specifiers",
                "duplicate ‘static’",
            ],
        ),
        (
            "extern static extern int x;",
            vec![
                "multiple storage classes in declaration specifiers",
                "duplicate ‘extern’",
            ],
        ),
        ("extern extern extern int x;", vec!["duplicate ‘extern’", "duplicate ‘extern’"]),
        (
            "static __thread extern int x;",
            vec![
                "‘__thread’ before ‘extern’",
                "multiple storage classes in declaration specifiers",
            ],
        ),
        (
            "register __thread extern int x;",
            vec![
                "‘__thread’ used with ‘register’",
                "multiple storage classes in declaration specifiers",
            ],
        ),
        (
            "extern __thread static int x;",
            vec![
                "‘__thread’ before ‘static’",
                "multiple storage classes in declaration specifiers",
            ],
        ),
        (
            "static extern register int x;",
            vec![
                "multiple storage classes in declaration specifiers",
                "multiple storage classes in declaration specifiers",
            ],
        ),
    ] {
        let got = combo_msgs(src);
        let want_owned: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(got, want_owned, "D679: 同一串的第二句也要逐字同 gcc（实测 `b/c5.sh`）: {src}");
    }

    // 与 `D678` 的读者顺序：两枚 storage class 那一句先答，空声明那一座仍不许接
    for src in ["extern extern;", "static extern;", "extern extern const;"] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "W0504" || d.code == "E0032"),
            "D679: 本站答了之后 `D678` 那一座仍不许接: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
}

/// `D679` 形状件：一座相容表（不带方言旗）、一处措辞、两位喂表腿（逐枚记账 + 整串回放）、
/// 一枚新码。钉的实测事：① 座里只有一份 `seen` 赋值（两枚不同时**不覆盖**首枚，那是
/// `static extern register` 交两句的根据）；② `thread` 那一枚不占 storage class 的名额；
/// ③ 记账腿不许自己再列一份拼写表（借 `D680` 那座的全集）；④ 清账只许在三个开局处。
#[test]
fn d679_storage_class_combo_has_one_seat_one_wording_two_feeder_legs() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let slice_fn = |head: &str| -> String {
        let start = code
            .find(head)
            .unwrap_or_else(|| panic!("D679: 找不到 `{head}`"));
        let rest = &code[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };

    // 一座：那张表只许有一份判据
    assert_eq!(
        code.matches("fn storage_class_combo_step(").count(),
        1,
        "D679: 相容判据只许有一座"
    );
    assert_eq!(
        code.matches("Self::storage_class_combo_step(").count(),
        1,
        "D679: 那座只许由一处收口调用（报文出口不留第二份）"
    );
    // 一处措辞：七句报文全住这一座
    assert_eq!(
        code.matches("fn storage_class_combo_msg(").count(),
        1,
        "D679: 那张表的报文只许有一份措辞"
    );
    assert_eq!(code.matches("Self::storage_class_combo_msg(").count(), 1);
    // 句子抄本要数**代码**：注释里引用 gcc 那句是散文、不是第二份措辞（第一版把
    // 那一枚注释当抄本数，读数是「一句两份」的假红 ⇒ 尺要先撤注释再数）。
    let code_only = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let wording = slice_fn("fn storage_class_combo_msg(");
    for sent in [
        "duplicate ‘{}’",
        "duplicate ‘_Thread_local’ or ‘__thread’",
        "‘__thread’ before ‘{}’",
        "multiple storage classes in declaration specifiers",
        "‘{}’ used with ‘{}’",
    ] {
        assert!(wording.contains(sent), "D679: 那句实测报文要住在措辞那一座里: {sent}");
        assert_eq!(code_only.matches(sent).count(), 1, "D679: 一句报文不许有第二份抄本: {sent}");
    }
    // 一枚码：`E0036` 只许在收口那一处分配
    assert_eq!(code.matches("\"E0036\"").count(), 1, "D679: 那一枚新码只许一处分配");
    assert_eq!(
        code.matches("fn note_storage_class(").count(),
        1,
        "D679: 逐枚记账的收口只许一份"
    );
    assert_eq!(
        code.matches("fn replay_storage_class_run(").count(),
        1,
        "D679: 整串回放只许一份"
    );
    assert_eq!(code.matches("self.replay_storage_class_run()").count(), 1);
    // 座不读方言旗：`auto` 那一档的分岔在读者处（gcc 的门在 RID_AUTO 臂里）
    let seat = slice_fn("fn storage_class_combo_step(");
    assert!(
        !seat.contains("is_c23") && !seat.contains("self.opts"),
        "D679: 那张表是方言无关的；读方言旗的是 `auto` 那一枚读者"
    );
    // `seen` 只许有一处赋值 ⇒ 两枚不同时候首枚留档
    assert_eq!(
        seat.matches("run.seen = Some(").count(),
        1,
        "D679: 撞 `multiple` 时不覆盖首枚（实测 `static extern register` 交两句）"
    );
    assert_eq!(seat.matches("run.thread = Some(").count(), 1);
    assert_eq!(
            seat.matches("run.thread.take()").count(),
            1,
            "D679: `used with` 那一格答过就把 thread 那一枚撤掉（实测 `register __thread extern` 不再交 before 那句）"
        );
    // 五枚真 storage class 的名额表只有一份，且 `thread` 那一族不在内
    let cls = code
        .split("enum SpecStorageClass {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or("");
    for name in ["Auto", "Extern", "Register", "Static", "Typedef"] {
        assert!(cls.contains(name), "D679: 名额表缺那一枚 {name}");
    }
    for absent in ["Inline", "Const", "Restrict", "Thread"] {
        assert!(
                !cls.contains(absent),
                "D679: 那一枚不占名额（实测 `extern inline` / `static const volatile` / `_Thread_local static` 都不撞）: {absent}"
            );
    }
    // 清账只许三个开局处（一条声明 / 一枚形参 / 一条 K&R 形参类型声明）
    assert_eq!(code.matches("fn begin_specifier_run(").count(), 1, "D679: 一串的开局只许有一份");
    assert_eq!(
            code.matches("self.begin_specifier_run()").count(),
            3,
            "D679: 三处开局（`parse_decl`、每一枚形参、K&R 那一圈），漏一处就把上一条声明的账算进这一条"
        );
    // 记账腿数 = 实测的 consumption 点数：串首那一枚 typedef 一处、第一圈七处
    //（static/extern/register/typedef + `auto` 那三支：非 C23 / C89 那一档 / 推导那一档）、
    // 回放腿一处、🔴 `D937` 那枚「类型之后」的读者一处（`typedef`/`auto`/三枚 thread 拼写
    // 与前置第一圈的三枚 thread 臂都合进这一座 ⇒ 总数从 14 降到 10，判据一处不落）。
    assert_eq!(
        code.matches("self.note_storage_class(").count(),
        10,
        "D679: 每一枚吃掉 storage class 的地方都要喂那座表，一处不落"
    );
    // `auto` 那一枚读者的门是方言旗（实测 `auto _Thread_local int x;` -std=gnu11 首错那句相容表报文）
    let auto_arm = {
        let start = code
            .find("TokKind::KwAuto => {")
            .expect("D679: 找不到 `auto` 那一臂");
        let rest = &code[start..];
        let end = rest[1..].find("// C23 bool 关键字").unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert!(
        auto_arm.contains("!self.opts.is_c23"),
        "D679: 非 C23 那一档 `auto` 总是 storage class（gcc 的门是 `flag_isoc23`）"
    );
    // 回放腿借 `D680` 那座的全集问「这是不是一枚 storage class」，不自立第二份拼写表
    let replay = slice_fn("fn replay_storage_class_run(");
    assert_eq!(
        count_source_tokens(&replay, "self.storage_class_rejected_here(StorageSpecSite::Field)"),
        1,
        "D679: 回放腿认拼写要借那一座，不留第二份表"
    );
    assert_eq!(
        replay.matches("self.is_declaration_specifier()").count(),
        1,
        "D679: 走到串尾那一步要借那张共用的说明符谓词"
    );
}
/// 「**先 `typedef` 前向声明、再给空定义**」这条链上的一枚真缺陷（`pr29201.c` 那一形）：
/// `typedef struct _Y Y; struct _Y { };` 之后 `Y` 仍被判不完整 ⇒ `Y z;` 交 `E0045`
/// （storage size isn't known）、`sizeof z` 交 `E1158`；而同一 TU 里直接写
/// `struct _Y z;` 却能过。
///
/// 根因在 `resolve_type_latest`：typedef 那一侧在**声明那一刻**就把前向占位
/// `Type::Struct(nm, 空字段, align 0)` 抄走了，用它的时候要靠这座回查 `struct_defs`
/// 换成最新定义 —— 旧写法把「字段非空」当已定义的判据，而 GNU 空定义折出来正是
/// **空字段**（只有 align 从 0 变成 1），于是空定义永远补不上。分界与 `D685` 的
/// `incomplete_tag_type` 同一条：**align 登记过就是定义过**。
#[test]
fn typedef_of_forward_declared_empty_struct_is_complete_once_defined() {
    let first_err = |src: &str| -> Option<(String, String)> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
    };
    // 正面：定义之后别名在**对象/字段/数组元素/块内对象**四种位上都算完整
    for src in [
        "typedef struct S S_t; struct S { }; S_t g;",
        "typedef struct S S_t; struct S { }; struct T { S_t x; };",
        "typedef struct S S_t; struct S { }; struct T { S_t a[2]; };",
        "typedef union U U_t; union U { }; U_t g;",
        "typedef union U U_t; union U { }; struct T { U_t u; };",
        "typedef struct S S_t; struct S { }; int f (void) { S_t z; return (int) sizeof z; }",
        // 有字段那一形旧写法就能过，留作回归（本次改动不许把它带坏）
        "typedef struct S S_t; struct S { int a; }; S_t g;",
        "typedef struct S S_t; struct S { int a; }; struct T { S_t x; };",
    ] {
        assert_eq!(
            first_err(src),
            None,
            "空定义 + 前置 typedef 之后，别名必须与直接写 tag 同等完整: {src}"
        );
    }
    // 反面：只有前向声明时仍是那两句 —— 放宽只认「align 被登记过」，不是「不再查」
    assert_eq!(
        first_err("typedef struct S S_t; S_t g;"),
        Some(("E0045".to_string(), "storage size of ‘g’ isn’t known".to_string())),
        "光有前向声明时别名依然不完整"
    );
    assert_eq!(
        first_err("typedef struct S S_t; struct T { S_t x; };"),
        Some(("E0037".to_string(), "field ‘x’ has incomplete type".to_string())),
        "光有前向声明时字段那一句不变"
    );
    // 定义**之前**的那一次使用照旧不完整（C 的先后顺序语义不能被回填抹掉）
    assert_eq!(
        first_err("typedef struct S S_t; struct T { S_t x; }; struct S { };"),
        Some(("E0037".to_string(), "field ‘x’ has incomplete type".to_string())),
        "定义之前的成员位仍按当时的完整性判"
    );
}

/// `D685` 行为件：一句判据（「这一枚字段类型在此刻完整吗」）、两句措辞（字段点字段名、
/// 数组元素点 tag 带种类），逐形按 `.work_tmp/st_d685/b/c1.sh`+`c2.sh`+`c3.sh`+`c4.sh` 的
/// 实测要求「首错码 = `E0037` 且文本逐字同 gcc」。三件实测事各钉一格：
/// ① **空类是完整的**（`struct S {};` 那一枚字段照收）⇒ 分界不是「字段列表空不空」；
/// ② **指针永远完整**（`struct S *x[3];` 收，而 `struct S x[3];` 与
///    `struct S (*p)[3];` 撞元素那一句）⇒ 探针只钻 `Array`/`Ptr`；
/// ③ **位域与纯前向声明那一枚成员都不归这一问**（实测 `bit-field ‘b’ has invalid type`
///    与 `struct T { struct S; };` 两侧同收）⇒ 问在 `should_add` 之内、`bw` 之外。
#[test]
fn d685_field_of_incomplete_type_is_rejected_at_the_field_itself() {
    let first_err = |src: &str| -> Option<(String, String)> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
    };
    // 一本：字段那一格点**字段名**（tag 三种写法各量一枚：struct / union / enum）
    for (src, msg) in [
        ("struct S; struct T { struct S x; };", "field ‘x’ has incomplete type"),
        ("struct T { struct T x; };", "field ‘x’ has incomplete type"),
        ("enum E; struct T { enum E x; };", "field ‘x’ has incomplete type"),
        ("union U; struct T { union U x; };", "field ‘x’ has incomplete type"),
        (
            "struct T { struct S x; }; struct S { int a; };",
            "field ‘x’ has incomplete type",
        ),
        (
            "struct S; typedef struct S S_t; struct T { S_t x; };",
            "field ‘x’ has incomplete type",
        ),
        (
            "struct S; struct T { struct S a; struct S b; };",
            "field ‘a’ has incomplete type",
        ),
        (
            "struct S; struct T { struct S x; }; struct S { int a; } g;",
            "field ‘x’ has incomplete type",
        ),
        (
            "void f (void) { struct S; struct T { struct S x; }; }",
            "field ‘x’ has incomplete type",
        ),
        ("struct T { struct S x; } t;", "field ‘x’ has incomplete type"),
        ("struct S; struct T { const struct S x; };", "field ‘x’ has incomplete type"),
        ("struct S; struct T { volatile struct S x; };", "field ‘x’ has incomplete type"),
        (
            "struct S; struct T { struct S x; } __attribute__((packed));",
            "field ‘x’ has incomplete type",
        ),
        (
            "struct S; struct T { struct S *p; struct S y; };",
            "field ‘y’ has incomplete type",
        ),
        (
            "struct S; struct T { struct S x; }; struct V { struct S y; };",
            "field ‘x’ has incomplete type",
        ),
        (
            "struct in_addr; struct iphdr { struct in_addr saddr, daddr; };",
            "field ‘saddr’ has incomplete type",
        ),
    ] {
        let got = first_err(src);
        assert_eq!(
            got,
            Some(("E0037".to_string(), msg.to_string())),
            "D685 [字段那一格]: 这一形要由那座问出、且逐字同 gcc 那句: {src} -> {got:?}"
        );
    }
    // 二本：数组元素那一格点 **tag（带种类）**，且指针那一层不算元素
    for (src, msg) in [
        (
            "struct S; struct T { struct S x[3]; };",
            "array type has incomplete element type ‘struct S’",
        ),
        (
            "struct S; struct T { struct S x[2][3]; };",
            "array type has incomplete element type ‘struct S’",
        ),
        (
            "struct S; struct T { struct S x[]; };",
            "array type has incomplete element type ‘struct S’",
        ),
        (
            "struct S; struct T { struct S (*p)[3]; };",
            "array type has incomplete element type ‘struct S’",
        ),
        (
            "enum E; struct T { enum E x[2]; };",
            "array type has incomplete element type ‘enum E’",
        ),
        (
            "union U; struct T { union U u[3]; };",
            "array type has incomplete element type ‘union U’",
        ),
        (
            "struct S; struct T { struct S x[3]; struct S y; };",
            "array type has incomplete element type ‘struct S’",
        ),
    ] {
        let got = first_err(src);
        assert_eq!(
            got,
            Some(("E0037".to_string(), msg.to_string())),
            "D685 [数组元素那一格]: 点名的应是 tag 带种类: {src} -> {got:?}"
        );
    }

    // 三本：完整的那一侧一枚都不许答（**过收 = 合法程序被拒**，那一格是本站唯一的红线方向）
    let ok = [
        // 指针那一层永远完整
        "struct S; struct T { struct S *x; };",
        "struct S; struct T { struct S *s[4]; };",
        "struct S; struct T { struct S *x; }; struct S { int a; }; struct U { struct S q; };",
        "union U { struct S *p; int i; };",
        "struct list { struct list *next, *prev; };",
        "struct T { struct T *self; int n; };",
        "struct T { struct { struct T *p; } in; };",
        "struct S; typedef struct S S_t; struct T { S_t *p; }; struct S { int a; };",
        // 空类与匿名内层类都是**完整**的（GNU 那一档实测两侧同收）
        "struct S {}; struct T { struct S x; };",
        "union U {}; struct T { union U x; };",
        "struct S; struct S {}; struct T { struct S x; };",
        "struct T { struct { int a; } anon; };",
        "struct T { struct { int a; }; };",
        "struct T { const struct { int a; } anon; };",
        "struct S { int a; }; struct T { struct S; int n; };",
        // 纯前向声明那一枚成员根本不进类体（实测 B2 两侧同收）
        "struct T { struct S; };",
        "struct T { struct S; }; struct S { int a; };",
        // 标量、限定符、零长数组、typedef 折出的完整类型
        "struct S; struct T { int x[0]; };",
        "struct S { int a; }; struct T { struct S arr[4]; };",
        "enum E { A }; struct T { enum E x; };",
        "typedef int A; struct T { A x; };",
        "struct T { _Bool b; char c; };",
        "struct T { int (*fn)(void); };",
        "struct T { typeof(int) x; };",
        "struct T { int : 3; };",
        // 柔性数组在末位那一格是完整类型（另一问在 `D690`）
        "struct T { int n; int x[]; };",
        // K&R 与函数位上的同一枚 tag（不归本站这一问）
        "struct S; struct S *f (void) { return 0; }",
    ];
    for src in ok {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0037"),
            "D685: 这一形那座答「完整」（过收 = 合法程序被拒）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 四本：位域那一格不归本站（gcc 交 `bit-field ‘b’ has invalid type`，另有其主）
    for src in [
        "struct S; struct T { struct S b : 3; };",
        "struct S { int a; }; struct T { struct S b : 3; };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0037"),
            "D685: 位域那一格不许由本站答（那是「位域的类型必须整型」那一问）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }

    // 五本：同一枚类里多形相撞 ⇒ **每一枚都交句**、按写下顺序排，不许只报首错、不许重排
    //（实测 `gcc -std=gnu11` 三形：`x`+`y[2]` → 字段句再元素句；`x[3]`+`y` → 元素句再字段句；
    //  `a`+`b` → 两句字段各一。问的是「每一枚成员各问一次」，不是一座类级门。）
    for (src, want) in [
        (
            "struct S; struct T { struct S x; struct S y[2]; }; struct S { int a; };",
            [
                "field ‘x’ has incomplete type",
                "array type has incomplete element type ‘struct S’",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        ),
        (
            "struct S; struct T { struct S x[3]; struct S y; };",
            [
                "array type has incomplete element type ‘struct S’",
                "field ‘y’ has incomplete type",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        ),
        (
            "struct S; struct T { struct S a; struct S b; };",
            [
                "field ‘a’ has incomplete type",
                "field ‘b’ has incomplete type",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        ),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let hits: Vec<String> = diags
            .iter()
            .filter(|d| d.code == "E0037")
            .map(|d| d.msg.clone())
            .collect();
        assert_eq!(
            hits, want,
            "D685: 相撞的每一枚字段都要交句，且按**写下顺序**排: {src} -> {diags:?}"
        );
    }
}

/// `D700` 行为件：**不完整枚举**做位域类型时，完整性那一问照交。实测
/// `.work_tmp/st_d700/b/c1.sh`（同一把尺在两棵树上各跑一遍）：修前 **13 形缺问**，
/// 全数是 gcc `rc=1` 而 dcc `rc=0` 且**写出 `.o`** ⇒ 红线方向。
/// 分界只有一格，且那一格是「`D691` 的类型族那一问**有没有把类型换掉**」：换成
/// `unsigned int` 的那一族（struct/union/指针/浮点/数组）后面照例不再问完整性
/// （`b/c1.sh` 的 T9/U1/T10/P1/P2 两侧同句），而**枚举**本来就过类型族那一问
/// （`ENUMERAL_TYPE` 是 `D691` 四族之一）⇒ gcc 在后面照交那一句。
/// 顺序也按实测钉：先位域那一族（宽度/精度/原子）、后完整性（`b/c1.sh` 的 I2/I8）。
#[test]
fn d700_bit_field_of_incomplete_enum_still_asks_completeness() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：那一问交得出、且两句的形状按 gcc 的写下顺序排
    for (src, want) in [
        ("enum E; struct T { enum E e : 3; };", vec!["field ‘e’ has incomplete type"]),
        ("enum E; struct T { enum E e : 32; };", vec!["field ‘e’ has incomplete type"]),
        (
            "enum E; struct T { enum E e : 33; };",
            vec![
                "width of ‘e’ exceeds its type",
                "field ‘e’ has incomplete type",
            ],
        ),
        (
            "enum E; struct T { enum E e : 0; };",
            vec![
                "zero width for bit-field ‘e’",
                "field ‘e’ has incomplete type",
            ],
        ),
        ("enum E; union U { enum E e : 5; };", vec!["field ‘e’ has incomplete type"]),
        (
            "enum E; struct T { enum E e : 3; } __attribute__((packed));",
            vec!["field ‘e’ has incomplete type"],
        ),
        (
            "enum E; struct T { volatile enum E e : 3; };",
            vec!["field ‘e’ has incomplete type"],
        ),
        (
            "enum E; struct T { enum E e : 3; int z; };",
            vec!["field ‘e’ has incomplete type"],
        ),
        (
            "enum E; struct T { int a; enum E e : 3; };",
            vec!["field ‘e’ has incomplete type"],
        ),
        // 同一枚类里每一位域各问一次（`D685` 五本同一课：类级门读不出这一格）
        (
            "enum E; struct T { enum E a : 3; enum E b : 4; };",
            vec![
                "field ‘a’ has incomplete type",
                "field ‘b’ has incomplete type",
            ],
        ),
        // 先使用再定义那一形照样问（占位在其后才回填，`D685` 那一课）
        (
            "enum E; struct T { enum E e : 3; }; enum E { A };",
            vec!["field ‘e’ has incomplete type"],
        ),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D700 [不完整枚举做位域类型]: 这一形要由那座问出、句子逐字同 gcc: {src}"
        );
    }

    // 二本：**类型族那一问把类型换掉**的那一族，**字段**完整性那一问一句都不许替 gcc 答
    //（放开就撞回 `D685` 四本的既有断言 ⇒ 本站的门只能按族放，不能整体放开）
    // 尺按 `D706` 收窄一格：数组**元素**那一问是另一位读者答的（且落在位域句子之前），
    // 那一形在这里合法地交句 ⇒ 本只盯 `field ‘…’ has incomplete type` 那一句。
    for src in [
        "struct S; struct T { struct S b : 3; };",
        "union U; struct T { union U b : 3; };",
        "struct S; struct T { struct S b : 33; };",
        "enum E; struct T { enum E *p : 3; };",
        "struct S; struct T { struct S *p : 3; };",
        "struct S; struct T { struct S b[2] : 3; };",
        "enum E; struct T { enum E e[2] : 3; };",
        "struct S; struct T { int x; struct S b : 3; };",
    ] {
        let diags = errs(src);
        assert!(
            !diags.iter().any(|m| m.contains("’ has incomplete type")),
            "D700: 那一族的类型被换成 `unsigned int` ⇒ 字段完整性不归这一问问: {src} -> {diags:?}"
        );
    }

    // 三本（过拒检查）：完整的那一侧一枚不许新拒
    for src in [
        "enum E { A }; struct T { enum E e : 3; };",
        "enum E { A }; struct T { enum E e : 32; };",
        "enum E { A }; struct T { enum E e; };",
        "enum E; struct T { enum E *p; };",
        "enum E; struct T { int a : 3; };",
    ] {
        assert!(
            errs(src).is_empty(),
            "D700: 这一形那座答「归不着我问」（过拒 = 真程序被杀）: {src}"
        );
    }

    // 落点那一格（**`D709` 站换向**）：本站原先统一落在「这一枚成员的开始」，
    // 实测 gcc 的 caret 在声明符 `e` 那一格 ⇒ 现为 `1:27`，与 gcc 同位。
    // 这一格不许退回 `1:20`（那是 `D709` 之前的形状，也是把两枚声明符的句子合成一句的那一格）。
    {
        let (_, diags) = super::parse(b"enum E; struct T { enum E e : 3; };", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0037")
            .expect("D700: 完整性那一句要交得出，且带 E0037 那枚码");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 27),
            "D709: 指针落在**本枚声明符的名字**（本站曾经落成员起点 `1:20`）"
        );
    }

    // 接口那一格：与 `D691` 撞同一枚字段时**两句都在**、顺序 = 位域在前
    {
        let (_, diags) = super::parse(b"enum E; struct T { enum E e : 33; };", "t.c");
        let codes: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert_eq!(
            codes,
            vec!["E0040", "E0037"],
            "D700: 与 `D691` 同场撞问 ⇒ 两句都交、按 gcc 的写下顺序排"
        );
    }
}

/// `D700` 形状件：放行那一格只按**类型族**（枚举），不留第二份判据、不读方言旗。
/// 腿 L1 = 门换成「只看有没有位宽」（修前的形状）⇒ 一本全数退回红线；
/// 腿 L2 = 门整体放开（`bw` 那一格删掉）⇒ 二本与 `D685` 四本当场撞回；
/// 腿 L3 = 门换成「非 struct/union」（读到数组那一族）⇒ 二本最后一形退回。
#[test]
fn d700_gate_asks_completeness_only_for_the_family_that_keeps_its_type() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let gate = "should_add && (bw.is_none() || matches!(ty, Type::Enum(..)))";
    assert_eq!(
        code.matches(gate).count(),
        1,
        "D700: 放行那一格只许一枚门，且按「类型族有没有把类型换掉」放（枚举那一族）"
    );
    // 腿 L1：门退回修前的形状（只看有没有位宽）⇒ 一本 11 形当场全数退回红线
    assert_eq!(
        code.matches("should_add && bw.is_none() {").count(),
        0,
        "D700: 门不许退回「只看有没有位宽」那一格"
    );
    let reader = code
        .split(gate)
        .nth(1)
        .expect("D700: 门必须住在读者里")
        .split("if let Some((code, msg)) = d685_hit")
        .next()
        .unwrap_or("");
    // 腿 L2：门整体放开（`bw` 那一格不看）⇒ 二本与 `D685` 四本当场撞回
    assert!(
        reader.contains("incomplete_tag_type(&ty)"),
        "D700: 字段那一格仍借同一座问，不留第二份完整性判据"
    );
    assert!(
        !reader.contains("should_add"),
        "D700: 读者圈内不再重复 `should_add`（门只在一处）"
    );
    for absent in ["dialect", "std()", "fpermissive", "size_of", "layout"] {
        assert!(!reader.contains(absent), "D700: 那一问不读方言旗、也不看尺寸: {absent}");
    }
    // 一句报文只许一份抄本（`D685` 同一课）
    let code_only = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("field ‘{}’ has incomplete type").count(),
        1,
        "D700: 完整性那一句不许有第二份抄本"
    );
}

/// `D702` 行为件：`_Atomic` 写在 base 类型之后那一形也要拿到原子那一问。实测
/// `.work_tmp/st_d702/b/c1.sh`+`c2.sh`（同一把尺在两棵树上各跑一遍）：修前 **6 形红线**
/// （gcc `rc=1` 而 dcc `rc=0` 且写出 `.o`）+ 本站另有**一枚多交**
/// （`_Atomic int *p : 3;` gcc 只交类型族那一句，本站把属于所指的原子当成字段自己的）⇒
/// 修后 `c1` 27 形全 SAME、`c2` 25 SAME + 1 形界外（`int * _Atomic p`，`D708`）。
/// 分界三格全按实测划：① 前缀与后缀两种次序**同问同句**；② 限定符后面跟着 `*` 的那一形
/// **不许**问（那一位属于所指，不属于字段）；③ 匿名那一枚整句换了（`bit-field has atomic type`）。
#[test]
fn d702_atomic_written_after_the_base_type_still_asks() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：后缀那一形问得出、句序按 gcc（位域那一族在前、原子在后）、逗号声明符共享同一枚旗
    for (src, want) in [
        ("struct S { int _Atomic a : 3; };", vec!["bit-field ‘a’ has atomic type"]),
        (
            "struct S { int volatile _Atomic a : 3; };",
            vec!["bit-field ‘a’ has atomic type"],
        ),
        (
            "struct S { int _Atomic volatile a : 3; };",
            vec!["bit-field ‘a’ has atomic type"],
        ),
        (
            "struct S { unsigned int _Atomic a : 3; };",
            vec!["bit-field ‘a’ has atomic type"],
        ),
        (
            "struct S { int _Atomic a : 33; };",
            vec![
                "width of ‘a’ exceeds its type",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        (
            "struct S { int _Atomic a : 0; };",
            vec![
                "zero width for bit-field ‘a’",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        (
            "struct S { int _Atomic a : 3, b : 4; };",
            vec![
                "bit-field ‘a’ has atomic type",
                "bit-field ‘b’ has atomic type",
            ],
        ),
        ("struct S { int _Atomic a, b : 3; };", vec!["bit-field ‘b’ has atomic type"]),
        (
            "typedef int T; struct S { T _Atomic a : 3; };",
            vec!["bit-field ‘a’ has atomic type"],
        ),
        // 匿名那一枚：整句换了（没有名字位）
        ("struct S { int _Atomic : 3; };", vec!["bit-field has atomic type"]),
        // 数组那一形：gcc 两句都交（类型族 + 原子）
        (
            "struct S { int _Atomic a[2] : 3; };",
            vec![
                "bit-field ‘a’ has invalid type",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        // 与 `D700` 的接口：原子在前、完整性在后（两种次序同句）
        (
            "enum E; struct S { enum E _Atomic e : 3; };",
            vec![
                "bit-field ‘e’ has atomic type",
                "field ‘e’ has incomplete type",
            ],
        ),
        (
            "enum E; struct S { _Atomic enum E e : 3; };",
            vec![
                "bit-field ‘e’ has atomic type",
                "field ‘e’ has incomplete type",
            ],
        ),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D702 [后缀那一形]: 这一形要由那一问问出、句子与句序逐字同 gcc: {src}"
        );
    }

    // 二本：`*` 跟着的那一形，原子属于**所指** ⇒ 字段自己不是原子的，一句都不许多交
    //（实测 `_Atomic int *p : 3;` 与 `int _Atomic *p : 3;` gcc 只交类型族那一句 ⇒
    //  修前本站对前缀那一形多交一句，本站把那一格一起收掉）
    for src in [
        "struct S { _Atomic int *p : 3; };",
        "struct S { int _Atomic *p : 3; };",
        "struct S { int _Atomic a; };",
        "int _Atomic g;",
        "struct S { int _Atomic a; int b : 3; };",
        "int _Atomic h (void); struct S { int k : 3; };",
        "struct S { _Atomic int a; }; struct T { int b : 3; };",
        "struct S { int a : 3; };",
    ] {
        let got = errs(src);
        assert!(
            got.iter().all(|m| !m.contains("has atomic type")),
            "D702: 那一位属于所指或属于上一条声明 ⇒ 原子那一问不许开火: {src} -> {got:?}"
        );
    }

    // 三本（过拒检查）：gcc 收的形状一枚不许新拒
    for src in [
        "struct S { int * _Atomic p; };",
        "int _Atomic arr[4];",
        "struct S { int _Atomic a; };",
        "struct list { struct list *next; };",
    ] {
        assert!(errs(src).is_empty(), "D702: 这一形 gcc 收（过拒 = 真程序被杀）: {src}");
    }

    // 前缀那一形与 `_Atomic(type)` 不许退（`D691` 已答的两侧同句）
    for src in [
        "struct S { _Atomic int a : 3; };",
        "struct S { _Atomic(int) a : 3; };",
    ] {
        assert!(
            errs(src).iter().any(|m| m.contains("has atomic type")),
            "D702: 前缀两种拼写仍由原路答（本站不许把它弄退）: {src}"
        );
    }
}

/// `D702` 形状件：旗有**两位写者**（说明符循环 + `parse_ptr_suffix`），读者仍只一处，
/// 且读者那一格带着「字段类型是指针就不问」那一门。
/// 腿 A：补写那一格去掉 `*` 那一门 ⇒ 二本前两形多交一句；
/// 腿 B：`parse_ptr_suffix` 的补写整块删掉 ⇒ 一本 13 形退回红线（修前的形状）；
/// 腿 C：读者那一格不看旗（只看 `Type::Atomic`）⇒ 后缀那一族全静默。
#[test]
fn d702_flag_has_two_writers_one_reader_and_the_pointer_gate() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 排版会折行 ⇒ 数抄本之前把空白摊平（同一枚判据不许因为换行就读成「零处」）
    let flat = code_only.split_whitespace().collect::<Vec<_>>().join(" ");
    // 读者只一枚、且带着「字段类型是指针就不问」那一门
    assert_eq!(
        flat.matches(
            "(d691_atomic_spec || self.atomic_spec_written) && !matches!(ty, Type::Ptr(_))"
        )
        .count(),
        1,
        "D702: 那一门只许一处（属于所指的原子不许递给字段自己那一问）"
    );
    assert_eq!(
        flat.matches("d702_atomic_now || matches!(ty, Type::Atomic(_))")
            .count(),
        1,
        "D702: 原子那一问只许一位读者"
    );
    // 补写那一格必须问在「这一枚限定符后面不跟 `*`」那一格上
    let seat = code_only
        .split("fn parse_ptr_suffix(")
        .nth(1)
        .expect("D702: 补写那位读者住在 `parse_ptr_suffix` 里")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert_eq!(
        seat.matches("self.atomic_spec_written = true;").count(),
        1,
        "D702: 那一臂里只许补写一次"
    );
    assert!(
        seat.contains("self.cur.kind != TokKind::Star") && seat.contains("d702_qual_before"),
        "D702: 补写必须同时看「后面不跟 `*`」与「这一圈新收下枚 `_Atomic`」"
    );
    // 一句报文只许一份抄本（`D691` 那一课）
    assert_eq!(
        code_only.matches("bit-field has atomic type").count(),
        1,
        "D702: 匿名那一句不许有第二份抄本"
    );
}

/// `D706` 行为件：**位域**那一格的「元素类型完整」那一问也要交，而且交在位域那三问**之前**
///（gcc 那一句出自声明符圈 —— 数组类型建成时，不在 `check_bitfield_type_and_width` 之后）。
/// 实测 `.work_tmp/st_d706/b/c1.sh`（全列尺，同一把尺在两棵树上各跑一遍）：修前 **16 形缺句**
///（两侧同 `rc=1`、本站少交头一位那一句 ⇒ 同侧不同句，非红线）⇒ 修后 31 SAME / 1 形界外。
/// 分界三格按实测划：① **不看有没有位宽**（`struct S b[2] : 3;` 照问）；
/// ② 元素句永远坐**头一位**（在宽度/类型族/原子之前）；③ 字段**自己**那一格仍归后面的读者
///（`D685` 四本 + `D700` 的枚举那一格不许由这一位答，腿 T3 量的正是那一格）。
#[test]
fn d706_bit_field_array_element_is_asked_before_the_bitfield_questions() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：元素句交得出、且坐头一位
    for (src, want) in [
        (
            "enum E; struct T { enum E e[2] : 3; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
            ],
        ),
        (
            "struct S; struct T { struct S b[2] : 3; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "bit-field ‘b’ has invalid type",
            ],
        ),
        (
            "union U; struct T { union U u[2] : 3; };",
            vec![
                "array type has incomplete element type ‘union U’",
                "bit-field ‘u’ has invalid type",
            ],
        ),
        (
            "enum E; struct T { enum E e[2] : 33; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
                "width of ‘e’ exceeds its type",
            ],
        ),
        (
            "struct S; struct T { struct S b[2] : 33; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "bit-field ‘b’ has invalid type",
                "width of ‘b’ exceeds its type",
            ],
        ),
        (
            "struct S; struct T { struct S b[2] : -1; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "negative width in bit-field ‘b’",
                "bit-field ‘b’ has invalid type",
            ],
        ),
        (
            "struct S; struct T { struct S b[2] : 0; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "zero width for bit-field ‘b’",
                "bit-field ‘b’ has invalid type",
            ],
        ),
        (
            "enum E; struct T { enum E e[2][3] : 3; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
            ],
        ),
        (
            "enum E; struct T { enum E _Atomic e[2] : 3; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
                "bit-field ‘e’ has atomic type",
            ],
        ),
        (
            "enum E; union V { enum E e[2] : 3; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
            ],
        ),
        (
            "struct S; struct T { struct S x[2] : 3; int y; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "bit-field ‘x’ has invalid type",
            ],
        ),
        // 同一枚类里每一位域各问一次（`D685` 五本 / `D700` 一本同一课）
        (
            "enum E; struct T { enum E e[2] : 3; enum E f[2] : 4; };",
            vec![
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘e’ has invalid type",
                "array type has incomplete element type ‘enum E’",
                "bit-field ‘f’ has invalid type",
            ],
        ),
        // 非位域那一族一枚不许退（`D685` 二本）
        (
            "struct S; struct T { struct S x[3]; };",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        (
            "struct S; struct T { struct S (*p)[3]; };",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        (
            "struct S; struct T { struct S x[3]; struct S y; };",
            vec![
                "array type has incomplete element type ‘struct S’",
                "field ‘y’ has incomplete type",
            ],
        ),
        (
            "struct S; struct T { struct S x; struct S y[2]; };",
            vec![
                "field ‘x’ has incomplete type",
                "array type has incomplete element type ‘struct S’",
            ],
        ),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D706 [元素那一问坐头一位]: 这一形要两句都在、且按 gcc 的顺序排: {src}"
        );
    }

    // 二本：元素**完整**的那一侧一句元素句都不许多交（过拒 = 真程序被杀，那一格是红线方向）
    for src in [
        "struct S { int a; }; struct T { struct S b[2] : 3; };",
        "struct S; struct T { float f[2] : 3; };",
        "struct S; struct T { int n[2] : 3; };",
        "enum E { A }; struct T { enum E e[2] : 3; };",
        "struct S { int x; }; struct T { struct S a[2], b[3]; };",
        "int _Atomic g; struct T { int a[2] : 3; };",
        "struct S { int a; }; struct T { struct S x[3]; };",
    ] {
        let got = errs(src);
        assert!(
            !got.iter()
                .any(|m| m.starts_with("array type has incomplete element")),
            "D706: 元素完整 ⇒ 这一问一句都不许多交: {src} -> {got:?}"
        );
    }
    // 完整元素 + 位域：gcc 只交类型族那一句（本站其余句子也不许多交）
    for (src, want) in [
        (
            "struct S; struct T { int n[2] : 3; };",
            vec!["bit-field ‘n’ has invalid type".to_string()],
        ),
        (
            "enum E { A }; struct T { enum E e[2] : 3; };",
            vec!["bit-field ‘e’ has invalid type".to_string()],
        ),
    ] {
        assert_eq!(errs(src), want, "D706: 完整元素那一侧的句子表要逐字同 gcc: {src}");
    }

    // 已知残差一格（界外 `D709`，**非红线**）：同一条例里两枚数组声明符各交一句，
    // 在**语法层**两句都交得出（下面实测 2 句），但走整条管线（`dcc -c`）时被发射器的
    // `dedup_diags` 按（码, 文件, 行, 列, 长, 文本）合掉 —— 因为成员位的落点取的是
    // **整条例的起点**（`member_sp`），两枚声明符的句子落点与文本全同。
    // 布局那一半是对的（实测 `sizeof(struct T { struct S a[2], b[3]; })` 两侧同为 20、
    // `offsetof(b)` 同为 8）⇒ 差的只是报文。 ⇒ 本件钉语法层（管线那一格由 `D709` 认领）。
    {
        let got = errs("struct S; struct T { struct S a[2], b[2]; };");
        let hits = got
            .iter()
            .filter(|m| m.starts_with("array type has incomplete"))
            .count();
        assert_eq!(hits, 2, "D706: 每一枚数组声明符都要由这一位各问一次（语法层）: {got:?}");
    }
}

/// `D706` 形状件：元素那一问坐在**位域三问之前**、不看有没有位宽；字段那一格仍归后面的读者；
/// 一枚码、两处措辞各一份抄本。
/// 腿 T1 = 元素那一问挪回位域之后 ⇒ 一本前十一形的句序全退；
/// 腿 T2 = 元素那一问加上 `bw.is_none()` 那一门 ⇒ 一本整族退回（修前的形状）；
/// 腿 T3 = 元素那一问改去答**字段**那一格（拿 `incomplete_tag_type` 顶替）⇒ `D685` 四本撞回。
#[test]
fn d706_element_question_sits_before_the_bitfield_block() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let probe_at = code_only
        .find("if let Some(tag) = self.incomplete_array_element(&ty) {")
        .expect("D706: 元素那一问必须有一位读者");
    let bw_at = code_only
        .find("let bw = if self.cur.kind != TokKind::Colon {")
        .expect("D691: 位域那一位读者");
    let add_at = code_only
        .find("let should_add = match &ty {")
        .expect("D685: 字段落盘那一格");
    assert!(
        probe_at < bw_at && bw_at < add_at,
        "D706: 元素那一问坐在位域三问**之前**、字段落盘之前（gcc 那一句出自声明符圈）"
    );
    // 元素那一问不看位宽（修前的门是 `bw.is_none()`，那一格挡掉整族）
    let probe = code_only[probe_at..bw_at].to_string();
    for absent in ["bw.is_none()", "should_add", "Type::Enum"] {
        assert!(
            !probe.contains(absent),
            "D706: 元素那一问不看位宽、不看 `should_add`、也不按族放: {absent}"
        );
    }
    // 一枚码、两处措辞各一份抄本
    assert_eq!(
        code_only.matches("\"E0037\"").count(),
        1,
        "D706: 那一枚码只许一处分配（两位读者共用同一枚绑定，不抄第二份）"
    );
    assert_eq!(
        code_only.matches("Self::incomplete_element_msg(").count(),
        1,
        "D706: 元素那句只许一份措辞"
    );
    assert_eq!(
        code_only.matches("Self::incomplete_field_msg(").count(),
        1,
        "D706: 字段那句仍只一份措辞（本站没把两位读者合成一句）"
    );
    // 探针的钻层计数不动（`D685` 那一课：只钻 `Array`/`Ptr` 两层）
    assert_eq!(
        code_only.matches(".incomplete_array_element(").count(),
        6,
        "D706: 两处自钻 + 字段那位读者 + `D692` 那座读者 + 🔴 `D880` 站的形参两臂\
            ⇒ 钻层不动、只多读者"
    );
}

/// `D694` 行为件：字段被声明成**函数**那一问。实测 `.work_tmp/st_d694/b/c1.sh`
///（全列尺 + `rc`，同一把尺在两棵树上各跑一遍）：修前 **17 形同侧不同问**
///（gcc 交 `field ‘f’ declared as a function`，dcc 交两三句 `E0003 expected type, got LParen/RParen/Colon`
/// —— 声明符根本没读成，后面每一位读者都无从问起）⇒ 修后 **22 SAME / 1 SENT-DIFF / 1 MISMATCH**。
/// 判据三格全按实测划：① **每一枚声明符各交一句**（`void f (void), k (void);` 两句）；
/// ② 那一问排在位域那一族**之后** ⇒ `int f(void) : 3;` gcc 只交 `bit-field ‘f’ has invalid type`
///（类型族那一问先把函数类型换成了 `unsigned int`；腿 N2 量的正是这一格）；
/// ③ 与函数指针字段无关 —— `void (*h)(void);` 走 `is_func_ptr` 那一支，两侧同 `rc=0`（腿 N3 过拒检查）。
#[test]
fn d694_field_declared_as_function_is_asked_per_declarator() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：问得出、点名点的是字段名、每一枚声明符各一句
    for (src, want) in [
        ("struct T { void f (void); };", vec!["field ‘f’ declared as a function"]),
        ("struct T { int g (int a); };", vec!["field ‘g’ declared as a function"]),
        ("struct T { int a; void f(void); };", vec!["field ‘f’ declared as a function"]),
        ("union U { void f (void); };", vec!["field ‘f’ declared as a function"]),
        (
            "struct T { void f (void), k (void); };",
            vec![
                "field ‘f’ declared as a function",
                "field ‘k’ declared as a function",
            ],
        ),
        ("struct T { int f (int a, ...); };", vec!["field ‘f’ declared as a function"]),
        (
            "struct T { void f (void) __attribute__((aligned(8))); };",
            vec!["field ‘f’ declared as a function"],
        ),
        // gcc 问完把类型换成指向函数的指针 ⇒ 完整性那一问（`D685`）拿不到函数类型，
        // 那一形只交这一句（腿 N1 = 让完整性那一问也答 ⇒ 这里多一句）
        (
            "struct S; struct T { struct S f (void); };",
            vec!["field ‘f’ declared as a function"],
        ),
        (
            "typedef int I; struct T { I g (void); };",
            vec!["field ‘g’ declared as a function"],
        ),
        // 函数指针字段那一形不归这一问（两侧同 `rc=0`）
        ("struct T { void (*h)(void); };", vec![]),
        ("struct T { int (*fn)(int, char); };", vec![]),
        ("struct T { void (*h[2])(void); };", vec![]),
        ("struct T { int a; };", vec![]),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D694 [字段写成函数]: 这一形要交 gcc 那一句、且只交那一句: {src}"
        );
    }

    // 二本：与 `D691` 的接口 —— 带位宽那一形只交位域那族，不许多交函数那一句
    for (src, want) in [
        ("struct T { int f(void) : 3; };", vec!["bit-field ‘f’ has invalid type"]),
        ("struct T { void f(void) : 3; };", vec!["bit-field ‘f’ has invalid type"]),
        (
            "struct T { int f(void) : 33; };",
            vec![
                "bit-field ‘f’ has invalid type",
                "width of ‘f’ exceeds its type",
            ],
        ),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D694: 类型族那一问先把函数类型换掉 ⇒ 函数那一问拿不到 `FUNCTION_TYPE`: {src}"
        );
    }

    // 三本：块作用域的函数声明合法（两侧同 `rc=0`），归别的臂
    for src in [
        "void g (void);",
        "int main (void) { return 0; }",
        "struct T { int a; };",
    ] {
        assert!(errs(src).is_empty(), "D694: 这一形 gcc 收（过拒 = 真程序被杀）: {src}");
    }

    // 落点那一格：gcc 的 caret 在**声明符那一枚名字**上（实测 `1:17`）⇒ 本站同位
    {
        let (_, diags) = super::parse(b"struct T { void f (void); };", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0042")
            .expect("D694: 那一句要交得出，且带 E0042 那枚码");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 17),
            "D694: 指针落在字段名 `f` 那一格（与 gcc 同位）"
        );
    }

    // 已知残差一格 + 已收一格（按实测钉住、不许读回「界外」）：
    // · `duplicate member ‘f’` 那一问已由 `D711` 站收掉 ⇒ 改钉「已收，不许退回缺句」
    assert_eq!(
        errs("struct T { void f (void); void f (void); };"),
        vec![
            "field ‘f’ declared as a function",
            "field ‘f’ declared as a function",
            "duplicate member ‘f’",
        ],
        "D711: 体末那一遍已接上 ⇒ 两句函数句之后那一句 `duplicate member` 不许退回落产物"
    );
    // · `void` 字段那一问（红线：gcc `rc=1`、本站修前 `rc=0` 且落产物）已由 `D710` 站收掉
    //   ⇒ 改钉「已收，不许退回静默」
    assert_eq!(
        errs("struct T { void f; };"),
        vec!["variable or field ‘f’ declared void".to_string()],
        "D710: void 字段那一问已落地 ⇒ 那一形不许退回「收下并写出 `.o`」"
    );
}

/// `D694` 形状件：一枚记号（按声明符清）、一句措辞、**一处读者**，且读者带着「没有冒号」那一门。
/// 腿 N1 = 让完整性那一问也答函数那一形 ⇒ 一本 `struct S f (void);` 多一句；
/// 腿 N2 = 去掉「没有冒号」那一门 ⇒ 二本三形全多一句；
/// 腿 N3 = 把这一问挪到 `is_func_ptr` 那一支 ⇒ 三本/一本后四形过拒（函数指针字段被杀）。
#[test]
fn d694_field_as_function_has_one_token_one_wording_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let flat = code_only.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(code_only.matches("\"E0042\"").count(), 1, "D694: 那一枚新码只许一处分配");
    assert_eq!(
        code_only.matches("fn field_as_function_msg(").count(),
        1,
        "D694: 那句措辞只许一份抄本"
    );
    assert_eq!(
        code_only
            .matches("field ‘{}’ declared as a function")
            .count(),
        1,
        "D694: 报文文本只许一份抄本"
    );
    // 记号：一处写（声明符圈）、一处清（每枚声明符）、一处读（成员圈）
    assert_eq!(
        code_only
            .matches("self.field_fn_declarator = Some(")
            .count(),
        1,
        "D694: 记号只许一位写者（声明符折成函数那一层）"
    );
    assert_eq!(
        code_only
            .matches("self.field_fn_declarator = None;")
            .count(),
        1,
        "D694: 记号按声明符清一次账（同条例两枚各交一句）"
    );
    assert_eq!(
        code_only.matches("self.field_fn_declarator.take()").count(),
        1,
        "D694: 读者只一枚（取走即清）"
    );
    // 读者带着「没有冒号」那一门：gcc 的那一问排在 check_bitfield_type_and_width 之后
    assert_eq!(
        flat.matches("if bw.is_none() { if let Some((fnm, fsp)) = self.field_fn_declarator.take()")
            .count(),
        1,
        "D694: 那一门必须在读者上 —— 带位宽那一形 gcc 只交位域那一句"
    );
    // 那一问住的圈：在位域块之后、`d685_hit` 之前
    let fn_at = code_only
        .find("self.field_fn_declarator.take()")
        .expect("D694: 读者存在");
    let d685_at = code_only
        .find("let d685_hit = if should_add")
        .expect("D685: 完整性那位读者");
    let bw_at = code_only
        .find("let bw = if self.cur.kind != TokKind::Colon {")
        .expect("D691: 位域那一位读者");
    assert!(
        bw_at < fn_at && fn_at < d685_at,
        "D694: 函数那一问排在位域那一族之后、完整性那一问之前（gcc 的写下顺序）"
    );
}

/// `D710` 行为件：字段（与普通变量）是 **void** 那一问。实测
/// `.work_tmp/st_d710/b/c1.sh`（全列尺 + `rc` + 是否落产物，两棵树各跑一遍）：修前
/// **10 形红线**（gcc `rc=1` 而 dcc `rc=0` 且**写出 `.o`** —— `void` 字段没大小，后续读写全错位）
/// ⇒ 修后 25 SAME / 2 形句面界外（`D712`）/ 1 形界外（数组 void，归 🔴 `D343` 那一族）。
/// 判据三格按实测划：① **限定不算豁免**（`const void` / `volatile void` 同句）；
/// ② **每一枚声明符各一句**（`void v, w;` 两句，指针分别落在两个名字上）；
/// ③ 那一问的门在 gcc 的**豁免条件**上 —— 文件作用域且不带 `static`/`register` 的那一枚
/// **不交这一句**（交的是 `storage size of ‘v’ isn’t known`，另一问 ⇒ `D712`），
/// 而 `static void sv;` / 块里的 `void v;` 与字段同一句。
#[test]
fn d710_void_object_declarator_is_asked_per_declarator() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：字段那一格问得出、限定不算豁免、每一枚声明符各一句
    for (src, want) in [
        ("struct T { void f; };", vec!["variable or field ‘f’ declared void"]),
        ("struct T { void v; int b; };", vec!["variable or field ‘v’ declared void"]),
        ("union U { void v; };", vec!["variable or field ‘v’ declared void"]),
        ("struct T { const void cv; };", vec!["variable or field ‘cv’ declared void"]),
        ("struct T { volatile void vv; };", vec!["variable or field ‘vv’ declared void"]),
        (
            "struct T { void v, w; };",
            vec![
                "variable or field ‘v’ declared void",
                "variable or field ‘w’ declared void",
            ],
        ),
        (
            "struct T { void v; void w; };",
            vec![
                "variable or field ‘v’ declared void",
                "variable or field ‘w’ declared void",
            ],
        ),
        (
            "int main(void){ struct T { void v; }; return 0; }",
            vec!["variable or field ‘v’ declared void"],
        ),
        // 与一枚合法的位域同场：那一句归字段，位域那一句归位域
        ("struct T { void a; int n : 3; };", vec!["variable or field ‘a’ declared void"]),
        // 非字段那一臂：块里与 `static` 那两枚 gcc 交**同一句**
        (
            "int main(void){ void v; return 0; }",
            vec!["variable or field ‘v’ declared void"],
        ),
        ("static void sv;", vec!["variable or field ‘sv’ declared void"]),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D710 [void 对象声明符]: 这一形要交 gcc 那一句、且只交那一句: {src}"
        );
    }

    // 二本：门的外面 —— 位域那一形、什么都不声明那一形、`extern` 那一形都不归这一问问
    for (src, want) in [
        ("struct T { void v : 3; };", vec!["bit-field ‘v’ has invalid type"]),
        (
            "struct T { void v : 33; };",
            vec![
                "bit-field ‘v’ has invalid type",
                "width of ‘v’ exceeds its type",
            ],
        ),
        ("struct T { void; };", vec![]),
        ("struct T { void (*h)(void); };", vec![]),
        ("extern void ev;", vec![]),
        ("int main(void){ extern void v; return 0; }", vec![]),
        ("void vf(void);", vec![]),
        ("struct T { char c; };", vec![]),
    ] {
        assert_eq!(
            errs(src),
            want,
            "D710: 这一形不归那一问问（多一句 = 替 gcc 交它没交的句子）: {src}"
        );
    }

    // 三本（过拒检查）：合法程序一枚不许新拒
    for src in [
        "struct T { int a; char b; };",
        "struct S { struct S *next; };",
        "void *p;",
        "struct T { void *v; };",
        "int main(void){ int x; return x; }",
    ] {
        assert!(errs(src).is_empty(), "D710: 这一形 gcc 收（过拒 = 真程序被杀）: {src}");
    }

    // 落点那一格：gcc 的指针落在**声明符那一枚名字**上（实测 `1:17`，第二枚 `1:20`）
    {
        let (_, diags) = super::parse(b"struct T { void v, w; };", "t.c");
        let cols: Vec<u32> = diags
            .iter()
            .filter(|d| d.code == "E0043")
            .map(|d| d.span.col)
            .collect();
        assert_eq!(cols, vec![17, 20], "D710: 两枚声明符各交一句，指针分别落在自己的名字上");
    }

    // 已知残差一格 + 已收一格（按实测钉住、不许读回「界外」）：
    // · 文件作用域不带存储类那一枚已由 `D712` 站收掉 ⇒ 改钉「已收，不许退回自造那一句」
    assert_eq!(
        errs("void v;"),
        vec!["storage size of ‘v’ isn’t known".to_string()],
        "D712: 豁免那一臂换的是「大小不知」那一问 ⇒ 本站不许再交自造那句"
    );
    // · 数组 void 那一问（红线：gcc `rc=1`、本站 `rc=0` 且落产物）归 🔴 `D343` 那一族
    assert!(
        errs("struct T { void v[2]; };").is_empty(),
        "D343: `declaration of ‘v’ as array of voids` 仍没人问（本站只补了实测形）"
    );
}

/// `D710` 形状件：一句措辞一份抄本、**两位读者共享同一问**（字段圈 + 变量圈），
/// 且变量圈那一臂带着 gcc 的豁免条件。
/// 腿 X1 = 把豁免那一格写反（`d710_exempt` 恒真）⇒ 一本后两形退回自造那一句；
/// 腿 X2 = 字段那一臂不看位宽 ⇒ 二本前两形各多一句；
/// 腿 X3 = 措辞抄成第二份 ⇒ 一份抄本那一格红。
#[test]
fn d710_void_question_has_one_wording_two_readers_and_the_gcc_exemption() {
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
            .matches("variable or field ‘{}’ declared void")
            .count(),
        1,
        "D710: 那句报文只许一份抄本（字段与变量共用同一句 = gcc 的 `variable or field`）"
    );
    assert_eq!(code_only.matches("fn declared_void_msg(").count(), 1, "D710: 措辞只许一座");
    assert_eq!(
        code_only.matches("Self::declared_void_msg(").count(),
        2,
        "D710: 两位读者（字段圈 + 变量圈）共享同一问 ⇒ 只许这两处"
    );
    assert_eq!(
        code_only.matches("\"E0043\"").count(),
        2,
        "D710: 同一枚码、两处读者；第三处就是有人另立了第三位"
    );
    // 字段那一臂的门：没有位宽、有名字、类型是 void
    let field_site = code_only
        .split("if bw.is_none() && !nm.is_empty() && matches!(ty, Type::Void) {")
        .nth(1)
        .expect("D710: 字段那一臂的门必须带着「没有位宽」与「有名字」")
        .split("Self::declared_void_msg(")
        .next()
        .unwrap_or("");
    assert!(field_site.contains("\"E0043\""), "D710: 字段那一臂必须交这一枚码");
    // 变量那一臂：gcc 的豁免条件（文件作用域且非 static/register ⇒ 不交这一句）
    assert_eq!(
        code_only
            .matches("!self.in_function && !(storage.is_static || storage.is_register)")
            .count(),
        1,
        "D710: 豁免那一格只许一处 —— 写反就会替 gcc 交它没交的句子"
    );
    // 序：字段圈里 void 在函数之前（gcc 7975 < 8085）
    let void_at = code_only
        .find("if bw.is_none() && !nm.is_empty() && matches!(ty, Type::Void) {")
        .expect("D710: 字段那一臂");
    let fn_at = code_only
        .find("self.field_fn_declarator.take()")
        .expect("D694: 函数那一臂");
    let d685_at = code_only
        .find("let d685_hit = if should_add")
        .expect("D685: 完整性那位读者");
    assert!(
        void_at < fn_at && fn_at < d685_at,
        "D710: 句序 = void → 函数 → 字段完整性（gcc `grokfield` 的写下顺序）"
    );
}

/// `D685` 形状件：一座判据（不许看尺寸、不许猜名字）、两处措辞（位置决定句子）、
/// 一处读者（问在 `should_add` 之内、位域之外、字段落盘之前）。
/// 钉的实测事：① 分界是「空字段 **+ align 0**」而不是「字段空不空」（GNU 空定义照收）；
/// ② 枚举那一侧借 `enum_defs` 有没有它当分界（`enum E;` 那一臂不写表）；
/// ③ 探针只钻 `Array`/`Ptr` 两层（指针永远完整）；④ 一枚新码只许一处分配。
#[test]
fn d685_field_completeness_has_one_seat_two_wordings_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let slice_fn = |head: &str| -> String {
        let start = code
            .find(head)
            .unwrap_or_else(|| panic!("D685: 找不到 `{head}`"));
        let rest = &code[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };
    // 一座：那句「这一枚类型自己是不是没定义的 tag」只许有一份判据
    assert_eq!(code.matches("fn incomplete_tag_type(").count(), 1, "D685: 完整性判据只许有一座");
    // 改钉留痕（🔴 `D1005` 收口那一轮）：本座又多一枚读者 ⇒ 七枚改八枚。
    // `d1005_ask_return` 拿同一座判「值是不是不完整 tag 对象」（宿主视作 `error_mark_node`
    // ⇒ 不再问类别转换，实测 `.work_tmp/st_d1005/y_host_*.jsonl` 的 `Y12` 四档只一句），
    // 判据仍只有一座，没有另立第二户。
    // 改钉留痕（赋值的 `ic_assign`/`ic_init` 收口那一轮）：`d1005_ask_assign` 同样先问
    // 「源对象是不是不完整 tag」再走类别转换（声明处已交 «storage size … isn't known»，
    // 这里不再叠一句）⇒ 读者 10 推到 11。
    assert_eq!(
            code.matches("self.incomplete_tag_type(").count(),
            11,
            "D685: 字段那一格 + 元素探针的第一层 + `D692` 那座读者与其末列回问 \
             + 🔴 `D861` 的判据座与 `sizeof` 元素臂 + 🔴 `D880` 的形参那一臂\
             （判据仍只有一座；本站把读者从 6 推到 7，实测 `.work_tmp/st_d880/post2_gnu23.log`\
             五十五形里十七形由这一座收成硬拒）+ 🔴 `D1005` 的 `ic_return` 让位那一臂\
             + 🔴 `D872` 的两枚读者（`parse_unary` 解指臂、`parse_postfix_suffix` 下标臂，\
             各 `self.incomplete_tag_type(&inner.base)` 问指针基类是不是不完整 tag ⇒ 由 8 推到 10）"
        );
    let seat = slice_fn("fn incomplete_tag_type(");
    assert_eq!(
        seat.matches("fields.is_empty() && *align == 0").count(),
        1,
        "D685: 分界是「空字段 + align 0」（GNU 空定义是完整的，只看字段空不空就过收）"
    );
    assert_eq!(
        seat.matches("self.enum_defs.contains_key(").count(),
        1,
        "D685: 枚举那一侧借那张表当分界，不留第二份旗"
    );
    for absent in [".size()", "Named", "align_of", "layout"] {
        assert!(!seat.contains(absent), "D685: 那座不许看尺寸、也不许猜没折出来的名字: {absent}");
    }
    // 元素探针：只钻两层的递归只住这一处
    assert_eq!(
        code.matches("fn incomplete_array_element(").count(),
        1,
        "D685: 那一圈钻层只许有一份"
    );
    assert_eq!(
        code.matches(".incomplete_array_element(").count(),
        6,
        "D685: 两处自钻（Array 的下一层、Ptr 的下一层）+ 字段那位读者 + `D692` 那座读者 \\
             + 🔴 `D880` 站的形参两臂（退化前后各一枚，钻层不加）"
    );
    let probe = slice_fn("fn incomplete_array_element(");
    assert_eq!(
        probe.matches("Type::Array(").count() + probe.matches("Type::Ptr(").count(),
        2,
        "D685: 只许钻 `Array` 与 `Ptr`（再钻就钻进函数/结构那一侧的别的问了）"
    );
    // 两处措辞：位置决定句子，各自一份抄本
    assert_eq!(
        code.matches("fn incomplete_field_msg(").count(),
        1,
        "D685: 字段那一句只许一份措辞"
    );
    assert_eq!(
        code.matches("fn incomplete_element_msg(").count(),
        1,
        "D685: 数组元素那一句只许一份措辞"
    );
    assert_eq!(code.matches("Self::incomplete_field_msg(").count(), 1);
    assert_eq!(code.matches("Self::incomplete_element_msg(").count(), 1);
    let wording = code
        .split("fn incomplete_field_msg(name: &str) -> String {")
        .nth(1)
        .unwrap_or("")
        .split("/// D685 数组元素那一句")
        .next()
        .unwrap_or("");
    assert!(wording.contains("field ‘{}’ has incomplete type"), "D685: 字段那句要逐字同 gcc");
    // 一句报文不许有第二份抄本（注释先剔掉再数，同 `D679` 那一课）
    let code_only = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for sent in [
        "field ‘{}’ has incomplete type",
        "array type has incomplete element type ‘{}’",
    ] {
        assert_eq!(code_only.matches(sent).count(), 1, "D685: 一句报文只许一份抄本: {sent}");
    }
    // 一枚新码、一处读者，且读者钉在「落盘之前、位域之外」
    assert_eq!(code.matches("\"E0037\"").count(), 1, "D685: 那一枚新码只许一处分配");
    let reader = code
        .split("let d685_hit = if should_add && (bw.is_none() || matches!(ty, Type::Enum(..))) {")
        .nth(1);
    assert!(
        reader.is_some(),
        "D685: 读者那一格必须问在 `should_add` 之内、位域之外（两处实测各挡一族）"
    );
    assert_eq!(
        code.matches("let member_sp = self.cur.span.clone();")
            .count(),
        1,
        "D685: 报文落点只取一次（声明符消费掉之后再拿就指到下一个成员）"
    );
    assert_eq!(
        code.matches("Diagnostic::err(code, msg, d709_sp.clone())")
            .count(),
        1,
        "D685: 那一枚 span 必须真被读者用上（`D709` 起：落点 = 本枚声明符的名字）"
    );
    assert_eq!(
        code.matches(".unwrap_or_else(|| member_sp.clone())")
            .count(),
        1,
        "D709: 整条例起点只剩**保底**那一格（无名声明符），不许再当主落点"
    );
}

/// `D690` 行为件：一句判据（「`{` 之后紧跟的是不是 `}`」）、一句措辞、一位读者，逐形按
/// `.work_tmp/st_d690/b/c1.sh`+`c2.sh`+`c3.sh` 的实测要求「首错码 = `E0038` 且文本逐字同 gcc」。
/// 四件实测事各钉一格：
/// ① **匿名那一枚同样问**（`enum {};` 也撞）⇒ 座里不许有 `!nm.is_empty()`；
/// ② **`enum E { , };` 那一形归另一问**（gcc 交 `expected identifier before ‘,’ token`）
///    ⇒ 分界是「`{` 之后紧跟 `}`」而不是「折出来的列表为空」；
/// ③ **写在类体/块里/形参位都照问**（同一句，四档方言同句，`-fpermissive` 不降级）；
/// ④ **定义一枚问一句**：`enum E {}; enum F {};` 两句、三枚三句。
/// 已知残差一面（钉在下面 N2 那一格）：gcc 在**同一枚类体**里先错之后不再交句
/// （实测 `struct S { enum A {}; float f : 3; };` 只交 `empty enum is invalid` 一句、
/// 连位域那一问都不答 ⇒ 那是恢复策略）；本站按语义逐枚问 ⇒ 那一形交两句，登记在 `D697`。
#[test]
fn d690_empty_enum_is_rejected_at_the_closing_brace() {
    let first_err = |src: &str| -> Option<(String, String)> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
    };
    // 一本：定义那一档（tag/声明符/存储级/匿名/块里/类体里各一枚）
    for src in [
        "enum E {};",
        "int f (void) { enum E {}; return 0; }",
        "enum {};",
        "enum {} e;",
        "typedef enum T {};",
        "static enum E {};",
        "enum E {} a, b;",
        "struct S { enum E {}; };",
        "union U { enum E {}; };",
        "void f (enum E {} x);",
        "enum E; enum E {};",
        "enum E { /*c*/ };",
        "enum E { } ;",
    ] {
        assert_eq!(
            first_err(src),
            Some(("E0038".to_string(), "empty enum is invalid".to_string())),
            "D690: 这一形要响亮拒且首句逐字同 gcc: {src}"
        );
    }
    // 落点那一格：gcc 的指针在定义体的 `}` 上（`enum E {};` ⇒ 第 9 列）
    {
        let (_, diags) = super::parse(b"enum E {};", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0038")
            .expect("D690: 那一枚报文要交得出");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 9),
            "D690: 指针要落在 RBrace 那一枚，不是 LBrace 也不是 `enum` 那一枚"
        );
    }
    // 二本：`{ , }` 那一族归另一问 ⇒ 本站不许抢答
    for src in ["enum E { , };", "enum E { A, , };", "enum E { , } x;"] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0038"),
            "D690: 那一形撞的是「枚举数列表的语法」那一问，不许由本站答: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
    // 三本：控制（一枚都不许多拒 —— 有数、尾逗号、C23 无花括号、struct/union 空定义）
    for src in [
        "enum E { A };",
        "enum { A } x;",
        "enum E { A, };",
        "enum E { A = 1 }; typedef enum E ET; ET y;",
        "struct S {};",
        "union U {};",
        "struct S {}; union U {}; enum E { A };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0038"),
            "D690: 这一形那座答「不空」（过收的反面 = 过拒）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
    // 四本：定义一枚问一句（`c3.sh` 的 N1/N3/N4 全列尺）
    for (src, want) in [
        ("enum E {}; enum F {};", 2usize),
        ("enum E {} a, b; enum F {} c;", 2),
        ("enum E {}; enum F {}; enum G {};", 3),
        ("struct S { enum A {}; }; struct T { enum B {}; };", 2),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let n = diags.iter().filter(|d| d.code == "E0038").count();
        assert_eq!(n, want, "D690: 每一枚定义各问一次，不许合并: {src}");
    }
    // 残差那一格按实测钉住（本站两句 vs gcc 一句，差在恢复策略 ⇒ `D697`）
    {
        let (_, diags) = super::parse(b"struct S { enum A {}; enum B {}; };", "t.c");
        assert_eq!(
            diags.iter().filter(|d| d.code == "E0038").count(),
            2,
            "D690: 同一枚类体里两枚定义本站各问一句（gcc 先错之后不再交句，见 D697）"
        );
    }
}

/// `D690` 形状件：一座一句一读者。钉的实测事：① 座的分界是「`{` 之后紧跟 `}`」，
/// 不许看折出来的列表；② 座不看 tag、不读方言旗、不看写在哪位；③ 一枚新码只许一处分配。
#[test]
fn d690_empty_enum_has_one_seat_one_wording_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let slice_fn = |head: &str| -> String {
        let start = code_only
            .find(head)
            .unwrap_or_else(|| panic!("D690: 找不到 `{head}`"));
        let rest = &code_only[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert_eq!(
        code_only.matches("fn enum_body_is_empty(").count(),
        1,
        "D690: 「这一枚定义体空不空」只许有一座"
    );
    assert_eq!(
        code_only.matches("self.enum_body_is_empty()").count(),
        1,
        "D690: 读者只一枚（定义体那一处）"
    );
    let seat = slice_fn("fn enum_body_is_empty(");
    assert_eq!(
        seat.matches("self.cur.kind == TokKind::RBrace").count(),
        1,
        "D690: 分界是「LBrace 之后紧跟 RBrace」"
    );
    for absent in [
        "parse_enum_body",
        "vals",
        "nm.is_empty",
        "self.opts",
        "is_c23",
    ] {
        assert!(
            !seat.contains(absent),
            "D690: 那座不许看折出来的列表、不许看 tag、不许读方言旗: {absent}"
        );
    }
    assert_eq!(code_only.matches("fn empty_enum_msg(").count(), 1, "D690: 那一句只许住一处");
    assert_eq!(
        code_only.matches("\"empty enum is invalid\"").count(),
        1,
        "D690: gcc 那句只有一份抄本"
    );
    assert_eq!(code_only.matches("\"E0038\"").count(), 1, "D690: 一枚新码只许一处分配");
    // 读者的顺序：问与落点都在 `parse_enum_body` 之前、`expect (RBrace)` 之前
    let reader = code_only
        .split("let d690_empty = self.enum_body_is_empty();")
        .nth(1)
        .expect("D690: 读者那一格要在 `parse_enum_body` 之前问")
        .split("let vals: Vec<(String, i64)>")
        .next()
        .unwrap_or("")
        .to_string();
    assert!(
        reader.contains("let vs = self.parse_enum_body();")
            && reader.contains("self.expect(TokKind::RBrace"),
        "D690: 读者必须夹在「LBrace 已吃掉」与「RBrace 被 expect 吃掉」之间"
    );
    assert!(
        reader
            .find("let d690_sp = self.cur.span.clone();")
            .is_some_and(|at| {
                reader
                    .find("self.expect(TokKind::RBrace")
                    .is_none_or(|e| at < e)
            }),
        "D690: 落点要在 expect 吃掉 RBrace 之前拿（之后 self.cur 已是分号或属性）"
    );
    assert_eq!(
        code_only
            .matches("let d690_empty = self.enum_body_is_empty();")
            .count(),
        1,
        "D690: 只许问一次"
    );
}

/// `D693` 行为件：一句判据（「这一枚字段是不是写下的柔性数组」）、一句措辞、一位读者，逐形按
/// `.work_tmp/st_d693/b/c1.sh`+`c2.sh` 的实测要求「首错码 = `E0039` 且文本逐字同 gcc」。
/// 四件实测事各钉一格：
/// ① 分界是「AST 的零长数组 **且** 这一枚声明符写下过空括号」—— GNU 的 `[0]` 与 `typedef int Z[0]`
///    都收（`c1` 的 B5/B6 与 `book_next_gcc` 那一形），只看 AST 就把它们过拒；
/// ② **union 不问**（同层字段全在偏移 0，实测 B3/B4 两侧同收）；
/// ③ 「后面的字段」要真**声明了东西**（光一枚 tag 那一枚成员不算，实测 B7 只交 warning）；
/// ④ 交完就撤账：`int a[]; int b[];` 一句、`int a[]; int y; int b[]; int z;` 两句（实测 `c2` 的 N2/N3）。
/// 已知残差一格（钉在下面）：柔性经 typedef 折过来时（`typedef int ARR[]; struct T { ARR x; int y; };`）
/// gcc 拒而本站不收 —— 根因是 `[]` 与 `[0]` 在 `ArraySize` 里同形，界外新登 `D699`。
#[test]
fn d693_flexible_array_member_must_be_the_last_struct_field() {
    let msg = "flexible array member not at end of struct";
    let first_err = |src: &str| -> Option<(String, String)> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .find(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
    };
    // 一本：柔性之后同层还有声明了东西的成员（后面那一枚的写法各量一枚）
    for src in [
        "struct T { int x[]; int y; };",
        "struct T { int n; int x[]; int y; };",
        "struct T { int x[]; int :3; };",
        "struct T { int x[]; int b : 3; };",
        "struct T { int x[]; struct { int a; } ; };",
        "struct T { int x[]; union U { int a; } u; };",
        "struct T { int x[]; int y[3]; };",
        "struct T { int x[]; int (*fn)(void); };",
        "struct T { const int x[]; int y; };",
        "struct T { int x[]; int y; } __attribute__((packed));",
        "struct T { int x[], y; };",
        "struct T { int x[][3]; int y; };",
        "struct T { struct S *x[]; int y; };",
        "struct T { int x[]; _Static_assert(1, \"m\"); int y; };",
        "struct T { char *p; int x[]; int y; };",
        "struct T { int n; struct item { int a; } arr[]; int y; };",
    ] {
        assert_eq!(
            first_err(src),
            Some(("E0039".to_string(), msg.to_string())),
            "D693: 这一形要响亮拒且首句逐字同 gcc: {src}"
        );
    }
    // 落点那一格：指针落在**柔性那一枚的声明符**上，不是后面那枚字段
    {
        let (_, diags) = super::parse(b"struct T { int x[]; int y; };", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0039")
            .expect("D693: 那一枚报文要交得出");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 16),
            "D693: 指针要落在柔性那一枚的名字上（16 是 x），不是后面那枚字段"
        );
    }
    // 二本：该收的一半（末位柔性、只含柔性、union、写下的零长数组、光 tag 那一枚成员）
    for src in [
        "struct T { int x[]; };",
        "struct T { int n; int x[]; };",
        "union U { int x[]; int y; };",
        "union U { int y; int x[]; };",
        "struct T { int x[0]; int y; };",
        "struct T { int n; int x[0]; int y; };",
        "struct T { int x[]; struct S; };",
        "struct T { int x[]; }; struct T t;",
        "struct Out { struct In { int n; int x[]; } in; int y; };",
        "typedef int ARR[]; struct T { int n; ARR x; };",
        "struct T { int x[]; _Static_assert(1, \"m\"); };",
        "struct T { int n; int a[]; };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0039"),
            "D693: 这一形那座答「不归我问」（过拒 = 合法程序被杀）: {src} -> {:?}",
            diags
                .iter()
                .map(|d| (d.code, d.msg.clone()))
                .collect::<Vec<_>>()
        );
    }
    // 残差那一格按实测钉住（界外 D699：flexible 经 typedef 折过来时 AST 里已看不出写下的形状）
    {
        let (_, diags) = super::parse(b"typedef int ARR[]; struct T { ARR x; int y; };", "t.c");
        assert!(
            !diags.iter().any(|d| d.code == "E0039"),
            "D693: 已知残差 —— 那一形 gcc 拒而本站不收，界外 D699 认领（不许悄悄改掉这一格）"
        );
    }
    // 三本：交完就撤账（`c2.sh` 的 N2/N3 全列尺）
    for (src, want) in [
        ("struct T { int a[]; int y; };", 1usize),
        ("struct T { int a[]; int b[]; };", 1),
        ("struct T { int a[]; int b[]; int c[]; };", 2),
        ("struct T { int a[]; int y; int b[]; int z; };", 2),
        ("struct T { int a[]; int y; int z; };", 1),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let n = diags.iter().filter(|d| d.code == "E0039").count();
        assert_eq!(n, want, "D693: 悬着的那一枚交完就撤账，按写下顺序: {src}");
    }
}

/// `D693` 形状件：一座（两枚腿都在）、一句、一位读者、一枚新码只许一处分配。
/// 钉的实测事：① 座必须**同时**看 AST 与写下的形状（只看一枚就退成过拒或漏问）；
/// ② 数组后缀在两处构造（`parse_array_suffix` 与字段那一圈自建的），记号两处都要落；
/// ③ union 那一枚门在读者上；④ 悬着的那一枚用 `take()` 撤账；
/// ⑤ 当年按错误前提留的那圈空转（`count_named_fields`）必须真被撤掉。
#[test]
fn d693_flexible_array_has_one_seat_one_wording_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let slice_fn = |head: &str| -> String {
        let start = code_only
            .find(head)
            .unwrap_or_else(|| panic!("D693: 找不到 `{head}`"));
        let rest = &code_only[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert_eq!(
        code_only.matches("fn flexible_array_field(").count(),
        1,
        "D693: 「这一枚字段是不是柔性数组」只许有一座"
    );
    assert_eq!(
        code_only.matches("self.flexible_array_field(").count(),
        1,
        "D693: 读者只一枚（字段落盘那一圈）"
    );
    let seat = slice_fn("fn flexible_array_field(");
    assert_eq!(
        seat.matches("self.array_suffix_written_unsized").count(),
        1,
        "D693: 座要看写下的那一枚形状"
    );
    assert_eq!(
        seat.matches("is_zero_sized_array(ty)").count(),
        1,
        "D693: 座也要看 AST 的那一枚形状"
    );
    for absent in ["Unsized", ".size()", "layout", "self.opts"] {
        assert!(!seat.contains(absent), "D693: 那座不许改 AST 建模、不许读方言旗: {absent}");
    }
    // 记号：数组后缀那几圈各落一枚，声明符起点清一次账
    assert_eq!(
            code_only.matches("self.array_suffix_written_unsized = true;").count(),
            3,
            "D693: 从前只有两圈记号（`parse_array_suffix` 与字段那一圈）⇒ 🔴 `D861` 站量到\
            **变量/typedef 那十几圈从来没记过**（实测 `extern int arr[]` 再取 `sizeof arr`：\
            gcc `rc=1` 不落产物、本站 `rc=0` 落产物）⇒ 记号收进 `d861_written_unsized_size()` 一枚，\
            字段那一圈与 `parse_array_suffix` 各保留自己那一枚"
        );
    assert_eq!(
        code_only
            .matches("self.array_suffix_written_unsized = false;")
            .count(),
        1,
        "D693: 每一枚声明符从零起记（同一说明符带两枚名字时不许串账）"
    );
    // union 那一枚门在读者上，不在座里
    assert_eq!(
        code_only
            .matches("!in_union && self.flexible_array_field(")
            .count(),
        1,
        "D693: union 不问那一格是读者的门"
    );
    assert_eq!(
        code_only
            .matches("fn parse_fields(&mut self, in_union: bool)")
            .count(),
        1,
        "D693: 类体那一圈要拿得到 struct/union 那一格"
    );
    assert_eq!(
        code_only.matches("d693_pending.take()").count(),
        1,
        "D693: 交完就撤账那一格只住一处"
    );
    assert_eq!(
        code_only.matches("fn flexible_not_at_end_msg(").count(),
        1,
        "D693: 那一句只许住一处"
    );
    assert_eq!(
        code_only
            .matches("\"flexible array member not at end of struct\"")
            .count(),
        1,
        "D693: gcc 那句只有一份抄本"
    );
    assert_eq!(code_only.matches("\"E0039\"").count(), 1, "D693: 一枚新码只许一处分配");
    assert!(
        !code_only.contains("count_named_fields"),
        "D693: 当年按「GCC 扩展允许 ⇒ 静默接受」留的那圈空转必须真撤掉（前提实测不成立）"
    );
    // 读者要问在 `should_add` 之内（光 tag 那一枚成员不声明东西 ⇒ 不算后面的字段）
    let reader = code_only
        .split("let d693_flex = !in_union && self.flexible_array_field(&ty);")
        .nth(1)
        .expect("D693: 读者那一格要在字段落盘那一圈");
    let reader = reader.split("if d693_flex {").next().unwrap_or(reader);
    assert!(
        reader.contains("if should_add {")
            && reader.contains("if let Some(fsp) = d693_pending.take()"),
        "D693: 交句要问在 should_add 之内 —— 纯前向声明那一枚成员不声明东西"
    );
}
