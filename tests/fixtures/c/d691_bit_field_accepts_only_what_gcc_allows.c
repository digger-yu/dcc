/* D691 [C11 6.7.2.1/4-5 × 位域的类型与宽度]：位域那一枚撞 gcc 的 `check_bitfield_type_and_width`
 * （`gcc/c/c-decl.cc` 从 6600 起）时，那里**逐条问、逐条报**，一共六句：
 *   `bit-field ‘X’ width not an integer constant` / `negative width in bit-field ‘X’` /
 *   `zero width for bit-field ‘X’` / `bit-field ‘X’ has invalid type` /
 *   `width of ‘X’ exceeds its type` / `bit-field ‘X’ has atomic type`（匿名那一枚原子句整句换成
 *   `bit-field has atomic type`，其余五句点名位换成 `<anonymous>`）。
 * 修前 45 形电池里 **25 形是红线**（gcc `rc=1` 而 dcc `rc=0` 且写出 `.o`）：浮点/指针/`void`/数组/
 * 类当位域类型全收、`char : 9` 那一族一句都不问、命名那一枚的零宽与负宽照收、宽度不是整型常量
 * （`int a : g;`、`int a : 1.5;`）也照收 —— 后者原先还被**截断成整数**收下。
 * 判据的分界全按实测划（`.work_tmp/st_d691/b/c1.sh`+`c2.sh`+`c3.sh`，同一把尺两棵树各量一遍）：
 *   ① 类型族只认整数/`_Bool`/枚举/`_BitInt` 四族，其余 gcc 交 `invalid type` 后换成 `unsigned int`
 *      **继续问宽度** ⇒ `float a : 33;` 两句、`_Atomic int a : 33;` 两句（顺序 = 宽度 → 类型族 →
 *      精度 → 原子）；
 *   ② 精度按**族**划，不按取值范围收窄：`enum E { A=200, B=300 }` 的 `: 17` 收、`: 33` 拒；
 *      packed 那一枚枚举 gcc 交越界 ⇒ 取的是**底层类型**（C23 的 `enum E : unsigned char` 同这一格）；
 *   ③ 零宽只问**命名**那一枚：匿名 `int : 0;` 是 C11 的 padding，两侧同收；
 *   ④ 冒号问在**数组后缀读完之后**（`int arr[2] : 3;` 的文法允许那样写，判据才拒）；
 *   ⑤ typedef 要看得穿（`typedef char mychar; mychar c : 9;` 越界），`_Atomic` 两种拼写都要拿得到。
 * 已知残差四格，各另有其主：`_BitInt(N)` 的 N 在 `Type` 里没位置（折成最近的基础类型）；
 * `_Atomic` 写在 base 类型之后那一形语法层不收旗；`int f(void) : 3;` 与 `int a[2] : 3;` 之外的
 * 函数/属性写法停在语法层（`D694`/`D695`）；匿名那一枚 gcc 的指针落在外层 tag 上（位置差一格）。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：每一族各一枚贴着精度上界的位域、表达式宽度、匿名 padding、
 * 同一说明符带两枚位域、`const` 位域、packed 类与 union 里的位域、typedef 链、匿名枚举。
 * 反向件不进本页（电池里逐形量过 gcc `rc=1` 且六句文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (c 8) (s 16) (i -1) (ui 4000000000) (l 64) (b 1) (expr 10) (pad -3) (ci 3) (e 1) (pk 9) (un 17)
 */
#include <stdio.h>

/* 1) 每一族一枚，宽度贴着精度上界（越界那一半在电池里量） */
struct Full {
  char c : 8;
  signed char sc : 8;
  unsigned char uc : 8;
  short s : 16;
  unsigned short us : 16;
  int i : 31;                    /* 有符号那一枚少一枚，避开最小值 */
  unsigned int ui : 32;
  long l : 64;
  unsigned long ul : 64;
  long long ll : 64;
  unsigned long long ull : 64;
  unsigned __int128 w : 128;
  _Bool b : 1;
  enum E { E1, E2 } e : 32;      /* 枚举取 int 的精度，不取值域 */
};

/* 2) 表达式宽度 + 匿名位域 + 匿名 padding（`: 0` 那一枚不问）+ 同一说明符两枚声明符 */
struct Exprs {
  int a : 1 + 2;
  int b : (1 << 3);
  int t : 2 > 1 ? 3 : 4;
  int z : sizeof(int) * 8 - 1;
  int : 3;
  int : 0;
  int p1 : 3, p2 : 4;
  const int ci : 3;
};

/* 3) typedef 链要看得穿（`u8` 的精度是 8）*/
typedef unsigned char u8;
typedef u8 byte;
struct Typedef {
  byte by : 8;
  int (*fp)[2];                  /* 指针本身合法，不是位域 */
};

/* 4) packed 类里的位域（另一问「柔性数组」与 packed 无关；这里只证 packed 不收位域那一问）*/
struct Packed {
  unsigned int lo : 12;
  unsigned int hi : 12;
  unsigned int rest : 8;
} __attribute__((packed));

/* 5) union 里的位域与匿名结构里的位域 */
union UBits {
  int all;
  struct {
    unsigned int low : 4;
    unsigned int high : 4;
  } nib;
};

/* 6) packed 枚举：底层类型是 unsigned char ⇒ 上界 8（gcc 那一格交越界的是 `: 9`）*/
enum PE { PE1, PE2 } __attribute__((packed));
struct FromPackedEnum {
  enum PE p : 8;
};

int main (void) {
  struct Full f;
  f.c = 8; f.sc = -1; f.uc = 200; f.s = 16; f.us = 7000;
  f.i = -1; f.ui = 4000000000u; f.l = 64; f.ul = 64; f.ll = 64;
  f.w = 5; f.b = 1; f.e = E2;   /* `__int128 : 128` 的**存储**那一格另有其主（界外 D700）⇒ 本页只问收不收 */
  struct Exprs x;
  x.a = 1; x.b = 2; x.t = 3; x.z = 4; x.p1 = 5; x.p2 = 6; x.ci = 3;
  struct Typedef t;
  t.by = 255;
  struct Packed p;
  p.lo = 4000; p.hi = 4001; p.rest = 9;
  union UBits u;
  u.all = 0;
  u.nib.low = 3; u.nib.high = 8;
  struct FromPackedEnum pe;
  pe.p = PE2;
  printf ("(c %d) (s %d) (i %d) (ui %u) (l %d) (b %d) (expr %d) (pad %d) (ci %d) (e %d) (pk %d) (un %d)\n",
          f.c, f.s, f.i, f.ui, (int) (f.l & 0xff), (int) f.b,
          x.a + x.b + x.t + x.z, x.p1, x.ci, (int) f.e, p.rest,
          u.nib.low + u.nib.high + (int) t.by - 250 + (int) pe.p);
  return 0;
}
