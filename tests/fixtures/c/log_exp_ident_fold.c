extern void link_error(void);

#define T(FUNC1, FUNC2, CMP, TYPE, C_TY, ID)                       \
void test_##FUNC1##_##FUNC2##_##ID(TYPE x)                         \
{                                                                  \
    TYPE a = 10.0##C_TY;                                           \
    TYPE t1 = __builtin_##FUNC1(x);                                \
    _Bool b1 = t1 CMP a;                                           \
    TYPE t2 = __builtin_##FUNC2(a);                                \
    _Bool b2 = x CMP t2;                                           \
    if (b1 != b2)                                                  \
        link_error();                                              \
}

#define TEST(FUNC1, FUNC2, TYPE, C_TY)                             \
    T(FUNC1, FUNC2, <=, TYPE, C_TY, 1)                             \
    T(FUNC1, FUNC2, >=, TYPE, C_TY, 2)

#define TEST_ALL(TYPE, C_TY, F_TY)                                  \
    TEST(exp##F_TY, log##F_TY, TYPE, C_TY)                          \
    TEST(exp2##F_TY, log2##F_TY, TYPE, C_TY)                        \
    TEST(exp10##F_TY, log10##F_TY, TYPE, C_TY)                      \
    TEST(log##F_TY, exp##F_TY, TYPE, C_TY)                          \
    TEST(log2##F_TY, exp2##F_TY, TYPE, C_TY)                        \
    TEST(log10##F_TY, exp10##F_TY, TYPE, C_TY)

TEST_ALL(double, , )
TEST_ALL(float, f, f)
TEST_ALL(long double, L, l)

static int mismatches;

static void change_constant(double *p)
{
    *p = 20.0;
}

static void changed_local(double x)
{
    double a = 10.0;
    double t1 = __builtin_exp(x);
    _Bool b1 = t1 <= a;
    a = 20.0;
    double t2 = __builtin_log(a);
    _Bool b2 = x <= t2;
    if (b1 != b2)
        mismatches++;
}

static void escaped_local(double x)
{
    double a = 10.0;
    double t1 = __builtin_exp(x);
    _Bool b1 = t1 <= a;
    change_constant(&a);
    double t2 = __builtin_log(a);
    _Bool b2 = x <= t2;
    if (b1 != b2)
        mismatches++;
}

int main(void)
{
    changed_local(2.99);
    escaped_local(2.99);
    return mismatches != 2;
}
