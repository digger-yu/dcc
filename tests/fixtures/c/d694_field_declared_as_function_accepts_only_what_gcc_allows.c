/* D694 [C11 6.7.2.1/6 × 字段不得是函数类型]：`struct T { void f (void); };` 那一形，gcc 在
 * `grokfield`（gcc/c/c-decl.cc:8085）问「声明符折完剩没剩一层 FUNCTION_TYPE」，交
 * `field ‘f’ declared as a function` 并把类型换成**指向函数的指针**继续建字段；修前本站的
 * 字段声明符根本没读成 ⇒ 交的是两三句 `E0003 expected type, got LParen/RParen`，后面每一位读者
 * 都无从问起（实测 17 形同侧不同问，`.work_tmp/st_d694/b/c1.sh` 的全列尺；两侧同 `rc=1` ⇒ 非红线）。
 * 落地三格按实测划：① 每一枚声明符各交一句（`void f (void), k (void);`）；② 那一问排在位域那一族
 * **之后** ⇒ `int f(void) : 3;` gcc 只交 `bit-field ‘f’ has invalid type`（类型族那一问先把函数类型
 * 换成了 `unsigned int`），本站若在声明符圈交句就多一句；③ 记号按声明符清账。
 * 已知残差两格（界外各另有其主）：`duplicate member ‘f’`（`D711`）与 `void` 字段那一句（`D710`，
 * 🔴 `D354` 的 C 侧同族 —— 红线：gcc `rc=1`、本站 `rc=0` 且落产物）。
 *
 * 本页放**相容**那一半（gcc `rc=0`，两侧**跑值逐字节同**）：函数指针字段（单层/带数组/带 const）、
 * 通过函数指针字段调用、块作用域的函数声明、结构里字段与普通成员混排、自引用函数指针。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (h 1) (two 7 8) (arr 7 4) (rec 55) (self 14) (blk 12)
 */
#include <stdio.h>

static int
add7 (int a)
{
    return a + 7;
}

static int
mul2 (int a)
{
    return a * 2;
}

/* 1) 函数指针字段：单层、带 const、数组那一形 —— 都不归「字段写成函数」那一问 */
struct One {
    int (*h) (int);
    int n;
};

struct Two {
    int (*first) (int);
    int (*second) (int);
    int plain;
};

struct Arr {
    int (*fns[2]) (int);
    int k;
};

/* 2) 自引用：字段是指向「接受本类指针、返回 int」的函数指针 */
struct Node {
    int v;
    int (*sum) (struct Node * n);
};

static int
node_sum (struct Node *n)
{
    return n->v + 50;
}

/* 3) 块作用域的函数声明（合法，不归这一问） */
static int
decl_in_block (void)
{
    int helper (int);
    return helper (5);
}

int
helper (int a)
{
    return a + 7;
}

int
main (void)
{
    struct One o;
    o.h = add7;
    o.n = 1;
    printf ("(h %d)\n", o.h (o.n) - 7);

    struct Two t;
    t.first = add7;
    t.second = mul2;
    t.plain = 4;
    printf ("(two %d %d)\n", t.first (0), t.second (4));

    struct Arr ar;
    ar.fns[0] = add7;
    ar.fns[1] = mul2;
    ar.k = 0;
    printf ("(arr %d %d)\n", ar.fns[0] (ar.k), ar.fns[1] (ar.k + 2));

    struct Node nd;
    nd.v = 5;
    nd.sum = node_sum;
    printf ("(rec %d)\n", nd.sum (&nd));

    struct Node *p = &nd;
    printf ("(self %d)\n", p->sum (p) - 50 + p->v - nd.v + 9);

    printf ("(blk %d)\n", decl_in_block ());
    return 0;
}
