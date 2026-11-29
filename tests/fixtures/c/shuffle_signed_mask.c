/* __builtin_shuffle 的掩码语义按 GCC 的实际实现分两条：
   变量掩码按元素类型符号扩展后对元素总数取模（pr128080 的 -1 → 511），
   常量掩码按位模式无符号解释再取模（pr128451 的 -1 → 255）。 */
typedef signed char V __attribute__((vector_size (256)));
typedef signed char W __attribute__((vector_size (8)));
typedef unsigned char U __attribute__((vector_size (256)));

V x, y, r, m;
W a, b, s;

int main(void)
{
    int i;
    for (i = 0; i < 256; i++) {
        x[i] = 1;
        y[i] = 2;
    }
    for (i = 0; i < 8; i++) {
        a[i] = 3;
        b[i] = 4;
    }
    /* 变量掩码 -1：-1 mod 512 = 511 → y[255] */
    for (i = 0; i < 256; i++)
        m[i] = 0;
    m[1] = -1;
    r = __builtin_shuffle(x, y, m);
    if (r[0] != 1 || r[1] != 2)
        return 1;
    /* 常量掩码 -1：位模式 255 → x[255] */
    r = __builtin_shuffle(x, y, (V){0, -1});
    if (r[0] != 1 || r[1] != 1)
        return 2;
    /* -1 mod 16 = 15 → b[7] */
    s = __builtin_shuffle(a, b, (W){0, -1});
    if (s[0] != 3 || s[1] != 4)
        return 3;
    /* 无符号掩码 255 是正数，仍选 255 → x[255] */
    r = __builtin_shuffle(x, y, (U){0, 255});
    if (r[0] != 1 || r[1] != 1)
        return 4;
    return 0;
}
