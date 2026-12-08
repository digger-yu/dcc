/* 常量乘法三档表（`DCC_LEA_MUL=1`）的文本锁。
 *
 * 修前 `x * 3` 是 `mov $3,%r8d` + `imul %r8,%rax` 两条（还常带一次左值停车），
 * 现在应当是：
 *   * 3 / 5 / 9   → 一条 `leaq (%rax,%rax,{2,4,8}), %rax`
 *   * 8 / 16      → 一条 `shl $k`（SSA 的 strength_reduction 已经会折 2 的幂，
 *                   这里钉住的是发射层兜底也不能退回 imul）
 *   * 1000 / -3   → 一条 `imul $imm, %rax`
 * 快照存在的意义是：形态一旦退回「先物化常量」，这张文本就红。
 */
long mul3(long x) { return x * 3; }
long mul5(long x) { return x * 5; }
long mul9(long x) { return x * 9; }
long mul8(long x) { return x * 8; }
long mul16(long x) { return x * 16; }
long mul1000(long x) { return x * 1000; }
long mulneg3(long x) { return x * -3; }
long mul1(long x) { return x * 1; }
int imul3(int x) { return x * 3; }
int imul7(int x) { return x * 7; }
