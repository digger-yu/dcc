/* D693 [C99 6.7.2.1/3 × 柔性数组必须末位]：`struct T { int x[]; int y; };` 那一问，gcc 交
 * `error: flexible array member not at end of struct` 且 `rc=1`（四档方言 c89/gnu99/gnu11/gnu23 同句），
 * 指针落在**柔性那一枚的声明符**上（实测 `1:16`）；修前 dcc **一句都不问**，收下并**写出 `.o`**
 * ⇒ 红线方向（`y` 的偏移按柔性算，后续读写全错位）。
 * 实测 48 形（`.work_tmp/st_d693/b/c1.sh`+`c2.sh`，同一把尺在两棵树上各量一遍）：修前
 * **29 形缺问**（全数是 gcc `rc=1` 而 dcc `rc=0` 且落产物）+ 1 形同侧不同句 ⇒ 修后 c1 只剩
 * 1 形（`typedef int ARR[]` 折过来的柔性，界外 `D699`），c2 三形按实测归 `D697`（一枚类体里
 * 先错之后 gcc 不再交第二句）与 `D691`（位域那一问还没人答）。
 * 判据的三格分界全按实测划：
 *   ① **`[]` 与 GNU 的 `[0]` 是两枚东西** —— `int x[0]; int y;` 两侧同收，而 AST 里两枚同为
 *      `ArraySize::Const(0)` ⇒ 那座必须同时看「AST 是零长数组」与「这一枚声明符写下过空括号」；
 *   ② **union 不问**（同层字段全在偏移 0，`union U { int x[]; int y; };` 两侧同收）；
 *   ③ 「后面的字段」要真**声明了东西** —— `struct T { int x[]; struct S; };` 那一枚纯前向声明
 *      成员不算（gcc 那里只交 `declaration does not declare anything` 一句 warning）。
 * 还有一格按实测**交完就撤账**：`int a[]; int b[];` 只交一句、`int a[]; int y; int b[]; int z;` 交两句
 * （`b/c2.sh` 的全列尺；首错尺读不出那一格）。
 * 已知残差一格：柔性经 typedef 折过来时（`typedef int ARR[]; struct T { ARR x; int y; };`）gcc 拒而
 * 本站不收 —— 根因是 `[]` 与 `[0]` 在 `ArraySize` 里没分家，界外新登 `D699`。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：末位柔性、只含柔性那一枚、union 里的柔性（末位与非末位都收）、
 * GNU 的零长数组（含 `typedef int Z[0]`）、纯前向声明那一枚成员、`_Static_assert` 收尾、
 * 内层类的柔性在内层末位。反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (fe 40) (zl 7) (uf 5) (to 9) (zx 3) (inner 6) (se 11) (last 13)
 */
#include <stdio.h>

/* 1) 柔性在末位（那一枚合法）与只含柔性那一枚 */
struct FlexEnd {
  int n;
  int x[];
};
/* Sole-member flexible arrays are a newer extension. Keep the declaration out
 * of the portable host fixture; dcc still compiles it with the feature macro. */
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
struct OnlyFlex {
  int x[];
};
#endif

/* 2) GNU 的零长数组：之后还有字段也收（实测 B5/B6） */
struct ZeroLen {
  int a[0];
  int y;
};
typedef int Z0[0];
struct TypedefZ {
  Z0 a;
  int y;
};

/* 3) union 里的柔性：末位与非末位都收（GCC 15 实测 B3/B4）。
 * GCC 13 rejects flexible array members in unions, so gate only this extension. */
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
union UFlex {
  int y;
  int x[];
};
union UFlex2 {
  int x[];
  int y;
};
#endif

/* 4) 纯前向声明那一枚成员不声明东西 ⇒ 柔性照样算末位（GCC 15 实测 B7）。
 * A sole flexible-array member is likewise newer than GCC 13. */
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
struct TagOnly {
  int x[];
  struct Fwd;
};
#endif

/* 5) `_Static_assert` 收尾（那一枚也不算字段，实测 E2） */
struct WithAssert {
  int n;
  int x[];
  _Static_assert(sizeof(int) > 0, "ok");
};

/* 6) 内层类的柔性在**内层**末位（实测 B9：外层之后再有字段不归本站问） */
struct Inner {
  int n;
  int tail[];
};
struct Outer {
  int k;
  struct Inner in;
  int after;
};

int main (void) {
  struct FlexEnd fe = { 40 };
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
  struct OnlyFlex of;
  (void) of;
#endif
  struct ZeroLen zl;
  zl.y = 7;
  struct TypedefZ tz;
  tz.y = 3;
  int uf_value = 5;
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
  union UFlex uf;
  uf.y = 5;
  union UFlex2 uf2;
  uf2.y = uf.y;
  uf_value = uf2.y;
  struct TagOnly to;
  (void) to;
#endif
  struct WithAssert wa = { 11 };
  struct Outer out;
  out.k = 1;
  out.in.n = 2;
  out.after = 3;
  printf ("(fe %d) (zl %d) (uf %d) (to %d) (zx %d) (inner %d) (se %d) (last %d)\n",
          fe.n, zl.y, uf_value, 9, tz.y,
          out.k + out.in.n + out.after, wa.n, 13);
  return 0;
}
