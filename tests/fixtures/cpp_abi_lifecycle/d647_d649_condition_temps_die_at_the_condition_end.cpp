// D647/D649 —— 控制语句条件里的那枚临时量毁在「条件求值之后、分支之前」。
//
// 两格同轴而不同档，本站一起收：
//  • **时机**（`D647`）：`if` 的条件是一枚独立的全表达式，[class.temporary]/3 把销毁点定在
//    它的末，而分支体在那之外。修前那一枚要等整条函数走完块末帧才毁（`i1.cpp` 实测 g++
//    `c1 d1 (then dtors=1)` / dcc `c1 (then dtors=0) … (end dtors=0 ctors=2) d1`）。
//  • **漏毁**（`D649`）：循环条件在 HIR 里只建一次、运行期每轮构造一枚新对象，而块末那一圈
//    整条循环只发一条（`w1.cpp` 实测 g++ `c3 d3 c4 d4 c5 d5 (mid acc=6 dtors=3)` / dcc
//    `c3 c4 c5 (mid acc=6 dtors=0) … d5` —— 造 4 毁 2，`d3`/`d4` 从没跑过）。
//    这一档不是「晚一句」，把读数只看成总数就分不出来：每一轮的构造重写同一个槽，
//    出口那条析构打印的 id 就是最后一轮写进去的那个。
//
// 交付形状只有一座：sema 侧 `condition_exit_stmts`（同一问：这一枚全表达式新建了哪些
// 需要析构的类临时量）把销毁语句交给控制节点自己带着（HIR 的 `cond_exit`），并从
// **析构名单**里退掉（`retire_condition_temps` —— 与 `retire_abandoned_temps` 不同，
// 槽位名单必须留着，那几条 `Destroy` 还要引用它）；降级侧一座读者
// `run_condition_exit`，点在「条件求值完了、分支还没走」，同时把 `fe_temps`
// 那一圈（`if (mk (9).get () > 0)` 这种按值返回的结果槽）一起冲掉。
//
// 反向件（不许发过头，各钉一轴）：
//  • `&&` / `||` 的各支**不是**独立的全表达式 ⇒ `short-circuit` 一格读 `c3 c4 d4 d3`：
//    两条都在整条条件之后，且逆构造序；
//  • 未走的那一支不许留下销毁义务 ⇒ `short-false` 只印 `c5 d5`（`P (6)` 运行期没构造）；
//  • `for` 的 init 那一圈活到循环末（[stmt.init]/1）⇒ `for-body` 当场只毁条件那一枚，
//    `i3` 的 `d4` 印在 `for-after-init` 之后；
//  • 体内声明的局部量与条件无关 ⇒ `plain-local` / `local-alive` 两格 `dtors` 不涨，
//    `d99` 在块末；
//  • `break` 出口那一形仍每轮一次 ⇒ `while-break` 三枚 `d` 全在当场（若把析构排进体首，
//    最后一轮那条会整条丢掉，读数就少一枚）。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。每格 `dtors=`
// 是**当场**已跑掉的条数，所以早毁、晚毁、多毁都直接落进读数；`for` 那三格一轮里既有条件
// 临时量 (`c4 d4`) 又有 step 临时量 (`c31 d31`/`c32 d32`)，`i3` 的 `d4` 仍印在循环之后)：
//   c1 d1 (if-then 1 dtors=1) c2 d2 (if-else-else 2 dtors=2) c3 c4 d4 d3 (short-circuit 3 dtors=4)
//   c5 d5 (short-false 5 dtors=5) c10 d10 c11 d11 c12 d12 (while-rounds 3 dtors=8)
//   c21 d21 c22 d22 c23 d23 (do-while 3 dtors=11)
//   c4 c4 d4 (for-body 4 dtors=12) c31 d31 c4 d4 (for-body 4 dtors=14)
//   c32 d32 c4 d4 d4 (for-after-init 7 dtors=17)
//   c40 d40 c41 d41 c42 d42 (while-break 3 dtors=20) c8 (nested-call 8 dtors=20) d8
//   c9 d9 (cond-call 9 dtors=22) c50 d50 (switch-case 10 dtors=23) c99 (plain-local 99 dtors=23)
//   (local-alive 11 dtors=23) d99 (end 24 dtors=24)
//
// 修前两形的读数（同一本，取证 `i1.cpp` / `w1.cpp`）：条件那一枚全部留到块末，
// `if-then` 当场读 `dtors=0`；循环里造 N 条只毁一条（`w1`：造 4 毁 2，`d3`/`d4` 从没跑过）。
//
// 本站**不**接的两形（按实测另登 `D650`：未走的那一条路留下的销毁义务）：
//  • `P (5).get () < 0 && P (6).ok ()` —— 右支那一枚运行期从没构造，修前在块末发、
//    本站之后在当场发，读数 `c5 d0 d5`（打印的 id 是栈垃圾）；条件末那一点是两条路的汇合处，
//    义务必须挂在**造出它的那一条路**上；
//  • `for (P i3 = P (4); …; …) { break; }` —— `break` 的退出链与 for 初始化域的收尾
//    Compound 各发一条，`i3` 毁两次（实测 `f3.cpp`：条件里一枚临时量都没有，
//    g++ `c4 (body dtors=0) d4 (end dtors=1 ctors=1)` / dcc `c4 … d4 d4 (end dtors=2 ctors=1)`）
//    ⇒ 与条件无关，是既有缺口。
//   c1 d1 (if-then 1 dtors=1) c2 d2 (if-else-else 2 dtors=2) c3 c4 d4 d3 (short-circuit 3 dtors=4)
//   c5 d5 (short-false 5 dtors=5) c10 d10 c11 d11 c12 d12 (while-rounds 3 dtors=8)
//   c21 d21 c22 d22 c23 d23 (do-while 3 dtors=11) c4 c4 d4 (for-body 4 dtors=12)
//   d4 (for-after-init 7 dtors=13) c40 d40 c41 d41 c42 d42 (while-break 3 dtors=16)
//   c8 (nested-call 8 dtors=16) d8 c9 d9 (cond-call 9 dtors=18) c50 d50 (switch-case 10 dtors=19)
//   c99 (plain-local 99 dtors=19) (local-alive 11 dtors=19) d99 (end 20 dtors=20)
#include <cstdio>

static int ctors, copies, moves, dtors;

struct P {
  int v;
  P (int x): v (x) { ++ctors; printf ("c%d ", v); }
  P (const P &o): v (o.v) { ++copies; printf ("cp%d ", v); }
  P (P &&o): v (o.v) { ++moves; printf ("mv%d ", v); }
  ~P () { ++dtors; printf ("d%d ", v); }
  bool ok () const { return v > 0; }
  int get () const { return v; }
};

static int sink;
static int n = 1;
static P mk (int k) { return P (k); }
static int read (P q) { sink += q.v; return q.v; }

void probe (const char *tag, int r) {
  printf ("(%s %d dtors=%d) ", tag, r, dtors);
}

int main () {
  if (P (1).ok ()) probe ("if-then", 1);
  else probe ("if-then", 0);
  if (P (2).get () > 99) probe ("if-else-else", 1);
  else probe ("if-else-else", 2);
  if (P (3).ok () && P (4).ok ()) probe ("short-circuit", 3);
  if (P (5).get () < 0 && n > 0) probe ("never", 4);
  else probe ("short-false", 5);
  {
    int k = 0;
    while (P (k + 10).get () > 5) { ++k; if (k > 2) break; }
    probe ("while-rounds", k);
  }
  {
    int k = 0;
    do { ++k; } while (P (20 + k).get () < 23);
    probe ("do-while", k);
  }
  {
    int k = 0;
    for (P i3 = P (4); P (i3.get ()).ok () && ++k < 3; P (30 + k).ok ()) {
      probe ("for-body", i3.get ());
    }
    probe ("for-after-init", 7);
  }
  {
    int k = 0;
    while (P (40 + k).ok ()) { ++k; if (k > 2) break; }
    probe ("while-break", k);
  }
  probe ("nested-call", read (mk (8)));
  if (mk (9).get () > 0) probe ("cond-call", 9);
  switch (P (50).get ()) {
    case 50: probe ("switch-case", 10); break;
    default: probe ("switch-case", 11); break;
  }
  { P q (99); if (q.ok ()) probe ("plain-local", q.get ()); probe ("local-alive", 11); }
  probe ("end", ctors);
  return 0;
}
