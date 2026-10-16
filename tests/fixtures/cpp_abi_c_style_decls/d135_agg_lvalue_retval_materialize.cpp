// D135: 「>8 字节聚合按值返回」经 Integer-class (SysV rax:rdx 两半) 交付时，返回表达式
// 是聚合 **lvalue**（解引用 / 成员 / 下标，以及经引用参数落地的 `return o`）的静默错值 —— 红线优先。
//
// 现场: `src/codegen/x86_64/emit/stmt.rs` 的 `is_agg_ret` (ret_sz>8) 非向量分支。`return` 一个
// 具名局部 (Ident) 走直接 rax:rdx 两半装载 (正确)；而 `return *p` / `return w.m` /
// `return arr[i]` / `return <const P&形参>` 落入下方 catch-all 的 `gen_expr(e, 0)` —— 它只按
// 标量做 8 字节 load、高半 rdx 从不设，于是第三字段起是栈残值 / 垃圾（实测 `copy_ref` 的
// `x.c`、`return w.m`、`return arr[i]` 全错）。两者都**不报错** —— 正是最高红线。
//
// 修法 (复用单一真源, 非在站点重写形态判据): 在 catch-all 前新增 lvalue 聚合分支, 路由到
// 与上方 SSE-16B 返回分支同款的 `materialize_value_slot` (内部走 `gen_aggregate_assign_to`
// 的整块物化, 已含 Deref/Index/Member 源分支), 再按两半装载 rax/rdx。宽度信息一直存于
// `Load{ty: 聚合}` IR / `Expr::Deref{ty}` 里, 只是旧返回端未据此物化。
//
// **精确边界 (勿夸大)**: 本夹具观察点都是 12 字节 (ret_sz∈(8,16], Integer-class 两半) 的
// 聚合按值返回; ret_sz>16 走 Memory 类 sret 分支 (另一路, 未经此 catch-all)、8 字节及以下
// 走单寄存器, 均不在本站覆盖内。尺寸 ∉{1,2,4,8,16} 的后端奇尺寸越界类独立根因见 §0.3 D136。
//
// 观察点 (全部与 g++ -std=c++17 逐值一致):
//  - d135_1: `return <const P&形参>` —— 经典 m6 静默错值 (旧 x.c 全错)。
//  - d135_2: `return <具名局部>` (Ident 锚点, 修法前即正确, 须保持)。
//  - d135_3: `return *p` (Deref 聚合 lvalue)。
//  - d135_4: `return w.m` (Member 聚合 lvalue)。
//  - d135_5: `return arr[i]` (Index 聚合 lvalue)。
//  - d135_6: `return (P) gobj` —— no-op `Cast` 包具名全局。f9 复审揪出返回端的
//    **剥壳口径不统一**: Ident 臂与初始化物化臂都不剥壳, 同型包装就绕过正确臂
//    直落 catch-all (实测与 `return (struct P)(struct P){..}` / `return ({..})` /
//    `return *d = s;` 同病: 只认 VaArg 的「rax 是地址还是数据」判定把缓冲地址当
//    数据交付 = 静默错值)。返工后整条分发链统一按 `skip_noop_casts` 后形态分类,
//    且该判定改问单一真源 `rvalue_is_buffer_addr`。
//  - d135_7: `return (P) *p` —— no-op `Cast` 包 Deref, 判据与剥壳同源的正向断言。
//
// **不在本站 charter 内（f9 复审实测坐定、已另登记）**：`return {1,2,3};` 与
// `return (P){7,8,9};`（C++ 花括号/复合字面量返值的目标槽未初始化 → SIGSEGV/垃圾）、
// `return *d = s;`（C++ 聚合赋值作为表达式的结果值被发成 `mov $0x0,%rax`）、
// `return mkw().m`（成员基址是寄存器返回临时量/xvalue → `gen_lvalue_addr` 失手后
// 通用回退把地址当数据）—— 三族根因分别在下层（C++ 物化/赋值结果/临时量生命周期），
// 均先于 D135、且 kill-switch 反证本站未改变它们的错值形状。
#include <cstdio>
using std::printf;

struct P { int a; int b; int c; }; // 12 字节 → Integer-class 两半返回

P copy_ref (const P &o) { return o; }
P copy_local () { P p; p.a = 1; p.b = 2; p.c = 3; return p; }
P copy_deref (const P *p) { return *p; }

struct Wrap { P m; long pad; };
P copy_member (const Wrap &w) { return w.m; }

P copy_index (P *arr, int i) { return arr[i]; }

P gobj;
P cast_ident () { return (P) gobj; }
P cast_deref (const P *p) { return (P) *p; }

int main() {
    P s; s.a = 30; s.b = 5; s.c = 2;
    P x1 = copy_ref (s);
    printf("d135_1=%d %d %d\n", x1.a, x1.b, x1.c);

    P x2 = copy_local ();
    printf("d135_2=%d %d %d\n", x2.a, x2.b, x2.c);

    P x3 = copy_deref (&s);
    printf("d135_3=%d %d %d\n", x3.a, x3.b, x3.c);

    Wrap w; w.m.a = 40; w.m.b = 6; w.m.c = 7; w.pad = 0;
    P x4 = copy_member (w);
    printf("d135_4=%d %d %d\n", x4.a, x4.b, x4.c);

    P carr[2]; carr[0].a = 50; carr[0].b = 8; carr[0].c = 9; carr[1].a = 0; carr[1].b = 0; carr[1].c = 0;
    P x5 = copy_index (carr, 0);
    printf("d135_5=%d %d %d\n", x5.a, x5.b, x5.c);

    gobj.a = 60; gobj.b = 11; gobj.c = 12;
    P x6 = cast_ident ();
    printf("d135_6=%d %d %d\n", x6.a, x6.b, x6.c);

    P x7 = cast_deref (&s);
    printf("d135_7=%d %d %d\n", x7.a, x7.b, x7.c);
    return 0;
}
