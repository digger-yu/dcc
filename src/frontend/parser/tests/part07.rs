#[test]
fn d904_char_and_signed_char_are_two_types_c23_mode() {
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
            "char v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "signed char v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
        (
            "char v; unsigned char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘v’; have ‘unsigned char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "unsigned char v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    15u32,
                    "previous declaration of ‘v’ with type ‘unsigned char’".to_string(),
                ),
            ],
        ),
        ("char v; char v;", vec![]),
        ("signed char v; signed char v;", vec![]),
        (
            "void *p; char *p;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    16u32,
                    "conflicting types for ‘p’; have ‘char *’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    7u32,
                    "previous declaration of ‘p’ with type ‘void *’".to_string(),
                ),
            ],
        ),
        (
            "char *p; signed char *p;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘p’; have ‘signed char *’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    7u32,
                    "previous declaration of ‘p’ with type ‘char *’".to_string(),
                ),
            ],
        ),
        (
            "char s[] = \"ab\"; char s[] = \"abcd\";",
            vec![
                ("error".to_string(), 1u32, 23u32, "redefinition of ‘s’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous definition of ‘s’ with type ‘char[3]’".to_string(),
                ),
            ],
        ),
        (
            "char c; signed char c = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘c’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘c’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "char v[2]; signed char v[3];",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    24u32,
                    "conflicting types for ‘v’; have ‘signed char[3]’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char[2]’".to_string(),
                ),
            ],
        ),
        (
            "char f(void); signed char f(void);",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting types for ‘f’; have ‘signed char(void)’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘f’ with type ‘char(void)’".to_string(),
                ),
            ],
        ),
        (
            "unsigned char v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    15u32,
                    "previous declaration of ‘v’ with type ‘unsigned char’".to_string(),
                ),
            ],
        ),
        (
            "char v; _Bool v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    15u32,
                    "conflicting types for ‘v’; have ‘_Bool’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "char v; int v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    13u32,
                    "conflicting types for ‘v’; have ‘int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "signed char v; int v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    20u32,
                    "conflicting types for ‘v’; have ‘int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
    ] {
        assert_eq!(read(src), want, "D904 正面本 [gnu23]: {src}");
    }
}

#[test]
fn d904_the_landing_faces_after_the_char_fold_is_gone_c23_mode() {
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
            "char s[] = \"ab\"; signed char s[] = \"abcd\";",
            vec![
                ("error".to_string(), 1u32, 30u32, "redefinition of ‘s’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous definition of ‘s’ with type ‘char[3]’".to_string(),
                ),
            ],
        ),
        (
            "typedef char C; C v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    34u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    19u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "typedef signed char S; S v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    34u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    26u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
        (
            "char v; const signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
    ] {
        assert_eq!(read(src), want, "D904 残面本 [gnu23]: {src}");
    }
}

#[test]
fn d904_char_and_signed_char_are_two_types_pre_c23_mode() {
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
            "char v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "signed char v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
        (
            "char v; unsigned char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘v’; have ‘unsigned char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "unsigned char v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    15u32,
                    "previous declaration of ‘v’ with type ‘unsigned char’".to_string(),
                ),
            ],
        ),
        ("char v; char v;", vec![]),
        ("signed char v; signed char v;", vec![]),
        (
            "void *p; char *p;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    16u32,
                    "conflicting types for ‘p’; have ‘char *’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    7u32,
                    "previous declaration of ‘p’ with type ‘void *’".to_string(),
                ),
            ],
        ),
        (
            "char *p; signed char *p;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    23u32,
                    "conflicting types for ‘p’; have ‘signed char *’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    7u32,
                    "previous declaration of ‘p’ with type ‘char *’".to_string(),
                ),
            ],
        ),
        (
            "char s[] = \"ab\"; char s[] = \"abcd\";",
            vec![
                ("error".to_string(), 1u32, 23u32, "redefinition of ‘s’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous definition of ‘s’ with type ‘char[3]’".to_string(),
                ),
            ],
        ),
        (
            "char c; signed char c = 1;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    21u32,
                    "conflicting types for ‘c’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘c’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "char v[2]; signed char v[3];",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    24u32,
                    "conflicting types for ‘v’; have ‘signed char[3]’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char[2]’".to_string(),
                ),
            ],
        ),
        (
            "char f(void); signed char f(void);",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting types for ‘f’; have ‘signed char(void)’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘f’ with type ‘char(void)’".to_string(),
                ),
            ],
        ),
        (
            "unsigned char v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    30u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    15u32,
                    "previous declaration of ‘v’ with type ‘unsigned char’".to_string(),
                ),
            ],
        ),
        (
            "char v; _Bool v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    15u32,
                    "conflicting types for ‘v’; have ‘_Bool’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "char v; int v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    13u32,
                    "conflicting types for ‘v’; have ‘int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "signed char v; int v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    20u32,
                    "conflicting types for ‘v’; have ‘int’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    13u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
    ] {
        assert_eq!(read(src), want, "D904 正面本 [gnu89]: {src}");
    }
}

#[test]
fn d904_the_landing_faces_after_the_char_fold_is_gone_pre_c23_mode() {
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
            "char s[] = \"ab\"; signed char s[] = \"abcd\";",
            vec![
                ("error".to_string(), 1u32, 30u32, "redefinition of ‘s’".to_string()),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous definition of ‘s’ with type ‘char[3]’".to_string(),
                ),
            ],
        ),
        (
            "typedef char C; C v; signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    34u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    19u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
        (
            "typedef signed char S; S v; char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    34u32,
                    "conflicting types for ‘v’; have ‘char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    26u32,
                    "previous declaration of ‘v’ with type ‘signed char’".to_string(),
                ),
            ],
        ),
        (
            "char v; const signed char v;",
            vec![
                (
                    "error".to_string(),
                    1u32,
                    27u32,
                    "conflicting types for ‘v’; have ‘signed char’".to_string(),
                ),
                (
                    "note".to_string(),
                    1u32,
                    6u32,
                    "previous declaration of ‘v’ with type ‘char’".to_string(),
                ),
            ],
        ),
    ] {
        assert_eq!(read(src), want, "D904 残面本 [gnu89]: {src}");
    }
}

#[test]
fn d904_the_fold_is_gone_and_the_signed_spelling_has_one_helper_and_three_readers() {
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
        ("(Some(Type::Char), false, ..) => Type::Char,", 1),
        ("(Some(Type::Char), false, ..) => Type::SChar,", 0),
        ("fn d904_keep_signed_spelling(ty: Type, signed_spelled: bool) -> Type {", 1),
        ("Self::d904_keep_signed_spelling(", 3),
        ("d904_signed", 3),
        (
            "(Type::Char, Type::Char) | (Type::SChar, Type::SChar) | (Type::UChar, Type::UChar)",
            1,
        ),
        (
            "(Type::Char | Type::SChar | Type::UChar, Type::Char | Type::SChar | Type::UChar)",
            0,
        ),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D904 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d904_the_signedness_predicates_also_answer_for_plain_char() {
    let strip = |s: &str| -> String {
        s.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (who, code) in [
        ("x86_64", strip(include_str!("../../../codegen/x86_64/abi/tyclass.rs"))),
        ("aarch64", strip(include_str!("../../../codegen/aarch64/emit/expr/ops.rs"))),
        ("riscv64", strip(include_str!("../../../codegen/riscv64/emit/expr/binary.rs"))),
    ] {
        let squashed = |s: &str| -> String { s.chars().filter(|c| !c.is_whitespace()).collect() };
        assert_eq!(
            squashed(&code)
                .matches("Type::Char|Type::SChar|Type::Short")
                .count(),
            1,
            "{who} 的「有符号吗」谓词必须也答 `Type::Char`（x86-64 的 `char` 带符号）"
        );
    }
    let v = strip(include_str!("../../../codegen/x86_64/emit/expr/vector.rs"));
    let squashed_v: String = v.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(
        squashed_v
            .matches("Type::Char|Type::SChar|Type::Short|Type::Int|Type::Long|Type::LongLong")
            .count(),
        4,
        "向量那四枚有符号元素表都必须有 `Type::Char`"
    );
}

#[test]
fn d957_the_constexpr_and_nullptr_spellings_are_read_by_the_mode_flag_c23_mode() {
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
        ("constexpr int x = 1;", vec![]),
        ("int f(void){ constexpr int y = 2; return y; }", vec![]),
        ("constexpr int arr[2] = {1, 2};", vec![]),
        ("constexpr auto x = 1;", vec![]),
        ("constexpr static int x = 1;", vec![]),
        ("void *p = nullptr;", vec![]),
    ] {
        assert_eq!(read(src), want, "D957 正面本 [gnu23]: {src}");
    }
}

#[test]
fn d957_the_constexpr_and_nullptr_spellings_are_read_by_the_mode_flag_pre_c23_mode() {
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

    let (src, want) = (
        "void *p = nullptr;",
        vec![(
            "error".to_string(),
            1u32,
            11u32,
            "‘nullptr’ undeclared here (not in a function)".to_string(),
        )],
    );
    assert_eq!(read(src), want, "D957 正面本 [gnu89]: {src}");
}

#[test]
fn d957_the_landing_faces_after_constexpr_and_nullptr_become_identifiers_pre_c23_mode() {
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
                ("constexpr int x = 1;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'constexpr'".to_string())]),
                ("int f(void){ constexpr int y = 2; return y; }", vec![("error".to_string(), 1u32, 14u32, "‘constexpr’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 14u32, "each undeclared identifier is reported only once for each function it appears in".to_string()), ("error".to_string(), 1u32, 24u32, "expected ';', got KwInt".to_string()), ("error".to_string(), 1u32, 28u32, "‘y’ undeclared (first use in this function)".to_string())]),
                ("constexpr int arr[2] = {1, 2};", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'constexpr'".to_string())]),
                ("constexpr auto x = 1;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'constexpr'".to_string())]),
                ("constexpr static int x = 1;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'constexpr'".to_string())]),
            ] {
                assert_eq!(read(src), want, "D957 残面本 [gnu89]: {src}");
            }
}

#[test]
fn d957_three_type_arms_and_the_statement_loop_and_the_roster_all_read_the_same_flag() {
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
                ("if self.opts.is_c23 && self.cur.text == \"constexpr\" => {", 3),
                ("while self.cur.kind == TokKind::Ident && self.opts.is_c23 && self.cur.text == \"constexpr\" {", 1),
                ("if self.opts.is_c23 && self.cur.text == \"nullptr\" => {", 1),
                ("matches!(text, \"bool\" | \"constexpr\" | \"typeof_unqual\" | \"alignas\" | \"thread_local\")", 1),
                ("if self.cur.text == \"constexpr\" => {", 0),
                ("if self.cur.text == \"nullptr\" => {", 0),
                ("\"constexpr\" | \"_BitInt\"", 0),
            ] {
                assert_eq!(
                    code_only.matches(seat).count(),
                    want,
                    "D957 的形状: {seat} 应当是 {want} 处"
                );
            }
}

#[test]
fn d943_bool_is_recognized_by_the_mode_flag_and_no_second_always_recognized_table() {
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
                ("if self.opts.is_c23 && self.cur.text == \"bool\" => {", 2),
                ("matches!(text, \"bool\" | \"constexpr\" | \"typeof_unqual\" | \"alignas\" | \"thread_local\")", 1),
                ("|| matches!(text, \"bool\")", 0),
                ("TokKind::Ident if self.cur.text == \"bool\" => {", 0),
            ] {
                assert_eq!(
                    code_only.matches(seat).count(),
                    want,
                    "D943 的形状: {seat} 应当是 {want} 处"
                );
            }
}

#[test]
fn d942_two_codes_one_seat_two_readers_and_the_kernel_attr_run_excludes_it() {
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
        ("fn d942_two_data_types_msg(", 1),
        ("fn d942_both_words_msg(", 1),
        ("fn d942_ask_auto_type_after_type(", 1),
        ("self.d942_ask_auto_type_after_type(", 2),
        ("fn d942_drain_auto_type_after_eaten(", 1),
        ("self.d942_drain_auto_type_after_eaten(", 4),
        ("\"E1184\"", 1),
        ("\"E1185\"", 1),
        ("\"complex\"", 1),
        ("pre_signed = true;", 2),
        ("self.cur.text != \"__auto_type\"", 0),
        ("while self.cur.kind == TokKind::Ident && self.cur.text == \"__auto_type\" {", 1),
        ("TokKind::Ident if self.cur.text == \"__auto_type\" => {", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D942 的形状: {seat} 应当是 {want} 处");
    }
    let seat = code_only
        .find("fn d942_ask_auto_type_after_type(")
        .expect("D942: 那一座");
    let body = &code_only[seat..seat + 900];
    for needle in [
        "\"long\"",
        "\"short\"",
        "\"signed\"",
        "\"unsigned\"",
        "\"complex\"",
        "is_long > 0",
        "signed && !unsigned",
    ] {
        assert!(body.contains(needle), "D942: 座里少了点名那一格 {needle}");
    }
}

#[test]
fn d941_one_qualifier_table_and_the_same_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let seat = code_only
        .find("fn d941_qual_token(")
        .expect("D941: token 表那一座");
    let table = &code_only[seat..seat + 420];
    for banned in ["KwRestrict", "__restrict", "_restrict", "_ms_restrict"] {
        assert!(!table.contains(banned), "D941: restrict 那一枚不许进这一臂 ({banned})");
    }
    let arm = code_only
        .find("fn d941_take_quals_ahead_of_scspec(")
        .expect("D941: 那一臂");
    let arm_body = &code_only[arm..arm + 900];
    assert_eq!(
        arm_body.matches("self.skip_ptr_qualifiers();").count(),
        1,
        "D941: 吃限定符只许走声明符那条路上同一座读者（一处调用，不多不少）"
    );
    assert!(
        arm_body.contains("let scspec_ahead = matches!(")
            && arm_body.contains("if !scspec_ahead {"),
        "D941: 「串尾站着存储类」那一格必须在吃之前判（不许先吃了再想）"
    );
    for (seat2, want) in [
        ("fn d941_take_quals_ahead_of_scspec(", 1),
        ("fn d941_qual_token(", 1),
        ("self.d941_take_quals_ahead_of_scspec()", 1),
        ("Self::d941_qual_token(self.cur.kind, &self.cur.text)", 2),
        (
            "while self.d937_take_scspec_after_type() || self.d941_take_quals_ahead_of_scspec() {}",
            1,
        ),
        ("while self.d937_take_scspec_after_type() {}", 0),
    ] {
        assert_eq!(code_only.matches(seat2).count(), want, "D941 的形状: {seat2} 应当是 {want} 处");
    }
}

#[test]
fn d929_one_seat_two_readers_and_one_copy_of_the_sentence() {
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
        ("fn d929_ask_wrong_kind(", 1),
        ("self.d929_ask_wrong_kind(", 2),
        ("defined as wrong kind of tag", 1),
        ("\"E1178\"", 1),
        ("fn defined_as_wrong_kind_of_tag_msg(", 1),
        ("d929_tag_kind.insert(", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D929 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d927_a_block_scope_static_or_register_function_asks_the_same_sentence() {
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
            "E0048".to_string(),
            1u32,
            o,
            format!("invalid storage class for function ‘{}’", nm),
        )
    };
    for (src, want) in [
        ("int f(void){ static void g(void); } void g(void){}", vec![one("g", 26)]),
        ("void g(void); int f(void){ static void g(void); }", vec![one("g", 40)]),
        ("int f(void){ static void g(void); }", vec![one("g", 26)]),
        ("int f(void){ static int g(void) { return 1; } }", vec![one("g", 25)]),
        (
            "void p(void); void p(void){ static int z; static void inner(void); z = 1; }",
            vec![one("inner", 55)],
        ),
        ("int f(void){ { static void g(void); } }", vec![one("g", 28)]),
        ("int f(void){ register void r(void); }", vec![one("r", 28)]),
        (
            "void g(void) { static void h(void); static void h(void); }",
            vec![one("h", 28), one("h", 49)],
        ),
        ("int f(void){ static void g(void) {} return 1; }", vec![one("g", 26)]),
        (
            "int f(void){ static void g(void); } int k(void){ static void g(void); }",
            vec![one("g", 26), one("g", 62)],
        ),
    ] {
        let got: Vec<_> = read(src).into_iter().filter(|d| d.0 == "E0048").collect();
        assert_eq!(got, want, "D927: 那一句不符: {src}");
    }
}

#[test]
fn d927_a_block_scope_function_with_a_legal_storage_class_asks_nothing() {
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| d.msg.clone())
            .filter(|m| m.contains("storage class"))
            .collect()
    };
    for src in [
        "int f(void){ extern void g(void); }",
        "int f(void){ void g(void); }",
        "int f(void){ static int v; return v; }",
        "int f(void){ static void (*p)(void); }",
        "static void g(void);",
        "void g(void); int f(void){ void g(void); }",
    ] {
        assert!(read(src).is_empty(), "D927 反面: 本座多问了一句: {src} ⇒ {:?}", read(src));
    }
}

#[test]
fn d927_the_block_scope_arm_lives_in_the_same_seat_and_reuses_the_same_copy() {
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
        ("fn ask_file_scope_register(", 1),
        ("Some(SpecStorageClass::Static) | Some(SpecStorageClass::Register)", 1),
        ("invalid storage class for function ‘{}’", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D927 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d923_the_function_side_storage_question_is_one_directional() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let two = |c: &str, l: u32, o: u32, m: String| (c.to_string(), l, o, m);
    for (src, o, no, ty) in [
        ("void f(void); static void f(void);", 27, 6, "void(void)"),
        ("void f(void); static void f(void) {}", 27, 6, "void(void)"),
        ("void f(int); static void f(int); void f(int){}", 26, 6, "void(int)"),
        ("void f(void); void f(void); static void f(void);", 41, 20, "void(void)"),
        ("extern void f(void); static void f(void);", 34, 13, "void(void)"),
    ] {
        let want = vec![
            two(
                "E1177",
                1,
                o,
                "static declaration of \u{2018}f\u{2019} follows non-static declaration"
                    .to_string(),
            ),
            two(
                "E1167",
                1,
                no,
                format!("previous declaration of \u{2018}f\u{2019} with type \u{2018}{ty}\u{2019}"),
            ),
        ];
        assert_eq!(read(src), want, "D923: 单向那一问两句不符: {src}");
    }
}

#[test]
fn d923_the_function_side_asks_nothing_the_other_way() {
    let ask = |src: &str| -> Vec<String> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| d.msg.clone())
            .filter(|m| m.contains("declaration of"))
            .collect()
    };
    for src in [
        "static void f(void); void f(void);",
        "static void f(void); void f(void) {}",
        "void f(void); extern void f(void);",
        "static inline int f(void){return 1;} int f(void);",
        "static void f(void); inline void f(void);",
        "static void f(void); void f(void); static void f(void);",
        "static void f(void); extern void f(void);",
        "static void f(void); extern void f(void); void f(void){}",
        "static void f(void); static void f(void);",
    ] {
        assert!(ask(src).is_empty(), "D923 反面: 本座多问了一句: {src} ⇒ {:?}", ask(src));
    }
}

#[test]
fn d923_a_function_body_local_declaration_does_not_erase_the_static_bit() {
    // 收口（`d895_check_decl`）跑在函数体**之后**：体内任何一枚局部声明都会把
    // `decl_storage` 洗成「非 static」。记账必须读声明自己的 `is_static`，
    // 否则 `static inline int f(void){ int y; } static int f(void);` 假报 E1177
    // ——内核 TU（`class_raw_spinlock_*` 一族）上 42 处，见
    // docs/design/alloc-arena-interning-plan.md §8.10。
    let ask = |src: &str| -> Vec<String> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| format!("{}: {}", d.code, d.msg))
            .filter(|m| m.contains("declaration of"))
            .collect()
    };
    for src in [
            "static inline int f(void){ int y = 1; return y; } static inline int f(void);",
            "static inline int f(void){ struct S { int a; } s; (void)s; return 0; } static int f(void);",
            "static int v = ({ int y = 1; y; }); static int v;",
            "static void f(void){ extern int g; (void)g; } static void f(void);",
        ] {
            assert!(ask(src).is_empty(), "D923: 体内局部声明不许抹掉 static: {src} ⇒ {:?}", ask(src));
        }
}

#[test]
fn d924_a_bare_extern_declaration_keeps_the_static_bit() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let two = |c: &str, l: u32, o: u32, m: String| (c.to_string(), l, o, m);
    for (src, code, o, no, word) in [
        ("static int v; extern int v; int v;", "E1176", 33, 26, "declaration"),
        ("static int v; extern int v; int v = 1;", "E1176", 33, 26, "declaration"),
        (
            "static int v; extern int v; extern int v; int v;",
            "E1176",
            47,
            40,
            "declaration",
        ),
        ("static int v; extern int v = 1; int v;", "E1176", 37, 26, "definition"),
        ("int v; extern int v; static int v;", "E1177", 33, 19, "declaration"),
    ] {
        let (head, tail) = if code == "E1176" {
            ("non-static declaration", "")
        } else {
            ("static declaration", "non-")
        };
        let want = vec![
            two(
                code,
                1,
                o,
                format!("{head} of \u{2018}v\u{2019} follows {tail}static declaration"),
            ),
            two(
                "E1167",
                1,
                no,
                format!("previous {word} of \u{2018}v\u{2019} with type \u{2018}int\u{2019}"),
            ),
        ];
        assert_eq!(read(src), want, "D924: 两句不符: {src}");
    }
}

#[test]
fn d924_the_sticky_bit_must_not_ask_the_third_time() {
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) =
            super::parse_with_opts(src.as_bytes(), "t.c", super::ParseOptions::default());
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| d.msg.clone())
            .collect()
    };
    for src in [
        "static int v; extern int v; static int v;",
        "static int v; extern int v;",
        "static int v; extern int v; extern int v;",
        "static void f(void); void f(void); static void f(void);",
    ] {
        assert!(read(src).is_empty(), "D924 反面: 沿用之后仍过拒: {src} ⇒ {:?}", read(src));
    }
}

#[test]
fn d902_tag_defined_twice_in_one_scope_asks_the_measured_sentences() {
    let read = |src: &str, c23: bool| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: c23,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let two = |c: &str, l: u32, o: u32, m: String| (c.to_string(), l, o, m);
    let old_wording =
        |nm: &str, l: u32, o: u32, nl: u32, no: u32| -> Vec<(String, u32, u32, String)> {
            vec![
                two("E1174", l, o, format!("redefinition of ‘{}’", nm)),
                two("E1175", nl, no, "originally defined here".to_string()),
            ]
        };
    for (src, nm, l, o, nl, no) in [
        ("struct S { int a; }; struct S { int a; };", "struct S", 1, 29, 1, 8),
        ("union U { int a; }; union U { int a; };", "union U", 1, 27, 1, 7),
        ("struct S { int a; }; struct S { int a; } v;", "struct S", 1, 29, 1, 8),
        ("struct S { int a; } v; struct S { int a; };", "struct S", 1, 31, 1, 8),
        ("struct S { int a; }; const struct S { int a; } w;", "struct S", 1, 35, 1, 8),
        ("union U { int a; }; union U { int a; } u;", "union U", 1, 27, 1, 7),
        ("struct S { int a; }; struct S s; struct S { int a; };", "struct S", 1, 41, 1, 8),
        ("struct S; struct S { int a; }; struct S { int a; };", "struct S", 1, 39, 1, 18),
    ] {
        assert_eq!(
            read(src, false),
            old_wording(nm, l, o, nl, no),
            "D902: C17 及以前那一句: {src}"
        );
    }
    let mut g4 = old_wording("struct S", 1, 31, 1, 8);
    g4.push(two("E0007", 1, 44, "conflicting types for ‘v’; have ‘struct S’".to_string()));
    g4.push(two(
        "E1167",
        1,
        21,
        "previous declaration of ‘v’ with type ‘struct S’".to_string(),
    ));
    assert_eq!(
        read("struct S { int a; } v; struct S { int a; } v;", false),
        g4,
        "D922: G4 C17 及以前四句"
    );
    let mut g5 = old_wording("struct S", 1, 47, 1, 16);
    g5.push(two("E0007", 1, 60, "conflicting types for ‘T’; have ‘struct S’".to_string()));
    g5.push(two(
        "E1167",
        1,
        29,
        "previous declaration of ‘T’ with type ‘T’ {aka ‘struct S’}".to_string(),
    ));
    assert_eq!(
        read("typedef struct S { int a; } T; typedef struct S { int a; } T;", false),
        g5,
        "D922: G5 C17 及以前四句"
    );
    assert_eq!(
        read("struct S { int a; }; struct S { int a; }; struct S { int a; };", false),
        vec![
            two("E1174", 1, 29, "redefinition of ‘struct S’".to_string()),
            two("E1175", 1, 8, "originally defined here".to_string()),
            two("E1174", 1, 50, "redefinition of ‘struct S’".to_string()),
            two("E1175", 1, 29, "originally defined here".to_string()),
        ],
        "D902: 本册每次问也每次挪"
    );
    let diff = "struct S { int a; }; struct S { int b; };";
    assert_eq!(read(diff, false), old_wording("struct S", 1, 29, 1, 8), "D902: 早档成员也不同");
    assert_eq!(
        read(diff, true),
        vec![
            two("E1174", 1, 29, "redefinition of struct or union ‘struct S’".to_string()),
            two("E1175", 1, 8, "originally defined here".to_string()),
        ],
        "D902: C23 的 `redefinition of struct or union`"
    );
    let nested = "struct O { struct I { int x; } i; }; struct I { int y; };";
    assert_eq!(
        read(nested, false),
        old_wording("struct I", 1, 45, 1, 19),
        "D902: 早档的嵌套 tag"
    );
    assert_eq!(
        read(nested, true),
        vec![
            two("E1174", 1, 45, "redefinition of struct or union ‘struct I’".to_string()),
            two("E1175", 1, 19, "originally defined here".to_string()),
        ],
        "D902: C23 的嵌套 tag 也照问（成员不同）"
    );
}

#[test]
fn d902_redundant_tag_and_other_scopes_ask_nothing() {
    let read = |src: &str, c23: bool| -> Vec<(String, u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: c23,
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
        "struct S { int a; }; struct S { int a; };",
        "union U { int a; }; union U { int a; };",
        "struct S { int a; } v; struct S { int a; } v;",
        "typedef struct S { int a; } T; typedef struct S { int a; } T;",
        "struct S { int a; }; struct S { int a; } v;",
        "struct S { int a; }; struct S s; struct S { int a; };",
        "struct S; struct S { int a; }; struct S { int a; };",
        "struct S { int a; }; struct S { int a; }; struct S { int a; };",
        "struct O { struct I { int x; } i; }; struct I { int x; };",
    ] {
        assert_eq!(read(src, true), Vec::new(), "D902: C23 的冗余重定义不许问: {src}");
    }
    for src in [
        "void f(void){ struct L { int a; }; } void g(void){ struct L { int a; }; }",
        "struct S { int a; }; typedef struct S S; typedef struct S S;",
        "struct S { int a; }; struct S *p;",
    ] {
        assert_eq!(read(src, false), Vec::new(), "D902: 早档也不许问这一族: {src}");
        assert_eq!(read(src, true), Vec::new(), "D902: C23 也不许问这一族: {src}");
    }
}

#[test]
fn d902_two_codes_one_seat_and_the_note_moves() {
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
        ("\"E1174\"", 1),
        ("\"E1175\"", 1),
        ("originally defined here", 1),
        ("redefinition of struct or union", 1),
        ("fn d902_note_tag_def(", 1),
        ("self.d902_note_tag_def(", 1),
        ("fn d902_field_sig(", 1),
        ("d902_tag_defs.insert(", 1),
        ("d902_tag_defs.get(", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D902 的形状: {seat} 应当是 {want} 处");
    }
}

#[test]
fn d900_two_definitions_ask_gccs_redefinition_and_the_note() {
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
        (
            "int v = 1; int v = 2;",
            vec![
                ("E1173", 1u32, 16u32, "redefinition of ‘v’"),
                ("E1167", 1, 5, "previous definition of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "int v = 1; int v = 1;",
            vec![
                ("E1173", 1, 16, "redefinition of ‘v’"),
                ("E1167", 1, 5, "previous definition of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "void f(void) {} void f(void) {}",
            vec![
                ("E1173", 1, 22, "redefinition of ‘f’"),
                ("E1167", 1, 6, "previous definition of ‘f’ with type ‘void(void)’"),
            ],
        ),
        (
            "int f(void) {} int f(void) {}",
            vec![
                ("E1173", 1, 20, "redefinition of ‘f’"),
                ("E1167", 1, 5, "previous definition of ‘f’ with type ‘int(void)’"),
            ],
        ),
        (
            "static int v = 1; static int v = 2;",
            vec![
                ("E1173", 1, 30, "redefinition of ‘v’"),
                ("E1167", 1, 12, "previous definition of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "const int v = 1; const int v = 2;",
            vec![
                ("E1173", 1, 28, "redefinition of ‘v’"),
                ("E1167", 1, 11, "previous definition of ‘v’ with type ‘int’"),
            ],
        ),
        (
            "int v[2] = {1,2}; int v[2] = {3,4};",
            vec![
                ("E1173", 1, 23, "redefinition of ‘v’"),
                ("E1167", 1, 5, "previous definition of ‘v’ with type ‘int[2]’"),
            ],
        ),
        (
            "struct S { int a; } v = {1}; struct S { int a; } v = {2};",
            vec![
                ("E1173", 1, 50, "redefinition of ‘v’"),
                ("E1167", 1, 21, "previous definition of ‘v’ with type ‘struct S’"),
            ],
        ),
        (
            "int f() { return 1; } int f() { return 2; }",
            vec![
                ("E1173", 1, 27, "redefinition of ‘f’"),
                ("E1167", 1, 5, "previous definition of ‘f’ with type ‘int(void)’"),
            ],
        ),
    ] {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(c, l, o, m)| (c.to_string(), *l, *o, m.to_string()))
            .collect();
        assert_eq!(read(src), want, "D900: 两枚定义那两句整串钉: {src}");
    }
    assert_eq!(
        read("int v = 1; int v = 2; int v = 3;"),
        vec![
            ("E1173".to_string(), 1, 16, "redefinition of ‘v’".to_string()),
            (
                "E1167".to_string(),
                1,
                5,
                "previous definition of ‘v’ with type ‘int’".to_string()
            ),
            ("E1173".to_string(), 1, 27, "redefinition of ‘v’".to_string()),
            (
                "E1167".to_string(),
                1,
                5,
                "previous definition of ‘v’ with type ‘int’".to_string()
            ),
        ],
        "D900: 第二轮的伴句仍点第一枚"
    );
}

#[test]
fn d900_a_definition_beside_a_declaration_asks_nothing() {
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
        "int v = 1; int v;",
        "int v; int v = 1;",
        "int f(void); int f(void) {}",
        "int f(void) {} int f(void);",
        "void f(); void f() {}",
        "int v; int v;",
        "void f(void) {} void f(void);",
        "int v = 1; void f(void) { int v = 2; }",
        "int v = 1; void f(void) { int v = 1; return; }",
    ] {
        assert_eq!(read(src), Vec::new(), "D900: 本座一句都不许多: {src}");
    }
}

#[test]
fn d900_one_code_one_copy_and_the_arm_sits_in_the_same_seat() {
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
        ("\"E1173\"", 1),
        ("redefinition of ‘", 2),
        ("if !d919_clash && prev.3 && new_is_def && matches!(", 1),
        ("fn d900_", 0),
        ("v.init.is_some(),", 2),
        ("f.body.is_some(),", 1),
        ("f.body.is_some() && !self.gnu89_inline_only_decl(f),", 2),
    ] {
        assert_eq!(
            count_source_tokens(&code_only, seat),
            want,
            "D900 的形状: {seat} 应当是 {want} 处"
        );
    }
}

#[test]
fn d899_top_level_qualifier_conflict_asks_the_two_sentences() {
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
        // Q1
        (
            "const int v; int v;",
            vec![
                ("E1172", 1, 18, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 11, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q2
        (
            "int v; const int v;",
            vec![
                ("E1172", 1, 18, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 5, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q3
        (
            "volatile int v; int v;",
            vec![
                ("E1172", 1, 21, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 14, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q8
        (
            "int v; extern const int v;",
            vec![
                ("E1172", 1, 25, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 5, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q14
        (
            "int v; unsigned int v;",
            vec![
                ("E0007", 1, 21, "conflicting types for ‘v’; have ‘unsigned int’".to_string()),
                ("E1167", 1, 5, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q19
        (
            "const int v = 1; int v = 2;",
            vec![
                ("E1172", 1, 22, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 11, "previous definition of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q20
        (
            "volatile int v; const int v;",
            vec![
                ("E1172", 1, 27, "conflicting type qualifiers for ‘v’".to_string()),
                ("E1167", 1, 14, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        // Q22
        (
            "struct S { int a; }; const struct S v; struct S v;",
            vec![
                ("E1172", 1, 49, "conflicting type qualifiers for ‘v’".to_string()),
                (
                    "E1167",
                    1,
                    37,
                    "previous declaration of ‘v’ with type ‘const struct S’".to_string(),
                ),
            ],
        ),
    ] {
        let got = read(src);
        let want: Vec<(String, u32, u32, String)> = want
            .into_iter()
            .map(|(c, l, k, m)| (c.to_string(), l, k, m))
            .collect();
        assert_eq!(got, want, "D899: 整串不同:\n{src}");
    }
}

#[test]
fn d899_same_qualifiers_and_the_function_slots_ask_nothing() {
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
        "const int v; const int v;",
        "int v; int v;",
        "const int f(void); int f(void) { return 1; }",
        "int f(const int x); int f(int x) { return x; }",
        "_Atomic int v; _Atomic int v;",
        "const unsigned long a[2][2]; extern typeof(a) a;",
        "const int v; extern typeof(v) v;",
        "const int a[3]; typeof(a) a;",
        "struct S { int a; }; const struct S v; typeof(v) v;",
        "const int v; extern const int v;",
    ] {
        assert_eq!(read(src), Vec::new(), "D899: 本座一句都不许多: {src}");
    }
    assert_eq!(
        read("int v; extern typeof(v) const v;"),
        vec![
            ("E1172".to_string(), 1, 31, "conflicting type qualifiers for ‘v’".to_string()),
            (
                "E1167".to_string(),
                1,
                5,
                "previous declaration of ‘v’ with type ‘int’".to_string()
            ),
        ],
        "D899: `typeof` 带来与写下的叠加都要进同一张账"
    );
}

#[test]
fn d899_one_code_one_copy_and_one_change_point() {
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
        ("E1172", 1),
        ("conflicting type qualifiers", 1),
        ("&mut self.d899_main_quals,", 1),
        ("&mut self.d896_main,", 1),
        ("fn d899_qual_pre(", 1),
        ("fn d899_note_keeps_qual(", 1),
        ("d899_main_quals", 6),
        ("d899_typeof_quals", 6),
        ("fn d899_effective_quals(", 1),
        ("self.d899_effective_quals(", 1),
        ("fn d899_with_typeof(", 1),
        ("self.d899_with_typeof(", 4),
        ("fn d899_written_quals(", 1),
        ("self.d899_written_quals(", 4),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D899 的形状: {seat}");
    }
}

/// 🔴 `D958`（`nullptr_t` 那一面）正面本：`<stddef.h>` 的那几张 typedef 名**不是**编译器内置的类型名 ——
/// 八形在**两把旗**下读数逐枚相同（`nullptr_t`/`size_t`/`wchar_t` 都不跟档位 ⇒ 无档位线，与 🟢 `D957`
/// 的 `constexpr`/`nullptr` 不同）。抄本取本站现量（宿主同形那句的**措辞**差在 ⚪ `D955` 那一户：
/// gcc `unknown type name ‘nullptr_t’`、本站 `unknown type or typedef 'nullptr_t'`；落点逐枚同位）。
/// 修前这八形里 `nullptr_t` 六形 + `size_t` 一枚全部 `rc=0` **落产物** = 假收非法程序（🔴 红线）。
#[test]
fn d965_the_stddef_typedef_names_are_not_builtin_types() {
    let read = |src: &str, c23: bool| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: c23,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Note => "note",
                    _ => "warning",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    for (src, want) in [
            ("nullptr_t p;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'nullptr_t'".to_string())]),
            ("nullptr_t f(void);", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'nullptr_t'".to_string()), ("error".to_string(), 1u32, 12u32, "expected type, got LParen".to_string()), ("error".to_string(), 1u32, 17u32, "expected identifier, got RParen".to_string())]),
            ("int main(void){ nullptr_t p = 0; return 0; }", vec![("error".to_string(), 1u32, 17u32, "‘nullptr_t’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 17u32, "each undeclared identifier is reported only once for each function it appears in".to_string()), ("error".to_string(), 1u32, 27u32, "expected ';', got Ident".to_string()), ("error".to_string(), 1u32, 29u32, "expected expression, got Assign".to_string())]),
            ("typedef nullptr_t N;", vec![("error".to_string(), 1u32, 9u32, "unknown type or typedef 'nullptr_t'".to_string())]),
            ("struct S { nullptr_t p; };", vec![("error".to_string(), 1u32, 12u32, "unknown type or typedef 'nullptr_t'".to_string())]),
            ("int main(void){ return (int)sizeof(nullptr_t) == 8; }", vec![("error".to_string(), 1u32, 36u32, "‘nullptr_t’ undeclared (first use in this function)".to_string()), ("note".to_string(), 1u32, 36u32, "each undeclared identifier is reported only once for each function it appears in".to_string())]),
            ("size_t p;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'size_t'".to_string())]),
            ("wchar_t c;", vec![("error".to_string(), 1u32, 1u32, "unknown type or typedef 'wchar_t'".to_string())]),
        ] {
            for c23 in [true, false] {
                let mode = if c23 { "gnu23" } else { "gnu89" };
                assert_eq!(read(src, c23), want, "D965 正面本 [{mode}]: {src}");
                assert!(
                    read(src, c23).iter().any(|d| d.0 == "error"),
"D965 正面本 [{mode}]：这一形必须问出硬错（白送名册回来就是假收）：{src}"
                );
            }
        }
}

/// 🔴 `D958` 反面本：摘掉内置名册**不许顺手关掉**真正带进来名字的那几侧 ——
/// 用户自己 `typedef`、记录 typedef、普通指针初始化（`__SIZE_TYPE__` 那一族由预处理负责，见腿里 `ZJ13`）。
/// 宿主 15.3.0 四形 `rc=0` 落产物（`.work_tmp/st_d937/json_forms_zj_gnu23.jsonl` 的 `SAME`），
/// 本站读数零句。把尺子反着钉一次，免得下一位「顺手」把它们一起摘掉。
#[test]
fn d965_the_names_brought_in_by_headers_or_typedef_are_still_types() {
    let read = |src: &str| -> Vec<String> {
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", Default::default());
        diags.iter().map(|d| d.msg.clone()).collect()
    };
    for src in [
        "typedef unsigned long size_t; size_t p; int main(void){ return sizeof p != 8; }",
        "typedef struct S { int a; } T; T v; int main(void){ return sizeof v != 4; }",
        "int main(void){ void *p = 0; return p == 0; }",
    ] {
        assert_eq!(
            read(src),
            Vec::<String>::new(),
            "D965 反面本：这一形两侧都收，本站不许问句：{src}",
        );
    }
}

/// 🔴 `D958` 形状本：`Parser::new` 里那五枚内置 typedef 插入（`nullptr_t` + LP64/ILP32 两档的
/// `size_t`/`ptrdiff_t`/`intptr_t`/`uintptr_t`）一枚都不许留；而 `ptrdiff_ty` 那一枚
/// **ABI 读者**（`typedefs.get("ptrdiff_t")` 带 fallback）仍在 —— 它问的是「差值类型是几」，
/// 不是「这个名字算不算类型」，两格判据不许并。
#[test]
fn d965_the_builtin_typedef_roster_is_empty_but_the_abi_reader_stays() {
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
        (r#".insert("nullptr_t".to_string()"#, 0),
        (r#"p.typedefs.insert("size_t""#, 0),
        (r#"p.typedefs.insert("ptrdiff_t""#, 0),
        (r#"p.typedefs.insert("intptr_t""#, 0),
        (r#"p.typedefs.insert("uintptr_t""#, 0),
        (r#"self.typedefs.get("ptrdiff_t")"#, 1),
    ] {
        assert_eq!(count_source_tokens(&code_only, seat), want, "形状变了：{seat} 期望 {want} 处");
    }
}

/// 🔴 `D954` 正面本（pre-C99 那一档老式名字表**合法**）：抄本逐枚取宿主 gcc 15.3.0 现量
/// （机读尺 `.work_tmp/st_d937/probe_post_zk.json` / `probe_post_zn.json` / `probe_post_zl.json`
/// 的 `-std=gnu89` 与 `-std=c89` 两轮，两档逐枚同 ⇒ 一枚闸门管两档；生成器 `gen_d954.py`）。
/// 判据一格：`-std=c89`/`-std=gnu89` 里 `int f(x) { … }` 的名字表是**合法语法** ⇒
/// · **定义侧**：`type of ‘NAME’ defaults to ‘int’` 一句**不问**（实测 ZK1-ZK4、ZL2/ZL4-ZL6、ZN6
///   全空串，`rc=0` **落产物**；从前本站交 error 且 `rc=1` 不落 ⇒ 红线**过拒真程序**）；
/// · **声明侧**：`parameter names (without types)` 那一句还在、落点还在本行第 1 列，
///   但档位由 error 降成 **warning** 且落产物（实测 ZN1-ZN5/ZN7，指针 declarator 那一臂 ZN1 同）。
/// `int f(bool)`（ZK2）在 pre-C99 里 `bool` 不是类型词 ⇒ 就是一枚普通形参名，同一判据（🟢 `D943` 上旗后照出）。
/// 界外一枚不许跟着问：`old-style function definition` 那一句按 `is_c23` 走，实测 gcc 在 pre-C99 默认不开。
#[test]
fn d954_the_pre_c99_mode_asks_nothing_of_a_kr_name_list_definition_and_warns_of_a_declaration() {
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
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Warning => "warning",
                    crate::diagnostics::Severity::Note => "note",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
            ("ZK1", r#"int f(x) { return 0; }"#, &[]),
            ("ZK2", r#"int g(bool) { return 0; }"#, &[]),
            ("ZK3", r#"const int h(zz) { return 0; }"#, &[]),
            ("ZK4", r#"int k(a, b) { return 0; }"#, &[]),
            ("ZK5", r#"int m(x) int x; { return x; }"#, &[]),
            ("ZL2", r#"int f(x, y) int y; { return y; }"#, &[]),
            ("ZL4", r#"int f(x) { return x + 1; }"#, &[]),
            ("ZL5", r#"int f(void) { return 0; } int g(a) { return a; }"#, &[]),
            ("ZL6", r#"typedef int I; I f(a) { return a; }"#, &[]),
            ("ZN1", r#"void (*g)(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN2", r#"int f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN3", r#"void g(a, b);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN4", r#"typedef int I; I f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN5", r#"static int f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN6", r#"int f(void); int g(a) { return a; }"#, &[]),
            ("ZN7", r#"int f(a, b) ; void h(void) { }"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
        ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "D954 正面本 [gnu89]: {tag} {src}");
    }
}

/// 🔴 `D954` 的**严格档**那一臂（`-std=c89`，不带 GNU 扩展）：同一枚闸门必须两档同判 ⇒
/// 抄本取 `-std=c89` 那轮现量，逐枚与上面那圈同（生成器核过：两档抄本逐枚逐字同）。
/// 这一本不是重复立户：它钉的是「闸门读 `c89_mode` 而不是只读 `is_gnu`」那一格。
#[test]
fn d954_the_strict_c89_spelling_takes_the_same_gate_as_gnu89() {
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
            .map(|d| {
                let kind = match d.sev {
                    crate::diagnostics::Severity::Error => "error",
                    crate::diagnostics::Severity::Warning => "warning",
                    crate::diagnostics::Severity::Note => "note",
                };
                (kind.to_string(), d.span.line, d.span.col, d.msg.clone())
            })
            .collect()
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
            ("ZK1", r#"int f(x) { return 0; }"#, &[]),
            ("ZK2", r#"int g(bool) { return 0; }"#, &[]),
            ("ZK3", r#"const int h(zz) { return 0; }"#, &[]),
            ("ZK4", r#"int k(a, b) { return 0; }"#, &[]),
            ("ZK5", r#"int m(x) int x; { return x; }"#, &[]),
            ("ZL2", r#"int f(x, y) int y; { return y; }"#, &[]),
            ("ZL4", r#"int f(x) { return x + 1; }"#, &[]),
            ("ZL5", r#"int f(void) { return 0; } int g(a) { return a; }"#, &[]),
            ("ZL6", r#"typedef int I; I f(a) { return a; }"#, &[]),
            ("ZN1", r#"void (*g)(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN2", r#"int f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN3", r#"void g(a, b);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN4", r#"typedef int I; I f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN5", r#"static int f(a);"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN6", r#"int f(void); int g(a) { return a; }"#, &[]),
            ("ZN7", r#"int f(a, b) ; void h(void) { }"#, &[("warning", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
        ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "D954 严格档本 [c89]: {tag} {src}");
    }
}

/// 🔴 `D954` 反向锚（不留空臂）：档界另一侧**照旧问** —— 同一批形在 `-std=c17`（`c89_mode: false`）
/// 逐枚交回 🟢 `D838`/🟢 `D842` 那两句 error，一字不改 ⇒ 本站只降档、不撤判据。
/// 抄本取 `-std=c17` 那轮现量（与 🟢 `D838`/`D842` 的旧本同源同读法 ⇒ 两本互证）。
/// C23 档在它**之前**多一句 `old-style function definition`（`is_c23: true` 那一臂，抄本取 `-std=gnu23`）。
#[test]
fn d954_the_c99_and_later_modes_keep_asking_both_sentences() {
    let read = |src: &str, c23: bool| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: c23,
            c89_mode: false,
            allow_implicit_int: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
            ("ZK1", r#"int f(x) { return 0; }"#, &[("error", 1, 5, "type of ‘x’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZK2", r#"int g(bool) { return 0; }"#, &[("error", 1, 5, "type of ‘bool’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZK3", r#"const int h(zz) { return 0; }"#, &[("error", 1, 11, "type of ‘zz’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZK4", r#"int k(a, b) { return 0; }"#, &[("error", 1, 5, "type of ‘a’ defaults to ‘int’ [-Wimplicit-int]"), ("error", 1, 5, "type of ‘b’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZK5", r#"int m(x) int x; { return x; }"#, &[]),
            ("ZL2", r#"int f(x, y) int y; { return y; }"#, &[("error", 1, 5, "type of ‘x’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZL4", r#"int f(x) { return x + 1; }"#, &[("error", 1, 5, "type of ‘x’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZL5", r#"int f(void) { return 0; } int g(a) { return a; }"#, &[("error", 1, 31, "type of ‘a’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZL6", r#"typedef int I; I f(a) { return a; }"#, &[("error", 1, 18, "type of ‘a’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZN1", r#"void (*g)(a);"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN2", r#"int f(a);"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN3", r#"void g(a, b);"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN4", r#"typedef int I; I f(a);"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN5", r#"static int f(a);"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
            ("ZN6", r#"int f(void); int g(a) { return a; }"#, &[("error", 1, 18, "type of ‘a’ defaults to ‘int’ [-Wimplicit-int]")]),
            ("ZN7", r#"int f(a, b) ; void h(void) { }"#, &[("error", 1, 1, "parameter names (without types) in function declaration [-Wdeclaration-missing-parameter-type]")]),
        ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src, false), want, "D954 反向本 [c17]: {tag} {src}");
    }
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZK1",
            r#"int f(x) { return 0; }"#,
            &[
                ("warning", 1, 5, "old-style function definition [-Wold-style-definition]"),
                ("error", 1, 5, "type of ‘x’ defaults to ‘int’ [-Wimplicit-int]"),
            ],
        ),
        ("ZK2", r#"int g(bool) { return 0; }"#, &[]),
        (
            "ZK3",
            r#"const int h(zz) { return 0; }"#,
            &[
                ("warning", 1, 11, "old-style function definition [-Wold-style-definition]"),
                ("error", 1, 11, "type of ‘zz’ defaults to ‘int’ [-Wimplicit-int]"),
            ],
        ),
        (
            "ZK4",
            r#"int k(a, b) { return 0; }"#,
            &[
                ("warning", 1, 5, "old-style function definition [-Wold-style-definition]"),
                ("error", 1, 5, "type of ‘a’ defaults to ‘int’ [-Wimplicit-int]"),
                ("error", 1, 5, "type of ‘b’ defaults to ‘int’ [-Wimplicit-int]"),
            ],
        ),
        (
            "ZK5",
            r#"int m(x) int x; { return x; }"#,
            &[("warning", 1, 5, "old-style function definition [-Wold-style-definition]")],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src, true), want, "D954 反向本 [gnu23]: {tag} {src}");
    }
}

/// 🔴 `D954` 形状本：那一圈的两处按档降必须**各只有一座**，且两枚码仍一处分配。
/// 钉的是「档位归发射位」——别处再抄一份 `c89_mode` 判断即红。
#[test]
fn d954_the_c89_gate_sits_in_the_two_emission_sites_only() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (needle, want) in [
        // 声明侧：`-fpermissive` 与 pre-C99 共用同一臂（不许各写一份 warn/err 分岔）。
        // 注：赋值的 `ic_assign`/`ic_init` 新户**不读**这枚旗（那一格的级别恒为
        // warning，见 `d1005_ask_assign`）⇒ 仍为 1，不增灶。
        ("if self.opts.permissive || self.opts.c89_mode {", 1),
        // 定义侧：那一问在 pre-C99 整个不问（一座一个 return，不许逐名判断）
        ("if self.opts.c89_mode {\n            return;", 1),
        ("\"E1153\"", 1),
        ("\"E1154\"", 1),
        ("\"W0032\"", 1),
        ("\"W0033\"", 1),
    ] {
        assert_eq!(
            code_only.matches(needle).count(),
            want,
            "D954 形状变了：{needle:?} 期望 {want} 处"
        );
    }
}

/// 🔴 `D966` 正面本（C99 那一档）：说明符串只剩**限定符**时必须走 🟢 `D721` 那一臂。抄本取宿主 gcc 15.3.0 的 `-std=c17` 现量（`.work_tmp/st_d937/probe_green_zo.json`/`probe_green_zp.json`，生成器 `gen_d966.py` ⇒ 本站侧一枚不许多一句、不许少一句）。
/// 判据一格：`const c;`／`volatile w;`／块作用域 `const auto_local = 1;`／形参位 `int f(const x)`／声明位 `void g(const a);`
/// ⇒ 一句 `type defaults to ‘int’ in declaration of ‘NAME’ [-Wimplicit-int]`，落点是**名子那一枚 token**（`1:7`/`1:10`/`1:13`/`1:14`/`1:20`）。
/// 修前本站落 `unknown type or typedef 'NAME'`，形参位还带四句 cascade（`expected type, got LBrace/KwReturn/Number/RBrace`）。
/// 界外一枚都不许跟着改：`unsigned u;`／`signed v;`／`const int k;`／`int f(unsigned x)`／`int f(int x)`（两档全 SAME）。
/// 读者尺：与尺面 `-std=c17` 同旗（`is_c23: false`、`c89_mode: false`、两枚 allow_* 都 false）—— 抄本来自 CLI 现量。
#[test]
fn d966_the_qualifier_only_declarator_takes_the_implicit_int_arm() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: false,
            allow_implicit_int: false,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZO1",
            r#"int f(const x) { return 0; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZO2",
            r#"int f(volatile y) { return 0; }"#,
            &[("error", 1, 16, "type defaults to ‘int’ in declaration of ‘y’ [-Wimplicit-int]")],
        ),
        (
            "ZO5",
            r#"void g(const a);"#,
            &[("error", 1, 14, "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]")],
        ),
        (
            "ZO11",
            r#"int f(const x) { return x; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZP1",
            r#"const c;"#,
            &[("error", 1, 7, "type defaults to ‘int’ in declaration of ‘c’ [-Wimplicit-int]")],
        ),
        (
            "ZP3",
            r#"static s;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘s’ [-Wimplicit-int]")],
        ),
        (
            "ZP4",
            r#"volatile w;"#,
            &[("error", 1, 10, "type defaults to ‘int’ in declaration of ‘w’ [-Wimplicit-int]")],
        ),
        (
            "ZP6",
            r#"int f(const x);"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZP10",
            r#"int h(void){ const auto_local = 1; return 0; }"#,
            &[(
                "error",
                1,
                20,
                "type defaults to ‘int’ in declaration of ‘auto_local’ [-Wimplicit-int]",
            )],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(
            read(src),
            want,
            "D966 d966_the_qualifier_only_declarator_takes_the_implicit_int_arm: {tag} {src}"
        );
    }
}

/// 🔴 `D966` 同一枚判据的 C23 那一把旗：本枚与 `is_c23` **无关** ⇒ 同一批形在 `-std=gnu23` 逐枚同读（抄本取 `probe_green_zo.json` 的 `gnu23` 轮）。
/// 这一本钉的是「别把限定符那一臂与 🟢 `D957` 的按档关键字表并在一起」—— 那一族旗在本枚一枚都不许动。
#[test]
fn d966_the_c23_spelling_takes_the_same_qualifier_only_arm() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            c89_mode: false,
            allow_implicit_int: false,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZO1",
            r#"int f(const x) { return 0; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZO2",
            r#"int f(volatile y) { return 0; }"#,
            &[("error", 1, 16, "type defaults to ‘int’ in declaration of ‘y’ [-Wimplicit-int]")],
        ),
        (
            "ZO5",
            r#"void g(const a);"#,
            &[("error", 1, 14, "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]")],
        ),
        (
            "ZO11",
            r#"int f(const x) { return x; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(
            read(src),
            want,
            "D966 d966_the_c23_spelling_takes_the_same_qualifier_only_arm: {tag} {src}"
        );
    }
}

/// 🟢 `D968` 站已收掉 pre-C99 那一半 ⇒ 🟢 `D966` 这本「界外（现量仍问）」按「哨兵只搬组、不改期望」让位：
/// 那八形（`ZO1`/`ZO2`/`ZO5`/`ZO11`/`ZP1`/`ZP3`/`ZP4`/`ZP10`）的 `gnu89` 面搬进 🟢 `D968` 的正面本
/// （`d968_pre_c99_asks_no_implicit_int_sentence`），🟢 `D966` 只管 C99+ 走哪一臂。
#[test]
fn d966_the_pre_c99_book_moved_to_d968() {
    let code = crate::parser::PARSER_SOURCE;
    let gone = ["界外那一臂", "（不许越界）"].concat();
    assert!(!code.contains(gone.as_str()));
    assert!(code.contains("\nfn d968_pre_c99_asks_no_implicit_int_sentence() {"));
}

/// 🔴 `D966` 形状本：那一枚新臂只许一座、旧三臂的 `specifiers_only && peek_decl_context()` 一字不许动。
/// 钉的是「新臂**不读** `specifiers_only`（形参位现量 `specifiers_only=false`）而旧臂照旧读」那一格 ——
/// 现量戳：`const c;` ⇒ `spec_only=true spec_quals=1 peek=Semi`；`int f(const x){}` ⇒ **`spec_only=false`** `spec_quals=1 peek=RParen`。
#[test]
fn d966_the_qualifier_only_arm_is_one_seat_and_the_old_three_arms_stay_gated() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (needle, want) in [
        ("fn d966_qualifier_only(&self) -> bool {", 1),
        ("self.d966_qualifier_only()", 1),
        ("specifiers_only\n                        && self.peek_decl_context()", 1),
        ("self.spec_quals.bits() != 0", 1),
        ("\n                && self.peek_decl_context()", 0),
        ("self.d849_emit_unknown_type(", 2),
    ] {
        assert_eq!(
            code_only.matches(needle).count(),
            want,
            "D966 形状变了：{needle:?} 期望 {want} 处"
        );
    }
}

/// 🔴 `D968` 正面本（`-std=gnu89`）：那一圈形在 pre-C99 **一句都不问** ⇒ 隐式 int 是那一档的合法语法。
/// 修前本站交 🟢 `D721` 那句 error 且 `rc=1` 不落产物 ⇒ **过拒真程序**（宿主 `rc=0` 落产物，`probe_pre_zq.json`）。
/// 翻转的 10 形：ZQ1、ZQ10、ZQ12、ZQ13、ZQ2、ZQ3、ZQ5、ZQ6、ZQ7、ZQ8。抄本 = `probe_post_zq.json` 的 `gnu89` 轮（`gen_d968.py` 生成 ⇒ 一枚不许多、不许少）。
/// 其中 **ZQ1** 的期望抄**本站侧**：宿主另交一句 `data definition has no type or storage class`
/// （⚪ `D839`：全树没有那座）⇒ 本枚只管那一句的**档界**，不许顺手把 ⚪ 那一句并进来。
#[test]
fn d968_pre_c99_asks_no_implicit_int_sentence() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            allow_implicit_int: false,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        ("ZQ10", r#"int h(void){ extern ex; return ex; }"#, &[]),
        ("ZQ12", r#"int f(const x) { return 0; }"#, &[]),
        ("ZQ13", r#"void g(const a);"#, &[]),
        ("ZQ2", r#"const c;"#, &[]),
        ("ZQ3", r#"extern e;"#, &[]),
        ("ZQ5", r#"static st;"#, &[]),
        (
            "ZQ6",
            r#"register r;"#,
            &[("error", 1, 10, "register name not specified for ‘r’")],
        ),
        ("ZQ7", r#"volatile w;"#, &[]),
        ("ZQ8", r#"int h(void){ const al = 1; return 0; }"#, &[]),
        ("ZQ1", r#"x;"#, &[]),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_pre_c99_asks_no_implicit_int_sentence: {tag} {src}");
    }
}

/// 🔴 `D968` 的严格档那一面（`-std=c89`）：**同一枚档界、两把旗**。严格档的 `allow_implicit_int` 是 false ⇒
/// 从前那枚闸门把「零说明符」的 `x;` 挡在 implicit-int 臂外 ⇒ 落 `unknown type or typedef 'x'`（宿主 `rc=0` 落产物）。
/// ⇒ 闸门添 `c89_mode` 那一臂（本站第二座），与发射位的沉默读同一枚旗。抄本 = `probe_post_zq.json` 的 `c89` 轮。
#[test]
fn d968_strict_c89_takes_the_same_implicit_int_arm() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            allow_implicit_int: false,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        ("ZQ10", r#"int h(void){ extern ex; return ex; }"#, &[]),
        ("ZQ12", r#"int f(const x) { return 0; }"#, &[]),
        ("ZQ13", r#"void g(const a);"#, &[]),
        ("ZQ2", r#"const c;"#, &[]),
        ("ZQ3", r#"extern e;"#, &[]),
        ("ZQ5", r#"static st;"#, &[]),
        (
            "ZQ6",
            r#"register r;"#,
            &[("error", 1, 10, "register name not specified for ‘r’")],
        ),
        ("ZQ7", r#"volatile w;"#, &[]),
        ("ZQ8", r#"int h(void){ const al = 1; return 0; }"#, &[]),
        ("ZQ1", r#"x;"#, &[]),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_strict_c89_takes_the_same_implicit_int_arm: {tag} {src}");
    }
}

/// 🔴 `D968` 的反向锚（不留空臂）：**同一批形**在 `-std=c17` 仍须问 🟢 `D721` 那一句（error、不落产物）⇒
/// 本枚只关掉 pre-C99 那一侧。抄本 = `probe_post_zq.json` 的 `c17` 轮。
#[test]
fn d968_c17_still_asks_that_sentence() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: false,
            allow_implicit_int: false,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZQ10",
            r#"int h(void){ extern ex; return ex; }"#,
            &[("error", 1, 21, "type defaults to ‘int’ in declaration of ‘ex’ [-Wimplicit-int]")],
        ),
        (
            "ZQ12",
            r#"int f(const x) { return 0; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZQ13",
            r#"void g(const a);"#,
            &[("error", 1, 14, "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]")],
        ),
        (
            "ZQ2",
            r#"const c;"#,
            &[("error", 1, 7, "type defaults to ‘int’ in declaration of ‘c’ [-Wimplicit-int]")],
        ),
        (
            "ZQ3",
            r#"extern e;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘e’ [-Wimplicit-int]")],
        ),
        (
            "ZQ5",
            r#"static st;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘st’ [-Wimplicit-int]")],
        ),
        (
            "ZQ6",
            r#"register r;"#,
            &[
                ("error", 1, 10, "type defaults to ‘int’ in declaration of ‘r’ [-Wimplicit-int]"),
                ("error", 1, 10, "register name not specified for ‘r’"),
            ],
        ),
        (
            "ZQ7",
            r#"volatile w;"#,
            &[("error", 1, 10, "type defaults to ‘int’ in declaration of ‘w’ [-Wimplicit-int]")],
        ),
        (
            "ZQ8",
            r#"int h(void){ const al = 1; return 0; }"#,
            &[("error", 1, 20, "type defaults to ‘int’ in declaration of ‘al’ [-Wimplicit-int]")],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_c17_still_asks_that_sentence: {tag} {src}");
    }
}

/// 🔴 `D968` 反向锚的另两把旗：`-std=gnu99` 与 `-std=gnu23` 同批形逐枚仍问 ⇒ 闸门读的是 `c89_mode`，
/// **不是** `is_c23`、也**不是** `allow_implicit_int`（后者在 GNU 档恒真）。抄本 = `probe_post_zq.json` 两轮。
#[test]
fn d968_gnu99_and_gnu23_also_still_ask_that_sentence() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: true,
            c89_mode: false,
            allow_implicit_int: false,
            allow_implicit_function_decl: false,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZQ10",
            r#"int h(void){ extern ex; return ex; }"#,
            &[("error", 1, 21, "type defaults to ‘int’ in declaration of ‘ex’ [-Wimplicit-int]")],
        ),
        (
            "ZQ12",
            r#"int f(const x) { return 0; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZQ13",
            r#"void g(const a);"#,
            &[("error", 1, 14, "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]")],
        ),
        (
            "ZQ2",
            r#"const c;"#,
            &[("error", 1, 7, "type defaults to ‘int’ in declaration of ‘c’ [-Wimplicit-int]")],
        ),
        (
            "ZQ3",
            r#"extern e;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘e’ [-Wimplicit-int]")],
        ),
        (
            "ZQ5",
            r#"static st;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘st’ [-Wimplicit-int]")],
        ),
        (
            "ZQ6",
            r#"register r;"#,
            &[
                ("error", 1, 10, "type defaults to ‘int’ in declaration of ‘r’ [-Wimplicit-int]"),
                ("error", 1, 10, "register name not specified for ‘r’"),
            ],
        ),
        (
            "ZQ7",
            r#"volatile w;"#,
            &[("error", 1, 10, "type defaults to ‘int’ in declaration of ‘w’ [-Wimplicit-int]")],
        ),
        (
            "ZQ8",
            r#"int h(void){ const al = 1; return 0; }"#,
            &[("error", 1, 20, "type defaults to ‘int’ in declaration of ‘al’ [-Wimplicit-int]")],
        ),
        (
            "ZQ10",
            r#"int h(void){ extern ex; return ex; }"#,
            &[("error", 1, 21, "type defaults to ‘int’ in declaration of ‘ex’ [-Wimplicit-int]")],
        ),
        (
            "ZQ12",
            r#"int f(const x) { return 0; }"#,
            &[("error", 1, 13, "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]")],
        ),
        (
            "ZQ13",
            r#"void g(const a);"#,
            &[("error", 1, 14, "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]")],
        ),
        (
            "ZQ2",
            r#"const c;"#,
            &[("error", 1, 7, "type defaults to ‘int’ in declaration of ‘c’ [-Wimplicit-int]")],
        ),
        (
            "ZQ3",
            r#"extern e;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘e’ [-Wimplicit-int]")],
        ),
        (
            "ZQ5",
            r#"static st;"#,
            &[("error", 1, 8, "type defaults to ‘int’ in declaration of ‘st’ [-Wimplicit-int]")],
        ),
        (
            "ZQ6",
            r#"register r;"#,
            &[
                ("error", 1, 10, "type defaults to ‘int’ in declaration of ‘r’ [-Wimplicit-int]"),
                ("error", 1, 10, "register name not specified for ‘r’"),
            ],
        ),
        (
            "ZQ7",
            r#"volatile w;"#,
            &[("error", 1, 10, "type defaults to ‘int’ in declaration of ‘w’ [-Wimplicit-int]")],
        ),
        (
            "ZQ8",
            r#"int h(void){ const al = 1; return 0; }"#,
            &[("error", 1, 20, "type defaults to ‘int’ in declaration of ‘al’ [-Wimplicit-int]")],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(
            read(src),
            want,
            "d968_gnu99_and_gnu23_also_still_ask_that_sentence: {tag} {src}"
        );
    }
}

/// 🔴 `D968` 的先后那一格：`-fpermissive` 不许把那句请回来 —— 实测 `gcc -std=gnu89 -fpermissive` 仍零句、`rc=0`
/// 落产物（`probe_post_zr.json` 的 `gnu89` 轮，11 形）⇒ 发射位里 `c89_mode` 那一臂排在 `permissive` **之前**（形状本钉次序）。
#[test]
fn d968_the_mode_line_beats_fpermissive() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            permissive: true,
            allow_implicit_int: true,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        ("ZR10", r#"int h(void){ extern ex; return ex; }"#, &[]),
        ("ZR11", r#"double dl;"#, &[]),
        ("ZR12", r#"int f(const x) { return 0; }"#, &[]),
        ("ZR13", r#"void g(const a);"#, &[]),
        ("ZR2", r#"const c;"#, &[]),
        ("ZR3", r#"extern e;"#, &[]),
        ("ZR4", r#"signed s;"#, &[]),
        ("ZR5", r#"static st;"#, &[]),
        (
            "ZR6",
            r#"register r;"#,
            &[("error", 1, 10, "register name not specified for ‘r’")],
        ),
        ("ZR7", r#"volatile w;"#, &[]),
        ("ZR8", r#"int h(void){ const al = 1; return 0; }"#, &[]),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_the_mode_line_beats_fpermissive: {tag} {src}");
    }
}

/// 🔴 `D968` 的界外臂（不许跟着关）：C99+ 的 `-fpermissive` 降档照旧 —— 实测 `gcc -std=c17 -fpermissive`
/// 仍交那一句、只降成 warning 且 `rc=0` 落产物（9 形，`probe_post_zr.json` 的 `c17` 轮）⇒ 那一臂归 🟢 `D721`，本枚一枚不动。
#[test]
fn d968_fpermissive_still_downgrades_after_c99() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: false,
            permissive: true,
            allow_implicit_int: true,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
        (
            "ZR10",
            r#"int h(void){ extern ex; return ex; }"#,
            &[(
                "warning",
                1,
                21,
                "type defaults to ‘int’ in declaration of ‘ex’ [-Wimplicit-int]",
            )],
        ),
        (
            "ZR12",
            r#"int f(const x) { return 0; }"#,
            &[(
                "warning",
                1,
                13,
                "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]",
            )],
        ),
        (
            "ZR13",
            r#"void g(const a);"#,
            &[(
                "warning",
                1,
                14,
                "type defaults to ‘int’ in declaration of ‘a’ [-Wimplicit-int]",
            )],
        ),
        (
            "ZR2",
            r#"const c;"#,
            &[("warning", 1, 7, "type defaults to ‘int’ in declaration of ‘c’ [-Wimplicit-int]")],
        ),
        (
            "ZR3",
            r#"extern e;"#,
            &[("warning", 1, 8, "type defaults to ‘int’ in declaration of ‘e’ [-Wimplicit-int]")],
        ),
        (
            "ZR5",
            r#"static st;"#,
            &[(
                "warning",
                1,
                8,
                "type defaults to ‘int’ in declaration of ‘st’ [-Wimplicit-int]",
            )],
        ),
        (
            "ZR6",
            r#"register r;"#,
            &[
                (
                    "warning",
                    1,
                    10,
                    "type defaults to ‘int’ in declaration of ‘r’ [-Wimplicit-int]",
                ),
                ("error", 1, 10, "register name not specified for ‘r’"),
            ],
        ),
        (
            "ZR7",
            r#"volatile w;"#,
            &[(
                "warning",
                1,
                10,
                "type defaults to ‘int’ in declaration of ‘w’ [-Wimplicit-int]",
            )],
        ),
        (
            "ZR8",
            r#"int h(void){ const al = 1; return 0; }"#,
            &[(
                "warning",
                1,
                20,
                "type defaults to ‘int’ in declaration of ‘al’ [-Wimplicit-int]",
            )],
        ),
    ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_fpermissive_still_downgrades_after_c99: {tag} {src}");
    }
}

/// 🔴 `D968` 界外本（别并格）：pre-C99 一档**两侧本就同**的那一圈一枚不许跟着改 —— `signed s;`（尺寸/符号词自成类型）、
/// `double dl;`、`int f(char ch)`、`int q[1];`、记录声明、`long/unsigned short/signed char`，
/// 外加 `register r;`（宿主只交 `register name not specified for ‘r’` ⇒ 关掉那一句后**这一句必须还在**）。
/// 共 8 形：ZQ11、ZQ14、ZQ15、ZQ16、ZQ17、ZQ18、ZQ4、ZQ9。抄本 = `probe_post_zq.json` 的 `gnu89` 轮；C99+ 一侧另取 8 形（`c17` 轮）。
#[test]
fn d968_out_of_scope_forms_stay_untouched() {
    let read = |src: &str| -> Vec<(String, u32, u32, String)> {
        let opts = super::ParseOptions {
            is_c23: false,
            c89_mode: true,
            allow_implicit_int: false,
            allow_implicit_function_decl: true,
            ..Default::default()
        };
        let (_program, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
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
    };
    let cases: &[(&str, &str, &[(&str, u32, u32, &str)])] = &[
            ("ZQ11", r#"double dl;"#, &[]),
            ("ZQ14", r#"int f(char ch) { return 0; }"#, &[]),
            ("ZQ15", r#"int q[1];"#, &[]),
            ("ZQ16", r#"struct S { int a; };"#, &[]),
            ("ZQ17", r#"union U { int a; }; char uc;"#, &[]),
            ("ZQ18", r#"long ln; unsigned short usn; signed char scn;"#, &[]),
            ("ZQ4", r#"signed s;"#, &[]),
            ("ZQ9", r#"int h(void){ bl = 1; return bl; }"#, &[("error", 1, 14, "‘bl’ undeclared (first use in this function)"), ("note", 1, 14, "each undeclared identifier is reported only once for each function it appears in")]),
            ("ZQ11", r#"double dl;"#, &[]),
            ("ZQ14", r#"int f(char ch) { return 0; }"#, &[]),
            ("ZQ15", r#"int q[1];"#, &[]),
            ("ZQ16", r#"struct S { int a; };"#, &[]),
            ("ZQ17", r#"union U { int a; }; char uc;"#, &[]),
            ("ZQ18", r#"long ln; unsigned short usn; signed char scn;"#, &[]),
            ("ZQ4", r#"signed s;"#, &[]),
            ("ZQ9", r#"int h(void){ bl = 1; return bl; }"#, &[("error", 1, 14, "‘bl’ undeclared (first use in this function)"), ("note", 1, 14, "each undeclared identifier is reported only once for each function it appears in")]),
        ];
    for (tag, src, want) in cases {
        let want: Vec<(String, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| ((*k).to_string(), *l, *c, (*m).to_string()))
            .collect();
        assert_eq!(read(src), want, "d968_out_of_scope_forms_stay_untouched: {tag} {src}");
    }
}

/// 🔴 `D968` 形状本：两处读者各一座、次序钉死（`c89_mode` 在 `permissive` 之前）、🟢 `D721` 的一枚码一处分配不许动。
#[test]
fn d968_the_mode_line_is_one_seat_two_readers_in_that_order() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (needle, want) in [
        ("if self.d968_pre_c99_is_silent() {\n            return;\n        }", 1),
        ("fn d968_pre_c99_is_silent(&self) -> bool {\n        self.opts.c89_mode", 1),
        ("|| self.opts.c89_mode)))", 1),
        ("\"E1152\"", 1),
        ("\"W0001\"", 1),
        ("fn d721_emit_implicit_int(", 1),
    ] {
        assert_eq!(
            code_only.matches(needle).count(),
            want,
            "D968 形状变了：{needle:?} 期望 {want} 处"
        );
    }
    let seat = code_only
        .find("fn d721_emit_implicit_int(")
        .expect("D721 那座应在");
    let tail = &code_only[seat..];
    let silent = tail
        .find("self.d968_pre_c99_is_silent()")
        .expect("D968 那一臂应在");
    let perm = tail
        .find("self.opts.permissive")
        .expect("permissive 那一臂应在");
    assert!(
            silent < perm,
            "D968: pre-C99 的沉默必须排在 `-fpermissive` 的降档之前（实测 gcc -std=gnu89 -fpermissive 仍零句）"
        );
}

/// 🔴 `D958` 正面本：`constexpr` 的语义约束五问（重复／要有初值／只许一枚声明符／配 `extern`／配 `typedef`）
/// 加成员位那一臂（C23 的 `specifier-qualifier-list` 不含 `constexpr`，与 🟢 `D680` 共用一处收口）。
/// 逐枚各交宿主那一句，落点是**本条声明说明符串的起点**（块作用域那一条按它自己的起点；
/// 成员位那三枚落在**那枚 token 自己**的跨度上 —— 宿主就是那里的语法错）。
/// 期望串取自机读尺 `.work_tmp/st_d958/post_gnu23.jsonl` + `zm_gnu23.jsonl`
/// （`forms_ac*.tsv` + `forms_zm.tsv` × `-std=gnu23`），修前读数逐枚记在下面（同一把尺的
/// `pre_gnu23.jsonl` + `zm_pre_gnu23.jsonl`，修前跑的是 `dcc_green_d972`）⇒ 生成器 `gen_d958b.py`，不许手抄。
/// 整串同读 12 枚；差文 1 枚 = `AC34`（本站交宿主第一句，少 `1:22 ‘x’ initialized and declared ‘extern’`
/// —— 那是「`extern` 带初值」的另一问 ⇒ ⚪ `D974`）。
#[test]
fn d958_the_constexpr_semantic_questions_are_asked_at_the_declaration_start() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "AC4",
            r#"constexpr constexpr int x = 1;"#,
            vec![(1u32, 1u32, "duplicate ‘constexpr’".to_string())],
        ),
        (
            "AC7",
            r#"constexpr int x;"#,
            vec![(1u32, 1u32, "‘constexpr’ requires an initialized data declaration".to_string())],
        ),
        (
            "AC8",
            r#"constexpr typedef int CI;"#,
            vec![(1u32, 1u32, "‘constexpr’ used with ‘typedef’".to_string())],
        ),
        (
            "AC9",
            r#"struct S { constexpr int m; };"#,
            vec![(1u32, 12u32, "expected specifier-qualifier-list before ‘constexpr’".to_string())],
        ),
        (
            "AC27",
            r#"typedef constexpr int CI;"#,
            vec![(1u32, 1u32, "‘constexpr’ used with ‘typedef’".to_string())],
        ),
        (
            "AC28",
            r#"constexpr int arr[2];"#,
            vec![(1u32, 1u32, "‘constexpr’ requires an initialized data declaration".to_string())],
        ),
        (
            "AC30",
            r#"constexpr int f(void);"#,
            vec![(1u32, 1u32, "‘constexpr’ requires an initialized data declaration".to_string())],
        ),
        (
            "AC31",
            r#"constexpr int f(void) { return 1; }"#,
            vec![(1u32, 1u32, "‘constexpr’ requires an initialized data declaration".to_string())],
        ),
        (
            "AC32",
            r#"int main(void){ constexpr int y; return 0; }"#,
            vec![(1u32, 17u32, "‘constexpr’ requires an initialized data declaration".to_string())],
        ),
        (
            "AC33",
            r#"constexpr int x = 1, y;"#,
            vec![(1u32, 1u32, "‘constexpr’ may only be used with a single declarator".to_string())],
        ),
        (
            "AC34",
            r#"constexpr extern int x = 1;"#,
            vec![(1u32, 1u32, "‘constexpr’ used with ‘extern’".to_string())],
        ),
        (
            "ZM2",
            r#"struct S { constexpr int m; int n; };"#,
            vec![(1u32, 12u32, "expected specifier-qualifier-list before ‘constexpr’".to_string())],
        ),
        (
            "ZM3",
            r#"struct S { int a; constexpr int m; };"#,
            vec![(1u32, 19u32, "expected specifier-qualifier-list before ‘constexpr’".to_string())],
        ),
    ];
    for (tag, src, want) in cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true; // 尺面跑的是 `-std=gnu23` ⇒ 书里必须用同一档（`constexpr` 在这一档才是关键字）
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let mut got: Vec<(u32, u32, String)> = ds
            .iter()
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want, "{}: `constexpr` 那一问的句子/落点不齐\n src: {}", tag, src);
    }
}
/// 反面锚（同一把尺）：带初值的那几形（标量／数组／块作用域／`constexpr static`／`constexpr auto`／
/// 两条各带一枚）两侧都 `rc=0` 且一句不问 ⇒ 新臂不许顺手把合法形也问掉。
#[test]
fn d958_the_well_formed_constexpr_declarations_stay_silent() {
    let cases: Vec<(&str, &str)> = vec![
        ("AC1", r#"constexpr int x = 1;"#),
        ("AC2", r#"int f(void){ constexpr int y = 2; return y; }"#),
        ("AC3", r#"constexpr int arr[2] = {1, 2};"#),
        ("AC5", r#"constexpr auto x = 1;"#),
        ("AC6", r#"constexpr static int x = 1;"#),
        ("AC29", r#"constexpr int x = 1; constexpr int y = 2;"#),
        ("AC35", r#"constexpr int arr[2] = {1,2}; int main(void){ return arr[1]; }"#),
    ];
    for (tag, src) in cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true; // 尺面跑的是 `-std=gnu23` ⇒ 书里必须用同一档（`constexpr` 在这一档才是关键字）
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        assert!(
            ds.is_empty(),
            "{}: 合法形被问掉了：{}",
            tag,
            ds.iter()
                .map(|d| d.msg.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        );
    }
}

/// 🔴 `D975` 正面本：C23 成员位的说明符串**中段**写了 `constexpr` ⇒ 由声明符那一格那句答
/// （🟢 `D958` 收的是串首那一格，两句共用 🟢 `D680` 那一处收口 ⇒ 一枚码一处分配）。
/// 期望取自机读尺 `.work_tmp/st_d958/d975_post_gnu23.jsonl`（`forms_zm3.tsv` × `-std=gnu23`），
/// 修前读数逐枚记在下面（同一把尺 `d975_pre_gnu23.jsonl`，跑 `dcc_green_d958b`）⇒ 生成器 `gen_d975.py`。
/// 唯一的排除：宿主那句 `warning: no semicolon at end of struct or union` 是它自己的恢复噪声（本站的恢复跳到本条 `;` 就站住了）⇒
/// 逐枚记在下面，本站不抄那一句（`rc`/产物由站腿逐枚钉死为「拒且不落产物」）。
#[test]
fn d975_a_constexpr_written_midway_in_a_member_specifier_run_is_refused_at_the_declarator_slot() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "ZM1",
            r#"struct S { int constexpr m; };"#,
            vec![(1u32, 16u32, "expected identifier or ‘(’ before ‘constexpr’".to_string())],
        ),
        (
            "ZM4",
            r#"struct S { unsigned constexpr int m; };"#,
            vec![(1u32, 21u32, "expected identifier or ‘(’ before ‘constexpr’".to_string())],
        ),
        (
            "ZM5",
            r#"struct S { const constexpr int m; };"#,
            vec![(1u32, 18u32, "expected identifier or ‘(’ before ‘constexpr’".to_string())],
        ),
        (
            "ZM7",
            r#"union U { int constexpr m; };"#,
            vec![(1u32, 15u32, "expected identifier or ‘(’ before ‘constexpr’".to_string())],
        ),
        (
            "ZM9",
            r#"struct S { int constexpr m; int n; };"#,
            vec![(1u32, 16u32, "expected identifier or ‘(’ before ‘constexpr’".to_string())],
        ),
    ];
    for (tag, src, want) in cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true; // 尺面跑的是 `-std=gnu23` ⇒ `constexpr` 在这一档才是关键字
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let mut got: Vec<(u32, u32, String)> = ds
            .iter()
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want, "{}: 成员位串中那一格的句子/落点不齐\n src: {}", tag, src);
    }
}

/// 同一座上的另外两格（哨兵，同一把尺 × 两档）：串首那一格归 🟢 `D958`、
/// `static` 在前那一格归 🟢 `D680` ⇒ 顺序不许倒（倒了两枚哨兵就换句子）。
#[test]
fn d975_the_member_head_slot_still_belongs_to_the_two_stations_before_it() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "ZM10",
            r#"struct S { constexpr static int m; };"#,
            vec![(1u32, 12u32, "expected specifier-qualifier-list before ‘constexpr’".to_string())],
        ),
        (
            "ZM11",
            r#"struct S { static constexpr int m; };"#,
            vec![(1u32, 12u32, "expected specifier-qualifier-list before ‘static’".to_string())],
        ),
    ];
    for (tag, src, want) in cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true; // 哨兵钉的是 gnu23 那两格（gnu89 那一档由站腿比 `rc`/产物）
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let mut got: Vec<(u32, u32, String)> = ds
            .iter()
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want, "{}: 哨兵被改动（句子/落点）\n src: {}", tag, src);
    }
}

/// 🔴 `D976` 正面本：成员声明符读完之后跟着一枚**裸名字** ⇒ 由语法那一格按原拼写点名。
/// 两档**同一份期望**（实测两档整串同读）：`-std=gnu89` 里这一格修前整条收下并落产物 = 假收，
/// `-std=gnu23` 里它走 implicit-int 那一句 = 差文 ⇒ 本枚把两档一起收成宿主的句子。
/// 期望取自机读尺 `.work_tmp/st_d958/d976_post_gnu23.jsonl` + `d976_post_gnu89.jsonl`
/// （`forms_zn2.tsv` × 两档），修前读数逐枚记在下面（`d976_pre_*.jsonl`，跑 `dcc_green_d975`）
/// ⇒ 生成器 `gen_d976.py`，不许手抄。
#[test]
fn d976_a_bare_name_after_a_member_declarator_is_asked_at_that_name() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "ZN1",
            r#"struct S { int a b; };"#,
            vec![(
                1u32,
                18u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘b’".to_string(),
            )],
        ),
        (
            "ZN2",
            r#"struct S { int a b; int c; };"#,
            vec![(
                1u32,
                18u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘b’".to_string(),
            )],
        ),
        (
            "ZN3",
            r#"struct S { int a b, c; };"#,
            vec![(
                1u32,
                18u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘b’".to_string(),
            )],
        ),
        (
            "ZN4",
            r#"typedef int T; struct S { int a T; };"#,
            vec![(
                1u32,
                33u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘T’".to_string(),
            )],
        ),
        (
            "ZN9",
            r#"struct S { int const a b; };"#,
            vec![(
                1u32,
                24u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘b’".to_string(),
            )],
        ),
        (
            "ZN10",
            r#"struct S { int a; int b c; };"#,
            vec![(
                1u32,
                25u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘c’".to_string(),
            )],
        ),
        (
            "ZN11",
            r#"struct S { int a asm("x1"); };"#,
            vec![(
                1u32,
                18u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘asm’".to_string(),
            )],
        ),
        (
            "ZN12",
            r#"struct S { int a __asm__("x2"); };"#,
            vec![(
                1u32,
                18u32,
                "expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘__asm__’".to_string(),
            )],
        ),
    ];
    for (tag, src, want) in cases {
        for c23 in [true, false] {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23; // 两档逐枚同读 ⇒ 同一份期望跑两档（档位旗不许让这一格换句子）
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(
                got, want,
                "{}: 成员声明符之后那一格的句子/落点不齐（is_c23={}）\n src: {}",
                tag, c23, src
            );
        }
    }
}

/// 反面锚（同一把尺 × 两档）：`int a;`／`int a, b;`／位域／`__attribute__` 之后都**不许**多问一句
/// （实测四枚两侧都 `rc=0` 落产物且整串同读 ⇒ 新臂一枚都不许碰）。
#[test]
fn d976_the_well_formed_member_declarators_stay_silent() {
    let cases: Vec<(&str, &str)> = vec![
        ("ZN5", r#"struct S { int a; };"#),
        ("ZN6", r#"struct S { int a, b; };"#),
        ("ZN7", r#"struct S { int a : 3; int b; };"#),
        ("ZN8", r#"struct S { int a __attribute__((packed)); };"#),
    ];
    for (tag, src) in cases {
        for c23 in [true, false] {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            assert!(
                ds.is_empty(),
                "{}: 合法成员形被问掉了（is_c23={}）：{}",
                tag,
                c23,
                ds.iter()
                    .map(|d| d.msg.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            );
        }
    }
}

/// 🔴 `D951` 档位本：不认识的 `__` 前缀名**不再被当内核属性宏吃掉** ⇒ 落到名字查找那一问。
/// 判据是档位不是措辞：五形两档修后都 `rc=1` 不落产物（与宿主同档），句子仍与宿主差
/// （宿主在下枚 token 前抱怨 `expected ‘;’ before …`，本站交 `unknown type or typedef`
/// 或声明符位的语法句）⇒ 那面归 ⚪ `D955`，本册只钉自家现量。
/// 期望取自机读尺 `o_post_gnu23.jsonl` + `o_post_gnu89.jsonl`（`forms_o.tsv`/`forms_o2.tsv` × 两档，
/// 修前尺跑 `.work_tmp/st_d976/dcc_green_d976` ⇒ `o_now_*`/`o2_pre_*`）⇒ 生成器 `gen_d951.py`。
#[test]
fn d951_the_unknown_double_underscore_name_reaches_the_name_lookup_question() {
    let c23: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        // O1：修前假收 + 落产物
        (
            "O1",
            r#"__forceinline_always_attributes __auto_type x = 1;"#,
            vec![
                (
                    1u32,
                    1u32,
                    "unknown type or typedef '__forceinline_always_attributes'".to_string(),
                ),
                (
                    1u32,
                    45u32,
                    "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]".to_string(),
                ),
            ],
        ),
        // O4：修前假收 + 落产物
        (
            "O4",
            r#"__nonexistent_kernel_macro x = 1;"#,
            vec![
                (1u32, 1u32, "unknown type or typedef '__nonexistent_kernel_macro'".to_string()),
                (1u32, 30u32, "expected type, got Assign".to_string()),
                (1u32, 32u32, "expected type, got Number".to_string()),
            ],
        ),
        // O6：修前假收 + 落产物
        (
            "O6",
            r#"__visible __auto_type x = 1;"#,
            vec![
                (1u32, 1u32, "unknown type or typedef '__visible'".to_string()),
                (
                    1u32,
                    23u32,
                    "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]".to_string(),
                ),
            ],
        ),
        // O11：修前假收 + 落产物
        (
            "O11",
            r#"unsigned __visible w = 1;"#,
            vec![
                (1u32, 20u32, "expected ';', '=', '(', got Ident".to_string()),
                (1u32, 22u32, "expected type, got Assign".to_string()),
                (1u32, 24u32, "expected type, got Number".to_string()),
            ],
        ),
        // Q7：修前假收 + 落产物
        (
            "Q7",
            r#"int __forceinline fi = 1;"#,
            vec![
                (1u32, 19u32, "expected ';', '=', '(', got Ident".to_string()),
                (1u32, 22u32, "expected type, got Assign".to_string()),
                (1u32, 24u32, "expected type, got Number".to_string()),
            ],
        ),
        // O7：档位修前就正确，抄本由 1:27 挪到 1:15（射程内）
        (
            "O7",
            r#"int __visible __auto_type x = 1;"#,
            vec![
                (1u32, 15u32, "expected ';', '=', '(', got Ident".to_string()),
                (
                    1u32,
                    27u32,
                    "type defaults to ‘int’ in declaration of ‘x’ [-Wimplicit-int]".to_string(),
                ),
            ],
        ),
    ];
    let c89: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "O1",
            r#"__forceinline_always_attributes __auto_type x = 1;"#,
            vec![(
                1u32,
                1u32,
                "unknown type or typedef '__forceinline_always_attributes'".to_string(),
            )],
        ),
        (
            "O4",
            r#"__nonexistent_kernel_macro x = 1;"#,
            vec![
                (1u32, 1u32, "unknown type or typedef '__nonexistent_kernel_macro'".to_string()),
                (1u32, 30u32, "expected type, got Assign".to_string()),
                (1u32, 32u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "O6",
            r#"__visible __auto_type x = 1;"#,
            vec![(1u32, 1u32, "unknown type or typedef '__visible'".to_string())],
        ),
        (
            "O11",
            r#"unsigned __visible w = 1;"#,
            vec![
                (1u32, 20u32, "expected ';', '=', '(', got Ident".to_string()),
                (1u32, 22u32, "expected type, got Assign".to_string()),
                (1u32, 24u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "Q7",
            r#"int __forceinline fi = 1;"#,
            vec![
                (1u32, 19u32, "expected ';', '=', '(', got Ident".to_string()),
                (1u32, 22u32, "expected type, got Assign".to_string()),
                (1u32, 24u32, "expected type, got Number".to_string()),
            ],
        ),
        (
            "O7",
            r#"int __visible __auto_type x = 1;"#,
            vec![(1u32, 15u32, "expected ';', '=', '(', got Ident".to_string())],
        ),
    ];
    for (set, cases) in [("-std=gnu23", &c23), ("-std=gnu89", &c89)] {
        let c23 = set == "-std=gnu23";
        for (tag, src, want) in cases {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true; // 与 src/driver.rs:543~ 同尺：gnu 档一律允许
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            assert!(!ds.is_empty(), "{set} {tag}: 一句不交 = 假收\n src: {src}");
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(got, want, "{set} {tag}: 名字查找那一问的抄本不齐\n src: {src}");
        }
    }
}

/// 反面锚（同一把尺 × 两档）：合法的内核拼写 —— `__attribute__` 各形、`__extension__`、`__asm__`
/// 标签、`__restrict__`、`__volatile__`/`__const__`、`__seg_gs`、typedef 名 `__int`、
/// `__attribute__((aligned(8))) __auto_type` —— 一枚都不许被问掉（实测十三枚两档都整串同读，
/// 抄本即宿主的抄本，多数一句不交）。摘掉 eater 若把这些收进来，就是把假收换成过拒。
#[test]
fn d951_the_accepted_kernel_spellings_stay_accepted() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        ("P1", r#"__attribute__((weak)) int wq(void) { return 1; }"#, vec![]),
        ("P2", r#"typedef int __int; __int y = 2;"#, vec![]),
        ("P4", r#"__extension__ int ee = 1;"#, vec![]),
        ("P5", r#"int aa __asm__("my_asm_name") = 1;"#, vec![]),
        ("P6", r#"__attribute__((aligned(8))) int al = 1;"#, vec![]),
        ("P7", r#"int * __restrict__ rp;"#, vec![]),
        ("P8", r#"__volatile__ int vv = 1;"#, vec![]),
        ("P9", r#"__const__ int cc = 1;"#, vec![]),
        ("P10", r#"int __seg_gs *sgs;"#, vec![]),
        ("P11", r#"void __attribute__((noreturn)) nfn(void) { for (;;) {} }"#, vec![]),
        ("P12", r#"__attribute__((weak)) __auto_type wa = 1;"#, vec![]),
        ("P13", r#"int arr[1] __attribute__((aligned(8)));"#, vec![]),
        ("O8", r#"__attribute__((aligned(8))) __auto_type x = 1;"#, vec![]),
    ];
    for (tag, src, want) in cases {
        for c23 in [true, false] {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true; // 与 src/driver.rs:543~ 同尺：gnu 档一律允许
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(got, want, "{tag}: 反面锚被动了（is_c23={c23}）\n src: {src}");
        }
    }
}

/// 🔴 `D951` 形状本：两圈按 `__` 前缀吃名字的 eater 整座摘掉 ⇒ 那座只服务它们的
/// `peek_declarator_start` 一并删除（不留无码之读者），生产码里 `starts_with("__")` 与
/// `__auto_type` 的排除字面都归零。同时保留座位一枚都不许跟着掉：`__extension__` 那三圈各一枚臂、
/// `__seg_*` 的唯一入口 `try_consume_seg_qualifier`、🟢 `D942` 那圈后排水四处被叫。
/// 摘 eater 之后 🟢 `D942` 形状本里「圈里排除 `__auto_type`」那一枚哨兵按现量挪成 0（挪组有痕）。
#[test]
fn d951_the_kernel_annotation_table_never_comes_back() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("peek_declarator_start", 0),
        ("starts_with(\"__\")", 0),
        ("self.cur.text != \"__auto_type\"", 0),
        ("TokKind::Ident if self.cur.text == \"__extension__\"", 3),
        ("fn try_consume_seg_qualifier(", 1),
        ("self.try_consume_seg_qualifier()", 3), // 只要求「在位」
        ("self.d942_drain_auto_type_after_eaten(", 4),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D951 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D978` 档位本：gcc 内置浮点类型的 GNU 拼写 `__float128` / `__bf16` 是**类型名**（不是可丢掉的宏）。
/// 三形 `F8`/`F13`/`F14` 修前两面都有：`gnu23` 本站 `rc=1` 不落产物 = **过拒真程序**（glibc `bits/floatn.h:97` 的
/// `typedef __float128 _Float128;` 就这么写 ⇒ 摘掉 🟢 `D951` 那圈 eater 之后每一枚含系统头的腿都红）；
/// 修后三形两档都与宿主同 `rc=0` 落产物（这一回是真认得那枚类型名）。九枚反面锚（`_Float16`…`_Decimal128`）修前修后都整串同读 ⇒ 一枚不许动。
/// 界外一枚 `F9 __ibm128` 宿主自己 `unknown type name ‘__ibm128’` ⇒ 本枚不许顺手收进来（两档都仍 `rc=1`，
/// 只差措辞与 `did you mean ‘__int128’` 那一枚提示）。期望取自机读尺 `f_post_gnu{23,89}.jsonl`
/// （`forms_f.tsv` 十四形 × 两档；修前 `f_dcc_green_d976_*.jsonl`）⇒ 生成器 `gen_d951c.py`，不许手抄。
#[test]
fn d978_the_gnu_builtin_float_spellings_are_type_names() {
    let c23: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        ("F8", r#"__float128 af128;"#, vec![]),
        ("F13", r#"__bf16 abf;"#, vec![]),
        ("F14", r#"typedef __float128 QQ; QQ q;"#, vec![]),
        ("F1", r#"_Float16 a16;"#, vec![]),
        ("F2", r#"_Float32 a32;"#, vec![]),
        ("F3", r#"_Float64 a64;"#, vec![]),
        ("F4", r#"_Float128 a128;"#, vec![]),
        ("F5", r#"_Float32x a32x;"#, vec![]),
        ("F6", r#"_Float64x a64x;"#, vec![]),
        ("F10", r#"_Decimal32 ad32;"#, vec![]),
        ("F11", r#"_Decimal64 ad64;"#, vec![]),
        ("F12", r#"_Decimal128 ad128;"#, vec![]),
        (
            "F9",
            r#"__ibm128 aibm;"#,
            vec![(
                1u32,
                1u32,
                "unknown type name ‘__ibm128’; did you mean ‘__int128’?".to_string(),
            )],
        ),
    ];
    let c89: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        ("F8", r#"__float128 af128;"#, vec![]),
        ("F13", r#"__bf16 abf;"#, vec![]),
        ("F14", r#"typedef __float128 QQ; QQ q;"#, vec![]),
        ("F1", r#"_Float16 a16;"#, vec![]),
        ("F2", r#"_Float32 a32;"#, vec![]),
        ("F3", r#"_Float64 a64;"#, vec![]),
        ("F4", r#"_Float128 a128;"#, vec![]),
        ("F5", r#"_Float32x a32x;"#, vec![]),
        ("F6", r#"_Float64x a64x;"#, vec![]),
        ("F10", r#"_Decimal32 ad32;"#, vec![]),
        ("F11", r#"_Decimal64 ad64;"#, vec![]),
        ("F12", r#"_Decimal128 ad128;"#, vec![]),
        (
            "F9",
            r#"__ibm128 aibm;"#,
            vec![(
                1u32,
                1u32,
                "unknown type name ‘__ibm128’; did you mean ‘__int128’?".to_string(),
            )],
        ),
    ];
    for (set, cases) in [("-std=gnu23", &c23), ("-std=gnu89", &c89)] {
        let c23 = set == "-std=gnu23";
        for (tag, src, want) in cases {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true; // 与 src/driver.rs:543~ 同尺：gnu 档一律允许
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            if *tag == "F9" {
                assert!(!got.is_empty(), "{set} F9: `__ibm128` 被收进来了 = 顺手扩大判据");
                continue;
            }
            assert_eq!(got, want, "{set} {tag}: 抄本不齐\n src: {src}");
        }
    }
}

/// 🔴 `D978` 形状本：两枚拼写的**格式等价**座位各两处（那张格式等价表一臂 + 名册
/// `is_type_specifier_ident` 一行），`__ibm128` 零处。格式等价表只许一份 ⇒ 别处再抄一张就是把
/// 「这枚拼写算不算类型名」拆成两户。
/// **🟢 `D980` 改钉留痕（2→3）**：`__float128` 多出第三处座位，那是**目标支持表**
/// `d980_spelling_in_scope` —— 问的是「本目标在不在位」，与格式等价不同判据（正是本行旧注释
/// 预留给 🔴 `D979`/`D980` 的那一问）。第四处仍红 ⇒ 守卫没有松。`__bf16` 一枚未动。
#[test]
fn d978_the_gnu_float_spellings_sit_in_the_one_format_table() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        (r#""__float128""#, 3),
        (r#""__bf16""#, 2),
        (r#""__ibm128""#, 0),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D978 的形状: {seat} 应当是 {want} 处");
    }
}

/// `.work_tmp/st_d980/forms_tgt.tsv` 十六形 × 三目标 × 两档；机读 `pre_*.jsonl` 修前 ⇒ `post_*.jsonl` 修后）。
/// 敏感四形 = 修前那 10 枚假收面（`__float128` 只在 x86-64 在位；`_Decimal32/64/128` 在 riscv64 不支持）。
/// 判据是 🟢 `D978`（算不算类型名）与 🟢 `D979`（`_Float128x` 三目标都不支持）之外的第三问 ⇒ 别并格。
/// 逐字与宿主同的句子钉整串（DFP 那三枚）；只与宿主同 `rc`/产物而措辞不同的钉「句数 + 落点」的闸
/// —— 措辞那一问属 ⚪ `D955` 旧户，本枚不许把它抄成判据。
#[test]
fn d980_the_target_sensitive_float_spellings_answer_by_arch() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
        Text(Vec<(u32, u32, String)>),
    }
    use crate::cli::Arch;
    let cases: Vec<(&str, &str, Arch, Cell)> = vec![
        ("T8/x86_64", "__float128 tf128;", Arch::X86_64, Cell::Text(vec![])),
        (
            "T8/aarch64",
            "__float128 tf128;",
            Arch::AArch64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T8/riscv64",
            "__float128 tf128;",
            Arch::RiscV64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        ("T11/x86_64", "_Decimal32 td32;", Arch::X86_64, Cell::Text(vec![])),
        ("T11/aarch64", "_Decimal32 td32;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T11/riscv64",
            "_Decimal32 td32;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        ("T12/x86_64", "_Decimal64 td64;", Arch::X86_64, Cell::Text(vec![])),
        ("T12/aarch64", "_Decimal64 td64;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T12/riscv64",
            "_Decimal64 td64;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        ("T13/x86_64", "_Decimal128 td128;", Arch::X86_64, Cell::Text(vec![])),
        ("T13/aarch64", "_Decimal128 td128;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T13/riscv64",
            "_Decimal128 td128;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
    ];
    for (set, c23) in [("-std=gnu23", true), ("-std=gnu89", false)] {
        for (tag, src, arch, want) in &cases {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true;
            opts.allow_implicit_function_decl = !c23;
            opts.arch = *arch;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let got: Vec<(u32, u32, String)> = ds
                .iter()
                .filter(|d| d.sev == crate::diagnostics::Severity::Error)
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            match want {
                Cell::Text(wantv) => {
                    let mut w = wantv.clone();
                    let mut g = got.clone();
                    w.sort();
                    g.sort();
                    assert_eq!(g, w, "{set} {tag}: 抄本不齐\n src: {src}");
                },
                Cell::Gate(n, pts) => {
                    assert_eq!(
                        got.len() as u32,
                        *n,
                        "{set} {tag}: 句数不齐（{got:?}）\n src: {src}"
                    );
                    let mut gp: Vec<(u32, u32)> = got.iter().map(|x| (x.0, x.1)).collect();
                    let mut wp = pts.clone();
                    gp.sort();
                    wp.sort();
                    assert_eq!(gp, wp, "{set} {tag}: 落点不齐\n src: {src}");
                },
            }
        }
    }
}
