// 第 18 轮（续 37）: 成员函数体里的非限定成员函数调用被当成类型构造。
//
// 真源 `gcc/vec-perm-indices.h:122`（GCC 15.3.0）:
//
//   element_type limit = input_nelts (), elem_within_input;
//
// `input_nelts` 是**本类（vec_perm_indices）的成员函数**，不是类型名；
// [basic.lookup.unqual]/7-8 要求非限定查找在看外层作用域之前先命中本类成员。
// dcc 的 native 走查只要名字不在「全局函数」那几张表里就按 [expr.type.conv]/1
// 把 `input_nelts ()` 读成 `input_nelts` 的函数式转换，于是按 `Class("input_nelts")`
// 向 `element_type`（= `poly_int<1,long>`）发一条构造需求，catch-all 构造模板被
// 代出 `const input_nelts&` 形参并注入实例类体，sema 在实例作用域里解析该名字时
// 硬错 `unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)`。
//
// 第二段（`return clamp (m_enc);`）同理，还钉住随后的别名面：修好调用判定之后，
// 这条 return 的实参类型按成员函数的**返回类型拼写**（成员别名 `element_type`）
// 取，而需求表若只折 TU 级/限定别名，就会以 `Class("element_type")` 的身份再造
// 一枚 `const element_type&` 构造特化，报 `unknown class type: element_type`。
//
// 两段都是**编译期**判据（native 逐条走查类外成员定义），因此这里只取标量字段
// 做运行期对照，不依赖 `poly_int` 的拷贝/返回值语义（那是另一族独立缺陷）。

#include <stdio.h>

template <unsigned int N, typename T>
struct poly_int
{
  poly_int () = default;
  poly_int (const poly_int &) = default;

  template <typename ...Cs>
  poly_int (const Cs &... cs);

  T coeffs[N];
};

// catch-all 构造模板：真源 `gcc/poly-int.h:386` 的同一形（语料的转换构造全靠它）。
template <unsigned int N, typename T>
template <typename ...Cs>
poly_int<N, T>::poly_int (const Cs &... cs)
{
  (void) sizeof... (cs);
}

typedef poly_int<1, long> poly_int64;
typedef poly_int<1, unsigned long> poly_uint64;

class vec_perm
{
  typedef poly_int64 element_type;

public:
  void set (long v)
  {
    m_enc.coeffs[0] = v;
    m_nelts_per_input.coeffs[0] = (unsigned long) v;
  }

  unsigned long nelts () const { return m_nelts_per_input.coeffs[0]; }

  poly_uint64 input_nelts () const { return m_nelts_per_input; }

  element_type clamp (element_type elt) const;
  element_type nth () const;

private:
  element_type m_enc;
  poly_uint64 m_nelts_per_input;
};

// 真源同一行：一枚本地声明里有两个声明符，第一枚的初值是**非限定成员调用**。
inline vec_perm::element_type
vec_perm::clamp (element_type elt) const
{
  element_type limit = input_nelts (), elem_within_input;
  elem_within_input = elt;
  (void) limit;
  return elem_within_input;
}

// 真源 `gcc/vec-perm-indices.h:145` 的同一形：`return clamp (…);`。
inline vec_perm::element_type
vec_perm::nth () const
{
  return clamp (m_enc);
}

int main ()
{
  vec_perm v;
  v.set (5);
  printf ("%lu\n", v.nelts ());
  return 0;
}
