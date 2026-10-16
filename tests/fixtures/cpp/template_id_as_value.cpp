// D71 交叉夹具: template-id 出现在**非调用位** (作函数指针值) 的推导与分派。
//
// 缺陷形状: libcpp `identifiers.cc` 首错 —— `table->alloc_node =
// alloc_node<cpp_hashnode>;` 把一个函数模板特化**当函数指针值**赋给字段。此前
// native walker 只在调用位 (`Call` 分支) 把 template-id 单态化并改写成 C 链接名,
// 值位的 `TemplateIdent` 原样落到 sema 的普通标识符查找 -> `undeclared template
// identifier`。本夹具覆盖值位的多种真实形态, 并让每个特化经**实际间接调用**参与
// 取值, 确保改写后的函数指针确实指向正确特化 (而非静默错值)。
//
// 与 `g++ -std=c++20` 逐字节比对 stdout。
#include <cstdio>

// 函数模板: 返回 sizeof(Node) 并写进 table[0], 便于观察调用命中了哪个特化。
template <typename Node>
static int
alloc_node (int *table)
{
  table[0] = (int) sizeof (Node);
  return table[0];
}

// 形态 1: 赋给结构体里的函数指针字段 (identifiers.cc 原形)。
struct htab
{
  int (*alloc_node) (int *);
};

// 形态 2: 值位 template-id 作非模板函数的实参 (函数指针参数)。
static int
apply (int (*fn) (int *), int *buf)
{
  return fn (buf);
}

int
main ()
{
  // 形态 1: 字段赋值 + 间接调用。sizeof(char)=1, sizeof(long)=8。
  htab t;
  int a[4] = { 0, 0, 0, 0 };
  t.alloc_node = alloc_node<char>;
  int r1 = t.alloc_node (a);
  int r2 = a[0];

  htab u;
  int b[4] = { 0, 0, 0, 0 };
  u.alloc_node = alloc_node<long>;
  int r3 = u.alloc_node (b);
  int r4 = b[0];

  // 形态 2: 局部函数指针变量赋值 + 调用。sizeof(short)=2。
  int (*fp) (int *) = alloc_node<short>;
  int c[4] = { 0, 0, 0, 0 };
  int r5 = fp (c);
  int r6 = c[0];

  // 形态 3: 值位 template-id 直接作另一函数的实参。sizeof(double)=8。
  int d[4] = { 0, 0, 0, 0 };
  int r7 = apply (alloc_node<double>, d);
  int r8 = d[0];

  printf ("%d %d %d %d %d %d %d %d\n", r1, r2, r3, r4, r5, r6, r7, r8);
  // res = 1+1+8+8 + 2+2 + 8+8 = 38
  int res = r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8;
  printf ("res=%d\n", res);
  return res == 38 ? 0 : 1;
}
