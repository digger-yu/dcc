/* D690 [C11 6.7.2.2 × gcc 的 `empty enum is invalid`]：一枚 `enum` 的定义体里一枚枚举数都没有，
 * gcc 四档方言（c99/c11/c17/C23）全交同一句 `error: empty enum is invalid` 且 `rc=1`，
 * `-fpermissive` 也不降级；匿名那一枚（`enum {};`）同样问。修前 dcc **一句都不问**，
 * 收下并**写出 `.o`**（底层类型按 int 算、集合为空 ⇒ 后续比较/转换全凭猜测）⇒ 红线方向。
 * 实测 72 形（`.work_tmp/st_d690/b/c1.sh`+`c2.sh`+`c3.sh`，同一把尺在两棵树上各量一遍）：
 * 修前 44 形 MISMATCH（全数是「gcc `rc=1` 而 dcc `rc=0` 且落产物」）⇒ 修后 50 形 SAME。
 * 判据的一格分界按实测划：问的是「**`{` 之后紧跟 `}`**」，不是「折出来的枚举数列表为空」——
 * `enum E { , };` 那一形撞的是「枚举数列表的语法」那一问（gcc 交
 * `expected identifier before ‘,’ token`，界外 `D698`），拿「列表空」当分界就替它答了一句。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：本站的红线是过收，而**过拒**同样杀程序 ——
 * 有数的枚举、尾逗号那一枚（GNU 扩展）、C23 那枚「只定底层类型没有定义体」的声明
 * （`enum E : unsigned char;`，实测 `b/c1.sh` 的 C3 两侧同收）、空 `struct` / 空 `union`（GNU 那一档，
 * 与 `D685` 同一枚分界）、枚举数组与枚举做字段，全都不许问。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (a 0) (b 7) (c 13) (u 1) (se 2) (arr 13) (un 11) (fd 7) (c23 4)
 */
#include <stdio.h>

/* 1) 有数的枚举：首号、显式值、尾逗号（GNU 扩展那一枚） */
enum A {
  ZERO,
  SEVEN = 7,
  THIRTEEN = 13,
};

enum B {
  ONE,
  TWO,
};

/* 2) 匿名枚举带声明符、枚举做字段、枚举数组 */
enum {
  K = 2
} anon_val = K;

struct S {
  enum A fd;
};

/* 3) 空 struct / 空 union 是**完整**的（GNU 那一档，与 `D685` 同一枚分界，不许顺手拒） */
struct Empty {
};
union EmptyU {
};

/* 4) C23：只定底层类型的**声明**（没有定义体）不归这一问 */
enum C : unsigned char;
enum C : unsigned char {
  FOUR = 4
};

/* 5) 枚举值的算术（过收修好之后这些形状都还在） */
static int sum3 (enum A x, enum A y) {
  return (int) x + (int) y;
}

union U {
  int i;
  enum B b;
};

union U2 {
  int i;
};

int main (void) {
  enum A arr[3];
  arr[0] = ZERO;
  arr[1] = (enum A) SEVEN;
  arr[2] = (enum A) THIRTEEN;
  struct S s;
  s.fd = (enum A) SEVEN;
  union U u;
  u.b = TWO;
  union U2 u2 = { 11 };
  struct Empty e;
  (void) e;
  union EmptyU eu;
  (void) eu;
  enum C cc = FOUR;
  printf ("(a %d) (b %d) (c %d) (u %d) (se %d) (arr %d) (un %d) (fd %d) (c23 %d)\n",
          (int) arr[0], (int) arr[1], (int) arr[2], u.b, anon_val,
          sum3 (arr[1], arr[2]) - 7, u2.i, (int) s.fd, (int) cc);
  return 0;
}
