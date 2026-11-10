// D650: 一枚自动对象只许被「离开作用域」那一条路毁掉一次 —— `for` 初始化域 + `break` 那一格
//
// 判据：[stmt.dcl]/3 与 [stmt.break] —— `break` 跳出循环就是离开 `for` 初始化作用域,
// 该域里的类对象在那一刻毁**一次**；条件为假的正常退出走的是同一条「离开」, 也由同一份
// 收尾语句负责；`continue` 不离开该作用域, 一轮都不许毁。
//
// 修前的读数（`/tmp/fx647/f3.cpp`，两档同判）：
//   g++: c4 (body dtors=0) d4 (forinit dtors=1 ctors=1)
//   dcc: c4 (body dtors=0) d4 d4 (forinit dtors=2 ctors=1)   // 造 1 毁 2
// 两条的来源各自都站得住：一条由 `break` 的既有出口链发（`build_scope_exit_compound` 走到
// for 自己的帧），一条由循环之后那份收尾 Compound 发（`take_frame_exit_compound` 又把同一帧
// 逆序毁一遍）—— 同一份帧被两条路各自「接手」，没人宣布谁负责。带堆持有物就是二次释放。
//
// 交付只挪了两枚栈帧的先后：初始化帧先压、`LoopBoundary` 压在它**之上**（见 sema 的
// `CppStmt::For` 那一臂），于是 `break` / `continue` 一路只走到边界为止，初始化帧不在
// 它们的名单里；那一帧交给循环之后那份收尾 Compound，而 `break` 的落点本就在收尾之后 ——
// 两条出口路径各只经过一次。弹帧的顺序跟着换（先弹边界，再取初始化帧）。
//
// 为什么每格都写在 `main` 里的独立块中，而不是各自一枚函数：本站取证时另照出一格
// **与本页判据无关的既存缺陷**（登 **`D653`**）—— 非 `main` 函数里的 `for`，其
// init-declaration 带需要析构的类对象而循环**真的跑过**，交出的二进制段错误
// （`/tmp/fx653/{v1,m1}.cpp` 实测；零趟退出 `w1.cpp` 与平凡析构 `w2.cpp` 都不崩）。
// A/B 证：本站修前的二进制在同一形上照样崩 ⇒ 不是这一格引入的。契约里不收崩的那一形，
// 免得把「晚毁/多毁」那一档换成「跑不起来」。
//
// 另两格按实测改登台账、不写进本契约：`switch (int s = 1)`（C++17 初始化语句）整条不解析；
// 范围 for 走 C 数组仍交回 `begin/end lowering not implemented`（既有格）。

#include <cstdio>

int dtors, ctors, guard;

struct P {
  int v;
  P (int x) : v (x) { ++ctors; printf ("c%d ", v); }
  ~P () { ++dtors; printf ("d%d ", v); }
  int get () const { return v; }
  void set (int n) { v = n; }
  bool ok () const { return v > 0; }
};

void reset () { dtors = 0; ctors = 0; }

// 对照件与「从 `for` 里 return」那两格写在 `main` 里而不是函数里：本站取证另照出一格
// **既存缺陷 `D653`** —— 非 `main` 函数里带 init 帧的 `for` 真跑过就段错误（见页首）。
// `return` 那一格留在 `main` 里仍按 [stmt.return] 数得着（`return` 出的是 `main`）。

int main () {
  // 1) 本格的主角：`break` 与 init 帧
  for (P i3 = P (4); i3.get () > 0; ++guard) { printf ("(body dtors=%d) ", dtors); break; }
  printf ("(brk dtors=%d ctors=%d) ", dtors, ctors);

  // 2) `continue` 不离开 init 作用域：只造一次，一轮都不毁，循环末毁一条
  reset (); guard = 0;
  for (P a = P (1); guard < 2; ++guard) { if (guard == 0) continue; printf ("(cont1 dtors=%d) ", dtors); }
  printf ("(cont dtors=%d ctors=%d) ", dtors, ctors);

  // 3) 零趟：初始化对象仍要造与毁各一次
  reset ();
  for (P b = P (2); b.get () < 0;) { printf ("(never) "); }
  printf ("(norm dtors=%d ctors=%d) ", dtors, ctors);

  // 4) init 里两枚：`break` 之后按构造逆序各一条
  reset ();
  for (P c = P (3), d = P (4); c.ok ();) { printf ("(body dtors=%d) ", dtors); break; }
  printf ("(two dtors=%d ctors=%d) ", dtors, ctors);

  // 5) init 帧与体内块帧同时在：各管自己那一枚，内层先
  reset ();
  for (P outer = P (5); outer.ok ();) { P inner (6); printf ("(nestbody dtors=%d) ", dtors); break; }
  printf ("(nest dtors=%d ctors=%d) ", dtors, ctors);

  // 6) 正常跑完再落出（`set` 让条件转假）：init 帧一条
  reset ();
  for (P e = P (6); e.get () > 0;) { e.set (0); }
  printf ("(fallout dtors=%d ctors=%d) ", dtors, ctors);

  // 6.5) 对照件：`while` 的体内对象 + `break`（修前就是对的，钉「专是 init 那一帧」）
  reset (); guard = 0;
  while (++guard < 2) { P q (7 + guard); printf ("(wbody dtors=%d) ", dtors); break; }
  printf ("(whilebrk dtors=%d ctors=%d) ", dtors, ctors);

  // 6.6) 从循环里 `return` 那一支改写成「`return` 之前 init 帧要毁」的同轴形：
  //      `for` 包在块里，`break` 与正常落出两条路各只毁一次
  reset (); guard = 0;
  for (P g2 = P (8); guard < 2; ++guard) { if (guard == 1) break; }
  printf ("(brk2 dtors=%d ctors=%d) ", dtors, ctors);

  // 反向件：init 里没有需要析构的对象时，收尾那一帧一条都不许多
  reset ();
  for (int k = 0; k < 3; ++k) { if (k == 1) break; }
  printf ("(scalar dtors=%d ctors=%d) ", dtors, ctors);

  printf ("(end dtors=%d ctors=%d) ", dtors, ctors);
  return 0;
}
