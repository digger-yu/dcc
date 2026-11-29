/* D94 —— 下标运算的**合法形**全家（反向的那一半）。
   每条观察都 printf 出来，由 tests/integration/c_lang.rs 逐档与 gcc 对照。

   为什么合法形要单独一份夹具：本站补的是「基数必须是对象指针 / 数组 / 向量，另一侧
   必须是整数」这张判据（C11 6.5.2.1/1），而判据写歪的最常见后果不是漏拒，而是
   **把 gcc 收的形也拒了**。反向下标 `i[p]` / `2[a]` 就是那个陷阱 —— `E1[E2]` 定义为
   `*((E1)+(E2))`，那句式子对合，所以两侧都得认。把判据改成只查 `children[0]`，
   本夹具的 A/B/`rev` 三形立刻变红（实测），因此它不是一份「顺便跑跑」的正向件。

   覆盖面：指针基数、数组基数、反向下标、二维数组、结构体成员数组、箭头成员数组、
   向量下标、解引用基数、char / long / enum 三种索引类型（窄整型要提升）、VLA、
   以指针相减结果（ptrdiff_t）作下标。
   VLA 那一形把每个元素都先写满再读，读数才是确定的（上一版留一个未初始化元素，
   gcc 自己每次跑出不同值，那种夹具没法当门禁）。 */

#include <stdio.h>

typedef int vi __attribute__((vector_size(16)));

struct S {
  int f[4];
};

enum {
  E2 = 2
};

int g[4] = {10, 20, 30, 40};
int m[2][3] = {{1, 2, 3}, {4, 5, 6}};
static int n = 3;

int main(void)
{
  int *p = g;
  int n0 = 2;
  struct S s = { {7, 8, 9, 10} };
  struct S *ps = &s;
  vi v = {100, 200, 300, 400};
  int a[1][1] = {{5}};
  char c = 1;

  /* 指针基数 + 反向下标（同一值的两种写法）。 */
  printf("A %d %d\n", p[n0], n0[p]);
  /* 数组基数 + 反向下标。 */
  printf("B %d %d\n", g[n0], n0[g]);
  /* 二维：数组的数组，两次下标各走一次判据。 */
  printf("C %d %d\n", m[1][2], m[n0 - E2][n0 - 1]);
  /* 结构体成员数组 / 箭头成员数组。 */
  printf("D %d %d\n", s.f[n0], ps->f[n0]);
  /* 向量下标。 */
  printf("E %d\n", v[n0]);
  /* 一维套一维 + enum 索引。 */
  printf("F %d\n", a[n0 - n0][n0 - E2]);
  /* 解引用基数（指针算术的结果再下标）。 */
  printf("G %d\n", (*(p + n0)));
  /* char 索引：先整型提升再判「另一侧是整数」。 */
  printf("H %d\n", p[(int)('2' - '0')]);
  /* VLA：每个元素都写满，读数才确定。 */
  {
    int vla[n];
    vla[0] = 11;
    vla[1] = 12;
    vla[2] = 22;
    printf("I %d %d\n", vla[1], n0[vla]);
  }
  /* long 索引 + 负索引。 */
  {
    long L = 1;
    printf("J %d %d\n", g[L], p[-1 + n0]);
  }
  /* 指针相减的结果当下标 (C11 6.5.6/9: `p - q` 的结果是 ptrdiff_t，不是指针)。
     这一形是 libiberty `make-relative-prefix.c:283` 的 `nstore[endp - startp]`
     与 `putenv.c:78` 的 `name[name_end - string]` 的形状 —— 前端把 `Ptr - Ptr`
     也判成指针时，本站新加的「下标必须是整数」判据会把它拒了 (实测
     `error[E1003]: array subscript has non-integer type`，两枚文件各一处)，
     所以这条既是正向覆盖，也是那条判据写宽了时的 falsifier。 */
  {
    int *e = g + 3;
    printf("K %d %d %d\n", g[e - g], e[(g - e) + 3], g[(e - g) - 1]);
  }
  /* 指针相减的结果值本身：元素数（不是字节差），以及它落进窄整型/`%ld` 时的表现。 */
  {
    long big[4] = {1, 2, 3, 4};
    char narrow = big + 3 - big;
    int as_int = (int)(big + 2 - big);
    printf("L %d %d %ld %d\n", big[big + 3 - big], (int)narrow, big - (big + 2), as_int);
  }
  return 0;
}
