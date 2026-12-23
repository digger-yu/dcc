/* 寄存器压力微基准：4 个活跃累加器（k 个变量在循环里互相累加）。
 *
 * 用法与口径见 scripts/opt/reg_quality_metrics.sh：
 *   dcc/gcc -O2 -S 后统计 run() 循环体的指令数与栈帧访问数。
 *
 * 为什么是「k 个累加器互相累加」：它让 k 个值在**整个循环体里同时活跃**，
 * 于是分配器能给出的号数直接决定每轮的 load/store 条数 —— 这正是本仓
 * 「寄存器溢出」那条结论的量化载体（详见 docs/design/arch-perf-refactor-plan.md §10.1
 * 「寄存器分配与指令选择」）。
 *
 * 累加器一律用 `unsigned long`：有符号溢出是 UB，gcc 可以按「不会溢出」
 * 做任意变换，那样两侧读数就不再可比（本文件只关心寄存器压力，不关心溢出语义）。
 *
 * 输入固定（a[8] 全为 1..8 的常量、n 来自 argv 缺省值），产物输出在各编译器
 * 之间必须逐字节相同；任何一代分配器改动都先跑这三个 k 看读数。
 */
#include <stdio.h>
#include <stdlib.h>

unsigned long run(const long *a, unsigned long n)
{
    unsigned long s0 = a[0];
    unsigned long s1 = a[1];
    unsigned long s2 = a[2];
    unsigned long s3 = a[3];

    for (unsigned long i = 0; i < n; i++) {
        s0 = s0 * 3 + s1;
        s1 = s1 * 3 + s2;
        s2 = s2 * 3 + s3;
        s3 = s3 * 3 + s0;
    }
    return s0 + s1 + s2 + s3;
}

int main(int argc, char **argv)
{
    long a[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    unsigned long n = (argc > 1) ? (unsigned long)atol(argv[1]) : 10000000UL;
    printf("%lu\n", run(a, n));
    return 0;
}
