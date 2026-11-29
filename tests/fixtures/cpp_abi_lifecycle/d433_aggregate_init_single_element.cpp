// D433 交叉夹具（g++ 逐值）—— [dcl.init.aggr]/3 单枚子句的 braced-init-list 是「整枚对象
// 拷入」而非逐成员。 `A2 a = { t }`（t 同型左值）/ `A2 a = { A2{1,2} }`（同型临时量）须等价于
// `A2 a = t`（整枚拷贝）。
//
// 修前 dcc 把整枚 `A2` 当 `int` 投递进 `a.a` ⇒ `cannot convert 'A2' to 'int' in initialization`
// （单标量子句那一支倒是逐成员，本夹具一并守住不退化）。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   1 1 2      A2 a = { t }       (t={1,2}) ⇒ a.a=1 a.b=2
//   2 3 4      A2 b = { A2{3,4} }           ⇒ b.a=3 b.b=4
//   3 5        One o = {5}        单标量子句逐成员 (x=5) —— 不退化为整枚拷贝
//   4 6 0      A2 c = {6}         单标量逐成员 (a=6, b=0)
#include <cstdio>
using std::printf;

struct A2 { int a; int b; };
struct One { int x; };

int main () {
  A2 t {1, 2};
  A2 a = { t };
  printf ("1 %d %d\n", a.a, a.b);
  A2 b = { A2{3,4} };
  printf ("2 %d %d\n", b.a, b.b);
  One o = {5};
  printf ("3 %d\n", o.x);
  A2 c = {6};
  printf ("4 %d %d\n", c.a, c.b);
  return 0;
}
