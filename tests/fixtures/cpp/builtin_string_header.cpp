// glibc 的 `<string.h>` / `<strings.h>` 在 C++ 且 `__OPTIMIZE__` 下给出
// inline 重载, 体内直接调用 `__builtin_memchr` / `__builtin_strchr` / … /
// `__builtin_index` / `__builtin_rindex`.
//
// 这些名字必须像其它 eager 内建一样注入 C++ 名字表; 只做 C 返回类型记账
// (`cr`) 时 sema 查不到名字, 任何含这些头的 C++ TU 在 -O2 下都报
// `undeclared identifier: __builtin_memchr` (libcpp 全部 TU 的首错).
//
// 本夹具由集成测试以 `-O2 -std=gnu++17 -c` 编译并用主机 g++ 链接运行.

#define _GNU_SOURCE 1
#include <string.h>
#include <strings.h>

int
main ()
{
  const char *s = "hello world";
  if (!memchr (s, 'w', 11))
    return 1;
  if (strchr (s, 'o') != s + 4)
    return 2;
  if (strrchr (s, 'o') != s + 7)
    return 3;
  if (!strstr (s, "world"))
    return 4;
  if (strpbrk (s, "xyzw") != s + 6)
    return 5;
  if (index (s, 'e') != s + 1)
    return 6;
  if (rindex (s, 'l') != s + 9)
    return 7;
  return 0;
}
