extern void link_error(int);

extern float sqrtf(float);
extern double sqrt(double);
extern long double sqrtl(long double);

#define TEST(SUFFIX, TYPE, ZERO, ROOT)                                       \
    int test##SUFFIX(TYPE x, int *res)                                        \
    {                                                                         \
        TYPE root = ROOT(x);                                                  \
        res[0] = root < ZERO;                                                 \
        if (res[0]) link_error(__LINE__);                                     \
        res[1] = root <= ZERO;                                                \
        if (res[1] != (x == ZERO)) link_error(__LINE__);                      \
        res[2] = root == ZERO;                                                \
        if (res[2] != (x == ZERO)) link_error(__LINE__);                      \
        res[3] = root != ZERO;                                                \
        if (res[3] != (x != ZERO)) link_error(__LINE__);                      \
        res[4] = root > ZERO;                                                 \
        if (res[4] != (x > ZERO)) link_error(__LINE__);                       \
        res[5] = root >= ZERO;                                                \
        if (!res[5]) link_error(__LINE__);                                    \
        if (ZERO > root) link_error(__LINE__);                                \
        if (!(ZERO <= root)) link_error(__LINE__);                            \
        if ((ZERO >= root) != (x == ZERO)) link_error(__LINE__);             \
        if ((ZERO == root) != (x == ZERO)) link_error(__LINE__);             \
        if ((ZERO != root) != (x != ZERO)) link_error(__LINE__);             \
        if ((ZERO < root) != (x > ZERO)) link_error(__LINE__);               \
        return res[0] | (res[1] << 1) | (res[2] << 2) | (res[3] << 3)         \
            | (res[4] << 4) | (res[5] << 5);                                  \
    }

TEST(f, float, 0.0f, sqrtf)
TEST(d, double, 0.0, sqrt)
TEST(l, long double, 0.0L, sqrtl)

int main(void)
{
    int res[6];
    if (testf(0.0f, res) != 38 || testf(-0.0f, res) != 38 || testf(4.0f, res) != 56)
        return 1;
    if (testd(0.0, res) != 38 || testd(-0.0, res) != 38 || testd(4.0, res) != 56)
        return 2;
    if (testl(0.0L, res) != 38 || testl(-0.0L, res) != 38 || testl(4.0L, res) != 56)
        return 3;
    return 0;
}
