// discarded_call_stmt.c
// D560 ①: 丢弃值的表达式语句里, 调用**照跑** ([expr]/1: 「丢弃结果值」不等于「不求值」)。
// SSA→AST 重建把临时值内联进使用点后, 若那条临时值本身只是 Bin/Un/Cast (判据里「可消除」),
// 而它展开的表达式树里带一条 Call, 整棵树就被一起丢掉 —— 实测修前这四形一次都不跑,
// `v` 停在 1 (gcc 是 45)。通过: exit 0
static int v = 0;
static int g (void) { v += 2; return 7; }
static int g2 (void) { v += 20; return 7; }

int main (void) {
    g () + 0;      /* 和式的值被丢弃 */
    g () == 7;     /* 比较的值被丢弃 */
    (void) g2 ();  /* 显式 void 丢弃 */
    - g2 ();       /* 一元负号的值被丢弃 */
    v += 1;
    return v == 45 ? 0 : 1;
}
