// 第 18 轮（续 20）：复合赋值的**成员运算符模板**。
//
// 真源 `gcc/wide-int.h:807-825` 的 `generic_wide_int`：
//   #define ASSIGNMENT_OPERATOR(OP, F) \
//     template <typename T> generic_wide_int &OP (const T &c) \
//       { return (*this = wi::F (*this, c)); }
//   ASSIGNMENT_OPERATOR (operator &=, bit_and)
//   ASSIGNMENT_OPERATOR (operator |=, bit_or)
//   …
// `c/gimple-parser.cc:288/292` 的 `cfun->curr_properties |= …` 本身是标量，但
// 同一 TU 里 `generic_wide_int<…>` 实例的成员体（以及 `wi::` 一族内联体）会落到
// 这一族运算符上 ⇒ 首错为
//   `no match for 'operator|=' (operand types are
//    '__dcc_template_generic_wide_int_wide_int_storage' and …)`
//
// 三条根因（本夹具各钉一形）：
//   1. 赋值家族被 `binop_tpl_op_code` 排除在「改写成自由函数调用」之外
//      （写入语义不能换路），而成员运算符模板在 sema 不建符号 ⇒ 候选表为空。
//      修法：与 D426 的成员模板调用同一条落法，只登记物化需求，特化注入宿主类体。
//   2. 类模板实例的成员运算符模板在实例 AST 里带 `class: Some(实例名)`，
//      而 `decl_from` 只收 `class: None`（成员运算符不能当自由函数单态化）⇒
//      `{实例}::operator|=` 从未登记。修法：登记实例成员模板时清掉克隆上的
//      `class`，宿主由登记键给出。
//   3. 真源的 `operator~` / `operator&` 都是自由函数模板；native 只改写了二元
//      运算符模板，`~m_mask` 留在 AST 里推不出类型（旧实现还会误推成 `bool`）。
//      修法：按位取反走整型提升或成员返回类型；自由 `operator~` 与二元模板同路
//      按需单态化并改写成实例调用。
//
// 三形都必须**产物正确**：注入的特化体真的执行（`|=` / `+=` / `-=` 的读写语义）。

#include <stdio.h>

// 类模板的成员运算符模板（`generic_wide_int` 那一形）。
template <typename storage>
struct generic_wide_int : storage
{
  generic_wide_int () : storage () {}

  template <typename T>
  generic_wide_int &operator |= (const T &c)
  {
    this->v |= c.v;
    return *this;
  }

  template <typename T>
  generic_wide_int &operator += (const T &c)
  {
    this->v += c.v;
    return *this;
  }

  unsigned long v;
};

struct int_storage
{
  int_storage () {}
};

// 普通类的成员运算符模板（`struct S { template<class T> S &operator-= (…); }`）。
struct counter
{
  counter () : v (0) {}
  template <typename T> counter &operator -= (const T &c)
  {
    v -= c.v;
    return *this;
  }
  unsigned long v;
};

typedef generic_wide_int<int_storage> wide_int;

struct mask_storage
{
  mask_storage () {}
};

typedef generic_wide_int<mask_storage> mask_wide_int;

template <typename T>
generic_wide_int<T> operator ~ (const generic_wide_int<T> &x)
{
  generic_wide_int<T> r;
  r.v = ~x.v;
  return r;
}

template <typename T1, typename T2>
generic_wide_int<T1> operator & (const generic_wide_int<T1> &x,
                                 const generic_wide_int<T2> &y)
{
  generic_wide_int<T1> r;
  r.v = x.v & y.v;
  return r;
}

template <typename T>
bool operator != (const generic_wide_int<T> &x, int y)
{
  return x.v != y;
}

template <typename T>
bool operator == (const generic_wide_int<T> &x, const generic_wide_int<T> &y)
{
  return x.v == y.v;
}

struct irange_bitmask
{
  mask_wide_int m_value;
  mask_wide_int m_mask;

  bool member_p (const mask_wide_int &val) const
  {
    mask_wide_int res = m_mask & val;
    if (m_value != 0)
      res |= ~m_mask & m_value;
    return res == val;
  }
};

int
main ()
{
  wide_int a, b;
  a.v = 0x10;
  b.v = 0x21;
  a |= b;
  a += b;

  counter c;
  c.v = 100;
  c -= a;

  irange_bitmask bits;
  bits.m_value.v = 0x21;
  bits.m_mask.v = 0x0f;
  mask_wide_int val;
  val.v = 0x11;

  printf ("%lu %lu %d\n", a.v, c.v, bits.member_p (val));
  return 0;
}
