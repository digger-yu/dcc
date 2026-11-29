/* D711 相容本：gcc 收而本站**不许**新拒的那些同名形状。
   实测尺：`gcc -O0 -std=gnu2x -w` 与 `dcc` 两侧**跑值**逐字节同。
   每一组都站在「同名成员那一问」的门外面：不同名域、不同枚类、无名那一枚、
   有名成员带匿名类型 —— 这些都是内核与 libiberty 里天天出现的形状。 */
#include <stdio.h>

/* 1) tag 与成员同名：两个名域，互不相干 */
struct a {
    int a;
};

/* 2) 两枚不同的类里同名成员 */
struct A {
    int x;
};
struct B {
    int x;
};

/* 3) 有名成员带匿名类型：内层那一名进的是**内层**那本账，外层不并 */
struct Outer {
    struct {
        int x;
    } s;
    int x;
};

/* 4) 匿名位域是合法的形状垫块：两枚无名的成员不许拿空名互撞 */
struct Pads {
    int a;
    int : 1;
    int : 2;
    int b;
};

/* 5) 匿名内层里的名字各不相同 */
union Bits {
    int lo;
    float hi;
};
struct Mix {
    union Bits u;
    int k;
};

/* 6) typedef 名与成员名在不同名域 */
typedef int x;
struct Td {
    int x;
    x y;
};

int main(void)
{
    struct a v0 = { 7 };
    struct A v1 = { 11 };
    struct B v2 = { 13 };
    struct Outer v3 = { { 17 }, 19 };
    struct Td v5 = { 31, 37 };
    struct Pads v4;
    union Bits v6;

    v4.a = 23;
    v4.b = 29;
    v6.lo = 41;

    printf("(ns %d %d %d)\n", v0.a, v1.x, v2.x);
    printf("(outer %d %d)\n", v3.s.x, v3.x);
    printf("(pads %d %d)\n", v4.a, v4.b);
    printf("(td %d %d)\n", v5.x, v5.y);
    printf("(bits %d)\n", v6.lo);
    return 0;
}
