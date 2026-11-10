// D524 [expr.pre.incdec]/1: **前缀自增/自减的结果是操作数那枚对象** (一枚 lvalue)。
// 标量的结果 `Operand` 装得下它的值、装不下它的身份 —— 被引用形参接走时, 被调方写回的必须
// 是「那一格」, 而不是那份拷贝。
//
// 修前逐形实测 (两侧都 rc=0, 值面「看着对」, 坏在被调方的写整个丢掉):
//   ref_set (++gnb.v);   字段          g++ `S 106 / A 106`   修前 `S 106 / A 6`
//   ref_set (--gi);      命名作用域标量 g++ `S 104 / A 104`   修前 `S 104 / A 4`
//   ref_set (++arr [i]); 元素          g++ `S 106 / A 106`   修前 `S 106 / A 6`
//   ref_set (++*ip);     解引用         g++ `S 106 / A 106`   修前 `S 106 / A 6`
//   int a = (ref_set (++gnb.v), gnb.v);  g++ 106              修前 6
// ⇒ 交回的是「那一格的地址」而不是那枚数: 生产侧 (`lower_incdec_*`) 与使用点
//   (`node_is_object_addr_result`) 共用同一问 `prefix_result_delivers_object_addr`。
//   地址从**已经求过一次的基数**算出 (`field_addr_from_obj` / `byte_addr_of_element`),
//   不重降基数 —— 那是 `D521` 刚收掉的那条轴, 本夹具的 H 行用调用计数器钉住它。
//
// 修前就对、不许动的对照格:
//   G 行 = 后缀 `v ++` 交回旧值 ([expr.post.incdec]/1 的 prvalue), 值面本来就对;
//   I 行 = `volatile` 格的前缀结果按值再用 (走一次 Load, 不多发可见访问);
//   J 行 = 位域的前缀结果 (位宽在存储侧, 交回的是回读的那一枚 —— 位域**没有**可寻址的存储,
//        所以它不在地址交付那一支, 由 `prefix_result_delivers_object_addr` 按布局表挡掉);
//   K 行 = 前缀结果按值再用 (`* 2`);
//   F 行 = 普通赋值的结果按值 (D508)。
//
// 本站**没有**闭合的格 (按实测另立 / 改记):
//   `ref_set (++loc)` (具名自动存储局部) 仍交出 `6` 而 g++ `106` —— 那一支的局部是纯 SSA
//     版本重绑定, 没有地址可交, 记在 `D515` 那条「具名局部的身份」轴上;
//   `ref_set (gi = 7)` / `ref_set (gnb.v = 7)` / `ref_set (arr [i] = 7)` 仍交出 `7` 而 g++
//     `107` —— 赋值结果的同一格, 按实测另立 `D525`;
//   `ref_set (++gnb.bf)` 与 `ref_set (++vl)` 被过收而 g++ 都 REJ —— 那是引用绑定的**类型 /
//     限定符**可行性 (`to a value of type ‘unsigned int’` / `discards qualifiers`),
//     与本站的价值类别 (value category) 那一问不同, 按实测另立 `D526`。
#include <cstdio>

struct NB { int v; unsigned bf : 3; };
struct Box { NB m; int cnt; };
struct Pair { int a; int b; };

NB gnb;
NB gnb2;
Box gbx;
int gi = 5;
int arr[3];
int ic = 0;
volatile int vl = 5;
int *ip;
Pair pr;

Box *gb () { ic++; return &gbx; }

void ref_set (int& x) { x = x + 100; }
int by_val (int x) { return x; }

int main () {
  gnb.v = 5;
  ref_set (++gnb.v);
  int a = gnb.v;
  printf ("A %d\n", a);                         // 字段: 被调方写穿那一格 106

  gnb2.v = 5;
  int b = (ref_set (++gnb2.v), gnb2.v);
  printf ("B %d\n", b);                         // 同一形在逗号式里: 106

  gi = 5;
  ref_set (--gi);
  int c = gi;
  printf ("C %d\n", c);                         // 命名作用域标量: 104

  arr[0] = 5; arr[1] = 5; arr[2] = 5;
  int i = 1;
  ref_set (++arr [i]);
  int d = arr[1];
  printf ("D %d %d\n", d, arr [0]);             // 元素: 106 5

  int loc5 = 5;
  ip = &loc5;
  ref_set (++*ip);
  int e = loc5;
  printf ("E %d\n", e);                         // 解引用: 106

  gnb.v = 5;
  int f = (gnb.v = 9) + 1;
  printf ("F %d %d\n", f, gnb.v);               // 赋值结果按值 (D508 的控制): 10 9

  gnb.v = 5;
  int g = gnb.v ++;
  int g2 = gnb.v;
  printf ("G %d %d\n", g, g2);                  // 后缀交回旧值: 5 6

  vl = 5;
  int h = ++vl;
  int h2 = vl;
  printf ("H %d %d\n", h, h2);                  // volatile 前缀按值再用: 6 6

  gnb.bf = 2;
  int j = ++gnb.bf;
  int j2 = gnb.bf;
  printf ("J %d %d\n", j, j2);                  // 位域前缀 = 回读的那一枚: 3 3

  gnb.v = 5;
  int k = (++gnb.v) * 2;
  printf ("K %d %d\n", k, gnb.v);               // 前缀结果按值再用: 12 6

  gbx.m.v = 5; gbx.cnt = 0; ic = 0;
  ref_set (++gb ()->m.v);
  int m = gbx.m.v;
  printf ("M %d %d %d\n", m, gbx.cnt, ic);      // 副作用基数只求一次: 106 0 1

  pr.a = 5; pr.b = 7;
  ref_set (++pr.a);
  int n = by_val (++pr.b);
  printf ("N %d %d %d\n", pr.a, pr.b, n);       // 再一枚字段 + 按值实参: 106 108 108

  gnb.v = 5;
  ref_set (++gnb.v);
  ref_set (++gnb.v);
  int o = gnb.v;
  printf ("O %d\n", o);                         // 同一格连续两次: 207
  return 0;
}
