// D574 ABI 交叉验证: 数组元素上的成员调用 —— `a[i].m ()` 的隐式 `this` 就是**那一格**
// 的地址, 元素 cv 由数组对象承载 ([dcl.array]/1 的元素限定, `D535`/`D536` 同一口径)。
// 修前两处各偏一侧:
//   ① 接收者取址走源码级 `&a[i]` 的指针算术改写 (`a + i`), `object_top_cv` 认不出
//      `Index` 那一格的 cv ⇒ `const C arr[2]; arr[0].g ();` 假收 (g++ 同句
//      `passing 'const C' as 'this' argument discards qualifiers`);
//   ② `expr_is_const_object` 没有下标臂 ⇒ 成对 `g ()` / `g () const` 在 const 数组
//      元素上静默选非 const 支 (实测 dcc `1` / g++ `2`, 红线)。
// 本夹具把三条通道 (下标 / `*数组` / `数组->`) × 三件事 (拒绝文案 / 成对重载取值 /
// 合法改写的运行值) 逐条打印, 与 g++ 的 stdout 逐字节一致才算过。
#include <cstdio>

struct C {
    int v;
    C() : v(9) {}
    int g() { return ++v; }
    int g() const { return v + 100; }
};

int seen = 0;
struct M {
    void hit() { seen = 21; }
};

const C carr[2];
C arr[2];
const M marr[2];

struct Box {
    mutable M m[2];
    void touch() const { m[0].hit(); }
};

int main() {
    // 成对重载: const 数组元素必须选 `g () const`。
    printf("cold=%d warm=%d\n", carr[0].g(), arr[0].g());
    printf("warmAgain=%d\n", arr[1].g());
    // `*数组` / `数组->` 与下标同一格。
    printf("deref=%d arrow=%d\n", (*carr).g(), carr->g());
    // 合法改写: 非 const 数组元素上的非 const 成员真的写回那一格。
    arr[1].g();
    printf("mutated=%d\n", arr[1].v + 100);
    // const 对象 + mutable 数组成员: `mutable` 在符号级没有承载 (`D382` ①), 不拒。
    Box b;
    b.touch();
    printf("mutableSeen=%d\n", seen);
    return 0;
}
