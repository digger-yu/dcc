/* D692 相容本：gcc 收而本站**不许**新拒的那些「大小折不出来」邻居形状。
   实测尺：`gcc -O0 -std=gnu2x -w` 与 `dcc` 两侧**跑值**逐字节同。
   这一问的门同样窄：只有**对象自己**的类型折不出来才问 —— 指针、`extern` 声明、
   数组的元素那一格（交的是另一句）、以及「暂定定义之后被补全」（那一问排在**本枚 TU 末尾**，
   补得上就当没问）全在门外。下面每一组都是内核与 libiberty 里天天出现的写法。 */
#include <stdio.h>

/* 1) 指向不完整类型的指针与指针数组：对象自己的大小折得出来，那一问不问它 */
struct Node;
struct Node *head;
struct Node *pool[4];

/* 2) `extern` 的不完整对象：声明不是定义，没有大小要折（内核 section 标记那一形）。
      这两枚只声明、不引用 ⇒ 两侧都不需要定义。 */
extern struct Node ext_node;
extern union Payload ext_pay;

/* 3) 暂定定义之后被补全 ⇒ 末尾回问时折得出大小，整格不问。
      这一组**只取地址与 `sizeof`**：按字段读写会踩上「补全之后重折对象尺寸」那一格（🔴 `D716`）。 */
struct Late late_obj;
struct Late { int a; int b; };

enum LateE later_e;
enum LateE { LE_A, LE_B };

union LateU late_u;
union LateU { int i; char c[4]; };

/* 4) 折成不完整 tag 的 typedef，只以指针与 extern 的形态出现 */
typedef struct TT TT;
extern TT external_only;
static TT *tt_link;

/* 5) 函数：按指针收不完整类型、返回指针，都不触发那一问 */
struct Node *link(struct Node *a);
struct Late make_late(int seed);

/* 6) 块作用域里当场补全的类型，大小当场折得出 */
int probes(void)
{
    struct Block { int x; } b = { 3 };
    struct Block *pb = &b;

    b.x += 1;
    return pb->x;
}

struct Node *link(struct Node *a)
{
    return a;
}

struct Late make_late(int seed)
{
    struct Late r;

    r.a = seed;
    r.b = seed * 2;
    return r;
}

int main(void)
{
    struct Late l = { 11, 22 };
    enum LateE e = LE_B;
    union LateU u;
    int acc = 0;
    int i;

    u.i = 7;
    head = 0;
    tt_link = 0;
    for (i = 0; i < 4; i++) {
        pool[i] = 0;
        acc += (pool[i] == 0);
    }

    printf("(late %d %d)\n", (int)sizeof(struct Late), l.a + l.b);
    printf("(tent %d %d %d)\n", (int)sizeof late_obj, (int)sizeof late_u, (int)sizeof later_e);
    printf("(addr %d %d %d)\n", &late_obj != 0, &late_u != 0, &later_e != 0);
    printf("(enum %d %d)\n", (int)sizeof(enum LateE), (int)e);
    printf("(union %d %d)\n", (int)sizeof(union LateU), u.i);
    printf("(pool %d %d)\n", acc, (int)(head == 0));
    printf("(link %d %d)\n", link(0) == 0, tt_link == 0);
    printf("(blk %d)\n", probes());
    printf("(mk %d %d)\n", make_late(3).a, make_late(3).b);
    return 0;
}
