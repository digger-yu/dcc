// D375: 非类实参交进**引用**目标 (`const W &` / `W &&`) 时，[dcl.init.ref]/5 的两步都要活:
// 先用转换构造函数物化一枚临时量，再把引用绑到**那枚临时量**。
//
// 修前这一条轴只剩半步：`convert_source_to_class_target` 的入口把引用目标整族挡在门外
// （「那要先物化临时量……是 `D350` 那条已登记的轴」），于是
//  * 声明侧 `const W &r = 4;` 交回本站自己新造的一句 `address of non-addressable object`（响亮），
//  * 而**调用侧** `f(4)`（形参 `const W &`）由 lower_ir 的右值物化支接住 —— 它按形参所指开一槽，
//    把 `4` 这个**整型值**存进去，被调方再按 `W &` 读那块存储 ⇒ g++ 12 / dcc **4**（静默错值，红线）。
// 构造函数体一律 `v = x * 3`：只有真跳进构造才得 12，读头几字节得 4 —— 值本身是分辨器
// （`D351` 站教训：「恰好读对」的假绿要用形状不同的构造函数体排除）。
//
// 本站同时补了候选选定的一条**排序**档 ([over.ics.rank]/3.2)：用户定义转换序列排在标准转换
// 之后。这一档不是装饰 —— 隐式转换改到「选定之后」插入之前，决议读的是「按第一枚候选改写过的
// 实参类型」，于是 `f(const W &)` 声明在前会把真正精确的 `f(int)` 抢走（实测 5 → 12）。
// D / E 两格把同一对重载按**两种声明序**各建一次，单向的那一形会漏掉另一半。
//
// 口径边界（不属本条轴，混进来会让门禁红在无关轴上）：
//  * 命名作用域上的引用对象（`const W &r = 4;` 在全局）要先有一枚**静态存储**的临时量，
//    那是 `D386` 那一族（实测该形 dcc 静默交 4）；
//  * 默认实参 `int f(const W &w = 7)` 的初始化位在另一条路上（`D387`，实测 SIGSEGV）；
//  * `W &rw = 4;`（非 const 左值引用）与 `explicit` 构造在引用目标的拷贝初始化里都必须**被拒** ——
//    拒形不能进这枚只跑「gcc 收的形」的门禁夹具，逐形硬拒记在集成件里；
//  * 类→引用（`const W &r2 = w;`）不物化、不构造，本站只加 H 那一格把它当反向件钉住。
#include <cstdio>

static int g_calls = 0;

// 1. 单参转换构造：值形状 x*3，只有真构造才读得出 12
class W {
 public:
  int v;
  W(int x) {
    g_calls += 1;
    v = x * 3;
  }
};

// 2. 候选按**实参类型**取舍：long 那一枚声明在前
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

// 3. 委托形参是引用：直接初始化的构造函数实参也要按选中的签名调整
class Delegate {
 public:
  int v;
  Delegate(const W &w) {
    g_calls += 1;
    v = w.v + 1;
  }
};

// 4. 引用成员 + 引用形参：临时量要活过整个函数帧
class Holder {
 public:
  const W &r;
  Holder(const W &x) : r(x) {}
};

// 5. 重载兄弟：精确匹配的那一枚必须赢，两种声明序各一次（同一名字在两个命名空间里
//    各建一份**声明序相反**的重载集 —— 直接按名字调某一枚等于没有决议，两序都得写成
//    同一个名字的两个候选，否则这一档的牙就白丢了）
namespace ref_first {
int f(const W &w) {
  return w.v;
}
int f(int x) {
  return x + 1;
}
}  // namespace ref_first

namespace int_first {
int f(int x) {
  return x + 1;
}
int f(const W &w) {
  return w.v;
}
}  // namespace int_first

// 5b. 排序档的另一半：用户定义转换那一枚要排在**标准转换**那一枚之后
//     ([over.ics.rank]/3.2: 整型→long 是标准转换序列, 整型→`const W &` 是用户定义序列)。
namespace ref_vs_std {
long g(const W &w) {
  return w.v;
}
int g(long x) {
  return 1000 + (int)x;
}
}  // namespace ref_vs_std

namespace std_vs_ref {
int g(long x) {
  return 1000 + (int)x;
}
long g(const W &w) {
  return w.v;
}
}  // namespace std_vs_ref

int by_value(W w) {
  return w.v;
}

int two_refs(const W &a, const W &b) {
  return a.v + b.v;
}

int by_rvalue_ref(const W &&w) {
  return w.v;
}

Rank by_rank(int x) {
  Rank r = x;  // 拷贝初始化到类目标：走 `D372` 那张表，选 Rank(int)
  return r;
}

int main() {
  // ---- 声明侧：const 左值引用 / 右值引用 / 非 const 右值引用 ----
  const W &a = 4;
  printf("A %d\n", a.v);  // 12
  const W &&b = 5;
  printf("B %d\n", b.v);  // 15
  W &&c = 6;
  printf("C %d\n", c.v);  // 18

  // ---- 调用侧：引用形参收非类实参 ----
  printf("D %d\n", ref_first::f(4));      // 5 ← 精确匹配赢，即使引用那一枚声明在前
  printf("E %d\n", int_first::f(4));      // 5
  printf("F %d\n", two_refs(4, 5));       // 27
  printf("G %d\n", by_rvalue_ref(4));     // 12

  // ---- 按值交付（`D372` 的回归件，本条轴不许把它弄坏）----
  printf("H %d\n", by_value(4));  // 12

  // ---- 候选按实参类型而不是声明序 ----
  Delegate d(4);
  printf("I %d\n", d.v);   // 13 ← 委托构造收到的是构造后的 W
  Holder h(4);
  printf("J %d\n", h.r.v);  // 12 ← 引用成员绑到临时量，临时量活得和 holder 一样久

  // ---- 反向件：类左值绑引用**不**许再构造 ----
  W plain(7);
  int before = g_calls;
  const W &k = a;    // a 已经是那枚临时量
  const W &m = plain;
  printf("K %d %d %d\n", k.v, m.v, g_calls - before);  // 12 21 0

  // ---- 排序档的另一半：目标形是引用而候选按 long/int 取舍 ----
  printf("L %d\n", by_rank(4).v);  // 4

  // ---- 用户定义转换不许抢标准转换那一枚 (两种声明序同值) ----
  printf("N %d %d\n", ref_vs_std::g(4), std_vs_ref::g(4));  // 1004 1004

  printf("CALLS %d\n", g_calls);
  return 0;
}
