#include <stdio.h>
#define P 8
_Alignas(1) char a;
_Alignas(2) short b;
_Alignas(4) int c;
_Alignas(8) long d;
_Alignas(0) int e;
_Alignas(1 << 10) char f;
_Alignas(P * 2) char g;
_Alignas(64) struct S { char x; char y[7]; } s;
_Alignas(16) union U { int i; char ch[4]; } u;
void h(void) {
    _Alignas(32) int m;
    _Alignas(sizeof (long)) char n;
    static _Alignas(128) int p;
    m = 1; n = 2; p = 4;
    a = 1; b = 2; c = 4; d = 8; e = 16; f = 32; g = 64;
    s.x = 3; s.y[0] = 5; u.i = 7;
    printf("%d %d %d %d %d %d %d\n", a, b, c, (int)d, e, f, g);
    printf("%d %d %d %d %d %d\n", s.x, s.y[0], u.i, m, n, p);
}
int main(void) { h(); return 0; }
