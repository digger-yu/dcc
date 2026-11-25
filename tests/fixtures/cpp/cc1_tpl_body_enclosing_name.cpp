// 第 18 轮（续 10）：**类模板实例体里的外围名**必须按模板**定义点**查找。
//
// 真源是 GCC `gcc/alloc-pool.h`：
//   :477  typedef base_pool_allocator <memory_block_pool> pool_allocator;
//   :480  template <typename T> class object_allocator
//         { … private: pool_allocator m_allocator; };
//   `c-family/c-format.cc:1882` 里 `object_allocator <format_wanted_type> fwt_pool (…)`
// 修前报 `unknown class type: pool_allocator (使用点:
// __dcc_template_object_allocator_format_wanted_type)`。
//
// 根因不在名字查找本身，而在**落位**：实例体里的 `pool_allocator` 是非依赖名，
// [temp.res]/1 要求按模板定义点解析；而 D244 的落位**上界**沿依赖边下传，能把
// 一枚类实例按到它自己的模板定义点**之前**（跨链上界污染）。本例的真源链是
// `early_user`（在 typedef 之前）→ `holder<char>` 的实例 → 它的指针字段
// `obj<int>`：`obj<int>` 的实例于是被按在 `pool_allocator` 那行 typedef 之前，
// sema 单遍登记到实例那一格时别名还不存在。
// 上一轮（续 8）已在**函数**模板上立了同一条规则（实例体按定义点落位）；本轮把
// 它补到**类**模板：`finalize_out` 给类实例加一条落位地板 = 模板定义锚点。
//
// 注意 `obj<int> *p` 只按指针使用，**不要求完整类型** —— 被拉前的是实例的
// **定义**（dcc 照样铸出整枚实例），而定义体里的非依赖名要到定义点才可见。

struct block
{
  int b;
};

template <typename B>
class base_alloc
{
public:
  B m_block;
  int n;
};

/* 先声明即可：`holder` 的字段只拿 `obj<int> *`。 */
template <typename T>
class obj;

template <typename U>
struct holder
{
  obj<int> *p;
  int n;
};

/* 早期使用点：这里的 `holder<char>` 实例把上界一路传到 `obj<int>`。 */
struct early_user
{
  holder<char> *h;
  int q;
};

/* 夹在早期使用与模板定义之间：实例体里的非依赖名只有落到它之后才解析得到。 */
typedef base_alloc<block> pool_allocator;

template <typename T>
class obj
{
public:
  pool_allocator m;
  T *v;

  obj () : v (0) { m.n = 3; }
};

#include <stdio.h>

int main ()
{
  early_user e;
  e.h = 0;
  e.q = 5;

  obj<int> o;
  printf ("%d %d\n", (int) sizeof (pool_allocator), (int) sizeof (obj<int>));
  printf ("%d %d %d\n", o.m.n, e.q, e.h == 0);
  return 0;
}
