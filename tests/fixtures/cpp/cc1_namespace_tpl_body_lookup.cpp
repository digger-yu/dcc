// 第 18 轮（续 8）：函数模板实例体的落位必须按**定义点**（不是首次声明点）。
//
// 真源是 GCC `gcc/wide-int.h` 的形状：
//   * `wi::eq_p` 先在命名空间块里**声明**（:578），类外**定义**写在 :2244；
//   * 声明与定义之间又重开了一个 `namespace wi` 块，在其中声明 `eq_p_large`
//     （:2104 / `lts_p_large` :2106 …）；
//   * 定义体里的非限定 `eq_p_large (…)` 按**定义点**查找（[basic.lookup.unqual]，
//     模板定义处的作用域），与使用点无关。
// 使用点可以更早（`early` 与 `eq_p` 的声明在同一个块里）。实例体若按「同名首次
// 出现」（声明）落位，就排在 `eq_p_large` 的声明块之前 —— 体内那句已被改写成
// 限定名 `wi::eq_p_large`，sema 单遍登记还没见到这个命名空间成员，报
// `'eq_p_large' not found in qualified name (完整路径 wi::)`。
// 落位改用**选中候选**（定义）的锚点后两编译器逐值一致。
namespace wi
{
  template <typename T1, typename T2>
  bool eq_p (const T1 &x, const T2 &y);

  template <typename T1, typename T2>
  bool ne_p (const T1 &x, const T2 &y);

  // 使用点在本块内（早于下面的 eq_p_large 声明与 eq_p 的类外定义）
  inline bool early (long a, long b) { return eq_p (a, b); }
}

namespace wi
{
  // 与 wide-int.h:2104 同形：写在「模板声明」之后、「模板定义」之前的新块里
  bool eq_p_large (long a, long b) { return a == b; }
  bool lts_p_large (long a, long b) { return a < b; }
}

// 类外定义（wide-int.h 的写法）；体内非限定名按本处的作用域查找
template <typename T1, typename T2>
bool wi::eq_p (const T1 &x, const T2 &y)
{
  return eq_p_large (x, y);
}

template <typename T1, typename T2>
bool wi::ne_p (const T1 &x, const T2 &y)
{
  return !eq_p (x, y);
}

namespace wi
{
  // 第二层：体内再调另一枚模板实例（被调方必须仍排在它之前）
  inline bool not_less (long a, long b)
  {
    return ne_p (a, b) && !lts_p_large (a, b);
  }
}

#include <stdio.h>

int main ()
{
  printf ("%d %d %d\n", wi::early (3, 3) ? 1 : 0, wi::early (3, 4) ? 1 : 0,
	  wi::not_less (5, 5) ? 1 : 0);
  printf ("%d %d %d\n", wi::not_less (6, 5) ? 1 : 0, wi::not_less (5, 6) ? 1 : 0,
	  wi::eq_p (7L, 7L) ? 1 : 0);
  return 0;
}
