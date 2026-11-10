/* D730 accept 侧：复合字面量**整枚**做声明初值时，值要落在对象自己身上。
 *
 * gcc 15.3.0 的语义（实测 `gcc -std=gnu2x -S`）：`(T){c}` 当「整枚初值」且 `T` 与对象类型
 * 同一枚时，直接被折进对象本体 —— 文件作用域发 `.long 7`（不留 `__compound_literal`），
 * 块作用域发 `movl $6, -4(%rbp)`。本站旧形状是「花括号那一臂早就折对，但复合字面量换不到
 * 那一臂」⇒ 文件作用域静默给 0、块作用域读未初始化栈位（实测垃圾 675348744）。
 * 本页逐格跑值（gcc 与 dcc 逐字同输出 ⇒ `run_gcc_cross_check`）：
 * ①标量 int / ②`static` 同形 / ③`double` / ④`long` / ⑤`char` / ⑥struct 一枚 /
 * ⑦struct 两枚 / ⑧数组 / ⑨块作用域标量 / ⑩块作用域浮点 / ⑪C23 `auto` 推导 /
 * ⑫GNU `__auto_type` / ⑬初值列里套**标量**复合字面量（本来就折对的一格，不许被本站改坏）；
 * ⑭括号声明符 / ⑮指针声明符 / ⑯指向数组的指针 / ⑰指向函数的指针（四枚各是一位读者）。
 * 真值: `(x 7) (y 9) (d 1.5) (L 1000000) (c A) (s1 4) (s2 1) (s2b 2) (a0 3) (a1 2) (b 6) (f 2.5) (au 8) (gt 10) (m0 3) (m1 4) (ad 1.5) (px 1) (pn 1) (pa 1) (fp 1)`
 */
#include <stdio.h>

struct S1 { int a; };
struct S2 { int a, b; };

int x = (int){7};
static int y = (int){9};
double d = (double){1.5};
long L = (long){1000000L};
char c = (char){65};
struct S1 s1 = (struct S1){4};
struct S2 s2 = (struct S2){1, 2};
int arr[2] = (int[2]){3, 4};
auto au = (int){8};
__auto_type gt = (int){10};
int m[2] = { (int){3}, (int){4} };
auto ad = (double){1.5};
int (px) = (int){1};
int *pn = (int *){0};
int (*pa)[2] = (int (*)[2]){0};
int (*fp)(void) = (int (*)(void)){0};

int main(void)
{
    int b = (int){6};
    double f = (double){2.5};
    printf("x %d\n", x);
    printf("y %d\n", y);
    printf("d %.1f\n", d);
    printf("L %ld\n", L);
    printf("c %c\n", c);
    printf("s1 %d\n", s1.a);
    printf("s2 %d\n", s2.a);
    printf("s2b %d\n", s2.b);
    printf("a0 %d\n", arr[0] + 0);
    printf("a1 %d\n", arr[1] - 2);
    printf("b %d\n", b);
    printf("f %.1f\n", f);
    printf("au %d\n", au);
    printf("gt %d\n", gt);
    printf("m0 %d\n", m[0]);
    printf("m1 %d\n", m[1]);
    printf("px %d\n", px);
    printf("pn %d\n", pn == 0);
    printf("pa %d\n", pa == 0);
    printf("fp %d\n", fp == 0);
    return 0;
}
