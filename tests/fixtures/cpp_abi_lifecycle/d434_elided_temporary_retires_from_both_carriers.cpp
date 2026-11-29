// D434 交叉夹具（g++ 逐值）—— 省略掉的那枚临时量必须从**两份**名单上同时退掉。
//
// [dcl.init]/17.6：初始化子是同一个类的可省略 prvalue 时，结果对象就是要初始化的那一枚。
// `D434` 第一片（本类临时量被哪条真构造造出来）与 `D559`（函数按值返回那一枚）各自把那条
// 构造落到目标存储上，于是**被折掉的那格临时量从此不存在** —— 它既不该占槽，也不该被析构。
//
// 本站量到的病灶：「这一格存在」写在**两份**名单里，而修前的退法只退了其中一份。
//   • `Sema::func_temps` 是**槽位**名单（函数体前置的那批 `Decl`）—— 修前已退；
//   • 当前作用域的符号表是**析构**名单（`class_typed_locals_in_current_scope` 从它读，
//     块末那一圈与 `for` 初始化那一圈两条出口都读它）—— 修前**没退**。
// 后果不是「少跑一次析构」而是**多跑一次**：那条 `Destroy` 指向一枚从未构造过的地址，
// `objdump` 里 `P p (P (5))` 的 `main` 多出一条 `P_dtor_complete`，其基数是另一枚槽
// （`-0xb0`）而不是 `p` 自己（`-0x40`）。对计数型类是可观察的错值，对真类是在别人的
// 栈内存上跑析构。修法是一处退两份（`Sema::retire_abandoned_temps`）。
//
// 每一形都读**两次**：块内一次（构造计数），块末一次（析构计数）。修前的夹具面只读块内
// 那一次，于是 `dtors` 那一列的错值看不见 —— 本站的 `-after` 行就是那枚缺失的读数。
//
// 反向件（不许被折过头）：`control-copy` 是**真**拷贝（源是具名左值 ⇒ 不可省略），
// `control-ref-temp` 是**真**物化临时量（绑给 `const P&` 形参）—— 两形的析构一条都不许少。
//
// 一格本站**不**认领，写在这里而不是静默删掉：`read (P (4))` 在 g++ 里那枚物化临时量于
// **全表达式末**销毁（当场 `dtors=1`），dcc 拖到块末（当场 `0`、块末 `1`）⇒ 总条数对、
// 时机不对，归 `D556`⚪；因此本夹具只在该语句**之后**取读数，不取当场那一格。
// `byval (P (5))` 那一形（按值实参的载体被调用方与形参各毁一次）修后仍多一条，归 `D631`②。
//
// 观察值 (g++ 15 -std=c++14 与 -std=c++17 各跑一次，两份输出逐字节相同；dcc 同值。
// 逐列 `名 值 ctors copies moves dtors`，`-after` 行的「值」那一格就是当场的 `dtors`)：
//   direct 4 1 0 0 0           `P p (P (4))` —— 第一片，只跑 `P(int)`
//   direct-after 1 1 0 0 1     块末毁的是 `p` 自己，**一条而不是两条**（修前 `2`）
//   nested 4 1 0 0 0           `P p (P (P (4)))` —— 递归折到底
//   nested-after 1 1 0 0 1     两枚内层临时量都退干净（修前 `3`）
//   copy-init 4 1 0 0 0        `P p = P (4)` —— 拷贝初始化那一支
//   copy-init-after 1 1 0 0 1
//   ta 1 1 0 0 0               `TA b (TA (1))`，`TA` 带 `TA (TA &)` 那枚候选（`D544` 的 `d17`）
//   ta-after 1 1 0 0 1         修前 `2`
//   mem-init 4 1 0 0 0         `H h (4)` 的 `: m (P (x))`
//   mem-init-after 1 1 0 0 1
//   mem-nested 4 1 0 0 0       `H2 h (4)` 的 `: m (P (P (x)))`
//   mem-nested-after 1 1 0 0 1
//   control-copy 104 1 1 0 0   `P q (p)`：真拷贝，`copies=1` 不许被折掉
//   control-copy-after 2 1 1 0 2   两枚对象各毁一次，一条都不许多也不许少
//   ref-temp-after 1 1 0 0 1   `read (P (4))`：物化临时量仍在世，块末恰好毁一次
//   new 9 1 0 0 1              `new P (P (9))`：分配那一格由那条真构造直接填满
//   new-after 1 1 0 0 1        `delete` 那一次是唯一的一条（修前 `2`）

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

struct TA {
  int v;
  TA (int x): v (x) { ++ctors; }
  TA (const TA &o): v (o.v + 100) { ++copies; }
  TA (TA &o): v (o.v + 7) { ++copies; }
  TA (TA &&o): v (o.v + 1000) { ++moves; }
  ~TA () { ++dtors; }
};

static int read (const P &p) { return p.v; }

struct H {
  P m;
  H (int x): m (P (x)) {}
  int g () const { return read (m); }
};

struct H2 {
  P m;
  H2 (int x): m (P (P (x))) {}
  int g () const { return read (m); }
};

int main () {
  reset ();
  { P p (P (4)); report ("direct", read (p)); }
  report ("direct-after", dtors);

  reset ();
  { P p (P (P (4))); report ("nested", read (p)); }
  report ("nested-after", dtors);

  reset ();
  { P p = P (4); report ("copy-init", read (p)); }
  report ("copy-init-after", dtors);

  reset ();
  { TA b (TA (1)); report ("ta", b.v); }
  report ("ta-after", dtors);

  reset ();
  { H h (4); report ("mem-init", h.g ()); }
  report ("mem-init-after", dtors);

  reset ();
  { H2 h (4); report ("mem-nested", h.g ()); }
  report ("mem-nested-after", dtors);

  reset ();
  { P p (4); P q (p); report ("control-copy", read (q)); }
  report ("control-copy-after", dtors);

  reset ();
  { read (P (4)); }
  report ("ref-temp-after", dtors);

  reset ();
  {
    P *np = new P (P (9));
    int v = read (*np);
    delete np;
    report ("new", v);
  }
  report ("new-after", dtors);
  return 0;
}
