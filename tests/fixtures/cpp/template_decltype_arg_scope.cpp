// D(cc1-configure) / §7.2: `decltype(...)` 作模板实参时, 操作数里的未限定调用
// 必须按**书写点所在的命名空间**做重载查找, 折成具体类型后参与特化身份判定.
//
// GCC `configure` 的 C++14 探针 (`cxx11::test_rvalue_references` +
// `cxx14::test_return_type_deduction`) 就是这一形: 两个命名空间各有一组同名
// 函数 `f` / `g`. 预折趟的签名表若只按裸名索引, 两组会并成一个候选集,
// `decltype(f(x))` 因候选打平折不出 —— `is_same<int, decltype(f(x))>` 于是
// 匹配主模板 (`value = false`), 断言判假.
//
// 期望: 编译并运行成功, 退出码 0.

namespace other
{
template <int N>
struct answer
{
  static constexpr int value = N;
};

answer<1> f(int&) { return answer<1>(); }
answer<2> f(const int&) { return answer<2>(); }
answer<3> f(int&&) { return answer<3>(); }

int g() noexcept { return 0; }
}

namespace target
{
auto f(int& x) { return x; }
decltype(auto) g(int& x) { return x; }

template <typename T1, typename T2>
struct is_same
{
  static constexpr auto value = false;
};

template <typename T>
struct is_same<T, T>
{
  static constexpr auto value = true;
};

int test()
{
  int x = 0;
  // `auto f(int&)` 的返回类型是值类型 int ([dcl.type.auto.deduct]/4).
  static_assert(is_same<int, decltype(f(x))>::value, "");
  // `decltype(auto) g(int&)` 保留 `return x;` 的左值引用性.
  static_assert(is_same<int&, decltype(g(x))>::value, "");
  return x;
}
}

int main()
{
  return target::test();
}
