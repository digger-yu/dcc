// d822_tls_ptr_init.c —— 🔴 D822：TLS 对象初值里的「链接期才知道的地址」
// 判据：一枚 `_Thread_local` 对象的初值里凡是装着**地址**的形状 —— 字符串指针、指向别枚
// 对象的指针、指针表、聚合体成员里的那一枚指针 —— 都要在 `.tdata` 里落成一条重定位，
// 而不是写死一个绝对虚地址（只在自联那一档成立），也不是记到 `.rela.data` 上去
// （那是**别人的节**：`ld.bfd` 要么当场拒 `bad reloc offset ... for section '.data'`，
// 要么把地址铺进 `.data` 里活着的对象，实测 `int d[4] = {1,2,3,4};` 跑成 `4202504 0 3 4`）。
// 本站一次都不给这些指针赋值 ⇒ 打印的全是初值，与 gcc 15.3.0 逐字节对照。
#include <stdio.h>

int gcount = 3;
int d[4] = { 1, 2, 3, 4 }; // .data 里的证人：它的字节被改写过就是本站把条目记错了节

_Thread_local char *s = "hi";
_Thread_local const char *msg = "tls ok";
_Thread_local char buf[] = "ab";                       // 数组槽要的是内容字节，不是地址
_Thread_local char *tbl[2] = { "left", "right" };      // 指针表：两枚槽两条条目
_Thread_local int *gp = &gcount;                       // 指向别枚对象
struct S { char *s; int n; };
_Thread_local struct S v = { "struct", 7 };            // 聚合体成员里的字符串指针
struct T { int *p; long k; };
_Thread_local struct T tt = { &gcount, 5 };            // 聚合体成员里的对象地址
void noop(void) { gcount += 0; }
_Thread_local void (*fp)(void) = noop;                 // 函数符号也要一条条目

int main(void) {
    fp();
    printf(
        "%s %s %s %d | %d %d | %s %d %d %d %d %d | %d %ld\n",
        s,
        msg,
        buf,
        (int)buf[2],
        tbl[0][0],
        tbl[1][0],
        v.s,
        v.n,
        d[0],
        d[1],
        d[2],
        d[3],
        *gp,
        tt.k
    );
    return 0;
}