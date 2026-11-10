// D512 [expr.ass]/1 + [expr.pre.incdec]/1: **写进位域之后交回的那一枚值, 必须是这一格
// 在写之后真正装着的那一枚** —— 位宽不在类型里 (`unsigned:3` 在类型层就是 `unsigned`),
// 所以掩蔽与符号扩展只有存储侧那一份真源 (布局表 `FieldLayout::bit_width` + 后端) 算得出。
//
// 修前逐形实测 (dcc 一律 rc=0 落 `.o`, 全部静默错值):
//   赋值族 (A–K): `(b.bf = 300)` 交出 300 而 g++ 是 4; 有符号那一格交出 300 而 g++ 是 -4
//                 (还要符号扩展)。
//   复合赋值族 (I/J/K): `(b.bf += 4)` 交出 9 而 g++ 是 1; `(b.bf -= 7)` 交出 -2
//                 而 g++ 是 6。
//   前缀自增 (L/M): `b.bf = 7` 之后 `++b.bf` 交出 8 而 g++ 是 0; `s.sf = 3` 之后交出 4
//                 而 g++ 是 -4。
//   **邻位被踩** (O 那一段): 复合赋值那一条路走的是「取 `&o.f` 再按标量读写」, 而位域
//     没有可直接寻址的存储 —— 实测同一容器 (a:3 b:3 c:2) 里
//     `mm.b += 1`  g++ `1 3 3` / 修前 `2 2 3`
//     `mm.a += 2`  g++ `3 3 3` / 修前 `4 2 3`
//     `mm.c -= 4`  g++ `3 3 0` / 修前 `0 2 0`
//     本站把位域的读-改-写整体换到「成员读写 + 地址基数只求一次」那一圈, 这一段一起闭合。
//   基数是嵌套链时 (Q1/Q2 两行钉这一格): 修前那一圈走的是 `D91` 的「字段地址 + 标量读写」,
//     基数同样只求一次 (nc 两侧都是 `1`), 坏的仍是「把整个容器按标量搬」(邻位被踩, 见 O 段)
//     加上「结果没掩蔽」(`(g ()->m.bf += 4)` 交出 9 而 g++ 是 1)。
//     本站第一版曾把读写换到「按值载入对象」那一圈, 那一圈实测会**丢写** —— 写落进临时副本:
//     g++ `1 1` / 副本写法 `4 0`。`bitfield_member_base` 因此走地址那一圈 (`lower_object_lvalue_addr`)。
//
// 不许动的对照格 (修前就对):
//   P 行 = 三枚位域的**纯赋值**: 存储侧的掩蔽本来就是对的。
//   R 行 = 普通窄化目的 (`char` / `signed char` / `short`) 的赋值结果: 位宽在类型里,
//        已有的那一次 `Cast` 就交回截断后的值。
//   N 行 = 后缀 `b.bf++` 返回旧值 (旧值本来就在范围内)。
//
// 本站**没有**闭合的一格 (按实测另立 `D521`): 非位域字段的**自增/自减**仍把基数降两遍 ——
// `++h ()->m.v` 里 g++ 数到 `2` 次调用而 dcc 数到 `3` 次 (值两侧都对: `9` 然后 `10`)。
#include <cstdio>

struct B { unsigned bf : 3; };
struct S { int sf : 3; };
struct M5 { unsigned mf : 5; unsigned rest; };
struct H2 { B inner; };
struct M3 { unsigned a : 3; unsigned b : 3; unsigned c : 2; };
struct NB { int v; };
struct Box { B m; };
struct Box2 { NB m; };

B b;
S s;
M5 m5;
H2 hh;
M3 mm;
Box bx;
Box2 b2;
int nc = 0;
int nd = 0;
Box *g () { nc++; return &bx; }
Box2 *h () { nd++; return &b2; }

int main () {
  b.bf = 300;
  printf ("A %d %d\n", b.bf, b.bf);            // 结果与存储同值: 4 4
  s.sf = 300;
  printf ("B %d %d\n", s.sf, s.sf);            // 有符号: -4 -4
  B *bp = &b;
  printf ("C %d\n", (bp->bf = 250));           // 指针基数: 2
  printf ("D %d\n", (hh.inner.bf = 300));      // 嵌套字段: 4
  printf ("E %d\n", (m5.mf = 300));            // 5 位: 12
  int r0 = (b.bf = 300);
  printf ("F %d %d\n", r0, b.bf);              // 4 4
  int r1 = (b.bf = 300) + (m5.mf = 300);
  printf ("G %d %d %d\n", r1, b.bf, m5.mf);     // 16 = 4 + 12
  b.bf = 5;
  printf ("H %d\n", (b.bf = 300));              // 4
  int r2 = (b.bf = 5);
  printf ("I %d %d\n", r2, (b.bf += 4));        // 5, 1
  b.bf = 5;
  printf ("J %d\n", (b.bf -= 7));               // 6
  int k0 = (b.bf = 300);
  int k1 = (b.bf = 300) & 7;
  printf ("K %d %d\n", k0 == (int)b.bf, k1);    // 1 4
  b.bf = 7;
  int l0 = ++b.bf;                              // 定序: 自增必须先于下一次读完成
  int l1 = b.bf;
  printf ("L %d %d\n", l0, l1);                 // 溢出后 0 0
  s.sf = 3;
  int m0 = ++s.sf;
  int m1 = s.sf;
  printf ("M %d %d\n", m0, m1);                 // 有符号溢出后 -4 -4
  b.bf = 0;
  int n0 = b.bf++;
  int n1 = b.bf;
  printf ("N %d %d\n", n0, n1);                 // 后缀交回旧值: 0 1
  mm.a = 1; mm.b = 2; mm.c = 3;
  mm.b += 1;
  printf ("O1 %d %d %d\n", mm.a, mm.b, mm.c);  // 1 3 3
  mm.a += 2;
  printf ("O2 %d %d %d\n", mm.a, mm.b, mm.c);  // 3 3 3
  ++mm.c;
  printf ("O3 %d %d %d\n", mm.a, mm.b, mm.c);  // 3 3 0
  mm.c -= 4;
  printf ("O4 %d %d %d\n", mm.a, mm.b, mm.c);  // 3 3 0
  printf ("P %d %d %d\n", mm.a, mm.b, mm.c);   // 纯赋值后读回: 3 3 0
  mm.a = 1; mm.b = 2; mm.c = 3;
  printf ("P2 %d %d %d\n", mm.a, mm.b, mm.c);  // 1 2 3
  bx.m.bf = 5;
  int q1 = (g ()->m.bf += 4);
  printf ("Q1 %d %d %d\n", q1, bx.m.bf, nc);   // 1 1 1
  int q2 = (g ()->m.bf = 300);
  printf ("Q2 %d %d %d\n", q2, bx.m.bf, nc);   // 4 4 2
  char ch = 0;
  signed char sc = 0;
  short sh = 0;
  printf ("R %d %d %d\n", (ch = 300), (sc = 200), (sh = 70000));   // 44 -56 4464
  return 0;
}
