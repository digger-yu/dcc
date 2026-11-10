// 缺陷 D608：类内 `static const` 的初值引用**本类的成员枚举量**时折不出（静默错值 / 假拒），
// 而修复它的那一遍前置登记又暴露出第二问——「这条成员已经登记过了」绝不能按**名字**判。
//
// 两半成因（同一座 `build_class_members` 的第 0b 遍）：
//  1. D31 立的前置登记带着一道窄判据：「某枚非静态数据成员的**类型**里出现这枚枚名」才提前
//     `register_enum`。于是 `struct A { enum E { e = 3 }; static const int sv = e; };` 这种
//     「枚只被初值用、没有字段用它」的形状要到第 3 遍才登记，而第 0c 遍的初值折叠在此之前 ⇒
//     折不出、且不进任何重试队列（裸名拼写 `missing=false`），使用点读表落空退化成
//     `Global(成员)`，读回一枚从未分配存储的槽。枚举没有类体与方法体，提前登记不触碰
//     complete-class context（D20 对外层字段注册时机的顾虑碰不到）⇒ 判据就该是
//     「本类的每一枚成员枚举」，不再问有没有字段用它。实测 `kbare` 修前读 **16777216**
//     （垃圾），`kbody` 读 **-156190804**，`kcase` 干脆假拒 `case label must be an integer
//     constant expression`。
//  2. 判据一宽，「已经抬过」这份记录就成了正确性问题：parser 给匿名枚举的占位名是**固定**的
//     `_anon`（`parser.rs` `parse_enum_decl`），同一个类里两枚匿名枚同名。按名字记录再按名字
//     跳过，第 3 遍就会把**第二枚**也跳掉 ⇒ 它的枚举量从不登记，`A::b` 报
//     `'b' not found in qualified name`、模板实例里报
//     `identifier '__dcc_template_S_n7' is not a value (它登记的类别是 class)`。
//     改为按**成员在成员表里的位置**跳过（嵌套类臂同一套按名去重一并改）。
//     这与第 1 半是同一句话：**名字从来不是成员的身份**。
//
// 本站刻意**不**顺手收的隔壁问（各自实测分格、另立条）：
//  * `D609`：初值引用**本类之外**的具名常量（基类裸名 `j4`、文件作用域 `j5`、命名空间 `j10`）
//    仍折不出 —— 前置遍只管本类成员，跨作用域的那一份是另一格；
//  * `D603`：同一件事发生在**模板实例体**里（实参写属主类的成员枚量）仍折不出；
//  * `D606`：`enum E1 { x = 1 }; enum E2 { x = 2 };` 同一类里两枚 unscoped 枚举重名枚举量，
//    g++ **拒**（`error: 'x' conflicts with a previous declaration`），dcc 编得过还读出 `1 2`
//    ⇒ 又一枚假收，本站把它记进 `D606` 的证据里，不在这里加判据。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致；括号里是修前那一枚二进制的读数。
// 本 TU 在两枚修前二进制下都**整本编不过** —— D605 态首错 `case label must be an integer
// constant expression`、D608 第一版首错 `undeclared identifier: y (使用点: f)`，因此下面那些
// 逐行「修前读数」取自拆开的单形面 `kbare`/`kqual`/`ksecond`/`kbody`/`kcross`，
// 而硬错形状（`anon_two`/`anon_three`/`anon_body`/`bound_witness`/`tmpl_anon_two`）直接记错误原文):
//    bare_name 3        初值是**裸名**枚量 `static const int sv = e;`（修前 16777216 = 垃圾）
//    qual_name 3        同一形写成 `(int) e`（修前 16777216）
//    second_order 6     二阶引用 `twice = (int) e * 2`（修前 16777216）
//    member_body 3      成员函数体里读 `sv`（修前 -156190804 = 读栈垃圾）
//    cross_owner 4 9    两枚**同名**成员枚住在不同类，各取自己属主的值
//                       （修前 16777216 4 —— 第一枚垃圾、第二枚读到邻居家的 4，即 `D607`）
//    case_label X       枚量初值折出的常量要能当 case label 用（修前假拒，整条 TU 编不过）
//    anon_two 3 4       同类里**两枚匿名枚**，第二枚的枚举量必须照登（D608 第一版红：
//                       `'b' not found in qualified name`）
//    anon_three 1 2 3   三枚匿名枚，每枚的值都不同 ⇒ 名字相同也取不到别人家的值（同上，红在 b）
//    anon_then_named 3 4  匿名枚 + 具名枚各一（控制组：两枚名字本就不同，三个版本都绿）
//    anon_body 11       匿名枚的两枚枚举量在成员函数体里相加（D608 第一版红：
//                       `undeclared identifier: y (使用点: f)`）
//    bound_witness 5    `char buf[A::b + 1]` —— 第二枚匿名枚的量当数组边界 ⇒ **布局**半边读数
//                       （D608 第一版整条 TU 编不过）
//    tmpl_anon_two 7 21 模板实例里两枚匿名枚、初值都是依赖式（D608 第一版红：
//                       `identifier '__dcc_template_S_n7' is not a value`；D605 态绿 ⇒ 这一形
//                       纯粹是本站前置登记那一遍自己引进的回归）
#include <cstdio>

struct BareName {   // 枚只被初值用：没有任何字段的类型里出现 `E`
  enum E { e = 3 };
  static const int sv = e;
};
struct QualName {
  enum E { e = 3 };
  static const int sv = (int) e;
};
struct SecondOrder {
  enum E { e = 3 };
  static const int twice = (int) e * 2;
};
struct InBody {
  enum E { e = 3 };
  static const int sv = e;
  int f () { return sv; }
};
struct AOwn { enum E14 : int { z = 4 }; static const int sv = (int) E14::z; };
struct BOwn { enum E14 : int { z = 9 }; static const int sv = (int) E14::z; };
struct AnonTwo { enum { a = 3 }; enum { b = 4 }; };
struct AnonThree { enum { a = 1 }; enum { b = 2 }; enum { c = 3 }; };
struct AnonThenNamed { enum { a = 3 }; enum K { b = 4 }; };
struct AnonBody { enum { x = 5 }; enum { y = 6 }; int f () { return x + y; } };
template <int V> struct S { enum { p = V }; enum { q = V * 3 }; };

int main () {
  printf ("bare_name %d\n", BareName::sv);
  printf ("qual_name %d\n", QualName::sv);
  printf ("second_order %d\n", SecondOrder::twice);
  InBody ib;
  printf ("member_body %d\n", ib.f ());
  printf ("cross_owner %d %d\n", (int) AOwn::sv, (int) BOwn::sv);
  switch (1) { case (int) BareName::sv: printf ("case_label %d\n", 0); break; default: printf ("case_label X\n"); }
  printf ("anon_two %d %d\n", AnonTwo::a, AnonTwo::b);
  printf ("anon_three %d %d %d\n", AnonThree::a, AnonThree::b, AnonThree::c);
  printf ("anon_then_named %d %d\n", AnonThenNamed::a, AnonThenNamed::b);
  AnonBody ab;
  printf ("anon_body %d\n", ab.f ());
  char buf[AnonTwo::b + 1];
  printf ("bound_witness %zu\n", sizeof (buf));
  printf ("tmpl_anon_two %d %d\n", S<7>::p, S<7>::q);
  return 0;
}
