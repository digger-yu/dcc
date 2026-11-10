#include <stdio.h>
#define A 8
enum { E = 8 };
_Alignas(32) char m;
_Alignas(A) char n;
_Alignas(E) char o;
_Alignas(long) char p;
_Alignas(sizeof (long)) char q;
_Alignas(2 + 6) char r;
_Alignas(0) char s;
_Alignas(1) char t;
_Alignas(int) struct S { int a; char x[3]; } ss = { 5, { 6, 7 } };
_Alignas(8) int arr[3] = { 1, 2, 3 };
int main(void) {
    m = 1; n = 2; o = 3; p = 4; q = 5; r = 6; s = 7; t = 8;
    printf("%d %d %d %d %d %d %d %d\n", m, n, o, p, q, r, s, t);
    printf("%d %d %d\n", ss.a, ss.x[0], arr[0] + arr[2]);
    return (int)((m + n + o + p + q + r + s + t) % 3);
}
