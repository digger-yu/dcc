// D738 收本：文件作用域的复合字面量是**可写的静态对象**。
// 尺 = 跑值 + 退出码（写穿只读页 ⇒ SIGSEGV，退出码 139，与「空输出」必须分得开）。
// 一形一行，行首是形名；每一形都要先**写**再读，只读不写的那几形是控制。
//
// 界外（不在本账）：**元素位是裸的数组复合字面量**（`int *a[2] = { (int[]){1,2}, (int[]){3,4} };`
// 没有人把衰减接上）⇒ 见台账 🔴 `D740`。本账只收到「写了 `&` 的那一族」（`W11`/`W12` 两形）。
#include <stdio.h>

struct S { int a; };

// —— 写形：文件作用域复合字面量的匿名对象必须可写 ——
int *w = (int[]){5, 6};                     // 数组复合字面量衰减成指针
int *s = &(int){5};                         // 标量复合字面量取地址
struct S *p = &(struct S){1};               // 结构形
double *dp = (double[]){1.5, 2.5};          // 浮点形
static int *q = (int[]){1, 2};              // static 存储期那一支
char *c = (char[]){'a', 'b', 0};            // 字符串宽度那一族（写首元后按 %s 读）
int *m = (int[]){4, 5};                     // 第二枚数组形（同一格再物化一次）
int (*ap)[2] = (int[2][2]){{1, 2}, {3, 4}}; // 元素位是数组的形
struct T { int *q; };
struct T t = { &(int){3} };                 // 初值列里取地址：本枚声明符的槽要先占
int *aa[1] = { &(int){7} };                 // 同一格的数组元素位

// —— 控制形：本站不许扰动本来就在只读节的东西 ——
const char *g = "abc";                      // 字符串字面量本体仍在 .rodata
char buf[4] = "xy";                         // 具名字符数组
int arr[2] = {1, 2};                        // 具名整型数组

int main(void) {
    w[0] = 11;
    printf("w %d %d\n", w[0], w[1]);
    *s = 9;
    printf("s %d\n", *s);
    p->a = 7;
    printf("p %d\n", p->a);
    dp[0] = 9.5;
    printf("dp %.1f %.1f\n", dp[0], dp[1]);
    q[1] = 5;
    printf("q %d %d\n", q[0], q[1]);
    c[0] = 'z';
    printf("c %s\n", c);
    m[1] = 6;
    printf("m %d %d\n", m[0], m[1]);
    {
        int *f = &(*ap)[0];
        *f = 8;
        printf("ap %d %d\n", (*ap)[0], (*ap)[1]);
    }
    *t.q = 8;
    printf("t %d\n", *t.q);
    *aa[0] = 9;
    printf("aa %d\n", *aa[0]);
    printf("g %s %c\n", g, g[2]);
    buf[0] = 'Z';
    printf("buf %s %d\n", buf, buf[2]);
    arr[0] = 7;
    printf("arr %d %d\n", arr[0], arr[1]);
    {
        // 块作用域那一族：自动存储期，本来就可写 —— 本站没扰动它
        int *bp = (int[]){1, 2};
        bp[0] = 3;
        printf("b %d %d\n", bp[0], bp[1]);
        int *be = (int[]){7};
        printf("e %d\n", be[0]);
    }
    return 0;
}
