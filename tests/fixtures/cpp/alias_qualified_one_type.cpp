// 第 18 轮（续 46）：命名空间作用域别名与限定拼写是**同一个类型**
// ([dcl.typedef]/1 + [temp.type]/1)。
//
// 真源 `gcc/omp-general.h:310-324`: `typedef omp_addr_tokenizer::omp_addr_token
// omp_addr_token;` 之后，命名空间内的声明写类名（`vec<omp_addr_token *>`），
// 命名空间外的声明写别名（同形拼写），`c/c-typeck.cc:15836` 又在
// `using namespace omp_addr_tokenizer;` 下用 `auto_vec<omp_addr_token *, 10>`。
// 三种书写指同一个类型，实例键/特化匹配/重载决议必须给出同一身份。
//
// 修前 dcc 的 `fold_arg` 对裸名别名只在「短名前缀唯一」时折目标：别名在全局、
// 类在命名空间 ⇒ 前缀两票 ⇒ 不折 ⇒ `box<T>` 与 `box<ns::T>` 成了两枚实例
// (实测特化不命中 `0`，且 `va_heap::release (vec<…>*&)` 处引用绑定报
// `cannot bind non-const lvalue reference …`)。
//
// 两编译器逐值相同地打印：
//   spec 7 7        特化 `box<T>` 对两种书写都命中
//   overload 11     重载对：别名实参选 `pick(ns::T)` 而非 `pick(int)`
//   reset 1         `wrap<T>*` 绑进 `reset<ns::T>(wrap<ns::T>*&)` 的形参
#include <cstdio>

namespace ns
{
  struct T
  {
    int a;
    T (int v) : a (v) {}
  };
}

typedef ns::T T;

template <typename X>
struct box
{
  int id () { return 0; }
};

template <>
struct box<T>
{
  int id () { return 7; }
};

int
pick (ns::T)
{
  return 11;
}

int
pick (int)
{
  return 12;
}

template <typename X>
struct wrap
{
  X *p;
};

template <typename X>
void
reset (wrap<X> *&w)
{
  w = 0;
}

int
main ()
{
  box<ns::T> bq;
  box<T> ba;
  printf ("spec %d %d\n", bq.id (), ba.id ());

  T v (3);
  printf ("overload %d\n", pick (v));

  wrap<T> *w = 0;
  reset<ns::T> (w);
  printf ("reset %d\n", w == 0 ? 1 : 0);
  return 0;
}
