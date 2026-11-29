// D529 [array.subscript]/1: **下标的基数自己是数组类型时，array-to-pointer 退化要的是首元素的
// 地址，不是聚合值**。`subscript_base_value` 之前对**复合左值**基数 (`gh.arr`、二维里那一格
// `gb2 [1]`、`hp->arr`、`rr.arr`、`frh ().arr`) 走 `lower_value` —— 那一圈交回的是一份
// **栈上副本** (objdump: `rep movsq (%rsi),(%rdi)` 把整块数组复制过去)。读是对的 (副本里躺着
// 同一批字节)，坏在**任何改写都落在副本里**：`rc=0`、无诊断、内存那一格纹丝不动 = 静默丢写。
//
// 修前逐形实测 (两侧都 rc=0，只有内存那一格不一样；探针 `/tmp/d529` h01..h25):
//   gh.arr [1] += 5;  读回                g++ 5     修前 0     (h01)
//   ++has.arr [1]     交出 1 而内存仍 0    g++ 1/1   修前 1/0   (h02 —— 结果对、存储丢)
//   has.arr [1]--     交出 9 而内存仍 9    g++ 9/8   修前 9/9   (h03)
//   objs [0].bag [1] += 5  数组元素里的成员数组  g++ 16  修前 11  (h05)
//   gb2 [1] [2] += 5  **具名全局二维数组**  g++ 10    修前 5     (h08)
//   h.arr [1] += 5    自动存储对象         g++ 12    修前 7     (h09)
//   hp->arr [1] += 5  指针基数            g++ 8     修前 3     (h10)
//   rr.arr [1] += 5   引用到对象的基数      g++ 10    修前 5     (h20)
//   frh ().arr [1] += 5 返回引用的调用     g++ 10    修前 5     (h17)
//   gm.g [1] [2] += 5 二维成员数组         g++ 10    修前 5     (h18)
//   ghs [0].arr [1] += 5                  g++ 10    修前 5     (h19)
//   for (i) gh.arr [i] += 10              g++ 10 10 10  修前 0 0 0              (h13)
//   int v = (gh.arr [1] += 5)             g++ 10/10 修前 10/5  (h15 —— 结果对、存储丢)
// ⇒ 修法是**换轨到既有的地址真源** `lower_object_lvalue_addr` (与 `D524`/`D525` 的地址轨同一座)，
//   不新建第二座发射体。具名数组变量 (`Local`/`Global`) 那一带本来就退化出地址 (对照格
//   `garr [1] += 5` = `10` ✓)，本站不动它 —— 已绿而没坏的一格换了只会让语料字节漂移，
//   没有读数可换 (`R` 行钉住它)。
//
// 本站同时**收回 `D525` 的第四道界**。那道界说的是「基数按聚合值物化 ⇒ 不许把元素地址交付出去」，
// 根修掉之后它就变成「问」与「做」分岔，于是整条删除，下标臂改问 `FieldAccess` 臂已在用的那一座
// 「基数自己交不交得出地址」。P/Q/Y/Z 四行钉的就是这一格 —— `D525` 站登记它们是**界外**：
//   ref_set (gh.arr [i] = 7)    g++ 107   `D525` 站交出 7
//   ref_set (gb2 [1] [2] = 7)   g++ 107   同句 (二维基数)
//   ref_set (yy.arr [2] += 5)   g++ 111   复合赋值的结果同样换成那一格对象
//
// 本站不许动的对照格 (修前就对):
//   S 行 = 纯赋值不读回 (`IndexStore` 那一圈本来就是直接算目的地址，没有副本)；
//   T 行 = 先取元素地址再写 (`&gh.arr [1]`，`D35` 那一圈)；
//   U 行 = 数组元素里的**标量**成员 (基数不是数组类型，`D525` 的账)；
//   V 行 = 同一格两次取地址是同一枚地址 (基数只求一次，`D521` 那条轴不许被本站打回)；
//   W 行 = 读与写落在不同元素；X 行 = 链式赋值两个左侧同一格 (`D508`/`D525` 的值面)；
//   Z 行 = 结构体数组元素里的成员数组，赋值结果按地址交付之后 `objs [1].bag [1]` 仍是那一格。
#include <cstdio>

struct NB { int v; };
struct Box { NB m; int cnt; int bag[3]; };
struct HA { int arr[4]; };
struct HB { int g[2][3]; };

HA ra, rb, rc, gpa, rro, frh_obj, mm, nn, oo, pp, ss, tt, va, ww, xb, yy;
HA ghs[2];
Box objs[2];
Box zb;
HB gm;
HA* hp;
int garr[4];
int gb2[2][3];
int gb2q[2][3];

HA& frh() { return frh_obj; }

void ref_set(int& x) { x = x + 100; }

int main() {
  // A: 成员数组的复合赋值 —— 修前整块复制到栈上，写落在副本里。
  ra.arr[1] = 0;
  ra.arr[1] += 5;
  printf("A %d\n", ra.arr[1]);
  // B: 前缀自增 —— 结果那一格一直是对的，坏的是内存那一格。
  // (先存进具名变量再打印：`printf ("%d", ++m.arr [1], m.arr [1])` 两个实参之间无顺序，
  //  g++ 恰好从右往左求值会读出递增**之前**的 `0` —— 同一件事在 `D511`/`D512` 各骗过一次。)
  int b = ++rb.arr[1];
  printf("B %d %d\n", b, rb.arr[1]);
  // C: 后缀自减 —— 交回旧值，内存要留下新值。
  rc.arr[1] = 9;
  int c = rc.arr[1]--;
  printf("C %d %d\n", c, rc.arr[1]);
  // D: 数组元素里的成员数组。
  objs[0].bag[1] = 11;
  objs[0].bag[1] += 5;
  printf("D %d\n", objs[0].bag[1]);
  // E: 具名全局二维数组里那一格 (基数 `gb2 [1]` 自己就是数组类型)。
  gb2[1][2] = 102;
  gb2[1][2] += 5;
  printf("E %d\n", gb2[1][2]);
  // F: 自动存储对象的成员数组。
  HA h;
  h.arr[1] = 7;
  h.arr[1] += 5;
  printf("F %d\n", h.arr[1]);
  // G: 指针基数 `hp->arr`。
  gpa.arr[2] = 3;
  hp = &gpa;
  hp->arr[2] += 5;
  printf("G %d\n", gpa.arr[2]);
  // H: 引用到对象的基数。
  rro.arr[3] = 1;
  HA& rr = rro;
  rr.arr[3] += 4;
  printf("H %d\n", rro.arr[3]);
  // I: 返回引用的调用当基数。
  frh_obj.arr[0] = 1;
  frh().arr[0] += 5;
  printf("I %d\n", frh_obj.arr[0]);
  // J: 二维成员数组。
  gm.g[1][2] += 5;
  printf("J %d\n", gm.g[1][2]);
  // K: 结构体数组元素里的成员数组。
  ghs[0].arr[1] = 2;
  ghs[0].arr[1] += 5;
  printf("K %d\n", ghs[0].arr[1]);
  // L: 循环里的下标基数 (每轮重新物化一次副本 = 修前整批丢写)。
  for (int i = 0; i < 3; i++) ghs[i].arr[1] += 10;
  printf("L %d %d %d\n", ghs[0].arr[1], ghs[1].arr[1], ghs[2].arr[1]);
  // M: 循环写满整枚成员数组再逐格读回。
  for (int i = 0; i < 4; i++) mm.arr[i] = i;
  for (int i = 0; i < 4; i++) mm.arr[i] += 100;
  printf("M %d %d %d %d\n", mm.arr[0], mm.arr[1], mm.arr[2], mm.arr[3]);
  // N: 赋值结果按值再用 —— 结果与内存必须是同一格。
  nn.arr[1] = 5;
  int n = (nn.arr[1] += 5);
  printf("N %d %d\n", n, nn.arr[1]);
  // O: 结果再用一次 (先存进具名变量，避开实参求值的无顺序)。
  oo.arr[1] = 1;
  int o = (oo.arr[1] += 5);
  printf("O %d %d\n", o + oo.arr[1], oo.arr[1]);
  // P: `D525` 的界外那一格 —— 收回那道界之后赋值结果就是那一格对象。
  pp.arr[1] = 7;
  ref_set(pp.arr[1] = 7);
  printf("P %d %d\n", pp.arr[1], pp.arr[2]);
  // Q: 同一形换成二维基数。
  gb2q[1][2] = 7;
  ref_set(gb2q[1][2] = 7);
  printf("Q %d\n", gb2q[1][2]);
  // R: 对照格 —— 具名数组当基数 (走原来那条退化，本站不动)。
  garr[1] = 7;
  ref_set(garr[1] = 7);
  printf("R %d\n", garr[1]);
  // S: 对照格 —— 纯赋值不读回。
  ss.arr[1] = 300;
  printf("S %d\n", ss.arr[1]);
  // T: 对照格 —— 先取元素地址再写。
  tt.arr[1] = 4;
  int* p = &tt.arr[1];
  *p += 5;
  printf("T %d\n", tt.arr[1]);
  // U: 对照格 —— 数组元素里的标量成员 (基数不是数组类型)。
  objs[1].m.v = 6;
  objs[1].m.v += 5;
  printf("U %d\n", objs[1].m.v);
  // V: 对照格 —— 同一格两次取地址是同一枚地址，写从一个地址进去、从另一个读出来。
  va.arr[1] = 20;
  int* q1 = &va.arr[1];
  int* q2 = &va.arr[1];
  *q1 += 5;
  printf("V %d %d\n", *q2, va.arr[1]);
  // W: 对照格 —— 读与写落在不同元素。
  ww.arr[2] = 40;
  ww.arr[1] = ww.arr[2] + 1;
  printf("W %d %d\n", ww.arr[1], ww.arr[2]);
  // X: 对照格 —— 链式赋值两个左侧同一格。
  int x = (xb.arr[1] = xb.arr[2] = 7);
  printf("X %d %d %d\n", x, xb.arr[1], xb.arr[2]);
  // Y: 复合赋值的结果也是那一格对象 (`D525` 的同一问，基数换成成员数组)。
  yy.arr[2] = 6;
  ref_set(yy.arr[2] += 5);
  printf("Y %d\n", yy.arr[2]);
  // Z: 结构体数组元素里的成员数组，赋值结果按地址交付之后仍是那一格。
  zb.bag[1] = 7;
  ref_set(zb.bag[1] = 7);
  printf("Z %d\n", zb.bag[1]);
  return 0;
}
