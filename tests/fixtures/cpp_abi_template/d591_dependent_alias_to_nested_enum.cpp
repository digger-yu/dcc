// D591 交叉夹具（g++ 逐值）—— 限定链**末跳是嵌套枚举**时，那个类型名必须带着属主。
//
// [dcl.enum]/2 + [class.keys]/2: 类体里写 `enum E {…};` 就把 `E` 引入成**该类的类型名**，
// 与 typedef / 嵌套类同一地位。于是 `typename traits<T>::kind` 是一条合法的限定类型 id。
// 修前它折出来的是**裸短名**：`src/cpp/template.rs` 的 `class_alias_target_here` 那条 D232
// 枚举臂交回 `Class("kind")` —— 属主被丢掉，而实例体里的枚举从未按短名登记过，
// 所以能不能解出来只看「别的遍顺带登记过没有」：
//   `unknown class type: from_int (使用点: __dcc_template_box_c_int)`（实测修前 /tmp/d591/q1.cpp）
//   同一形把 `int x = tr<int>::dummy;` 写在前面就绿（/tmp/d591/p8.cpp）⇒ 顺序运气，不是判据。
// 落地按 D301/D122 已有的那一座编码器收：**实例体里的成员枚举与嵌套类同一条改名规则**
// （`nested_instance_name(实例名, 短名)`），链的枚举臂于是**两种拼写各认一次**、交回体里
// 实际登记的那个名字 —— 名字自带全部实参编码 ⇒ 全局唯一，不再依赖登记顺序。
//
// 界外（本站按实测各立一条，不在这里含糊）：
//  * `D593` —— `enum class E : U` / `enum E : U`（带底层类型）写在**类体**里被当成位域/成员
//    声明解析（实测 /tmp/d591/z1.cpp `unknown class type: wide (使用点: A)`、
//    /tmp/d591/z3.cpp `invalid use of incomplete type 'code' (字段 '__bf_pad_1' … Class("class code"))`
//    —— 两形都**与模板无关**）。
//  * `D594` —— 链的**头段实例从未被请求过**时，折叠仍然退化成裸短名（实测 /tmp/d591/f_field.cpp：
//    `box_e<int>` 的字段类型是 `traits_e<T>::kind` 而 `traits_e<int>` 从未被要求实例化 ⇒
//    `unknown class type: kind (使用点: __dcc_template_box_e_int)`；把同一句换成先
//    `(void) sizeof (traits_e<int>::kind)` 就绿 —— /tmp/d591/f_demand.cpp 逐值正确）。
//    本站的夹具因此一律**带上一问**（与 GCC 树里的真实写法同形：`machmode.h` 在用之前已经
//    实例化过那枚 `mode_traits<T>`），而「谁负责交出引用点的头段实例」另归 `D594`。
//
// 观察值 (g++ 15 -std=c++20 实测，dcc 与 GCC 树读数同):
//    cast 6          [expr.type.conv] 的函数式转换 `typename mode_traits<T>::from_int (m)`
//                    —— generator 榜首 24 枚 TU 停的那一形（本站把它从榜上抹掉）
//    field 2         依赖别名 → 实例类的嵌套枚举，用作字段类型（头段已实例化）
//    ctor 4          同一枚枚举用作构造实参（`machmode.h:501` 的那一副面孔）
//    chain 11        两跳链：末跳仍是另一枚实例类的嵌套枚举
//    scoped_use 5    scoped enum 经**非依赖**拼写取到（`D593` 的对照位：靶写死就不红）
//    spec 2 5        两枚特化各自的成员枚举是**不同**类型（摊平名按实例唯一，不串味）
#include <cstdio>

// 一形：GCC `gcc/machmode.h:36/44-49/404-411` 的那一族 —— `dyn_cast` 里用
// `typename mode_traits<T>::from_int (m)` 把 machine_mode 强行转成具体模式类。
enum machine_mode { VOIDmode, MAX_MACHINE_MODE };

template <typename T> struct mode_traits { enum from_int { dummy = MAX_MACHINE_MODE }; };
template <> struct mode_traits<machine_mode> { typedef machine_mode from_int; };

struct scalar_int_mode {
  typedef mode_traits<scalar_int_mode>::from_int from_int;
  scalar_int_mode (from_int m) : m_mode (machine_mode (m)) {}
  machine_mode m_mode;
};

template <typename T> T dyn_cast (machine_mode m) {
  return T (typename mode_traits<T>::from_int (m));
}

// 二形 / 三形：依赖别名用作实例类的字段类型与构造实参。
template <typename T> struct traits_e { enum kind { k_small = 2 }; };
template <typename T> struct box_e {
  typedef typename traits_e<T>::kind kind;
  kind f;
};
template <typename T> struct traits_c { enum from_int { dummy = 3 }; };
template <typename T> struct box_c {
  typedef typename traits_c<T>::from_int from_int;
  box_c (from_int m) : v ((int) m + 1) {}
  int v;
};

// 四形：两跳链，末跳仍是嵌套枚举。
template <typename T> struct inner_t { enum leaf { l = 11 }; };
template <typename T> struct mid_t { typedef typename inner_t<T>::leaf leaf; };
template <typename T> struct outer_t {
  typedef typename mid_t<T>::leaf leaf;
  leaf f;
};

// 五形：scoped enum 经**写死的**靶取到（`D593` 的对照位）。
enum class code_s : unsigned char { c = 5 };
struct box_s { typedef code_s kind; kind f; };

// 六形：两枚特化各自的成员枚举。
template <typename T> struct traits_v { enum kind { k = 2 }; };
template <> struct traits_v<char> { enum kind { k = 5 }; };
template <typename T> struct box_v { typedef typename traits_v<T>::kind kind; kind f; };

int main () {
  // 一形：把 `scalar_int_mode` 的头段先实例化（真实语料里它就是先建好的），再取 `dyn_cast`。
  (void) sizeof (mode_traits<scalar_int_mode>::from_int);
  scalar_int_mode om = dyn_cast<scalar_int_mode> ((machine_mode) 6);
  printf ("cast %d\n", (int) om.m_mode);

  (void) sizeof (traits_e<int>::kind);
  box_e<int> be;
  be.f = traits_e<int>::k_small;
  printf ("field %d\n", (int) be.f);

  (void) sizeof (traits_c<int>::from_int);
  box_c<int> bc (traits_c<int>::from_int (3));
  printf ("ctor %d\n", bc.v);

  (void) sizeof (inner_t<int>::leaf);
  outer_t<int> ot;
  ot.f = inner_t<int>::l;
  printf ("chain %d\n", (int) ot.f);

  box_s bs;
  bs.f = code_s::c;
  printf ("scoped_use %d\n", (int) bs.f);

  (void) sizeof (traits_v<int>::kind);
  (void) sizeof (traits_v<char>::kind);
  box_v<int> vi;
  vi.f = traits_v<int>::k;
  box_v<char> vc;
  vc.f = traits_v<char>::k;
  printf ("spec %d %d\n", (int) vi.f, (int) vc.f);
  return 0;
}
