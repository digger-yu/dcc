// included from tests/integration.rs — not a standalone cargo target

// Stage D: MIR instruction selection (safe LEA, memory addressing, constant
// multiply), two-address coalescing and block layout.

#[test]
fn mir_stage_d_selection_lea_coalesce_and_layout() {
    const SRC: &str = r#"
#include <stdio.h>
__attribute__((noinline)) int leaf(int x) { return x * 3 + 1; }
int add(int a, int b) { return a + b; }
int sub(int a, int b) { return a - b; }
int load_index(const int *p, int i) { return p[i + 3]; }
void store_index(int *p, int i, int v) { p[i] = v; }
long mul3(long x) { return x * 3; }
int mul5(int x) { return x * 5; }
int mul8(int x) { return x * 8; }
int branchy(int a, int b) {
    if (a < b) return leaf(a + 1);
    return leaf(b - 1);
}
int main(void) {
    int a[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    store_index(a, 2, 99);
    printf("%d %d %d %d %ld %d %d %d\n",
           add(2, 3), sub(9, 4), load_index(a, 1), a[2],
           mul3(7), mul5(6), mul8(3), branchy(4, 2) + branchy(1, 5));
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir",
        SRC,
        "Stage D MIR 指令选择/二地址合并/块布局语义错误",
        &[("DCC_MIR", "1")],
    );

    let (asm, err) =
        compile_asm_text_with_env("stage-d-mir-asm", SRC, &["-O2"], &[("DCC_MIR", "1")]);
    assert!(!asm.is_empty(), "dcc -S 失败: {err}");

    let add_body = extract_function_body(&asm, "add");
    assert!(add_body.contains("lea"), "MIR 未把 add 选成安全 LEA:\n{add_body}");

    let load_body = extract_function_body(&asm, "load_index");
    assert!(
        load_body.contains("(%rdi,%rax,4)") && !load_body.contains("shl $2"),
        "MIR 下标访存未折进 SIB 寻址，仍物化缩放地址:\n{load_body}"
    );

    let mul3_body = extract_function_body(&asm, "mul3");
    assert!(
        mul3_body.contains("lea (%rdi,%rdi,2)") && !mul3_body.contains("imul"),
        "MIR 乘 3 未选成三操作数 LEA:\n{mul3_body}"
    );

    let mul5_body = extract_function_body(&asm, "mul5");
    assert!(
        mul5_body.contains("lea (%rdi,%rdi,4)") && !mul5_body.contains("imul"),
        "MIR 二地址合并未消掉乘 5 的初始 mov/imul:\n{mul5_body}"
    );
}
