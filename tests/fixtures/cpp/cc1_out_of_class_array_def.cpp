// CC1 站 (GCC `gcc/attribs.h:376` + `gcc/attribs.cc:2620` 的真实形状):
//   struct attr_access {
//     static constexpr char mode_names[4][11] = { "none", ... };
//   };
//   constexpr char attr_access::mode_names[][11];
//
// [class.static.data]/2: 类外定义**不重复类型**, 省略最外层边界合法 ——
// 边界 (与元素类型) 由类内声明给出, 定义只补存储与初值。
// #dcc-before: 分类器只跳过**一组**数组后缀, 第二组 `[11]` 落在终结符检查上
// ⇒ 整条类外定义降级 `CppDecl::Opaque` ⇒
// `unsupported opaque declaration:  char attr_access::mode_names[][11];`。
//
// 覆盖三形:
//   1. 类内初值 + 类外省略边界定义 (GCC 那一形, 变量下标 / 整行指针 / sizeof);
//   2. 类外定义自带初值 + 省略边界 (`const char A::names[][3] = { "ab", "cd" };`);
//   3. 类外定义写出完整边界 (`const char A::full[2][2] = {...};`)。
#include <stdio.h>

struct attr_access
{
  static constexpr char mode_names[4][11] = {
    "none", "read_only", "write_only", "read_write"
  };
  static const char names[2][3];
  static const char full[2][2];
};

constexpr char attr_access::mode_names[][11];
const char attr_access::names[][3] = { "ab", "cd" };
const char attr_access::full[2][2] = { { 'x', 'y' }, { 'z', 'w' } };

static int
mode_of (int i)
{
  return i % 4;
}

int
main ()
{
  int i = mode_of (3);
  const char *row = attr_access::mode_names[2];
  printf ("%s|%c%c|%c%c\n", attr_access::mode_names[i],
	  attr_access::names[0][0], attr_access::names[1][0],
	  attr_access::full[0][1], attr_access::full[1][1]);
  printf ("%s %d %d\n", row, (int) sizeof (attr_access::mode_names),
	  (int) sizeof (attr_access::names));
  return attr_access::names[1][0] == 'c' ? 0 : 1;
}
