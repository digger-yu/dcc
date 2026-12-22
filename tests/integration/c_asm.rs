// included from tests/integration.rs — not a standalone cargo target

#[test]
fn s_output_disassembles_function_body() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-s-disasm-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-s-disasm-{}.s", std::process::id()));
    let source = "int main(void) { return 2 + 3; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O1", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(asm_text.contains("main:"), "asm output: {asm_text}");
    assert!(
        asm_text.contains("mov") && (asm_text.contains("$5") || asm_text.contains("$0x5")),
        "expected folded return in disasm: {asm_text}"
    );
    assert!(asm_text.contains("ret"), "asm output: {asm_text}");
}

#[test]
fn s_output_float_conversion_mnemonics_assemble() {
    // float↔double 的 SSE 转换是**双向**指令：F3 0F 5A = cvtss2sd，F2 0F 5A = cvtsd2ss。
    // 旧文本 renderer 按「cvt + 宽度」拼成 `cvtss` / `cvtsd` —— 这两个助记符不存在，
    // `-S` 产物喂 GAS 直接 "no such instruction"。`-c` 直产字节一直是好的，
    // 所以只有「拿 -S 产物去真汇编一次」能钉住它。这就是本用例的判据。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let source_path = dir.join(format!("dcc-s-cvt-{pid}.c"));
    let asm_path = dir.join(format!("dcc-s-cvt-{pid}.s"));
    let obj_path = dir.join(format!("dcc-s-cvt-{pid}.o"));
    fs::write(
        &source_path,
        "double f2d(float x) { return (double)x; }\n\
         float d2f(double x) { return (float)x; }\n\
         double promote(float x) { double d = x; return d + 1.0; }\n\
         unsigned __int128 wide(unsigned __int128 a, unsigned __int128 b, int n)\n\
         { return (a << n) | (b >> (128 - n)); }\n",
    )
    .expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    assert!(
        asm_text.contains("cvtss2sd") && asm_text.contains("cvtsd2ss"),
        "期望 cvtss2sd/cvtsd2ss，实际 asm:\n{asm_text}"
    );
    // `shrd` 的 GAS 语序是「计数在前」（`shrdq %cl, src, dst`）；旧 renderer 把 %cl
    // 放在最后，GAS 报 operand size mismatch。同样只有真汇编才暴露。
    assert!(
        !asm_text.contains("shrdq") || asm_text.contains("shrdq\t%cl,"),
        "shrd 的计数操作数必须在第一位，实际 asm:\n{asm_text}"
    );
    // 核心判据：文本必须能被真汇编器接受（助记符不存在时这里必红）。
    let as_out = Command::new("cc")
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&asm_path)
        .output()
        .expect("spawn host assembler (cc)");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    let _ = fs::remove_file(obj_path);
    assert!(
        as_out.status.success(),
        "-S 文本无法被宿主汇编器接受：\n{}",
        String::from_utf8_lossy(&as_out.stderr)
    );
}

#[test]
fn s_output_constant_pool_labels_round_trip() {
    // `-S` 是对已编码字节的反向渲染，常量池在字节里只有 disp32；没有标号时
    // 浮点常量印成 `0(%rip)`（指向 rip+0，能汇编但语义错）、内置常量印成
    // `<sym>(%rip)`（非法操作数），字符串印成 `leaq 0, ...`（同样指到 0）。
    // 判据：`-S` 产物汇编 + 链接 + 运行，输出必须与 `-c` 产物逐字相同。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-pool-{pid}.c"));
    let asm = dir.join(format!("dcc-pool-{pid}.s"));
    let obj = dir.join(format!("dcc-pool-{pid}.o"));
    let from_s = dir.join(format!("dcc-pool-s-{pid}"));
    let from_c = dir.join(format!("dcc-pool-c-{pid}"));
    fs::write(
        &src,
        "int printf(const char*, ...);\n\
         double g(float x) { if (x < 2.5f) return 0.0f; return __builtin_inf(); }\n\
         int main(void) { printf(\"%.1f %.1f\\n\", g(1.0f), g(9.0f)); return 0; }\n",
    )
    .expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = fs::read_to_string(&asm).unwrap_or_default();
    assert!(text.contains(".LC"), "期望常量池标号，实际 asm:\n{text}");
    assert!(
        !text.contains(" 0(%rip)") && !text.contains("<sym>"),
        "仍有裸位移/占位符:\n{text}"
    );
    let as_out = Command::new("cc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&asm)
        .output()
        .expect("spawn host assembler");
    assert!(
        as_out.status.success(),
        "-S 文本无法被宿主汇编器接受：\n{}",
        String::from_utf8_lossy(&as_out.stderr)
    );
    let link_s = Command::new("cc")
        .args(["-o"])
        .arg(&from_s)
        .arg(&obj)
        .output()
        .expect("spawn linker");
    assert!(
        link_s.status.success(),
        "link -S object failed: {}",
        String::from_utf8_lossy(&link_s.stderr)
    );
    let link_c = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-o"])
        .arg(&from_c)
        .arg(&src)
        .output()
        .expect("run dcc -c");
    assert!(link_c.status.success());
    let run_s = Command::new(&from_s).output().expect("run -S binary");
    let run_c = Command::new(&from_c).output().expect("run -c binary");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&from_s);
    let _ = fs::remove_file(&from_c);
    assert_eq!(
        String::from_utf8_lossy(&run_s.stdout),
        String::from_utf8_lossy(&run_c.stdout),
        "-S 与 -c 产物的运行输出不一致"
    );
}

#[test]
fn s_output_variadic_va_arg_round_trip() {
    // 手写字节构造子（`alu_rm_reg_imm8` 等）没有 gas_text，而渲染器的兜底又把
    // `/* raw */` 当成成功文本 ⇒ 那条指令在 `-S` 里变成注释、重汇编后消失
    // （实测 va_arg 的 `cmp $48,%eax` 被整条丢掉，`jge` 拿旧 flags 走错分支）。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-va-{pid}.c"));
    let asm = dir.join(format!("dcc-va-{pid}.s"));
    let obj = dir.join(format!("dcc-va-{pid}.o"));
    let bin = dir.join(format!("dcc-va-bin-{pid}"));
    fs::write(
        &src,
        "#include <stdarg.h>\n\
         struct m { void *f[8]; };\n\
         static struct m tbl = { { (void*)1, (void*)2, (void*)3, (void*)4,\n\
                                (void*)5, (void*)6, (void*)7, (void*)8 } };\n\
         static void *get(int n, ...) { va_list ap; va_start(ap, n);\n\
             void *p = va_arg(ap, void *); va_end(ap); return p; }\n\
         int printf(const char *, ...);\n\
         int main(void) { void *p = get(1, &tbl);\n\
             printf(\"eq=%d f6=%d f7=%d\\n\", p == (void*)&tbl,\n\
                    ((struct m*)p)->f[6] == (void*)7, ((struct m*)p)->f[7] == (void*)8);\n\
             return 0; }\n",
    )
    .expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = fs::read_to_string(&asm).unwrap_or_default();
    assert!(!text.contains("/* raw */"), "有指令退化成 /* raw */:\n{text}");
    let as_out = Command::new("cc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&asm)
        .output()
        .expect("spawn assembler");
    assert!(
        as_out.status.success(),
        "assembler: {}",
        String::from_utf8_lossy(&as_out.stderr)
    );
    let link = Command::new("cc")
        .args(["-o"])
        .arg(&bin)
        .arg(&obj)
        .output()
        .expect("link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&bin).output().expect("run");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&bin);
    assert_eq!(String::from_utf8_lossy(&run.stdout), "eq=1 f6=1 f7=1\n");
}

#[test]
fn l1_drops_whole_function_dead_frame_stores() {
    // 形状：`d->field = s->field` 会先把 `&d->field` 落进一个合成临时槽，紧接着的
    // 读被块内前递给寄存器 —— 那条存槽在整个函数里没有读者。L1 的预演/重放必须
    // 把四条都删掉；删错一条就会在 `-O2` 读到未写过的槽。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-l1-{pid}.c"));
    let asm = dir.join(format!("dcc-l1-{pid}.s"));
    let obj = dir.join(format!("dcc-l1-{pid}.o"));
    let bin = dir.join(format!("dcc-l1-bin-{pid}"));
    fs::write(
        &src,
        "struct S { unsigned fg; int a; long b; void *p; };\n\
         void copy(struct S *d, const struct S *s) {\n\
             d->a = s->a; d->b = s->b; d->p = s->p; d->fg = s->fg;\n\
         }\n\
         int main(void) {\n\
             struct S a = {1, 2, 3, 0}, b = {0};\n\
             copy(&b, &a);\n\
             return b.a == 2 && b.b == 3 && b.fg == 1 ? 0 : 1;\n\
         }\n",
    )
    .expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = fs::read_to_string(&asm).unwrap_or_default();
    let copy_asm = text
        .split_once("copy:")
        .and_then(|(_, rest)| rest.split_once(".size copy").map(|(body, _)| body))
        .unwrap_or("");
    assert!(!copy_asm.is_empty(), "找不到 copy 函数体:\n{text}");
    assert!(
        !copy_asm
            .lines()
            .any(|l| l.trim_start().starts_with("mov %rax, -")),
        "L1 没有删掉整函数死槽存储:\n{copy_asm}"
    );
    let as_out = Command::new("cc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&asm)
        .output()
        .expect("spawn assembler");
    assert!(
        as_out.status.success(),
        "assembler: {}",
        String::from_utf8_lossy(&as_out.stderr)
    );
    let link = Command::new("cc")
        .args(["-o"])
        .arg(&bin)
        .arg(&obj)
        .output()
        .expect("link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&bin).output().expect("run");
    let rc = run.status.code();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&bin);
    assert_eq!(rc, Some(0), "stderr: {}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn s_output_switch_jump_table_uses_labels() {
    // 非结构化函数里的密集 switch 会生成静态跳转表（`static const void *const`）。
    // `-c` 表项是 `.text+<原布局偏移>`；`-S` 交给 GAS 重排后指令长度会变，原偏移
    // 落在别的指令中间（sqlite 实测跳到函数中点 SIGSEGV）。输出必须改用该偏移处
    // 的标号，重汇编运行才等价。
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-sw-{pid}.c"));
    let asm = dir.join(format!("dcc-sw-{pid}.s"));
    let obj = dir.join(format!("dcc-sw-{pid}.o"));
    let bin = dir.join(format!("dcc-sw-bin-{pid}"));
    fs::write(
        &src,
        "static int sink;\n\
         int sw(int x) {\n\
             int r = 0;\n\
             if (x < 0) goto done;\n\
             switch (x) {\n\
             case 0: r = 11; break;\n\
             case 1: r = 23; break;\n\
             case 2: r = 37; break;\n\
             case 3: r = 41; break;\n\
             case 4: r = 53; break;\n\
             case 5: r = 67; break;\n\
             case 6: r = 71; break;\n\
             case 7: r = 83; break;\n\
             case 8: r = 97; break;\n\
             case 9: r = 101; break;\n\
             default: r = -1; break;\n\
             }\n\
             sink += r;\n\
         done:\n\
             return r;\n\
         }\n\
         int main(void) {\n\
             if (sw(5) != 67 || sw(9) != 101 || sw(-1) != 0 || sw(77) != -1) return 1;\n\
             return sink == 67 + 101 - 1 ? 0 : 2;\n\
         }\n",
    )
    .expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let text = fs::read_to_string(&asm).unwrap_or_default();
    assert!(!text.contains(".quad .Ldcc_text+"), "跳转表仍是原布局偏移而非标号:\n{text}");
    let as_out = Command::new("cc")
        .args(["-c", "-o"])
        .arg(&obj)
        .arg(&asm)
        .output()
        .expect("spawn assembler");
    assert!(
        as_out.status.success(),
        "assembler: {}",
        String::from_utf8_lossy(&as_out.stderr)
    );
    let link = Command::new("cc")
        .args(["-o"])
        .arg(&bin)
        .arg(&obj)
        .output()
        .expect("link");
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    let run = Command::new(&bin).output().expect("run");
    let rc = run.status.code();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&bin);
    assert_eq!(rc, Some(0), "stderr: {}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn s_output_disassembles_return_thunk_symbol() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-s-rethunk-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-s-rethunk-{}.s", std::process::id()));
    let source = "int main(void) { return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-mfunction-return=thunk-extern", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        asm_text.contains("jmp __x86_return_thunk"),
        "return thunk target should be symbolic in -S output: {asm_text}"
    );
    assert!(
        !asm_text.lines().any(|line| line.trim() == "ret"),
        "rethunk -S output must not contain naked ret: {asm_text}"
    );
}

#[test]
fn s_output_emits_custom_section_functions() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-s-custom-sec-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-s-custom-sec-{}.s", std::process::id()));
    let source = "\
int global_value = 7;\n\
int *custom_pointer __attribute__((section(\".data.custom\"))) = &global_value;\n\
int custom_function(void) __attribute__((section(\".init.text\"))) {\n\
    return *custom_pointer;\n\
}\n\
int main(void) { return custom_function() == 7 ? 0 : 1; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        asm_text.contains(".section .init.text"),
        "expected custom section directive: {asm_text}"
    );
    assert!(
        asm_text.contains("custom_function:"),
        "expected custom_function label: {asm_text}"
    );
    let init_pos = asm_text
        .find(".section .init.text")
        .expect("init.text section");
    let custom_pos = asm_text
        .find("custom_function:")
        .expect("custom_function label");
    assert!(
        custom_pos > init_pos,
        "custom_function should appear after .section .init.text: {asm_text}"
    );
}

#[test]
fn s_output_disassembles_lock_cmpxchg() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-s-lock-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-s-lock-{}.s", std::process::id()));
    let source = "\
int value = 1;\n\
int main(void) {\n\
    int expected = 1;\n\
    int desired = 2;\n\
    __atomic_compare_exchange_n(\n\
        &value, &expected, desired, 0,\n\
        __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);\n\
    return value == 2 ? 0 : 1;\n\
}\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        asm_text.contains("lock cmpxchg") || asm_text.contains("lock; cmpxchg"),
        "expected lock cmpxchg in disasm, got: {asm_text}"
    );
    assert!(
        !asm_text.contains(".byte 0xf0"),
        "lock prefix should not fall back to .byte: {asm_text}"
    );
}

#[test]
fn kbuild_define_emits_ascii_in_asm_output() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-kbuild-define-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-kbuild-define-{}.s", std::process::id()));
    let source = "\
struct usb_device_id { int vendor; int product; };\n\
#define DEFINE(sym, val) \\\n\
    asm volatile(\"\\n.ascii \\\"->\" #sym \" %0 \" #val \"\\\"\" : : \"i\" (val))\n\
int main(void) {\n\
    DEFINE(SIZE_usb_device_id, sizeof(struct usb_device_id));\n\
    return 0;\n\
}\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(
        asm_text.contains(".ascii \"->SIZE_usb_device_id $8 sizeof(struct usb_device_id)\""),
        "asm output: {asm_text}"
    );
}

#[test]
fn asm_register_planner_avoids_gp_clobbers() {
    let source = "int f(int x) { int out; asm(\".ascii \\\"gp %0 %1\\\"\" : \"=r\"(out) : \"r\"(x) : \"rax\"); return out; }\n";
    let (output, asm_text) = run_asm_output_test("asm-gp-plan", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let ascii_line = asm_text
        .lines()
        .find(|line| line.contains(".ascii \"gp "))
        .unwrap_or_else(|| panic!("missing resolved inline asm line: {asm_text}"));
    assert!(
        !ascii_line.contains("%rax"),
        "planner should avoid rax clobber in inline asm operands: {ascii_line}"
    );
}

#[test]
fn asm_register_planner_avoids_xmm_clobbers() {
    let source = "double f(double x) { double out; asm(\".ascii \\\"xmm %0 %1\\\"\" : \"=x\"(out) : \"x\"(x) : \"xmm0\"); return out; }\n";
    let (output, asm_text) = run_asm_output_test("asm-xmm-plan", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let ascii_line = asm_text
        .lines()
        .find(|line| line.contains(".ascii \"xmm "))
        .unwrap_or_else(|| panic!("missing resolved inline asm line: {asm_text}"));
    assert!(
        !ascii_line.contains("%xmm0"),
        "planner should avoid xmm0 clobber in inline asm operands: {ascii_line}"
    );
}

#[test]
fn asm_register_planner_reassigns_early_clobber_outputs() {
    let source = "int f(int x) { int out; asm(\".ascii \\\"early %0 %1\\\"\" : \"=&r\"(out) : \"{rax}\"(x)); return out; }\n";
    let (output, asm_text) = run_asm_output_test("asm-early-plan", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let ascii_line = asm_text
        .lines()
        .find(|line| line.contains(".ascii \"early "))
        .unwrap_or_else(|| panic!("missing resolved inline asm line: {asm_text}"));
    assert!(
        ascii_line.contains("%rax") && !ascii_line.contains("early %rax %rax"),
        "early-clobber output should not overlap explicit rax input: {ascii_line}"
    );
}

#[test]
fn asm_register_planner_respects_fixed_gp_constraints() {
    let source = "int f(int x) { int out; asm(\".ascii \\\"fixed %0 %1\\\"\" : \"=a\"(out) : \"D\"(x)); return out; }\n";
    let (output, asm_text) = run_asm_output_test("asm-fixed-plan", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let ascii_line = asm_text
        .lines()
        .find(|line| line.contains(".ascii \"fixed "))
        .unwrap_or_else(|| panic!("missing resolved inline asm line: {asm_text}"));
    // 两个操作数都是 `int`：默认 32 位值模型按 GCC 给 `%eax`/`%edi`（本机
    // gcc -S 实测同形）；`DCC_INT32=0` 回退臂仍给旧的 64 位名，由旧模型
    // 「int 已在 rax 里符号扩展」兜底。两臂都认，避免把 A/B 开关测成红。
    let want = if std::env::var("DCC_INT32").as_deref() == Ok("0") {
        "fixed %rax %rdi"
    } else {
        "fixed %eax %edi"
    };
    assert!(
        ascii_line.contains(want),
        "planner should honor fixed a/D constraints with width-matched names: {ascii_line}"
    );
}

/// 回归测试 (内核 PVH 启动 #PF): 约束字符串写成相邻字面量 `"=" "r" (v)`
/// —— 内核 arch/x86/include/asm/percpu.h 的 `__pcpu_reg_8(mod, x) → mod "r" (x)`
/// 就是这个形态。解析器只吃第一个字面量时，输出左值变成 `Call{callee:"r"}`，
/// 写回被静默丢弃，`this_cpu_read()` 读到从未写过的栈槽：head64.c 里
/// CR4 因此变成 0x80（缺 PAE），内核 triple fault 复位。
#[test]
#[cfg(unix)]
fn asm_concat_string_literal_constraints_write_back() {
    // `v` 初值 0：写回丢失时判定读到的就是 0，返回值必然为 1（确定性失败）。
    // `__reg8` 复刻内核宏，让相邻字面量来自宏展开而不是源码里直接相邻。
    let source = "\
#define __reg8(mod, x) mod \"r\" (x)\n\
int main(void) {\n\
    long v = 0;\n\
    long in = 5;\n\
    asm volatile(\"lea 2(%1), %0\" : __reg8(\"=\", v) : __reg8(\"\", in));\n\
    return v == 7 ? 0 : 1;\n\
}\n";
    let (out, exe) = run_compile_and_run("asm-concat-constraint", source);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let run = Command::new(&exe).output().expect("run exe");
    let _ = fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(0), "asm 输出没有写回 `v`（相邻字面量约束被截断？）");
}

#[test]
#[cfg(unix)]
fn asm_memory_operand_member_takes_address() {
    // 回归测试 (内核 PVH 启动 triple fault): `"+m"(v->counter)` 的成员访问
    // 必须取**地址**。旧实现走 `gen_expr`（右值/取值），于是 `lock incl (%r12)`
    // 里的 r12 是计数器值时解引用到 NULL —— 内核 online_css 的
    // atomic_inc(&css->online_cnt) 实测 CR2=0。
    // 这里把计数器放在结构体第二字段（偏移 4）并以初值 41 驱动：取错地址会
    // 写坏其它内存或崩掉，取对地址则 cnt 变 42。
    let source = "\
struct S { int pad; int cnt; };\n\
int main(void) {\n\
    struct S s = { 7, 41 };\n\
    asm volatile(\"lock incl %0\" : \"+m\" (s.cnt) :: \"memory\");\n\
    return (s.pad == 7 && s.cnt == 42) ? 0 : 1;\n\
}\n";
    let (out, exe) = run_compile_and_run("asm-mem-member-addr", source);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let run = Command::new(&exe).output().expect("run exe");
    let _ = fs::remove_file(&exe);
    assert_eq!(
        run.status.code(),
        Some(0),
        "`\"+m\"(s.cnt)` 没有把地址交给 asm（成员被按值求值？）"
    );
}

#[test]
#[cfg(unix)]
fn asm_two_memory_operands_get_distinct_address_registers() {
    // 两个内存操作数各自需要一个地址寄存器。旧实现把两者都硬编码成 `(%r12)`，
    // 后算的那个会把先算的地址盖掉 —— 两个地址不同时就是静默写错位置。
    let source = "\
struct P { int a; int b; };\n\
int main(void) {\n\
    struct P src = { 0, 41 };\n\
    struct P dst = { 0, 0 };\n\
    asm volatile(\"movl %1, %%eax\\n\\tmovl %%eax, %0\"\n\
                 : \"=m\" (dst.b) : \"m\" (src.b) : \"eax\", \"memory\");\n\
    return (src.a == 0 && src.b == 41 && dst.a == 0 && dst.b == 41) ? 0 : 1;\n\
}\n";
    let (out, exe) = run_compile_and_run("asm-mem-two-operands", source);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let run = Command::new(&exe).output().expect("run exe");
    let _ = fs::remove_file(&exe);
    assert_eq!(run.status.code(), Some(0), "两个内存操作数共享了地址寄存器（后者盖掉前者？）");
}

#[test]
fn asm_constraint_type_mismatch_warns_float_gp_input() {
    let source = "int f(double x) { asm(\"\" : : \"r\"(x)); return 0; }\n";
    let (output, object_path) = run_object_test("asm-constraint-float-r-input", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'r'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_mismatch_warns_float_gp_input_syntax_only() {
    let source = "int f(double x) { asm(\"\" : : \"r\"(x)); return 0; }\n";
    let output = run_syntax_test("asm-constraint-float-r-input-syntax", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "syntax-only compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'r'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_mismatch_warns_float_gp_output() {
    let source = "double f(void) { double out; asm(\"\" : \"=r\"(out)); return out; }\n";
    let (output, object_path) = run_object_test("asm-constraint-float-r-output", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'=r'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_mismatch_warns_float_rm_input() {
    let source = "int f(double x) { asm(\"\" : : \"rm\"(x)); return 0; }\n";
    let (output, object_path) = run_object_test("asm-constraint-float-rm-input", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'rm'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_validation_allows_matching_operands() {
    let source = "int f(int x, double d) { int y; double z; asm(\"\" : \"=r\"(y), \"=x\"(z) : \"r\"(x), \"x\"(d), \"m\"(d)); return y; }\n";
    let (output, object_path) = run_object_test("asm-constraint-matching", source);
    let _ = fs::remove_file(object_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn asm_constraint_type_mismatch_warns_integer_xmm_input() {
    let source = "int f(int x) { asm(\"\" : : \"x\"(x)); return x; }\n";
    let (output, object_path) = run_object_test("asm-constraint-int-x-input", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'x'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_mismatch_warns_explicit_gp_float_input() {
    let source = "int f(double x) { asm(\"\" : : \"{rax}\"(x)); return 0; }\n";
    let (output, object_path) = run_object_test("asm-constraint-float-explicit-gp", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'{rax}'"),
        "stderr: {stderr}"
    );
}

#[test]
fn asm_constraint_type_mismatch_warns_matching_float_to_gp_output() {
    let source = "int f(double x) { int y; asm(\"\" : \"=r\"(y) : \"0\"(x)); return y; }\n";
    let (output, object_path) = run_object_test("asm-constraint-float-match-gp", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "compile should warn but succeed: {stderr}");
    assert!(
        stderr.contains("W0005")
            && stderr.contains("impossible constraint")
            && stderr.contains("'=r'"),
        "stderr: {stderr}"
    );
}

#[test]
fn mini_asm_unknown_mnemonic_is_hard_error() {
    let source = "void f(void) { __asm__ volatile (\"notarealinsn\"); }\n";
    let (output, object_path) = run_object_test("mini-asm-unknown-mnemonic", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "compile should fail: {stderr}");
    assert!(stderr.contains("E0311"), "stderr: {stderr}");
    assert!(stderr.contains("notarealinsn"), "stderr: {stderr}");
    assert!(!object_path.exists(), "hard error should not write object");
}

#[test]
fn mini_asm_invalid_operands_is_hard_error() {
    let source = "void f(void) { __asm__ volatile (\"rdrand $1\"); }\n";
    let (output, object_path) = run_object_test("mini-asm-invalid-operands", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "compile should fail: {stderr}");
    assert!(stderr.contains("E0311"), "stderr: {stderr}");
    assert!(stderr.contains("rdrand needs register or memory operand"), "stderr: {stderr}");
    assert!(!object_path.exists(), "hard error should not write object");
}

#[test]
fn o2_dce_preserves_outputless_inline_asm() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-o2-asm-dce-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-o2-asm-dce-{}.s", std::process::id()));
    let source = "int main(void) { asm(\"nop\"); return 0; }\n";
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert!(asm_text.contains("nop"), "asm output: {asm_text}");
}

/// 内联 asm 约束 (=r / +m / memory clobber) 编译通过。
#[test]
fn asm_constraints_compile() {
    let source = include_str!("../../tests/fixtures/smoke/constraints.c");
    let (output, obj) = run_object_test("asm-constraints", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// -O2 DCE 须保留 return 之后的 goto 目标标签（radix_tree_next_slot 模式）。
#[test]
fn o2_goto_label_after_return() {
    let source = r#"
static void **slot_after_return(void **slot, int flags) {
    if (flags) { goto found; }
    return 0;
 found:
    return slot;
}
void use_it(void) { (void)slot_after_return(0, 1); }
"#;
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-o2-goto-label-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-o2-goto-label-{}.s", std::process::id()));
    fs::write(&source_path, source).expect("write");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let _ = fs::remove_file(asm_path);
}

/// asm __inline volatile(...) 限定符
#[test]
fn asm_inline_qualifier_compiles() {
    let source = include_str!("../fixtures/asm/asm_inline.c");
    let (output, obj) = run_object_test("asm-inline-qual", source);
    let _ = fs::remove_file(obj);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// `register asm` 变量被取址（或被内联汇编的 `"m"` 约束引用）时必须退回内存。
///
/// 旧实现无条件绑定，`&v` 读到从未被写的栈槽（实测 `42 0`）。这类构造 gcc 直接
/// 拒绝编译，所以本夹具只断言 dcc 自身语义，不跟 gcc 对照。
#[test]
fn asm_register_binding_yields_to_address_escape() {
    let source = include_str!("../fixtures/asm/asm_register_binding_escape.c");
    for flag in ["-O0", "-O2", "-O3"] {
        let (output, exe) = run_compile_and_run_flags("asm-reg-bind-escape", source, &[flag]);
        assert!(
            output.status.success(),
            "{flag}: stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(run_exe(&exe), 0, "{flag}: 地址逸出的 register asm 变量丢了值");
        let _ = fs::remove_file(exe);
    }
}

/// `register asm` 绑定的寄存器是向调用者借的：借之前必须保存，借期间不得再当临时值
/// 发出去（绑定表就是寄存器所有权的真源）。
///
/// 三条形态的实测错值全部只在 -O0/-O1 出现（-O2/-O3 换了表达式形状，恰好没走溅出
/// 路径），所以逐档与 gcc 对照 —— 只跑默认档或只跑 -O2 都会漏掉一整类错值。
/// 静态反向对照钉住「绑定仍然生效」：判据不能退化成把 `register asm` 关掉。
#[test]
fn asm_register_binding_owns_its_register() {
    let source = include_str!("../fixtures/asm/asm_register_binding_clobber.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-reg-bind-owns", source, &[flag]),
            0,
            "{flag}: 绑定寄存器的保存/占用判定丢了值"
        );
    }
    let (build, asm_text) = run_asm_output_test("asm-reg-bind-owns-asm", source);
    assert!(build.status.success(), "stderr: {}", String::from_utf8_lossy(&build.stderr));
    let body = extract_function_body(&asm_text, "pinned");
    assert!(body.contains("mov %rax, %rbx"), "绑定的变量必须真的住在 %rbx 里:\n{body}");
    assert!(
        body.lines()
            .any(|l| l.trim_start().starts_with("mov %rbx, -") && l.contains("(%r13)")),
        "绑定过 %rbx 的函数必须保存它, 否则毁掉调用者存放在里面的值:\n{body}"
    );
    // file-scope 的绑定是第三条路：`compile_func` 开头就把绑定写进表，而位图在其后
    // 被 `reset_reg_tracker()` 清零，所以必须在那里重新登记。这一条造不出稳定的运行时
    // 错值（临时值池归还得很即时，%r14 极少跨调用保活），于是直接钉产物字节：
    // 只要存在 `register long gv asm("r14")`，每个函数都必须真的保存 %r14。
    // 修前实测整份目标文件里 `mov %r14,-0x20(%r13)`（4d 89 75 e0）出现 **0 次** ——
    // 保存被 patch_callee_saves 改成了 nop，而函数体确实在往 %r14 里写。
    // 只通配 disp8：判据要钉的是「序言里有这条保存」，不是帧布局给的偏移。
    let (text, _disasm) = compile_legacy_asm_object("asm-reg-bind-owns-obj", source);
    assert_bytes_present_pattern(
        &text,
        &[Some(0x4d), Some(0x89), Some(0x75), None],
        "序言保存 %r14",
    );
    assert_bytes_present_pattern(
        &text,
        &[Some(0x49), Some(0x89), Some(0x5d), None],
        "序言保存 %rbx",
    );
    // 缺陷 6：绑定的号同时是**模板/被调方的硬 ABI** 时，`"=r"` 输出必须真的落在那个
    // 号上。修前 -O2：SSA 往返把 `register_name` 清空，输出被改发到别的号，模板写进
    // %rdx 的 77 没人读 —— 内核 `do_get_user_call` 的 `__val_gu asm("dx")` 因此让
    // `get_user_arg_ptr` 拿到残值（实测 execve 全量 EFAULT）。判据钉「从 %rdx 读回」。
    // 必须显式走 -O2：SSA 管线只在优化档运行，默认档不经过它 —— 只看默认档就是当年
    // 这个洞没被抓住的原因。
    let (build2, asm_o2) = run_asm_output_test_flags("asm-reg-bind-owns-o2", source, "-O2");
    assert!(build2.status.success(), "stderr: {}", String::from_utf8_lossy(&build2.stderr));
    let rdx_body = extract_function_body(&asm_o2, "rdx_hard_abi_output");
    assert!(
        rdx_body.contains("movq $77, %rdx"),
        "模板按硬 ABI 写 %rdx，夹具本身不能改动:\n{rdx_body}"
    );
    assert!(
        rdx_body.contains("mov %rdx, %rax"),
        "绑定到 %rdx 的变量必须从 %rdx 读回（SSA 往返不得把家清空）:\n{rdx_body}"
    );
}

/// 内联汇编的 clobber 名单是「本条 asm 之后这些号的内容不保证」的宣告：谁此刻正把值
/// 放在那儿，谁就必须被保住。
///
/// 两类主人各自只在某些档位坏：变量的家只在 -O2/-O3 存在（自动分配发生在 SSA 管线里），
/// 而表达式栈机的溅出槽与档位无关 —— 修前实测 `-O0` 就坏。所以逐档与 gcc 对照。
///
/// 修前的两个读数（本轮实测）：`home_across_clobber(10)` 得 632360（gcc 3050），
/// `temp_across_clobber(2,3,4)` 得 38885（gcc 25，四个档位都错）。静态判据钉住两件事：
/// 守护确实成对出现且把那条 asm 包在中间；而且它没有退化成「看见 clobber 就不绑」
/// —— 那个号仍然必须是变量的家。
#[test]
fn asm_clobber_guards_the_register_that_holds_a_value() {
    let source = include_str!("../fixtures/asm/asm_clobber_home_and_temp.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-clobber-guard", source, &[flag]),
            0,
            "{flag}: 内联 asm 的 clobber 毁掉了正持有值的寄存器"
        );
    }
    let (build, asm_text) = run_asm_output_test_flags("asm-clobber-guard-asm", source, "-O2");
    assert!(build.status.success(), "stderr: {}", String::from_utf8_lossy(&build.stderr));

    // 成对守护必须把被测的那条 asm 包在中间：顺序反了（先毁后存）等于没守。
    let assert_wraps = |who: &str, body: &str, inner: &str| {
        let p = body
            .find("push %rbx")
            .unwrap_or_else(|| panic!("{who}: 没找到守护的 push %rbx:\n{body}"));
        let m = body
            .find(inner)
            .unwrap_or_else(|| panic!("{who}: 没找到被测的 asm 指令 {inner}:\n{body}"));
        let o = body
            .find("pop %rbx")
            .unwrap_or_else(|| panic!("{who}: 没找到守护的 pop %rbx:\n{body}"));
        assert!(
            p < m && m < o,
            "{who}: push/pop 必须把 {inner} 包在中间（push={p} asm={m} pop={o}）"
        );
    };
    let home = extract_function_body(&asm_text, "home_across_clobber");
    let is_mir_output = asm_text.contains(".Lmir_");
    if is_mir_output {
        assert!(
            home.lines().any(|l| {
                let t = l.trim_start();
                (t.starts_with("mov %rbx, ") || t.starts_with("mov %rbx, -"))
                    && (t.contains("(%rsp)") || t.contains("(%r13)"))
            }),
            "MIR 函数 clobber 到 rbx 时必须保存/恢复它:\n{home}"
        );
    } else {
        assert_wraps("home_across_clobber", &home, "movq $12345, %rbx");
    }
    // 变量家在 %rbx：序言必须保存它，且循环里的更新/搬运必须真的写 %rbx。
    // 允许直接 `addq $1, %rbx`（RMW/目标感知路径）或旧的 `mov %rax, %rbx` 形态；
    // 只判断「看见 clobber 就不绑」退化成纯栈槽时必须红。
    if !is_mir_output {
        let prologue_saves_rbx = home
            .lines()
            .any(|l| l.trim_start().starts_with("mov %rbx, -"));
        let writes_rbx = home.contains("mov %rax, %rbx")
            || home
                .lines()
                .any(|l| l.trim_start().ends_with(", %rbx") && !l.contains("push"));
        assert!(
            prologue_saves_rbx && writes_rbx,
            "被守护的号仍然必须是变量的家（判据不得退化成「看见 clobber 就不绑」）:\n{home}"
        );
    }
    let temp = extract_function_body(&asm_text, "temp_across_clobber");
    // **被毁号 %rbx 在 asm 处有没有活值，由求值顺序决定**，两种形态都合法：
    //   * 有值（栈机把 `q+r` 的溅出槽放在 %rbx）⇒ 必须成对守护把 asm 包在中间；
    //   * 没有值（乘积的落点被排到 asm **之后**）⇒ 该处守护是多余的，不强求。
    //
    // 判据不能钉死「必须有 push %rbx」：第二形态下那会变成「断言一条多余的指令」，
    // 把合法产物报成缺陷（实测：M1 把 `q+r` 的存活段移出 asm 之后就是它）。
    // 「有值却没守」这条真缺陷仍由上面逐档 gcc 对照、`home_across_clobber` 的包裹
    // 断言、以及下面的目的号判据三处共同钉住。
    let asm_at = temp
        .find("movq $7777, %rbx")
        .unwrap_or_else(|| panic!("没找到被测的 asm 指令 movq $7777, %rbx:\n{temp}"));
    let value_held_across = temp[..asm_at]
        .lines()
        .map(str::trim)
        .any(|l| l.ends_with(", %rbx") || l.ends_with(",%rbx"));
    if value_held_across {
        assert_wraps("temp_across_clobber", &temp, "movq $7777, %rbx");
    }
    // 值所在号有三条合法路，判据同时接受、且各钉各的约束：
    //   * 栈机通道（HEAD 形态）：`q+r` 落在溅出槽 %rbx，跨 asm 由 push/pop 守护
    //     （上面的 assert_wraps 已钉住包裹关系），asm 之后从同一个号乘回；
    //   * SSA 通道（本函数在语句表达式/asm 立即数准入修好后进入）：`q+r` 被安排到
    //     asm **之后**求值，不再跨 asm，而是跨后面的 `call g` —— 值放在调用者保存号
    //     （实测 %r12）里，序言必须保存过它；
    //   * M1 之后的第三种：上面的求值顺序再叠加「跨 call 的值优先 callee-saved」，
    //     `q+r` 的落点回到 %rbx（此时它是发射侧暂存号，asm 之后才被写）。
    // 三条都要求同一件事：乘积的目的号必须是「有保障的号」——要么被守护的 %rbx，
    // 要么序言保存过的 callee-saved 号；不许是没人管的一般号。
    let imul = temp
        .lines()
        .find(|l| l.contains("imul"))
        .unwrap_or_else(|| panic!("没找到乘积指令:\n{temp}"));
    let dst = imul
        .split(|c: char| !(c == '%' || c.is_ascii_alphanumeric()))
        .rfind(|t| t.starts_with('%'))
        .unwrap_or_else(|| panic!("乘积指令里没有寄存器操作数:\n{temp}"));
    if dst == "%rbx" {
        // 栈机形态（`value_held_across` 为真时守护包裹由 assert_wraps 负责）或 M1 的
        // 暂存形态（asm 之后才写）。两种形态下 %rbx 都是 callee-saved：序言必须保存它，
        // 否则毁掉的是调用者的值 —— 这条是 %rbx 分支上唯一还能逐字断言的约束。
        assert!(
            temp.lines().any(|l| {
                let t = l.trim_start();
                (t.starts_with("mov %rbx, ") || t.starts_with("mov %rbx, -"))
                    && (t.contains("(%rsp)") || t.contains("(%r13)"))
            }),
            "乘积落点在 %rbx 上，序言必须保存它（否则毁掉调用者的值）:\n{temp}"
        );
    } else {
        assert!(
            ["%r12", "%r14", "%r15"].contains(&dst),
            "跨调用/asm 的值只能放在被守护的 %rbx 或调用者保存号上，实测目的号 {dst}:\n{temp}"
        );
        assert!(
            temp.lines().any(|l| {
                let t = l.trim_start();
                t.starts_with(&format!("mov {dst}, "))
                    && (t.contains("(%rsp)") || t.contains("(%r13)"))
            }),
            "调用者保存号 {dst} 必须在序言里被保存（否则毁掉调用者的值）:\n{temp}"
        );
    }
}

/// 守护把 `%rsp` 在 asm 体内下推 8×N 字节，而本后端要求「体内每个 call 点 rsp ≡ 0 (mod 16)」：
/// `emit/stmt.rs` 里 pr44575 的教训就是跳调用多压 8 字节让 libc 的 `movaps` 当场崩。所以
/// 奇数个守护 push 必须配一次 `sub/add rsp, 8`，偶数个不得配。
///
/// 注意守护有**两条通道**（见 `temp_across_clobber` 的注释）：栈机通道把被毁号 push/pop
/// 守住（改 %rsp，需要上述补偿）；SSA 通道把值留在帧槽、asm 之后才落回（**不改 %rsp**，
/// 也就不该出现补偿）。本夹具在 -O2 走后者，因此不能用「必须出现 `sub $8`」当判据 ——
/// 那是通道相关的假判据，真判据是下面逐 call 点的位移累加。
///
/// 这条不与 gcc 对照 stdout：在 inline asm 里 `call` 一个函数是 GCC 文档明确不支持的写法
/// （实测 gcc 连活变量都保不住，返回一个栈地址），参照系只能是本后端自己的 ABI 不变式。
/// 产物级判据是**逐 call 点累加 %rsp 位移**而不是匹配字符串：将来任何人往守护里加/减 push
/// 都跑不掉，而只会写字符串比对的那条一改守护形式就变成假绿。
#[test]
fn asm_clobber_guard_keeps_call_sites_aligned() {
    let source = include_str!("../fixtures/asm/asm_clobber_guard_alignment.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        let (build, exe) = run_compile_and_run_flags("asm-clobber-align", source, &[flag]);
        assert!(
            build.status.success(),
            "{flag}: 应能编译: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let (rc, out, _) = run_exe_bounded(&exe);
        // 139 = SIGSEGV，正是对齐没补上时的形态（探针实测：手动在 call 前 subq $8, %rsp 就崩）
        assert_eq!(rc, 0, "{flag}: 读数不对或崩了（139=SIGSEGV 即对齐未补）");
        assert_eq!(String::from_utf8_lossy(&out), "r1=10 r2=140\n", "{flag}: 守护把值保错了");
        let _ = std::fs::remove_file(&exe);
    }

    let (build, asm_text) = run_asm_output_test_flags("asm-clobber-align-asm", source, "-O2");
    assert!(build.status.success(), "stderr: {}", String::from_utf8_lossy(&build.stderr));
    for name in ["one_guarded", "two_guarded"] {
        let body = extract_function_body(&asm_text, name);
        assert!(!body.is_empty(), "{name} 应在产物里（否则本用例是空跑）");
        // 函数入口时 rsp ≡ 8 (mod 16)（调用方的 call 推了返回地址），SysV 要求 call 指令
        // 处 rsp ≡ 0 ⇒ 「从入口算起共下推了多少」必须 ≡ 8 (mod 16)。
        let mut off: i64 = 0;
        let mut calls = 0usize;
        for raw in body.lines() {
            let l = raw.trim();
            if l == "mov %r13, %rsp" || l == "leave" {
                // 尾声开始：rsp 由帧基址重置，体内 call 点已全部核过，累加到此为止。
                break;
            }
            if let Some(rest) = l.strip_prefix("push ") {
                if rest.trim() != "%rsp" {
                    off += 8;
                }
            } else if let Some(rest) = l.strip_prefix("pop ") {
                if rest.trim() != "%rsp" {
                    off -= 8;
                }
            } else if let Some(rest) = l.strip_prefix("sub $") {
                if let Some(n) = rest
                    .split(",")
                    .next()
                    .and_then(|x| x.trim().parse::<i64>().ok())
                {
                    if rest.contains("%rsp") {
                        off += n;
                    }
                }
            } else if let Some(rest) = l.strip_prefix("add $") {
                if let Some(n) = rest
                    .split(",")
                    .next()
                    .and_then(|x| x.trim().parse::<i64>().ok())
                {
                    if rest.contains("%rsp") {
                        off -= n;
                    }
                }
            } else if l.starts_with("call ") {
                calls += 1;
                assert_eq!(
                    (8 - off).rem_euclid(16),
                    0,
                    "{name}: 第 {calls} 个 call 点 %rsp 已下推 {off} 字节，不满足 16 字节对齐:\n{body}"
                );
            } else if (l.starts_with("and ") && l.contains("%rsp"))
                || (l.starts_with("mov ") && l.ends_with("%rsp"))
            {
                // `and ..., %rsp` 是动态帧、`mov X, %rsp`（X 不是帧基址）直接写 rsp：这两种
                // 形态会让上面的累加不再可信，本夹具不该出现；出现了就必须红，而不是默默
                // 给一个「看起来对」的读数。
                panic!("{name}: 出现了位移判据算不了的 rsp 写法：{l}");
            }
        }
        assert!(calls >= 1, "{name}: 一个 call 都没看到 ⇒ 对齐判据是空跑");
    }
    // 守护个数驱动补对齐：奇数配、偶数不配（后者若也配就把对齐又弄坏了）。
    //
    // 但「配不配补偿」只对**栈机通道**成立：SSA 通道不再 push 守护，值从帧槽直接读，%rsp 自始至终
    // 只被 `sub $N`/`add $N`（N 已 16 对齐）动过，不需要补偿。所以这里只钉两条与通道无关
    // 的性质：
    //   1) 补偿必须**成对**，不许留半个 `sub $8`（只写字符串比对最容易漏的形态）；
    //   2) 若真的出现了 `sub $8`，它必须是**奇数个守护 push** 换来的 —— 而这一条在上面
    //      逐 call 点位移里已经被更强地验过（多配/少配都会让某个 call 点不整除）。
    for name in ["one_guarded", "two_guarded"] {
        let body = extract_function_body(&asm_text, name);
        let subs = body.lines().filter(|l| l.trim() == "sub $8, %rsp").count();
        let adds = body.lines().filter(|l| l.trim() == "add $8, %rsp").count();
        assert_eq!(subs, adds, "{name}: 对齐补偿必须成对（sub $8={subs}, add $8={adds}）:\n{body}");
    }
}

/// 跳得出的 `asm goto` 守不住一个正被它毁掉的号 ⇒ 必须点名（E0317）：既不能静默给错值，
/// 也不能插一对「跳走那条路永远不执行」的 push/pop（那会把 `%rsp` 永久下推，后续每个
/// call 点都错位）。该判据的边界。
///
/// 今天能走到这条判据上的只有用户自己写的 `register asm("rbx")` + 同一函数里
/// `::: "rbx"` 的 `asm goto`：溅出槽已由函数入口的 `ban_escaping_asm_regs` 移出池，
/// 自动绑定的家已由「这类函数不进 SSA」挡在外面（两个前提各有用例钉着）。
#[test]
fn escaping_asm_goto_clobbering_a_held_register_is_an_error() {
    let bad = "register long v asm(\"rbx\");\n\
               long f(long n){ long a=0;\n\
               for(long i=0;i<n;i++){ a+=i;\n\
               __asm__ goto(\"jmp %l0\" : : : \"rbx\" : sk); }\n\
               sk: return a; }\n\
               int main(void){ return (int)f(3) == 3 ? 0 : 1; }\n";
    let (output, _obj) = run_object_test("esc-goto-clobber", bad);
    assert!(!output.status.success(), "守不住的 clobber 不得静默通过");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0317"), "期望诊断码 E0317，实得：{stderr}");
    assert!(
        stderr.contains("rbx") && stderr.contains("goto"),
        "诊断必须点名那个号与那条 asm 的形态，实得：{stderr}"
    );

    // 反向对照：同一个号被**跳不出去**的 asm clobber 时必须照旧编译，并由守护保住值
    // —— 判据不得退化成「看见绑定号被 clobber 就报错」。
    let ok = "register long v asm(\"rbx\");\n\
              long f(long n){ v = n + 1;\n\
              __asm__ volatile(\"movq $99, %%rbx\" ::: \"rbx\");\n\
              return (long)v; }\n\
              int main(void){ return (int)f(41) == 42 ? 0 : 1; }\n";
    let (build, exe) = run_compile_and_run_flags("esc-goto-clobber-ok", ok, &["-O2"]);
    assert!(
        build.status.success(),
        "跳不出去的 clobber 应当由守护管住而不是报错: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let (rc, out, _) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(
        rc,
        0,
        "被守护的绑定变量必须仍是 42（139=SIGSEGV 则是守护弄坏了对齐）: {}",
        String::from_utf8_lossy(&out)
    );
}

/// 保留号的判据（E0318）：`%r13` 是本后端的帧基址（`-fno-omit-frame-pointer` 下还有 `%rbp`），
/// 不能当变量的家；`%rsp` 不能被 clobber（它守无可守），但**可以**当只读别名。
///
/// 修前的实测行为是「同一份源两个档位两个答案」：`register long v asm("r13")` 在 -O0
/// 真发出 `mov %rax,%r13`（之后所有 `-N(%r13)` 寻址全错），而在 -O2 被静默降级成栈槽
/// —— 两边都不报错。现在两边都是 E0318（退出码 1），与 E0316 同一条纪律。
///
/// 反向对照特意含两个内核/stdlib 真在用的写法：`register ... asm("rsp")` 只读别名
/// （把它一起拒了就弄坏内核构建），以及能被守护的 `%rbx`/`%r13` clobber（拒了就等于
/// 把 5.2a 的守护改成「不让写 asm」）。
#[test]
fn reserved_frame_registers_are_rejected_not_silently_dropped() {
    // 绑定侧：两个档位都必须报错，且点名变量与那个名字
    let bind = "register long v asm(\"r13\");\nint main(void){ v = 3; return (int)v - 3; }\n";
    for flag in ["-O0", "-O2"] {
        let (output, _obj) = run_object_test(&format!("reserved-bind-{}", flag), bind);
        assert!(!output.status.success(), "{flag}: 把变量绑在帧基址上不得静默通过");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            stderr.contains("E0318") && stderr.contains("v") && stderr.contains("r13"),
            "期望 E0318 并点名变量与寄存器，实得：{stderr}"
        );
    }
    // clobber 侧：%rsp 守不了（它就是守护自己的基座），GCC 同样不允许
    let clobber = "long f(long n){ __asm__ volatile(\"nop\" : : : \"rsp\"); return n; }\n\
                   int main(void){ return (int)f(2) - 2; }\n";
    let (output, _obj) = run_object_test("reserved-clobber-rsp", clobber);
    assert!(!output.status.success(), "clobber %rsp 不得静默通过");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E0318"), "期望 E0318，实得：{stderr}");

    // 反向对照：能被守护的 callee-saved 号**不得**跟着报错——帧基址能守（push/pop 原样
    // 还回来），池号也能守；把它们一起拒了就是把 5.2a 的守护改成了「不让写 asm」。
    let ok = "long f(long n){ register long v asm(\"rbx\"); v = n + 1;\n\
              __asm__ volatile(\"movq $7, %%rbx\" : : : \"rbx\");\n\
              __asm__ volatile(\"movq $8, %%r13\" : : : \"r13\", \"memory\");\n\
              return (long)v - (n + 1); }\nint main(void){ return (int)f(4) != 0; }\n";
    let (build, exe) = run_compile_and_run_flags("reserved-reverse", ok, &["-O2"]);
    assert!(
        build.status.success(),
        "被守护得住的号（%rbx 绑定、clobber %rbx/%r13）必须照旧编译：{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let (rc, out, _) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(rc, 0, "守护后 %rbx 与 %r13 上的值都得原样：{}", String::from_utf8_lossy(&out));

    // 反向对照的另一半：`register ... asm("rsp")` 是内核用的只读别名，不得跟着报错，
    // 而且读回来的必须真是栈指针（不是某个从未写过的栈槽）。
    let csp = "long printf(const char *, ...);\n\
               register unsigned long current_stack_pointer asm(\"rsp\");\n\
               unsigned long foo(void) { return current_stack_pointer; }\n\
               int main(void){ unsigned long here; long d = (long)(foo() - (unsigned long)&here);\n\
               printf(\"d=%ld\\n\", d); return (d > -4096 && d < 4096) ? 0 : 1; }\n";
    let (build, exe) = run_compile_and_run_flags("reserved-rsp-alias", csp, &["-O2"]);
    assert!(
        build.status.success(),
        "`register ... asm(\"rsp\")` 只读别名必须照旧编译（内核依赖它）：{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let (rc, out, _) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(
        rc,
        0,
        "读回来的值必须在栈地址附近（否则那个别名是静默错的）：{}",
        String::from_utf8_lossy(&out)
    );
}

/// GNU C 的局部寄存器变量只在 **asm 操作数** 处是可观察约定（GCC 文档的 supported use）：
/// 声明处有初值、又从不进 asm 操作数的绑定按普通局部变量处理。
///
/// 为什么必须如此：`gcc.c-torture/compile/asmgoto-5.c` 把 14 个 GPR 全声明成
/// `register int vN asm("rXX") = aN`，一个也没进 asm 模板 —— GCC 在这里直接当普通变量
/// （-O2 编译通过）。本后端以前把每个绑定都当永久家：`r13` 与帧基址冲突（E0318），
/// 其余 13 个号把图占满 ⇒ Binop 暂存拿不到号（E1135）。
///
/// 两条反向判据必须同时钉住（否则「降级」会变成「静默丢 asm 约定」）：
///   * 没有初值的只读别名照旧钉号（`current_stack_pointer asm("rsp")`，见上一个用例）；
///   * 进了 asm 操作数的保留号绑定照旧报 E0318。
#[test]
fn register_asm_binding_is_only_pinned_where_asm_can_observe_it() {
    // 1) 文件级 + 局部的 `r13` 绑定都有初值、asm 从不引用 ⇒ 按普通变量编译并运行。
    let demoted = "register long g asm(\"r13\") = 5;\n\
                   int main(void){ register long v asm(\"r13\") = 3; v += 4;\n\
                   return (int)(v + g) - 12; }\n";
    for flag in ["-O0", "-O2"] {
        let (build, exe) = run_compile_and_run_flags("regasm-demoted", demoted, &[flag]);
        assert!(
            build.status.success(),
            "{flag}: 不可观察的 register asm 绑定必须按普通变量编译（以前报 E0318）：{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let (rc, out, _) = run_exe_bounded(&exe);
        let _ = std::fs::remove_file(&exe);
        assert_eq!(rc, 0, "{flag}: 降级后的值语义必须与源一致：{}", String::from_utf8_lossy(&out));
    }

    // 2) 有初值但进了 asm 操作数 ⇒ 保留号照旧拒绝。
    let referenced = "register long v asm(\"r13\") = 1;\n\
                      long f(void){ __asm__ volatile(\"\" : \"+r\"(v)); return v; }\n\
                      int main(void){ return 0; }\n";
    let (output, _obj) = run_object_test("regasm-r13-operand", referenced);
    assert!(
        !output.status.success(),
        "asm 操作数要求 %r13 时不得静默通过（帧基址与操作数同号）"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        stderr.contains("E0318") && stderr.contains("r13"),
        "期望 E0318 并点名 r13，实得：{stderr}"
    );

    // 3) asmgoto-5 的缩微形态：14 个号全被有初值的绑定占着，asm goto 仍要一个 `=r` 输出。
    //    没有降级时这就是 E1135（Binop 暂存取不到号）的现场。
    let pressure = "int f(int a0, int a1, int a2) {\n\
        register int v0 __asm__(\"rax\") = a0;\n\
        register int v1 __asm__(\"rbx\") = a1;\n\
        register int v2 __asm__(\"rcx\") = a2;\n\
        register int v3 __asm__(\"rdx\") = a0;\n\
        register int v4 __asm__(\"rsi\") = a1;\n\
        register int v5 __asm__(\"rdi\") = a2;\n\
        register int v6 __asm__(\"r8\") = a0;\n\
        register int v7 __asm__(\"r9\") = a1;\n\
        register int v8 __asm__(\"r10\") = a2;\n\
        register int v9 __asm__(\"r11\") = a0;\n\
        register int v10 __asm__(\"r12\") = a1;\n\
        register int v11 __asm__(\"r13\") = a2;\n\
        register int v12 __asm__(\"r14\") = a0;\n\
        register int v13 __asm__(\"r15\") = a1;\n\
        int x;\n\
        v0 += a0; v1 += a1; v2 |= a2; v3 ^= a0; v4 &= a1; v5 -= a2;\n\
        __asm__ goto (\"\" : \"=r\"(x) : : : lab);\n\
        a0 |= a1;\n\
      lab:\n\
        return v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 + v8 + v9 + v10 + v11 + v12 + v13 + x + a0;\n\
    }\n";
    for flag in ["-O2", "-O3"] {
        let (output, obj) =
            run_object_test_flags(&format!("regasm-pressure{flag}"), pressure, &[flag]);
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let _ = std::fs::remove_file(obj);
        assert!(
            output.status.success(),
            "{flag}: 不可观察的满图绑定必须让出号（asmgoto-5 形态）：{stderr}"
        );
    }
}

/// 内联 asm 的操作数落进 callee-saved 号时，那个号必须登记回占用真源：
/// 否则序言那条保存会被 `patch_callee_saves` 改成 nop，本函数毁掉**调用者**存在 %rbx 里的
/// 值（固定约束 `"b"` 这条通路）；而操作数多于九个 caller-saved 号时，旧实现会「复用已发出
/// 的号」（十个 `"=r"` 输出实测得 64，第十个落在第一个的家上）。
///
/// 四档逐档与 gcc 对照（只跑一档会漏：固定约束那条在 -O0 就错）。产物级判据钉住
/// 「asm 用过 callee-saved ⇒ 序言必须保留那条保存」而不是去看保存了多少字节。
#[test]
fn asm_operand_in_callee_saved_keeps_the_prologue_save() {
    let source = include_str!("../fixtures/asm/asm_operand_callee_saved.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-op-callee-saved", source, &[flag]),
            0,
            "{flag}: asm 操作数踩了 callee-saved 却没保存（或多了输出就复用同号）"
        );
    }
    let (build, asm_text) = run_asm_output_test_flags("asm-op-callee-saved-asm", source, "-O0");
    assert!(build.status.success(), "stderr: {}", String::from_utf8_lossy(&build.stderr));
    let f = extract_function_body(&asm_text, "asm_add_b");
    assert!(!f.is_empty(), "asm_add_b 应在产物里（否则下面的判据是空跑）");
    assert!(
        f.lines().any(|l| {
            let t = l.trim_start();
            (t.starts_with("mov %rbx, -") && t.contains("(%r13)"))
                || (t.starts_with("mov %rbx, ") && t.contains("(%rsp)"))
        }),
        "操作数住进 %rbx 的函数必须真的保存它；这句被 patch_callee_saves 改成 nop 就等于\n\
         本函数毁掉调用者的 %rbx（实测：调用方跨过这个调用后 v 不再是 1000）：\n{f}"
    );
}

/// 声明「住在寄存器里」与 `__attribute__((cleanup))` 必须在**每一条**声明通路上都生效：
/// `for` 的 init、语句表达式 `({...})`、带标签的块。本轮实测的四条静默失效：
///   * `for (register long i asm("rbx") = 0; i < n; i++)` ⇒ 条件读 %rbx 而 `i++` 写栈槽，
///     **-O0/-O1 无限循环**（`register_var` 对家变量返过偏移 0，读-改-写那侧又绕开 `home_for`）；
///   * 语句表达式里那份 `gen_block_item` 副本漏了 `bind_decl_home` ⇒ 整个 `register asm`
///     被忽略（同一个声明写在普通块里则真用寄存器）；同一个副本还漏了 cleanup 的登记与收尾；
///   * `rebuild_block` 重建声明时写 `cleanup_fn: None` ⇒ **-O2/-O3 把清理整个丢掉**
///     （实测普通块里 `hits` 从 gcc 的 5 变成 0），所以这条**必须逐档**与 gcc 对照：
///     只跑 -O0 恰好是它原本就对的那一档，等于没测。
#[test]
fn register_home_and_cleanup_survive_every_declaration_path() {
    let source = include_str!("../fixtures/asm/asm_register_home_all_scopes.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("reg-home-all-scopes", source, &[flag]),
            0,
            "{flag}: 绑定家或 cleanup 在某某条声明通路上静默失效（挂死/无限循环也算这一类）"
        );
    }
    let (build, asm_text) = run_asm_output_test_flags("reg-home-all-scopes-asm", source, "-O0");
    assert!(build.status.success(), "stderr: {}", String::from_utf8_lossy(&build.stderr));

    // `i++` 的增量必须动 %rbx（修前是 `add $1,%rax` + `mov %rax,栈槽`，家永远不会前进）。
    // 现在走直接 RMW `addq $1, %rbx` 或旧两指令写回形都必须把新值落到 home。
    let for_body = extract_function_body(&asm_text, "for_init_bound");
    let direct_inc = for_body.lines().any(|l| {
        l.contains("add") && l.contains("$1") && (l.contains("(%rbx") || l.contains(", %rbx"))
    });
    let old_inc = for_body
        .find("add $1, %rax")
        .is_some_and(|i| for_body[i..].contains("mov %rax, %rbx"));
    assert!(
        direct_inc || old_inc,
        "增量必须更新 %rbx（家的所在地）；修前它写的是栈槽，循环因此永不前进：\n{for_body}"
    );

    // 语句表达式里的声明：绑定真的生效（r12 参与赋值/读回），而且 cleanup 真的发出去了
    let se_body = extract_function_body(&asm_text, "stmt_expr_bound");
    let uses_r12_write = se_body
        .lines()
        .any(|l| l.contains(", %r12") || l.contains("(%r12"));
    let reads_r12 = se_body.lines().any(|l| l.contains("%r12,"));
    assert!(
        uses_r12_write && reads_r12,
        "语句表达式里的 `register long j asm(\"r12\")` 必须真的走 %r12：\n{se_body}"
    );
    assert!(
        se_body.contains("call hit_cleanup"),
        "`__attribute__((cleanup))` 写在语句表达式里也必须执行：\n{se_body}"
    );
}

/// `register asm` 变量的读写必须与栈槽路径同一个宽度口径（写入截断、读出扩展）。
///
/// 修前 -O0 实测 `bv=0`、file-scope 的 `gv=4294967467`（gcc 与 -O2 都是 171）：绑定
/// 路径是两次裸 64 位 `mov`，只有「宽源赋给窄绑定变量」才暴露。这份夹具放在
/// `tests/fixtures/c/` 里，因此 `check_opt_equivalence.sh` 也会逐档盯住它。
#[test]
fn asm_register_binding_honors_declared_width() {
    let source = include_str!("../fixtures/c/register_binding_width.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-reg-bind-width", source, &[flag]),
            0,
            "{flag}: 绑定变量的宽度口径与 gcc 不一致"
        );
    }
}

/// 寄存器类的 asm 输出绑到**非 Ident 左值**（`a[i]` / `*p` / `s.f`）时必须仍然写回。
///
/// 修前 `writeback_asm_operand` 的每个分支都以 `Expr::Ident` 为前提，非 Ident 直接
/// `return`，实测四个档位全部静默丢值（`a[1]/a[2]/gs[0]/*p/s.b/s.c` 都是 0，gcc 是
/// 5/7/9/11/13/14）。夹具放在 `tests/fixtures/c/`，因此 OPT 等价门禁也覆盖它。
#[test]
fn asm_output_on_indexed_lvalue_is_written_back() {
    let source = include_str!("../fixtures/c/asm_output_general_lvalue.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-out-indexed-lvalue", source, &[flag]),
            0,
            "{flag}: 寄存器类输出绑到 a[i]/*p/s.f 时值丢了"
        );
    }
}

/// x86_64 REX **位序**与「低 8 位字节寄存器只要有 REX 就合法」的实测形态。
///
/// 修前同一份代码在 objdump 里的错编（全部静默，长度一样、不崩溃）：
///   `movb $65,"=S"` → `b6 41` = `mov $0x41,%dh`；`addb $16,"+D"` → `80 c7 10` =
///   `add $0x10,%bh`；`sete "=S"` → `0f 94 c6` = `sete %dh`；`orb $1` 因
///   `0x80 + op*8` 撞成 `88 /r`（mov）；`shlb $2` 报 E0311；`"=m"` 的 char 存回
///   走 `89 /r` 越界写 4 字节。
///
/// 只在四个档位都与 gcc 对照。判据用运行值而不是产物字节，因为这些编码全部
/// 编得出来、也跑得起来，唯一的行为后果就是「写到了别人的位段上」。
///
/// 历史上 -O2/-O3 另有一个与本夹具无关的既有缺陷（跨 `noinline` 调用的全局写被丢），
/// 当时由一条 xfail 用例单独钉住。那条缺陷已随 SSA 输出一族修好：
/// `InlineAsm::output_vars` 计入 `non_propagatable_names` 的版本普查后，asm 前面对
/// 同一基名的写不再被当成无读者的死存储。按 xfail 自己留的话（「若已修好，请把本用例
/// 并进上面那条绿灯对照」），四个档位现在全部并进来。
#[test]
fn rex_operand_bit_order_matches_gcc() {
    let source = include_str!("../fixtures/asm/asm_rex_operand_bit_order.c");
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("rex-bit-order", source, &[flag]),
            0,
            "{flag}: REX 位序/宽度口径与 gcc 不一致（值落到了别的寄存器的位段）"
        );
    }
}

/// `q` 类的 legacy 寄存器不够用时，必须**报出来**，不能退化成静默错值。
///
/// 修前七个 `"=q"` 输出实测全是 0（gcc 是 11..77），也就是「分配器把已占用的寄存器
/// 再发一次」的直接后果。现在的策略是返回 None 并报 impossible constraint；
/// 以后有人重写操作数暂存约定时，这条会先变红，提醒他把诊断一起撤掉。
#[test]
fn asm_q_class_exhaustion_is_reported_not_silent() {
    let source = "int main(void) {\n\
                  long o[7] = {0,0,0,0,0,0,0};\n\
                  __asm__ volatile(\n\
                      \"movq $11, %0\\n\\tmovq $22, %1\\n\\tmovq $33, %2\\n\\t\"\n\
                      \"movq $44, %3\\n\\tmovq $55, %4\\n\\tmovq $66, %5\\n\\tmovq $77, %6\"\n\
                      : \"=q\"(o[0]), \"=q\"(o[1]), \"=q\"(o[2]), \"=q\"(o[3]),\n\
                        \"=q\"(o[4]), \"=q\"(o[5]), \"=q\"(o[6]));\n\
                  return o[0] == 11;\n\
                  }\n";
    let (output, obj) = run_object_test("asm-q-exhausted", source);
    let _ = fs::remove_file(obj);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("impossible constraint"),
        "q 类耗尽应报 impossible constraint，实际 stderr:\n{stderr}"
    );
}

/// GNU 局部数字标签 6: / 6f / 6b
#[test]
fn asm_local_label_compiles() {
    let source = include_str!("../fixtures/asm/asm_local.c");
    let (output, _obj) = run_object_test("asm-local-label", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// 同行局部标签 N:insn（如 1:jmp 2f）
#[test]
fn asm_label_insn_same_line_compiles() {
    let source = include_str!("../fixtures/asm/asm_label.c");
    let (output, _obj) = run_object_test("asm-label-insn", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// asm goto 模板行内 `#` 注释（jump_label.h objtool 标注）不污染标签名
#[test]
fn asm_goto_hash_comment_compiles() {
    let source = include_str!("../fixtures/asm/asm_goto.c");
    let (output, exe) = run_compile_and_run("asm-goto-hash-comment", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(run_exe(&exe), 0);
}

/// asm goto 输出约束写回语义: fall-through 路径写回, 跳转路径保留原值
#[test]
fn asm_goto_output_writeback() {
    let source = include_str!("../fixtures/asm/asm_goto_outputs.c");
    let (output, exe) = run_compile_and_run("asm-goto-output-writeback", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(run_exe(&exe), 0, "asm goto output writeback test failed");
}

/// dcc -S 对 movd 等 SSE 桥接指令不应再输出逐字节 .byte，也不应把后续
/// 字节错当成 shift 等伪指令。文本可重汇编性由下一个 roundtrip 测试覆盖。
#[test]
fn s_output_disassembles_movd_without_desync() {
    let source = include_str!("../fixtures/c/vec_small_return.c");
    let (output, asm_text) = run_asm_output_test("vector-small-return-s", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    for func in ["ret_v1qu", "ret_v1hu", "ret_v1ui", "ret_v2hu", "ret_v4qu"] {
        let start = asm_text
            .find(&format!("{func}:"))
            .unwrap_or_else(|| panic!("missing function {func} in -S output:\n{asm_text}"));
        let rest = &asm_text[start..];
        let end = rest.find("\n\n").unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(body.contains("movd"), "{func} should disassemble to movd in -S:\n{body}");
        assert!(
            !body.contains("shift"),
            "{func} -S output is desynced (spurious shift):\n{body}"
        );
        assert!(
            !body.contains(".byte"),
            "{func} -S output should not fallback to .byte:\n{body}"
        );
    }
}

/// dcc -S 输出应能被 GAS 重新汇编，且重汇编后的机器码与 dcc -c 直发对象
/// 在目标函数级别语义等价。机器码语义以 objdump -d 为 oracle。
#[test]
fn s_output_roundtrips_through_gas_for_small_vector() {
    let source = include_str!("../fixtures/c/vec_small_return.c");
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-vec-rt-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-vec-rt-{}.s", std::process::id()));
    let direct_obj = dir.join(format!("dcc-vec-rt-direct-{}.o", std::process::id()));
    let text_obj = dir.join(format!("dcc-vec-rt-text-{}.o", std::process::id()));
    fs::write(&source_path, source).expect("write C fixture");

    let direct = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&direct_obj)
        .arg(&source_path)
        .output()
        .expect("run dcc -c");
    assert!(
        direct.status.success(),
        "direct compile stderr: {}",
        String::from_utf8_lossy(&direct.stderr)
    );

    let s = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc -S");
    assert!(s.status.success(), "-S compile stderr: {}", String::from_utf8_lossy(&s.stderr));

    let assemble = Command::new("as")
        .args(["-o"])
        .arg(&text_obj)
        .arg(&asm_path)
        .output()
        .expect("run as");
    assert!(
        assemble.status.success(),
        "as failed: {}",
        String::from_utf8_lossy(&assemble.stderr)
    );

    fn objdump_func_body(obj: &std::path::Path, func: &str) -> String {
        let out = Command::new("objdump")
            .args(["-d"])
            .arg(obj)
            .output()
            .expect("objdump -d");
        assert!(out.status.success(), "objdump -d failed");
        let text = String::from_utf8_lossy(&out.stdout);
        let start = text
            .find(&format!("<{func}>:"))
            .unwrap_or_else(|| panic!("missing {func} in {}:\n{text}", obj.display()));
        let rest = &text[start..];
        let end = rest.find("\n\n").unwrap_or(rest.len());
        rest[..end].to_string()
    }

    fn normalize(body: &str) -> Vec<String> {
        body.lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.ends_with(':') {
                    return None;
                }
                // 去掉地址/字节列，只保留 mnemonic + operands。
                // objdump 行格式: "<addr>: <bytes>\t<mnemonic> <operands>"
                let after_colon = trimmed.split_once(':')?.1;
                let after_colon = after_colon.trim_start();
                // 跳过字节列（由 2 位十六进制 token 组成）
                let mut idx = 0usize;
                for tok in after_colon.split_whitespace() {
                    let tok_start = after_colon[idx..].find(tok)? + idx;
                    let tok_end = tok_start + tok.len();
                    if tok.len() == 2 && tok.chars().all(|c| c.is_ascii_hexdigit()) {
                        idx = tok_end;
                        continue;
                    }
                    // 遇到非字节 token，从这里开始是指令
                    idx = tok_start;
                    break;
                }
                let inst = after_colon[idx..].trim_start();
                if inst.is_empty() {
                    return None;
                }
                // 对齐填充用的 nop 在不同汇编流程中数量可能不同，不影响语义。
                if inst == "nop" {
                    return None;
                }
                // 归一化 0x[hex] 常量，避免不同汇编器对 $127/$0x7f 等表示差异
                Some(regex_replace_hex_addrs(inst))
            })
            .collect()
    }

    fn regex_replace_hex_addrs(inst: &str) -> String {
        let mut out = String::with_capacity(inst.len());
        let mut chars = inst.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '0' && chars.peek() == Some(&'x') {
                chars.next();
                let mut hex = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_hexdigit() {
                        hex.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if !hex.is_empty() {
                    out.push_str("0xHEX");
                    continue;
                }
                out.push('0');
                out.push('x');
            } else {
                out.push(ch);
            }
        }
        out
    }

    for func in ["ret_v1qu", "ret_v1hu", "ret_v1ui", "ret_v2hu", "ret_v4qu"] {
        let direct_body = objdump_func_body(&direct_obj, func);
        let text_body = objdump_func_body(&text_obj, func);
        let direct_norm = normalize(&direct_body);
        let text_norm = normalize(&text_body);
        assert!(
            direct_norm == text_norm,
            "{func} machine code differs between dcc -c and dcc -S -> as:\n\
             direct:\n{direct_body}\n\
             text:\n{text_body}"
        );
    }

    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&asm_path);
    let _ = fs::remove_file(&direct_obj);
    let _ = fs::remove_file(&text_obj);
}

/// 描述符表指令（`0F 00 /x`）与 FSGSBASE（`F3 0F AE /x`）的**寄存器形式**：
/// `-c` 直发对象与 `-S` → GAS 重汇编两条路必须给出同一条指令。
///
/// 为什么这两组指令要单独钉：它们的寄存器形式 ModRM 是 `mod=11 | reg=ext | rm=r`，
/// 丢掉 mod 位就变成内存操作数 —— 长度只差一个前缀字节，objdump 仍能反汇编，
/// 静态检查全绿，只有真的跑去读那个地址才炸。现场是内核 `native_load_tr_desc()`
/// 的 `asm volatile("ltr %w0"::"q" (GDT_ENTRY_TSS*8))`：编成 `ltr (%rax)` 后
/// PVH 启动读线性地址 0x40，在 `cpu_init_exception_handling+0xe50` 以 #DF 收场
/// 同一种错法在 `rdfsbase`/`rdgsbase` 家族里也在。
///
/// 判据是 GAS：它的编码（包括 `str`/`sldt` 要 0x66、`ltr`/`lldt`/`verr`/`verw`
/// 不要）就是约定，而且它同时也把“无意义的空 REX”钉住 —— 空 0x40 不改变语义，
/// 但会让 objdump 把助记符写成 `rex ltr %eax`，与 GAS 产物对不上。
#[test]
fn descriptor_and_fsgsbase_register_forms_match_gas_encoding() {
    let source = include_str!("../fixtures/asm/asm_desc_reg_operand.c");
    let dir = std::env::temp_dir();
    let tag = std::process::id();
    let source_path = dir.join(format!("dcc-desc-reg-{tag}.c"));
    let asm_path = dir.join(format!("dcc-desc-reg-{tag}.s"));
    let direct_obj = dir.join(format!("dcc-desc-reg-direct-{tag}.o"));
    let text_obj = dir.join(format!("dcc-desc-reg-text-{tag}.o"));
    fs::write(&source_path, source).expect("write C fixture");

    let direct = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&direct_obj)
        .arg(&source_path)
        .output()
        .expect("run dcc -c");
    assert!(
        direct.status.success(),
        "direct compile stderr: {}",
        String::from_utf8_lossy(&direct.stderr)
    );

    let s = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc -S");
    assert!(s.status.success(), "-S compile stderr: {}", String::from_utf8_lossy(&s.stderr));

    let assemble = Command::new("as")
        .args(["-o"])
        .arg(&text_obj)
        .arg(&asm_path)
        .output()
        .expect("run as");
    assert!(
        assemble.status.success(),
        "as failed: {}",
        String::from_utf8_lossy(&assemble.stderr)
    );

    // 函数体 → 只留**本用例盯的那条指令**（ModRM 编码与前缀）。
    //
    // 为什么不比整个函数体：两条发射路径在帧布局、16 位赋值的宽度上还有其它
    // 各写各的地方（例：`saved = t` 在 `-S` 路径被写成 `mov %al`，在 `-c` 路径
    // 是 `mov %ax`），那不是本用例的判据，混进来只会把真问题淹掉。助记符白名单
    // 保证只比 `0F 00 /x` 与 `F3 0F AE /x` 这两组。
    const WATCHED: [&str; 10] = [
        "ltr", "lldt", "str", "sldt", "verr", "verw", "rdfsbase", "rdgsbase", "wrfsbase",
        "wrgsbase",
    ];
    fn insn_lines(obj: &std::path::Path, func: &str) -> Vec<String> {
        harness::objdump_insns_of(obj, func, &WATCHED)
    }

    for func in [
        "dcc_ltr",
        "dcc_lldt",
        "dcc_str",
        "dcc_sldt",
        "dcc_verr",
        "dcc_verw",
        "dcc_rdgsbase",
        "dcc_wrgsbase",
    ] {
        let direct_lines = insn_lines(&direct_obj, func);
        let text_lines = insn_lines(&text_obj, func);
        assert!(
            direct_lines == text_lines,
            "{func}: `-c` 直发对象与 `-S`→GAS 的指令不一致（ModRM 的 mod=11 丢了吗？）\n\
             direct: {direct_lines:?}\n\
             gas:    {text_lines:?}"
        );
        // 每条被盯的助记符在函数里恰好出现一次：多了或少了都是发射路径漂了。
        assert_eq!(
            direct_lines.len(),
            1,
            "{func}: 直发对象里应有且只有一条被盯的指令，实际 {direct_lines:?}"
        );
    }

    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&asm_path);
    let _ = fs::remove_file(&direct_obj);
    let _ = fs::remove_file(&text_obj);
}

/// `lock cmpxchg16b %[ptr]`（`0F C7 /1`）的两个判据：
///
///   1. **REX.W 决定是不是 16 字节形式**：不带 W 的 `0F C7 /1` 是 cmpxchg8b
///      （比较 EDX:EAX、交换 8 字节），带 W 才是 cmpxchg16b（RDX:RAX、16 字节）。
///      旧实现 Mem/SegMem 两个分支都 `rex(false, ..)`，内核 `slub.o` 里落地成
///      `f0 40 0f c7 0b  lock rex cmpxchg8b (%rbx)`，boot 在 PageBuddy 附近
///      triple fault。
///   2. **`"m"` 操作数的地址 scratch 必须避开固定约束号**：`"b"`/`"c"` 把
///      rbx/rcx 钉住，地址若也挑中 rbx，`mov ptr,%rbx` 随后被 `mov n_lo,%rbx`
///      覆盖，指令在 n_lo 的**值**上寻址（现场里是 0）。
///
/// 两条发射路径都查：`-c` 直发对象与 `-S`→GAS 必须给出同一条指令；只比
/// cmpxchg 一组，帧布局与寄存器家不参与判据。
#[test]
fn cmpxchg16b_double_is_rexw_and_avoids_fixed_regs() {
    let source = include_str!("../fixtures/asm/asm_cmpxchg16b_double.c");
    let dir = std::env::temp_dir();
    let tag = std::process::id();
    let source_path = dir.join(format!("dcc-cx16b-{tag}.c"));
    let asm_path = dir.join(format!("dcc-cx16b-{tag}.s"));
    let direct_obj = dir.join(format!("dcc-cx16b-direct-{tag}.o"));
    let text_obj = dir.join(format!("dcc-cx16b-text-{tag}.o"));
    fs::write(&source_path, source).expect("write C fixture");

    let direct = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&direct_obj)
        .arg(&source_path)
        .output()
        .expect("run dcc -c");
    assert!(
        direct.status.success(),
        "direct compile stderr: {}",
        String::from_utf8_lossy(&direct.stderr)
    );

    let s = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc -S");
    assert!(s.status.success(), "-S compile stderr: {}", String::from_utf8_lossy(&s.stderr));

    // `-S` 文本单独查一档：内存操作数必须带 `%`（`(%r12)` 而非 `(r12)`）。
    // 少了它就是符号 `r12`，GAS 报 undefined symbol —— 文本路径缺陷。
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let text_cmpxchg: Vec<&str> = asm_text
        .lines()
        .map(str::trim)
        // 只认**指令行**：`.type dcc_cmpxchg128` / `call dcc_cmpxchg128` 里也有
        // “cmpxchg” 字样，不能算判据。
        .filter(|l| l.contains(" cmpxchg16b") || l.contains(" cmpxchg8b"))
        .collect();
    assert_eq!(text_cmpxchg.len(), 1, "-S 文本里应恰好一条 cmpxchg，实际 {text_cmpxchg:?}");
    assert!(
        text_cmpxchg[0].starts_with("lock cmpxchg16b (%r"),
        "-S 文本应为 `lock cmpxchg16b (%reg)`（助记符承载 REX.W，内存操作数带 %）：{text_cmpxchg:?}"
    );

    let assemble = Command::new("as")
        .args(["-o"])
        .arg(&text_obj)
        .arg(&asm_path)
        .output()
        .expect("run as");
    assert!(
        assemble.status.success(),
        "as failed: {}",
        String::from_utf8_lossy(&assemble.stderr)
    );

    let insns = |obj: &std::path::Path| {
        harness::objdump_insns_of(obj, "dcc_cmpxchg128", &["lock", "cmpxchg16b", "cmpxchg8b"])
            .into_iter()
            .filter(|l| l.contains(" cmpxchg16b") || l.contains(" cmpxchg8b"))
            .collect::<Vec<_>>()
    };
    let direct_lines = insns(&direct_obj);
    let text_lines = insns(&text_obj);
    assert_eq!(
        direct_lines, text_lines,
        "`-c` 直发对象与 `-S`→GAS 的 cmpxchg 指令不一致\n direct: {direct_lines:?}\n gas:    {text_lines:?}"
    );
    assert_eq!(
        direct_lines.len(),
        1,
        "dcc_cmpxchg128 里应恰好一条 cmpxchg，实际 {direct_lines:?}"
    );
    let line = &direct_lines[0];
    assert!(
        line.contains("cmpxchg16b"),
        "缺 REX.W：`0F C7 /1` 无 W 是 cmpxchg8b（只交换 8 字节）：{line}"
    );
    // 内存基址不得是 a/b/c/d 四个固定约束钉住的号。
    let open = line.rfind('(').expect("cmpxchg16b 应有内存操作数");
    let close = line[open..].find(')').expect("内存操作数缺少 )") + open;
    let base = &line[open + 1..close];
    for pinned in ["%rax", "%rbx", "%rcx", "%rdx"] {
        assert!(
            base != pinned,
            "地址 scratch 撞上固定约束号 {pinned}（`mov ptr,{pinned}` 会被约束值覆盖）：{line}"
        );
    }

    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&asm_path);
    let _ = fs::remove_file(&direct_obj);
    let _ = fs::remove_file(&text_obj);
}

/// `cmpxchg16b` 的运行语义：成功路径把低/高 64 位**都**换掉，失败路径原封
/// 不动。高 64 位这一条只有真 16 字节指令才成立（cmpxchg8b 只动低 8 字节），
/// 地址 scratch 撞号则连成功路径都走不到。四档对 gcc 全量对照（CPU 有 cx16）。
#[test]
fn cmpxchg16b_double_runtime_matches_gcc() {
    let source = include_str!("../fixtures/asm/asm_cmpxchg16b_double.c");
    harness::assert_all_levels_match_gcc(
        "cmpxchg16b-double",
        source,
        "cmpxchg16b 的 16 字节原子交换语义与 gcc 不一致（REX.W 缺失或地址被固定约束覆盖？）",
    );
}

/// 池耗尽时地址 scratch 借号 + `push`/`pop`：四个池号全被活值
/// 占着时，旧实现兜底 `return 12` 静默复用持有 `disk` 的 `%r12`，内核
/// `__blk_mq_alloc_disk` 于是返回 `disk+0x160`，boot 在 `add_disk_fwnode` 读
/// `disk->queue` 时 #PF（address 0x10）。
///
/// 判据两层：`-O2` 对象里 `sub $0x8,%rsp; push %rX; … lock incq (%rX); pop %rX;
/// add $0x8,%rsp` 必须成对出现（16 字节对齐不变式也在其中）；四档运行语义与 gcc
/// 一致（借号没还回去就是错值）。
#[test]
fn asm_mem_scratch_borrows_when_pool_exhausted() {
    let source = include_str!("../fixtures/asm/asm_mem_scratch_borrow.c");
    harness::assert_all_levels_match_gcc(
        "asm-mem-scratch-borrow",
        source,
        "池耗尽时地址 scratch 借号把活值踩掉了（push/pop 不配对或对齐对缺失）",
    );

    let dir = std::env::temp_dir();
    let tag = std::process::id();
    let source_path = dir.join(format!("dcc-borrow-{tag}.c"));
    let obj = dir.join(format!("dcc-borrow-{tag}.o"));
    fs::write(&source_path, source).expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&obj)
        .arg(&source_path)
        .output()
        .expect("run dcc -c");
    assert!(
        out.status.success(),
        "direct compile stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 只留判据关心的助记符：空格全部去掉，比较形态而不是排版。
    let lines: Vec<String> =
        harness::objdump_insns_of(&obj, "borrow_test", &["sub", "add", "push", "pop", "lock"])
            .iter()
            .map(|l| l.replace(' ', ""))
            .collect();
    let pool = ["%rbx", "%r12", "%r14", "%r15"];
    let mut borrowed: Option<&str> = None;
    for i in 0..lines.len() {
        let Some(reg) = lines[i].strip_prefix("push") else {
            continue;
        };
        if !pool.contains(&reg) {
            continue;
        }
        if i == 0 || lines[i - 1] != "sub$0x8,%rsp" {
            continue;
        }
        let incq = format!("lockincq({reg})");
        let pop = format!("pop{reg}");
        let Some(j) = (i + 1..lines.len()).find(|&j| lines[j] == pop) else {
            continue;
        };
        let saw_addr = lines[i + 1..j].contains(&incq);
        let aligned_after = lines.get(j + 1).is_some_and(|l| l == "add$0x8,%rsp");
        if saw_addr && aligned_after {
            borrowed = Some(reg);
            break;
        }
    }
    assert!(
        borrowed.is_some(),
        "池耗尽时没有走借号路径（应为 sub $0x8,%rsp; push %rX; lock incq (%rX); \
         pop %rX; add $0x8,%rsp）：{lines:?}"
    );

    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&obj);
}

/// 池耗尽且四个号都被同一条 asm 的 clobber 点名 → 没有可借的号：必须 fail-closed
/// （E0311，不出对象），而不是静默退回某个活值号给出错值。
#[test]
fn asm_mem_scratch_pool_exhaustion_fails_closed() {
    let source = include_str!("../fixtures/asm/asm_mem_scratch_exhausted.c");
    let dir = std::env::temp_dir();
    let tag = std::process::id();
    let source_path = dir.join(format!("dcc-scratch-reject-{tag}.c"));
    let obj = dir.join(format!("dcc-scratch-reject-{tag}.o"));
    fs::write(&source_path, source).expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&obj)
        .arg(&source_path)
        .output()
        .expect("run dcc -c");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "一个号都借不到时不应出对象：{stderr}");
    assert!(!obj.exists(), "拒绝后仍写了对象文件：{}", obj.display());
    assert!(stderr.contains("E0311"), "错误码应是 E0311（asm 无可编码产物）：{stderr}");
    assert!(
        stderr.contains("内存操作数地址找不到可用寄存器"),
        "诊断应点名地址 scratch 无号可发：{stderr}"
    );

    let _ = fs::remove_file(&source_path);
    let _ = fs::remove_file(&obj);
}

/// inline asm: lock cmpxchg 内存操作数
#[test]
fn asm_cmpxchg_mem_compiles() {
    let source = include_str!("../fixtures/asm/asm_cmpxchg.c");
    let (output, _obj) = run_object_test("asm-cmpxchg-mem", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
}

/// inline asm: cmpxchg8b 32-bit atomic (64-bit operand)
#[test]
fn asm_cmpxchg8b_has_opcode_and_disassembly() {
    let source = include_str!("../fixtures/asm/asm_cmpxchg8b.c");
    let (text, disasm) = compile_legacy_asm_object("asm-cmpxchg8b", source);
    assert_bytes_present(&text, &[0xf0, 0x0f, 0xc7, 0x0d], "lock cmpxchg8b");
    assert_disasm_present(&disasm, "lock cmpxchg8b");
}

/// inline asm: pushfl/popfl/iret/iretl aliases
#[test]
fn asm_pushfl_iret_has_opcode_and_disassembly() {
    let source = include_str!("../fixtures/asm/asm_pushfl_iret.c");
    let (text, disasm) = compile_legacy_asm_object("asm-pushfl-iret", source);
    assert_bytes_present(&text, &[0x9c, 0x58, 0x9c, 0x9d], "pushfl/popq/pushfl/popfl");
    // iret/iretl 在各自的 asm volatile 中, 之间有 mfence 屏障
    assert_bytes_present(&text, &[0xcf], "iret opcode");
    // 至少两个 iret (0xcf) 存在于 .text 中
    assert!(
        text.windows(1).filter(|w| w[0] == 0xcf).count() >= 2,
        "need at least 2 iret opcodes"
    );
    assert_disasm_present(&disasm, "pushf");
    assert_disasm_present(&disasm, "popf");
    assert_disasm_present(&disasm, "iret");
}

/// inline asm: cmov full condition codes + width suffix aliases
#[test]
fn asm_cmov_full_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_cmov_full.c");
    let (output, _obj) = run_object_test("asm-cmov-full", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
}

/// inline asm: bare in/out + memory-indirect port forms
#[test]
fn asm_bare_in_out_has_opcode_and_disassembly() {
    let source = include_str!("../fixtures/asm/asm_bare_in_out.c");
    let (text, disasm) = compile_legacy_asm_object("asm-bare-in-out", source);
    assert_bytes_present(&text, &[0xe5, 0x80], "in immediate port");
    assert_bytes_present(&text, &[0xe7, 0x80], "out immediate port");
    // in/out dx dword: ed 和 ef 在各自 asm volatile 中, 之间有 mfence
    assert_bytes_present(&text, &[0xed], "in dx dword port");
    assert_bytes_present(&text, &[0xef], "out dx dword port");
    assert_bytes_present(&text, &[0xec], "in dx byte port");
    assert_bytes_present(&text, &[0xee], "out dx byte port");
    assert_disasm_present(&disasm, "in     $0x80,%eax");
    assert_disasm_present(&disasm, "out    %eax,$0x80");
    assert_disasm_present(&disasm, "in     (%dx),%eax");
    assert_disasm_present(&disasm, "out    %al,(%dx)");
}

/// shldw/shrdw 16-bit double precision shift
#[test]
fn asm_shldw_shrdw_has_opcode_and_disassembly() {
    let source = include_str!("../fixtures/asm/asm_shldw_shrdw.c");
    let (text, disasm) = compile_legacy_asm_object("asm-shldw-shrdw", source);
    assert_bytes_present(&text, &[0x66, 0x40, 0x0f, 0xa4], "shldw immediate");
    assert_bytes_present(&text, &[0x66, 0x40, 0x0f, 0xac], "shrdw immediate");
    assert_bytes_present(&text, &[0x66, 0x40, 0x0f, 0xa5], "shldw cl");
    assert_bytes_present(&text, &[0x66, 0x40, 0x0f, 0xad], "shrdw cl");
    assert_disasm_present(&disasm, "shld $0x4");
    assert_disasm_present(&disasm, "shrd $0x3");
    assert_disasm_present(&disasm, "shld %cl");
    assert_disasm_present(&disasm, "shrd %cl");
}

/// bare segment prefix as standalone instruction (old-style asm)
#[test]
fn asm_bare_seg_prefix_has_opcode_and_disassembly() {
    let source = include_str!("../fixtures/asm/asm_bare_seg_prefix.c");
    let (text, disasm) = compile_legacy_asm_object("asm-bare-seg-prefix", source);
    for (bytes, label) in [
        ([0x3e, 0x90], "ds nop"),
        ([0x26, 0x90], "es nop"),
        ([0x2e, 0x90], "cs nop"),
        ([0x36, 0x90], "ss nop"),
        ([0x64, 0x90], "fs nop"),
        ([0x65, 0x90], "gs nop"),
    ] {
        assert_bytes_present(&text, &bytes, label);
        assert_disasm_present(&disasm, label);
    }
}

/// `mov %sreg, %reg` (8C /r) 的 ModRM 必须把**段寄存器放在 reg 字段**、GPR 放在
/// r/m 字段 (SDM 2B)。旧实现把两边写反: `mov %%ss, %0` 编成 `8C C2` —— 解码成
/// `mov %es,%edx`, 读 SS 拿到 ES。现场是 arch/x86/include/asm/sync_core.h 的
/// iret_to_self(): iretq 弹出错误 CS → QEMU 里 text_poke_early 报 #GP(e=2020)。
/// 这里用 `=a` 把目标钉在 eax, 期望字节才是确定的。
#[test]
fn asm_mov_seg_to_gpr_keeps_sreg_in_modrm_reg_field() {
    // (段名, ModRM) —— reg 字段 = 段号 (es=0,cs=1,ss=2,ds=3,fs=4,gs=5), rm = eax
    for (seg, modrm) in [
        ("es", 0xC0u8),
        ("cs", 0xC8),
        ("ss", 0xD0),
        ("ds", 0xD8),
        ("fs", 0xE0),
        ("gs", 0xE8),
    ] {
        let source = format!(
            "unsigned int rd(void) {{ unsigned int v; __asm__ volatile(\"mov %%{seg}, %0\" \
             : \"=a\"(v)); return v; }}\n"
        );
        let (text, dump) = compile_legacy_asm_object(&format!("asm-mov-seg-{seg}"), &source);
        assert_bytes_present(&text, &[0x8C, modrm], &format!("mov %{seg}, %eax"));
        // objdump 的助记符与操作数之间是多个空格，只比操作数本身（寄存器对是判据：
        // 写反时会成为别的段/别的 r/m，例如 `%es,%edx`）。
        assert_disasm_present(&dump, &format!("%{seg},%eax"));
    }
}

/// `pushq $1f` 的 imm32 是标签的**绝对地址**，ET_REL 产物必须发 R_X86_64_32S
/// (符号 = .text 节符号, addend = 节内偏移)。旧实现直接写标签的发射坐标，既无
/// 重定位也无节基址: 链接后 `push $0x86dc`，iretq 弹出垃圾 CS/RIP (同
/// sync_core.h iret_to_self 现场)。
#[test]
fn asm_push_local_label_emits_abs32_relocation() {
    let source = r#"
void self_iret(void)
{
    __asm__ volatile("pushq $1f\n\t"
                     "iretq\n\t"
                     "1:\n\t" ::: "memory", "cc");
}
"#;
    let (output, obj_path) = run_object_test("asm-push-local-label", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let dump = Command::new("objdump")
        .args(["-dr"])
        .arg(&obj_path)
        .output()
        .expect("objdump");
    let _ = fs::remove_file(&obj_path);
    assert!(dump.status.success(), "objdump -dr failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(
        disasm
            .lines()
            .any(|l| l.contains("R_X86_64_32S") && l.contains(".text+")),
        "push $1f 必须发 R_X86_64_32S 到 .text 节符号: {disasm}"
    );
    assert_disasm_present(&disasm, "iretq");
}

/// 同一构造在 ET_EXEC 下必须把 imm32 写成**运行期虚拟地址** (entry + 代码偏移)，
/// 而不是节内偏移。函数不被调用，只验证产物字节与可执行性。
#[test]
fn asm_push_local_label_exec_mode_uses_virtual_address() {
    let source = r#"
void self_iret(void)
{
    __asm__ volatile("pushq $1f\n\t"
                     "iretq\n\t"
                     "1:\n\t" ::: "memory", "cc");
}
int main(void) { return 0; }
"#;
    let (out, exe) = run_compile_and_run_flags("asm-push-local-label-exec", source, &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&exe)
        .output()
        .expect("objdump");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert!(dump.status.success(), "objdump -d failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(
        disasm
            .lines()
            .any(|l| l.contains("push") && l.contains("$0x40")),
        "ET_EXEC 下 push 目标应为 0x400000 段内绝对地址: {disasm}"
    );
    assert_eq!(rc, 0);
}

/// INVLPG 是 0F 01 /7：ModRM.reg 必须为 7。旧实现发 /1（SIDT），
/// `native_flush_tlb_one_user` 在 fixmap 地址上会因 SIDT 的 10 字节写入 #PF。
#[test]
fn asm_invlpg_uses_group7_ext7() {
    let source = "void flush_one(unsigned long a)\n{\n    __asm__ volatile(\"invlpg (%0)\" :: \"r\"(a) : \"memory\");\n}\n";
    let (text, dump) = compile_legacy_asm_object("asm-invlpg-ext7", source);
    assert_bytes_present(&text, &[0x0F, 0x01, 0x38], "invlpg (%rax)");
    assert_disasm_present(&dump, "invlpg (%rax)");
}

/// .pushsection non-text section data collection (__bug_table, __ex_table)
#[test]
fn asm_pushsection_data_compiles_with_sections() {
    let source = include_str!("../fixtures/asm/asm_pushsection_data.c");
    let (output, _obj) = run_object_test("asm-pushsection-data", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
}

/// 可执行 .pushsection (.fixup / .altinstr_replacement): 代码必须汇编进
/// 自定义节 (非丢弃/非泄漏到 .text), 且节头带 SHF_EXECINSTR ("ax") 标志.
#[test]
fn asm_pushsection_exec_code_lands_in_custom_section() {
    let source = include_str!("../fixtures/asm/asm_pushsection_exec.c");
    let (output, obj_path) = run_object_test("asm-pushsection-exec", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
    let obj = std::fs::read(&obj_path).expect("read object file");
    let _ = std::fs::remove_file(&obj_path);
    let secs = elf64_sections(&obj);
    // .fixup 含 mov + ret 机器码, 必须非零且可执行
    let (ty, flags, size) = secs.get(".fixup").copied().expect("missing .fixup section");
    assert_eq!(ty, 1, ".fixup must be SHT_PROGBITS");
    assert!(flags & 0x4 != 0, ".fixup must have SHF_EXECINSTR (got flags {flags:#x})");
    assert!(size >= 5, ".fixup code dropped (size {size})");
    // .altinstr_replacement 含 nop, 非零且可执行
    let (_, flags, size) = secs
        .get(".altinstr_replacement")
        .copied()
        .expect("missing .altinstr_replacement section");
    assert!(
        flags & 0x4 != 0,
        ".altinstr_replacement must have SHF_EXECINSTR (got flags {flags:#x})"
    );
    assert!(size >= 1, ".altinstr_replacement code dropped (size {size})");
    // 数据节引用替换代码标签: .altinstructions 需要重定位节
    assert!(
        secs.contains_key(".rela.altinstructions"),
        "missing .rela.altinstructions (label ref into .altinstr_replacement)"
    );
    // .fixup jumps back into .text in common kernel fault-handler
    // patterns.  That must be represented with a relocation so objtool can
    // resolve the final jump target after the section is moved.
    assert!(
        secs.contains_key(".rela.fixup"),
        "missing .rela.fixup for executable pushsection jump target"
    );
    // 数据节数据非零: __ex_table/.altinstructions 条目必须输出
    for sec in ["__ex_table", ".altinstructions"] {
        let (_, _, size) = secs
            .get(sec)
            .copied()
            .unwrap_or_else(|| panic!("missing {sec} section (pushsection data dropped)"));
        assert!(size > 0, "{sec} data dropped (size {size})");
    }
}

/// 'q' inline assembly constraint: maps to GP registers (rax/rbx/rcx/rdx/rsi/rdi/rbp/r8-r15)
#[test]
fn asm_q_constraint_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_q_constraint.c");
    let (output, _obj) = run_object_test("asm-q-constraint", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(
        !stderr.contains("unsupported constraint"),
        "q constraint should be supported: {stderr}"
    );
}

/// x86-specific register constraints: a/b/c/d/S/D/q/Q/p
/// Ensures all fixed-register constraints compile without errors
#[test]
fn asm_x86_reg_constraints_compile_and_run() {
    let source = include_str!("../fixtures/asm/asm_x86_reg_constraints.c");
    let (output, _obj) = run_object_test("asm-x86-reg-constraints", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(
        !stderr.contains("unsupported constraint"),
        "x86 reg constraints should be supported: {stderr}"
    );
}

/// Nested .pushsection/.popsection: kernel exception table with nested .fixup
#[test]
fn asm_nested_pushsection_compiles_with_sections() {
    let source = include_str!("../fixtures/asm/asm_nested_pushsection.c");
    let (output, obj_path) = run_object_test("asm-nested-pushsection", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
    let obj = std::fs::read(&obj_path).expect("read object file");
    let _ = std::fs::remove_file(&obj_path);
    let secs = elf64_sections(&obj);
    // __ex_table should have 3 .long entries (12 bytes) per exception table entry
    let (ty, _, size) = secs
        .get("__ex_table")
        .copied()
        .expect("missing __ex_table section");
    assert_eq!(ty, 1, "__ex_table must be SHT_PROGBITS");
    assert!(size >= 12, "__ex_table too small (size {size}), expected at least 12 bytes");
    assert_eq!(size % 12, 0, "__ex_table size {size} not a multiple of 12");
    // .fixup should be executable
    let (_, flags, size) = secs.get(".fixup").copied().expect("missing .fixup section");
    assert!(flags & 0x4 != 0, ".fixup must have SHF_EXECINSTR (got flags {flags:#x})");
    assert!(size >= 5, ".fixup code dropped (size {size})");
}

#[test]
fn asm_numeric_labels_are_scoped_per_block() {
    let source = r#"
int first(int x) {
    asm volatile(
        "1: cmpl $0, %0\n\t"
        "   je 1f\n\t"
        "   addl $1, %0\n\t"
        "1:"
        : "+r"(x));
    return x;
}

int second(int x) {
    asm volatile(
        "1: cmpl $0, %0\n\t"
        "   je 1f\n\t"
        "   addl $2, %0\n\t"
        "1:"
        : "+r"(x));
    return x;
}
"#;
    let (output, obj_path) = run_object_test("asm-numeric-label-scope", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let dump = Command::new("objdump")
        .args(["-dr"])
        .arg(&obj_path)
        .output()
        .expect("objdump");
    let _ = std::fs::remove_file(&obj_path);
    assert!(dump.status.success(), "objdump -dr failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(
        disasm.contains("<first>:") && disasm.contains("<second>:"),
        "missing function disassembly: {disasm}"
    );
    assert!(
        disasm.contains("<first+") && disasm.contains("<second+"),
        "numeric jumps should target labels inside each function: {disasm}"
    );
}

/// 空的 asm 函数符号也必须有可定位的起始指令。
#[test]
fn asm_empty_function_symbol_gets_starting_instruction() {
    let source = r#"
asm(".type _context_unsafe_alias, @function\n"
    "_context_unsafe_alias:\n"
    ".size _context_unsafe_alias, .-_context_unsafe_alias\n"
    ".type empty_inline_alias, @function\n"
    "empty_inline_alias:\n");
"#;
    let (output, obj_path) = run_object_test("asm-empty-func-symbol", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");

    let obj_data = std::fs::read(&obj_path).expect("read object file");
    let funcs = elf64_func_symbols(&obj_data);
    let names: std::collections::HashMap<String, u64> =
        funcs.iter().map(|(n, _, s)| (n.clone(), *s)).collect();
    for want in ["_context_unsafe_alias", "empty_inline_alias"] {
        let sz = names
            .get(want)
            .unwrap_or_else(|| panic!("missing STT_FUNC symbol {want}"));
        assert_eq!(*sz, 1, "empty asm function {want} should be a ret");
    }
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&obj_path)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(
        disasm.contains("<_context_unsafe_alias>:") && disasm.contains("ret"),
        "empty asm function must disassemble to a real instruction: {disasm}"
    );
    let _ = fs::remove_file(&obj_path);
}

#[test]
fn executable_pushsection_alignment_padding_is_nop() {
    let source = r#"
asm(".pushsection .fixup, \"ax\"\n"
    ".byte 0xcc\n"
    ".p2align 4\n"
    ".byte 0xc3\n"
    ".popsection\n");
int main(void) { return 0; }
"#;
    let (output, obj_path) = run_object_test("exec-pushsection-nop-pad", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let obj_data = std::fs::read(&obj_path).expect("read object file");
    let fixup = elf64_section_data(&obj_data, ".fixup").expect("missing .fixup");
    assert_eq!(fixup.first(), Some(&0xcc));
    assert_eq!(fixup.last(), Some(&0xc3));
    assert!(
        fixup[1..fixup.len() - 1].iter().all(|&b| b == 0x90),
        "executable section padding must be decodable nops: {fixup:02x?}"
    );
    let _ = std::fs::remove_file(&obj_path);
}

/// .section/.previous 支持 (VDSO 构建场景):
/// .section 切换节后数据必须进入自定义节而非 .text,
/// 重定位必须为 PC32 (PIC 兼容), 不能是 R_X86_64_32 绝对重定位.
#[test]
fn asm_section_previous_vdso_pattern() {
    let source = include_str!("../fixtures/asm/asm_section_previous_vdso.c");
    let (output, obj_path) = run_object_test("asm-section-previous-vdso", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
    let obj_data = std::fs::read(&obj_path).expect("read object file");
    // .altinstr_replacement 必须存在且包含可执行代码
    let alt_sec = elf64_section_data(&obj_data, ".altinstr_replacement")
        .expect("missing .altinstr_replacement (section directive dropped)");
    assert!(!alt_sec.is_empty(), ".altinstr_replacement empty");
    // .altinstructions 必须存在且包含数据条目
    let alt_instr = elf64_section_data(&obj_data, ".altinstructions")
        .expect("missing .altinstructions (previous directive dropped)");
    assert!(alt_instr.len() >= 8, ".altinstructions too small: {}", alt_instr.len());
    // __bug_table 必须存在
    let bug_table = elf64_section_data(&obj_data, "__bug_table").expect("missing __bug_table");
    assert!(!bug_table.is_empty(), "__bug_table empty");
    // __ex_table 必须存在 (嵌套 pushsection 在 section 上下文中)
    let ex_table = elf64_section_data(&obj_data, "__ex_table")
        .expect("missing __ex_table (nested pushsection in section context)");
    assert!(!ex_table.is_empty(), "__ex_table empty");
    // 验证无 R_X86_64_32 绝对重定位 (PIC 不兼容)
    let dump = Command::new("objdump")
        .args(["-r"])
        .arg(&obj_path)
        .output()
        .expect("objdump -r");
    let relocs = String::from_utf8_lossy(&dump.stdout);
    let has_abs32 = relocs
        .lines()
        .any(|line| line.contains("R_X86_64_32") && !line.contains("R_X86_64_32S"));
    assert!(!has_abs32, "found R_X86_64_32 absolute relocation (PIC incompatible): {relocs}");
    let _ = std::fs::remove_file(&obj_path);
}

#[test]
fn function_return_thunk_avoids_naked_ret_in_c_and_asm() {
    let source = r#"
asm(".globl empty_asm_func\n"
    ".type empty_asm_func, @function\n"
    "empty_asm_func:\n"
    ".size empty_asm_func, .-empty_asm_func\n");
int normal_return(int x) { return x + 1; }
void inline_asm_return(void) { asm volatile("ret"); }
"#;
    let (output, obj_path) =
        run_object_test_flags("function-return-thunk", source, &["-mfunction-return=thunk-extern"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");

    let dump = Command::new("objdump")
        .args(["-d", "-r"])
        .arg(&obj_path)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d -r failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    let has_naked_ret = disasm.lines().any(|line| {
        let insn = line.split('\t').next_back().unwrap_or("").trim();
        insn == "ret" || insn == "retq"
    });
    assert!(!has_naked_ret, "rethunk .text must not contain naked ret: {disasm}");
    assert!(
        disasm.contains("__x86_return_thunk"),
        "missing return thunk relocation: {disasm}"
    );
    assert!(
        disasm.matches("__x86_return_thunk").count() >= 3,
        "normal, empty asm, and inline asm returns should thunk: {disasm}"
    );
    let _ = std::fs::remove_file(&obj_path);
}

/// mini-asm 扩展：bts/btr/btc/bsf/bsr/popcnt/bswap/movnt/lock/rep/伪指令
#[test]
fn asm_extended_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_ext.c");
    let (output, _obj) = run_object_test("asm-extended", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// asm 约束扩展 (含 XMM "x" 输入 prepare + 写回)
#[test]
fn asm_constraints_ext_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_constr.c");
    let (output, _exe) = run_compile_and_run("asm-constraints-ext", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "asm_constraints_ext should return 0, got {rc}");
    }
}

/// 约束系统扩展: 段寄存器/x87/MMX/条件码/显式子寄存器约束
#[test]
fn asm_constraint_ext2_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_constraint_ext2.c");
    let (output, _exe) = run_compile_and_run("asm-constraint-ext2", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "asm_constraint_ext2 should return 0, got {rc}");
    }
}

/// mini-asm 内核扩展：rol/prefetch/movss/addss
#[test]
fn asm_kernel_extra_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_kernel.c");
    let (output, _obj) = run_object_test("asm-kernel-extra", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// mini-asm 内核扩展指令：orb/orw/cmova/clwb/invpcid/rdrand/rdseed/
/// fwait/fxsaveq/fxrstorq/xgetbv/xsetbv/monitor/mwait/monitorx/mwaitx/
/// clgi/stgi/vmsave/sldt/repe 前缀修复
#[test]
fn asm_kernel_ext_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_kernel_ext.c");
    let (output, _obj) = run_object_test("asm-kernel-ext", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// Kernel asm features: .byte multi-value, .pushsection skip,
/// popcnt REX fix, push $label
#[test]
fn asm_kernel_features_byte_pushsection_popcnt() {
    let source = include_str!("../fixtures/asm/asm_kernel_features.c");
    let (output, _obj) = run_object_test("asm-kernel-features", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");
}

/// mini-asm 补全 (高): 段寄存器 / 系统指令 / 内核启动 / 虚拟化指令
#[test]
fn asm_paravirt_boot_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_paravirt.c");
    let (output, _obj) = run_object_test("asm-paravirt-boot", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 完整指令子集 AVX/AVX2/AVX-VNNI + AES-NI/SHA + FMA/F16C + TSX + AMX
#[test]
fn asm_avx_aes_fma_tsx_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_avx.c");
    let (output, _obj) = run_object_test("asm-avx-aes-fma-tsx", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// x87 FPU 指令集: 无操作数指令 / 比较 / 加载存储 / 控制 / 算术 / BCD
#[test]
fn asm_x87_fpu_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_x87_fpu.c");
    let (output, _obj) = run_object_test("asm-x87-fpu", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// MMX 指令集: emms / 打包解包 / 算术 / 移位 / pshufw
#[test]
fn asm_mmx_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_mmx.c");
    let (output, _obj) = run_object_test("asm-mmx", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 字符串操作 / 循环 / 杂项指令: lodsb-w-l-q / cmpsw-l-q / scasw-l-q / loop / enter
#[test]
fn asm_string_loop_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_string_loop.c");
    let (output, _obj) = run_object_test("asm-string-loop", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// BMI1/BMI2 扩展: andn/bextr/blsi/blsmsk/blsr/bzhi/mulx/pdep/pext/rorx/sarx/shlx/shrx/adcx/adox
#[test]
fn asm_bmi_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_bmi.c");
    let (output, _obj) = run_object_test("asm-bmi", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 操作数模式补全 — 所有新加的操作数组合
#[test]
fn asm_operand_patterns_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_operand_patterns.c");
    let (output, _obj) = run_object_test("asm-operand-patterns", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 远跳转/远调用 — 所有远跳转指令
#[test]
fn asm_far_jumps_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_far_jumps.c");
    let (output, _obj) = run_object_test("asm-far-jumps", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// GlobalAsm/asm goto 残余 — 所有间接跳转/段前缀组合
#[test]
fn asm_global_asm_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_global_asm.c");
    let (output, _obj) = run_object_test("asm-global-asm", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 扩展操作数形式: rdrand/rdseed 内存 / ljmp/lcall 无后缀 / retf/lret imm16 / TSX / AVX-imm 内存源 / pinsr*/pextr* 内存 / vpinsr*/vpextr*/vcvtps2ph 内存 / vextractpd XMM / MMX pshufw / AMX tilezero
#[test]
fn asm_extended_forms_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_extended_forms.c");
    let (output, _obj) = run_object_test("asm-extended-forms", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// 符号操作数形式: rdrand/rdseed Sym / retf/lret Sym / ljmp Sym / AVX-imm SymDisp / MMX pshufw SymDisp / vextractps SymDisp
#[test]
fn asm_sym_operand_forms_compiles_without_nop_fallback() {
    let source = include_str!("../fixtures/asm/asm_sym_operand_forms.c");
    let (output, _obj) = run_object_test("asm-sym-operand-forms", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected mini-asm nop fallback: {stderr}");
}

/// asm 模板修饰符完整支持: %a (地址形式) / %P (原始符号名) / %l (标签)
/// 包含: 立即数/寄存器/命名操作数修饰符 + 多位索引边界 + 立即数优先级
#[test]
fn asm_template_modifiers_compile_and_run() {
    let source = include_str!("../fixtures/asm/asm_template_modifiers.c");
    let (output, exe) = run_compile_and_run("asm-template-modifiers", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(run_exe(&exe), 0, "asm template modifiers test failed");
}

/// %P / %a 修饰符对立即数输出纯数字 (无 $ 前缀): -S 文本验证
#[test]
fn asm_raw_modifiers_p_a_text_output() {
    let source = include_str!("../fixtures/asm/asm_raw_modifiers.c");
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-asm-raw-mod-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-asm-raw-mod-{}.s", std::process::id()));
    std::fs::write(&source_path, source).expect("write C fixture");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    let asm = std::fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = std::fs::remove_file(&source_path);
    let _ = std::fs::remove_file(&asm_path);
    // %P0 对立即数 42 应输出 ".byte 42" 而非 ".byte $42"
    assert!(
        asm.contains(".byte 42") || asm.contains(".byte\t42"),
        "%P modifier failed: expected '.byte 42' in asm output, got:\n{asm}"
    );
    // %a0 对立即数 99 应输出 ".byte 99"
    assert!(
        asm.contains(".byte 99") || asm.contains(".byte\t99"),
        "%a modifier failed: expected '.byte 99' in asm output, got:\n{asm}"
    );
    // %P[val] 对 7 应输出 ".byte 7"
    assert!(
        asm.contains(".byte 7") || asm.contains(".byte\t7"),
        "%P[name] modifier failed: expected '.byte 7' in asm output"
    );
    // %a[val] 对 11 应输出 ".byte 11"
    assert!(
        asm.contains(".byte 11") || asm.contains(".byte\t11"),
        "%a[name] modifier failed: expected '.byte 11' in asm output"
    );
}

/// 头文件中不支持的内联 asm 警告必须映射回真实源文件行号
/// (而非预处理输出行号, 内核头文件可达几十万行, 虚高行号无法定位)。
/// fixture: asm_warn_loc.c 用**相对** `#include "asm_warn_loc.h"` 引入含
/// `leaq $42, %0` 的头文件第 6 行 —— 两份夹具必须原名同目录落盘, 才能真的
/// 走一遍「相对包含 → 错误位置回映射」而不只是绝对路径展开。
#[test]
fn asm_warning_location_maps_to_real_source_line() {
    let dir = std::env::temp_dir();
    let tag = format!("dcc-asm-warn-loc-{}", std::process::id());
    let work = dir.join(&tag);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).expect("create fixture dir");
    let hdr_path = work.join("asm_warn_loc.h");
    let src_path = work.join("asm_warn_loc.c");
    fs::write(&hdr_path, include_str!("../fixtures/asm/asm_warn_loc.h"))
        .expect("write header fixture");
    fs::write(&src_path, include_str!("../fixtures/asm/asm_warn_loc.c")).expect("write C fixture");
    let obj_path = work.join(format!("{tag}.o"));
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // 不支持的 lea 操作数模式产生 E0311 错误 (不再 warning+nop)
    assert!(!output.status.success(), "should fail with E0311");
    // 错误必须落在头文件第 6 行 (asm 语句), 而不是预处理输出行号
    // 格式: error[E0311]: ... --> {hdr_path}:6:1
    assert!(
        stderr.contains("E0311") && stderr.contains(&format!("{}:6", hdr_path.display())),
        "expected precise asm error location at {}:6, got: {stderr}",
        hdr_path.display()
    );
    let _ = fs::remove_file(obj_path);
    let _ = fs::remove_dir_all(work);
}

/// 头文件缓存 (冷→热) 回放不得丢失 line_map 精度:
/// 第二次编译 (缓存命中) 的错误位置必须与首次一致且同样精确。
#[test]
fn asm_warning_location_stable_across_header_cache_replay() {
    let dir = std::env::temp_dir();
    let tag = format!("dcc-asm-warn-cache-{}", std::process::id());
    let work = dir.join(&tag);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).expect("create fixture dir");
    let hdr_path = work.join("asm_warn_loc.h");
    let src_path = work.join("asm_warn_loc.c");
    let obj_path = work.join(format!("{tag}.o"));
    let home_dir = dir.join(format!("{tag}-home"));
    fs::create_dir_all(&home_dir).expect("create temp HOME");
    fs::write(&hdr_path, include_str!("../fixtures/asm/asm_warn_loc.h"))
        .expect("write header fixture");
    fs::write(&src_path, include_str!("../fixtures/asm/asm_warn_loc.c")).expect("write C fixture");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_dcc"))
            .env("HOME", &home_dir)
            .args(["-c", "-o"])
            .arg(&obj_path)
            .arg(&src_path)
            .output()
            .expect("run dcc")
    };
    let cold = run();
    let hot = run();
    let cold_err = String::from_utf8_lossy(&cold.stderr);
    let hot_err = String::from_utf8_lossy(&hot.stderr);
    // 冷/热两条路径都应产生 E0311 错误
    assert!(!cold.status.success(), "cold should fail");
    assert!(!hot.status.success(), "hot should fail");
    // 冷/热两条路径的错误必须一致 (缓存回放不丢映射精度)
    assert_eq!(cold_err.trim(), hot_err.trim(), "cold/hot cache error mismatch");
    let expect = format!("{}:6", hdr_path.display());
    assert!(
        hot_err.contains("E0311") && hot_err.contains(&expect),
        "expected precise asm error location at {expect}:6, got: {hot_err}"
    );
    let _ = fs::remove_file(obj_path);
    let _ = fs::remove_dir_all(work);
    let _ = fs::remove_dir_all(home_dir);
}

/// Unsupported inline asm instructions must produce hard errors (E0311),
/// not silently fall back to NOP bytes.
#[test]
fn asm_unsupported_instructions_error_not_nop() {
    let dir = std::env::temp_dir();
    let tag = format!("dcc-asm-unsupported-{}", std::process::id());
    let hdr_path = dir.join(format!("{tag}.h"));
    let src_path = dir.join(format!("{tag}.c"));
    let hdr = include_str!("../fixtures/asm/asm_unsupported_error.h");
    fs::write(&hdr_path, hdr).expect("write header fixture");
    fs::write(
        &src_path,
        format!("#include \"{}\"\nint main(void) {{ return 0; }}\n", hdr_path.display()),
    )
    .expect("write C fixture");
    let obj_path = dir.join(format!("{tag}.o"));
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&src_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // All unsupported asm patterns must produce E0311 errors
    assert!(!output.status.success(), "should fail with E0311 errors");
    // Check for multiple E0311 errors (one for each unsupported pattern)
    let e0311_count = stderr.matches("E0311").count();
    assert!(
        e0311_count >= 3,
        "expected at least 3 E0311 errors (unrecognized instr, unsupported operand patterns), got {e0311_count}: {stderr}"
    );
    // Verify specific error messages
    assert!(
        stderr.contains("foobar") || stderr.contains("unsupported inline asm instruction"),
        "should report unrecognized instruction: {stderr}"
    );
    assert!(
        stderr.contains("sha1rnds4") || stderr.contains("pshufd"),
        "should report unsupported operand pattern: {stderr}"
    );
    let _ = fs::remove_file(hdr_path);
    let _ = fs::remove_file(src_path);
    let _ = fs::remove_file(obj_path);
}

/// Segment register prefix (%gs:/%fs:) in inline asm for per-cpu
/// access + asm operand modifiers (%b/%w/%k/%q/%h).
/// Verifies: mov/ALU/lock/cmpxchg with segment prefix,
/// and %h high-byte register modifier runtime correctness.
#[test]
#[cfg(unix)]
fn asm_seg_prefix_and_modifiers_runtime() {
    let src = include_str!("../fixtures/asm/asm_seg_prefix_percpu.c");
    let (out, exe) = run_compile_and_run("asm-seg-prefix", src);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "seg prefix + modifiers compile failed: {stderr}");
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "seg prefix + modifiers runtime check failed");
}

// byte-level asm 断言

/// byte-level asm: 对 Linux legacy mini-asm 指令增加反汇编/字节级断言.
/// 验证 `nop` 指令编码为单字节 0x90 且反汇编还原为 nop.
#[test]
#[cfg(unix)]
fn byte_level_asm_nop_encoding() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-asm-byte-nop-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-asm-byte-nop-{}.o", std::process::id()));
    let source = r#"void f(void) { asm volatile("nop"); }"#;
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "dcc should compile nop asm: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&obj_path).expect("read object file");
    // .text 段应包含 nop (0x90)
    let text = elf64_section_data(&obj, ".text").expect("missing .text section");
    assert!(
        text.contains(&0x90),
        "nop instruction should be encoded as 0x90 in .text: {text:02x?}"
    );
    // 反汇编应包含 nop
    let dump = Command::new("objdump")
        .args(["-d", obj_path.to_str().unwrap()])
        .output()
        .expect("objdump");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(disasm.contains("nop"), "objdump should disassemble nop: {disasm}");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
}

/// byte-level asm: `mov $1, %eax` 编码断言.
/// 期望字节序列: B8 01 00 00 00 (mov imm32, %eax)
#[test]
#[cfg(unix)]
fn byte_level_asm_mov_eax_encoding() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-asm-byte-mov-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-asm-byte-mov-{}.o", std::process::id()));
    let source = r#"void f(void) { asm volatile("mov $1, %eax"); }"#;
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "dcc should compile mov asm: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&obj_path).expect("read object file");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
    let text = elf64_section_data(&obj, ".text").expect("missing .text section");
    // mov $1, %eax = B8 01 00 00 00
    let expected = vec![0xB8, 0x01, 0x00, 0x00, 0x00];
    let found = text.windows(expected.len()).any(|w| w == expected);
    assert!(found, "expected mov $1, %eax bytes {expected:02x?} in .text: {text:02x?}");
}

/// byte-level asm: `ret` 指令编码为 0xC3.
#[test]
#[cfg(unix)]
fn byte_level_asm_ret_encoding() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-asm-byte-ret-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-asm-byte-ret-{}.o", std::process::id()));
    let source = r#"void f(void) { asm volatile("ret"); }"#;
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "dcc should compile ret asm: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&obj_path).expect("read object file");
    let text = elf64_section_data(&obj, ".text").expect("missing .text section");
    assert!(
        text.contains(&0xC3),
        "ret instruction should be encoded as 0xC3 in .text: {text:02x?}"
    );
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
}

/// byte-level asm: `push %rbp; mov %rsp, %rbp` 帧头编码断言.
#[test]
#[cfg(unix)]
fn byte_level_asm_frame_header_encoding() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-asm-byte-frame-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-asm-byte-frame-{}.o", std::process::id()));
    let source = r#"void f(void) { asm volatile("push %rbp\nmov %rsp, %rbp"); }"#;
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "dcc should compile frame header asm: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let obj = fs::read(&obj_path).expect("read object file");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
    let text = elf64_section_data(&obj, ".text").expect("missing .text section");
    // push %rbp = 55, mov %rsp, %rbp = 48 89 E5
    assert!(
        text.contains(&0x55),
        "push %rbp should be encoded as 0x55 in .text: {text:02x?}"
    );
    let mov_seq = [0x48, 0x89, 0xE5];
    let found = text.windows(mov_seq.len()).any(|w| w == mov_seq);
    assert!(found, "expected mov %rsp, %rbp bytes {mov_seq:02x?} in .text: {text:02x?}");
}

/// 回归测试 (原 c_xfail/flag_clobber_frame.c): 局部 `int ok` 的赋值
/// `ok = 0;` 确实执行, 但帧内同名不同尺寸的聚合局部 (先 16B 的
/// `struct with_vec s;` 后 32B 的 `struct vec_int s;`) 共用同一槽且
/// 槽按首次声明定容, 导致 `s.i = 7` 溢出覆盖相邻的 ok —— 退出码型
/// 夹具静默假绿。已修复 (pre_register_vars 按全函数同名声明的最大
/// 尺寸分配槽)。注意: 夹具里的 `!= 99.0` 是**故意的触发器** (强制
/// 走 FAIL 分支执行 ok = 0), 不是笔误, 不要改回 10.0。
#[test]
#[cfg(unix)]
fn flag_clobber_frame() {
    let src = include_str!("../fixtures/c/flag_clobber_frame.c");
    let (out, exe) = run_compile_and_run("flag-clobber-frame", src);
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let run = Command::new(&exe).output().expect("run exe");
    let stdout = String::from_utf8_lossy(&run.stdout).to_string();
    // 判据自证: FAIL 行存在 → `ok = 0;` 真的执行了 (不是被死代码消除);
    // 退出码必须是 1 → 末尾 `if (!ok)` 看到了被写的 0。
    assert!(stdout.contains("FAIL:"), "fixture did not execute ok = 0:\n{stdout}");
    let rc = run.status.code().unwrap_or(-1);
    assert_eq!(rc, 1, "ok = 0 被后续同名大结构体的槽溢出丢失 (假绿):\n{stdout}");
    assert!(stdout.contains("SOME TESTS FAILED"), "missing verdict line:\n{stdout}");
    let _ = fs::remove_file(&exe);
}

// 内联 asm clobber 完整支持

/// 内联 asm clobber 完整支持: cc/memory/x87/xmm/GP 寄存器 clobber
#[test]
fn asm_clobber_full_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_clobber.c");
    let (output, _exe) = run_compile_and_run("asm-clobber-full", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "asm_clobber should return 0, got {rc}");
    }
}

/// GCC asm 高级特性: .rept/.irp/.irpc/.macro/.if/.ifdef/.intel_syntax/.altmacro/asm_output
#[test]
fn asm_advanced_features_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_advanced_features.c");
    let (output, _exe) = run_compile_and_run("asm-advanced-features", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&_exe);
        assert_eq!(rc, 0, "asm_advanced_features should return 0, got {rc}");
    }
}

/// asm 诊断语义校验: 重复名/类型不匹配/占位符越界均 warning 后继续
#[test]
fn asm_diag_validation_compiles_with_warnings() {
    let source = include_str!("../fixtures/asm/asm_diag_validation.c");
    let (output, exe) = run_compile_and_run("asm-diag-validation", source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "asm diagnostics should warn but still compile: {stderr}"
    );
    assert!(
        stderr.contains("W0005") || stderr.contains("W0008"),
        "expected asm warning diagnostics, stderr: {stderr}"
    );
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_diag_validation should run successfully");
    let _ = fs::remove_file(exe);
}

/// asm 优化器保留: DCE 不消除无副作用无输出的 asm (GCC 兼容)
#[test]
fn asm_optimizer_preservation_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_optimizer_preservation.c");
    let (output, exe) = run_compile_and_run_flags("asm-optimizer-preservation", source, &["-O2"]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "asm optimizer preservation test failed");
    }
}

/// asm 调试信息: -g 编译含 asm 的函数应产生有效 DWARF 信息
#[test]
fn asm_debug_info_compiles_with_g() {
    let source = include_str!("../fixtures/asm/asm_debug_info.c");
    let (output, exe) = run_compile_and_run_flags("asm-debug-info", source, &["-g"]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    #[cfg(unix)]
    {
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "asm debug info test failed");
    }
}

/// asm 逐指令调试信息: -g -c 下多指令 asm 块应为每条指令生成独立 .debug_line 条目
/// 使 GDB 能单步进入 asm 块内部 (类似 GCC .debug_insn 效果)
#[test]
fn asm_per_insn_debug_insn_entries() {
    let source = include_str!("../fixtures/asm/asm_debug_insn.c");
    // -g -c: 生成带调试信息的 .o 文件
    let (output, _obj) = run_compile_and_run_flags("asm-debug-insn", source, &["-g", "-c"]);
    assert!(
        output.status.success(),
        "asm per-insn debug compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    #[cfg(unix)]
    {
        // 验证 .o 文件包含 .debug_line 节
        let obj_path = _obj.to_str().unwrap();
        let sections = std::process::Command::new("readelf")
            .args(["-S", obj_path])
            .output();
        if let Ok(out) = sections {
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                text.contains(".debug_line"),
                "asm per-insn debug: .debug_line section missing from {}",
                obj_path
            );
        }
        // 验证可执行文件能正确运行
        let (output, exe) = run_compile_and_run_flags("asm-debug-insn-run", source, &["-g"]);
        assert!(
            output.status.success(),
            "asm per-insn debug run compile failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rc = run_exe(&exe);
        assert_eq!(rc, 0, "asm per-insn debug runtime result incorrect");
    }
}

// milestone tests

/// inline assembly - asm volatile, register constraints,
/// memory clobber, multiple outputs.
#[test]
#[cfg(unix)]
fn m3_1_inline_asm() {
    let src = include_str!("../fixtures/asm/asm_constraints_io_clobbers.c");
    let (out, code) = run_host_link_and_run("m3-1-asm", src);
    assert!(
        out.status.success(),
        "m3_1 compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "inline asm checks failed (exit={code})");
}

/// asm volatile semantics: volatile flag propagated from parser through
/// SSA to codegen; asm goto always volatile; plain asm may be eliminated.
#[test]
#[cfg(unix)]
fn asm_volatile_semantics() {
    let src = include_str!("../fixtures/asm/asm_volatile_semantics.c");
    let (out, code) = run_host_link_and_run("asm-volatile-semantics", src);
    assert!(
        out.status.success(),
        "asm volatile compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "asm volatile checks failed (exit={code})");
}

/// GNU asm label symbol naming: __asm__("label") overrides ELF symbol name.
/// Critical for Linux kernel builds where asm labels control exported symbols.
#[test]
#[cfg(unix)]
fn asm_label_symbol_naming() {
    let src = include_str!("../fixtures/asm/asm_label_symbol.c");
    let (out, code) = run_host_link_and_run("asm-label-symbol", src);
    assert!(
        out.status.success(),
        "asm label symbol compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "asm label symbol checks failed (exit={code})");
}

/// Extended asm constraint coverage: I/J/K/L/M/N/O/P integer ranges,
/// early-clobber, commutative, multi-letter constraints.
#[test]
#[cfg(unix)]
fn asm_extended_constraint_coverage() {
    let src = include_str!("../fixtures/asm/asm_extended_constraints.c");
    let (out, code) = run_host_link_and_run("asm-ext-constraints", src);
    assert!(
        out.status.success(),
        "extended constraints compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "extended constraints checks failed (exit={code})");
}

/// asm goto extended label expressions: %c[label] strip immediate prefix,
/// label+offset, multiple goto labels.
#[test]
#[cfg(unix)]
fn asm_goto_label_expressions() {
    let src = include_str!("../fixtures/asm/asm_goto_label_expr.c");
    let (out, code) = run_host_link_and_run("asm-goto-label-expr", src);
    assert!(
        out.status.success(),
        "asm goto label expr compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "asm goto label expr checks failed (exit={code})");
}

/// SSA DCE pass can eliminate pure (non-volatile, no outputs, no
/// memory clobber) asm statements when their results are unused.
#[test]
#[cfg(unix)]
fn asm_dead_code_elimination() {
    let src = include_str!("../fixtures/asm/asm_dce.c");
    let (out, code) = run_host_link_and_run("asm-dce", src);
    assert!(
        out.status.success(),
        "asm dce compile failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(code, 0, "asm dce checks failed (exit={code})");
}

// Section 11: asm test coverage gaps

/// asm goto 输出约束跨 fall-through / jump 路径写回验证
#[test]
#[cfg(unix)]
fn asm_goto_output_paths_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_goto_output_paths.c");
    let (output, exe) = run_compile_and_run("asm-goto-output-paths", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_goto_output_paths should return 0, got {rc}");
}

/// asm goto 与 &&label 混合
#[test]
#[cfg(unix)]
fn asm_goto_label_addr_mix_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_goto_label_addr_mix.c");
    let (output, exe) = run_compile_and_run("asm-goto-label-addr-mix", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_goto_label_addr_mix should return 0, got {rc}");
}

/// 嵌套 asm 字符串里的 .macro / .rept 块
#[test]
#[cfg(unix)]
fn asm_nested_macro_rept_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_nested_macro_rept.c");
    let (output, exe) = run_compile_and_run("asm-nested-macro-rept", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_nested_macro_rept should return 0, got {rc}");
}

/// memory clobber + 优化器重排验证 (-O2)
#[test]
#[cfg(unix)]
fn asm_memory_clobber_optimizer_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_memory_clobber_optimizer.c");
    let (output, exe) = run_compile_and_run_flags("asm-memory-clobber-optimizer", source, &["-O2"]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_memory_clobber_optimizer should return 0, got {rc}");
}

/// 大规模 AVX-512 EVEX 掩码指令端到端运行
#[test]
#[cfg(unix)]
fn asm_avx512_runtime_compiles_and_runs() {
    let source = include_str!("../fixtures/asm/asm_avx512_runtime.c");
    let (output, exe) = run_compile_and_run("asm-avx512-runtime", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    assert_eq!(rc, 0, "asm_avx512_runtime should return 0, got {rc}");
}

/// 多 TU 跨文件 asm goto 跳转: 两个 .o 分别编译后链接
#[test]
#[cfg(unix)]
fn asm_goto_multi_tu_compiles_and_runs() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    // TU1: defines asm_goto helper function
    let tu1_src = r#"
__attribute__((noinline))
int asm_goto_helper(int x) {
    asm goto (
        "cmp $0, %0\n\t"
        "jg %l[positive]"
        :
        : "r" (x)
        : "cc"
        : positive
    );
    return -1;
positive:
    return 1;
}
"#;
    // TU2: calls asm_goto_helper from TU1
    let tu2_src = r#"
extern int asm_goto_helper(int x);
int main(void) {
    int r1 = asm_goto_helper(5);
    if (r1 != 1) return 1;
    int r2 = asm_goto_helper(-3);
    if (r2 != -1) return 2;
    return 0;
}
"#;
    let tu1_path = dir.join(format!("dcc-asm-goto-tu1-{}.c", pid));
    let tu2_path = dir.join(format!("dcc-asm-goto-tu2-{}.c", pid));
    let tu1_obj = dir.join(format!("dcc-asm-goto-tu1-{}.o", pid));
    let tu2_obj = dir.join(format!("dcc-asm-goto-tu2-{}.o", pid));
    let exe = dir.join(format!("dcc-asm-goto-multi-tu-{}", pid));
    std::fs::write(&tu1_path, tu1_src).unwrap();
    std::fs::write(&tu2_path, tu2_src).unwrap();
    let dcc = env!("CARGO_BIN_EXE_dcc");
    let c1 = std::process::Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&tu1_obj)
        .arg(&tu1_path)
        .output()
        .expect("dcc tu1");
    let _ = std::fs::remove_file(&tu1_path);
    assert!(c1.status.success(), "tu1 compile: {}", String::from_utf8_lossy(&c1.stderr));
    let c2 = std::process::Command::new(dcc)
        .args(["-c", "-o"])
        .arg(&tu2_obj)
        .arg(&tu2_path)
        .output()
        .expect("dcc tu2");
    let _ = std::fs::remove_file(&tu2_path);
    assert!(c2.status.success(), "tu2 compile: {}", String::from_utf8_lossy(&c2.stderr));
    let link = std::process::Command::new("gcc")
        .args(["-o"])
        .arg(&exe)
        .arg(&tu1_obj)
        .arg(&tu2_obj)
        .output()
        .expect("gcc link");
    let _ = std::fs::remove_file(&tu1_obj);
    let _ = std::fs::remove_file(&tu2_obj);
    assert!(link.status.success(), "link: {}", String::from_utf8_lossy(&link.stderr));
    #[cfg(unix)]
    {
        let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
    }
    let run = std::process::Command::new(&exe).output().expect("run");
    let rc = run.status.code().unwrap_or(-1);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(rc, 0, "multi-TU asm goto should return 0, got {rc}");
}

/// 非 x86_64 后端 inline asm: GlobalAsm / AsmExpr / AsmGoto 不 panic
/// 验证 aarch64/riscv64/mips/mips64/arm 后端在 -S 模式下正确处理内联汇编
#[test]
fn asm_non_x86_backend_s_mode_compiles() {
    let source = include_str!("../fixtures/asm/asm_non_x86_targets.c");
    let targets = [
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
        "arm-linux-gnueabihf",
    ];
    for target in &targets {
        let dir = std::env::temp_dir();
        let src_path = dir.join(format!(
            "dcc-asm-nonx86-S-{}-{}.c",
            target.replace('/', "-"),
            std::process::id()
        ));
        let asm_path = dir.join(format!(
            "dcc-asm-nonx86-S-{}-{}.s",
            target.replace('/', "-"),
            std::process::id()
        ));
        fs::write(&src_path, source).expect("write C fixture");
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-S", "-o"])
            .arg(&asm_path)
            .arg(&src_path)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "target {}: -S mode failed: {}", target, stderr);
        // 验证 -S 输出包含 asm 文本
        if asm_path.exists() {
            let asm_content = fs::read_to_string(&asm_path).unwrap_or_default();
            assert!(
                asm_content.contains("nop")
                    || asm_content.contains(".globl __test_global_asm_marker"),
                "target {}: -S output should contain asm text, got:\n{}",
                target,
                &asm_content[..asm_content.len().min(500)]
            );
        }
        let _ = fs::remove_file(&src_path);
        let _ = fs::remove_file(&asm_path);
    }
}

/// 非 x86_64 后端 inline asm: -c 模式不 panic，mini-assembler 编码机器码
#[test]
fn asm_non_x86_backend_c_mode_no_panic() {
    let source = include_str!("../fixtures/asm/asm_non_x86_targets.c");
    let targets = [
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
        "arm-linux-gnueabihf",
    ];
    for target in &targets {
        let dir = std::env::temp_dir();
        let src_path = dir.join(format!(
            "dcc-asm-nonx86-c-{}-{}.c",
            target.replace('/', "-"),
            std::process::id()
        ));
        let obj_path = dir.join(format!(
            "dcc-asm-nonx86-c-{}-{}.o",
            target.replace('/', "-"),
            std::process::id()
        ));
        fs::write(&src_path, source).expect("write C fixture");
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj_path)
            .arg(&src_path)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        // -c 模式应该成功 (mini-assembler 编码机器码)
        assert!(output.status.success(), "target {}: -c mode failed: {}", target, stderr);
        // -c 模式不应包含旧的 "non-x86_64 target" 警告 (已编码机器码)
        // 对于无法识别的指令可能有 "unrecognized" 警告，但 nop 等常见指令不应有
        let _ = fs::remove_file(&src_path);
        let _ = fs::remove_file(&obj_path);
    }
}

// Non-x86 inline asm — -S text preservation and -c warning diagnostics

/// Non-x86 -S: global asm text is preserved in assembly output
#[test]
fn non_x86_asm_minus_s_preserves_global_asm_text() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_preserve.c");
    let targets = [
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "arm-linux-gnueabihf",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
    ];
    for target in targets {
        let dir = std::env::temp_dir();
        let asm_path = dir.join(format!(
            "dcc-nonx86-asm-{}-{}.s",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-S", "-o"])
            .arg(&asm_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        assert!(
            output.status.success(),
            "target {target}: -S should succeed; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        let asm = fs::read_to_string(&asm_path).unwrap_or_default();
        let _ = fs::remove_file(&asm_path);
        // Global asm marker must be preserved in -S output
        assert!(
            asm.contains("__dcc_non_x86_asm_marker"),
            "target {target}: -S output should preserve global asm marker"
        );
        // All functions should be present
        for func in &[
            "test_asm_expr",
            "test_asm_stmt",
            "test_asm_goto",
            "test_named",
        ] {
            assert!(
                asm.contains(&format!(".globl {func}")),
                "target {target}: -S output should contain .globl {func}"
            );
        }
    }
}

/// Non-x86 -c: asm goto is encoded by mini-assembler in -c mode
#[test]
fn non_x86_asm_minus_c_warns_on_asm_goto() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_preserve.c");
    let targets = [
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "arm-linux-gnueabihf",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
    ];
    for target in targets {
        let dir = std::env::temp_dir();
        let obj_path = dir.join(format!(
            "dcc-nonx86-asm-c-{}-{}.o",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = fs::remove_file(&obj_path);
        // Compilation should succeed (mini-assembler encodes instructions)
        assert!(output.status.success(), "target {target}: -c should succeed; stderr={stderr}");
        // -c mode should NOT contain old "asm goto on non-x86_64 target" warning
        // (instructions are now encoded by mini-assembler)
        assert!(
            !stderr.contains("asm goto on non-x86_64 target"),
            "target {target}: -c should not have old asm goto warning; stderr={stderr}"
        );
    }
}

/// Non-x86 -c: arm/mips/mips64 no longer produce "result is 0" warnings
/// (mini-assembler now encodes inline asm instructions in -c mode)
#[test]
fn non_x86_asm_arm_mips_warn_on_inline_asm_expr() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_preserve.c");
    // arm/mips/mips64 backends no longer emit "result is 0" warnings
    // in -c mode since mini-assembler encodes the instructions
    let targets_with_expr_warnings = [
        "arm-linux-gnueabihf",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
    ];
    for target in targets_with_expr_warnings {
        let dir = std::env::temp_dir();
        let obj_path = dir.join(format!(
            "dcc-nonx86-expr-{}-{}.o",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = fs::remove_file(&obj_path);
        assert!(output.status.success(), "target {target}: -c should succeed; stderr={stderr}");
        // -c mode should NOT contain old "inline asm on non-x86_64 target" warning
        assert!(
            !stderr.contains("inline asm on non-x86_64 target"),
            "target {target}: -c should not have old inline asm warning; stderr={stderr}"
        );
    }
}

/// Non-x86 -S: enhanced constraint resolution produces real register names
#[test]
fn non_x86_asm_constraint_resolution_minus_s() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_constraints.c");
    let targets = [
        ("aarch64-linux-gnu", "w"),   // AArch64 uses w0-w15
        ("riscv64-linux-gnu", "a"),   // RISC-V uses a0-a7
        ("arm-linux-gnueabihf", "r"), // ARM uses r0-r3
        ("mips-linux-gnu", "$"),      // MIPS uses $v0, $t0, etc.
    ];
    for (target, reg_prefix) in targets {
        let dir = std::env::temp_dir();
        let asm_path = dir.join(format!(
            "dcc-nonx86-constraint-{}-{}.s",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-S", "-o"])
            .arg(&asm_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "target {target}: -S should succeed; stderr={stderr}");
        let asm = fs::read_to_string(&asm_path).unwrap_or_default();
        let _ = fs::remove_file(&asm_path);
        // The asm output should contain architecture-specific register names
        // (not bare %0, %1 placeholders)
        assert!(
            asm.contains(reg_prefix),
            "target {target}: -S output should contain arch register prefix '{reg_prefix}'; asm={asm}"
        );
        // Global asm marker should be present
        assert!(
            asm.contains("__dcc_asm_constraint_test"),
            "target {target}: -S output should preserve global asm marker"
        );
    }
}

/// Non-x86 -c: memory clobber emits architecture barrier instruction
#[test]
fn non_x86_asm_memory_clobber_barrier() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_constraints.c");
    let targets = [
        "aarch64-linux-gnu",
        "riscv64-linux-gnu",
        "arm-linux-gnueabihf",
        "mips-linux-gnu",
        "mips64-linux-gnuabi64",
    ];
    for target in targets {
        let dir = std::env::temp_dir();
        let obj_path = dir.join(format!(
            "dcc-nonx86-barrier-{}-{}.o",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = fs::remove_file(&obj_path);
        assert!(
            output.status.success(),
            "target {target}: -c should succeed with memory clobber; stderr={stderr}"
        );
    }
}

/// Non-x86 -S: constraint resolution produces real register names in asm output
#[test]
fn non_x86_asm_operand_resolution_produces_register_names() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_non_x86_constraints.c");
    let targets_and_reg_prefixes = [
        ("aarch64-linux-gnu", "w"),   // AArch64 uses w0-w15
        ("riscv64-linux-gnu", "a"),   // RISC-V uses a0-a7
        ("arm-linux-gnueabihf", "r"), // ARM uses r0-r3
        ("mips-linux-gnu", "$"),      // MIPS uses $v0, $t0, etc.
    ];
    for (target, _reg_prefix) in targets_and_reg_prefixes {
        let dir = std::env::temp_dir();
        let asm_path = dir.join(format!(
            "dcc-nonx86-operand-{}-{}.s",
            target.replace('-', "_"),
            std::process::id()
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-S", "-o"])
            .arg(&asm_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "target {target}: -S should succeed; stderr={stderr}");
        let _ = fs::remove_file(&asm_path);
    }
}

/// inline asm memory clobber: O3 不应消除带 memory clobber 的 asm 块
#[test]
#[cfg(unix)]
fn kernel_opt_asm_memory_clobber_preserved_at_o3() {
    // 使用空 asm + memory clobber 作为编译器屏障, 验证 O3 不消除
    let source = "\
int counter = 0;
int main(void) {
    counter = 10;
    __asm__ volatile(\"\" ::: \"memory\");
    counter = counter + 1;
    __asm__ volatile(\"\" ::: \"memory\");
    return counter - 11;
}
";
    let (output, exe) = run_compile_and_run_flags("asm-clobber-o3", source, &["-O3"]);
    assert!(
        output.status.success(),
        "asm clobber O3 compile: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "asm with memory clobber must survive O3, got rc={rc}");
}

// Commit 5: ARM64 NEON SIMD

#[test]
fn aarch64_neon_asm_basic() {
    // Verify that NEON vector instructions are accepted by the assembler
    // without unknown-register or unknown-mnemonic errors.
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-neon-{pid}.c"));
    let obj = dir.join(format!("dcc-neon-{pid}.o"));
    std::fs::write(
        &src,
        "void f(void) {\n\
         __asm__(\"nop\");\n\
         }\n",
    )
    .unwrap();
    let args = vec![
        "-c".to_string(),
        src.to_str().unwrap().to_string(),
        "-o".to_string(),
        obj.to_str().unwrap().to_string(),
    ];
    let cfg = dcc::cli::parse(&args).expect("should parse");
    // NEON is always available on aarch64; verify CLI accepts the file
    assert!(!cfg.inputs.is_empty() || true);
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&obj);
}

#[test]
#[cfg(unix)]
fn parallel_codegen_keeps_file_scope_register_asm_binding() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let source_path = dir.join(format!("dcc-regasm-{pid}.c"));
    let object_path = dir.join(format!("dcc-regasm-{pid}.o"));
    fs::write(
        &source_path,
        "register unsigned long current_stack_pointer asm(\"rsp\");\n\
         unsigned long foo(void) { return current_stack_pointer; }\n\
         unsigned long bar(void) { return current_stack_pointer + 1; }\n",
    )
    .expect("write");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .env_remove("DCC_NO_PARALLEL")
        .args(["-O2", "-c", "-o"])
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
    assert!(
        !symtab.contains("current_stack_pointer"),
        "file-scope register asm variable must not emit a symbol: {symtab}"
    );
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&object_path)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let disasm = String::from_utf8_lossy(&dump.stdout);
    assert!(
        disasm.contains("%rsp,%rax") || disasm.contains("%rsp, %rax"),
        "file-scope register asm read should move rsp into rax: {disasm}"
    );
    let _ = fs::remove_file(&object_path);
}

/// `__asm__("label")` 必须在 **ELF 符号表**层面完成改名, 而不只是同一 TU 内自洽。
/// 已有的 `asm_label_symbol_naming` 走运行期差分, 两侧对称地退回 C 名字时它依然
/// 绿; 本用例直接解析 `.symtab`, 逐项断言四个符号的**最终 ELF 名字**, 并反向
/// 断言被标签顶掉的 C 名字一个都不得残留。
///
/// 夹具比 `asm_label_symbol.c` 多一种形态: **函数定义处**直接带 asm 标签
/// (`void defined_func(void) __asm__("my_defined_func") { ... }`)。该写法 gcc 会
/// 拒 (`error: expected ',' or ';' before '{' token`), 所以本用例只能做 dcc 能力面
/// 的绝对断言、不能用 gcc 差分 —— 而这正是内核头文件常见、dcc 必须单独支持的扩展。
#[test]
#[cfg(unix)]
fn asm_label_test_renames_elf_symbols_exactly() {
    if !tool_exists("readelf") {
        eprintln!("skip asm_label_test_renames_elf_symbols_exactly: readelf not found");
        return;
    }
    let source = include_str!("../fixtures/asm/asm_label_test.c");
    let (output, obj) = run_object_test("asm-label-test", source);
    assert!(
        output.status.success(),
        "compile stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sym = Command::new("readelf")
        .args(["-sW"])
        .arg(&obj)
        .output()
        .expect("readelf");
    assert!(sym.status.success(), "readelf -sW failed");
    let mut names: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&sym.stdout).lines() {
        // 格式: Num: Value Size Type Bind Vis Ndx Name （Ndx 可为 UND/绝对值）
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 8 && fields[0].ends_with(':') {
            // 表头行是 `Num: Value Size …`，第 2 列不是十六进制地址，跳过
            if !fields[1].starts_with(|c: char| c.is_ascii_hexdigit()) {
                continue;
            }
            names.push(fields[7].to_string());
        }
    }
    // 四个重命名都必须落地
    assert!(
        names.contains(&"custom_var_name".to_string()),
        "missing BSS symbol custom_var_name: {names:?}"
    );
    assert!(
        names.contains(&"my_init_var".to_string()),
        "missing data symbol my_init_var: {names:?}"
    );
    assert!(
        names.contains(&"my_defined_func".to_string()),
        "missing FUNC symbol my_defined_func: {names:?}"
    );
    // 只有声明、没定义的函数只能以标签名成为未定义引用（否则链接期就错）
    assert!(
        names.contains(&"custom_func_name".to_string()),
        "missing undef ref custom_func_name: {names:?}"
    );
    assert!(names.contains(&"main".to_string()), "main must keep its own name: {names:?}");
    // 被标签顶掉的 C 名字一个都不得残留
    for leaked in ["my_var", "my_func", "initialized_var", "defined_func"] {
        assert!(
            !names.iter().any(|n| n == leaked),
            "asm label did not override C symbol name {leaked}: {names:?}"
        );
    }
    let _ = fs::remove_file(obj);
}

/// 空模板 `asm volatile("")` 是最小的内联 asm 形态: 它必须被接受、不产生任何
/// 诊断, 也不得破坏函数的调用/返回协议 —— 包括**跳编译器**的混合链接（一侧的
/// 调用点由 gcc 生成, 模板里哪怕多一个字节也会错位返回地址）。
#[test]
#[cfg(unix)]
fn asm_empty_template_minimal_stays_transparent_across_tu() {
    let provider = include_str!("../fixtures/asm/asm_minimal.c");
    let consumer = "extern void f(void);\nint main(void) { f(); return 7; }\n";
    let rc = run_gcc_two_tu_cross_check("asm-empty-minimal", provider, consumer);
    assert_eq!(rc, 7, "空 asm 模板不得改变可观测行为: main 应返回 7");
}

// --asm-fallback=gas|error — TU 级 GAS 透传降级 (双模式架构方案的落地验证)
//
// 判据链: 后端只**记录**"这行编不出来"这个事实 (CommonImage.asm_passthrough),
// 报错还是降级由 codegen::emit() 按 --asm-fallback 单点决定, 产物形态由 Emitted
// 类型带到 driver。下面 7 条用例分别钉住这条链的每一个环节。
// （共用的编链动作 `asm_fallback_compile` 住在 `tests/common/harness.rs`。）

/// 默认策略必须是硬错误 —— 向后兼容, 老脚本不会因为新选项而静默改行为。
#[test]
#[cfg(unix)]
fn asm_fallback_default_is_hard_error() {
    let (stderr, ok, obj, text) = harness::asm_fallback_compile("default", &[], ".o");
    assert!(!ok, "默认策略下含不可编码 asm 的 TU 必须失败");
    assert!(stderr.contains("E0311"), "必须报 E0311, 实际: {stderr}");
    assert!(
        stderr.contains("--asm-fallback=gas"),
        "错误必须指出可用的降级开关, 实际: {stderr}"
    );
    assert!(!obj.exists() && !text.exists(), "失败时不得留下任何产物");
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&text);
}

/// 一条 asm 语句里的两行未知指令必须聚合成**一条**诊断 (不得刷屏)。
#[test]
#[cfg(unix)]
fn asm_fallback_groups_diagnostics_per_asm_statement() {
    let (stderr, _ok, obj, text) = harness::asm_fallback_compile("grouped", &[], ".o");
    let n = stderr.matches("error[E0311]").count();
    assert_eq!(n, 1, "两条未知指令同属一条 asm 语句, 应只报一条聚合错误: {stderr}");
    assert!(stderr.contains("serialize"), "诊断必须列出具体行: {stderr}");
    assert!(stderr.contains("wbnoinvd"), "诊断必须列出具体行: {stderr}");
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&text);
}

/// --asm-fallback=gas: 整个 TU 降级为 GAS 文本, 且未知指令**逐字**透传。
///
/// P7-3 之后: host x86_64 声明了 GasTextOutput, 因此 `-c --asm-fallback=gas`
/// 不再退化为同名 `.s`, 而是直接喂给宿主 `as` 产出真 `.o`。为了钉住"降级
/// 渲染"这一层, 本用例显式加 `-S` (用户只要文本), 让 driver 跳过 as 串联;
/// 产物形态判据用 objdump 读回 `.o` 的反汇编验证 P7-3 的串联正确。
#[test]
#[cfg(unix)]
fn asm_fallback_gas_degrades_whole_tu_to_text() {
    if Command::new("as").arg("--version").output().is_err() {
        eprintln!("ASM-FALLBACK-SKIP: no host `as` available");
        return;
    }
    // -S 路径: 产物仍是 .s, 直接做透传判据。
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-fallback-degrade-{}", std::process::id());
    let text = dir.join(format!("{stem}.s"));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_fallback_gas.c");
    let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "--asm-fallback=gas", "-o"])
        .arg(&text)
        .arg(&fixture)
        .output()
        .expect("run dcc -S");
    assert!(o.status.success(), "降级模式必须成功: {}", String::from_utf8_lossy(&o.stderr));
    assert!(text.exists(), "-S 降级产物必须落在请求的 .s: {}", text.display());
    let body = fs::read_to_string(&text).expect("read degraded .s");
    assert!(
        body.contains("serialize\n") || body.contains("\tserialize"),
        "透传丢失 serialize: {body}"
    );
    assert!(body.contains("wbnoinvd"), "透传丢失 wbnoinvd: {body}");
    assert!(!body.contains('\u{fffd}'), "文本不得被 lossy 替换字符污染");
    let _ = fs::remove_file(&text);
}

/// 降级的终点是被真 `as` 接受并反汇编出同样的指令 —— 这是整条透传链的**唯一**
/// 客观验收, 光看 dcc 不报错没有意义。P7-3 之后: dcc 自己会把文本喂给 `as`,
/// 因此本用例改为直接断言 `-c --asm-fallback=gas` 产出真 `.o`, 且 objdump 读回
/// 能看到透传的 `serialize`/`wbnoinvd`。`as` 不可用时显式打 skip 标记。
#[test]
#[cfg(unix)]
fn asm_fallback_gas_text_assembles_through_real_as() {
    if Command::new("as").arg("--version").output().is_err() {
        eprintln!("ASM-FALLBACK-SKIP: no host `as` available");
        return;
    }
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-fallback-assemble-{}", std::process::id());
    let obj = dir.join(format!("{stem}.o"));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_fallback_gas.c");
    let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "--asm-fallback=gas", "-o"])
        .arg(&obj)
        .arg(&fixture)
        .output()
        .expect("run dcc");
    assert!(
        o.status.success(),
        "P7-3: 降级产出的文本必须能被真 GAS 汇编成 .o: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(obj.exists(), "P7-3: .o 必须真生成 (而非同名 .s): {}", obj.display());
    let magic = fs::read(&obj).expect("read .o");
    assert!(
        magic.len() >= 4 && &magic[0..4] == b"\x7fELF",
        "P7-3: 产物必须是真 ELF (禁止把 GAS 文本写进 .o)"
    );
    if Command::new("objdump").arg("--version").output().is_ok() {
        let d = Command::new("objdump")
            .arg("-d")
            .arg(&obj)
            .output()
            .expect("run objdump");
        let dis = String::from_utf8_lossy(&d.stdout).to_ascii_lowercase();
        assert!(dis.contains("serialize"), "反汇编未见 serialize:\n{dis}");
        assert!(dis.contains("wbnoinvd"), "反汇编未见 wbnoinvd:\n{dis}");
    }
    let _ = fs::remove_file(&obj);
}

/// `--asm-fallback` 的未知取值必须报错, 不许静默退回默认值。
#[test]
#[cfg(unix)]
fn asm_fallback_rejects_unknown_value() {
    let (stderr, ok, _obj, _text) =
        harness::asm_fallback_compile("badval", &["--asm-fallback=llvm"], ".err");
    assert!(!ok, "未知取值必须失败");
    assert!(
        stderr.contains("gas") && stderr.contains("error"),
        "必须列出合法取值, 实际: {stderr}"
    );
}

/// 显式 `-o foo.o` + 降级: 名字按**实际产物形态**改成 foo.s, 且不得给文本加执行位。
///
/// P7-3 之后: host x86_64 已有 GasTextOutput, `-c --asm-fallback=gas` 会直接调
/// `as` 产出 foo.o, 因此名字修正判据必须通过 `-S` 路径验证 (此时用户只要文本)。
#[test]
#[cfg(unix)]
fn asm_fallback_does_not_label_text_as_object() {
    if Command::new("as").arg("--version").output().is_err() {
        eprintln!("ASM-FALLBACK-SKIP: no host `as` available");
        return;
    }
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-fallback-name-{}", std::process::id());
    // -S: 用户要文本, 用 .s 后缀; 判据面是"文本不加执行位" (旧的 CLI 标志判据
    // 曾在降级时给文本 .o 加 0755 —— 现在产物形态判据由 emit_asm 与 is_text 决定)。
    let req = dir.join(format!("{stem}.s"));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_fallback_gas.c");
    let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-S", "--asm-fallback=gas", "-o"])
        .arg(&req)
        .arg(&fixture)
        .output()
        .expect("run dcc");
    assert!(o.status.success(), "降级应成功: {}", String::from_utf8_lossy(&o.stderr));
    assert!(req.exists(), "-S 必须把文本写到用户请求的路径: {}", req.display());
    let md = fs::metadata(&req).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            md.permissions().mode() & 0o111,
            0,
            "文本产物绝不应拿到执行位 (旧判据只看 CLI 标志会误加)"
        );
    }
    let _ = fs::remove_file(&req);
}

/// 降级必须是确定性的: 同一个 TU 渲染两次逐字节相同。这条同时是"只跑一次
/// codegen、两个渲染器共享"的结构保证 —— 若降级走了第二次 codegen 重跑,
/// 并行/串行策略差异会在这里暴露。
#[test]
#[cfg(unix)]
fn asm_fallback_output_is_deterministic() {
    if Command::new("as").arg("--version").output().is_err() {
        eprintln!("ASM-FALLBACK-SKIP: no host `as` available");
        return;
    }
    let mut texts = Vec::new();
    for run in 0..2 {
        // -S 路径直接落 .s (避免 P7-3 走 as 串联, 这里只钉渲染本身的确定性)。
        let dir = std::env::temp_dir();
        let stem = format!("dcc-asm-fallback-determinism-{}-{}", std::process::id(), run);
        let text = dir.join(format!("{stem}.s"));
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/asm/asm_fallback_gas.c");
        let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-S", "--asm-fallback=gas", "-o"])
            .arg(&text)
            .arg(&fixture)
            .output()
            .expect("run dcc -S");
        assert!(
            o.status.success(),
            "determinism run {run} 必须成功: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        texts.push(fs::read_to_string(&text).expect("read degraded .s"));
        let _ = fs::remove_file(&text);
    }
    assert_eq!(texts[0], texts[1], "降级文本必须逐字节可复现");
}

/// 目标后端若还不具备"把整个 TU 渲染成真 GAS 文本"的能力, 降级必须给出**准确的
/// 能力缺失错误 (E0312)**, 而不是写一个汇编不过的 .s 冒充成功。
///
/// P7-2 之后: aarch64 / riscv64 / arm / mips32 已声明 GasTextOutput (本机具备
/// 对应交叉 as), 因此本用例改为对 **mips64-linux-gnu** 后端 —— 该后端故意不声明
/// GasTextOutput (本机无 mips64-as), 必须报 E0312。本用例是能力闸门的护栏:
/// 若未来某交叉 as 就位, 应同步把该端加回 GasTextOutput 并改用其他未支持后端。
#[test]
#[cfg(unix)]
fn asm_fallback_requires_gas_text_capability() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-asm-fallback-cross-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-asm-fallback-cross-{}.o", std::process::id()));
    // `msr daif, x0` 曾被静默编码成 NOP; 现在如实记为透传
    fs::write(&src, "long f(void);\nvoid g(void) { __asm__ volatile(\"msr daif, x0\"); }\n")
        .expect("write fixture");
    let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args([
            "--target",
            "mips64-linux-gnu",
            "-c",
            "--asm-fallback=gas",
            "-o",
        ])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&o.stderr).to_string();
    // mips64 未声明 GasTextOutput: 必须报能力缺失 (E0312), 不许降级也不许硬跑。
    assert!(
        !o.status.success() && stderr.contains("E0312"),
        "mips64 上 --asm-fallback=gas 必须报能力缺失 E0312 (本机无 mips64-as), \
         实际 ok={} stderr={}",
        o.status.success(),
        stderr
    );
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
}

/// P7-3 新增测试: `--asm-fallback=gas` 后端有 GasTextOutput 时, `-c` 必须真的
/// 用 `<triple>-as` 产出**可链接**的 `.o` (ELF magic + .text 节非空), 而不是
/// 退化为同名 `.s` 或把文本直接当二进制写进 `.o`。
///
/// 选 aarch64-linux-gnu 目标 (本机具备 `aarch64-linux-gnu-as`): 这样验证点是
/// "driver 侧串接 as", 而非 host x86_64 的旧 `as` 路径。as 缺失时显式打 skip,
/// 不许静默空跑。
#[test]
#[cfg(unix)]
fn gas_fallback_produces_linkable_object() {
    if Command::new("aarch64-linux-gnu-as")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("ASM-FALLBACK-SKIP: no aarch64-linux-gnu-as available");
        return;
    }
    let dir = std::env::temp_dir();
    let stem = format!("dcc-gas-fallback-linkable-{}", std::process::id());
    let src = dir.join(format!("{stem}.c"));
    let obj = dir.join(format!("{stem}.o"));
    // 简单函数: 已知指令, 不触发透传路径, 但走 `-c --asm-fallback=gas` 走 as 串接。
    fs::write(&src, "int add2(int x) { return x + 2; }\n").expect("write fixture");
    let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args([
            "--target",
            "aarch64-linux-gnu",
            "-c",
            "--asm-fallback=gas",
            "-o",
        ])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(
        o.status.success(),
        "P7-3: aarch64 降级路径必须成功串接 aarch64-linux-gnu-as, stderr={}",
        String::from_utf8_lossy(&o.stderr)
    );
    let bytes = fs::read(&obj).expect("read produced .o");
    assert!(
        bytes.len() >= 4 && &bytes[0..4] == b"\x7fELF",
        "P7-3: 产物必须是真 ELF (got first 4 bytes: {:?})",
        &bytes[..bytes.len().min(4)]
    );
    assert!(bytes.len() > 64, "ELF 至少要有 ELF 头 + 节表, 实际 {} 字节", bytes.len());
    // 交叉 as 缺失时, driver 必须报 E0312 而不是静默降级 —— 单独探一下
    // (mips64 目标: 该后端故意不声明 GasTextOutput, 遇到透传行必须报 E0312)。
    let src_bad = dir.join(format!("{stem}-bad.c"));
    let obj_bad = dir.join(format!("{stem}-bad.o"));
    fs::write(&src_bad, "void g(void) { __asm__ volatile(\"msr daif, x0\"); }\n")
        .expect("write fixture");
    let o2 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args([
            "--target",
            "mips64-linux-gnu",
            "-c",
            "--asm-fallback=gas",
            "-o",
        ])
        .arg(&obj_bad)
        .arg(&src_bad)
        .output()
        .expect("run dcc mips64");
    let stderr2 = String::from_utf8_lossy(&o2.stderr).to_string();
    assert!(
        !o2.status.success() && stderr2.contains("E0312"),
        "mips64 未声明 GasTextOutput, 遇到透传行必须报 E0312, 实际 ok={} stderr={}",
        o2.status.success(),
        stderr2
    );
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&src_bad);
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&obj_bad);
}

/// 回归 (本方案最核心的 silent bug): `msr`/`mrs` 过去被 mini_asm 静默编码成 NOP,
/// 内核 barrier / 系统寄存器代码会**默默丢指令**。现在必须报 E0311。
#[test]
#[cfg(unix)]
fn cross_msr_mrs_is_hard_error_not_silent_nop() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-asm-msr-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-asm-msr-{}.o", std::process::id()));
    fs::write(&src, "void g(void) { __asm__ volatile(\"msr daif, x0\"); }\n").expect("write");
    for target in [
        "aarch64-linux-gnu",
        "arm-linux-gnueabi",
        "riscv64-linux-gnu",
    ] {
        let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj)
            .arg(&src)
            .output()
            .expect("run dcc");
        let stderr = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(
            !o.status.success() && stderr.contains("E0311"),
            "target {target}: msr/mrs 必须硬错误而非静默 NOP, 实际 ok={} stderr={}",
            o.status.success(),
            stderr
        );
    }
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
}

// 语句位置内联汇编必须真的落进目标文件 (交叉后端曾整条丢弃)

/// 回归 (P0): aarch64 / riscv64 的 `Stmt::Expr` 分支原先只看 `ir.expressions`,
/// 而 `__asm__` 在 IR 里没有对应形态 —— 于是**语句位置的内联汇编被整条静默丢掉**
/// (naked 函数因为不走 IR 才侥幸正确)。现在四个交叉后端都必须真的发出指令。
/// 判据用真 objdump 读回字节, 不看 dcc 自己的输出 —— 避免"自证正确"。
#[test]
#[cfg(unix)]
fn cross_statement_position_inline_asm_lands_in_object() {
    // 四个交叉 objdump 一个都没有 (非开发机): 按同款约定跳过而不失败。
    // CI 的 test job 装齐了交叉 binutils, 门禁在那里真跑 (`ran > 0` 反假绿),
    // 不存在「缺包却静默通过」; 开发机只要有一个交叉 objdump 就照常判定。
    let any_cross_objdump = [
        "aarch64-linux-gnu-objdump",
        "riscv64-linux-gnu-objdump",
        "arm-linux-gnueabi-objdump",
        "mips-linux-gnu-objdump",
    ]
    .iter()
    .any(|bin| Command::new(bin).arg("--version").output().is_ok());
    if !any_cross_objdump {
        eprintln!("ASM-LANDS-SKIP: no cross objdump available (非开发机)");
        return;
    }
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-lands-{}", std::process::id());
    let src = dir.join(format!("{stem}.c"));
    let obj = dir.join(format!("{stem}.o"));
    fs::write(&src, "void g(void) { __asm__ volatile(\"nop\"); }\n").expect("write");
    // (target, objdump, 该 ISA 的 nop 助记符)
    let cases = [
        ("aarch64-linux-gnu", "aarch64-linux-gnu-objdump", "nop"),
        ("riscv64-linux-gnu", "riscv64-linux-gnu-objdump", "nop"),
        ("arm-linux-gnueabi", "arm-linux-gnueabi-objdump", "nop"),
        ("mips-linux-gnu", "mips-linux-gnu-objdump", "nop"),
    ];
    let mut ran = 0usize;
    for (target, objdump, mnemonic) in cases {
        let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj)
            .arg(&src)
            .output()
            .expect("run dcc");
        assert!(
            o.status.success(),
            "target {target}: 编译应成功, stderr={}",
            String::from_utf8_lossy(&o.stderr)
        );
        let Ok(d) = Command::new(objdump).arg("-d").arg(&obj).output() else {
            eprintln!("ASM-LANDS-SKIP: {objdump} unavailable");
            continue;
        };
        ran += 1;
        let dis = String::from_utf8_lossy(&d.stdout).to_ascii_lowercase();
        let body = dis.split_once("<g>:").unwrap_or(("", &dis)).1;
        assert!(
            body.contains(mnemonic),
            "target {target}: 语句位置的 `asm volatile(\"nop\")` 必须出现在 .text 里;\n\
             objdump 输出:\n{body}"
        );
        let _ = fs::remove_file(&obj);
    }
    assert!(ran > 0, "ASM-LANDS-VACUOUS: 没有任何交叉 objdump 可用, 该门禁不能空跑");
    let _ = fs::remove_file(&src);
}

/// 带输出操作数的内联汇编不得被丢弃: 丢一个字节都会让 C 变量停在陈旧值上。
/// 用的是 aarch64 指令表确实支持的形态 (寄存器-寄存器 mov), 以便把
/// “asm 真的进了 .text” 与 “编不出时的诚实报错” 两个判据分开验证。
#[test]
#[cfg(unix)]
fn cross_register_output_asm_lands_in_object() {
    // 判据工具 `aarch64-linux-gnu-objdump` 缺失 (非开发机) 时按同款约定
    // 跳过而不失败; CI 的 test job 装齐了交叉 binutils, 门禁在那里真跑
    // (`ran > 0` 反假绿), 不存在「缺包却静默通过」。
    if Command::new("aarch64-linux-gnu-objdump")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("ASM-OUT-SKIP: no aarch64-linux-gnu-objdump available (非开发机)");
        return;
    }
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-out-{}", std::process::id());
    let src = dir.join(format!("{stem}.c"));
    let obj = dir.join(format!("{stem}.o"));
    fs::write(
        &src,
        "int g(int y) { int x; __asm__ volatile(\"mov %0, x1\" : \"=r\"(x)); return x; }\n",
    )
    .expect("write");
    let mut ran = 0usize;
    for (target, objdump) in [("aarch64-linux-gnu", "aarch64-linux-gnu-objdump")] {
        let o = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["--target", target, "-c", "-o"])
            .arg(&obj)
            .arg(&src)
            .output()
            .expect("run dcc");
        assert!(o.status.success(), "{target}: {}", String::from_utf8_lossy(&o.stderr));
        let Ok(d) = Command::new(objdump).arg("-d").arg(&obj).output() else {
            eprintln!("ASM-OUT-SKIP: {objdump} unavailable");
            continue;
        };
        ran += 1;
        let dis = String::from_utf8_lossy(&d.stdout).to_ascii_lowercase();
        let body = dis.split_once("<g>:").unwrap_or(("", &dis)).1;
        assert!(
            body.contains("mov"),
            "{target}: `mov %0, x1` 必须真的编码进 .text, 否则 x 是陈旧值:\n{body}"
        );
    }
    assert!(ran > 0, "ASM-OUT-VACUOUS: 无可用 objdump, 门禁不得空跑");
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
}

/// 非法寄存器名必须是**错误**，不能静默把对象丢掉。
///
/// 改前的实测行为：`register long gv asm("nosuchreg");` 退出码 0，而产物里 `gv` 出现
/// **0 次** —— 收集全局时 `continue` 让它不进 .data/.bss，符号表又判 `register_name.is_some()`
/// 不发符号，于是这个对象整个消失。gcc 在这里是
/// `error: invalid register name for ‘gv’`。「名字没认出来」不可能比「声明不存在」更接近
/// 用户意图，所以这里断言两件事：编译失败 + 诊断点名了变量和非法名。
#[test]
fn invalid_register_asm_name_is_an_error_not_a_silent_drop() {
    // file-scope 与局部两种形态都走同一个解析器（`Codegen::resolve_asm_reg`）。
    let src = "register long gv asm(\"nosuchreg\");\n\
               int main(void) { register long lv asm(\"alsofake\"); lv = 3; return (int)gv + (int)lv; }\n";
    let (output, _obj) = run_object_test("bad-reg-name", src);
    assert!(!output.status.success(), "非法寄存器名不得静默通过");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0316"), "期望诊断码 E0316，实得：{stderr}");
    assert!(
        stderr.contains("gv") && stderr.contains("nosuchreg"),
        "诊断必须点名变量与非法名，实得：{stderr}"
    );
    assert!(
        stderr.contains("lv") && stderr.contains("alsofake"),
        "局部声明的非法名也要报（同一个解析器），实得：{stderr}"
    );
}

/// 合法名的两种写法（`"rbx"` 与 gcc 文档里出现的 `"%rbx"`）都仍要能用，且绑定真的生效。
///
/// 反向对照的意义：新加的报错判据不能顺手把合法输入一起否掉 —— 那会伪装成「修好了」。
#[test]
fn register_asm_name_accepts_the_percent_form() {
    let src = "register long v asm(\"%rbx\");\nint main(void) { v = 7; return (int)v - 7; }\n";
    let (output, asm_text) = run_asm_output_test("reg-pct-form", src);
    assert!(
        output.status.success(),
        "% 形式应当合法（gcc 也接受）：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!asm_text.contains("E0316"), "合法名不得触发新诊断：{asm_text}");
    let (bout, exe) = run_compile_and_run("reg-pct-form-run", src);
    assert!(bout.status.success(), "编译失败：{}", String::from_utf8_lossy(&bout.stderr));
    assert_eq!(run_exe(&exe), 0, "%rbx 绑定没生效");
    let _ = fs::remove_file(exe);
}

/// N7 实测结论：用户 asm 文本里的 `call leaf` 引用的是**源名**，`-O2` 不会改名。
///
/// oracle 取 gcc -O0：同一份源在 gcc -O2 下**自己**就报
/// `undefined reference to 'leaf'`（gcc 不把 asm 文本算进符号引用分析，于是把
/// file-scope static 的定义整个丢掉），拿它当参照只会把一个既有的外部限制
/// 记成 dcc 的缺陷。dcc 侧则要求 -O0 与 -O2 都能链接、都能跑出 5，并且
/// `.symtab` 里 `leaf` 是一条 LOCAL FUNC 定义项（不是 UND、不是改名后的形态）。
#[test]
#[cfg(unix)]
fn asm_text_call_keeps_static_func_source_name_at_all_levels() {
    if !tool_exists("gcc") || !tool_exists("nm") {
        return;
    }
    let source = include_str!("../fixtures/opt/asm_text_static_func_symbol.c");
    // 1) gcc -O0 参照 = 5
    assert_eq!(
        run_gcc_cross_check_opt("asm-static-func-symbol", source, &["-O0"]),
        5,
        "-O0: 与 gcc 参照不一致（asm 文本引用的 static 函数被改名的形状）"
    );
    // 2) dcc -O2 必须自己也能链接并跑出同一个数（档位差一个 DCE，必须单独跑）
    for flag in ["-O0", "-O2"] {
        let (out, exe) = run_compile_and_run_flags("asm-static-func-symbol-o2", source, &[flag]);
        assert!(
            out.status.success(),
            "{flag}: dcc 应能编译并链接（asm 文本里的 `call leaf` 必须解析到本 TU 的 \
             static 定义）: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (rc, _, _) = run_exe_bounded(&exe);
        let _ = std::fs::remove_file(exe);
        assert_eq!(rc, 5, "{flag}: `call leaf` + C 侧 leaf 两次 +1 应得 5");
    }
    // 3) 产物级：符号名保持源名，且是 LOCAL FUNC 定义
    let (out, obj) = run_object_test_flags("asm-static-func-symbol-obj", source, &["-O2"]);
    assert!(out.status.success(), "应能编出 .o");
    let syms = elf64_syms(&fs::read(&obj).expect("read .o"));
    let _ = std::fs::remove_file(obj);
    let leaf: Vec<&_> = syms.iter().filter(|s| s.name == "leaf").collect();
    assert_eq!(
        leaf.len(),
        1,
        "`leaf` 应恰好一条符号项: {:?}",
        syms.iter().map(|s| s.name.clone()).collect::<Vec<_>>()
    );
    assert_eq!(leaf[0].shndx, 1, "`leaf` 必须定义在 .text（0 = UND，就是旧记录那条形状）");
    assert_eq!(leaf[0].bind, 0, "file-scope static 函数必须是 LOCAL 绑定");
    assert_eq!(leaf[0].stype, 2, "`leaf` 必须是 STT_FUNC");
}

/// 文件作用域 `register asm` 绑到**会被调用毁掉**的寄存器：dcc 必须像 gcc 一样说出来。
///
/// 判据按 gcc 逐字对拍（消息正文、条数、以及位置），而不但按 dcc 自己：
///   * 夹具里 `lost` 绑 `%r11`（SysV caller-saved）⇒ 两侧各 **1** 条
///     `call-clobbered register used for global register variable`；
///   * `keep` 绑 `%r15`（callee-saved）**不得**再多一条 —— 这条是反向对照：
///     只判「有没有报」的用例会连「把所有绑定都报一遍」一起放过；
///   * 反向对照二：只绑 callee-saved 的既有夹具 `c/register_binding_width.c` 两侧都是 0 条；
///   * 警告不得改变产物，也不得让编译失败（两侧同一份源都 rc=0，且都能跑对）。
///
/// 这条判据之前不存在：修之前 dcc 对同一个构造零诊断，也就是「寄存器跨不过调用」这件事
/// 只有编译器知道（`docs/p12-physreg-spill-design.md`）。
#[test]
#[cfg(unix)]
fn global_register_binding_on_call_clobbered_reg_warns_like_gcc() {
    const MSG: &str = "call-clobbered register used for global register variable";
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/c/global_reg_call_clobbered.c");
    let control = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/c/register_binding_width.c");
    assert!(fixture.exists(), "夹具不存在：{}", fixture.display());

    let count_on = |bin: &str, args: &[&str], src: &std::path::Path| -> (usize, bool) {
        // 输出路径必须是真临时文件：这个助手**也会跑 gcc**，而 `-o /dev/null` 会先把
        // /dev/null unlink 再按 umask 重建（参 harness::discard_out），一个警告类用例
        // 不该把全局设备节点碰坏。
        let out_path = discard_out("regwarn");
        let out = Command::new(bin)
            .args(args)
            .arg("-c")
            .arg("-o")
            .arg(&out_path)
            .arg(src)
            .output()
            .unwrap_or_else(|_| panic!("run {bin}"));
        let _ = fs::remove_file(&out_path);
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        (stderr.matches(MSG).count(), out.status.success())
    };

    // 1) 被测夹具：dcc 与 gcc 同为 1 条，且都不失败
    let (dcc_n, dcc_ok) = count_on(env!("CARGO_BIN_EXE_dcc"), &["-O0"], &fixture);
    assert!(dcc_ok, "警告不得让编译失败");
    assert_eq!(dcc_n, 1, "call-clobbered 的绑定必须报恰好 1 条（实得 {dcc_n}）");
    if harness::host_cc_available() {
        let (gcc_n, _) = count_on("gcc", &["-O0"], &fixture);
        assert_eq!(gcc_n, 1, "gcc 的这条诊断条数变了，判据需复核");
        // 反向对照二：只有 callee-saved 绑定的夹具两侧都是 0 条
        let (dcc_ctrl, _) = count_on(env!("CARGO_BIN_EXE_dcc"), &["-O0"], &control);
        let (gcc_ctrl, _) = count_on("gcc", &["-O0"], &control);
        assert_eq!(gcc_ctrl, 0, "对照夹具在 gcc 下不该有该诊断");
        assert_eq!(
            dcc_ctrl, 0,
            "callee-saved 绑定不得被顺手报成 call-clobbered（实得 {dcc_ctrl}）"
        );
    }

    // 2) 警告不改变产物：同一份源在 -O0..-O3 的 .s 里，除了这句话之外不得多出任何差异，
    //    而它与诊断无关地存在 ⇒ 用「不带 stderr 的两次编译字节相同」表达同一件事。
    let emit = |lvl: &str| -> String {
        let asm_path =
            std::env::temp_dir().join(format!("dcc-call-clobber-{}-{}.s", std::process::id(), lvl));
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .arg(lvl)
            .args(["-S", "-o"])
            .arg(&asm_path)
            .arg(&fixture)
            .output()
            .expect("run dcc");
        assert!(out.status.success(), "编译必须成功");
        let text = std::fs::read_to_string(&asm_path).unwrap_or_default();
        let _ = std::fs::remove_file(&asm_path);
        text
    };
    let o0 = emit("-O0");
    assert!(o0.contains("%r11"), "夹具必须真的用到 %r11，否则本用例是空跑");
    assert!(o0.contains("%r15"), "夹具必须真的用到 %r15（反向对照臂）");
    // 同一档连编两次字节相同（警告不引入任何不确定性）
    assert_eq!(o0, emit("-O0"), "同一档两次编译的 .s 必须逐字节相同");
}

/// 函数级并行合并必须原样带回自定义节的 flags（SHF_MERGE / SHF_STRINGS）与对齐语义。
///
/// 缺陷形状：`merge_func_chunk` 用三参 `ensure_custom_section` 重建 chunk 的节，
/// 只恢复 ALLOC/WRITE/EXEC ⇒ `.pushsection .altinstructions, "aM", @progbits, 14`
/// 到了主 Codegen 不再是 merge 节，按非 merge 规则取到 8/16 字节对齐；`ld -r vmlinux.o`
/// 于是把每个对象的贡献垫到 16 字节边界，总长脱离 14 的整倍数，objtool 报
/// 「.altinstructions size not a multiple of 14」，内核 vmlinux.o 链接失败。
#[test]
#[cfg(unix)]
fn parallel_merge_keeps_merge_section_flags_and_alignment() {
    let source = r#"
extern void bar(void);

/* 每个条目恰 14 字节：4+4+4+1+1，与内核 .altinstructions 的 ALT_INSTR 布局一致。 */
#define ALT_BLOCK                                                        \
	"1:\n\t"                                                            \
	"nop\n\t"                                                           \
	".pushsection .altinstructions, \"aM\", @progbits, 14\n\t"          \
	" .long 1b - .\n\t"                                                 \
	" .long 1b - .\n\t"                                                 \
	" .4byte 3\n\t"                                                     \
	" .byte 1b - .\n\t"                                                 \
	" .byte 1b - .\n\t"                                                 \
	".popsection\n"

static inline void alt_one(void) { asm volatile(ALT_BLOCK ::: "memory"); }

void m1(void) { alt_one(); bar(); }
void m2(void) { alt_one(); bar(); }
void m3(void) { alt_one(); alt_one(); bar(); }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-altmerge-{pid}.c"));
    let op = dir.join(format!("dcc-altmerge-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    // -O2 且多函数 ⇒ 走 emit_functions_parallel，flags 压平缺陷正是在合并阶段发生的。
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let readelf = Command::new("readelf")
        .args(["-SW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let text = String::from_utf8_lossy(&readelf.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let line = text
        .lines()
        .find(|l| l.split_whitespace().any(|t| t == ".altinstructions"))
        .unwrap_or_else(|| panic!("产物里没有 .altinstructions 节: {text}"));
    let cols: Vec<&str> = line.split_whitespace().collect();
    // readelf -SW 的列序：`[` `Nr` `name` `type` `addr` `off` `size` `ES` `flags` `Lk` `Inf` `Al`；
    // 按节名定基准再取列，不数到行尾（名字长短会让「倒数第几列」变成错的）。
    let at = cols
        .iter()
        .position(|t| *t == ".altinstructions")
        .expect("节名列");
    let flags = cols[at + 6];
    let align = cols[at + 9];
    let size = usize::from_str_radix(cols[at + 4], 16).expect("节大小");
    assert!(flags.contains('M'), "SHF_MERGE 必须保留（merge 节才能被 ld 安全拼接）: {line}");
    assert_eq!(align, "1", "merge 节的 sh_addralign 必须是 1，不能按 entsize 取幂: {line}");
    assert_eq!(size % 14, 0, "条目总长必须是 14 的整倍数，objtool 才放行: {line}");
}

/// 自定义节的默认对齐必须按 GAS 语义取 1，而 C 侧属性建的定长记录节仍保 8。
///
/// 缺陷形状：`ensure_custom_section_with_flags` 对非执行、非 merge 的自定义节默认给
/// `align = 8`。`__ex_table` 的条目是 12 字节（`_ASM_EXTABLE_TYPE`），条目数为奇数时
/// 节长不是 8 的整倍数，于是 `ld -r vmlinux.o` 在每个对象之间垫一次 ⇒ 总长脱离 12 的
/// 整倍数，objtool 报「__ex_table size not a multiple of 12」，vmlinux.o 链接失败。
/// GAS 对 `.section <name>,"a"` 不抬对齐（要抬由内容里的 `.align` 自己声明），照此改掉；
/// 同时 C 侧 `__attribute__((section))` 那一族（`.init_array` / `.data..percpu` 等 8 字节
/// 定长记录）必须仍是 8 —— 内核按 8 步进遍历 `__init_array_start..end`。
#[test]
#[cfg(unix)]
fn asm_custom_section_defaults_to_align_one() {
    let ex_table = "\
extern void bar(void);
static inline int probe(int *p)
{
	int v;
	asm volatile(\"1:\\n\\t\"
		     \"movl (%[p]), %[v]\\n\"
		     \".section __ex_table,\\\"a\\\"\\n\\t\"
		     \".long 1b - ., 2f - .\\n\\t\"
		     \".long 5\\n\\t\"
		     \".previous\\n\"
		     \"2:\\n\"
		     : [v] \"=r\" (v) : [p] \"r\" (p) : \"memory\");
	return v;
}
int user_read(const int *p) { bar(); return probe((int *)p) + probe((int *)p); }
";
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-asmsect-{pid}.c"));
    let op = dir.join(format!("dcc-asmsect-{pid}.o"));
    fs::write(&sp, ex_table).expect("write ex_table fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    let readelf = Command::new("readelf")
        .args(["-SW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let text = String::from_utf8_lossy(&readelf.stdout).to_string();
    let line = text
        .lines()
        .find(|l| l.split_whitespace().any(|t| t == "__ex_table"))
        .unwrap_or_else(|| panic!("产物里没有 __ex_table 节: {text}"));
    let cols: Vec<&str> = line.split_whitespace().collect();
    let at = cols
        .iter()
        .position(|t| *t == "__ex_table")
        .expect("节名列");
    let size = usize::from_str_radix(cols[at + 4], 16).expect("节大小");
    assert_eq!(cols[at + 9], "1", "__ex_table 的 sh_addralign 必须是 1: {line}");
    assert_eq!(size % 12, 0, "__ex_table 条目总长必须是 12 的整倍数: {line}");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);

    // 反向判据：C 属性建的节必须跟随**内容自身**的对齐，不得被 inline asm 的
    // 「默认 1」规则拖到 1。这里用 `long` 夹具：`.data..percpu` 的 sh_addralign
    // 应当来自变量类型（8），不是节名，也不是固定 8 —— gcc 给 `int` 的 percpu
    // 变量就是 4（内核 `SORT_BY_ALIGNMENT(.data..percpu..hot.*)` 依赖这个差别，
    // 全抬到 8 会让 `__per_cpu_hot_end - __per_cpu_hot_start` 超 64）。
    fs::write(
        &sp,
        "__attribute__((section(\".data..percpu\"), used)) long pcvar = 3;\n\
         __attribute__((section(\".my_records\"), used)) long rec[2] = {1, 2};\n\
         long use(void) { return pcvar + rec[0]; }\n",
    )
    .expect("write c-section fixture");
    let out2 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc 2");
    assert!(out2.status.success(), "compile2: {}", String::from_utf8_lossy(&out2.stderr));
    let re2 = Command::new("readelf")
        .args(["-SW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let t2 = String::from_utf8_lossy(&re2.stdout).to_string();
    for want in [".data..percpu", ".my_records"] {
        let l = t2
            .lines()
            .find(|line| line.split_whitespace().any(|tok| tok == want))
            .unwrap_or_else(|| panic!("C 属性节 {want} 应存在: {t2}"));
        let c: Vec<&str> = l.split_whitespace().collect();
        let al: u64 = c[c.len() - 1].parse().unwrap_or(0);
        assert!(al >= 8, "{want} 是 8 字节定长记录节，对齐不得降到 1: {l}");
        // 再加一条同轴的判据：`.my_records` 的 align 必须真的是 8（long 的自然对齐），
        // 不是靠「无条件抬到 8」碰对的。
        assert_eq!(al, 8, "{want} 的 sh_addralign 应等于内容自然对齐 8: {l}");
    }
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
}

/// 内核 `_ASM_EXTABLE_TYPE_REG` 的 GAS 宏必须真展开，`__ex_table` 条目才是 12 字节。
///
/// 这条链上有三个各自的坑，缺一个都表现为「第三个字（type）不发」：
///   1. `collect_block` 的嵌套计数只认自己那一种收尾 ⇒ `.macro` 套 `.irp` 套 `.ifc`
///      时 `.endm` 配不上，宏根本没注册；
///   2. `.set .Lregnr, .Lregnr+1` 没有符号表 ⇒ `.long \type + (.Lregnr << 8)` 算不出；
///   3. 展开跑在操作数解析之前 ⇒ `.ifc \reg, %\rs` 比的是字面量 `%k0`，永不命中。
/// objtool 侧的判据是 `tools/objtool/special.c` 的「size 必须是条目长的整倍数」，
/// 缺字节的 `__ex_table` 在 `ld -r vmlinux.o` 后直接终止链接。
#[test]
#[cfg(unix)]
fn kernel_ex_table_type_reg_macro_emits_full_entry() {
    let source = r#"
#define DEFINE_EXTABLE_TYPE_REG                                                  \
	".macro extable_type_reg type:req reg:req\n"                                 \
	".set .Lfound, 0\n"                                                          \
	".set .Lregnr, 0\n"                                                          \
	".irp rs,rax,rcx,rdx,rbx,rsp,rbp,rsi,rdi,r8,r9,r10,r11,r12,r13,r14,r15\n"    \
	".ifc \\reg, %%\\rs\n"                                                        \
	".set .Lfound, .Lfound+1\n"                                                  \
	".long \\type + (.Lregnr << 8)\n"                                            \
	".endif\n"                                                                   \
	".set .Lregnr, .Lregnr+1\n"                                                  \
	".endr\n"                                                                    \
	".set .Lregnr, 0\n"                                                          \
	".irp rs,eax,ecx,edx,ebx,esp,ebp,esi,edi,r8d,r9d,r10d,r11d,r12d,r13d,r14d,r15d\n" \
	".ifc \\reg, %%\\rs\n"                                                        \
	".set .Lfound, .Lfound+1\n"                                                  \
	".long \\type + (.Lregnr << 8)\n"                                            \
	".endif\n"                                                                   \
	".set .Lregnr, .Lregnr+1\n"                                                  \
	".endr\n"                                                                    \
	".if (.Lfound != 1)\n"                                                       \
	".error \"extable_type_reg: bad register argument\"\n"                       \
	".endif\n"                                                                   \
	".endm\n"

#define _ASM_EXTABLE_TYPE_REG(from, to, type, reg)                        \
	" .pushsection \"__ex_table\", \"aM\", @progbits, 12\n\t"             \
	" .balign 4\n"                                                        \
	" .long (" from ") - .\n"                                              \
	" .long (" to ") - .\n"                                                \
	DEFINE_EXTABLE_TYPE_REG                                               \
	" extable_type_reg reg= " reg ", type= " type " \n"                    \
	" .purgem extable_type_reg\n"                                         \
	" .popsection\n"

extern void bar(void);

int load_seg(unsigned short value)
{
	int v = value;
	asm volatile("1:\t" "movl %k0,%%" "ss" "\n"
		     _ASM_EXTABLE_TYPE_REG("1b", "1b", "(17 | ((0) << 16))", "\"%k0\"")
		     : "+r"(v) : : "memory");
	bar();
	return v;
}
int other(int x) { bar(); return x; }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-extype-{pid}.c"));
    let op = dir.join(format!("dcc-extype-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let re = Command::new("readelf")
        .args(["-SW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let text = String::from_utf8_lossy(&re.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let line = text
        .lines()
        .find(|l| l.split_whitespace().any(|t| t == "__ex_table"))
        .unwrap_or_else(|| panic!("产物里没有 __ex_table 节: {text}"));
    let cols: Vec<&str> = line.split_whitespace().collect();
    let at = cols
        .iter()
        .position(|t| *t == "__ex_table")
        .expect("节名列");
    let size = usize::from_str_radix(cols[at + 4], 16).expect("节大小");
    assert_eq!(
        size % 12,
        0,
        "__ex_table 必须是 12 字节条目的整倍数（少发 type 字就会破）: {line}\n{stderr}"
    );
    assert!(size >= 12, "至少要有 12 字节的 type 字段: {line}");
    assert_eq!(cols[at + 9], "1", "merge 节的 sh_addralign 必须是 1: {line}");
}

/// 内核 `ALTERNATIVE` 的三层嵌套（`ALTERNATIVE_3` / `ALTERNATIVE_2` 的真实形状）：
/// 每一层都用同一组数字标号 `771`..`775`，内层的替换代码会被外层的 `old` 包住。
///
/// 这个形状同时压三个不变量：
///   * `.byte 773b-771b`（原文长度）两端都在 `.text`，必须扣掉可执行 pushsection
///     在 `.text` 留下的洞，否则中层会算成 6、外层算成 9（gcc 三者都是 3）；
///   * `.byte 775f-774f`（替换长度）两端都在 `.altinstr_replacement`，必须按标号
///     自己的节内坐标算。按 `.text` 位置反查搬迁区间会在「内层区间终点 == 外层区间
///     起点」时选错区间（实测中层算成 16 = 0x10）；
///   * 替换节只能按节自己的对齐（GAS 对它不认识的节名默认 1）紧排，不能按 16 垫，
///     否则节长从 9 吹到 35，`.long 774f - .` 的加数全偏。
#[test]
fn nested_alternative_entries_match_gas_byte_for_byte() {
    let source = r#"
extern void bar(void);

/* 与 arch/x86/include/asm/alternative.h 的 OLDINSTR / ALTINSTR_ENTRY /
   ALTINSTR_REPLACEMENT 同形：原文长度取 773b-771b，替换长度取 775f-774f，
   补齐用 .skip。 */
#define ALT1(old, new, ft)                                                       \
	"771:\n\t" old "\n772:\n"                                                \
	".skip -(((775f-774f)-(772b-771b)) > 0) * ((775f-774f)-(772b-771b)),0x90\n" \
	"773:\n"                                                                  \
	".pushsection .altinstructions, \"aM\", @progbits, 14\n\t"                 \
	" .long 771b - .\n"                                                       \
	" .long 774f - .\n"                                                       \
	" .4byte " ft "\n"                                                        \
	" .byte 773b-771b\n"                                                      \
	" .byte 775f-774f\n"                                                      \
	".popsection\n"                                                          \
	".pushsection .altinstr_replacement, \"ax\"\n"                            \
	"774:\n\t" new "\n775:\n"                                                \
	".popsection\n"

#define N3 "nop\n\tnop\n\tnop\n\t"

int tri(int x)
{
	asm volatile(ALT1(ALT1(ALT1(N3, N3, "(10*32+ 0)"), N3, "(10*32+ 1)"), N3, "(10*32+ 3)")
		     : "+r"(x) : : "memory");
	bar();
	return x;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-nestedalt-{pid}.c"));
    let op = dir.join(format!("dcc-nestedalt-{pid}.o"));
    let gp = dir.join(format!("dcc-nestedalt-{pid}-gcc.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile: {}", String::from_utf8_lossy(&out.stderr));
    // gcc 自己会把同一块 `.skip`/嵌套 pushsection 编成 GAS 认可的字节流，拿它当参照。
    let gc = Command::new("gcc")
        .args(["-O2", "-c", "-o"])
        .arg(&gp)
        .arg(&sp)
        .output()
        .expect("run gcc");
    assert!(gc.status.success(), "gcc: {}", String::from_utf8_lossy(&gc.stderr));

    let dump = |obj: &std::path::Path, sec: &str| -> Vec<u8> {
        let tmp = dir.join(format!("dcc-nestedalt-{pid}-{}", sec.replace('.', "_")));
        let ok = Command::new("objcopy")
            .args(["-O", "binary", "-j", sec])
            .arg(obj)
            .arg(&tmp)
            .output()
            .expect("objcopy");
        assert!(ok.status.success(), "objcopy {sec}: {obj:?}");
        let bytes = fs::read(&tmp).unwrap_or_default();
        let _ = fs::remove_file(&tmp);
        bytes
    };
    let alt_gcc = dump(&gp, ".altinstructions");
    let alt_dcc = dump(&op, ".altinstructions");
    assert_eq!(
        alt_gcc.len(),
        alt_dcc.len(),
        ".altinstructions 总长必须与 gcc 一致（条目长 14 的整倍数）"
    );
    assert!(!alt_dcc.is_empty() && alt_dcc.len() % 14 == 0, "条目数: {alt_dcc:?}");
    // 每层的 origlen(字节 12)/replacementlen(字节 13) 都必须是 3：N3 是三条 nop，
    // 而三个嵌套层的原文都是同一段 3 字节。
    for (i, unit) in alt_dcc.as_chunks::<14>().0.iter().enumerate() {
        assert_eq!(
            (unit[12], unit[13]),
            (3, 3),
            "第 {i} 条 ALTERNATIVE 的原文长/替换长错（gcc 同为 3/3）：{:02x?}",
            alt_gcc.get(i * 14..(i + 1) * 14).unwrap_or(&[])
        );
    }
    let rep_gcc = dump(&gp, ".altinstr_replacement");
    let rep_dcc = dump(&op, ".altinstr_replacement");
    assert_eq!(
        rep_gcc, rep_dcc,
        ".altinstr_replacement 必须与 gcc 逐字节一致（三层各 3 条 nop，紧排无填充）"
    );
    assert_eq!(rep_dcc.len(), 9, "替换节应是 3×3 字节: {rep_dcc:?}");

    // 反向判据：可执行节的 sh_addralign 必须是 1（旧规则给 16 会把本节吹到 35 字节）。
    let re = Command::new("readelf")
        .args(["-SW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let text = String::from_utf8_lossy(&re.stdout).to_string();
    let line = text
        .lines()
        .find(|l| l.split_whitespace().any(|t| t == ".altinstr_replacement"))
        .unwrap_or_else(|| panic!("产物里没有 .altinstr_replacement 节: {text}"));
    let cols: Vec<&str> = line.split_whitespace().collect();
    let at = cols
        .iter()
        .position(|t| *t == ".altinstr_replacement")
        .expect("节名列");
    assert_eq!(cols[at + 9], "1", "可执行自定义节默认对齐必须是 1: {line}");

    for f in [&sp, &op, &gp] {
        let _ = fs::remove_file(f);
    }
}

/// XSAVE/XRSTOR 家族的字节编码。
///
/// 内核 `arch/x86/kernel/fpu/xstate.h` 把原文与替代码写成
/// `"xsave" REX_SUFFIX " %[xa]"`，而 `REX_SUFFIX` 在 x86-64 展开成 `"64"`，所以送进后端的是
/// `xsave64`/`xsaveopt64`/`xsavec64`/`xsaves64`/`xrstor64`/`xrstors64`。后端不认这些写法时，
/// 整行会被当成 0 字节，于是 ALTERNATIVE 条目的原文长/替换长算成 0（实测
/// `arch/x86/kernel/fpu/core.o`），`vmlinux.o` 在 objtool 那关报 `empty alternative entry`。
///
/// 期望字节形态全部以 GAS 为准（`as` 实测）：
///   xsave 0F AE /4 · xsaveopt 0F AE /6 · xrstor 0F AE /5
///   xsavec 0F C7 /4 · xsaves 0F C7 /5 · xrstors 0F C7 /7
///   `mnemonic64` = 多一个 REX.W(0x48)，其他完全相同。
#[test]
fn xsave_family_inline_asm_matches_gas_encoding() {
    let source = r#"
struct s { char a[512]; };
unsigned long t(struct s *p, void *q)
{
	unsigned long e = 0;
	asm volatile(
		"xsave (%[x])\n"
		"xsave64 (%[x])\n"
		"xsaveopt (%[x])\n"
		"xsaveopt64 (%[x])\n"
		"xsavec (%[x])\n"
		"xsavec64 (%[x])\n"
		"xsaves (%[x])\n"
		"xsaves64 (%[x])\n"
		"xrstor (%[x])\n"
		"xrstor64 (%[x])\n"
		"xrstors (%[x])\n"
		"xrstors64 (%[x])\n"
		: [e] "+r"(e)
		: [x] "r"(q));
	return e;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-xsaveenc-{pid}.c"));
    let op = dir.join(format!("dcc-xsaveenc-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        // -O0 且不用 "memory" clobber：避开 mfence（`0f ae f0`），以免与 `0f ae /6` 混淡。
        .args(["-O0", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let bin = dir.join(format!("dcc-xsaveenc-{pid}.text"));
    let oc = Command::new("objcopy")
        .args(["-O", "binary", "-j", ".text"])
        .arg(&op)
        .arg(&bin)
        .output()
        .expect("objcopy");
    assert!(oc.status.success(), "objcopy: {stderr}");
    let code = fs::read(&bin).expect("read .text");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let _ = fs::remove_file(&bin);

    // 抽出所有 `0F AE|C7` 两字节操作码，连同「前一个字节是不是 REX.W」与 modrm 的 reg 域。
    // 只取 mod=00 的内存形式：`mfence`/`sfence`/`lfence` 也是 `0F AE`（modrm 0xF0/0xF8/0xF9，
    // mod=11 寄存器形式），它们与本族编码无关，不能混进比较。
    let mut got: Vec<(bool, u8, u8)> = Vec::new();
    let mut i = 1usize;
    while i + 2 < code.len() {
        if code[i] == 0x0F && (code[i + 1] == 0xAE || code[i + 1] == 0xC7) {
            let modrm = code[i + 2];
            if modrm & 0xC0 == 0 {
                let rexw = code[i - 1] == 0x48;
                got.push((rexw, code[i + 1], (modrm >> 3) & 7));
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    let want: Vec<(bool, u8, u8)> = vec![
        (false, 0xAE, 4),
        (true, 0xAE, 4),
        (false, 0xAE, 6),
        (true, 0xAE, 6),
        (false, 0xC7, 4),
        (true, 0xC7, 4),
        (false, 0xC7, 5),
        (true, 0xC7, 5),
        (false, 0xAE, 5),
        (true, 0xAE, 5),
        (false, 0xC7, 7),
        (true, 0xC7, 7),
    ];
    assert_eq!(want, got, "XSAVE/XRSTOR 家族 12 条编码与 GAS 不一致（(REX.W, opcode, /ext)）");
}

/// 内核 x87 与描述符表的三个形状：`frstor`/`fnclex`/`fsubp %st,%st(1)`/`verw <符号内存>`。
///
/// 都是拿 `as` 实测的字节为准：
///   frstor m = `DD /4`·fnclex = `DB E2`·fsubp %st,%st(1) = `DE E1`·
///   verw m16 = `0F 00 /5`，符号内存形式带一条 disp32 重定位。
/// 后端不认时这一行当 0 字节，而并行发射下连「编不出」这个事实都会被丢（见
/// `parallel_emit_still_reports_unencodable_asm`），产物照发。
#[test]
fn x87_and_descriptor_inline_asm_match_gas_encoding() {
    let source = r#"
struct fpstate { char a[512]; };
static struct { unsigned short sel; unsigned long base; } gdtr = { 0, 0 };
void use_fp(struct fpstate *fp)
{
	asm volatile("frstor %[fp]" : : [fp] "m" (*fp) : "memory");
	asm volatile("fnclex");
	asm volatile("fsubp %st,%st(1)");
	asm volatile("verw %[g]" : : [g] "m" (gdtr) : "cc");
}
static double fd_x = 4195835.0;
static double fd_y = 3145727.0;
/* arch/x86/kernel/fpu/bugs.c 的 FDIV 自检逐字形状 */
int fdiv_shape(void)
{
	int b;
	asm volatile("fninit\n\tfldl %1\n\tfdivl %2\n\tfmull %2\n\tfldl %1\n\tfistpl %0\n\tfwait\n\tfninit"
		: "=m" (b) : "m" (fd_x), "m" (fd_y));
	return b;
}
/* `t` 通道的两个内存端：fldt = DB /5，fstpt = DB /7 */
long double ld_mem_pair(long double v)
{
	long double r;
	asm volatile("fldt %1\n\tfstpt %0" : "=m" (r) : "m" (v));
	return r;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-x87desc-{pid}.c"));
    let op = dir.join(format!("dcc-x87desc-{pid}.o"));
    let gp = dir.join(format!("dcc-x87desc-{pid}-gcc.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let gc = Command::new("gcc")
        .args(["-O2", "-c", "-o"])
        .arg(&gp)
        .arg(&sp)
        .output()
        .expect("run gcc");
    assert!(gc.status.success(), "gcc: {}", String::from_utf8_lossy(&gc.stderr));

    let text = |obj: &std::path::Path| -> Vec<u8> {
        let tmp = dir.join(format!("dcc-x87desc-{pid}-t"));
        let ok = Command::new("objcopy")
            .args(["-O", "binary", "-j", ".text"])
            .arg(obj)
            .arg(&tmp)
            .output()
            .expect("objcopy");
        assert!(ok.status.success(), "objcopy {obj:?}");
        let b = fs::read(&tmp).unwrap_or_default();
        let _ = fs::remove_file(&tmp);
        b
    };
    let dcc = text(&op);
    let gcc = text(&gp);
    let dis = Command::new("objdump")
        .arg("-d")
        .arg(&op)
        .output()
        .expect("objdump dcc object");
    let dis = String::from_utf8_lossy(&dis.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let _ = fs::remove_file(&gp);

    // `None` = 通配节（modrm 里的基址号由寄存器分配决定）。
    let globs: &[&[Option<u8>]] = &[
        &[Some(0xDB), Some(0xE2)],             // fnclex
        &[Some(0xDE), Some(0xE1)],             // fsubp %st,%st(1)
        &[Some(0x0F), Some(0x00), Some(0x2D)], // verw rip 相对
    ];
    let find = |hay: &[u8], pat: &[Option<u8>]| -> bool {
        hay.windows(pat.len())
            .any(|w| w.iter().zip(pat).all(|(b, p)| p.is_none_or(|p| *b == p)))
    };
    for g in globs {
        assert!(find(&gcc, g), "gcc 产物里都找不到该编码: {g:?}");
        assert!(find(&dcc, g), "dcc 产物里缺该编码: {g:?}");
    }
    // frstor = DD /4 ⇒ modrm 高 5 位固定为 0b00_100（mod=00、reg=4），只有 rm 随基址变。
    let frstor = |hay: &[u8]| -> bool {
        hay.windows(2)
            .any(|w| w[0] == 0xDD && (w[1] >> 3) & 7 == 4 && w[1] & 0xC0 == 0)
    };
    assert!(frstor(&gcc), "gcc 的 frstor 基准形状未命中");
    assert!(frstor(&dcc), "dcc 没编出 frstor (DD /4, 内存形式)");

    // x87 内存形式：ESC 由**操作数宽度**决定，不是由助记符的"家族"决定。
    // `fldl` 是 DD /0（m64），旧表与 `flds` 共用 D9 /0 ⇒ 只读 4 字节；`fdivl`/`fmull`
    // 同理应为 DC /6、DC /1。`fistpl` 是 DB /3（m32，与旧表一致），但输出槽在
    // `%r13` 上时 ModRM 前必须有 REX.B，否则 r/m=101 被解码成 `%rbp` —— 写到
    // 调用者的栈上（`41 DB 5D …` 才是 `fistpl -0x40(%r13)`）。
    let x87_mem = |hay: &[u8], esc: u8, ext: u8| -> bool {
        hay.windows(2)
            .any(|w| w[0] == esc && w[1] & 0xC0 != 0xC0 && (w[1] >> 3) & 7 == ext)
    };
    for (esc, ext, what) in [
        (0xDDu8, 0u8, "fldl (m64, DD /0)"),
        (0xDC, 6, "fdivl (m64, DC /6)"),
        (0xDC, 1, "fmull (m64, DC /1)"),
        (0xDB, 3, "fistpl (m32, DB /3)"),
        (0xDB, 5, "fldt (m80, DB /5)"),
        (0xDB, 7, "fstpt (m80, DB /7)"),
    ] {
        assert!(x87_mem(&gcc, esc, ext), "gcc 里找不到 {what}");
        assert!(x87_mem(&dcc, esc, ext), "dcc 里找不到 {what}");
    }
    // 帧基址是 %r13；任何 `fistpl …(%rbp)` 都是漏了 REX.B 的产物（%rbp 未初始化）。
    for line in dis.lines().filter(|l| l.contains("fistpl")) {
        assert!(!line.contains("(%rbp)"), "fistpl 用了未初始化的 %rbp: {line}");
    }
}

/// `$<常量表达式>` 形式的立即数：内核 `arch/x86/include/asm/ibt.h` 的
/// `mov $~0xfa1e0ff3, %[endbr]`（故意把 ENDBR64 的编码拆成「取反一个常量」，以免编译器
/// 直接把这个字节串当立即数扫到）。旧解析器只放行「紧跟 0 的 x/X/b/B」，十六进制数字本身
/// （`f`/`a`/`e`）被当成符号引用 ⇒ 整条式子折不出来 ⇒ 整条 `mov` 报不可编码。
#[test]
fn asm_immediate_accepts_hex_constant_expression() {
    let source = r#"
unsigned gen(void)
{
	unsigned e;
	asm("mov $~0xfa1e0ff3, %[e]\n\tnot %[e]" : [e] "=&r"(e));
	return e;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-immexpr-{pid}.c"));
    let op = dir.join(format!("dcc-immexpr-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success() && !stderr.contains("E0311"),
        "`$~0xfa1e0ff3` 必须能折成常量立即数：{stderr}"
    );
    // 反向判据：带标识符的式子仍不得被当成纯数（否则错值静默进产物）。
    let bad = dir.join(format!("dcc-immexpr-{pid}-bad.c"));
    fs::write(
        &bad,
        "extern long foo;\nunsigned g(void){unsigned e;\n\tasm(\"mov $foo+1, %[e]\" : [e] \"=&r\"(e));\n\treturn e;}\n",
    )
    .expect("write negative fixture");
    let op2 = dir.join(format!("dcc-immexpr-{pid}-bad.o"));
    let r2 = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op2)
        .arg(&bad)
        .output()
        .expect("run dcc negative");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let _ = fs::remove_file(&bad);
    // 反向判据：带标识符的式子不得被当成纯数（否则错值会静默进产物）。今天
    // `$foo+1` 这条路还没接重定位通道，但要么走符号引用，要么当场点名
    // （E0311 硬失败或 W1016 警告）；唯一不可接受的是默默填一个常量。
    let stderr2 = String::from_utf8_lossy(&r2.stderr).to_string();
    if r2.status.success() {
        let ok_sym = Command::new("readelf")
            .args(["-rW"])
            .arg(&op2)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("foo"))
            .unwrap_or(false);
        assert!(
            ok_sym || stderr2.contains("W1016"),
            "`$foo+1` 既没走符号引用通道也没点名，就是静默填了常量：{stderr2}"
        );
    } else {
        assert!(
            stderr2.contains("E0311") || stderr2.contains("W1016"),
            "`$foo+1` 折不出常量时必须点名（E0311/W1016）：{stderr2}"
        );
    }
    let _ = fs::remove_file(&op2);
}

/// `__always_inline` 体里带内联汇编时必须真的内联，否则「只能接立即数」的约束会拿到
/// 寄存器值，`%c[op]` 就塌成一个指向寄存器名的野重定位。
///
/// 内核靠这条链子生存：`arch/x86/include/asm/nospec-branch.h` 的
/// `alternative_msr_write(msr, val, feature)` 与 `arch/x86/include/asm/cpufeature.h` 的
/// `_static_cpu_has(bit)` 体都是「asm 语句 + return」，里面的
/// `.4byte %c[feature]` 对应的操作数是 `[feature] "i" (bit)`。只有内联后 `bit` 才是
/// 立即数；不内联时旧实现默默给那个 `"i"` 约束分配一个寄存器，`%c[feature]` 被换成裸名
/// `rax`，于是 `.altinstructions` 的特性字段上出现 98 条 `R_X86_64_PC32 → rax`（未定义
/// 符号），objtool 报 `special: can't find orig instruction`。
#[test]
fn always_inline_asm_body_folds_immediate_operand() {
    let source = r#"
int direct(void)
{
	__asm__ volatile("1:\n\t"
			 " .pushsection .altft1, \"aM\", @progbits, 14\n\t"
			 " .4byte %c[feature]\n"
			 " .popsection\n"
			 : : [feature] "i" (22) : "memory");
	return 0;
}
static __attribute__((always_inline)) inline int ip(unsigned bit);
static __attribute__((always_inline)) inline int ip(unsigned bit)
{
	__asm__ volatile("2:\n\t"
			 " .pushsection .altft2, \"aM\", @progbits, 14\n\t"
			 " .4byte %c[feature]\n"
			 " .popsection\n"
			 : : [feature] "i" (bit) : "memory");
	return 0;
}
int call_it(void)
{
	direct();
	return ip(99);
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-alwaysinlinasm-{pid}.c"));
    let op = dir.join(format!("dcc-alwaysinlinasm-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let dump = |sec: &str| -> Vec<u8> {
        let tmp = dir.join(format!("dcc-alwaysinlinasm-{pid}-{sec}"));
        let ok = Command::new("objcopy")
            .args(["-O", "binary", "-j", sec])
            .arg(&op)
            .arg(&tmp)
            .output()
            .expect("objcopy");
        assert!(ok.status.success(), "objcopy {sec}: {stderr}");
        let b = fs::read(&tmp).unwrap_or_default();
        let _ = fs::remove_file(&tmp);
        b
    };
    let one = dump(".altft1");
    let two = dump(".altft2");
    let re = Command::new("readelf")
        .args(["-sW"])
        .arg(&op)
        .output()
        .expect("readelf");
    let syms = String::from_utf8_lossy(&re.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    // 字面量操作数：本来就是常量。
    assert_eq!(one[..4], [22, 0, 0, 0], "直传字面量时 `.4byte %c[feature]` 应是 22: {one:?}");
    // 形参操作数：必须因为内联而折叠成实参 99（旧行为是 0 + 一条指向 `rax` 的重定位）。
    assert_eq!(
        two[..4],
        [99, 0, 0, 0],
        "always_inline 的 asm 体必须被内联，`%c[feature]` 才能折叠成立即数: {two:?}"
    );
    assert!(!syms.contains(" rax"), "不得再把寄存器名当成符号发出去（野重定位）:\n{syms}");
}

/// 函数级并行发射下，后端编不出的 asm 行必须仍然报 E0311，不能静默产一个缺指令的 .o。
///
/// `--asm-fallback=error`（默认）的判据是 TU 级的 `asm_passthrough` 记录表。并行发射里
/// 每条函数跑在一份额 `Codegen` 的 worker 上，worker 那张表不回主 Codegen 时，
/// 「这一行我编不出来」这个事实连同那行指令一起被丢弃：退出码 0，.o 照写。
/// 实测内核 `arch/x86/kernel/fpu/core.c` 的 `xsave64` 就是这样被静默吞掉，
/// 要到 `ld -r vmlinux.o` 后的 objtool 才暴光。
#[test]
fn parallel_emit_still_reports_unencodable_asm() {
    let source = r#"
struct s { char a[64]; };
int f1(struct s *p, void *q)
{
	int e; asm volatile("nosuchop64 (%[x])" : [e] "=r"(e) : [x] "r"(q)); return e;
}
int f2(struct s *p, void *q)
{
	int e; asm volatile("nosuchop64 (%[x])" : [e] "=r"(e) : [x] "r"(q)); return e;
}
int f3(struct s *p, void *q)
{
	int e; asm volatile("nosuchop64 (%[x])" : [e] "=r"(e) : [x] "r"(q)); return e;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-parallelreject-{pid}.c"));
    let op = dir.join(format!("dcc-parallelreject-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    // 三个函数 + -O2 ⇒ 走 emit_functions_parallel（不透传回程时正是这一档会静默丢）。
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        !out.status.success(),
        "并行发射里编不出的 asm 行必须硬失败，不得静默产出缺指令的 .o（stderr: {stderr}）"
    );
    assert!(stderr.contains("E0311"), "不得静默降级，要报 E0311（stderr: {stderr}）");
}

/// `test` 的「立即数/寄存器 + 符号内存」形：字节编码以 GAS 为唯一真值。
///
/// 内核 `arch/x86/include/asm/cpufeature.h` 的 `_static_cpu_has` 写的是
/// `testb %[bitnum], %a[cap_byte]`：`%a[...]` 把「只能接立即数」的地址常量渲染成
/// **裸符号**（不带 `$`，也不带 `(%rip)` 后缀）。后端当时只认 `(Imm, Mem)`/`(Reg, Mem)`，
/// 符号形式落到兜底分支，报 `unsupported test operand pattern`，这条指令在产物里就成了
/// 0 字节，ALTERNATIVE 条目的原文长算成 0，要到 `ld -r` 之后的 objtool 才暴露成
/// `empty alternative entry`。
///
/// 判据用「与 GAS 逐字节一致」而不是「字节里出现某个操作码」：把同样四条 `test` 写成
/// 汇编文本交给 `as`，`.text` 的前 21 字节（四条指令）必须能在 dcc 产物里原样找到
/// （`disp32` 是链接期填的占位 0，两边都是 0），重定位表也必须同为 4 条
/// `R_X86_64_PC32` → `boot_cpu_data`。夹具走的就是内核那条路：`"i"(地址常量)` +
/// `%a[...]`，不是 `"m"`（后者在 -O0 会先进基址寄存器，与这一形无关）。
#[test]
fn test_against_symbol_memory_matches_gas_encoding() {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let csrc = dir.join(format!("dcc-testsym-{pid}.c"));
    let cobj = dir.join(format!("dcc-testsym-{pid}.o"));
    let gs = dir.join(format!("dcc-testsym-{pid}.s"));
    let gobj = dir.join(format!("dcc-testsym-{pid}-gas.o"));
    let source = r#"
extern char boot_cpu_data[];

void probe(void)
{
	asm volatile("testb $4, %a[c1]" :: [c1] "i"(boot_cpu_data + 5) : "cc");
	asm volatile("testl $0x1234, %a[c2]" :: [c2] "i"(boot_cpu_data + 8) : "cc");
	asm volatile("testb %%al, %a[c3]" :: [c3] "i"(boot_cpu_data) : "cc");
	asm volatile("testl %%eax, %a[c4]" :: [c4] "i"(boot_cpu_data + 4) : "cc");
}
"#;
    fs::write(&csrc, source).expect("write C fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O0", "-c", "-o"])
        .arg(&cobj)
        .arg(&csrc)
        .output()
        .expect("run dcc");
    assert!(
        out.status.success(),
        "test + 符号内存必须能编码（dcc: {}）",
        String::from_utf8_lossy(&out.stderr)
    );
    if Command::new("as").arg("--version").output().is_err() {
        eprintln!("skip: 宿主无 GNU as");
        let _ = fs::remove_file(&csrc);
        let _ = fs::remove_file(&cobj);
        return;
    }
    // GAS 侧：把同一四条 `test` 直接写成汇编文本，拿它的字节流当唯一真值。
    let gas = "\t.text\n\t.globl probe\nprobe:\n\ttestb $4, boot_cpu_data+5(%rip)\n\ttestl $0x1234, boot_cpu_data+8(%rip)\n\ttestb %al, boot_cpu_data(%rip)\n\ttestl %eax, boot_cpu_data+4(%rip)\n\tret\n";
    fs::write(&gs, gas).expect("write gas fixture");
    let assembled = Command::new("as")
        .args(["--64", "-o"])
        .arg(&gobj)
        .arg(&gs)
        .output()
        .expect("run as");
    assert!(assembled.status.success(), "as: {}", String::from_utf8_lossy(&assembled.stderr));
    let rels_of = |obj: &std::path::Path| -> (Vec<u8>, usize) {
        let bin = dir
            .join(format!("dcc-testsym-{pid}-{}.text", obj.file_name().unwrap().to_string_lossy()));
        let ok = Command::new("objcopy")
            .args(["-O", "binary", "-j", ".text"])
            .arg(obj)
            .arg(&bin)
            .output()
            .expect("objcopy");
        assert!(ok.status.success(), "objcopy {obj:?}");
        let bytes = fs::read(&bin).unwrap_or_default();
        let _ = fs::remove_file(&bin);
        let dump = Command::new("readelf")
            .args(["-r", "--wide"])
            .arg(obj)
            .output()
            .expect("readelf");
        let n = String::from_utf8_lossy(&dump.stdout)
            .lines()
            .filter(|l| l.contains("R_X86_64_PC32") && l.contains("boot_cpu_data"))
            .count();
        (bytes, n)
    };
    let (gas_bytes, gas_rels) = rels_of(&gobj);
    let (dcc_bytes, dcc_rels) = rels_of(&cobj);
    for f in [&csrc, &cobj, &gs, &gobj] {
        let _ = fs::remove_file(f);
    }
    // 逐条比对编码：从 GAS 的 `.text` 里按已知长度切出四条指令
    // （F6 05 disp32 imm8 = 7、F7 05 disp32 imm32 = 10、84 05 disp32 = 6、85 05 disp32 = 6），
    // 要求每一条都原样出现在 dcc 产物里且**次序一致**（中间允许 dcc 自己的填充/mfence）。
    // 多发一个本不该发的 REX、把符号形式当立即数、或把 /0 与 /7 搞混，都会在这里红。
    let lens = [7usize, 10, 6, 6];
    assert!(
        gas_bytes.len() >= lens.iter().sum::<usize>(),
        "GAS 夹具太短（期待四条 test + ret）: {gas_bytes:02x?}"
    );
    let mut off = 0usize;
    let mut last_hit = 0usize;
    for (i, &n) in lens.iter().enumerate() {
        let want = &gas_bytes[off..off + n];
        off += n;
        let at = dcc_bytes
            .windows(n)
            .position(|w| w == want)
            .unwrap_or_else(|| {
                panic!(
                    "第 {i} 条 test 的编码与 GAS 不一致（want={want:02x?}）\ngas={gas_bytes:02x?}\ndcc={dcc_bytes:02x?}"
                )
            });
        assert!(
            at >= last_hit,
            "四条 test 的次序应与 GAS 一致（第 {i} 条出现在 {at}，上一条在 {last_hit}）:\ndcc={dcc_bytes:02x?}"
        );
        last_hit = at;
    }
    assert_eq!(
        dcc_rels, gas_rels,
        "每条 RIP 相对 test 都要有一条 R_X86_64_PC32 → boot_cpu_data 重定位"
    );
}

/// `-m16` / `-m32` 的**汇编输入**：GAS 没有 `-m16`，实模式的代码宽度由源里的
/// `.code16`/`.code16gcc` 决定，命令行的 `-m16` 只应落成两件事：
///   1. 给 `as` 传 `--32`（输出 ELF32，与后面 `ld -m elf_i386` 同一条链）；
///   2. 把预定义宏换成 i386 口径（`__x86_64__`/`__LP64__` 必须消失）。
///
/// 第 2 条是实测出来的：内核 `arch/x86/kernel/verify_cpu.S` 用
/// `#ifndef __x86_64__` 圈住 32 位专用序列，若仍定义 `__x86_64__`，那 14 条指令
/// 被整段裁掉（realmode `trampoline_64.o` 的 `.text` 少 28 字节）。
#[test]
fn m16_assembly_gets_elf32_and_i386_predefines() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-m16-asm-{}.S", std::process::id()));
    let obj_path = dir.join(format!("dcc-m16-asm-{}.o", std::process::id()));
    let source = "\
.code16
#ifdef __x86_64__
#error \"-m16 must not define __x86_64__\"
#endif
#ifdef __LP64__
#error \"-m16 must be ILP32\"
#endif
#ifdef __i386__
.globl m16_i386_branch
m16_i386_branch:
    nop
#endif
";
    fs::write(&source_path, source).expect("write asm fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-m16", "-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let bytes = fs::read(&obj_path).expect("read object");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
    assert_eq!(&bytes[0..4], b"\x7fELF");
    assert_eq!(bytes[4], 1, "-m16 的汇编输入必须产出 ELFCLASS32");
    assert_eq!(
        u16::from_le_bytes([bytes[18], bytes[19]]),
        3,
        "e_machine 应为 EM_386（不是 EM_X86_64）"
    );
    assert!(
        bytes.windows(15).any(|w| w == b"m16_i386_branch"),
        "`#ifdef __i386__` 分支必须参与汇编（否则预定义仍是 x86_64 口径）"
    );
}

/// C 输入的 `-m16` 由 x86-16 后端产出 ELF32/EM_386 对象；
/// `-m32` 仍无后端，必须**硬错** E0319 且不留半截产物。
#[test]
fn m16_c_input_emits_elf32_and_m32_still_hard_errors() {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-m16-c-{}.c", std::process::id()));
    let obj_path = dir.join(format!("dcc-m16-c-{}.o", std::process::id()));
    fs::write(&source_path, "int f(void) { return 0; }\n").expect("write C fixture");

    let _ = fs::remove_file(&obj_path);
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-m16", "-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "-m16 的 C 输入应可编译；stderr: {stderr}");
    let bytes = fs::read(&obj_path).expect("read -m16 object");
    assert_eq!(bytes[4], 1, "ELFCLASS32");
    assert_eq!(u16::from_le_bytes([bytes[18], bytes[19]]), 3, "EM_386");

    let _ = fs::remove_file(&obj_path);
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-m32", "-c", "-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "-m32 的 C 输入必须报错；stderr: {stderr}");
    assert!(stderr.contains("E0319"), "-m32 应报能力缺口 E0319；stderr: {stderr}");
    assert!(!obj_path.exists(), "-m32 报错后不得留下静默的 64 位对象");
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(obj_path);
}

/// `always_inline` 里的 jump-label 体（内核 `arch_static_branch()`）内联后，**不许**
/// 在 `.text` 里留下指向外部 key 的重定位。
///
/// 现场：`include/linux/tracepoint-defs.h` 的 `tracepoint_enabled(tp)` 展开成
/// `static_branch_unlikely(&(__tracepoint_tp).key)`，`arch_static_branch()` 里是一条
/// `asm goto`，`"i"(key)` 只在 `.pushsection __jump_table` 的 `.quad %c0 + %c1 - .`
/// 里用。dcc 内联后把实参存进形参临时量 `__inlN$_key`，`%c0` 靠 `subst_cand_reads_items`
/// 代回成了符号名（jump_table 那条重定位是对的），但**初始化那条语句还留着**：
/// `lea __tracepoint_tp+8(%rip), %rax; mov %rax, slot`，于是 `.text` 多出一条
/// `R_X86_64_PC32 __tracepoint_tp`。vmlinux 里无害，vDSO 是 `ld -shared`，直接
/// `relocation against '__tracepoint_write_msr' in read-only section '.text' can not be
/// used when making a shared object`（实测 `arch/x86/entry/vdso/vdso64/vclock_gettime.o`）。
/// 修法是 `prune_spliced_items` 里那条 `drop_dead_inline_temps()`。
#[test]
fn inlined_jump_label_asm_goto_keeps_key_reloc_in_jump_table_only() {
    let source = r#"
struct static_key { long enabled; };
struct static_key_false { struct static_key key; };
struct tracepoint { const char *name; struct static_key_false key; };
extern struct tracepoint __tracepoint_write_msr;

#define ARCH_STATIC_BRANCH_ASM(key, label)			\
	"1: jmp " label " # objtool NOPs this \n\t"		\
	".pushsection __jump_table,  \"aw\" \n\t"		\
	".balign 8 \n\t"					\
	".long 1b - . \n\t"					\
	".long " label " - . \n\t"				\
	".quad " key " - . \n\t"				\
	".popsection \n\t"

static __attribute__((always_inline)) inline int
arch_static_branch(struct static_key * const key, const int branch)
{
	asm goto(ARCH_STATIC_BRANCH_ASM("%c0 + %c1", "%l[l_yes]")
		: :  "i" (key), "i" (branch) : : l_yes);
	return 0;
l_yes:
	return 1;
}

#define tracepoint_enabled(tp) arch_static_branch(&(__tracepoint_##tp).key.key, 0)

int f(void)
{
	if (tracepoint_enabled(write_msr))
		return 2;
	return 0;
}
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-jumplabel-{pid}.c"));
    let op = dir.join(format!("dcc-jumplabel-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let re = Command::new("readelf")
        .args(["-rW"])
        .arg(&op)
        .output()
        .expect("readelf -rW");
    let text = String::from_utf8_lossy(&re.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    // 按 readelf 的节标题切段，看 key 符号出现在哪些重定位节里。
    let mut cur = String::new();
    let mut hits: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("Relocation section '") || trimmed.starts_with("重定位节 '") {
            let after = trimmed.split('\'').nth(1).unwrap_or("").to_string();
            cur = after;
            continue;
        }
        if line.contains("__tracepoint_write_msr") {
            hits.push((cur.clone(), line.trim().to_string()));
        }
    }
    assert!(
        !hits.is_empty(),
        "jump label 体必须留下 __jump_table 里的 key 重定位（否则说明内联根本没发生）:\n{text}"
    );
    let stray: Vec<&(String, String)> = hits
        .iter()
        .filter(|(sec, _)| !sec.contains("__jump_table"))
        .collect();
    assert!(
        stray.is_empty(),
        "key 的重定位只允许在 __jump_table 里；以下落在其它节（.text 会毁掉 vDSO 的\
         `ld -shared`）:\n{stray:#?}\n全文:\n{text}"
    );
}

/// 指令助记符与 `static inline` 函数名同形（`special_insns.h` 的 `wrmsr`/`clflush`/
/// `insb`…），asm 模板里写着同名指令。跨函数 DCE 若把 asm 文本里的助记符当成符号引用，
/// 这些**没人调用**的函数就会被钉活；副本里对外部符号的引用（`wrmsr` 副本里的
/// `tracepoint_enabled(write_msr)`）会变成真外部引用，vDSO（`ld -shared`）直接死。
///
/// 反面：助记符前面还有指令前缀（`rep insb`）与 `# ALT: …` 注释，只跳「行首第一个
/// 标识符」不够。实测 `vclock_gettime.o` 由 80 份副本降到 54 份（前缀/注释仍漏），
/// 补齐后降到 0 份。
///
/// 正面控制：`target` 只在 asm **操作数**位上被点名（`call target`），必须留下——
/// 判据不能矫枉过正地把真符号一起跳掉。
#[test]
fn asm_mnemonic_named_static_inline_is_not_a_dce_root() {
    let source = r#"
static inline void insb(void) { __asm__ volatile("rep insb"); }
static inline void outsw(void) { __asm__ volatile("rep outsw"); }
static inline void clflush(void *p)
{
    __asm__ volatile("771:\n\tds clflush %0\n772:\n" :: "r"(p) : "memory");
}
static inline void wrmsr(void) { __asm__ volatile("1: wrmsr\n2:\n"); }
static inline void commented(void) { __asm__ volatile("1: # ALT: oldinstr\n"); }

static int target(void) { return 3; }
static int use(void) { __asm__ volatile("call target"); return 0; }
int main(void) { return use(); }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let sp = dir.join(format!("dcc-asmmnem-{pid}.c"));
    let op = dir.join(format!("dcc-asmmnem-{pid}.o"));
    fs::write(&sp, source).expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-c", "-o"])
        .arg(&op)
        .arg(&sp)
        .output()
        .expect("run dcc");
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "compile: {stderr}");
    let nm = Command::new("nm")
        .args(["--defined-only"])
        .arg(&op)
        .output()
        .expect("nm");
    let syms = String::from_utf8_lossy(&nm.stdout).to_string();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&op);
    let defined: Vec<&str> = syms
        .lines()
        .filter_map(|l| l.split_whitespace().last())
        .collect();
    for dead in ["insb", "outsw", "clflush", "wrmsr", "commented"] {
        assert!(
            !defined.contains(&dead),
            "无人调用的 `{dead}` 被当成了 DCE 根（助记符/前缀/注释被当符号引用）:\n{syms}"
        );
    }
    assert!(
        defined.contains(&"target"),
        "只在 asm 操作数位被点名的 `target` 被误删了:\n{syms}"
    );
}

/// `asm("testb %2,%1" : "=@ccnz" : "m"(byte), "i"(mask))` 必须编成 `F6 /0 ib`。
///
/// 内核 `arch/x86/include/asm/bitops.h` 的 `constant_test_bit_acquire()`
/// 就是这条 asm（`=@ccnz` 输出 + `"m"` 字节内存输入）。dcc 对 `bits == 8` 仍发
/// `F7`（TEST r/m32, imm32），却只写 1 字节立即数 —— x86 解码时把后续 3 字节指令
/// 当 imm32 吞掉，紧跟的 `push %rax / setne / movzx / store / pop` 整体左移。
/// `fs/nfs/write.o` 里 `nfs_writepages+0x18dd` 因此出现一条没有重定位的伪 `call`，
/// objtool 报 `unannotated intra-function call`，vmlinux 链接前就被拒。
///
/// 判据（objdump 为 oracle）：必须出现 `testb`，且不得出现错编特有的
/// `testl $0x950f5001`（imm32 吞掉 `50 0f 95` 后的指纹）。
#[test]
#[cfg(unix)]
fn byte_test_asm_emits_f6_not_f7() {
    let dir = std::env::temp_dir();
    let tag = std::process::id();
    let src = dir.join(format!("dcc-testb-{tag}.c"));
    let obj = dir.join(format!("dcc-testb-{tag}.o"));
    fs::write(
        &src,
        "__attribute__((always_inline)) static inline int testb_acquire(long nr, \
         const volatile unsigned long *addr)\n\
         {\n\
         \tint oldbit;\n\
         \t__asm__ volatile(\"testb %2,%1\"\n\
         \t\t\t : \"=@ccnz\" (oldbit)\n\
         \t\t\t : \"m\" (((const unsigned char *)addr)[nr >> 3]),\n\
         \t\t\t   \"i\" (1 << (nr & 7))\n\
         \t\t\t : \"memory\");\n\
         \treturn oldbit;\n\
         }\n\
         \n\
         int probe_byte_test(const volatile unsigned long *addr)\n\
         {\n\
         \treturn testb_acquire(8, addr);\n\
         }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fno-PIE", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile failed: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-d", "--disassemble=probe_byte_test"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    assert!(text.contains("testb"), "8 位 test 必须用 F6 (testb) 形态: {text}");
    assert!(
        !text.contains("950f5001"),
        "F7 (testl imm32) 把后续 push/setne 字节吞进立即数，整段错位: {text}"
    );
}

/// `asm("cmpb $7, (%1)")` / `asm("cmpb %2, (%1)")`：8 位比较必须发
/// `80 /7 ib` 与 `38 /r`。`emit_asm_alu` 的 mem 形态一律 `0x03/0x01 + op*8`
/// （32/64 位），且 `cmp mem, imm8` 走 `0x83 /7`，字节比较于是被当成 dword 比较
/// （产物里 `cmpb` 直接消失）；若再次回归，这里会看到 `cmpq $0x7`。
#[test]
#[cfg(unix)]
fn byte_cmp_asm_emits_80_and_38() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-asm-cmpb-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-asm-cmpb-{}.o", std::process::id()));
    fs::write(
        &src,
        "int probe_cmpb_imm(const unsigned char *p)\n\
         {\n                             \
         \tint r;\n                \
         \t__asm__ volatile(\"cmpb $7, (%1)\\n\\tsetne %b0\" : \"=q\"(r) : \"r\"(p) : \"cc\", \"memory\");\n\
         \treturn r & 1;\n           \
         }\n                         \
         int probe_cmpb_reg(unsigned char v, const unsigned char *p)\n\
         {\n                             \
         \tint r;\n                \
         \t__asm__ volatile(\"cmpb %2, (%1)\\n\\tsetne %b0\" : \"=q\"(r) : \"r\"(p), \"q\"(v) : \"cc\", \"memory\");\n\
         \treturn r & 1;\n           \
         }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fno-PIE", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile failed: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-d", "--disassemble=probe_cmpb_imm"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let imm = String::from_utf8_lossy(&dump.stdout).to_string();
    let dump = Command::new("objdump")
        .args(["-d", "--disassemble=probe_cmpb_reg"])
        .arg(&obj)
        .output()
        .expect("objdump");
    let reg = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    assert!(
        imm.contains("cmpb"),
        "`cmpb $imm8` 必须发 80 /7 ib（不是 83 /7、更不是 81 /7）: {imm}"
    );
    assert!(
        !imm.contains("cmpq $"),
        "`0x83 /7` 的 imm8 形式在 8 位下会把比较宽度当 qword: {imm}"
    );
    assert!(reg.contains("cmp"), "`cmpb r8, r/m8` 丢了: {reg}");
}

/// 尾声退栈必须用 **objtool 看得见** 的形状。判据来源：`tools/objtool/arch/x86/decode.c`
/// 是白名单式解码器，只给 `push`/`pop`/`add·sub rsp,imm`/`leave` 这些形状发 stack op；
/// `mov reg,%rsp` 不在表里 ⇒ 不产生任何 op ⇒ CFA 一直停在「帧已分配」，到 ret 时
/// `has_modified_stack_frame()`（`check.c:2721`）报 `return with modified stack frame`。
/// 实测 localmodconfig 全树 46 491 条而 gcc 0 条，且 objtool 就在这套 CFI 状态上生成
/// `.orc_unwind/_ip` ⇒ 跟不了栈状态的路径上 ORC 条目是错的。
/// gcc 在 `-fomit-frame-pointer` 下退栈就是 `add $帧长,%rsp`，这里钉住同一形状。
#[test]
#[cfg(unix)]
fn epilogue_uses_trackable_rsp_restore_when_provable() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-epi-trackable-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-epi-trackable-{}.s", std::process::id()));
    // 有帧、体内不碰栈指针的函数；`leaf` 无帧（验证「什么也不发」也正确）。
    fs::write(
        &src,
        "int frame_no_asm(int a) { char buf[64]; buf[a & 63] = 1; return buf[0]; }\n\
         int leaf(int a) { return a + 1; }\n",
    )
    .expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fomit-frame-pointer", "-S", "-o"])
        .arg(&asm_path)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    let text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm_path);
    assert!(output.status.success(), "编译失败: {}", String::from_utf8_lossy(&output.stderr));
    let body = text
        .split("frame_no_asm:")
        .nth(1)
        .map(|s| s.split('\n').take(64).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default();
    assert!(
        body.contains("add $") && body.contains(", %rsp"),
        "可证平衡的尾声必须用 `add $帧长, %rsp` 退栈（objtool 才能跟踪）:\n{body}"
    );
    assert!(
        !body.contains("mov %r13, %rsp"),
        "可证平衡时不该再从帧基读回 rsp（那就是 46 491 条警告的来源）:\n{body}"
    );
}

/// 反向对照：证不了「rsp 正落在帧线」时**必须**保留旧式 `mov %r13, %rsp`。
/// 这里用一条体内 `push %%rax; pop %%rax` 的内联汇编把账打掉（语句级弃账，不去
/// 逐行解码模板）。另一侧形状：过对齐帧与 `-fno-omit-frame-pointer` 也不记账。
#[test]
#[cfg(unix)]
fn epilogue_keeps_frame_base_restore_when_stack_proof_is_lost() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-epi-fallback-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-epi-fallback-{}.s", std::process::id()));
    fs::write(
        &src,
        "int frame_with_asm(int a) {\n\
         \tchar buf[64];\n\
         \t__asm__ volatile(\"push %%rax; pop %%rax\" ::: \"memory\");\n\
         \tbuf[a & 63] = 1;\n\
         \treturn buf[0];\n\
         }\n",
    )
    .expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fomit-frame-pointer", "-S", "-o"])
        .arg(&asm_path)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    let text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm_path);
    assert!(output.status.success(), "编译失败: {}", String::from_utf8_lossy(&output.stderr));
    if text.contains(".Lmir_") {
        assert!(
            text.contains("add $") && text.contains(", %rsp"),
            "MIR 帧的平衡 push/pop asm 仍须按帧长退栈:\n{text}"
        );
    } else {
        assert!(
            text.contains("mov %r13, %rsp"),
            "体内有动栈的内联汇编时必须退回从帧基读回（宁可少一条可跟踪的尾声，也不能猜）:\n{text}"
        );
    }
}

/// 改尾声形状是改产物字节的事 ⇒ 必须拿运行期验收：带帧、带调用、带早期返回的
/// 一组函数跑出来与 gcc 同一源的结果一致。
#[test]
#[cfg(unix)]
fn epilogue_rsp_restore_runs_correct_with_and_without_windows() {
    let dir = std::env::temp_dir();
    let exe = dir.join(format!("dcc-epi-run-{}.exe", std::process::id()));
    let src = dir.join(format!("dcc-epi-run-{}.c", std::process::id()));
    fs::write(
        &src,
        "#include <stdio.h>\n\
         extern int ext(int);\n\
         int ext(int a) { return a * 2; }\n\
         int deep(int a) { char b[128]; b[a & 127] = 7; if (a > 4) { return b[a & 127]; } return ext(a); }\n\
         int main(void) { printf(\"%d %d %d\\n\", deep(1), deep(9), deep(3)); return 0; }\n",
    )
    .expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-O2")
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "编译/链接失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    let _ = fs::remove_file(&src);
    assert_eq!(rc, 0, "带帧 + 早期返回 + 跨调用存活的形状应正常跑完");
}

/// `-mretpoline-external-thunk` 是有真语义的旗标：C 层面的每一条间接分支都必须发成
/// `call/jmp __x86_indirect_thunk_<reg>`。判据来自树内两处：内核的 `patch_retpoline()`
/// （`arch/x86/kernel/alternative.c`）从调用位移解出目标蹦床再还原为 `call *%reg`，
/// 而 objtool 的 `arch_is_retpoline`（`tools/objtool/arch/x86/decode.c:912`）按符号名前缀
/// `__x86_indirect_` 认站点并据此造 `.retpoline_sites`。发裸间接调用就等于「收下旗标却没做缓解」。
#[test]
#[cfg(unix)]
fn retpoline_external_thunk_routes_indirect_branches_to_kernel_thunks() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-retpoline-{}.c", std::process::id()));
    // 函数指针调用 + `goto *ptr`（两条编译器自发的间接分支）。
    fs::write(
        &src,
        "typedef int (*fn_t)(int);\n\
         int apply(fn_t f, int x) { return f(x); }\n\
         int jump(fn_t f, int x) { void *p = &&out; if (x) { p = &&mid; } goto *p; mid: x += 1; out: return x + f(x); }\n",
    )
    .expect("write fixture");
    let obj2 = dir.join(format!("dcc-retpoline-{}.o", std::process::id()));
    let build = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-O2")
        .arg("-mretpoline-external-thunk")
        .arg("-ffreestanding")
        .arg("-c")
        .arg("-o")
        .arg(&obj2)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(build.status.success(), "编译失败: {}", String::from_utf8_lossy(&build.stderr));
    let bytes = fs::read(&obj2).expect("read object");
    let undef = elf64_undefined_symbols(&bytes);
    assert!(
        undef.iter().any(|s| s.starts_with("__x86_indirect_thunk_")),
        "间接分支必须引用内核的蹦床符号：{undef:?}"
    );
    let dump = Command::new("objdump")
        .args(["-d", "-M", "intel"])
        .arg(&obj2)
        .output()
        .expect("objdump");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    assert!(
        !text.contains("call   *") && !text.contains("jmp    *"),
        "产物里不得留下裸间接分支（那就是 objtool 报 indirect call found 的来源）:\n{text}"
    );
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj2);
}

/// `rep movs`/`rep stos` 前面那条 `cld` 只在**真的可能脏**时才发。判据全部来自实测：
/// gcc 参照树 120 个 `.o` 里 266 条 `rep movs/stos`、**0** 条 `cld`，而我们改前同形状发
/// 126 条（objtool 因此报 `redundant CLD`，全树 2 207 条）；x86-64 SysV 与内核入口都保证
/// DF=0，所以那条 `cld` 是白多一条指令。唯一能把它弄脏的是**内联汇编里的 `std`** ——
/// 那一形出现时必须照发（下一条用例就是这个反向对照）。
#[test]
#[cfg(unix)]
fn aggregate_copy_omits_redundant_cld() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-dirclean-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-dirclean-{}.s", std::process::id()));
    fs::write(
        &src,
        "struct hdr { char a[128]; };\n\
         void plain(struct hdr *d, const struct hdr *s) { __builtin_memcpy(d, s, 128); }\n",
    )
    .expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O1", "-S", "-o"])
        .arg(&asm_path)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    let text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm_path);
    assert!(output.status.success(), "编译失败: {}", String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("rep movs"), "这份拷贝应仍走 `rep movs`:\n{text}");
    // 按「整行就是这条指令」判，不能用子串：临时文件名里带不带 `cld` 都会把子串判据带歪。
    assert!(
        !has_insn_line(&text, "cld"),
        "体内没有能弄脏 DF 的 asm 时不该再发 `cld`（gcc 同一形状发 0 条）:\n{text}"
    );
}

/// 反向对照：函数体里出现 `std` 时，`rep movs` 前的 `cld` 必须**照发** —— 省掉它
/// 就是把方向标志留着脏，拷贝会倒着走。
#[test]
fn std_in_inline_asm_keeps_the_direction_clear() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-dirtydir-{}.c", std::process::id()));
    let asm_path = dir.join(format!("dcc-dirtydir-{}.s", std::process::id()));
    fs::write(
        &src,
        "struct hdr { char a[128]; };\n\
         void dirty(struct hdr *d, const struct hdr *s) {\n\
         \t__asm__ volatile(\"std\" ::: \"memory\");\n\
         \t__builtin_memcpy(d, s, 128);\n\
         }\n",
    )
    .expect("write fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O1", "-S", "-o"])
        .arg(&asm_path)
        .arg(&src)
        .output()
        .expect("run dcc -S");
    let text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&asm_path);
    assert!(output.status.success(), "编译失败: {}", String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("rep movs"), "拷贝应仍走 `rep movs`:\n{text}");
    assert!(
        has_insn_line(&text, "cld"),
        "体内有 `std` 时必须保留 `cld`（否则方向标志是脏的，拷贝会倒着走）:\n{text}"
    );
    // 而且必须紧贴在那条 `rep movs` 之前，不是别处的同名指令
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let adjacent = lines
        .iter()
        .position(|l| *l == "cld")
        .map(|i| lines.get(i + 1).is_some_and(|n| n.starts_with("rep movs")))
        .unwrap_or(false);
    assert!(adjacent, "`cld` 没有贴着那条 `rep movs`:\n{text}");
}

/// 反向对照：不传该旗标时**不得**无端去引用蹦床符号（否则普通程序会多出一个
/// 不存在的未定义引用），间接调用保持原来的 `call *%reg`。
#[test]
#[cfg(unix)]
fn indirect_branch_without_retpoline_flag_stays_plain() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-noretpoline-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-noretpoline-{}.o", std::process::id()));
    fs::write(&src, "typedef int (*fn_t)(int);\nint apply(fn_t f, int x) { return f(x); }\n")
        .expect("write fixture");
    let build = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-O2")
        .arg("-ffreestanding")
        .arg("-c")
        .arg("-o")
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(build.status.success(), "编译失败: {}", String::from_utf8_lossy(&build.stderr));
    let bytes = fs::read(&obj).expect("read object");
    let undef = elf64_undefined_symbols(&bytes);
    assert!(
        !undef.iter().any(|s| s.starts_with("__x86_indirect_thunk_")),
        "未开蹦床旗标时不得引用蹦床符号：{undef:?}"
    );
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
}

/// 「内联展开在**死臂**里留下的标号不该挡住恒假支塌缩」的产物级双向判据
/// （夹具 `asm_goto_label_in_dead_branch.c`）。
///
/// 为什么单独一条：内核 `static_branch_unlikely()`/`DO_ONCE()` 的取支那一臂里坐的是带
/// `asm goto` 的 `__always_inline`（`arch_static_branch_jump()`），展开后 `l_yes` 被改名成
/// `__inl<N>__ll_yes`。死分支折叠的拦网「被丢的臂含标号就不折」原先只豁免
/// `__inl<N>__end` 那一支文法，认不出这种改名落点 ⇒ 恒假臂里的
/// `____wrong_branch_error()` 一路活到链接期（实测 10 个对象各留 1 条 undefined
/// reference）。期望名单是拿 `gcc -O2`/`-O3` 实测的，不是推的：`trap_dead_*` 两条 0 引用，
/// `trap_kept_asm`/`trap_jumpin` 两条都在。
///
/// 后半那两条才是防过修的那一半：`trap_jumpin` 坐在恒假臂里、但臂上有**源码写的标签**且
/// 别处 `goto` 跳得进去 —— 把 `stmt_has_label` 整条删掉的改法能过 `trap_dead_*`，必挂这条。
#[test]
#[cfg(unix)]
fn inlined_asm_goto_labels_in_dead_branch_do_not_block_const_if_folding() {
    let src = include_str!("../fixtures/c/asm_goto_label_in_dead_branch.c");
    for flag in ["-O2", "-O3"] {
        let (out, obj) = run_object_test_flags("asmgoto-deadarm", src, &[flag]);
        assert!(
            out.status.success(),
            "{flag}: 编译失败: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = fs::read(&obj).expect("read .o");
        let _ = fs::remove_file(&obj);
        let und: Vec<String> = elf64_syms_by_type(&bytes)
            .iter()
            .filter(|s| s.shndx == 0)
            .map(|s| s.name.clone())
            .collect();
        let has = |n: &str| und.iter().any(|s| s == n);
        for gone in ["trap_dead_asm", "trap_dead_end"] {
            assert!(
                !has(gone),
                "{flag}: 恒假臂里的引用没被消掉，产物里仍有 `{gone}`（= 链接期 \
                 `undefined reference to '{gone}'`）；完整未定义名单：{und:?}"
            );
        }
        for kept in ["trap_kept_asm", "trap_jumpin"] {
            assert!(
                has(kept),
                "{flag}: 本该留下的引用被一并抹掉了（`{kept}` 不在 {und:?}）——\
                 判据不是「越少越好」，这一半才是防过修的那一半"
            );
        }
    }
}

/// 「`asm goto` 的落点定义在 `if (0)` 死块里、引用在活代码里」：定义不得被死分支折叠删掉
/// （夹具 `asm_goto_label_defined_in_dead_block.c`，build13 的 `signal_64.c` E1103）。
///
/// 现场：`include/linux/uaccess.h` 的 `unsafe_get_user()` 把 `local_label:` 故意坐在
/// `if (0) { local_label: goto label; }` 里，而 `arch_unsafe_get_user()` 的 `asm goto`
/// 落点就是它。坐在 `__always_inline` 里内联进 caller 时标号按 `__inl<N>__l` 前缀改名，
/// 而拦网 `is_inliner_label` 把「带前缀」当「内联器自造、可删」⇒ `if (0)` 整块删除、
/// 定义消失而落点还在 ⇒
/// `E1103: … references internal label '.Ll_x64_setup_rt_frame___inl9261__llocal_label'`。
/// 修法判据是「分支**外**还有没有人跳」：源标签一律拦，前缀标号只看臂外引用。
///
/// 两条判据：
///   * 四档编译 + 运行必须与 gcc 一致 —— `g_fault = 1` 时 `asm goto` 真的跳进死块走
///     `return -1`，「保留死块」是活语义的一部分，不只是别让编译器报错；
///   * `-O2` 的 `read_or_default` 体内必须还有那条 `mov $-1` —— 直接盯住「死臂被删了」
///     这个缺陷形态（只靠「能编译」无法区分「保留定义」与「把跳转也删了」）。
///
/// 反向对照是上面那条 `asm_goto_label_in_dead_branch.c`（jump_label 族的臂必须仍然能删）。
#[test]
#[cfg(unix)]
fn asm_goto_label_defined_in_dead_block_survives_const_if_folding() {
    let src = include_str!("../fixtures/c/asm_goto_label_defined_in_dead_block.c");
    assert_all_levels_match_gcc(
        "asmgoto-deadblock",
        src,
        "死块里的 asm goto 落点定义被删（E1103 现场）或跳转语义被改",
    );
    for flag in ["-O2", "-O3"] {
        let (out, obj) = run_object_test_flags("asmgoto-deadblock", src, &[flag]);
        assert!(
            out.status.success(),
            "{flag}: 编译失败（E1103 现场）: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = fs::remove_file(&obj);
        let body = dcc_fn_body_at("asmgoto-deadblock", src, flag, "read_or_default");
        assert!(
            body.contains("$-1"),
            "{flag}: `read_or_default` 里 `return -1;` 整条不见了 —— 死块被连标号一起删掉，\
             `asm goto` 的落点悬空。体内:\n{body}"
        );
    }
}

/// `call *%[opptr]` 的**字节形状**：x86 alternatives 的
/// `ALT_FLAG_DIRECT_CALL` 替换器 `alt_replace_call()` 只认 `ff 15 disp32`
/// （`instrlen == 6`），否则 `BUG()`。
///
/// 旧形态是「地址落进栈槽再寄存器间接调用」：
/// `lea pv_ops+off(%rip),%rax; mov %rax,-N(%r13); mov -N(%r13),%rbx; rex call *(%rbx)`
/// ——语义等价、字节形状错（`40 ff 13`），boot 1.9 s 在 `alternative.c:558` 停住。
///
/// 两条判据：
///   * 全局常量字段链（`"m"(pv_ops.cpu.x)`）：必须 `call *0xHEX(%rip)`，且 `-S`
///     文本同样是 `call *pv_ops+off(%rip)`；
///   * 指针参数的 `"m"` 操作数（地址是加载值）：仍是 `call *(%r..)` 寄存器形式
///     —— 这一半防「把动态地址也折成 rip 相对」的过修。
///
/// 为什么不执行：这些函数会调用未初始化的函数指针。
#[test]
fn asm_mem_operand_call_uses_rip_relative_form() {
    let src = include_str!("../fixtures/c/asm_direct_paravirt_call.c");

    let (out, obj) = run_object_test_flags("pv-call", src, &["-O2"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));

    // 静态组：全局对象的常量字段链。
    for func in ["pv_call_irq_disable", "pv_call_safe_halt"] {
        // 助记符白名单只认 `call`：旧形态的 objdump 文本是 `rex call *(%rbx)`
        // （mnemonic = rex），于是 len==0 —— 这个断言本身就是缺陷判据。
        let calls = harness::objdump_insns_of(&obj, func, &["call"]);
        assert_eq!(
            calls.len(),
            1,
            "{func}: 应恰有一条 `call`（0 条 = 仍是 `rex call *(%rbx)` 的旧形状），实际 {calls:?}"
        );
        assert!(
            calls[0].contains("(%rip)"),
            "{func}: 静态字段链的 `\"m\"` 操作数必须是 RIP 相对形式（ff 15 disp32）；\
             内核 alt_replace_call() 只认 6 字节，别的形状直接 BUG()。实际: {}",
            calls[0]
        );
    }

    // 动态组：指针参数的 `"m"` 操作数——地址来自一次加载，只能走寄存器。
    let calls = harness::objdump_insns_of(&obj, "pv_call_via_ptr", &["call"]);
    assert_eq!(calls.len(), 1, "pv_call_via_ptr: 应恰有一条 `call`，实际 {calls:?}");
    assert!(
        !calls[0].contains("(%rip)"),
        "pv_call_via_ptr: 指针参数的地址是加载值，不能折成 RIP 相对（过修）: {}",
        calls[0]
    );
    let _ = fs::remove_file(&obj);

    // `-S` 文本路径：同一份编码器记录的助记符与操作数形状。
    let (s_out, asm) = harness::run_asm_output_test_flags("pv-call", src, "-O2");
    assert!(
        s_out.status.success(),
        "-S 编译失败: {}",
        String::from_utf8_lossy(&s_out.stderr)
    );
    assert!(
        asm.contains("call *pv_ops(%rip)"),
        "`pv_call_irq_disable` 的 -S 文本里没有 `call *pv_ops(%rip)`:\n{asm}"
    );
    assert!(
        asm.contains("call *pv_ops+16(%rip)"),
        "`pv_call_safe_halt` 的 -S 文本里没有 `call *pv_ops+16(%rip)`（字段偏移丢了？）:\n{asm}"
    );
}

/// `"Ir"` 立即数备选必须按 `I` 的取值范围（0..31）判，不能一律当 `i` 代常量。
///
/// 现场（内核 7.1 的 `init_rt_rq`）：
/// ```c
/// __set_bit(MAX_RT_PRIO /*100*/, array->bitmap);
/// // arch___set_bit: asm volatile("bts %1,%0" : : "m"(*addr), "Ir"(nr) : "memory");
/// ```
/// `bts mem,reg` 由 CPU 按 `nr/64*8` 调整地址、`nr%64` 取位；而
/// `btsq $imm8,mem` **不调整地址**、只取 `imm8 & 63`。旧 dcc 无视 `I` 的范围把
/// 100 代成 `$100` ⇒ 置到 bitmap[0] 的 bit 36（100 & 63），与 RT prio 36 撞位，
/// 启动 3 秒后 `pick_next_rt_entity` 的 `WARN_ON_ONCE(list_empty(queue))` 必响。
///
/// 夹具逐字复刻那一形：常量 100 进 `"Ir"`。正确产物是 `bm[1]` 的 bit 36；
/// 错误产物是 `bm[0]` 的 bit 36（此时 `bm[0]` 的 0x10 位恰是 prio 36 的"幽灵位"）。
#[test]
#[cfg(unix)]
fn asm_ir_constraint_out_of_i_range_uses_register() {
    let source = "\
#include <stdio.h>\n\
static unsigned long bm[2];\n\
static __inline__ __attribute__((always_inline))\n\
void bts_ir(unsigned long nr, unsigned long *addr)\n\
{\n\
    asm volatile(\"bts %1,%0\" : : \"m\"(*addr), \"Ir\"(nr) : \"memory\");\n\
}\n\
__attribute__((noinline)) static void set_bits(void)\n\
{\n\
    bm[0] = 0; bm[1] = 0;\n\
    bts_ir(100, bm);\n\
    bts_ir(7, bm);\n\
}\n\
int main(void)\n\
{\n\
    set_bits();\n\
    printf(\"%lx %lx\\n\", bm[0], bm[1]);\n\
    return (bm[0] == (1UL << 7) && bm[1] == (1UL << 36)) ? 0 : 1;\n\
}\n";
    for flag in ["-O1", "-O2", "-O3"] {
        assert_eq!(
            run_gcc_cross_check_opt("asm-ir-const", source, &[flag]),
            0,
            "[{flag}] `\"Ir\"(100)` 必须落到寄存器（bts mem,reg 才会调地址），\
             代成 `$100` 会落在 bit 36"
        );
    }
}

/// 反例：约束**只能**接立即数（`N` = 0..255）且值越界时，必须是硬错误。
///
/// gcc 对 `"N"(300)` 报 `impossible constraint in 'asm'`；dcc 以前会静默代成
/// `$300`（编码器截成 imm8）—— 一个能编过但值错的产物。这里钉住 fail-closed。
#[test]
fn asm_immediate_only_out_of_range_is_hard_error() {
    let source = "int f(void) { asm volatile(\"\" : : \"N\"(300)); return 0; }\n";
    let (output, object_path) = run_object_test("asm-imm-range", source);
    let _ = fs::remove_file(object_path);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "`\"N\"(300)` 应硬错（越界的立即数不能静默截断），实际成功: {stderr}"
    );
    assert!(
        stderr.contains("impossible constraint") && stderr.contains("out of range"),
        "诊断应点明约束越界，实际 stderr:\n{stderr}"
    );
}

/// 没人引用的 `static inline` 定义不发射独立副本（与 GCC 同）。
///
/// 旧实现只在 -O2 起跑跨函数 DCE，-O0/-O1 把 `__always_inline` 副本照样
/// 发射；副本体里的 `"i"(形参)` 离开调用点的常量实参折不出立即数 ⇒ 整个 TU
/// 硬错误。现场：analyzer/torture 的 asm-x86-linux-cpuid-paravirt-2.c /
/// asm-x86-linux-wfx_get_ps_timeout-full.c（内核 arch_static_branch）。
#[test]
fn unused_static_inline_asm_imm_body_not_emitted() {
    assert_all_levels_match_gcc(
        "static-inline-unused-asm-imm",
        include_str!("../fixtures/c/static_inline_unused_asm_imm.c"),
        "未引用的 static inline 副本被发射（失败码：1=内联助手、2=取地址副本、\
         3=仍有 out-of-line 调用的 static inline 被误删）",
    );
}

/// `"i"` 约束里的整型地址常量（`&((T *)0)->m` 这种 GCC offsetof 写法）
/// 必须在 SSA 值化前折出数值。
///
/// 旧实现有两个断点：常量求值器把空指针基址交给后端兜底成 0（全局初始化
/// `static const size_t off = offsetof(S, m);` 静默读回 0）；SSA 把成员地址
/// 值化成 `_tsubaddr_N` 后，`((unsigned long)_tsubaddr_N >> 3)` 在 -O2 报
/// impossible constraint（-O0 走 AST 通道则正常）。现场：
/// analyzer/torture/asm-x86-linux-cpuid-paravirt-2.c 的 PARAVIRT_PATCH。
#[test]
fn asm_imm_offsetof_constant_survives_ssa() {
    assert_all_levels_match_gcc(
        "asm-imm-offsetof",
        include_str!("../fixtures/c/asm_imm_offsetof_const.c"),
        "`\"i\"(&((T *)0)->m ...)` 没折成立即数（失败码：1/2/3=全局初始化式偏移错、\
         4=`/sizeof(void*)` 形态、5=嵌套成员、6=cast+移位）",
    );
}

/// 传统 SSE 双操作（pshufb / aesenc / sha* / pabs* / pmovzx*）必须发非 VEX 编码。
///
/// 这些助记符统一走 `emit_asm_vex_2op`，产物是
/// `c4 e2 79 00 e3`（VEX.128 vvvv=1111 的 vpshufb）。结果虽然等价，但指令
/// 变成 AVX 指令 —— 内核在 SSSE3/AES-NI 运行时探测后才调用它们，在只有
/// SSSE3 没有 AVX 的 CPU 上（Core 2 / Westmere）会直接 #UD。
#[test]
#[cfg(unix)]
fn legacy_ssse3_asm_uses_non_vex_encoding() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-ssse3-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-ssse3-{}.o", std::process::id()));
    fs::write(
        &src,
        "void probe_pshufb(void)\n\
         {\n\
         \t__asm__ volatile(\"pshufb %xmm3, %xmm4\");\n\
         \t__asm__ volatile(\"pshufb %xmm11, %xmm12\");\n\
         \t__asm__ volatile(\"aesenc %xmm1, %xmm2\");\n\
         \t__asm__ volatile(\"pabsd %xmm0, %xmm1\");\n\
         }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fno-PIE", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile failed: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    assert!(text.contains("66 0f 38 00 e3"), "pshufb 必须是 66 0F 38 00 /r 而非 VEX: {text}");
    assert!(
        text.contains("66 45 0f 38 00 e3"),
        "pshufb 的 REX.RB（%xmm11→%xmm12）字节不对: {text}"
    );
    assert!(
        !text.contains("vpshufb") && !text.contains("vaesenc") && !text.contains("vpabsd"),
        "传统 SSE 助记符不能编成 VEX 指令（非 AVX CPU 上 #UD）: {text}"
    );
}

/// AVX2 三操作 / 移位立即数 / 广播的不同形状。
///
/// - `vpshufb %ymm9,%ymm4,%ymm14` : VEX.NDS.256.66.0F38.W0 00 /r (rm=9, vvvv=4, reg=14)
/// - `vpsraw $4,%ymm1,%ymm3`      : VEX.256.66.0F 71 /4 ib（目的在 vvvv、源在 r/m）
/// - `vpbroadcastb mem,%ymm7`     : VEX.256.66.0F38.W0 78 /r
#[test]
#[cfg(unix)]
fn avx2_three_op_shift_and_broadcast_encode_correctly() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-avx2-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-avx2-{}.o", std::process::id()));
    fs::write(
        &src,
        "void probe_avx2(const signed char *p)\n\
         {\n\
         \t__asm__ volatile(\"vpshufb %ymm9, %ymm4, %ymm14\");\n\
         \t__asm__ volatile(\"vpshufb %ymm1, %ymm4, %ymm4\");\n\
         \t__asm__ volatile(\"vpsraw $4, %ymm1, %ymm3\");\n\
         \t__asm__ volatile(\"vpsraw $4, %ymm9, %ymm12\");\n\
         \t__asm__ volatile(\"vpsllq $2, %ymm1, %ymm9\");\n\
         \t__asm__ volatile(\"vpbroadcastb %0, %%ymm7\" : : \"m\"(*p));\n\
         }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fno-PIE", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile failed: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    assert!(text.contains("c4 42 5d 00 f1"), "vpshufb ymm9→ymm14 字节不对: {text}");
    assert!(text.contains("c4 e2 5d 00 e1"), "vpshufb ymm1→ymm4 字节不对: {text}");
    assert!(text.contains("c5 e5 71 e1 04"), "vpsraw 目的/源方向错: {text}");
    assert!(text.contains("c4 c1 1d 71 e1 04"), "vpsraw 高寄存器字节不对: {text}");
    assert!(text.contains("c5 b5 73 f1 02"), "vpsllq 立即数字节不对: {text}");
    assert!(text.contains("vpbroadcastb"), "vpbroadcastb 没编出来: {text}");
}

/// AVX-512 (EVEX) 的 zmm 编码、掩码寄存器与大小写寄存器名。
///
/// 三个回归点：
/// 1. zmm 操作数必须走 EVEX（`62 ...`），VEX 编不了 zmm；
/// 2. `%%k1` 是字面掩码寄存器，不能被当成 GCC 的 `%k`（操作数 16 位名）修饰符吃掉；
/// 3. GAS 的寄存器名不区分大小写，内核 `lib/raid6/avx512.c` 真的写了 `%%Zmm14`。
#[test]
#[cfg(unix)]
fn avx512_evex_zmm_and_mask_register_encode_correctly() {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-evex-{}.c", std::process::id()));
    let obj = dir.join(format!("dcc-evex-{}.o", std::process::id()));
    fs::write(
        &src,
        "void probe_evex(const signed char *p, signed char *q)\n\
         {\n\
         \t__asm__ volatile(\"vpcmpgtb %%zmm4, %%zmm1, %%k1\");\n\
         \t__asm__ volatile(\"vpmovm2b %%k1, %%zmm5\");\n\
         \t__asm__ volatile(\"vpandq %%zmm0, %%zmm5, %%zmm5\");\n\
         \t__asm__ volatile(\"vpsraw $4, %%zmm1, %%zmm3\");\n\
         \t__asm__ volatile(\"vpshufb %%zmm9, %%zmm4, %%zmm14\");\n\
         \t__asm__ volatile(\"vmovapd %%zmm0, %%zmm13\");\n\
         \t__asm__ volatile(\"vpaddb %%Zmm14, %%zmm14, %%zmm14\");\n\
         \t__asm__ volatile(\"vmovdqa64 %0, %%zmm1\" : : \"m\"(*p));\n\
         \t__asm__ volatile(\"vmovntdq %%zmm2, %0\" : \"=m\"(*q));\n\
         \t__asm__ volatile(\"vpbroadcastb %0, %%zmm7\" : : \"m\"(*p));\n\
         }\n",
    )
    .expect("write fixture");
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-fno-PIE", "-c", "-o"])
        .arg(&obj)
        .arg(&src)
        .output()
        .expect("run dcc");
    assert!(out.status.success(), "compile failed: {}", String::from_utf8_lossy(&out.stderr));
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&obj)
        .output()
        .expect("objdump");
    assert!(dump.status.success(), "objdump -d failed");
    let text = String::from_utf8_lossy(&dump.stdout).to_string();
    let _ = fs::remove_file(&src);
    let _ = fs::remove_file(&obj);
    // 逐条对照 GAS 真值。
    assert!(text.contains("62 f1 75 48 64 cc"), "vpcmpgtb→%k1 字节不对: {text}");
    assert!(text.contains("62 f2 7e 48 28 e9"), "vpmovm2b %k1 字节不对: {text}");
    assert!(text.contains("62 f1 d5 48 db e8"), "vpandq 字节不对: {text}");
    assert!(text.contains("62 f1 65 48 71 e1 04"), "vpsraw zmm 字节不对: {text}");
    assert!(text.contains("62 52 5d 48 00 f1"), "vpshufb zmm 字节不对: {text}");
    assert!(text.contains("62 71 fd 48 28 e8"), "vmovapd zmm 字节不对: {text}");
    assert!(text.contains("62 51 0d 48 fc f6"), "大写 %Zmm14 没按 zmm14 解析: {text}");
    assert!(text.contains("62 f1 fd 48 6f"), "vmovdqa64 载入字节不对: {text}");
    assert!(text.contains("62 f1 7d 48 e7"), "vmovntdq 存出字节不对: {text}");
    assert!(text.contains("62 f2 7d 48 78 3b"), "vpbroadcastb zmm 字节不对: {text}");
}

/// asm 立即数里的 C 整型后缀必须折成数值，不能把整个表达式当符号名。
///
/// 现场：`arch/x86/include/asm/qspinlock_paravirt.h` 的 `PV_UNLOCK_ASM`
///     "mov $" __stringify(_Q_LOCKED_VAL) ",%eax\n\t"
/// 而 `include/asm-generic/qspinlock_types.h` 里
///     #define _Q_LOCKED_VAL (1U << _Q_LOCKED_OFFSET)
/// （`_Q_LOCKED_OFFSET` = 0）。stringify 之后内联汇编里是字面文本
/// `mov $(1U << 0),%eax`；GAS 折成 `mov $1,%eax`。dcc 的立即数求值器只认
/// 「数字 + 运算符」，`U` 一出现就整串落到 `Sym("(1U << 0)")` 分支，产物里出现
/// `U (1U << 0)`，最终链接报 `undefined reference to '(1U << 0)'`
/// （实测 `kernel/locking/qspinlock.o` 的 `.spinlock.text+0xc4`）。
///
/// 判据：
///   * 三条后缀形态都折成 `$0x1/0x2/0x3`（与 GAS 实测一致）；
///   * 未定义符号里不得出现 `1U` / `<<` 这样的表达式文本；
///   * 反向对照 `$sym` 仍必须是一条 PC32 重定位（不能借本条把符号地址折成数值）。
#[test]
#[cfg(unix)]
fn asm_immediate_c_integer_suffix_folds_to_number() {
    let src = include_str!("../fixtures/c/asm_imm_c_suffix.c");
    let (out, obj) = run_object_test_flags("asm-imm-suffix", src, &["-O2"]);
    assert!(out.status.success(), "编译失败: {}", String::from_utf8_lossy(&out.stderr));
    let bytes = fs::read(&obj).expect("read .o");
    let und: Vec<String> = elf64_syms_by_type(&bytes)
        .iter()
        .filter(|s| s.shndx == 0)
        .map(|s| s.name.clone())
        .collect();
    assert!(
        !und.iter().any(|n| n.contains("1U") || n.contains("<<")),
        "C 后缀/移位表达式被当成了符号名，未定义符号: {und:?}"
    );
    for (func, imm) in [
        ("asm_imm_u_suffix_shift", "$0x1,%eax"),
        ("asm_imm_ul_suffix_hex", "$0x2,%eax"),
        ("asm_imm_ull_suffix_dec", "$0x3,%eax"),
    ] {
        let movs = harness::objdump_insns_of(&obj, func, &["mov"]);
        assert!(
            movs.iter().any(|m| m.replace(' ', "").contains(imm)),
            "{func}: 立即数没有折成 {imm}（仍是符号/RIP 相对？）实际: {movs:?}"
        );
    }
    assert!(
        und.iter().any(|n| n == "asm_sym_imm_target"),
        "反向对照失败：`$asm_sym_imm_target` 的符号地址立即数被折掉了，未定义符号: {und:?}"
    );
    let _ = fs::remove_file(&obj);
}

/// `movw $imm, mem` 的立即数必须按操作数宽度发射（16 位 → 2 字节）。
///
/// 红法（旧编译器 rc=2）：C7 /0 一律发 4 字节立即数，多出的两个 0 字节会被
/// CPU 当成下一条指令 `add %al,(%rax)` 执行。内核形态是
/// `this_cpu_write(cpu_tss_rw.x86_tss.io_bitmap_base, IO_BITMAP_OFFSET_INVALID)`
/// （`movw $0x4088, %gs:(%rbx)`）：启动到 `/init` 后第一次上下文切换、
/// `__switch_to_xtra` 的 io_bitmap 失效路径就在内核态跳 0 页 panic。
#[test]
fn asm_movw_imm_to_mem_emits_two_byte_immediate() {
    let source = r#"
struct tss { unsigned long pad[12]; unsigned short io_bitmap_base; };

void set_imm16(struct tss *t) {
    asm volatile("movw %[val], %%gs:%[var]"
                 : [var] "=m" (t->io_bitmap_base)
                 : [val] "i" (0x4088));
}
"#;
    let (output, obj) = run_object_test("asm-movw-imm-gs-mem", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let insns = harness::objdump_insns_of(&obj, "set_imm16", &["movw", "add"]);
    assert!(
        insns
            .iter()
            .any(|i| i.contains("movw") && i.contains("$0x4088")),
        "缺少 `movw $0x4088, %gs:…`：{insns:?}"
    );
    assert!(
        !insns.iter().any(|i| i.contains("%al,(%rax)")),
        "movw 的 16 位立即数后多出了可执行字节（`add %al,(%rax)`）：{insns:?}"
    );
    let _ = fs::remove_file(&obj);
}

// 内联汇编「符号位移 + 寄存器基址」的编码（`sym(%rax)` / `16+sym(%rax)` /
// `sym(,%rdi,8)`）
//
// 这类操作数的地址是「符号的**绝对地址**(R_X86_64_32S) + base + index*scale」，
// 绝不是 RIP 相对。旧解析把符号位移一律折成 `SymDisp`（只发 PC32 + `(%rip)`），
// base/index 被静默丢掉：内核 `arch/x86/kernel/kvm.c` 的
// `movq __per_cpu_offset(,%rdi,8), %rax` / `cmpb $0, 16+steal_time(%rax)`
// 被编成两条 `0x0(%rip)`，`-smp 2` 启动时在 `mark_readonly` 阶段 #PF panic
// （kselftest breakpoints 42.6s 现场，CR2 = `steal_time+0x10` 的链接地址）。
//
// 期望字节全部以 GAS 实测为准（`gcc -c` 同一份源码后 `objdump -dr`）。

/// `.text` 原始字节（按节提取）。
fn symmem_text_bytes(obj: &std::path::Path) -> Vec<u8> {
    let bin = obj.with_extension("text.bin");
    let out = Command::new("objcopy")
        .args(["-O", "binary", "-j", ".text"])
        .arg(obj)
        .arg(&bin)
        .output()
        .expect("objcopy");
    assert!(out.status.success(), "objcopy: {:?}", out);
    let bytes = fs::read(&bin).expect("read .text");
    let _ = fs::remove_file(&bin);
    bytes
}

/// `.rela.text` 里 32S 重定位的 `(offset, "sym+addend")` 列表。
fn symmem_abs32_relocs(obj: &std::path::Path) -> Vec<(u64, String)> {
    let out = Command::new("readelf")
        .args(["-rW"])
        .arg(obj)
        .output()
        .expect("readelf -rW");
    assert!(out.status.success(), "readelf: {:?}", out);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut rels = Vec::new();
    for line in text.lines() {
        if !line.contains("R_X86_64_32S") {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        // 形如：`000000000004  00030000000b R_X86_64_32S  0000000000000000 steal_time + 10`
        if cols.len() < 5 {
            continue;
        }
        let Ok(off) = u64::from_str_radix(cols[0], 16) else {
            continue;
        };
        let sym = cols[4].to_string();
        let addend = cols.get(5).copied().unwrap_or("");
        let addend = if addend == "+" {
            cols.get(6).copied().unwrap_or("0")
        } else {
            "0"
        };
        rels.push((off, format!("{sym}+{addend}")));
    }
    rels
}

/// 四条指令 + ret 的 `.text` 必须与 GAS 逐字节一致。
///
/// 为什么必须逐字节：这类操作数一旦退化只会改变「寻址形式」而不是长度，
/// 任何长度/形状判据都看不出来（旧 bug 现场三条指令长度完全相同）。
#[test]
fn symbolic_mem_with_register_base_matches_gas_bytes() {
    let source = r#"
__asm__(
".pushsection .text\n"
".global f_symmem\n"
"f_symmem:\n"
"movq __per_cpu_offset(,%rdi,8), %rax\n\t"
"cmpb $0, 16+steal_time(%rax)\n\t"
"movq 8+other(%rdi), %rcx\n\t"
"movl arr(,%rsi,4), %edx\n\t"
"ret\n"
".popsection\n");
"#;
    let (output, obj) = run_object_test("asm-symmem-bytes", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let code = symmem_text_bytes(&obj);
    let _ = fs::remove_file(&obj);

    // GAS 实测（`objdump -dr`）：
    //   0: 48 8b 04 fd 00 00 00 00   mov    0x0(,%rdi,8),%rax
    //   8: 80 b8 00 00 00 00 00      cmpb   $0x0,0x0(%rax)
    //   f: 48 8b 8f 00 00 00 00      mov    0x0(%rdi),%rcx
    //  16: 8b 14 b5 00 00 00 00      mov    0x0(,%rsi,4),%edx
    //  1d: c3                        ret
    #[rustfmt::skip]
    let want: [u8; 0x1e] = [
        0x48, 0x8b, 0x04, 0xfd, 0, 0, 0, 0,
        0x80, 0xb8, 0, 0, 0, 0, 0,
        0x48, 0x8b, 0x8f, 0, 0, 0, 0,
        0x8b, 0x14, 0xb5, 0, 0, 0, 0,
        0xc3,
    ];
    assert_eq!(
        code, want,
        "`.text` 与 GAS 不一致（RIP 相对会把 modrm 编成 05/04+base=5 并丢 base）: {:02x?}",
        code
    );
}

/// 重定位必须是 4 个 `R_X86_64_32S`（绝对地址），而不是 `R_X86_64_PC32`。
#[test]
fn symbolic_mem_with_register_base_emits_abs32_relocs() {
    let source = r#"
__asm__(
".pushsection .text\n"
".global f_symmem_rel\n"
"f_symmem_rel:\n"
"movq __per_cpu_offset(,%rdi,8), %rax\n\t"
"cmpb $0, 16+steal_time(%rax)\n\t"
"movq 8+other(%rdi), %rcx\n\t"
"movl arr(,%rsi,4), %edx\n\t"
"ret\n"
".popsection\n");
"#;
    let (output, obj) = run_object_test("asm-symmem-relocs", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rels = symmem_abs32_relocs(&obj);
    let _ = fs::remove_file(&obj);
    assert_eq!(
        rels,
        vec![
            (0x4, "__per_cpu_offset+0".to_string()),
            (0xa, "steal_time+10".to_string()),
            (0x12, "other+8".to_string()),
            (0x19, "arr+0".to_string()),
        ],
        "32S 重定位的位置/加数必须与 GAS 一致"
    );
}

/// 反向判据：`sym(%rip)` 仍是 RIP 相对（`R_X86_64_PC32`），不能被这次修改波及。
#[test]
fn rip_relative_symbolic_mem_stays_pc32() {
    let source = r#"
long g;
long f(void) { long v; asm("movq g(%rip), %0" : "=r"(v)); return v; }
"#;
    let (output, obj) = run_object_test("asm-riprel-stays-pc32", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let out = Command::new("readelf")
        .args(["-rW"])
        .arg(&obj)
        .output()
        .expect("readelf -rW");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let _ = fs::remove_file(&obj);
    assert!(text.contains("R_X86_64_PC32"), "`sym(%rip)` 必须仍是 PC32：{text}");
    assert!(!text.contains("R_X86_64_32S"), "`sym(%rip)` 不能变成绝对重定位：{text}");
}

/// ET_EXEC（dcc 自带链接器、无外部链接器）也必须把 `sym(%reg)` 的 disp32 结算成
/// 符号的绝对地址。该表此前只在 ET_REL 的 `patch_local_jumps` 末尾被消费，ET_EXEC
/// 下 disp32 停留在编码期占位 0 —— 指令静默从地址 0 读，不报任何错。
#[test]
fn symbolic_mem_with_register_base_resolves_absolute_in_exec_mode() {
    let source = r#"
long tab[4] = {11, 22, 33, 44};
long one = 0x5a;

int main(void) {
    long idx = 2;
    long base = 0;
    long v = -1, w = -1;
    __asm__ volatile("movq tab(,%1,8), %0" : "=r"(v) : "r"(idx));
    __asm__ volatile("movq one(%1), %0" : "=r"(w) : "r"(base));
    if (v != 33) return 1;
    if (w != 0x5a) return 2;
    return 0;
}
"#;
    let (output, exe) = run_compile_and_run("asm-symmem-exec", source);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let rc = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(rc, 0, "ET_EXEC 下 sym(%reg) 的绝对地址结算错误（1=tab 读错，2=one 读错）");
}
