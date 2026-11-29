// 第 18 轮（续 17）：**同拼写两实体**的另两形 —— 重载可行性漏判。
//
// 前一轮（续 15）处理的是「同一拼写在不同作用域各解析中一枚真实体」；
// 本轮两只 TU 的首错则都是**同一拼写的同一实体**被判成不同或不可转换，
// 根因都在「候选可行性」这一面上：
//
// 形状 1（`c-family/c-cppbuiltin.cc`）：
//   真源 `gcc/machmode.h:1115/1124` 的 `mode_iterator::start` 重载对 ——
//   `template <typename T> void start (opt_mode<T> *, enum mode_class)` 与
//   `void start (machine_mode *, enum mode_class)`；调用点是
//   `c-cppbuiltin.cc:1386` 的 `FOR_EACH_MODE_IN_CLASS (mode_iter, MODE_FLOAT)`，
//   实参是 `opt_mode<scalar_float_mode> *`。g++ 选模板那支；dcc 的
//   `plain_overload_not_worse` 只比顶层 `Pointer`，把 `opt_mode<T> *` 与
//   `machine_mode *` 当同一族 ⇒ 模板不物化，sema 只剩非模板候选，报
//   `invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *'
//    to 'machine_mode *'`。
//
// 形状 2（`c-family/c-gimplify.cc` / `c-family/c-pretty-print.cc`）：
//   真源 `gcc/gimple.h:98/104` 的 `GIMPLE_CHECK2 (gimple *)` 与
//   `GIMPLE_CHECK2 (const gimple *)`，调用点是 `gimple.h:2665` 的
//   `gimple_assign_lhs (const gimple *gs)` 体内的
//   `GIMPLE_CHECK2<const gassign *> (gs)`。两只重载只差**所指 cv**；
//   dcc 的显式模板实参可行性判据只比类族名、忽略 pointee cv ⇒ 选中非 const
//   那一支，随后 `coerce_to` 才硬拒，报源与目标逐字相同的
//   `invalid conversion from 'gimple *' to 'gimple *'`。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`7 35`

#include <stdio.h>

/* ---------- 形状 1：模板/非模板同名重载，关键在指针所指的类 ---------- */

enum machine_mode { E_VOIDmode = 0, SFmode = 27 };
enum scalar_float_mode { SFM_NONE = 0, SFM_FLOAT = 1 };
enum mode_class { MODE_FLOAT = 1 };

template <typename T>
struct opt_mode
{
  int raw;
  bool exists () const { return raw != 0; }
};

namespace mode_iterator
{
  template <typename T>
  void start (opt_mode<T> *iter, enum mode_class) { iter->raw = 7; }

  void start (machine_mode *iter, enum mode_class) { *iter = E_VOIDmode; }
}

/* ---------- 形状 2：仅差所指 cv 的同名模板重载 ---------- */

struct gimple { int code; };
struct gassign : public gimple { };

template <typename T>
struct is_a_helper
{
  static T cast (const gimple *p) { return (T) p; }
};

template <typename T, typename U>
T as_a (U *p) { return is_a_helper<T>::cast (p); }

template <typename T>
T GIMPLE_CHECK2 (gimple *gs) { return as_a<T> (gs); }

template <typename T>
T GIMPLE_CHECK2 (const gimple *gs) { return as_a<T> (gs); }

inline int assign_lhs (const gassign *gs) { return gs->code; }

inline int assign_lhs (const gimple *gs)
{
  const gassign *ass = GIMPLE_CHECK2<const gassign *> (gs);
  return assign_lhs (ass);
}

int main ()
{
  /* 形状 1：模板那支把 raw 写成 7；非模板那支只写 machine_mode。 */
  opt_mode<scalar_float_mode> it;
  it.raw = 0;
  mode_iterator::start (&it, MODE_FLOAT);

  /* 形状 2：正确选中 const 重载后返回基类里的 code。 */
  gassign a;
  a.code = 35;

  printf ("%d %d\n", it.raw, assign_lhs (&a));
  return 0;
}
