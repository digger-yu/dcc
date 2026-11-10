/* D677 [C99 6.7.1]: C 的一条声明可以「只有说明符、没有声明符」地成立。
 * gcc 15 实测（`gcc -std=gnu11 -Wall -c`）：`int;` / `char;` / `unsigned;` / `const int;` /
 *   `typedef int T; T;` / `int restrict;` / `void f(void) { int; }` 每形 **rc=0** 且交
 *   `warning: useless type name in empty declaration`。
 *   修前 dcc 这九形逐形 `error[E0004]: expected identifier, got Semi` —— 合法程序被响亮拒绝。
 * C99 6.7.1 那句「一条声明至少要声明一枚声明符」在参考实现里不是硬错，所以本站按 gcc
 * 的口径收下（同句 warn），并且要求空声明**不吞掉**紧跟其后的那一枚真声明。
 *
 * 反向件不进本页（电池里逐形量过两侧同拒，判据必须留在「整条声明的开头」那一格）：
 *   `int x, ;`、`void f(void) { int x, ; }`、`int restrict = 4;`。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (a 41) (b 7) (cd 3 4) (e 2) (f 5)
 */
#include <stdio.h>

/* 1) 文件作用域：只有说明符的一行 */
int;
char;
unsigned;
const int;

/* 2) 只有 typedef 名的一行 */
typedef int T;
T;

/* 3) `restrict` 写在尾巴那一格：它不是限定符，是空声明的一部分（D668/D676 那一问的反面） */
int restrict;
typedef int *ip;
ip restrict;

/* 4) 空声明不许把后面的真声明吞掉 */
int a = 41;

int main (void) {
  /* 5) 块作用域同族（两种空格拼写同读数） */
  int;
  int ;
  int c = 3, d = 4;
  static int e = 2;

  int b = a - 34;
  printf ("(a %d) (b %d) (cd %d %d) (e %d)", a, b, c, d, e);
  printf (" (f %d)\n", c + d - e);
  return 0;
}
