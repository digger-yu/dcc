// 第 18 轮（续 29）：两条同名枚举量的块作用域匿名枚举声明
//
// [basic.scope.block]/2：两个不同块作用域里的匿名枚举各有自己的枚举量 ——
// 名字相同也互不相干。GCC `c-family/c-pragma.cc` 的两个函数正是这样写的：
//   enum { set, push, pop } action;        // 诊断 pragma 那个函数
//   enum { bad, push, pop } action = bad;  // handle_pragma_visibility
// dcc 过去把块作用域定义拉平到 TU 作用域：第二条枚举的 `push` / `pop` 与第一
// 条同名，守卫按名一律拒（`名字 push 已被占用, 拉平作用域后会按名挑错定义`），
// 整条语句降级 OpaqueStmt（`c-family/c-pragma.cc` 首错）。
//
// 修后：与已提升的枚举量相撞的定义按 [basic.scope.block] **就地**留在所在块，
// 由 sema 在块作用域里登记（枚举量随块弹出），两枚枚举各自完整、互不串味。
// 两编译器逐值相同（`0 1 2 0 1 2`，rc=0）。
#include <stdio.h>

static int
diagnostic_action (int k)
{
  enum { set, push, pop } action = set;
  if (k == 1)
    action = push;
  else if (k == 2)
    action = pop;
  return action;
}

static int
visibility_action (int k)
{
  enum { bad, push, pop } action = bad;
  if (k == 1)
    action = push;
  else if (k == 2)
    action = pop;
  return action;
}

int
main ()
{
  printf ("%d %d %d %d %d %d\n",
	  diagnostic_action (0), diagnostic_action (1), diagnostic_action (2),
	  visibility_action (0), visibility_action (1), visibility_action (2));
  return 0;
}
