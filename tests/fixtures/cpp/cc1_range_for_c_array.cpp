// 第 18 轮（续 31）：内建 C 数组上的 range-based for（task #24）
//
// 真源 `gcc/attribs.cc`:
//   static array_slice<const scoped_attribute_specs *const> attribute_tables[2];
//   for (auto scoped_array : attribute_tables)          // 类元素的 C 数组
//     for (auto scoped_attributes : scoped_array)       // 类自己的 begin()/end()
// 以及 `for (auto x : ignored_attributes_table)` 之外的二维/成员数组形状。
//
// [stmt.for]/1 的数组情形是 `auto &&__range = expr; auto __begin = __range;
// auto __end = __range + N;` —— `__range` 是 `T (&)[N]`, 两个边界都落在**元素
// 指针**上。此前 dcc 在 sema 里整臂拒绝 (`begin/end lowering not implemented`),
// 因为对 `T (&)[N]` 做 `+ k` 会按 `sizeof (T[N])` 缩放（引用在 ABI 层是
// `T (*)[N]`）。现在边界写成 `&__range[0]` / `&__range[N]`, 步长取元素类型。
//
// 第 18 轮（续 33）: `for (auto x : a)` / `for (auto &x : a)` 两形 —— 循环变量的
// 书写类型是 `auto`，元素类型由 `*__begin` 推导（与显式 `int` 同解）。
//
// 本夹具同时钉住：
//   * 一维 `int[3]` 的按值 / 引用两种循环变量（显式 `int` 与 `auto` 各一形）；
//   * 二维 `int[2][3]` 的 `auto &row`（元素是 `int[3]`, 按行宽 12 步进）；
//   * 结构体元素的 C 数组按值 / const 引用迭代；
//   * 成员数组 `b.v` 与函数局部 `static` 数组；
//   * 类自己的 begin()/end() range-for（行为必须与本轮之前逐字一致）。
#include <stdio.h>

struct spec
{
  const char *name;
  int min_length;
};

/* 类比 `array_slice<T>`: 类范围由成员 begin()/end() 提供。 */
struct spec_slice
{
  const spec *m_arr;
  unsigned m_size;

  const spec *begin () const { return m_arr; }
  const spec *end () const { return m_arr + m_size; }
};

/* 类比 `scoped_attribute_specs`: 自身是 C 数组的元素, 又是类范围的基数。 */
struct scoped
{
  const char *ns;
  spec_slice attributes;
};

static const spec gnu_specs[] = { { "aligned", 1 }, { "noreturn", 0 } };
static const spec c_specs[] = { { "packed", 1 } };
static scoped attribute_tables[2] = {
  { "gnu", { gnu_specs, 2 } },
  { "c", { c_specs, 1 } },
};

struct box
{
  int v[3];
};

static int sum_1d (void)
{
  int a[3] = { 1, 2, 3 };
  int s = 0;
  for (auto x : a) /* for (auto x : a): 循环变量按值拷贝 */
    s += x;
  return s;
}

static int double_in_place (void)
{
  int a[3] = { 1, 2, 3 };
  for (auto &x : a) /* for (auto &x : a): 改写必须落回 a 本体 */
    x *= 2;
  return a[0] * 100 + a[1] * 10 + a[2];
}

static int sum_2d (void)
{
  int m[2][3] = { { 1, 2, 3 }, { 4, 5, 6 } };
  int s = 0;
  for (auto &row : m)
    {
      row[0] += 10; /* 行是左值, 改写必须落回 m 本体 */
      for (int x : row)
	s += x;
    }
  return s * 1000 + m[0][0] * 100 + m[1][0];
}

static int sum_structs (void)
{
  box b = { { 4, 5, 6 } };
  int s = 0;
  for (int x : b.v)
    s += x;
  for (auto e : attribute_tables)
    for (const spec &sp : e.attributes)
      s += sp.min_length;
  return s;
}

static int sum_const_and_static (void)
{
  static int sv[2] = { 10, 20 };
  const int ca[2] = { 7, 8 };
  const spec all[] = { { "x", 5 }, { "y", 6 } };
  int s = 0;
  for (auto x : sv)
    s += x;
  for (int x : ca)
    s += x;
  for (const auto &sp : all)
    s += sp.min_length;
  return s;
}

int main (void)
{
  printf ("%d %d %d %d %d\n", sum_1d (), double_in_place (), sum_2d (),
	  sum_structs (), sum_const_and_static ());
  return 0;
}
