// D626 / GCC tree.h: 显式（全）特化的**类外成员定义**若用全称书写
// (`wi::ints_for<wi::blob, wi::VAR_PRECISION>::zero`), 而特化声明本身在
// `namespace wi` 内用裸名书写 (`template <> struct ints_for<blob, VAR_PRECISION>`),
// 两侧须解析到**同一个**特化实体。
//
// GCC 的 `wi::ints_for<T, VAR_PRECISION>` 在 `wide-int.h` 里是「返回 hwi_with_prec」的
// **偏特化**; `tree.h` 再用一个**显式全特化**把它的 `zero` 改成「返回另一种类型」。
// 类外定义必须落到显式全特化身上; 若错挂到偏特化, 返回类型就成了 hwi_with_prec,
// 而函数体按显式全特化的返回类型写 (`int`) —— 二者不一致 → dcc 报 E0500
// (形如 gcc/tree.h 里的 `tree_node* → hwi_with_prec`)。
//
// 本夹具把这张「裸名声明 vs 全称定义 + 枚举量 NTTP」的关系压缩成最小可编译形态,
// 同时覆盖两处归一: (1) 类模板实参 `blob` 的限定符补齐 (`blob` vs `wi::blob`),
// (2) 非类型实参枚举量 `VAR_PRECISION` 折叠成其值 (`VAR_PRECISION` vs `NonType(1)`)。
// g++ 与 dcc 都须干净编译、链上、输出 `ok 8`。
#include <cstdio>

namespace wi {
  enum precision_type { FLEXIBLE_PRECISION = 0, VAR_PRECISION = 1, INL_CONST_PRECISION = 2, CONST_PRECISION = 3 };
  struct hwi_with_prec { int p; };
  struct blob { int v; };

  // 主模板
  template <typename T, precision_type = VAR_PRECISION> struct ints_for {
    static int zero (const T &) { return 0; }
  };

  // VAR_PRECISION 偏特化 (返回 hwi_with_prec)
  template <typename T>
  struct ints_for<T, VAR_PRECISION> {
    static hwi_with_prec zero (const T &);
  };

  // 显式（全）特化 (返回 int —— 与偏特化不同, 用来逼出匹配错位): 裸名书写
  template <>
  struct ints_for<blob, VAR_PRECISION> {
    static int zero (const blob &);
  };
}

// 类外成员定义用全称书写 (tree.h 形状) —— 必须解析到上面的显式全特化。
inline int
wi::ints_for<wi::blob, wi::VAR_PRECISION>::zero (const wi::blob &x)
{
  return x.v + 1;
}

int
call_zero (const wi::blob &t)
{
  return wi::ints_for<wi::blob, wi::VAR_PRECISION>::zero (t);
}

int
main ()
{
  wi::blob b;
  b.v = 7;
  printf ("ok %d\n", call_zero (b));
  return 0;
}
