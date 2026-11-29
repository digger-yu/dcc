#include <stdio.h>
/* D788：条件为真的那些形一枚都不许多拒（本站把降级拆成硬拒 ⇒ 反面就是过拒真程序）。
 * 断言里放的是**本站折得动且与 gcc 同值**的那几格：字面量、枚举、`sizeof`、`offsetof`、
 * `__alignof__(对象)`（🟢 `D785` 那一格喂回条件）、移位、三元、字符串字面量长度。
 * 真值行 `1 3 5 8 32 4`（数组三项 + `sizeof(struct P)` + `__alignof__(slot)` + `offsetof(struct P, b)`）。 */
struct P { int a; char b; };
enum { N = 3 };
_Alignas(32) char slot;
_Static_assert(1, "one");
_Static_assert(2 + 2 == 4);
_Static_assert(N == 3, "enum");
_Static_assert(__alignof__(slot) == 32, "alignof-object");
_Static_assert(__alignof__(slot) >= __alignof__(int), "ge");
_Static_assert(sizeof(int) == 4, "sz-int");
_Static_assert(sizeof(struct P) >= 5, "sz-P");
_Static_assert(__builtin_offsetof(struct P, b) == 4, "off-b");
_Static_assert('A' == 65, "char");
_Static_assert(0x10 >> 4 == 1, "shift");
_Static_assert((1 << 3) > (1 << 2), "cmp-shift");
_Static_assert(!(0), "not");
_Static_assert(1 ? 1 : 0, "tern");
_Static_assert(sizeof("ab") == 3, "str-lit");
int main(void) {
    int arr[N];
    for (int i = 0; i < N; i++) arr[i] = i * 2 + 1;
    printf("%d %d %d %d %d %d\n", arr[0], arr[1], arr[2], (int)sizeof(struct P),
           (int)__alignof__(slot), (int)__builtin_offsetof(struct P, b));
    return 0;
}
