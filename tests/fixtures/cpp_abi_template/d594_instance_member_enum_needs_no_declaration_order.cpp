// D594 交叉夹具（g++ 逐值）—— 限定链末跳取到**实例体的成员枚举**时，那个摊平名不许
// 依赖「属主实例是否已被 sema 声明过」。
//
// 现场形状来自 `gcc/wide-int.h` 那一族：`wi::binary_traits<…>::result_type` /
// `int_traits<…>::precision_type` 之类的成员别名，其目标本身是**另一枚实例**里的成员枚举。
// 链的真源只有一座（`TemplateRegistry::resolve_type_chain` → `resolve_links` →
// `class_alias_target_here`），它按 D232/D591 把成员枚举与 typedef 同等对待，交回的是
// **实例体里实际登记的那个名字** —— 也就是被 D301 那座编码器摊平过的
// `__dcc_template_<属主>_<短名>`。可这个名字要成为一枚符号，过去只有「正式遍走到属主类」
// 那一刻才会发生：
//  * 嵌套**类**没有这一问 —— 第 0 遍 `register_classes_deep` 就把它前置登记了；
//  * 成员**枚举**漏在同一处 —— `register_enums_deep`（D117）的注释写死「本遍**不**递归进类体」，
//    而 D492 的实例预登记遍 `predeclare_one_instance_class` 只转 `decl_only_member`
//    认得的那四形（成员函数 / 构造 / 析构 / 运算符）。
// 于是「属主实例排在消费者之后」的书写就在符号表与实例作用域两头落空，报
// `unknown class type: kind (使用点: __dcc_template_box_e_int)` —— 而同一份源码前面加一句
// `(void) sizeof (traits_e<int>::kind);` 就逐值正确（下面 `demand` 那一行）。换个顺序就绿
// ⇒ 答案属于发射序，不属于程序（`D591` 站记过同一副信号）。
//
// 落地只补那一格：实例预登记遍在函数声明之前，先把**成员枚举**按同一个
// `build_class_member` 的枚举臂登记一次。登记实现不换（`register_enum` 在同作用域里复用
// 已有同名 Enum 符号），所以正式遍重走不会产生第二枚 —— `resolve_enum_symbol` 的全局回退
// 要求唯一候选，枚数一多就判歧义、反把解析退回 `unknown class type`。
//
// 五行覆盖面（每行都是一次「类型位置」，位置不同则路径不同）：
//  * `field`        字段类型 = 一跳成员别名，目标是另一枚实例的成员枚举（本站那一格）
//  * `demand`       同一份程序先要一次实例 ⇒ 修前就绿，本站不许变坏（顺序对照的控制组）
//  * `chain`        两跳成员别名链（`mid_t<T>::leaf` 再指到 `inner_t<T>::leaf`）
//  * `nested_class` 同形但目标是**嵌套类** ⇒ 修前就绿的另一格，钉住「缺的只是枚举」
//  * `param`        函数形参类型位置，直接写 `box_p<int>::kind`（报出来的正是摊平名本身）
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//   field 2 / demand 2 / chain 11 / nested_class 3 / param 4
#include <cstdio>

template <class T> struct traits_e { enum kind { k_small = 2 }; };
template <class T> struct box_e {
  typedef typename traits_e<T>::kind kind;
  kind f;
};

template <class T> struct inner_t { enum leaf { l = 11 }; };
template <class T> struct mid_t { typedef typename inner_t<T>::leaf leaf; };
template <class T> struct outer_t {
  typedef typename mid_t<T>::leaf leaf;
  leaf f;
};

template <class T> struct outer_c { struct leaf { int a; }; };
template <class T> struct user_c {
  typedef typename outer_c<T>::leaf leaf;
  leaf f;
};

template <class T> struct traits_p { enum kind { k = 4 }; };
template <class T> struct box_p { typedef typename traits_p<T>::kind kind; };
int use (typename box_p<int>::kind x) { return x; }

template <class T> int probe () { return (int) sizeof (typename traits_e<T>::kind); }

int main () {
  box_e<int> be;
  be.f = traits_e<int>::k_small;
  printf ("field %d\n", (int) be.f);
  (void) sizeof (traits_e<int>::kind);
  box_e<int> be2;
  be2.f = traits_e<int>::k_small;
  printf ("demand %d\n", (int) be2.f);
  outer_t<int> oe;
  oe.f = inner_t<int>::l;
  printf ("chain %d\n", (int) oe.f);
  user_c<int> uc;
  uc.f.a = 3;
  printf ("nested_class %d\n", uc.f.a);
  box_p<int>::kind v = traits_p<int>::k;
  printf ("param %d\n", use (v));
  return probe<int> () - 4;
}
