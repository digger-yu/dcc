// 第 18 轮（续 44）：poly_int 引用绑定 + 实例类静态成员调用的返回类型。
//
// 真源 `gcc/poly-int.h:386-387 / 474-472`、`gcc/wide-int.h:1057-1105 / 1124-1155`、
// `gcc/tree.h:4871` 与 `gcc/c/c-typeck.cc:11367`：
//
//   void wide_int_to_tree (tree, const poly_wide_int_ref &);
//   value = wide_int_to_tree (type, wide_int::from_array (val, 2, …));
//
// `poly_wide_int_ref` 是 `poly_int<1, wide_int_ref>`，`wide_int_ref` 与 `wide_int`
// 是 `generic_wide_int<…>` 的两枚**不同** storage 实例。g++ 接受这次绑定，用的
// **一次**用户定义转换是 `poly_int` 的变参构造
// `template <typename ...Cs> poly_int (const Cs &...)`（Cs 推成 `wide_int`）；
// `wide_int → wide_int_ref` 的第二次转换发生在**那枚构造的参数初始化里**，不属于
// 同一条隐式转换序列，所以不违反 [over.ics.user]/1。
//
// dcc 的缺口不在引用绑定本身：`wide_int::from_array` 是**实例类继承来的静态成员
// 函数**（书写形 `TplStaticAccess`），native 的类型推导没有这一臂 ⇒ 实参类型推不出
// ⇒ 转换构造模板永不物化 ⇒ sema 只剩
// `invalid initialization of reference of type 'const …poly_int_n1_…ref_storage_n0_n1 &'
//  from expression of type '…wide_int_storage'`。
//
// 两编译器都必须逐值相同地打印 `11 7 11 11`。

#include <stdio.h>

template <typename S> struct generic_wide_int;

struct int_storage
{
  long *p;
  int_storage () : p (0) {}
  int_storage (long *q) : p (q) {}
  template <typename T> int_storage (const T &x) : p (x.p) {}
  // 返回类型在类体内还是**不完整**的实例类（gcc/wide-int.h:1155 的同一形）。
  static generic_wide_int<int_storage> from_array (long *, unsigned);
};

template <bool SE, bool HDP = true>
struct ref_storage
{
  long *p;
  ref_storage () : p (0) {}
  ref_storage (long *q) : p (q) {}
  template <typename T> ref_storage (const T &x) : p (x.p) {}
};

template <typename S>
struct generic_wide_int : S
{
  generic_wide_int () : S () {}
  generic_wide_int (long *q) : S (q) {}
  template <typename S2> generic_wide_int (const generic_wide_int<S2> &x)
    : S (x.p) {}
  template <typename T> generic_wide_int (const T &x) : S (x) {}
};

generic_wide_int<int_storage>
int_storage::from_array (long *a, unsigned)
{
  generic_wide_int<int_storage> r (a);
  return r;
}

typedef generic_wide_int<int_storage> wide_int;
typedef generic_wide_int<ref_storage<false> > wide_int_ref;

template <unsigned N, typename C>
struct poly_int
{
  C coeffs[N];
  poly_int () {}
  template <typename ...Cs> poly_int (const Cs &... cs) : coeffs { cs... } {}
  poly_int (const poly_int &) = default;
};

typedef poly_int<1, wide_int_ref> poly_wide_int_ref;

static long first = 7;
static long second = 11;

static int
read_poly (const poly_wide_int_ref &x)
{
  return (int) *x.coeffs[0].p;
}

int
main ()
{
  wide_int w = int_storage::from_array (&second, 1);
  printf ("%d %d %d %d\n",
          read_poly (w),
          read_poly (wide_int_ref (&first)),
          read_poly (wide_int::from_array (&second, 1)),
          read_poly (int_storage::from_array (&second, 1)));
  return 0;
}
