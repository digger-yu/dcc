/* 物理寄存器「家」撞号：两个局部共用一个号，而它们的存活区间在**重建后的
 * AST** 上是重叠的 ⇒ 后写的那个把前一个的值覆盖掉 ⇒ 返回值/读出值是错的。
 *
 * 缺陷（`src/ssa/regalloc.rs` + `src/ssa/ast_liveness.rs`）：
 *
 *   物理寄存器家是**函数级**的「名字 → 号」映射，一个号可以发给多个局部，
 *   当且仅当它们**永远不会同时活着**。这条判据原先只在 **SSA IR** 上算
 *   （`liveness::compute` 的逐点干涉表，∀ 判据：两个基名的**全部版本**两两不
 *   同时活着），而家最终挂在**重建后**的 AST 变量上 —— 两者的存活区间可以
 *   不一致：
 *
 *     IR:   c.2 = x & 63
 *           _tcast_1 = (int)c.2        ← cast 是**临时量**
 *           a.1 = x
 *           a.2 = a.1 + 1
 *           ret _tcast_1
 *
 *     AST:  c = x & 63;
 *           a = x; a += 1;
 *           return (int)c;             ← 重建把 cast 折回去了：return 读的是**变量 c**
 *
 *   IR 上 `c.2` 只活到 `_tcast_1`（紧跟定义），`a.1/a.2` 被调度沉到它之后
 *   （`a` 在 IR 里是死代码：`sink` 是空函数，调用被 DCE 掉了）⇒ 两者**看起来**
 *   不重叠 ⇒ 号可以共用；AST 上 `c` 却从第 1 条活到最后一条，跨过了 `a` 的两条
 *   赋值 ⇒ 两者**确实**重叠 ⇒ 同号 ⇒ `c` 的值被 `a` 覆盖，返回的是 `a`。
 *
 * 触发条件（三个必要成分，逐条对上）：
 *   1. `return` 里带一次**宽度不同的 cast**（`return (int)c;`）：它造出一个临时
 *      量，重建时会被折回「读变量 `c`」。`return c;`（无 cast）**不**触发；
 *   2. 另有一个**在 IR 里是死代码**的局部变量（`sink` 是空函数，调用被 DCE 掉，
 *      `a` 的两条赋值因此在 IR 里没有读者）；
 *   3. `c` 的类型要**宽于** int（`long` / `unsigned` / `long long`）：`int c` 时
 *      cast 不产生临时量，同样不触发。
 *
 * 修法：交付家之前，在**重建后的 AST** 上再算一次每个局部的存活区间
 * （`ssa::ast_liveness`），发现同号两个局部区间重叠就撤掉**更冷**的那个的家
 * （退回栈槽）。IR 侧那条逐版本判据继续留着 —— 它挡住「本来就不该同时活着」
 * 的那部分；两侧都成立才允许共用一个号。
 *
 * 影响面：`-O2` 的 SQLite 套件里 12 个文件因此段错误（`decimal`/`sort5`/
 * `sort2`/`index4`/`sortfault`/`collate5`/`dbstatus2`/`vacuummem`/`wal3`/
 * `sort`/`orderby1`/`index5`，崩溃点 `src/vdbesort.c:620` 读 `pFd->pMethods`
 * 时 `pMethods == NULL`）。详见 `docs/architecture/p12-physreg-spill-design.md` §5。
 *
 * 通过: exit 0（末行 `physreg_home_collision: OK`），四档与 gcc 输出一致。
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
        }                                                                                         \
    } while (0)

/* 空函数：调用会被内联并 DCE 掉，于是 `a` 的两条赋值在 IR 里没有读者
 * （调度把它们沉到函数末尾）—— 这正是撞号得以显形的那条形状。 */
static void sink(int x) {
    (void)x;
}

/* 1：原形（long + (int) cast）—— 修复前返回 19，应为 18 */
__attribute__((noinline)) static int wide_long(int x) {
    long c;
    long a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return (int)c;
}

/* 2：unsigned 那一族（MD5 的 count 口径） */
__attribute__((noinline)) static int wide_unsigned(int x) {
    unsigned c;
    unsigned a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return (int)c;
}

/* 3：long long 那一族 */
__attribute__((noinline)) static int wide_longlong(int x) {
    long long c;
    long long a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return (int)c;
}

/* 4：反向对照——无 cast（`return c;`）：IR 与 AST 的形状一致，本来就不触发 */
__attribute__((noinline)) static int wide_long_no_cast(int x) {
    long c;
    long a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return c;
}

/* 5：反向对照——`int c`：宽度与 cast 相同，不产生临时量 */
__attribute__((noinline)) static int narrow_int(int x) {
    int c;
    int a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return (int)c;
}

/* 6：两个宽变量都活到最后的形状 —— 覆盖「两边都是活值」的那一档：
 *    `c` 与 `d` 都要被 return 读，而 `a` 夹在中间。 */
__attribute__((noinline)) static int two_wide(int x) {
    long c;
    long d;
    long a = x;
    c = x & 63;
    d = x & 31;
    a += 1;
    sink((int)a);
    return (int)c + (int)d;
}

/* 7：cast 落在别的位置（不是 return，而是赋值给另一个变量）—— 同一族形状 */
__attribute__((noinline)) static int wide_in_assign(int x) {
    long c;
    long a = x;
    int r;
    c = x & 63;
    a += 1;
    sink((int)a);
    r = (int)c;
    return r;
}

int main(void) {
    EXPECT(wide_long(18), 18, "wide_long(18)");
    EXPECT(wide_long(0), 0, "wide_long(0)");
    EXPECT(wide_long(63), 63, "wide_long(63)");

    EXPECT(wide_unsigned(18), 18, "wide_unsigned(18)");
    EXPECT(wide_unsigned(63), 63, "wide_unsigned(63)");

    EXPECT(wide_longlong(18), 18, "wide_longlong(18)");
    EXPECT(wide_longlong(63), 63, "wide_longlong(63)");

    EXPECT(wide_long_no_cast(18), 18, "wide_long_no_cast(18)");
    EXPECT(narrow_int(18), 18, "narrow_int(18)");

    EXPECT(two_wide(18), 36, "two_wide(18)");
    EXPECT(wide_in_assign(18), 18, "wide_in_assign(18)");

    if (fails) {
        printf("physreg_home_collision: %d FAIL\n", fails);
        return 1;
    }
    printf("physreg_home_collision: OK\n");
    return 0;
}
