/* D709 相容本：成员位「一枚声明符一句、落点各指自己」那一改，**不许**新拒的形状。
   实测尺：`gcc -O0 -std=gnu2x -w` 与 `dcc` 两侧**跑值**逐字节同。
   本站动的是报文落点（`array type has incomplete element type` / `field … has incomplete type`），
   布局那一半本来就是对的（`D709` 登记里记过 `sizeof`/`offsetof` 两侧同值）⇒ 这一本把「多枚声明符
   同场」那一族的**尺寸、偏移与跑值**钉住，改落点不许碰它们。 */
#include <stdio.h>
#include <stddef.h>

/* 1) 同一说明符带两枚数组声明符（本站主形：完整元素 ⇒ 两侧同收） */
struct Pair {
    int a[2], b[3];
};

/* 2) 括号声明符那一臂：数组的指针、函数的指针（落点新登记的那一支） */
struct Nested {
    int (*mats)[4], (*tabs)[2];
    void (*fns[3])(void), (*last)(void);
};

/* 3) 一行多枚位域（D691 一族：落点本来就是名字，不许被本站挪） */
struct Bits {
    unsigned lo : 3, hi : 5;
    signed char sgn : 4;
};

/* 4) 匿名内层带两枚声明符（同名成员那一问在册，落点仍各指自己） */
struct Outer {
    union {
        int i;
        char c[4];
    } both, again;
    struct Inner { int x; } one, two;
};

/* 5) 不完整类型只以指针形态出现（两枚各一句的问压根不该问） */
struct Fwd;
struct Hold {
    struct Fwd *head, *tail;
    struct Fwd **pp, *np;
};

/* 6) GNU 的 `int body[0]` 那一形（D693 一族：柔性在末位才收） */
struct Tail {
    int head, body[0];
};

static void noop(void) {}
static void tick(void) {}

static struct Nested g = { 0 };

int main(void)
{
    struct Pair p;
    struct Bits bits;
    struct Outer o;
    struct Hold h;
    struct Tail t;
    int quad[4] = { 0, 1, 2, 3 };
    int duo[2] = { 4, 5 };
    int i;

    p.a[0] = 1;
    p.a[1] = 2;
    p.b[0] = 3;
    p.b[1] = 4;
    p.b[2] = 5;

    bits.lo = 5;
    bits.hi = 9;
    bits.sgn = -3;

    o.both.i = 7;
    o.again.c[0] = 1;
    o.one.x = 2;
    o.two.x = 3;

    h.head = 0;
    h.tail = 0;
    h.pp = 0;
    h.np = 0;

    g.mats = &quad;
    g.tabs = &duo;
    g.fns[0] = noop;
    g.fns[1] = tick;
    g.fns[2] = noop;
    g.last = tick;
    for (i = 0; i < 3; i++) {
        g.fns[i]();
    }
    g.last();
    t.head = 6;

    printf("(pair %d %d %d)\n", (int)sizeof(struct Pair), p.a[1] + p.b[2],
           (int)offsetof(struct Pair, b));
    printf("(nested %d %d %d)\n", (int)sizeof(struct Nested),
           (int)offsetof(struct Nested, fns), (int)offsetof(struct Nested, last));
    printf("(bits %d %d %d %d)\n", (int)sizeof(struct Bits), bits.lo, bits.hi, bits.sgn);
    printf("(outer %d %d %d %d)\n", (int)sizeof(struct Outer), o.both.i, o.one.x, o.two.x);
    printf("(hold %d %d)\n", (int)sizeof(struct Hold), h.head == h.tail);
    printf("(tail %d %d)\n", (int)sizeof(struct Tail), t.head);
    printf("(fns %d %d %d)\n", g.fns[0] == noop, g.fns[1] == tick, g.last == tick);
    return 0;
}
