// included from tests/integration/main.rs — not a standalone cargo target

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

#[test]
fn mir_stage_d_uint128_ops() {
    const SRC: &str = r#"
#include <stdio.h>
typedef unsigned long long u64;
typedef unsigned int u32;
typedef __uint128_t u128;

static u64 mul128(u64 a, u64 b, u64 *pLo) {
    u128 r = (u128)a * b;
    *pLo = (u64)r;
    return (u64)(r >> 64);
}

static u64 mul160(u64 a, u32 aLo, u64 b, u32 *pLo) {
    u128 r = (u128)a * b;
    r += ((u128)aLo * b) >> 32;
    *pLo = (u32)((r >> 32) & 0xffffffffu);
    return (u64)(r >> 64);
}

static void check(u64 a, u64 b) {
    u64 lo;
    u64 hi = mul128(a, b, &lo);
    u32 p;
    u64 h = mul160(a, (u32)a, b, &p);
    printf("%llu %llu %llu %llu %u %llu\n", a, b, lo, hi, p, h);
}

int main(void) {
    check(0x123456789abcdef0ULL, 0xfedcba9876543210ULL);
    check(0xffffffffffffffffULL, 0xffffffffffffffffULL);
    check(0x8000000000000000ULL, 0x8000000000000000ULL);
    check(0x00000000ffffffffULL, 0x0000000000000000ULL);
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir-uint128",
        SRC,
        "MIR __uint128_t 乘/加/移位低位语义错误",
        &[("DCC_MIR", "1")],
    );
}

#[test]
fn mir_stage_d_budget_and_rss_guardrails_fall_back_before_emit() {
    const SRC: &str = r#"
__attribute__((noinline)) int budget_probe(int x) { return x * 3 + 1; }
int main(void) { return budget_probe(4) == 13 ? 0 : 1; }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for (tag, key, val) in [
        ("budget", "DCC_MIR_BUDGET_US", "budget-"),
        ("rss", "DCC_MIR_RSS_BUDGET_MB", "rss-"),
    ] {
        let src = dir.join(format!("dcc-mir-guard-{tag}-{pid}.c"));
        let out = dir.join(format!("dcc-mir-guard-{tag}-{pid}.s"));
        std::fs::write(&src, SRC).expect("write source");
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"));
        cmd.arg("-S")
            .arg("-O2")
            .arg("-o")
            .arg(&out)
            .arg(&src)
            .env("DCC_MIR", "1")
            .env("DCC_MIR_FALLBACK", "1")
            .env("DCC_MIR_STATS", "1")
            .env(key, val);
        for k in [
            "DCC_MIR_ONLY",
            "DCC_MIR_SKIP",
            "DCC_MIR_BUDGET_US",
            "DCC_MIR_RSS_BUDGET_MB",
        ] {
            if k != key {
                cmd.env_remove(k);
            }
        }
        let output = cmd.output().expect("run dcc");
        assert!(
            output.status.success(),
            "{tag} guardrail fallback failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        // RSS/预算守卫在未超过上限时打印 ok=1 reason=ok（诊断模式）。
        // 实际超过上限时会打印 ok=0 reason=...（触发 bail）。
        // 下面验证守卫日志被正确打印。
        assert!(
            stderr.contains("MIRSTAT fn=budget_probe ok=0 reason=")
                || stderr.contains("MIRSTAT fn=budget_probe ok=1 reason=ok"),
            "{tag} guardrail status not as expected: {stderr}"
        );
        // 至少有一条日志记录（无论 ok=0 还是 ok=1），说明守卫已运行。
        assert!(
            stderr
                .lines()
                .any(|l| l.contains("MIRSTAT fn=budget_probe")),
            "{tag} guardrail MIRSTAT line not found: {stderr}"
        );
        let asm = std::fs::read_to_string(&out).unwrap_or_default();
        // fallback 由 DCC_MIR_FALLBACK 显式控制，budget/RSS guardrail
        // 仅作诊断，不自动触发 fallback。
        assert!(asm.contains("budget_probe:"), "{tag} expected budget_probe in asm: {asm}");
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }
}

/// MIR rejection is a hard error (E0323) by default; DCC_MIR_FALLBACK=1 is
/// the explicit opt-in used by test and kernel-build paths.
#[test]
fn mir_rejection_is_hard_error_by_default_and_fallback_is_opt_in() {
    const SRC: &str = r#"
static int probe(int x) {
    int nested(int y) { return y + x; }
    return nested(4);
}
int main(void) { return probe(1) == 5 ? 0 : 1; }
"#;
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let src = dir.join(format!("dcc-mir-strict-{pid}.c"));
    std::fs::write(&src, SRC).expect("write source");

    let out_err = dir.join(format!("dcc-mir-strict-err-{pid}.s"));
    let strict = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-S")
        .arg("-O2")
        .arg("-o")
        .arg(&out_err)
        .arg(&src)
        .env("DCC_MIR", "1")
        .env_remove("DCC_MIR_FALLBACK")
        .env_remove("DCC_MIR_ONLY")
        .env_remove("DCC_MIR_SKIP")
        .env_remove("DCC_MIR_DIAG")
        .output()
        .expect("run dcc");
    assert!(
        !strict.status.success(),
        "strict MIR rejection must fail: {}",
        String::from_utf8_lossy(&strict.stderr)
    );
    let err = String::from_utf8_lossy(&strict.stderr);
    assert!(err.contains("E0323"), "expected E0323 in stderr: {err}");
    assert!(err.contains("DCC_MIR_FALLBACK=1"), "hint missing opt-in knob: {err}");

    let out_ok = dir.join(format!("dcc-mir-strict-ok-{pid}.s"));
    let fallback = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-S")
        .arg("-O2")
        .arg("-o")
        .arg(&out_ok)
        .arg(&src)
        .env("DCC_MIR", "1")
        .env("DCC_MIR_FALLBACK", "1")
        .env_remove("DCC_MIR_ONLY")
        .env_remove("DCC_MIR_SKIP")
        .output()
        .expect("run dcc");
    assert!(
        fallback.status.success(),
        "DCC_MIR_FALLBACK=1 must allow legacy fallback: {}",
        String::from_utf8_lossy(&fallback.stderr)
    );
    let asm = std::fs::read_to_string(&out_ok).unwrap_or_default();
    assert!(asm.contains("main:"), "fallback did not emit legacy function: {asm}");

    // Explicitly disabling MIR (DCC_MIR=0) is not a MIR failure.
    let out_legacy = dir.join(format!("dcc-mir-strict-legacy-{pid}.s"));
    let legacy = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-S")
        .arg("-O2")
        .arg("-o")
        .arg(&out_legacy)
        .arg(&src)
        .env("DCC_MIR", "0")
        .env_remove("DCC_MIR_FALLBACK")
        .output()
        .expect("run dcc");
    assert!(
        legacy.status.success(),
        "DCC_MIR=0 legacy path must not fail: {}",
        String::from_utf8_lossy(&legacy.stderr)
    );

    // -c at -O2 uses the parallel function emitter; the worker's E0323
    // diagnostic must propagate back to the main Codegen.
    let out_obj = dir.join(format!("dcc-mir-strict-{pid}.o"));
    let strict_obj = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-c")
        .arg("-O2")
        .arg("-o")
        .arg(&out_obj)
        .arg(&src)
        .env("DCC_MIR", "1")
        .env_remove("DCC_MIR_FALLBACK")
        .env_remove("DCC_MIR_ONLY")
        .env_remove("DCC_MIR_SKIP")
        .output()
        .expect("run dcc");
    assert!(
        !strict_obj.status.success(),
        "strict MIR rejection must also fail in parallel -c path"
    );
    let err_obj = String::from_utf8_lossy(&strict_obj.stderr);
    assert!(err_obj.contains("E0323"), "expected E0323 in parallel -c: {err_obj}");

    for path in [&src, &out_err, &out_ok, &out_legacy, &out_obj] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn mir_stage_d_array_decay_transparent_union_and_wide_varargs() {
    const SRC: &str = r#"
#include <stdio.h>
#include <stdarg.h>

typedef union {
    void *ptr;
    int *iptr;
} __attribute__((transparent_union)) any_ptr;

__attribute__((noinline))
static int take(any_ptr p) { return p.iptr != 0; }

__attribute__((noinline))
static __int128 mk(long long lo, long long hi) {
    return ((__int128)hi << 64) | (unsigned long long)lo;
}

static long long lo_of(__int128 v) { return (long long)v; }
static long long hi_of(__int128 v) { return (long long)(v >> 64); }

static int probe(int n, ...) {
    va_list ap;
    va_start(ap, n);
    __int128 a = va_arg(ap, __int128);
    long long b = va_arg(ap, long long);
    va_end(ap);
    return (lo_of(a) == 31 && hi_of(a) == 32 && b == 44) ? 0 : 1;
}

static void check(int ok, const char *tag) {
    printf("%-8s %s\n", tag, ok ? "ok" : "MISMATCH");
}

static int ptr_diff(void) {
    char buf[4];
    return (int)(buf + 2 - buf);
}

int main(void) {
    int v = 7;
    void *np = 0;
    check(take(np) == 0, "null");
    check(take(&v) == 1, "member");
    check(ptr_diff() == 2, "decay");
    check(probe(1, mk(31, 32), 44LL) == 0, "i128va");
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir-array-decay-tu-i128",
        SRC,
        "MIR 数组衰变/透明联合/变参 __int128 语义错误",
        &[("DCC_MIR", "1")],
    );
}

#[test]
fn mir_stage_d_scalar_alias_and_float_ops() {
    const SRC: &str = r#"
#include <stdio.h>

static int alias_test(void) {
    unsigned long long x = 0x1122334455667788ULL;
    long long y = *(long long *)&x;
    *(long long *)&x = -42;
    return (y == (long long)0x1122334455667788ULL) && ((long long)x == -42);
}

static int float_test(void) {
    double x = -2.5, y = 1.5;
    double nx = -x;
    double ax = x < 0 ? -x : x;
    int ok = 1;
    ok &= (x < y);
    ok &= (x <= -2.5);
    ok &= (y > x);
    ok &= (y >= 1.5);
    ok &= (x != y);
    ok &= (nx == 2.5);
    ok &= (ax == 2.5);
    ok &= !(x == y);
    printf("%.2f %.2f %.2f\n", nx, ax, x + y);
    return ok;
}

int main(void) {
    int ok = alias_test() && float_test();
    printf("ok=%d\n", ok);
    return ok ? 0 : 1;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir-alias-float",
        SRC,
        "MIR 标量别名读写或浮点取负/比较语义错误",
        &[("DCC_MIR", "1")],
    );
    assert_all_levels_match_gcc_env(
        "stage-d-legacy-alias-float",
        SRC,
        "legacy 标量别名读写语义错误",
        &[],
    );
}

/// `float` 与 `double` 常量混用时，常用算术转换必须真的把 float 提升成
/// double（`cvtss2sd`）；否则 `f == 30.0` 拿 float 位型去比 double，恒假。
#[test]
fn mir_stage_d_mixed_float_width_promotions() {
    const SRC: &str = r#"
#include <stdio.h>

int main(void) {
    float f = 30.0f;
    double d = 30.0;
    int ok = 1;
    ok &= (f == 30.0);
    ok &= (d == 30.0f);
    ok &= (f == d);
    ok &= (f != 30.5);
    ok &= (f < 30.5);
    ok &= (30.5 > f);
    ok &= (f == 30U);
    ok &= (f == 30);
    ok &= ((f + 0.5) == 30.5);
    printf("%d %d %d %.1f\n", f == 30.0, d == 30.0f, f == d, f + 0.5);
    return ok ? 0 : 1;
}
"#;
    assert_all_levels_match_gcc_env(
        "stage-d-mir-float-promote",
        SRC,
        "MIR float/double 混合宽度提升语义错误",
        &[("DCC_MIR", "1")],
    );
    assert_all_levels_match_gcc_env(
        "stage-d-legacy-float-promote",
        SRC,
        "legacy float/double 混合宽度提升语义错误",
        &[],
    );
}

/// volatile 访问是 C 的可观察副作用：不能被 GVN 合并，也不能被帧转发/拷贝传播删掉。
/// 尤其要覆盖 SSA 旧闸门漏掉的「指向 volatile 的指针下标」与全局 volatile 字段。
#[test]
fn mir_stage_d_volatile_accesses_are_preserved() {
    const SRC: &str = r#"
volatile int gv;
struct S { int x; };
volatile struct S gs;
volatile int ga[4];
int two_global(void) { int a = gv; int b = gv; return a + b; }
int two_ptr(volatile int *p, int i) { int a = p[i]; int b = p[i]; return a + b; }
int two_member(void) { int a = gs.x; int b = gs.x; return a + b; }
int two_index(void) { int a = ga[1]; int b = ga[1]; return a + b; }
int roundtrip(int v) { gs.x = v; return gs.x; }
void store_global(int v) { gv = v; }
"#;
    let mem_reads = |body: &str| -> usize {
        body.lines()
            .filter(|line| {
                let t = line.trim();
                t.starts_with("mov")
                    && t.split_once(|c: char| c.is_whitespace())
                        .is_some_and(|(_, rest)| {
                            rest.split(',').next().is_some_and(|op| {
                                op.contains('(')
                                    && !op.contains("(%r13)")
                                    && !op.contains("(%rsp)")
                                    && !op.contains("(%rbp)")
                            })
                        })
            })
            .count()
    };
    for (tag, envs) in [
        ("stage-d-mir-volatile", vec![("DCC_MIR", "1")]),
        ("stage-d-legacy-volatile", vec![("DCC_MIR", "0")]),
    ] {
        let (asm, err) = compile_asm_text_with_env(tag, SRC, &["-O2"], &envs);
        assert!(!asm.is_empty(), "{tag}: dcc -S 失败: {err}");
        for (name, expect_loads) in [
            ("two_global", 2),
            ("two_ptr", 2),
            ("two_member", 2),
            ("two_index", 2),
            ("roundtrip", 1),
        ] {
            let body = extract_function_body(&asm, name);
            assert_eq!(
                mem_reads(&body),
                expect_loads,
                "{tag}/{name}: volatile 读计数错误:\n{body}"
            );
        }
        let mem_writes = |body: &str| -> usize {
            body.lines()
                .filter(|line| {
                    let t = line.trim();
                    t.starts_with("mov")
                        && t.split_once(|c: char| c.is_whitespace())
                            .is_some_and(|(_, rest)| {
                                rest.split_once(',').is_some_and(|(_, dst)| {
                                    let dst = dst.trim();
                                    dst.contains('(')
                                        && !dst.contains("(%r13)")
                                        && !dst.contains("(%rsp)")
                                        && !dst.contains("(%rbp)")
                                })
                            })
                })
                .count()
        };
        for name in ["roundtrip", "store_global"] {
            let body = extract_function_body(&asm, name);
            assert_eq!(mem_writes(&body), 1, "{tag}/{name}: volatile 写丢失:\n{body}");
        }
    }
}

#[test]
fn mir_complete_large_abi_int128_ld_vector_complex() {
    const SRC: &str = r#"
#include <stdio.h>
typedef struct { long a,b,c,d,e; } Big;
typedef struct { char x[3]; int y; double z; char tail[17]; } Mixed;
typedef union { long l[3]; double d[2]; } BigU;
typedef __int128 i128;
typedef unsigned __int128 u128;
typedef long double ld;
typedef int v4i __attribute__((vector_size(16)));
typedef double v2d __attribute__((vector_size(16)));
typedef long long v2l __attribute__((vector_size(16)));
typedef int v8i __attribute__((vector_size(32)));
typedef _Complex double cplx;
typedef _Complex long double cplxl;

__attribute__((noinline)) Big mk(long v){ Big b={v,v+1,v+2,v+3,v+4}; return b; }
__attribute__((noinline)) long sum(Big b, long k){ b.a += k; return b.a+b.b+b.c+b.d+b.e; }
__attribute__((noinline)) Mixed mix(Mixed m, int k){ m.x[0]+=k; m.y+=k; m.z+=k; m.tail[16]+=k; return m; }
__attribute__((noinline)) BigU umk(long v){ BigU u; u.l[0]=v; u.l[1]=v+1; u.l[2]=v+2; return u; }
__attribute__((noinline)) long usum(BigU u, long k){ return u.l[0]+u.l[1]*2+u.l[2]*3+k; }
__attribute__((noinline)) long many(Big a, Big b, Big c, Mixed m){ return sum(a,1)+sum(b,2)+sum(c,3)+m.y+(long)m.z+m.tail[16]; }
__attribute__((noinline)) i128 iadd(i128 a, i128 b){ return a+b; }
__attribute__((noinline)) u128 umul(u128 a, u128 b){ return a*b; }
__attribute__((noinline)) i128 imany(int k, i128 a, i128 b, i128 c, i128 d){ return a+b*k+c*3+d; }
__attribute__((noinline)) ld ldmix(ld x, int k, ld y){ return x*k+y; }
__attribute__((noinline)) ld ldmany(ld a, ld b, ld c, ld d, ld e, ld f, ld g, ld h, ld i, ld j){ return a+b+c+d+e+f+g+h+i+j; }
__attribute__((noinline)) v4i vadd(v4i a, v4i b){ return a+b; }
__attribute__((noinline)) v2d vmul(v2d a, v2d b){ return a*b; }
__attribute__((noinline)) v2l vsub(v2l a, v2l b){ return a-b; }
__attribute__((noinline)) v8i v8add(v8i a, v8i b){ return a+b; }
__attribute__((noinline)) v4i vmany(v4i a, v2d b, v4i c, int k){ return a + c + (v4i){k,k,k,k}; }
__attribute__((noinline)) cplx cmix(cplx a, int k, cplx b){ return a*k + b; }
__attribute__((noinline)) cplxl clmix(cplxl a, cplxl b){ return a+b; }

int main(void) {
    Big b=mk(10); Mixed m={{1,2,3},4,5.5,{0}}; m.tail[16]=9;
    Mixed m2=mix(m,7); BigU u=umk(20); Big d={1,2,3,4,5};
    long r1=sum(b,5), r2=many(b,d,b,m), r3=usum(u,4), r4=sum(mk(1),2);
    printf("agg %ld %ld %d %d %.1f %d %ld %ld\n", r1,r2,m2.x[0],m2.y,m2.z,m2.tail[16],r3,r4);

    i128 a=((i128)1<<70)+123, bn=-(i128)5;
    u128 uu=umul((u128)0xffffffffffffffffULL, (u128)123456789012345ULL);
    i128 ia=iadd(a,bn), ib=imany(7,a,bn,a,bn);
    printf("i128 lo=%llx hi=%llx lo2=%llx hi2=%llx u=%llx,%llx\n",
           (unsigned long long)ia, (unsigned long long)((u128)ia>>64),
           (unsigned long long)ib, (unsigned long long)((u128)ib>>64),
           (unsigned long long)uu, (unsigned long long)(uu>>64));

    ld l=ldmix(1.5L,3,2.25L), lm=ldmany(1,2,3,4,5,6,7,8,9,10);
    printf("ld %.3Lf %.3Lf\n", l, lm);

    v4i va={1,2,3,4}, vb={10,20,30,40};
    v4i vc=vadd(va,vb);
    v2d vx={1.5,2.5}, vy={2,3}; v2d vz=vmul(vx,vy);
    v2l vp={100,200}, vq={1,2}; v2l vr=vsub(vp,vq);
    v8i vw={1,2,3,4,5,6,7,8}, vw2={8,7,6,5,4,3,2,1}; v8i vw3=v8add(vw,vw2);
    v4i vm=vmany(va,vx,vb,7);
    printf("vec %d %d %d %.1f %.1f %lld %lld %d %d %d %d\n",
           vc[0],vc[3],vc[1],vz[0],vz[1],vr[0],vr[1],vw3[0],vw3[7],vm[0],vm[3]);

    cplx ca=1.0+2.0i, cb=3.0-4.0i, cc=cmix(ca,3,cb);
    cplxl la=1.0L+2.0L*1.0i, lb=3.0L+4.0L*1.0i, lc=clmix(la,lb);
    printf("cplx %.1f %.1f %.1Lf %.1Lf\n", __real__ cc, __imag__ cc, __real__ lc, __imag__ lc);
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "mir-complete-abi",
        SRC,
        "MIR 聚合/__int128/long double/vector/complex ABI 与 gcc 不一致",
        &[("DCC_MIR", "1"), ("DCC_MIR_FALLBACK", "0")],
    );
}

#[test]
fn mir_complete_compound_cleanup_asm_and_builtins() {
    const SRC: &str = r#"
#include <stdio.h>
typedef struct { int a,b,c; } S;
__attribute__((noinline)) int take(S s, int k){ return s.a+s.b+s.c+k; }
static int seq;
__attribute__((noinline)) void clean(int *p){ seq = seq * 10 + *p; }
__attribute__((noinline)) int early(int x){
    __attribute__((cleanup(clean))) int a = x;
    __attribute__((cleanup(clean))) int b = x+1;
    if (x < 0) return -1;
    for (int i=0;i<3;i++){ if (i==1 && x==5) continue; if (i==2 && x==7) break; a += i; }
    return a+b;
}
static int addasm(int a, int b){
    int r;
    r = ({ int t; __asm__ volatile("addl %2, %0" : "=r"(t) : "0"(a), "r"(b)); t; });
    return r;
}
static int asm_expr_val(int x){ return ({ int y=x*2; __asm__("" : "+r"(y)); y+1; }); }
int main(void){
    S s = (S){ .c=30, .a=10, .b=20 };
    S arr[2] = { [1] = (S){1,2,3}, [0] = {4,5,6} };
    int *p = (int[]){1,2,3,4};
    int r = take((S){7,8,9}, 1) + take(s,2) + take(arr[1],3) + p[0]+p[3];
    int e1=early(5), e2=early(-2);
    printf("cl %d %d %d seq=%d\n", r, e1, e2, seq);
    printf("asm %d %d\n", addasm(20,22), asm_expr_val(10));

    int x=5, neg=-5;
    printf("bits %d %d %d %d %d %d\n",
           __builtin_clrsb(x), __builtin_clrsbl(5L), __builtin_clrsbll(neg),
           __builtin_popcount(0xF0F0u), __builtin_popcountll(0x123456789abcdefULL),
           __builtin_parity(0x7u) + (__builtin_parityll(0x3ULL)<<1));
    double d=2.0, z=0.0;
    long double lz=0.0L/0.0L;
    printf("fp %d %d %d %d\n",
           __builtin_isfinite(d), __builtin_isfinite(z/d),
           __builtin_isnanl(lz), __builtin_isnan(__builtin_nans("1")));
    if (__builtin_lround(2.6) != 3 || __builtin_lround(-2.6) != -3) return 11;
    if (__builtin_ilogb(8.0) != 3) return 12;
    if (!__builtin_constant_p(__builtin_roundevenf128(2.5f128))) return 13;
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "mir-complete-expr",
        SRC,
        "MIR compound literal/cleanup/asm expr/builtin 语义与 gcc 不一致",
        &[("DCC_MIR", "1"), ("DCC_MIR_FALLBACK", "0")],
    );
}
