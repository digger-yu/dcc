// 缺陷 D605：类内 `static const` 的初值写成「枚名 `::` 枚量」时，读取口拿不到值 —— 使用点先于
// 那一遍重折，就退化成 `Global(成员)` 去读一枚从未分配存储的槽（**静默错值，无任何诊断**）。
//
// 成因一句话（三处各一半，本站一次收齐，因为它们是同一条问句「这枚常量此刻有值吗」的三段）：
//  1. `scoped_enumerator_value` 只把「限定符是不是一枚枚」当守卫，取值却交给
//     `enumerator_value_for_name` —— 那是一座**按名在作用域链上**的查找。枚举量住在**枚的声明处
//     作用域**，而折叠语境的作用链由使用点决定：类内初值、单态化代回实例体的那一份都够不着
//     属主类的枚量 ⇒ 折不出。改问 D601 立的 `enumerators_of_enum`（按**枚的身份**圈定）。
//  2. `finish_pending_static_const_folds` 那一遍跑在**全局作用域**，而初值是在类体里写的
//     （[class.mem] 的 complete-class context）⇒ 重折时限定符 `E13` 自己都解析不到。重折前把
//     `current_class`/`current_scope` 摆回顾主类，折完还原。
//  3. 值最终折出来了，可**使用点早就降级完了**：顶层自由函数体在第二遍建，重折在第二遍之后 ⇒
//     `class_const_value` 读表落空，如实发了一枚全局变量地址。修法是在唯一的读取口上补
//     「未决条目就地重折」这一层，用同一个入口、同一条取值权威、同一份类作用域环境。
//
// 为什么必须是读取口这一层，而不是把重折提前：提前无处可提前 —— 重折要等所有类登记完，而
// 使用点与类登记的先后是源码决定的。为什么环境（`class_scope_const_env`）只收**已登记**的值：
// 环境若也走去重折，就会 环境→重折→环境 无限递归（实测栈溢出 core dump，加守卫前）。
//
// 本站刻意**不**顺手收的隔壁问（各自实测分格、另立条）：
//  * `D603`（仍红）：同一件事发生在**模板实例体**里时仍折不出（`Box<(int) E14::z>::got` 读栈垃圾）——
//    实例体的作用域链根本不到属主类，是另一格；
//  * `D606`：`E14::m`（`m` 属邻枚 `E13`）与互指初值（`a = B::x` 且 `x = A::a`）g++ **拒**，
//    dcc 编得过并读回垃圾 ⇒ 假收；本站的重入守卫只保证「不炸栈」，不把它变成响亮报错；
//  * `D607`：两枚**同名**的成员枚住在不同类时取到别人家的值（`h2`/`h6` 实测）；
//  * `D608`：类内**裸名**引用一枚还没登记的同类常量（`static const int twice = sv * 2`）不进待折池
//    （`is_qual_const_shape` 只认限定名形状）⇒ 照旧静默错值。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致。修前那一枚二进制**整本 TU 编不过**：
// `array bound 'A::sv * 4' is not an integer constant expression` —— 把那一行去掉后逐行读
// `16777216 / 栈垃圾 / 16777216 / …`（详见本站进度页第四节）:
//    scoped_enum 3 5        类内 `enum class` 的两个枚量各作初值
//    fixed_enum 4           `enum E : int` 固定底层类型那形
//    nonfixed_enum 6        无 enum-base 的非固定一族（`D598` 的值规则要用它，故值必须真对）
//    ns_enum 5              命名空间里的枚经 `ns::E::q` 跨进类内初值
//    global_enum 8          控制组：全局枚（修前就绿，因枚量恰好住在全局作用域）
//    read_member_body 3     从成员体里裸读 `sv`
//    read_qualified 3       从成员体里写全 `A::sv`
//    read_arith 6           `sv + 0`/`sv * 2` 之类算式里的读（值对才能算对）
//    bound_witness 12       布局作证：`char buf[A::sv * 4]` ⇒ 12 字节（修前这一形**硬报错**）
//    bound_second 4         布局作证：第二枚边界 `char buf2[A::sv + 1]` ⇒ 4 字节
//    chain 7 7 7            链式：枚 → C::k → B::b → A::a 三跳各读 7
//    direct_bound 16        控制组：类内数组边界 `int arr[(int) E14::z]` ⇒ 4×4=16（修前就绿）
//    case_label 1           控制组：`case E14::z:`（修前就绿）
//    expr_path 3            控制组：成员体表达式 `(int) E13::m`（`D601` 站修的正是这一路）
//    outer_inner 9          嵌套类的成员枚，限定符是内层的短名
//    two_values 3 5         同一枚枚的两个枚量各读各的，不许递增串味

#include <cstdio>

enum G17 : int { g = 8 };

namespace ns {
enum N16 : int { q = 5 };
}

struct A {
  enum class E13 : int { m = 3, n = 5 };
  static const int sv = (int) E13::m;
  static const int sv2 = (int) E13::n;
  int body_read () { return sv; }
  int qual_read () { return A::sv; }
  int arith_read () { return sv + 0; }
  int dbl_read () { return A::sv * 2; }
  int expr_path () { return (int) E13::m; }
  int case_label (int k) { switch (k) { case (int) E13::m: return 1; default: return 0; } }
  struct Inner {
    enum Deep : int { d = 9 };
    static const int iv = (int) Deep::d;
  };
};

struct B {
  enum E14 : int { z = 4 };
  static const int sv = (int) E14::z;
  int arr[(int) E14::z];
  int bound_witness () { return (int) sizeof (arr); }
};

struct C {
  enum E15 { w = 6 };
  static const int sv = (int) E15::w;
};

struct D {
  static const int sv = (int) ns::N16::q;
};

struct E {
  static const int sv = (int) G17::g;
};

struct ChainC {
  enum Q : int { c = 7 };
  static const int k = (int) Q::c;
};
struct ChainB { static const int b = ChainC::k; };
struct ChainA { static const int a = ChainB::b; };

char buf[A::sv * 4];
char buf2[A::sv + 1];

int main () {
  A a;
  B b;
  printf ("scoped_enum %d %d\n", A::sv, A::sv2);
  printf ("fixed_enum %d\n", B::sv);
  printf ("nonfixed_enum %d\n", C::sv);
  printf ("ns_enum %d\n", D::sv);
  printf ("global_enum %d\n", E::sv);
  printf ("read_member_body %d\n", a.body_read ());
  printf ("read_qualified %d\n", a.qual_read ());
  printf ("read_arith %d %d\n", a.arith_read (), a.dbl_read ());
  printf ("bound_witness %d\n", (int) sizeof (buf));
  printf ("bound_second %d\n", (int) sizeof (buf2));
  printf ("chain %d %d %d\n", ChainA::a, ChainB::b, ChainC::k);
  printf ("direct_bound %d\n", b.bound_witness ());
  printf ("case_label %d\n", a.case_label (3));
  printf ("expr_path %d\n", a.expr_path ());
  printf ("outer_inner %d\n", A::Inner::iv);
  printf ("two_values %d %d\n", (int) A::sv, (int) A::sv2);
  return 0;
}
