// 两件事:
//  1. 偏特化 `const T *` 的匹配必须看到**指针所指**的 cv (GCC `is-a.h:203` 的
//     `template <typename T> struct is_a_helper<const T *>`)。所指 cv 记在
//     `Pointer::to_cv` 上, 旧的模式匹配直接拿裸 `to` 往下递归, `const` 被当成
//     「没有」⇒ 偏特化永不选中, 退回主模板, 成员模板体里留下未代入的 `T`
//     (`'T' not found in qualified name`)。
//  2. 成员函数模板的**显式特化** (`template <> template <>`) 必须优先于类内的
//     泛型成员模板。旧实现只看类内那一条泛型模板并把它实例化出来, 显式特化被
//     静默绕过 —— 泛型体返回 false、特化体返回 true 时, g++ 读 0 而 dcc 读 1
//     (静默错值)。

template <typename T> struct helper
{
  template <typename U> static bool test (U *p) { return false; }
};

/* 复用 `helper<T *>` 实现 `helper<const T *>` (与 GCC `is-a.h` 同形)。  */
template <typename T> struct helper<const T *>
{
  template <typename U> static bool test (const U *p)
  {
    return helper<T *>::test (p);
  }
};

struct base
{
  int code;
};
struct derived : base
{
};

/* 只针对 `helper<const derived *>` 的成员模板显式特化。  */
template <> template <>
inline bool helper<const derived *>::test (const base *p)
{
  return p->code == 1;
}

int main ()
{
  const base b = { 1 };
  return helper<const derived *>::test (&b) ? 0 : 1;
}
