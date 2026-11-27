/* logb/significand/浮点分类谓词的常量折叠回归夹具.
 *
 * gcc.dg/torture/builtin-logb-1.c 是 dg-do link: 所有 __builtin_logb*、
 * __builtin_significand* 调用都必须折成常量, 判据里的 link_error 才能
 * 整条消失; 该折没折的调用会留下未定义的 link_error 和 libm 符号, 让
 * 链接直接失败. 本夹具不链 libm, 两个方向都测.
 *
 * 覆盖的修复面:
 *   1. logb 位型折叠 (含次正规数; -NaN 必须保持符号位)
 *   2. significand 尾数折叠 (指数归一到 [1,2), 符号保留)
 *   3. isnan/isinf/isfinite/signbit 谓词的常量折叠
 *   4. 条件里的浮点除法不再阻止整条条件折叠
 */

extern void link_error(int);

#define CKSGN_F(X, Y) (__builtin_copysignf(1.0f, (X)) != __builtin_copysignf(1.0f, (Y)))
#define CKSGN(X, Y) (__builtin_copysign(1.0, (X)) != __builtin_copysign(1.0, (Y)))
#define CKSGN_L(X, Y) (__builtin_copysignl(1.0L, (X)) != __builtin_copysignl(1.0L, (Y)))

static void check(void)
{
    /* logb: 精确二进制指数 (不取整), 含次正规数端点. */
    if (__builtin_logb(-0x1p40) != 40.0) link_error(__LINE__);
    if (__builtin_logb(-100 / 3.0) != 5.0) link_error(__LINE__);
    if (__builtin_logb(-1 / 3.0) != -2.0) link_error(__LINE__);
    if (__builtin_logbf(1024.0f) != 10.0f) link_error(__LINE__);
    if (__builtin_logbl(0x1p-5L) != -5.0L) link_error(__LINE__);
    if (__builtin_logb(__DBL_MIN__ / 2) != -1023.0) link_error(__LINE__);
    if (__builtin_ilogb(0x1p40) != 40) link_error(__LINE__);
    if (__builtin_ilogbf(-1.5f) != 0) link_error(__LINE__);

    /* logb(-1.0) 是 +0.0: 指数结果不带输入符号. */
    if (CKSGN_F(__builtin_logbf(-1.0f), 0.0f)) link_error(__LINE__);

    /* logb(±Inf) = +Inf; logb(NaN) 是 NaN 且 -NaN 保持符号位. */
    if (!__builtin_isinf(__builtin_logb(__builtin_inf()))) link_error(__LINE__);
    if (!__builtin_isinf(__builtin_logb(-__builtin_inf()))) link_error(__LINE__);
    if (!__builtin_isnan(__builtin_logbl(__builtin_nanl("")))) link_error(__LINE__);
    if (CKSGN(__builtin_logb(-__builtin_nan("")), -__builtin_nan(""))) link_error(__LINE__);
    if (CKSGN_F(__builtin_logbf(-__builtin_nanf("")), -__builtin_nanf(""))) link_error(__LINE__);
    if (CKSGN_L(__builtin_logbl(-__builtin_nanl("")), -__builtin_nanl(""))) link_error(__LINE__);

    /* significand: 尾数归一到 [1,2), 符号保留; ±0/±Inf/NaN 原样. */
    if (__builtin_significand(-0x1p-5) != -1.0) link_error(__LINE__);
    if (__builtin_significand(1.5) != 1.5) link_error(__LINE__);
    if (__builtin_significand(0x1p5) != 1.0) link_error(__LINE__);
    if (__builtin_significand(100 / 3.0) != 100 / 96.0) link_error(__LINE__);
    if (__builtin_significandf(9.0f) != 1.125f) link_error(__LINE__);
    if (__builtin_significandl(-0x1p-5L) != -1.0L) link_error(__LINE__);
    if (!__builtin_isinf(__builtin_significand(__builtin_inf()))) link_error(__LINE__);
    if (CKSGN(__builtin_significand(-__builtin_inf()), -__builtin_inf())) link_error(__LINE__);

    /* 浮点分类谓词直接作用于常量. */
    if (__builtin_signbit(-0.0) != 1) link_error(__LINE__);
    if (__builtin_signbitf(-0.0f) != 1) link_error(__LINE__);
    if (__builtin_isfinite(1.0) != 1) link_error(__LINE__);
    if (__builtin_isinf_sign(-__builtin_inf()) != -1) link_error(__LINE__);
    if (__builtin_isinf_sign(__builtin_nan("")) != 0) link_error(__LINE__);
}

int main(void)
{
    check();
    return 0;
}
