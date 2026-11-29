// D748 收本：逗号表达式的**主用途**（块作用域）+ 两枚不求值操作数 + gcc 只看「装得下」的元素那一格。
// 本站那一问只落在文件作用域的**值位**上 ⇒ 这些形一枚都不许多拒（实测 gcc `rc=0` 且跑值）。
// 尺 = 跑值：真值 `v 2 w 7 arr 3 5 s 1 sz 4 q 6`（gcc 15.3.0 `-std=gnu2x -O0`，只有 warning）。
#include <stdio.h>

struct S { int a; };

int main(void) {
    int v = (1, 2);
    int g = 5; int w = (g, 7);
    int arr[2] = { (1, 3), (4, 5) };
    struct S s = { 1, (2, 3) };
    int sz = sizeof (1, 2);
    int q = (1 ? (2, 6) : (7, 8));
    printf("v %d w %d arr %d %d s %d sz %d q %d\n", v, w, arr[0], arr[1], s.a, sz, q);
    return 0;
}
