// D531 [conv.array]/1 + [expr.ass]/1: `A + k` 的结果是一枚**指针**，不是数组本体。
//
// HIR 里 [conv.array] 的退化没有显式节点，`garr + 1` 的类型仍按数组记账；把它当作
// SSA dest 的类型时，`ssa/rebuild.rs` 的「每条带 dest 的指令写一进同类型 AST 局部」
// 就会发一条**聚合整体赋值**，后端 `value_is_whole_copy` 把 >8B 的 `Array` 认成装不进
// 寄存器的聚合，`rep movsq` 把算好的指针值当 16 字节数组拷进栈槽。RMW 的 `Load` 与
// `Store` 共用这枚地址材料，于是读写都落在副本上：`*(garr + 1) += 5` g++ `10` /
// 修前 `5`，`(*(garr + 2))++` g++ `10` / 修前 `9`，值面却全数通过 —— **读对而写丢**。
//
// 修法在 `lower_ir.rs::bin_result_ir_ty`：`Bin` 的 dest 归一成 `Ptr(elem)`，与
// `int* q = garr + 1` 那一格同一形状（单槽标量指针）。只动 SSA 的类型身份，操作数位
// 与 sema 的数组类型记账都不动，`imul $4` 的元素缩放逐字不动。
//
// 夹具的牙是「写完之后**从对象那一格再读一次**」：只看复合赋值交回的值会放过丢写
// （D530 站踩过这一枚）。不许动的对照格：纯赋值 (I)、指针基数 (J)、引用绑定 (K)、
// 指针差 (H)、读值面 (H)、具名数组下标 (`garr[k]`，由 D529 那组钉着)。
#include <cstdio>

int garr[4] = {1, 5, 9, 13};
int g2[2][3] = {{1, 2, 3}, {4, 5, 6}};
struct HA { int arr[4]; };
HA gh;
struct Big { long a, b; };
Big gbig[3];
Big gbv = {7, 8};

int main() {
  // A: 具名全局数组的解引用复合赋值，写后从 `garr[1]` 再读一次。
  *(garr + 1) += 5;
  printf("A %d\n", garr[1]);
  // B: 后缀自增 —— 交回旧值，内存那一格要留下新值。
  (*(garr + 2))++;
  printf("B %d\n", garr[2]);
  // C: 前缀自减。
  --(*(garr + 3));
  printf("C %d\n", garr[3]);
  // D: 复合赋值的结果与存储必须是同一格对象。
  int d = (*(garr + 0) += 5);
  printf("D %d %d\n", d, garr[0]);
  // E: 自动存储同句（不是全局静态存储专属）。
  int la[4] = {1, 5, 9, 13};
  *(la + 1) += 5;
  printf("E %d\n", la[1]);
  // F: 二维数组的行 —— `*(g2 + 1)` 自己是数组，元素缩放按 `int[3]` 走。
  (*(g2 + 1))[2] += 5;
  printf("F %d\n", g2[1][2]);
  // G: 成员数组作基数。
  *(gh.arr + 1) += 5;
  printf("G %d\n", gh.arr[1]);
  // H: 对照格 —— 指针差 (元素缩放不许被改成 char*) 与两枚相邻格的读值。
  int h1 = (int)((garr + 2) - garr);
  int h2 = *(garr + 1) + *(garr + 2);
  printf("H %d %d\n", h1, h2);
  // I: 对照格 —— 纯赋值不读回，修前就对。
  *(garr + 1) = 77;
  printf("I %d\n", garr[1]);
  // J: 对照格 —— 基数换成 `int *`，修前就对。
  int *q = garr;
  *(q + 2) += 5;
  printf("J %d\n", garr[2]);
  // K: 对照格 —— 引用绑到解引用结果，修前就对。
  int &r = *(garr + 3);
  r += 5;
  printf("K %d\n", garr[3]);
  // L: >8B 元素 —— 一枚 `Ptr(Big)` 仍只占一个槽，不许把地址当数据。
  *(gbig + 1) = gbv;
  printf("L %ld %ld\n", gbig[1].a, gbig[1].b);
  // M: 同一枚地址材料被「值面 + 存储」两个消费者共用（修前正是这一支被物化）。
  int m = (*(garr + 2) += 5);
  printf("M %d %d\n", m, garr[2]);
  return 0;
}
