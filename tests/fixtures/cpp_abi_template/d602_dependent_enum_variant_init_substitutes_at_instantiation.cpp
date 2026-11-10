// 缺陷 D602：实例体里成员枚举量的初值写成非类型模板参数时**从不代入**，枚量读回 0（静默错值），
// 并把 `D598` 那条「非固定底层类型按枚举量的值定」喂上假值。
//
// 成因一句话（`template.rs::substitute_decl` 的类体成员圈）：`CppDecl::Enum` 那一臂把整条
// `variants` 原样交回，所以实例体里留着裸的依赖初值。为什么这一格只能在**文本**位上做：
// `variants` 的初值是 parser 交出的依赖表达式文本（`v.join(" ")`），不是 AST，
// `substitute_expr` 那份「形参名 → 实参」的唯一判据管不到它 ⇒ `register_enum` 拿 `known`
// （= 全 TU 的枚量表）折不出，交一条**不阻断**的
// `[enum] initializer of 'got' is not an integer constant expression: V`，然后按隐式值把枚量记成 0。
// g++ 15 -std=c++17 读 7 ⇒ 编得过、值是错的。
//
// 修法：`substitute_variant_inits(variants, mem_params, mem_args)` 在**实例体成形的那一步**代换
// 初值文本。文本是逐 token 空格拼接的，所以判据是**整 token 相等**，绝不做子串匹配（子串会把
// `'V'`、`0xVL` 这类 token 里的字母读成形参名）。两处刻意的**不**代换：
//  * 相邻 token 是 `::` ⇒ 那是限定名的一段（`N :: value`），与 `substitute_expr` 只代换 `Ident`、
//    不动 `QualifiedAccess` 同一口径；
//  * 实参不是 `MangleType::NonType` ⇒ 那是类型形参或还没折出来的依赖式（`NtExpr`），交回原样，
//    让 `register_enum` 走 `D598` 那句「有一条初值折不出就维持旧口径」的**响亮**分支，
//    而不是猜一个值把静默错布局引进来。
// 值代对之后，同一份文本还顺带喂给 `collect_class_consts` / `scope_consts`（registry 侧那座
// 只认字面量的 `const_int_from_text`）⇒ `Box<7>::got` 从此能当别处的非类型实参用。
//
// 本站刻意**不**顺手收的两条隔壁问（各自实测分格、另立条）：
//  * `D603`：把**属主类的成员枚量**写作实参（`Box<(int) E14::z>`，`E14` 是 `A` 的成员枚）时
//    实参折不进实例身份 ⇒ `Box<V>::got`（枚形与 `static const` 形都）读回 0 / 栈垃圾。
//    本站的 `c9`/`c16`（实参写字面量）与 `c1`/`c14`（实参写成员枚量）把这两条轴分得很开。
//  * `D604`：枚量初值文本里的**限定名**（`enum E { e = N::value };`，非模板也红）交回 0 ——
//    `register_enum` 那座文本求值器只认枚量表，而 `static const` 走 AST + `fold_int_const_qual`
//    那座认限定名（实测同一形 `static const int got = N::value` 是绿的）⇒ 同一问两座求值器。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致；括号里是修前那一枚二进制的读数):
//    top_literal 7      顶层模板 `template <int V> struct Box { enum { got = V }; }` 的 `Box<7>::got`
//                       （修前 0）
//    nested_literal 7   嵌在类内的同一形（修前 0）⇒ 与嵌套无关，本站一臂管两形
//    chain 7 8          `enum { got = V, nxt }`：隐式递增用的必须是**代入后**的值（修前 0 1）
//    expr 14            初值是依赖式 `V * 2`（修前 0）
//    bool_arg 1 0       `template <bool B> struct Box { enum { got = B }; }`：bool 实参也走
//                       `NonType`（修前 0 0 —— 两半都读成 0）
//    neg -3             `Box<-3>::got` 读 -3（修前 0）；负值那一支同时是下面 `bf_neg` 的引子
//    mixed 8 16         初值引用外层枚量 `V + ov` 与**本枚前一枚** `got * 2`（修前 0 0）
//    typeparam 6        同一模板另有类型形参 `T` 时只代换非类型那一个（修前 0）
//    charlit 97         初值是字符字面量 `'a'`：整 token 判据不许把它读成形参名（修前后同，控制组）
//    nondep 4           初值本来就非依赖（`enum { got = 4 }`）：修前就绿，不许动
//    two_anon 7 21      同一模板体内**两枚**匿名枚（`enum { a = V }` 与 `enum { b = V * 3 }`）：
//                       代换要覆盖到第二枚，不能只代第一次命中那一张表项（修前 0 0）。
//                       这一形原本还兼作「臂的分工件」（以为第二枚会走到 `None => m.clone()`
//                       那一支），**本站的变异 B 把它证伪了**：把代换只留在 `Some(nn)` 支时
//                       这一行照样读 7 21 —— 两枚匿名枚都走 `Some` 支（`nested_rename_of`
//                       按名字命中表项，不看枚自己的名字），实测见进度页本站第七节
//    named_two 7 7      两枚**具名**成员枚各带一个依赖初值（控制组：具名那一族本来就走 `Some` 支）
//    bf_pos 8           **`D598` 链接件**：`struct Pos { typename Box<8>::E b : 4; }` 写 8 读 8 ——
//                       非固定底层类型按枚量的值定，值代对了才会取无符号（修前读 **-8**，
//                       即「折不出 ⇒ 维持 int 口径」被喂了假 `V`）
//    bf_neg -8          反向半边：`Box<-8>::E` 那枚 4 位位域写 8 读 -8（有负值 ⇒ 有符号）
//    bound 16           枚量用作数组边界 `int arr[Box<3>::got + 1]` ⇒ 4×4，边界读到代入后的 3
//                       （修前 4 —— 边界折成 0+1，尺寸少 12 字节 = 静默错布局）
//    sizeof_ctrl 4      控制组：`sizeof (Box<7>::E)`（底层是 int）
#include <cstdio>

template <int V> struct Top { enum { got = V }; };
template <bool B> struct Flag { enum { got = B }; };
template <typename T, int V> struct Both { enum { got = V }; typedef T type; };
enum Other { ov = 5 };
template <int V> struct Mixed { enum { got = V + ov, second = got * 2 }; };
template <int V> struct Anon2 { enum { a = V }; enum { b = V * 3 }; };
template <int V> struct Named2 { enum K { k = V }; enum K2 { k2 = V }; };

struct A {
  template <int V> struct Box { enum E { v = V }; };
  template <int V> struct Chain { enum { got = V, nxt }; };
  template <int V> struct Twice { enum { got = V * 2 }; };
  template <int V> struct Neg { enum E { v = V }; };
  template <int V> struct Chr { enum { got = 'a' }; };
  template <int V> struct Fix { enum { got = 4 }; };
  template <int V> struct Bound { enum { got = V }; };
  // 同一模板体内两枚匿名枚: 第二枚的名字在 `nested` 表里已被占用 ⇒ 旧臂走
  // `None => m.clone()` 那一支, 整条不动。这一形把两条支都钉住。
  template <int V> struct Anon2 { enum { a = V }; enum { b = V * 3 }; };
  template <int V> struct Named2 { enum K { k = V }; enum K2 { k2 = V }; };
};

struct Pos { typename A::Box<8>::E b : 4; };
struct Neg { typename A::Neg<-8>::E b : 4; };

int main () {
  printf ("top_literal %d\n", (int) Top<7>::got);
  printf ("nested_literal %d\n", (int) A::Box<7>::v);
  printf ("chain %d %d\n", (int) A::Chain<7>::got, (int) A::Chain<7>::nxt);
  printf ("expr %d\n", (int) A::Twice<7>::got);
  printf ("bool_arg %d %d\n", (int) Flag<true>::got, (int) Flag<false>::got);
  printf ("neg %d\n", (int) Top<-3>::got);
  printf ("mixed %d %d\n", (int) Mixed<3>::got, (int) Mixed<3>::second);
  printf ("two_anon %d %d\n", (int) A::Anon2<7>::a, (int) A::Anon2<7>::b);
  printf ("named_two %d %d\n", (int) A::Named2<7>::k, (int) A::Named2<7>::k2);
  printf ("typeparam %d\n", (int) Both<int, 6>::got);
  printf ("charlit %d\n", (int) A::Chr<1>::got);
  printf ("nondep %d\n", (int) A::Fix<1>::got);
  Pos p; p.b = (A::Box<8>::E) 8;
  printf ("bf_pos %d\n", (int) p.b);
  Neg n; n.b = (A::Neg<-8>::E) 8;
  printf ("bf_neg %d\n", (int) n.b);
  int arr[(int) A::Bound<3>::got + 1];
  printf ("bound %zu\n", sizeof (arr));
  printf ("sizeof_ctrl %zu\n", sizeof (A::Box<7>::E));
  return 0;
}
