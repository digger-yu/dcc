// D646（第一片）—— 按值形参的载体归调用方，销毁点在全表达式末；临时量与结果槽各认一位主人。
//
// 修前的读数在 `D631` 里已经记过一格（`report ("x", b.take (P (4)))` 当场 g++ `dtors 0` /
// dcc `1`），本站把它量成一本账。三条独立的轴，各有一格：
//  • **归谁**：g++ 的 `Box::take` 里没有一条 `~P` 调用（objdump 实测：参数槽就是
//    `mov %rdi,-0x8(%rbp)` 交回的那一枚调用方对象），而 dcc 从前在被调方毁它 —— 条数同、
//    时机早一句。`take-prvalue` / `take-lvalue` / `nested` 三行钉这条。
//  • **什么时候**：物化出来的临时量归块末那枚析构帧管，g++ 毁在全表达式末。
//    `cref-arg` / `pass-arg` / `holder-init` 三行钉这条（当场 `dtors` 那一格）。
//  • **谁都没认**：按值返回类的那一次调用，其结果槽从前只有正好交进一枚按值类形参时
//    才被被调方顺带毁掉；单独一句 `mk (14);` 实测 g++ 毁一次 / 修前一条不发（同一形在
//    `D556` 站立的冲刷通道之前既存）。`discarded` 一行钉这条。
//
// 反向件（不许发过头）：
//  • 寿命延展那一形毁在块末，不在当场：`ext-decl`（`const P &r = P (8);`）、
//    `ext-call`（`const P &r = mk (13);`）、`ext-rref`（`P &&w = P (12);`）三行的
//    `dtors` 在自己那一格**不加**，`d8`/`d13`/`d12` 都印在块末之后；
//  • 折进目标存储的那一枚不另发析构：`holder-init` 与 `decl-init` 里被调方只毁自己那一格
//    一次（`P p (mk ());` 实测登记会毁两条，读数 `d2 d2`）；
//  • 赋值那一形仍走 `operator=`（`t.cpp` 取证时读过 `c80 c8 as8 d8`，与本站判据无关）；
//  • 按值形参在**被调方**一条都不发 ⇒ `P q (9); b.take (q);` 的 `cp9` 之后只有一条 `d9`；
//  • 常量条件的**死支**那一圈不留销毁义务 ⇒ `folded-ternary` 一行只有一条 `d17` 且印在块末。
//    修前那一格在块末发**两条**，其中一条跑在从未构造过的槽上（`dcc-pre639` 交
//    `d804240472 d17` —— 打印的 id 是栈垃圾）；那条空跑一直在那儿，只是没人读它，
//    全表达式末冲刷把它提前到当场才把 `f14_ternary_prvalue` 一格翻红。退法只有一座
//    (`retire_abandoned_temps`)，本站把它接到 `D490` 那条「死支照建」上。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值。每行 `名 值 dtors=N`，
// 修前差在 `dtors` 那一列与 `d` 的落点，值列本身两侧同)：
//   c100 c4 (take-prvalue 104 dtors=0) d4 c9 cp9 (take-lvalue 109 dtors=1) d9
//   c5 (cref-arg 5 dtors=2) d5 c6 (pass-arg 6 dtors=3) d6 c7 H d7 (holder-init 7 dtors=5)
//   c8 (ext-decl 8 dtors=5) d8 c13 (ext-call 13 dtors=6) d13 c12 (ext-rref 12 dtors=7) d12
//   c3 c11 (nested 14 dtors=8) d11 (nested-dtors 9 dtors=9) d3 c14 d14 (discarded 11 dtors=11)
//   —— 每格的 `dtors` 都是**当场**已跑掉的条数，所以早毁与晚毁都直接落进读数；
//   c14 d14 (discarded 11 dtors=11) c16 (member-rvalue 16 dtors=11) d16
//   (member-after 12 dtors=12) c15 d15 (decl-init 15 dtors=13) c17 (folded-ternary 17 dtors=13)
//   d17 (end 14 dtors=14) d9 d100
// `member-rvalue` 那一格是「物化是位拷贝 ⇒ 主人只许换一个」那一点的牙齿：拿掉换主人那一座
// 实测交 `c16 (member-rvalue 16 dtors=11) d16 d16 (member-after 13 dtors=13)`（同一枚对象两条
// 析构，后面每一格的 `dtors` 都跟着 +1），而 g++ 只有当场那一条。
// 修前同一本的读数（取证 `fx.cpp` / `slot.cpp`，同形同值列，只看 `d` 的落点与条数）：
//   按值实参那一格早毁一句（g++ `(1 104) d4` / dcc `d4 (1 104)`）、引用目的的临时量晚毁到
//   块末（g++ `(3 5) d5` / dcc 把 `d5` 留到函数末）、丢弃的结果一条都不发（g++ `1` / dcc `0`）。
#include <cstdio>

static int ctors, copies, moves, dtors;

struct P {
  int v;
  P (int x): v (x) { ++ctors; printf ("c%d ", v); }
  P (const P &o): v (o.v) { ++copies; printf ("cp%d ", v); }
  P (P &&o): v (o.v) { ++moves; printf ("mv%d ", v); }
  P &operator= (const P &o) { v = o.v; printf ("as%d ", v); return *this; }
  ~P () { ++dtors; printf ("d%d ", v); }
  int get () const { return v; }
};

struct Box {
  P p;
  Box (int x): p (x) { }
  int take (P a) { return a.v + this->p.v; }
  int pass (const P &a) { return a.v; }
};

struct Holder {
  int v;
  Holder (const P &x): v (x.v) { printf ("H "); }
};

static int sink;
static P mk (int k) { return P (k); }
static int cref (const P &a) { return a.v; }
static int read (P q) { return q.v; }

extern void probe (const char *tag, int r);

void probe (const char *tag, int r) {
  printf ("(%s %d dtors=%d) ", tag, r, dtors);
}

int main () {
  Box b (100);
  probe ("take-prvalue", b.take (P (4)));
  P q (9);
  probe ("take-lvalue", b.take (q));
  probe ("cref-arg", cref (P (5)));
  probe ("pass-arg", b.pass (P (6)));
  { Holder h (P (7)); probe ("holder-init", h.v); }
  { const P &r = P (8); probe ("ext-decl", r.v); }
  { const P &r = mk (13); probe ("ext-call", r.v); }
  { P &&w = P (12); probe ("ext-rref", w.v); }
  { Box c (3); probe ("nested", c.take (P (11))); probe ("nested-dtors", dtors); }
  mk (14);
  probe ("discarded", dtors);
  probe ("member-rvalue", mk (16).get ());
  probe ("member-after", dtors);
  { int v = read (mk (15)); probe ("decl-init", v); }
  { P p (1 ? P (17) : P (18)); probe ("folded-ternary", p.v); }
  probe ("end", dtors);
  sink += q.v + b.p.v;
  return 0;
}
