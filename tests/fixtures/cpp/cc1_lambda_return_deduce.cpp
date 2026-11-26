// 第 18 轮（续 36）：`&&` / `||` 的结果类型与 auto 返回类型推导的 `bool` 分支
//
// 真源 `gcc/c-family/c-opts.cc:1029`（GCC 15.3 原形）：
//   auto deprecated_in = [&](enum cxx_dialect d)
//   {
//     if (OPTION_SET_P (warn_deprecated)) return !!warn_deprecated;
//     return (warn_deprecated && cxx_dialect >= d);
//   };
// 两枚 return 在 g++ 那里都推出 `bool`。dcc 的 sema 曾把 `&&` / `||` 的结果记成
// `int`（与比较运算符共用 `relational_result_type`），而降级层的
// `lower_logical_and` / `lower_logical_or` 交出的**一直**是 `bool`（native 的
// `infer_expr_ty` / `binop_ty` 也按 `bool` 记）。于是 `deduce_ret_from_body` 把
// `Bool` 与 `Integer{32,signed}` 判成不同分支而硬拒。
//
// [dcl.spec.auto]/9 要求多枚 return 推出**同一个**类型 —— `bool` 与 `int` 混用是
// ill-formed（g++ 15.3 逐字：inconsistent types 'bool' and 'int' deduced），
// 所以修法是把 `&&` / `||` 的结果类型改正为 `bool`，而不是做算术归并。
// 本夹具按 GCC 原形覆盖 lambda / 类 `operator()` / auto 函数三形。
#include <stdio.h>

static int warn_deprecated;
static int cxx_dialect;

struct deprecated_in_fn
{
  int flag;

  bool
  operator() (int d)
  {
    if (flag)
      return !!flag;
    return (flag && d >= 14);
  }
};

auto
free_deprecated_in (int flag, int d)
{
  if (flag)
    return !!flag;
  return (flag && d >= 14);
}

int
main (void)
{
  auto deprecated_in = [&] (int d)
  {
    if (warn_deprecated)
      return !!warn_deprecated;
    return (warn_deprecated && cxx_dialect >= d);
  };

  int r = 0;
  warn_deprecated = 0;
  cxx_dialect = 12;
  r = r * 10 + deprecated_in (14);          /* 0 */
  warn_deprecated = 1;
  r = r * 10 + deprecated_in (14);          /* 1 */
  cxx_dialect = 20;
  r = r * 10 + deprecated_in (18);          /* 1 */

  deprecated_in_fn f0 = { 0 };
  deprecated_in_fn f1 = { 1 };
  r = r * 10 + f0 (20);                     /* 0 */
  r = r * 10 + f1 (20);                     /* 1 */

  r = r * 10 + free_deprecated_in (0, 20);  /* 0 */
  r = r * 10 + free_deprecated_in (1, 20);  /* 1 */

  auto either = [] (int a, int b)
  {
    if (a)
      return !!a;
    return (a || b);
  };
  r = r * 100 + (either (0, 0) * 10 + either (1, 0));   /* 01 */

  printf ("%d\n", r);
  return r == 11010101 ? 0 : 1;
}
