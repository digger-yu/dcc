// 第 18 轮（续 32）: 指针 / 引用实参的 ADL。
//
// 首错来自 GCC 15.3.0 的 `gcc/attribs.cc:237`
//   `for (auto opt : v)`          // v 是 `vec<char *> *`
// 整份 TU 报 `undeclared identifier: begin`。`begin (v)` 是 range-for 脱糖出来的
// **非限定调用**, 只能靠实参类型的关联命名空间找到
// (`gcc/vec.h:455` 的 `T *begin (vec<T, A, L> *v)`) —— dcc 的非限定查找没有这一格。
//
// 本夹具钉住 [basic.lookup.argdep]/2 的三条关联规则:
//   * 指针实参: 指向的类模板特化是关联类 (中间隔一层指针仍成立);
//   * 引用实参: 类模板特化本身是关联类;
//   * 嵌套命名空间: 内层与全部外层命名空间都参与 ADL (由内到外)。
// 同时覆盖函数模板与**非模板 inline 函数**两形 (两者都要经 ADL 才可见)。
// 非 ADL 对照 (指针实参的元素类型无关联命名空间时仍须拒绝) 见单测
// `cpp_cc1_adl_pointer_arg` 的负例。
#include <stdio.h>

namespace outer {
namespace adlns {

template <typename T>
struct vec
{
  T *data;
  unsigned n;
};

// 指针实参 (GCC `gcc/vec.h:455/457` 的同一形): C 数组 + 指针 → 元素指针。
template <typename T>
T *
begin (vec<T> *v)
{
  return v ? v->data : 0;
}

template <typename T>
T *
end (vec<T> *v)
{
  return v ? v->data + v->n : 0;
}

// 引用实参: 类模板特化是关联类 ([basic.lookup.argdep]/2)。
template <typename T>
T *
begin (vec<T> &v)
{
  return v.data;
}

template <typename T>
T *
end (vec<T> &v)
{
  return v.data + v.n;
}

// 非模板 inline 函数: 与上面同一关联命名空间, 也只能由 ADL 找到。
inline unsigned
length (const vec<int> *v)
{
  return v ? v->n : 0;
}

unsigned
sum (vec<int> *v)
{
  unsigned s = 0;
  // range-for 脱糖出的 begin/end 也是非限定调用 —— 正是 GCC `attribs.cc` 那一形。
  for (int x : v)
    s += (unsigned) x;
  return s;
}

} // namespace adlns
} // namespace outer

int
main ()
{
  int a[4] = {1, 2, 3, 4};
  outer::adlns::vec<int> r;
  r.data = a;
  r.n = 4;
  outer::adlns::vec<int> *p = &r;

  int s = 0;
  for (int x : p)
    s += x;
  int t = 0;
  for (int *it = begin (p); it != end (p); ++it)
    t += *it;
  int u = (int) length (p);
  int w = 0;
  for (int x : *p)
    w += x;
  int first = *begin (r);
  unsigned via_sum = outer::adlns::sum (p);

  printf ("%d %d %d %d %d %u\n", s, t, u, w, first, via_sum);
  return 0;
}
