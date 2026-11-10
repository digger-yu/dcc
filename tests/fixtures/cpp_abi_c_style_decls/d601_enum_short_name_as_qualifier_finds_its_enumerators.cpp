// 缺陷 D601：类内以「枚的短名 `::` 枚举量」取枚举量时整条查找落空。
// 限定名访问 (`CppExpr::QualifiedAccess`) 的那圈把查找作用域**从 `global_scope()` 起算**，
// 逐段下钻；`CxxSymbolKind::Enum` 那一臂旧实现只置一个 `is_enum` 标志、**不动 `scope`**
// （注释写的是「enum 成员注册在枚举类型的当前 scope」），于是末段枚举量一直在
// **全局作用域**里查 —— 类内成员体里写 `E14::z` 交回 `'z' not found in qualified name
// (完整路径 E14::, 限定符解析为类别名 '<not a class>')`。从属主类起写的完整路径
// `A::E14::z` 恰好先把 scope 切到了类作用域，才显得是通的；顶层 `Top::t` 的枚量本来就
// 注在全局作用域，也通。⇒ 变量只剩「限定符是不是枚的短名」。
//
// 修法（`sema.rs::enumerators_of_enum` 一座真源 + 限定圈一处收口）：枚作限定符时末段的
// 查找范围是**这枚枚自己的枚举量集合**，判据取 `D492` 那份身份（枚举量的 `ty` 是
// `CxxType::Enum(这枚枚)`），不是作用域、更不是按名回退。
// 为什么不能写成「把 scope 切到枚的声明处作用域再按名查」—— 本站第一版就是这么写的，
// 实测退化：dcc 把**两类**枚举量都注入包围作用域（`D493` 界内的 laxness，本站不顺手收紧），
// 于是 `struct A { enum E14 { z }; enum class E13 { m }; };` 里的 `E14::m` 从修前的**拒收**
// 变成**接受**（g++ 实测拒：`'m' is not a member of 'A::E14'`）⇒ 静默错值。身份判据把这条
// 串门一并挡住；`final_class` 同时在枚那一臂被清掉 —— 基类链也不是枚的查找入口。
//
// 本站刻意**不收紧** scoped 枚举的另一半 laxness：`enum class` 的枚量按标准不该出现在
// 外层作用域，dcc 今天把两类枚量都注入包围作用域 —— 那是 `D493`（枚举↔整型转换的两侧
// 询问）界内的问，本站不顺手改，免得把「已接受的合法程序」之外的事混进这一格。
// 但这一 laxness 只留在**非限定**名字那条路上；限定名 `E14::m` 的范围由枚的身份圈定，
// 这正是本站为什么按身份筛而不是按作用域查。
//
// 反向件（`/tmp/d601/*.cpp` 同一枚二进制，修前→修后）：
//   红→绿：成员体赋值 `f = E14::z`、构造初值 `: f (E14::z)`、scoped 枚赋值 `g = E13::m`、
//           `(int) E13::n`、嵌套类体内用短名 `E13::m`
//   照旧绿（不许动）：`static const int sv = (int) E13::m`、数组边界 `arr[(int) E13::n]`、
//           `case E14::z`、默认实参 `int k = E14::z`、模板实参 `Box<(int) E14::z>`、
//           完整路径 `A::E14::z`、顶层 `Top::t`、裸枚量 `z`、类外 `A::E14::z`、`sizeof (E13)`
//   照旧红（两枚守卫件，都与 g++ 同向）：
//     · `E14::notAThing`（谁都没有的名字）⇒ 拒；证明修法不是「凭空造一个」。
//     · `E14::m`（`m` 属于邻枚 `E13`）⇒ 拒；证明查找范围不是「枚的声明处作用域按名查」。
//       这一枚是本站第一版的**退化件**（见上），留着它才让「只切作用域」这种写法有地方红。
//   另有 `int f () { enum E { q }; return (int) E::q; }` 红在**语句作用域的枚举声明**
//           （`unsupported statement kind: OpaqueStmt(" E { q = 7 }; …")`）⇒ 那是 `D599`，
//           与限定符解析无关，本站不混进来。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    body_assign 4        成员体赋值：`f = E14::z`（修前编译期拒）
//    ctor_init 4          构造初值列里用短名限定枚量
//    scoped_assign 3      scoped 枚：`g = E13::m`
//    scoped_cast 5        scoped 枚：`(int) E13::n`
//    nested_short 3       嵌套类的方法体里用**短名** `E13::m`（完整路径那形本来就通）
//    static_member 3      控制组：`static const int sv = (int) E13::m`（常量折叠那条路修前就通）
//    array_bound 20       控制组：`int arr[(int) E13::n]` ⇒ 边界取到 5，尺寸 4×5
//    case_label 1         控制组：`case E14::z:`
//    default_arg 4        控制组：默认实参 `int k = E14::z`
//    tpl_arg 8            控制组：枚量作**非类型模板实参** `Box<(int) E14::z>`，读数取实例的
//                         `sizeof`（`int` + `char` = 8）。刻意不取 `Box<V>::got` 那一形：
//                         `enum { got = V }` 折不出（读回 0）、`static const int got = V` 也折
//                         不出（读回栈垃圾）⇒ 那是 `D602`，与本站无关，不许混进这一格。
//    dup_short 4          **身份件**：全局另有 `enum G { dup = 100 }`，类内 `enum E14 { dup = 4 }`，
//                         `E14::dup` 必须是 4。按名回退（或查错作用域）会取到 100。
//    full_path_ctrl 4     控制组：完整路径 `A::E14::z`
//    top_scoped_ctrl 3    控制组：顶层 scoped 枚 `Top::t`
//    bare_ctrl 4          控制组：裸枚量名 `z`
//    outside_ctrl 4       控制组：类外初值 `int x = (int) A::E14::z`
//    sizeof_ctrl 4        控制组：`sizeof (E13)`（短名作**类型名**用，走另一座门）
#include <cstdio>

struct A {
  enum E14 : int { z = 4 };
  enum class E13 : int { m = 3, n = 5 };
  E14 f;
  E13 g;
  static const int sv = (int) E13::m;
  int arr[(int) E13::n];
  A () : f (E14::z), g (E13::m) {}
  int body_assign () { f = E14::z; return (int) f; }
  int scoped_assign () { g = E13::m; return (int) g; }
  int scoped_cast () { return (int) E13::n; }
  int pick (int k) { switch (k) { case E14::z: return 1; default: return 0; } }
  int d (int k = E14::z) { return k; }
  template <int V> struct Box { int v; char c; };
  int tpl_arg () { return (int) sizeof (Box<(int) E14::z>); }
  int full_path () { return (int) A::E14::z; }
  int sizeof_short () { return (int) sizeof (E13); }
  struct Inner {
    int nested_short () { return (int) E13::m; }
  };
};

struct B {
  enum E14 : int { z = 4 };
  E14 f;
  B () : f (E14::z) {}
};

enum G : int { dup = 100 };            // 与下面那枚枚**同名**的枚举量，住在全局作用域
struct C {
  enum E14 : int { dup = 4 };
  int f () { return (int) E14::dup; }  // 必须是 4：查找范围由枚的身份决定
};

enum class Top { t = 3 };
int top_scoped () { return (int) Top::t; }
int x_outside = (int) A::E14::z;

int main () {
  A a;
  printf ("body_assign %d\n", a.body_assign ());
  B b;
  printf ("ctor_init %d\n", (int) b.f);
  printf ("scoped_assign %d\n", a.scoped_assign ());
  printf ("scoped_cast %d\n", a.scoped_cast ());
  A::Inner in;
  printf ("nested_short %d\n", in.nested_short ());
  printf ("static_member %d\n", A::sv);
  printf ("array_bound %zu\n", sizeof (a.arr));
  printf ("case_label %d\n", a.pick (4));
  printf ("default_arg %d\n", a.d ());
  printf ("tpl_arg %d\n", a.tpl_arg ());
  C c;
  printf ("dup_short %d\n", c.f ());
  printf ("full_path_ctrl %d\n", a.full_path ());
  printf ("top_scoped_ctrl %d\n", top_scoped ());
  printf ("bare_ctrl %d\n", (int) a.f);
  printf ("outside_ctrl %d\n", x_outside);
  printf ("sizeof_ctrl %d\n", a.sizeof_short ());
  return 0;
}
