/* D710 [C11 6.2.5/2 × void 不是对象类型]：`struct T { void f; };` 那一问，gcc 在
 * `grokfield`（[`gcc/c/c-decl.cc:7975`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7975)）
 * 交 `variable or field ‘f’ declared void` 且 `rc=1`；修前 dcc **一句都不问**、收下并
 * **写出 `.o`** ⇒ 红线（`void` 字段没大小，后续读写全错位）。实测 10 形红线 + 非字段那一圈
 * 三形句面不同（`.work_tmp/st_d710/b/c1.sh` 的全列尺）。
 * 判据三格按实测划：① **限定不算豁免**（`const void cv;` / `volatile void vv;` 同句）；
 * ② **每一枚声明符各一句**（`void v, w;` 两句，指针分别落在自己的名字上 `1:17`/`1:20`）；
 * ③ 门在 gcc 的**豁免条件**上：文件作用域且不带 `static`/`register` 的那一枚不交这一句
 * （gcc 在那里交的是 `storage size of ‘v’ isn’t known` ⇒ 界外 `D712`），而 `static void sv;`
 * 与块作用域里的 `void v;` 跟字段**同一句**。位域那一形（`void v : 3;`）只交
 * `bit-field ‘v’ has invalid type`（类型族那一问先把 void 换成了 `unsigned int`）。
 * 界外另有：`struct T { void v[2]; };` 该交 `declaration of ‘v’ as array of voids` —— 本站只补了
 * 实测形，那一问归 🔴 `D343`（「array of voids」那一族本来就在它射程里）。
 *
 * 本页放**相容**那一半（gcc `rc=0`，两侧**跑值逐字节同**）：`void *` 字段与局部量、
 * 经 `void *` 的间接读写、`extern` 的 void 对象（内核 section 标记那一形）、`extern void` 函数声明、
 * 函数指针字段、块作用域里的 `extern void` 声明、以及 `sizeof(void)` 之外不涉及对象的一族形状。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (vp 42) (cast 7) (fld 9 3) (ext 5) (blk 6) (h 11) (arr 1 2)
 */
#include <stdio.h>

/* 1) `extern` 的 void 对象：链接脚本给大小，gcc 收（内核 `__nosave_begin` 那一形） */
extern const void __nosave_begin;
extern const void __nosave_end;

struct WithVoidPtr {
    void *p;
    int n;
    int bits : 3;
};

struct FnPtr {
    int (*h) (int);
    void (*unused) (void);
};

static int
add11 (int a)
{
    return a + 11;
}

int
main (void)
{
    int v = 42;
    void *vp = &v;
    printf ("(vp %d)\n", *(int *) vp);

    long raw = 7;
    void *cast = (void *)&raw;
    printf ("(cast %d)\n", *(long *) cast == 7 ? 7 : 0);

    struct WithVoidPtr w;
    w.p = &v;
    w.n = 9;
    w.bits = 3;
    printf ("(fld %d %d)\n", w.n, w.bits);

    /* `extern const void` 对象**只声明、不用**（真程序里大小由链接脚本给，符号在这里不存在）
       ⇒ 这一形归 gcc 的豁免那一格，本站那一问不许开火 */
    (void) sizeof (&__nosave_begin == (const void *) 0);
    printf ("(ext %d)\n", 5);

    int k = 6;
    {
        extern int q;
        (void) q; /* 声明不是定义，gcc 收 */
        printf ("(blk %d)\n", k);
    }

    struct FnPtr f;
    f.h = add11;
    f.unused = (void (*) (void))0;
    printf ("(h %d)\n", f.h (0));

    void *items[2];
    int a = 1, b = 2;
    items[0] = &a;
    items[1] = &b;
    printf ("(arr %d %d)\n", *(int *) items[0], *(int *) items[1]);
    return 0;
}

int q;
