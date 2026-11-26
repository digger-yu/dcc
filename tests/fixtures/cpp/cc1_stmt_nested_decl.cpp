// 第 18 轮（续 29）：函数体内的 `using namespace` 语句
//
// [namespace.udir]/1 + [basic.scope.block]：using-directive 可以写在块作用域，
// 它让被指名命名空间的成员在本块内可被非限定查找命中，自身不产生实体。
// GCC `c-family/c-omp.cc` 的 `handle_omp_array_sections` 等四个函数开头就是
//   using namespace omp_addr_tokenizer;
// 随后裸用 `omp_addr_token` / `omp_addr_token_kind` 等类型。
// dcc 过去把它当普通声明语句交给 sema 的 catch-all，报
// `nested declaration statement not yet supported`（`c-family/c-omp.cc` 首错）。
//
// 修后：语句位置的 `using` 走顶层同一条登记路，using-directive 挂在**当前
// （块）作用域**上，随块弹出。两编译器逐值相同（`4`，rc=0）。
#include <stdio.h>

namespace omp_addr_tokenizer
{
  enum omp_addr_token_kind { OMP_TOK_ORIGIN, OMP_TOK_BASE };

  struct omp_addr_token
  {
    omp_addr_token_kind kind;
    int index;
  };
}

static int
classify ()
{
  using namespace omp_addr_tokenizer;
  omp_addr_token t;
  t.kind = OMP_TOK_BASE;
  t.index = 3;
  return (int) t.kind + t.index;
}

int
main ()
{
  printf ("%d\n", classify ());
  return 0;
}
