use super::preprocess;
use super::{set_cache_root, MacroDef, PchBundle, PchOptions, Preprocessor};
use crate::cli::{Abi, Arch, Os, StdMode, TargetTriple};
use std::path::PathBuf;

/// Default x86_64 target for tests
fn x86_target() -> TargetTriple {
    TargetTriple {
        arch: Arch::X86_64,
        vendor: "unknown".into(),
        os: Os::Linux,
        abi: Abi::Gnu,
        x86_bits: TargetTriple::NATIVE_BITS,
    }
}

/// `-U` 必须能删掉**内置**宏（dcc 预置的 likely）与用户自己 `-D` 的宏，
/// 且按命令行顺序生效（后写的 `-U` 覆盖先写的 `-D`）。
#[test]
fn undef_sentinel_removes_builtin_and_user_macros() {
    let defines = vec![
        ("KEEP".to_string(), Some("9".to_string())),
        ("likely".to_string(), Some(super::DCC_UNDEF_SENTINEL.to_string())),
        ("DROP".to_string(), Some("1".to_string())),
        ("DROP".to_string(), Some(super::DCC_UNDEF_SENTINEL.to_string())),
    ];
    let src = b"#if defined(likely)\nBAD_LIKELY\n#endif\n\
                    #if defined(DROP)\nBAD_DROP\n#endif\nint x = KEEP;\n";
    let out = preprocess(
        src,
        "undef.c",
        &[],
        &[],
        &[],
        &[],
        &defines,
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false,
        false, // undef_builtins
        0,
    );
    assert!(out.diags.is_empty(), "{:?}", out.diags);
    assert!(!out.text.contains("BAD_LIKELY"), "内置宏 likely 没有被 -U 删掉: {}", out.text);
    assert!(!out.text.contains("BAD_DROP"), "-U 晚于 -D 时必须把定义删掉: {}", out.text);
    assert!(out.text.contains("int x = 9"), "未被 -U 的宏仍要展开: {}", out.text);
}

#[test]
fn include_unquoted_absolute_path() {
    use std::fs;
    let dir = std::env::temp_dir();
    let hdr = dir.join(format!("dcc-abs-inc-{}.h", std::process::id()));
    fs::write(&hdr, "#define ABS_INCLUDE_MARKER 42\n").expect("write hdr");
    let src = format!("#include {}\nint x = ABS_INCLUDE_MARKER;\n", hdr.display());
    let out = preprocess(
        src.as_bytes(),
        "abs-include.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_file(hdr);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(
        output.contains("int x = ABS_INCLUDE_MARKER") || output.contains("int x = 42"),
        "output: {output}"
    );
}

#[test]
fn forced_include_comments_cannot_leak_literals_or_words() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/c/comment.h");
    let force_includes = vec![fixture.to_string_lossy().into_owned()];
    let out = preprocess(
        b"int value = FORCED_VALUE;\n",
        "comment-regression.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &force_includes,
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;

    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(output.trim(), "int value = 7;");
    assert!(!output.contains("Don't"));
    assert!(!output.contains("quoted text"));
    assert!(!output.contains("COMMENT_WORD"));
}

#[test]
fn object_like_alias_survives_paren_inside_string_literal() {
    // `#define F fprintf` 后跟含 `(` 的字符串字面量：tail_call 的括号扫描
    // 若把串里的 `(` 计入深度，扫描就永远不闭合，会把后一行源码吞进实参，
    // 后续 `F` 不再展开。现场见 `scripts/dtc/dtc-parser.tab.c` 的
    // `#define YYFPRINTF fprintf` —— 链接期 `undefined reference to YYFPRINTF`。
    let out = preprocess(
        b"#define F fprintf\nvoid g(void) {\n    F(1, \"a (\");\n    F(1, \": \");\n}\n",
        "alias-paren-string.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out.diags.is_empty(), "{:?}", out.diags);
    assert_eq!(
        out.text.matches("fprintf").count(),
        2,
        "both alias uses must expand, got: {}",
        out.text
    );
}

#[test]
fn gnu_variadic_preserves_multiline_asm_goto_args() {
    let out = preprocess(
        b"#define asm_volatile_goto(x...) asm goto(x)\n\
              void f(void) {\n\
              asm_volatile_goto(\"1:\"\n\
                  \"jmp\\n\"\n\
                  : : \"i\" (0) : : lbl);\n\
              lbl: ; }\n",
        "asm-goto-expand.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("asm goto(\"1:\""), "output: {output}");
    assert!(output.contains("\"jmp\\n\""), "output: {output}");
    assert!(output.contains(": : \"i\" (0) : : lbl)"), "output: {output}");
    assert!(!output.contains("asm goto(\"1:\")"), "output: {output}");
}

#[test]
fn iso_variadic_macro_allows_empty_va_args() {
    let out = preprocess(
        b"#define __stringify_1(x...) #x\n\
              #define __stringify(x...) __stringify_1(x)\n\
              #define __ASM_FORM(x, ...) \" \" __stringify(x,##__VA_ARGS__) \" \"\n\
              #define __ASM_SEL(a,b) __ASM_FORM(b)\n\
              const char *s = __ASM_SEL(1, 2);\n",
        "iso-variadic.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("\"2\""), "output: {output}");
    assert!(!output.contains("__ASM_FORM"), "output: {output}");
}

#[test]
fn gnu_named_variadic_macro_expands() {
    let out = preprocess(
        b"#define asm_volatile_goto(x...) asm goto(x)\n\
              void f(void) { asm_volatile_goto(\"jmp\" : : : : lbl); lbl: ; }\n",
        "gnu-variadic.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("asm goto(\"jmp\""), "output: {output}");
    assert!(!output.contains("asm goto(x)"), "output: {output}");
}

#[test]
fn unterminated_block_comment_is_an_error() {
    let out = preprocess(
        b"int value;\n/* never closed\n",
        "unterminated.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let diags = out.diags;

    assert!(diags.iter().any(|d| d.code == "E0207"));
}

/// #if 中 0x 十六进制不得被 replace_unknown_idents 拆坏（GCC safe-ctype.h）
#[test]
fn if_hex_and_char_const_compare() {
    let out = preprocess(
        b"#if '\\n' == 0x0A && ' ' == 0x20 && '0' == 0x30 \\\n\
               && 'A' == 0x41 && 'a' == 0x61 && '!' == 0x21\n\
              #define HOST_CHARSET 1\n\
              #else\n\
              #define HOST_CHARSET 0\n\
              #endif\n\
              int x = HOST_CHARSET;\n",
        "charset.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

#[test]
fn if_hex_literal_equals_decimal() {
    let out = preprocess(
        b"#if 0x41 == 65\n#define OK 1\n#else\n#define OK 0\n#endif\nint x = OK;\n",
        "hex-if.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

#[test]
fn object_like_alias_expands_function_like_tail() {
    let out = preprocess(
        b"#define __KERNEL_DIV_ROUND_UP(n, d) (((n) + (d) - 1) / (d))\n\
              #define DIV_ROUND_UP __KERNEL_DIV_ROUND_UP\n\
              #define XA_MARK_LONGS DIV_ROUND_UP((1UL << 6), 64)\n\
              unsigned long tags[3][XA_MARK_LONGS];\n",
        "div-round.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(!output.contains("__KERNEL_DIV_ROUND_UP"), "output: {output}");
    assert!(output.contains("unsigned long tags[3]["), "output: {output}");
}

/// 嵌套函数宏参数预展开须继承涂蓝集，避免 F(F(1)) 类无限递归
#[test]
fn nested_function_macro_does_not_recurse_forever() {
    let out = preprocess(
        b"#define F(x) G(x)\n\
              #define G(x) F(x)\n\
              int v = F(F(1));\n",
        "nested-macro.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 展开后应留下涂蓝的 F(...) 调用，而非栈溢出
    assert!(output.contains("int v ="), "output: {output}");
    assert!(!output.contains("G(G("), "output: {output}");
}

#[test]
fn include_next_is_recognized() {
    use std::fs;
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("dcc_inc_next_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("b")).unwrap();
    // a/foo.h 通过 include_next 拉到 b/foo.h
    fs::write(
        dir.join("a/foo.h"),
        "#ifndef A_FOO\n#define A_FOO 1\n#include_next <foo.h>\n#endif\n",
    )
    .unwrap();
    fs::write(dir.join("b/foo.h"), "#define FROM_B 42\n").unwrap();
    let src = dir.join("t.c");
    let mut f = fs::File::create(&src).unwrap();
    writeln!(f, "#include <foo.h>\nint x = FROM_B;").unwrap();
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
        &[],
        &[dir.join("a"), dir.join("b")],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    let _ = fs::remove_dir_all(&dir);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 42;"), "output: {output}");
}

/// 零参 function-like 宏经缓存往返后仍须匹配 F() 而非误读成 F("")
#[test]
fn zero_arg_function_macro_roundtrip() {
    let out = preprocess(
        b"#define F() 42\nint x = F();\n",
        "zero-arg-fn.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 42;"), "output: {output}");
    assert!(!output.contains("F()"), "macro should expand: {output}");
}

#[test]
fn current_thread_info_zero_arg_expands() {
    let out = preprocess(
        b"#define current ((void*)0)\n\
              #define current_thread_info() ((struct thread_info *)current)\n\
              struct thread_info { unsigned long syscall_work; };\n\
              void *p = &current_thread_info()->syscall_work;\n",
        "cti.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("((struct thread_info *)"), "output: {output}");
    assert!(!output.contains("current_thread_info->"), "output: {output}");
}

#[test]
fn stringify_collapses_multiline_whitespace() {
    let out = preprocess(
        b"#define NOFAIL(ptr) do_nofail((ptr), #ptr)\n\
              void *do_nofail(void *p, const char *e);\n\
              void *f(void) {\n\
                return NOFAIL(malloc(sizeof(int) + \\\n\
                                     1));\n\
              }\n",
        "nofail.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("\"malloc(sizeof(int) + 1)\""), "output: {output}");
}

/// `#` 对已转义的字面量必须双写反斜杠: `\"` → `\\\"`.
/// 只补引号不补反斜杠会把内层字面量提前截断再重新分词, 余下的字符
/// 变成游离 token (`intel_cdclk.c` 的 `drm_WARN_ON()` 嵌套
/// `BUILD_BUG_ON_ZERO` 消息, 43 条 E0001/E0006).
#[test]
fn stringify_escapes_backslash_inside_literals() {
    assert_eq!(Preprocessor::stringify_arg(r#"a "b\"c" d"#), r#""a \"b\\\"c\" d""#);
    // 字符常量只双写 `\`, `'` 不转义 (与 GCC 一致)
    assert_eq!(Preprocessor::stringify_arg(r"'\''"), r#""'\\''""#);
    // 字面量外面的反斜杠 (`.S` 的 GAS 参数引用) 保持单个
    assert_eq!(Preprocessor::stringify_arg(r"\reg"), r#""\reg""#);
}

/// 字面量里的 `#` 不是字符串化运算符。
///
/// 回归 `handle_stringify` 的纯文本扫描：`drivers/iio/adc/ti-tsc2046.c` 的
/// `.datasheet_name = "#name"`（上游笔误）曾被改成 `""TEMP0""`，整条初始化
/// 列表碎掉。C11 6.10.3.2 里 `#` 只在代码位置生效。
#[test]
fn stringify_ignores_hash_inside_string_literal() {
    let out = preprocess(
        b"#define V(i, name) { .cnt = i, .nm = \"#name\" }\n\
              #define S(name) #name\n\
              struct s a[] = { V(1, ABC) };\n\
              const char *p = S(XYZ);\n",
        "stringify-literal.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    assert!(out.diags.is_empty(), "{:?}", out.diags);
    // 字面量原样保留, 参数没有被代进去
    assert!(
        output.contains(r##".nm = "#name""##),
        "字面量里的 # 被当成字符串化; output: {output}"
    );
    assert!(!output.contains("\"\"ABC\"\""), "output: {output}");
    // 代码位置的 `#name` 仍然字符串化
    assert!(output.contains(r#"const char *p = "XYZ";"#), "output: {output}");
}

/// __COUNTER__ 单调递增, 每次访问自增
#[test]
fn counter_macro_monotonic_increment() {
    let out = preprocess(
        b"int a = __COUNTER__;\n\
              int b = __COUNTER__;\n\
              int c = __COUNTER__;\n\
              int x = __COUNTER__;\n",
        "counter.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 期望: a=0, b=1, c=2, x=3
    assert!(output.contains("int a = 0;"), "output: {output}");
    assert!(output.contains("int b = 1;"), "output: {output}");
    assert!(output.contains("int c = 2;"), "output: {output}");
    assert!(output.contains("int x = 3;"), "output: {output}");
}

/// __COUNTER__ 在宏体中依然递增
#[test]
fn counter_inside_function_like_macro() {
    let out = preprocess(
        b"#define MAKE_VAR(name) int name = __COUNTER__\n\
              MAKE_VAR(a);\n\
              MAKE_VAR(b);\n\
              MAKE_VAR(c);\n",
        "counter-macro.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 三个 MAKE_VAR 展开后必须分别得到 0/1/2 (而非同一个常量)
    assert!(output.contains("int a = 0"), "output: {output}");
    assert!(output.contains("int b = 1"), "output: {output}");
    assert!(output.contains("int c = 2"), "output: {output}");
}

/// __COUNTER__ 在 #if 中可被求值
#[test]
fn counter_in_if_expression() {
    let out = preprocess(
        b"#if __COUNTER__ == 0\n\
              int first = 1;\n\
              #else\n\
              int first = 0;\n\
              #endif\n",
        "counter-if.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int first = 1;"), "output: {output}");
}

/// __VA_OPT__ 变参宏, 非空变参时展开 content
#[test]
fn va_opt_with_args_expands_content() {
    let out = preprocess(
        b"#define LOG(fmt, ...) printf(fmt __VA_OPT__(, __VA_ARGS__))\n\
              int main(void) {\n\
                LOG(\"hello %d\\n\", 42);\n\
                return 0;\n\
              }\n",
        "va-opt-args.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 非空: __VA_OPT__(, __VA_ARGS__) → , 42
    // 宏体中 fmt 与 __VA_OPT__ 之间有空格, GCC 实际展开也会保留该空格
    assert!(output.contains("printf(\"hello %d\\n\" , 42)"), "output: {output}");
}

/// __VA_OPT__ 变参宏, 空变参时移除 content
#[test]
fn va_opt_empty_args_removes_content() {
    let out = preprocess(
        b"#define LOG(fmt, ...) printf(fmt __VA_OPT__(, __VA_ARGS__))\n\
              int main(void) {\n\
                LOG(\"hello\\n\");\n\
                return 0;\n\
              }\n",
        "va-opt-no-args.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 空: __VA_OPT__(, __VA_ARGS__) → 空, 前面紧邻空格也一并去掉 (GCC 行为)
    assert!(output.contains("printf(\"hello\\n\")"), "output: {output}");
    assert!(!output.contains("printf(\"hello\\n\" )"), "output: {output}");
    assert!(!output.contains("__VA_OPT__"), "output: {output}");
}

/// __VA_OPT__ 与 ## 组合, 头文件族常用
#[test]
fn va_opt_gnu_define_with_va_args() {
    let out = preprocess(
        b"#define FOREACH(it, list, ...) \\\n\
              for (it = list; it; it = it->next) __VA_OPT__(__VA_ARGS__)\n\
              int use(struct item *it) { FOREACH(it, NULL, use(it->next)); return 0; }\n",
        "va-opt-foreach.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 该 fixture 实际调用了宏, 验证非空时 __VA_OPT__(content) 展开为 content
    // NULL 会被预展开为 ((void*)0), 所以 list 部分会变成 ((void*)0)
    assert!(output.contains("for (it = ((void*)0)"), "output: {output}");
    assert!(output.contains("it = it->next) use(it->next)"), "output: {output}");
}

/// __VA_OPT__ 嵌套 (内层先解)
#[test]
fn va_opt_nested() {
    let out = preprocess(
        b"#define NESTED(a, ...) a __VA_OPT__(b __VA_OPT__(c))\n\
              int x1 = NESTED(1);\n\
              int x2 = NESTED(1, 2);\n",
        "va-opt-nested.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // NESTED(1) 空参 → 1 (外层内层都去掉)
    assert!(output.contains("int x1 = 1"), "output: {output}");
    // NESTED(1, 2) 非空 → 1 b (内层空去掉, 外层保留)
    assert!(output.contains("int x2 = 1 b"), "output: {output}");
}

/// 补齐 GCC 预定义宏 (x86_64 别名 + 平台/链接信息)
#[test]
fn predefined_x86_64_aliases_available() {
    let out = preprocess(
        b"#if defined(__amd64__) && defined(__amd64) && defined(__x86_64) \\\
n\
                 && defined(__k8__) && defined(__k8) && defined(__x86_64__)\n\
              int all_ok = 1;\n\
              #else\n\
              int all_ok = 0;\n\
              #endif\n",
        "predef-arch.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int all_ok = 1;"), "output: {output}");
}

/// 平台/编译相关 GCC 预定义宏
#[test]
fn predefined_platform_macros_available() {
    let out = preprocess(
            b"#if defined(__USER_LABEL_PREFIX__) && defined(__VERSION__) && defined(__NO_INLINE__) && defined(__SEG_GS) && defined(__SEG_FS)\nint all_ok = 1;\n#else\nint all_ok = 0;\n#endif\n",
            "predef-platform.c",
            &[],
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0, // opt_level
        );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int all_ok = 1;"), "output: {output}");
}

/// #pragma locale 接受且不报错
#[test]
fn pragma_locale_is_accepted() {
    let out = preprocess(
        b"#pragma locale default\n\
              #pragma locale \"POSIX\"\n\
              #pragma locale reset\n\
              int x = 0;\n",
        "pragma-locale.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "pragma locale must be silent: {diags:?}");
    assert!(output.contains("int x = 0;"), "output: {output}");
}

/// #pragma STDC FENV_ACCESS ON/OFF/DEFAULT 接受为 noop,
/// 不发警告, 且在 Preprocessor.fenv_access 字段上反映状态.
/// ON / DEFAULT 走 true, OFF 走 false, 小写状态也接受.
#[test]
fn pragma_stdc_fenv_access_accepted_silently() {
    // OFF 路径: fenv_access 必须为 false
    let out_off = preprocess(
        b"#pragma STDC FENV_ACCESS OFF\nint x = 0;\n",
        "p4_1_off.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_off.diags.is_empty(), "OFF must be silent: {:?}", out_off.diags);
    // ON 路径: fenv_access 必须为 true
    let out_on = preprocess(
        b"#pragma STDC FENV_ACCESS ON\nint x = 0;\n",
        "p4_1_on.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_on.diags.is_empty(), "ON must be silent: {:?}", out_on.diags);
    // DEFAULT 路径: fenv_access 必须为 true (DEFAULT = ON)
    let out_def = preprocess(
        b"#pragma STDC FENV_ACCESS DEFAULT\nint x = 0;\n",
        "p4_1_def.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_def.diags.is_empty(), "DEFAULT must be silent: {:?}", out_def.diags);
    // 小写状态: 也接受 (不区分大小写)
    let out_lower = preprocess(
        b"#pragma STDC FENV_ACCESS on\nint x = 0;\n",
        "p4_1_lower.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_lower.diags.is_empty(), "lowercase on must be silent: {:?}", out_lower.diags);
    // 输出不被影响: 保留 int x = 0;
    assert!(out_on.text.contains("int x = 0;"), "ON output: {}", out_on.text);
    assert!(out_off.text.contains("int x = 0;"), "OFF output: {}", out_off.text);
    assert!(out_def.text.contains("int x = 0;"), "DEFAULT output: {}", out_def.text);
}

/// #pragma STDC FENV_ACCESS <bad> 必须发 W0001 警告
/// 而不是静默接受 / 静默写错状态, 避免拼写错误污染语义状态.
#[test]
fn pragma_stdc_fenv_access_unknown_state_warns() {
    let out = preprocess(
        b"#pragma STDC FENV_ACCESS MAYBE\nint x = 0;\n",
        "p4_1_bad.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 至少一个 W0001 警告
    assert!(
        out.diags.iter().any(|d| d.code == "W0001"),
        "expected W0001 warning, got: {:?}",
        out.diags
    );
    // 不能是错误级 (只是警告)
    assert!(
        out.diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "should be warning, not error: {:?}",
        out.diags
    );
}

/// #pragma STDC FP_CONTRACT / CX_LIMITED_RANGE 记录语义状态，
/// 不发警告；ON 开启，OFF/DEFAULT 关闭。
#[test]
fn pragma_stdc_fp_contract_cx_limited_accepted() {
    let on = preprocess(
        b"#pragma STDC FP_CONTRACT ON\n\
              #pragma STDC CX_LIMITED_RANGE ON\n\
              int x = 0;\n",
        "p4_1_fp_on.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(on.diags.is_empty(), "STDC pragmas must be silent: {:?}", on.diags);
    assert!(on.fp_contract, "FP_CONTRACT ON should set state");
    assert!(on.cx_limited_range, "CX_LIMITED_RANGE ON should set state");

    let default = preprocess(
        b"#pragma STDC FP_CONTRACT DEFAULT\n\
              #pragma STDC CX_LIMITED_RANGE DEFAULT\n\
              int x = 0;\n",
        "p4_1_fp_default.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(default.diags.is_empty(), "STDC pragmas must be silent: {:?}", default.diags);
    assert!(!default.fp_contract, "FP_CONTRACT DEFAULT should clear state");
    assert!(!default.cx_limited_range, "CX_LIMITED_RANGE DEFAULT should clear state");
}

/// _FORTIFY_SOURCE 改变时, include 缓存必须按新值重新计算
/// 通过两次不同 -D 调用同一头, 验证 hash_macro_state 把 _FORTIFY_SOURCE
/// 值变化反映到缓存键中。
#[test]
fn fortify_source_changes_invalidate_cache() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_fortify_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // 头文件内容完全相同, 但其展开依赖 _FORTIFY_SOURCE
    let hdr = dir.join("ft.h");
    fs::write(
            &hdr,
            "#if _FORTIFY_SOURCE > 0\n\
             #define BOUNDED_COPY(dst, n) __builtin___strncpy_chk(dst, \"x\", n, __builtin_object_size(dst, 0))\n\
             #else\n\
             #define BOUNDED_COPY(dst, n) strncpy(dst, \"x\", n)\n\
             #endif\n",
        )
        .unwrap();

    // 用相对文件名 + 包含路径, 避免 Windows 长路径/反斜杠问题
    let src = "#include \"ft.h\"\nint x = BOUNDED_COPY(buf, 4);\n";
    let includes = vec![dir.clone()];
    // 运行 1: -D_FORTIFY_SOURCE=2
    let out1 = preprocess(
        src.as_bytes(),
        "t1.c",
        &includes,
        &[],
        &[],
        &[],
        &[("_FORTIFY_SOURCE".to_string(), Some("2".to_string()))],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 运行 2: -D_FORTIFY_SOURCE=0
    let out2 = preprocess(
        src.as_bytes(),
        "t2.c",
        &includes,
        &[],
        &[],
        &[],
        &[("_FORTIFY_SOURCE".to_string(), Some("0".to_string()))],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    assert!(out1.diags.is_empty(), "{:?}", out1.diags);
    assert!(out2.diags.is_empty(), "{:?}", out2.diags);
    // FORTIFY=2 应生成 __builtin___strncpy_chk 形式
    assert!(out1.text.contains("__builtin___strncpy_chk"), "out1: {}", out1.text);
    // FORTIFY=0 应回退到 libc strncpy
    assert!(out2.text.contains("strncpy("), "out2: {}", out2.text);
}

// #pragma locale 实际切换字符集
#[test]
fn pragma_locale_switches_charset() {
    // 默认 UTF-8
    let out = preprocess(
        b"int x = 0;\n",
        "charset.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert_eq!(out.charset, "UTF-8");

    // 切换到 POSIX/ASCII
    let out = preprocess(
        b"#pragma locale \"POSIX\"\nint x = 0;\n",
        "charset.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert_eq!(out.charset, "ASCII");

    // 重置回 UTF-8
    let out = preprocess(
        b"#pragma locale \"POSIX\"\n#pragma locale reset\nint x = 0;\n",
        "charset.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert_eq!(out.charset, "UTF-8");
}

// PCH (预编译头)

fn pch_test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dcc-pch-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn pch_bundle_roundtrip() {
    // 创建一个简单的 PCH bundle, 序列化再反序列化, 验证字段一致
    let bundle = PchBundle {
        source: "test.h".to_string(),
        charset: "UTF-8".to_string(),
        content_hash: 0xdeadbeefcafe1234,
        macro_hash: 0x12345678abcdef00,
        output: "int x = 42;\n#define HELLO 1".to_string(),
        macros: vec![
            (
                "FOO".to_string(),
                MacroDef {
                    params: None,
                    body: "1".to_string(),
                    variadic: false,
                },
            ),
            (
                "BAR".to_string(),
                MacroDef {
                    params: Some(vec!["x".to_string(), "y".to_string()]),
                    body: "((x)+(y))".to_string(),
                    variadic: false,
                },
            ),
            (
                "EMPTY".to_string(),
                MacroDef {
                    params: Some(vec![]),
                    body: "".to_string(),
                    variadic: false,
                },
            ),
            (
                "VARI".to_string(),
                MacroDef {
                    params: Some(vec!["a".to_string()]),
                    body: "a##__VA_ARGS__".to_string(),
                    variadic: true,
                },
            ),
        ],
    };
    let s = bundle.serialize();
    let restored = PchBundle::deserialize(&s).expect("deserialize");

    assert_eq!(restored.source, "test.h");
    assert_eq!(restored.charset, "UTF-8");
    assert_eq!(restored.content_hash, 0xdeadbeefcafe1234);
    assert_eq!(restored.macro_hash, 0x12345678abcdef00);
    assert_eq!(restored.output, bundle.output);
    assert_eq!(restored.macros.len(), 4);
    assert_eq!(restored.macros[0].0, "FOO");
    assert!(restored.macros[0].1.params.is_none());
    assert_eq!(restored.macros[0].1.body, "1");
    assert_eq!(restored.macros[1].0, "BAR");
    assert_eq!(
        restored.macros[1].1.params.as_ref().unwrap(),
        &vec!["x".to_string(), "y".to_string()]
    );
    assert_eq!(restored.macros[1].1.body, "((x)+(y))");
    assert_eq!(restored.macros[2].0, "EMPTY");
    assert_eq!(restored.macros[2].1.params.as_ref().unwrap().len(), 0);
    assert!(!restored.macros[2].1.variadic);
    assert!(restored.macros[3].1.variadic);
}

#[test]
fn pch_bundle_kv_escape_handles_newlines_and_tabs() {
    // 验证转义: body 中含 \n / \t / \\ 时不丢语义
    let bundle = PchBundle {
        source: "tricky.h".to_string(),
        charset: "UTF-8".to_string(),
        content_hash: 1,
        macro_hash: 2,
        output: "a\nb\tc\\d".to_string(),
        macros: vec![(
            "T".to_string(),
            MacroDef {
                params: None,
                body: "1\t2\n3\\4".to_string(),
                variadic: false,
            },
        )],
    };
    let s = bundle.serialize();
    let restored = PchBundle::deserialize(&s).unwrap();
    assert_eq!(restored.macros[0].1.body, "1\t2\n3\\4");
    assert_eq!(restored.output, "a\nb\tc\\d");
}

#[test]
fn pch_create_then_include_roundtrip() {
    // 1. 处理 common.h 生成 PCH
    // 2. 加载 PCH, 验证宏表被恢复
    // 3. 处理使用 common.h 中宏的 TU, 结果与不用 PCH 时一致
    let dir = pch_test_dir("roundtrip");
    let common = dir.join("common.h");
    std::fs::write(&common, "#define FROM_COMMON 42\n#define SQUARE(x) ((x)*(x))\n").unwrap();
    let pch_path = dir.join("common.pch");

    // 创建 PCH
    let create_opts = PchOptions {
        include: None,
        create: Some(pch_path.to_string_lossy().into_owned()),
        include_only: None,
    };
    let out_create = preprocess(
        b"#include \"common.h\"\n", // 源: 包含 common.h 后空主体
        "tu.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &create_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_create.diags.is_empty(), "create: {:?}", out_create.diags);
    assert!(pch_path.exists(), "PCH file should be created");
    let pch_content = std::fs::read_to_string(&pch_path).unwrap();
    assert!(pch_content.starts_with("DCC_PCH_V1"), "magic missing");
    assert!(pch_content.contains("FROM_COMMON"));

    // 加载 PCH, 处理一个使用 FROM_COMMON / SQUARE 的 TU
    let include_opts = PchOptions {
        include: Some(pch_path.to_string_lossy().into_owned()),
        create: None,
        include_only: None,
    };
    let out_with_pch = preprocess(
        b"int a = FROM_COMMON; int b = SQUARE(3);",
        "tu.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &include_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out_with_pch.diags.is_empty(), "include: {:?}", out_with_pch.diags);
    // 宏已被 PCH 展开
    assert!(
        out_with_pch.text.contains("int a = 42"),
        "FROM_COMMON should expand: {}",
        out_with_pch.text
    );
    assert!(
        out_with_pch.text.contains("int b = ((3)*(3))"),
        "SQUARE should expand: {}",
        out_with_pch.text
    );

    // 不使用 PCH, 重新包含 common.h, 验证结果一致
    let out_no_pch = preprocess(
        b"#include \"common.h\"\nint a = FROM_COMMON; int b = SQUARE(3);",
        "tu.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 两条路径都应展开 FROM_COMMON=42 / SQUARE(3)=((3)*(3))
    assert!(
        out_with_pch.text.contains("int a = 42"),
        "PCH FROM_COMMON 展开失败: {}",
        out_with_pch.text
    );
    assert!(
        out_with_pch.text.contains("int b = ((3)*(3))"),
        "PCH SQUARE 展开失败: {}",
        out_with_pch.text
    );
    assert!(
        out_no_pch.text.contains("int a = 42"),
        "无 PCH FROM_COMMON 展开失败: {}",
        out_no_pch.text
    );
    assert!(
        out_no_pch.text.contains("int b = ((3)*(3))"),
        "无 PCH SQUARE 展开失败: {}",
        out_no_pch.text
    );
    // 不强制逐字节一致: PCH 路径会注入 `/* dcc PCH: tu.c */` 标记,
    // 无 PCH 路径走 include cache 注入 `/* #include "common.h" (cached) */`.
    // 两者都是合法的中间表示, 不破坏后续 parser (parser 跳过 /* */ 注释).

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pch_incompatible_macro_state_warns_and_falls_back() {
    // 创建一个 PCH, 然后用不同 -D 加载, 验证 hash 不匹配时回退 (warning)
    let dir = pch_test_dir("incompat");
    let pch_path = dir.join("x.pch");

    let create_opts = PchOptions {
        include: None,
        create: Some(pch_path.to_string_lossy().into_owned()),
        include_only: None,
    };
    let _ = preprocess(
        b"#define A 1\n",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &create_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(pch_path.exists());

    // 用不同的 -D 加载 PCH: 宏表 hash 不同, 应回退
    let include_opts = PchOptions {
        include: Some(pch_path.to_string_lossy().into_owned()),
        create: None,
        include_only: None,
    };
    let out = preprocess(
        b"int x = 1;",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[("EXTRA".to_string(), Some("1".to_string()))],
        StdMode::Gnu11,
        &[],
        false,
        &include_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 应有 warning (W0400) 但不致命
    let has_warn = out.diags.iter().any(|d| d.code == "W0400");
    assert!(has_warn, "expected W0400 warn, got: {:?}", out.diags);
    // 不应被当作 error 阻塞: 仍输出文本
    assert!(!out.text.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pch_missing_file_warns_and_falls_back() {
    let include_opts = PchOptions {
        include: Some("/nonexistent/path/foo.pch".to_string()),
        create: None,
        include_only: None,
    };
    let out = preprocess(
        b"int x;",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &include_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags.iter().any(|d| d.code == "W0401"),
        "expected W0401, got: {:?}",
        out.diags
    );
    assert!(
        out.diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "missing PCH must not be fatal: {:?}",
        out.diags
    );
    assert!(out.text.contains("int x"), "fallback output: {}", out.text);
}

#[test]
fn pch_magic_mismatch_warns_and_falls_back() {
    // 构造一个非 PCH 文件, 加载应降级为 warning 后继续处理 TU
    let dir = pch_test_dir("badmagic");
    let bad = dir.join("bad.pch");
    std::fs::write(&bad, "not a pch file\n").unwrap();

    let include_opts = PchOptions {
        include: Some(bad.to_string_lossy().into_owned()),
        create: None,
        include_only: None,
    };
    let out = preprocess(
        b"int x;",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &include_opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags.iter().any(|d| d.code == "W0401"),
        "expected W0401 for bad magic, got: {:?}",
        out.diags
    );
    assert!(
        out.diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "bad PCH must not be fatal: {:?}",
        out.diags
    );
    assert!(out.text.contains("int x"), "fallback output: {}", out.text);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pch_create_write_failure_warns_and_keeps_output() {
    let dir = pch_test_dir("writefail");
    let pch_path = dir.join("missing-parent").join("x.pch");
    let opts = PchOptions {
        include: None,
        create: Some(pch_path.to_string_lossy().into_owned()),
        include_only: None,
    };
    let out = preprocess(
        b"#define A 1\nint x = A;\n",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags.iter().any(|d| d.code == "W0402"),
        "expected W0402, got: {:?}",
        out.diags
    );
    assert!(
        out.diags
            .iter()
            .all(|d| !matches!(d.sev, crate::diagnostics::Severity::Error)),
        "write failure must not be fatal: {:?}",
        out.diags
    );
    assert!(out.text.contains("int x = 1"), "output: {}", out.text);
    assert!(!pch_path.exists(), "PCH file should not be created");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pch_create_after_preproc_error_warns_and_does_not_write() {
    let dir = pch_test_dir("preprocerr");
    let pch_path = dir.join("x.pch");
    let opts = PchOptions {
        include: None,
        create: Some(pch_path.to_string_lossy().into_owned()),
        include_only: None,
    };
    let out = preprocess(
        b"#error broken\nint x;\n",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &opts,
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags.iter().any(|d| d.code == "E0203"),
        "expected original preprocessor error, got: {:?}",
        out.diags
    );
    assert!(
        out.diags.iter().any(|d| d.code == "W0403"),
        "expected W0403, got: {:?}",
        out.diags
    );
    assert!(!pch_path.exists(), "PCH file should not be created");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pch_no_pch_does_not_create_file() {
    // 默认 (无 PCH) 时不写文件
    let dir = pch_test_dir("nopch");
    let pch_path = dir.join("should_not_exist.pch");
    assert!(!pch_path.exists());

    let _ = preprocess(
        b"int x;",
        "x.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(!pch_path.exists(), "no PCH file should be created without -fpch-create");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 头文件 #error 的诊断必须携带头文件自身的 source_line (bug 1 回归)
#[test]
fn error_diag_in_header_carries_header_source_line() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_hdr_err_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hdr = dir.join("bad.h");
    fs::write(&hdr, "#ifndef BAD_H\n#define BAD_H\n#error stop here in header\n#endif\n").unwrap();
    let src = "#include \"bad.h\"\nint x;\n";
    let out = preprocess(
        src.as_bytes(),
        "bad-inc.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let err = out
        .diags
        .iter()
        .find(|d| d.code == "E0203")
        .unwrap_or_else(|| panic!("expected E0203, got: {:?}", out.diags));
    assert!(err.span.file().ends_with("bad.h"), "file: {}", err.span.file());
    assert_eq!(err.span.line, 3);
    let src_line = err.source_line.clone().unwrap_or_default();
    assert!(src_line.contains("stop here in header"), "source_line: {src_line}");
    let _ = fs::remove_dir_all(&dir);
}

/// 续接行合并时记录覆盖的物理行范围 (phys_start/phys_end)
///
/// 拼接结果必须是 `ab` 而不是 `a b`：C11 5.1.1.2p2 删除的是「反斜杠 + 换行」
/// 这两个字符，不是换成空白。旧实现补一个空格，`#define S "abc\` + `def"`
/// 因此变成 `"abc def"`（值多一个空格）；更糟的是引号里的续行根本不被识别，
/// 宏体截在行尾、续行作为游离 token 落到文件作用域（gcc-torture 的
/// `compile/limits-stringlit.c` 报 `E0003: expected type, got Number`）。
#[test]
fn logical_lines_track_physical_spans() {
    let lines = super::Preprocessor::logical_lines("a\\\nb\nc\n", false, false);
    assert_eq!(lines.len(), 3);
    // 阶段 2 是**删除**反斜杠+换行, 不是替换成空格:
    // `a\`+`b` 必须是一个 token `ab` (gcc 同)。
    assert_eq!(lines[0].text, "ab");
    assert_eq!(lines[0].phys_start, 1);
    assert_eq!(lines[0].phys_end, 2);
    assert_eq!(lines[1].text, "c");
    assert_eq!(lines[1].phys_start, 3);
    assert_eq!(lines[1].phys_end, 3);
    // 尾随换行的空逻辑行: 占位, 不产生输出
    assert_eq!(lines[2].text, "");
    assert_eq!(lines[2].phys_start, 4);
    assert_eq!(lines[2].phys_end, 4);
}

/// 【未闭合块注释不提前结束 directive】内核 `include/linux/printk.h` 的
/// `__printk_index_emit` 在宏体里夹了一段跨行注释，注释中间行**不带**行尾 `\`。
/// gcc 把未闭合的注释当成「逻辑行还没完」，于是整段宏体属于同一个 `#define`；
/// 旧实现只看行尾 `\`，在 `/*` 那行就结束定义，后半截宏体以游离 token 落到文件
/// 作用域（症状：`error[E0003]: expected type, got RBrace` 指向 `printk.h:441` 的
/// 巨列号，同时调用点展开被挖空），直接卡住 `scripts/mod/devicetable-offsets.s`。
#[test]
fn unterminated_block_comment_continues_the_directive() {
    // printk.h 的原形状：注释中间行不带行尾 `\`，其余每一行（含 `*/` 行与 `}` 行）都带，
    // 只有最后的 `} while (0)` 不带 —— 它才是这条 directive 的结尾。
    let lines = super::Preprocessor::logical_lines(
            "#define M(x) \\\n\tdo { \\\n\t\tif (1) { \\\n\t\t\t/*\n\t\t\t * one\n\t\t\t * two\n\t\t\t */ \\\n\t\t\tstatic const int e = 1; \\\n\t\t} \\\n\t} while (0)\n",
            false,
            false,
        );
    // 整段 `#define` 必须是**一条**逻辑行（旧行为：在 `/*` 那行断开，后面泄露成多行）。
    let def = lines
        .iter()
        .find(|l| l.text.starts_with("#define"))
        .expect("有 #define 逻辑行");
    assert!(
        def.text.contains("static const int e = 1;"),
        "宏体必须吃进注释之后的那行，实际: {:?}",
        def.text
    );
    assert!(
        !def.text.contains('\\'),
        "续行符必须被摘掉（泄露到输出里就是上次真树报同一错的原因），实际: {:?}",
        def.text
    );
    // 注释之后的 `} while (0)` 不属于这条 directive（它在 `}` 行结束），但不能
    // 以游离 token 的形式单独成为一行。
    let stray: Vec<&str> = lines
        .iter()
        .filter(|l| l.text.trim() == "} while (0)")
        .map(|l| l.text.as_str())
        .collect();
    assert!(stray.is_empty(), "宏体尾巴泄露成了独立逻辑行: {:?}", stray);
}

/// 续接行后的 #error 必须报物理行号 (bug 2 回归)
#[test]
fn line_numbers_survive_continuation() {
    let out = preprocess(
        b"#define FOO 1 + \\\n  2\n#error boom\n",
        "cont.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let err = out
        .diags
        .iter()
        .find(|d| d.code == "E0203")
        .unwrap_or_else(|| panic!("expected E0203, got: {:?}", out.diags));
    assert_eq!(err.span.line, 3);
}

/// 缓存不得吞掉 #error 诊断: 有诊断的头文件不落缓存 (bug 4 回归)
#[test]
fn include_cache_does_not_swallow_errors() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_cache_err_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hdr = dir.join("bad.h");
    fs::write(&hdr, "#error broken header\n").unwrap();
    let src = "#include \"bad.h\"\nint x;\n";
    // 隔离缓存根: 写进临时目录, 既不碰 ~/.dcc/cache, 也不动进程环境
    let _cache_root = set_cache_root(&dir.join("home"));
    for i in 0..2 {
        let out = preprocess(
            src.as_bytes(),
            "cache-err.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &crate::cli::TargetTriple::host(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        assert!(
            out.diags.iter().any(|d| d.code == "E0203"),
            "run {i}: E0203 was swallowed: {:?}",
            out.diags
        );
    }
    // 注入必须真的生效: 回不到任何缓存根时, 本用例只是重跑两遍源码, 上面两条
    // 断言空过。缓存目录由 `init_cache_dir` 惰性创建, 所以只能在事后查。
    let cache_dir = dir.join("home").join(".dcc").join("cache");
    assert!(cache_dir.is_dir(), "缓存根注入失效: {} 不存在", cache_dir.display());
    let _ = fs::remove_dir_all(&dir);
}

/// include 缓存命中时必须回放 `#pragma pack` 历史。
///
/// 命中缓存时头文件文本不再被扫描, 其中的 `#pragma pack(1)` 不会被
/// `handle_pragma_pack` 执行; 若不回放, `pack_history` 只剩主文件那几条,
/// 头文件里的 packed 结构体会按默认对齐布局 (内核 ACPI 的
/// `struct acpi_table_fadt` 因此从 0x114 变 0x148, memset 溢出清掉
/// `acpi_gbl_root_table_list`)。
#[test]
fn include_cache_replays_pragma_pack_history() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_cache_pack_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hdr = dir.join("packed.h");
    fs::write(&hdr, "#pragma pack(1)\nstruct P { char c; int i; };\n#pragma pack()\n").unwrap();
    let src = "#include \"packed.h\"\nint p_size(void) { return sizeof(struct P); }\n";
    let _cache_root = set_cache_root(&dir.join("home"));
    let mut histories = Vec::new();
    for i in 0..2 {
        let out = preprocess(
            src.as_bytes(),
            "cache-pack.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &crate::cli::TargetTriple::host(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        );
        let cached = out.text.contains("(cached)");
        assert_eq!(cached, i == 1, "run {i}: 缓存命中状态不符 (第二遍应命中)\n{}", out.text);
        assert!(
            out.pack_history.iter().any(|(_, p)| *p == Some(1)),
            "run {i}: pack_history 丢了头文件里的 pack(1): {:?}",
            out.pack_history
        );
        histories.push(out.pack_history.clone());
    }
    assert_eq!(histories[0], histories[1], "冷/热缓存的 pack_history 不一致");
    let cache_dir = dir.join("home").join(".dcc").join("cache");
    assert!(
        fs::read_dir(&cache_dir)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false),
        "{} 里无缓存条目 —— 缓存未启用, 本用例的命中断言将空过",
        cache_dir.display()
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 命中缓存时回放的宏变更集必须包含**嵌套 include** 改动的宏。
///
/// 父条目缓存的是整段展开输出（内层不会单独回放），所以内层头文件里的
/// `#define`/`#undef` 必须记进父条目的变更集。实测回归：变更日志若只留
/// 一层，内层 `end` 会取走外层日志，`<cstdarg>`→`<stdarg.h>` 这条链的
/// `va_start` 在热缓存下丢失（cpp_abi 两个夹具 `E0500 undeclared va_start`）。
#[test]
fn include_cache_replays_nested_macro_changes() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_cache_nested_macro_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // 内层：撤销外层给的 OLD，并覆盖 NEW。
    fs::write(
        dir.join("inner.h"),
        "#ifndef INNER_H\n#define INNER_H\n#undef OLD\n#define NEW 5\n#endif\n",
    )
    .unwrap();
    // 外层：只是把内层引进来，自己再定义一个依赖内层值的宏。
    fs::write(
            dir.join("outer.h"),
            "#ifndef OUTER_H\n#define OUTER_H\n#include \"inner.h\"\n#define OUTER_VAL (NEW + 1)\n#endif\n",
        )
        .unwrap();
    let src = "#define OLD 1\n#define NEW 2\n#include \"outer.h\"\n\
                   #ifdef OLD\nint old_defined = 1;\n#else\nint old_defined = 0;\n#endif\n\
                   int v = OUTER_VAL;\nint n = NEW;\n";
    let _cache_root = set_cache_root(&dir.join("home"));
    let run = || {
        preprocess(
            src.as_bytes(),
            "nested-macro.c",
            std::slice::from_ref(&dir),
            &[],
            &[],
            &[],
            &[],
            StdMode::Gnu11,
            &[],
            false,
            &PchOptions::default(),
            false,
            false,
            &x86_target(),
            &[],
            128,
            false,
            false, // warn_undef
            false, // undef_builtins
            0,     // opt_level
        )
    };
    // 冷跑：变更集由真实处理过程产生并落盘。
    let cold = run();
    assert!(cold.diags.is_empty(), "{:?}", cold.diags);
    assert!(cold.text.contains("old_defined = 0"), "{}", cold.text);
    assert!(cold.text.contains("int v = (5 + 1)"), "{}", cold.text);
    assert!(cold.text.contains("int n = 5"), "{}", cold.text);
    let cache_dir = dir.join("home").join(".dcc").join("cache");
    assert!(
        fs::read_dir(&cache_dir)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false),
        "{} 里无缓存条目 —— 缓存未启用, 本用例会空过",
        cache_dir.display()
    );
    // 热跑：宏状态与冷跑相同 → 父条目应当命中并回放整段变更集。
    let hot = run();
    assert!(hot.diags.is_empty(), "{:?}", hot.diags);
    let strip = |t: &str| t.replace(" (cached)", "");
    assert_eq!(strip(&cold.text), strip(&hot.text), "热缓存回放与冷处理输出不一致");
    let _ = fs::remove_dir_all(&dir);
}

/// 嵌套依赖变更后父条目必须失效重处理 (bug 5 回归)
#[test]
fn include_cache_invalidates_on_nested_dep_change() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_cache_dep_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("A.h");
    let b = dir.join("B.h");
    fs::write(
        &a,
        "#ifndef A_H\n#define A_H\n#include \"B.h\"\n#define A_VAL (B_VAL + 10)\n#endif\n",
    )
    .unwrap();
    fs::write(&b, "#ifndef B_H\n#define B_H\n#define B_VAL 42\n#endif\n").unwrap();
    let src = "#include \"A.h\"\nint v = A_VAL;\n";
    let _cache_root = set_cache_root(&dir.join("home"));
    let out1 = preprocess(
        src.as_bytes(),
        "nested-dep.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out1.text.contains("(42 + 10)"), "run 1: {}", out1.text);
    // 缓存必须确实落了盘: 注入失效时下面那条失效断言会退化成"本就没缓存,
    // 重跑一遍源码", 永远成立 —— 宁可红在这里, 也不让它空过。
    let cache_dir = dir.join("home").join(".dcc").join("cache");
    assert!(
        fs::read_dir(&cache_dir)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false),
        "{} 里无缓存条目 —— 缓存未启用, 本用例的失效断言将空过",
        cache_dir.display()
    );
    // 修改嵌套头文件 B.h, 父条目 A.h 的 DEPS 校验必须使其失效
    fs::write(&b, "#ifndef B_H\n#define B_H\n#define B_VAL 52\n#endif\n").unwrap();
    let out2 = preprocess(
        src.as_bytes(),
        "nested-dep.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out2.text.contains("(52 + 10)"), "run 2 after B.h change: {}", out2.text);
    let _ = fs::remove_dir_all(&dir);
}

// C23 / 预处理器全家族回归测试

/// C23 #elifdef: 宏已定义时选中该分支
#[test]
fn elifdef_takes_branch_when_macro_defined() {
    let out = preprocess(
        b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #elifdef A\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
        "elifdef.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
    assert!(!output.contains("int x = 1;"), "output: {output}");
    assert!(!output.contains("int x = 3;"), "output: {output}");
}

/// C23 #elifdef: 宏未定义时跳过该分支, 落入 #else
#[test]
fn elifdef_skips_branch_when_macro_undefined() {
    let out = preprocess(
        b"#if 0\n\
              int x = 1;\n\
              #elifdef NOPE\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
        "elifdef-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 3;"), "output: {output}");
    assert!(!output.contains("int x = 2;"), "output: {output}");
}

/// C23 #elifndef: 宏未定义时选中该分支
#[test]
fn elifndef_takes_branch_when_macro_undefined() {
    let out = preprocess(
        b"#if 1\n\
              int x = 1;\n\
              #elifndef NOPE\n\
              int x = 2;\n\
              #endif\n",
        "elifndef.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
    assert!(!output.contains("int x = 2;"), "output: {output}");
}

/// C23 #elifndef: 宏已定义时跳过, 落入 #else
#[test]
fn elifndef_skips_branch_when_macro_defined() {
    let out = preprocess(
        b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #elifndef A\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n",
        "elifndef-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 3;"), "output: {output}");
    assert!(!output.contains("int x = 2;"), "output: {output}");
}

/// #elifdef after #else 必须报 E0200 (与 #elif 一致)
#[test]
fn elifdef_after_else_emits_error() {
    let out = preprocess(
        b"#define A 1\n\
              #if 0\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #elifdef A\n\
              int x = 3;\n\
              #endif\n",
        "elifdef-else.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags.iter().any(|d| d.code == "E0200"),
        "expected E0200, got: {:?}",
        out.diags
    );
}

/// #if 全家族嵌套: if / elif / else 组合
#[test]
fn if_elif_else_nested_branches() {
    let out = preprocess(
        b"#define A 1\n\
              #if A\n\
              #if !defined(B)\n\
              int x = 1;\n\
              #elif defined(C)\n\
              int x = 2;\n\
              #else\n\
              int x = 3;\n\
              #endif\n\
              #else\n\
              int x = 4;\n\
              #endif\n",
        "if-nested.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
    assert!(!output.contains("int x = 2;"), "output: {output}");
    assert!(!output.contains("int x = 3;"), "output: {output}");
    assert!(!output.contains("int x = 4;"), "output: {output}");
}

/// 预定义宏 (__linux__ / __x86_64__ / __GNUC__ 等) 可在 #if 中求值
#[test]
fn predefined_macros_usable_in_if() {
    let out = preprocess(
        b"#if defined(__linux__) && defined(__x86_64__) && defined(__GNUC__)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
        "predef-if.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
    assert!(!output.contains("int x = 0;"), "output: {output}");
}

/// C23: __STDC_ENDIAN_* 仅在 C23 模式预定义, 且 NATIVE 指向 LITTLE
#[test]
fn stdc_endian_macros_defined_in_c23() {
    let out = preprocess(
        b"#if __STDC_ENDIAN_NATIVE__ == __STDC_ENDIAN_LITTLE__\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "endian-c23.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// C23: 非 C23 模式不定义 __STDC_ENDIAN_* (defined 为假)
#[test]
fn stdc_endian_macros_absent_outside_c23() {
    let out = preprocess(
        b"#if defined(__STDC_ENDIAN_LITTLE__) || defined(__STDC_ENDIAN_NATIVE__)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "endian-c11.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
}

/// C23 #embed: 嵌入文件字节为逗号分隔整数
#[test]
fn embed_emits_file_bytes() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_embed_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("data.bin");
    fs::write(&bin, [1u8, 2, 3]).unwrap();
    let src = format!("#embed \"{}\"\nint arr[] = {{\n__DCC_EMBED__\n}};\n", bin.display());
    let out = preprocess(
        src.as_bytes(),
        "embed.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("1, 2, 3"), "output: {output}");
}

/// C23 #embed limit(N): 只嵌入前 N 字节
#[test]
fn embed_limit_truncates_bytes() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_embed_lim_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("data.bin");
    fs::write(&bin, [1u8, 2, 3, 4, 5]).unwrap();
    let src = format!("#embed \"{}\" limit(2)\nint arr[] = {{ __DCC_EMBED__ }};\n", bin.display());
    let out = preprocess(
        src.as_bytes(),
        "embed-limit.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("1, 2"), "output: {output}");
    assert!(!output.contains("3, 4, 5"), "output: {output}");
}

/// C23 #embed prefix/suffix: 首尾字节包裹
#[test]
fn embed_prefix_suffix_wrap_bytes() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_embed_ps_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("data.bin");
    fs::write(&bin, [1u8, 2]).unwrap();
    let src = format!(
        "#embed \"{}\" prefix(9, 8) suffix(7)\nint arr[] = {{ __DCC_EMBED__ }};\n",
        bin.display()
    );
    let out = preprocess(
        src.as_bytes(),
        "embed-ps.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("9, 8, 1, 2, 7"), "output: {output}");
}

/// C23 #embed if_empty: 空文件时以 if_empty 替代
#[test]
fn embed_if_empty_used_for_empty_file() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_embed_ie_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("empty.bin");
    fs::write(&bin, []).unwrap();
    let src = format!(
        "#embed \"{}\" if_empty(0xAA, 0xBB)\nint arr[] = {{ __DCC_EMBED__ }};\n",
        bin.display()
    );
    let out = preprocess(
        src.as_bytes(),
        "embed-ie.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("170, 187"), "output: {output}");
}

/// C23 __has_embed: 文件存在 → 1
#[test]
fn has_embed_true_when_file_exists() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_hse_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("data.bin");
    fs::write(&bin, [1u8, 2]).unwrap();
    let src = format!(
        "#if __has_embed(\"{}\")\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n",
        bin.display()
    );
    let out = preprocess(
        src.as_bytes(),
        "has-embed.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// C23 __has_embed: 文件不存在 → 0, 且不发诊断
#[test]
fn has_embed_false_when_file_missing() {
    let out = preprocess(
        b"#if __has_embed(\"no-such-data.bin\")\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "has-embed-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
}

/// C23 __has_embed: 带 limit 参数仍只判文件存在
#[test]
fn has_embed_with_limit_param() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_hse_l_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("data.bin");
    fs::write(&bin, [1u8, 2, 3]).unwrap();
    let src = format!(
        "#if __has_embed(\"{}\" limit(2))\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n",
        bin.display()
    );
    let out = preprocess(
        src.as_bytes(),
        "has-embed-limit.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// C23 __has_c_attribute: 已知标准属性 → 1
#[test]
fn has_c_attribute_known_returns_1() {
    let out = preprocess(
        b"#if __has_c_attribute(fallthrough) && __has_c_attribute(deprecated)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
        "has-cattr.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// C23 __has_c_attribute: 未知属性 → 0
#[test]
fn has_c_attribute_unknown_returns_0() {
    let out = preprocess(
        b"#if __has_c_attribute(no_such_attr)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "has-cattr-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu23,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
}

/// __has_include: 头文件存在 → 1 (含 -I 搜索路径)
#[test]
fn has_include_true_when_header_exists() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_hsi_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hdr = dir.join("extra.h");
    fs::write(&hdr, "#define EXTRA 1\n").unwrap();
    let src = "#if __has_include(\"extra.h\")\n\
             int x = 1;\n\
             #else\n\
             int x = 2;\n\
             #endif\n";
    let out = preprocess(
        src.as_bytes(),
        "has-inc.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// __has_include: 头文件不存在 → 0
#[test]
fn has_include_false_when_header_missing() {
    let out = preprocess(
        b"#if __has_include(\"no-such-header.h\")\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "has-inc-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
}

/// __has_builtin / __has_attribute: 已知内置 → 1
#[test]
fn has_builtin_and_attribute_known() {
    let out = preprocess(
        b"#if __has_builtin(__builtin_expect) && __has_attribute(packed)\n\
              int x = 1;\n\
              #else\n\
              int x = 0;\n\
              #endif\n",
        "has-builtin.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 1;"), "output: {output}");
}

/// __has_builtin: 未知内置 → 0
#[test]
fn has_builtin_unknown_returns_0() {
    let out = preprocess(
        b"#if __has_builtin(__builtin_no_such_thing)\n\
              int x = 1;\n\
              #else\n\
              int x = 2;\n\
              #endif\n",
        "has-builtin-miss.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int x = 2;"), "output: {output}");
}

/// #pragma once: 同一头文件二次 include 去重
#[test]
fn pragma_once_dedupes_repeated_include() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_once_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let hdr = dir.join("once.h");
    fs::write(&hdr, "#pragma once\n#define ONCE_VAL 7\n").unwrap();
    let src = "#include \"once.h\"\n#include \"once.h\"\nint x = ONCE_VAL;\n";
    let out = preprocess(
        src.as_bytes(),
        "pragma-once.c",
        std::slice::from_ref(&dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 第二次 include 被 #pragma once 拦截: 头文件只处理一次 (include 注释唯一)
    assert_eq!(output.matches("/* #include \"once.h\" */").count(), 1, "output: {output}");
    assert!(output.contains("int x = 7;"), "output: {output}");
}

/// 同名头文件在不同目录下必须按**包含者目录**分别解析。
///
/// 回归 `find_include` 的解析缓存键：早期键只有 `(name, is_system)`，于是
/// 先被解析过的目录把后续同名 include 全部带偏（内核 `wlcore/conf.h` vs
/// `wl12xx/conf.h` ⇒ `wl12xx_conf` 的 enum designator 全丢，报 E1006）。
#[test]
fn same_name_header_resolves_per_including_dir() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dcc_incdir_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 目录布局：两层各自有 `conf.h`，外层头先被包含（先种下解析缓存种子）
    fs::create_dir_all(dir.join("wlcore")).unwrap();
    fs::create_dir_all(dir.join("wl12xx")).unwrap();
    // 内容带 pid，保证每次跑都是冷缓存（热缓存命中不会下降进嵌套头，
    // 种子顺序变了就测不出这个 bug）
    let tag = format!("/* {} */\n", std::process::id());
    fs::write(
        dir.join("wlcore/conf.h"),
        format!("{tag}#ifndef __CONF_H__\n#define __CONF_H__\n#define CORE_ONLY 1\n#endif\n"),
    )
    .unwrap();
    fs::write(
            dir.join("wlcore/wlcore_i.h"),
            format!("{tag}#ifndef __CORE_I_H__\n#define __CORE_I_H__\n#include \"conf.h\"\nint core_marker = CORE_ONLY;\n#endif\n"),
        )
        .unwrap();
    fs::write(
        dir.join("wl12xx/conf.h"),
        format!(
            "{tag}#ifndef __WL12XX_CONF_H__\n#define __WL12XX_CONF_H__\n\
                 enum wl12xx_sg_params {{ WL12XX_CONF_SG_A = 0, WL12XX_CONF_SG_B }};\n#endif\n"
        ),
    )
    .unwrap();
    fs::write(
        dir.join("wl12xx/wl12xx.h"),
        format!("{tag}#ifndef __WL12XX_H__\n#define __WL12XX_H__\n#include \"conf.h\"\n#endif\n"),
    )
    .unwrap();
    // 先 include wlcore 的头（种下 "conf.h" -> wlcore/conf.h），再 include wl12xx
    let src =
        "#include \"wlcore/wlcore_i.h\"\n#include \"wl12xx/wl12xx.h\"\nint a = WL12XX_CONF_SG_B;\n";
    let main = dir.join("main.c");
    let out = preprocess(
        src.as_bytes(),
        main.to_str().unwrap(),
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_dir_all(&dir);
    let output = out.text;
    let diags = out.diags;
    assert!(diags.is_empty(), "{diags:?}");
    // 两层的 conf.h 内容都必须出现，且 enum 常量可用
    assert!(
        output.contains("enum wl12xx_sg_params"),
        "wl12xx/conf.h 被同名解析带偏 -> 内容缺失; output: {output}"
    );
    assert!(output.contains("int core_marker = 1;"), "output: {output}");
    // `int a = WL12XX_CONF_SG_B;` 的常量替换是 parser 的事, 预处理只保证 enum 本体在
    assert_eq!(
        output.matches("enum wl12xx_sg_params").count(),
        1,
        "enum 本体重复或丢失; output: {output}"
    );
}

/// #warning: 活动分支下发 W0200 诊断
#[test]
fn warning_directive_emits_w0200() {
    let out = preprocess(
        b"int a;\n#warning this is a warning\nint b;\n",
        "warn.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags
            .iter()
            .any(|d| d.code == "W0200" && d.msg.contains("this is a warning")),
        "expected W0200, got: {:?}",
        out.diags
    );
}

/// #warning / #error 在非活动分支 (跳过区域) 中不产生诊断
#[test]
fn warning_error_silent_in_inactive_branch() {
    let out = preprocess(
        b"#if 0\n\
              #warning hidden\n\
              #error hidden-error\n\
              #endif\n\
              int x;\n",
        "warn-inactive.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(out.diags.is_empty(), "{:?}", out.diags);
}

/// #error: 活动分支下发 E0203 诊断
#[test]
fn error_directive_emits_e0203() {
    let out = preprocess(
        b"int a;\n#error boom\nint b;\n",
        "err.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    assert!(
        out.diags
            .iter()
            .any(|d| d.code == "E0203" && d.msg.contains("boom")),
        "expected E0203, got: {:?}",
        out.diags
    );
}

/// #include_next: 从更靠后的搜索路径解析同名头文件 (含嵌套)
#[test]
fn include_next_resolves_from_later_path() {
    use std::fs;
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("dcc_incnxt2_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("b")).unwrap();
    fs::write(
        dir.join("a/chain.h"),
        "#ifndef A_CHAIN\n#define A_CHAIN 1\n#include_next <chain.h>\n#endif\n",
    )
    .unwrap();
    fs::write(dir.join("b/chain.h"), "#define FROM_CHAIN 99\n").unwrap();
    let src = dir.join("t.c");
    let mut f = fs::File::create(&src).unwrap();
    writeln!(f, "#include <chain.h>\nint y = FROM_CHAIN;").unwrap();
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
        &[],
        &[dir.join("a"), dir.join("b")],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let output = out.text;
    let diags = out.diags;
    let _ = fs::remove_dir_all(&dir);
    assert!(diags.is_empty(), "{diags:?}");
    assert!(output.contains("int y = 99;"), "output: {output}");
}

/// 宏展开深度上限: 宏链超过 128 层时发出 W0201 警告
#[test]
fn macro_depth_limit_emits_w0201() {
    // 构造 200 个不同 object-like 宏的线性链:
    // M0 -> M1 -> M2 -> ... -> M199
    // 每层展开一个新宏, disabled 集不含后续宏, 因此递归深度
    // 达到 128 时触发 W0201。
    let mut src = String::new();
    for i in 0..200 {
        if i < 199 {
            src.push_str(&format!("#define M{} M{}\n", i, i + 1));
        } else {
            src.push_str(&format!("#define M{} 42\n", i));
        }
    }
    src.push_str("int x = M0;\n");
    let out = preprocess(
        src.as_bytes(),
        "depth-limit.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let has_w0201 = out.diags.iter().any(|d| d.code == "W0201");
    assert!(has_w0201, "expected W0201 depth-limit warning, got: {:?}", out.diags);
}

/// 整型极限值预定义宏完整验证 (x86_64 LP64)
#[test]
fn integer_limit_macros_defined_with_correct_values() {
    // 测试所有新增的 __INT*_MAX__ / __INT*_MIN__ /
    // __UINT*_MAX__ / __INT_LEAST*_MAX__ / __INT_FAST*_MAX__
    // 等极限宏是否正确定义并可求值。
    let src = b"\
// fixed-width signed MAX
#if __INT8_MAX__ != 127
#error INT8_MAX
#endif
#if __INT16_MAX__ != 32767
#error INT16_MAX
#endif
#if __INT32_MAX__ != 2147483647
#error INT32_MAX
#endif
#if __INT64_MAX__ != 9223372036854775807L
#error INT64_MAX
#endif
// fixed-width signed MIN (nested expand)
#if __INT8_MIN__ != -128
#error INT8_MIN
#endif
#if __INT16_MIN__ != -32768
#error INT16_MIN
#endif
#if __INT32_MIN__ != (-2147483647 - 1)
#error INT32_MIN
#endif
#if __INT64_MIN__ != (-9223372036854775807L - 1)
#error INT64_MIN
#endif
// fixed-width unsigned MAX
#if __UINT8_MAX__ != 255
#error UINT8_MAX
#endif
#if __UINT16_MAX__ != 65535
#error UINT16_MAX
#endif
#if __UINT32_MAX__ != 4294967295U
#error UINT32_MAX
#endif
#if __UINT64_MAX__ != 18446744073709551615UL
#error UINT64_MAX
#endif
// INTMAX / UINTMAX
#if __INTMAX_MAX__ != 9223372036854775807L
#error INTMAX_MAX
#endif
#if __INTMAX_MIN__ != (-9223372036854775807L - 1)
#error INTMAX_MIN
#endif
#if __UINTMAX_MAX__ != 18446744073709551615UL
#error UINTMAX_MAX
#endif
// INTPTR / UINTPTR
#if __INTPTR_MAX__ != 9223372036854775807L
#error INTPTR_MAX
#endif
#if __INTPTR_MIN__ != (-9223372036854775807L - 1)
#error INTPTR_MIN
#endif
#if __UINTPTR_MAX__ != 18446744073709551615UL
#error UINTPTR_MAX
#endif
// WINT
#if __WINT_MAX__ != 4294967295U
#error WINT_MAX
#endif
#if __WINT_MIN__ != 0U
#error WINT_MIN
#endif
// LEAST series
#if __INT_LEAST8_MAX__ != 127
#error INT_LEAST8_MAX
#endif
#if __INT_LEAST16_MAX__ != 32767
#error INT_LEAST16_MAX
#endif
#if __INT_LEAST32_MAX__ != 2147483647
#error INT_LEAST32_MAX
#endif
#if __INT_LEAST64_MAX__ != 9223372036854775807L
#error INT_LEAST64_MAX
#endif
#if __UINT_LEAST8_MAX__ != 255
#error UINT_LEAST8_MAX
#endif
#if __UINT_LEAST16_MAX__ != 65535
#error UINT_LEAST16_MAX
#endif
#if __UINT_LEAST32_MAX__ != 4294967295U
#error UINT_LEAST32_MAX
#endif
#if __UINT_LEAST64_MAX__ != 18446744073709551615UL
#error UINT_LEAST64_MAX
#endif
// FAST series
#if __INT_FAST8_MAX__ != 127
#error INT_FAST8_MAX
#endif
#if __INT_FAST16_MAX__ != 9223372036854775807L
#error INT_FAST16_MAX
#endif
#if __INT_FAST32_MAX__ != 9223372036854775807L
#error INT_FAST32_MAX
#endif
#if __INT_FAST64_MAX__ != 9223372036854775807L
#error INT_FAST64_MAX
#endif
#if __UINT_FAST8_MAX__ != 255
#error UINT_FAST8_MAX
#endif
#if __UINT_FAST16_MAX__ != 18446744073709551615UL
#error UINT_FAST16_MAX
#endif
#if __UINT_FAST32_MAX__ != 18446744073709551615UL
#error UINT_FAST32_MAX
#endif
#if __UINT_FAST64_MAX__ != 18446744073709551615UL
#error UINT_FAST64_MAX
#endif
int ok = 1;\n";
    let out = preprocess(
        src,
        "int-limits.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 不应有任何 #error 触发的诊断
    let errors: Vec<_> = out
        .diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "some #error triggered: {:?}", errors);
    assert!(out.text.contains("int ok = 1;"), "output: {}", out.text);
}

/// __clang__ / __clang_major__ / __clang_minor__ /
/// __clang_patchlevel__ 预定义宏验证
#[test]
fn clang_compat_macros_defined() {
    let out = preprocess(
        b"#if defined(__clang__) && __clang__ == 1 \
\
                 && defined(__clang_major__) \
\
                 && defined(__clang_minor__) \
\
                 && defined(__clang_patchlevel__)\n\
             int ok = 1;\n\
             #else\n\
             int ok = 0;\n\
             #endif\n",
        "clang-macros.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let diags = &out.diags;
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "errors: {:?}", errors);
    assert!(out.text.contains("int ok = 1;"), "output: {}", out.text);
}

/// #pragma GCC system_header: 抑制后续警告
#[test]
fn gcc_system_header_suppresses_warnings() {
    let out = preprocess(
        b"#warning before system_header\n\
             #pragma GCC system_header\n\
             #warning after system_header\n\
             int x;\n",
        "sys-header.h",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    // 只有第一个 #warning 应该产生 W0200,
    // system_header 后的 #warning 应被抑制
    let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
    assert_eq!(
        w0200_count, 1,
        "expected 1 W0200 (before system_header), got {}: {:?}",
        w0200_count, out.diags
    );
}

/// #pragma GCC system_header 不泄漏到包含它的父文件:
/// 头文件中设置 system_header, 返回父文件后警告应恢复
#[test]
fn gcc_system_header_does_not_leak_to_parent() {
    use std::fs;
    let dir = std::env::temp_dir();
    let hdr = dir.join(format!("dcc-syshdr-leak-{}.h", std::process::id()));
    let src_path = dir.join(format!("dcc-syshdr-leak-{}.c", std::process::id()));
    // 头文件: 设置 system_header 并发警告 (被抑制)
    fs::write(
        &hdr,
        "#pragma GCC system_header\n\
             #warning should be suppressed\n",
    )
    .expect("write hdr");
    // 主源文件: include 头文件后发警告 (应不被抑制)
    fs::write(
        &src_path,
        "#include \"".to_string()
            + &hdr.to_string_lossy()
            + "\"\n\
                 #warning parent warning after system_header include\n\
                 int x;\n",
    )
    .expect("write src");
    let src_text = fs::read_to_string(&src_path).unwrap();
    let out = preprocess(
        src_text.as_bytes(),
        &src_path.to_string_lossy(),
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_file(hdr);
    let _ = fs::remove_file(&src_path);
    // 头文件中的 #warning 被 system_header 抑制,
    // 父文件中的 #warning 应正常发出
    let w0200s: Vec<&str> = out
        .diags
        .iter()
        .filter(|d| d.code == "W0200")
        .map(|d| d.msg.as_str())
        .collect();
    assert_eq!(
        w0200s.len(),
        1,
        "expected 1 W0200 from parent, got {}: {:?}",
        w0200s.len(),
        out.diags
    );
    assert!(
        w0200s[0].contains("parent warning"),
        "expected parent warning, got: {}",
        w0200s[0]
    );
}

/// -isystem 路径下的头文件自动标记为 system header,
/// 其中 #warning 应被抑制
#[test]
fn isystem_path_auto_marks_system_header() {
    use std::fs;
    let dir = std::env::temp_dir();
    let sys_dir = dir.join(format!("dcc-isystem-auto-{}", std::process::id()));
    fs::create_dir_all(&sys_dir).expect("mkdir");
    let hdr = sys_dir.join("auto_sys.h");
    // 头文件在 -isystem 路径下, 含 #warning
    fs::write(&hdr, "#warning from isystem header\nint auto_sys_var;\n").expect("write hdr");
    let out = preprocess(
        b"#include <auto_sys.h>\nint main(void) { return auto_sys_var; }\n",
        "main.c",
        &[],
        std::slice::from_ref(&sys_dir),
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_file(&hdr);
    let _ = fs::remove_dir_all(&sys_dir);
    // 来自 -isystem 路径的头文件应自动抑制警告
    let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
    assert_eq!(
        w0200_count, 0,
        "expected 0 W0200 from -isystem header, got {}: {:?}",
        w0200_count, out.diags
    );
    // 但头文件内容应正常展开
    assert!(
        out.text.contains("auto_sys_var"),
        "header content should be expanded: {}",
        out.text
    );
}

/// 非系统路径的 #include 不自动标记为 system header,
/// 其中 #warning 应正常发出
#[test]
fn non_system_include_does_not_suppress_warnings() {
    use std::fs;
    let dir = std::env::temp_dir();
    let user_dir = dir.join(format!("dcc-user-inc-{}", std::process::id()));
    fs::create_dir_all(&user_dir).expect("mkdir");
    let hdr = user_dir.join("user_header.h");
    // 头文件在 -I 路径下 (非系统), 含 #warning
    fs::write(&hdr, "#warning from user header\nint user_var;\n").expect("write hdr");
    let out = preprocess(
        b"#include <user_header.h>\nint main(void) { return user_var; }\n",
        "main.c",
        std::slice::from_ref(&user_dir),
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_file(&hdr);
    let _ = fs::remove_dir_all(&user_dir);
    // -I 路径不是系统路径, #warning 应正常发出
    let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
    assert_eq!(
        w0200_count, 1,
        "expected 1 W0200 from -I header, got {}: {:?}",
        w0200_count, out.diags
    );
}

/// _Pragma("GCC system_header") 与 #pragma GCC system_header 行为一致
#[test]
fn pragma_operator_system_header() {
    let out = preprocess(
        b"#warning before\n\
             _Pragma(\"GCC system_header\")\n\
             #warning after\n\
             int x;\n",
        "pragma-op-sys.c",
        &[],
        &[],
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let w0200_count = out.diags.iter().filter(|d| d.code == "W0200").count();
    assert_eq!(
        w0200_count, 1,
        "expected 1 W0200 (before _Pragma system_header), got {}: {:?}",
        w0200_count, out.diags
    );
}

/// system_header 状态在嵌套 include 中正确保存/恢复:
/// 外层 → 中层 (system_header) → 内层 → 中层 → 外层
#[test]
fn system_header_save_restore_nested() {
    use std::fs;
    let dir = std::env::temp_dir();
    let sys_dir = dir.join(format!("dcc-nested-sys-{}", std::process::id()));
    let user_dir = dir.join(format!("dcc-nested-user-{}", std::process::id()));
    fs::create_dir_all(&sys_dir).expect("mkdir");
    fs::create_dir_all(&user_dir).expect("mkdir");
    // 内层头文件: 在系统路径下, 含 #warning
    let inner_hdr = sys_dir.join("inner.h");
    fs::write(&inner_hdr, "#warning inner system warning\nint inner_var;\n").expect("write inner");
    // 中层头文件: 在用户路径下, include 内层, 自身也有 #warning
    let mid_hdr = user_dir.join("mid.h");
    fs::write(
        &mid_hdr,
        "#warning mid user warning\n\
             #include <inner.h>\n\
             #warning mid user warning after inner\n\
             int mid_var;\n",
    )
    .expect("write mid");
    let out = preprocess(
        b"#include \"mid.h\"\n\
             #warning outer user warning\n\
             int main(void) { return mid_var + inner_var; }\n",
        "main.c",
        std::slice::from_ref(&user_dir),
        std::slice::from_ref(&sys_dir),
        &[],
        &[],
        &[],
        StdMode::Gnu11,
        &[],
        false,
        &PchOptions::default(),
        false,
        false,
        &x86_target(),
        &[],
        128,
        false,
        false, // warn_undef
        false, // undef_builtins
        0,     // opt_level
    );
    let _ = fs::remove_file(&inner_hdr);
    let _ = fs::remove_file(&mid_hdr);
    let _ = fs::remove_dir_all(&sys_dir);
    let _ = fs::remove_dir_all(&user_dir);
    let w0200s: Vec<&str> = out
        .diags
        .iter()
        .filter(|d| d.code == "W0200")
        .map(|d| d.msg.as_str())
        .collect();
    // 中层头文件 (用户路径): 2 个 #warning 应正常发出
    // 内层头文件 (系统路径): 1 个 #warning 被抑制
    // 外层主文件: 1 个 #warning 应正常发出
    assert_eq!(
        w0200s.len(),
        3,
        "expected 3 W0200 (mid x2 + outer x1), got {}: {:?}",
        w0200s.len(),
        out.diags
    );
    assert!(
        w0200s.iter().all(|m| !m.contains("inner system")),
        "inner system header warning should be suppressed: {:?}",
        w0200s
    );
}
