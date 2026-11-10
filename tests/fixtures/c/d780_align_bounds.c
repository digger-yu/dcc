#include <stdio.h>
#define MB (1 << 20)
_Alignas(4096) char a;
_Alignas(65536) char b;
_Alignas(1 << 19) char c;
_Alignas(MB) char d;
_Alignas(262144) struct S { char x; } s;
_Alignas(32768) union U { int i; } u;
static _Alignas(8192) char e;
void f(void) {
    _Alignas(16384) char g;
    _Alignas(256) int h;
    a = 1; b = 2; c = 4; d = 8; e = 16; g = 32; h = 64;
    s.x = 3; u.i = 5;
    printf("%d %d %d %d\n", a, b, c, d);
    printf("%d %d %d %d %d\n", e, g, h, s.x, u.i);
}
int main(void) { f(); return 0; }
