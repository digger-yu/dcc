// D491 夹具（g++ 逐值）—— 纯数据聚合 / 数组的**列表初值叶子转换**在写端不进 sema：
// 块作用域走 `lower_ir::emit_agg_place`，命名作用域走 `native::cpp_static_initializer`，
// 两处都只按槽表写字节、不问「这个叶子能不能落到这个目的类型」。D478 的判据只有一份
// （`scalar_conversion_rejection`），D491 让声明圈沿**已展开的 HIR 列表只问不改写**地补问，
// 于是合法形必须继续放行、且写下去的值必须对。本件把这两件事一起钉在运行期：
//
//   A 1 1       块作用域聚合叶 `int *` → `const int *`（[conv.qual]/4 加 const 是恒等）
//   B 2 1       同上，`nullptr` 叶落在 `const int *` 成员
//   C 7 3       嵌套聚合 `Wrap{Node{int, const int*}, int}` 三层叶各自落槽
//   D 1 5       命名作用域聚合：`nullptr` 成员的数据段表示是零（修前「不可链接期表示」）
//   E 0 41      命名作用域 `1 ? &box : 0` ⇒ 取用支 `&box`（D490 同一条取用规则）
//   F 1 1       命名作用域 `0 ? &box : 0` ⇒ 取用支 `0`（聚合成员里的同一形）
//   G 1         命名作用域 `int *gq = nullptr;` 的数据段表示（D487/D491 补的节点）
//   H 7 41 9    嵌套数据段聚合的每个叶
//   I 3 4 0     局部数组列表初值：显式叶 + 隐式零叶
//   J 8 41      局部聚合叶：`&box` → `const int *`，`int` 叶直落
//
// 牙取在**读回的值**：这些形在修前要么被写端静默写错（指针叶按 int 宽度写），要么在
// 命名作用域被响亮拒绝。只判「编得过」会整条放过数据段里的零值。
//
// 本件**不放**被 D491 判据拒绝的形（`A a = { p }` 里 `char*` → `int` 等）：它们是
// `cpp_lang.rs` 里 D478 矩阵的 `bad` 格，混进来只会让「该拒的」与「该放的」写成同一条。

#include <cstdio>

struct Node { int v; const int *p; };
struct Wrap { Node n; int tail; };
struct A { char *p; int n; };
struct B { int *q; };

int box = 41;
int *gp_null = nullptr;
int *g_tern_taken = 1 ? &box : 0;
int *g_tern_zero = 0 ? &box : 0;
A ga = { nullptr, 5 };
B gb = { 1 ? 0 : &box };
Wrap gw = { { 7, &box }, 9 };

int main () {
    int local = 3;
    Node arr[2] = { { 1, &local }, { 2, nullptr } };
    Wrap lw = { { local + 4, &local }, 6 };
    int x[3] = { local, local + 1 };
    Node n = { 8, &box };
    printf ("A %d %d\n", arr[0].v, arr[0].p == &local);
    printf ("B %d %d\n", arr[1].v, arr[1].p == 0);
    printf ("C %d %d\n", lw.n.v, *lw.n.p);
    printf ("D %d %d\n", ga.p == 0, ga.n);
    printf ("E %d %d\n", g_tern_taken == 0, *g_tern_taken);
    printf ("F %d %d\n", g_tern_zero == 0, gb.q == 0);
    printf ("G %d\n", gp_null == 0);
    printf ("H %d %d %d\n", gw.n.v, *gw.n.p, gw.tail);
    printf ("I %d %d %d\n", x[0], x[1], x[2]);
    printf ("J %d %d\n", n.v, *n.p);
    return 0;
}
