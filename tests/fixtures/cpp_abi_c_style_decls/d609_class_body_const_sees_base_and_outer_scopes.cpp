// 缺陷 D609：类内 `static const` 的初值引用**本类之外**的具名常量时整条折不出 —— 基类裸名、
// 命名作用域的 `const`、命名空间的枚名限定三形全部编得过、读回 `16777216`，且零诊断
// （**静默错值**；数组边界与 `case` 标签那两形则退化成**假拒**，整本 TU 编不过）。
//
// 成因一句话（`src/cpp/sema.rs` 的类内静态初值折叠）：折叠环境只有 `class_scope_const_env`
// 那**一层作用域**的名字，于是
//  * 裸名 `k`（属主是基类）够不着 —— 限定拼写 `Base::k` 反而是绿的，因为那条走
//    `class_constant_member`，它自己带上溯；⇒ 同一枚常量两种拼写两套结果；
//  * 裸名 `gk`（命名作用域的 `const int`）根本不在表里 —— 命名作用域的整型 `const` 此前
//    从不写进 `static_const_values`（那张表只收类成员），而 [expr.const] 里它本来就是
//    整型常量表达式；
//  * 限定名 `n::nk` 的限定符是**命名空间**，`fold_qual_const_node` 那一臂先问
//    `qual_chain_class_symbol`，不是类就整条交回 `None`。
// 三条都不报错：`is_qual_const_shape` 只对**限定名形状**置 `missing`，裸名那一族连待折池
// 都不进 ⇒ 使用点读表落空，发一枚 `Global(成员)` 去读从未分配的槽（与 `D605`/`D608`
// 同一症状，不同的轴 —— 那两站管「本类的枚什么时候登记」，本站管「够得着的常量是谁的」）。
//
// 修法（三条各归既有权威，本站不新建第二座求值器）：
//  1. 折叠时按**出现的名字**补两层，取值一律问既有的那两座：基类链问
//     `class_constant_member`（与绿路 `Base::k` 同一座），包围作用域问
//     `lookup_unqualified` + `class_const_value`。顺序 本类 → 基类链 → 外层，
//     与 [class.mem] 的遮蔽关系一致（`shadow 9 18` 那一格钉的就是它）。
//  2. 命名作用域里**带初值的整型 `const`** 登记时写进**同一张** `static_const_values`
//     ⇒ 读取口 `class_const_value` 仍是唯一读数。三条判据不许松：`const` 且非 `volatile`
//     （可变对象的价值必须从内存读）、整型/`bool`/字符/枚举（这张表是 i128，`Float` 挡在外）、
//     **有初值**（`extern const int x;` 的值在别的 TU，在这里猜就是静默错值）。
//  3. 限定符是命名空间时，走法复用 `resolve_qualified_class_symbol` 里那条「按书写段逐段走
//     作用域」的链（抽成 `resolve_written_scope`，两臂共用一份），取值仍问 `class_const_value`。
//
// 本站刻意**不**顺手收的隔壁问（另立条）：非 `const` 的 `int g = 7`、只有声明的
// `extern const int x`、`volatile const int vg` 三形 g++ **拒**
// （`error: the value of 'g' is not usable in a constant expression` /
// `error: lvalue-to-rvalue conversion of a volatile lvalue`），dcc 编得过并读回
// `16777216` ⇒ 那是假收，归 `D606`（本站只保证「折不出就不登记」，不猜值，也不新增拒绝）。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致 —— 14 行；括号里是修前那一枚二进制的读数):
//   base_bare 14       `struct A : Base { static const int twice = k * 2; }`，`k` 属基类、裸名
//                      （修前 16777216 = 垃圾）
//   base_written 14    同一枚常量写成限定名 `Base::k`（修前就绿 ⇒ 本站消除的是「两种拼写两套结果」）
//   base_chain 6 21    三层继承链，且初值同时引用**基类的基类**的 `k` 与**基类**折出的 `mid`
//                      （修前 16777216 16777216）
//   outer_bare 14      初值引用命名作用域的 `static const int gk`（修前 16777216）
//   outer_chain 8 16   命名作用域里常量再引用常量（`gl = gk + 1`，`twice = gl * 2`）
//                      （修前 8 32768 —— `gl` 自己折出了 8，`twice` 读垃圾）
//   ns_written 14      `n::nk * 2`（修前 16777216）
//   ns_enum 10         `n::nv` 是命名空间里的匿名枚枚量（修前 16777216）
//   member_body 14     成员函数体里读那枚常量（修前读栈垃圾，两枚二进制各读出不同的垃圾值）
//   bound 15           `char buf[A::twice + 1]` —— 修前**整本 TU 编不过**
//                      `array bound 'A::twice + 1' is not an integer constant expression`
//   bound_ns 15        同一格边界取自命名作用域常量（修前同上一条硬错）
//   case_label 1 0     `case A::twice:` —— 修前假拒 `case label must be an integer constant expression`
//   shadow 9 18        派生类自己重写 `k = 9` ⇒ 遮蔽关系不许被基类链那层破坏（修前后同绿，控制组）
//   odr_bare 7 14      `const int* p = &gk; *p` 与 `const int& r = gk` —— 命名作用域那枚常量
//                      **有存储**，取值语境不许就地折成字面量（折了会把 `&` 打成
//                      `address of complex expression`，实测打进 `top_level_cv_type_arguments`）
//   odr_written 7 14   同一格写成限定名 `&n::nk` 走另一条读取口 ⇒ 两侧都要守住
#include <cstdio>

struct Base { static const int k = 7; };
struct A : Base { static const int twice = k * 2; };
struct W : Base { static const int twice = Base::k * 2; };
struct C0 { static const int k = 3; };
struct B0 : C0 { static const int mid = k * 2; };
struct A0 : B0 { static const int twice = k * 5 + mid; };
static const int gk = 7;
struct Outer { static const int twice = gk * 2; };
const int gl = gk + 1;
struct OuterChain { static const int twice = gl * 2; };
namespace n { const int nk = 7; enum { nv = 5 }; }
struct NsWritten { static const int twice = n::nk * 2; };
struct NsEnum { static const int twice = (int) n::nv * 2; };
struct InBody : Base { static const int twice = k * 2; int f () { return twice; } };
struct Shad : Base { static const int k = 9; static const int twice = k * 2; };

int pick (int x) {
  switch (x) {
    case A::twice: return 1;
    default: return 0;
  }
}

int main () {
  printf ("base_bare %d\n", A::twice);
  printf ("base_written %d\n", W::twice);
  printf ("base_chain %d %d\n", B0::mid, A0::twice);
  printf ("outer_bare %d\n", Outer::twice);
  printf ("outer_chain %d %d\n", (int) gl, OuterChain::twice);
  printf ("ns_written %d\n", NsWritten::twice);
  printf ("ns_enum %d\n", NsEnum::twice);
  InBody ib;
  printf ("member_body %d\n", ib.f ());
  char buf[A::twice + 1];
  printf ("bound %zu\n", sizeof (buf));
  char buf2[NsWritten::twice + 1];
  printf ("bound_ns %zu\n", sizeof (buf2));
  printf ("case_label %d %d\n", pick (14), pick (1));
  printf ("shadow %d %d\n", Shad::k, Shad::twice);
  const int* p = &gk;
  const int& r = gk;
  printf ("odr_bare %d %d\n", *p + r - (int) gk, Outer::twice);
  const int* q = &n::nk;
  const int& s2 = n::nk;
  printf ("odr_written %d %d\n", *q + s2 - (int) n::nk, NsWritten::twice);
  return 0;
}
