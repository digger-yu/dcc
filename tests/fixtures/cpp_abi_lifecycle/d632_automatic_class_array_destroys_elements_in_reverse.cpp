// D632 交叉夹具（g++ 逐值）—— 元素需要析构的**自动数组**必须在作用域末逐元素逆序销毁。
//
// [basic.stc.auto]/1：自动存储期的对象在离开作用域时按**构造逆序**销毁。数组那一形在 dcc 里
// 整条没有落点：析构名单只由 `class_typed_locals_in_current_scope` 驱动，而那张表当时只收
// `CxxType::Class` 的变量 ⇒ **数组类型**的自动对象根本不进帧，块末一条析构都不发。
//
// 这一格为什么修前看不见：修前 `Q arr[2] = { Q (1), Q (2) };` 的块末读出 `dtors=2`，与 g++
// 一字不差 —— 那两条其实是 `D434` 收尾站刚退掉的**空跑**：它们跑在列表初始化里那两枚已被
// 省略折掉的临时量槽上，读的是**未初始化的栈内存**（当场实测打印
// `d819474192/32765 d-1588913210/32173`）。所以本夹具的每一行都同时读**计数**与
// **析构里看到的字段值** —— 计数同值不构成证据，**字段值**才证明毁的是元素本体。
//
// 判据落法：「要不要毁、按哪一类毁」只在 `Sema::automatic_object_dtor_class` 一处
// （类 = 自己那一类，数组 = 脱到元素那一类，多维一路脱到底；边界未知的数组落 `None` ——
// 没有可展开的元素数，宁可不发也不猜长度）；「怎么展开」只在 `Sema::build_slot_dtor_stmts`
// 一处（类 = 一条，数组 = 按索引**降序**逐元素递归，`AddressOf` 只在叶子补一次）。
//
// 反向件（不许发过头）：`triv` 那一行的元素是平凡可析构结构 ⇒ 一条都不许多。
// `break` 那一行钉提前离开作用域那一支（`D398`/`D402` 立的帧语义：只有已构造的对象才毁，
// 且循环自己那一层的数组按帧边界销毁）—— 本站没有为数组另立一条出口判据，它读的是同一批帧。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。
// `d<v>/<pad>` 里的 `pad = v * 10` 是元素自己的字段，读错一格就会打印出别的数)：
//   1d:0 d3/30 d2/20 d1/10 after1d:3     构造三枚元素时不析构；块末**逆序**毁，每行读到的
//                                       都是那一格自己的 v/pad（修前这一段是空跑在随机栈上）
//   d4/40 d3/30 d2/20 d1/10 after2d:4   `Q m[2][2]`：多维一路脱到底，仍是逆序四枚
//   mix:0 d9/90 d9/90 d8/80 d7/70 afterMix:4
//                                       同一块里「数组 + 标量对象」：后构造的 `u (9)` 先毁，
//                                       再逆序毁三枚元素 ⇒ 数组与标量共用**同一批帧**，没有另立次序
//   d0/0 d1/10 afterBreak:2             循环两圈各毁一枚，`break` 不带出未构造的那一格
//   triv:0 afterTriv:0                  **反向件**：平凡可析构元素的数组一条都不许多
//   d0/0 d0/0 afterDflt:2               默认初始化的数组同样逐元素逆序毁

#include <cstdio>

static int dtors;

struct Q {
  int v;
  int pad;
  Q (): v (0), pad (0) {}
  Q (int x): v (x), pad (x * 10) {}
  ~Q () { ++dtors; printf ("d%d/%d ", v, pad); }
};

struct Triv { int z; };

static void reset () { dtors = 0; }
static void report (const char *tag) { printf ("%s:%d \n", tag, dtors); }

int main () {
  reset ();
  {
    Q a[3] = { Q (1), Q (2), Q (3) };
    printf ("1d:%d ", dtors);
  }
  report ("after1d");

  reset ();
  {
    Q m[2][2] = { { Q (1), Q (2) }, { Q (3), Q (4) } };
  }
  report ("after2d");

  reset ();
  {
    Q b[3] = { Q (7), Q (8), Q (9) };
    Q u (9);
    (void) b;
    printf ("mix:%d ", dtors);
  }
  report ("afterMix");

  reset ();
  for (int k = 0; k < 2; ++k) {
    Q one (k);
    if (k == 1) break;
  }
  report ("afterBreak");

  reset ();
  {
    Triv t[2];
    (void) t;
    printf ("triv:%d ", dtors);
  }
  report ("afterTriv");

  reset ();
  {
    Q d[2];
    (void) d;
  }
  report ("afterDflt");
  return 0;
}
