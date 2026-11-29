// D509 夹具（g++ 逐值）—— [expr.static.cast]/12: `static_cast<T2>(e)` 的判据是
// 「`T2 t(e);` 是否合式」，而**语义与 `T2(e)` 同一件事**。于是目的是一枚**类对象**时它
// 与 `D499` 那一臂（`(T)x` / `T(x)`）共用同一座出口，绝不是一次位转。
//
// 修前 `Sema` 的 `StaticCast` 臂不分目标种类照发 `Cast{kind: Static}`，**临时量根本没造**，
// 于是 `printf` 出来的是实参自己的位（全部两侧 rc=0 = 🔴）：
//   `tag_c t = static_cast<tag_c> (a);`  dcc `7` / g++ `8`
//   `static_cast<big> (30L).w`           dcc `30` / g++ `60`（构造重载选择整个没问）
//   `static_cast<big> (a).w`             dcc `7`  / g++ `107`
//
// 本件钉住**同一枚转换的三种书写必须同值**（A/B/C 写 `static_cast`、D 写 C 风格 `(T)`、
// E 写函数式 `T (x)` —— `D499` 接通后两形，本站接上第三形），外加**不许动**的三格：
// F 派生→基类的切片拷贝、G 源端的 conversion function（目的**不是**类对象，仍走原路）、
// H `static_cast<int&>` 引用目的（造临时量就是错的）。
//
// 本件**不放**「实参根本不可行」那一形（`static_cast<no_c> (s)` 本站过收且目的留着栈垃圾）：
// 那一格与 `D509` 同轴但不同判据（可行性圈），已按实测点名另立 **`D510`**，混进来会把
// 「临时量造不出来」写成「临时量造错」。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 8            `tag_c t = static_cast<tag_c> (a);` 然后 `t.v` —— 临时量按构造初始化
//   B 8            `static_cast<tag_c> (a).v` —— 同一枚临时量直接取成员
//   C 8            `take (static_cast<tag_c> (a))` —— 交给 `const tag_c &` 形参
//   D 8            `((tag_c) a).v` —— C 风格那一形（`D499` 已接通，本站不许它反过来变红）
//   E 8            `tag_c (a).v` —— 函数式那一形（本来就对）
//   F 60           `static_cast<big> (30L).w` —— `big (long)` 被选中，值 `30 * 2`
//   G 107          `static_cast<big> (a).w` —— 同一枚类里 `big (int)` 那一支，值 `7 + 100`
//   H 7            `static_cast<base> (dv).b` —— 派生→基类切片拷贝，临时量的 `b` 来自基类子对象
//   I 1005         `static_cast<int> (cv)` —— 源端 conversion function（目的不是类对象，走原路）
//   J 4 4          `int &rl = static_cast<int&> (loc); rl = 4;` —— 引用目的不许造临时量
//   K 15           `(int) a + static_cast<tag_c> (a).v` —— 结果直接进算式
//   L 15           `X x = static_cast<X> (5); x.v` —— 构造是 **explicit** 的：
//                  [expr.static.cast]/12 问的是「`X x (e);` 合式吗」= 直接初始化，
//                  [dcl.init]/16 让 explicit 在直接初始化里合式，所以三形（L/M/N）都得收
//   M 15           `((X) 5).v` —— 同一枚 explicit 构造，C 风格那一形
//   N 15           `X (5).v` —— 同一枚 explicit 构造，函数式那一形
#include <cstdio>

struct tag_c {
  int v;
  tag_c (int x) : v (x + 1) { }
};

struct big {
  long w;
  big (long x) : w (x * 2) { }
  big (int x) : w (x + 100) { }
};

struct base {
  int b;
  base (int x) : b (x) { }
};

struct der : base {
  int d;
  der () : base (7), d (9) { }
};

struct X {
  int v;
  explicit X (int x) : v (x * 3) { }
};

struct cvt {
  int c;
  cvt (int x) : c (x) { }
  operator int () const { return c + 1000; }
};

int take (const tag_c &t) { return t.v; }

int main () {
  int a = 7;
  tag_c t = static_cast<tag_c> (a);
  printf ("A %d\n", t.v);
  printf ("B %d\n", static_cast<tag_c> (a).v);
  printf ("C %d\n", take (static_cast<tag_c> (a)));
  printf ("D %d\n", ((tag_c) a).v);
  printf ("E %d\n", tag_c (a).v);
  printf ("F %d\n", static_cast<big> (30L).w);
  printf ("G %d\n", static_cast<big> (a).w);
  der dv;
  printf ("H %d\n", static_cast<base> (dv).b);
  cvt cv (5);
  printf ("I %d\n", static_cast<int> (cv));
  int loc = 3;
  int &rl = static_cast<int&> (loc);
  rl = 4;
  printf ("J %d %d\n", loc, rl);
  printf ("K %d\n", (int) a + static_cast<tag_c> (a).v);
  X x = static_cast<X> (5);
  printf ("L %d\n", x.v);
  printf ("M %d\n", ((X) 5).v);
  printf ("N %d\n", X (5).v);
  return 0;
}
