// 第 18 轮（续 5）: 数组元素 cv 进入 `CxxType::Array`。
// [dcl.array]/1: `const T (*p)[N]` 的元素是 `const T` —— 这一位是数组类型的
// 身份, 不是对象声明处的一个旗标。修前 `CxxType::Array` 只有元素类型与边界,
// 元素 cv 在 `convert_type` 的 `MangleType::Qualified` 臂被丢掉, 于是
// `const int (*)[3]` 与 `int (*)[3]` 在类型层是同一个值 (初始化/绑定/重载都
// 看不出差别)。夹具走真实编译入口, 与 g++ 逐值对照:
//   * 指向 const 元素数组的指针初始化与传参 (`const int (*)[3]`);
//   * 对 `const int (&)[N]` 的绑定 (引用那一层的 to_cv 仍过桥承载);
//   * sizeof 矩阵: 数组对象、其所指数组、元素。
#include <stdio.h>

const int grid[2][3] = {{1, 2, 3}, {4, 5, 6}};

static int
sum_row (const int (*p)[3], int n)
{
  int s = 0;
  for (int i = 0; i < n; i++)
    for (int j = 0; j < 3; j++)
      s += p[i][j];
  return s;
}

static int
sum_ref (const int (&r)[4])
{
  int s = 0;
  for (int i = 0; i < 4; i++)
    s += r[i];
  return s;
}

int
main ()
{
  const int (*p)[3] = grid;
  const int col[4] = {7, 8, 9, 10};
  printf ("%d %d %d %d\n", p[1][2], sum_row (grid, 2), sum_ref (col),
          (int) sizeof (*p));
  printf ("%d %d %d\n", (int) sizeof (grid), (int) sizeof (grid[0]),
          (int) sizeof (grid[0][0]));
  return 0;
}
