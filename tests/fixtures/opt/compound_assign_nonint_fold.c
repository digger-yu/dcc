/* 复合赋值的帧 RMW 折叠只允许整型：float/double 的同尺寸槽曾被折成整数 ALU。
 *
 * 缺陷：`try_int32_rmw` 判据只查 `var_access_shape` 的字节数（`sz == 4`），
 * 于是 `float f; f += 2;` 满足「4 字节具名局部 + RHS 整型常量」，
 * 被发成 `addl $2, -off(%r13)` —— 把 2 加在 IEEE-754 的**位模式**上：
 *
 *     float f = 1.5f;  f += 2;   ->  0x3FC00000 + 2 = 0x3FC00002
 *     printf("%.3f", f);         ->  实测 1.500，正确 3.500
 *
 * 同一处判据还漏了指针：`p += n` 的元素缩放发生在 binop 发射
 * （`needs_scale` / `bytes_off = v * scale`），而折叠看到的是**未缩放**的源码常量，
 * 折了就会少乘 `sizeof(*p)`。本夹具把两类都钉住，并给出正向对照：
 * 4 字节 int 与 8 字节整型仍然折叠（值必须与 gcc 一致）。
 *
 * 覆盖面：float/double 的 += -= *=，带 `&` 的（真实帧槽）与不带 `&` 的（寄存器家）
 * 两条路径；指针 += -= 的缩放；long/unsigned long 的 += -= |= &= ^=；
 * char/short 的复合赋值；以及 int 的正向对照。
 */
#include <stdio.h>

static int fails;

#define EXPECT(got, want, name)                                                                  \
    do {                                                                                         \
        long long got_ = (long long)(got);                                                       \
        long long want_ = (long long)(want);                                                     \
        if (got_ != want_) {                                                                     \
            printf("FAIL %s: got %lld want %lld\n", (name), got_, want_);                        \
            fails++;                                                                             \
        }                                                                                       \
    } while (0)

#define EXPECT_D(got, want, name)                                                                \
    do {                                                                                         \
        double got_ = (double)(got);                                                             \
        double want_ = (double)(want);                                                           \
        if (!(got_ > want_ - 1e-9 && got_ < want_ + 1e-9)) {                                     \
            printf("FAIL %s: got %.6f want %.6f\n", (name), got_, want_);                        \
            fails++;                                                                             \
        }                                                                                       \
    } while (0)

struct S {
    long a, b, c;
};

/* 1：float 复合赋值，寄存器家路径（不取地址） */
static double float_home(void) {
    float f = 1.5f;
    f += 2;
    f -= 0.25f;
    f *= 2;
    return (double)f;
}

/* 2：float 复合赋值，帧槽路径（取地址 ⇒ 失去寄存器家） */
static double float_slot(void) {
    float f = 1.5f;
    float *p = &f;
    f += 2;
    f *= 3;
    return (double)f + (double)*p;
}

/* 3：double 复合赋值（8 字节，若只按宽度放行就会被折成 addq） */
static double double_slot(void) {
    double d = 2.25;
    double *p = &d;
    d += 1;
    d *= 4;
    d -= 0.5;
    return d + *p;
}

/* 4：指针复合赋值的元素缩放（struct S 是 24 字节） */
static long ptr_scale(void) {
    struct S arr[4];
    struct S *p = arr;
    struct S *q = &arr[1];
    p += 2;
    p -= 1;
    return (long)(p - arr) + (long)(q - arr);
}

/* 5：8 字节整型的读写改（帧槽路径；这是新加的 B64 折叠） */
static long long wide_rmw(void) {
    long long v = 5;
    long long *p = &v;
    v += 7;
    v -= 2;
    v |= 0x30;
    v &= 0x7f;
    v ^= 1;
    return v + *p;
}

/* 6：4 字节整型的正向对照（B32 折叠必须继续生效） */
static int int_rmw(void) {
    int i = 100;
    int *p = &i;
    i += 5;
    i -= 3;
    i *= 2;
    return i + *p;
}

/* 7：窄整型（1/2 字节）不折叠，但值必须对 */
static int narrow_rmw(void) {
    char c = 10;
    short s = 1000;
    char *cp = &c;
    short *sp = &s;
    c += 3;
    s -= 24;
    return (int)c + (int)s + (int)*cp + (int)*sp;
}

int main(void) {
    EXPECT_D(float_home(), 6.5, "float_home");
    EXPECT_D(float_slot(), 21.0, "float_slot");
    EXPECT_D(double_slot(), 25.0, "double_slot");
    EXPECT(ptr_scale(), 2, "ptr_scale");
    EXPECT(wide_rmw(), 118, "wide_rmw");
    EXPECT(wide_rmw(), 118, "wide_rmw/again");
    EXPECT(int_rmw(), 408, "int_rmw");
    EXPECT(narrow_rmw(), 13 + 976 + 13 + 976, "narrow_rmw");

    if (fails) {
        printf("compound_assign_nonint_fold: %d FAIL\n", fails);
        return 1;
    }
    printf("compound_assign_nonint_fold: OK\n");
    return 0;
}
