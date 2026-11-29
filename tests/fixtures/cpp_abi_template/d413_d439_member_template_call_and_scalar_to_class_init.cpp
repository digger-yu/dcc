// D413 ① / D439 交叉夹具（g++ 逐值）—— 方法形成员模板的调用，与带 catch-all 转换构造
// 模板的类做**标量→类直接初始化**。
//
// 台账 `D413` 把「方法形成员模板的调用 `struct S { template <typename T> int f(T); }; s.f(4)`」
// 写成仍欠的形状（`member 'f' not found`），`D439` 把 `S a (4);` 写成「多拷一次 ⇒ 读 107」。
// 本站按实测复跑：两形都与 g++ 同值（`5 10` 与 `7 8`），所以这一格从「仍欠」改成「已闭合」，
// 而闭合的判据要有牙 —— 本夹具就是牙。
//
// 五格各钉一件事：
//   1 `s.f (4)`            类内定义的成员模板被**调用**（当年报 `member 'f' not found` 的那一形）
//   2 `m.g (d)`            成员模板的实参是**类**，体里走成员访问（`D413` ② 那条排除不再承重）
//   3 `o.h<double> (3)`    显式模板实参那一支
//   4 `S a (4)` / `T b (5)` `D439` 那一问：标量→类的直接初始化调的就是转换构造**本身**，
//                            中间没有临时量可拷（修前读 107 / 108，g++ 读 7 / 8）
//   5 `S c (a)`            反向半边：同类的左值仍须走拷贝构造（+100），不能被 catch-all
//                            模板构造抢走 —— 少了这一格，「凡右值都往模板构造塞」的变异照常绿
//
// 观察值 (g++ 15 -std=c++14 -O0 实测，与本文件输出逐字节一致；-std=c++17 同值；dcc 同值):
//   method 5 10 31       1/2/3 三格（`h<double> (3)` = 3*10+1）
//   scalar 7 8           4 的两枚（成员模板构造 + 非模板的 `const long &` 形参）
//   copyback 107         5 的那一枚同类左值
#include <cstdio>

struct S {
  long v;
  S (): v (0) {}
  S (const S &o): v (o.v + 100) {}
  template <typename T> S (const T &x): v ((long) x + 3) {}
};

struct T {
  long v;
  T (): v (0) {}
  T (const T &o): v (o.v + 100) {}
  T (const long &x): v (x + 3) {}
};

struct D {
  long v;
  D (long x): v (x) {}
};

struct M {
  template <typename T> int f (T x) { return (int) x + 1; }
  template <typename T> int g (T x) { return (int) x.v + 1; }
  template <typename T> int h (T x) { return (int) x * 10 + 1; }
};

int main () {
  M m;
  S s413;
  D d (9);
  printf ("method %d %d %d\n", m.f (4), m.g (d), m.h<double> (3));
  S a (4);
  T b (5);
  printf ("scalar %ld %ld\n", a.v, b.v);
  S c (a);
  printf ("copyback %ld\n", c.v);
  return 0;
}
