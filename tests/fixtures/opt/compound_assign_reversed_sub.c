/* 「读在右」的赋值不是复合赋值：`x = 5 - x` 与 `x -= 5` 是两个不同的值。
 *
 * 缺陷（三处同族）：parser 把复合赋值 `LV op= R` 脱糖成 `Assign{l: LV, r:
 * Binop{op, …}}`，并对**可交换**的整型算子把操作数对调（`x += f()` ⇒
 * `x = f() + x`，读在右）。于是「读在右」这一形有两处来源：parser 的对调
 * （它**就是**复合赋值）与用户手写的反向表达式（`x = 5 - x`，它**不是**）。
 * 三处判据都没区分这两者，把用户写的反向表达式一律当成复合赋值：
 *
 *   1. codegen 的单求值路径（`emit/expr/dispatch.rs`）：`*p = 5 - *p` 算成
 *      `old - 5` ⇒ 实测得 5，应为 -5；
 *   2. 帧 RMW 折叠（`try_int32_rmw`，32 位 int 值模型那条）：`count = 64 - 1 -
 *      count` 被折成 `count -= 63` ⇒ SQLite `src/test_md5.c::MD5Final` 的
 *      md5 摘要全错（套件 `bigfile-1.1` 哈希不符），且 count 变成 0xffffffc3
 *      后喂给 `memset` 的长度是 4294967227 ⇒ 段错误（`bigfile-1.4`）；
 *   3. SSA 的读—改—写降级（`ssa/build.rs`）：同样算成 `old - 5`。
 *
 * 覆盖面：纯局部变量、带副作用的左值（`*p`）、结构体字段、数组下标、
 * unsigned 的「63 - u」（MD5 的原形），外加反向对照：`x -= 5`、
 * `x = 5 + x`（可交换 ⇒ 仍是复合赋值）、`x = 5 * x`，以及**每一个不可交换
 * 算子**在「读在右」时的值（`-` `/` `%` `<<` `>>`）。
 *
 * 不可交换算子那一族是最狠的：带副作用的左值上，旧实现把它们全算成
 * `read op X`（把操作数**调了个个儿**）：
 *
 *     表达式          gcc   旧 dcc   期望
 *     *p = 5 - *p      4      -4        4
 *     *p = 5 << *p    10      32       10
 *     *p = 5 >> *p     2       0        2
 *     *p = 20 / *p     6       0        6
 *     *p = 20 % *p     2       3        2
 *
 * 移位那一对还带类型语义：`5 << x` 的结果类型取自**左**操作数（int），
 * `x << 5` 则是另一个式子，不能靠交换 IR 操作数来「修」。
 *
 * 通过: exit 0（末行 `compound_assign_reversed_sub: OK`），四档与 gcc 输出一致。
 */

#include <stdio.h>

static int fails;

#define EXPECT(got, want, name)                                                                  \
    do {                                                                                         \
        long long got_ = (long long)(got);                                                       \
        long long want_ = (long long)(want);                                                     \
        if (got_ != want_) {                                                                     \
            printf("FAIL %s: got %lld want %lld\n", (name), got_, want_);                       \
            fails++;                                                                             \
        }                                                                                       \
    } while (0)

/* 1：纯局部变量（走帧 RMW 折叠那条路） */
static int local_reversed(int x) {
    int y;
    y = x;
    y = 5 - y;
    return y;
}

/* 2：带副作用的左值（走单求值那条路） */
static int deref_reversed(int *p) {
    *p = 5 - *p;
    return *p;
}

/* 3：结构体字段 */
struct Box {
    int v;
};
static int field_reversed(struct Box *b) {
    b->v = 5 - b->v;
    return b->v;
}

/* 4：数组下标 */
static int index_reversed(int *a, int i) {
    a[i] = 5 - a[i];
    return a[i];
}

/* 5：unsigned 的 MD5 原形（`count = 64 - 1 - count`） */
static unsigned md5_count_reversed(unsigned len) {
    unsigned count;
    count = (len >> 3) & 0x3f;
    count = 64 - 1 - count;
    return count;
}

/* 6：反向对照——复合赋值的正规形态（读在左） */
static int local_compound(int x) {
    int y;
    y = x;
    y -= 5;
    return y;
}

/* 7：反向对照——可交换算子，「读在右」仍是复合赋值（值必须相同） */
static int local_reversed_add(int x) {
    int y;
    y = x;
    y = 5 + y;
    return y;
}

/* 8：反向对照——可交换算子（乘法） */
static int local_reversed_mul(int x) {
    int y;
    y = x;
    y = 5 * y;
    return y;
}

/* 9：反向对照——除法也不可交换，`x = 20 / x` 必须按 20 / x 算 */
static int local_reversed_div(int x) {
    int y;
    y = x;
    y = 20 / y;
    return y;
}

/* 10：反向对照——取模也不可交换 */
static int local_reversed_mod(int x) {
    int y;
    y = x;
    y = 20 % y;
    return y;
}

/* 11：反向对照——移位不可交换，且**结果类型取自左操作数**：
 *     `5 << x` 的类型是 int（不是 x 的类型），`x << 5` 则是另一回事。 */
static int local_reversed_shl(int x) {
    int y;
    y = x;
    y = 5 << y;
    return y;
}

static int local_reversed_shr(int x) {
    int y;
    y = x;
    y = 5 >> y;
    return y;
}

/* 12：带副作用左值上的移位/除法/取模（走单求值那条路） */
static int deref_reversed_shl(int *p) {
    *p = 5 << *p;
    return *p;
}

static int deref_reversed_shr(int *p) {
    *p = 5 >> *p;
    return *p;
}

static int deref_reversed_div(int *p) {
    *p = 20 / *p;
    return *p;
}

static int deref_reversed_mod(int *p) {
    *p = 20 % *p;
    return *p;
}

int main(void) {
    int v;
    int arr[3];
    struct Box box;

    EXPECT(local_reversed(10), -5, "local_reversed(10)");
    EXPECT(local_reversed(0), 5, "local_reversed(0)");

    v = 10;
    EXPECT(deref_reversed(&v), -5, "deref_reversed");
    v = 3;
    EXPECT(deref_reversed(&v), 2, "deref_reversed(3)");

    box.v = 10;
    EXPECT(field_reversed(&box), -5, "field_reversed");

    arr[1] = 10;
    EXPECT(index_reversed(arr, 1), -5, "index_reversed");

    EXPECT(md5_count_reversed(18), 61, "md5_count_reversed(18)");
    EXPECT(md5_count_reversed(24), 60, "md5_count_reversed(24)");

    EXPECT(local_compound(10), 5, "local_compound(10)");
    EXPECT(local_reversed_add(10), 15, "local_reversed_add(10)");
    EXPECT(local_reversed_mul(10), 50, "local_reversed_mul(10)");
    EXPECT(local_reversed_div(4), 5, "local_reversed_div(4)");
    EXPECT(local_reversed_mod(4), 0, "local_reversed_mod(4)");
    EXPECT(local_reversed_shl(1), 10, "local_reversed_shl(1)");
    EXPECT(local_reversed_shr(1), 2, "local_reversed_shr(1)");

    v = 1;
    EXPECT(deref_reversed_shl(&v), 10, "deref_reversed_shl");
    v = 1;
    EXPECT(deref_reversed_shr(&v), 2, "deref_reversed_shr");
    v = 3;
    EXPECT(deref_reversed_div(&v), 6, "deref_reversed_div");
    v = 3;
    EXPECT(deref_reversed_mod(&v), 2, "deref_reversed_mod");

    if (fails) {
        printf("compound_assign_reversed_sub: %d FAIL\n", fails);
        return 1;
    }
    printf("compound_assign_reversed_sub: OK\n");
    return 0;
}
