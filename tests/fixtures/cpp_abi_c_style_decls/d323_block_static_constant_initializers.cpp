// D323: 块作用域 `static` 对象的**常量初值必须真的落到对象里**。
//
// 原状 (两条根因, 同一形状显形):
//   1. parser 把 `static` 局部数组的初值**整个丢掉** —— `array_brace_init` 与
//      `array_string_init_fits` 各有一道 `is_static` 门, 理由写的是「就地物化发的是
//      `&局部名`, 而静态存储不在栈帧上」。门控的实际后果是 AST 里 `init: None`,
//      发射端连「有一个初始化式」都不知道;
//   2. 于是发射端只按类型分配了 .bss 零 (`StaticObjectDef` 当年没有初值字段),
//      guard 分支的**一条标量 `Store`** 又写不满一个聚合。
//
// 实测 (修复前, 全部 rc=0 静默出厂):
//   `static const int a[2] = {5,9};`      → `0 0`        (g++ `5 9`)
//   `static const char msg[] = "hi";`     → **空串**      (g++ `hi`)
//   `static const P p = {4,8};`           → 未初始化垃圾
//   而同一形状写在命名空间作用域是**对的** —— 缺口只在块作用域这一侧。
//
// GCC 语料里这一形到处都是 (`static const char *const names[] = {…}`、
// `static const struct {…} tab[] = {…}`), 静默错值比编不过危险得多。
//
// 判据 (§5: 双向 + 自己 printf 出全部观察值):
//   * 逐值取自 g++ `-std=c++14` 真值;
//   * 覆盖「常量形状 → 数据段」的全部代表形态: 指针数组、部分初始化 (补零)、
//     二维嵌套、负浮点、省略边界 + 字符串字面量、结构体;
//   * 同时守住**没被放宽**的那一侧: 初值确实需要运行期求值的标量静态量
//     (`static int d = g();`) 仍走 guard, 且静态存储期的「只初始化一次」不变。
#include <cstdio>

struct P
{
  int x;
  int y;
};

static int g ()
{
  return 42;
}

static int keep_called ()
{
  static int s = 3;
  s += 1;
  return s;
}

int main ()
{
  static const int a[2] = { 5, 9 };
  static const char msg[] = "hi";
  static const P p = { 4, 8 };
  static const char *const names[] = { "ab", "cd" };
  static int tab[4] = { 1 };
  static int m[2][2] = { { 1, 2 }, { 3, 4 } };
  static const double f[2] = { 1.5, -2.25 };
  static char buf[] = "hello";
  static int d = g ();

  printf ("arr=%d %d\n", a[0], a[1]);
  printf ("msg=%s len=%zu\n", msg, sizeof msg);
  printf ("p=%d %d\n", p.x, p.y);
  printf ("names=%s %s\n", names[0], names[1]);
  printf ("partial=%d %d %d %d\n", tab[0], tab[1], tab[2], tab[3]);
  printf ("nested=%d %d %d %d\n", m[0][0], m[0][1], m[1][0], m[1][1]);
  printf ("float=%g %g\n", f[0], f[1]);
  printf ("buf=%s n=%zu\n", buf, sizeof buf);
  // 动态初始化的标量仍由 guard 负责; 静态存储期对象只初始化一次。
  // 三次调用**分别**求值再打印: 实参求值顺序在 C++ 里是未指定的
  // (g++ 右到左, dcc 左到右), 把带副作用的调用并列进同一条 printf 会让夹具
  // 判据依赖编译器选型而不是本站要钉的「静态存储期只初始化一次」。
  int k1 = keep_called ();
  int k2 = keep_called ();
  int k3 = keep_called ();
  printf ("dynamic=%d keep=%d %d %d\n", d, k1, k2, k3);
  return 0;
}
