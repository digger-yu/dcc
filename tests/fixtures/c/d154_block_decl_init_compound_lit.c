// §0.3 D154: **内层块**里声明一个聚合变量并用复合字面量初始化时, 初始化式必须**整块拷贝**,
// 与尺寸无关。
//
// 后端为「函数体顶层的声明」和「块作用域里的声明」写了**两条**发射路径: 前者在
// `src/codegen/x86_64/emit/functions.rs`, 有一份 (不剥 no-op `Cast` 的) `needs_compound_copy`
// 条款; 后者是 `src/codegen/x86_64/emit/stmt.rs` 的 `gen_block_item`, 历史上**只**认
// `matches!(Struct|Union|Array(Const)|Atomic) && size() > 8` 与 `Type::Vector` 两个整块拷贝
// 入口, **根本没有复合字面量那一条**。于是 `sizeof(S) <= 8` 的 struct/union 在内层块里以
// 复合字面量初始化时落回标量 store 阶梯 —— 而复合字面量是按**地址**交付的 (rax = 临时槽),
// 结果把**临时槽的栈地址字节当数据**存进变量: 实测 `ccrc=0`、**0 警告**、`runrc=0`,
// 读数逐次随 ASLR 变化 ⇒ 静默错值。与顶层那条路径的分工叉还有一处: 内层块的**裸形**也坏
// (顶层裸形靠 `needs_compound_copy` 侥幸正确, 只有裹壳形坏 —— 那是 §0.3 D150)。
// 奇尺寸 (3/5/6/7) 在这里还叠上「定宽 store 阶梯对非 {1,2,4,8} 尺寸恒发 8 字节」这一族
// (与 §0.3 D136 同一条宽度轴, 只是发生在声明初始化端)。
//
// 修法只有一处、且不新增任何判据: `gen_block_item` 的整块拷贝判形改问 D136 立好的总分发
// `Codegen::agg_assign_is_whole_copy(&v.ty, init)` (三轴之并: 存储宽度 ∪ ABI「装不进寄存器」
// ∪ 剥壳后的复合字面量条款), `Type::Vector` 仍按原样在本轴之外单独拦截。
//
// 本夹具是**自校验**的: 每条观察值都与 `gcc -std=gnu2x -O0` 直编实测逐条比对, 返回不一致的
// 条数 (gcc 自己跑也必须是 0), 并由 `run_gcc_cross_check` 要求 stdout 与 gcc **逐字节一致**
// —— 失效形态是「交出栈地址」, 只看 dcc 自身 rc 会漏掉。
//
// 观察面 (按三条轴交叉, 缺一不复现):
//   * 作用域轴: 内层块 / 第二枚内层块 / 三层嵌套块 / `if` 分支体 / 循环体 vs **函数体顶层**
//     对照 (顶层只作「不得被本站扰动」的守卫, 其裹壳形是 D150, 故顶层**不放**裹壳形);
//   * 尺寸轴: 1 / 2 / 3 / 4 / 5 / 6 / 7 / 8 (走被修的盲区) 与 12 / 24 (>8, 历史即正确);
//   * 形态轴: 裸复合字面量 / 裹一层同型 `Cast` / 裹两层 / 花括号初值 / 调用取回 /
//     具名左值拷贝 / 括号表达式 / 取地址读回 (证明落进变量的是内容而不是地址)。
// 另含奇尺寸目标两侧的 guard 字节 —— 这四处 (guard_lo_* / guard_hi_*) 实测**修前修后都绿**,
// 只是「不得被扰动」的负对照, **没有**取证到声明初始化端的越界写踩邻 (栈布局不保证相邻,
// 绿色只证明「没测到」, 不证明「不存在」); 同组的 cl_guard_odd3_a / cl_guard_odd5_e 在返工
// 前件为红而「只撤 CL 条款」的 KS-2 下仍绿 (由宽度轴接住), cl_guard_neighbour_b 则相反 ——
// 它的目标是 B8 (尺寸 8), 由 CL 条款接住, KS-2 下仍红。
// 另含同块连续三枚临时槽互不踩。
//
// ⑪ 组钉的是本站修法的**另一半真实增益**: 内层块 × 奇尺寸 (3/5/6/7) × **成员访问源**
// (`hs3.m` / `ph3->m` / 括号裹起的成员)。这七形在返工前件实测为栈残值 (逐次变), 修法后与
// gcc 逐字相同; 同形发生在**函数体顶层**时实测在终态件上**仍坏** (与返工前件、`dcc.f9b`/
// `dcc.f10`/`dcc.pre`/`dcc.d152pre` 五枚红名集逐字相同) —— 那是另一条站点 (`functions.rs`)
// 的分叉, 按「单站单根因」不并入本站, 已单独登记为 §0.3 **D157**, 故本组**只放内层块形**。
// 同组的 Ident 源对照 (`mem_ident_ctrl_b`) 修前修后都绿, 它钉住的是「本组的红来自成员访问
// 形本身, 与奇尺寸自动存储无关」这一边界。
//
// 刻意不覆盖的正交缺口 (根因不同, 只登记不并入本站点):
//   * 函数体**顶层**声明的初始化式被同型 `Cast` 裹住 (`needs_compound_copy` 不剥壳) → §0.3 D150;
//   * 函数体**顶层**声明用成员访问形 (`hs.m` / `p->m`) 作初始化式且尺寸 ∈ {3,5,6,7} → §0.3 **D157**
//     (本站修法只覆盖内层块那条路, 顶层那条路仍落标量阶梯, 实测终态件为栈残值);
//   * 文件作用域变量的复合字面量初始化式被整块丢弃 (读 0) → §0.3 D151;
//   * **内层块里的 `static` 局部**由 `needs_runtime_init` 分支单独发射 (`gen_expr` +
//     `emit_global_store`), 同样不问真源, 实测交出地址字节 —— 存储类别与发射分支都不同,
//     本站不改它, 已按「单站单根因」单独登记为 §0.3 **D156** (三态对照 + objdump 铁证在那条);
//   * 奇尺寸聚合**按值返回** (返回端 `match ret_sz` 的 `_ =>` 臂) → §0.3 D153。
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
struct S3
{
    unsigned char a, b, c;
} /* 自然尺寸 3; 刻意用 unsigned char, 不让 char 的 signedness 干扰逐值比对 */;
struct A4
{
    int a;
    int b;
};
struct S5
{
    unsigned char a, b, c, d, e;
} /* 自然尺寸 5 */;
struct S6
{
    unsigned char v[6];
};
struct S7
{
    unsigned char a, b, c, d, e, f, g;
} /* 自然尺寸 7 */;
struct B8
{
    int a;
    int b;
};
union U4
{
    int i;
};
struct Big
{
    int a;
    int b;
    int c;
}; /* 12 字节, >8 守卫形 */
struct Huge
{
    int a[6];
}; /* 24 字节, >8 守卫形 */

/* ⑪ 组用的持有者: 目标是被观察的奇尺寸聚合, 源是**成员访问形** (非复合字面量) */
struct HS3
{
    struct S3 m;
};
struct HS5
{
    struct S5 m;
};
struct HS6
{
    struct S6 m;
};
struct HS7
{
    struct S7 m;
};

static struct A4 g_sink;
static int g_tick;

static struct A4 mk4(void)
{
    struct A4 r;
    r.a = 211;
    r.b = 212;
    return r;
}

static void expect_i(const char *label, long long got, long long want)
{
    if (got != want)
    {
        fails++;
        printf("FAIL %-18s got=%lld want=%lld\n", label, got, want);
    }
}

int main(void)
{
    /* ① 内层块 × 尺寸轴 × 裸复合字面量: 本站主症状 */
    {
        struct A1 x1 = (struct A1) {101};
        struct A2 x2 = (struct A2) {102};
        struct S3 x3 = (struct S3) {103, 104, 105};
        struct A4 x4 = (struct A4) {106, 107};
        struct S5 x5 = (struct S5) {108, 109, 110, 111, 112};
        struct S6 x6 = (struct S6) {{113, 114, 115, 116, 117, 118}};
        struct S7 x7 = (struct S7) {119, 120, 121, 122, 123, 124, 125};
        struct B8 x8 = (struct B8) {126, 127};
        union U4 xu = (union U4) {128};
        expect_i("cl_a1_direct", (int) x1.a, 101);
        expect_i("cl_a2_direct", (int) x2.a, 102);
        expect_i("cl_s3_direct_a", x3.a, 103);
        expect_i("cl_s3_direct_c", x3.c, 105);
        expect_i("cl_a4_direct_a", x4.a, 106);
        expect_i("cl_a4_direct_b", x4.b, 107);
        expect_i("cl_s5_direct_a", x5.a, 108);
        expect_i("cl_s5_direct_e", x5.e, 112);
        expect_i("cl_s6_direct_v0", (int) x6.v[0], 113);
        expect_i("cl_s6_direct_v5", (int) x6.v[5], 118);
        expect_i("cl_s7_direct_a", x7.a, 119);
        expect_i("cl_s7_direct_g", x7.g, 125);
        expect_i("cl_b8_direct_a", x8.a, 126);
        expect_i("cl_b8_direct_b", x8.b, 127);
        expect_i("cl_u4_direct", xu.i, 128);
    }
    /* ② 内层块 × 裹同型 Cast (一层与两层): 真源自己剥壳, 与层数无关 */
    {
        struct A4 w4 = (struct A4)(struct A4) {129, 130};
        struct S3 w3 = (struct S3)(struct S3) {131, 132, 133};
        struct B8 w8 = (struct B8)(struct B8) {134, 135};
        struct A4 w4b = (struct A4)(struct A4)(struct A4) {136, 137};
        expect_i("cl_a4_wrap_a", w4.a, 129);
        expect_i("cl_a4_wrap_b", w4.b, 130);
        expect_i("cl_s3_wrap_a", w3.a, 131);
        expect_i("cl_s3_wrap_c", w3.c, 133);
        expect_i("cl_b8_wrap_a", w8.a, 134);
        expect_i("cl_b8_wrap_b", w8.b, 135);
        expect_i("cl_a4_wrap2", w4b.a, 136);
        expect_i("cl_a4_wrap2_b", w4b.b, 137);
    }
    /* ③ >8 守卫形: 修前修后都必须绿, 证明本站不扰动既有整块拷贝侧 */
    {
        struct Big b12 = (struct Big) {138, 139, 140};
        struct Huge h24 = (struct Huge) {{141, 142, 143, 144, 145, 146}};
        struct Big b12w = (struct Big)(struct Big) {147, 148, 149};
        expect_i("cl_big12_a", b12.a, 138);
        expect_i("cl_big12_c", b12.c, 140);
        expect_i("cl_huge24_v0", h24.a[0], 141);
        expect_i("cl_huge24_v5", h24.a[5], 146);
        expect_i("cl_big12_wrap_b", b12w.b, 148);
    }
    /* ④ 对照形: 历史即正确的四条入口, 本站不得改坏 */
    {
        struct A4 br = {150, 151};
        struct A4 fc = mk4();
        struct S3 s3br = {152, 153, 154};
        int arr[3] = {155, 156, 157};
        struct A4 named_src = (struct A4) {158, 159};
        struct A4 cp = named_src;
        struct A4 par = (named_src);
        expect_i("cl_brace_a", br.a, 150);
        expect_i("cl_brace_b", br.b, 151);
        expect_i("cl_from_call_a", fc.a, 211);
        expect_i("cl_from_call_b", fc.b, 212);
        expect_i("cl_s3_brace_c", s3br.c, 154);
        expect_i("cl_arr_brace_2", arr[2], 157);
        expect_i("cl_ident_copy_a", cp.a, 158);
        expect_i("cl_ident_copy_b", cp.b, 159);
        expect_i("cl_paren_copy_a", par.a, 158);
    }
    /* ⑤ 取地址读回: 证明落进变量的是**内容**而不是临时槽地址 */
    {
        struct A4 obj = (struct A4) {160, 161};
        struct A4 *po = &obj;
        struct S3 odd = (struct S3) {162, 163, 164};
        struct S3 *pq = &odd;
        expect_i("cl_ptr_a4_a", po->a, 160);
        expect_i("cl_ptr_a4_b", po->b, 161);
        expect_i("cl_ptr_s3_a", pq->a, 162);
        expect_i("cl_ptr_s3_c", pq->c, 164);
    }
    /* ⑥ 第二枚内层块: 失效与块的位置/序号无关 */
    {
        struct A4 k4 = (struct A4) {165, 166};
        expect_i("cl_second_block_a", k4.a, 165);
        expect_i("cl_second_block_b", k4.b, 166);
    }
    {
        struct S5 k5 = (struct S5) {167, 168, 169, 170, 171};
        expect_i("cl_third_block_e", k5.e, 171);
    }
    /* ⑦ 三层嵌套块 / if 分支体 / 循环体 */
    {
        {
            {
                struct A4 deep = (struct A4) {172, 173};
                struct S3 deepodd = (struct S3) {174, 175, 176};
                expect_i("cl_deep_a4_b", deep.b, 173);
                expect_i("cl_deep_s3_b", deepodd.b, 175);
            }
        }
    }
    if (1)
    {
        struct A4 ifb = (struct A4) {177, 178};
        struct S7 ifodd = (struct S7) {179, 180, 181, 182, 183, 184, 185};
        expect_i("cl_if_body_a", ifb.a, 177);
        expect_i("cl_if_body_odd_g", ifodd.g, 185);
    }
    for (g_tick = 0; g_tick < 3; g_tick++)
    {
        struct A4 loopv = (struct A4) {186, 187};
        struct S3 loopodd = (struct S3) {188, 189, 190};
        g_sink = loopv;
        expect_i("cl_loop_body_b", loopv.b, 187);
        expect_i("cl_loop_body_odd_c", loopodd.c, 190);
    }
    expect_i("cl_loop_sink_a", g_sink.a, 186);
    /* ⑧ 奇尺寸目标两侧的 guard 字节: 定宽 8 字节 store 的越界写取证 */
    {
        char g_lo[8] = {91, 91, 91, 91, 91, 91, 91, 91};
        struct S3 odd3 = (struct S3) {192, 193, 194};
        char g_hi[8] = {92, 92, 92, 92, 92, 92, 92, 92};
        struct S5 odd5 = (struct S5) {195, 196, 197, 198, 199};
        struct B8 nb8 = (struct B8) {200, 201};
        expect_i("guard_lo_0", (int) g_lo[0], 91);
        expect_i("guard_lo_7", (int) g_lo[7], 91);
        expect_i("guard_hi_0", (int) g_hi[0], 92);
        expect_i("guard_hi_7", (int) g_hi[7], 92);
        expect_i("cl_guard_odd3_a", odd3.a, 192);
        expect_i("cl_guard_odd5_e", odd5.e, 199);
        expect_i("cl_guard_neighbour_b", nb8.b, 201);
    }
    /* ⑨ 同块连续三枚复合字面量: 相邻临时槽互不踩 */
    {
        struct A4 s1 = (struct A4) {202, 203};
        struct A4 s2 = (struct A4) {204, 205};
        struct B8 s3 = (struct B8) {206, 207};
        expect_i("cl_seq_s1_a", s1.a, 202);
        expect_i("cl_seq_s2_a", s2.a, 204);
        expect_i("cl_seq_s2_b", s2.b, 205);
        expect_i("cl_seq_s3_a", s3.a, 206);
        expect_i("cl_seq_s3_b", s3.b, 207);
    }
    /* ⑩ 函数体顶层守卫形 (裸 CL / 调用源 / 奇尺寸): 修前修后都必须绿。
          顶层的**裹壳**形是 D150, 按纪律不放进本夹具, 以免把别站的牙算成本站的。 */
    struct A4 top_bare = (struct A4) {208, 209};
    struct S3 top_odd = (struct S3) {210, 210, 210};
    struct A4 top_call = mk4();
    expect_i("cl_top_bare_a", top_bare.a, 208);
    expect_i("cl_top_bare_b", top_bare.b, 209);
    expect_i("cl_top_odd_c", top_odd.c, 210);
    expect_i("cl_top_call_a", top_call.a, 211);
    /* ⑪ 内层块 × 奇尺寸 × 成员访问源 (非复合字面量): 钉住本站修法在**宽度轴**上的另一半增益。
          七形在返工前件实测为栈残值 (逐次变), 修法后与 gcc 逐字相同; Ident 源对照两侧都绿。 */
    struct HS3 hs3;
    struct HS5 hs5;
    struct HS6 hs6;
    struct HS7 hs7;
    struct S3 lsrc;

    hs3.m.a = 161; hs3.m.b = 162; hs3.m.c = 163;
    hs5.m.a = 164; hs5.m.b = 165; hs5.m.c = 166; hs5.m.d = 167; hs5.m.e = 168;
    hs6.m.v[0] = 169; hs6.m.v[1] = 170; hs6.m.v[2] = 171;
    hs6.m.v[3] = 172; hs6.m.v[4] = 173; hs6.m.v[5] = 174;
    hs7.m.a = 175; hs7.m.b = 176; hs7.m.c = 177; hs7.m.d = 178;
    hs7.m.e = 179; hs7.m.f = 180; hs7.m.g = 181;
    lsrc.a = 182; lsrc.b = 183; lsrc.c = 184;
    {
        struct S3 mm3 = hs3.m;
        struct S5 mm5 = hs5.m;
        struct S6 mm6 = hs6.m;
        struct S7 mm7 = hs7.m;
        struct HS3 *ph3 = &hs3;
        struct S3 mmd = ph3->m;
        struct S3 mmp = (hs3.m);
        struct S3 mmi = lsrc;
        expect_i("mem_s3_a", mm3.a, 161);
        expect_i("mem_s3_c", mm3.c, 163);
        expect_i("mem_s5_e", mm5.e, 168);
        expect_i("mem_s6_v2", mm6.v[2], 171);
        expect_i("mem_s7_g", mm7.g, 181);
        expect_i("mem_deref_b", mmd.b, 162);
        expect_i("mem_paren_a", mmp.a, 161);
        expect_i("mem_ident_ctrl_b", mmi.b, 183);
    }
    printf("FAILS=%d\n", fails);
    return fails != 0;
}
