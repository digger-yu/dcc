/* ldexp/scalbn/scalbln 恒等化简与 long double 精确缩放回归夹具.
 *
 * gcc.dg/torture/builtin-ldexp-1.c 是 dg-do link: 判据里的 link_error
 * 必须在编译期整条消失. 覆盖的修复面:
 *   1. 特值底数恒等: f(±0,n)=±0 / f(±Inf,n)=±Inf / f(NaN,n)=NaN
 *      (指数是运行期参数, 纯常量折叠进不去, 靠 implicit_builtins 化简)
 *   2. f(x,0)=x 退化后, `(long)x != (long)x` 形状的整数自反比较
 *   3. long double 的精确 80 位通道: ldexpl/scalbnl/scalblnl 与
 *      exp2l(整数指数) 在 80 位域折叠, LDBL_MIN/MAX 不降 f64
 *   4. LD_MIN/MAX * 2 的幂 = 指数平移 (fold_float 的「无损降 f64」
 *      判据会拒绝 LDBL_MIN, 走 ld_mul_pow2 精确缩放)
 *   5. 负 NaN 经 ldexpf 化简后符号位保留 (CKSGN 判据)
 *
 * 本夹具不链 libm: 任何一处漏折都会变成链接期 undefined reference.
 */

extern void link_error(int);
extern double ldexp(double, int);
extern float ldexpf(float, int);
extern long double ldexpl(long double, int);

#define CKSGN_F(X, Y) (__builtin_copysignf(1.0F, (X)) != __builtin_copysignf(1.0F, (Y)))
#define CKSGN(X, Y) (__builtin_copysign(1.0, (X)) != __builtin_copysign(1.0, (Y)))
#define CKSGN_L(X, Y) (__builtin_copysignl(1.0L, (X)) != __builtin_copysignl(1.0L, (Y)))

static void check(float xf, double x, long double xl, int i, long l)
{
    /* f(±0, n) = ±0, 符号保留. */
    if (ldexp(0.0, i) != 0.0 || CKSGN(ldexp(0.0, i), 0.0)) link_error(__LINE__);
    if (ldexp(-0.0, i) != -0.0 || CKSGN(ldexp(-0.0, i), -0.0)) link_error(__LINE__);
    if (__builtin_ldexpf(0.0f, i) != 0.0f || CKSGN_F(__builtin_ldexpf(0.0f, i), 0.0f)) link_error(__LINE__);
    if (__builtin_ldexpf(-0.0f, i) != -0.0f || CKSGN_F(__builtin_ldexpf(-0.0f, i), -0.0f)) link_error(__LINE__);

    /* f(x, 0) = x, 运行期底数. */
    if ((long)ldexp(x, 0) != (long)x) link_error(__LINE__);
    if ((long)__builtin_ldexpf(xf, 0) != (long)xf) link_error(__LINE__);

    /* f(±Inf, n) = ±Inf; f(NaN, n) = NaN, NaN 符号保留. */
    if (!__builtin_isinf(ldexp(__builtin_inf(), i))
        || CKSGN(ldexp(__builtin_inf(), i), __builtin_inf())) link_error(__LINE__);
    if (!__builtin_isinf(ldexp(-__builtin_inf(), i))
        || CKSGN(ldexp(-__builtin_inf(), i), -__builtin_inf())) link_error(__LINE__);
    if (!__builtin_isnan(__builtin_ldexpf(__builtin_nanf(""), i))) link_error(__LINE__);
    if (!__builtin_isnan(__builtin_ldexpf(-__builtin_nanf(""), i))
        || CKSGN_F(__builtin_ldexpf(-__builtin_nanf(""), i), -__builtin_nanf(""))) link_error(__LINE__);
    if (!__builtin_isnanl(__builtin_ldexpl(-__builtin_nanl(""), i))
        || CKSGN_L(__builtin_ldexpl(-__builtin_nanl(""), i), -__builtin_nanl(""))) link_error(__LINE__);

    /* 全常量对. */
    if (ldexp(5.0, 3) != 40.0) link_error(__LINE__);
    if (ldexpf(-5.0f, -3) != -0.625f) link_error(__LINE__);
    if (__builtin_ldexpl(5.0L, 3) != 40.0L) link_error(__LINE__);

    /* LDBL_MIN/MAX 与 exp2l(整数指数) 的对拍: 80 位域精确缩放. */
    if (__builtin_ldexpl(__LDBL_MIN__, 1) != __LDBL_MIN__ * __builtin_exp2l(1)) link_error(__LINE__);
    if (__builtin_ldexpl(-__LDBL_MIN__, 3) != -__LDBL_MIN__ * __builtin_exp2l(3)) link_error(__LINE__);
    if (__builtin_ldexpl(__LDBL_MAX__, -1) != __LDBL_MAX__ * __builtin_exp2l(-1)) link_error(__LINE__);
    if (__builtin_ldexpl(-__LDBL_MAX__, -5) != -__LDBL_MAX__ * __builtin_exp2l(-5)) link_error(__LINE__);
    if (__LDBL_MIN__ * __builtin_exp2l(3) != __LDBL_MIN__ * 8.0L) link_error(__LINE__);

    /* scalbn/scalbln 同族. */
    if (__builtin_scalbnl(__LDBL_MIN__, 2) != __LDBL_MIN__ * 4.0L) link_error(__LINE__);
    if (__builtin_scalblnl(__LDBL_MAX__, -2) != __LDBL_MAX__ * 0.25L) link_error(__LINE__);
}

int main(void)
{
    check(3.0f, 2.0, 4.0L, 1, 2L);
    return 0;
}
