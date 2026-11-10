// D595 交叉夹具（g++ 逐值）—— 非类型实参是「具名常量」时，两侧都要折成**它所代表的值**。
//
// [temp.arg.nontype] + [temp.type]/1: 判定「同一个特化」看的是补全后的实参表，而一个
// 具名常量代表的是它的**值**，不是它的书写。于是 `pick<int, Ow::K_A>`、`pick<int, 1>`
// 与（默认式折出同一个常量的）`pd<int>` 三者必须是同一个类、同一个实例名、同一份布局。
//
// 修前分两处缺，且**两侧各缺一半**（这是本条最难看清的地方）：
//  1. **实参侧**：`static const int v = K_A;` 里的 `K_A` 属于**包围作用域**引入的枚举量，
//     而类体常量求值的环境只收本类自己那几枚（`class_decl_const_by_init` 只吃本体的
//     `Enum` 与先声明的静态成员）—— [basic.lookup.unqual]/1 那句「非限定名沿词法外层
//     向上找」在注册表里根本没有对应物 ⇒ `Ow::inner<T>::v` 恒折不出 ⇒ 拿它作默认式的
//     那族偏特化永不匹配。
//  2. **模式侧**：`template<> struct pd<T, Ow::K_A>` 里那一格是 `PatternArg::Concrete("Ow_K_A")`
//     —— 一个**名字键**。修前实参侧也停在名字上（`member_const_written_name` 把折不出值的
//     常量改写成书写名），于是「两侧都是名字」碰巧比得中：实测靶写在 `namespace` 里就绿，
//     把同一份声明搬进 `struct` 里就红。那份绿是运气，不是判据。
// 落地把「具名常量 → 值」收成**一座**真源（新增 `TemplateRegistry::scope_consts`，
// 类作用域与命名空间作用域用**同一个** `collect_class_consts` 取值口径），四个接入点共用它：
// 类体求值环境的词法外层链、实参折叠里限定名的常量身份、偏特化模式里 Concrete 段的常量身份、
// 以及模式里**裸名**那一段按「声明所在的那一级作用域 → 它的词法外层」逐级问
// （[basic.lookup.unqual]/1 的第一层是作用域自己，不是它的外层 —— 少这一格就是语料里
//  `unknown class type: …int_traits<…binary_traits<…>::result_type>` 那 17 枚 TU）。
// 只改**认得出**的那一段：是类型（`int` / `Foo` / `ns::Bar`）/ 表里没有 / 歧义 ⇒ 原样留着，
// 于是既有的「按书写名比」通道（D208/D375 那两条）一字不动，只增归一、不收紧既有匹配。
//
// 界外（本站按实测另立一条，不混进本条）：
//  * `D596` 🔴 —— **实例类体里一枚「枚举类型」的 `static const` 成员，读数交垃圾值**。
//    三形对照（同一份源码、同一次构建，`/tmp/d595/v_enum.cpp`）：
//    `namespace N { enum F { A = 5 }; struct J { static const F v = A; }; }` 读 `N::J::v`
//    交 `5`（普通类 + 枚举类型 ⇒ 绿）；`struct O { template<typename T> struct I {
//    static const int v = 5; }; }` 读 `O::I<int>::v` 交 `5`（实例 + 整型 ⇒ 绿）；
//    两者的合取 `static const F v = A;` 写在 `O::I<T>` 里交 `12582912`（**实例 × 枚举类型**）。
//    `.o` 里根本没有那枚静态成员的实体（`.data`/`.bss` 大小为 0），所以坏在「实例体的枚举
//    类型静态成员怎么落地」这一问上，与折叠、与特化匹配都不同题 ⇒ 单立一条，本夹具因此
//    **一律把成员的声明类型写成 `int`**（初值仍是枚举项名，那才是本站要测的那一格）。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    ns_a 1      命名空间作用域的枚举量作非类型实参（修前也绿，但绿在名字键上）
//    ns_b 2      同一枚枚举的另一个枚举量 —— 值不同就选不同的特化
//    ow_a 1      **类作用域**的枚举量作非类型实参（本站新增那一格，修前红）
//    default 7   默认式是 `Ow::inner<T>::v`：初值里的枚举量在包围类作用域里，修前折不出
//    literal 7   `pd<int, 1>` 与 `pd<int>` 必须是**同一个**特化（名字键做不到这一条）
//    written 7   `pd<int, Ow::K_A>` 同理 —— 三种书写一份实体
//    other 0     反向半边①：`pd<int, 2>` 谁也不许塌过来（折成值不等于把不同值并成一格）
//    type_a 0    反向半边②：`Ow::kind` 与 `ns::kind` 是**两个类型**，枚举量查找不许吃类型名
//    type_b 1    反向半边③：同一个枚举类型自己与自己仍相等（归一只动常量，不动类型身份）
//   —— 以下四行是「模式侧裸名」那一形（= 语料 17 枚 TU 的榜首，gcc/wide-int.h:432-435 的
//      `binary_traits` + :450 的偏特化）。查找的**第一层是声明所在的那一级作用域**，不是
//      它的外层；只走「词法外层链」会跳过这一层 ⇒ 偏特化永不选中 ⇒ 链末 `::result_type`
//      落回没有体的前置声明（`cannot resolve qualified type-id`）。
//    bt_head 5   `bt<AA, BB>`：两个默认段 `it<T>::pt` 都折成 `VAR`(=3)，选中 `VAR, VAR` 那一枚
//    bt_written 5 同一枚偏特化的**显式书写**（裸枚举量的限定名）—— 与上一行同一个实例
//    bt_flex 9   `FLEX, FLEX`(=0,0) 落进另一枚偏特化：折成值 ≠ 把两档枚举量并成一格
//    alias 1     `is_same<int, bt<AA,BB>::result_type>` —— 链末别名当**模板实参**时目标类型
//                必须真的取到（这条红过：修前它报 `cannot resolve qualified type-id`）
#include <cstdio>

namespace ns { enum kind { K_A = 1, K_B = 2 }; }

struct Ow {
  enum kind { K_A = 1, K_B = 2 };
  template<typename T> struct inner { static const int v = K_A; };
};

template<typename T, int PT> struct pick { static const int branch = 0; };
template<typename T> struct pick<T, 1> { static const int branch = 1; };
template<typename T> struct pick<T, 2> { static const int branch = 2; };

template<typename T, int PT = Ow::inner<T>::v> struct pd { static const int branch = 0; };
template<typename T> struct pd<T, 1> { static const int branch = 7; };

// 语料形状: 枚举类型的非类型形参 + **依赖默认式** + 模式里写**裸枚举量**
namespace wi {
enum precision_type { FLEX, VAR = 3 };
template<typename T> struct it;
template<typename T1, typename T2,
         enum precision_type P1 = it<T1>::pt,
         enum precision_type P2 = it<T2>::pt> struct bt;
template<typename T1, typename T2> struct bt<T1, T2, VAR, VAR> {
  static const int branch = 5;
  typedef int result_type;
};
template<typename T1, typename T2> struct bt<T1, T2, FLEX, FLEX> {
  static const int branch = 9;
};
template<typename T> struct it { static const enum precision_type pt = VAR; };
}
struct AA {}; struct BB {};

template<typename A, typename B> struct is_same { static const int v = 0; };
template<typename A> struct is_same<A, A> { static const int v = 1; };

int main () {
  printf ("ns_a %d\n", pick<int, ns::K_A>::branch);
  printf ("ns_b %d\n", pick<int, ns::K_B>::branch);
  printf ("ow_a %d\n", pick<int, Ow::K_A>::branch);
  printf ("default %d\n", pd<int>::branch);
  printf ("literal %d\n", pd<int, 1>::branch);
  printf ("written %d\n", pd<int, Ow::K_A>::branch);
  printf ("other %d\n", pd<int, 2>::branch);
  printf ("type_a %d\n", (int) is_same<Ow::kind, ns::kind>::v);
  printf ("type_b %d\n", (int) is_same<Ow::kind, Ow::kind>::v);
  printf ("bt_head %d\n", wi::bt<AA, BB>::branch);
  printf ("bt_written %d\n", wi::bt<AA, BB, wi::VAR, wi::VAR>::branch);
  printf ("bt_flex %d\n", wi::bt<AA, BB, wi::FLEX, wi::FLEX>::branch);
  printf ("alias %d\n", (int) is_same<int, wi::bt<AA, BB>::result_type>::v);
  return 0;
}
