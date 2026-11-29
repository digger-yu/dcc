/* const 内建的自反比较折叠：F(x) != F(x) 必须整条消失，
   link_failure 引用不得留下（dg-do link 判据）。浮点/复数依赖
   -ffast-math 的无 NaN 假设；位操作与 abs 族始终成立。 */
/* abs 族必须带原型：宿主 gcc 15 在 gnu17/gnu23 下都对隐式声明交
   `error: implicit declaration of function 'abs'`，本户的 E0017 同档。 */
#include <stdlib.h>
#include <inttypes.h>
#include <strings.h>
extern void link_failure(void);

static void check_fp(double d, float f, long double ld, char *p)
{
    if (__builtin_cos(d) != __builtin_cos(d)) link_failure();
    if (__builtin_cosf(f) != __builtin_cosf(f)) link_failure();
    if (__builtin_cosl(ld) != __builtin_cosl(ld)) link_failure();
    if (__builtin_sqrt(d) != __builtin_sqrt(d)) link_failure();
    if (__builtin_nan(p) != __builtin_nan(p)) link_failure();
    if (__builtin_nans(p) != __builtin_nans(p)) link_failure();
    if (__builtin_nanf(p) != __builtin_nanf(p)) link_failure();
    if (__builtin_nansl(p) != __builtin_nansl(p)) link_failure();
    if (__builtin_lceil(d) != __builtin_lceil(d)) link_failure();
    if (__builtin_llfloor(d) != __builtin_llfloor(d)) link_failure();
    if (__builtin_lrintf(f) != __builtin_lrintf(f)) link_failure();
    if (__builtin_llroundl(ld) != __builtin_llroundl(ld)) link_failure();
}

static void check_int(int i, long l, long long ll)
{
    if (__builtin_clz(i) != __builtin_clz(i)) link_failure();
    if (__builtin_ctzl(l) != __builtin_ctzl(l)) link_failure();
    if (__builtin_clrsbll(ll) != __builtin_clrsbll(ll)) link_failure();
    if (__builtin_ffs(i) != __builtin_ffs(i)) link_failure();
    if (__builtin_parityl(l) != __builtin_parityl(l)) link_failure();
    if (__builtin_popcountll(ll) != __builtin_popcountll(ll)) link_failure();
    if (__builtin_bswap64(ll) != __builtin_bswap64(ll)) link_failure();
    /* 裸标准名（无 __builtin_ 前缀）同属 const 函数。 */
    if (abs(i) != abs(i)) link_failure();
    if (labs(l) != labs(l)) link_failure();
    if (imaxabs(ll) != imaxabs(ll)) link_failure();
    if (ffs(i) != ffs(i)) link_failure();
}

int main(void)
{
    check_fp(1.0, 1.0f, 1.0L, "0");
    check_int(1, 1L, 1LL);
    return 0;
}
