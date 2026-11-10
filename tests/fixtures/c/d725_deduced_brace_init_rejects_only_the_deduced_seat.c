/* D725 accept 侧：推导位那一臂吃得下的初值，加上**普通声明位**的花括号初值。
 *
 * 本站那一问拒的是「推导位 + `=` 之后紧跟 `{`」。因此本页给出**同一枚 `{` 的其余四格**，
 * 按 gcc 15.3.0（`gcc -std=gnu2x -O0 -c`）实测都收、且与 dcc 跑出同一组真值：
 * ①普通声明位吃花括号初值（`int c2 = {8}` ⇒ 分界只在推导位，不在花括号）；
 * ②块作用域同一格（`int bi = {13}`）；
 * ③推导位吃**括号**里的表达式（`auto c3 = (1, 9)` ⇒ `=` 之后是 `(` 不是 `{`）；
 * ④推导位吃语句表达式（`se` ⇒ 那一枚 `{` 在括号之后，且体内的说明符不许重置外层推导位）；
 * ⑤GNU `__auto_type` 同族的普通初值。
 * 界外两格**故意不放在本页**（实测会拿到不同的值，另立 ⚪ `D730`）：文件作用域的标量复合
 * 字面量 `auto c = (int){7};` / `int x = (int){7};` ⇒ gcc `7`、本站**静默给 0** 还落产物。
 * 真值: `(c2 8) (g4 42) (se 11) (bi 13) (tw 26) (c3 9) (c5 12)`
 */
#include <stdio.h>

int c2 = {8};
__auto_type g4 = 6 * 7;

static int se(void)
{
    auto v = ({ int t = 11; t + 0; });
    return v;
}

int main(void)
{
    int bi = {13};
    auto tw = bi + 13;
    auto c3 = (1, 9);
    auto c5 = 3 + 4 + 5;
    printf("c2 %d\n", c2);
    printf("g4 %d\n", g4);
    printf("se %d\n", se());
    printf("bi %d\n", bi);
    printf("tw %d\n", tw);
    printf("c3 %d\n", c3);
    printf("c5 %d\n", c5);
    return 0;
}
