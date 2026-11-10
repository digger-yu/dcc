/* D718 accept 侧：推导位（C23 `auto` / GNU `__auto_type`）写得下的那一半。
 *
 * 本站那三句拒的是「推导位 + 声明符不是光名字 / 没吃到初值 / 后面还跟逗号」，
 * 因此本页逐形给出**同一枚 token 的其余四格**，按 gcc 15.3.0
 * （`gcc -O0 -std=gnu2x -w` 与 `dcc -std=gnu23`）实测都收、且跑出同一组真值：
 * ①文件作用域 + 初值（本站那一问的第一格：有初值就不问）；②块作用域推导
 * （与 `D688` 那一问正好相反：这一问不吃作用域）；③GNU `__auto_type` 同族；
 * ④attrs 夹在名字**前后**（形状那一臂要认这一格：`cdk_attrs` 剥掉后仍是光名字）；
 * ⑤语句表达式里的嵌套声明（外层的推导位不许被体内的说明符重置吃掉）。
 * 真值: `(d1 7) (b 5) (g 21) (attr 12) (se 9) (twice 3)`
 */
#include <stdio.h>

auto d1 = 3 + 4;

static int bump(int seed)
{
    auto b = seed + 1;
    b = b + 1;
    return b;
}

__auto_type g = 3 * 7;

auto __attribute__((aligned(16))) attr = 2 * 6;

static int se(void)
{
    auto v = ({ int t = 4; t + 5; });
    return v;
}

int main(void)
{
    auto x = 1;
    auto y = x + x;
    printf("d1 %d\n", d1);
    printf("b %d\n", bump(3));
    printf("g %d\n", g);
    printf("attr %d\n", attr);
    printf("se %d\n", se());
    printf("twice %d\n", x + y);
    return 0;
}
