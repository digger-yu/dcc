// D378: 命名作用域类对象的**动态初始化函数必须看初始化式**来选构造函数。
//
// 修前 `register_global_dynamic_init` 写死「零参 = 默认构造」并且 `args: Vec::new()`，
// 于是同一个符号名 `__dcc_global_init_<obj>` 里发的那一条构造调用与初值毫无关系：
//  * `T gt = 7;`（`T` 既有 `T()` 又有 `T(int)`）→ g++ 70 / dcc **1**  ← 静默错值（红线）
//  * `W gw = 7;`（只有 `W(int)`）→ 发的是**无参数后缀**的 `W_ctor_complete`
//    （定义侧是 `W_ctor_complete_i`）→ 编译 rc=0 而**链接期 undefined reference**
// 两形都是「初值被丢弃」，只是第二形丢在链接期。本站把选定与调用都交回 `D372`
// 那张表（`select_converting_ctor` + `ctor_link_name` 的 `ctor` 半边），不留第二条命名路径。
//
// `CALLS` 那一列是这一条轴的**直接证据**：只比值的单向绿会把「静态初始化恰好写对了」
// 读成通过 —— 而 `aggr` 那一格（聚合体的静态初始化，g++ 也在数据段里解决，不调任何构造）
// 正是用来钉住「本站没有把静态初始化的那一族一起拖进运行期构造」的。
//
// 口径边界（不属本条轴，混进来会让门禁红在无关轴上）：
//  * `W gw(7);` 这种**带实参的直接初始化**在命名作用域仍被当类型名解析 → `D132`；
//  * `W2 gb{5};`（花括号一个初始化子）走聚合/列表那一族 → `D377`，本站入口显式不认领；
//  * `W3 dst = src;`（类→类）是拷贝构造那条轴 → `D137`/`D124`；
//  * 块作用域 `static S s = 6;` 走 `D323` 那条 guard 链，本站不动（读数另登）。
#include <cstdio>

static int g_calls = 0;

// 1. 同时有默认构造与转换构造：初值必须把后者选出来
class Both {
 public:
  int v;
  Both() {
    g_calls += 1;
    v = 1;
  }
  Both(int x) {
    g_calls += 1;
    v = x * 10;
  }
};

// 2. 只有转换构造：修前这条在链接期死（发的是无后缀的 `Only_ctor_complete`）
class Only {
 public:
  int v;
  Only(int x) {
    g_calls += 1;
    v = x * 3;
  }
};

// 3. 只有默认构造：这一形本来就是对的，留作回归件
class Def {
 public:
  int v;
  Def() {
    g_calls += 1;
    v = 9;
  }
};

// 4. 带实参的构造（long 与 int 两枚候选）：证明选定用的是**实参类型**而不是「第一枚」
class Rank {
 public:
  int v;
  Rank(long x) {
    g_calls += 1;
    v = (int)(x * 100);
  }
  Rank(int x) {
    g_calls += 1;
    v = x;
  }
};

// 5. 聚合体：静态初始化那一族不许被本站拖进运行期构造
struct Aggr {
  int a;
  int b;
};

Both gt = 7;
Only gw = 7;
Def dx;
Rank rk = 4;
Aggr ag = {4, 5};

// 6. 内联命名空间里的对象也走同一条链（与 D160 那条同路登记的形状对照）
namespace inner {
Only nested = 9;
}  // namespace inner

int main() {
  // 计数器在 `main` 之前就被 `.init_array` 里的构造调用加过 —— 这一列直接钉
  // 「运行期真的构造了」, 与 `CALLS 0` 的旧形态(初值被静态折叠吃掉)可分辨。
  printf("A %d\n", gt.v);        // 70
  printf("B %d\n", gw.v);        // 21
  printf("C %d\n", dx.v);        // 9
  printf("D %d\n", rk.v);        // 4   ← 选 Rank(int) 而不是声明序在前的 Rank(long)
  printf("E %d %d\n", ag.a, ag.b);  // 4 5 ← 聚合体：不调任何构造
  printf("F %d\n", inner::nested.v);  // 27
  printf("CALLS %d\n", g_calls);
  return 0;
}
