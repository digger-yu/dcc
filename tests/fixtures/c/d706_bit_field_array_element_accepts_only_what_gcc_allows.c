/* D706 [C11 6.7.2.1/2 × 元素类型完整]：位域那一格的「元素类型完整」那一问。gcc 的那一句出自
 * **声明符圈**（数组类型建成时），故它排在位域三问**之前**，而且**不看有没有位宽** ——
 * `struct S; struct T { struct S b[2] : 3; };` gcc 交两句（元素句坐头一位），修前本站被
 * `D685` 读者上那枚 `bw.is_none()` 挡掉，整族只交位域那一句（实测 16 形缺句，
 * `.work_tmp/st_d706/b/c1.sh` 的全列尺；两侧同 `rc=1` ⇒ 同侧不同句、非红线）。
 * 落地只挪位置不新增判据：元素那一问提到 `let bw` **之前**（[`src/parser.rs:9017`](file:///root/dcc/src/parser.rs#L9017)），
 * 字段**自己**那一格仍归后面的读者（`D685` 四本 + `D700` 的枚举那一格不许由这一位答）。
 * 已知残差一格（界外 `D709`）：同一条例里两枚数组声明符的**同一句**在管线上被 `dedup_diags`
 * 合掉（成员位的落点取的是整条例的起点）⇒ 语法层两句都在，报文只剩一句。
 *
 * 本页放**相容**那一半（gcc `rc=0`，两侧**跑值与布局逐字节同**）：元素完整的数组字段与位域同场、
 * 二维数组、指针后面跟数组、同一条例里两枚数组声明符、柔性数组之后不带元素问、复合字面量那形。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (sz 24 12 4) (a 1 2 3 4) (m -1 13) (pp 7) (two 2 9) (flex 3)
 */
#include <stdio.h>
#include <stddef.h>

struct Leaf {
    int x;
};

/* 1) 元素完整的数组字段 + 位域同场（这一形修前也不许多交一句） */
struct Mix {
    struct Leaf a[2];
    int flag : 1;
    int count : 3;
    struct Leaf b[3];
};

/* 2) 二维数组与「指针后面跟数组」（指针那一层永远完整） */
struct Two {
    int m[2][3];
    struct Leaf *pp[2];
    int one : 2;
};

/* 3) 同一条例里两枚数组声明符（布局那一半必须对 —— 报文残差归 `D709`） */
struct Pair {
    int left[2], right[3];
};

/* 4) 柔性数组（元素完整）收尾，前面带位域 */
struct Flex {
    int n : 3;
    int tail[];
};

int
main (void)
{
    struct Mix x;
    x.a[0].x = 1;
    x.a[1].x = 2;
    x.b[0].x = 3;
    x.b[2].x = 4;
    x.flag = 1;
    x.count = 5;
    printf ("(sz %u %u %u)\n", (unsigned) sizeof (struct Mix),
            (unsigned) offsetof (struct Mix, b), (unsigned) sizeof (struct Leaf));
    printf ("(a %d %d %d %d)\n", x.a[0].x, x.a[1].x, x.b[0].x, x.b[2].x);

    struct Two t;
    t.m[0][0] = 1;
    t.m[1][2] = 13;
    t.one = 2;
    struct Leaf l;
    l.x = 7;
    t.pp[0] = &l;
    printf ("(m %d %d)\n", t.m[0][0] + t.one, t.m[1][2]);
    printf ("(pp %d)\n", t.pp[0]->x);

    struct Pair p;
    for (int i = 0; i < 2; i++)
        p.left[i] = i + 1;
    p.right[2] = 9;
    printf ("(two %d %d)\n", p.left[1], p.right[2]);

    struct Flex f;
    f.n = 3;
    printf ("(flex %d)\n", f.n);
    return 0;
}
