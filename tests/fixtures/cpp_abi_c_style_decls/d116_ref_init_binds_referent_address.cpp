// D116 交叉夹具（g++ 逐值）—— **引用变量的初始化式是引用**时，新引用必须绑到源
// 引用持有的那个**地址** ([dcl.init.ref]/5: 引用不是对象，是别名)，任何情况下都不许
// 掉进**值语境**（值语境要的是 prvalue 本体，那一次间接读放在初始化里就是「把所指
// 对象的值当成要绑的地址」）。
//
// 这一支原来只覆盖到**具名**源（`named_ref_slot_addr`），**非具名**源（返回引用的
// 调用）无差别落回 `lower_value`。实测（`.work_tmp/d116/f3_after_fix.log`）：
//   • 标量所指：`int &r = get ();` 早已被那张表判成 `NeedsReferentLoad` 并补一次
//     Load → `r` 绑到「`gx` 的值 5」，随后 `r = 7;` 就是对地址 5 写 7 → **SIGSEGV**
//     （先于本站的既有缺陷，见 x12）；
//   • 聚合所指：D116 的值语境臂一扩，`P &r = iden (p);` 从「恰好绑对」放大成载入
//     整个对象 → **SIGSEGV**（本站首版自己的牙，见 f7）。
// 两条都是**同一个**真相缺失，所以按同一真源收口：非具名源也取地址（`lower_expr`
// 给出的那个地址形表示，判据仍来自 D79/D116 共用的 `deref_base_form`）。
//
// 观察方式刻意用「经别名写、从源头读回」而不是只 printf 引用自己的字段 —— 绑错时
// 前者要么段错误要么源头不动，静默错值无处藏身。
//
// 刻意**不**放进本夹具（各自独立根因，见 §0.3）：命名空间作用域 / 函数局部 `static`
// 引用变量的物化（§0.3 D83 既有 latent 缺陷，仍是干净拒绝）、聚合整体赋值（D125）、
// 大于 8 字节的聚合值按值返回（D126）、`P q(p);` 括号形式拷贝构造（D124）。
#include <cstdio>
using std::printf;

struct P {
    int a;
    int b;
};

P gobj = {11, 12};
int gx = 5;

// 返回引用的调用（非具名源的提供者）
P& alias_obj() {
    return gobj;
}
int& alias_int() {
    return gx;
}

// (1) 标量所指 + 非具名源（D116 收口的 x12 形状）：绑**地址**后才能经别名改写 gx。
int scalar_from_call() {
    int& r = alias_int();
    r = 7;
    printf("s1 %d %d\n", gx, r);  // 7 7
    return gx;
}

// (2) 聚合所指 + 非具名源（f7 形状）：读字段 + 经别名写回源头。
int agg_from_call() {
    P& r = alias_obj();
    printf("s2 %d %d\n", r.a, r.b);  // 11 12
    r.a = 99;                        // 经别名写
    printf("s2b %d %d\n", gobj.a, r.a);  // 99 99 —— 同一个对象
    gobj.a = 11;                     // 复原, 保持后续观察确定
    return 0;
}

// (3) 具名源对照（§0.3 D82 已锁的那一支, 本站零改动）：链式绑定末端写、源头读。
int named_chain() {
    P base;
    base.a = 1;
    base.b = 2;
    P& mid = base;
    P& last = mid;  // 具名源
    last.a = 42;
    printf("s3 %d %d | %d\n", base.a, mid.a, last.b);  // 42 42 | 2
    return 0;
}

// (4) 混合链：非具名源 → 具名源 → 非具名源，三段必须别名同一个对象。
int mixed_chain() {
    P& a = alias_obj();
    P& b = a;
    P& c = alias_obj();
    printf("s4 %d %d %d\n", a.b, b.b, c.b);  // 12 12 12
    c.b = 77;
    printf("s4b %d %d %d\n", gobj.b, a.b, b.b);  // 77 77 77
    gobj.b = 12;  // 复原
    return 0;
}

// (5) 对照：**非引用**对象用引用调用作初值 → 那才是值语境, 必须补一次整体载入
//     （与 (1)(2) 方向相反, 两支放在同一夹具里才能钉住「初始化按被初始化对象的类型
//     分派」这件事没被写反）。
int value_init_control() {
    P v = alias_obj();
    int s = alias_int();
    printf("s5 %d %d %d\n", v.a, v.b, s);  // 11 12 7 —— s 读的是 (1) 已被改成 7 的 gx
    v.a = 500;                             // 改副本不得动源头
    printf("s5b %d %d\n", v.a, gobj.a);    // 500 11
    return 0;
}

// (6) 对照：引用形参绑定调用结果后传给按值形参（两臂串联）。
int sum_by_value(P v) {
    return v.a + v.b;
}
int ref_param_then_byvalue() {
    const P& r = alias_obj();
    printf("s6 %d\n", sum_by_value(r));  // 11+12 = 23
    return 0;
}

int main() {
    scalar_from_call();
    agg_from_call();
    named_chain();
    mixed_chain();
    value_init_control();
    ref_param_then_byvalue();
    printf("s7 %d %d\n", gobj.a, gx);  // 11 7 —— 全部观察跑完后的终态
    return 0;
}
