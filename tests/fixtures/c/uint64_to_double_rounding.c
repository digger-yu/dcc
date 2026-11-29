/* 回归: uint64 -> double 转换必须单次舍入并保留 sticky 位.
 *
 * 旧缺陷: bit63=1 路径只做 `x >> 1` 丢弃被移出的 bit0, 再把商转成
 * double 后乘 2 —— 「有余数」这一事实被丢掉, 非默认舍入模式下的方向
 * 随之错误: x = 2^63+1 在 FE_UPWARD 下应舍到 2^63+2048, 旧实现给
 * 2^63 (gcc.dg/torture/fp-uint64-convert-double-2.c 的 fooc).
 * 修复: t = (x >> 1) | (x & 1) 作 sticky, r = (double)t * 2.
 *
 * 判据: 四种舍入模式下 (double)(2^63+1) 的期望值; 再补 bit63=0 的
 * 正数路径健全性 (cvtsi2sd 直转) 不被 sticky 逻辑误伤.
 */
#include <fenv.h>

typedef unsigned long u64;

static double conv(u64 x) {
  volatile u64 v = x;
  return (double)v;
}

int main(void) {
  fesetround(FE_TONEAREST);
  if (conv(0x8000000000000001UL) != 0x1p+63)
    return 1;
  fesetround(FE_DOWNWARD);
  if (conv(0x8000000000000001UL) != 0x1p+63)
    return 2;
  fesetround(FE_UPWARD);
  if (conv(0x8000000000000001UL) != 0x1.0000000000001p+63)
    return 3;
  fesetround(FE_TOWARDZERO);
  if (conv(0x8000000000000001UL) != 0x1p+63)
    return 4;
  /* bit63=0 的正数路径不受影响: 2^63-1 最近舍入到 2^63. */
  fesetround(FE_TONEAREST);
  if (conv(0x7FFFFFFFFFFFFFFFUL) != 0x1p+63)
    return 5;
  /* 小值向上舍入: 2^62+1 的 ULP 是 1024, FE_UPWARD 应给 2^62+1024. */
  fesetround(FE_UPWARD);
  if (conv(0x4000000000000001UL) != 0x1.0000000000001p+62)
    return 6;
  fesetround(FE_TONEAREST);
  return 0;
}
