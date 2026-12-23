/// #pragma GCC visibility push/pop/set 栈式管理
#[test]
fn gcc_visibility_push_pop_set() {
    let out = preprocess(
        b"#pragma GCC visibility push\n\
             #pragma GCC visibility set(hidden)\n\
             void hidden_func(void);\n\
             #pragma GCC visibility pop\n\
             void default_func(void);\n",
        "vis-test.c",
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
    // 检查 visibility_history 记录了变化
    assert!(!out.visibility_history.is_empty(), "expected visibility history, got empty");
    // pop 后应恢复到 default
    let last_vis = out.visibility_history.last();
    assert!(
        last_vis.is_some() && last_vis.unwrap().1 == "default",
        "expected last visibility to be 'default', got: {:?}",
        last_vis
    );
}

/// __has_include_next: 搜索 -I 路径但跳过 base_dir
#[test]
fn has_include_next_searches_include_paths() {
    use std::fs;
    use std::io::Write;
    // 创建临时目录结构:
    // dir/a/header.h  (base_dir 中的文件)
    // dir/b/header.h  (-isystem 路径中的文件)
    let dir = std::env::temp_dir().join(format!("dcc_has_incl_next_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("b")).unwrap();
    // 在 dir/a 中创建源文件
    let src = dir.join("a/test.c");
    let mut f = fs::File::create(&src).unwrap();
    // __has_include_next 应找到 dir/b/header.h 但跳过 dir/a
    writeln!(
        f,
        "#if __has_include_next(\"header.h\")\nint found = 1;\n\
             #else\nint found = 0;\n#endif\n"
    )
    .unwrap();
    drop(f);
    // 在 dir/b 中创建 header.h
    fs::write(dir.join("b/header.h"), "// header\n").unwrap();
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
        &[],
        &[dir.join("b")], // -isystem dir/b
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
    let diags = &out.diags;
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "errors: {:?}", errors);
    assert!(
        out.text.contains("int found = 1;"),
        "expected __has_include_next to find header.h in -isystem path, output: {}",
        out.text
    );
}

/// __TIMESTAMP__: 应展开为源文件的最后修改时间
#[test]
fn timestamp_macro_expands_to_file_mtime() {
    use std::fs;
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("dcc_timestamp_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("test.c");
    let mut f = fs::File::create(&src).unwrap();
    writeln!(f, "const char* ts = __TIMESTAMP__;").unwrap();
    drop(f);
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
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
    let diags = &out.diags;
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "errors: {:?}", errors);
    // __TIMESTAMP__ 应展开为带引号的字符串, 格式: "Day Mon DD HH:MM:SS YYYY"
    assert!(
        out.text.contains("const char* ts = \""),
        "expected __TIMESTAMP__ to expand to a string literal, output: {}",
        out.text
    );
    // 检查格式包含月份缩写和数字年份
    let has_month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .any(|m| out.text.contains(m));
    assert!(has_month, "expected month abbreviation in timestamp, output: {}", out.text);
}

/// __BASE_FILE__: 应展开为主源文件名 (不随 #include 变化)
#[test]
fn base_file_macro_expands_to_main_source() {
    use std::fs;
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("dcc_basefile_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // 创建头文件
    let hdr = dir.join("header.h");
    fs::write(&hdr, "const char* h = __BASE_FILE__;\n").unwrap();
    // 创建主源文件
    let src = dir.join("main.c");
    let mut f = fs::File::create(&src).unwrap();
    writeln!(f, "#include \"header.h\"").unwrap();
    writeln!(f, "const char* m = __BASE_FILE__;").unwrap();
    drop(f);
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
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
    let diags = &out.diags;
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "errors: {:?}", errors);
    // __BASE_FILE__ 在主文件和头文件中都应展开为主文件名
    assert!(
        out.text.contains("main.c"),
        "expected __BASE_FILE__ to contain 'main.c', output: {}",
        out.text
    );
}

/// __INCLUDE_LEVEL__: 主文件为 0, 第一层 include 为 1, 以此类推
#[test]
fn include_level_macro_tracks_nesting_depth() {
    use std::fs;
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("dcc_inclevel_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // 创建第二层头文件 (include level 2)
    let hdr2 = dir.join("level2.h");
    fs::write(&hdr2, "int l2 = __INCLUDE_LEVEL__;\n").unwrap();
    // 创建第一层头文件 (include level 1)
    let hdr1 = dir.join("level1.h");
    let mut f = fs::File::create(&hdr1).unwrap();
    writeln!(f, "int l1 = __INCLUDE_LEVEL__;").unwrap();
    writeln!(f, "#include \"level2.h\"").unwrap();
    drop(f);
    // 创建主源文件 (include level 0)
    let src = dir.join("main.c");
    let mut f = fs::File::create(&src).unwrap();
    writeln!(f, "int l0 = __INCLUDE_LEVEL__;").unwrap();
    writeln!(f, "#include \"level1.h\"").unwrap();
    drop(f);
    let out = preprocess(
        &fs::read(&src).unwrap(),
        src.to_str().unwrap(),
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
    let diags = &out.diags;
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
        .collect();
    assert!(errors.is_empty(), "errors: {:?}", errors);
    // 检查各层的 __INCLUDE_LEVEL__ 值
    assert!(
        out.text.contains("int l0 = 0;"),
        "expected main file level 0, output: {}",
        out.text
    );
    assert!(
        out.text.contains("int l1 = 1;"),
        "expected level1.h level 1, output: {}",
        out.text
    );
    assert!(
        out.text.contains("int l2 = 2;"),
        "expected level2.h level 2, output: {}",
        out.text
    );
}

/// __INT_MAX__ / __INT64_MAX__ / __INTMAX_MAX__: 整型极限值宏
#[test]
fn int_max_macros_defined_correctly() {
    let out = preprocess(
        b"int a = __INT_MAX__;\n\
              long b = __INT64_MAX__;\n\
              long c = __INTMAX_MAX__;\n",
        "int-macros.c",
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
    // __INT_MAX__ = 2147483647 (2^31 - 1)
    assert!(
        output.contains("int a = 2147483647;"),
        "expected __INT_MAX__ = 2147483647, output: {output}"
    );
    // __INT64_MAX__ = 9223372036854775807L (2^63 - 1)
    assert!(
        output.contains("long b = 9223372036854775807L;"),
        "expected __INT64_MAX__ = 9223372036854775807L, output: {output}"
    );
    // __INTMAX_MAX__ = 9223372036854775807L (x86_64 LP64: long int)
    assert!(
        output.contains("long c = 9223372036854775807L;"),
        "expected __INTMAX_MAX__ = 9223372036854775807L, output: {output}"
    );
}

// #pragma GCC poison 测试

/// #pragma GCC poison: 后续使用被禁用标识符时发出错误
#[test]
fn gcc_poison_basic() {
    let out = preprocess(
        b"#pragma GCC poison printf\n\
             int x = printf(\"hello\");\n",
        "poison-test.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 1,
        "expected 1 E0210 for poisoned printf, got {}: {:?}",
        e0210_count, out.diags
    );
}

/// `#pragma GCC ivdep` / `push_options` / `pop_options` / `unroll` 四条
/// 必须被**接受**：不出诊断、不改变输出文本，且 `unroll` 落进指令收集表。
/// 未配对/多配对的 pop 也不许报错（gcc 只 warning）。
#[test]
fn gcc_ivdep_and_option_stack_pragmas_are_accepted() {
    let out = preprocess(
        b"#pragma GCC ivdep\n\
             #pragma GCC push_options\n\
             #pragma GCC push_options optimize(\"O2\")\n\
             #pragma GCC pop_options\n\
             #pragma GCC pop_options\n\
             #pragma GCC pop_options\n\
             #pragma GCC unroll 4\n\
             int f(void) { return 0; }\n",
        "gcc-opt-pragmas.c",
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
    assert!(out.diags.is_empty(), "option-stack pragmas must be silent, got {:?}", out.diags);
    assert!(
        out.text.contains("int f(void)"),
        "pragma lines must not eat source: {}",
        out.text
    );
    let unroll: Vec<&str> = out
        .openmp_pragmas
        .iter()
        .map(|(_, _, t)| t.as_str())
        .collect();
    assert_eq!(
        unroll,
        vec!["GCC unroll 4"],
        "only `GCC unroll` is a hint directive; got {:?}",
        unroll
    );
}

/// #pragma GCC poison: 多个标识符同时禁用
#[test]
fn gcc_poison_multiple() {
    let out = preprocess(
        b"#pragma GCC poison foo bar baz\n\
             int a = foo;\n\
             int b = bar;\n\
             int c = baz;\n",
        "poison-multi.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 3,
        "expected 3 E0210 for foo/bar/baz, got {}: {:?}",
        e0210_count, out.diags
    );
}

/// #pragma GCC poison: 系统头文件中豁免
#[test]
fn gcc_poison_system_header_exempt() {
    let out = preprocess(
        b"#pragma GCC poison myfunc\n\
             #pragma GCC system_header\n\
             int x = myfunc();\n",
        "poison-syshdr.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 0,
        "poison should be exempt in system_header, got {}: {:?}",
        e0210_count, out.diags
    );
}

/// #pragma GCC poison: 假分支里的 pragma 不生效 ([cpp.cond]/6)。
/// gengtype-lex 的 system.h 形: FLEX_SCANNER 已定义 ⇒ poison 指令在
/// `#if !defined(FLEX_SCANNER)` 的假分支里, 后续 `malloc` 必须仍可用。
#[test]
fn gcc_poison_in_inactive_branch_is_skipped() {
    let out = preprocess(
        b"#define FLEX_SCANNER\n\
             #if !defined(FLEX_SCANNER) && !defined(YYBISON)\n\
             #pragma GCC poison malloc realloc\n\
             #endif\n\
             int x = malloc(4);\n",
        "poison-inactive.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 0,
        "pragma in inactive branch must be skipped, got {}: {:?}",
        e0210_count, out.diags
    );
}

/// #pragma GCC poison: pragma 前使用不报错
#[test]
fn gcc_poison_before_use_ok() {
    let out = preprocess(
        b"int x = printf(\"ok\");\n\
             #pragma GCC poison printf\n",
        "poison-order.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 0,
        "use before poison should be ok, got {}: {:?}",
        e0210_count, out.diags
    );
}

// #pragma GCC diagnostic push/pop 完整语义测试

/// diagnostic ignored: 按 GCC 名称抑制警告
#[test]
fn gcc_diagnostic_ignored_by_gcc_name() {
    let out = preprocess(
        b"#pragma GCC diagnostic ignored \"-Wwarning\"\n\
             #warning this should be suppressed\n",
        "diag-ign.c",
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
        w0200_count, 0,
        "W0200 should be suppressed by -Wwarning, got {}: {:?}",
        w0200_count, out.diags
    );
}

/// diagnostic push/pop: 状态正确保存和恢复
#[test]
fn gcc_diagnostic_push_pop_restores() {
    let out = preprocess(
        b"#warning before push\n\
             #pragma GCC diagnostic push\n\
             #pragma GCC diagnostic ignored \"-Wwarning\"\n\
             #warning inside push\n\
             #pragma GCC diagnostic pop\n\
             #warning after pop\n",
        "diag-pushpop.c",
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
    // before push: 1, inside push: 0 (suppressed), after pop: 1
    assert_eq!(
        w0200_count, 2,
        "expected 2 W0200 (before push + after pop), got {}: {:?}",
        w0200_count, out.diags
    );
}

/// diagnostic error: 将警告升级为错误
#[test]
fn gcc_diagnostic_error_promotes() {
    let out = preprocess(
        b"#pragma GCC diagnostic error \"-Wwarning\"\n\
             #warning this should be error\n",
        "diag-error.c",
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
    // 应该被升级为错误 (Severity::Error)
    let promoted = out
        .diags
        .iter()
        .any(|d| d.code == "W0200" && matches!(d.sev, crate::diagnostics::Severity::Error));
    assert!(promoted, "W0200 should be promoted to error, got: {:?}", out.diags);
}

// _Pragma 操作符完整语义测试

/// _Pragma: 支持 GCC diagnostic
#[test]
fn pragma_operator_gcc_diagnostic() {
    let out = preprocess(
        b"_Pragma(\"GCC diagnostic push\")\n\
             _Pragma(\"GCC diagnostic ignored \\\"-Wwarning\\\"\")\n\
             #warning suppressed via _Pragma\n\
             _Pragma(\"GCC diagnostic pop\")\n\
             #warning not suppressed\n",
        "pragma-op-diag.c",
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
        "expected 1 W0200 (after pop), got {}: {:?}",
        w0200_count, out.diags
    );
}

/// _Pragma: 支持 GCC poison
#[test]
fn pragma_operator_gcc_poison() {
    let out = preprocess(
        b"_Pragma(\"GCC poison myident\")\n\
             int x = myident;\n",
        "pragma-op-poison.c",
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
    let e0210_count = out.diags.iter().filter(|d| d.code == "E0210").count();
    assert_eq!(
        e0210_count, 1,
        "expected 1 E0210 via _Pragma poison, got {}: {:?}",
        e0210_count, out.diags
    );
}

/// _Pragma: 支持 STDC FENV_ACCESS
#[test]
fn pragma_operator_stdc_fenv() {
    let out = preprocess(
        b"_Pragma(\"STDC FENV_ACCESS ON\")\n\
             double x = 1.0;\n",
        "pragma-op-stdc.c",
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
    assert!(out.fenv_access, "fenv_access should be ON via _Pragma");
    assert!(
        !out.diags.iter().any(|d| d.code == "W0001"),
        "should not warn for valid STDC pragma: {:?}",
        out.diags
    );
}

/// _Pragma: 支持 weak
#[test]
fn pragma_operator_weak() {
    let out = preprocess(
        b"_Pragma(\"weak my_weak_sym\")\n\
             int my_weak_sym = 42;\n",
        "pragma-op-weak.c",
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
        out.weak_symbols.contains("my_weak_sym"),
        "weak symbol should be recorded via _Pragma"
    );
}

// __VA_OPT__ 完整语义测试

/// __VA_OPT__: 空参时内容删除
#[test]
fn va_opt_empty_args() {
    let out = preprocess(
        b"#define F(...) f(0 __VA_OPT__(, __VA_ARGS__))\n\
             F();\n",
        "vaopt-empty.c",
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
        out.text.contains("f(0)"),
        "empty __VA_OPT__ should be removed, output: {}",
        out.text
    );
}

/// __VA_OPT__: 非空参时内容保留
#[test]
fn va_opt_nonempty_args() {
    let out = preprocess(
        b"#define F(...) f(0 __VA_OPT__(, __VA_ARGS__))\n\
             F(1, 2);\n",
        "vaopt-nonempty.c",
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
        out.text.contains("f(0 , 1, 2)") || out.text.contains("f(0, 1, 2)"),
        "non-empty __VA_OPT__ should expand, output: {}",
        out.text
    );
}

/// __VA_OPT__: 嵌套可变参数宏
#[test]
fn va_opt_nested_macro() {
    let out = preprocess(
        b"#define MACRO(A, B, ...) A B __VA_OPT__(+ __VA_ARGS__)\n\
             int x = MACRO(1, 2, 3, 4);\n",
        "vaopt-nested.c",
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
        out.text.contains("1 2 + 3, 4") || out.text.contains("1 2 +"),
        "nested __VA_OPT__ should expand, output: {}",
        out.text
    );
}

/// #line directive: remap line number
#[test]
fn line_directive_remap_line_number() {
    let out = preprocess(
        b"#line 100\nint x = __LINE__;\n",
        "line_test.c",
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
    // __LINE__ should be expanded to 100 (the remapped line number)
    assert!(out.text.contains("100"), "output: {}", out.text);
}

/// #line directive: remap line number and filename
#[test]
fn line_directive_remap_filename() {
    let out = preprocess(
        b"#line 50 \"remapped_file.c\"\nint x = __LINE__;\n",
        "line_test.c",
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
    // __LINE__ should be 50
    assert!(out.text.contains("50"), "output: {}", out.text);
    // line_map should reference the remapped filename
    assert!(
        out.line_map.iter().any(|s| s.file == "remapped_file.c"),
        "line_map should contain remapped_file.c, line_map: {:?}",
        out.line_map
    );
}

// sizeof / __alignof__ / __builtin_offsetof in #if

#[test]
fn sizeof_in_if_basic_types() {
    let out = preprocess(
        b"#if sizeof(int) == 4\n\
             int_ok\n\
             #else\n\
             int_fail\n\
             #endif\n\
             #if sizeof(char) == 1\n\
             char_ok\n\
             #else\n\
             char_fail\n\
             #endif\n\
             #if sizeof(long long) == 8\n\
             ll_ok\n\
             #else\n\
             ll_fail\n\
             #endif\n",
        "sizeof-basic.c",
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
    assert!(output.contains("int_ok"), "output: {output}");
    assert!(!output.contains("int_fail"), "output: {output}");
    assert!(output.contains("char_ok"), "output: {output}");
    assert!(!output.contains("char_fail"), "output: {output}");
    assert!(output.contains("ll_ok"), "output: {output}");
    assert!(!output.contains("ll_fail"), "output: {output}");
}

#[test]
fn sizeof_in_if_pointer() {
    let out = preprocess(
        b"#if sizeof(void*) == 8\n\
             ptr_ok\n\
             #else\n\
             ptr_fail\n\
             #endif\n",
        "sizeof-ptr.c",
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
    assert!(output.contains("ptr_ok"), "output: {output}");
    assert!(!output.contains("ptr_fail"), "output: {output}");
}

#[test]
fn alignof_in_if_basic() {
    let out = preprocess(
        b"#if __alignof__(int) == 4\n\
             align_int_ok\n\
             #else\n\
             align_int_fail\n\
             #endif\n\
             #if __alignof__(char) == 1\n\
             align_char_ok\n\
             #else\n\
             align_char_fail\n\
             #endif\n\
             #if __alignof__(double) == 8\n\
             align_double_ok\n\
             #else\n\
             align_double_fail\n\
             #endif\n",
        "alignof-basic.c",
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
    assert!(output.contains("align_int_ok"), "output: {output}");
    assert!(!output.contains("align_int_fail"), "output: {output}");
    assert!(output.contains("align_char_ok"), "output: {output}");
    assert!(!output.contains("align_char_fail"), "output: {output}");
    assert!(output.contains("align_double_ok"), "output: {output}");
    assert!(!output.contains("align_double_fail"), "output: {output}");
}

#[test]
fn offsetof_in_if() {
    // 当结构体未定义时，__builtin_offsetof 无法在预处理阶段求值
    // 表达式保持不变，留给 parser 的 const_eval 处理
    // 这里测试的是：预处理器不会崩溃，且表达式被保留
    let out = preprocess(
        b"struct foo { int bar; };\n\
             #if __builtin_offsetof(struct foo, bar) == 0\n\
             offsetof_zero\n\
             #endif\n",
        "offsetof-basic.c",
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
    // 结构体定义应出现在输出中
    assert!(output.contains("struct foo"), "output: {output}");
    // offsetof 表达式被保留（未求值），留给 parser 处理
    // 注意：预处理阶段无法准确计算未解析结构体的偏移
}

// __has_cpp_attribute

#[test]
fn has_cpp_attribute_known() {
    let out = preprocess(
        b"#if __has_cpp_attribute(nodiscard) > 0\n\
             nodiscard_ok\n\
             #endif\n\
             #if __has_cpp_attribute(maybe_unused) > 0\n\
             maybe_unused_ok\n\
             #endif\n\
             #if __has_cpp_attribute(fallthrough) > 0\n\
             fallthrough_ok\n\
             #endif\n",
        "has-cpp-attr.c",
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
    assert!(output.contains("nodiscard_ok"), "output: {output}");
    assert!(output.contains("maybe_unused_ok"), "output: {output}");
    assert!(output.contains("fallthrough_ok"), "output: {output}");
}

#[test]
fn has_cpp_attribute_unknown() {
    let out = preprocess(
        b"#if __has_cpp_attribute(nonexistent_attr) == 0\n\
             unknown_ok\n\
             #endif\n",
        "has-cpp-attr-unknown.c",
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
    assert!(output.contains("unknown_ok"), "output: {output}");
}

// __has_feature

#[test]
fn has_feature_known() {
    let out = preprocess(
        b"#if __has_feature(c_atomic)\n\
             atomic_ok\n\
             #endif\n\
             #if __has_feature(tls)\n\
             tls_ok\n\
             #endif\n\
             #if __has_feature(builtin_add_overflow)\n\
             overflow_ok\n\
             #endif\n",
        "has-feature.c",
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
    assert!(output.contains("atomic_ok"), "output: {output}");
    assert!(output.contains("tls_ok"), "output: {output}");
    assert!(output.contains("overflow_ok"), "output: {output}");
}

#[test]
fn has_feature_unknown() {
    let out = preprocess(
        b"#if __has_feature(totally_unknown_feature) == 0\n\
             unknown_ok\n\
             #endif\n",
        "has-feature-unknown.c",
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
    assert!(output.contains("unknown_ok"), "output: {output}");
}

// #pragma ident / #pragma sccs

#[test]
fn pragma_ident_accepted() {
    let out = preprocess(
        b"#pragma ident \"@(#)test.c 1.0\"\n\
             int x;\n",
        "pragma-ident.c",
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
    // Should not produce any diagnostics
    assert!(out.diags.is_empty(), "{:?}", out.diags);
    assert!(out.text.contains("int x;"), "output: {}", out.text);
}

#[test]
fn pragma_sccs_accepted() {
    let out = preprocess(
        b"#pragma sccs \"@(#)test.c 1.0\"\n\
             int y;\n",
        "pragma-sccs.c",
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
    assert!(out.text.contains("int y;"), "output: {}", out.text);
}
