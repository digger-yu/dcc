// D631① 交叉夹具（g++ 逐值）—— 引用声明绑一枚 prvalue 时，必须先把临时量物化到
// 引用所在作用域，再把引用绑到它上（[dcl.init.ref]/5 + [class.temporary]/5）。
//
// 修前这一形在 dcc 里**整条假拒**：`const P &r = mk ();` 的初值是按值返回的调用，
// `lower_object_lvalue_addr` 收到一枚 `Call`（没有存放位置）⇒
// `native backend unsupported: address of non-addressable object`。同一句写成
// `const auto &r = mk ();` 是好的 —— 缺的不是绑定规则，而是「物化」这一圈只长在
// auto 推导支上。字面量（`const int &k = 5;`）、算术结果、成员调用全在同一格。
//
// 判据落法：`Sema::materialize_ref_binding_temp` 两问 —— ①目标是不是引用；②源是不是
// 已经有存放位置（`hir_id_is_lvalue`：具名对象/字段/下标/解引用，以及
// `build_class_temporary` 物化出来的 `Comma{Construct, Local}`）。②为真时照旧直接绑
// 源地址：`const P &r = q;` 再物化一次就多一枚拷贝构造（g++ copies=0）。物化本身只有
// 一座坐席 `materialize_ref_temp_local`，与 `const auto &r = mk ();` 共用。
//
// 反向件（不许发过头）：`lval` 那一行 copies=0 —— 绑具名对象不走物化；
// `prv` 那一行 ctors=1 copies=0 —— `P (4)` 早就带着自己的槽，不许再复制一次；
// `conv` 那一行 `const W &w = 4;` 是转换构造物化的既有形，本站不许改变它的读数。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值；
// `名 值 ctors copies moves dtors` 里的计数取在**块内**，`*-after` 取在块末之后 ⇒
// 生命周期延长到引用所在的块末才析构，而不是函数末)：
//   ref 1 1 0 0 0         ref-after 1     按值返回的调用物化成临时量，块末毁一次
//   lval 7 1 0 0 0        lval-after 1    具名左值只绑地址，copies=0
//   prv 4 1 0 0 0         prv-after 1     `P (4)` 自带的槽原样绑，不多一次复制
//   mem 10 2 0 0 0        mem-after 2     `q.twice ()` 的返回值是本句的临时量
//   rref 1 1 0 0 0        rref-after 1    右值引用同样物化
//   scall 42 1            lit 5 7         标量调用 / 字面量 / 算术结果三形
//   two 1 3 0              two-after 2    两个临时量按**构造逆序**毁
//   odr: ~2 ~1            块末逆序：后绑的那枚先毁
//   conv 4 0              from-int 0     `const W &w = 4;` 的转换临时量照旧, 不牵连 P

#include <cstdio>

static int ctors, copies, moves, dtors, calls;

struct P {
  int v;
  P (): v (0) { ++ctors; }
  P (int x): v (x) { ++ctors; }
  P (const P &o): v (o.v + 100) { ++copies; }
  P (P &&o): v (o.v + 1000) { ++moves; }
  ~P () { ++dtors; }
  P twice () const { return P (v * 2); }
};

struct W {
  int v;
  W (int x): v (x) {}
};

struct D {
  int v;
  D (int x): v (x) {}
  ~D () { printf ("~%d ", v); }
};

static P mk () { return P (1); }
static int getint () { ++calls; return 42; }
static D dmk (int x) { return D (x); }

static void reset () { ctors = copies = moves = dtors = calls = 0; }
static void report (const char *tag) { printf ("%s %d\n", tag, dtors); }

int main () {
  reset ();
  {
    const P &r = mk ();
    printf ("ref %d %d %d %d %d\n", r.v, ctors, copies, moves, dtors);
  }
  report ("ref-after");

  reset ();
  {
    P q (7);
    const P &r = q;
    printf ("lval %d %d %d %d %d\n", r.v, ctors, copies, moves, dtors);
  }
  report ("lval-after");

  reset ();
  {
    const P &r = P (4);
    printf ("prv %d %d %d %d %d\n", r.v, ctors, copies, moves, dtors);
  }
  report ("prv-after");

  reset ();
  {
    P q (5);
    const P &r = q.twice ();
    printf ("mem %d %d %d %d %d\n", r.v, ctors, copies, moves, dtors);
  }
  report ("mem-after");

  reset ();
  {
    P &&r = mk ();
    printf ("rref %d %d %d %d %d\n", r.v, ctors, copies, moves, dtors);
  }
  report ("rref-after");

  reset ();
  {
    const int &n = getint ();
    const int &k = 5;
    int a = 3;
    const int &m = a + 4;
    printf ("scall %d %d\n", n, calls);
    printf ("lit %d %d\n", k, m);
  }

  reset ();
  {
    const P &a = mk ();
    const P &b = P (3);
    printf ("two %d %d %d\n", a.v, b.v, dtors);
  }
  report ("two-after");

  {
    const D &a = dmk (1);
    const D &b = dmk (2);
    printf ("odr: ");
  }
  printf (" after\n");

  reset ();
  {
    const W &w = 4;
    printf ("conv %d %d\n", w.v, ctors);
  }
  printf ("from-int %d\n", ctors);
  return 0;
}
