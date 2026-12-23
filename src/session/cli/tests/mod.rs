use super::{parse, InputLang};
use std::path::PathBuf;

/// `D813`：默认档那一枚旗。尺 = 宿主 gcc 15.3.0 裸档（`-Q--version` 之外实测 `__STDC_VERSION__` 交
/// `202311L` ⇒ 其默认是 `-std=gnu23`）；`.work_tmp/st_d813/ruler.py` 十八形 × 两侧同尺。
/// 显式那一支不许被带歪：`-std=gnu11` 仍落 `Gnu11`、`-std=gnu2x` 仍折成 `Gnu23` 别名。
#[test]
fn d813_default_std_follows_the_host_gcc_generation() {
    let argv = |a: &[&str]| -> Vec<String> { a.iter().map(|x| x.to_string()).collect() };
    let cfg = parse(&argv(&["-c", "t.c"])).expect("裸档要能解析");
    assert_eq!(
        cfg.std.as_str(),
        "gnu23",
        "D813: 裸档必须是 gnu23（gcc 15 的默认档）—— 从前是 gnu11 ⇒ C23 拼法在默认档被拒"
    );
    for (flag, want) in [
        ("-std=gnu11", "gnu11"),
        ("-std=c17", "c17"),
        ("-std=gnu2x", "gnu23"),
        ("-std=c23", "c23"),
        ("-std=gnu23", "gnu23"),
        // C2Y 是独立档：别名不许再折成 C23（否则 `-std=c2y` 与 `-std=c23`
        // 在 `as_str()` / `__STDC_VERSION__` 上不可区分）
        ("-std=c2y", "c2y"),
        ("-std=gnu2y", "gnu2y"),
    ] {
        let cfg = parse(&argv(&[flag, "-c", "t.c"])).expect("显式档要能解析");
        assert_eq!(cfg.std.as_str(), want, "D813: 显式 {flag} 那一支不许被带歪");
    }
    // `--help` 自陈的那一档要与实际一致（从前写 gnu11 而实测也是 gnu11 ⇒ 两处一起换）
    let help = crate::cli::CLI_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    assert_eq!(
        help.matches("C standard (default gnu23").count(),
        1,
        "D813: --help 那一行只许一处、且要说默认档"
    );
}

#[test]
fn rpath_is_forwarded_to_host_link_args() {
    for args in [
        vec!["-Wl,-rpath,/opt/lib", "input.c"],
        vec!["-rpath", "/opt/lib", "input.c"],
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        let cfg = parse(&args).expect("rpath option should parse");
        assert_eq!(cfg.link_opts.rpath.as_deref(), Some("/opt/lib"));
        assert!(
            cfg.host_link_args
                .iter()
                .any(|a| a == "-Wl,-rpath,/opt/lib"),
            "host ld/cc 直驱路径必须拿到 rpath: {:?}",
            cfg.host_link_args
        );
    }
}

#[test]
fn x_language_aliases_are_supported() {
    for (lang, expected) in [
        ("assembler", InputLang::Assembler),
        ("assembler-with-cpp", InputLang::AssemblerWithCpp),
        ("c", InputLang::C),
        ("c-header", InputLang::C),
        ("c++", InputLang::Cpp),
        ("cpp", InputLang::Cpp),
        ("cxx", InputLang::Cpp),
        ("c++-header", InputLang::Cpp),
        ("c++-system-header", InputLang::Cpp),
        ("c++-user-header", InputLang::Cpp),
    ] {
        let args = vec!["-x".to_string(), lang.to_string(), "input".to_string()];
        let cfg = parse(&args).expect("supported -x language should parse");
        assert_eq!(cfg.input_lang, expected, "language: {lang}");
    }
}

#[test]
fn x_unknown_language_is_rejected() {
    let args = vec!["-x".to_string(), "fortran".to_string(), "input".to_string()];
    let err = parse(&args).expect_err("unsupported -x language must fail");
    assert!(err.msg.contains("unsupported -x language: fortran"));
}
#[test]
fn x_missing_language_is_rejected() {
    let args = vec!["-x".to_string(), "input".to_string()];
    let err = parse(&args).expect_err("missing -x language must fail");
    assert!(err.msg.contains("unsupported -x language: input"));
}
#[test]
fn wp_kbuild_dependency_form_is_forwarded() {
    let args = vec![
        "-Wp,-MMD,scripts/mod/.empty.o.d".to_string(),
        "-c".to_string(),
        "scripts/mod/empty.c".to_string(),
    ];
    let cfg = parse(&args).expect("Kbuild -Wp dependency options should parse");

    assert!(cfg.gen_dep);
    assert_eq!(cfg.dep_file, Some(PathBuf::from("scripts/mod/.empty.o.d")));
}

#[test]
fn wp_whitelisted_split_options_are_applied() {
    let args = vec![
        "-Wp,-MMD,deps/main.d,-MT,main.o,-MP".to_string(),
        "-Wp,-I,include,-D,VALUE=7".to_string(),
        "-Wp,-include,forced.h,-isystem,sysroot/include".to_string(),
        "-Wp,-U,OLD,-P,-C,-nostdinc".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("whitelisted -Wp options should parse");

    assert!(cfg.gen_dep);
    assert!(cfg.dep_mmd_only);
    assert!(cfg.dep_phony);
    assert_eq!(cfg.dep_file, Some(PathBuf::from("deps/main.d")));
    assert_eq!(cfg.dep_target, Some("main.o".to_string()));
    assert!(!cfg.dep_quote_target, "-MT should not set quote flag");
    assert_eq!(cfg.include_paths, vec![PathBuf::from("include")]);
    assert_eq!(cfg.system_paths, vec![PathBuf::from("sysroot/include")]);
    assert_eq!(cfg.force_includes, vec!["forced.h".to_string()]);
    assert_eq!(
        cfg.defines,
        vec![
            ("VALUE".to_string(), Some("7".to_string())),
            ("OLD".to_string(), Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string())),
        ]
    );
}

#[test]
fn u_option_records_macro_removal_in_order() {
    let undef = crate::preproc::DCC_UNDEF_SENTINEL.to_string();
    let args = vec![
        "-Ulikely".to_string(),
        "-U".to_string(),
        "unlikely".to_string(),
        "-DFOO=1".to_string(),
        "-UFOO".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("-U should parse");
    assert_eq!(
        cfg.defines,
        vec![
            ("likely".to_string(), Some(undef.clone())),
            ("unlikely".to_string(), Some(undef.clone())),
            ("FOO".to_string(), Some("1".to_string())),
            ("FOO".to_string(), Some(undef)),
        ]
    );
    assert_eq!(cfg.inputs, vec![PathBuf::from("input.c")], "-U NAME 的 NAME 不能被当成输入文件");
}

#[test]
fn wp_empty_sub_option_is_rejected() {
    let args = vec!["-Wp,-MMD,,dep.d".to_string(), "input.c".to_string()];
    let err = parse(&args).expect_err("empty -Wp sub-options must not parse");
    assert!(err.msg.contains("empty -Wp option"));
}

#[test]
fn unsupported_wp_option_is_rejected() {
    let args = vec!["-Wp,--silently-lost".to_string(), "input.c".to_string()];
    let err = parse(&args).expect_err("unsupported -Wp options must not be ignored");
    assert!(err.msg.contains("unsupported preprocessor option"));
}

#[test]
fn m_flag_sets_dep_no_compile() {
    let args = vec!["-M".to_string(), "input.c".to_string()];
    let cfg = parse(&args).expect("-M should parse");
    assert!(cfg.gen_dep);
    assert!(cfg.dep_no_compile);
    assert!(!cfg.dep_mmd_only, "-M should include system headers");
}

#[test]
fn mm_flag_sets_dep_no_compile_and_mmd() {
    let args = vec!["-MM".to_string(), "input.c".to_string()];
    let cfg = parse(&args).expect("-MM should parse");
    assert!(cfg.gen_dep);
    assert!(cfg.dep_no_compile);
    assert!(cfg.dep_mmd_only, "-MM should exclude system headers");
}

#[test]
fn mq_flag_sets_quote_target() {
    let args = vec![
        "-MD".to_string(),
        "-MQ".to_string(),
        "foo$$bar.o".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("-MQ should parse");
    assert!(cfg.gen_dep);
    assert!(cfg.dep_quote_target, "-MQ should set quote flag");
    assert_eq!(cfg.dep_target, Some("foo$$bar.o".to_string()));
}

#[test]
fn mt_flag_clears_quote_target() {
    // -MQ 后接 -MT 应清除 quote 标志
    let args = vec![
        "-MD".to_string(),
        "-MQ".to_string(),
        "quoted.o".to_string(),
        "-MT".to_string(),
        "literal.o".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("-MQ then -MT should parse");
    assert!(!cfg.dep_quote_target, "-MT after -MQ should clear quote");
    assert_eq!(cfg.dep_target, Some("literal.o".to_string()));
}

#[test]
fn wp_m_flag_sets_dep_no_compile() {
    let args = vec!["-Wp,-M".to_string(), "input.c".to_string()];
    let cfg = parse(&args).expect("-Wp,-M should parse");
    assert!(cfg.gen_dep);
    assert!(cfg.dep_no_compile);
    assert!(!cfg.dep_mmd_only);
}

#[test]
fn wp_mm_flag_sets_dep_no_compile_and_mmd() {
    let args = vec!["-Wp,-MM".to_string(), "input.c".to_string()];
    let cfg = parse(&args).expect("-Wp,-MM should parse");
    assert!(cfg.gen_dep);
    assert!(cfg.dep_no_compile);
    assert!(cfg.dep_mmd_only);
}

#[test]
fn c_with_fpic_stays_compile_only() {
    let args = vec![
        "-c".to_string(),
        "-fpic".to_string(),
        "-o".to_string(),
        "out.o".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("-c -fpic should parse");
    assert!(cfg.relocatable);
    assert!(!cfg.built_link);
    assert!(!cfg.link_mode);
}

#[test]
fn c_with_fpic_uppercase_stays_compile_only() {
    let args = vec![
        "-c".to_string(),
        "-fPIC".to_string(),
        "-o".to_string(),
        "out.o".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("-c -fPIC should parse");
    assert!(cfg.relocatable);
    assert!(cfg.pic, "-fPIC 必须记进 cfg.pic（switch 跳表闸门）");
    assert!(!cfg.built_link);
    assert!(!cfg.link_mode);
}

#[test]
fn profile_values_flag_toggles_value_sampling() {
    let cfg = parse(&[
        "-fprofile-values".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ])
    .expect("-fprofile-values should parse");
    assert!(cfg.profile.value_sampling);

    let cfg = parse(&[
        "-fprofile-values".to_string(),
        "-fno-profile-values".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ])
    .expect("-fno-profile-values should parse");
    assert!(!cfg.profile.value_sampling);
}

#[test]
fn later_fno_stack_protector_disables_stack_protector() {
    let args = vec![
        "-fstack-protector-strong".to_string(),
        "-fno-stack-protector".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("stack protector flags should parse");
    assert!(!cfg.stack_protector);
}

#[test]
fn later_stack_protector_reenables_stack_protector() {
    let args = vec![
        "-fno-stack-protector".to_string(),
        "-fstack-protector-strong".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ];
    let cfg = parse(&args).expect("stack protector flags should parse");
    assert!(cfg.stack_protector);
}

#[test]
fn patchable_function_entry_parses_and_rejects_invalid_values() {
    let cfg = parse(&[
        "-fpatchable-function-entry=16,8".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ])
    .expect("valid patchable entry should parse");
    assert_eq!(cfg.patchable_function_entry, Some((16, 8)));

    for flag in [
        "-fpatchable-function-entry=",
        "-fpatchable-function-entry=abc",
        "-fpatchable-function-entry=16,abc",
        "-fpatchable-function-entry=16,17",
        "-fpatchable-function-entry=16,8,1",
    ] {
        let err = parse(&[flag.to_string(), "input.c".to_string()])
            .expect_err("invalid patchable entry should fail");
        assert!(err.msg.contains("patchable-function-entry"));
    }
}

#[test]
fn function_return_thunk_flags_parse_last_wins() {
    let cfg = parse(&[
        "-mfunction-return=thunk-extern".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ])
    .expect("return thunk flag should parse");
    assert!(cfg.function_return_thunk_extern);

    let cfg = parse(&[
        "-mfunction-return=thunk-extern".to_string(),
        "-mfunction-return=keep".to_string(),
        "-c".to_string(),
        "input.c".to_string(),
    ])
    .expect("keep should parse after thunk");
    assert!(!cfg.function_return_thunk_extern);
}

#[test]
fn multiple_c_sources_link_to_exe_allowed() {
    // gcc 行为: 多个 .c 源文件可在单次调用里编译+链接成可执行文件 (driver 的
    // compile_and_link_multiple)。CLI 解析层不再拒绝。
    let args = vec![
        "-o".to_string(),
        "prog".to_string(),
        "a.c".to_string(),
        "b.c".to_string(),
    ];
    let cfg = parse(&args).expect("multi .c should parse (compile+link to exe)");
    assert_eq!(cfg.inputs.len(), 2);
    assert_eq!(cfg.output.to_str(), Some("prog"));
    assert!(!cfg.relocatable);
    assert!(!cfg.emit_asm);
}

#[test]
fn r_link_mode_accepts_single_object() {
    let args = vec![
        "-r".to_string(),
        "-o".to_string(),
        "merged.o".to_string(),
        "a.o".to_string(),
    ];
    let cfg = parse(&args).expect("single .o -r link");
    assert!(cfg.link_mode);
    assert!(cfg.relocatable);
}

#[test]
fn r_link_mode_accepts_source_inputs() {
    // `-r` 直接吃源码：driver 先编成临时对象（带 `.dcc.lto`）再合并。
    let args = vec![
        "-r".to_string(),
        "-flto".to_string(),
        "-o".to_string(),
        "out.o".to_string(),
        "foo.c".to_string(),
    ];
    let cfg = parse(&args).expect("-r with .c must be accepted");
    assert!(cfg.link_mode);
    assert!(cfg.relocatable);
    assert!(cfg.emit_lto_bitcode, "-r -flto 是位码的唯一发射场景");
}

#[test]
fn two_object_r_link_mode() {
    let args = vec![
        "-r".to_string(),
        "-flto".to_string(),
        "-o".to_string(),
        "merged.o".to_string(),
        "a.o".to_string(),
        "b.o".to_string(),
    ];
    let cfg = parse(&args).expect("two .o -r link");
    assert!(cfg.link_mode);
    assert!(cfg.lto_enabled);
}

// Triple 解析覆盖测试 (mips / mips64 / arm 仅解析, 无 codegen 后端)

use super::{Arch, TargetTriple};

#[test]
fn target_triple_parses_mips_linux_gnu() {
    let t = TargetTriple::parse("mips-linux-gnu").expect("mips must parse");
    assert_eq!(t.arch, Arch::Mips);
    assert_eq!(t.vendor, "unknown");
    assert_eq!(t.os, super::Os::Linux);
    assert_eq!(t.abi, super::Abi::Gnu);
    assert!(t.arch.has_backend());
}

#[test]
fn target_triple_parses_mips_unknown_linux_gnu() {
    let t = TargetTriple::parse("mips-unknown-linux-gnu").expect("mips w/ vendor must parse");
    assert_eq!(t.arch, Arch::Mips);
    assert_eq!(t.vendor, "unknown");
    assert!(t.arch.has_backend());
}

#[test]
fn target_triple_parses_mips64_linux_gnuabi64() {
    let t = TargetTriple::parse("mips64-linux-gnuabi64").expect("mips64 must parse");
    assert_eq!(t.arch, Arch::Mips64);
    assert!(t.arch.has_backend());
}

#[test]
fn target_triple_parses_arm_linux_gnueabihf() {
    let t = TargetTriple::parse("arm-linux-gnueabihf").expect("armhf must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.abi, super::Abi::Gnu);
    assert!(t.arch.has_backend());
}

#[test]
fn target_triple_parses_armv7_alias() {
    let t = TargetTriple::parse("armv7-unknown-linux-gnueabihf").expect("armv7 alias must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.vendor, "unknown");
}

#[test]
fn bare_metal_arm_none_eabi() {
    let t = TargetTriple::parse("arm-none-eabi").expect("arm-none-eabi must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.vendor, "none");
    assert_eq!(t.os, super::Os::Freestanding);
    assert_eq!(t.abi, super::Abi::Eabi);
}

#[test]
fn bare_metal_arm_none_eabihf() {
    let t = TargetTriple::parse("arm-none-eabihf").expect("arm-none-eabihf must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.vendor, "none");
    assert_eq!(t.os, super::Os::Freestanding);
    assert_eq!(t.abi, super::Abi::Eabihf);
}

#[test]
fn bare_metal_riscv32_unknown_elf() {
    let t = TargetTriple::parse("riscv32-unknown-elf").expect("riscv32-unknown-elf must parse");
    assert_eq!(t.arch, Arch::RiscV32);
    assert_eq!(t.vendor, "unknown");
    assert_eq!(t.os, super::Os::Freestanding);
    assert_eq!(t.abi, super::Abi::Eabi);
}

#[test]
fn bare_metal_thumbv7m_none_eabi() {
    let t = TargetTriple::parse("thumbv7m-none-eabi").expect("thumbv7m-none-eabi must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.vendor, "none");
    assert_eq!(t.os, super::Os::Freestanding);
    assert_eq!(t.abi, super::Abi::Eabi);
}

#[test]
fn bare_metal_thumbv7em_none_eabihf() {
    let t = TargetTriple::parse("thumbv7em-none-eabihf").expect("thumbv7em-none-eabihf must parse");
    assert_eq!(t.arch, Arch::Arm);
    assert_eq!(t.os, super::Os::Freestanding);
    assert_eq!(t.abi, super::Abi::Eabihf);
}

#[test]
fn has_backend_distinguishes_implemented_vs_parse_only() {
    // 所有已注册后端都是一等支持: 不再有 cargo feature gate
    assert!(Arch::X86_64.has_backend());
    assert!(Arch::AArch64.has_backend());
    assert!(Arch::Arm.has_backend());
    assert!(Arch::RiscV64.has_backend());
    assert!(Arch::Mips.has_backend());
    assert!(Arch::Mips64.has_backend());
    // RiscV32: parsed but no codegen backend (E0399)
    assert!(!Arch::RiscV32.has_backend());
}

#[test]
fn backend_missing_msg_mentions_arch_and_parse_only() {
    // has_backend() 现在全部为 true，backend_missing_msg 不再被调用
    // 但保留测试以验证消息格式
    let msg = Arch::Mips.backend_missing_msg();
    assert!(msg.contains("Mips"));
}

#[test]
fn unknown_arch_is_still_rejected() {
    let err = TargetTriple::parse("powerpc-linux-gnu").expect_err("powerpc is not in our list");
    assert!(err.contains("unknown arch"));
    assert!(err.contains("powerpc"));
}

#[test]
fn too_few_dash_components_is_rejected() {
    let err = TargetTriple::parse("mips").expect_err("single component is invalid");
    assert!(err.contains("bad target"));
}

#[test]
fn dashdash_target_mips_passes_cli_parse() {
    let args = vec![
        "--target".to_string(),
        "mips-linux-gnu".to_string(),
        "-c".to_string(),
        "foo.c".to_string(),
    ];
    let cfg = parse(&args).expect("--target mips must parse at cli level");
    assert_eq!(cfg.target.arch, Arch::Mips);
    assert!(cfg.target.arch.has_backend());
}

#[test]
fn musl_loader_path_x86_64() {
    let t = TargetTriple::parse("x86_64-linux-musl").unwrap();
    assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-x86_64.so.1"));
}

#[test]
fn musl_loader_path_aarch64() {
    let t = TargetTriple::parse("aarch64-linux-musl").unwrap();
    assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-aarch64.so.1"));
}

#[test]
fn musl_loader_path_riscv64() {
    let t = TargetTriple::parse("riscv64-linux-musl").unwrap();
    assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-riscv64.so.1"));
}

#[test]
fn musl_loader_path_arm() {
    let t = TargetTriple::parse("arm-linux-musl").unwrap();
    assert_eq!(t.musl_loader_path().as_deref(), Some("lib/ld-musl-armhf.so.1"));
}

#[test]
fn musl_loader_path_gnu_returns_none() {
    let t = TargetTriple::parse("x86_64-linux-gnu").unwrap();
    assert_eq!(t.musl_loader_path(), None);
}

#[test]
fn musl_loader_path_mips_returns_none() {
    // musl 官方仓库在 mips 上游未提供, 保守返回 None
    let t = TargetTriple::parse("mips-linux-musl").unwrap();
    assert_eq!(t.musl_loader_path(), None);
}

#[test]
fn dashdash_sysroot_passes_cli_parse() {
    let args = vec![
        "--sysroot=/opt/musl-sysroot".to_string(),
        "-c".to_string(),
        "foo.c".to_string(),
    ];
    let cfg = parse(&args).expect("--sysroot must parse at cli level");
    assert_eq!(cfg.sysroot.as_ref().unwrap().to_str().unwrap(), "/opt/musl-sysroot");
}

// Response file (@file) tests

#[test]
fn tokenize_response_content_basic() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content("-O2 -c foo.c");
    assert_eq!(tokens, vec!["-O2", "-c", "foo.c"]);
}

#[test]
fn tokenize_response_content_newlines() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content("-O2\n-c\nfoo.c\n");
    assert_eq!(tokens, vec!["-O2", "-c", "foo.c"]);
}

#[test]
fn tokenize_response_content_double_quotes() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content(r#"-DMSG="hello world""#);
    assert_eq!(tokens, vec!["-DMSG=hello world"]);
}

#[test]
fn tokenize_response_content_single_quotes() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content("-DMSG='hello world'");
    assert_eq!(tokens, vec!["-DMSG=hello world"]);
}

#[test]
fn tokenize_response_content_escape_in_double_quotes() {
    use super::tokenize_response_content;
    // `\\` inside double quotes produces literal backslash
    let tokens = tokenize_response_content(r#""path\\to\\file""#);
    assert_eq!(tokens, vec![r#"path\to\file"#]);
}

#[test]
fn tokenize_response_content_escape_t_in_double_quotes() {
    use super::tokenize_response_content;
    // `\t` inside double quotes produces tab character
    let tokens = tokenize_response_content(r#""col1\tcol2""#);
    assert_eq!(tokens, vec!["col1\tcol2"]);
}

#[test]
fn tokenize_response_content_backslash_escape_outside_quotes() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content(r#"path\ with\ spaces"#);
    assert_eq!(tokens, vec!["path with spaces"]);
}

#[test]
fn tokenize_response_content_comments() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content("-O2\n# this is a comment\n-c\n");
    assert_eq!(tokens, vec!["-O2", "-c"]);
}

#[test]
fn tokenize_response_content_empty() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content("");
    assert!(tokens.is_empty());
}

#[test]
fn response_file_basic_expansion() {
    use super::expand_response_files;
    let dir = std::env::temp_dir();
    let rsp = dir.join("dcc-rsp-basic.txt");
    std::fs::write(&rsp, "-O2\n-c\n").unwrap();
    let args = vec!["@".to_string() + rsp.to_str().unwrap(), "foo.c".to_string()];
    let expanded = expand_response_files(&args).unwrap();
    assert_eq!(expanded, vec!["-O2", "-c", "foo.c"]);
    let _ = std::fs::remove_file(&rsp);
}

#[test]
fn response_file_missing_file_errors() {
    use super::expand_response_files;
    let args = vec!["@/nonexistent/dcc-rsp-missing.txt".to_string()];
    let err = expand_response_files(&args).unwrap_err();
    assert!(err.msg.contains("cannot read response file"));
}

#[test]
fn response_file_nested_expansion() {
    use super::expand_response_files;
    let dir = std::env::temp_dir();
    let inner = dir.join("dcc-rsp-inner.txt");
    let outer = dir.join("dcc-rsp-outer.txt");
    std::fs::write(&inner, "-c\n").unwrap();
    std::fs::write(&outer, format!("-O2\n@{}\n", inner.display())).unwrap();
    let args = vec![
        "@".to_string() + outer.to_str().unwrap(),
        "foo.c".to_string(),
    ];
    let expanded = expand_response_files(&args).unwrap();
    assert_eq!(expanded, vec!["-O2", "-c", "foo.c"]);
    let _ = std::fs::remove_file(&inner);
    let _ = std::fs::remove_file(&outer);
}

#[test]
fn response_file_bare_at_preserved() {
    use super::expand_response_files;
    let args = vec!["@".to_string()];
    let expanded = expand_response_files(&args).unwrap();
    assert_eq!(expanded, vec!["@"]);
}

#[test]
fn response_file_full_parse_integration() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-rsp-integ-{}.c", std::process::id()));
    let rsp = dir.join(format!("dcc-rsp-integ-{}.rsp", std::process::id()));
    std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
    std::fs::write(&rsp, format!("-fsyntax-only\n{}\n", src.display())).unwrap();
    let args = vec!["@".to_string() + rsp.to_str().unwrap()];
    let cfg = parse(&args).expect("response file should parse");
    assert!(cfg.syntax_only);
    assert_eq!(cfg.inputs, vec![src.clone()]);
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&rsp);
}

// Line continuation and escape sequence tests

#[test]
fn tokenize_response_line_continuation_unix() {
    use super::tokenize_response_content;
    // `\` + `\n` joins lines: "-O2\\\n-c" becomes "-O2-c"
    let tokens = tokenize_response_content(
        "-O2\\
-c",
    );
    assert_eq!(tokens, vec!["-O2-c"]);
}

#[test]
fn tokenize_response_line_continuation_mid_arg() {
    use super::tokenize_response_content;
    // Line continuation within a single argument
    let tokens = tokenize_response_content(
        "-DFOO=\\
BAR",
    );
    assert_eq!(tokens, vec!["-DFOO=BAR"]);
}

#[test]
fn tokenize_response_line_continuation_windows() {
    use super::tokenize_response_content;
    // `\` + `\r\n` (Windows line ending) joins lines
    let input = "-O2\\\r\n-c";
    let tokens = tokenize_response_content(input);
    assert_eq!(tokens, vec!["-O2-c"]);
}

#[test]
fn tokenize_response_escape_n_in_quotes() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content(r#""line1\nline2""#);
    assert_eq!(tokens, vec!["line1\nline2"]);
}

#[test]
fn tokenize_response_escape_t_in_quotes() {
    use super::tokenize_response_content;
    let tokens = tokenize_response_content(r#""col1\tcol2""#);
    assert_eq!(tokens, vec!["col1\tcol2"]);
}

#[test]
fn tokenize_response_escape_outside_quotes() {
    use super::tokenize_response_content;
    // \n outside quotes produces a newline char embedded in the token
    let tokens = tokenize_response_content("path\\nname");
    assert_eq!(tokens, vec!["path\nname"]);
}

#[test]
fn preprocess_line_continuations_no_change() {
    use super::preprocess_line_continuations;
    let input = "-O2 -c foo.c";
    assert_eq!(preprocess_line_continuations(input), input);
}

#[test]
fn preprocess_line_continuations_backslash_not_at_eol() {
    use super::preprocess_line_continuations;
    // `\` followed by space is NOT a line continuation
    let input = "path\\ to";
    assert_eq!(preprocess_line_continuations(input), input);
}

// Pipe input/output (@file) tests

#[test]
fn dash_input_is_accepted() {
    let args = vec!["-c".to_string(), "-".to_string()];
    let cfg = parse(&args).expect("- c - should parse");
    assert_eq!(cfg.inputs, vec![PathBuf::from("-")]);
    assert!(cfg.relocatable);
}

#[test]
fn dash_input_default_output_is_a_o() {
    let args = vec!["-c".to_string(), "-".to_string()];
    let cfg = parse(&args).expect("-c - should parse");
    assert_eq!(cfg.output, PathBuf::from("a.o"));
}

#[test]
fn dash_input_asm_default_output_is_a_s() {
    let args = vec!["-S".to_string(), "-".to_string()];
    let cfg = parse(&args).expect("-S - should parse");
    assert_eq!(cfg.output, PathBuf::from("a.s"));
}

#[test]
fn output_dash_is_accepted() {
    let args = vec![
        "-c".to_string(),
        "-o".to_string(),
        "-".to_string(),
        "-".to_string(),
    ];
    let cfg = parse(&args).expect("-c -o - - should parse");
    assert_eq!(cfg.output, PathBuf::from("-"));
    assert!(cfg.output_explicit);
}

// ARM instruction mode tests

#[test]
fn mthumb_sets_thumb_mode() {
    let args = vec![
        "-c".to_string(),
        "-mthumb".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-mthumb should parse");
    assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Thumb);
}

#[test]
fn marm_sets_arm_mode() {
    let args = vec!["-c".to_string(), "-marm".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("-marm should parse");
    assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Arm);
}

#[test]
fn default_arm_mode_is_arm() {
    let args = vec!["-c".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("default should parse");
    assert_eq!(cfg.arm_instruction_mode, super::ArmInstructionMode::Arm);
}

// Float ABI tests

#[test]
fn mfloat_abi_soft() {
    let args = vec![
        "-c".to_string(),
        "-mfloat-abi=soft".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-mfloat-abi=soft should parse");
    assert_eq!(cfg.float_abi, super::FloatAbi::Soft);
}

#[test]
fn mfloat_abi_softfp() {
    let args = vec![
        "-c".to_string(),
        "-mfloat-abi=softfp".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-mfloat-abi=softfp should parse");
    assert_eq!(cfg.float_abi, super::FloatAbi::SoftFp);
}

#[test]
fn mfloat_abi_hard() {
    let args = vec![
        "-c".to_string(),
        "-mfloat-abi=hard".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-mfloat-abi=hard should parse");
    assert_eq!(cfg.float_abi, super::FloatAbi::Hard);
}

#[test]
fn default_float_abi_is_soft() {
    let args = vec!["-c".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("default should parse");
    assert_eq!(cfg.float_abi, super::FloatAbi::Soft);
}

// Data sections and specs tests

#[test]
fn fdata_sections_enables_data_sections() {
    let args = vec![
        "-c".to_string(),
        "-fdata-sections".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-fdata-sections should parse");
    assert!(cfg.data_sections);
}

#[test]
fn fno_data_sections_disables_data_sections() {
    let args = vec![
        "-c".to_string(),
        "-fdata-sections".to_string(),
        "-fno-data-sections".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-fno-data-sections should parse");
    assert!(!cfg.data_sections);
}

#[test]
fn specs_nano_specs_parsed() {
    let args = vec![
        "-c".to_string(),
        "-specs=nano.specs".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("-specs=nano.specs should parse");
    assert_eq!(cfg.specs.as_deref(), Some("nano.specs"));
}

#[test]
fn default_data_sections_is_false() {
    let args = vec!["-c".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("default should parse");
    assert!(!cfg.data_sections);
    assert!(cfg.specs.is_none());
}

// Size optimization tests

#[test]
fn os_enables_size_opt() {
    let args = vec!["-c".to_string(), "-Os".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("-Os should parse");
    assert!(cfg.size_opt);
    assert_eq!(cfg.opt, 2); // -Os is based on O2
}

#[test]
fn default_size_opt_is_false() {
    let args = vec!["-c".to_string(), "-O2".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("-O2 should parse");
    assert!(!cfg.size_opt);
    assert_eq!(cfg.opt, 2);
}

// gc-sections tests

#[test]
fn wl_gc_sections_enables_gc() {
    let args = vec!["-Wl,--gc-sections".to_string(), "test.o".to_string()];
    let cfg = parse(&args).expect("-Wl,--gc-sections should parse");
    assert!(cfg.gc_sections);
}

#[test]
fn auto_gc_sections_with_function_and_data_sections() {
    let args = vec![
        "-c".to_string(),
        "-ffunction-sections".to_string(),
        "-fdata-sections".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("should parse");
    assert!(cfg.function_sections);
    assert!(cfg.data_sections);
    assert!(cfg.gc_sections); // auto-enabled
}

#[test]
fn no_gc_sections_without_both_sections() {
    let args = vec![
        "-c".to_string(),
        "-ffunction-sections".to_string(),
        "test.c".to_string(),
    ];
    let cfg = parse(&args).expect("should parse");
    assert!(cfg.function_sections);
    assert!(!cfg.data_sections);
    assert!(!cfg.gc_sections); // not auto-enabled
}

// Output format tests

#[test]
fn output_format_binary() {
    let args = vec!["--output-format=binary".to_string(), "test.o".to_string()];
    let cfg = parse(&args).expect("--output-format=binary should parse");
    assert_eq!(cfg.output_format, crate::output_format::OutputFormat::Binary);
}

#[test]
fn output_format_ihex() {
    let args = vec!["--output-format=ihex".to_string(), "test.o".to_string()];
    let cfg = parse(&args).expect("--output-format=ihex should parse");
    assert_eq!(cfg.output_format, crate::output_format::OutputFormat::IntelHex);
}

#[test]
fn output_format_hex_alias() {
    let args = vec!["--output-format=hex".to_string(), "test.o".to_string()];
    let cfg = parse(&args).expect("--output-format=hex should parse");
    assert_eq!(cfg.output_format, crate::output_format::OutputFormat::IntelHex);
}

#[test]
fn default_output_format_is_elf() {
    let args = vec!["-c".to_string(), "test.c".to_string()];
    let cfg = parse(&args).expect("default should parse");
    assert_eq!(cfg.output_format, crate::output_format::OutputFormat::Elf);
}
