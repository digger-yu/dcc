/* D680 [C99 6.7.1/2 × gcc 的「两位允许集合」]：storage class 落在**形参位**与**成员位**时，
 * gcc 各问一次「这一位的说明符集合里有没有这一枚」，两句报文不同、允许集合也差一枚：
 *   形参位只收 `register`（其余 `static`/`extern`/`auto`/`_Thread_local`/`__thread`/`typedef`
 *   交 `error: storage class specified for parameter ‘x’`，无名那一形交 `unnamed parameter`）；
 *   成员位一枚都不收（连 `register` 也不收），交的是**语法错**
 *   `error: expected specifier-qualifier-list before ‘static’`（按原拼写点名）。
 * 修前 dcc 两位都**静默收下并写出 `.o`**（45 形逐文本电池 `.work_tmp/st_d680/b/`：28 形 MISMATCH，
 * 全数属「非法程序被收下」那一档 ⇒ 红线方向）。
 *
 * 本页只放**合法**那一半（gcc `rc=0`）：`register` 形参（唯一那一枚例外）、落在函数身上的
 * `static`/`extern`、块作用域的 `static`/`register`、成员位只有类型限定符 —— 每一格都读成值，
 * 这样「把合法形一并拒掉」（过收）与「收下但没建对象」落不到同一读数上。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1`）：两位上那些被拒的拼写，以及
 * 两枚 storage class 撞在一起那一族（gcc 那句是 `multiple storage classes …` ⇒ 归 `D679`）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (r 7) (s 12) (p 3) (f 5) (g 41)
 */
#include <stdio.h>

/* 1) 落在函数身上的 storage class：与形参位无关，两位都必须放行 */
static int gv = 41;
extern int gv2;
int gv2 = 2;

/* 2) 成员位：只有类型限定符是合法的 specifier-qualifier-list */
struct S {
  int a;
  const int b;
  volatile int c;
};

/* 3) 形参位：C99 6.7.1/2 唯一允许的那一枚 `register` */
static int take (register int x) {
  return x + 1;
}

/* 4) 函数指针形参：形参位在**嵌套**那一层，同一问 */
static int apply (int (*fn)(register int), int v) {
  return fn (v);
}

int main (void) {
  /* 5) 块作用域的 static/register 与成员位无关，也必须放行 */
  static int s = 12;
  register int r = 7;
  struct S s2 = { 3, 5, 6 };
  int p = take (r) - 5;
  int f = s2.a + s2.b - 3;
  int q = apply (take, 1);
  printf ("(r %d) (s %d) (p %d) (f %d) (g %d)\n", r, s, p, f, gv);
  if (q + gv2 != 4) return 1;
  return 0;
}
