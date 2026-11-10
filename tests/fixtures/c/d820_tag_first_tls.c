/* D820 值本：tag 先行的 TLS 声明（`struct S _Thread_local v;` 那一圈）要真的进 TLS，
   不能静默落在 .bss。逐形读写后与 gcc 逐字节对照。
   本枚只放**标量带初值**（`.tdata`）与**不带初值**（`.tbss`）两形：聚合体带初值的那一圈是
   🔴 `D821`（实测 `.tdata` 只收得下标量那四字节），不属本枚。 */
#include <stdio.h>

struct S { int a; int b; };
union U { int i; long l; };
enum E { EA, EB, EC };

struct S _Thread_local sv;
struct S _Thread_local s0;
union U _Thread_local uv;
enum E _Thread_local ev = EB;
struct S __thread sp;
_Thread_local int counter = 21;

int run(void)
{
    sv.a = 1;
    sv.b = 2;
    s0.a = 3;
    s0.b = 4;
    uv.i = 5;
    ev = EC;
    sp.a = 6;
    return sv.a + sv.b + s0.a + s0.b + uv.i + (int)ev + sp.a + counter / 21;
}

int main(void)
{
    int got = run();
    printf("%d\n", got);
    return got == 24 ? 0 : 1;
}
