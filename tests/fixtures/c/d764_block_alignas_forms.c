#include <stdio.h>
void g(void) {
    _Alignas(8) int a = 3;
    _Alignas(16) char buf[4];
    _Alignas(long) char b;
    _Alignas(sizeof (long)) int c;
    _Alignas(0) int d;
    _Alignas(4) char e;
    enum { E = 32 };
    _Alignas(E) int f;
    static _Alignas(64) int s;
    int _Alignas(8) v;
    buf[0] = 1; b = 2; c = 4; d = 8; e = 16; f = 32; s = 64; v = 128;
    printf("%d %d %d %d %d %d %d %d\n", a, (int)buf[0], (int)b, c, d, (int)e, f, v);
    printf("s %d sum %d\n", s, a + buf[0] + b + c + d + e + f + v);
}
int main(void) { g(); return 0; }
