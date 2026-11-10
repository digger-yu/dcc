/* D95 —— 括号声明符带数组后缀：`int (row)[3]`。
   每条观察都 printf 出来，由 tests/integration/c_lang.rs 逐档与 gcc 对照。

   起点：设计器里 `(名字)` 之后只允许**一个**后缀，且那唯一的一支只认 `(参数)`，
   于是 `int (row)[3]` 在 LBracket 处当场炸 `error[E0001]: expected ')', got LBracket`
   （实测），而 gcc 收下并把它当普通的 `int row[3]`。这不是「少写一个括号」的边角：
   `void (callme)(int (row)[3])` 这类「函数名带括号 + 参数是数组」的写法在 C 里合法，
   旧写法连解析都过不去，谈不上后面的类型。

   判据为什么落在 `sizeof` 与衰减上：后缀被丢掉时最常见的形态是「声明符解析成功但
   类型记成指针」，那种错只会从 `sizeof` 与下标宽度里露出来 —— 所以 A/B/C 三行同时
   钉住「数组对象的 `sizeof` 是元素总宽」和「参数带数组后缀时 `sizeof` 是指针宽
   （C11 6.7.6.3/7 衰减）」两侧。少一侧就是单向绿。

   覆盖面：文件作用域对象、双层括号、多重后缀（`[3][2]`）、名字带括号的函数、
   数组参数（衰减：具维 `int (row)[3]` 与空维 `int (row)[]`）、多维数组参数
   （只剥最外层）、取址成 `int (*)[2]` 后的二次下标、typedef 出来的数组类型
   （含 `T *(N)[3]` 与它的非括号对照）、由另一份括号数组供的索引（与 D94 的
   下标判据交叉）、`garr + 1` 的衰减算术。 */

#include <stdio.h>

int (garr)[3] = {7, 8, 9};
static int ((gnest))[4] = {1, 2, 3, 4};
int (many)[3][2] = {{1, 2}, {3, 4}, {5, 6}};

typedef int (TA)[2];
TA tarr = {21, 22};
/* 括号 + 数组后缀与 `*` 的结合顺序：`T *(N)[3]` ≡ `T *N[3]`，是「3 个指针」
   （宽 24），不是「指向 3 元素数组的指针」（宽 8）。非括号形式当对照。 */
typedef int *(TP)[3];
typedef int *TPplain[3];

static int (sq)[2][3] = {{1, 2, 3}, {4, 5, 6}};

int rowparam(int (row)[3]) { return row[1] + (int)sizeof(row); }

/* 多维数组参数只剥最外层：`int (mm)[2][3]` 的调整后类型是 `int (*)[3]`（宽 8）。 */
int pm2param(int (mm)[2][3]) { return mm[1][2] + (int)sizeof(mm); }

/* 空维度参数 `int (row)[]` 同样衰减成指针；写回全局，读数才不依赖未初始化值。 */
int gpe = 0;
void peparam(int (row)[]) { gpe = row[0] + row[1] + (int)sizeof(row); }

void (callme)(int (row)[3]);
void (callme)(int (row)[3])
{
  row[0] = 100;
  printf("D %d %d %d\n", row[0], (int)sizeof(row), (int)sizeof(*row));
}

int main(void)
{
  int (loc)[2] = {5, 6};
  int (*p)[2] = &loc;

  /* 数组对象的 sizeof 是元素总宽，不是 8。 */
  printf("A %d %d %d %d\n", garr[0], garr[2], (int)sizeof(garr), (int)sizeof(gnest));
  /* 块作用域括号数组 + 它的指针形态（`sizeof p` 才是 8）。 */
  printf("B %d %d %d %d\n", loc[1], (*p)[1], (int)sizeof(loc), (int)sizeof(p));
  /* 多重后缀：`many` 是 3×2，`many[2][1]` = 6。 */
  printf("C %d %d\n", many[2][1], (int)sizeof(many));
  callme(garr);
  /* 参数衰减：`row` 是指针，`sizeof row` = 8，`sizeof *row` = 4；
     row[1] = garr[1] = 8 ⇒ 返回 8 + 8 = 16。 */
  printf("E %d\n", rowparam(garr));
  /* typedef 出来的数组类型（后缀在 typedef 里，用法侧仍是普通数组）。 */
  printf("F %d %d\n", tarr[1], (int)sizeof(tarr));
  /* 索引由另一份括号数组提供（与 D94 的下标判据交叉）。 */
  printf("G %d %d\n", garr[gnest[1]], *(garr + 1));
  /* callme 改过 garr[0]，读数才证明参数确实是同一个对象而非副本。 */
  printf("H %d\n", garr[0]);
  /* typedef 的括号形式与非括号形式必须同解：3 个 int* 是 24，不是 8。 */
  printf("I %d %d %d\n", (int)sizeof(TP), (int)sizeof(TPplain), (int)sizeof(TA));
  /* 多维数组参数（2×3 传进 `int (mm)[2][3]`）：sq[1][2] = 6，参数宽 8。 */
  printf("J %d\n", pm2param(sq));
  /* 空维度括号参数：tarr = {21, 22} 传进 `int (row)[]`，指针宽 8 ⇒ 51。 */
  peparam(tarr);
  printf("K %d\n", gpe);
  return 0;
}
