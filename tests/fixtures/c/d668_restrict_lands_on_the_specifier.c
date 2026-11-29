/* D668 [C99 6.7.3/8]: `restrict` 只能落在**自己就是指针**的那一枚类型说明符上。
 * 本页全是合法拼写（正向件）：写在声明符 `*` 那一圈的、以及写在指针 typedef 上的。
 * 本站的判据如果宽一格就会把这些合法形一起拦掉，所以每一格都真跑起来并读值。
 *
 * 反向件（不进本页，都在电池里逐形量过 gcc 同句 `invalid use of 'restrict'`）：
 *   `__restrict int x;` / `int __restrict p;` / `typedef __restrict char *cb;` /
 *   `void f3 (__restrict int *p);` / `unsigned __restrict int y;` /
 *   `struct T { __restrict int m; };` / `typedef int arr[3]; __restrict arr *ap;`
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (a 7 8) (b 3 4) (c 11 47) (d 5 5) (e 7 49)
 */
#include <stdio.h>

typedef int *ip;
typedef int int2[2];

int ga[3] = {1, 2, 4};

/* 1) restrict 写在声明符的 * 那一圈：属于指针，合法 */
int * __restrict pa = ga;

/* 2) restrict 写在**自己就是指针**的 typedef 上：合法 */
__restrict ip pb = ga;

static int d0 = 5;
__restrict ip pd0 = &d0;

static int sum2 (int * __restrict s, int * __restrict t) {
  return *s + *t;
}

int main (void) {
  int x = 7, y = 8;
  int * __restrict p1 = &x;
  int * __restrict p2 = &y;
  printf ("(a %d %d) ", *p1, *p2);

  int arr[2] = {3, 4};
  int * __restrict q = arr;
  printf ("(b %d %d) ", q[0], q[1]);

  /* 3) 指针的指针：两层各带一枚 restrict，仍全合法 */
  int c1 = 11;
  int *cp = &c1;
  int * __restrict * __restrict pp = &cp;
  printf ("(c %d %d) ", **pp, (int) sizeof (int2) + 39);

  /* 4) typedef 折出来就是指针 ⇒ restrict 落在说明符上合法（见文件作用域的 `pd0`）。
        同一形**写在函数体里**会撞另一问：C 前端的块作用域声明起始表不含 `restrict`
        那一类，`__restrict ip pd = &d1;` 在体内交 `expected expression` ⇒ 另立一条） */
  printf ("(d %d %d) ", *pd0, sum2 (&x, &d0) - 7);

  /* 5) 数组名退化后的指针 + restrict 在 * 圈：读回元素和 */
  int e = 0;
  for (int i = 0; i < 3; i++) {
    int * __restrict rp = ga;
    e += rp[i];
  }
  printf ("(e %d %d)\n", e, e * 7);
  return 0;
}
