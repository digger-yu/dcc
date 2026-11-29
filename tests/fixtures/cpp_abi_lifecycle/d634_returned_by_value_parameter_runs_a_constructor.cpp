// D634 交叉夹具（g++ 逐值）—— 交回一枚**按值形参**时，结果对象要用拷贝/移动构造**真造**一次。
//
// [class.copy.elision]/3 第三句：`return` 的操作数是「函数的**形参**」（不是自动对象）时，
// 省略不适用，而**选人**这一问按「操作数是 xvalue」做 ——
// `P id (P x) { return x; }` 必须选中移动构造（g++ `moves=1`）。
// 修前 dcc 在这一格走的是「字节交付」（把形参那片字节原样搬进结果槽）：
// 计数一致、**值**错（实测 `P p (id (P (4)))` 交未迁移的域），属静默错值最坏的一档。
//
// 本站补的是**一处判据 + 一处交付**：
//   • 判据：`CtorValueCategory` 把「同一座 `copy_ctor_candidate` 问法」的**值类别读数**
//     变成参数（`AsWritten` = 既有两处调用方；`AsRvalue` = 本站）——
//     候选集、派生支、`D544` 的 cv 排序、`D553` 的「换一枚接得住的」全部复用。
//   • 交付：`materialize_returned_result_object` 造一枚 `__dcc_ret_tmpN`，先声明、再用
//     省略那一折（`ctor_init_expr` 的 `target_is_object_storage = true`）把实参直接造进
//     结果槽 —— 与 `D434`/`D559` 同一座判据，不是第二份。
//
// `D635` 是同一条链上的**另一格**：形参声明的顶层 cv 此前在 `convert_type` 过桥时被丢掉
// （`CxxType` 不携对象 cv，符号级那一位又没人写）⇒ `const P x` 在函数体里读起来像非 const，
// 于是 `return x` 那一问按 xvalue 问到 `P (P &&)` 头上（实测修后第一版交出 `moves=1`），
// 而 `const P` 那枚 xvalue 接不住 `P&&` ⇒ g++ 回落到拷贝构造（`copies=1`）。
// 本站把这一位在 `convert_param_ty` 记下、在 `build_function` 的形参注册点落到既有那两座
// `mark_object_*` 上，并把「接不接得住」那一问改成**值类别 + 源顶层 cv** 两半一起问。
//
// 反向件（不许被顺手改成别的东西）：
//   • `nrvo` / `nrvo-const`：具名返回值 / **const** 具名返回值仍是结果对象本身（一条构造、
//     一条拷贝都不发）—— 本站只接手 `nrvo == None` 那一支，不许把 `D559` 的读数挪走；
//   • `copy-only`：只声明了拷贝构造的类不许多出一枚「隐式移动」；
//   • `prvalue`：`return P (1);` 走的是 `D559` 那条省略，不该经本站落第二构造。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。
// 逐列 `名 值 ctors copies moves dtors`，每形先 `reset ()` 再进块，`-after` 行的「值」
// 那一格就是**本块**的 `dtors`；`P` 的拷贝构造把 `v` 加 100、移动构造加 1000
// ⇒「值」那一列同时点名**跑了哪一枚**）：
//   param-ret 1005 1 0 1 1          `return x` 选中移动构造（修前 `5 … moves=0`）
//   param-ret-after 2 1 0 1 2       块末毁 `r` + 被调方毁的那枚形参
//   param-const 105 1 1 0 1         `const P x` 接不住 `P&&` ⇒ 拷贝构造（`D635`）
//   param-const-after 2 1 1 0 2
//   copy-only 105 1 1 0 1           `C` 只有拷贝构造：不许多出一枚隐式移动
//   copy-only-after 2 1 1 0 2
//   nrvo 3 1 0 0 0                  `P t (3); return t;` 仍是结果对象（`D559` 不回归）
//   nrvo-after 1 1 0 0 1
//   prvalue 1 1 0 0 0               `return P (1);` 折进结果槽
//   prvalue-after 1 1 0 0 1
//   call-ret 1005 1 0 1 1           `return id (P (5))` 只有被调方那一次移动
//   call-ret-after 2 1 0 1 2
//   with-locals 1005 2 0 1 2        有别的局部量时同一判据（`guard` + 形参两条析构已在）
//   with-locals-after 3 2 0 1 3
//   const-local 7 1 0 0 0           **反向件**：const 具名返回值（NRVO）
//   const-local-after 1 1 0 0 1
//   const-ref-param 109 1 1 0 0     **反向件**：`const P&` 形参绑一枚具名局部、函数里再拷一次
//   const-ref-param-after 2 1 1 0 2  那一条仍是 NRVO（`copies=1` 只来自 `P r (p)` 自己）
//   （平凡可拷贝类的反向件只能等 `D637`：2 字节聚合的**按值形参**本身今天就是错值）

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

struct C {
  int v;
  C (int x): v (x) { ++ctors; }
  C (const C &o): v (o.v + 100) { ++copies; }
  ~C () { ++dtors; }
};

static P param_ret (P x) { return x; }
static P param_const (const P x) { return x; }
static C copy_only (C x) { return x; }
static P nrvo_ret () { P t (3); return t; }
static P prvalue_ret () { return P (1); }
static P call_ret () { return param_ret (P (5)); }
static P with_locals (P x) { P guard (9); (void) guard; return x; }
static P const_local_ret () { const P t (7); return t; }
static P const_ref_param (const P &p) { P r (p); return r; }

int main () {
  reset ();
  { P r (param_ret (P (5))); report ("param-ret", r.v); }
  report ("param-ret-after", dtors);
  reset ();
  { P r (param_const (P (5))); report ("param-const", r.v); }
  report ("param-const-after", dtors);
  reset ();
  { C r (copy_only (C (5))); report ("copy-only", r.v); }
  report ("copy-only-after", dtors);
  reset ();
  { P r (nrvo_ret ()); report ("nrvo", r.v); }
  report ("nrvo-after", dtors);
  reset ();
  { P r (prvalue_ret ()); report ("prvalue", r.v); }
  report ("prvalue-after", dtors);
  reset ();
  { P r (call_ret ()); report ("call-ret", r.v); }
  report ("call-ret-after", dtors);
  reset ();
  { P r (with_locals (P (5))); report ("with-locals", r.v); }
  report ("with-locals-after", dtors);
  reset ();
  { P r (const_local_ret ()); report ("const-local", r.v); }
  report ("const-local-after", dtors);
  reset ();
  { P q (9); P r (const_ref_param (q)); report ("const-ref-param", r.v); }
  report ("const-ref-param-after", dtors);
  return 0;
}
