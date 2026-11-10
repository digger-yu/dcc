/* D679 [C99 6.7/2 × gcc 的那张相容表]：一条声明说明符序列里「至多一枚 storage class」那一问，
 * gcc 答的是**一张表**而不是两句话（实测 97 形，`.work_tmp/st_d679/b/c1.sh`+`c2.sh`+`c3.sh`+`c4.sh`）：
 *   同一枚写两遍           -> `error: duplicate ‘extern’`（thread 那两枚拼写混着写也交
 *                             `duplicate ‘_Thread_local’ or ‘__thread’`）
 *   两枚不同的真 storage class -> `error: multiple storage classes in declaration specifiers`
 *   GNU 那枚拼写写在 extern/static 之前 -> `error: ‘__thread’ before ‘extern’`
 *   thread 族撞 auto/register/typedef  -> `error: ‘_Thread_local’ used with ‘register’`
 * 而 `inline` 与四枚限定符**不占名额**、`static`/`extern` 与 thread 那一族**相容**。
 * 修前 dcc 把整串判成「连类型都没有」（`E0003 expected type, got Semi`），29 形还**静默收下并写出
 * `.o`** ⇒ 红线方向；形参位那两枚相撞的更是先答 `D680` 那句、次序与 gcc 相反。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：`static`/`extern` 各撞 thread 那一族（两种顺序都试）、
 * `static __thread`、`extern inline` 声明、`static const volatile`，再加上「一串 = 一条声明」的
 * 清账控制（连续两条 `static` 声明、同一函数里两条块作用域 `static`、两枚都带 `register` 的形参）——
 * 那些形若被误读成同一串，本站就会报 `duplicate`，合法程序被拒（过收）当场落进读数。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1`）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (a 7) (b 5) (c 3) (q 11) (in 11) (p 8) (two 9) (v 2)
 */
#include <stdio.h>

/* 1) thread 那一族与 `static`/`extern` 相容，两种顺序都收（实测 B1/B2/B6/T5-T8/T12） */
static _Thread_local int a = 7;
_Thread_local static int b = 5;
static __thread int c = 3;

/* 2) 限定符与 `inline` 都不占 storage class 的名额（实测 C1-C4/M2-M5） */
static const volatile int q = 11;
extern inline int in3 (int x);
static inline int in4 (int x) {
  return x + 1;
}

/* 3) 清账控制：两条各带一枚 `static` 的声明是**两串**，不是 `duplicate ‘static’` */
static int p1 (void) {
  static int s1 = 2;
  static int s2 = 4;
  return s1 + s2;
}

static int p2 (void) {
  static int s1 = 1;
  return s1 + 1;
}

/* 4) 每一枚形参各是一串：两枚 `register` 形参同在一枚函数上（实测 H9 两侧同收） */
static int two (register int x, register int y) {
  return x + y;
}

/* 5) `typedef` 在串首、真 storage class 在串尾也不撞（typedef 那一枚不算 storage class 撞车） */
typedef int T;
static T v = 2;

int main (void) {
  int in = in4 (q) - 12 + 11;
  printf ("(a %d) (b %d) (c %d) (q %d) (in %d) (p %d) (two %d) (v %d)\n",
          a, b, c, q, in, p1 () + p2 (), two (4, 5), v);
  return 0;
}
