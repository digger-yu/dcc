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

#[test]
fn mir_stage_d_varargs_aggregates_and_unsigned_cvt() {
    const SRC: &str = r#"
#include <stdio.h>
#include <stdarg.h>
typedef struct { const char *z; unsigned int n; } Token;
typedef struct { int a; long b; char c[5]; short d[3]; } S;

__attribute__((noinline))
static unsigned int tokfmt(int a, Token t, Token u, void *p) {
    return (unsigned int)(long)p + (unsigned int)a + t.n + u.n
         + (unsigned int)(t.z ? t.z[0] : 0)
         + (unsigned int)(u.z ? u.z[1] : 0);
}

static double sum_args(double base, int n, ...) {
    va_list ap;
    double s = base;
    va_start(ap, n);
    for (int i = 0; i < n; i++) {
        if ((i & 1) == 0) s += (double)va_arg(ap, int);
        else s += va_arg(ap, double);
    }
    va_end(ap);
    return s;
}

static void copy_agg(S *p, int k) {
    S t = {k, k * 100L, "abc", {1, 2, 3}};
    S u;
    u = t;
    u.a += 5;
    *p = u;
    S v = k ? u : t;
    p->d[1] = v.d[1] + (short)v.a;
}

static int sw(int x) {
    int r = 0;
    switch (x) {
        case 1: r = 10; /* fallthrough */
        case 2: r += 20; break;
        case 3: r = 30; break;
        default: r = 99;
    }
    return r;
}

static double to_dbl(unsigned long long x) { return (double)x; }
static unsigned long long from_dbl(double x) { return (unsigned long long)x; }

int main(void) {
    Token a = {"ABC", 7};
    Token b = {"xyz", 9};
    S s;
    copy_agg(&s, 2);
    double d = sum_args(1.5, 10, 1, 2.5, 3, 4.5, 5, 6.5, 7, 8.5, 9, 12.5);
    printf("%u %.2f %d %d %d %ld %s %d %d\n",
           tokfmt(3, a, b, (void *)11), d, s.a, s.d[1], s.d[0],
           s.b, s.c, sw(1) + sw(2) + sw(3) + sw(9),
           (int)from_dbl(to_dbl(1234567890123456789ULL)));
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir-varargs-agg-cvt",
        SRC,
        "MIR 变参/聚合拷贝/无符号64位转换语义错误",
        &[("DCC_MIR", "1")],
    );
}
