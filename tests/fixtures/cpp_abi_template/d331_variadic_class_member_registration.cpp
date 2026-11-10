// D331（`gcc/poly-int.h:1152`，generator TU 的首错）: **类内的变参成员**必须被
// 解析并**登记**，而不是被类体容错降级成 `CppDecl::Opaque`。
//
// 原状：`template <typename... Cs> constexpr poly_int (const Cs &...);` 这条成员声明
// 报 `unparsable class member declaration in class 'poly'`。根因**不在**成员臂，
// 而在「这段 `<>` 是不是模板实参表」这一位共用的判据
// [`CppParser::template_args_content_is_type_like`]：那张表里没有 `...`，于是
// `typename... Cs` 整体被判成「不像类型」⇒ `skip_template_args_at` 返回 `None`
// ⇒ D328 那台「先把模板头消化一次，再按实体分派」的分发器
// [`CppParser::class_member_template_entity`] 拿不到头之后的第一个 token，只能回 `Other`
// ⇒ 构造函数模板（declarator-id 前面**没有** decl-specifier-seq）被交给需要锚定类型的
// 顶层声明机器 ⇒ 整条冒泡降级 `Opaque`，而类内 Opaque 是硬错（D324 那一臂）。
// 实测对照：同一形把 `typename...` 换成 `typename` 就编得过 —— 差的只有那三个点。
//
// 为什么这是红线而不只是「少一个成员」：类体循环降级时吃掉的是**整条声明**，
// 于是同一个类里跟在后面的字段有没有登记、偏移对不对，全凭运气。本夹具把观察值
// 全部 printf 出来（`sizeof` / 两个 `offsetof` / 两个字段的值），由 g++ 作 oracle
// 逐行比对 —— 只看退出码会放过「算错但没触发断言」。
//
// 反向护栏（同一份判据放宽的两条边界，另见 `src/cpp/parser.rs` 的
// `d331_variadic_class_member_is_parsed_and_registered` 与 native 侧的
// `d331_...` 单测）：
//   * `template <typename... Cs> ~poly ();` 仍是硬错 —— [class.dtor]/1 明写
//     destructor「is not a template」，g++ 直接拒绝，dcc 不得比 g++ 宽；
//   * 变参构造函数模板**只有声明**时，非模板构造函数照常赢得重载
//     （[over.match.best]），本夹具的 `poly p (5)` 走的就是这条真实派发。
//
// 本夹具刻意**不**调用那条变参构造函数：它带 `sizeof...(Cs)` 一形还没有接上
// 成员模板的实参推导，实测会在链接期以 `unresolved symbol '<类名>_ctor_complete'`
// 响亮失败（同一条链路上「没有任何候选构造函数」也是这个形状，属**存量债**，
// 见报告），不是静默错值；那一站的判据与这里无关。
#include <cstdio>

template <typename... T> struct storage
{
  int words;
  char tag;
};

struct poly
{
  template <typename... Cs> constexpr poly (const Cs &...);
  template <typename... Cs> static constexpr int count (const Cs &...);
  poly (int v) : n (v), tag (0) {}
  int n;
  char tag;
};

int main ()
{
  poly p (5);
  printf ("sizeof=%zu n_off=%zu tag_off=%zu\n", sizeof (poly),
          (size_t) __builtin_offsetof (poly, n),
          (size_t) __builtin_offsetof (poly, tag));
  printf ("n=%d tag=%d\n", p.n, p.tag);
  storage<> s;
  s.words = 7;
  s.tag = 'x';
  printf ("empty=%d %c %zu\n", s.words, s.tag, sizeof (storage<>));
  storage<int, char, double> t;
  t.words = 11;
  t.tag = 'y';
  printf ("multi=%d %c %zu\n", t.words, t.tag, sizeof (t));
  return 0;
}
