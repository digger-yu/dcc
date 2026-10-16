// §0.3 D152: 返回端「尺寸 <=8 的聚合以值交付」的形态分类必须与**包装层数**无关。
// `struct S f(void){ return (struct S)(struct S){…}; }` 这类写法里, 复合字面量被一层
// 同型 no-op `Cast` 裹住。旧判据在 `stmt.rs` 的 <=8 分支上写的是**不剥壳**的
// `matches!(e, Expr::CompoundLit { .. } | Expr::InitList { .. })`, 于是对包装形判假,
// 省掉「从 rax 携着的地址回读值」那一步 `mov (%rax),%eax` —— rax 停在
// `lea 槽,%rax` 上, callee **把复合字面量临时槽的栈地址当返回值交出去** (实测
// `ccrc=0`、0 警告、`runrc=0`, 地址逐次可变 => 静默错值)。同一文件的 >8 侧早在
// D135 f9 返工就统一到剥壳口径, 本站点是那条轴上最后一处未归一的重复判据。
//
// 修法只有一处、且不新增任何判据: <=8 交付改问既有单一真源
// `Codegen::agg_retval_src_is_init_form` (内部先 `skip_noop_casts` 再认
// CompoundLit/InitList), 与 >8 侧同一条轴。
//
// 本夹具是**自校验**的: 每条观察值都与 `gcc -std=gnu2x -O0` 直编实测常量逐条比对,
// 返回不一致的条数 (gcc 自己跑也必须是 0)。同时由 `run_gcc_cross_check` 要求
// stdout 与 gcc **逐字节一致** —— 本缺陷的失效形态是「交出栈地址」, 地址值随
// 运行环境浮动, 只看 dcc 自身 rc 会漏掉, 必须双端对照。
//
// 观察面按两条轴交叉, 缺一不复现:
//   * 尺寸轴: 1/2/4/8 字节 (<=8, 走被修的分支) 与 12 字节 (>8, D135 已修侧, 作
//     **不得扰动**的守卫形);
//   * 形态轴: 裸复合字面量 (`direct`) / 裹一层同型 Cast (`wrapped`) / 裹两层
//     (`wrap2`) / `Cast` 包**具名左值** (`ident`, 走另一条臂, 历史即正确)。
// 另含运行时初始化式 (`a4_runtime`, 证明物化的是内容而非地址)、含填充的 8 字节
// 混合形 (`m4_*`)、调用方落地到局部变量 (`local_*`) 与连续取三次临时槽
// (`seq_*`, 证明相邻复合字面量槽互不踩)。
//
// 刻意不覆盖的正交缺口 (根因不同, 只登记不并入本站点):
//   * `#pragma pack` 造出的尺寸 ∈ {3,5,6,7} 聚合在 <=8 交付时**没有任何回读**
//     (该 `match ret_sz` 的 `_ => {}` 臂) —— 与 §0.3 D136 同属「定宽 store/load
//     阶梯对奇尺寸」家族, 但方向是返回端, 本站不顺手改;
//   * C++ 里 `return {…};` / `return (P){…};` 的目标槽取自从未初始化的帧槽 →
//     SIGSEGV (rc=139) —— 见 §0.3 D141;
//   * 块作用域**声明初始化式**为复合字面量时 `src/ssa.rs` 的
//     `has_complex_init` 同样不剥 `Cast` —— 本站取证见 `.work_tmp/d152/`, 按
//     实测结果另行登记, 不并回 D152。
#include <stdio.h>

static int fails;

struct A1
{
    unsigned char a;
};
struct A2
{
    unsigned short a;
};
struct A4
{
    int a;
};
struct A8
{
    int a;
    int b;
};
struct M4
{
    char c;
    int i;
}; /* 8 字节, 含 3 字节填充 */
struct A12
{
    int a;
    int b;
    int c;
}; /* >8 守卫形 */

static int side;

static void expect_i(const char *label, long long got, long long want)
{
    if (got != want)
    {
        fails++;
        printf("FAIL %-14s got=%lld want=%lld\n", label, got, want);
    }
}

/* ---- 1 字节: 被修的分支 ---- */
struct A1 a1_direct(void) { return (struct A1) {0x39}; }
struct A1 a1_wrapped(void) { return (struct A1)(struct A1) {0x3a}; }
struct A1 a1_wrap2(void) { return (struct A1)(struct A1)(struct A1) {0x3b}; }
struct A1 a1_ident(void)
{
    struct A1 y = {0x3c};
    return (struct A1)y;
}

/* ---- 2 字节 ---- */
struct A2 a2_direct(void) { return (struct A2) {0x4142}; }
struct A2 a2_wrapped(void) { return (struct A2)(struct A2) {0x4344}; }
struct A2 a2_ident(void)
{
    struct A2 y = {0x4546};
    return (struct A2)y;
}

/* ---- 4 字节 ---- */
struct A4 a4_direct(void) { return (struct A4) { 1001 }; }
struct A4 a4_wrapped(void) { return (struct A4)(struct A4) { 1002 }; }
struct A4 a4_wrap2(void) { return (struct A4)(struct A4)(struct A4) { 1003 }; }
struct A4 a4_ident(void)
{
    struct A4 y = {1004};
    return (struct A4)y;
}
struct A4 a4_runtime(void)
{
    side = 20;
    return (struct A4)(struct A4) { side * 3 + 1 };
}

/* ---- 8 字节 ---- */
struct A8 a8_direct(void) { return (struct A8) { 2001, 2002 }; }
struct A8 a8_wrapped(void) { return (struct A8)(struct A8) { 2003, 2004 }; }
struct A8 a8_wrap2(void) { return (struct A8)(struct A8)(struct A8) { 2005, 2006 }; }
struct A8 a8_ident(void)
{
    struct A8 y = {2007, 2008};
    return (struct A8)y;
}
struct M4 m4_direct(void) { return (struct M4) { 3, 777 }; }
struct M4 m4_wrapped(void) { return (struct M4)(struct M4) { 5, 888 }; }

/* ---- >8 字节: D135 已修侧, 本站点不得扰动 ---- */
struct A12 a12_direct(void) { return (struct A12) { 3001, 3002, 3003 }; }
struct A12 a12_wrapped(void) { return (struct A12)(struct A12) { 3004, 3005, 3006 }; }

int main(void)
{
    /* 下面每条 want 都是 gcc -std=gnu2x -O0 直编实测读数 (.work_tmp/d152/probe_gcc.out) */
    expect_i("a1_direct", a1_direct().a, 57);
    expect_i("a1_wrapped", a1_wrapped().a, 58);
    expect_i("a1_wrap2", a1_wrap2().a, 59);
    expect_i("a1_ident", a1_ident().a, 60);

    expect_i("a2_direct", a2_direct().a, 16706);
    expect_i("a2_wrapped", a2_wrapped().a, 17220);
    expect_i("a2_ident", a2_ident().a, 17734);

    expect_i("a4_direct", a4_direct().a, 1001);
    expect_i("a4_wrapped", a4_wrapped().a, 1002);
    expect_i("a4_wrap2", a4_wrap2().a, 1003);
    expect_i("a4_ident", a4_ident().a, 1004);
    expect_i("a4_runtime", a4_runtime().a, 61);

    {
        struct A8 v = a8_direct();
        expect_i("a8_direct_a", v.a, 2001);
        expect_i("a8_direct_b", v.b, 2002);
        v = a8_wrapped();
        expect_i("a8_wrapped_a", v.a, 2003);
        expect_i("a8_wrapped_b", v.b, 2004);
        v = a8_wrap2();
        expect_i("a8_wrap2_a", v.a, 2005);
        expect_i("a8_wrap2_b", v.b, 2006);
        v = a8_ident();
        expect_i("a8_ident_a", v.a, 2007);
        expect_i("a8_ident_b", v.b, 2008);
    }
    {
        struct M4 m = m4_direct();
        expect_i("m4_direct_c", m.c, 3);
        expect_i("m4_direct_i", m.i, 777);
        m = m4_wrapped();
        expect_i("m4_wrapped_c", m.c, 5);
        expect_i("m4_wrapped_i", m.i, 888);
    }
    {
        struct A12 g = a12_direct();
        expect_i("a12_direct_a", g.a, 3001);
        expect_i("a12_direct_b", g.b, 3002);
        expect_i("a12_direct_c", g.c, 3003);
        g = a12_wrapped();
        expect_i("a12_wrapped_a", g.a, 3004);
        expect_i("a12_wrapped_b", g.b, 3005);
        expect_i("a12_wrapped_c", g.c, 3006);
    }

    /* 调用方落地: 走 callee 交付的 8 字节对象表示, 不只是低半字段 */
    {
        struct A1 p1 = a1_wrapped();
        struct A4 r4 = a4_wrapped();
        struct A8 q8 = a8_wrapped();
        expect_i("local_a1", p1.a, 58);
        expect_i("local_a4", r4.a, 1002);
        expect_i("local_a8_a", q8.a, 2003);
        expect_i("local_a8_b", q8.b, 2004);
    }

    /* 连续取临时槽: 相邻复合字面量槽互不踩 */
    {
        int x = a4_wrapped().a;
        int y = a4_wrap2().a;
        int z = a4_direct().a;
        expect_i("seq_three_x", x, 1002);
        expect_i("seq_three_y", y, 1003);
        expect_i("seq_three_z", z, 1001);
    }
    {
        struct A8 u = a8_wrapped();
        struct A8 v = a8_wrap2();
        expect_i("seq_pair_u_a", u.a, 2003);
        expect_i("seq_pair_u_b", u.b, 2004);
        expect_i("seq_pair_v_a", v.a, 2005);
        expect_i("seq_pair_v_b", v.b, 2006);
    }
    return fails;
}
