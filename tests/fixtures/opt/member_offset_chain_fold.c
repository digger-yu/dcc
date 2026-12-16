/* 成员访问的偏移链折叠：`mov base,tmp; add $A,tmp; add $B,tmp; mov (%tmp),tmp`
 * 应逐层回撤成 `mov A+B(%base),tmp`（`-S` 里只剩一条带位移装载）。
 *
 * 根因：发射层窥孔原本一次只吃一条前置指令，`add A` 折进自反装载后
 * `peep_last` 退回更早那条 `add B`/`lea`，却没有继续链式折叠；且键入装载
 * 路径只接受 `disp==0`，带已有位移的自反装载会漏掉前一条 `add`/`lea`。
 * 这里同时覆盖「两段 add」「mov+add→lea 后再折装载」与直接单段 add 三条支路，
 * 用可观察的输出锁住等价性（错折位移会读错字段，gcc/dcc 结果立刻分叉）。
 */
#include <stdio.h>

struct Inner {
    char pad[0x20];
    long q;
    long r;
};

struct Outer {
    char pad[0x1a0];
    struct Inner in;
    long tail;
};

static long sink;

__attribute__((noinline)) static long touch(long v) {
    sink += v;
    return v ^ 0x5a;
}

/* 基址先落到 callee-saved：两段偏移经过 mov+add→lea 与 add 的链式折叠。 */
__attribute__((noinline)) static long chained(const struct Outer *s, long a, long b) {
    long x = touch(s->in.q);
    long y = touch(s->in.r);
    return x + y + a * 3 + b + (long)s->tail;
}

/* 单次使用基址：`add A; add B; mov (%tmp),tmp` 两段 add 连续合并。 */
__attribute__((noinline)) static long direct(const struct Outer *s) {
    return touch(s->in.r) - touch(s->in.q);
}

int main(void) {
    struct Outer o;
    for (unsigned i = 0; i < sizeof(o); i++) {
        ((unsigned char *)&o)[i] = (unsigned char)(i * 7 + 3);
    }
    o.in.q = 123;
    o.in.r = 456;
    o.tail = 789;
    long total = 0;
    for (int k = 0; k < 8; k++) {
        total = total * 31 + chained(&o, k + 1, k * 5 + 2);
        total += direct(&o) ^ (k * 17);
        total &= 0x7fffffff;
    }
    printf("member_offset_chain_fold: %ld sink=%ld\n", total, sink);
    return 0;
}
