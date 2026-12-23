#[test]
fn d936_the_roster_faces_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "int v = 1; int f(void){ int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 42u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("void f(void){ static int v = 1; } int v = 2;", vec![]),
        ("void f(void){ static int v = 1; } static int v = 2;", vec![]),
        (
            "int v = 1; int f(void){ int v = 2; return v; } int g(void){ return v; }",
            vec![],
        ),
        ("int f(void){ int v = 1; } int v = 2;", vec![]),
        (
            "int v = 1; int f(void){ extern int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 45u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; int f(void){ int A = 1; } enum E { A };", vec![]),
        ("int v; int f(void){ int v; } int f2(void){ long v; } int v;", vec![]),
        (
            "int v = 1; int f(void){ int v = 2; } int g(void){ int v = 3; } int v = 4;",
            vec![
                ("error".to_string(), 1u32, 68u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v; int f(void){ int v = 1; } int v = 2;", vec![]),
        (
            "static int v = 1; int f(void){ static int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 56u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    12u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "typedef int T; int f(void){ typedef int T; } typedef long T;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    59u32,
                    "conflicting types for ‘T’; have ‘long int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "int v[2]; int f(void){ int v; } int v[3];",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    37u32,
                    "conflicting types for ‘v’; have ‘int[3]’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘v’ with type ‘int[2]’".to_string(),
                ),
            ],
        ),
        (
            "int v = 1; void f(void){ int v; } void g(void){ int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 62u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int f(void); int h(void){ int f(void); } int f(void) {}", vec![]),
        ("int v; int f(void){ int v = 1; }", vec![]),
        (
            "static int v = 1; int f(void){ int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 49u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    12u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v = 1; int f(void){ int v = 2; } int v;", vec![]),
        ("void f(void){ int v = 1; } void f2(void){ int v = 2; } int v = 3;", vec![]),
        (
            "int v = 1; int f(void){ char v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 39u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v[2]; int f(void){ int v[3]; } int v[2];", vec![]),
        (
            "int v = 1; int f(void){ int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 38u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "int f(void){ int v = 1; { int v = 2; } int v = 3; }",
            vec![
                ("error".to_string(), 1u32, 44u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    18u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int f(void){ int v = 1; { int v = 2; } }", vec![]),
        (
            "const int v = 1; int f(void){ const int v = 2; } int v = 3;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    54u32,
                    "conflicting type qualifiers for ‘v’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    11u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v = 1; int f(void){ int v = 2; } extern int v;", vec![]),
        (
            "int v = 1; int f(void){ static int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 49u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "typedef int T; int f(void){ typedef long T; } typedef short T;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    61u32,
                    "conflicting types for ‘T’; have ‘short int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        ("int f(void){ int v = 1; } int g(void){ int v = 2; } int v = 3;", vec![]),
    ] {
        assert_eq!(read(src), want, "D936 [gnu23]: {src}");
    }
}

#[test]
fn d936_the_roster_faces_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "int v = 1; int f(void){ int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 42u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("void f(void){ static int v = 1; } int v = 2;", vec![]),
        ("void f(void){ static int v = 1; } static int v = 2;", vec![]),
        (
            "int v = 1; int f(void){ int v = 2; return v; } int g(void){ return v; }",
            vec![],
        ),
        ("int f(void){ int v = 1; } int v = 2;", vec![]),
        (
            "int v = 1; int f(void){ extern int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 45u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; int f(void){ int A = 1; } enum E { A };",
            vec![
                ("error".to_string(), 1u32, 46u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 50u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("int v; int f(void){ int v; } int f2(void){ long v; } int v;", vec![]),
        (
            "int v = 1; int f(void){ int v = 2; } int g(void){ int v = 3; } int v = 4;",
            vec![
                ("error".to_string(), 1u32, 68u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v; int f(void){ int v = 1; } int v = 2;", vec![]),
        (
            "static int v = 1; int f(void){ static int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 56u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    12u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "typedef int T; int f(void){ typedef int T; } typedef long T;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    59u32,
                    "conflicting types for ‘T’; have ‘long int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "int v[2]; int f(void){ int v; } int v[3];",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    37u32,
                    "conflicting types for ‘v’; have ‘int[3]’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘v’ with type ‘int[2]’".to_string(),
                ),
            ],
        ),
        (
            "int v = 1; void f(void){ int v; } void g(void){ int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 62u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int f(void); int h(void){ int f(void); } int f(void) {}", vec![]),
        ("int v; int f(void){ int v = 1; }", vec![]),
        (
            "static int v = 1; int f(void){ int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 49u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    12u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v = 1; int f(void){ int v = 2; } int v;", vec![]),
        ("void f(void){ int v = 1; } void f2(void){ int v = 2; } int v = 3;", vec![]),
        (
            "int v = 1; int f(void){ char v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 39u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v[2]; int f(void){ int v[3]; } int v[2];", vec![]),
        (
            "int v = 1; int f(void){ int v; } int v = 2;",
            vec![
                ("error".to_string(), 1u32, 38u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "int f(void){ int v = 1; { int v = 2; } int v = 3; }",
            vec![
                ("error".to_string(), 1u32, 44u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    18u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int f(void){ int v = 1; { int v = 2; } }", vec![]),
        (
            "const int v = 1; int f(void){ const int v = 2; } int v = 3;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    54u32,
                    "conflicting type qualifiers for ‘v’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    11u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("int v = 1; int f(void){ int v = 2; } extern int v;", vec![]),
        (
            "int v = 1; int f(void){ static int v = 2; } int v = 3;",
            vec![
                ("error".to_string(), 1u32, 49u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "typedef int T; int f(void){ typedef long T; } typedef short T;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    61u32,
                    "conflicting types for ‘T’; have ‘short int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘T’ with type ‘T’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        ("int f(void){ int v = 1; } int g(void){ int v = 2; } int v = 3;", vec![]),
    ] {
        assert_eq!(read(src), want, "D936 [gnu89]: {src}");
    }
}

#[test]
fn d936_two_helpers_one_copy_of_the_scope_test() {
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
        ("fn d936_pick<", 1),
        ("fn d936_push<", 1),
        ("fn d936_is_new_entity(", 1),
        ("fn d936_scope_is_file(", 1),
        ("s.starts_with(\"false|\")", 1),
        ("HashMap<String, Vec<(D895Kind, Span, String, bool, String, Type)>>", 2),
        ("HashMap<String, Vec<(crate::ast::QualifierFlags, String)>>", 2),
        ("HashMap<String, Vec<(bool, bool, String, Span)>>", 1),
        ("Self::d936_is_new_entity(kind, &scope, is_definition)", 5),
        ("roster.entry(name.to_string()).or_default().push(entry)", 0),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D936 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d937_the_storage_class_after_the_type_faces_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("void typedef g;", vec![]),
        ("char typedef *q;", vec![]),
        ("void typedef g, h;", vec![]),
        ("enum E typedef g;", vec![]),
        ("int typedef f(void);", vec![]),
        ("long typedef long u;", vec![]),
        ("int f(void){ void g(void); } void typedef g;", vec![]),
        ("typedef void g;", vec![]),
        ("void typedef *p;", vec![]),
        ("int typedef g;", vec![]),
        ("unsigned typedef g;", vec![]),
        ("const typedef int g;", vec![]),
        ("struct S typedef g;", vec![]),
        ("int static x;", vec![]),
        ("struct S { int a; } typedef S;", vec![]),
        ("unsigned int typedef u;", vec![]),
        ("int typedef f(void);", vec![]),
        ("void typedef f2(void);", vec![]),
        ("_Bool typedef b;", vec![]),
        ("double typedef d;", vec![]),
        ("int extern x;", vec![]),
        (
            "int register x;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "register name not specified for ‘x’".to_string(),
            )],
        ),
        (
            "int auto x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("int typedef x;", vec![]),
        ("int _Thread_local x;", vec![]),
        ("int const x;", vec![]),
        ("volatile int const x;", vec![]),
        ("int const volatile x;", vec![]),
        ("void typedef g;", vec![]),
        ("int typedef x;", vec![]),
        ("int _Thread_local x2;", vec![]),
        (
            "int auto x3;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x3’ specifies ‘auto’".to_string(),
            )],
        ),
        ("struct S { int a; } typedef S2;", vec![]),
        ("int typedef g; g x;", vec![]),
        (
            "int auto x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("char typedef *q; char c; q p = &c;", vec![]),
        (
            "enum E typedef g; g e;",
            vec![("error".to_string(), 1u32, 21u32, "storage size of ‘e’ isn’t known".to_string())],
        ),
        ("int typedef g;", vec![]),
        ("long typedef long u; u v;", vec![]),
        ("double typedef d; d arr[2];", vec![]),
        (
            "int typedef g; int y = g;",
            vec![("error".to_string(), 1u32, 24u32, "expected expression before ‘g’".to_string())],
        ),
        ("int typedef g; g x = 1; int s = sizeof(g);", vec![]),
        ("void typedef g; g *p;", vec![]),
        ("struct S { int a; } typedef S; S s; int t = sizeof(s.a);", vec![]),
        ("int typedef f(void); f *p;", vec![]),
        (
            "int typedef x; int x;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    20u32,
                    "‘x’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘x’ with type ‘x’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "void typedef g, h; g a; h b;",
            vec![
                ("error".to_string(), 1u32, 22u32, "storage size of ‘a’ isn’t known".to_string()),
                ("error".to_string(), 1u32, 27u32, "storage size of ‘b’ isn’t known".to_string()),
            ],
        ),
        ("unsigned typedef u; u v = 1;", vec![]),
        (
            "typedef int T; T _Thread_local f(void);",
            vec![(
                "error".to_string(),
                1u32,
                32u32,
                "invalid storage class for function ‘f’".to_string(),
            )],
        ),
        (
            "int _Thread_local g(void);",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "invalid storage class for function ‘g’".to_string(),
            )],
        ),
        ("int static h(void);", vec![]),
        ("int extern i(void);", vec![]),
        (
            "int register j(void);",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "invalid storage class for function ‘j’".to_string(),
            )],
        ),
        ("typedef int T; T static k(void);", vec![]),
    ] {
        assert_eq!(read(src), want, "D937 [gnu23]: {src}");
    }
}

#[test]
fn d937_the_storage_class_after_the_type_faces_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("void typedef g;", vec![]),
        ("char typedef *q;", vec![]),
        ("void typedef g, h;", vec![]),
        ("enum E typedef g;", vec![]),
        ("int typedef f(void);", vec![]),
        ("long typedef long u;", vec![]),
        ("int f(void){ void g(void); } void typedef g;", vec![]),
        ("typedef void g;", vec![]),
        ("void typedef *p;", vec![]),
        ("int typedef g;", vec![]),
        ("unsigned typedef g;", vec![]),
        ("const typedef int g;", vec![]),
        ("struct S typedef g;", vec![]),
        ("int static x;", vec![]),
        ("struct S { int a; } typedef S;", vec![]),
        ("unsigned int typedef u;", vec![]),
        ("int typedef f(void);", vec![]),
        ("void typedef f2(void);", vec![]),
        ("_Bool typedef b;", vec![]),
        ("double typedef d;", vec![]),
        ("int extern x;", vec![]),
        (
            "int register x;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "register name not specified for ‘x’".to_string(),
            )],
        ),
        (
            "int auto x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("int typedef x;", vec![]),
        ("int _Thread_local x;", vec![]),
        ("int const x;", vec![]),
        ("volatile int const x;", vec![]),
        ("int const volatile x;", vec![]),
        ("void typedef g;", vec![]),
        ("int typedef x;", vec![]),
        ("int _Thread_local x2;", vec![]),
        (
            "int auto x3;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x3’ specifies ‘auto’".to_string(),
            )],
        ),
        ("struct S { int a; } typedef S2;", vec![]),
        ("int typedef g; g x;", vec![]),
        (
            "int auto x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("char typedef *q; char c; q p = &c;", vec![]),
        (
            "enum E typedef g; g e;",
            vec![("error".to_string(), 1u32, 21u32, "storage size of ‘e’ isn’t known".to_string())],
        ),
        ("int typedef g;", vec![]),
        ("long typedef long u; u v;", vec![]),
        ("double typedef d; d arr[2];", vec![]),
        (
            "int typedef g; int y = g;",
            vec![("error".to_string(), 1u32, 24u32, "expected expression before ‘g’".to_string())],
        ),
        ("int typedef g; g x = 1; int s = sizeof(g);", vec![]),
        ("void typedef g; g *p;", vec![]),
        ("struct S { int a; } typedef S; S s; int t = sizeof(s.a);", vec![]),
        ("int typedef f(void); f *p;", vec![]),
        (
            "int typedef x; int x;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    20u32,
                    "‘x’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘x’ with type ‘x’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "void typedef g, h; g a; h b;",
            vec![
                ("error".to_string(), 1u32, 22u32, "storage size of ‘a’ isn’t known".to_string()),
                ("error".to_string(), 1u32, 27u32, "storage size of ‘b’ isn’t known".to_string()),
            ],
        ),
        ("unsigned typedef u; u v = 1;", vec![]),
        (
            "typedef int T; T _Thread_local f(void);",
            vec![(
                "error".to_string(),
                1u32,
                32u32,
                "invalid storage class for function ‘f’".to_string(),
            )],
        ),
        (
            "int _Thread_local g(void);",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "invalid storage class for function ‘g’".to_string(),
            )],
        ),
        ("int static h(void);", vec![]),
        ("int extern i(void);", vec![]),
        (
            "int register j(void);",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "invalid storage class for function ‘j’".to_string(),
            )],
        ),
        ("typedef int T; T static k(void);", vec![]),
    ] {
        assert_eq!(read(src), want, "D937 [gnu89]: {src}");
    }
}

#[test]
fn d937_one_reader_one_funnel() {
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
        ("fn d937_take_scspec_after_type(", 1),
        ("self.d937_take_scspec_after_type()", 4),
        ("fn d937_take_typedefs(", 1),
        ("self.d937_take_typedefs(ds, storage.is_typedef, storage.scspec_in_error)", 2),
        ("is_typedef: bool,", 2),
        ("is_typedef = true", 2),
        ("storage.is_typedef", 5),
        ("self.decl_storage.tls_named_thread = ", 1),
        ("self.d712_storage_pending.retain(|(n, _)| **n != *name.name);", 1),
        ("self.d692_storage_pending.retain(", 1),
        ("if !self.decl_auto_type {", 1),
        ("storage.tls_named_thread = true;", 0),
        ("self.decl_storage = storage;", 0),
    ] {
        assert_eq!(
            count_source_tokens(&code_only, seat),
            want,
            "D937 的形状: {seat} 应当是 {want} 处"
        );
    }
}

#[test]
fn d941_the_qualifier_between_the_type_and_the_storage_class_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("void const typedef g;", vec![]),
        ("void const *p;", vec![]),
        (
            "void const v;",
            vec![("error".to_string(), 1u32, 12u32, "storage size of ‘v’ isn’t known".to_string())],
        ),
        ("_Bool const v2;", vec![]),
        ("int const typedef g; g x;", vec![]),
        ("typedef const void g;", vec![]),
        ("void volatile typedef g;", vec![]),
        (
            "void const static x;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "variable or field ‘x’ declared void".to_string(),
            )],
        ),
        ("void const extern x;", vec![]),
        ("_Bool const typedef b;", vec![]),
        ("char const typedef c;", vec![]),
        ("int const typedef g;", vec![]),
        ("int const volatile typedef g;", vec![]),
    ] {
        assert_eq!(read(src), want, "D941 [gnu23]: {src}");
    }
}

#[test]
fn d941_the_qualifier_between_the_type_and_the_storage_class_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("void const typedef g;", vec![]),
        ("void const *p;", vec![]),
        (
            "void const v;",
            vec![("error".to_string(), 1u32, 12u32, "storage size of ‘v’ isn’t known".to_string())],
        ),
        ("_Bool const v2;", vec![]),
        ("int const typedef g; g x;", vec![]),
        ("typedef const void g;", vec![]),
        ("void volatile typedef g;", vec![]),
        (
            "void const static x;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "variable or field ‘x’ declared void".to_string(),
            )],
        ),
        ("void const extern x;", vec![]),
        ("_Bool const typedef b;", vec![]),
        ("char const typedef c;", vec![]),
        ("int const typedef g;", vec![]),
        ("int const volatile typedef g;", vec![]),
    ] {
        assert_eq!(read(src), want, "D941 [gnu89]: {src}");
    }
}

#[test]
fn d939_a_declarator_with_an_initializer_under_a_written_typedef_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "char typedef c = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘c’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "const int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "unsigned typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "char typedef c = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘c’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "int typedef *p = 0;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘p’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D939 [gnu23]: {src}");
    }
}

#[test]
fn d939_the_written_typedef_that_took_no_initializer_and_the_order_faces_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("int x = 1;", vec![]),
        (
            "int typedef arr[] = {1,2}; int f(void){ return sizeof arr; }",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                ("error".to_string(), 1u32, 55u32, "expected expression before ‘arr’".to_string()),
            ],
        ),
        ("typedef int T; T y = 1;", vec![]),
        ("int typedef x;", vec![]),
        ("void typedef g; g *p;", vec![]),
        (
            "void vi = 0;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "variable ‘vi’ has initializer but incomplete type".to_string(),
            )],
        ),
        ("struct S { int a; } sv = {1};", vec![]),
        (
            "int typedef x = 1; x y;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int v = 1; int v = 2;",
            vec![
                ("error".to_string(), 1u32, 16u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("typedef int T; T a = 1, b = 2;", vec![]),
    ] {
        assert_eq!(read(src), want, "D939 界外 [gnu23]: {src}");
    }
}

#[test]
fn d939_a_declarator_with_an_initializer_under_a_written_typedef_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "char typedef c = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘c’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "const int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "unsigned typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void typedef v = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘v’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "char typedef c = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘c’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef arr[2] = {1,2};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int typedef x = 1, y = 2;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘y’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        (
            "int typedef *p = 0;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘p’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D939 [gnu89]: {src}");
    }
}

#[test]
fn d939_the_written_typedef_that_took_no_initializer_and_the_order_faces_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        ("int x = 1;", vec![]),
        (
            "int typedef arr[] = {1,2}; int f(void){ return sizeof arr; }",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘arr’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
                ("error".to_string(), 1u32, 55u32, "expected expression before ‘arr’".to_string()),
            ],
        ),
        ("typedef int T; T y = 1;", vec![]),
        ("int typedef x;", vec![]),
        ("void typedef g; g *p;", vec![]),
        (
            "void vi = 0;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "variable ‘vi’ has initializer but incomplete type".to_string(),
            )],
        ),
        ("struct S { int a; } sv = {1};", vec![]),
        (
            "int typedef x = 1; x y;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "int v = 1; int v = 2;",
            vec![
                ("error".to_string(), 1u32, 16u32, "redefinition of ‘v’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous definition of ‘v’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("typedef int T; T a = 1, b = 2;", vec![]),
    ] {
        assert_eq!(read(src), want, "D939 界外 [gnu89]: {src}");
    }
}

#[test]
fn d939_one_seat_two_readers_and_the_storage_class_run() {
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
        ("fn d939_typedef_init_msg(", 1),
        ("fn d939_ask_typedef_init(", 1),
        ("Self::d939_typedef_init_msg(name)", 1),
        ("self.d939_ask_typedef_init(", 2),
        ("\"E1183\"", 1),
        ("scspec_in_error: bool,", 2),
        ("self.decl_storage.scspec_in_error = true;", 1),
        ("self.d937_take_typedefs(ds, storage.is_typedef, storage.scspec_in_error)", 2),
        ("v.init.is_some() && !scspec_in_error", 1),
        ("if self.cur.kind == TokKind::Assign && !storage.scspec_in_error {", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D939 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d939_the_residual_landing_sites_pinned_by_this_station_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "struct S { int a; } typedef s = (struct S){1};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘s’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void q(void){ int typedef x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "static typedef int s2 = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "multiple storage classes in declaration specifiers".to_string(),
            )],
        ),
        (
            "int q; int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D939 残面 [gnu23]: {src}");
    }
}

#[test]
fn d939_the_residual_landing_sites_pinned_by_this_station_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
        (
            "struct S { int a; } typedef s = (struct S){1};",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "typedef ‘s’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "void q(void){ int typedef x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
        (
            "static typedef int s2 = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "multiple storage classes in declaration specifiers".to_string(),
            )],
        ),
        (
            "int q; int typedef x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D939 残面 [gnu89]: {src}");
    }
}

#[test]
fn d942_the_deduced_type_specifier_written_after_an_eaten_type_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        (
            "int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "long auto x;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "int __auto_type *p = 0;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void){ int __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long __auto_type w = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "int typedef __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    13u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        ("__auto_type x = 1;", vec![]),
        (
            "int __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "char __auto_type y = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __auto_type u = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "void __auto_type v = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    6u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "variable ‘v’ has initializer but incomplete type".to_string(),
                ),
            ],
        ),
        (
            "int __auto_type f(void) { return 1; }",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type x = 1, y = 2;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void){ unsigned __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type x = 1; int y;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __auto_type u = 1, v = 2;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "signed __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("const __auto_type x = 1;", vec![]),
        (
            "unsigned __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Bool __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    5u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
            ],
        ),
        ("const __auto_type x = 1;", vec![]),
        (
            "float __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "long double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("__auto_type const x = 1;", vec![]),
        (
            "_Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Atomic int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("const _Atomic __auto_type x = 1;", vec![]),
        (
            "int __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "register __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "register name not specified for ‘x’".to_string(),
            )],
        ),
        ("_Thread_local __auto_type x = 1;", vec![]),
        (
            "signed short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "char unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("__extension__ __auto_type x = 1;", vec![]),
        (
            "__extension__ int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__typeof__(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) y; int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(char) __auto_type y = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(long long) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(_Complex double) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                25u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Atomic(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1, y = 2;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void) { typeof(int) __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                28u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Complex __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "long double _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex__ double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "_Atomic(int) auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "__extension__ typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(typeof(int)) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                21u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("_Atomic __auto_type x = 1;", vec![]),
        (
            "typeof(int *) __auto_type x = 0;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex double __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "short _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "signed _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex signed __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex__ __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __complex__ __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D942 正面本 [gnu23]: {src}");
    }
}

#[test]
fn d942_the_plain_deduced_faces_that_stay_outside_this_judgment_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        ("__auto_type x = 1;", vec![]),
        ("struct S { int a; }; __auto_type p = 0;", vec![]),
        ("__auto_type y = 1;", vec![]),
        ("static __auto_type s = 1;", vec![]),
        (
            "__auto_type y = 1, z = 2;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "‘__auto_type’ may only be used with a single declarator".to_string(),
            )],
        ),
        ("const __auto_type x = 1;", vec![]),
        ("__auto_type const x = 1;", vec![]),
        (
            "int auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "long auto x;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("void g(void){ __auto_type x = 1; }", vec![]),
        ("__auto_type a = 1; int b;", vec![]),
    ] {
        assert_eq!(read(src), want, "D942 界外本 [gnu23]: {src}");
    }
}

#[test]
fn d942_the_residual_landing_faces_pinned_by_this_station_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            c89_mode: false,
            allow_implicit_int: true,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        (
            "struct S { int a; } __auto_type s = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    33u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 35u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 37u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "__auto_type int x = 1;",
            vec![
                ("error".to_string(), 1u32, 13u32, "expected identifier, got KwInt".to_string()),
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]".to_string(),
                ),
            ],
        ),
        (
            "__auto_type auto x = 1;",
            vec![
                ("error".to_string(), 1u32, 13u32, "expected identifier, got KwAuto".to_string()),
                (
                    "error".to_string(),
                    1u32,
                    18u32,
                    "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]".to_string(),
                ),
            ],
        ),
        (
            "struct S { int a; }; struct S __auto_type s = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    43u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 45u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 47u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "enum E { A } __auto_type e = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    26u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 28u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 30u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "typedef int T; T __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 32u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 34u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "bool __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__auto_type __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "‘__auto_type’ requires an initialized data declaration".to_string(),
            )],
        ),
        (
            "__auto_type f(void) { return 1; }",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "‘__auto_type’ requires a plain identifier as declarator".to_string(),
                ),
                ("error".to_string(), 1u32, 33u32, "expected type, got RBrace".to_string()),
            ],
        ),
        (
            "auto __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "‘auto’ requires an initialized data declaration".to_string(),
            )],
        ),
        (
            "_Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                12u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int *) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Imaginary float __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Imaginary __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Imaginary __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                12u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D942 残面本 [gnu23]: {src}");
    }
}

#[test]
fn d942_the_deduced_type_specifier_written_after_an_eaten_type_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        (
            "int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "long auto x;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "int __auto_type *p = 0;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void){ int __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long __auto_type w = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "int typedef __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    13u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "typedef ‘x’ is initialized (use ‘__typeof__’ instead)".to_string(),
                ),
            ],
        ),
        ("__auto_type x = 1;", vec![]),
        (
            "int __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "char __auto_type y = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __auto_type u = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "void __auto_type v = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    6u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "variable ‘v’ has initializer but incomplete type".to_string(),
                ),
            ],
        ),
        (
            "int __auto_type f(void) { return 1; }",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type x = 1, y = 2;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void){ unsigned __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type x = 1; int y;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __auto_type u = 1, v = 2;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "signed __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                8u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("const __auto_type x = 1;", vec![]),
        (
            "unsigned __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Bool __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "int __auto_type __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    5u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "two or more data types in declaration specifiers".to_string(),
                ),
            ],
        ),
        ("const __auto_type x = 1;", vec![]),
        (
            "float __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "long double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("__auto_type const x = 1;", vec![]),
        (
            "_Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Atomic int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("const _Atomic __auto_type x = 1;", vec![]),
        (
            "int __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                5u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "register __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "register name not specified for ‘x’".to_string(),
            )],
        ),
        ("_Thread_local __auto_type x = 1;", vec![]),
        (
            "signed short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                6u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "short __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                7u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "char unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("__extension__ __auto_type x = 1;", vec![]),
        (
            "__extension__ int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__typeof__(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) y; int __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(char) __auto_type y = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(long long) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(_Complex double) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                25u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Atomic(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                14u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1, y = 2;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "void f(void) { typeof(int) __auto_type x = 1; }",
            vec![(
                "error".to_string(),
                1u32,
                28u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Complex __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "long double _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex__ double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                20u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex double __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "long _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "_Atomic(int) auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "__extension__ typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(typeof(int)) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                21u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        ("_Atomic __auto_type x = 1;", vec![]),
        (
            "typeof(int *) __auto_type x = 0;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex double __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "short _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                16u32,
                "both ‘short’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "signed _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned long _Complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex signed __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                17u32,
                "both ‘signed’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex unsigned __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Complex long __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "both ‘long’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "__complex__ __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                13u32,
                "both ‘complex’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
        (
            "unsigned __complex__ __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "both ‘unsigned’ and ‘__auto_type’ in declaration specifiers".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D942 正面本 [gnu89]: {src}");
    }
}

#[test]
fn d942_the_plain_deduced_faces_that_stay_outside_this_judgment_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        ("__auto_type x = 1;", vec![]),
        ("struct S { int a; }; __auto_type p = 0;", vec![]),
        ("__auto_type y = 1;", vec![]),
        ("static __auto_type s = 1;", vec![]),
        (
            "__auto_type y = 1, z = 2;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "‘__auto_type’ may only be used with a single declarator".to_string(),
            )],
        ),
        ("const __auto_type x = 1;", vec![]),
        ("__auto_type const x = 1;", vec![]),
        (
            "int auto x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                10u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "long auto x;",
            vec![(
                "error".to_string(),
                1u32,
                11u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        ("void g(void){ __auto_type x = 1; }", vec![]),
        ("__auto_type a = 1; int b;", vec![]),
    ] {
        assert_eq!(read(src), want, "D942 界外本 [gnu89]: {src}");
    }
}

#[test]
fn d942_the_residual_landing_faces_pinned_by_this_station_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            allow_implicit_int: true,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
        (
            "struct S { int a; } __auto_type s = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    33u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 35u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 37u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "__auto_type int x = 1;",
            vec![("error".to_string(), 1u32, 13u32, "expected identifier, got KwInt".to_string())],
        ),
        (
            "__auto_type auto x = 1;",
            vec![("error".to_string(), 1u32, 13u32, "expected identifier, got KwAuto".to_string())],
        ),
        (
            "struct S { int a; }; struct S __auto_type s = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    43u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 45u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 47u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "enum E { A } __auto_type e = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    26u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 28u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 30u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "typedef int T; T __auto_type x = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "expected ';', '=', '(', got Ident".to_string(),
                ),
                ("error".to_string(), 1u32, 32u32, "expected type, got Assign".to_string()),
                ("error".to_string(), 1u32, 34u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "bool __auto_type x = 1;",
            vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string())],
        ),
        (
            "__auto_type __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                1u32,
                "‘__auto_type’ requires an initialized data declaration".to_string(),
            )],
        ),
        (
            "__auto_type f(void) { return 1; }",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    1u32,
                    "‘__auto_type’ requires a plain identifier as declarator".to_string(),
                ),
                ("error".to_string(), 1u32, 33u32, "expected type, got RBrace".to_string()),
            ],
        ),
        (
            "auto __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "file-scope declaration of ‘x’ specifies ‘auto’".to_string(),
            )],
        ),
        (
            "_Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                12u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "typeof(int *) __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                15u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Imaginary float __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "double _Imaginary __auto_type x = 1;",
            vec![(
                "error".to_string(),
                1u32,
                19u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "float _Imaginary __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                18u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
        (
            "_Imaginary __auto_type x;",
            vec![(
                "error".to_string(),
                1u32,
                12u32,
                "two or more data types in declaration specifiers".to_string(),
            )],
        ),
    ] {
        assert_eq!(read(src), want, "D942 残面本 [gnu89]: {src}");
    }
}

#[test]
fn d943_the_bool_spelling_is_a_type_keyword_only_from_c23_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    let src = "_Bool B;";
    let want: Vec<(String, u32, u32, String)> = vec![];
    assert_eq!(read(src), want, "D943 正面本 [gnu23]: {src}");
}

#[test]
fn d943_the_landing_faces_after_bool_becomes_an_ordinary_identifier_in_the_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            c89_mode: false,
            allow_implicit_int: true,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
                ("bool b;", vec![]),
                ("_Bool b; bool c;", vec![]),
                ("bool b;", vec![]),
                ("bool b = 1; int f(void){ return b; }", vec![]),
                ("_Bool b; bool c;", vec![]),
                ("int arr[bool];", vec![("error".to_string(), 1u32, 9u32, "‘bool’ undeclared here (not in a function)".to_string()), ("error".to_string(), 1u32, 5u32, "variably modified ‘arr’ at file scope".to_string())]),
                ("bool (*fp)(void);", vec![]),
                ("void g(void) { bool b = 1; }", vec![]),
                ("typedef bool B2;", vec![]),
                ("bool b = 1;", vec![]),
                ("_Bool f(bool b) { return b; }", vec![]),
                ("bool _Bool b;", vec![("error".to_string(), 1u32, 6u32, "expected identifier, got KwBool".to_string()), ("error".to_string(), 1u32, 12u32, "type defaults to ‘int’ in declaration of ‘b’ [-Wimplicit-int]".to_string())]),
                ("struct S { bool : 1; };", vec![]),
                ("bool b, c = 1;", vec![]),
                ("extern bool b; bool b = 1;", vec![]),
                ("void g(void){ if (bool) {} }", vec![("error".to_string(), 1u32, 19u32, "‘bool’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 19u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
                ("bool f(void) { return 0; }", vec![]),
                ("void f(bool b);", vec![]),
                ("struct S { bool b; };", vec![]),
                ("bool typedef b3; b3 x;", vec![]),
                ("int main(void){ return bool; }", vec![("error".to_string(), 1u32, 24u32, "‘bool’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 24u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
            ] {
                assert_eq!(read(src), want, "D943 残面本 [gnu23]: {src}");
            }
}

#[test]
fn d943_the_bool_spelling_is_a_type_keyword_only_from_c23_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    let src = "_Bool B;";
    let want: Vec<(String, u32, u32, String)> = vec![];
    assert_eq!(read(src), want, "D943 正面本 [gnu89]: {src}");
}

#[test]
fn d943_the_landing_faces_after_bool_becomes_an_ordinary_identifier_in_the_pre_c23_mode() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            allow_implicit_int: true,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "other",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };

    for (src, want) in [
                ("bool b;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string())]),
                ("_Bool b; bool c;", vec![("error".to_string(), 1u32, 10u32, "unknown type or typedef 'bool'".to_string())]),
                ("bool b;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string())]),
                ("bool b = 1; int f(void){ return b; }", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 8u32, "expected type, got Assign".to_string()), ("error".to_string(), 1u32, 10u32, "expected type, got Number".to_string()), ("error".to_string(), 1u32, 33u32, "‘b’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 33u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
                ("_Bool b; bool c;", vec![("error".to_string(), 1u32, 10u32, "unknown type or typedef 'bool'".to_string())]),
                ("int arr[bool];", vec![("error".to_string(), 1u32, 9u32, "‘bool’ undeclared here (not in a function)".to_string()), ("error".to_string(), 1u32, 5u32, "variably modified ‘arr’ at file scope".to_string())]),
                ("bool (*fp)(void);", vec![("error".to_string(), 1u32, 7u32, "expected type, got Star".to_string()), ("error".to_string(), 1u32, 8u32, "unknown type or typedef 'fp'".to_string()), ("error".to_string(), 1u32, 11u32, "expected type, got LParen".to_string()), ("error".to_string(), 1u32, 16u32, "expected identifier, got RParen".to_string())]),
                ("void g(void) { bool b = 1; }", vec![("error".to_string(), 1u32, 16u32, "‘bool’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 16u32, "each undeclared identifier is reported only once for each function it appears in".to_string()), ("error".to_string(), 1u32, 21u32, "expected ';', got Ident".to_string()), ("error".to_string(), 1u32, 23u32, "expected expression, got Assign".to_string())]),
                ("typedef bool B2;", vec![("error".to_string(), 1u32, 9u32, "unknown type or typedef 'bool'".to_string())]),
                ("bool b = 1;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 8u32, "expected type, got Assign".to_string()), ("error".to_string(), 1u32, 10u32, "expected type, got Number".to_string())]),
                ("_Bool f(bool b) { return b; }", vec![("error".to_string(), 1u32, 9u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 15u32, "expected type, got RParen".to_string()), ("error".to_string(), 1u32, 17u32, "expected type, got LBrace".to_string()), ("error".to_string(), 1u32, 19u32, "expected type, got KwReturn".to_string()), ("error".to_string(), 1u32, 29u32, "expected type, got RBrace".to_string())]),
                ("bool _Bool b;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string())]),
                ("struct S { bool : 1; };", vec![("error".to_string(), 1u32, 12u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 19u32, "expected type, got Number".to_string())]),
                ("bool b, c = 1;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 7u32, "expected type, got Comma".to_string())]),
                ("extern bool b; bool b = 1;", vec![("error".to_string(), 1u32, 8u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 16u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 23u32, "expected type, got Assign".to_string()), ("error".to_string(), 1u32, 25u32, "expected type, got Number".to_string())]),
                ("void g(void){ if (bool) {} }", vec![("error".to_string(), 1u32, 19u32, "‘bool’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 19u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
                ("bool f(void) { return 0; }", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 7u32, "expected type, got LParen".to_string()), ("error".to_string(), 1u32, 12u32, "expected identifier, got RParen".to_string()), ("error".to_string(), 1u32, 14u32, "expected type, got LBrace".to_string()), ("error".to_string(), 1u32, 16u32, "expected type, got KwReturn".to_string()), ("error".to_string(), 1u32, 23u32, "expected type, got Number".to_string()), ("error".to_string(), 1u32, 26u32, "expected type, got RBrace".to_string())]),
                ("void f(bool b);", vec![("error".to_string(), 1u32, 8u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 14u32, "expected type, got RParen".to_string())]),
                ("struct S { bool b; };", vec![("error".to_string(), 1u32, 12u32, "unknown type or typedef 'bool'".to_string())]),
                ("bool typedef b3; b3 x;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'bool'".to_string()), ("error".to_string(), 1u32, 18u32, "unknown type or typedef 'b3'".to_string())]),
                ("int main(void){ return bool; }", vec![("error".to_string(), 1u32, 24u32, "‘bool’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 24u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
            ] {
                assert_eq!(read(src), want, "D943 残面本 [gnu89]: {src}");
            }
}
