/* 取整族对整值实参的恒等折叠回归夹具.
 *
 * gcc.dg/torture/builtin-integral-1.c 是 dg-do link: ceil/floor/
 * nearbyint/rint/round/trunc 与 lround/llround/lrint/llrint/lceil/
 * llceil/lfloor/llfloor 的实参是整型变量 i1, 与 i1 或 (RET)(FP)i1
 * 比较后整条条件必须折成常量, 否则 .o 里残留 link_failure 引用,
 * host ld 报 undefined reference. 本夹具沿用同一判据: link_failure
 * 只声明不定义, 漏折即链接失败.
 *
 * 后半段的运行时锁盯边界值: 取整调用与比较另一侧经历同一舍入路径
 * (int -> float 的舍入对两边一致), 所以恒等对任意 int 都成立;
 * 而 lroundf(i1) 与裸 i1 比较并不恒等 (i1 超 f32 精确整数范围时
 * 先转 float 再取整会改值), 折了就是语义错误.
 */

extern int link_failure (int);

#define CHECK_FN(FN) \
    if (__builtin_##FN(i1) != i1) link_failure (__LINE__); \
    if (__builtin_##FN##f(i1) != i1) link_failure (__LINE__); \
    if (__builtin_##FN##l(i1) != i1) link_failure (__LINE__);

#define CHECK_FN_RET(FN, RET) \
    if (__builtin_##FN(i1) != (RET)(double)i1) link_failure (__LINE__); \
    if (__builtin_##FN##f(i1) != (RET)(float)i1) link_failure (__LINE__); \
    if (__builtin_##FN##l(i1) != (RET)(long double)i1) link_failure (__LINE__);

#define CHECK_EXPR(EXPR) \
    if (__builtin_ceill(EXPR) != (EXPR)) link_failure (__LINE__); \
    if (__builtin_lroundl(EXPR) != (long)(long double)(EXPR)) link_failure (__LINE__);

void __attribute__ ((__noinline__)) test (int i1, int i2)
{
    CHECK_FN(ceil)
    CHECK_FN(floor)
    CHECK_FN(nearbyint)
    CHECK_FN(rint)
    CHECK_FN(round)
    CHECK_FN(trunc)
    CHECK_FN_RET(lround, long)
    CHECK_FN_RET(llround, long long)
    CHECK_FN_RET(lrint, long)
    CHECK_FN_RET(llrint, long long)
    CHECK_FN_RET(lceil, long)
    CHECK_FN_RET(llceil, long long)
    CHECK_FN_RET(lfloor, long)
    CHECK_FN_RET(llfloor, long long)

    CHECK_EXPR(5.0)
    CHECK_EXPR((double)i1)
    CHECK_EXPR((float)i1)
    CHECK_EXPR((long double)i1)
    CHECK_EXPR(__builtin_fabs(i1))
    CHECK_EXPR(__builtin_fabsf(i1))
    CHECK_EXPR(__builtin_fabsl(i1))
    CHECK_EXPR(((void)i1, (double)i2))
    CHECK_EXPR((double)i1 + i2)
    CHECK_EXPR((double)i1 - i2)
    CHECK_EXPR((double)i1 * i2)
}

int main (void)
{
    test (1, 2);

    /* 边界值上的运行时语义: 两条路径同样先经历 int -> float 舍入,
     * 恒等必须对极值也成立. */
    int vals[] = { 0, 1, -1, 5, -5, 16777215, 16777216, 16777217,
                   -16777217, 2147483647, -2147483647 - 1 };
    for (int k = 0; k < 11; k++) {
        int v = vals[k];
        if (__builtin_ceil(v) != (double)v) return 200;
        if (__builtin_ceill(v) != (long double)v) return 201;
        if (__builtin_ceilf(v) != (float)v) return 202;
        if (__builtin_lround(v) != (long)(double)v) return 203;
        if (__builtin_lroundf(v) != (long)(float)v) return 204;
        if (__builtin_llrint(v) != (long long)(double)v) return 205;
    }
    return 0;
}
