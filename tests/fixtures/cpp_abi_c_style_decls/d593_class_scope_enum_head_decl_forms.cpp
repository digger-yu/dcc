// 缺陷 D593：类体（以及顶层、块作用域）里的**枚举声明**只要带上 `enum class` 或
// `: 底层类型`，就没被当成枚举成员登记 —— [dcl.enum]/1 的 enum-head
// （`enum-key enum-head-name? : type-specifier-seq?`）在 parser 里被手抄成三份前瞻，
// 每份都只认 `enum [Tag] {`：
//   * 类内分发器：`peek(1)/peek(2)` 是不是 `{`；
//   * 旧的 `at_inline_enum_def`（D325-B 起，成员变量的类型位置）：同样只看这两格，
//     自己的注释还写明「`enum class E {…}` 不在此列 …… 属另一枚已登记的空缺」；
//   * 顶层 `parse_decl`：`enum [class] [Name]` 后跟 `{`/`;`/`:`（这份是三者里唯一
//     认 `:` 与 `;` 的，但不认匿名 enum-head，且与下面两处各说各话）；
//   * 块作用域 `at_local_inline_aggr_def`（D43 的抬升机器入口）：同样只认 `[Tag] {`。
// 前瞻落空时整条声明被交给**成员变量机器**，实测两副面孔：
//   `enum wide : unsigned long long { w = 7 };` → 类型名从不登记 → `unknown class type: wide`；
//   `enum class Oc : unsigned char;`           → 被当成一枚匿名位域 → `invalid use of
//   incomplete type 'Oc' (字段 '__bf_pad_1' of A 的声明类型 Class("class Oc"))`，
//   诊断自己说出了根因。后者更危险：位域一旦被接受，类的排版按一枚假位域算 ⇒ 静默错布局。
//
// 修法（`parser.rs::enum_head_decl` 单一真源）：enum-key 之后只允许
// `class`/`struct` → enum-head-name → `:` type-specifier-seq → `{` 或 `;`，
// 先碰 `{` 是定义、先碰 `;` 是 opaque 声明、别的全都退回原路径。
// **只有进入 enum-base 之后才允许跳 token**：名字位之后的裸 Ident 是声明符名，
// 于是 `enum E m : 3;`（枚举位域）的那枚冒号不会被误认成 enum-base —— 本站的位域
// 反向件钉住这一格（`D34` 位域族因此逐字复量）。三个作用域按各自需要投影同一个答案：
// 顶层与类体要「声明」（定义 + opaque），块作用域只有内联**定义**的抬升机器（D43），
// 故只取定义那一支。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（值与 `sizeof` 逐行核对；`sizeof` 是
// 本站的关键证据面 —— 枚举被当成位域时布局会静默改变，光看返回值看不出来）：
// ① 类体带 enum-base 的定义（有名 / 匿名 / 带声明符 / scoped）；
// ② 类体 opaque 枚举声明（带底层类型、scoped 带底层类型）—— [dcl.enum]/6 说这一形
//    类型已完整，可以直接作字段类型；
// ③ 反向件（D34 位域族）：匿名位域 padding `int : 3;`、枚举位域 `enum Outer { o } bf : 3;`、
//    枚举成员之后紧跟普通位域、elaborated 成员 `enum Pre m;` 与形参 `void f(enum Pre)`；
// ④ 顶层 scoped 定义与 opaque 声明（旧顶层前瞻的行为面，必须一字不动）；
// ⑤ 块作用域带 enum-base / scoped / 匿名的定义（D43 抬升机器的 enum 半边）；
// ⑥ 一枚以类作用域枚举为形参的函数，只取它的**返回值**（同一 TU 内的直接调用）。
//    本站原打算再用它的链接名作「枚举真的成了一枚类型」的 nm 侧证据，实测**不成立**：
//    dcc 把 `void fn_cls (A::W)` 发成裸名 `fn_cls`，g++ 发 `_Z6fn_clsN1A1WE`；把定义交给
//    dcc、调用方交给 g++ 再链一次，交 `undefined reference to 'fn_cls(A::W)'`（对照：
//    同一对 TU 两侧都交 g++ 则链接并跑通）。命名空间作用域的 `void fn_ns (N::E)` 与顶层
//    scoped 的 `void fn_sc (Top)` 同样发裸名，而这三形走的都是本站没动过的路径，
//    可见「枚形参不进修饰名」是与 enum-head 无关的既有问题 ⇒ 单立 `D597`，本站不伪装成已修。
#include <cstdio>

enum Pre { pre1 = 1 };
enum class Top10 : unsigned char { t = 10 };
enum Opaq : int;

struct A1 {
  enum wide : unsigned long long { w = 7 };
  wide f;
};
struct A2 { enum class code : unsigned char { c = 5 }; code g; };
struct A3 { enum class E3 { a = 1 }; E3 h; };
struct A4 { enum E4 : int { b = 2 } v; };
struct A5 { enum E5 { d = 3 } e; };
struct A6 { unsigned x : 2; int : 3; unsigned y : 5; };
struct A7 { enum in7 : short { h = -3 } r; };
struct A8 { enum class sc8 : int { k = 11 } s; };
struct A9 { enum : int { a9 = 6 } t; };
struct A10 { enum E10 : unsigned { g = 4 } u; unsigned pad : 3; };
struct A11 { enum Outer { o11 } bf : 3; };
struct A12 { enum Pre m; void f (enum Pre); };
struct A13 { enum O1 : int; O1 o; };
struct A14 { enum class O2 : unsigned char; O2 p; };

long from_wide (A1::wide w) { return (long) w; }

int main () {
  A1 a1; a1.f = A1::w;
  printf ("s1_wide %d %zu\n", (int) a1.f, sizeof (A1));
  A2 a2; a2.g = A2::code::c;
  printf ("s2_code %d %zu\n", (int) a2.g, sizeof (A2));
  A3 a3; a3.h = A3::E3::a;
  printf ("s3_scoped %d %zu\n", (int) a3.h, sizeof (A3));
  A4 a4; a4.v = A4::b;
  printf ("s4_base_declarator %d %zu\n", (int) a4.v, sizeof (A4));
  A5 a5; a5.e = A5::d;
  printf ("s5_plain %d %zu\n", (int) a5.e, sizeof (A5));
  A6 a6; a6.x = 3; a6.y = 5;
  printf ("s6_bitfield_pad %d %d %zu\n", (int) a6.x, (int) a6.y, sizeof (A6));
  A7 a7; a7.r = A7::h;
  printf ("s7_signed_base %d %zu\n", (int) a7.r, sizeof (A7));
  A8 a8; a8.s = A8::sc8::k;
  printf ("s8_scoped_base_declarator %d %zu\n", (int) a8.s, sizeof (A8));
  A9 a9; a9.t = A9::a9;
  printf ("s9_anon_base %d %zu\n", (int) a9.t, sizeof (A9));
  A10 a10; a10.u = A10::g; a10.pad = 5;
  printf ("s10_then_bitfield %d %d %zu\n", (int) a10.u, (int) a10.pad, sizeof (A10));
  A11 a11; a11.bf = (A11::Outer) 1;
  printf ("s11_enum_bitfield %d %zu\n", (int) a11.bf, sizeof (A11));
  A12 a12; a12.m = pre1;
  printf ("s12_elaborated_member %d %zu\n", (int) a12.m, sizeof (A12));
  A13 a13; a13.o = (A13::O1) 21;
  printf ("s13_opaque_member %d %zu\n", (int) a13.o, sizeof (A13));
  A14 a14; a14.p = (A14::O2) 8;
  printf ("s14_scoped_opaque_member %d %zu\n", (int) a14.p, sizeof (A14));
  Top10 tt = Top10::t;
  printf ("s15_toplevel_scoped %d %zu\n", (int) tt, sizeof (Top10));
  Opaq oq = (Opaq) 33;
  printf ("s16_toplevel_opaque %d %zu\n", (int) oq, sizeof (oq));
  printf ("s17_param_symbol %ld\n", from_wide (A1::w));
  { enum Eb : int { lb = 4 } xb = lb;
    printf ("s18_block_base %d %zu\n", (int) xb, sizeof (xb)); }
  { enum class Lc : unsigned char { lc = 2 } yc = Lc::lc;
    printf ("s19_block_scoped_base %d %zu\n", (int) yc, sizeof (yc)); }
  { enum : unsigned { la = 7 } xa = la;
    printf ("s20_block_anon_base %d %zu\n", (int) xa, sizeof (xa)); }
  return 0;
}
