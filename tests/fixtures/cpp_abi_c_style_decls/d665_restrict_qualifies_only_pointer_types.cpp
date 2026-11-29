// D665: `restrict` 只限定**指针**。这一格钉的是「合法拼写一律照收，而且照收之后代码没错」——
// 被拒的那些形（`__restrict int x;` / `int __restrict p;` / `typedef __restrict char *cb;` /
// `void g2 (int __restrict p);` / `__restrict auto aa = 1;`）两端同拒，stdout 里读不出谁问了
// 这一问题；反向件因此落在单元测里
// （`d665_restrict_is_asked_about_its_own_specifier_in_both_positions`）。
//
// 判据：C99 6.7.3/8 + GCC 实测那两句 —— `‘__restrict__' qualifiers cannot be applied to 'int'`
// （说明符起手非指针）与 `invalid use of ‘restrict'`。`restrict` 限定的是**它所在的那一枚类型
// 说明符**（[dcl.type]/1：指针层属于声明符，不属于说明符），所以 `__restrict int *p` 也拒，
// 虽然声明出来的对象是指针；`typedef int *ip; __restrict ip x;` 却收，因为那一枚说明符是名字。
//
// 两处位置各问一次同一座（`non_pointer_type_specifier_at`）：前置说明符圈与声明符的 `*` 圈。
// 页面每一格都把类型**用起来**：写进去、读回来、打印，量得出「本站没把合法形换成另一枚类型」。

#include <cstdio>

// 1) 后置拼写：restrict 属于 `*` 那一层（glibc `<string.h>` 参数表里大量这一形）
typedef char * __restrict nbuf;
// 2) 后置 + 顶层 cv：`int * const __restrict` 两层限定同一枚指针
void fill (int * const __restrict dst, const int *__restrict src, int n) {
  for (int i = 0; i < n; i++) dst [i] = src [i] * 2;
}
// 3) 具名指针类型 + 前置拼写：那一枚说明符是**名字**，语法层不问（g++ 实测收）
typedef int *ip;
__restrict ip lead_named = 0;
// 4) 具名指针类型 + 后置拼写（同一问的另一侧：restrict 左边根本没有 `*` 层）
typedef int *ip2;
ip2 __restrict post_named = 0;
// 5) 指针层的指针层：`int **__restrict` 限的是外层那个 `*`
void deepen (int **__restrict pp, int *p) { *pp = p; }
// 6) 两层都带 restrict：每个 `__restrict` 各限它左边那一层 `*`
void two_layers (int * __restrict * __restrict pa, int * __restrict * __restrict pb) {
  **pa = 1;
  **pb = 2;
}
// 7) 结构体成员位（后置拼写）
struct Holder { int *__restrict p; };
// 8) `decltype` 写的说明符是名字一类：`int v; __restrict decltype (v) r;` g++ 实测收
int sample = 40;
__restrict decltype (sample) from_decltype = 2;
// 9) 返回值位用**名字**写的指针类型：`__restrict` 落在 `copier_ret` 这一枚说明符上，
//    它是不是指针是 sema 的知识 ⇒ 语法层不问（g++ 实测收）。返回值位若直接用
//    `char * __restrict f ()` 那一形，dcc 的「函数 vs 变量」token 前瞻跨不过 `*` 之后的
//    `__restrict` —— 那是另一问，实测登在台账 `D667`，不是本站的判据。
typedef char *copier_ret;
__restrict copier_ret copy_three (char * __restrict dst, const char * __restrict src) {
  for (int i = 0; i < 3; i++) dst [i] = src [i];
  return dst;
}

int main () {
  char text[] = "abc";
  nbuf nb = text;
  printf ("(post %c %zu) ", nb [1], sizeof (nbuf));

  int src[3] = {4, 5, 6};
  int dst[3] = {0, 0, 0};
  fill (dst, src, 3);
  printf ("(params %d %d %d) ", dst [0], dst [1], dst [2]);

  int one = 11;
  lead_named = &one;
  *lead_named = 12;
  printf ("(lead_named %d %d) ", one, *lead_named);

  int two = 21;
  post_named = &two;
  *post_named = 22;
  printf ("(post_named %d %d) ", two, *post_named);

  int *slot = 0;
  deepen (&slot, &one);
  printf ("(deepen %d) ", *slot);

  int a = 0, b = 0;
  int *pa = &a, *pb = &b;
  two_layers (&pa, &pb);
  printf ("(two_layers %d %d) ", a, b);

  int v = 7;
  Holder h = {&v};
  *h.p = 8;
  printf ("(member %d %zu) ", v, sizeof (Holder));

  printf ("(decltype %d %d) ", sample, from_decltype);
  char from[4] = {'x', 'y', 'z', 0};
  char into[4] = {0, 0, 0, 0};
  char *back = copy_three (into, from);
  printf ("(ret %c %c %c) ", back [0], back [1], back [2]);
  printf ("\n");
  return 0;
}
