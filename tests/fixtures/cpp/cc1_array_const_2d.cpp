// 第 18 轮（续 5）: `const char a[2][3]` 的多层元素 cv。
// [dcl.array]/1: 多维数组的每一层各带自己那一层元素的 cv —— 外层元素是
// `const char[3]` (数组自身没有顶层 cv), 内层元素才是 `const char`。
// 夹具同时钉住: 下标读出的 char 值、数组/行/元素的 sizeof, 以及按行绑到
// `const char (&)[3]` 的引用 (元素 cv 过桥进引用的 to_cv)。
#include <stdio.h>

const char grid[2][3] = {{'a', 'b', 'c'}, {'d', 'e', 'f'}};

static int
row_sum (const char (&r)[3])
{
  return (int) r[0] + (int) r[1] + (int) r[2];
}

int
main ()
{
  printf ("%c%c%c %d\n", grid[0][0], grid[1][2], grid[1][1], row_sum (grid[1]));
  printf ("%d %d %d\n", (int) sizeof (grid), (int) sizeof (grid[0]),
          (int) sizeof (grid[1][0]));
  return 0;
}
