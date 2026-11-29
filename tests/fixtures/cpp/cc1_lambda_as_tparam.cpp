// 第 18 轮（续 33）：`auto x = <lambda>` 作函数模板实参（闭包类型不再停在 `Auto`）
//
// 真源 `gcc/attribs.cc:1606`：
//   auto predicate = [value](const_tree, const attribute_spec *as) -> bool { … };
//   return remove_attributes_matching (attrs, predicate);   // remove_attributes_matching 是函数模板
// 修前 `infer_expr_ty` 没有 Lambda 臂 ⇒ `auto` 停在 `Auto` ⇒ native 物化
// `remove_attributes_matching<auto>` ⇒ sema 报 `unsupported type: Auto`（首错）。
//
// 修法：native 按 parser 铸的闭包名（`__lambda_N`）推导类型，sema 在第二遍之前
// 预登记那枚闭包类与 `operator()` 声明（实例体按「被依赖者先出」排在调用者之前，
// 那时闭包类必须已经存在）。本夹具钉住三形闭包 × 两形消费者：
//   * 按值捕获、无捕获、按引用捕获；
//   * 直接作函数模板实参、以及经 range-for 的类范围（begin()/end()）间接调用。
// 两编译器逐值相同（`21303`），且引用捕获的累加必须写回调用者的对象。
#include <stdio.h>

struct spec
{
  const char *name;
  bool ti;
};

template <typename T>
int count_matching (const spec *arr, int n, T pred)
{
  int c = 0;
  for (int i = 0; i < n; ++i)
    if (pred (arr[i]))
      ++c;
  return c;
}

/* 类比 `array_slice<T>`: 类范围由成员 begin()/end() 提供。 */
struct spec_slice
{
  const spec *m_arr;
  unsigned m_size;
  const spec *begin () const { return m_arr; }
  const spec *end () const { return m_arr + m_size; }
};

template <typename T>
int count_slice (spec_slice s, T pred)
{
  int c = 0;
  for (const spec &sp : s)
    if (pred (sp))
      ++c;
  return c;
}

int main (void)
{
  spec a[3] = { { "x", true }, { "y", false }, { "z", true } };
  bool want = true;
  /* 按值捕获 + 尾置返回类型 */
  auto p1 = [want](const spec &s) -> bool { return s.ti == want; };
  /* 无捕获 */
  auto p2 = [](const spec &s) -> bool { return !s.ti; };
  int r = count_matching (a, 3, p1) * 10 + count_matching (a, 3, p2);

  spec_slice sl = { a, 3 };
  /* 按引用捕获: 计数器必须写回 extra */
  int extra = 100;
  auto p3 = [&extra](const spec &s) -> bool { extra += 1; return s.ti; };
  r = r * 1000 + count_slice (sl, p3) * 100 + extra;

  printf ("%d\n", r);
  return r == 21303 ? 0 : 1;
}
