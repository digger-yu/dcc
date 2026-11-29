// D508 夹具（g++ 逐值）—— [expr.ass]/1: **赋值表达式的结果是「左侧在赋值之后的值」**。
// 修前只有「左侧是局部标量」与「左侧是返回引用的调用」两支把值带了回去，而三条**存储型**
// 臂把值留在了存储指令里：`Dereference` 交回 `Int(0)`、`UnaryOp{Deref}` / `FieldAccess` /
// `Index` 交回 `Void`。于是「把赋值当表达式用」那一族读到的不是刚写进去的那一枚 —— 实测
// `int r = (o.v = a);` 交出 `0`，`printf ("%d", arr[2] = 42)` 交出**栈垃圾**（`-1444672399`），
// 两侧 rc 全 0 = 红线。链式赋值 `x = (y = (o.v = 12))` 整条跟着塌。
//
// 修法是「存转后的那一枚、并交回那一枚」：实参先按**左侧类型**转一次（仍走 `InstKind::Cast`
// 那一份真源，与 `lower_ref_lvalue_store` 的 `ref_store_val` 同写法），存它、交回它。
// 于是窄化必须落在值上（F 那格：字段是 `char` 时结果 `44` 而不是 `300`），而**绝不许**
// 改成「把左侧再读一遍」—— 那会把 `g()` / `idx++` 这类带副作用的左侧算第二次（J、M 两格
// 钉的就是这一条）。
//
// 本件**不放**位域那一形（`unsigned bf : 3` 的赋值结果该是掩蔽后的 `4`，本站交出未掩蔽的
// `300`）：修前那一格交的是栈垃圾，本站把它换成「确定但仍未掩蔽」的值，闭合它要的是
// 「从同一地址回读」那一条新机制（左侧的 object 只许降一遍），已按实测点名另立 **`D512`**。
// 类别名左侧的整体赋值结果（`(a = b).v`，L 那格）修前就对着，留在这里当**不许动**的牙。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 7          `r = (po.v = 7)` —— 字段
//   B 8          `r = (pp->v = 8)` —— 指针成员
//   C 9          `r = (po.arr[0] = 9)` —— 数组元素
//   D 10         `r = (loc = 10)` —— 局部标量（修前唯一对的一支）
//   E 11 11      `r = (*q = 11)` + 所指对象
//   F 44 44      `r = (po.c = 300)` —— **窄化落在结果上**，字段与结果同值
//   G 12 12      `x = (y = (po.v = 12))` —— 链式赋值整条跟着结果走
//   H 12         `r = (po.v += 2)` —— 复合赋值（修前就对，不许动）
//   I 14         `r = (gv = 14)` —— 全局（修前就对，不许动）
//   J 5 5 1      `r = (g () = 5)` —— 结果对、所指写对、`g()` **只调用一次**
//   K 41 41      `r = (rr.rn () = 41)` —— 引用返回的调用（D75 那一支，写法同源）
//   L 2          `(q1 = q2).w` —— 类别名左侧：整体赋值之后成员读出
//   M 33 1 0     `r = (arr2[idx++] = 33)` —— 下标表达式**只求一遍**（`idx` 是 1，元素 0 未动）
//   N 7          `(po.v = 4) + (loc = 3)` —— 两枚结果直接进算式
#include <cstdio>

struct P {
  int v;
  char c;
  int arr[2];
};

struct Q {
  int w;
  Q (int x) : w (x) { }
};

struct R {
  int n;
  int& rn () { return n; }
};

P po;
P *pp = &po;
R rr;
int gv = 0;
int gslot = 0;
int gcalls = 0;
int loc = 0;
int arr2[2] = {0, 0};

int& g () { gcalls = gcalls + 1; return gslot; }

int main () {
  int r, x, y, idx = 0;
  Q q1 (1), q2 (2);   // 自动存储: 命名作用域的聚合整体赋值本站另有闸 (`assignment to static
              // aggregate object ... by value`)，那一格响亮拒，记在 D513
  po.v = 0; po.c = 0; po.arr[0] = 0; pp->v = 0;
  r = (po.v = 7);
  printf ("A %d\n", r);
  r = (pp->v = 8);
  printf ("B %d\n", r);
  r = (po.arr[0] = 9);
  printf ("C %d\n", r);
  r = (loc = 10);
  printf ("D %d\n", r);
  int *q = &loc;
  r = (*q = 11);
  printf ("E %d %d\n", r, loc);
  r = (po.c = 300);
  printf ("F %d %d\n", r, (int) po.c);
  x = (y = (po.v = 12));
  printf ("G %d %d\n", x, y);
  po.v = 10;
  r = (po.v += 2);
  printf ("H %d\n", r);
  r = (gv = 14);
  printf ("I %d\n", r);
  gcalls = 0;
  r = (g () = 5);
  printf ("J %d %d %d\n", r, gslot, gcalls);
  r = (rr.rn () = 41);
  printf ("K %d %d\n", r, rr.n);
  printf ("L %d\n", (q1 = q2).w);
  idx = 0;
  r = (arr2[idx++] = 33);
  printf ("M %d %d %d\n", r, idx, arr2[1]);
  printf ("N %d\n", (po.v = 4) + (loc = 3));
  return 0;
}
