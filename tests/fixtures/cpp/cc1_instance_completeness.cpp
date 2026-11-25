// 第 18 轮（续 13）：**实例体的完整性 / elaborated 实参 / 函数定义落位**。
//
// 真源三处：
//   * `gcc/target.h:169` `array_slice<const struct scoped_attribute_specs *const>
//     attribute_table;` —— `scoped_attribute_specs` 的定义在 `attribs.h`，而
//     `c-family/c-pch.cc` 只经 `target.h` 用它的**指针**，本 TU 里从没声明过它。
//     修前报 `unknown class type: scoped_attribute_specs
//     (使用点: __dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)`
//     （c-pch.cc 首错）。
//   * 同一形写成具名对象（`box<struct never_defined> g;`）时，实例类被插在使用点
//     **之前**，装配实例体时裸名 `never_defined` 还没有任何符号。
//   * `gcc/poly-int.h`：`maybe_ne<N, Ca, Cb>`（:1209）的体读 `a.coeffs[…]`，而
//     `poly_int` 的模板定义（:377）更晚；调用点在别枚实例体里时，函数**定义**若被
//     钳回使用点，体里的类实例还不完整 ⇒ `invalid use of incomplete type
//     '__dcc_template_poly_int_n1_ulong'`（c-common.cc 首错）。
//
// 判据：[basic.scope.pdecl]/7 + [dcl.type.elab]/2 —— 模板实参里的
// elaborated-type-specifier 在书写点所在的命名空间引入一枚**不完整**类声明；
// 指向它的指针 / 引用合法（[basic.types]/4），按值使用仍要求完整。
// 身份换算（`type_key`）把 tag 关键字归一，因此这里不会产生第二枚实体。
// 函数一侧：[dcl.fct]/6 使用点只要**声明**（孪生体留在那里），[temp.res]/1 +
// [temp.point]/1 定义体按 `max(模板定义锚点, 使用点)` 落位。

template <typename T>
class array_slice
{
public:
  using value_type = T;
  using iterator = T *;

  array_slice () : m_base (nullptr), m_size (0) {}

  iterator begin () const { return m_base; }
  unsigned int size () const { return m_size; }

private:
  iterator m_base;
  unsigned int m_size;
};

struct consumer
{
  array_slice<const struct scoped_attribute_specs *const> attribute_table;
  int x;
};

template <typename T>
struct box
{
  T *p;
  int n;

  box () : p (nullptr), n (0) {}
};

/* 具名对象：实例类必须落在本声明之前 —— 那一刻裸名 `never_defined` 还没有符号 */
box<struct never_defined> g_box;

// 第三形：**调用点落在另一枚实例体里**，被调函数模板的定义锚点在它之后。
//
// 真源 `gcc/poly-int.h`：`maybe_ne<N, Ca, Cb>`（:1209）的体里读 `a.coeffs[…]`，
// 而 `poly_int` 的**模板定义**（:377）比首次使用点更晚；`c-family/c-common.cc`
// 里一枚锚点 459 的实例请求 `maybe_ne<1, unsigned long>`，函数定义若被钳回使用点，
// 体里的 `poly_int<1, unsigned long>` 还不完整 ⇒
// `invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`。
// 判据：[dcl.fct]/6 使用点只要**声明**（孪生体留在那里），[temp.res]/1 +
// [temp.point]/1 定义体按 `max(模板定义锚点, 使用点)` 落位。

template <typename T> int callee (const T &t);

template <typename T>
struct container
{
  T v;
  int call () const { return callee (v); }
};

template <typename T>
struct late
{
  T x;
};

template <typename T>
int callee (const T &t)
{
  late<T> l;
  l.x = t;
  return (int) l.x;
}

#include <stdio.h>

int main ()
{
  consumer c;
  c.x = 3;

  printf ("%d %d %d\n", (int) sizeof (consumer), (int) c.attribute_table.size (),
	  c.attribute_table.begin () == nullptr ? 1 : 0);
  printf ("%d %d %d\n", (int) sizeof (g_box), g_box.n, g_box.p == nullptr ? 1 : 0);

  container<int> k;
  k.v = 5;
  printf ("%d\n", k.call ());
  return 0;
}
