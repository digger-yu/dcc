#include <stdio.h>
/* D767：降位那一问的**收侧**——每一形 gcc 都 `rc=0` 落产物，本站不许多拒。
 * 只打印值（不打印对齐与偏移：那两样归 🔴 `D765`，本站量不到）。 */
_Alignas(8) char a;                    /* 抬 */
_Alignas(4) int b;                     /* 与天然相等 */
_Alignas(0) short c;                   /* 0 那一格闭嘴 */
_Alignas(long double) int d;           /* 类型形抬 */
_Alignas(int) char e;                  /* 类型形：4 抬过 1 */
struct P { char x; int y; } __attribute__((packed)) p; /* 天然 1，属性不参与那一问 */
_Alignas(8) long f __attribute__((aligned(1)));        /* 声明符后的属性既不抬也不降 */
typedef int T;
_Alignas(8) T g; /* 前置那一形（夹在类型名与声明符之间的那一格是 🔴 `D783`） */
struct S { _Alignas(8) int m; _Alignas(16) char n; } s;
struct Q { _Alignas(1) int; } qz; /* 无名那一位不问 */
void h(void) {
    _Alignas(16) int m;
    _Alignas(long double) long n;
    static _Alignas(8) int st;
    m = 1;
    n = 2;
    st = 4;
    a = 8;
    b = 16;
    c = 32;
    d = 64;
    e = 3;
    p.x = 5;
    p.y = 7;
    f = 11;
    g = 13;
    s.m = 17;
    s.n = 19;
    printf("%d %d %d %d %d\n", a, b, (int)c, d, e);
    printf("%d %d %ld %d %d\n", p.x, p.y, f, g, m);
    printf("%d %d %d %d\n", (int)n, st, s.m, s.n);
}
int main(void) {
    h();
    return 0;
}
