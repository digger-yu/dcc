// included from tests/integration.rs — not a standalone cargo target

// Stage C: unified IPA / aggressive inlining / constant specialization /
// memory loop optimization.

#[test]
fn ipa_specialize_pure_call_dce_and_runtime_match_gcc() {
    const SRC: &str = r#"
#include <stdio.h>
int mode_work(int mode, int x) {
    if (mode == 1) return x + 10;
    if (mode == 2) return x * 3;
    if (mode == 3) return x - 7;
    return x ^ 0x55;
}
int pure_dead(int x) { return x * 3 + 1; }
int main(void) {
    int r = mode_work(1, 5) + mode_work(2, 5) + mode_work(3, 5) + mode_work(9, 5);
    pure_dead(r);
    printf("%d\n", r);
    return 0;
}
"#;
    assert_all_levels_match_gcc("stagec-spec-dce", SRC, "IPA 特化/纯调用消除语义错误");
    let (asm, err) = compile_asm_text_with_env("stagec-spec-dce-asm", SRC, &["-O2"], &[]);
    assert!(!asm.is_empty(), "dcc -S 失败: {err}");
    assert!(
        asm.contains("__dcc_spec_mode_work_0"),
        "常量实参未触发函数特化克隆:\n{asm}"
    );
    let main_body = extract_function_body(&asm, "main");
    assert!(
        !main_body.contains("call pure_dead"),
        "被丢弃的纯调用未删除:\n{main_body}"
    );
}

#[test]
fn ipa_o3_aggressive_inline_nonstatic_and_initializer_shapes() {
    const SRC: &str = r#"
#include <stdio.h>
int ext_add(int a, int b) { return a + b; }
int ext_chain(int x) { return ext_add(ext_add(x, 1), 2); }
int ext_init(int x) { int y = ext_add(x, 3); return y * 2; }
int main(void) {
    printf("%d %d\n", ext_chain(10), ext_init(10));
    return 0;
}
"#;
    assert_all_levels_match_gcc("stagec-agg-inline", SRC, "-O3 激进内联语义错误");
    let (asm, err) = compile_asm_text_with_env("stagec-agg-inline-asm", SRC, &["-O3"], &[]);
    assert!(!asm.is_empty(), "dcc -O3 -S 失败: {err}");
    let chain = extract_function_body(&asm, "ext_chain");
    assert!(
        !chain.contains("call ext_add"),
        "-O3 链式非 static 调用未展开:\n{chain}"
    );
    let init = extract_function_body(&asm, "ext_init");
    assert!(
        !init.contains("call ext_add"),
        "-O3 声明初值位置的调用未展开:\n{init}"
    );
}

#[test]
fn memory_loop_invariant_load_hoisted_and_write_loop_preserved() {
    const SRC: &str = r#"
#include <stdio.h>
__attribute__((noinline)) int loop_mem(int n, int k) {
    int a[2];
    a[0] = 11; a[1] = 22;
    int x = 7;
    int *p = &x;
    int sum = 0;
    for (int i = 0; i < n; i++) sum += a[k] + *p;
    return sum;
}
__attribute__((noinline)) int loop_write(int *p, int n) {
    int sum = 0;
    for (int i = 0; i < n; i++) { sum += *p; *p += 1; }
    return sum;
}
int main(void) {
    int v = 5;
    printf("%d %d %d\n", loop_mem(4, 0), loop_mem(3, 1), loop_write(&v, 4));
    return 0;
}
"#;
    assert_all_levels_match_gcc("stagec-loop-mem", SRC, "内存循环优化语义错误");
    let (_asm, err) = compile_asm_text_with_env(
        "stagec-loop-mem-ir",
        SRC,
        &["-O2"],
        &[
            ("DCC_SSA_IR_DUMP", "1"),
            ("DCC_SSA_IR_DUMP_FN", "loop_mem"),
        ],
    );
    let body_start = err
        .find("for.body:")
        .unwrap_or_else(|| panic!("SSA dump 缺少 for.body:\n{err}"));
    let body_end = err[body_start..]
        .find("for.step:")
        .map(|i| body_start + i)
        .unwrap_or(err.len());
    let loop_body = &err[body_start..body_end];
    assert!(
        !loop_body.contains("IndexLoad") && !loop_body.contains("Load {"),
        "循环不变内存读未外提到 preheader:\n{loop_body}"
    );
}
