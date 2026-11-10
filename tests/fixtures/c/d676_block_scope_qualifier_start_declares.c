/* D676 [C99 6.8.1/5]: 块作用域那条「这是声明还是表达式」的分流必须以 type qualifier 起手。
 * 修前实测（gcc -std=gnu11 vs dcc）：
 *   `typedef int *ip; void h (void) { __restrict ip lx = 0; }`  gcc 收 / dcc
 *     `error[E0006]: expected expression, got KwRestrict` —— **合法程序被响亮拒绝**；
 *   `void g (void) { __restrict int lx; }`  两侧同拒，可问的不是同一件事
 *     （gcc `invalid use of 'restrict'`，dcc 那句 E0006）—— 撞在起始表上，走不到 D668 那座。
 *
 * 本页全是正向格：每格都把「那一枚声明真被建模」读成值（写进去再读回来），
 * 所以「整条语句被静默丢掉」与「收下但没建变量」落不到同一读数上。
 * 反向件（不进本页，电池里逐形量过同句）：`{ __restrict int lx; }` / `{ restrict int a; }` /
 *   `{ __restrict__ int a; }` / `{ __restrict int a[2]; }` / `{ int __restrict x; }`。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测；`gcc -Wall` 零警告）：
 * (p 42) (q 7) (c 42 0 2) (mix 5) (cv 9) (atom 11)
 */
#include <stdio.h>

typedef int *ip;

int gv = 40;

int main (void) {
  /* 1) `restrict` 起手的指针 typedef 声明：写进去要能读回来 */
  __restrict ip p = &gv;
  *p += 2;
  printf ("(p %d) ", gv);

  /* 2) 同一问的另一种拼写（`__restrict__`） */
  int k = 7;
  __restrict__ ip q = &k;
  printf ("(q %d) ", *q);

  /* 3) `restrict` 与 `const` 交错：qualifier 顺序不该换道 */
  const __restrict ip c1 = &gv;
  __restrict const ip c2 = &gv;
  printf ("(c %d %d %d) ", *c1, gv - *c2, (int)(*c1 == *c2) + 1);

  /* 4) `register` 起手一族（起始表本来就有的一半，本站不许换道） */
  register int r = 5;
  printf ("(mix %d) ", r);

  /* 5) `volatile` / `_Atomic` 起手同族 */
  volatile int v = 9;
  _Atomic int at = 11;
  printf ("(cv %d) ", v);
  printf ("(atom %d)\n", at);
  return 0;
}
