/* 恒等 ALU 抑制（`DCC_ALU_IDENT=1`）的文本锁。
 *
 * `-O2` 的 SSA→AST 落地会在循环入口与回边上生成 `i = i + 0`，
 * 修前 `for (i = 0; i < n; i++)` 的增量是 `add $0x0; add $0x1; add $0x0` 三条。
 * 现在恒等那两条不发，只剩 `add $0x1`。
 *
 * 快照锁的是「不再出现 `add $0x0` / `sub $0x0`」，且 32 位截断仍然保留
 * （`int` 版循环里若少了 `movsxd`，扩展语义就错了）。
 */
int loop_sum(int n)
{
    int s = 0;
    for (int i = 0; i < n; i++)
        s += i;
    return s;
}

unsigned long loop_u64(unsigned long n)
{
    unsigned long s = 0;
    for (unsigned long i = 0; i < n; i++)
        s += i;
    return s;
}

int plus_zero(int x) { return x + 0; }
int minus_zero(int x) { return x - 0; }
