// D633 交叉夹具（g++ 逐值）—— 异常展开时，自动数组的**已构造元素**必须逐枚逆序销毁。
//
// `D632` 让自动数组在**正常出口**逐元素逆序销毁（sema 的 `build_slot_dtor_stmts` 把每个
// 元素物化成一条 `Destroy`）。但 zero-cost EH 那一侧的清理集合是**按符号**记账的：
// `eh_collect_dtor_stmts` 只把「整枚对象」登记成一个清理单元，而数组的析构语句是
// 「`AddressOf (Index (Local, i))`」形 —— 认不出基符号，于是**一枚元素都不在清理链上**：
// 展开穿过本帧时一条析构都不跑（修前实测：`c1 c2 c3 caught7`，g++ `c1 c2 c3 d3 d2 d1 caught7`），
// 静默漏析构，比错值更难发现（资源/计数只在异常路径上错）。
//
// 判据落法（一处认形、一处归属）：
//  • `eh_place_site_of` 把 `place` 归到**清理单元**：`Local` ⇒ 整枚对象 (`Whole`)，
//    常量下标链 (`AddressOf (Index (…Local…, i)…, j)`) ⇒ 数组的一枚元素 (`Element{path}`)。
//    sema 的构造语句与析构语句两侧都经它归属，不另认形状；
//  • 激活点按**元素**排在各自那条 `Construct` 之后（不是 `Decl` 之后）：第 i 枚构造
//    抛出时只有 0..i-1 在清理链上 —— 这正是 g++ 的 `r1 r2 rd1`；
//  • `Decl` 兜底只激活 `Whole`：数组单元全是按元素登记的，兜底里猜一枚替代就会毁掉
//    还没构造的元素（编译器红线），宁可一枚不激活。
//
// 反向件（不许发过头）：
//  • 标量那一块 `Q q (4)` 仍是单条清理（`Whole`），不得因为本站按元素记账而丢；
//  • 嵌套 try 里内层 handler 不匹配时，元素清理仍要在**外层** handler 之前跑完；
//  • `D632` 的正常出口 12 行夹具逐字不动（本站只改异常路径的登记粒度）。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值)：
//   c1 c2 c3 d3 d2 d1 caught7 |   全构造后抛出：逆序毁三枚再进 handler
//   c4 d4 caught7 |               **反向件**：标量对象仍是单条清理
//   r1 r2 rd1 caught9 |           `R (2)` 构造中途抛出：只毁第 0 枚 (第 1 枚未构造)
//   c1 c2 c3 c4 d4 d3 d2 d1 caught7 |  多维数组一路脱到底，仍按构造逆序
//   c1 c2 c5 d5 d2 d1 caught7 |   数组 + 后构造的标量：后者先毁，再逆序毁元素
//   c1 c2 d2 d1 caught7 |         内层 handler 不匹配：元素清理由外层 handler 接住

#include <cstdio>

struct Q {
  int v;
  Q (int x): v (x) { printf ("c%d ", v); }
  ~Q () { printf ("d%d ", v); }
};

struct R {
  int v;
  R (int x): v (x) { printf ("r%d ", v); if (v == 2) throw 9; }
  ~R () { printf ("rd%d ", v); }
};

static void bolt (int) { throw 7; }

int main () {
  try {
    Q a[3] = { Q (1), Q (2), Q (3) };
    bolt (0);
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");

  try {
    Q q (4);
    bolt (0);
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");

  try {
    R b[3] = { R (1), R (2), R (3) };
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");

  try {
    Q m[2][2] = { { Q (1), Q (2) }, { Q (3), Q (4) } };
    bolt (0);
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");

  try {
    Q a[2] = { Q (1), Q (2) };
    Q s (5);
    (void) a;
    bolt (0);
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");

  try {
    try {
      Q a[2] = { Q (1), Q (2) };
      bolt (0);
    } catch (double) {
      printf ("wrong ");
    }
  } catch (int e) {
    printf ("caught%d ", e);
  }
  printf ("|\n");
  return 0;
}
