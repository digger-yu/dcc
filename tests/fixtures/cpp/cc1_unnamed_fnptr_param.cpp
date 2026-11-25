// 第 18 轮（续 16）：**带默认实参的函数指针形参**。
//
// 真源：`gcc/tree-ssa-alias.h:151-159` 的
//   extern tree get_continuation_for_phi (gphi *, ao_ref *, bool,
//                                         unsigned int &, bitmap *, bool,
//                                         void *(*)(ao_ref *, tree, void *,
//                                                   translate_flags *),
//                                         void *,
//                                         bool (*)(edge, void *) = nullptr,
//                                         translate_flags
//                                           = TR_VALUEIZE_AND_DISAMBIGUATE);
// —— 匿名函数指针形参 `void *(*)(…)`、匿名引用形参 `unsigned int &`、
// 函数指针的默认实参 `= nullptr`、枚举型默认实参四种拼写同处一张表。
//
// 逐项二分（g++ 全部接受）：
//   * 匿名函数指针形参**本身**没问题（`void *(*)(…)` 作形参可解析）；
//   * 匿名 `unsigned int &` 没问题；
//   * 枚举默认实参 `translate_flags = TR_VALUEIZE_AND_DISAMBIGUATE` 没问题；
//   * 唯一致命的是**函数指针形参带默认实参**：`int (*p)(int) = nullptr`。
//
// 根因：`parse_param_list` 里默认实参 `= expr` 只挂在**普通声明符**分支尾，
// 函数指针形参分支与括号声明符分支 push 完形参就直接 `continue`，`=` 留在
// 流里，下一轮把它当类型起手 ⇒ 解析失败 ⇒ 整条声明降级 `CppDecl::Opaque`
// ⇒ sema 硬报 `unsupported opaque declaration:  tree get_continuation_for_phi (…)`。
//
// 夹具的目的有两个：一是钉住整条真源声明能被接受；二是默认实参必须**真的**
// 生效（`apply (3)` 不得传 `nullptr` 以外的值，也不得把 `apply (4, twice)`
// 的函数指针丢掉）。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`4 8 10`

#include <stdio.h>

enum translate_flags { TR_TRANSLATE, TR_VALUEIZE_AND_DISAMBIGUATE, TR_DISAMBIGUATE };

struct gphi; struct ao_ref; struct bitmap; struct edge; struct tree_node;

/* 真源声明（只作声明；四种拼写同处一表是本轮的判定点）。 */
extern long get_continuation_for_phi (gphi *, ao_ref *, bool,
                                      unsigned int &, bitmap *, bool,
                                      void *(*)(ao_ref *, tree_node *, void *,
                                                translate_flags *),
                                      void *,
                                      bool (*)(edge *, void *) = nullptr,
                                      translate_flags
                                        = TR_VALUEIZE_AND_DISAMBIGUATE);
extern void *walk_non_aliased_vuses (ao_ref *, tree_node *, bool,
                                     void *(*)(ao_ref *, tree_node *, void *),
                                     void *(*)(ao_ref *, tree_node *, void *,
                                               translate_flags *),
                                     bool (*)(edge *, void *),
                                     tree_node *(*)(tree_node *), unsigned &, void *);

static int twice (int x) { return 2 * x; }

/* 匿名函数指针形参的「声明 + 具名定义」：两边的形参表必须同型。 */
int apply2 (int, int (*)(int));
int apply2 (int x, int (*fn)(int)) { return fn (x); }

/* 默认实参是函数指针：省略时形参为空指针。 */
int apply (int x, int (*fn)(int) = nullptr) { return fn ? fn (x) : x + 1; }

int main () {
  printf ("%d %d %d\n", apply (3), apply (4, twice), apply2 (5, twice));
  return 0;
}
