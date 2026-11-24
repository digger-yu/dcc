// CC1 站（c-family/c-common.h 的两条真实形状）:
//   ① `ENUM_BITFIELD(rid) const rid : 16;` 在 C++ 下展开成
//      `enum rid const rid : 16;` —— 具名类型后的**后置 cv** + 位域；
//   ② `extern const struct scoped_attribute_specs x;` 写在完整定义之前 ——
//      [basic.def]/2: extern 且无初值的声明不是定义，不要求类型完整。
#include <stdio.h>

enum rid { RID_MAX = 3 };

struct resword
{
  const char *word;
  enum rid const rid : 16;
  const unsigned int disable : 32;
};

struct later;
extern const struct later table;
struct later
{
  int a;
  int b;
};
const struct later table = { 1, 2 };

int main ()
{
  resword r = { "kw", RID_MAX, 7 };
  printf ("%d %u %d\n", (int) r.rid, r.disable, table.a + table.b);
  return 0;
}
