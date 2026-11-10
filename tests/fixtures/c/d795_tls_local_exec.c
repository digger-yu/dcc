/* 🟢 D795：TLS 对象的寻址（local-exec：`%fs` 相对 + R_X86_64_TPOFF32）。
 *
 * 这一族从前发的是 `lea sym(%rip)` + R_X86_64_PC32，把 TLS 符号当普通对象用：
 * PC32 解到 `.tbss` 节址，那一块与 `.dynamic` 重叠，写进去当时不炸、跑值也「对」，
 * 坏的是产物本身（真 ld 链接后 `segfault at 6 ip 6`）。所以本夹具三件事一起做：
 *   ① 逐形读写比对（含偏移非零、跨下标、结构体成员）；
 *   ② 与另一枚 TLS 对象同处时不许互相踩；
 *   ③ 踩完之后再回到普通全局与栈上对象，确认没把别的存储改坏。
 * 期望 stdout 与 gcc 逐字节一致（run_gcc_cross_check），返回 0。
 */
#include <stdio.h>

_Thread_local int tarr[3];
static _Thread_local int tsarr[3];
_Thread_local struct S { int a; char b; long c; } tstruct;
_Thread_local int tn;
_Thread_local int ti1;
_Thread_local long tl2;
_Thread_local double td;
_Thread_local long double tld;
_Thread_local int tv;
_Thread_local int *tp;
__thread char tc_;
thread_local int t23;

int garr[3];

int readback(void) {
    return tarr[2] + tsarr[0] + tstruct.a + (int)tstruct.c + tn + (int)tl2 + tv;
}

int main(void) {
    tarr[2] = 6;
    tsarr[0] = 7;
    tstruct.a = 8;
    tstruct.b = 9;
    tstruct.c = 10;
    tn = 11;
    tl2 = 12;
    td = 1.5;
    tld = 2.25L;
    tv = 13;
    tp = &tv;
    tc_ = 14;
    t23 = 15;
    for (int i = 0; i < 3; i++) {
        garr[i] = i + 1;
        tarr[i] = 100 + i;
    }
    tarr[2] = 6;
    printf("%d %d %d %d %d %d %d %d\n", tarr[2], tsarr[0], tstruct.a, (int)tstruct.c, tn,
           (int)(long)tl2, *tp, readback() - (6 + 7 + 8 + 10 + 11 + 12 + 13));
    printf("%.2f %.2Lf %d %d %d %d\n", td, tld, (int)tc_, t23, garr[2], (int)tstruct.b);
    return readback() - (6 + 7 + 8 + 10 + 11 + 12 + 13);
}
