// D516 夹具（g++ 逐值）—— **元素位要的不只是「问」，还要「交」**。
//
// [dcl.init.aggr]/7: 聚合的每个元素位都是一次**拷贝初始化**。`D491` 那一站发现
// 「纯数据聚合的叶子写端不在 sema」（块作用域归 `lower_ir::emit_agg_place`，命名作用域归
// `native::cpp_static_initializer`），于是在声明圈沿槽表补了一次可行性问 ——
// 但那是 [`Sema::reject_scalar_dest_ask_only`]：**只问不改写**。判据放行之后，写端拿到的
// 还是源对象本身，于是带 `operator int` 的源交进标量叶子时，写进去的是**对象自己的位**
// （本站实测修前 D/E/F/G/H 五行读出**同一个** `-496854568` —— 同一枚地址的数量级；
// I 那格更坏，`char` 元素只截到地址的低字节 `-40`）。两侧 rc 全 0 = 🔴。
//
// 落地是**两处交付**，共用同一座出口（不在写端新建转换判据）：
//   1. 列表那一条路：`deliver_data_list_init` 沿槽表递归，叶子交回
//      [`Sema::coerce_scalar_dest`]（类目的交回 [`Sema::coerce_to`] 那条既有轴）。
//   2. 单枚子句那一形（`W w { q }`）：parser 的 `list_init_expr` 把「单枚花括号子句」与
//      圆括号实参折成同一枚 `Call`（`D405`/`D406`），于是它走的是**构造决议**那条路，
//      根本进不了上面那条递归。它落在「没有可收下的构造 ⇒ `Construct{ctor: None}`、
//      写端按聚合逐成员搬字节」那一支 —— `plan_ctor_args` 的 `ctor == None` 那一支
//      现在也沿同一张槽表交付（`deliver_aggregate_slot_args`）。
//   ⇒ 修前 E（两枚子句，走 `InitList`）坏而 A（一枚标量子句）对，D（一枚类别名子句）坏 ——
//     坏法按**子句数**分岔，正是「两路只修一路」的形状。
//
// 三条**不许动**的界：源与目的同型时不交付（A/B/C/J 修前就对，形状也不许换）；
// 数组目的与引用目的不改（`char b[4] = { "abc" }` 那一形归「字符串交数组」那条轴，
// 本件不放）；子句表一个没变时原样退回同一个节点。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致；括号里是本站修前的读数):
//   A 5            `W w1 { 5 }` —— 单枚标量子句（修前就对）
//   B 5            `W w2 = { 5 }` —— 拷贝列表
//   C 6 7          `T2 t1 { 6, 7 }` —— 两枚标量子句（修前就对）
//   D 5            `W w3 { q }` —— **单枚类别名子句**（修前 `-496854568`）
//   E 5 8          `T2 t2 { q, 8 }` —— `InitList` 那一路的元素位（修前 `-496854568 8`）
//   F 5 2          `int arr[2] = { q, 2 }` —— 数组元素位（修前 `-496854568 2`）
//   G 5 9          `Out o { q, 9 }` —— 子聚合那一层继续递归（修前 `-496854568 9`）
//   H 5            `LB l { q }` —— 目的换 `long`：交的是转换后的值，不是对象宽字节（修前 `-496854568`）
//   I 1 5 0        `char buf[3] = { 1, q }` —— 窄目的必须截到目的宽度（修前 `1 -40 0`）
//   J 9            `PP pp { &gi }` —— 指针槽（修前就对）
#include <cstdio>

struct Q {
  operator int () const { return 5; }
};

struct W {
  int v;
};

struct T2 {
  int a;
  int b;
};

struct Out {
  W in;
  int k;
};

struct PP {
  int *p;
};

struct LB {
  long l;
};

int gi = 9;

int main () {
  Q q;
  W w1 { 5 };
  printf ("A %d\n", w1.v);
  W w2 = { 5 };
  printf ("B %d\n", w2.v);
  T2 t1 { 6, 7 };
  printf ("C %d %d\n", t1.a, t1.b);
  W w3 { q };
  printf ("D %d\n", w3.v);
  T2 t2 { q, 8 };
  printf ("E %d %d\n", t2.a, t2.b);
  int arr[2] = { q, 2 };
  printf ("F %d %d\n", arr[0], arr[1]);
  Out o { q, 9 };
  printf ("G %d %d\n", o.in.v, o.k);
  LB l { q };
  printf ("H %d\n", (int) l.l);
  char buf[3] = { 1, q };
  printf ("I %d %d %d\n", buf[0], buf[1], buf[2]);
  PP pp { &gi };
  printf ("J %d\n", *pp.p);
  return 0;
}
