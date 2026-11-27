// 第 18 轮（续 39）: 成员函数体内以基类限定名调用非静态成员函数。
//
// 真源 `gcc/tree-vector-builder.h:79-84`（GCC 15.3.0，同族
// `gcc/rtx-vector-builder.h:82-88`）:
//
//   inline void
//   tree_vector_builder::new_vector (tree type, unsigned int npatterns,
//                                    unsigned int nelts_per_pattern)
//   {
//     m_type = type;
//     parent::new_vector (TYPE_VECTOR_SUBPARTS (type), npatterns,
//                         nelts_per_pattern);
//   }
//
// `parent` 是 `tree_vector_builder` 的 typedef
// (`typedef vector_builder<tree, tree, tree_vector_builder> parent;`)，
// [class.mfct.non-static]/2 规定成员函数体内以本类/基类的限定名写非静态成员
// 调用时，它等价于 `this->parent::new_vector (...)`（隐式 this），并不是
// [expr.prim.id.qual]/2 的「无对象使用」。
//
// dcc 修前在 sema 的 `TplStaticAccess` 臂把这一形当成 D270 硬拒:
// `cannot use member function 'vector_builder::new_vector' without an object`；
// 类模板派生类的 `using parent = B<T>;` 还额外因别名表只记调试串而查不到模板名。
// 夹具把两层都摆出来:
//   * `tree_builder`：具体派生类 + typedef 基类别名 + 类外成员定义
//     （与真源 `tree_vector_builder` 同形，基类成员是 protected）；
//   * `holder<T>`：类模板派生类 + using 基类别名 + 类内调用。
// 两者都走隐式 this，取值为标量字段，运行期判据不依赖任何拷贝/返回值语义。

#include <stdio.h>

// 真源 `gcc/vector-builder.h:111` 的基类模板。`new_vector` 在真源里是
// protected（`:143`），这里保持同一访问级，判据顺带钉住「派生类成员体内以
// 基类限定名访问 protected 成员合法」。
template <typename T, typename Shape, typename Derived>
struct vector_builder
{
  vector_builder () : m_nelts (0), m_npatterns (0), m_nelts_per_pattern (0) {}

protected:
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

// 真源 `gcc/tree-vector-builder.h:32`：具体派生类 + `parent` typedef。
class tree_builder : public vector_builder<int, int, tree_builder>
{
  typedef vector_builder<int, int, tree_builder> parent;

public:
  tree_builder () : m_type (0) {}
  void new_vector (int type, unsigned int np, unsigned int npp);
  int m_type;
};

// 类外定义体里的 `parent::new_vector (...)` == `this->parent::new_vector (...)`。
inline void
tree_builder::new_vector (int type, unsigned int np, unsigned int npp)
{
  m_type = type;
  parent::new_vector (7, np, npp);
}

// 类模板派生类 + using 基类别名（与真源同一条 [class.mfct.non-static]/2）。
template <typename T>
struct holder : vector_builder<T, int, holder<T> >
{
  using parent = vector_builder<T, int, holder<T> >;

  int bump (T v)
  {
    parent::new_vector (v, 2, 3);
    return (int) this->m_nelts + 1;
  }
};

int main ()
{
  tree_builder tb;
  tb.new_vector (5, 2, 3);
  holder<long> h;
  printf ("%d %u %u %d\n", tb.m_type, tb.m_npatterns, tb.m_nelts_per_pattern,
          h.bump (41));
  return 0;
}
