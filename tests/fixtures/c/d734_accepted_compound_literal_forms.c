// D734 收本：gcc **收**的那几形带复合字面量的初值，本站一枚都不许多拒。
// 尺 = 跑值（过拒直接把真程序判死；值错则是最坏的静默档）；
// 「gcc 拒的形必须拒 + 那句 + 不落产物」那半边由 `.work_tmp/st_d734/b/c1.sh`(一本/四本)
// + `c2.sh`(五本/六本) + `leg_grid.sh`(22 形) 三把尺在 CLI 上锁，本文件只锁收的那半边。
#include <stdio.h>

struct T { int *q; };
struct S { int a; long b; };

int arr[2] = { (int){1}, (int){2} };   // 裸字面量**直接**落在初值列上 ⇒ gcc 收
struct T t = { &(int){3} };            // `&` 是不求值操作数 ⇒ 屏障
int *w = (int[]){4, 5};                // 指针吃数组：衰减成它自己的地址（`D735`）
int v1 = sizeof (int){6};              // `sizeof` 不求值 ⇒ 屏障
int *p1 = &(int){7};                   // 文件作用域复合字面量是可写对象（`D738`）
struct S s = { (int){8}, (int){9} };   // 成员类型与字面量不同一枚，直接落列仍收
static int one = (int){10};            // 同一枚类型：折进对象本体（`D730`）

int main(void) {
    printf("arr %d %d\n", arr[0], arr[1]);
    printf("t %d\n", *t.q);
    printf("w %d %d\n", w[0], w[1]);
    printf("v1 %d\n", v1);
    p1[0] = 11;                        // 写它：发进只读节就段错误（`D738` 那一格）
    printf("p1 %d\n", *p1);
    printf("s %d %ld\n", s.a, s.b);
    printf("one %d\n", one);
    return 0;
}
