/* D712 相容本：gcc 收而本站**不许**新拒的那些「大小折不出来」邻居形状。
   实测尺：`gcc -O0 -std=gnu2x -w` 与 `dcc` 两侧**跑值**逐字节同。
   这一问的门很窄：只有「文件作用域、不带 `static`/`register` 的裸 `void` 对象」才记账；
   下面每一组都站在门外 —— 全部是内核与 libiberty 里天天出现的写法。 */
#include <stdio.h>

/* 1) extern 的 void 对象：内核的 section 标记那一形（`extern const void __nosave_begin;`） */
extern void en_start;
extern const void en_const;

/* 2) void 函数、void 指针、指向 void 的函数指针 */
int vf(void);
void *vp = 0;
static void (*volatile fvp)(void) = 0;

/* 3) 指向不完整类型的指针（对象本身没占大小，那一问不问它） */
struct Node;
struct Node *head;

/* 4) 暂定定义之后被补全：gcc 那一问排在**本枚 TU 末尾**，补得上就不问 */
struct Late late_obj;
struct Late { int a; };

/* 5) 折成不完整 tag 的 typedef，只以 extern 与指针的形态出现 */
typedef struct TT TT;
extern TT external_only;
static TT *tt_link;

/* 6) 合法的同名暂定定义（`int` 大小折得出来，那一问管不着） */
int counter;
int counter;

int vf(void)
{
    static int calls;

    calls += 1;
    return 5 + calls;
}

int main(void)
{
    struct Late l = { 11 };
    char buf[4];
    int r0 = vf();
    int r1 = vf();
    int diff = (int)(buf + 2 - buf);

    counter = 7;
    l.a += counter;
    head = 0;
    tt_link = 0;
    vp = (void *)&l;

    printf("(vf %d %d)\n", r0, r1);
    printf("(late %d %d)\n", (int)sizeof(struct Late), l.a);
    printf("(link %d %d)\n", head == 0, vp == (void *)&l);
    printf("(diff %d)\n", diff);
    printf("(fvp %d)\n", fvp == 0);
    return 0;
}
