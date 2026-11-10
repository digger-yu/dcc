// 缺陷 D600：`typedef` 写在类体里、目标又是**本类的成员类型**时，别名从不解到目标。
// 登记时（`D593` 站的 typedef 反向件）量到的是「类 / union / 枚举三形同红」；`D600` 站的
// 六形 bisect 把这句钉准 —— **两种红相是两个因，且都出在同一个地方**：
// `build_class_members` 的三条前置遍（第 0 遍抬嵌套类、0b 抬嵌套 enum、0c 抬成员 typedef）
// 的候选集只收「非静态数据成员的类型里**直接**出现的名字」。于是成员类型写成别名时
// （`typedef N t; t f;`），那一圈收到的是 `t`，不是 `N`：
//  * 目标是嵌套**类/union** ⇒ 它要到第 3 遍才完整，第 1 遍按值登记字段就报
//    `invalid use of incomplete type 'N' (字段 'f' of A 的声明类型 Class("t"))`；
//  * 目标是嵌套**枚举** ⇒ 它要到第 3 遍才登记，第 0c 遍折 `t` 时查无 `E`，
//    那条登记被 `is_ok` 的 best-effort 门丢掉，第 1 遍报 `unknown class type: t`；
//  * 目标是**另一枚成员别名**（`typedef t1 t2; t2 f;`）⇒ 上一环 `t1` 也不在候选集里，
//    同上丢掉，报 `unknown class type: t2` —— 0c 那圈「按声明序迭代到不动点」只能救
//    **已在候选集里**的链，链的上游从来不在集合里，迭代再多次也不会补出来。
// 修法是一处、不是一形一个补丁：**把三条候选集各自沿本类成员别名链闭合**
// （`close_over_member_aliases`）。跟进的深度语义各按该遍原有的收集规则 ——
// 第 0 遍用「按值」那张表（`using p = N*;` 的目标不在按值位置出现，因此**不会**把 `N`
// 拉进按值集合，D20 那条「嵌套方法体要在外层字段之后编译」的 complete-class context
// 顾虑原样不动），0b/0c 用「任意深度」那张表。
//
// 对照件（同一枚二进制，`/tmp/d597b/f*.cpp`）证明变量只剩「目标是不是本类的成员」这一位：
// 目标在命名空间作用域（`struct N{..}; struct A { typedef N t; t f; };`）绿、
// 直接写成员类型名（`N m;`）绿、经别名但要指针（`t* p;`）绿、在**类外**用这枚别名
// （`A::t g;`、`sizeof (A::t)`）绿。
//
// 本夹具走 g++ 为有效 oracle 的形状（值与 `sizeof` 逐行核对）。布局面是**反向件**：
// 抬起时机换了，字段顺序/填充/位域一律不许变；枚举别名那一形还顺带核对 `D597`/`D598`
// 那条链（别名指向成员枚举时，底层整数仍从枚符号的 `ty` 取，写 5 读 5 = 无符号扩展）。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    cls_field 7 4         别名指向成员类：读写 `f.a` 与 `sizeof (A)`
//    un_field 9 4          别名指向成员 union：写 `f.a` 读 `f.c`（低字节），尺寸 4
//    enum_field 1 4        别名指向成员枚举：字段仍是枚（底层 unsigned int）
//    chain3 5 4            三跳别名链 `t1`→`t2`→`t3` 全在类体内
//    scoped_char 2 1       别名指向 `enum class … : unsigned char`：尺寸 1（书写优先的底层类型）
//    arr_field 3 8         别名数组字段 `t arr[2]`：尺寸按目标类算（两个 int），值 1+2
//    pad_field 3 12        带填充的目标类（char/int/char）：`sizeof` 不许因抬起时机而变
//    bf_alias 5 4          位域走别名：写 5 读 5（`D598` 的无符号规则经别名同样成立）
//    param_ret 3           别名作形参与返回类型（同一条候选集在两种位置上都要闭合）
//    ptr_ctrl 7 8          控制组：`t* p;` 不要求完整（抬起判据不许放宽到按值之外）
//    ns_ctrl 7 4           控制组：目标在命名空间作用域（修前就绿，不许动）
//    direct_ctrl 7 4       控制组：直接写成员类型名（修前就绿，不许动）
#include <cstdio>

struct A {
  struct N { int a; };
  typedef N t;
  t f;
};

struct B {
  union U { int a; char c; };
  typedef U t;
  t f;
};

struct C {
  enum E { one = 1 };
  typedef E t;
  t f;
};

struct D {
  struct N { int a; };
  typedef N t1;
  typedef t1 t2;
  typedef t2 t3;
  t3 f;
};

struct E5 {
  enum class S : unsigned char { s = 2 };
  typedef S t;
  t f;
};

struct F6 {
  struct N { int a; };
  typedef N t;
  t arr[2];
};

struct G7 {
  struct N { char c; int a; char d; };
  typedef N t;
  t f;
};

struct H8 {
  enum E { q };
  typedef E t;
  t v : 3;
};

struct I9 {
  struct N { int a; };
  typedef N t;
  t g (t x) { return x; }
};

struct J {
  struct N { int a; };
  typedef N t;
  t* p;
};

struct Ns { int a; };
struct K {
  typedef Ns t;
  t f;
};

struct L {
  struct N { int a; };
  N f;
};

int main () {
  A a; a.f.a = 7;
  printf ("cls_field %d %zu\n", a.f.a, sizeof (A));
  B b; b.f.a = 9;
  printf ("un_field %d %zu\n", (int) b.f.c, sizeof (B));
  C c; c.f = C::one;
  printf ("enum_field %d %zu\n", (int) c.f, sizeof (C));
  D d; d.f.a = 5;
  printf ("chain3 %d %zu\n", d.f.a, sizeof (D));
  E5 e; e.f = E5::S::s;
  printf ("scoped_char %d %zu\n", (int) e.f, sizeof (E5));
  F6 f6; f6.arr[0].a = 1; f6.arr[1].a = 2;
  printf ("arr_field %d %zu\n", f6.arr[0].a + f6.arr[1].a, sizeof (F6));
  G7 g7; g7.f.a = 3;
  printf ("pad_field %d %zu\n", g7.f.a, sizeof (G7));
  H8 h; h.v = (H8::E) 5;
  printf ("bf_alias %d %zu\n", (int) h.v, sizeof (H8));
  I9 i; I9::N nn; nn.a = 3;
  printf ("param_ret %d\n", i.g (nn).a);
  J j; J::N jn; jn.a = 7; j.p = &jn;
  printf ("ptr_ctrl %d %zu\n", j.p->a, sizeof (J));
  K k; k.f.a = 7;
  printf ("ns_ctrl %d %zu\n", k.f.a, sizeof (K));
  L l; l.f.a = 7;
  printf ("direct_ctrl %d %zu\n", l.f.a, sizeof (L));
  return 0;
}
