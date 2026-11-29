// D627 交叉夹具（g++ 逐值）—— 基类 mem-init 就地构造：多继承**非首基**那一格与**虚基类**那一格都不再多一次移动。
//
// `D625` 把「可省略的同类 prvalue」折进目标存储时，基类那一格只认「唯一且非虚的直基类」，
// 理由是「构造实参这一圈没有子对象地址真源」（`D435` 立的账）：多继承的第二枚基类不在偏移 0，
// 虚基类更不在固定偏移，折过去就要问地址。真源后来有了 —— `base_subobject_addr`
// （非虚 ⇒ `BaseCast` 取布局层 `find_base_layout` 的静态偏移；虚基 ⇒ `VBaseAdjust`
// 运行期读 vbtable，与静态上转型共读 `D639` 那一座 `lower_vbase_adjust_operand`），
// 门槛因此换成「问一座地址」而不是「数基类个数」，两圈（直基类 / 虚基类）共读同一座折叠形状。
//
// 虚基那一格多一条前提：构造器要在**入口**先把本变体自己的 vtable 写进对象，vbtable 才读得到
// （g++ 的构造器写两次 —— 入口一次、初始化列表末尾一次）。缺入口那一次时第一版折进虚基槽
// 当场 rc=139（拿上一轮的旧 vptr 解表）。
//
// 修前实测（`D627` 两片都未落地的二进制）：
//   `c6 mv6 | Vcall 6 1 0 1 0`（虚基那一格多一次移动构造）
//   `c5 mv5 | Mcall 5 1 0 1 0`（非首基那一格同判）
// **值两侧同**（`v=6`/`v=5`），差的是一次真构造：台账最忌的那一档「计数同值才要命」在这里是反的，
// 多出来的那一次构造会跑用户体的副作用（这里就是那枚 `mv`），所以必须钉住构造计数本身。
//
// 反向件（不许发过头）：
//  • `Vlit`/`Mlit` 的标量实参那一形本来就没有可省略的同类 prvalue，两侧同 `ctors=1 moves=0`；
//  • `Flit` 写在**首**基类上的同一形也不多一次构造；
//  • `Sole`（唯一非虚直基类）那一格是 `D625` 已经闭合的形，读数一字不动。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。
// 每行打印在块末之内，故那一行的 `dtors` 是 0，析构印在下一行之前)：
//   c9 | Vlit 9 1 0 0 0 / d9 c6 | Vcall 6 1 0 0 0 / d6 c8 | Mlit 8 1 0 0 0 / d8
//   c5 | Mcall 5 1 0 0 0 / d5 c4 | Flit 4 1 0 0 0 / d4 c2 | Sole 2 1 0 0 0 / d2 end 1
//   —— 六行的 `moves` 全 0
#include <cstdio>

static int ctors, copies, moves, dtors;

struct P {
  int v;
  P (int x): v (x) { ++ctors; printf ("c%d ", v); }
  P (const P &o): v (o.v) { ++copies; printf ("cp%d ", v); }
  P (P &&o): v (o.v) { ++moves; printf ("mv%d ", v); }
  ~P () { ++dtors; printf ("d%d ", v); }
};

static P mk (int k) { return P (k); }
static void reset () { ctors = copies = moves = dtors = 0; }

struct B1 {
  int a;
  B1 (): a (1) { }
};

struct Vlit : virtual P {
  int w;
  Vlit (): P (9), w (1) { }
};

struct Vcall : virtual P {
  int w;
  Vcall (): P (mk (6)), w (1) { }
};

struct Mlit : B1, P {
  int c;
  Mlit (): B1 (), P (8), c (3) { }
};

struct Mcall : B1, P {
  int c;
  Mcall (): B1 (), P (mk (5)), c (3) { }
};

struct Flit : P, B1 {
  int c;
  Flit (): P (4), B1 (), c (3) { }
};

struct Sole : P {
  int c;
  Sole (): P (mk (2)), c (5) { }
};

int main () {
  {
    reset ();
    Vlit a;
    printf ("| Vlit %d %d %d %d %d\n", a.v, ctors, copies, moves, dtors);
  }
  {
    reset ();
    Vcall b;
    printf ("| Vcall %d %d %d %d %d\n", b.v, ctors, copies, moves, dtors);
  }
  {
    reset ();
    Mlit c;
    printf ("| Mlit %d %d %d %d %d\n", c.v, ctors, copies, moves, dtors);
  }
  {
    reset ();
    Mcall d;
    printf ("| Mcall %d %d %d %d %d\n", d.v, ctors, copies, moves, dtors);
  }
  {
    reset ();
    Flit e;
    printf ("| Flit %d %d %d %d %d\n", e.v, ctors, copies, moves, dtors);
  }
  {
    reset ();
    Sole f;
    printf ("| Sole %d %d %d %d %d\n", f.v, ctors, copies, moves, dtors);
  }
  printf ("end %d\n", dtors);
  return 0;
}
