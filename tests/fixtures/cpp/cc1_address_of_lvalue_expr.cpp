// 第 18 轮（续 25）：同名**非模板**运算符不得掐死别种类型的运算符模板。
//
// 复现 `gcc/tree.h:6816` 的 `int_bit_position`：
//
//   return ((wi::to_offset (DECL_FIELD_OFFSET (field)) << LOG2_BITS_PER_UNIT)
//           + wi::to_offset (DECL_FIELD_BIT_OFFSET (field))).to_shwi ();
//
// 这里 `operator<<` / `operator+` 都是命名空间里的**函数模板**，返回类型写成
// 依赖成员别名（`WI_BINARY_OPERATOR_RESULT` = `typename binary_traits<T1,T2>::…`）。
// 同一个 TU 里只要出现过一枚**别种类型**的非模板 `operator+` / `operator<<`
// （本仓 `<string>` / 标准库替身就带这种重载），旧判据按**名字**整体交回 sema，
// 于是内建二元运算按类类型记账，`.to_shwi ()` 的隐式 `this` 处报
// `address of complex expression`。逐值检查要求模板被正确选中并求出真实结果。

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

template <class T> struct val
{
  int v;
  int get () const { return v; }
};

template <class T1, class T2> struct binary_traits { typedef T1 result_type; };
template <class T1, class T2> struct shift_traits { typedef T1 result_type; };

template <class T1, class T2>
typename shift_traits<T1, T2>::result_type
lshift (const T1 &a, const T2 &e)
{
  T1 r;
  r.v = a.v << e;
  return r;
}

template <class T1, class T2>
typename binary_traits<T1, T2>::result_type
add (const T1 &a, const T2 &b)
{
  T1 r;
  r.v = a.v + b.v;
  return r;
}

template <class T1, class T2>
typename shift_traits<T1, T2>::result_type
operator<< (const T1 &a, const T2 &e)
{
  return lshift (a, e);
}

template <class T1, class T2>
typename binary_traits<T1, T2>::result_type
operator+ (const T1 &a, const T2 &b)
{
  return add (a, b);
}

} // namespace wi

int width () { return 3; }

int main ()
{
  wi::val<int> a;
  a.v = 5;
  wi::val<int> b;
  b.v = 2;

  // 依赖成员别名的返回类型 → 必须在**外层** `+` 的实参推断之前折开。
  int got = ((a << width ()) + b).get ();

  Plain p;
  p.v = 4;
  Plain q;
  q.v = 6;
  // 同名非模板重载仍按 [over.match.best] 胜出。
  int plain = (p + q).v;

  return (got == 42 && plain == 10) ? 0 : 1;
}
