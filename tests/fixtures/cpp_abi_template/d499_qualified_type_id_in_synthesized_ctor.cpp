// 缺陷 (D499，逐形与 g++ 15.3 对照数值)：同一枚「折开之后才露出类」的函数式转换，在
// 三个位点上坏在两处不同的格子里。
//
// ① **合成出来的构造特化里没有引用点**：成员模板构造的特化在 `apply_ctor_demands` 那一趟
// 才物化，那时工作表已经排空，而「引用点要求实例化」只有收集器那一条 (`CppDecl::Template`
// 无臂，合成项也不在队列里) —— 链解析的唯一真源 `TemplateRegistry::resolve_type_chain`
// 只认已在 `inst_cache` 的实例，于是折不开并一路硬错到 sema。修前实测：
//   `Q<int> q (7)` (mem-init 的 callee 位写 `typename traits<C>::template init_cast<Arg>::type (a)`)
//       ⇒ REJ `cannot resolve qualified type-id 'traits<int>::init_cast<char>::type'`
//   同一枚链写在类体字段位、非模板构造的 mem-init、文件作用域声明 —— 三形都过
//       (那些引用点收集器看得见)
// ⇒ 补的那一手只把既有那一对真源 (收集器 + `instantiate_class_ref`) 接到合成特化自己身上
// (`TplResolver::instantiate_refs_of`)：[temp.inst]/9 的「用到一枚特化的成员就要求它被
// 实例化」因此仍只有一个落点。
//
// ② **目标类折开之后落在 `Cast` 节点上 ⇒ 静默位转**：[expr.type.conv]/2 把 `(T)x` 与
// `T(x)` 定为同一件事 —— T 是类时那是以 `x` 造一枚临时量，而 `Sema` 的 `Cast` 臂过去不分
// 目标种类，一律发 `Cast{kind: Static}`。于是三形按书写落在两种结果上（修前实测，两侧 rc 全 0）：
//   `tag_c (a).v` 走 `Call` 臂 ⇒ `8` 对；`((tag_c) a).v` 走 `Cast` 臂 ⇒ `7` 错；
//   `typename traits<int>::init_cast<char>::type (a).v` 也走 `Cast` 臂 ⇒ `7` 错
// ⇒ ①的那一手只把响亮的拒换成能编，值面必须同时接上同一座出口
// (`functional_cast_or_temporary`)，否则就是「绿皮红芯」——本件逐行钉的就是这些值。
//
// 反向牙全在值上：两枚 traits 的别名目标不同 (`tag_c` / `tag_a`)，链折错一枚 8 就变 9；
// `init_cast<Arg>::type` 只认 `C`，把它按 `Arg` 折会交出 20；非模板构造那一形 (修前就过)
// 与本条同值，钉住「引用点交回收集器」不许长成只服务成员模板的特权路。
#include <cstdio>

struct tag_c {
  int v;
  tag_c (int x) : v (x + 1) { }
};
struct tag_a {
  int v;
  tag_a (int x) : v (x + 2) { }
};

template<typename C> struct traits {
  template<typename Arg> struct init_cast { using type = tag_c; };
};
template<typename C> struct other {
  template<typename Arg> struct init_cast { using type = tag_a; };
};

// 成员模板构造：mem-init 的 callee 位写这条链 (修前那枚硬错的现场)。
template<typename C> struct Q {
  C v;
  template<typename Arg> Q (Arg a) : v (typename traits<C>::template init_cast<Arg>::type (a).v) { }
};

// 同一形状折到另一个目标：值面因此分得开「链折错」与「折对」。
template<typename C> struct R {
  C v;
  template<typename Arg> R (Arg a) : v (typename other<C>::template init_cast<Arg>::type (a).v) { }
};

// 非模板构造：修前就能折开 (收集器看得见那个引用点)，本件钉它不许换红。
template<typename C> struct S {
  C v;
  S (int a) : v (typename traits<C>::template init_cast<char>::type (a).v) { }
};

int main (void) {
  int a = 7;
  Q<int> q (7);
  printf ("A %d\n", q.v);
  R<int> r (7);
  printf ("B %d\n", r.v);
  S<int> s (7);
  printf ("C %d\n", s.v);
  printf ("D %d\n", typename traits<int>::init_cast<char>::type (a).v);
  printf ("E %d\n", ((tag_c) a).v);
  printf ("F %d\n", tag_c (a).v);
  Q<short> q2 (9);
  printf ("G %d\n", (int) q2.v);
  return 0;
}
