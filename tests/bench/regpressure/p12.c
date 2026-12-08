/* 寄存器压力微基准：12 个活跃累加器（超过 x86_64 可用通用号数的典型形态）。
 * 口径同 p4.c。 */
#include <stdio.h>
#include <stdlib.h>

unsigned long run(const long *a, unsigned long n)
{
    unsigned long s0 = a[0];
    unsigned long s1 = a[1];
    unsigned long s2 = a[2];
    unsigned long s3 = a[3];
    unsigned long s4 = a[4];
    unsigned long s5 = a[5];
    unsigned long s6 = a[6];
    unsigned long s7 = a[7];
    unsigned long s8 = a[0];
    unsigned long s9 = a[1];
    unsigned long s10 = a[2];
    unsigned long s11 = a[3];

    for (unsigned long i = 0; i < n; i++) {
        s0 = s0 * 3 + s1;
        s1 = s1 * 3 + s2;
        s2 = s2 * 3 + s3;
        s3 = s3 * 3 + s4;
        s4 = s4 * 3 + s5;
        s5 = s5 * 3 + s6;
        s6 = s6 * 3 + s7;
        s7 = s7 * 3 + s8;
        s8 = s8 * 3 + s9;
        s9 = s9 * 3 + s10;
        s10 = s10 * 3 + s11;
        s11 = s11 * 3 + s0;
    }
    return s0 + s1 + s2 + s3 + s4 + s5 + s6 + s7 + s8 + s9 + s10 + s11;
}

int main(int argc, char **argv)
{
    long a[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    unsigned long n = (argc > 1) ? (unsigned long)atol(argv[1]) : 10000000UL;
    printf("%lu\n", run(a, n));
    return 0;
}
