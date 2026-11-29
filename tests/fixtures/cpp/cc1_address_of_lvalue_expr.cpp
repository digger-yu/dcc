// 复现 `gcc/tree.h` 的 `int_bit_position`：
//
//   return ((wi::to_offset (DECL_FIELD_OFFSET (field)) << LOG2_BITS_PER_UNIT)
//           + wi::to_offset (DECL_FIELD_BIT_OFFSET (field))).to_shwi ();
//
// `wi::operator<<` / `operator+` 的返回类型依赖 `binary_traits` 的默认非类型
// 实参和偏特化。`extended_tree<128>` 的 `precision_type` 初值引用 `wi` 作用域
// 里的枚举量；若求值时丢掉主模板的限定名，默认实参折不出，SFINAE 会拒绝两枚
// 运算符模板，内建二元运算随后在 `.to_shwi ()` 的隐式 `this` 处报
// `address of complex expression`。

struct Plain { int v; };

inline Plain operator+ (const Plain &a, const Plain &b)
{
  Plain r;
  r.v = a.v + b.v;
  return r;
}

inline Plain operator<< (const Plain &a, int e)
{
  Plain r;
  r.v = a.v << e;
  return r;
}

namespace wi {

enum precision_type
{
  FLEXIBLE_PRECISION,
  VAR_PRECISION,
  INL_CONST_PRECISION,
  CONST_PRECISION
};

template <int N> struct fixed_wide_int_storage {};
template <int N> struct extended_tree {};

template <class Storage> struct generic_wide_int
{
  int v;
  int to_shwi () const { return v; }
};

template <class T> struct int_traits;

template <int N>
struct int_traits <fixed_wide_int_storage <N> >
{
  static const enum precision_type precision_type = INL_CONST_PRECISION;
  static const unsigned int precision = N;
};

template <int N>
struct int_traits <extended_tree <N> >
{
  static const enum precision_type precision_type
    = N == ((64 + 4 + 64 - 1) & ~(64 - 1))
      ? INL_CONST_PRECISION : CONST_PRECISION;
  static const unsigned int precision = N;
};

template <class Storage>
struct int_traits <generic_wide_int <Storage> > : int_traits <Storage>
{
};

template <class T, bool signed_p>
struct primitive_int_traits
{
  static const enum precision_type precision_type = FLEXIBLE_PRECISION;
};

template <>
struct int_traits <int> : primitive_int_traits <int, true>
{
};

template <class T1, class T2,
          precision_type P1 = int_traits <T1>::precision_type,
          precision_type P2 = int_traits <T2>::precision_type>
struct binary_traits;

template <class T1, class T2>
struct binary_traits <T1, T2, INL_CONST_PRECISION, FLEXIBLE_PRECISION>
{
  typedef generic_wide_int <fixed_wide_int_storage <int_traits <T1>::precision> >
    result_type;
  typedef result_type operator_result;
};

template <class T1, class T2>
struct binary_traits <T1, T2, INL_CONST_PRECISION, INL_CONST_PRECISION>
{
  typedef generic_wide_int <fixed_wide_int_storage <int_traits <T1>::precision> >
    result_type;
  typedef result_type operator_result;
};

template <class T1, class T2>
typename binary_traits <T1, T2>::operator_result
add (const T1 &a, const T2 &b)
{
  typename binary_traits <T1, T2>::operator_result r;
  r.v = a.v + b.v;
  return r;
}

template <class T1, class T2>
typename binary_traits <T1, T2>::operator_result
lshift (const T1 &a, const T2 &b)
{
  typename binary_traits <T1, T2>::operator_result r;
  r.v = a.v << b;
  return r;
}

template <class T1, class T2>
typename binary_traits <T1, T2>::operator_result
operator+ (const T1 &a, const T2 &b)
{
  return add (a, b);
}

template <class T1, class T2>
typename binary_traits <T1, T1>::operator_result
operator<< (const T1 &a, const T2 &b)
{
  return lshift (a, b);
}

typedef extended_tree <((64 + 4 + 64 - 1) & ~(64 - 1))> offset_extended_tree;
typedef const generic_wide_int <offset_extended_tree> tree_to_offset_ref;

inline tree_to_offset_ref
to_offset (int v)
{
  generic_wide_int <offset_extended_tree> r;
  r.v = v;
  return r;
}

} // namespace wi

int width () { return 3; }

int main ()
{
  // 返回依赖别名 → 必须在外层 `+` 的实参推断之前折开。
  int got = ((wi::to_offset (5) << width ()) + wi::to_offset (2)).to_shwi ();

  // tree.h 的 to_offset 返回 const 类别名；外层运算符仍按去掉顶层 cv 的
  // 类类型推导，不能把 Qualified<T> 误判成标量。
  int offset = ((wi::to_offset (5) << 3) + wi::to_offset (2)).to_shwi ();

  Plain p;
  p.v = 4;
  Plain q;
  q.v = 6;
  // 同名非模板重载仍按 [over.match.best] 胜出。
  int plain = (p + q).v;

  return (got == 42 && offset == 42 && plain == 10) ? 0 : 1;
}
