#include <stdio.h>
/* D783：`_Alignas` 夹在「类型名与声明符之间」本站要能吃，且索取值要真的进布局那本账。
 * 本只用 `__alignof__` 与读写值判（地址余数那一轴归 🔴 `D786`，不在这个本里）。
 * 真值: `64 32 16 4 16 13` / `rc=0` */
typedef int T;
typedef unsigned char U8;
typedef long L;
T _Alignas(64) a;
U8 _Alignas(32) buf[8];
L _Alignas(16) c;
T _Alignas(4) d = 7;
int main(void) {
    a = 11;
    buf[3] = 5;
    c = 13;
    printf("%d %d %d %d %d %d\n",
           (int)__alignof__(a), (int)__alignof__(buf), (int)__alignof__(c),
           (int)__alignof__(d), a + (int)buf[3], (int)(c + d - d));
    return 0;
}
