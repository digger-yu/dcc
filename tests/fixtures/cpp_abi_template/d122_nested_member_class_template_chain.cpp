// 缺陷 (D122，逐形与 g++ 15.3 对照数值)：类模板里的**成员类模板**在实例化之后，内层类的
// 名字**继承了外层的实例名**（`traits<int>` 里的 `init_cast` 也叫 `__dcc_template_traits_int`），
// 于是限定链「按短名找那枚成员模板」永远对不上 ——
// `typename X<a>::template Y<b>::type` 整条折不动。
//
// 语料那一形是 `gcc/poly-int.h:471-472` 的
// `coeffs { (typename poly_coeff_traits<C>::template init_cast<Cs>::type (cs))... }`，
// generator 榜首 13 枚 TU 的首错 `undeclared tpl static access: init_cast`。本件量的是同一条
// 链在**类型位置**的三格（那 13 枚 TU 撞的是同一枚链写在**调用位**的另一半：callee 的
// `::type` 尾巴在 AST 里就丢了，见 `D499`）。
//
// 修法只动一张表：`substitute_decl` 里「嵌套成员改名」那张 `nested` 表原本只收
// `CppDecl::Class`，现在把 `CppDecl::Template { decl: Class }` 也按同一条口径收进来
// （源短名 → 它自己的嵌套实例名），于是改名、替换表、访问表键三处仍然一起动（D115 立的
// 「整条不动必须三处一起不动」口径，成员模板不许只走其中两处）。
// 消费侧 `class_member_class_here` 的带实参那一臂与 `args.is_empty()` 那一臂同一口径：
// 短名与嵌套实例名两种写法都得认 —— 只认一种就是「链上明明有这枚成员模板，带实参时偏找不到」。
//
// 未闭合的两格按实测另立，不混进本件：链上取到的那枚成员模板实例**自己再当限定符**
// (`typename traits<int>::init_cast<char> ic;` / 三层 `outer<int>::mid<char>::inner::type`)
// 仍折不动 ⇒ `D501`；成员模板链接的**实参元数**不问 (`init_cast<char, int>`) 被收下 ⇒ `D502`。
#include <cstdio>

template<typename C> struct traits {
  template<typename Arg> struct init_cast { using type = C; };
};

// A: 二层链在全局类型位置 (`X<a>::Y<b>::type`)。
typename traits<int>::init_cast<char>::type a = 5;

// B: 同一枚链在模板体的字段位 —— 头段是依赖的 `traits<C>`，走的是同一座 resolve_links。
template<typename C> struct Q {
  typename traits<C>::template init_cast<char>::type v;
  Q (C x) : v (x) {}
};

// C: 同一枚链在模板实参位。
template<typename C> struct P { C c; P (const C &x) : c (x) {} };

int main (void) {
  Q<short> q (7);
  P<typename traits<int>::init_cast<char>::type> p (3);
  printf ("A %d B %d C %d\n", (int) a, (int) q.v, p.c);
  return 0;
}
