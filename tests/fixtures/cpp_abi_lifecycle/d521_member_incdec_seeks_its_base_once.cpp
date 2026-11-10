// D521 [expr.pre.incdec]/1 + [expr.ass]/6: **自增/自减的基数只求一次** —— 读旧值与写回说的
// 是同一格，所以「这一格在哪儿」只许问一遍。修前非位域字段走 `lower_field_access` +
// `lower_field_store` 两座，各自叫一次 `lower_member_object` ⇒ 基数带副作用时被求两遍。
// 值两侧全都对，只有调用计数器看得见 ⇒ 这一形修前是**静默**多跑一次副作用。
//
// 修前逐形实测 (dcc 一律 rc=0；G = g++ 真值，D = 修前)：
//   G 行 `++gb ()->m.v`          g++ nc=1  修前 nc=2
//   H 行 `gb ()->m.v ++`         g++ nc=1  修前 nc=2      (后缀同样)
//   I 行 `++gn ()->v`            g++ nc=1  修前 nc=2      (直接成员, 不经过嵌套类)
//   J 行 `++arr [ix ()].v`       g++ ac=1  修前 ac=2      (元素基数带副作用)
//   O 行 前缀 ++ 与 -- 各一次     g++ nc=2  修前 nc=4      (每形各多一遍)
//   同形换成复合赋值 `+= 4` (L 行) 修前就只 1 次 —— `D91` 那一圈本来只求一位基数；
//   纯解引用 `++*cell ()` (K 行) 修前也只 1 次 (`D92` 那一圈)。⇒ 坏的只有成员访问这一格。
//
// 本站不许动的对照格 (修前就对)：
//   A–F 六形 = 基数**没有**副作用的成员自增/自减 (全局 / 指针 / 引用 / 局部对象 / 嵌套字段 /
//     局部嵌套字段)，前缀交回新值、后缀交回旧值，两侧逐字节同。
//   M 行 = 位域那一轨 (本站上一站 `D512` 已走「基数只求一次 + 回读」)；
//   N 行 = `volatile` 字段；P 行 = 成员函数里的 `++this->v`。
//   Q 行 = 前缀结果按值再用 (`* 2`)。
//
// 本站**没有**闭合的两格 (按实测另立)：`D522` (后缀 `x ++` 的结果是 prvalue，却被
// `int&` 形参收下 —— g++ REJ `cannot bind non-const lvalue reference …`，dcc rc=0)、
// `D524` 🔴 (**前缀结果是一枚 lvalue 而 dcc 按值交付** —— `take_ref (++gi)` 里被调方写回
// `x = x + 100`，g++ 交出 `106` 而 dcc 交出 `6`；局部 / 全局 / 字段 / 元素四形同句)。
#include <cstdio>

struct NB { int v; unsigned u : 3; };
struct Box { NB m; int cnt; };
struct Outer { Box inn; int oc; };
struct Deep { NB leaf; int pad; };

Box gbx;
Outer got;
NB gnp;
NB arr[3];
Deep dp;
int ic = 0;
int ac = 0;
volatile int vl = 5;

Box *gb () { ic++; return &gbx; }
NB *gn () { ic++; return &gnp; }
Outer *go () { got.oc++; return &got; }
int ix () { ac++; return 1; }
int *cell () { ac++; return &arr[2].v; }

struct Counter {
  int v;
  int bump () { return ++this->v; }
  int bump_post () { return (this->v ++); }
};
Counter ct;

int main () {
  gbx.m.v = 5; gbx.cnt = 0;
  int a = ++gbx.m.v;
  int a2 = gbx.m.v;
  printf ("A %d %d %d\n", a, a2, gbx.cnt);         // 前缀新值 / 存储: 6 6 0

  gbx.m.v = 5;
  int b = gbx.m.v ++;
  int b2 = gbx.m.v;
  printf ("B %d %d\n", b, b2);                     // 后缀旧值: 5 6

  gbx.m.v = 5;
  NB *p = &gbx.m;
  int c = ++p->v;
  int c2 = p->v --;
  printf ("C %d %d %d\n", c, c2, gbx.m.v);         // 指针基数: 6 6 5

  gbx.m.v = 5;
  NB& r = gbx.m;
  int d = ++r.v;
  int d2 = (r.v ++);
  printf ("D %d %d %d\n", d, d2, gbx.m.v);         // 引用基数: 6 6 7

  NB loc; loc.v = 5;
  int e = ++loc.v;
  int e2 = loc.v ++;
  printf ("E %d %d %d\n", e, e2, loc.v);           // 局部对象: 6 6 7

  dp.leaf.v = 5; dp.pad = 0;
  int f = ++dp.leaf.v;
  int f2 = dp.leaf.v ++;
  printf ("F %d %d %d\n", f, f2, dp.leaf.v);       // 嵌套字段: 6 6 7

  gbx.m.v = 5; gbx.cnt = 0; ic = 0;
  int g = ++gb ()->m.v;
  int g3 = gbx.m.v;
  printf ("G %d %d %d\n", g, g3, ic);              // 副作用基数只求一次: 6 6 1

  gbx.m.v = 5; gbx.cnt = 0; ic = 0;
  int h = gb ()->m.v ++;
  int h2 = gbx.m.v;
  printf ("H %d %d %d\n", h, h2, ic);              // 后缀同样: 5 6 1

  gnp.v = 5; ic = 0;
  int i = ++gn ()->v;
  int i2 = gnp.v;
  printf ("I %d %d %d\n", i, i2, ic);              // 直接成员 (不经过嵌套类): 6 6 1

  arr[0].v = 5; arr[1].v = 7; arr[2].v = 9; ac = 0;
  int j = ++arr[ix ()].v;
  int j2 = arr[1].v;
  printf ("J %d %d %d\n", j, j2, ac);              // 元素基数: 8 8 1

  arr[0].v = 5; arr[1].v = 7; arr[2].v = 9; ac = 0;
  int k = ++*cell ();
  int k2 = arr[2].v;
  printf ("K %d %d %d\n", k, k2, ac);              // 纯解引用那一圈 (修前就对): 10 10 1

  gbx.m.v = 5; gbx.cnt = 0; ic = 0;
  int l = gb ()->m.v + 0;
  int l2 = (gb ()->m.v += 4);
  int l3 = gbx.m.v;
  printf ("L %d %d %d %d\n", l, l2, l3, ic);       // 复合赋值那一圈 (修前就对): 5 9 9 2

  gbx.m.u = 2; gbx.cnt = 0; ic = 0;
  int m = ++gb ()->m.u;
  int m2 = gbx.m.u;
  printf ("M %d %d %d\n", m, m2, ic);              // 位域那一轨 (D512 已对): 3 3 1

  vl = 5;
  int n = ++vl;
  int n2 = vl --;
  printf ("N %d %d %d\n", n, n2, vl);              // volatile 字段: 6 6 5

  got.inn.m.v = 5; got.inn.cnt = 0; got.oc = 0;
  int o = ++go ()->inn.m.v;
  int o2 = go ()->inn.m.v ++;
  int o3 = got.inn.m.v;
  int o4 = got.inn.cnt;
  printf ("O %d %d %d %d %d\n", o, o2, o3, o4, got.oc);   // 嵌套链两形: 6 6 7 0 2

  ct.v = 5;
  int pp = ct.bump ();
  int pp2 = ct.bump_post ();
  printf ("P %d %d %d\n", pp, pp2, ct.v);          // 成员函数里 this->v: 6 5 7

  gbx.m.v = 5; gbx.cnt = 0;
  int q = (++gbx.m.v) * 2;
  printf ("Q %d %d\n", q, gbx.m.v);                // 前缀结果按值再用: 12 6

  gbx.m.v = 5; ic = 0;
  int s1 = ++gb ()->m.v;
  int s2 = gb ()->m.v;
  int s3 = --gb ()->m.v;
  int s4 = gbx.m.v;
  printf ("S %d %d %d %d %d\n", s1, s2, s3, s4, ic);      // ++ 与 -- 各一次: 6 6 5 5 2
  return 0;
}
