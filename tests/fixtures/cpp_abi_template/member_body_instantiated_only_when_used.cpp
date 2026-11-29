// D303 交叉夹具（g++ 逐值）—— 隐式实例化一个类模板特化只实例化其成员的**声明**；
// 成员函数的**定义**要到被使用的那一刻才实例化 ([temp.inst]/8)，而对这组实参从未被
// 使用的成员体完全可以对它**不合法**，程序依然合法（[temp.res]/8 的 no-diagnostic）。
//
// 这是真源 14 只 generator TU 的墙本体。`gcc/poly-int.h:677-683` 的
//   template<unsigned N, typename C>
//   poly_int<N, unsigned HOST_WIDE_INT> poly_int<N, C>::force_uhwi () const
//   { … r.coeffs[i] = this->coeffs[i].to_uhwi (); … }
// 对 `C = HOST_WIDE_INT`（即每个 `gen*.c` 都会实例化到的 `poly_int64`）说的是
// `long.to_uhwi ()` —— g++ 从不为它生成这个体，因为没人调用；dcc 原先在第三遍
// **无条件**构建整池延后成员体，于是 14 只 TU 全撞在
// `member access on non-class type` 上。
//
// 四条臂各测一条判据，缺任何一条都会以不同的方式失败：
//   scaled=30      `set`/`scaled` 被 main 直接调用 ⇒ 必须建体（不建就是链接期谜案）
//   helper 的值     `helper` **只**被另一个延后体 `scaled` 调用 ⇒ 只能靠 drain 的
//                  不动点迭代建出来（单遍扫池子会漏：扫到它时引用还不存在）
//   live=1         用户写的 ctor 体：构造由对象生命周期驱动，HIR 里只有 ClassId
//                  没有符号引用 ⇒ 一律构建
//   live_after=0   同上，析构体
//   q_scaled=110   同一实例的第二个对象，确认「按需」不是「只建第一个」
//
// `never_called` / `never_called_too` 的体里 `cell` 没有 `to_uhwi` —— 它们被声明、
// 被登记成成员符号（类必须完整、重载查找要看得见它们），但**绝不被构建**。
// 反护栏在 `native.rs` 的 `d303_*` 单测里：给这两个成员各加一句调用，同一个体就必须
// 立刻被构建并且**如实报错**（`member access on non-class type: 对象是 …, 要求成员
// 'to_uhwi'`），证明「跳过」来自「未使用」而不是「这个成员被忽略了」。
//
// 刻意**不**覆盖的形（另站）：`cell` 的析构是**写出来的** `~cell() {}`。若把它留成
// 隐式（平凡可析构），dcc 会为包围类的析构体发出 `cell_dtor_base` 的调用却从不发射
// 它的定义 —— 那是另一条独立缺陷（任务 #79 / D304，链接期 `undefined reference`，
// 与成员体的实例化时机无关：无模板参与也能复现，`/tmp/d303/l1.cpp`）。把两件事混在
// 一个夹具里，只会把那条缺陷的错误固化成这里的期望。
struct cell {
  int v;
  cell() : v(0) {}
  ~cell() {}
};

int live_count;  // guarded 的 ctor/dtor 体改它 ⇒ 「隐式使用的那两类体」照旧构建

template <unsigned N, typename C>
class poly {
 public:
  C coeffs[N];
  void set(unsigned i, int x) { coeffs[i].v = x; }
  int helper() const { return coeffs[0].v + coeffs[1].v; }
  int scaled() const { return this->helper() * 10; }
  int never_called() const { return this->coeffs[0].to_uhwi (); }
};

template <typename C>
class guarded {
 public:
  C v;
  guarded() { ++live_count; }
  ~guarded() { --live_count; }
  int never_called_too() const { return this->v.to_uhwi (); }
};

#include <cstdio>
using std::printf;

int main() {
  poly<2, cell> p;
  p.set(0, 1);
  p.set(1, 2);
  printf("scaled=%d\n", p.scaled());
  {
    guarded<cell> g;
    printf("live=%d\n", live_count);
  }
  printf("live_after=%d\n", live_count);
  poly<2, cell> q;
  q.set(0, 5);
  q.set(1, 6);
  printf("q_scaled=%d\n", q.scaled());
  return 0;
}
