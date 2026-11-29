// D525 [expr.ass]/1: **赋值 (含复合赋值) 的结果也是左侧那枚 lvalue**。后半句对**标量**同样
// 成立 —— 「`Operand` 装得下它的值、装不下它的身份」。`D508` 只收了「交回写进去的那一枚值」,
// 于是被非 const 左值引用形参接走时, 被调方写回的是那份**拷贝**, 调用方那一格纹丝不动。
//
// 修前逐形实测 (两侧都 rc=0, 值面「看着对」, 坏在被调方的写整个丢掉):
//   ref_set (gnb.v = 7);    字段          g++ 107   修前 7
//   ref_set (gi = 7);       命名作用域标量 g++ 107   修前 7
//   ref_set (arr [i] = 7);  元素          g++ 107   修前 7
//   ref_set (*ip = 7);      解引用         g++ 107   修前 7
//   ref_set (gi += 3);      复合赋值       g++ 108   修前 8
//   ref_set (arr [0] = gi); (台账原读数)   g++ `A 5 B 105`  修前 `A 5 B 5`
//   S::s = 7 (静态数据成员)  g++ 107        修前 7
// ⇒ 四条存储臂 (字段 / 元素 / 解引用 / 命名存储) 与 `D524` 共用同一问
//   (`object_addr_deliverable_shape` + `scalar_object_is_addr_deliverable`), 各臂只在它为真时
//   改交**已经求过一次的那一枚**目的地址 —— 问与做不许分岔 (`D511` 立的那条纪律)。
//
// 本站不许动的对照格 (修前就对):
//   K 行 = 普通赋值的结果按值再用 (`D508` 的账), 地址交付之后值语境补的那次 `Load` 必须
//     交出同一个数 (L 行同时钉住「链式 `gi = gnb.v = 3`」两侧都对);
//   M 行 = 位域赋值的结果 (回读的那一枚, `D512` 的账) —— 位域**没有**可寻址的存储, 由同一问
//     按布局表挡在地址交付那一支之外;
//   N 行 = 定序 [expr.ass]/1「E2 先于 E1」: `arr [0] = gs ()` 里 `gs` 把 `arr [0]` 写成 90
//     再返回 5, 两侧都是 5 (改成地址交付没把那次存挪位);
//   P 行 = 基数带副作用的成员赋值只求一次 (`D521` 那条轴没被本站打回);
//   Q/R 行 = 上一站 `D524` 的前缀结果 (`ref_set (++gi)` / `ref_set (++gnb.v)`)。
//
// 本站**没有**闭合的格 (按实测登记, 各有各的根因):
//   `int loc = 5; ref_set (loc = 7);` 仍交出 `7` 而 g++ `107` —— 具名自动存储局部是纯 SSA
//     版本重绑定, 没有地址可交, 记在 `D515`;
//   `&(gnb.v = 7)` 仍硬拒 `address of complex expression` (g++ 收) —— 那是 `lower_address_of`
//     另一座函数的 `_` 臂, 记在 `D518`;
//   `(gnb.v = 7) = 9` 仍硬拒 `assignment to lvalue kind: "Assign"` (g++ 收) —— 左侧本身是一枚
//     赋值结果时 `lower_assign` 的派发不认识它, 与 `D514` 同根;
//   `ref_set (vl = 7)` (volatile 格) 与 `ref_set (gm.a = 300)` (位域) 被**过收**而 g++ 都 REJ
//     (`discards qualifiers` / `to a value of type 'unsigned int'`) —— 引用绑定的类型 / cv
//     可行性, 记在 `D526`; 值面对不对都不改变「不合式的程序交出了能跑的 `.o`」这条结论;
//   `ref_set (gh.arr [i] = 7)` (基数是**数组类型的成员访问**) 仍按值交付 —— 本站把这一形**收回**
//     地址轨: 本站第一版给它交元素地址时, 那条多发的 `Cast` 让 SSA 重建把整个数组 `rep movsq`
//     到栈上, `gh.arr [i] = 300 + i` 之后读出 `0` 而 g++ `301` (静默丢写 = 红线)。`Y` 行钉的正是
//     「收回之后写不再落进副本」, 而 `D529` 记的是那一形真正的根 (同一枚基数被 `IndexLoad`
//     与 `IndexStore` 共用时同样复制, `++gh.arr [1]` 今天仍交出 `0` 而 g++ `1`)。
#include <cstdio>

struct NB { int v; unsigned bf : 3; int w; };
struct Box { NB m; int cnt; };
struct MM { unsigned a : 3; unsigned b : 3; unsigned c : 2; };
struct S { static int s; };
struct Pair { int a; int b; };
struct HA { int arr[4]; };
struct Q { int w; int v; };

NB gnb;
Box gbx;
MM gm;
int gi = 5;
int arr[3];
int ic = 0;
int *ip;
static int sl = 5;
double gd;
char gch;
bool gflag;
int S::s = 2;
Pair pr;
HA gh;
int garr[4];
int gb2[2][3];
Q gobj;

Q& gqr () { return gobj; }

Box *gb () { ic++; return &gbx; }
int gs () { arr[0] = 90; return 5; }

void ref_set (int& x) { x = x + 100; }
void ref_dbl (double& x) { x = x + 0.5; }
void ref_ch (char& x) { x = 'B'; }
void ref_ptr (int*& x) { *x = 42; }
void ref_bool (bool& x) { x = false; }
int by_val (int x) { return x; }

int main () {
  gnb.v = 5; gnb.w = 6;
  ref_set (gnb.v = 7);
  int a = gnb.v;
  printf ("A %d %d\n", a, gnb.w);               // 字段: 被调方写穿那一格 107 6

  gnb.v = 5;
  ref_set (gnb.v += 3);
  int b = gnb.v;
  printf ("B %d\n", b);                         // 字段复合赋值: 108

  gi = 5;
  ref_set (gi = 7);
  int c = gi;
  printf ("C %d\n", c);                         // 命名作用域标量: 107

  gi = 5;
  ref_set (gi += 3);
  int d = gi;
  printf ("D %d\n", d);                         // 命名作用域复合赋值: 108

  arr[0] = 1; arr[1] = 2; arr[2] = 3;
  int i = 1;
  ref_set (arr [i ++] = 7);
  printf ("E %d %d %d %d\n", arr [0], arr [1], arr [2], i);   // 元素 + 下标副作用: 1 107 3 2

  gi = 1; ip = &gi;
  ref_set (*ip = 7);
  int f = gi;
  printf ("F %d\n", f);                         // 解引用: 107

  int z = 1;
  int *zp = &z;
  ref_set (*zp += 5);
  int g = z;
  printf ("G %d\n", g);                         // 解引用复合赋值: 106

  S::s = 2;
  ref_set (S::s = 7);
  int h = S::s;
  printf ("H %d\n", h);                         // 静态数据成员: 107

  sl = 5;
  ref_set (sl += 3);
  int j = sl;
  printf ("J %d\n", j);                         // 内部链接静态存储: 108

  arr[0] = 1; gi = 5;
  ref_set (arr [0] = gi);
  printf ("K %d %d\n", arr [0], gi);            // 台账原读数: 105 5

  gnb.v = 5;
  int m1 = (gnb.v = 7) + 1;
  int m2 = by_val (gnb.v = 2);
  int m3; m3 = (gnb.v = 8);
  printf ("L %d %d %d %d\n", m1, m2, m3, gnb.v);   // 值语境补的那次 Load: 8 2 8 8

  gi = 5; gnb.v = 5;
  gi = gnb.v = 3;
  printf ("M %d %d\n", gi, gnb.v);              // 链式赋值: 3 3

  gi = 5; gnb.v = 5;
  ref_set (gi = gnb.v = 3);
  printf ("N %d %d\n", gi, gnb.v);              // 链式 + 引用形参: 103 3

  gm.a = 1; gm.b = 2;
  int o1 = (gm.a = 300);
  printf ("O %d %d\n", o1, gm.b);               // 位域赋值结果 = 回读的那一枚 4 2

  arr[0] = 1;
  int p1 = (arr [0] = gs ());
  printf ("P %d %d\n", p1, arr [0]);            // E2 先于 E1: 5 5

  gbx.m.v = 5; gbx.cnt = 0; ic = 0;
  ref_set (gb ()->m.v = 7);
  printf ("Q %d %d %d\n", gbx.m.v, gbx.cnt, ic);   // 基数只求一次: 107 0 1

  gi = 5;
  ref_set (++gi);
  int r1 = gi;
  printf ("R %d\n", r1);                        // `D524` 的前缀结果: 106

  pr.a = 5; pr.b = 7;
  ref_set (pr.a = 6);
  printf ("S %d %d\n", pr.a, pr.b);             // 另一枚字段 + 邻位不动: 106 7

  gd = 1.5;
  double& rd = (gd = 2.0);
  ref_dbl (rd);
  int t1 = (int) (gd * 10);
  printf ("T %d\n", t1);                        // double 那一格: 2.5 -> 25 (绑到拷贝则是 20)

  gch = 'A';
  char& rc = (gch = 'C');
  ref_ch (rc);
  int t2 = gch;
  printf ("U %d\n", t2);                        // char 那一格: 66

  gi = 1; ip = &arr [1]; arr [1] = 9;
  int*& rp = (ip = &gi);
  ref_ptr (rp);
  printf ("V %d %d\n", gi, arr [1]);            // 指针那一格: 42 9

  gflag = true;
  bool& rb = (gflag = true);
  ref_bool (rb);
  int t3 = (int) gflag;
  printf ("W %d\n", t3);                        // bool 那一格: 0

  gnb.v = 5; gnb.w = 6;
  ref_set (gnb.w = (gnb.v = 7));
  printf ("X %d %d\n", gnb.v, gnb.w);           // 右侧是一枚赋值结果: 7 107

  for (int i = 0; i < 4; i++) { garr[i] = 300 + i; gh.arr [i] = 400 + i; }
  int y1 = garr[1];
  int y2 = gh.arr[1];                            // 数组类型的成员访问作下标基数 (`D529` 的界)
  printf ("Y %d %d\n", y1, y2);                  // 本站把这一形收回地址轨, 写不再落进副本: 301 401

  gobj.w = 1;
  ref_set (gqr ().w = 7);                        // 基数是一枚**引用** (`Q&`): 它的 ABI 表示就是地址
  int z1 = gobj.w;
  printf ("Z %d\n", z1);                         // 被调方写穿 `gobj.w`: 107

  for (int i = 0; i < 2; i++)
    for (int j = 0; j < 3; j++) gb2 [i][j] = i * 10 + j;
  gb2[1][2] = 77;                                // 基数是**嵌套元素** (`gb2 [1]` 本身是数组): 同一道界
  int aa1 = gb2[1][2];
  int aa2 = gb2[0][1];
  printf ("AA %d %d\n", aa1, aa2);               // 写落进对象而不是栈上副本: 77 1
  return 0;
}
