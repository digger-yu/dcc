// D(cc1-configure) / §7.2: 命名空间内的变参偏特化, 其 static constexpr 初值
// 递归依赖「实参表更短」的那枚特化 (`sum<1,2>::value = 1 + sum<2>::value`).
//
// GCC `configure` 的 C++14 探针 (`test_variadic_templates`) 就是这一形. 修前
// `sum<2>` 这枚**按需**派生出来的实例被引用收集器当成源码类体、清掉了命名空间
// 链, 于是它落到 TU 顶层 (`namespace n` 之前), 而依赖它的 `sum<1,2>` 在命名
// 空间体内稍后构建 —— 折 `sum<2>::value` 时对方只有前置符号, 报
// `undeclared tpl static access: value`.
//
// 期望: 编译并运行成功, 退出码 0.

namespace n
{
template <int...>
struct sum;

template <int N0, int... N1toN>
struct sum<N0, N1toN...>
{
  static constexpr auto value = N0 + sum<N1toN...>::value;
};

template <>
struct sum<>
{
  static constexpr auto value = 0;
};

static_assert (sum<>::value == 0, "");
static_assert (sum<1>::value == 1, "");
static_assert (sum<23>::value == 23, "");
static_assert (sum<1, 2>::value == 3, "");
static_assert (sum<5, 5, 11>::value == 21, "");
static_assert (sum<2, 3, 5, 7, 11, 13>::value == 41, "");
}

int main ()
{
  return n::sum<2, 3, 5, 7, 11, 13>::value == 41 ? 0 : 1;
}
