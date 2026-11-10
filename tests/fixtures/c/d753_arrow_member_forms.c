// D753 收本：`->` 的**正当用途**（穿过一层指针取成员，含数组衰减那一枚）+ 只有 tag 后来补齐的记录
// + 函数指针那一族。本站那一问只落在「既不是指针、也不衰减成指针」那一侧 ⇒ 这些形一枚都不许多拒。
// 尺 = 跑值：真值 `a 1 b 2 in 3 c 5 v 7 z 9 call 5 ind 8 dot 5 arr 10 ch 97`
//（gcc 15.3.0 `-std=gnu2x -O0`，`rc=0` 无 warning）。
#include <stdio.h>

struct P { int a; double b; };
struct P g = { 1, 2 };
struct P *gp = &g;
struct P parr[2] = { { 10, 1 }, { 11, 1 } };

struct Q { struct P in; int c; };
struct Q q = { { 3, 4 }, 5 };
struct Q *qp = &q;

typedef struct R { int v[3]; } R;
R r = { { 6, 7, 8 } };
R *rp = &r;

struct Fwd;
struct Fwd { int z; };
struct Fwd fw = { 9 };
struct Fwd *fwp = &fw;

int add(int x, int y) { return x + y; }
int (*fp)(int, int) = add;

char name[4] = "ab";
char *np = name;

int main(void) {
    printf("a %d b %d in %d c %d v %d z %d call %d ind %d dot %d arr %d ch %d\n",
        gp->a, (int)gp->b, qp->in.a, qp->c, rp->v[1], fwp->z,
        fp(2, 3), (*rp).v[2], q.c, parr->a, np[0]);
    return 0;
}
