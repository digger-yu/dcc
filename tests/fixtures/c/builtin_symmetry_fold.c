/* 奇偶数学内建的 -ffast-math 规范化：偶函数 F(-x) -> F(x)，
   奇函数 F(-x) -> -F(x)。与同结构自反比较配合后 link_error
   引用必须整条消失（dg-do link 只要求链接成功）。 */
extern void link_error(int);

#define TEST_EVEN(F) do { \
    if (__builtin_##F##f(-xf) != __builtin_##F##f(xf)) link_error(__LINE__); \
    if (__builtin_##F(-x) != __builtin_##F(x)) link_error(__LINE__); \
    if (__builtin_##F##l(-xl) != __builtin_##F##l(xl)) link_error(__LINE__); \
} while (0)

#define TEST_ODD(F) do { \
    if (-__builtin_##F##f(-xf) != __builtin_##F##f(xf)) link_error(__LINE__); \
    if (-__builtin_##F(-x) != __builtin_##F(x)) link_error(__LINE__); \
    if (-__builtin_##F##l(-xl) != __builtin_##F##l(xl)) link_error(__LINE__); \
} while (0)

#define TEST_EVEN_C(F) do { \
    if (__builtin_##F##f(-cxf) != __builtin_##F##f(cxf)) link_error(__LINE__); \
    if (__builtin_##F(-cx) != __builtin_##F(cx)) link_error(__LINE__); \
    if (__builtin_##F##l(-cxl) != __builtin_##F##l(cxl)) link_error(__LINE__); \
} while (0)

#define TEST_ODD_C(F) do { \
    if (-__builtin_##F##f(-cxf) != __builtin_##F##f(cxf)) link_error(__LINE__); \
    if (-__builtin_##F(-cx) != __builtin_##F(cx)) link_error(__LINE__); \
    if (-__builtin_##F##l(-cxl) != __builtin_##F##l(cxl)) link_error(__LINE__); \
} while (0)

static void check(float xf, double x, long double xl)
{
    TEST_EVEN(cos);
    TEST_EVEN(cosh);
    TEST_EVEN(fabs);
    TEST_ODD(sin);
    TEST_ODD(tan);
    TEST_ODD(atan);
    TEST_ODD(cbrt);
    TEST_ODD(round);
    TEST_ODD(trunc);
    TEST_ODD(nearbyint);
}

static void check_c(__complex__ float cxf, __complex__ double cx,
                    __complex__ long double cxl)
{
    TEST_EVEN_C(ccos);
    TEST_EVEN_C(ccosh);
    TEST_ODD_C(csin);
    TEST_ODD_C(cproj);
}

static void check_i(int i, long l, long long ll)
{
    if (__builtin_abs(-i) != __builtin_abs(i)) link_error(__LINE__);
    if (__builtin_labs(-l) != __builtin_labs(l)) link_error(__LINE__);
    if (__builtin_llabs(-ll) != __builtin_llabs(ll)) link_error(__LINE__);
    if (__builtin_imaxabs(-ll) != __builtin_imaxabs(ll)) link_error(__LINE__);
}

int main(void)
{
    check(1.0f, 1.0, 1.0L);
    check_c(1.0f, 1.0, 1.0L);
    check_i(1, 1L, 1LL);
    return 0;
}
