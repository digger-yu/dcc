// D667: 声明符层的 token 表必须有**唯一真源** —— 前瞻跨不过去时，合法声明会被派给另一条路。
//
// 修前实测（g++ `-std=c++14/17` 收，dcc 拒）：`char * __restrict fr (char * d) { return d; }`
// 交 `declaration form`（原文从 `*` 起算），`struct C { int * __restrict get (int *p) {…} };`
// 交 `unparsable class member declaration`，`typedef void (* __restrict vfp) (int);` 同样落空。
// 成因不是「restrict 这一问」，而是**声明符层有哪几类 token**这一张表被写了好几份：
// 建层那一圈 (`finish_type_layers`) 认 `*` / `&` / `&&` / cv / `__restrict`，而顶层
// 「函数 vs 变量」前瞻、类内前瞻、类外定义谓词各认自己的一份（少 `__restrict`、少 C 形态 cv、
// 少 `&&`）⇒ 前瞻停在层中间，名字段落错格 ⇒ 整条换道。
//
// 反向件（本站**不**放宽的那些）落在单元测里：`void (* __restrict h) (int);` 那一层指向函数，
// g++ 拒 `invalid use of ‘restrict'`，dcc 同样拒（`typedef` 那一形 g++ 收，因此不收不是「见
// 括号里的 restrict 就拒」）。
//
// 每一格都把类型用起来：写进去、读回来、打印，量得出「跨过层不等于改掉类型」。

#include <cstdio>

// 1) 返回类型位：`*` 之后带 restrict（glibc `<string.h>` 的 `char * __restrict` 成排出现）
char * __restrict front (char * d) {
  d [0] = 'f';
  return d;
}
// 2) 同一形带 `static` 存储说明符
static char * __restrict stat (char * d) {
  d [0] = 's';
  return d;
}
// 3) 两层指针 + restrict（限的是外层那一层）
char ** __restrict twice (char ** d) {
  return d;
}
// 4) `void *` 返回值
void * __restrict vpid (void * d) {
  return d;
}
// 5) 层里同时有 C 形态 cv 与 restrict
char * const volatile cvret (char * d) {
  return d;
}
// 6) 括号声明符里的 typedef（别名指向函数指针；g++ 对 typedef 不收 restrict 那一问）。
//    这一形只钉「解析得通过、别名登记成指针」—— 拿它声明一个变量时 g++ 自己就交
//    `invalid use of ‘restrict'`（实测），因此不在页上使用，只由单元测按 AST 读。
typedef void (* __restrict vfp) (int);
void bump (int *p) { *p = *p + 1; }
// 7) 类内成员：返回类型带 restrict 的 inline 定义
struct Cfg {
  int seed;
  int * __restrict pick (int *p) {
    *p = seed;
    return p;
  }
};
// 8) 类外定义：同一形写在类外（走「限定链 + 层」那一条前瞻）
struct Buf {
  char data [4];
  char * __restrict head ();
};
char * __restrict Buf::head () {
  data [0] = 'h';
  return data;
}

int main () {
  char a [4] = {0, 0, 0, 0};
  printf ("(front %c) ", front (a)[0]);

  char b [4] = {0, 0, 0, 0};
  printf ("(static %c) ", stat (b)[0]);

  char c0 = 'c';
  char *cp = &c0;
  char **pp = &cp;
  printf ("(twice %c) ", **twice (pp));

  int v = 42;
  int *vp = (int *) vpid (&v);
  printf ("(voidp %d) ", *vp);

  char e [4] = {'e', 0, 0, 0};
  printf ("(cv %c) ", cvret (e)[0]);

  int hits = 0;
  void (*plain)(int *) = bump;
  plain (&hits);
  printf ("(typedef_layer %d) ", hits);

  Cfg cfg;
  cfg.seed = 7;
  int slot = 0;
  int *got = cfg.pick (&slot);
  printf ("(member_inline %d %d) ", *got, slot);

  Buf buf;
  buf.data [1] = 'x';
  printf ("(member_out %c %c) ", buf.head ()[0], buf.data [1]);
  printf ("\n");
  return 0;
}
