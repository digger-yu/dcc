// D592 交叉夹具（g++ 逐值）—— 依赖限定别名**用作模板实参**时，必须折成它所表示的类型。
//
// [temp.arg.type]/3 + [temp.type]/1: 两个实参是不是**同一个类型**，看的是别名背后的
// 那个类型，不是书写的链 —— `is_same<typename tr_typedef<int>::val, int>` 里两侧就是
// 同一个 `int`，偏特 `is_same<A,A>` 必须被选中。同理 [temp.spec.partial.order]/1 的
// 「更专用」比较、[temp.inst]/7 的「为确定实参类型而隐式实例化」都建立在这一条上。
//
// 修前它**编得过、值错**（静默错值，这是本条 🔴 的理由）：`src/cpp/template.rs` 的
// `instance_class_of` 只认 `inst_cache` —— 「实例必须已由引用点建起来」这一前提在折叠
// 实参这条路上不成立：`instantiate_class` 折实参发生在任何实例被建起来**之前**，于是
// 头段 `tr_typedef<int>` 还在缓存外，链折不动，两个实参落到两个键上，偏特选不中，
// 静默交主模板的 `0`。实测（修前 `/tmp/d592/m0.cpp`）：g++ `a 1 b 1 c 1 d 1 e 1 f 3`
// / dcc `a 0 b 1 c 1 d 1 e 0 f 3` —— 六格里**只有**「限定链当模板实参」那两格翻。
//
// 落地按「决定只有一座」收：把 `instantiate_class` 三臂（全特化 > 偏特化 > 主模板）的
// **决定**抽成只读的 `plan_class_inst`，`instance_class_of` 缓存没命中时按需把同一个
// 决定算一遍（不写缓存、不记账 —— 真正的实例化仍在使用点做，D301/D440/D451 的账照旧）。
// 环预算另起一把全局刻度 `MAX_ON_DEMAND_PLAN`（实参里再套链时 `fold_arg` 自己的 depth
// 每进一次折叠都从 0 起算，帮不上这一层）。
//
// 界外（本站按实测划清，不含糊）：
//  * `D594` 仍在 —— 别名用作**实例体的字段类型**时头段实例依旧没人要：
//    `template<typename T> struct box_e { typedef typename traits_e<T>::kind kind; kind f; };`
//    实测修后照旧 `unknown class type: kind (使用点: __dcc_template_box_e_int)`
//    （/tmp/d591/f_field.cpp）；把同一句先 `(void) sizeof (traits_e<int>::kind)` 就绿
//    （/tmp/d591/f_demand.cpp 逐值正确）。那一问归位在使用点如何交出头段实例，不在这里。
//  * `D593` 仍在 —— 带底层类型的 `enum E : U` 写在类体里被解析成位域（与模板无关）。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    head 1     头段直接是实例：`tr_typedef<int>::val` vs `int` —— 本站榜首那一格
//    through 1  别名指向另一条链：`use_p<int>::ty` 的目标本身还是 `tr_typedef<T>::val`
//    both 1     **两侧都是链**且两枚头段实例都还没建过 —— 折叠必须各自按需建起来
//    deep 1     三跳链（`deep<short>::ty2 → use_p<short>::ty → tr_typedef<short>::val`）
//    spec 2     全特化 `wrap<int>` 由一条链实参选中 —— 同一道折叠也管特化匹配
//    self 1     反向半边①：同一条链与自己仍是同一个类型（修前就绿，不许被改动翻坏）
//    plain 1    反向半边②：普通类（非实例）里的 typedef 走的是另一条既有真源
//    diff 0     反向半边③：`tr_typedef<long>::val` 与 `int` 是**两个**类型 ——
//               折叠只认目标，不许把不同实参塌成同一个键（塌了就是静默错类型）
#include <cstdio>

template <typename A, typename B> struct is_same { static const int v = 0; };
template <typename A> struct is_same<A, A> { static const int v = 1; };

template <typename T> struct tr_typedef { typedef T val; };
template <typename T> struct use_p { typedef typename tr_typedef<T>::val ty; };
template <typename T> struct deep { typedef typename use_p<T>::ty ty2; };
struct N { typedef int ty; };

template <typename T> struct wrap { static const int v = 1; };
template <> struct wrap<int> { static const int v = 2; };

int main () {
  printf ("head %d\n", (int) is_same<typename tr_typedef<int>::val, int>::v);
  printf ("through %d\n", (int) is_same<typename use_p<int>::ty, int>::v);
  printf ("both %d\n",
          (int) is_same<typename use_p<int>::ty, typename tr_typedef<int>::val>::v);
  printf ("deep %d\n", (int) is_same<typename deep<short>::ty2, short>::v);
  printf ("spec %d\n", (int) wrap<typename use_p<int>::ty>::v);
  printf ("self %d\n", (int) is_same<typename use_p<int>::ty, typename use_p<int>::ty>::v);
  printf ("plain %d\n", (int) is_same<N::ty, int>::v);
  printf ("diff %d\n", (int) is_same<typename tr_typedef<long>::val, int>::v);
  return 0;
}
