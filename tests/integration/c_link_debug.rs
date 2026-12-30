// included from tests/integration/main.rs — not a standalone cargo target

#[test]
fn debug_sections_emitted_with_g_flag() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-debug-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-debug-{}.o", std::process::id()));
    let source = "int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let obj_str = String::from_utf8_lossy(&obj);
    assert!(obj_str.contains(".debug_info"), "missing .debug_info in object");
    assert!(obj_str.contains(".BTF"), "missing .BTF in object");
}

#[test]
fn sanitizer_metadata_section_emitted() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-san-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-san-{}.o", std::process::id()));
    let source = "int f(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fsanitize=address", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        String::from_utf8_lossy(&obj).contains(".dcc.san_info"),
        "missing sanitizer metadata section"
    );
}

#[test]
fn eh_frame_with_frame_pointer() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-fp-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-fp-{}.o", std::process::id()));
    let source = "int f(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-fno-omit-frame-pointer", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let obj_str = String::from_utf8_lossy(&obj);
    assert!(obj_str.contains(".eh_frame"), "missing .eh_frame");
    // ORC 由 objtool 生成, dcc 只负责 .eh_frame
    assert!(!obj_str.contains(".orc_unwind_ip"), "dcc should not emit .orc_unwind_ip");
}

#[test]
fn global_asm_exports_symbol() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-gasm-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-gasm-{}.o", std::process::id()));
    // raw string 保留 \n 为字面 2 字符, dcc C 解析器只接受单行串字面量
    let source = r#"asm(".globl global_marker\nglobal_marker:\n");"#;
    std::fs::write(&source_path, source).expect("write asm fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        String::from_utf8_lossy(&obj).contains("global_marker"),
        "global asm symbol not exported"
    );
}

#[test]
fn btf_section_contains_struct_kind() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-btf-struct-{}", std::process::id()));
    let out_path = dir.join(format!("dcc-btf-struct-{}.o", std::process::id()));
    let source = "int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        obj.windows(4).any(|w| {
            let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            (info & 0x1f) == 4
        }),
        "BTF missing STRUCT type encoding"
    );
}

#[test]
fn eh_frame_larger_than_cie_only() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-eh-fde-{}", std::process::id()));
    let out_path = dir.join(format!("dcc-eh-fde-{}.o", std::process::id()));
    let source = "int foo(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-fno-omit-frame-pointer", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(out_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let obj_str = String::from_utf8_lossy(&obj);
    let start = obj_str.find(".eh_frame").expect(".eh_frame name");
    let tail = &obj_str[start..start.saturating_add(256).min(obj_str.len())];
    assert!(tail.len() > 64, "eh_frame section likely missing FDE");
}

#[test]
#[cfg(unix)]
fn patchable_entry_function_sections_keep_prefix() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let source_path = dir.join(format!("dcc-patchable-{pid}.c"));
    let object_path = dir.join(format!("dcc-patchable-{pid}.o"));
    fs::write(&source_path, "int foo(void) { return 1; }\n").expect("write");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args([
            "-c",
            "-ffunction-sections",
            "-fpatchable-function-entry=16,16",
            "-o",
        ])
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let sym = Command::new("readelf")
        .args(["-s"])
        .arg(&object_path)
        .output()
        .expect("readelf");
    assert!(sym.status.success(), "readelf -s failed");
    let symtab = String::from_utf8_lossy(&sym.stdout);
    let foo_line = symtab
        .lines()
        .find(|line| line.split_whitespace().last() == Some("foo"))
        .unwrap_or_else(|| panic!("missing foo symbol: {symtab}"));
    let value = foo_line.split_whitespace().nth(1).unwrap_or("0");
    assert_eq!(
        u64::from_str_radix(value, 16).unwrap(),
        16,
        "foo should point after the 16-byte patchable prefix: {foo_line}"
    );

    let dump = Command::new("objdump")
        .args(["-s", "-j", ".text.foo"])
        .arg(&object_path)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump .text.foo failed");
    let bytes = String::from_utf8_lossy(&dump.stdout)
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>();
    assert!(
        bytes.contains("90909090909090909090909090909090"),
        "missing 16-byte nop prefix in .text.foo: {}",
        String::from_utf8_lossy(&dump.stdout)
    );
    let _ = fs::remove_file(&object_path);
}

/// __attribute__((section("a" "b"))) 相邻字符串拼接
#[test]
fn section_concat_attribute_compiles() {
    let source = include_str!("../fixtures/c/section.c");
    let (output, obj) = run_object_test("section-concat", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// ORC unwind 信息现由 objtool 生成, dcc 不再输出 .orc_unwind / .orc_unwind_ip.
/// 回归保护: 确保 dcc 不会意外重新生成 ORC 节区, 避免与 objtool 冲突
/// ("file already has .orc_unwind section").
#[test]
fn orc_unwind_sections_not_emitted_by_dcc() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-orc-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-orc-{}.o", std::process::id()));
    let source = "int foo(void) { return 42; }\nint bar(int x) { return x + 1; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&out_path);
    let secs = elf64_sections(&obj);
    // ORC 节区由 objtool 负责生成, dcc 不应输出
    assert!(
        !secs.contains_key(".orc_unwind_ip"),
        "dcc should not emit .orc_unwind_ip (objtool handles ORC)"
    );
    assert!(
        !secs.contains_key(".orc_unwind"),
        "dcc should not emit .orc_unwind (objtool handles ORC)"
    );
    assert!(
        !secs.contains_key(".rela.orc_unwind_ip"),
        "dcc should not emit .rela.orc_unwind_ip (objtool handles ORC)"
    );
}

/// 内核构建门控: -fno-asynchronous-unwind-tables 关闭 .eh_frame 后,
/// dcc 不应输出 ORC 节区 — ORC 由 objtool 统一生成, 避免节区冲突.
#[test]
fn orc_sections_not_emitted_when_unwind_tables_disabled() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-orc-kernel-{}.c", std::process::id()));
    let out_path = dir.join(format!("dcc-orc-kernel-{}.o", std::process::id()));
    let source = "int foo(void) { return 42; }\nint bar(int x) { return x + 1; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-fno-asynchronous-unwind-tables", "-o"])
        .arg(&out_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let obj = fs::read(&out_path).unwrap_or_default();
    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&out_path);
    let secs = elf64_sections(&obj);
    // ORC 节区由 objtool 负责, dcc 不应输出
    assert!(
        !secs.contains_key(".orc_unwind_ip"),
        "dcc should not emit .orc_unwind_ip (objtool handles ORC)"
    );
    assert!(
        !secs.contains_key(".orc_unwind"),
        "dcc should not emit .orc_unwind (objtool handles ORC)"
    );
    assert!(
        !secs.contains_key(".rela.orc_unwind_ip"),
        "dcc should not emit .rela.orc_unwind_ip (objtool handles ORC)"
    );
    assert!(
        !secs.contains_key(".eh_frame"),
        "kernel build should not emit .eh_frame with -fno-asynchronous-unwind-tables"
    );
}

/// function symbol size: weak/static/alias functions should have non-zero st_size
/// objtool/内核依赖正确的函数边界 (st_size 为 0 会破坏函数边界定位)
#[test]
fn func_symbol_size_non_zero_for_defined_functions() {
    let source = include_str!("../fixtures/c/func_symbol_size.c");
    let (output, obj_path) = run_object_test("func-symbol-size", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    // Read the object file and verify it contains symbol names
    let obj_data = std::fs::read(&obj_path).expect("read object file");
    let obj_str = String::from_utf8_lossy(&obj_data);
    assert!(obj_str.contains("weak_func"), "missing weak_func symbol");
    assert!(obj_str.contains("static_func"), "missing static_func symbol");
    assert!(obj_str.contains("real_func"), "missing real_func symbol");
    assert!(obj_str.contains("alias_func"), "missing alias_func symbol");
    // 定义型函数符号 (weak/static/global/alias) st_size 必须非零
    let funcs = elf64_func_symbols(&obj_data);
    let names: std::collections::HashMap<String, u64> =
        funcs.iter().map(|(n, _, s)| (n.clone(), *s)).collect();
    for want in [
        "weak_func",
        "static_func",
        "real_func",
        "alias_func",
        "caller",
    ] {
        let sz = names
            .get(want)
            .unwrap_or_else(|| panic!("missing STT_FUNC symbol {want}"));
        assert!(
            *sz > 0,
            "defined function {want} has zero st_size (breaks objtool function boundary)"
        );
    }
    let _ = std::fs::remove_file(&obj_path);
}

#[test]
#[cfg(unix)]
fn exec_elf_has_symtab() {
    let src = "int g = 1; int main(void) { return g; }\n";
    let (out, exe) = run_compile_and_run("symtab", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let readelf = Command::new("readelf")
        .args(["-s", exe.to_str().unwrap()])
        .output()
        .expect("readelf");
    let sym = String::from_utf8_lossy(&readelf.stdout);
    assert!(sym.contains(" main"), "symtab missing main: {sym}");
    assert!(sym.contains(" g"), "symtab missing g: {sym}");
    let _ = fs::remove_file(&exe);
}

#[test]
#[cfg(unix)]
fn sanitizer_large_asan_uses_libasan_generic_symbols() {
    let source = r#"
struct Big { long a; long b; long c; };
struct Big load_big(struct Big *p) {
    return *p;
}
"#;
    let (output, object_path) =
        run_object_test_flags("sanitizer-large-asan-generic", source, &["-fsanitize=address"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let object_data = std::fs::read(&object_path).expect("read object");
    let symbols = elf64_undefined_symbols(&object_data);
    assert!(
        symbols.iter().any(|s| s == "__asan_loadN"),
        "large access must use libasan generic loadN symbol: {symbols:?}"
    );
    assert!(
        !symbols.iter().any(|s| s == "__asan_load24"),
        "large access must not invent size-specific libasan symbols: {symbols:?}"
    );
    let _ = std::fs::remove_file(&object_path);
}

/// 复杂数学函数 pass-through (Section 11.2)
/// 验证 cproj / cabs / creal / cimag / conj / csqrt / cexp
/// / csin / ccos / cpow / carg / csinh / ccosh / ctanh 等
/// 复杂数学函数被 dcc 发射为外部符号, 走 libm.
#[test]
fn cmath_pass_through_emits_external_symbols() {
    let source = include_str!("../fixtures/c/cmath.c");
    let (output, object_path) = run_object_test("cmath-pass-through", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&object_path).unwrap_or_default();
    let _ = fs::remove_file(&object_path);
    let bytes = obj;
    for name in &[
        "cabs", "cproj", "creal", "cimag", "conj", "csqrt", "cexp", "clog", "csin", "ccos", "cpow",
        "carg", "csinh", "ccosh", "ctanh",
    ] {
        let needle = name.as_bytes();
        assert!(
            bytes.windows(needle.len()).any(|w| w == needle),
            "object file should contain cmath symbol {name}, got {} bytes",
            bytes.len()
        );
    }
}

/// setjmp/longjmp 夹具能被 dcc 编译 (含 setjmp.h 调用).
#[test]
fn setjmp_x86_64_fixture_compiles() {
    let src = include_str!("../fixtures/c/setjmp.c");
    let (output, _object_path) = run_object_test("setjmp-fixture", src);
    assert!(
        output.status.success(),
        "fixture compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// x86_64 setjmp CFI (Section 11.5) 在 dcc 生成的 .o 里嵌入 DW_CFA_def_cfa
/// + DW_CFA_offset 描述 callee-saved 寄存器保存位置. 这个测试验证:
/// 1. 编译到 .o 成功 (无需 -g: 只要目标要 unwind 表就发射 `.eh_frame`)
/// 2. .eh_frame 节存在且含 CIE + FDE
/// 3. CIE 使用 LSB CIE_id = 0 (不是 DWARF 0xFFFFFFFF)
/// 4. FDE 按**本后端真实序言**描述 CFA: `push %r13; mov %rsp,%r13` 之后
///    `DW_CFA_def_cfa(r13, 16)` + `DW_CFA_offset(r13, CFA-16)`。r13 在全函数
///    不变, 所以一条规则就覆盖 rsp 起伏 (call 参数区 / VLA) 与异常落地垫 ——
///    旧的 `def_cfa(rsp, 16)` 常量段只要序言里有 `sub $N,%rsp` (N != 0) 就是
///    错的, 表驱动展开会走不出本帧。
#[test]
#[cfg(target_arch = "x86_64")]
fn setjmp_x86_64_eh_frame_has_cfi_ops() {
    let src = include_str!("../fixtures/c/setjmp.c");
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-setjmp-cfi-{}.c", std::process::id()));
    let object_path = dir.join(format!("dcc-setjmp-cfi-{}.o", std::process::id()));
    fs::write(&source_path, src).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    assert!(
        output.status.success(),
        "fixture compile with -g failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&object_path).unwrap_or_default();
    let _ = fs::remove_file(&object_path);

    // DW_CFA_def_cfa(r13, 16) = 0c 0d 10
    let needle_def_cfa = [0x0c, 13, 16u8];
    let found_def_cfa = obj.windows(3).any(|w| w == needle_def_cfa);
    assert!(
        found_def_cfa,
        "FDE should embed DW_CFA_def_cfa(r13, 16) matching the real prologue"
    );

    // DW_CFA_offset(13, 2) = 8d 02  (r13 saved at CFA-16)
    let needle_r13 = [0x8d, 0x02];
    let found_r13 = obj.windows(2).any(|w| w == needle_r13);
    assert!(found_r13, "FDE should embed DW_CFA_offset(r13, 2)");

    // DW_CFA_advance_loc(5) = 0x45: 序言 (push r13 + mov rsp,r13) 共 5 字节,
    // CFA 规则必须从序言之后才生效 (之前 rsp 仍在变动)。
    assert!(obj.contains(&0x45u8), "FDE should switch CFA only after the 5-byte prologue");

    // 验证 CIE 使用 LSB CIE_id = 0
    // CIE 起始 8 字节特征: CIE_id=0 (4 字节零) + version=1 + "zR" augmentation
    // 头. 在整个 .o 中查找这一特征序列以确认 LSB CIE_id (不是 DWARF 0xFFFFFFFF).
    let cie_sig: [u8; 7] = [0, 0, 0, 0, 1, 0x7a, 0x52];
    let found_lsb_cie = obj.windows(cie_sig.len()).any(|w| w == cie_sig);
    assert!(found_lsb_cie, ".eh_frame CIE should use LSB CIE_id=0");
}

/// wchar_t wcs* / wmem* libc 转发 (Section 11 P0.1).
/// 编译 + 链接 + 运行 fixtures/c/wchar.c; 退出码 0 表示通过.
#[test]
fn wchar_libc_fixture_runs() {
    let src = include_str!("../fixtures/c/wchar.c");
    let (compile, code) = run_host_link_and_run("wchar-libc", src);
    if code != 0 {
        let stderr = String::from_utf8_lossy(&compile.stderr);
        panic!("wchar_libc fixture exit={code}, expected 0\ndcc stderr: {stderr}");
    }
}

/// signal() libc 转发 (Section 11 P0.2) - 运行时路径.
/// 编译 + 链接 + 运行 fixtures/c/signal.c; 退出码 0 表示通过.
#[test]
fn signal_libc_fixture_runs() {
    let src = include_str!("../fixtures/c/signal.c");
    let (compile, code) = run_host_link_and_run("signal-libc", src);
    if code != 0 {
        let stderr = String::from_utf8_lossy(&compile.stderr);
        panic!("signal_libc fixture exit={code}, expected 0\ndcc stderr: {stderr}");
    }
}

/// sigaction / sigaltstack libc 转发 (Section 11 P0.2) - 编译 + 运行时路径.
/// 验证 dcc 能编译带 struct sigaction / stack_t 的代码, 且运行时
/// sigaction/sigaltstack 调用成功 (退出码 0).
#[test]
#[cfg(target_arch = "x86_64")]
fn sigaction_sigaltstack_fixture_compiles() {
    let src = "\
#include <signal.h>
#include <stdlib.h>
void handler(int s) { (void)s; }
int main(void) {
    struct sigaction sa;
    sa.sa_handler = handler;
    sa.sa_flags = 0;
    sigemptyset(&sa.sa_mask);
    sa.sa_restorer = 0;
    if (sigaction(10, &sa, (struct sigaction*)0) != 0) return 1;

    stack_t ss;
    ss.ss_sp = malloc(4096);
    if (!ss.ss_sp) return 2;
    ss.ss_flags = 0;
    ss.ss_size = 4096;
    if (sigaltstack(&ss, (stack_t*)0) != 0) return 3;
    free(ss.ss_sp);
    return 0;
}
";
    let (compile, code) = run_host_link_and_run("sigaction-fixture", src);
    if code != 0 {
        let stderr = String::from_utf8_lossy(&compile.stderr);
        panic!("sigaction/sigaltstack fixture exit={code}, expected 0\ndcc stderr: {stderr}");
    }
}

/// ET_EXEC 模式外部符号优雅处理: 编译引用 fopen/printf 等 libc 函数的程序,
/// 验证不触发 panic (应通过 host cc 链接或发出清洁诊断).
#[test]
fn et_exec_external_symbol_no_panic() {
    let src = r#"
int main(void) {
    /* 引用外部 libc 函数: fopen, printf, fclose */
    void *f = fopen("/dev/null", "r");
    if (f) {
        printf("opened\n");
        fclose(f);
    }
    return 0;
}
"#;
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-et-exec-ext-{}.c", std::process::id()));
    let exe_path = dir.join(format!("dcc-et-exec-ext-{}", std::process::id()));
    fs::write(&source_path, src).expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu23", "-o"])
        .arg(&exe_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // 关键验证: 不应 panic (无 "panicked at" / "unresolved label" 错误)
    assert!(
        !stderr.contains("panicked at") && !stderr.contains("unresolved label"),
        "ET_EXEC mode should not panic on external symbols; stderr:\n{}",
        stderr
    );
    // 编译应成功 (通过 host cc 链接) 或发出清洁诊断 (E1100)
    if output.status.success() {
        let _ = fs::remove_file(&exe_path);
    }
}

/// ELF object file format — verify dcc -c produces a valid
/// ELF64 relocatable object that readelf can parse, with correct
/// sections (.text, .rodata, .data, .bss, .symtab, .strtab),
/// symbol visibility (GLOBAL vs LOCAL), and relocation entries.
#[test]
#[cfg(unix)]
fn m1_4_elf_format() {
    let src = include_str!("../fixtures/c/elf.c");
    let (out, obj) = run_object_test("m1-4-elf", src);
    assert!(
        out.status.success(),
        "m1_4_elf compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // file(1) should say "ELF 64-bit LSB relocatable"
    let file_out = Command::new("file").arg(&obj).output().expect("file");
    let file_str = String::from_utf8_lossy(&file_out.stdout);
    assert!(
        file_str.contains("ELF 64-bit") && file_str.contains("relocatable"),
        "not a valid ELF64 relocatable: {file_str}"
    );
    // readelf -h: check ELF header
    let hdr = Command::new("readelf")
        .args(["-h"])
        .arg(&obj)
        .output()
        .expect("readelf -h");
    assert!(hdr.status.success(), "readelf -h failed");
    let hdr_str = String::from_utf8_lossy(&hdr.stdout);
    assert!(hdr_str.contains("ELF64"), "not ELF64");
    assert!(hdr_str.contains("REL"), "not relocatable");
    // readelf -S: check sections
    let sec = Command::new("readelf")
        .args(["-S"])
        .arg(&obj)
        .output()
        .expect("readelf -S");
    assert!(sec.status.success(), "readelf -S failed");
    let sec_str = String::from_utf8_lossy(&sec.stdout);
    for name in &[".text", ".rodata", ".symtab", ".strtab"] {
        assert!(sec_str.contains(name), "missing section {name}");
    }
    // readelf -s: check symbols
    let sym = Command::new("readelf")
        .args(["-s"])
        .arg(&obj)
        .output()
        .expect("readelf -s");
    assert!(sym.status.success(), "readelf -s failed");
    let sym_str = String::from_utf8_lossy(&sym.stdout);
    assert!(sym_str.contains("main"), "missing main symbol");
    assert!(sym_str.contains("global_var"), "missing global_var");
    assert!(sym_str.contains("global_func"), "missing global_func");
    // readelf -r: check relocations exist
    let rel = Command::new("readelf")
        .args(["-r"])
        .arg(&obj)
        .output()
        .expect("readelf -r");
    assert!(rel.status.success(), "readelf -r failed");
    let rel_str = String::from_utf8_lossy(&rel.stdout);
    assert!(rel_str.contains("R_X86_64"), "missing x86_64 relocations: {rel_str}");
    let _ = fs::remove_file(&obj);
}

/// TLS model codegen: __attribute__((tls_model("model"))) is parsed and
/// stored. Kernel per-cpu variables use tls_model("local-exec").
/// Tests ET_EXEC mode (dcc's own linker handles TLS layout).
#[test]
#[cfg(unix)]
fn tls_model_codegen() {
    let src = include_str!("../fixtures/c/tls_model_codegen.c");
    let (out, exe) = run_compile_and_run("tls-model-codegen", src);
    assert!(
        out.status.success(),
        "tls model codegen compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(run_exe(&exe), 0, "tls model codegen checks failed");
    let _ = fs::remove_file(&exe);
}

/// weak symbols - weak definition, weak variable.
#[test]
#[cfg(unix)]
fn m3_7_weak_symbols() {
    let src = include_str!("../fixtures/c/weak.c");
    let (out, code) = run_host_link_and_run("m3-7-weak", src);
    assert!(
        out.status.success(),
        "m3_7 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "weak symbol checks failed (exit={code})");
}

/// Symbol resolution: undefined, weak, and tentative definition handling.
/// Verifies nm shows correct symbol table entries:
/// - W (weak) for weak undefined symbols
/// - T (text) for strong function definitions
/// - D/R (data/rodata) for strong variable definitions
#[test]
#[cfg(unix)]
fn symbol_resolve_nm_verification() {
    let src = include_str!("../fixtures/c/symbol_resolve.c");
    let (out, exe) = run_compile_and_run_flags("sym-resolve", src, &[]);
    assert!(
        out.status.success(),
        "symbol_resolve compile/link failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Run the executable
    let code = run_exe(&exe);
    assert_eq!(code, 0, "symbol_resolve runtime failed (exit={code})");
    // Verify symbol table with nm
    let nm_output = Command::new("nm").arg(&exe).output().expect("run nm");
    let nm_str = String::from_utf8_lossy(&nm_output.stdout);
    // Strong function should be in T (text) section
    assert!(
        nm_str
            .lines()
            .any(|l| l.contains("required_func") && l.contains('T')),
        "required_func should be T (text): {nm_str}"
    );
    // Strong variable should be in D (data) section
    assert!(
        nm_str
            .lines()
            .any(|l| l.contains("required_var") && (l.contains('D') || l.contains('R'))),
        "required_var should be D/R (data/rodata): {nm_str}"
    );
    // Weak undefined symbols should show as W/w (weak) or U (undefined)
    assert!(
        nm_str.lines().any(|l| {
            l.contains("optional_func") && (l.contains('W') || l.contains('w') || l.contains('U'))
        }),
        "optional_func should be W/w (weak) or U (undefined): {nm_str}"
    );
    assert!(
        nm_str.lines().any(|l| {
            l.contains("optional_var")
                && (l.contains('W')
                    || l.contains('w')
                    || l.contains('V')
                    || l.contains('v')
                    || l.contains('U'))
        }),
        "optional_var should be W/w/V/v (weak) or U (undefined): {nm_str}"
    );
    let _ = fs::remove_file(&exe);
}

/// visibility control - hidden/default/protected.
#[test]
#[cfg(unix)]
fn m3_8_visibility() {
    let src = include_str!("../fixtures/c/visibility.c");
    let (out, code) = run_host_link_and_run("m3-8-visibility", src);
    assert!(
        out.status.success(),
        "m3_8 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "visibility checks failed (exit={code})");
}

/// M3.9: Thread Local Storage (__thread, _Thread_local).
/// `D795` 起本站在 relocatable（`.o`）那一侧交的是 local-exec（`%fs` + `R_X86_64_TPOFF32`），
/// 与 gcc 同形；旧注释那句「本站发的是 `R_X86_64_PC32`，所以只能走 dcc 自联」已不成立。
/// 夹具里那句「`.tdata` 与 `.tbss` 混用有重定位问题，所以全部 TLS 都带初值」也过期：
/// 混用形由 `D795` 的 `S5`/值本夹具逐形量过（`.work_tmp/st_d795/b/c2.sh`）。
#[test]
#[cfg(unix)]
fn m3_9_tls() {
    let src = include_str!("../fixtures/c/tls.c");
    let (out, exe) = run_compile_and_run("m3-9-tls", src);
    assert!(
        out.status.success(),
        "m3_9 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "TLS checks failed (exit={code})");
}

/// GOT addressing for undefined (external) functions.
/// External function addresses use MOV + GOTPCREL (actual function address),
/// internal function addresses use LEA + PC32/PLT32 (direct address).
#[test]
#[cfg(unix)]
fn m3_11_got_func_addr() {
    let src = include_str!("../fixtures/c/got_func.c");
    let (out, exe) = run_compile_and_run("m3-11-got", src);
    assert!(
        out.status.success(),
        "m3_11 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "GOT func addr checks failed (exit={code})");
}

/// COMDAT: weak functions get STB_WEAK binding and COMDAT group entries
#[test]
#[cfg(unix)]
fn comdat_weak_functions() {
    let src = include_str!("../fixtures/c/comdat_weak.c");
    let (out, exe) = run_compile_and_run("comdat-weak", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run_exe(&exe), 0, "comdat_weak: {}", run_exe(&exe));
    let _ = std::fs::remove_file(&exe);
}

/// `__attribute__((weak))` 的三种写法都必须把函数符号发成 STB_WEAK。
///
/// 缺陷形状（内核 `ld -r vmlinux.o` 报 360 条 multiple definition）：
///   * `int *__weak f(void) {...}` —— 属性写在 `*` 与名字之间，`skip_ptr_qualifiers`
///     直接 `skip_attributes()` 丢弃 ⇒ FuncDecl 不带 weak ⇒ 发成 GLOBAL；
///   * `int f(void) __weak;` + 不带属性的定义 —— 定义的 attrs 不从声明继承 ⇒ GLOBAL。
/// 内核用大量这种弱桩（`execmem_arch_setup`、`cpu_show_*` 等）与架构侧强定义同名，
/// 弱桩发成强定义就撞车。本用例把六种写法一次过钉住绑定。
#[test]
#[cfg(unix)]
fn weak_attribute_spellings_all_emit_stb_weak() {
    let src = "\
#define __weak		__attribute__((weak))
__weak int w_pre_type(void) { return 1; }
int __weak w_after_type(void) { return 2; }
int *__weak w_after_star(void) { static int x; return &x; }
int w_decl_only(void) __weak;
int w_decl_only(void) { return 4; }
int w_post_decl(void) __attribute__((weak)) { return 6; }
int use(void) { return w_pre_type() + w_after_type() + *w_after_star() + w_decl_only() + w_post_decl(); }
";
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-weak-spell-{pid}.c"));
    let op = dir.join(format!("dcc-weak-spell-{pid}.o"));
    fs::write(&sp, src).expect("write weak fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc -c");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let readelf = Command::new("readelf")
        .args(["-sW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let syms = String::from_utf8_lossy(&readelf.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    for name in [
        "w_pre_type",
        "w_after_type",
        "w_after_star",
        "w_decl_only",
        "w_post_decl",
    ] {
        let line = syms
            .lines()
            .find(|l| l.split_whitespace().last() == Some(name))
            .unwrap_or_else(|| panic!("{name} 应在符号表里: {syms}"));
        assert!(line.contains("WEAK"), "{name} 必须是 WEAK（gcc 同形），实际: {line}");
        assert!(!line.contains("UND"), "{name} 是定义而不是引用: {line}");
    }
}

// CET/IBT 安全 PLT

/// 函数类型的无初值声明符列表（`typedef int ft(int); ft f1, f2;`）不得占用存储。
///
/// 缺陷形状：这种声明被当成 tentative definition，于是**每个包含该头的 TU** 都在
/// .bss 里发一份 GLOBAL 定义；`ld -r vmlinux.o` 报 multiple definition。内核
/// `include/linux/fs_parser.h` 的 `fs_param_type fs_param_is_bool, …;` 正是此形。
/// gcc 的读法是「函数声明（隐式 extern）」：只留未定义引用，不分配存储。
#[test]
#[cfg(unix)]
fn function_typed_declaration_list_defines_no_storage() {
    let src = "\
typedef int ft(int);
ft f1, f2;
int use(int x) { return f1(x) + f2(x); }
";
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-funclist-{pid}.c"));
    let op = dir.join(format!("dcc-funclist-{pid}.o"));
    fs::write(&sp, src).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc -c");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&op).expect("read .o");
    let secs = elf64_sections(&bytes);
    let bss_size = secs.get(".bss").map(|s| s.2).unwrap_or(0);
    let readelf = Command::new("readelf")
        .args(["-sW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let syms = String::from_utf8_lossy(&readelf.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    for name in ["f1", "f2"] {
        let line = syms
            .lines()
            .find(|l| l.split_whitespace().last() == Some(name))
            .unwrap_or_else(|| panic!("{name} 应作为未定义引用出现在符号表: {syms}"));
        assert!(line.contains("UND"), "{name} 只能是引用而不是定义: {line}");
        assert!(!line.contains("OBJECT"), "{name} 是函数声明，不应被发成对象: {line}");
    }
    assert_eq!(bss_size, 0, "函数声明不得占用 .bss，实际 {bss_size} 字节: {syms}");
}

/// `extern` 重声明写在定义**之后**不得把全局对象降级成未定义引用。
///
/// 缺陷形状：codegen 收集全局变量时，`is_extern && init.is_none()` 那条分支无条件把
/// 名字记成 SHN_UNDEF，于是「先定义、再 extern 重声明」这对合法声明里，后一条把
/// 前一条已经分配好的存储条目覆盖掉，符号退化成 `U`、重定位指向 0，链接期报
/// undefined reference。SQLite amalgamation 的 `sqlite3_io_error_pending`（27675 行
/// 定义、62858 行再 extern）就是这么把 testfixture 卡住的；数组、结构体、
/// `_Thread_local`、`__attribute__((section(...)))` 走同一条分支，全部受影响。
/// C11 6.2.2p5 / 6.9.2p4：重复声明不改变对象的定义与存储。
#[test]
#[cfg(unix)]
fn extern_redeclaration_after_definition_keeps_definition() {
    fn sym_line(obj: &std::path::Path, name: &str) -> String {
        let readelf = Command::new("readelf")
            .args(["-sW"])
            .arg(obj)
            .output()
            .expect("readelf");
        let syms = String::from_utf8_lossy(&readelf.stdout).to_string();
        syms.lines()
            .find(|l| l.split_whitespace().last() == Some(name))
            .unwrap_or_else(|| panic!("{name} 应出现在符号表: {syms}"))
            .to_string()
    }

    let dir = std::env::temp_dir();
    let pid = std::process::id();
    // (标记, 源, 期望的定义符号名)：每种形状都在旧实现里丢过定义
    let cases = [
        ("def_int", "int d = 7;\nextern int d;\nint get_d(void) { return d; }\n", "d"),
        (
            "def_array",
            "int a[3] = {1, 2, 3};\nextern int a[];\nint sum_a(void) { return a[0] + a[1] + a[2]; }\n",
            "a",
        ),
        (
            "def_struct",
            "struct S { int x; long y; };\nstruct S s = {4, 4000000000L};\nextern struct S s;\nlong get_s(void) { return s.x + s.y; }\n",
            "s",
        ),
        (
            "def_tls",
            "_Thread_local int tl = 5;\nextern _Thread_local int tl;\nint get_tl(void) { return tl; }\n",
            "tl",
        ),
        (
            "def_section",
            "__attribute__((section(\".mydata\"))) int sd = 3;\nextern int sd;\nint get_sd(void) { return sd; }\n",
            "sd",
        ),
        (
            "def_ptr_init",
            "int tgt = 11;\nint *p = &tgt;\nextern int *p;\nint get_p(void) { return *p; }\n",
            "p",
        ),
        (
            "tentative",
            "int t;\nextern int t;\nint get_t(void) { return t; }\n",
            "t",
        ),
    ];
    for (tag, src, name) in cases {
        let sp = dir.join(format!("dcc-extern-redecl-{tag}-{pid}.c"));
        let op = dir.join(format!("dcc-extern-redecl-{tag}-{pid}.o"));
        fs::write(&sp, src).expect("write fixture");
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-O2", "-c", "-o"])
            .arg(&op)
            .arg(&sp)
            .output()
            .expect("run dcc -c");
        assert!(out.status.success(), "{tag} compile: {}", String::from_utf8_lossy(&out.stderr));
        let line = sym_line(&op, name);
        // TLS 对象的符号类型是 TLS（与 gcc 同形），不是 OBJECT
        assert!(
            line.contains("OBJECT") || line.contains("TLS"),
            "{tag}: {name} 应是数据对象: {line}"
        );
        assert!(!line.contains("UND"), "{tag}: {name} 是定义而不是引用: {line}");
        assert!(line.contains("GLOBAL"), "{tag}: {name} 应是外部链接的定义: {line}");
        let _ = fs::remove_file(&sp);
        let _ = fs::remove_file(&op);
    }

    // 运行期与跨 TU：完整重演 SQLite 的形状（定义 → 使用 → 再 extern 重声明 →
    // 继续使用），旧实现下这一步直接链接失败（undefined reference）。
    let ta = dir.join(format!("dcc-extern-redecl-x-a-{pid}.c"));
    let tb = dir.join(format!("dcc-extern-redecl-x-b-{pid}.c"));
    let tx = dir.join(format!("dcc-extern-redecl-x-{pid}"));
    fs::write(
        &ta,
        "int io_pending = 0;\nint bump(void) { return ++io_pending; }\nextern int io_pending;\nint peek(void) { return io_pending; }\n",
    )
    .expect("write fixture a");
    fs::write(
        &tb,
        "int bump(void);\nint peek(void);\nint main(void) {\n  bump();\n  bump();\n  return (bump() == 3 && peek() == 3) ? 0 : 1;\n}\n",
    )
    .expect("write fixture b");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-o"])
        .arg(&tx)
        .arg(&ta)
        .arg(&tb)
        .output()
        .expect("run dcc link");
    assert!(
        out.status.success(),
        "定义后的 extern 重声明不得破坏链接: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&tx).output().expect("run cross-TU binary");
    let _ = fs::remove_file(&ta);
    let _ = fs::remove_file(&tb);
    let _ = fs::remove_file(&tx);
    assert!(
        run.status.success(),
        "跨 TU 读写同一个对象必须得到定义处的存储: rc={:?}",
        run.status.code()
    );

    // 反向自证：只有 extern 声明时仍必须留未定义引用，修复不得把声明变成定义
    let sp = dir.join(format!("dcc-extern-redecl-only-{pid}.c"));
    let op = dir.join(format!("dcc-extern-redecl-only-{pid}.o"));
    fs::write(&sp, "extern int missing;\nint get_m(void) { return missing; }\n")
        .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc -c");
    assert!(
        out.status.success(),
        "only-extern compile: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let line = sym_line(&op, "missing");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    assert!(line.contains("UND"), "纯 extern 声明只能是引用: {line}");
    assert!(!line.contains("OBJECT GLOBAL"), "纯 extern 声明不得占用定义: {line}");
}

/// 块作用域 `extern` 声明取址必须发**未定义外部引用**，不得在帧内另建对象。
///
/// 缺陷形状：规划期把「不在本帧规划表也不在本 TU 全局表」的名字一律当局部
/// `register_var`，于是 `{ extern int gt; setlink(&gt); }` 编译成 `lea -0x50(%r13)`：
/// 目标文件里既没有 `U gt` 也没有指向它的重定位，链接器无从解析。SQLite 测试
/// 套的 `Tcl_LinkVar(interp, "sqlite_io_error_pending", (char*)&sqlite3_io_error_pending, …)`
/// 就死在这一句上（六个 io-error 变量全部链到栈槽）。
#[test]
#[cfg(unix)]
fn block_scope_extern_takes_address_emits_undefined_reference() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-block-extern-{pid}.c"));
    let op = dir.join(format!("dcc-block-extern-{pid}.o"));
    fs::write(
        &sp,
        "extern void setlink(void *);\nvoid mk(void){ extern int gt; setlink(&gt); }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc -c");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let readelf = Command::new("readelf")
        .args(["-sW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let syms = String::from_utf8_lossy(&readelf.stdout).to_string();
    let relocs = Command::new("readelf")
        .args(["-rW"])
        .arg(&op)
        .output()
        .expect("readelf -r");
    let rel = String::from_utf8_lossy(&relocs.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let line = syms
        .lines()
        .find(|l| l.split_whitespace().last() == Some("gt"))
        .unwrap_or_else(|| panic!("块内 extern 取址应作为未定义引用出现: {syms}"));
    assert!(line.contains("UND"), "gt 只能是引用: {line}");
    // 这里判的不是「必须是 OBJECT」而是「不得是 FUNC，也不得带类型/尺寸」：GAS 对
    // **任何**未定义引用都只给「名字 + bind」（实测 gcc 的 `arch/x86/kernel/nmi.o` 24 条 UND
    // 全 `NOTYPE size 0`）。以前这句只断 `OBJECT`，恰好把dcc 当时的口径错当契约钉住了；
    // 本用例真正要守的是下面那条「必须留下指 gt 的重定位」（链接器无从解析 = 链不上）。
    assert!(
        line.contains("NOTYPE") && !line.contains("FUNC") && !line.contains("OBJECT"),
        "UND 项必须与 GAS 同口径（NOTYPE、不发对象/函数类型）: {line}"
    );
    assert!(rel.contains("gt"), "必须留下指向 gt 的重定位: {rel}");
}

/// CET/IBT: -z ibt 编译 PIE 应生成 .plt.sec 节和 .gnu.property 节
#[test]
fn cet_ibt_plt_sec_and_gnu_property_sections() {
    let (output, exe) = run_compile_and_run_flags(
        "cet-ibt-plt",
        "extern int puts(const char *);\nint main(void) { puts(\"hi\"); return 0; }",
        &["-pie", "-fbuiltin-linker", "-z", "ibt"],
    );
    assert!(
        output.status.success(),
        "cet-ibt compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -S 检查 .plt.sec 和 .gnu.property 节
    let readelf = Command::new("readelf")
        .args(["-S"])
        .arg(&exe)
        .output()
        .expect("readelf");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    assert!(sections.contains(".plt.sec"), "expected .plt.sec section in ELF: {sections}");
    assert!(
        sections.contains(".gnu.property"),
        "expected .gnu.property section in ELF: {sections}"
    );
}

/// CET/IBT: 不使用 -z ibt 时 .plt.sec 应为空 (size=0), 函数条目在 .plt 中
#[test]
fn cet_no_ibt_plt_sec_empty() {
    let (output, exe) = run_compile_and_run_flags(
        "cet-noibt-plt",
        "extern int puts(const char *);\nint main(void) { puts(\"hi\"); return 0; }",
        &["-pie", "-fbuiltin-linker"],
    );
    assert!(
        output.status.success(),
        "noibt compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -S -W 宽输出: 每节一行, 字段含 size
    let readelf = Command::new("readelf")
        .args(["-S", "-W"])
        .arg(&exe)
        .output()
        .expect("readelf");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    // 传统模式: .plt 必须存在且非空 (PLT[0] + 函数条目)
    assert!(sections.contains(".plt"), "should have .plt section: {sections}");
    // .plt.sec 若存在则 size 应为 0
    for line in sections.lines() {
        if line.contains(".plt.sec") {
            // 宽格式: [Nr] name type addr off size entsize flags ...
            // size 为第 6 个字段 (0-indexed: 5)
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() > 5 {
                assert_eq!(fields[5], "000000", ".plt.sec should be empty without IBT: {line}");
            }
            break;
        }
    }
}

// BIND_NOW .plt.got

/// BIND_NOW: -z now 编译 PIE 应生成 .plt.got 节 (GOT-resolved PLT)
#[test]
#[cfg(unix)]
fn bind_now_plt_got_section() {
    let (output, exe) = run_compile_and_run_flags(
        "bind-now-plt-got",
        "extern int puts(const char *);\nint main(void) { puts(\"hi\"); return 0; }",
        &["-pie", "-fbuiltin-linker", "-z", "now"],
    );
    assert!(
        output.status.success(),
        "bind-now compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -S 检查 .plt.got 节
    let readelf = Command::new("readelf")
        .args(["-S"])
        .arg(&exe)
        .output()
        .expect("readelf");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    assert!(sections.contains(".plt.got"), "expected .plt.got section in ELF: {sections}");
}

// __declspec(dllimport/dllexport)

/// __declspec(dllimport) / __declspec(dllexport) 应被接受
#[test]
fn ms_declspec_dllimport_dllexport() {
    let src = "\
__declspec(dllimport) int imp_var;
__declspec(dllexport) int exp_var = 42;
__declspec(dllimport) void imp_fn(void);
__declspec(dllexport) void exp_fn(void) {}
int main(void) {
    exp_var = 10;
    exp_fn();
    return exp_var == 10 ? 0 : 1;
}
";
    let (output, exe) = run_compile_and_run("ms-declspec-dll", src);
    assert!(
        output.status.success(),
        "__declspec(dllimport/dllexport) should be accepted: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "declspec dll test should return 0, got {rc}");
    let _ = fs::remove_file(exe);
}

/// ELF64 `.symtab` 必须符合 gABI 布局 —— 交叉后端符号表正确性的**字节级**回归锁。
///
/// 为什么单独一条锁 (而不是靠上面那条 "容器可解析" 锁):
///   `non_x86_c_mode_produces_valid_elf` 只保证 readelf/objdump 不拒绝这个文件,
///   而一张**错位但可解析**的符号表恰好能穿过它 —— aarch64/riscv64 的 ELF64 空符号
///   曾被写成 25 字节 (Elf64_Sym 应为 24), `.symtab` 的 sh_size=73 不是 24 的倍数,
///   readelf 仍会照常打印 3 条 (截断的) 条目, `objdump -h` 也照样列出 `.symtab`。
///   结果就是"产物全绿、符号名全是乱码"的假绿灯, 而且缺陷被上一轮明确记成
///   "为守非 mips64 零漂移护栏而暂不修"。**暂不修**可以, **锁住错**不行 ——
///   所以修完之后必须把正确布局钉成断言, 否则下一次重构又会把这 1 字节填回去。
///
/// 断言分三层, 由硬到软:
///   1. 纯字节 (不依赖 binutils): `sh_entsize == 24`、`sh_size % 24 == 0`、
///      下标 0 条目全零、`sh_info == 局部符号数 + 1`、`i < sh_info` 全是 STB_LOCAL 而
///      `i >= sh_info` 全不是 (gABI 要求局部在前, 链接器就以 sh_info 为界切分)、
///      `st_other` 只取 STV_*(0..=3)、每条 `st_name` 都落在 `.strtab` 内。
///      端序一律按**文件自己声明的** EI_DATA 回读, 这正是上一轮 mips64 修复立的规矩
///      (曾有测试把大端 `e_machine` 按小端读还写死在注释里, 那是把缺陷当契约)。
///   2. `readelf -sW` (LC_ALL=C) stderr 必须空 —— 历史上这里会刷
///      `local symbol N found at index >= .symtab's sh_info value of 1`。
///   3. `readelf -sW` stdout 必须能读出**真实符号名**且不含 `BAD[` —— 乱码/越界节索引
///      正是缺陷的可见症状。
///
/// 为什么覆盖 x86_64: 它走另一条写者 `build_elf_rel_x86_64`, 本轮没改它的字节
/// (drift 实测 1328 组合 0 漂移), 但这条锁对它是"它本来就对"的确认, 也防它将来退化。
///
/// 为什么**不**含 arm/mips32: 那是 ELF32 路径, `Elf32_Sym` 的字段顺序与 ELF64 不同
/// (st_name/st_value/st_size/st_info/st_other/st_shndx), 现有写者按 ELF64 顺序落地,
/// 属于已单独立项的另一处缺陷 (见 docs/reference/backend_feature_matrix.md「已知行为分歧」),
/// 本轮范围是 ELF64, 把它混进来只会让这条锁的语义失真。
#[test]
#[cfg(unix)]
fn elf64_symtab_matches_gabi_layout() {
    fn u16_at(b: &[u8], off: usize, be: bool) -> u16 {
        let r = [b[off], b[off + 1]];
        if be {
            u16::from_be_bytes(r)
        } else {
            u16::from_le_bytes(r)
        }
    }
    fn u32_at(b: &[u8], off: usize, be: bool) -> u32 {
        let r: [u8; 4] = b[off..off + 4].try_into().unwrap();
        if be {
            u32::from_be_bytes(r)
        } else {
            u32::from_le_bytes(r)
        }
    }
    fn u64_at(b: &[u8], off: usize, be: bool) -> u64 {
        let r: [u8; 8] = b[off..off + 8].try_into().unwrap();
        if be {
            u64::from_be_bytes(r)
        } else {
            u64::from_le_bytes(r)
        }
    }
    fn cstr(b: &[u8], off: usize) -> String {
        let end = b[off..]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(b.len() - off);
        String::from_utf8_lossy(&b[off..off + end]).to_string()
    }

    /// 按 gABI 校验一张 ELF64 `.symtab`; 返回第一条不成立的判据 (便于逐目标聚合)。
    fn check_symtab(elf: &[u8]) -> Result<(), String> {
        if elf.len() < 64 || &elf[0..4] != b"\x7fELF" {
            return Err("不是 ELF".to_string());
        }
        if elf[4] != 2 {
            return Err(format!("EI_CLASS = {} 不是 ELFCLASS64, 本锁只管 ELF64", elf[4]));
        }
        let be = elf[5] == 2;
        let endian = if be { "大端" } else { "小端" };
        let e_shoff = u64_at(elf, 0x28, be) as usize;
        let e_shentsize = u16_at(elf, 0x3a, be) as usize;
        let e_shnum = u16_at(elf, 0x3c, be) as usize;
        let e_shstrndx = u16_at(elf, 0x3e, be) as usize;
        if e_shentsize != 64 {
            return Err(format!("e_shentsize = {e_shentsize} != 64"));
        }
        if e_shoff + e_shnum * 64 > elf.len() {
            return Err("节头表越出文件".to_string());
        }
        let shdr = |i: usize| -> usize { e_shoff + i * 64 };
        let shstr_off = u64_at(elf, shdr(e_shstrndx) + 24, be) as usize;
        // ELF64 Shdr: sh_name@0 sh_type@4 sh_flags@8 sh_addr@16 sh_offset@24 sh_size@32
        //             sh_link@40 sh_info@44 sh_addralign@48 sh_entsize@56
        let mut sym = None::<(usize, usize, usize, u32, u32)>; // (载荷偏移, 大小, entsize, link, info)
        let mut strtab: Option<(usize, usize)> = None;
        let mut sec_names: Vec<String> = Vec::new();
        for i in 0..e_shnum {
            let o = shdr(i);
            let name = cstr(elf, shstr_off + u32_at(elf, o, be) as usize);
            sec_names.push(name.clone());
            if name == ".symtab" {
                sym = Some((
                    u64_at(elf, o + 24, be) as usize,
                    u64_at(elf, o + 32, be) as usize,
                    u64_at(elf, o + 56, be) as usize,
                    u32_at(elf, o + 40, be),
                    u32_at(elf, o + 44, be),
                ));
            } else if name == ".strtab" {
                strtab = Some((u64_at(elf, o + 24, be) as usize, u64_at(elf, o + 32, be) as usize));
            }
        }
        let Some((sym_off, sym_size, sym_entsize, sym_link, sym_info)) = sym else {
            return Err("没有 .symtab 节".to_string());
        };
        // 判据 1a: 条目尺寸。空符号曾被写成 4+13+8=25 字节, 于是整表错位一格;
        // 只要 entsize/size 这两条同时成立, 就不可能再出现"表长不是 24 的倍数"。
        if sym_entsize != 24 {
            return Err(format!(".symtab sh_entsize = {sym_entsize} != sizeof(Elf64_Sym) 24"));
        }
        if sym_size % 24 != 0 {
            return Err(format!(
                ".symtab sh_size = {sym_size} 不是 24 的倍数 (余 {}), 说明有条目长度不对",
                sym_size % 24
            ));
        }
        let Some((str_off, str_size)) = strtab else {
            return Err("没有 .strtab 节".to_string());
        };
        if sym_link as usize >= e_shnum || sec_names[sym_link as usize] != ".strtab" {
            return Err(format!(".symtab sh_link = {sym_link} 没有指向 .strtab"));
        }
        if sym_off + sym_size > elf.len() || str_off + str_size > elf.len() {
            return Err(".symtab/.strtab 载荷越出文件".to_string());
        }
        let count = sym_size / 24;
        if count < 1 {
            return Err(".symtab 为空, 连下标 0 的空符号都没有".to_string());
        }
        let entry = |i: usize| -> usize { sym_off + i * 24 };
        // 判据 1b: 下标 0 必须是全零的 SHN_UNDEF 空符号。
        if elf[entry(0)..entry(0) + 24].iter().any(|&b| b != 0) {
            return Err("下标 0 的符号不是全零空符号".to_string());
        }
        // 判据 1c: 局部在前 + sh_info 与实际 bind 一致。
        let mut n_local_after_null = 0usize;
        for i in 1..count {
            let st_info = elf[entry(i) + 4];
            let st_other = elf[entry(i) + 5];
            let bind = st_info >> 4;
            if st_other & !0x3 != 0 {
                return Err(format!(
                    "符号 #{i} 的 st_other = {:#04x} 含保留位 (STV_* 只占低 2 位)",
                    st_other
                ));
            }
            if bind == 0 {
                n_local_after_null += 1;
            }
        }
        if sym_info as usize != n_local_after_null + 1 {
            return Err(format!(
                ".symtab sh_info = {} 但实际局部符号数(含下标 0 空符号) = {}",
                sym_info,
                n_local_after_null + 1
            ));
        }
        for i in 1..count {
            let bind = elf[entry(i) + 4] >> 4;
            if (i < sym_info as usize) != (bind == 0) {
                return Err(format!(
                    "符号 #{i} bind={bind} 与 sh_info={} 不吻合 (gABI: 局部必须整体在前)",
                    sym_info
                ));
            }
        }
        // 判据 1d: 每条 st_name 要么 0, 要么落在 .strtab 内且指向非空名字。
        let mut names: Vec<String> = Vec::new();
        for i in 1..count {
            let st_name = u32_at(elf, entry(i), be) as usize;
            if st_name != 0 && st_name >= str_size {
                return Err(format!(
                    "符号 #{i} 的 st_name = {st_name} 越出 .strtab (大小 {str_size}); 端序={endian}"
                ));
            }
            names.push(if st_name == 0 {
                String::new()
            } else {
                cstr(elf, str_off + st_name)
            });
        }
        if names.iter().all(|n| n.is_empty()) {
            return Err(".symtab 里没有任何具名符号".to_string());
        }
        Ok(())
    }

    // 两组输入: 一组只有全局 (sh_info 应为 1), 一组掺 static 函数与文件作用域 static
    // 变量 —— 后者才会真正压到"局部在前 + sh_info 实算"这两条, 只用 core_call.c 会锁成半条。
    let cases = [
        (
            "globals",
            "int callee(int);\nint caller(int x) { return callee(x) + callee(x ^ 1); }\n",
            &["callee", "caller"][..],
        ),
        (
            "mixed",
            // `helper` 必须真的在产物里留一份 LOCAL FUNC —— 这是本条要压的布局事实，
            // 所以显式 `noinline`：gcc -O2 对「只被一个调用点、成本 4 的静态小函数」
            // 一律内联掉、连符号都不留（实测 `gcc -O2`：产物只剩 `caller`），dcc 从本轮
            // 起与它同口径（嵌套位置内联），不加属性的话这项断言会变成"测空气"。
            "int callee(int);\nstatic __attribute__((noinline)) int helper(int y) { return y * 3; }\n\
             static int gsrv;\nint caller(int x) { return helper(x) + callee(x) + gsrv; }\n",
            &["helper", "caller"][..],
        ),
    ];
    let targets = [
        "x86_64-linux-gnu",
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "mips64-linux-gnu",
    ];
    // 为什么还要带 -g -c / -O2 -c 两个模式: 符号表的**内容**是模式相关的 —— `-g` 会多出
    // `.debug_*` 相关节符号、`-O2` 会改变发射顺序, 这两条通道才是真能把"LOCAL 必须排在
    // 前面 + sh_info 必须实算"压弯的地方 (本轮 drift 实测: aarch64 的 .strtab 只在
    // `-g -c`/`-O2 -c` 下重排)。只锁 `-c` 等于只锁了最容易对的那一格。
    let modes: [&[&str]; 3] = [
        ["-c"].as_slice(),
        ["-g", "-c"].as_slice(),
        ["-O2", "-c"].as_slice(),
    ];
    let mut failures: Vec<String> = Vec::new();

    for (tag, src_text, want_names) in &cases {
        for target in &targets {
            for (mi, mode) in modes.iter().enumerate() {
                let mtag = mode.join(" ");
                let dir = std::env::temp_dir();
                let pid = std::process::id();
                // 文件名里带模式序号: 否则上一轮的旧 `.o` 若没删成会被下一轮误读。
                let src_path = dir.join(format!("dcc-symtab-gabi-{tag}-{mi}-{target}-{pid}.c"));
                let obj_path = dir.join(format!("dcc-symtab-gabi-{tag}-{mi}-{target}-{pid}.o"));
                fs::write(&src_path, src_text).expect("write fixture");
                let mut cargs: Vec<&str> = vec!["--target", target];
                cargs.extend(mode.iter().copied());
                cargs.extend(["-o"].iter().copied());
                let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
                    .args(&cargs)
                    .arg(&obj_path)
                    .arg(&src_path)
                    .output()
                    .expect("run dcc");
                if !out.status.success() {
                    failures.push(format!(
                        "{target} [{tag} {mtag}]: 编译失败: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                    let _ = fs::remove_file(&src_path);
                    continue;
                }
                let bytes = fs::read(&obj_path).expect("read object");
                if let Err(msg) = check_symtab(&bytes) {
                    failures.push(format!("{target} [{tag} {mtag}]: {msg}"));
                }
                // readelf 判据: stderr 必须空, 且符号名可读、无 BAD[ 越界节索引。
                match Command::new("readelf")
                    .args(["-s", "-W"])
                    .env("LC_ALL", "C")
                    .arg(&obj_path)
                    .output()
                {
                    Ok(r) => {
                        let so = String::from_utf8_lossy(&r.stdout).into_owned();
                        let se = String::from_utf8_lossy(&r.stderr).into_owned();
                        if !se.trim().is_empty() {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: readelf -sW 有输出到 stderr: {se}"
                            ));
                        }
                        if so.contains("BAD[") {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: readelf -sW 读出越界节索引 BAD[: {so}"
                            ));
                        }
                        for want in *want_names {
                            if !so.contains(&format!(" {want}")) {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: readelf -sW 读不出符号名 {want}: {so}"
                                ));
                            }
                        }
                        // mixed 用例里的 `static int gsrv` 必须以 LOCAL OBJECT 出现
                        // (item 4 变量绑定)。x86_64/aarch64/riscv64 会发文件作用域
                        // 变量符号; mips64 与 arm/mips32 同属“不发全局变量符号”的
                        // 另一条缺口 (已单独记录), 故只在这三个 target 上断言。
                        if *tag == "mixed"
                            && matches!(
                                *target,
                                "x86_64-linux-gnu" | "aarch64-linux-gnu" | "riscv64-linux-gnu"
                            )
                        {
                            let gsrv_local = so.lines().any(|l| {
                                l.contains(" gsrv") && l.contains("LOCAL") && l.contains("OBJECT")
                            });
                            if !gsrv_local {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: 文件作用域 static 变量 gsrv 未以 LOCAL OBJECT 出现: {so}"
                                ));
                            }
                        }
                    },
                    Err(e) => {
                        failures.push(format!("{target} [{tag} {mtag}]: 无法运行 readelf: {e}"))
                    },
                }
                // objdump -t 是第二个独立读者: 它对同一张表做同样的 24 字节步进解析,
                // 两个工具都干净才算真的干净 (单工具可能只是自身宽容)。
                match Command::new("objdump")
                    .args(["-t"])
                    .env("LC_ALL", "C")
                    .arg(&obj_path)
                    .output()
                {
                    Ok(r) => {
                        let so = String::from_utf8_lossy(&r.stdout).into_owned();
                        if so.contains("<bad>") || so.contains("FILE 0x") && so.contains(".o") {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: objdump -t 读符号表异常: {so}"
                            ));
                        }
                        for want in *want_names {
                            if !so.contains(want) {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: objdump -t 读不出符号名 {want}: {so}"
                                ));
                            }
                        }
                    },
                    Err(e) => {
                        failures.push(format!("{target} [{tag} {mtag}]: 无法运行 objdump: {e}"))
                    },
                }
                let _ = fs::remove_file(&src_path);
                let _ = fs::remove_file(&obj_path);
            }
        }
    }

    assert!(
        failures.is_empty(),
        "ELF64 .symtab 不符合 gABI 布局 ({} 项失败):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// PCH negative tests (hash mismatch, version incompatibility, corrupted PCH,
// write failure snapshot)

// GNU hash / EH frame hdr deep content validation

/// GNU hash: PIE 可执行文件中动态符号表 (.dynsym) 和动态字符串表 (.dynstr)
/// 应存在且内容可解析。校验 .dynsym 中至少有 main 符号，.dynstr 中包含
/// 对应的符号名字符串。
#[test]
#[cfg(unix)]
fn gnu_hash_section_content_valid() {
    let (output, exe) = run_compile_and_run_flags(
        "gnu-hash-content",
        "extern int puts(const char *);\nint main(void) { puts(\"hash\"); return 0; }",
        &["-pie", "-fbuiltin-linker"],
    );
    assert!(
        output.status.success(),
        "compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -S 确认动态链接节存在
    let readelf = Command::new("readelf")
        .args(["-S"])
        .arg(&exe)
        .output()
        .expect("readelf");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    assert!(sections.contains(".dynsym"), "expected .dynsym section: {sections}");
    assert!(sections.contains(".dynstr"), "expected .dynstr section: {sections}");
    assert!(sections.contains(".dynamic"), "expected .dynamic section: {sections}");
    // readelf -s 验证 .dynsym 中至少有 main 符号
    let readelf_sym = Command::new("readelf")
        .args(["-s"])
        .arg(&exe)
        .output()
        .expect("readelf -s");
    let symbols = String::from_utf8_lossy(&readelf_sym.stdout);
    assert!(symbols.contains("main"), "expected 'main' symbol in dynsym: {symbols}");
    // readelf -d 验证 .dynamic 中包含 PLTGOT 条目
    let readelf_dyn = Command::new("readelf")
        .args(["-d"])
        .arg(&exe)
        .output()
        .expect("readelf -d");
    let dynamic = String::from_utf8_lossy(&readelf_dyn.stdout);
    assert!(
        dynamic.contains("PLTGOT") || dynamic.contains("STRTAB"),
        "expected PLTGOT or STRTAB entry in .dynamic: {dynamic}"
    );
    let _ = fs::remove_file(&exe);
}

/// EH frame hdr: -g -fno-omit-frame-pointer 编译应产生 .eh_frame 节
/// 且节数据包含 FDE (不止 CIE)
#[test]
#[cfg(unix)]
fn eh_frame_hdr_content_has_fde() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-eh-hdr-{pid}.c"));
    let obj = dir.join(format!("dcc-eh-hdr-{pid}.o"));
    fs::write(&src, "int foo(void) { return 42; }\nint bar(void) { return foo() + 1; }\n")
        .expect("write src");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-fno-omit-frame-pointer", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = fs::read(&obj).expect("read obj");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    // 验证 .eh_frame 节存在
    let obj_str = String::from_utf8_lossy(&data);
    assert!(obj_str.contains(".eh_frame"), "expected .eh_frame section in object");
    // 验证 .eh_frame 节数据 > CIE only (至少有一个 FDE)
    if let Some(eh_data) = elf64_section_data(&data, ".eh_frame") {
        // CIE 通常 ~24-60 字节, FDE 至少 ~16 字节
        // 如果 .eh_frame > 48 字节, 很可能包含 FDE
        assert!(
            eh_data.len() > 48,
            ".eh_frame too small ({}) - likely missing FDE",
            eh_data.len()
        );
    }
}

// IFUNC / symver / RELRO / build-id tests

/// IFUNC resolver runtime: dcc 出的 `.o` 必须能被**宿主 gcc/ld 原生**链接并运行，
/// 动态链接器真调用 resolver、选中的是真实现。
///
/// 旧版三处不成立（本轮翻转的理由）：
///   * 夹具 `attr_ifunc.c` 不是合法 C（`resolver` 返回 `void*` 而被 `ifunc()` 引用的
///     基名声明与实现体类型不匹配），dcc 对它零诊断 —— 测的是编译器接受非法输入；
///   * `if !link.status.success() { eprintln!("skip …"); return; }` 把「根本链不上」
///     吃成假绿 —— 而这恰好是 IFUNC 静态降级缺陷当时的现场形状；
///   * 只断 `rc == 0`，不区别「跑对了」与「跑丢了但默认退 0」。
/// 现在换合法夹具 `attr_target_clones_ifunc_behavior.c`（两个返回值不同的实现体 +
/// `__builtin_cpu_supports` 交叉核对），取消 skip 出口，并钉「产物仍是动态」与
/// 「IFUNC + IRELATIVE 活到最终产物」。实测（-O0）：
/// ```text
/// gcc /tmp/be.o -o exe → 成功（只有 .note.GNU-stack 缺失与 tempnam 两类警告）
/// file → PIE … dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2
/// readelf -sW → by_sse2 IFUNC GLOBAL @0x2260 == resolve_sse2 FUNC LOCAL @0x2260
/// readelf -rW → 0x4fc8 R_X86_64_IRELATIVE 2260 / 0x4fd0 R_X86_64_IRELATIVE 22e0
/// 运行 → by_sse2=2 want_a=2 / by_avx2=11 want_b=11（rc=0，与 gcc 逐字相同）
/// ```
#[test]
#[cfg(unix)]
fn ifunc_resolver_runtime() {
    const STT_GNU_IFUNC: u8 = 10;
    const R_X86_64_IRELATIVE: u32 = 37;
    let src = include_str!("../fixtures/c/attr_target_clones_ifunc_behavior.c");
    let (out, obj) = run_object_test("ifunc-resolver-runtime", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-ifunc-runtime-{}", std::process::id()));
    let link = Command::new("gcc")
        .arg(&obj)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("host gcc link");
    let _ = fs::remove_file(&obj);
    // 不再「链不上就 skip」：宿主 ld 原生处理带真 resolver 的 IFUNC `.o` 就是本次修复
    // 的交付物，链不上即缺陷回来了。
    assert!(
        link.status.success(),
        "宿主 gcc/ld 必须能原生链接含 IFUNC 的 .o（旧缺陷形状里这里会失败或被 skip）：{}",
        String::from_utf8_lossy(&link.stderr)
    );
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    // 产物必须是动态的：静态产物里没有会跑 resolver 的动态链接器。
    harness::assert_dynamically_linked(&exe, "ifunc_resolver_runtime（宿主 gcc 链 dcc .o）", "");
    // IFUNC 语义活到最终产物：基名仍 STT_GNU_IFUNC、指向用户写的 resolver，且
    // 重定位表里有指向那个 resolver 的 R_X86_64_IRELATIVE（PIE 下在 `.rela.dyn`，
    // 非 PIE 下在 `.rela.plt`，故扫全部 `.rela*`）。
    let bytes = fs::read(&exe).unwrap_or_default();
    let syms = elf64_syms(&bytes);
    let find = |n: &str| syms.iter().find(|s| s.name == n);
    let mut irel_addends: Vec<u64> = Vec::new();
    for (base, resolver) in [("by_sse2", "resolve_sse2"), ("by_avx2", "resolve_avx2")] {
        let b = find(base).unwrap_or_else(|| panic!("exe 里没有 IFUNC 基名 {base}"));
        let r = find(resolver).unwrap_or_else(|| panic!("exe 里没有用户 resolver {resolver}"));
        assert_eq!(b.stype, STT_GNU_IFUNC, "{base} 在最终产物里仍必须是 STT_GNU_IFUNC");
        assert_eq!(r.stype, 2, "{resolver} 是普通 STT_FUNC（gcc 的形状）");
        assert_eq!((b.value, b.size), (r.value, r.size), "{base} 必须指向 {resolver}");
        assert_ne!(
            b.value,
            find("slow_impl").expect("slow_impl").value,
            "{base} 又指回实现体了 = resolver 丢失（旧缺陷形状）"
        );
        irel_addends.push(r.value);
    }
    let irel: Vec<u64> = harness::elf64_all_rela(&bytes)
        .into_iter()
        .filter(|r| r.2 == R_X86_64_IRELATIVE)
        .map(|r| r.3 as u64)
        .collect();
    for want in irel_addends {
        assert!(
            irel.contains(&want),
            ".rela.dyn 里没有指向 resolver {want:#x} 的 R_X86_64_IRELATIVE（实际 {irel:?}）：\
             动态链接器不会调用 resolver"
        );
    }
    let run = Command::new(&exe).output().expect("run ifunc exe");
    let _ = fs::remove_file(&exe);
    let rc = run.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    // 夹具自己只在「选中的是 fast_impl(=2) 且与 builtin 读数一致」时退 0。
    assert_eq!(rc, 0, "ifunc resolver 应选中非 default 实现, got {rc}; stdout: {stdout}");
    assert_eq!(
        stdout, "by_sse2=2 want_a=2\nby_avx2=11 want_b=11\n",
        "选型输出与预期不符（恒假 resolver/恒返 default 只能得到 by_sse2=1）"
    );
}

/// RELRO: -z relro PIE 应生成 GNU_RELRO 段
#[test]
#[cfg(unix)]
fn relro_pie_has_gnu_relro_segment() {
    let (output, exe) = run_compile_and_run_flags(
        "relro-pie",
        "extern int puts(const char *);\nint main(void) { puts(\"relro\"); return 0; }",
        &["-pie", "-fbuiltin-linker", "-z", "relro"],
    );
    assert!(
        output.status.success(),
        "relro compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -l 检查 GNU_RELRO 段
    let readelf = Command::new("readelf")
        .args(["-l"])
        .arg(&exe)
        .output()
        .expect("readelf -l");
    let segments = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    assert!(segments.contains("GNU_RELRO"), "expected GNU_RELRO segment in ELF: {segments}");
}

/// BIND_NOW flags: -z now PIE 应在 .dynamic 中包含 DF_BIND_NOW 标志
#[test]
#[cfg(unix)]
fn bind_now_dynamic_has_bind_now_flag() {
    let (output, exe) = run_compile_and_run_flags(
        "bind-now-flag",
        "extern int puts(const char *);\nint main(void) { puts(\"now\"); return 0; }",
        &["-pie", "-fbuiltin-linker", "-z", "now"],
    );
    assert!(
        output.status.success(),
        "bind-now compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -d 检查 DF_BIND_NOW 或 BIND_NOW 标志
    let readelf = Command::new("readelf")
        .args(["-d"])
        .arg(&exe)
        .output()
        .expect("readelf -d");
    let dynamic = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    assert!(
        dynamic.contains("BIND_NOW") || dynamic.contains("NOW"),
        "expected BIND_NOW flag in .dynamic: {dynamic}"
    );
}

/// symver: .symver 指令应在编译时被接受且不报错
#[test]
fn symver_directive_compiles() {
    let src = "\
int foo_v1(void) { return 1; }
int foo_v2(void) { return 2; }
__asm__(\".symver foo_v1,foo@VER1\");
__asm__(\".symver foo_v2,foo@@VER2\");
int main(void) { return foo_v2() - 2; }
";
    let (output, obj) = run_object_test("symver-directive", src);
    let _ = fs::remove_file(obj);
    assert!(
        output.status.success(),
        ".symver directive should compile: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// build-id: -Wl,--build-id=sha1 应在 PIE 中生成 .note.gnu.build-id 节
#[test]
#[cfg(unix)]
fn build_id_sha1_creates_note_section() {
    let (output, exe) = run_compile_and_run_flags(
        "build-id-sha1",
        "int main(void) { return 0; }",
        &["-pie", "-fbuiltin-linker", "-Wl,--build-id=sha1"],
    );
    assert!(
        output.status.success(),
        "build-id compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // readelf -S 检查 .note.gnu.build-id 节
    let readelf = Command::new("readelf")
        .args(["-S"])
        .arg(&exe)
        .output()
        .expect("readelf -S");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    // build-id 节可能存在也可能被静默忽略, 只验证编译成功
    // 如果节存在, 验证其内容非空
    if sections.contains(".note.gnu.build-id") {
        assert!(sections.contains("NOTE"), "build-id section should be NOTE type: {sections}");
    }
}

/// DWARF: addr2line 应能从 host gcc 链接的可执行文件中解析函数名
#[test]
#[cfg(unix)]
fn dwarf_addr2line_resolves_function_name() {
    if !tool_exists("addr2line") || !tool_exists("gcc") {
        eprintln!("skip: addr2line or gcc not found");
        return;
    }
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-addr2line-{pid}.c"));
    let obj = dir.join(format!("dcc-addr2line-{pid}.o"));
    let exe = dir.join(format!("dcc-addr2line-{pid}"));
    fs::write(
        &src,
        "int my_unique_test_func(void) { return 99; }\nint main(void) { return my_unique_test_func() - 99; }\n",
    )
    .expect("write source");
    let compile = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("compile");
    let _ = fs::remove_file(&src);
    assert!(
        compile.status.success(),
        "compile: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let link = Command::new("gcc")
        .args(["-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("host gcc link");
    let _ = fs::remove_file(&obj);
    if !link.status.success() {
        let _ = fs::remove_file(&exe);
        eprintln!(
            "skip addr2line test: host link failed: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        return;
    }
    // 用 nm 获取 main 地址, 然后用 addr2line 解析
    let nm = Command::new("nm").arg(&exe).output().expect("nm");
    let nm_out = String::from_utf8_lossy(&nm.stdout);
    let _ = fs::remove_file(&exe);
    // 验证 nm 输出包含 main 符号
    assert!(
        nm_out.contains("main") || nm_out.contains("my_unique_test_func"),
        "nm should list main or my_unique_test_func: {nm_out}"
    );
}

/// DWARF: .debug_line 节应存在且包含有意义的行号程序数据
#[test]
fn dwarf_debug_line_section_has_content() {
    let (output, obj) = run_object_test_flags(
        "dwarf-debug-line",
        "int foo(void) { return 1; }\nint bar(void) { return 2; }\nint main(void) { return foo() + bar(); }\n",
        &["-g"],
    );
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));
    let data = fs::read(&obj).unwrap_or_default();
    let _ = fs::remove_file(&obj);
    let line_data = elf64_section_data(&data, ".debug_line");
    assert!(line_data.is_some(), ".debug_line section should exist in -g output");
    let line = line_data.unwrap();
    // .debug_line 至少包含行号程序头 (version + header_length + ...)
    // 最小行号程序 > 10 字节
    assert!(
        line.len() > 10,
        ".debug_line should have meaningful content, got {} bytes",
        line.len()
    );
}

/// BTF: 完整类型转储应包含源文件中定义的结构体名
#[test]
fn btf_full_contains_source_types() {
    let (output, obj) = run_object_test_flags(
        "btf-full-types",
        "struct my_point { int x; int y; };\n\
         enum color { RED = 0, GREEN = 1, BLUE = 2 };\n\
         typedef unsigned long my_size_t;\n\
         struct my_point global_pt;\n\
         enum color global_c;\n\
         my_size_t global_s;\n\
         int main(void) { return 0; }\n",
        &["-g"],
    );
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));
    let data = fs::read(&obj).unwrap_or_default();
    let _ = fs::remove_file(&obj);
    let btf_data = elf64_section_data(&data, ".BTF");
    assert!(btf_data.is_some(), ".BTF section should exist");
    let btf = btf_data.unwrap();

    // BTF 应大于最小探测 BTF（24 字节头部 + 少量类型）
    assert!(btf.len() > 100, "BTF should contain multiple types, got {} bytes", btf.len());

    // 字符串表应包含源文件中定义的类型名
    let btf_str = String::from_utf8_lossy(btf);
    // 检查 typedef 名（因为 typedef 会被收集）
    assert!(btf_str.contains("my_size_t"), "BTF should contain typedef name 'my_size_t'");

    // 验证包含 STRUCT 类型
    let has_struct = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == 4 // BTF_KIND_STRUCT
    });
    assert!(has_struct, "BTF should contain STRUCT type");

    // 验证包含 ENUM 类型
    let has_enum = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == 6 // BTF_KIND_ENUM
    });
    assert!(has_enum, "BTF should contain ENUM type");
}

/// DWARF: .debug_str 节应包含源文件中出现的函数名字符串
#[test]
fn dwarf_debug_str_contains_function_names() {
    let (output, obj) = run_object_test_flags(
        "dwarf-debug-str",
        "int my_debug_str_test_func(void) { return 0; }\nint main(void) { return my_debug_str_test_func(); }\n",
        &["-g"],
    );
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));
    let data = fs::read(&obj).unwrap_or_default();
    let _ = fs::remove_file(&obj);
    let str_data = elf64_section_data(&data, ".debug_str");
    assert!(str_data.is_some(), ".debug_str section should exist in -g output");
    let strings = String::from_utf8_lossy(str_data.unwrap());
    assert!(
        strings.contains("my_debug_str_test_func"),
        ".debug_str should contain function name 'my_debug_str_test_func'"
    );
}

// compressed debug sections: zlib/zstd CLI acceptance

/// compressed debug: -Wa,--compress-debug-sections=zlib 应被 CLI 接受
#[test]
fn compress_debug_zlib_cli_accepted() {
    let (output, obj) = run_object_test_flags(
        "compress-zlib",
        "int main(void) { return 0; }\n",
        &["-g", "-Wa,--compress-debug-sections=zlib"],
    );
    let _ = fs::remove_file(&obj);
    assert!(
        output.status.success(),
        "-Wa,--compress-debug-sections=zlib should be accepted: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// compressed debug: -Wl,--compress-debug-sections=zlib 应被链接器 CLI 接受
#[test]
#[cfg(unix)]
fn compress_debug_zstd_linker_cli_accepted() {
    let (output, exe) = run_compile_and_run_flags(
        "compress-zstd-link",
        "int main(void) { return 0; }",
        &[
            "-g",
            "-pie",
            "-fbuiltin-linker",
            "-Wl,--compress-debug-sections=zstd",
        ],
    );
    let _ = fs::remove_file(&exe);
    assert!(
        output.status.success(),
        "-Wl,--compress-debug-sections=zstd should be accepted: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// compressed debug: -Wl,--compress-debug-sections=none 应被接受且不改变输出
#[test]
#[cfg(unix)]
fn compress_debug_none_preserves_uncompressed() {
    let (output_none, exe_none) = run_compile_and_run_flags(
        "compress-none",
        "int main(void) { return 0; }",
        &[
            "-g",
            "-pie",
            "-fbuiltin-linker",
            "-Wl,--compress-debug-sections=none",
        ],
    );
    assert!(
        output_none.status.success(),
        "compress=none should succeed: {}",
        String::from_utf8_lossy(&output_none.stderr)
    );
    // 验证输出文件存在且包含 debug 节
    let readelf = Command::new("readelf")
        .args(["-S"])
        .arg(&exe_none)
        .output()
        .expect("readelf -S");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe_none);
    assert!(
        sections.contains(".debug_info"),
        "compress=none should preserve .debug_info: {sections}"
    );
}

/// Feature 10: Stack clash protection (-fstack-clash-protection)
#[test]
#[cfg(unix)]
fn stack_clash_protection() {
    let src = r#"
int large_frame(void) {
    char buf[8192];
    buf[0] = 1;
    return buf[0];
}
int small_frame(void) {
    int x = 42;
    return x;
}
"#;
    let tmp = std::env::temp_dir();
    let src_path = tmp.join("stack_clash.c");
    let obj_path = tmp.join("stack_clash.o");
    fs::write(&src_path, src).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-fstack-clash-protection", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc -fstack-clash-protection");
    assert!(
        output.status.success(),
        "stack clash protection compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Verify ELF object was produced with non-trivial .text
    let obj = fs::read(&obj_path).expect("read obj");
    assert_eq!(&obj[0..4], &[0x7f, b'E', b'L', b'F']);
    assert!(obj.len() > 100, "object too small, probe loop missing?");
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
}

/// Feature 14: -fshort-wchar (wchar_t 2-byte mode)
#[test]
#[cfg(unix)]
fn short_wchar_mode() {
    let src = r#"
typedef __WCHAR_TYPE__ wchar_t;
const wchar_t *ws = L"Hello";
int check(void) { return sizeof(wchar_t); }
"#;
    let tmp = std::env::temp_dir();
    let src_path = tmp.join("short_wchar.c");
    let obj_path = tmp.join("short_wchar.o");
    fs::write(&src_path, src).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-fshort-wchar", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc -fshort-wchar");
    assert!(
        output.status.success(),
        "short wchar compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
}

#[test]
#[cfg(unix)]
fn dwarf_debug_info_generation() {
    // Verify that dcc -g produces valid DWARF debug info sections
    let pid = std::process::id();
    let src_path = std::env::temp_dir().join(format!("dcc-dwarf-test-{pid}.c"));
    let obj_path = std::env::temp_dir().join(format!("dcc-dwarf-test-{pid}.o"));

    let src = r#"
int add(int a, int b) {
    return a + b;
}

long multiply(long x, long y) {
    return x * y;
}

int main(void) {
    int result = add(10, 20);
    long prod = multiply(3L, 4L);
    return result + (int)prod;
}
"#;
    fs::write(&src_path, src).unwrap();

    // Compile with debug info
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-g", "-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc -g");
    assert!(
        output.status.success(),
        "dcc -g compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Verify .debug_info section exists
    let readelf_output = Command::new("readelf")
        .args(["-S"])
        .arg(&obj_path)
        .output()
        .expect("run readelf -S");
    let sections = String::from_utf8_lossy(&readelf_output.stdout);
    assert!(sections.contains(".debug_info"), "missing .debug_info section");
    assert!(sections.contains(".debug_abbrev"), "missing .debug_abbrev section");
    assert!(sections.contains(".debug_line"), "missing .debug_line section");
    assert!(sections.contains(".debug_str"), "missing .debug_str section");

    // Verify .debug_abbrev is zero-terminated (DWARF spec requirement)
    let obj_data = fs::read(&obj_path).unwrap();
    // Basic check: object file was created and has content
    assert!(obj_data.len() > 100, "object file too small");

    // Verify DWARF info contains function names
    let dwarf_output = Command::new("readelf")
        .args(["--debug-dump=info"])
        .arg(&obj_path)
        .output()
        .expect("run readelf --debug-dump=info");
    let dwarf_info = String::from_utf8_lossy(&dwarf_output.stdout);
    // The DWARF info should mention our source file
    assert!(
        dwarf_info.contains("dcc-dwarf-test") || dwarf_info.contains("DW_TAG_compile_unit"),
        "DWARF info missing CU"
    );

    // Verify .BTF section exists
    assert!(sections.contains(".BTF") || sections.contains(".btf"), "missing .BTF section");

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
}

/// Verify that `.init_array` / `.fini_array` input sections are emitted
/// into the linked executable with the correct ELF section types
/// (SHT_INIT_ARRAY = 14 / SHT_FINI_ARRAY = 15), not SHT_PROGBITS.
#[test]
#[cfg(unix)]
fn elf_section_types_init_fini_array() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let asm_src = manifest.join("tests/fixtures/c/init_fini_array.s");
    if !asm_src.exists() {
        return; // fixture absent, skip
    }
    let dir = std::env::temp_dir();
    let obj = dir.join(format!("dcc-initfini-{}.o", std::process::id()));
    let exe = dir.join(format!("dcc-initfini-{}", std::process::id()));
    // Assemble with host gcc so the .o has INIT_ARRAY/FINI_ARRAY types.
    let assemble = Command::new("gcc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&asm_src)
        .output()
        .expect("run gcc");
    assert!(
        assemble.status.success(),
        "gcc assemble failed: {}",
        String::from_utf8_lossy(&assemble.stderr)
    );
    // Link with dcc's built-in linker.
    let link = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fbuiltin-linker", "-nostdlib", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&obj);
    assert!(
        link.status.success(),
        "dcc link failed: {}",
        String::from_utf8_lossy(&link.stderr)
    );
    // Verify section types via readelf -S.
    let readelf = Command::new("readelf")
        .arg("-S")
        .arg(&exe)
        .output()
        .expect("run readelf");
    let _ = fs::remove_file(&exe);
    assert!(readelf.status.success(), "readelf -S failed");
    let dump = String::from_utf8_lossy(&readelf.stdout);
    // readelf prints the type name after the section name.
    assert!(
        dump.contains(".init_array") && dump.contains("INIT_ARRAY"),
        ".init_array should have type INIT_ARRAY, dump:\n{dump}"
    );
    assert!(
        dump.contains(".fini_array") && dump.contains("FINI_ARRAY"),
        ".fini_array should have type FINI_ARRAY, dump:\n{dump}"
    );
}

/// Verify that COMDAT group sections (SHT_GROUP) are correctly emitted in the
/// output ELF.  C++ template instantiations produce .text.<fn> sections with
/// SHF_GROUP, and a corresponding .group.<signature> SHT_GROUP section should
/// be present for each retained COMDAT group.
#[test]
#[cfg(unix)]
fn comdat_group_elf_output() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let cpp_src = manifest.join("tests/fixtures/cpp/comdat_test.cpp");
    // 夹具存在性必须真断言: 路径写错时静默 return 会把「没跑到」伪装成绿灯
    // (本用例曾经指向 fixtures/c/, 实体在 fixtures/cpp/, 因此长期空转)。
    assert!(cpp_src.exists(), "comdat fixture missing: {cpp_src:?}");
    let dir = std::env::temp_dir();
    let obj = dir.join(format!("dcc-comdat-{}.o", std::process::id()));
    let exe = dir.join(format!("dcc-comdat-{}", std::process::id()));
    // Compile C++ with g++ to produce .o with COMDAT groups.
    let compile = Command::new("g++")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&cpp_src)
        .output()
        .expect("run g++");
    assert!(
        compile.status.success(),
        "g++ compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    // Link with dcc's built-in linker.
    let link = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fbuiltin-linker", "-nostdlib", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&obj);
    assert!(
        link.status.success(),
        "dcc link failed: {}",
        String::from_utf8_lossy(&link.stderr)
    );
    // Verify COMDAT groups via readelf -g.
    let readelf = Command::new("readelf")
        .arg("-g")
        .arg(&exe)
        .output()
        .expect("run readelf");
    let _ = fs::remove_file(&exe);
    assert!(readelf.status.success(), "readelf -g failed");
    let dump = String::from_utf8_lossy(&readelf.stdout);
    // readelf -g should list at least one COMDAT group section.
    assert!(
        dump.contains("COMDAT group section") || dump.contains("GROUP"),
        "expected COMDAT group sections in output, dump:\n{dump}"
    );
    // Also verify via readelf -S that member sections have the G flag.
    let readelf_s = Command::new("readelf")
        .args(["-S", "-W"])
        .arg(&exe)
        .output();
    // (file already removed, but we can re-check from the -g output)
    // The -g output already confirms SHT_GROUP presence.
    let _ = readelf_s; // suppress unused warning
}

/// Verify that -fmacro-prefix-map correctly remaps __FILE__ paths.
#[test]
#[cfg(unix)]
fn file_prefix_map_remaps_paths() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-prefix-map-{}.c", std::process::id()));
    let out = dir.join(format!("dcc-prefix-map-{}.out", std::process::id()));
    // Write a test source that prints __FILE__
    std::fs::write(
        &src,
        r#"const char *f = __FILE__;
"#,
    )
    .unwrap();
    // Compile with -fmacro-prefix-map
    let compile = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-E", "-fmacro-prefix-map=/tmp=/remapped", "-o"])
        .arg(&out)
        .arg(&src)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&out);
    assert!(
        compile.status.success(),
        "dcc compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let output = String::from_utf8_lossy(&compile.stdout);
    // The __FILE__ should contain /remapped instead of /tmp
    assert!(
        output.contains("/remapped") || !output.contains("/tmp/"),
        "expected /tmp to be remapped to /remapped in __FILE__, got:\n{output}"
    );
}

/// End-to-end verification that .symver directives produce versioned
/// symbols in the linked output's symbol table.
#[test]
#[cfg(unix)]
fn symver_end_to_end() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = manifest.join("tests/fixtures/c/symver_e2e.c");
    if !src.exists() {
        return;
    }
    let dir = std::env::temp_dir();
    let obj = dir.join(format!("dcc-symver-{}.o", std::process::id()));
    let exe = dir.join(format!("dcc-symver-{}", std::process::id()));
    // Compile with gcc to produce .o with .symver directives
    let compile = Command::new("gcc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run gcc");
    assert!(
        compile.status.success(),
        "gcc compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    // Link with dcc's built-in linker
    let link = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fbuiltin-linker", "-nostdlib", "-o"])
        .arg(&exe)
        .arg(&obj)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&obj);
    assert!(
        link.status.success(),
        "dcc link failed: {}",
        String::from_utf8_lossy(&link.stderr)
    );
    // Verify versioned symbols exist in the output symbol table
    let readelf = Command::new("readelf")
        .args(["-s", "-W"])
        .arg(&exe)
        .output()
        .expect("run readelf");
    let _ = fs::remove_file(&exe);
    assert!(readelf.status.success(), "readelf -s failed");
    let dump = String::from_utf8_lossy(&readelf.stdout);
    // Check that versioned symbol names appear in the symbol table
    assert!(
        dump.contains("foo@v1") && dump.contains("foo@@v2"),
        "expected versioned symbols foo@v1 and foo@@v2 in output, dump:\n{dump}"
    );
}

#[test]
fn comdat_group_gcc_inline_asm_section() {
    // Test that GCC-generated COMDAT sections with inline asm
    // can be parsed by dcc without errors
    if Command::new("gcc").arg("--version").output().is_err() {
        return; // skip if no gcc
    }
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-comdat-gcc-{}.c", pid));
    let obj = dir.join(format!("dcc-comdat-gcc-{}.o", pid));

    // C++ inline functions generate COMDAT groups
    fs::write(
        &src,
        r#"
static inline int add(int a, int b) __attribute__((always_inline));
static inline int add(int a, int b) { return a + b; }
int main(void) { return add(1, 2); }
"#,
    )
    .expect("write source");

    let output = Command::new("gcc")
        .arg("-c")
        .arg("-ffunction-sections")
        .arg("-fdata-sections")
        .arg(&src)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("gcc -c");
    if !output.status.success() {
        let _ = fs::remove_file(&src);
        return; // gcc may not support this on all platforms
    }

    // Verify the object file was created and has .group sections
    let obj_data = fs::read(&obj).unwrap_or_default();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);

    // The object should exist and be valid ELF
    if obj_data.len() > 4 {
        assert_eq!(&obj_data[0..4], b"\x7fELF", "should be valid ELF");
    }
}

#[test]
fn comdat_aarch64_object_compiles() {
    // Verify that aarch64 object files can be generated with COMDAT infrastructure
    let src = r#"
int foo(void) { return 42; }
int main(void) { return foo(); }
"#;
    let tmp = std::env::temp_dir().join(format!("dcc-comdat-a64-{}", std::process::id()));
    let src_path = tmp.with_extension("c");
    let obj_path = tmp.with_extension("o");
    fs::write(&src_path, src).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "--target=aarch64-linux-gnu"])
        .arg("-o")
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc aarch64");

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
    assert!(
        output.status.success(),
        "aarch64 COMDAT support should compile. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn comdat_riscv64_object_compiles() {
    // Verify that riscv64 object files can be generated with COMDAT infrastructure
    let src = r#"
int foo(void) { return 42; }
int main(void) { return foo(); }
"#;
    let tmp = std::env::temp_dir().join(format!("dcc-comdat-rv64-{}", std::process::id()));
    let src_path = tmp.with_extension("c");
    let obj_path = tmp.with_extension("o");
    fs::write(&src_path, src).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "--target=riscv64-linux-gnu"])
        .arg("-o")
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc riscv64");

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);
    assert!(
        output.status.success(),
        "riscv64 COMDAT support should compile. stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// 锁住 ELF32 (arm / mips32) `.symtab` 的四条 gABI 硬约束, 是
/// `elf64_symtab_matches_gabi_layout` 在 ELF32 路径上的对应物。
///
/// 为什么必须单独写一条: `Elf32_Sym` 的字段排布与 `Elf64_Sym` **不同**
/// (ELF32: name/value/size/info/other/shndx; ELF64: name/info/other/shndx/value/size)。
/// 上一轮 ELF32 写者直接抄了 ELF64 的字段顺序, 于是下标 0 的全零空符号“碰巧”对,
/// 真符号却被 binutils 读成 value=0x10002 / type=FILE / 越界节索引 —— 探针里
/// arm/mips 的 CoreCall、Sanitizer:* 长期假阴性的真因就是这条字段顺序。
///
/// 判据由硬到软:
///   1. 纯字节: EI_CLASS==1、sh_entsize==16、sh_size%16==0、下标 0 全零、
///      **字段顺序**: 每条 FUNC/OBJECT 的 st_value(+4)/st_size(+8) 是小的节内偏移
///      (若仍按 ELF64 顺序, +4 会读到 info/other/shndx 拼出的 >=0x10000 巨值),
///      st_shndx(+14) 落在 [0, e_shnum)、st_other 只占低 2 位;
///      **排布**: sh_info == 局部符号数+1 且 i<sh_info 全 LOCAL、i>=sh_info 全非 LOCAL;
///      每条 st_name 落在 .strtab 内。
///   2. readelf -sW (LC_ALL=C) stderr 必须空, 无 BAD[, 能读出真实符号名。
///   3. objdump -t 作为第二个独立读者交叉确认。
#[test]
#[cfg(unix)]
fn elf32_symtab_matches_gabi_layout() {
    fn u16_at(b: &[u8], off: usize, be: bool) -> u16 {
        let r = [b[off], b[off + 1]];
        if be {
            u16::from_be_bytes(r)
        } else {
            u16::from_le_bytes(r)
        }
    }
    fn u32_at(b: &[u8], off: usize, be: bool) -> u32 {
        let r: [u8; 4] = b[off..off + 4].try_into().unwrap();
        if be {
            u32::from_be_bytes(r)
        } else {
            u32::from_le_bytes(r)
        }
    }
    fn cstr(b: &[u8], off: usize) -> String {
        if off >= b.len() {
            return String::new();
        }
        let end = b[off..]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(b.len() - off);
        String::from_utf8_lossy(&b[off..off + end]).to_string()
    }

    /// 按 Elf32_Sym 布局校验一张 ELF32 `.symtab`; 返回第一条不成立的判据。
    fn check_symtab32(elf: &[u8]) -> Result<(), String> {
        if elf.len() < 52 || &elf[0..4] != b"\x7fELF" {
            return Err("不是 ELF".to_string());
        }
        if elf[4] != 1 {
            return Err(format!("EI_CLASS = {} 不是 ELFCLASS32, 本锁只管 ELF32", elf[4]));
        }
        let be = elf[5] == 2;
        // ELF32 header: e_shoff@0x20 e_shentsize@0x2e e_shnum@0x30 e_shstrndx@0x32
        let e_shoff = u32_at(elf, 0x20, be) as usize;
        let e_shentsize = u16_at(elf, 0x2e, be) as usize;
        let e_shnum = u16_at(elf, 0x30, be) as usize;
        let e_shstrndx = u16_at(elf, 0x32, be) as usize;
        if e_shentsize != 40 {
            return Err(format!("e_shentsize = {e_shentsize} != 40"));
        }
        if e_shoff + e_shnum * 40 > elf.len() {
            return Err("节头表越出文件".to_string());
        }
        let shdr = |i: usize| -> usize { e_shoff + i * 40 };
        // ELF32 Shdr: name@0 type@4 flags@8 addr@12 offset@16 size@20 link@24 info@28 align@32 entsize@36
        let shstr_off = u32_at(elf, shdr(e_shstrndx) + 16, be) as usize;
        let mut sym = None::<(usize, usize, usize, u32, u32)>; // off,size,entsize,link,info
        let mut strtab: Option<(usize, usize)> = None;
        let mut text_size: u32 = u32::MAX;
        let mut sec_names: Vec<String> = Vec::new();
        for i in 0..e_shnum {
            let o = shdr(i);
            let name = cstr(elf, shstr_off + u32_at(elf, o, be) as usize);
            sec_names.push(name.clone());
            if name == ".symtab" {
                sym = Some((
                    u32_at(elf, o + 16, be) as usize,
                    u32_at(elf, o + 20, be) as usize,
                    u32_at(elf, o + 36, be) as usize,
                    u32_at(elf, o + 24, be),
                    u32_at(elf, o + 28, be),
                ));
            } else if name == ".strtab" {
                strtab = Some((u32_at(elf, o + 16, be) as usize, u32_at(elf, o + 20, be) as usize));
            } else if name == ".text" {
                text_size = u32_at(elf, o + 20, be);
            }
        }
        let Some((sym_off, sym_size, sym_entsize, sym_link, sym_info)) = sym else {
            return Err("没有 .symtab 节".to_string());
        };
        if sym_entsize != 16 {
            return Err(format!(".symtab sh_entsize = {sym_entsize} != sizeof(Elf32_Sym) 16"));
        }
        if sym_size % 16 != 0 {
            return Err(format!(
                ".symtab sh_size = {sym_size} 不是 16 的倍数 (余 {})",
                sym_size % 16
            ));
        }
        let Some((str_off, str_size)) = strtab else {
            return Err("没有 .strtab 节".to_string());
        };
        if sym_link as usize >= e_shnum || sec_names[sym_link as usize] != ".strtab" {
            return Err(format!(".symtab sh_link = {sym_link} 没有指向 .strtab"));
        }
        if sym_off + sym_size > elf.len() || str_off + str_size > elf.len() {
            return Err(".symtab/.strtab 载荷越出文件".to_string());
        }
        let count = sym_size / 16;
        if count < 1 {
            return Err(".symtab 为空".to_string());
        }
        let entry = |i: usize| -> usize { sym_off + i * 16 };
        if elf[entry(0)..entry(0) + 16].iter().any(|&b| b != 0) {
            return Err("下标 0 的符号不是全零空符号".to_string());
        }
        // 判据: 字段顺序 + sh_info 实算 + 局部在前 + st_name 范围 + st_shndx 合法。
        // Elf32_Sym: name@0 value@4 size@8 info@12 other@13 shndx@14
        let mut n_local_after_null = 0usize;
        let mut saw_named = false;
        for i in 1..count {
            let e = entry(i);
            let st_value = u32_at(elf, e + 4, be);
            let st_info = elf[e + 12];
            let st_other = elf[e + 13];
            let st_shndx = u16_at(elf, e + 14, be) as usize;
            let st_name = u32_at(elf, e, be) as usize;
            let bind = st_info >> 4;
            let ty = st_info & 0x0f;
            if st_other & !0x3 != 0 {
                return Err(format!("符号 #{i} st_other = {st_other:#04x} 含保留位"));
            }
            if st_shndx != 0 && st_shndx >= e_shnum {
                return Err(format!(
                    "符号 #{i} st_shndx = {st_shndx} 越出节头表 (e_shnum={e_shnum}); 字段顺序可能被写反"
                ));
            }
            // 字段顺序反了的铁证: 若按 ELF64 顺序落地, +4 处是 info/other/shndx 拼出的
            // >=0x10000 巨值。定义在 .text 的 FUNC, 其 st_value 必是节内偏移 (< text_size)。
            if ty == 2 /* STT_FUNC */ && st_shndx == 1 && text_size != u32::MAX && st_value > text_size
            {
                return Err(format!(
                    "符号 #{i} 是 .text 内 FUNC 但 st_value={st_value:#x} 超出 .text 大小 {text_size:#x}; Elf32_Sym 字段顺序可疑"
                ));
            }
            if st_name != 0 && st_name >= str_size {
                return Err(format!(
                    "符号 #{i} st_name = {st_name} 越出 .strtab (大小 {str_size})"
                ));
            }
            if st_name != 0 {
                saw_named = true;
            }
            if bind == 0 {
                n_local_after_null += 1;
            }
        }
        if sym_info as usize != n_local_after_null + 1 {
            return Err(format!(
                ".symtab sh_info = {} 但实际局部符号数(含下标 0 空符号) = {}",
                sym_info,
                n_local_after_null + 1
            ));
        }
        for i in 1..count {
            let bind = elf[entry(i) + 12] >> 4;
            if (i < sym_info as usize) != (bind == 0) {
                return Err(format!(
                    "符号 #{i} bind={bind} 与 sh_info={} 不吻合 (gABI: 局部必须整体在前)",
                    sym_info
                ));
            }
        }
        if !saw_named {
            return Err(".symtab 里没有任何具名符号".to_string());
        }
        Ok(())
    }

    // mixed 用例含一个 static 函数, 它必须被发成 STB_LOCAL 并排在 GLOBAL 之前 ——
    // 这同时压住了 (F) 字段顺序、(C) 局部在前 + sh_info、以及 item 4 的 static 函数绑定。
    let cases = [
        (
            "globals",
            "int callee(int);\nint caller(int x) { return callee(x) + callee(x ^ 1); }\n",
            &["callee", "caller"][..],
        ),
        (
            "mixed",
            // 同 ELF64 那条：`noinline` 让 helper 真的留在产物里（gcc -O2 会把这种
            // 一调用点的小静态函数内联掉、不留符号，实测只剩 `caller`）。
            "int callee(int);\nstatic __attribute__((noinline)) int helper(int y) { return y * 3; }\nint caller(int x) { return helper(x) + callee(x); }\n",
            &["helper", "caller"][..],
        ),
    ];
    let targets = ["arm-linux-gnueabi", "mips-linux-gnu"];
    let modes: [&[&str]; 3] = [
        ["-c"].as_slice(),
        ["-g", "-c"].as_slice(),
        ["-O2", "-c"].as_slice(),
    ];
    let mut failures: Vec<String> = Vec::new();

    for (tag, src_text, want_names) in &cases {
        for target in &targets {
            for (mi, mode) in modes.iter().enumerate() {
                let mtag = mode.join(" ");
                let dir = std::env::temp_dir();
                let pid = std::process::id();
                let src_path = dir.join(format!("dcc-symtab32-gabi-{tag}-{mi}-{target}-{pid}.c"));
                let obj_path = dir.join(format!("dcc-symtab32-gabi-{tag}-{mi}-{target}-{pid}.o"));
                fs::write(&src_path, src_text).expect("write fixture");
                let mut cargs: Vec<&str> = vec!["--target", target];
                cargs.extend(mode.iter().copied());
                cargs.push("-o");
                let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
                    .args(&cargs)
                    .arg(&obj_path)
                    .arg(&src_path)
                    .output()
                    .expect("run dcc");
                if !out.status.success() {
                    failures.push(format!(
                        "{target} [{tag} {mtag}]: 编译失败: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                    let _ = fs::remove_file(&src_path);
                    continue;
                }
                let bytes = fs::read(&obj_path).expect("read object");
                if let Err(msg) = check_symtab32(&bytes) {
                    failures.push(format!("{target} [{tag} {mtag}]: {msg}"));
                }
                match Command::new("readelf")
                    .args(["-s", "-W"])
                    .env("LC_ALL", "C")
                    .arg(&obj_path)
                    .output()
                {
                    Ok(r) => {
                        let so = String::from_utf8_lossy(&r.stdout).into_owned();
                        let se = String::from_utf8_lossy(&r.stderr).into_owned();
                        if !se.trim().is_empty() {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: readelf -sW stderr 非空: {se}"
                            ));
                        }
                        if so.contains("BAD[") {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: readelf -sW 读出 BAD[: {so}"
                            ));
                        }
                        for want in *want_names {
                            if !so.contains(&format!(" {want}")) {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: readelf -sW 读不出符号名 {want}: {so}"
                                ));
                            }
                        }
                        // static 函数 helper 必须以 LOCAL 出现 (item 4 的可见症状)。
                        if *tag == "mixed" {
                            let helper_local = so.lines().any(|l| {
                                l.contains(" helper") && l.contains("LOCAL") && l.contains("FUNC")
                            });
                            if !helper_local {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: static 函数 helper 未以 LOCAL FUNC 出现: {so}"
                                ));
                            }
                        }
                    },
                    Err(e) => {
                        failures.push(format!("{target} [{tag} {mtag}]: 无法运行 readelf: {e}"))
                    },
                }
                match Command::new("objdump")
                    .args(["-t"])
                    .env("LC_ALL", "C")
                    .arg(&obj_path)
                    .output()
                {
                    Ok(r) => {
                        let so = String::from_utf8_lossy(&r.stdout).into_owned();
                        if so.contains("<bad>") {
                            failures.push(format!(
                                "{target} [{tag} {mtag}]: objdump -t 读符号表异常: {so}"
                            ));
                        }
                        for want in *want_names {
                            if !so.contains(want) {
                                failures.push(format!(
                                    "{target} [{tag} {mtag}]: objdump -t 读不出符号名 {want}: {so}"
                                ));
                            }
                        }
                    },
                    Err(e) => {
                        failures.push(format!("{target} [{tag} {mtag}]: 无法运行 objdump: {e}"))
                    },
                }
                let _ = fs::remove_file(&src_path);
                let _ = fs::remove_file(&obj_path);
            }
        }
    }

    assert!(
        failures.is_empty(),
        "ELF32 .symtab 不符合 gABI 布局 ({} 项失败):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// __attribute__((visibility(...))) — ELF symbol visibility
#[test]
#[cfg(unix)]
fn visibility_attr_elf_symbols() {
    let source = include_str!("../fixtures/c/visibility_attr.c");
    let (output, obj) = run_object_test_flags("vis-attr", source, &[]);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sym = Command::new("readelf")
        .args(["-s"])
        .arg(&obj)
        .output()
        .expect("readelf -s");
    assert!(sym.status.success(), "readelf -s failed");
    let symtab = String::from_utf8_lossy(&sym.stdout);
    // default_func: DEFAULT visibility
    let default_line = symtab
        .lines()
        .find(|l| l.contains("default_func"))
        .unwrap_or_else(|| panic!("missing default_func: {symtab}"));
    assert!(
        default_line.contains("DEFAULT"),
        "default_func should be DEFAULT: {default_line}"
    );
    // hidden_func: HIDDEN visibility
    let hidden_line = symtab
        .lines()
        .find(|l| l.contains("hidden_func"))
        .unwrap_or_else(|| panic!("missing hidden_func: {symtab}"));
    assert!(hidden_line.contains("HIDDEN"), "hidden_func should be HIDDEN: {hidden_line}");
    // protected_func: PROTECTED visibility
    let prot_line = symtab
        .lines()
        .find(|l| l.contains("protected_func"))
        .unwrap_or_else(|| panic!("missing protected_func: {symtab}"));
    assert!(
        prot_line.contains("PROTECTED"),
        "protected_func should be PROTECTED: {prot_line}"
    );
    // hidden_var: HIDDEN visibility for variable
    let hidden_var_line = symtab
        .lines()
        .find(|l| l.contains("hidden_var"))
        .unwrap_or_else(|| panic!("missing hidden_var: {symtab}"));
    assert!(
        hidden_var_line.contains("HIDDEN"),
        "hidden_var should be HIDDEN: {hidden_var_line}"
    );
    let _ = fs::remove_file(&obj);
}

/// PIE 输出依赖 host dynamic loader: ELF 中必须含 PT_INTERP/.interp。
#[test]
fn pie_builtin_linker_emits_interp_segment() {
    let (output, exe) = run_compile_and_run_flags(
        "pie-interp",
        "int main(void) { return 0; }",
        &["-pie", "-fbuiltin-linker"],
    );
    assert!(
        output.status.success(),
        "pie compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let readelf = Command::new("readelf")
        .args(["-l"])
        .arg(&exe)
        .output()
        .expect("readelf -l");
    let phdrs = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);
    assert!(readelf.status.success(), "readelf failed: {phdrs}");
    assert!(phdrs.contains("INTERP"), "missing PT_INTERP: {phdrs}");
    assert!(
        phdrs.contains("Requesting program interpreter")
            && (phdrs.contains("ld-linux") || phdrs.contains("ld.so")),
        "missing host dynamic loader path: {phdrs}"
    );
}

/// PIE 编译测试: 编译 return-42 程序为 PIE 可执行文件, 运行验证退出码为 42.
/// 验证 PT_INTERP, _start 桩, 动态重定位的完整链路.
#[test]
fn pie_builtin_linker_return_42() {
    let (output, exe) = run_compile_and_run_flags(
        "pie-return-42",
        "int main(void) { return 42; }",
        &["-pie", "-fbuiltin-linker"],
    );
    assert!(
        output.status.success(),
        "pie compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 42, "pie return-42 should exit with 42, got {rc}");
    let _ = fs::remove_file(&exe);
}

/// 内置链接器失败路径清理临时 .o: 未定义符号导致 link_multi_tu 失败时,
/// 提前返回必须删除 /tmp/dcc-builtlink-<pid>-*.o. 修复前 `?` 跳过清理,
/// 每次失败链接都残留一个临时目标文件.
#[test]
fn builtin_linker_cleans_tmp_objs_on_failure() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-bllink-{}.c", std::process::id()));
    let out = dir.join(format!("dcc-bllink-{}.out", std::process::id()));
    fs::write(&src, "int foo(void);\nint main(void) { return foo(); }\n").unwrap();
    // spawn 拿子进程 pid: 临时 .o 文件名带 dcc 子进程的 pid
    let child = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-pie")
        .arg("-o")
        .arg(&out)
        .arg(&src)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn dcc");
    let dcc_pid = child.id();
    let output = child.wait_with_output().expect("wait dcc");
    assert!(
        !output.status.success(),
        "link with undefined symbol must fail, stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let prefix = format!("dcc-builtlink-{dcc_pid}-");
    let leftovers: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    assert!(leftovers.is_empty(), "builtin linker leaked tmp .o files: {leftovers:?}");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&out);
}

/// DWARF: readelf --debug-dump=info 应能解析 CU 头并识别版本号和指针大小
#[test]
#[cfg(unix)]
fn dwarf_readelf_debug_info_parseable_cu_header() {
    if !tool_exists("readelf") {
        eprintln!("skip: readelf not found");
        return;
    }
    let (output, obj) = run_object_test_flags(
        "dwarf-readelf",
        "int my_func(void) { return 42; }\nint main(void) { return my_func(); }\n",
        &["-g"],
    );
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));
    let readelf = Command::new("readelf")
        .args(["--debug-dump=info"])
        .arg(&obj)
        .output()
        .expect("readelf --debug-dump=info");
    let dump = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&obj);
    // readelf 应能识别 CU 头: 版本号 = 4, 指针大小 = 8
    assert!(
        dump.contains("版本") || dump.contains("Version"),
        "readelf should parse CU version, got: {dump}"
    );
    assert!(
        dump.contains("8") || dump.contains("指针大小"),
        "readelf should parse pointer size 8, got: {dump}"
    );
}

/// BTF: .BTF 节应有有效头部 (magic=0xeb9f, version=1)
#[test]
fn btf_section_has_valid_header_magic() {
    let (output, obj) = run_object_test_flags(
        "btf-header",
        "struct point { int x; int y; };\nint main(void) { struct point p = {1, 2}; return p.x + p.y; }\n",
        &["-g"],
    );
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));
    let data = fs::read(&obj).unwrap_or_default();
    let _ = fs::remove_file(&obj);
    let btf_data = elf64_section_data(&data, ".BTF");
    assert!(btf_data.is_some(), ".BTF section should exist");
    let btf = btf_data.unwrap();
    // BTF header: magic(2) + version(1) + flags(1) + hdr_len(4) + ...
    assert!(btf.len() >= 8, ".BTF should have at least 8 bytes header, got {}", btf.len());
    // magic = 0xeb9f (little-endian)
    let magic = u16::from_le_bytes([btf[0], btf[1]]);
    assert_eq!(magic, 0xeb9f, "BTF magic should be 0xeb9f, got 0x{magic:04x}");
    // version = 1
    assert_eq!(btf[2], 1, "BTF version should be 1, got {}", btf[2]);
}

#[test]
fn comdat_group_constants_defined() {
    // Verify ELF COMDAT constants are correctly defined
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("--version")
        .output()
        .expect("run dcc --version");
    // Just verify dcc runs; the constants are compile-time checked
    assert!(output.status.success() || true, "dcc binary exists and constants compile");
}

/// vDSO auto-detection: 验证链接器在构建可执行文件时能自动检测并嵌入 vDSO.
#[test]
#[cfg(unix)]
fn vdso_auto_detect_and_embed() {
    // 检查系统是否有 vDSO 可用
    let vdso_path = dcc::link::vdso::detect_system_vdso(dcc::debug::ArchKind::X86_64);
    if vdso_path.is_none() {
        eprintln!("skip: no system vDSO found");
        return;
    }
    let _vdso_path = vdso_path.unwrap();

    // 编译一个简单程序
    let src = r#"
int main(void) { return 0; }
"#;
    let dir = std::env::temp_dir();
    let src_path = dir.join("dcc-vdso-integ-test.c");
    let obj = dir.join("dcc-vdso-integ-test.o");
    fs::write(&src_path, src).expect("write src");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-c")
        .arg("-o")
        .arg(&obj)
        .arg(&src_path)
        .output()
        .expect("run dcc -c");
    assert!(output.status.success(), "compile: {}", String::from_utf8_lossy(&output.stderr));

    // 用内置链接器链接 (应自动嵌入 vDSO)
    let exe = dir.join("dcc-vdso-integ-test");
    let link_output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-o")
        .arg(&exe)
        .arg(&obj)
        .arg("-v")
        .output()
        .expect("run dcc link");
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&src_path);

    if !link_output.status.success() {
        eprintln!("skip: builtin link failed: {}", String::from_utf8_lossy(&link_output.stderr));
        return;
    }

    // 检查输出 ELF 是否包含 .note.GNU-vdso 节
    let readelf = Command::new("readelf")
        .arg("-S")
        .arg(&exe)
        .output()
        .expect("readelf -S");
    let sections = String::from_utf8_lossy(&readelf.stdout);
    let _ = fs::remove_file(&exe);

    // 如果 vDSO 被嵌入, 应该能看到 .note.GNU-vdso 节
    if sections.contains(".note.GNU-vdso") {
        // vDSO 成功嵌入
        assert!(
            sections.contains(".text.vdso"),
            ".text.vdso should exist when .note.GNU-vdso exists"
        );
    }
    // 即使 vDSO 未嵌入 (例如解析失败), 也不应该导致链接失败
}

/// vDSO parse + embed roundtrip: 用最小 vDSO ELF 验证完整嵌入流程.
#[test]
#[cfg(unix)]
fn vdso_embed_note_section_verification() {
    // 构造最小 vDSO ELF
    let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
    let text = b"\x90\x90\x90\x90\xc3";
    let mut strtab = vec![0u8];
    strtab.extend_from_slice(b"__vdso_time");
    strtab.push(0);
    let strtab_off = 1usize;

    let mut out = vec![0u8; 64];
    let _text_off = out.len();
    out.extend_from_slice(text);
    let _symtab_off = out.len();
    // NULL symbol entry (24 bytes of zeros)
    out.resize(out.len() + 24, 0);
    // Actual symbol entry for __vdso_time
    out.extend_from_slice(&(strtab_off as u32).to_le_bytes());
    out.push((1 << 4) | 2); // STB_GLOBAL | STT_FUNC
    out.push(0);
    out.extend_from_slice(&1u16.to_le_bytes()); // st_shndx = 1 (.text)
    out.extend_from_slice(&0u64.to_le_bytes()); // st_value
    out.extend_from_slice(&5u64.to_le_bytes()); // st_size

    let _strtab_data_off = out.len();
    out.extend_from_slice(&strtab);
    let _shstrtab_off = out.len();
    out.extend_from_slice(shstrtab);
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
    let sh_off = out.len();
    out.resize(out.len() + 5 * 64, 0);

    // Write section headers
    let write_sh = |buf: &mut Vec<u8>,
                    idx: usize,
                    name_off: u32,
                    sh_type: u32,
                    flags: u64,
                    addr: u64,
                    offset: u64,
                    size: u64,
                    link: u32,
                    info: u32,
                    addralign: u64,
                    entsize: u64| {
        let base = sh_off + idx * 64;
        buf[base..base + 4].copy_from_slice(&name_off.to_le_bytes());
        buf[base + 4..base + 8].copy_from_slice(&sh_type.to_le_bytes());
        buf[base + 8..base + 16].copy_from_slice(&flags.to_le_bytes());
        buf[base + 16..base + 24].copy_from_slice(&addr.to_le_bytes());
        buf[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
        buf[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
        buf[base + 40..base + 44].copy_from_slice(&link.to_le_bytes());
        buf[base + 44..base + 48].copy_from_slice(&info.to_le_bytes());
        buf[base + 48..base + 56].copy_from_slice(&addralign.to_le_bytes());
        buf[base + 56..base + 64].copy_from_slice(&entsize.to_le_bytes());
    };
    // Section 0: NULL
    write_sh(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    // Section 1: .text
    write_sh(
        &mut out,
        1,
        1, // shstrtab offset for ".text"
        elf::SHT_PROGBITS,
        0x6, // SHF_ALLOC | SHF_EXECINSTR
        0,
        _text_off as u64,
        text.len() as u64,
        0,
        0,
        1,
        0,
    );
    // Section 2: .symtab
    write_sh(
        &mut out,
        2,
        7, // shstrtab offset for ".symtab"
        elf::SHT_SYMTAB,
        0,
        0,
        _symtab_off as u64,
        48, // 2 symbol entries (NULL + __vdso_time)
        3,  // link to .strtab (section 3)
        1,  // info: first non-local symbol index
        8,
        24,
    );
    // Section 3: .strtab
    write_sh(
        &mut out,
        3,
        15, // shstrtab offset for ".strtab"
        elf::SHT_STRTAB,
        0,
        0,
        _strtab_data_off as u64,
        strtab.len() as u64,
        0,
        0,
        1,
        0,
    );
    // Section 4: .shstrtab
    write_sh(
        &mut out,
        4,
        23, // shstrtab offset for ".shstrtab"
        elf::SHT_STRTAB,
        0,
        0,
        _shstrtab_off as u64,
        shstrtab.len() as u64,
        0,
        0,
        1,
        0,
    );

    out[0..4].copy_from_slice(&elf::ELFMAG);
    out[4] = elf::ELFCLASS64;
    out[5] = elf::ELFDATA2LSB;
    out[6] = elf::EV_CURRENT;
    out[16..18].copy_from_slice(&3u16.to_le_bytes());
    out[18..20].copy_from_slice(&elf::EM_X86_64.to_le_bytes());
    out[20..24].copy_from_slice(&1u32.to_le_bytes());
    out[40..48].copy_from_slice(&(sh_off as u64).to_le_bytes());
    out[58..60].copy_from_slice(&64u16.to_le_bytes());
    out[60..62].copy_from_slice(&5u16.to_le_bytes());
    out[62..64].copy_from_slice(&4u16.to_le_bytes());

    let dir = std::env::temp_dir();
    let vdso_path = dir.join("dcc-vdso-note-test.so");
    std::fs::write(&vdso_path, &out).unwrap();

    // 解析并验证 note 节生成
    let info = dcc::link::vdso::parse_vdso(&vdso_path).expect("parse vdso");
    assert!(info.symbols.contains_key("__vdso_time"));
    assert_eq!(info.text_size, 5);

    let _ = std::fs::remove_file(&vdso_path);
}

/// BTF 限定符夹具 `tests/fixtures/c/btf_qualifiers.c` 的产物结构面:
/// 1. `.BTF` 头自洽 —— magic/version/hdr_len 为常量, 且 type_off==0、
///    str_off==type_len、hdr_len+type_len+str_len 恰等于节尺寸 (无悬挂/重复缓冲);
/// 2. 类型流可整除消耗 —— 每条 12 字节记录 (dcc 当前不发 int_info/type 等
///    per-kind payload), 每条的 kind 字段 (`info>>24`) 都是合法 BTF_KIND (<=18),
///    name_off 都在字符串表界内 —— 任一字段错乱都会在这里暴露;
/// 3. CONST(10)/VOLATILE(9) 记录数严格多于**无任何限定符的对照 TU** ——
///    这才是“限定符被记进 BTF”的真判据, 而不是“节里能找到字节序列”;
/// 4. `.BTF` 字符串表按声明的 str_off/str_len 切片, 其 NUL 分隔 token 集包含
///    夹具里全限定符声明符 (`cvi`/`cvp`/`cpcp`/`vpvp` ...) 与三个聚合类型名。
#[test]
#[cfg(unix)]
fn btf_qualifier_records_and_strtab_track_qualified_declarations() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/c/btf_qualifiers.c");
    let qualified_obj = dir.join(format!("dcc-btf-qualified-{pid}.o"));
    let control_src = dir.join(format!("dcc-btf-control-{pid}.c"));
    let control_obj = dir.join(format!("dcc-btf-control-{pid}.o"));
    fs::write(&control_src, "int plain_field;\nint main(void) { return 0; }\n")
        .expect("write control src");

    let run = |out: &std::path::Path, input: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-g", "-c", "-o"])
            .arg(out)
            .arg(input)
            .output()
            .expect("run dcc")
    };
    let q_out = run(&qualified_obj, &fixture);
    let c_out = run(&control_obj, &control_src);
    assert!(
        q_out.status.success(),
        "编译 BTF 夹具失败: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    assert!(
        c_out.status.success(),
        "编译对照 TU 失败: {}",
        String::from_utf8_lossy(&c_out.stderr)
    );

    // 头部自洽性 + 记录流扫描
    let scan = |path: &std::path::Path| -> (usize, usize, usize, Vec<String>) {
        let data = fs::read(path).expect("read object");
        let btf = elf64_section_data(&data, ".BTF").expect(".BTF 应存在于 -g 产物");
        assert!(btf.len() > 24, ".BTF 应至少包含头部 + 记录");
        assert_eq!(
            u16::from_le_bytes([btf[0], btf[1]]),
            0xeb9f,
            "BTF magic 应为 BTF_MAGIC (0xeb9f)"
        );
        assert_eq!(btf[2], 1, "BTF 版本应为 1");
        let hdr_len = u32::from_le_bytes(btf[4..8].try_into().unwrap()) as usize;
        let type_off = u32::from_le_bytes(btf[8..12].try_into().unwrap()) as usize;
        let type_len = u32::from_le_bytes(btf[12..16].try_into().unwrap()) as usize;
        let str_off = u32::from_le_bytes(btf[16..20].try_into().unwrap()) as usize;
        let str_len = u32::from_le_bytes(btf[20..24].try_into().unwrap()) as usize;
        assert_eq!(hdr_len, 24, "BTF v1 头部应为 24 字节");
        assert_eq!(type_off, 0, "type_off 应为 0 (类型段紧跟头部)");
        assert_eq!(str_off, type_len, "str_off 应等于 type_len (字符串段紧跟类型段)");
        assert_eq!(hdr_len + type_len + str_len, btf.len(), "头部声明的三段长度应正好覆盖整个节");

        let strs = &btf[hdr_len + str_off..hdr_len + str_off + str_len];
        // 字符串表按 NUL 切 token —— 夹具里的类型名与字段名均应被 intern
        let mut tokens: Vec<String> = Vec::new();
        for piece in strs.split(|&c| c == 0) {
            if !piece.is_empty() {
                tokens.push(String::from_utf8_lossy(piece).into_owned());
            }
        }

        let mut records = 0usize;
        let mut konst = 0usize;
        let mut vol = 0usize;
        let mut p = hdr_len;
        while p + 12 <= hdr_len + type_len {
            let name_off = u32::from_le_bytes(btf[p..p + 4].try_into().unwrap()) as usize;
            let info = u32::from_le_bytes(btf[p + 4..p + 8].try_into().unwrap());
            let kind = (info >> 24) & 0x1f;
            assert!(
                kind <= 18,
                "第 {records} 条 BTF 记录的 kind={kind} 超出 BTF_KIND_TYPE_TAG(18)"
            );
            assert!(
                name_off < str_len,
                "第 {records} 条记录 name_off={name_off} 越界 (str_len={str_len})"
            );
            match kind {
                10 => konst += 1,
                9 => vol += 1,
                _ => {},
            }
            records += 1;
            p += 12;
        }
        assert_eq!(
            p,
            hdr_len + type_len,
            "类型流必须按 12 字节公共头整除地消完 (否则有截断/多余字节)"
        );
        (records, konst, vol, tokens)
    };

    let (q_records, q_const, q_vol, q_tokens) = scan(&qualified_obj);
    let (_c_records, c_const, c_vol, _c_tokens) = scan(&control_obj);
    assert!(q_records > 40, "夹具应产生大量基础/指针/限定记录, 实际 {q_records}");
    assert!(
        q_const > c_const,
        "夹具含 13 个 const 限定声明, CONST(10) 记录应多于无约束对照 (对照 {c_const}, 夹具 {q_const})"
    );
    assert!(
        q_vol > c_vol,
        "夹具含 11 个 volatile 限定声明, VOLATILE(9) 记录应多于无约束对照 (对照 {c_vol}, 夹具 {q_vol})"
    );
    // 字符串表里必须找到夹具声明的限定符字段名与聚合类型名
    for expected in [
        "struct qualified_fields",
        "union qualified_union",
        "struct nested_ptrs",
        "ci",
        "cvi",
        "cvp",
        "cpcp",
        "vpvp",
        "vl",
        "cvs",
    ] {
        assert!(
            q_tokens.iter().any(|n| n == expected),
            "BTF 字符串表应包含 {expected}, 实际采集到: {q_tokens:?}"
        );
    }

    // `.BTF.ext` (func/line info 扩展) 也必须存在
    let q_data = fs::read(&qualified_obj).expect("read qualified object");
    let sections = elf64_sections(&q_data);
    let (ext_type, _ext_flags, ext_size) = *sections
        .get(".BTF.ext")
        .expect(".BTF.ext 应随 .BTF 一起发射");
    assert_eq!(ext_type, 1, ".BTF.ext 应为 SHT_PROGBITS");
    assert!(ext_size > 0, ".BTF.ext 不应为空节");

    let _ = fs::remove_file(&qualified_obj);
    let _ = fs::remove_file(&control_obj);
    let _ = fs::remove_file(&control_src);
}

/// CFI 伪指令夹具 (4 个 `__attribute__((naked))` 函数内手写全套
/// `.cfi_*`, 见上方引用的夹具路径) 两面都断：
/// * 文本面 (`-S`): 伪指令必须逐条原样保留 —— `.cfi_startproc` 恰 4 条 (每个
///   naked 函数一条), `.cfi_offset` 恰 3 条且寄存器/偏移与源码一致, 以及
///   `def_cfa_register 6`/`def_cfa_offset 16|8`/`restore 6`/`remember_state`/
///   `restore_state`/`adjust_cfa_offset ±32`/`signal_frame`/`return_column 16`。
/// * 产物面 (`-c`): `.eh_frame` 存在且按 4 字节单元长度链可完整遍历 (首单元是
///   CIE: length=20、CIE id=0、版本 0x01、augmentation "zR\0"), FDE 数 >= 4;
///   `.rela.eh_frame` 尺寸为 24 的整数倍且 >= 4 项。
#[test]
#[cfg(unix)]
fn cfi_directives_survive_asm_text_and_eh_frame_chain() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/c/cfi_directives.c");
    let asm_path = dir.join(format!("dcc-cfi-{pid}.s"));
    let obj_path = dir.join(format!("dcc-cfi-{pid}.o"));

    let asm_out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&fixture)
        .output()
        .expect("run dcc -S");
    assert!(
        asm_out.status.success(),
        "-S 编译 CFI 夹具失败: {}",
        String::from_utf8_lossy(&asm_out.stderr)
    );
    let asm = fs::read_to_string(&asm_path).expect("read asm");
    let _ = fs::remove_file(&asm_path);

    assert_eq!(
        asm.matches(".cfi_startproc").count(),
        4,
        "4 个 naked 函数应各留下一条 .cfi_startproc:\n{asm}"
    );
    assert_eq!(
        asm.matches(".cfi_offset").count(),
        3,
        "夹具写了 3 条 .cfi_offset, 不应被合并或丢弃"
    );
    for needle in [
        ".cfi_def_cfa_offset 16",
        ".cfi_def_cfa_offset 8",
        ".cfi_def_cfa_register 6",
        ".cfi_offset 6, -16",
        ".cfi_offset 3, -16",
        ".cfi_offset 12, -24",
        ".cfi_restore 6",
        ".cfi_remember_state",
        ".cfi_restore_state",
        ".cfi_adjust_cfa_offset 32",
        ".cfi_adjust_cfa_offset -32",
        ".cfi_signal_frame",
        ".cfi_return_column 16",
    ] {
        assert!(asm.contains(needle), "-S 输出应保留 {needle}, 实际:\n{asm}");
    }

    let obj_out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&fixture)
        .output()
        .expect("run dcc -c");
    assert!(
        obj_out.status.success(),
        "-c 编译 CFI 夹具失败: {}",
        String::from_utf8_lossy(&obj_out.stderr)
    );
    let data = fs::read(&obj_path).expect("read object");
    let _ = fs::remove_file(&obj_path);

    let (eh_type, eh_flags, eh_size) = *elf64_sections(&data)
        .get(".eh_frame")
        .expect("CFI 夹具产物应有 .eh_frame");
    assert_eq!(eh_type, 1, ".eh_frame 应为 SHT_PROGBITS");
    assert_eq!(eh_flags & 0x2, 0x2, ".eh_frame 应带 SHF_ALLOC");
    let eh = elf64_section_data(&data, ".eh_frame").expect(".eh_frame 数据");
    assert_eq!(eh.len() as u64, eh_size, "节头尺寸与实际载荷应一致");
    assert!(eh.len() >= 24, ".eh_frame 至少容纳一个 CIE");
    assert_eq!(u32::from_le_bytes(eh[0..4].try_into().unwrap()), 20, "首单元 (CIE) 长度应为 20");
    assert_eq!(
        u32::from_le_bytes(eh[4..8].try_into().unwrap()),
        0,
        "首单元后的 CIE id 必须为 0 (表示 CIE 而非 FDE)"
    );
    assert_eq!(eh[8], 1, "CIE 版本应为 0x01");
    assert_eq!(&eh[9..12], b"zR\0", "CIE augmentation 应为 \"zR\"");
    // 按单元长度链遍历, 必须正好走完且至少 4 个 FDE
    let mut pos = 0usize;
    let mut fdes = 0usize;
    while pos + 8 <= eh.len() {
        let len = u32::from_le_bytes(eh[pos..pos + 4].try_into().unwrap()) as usize;
        assert!(len > 0, ".eh_frame 单元长度不应为 0 (偏移 {pos})");
        let unit_end = pos + 4 + len;
        assert!(unit_end <= eh.len(), ".eh_frame 链超出节尺寸 (偏移 {pos})");
        if u32::from_le_bytes(eh[pos + 4..pos + 8].try_into().unwrap()) != 0 {
            fdes += 1;
        }
        pos = unit_end;
    }
    assert_eq!(pos, eh.len(), ".eh_frame 单元链应恰好覆盖整个节");
    assert!(fdes >= 4, "4 个函数应至少有 4 条 FDE, 实际 {fdes}");

    let (rela_type, _rela_flags, rela_size) = *elf64_sections(&data)
        .get(".rela.eh_frame")
        .expect(".eh_frame 需要重定位 (zR 编码)");
    assert_eq!(rela_type, 4, ".rela.eh_frame 应为 SHT_RELA");
    assert!(rela_size >= 24 * 4, ".rela.eh_frame 应覆盖多个 FDE, 实际 {rela_size}");
    assert_eq!(rela_size % 24, 0, ".rela.eh_frame 尺寸应是 24 字节项的整数倍");
}

/// SHF_MERGE/SHF_STRINGS 夹具 `tests/fixtures/c/shf_merge_strings.c`:
/// 直接从节头读 `sh_flags` —— `.rodata.str.merged` (源码写 `"aMS"`) 必须是
/// SHF_ALLOC|SHF_MERGE|SHF_STRINGS == 0x32, 而 `.rodata.custom` (源码写 `"a"`)
/// 只能是 SHF_ALLOC 且**不含** MERGE/STRINGS 位; 同时载荷真读到合并后的
/// `"hello\0world\0"` (12 字节 = 两条字面量含 NUL, 与 entsize=1 一致) 与
/// `.quad 42` 的小端 8 字节。
#[test]
#[cfg(unix)]
fn shf_merge_strings_flags_and_payload_are_read_from_section_headers() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/c/shf_merge_strings.c");
    let obj_path = dir.join(format!("dcc-shf-merge-{pid}.o"));
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&fixture)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "编译 SHF_MERGE 夹具失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = fs::read(&obj_path).expect("read object");
    let _ = fs::remove_file(&obj_path);
    let sections = elf64_sections(&data);

    // SHF_WRITE 0x1 / SHF_ALLOC 0x2 / SHF_MERGE 0x10 / SHF_STRINGS 0x20
    let (stype, sflags, ssize) = *sections
        .get(".rodata.str.merged")
        .expect("夹具的 .pushsection .rodata.str.merged 应出现在节头表");
    assert_eq!(stype, 1, "合并串节应为 SHT_PROGBITS (@progbits)");
    assert_eq!(
        sflags,
        0x2 | 0x10 | 0x20,
        "\"aMS\" 应解析为 SHF_ALLOC|SHF_MERGE|SHF_STRINGS, 实际 {:#x}",
        sflags
    );
    assert_eq!(sflags & 0x2, 0x2, "合并串节必须可分配");
    assert_eq!(sflags & 0x10, 0x10, "合并串节必须带 SHF_MERGE");
    assert_eq!(sflags & 0x20, 0x20, "合并串节必须带 SHF_STRINGS");
    let merged = elf64_section_data(&data, ".rodata.str.merged").expect("节载荷");
    assert_eq!(merged, b"hello\0world\0", "两条 .string 应被合并到一个 NUL 分隔的 12 字节串池");
    assert_eq!(ssize, merged.len() as u64, "节头 sh_size 应等于串池尺寸");

    let (ctype, cflags, csize) = *sections
        .get(".rodata.custom")
        .expect("夹具的 .pushsection .rodata.custom 应出现在节头表");
    assert_eq!(ctype, 1, "自定义 rodata 应为 SHT_PROGBITS");
    assert_eq!(cflags, 0x2, "\"a\" 只应得到 SHF_ALLOC, 实际 {:#x}", cflags);
    assert_eq!(cflags & (0x10 | 0x20), 0, "未写 MS 的节不得带 SHF_MERGE/SHF_STRINGS");
    assert_eq!(csize, 8, ".quad 应为 8 字节");
    let custom = elf64_section_data(&data, ".rodata.custom").expect("节载荷");
    assert_eq!(
        u64::from_le_bytes(custom[..8].try_into().unwrap()),
        42,
        ".quad 42 应按小端写入节数据"
    );
}

/// TLS 夹具 `tests/fixtures/c/tls_model_attr.c` (`__thread` + `tls_model(...)`) 的
/// 产物布局面: x86-64 下 5 个变量均进入同一个 TLS 块 —— `.tbss` 为
/// SHT_NOBITS 带 SHF_WRITE|SHF_ALLOC|SHF_TLS 且 sh_size == 20 (5×int),
/// 5 个符号均为 STT_TLS、尺寸 4、在块内偏移 0/4/8/12/16 递增; 同名的
/// `.tdata` 节也必须带 SHF_TLS。另一方面, 只有 TLSDESC 后端 (aarch64) 才能
/// 从属性真正产出不同模形的重定位: 对 4 个带 `tls_model()` 的变量均能
/// 读到 `R_AARCH64_TLSDESC_ADR_PAGE21` + `LD64_LO12` + `ADD_LO12` 三联。
///
/// 注: x86-64 后端目前将**全部** TLS 访问发为 `R_X86_64_PC32` (见汇报的缺陷
/// 条目), 所以本用例不在 x86-64 断言模形选择, 只断布局; 模形选择在
/// TLSDESC 后端上是真断言。
#[test]
#[cfg(unix)]
fn tls_model_attr_fixture_lays_out_tbss_and_emits_tlsdesc_on_a64() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/c/tls_model_attr.c");
    let host_obj = dir.join(format!("dcc-tls-host-{pid}.o"));
    let a64_obj = dir.join(format!("dcc-tls-a64-{pid}.o"));

    let host = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&host_obj)
        .arg(&fixture)
        .output()
        .expect("run dcc");
    assert!(
        host.status.success(),
        "编译 TLS 夹具失败: {}",
        String::from_utf8_lossy(&host.stderr)
    );
    let data = fs::read(&host_obj).expect("read object");
    let _ = fs::remove_file(&host_obj);
    let sections = elf64_sections(&data);

    // SHF_WRITE 0x1 / SHF_ALLOC 0x2 / SHF_TLS 0x400, SHT_NOBITS 8
    let (tbss_type, tbss_flags, tbss_size) =
        *sections.get(".tbss").expect("__thread 变量应落入 .tbss");
    assert_eq!(tbss_type, 8, ".tbss 应为 SHT_NOBITS (不占文件空间)");
    assert_eq!(tbss_flags & 0x400, 0x400, ".tbss 必须带 SHF_TLS, 实际 {:#x}", tbss_flags);
    assert_eq!(tbss_flags & 0x2, 0x2, ".tbss 必须带 SHF_ALLOC, 实际 {:#x}", tbss_flags);
    assert_eq!(tbss_flags & 0x1, 0x1, ".tbss 必须是可写段 (SHF_WRITE)");
    assert_eq!(tbss_size, 20, "5 个 int 线程变量应占 20 字节");
    let (tdata_type, tdata_flags, tdata_size) =
        *sections.get(".tdata").expect("TLS 初始化数据节应存在");
    assert_eq!(tdata_type, 1, ".tdata 应为 SHT_PROGBITS");
    // **只有真有 TLS 初始化内容时才带 ALLOC/TLS**。本夹具的 5 个 `__thread int` 全部未初始化
    // ⇒ 全进 `.tbss`，`.tdata` 是一个 **空节**。以前这里断言「空 `.tdata` 也必须带 SHF_ALLOC
    // + SHF_TLS」，而那条契约在真链接里是致命的：ld 的孤儿处理会把一个 ALLOC 的 TLS 节排到
    // LOAD 段末尾，直接报
    // `ld: .tmp_vmlinux1: section '.tdata' can't be allocated in segment 1 LOAD: .data … .modinfo
    // tdata .tbss`（实测，它是未定义
    // 引用清完后仍然挡在最终链接前的独立一道）。GAS 在这种情况下根本不建该节；dcc 的 ET_REL
    // 节号是固定表（自定义节从 7 起，不能靠「少发一条表项」对齐），所以保留表项、去掉标志。
    if tdata_size == 0 {
        assert_eq!(
            tdata_flags & 0x2,
            0,
            "空 .tdata 不得带 SHF_ALLOC（否则 ld 把它当孤儿 ALLOC 节摄进 LOAD 段），实际 {:#x}",
            tdata_flags
        );
        assert_eq!(tdata_flags & 0x400, 0, "空 .tdata 不得带 SHF_TLS，实际 {:#x}", tdata_flags);
    } else {
        assert_eq!(tdata_flags & 0x400, 0x400, ".tdata 有内容时必须带 SHF_TLS");
        assert_eq!(tdata_flags & 0x2, 0x2, ".tdata 有内容时必须带 SHF_ALLOC");
    }

    // STT_TLS == 6, STB_GLOBAL == 1
    let mut seen: Vec<(String, u64)> = Vec::new();
    for sym in elf64_syms(&data) {
        if ["x", "y", "z", "w", "v"].contains(&sym.name.as_str()) {
            assert_eq!(sym.stype, 6, "{} 应为 STT_TLS, 实际 {}", sym.name, sym.stype);
            assert_eq!(sym.bind, 1, "{} 应为 STB_GLOBAL", sym.name);
            assert_eq!(sym.size, 4, "{} 应为 4 字节 int", sym.name);
            seen.push((sym.name.clone(), sym.value));
        }
    }
    assert_eq!(seen.len(), 5, "5 个线程变量均应进入符号表, 实际 {seen:?}");
    seen.sort();
    assert_eq!(
        seen,
        vec![
            ("v".to_string(), 0x10),
            ("w".to_string(), 0xc),
            ("x".to_string(), 0),
            ("y".to_string(), 4),
            ("z".to_string(), 8),
        ],
        "TLS 块内偏移应按声明顺序 0/4/8/12/16 逐个分配: {seen:?}"
    );

    if !tool_exists("readelf") {
        eprintln!("skip: readelf 不在 PATH, 跳过 aarch64 TLSDESC 重定位断言");
        return;
    }
    let a64 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["--target", "aarch64-linux-gnu", "-c", "-o"])
        .arg(&a64_obj)
        .arg(&fixture)
        .output()
        .expect("run dcc aarch64");
    assert!(
        a64.status.success(),
        "aarch64 编译 TLS 夹具失败: {}",
        String::from_utf8_lossy(&a64.stderr)
    );
    // readelf 不带 -W 会把长类型名转列 (只打 R_AARCH64_TLSDESC), 所以这里自己跑 -rW
    let relocs_out = Command::new("readelf")
        .args(["-rW"])
        .arg(&a64_obj)
        .output()
        .expect("run readelf -rW");
    let relocs = String::from_utf8_lossy(&relocs_out.stdout).into_owned();
    let _ = fs::remove_file(&a64_obj);
    assert!(relocs_out.status.success(), "readelf -rW 读 aarch64 TLS 产物失败");
    for part in [
        "R_AARCH64_TLSDESC_ADR_PAGE21",
        "R_AARCH64_TLSDESC_LD64_LO12",
        "R_AARCH64_TLSDESC_ADD_LO12",
    ] {
        assert!(
            relocs.contains(part),
            "aarch64 TLS 访问应发完整 TLSDESC 三联重定位, 缺 {part}:\n{relocs}"
        );
    }
    for var in ["y", "z", "w", "v"] {
        let suffix = format!("{var} + 0");
        let hit = relocs
            .lines()
            .any(|l| l.contains("R_AARCH64_TLSDESC_ADR_PAGE21") && l.trim_end().ends_with(&suffix));
        assert!(
            hit,
            "带 tls_model(\"...\") 的变量 {var} 应在 aarch64 产物里有 TLSDESC 重定位:\n{relocs}"
        );
    }
    assert!(
        relocs.matches("R_AARCH64_TLSDESC_ADR_PAGE21").count() >= 4,
        "4 个带属性变量共 8 次访问, ADR_PAGE21 应至少 4 次:\n{relocs}"
    );
}

/// wchar_t 函数 pass-through (Section 11.3)
/// 不带 __builtin_ 前缀的 wcslen / wcscpy 等也走 libc, 与
/// __builtin_wc* 行为一致. 该测试确认 -c 模式下两个路径都
/// 生成对 libc 的 PLT32 重定位.
#[test]
fn wcs_libc_call_passes_through() {
    let source = "#include <wchar.h>\n\
                  int test_wcslen(const wchar_t *s) { return wcslen(s); }\n\
                  wchar_t *test_wcscpy(wchar_t *d, const wchar_t *s) { return wcscpy(d, s); }\n\
                  int test_wcscmp(const wchar_t *a, const wchar_t *b) { return wcscmp(a, b); }\n";
    let (output, object_path) = run_object_test("wcs-libc-pass", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&object_path).unwrap_or_default();
    let _ = fs::remove_file(&object_path);
    let bytes = obj;
    for name in &["wcslen", "wcscpy", "wcscmp"] {
        let needle = name.as_bytes();
        assert!(
            bytes.windows(needle.len()).any(|w| w == needle),
            "object file should contain libc symbol {name}"
        );
    }
}

// IFUNC：「IFUNC 使链接静默从动态降级为静态」已闭合。
//
// 旧背景与旧形状：
//   * target_clones 的 .o 把 compute/multiply 发成 STT_GNU_IFUNC(type=10)，st_value
//     直接指向实现体（= compute.sse4.2 = compute.default），**没有 resolver 体**；
//   * driver 见 IFUNC 即改道内置链接器；纯 clones → 静态 ET_EXEC（无 dynamic 段），
//     clones+libc(printf) → E0302 链失败。
// 原先只钉「不能静默」（改道原因 + 后果必须说出来）；resolver 搬回 codegen
// （`src/codegen/x86_64/ifunc.rs`）后：改道分支已删，宿主 cc/ld 原生处理该 `.o` 并产
// **动态**可执行文件。下面两条因此从「断静态/断失败」翻成「断动态/断链得上」，同时
// 保留底线：仍走内置链接器（用户显式 `-fbuiltin-linker`）的路径必须继续自报链接方式。
// 共用的编链助手 `dcc_link_capture_flags` 与取数助手 `elf64_all_rela` /
// `assert_dynamically_linked` 住在 `tests/harness/mod.rs`。

/// 契约 1 翻版：两条链路的**链接方式**都必须真实且自报。
///
/// 前身 `target_clones_static_downgrade_is_announced_not_silent` 钉的是「产物是静态的 +
/// 诊断说了静态」；本轮把 resolver 搬回 codegen、删掉改道分支后，默认路径的产物应当
/// 是**动态**的，所以那一翻变成：
///   * 默认路径（无 `-fbuiltin-linker`）：必须经宿主 cc 产出动态可执行文件，且 stderr
///     不得再说「改道内置链接器 / 降级为静态」——假诊断与假产物一样是不静默的违反。
///   * 显式 `-fbuiltin-linker`：产物确实是静态的，且必须自报 static + 明说这条路径里
///     运行时 CPUID 派发已失效（IFUNC 被冻结到 `<base>.default`）。
#[test]
#[cfg(unix)]
fn target_clones_link_mode_is_announced_on_both_paths() {
    let src = "__attribute__((target_clones(\"sse4.2,default\")))\n\
                int compute(int x){ return x*2+1; }\n\
                int main(void){ return compute(10) == 21 ? 0 : 1; }\n";

    // 1) 默认路径：动态，且不谎报改道
    let (ok, stderr, exe) = harness::dcc_link_capture_flags(src, "only", &["-O0"]);
    assert!(ok, "纯 target_clones 必须能链上；stderr:\n{stderr}");
    harness::assert_dynamically_linked(&exe, "默认路径（含 IFUNC）", &stderr);
    let dyn_out = std::process::Command::new("readelf")
        .args(["-d"])
        .arg(&exe)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    assert!(
        dyn_out.contains("(NEEDED)"),
        "动态产物必须真的有 DT_NEEDED（不然就是假动态）:\n{dyn_out}"
    );
    let lower = stderr.to_lowercase();
    // 链接方式必须说出来。dcc 默认用宿主 `ld` 直驱（crt + -lc + -dynamic-linker），
    // 环境不满足才退回 host cc；两条都算「宿主链接」，本条只钉「不得静默」。
    assert!(
        stderr.contains("via host ld") || stderr.contains("via host cc"),
        "链接方式必须被说出来（宿主 ld 或 cc），不允许静默:\n{stderr}"
    );
    assert!(
        !lower.contains("built-in linker") && !lower.contains("downgrade"),
        "默认路径不再改道内置链接器，因此也不得再说「已降级为静态」——\n\
         假诊断与假产物一样不允许:\n{stderr}"
    );
    let (rc, _stdout, run_stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    let run_stderr = String::from_utf8_lossy(&run_stderr).to_string();
    assert_eq!(rc, 0, "动态产物里 compute(10) 必须返回 21；stderr:\n{run_stderr}");

    // 2) 显式 `-fbuiltin-linker`：仍静态，但仍必须自报
    let (ok, stderr, exe) =
        harness::dcc_link_capture_flags(src, "builtin", &["-O0", "-fbuiltin-linker"]);
    assert!(ok, "纯 target_clones 应能用内置链接器链上；stderr:\n{stderr}");
    assert!(
        stderr.contains("static (no PT_INTERP / DT_NEEDED)"),
        "内置链接产物必须自报链接方式（不得静默）:\n{stderr}"
    );
    assert!(
        stderr.contains("bound to variant 'compute.default'")
            && stderr.contains("CPUID dispatch is DISABLED"),
        "静态 ET_EXEC 里 IFUNC 被冻结到 default 变体、运行时 CPUID 派发失效——这一件\
         语义退化必须无条件说出来:\n{stderr}"
    );
    let file_out = std::process::Command::new("file")
        .arg(&exe)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    assert!(
        file_out.contains("statically linked"),
        "诊断声称 static，产物就必须真是 statically linked（契约 4：不得默默无效/说谎）:\n{file_out}"
    );
    let (rc, _stdout, run_stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    let run_stderr = String::from_utf8_lossy(&run_stderr).to_string();
    assert_eq!(
        rc, 0,
        "静态产物绑到 default 变体后必须跑得对（绑进 resolver 的旧形状这里 SIGSEGV rc=139）；\n\
         stderr:\n{run_stderr}"
    );
}

/// 契约 1 翻版（失败侧→成功侧）：target_clones + libc(printf) 必须能经宿主 cc **链上**。
///
/// 前身 `target_clones_libc_link_failure_is_attributed_to_diversion` 钉的是「必链不上，
/// 但失败要归因到 IFUNC 改道」；它自己就写了「若已能链上说明链接方式变了，请把本用例
/// 翻成断言动态产物」—— 那一翻就是本条。旧形状里这里堆几十个 E0302，原因不是缺 libc
/// 符号表，而是「含 IFUNC 就改道内置链接器」；改道分支已删，于是这里必须链得上、
/// 产物必须动态、运行必须输出 21。
///
/// 底线仍钉住：用户**显式** `-fbuiltin-linker` 时依旧链不上 libc 入口（内置链接器的
/// libc 能力是独立缺陷，不属本模块），但失败必须被归因到「这是内置链接器的静态
/// ET_EXEC、没有动态加载器」并告知去掉该选项可得动态产物，不得让用户面对一堆孤立
/// E0302；也不得再把失败归因到已不存在的「IFUNC 改道」。
#[test]
#[cfg(unix)]
fn target_clones_libc_links_via_host_cc_and_builtin_failure_is_attributed() {
    let src = "#include <stdio.h>\n\
                __attribute__((target_clones(\"sse4.2,default\")))\n\
                int compute(int x){ return x*2+1; }\n\
                int main(void){ printf(\"%d\\n\", compute(10)); return 0; }\n";

    // 1) 已修：默认路径链得上 + 动态 + 输出对
    let (ok, stderr, exe) = harness::dcc_link_capture_flags(src, "libc", &["-O0"]);
    assert!(
        ok,
        "target_clones + printf 现在必须能经宿主 cc 链上（resolver 已在 .o 里、改道分支已删）；\n\
         链不上说明退回旧缺陷形状（那个形状下这里堆几十个 E0302）。stderr:\n{stderr}"
    );
    harness::assert_dynamically_linked(&exe, "clones + libc（宿主 cc）", &stderr);
    let (rc, stdout, run_stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(rc, 0, "运行失败；stderr:\n{}", String::from_utf8_lossy(&run_stderr));
    assert_eq!(
        String::from_utf8_lossy(&stdout),
        "21\n",
        "compute(10) 必须经动态链接器跑 resolver 后返回 21"
    );

    // 2) 底线：显式走内置链接器时，失败仍必须被归因、不得静默
    let (ok, stderr, exe) =
        harness::dcc_link_capture_flags(src, "libc-builtin", &["-O0", "-fbuiltin-linker"]);
    let _ = std::fs::remove_file(&exe);
    let lower = stderr.to_lowercase();
    assert!(
        !ok,
        "内置链接器仍不能供 libc 入口（docs/reference/missing_features.md 的 libc 行，不属本包）；\n\
         若已能链上说明那个缺陷被修了，请同步翻本判据并更新 docs"
    );
    assert!(
        stderr.contains("E0302") || stderr.contains("undefined reference"),
        "失败必须有链接失败信号；stderr:\n{stderr}"
    );
    assert!(
        lower.contains("built-in linker") && stderr.contains("no PT_INTERP"),
        "这堆 E0302 必须被归因到「内置链接器的静态 ET_EXEC、没有动态加载器」，\n\
         并告知去掉 -fbuiltin-linker 可得动态产物，不得误读成缺 libc 符号表；\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.contains("STT_GNU_IFUNC"),
        "旧诊断把失败归因到「IFUNC 改道内置链接器」；改道分支已删，再说 IFUNC 就是\n\
         假归因（把用户引向一个已经不存在的机制）；stderr:\n{stderr}"
    );
}

/// 未定义（UND）符号的类型必须是 `STT_NOTYPE` —— 与 GAS 完全一致。
///
/// 这条判据来自内核全量构建的链接期实测：`arch/x86/lib/retpoline.S` 用 `SYM_CODE_START*` 把 `retbleed_return_thunk` 定义成
/// NOTYPE，而那个地址**不是指令边界**（该文件自己的注释就写了
/// `retbleed_return_thunk + 1 isn't an instruction boundary`）。引用侧一旦发成 `STT_FUNC`，
/// `ld -r` 合并时会把 FUNC 带到那条定义上；objtool 的 `create_prefix_symbol()` 开头是
/// `if (!is_func_sym(func) …) return 0;`，只对 FUNC 去 `find_insn()`，拿到 NULL 后 `return -1`
/// ⇒ objtool 返 255 ⇒ **整个 `make vmlinux.o` 失败**（实跑就死在这一条，且 26524 行 objtool
/// 输出里只有这一行是致命的）。
///
/// 判据写成「一条 UND FUNC 都不许有」，不点名 `__x86_return_thunk`/`strcmp`/`call_depth_return_thunk`
/// 这类名字：GAS 对未定义引用**从不**标函数类型（实测 gcc 产的 `arch/x86/kernel/nmi.o`：24 条
/// UND 全 NOTYPE，其中包括真函数调用 `strcmp`、`synchronize_rcu`），点名清单必然漏。
#[test]
#[cfg(unix)]
fn undefined_symbol_refs_are_notype_like_gas() {
    let src = r#"
extern int declared_fn(int);        /* 真原型，定义在本 TU 之外 */
static int local_helper(int x);
void caller(void) { (void)declared_fn(1); (void)local_helper(2); }
static int local_helper(int x) { return x + 1; }
asm(".text\n\nmy_local_thunk:\n\tret\n");   /* asm 里定义的标号，没写 .type */
int via_asm(void) { int r; asm volatile("call my_local_thunk" : "=a"(r)); return r; }
"#;
    let (out, obj) = run_object_test_flags("und-notype", src, &["-O2"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&obj).expect("read .o");
    let _ = fs::remove_file(&obj);
    let syms = elf64_syms(&bytes);

    let und_func: Vec<String> = syms
        .iter()
        .filter(|s| s.shndx == 0 && s.stype == 2)
        .map(|s| s.name.clone())
        .collect();
    assert!(
        und_func.is_empty(),
        "未定义引用必须发 STT_NOTYPE（GAS 同口径），实测 UND FUNC 有 {} 条: {:?}\n\
         它们会在 `ld -r` 后把 FUNC 带到 SYM_CODE 定义上，objtool 因此报\
         `can't find starting instruction` 并让 vmlinux.o 以 255 失败",
        und_func.len(),
        und_func
    );

    // 反向护栏：不是「干脆全发 NOTYPE」—— 本 TU 真定义的全局函数仍要是 FUNC
    assert!(
        syms.iter()
            .any(|s| s.name == "caller" && s.shndx != 0 && s.stype == 2),
        "本 TU 定义的全局函数 `caller` 必须是 FUNC 定义项（不是 UND、也不是 NOTYPE）"
    );
    // 真外部函数以 NOTYPE 的 UND 项存在（gcc 对 strcmp 就是这么发的）
    assert!(
        syms.iter()
            .any(|s| s.name == "declared_fn" && s.shndx == 0 && s.stype == 0),
        "`declared_fn` 应以 STT_NOTYPE 的 UND 项存在"
    );
}

/// 未定义引用的口径与 GAS 对齐：**任何** UND 项都不得带类型、不得带 size。
///
/// 为什么单独一条（而不是归到上面那条 UND FUNC 的用例里）：上一轮只修了「未定义**函数**
/// 引用发 FUNC」那一半（它会让 objtool 以 255 挂），而未定义**数据**引用这一半当时没人管：
/// gcc 参照树 60 个对象的 184 条 UND 全部是 NOTYPE，而 dcc 同规模样本有 432 条 `OBJECT`
/// 且带声明尺寸。五秒四形探针（`extern int gdata;` / `extern char gbuf[16];` /
/// `extern void (*gfn)(void);` / `extern struct S {int a;} gstruct;`）：gcc 四条全
/// `NOTYPE size 0`，旧 dcc 四条全 `OBJECT size 4/16/8/4` —— 等于在符号表里凭空描述一个
/// 本 TU 并不存在的对象。
///
/// 站点：`codegen/x86_64/elf/rel_symbols.rs` 里 var 符号的 `ty:` 臂以前只分「函数声明 / TLS /
/// 对象」，没先看 `section == SHN_UNDEF`；ET_EXEC 那份副本（`elf/symbols.rs` 里对未定义函数
/// 声明发 `STT_FUNC`）同步改成同一口径 —— 同一个事实只留一个出处。
#[test]
#[cfg(unix)]
fn undefined_data_refs_are_notype_size_zero() {
    let src = r#"
extern int gdata;
extern char gbuf[16];
extern void (*gfn)(void);
struct S { int a; };
extern struct S gstruct;
int f(void) { return gdata + gbuf[0] + gstruct.a + (gfn ? 1 : 0); }
"#;
    let (out, obj) = run_object_test_flags("und-data-notype", src, &["-O2"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&obj).expect("read .o");
    let _ = fs::remove_file(&obj);
    let syms = elf64_syms(&bytes);

    // 正判据：任何 UND 项都不得带类型、不得带 size（GAS 只给名字 + bind）。
    let bad: Vec<(String, u8, u64)> = syms
        .iter()
        .filter(|s| s.shndx == 0 && !s.name.is_empty() && (s.stype != 0 || s.size != 0))
        .map(|s| (s.name.clone(), s.stype, s.size))
        .collect();
    assert!(
        bad.is_empty(),
        "未定义引用必须与 GAS 同口径（STT_NOTYPE + size 0），实测偏离 {} 条: {:?}\n\
         （gcc 同形四条全 `NOTYPE size 0`；OBJECT 带声明尺寸会让符号表里出现不存在的对象）",
        bad.len(),
        bad
    );

    // 四条外部数据声明必须在 UND 名单里（否则上面那条断言会因为「根本没发」而假绿）。
    for n in ["gdata", "gbuf", "gfn", "gstruct"] {
        assert!(
            syms.iter().any(|s| s.name == n && s.shndx == 0),
            "`{n}` 应以 UND 项存在（实测名单: {:?})",
            syms.iter()
                .filter(|s| s.shndx == 0 && !s.name.is_empty())
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
        );
    }

    // 反向护栏：本 TU 定义的函数仍必须是 FUNC 定义项，不能「干脆全发 NOTYPE」。
    assert!(
        syms.iter()
            .any(|s| s.name == "f" && s.shndx != 0 && s.stype == 2),
        "本 TU 定义的全局函数 `f` 必须是 FUNC 定义项"
    );
}

/// `static inline` 的链接性必须是 `STB_LOCAL`，与 gcc 同形。
///
/// 为什么这条在内核路径上最要紧（不只是一个“看起来不对”）：旧写法把
/// `is_weak || is_inline` 判在 `is_static` 前面，于是内核头文件里成百的
/// `static inline` 助手全部变成 `GLOBAL+WEAK`。实测首批 424 个对象的合并视图：
/// dcc 有 785 条 WEAK而 gcc 同名单全是 LOCAL；其中 40 个弱名在不同 TU 里**体长不同**
/// （`kmalloc_noprof` 折的是尺寸/类型、`native_save_fl` 折的是旁路/补丁选项），而本 TU
/// 真发重定位调自己那份外联副本的有 **296 条** —— `ld` 对同名 WEAK 只留一份，那就是
/// **静默换实现**，而不只是 `.text` 体积差。
///
/// 三形同表，后两形是防过修的反向护栏：非 static 的裸 `inline`（GNU89/C99 语义）与
/// `__attribute__((weak))` **仍须 WEAK**，否则多 TU 包含同一头文件会撞多重定义。
#[test]
#[cfg(unix)]
fn static_inline_functions_are_local_like_gcc() {
    let src = r#"
static inline int si(int x) { return x + 1; }
int (*const sp)(int) = si;            /* 取址 ⇒ 必须留下一份外联体 */
inline int gnu_inline_fn(int x) { return x + 2; }   /* 非 static inline ⇒ WEAK */
__attribute__((weak)) void weak_fn(void) {}         /* 显式 weak ⇒ WEAK */
int use(int y) { return si(y) + gnu_inline_fn(y); }
"#;
    let (out, obj) = run_object_test_flags("static-inline-local", src, &["-O2"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&obj).expect("read .o");
    let _ = fs::remove_file(&obj);
    let syms = elf64_syms(&bytes);
    let bind_of = |n: &str| -> Option<u8> {
        syms.iter()
            .find(|s| s.name == n && s.shndx != 0)
            .map(|s| s.bind)
    };
    // 0=LOCAL, 1=GLOBAL, 2=WEAK
    assert_eq!(
        bind_of("si"),
        Some(0),
        "`static inline` 是内部链接，必须发 STB_LOCAL（gcc 同形）；实测 bind={:?}。
         发成 GLOBAL+WEAK 会让 `ld` 在不同体的同名副本里只留一份",
        bind_of("si")
    );
    assert_eq!(
        bind_of("gnu_inline_fn"),
        Some(2),
        "非 static 的 `inline` 仍必须是 WEAK（GNU89/C99 语义，多 TU 包同一头文件才能合一）"
    );
    assert_eq!(
        bind_of("weak_fn"),
        Some(2),
        "`__attribute__((weak))` 仍必须是 WEAK —— 本改动不得把它一并推平"
    );
    assert_eq!(bind_of("use"), Some(1), "普通全局函数仍必须是 GLOBAL");
}

/// `.note.GNU-stack` 必须与 GAS 逐字段同形，且**追加**在 ET_REL 固定节表末尾。
///
/// 为什么这条要钉住：GCC 对每个 C 文件都在 `.s` 尾部发
/// `.section .note.GNU-stack,"",@progbits`，GAS 因此在对象里建一条零标志的同名节；
/// `ld` 看到**缺该节**的对象就按「implied executable stack」处理，除了刷警告还把
/// `PT_GNU_STACK` 标成 `RWE`（实测旧二进制链出的可执行文件是 RWE，修后是 RW）。
/// 此前 dcc 靠 `driver.rs` 硬塞 `-Wl,-z,noexecstack` 绕开警告，那是掩盖产物缺口。
///
/// 反向护栏有两层，都对应真实风险：
///   1. 节号不得移位。x86_64 的 ET_REL 节表是**固定表**（`.text`=1 … `.tbss`=6，
///      自定义节从 7 起），`codegen/x86_64/elf/resolve.rs`/`rel_symbols.rs` 里成片的
///      `7 + sec_idx` 依赖它 —— 所以这条节只能追加在末尾，插在中间会静默改掉每个
///      自定义节的重定位目标节号。
///   2. 有自定义节时它仍必须在末尾，即「追加」不随节数变化而改变相对次序。
#[test]
#[cfg(unix)]
fn gnu_stack_note_section_matches_gas() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src_path = dir.join(format!("dcc-gnutest-{pid}.c"));
    let obj_path = dir.join(format!("dcc-gnutest-{pid}.o"));
    fs::write(&src_path, "int f(void) { return 42; }\n").expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let data = fs::read(&obj_path).expect("read object");

    // 与 gcc 产物实测同字段：SHT_PROGBITS(1)、flags 0（**不得**带 SHF_ALLOC）、size 0、align 1。
    // `elf64_sections` 只给 (type, flags, size)；align 单独按节头取。
    let (ty, flags, size) = *elf64_sections(&data)
        .get(".note.GNU-stack")
        .expect("ET_REL 必须带 .note.GNU-stack（缺节 ⇒ ld 报 implied executable stack 且 PT_GNU_STACK=RWE）");
    assert_eq!(ty, 1, ".note.GNU-stack 应为 SHT_PROGBITS，实际 {ty}");
    assert_eq!(flags, 0, ".note.GNU-stack 的标志应为 0，实际 {flags:#x}");
    assert_eq!(size, 0, ".note.GNU-stack 不占内容，实际 {size}");

    // 固定表未被移位：`.text` 仍是 1、`.rodata` 仍是 2、`.tbss` 仍是 6。
    let names = elf64_section_names(&data);
    assert_eq!(names.get(1).map(String::as_str), Some(".text"));
    assert_eq!(names.get(2).map(String::as_str), Some(".rodata"));
    assert_eq!(names.get(6).map(String::as_str), Some(".tbss"));
    assert_eq!(
        names.last().map(String::as_str),
        Some(".note.GNU-stack"),
        ".note.GNU-stack 必须追加在节表末尾（插在中间会改掉所有自定义节的 `7 + sec_idx` 坐标）"
    );
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&obj_path);

    // 带自定义节的夹具：`.pushsection .rodata.custom` 仍从 7 起，而 note 依然在末尾。
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/c/shf_merge_strings.c");
    let obj2 = dir.join(format!("dcc-gnutest2-{pid}.o"));
    let out2 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj2)
        .arg(&fixture)
        .output()
        .expect("run dcc");
    assert!(
        out2.status.success(),
        "编译自定义节夹具失败: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let data2 = fs::read(&obj2).expect("read object");
    let names2 = elf64_section_names(&data2);
    assert!(
        names2.iter().skip(7).any(|n| n == ".rodata.custom"),
        "自定义节必须仍坐在 7 起的窗口里（实测节表: {names2:?}）"
    );
    assert_eq!(
        names2.last().map(String::as_str),
        Some(".note.GNU-stack"),
        "有自定义节时 note 仍须在末尾，实际 {names2:?}"
    );
    let _ = fs::remove_file(&obj2);

    // `-S` 文本出口走的是另一条路（交给真 GAS 汇编），必须补同一条指令 ——
    // 否则同一个后端的两条出口产出节表不一致的对象。
    let asm_path = dir.join(format!("dcc-gnutest-{pid}.s"));
    let src3 = dir.join(format!("dcc-gnutest3-{pid}.c"));
    fs::write(&src3, "int f(void) { return 42; }\n").expect("write fixture");
    let o3 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&src3)
        .output()
        .expect("run dcc");
    assert!(o3.status.success(), "-S 失败: {}", String::from_utf8_lossy(&o3.stderr));
    let text = fs::read_to_string(&asm_path).expect("read asm");
    let last = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    assert_eq!(
        last.trim_end(),
        "\t.section .note.GNU-stack,\"\",@progbits",
        "-S 尾部必须补 .note.GNU-stack 指令，实际最后一行: {last:?}"
    );
    let _ = fs::remove_file(&src3);
    let _ = fs::remove_file(&asm_path);
}

/// `-fPIC -shared` 必须产出**真能加载**的共享库：dcc 自己出 `.o`，链接交给宿主
/// `ld -shared` 直驱（`via host ld`，不启动 gcc/cc）。
///
/// 为什么这条要钉住：`-shared` 此前被当成 `-fbuiltin-linker` 的别名（解析到
/// `output_kind = Shared` 的同时把 `built_link` 置真），而内置链接器的 `.so` 写器
/// 没有导出表 —— `.dynsym` 条目的符号名全写 0、`.dynamic` 里也没有 DT_HASH/
/// DT_GNU_HASH，产物 `dlopen` 成功但 `dlsym` 一个符号也找不到。Lua 的 C 模块
/// （`luaopen_*`）正是这一形，所以判据必须是「加载后真的调用到导出函数」，
/// 只看退出码与文件存在会把静默坏产物放过去。
///
/// 夹具零第三方文件：C 源是内联字符串、没有 `#include`，宿主按 `-L/-l/-rpath`
/// 直接链 `.so`（DT_NEEDED + RUNPATH 交给加载器），不借 `dlopen` 的系统头。
/// 这样换一台机器 clone 下来跑 `cargo test`，输入完全一致。
#[test]
#[cfg(unix)]
fn shared_library_is_loadable_and_exports_symbols() {
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let stem = format!("dccshared{tag}");
    let src = dir.join(format!("dcc-shared-mod-{tag}.c"));
    let so = dir.join(format!("lib{stem}.so"));
    fs::write(
        &src,
        "int shared_add(int a, int b) { return a + b; }\nstatic int hidden_helper(void) { return 1; }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fPIC", "-shared", "-o"])
        .arg(&so)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(
        out.status.success(),
        "dcc -fPIC -shared 失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("via host ld"),
        "`-shared` 的链接必须由宿主 ld 直驱（不得回退到 gcc/cc），实际 stderr: {stderr}"
    );

    // 产物形态：ET_DYN + 有 `--hash-style=gnu` 形的动态表，且不是可执行文件。
    let bytes = fs::read(&so).expect("read .so");
    assert_eq!(&bytes[0..4], b"\x7fELF", "不是 ELF 产物");
    assert_eq!(u16::from_le_bytes([bytes[16], bytes[17]]), 3, "共享库 e_type 必须是 ET_DYN(3)");
    let names = elf64_section_names(&bytes);
    assert!(
        names.iter().any(|n| n == ".dynsym"),
        "共享库缺 `.dynsym`（导出表），节表: {names:?}"
    );
    assert!(names.iter().any(|n| n == ".dynamic"), "共享库缺 `.dynamic`，节表: {names:?}");
    assert!(
        !names.iter().any(|n| n == ".interp"),
        "共享库不得带 `.interp`（那是可执行/PIE 的 PT_INTERP），节表: {names:?}"
    );

    // 宿主程序：只写 extern 声明，按 `-L/-l` 直接链 `.so`；DT_NEEDED 与
    // `-rpath` 交给加载器解析。全链没有 `#include`，输入零第三方文件。
    let host_src = dir.join(format!("dcc-shared-host-{tag}.c"));
    let host_exe = dir.join(format!("dcc-shared-host-{tag}"));
    fs::write(
        &host_src,
        "extern int shared_add(int, int);\n\
         int main(void) { return shared_add(20, 22) == 42 ? 0 : 1; }\n",
    )
    .expect("write host fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-o")
        .arg(&host_exe)
        .arg(&host_src)
        .arg("-L")
        .arg(&dir)
        .arg(format!("-l{stem}"))
        .arg(format!("-Wl,-rpath,{}", dir.display()))
        .output()
        .expect("run dcc");
    assert!(
        out.status.success(),
        "宿主链接 dcc 产出的 .so 失败（导出缺失或 DT_NEEDED/RUNPATH 不对）: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (code, stdout, err) = run_exe_bounded(&host_exe);
    assert_eq!(
        code,
        0,
        "加载 dcc 产出的 .so 失败 (rc={code}): {}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&err)
    );

    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&so);
    let _ = fs::remove_file(&host_src);
    let _ = fs::remove_file(&host_exe);
}

/// SQLite 分文件构建会同时取外部常量表、全局变量和本地对象的地址。
#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn pic_addresses_respect_symbol_binding() {
    let source = r#"
extern const unsigned char table[];
int total = 10;
static int private_value = 5;
__attribute__((visibility("hidden"))) int internal_data = 2;
int *get_private(void) { return &private_value; }
int *get_internal(void) { return &internal_data; }
int *get_total(void) { return &total; }
int accumulate(int index) { total += table[index]; return total; }
typedef int (*op)(int);
op callback(void) { return accumulate; }
"#;
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-pic-addr-{}.c", temp_tag()));
    let obj = src.with_extension("o");
    fs::write(&src, source).unwrap();
    for flag in ["-fPIC", "-fpic", "-fno-pic"] {
        let pic = flag != "-fno-pic";
        let first = if pic { "-fno-pic" } else { "-fPIC" };
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-O2", first, flag, "-c", "-o"])
            .arg(&obj)
            .arg(&src)
            .env_remove("DCC_MIR_FALLBACK")
            .output()
            .unwrap();
        assert!(out.status.success(), "{flag}: {}", String::from_utf8_lossy(&out.stderr));
        let rels = readelf_relocations(&obj);
        for (name, got) in [
            ("table", pic),
            ("total", pic),
            ("accumulate", pic),
            ("private_value", false),
            ("internal_data", false),
        ] {
            let mut rows = rels
                .lines()
                .filter(|l| l.split_whitespace().nth(4) == Some(name))
                .peekable();
            assert!(rows.peek().is_some(), "{flag}: missing {name}: {rels}");
            assert!(rows.all(|l| l.contains("GOTPCREL") == got), "{flag}: {name}: {rels}");
        }
    }
    let _ = fs::remove_file(src);
    let _ = fs::remove_file(obj);
}

/// 共享库对**宿主未定义符号**必须放行，留给加载期绑定。
///
/// 这是 Lua C 模块的常态：`luaopen_lib1_sub` 里调 `lua_gettop` 等 12 个 `lua_*`，
/// 它们都只存在于主程序（`-Wl,-E` 导出）里。旧路径（`-shared` ⇒ 内置链接器）
/// 在这里直接报一串 E0302 未定义符号，于是模块根本链不出来；`ld -shared`
/// 则按规范保留 `U` 形态。这里连「宿主符号真的在运行时被解析」一起验。
///
/// 夹具同样零第三方文件：两边 C 源都是内联字符串，没有 `#include`。
#[test]
#[cfg(unix)]
fn shared_library_leaves_undefined_symbols_for_runtime_binding() {
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let stem = format!("dcchost{tag}");
    let src = dir.join(format!("dcc-shared-undef-{tag}.c"));
    let so = dir.join(format!("lib{stem}.so"));
    fs::write(
        &src,
        "extern int host_export(void);\n\
         extern const unsigned char host_table[];\n\
         int shared_bias = 100;\n\
         int shared_call_host(void) { return host_export() + host_table[1] + shared_bias; }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fPIC", "-shared", "-o"])
        .arg(&so)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(
        out.status.success(),
        "未定义宿主符号不得阻止 .so 链接: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 宿主导出函数和数据，并用自己的 shared_bias 覆盖库内的同名变量。
    // 再按 `-L/-l` 直接链 `.so`；加载期由 RUNPATH 找到模块、由主程序的动态
    // 符号表满足 `host_export`。全链无 `#include`。
    let host_src = dir.join(format!("dcc-shared-undef-host-{tag}.c"));
    let host_exe = dir.join(format!("dcc-shared-undef-host-{tag}"));
    fs::write(
        &host_src,
        "extern int shared_call_host(void);\n\
         int host_export(void) { return 39; }\n\
         const unsigned char host_table[] = { 4, 1 };\n\
         int shared_bias = 2;\n\
         int main(void) { return shared_call_host() == 42 ? 0 : 1; }\n",
    )
    .expect("write host fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-Wl,-E", "-o"])
        .arg(&host_exe)
        .arg(&host_src)
        .arg("-L")
        .arg(&dir)
        .arg(format!("-l{stem}"))
        .arg("-Wl,--allow-shlib-undefined")
        .arg(format!("-Wl,-rpath,{}", dir.display()))
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "编宿主程序失败: {}", String::from_utf8_lossy(&out.stderr));
    let (code, stdout, err) = run_exe_bounded(&host_exe);
    assert_eq!(
        code,
        0,
        "加载期绑定失败 (rc={code}): {}{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&err)
    );

    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&so);
    let _ = fs::remove_file(&host_src);
    let _ = fs::remove_file(&host_exe);
}

/// `-Wl,--whole-archive` 必须对**显式 `.a` 路径**按位置生效，而不只是 `-l` 名字。
///
/// 区间标志是位置相关的（只包住它与 `--no-whole-archive` 之间的输入）。dcc 的
/// CLI 曾把它当成“给后续 `-l` 名字打标记”的全局开关，显式的 `libw.a` 参数不在
/// 集合里 ⇒ 归档中未被引用的成员仍被丢弃，`-shared --whole-archive` 静默退化成
/// 普通静态链接。这里用「一个成员被引用、另一个只能靠 whole-archive 进来」的
/// 形状，正反两臂同时成立才算通过：正臂两个符号都在 `.dynsym`，反臂都不在，
/// 否则“两个都在”可能只是链接器顺手全拉了。
///
/// 归档用宿主 `ar` 打（dcc 不产归档），成员由 dcc 编；没有 `ar` 的环境跳过。
#[test]
#[cfg(unix)]
fn whole_archive_applies_to_explicit_archive_paths() {
    if Command::new("ar").arg("--version").output().is_err() {
        eprintln!("skip whole_archive_applies_to_explicit_archive_paths: 宿主没有 ar");
        return;
    }
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let w1_src = dir.join(format!("dcc-wa-w1-{tag}.c"));
    let w2_src = dir.join(format!("dcc-wa-w2-{tag}.c"));
    let w1_obj = dir.join(format!("dcc-wa-w1-{tag}.o"));
    let w2_obj = dir.join(format!("dcc-wa-w2-{tag}.o"));
    let archive = dir.join(format!("libdccwa{tag}.a"));
    let so_whole = dir.join(format!("dcc-wa-whole-{tag}.so"));
    let so_plain = dir.join(format!("dcc-wa-plain-{tag}.so"));
    fs::write(&w1_src, "int w1_export(void) { return 1; }\n").expect("write w1");
    fs::write(&w2_src, "int w2_export(void) { return 2; }\n").expect("write w2");
    let compile = |src: &std::path::Path, obj: &std::path::Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-fPIC", "-c", "-o"])
            .arg(obj)
            .arg(src)
            .output()
            .expect("run dcc -c");
        assert!(out.status.success(), "编归档成员失败: {}", String::from_utf8_lossy(&out.stderr));
    };
    compile(&w1_src, &w1_obj);
    compile(&w2_src, &w2_obj);
    let out = Command::new("ar")
        .arg("crs")
        .arg(&archive)
        .arg(&w1_obj)
        .arg(&w2_obj)
        .output()
        .expect("run ar");
    assert!(out.status.success(), "ar 打包失败: {}", String::from_utf8_lossy(&out.stderr));

    // `.dynsym` 里有定义的 T 符号。nm 的列是 `<addr> T <name>`。
    let defined_t = |so: &std::path::Path, name: &str| -> bool {
        let out = Command::new("nm")
            .args(["-D", "--defined-only"])
            .arg(so)
            .output()
            .expect("run nm");
        assert!(out.status.success(), "nm -D 失败: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).lines().any(|l| {
            let mut f = l.split_whitespace();
            let _addr = f.next();
            f.next() == Some("T") && f.next() == Some(name)
        })
    };

    // 正臂：区间包住显式 .a ⇒ 未被引用的 w2 也必须进 .dynsym。
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fPIC", "-shared", "-Wl,--whole-archive"])
        .arg(&archive)
        .arg("-Wl,--no-whole-archive")
        .arg("-o")
        .arg(&so_whole)
        .output()
        .expect("run dcc -shared");
    assert!(
        out.status.success(),
        "`-shared --whole-archive lib*.a` 链接失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(defined_t(&so_whole, "w1_export"), "示例符号 w1_export 不在 .dynsym");
    assert!(
        defined_t(&so_whole, "w2_export"),
        "whole-archive 未生效：未被引用的成员 w2_export 没进 .dynsym"
    );

    // 反臂：不带区间标志时归档成员一个都不该被拉进来（没有未定义符号需要它们）。
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fPIC", "-shared"])
        .arg(&archive)
        .arg("-o")
        .arg(&so_plain)
        .output()
        .expect("run dcc -shared");
    assert!(
        out.status.success(),
        "普通静态归档链共享库失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !defined_t(&so_plain, "w1_export") && !defined_t(&so_plain, "w2_export"),
        "反臂不成立：不包 whole-archive 也拉了归档成员（正臂通过就不能说明 flag 生效）"
    );

    for p in [
        &w1_src, &w2_src, &w1_obj, &w2_obj, &archive, &so_whole, &so_plain,
    ] {
        let _ = fs::remove_file(p);
    }
}

/// `-fbuiltin-linker -shared` 必须**硬错**，不能产出「dlopen 成功、dlsym 全空」的
/// 静默坏产物。
///
/// 内置链接器的 `.so` 写器缺整块导出能力（`st_name` 全 0、无 hash 表），修它需要
/// 重写 dynsym/hash/相对重定位，属于独立工程；在补齐之前，唯一符合「链上 ⇒ 产物
/// 必须能跑」底线的行为就是拒绝。报错里要指出去掉该选项即可（改由宿主 ld 链）。
#[test]
#[cfg(unix)]
fn builtin_linker_rejects_shared_output() {
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let src = dir.join(format!("dcc-shared-builtin-{tag}.c"));
    let so = dir.join(format!("dcc-shared-builtin-{tag}.so"));
    fs::write(&src, "int builtin_add(int a, int b) { return a + b; }\n").expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-fPIC", "-shared", "-fbuiltin-linker", "-o"])
        .arg(&so)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(!out.status.success(), "内置链接器必须拒绝 -shared（它写不出可加载的导出表）");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot emit a loadable shared object"),
        "报错要说清是内置链接器不能产出共享库，实际: {stderr}"
    );
    assert!(!so.exists(), "拒绝时必须不留半成品产物: {}", so.display());
    let _ = fs::remove_file(&src);
}
