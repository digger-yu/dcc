/* 32 位有符号取负的回绕必须发生在 32 位宽度上：`int y = -x` 之后
   再宽化成 `long long`，x = INT_MIN 时 y 仍是 INT_MIN，宽化得
   -2147483648，再取负得 +2147483648。若后端在 64 位宽度上取负，
   宽化读到的是 +2147483648，最终结果符号翻转（tree-ssa/negneg-4）。

   a 是 volatile：编译期不许把 INT_MIN 折进比较，必须真的走这条
   取负 -> 宽化 -> 再取负的机器码路径。 */

long long neg_then_widen(int x) {
    int y = -x;
    long long z = (long long)y;
    return -z;
}

int main(void) {
    volatile int a = -1 - __INT_MAX__;
    volatile long long b = neg_then_widen(a);
    volatile long long c = a;
    volatile long long d = -c;

    if (b != d)
        return 1;
    return 0;
}
