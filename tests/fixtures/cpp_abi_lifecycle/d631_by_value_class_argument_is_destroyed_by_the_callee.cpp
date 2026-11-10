// D631② 交叉夹具（g++ 逐值）—— 按值类实参那一枚载体归**被调方**销毁，调用方不许再毁一次。
//
// Itanium：非平凡类的按值形参由**调用方构造、被调方销毁**，而 dcc 的降级里被调方拿到的
// 就是调用方那枚物化临时量的地址（`byval` 里一条构造都不发 —— 否则拷贝计数会多一枚）。
// 于是「调用方为按值类实参物化的临时量」与「被调方销毁的那枚形参」是**同一个对象的两个名字**，
// 修前两边各发一条析构 ⇒ 同一对象毁两次。构造那一侧本来就对（`ctors`/`copies` 两侧同值），
// 错的只有析构名单 —— 典型的「一份生命周期两个所有者」。
//
// 修法是加一句问话的唯一落点（`Sema::release_callee_owned_class_arg`，在
// `coerce_args_to_signature` 里只按**目的类型是 `CxxType::Class`** 触发）：把那一枚临时量
// 从「调用方销毁」那份名单（作用域符号表）上退掉，**槽位保留** —— 那一格仍然是拷贝构造要写的地址。
//
// 三枚反向件，各自钉住「不许退过头」：
//   • `ref-after`：目的类型是 `const P &` ⇒ 那枚物化临时量归**调用方**毁（`[class.temporary]`），
//     判据只看形参是不是**按值的类**，所以引用目标一条都不许被牵连；
//   • `ref-lval-after`：左值直接绑引用，程序里那枚对象自己该毁一次；
//   • `plain-box-after`：`Box` 的成员 `p` 随宿主销毁，与调用点无关。
//
// 两条圈各问一次同一座：自由函数/成员调用的实参走 `coerce_args_to_signature`，构造的实参走
// `coerce_ctor_args`（`ctor-arg` 那两行钉后者）。构造那一圈起初本站不敢接，因为它与 `D434`
// 折掉的那格看着像同一枚槽；按实测量开才看清是**两枚不同的槽**：`P p (P (5))` 那一格折掉之后
// 根本不留临时量（由 `retire_abandoned_temps` 退），而 `Holder h (P (3))` 的 `P (3)` 是构造
// 函数按值形参的载体（由本座退）。`D434` 那份 17 行夹具在本站接了构造圈之后**逐字节仍然同**，
// 这就是「两问各退各的名单」没有互相吞掉的证据。
//
// 一格不在本条判据上，因此本夹具的 member 两行写成**先算后报**而不是
// `report ("x", b.take (P (4)))`：当场那种写法 g++ 读 `dtors=0`、dcc 读 `1` ——
// 形参对象究竟在「被调方返回时」还是「调用方那条全表达式末」被计入，是**时机**而不是**条数**，
// 与在册的 `D556`（全表达式末冲刷待析构临时量）同族；条数那一列（`-after` 两行）本站已经对齐。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。
// 逐列 `名 值 ctors copies moves dtors`，`-after` 行的「值」那一格就是当场的 `dtors`)：
//   `  in 5 1 0 0 0`           `byval (P (5))`：只跑 `P(int)`，一次拷贝都不发
//   temp-after 1 1 0 0 1       块末毁的是**那一枚形参对象**，一条（修前 `2`）
//   lval-after 2 1 1 0 2       `{ P q (7); byval (q); }`：毁 `q` + 毁形参（修前 `3`）
//   lval-in 7 1 1 0 1          块内当场读：形参已毁，`q` 还在世
//   lval-in-after 2 1 1 0 2
//   two-after 2 2 0 0 2        两枚按值实参各自一条（修前 `4` —— 每枚都多一条）
//   m-prvalue-after 2 2 0 0 2  `b.take (P (4))`：毁 `b` 的成员 + 毁形参（修前 `3`）
//   m-lvalue-after 3 2 1 0 3   `b.take (q)`：毁 `b` 的成员 + 毁 `q` + 毁形参（修前 `4`）
//   plain-box-after 1 1 0 0 1  控制形：没有调用点，只毁成员
//   ref-after 1 1 0 0 1        **反向件**：引用目的的物化临时量仍由调用方毁
//   ref-lval-after 1 1 0 0 1   **反向件**：左值绑引用，毁的是程序里那枚
//   nested-after 1 1 0 0 1     `byval (P (P (5)))`：内层折掉之后仍然只有一条
//   ctor-arg 103 1 1 0 1       `Holder h (P (3))`：`P (3)` 直接落在按值形参 `x` 上，`p (x)` 才是拷贝
//   ctor-arg-after 2 1 1 0 2   毁形参 `x` + 毁成员 `p`（修前 `3`）

#include <cstdio>

static int ctors, copies, moves, dtors;
static void reset () { ctors = copies = moves = dtors = 0; }
static void report (const char *tag, int v) {
  printf ("%s %d %d %d %d %d\n", tag, v, ctors, copies, moves, dtors);
}

struct P {
  int v;
  P (int x): v (x) { ++ctors; }
  P (const P &o): v (o.v + 100) { ++copies; }
  P (P &&o): v (o.v + 1000) { ++moves; }
  ~P () { ++dtors; }
};

static int read (const P &p) { return p.v; }
static void byval (P a) { report ("  in", a.v); }
static void two (P a, P b) { report ("  two", a.v + b.v); }

struct Box {
  P p;
  Box (int x): p (x) {}
  int take (P a) { return a.v + this->p.v; }
  int member () { return p.v; }
};

struct Holder {
  P p;
  Holder (P x): p (x) {}
  int g () const { return p.v; }
};

int main () {
  reset ();
  { byval (P (5)); }
  report ("temp-after", dtors);

  reset ();
  { P q (7); byval (q); }
  report ("lval-after", dtors);

  reset ();
  { P q (7); byval (q); report ("lval-in", q.v); }
  report ("lval-in-after", dtors);

  reset ();
  { two (P (1), P (2)); }
  report ("two-after", dtors);

  reset ();
  { Box b (3); int r = b.take (P (4)); report ("m-prvalue", r); }
  report ("m-prvalue-after", dtors);

  reset ();
  { Box b (3); P q (4); int r = b.take (q); report ("m-lvalue", r); }
  report ("m-lvalue-after", dtors);

  reset ();
  { Box b (3); report ("plain-box", b.member ()); }
  report ("plain-box-after", dtors);

  reset ();
  { read (P (8)); }
  report ("ref-after", dtors);

  reset ();
  { P q (9); read (q); }
  report ("ref-lval-after", dtors);

  reset ();
  { byval (P (P (5))); }
  report ("nested-after", dtors);

  reset ();
  { Holder h (P (3)); int r = h.g (); report ("ctor-arg", r); }
  report ("ctor-arg-after", dtors);
  return 0;
}
