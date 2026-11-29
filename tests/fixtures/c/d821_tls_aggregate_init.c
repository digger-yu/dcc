/* D821 值本：带初值的 TLS 对象（聚合体在内）要把初值真的发进 `.tdata`。
 * 这一本**一次都不赋值** —— 打印的全是初值，所以它直接量「字节进没进」：
 * 修前那些形打印的是别的对象叠上来的垃圾（实测 `-1489381568 30914`）。
 * 与 gcc 逐字节对照。 */
#include <stdio.h>

struct S { int a; double b; char c; };
struct P { int x; struct In { int y; int z; } in; };
union U { int i; long l; };

_Thread_local struct S s = { 1, 2.5, 3 };
_Thread_local int arr[4] = { 10, 20, 30, 40 };
_Thread_local int part[4] = { 7 };
_Thread_local char name[6] = "abcd";
_Thread_local union U u = { .l = 5 };
_Thread_local struct P p = { 1, { 2, 3 } };
_Thread_local int tail = 99;
static _Thread_local struct S loc = { 4, 5.5, 6 };

int main(void)
{
    printf("%d %.1f %d | %d %d %d %d | %d %d %d %d | %s %d | %ld %d | %d %d %d | %d | %d %.1f %d\n",
           s.a, s.b, s.c,
           arr[0], arr[1], arr[2], arr[3],
           part[0], part[1], part[2], part[3],
           name, (int)name[5],
           u.l, u.i,
           p.x, p.in.y, p.in.z,
           tail,
           loc.a, loc.b, loc.c);
    return 0;
}
