/* __builtin_roundevenf128 常量折叠回归夹具.
 *
 * gcc.dg/torture/builtin-round-roundevenf128.c 是 dg-do link: 6 个判据的
 * 实参全是 binary128 常量, 编译期必须折成常量, link_error 引用才会消失.
 * 本夹具锁住两层行为:
 *   1) 折叠本身: __builtin_constant_p 必须为真 -- 实参拼接
 *      (`0x1p64f128 + 0.5f128`) 走 float128::add 的 128 位整数尾数通道,
 *      外层 roundeven 再走 float128::roundeven, 比较走 float128::cmp;
 *   2) 语义: 半值 ties-to-even、2^64±0.5 / 2^63±0.5 的舍入方向, 以及
 *      0x1p64+0.501 -> 2^64+1 (f64/80 位中转都会把 0.501 丢到 0.5 附近,
 *      只有真 113 位尾数能区分).
 */

int main(void)
{
    /* 折叠判据: 不回落到运行期 libgcc TFmode 例程. */
    if (!__builtin_constant_p(__builtin_roundevenf128(0x1p64f128 + 0.5f128)))
        return 1;
    if (!__builtin_constant_p(__builtin_roundevenf128(0x1p64f128 + 0.501f128)))
        return 2;
    /* gcc.dg 原用例的 6 个判据. */
    if (__builtin_roundevenf128(0x1p64f128 + 0.5f128) != 0x1p64f128)
        return 3;
    if (__builtin_roundevenf128(0x1p63f128 + 0.5f128) != 0x1p63f128)
        return 4;
    if (__builtin_roundevenf128(0x1p63f128 - 0.5f128) != 0x1p63f128)
        return 5;
    if (__builtin_roundevenf128(0x1p64f128 - 0.5f128) != 0x1p64f128)
        return 6;
    if (__builtin_roundevenf128(0x1p64f128 + 0.501f128) != 0x1p64f128 + 1.0f128)
        return 7;
    if (__builtin_roundevenf128(0x1.C00000000000039A5653p1f128) != 0x1p2f128)
        return 8;
    /* 半值到偶: 0.5 -> 0, 1.5 -> 2, 2.5 -> 2. */
    if (__builtin_roundevenf128(0.5f128) != 0)
        return 9;
    if (__builtin_roundevenf128(1.5f128) != 2.0f128)
        return 10;
    if (__builtin_roundevenf128(2.5f128) != 2.0f128)
        return 11;
    /* 已是整数 / Inf 原样返回. */
    if (__builtin_roundevenf128(0x1p64f128) != 0x1p64f128)
        return 12;
    if (__builtin_roundevenf128(__builtin_inff128()) != __builtin_inff128())
        return 13;
    return 0;
}
