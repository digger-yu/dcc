// 第 18 轮（续 40）: using 声明经**成员 typedef/别名**解析基类名。
//
// 真源 `gcc/int-vector-builder.h:31-39`（GCC 15.3.0）:
//
//   template<typename T>
//   class int_vector_builder : public vector_builder<T, poly_uint64,
//                                                   int_vector_builder<T> >
//   {
//     typedef vector_builder<T, poly_uint64, int_vector_builder> parent;
//     friend class vector_builder<T, poly_uint64, int_vector_builder>;
//
//   public:
//     ...
//     using parent::new_vector;
//
// [namespace.udecl]/3 + [dcl.typedef]/1: using 声明的嵌套名限定符不一定是基类的
// **直接拼写** —— 派生类里的成员 typedef/别名只要展开到某个直接基类类型即可。
// dcc 修前只按符号**名字**与 `info.bases` 比对: 别名 `parent` 与实例名
// `__dcc_template_vector_builder_…` 永不相等，报
// `base class 'parent' not found for using declaration`。
//
// 夹具把三种书写都摆出来（都复用同一条解析真源）:
//   * `tree_builder`  ：具体派生类 + `typedef` 基类别名（与真源同形，基类成员
//                       protected）；
//   * `int_builder<T>`：类模板派生类 + `typedef` 基类别名（真源
//                       `int_vector_builder<T>` 同形）；
//   * `alias_builder<T>`：类模板派生类 + C++11 `using parent = …;` 别名。

#include <stdio.h>

template <typename T, typename Shape, typename Derived>
struct vector_builder
{
  vector_builder () : m_nelts (0), m_npatterns (0), m_nelts_per_pattern (0) {}

protected:
  // 真源 `gcc/vector-builder.h:143`：protected 非静态成员，只有派生类作用域
  // （`using parent::new_vector;` 之后）可以调用。
  void new_vector (unsigned long n, unsigned int np, unsigned int npp)
  {
    m_nelts = n;
    m_npatterns = np;
    m_nelts_per_pattern = npp;
  }

public:
  unsigned long m_nelts;
  unsigned int m_npatterns;
  unsigned int m_nelts_per_pattern;
};

class tree_builder : public vector_builder<int, int, tree_builder>
{
  typedef vector_builder<int, int, tree_builder> parent;

public:
  tree_builder () : m_type (0) {}

  using parent::new_vector;

  int build (int type)
  {
    new_vector (11, 2, 3);
    m_type = type;
    return (int) m_nelts;
  }

  int m_type;
};

template <typename T>
class int_builder : public vector_builder<T, unsigned long, int_builder<T> >
{
  typedef vector_builder<T, unsigned long, int_builder<T> > parent;

public:
  int_builder () : m_first (0) {}

  using parent::new_vector;

  T go (T first)
  {
    m_first = first;
    new_vector (21, 3, 4);
    return m_first + (T) this->m_nelts;
  }

  T m_first;
};

// 同一判据的 C++11 别名声明一形：`using parent = …;` 也进类作用域的 TypeAlias
// 表（parser 记结构化模板名 + 实参表，续 39 修）。
template <typename T>
struct alias_builder : vector_builder<T, int, alias_builder<T> >
{
  using parent = vector_builder<T, int, alias_builder<T> >;

  using parent::new_vector;

  T go (T first)
  {
    new_vector (31, 5, 6);
    return first + (T) this->m_nelts;
  }
};

int main ()
{
  tree_builder tb;
  int a = tb.build (7);
  int_builder<long> ib;
  long b = ib.go (5);
  alias_builder<int> ab;
  int c = ab.go (4);
  printf ("%d %ld %d %d\n", a, b, c, tb.m_type);
  return 0;
}
