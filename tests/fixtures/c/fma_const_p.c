/* fma 常量折叠的溢出/下溢闸门回归夹具.
 *
 * gcc.dg/torture/builtin-math-8.c 用 __builtin_constant_p 验证 GCC 的
 * MPFR 折叠语义: 结果在目标格式下溢出成 ±Inf、或非零值下溢成 ±0 时
 * **不**折成常量 (real_from_mpfr 的失败面). 6 个极值组合必须判 0.
 *
 * 本夹具不链 libm: constant_p 的实参若真被折成常量, 不会留下 fma
 * 调用; 而该折却没折的 fma* 调用会让链接直接失败 —— 两个方向都测.
 */

int main(void)
{
    /* 正常折叠: constant_p 为 1, 且值正确. 折叠失败会让下面的 fma*
     * 调用变成未定义符号. */
    if (__builtin_constant_p(__builtin_fma(1.0, 1.0, 1.0)) != 1) return __LINE__;
    if (__builtin_fma(2.0, 3.0, 1.0) != 7.0) return __LINE__;
    if (__builtin_fmaf(2.0f, 3.0f, 1.0f) != 7.0f) return __LINE__;
    if (__builtin_fmal(2.0L, 3.0L, 1.0L) != 7.0L) return __LINE__;

    /* double: 上溢成 inf / 下溢成 0, 数学结果有限或非零 => 非常量 */
    if (__builtin_constant_p(__builtin_fma(__DBL_MAX__, __DBL_MAX__, 0.0)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fma(__DBL_MAX__, 1.0, __DBL_MAX__)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fma(__DBL_MIN__, __DBL_MIN__, 0.0)) != 0)
        return __LINE__;

    /* float: f64 通道里 1e77 仍有限, 转 f32 才成 inf; 1e-76 转 f32 成 0 */
    if (__builtin_constant_p(__builtin_fmaf(__FLT_MAX__, __FLT_MAX__, 0.0f)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fmaf(__FLT_MAX__, 1.0f, __FLT_MAX__)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fmaf(__FLT_MIN__, __FLT_MIN__, 0.0f)) != 0)
        return __LINE__;

    /* long double: 实参在 f64 中已失真 (LDBL_MAX→inf, LDBL_MIN→0) */
    if (__builtin_constant_p(__builtin_fmal(__LDBL_MAX__, __LDBL_MAX__, 0.0L)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fmal(__LDBL_MAX__, 1.0L, __LDBL_MAX__)) != 0)
        return __LINE__;
    if (__builtin_constant_p(__builtin_fmal(__LDBL_MIN__, __LDBL_MIN__, 0.0L)) != 0)
        return __LINE__;

    return 0;
}
