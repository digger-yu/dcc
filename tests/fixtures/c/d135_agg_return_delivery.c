// D135 (§0.3): >8 字节的聚合按值返回 (SysV Integer-class, 交付到 `rax:rdx` 两半) 时,
// 返回端的**形态分发**必须与「包装层数」无关, 且「rax 里是数据还是缓冲区地址」只能问
// 单一真源。旧写法有三条独立的破口, 全部**静默错值且不报错**:
//   * Ident 臂与 CompoundLit/InitList 臂都 `matches!(e, ...)` **不剥 no-op `Cast`**,
//     于是同型包装 (`return (struct P)y;` / `return (struct P)(struct P){...};`) 绕过
//     正确臂直落 catch-all;
//   * 初始化器物化臂把临时槽硬编码成 `-frame_size + 8`, 而该偏移的**真**契约是复数
//     内存对 (上游 SSE-16B 分支的注释已论证巧合因 `CX_FRAME_BAND`/变参 save area 而破);
//   * catch-all 判断「rax = 缓冲区地址」时只认 `VaArg`, 于是语句表达式/链式赋值/复合
//     字面量三类交出**栈地址字节**当数据 (改动前实测 `castcompound/stmtexpr/assignret`
//     三形全错值)。
// 修法 (三处全部只问单一真源, 本站点不新增任何形态判据):
//   * `stmt.rs` 分发链统一 `let ecl = Self::skip_noop_casts(e);` (与 lvalue 判据同轴);
//   * 初始化器形态改问 `agg_retval_src_is_init_form`, 物化槽经 `alloc_sret_slot` 正规
//     分配;
//   * catch-all 改问 `rvalue_is_buffer_addr` (`Assign`/`StmtExpr`/`CompoundLit` → 地址,
//     `Call` → `needs_memory_return`, `VaArg` → `va_arg_result_in_memory`)。
// lvalue 形态 (`*p` / `w.m` / `arr[i]` / 经引用参数落地的 `return o`) 由
// `agg_retval_src_is_lvalue` 路由到 `materialize_value_slot` 整块物化。
//
// 本夹具是**自校验**的: 每个观察值都与上面那批 gcc 直编实测常量逐条比对, 返回不一致
// 的条数 (gcc 自己跑也必须是 0)。纯函数判据另有直测
// (`expr::aggregate::tests::d135_agg_retval_src_is_lvalue_routes_lvalue_forms_only` /
// `d135_agg_retval_src_is_init_form_strips_noop_cast_and_is_exclusive`)。
//
// 刻意不覆盖的正交缺口 (根因先于本站, 只登记不并入):
//   * C++ 里 `return {…};` / `return (P){…};` 的目标槽取自从未初始化的帧槽 → SIGSEGV
//     (rc=139) —— 见 §0.3 D141;
//   * C++ 里聚合赋值**作为表达式**的结果值被发成 `mov $0x0,%rax` (`rep movsq` 之后
//     寄存器归零) —— 见 §0.3 D140 (本夹具的 C 侧 `o_assign` 是对的, 破口在 C++ 前端);
//   * 返回表达式基址是 xvalue (函数返回聚合的 `.m` 成员) 时, 地址被当数据装载 —— 见
//     §0.3 D142;
//   * rvalue 引用绑定、奇数字节聚合的越界写 —— 见 §0.3 D130/D136。
#include <stdio.h>
#include <string.h>

struct P
{
    int a;
    int b;
    long c;
};

struct W
{
    struct P m;
    int tail;
};

struct P g12 = {7, 8, 9};
struct P garr[2] = {{11, 12, 13}, {21, 22, 23}};
struct W gw = {{31, 32, 33}, 99};

/* --- lvalue 形态: `agg_retval_src_is_lvalue` → `materialize_value_slot` --- */
struct P o_deref(struct P *p)
{
    return *p;
}
struct P o_member(void) { return gw.m; }
struct P o_index(long i) { return garr[i]; }

/* --- no-op `Cast` 包装: 分发只问剥壳后的形态 --- */
struct P o_cast_ident(void)
{
    struct P y = g12;
    return (struct P)y;
}
struct P o_cast_deref(struct P *p) { return (struct P)*p; }
struct P o_cast_member(void) { return (struct P)gw.m; }

/* --- 初始化器形态: `agg_retval_src_is_init_form` + `alloc_sret_slot` --- */
struct P o_compound(void) { return (struct P){101, 102, 103}; }
struct P o_cast_compound(void) { return (struct P)(struct P){111, 112, 113}; }

/* --- rvalue 的 rax 是缓冲区地址: `rvalue_is_buffer_addr` --- */
struct P o_stmtexpr(void) { return ({ g12; }); }
struct P o_assign(struct P *d, struct P s) { return *d = s; }
struct P o_cast_stmtexpr(void)
{
    struct P y = g12;
    return (struct P)({ y; });
}

int fails;

void expect_p(const char *tag, struct P r, int wa, int wb, long wc)
{
    if (r.a != wa || r.b != wb || r.c != wc) {
        fails++;
        printf("%s got=%d %d %ld want=%d %d %ld\n", tag, r.a, r.b, r.c, wa, wb, wc);
    }
}

int main(void)
{
    struct P d;
    memset(&d, 0, sizeof d);

    expect_p("deref", o_deref(&g12), 7, 8, 9L);
    expect_p("member", o_member(), 31, 32, 33L);
    expect_p("index", o_index(1), 21, 22, 23L);
    expect_p("cast_ident", o_cast_ident(), 7, 8, 9L);
    expect_p("cast_deref", o_cast_deref(&g12), 7, 8, 9L);
    expect_p("cast_member", o_cast_member(), 31, 32, 33L);
    expect_p("compound", o_compound(), 101, 102, 103L);
    expect_p("cast_compound", o_cast_compound(), 111, 112, 113L);
    expect_p("stmtexpr", o_stmtexpr(), 7, 8, 9L);
    expect_p("assign", o_assign(&d, g12), 7, 8, 9L);
    expect_p("cast_stmtexpr", o_cast_stmtexpr(), 7, 8, 9L);
    /* 赋值作为返回表达式: 除结果值外, 目标也必须真被写入 */
    expect_p("assign_dst", d, 7, 8, 9L);
    return fails;
}
