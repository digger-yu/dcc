/* 普通 libm 名的常量折叠与 pow 恒等化简 (implicit_builtins pass) 回归夹具.
 *
 * gcc.dg/torture/builtin-math-1.c 是 dg-do link: 普通 libm 名
 * (sqrt(0.0)/exp(1.0)/...) 的常量实参必须折成字面量, 变量实参的
 * pow(x,±0)/pow(1,y) 必须按 C99 F.10.4.4 化简成 1, 判据里的 link_error
 * 才能整条消失. 本夹具不链 libm: 任何一处漏折都会在链接期变成
 * undefined reference to `sqrt'/`pow' 等.
 *
 * 覆盖的修复面:
 *   1. 普通 libm 名 -> __builtin_* 改写 (const_eval 只认内建前缀, 且
 *      改写前的浮点比较器把两侧截断成 i128, 范围判据根本折不动)
 *   2. pow 恒等化简 (double/float/long double 三个精度)
 *   3. long double 对照在 80 位域比较 (2.71L 不可无损降 f64)
 *   4. fold_float 按目标类型舍入: float 表达式结果回 F32
 */

extern void link_error(int);

extern double sqrt(double);
extern float sqrtf(float);
extern long double sqrtl(long double);
extern double cbrt(double);
extern double exp(double);
extern long double expl(long double);
extern double log(double);
extern double sin(double);
extern double cos(double);
extern double tan(double);
extern double atan(double);
extern double pow(double, double);
extern float powf(float, float);
extern long double powl(long double, long double);

static void check(double d, float f, long double ld)
{
    /* 常量判据: 普通名 + 全常量实参. */
    if (sqrt(0.0) != 0.0) link_error(__LINE__);
    if (sqrt(1.0) != 1.0) link_error(__LINE__);
    if (sqrt(2.0) <= 1.41 || sqrt(2.0) >= 1.42) link_error(__LINE__);
    if (cbrt(-1.0) != -1.0) link_error(__LINE__);
    if (exp(0.0) != 1.0) link_error(__LINE__);
    if (exp(1.0) <= 2.71 || exp(1.0) >= 2.72) link_error(__LINE__);
    if (log(1.0) != 0.0) link_error(__LINE__);
    if (sin(0.0) != 0.0) link_error(__LINE__);
    if (cos(0.0) != 1.0) link_error(__LINE__);
    if (tan(0.0) != 0.0) link_error(__LINE__);
    if (atan(0.0) != 0.0) link_error(__LINE__);
    if (4.0 * atan(1.0) <= 3.14 || 4.0 * atan(1.0) >= 3.15) link_error(__LINE__);

    /* 精度变体: f/l 后缀走 libm_builtins 的名字表. */
    if (sqrtf(2.0f) <= 1.41f || sqrtf(2.0f) >= 1.42f) link_error(__LINE__);
    if (sqrtl(2.0L) <= 1.41L || sqrtl(2.0L) >= 1.42L) link_error(__LINE__);
    if (expl(1.0L) <= 2.71L || expl(1.0L) >= 2.72L) link_error(__LINE__);

    /* pow 恒等: 运行期实参 + 常量指数/底数. 被丢的实参只是参数
     * 读取, 无副作用. */
    if (pow(d, 0.0) != 1.0) link_error(__LINE__);
    if (pow(1.0, d) != 1.0) link_error(__LINE__);
    if (powf(f, 0.0f) != 1.0f) link_error(__LINE__);
    if (powf(1.0f, f) != 1.0f) link_error(__LINE__);
    if (powl(ld, 0.0L) != 1.0L) link_error(__LINE__);
    if (powl(1.0L, ld) != 1.0L) link_error(__LINE__);
}

int main(void)
{
    double d = 2.0;
    float f = 3.0f;
    long double ld = 4.0L;
    check(d, f, ld);
    return 0;
}
