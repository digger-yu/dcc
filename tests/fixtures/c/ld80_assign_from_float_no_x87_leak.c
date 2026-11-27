/* 回归: float/double -> long double 的赋值转换只压一次 x87 栈.
 *
 * 旧缺陷: Ident 赋值路径先由 emit_float_precision_convert 把 f32/f64
 * RHS 拓宽进 st(0), 随后 store 前又按旧的 r_ty 调 emit_operand_to_st0
 * 从陈旧的 xmm0 重复压栈; 紧随的 fstpt 只弹一次 => 每次赋值泄露
 * 1 个 x87 栈项. 8 项占满 8 层 x87 栈后, 下一次 fld 触发 #IS,
 * x87 IE 位置位 => FE_INVALID 被污染; gcc.dg/torture/builtin-iseqsig-3.c
 * 即因此在第 13 个断言 abort.
 *
 * 判据: 12 次局部 float->long double + 12 次全局 double->long double
 * 赋值后, 值都正确, x87 TOP 回到基准, FE_INVALID 全程为 0.
 */
#include <fenv.h>

volatile long double g;

static unsigned x87_top(void) {
  unsigned short sw;
  __asm__ volatile("fnstsw %0" : "=a"(sw));
  return (sw >> 11) & 7;
}

int main(void) {
  volatile long double v;
  unsigned base = x87_top();
  int i;

  for (i = 0; i < 12; i++) {
    v = 0.5f;
    if (v != 0.5L)
      return 1;
    g = 0.25;
    if (g != 0.25L)
      return 2;
  }
  if (x87_top() != base)
    return 3;
  if (fetestexcept(FE_INVALID))
    return 4;
  v = 1.0L / 3.0L;
  if (v <= 0.333L || v >= 0.334L)
    return 5;
  return 0;
}
