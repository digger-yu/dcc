// 缺陷 D597：以「属主::枚名」这条**限定拼写**取到的成员枚举，在类型域里被折成它的
// 底层整数 —— 枚举的类型身份在参数/字段/返回值位置上丢了。
//
// 成因不在修饰名，在**第二份手抄的类型映射**：`Sema::nested_type_in_class` 自己写了
// 一个 `match sym.kind`，把 `TypeAlias` 与 `Enum` 并成同一臂交 `sym.ty`。别名符号的
// `ty` 是**所指类型**（`typedef W1 T;` 的 `T` ⇒ `Enum`，所以别名那一形一直是绿的）；
// 枚符号的 `ty` 是 `D492` 立的**底层整数**真源（`D598` 站刚在这枚 `ty` 上换了值规则），
// 于是同一行代码对前者对、对后者错。紧邻的 `Class` 臂才返回身份。
// 本站把这一臂并进**唯一真源** `Sema::type_of_type_symbol`（`Class` 给自身、别名给
// 已折叠的 `.ty`、枚举给 `CxxType::Enum`），手抄的第三份 match 删除。
//
// 修前的读数（三形红、三形绿，`/tmp/d597/p*.cpp` 同一份二进制）：
//   红：`void mm (A::W1); void mm (A::W2);` ⇒ `error[E0500]: redefinition of 'mm'`（合法程序被拒）
//       `void nn (B::S); void nn (int);`     ⇒ 同上假 redefinition
//       `void el (enum A::W1); void el (unsigned);` ⇒ 同上
//   绿（不许动）：`A::T` 别名拼写、`N::E` 命名空间限定、`typename Box<int>::K` 实例类成员枚
//
// 本夹具走 g++ 为有效 oracle 的形状（每个位点交一个可打印的判定值）。重载选择把
// 「类型身份」直接照出来：`ee(A::W1)` 与 `ee(unsigned)` 是两枚不同的重载，身份丢了
// 就根本编不过。尺寸面是**反向件**：类型身份换了载体，`sizeof` 与位域读数不许变
// （`A::W1` 非固定、枚举量全非负 ⇒ 底层 `unsigned int`，`D598` 的规则；位域写 5 读 5）。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    mm_w1 11          两枚成员枚举的重载对：`mm(A::w1)` 选 `A::W1` 那一枚
//    mm_w2 12          同上另一半：`mm(A::w2)` 选 `A::W2`
//    nn_scoped 21      scoped 成员枚举 vs `int`：`nn(B::s)` 选 `B::S`
//    nn_int 22         另一半：`nn(0)` 选 `int`
//    ee_qual 31        限定枚 vs 它的底层整数：`ee(A::w1)` 选 `A::W1`
//    ee_underlying 32  另一半：`ee(0u)` 选 `unsigned`
//    el_qual 41        elaborated 拼写 `enum A::W1` 与 `A::W1` 是同一类型
//    el_int 42         另一半：`el(0)` 选 `int`
//    tt_alias 51       控制组：别名拼写（修前就绿）
//    tt_underlying 52  控制组另一半
//    qq_ns 61          控制组：命名空间限定拼写（修前就绿）
//    kk_instance 71    控制组：实例类的成员枚举（修前就绿）
//    sz_w1 4 4         反向件：`sizeof (A::W1)` == `sizeof (unsigned)`（身份换了载体，布局不许变）
//    bf_qual 5 4       反向件：`struct C { A::W1 v : 3; }` 写 5 读 5（无符号扩展，`D598` 规则）
//    fld 8             反向件：字段位点的 `sizeof (D2)` == 两个 4 字节成员
//    ret 1             返回类型位点：`A::W1 ret ()` 交回 `A::w1`
//    mem 101 102       成员函数侧重载对：`M::m (A::W1)` / `M::m (int)`
#include <cstdio>

struct A { enum W1 { w1 = 1 }; enum W2 { w2 = 2 }; typedef W1 T; };
struct B { enum class S : int { s = 3 }; };
namespace N { enum E { e = 4 }; }
template <class X> struct Box { enum K { k = 5 }; };

int mm (A::W1) { return 11; }
int mm (A::W2) { return 12; }
int nn (B::S) { return 21; }
int nn (int) { return 22; }
int ee (A::W1) { return 31; }
int ee (unsigned) { return 32; }
int el (enum A::W1) { return 41; }
int el (int) { return 42; }
int tt (A::T) { return 51; }
int tt (unsigned) { return 52; }
int qq (N::E) { return 61; }
int qq (unsigned) { return 62; }
int kk (typename Box<int>::K) { return 71; }
int kk (unsigned) { return 72; }

struct C { A::W1 v : 3; };
struct D2 { A::W1 m; unsigned n; };

A::W1 ret () { return A::w1; }

struct M {
  int m (A::W1) { return 101; }
  int m (int) { return 102; }
};

int main () {
  printf ("mm_w1 %d\n", mm (A::w1));
  printf ("mm_w2 %d\n", mm (A::w2));
  printf ("nn_scoped %d\n", nn (B::S::s));
  printf ("nn_int %d\n", nn (0));
  printf ("ee_qual %d\n", ee (A::w1));
  printf ("ee_underlying %d\n", ee (0u));
  printf ("el_qual %d\n", el (A::w1));
  printf ("el_int %d\n", el (0));
  printf ("tt_alias %d\n", tt (A::w1));
  printf ("tt_underlying %d\n", tt (0u));
  printf ("qq_ns %d\n", qq (N::e));
  printf ("kk_instance %d\n", kk (Box<int>::k));
  printf ("sz_w1 %zu %zu\n", sizeof (A::W1), sizeof (unsigned));
  C c; c.v = (A::W1) 5;
  printf ("bf_qual %d %zu\n", (int) c.v, sizeof (C));
  D2 d; d.m = A::w1; d.n = 7;
  printf ("fld %zu\n", sizeof (D2));
  printf ("ret %d\n", (int) ret ());
  M mo;
  printf ("mem %d %d\n", mo.m (A::w1), mo.m (0));
  return 0;
}
