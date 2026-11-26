// 第 18 轮（续 21）：**与空指针常量比较时的类操作数真值转换**。
//
// 真源：`gcc/c-family/name-hint.h:96` 的
//   `operator bool () const { return (m_suggestion != NULL || m_deferred != NULL); }`
// （`m_deferred` 是 `std::unique_ptr<deferred_diagnostic>`）。它的外框就是
// dcc 诊断里点名的 `operatorcvb` 使用点。
//
// 修前 dcc 在 `m_deferred != NULL` 上把类操作数硬往**另一侧的类型**（`NULL`
// 在 C++ 下展开成 `0`，即 `int`）转 ⇒
//   `cannot convert '__dcc_template_std_unique_ptr_deferred_diagnostic' to 'int'
//    in built-in operator operand`。
// 标准里这一形是 [expr.eq]/1 的空指针比较：类操作数只需一枚**隐式**转型函数
// （替身头的 `operator T*()`，再叠指针→bool），显式的 `operator bool` 不参与
// —— g++ 对「只有 `explicit operator bool`」的类同样拒（`p == 0`），而
// `if (p)` / `!p` / `p ? a : b` 属 [expr.context] 的语境转换，显式的那一枚**可以**用。
//
// 夹具同时钉住两半：
//   (1) 语境布尔转换（`P` 只有 `explicit operator bool`）：`if (!p)` / 三元；
//   (2) 与 `NULL` 的相等比较（`std::unique_ptr` 替身，含成员形 `has ()`）：
//       类侧走隐式 `operator T*()`，结果与 g++ 逐值一致。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`1 0 1 0 1 0`

#include <memory>
#include <stdio.h>

struct D { int x; };

// (1) 语境布尔：只有 explicit operator bool。
struct P {
  explicit operator bool () const { return true; }
};

// (2) 与 NULL 比较：非空全局句柄 + 成员形（与 name_hint 同形）。
static D obj;
static std::unique_ptr<D> g (&obj);

struct holder {
  std::unique_ptr<D> m;
  bool has () const { return m != NULL; }
  bool empty () const { return m == NULL; }
};
static holder h;  // 空句柄

int main () {
  // `g != NULL` / `g == NULL`：类侧隐式 `operator T*()`，再按空指针比较取真值。
  bool g_ne = (g != NULL);
  bool g_eq = (g == NULL);
  bool g_ctx = g ? true : false;
  g.release ();  // 让 g++ 的默认删除器在退出时无事可做

  // 成员形：与 `name_hint::operator bool` 的 `m_deferred != NULL` 逐字同路。
  bool h_has = h.has ();
  bool h_empty = h.empty ();

  // (1) 语境布尔：`!p` 与三元都由 [expr.context] 放行 explicit operator bool。
  P p;
  int r = 0;
  if (!p) r += 1;
  r += p ? 0 : 2;

  printf ("%d %d %d %d %d %d\n",
          (int) g_ne, (int) g_eq, (int) g_ctx,
          (int) h_has, (int) h_empty, r);
  return 0;
}
