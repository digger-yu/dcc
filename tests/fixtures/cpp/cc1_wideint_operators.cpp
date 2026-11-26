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
// 两条根因（本夹具各钉一形）：
//   1. 赋值家族被 `binop_tpl_op_code` 排除在「改写成自由函数调用」之外
//      （写入语义不能换路），而成员运算符模板在 sema 不建符号 ⇒ 候选表为空。
//      修法：与 D426 的成员模板调用同一条落法，只登记物化需求，特化注入宿主类体。
//   2. 类模板实例的成员运算符模板在实例 AST 里带 `class: Some(实例名)`，
//      而 `decl_from` 只收 `class: None`（成员运算符不能当自由函数单态化）⇒
//      `{实例}::operator|=` 从未登记。修法：登记实例成员模板时清掉克隆上的
//      `class`，宿主由登记键给出。
//
// 两形都必须**产物正确**：注入的特化体真的执行（`|=` / `+=` / `-=` 的读写语义）。

#include <stdio.h>

// 类模板的成员运算符模板（`generic_wide_int` 那一形）。
template <typename storage>
struct generic_wide_int : storage
{
  generic_wide_int () : storage () {}
  template <typename T> generic_wide_int (const T &x) : storage (x) {}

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

  printf ("%lu %lu\n", a.v, c.v);
  return 0;
}
