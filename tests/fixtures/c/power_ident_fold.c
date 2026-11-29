/* power 代数规范化回归夹具.
 *
 * gcc.dg/torture/builtin-power-1.c 在 -ffast-math 下把 sqrt/cbrt/pow 的
 * 组合按实数代数恒等重写（GCC 的 fold_builtin_root / fold_builtin_pow），
 * 左侧与手写等价式比较后整条条件必须折成常量，否则 .o 里残留
 * link_failure 引用、host ld 报 undefined reference. 本夹具沿用同一
 * 判据（link_failure 只声明不定义，漏折即链接失败），覆盖 12 族判据
 * 的 double/float/long double 三份：
 *   sqrt(sqrt(x))      -> pow(x, 1/4)
 *   sqrt(cbrt(x))      -> pow(x, 1/6)
 *   cbrt(sqrt(x))      -> pow(x, 1/6)
 *   cbrt(cbrt(fabs(x)))-> pow(fabs(x), 1/9)
 *   pow(sqrt(x), y)    -> pow(x, y/2)
 *   pow(cbrt(fabs(x)), y) -> pow(fabs(x), y/3)
 *   sqrt(pow(fabs(x), y)) -> pow(fabs(x), y/2)
 *   cbrt(pow(fabs(x), y)) -> pow(fabs(x), y/3)
 *   pow(pow(fabs(x), y), z) -> pow(fabs(x), y*z)
 *   sqrt(a)*sqrt(b)    -> sqrt(a*b)
 *   cbrt(a)*cbrt(b)    -> cbrt(a*b)
 *   pow(a,b)*pow(a,c)  -> pow(a, b+c)
 *
 * 运行时锁只验证「改写后的左手边与手写右手边同值」：两侧都会被同一
 * 规则规范成同一棵树，指数写错（y/3 写成 y/2 之类）会让两侧不等。
 * 数值上 ±0/1ulp 级的差异属 -ffast-math 许可范围，不在此锁内。
 */

extern int link_failure (int);

extern double fabs (double);
extern double sqrt (double);
extern float sqrtf (float);
extern long double sqrtl (long double);
extern double cbrt (double);
extern float cbrtf (float);
extern long double cbrtl (long double);
extern double pow (double, double);
extern float powf (float, float);
extern long double powl (long double, long double);

#define ROOT_ROOT(FN1, N1, FN2, N2, ABS) \
    if (FN1 (FN2 (ABS (d1))) != pow (ABS (d1), 1.0 / (N1 * N2)) \
        || FN1##f (FN2##f (ABS (f1))) != powf (ABS (f1), 1.0F / (N1 * N2)) \
        || FN1##l (FN2##l (ABS (ld1))) != powl (ABS (ld1), 1.0L / (N1 * N2))) \
      link_failure (__LINE__)

#define POW_ROOT(FN, N, ABS) \
    if (pow (FN (ABS (d1)), d2) != pow (ABS (d1), d2 / N) \
        || powf (FN##f (ABS (f1)), f2) != powf (ABS (f1), f2 / N) \
        || powl (FN##l (ABS (ld1)), ld2) != powl (ABS (ld1), ld2 / N)) \
      link_failure (__LINE__)

#define ROOT_POW(FN, N, ABS) \
    if (FN (pow (ABS (d1), d2)) != pow (ABS (d1), d2 / N) \
        || FN##f (powf (ABS (f1), f2)) != powf (ABS (f1), f2 / N) \
        || FN##l (powl (ABS (ld1), ld2)) != powl (ABS (ld1), ld2 / N)) \
      link_failure (__LINE__)

void __attribute__ ((__noinline__)) test_power (double d1, double d2,
                                                double d3, float f1,
                                                float f2, float f3,
                                                long double ld1,
                                                long double ld2,
                                                long double ld3)
{
  ROOT_ROOT (sqrt, 2, sqrt, 2, );
  ROOT_ROOT (sqrt, 2, cbrt, 3, );
  ROOT_ROOT (cbrt, 3, sqrt, 2, );
  ROOT_ROOT (cbrt, 3, cbrt, 3, fabs);

  POW_ROOT (sqrt, 2, );
  POW_ROOT (cbrt, 3, fabs);

  ROOT_POW (sqrt, 2, fabs);
  ROOT_POW (cbrt, 3, fabs);

  if (pow (pow (fabs (d1), d2), d3) != pow (fabs (d1), d2 * d3)
      || powf (powf (fabs (f1), f2), f3) != powf (fabs (f1), f2 * f3)
      || powl (powl (fabs (ld1), ld2), ld3) != powl (fabs (ld1), ld2 * ld3))
    link_failure (__LINE__);

  if (sqrt (d1) * sqrt (d2) != sqrt (d1 * d2)
      || sqrtf (f1) * sqrtf (f2) != sqrtf (f1 * f2)
      || sqrtl (ld1) * sqrtl (ld2) != sqrtl (ld1 * ld2))
    link_failure (__LINE__);

  if (cbrt (d1) * cbrt (d2) != cbrt (d1 * d2)
      || cbrtf (f1) * cbrtf (f2) != cbrtf (f1 * f2)
      || cbrtl (ld1) * cbrtl (ld2) != cbrtl (ld1 * ld2))
    link_failure (__LINE__);

  if (pow (d1, d2) * pow (d1, d3) != pow (d1, d2 + d3)
      || powf (f1, f2) * powf (f1, f3) != powf (f1, f2 + f3)
      || powl (ld1, ld2) * powl (ld1, ld3) != powl (ld1, ld2 + ld3))
    link_failure (__LINE__);
}

int main (void)
{
  test_power (2.0, 0.5, 3.0, 2.0f, 0.5f, 3.0f, 2.0L, 0.5L, 3.0L);

  /* 运行时锁：两侧经同一规则规范后必须同值（指数写错会不等）。 */
  double d1 = 4.0, d2 = 0.5, d3 = 3.0;
  if (sqrt (sqrt (d1)) != pow (d1, 1.0 / (2 * 2)))
    return 100;
  if (sqrt (cbrt (d1)) != pow (d1, 1.0 / (2 * 3)))
    return 101;
  if (cbrt (cbrt (fabs (d1))) != pow (fabs (d1), 1.0 / (3 * 3)))
    return 102;
  if (pow (sqrt (d1), d2) != pow (d1, d2 / 2))
    return 103;
  if (pow (cbrt (fabs (d1)), d2) != pow (fabs (d1), d2 / 3))
    return 104;
  if (sqrt (pow (fabs (d1), d2)) != pow (fabs (d1), d2 / 2))
    return 105;
  if (pow (pow (fabs (d1), d2), d3) != pow (fabs (d1), d2 * d3))
    return 106;
  if (sqrt (d1) * sqrt (d1) != sqrt (d1 * d1))
    return 107;
  if (pow (d1, d2) * pow (d1, d3) != pow (d1, d2 + d3))
    return 108;
  return 0;
}
