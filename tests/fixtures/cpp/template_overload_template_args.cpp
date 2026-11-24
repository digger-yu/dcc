// 同名函数模板的两个重载只有**模板实参**不同: `vec<T>` (默认布局) 与
// `vec<T, gc_tag<T> >`。它们落在主模板的同名重载集里, 因此候选可行性必须逐位
// 比较模板实参 —— 只比模板名会把第一枚当成可行, 调用点随后把
// `vec<int, gc_tag<int> > &` 绑到 `vec<int, heap_tag<int> > &` 上, 报
// `cannot bind non-const lvalue reference` (GCC `print-rtl.cc` 的
// `DEFINE_DEBUG_VEC`: `debug_helper (vec<T> &)` / `debug_helper (vec<T, va_gc> &)`)。

template <typename A> struct heap_tag
{
  int tag;
};
template <typename A> struct gc_tag
{
  int tag;
};

template <typename T, typename A = heap_tag<T> > struct vec
{
  T x;
  A a;
};

template <typename T> int helper (vec<T> &v) { return v.a.tag + 1; }
template <typename T> int helper (vec<T, gc_tag<T> > &v) { return v.a.tag + 2; }

int main ()
{
  vec<int> a;
  a.a.tag = 40;
  vec<int, gc_tag<int> > b;
  b.a.tag = 40;
  return helper (a) == 41 && helper (b) == 42 ? 0 : 1;
}
