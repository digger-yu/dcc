// D745 收本：成员查找的**正例**那一侧 —— 记录/union/typedef 名/位段/数组化指针/块作用域全都要照旧走通。
// 本站那一问的口径是「只拒明确不是记录的那一侧」⇒ 撤宽一分就把 `aMem->z` 那一路判死（腿 L3 咬这一格）。
// 尺 = 跑值（真值 `a 1 b 2 u 3 t 4 bf 1 decay 5 arrow 1`，gcc 15.3.0 `-std=gnu2x -O0` 全 clean）。
#include <stdio.h>

struct S { int a; int *p; int arr[2]; unsigned bf : 1; };
union U { int a; };
typedef struct S T;
struct Outer { struct { int b; } n; };

int main(void) {
    struct S s = { 1, 0, { 5, 0 }, 1 };
    union U u = { 3 };
    T t = { 4, 0, { 0 }, 0 };
    struct Outer o = { { 2 } };
    int *q = s.arr;
    printf("a %d b %d u %d t %d bf %d decay %d arrow %d\n",
           s.a, o.n.b, u.a, t.a, s.bf, q[0], s.p == 0);
    return 0;
}
