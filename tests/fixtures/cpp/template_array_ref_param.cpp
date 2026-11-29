// D(cc1-configure) / §7.2: 字符串字面量是 `const char[N]` **左值数组**
// ([expr.prim.lit]/8), 模板形参 `const char (&)[I]` 必须能从它推出 `I`
// ([temp.deduct.call]/2 + [temp.dep.constexpr]).
//
// libcody 的 `Detail::S2C (char const (&s)[I])` 就是这一形: 缺这条推导时
// 全部 TU 报 `no matching function for call to 'S2C(p_char)'`.
//
// 期望: 编译并运行成功, 退出码 0.

template <unsigned I>
constexpr unsigned
array_size (const char (&)[I])
{
  return I;
}

int
main ()
{
  // 调用点把字面量绑到引用形参: 引用不退化, 元素 const 保留, I 由长度推出.
  if (array_size ("") != 1)
    return 1;
  if (array_size ("abc") != 4)
    return 2;
  return 0;
}
