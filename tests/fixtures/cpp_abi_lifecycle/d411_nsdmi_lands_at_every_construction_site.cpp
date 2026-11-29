// D411 [class.mem]/11 + [class.base.init]/8 + [dcl.init.aggr]/7: 类内默认初始化式
// （NSDMI）必须在**每一个构造点**落地，而不是只在有用户构造体的那一圈。
//
// 修前这条特征整条不落地：parser 早就把 `= 7` / `{3}` 存进了 AST（`parser.rs` 里那句
// 「现在**存进 AST**而不是只消费掉」+ `D329` 的 brace 形），而 sema 的 `MemberVar` 臂只在
// `is_static` 那一支用它做常量折叠 —— 非静态那一支整个丢掉。于是同一形坏成三样：
//   * `ND a;`（块作用域）读栈垃圾（实测 `A 319951120`）；
//   * `ND arr[2]` / `UsesND c;`（用户默认构造，没写 mem-init）读出 **0**，比垃圾更难发现；
//   * 只有 `new ND()` 与命名作用域 `ND g;` 侥幸正确（那两圈恰好调用了合成出来的构造）。
// 落地按**一条判据、四个消费点**：`field_nsdm` 那一份表；`build_ctor_initializers`（构造体
// 的成员圈，显式 mem-init 优先）、`place_aggregate_members`（聚合逐槽圈，子句表用完之后）、
// `default_init_place`（值初始化「先零后构造」的构造半边对聚合就是逐槽）、以及
// `class_needs_construction`（[class.default.ctor]/2: 有 NSDMI ⇒ 隐式默认构造不是 trivial，
// 于是那枚构造体必须存在）。判据不新造第二套：三圈都只问「这条成员的初始化器是什么」。
//
// 反向件（防修法过宽）：`D` 格 —— 显式 mem-init `: o(1)` 必须**盖过** NSDMI 的 7；
// `H` 格 —— 带 NSDMI 的类仍是聚合（C++14 起 [dcl.init.aggr]/1 允许 NSDMI），所以
// `ND agn = { 4 }` 的显式子句仍然优先，而 `K` 格要求 `static const` 成员的类内初值
// 仍走 `D196` 那条常量折叠通道（本站不许把它挪成构造期初始化）。
#include <cstdio>

struct ND { int x = 7; };                 // 标量 `=` 形
struct NDB { int y{3}; };                 // brace 形（D329 折成同一个 CppExpr）
struct UsesND { ND n; UsesND() {} };      // 用户默认构造、没写 mem-init ⇒ NSDMI 负责
struct W { int v; W(int x) : v(x) {} };
struct WithClass { W w = W(5); int k = 9; };   // 类类型成员的 NSDMI
struct OVR { int x = 7; OVR(int v) : x(v) {} };
struct UsesOVR { OVR o; UsesOVR() : o(1) {} };  // 反向件: 显式 mem-init 优先
struct Base { int bx = 2; };
struct Der : Base { int dy = 3; };        // 基类自己带 NSDMI
int five() { return 5; }
struct CallForm { int v = five(); };      // 调用形 NSDMI（不是常量折叠能给的）
struct ConstMem { const int c = 11; };    // const 成员
struct ValueInitNsdmi { ND n; ValueInitNsdmi() : n() {} };  // M4 格的牙齿: 值初始化的构造半边
struct StaticKeep { static const int sc = 7; int m = 1; };  // 反向件: 静态成员仍走常量轴

int main() {
    // 栈涂污：NSDMI 没落地时读数会露出垃圾而不是侥幸的 0/7。
    int poison[64];
    for (int i = 0; i < 64; ++i) poison[i] = 0x5a5a5a5a;
    ND a;                  printf("A %d\n", a.x);          fflush(stdout);
    NDB b;                 printf("B %d\n", b.y);          fflush(stdout);
    UsesND c;              printf("C %d\n", c.n.x);        fflush(stdout);
    UsesOVR d;             printf("D %d\n", d.o.x);        fflush(stdout);
    ND* p = new ND();      printf("E %d\n", p->x);         fflush(stdout);
    ND arr[2];             printf("F %d %d\n", arr[0].x, arr[1].x); fflush(stdout);
    WithClass wc;          printf("G %d %d\n", wc.w.v, wc.k); fflush(stdout);
    ND agn = { 4 };        printf("H %d\n", agn.x);        fflush(stdout);
    Der dd;                printf("I %d %d\n", dd.bx, dd.dy); fflush(stdout);
    CallForm cf;           printf("J %d\n", cf.v);         fflush(stdout);
    ConstMem cm;           printf("K %d\n", cm.c);         fflush(stdout);
    StaticKeep sk;         printf("L %d %d\n", sk.sc, sk.m); fflush(stdout);
    ValueInitNsdmi vi;     printf("M %d\n", vi.n.x);       fflush(stdout);
    delete p;
    return 0;
}
