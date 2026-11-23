// `dcc foo.cpp -o foo` 的可执行输出必须与 C 路径一样委托宿主链接
// (`needs_host_cc_link`): dcc 的内置 ET_EXEC 链接器解析不了 libc 外部符号,
// 修前这种单文件链接报
//   E1100 unresolved symbol 'printf': ET_EXEC mode cannot resolve external
//   symbols; use -c for relocatable output or link with host cc
// 而 autoconf 的 C++ link+run 探针 (GCC configure 的 libcody 子配置) 正需要它.
//
// 期望: dcc 直接产出可执行文件, 运行输出 `host-link-ok`, 退出码 0.

#include <stdio.h>

int
main ()
{
  printf ("host-link-ok\n");
  return 0;
}
