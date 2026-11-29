/* isinf_sign 布尔化恒等折叠回归夹具.
 *
 * gcc.dg/torture/builtin-isinf_sign-1.c 是 dg-do link: __builtin_isinf_sign
 * (x) 的四种上下文必须与手写等价式完全同值, 否则 .o 里残留 link_failure
 * 引用, host ld 报 undefined reference. 本夹具沿用同一判据 (link_failure
 * 只声明不定义, 漏折即链接失败). 四种上下文 (float/double/long double
 * 各一遍, 共 12 个判据):
 *   1. isinf_sign(x) != (isinf(x) ? (signbit(x) ? -1 : 1) : 0)
 *   2. (_Bool)isinf_sign(x) != (isinf(x) != 0)
 *   3. (isinf_sign(x) != 0) != (isinf(x) != 0)
 *   4. (isinf_sign(x) ? 5 : 6) != (isinf(x) ? 5 : 6)
 *
 * 后半段的运行时锁把 isinf_sign 的结果先落进变量 (不再触发折叠), 在
 * 边界值 +-0 / +-1 / +-Inf / NaN 上验证展开式 (isinf/signbit 三元链)
 * 的求值与 GCC 语义一致: +Inf -> 1, -Inf -> -1, 其余含 NaN -> 0.
 * 这里用标量变量传递 Inf (数组初始化器的 long double 常量是另一个
 * 已知缺陷, 与本判据无关).
 */

extern int link_failure (int);

#define CHECK_ALL(x) \
    if (__builtin_isinf_sign (x) \
        != (__builtin_isinf (x) ? (__builtin_signbit (x) ? -1 : 1) : 0)) \
      link_failure (__LINE__); \
    if ((_Bool)__builtin_isinf_sign (x) != (__builtin_isinf (x) != 0)) \
      link_failure (__LINE__); \
    if ((__builtin_isinf_sign (x) != 0) != (__builtin_isinf (x) != 0)) \
      link_failure (__LINE__); \
    if ((__builtin_isinf_sign (x) ? 5 : 6) != (__builtin_isinf (x) ? 5 : 6)) \
      link_failure (__LINE__);

void __attribute__ ((__noinline__)) test_sign_float (float x)
{
  CHECK_ALL (x)
}

void __attribute__ ((__noinline__)) test_sign_double (double x)
{
  CHECK_ALL (x)
}

void __attribute__ ((__noinline__)) test_sign_ldouble (long double x)
{
  CHECK_ALL (x)
}

static int check_values (float f, double d, long double ld)
{
  int sf = __builtin_isinf_sign (f);
  int sd = __builtin_isinf_sign (d);
  int sl = __builtin_isinf_sign (ld);
  if (sf != (__builtin_isinf (f) ? (__builtin_signbit (f) ? -1 : 1) : 0))
    return 1;
  if (sd != (__builtin_isinf (d) ? (__builtin_signbit (d) ? -1 : 1) : 0))
    return 2;
  if (sl != (__builtin_isinf (ld) ? (__builtin_signbit (ld) ? -1 : 1) : 0))
    return 3;
  return 0;
}

int main (void)
{
  test_sign_float (1.0f);
  test_sign_double (1.0);
  test_sign_ldouble (1.0L);

  if (check_values (0.0f, 0.0, 0.0L))
    return 100;
  if (check_values (-0.0f, -0.0, -0.0L))
    return 101;
  if (check_values (1.0f, 1.0, 1.0L))
    return 102;
  if (check_values (-1.0f, -1.0, -1.0L))
    return 103;
  if (check_values (__builtin_inff (), __builtin_inf (), __builtin_infl ()))
    return 104;
  if (check_values (-__builtin_inff (), -__builtin_inf (), -__builtin_infl ()))
    return 105;
  if (check_values (__builtin_nanf (""), __builtin_nan (""),
                    __builtin_nanl ("")))
    return 106;
  return 0;
}
