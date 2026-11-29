// 第 18 轮（续 40）: 成员函数模板显式特化的**惰性拉前**停在同名的已处理 decl 上。
//
// 真源 `gcc/cgraph.h:2153-2158`（GCC 15.3.0）:
//
//   template <>
//   template <>
//   inline bool
//   is_a_helper <cgraph_node *>::test (symtab_node *p)
//   { return p && p->type == SYMTAB_FUNCTION; }
//
// 而 `gcc/gimple.h:968` 起已有 40+ 处同形的 `is_a_helper <X *>::test`，且
// `gcc/cgraph.h:1344` 的 `cgraph_node::get` 成员体在**更早的位置**就请求了
// `dyn_cast <cgraph_node *>` —— dcc 在 sema 构建这枚实例体时，类作用域里还没有
// `cgraph_node *` 的显式特化。
//
// sema 的 lazy 拉前链本来会用错误串里的成员名 `test` 拉前尚未处理的 MemberFn；
// 但它在 `fn_decl_index["test"]` 里取的是「**第一枚不等于当前 decl**」，再拿
// `filter` 去掉已处理者 —— 表头那枚 `gimple.h` 的特化早已处理，于是结果被清空，
// 报 `no target`，`cgraph.h` 的显式特化永远够不着，最终
// `undeclared tpl static access: test`。
//
// 夹具按真源摆出同形: 先于使用点的若干特化（= gimple.h 那批）已处理，
// 使用点（`Early::get` 的成员体）提前实例化 `dyn_cast <Base *>`，真正的特化
// 写在**使用点之后**（= cgraph.h:2153）。两编译器都打印 `1 1 2 3`。

#include <stdio.h>

template <typename T>
struct is_a_helper
{
  template <typename U>
  static bool test (U *p);
};

template <typename T, typename U>
inline bool
is_a (U *p)
{
  return is_a_helper<T>::test (p);
}

template <typename T, typename U>
inline T
dyn_cast (U *p)
{
  return is_a <T> (p) ? static_cast <T> (p) : nullptr;
}

struct Base;
struct Other1 { int v; };
struct Other2 { int v; };
struct Other3 { int v; };

// 先于使用点的特化（对应 `gcc/gimple.h:968` 起那一批）—— 会在主循环里先处理。
template <>
template <>
inline bool
is_a_helper<Other1 *>::test (Other1 *p)
{
  return p->v == 1;
}

template <>
template <>
inline bool
is_a_helper<Other2 *>::test (Other2 *p)
{
  return p->v == 2;
}

template <>
template <>
inline bool
is_a_helper<Other3 *>::test (Other3 *p)
{
  return p->v == 3;
}

// 使用点：成员体里的 `dyn_cast <Base *>` 在定义点就要求实例化，而 `Base` 的
// 显式特化还排在后面（真源 `gcc/cgraph.h:1344` 的 `cgraph_node::get` 同形）。
struct Early
{
  Base *get (Base *b) { return dyn_cast <Base *> (b); }
};

struct Base { int x; };

// 使用点之后才出现的显式特化（真源 `gcc/cgraph.h:2153`）。
template <>
template <>
inline bool
is_a_helper<Base *>::test (Base *p)
{
  return p->x == 0;
}

int main ()
{
  Early e;
  Base b = { 0 };
  Other1 o1 = { 1 };
  Other2 o2 = { 2 };
  Other3 o3 = { 3 };
  // Base 的特化: `x == 0` 时命中，`dyn_cast` 因此返回非空 —— 判据同时钉住
  // 「调用解析到使用点之后才登记的那枚成员函数」与它的运行期取值。
  int r1 = e.get (&b) != nullptr ? 1 : 0;
  int r2 = is_a_helper<Other1 *>::test (&o1) ? 1 : 0;
  int r3 = is_a_helper<Other2 *>::test (&o2) ? 2 : 0;
  int r4 = is_a_helper<Other3 *>::test (&o3) ? 3 : 0;
  printf ("%d %d %d %d\n", r1, r2, r3, r4);
  return 0;
}
