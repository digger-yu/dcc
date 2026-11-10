// D556 / D645 交叉夹具（g++ 逐值）—— 在类右值上调用成员不再硬拒，且降级侧物化的临时量真的被毁。
//
// 两格同一族，都坏在「物化之后没人负责销毁」：
//  • `D556`：`mkb ().g (r)` / `mkb ().sm (r)` —— 隐式对象实参是一枚物化的类右值，
//    sema 把它编成 `AddressOf (Call)`，降级层只有「存进新槽」那一步，没有「全表达式末毁掉
//    那一槽」的通道，于是带析构的类一律硬拒
//    （修前实测同一份夹具 `member call on a class rvalue needs temporary destruction at the
//    end of the full expression`，平凡可析构的类才放行）。
//  • `D645`：`use ("arg", h.twice (P (4)))` —— 引用形参的载体在 `lower_call_arg` 物化，
//    那份存储不进槽位表也不进作用域析构名单 ⇒ **一条都不发**：修前实测
//    `arg-after 4 3`（4 枚构造只收回 3 条析构），g++ `4 4`（`/tmp/fx644/d645only.cpp`）。
//    同一形按 id 编目更狠：缺的那一条正是 `twice` 交回、被 `const P &` 绑住的载体。
//
// 修后为什么两条一起好：登记只有一座（`register_full_expression_temp`）、冲刷只有一座
// （`flush_full_expression_temps`），边界按一张表读它（表达式语句 / 带初值的声明，
// `return` 那一格在 terminator 之前自己读同一座）。而这座冲刷的前提是 `D645` 的第一刀：
// `ref_arg_needs_temp` 现在认出「源已经是 sema 物化好的临时量」（`Comma { Construct, Local }`），
// 不再拷第二份 —— 少了那一刀，冲刷会把同一个值毁两次（实测 `4 构造 / 6 析构`）。
//
// 反向件（不许发过头）：
//  • `lref` / `bref` 两行是**引用声明**绑 prvalue 的寿命延长（[class.temporary]/5）：
//    临时量归那一枚声明的作用域管，冲刷不许提前毁它 —— 两行都到块末才收得到 `1`；
//  • 时机那一格本夹具**不写**：块内 `printf` 会读到 g++ 已毁、dcc 未毁（实测 `4 3` 对 `4 1`），
//    那是 sema 侧析构帧的账（`D631` 剩下的那一格），写了就是让静默差进契约。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值)：
//   method 5 4 / static 5 4 / arg 4 4 / arg-after 4 4 / lref 7 1 0 / lref-after 1 1
//   / bref 9 1 0 / bref-after 1 1
#include <cstdio>

static int ctors, dtors, side;

struct P {
  int v; int id;
  P (int x): v (x), id (++ctors) { }
  P (const P &o): v (o.v), id (o.id) { ++ctors; }
  P (P &&o): v (o.v), id (o.id) { ++ctors; }
  ~P () { ++dtors; }
};

struct Box {
  int w;
  Box (): w (0) { side += 1; }
  ~Box () { side += 3; }
  void g (int &r);
  static void sm (int &r);
};
void Box::g (int &r) { r += 5; }
void Box::sm (int &r) { r += 5; }
Box mkb ();
Box mkb () { return Box (); }

struct H {
  P p;
  H (const P &x): p (x) { }
  P twice (const P &x) { return P (x); }
};

static void use (const char *tag, const P &x) { printf ("%s %d %d\n", tag, x.v, ctors); }

int main () {
  {
    int r = 0;
    side = 0;
    mkb ().g (r);
    printf ("method %d %d\n", r, side);
  }
  {
    int r = 0;
    side = 0;
    mkb ().sm (r);
    printf ("static %d %d\n", r, side);
  }
  {
    ctors = dtors = 0;
    H h (P (1));
    use ("arg", h.twice (P (4)));
  }
  printf ("arg-after %d %d\n", ctors, dtors);
  {
    ctors = dtors = 0;
    P q (7);
    const P &r = q;
    printf ("lref %d %d %d\n", r.v, ctors, dtors);
  }
  printf ("lref-after %d %d\n", ctors, dtors);
  {
    ctors = dtors = 0;
    const P &r = P (9);
    printf ("bref %d %d %d\n", r.v, ctors, dtors);
  }
  printf ("bref-after %d %d\n", ctors, dtors);
  return 0;
}
