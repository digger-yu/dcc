// D398 [dcl.init.aggr]/16: **brace elision**（少写的花括号）必须在前端一次性补回去。
//
// 修前的形状分两半，都是红线的样子：
//   * 命名作用域**静默交出错值** —— `T t = {1,2,3}` 实测读出 `t.s.a=1 t.s.b=0 t.c=2`
//     （g++ `1 2 3`）：消费模型是「第 i 格配第 i 枚子句」，于是子句被塞进**外层槽**而不是
//     摊到子对象的叶子上；
//   * 块作用域撞上 `D377` 站立的红线出口（`in-place materialization declined`），
//     即「拒绝 ≠ 实现」。
//
// 修法不在三个消费点（构造轴 / 就地物化 / 数据段折叠）各加一条省略判据，而是在前端把
// 子句**按叶子序摊平并补上括号**：实测同一份形状的显式加括号形式（`{{1,2},3}`）在三个
// 消费点本来就正确，所以补回去之后三处都不需要第二条规则。
//
// 本夹具的牙齿因此不是「值对上了」，而是**分配**：
//   * 尾部不足（`t2 = {1,2}` / `t3 = {1}`）—— 省略吃掉的枚数受剩余子句数限制，缺的格子
//     按 [dcl.init.aggr]/8 补零，而 `t3` 那一形 `1` 归 `s.a` 而**不是**归 `c`；
//   * 三层嵌套（`A3 a1 = {1,2,3,4}`）—— 最里层的 `C3` 吃满 3 枚，`n` 才拿第 4 枚；
//   * 联合体那一侧（[dcl.init.aggr]/1 的唯一例外）—— 子联合体只吃首成员那一格；
//   * 数组成员（`P p = {6,7,8}`）—— 数组吃掉它自己的元素数；
//   * **不参与省略**的那一形（成员自己需要构造）必须继续一枚子句交一条构造，
//     这是反向件：省略规则不许把构造轴的形状一起摊掉。
#include <cstdio>

struct S {
  int a;
  int b;
};
struct T {
  S s;
  int c;
};
T t1 = {1, 2, 3};   // 全省略：s 吃两枚，c 拿第三枚
T t2 = {1, 2};      // c 缺 ⇒ 零初始化
T t3 = {1};         // s.b 与 c 都缺 ⇒ 1 归 s.a（不是归 c）
T t4 = {{1, 2}, 3}; // 显式加括号：与 t1 同值，是本夹具的对照组

struct P {
  int x[2];
  int y;
};
P p1 = {6, 7, 8}; // 数组成员吃掉两枚，y 拿第三枚

union U {
  int i;
  char c;
};
struct V {
  U u;
  int tail;
};
V v1 = {7, 8}; // 子联合体只吃首成员那一格（tail 拿第二枚）

struct C3 {
  int p;
  int q;
  int r;
};
struct B3 {
  C3 m;
  int n;
};
struct A3 {
  B3 k;
  int z;
};
A3 a1 = {1, 2, 3, 4}; // 三层省略：C3 吃满 3 枚，n 拿第 4 枚，z 缺 ⇒ 0

// 反向件（同一条规则的另一侧）：参与省略的是**纯数据槽**，每格吃满它自己的叶子数。
// 「成员自己需要构造」的那一形**不**参与省略（它是「一枚子句交一条构造」），
// 该形状本身另登 —— 实测 `struct H { W w; int k; };  H h = {5, 6};` 在块作用域被
// 当成 ctor 调用而报 `no matching function for call to 'H::H(int, int)'`（g++ 收，
// 因为 H 没有用户构造、仍是聚合），在命名作用域则死在链接期
// `undefined reference to 'W_ctor_complete'`。
struct WW {
  int lo;
  int hi;
};
struct Pair {
  WW a;
  WW b;
};
Pair pr = {1, 2, 3, 4}; // 两格 WW 各吃两枚 ⇒ a={1,2} b={3,4}

int main() {
  printf("t1 %d %d %d\n", t1.s.a, t1.s.b, t1.c);
  printf("t2 %d %d %d\n", t2.s.a, t2.s.b, t2.c);
  printf("t3 %d %d %d\n", t3.s.a, t3.s.b, t3.c);
  printf("t4 %d %d %d\n", t4.s.a, t4.s.b, t4.c);
  printf("p1 %d %d %d\n", p1.x[0], p1.x[1], p1.y);
  // 联合体只读**活动的那一位**（首成员）：其余字节在两个编译器里都是 unspecified。
  printf("v1 %d %d\n", v1.u.i, v1.tail);
  printf("a1 %d %d %d %d %d\n", a1.k.m.p, a1.k.m.q, a1.k.m.r, a1.k.n, a1.z);
  printf("pr %d %d %d %d\n", pr.a.lo, pr.a.hi, pr.b.lo, pr.b.hi);

  // 同一批形状写在**块作用域**里走的是另一条消费点（就地物化），修前那一形是被拒绝的。
  T tb = {1, 2, 3};
  T tc = {1};
  P pb = {6, 7, 8};
  Pair qb = {5, 6, 7, 8};
  printf("local %d %d %d / %d %d %d / %d %d %d / %d %d %d %d\n", tb.s.a, tb.s.b, tb.c, tc.s.a,
         tc.s.b, tc.c, pb.x[0], pb.x[1], pb.y, qb.a.lo, qb.a.hi, qb.b.lo, qb.b.hi);
  return 0;
}
