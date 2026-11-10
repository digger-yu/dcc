/* D700 [C11 6.7.2.1/4 × 位域类型的完整性]：本站那一问的门按实测放开了一格 ——
 * **不完整枚举**做位域类型时 gcc 照交 `field ‘e’ has incomplete type`（`ENUMERAL_TYPE` 过
 * 类型族那一问 ⇒ 后面那一问不会被换掉类型的动作挡掉），修前 dcc **一句都不问**并**写出 `.o`**
 * （`enum E; struct T { enum E e : 3; };` gcc `rc=1` / dcc `rc=0` ⇒ 红线，实测 13 形，
 * `.work_tmp/st_d700/b/c1.sh`）。
 * 放开只放枚举那一族：struct/union/指针/浮点/数组做位域类型时 gcc 先把类型换成 `unsigned int`
 * 再往下走 ⇒ 完整性那一句gcc 不交（`b/c1.sh` 的 T9/U1/T10/P1/P2 两侧同句），整体放开就撞回
 * `D685` 四本的既有断言。
 *
 * 本页只放**相容**那一半（gcc `rc=0`，且两侧**跑值逐字节同**）：完整枚举做位域类型（贴着精度上界、
 * 窄宽度、union 容器里、typedef 折过来的、packed 类里、一枚类里多形各问一次）、
 * 枚举位域读写与相邻字段共存、不完整枚举做**普通字段**那一形仍由 `D685` 答（不在本页）。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (one 3 -3 31 4) (wide 200 -6 4) (un 3 3) (chain 2 3 4) (pk 3 65 3) (many 1 2 3 1) (mix 3 4095 9)
 */
#include <stdio.h>

enum E { EA = 1,
         EB = 2,
         EC = 3 };
enum F { FA = 100,
         FB = 200 };

/* 1) 完整枚举做位域类型：窄宽度与贴着上界的那一枚 */
struct One {
    enum E e : 2;
    int pad : 3;
    unsigned u : 5;
};

struct Wide {
    enum F f : 8;
    enum E lo : 2;
    int tail : 4;
};

/* 2) union 容器里的枚举位域（同层全在偏移 0，`D693` 同一课） */
struct Un {
    union {
        enum E e : 3;
        int z;
    } in;
};

/* 3) typedef 折到枚举（`D691` 的精度表按族走，这一形同那一格） */
typedef enum E E_t;
struct Chain {
    E_t a : 2;
    E_t b : 3;
    int c : 2;
};

/* 4) packed 类里的枚举位域（底层类型那一格跟着 packed 走） */
struct Pk {
    enum E e : 2;
    char c;
    int n : 3;
} __attribute__((packed));

/* 5) 同一枚类里每一枚枚举位域各问一次（类级门读不出这一格） */
struct Many {
    enum E a : 2;
    enum E b : 2;
    enum E c : 2;
    enum E d : 2;
};

/* 6) 枚举位域与整型位域、普通字段同场 */
struct Mix {
    enum E which : 2;
    unsigned count : 12;
    char tag;
    int more : 4;
};

int
main (void)
{
    struct One o;
    o.e = EC;
    o.pad = 5;
    o.u = 31;
    printf ("(one %d %d %u %u)\n", o.e, o.pad, o.u, (unsigned) sizeof (struct One));

    struct Wide w;
    w.f = FB;
    w.lo = EA;
    w.tail = 10;
    printf ("(wide %d %d %u)\n", w.f, w.tail, (unsigned) sizeof (struct Wide));

    struct Un u;
    u.in.z = 0;
    u.in.e = EC;
    printf ("(un %d %d)\n", u.in.e, u.in.z);

    struct Chain ch;
    ch.a = EB;
    ch.b = EC;
    ch.c = 0;
    printf ("(chain %d %d %u)\n", ch.a, ch.b, (unsigned) sizeof (struct Chain));

    struct Pk pk;
    pk.e = EC;
    pk.c = 'A';
    pk.n = 4;
    printf ("(pk %d %d %u)\n", pk.e, pk.c, (unsigned) sizeof (struct Pk));

    struct Many m;
    m.a = EA;
    m.b = EB;
    m.c = EC;
    m.d = EA;
    printf ("(many %d %d %d %d)\n", m.a, m.b, m.c, m.d);

    struct Mix x;
    x.which = EC;
    x.count = 4095;
    x.tag = 9;
    x.more = 0;
    printf ("(mix %d %u %d)\n", x.which, x.count, x.tag);
    return 0;
}
