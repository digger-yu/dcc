/* D702 [C11 6.7.3 × `_Atomic` 的书写次序]：`_Atomic` 写在 base 类型**之后**那一形
 * （`int _Atomic a : 3;`）在语法层没归宿 —— 说明符循环在 base 类型那里就交出去，
 * 后面那一枚 token 由声明符那一圈消费，而 `D691` 的旗只由说明符循环写 ⇒ 原子那一问拿不到旗。
 * 实测（`.work_tmp/st_d702/b/c1.sh`+`c2.sh`，同一把尺在两棵树上各跑一遍）：修前 **6 形红线**
 * （gcc `rc=1` 交 `bit-field ‘a’ has atomic type`，dcc `rc=0` 且**写出 `.o`**），
 * 另有**一枚本站多交**（`_Atomic int *p : 3;` gcc 只交类型族那一句 —— 那一位属于**所指**，
 * 不属于字段自己）⇒ 修后 `c1` 全 SAME、`c2` 只剩一格界外（`int * _Atomic p : 3;`：原子属于
 * 指针自己，gcc 两句都交而本站的 `Type::Ptr` 没有「原子指针」那一格 ⇒ 界外 `D708`）。
 *
 * 本页放**相容**那一半（gcc `rc=0`，两侧**跑值逐字节同**）：`_Atomic` 写在 base 类型之后的
 * 普通字段、指针（两种归属）、typedef 折过来的、数组、函数形参、以及同一枚类里
 * 「上一条声明写过 `_Atomic`、下一条是普通位域」那一格（清账点不许把旗递下去，也不许把
 * 同一条声明的逗号声明符隔开）。反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (v 7) (pp 3 12) (tp 9) (ar 1 2 3) (pm 11) (pair 4 3) (mix 8 5)
 */
#include <stdio.h>

/* 1) 后缀拼写做普通字段（非位域）：gcc 收，本站也不许多问 */
struct V {
    int _Atomic v;
};

/* 2) 两种归属的指针：`_Atomic` 在 `*` 之前属于所指、在 `*` 之后属于指针自己 */
struct PP {
    _Atomic int *before;
    int * _Atomic after;
    int n;
};

/* 3) typedef 折过来的（后缀拼写跟着别名走） */
typedef int word_t;
struct TP {
    word_t _Atomic w;
    int k;
};

/* 4) 数组：`_Atomic` 写在 base 之后、数组后缀之前 */
struct AR {
    int _Atomic arr[3];
};

/* 5) 形参位上的同一枚拼写 */
static int
add5 (int _Atomic a, int b)
{
    return a + b;
}

/* 6) 同一条声明的逗号声明符共享同一枚限定（`int _Atomic x, y;`） */
struct Pair {
    int _Atomic x, y;
};

/* 7) 上一条声明写过 `_Atomic`、下一条是普通字段 ⇒ 不许递下来 */
struct Mix {
    int _Atomic prev;
    int cur;
    int bits : 4;
};

int
main (void)
{
    struct V v;
    v.v = 7;
    printf ("(v %d)\n", v.v);

    struct PP p;
    _Atomic int base = 3;
    p.before = &base;
    p.after = &p.n;
    p.n = 12;
    printf ("(pp %d %d)\n", *p.before, (int) p.n);

    struct TP t;
    t.w = 9;
    t.k = 0;
    printf ("(tp %d)\n", t.w);

    struct AR a;
    for (int i = 0; i < 3; i++)
        a.arr[i] = i + 1;
    printf ("(ar %d %d %d)\n", a.arr[0], a.arr[1], a.arr[2]);

    printf ("(pm %d)\n", add5 (5, 6) * 1 - 0);

    struct Pair pr;
    pr.x = 4;
    pr.y = 3;
    printf ("(pair %d %d)\n", pr.x, pr.y);

    struct Mix mx;
    mx.prev = 8;
    mx.cur = 3;
    mx.bits = 5;
    printf ("(mix %d %d)\n", mx.prev, mx.bits);
    return 0;
}
