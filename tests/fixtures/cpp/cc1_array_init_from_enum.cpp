// 第 18 轮（续 24）：局部 `const enum` 数组的聚合初值。
//
// 真源 `c/c-decl.cc:7651`（`grokdeclarator`）里的
// `const enum c_declspec_word ignored_quals_list[] = { cdw_const, ... };`。
// 修前 dcc 报
// `cannot convert 'c_declspec_word' to 'const c_declspec_word[6]' in initialization`。
//
// 根因：花括号表在 `build_expr` 里按**首元素**定型（`CxxExpr::InitList` 的
// 类型取第一枚子句），于是整枚列表被当成一枚 `c_declspec_word` 交给声明的
// 隐式转换判据；枚举源那一支不认「数组目的」，硬拒。`int` 元素数组不触发
// 只因为它不是枚举源 —— 数组目的本来就不该进标量转换判据。
//
// 夹具同时钉住：无界数组按初值定界（`sizeof` = 6 * 4）、按下标取值、
// 以及显式边界 + 非 const 的另一形。两编译器逐值相同：`4 0 24 36`。
#include <stdio.h>

enum c_declspec_word {
  cdw_typespec, cdw_storage_class, cdw_attributes, cdw_typedef,
  cdw_explicit_signed, cdw_deprecated, cdw_default_int, cdw_long,
  cdw_long_long, cdw_short, cdw_signed, cdw_unsigned, cdw_complex,
  cdw_inline, cdw_noreturn, cdw_thread, cdw_const, cdw_volatile,
  cdw_restrict, cdw_atomic, cdw_saturating, cdw_alignas,
  cdw_address_space, cdw_gimple, cdw_rtl, cdw_number_of_elements
};

static int
quals_hit (int q)
{
  const enum c_declspec_word ignored_quals_list[] =
    {
      cdw_const, cdw_volatile, cdw_restrict, cdw_address_space,
      cdw_atomic, cdw_number_of_elements
    };
  for (int i = 0; i < 6; ++i)
    if ((int) ignored_quals_list[i] == q)
      return i;
  return -1;
}

static int
list_bytes ()
{
  const enum c_declspec_word a[] =
    { cdw_const, cdw_volatile, cdw_restrict, cdw_address_space,
      cdw_atomic, cdw_number_of_elements };
  return (int) sizeof (a);
}

static int
explicit_bound_sum ()
{
  enum c_declspec_word w[3] = { cdw_const, cdw_volatile, cdw_typedef };
  int s = 0;
  for (int i = 0; i < 3; ++i)
    s += (int) w[i];
  return s;
}

int
main ()
{
  printf ("%d %d %d %d\n", quals_hit (cdw_atomic), quals_hit (cdw_const),
          list_bytes (), explicit_bound_sum ());
  return 0;
}
