/* 🟢 D808：TLS 存储类贴「函数 declarator」现在会被拒；本夹具钉住**合法的那一侧**，
 * 即「不许顺手把合法形一起拒」：TLS 函数指针对象、TLS 对象、普通 extern/static 函数、
 * 以及块作用域里带 static 的 TLS 对象。值面与 gcc 逐字节对照。
 */
#include <stdio.h>

_Thread_local void (*fp)(void);
__thread void (*volatile vfp)(void);
_Thread_local int v = 3;
static _Thread_local long sl = 5;
extern void ext(void);
void ext(void) { v = 7; }

int main(void) {
    ext();
    fp = 0;
    vfp = 0;
    printf("%d %ld %d\n", v, sl, fp == 0 && vfp == 0);
    return v - 7;
}
