// 第 18 轮（续 42）: CRTP 基类对派生类 private 成员的访问（类友元经实例生效）。
//
// 真源 `gcc/vector-builder.h:253-254` 与 `gcc/int-vector-builder.h:33`（GCC 15.3.0）:
//
//   // vector-builder.h:251-254 —— 基类模板经 derived() 取派生类的 step
//   T prev = (*this)[final_i - m_npatterns];
//   return derived ()->apply_step (final, count - 2,
//                                  derived ()->step (prev, final));
//
//   // int-vector-builder.h:29-45 —— step 是 private，基类被声明为友元
//   template<typename T>
//   class int_vector_builder : public vector_builder<T, poly_uint64,
//                                                   int_vector_builder<T> >
//   {
//     typedef vector_builder<T, poly_uint64, int_vector_builder> parent;
//     friend class vector_builder<T, poly_uint64, int_vector_builder>;
//   private:
//     T step (T, T) const;
//
// [class.friend]/1: 友元类 X 的全体成员函数都有访问权，而这条 friend 声明的目标
// 是该**特化** —— 上下文类（基类实例）正是 X 的实例。dcc 修前把 friend 声明的模板
// 实参在 parser 侧丢掉、只留模板名，再拿它和实例的合成符号名
// (`__dcc_template_vector_builder_…`) 逐字比对，于是合法的访问被拒:
// `'step' is a private member of '__dcc_template_int_vector_builder_…'`。
//
// 夹具摆出三形:
//   * `int_vector_builder<T>`：类模板派生类 + 带实参表的 friend（真源同形）；
//   * `tree_builder`：具体派生类 + `friend class vector_builder<int, int,
//     tree_builder>`（`gcc/tree-vector-builder.h:31` 同形，友元目标是具体特化）；
//   * `crtp_const`：基类读派生类**公开** static constexpr（[temp.inst] 的最小形，
//     修前就通过，钉住「不因本轮放宽而改变」）。
// 三者都取标量值，运行期判据不依赖拷贝/返回值语义。

#include <stdio.h>

struct poly_uint64 { };

// 真源 `gcc/vector-builder.h:111` 的基类模板：`elt` 经 `derived ()` 读派生类的
// private `step` / `apply_step`（`:253-254` 逐字同形）。
template <typename T, typename Shape, typename Derived>
class vector_builder
{
public:
  vector_builder () : m_npatterns (0), m_nelts_per_pattern (0) { }
  void set (unsigned int np, unsigned int npp)
  {
    m_npatterns = np;
    m_nelts_per_pattern = npp;
  }
  unsigned int encoded_nelts () const { return m_npatterns * m_nelts_per_pattern; }
  T elt (unsigned int i, T prev) const
  {
    (void) i;
    T final = prev + 1;
    return derived ()->apply_step (final, count (), derived ()->step (prev, final));
  }
  unsigned int count () const { return m_nelts_per_pattern; }

protected:
  unsigned int m_npatterns;
  unsigned int m_nelts_per_pattern;

private:
  const Derived *derived () const { return static_cast<const Derived *> (this); }
};

// 真源 `gcc/int-vector-builder.h:28-51`：`step` / `apply_step` 是 private，
// `friend class vector_builder<T, poly_uint64, int_vector_builder>;` 把基类实例
// 声明为友元。
template <typename T>
class int_vector_builder : public vector_builder<T, poly_uint64, int_vector_builder<T> >
{
  typedef vector_builder<T, poly_uint64, int_vector_builder> parent;
  friend class vector_builder<T, poly_uint64, int_vector_builder>;

public:
  T compute (T prev)
  {
    this->set (1, 3);
    return this->elt (0, prev);
  }

private:
  T step (T elt1, T elt2) const { return elt2 - elt1; }
  T apply_step (T base, unsigned int factor, T step) const
  {
    return base + (T) factor * step;
  }
};

// 真源 `gcc/tree-vector-builder.h:29-40`：具体派生类，friend 写明具体特化。
class tree_builder : public vector_builder<int, int, tree_builder>
{
  friend class vector_builder<int, int, tree_builder>;

public:
  int compute (int prev)
  {
    this->set (1, 2);
    return this->elt (0, prev);
  }

private:
  int step (int elt1, int elt2) const { return elt2 - elt1; }
  int apply_step (int base, unsigned int factor, int step) const
  {
    return base + (int) factor * step;
  }
};

// [temp.inst] 最小形：基类读派生类的公开 static constexpr（无需友元）。
template <typename D>
struct crtp_const
{
  static int f () { return D::step + 1; }
};

template <typename T>
struct crtp_derived : crtp_const<crtp_derived<T> >
{
  static constexpr int step = 41;
};

int main ()
{
  int_vector_builder<long> ivb;
  tree_builder tb;
  printf ("%ld %d %d\n", (long) ivb.compute (41), tb.compute (40),
          crtp_derived<int>::f ());
  return 0;
}
