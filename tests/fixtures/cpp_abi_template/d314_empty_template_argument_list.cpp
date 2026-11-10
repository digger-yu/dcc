// D314（探针块 `11__test_variadic_templates` 的首错）: **空模板实参表 `Name<>`**
// 在表达式位置必须被当成 template-id，而不是「`<` 是小于号、后面还有个 `>`」。
//
// 原状：`static_assert (sum<>::value == 0, "")` 报
// `unsupported opaque declaration: (sum<>::value == 0, "")`，整条声明降级 ——
// 症状像「断言折不出值」，真身在文法层。判据链：表达式里 `<` 是不是模板实参表，
// 由 [`CppParser::looks_like_template_args_after_lt`] 回答，它对 `<>` 给的是
// **真**（`>` 之后那个 `::` 落在允许位上）；随后唯一的那台实参表机器
// [`CppParser::parse_template_args_until_gt`] 却无条件先读一个实参 ——
// 「至少 1 个实参」——于是眼前的闭合 `>` 直接撞上 `Unexpected(">")`。
// 而 [temp.arg]/1 的产生式是 `template-id: template-name < template-argument-list_opt >`，
// 那个 `opt` 就是**空表**：全变参模板 `sum<>` / `pack<>`、零显式实参的调用 `total<>()`
// 都写在这里。三种拼写实测同一因：`sum<>::value`（静态成员访问）、`pack<>::n`
// （全局初值）、`total<>()`（语句里的调用），全部降级成 Opaque。
//
// 空表在 AST 上如实登记成 `args = []` —— 它是文法里真实的一形，不是「拿不到实参
// 时的默认值」：下游据此仍能区分「显式空表」与「实参推导」。
//
// 判据双向（只测「编得过」等于没测，理由与 D315/D316 同一枚坑）：
//   * 正例逐值取 g++ 的真值（`call=7` / `value=0` / `n=5` / `size=4 off=0` / `fold=12`），
//     其中 `fold` 那一行把三种拼写在**同一个表达式**里相加，防止「某一条只是被
//     单独兜住」；
//   * 反例由 native 侧单测 `d314_empty_template_argument_list_folds_both_ways` 钉成
//     **必须报错**：`sum<>::value == 1`、`total<>() == 8`、`pack<>::n == 6` 三形都要
//     `static assertion failed` —— 断言真的被求值过才会红。
#include <cstdio>

template <typename... A> int total () { return 7; }
template <int... Ns> struct sum { static const int value = 0; };
template <typename... T> struct pack { static const int n = 5; int f; };

int main ()
{
  printf ("call=%d\n", total<>());
  printf ("value=%d\n", sum<>::value);
  printf ("n=%d\n", pack<>::n);
  pack<> p;
  p.f = 3;
  printf ("f=%d size=%zu off=%zu\n", p.f, sizeof (pack<>),
          (size_t) __builtin_offsetof (pack<>, f));
  printf ("fold=%d\n", sum<>::value + pack<>::n + total<>());
  return 0;
}
