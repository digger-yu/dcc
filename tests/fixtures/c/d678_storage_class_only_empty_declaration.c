/* D678 [C99 6.7.1 × gcc 的 storage class 分档]：一条既没有类型、也没有声明符的声明，
 * gcc 按那一枚说明符分四句作答，dcc 修前一律 `error[E0003]: expected type, got Semi`
 * （44 形两本电池里 **27 形 MISMATCH**）。
 * 本页只放**收下**那一半（gcc `rc=0` + 同一句 warn），并且每一格都把
 * 「空声明没吞掉紧跟其后的那一枚真声明」读成值 —— 「收下」与「整条丢掉」落不到同一读数上。
 *
 * 反向件不进本页（`.work_tmp/st_d678/b/` 逐形量过 gcc `rc=1`）：
 *   `register;` / `auto;`（文件作用域）/ `inline;` —— 本站按 gcc 同句拒；
 *   `extern extern;` / `static extern;` —— 两枚 storage class 不归本站（`D679`）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (a 41) (b 7) (r 3) (t 2) (sum 53)
 */
#include <stdio.h>

static;
extern;
const;
volatile;
_Thread_local;
_Atomic;

typedef int T;
T;

static const volatile;

int a = 41;

int main (void) {
  static;
  const;
  register int r = 3;
  int b = a - 34;
  int t = b - r - 2;
  printf ("(a %d) (b %d) (r %d) (t %d) (sum %d)\n", a, b, r, t, a + b + r + t);
  return 0;
}
