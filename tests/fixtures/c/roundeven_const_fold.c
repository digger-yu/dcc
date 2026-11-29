/* __builtin_roundeven 常量实参折叠回归夹具.
 *
 * gcc.dg/torture/builtin-round-roundeven.c 是 dg-do link: 编译期把所有
 * 常量实参折成字面量后, 目标文件里不允许残留 roundeven 引用 (glibc 的
 * roundeven 需要 -lm). 本夹具**故意不链接 libm** —— 只要有一处实参没
 * 折叠, host ld 就会报 undefined reference to `roundeven', 链接阶段即
 * 暴露. 这比单纯运行期值检查更严格地锁住"折叠"这一行为本身.
 *
 * 运行期判据同时校验语义: 半值到偶 (roundToIntegralTiesToEven)、
 * 非半值按最近整数、NaN/Inf 原样、roundeven(-0.5)/(-0.0) 的 -0.0
 * 符号保留 (copysign 能区分).
 */

int main(void)
{
    /* 半值到偶: 0.5 -> 0, -0.5 -> -0.0, 2.5 -> 2, 3.5 -> 4, -1.5 -> -2 */
    if (__builtin_roundeven(0.5) != 0) return 1;
    if (__builtin_roundeven(-0.5) != 0) return 2;
    if (__builtin_roundeven(2.5) != 2) return 3;
    if (__builtin_roundeven(3.5) != 4) return 4;
    if (__builtin_roundeven(-1.5) != -2) return 5;
    /* 非半值: 最近整数 */
    if (__builtin_roundeven(3.499) != 3) return 6;
    if (__builtin_roundeven(3.501) != 4) return 7;
    /* 整型实参提升为 double */
    if (__builtin_roundeven(0) != 0) return 8;
    if (__builtin_roundeven(6) != 6) return 9;
    if (__builtin_roundeven(-8) != -8) return 10;
    /* 大值 / Inf / NaN: 原样返回 */
    if (__builtin_roundeven(__DBL_MAX__) != __DBL_MAX__) return 11;
    if (__builtin_roundeven(-__DBL_MAX__) != -__DBL_MAX__) return 12;
    if (__builtin_roundeven(__builtin_inf()) != __builtin_inf()) return 13;
    if (__builtin_roundeven(-__builtin_inf()) != -__builtin_inf()) return 14;
    if (!__builtin_isnan(__builtin_roundeven(__builtin_nan("")))) return 15;
    /* -0.0 符号保留 */
    if (__builtin_copysign(1, __builtin_roundeven(-0.5)) != -1) return 16;
    if (__builtin_copysign(1, __builtin_roundeven(-0.0)) != -1) return 17;
    if (__builtin_copysign(-1, __builtin_roundeven(0.5)) != 1) return 18;
    if (__builtin_copysign(-1, __builtin_roundeven(0.0)) != 1) return 19;
    if (__builtin_copysign(1, __builtin_roundeven(-0.25)) != -1) return 20;
    if (__builtin_copysign(-1, __builtin_roundeven(0.25)) != 1) return 21;
    return 0;
}
