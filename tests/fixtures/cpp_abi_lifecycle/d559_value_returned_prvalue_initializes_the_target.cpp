// D559 交叉夹具（g++ 逐值）—— 函数返回的类 prvalue 交进初始化时省略；具名返回值有 NRVO。
//
// [dcl.init]/17.6 + [class.copy.elision]：初始化子是**同一个类按值返回**的那一枚对象时，
// 结果对象就是要初始化的那一枚 —— 一条拷贝/移动都不发，被省掉的那一枚也不发析构。
// `D434` 第一片只认「本类临时量被哪条构造造出来」，函数返回那一格认不到（登记时实测
// `P p (mk ())` g++ `1` / dcc `17`，`P r (byret ())` g++ `1` / dcc `69`）。
//
// 两臂各有一座：调用方 `elision_source_from_prvalue` → `ctor_init_expr` → `CopyElidedInit`
// （结果按声明类型直接交付进目标地址）；被调方 `named_return_is_result_object`（具名返回值
// **就是**结果对象 ⇒ 那条出口不再给它发析构，销毁责任交给调用方）。
//
// `D625` 把同一句问话接到另外四个落点（本站按实测逐一核过，全在本夹具里）：
//   • 成员 mem-init `: m (mk ())` —— 目标存储是那一枚成员子对象，place 写成 `&this->m`；
//   • 直基类 mem-init `: P (mk ())`（单继承 ⇒ 首基类偏移 0）—— place 就是 `this`；
//   • `new P (mk ())` —— place 是分配出来的那一格；
//   • `::new (buf) P (mk ())` —— place 是给定的那枚地址。
// 四形共用同一座交付 `store_elided_result_into`（局部/成员/基类走 place 表达式，
// `new`/placement 走指针 operand），判据仍只有 `elision_source_from_prvalue` 那一座。
//
// 三形本站**不**认领，写在这里而不是静默删掉，理由各不相同：
//   • `const P& r = mk ();` 假拒 `address of non-addressable object`，归 `D626`：物化临时量
//     那一圈按实测量留在省略之外（折过去会把引用要绑的那枚临时量拆掉），所以这一形今天
//     是响亮拒绝而不是错值。
//   • 虚基类 mem-init 与多继承的**非首**基类那一格仍各发一次移动，归 `D627`：那两格的目标
//     地址要 `VBaseAdjust`/`BaseCast` 的偏移，而构造实参那一条路上没有偏移真源（`D435` 立的账）
//     ⇒ 本站按 `bases.len() == 1 && !is_virtual` 把两形挡在折叠之外：宁可多一次构造，
//     不拿错地址写坏子对象。
//   • `P id (P x) { return x; }` 在 dcc 侧少发一次移动（返回按值形参走字节交付而非移动构造）；
//     [class.copy.elision]/3 的「automatic object」不含形参 ⇒ 那一问在**返回路径**的交付形状上。
//
// 观察值 (g++ 15 -std=c++14 -O0 实测，与本文件输出逐字节一致；dcc 同值。逐列
// `名 值 ctors copies moves dtors`，`-after` 两行的「值」那一格就是当场的 `dtors`)：
//   call 1 1 0 0 0            登记时 dcc `17` —— 只跑 `P(int)`，一次拷贝/移动都不发
//   call-after 1 1 0 0 1      被省掉的那一枚不在世：块末毁的是 `p` 自己，一条而不是两条
//   nrvo 3 1 0 0 0            登记时 dcc `69` —— 具名返回值就是结果对象
//   nrvo-after 1 1 0 0 1      同上：`t` 的析构责任已交给调用方，本函数那条出口不发
//   copy-init 1 1 0 0 0       `P p = mk ();` 走同一条判据
//   nested 1 1 0 0 0          `P p ((P (mk ())));` 内层先折过一层，目标存储接的是同一次调用
//   first-piece 4 1 0 0 0     `D434` 第一片（本类临时量就地构造）不回归
//   byval-tail 1 2 0 0 1      `byval (mk ())`：按值形参的载体照旧毁一次（`D558` 那一族不回归）
//   mem-init 5 1 0 0 0        `H h (4)` 的 `: m (mk ())` —— `D625` 第一落点
//   base-init 5 1 0 0 0       `HB hb (4)` 的 `: P (mk ())`，单继承首基类 —— `D625` 第二落点
//   new 1 1 0 0 1             `new P (mk ())`：分配那一格由调用自己填满 —— `D625` 第三落点
//   placement 1 1 0 0 1       `::new (buf) P (mk ())`：给定地址那一格同判 —— `D625` 第四落点

#include <cstdio>
#include <new>

static int ctors, copies, moves, dtors;
static void reset () { ctors = copies = moves = dtors = 0; }
static void report (const char *tag, int v) {
  printf ("%s %d %d %d %d %d\n", tag, v, ctors, copies, moves, dtors);
}

struct P {
  int v;
  P (): v (0) { ++ctors; }
  P (int x): v (x) { ++ctors; }
  P (const P &o): v (o.v) { ++copies; }
  P (P &&o): v (o.v) { ++moves; }
  ~P () { ++dtors; }
};

static P mk () { return P (1); }
static P byret () { P t (3); return t; }
static int read (const P &p) { return p.v; }
static void byval (P a) { (void) a; }

struct H {
  P m;
  int k;
  H (int x): m (mk ()), k (x) {}
  int g () const { return read (m) + k; }
};

struct HB : P {
  int w;
  HB (int x): P (mk ()), w (x) {}
  int g () const { return read (*static_cast<const P *> (this)) + w; }
};

int main () {
  reset ();
  { P p (mk ()); report ("call", read (p)); }
  report ("call-after", dtors);

  reset ();
  { P p (byret ()); report ("nrvo", read (p)); }
  report ("nrvo-after", dtors);

  reset ();
  { P p = mk (); report ("copy-init", read (p)); }

  reset ();
  { P p ((P (mk ()))); report ("nested", read (p)); }

  reset ();
  { P p (P (4)); report ("first-piece", read (p)); }

  reset ();
  byval (mk ());
  report ("byval-tail", read (P (1)));

  reset ();
  { H h (4); report ("mem-init", h.g ()); }

  reset ();
  { HB hb (4); report ("base-init", hb.g ()); }

  reset ();
  {
    P *np = new P (mk ());
    int v = read (*np);
    delete np;
    report ("new", v);
  }

  reset ();
  {
    char buf[sizeof (P)];
    P *q = ::new (static_cast<void *> (buf)) P (mk ());
    int v = read (*q);
    q->~P ();
    report ("placement", v);
  }
  return 0;
}
