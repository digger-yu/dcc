// D(cc1-configure) / §7: 两个命名空间各有一枚同名类模板 `check`.
//
// GCC `configure` 的 C++14 探针就是这一形 (`cxx11::test_static_assert::check`
// 与 `cxx11::test_double_right_angle_brackets::check`). 未限定查找必须按**书写点
// 所在的命名空间**解析; 修前 `canonical_name` 见两个前缀判为歧义, 裸名 `check`
// 原样保留, 于是 `typedef check<void>` 算出 `__dcc_template_check_void` —— 一个
// 两边都不认的名字 (`unknown class type`).
//
// 期望: 编译并运行成功，退出码 0；`b::check<int>::value` 必须取到 7.

namespace a
{
template <typename T>
struct check
{
  static_assert (sizeof (int) <= sizeof (T), "not big enough");
};
}

namespace b
{
template <typename T>
struct check
{
  static constexpr int value = 7;
};

// 不完整的 typedef 目标: 只考名字解析, 不要求类完整 ([temp.inst]/2).
typedef check<void> single_type;
typedef check<check<void>> double_type;

static_assert (check<int>::value == 7, "b::check<int>::value must be visible");
}

int main ()
{
  return b::check<int>::value == 7 ? 0 : 1;
}
