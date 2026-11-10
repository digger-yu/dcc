/* D735 accept 侧：指针位吃**数组**复合字面量 ⇒ 衰减成「取它自己的地址」。
 *
 * gcc 15.3.0 发一枚静态存储的匿名对象（`__compound_literal.N`）+ 一条 `.quad` 重定位；
 * 本站旧形状把那一格当成「折不出来的常量」，`.data` 补零 ⇒ 指针是 NULL ⇒ 一跑就 `SIGSEGV`
 * （退出码 139）。本页逐格跑值（gcc 与 dcc 逐字同输出）：
 * ①标量数组 → `int *`；②只一枚元素；③`double` 数组；④二维数组 → 指向数组的指针；
 * ⑤块作用域同一格；⑥明写 `&` 的那一格（`D730` 站已两侧同值，不许被本站改坏）；
 * ⑦`char` 数组带末尾零 ⇒ 当字符串读。
 * 界外三格**故意不放在本页**（另立 ⚪/🔴）：写穿只读节（⚪ `D738`）、
 * `(char[]){"xy"}` 的宽度（⚪ `D739`）、标量/异构那一格过收（⚪ `D737`）。
 * 真值: `(q 3 4) (t 7) (dp 1.5 2.5) (ap 1 2) (bp 9 10) (p5 5) (cs ab)`
 */
#include <stdio.h>

int *q = (int[]){3, 4};
int *t = (int[]){7};
double *dp = (double[]){1.5, 2.5};
int (*ap)[2] = (int[2][2]){{1, 2}, {3, 4}};
int *p5 = &(int){5};

int main(void)
{
    int *bp = (int[]){9, 10};
    char *cs = (char[]){'a', 'b', 0};
    printf("q %d %d\n", q[0], q[1]);
    printf("t %d\n", t[0]);
    printf("dp %.1f %.1f\n", dp[0], dp[1]);
    printf("ap %d %d\n", (*ap)[0], (*ap)[1]);
    printf("bp %d %d\n", bp[0], bp[1]);
    printf("p5 %d\n", *p5);
    printf("cs %s\n", cs);
    return 0;
}
