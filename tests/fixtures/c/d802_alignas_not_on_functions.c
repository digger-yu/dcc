/* D802: `_Alignas` 贴函数 declarator 才那一问 ⇒ 本夹具站**反面**（不该问的那些形）：
   对象（前置与夹位两形）、指针到函数、结构成员里的函数指针、不带 `_Alignas` 的函数。
   本站那一问一旦被并进来，这里要么编不过、要么值变 —— 与 gcc 逐字对照。 */
#include <stdio.h>

_Alignas(32) char big;

typedef int T;
T _Alignas(16) half;

_Alignas(8) int (*fp)(void);

struct S {
    _Alignas(16) long slot;
    void (*op)(void);
};

void plain(void)
{
}

int add(int a, int b)
{
    return a + b;
}

int main(void)
{
    (void)fp;
    (void)plain;
    printf("%d %d %d %d\n", (int)_Alignof(big), (int)_Alignof(half), (int)_Alignof(fp),
           (int)_Alignof(struct S));
    fp = 0;
    printf("%d\n", add(2, 3));
    return 0;
}
