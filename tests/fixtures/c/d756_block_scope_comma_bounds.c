// D756/D755 收本：边界位的一枚逗号在**块作用域**照样是合法变长边界，在**文件作用域**才拒；
// 常数边界、不求值操作数屏障、柔性数组、普通成员一枚都不许多拒。
// 尺 = 跑值（gcc 15.3.0 `-std=gnu2x -O0` 与 dcc 同一把尺比 stdout 与退出码）。
#include <stdio.h>

enum { N = 3 };

int fixed[2] = { 1, 2 };
int withenum[N] = { 4, 5, 6 };
int paren[(1 + 2)] = { 7, 8, 9 };
int viaalignof[__alignof__ (1, 2) == 1 ? 2 : 3] = { 14, 15 };
int zero[0];

struct S { int a[4]; int *p; };
struct S s = { { 20, 21, 22, 23 }, 0 };
struct S *ps = &s;

int main(void) {
    int k = 2;
    int vla[k];                /* 块作用域变长边界：合法 */
    vla[0] = 10;
    vla[1] = 11;
    int c[(1, 2)];             /* 块作用域里的一枚逗号：还是合法变长边界，不许拒 */
    c[0] = 12;
    c[1] = 13;
    int n = 3;
    int d[(0, n)];             /* 掺了变量也一样 */
    for (int i = 0; i < 3; i++) {
        d[i] = i * 2;
    }
    struct T { int m[(k, 4)]; } /* 块作用域记录里的变长成员：gcc 也收 */
        t;
    t.m[0] = 30;
    t.m[3] = 33;
    printf("fixed %d %d enum %d paren %d align %d vla %d %d comma %d %d wide %d %d %d member %d %d\n",
        fixed[0], fixed[1], withenum[2], paren[0], viaalignof[1],
        vla[0], vla[1], c[0], c[1], d[0], d[1], d[2], s.a[1], t.m[3]);
    (void)ps;
    (void)zero;
    return 0;
}
