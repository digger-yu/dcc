/* D342 —— 数组维度判据的**合法形**全家（反向的那一半）。
   每条观察都 printf 出来，由 tests/integration/c_lang.rs 逐档与 gcc 对照。

   为什么需要这一份：本站补的是「维度必须是整数类型，常量时还得为正」
   （C11 6.7.6.3/1）这条判据，而判据写窄了的最常见后果不是漏拒，是把 gcc 收的形
   一起拒了 —— 枚举常量、`char` 字面量、`size_t` 常量、`1==1` 这种布尔常量、
   零长数组（GNU 扩展，两侧都收）正是最容易顺带打死的那几形。把判据改成
   「只收认识的整数类型」，本夹具的 E1/E3/E4 立刻变红（实测），因此它不是装饰性的
   正向件。

   覆盖面：正整数常量、零长（GNU 扩展）、布尔常量表达式、枚举常量、typedef 出来的
   `size_t` 常量、`char` 字面量与字符算术、二维与三维、`(unsigned long)` 显式转换、
   运行期 VLA（含**运行时为负**的那一形：gcc 与 dcc 都不在编译期管，那是 UB 的
   运行时形状，不是本站的判据）、以及维度来自 `sizeof` 的形状。 */

#include <stdio.h>

enum {
  E2 = 2,
  E5 = 5
};

typedef unsigned long size_t_local;

int z0[0];                    /* GNU 扩展的零长数组：两侧都收 */
int one[1 == 1];               /* 布尔常量表达式 */
int byenum[E5];               /* 枚举常量 */
int bysizet[(size_t_local)3]; /* 实现定义整型 typedef */
int bychar['2' - '0'];        /* 字符算术 */
int bycast[(int)4];           /* 显式整型转换 */
int bysizeof[sizeof(long) * 2];
int m2[2][3];
int m3[2][1][3];
int pos[8] = {1, 2, 3, 4, 5, 6, 7, 8};

int sum8(void)
{
  int s = 0;
  for (int i = 0; i < 8; i++) {
    s += pos[i];
  }
  return s;
}

int main(void)
{
  /* VLA：运行期才知道维度；每个元素写满再读，读数才确定。 */
  int n = 4;
  int vla[n];
  for (int i = 0; i < n; i++) {
    vla[i] = i * i;
  }
  /* 运行时为负的 VLA：gcc 与 dcc 都不在编译期拒绝（那是 UB，不是维度判据的形状）。
     这里只声明不索引，避免把未定义行为写进一份要对拍的夹具里。 */
  int negn = -1;
  int vlaneg[negn + n];

  printf("A %d %d\n", (int)sizeof(z0), (int)sizeof(one));
  printf("B %d %d %d\n", (int)sizeof(byenum), (int)sizeof(bysizet), (int)sizeof(bychar));
  printf("C %d %d\n", (int)sizeof(bycast), (int)sizeof(bysizeof));
  printf("D %d %d\n", (int)sizeof(m2), (int)sizeof(m3));
  m2[1][2] = 7;
  m3[1][0][2] = 9;
  printf("E %d %d\n", m2[1][2], m3[1][0][2]);
  printf("F %d\n", sum8());
  vlaneg[0] = 1;
  printf("G %d %d\n", vla[3], vlaneg[0]);
  printf("H %d\n", vlaneg[0]);
  return 0;
}
