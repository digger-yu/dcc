// CC1 站（gcc/dumpfile.h:204 的真实形状）:
//   TDF_ERROR = ((uint32_t)1 << 30),
// `uint32_t` 是 typedef 名, 并且它的底层类型 `__uint32_t` 声明在 glibc 的
// `extern "C" { ... }` 块里（bits/types.h）。[dcl.typedef]/1: 转型目标上的
// typedef 名必须先折成底层类型, 常量求值器才看得见宽度/符号性; 修前枚举初值
// 折不出、退回“下一个值”, `case TDF_ERROR:` 随之失去常量身份（静默错值）。
#include <stdio.h>

extern "C" {
typedef unsigned int __uint32_t;
}
typedef __uint32_t uint32_t;
typedef uint32_t dcc_u32;

enum dump_flag
{
  TDF_GIMPLE_VAL = (1 << 29),
  TDF_ERROR = ((uint32_t)1 << 30),
  TDF_NEXT,
  TDF_MASK = ((dcc_u32)-1 >> 1),
};

enum narrow
{
  N_LOW = (uint32_t)0x7fffffff,
  N_WRAP = (dcc_u32)-1,
};

static int classify (int x)
{
  switch (x)
    {
    case TDF_ERROR:
      return 7;
    case TDF_GIMPLE_VAL:
      return 3;
    case TDF_MASK:
      return 5;
    default:
      return 1;
    }
}

int main ()
{
  printf ("%u %u %u\n", (unsigned) TDF_ERROR, (unsigned) TDF_NEXT,
	  (unsigned) TDF_MASK);
  printf ("%d %d\n", classify ((int) TDF_ERROR), classify (1 << 29));
  printf ("%u %u %d\n", (unsigned) N_LOW, (unsigned) N_WRAP,
	  N_LOW == 0x7fffffff && N_WRAP == 0xffffffffu);
  return 0;
}
