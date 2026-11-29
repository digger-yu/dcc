// D669: 括号声明符「之后接数组后缀」的形 —— 修前整条没有路，首错落在数组上界那一格。
//
// 修前实测（g++ `-std=c++14/17` 全收，dcc 全拒，`/tmp/st2/d669_before.txt` 十三形）：
// `int (*plain)[3];` 交 `unsupported opaque declaration: 3];`（原文从上界的数字起算 ⇒
// 名字与 `)` 已被吃掉、停在 `[` 之后），形参位 `void sum (int (*rows)[3], int n);` 与
// 多维 `int *(*q)[2][3];` 同判，而 **typedef 那条臂早已会读** `typedef int (*pair)[2];`
// ⇒ 病灶不是「括号都不支持」，是「括号组之后的 `[` 那一串没人接」。
//
// 反向件（本站不许放宽，都已在 g++ 上量过，不能进本页当正格）：
//   `char (*s)[4] = text;` —— g++ 拒 `cannot convert 'char*' to 'char (*)[4]'`：数组名衰减
//     给的是 `char*`，**不是** `char (*)[4]`，取址 `&text` 才是本页要的形（下方第 3 格用
//     `&text`，把这一问留在读数里而不是留在注释里）。
//   `void (* __restrict hf)(int);` —— 两端同拒 `invalid use of 'restrict'`（`D667` 守住的
//     「数组 vs 函数」那一问），本站不许把 `(` 之后那一串也当数组层。

#include <cstdio>

// 1) 形参位：括号组之后接 `[3]`，函数体经它读走一整块二维数组
int grid[2][3] = {{1, 2, 3}, {4, 5, 6}};
int row_sum (int (*rows)[3], int n) {
  int total = 0;
  for (int i = 0; i < n; i++) {
    for (int j = 0; j < 3; j++) total += rows [i][j];
  }
  return total;
}

// 2) 变量位带初值：`&quad` 的类型正是 `int (*)[4]`
int quad[4] = {7, 8, 9, 10};
int (*pquad)[4] = &quad;

// 3) 字符数组的**取址**形（不是衰减形，见文件头反向件）
char text[4] = {'a', 'b', 'c', 0};
char (*ptext)[4] = &text;

// 4) 括号组之后连吃两串后缀 `[2][3]`，且**元本身是指针**
int *pgrid[2][3];
int *(*pq)[2][3] = &pgrid;

// 5) 元是指针的单维数组：`char *(*tab)[4]`
char *slots[4];
char *(*ptab)[4] = &slots;

// 6) typedef 那一臂（修前已绿，进本页当回归格）
typedef int (*pair2)[2];
pair2 make_pair (int *base) { return (pair2) base; }

// 7) 括号组里是数组：`int (*fns[3])(void)` = 三枚指向函数的指针
int seven (void) { return 7; }
int eight (void) { return 8; }
int nine (void) { return 9; }
int (*fns[3]) (void);

// 8) 零上界元：g++ 收 `int (*zero)[0];`，尺寸是指针宽 ——
//    量得出「后缀没被折成数组对象」
int (*zero)[0];

// 8b) 既有形状（修前就绿，进本页当回归格）：括号组之后接**参数表**的两条臂 ——
//     全局 `int (*gcb)(void)` 与形参 `int (*cb)(int)`。本站只加 `[` 那一支，`(` 那一支不许动。
int call_twice (int (*cb) (int));
int twice (int x) { return x * 2; }
int call_twice (int (*cb) (int)) { return cb (21); }
int (*gcb) (void) = seven;

// 9) 类成员位：`int (*pm)[2][3]`（修前整条成员声明落到 `unparsable class member declaration`）
struct Holder {
  int store[2][3];
  int (*pm)[2][3];
  Holder () {
    for (int i = 0; i < 2; i++) {
      for (int j = 0; j < 3; j++) store[i][j] = i * 3 + j;
    }
    pm = &store;           // `int (*)[2][3]`：二维数组的**取址**形（衰减形 `store` 是 `int (*)[3]`）
  }
  int corner () { return (*pm)[1][2]; }
};

// 反向件（本站未建模，硬拒而不是错类型）：`int (*bad)[];` 的省略边界要靠初始化式推出，
// 声明符位给不出 —— g++ 收，dcc 交 `括号声明符组之后那一串数组维建模不了`。这一形与
// `int (*f(void))[3];`（函数**返回**指向数组的指针）一起登记在账本里，不在本页。

int main () {
  printf ("(row_sum %d) ", row_sum (grid, 2));

  (*pquad)[0] = 70;
  printf ("(pquad %d %d) ", quad[0], (*pquad)[3]);

  (*ptext)[1] = 'z';
  printf ("(ptext %c %c) ", text[1], (*ptext)[2]);

  int a = 5;
  int b = 6;
  pgrid[0][0] = &a;
  pgrid[1][2] = &b;
  pq = &pgrid;
  *(*pq)[1][2] = 33;
  printf ("(pq %d %d %d) ", b, a, (int) sizeof (pgrid));

  slots[0] = text;
  slots[1] = text + 2;
  slots[2] = 0;
  printf ("(ptab %c %c %d) ", *(*ptab)[0], *(*ptab)[1], (int) sizeof (slots));

  int base[2] = {11, 12};
  pair2 pr = make_pair (base);
  printf ("(typedef_pair %d %d) ", (*pr)[0], (*pr)[1]);

  fns[0] = seven;
  fns[1] = eight;
  fns[2] = nine;
  printf ("(fn_array %d %d %d) ", fns[0] (), (*fns[1]) (), (fns[2]) ());

  printf ("(unbound %d) ", (int) sizeof (zero));

  // 局部位（修前 `p` 根本没被登记：整条走表达式路径）
  int rowb[3] = {1, 2, 3};
  int (*lp)[3] = &rowb;
  (*lp)[2] = 30;
  printf ("(local %d %d) ", rowb[2], (int) sizeof (rowb));

  // 成员位
  Holder h;
  printf ("(member %d) ", h.corner());

  printf ("(fnptr_param %d) ", call_twice (twice));
  printf ("(fnptr_global %d) ", gcb ());
  printf ("\n");
  return 0;
}
