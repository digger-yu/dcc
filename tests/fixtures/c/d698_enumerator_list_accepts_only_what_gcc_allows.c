/* D698 [C11 6.7.2.2 × 枚数列表的文法]：gcc 在那一串上停在两位 —— 等一枚 identifier（名字位），
 * 或等 `,`/`}`（第二步）。句子主干跟着换，`before` 后面接的是**那一枚 token 的写法**（四档：
 * `numeric constant` / `string constant` 不带引号、`'a'` 带直引号、关键字与 identifier 带弯引号、
 * 标点与 `...` 再补一枚 ` token`）；EOF 时不换 descriptor 而换句尾（`… at end of input`）。
 * 修前两族全是**红线**：顶层的逗号被整枚跳过（`enum E { , };` 收下并写出 `.o`，枚举集合里
 * 凭空少一枚），「没有逗号」被当成下一枚枚数（`enum E { A B };` 收下并写出 `.o`，凭空多一枚）。
 * 实测 102 形（`.work_tmp/st_d698/b/c1.sh`+`c2.sh`，同一把尺在两棵树上各量一遍）：修前
 * **24 形红线** + 15 形同侧不同句 ⇒ 修后 97 形 SAME、残 5 形逐形数得出归属。
 * 一格按实测划在发射器上：**一位一枚枚举体只交第一句**（`{ , , }`、`{ A ; B ; }`、
 * `{ 1 2 , 3 4 }` 各一句，而两枚分开的体各交一句 ⇒ 账记在体上不记在文件上）；
 * 体停在 EOF 上时调用方不补「缺 `}`」那一句（gcc 也只一句）。
 * 与 `D690` 的接口按实测划清：本站那座用的是「这一枚 token 不是 identifier」，
 * 而空枚举那一形（`{` 之后紧跟 `}`）仍只归 `D690` 那一句 ⇒ 拿「列表为空」当分界就抢答了。
 * 已知残差四格：枚数的**值**不是整型常量（`A = "s"` ⇒ gcc 交 `enumerator value for ‘A’ is not an
 * integer constant` 而本站收下，红线 ⇒ 界外 `D706`，与 `D691` 的「宽度不是整型常量」同族）；
 * 表达式位的 descriptor（`A = ,` ⇒ `expected expression before ‘,…’ token`）与重复枚数那一句
 * （`redeclaration of enumerator ‘A’`）⇒ 界外 `D707`；多字符常量那一枚 gcc 打的是**值**
 * （`'\x6162'`）⇒ 界外 `D707`；`enum E { , ;` 那一形本站比 gcc 多交一句 ⇒ 既有登记 `D697`。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：普通枚数、显式值、自参照值、GNU 尾逗号、负值、
 * 转型与 `sizeof` 做值、下划线/数字开头的名字、类里的枚举、typedef 折出来的枚举、
 * 枚数拿去做 case 与初始化。反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (A 0) (B 1) (C 7) (D 8) (E2 -3) (F 100) (G 16) (H 65) (I 0) (last 2) (n 101) (sw 2) (td 8)
 */
#include <stdio.h>

/* 1) 普通串 + 显式值 + 自参照（下一枚引用前一枚）+ GNU 的尾逗号 */
enum Plain { A0, B0, C0 = 7, D0, };
/* 2) 负值、转型做值、sizeof 做值（都还是整型常量表达式） */
enum Vals { V_NEG = -3, V_CAST = (int) 65, V_SIZE = sizeof(int) * 4 };
/* 3) 名字形状：下划线、双下划线、字母后带数字 */
enum Names { _u1, __u2, X9 = 100 };
/* 4) 一枚只有名字的枚举（`{ X }` 与 `{ X, }` 都合法 —— 尾逗号不是「名字位的逗号」）*/
enum One { ONE, };
/* 5) 类里的枚数与 typedef 折出来的枚数 */
struct Holder { enum Inner { IN_A, IN_B = 2 } in; };
typedef enum Td { TD_X, TD_Y, TD_Z = 8 } Td;

/* 6) 枚数拿去做 case 标签与初始化式（真写法：文法问的是列表，不是用途）*/
static int switch_on (int k) {
  switch (k) {
    case A0: return 1;
    case C0: return 2;
    default: return 3;
  }
}

int main (void) {
  enum Plain p = D0;
  enum Vals v;
  v = V_CAST;
  struct Holder h;
  h.in = IN_B;
  Td t = TD_Z;
  int n = _u1 + __u2 + X9;
  printf ("(A %d) (B %d) (C %d) (D %d) (E2 %d) (F %d) (G %d) (H %d) (I %d) (last %d) (n %d) (sw %d) (td %d)\n",
          A0, B0, C0, p, V_NEG, X9, (int) V_SIZE, v, (int) ONE,
          switch_on (C0), n, (int) h.in, (int) t);
  return 0;
}
