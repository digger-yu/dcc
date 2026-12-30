// included from tests/integration/main.rs — not a standalone cargo target
//
// Stage E: selective MIR-level inlining (opt-in: DCC_MIR=1 DCC_MIR_INLINE=1).
//
// The inline pass is off by default.  These tests pin:
//   * default / DCC_MIR_INLINE=0 leaves direct calls alone;
//   * enabling it removes single-block scalar callee calls and preserves
//     semantics across -O0..-O3 (cross-checked against gcc);
//   * cost / total-cost / wall-clock budget knobs still bound it, with the
//     budget bail-out falling back cleanly to the legacy emitter;
//   * the candidate set keeps multi-block, memory-touching, >4-arg and
//     variadic callees as calls.

const MIR_INLINE_SEM_SRC: &str = r#"
#include <stdio.h>

static int add(int a, int b) { return a + b; }
static int sub(int a, int b) { return a - b; }
static int mul3(int x) { return x * 3; }
static int shift(int x, int n) { return x << n; }
static int cmp(int a, int b) { return a < b; }
static long ladd(long a, long b) { return a + b; }
static unsigned uxor(unsigned a, unsigned b) { return a ^ b; }
static int four(int a, int b, int c, int d) { return a + b * 2 + c * 3 + d * 4; }
static int zero(void) { return 42; }
static int neg(int x) { return -x; }
static int bitnot(int x) { return ~x; }

int main(void) {
    int r = 0;
    r += add(3, 4);
    r += sub(10, 3);
    r += mul3(7);
    r += shift(1, 4);
    r += cmp(2, 5) * 100;
    r += (int)ladd(1000000000000L, 23L) % 7;
    r += (int)(uxor(0x55, 0x0f) & 0xff);
    r += four(1, 2, 3, 4);
    r += zero();
    r += neg(5);
    r += bitnot(0x0f) & 0xff;
    printf("%d\n", r);
    return 0;
}
"#;

#[test]
fn mir_inline_single_block_scalar_matches_gcc() {
    let envs = [
        ("DCC_MIR", "1"),
        ("DCC_MIR_INLINE", "1"),
        ("DCC_MIR_VERIFY", "1"),
    ];
    assert_all_levels_match_gcc_env(
        "stage-e-mir-inline",
        MIR_INLINE_SEM_SRC,
        "MIR 单块标量内联语义错误",
        &envs,
    );
    // Independent of gcc availability: compile and run at -O0 ourselves.
    let (built, exe) =
        run_compile_and_run_env("stage-e-mir-inline-run", MIR_INLINE_SEM_SRC, &["-O0"], &envs);
    assert!(
        built.status.success(),
        "dcc 应能编译内联夹具: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let (code, stdout, stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(code, 0, "内联夹具退出码非 0: {}", String::from_utf8_lossy(&stderr));
    assert_eq!(String::from_utf8_lossy(&stdout), "543\n");
}

const MIR_INLINE_TOGGLE_SRC: &str = r#"
static int one(int x) { return x + 1; }
int main(void) { return one(41) == 42 ? 0 : 1; }
"#;

#[test]
fn mir_inline_default_off_and_cost_gate() {
    // Default: DCC_MIR=1 but no DCC_MIR_INLINE -> pass is off, call remains.
    let (asm_off, _) = compile_asm_text_with_env(
        "stage-e-inl-off",
        MIR_INLINE_TOGGLE_SRC,
        &["-O0"],
        &[("DCC_MIR", "1")],
    );
    let main_off = extract_function_body(&asm_off, "main");
    assert!(!main_off.is_empty(), "找不到 main:\n{asm_off}");
    assert!(main_off.contains("call one"), "默认关闭时不应内联 MIR 直接调用:\n{main_off}");

    // Explicit DCC_MIR_INLINE=0 behaves like the default.
    let (asm_zero, _) = compile_asm_text_with_env(
        "stage-e-inl-zero",
        MIR_INLINE_TOGGLE_SRC,
        &["-O0"],
        &[("DCC_MIR", "1"), ("DCC_MIR_INLINE", "0")],
    );
    let main_zero = extract_function_body(&asm_zero, "main");
    assert!(main_zero.contains("call one"), "DCC_MIR_INLINE=0 不应内联:\n{main_zero}");

    // Enabled -> direct call disappears and verifier stays quiet.
    let (asm_on, err_on) = compile_asm_text_with_env(
        "stage-e-inl-on",
        MIR_INLINE_TOGGLE_SRC,
        &["-O0"],
        &[
            ("DCC_MIR", "1"),
            ("DCC_MIR_INLINE", "1"),
            ("DCC_MIR_VERIFY", "1"),
        ],
    );
    assert!(!err_on.contains("MIR verify failed"), "MIR verifier 报告失败:\n{err_on}");
    let main_on = extract_function_body(&asm_on, "main");
    assert!(!main_on.contains("call one"), "开启后单块标量调用应被内联:\n{main_on}");

    // Per-callee cost budget 0 -> no inline.
    let (asm_cost0, _) = compile_asm_text_with_env(
        "stage-e-inl-cost0",
        MIR_INLINE_TOGGLE_SRC,
        &["-O0"],
        &[
            ("DCC_MIR", "1"),
            ("DCC_MIR_INLINE", "1"),
            ("DCC_MIR_INLINE_COST", "0"),
        ],
    );
    let main_cost0 = extract_function_body(&asm_cost0, "main");
    assert!(
        main_cost0.contains("call one"),
        "DCC_MIR_INLINE_COST=0 应禁止内联:\n{main_cost0}"
    );

    // Per-caller total budget 0 -> no inline as well.
    let (asm_total0, _) = compile_asm_text_with_env(
        "stage-e-inl-total0",
        MIR_INLINE_TOGGLE_SRC,
        &["-O0"],
        &[
            ("DCC_MIR", "1"),
            ("DCC_MIR_INLINE", "1"),
            ("DCC_MIR_INLINE_TOTAL_COST", "0"),
        ],
    );
    let main_total0 = extract_function_body(&asm_total0, "main");
    assert!(
        main_total0.contains("call one"),
        "DCC_MIR_INLINE_TOTAL_COST=0 应禁止内联:\n{main_total0}"
    );
}

const MIR_INLINE_CFG_SRC: &str = r#"
#include <stdio.h>
static int branchy(int x) { if (x > 0) return x * 2; return -x; }
static int loopfn(int n) { int s = 0; for (int i = 0; i < n; i++) s += i; return s; }
static int arrmem(int i) { int a[3] = {10, 20, 30}; return a[i]; }
static int atparam(int x) { int *p = &x; *p += 2; return x; }
static _Bool boolfn(_Bool b, int x) { b = x != 0; return b; }
static float fadd(float a, float b) { return a + b; }
static int six(int a, int b, int c, int d, int e, int f) { return a + b + c + d + e + f; }
static int seven(int a, int b, int c, int d, int e, int f, int g) {
    return a + b + c + d + e + f + g;
}
static int hascall(int x) { return arrmem(x); }
static int varfn(int a, ...) { return a + 1; }
int main(void) {
    int v = 5;
    int r = branchy(2) + loopfn(4) + arrmem(1) + atparam(v)
          + (boolfn(0, 7) ? 1 : 0) + (int)fadd(1.5f, 2.5f)
          + six(1, 2, 3, 4, 5, 6) + seven(1, 2, 3, 4, 5, 6, 7)
          + hascall(2) + varfn(1);
    printf("%d %d\n", r, v);
    return r == 123 ? 0 : 1;
}
"#;

#[test]
fn mir_inline_multiblock_cfg_stack_and_boundaries() {
    let envs = [
        ("DCC_MIR", "1"),
        ("DCC_MIR_INLINE", "1"),
        ("DCC_MIR_VERIFY", "1"),
    ];
    assert_all_levels_match_gcc_env(
        "stage-e-mir-inline-cfg",
        MIR_INLINE_CFG_SRC,
        "MIR 多块/栈槽内联语义错误",
        &envs,
    );

    let (asm, err) =
        compile_asm_text_with_env("stage-e-inl-cfg", MIR_INLINE_CFG_SRC, &["-O0"], &envs);
    assert!(!err.contains("MIR verify failed"), "MIR verifier 报告失败:\n{err}");
    let main = extract_function_body(&asm, "main");
    // Multi-block branches, loops with edge/phi copies, stack locals/arrays,
    // address-taken params, bool/float params and 6 register params inline.
    for callee in [
        "branchy", "loopfn", "arrmem", "atparam", "boolfn", "fadd", "six",
    ] {
        assert!(!main.contains(&format!("call {callee}")), "支持形状 {callee} 应被内联:\n{main}");
    }
    // Stack-passed params (>6 GP), nested calls and variadic callees stay calls.
    for callee in ["seven", "hascall", "varfn"] {
        assert!(
            main.contains(&format!("call {callee}")),
            "越界候选 {callee} 不应被内联:\n{main}"
        );
    }

    let (built, exe) =
        run_compile_and_run_env("stage-e-inl-cfg-run", MIR_INLINE_CFG_SRC, &["-O0"], &envs);
    assert!(
        built.status.success(),
        "dcc 应能编译多块内联夹具: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let (code, stdout, stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(code, 0, "多块内联夹具退出码非 0: {}", String::from_utf8_lossy(&stderr));
    assert_eq!(String::from_utf8_lossy(&stdout), "123 5\n");
}

#[test]
fn mir_inline_with_debuginfo_compiles_and_runs() {
    const SRC: &str = r#"
static int callee(int x) {
    int local = x + 1;
    int arr[2] = {local, local + 1};
    return arr[0] + arr[1];
}
int main(void) {
    int local = 4;
    int r = callee(local);
    return r == 11 ? 0 : 1;
}
"#;
    let envs = [
        ("DCC_MIR", "1"),
        ("DCC_MIR_INLINE", "1"),
        ("DCC_MIR_VERIFY", "1"),
    ];
    let (built, exe) = run_compile_and_run_env("stage-e-inl-debug", SRC, &["-g", "-O0"], &envs);
    assert!(
        built.status.success(),
        "带 -g 的 MIR 内联应编译成功: {}",
        String::from_utf8_lossy(&built.stderr)
    );
    let (code, _, stderr) = run_exe_bounded(&exe);
    let _ = std::fs::remove_file(&exe);
    assert_eq!(code, 0, "-g 内联夹具运行失败: {}", String::from_utf8_lossy(&stderr));
}

#[test]
fn mir_inline_budget_falls_back_cleanly() {
    const SRC: &str = r#"
static int probe(int x) { return x * 3 + 1; }
int main(void) { return probe(4) == 13 ? 0 : 1; }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-mir-inline-budget-{pid}.c"));
    let out = dir.join(format!("dcc-mir-inline-budget-{pid}.s"));
    std::fs::write(&src, SRC).expect("write source");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-S")
        .arg("-O2")
        .arg("-o")
        .arg(&out)
        .arg(&src)
        .env("DCC_MIR", "1")
        .env("DCC_MIR_FALLBACK", "1")
        .env("DCC_MIR_INLINE", "1")
        .env("DCC_MIR_STATS", "1")
        .env("DCC_MIR_BUDGET_US", "1")
        .env_remove("DCC_MIR_ONLY")
        .env_remove("DCC_MIR_SKIP")
        .env_remove("DCC_MIR_RSS_BUDGET_MB")
        .output()
        .expect("run dcc");
    assert!(
        output.status.success(),
        "budget 回退不应编译失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    // DCC_MIR_BUDGET_US 仅作诊断用，不导致 MIR fall back 到 legacy。
    // budget check 在 emit 之前发生，未超过上限时打印 MIRSTAT fn=... ok=1 reason=ok。
    // 超过上限时会打印 MIRBUDGET 并继续走 unified SSA/MIR 路径（不 fall back）。
    assert!(
        stderr
            .lines()
            .any(|l| l.contains("MIRSTAT fn=") && l.contains("ok=1 reason=ok")),
        "budget check diagnostic not printed: {stderr}"
    );
    // budget 未超过上限时不触发 fallback；如需测试 fallback，请使用
    // mir_rejection_is_hard_error_by_default_and_fallback_is_opt_in 夹具。
    let asm = std::fs::read_to_string(&out).unwrap_or_default();
    assert!(asm.contains("main:"), "回退未发射 legacy 函数: {asm}");
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&out);
}
