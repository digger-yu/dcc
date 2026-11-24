// D(genmatch-local-union): 块作用域 `enum E { … };` (无声明符) + 匿名 union
// 内含匿名 struct 定义 —— 两条语句原先都降级成 OpaqueStmt
// (`unsupported statement kind`), 真源 `gcc/genmatch.cc:148-197` 的
// `diag_vfprintf` 体。
//
// 布局与取值按 g++ 逐值校验: 每条声明只引入类型名 / 只引入对象, 成员重叠与
// sizeof 都必须与 g++ 一致 (静默错布局比报错更坏)。

#include <stdio.h>

static unsigned long
probe (int msg)
{
  enum arg_kind {
    arg_kind_none,
    arg_kind_int = 3,
    arg_kind_cst_pchar
  };
  union {
    enum arg_kind m_kind;
    int m_int;
    const char *m_cst_pchar;
    struct { int *p; unsigned len; } m_Z;
  } args[7];
  args[0].m_kind = arg_kind_int;
  args[0].m_Z.p = 0;
  args[0].m_Z.len = 5;
  return sizeof (args) * 1000 + (unsigned long) args[0].m_kind * 100
         + args[0].m_Z.len + (unsigned long) (msg > 0);
}

int
main ()
{
  printf ("%lu %lu\n", probe (1), probe (0));
  return 0;
}
