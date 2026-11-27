/* 取整族数学内建的常量折叠回归夹具.
 *
 * gcc.dg/torture/builtin-rounding-1.c 是 dg-do link: TEST 宏同时覆盖
 * double / float / long double 三种精度的 trunc/floor/ceil/round/
 * lround/llround/lfloor/llfloor/lceil/llceil, 全部实参都是常量,
 * 折叠后 .o 不允许残留这些 libm 符号. 本夹具**不链 libm**, 只要有一处
 * 没折成常量, host ld 就会 undefined reference.
 *
 * 覆盖三个常量求值缺口:
 *   - 传统 f/l 后缀 (__builtin_truncl 等) 不剥后缀 => 不走折叠表;
 *   - lfloor/llfloor/lceil/llceil 不在内置名字表 => 无法折叠;
 *   - long double 常量参与比较时 cmp_values 一律拒绝 (宿主无 80-bit
 *     运算) => 即使调用折成常量, 整条条件仍判成 NotConstant.
 */

#define TEST(FN, VALUE, RESULT) \
    do { \
        if (__builtin_##FN(VALUE) != (RESULT)) return __LINE__; \
        if (__builtin_##FN##f(VALUE) != (RESULT)) return __LINE__; \
        if (__builtin_##FN##l(VALUE) != (RESULT)) return __LINE__; \
    } while (0)

int main(void)
{
    /* 非半值: 按方向取整 */
    TEST(trunc, 3.2, 3);
    TEST(floor, -2.8, -3);
    TEST(ceil, -0.7, 0);
    TEST(round, 3.2, 3);
    /* 半值: round 远离零, trunc/floor/ceil 按方向 */
    TEST(trunc, 2.5, 2);
    TEST(floor, 2.5, 2);
    TEST(ceil, 2.5, 3);
    TEST(round, 2.5, 3);
    TEST(trunc, -1.5, -1);
    TEST(floor, -1.5, -2);
    TEST(ceil, -1.5, -1);
    TEST(round, -1.5, -2);
    /* 向 long / long long 取整 */
    TEST(lround, 3.2, 3);
    TEST(lround, -2.8, -3);
    TEST(llround, 2.5, 3);
    TEST(llround, -0.7, -1);
    /* GCC 扩展的 lfloor/llfloor/lceil/llceil 族 */
    TEST(lfloor, -0.7, -1);
    TEST(lfloor, 2.5, 2);
    TEST(llfloor, -2.8, -3);
    TEST(lceil, -2.8, -2);
    TEST(lceil, 3.2, 4);
    TEST(llceil, 0.01, 1);
    /* long double 值无损降至 f64 后比较 (1e18 = 2^18*5^18, 尾数可精确表示) */
    if (__builtin_floorl(1e18) != 1000000000000000000L) return 100;
    if (__builtin_ceill(-0.5) != 0) return 101;
    return 0;
}
