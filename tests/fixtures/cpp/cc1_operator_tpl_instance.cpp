// 第 18 轮（续 12）：算子 / 函数模板实例在**使用点**的声明落位。
//
// 三形都来自 cc1 的首错，共同点：模板实例是 dcc 自己合成的（`__dcc_tplfn_*`），
// 使用点却在一条**非模板** inline 函数（或实例类成员体）里。
//
// 形一 —— `c-family/c-pch.cc` / `c-format.cc` / `c-attribs.cc` 的
//   `undeclared identifier: __dcc_tplfn_operatorml_330_n1_ushort_int
//    (使用点: mode_to_bits)`。
//   真源 `gcc/machmode.h:584` 的 `mode_to_bits`：
//     return mode_to_bytes (mode) * BITS_PER_UNIT;
//   其中 `operator*` 是 `gcc/poly-int.h:1018` 的非成员运算符模板
//   (`operator * (const poly_int<N, Ca> &, const Cb &)`)。
//   [dcl.fct]/6：使用点只需要一枚**声明**。实例的落位若被「依赖的类实例下沉进
//   命名空间节点」那条让位整枚抬到节点之后，使用点就排在声明之前。规则与
//   「续 8」的函数模板声明/定义分离同一条：纯声明留在使用点，带体的定义才让位。

#include <stdio.h>
template <int N, typename C>
struct poly_int
{
  C coeffs[N];
};

typedef poly_int<1, unsigned short> poly_uint16;
typedef poly_int<1, long> poly_int64;

template <int N, typename Ca, typename Cb>
inline poly_int<N, Ca>
operator* (const poly_int<N, Ca> &a, const Cb &b)
{
  poly_int<N, Ca> r;
  for (int i = 0; i < N; i++)
    r.coeffs[i] = (Ca) (a.coeffs[i] * b);
  return r;
}

template <int N, typename Ca, typename Cb>
inline poly_int<N, Ca>
operator- (const poly_int<N, Ca> &a, const poly_int<N, Cb> &b)
{
  poly_int<N, Ca> r;
  for (int i = 0; i < N; i++)
    r.coeffs[i] = (Ca) (a.coeffs[i] - b.coeffs[i]);
  return r;
}

inline poly_uint16
bytes_of (unsigned short m)
{
  poly_uint16 r;
  r.coeffs[0] = m;
  return r;
}

inline poly_uint16
bits_of (unsigned short m)
{
  return bytes_of (m) * 8;
}

inline poly_uint16
minus_one (poly_uint16 m)
{
  poly_uint16 one;
  one.coeffs[0] = 1;
  return m - one;
}

// 形二 —— `c-family/c-lex.cc` 的
//   `undeclared identifier: __dcc_tplfn_wi_neg_p_174_… (使用点: print_dec_buf_size)`。
//   真源 `gcc/wide-int.h:2226` 的 `wi::neg_p`（`UNARY_PREDICATE` 宏展开成的
//   自由函数模板），由 `wide-int-print.cc` 的 `print_dec_buf_size` 以具体类型调用。
template <typename T>
inline bool
neg_p (const T &x, int sgn)
{
  return sgn == 0 && x < (T) 0;
}

inline int
print_dec_buf_size (long v)
{
  return neg_p (v, 0) ? 24 : 4;
}

// 形三 —— `c-family/c-common.cc` 的
//   `no matching function for call to 'maybe_ne(poly_int<1,long>, poly_int<1,long>)'`
//      `: all template candidates were excluded …`。
//   真源 `gcc/poly-int.h:1209` 的 `maybe_ne`，使用点在**实例类成员体**里
//   (`vector-builder.h` 一类)：`TplEnv` 记下的成员类型已经被
//   `index_class(Some(reg))` 折成实例名，推导要把实例名还原成 class-template-id
//   ([temp.type]/1)，否则 `poly_int<N, Ca>` 形参一个绑定也收不到。
template <int N, typename Ca, typename Cb>
inline bool
maybe_ne (const poly_int<N, Ca> &a, const poly_int<N, Cb> &b)
{
  return a.coeffs[0] != b.coeffs[0];
}

template <typename T>
struct holder
{
  T a, b;

  bool
  diff ()
  {
    return maybe_ne (a, b);
  }
};

int
main ()
{
  poly_uint16 b = bits_of (3);
  poly_uint16 c = minus_one (bytes_of (9));

  poly_int64 l, r;
  l.coeffs[0] = 5;
  r.coeffs[0] = 5;
  holder<poly_int64> h;
  h.a = l;
  h.b = r;
  h.b.coeffs[0] = 6;

  printf ("%d %d %d %d %d\n", (int) b.coeffs[0], (int) c.coeffs[0],
	  print_dec_buf_size (7), print_dec_buf_size (-7),
	  h.diff () ? 1 : 0);
  return 0;
}
