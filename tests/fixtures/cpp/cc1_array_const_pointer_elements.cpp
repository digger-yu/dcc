// 第 18 轮（续 5）: `const char *const a[]` —— 元素的顶层 cv 在数组类型上。
// [dcl.array]/1: `int *const a[4]` 的元素是 `int *const`。旧模型把这一位只留在
// 数组对象的符号旗标里, 元素类型是去 cv 的 `const char *`, 于是退化后的指针
// 与形参 `const char *const *` 只在「对象是不是 const」那一轴上才碰巧一致。
// 现在元素 cv 由 `CxxType::Array.cv` 承载, 退化时并进指针的 `to_cv`
// ([conv.array]/1 + [conv.qual]), 与 g++ 逐值对照。
#include <stdio.h>

const char *const names[] = {"alpha", "beta", "gamma", 0};

static int
count (const char *const *p)
{
  int n = 0;
  while (*p)
    {
      n++;
      p++;
    }
  return n;
}

int
main ()
{
  printf ("%d %s %s %c\n", count (names), names[0], names[2], names[1][2]);
  printf ("%d %d\n", (int) sizeof (names), (int) sizeof (names[0]));
  return 0;
}
