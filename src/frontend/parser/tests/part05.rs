#[test]
fn d921_the_enum_faces_in_the_c23_mode() {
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
        ("enum E { A }; enum E { A };", vec![]),
        (
            "enum E { A }; enum E { B };",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        ("enum E { A }; enum E e; enum E { A };", vec![]),
        ("enum E; enum E { A };", vec![]),
        ("enum E { A }; enum E { A } v;", vec![]),
        (
            "enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        ("enum E { A = 1 }; enum E { A = 1 };", vec![]),
        (
            "enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum E;", vec![]),
        (
            "enum E { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    19u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A } ; enum E { A } ; enum E { A } ;", vec![]),
        ("enum E { A }; enum E x = A; enum E { A };", vec![]),
        (
            "struct S { int a; }; enum S { A };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "‘S’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "union E { int a; }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                26u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum E { A };", vec![]),
        ("enum E { A, B }; enum E { A, B };", vec![]),
        ("enum E { A = 1 }; enum E { A = 1 };", vec![]),
        ("enum E { A = 1, B = A + 1 }; enum E { A = 1, B = A + 1 };", vec![]),
        (
            "enum E { }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string()),
                ("error".to_string(), 1u32, 22u32, "empty enum is invalid".to_string()),
            ],
        ),
        ("enum E { A }; enum E { A } v;", vec![]),
        ("enum E { A } x; enum E { A } y;", vec![]),
        ("enum E { A }; enum E { A }; enum E { A };", vec![]),
        (
            "enum E { A }; enum E { B };",
            vec![(
                "error".to_string(),
                1u32,
                24u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum E { A, B }; enum E { B, A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redeclaration of enumerator ‘B’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 2 };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    28u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    28u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum E { A }; enum E e; enum E { B };",
            vec![(
                "error".to_string(),
                1u32,
                34u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum E { A, B }; enum E { A, B, C };",
            vec![(
                "error".to_string(),
                1u32,
                33u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum E { A = 1 }; enum E { B = 1 };",
            vec![(
                "error".to_string(),
                1u32,
                28u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        (
            "enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum F { B };", vec![]),
        (
            "enum { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A }; enum G { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum F’".to_string(),
                ),
            ],
        ),
        (
            "enum { A, B }; enum { B };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    11u32,
                    "previous definition of ‘B’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; int f(void){ enum { A }; }", vec![]),
        ("void f(void){ enum E { A }; } void g(void){ enum E { A }; }", vec![]),
        ("enum E { A }; int f(void){ enum E { A }; }", vec![]),
        (
            "enum E { A, B }; enum F { B };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E; enum E { A };", vec![]),
        ("enum E { A }; enum E;", vec![]),
        (
            "enum E { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    19u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum F { B }; enum E x;", vec![]),
        (
            "enum E { A }; union E { int a; };",
            vec![(
                "error".to_string(),
                1u32,
                21u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; struct E;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        ("struct S { int a; }; struct S { int a; };", vec![]),
        ("enum E { A }; enum E { A }; int f(void){ enum E x; return 0; }", vec![]),
        (
            "enum E { A }; enum E { A }; enum E { A = 1 };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    38u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    38u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        ("int f(void){ enum E { A }; enum E { A }; return 0; }", vec![]),
        ("int f(void){ enum E { A }; } enum E { A };", vec![]),
        ("enum E { A }; int f(void){ enum E { A }; return 0; }", vec![]),
        ("enum E { A }; enum E { A }; int g(void){ enum E x; return 0; }", vec![]),
        (
            "enum { A }; enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
                ("error".to_string(), 1u32, 32u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    20u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum { A = 2 };",
            vec![
                ("error".to_string(), 1u32, 26u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
        ("enum E { A }; enum E { A }; enum E { A };", vec![]),
        ("enum E { A }; typedef enum E T; enum E { A };", vec![]),
        ("enum E : int { A }; enum E : int { A };", vec![]),
        (
            "enum E { A }; enum E { B }; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    24u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    38u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B, A };",
            vec![
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 1, A };",
            vec![
                ("error".to_string(), 1u32, 35u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    28u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    35u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "typedef int A; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    25u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘A’ with type ‘A’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 36u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    22u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "int A; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        ("enum E { A = 1, B = A }; enum E { A = 1, B = A };", vec![]),
        ("enum E { A = -1 }; enum E { A = -1 };", vec![]),
        (
            "enum E : int { A }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                30u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        ("enum E { A }; enum E { A = 0 };", vec![]),
        ("enum { A }; int f(void){ enum { A }; return 0; }", vec![]),
        (
            "enum E { A }; enum G { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum G’".to_string(),
                ),
            ],
        ),
        ("struct S { int A; }; enum E { A };", vec![]),
        (
            "enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A, A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { B, B };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B, B };",
            vec![
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B, A };",
            vec![
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 25u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A = 1 }; enum E { A = 1 };", vec![]),
        ("enum E { A }; enum E { A };", vec![]),
        (
            "enum E { A = 0 }; enum E { A = 1 };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    28u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    28u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "conflicting redefinition of enum ‘enum E’".to_string(),
            )],
        ),
        ("enum E { A, B }; enum E { A, B };", vec![]),
        (
            "enum E { A }; enum E { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    27u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A = 1, A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    24u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 6 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 5 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B, B };",
            vec![
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    27u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 7 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redeclaration of enumerator ‘A’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    31u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A }; int A;",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    33u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum F’".to_string(),
                ),
            ],
        ),
        (
            "int A; enum E { A }; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum E { A }; int B;",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; union E { int a; };",
            vec![(
                "error".to_string(),
                1u32,
                35u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "union E { int a; }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                26u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; enum E { A }; struct E { int a; };",
            vec![(
                "error".to_string(),
                1u32,
                36u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        ("enum E { A }; int f(void){ enum E { A }; enum E { A }; return 0; }", vec![]),
        (
            "enum E { A }; enum E { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 36u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 24u32, "empty enum is invalid".to_string()),
                (
                    "error".to_string(),
                    1u32,
                    20u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { }; enum E { A };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
        (
            "enum E { A }; enum E { A }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 38u32, "empty enum is invalid".to_string()),
                (
                    "error".to_string(),
                    1u32,
                    34u32,
                    "conflicting redefinition of enum ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
    ] {
        assert_eq!(read(src), want, "D921 [C23 那一档]: {src}");
    }
}

#[test]
fn d921_the_enum_faces_in_the_pre_c23_mode() {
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
            "enum E { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { B };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
            ],
        ),
        (
            "enum E { A }; enum E e; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 30u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 34u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E; enum E { A };", vec![]),
        (
            "enum E { A }; enum E { A } v;",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum E;", vec![]),
        (
            "enum E { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    19u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A } ; enum E { A } ; enum E { A } ;",
            vec![
                ("error".to_string(), 1u32, 21u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 25u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 36u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 21u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 40u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    25u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E x = A; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "struct S { int a; }; enum S { A };",
            vec![(
                "error".to_string(),
                1u32,
                27u32,
                "‘S’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "union E { int a; }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                26u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A, B };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1, B = A + 1 }; enum E { A = 1, B = A + 1 };",
            vec![
                ("error".to_string(), 1u32, 35u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 39u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 46u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string()),
                ("error".to_string(), 1u32, 22u32, "empty enum is invalid".to_string()),
            ],
        ),
        (
            "enum E { A }; enum E { A } v;",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A } x; enum E { A } y;",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 26u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 20u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { B };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
            ],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { B, A };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 2 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E e; enum E { B };",
            vec![
                ("error".to_string(), 1u32, 30u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
            ],
        ),
        (
            "enum E { A, B }; enum E { A, B, C };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { B = 1 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
            ],
        ),
        (
            "enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum F { B };", vec![]),
        (
            "enum { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A }; enum G { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum F’".to_string(),
                ),
            ],
        ),
        (
            "enum { A, B }; enum { B };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    11u32,
                    "previous definition of ‘B’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; int f(void){ enum { A }; }", vec![]),
        ("void f(void){ enum E { A }; } void g(void){ enum E { A }; }", vec![]),
        ("enum E { A }; int f(void){ enum E { A }; }", vec![]),
        (
            "enum E { A, B }; enum F { B };",
            vec![
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; enum F { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E; enum E { A };", vec![]),
        ("enum E { A }; enum E;", vec![]),
        (
            "enum E { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    19u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum E { A }; enum F { B }; enum E x;", vec![]),
        (
            "enum E { A }; union E { int a; };",
            vec![(
                "error".to_string(),
                1u32,
                21u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; struct E;",
            vec![(
                "error".to_string(),
                1u32,
                22u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "struct S { int a; }; struct S { int a; };",
            vec![
                ("error".to_string(), 1u32, 29u32, "redefinition of ‘struct S’".to_string()),
                ("note".to_string(), 1u32, 8u32, "originally defined here".to_string()),
            ],
        ),
        (
            "enum E { A }; enum E { A }; int f(void){ enum E x; return 0; }",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 20u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "int f(void){ enum E { A }; enum E { A }; return 0; }",
            vec![
                ("error".to_string(), 1u32, 33u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 19u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 37u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    23u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("int f(void){ enum E { A }; } enum E { A };", vec![]),
        ("enum E { A }; int f(void){ enum E { A }; return 0; }", vec![]),
        (
            "enum E { A }; enum E { A }; int g(void){ enum E x; return 0; }",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
                ("error".to_string(), 1u32, 32u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    20u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum { A = 2 };",
            vec![
                ("error".to_string(), 1u32, 26u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
        (
            "enum E { A }; enum E { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 20u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; typedef enum E T; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 38u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 42u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E : int { A }; enum E : int { A };",
            vec![
                ("error".to_string(), 1u32, 26u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 36u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    16u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { B }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 20u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B, A };",
            vec![
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 1, A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "typedef int A; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    25u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘A’ with type ‘A’ {aka ‘int’}".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 32u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 36u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    22u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "int A; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1, B = A }; enum E { A = 1, B = A };",
            vec![
                ("error".to_string(), 1u32, 31u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 35u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 42u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = -1 }; enum E { A = -1 };",
            vec![
                ("error".to_string(), 1u32, 25u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 29u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A = 0 };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        ("enum { A }; int f(void){ enum { A }; return 0; }", vec![]),
        (
            "enum E { A }; enum G { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum G’".to_string(),
                ),
            ],
        ),
        ("struct S { int A; }; enum E { A };", vec![]),
        (
            "enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A, A };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { B, B };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B, B };",
            vec![
                ("error".to_string(), 1u32, 16u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 25u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 1 }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 0 }; enum E { A = 1 };",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 28u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, B }; enum E { A, B };",
            vec![
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘B’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A = 1, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 6 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 27u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 31u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 5 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 27u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 31u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum { A, A, A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A, B, B };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 30u32, "redeclaration of enumerator ‘B’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    27u32,
                    "previous definition of ‘B’ with type ‘int’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A, A }; enum E { A, A };",
            vec![
                ("error".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 23u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 27u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A = 5, A }; enum E { A = 7 };",
            vec![
                ("error".to_string(), 1u32, 17u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 27u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 31u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum F { A }; int A;",
            vec![
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                (
                    "error".to_string(),
                    1u32,
                    33u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum F’".to_string(),
                ),
            ],
        ),
        (
            "int A; enum E { A }; enum E { A };",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    5u32,
                    "previous declaration of ‘A’ with type ‘int’".to_string(),
                ),
                ("error".to_string(), 1u32, 27u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 13u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 31u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    17u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; int A;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    17u32,
                    "‘A’ redeclared as different kind of symbol".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum { A }; enum E { A }; int B;",
            vec![
                ("error".to_string(), 1u32, 22u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    8u32,
                    "previous definition of ‘A’ with type ‘enum <anonymous>’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; union E { int a; };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 35u32, "‘E’ defined as wrong kind of tag".to_string()),
            ],
        ),
        (
            "union E { int a; }; enum E { A };",
            vec![(
                "error".to_string(),
                1u32,
                26u32,
                "‘E’ defined as wrong kind of tag".to_string(),
            )],
        ),
        (
            "enum E { A }; enum E { A }; struct E { int a; };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 36u32, "‘E’ defined as wrong kind of tag".to_string()),
            ],
        ),
        (
            "enum E { A }; int f(void){ enum E { A }; enum E { A }; return 0; }",
            vec![
                ("error".to_string(), 1u32, 47u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 33u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 51u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    37u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { A }; enum { A };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 36u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    24u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
            ],
        ),
        (
            "enum E { A }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "empty enum is invalid".to_string()),
            ],
        ),
        (
            "enum E { }; enum E { A };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
        (
            "enum E { A }; enum E { A }; enum E { };",
            vec![
                ("error".to_string(), 1u32, 20u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 6u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 24u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘enum E’".to_string(),
                ),
                ("error".to_string(), 1u32, 34u32, "redeclaration of ‘enum E’".to_string()),
                ("note".to_string(), 1u32, 20u32, "originally defined here".to_string()),
                ("error".to_string(), 1u32, 38u32, "empty enum is invalid".to_string()),
            ],
        ),
        (
            "enum E { };",
            vec![("error".to_string(), 1u32, 10u32, "empty enum is invalid".to_string())],
        ),
    ] {
        assert_eq!(read(src), want, "D921 [C17 及以前那一档]: {src}");
    }
}

#[test]
fn d921_two_seats_four_codes_and_shared_note_copies() {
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
        ("\"E1179\"", 1),
        ("\"E1180\"", 1),
        ("\"E1181\"", 1),
        ("\"E1182\"", 1),
        ("redeclaration of ‘enum {}", 1),
        ("conflicting redefinition of enum ‘{}’", 1),
        ("fn d921_redeclaration_of_enumerator_msg(", 1),
        ("conflicting redeclaration of enumerator ‘{}’", 1),
        ("previous {} of ‘{}’ with type {}", 1),
        ("originally defined here", 1),
        ("fn d921_enum_tag_open(", 1),
        ("self.d921_enum_tag_open(", 1),
        ("fn d921_enum_tag_close(", 1),
        ("self.d921_enum_tag_close(", 1),
        ("fn d921_ask_enumerator(", 1),
        ("self.d921_ask_enumerator(", 1),
        ("d921_enum_defs.insert(", 1),
        ("self.d921_enum_consts", 2),
        ("duplicate enum member", 0),
        ("\"E0005\"", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D921 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d925_the_declaration_scope_faces_in_the_c23_mode() {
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
                ("int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 35u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ { void g(void); } } void g(int x) {}", vec![("error".to_string(), 1u32, 39u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 21u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ void g(int x); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void){} int f(void){ void g(int x); }", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous definition of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ int v; } int v = 2;", vec![]),
                ("int f(void){ int v; } int v;", vec![]),
                ("int f(void){ void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 42u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ static void g(void); } void g(void){}", vec![("error".to_string(), 1u32, 26u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ extern void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 49u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 26u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ static void g(void); }", vec![("error".to_string(), 1u32, 40u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ static void g(void); }", vec![("error".to_string(), 1u32, 56u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } void g(void) {}", vec![]),
                ("int f(void){ void g(void); } inline void g(void){}", vec![]),
                ("int f(void){ void g(int x); } void g(int y){}", vec![]),
                ("int f(void){ void g(void); } void (*p)(int) = &g;", vec![("error".to_string(), 1u32, 48u32, "‘g’ undeclared here (not in a function)".to_string())]),
                ("struct S { int g; }; int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 56u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 40u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); }", vec![]),
                ("int f(void){ int g(void); } void g(void) {}", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 18u32, "previous declaration of ‘g’ with type ‘int(void)’".to_string())]),
                ("int f(void){ void g(int); } void g(void) {}", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("int f(void){ void g(void); } int g = 1;", vec![("error".to_string(), 1u32, 34u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int g; int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 26u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 5u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x) {} }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x); }", vec![("error".to_string(), 1u32, 49u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); void g(int x){ (void)x; } }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(int x){ (void)x; } void g(void); }", vec![("error".to_string(), 1u32, 45u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous definition of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ { void g(void); } { void g(int x); } }", vec![("error".to_string(), 1u32, 39u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 21u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ { void g(void); } { void g(void); } }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } } void g(void){}", vec![]),
                ("typedef int T; int f(void){ void T(void); }", vec![]),
                ("typedef int g; int f(void){ void g(void); }", vec![]),
                ("typedef int g; int f(void){ int g = 1; (void)g; }", vec![]),
                ("int g; int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("void f(void){ int g; void g(void); }", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("void f(void){ void g(void); int g; }", vec![("error".to_string(), 1u32, 33u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("struct S { int g; }; int f(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("enum E { g }; int f(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); } enum E { g };", vec![]),
                ("int f2(void){ void g(int x){ (void)x; } } int f(void){ void g(void); }", vec![]),
                ("void g(void); int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("int f(void){ void g(void); } static int g;", vec![("error".to_string(), 1u32, 41u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); typedef int g;", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } void g(void);", vec![]),
                ("int f(void){ void g(void); } int h(void){ void g(int x); }", vec![("error".to_string(), 1u32, 48u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 49u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 33u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ int v = 1; } int v = 2;", vec![]),
                ("int f(void){ static void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 26u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } void g(void) {} int f2(void){ void g(int x); }", vec![("error".to_string(), 1u32, 65u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 35u32, "previous definition of ‘g’ with type ‘void(void)’".to_string())]),
                ("int g; int f(void){ extern int g; }", vec![]),
                ("int f(void){ extern int g; } int g;", vec![]),
                ("int f(void){ void g(void); } struct g { int a; };", vec![]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("union U; int f(void){ void U(void); }", vec![]),
                ("int f(void){ void g(void); } static int g;", vec![("error".to_string(), 1u32, 41u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("static int g; int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 33u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 12u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int f(void){ extern void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 42u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 26u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } __attribute__((unused)) void g(void){}", vec![]),
                ("int f(void){ void g(int); void g(void); }", vec![("error".to_string(), 1u32, 32u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ void g(void); void g(int x); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("char *index(const char *s, int c); int f(void){ unsigned int index = 7; (void)index; return 0; }", vec![]),
                ("void f(void){ void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 43u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void); void h(void){ int v; } ", vec![]),
                ("void f(void){ typedef int T; } typedef int T;", vec![]),
                ("typedef int T; void f(void){ typedef int T; }", vec![]),
                ("void f(void){ struct S { int a; }; struct S { int b; }; }", vec![("error".to_string(), 1u32, 43u32, "redefinition of struct or union ‘struct S’".to_string()), ("note".to_string(), 1u32, 22u32, "originally defined here".to_string())]),
                ("int f(void){ void g(void); } void g(void) {}", vec![]),
                ("void g(void); int f(void){ void g(int); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(int); int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 32u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("void g(void); int f(void){ extern void g(int); }", vec![("error".to_string(), 1u32, 40u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int v; void f(void){ extern int v; }", vec![]),
                ("char *index(const char *s, int c); int f(void){ char *basename = \"m\"; (void)basename; return 0; }", vec![]),
                ("static int v; void f(void){ int v; }", vec![]),
                ("int g; void f(void){ void g(void); }", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 5u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int g(void); void f(void){ int g = 1; (void)g; }", vec![]),
                ("void f(void){ void g(void); } int g;", vec![("error".to_string(), 1u32, 35u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void f(void){ int g; } void g(void);", vec![]),
                ("void g(void); void f(void){ int g[2]; (void)g; }", vec![]),
                ("int g; void f(void){ int g; }", vec![]),
                ("void f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 36u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
            ] {
                assert_eq!(read(src), want, "D925 [gnu23]: {src}");
            }
}

#[test]
fn d925_the_declaration_scope_faces_in_the_pre_c23_mode() {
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
                ("int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 35u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ { void g(void); } } void g(int x) {}", vec![("error".to_string(), 1u32, 39u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 21u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ void g(int x); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void){} int f(void){ void g(int x); }", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous definition of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ int v; } int v = 2;", vec![]),
                ("int f(void){ int v; } int v;", vec![]),
                ("int f(void){ void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 42u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ static void g(void); } void g(void){}", vec![("error".to_string(), 1u32, 26u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ extern void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 49u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 26u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ static void g(void); }", vec![("error".to_string(), 1u32, 40u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ static void g(void); }", vec![("error".to_string(), 1u32, 56u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } void g(void) {}", vec![]),
                ("int f(void){ void g(void); } inline void g(void){}", vec![]),
                ("int f(void){ void g(int x); } void g(int y){}", vec![]),
                ("int f(void){ void g(void); } void (*p)(int) = &g;", vec![("error".to_string(), 1u32, 48u32, "‘g’ undeclared here (not in a function)".to_string())]),
                ("struct S { int g; }; int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 56u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 40u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); }", vec![]),
                ("int f(void){ int g(void); } void g(void) {}", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 18u32, "previous declaration of ‘g’ with type ‘int(void)’".to_string())]),
                ("int f(void){ void g(int); } void g(void) {}", vec![("error".to_string(), 1u32, 34u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("int f(void){ void g(void); } int g = 1;", vec![("error".to_string(), 1u32, 34u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int g; int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 26u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 5u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x) {} }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x); }", vec![("error".to_string(), 1u32, 49u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } int f2(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); void g(int x){ (void)x; } }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(int x){ (void)x; } void g(void); }", vec![("error".to_string(), 1u32, 45u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous definition of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ { void g(void); } { void g(int x); } }", vec![("error".to_string(), 1u32, 39u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 21u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ { void g(void); } { void g(void); } }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } } void g(void){}", vec![]),
                ("typedef int T; int f(void){ void T(void); }", vec![]),
                ("typedef int g; int f(void){ void g(void); }", vec![]),
                ("typedef int g; int f(void){ int g = 1; (void)g; }", vec![]),
                ("int g; int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("void f(void){ int g; void g(void); }", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("void f(void){ void g(void); int g; }", vec![("error".to_string(), 1u32, 33u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("struct S { int g; }; int f(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("enum E { g }; int f(void){ void g(void); }", vec![]),
                ("int f(void){ void g(void); } enum E { g };", vec![]),
                ("int f2(void){ void g(int x){ (void)x; } } int f(void){ void g(void); }", vec![]),
                ("void g(void); int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("int f(void){ void g(void); } int f2(void){ void g(int x){ (void)x; } }", vec![]),
                ("int f(void){ void g(void); } static int g;", vec![("error".to_string(), 1u32, 41u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); typedef int g;", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } void g(void);", vec![]),
                ("int f(void){ void g(void); } int h(void){ void g(int x); }", vec![("error".to_string(), 1u32, 48u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(void); int f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 49u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 33u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ int v = 1; } int v = 2;", vec![]),
                ("int f(void){ static void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 26u32, "invalid storage class for function ‘g’".to_string())]),
                ("int f(void){ void g(void); } void g(void) {} int f2(void){ void g(int x); }", vec![("error".to_string(), 1u32, 65u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 35u32, "previous definition of ‘g’ with type ‘void(void)’".to_string())]),
                ("int g; int f(void){ extern int g; }", vec![]),
                ("int f(void){ extern int g; } int g;", vec![]),
                ("int f(void){ void g(void); } struct g { int a; };", vec![]),
                ("int f(void){ void g(void); } typedef int g;", vec![]),
                ("union U; int f(void){ void U(void); }", vec![]),
                ("int f(void){ void g(void); } static int g;", vec![("error".to_string(), 1u32, 41u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("static int g; int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 33u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 12u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int f(void){ extern void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 42u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 26u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void){ void g(void); } __attribute__((unused)) void g(void){}", vec![]),
                ("int f(void){ void g(int); void g(void); }", vec![("error".to_string(), 1u32, 32u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("int f(void){ void g(void); void g(int x); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 19u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("char *index(const char *s, int c); int f(void){ unsigned int index = 7; (void)index; return 0; }", vec![]),
                ("void f(void){ void g(void); } static void g(void){}", vec![("error".to_string(), 1u32, 43u32, "static declaration of ‘g’ follows non-static declaration".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int f(void); void h(void){ int v; } ", vec![]),
                ("void f(void){ typedef int T; } typedef int T;", vec![]),
                ("typedef int T; void f(void){ typedef int T; }", vec![]),
                ("void f(void){ struct S { int a; }; struct S { int b; }; }", vec![("error".to_string(), 1u32, 43u32, "redefinition of ‘struct S’".to_string()), ("note".to_string(), 1u32, 22u32, "originally defined here".to_string())]),
                ("int f(void){ void g(void); } void g(void) {}", vec![]),
                ("void g(void); int f(void){ void g(int); }", vec![("error".to_string(), 1u32, 33u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void g(int); int f(void){ void g(void); }", vec![("error".to_string(), 1u32, 32u32, "conflicting types for ‘g’; have ‘void(void)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(int)’".to_string())]),
                ("void g(void); int f(void){ extern void g(int); }", vec![("error".to_string(), 1u32, 40u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 6u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("int v; void f(void){ extern int v; }", vec![]),
                ("char *index(const char *s, int c); int f(void){ char *basename = \"m\"; (void)basename; return 0; }", vec![]),
                ("static int v; void f(void){ int v; }", vec![]),
                ("int g; void f(void){ void g(void); }", vec![("error".to_string(), 1u32, 27u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 5u32, "previous declaration of ‘g’ with type ‘int’".to_string())]),
                ("int g(void); void f(void){ int g = 1; (void)g; }", vec![]),
                ("void f(void){ void g(void); } int g;", vec![("error".to_string(), 1u32, 35u32, "‘g’ redeclared as different kind of symbol".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
                ("void f(void){ int g; } void g(void);", vec![]),
                ("void g(void); void f(void){ int g[2]; (void)g; }", vec![]),
                ("int g; void f(void){ int g; }", vec![]),
                ("void f(void){ void g(void); } void g(int x) {}", vec![("error".to_string(), 1u32, 36u32, "conflicting types for ‘g’; have ‘void(int)’".to_string()), ("note".to_string(), 1u32, 20u32, "previous declaration of ‘g’ with type ‘void(void)’".to_string())]),
            ] {
                assert_eq!(read(src), want, "D925 [gnu89]: {src}");
            }
}

#[test]
fn d925_one_shared_judgment_two_entry_guards() {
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
        ("fn d925_scope_splits(", 1),
        ("Self::d925_scope_splits(", 2),
        ("fn snapshot(&self) -> (Vec<HashMap<String, Type>>, Vec<usize>)", 1),
        ("(self.scopes.clone(), self.ids.clone())", 1),
        ("self.ids = snapshot.1;", 1),
        ("号重新发", 0),
        ("self.current_function = saved_func.clone();", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D925 的形状: {seat} 应当是 {want} 处");
    }
}
