// 第 18 轮（续 41）：整型 / 枚举实参交**指针**形参不可行，重载集里那枚
// 合法的**用户定义**转换必须被选中。
//
// 真源：`gcc/real.h:542-543`（GCC 15.3.0）的两枚同名重载
//   extern bool real_isinteger (const REAL_VALUE_TYPE *, format_helper);
//   extern bool real_isinteger (const REAL_VALUE_TYPE *, HOST_WIDE_INT *);
// 第二形参一枚是 `format_helper`（`real.h:216-235` 带
//   template<typename T> format_helper (const T &);
// 于是 `machine_mode` 由它接住），另一枚是 `HOST_WIDE_INT *`（= `long *`）。
//
// 调用形 `real_isinteger (TREE_REAL_CST_PTR (expr), TYPE_MODE (expr_type))`
// （`gcc/c-family/c-common.cc:1557`，`unsafe_conversion_p` 体内）的第二实参是
// `machine_mode`（枚举）：
//  * `format_helper` 那一枚是合法的用户定义转换（[over.ics.user] 的 `User` 档）；
//  * `long *` 那一枚根本不可行 —— [conv.ptr]/1 与 [over.match.viable]/1 里
//    整型族与指针之间**没有**隐式标准转换（空指针常量字面量 `0` 除外）。
//
// 修前 dcc 的排序把「整型 → 指针」记成 `Inexact`（「接不住」与「要转换」同档），
// 而 `Inexact < User` ⇒ `long *` 那一枚反而赢，选定之后硬错
//   `cannot convert 'machine_mode' to 'long *' in call argument`
// （`c-family/c-common.cc` 越过 using 基类别名一族之后的首错）。
//
// 声明/调用顺序按真源摆：`c-common.cc:1499` 的
// `int_safely_convertible_to_real_p` 先调唯一签名的
// `exact_real_truncate (TYPE_MODE (…), &bound)`（`:1509-1510`），
// `unsafe_conversion_p`（`:1537`）之后才调上面那对重载 —— `format_helper` 的
// 模板构造实例因此已在候选表里（native 的实参位需求只登记「同元数各候选该位
// 写得全等」的那一形，见 `request_call_arg_ctor_conversions`）。
//
// 夹具钉三形：
//   (1) 枚举实参 → 必须选 `format_helper` 那一枚（用户定义转换）；
//   (2) 空指针常量 `0` → [conv.ptr]/1 的例外仍走 `long *` 那一枚（不许被误剪）；
//   (3) 反面对：`long` / `bool` 形参接整型实参仍是合法的标准转换。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`1 1 0 8`

#include <stdio.h>

struct real_value {
  unsigned long sig[3];
};
typedef struct real_value REAL_VALUE_TYPE;

enum machine_mode { VOIDmode, MAX_MACHINE_MODE };

struct real_format {
  int b;
};

// 与 `real.h:216-235` 的 `format_helper` 同形：一枚 `const real_format *`
// 构造 + 一枚模板构造（`machine_mode` 由后者接住）。
class format_helper {
public:
  format_helper (const real_format *format) : m_format (format) {}
  template <typename T> format_helper (const T &) : m_format (0) {}
  const real_format *m_format;
};

// `real.h:322` 的唯一签名（`c-common.cc:1509` 的调用点，排在重载对之前）。
static bool exact_real_truncate (format_helper, const REAL_VALUE_TYPE *) {
  return true;
}

// `real.h:542-543` 的两枚同名重载：只差第二形参，声明序与真源一致
// （`format_helper` 那一枚在**前**）。
static bool real_isinteger (const REAL_VALUE_TYPE *, format_helper) { return true; }
static bool real_isinteger (const REAL_VALUE_TYPE *, long *) { return false; }

// (3) 反面对。
static int plain (long) { return 3; }
static int truth (bool) { return 5; }

int main () {
  REAL_VALUE_TYPE c = { { 0, 0, 0 } };
  machine_mode mode = VOIDmode;

  int t = exact_real_truncate (mode, &c) ? 1 : 0; // 先建 format_helper 实例
  int a = real_isinteger (&c, mode) ? 1 : 0;      // (1) 期望 1
  int b = real_isinteger (&c, 0) ? 2 : 0;         // (2) 期望 0
  int d = plain (7) + truth (0);                  // (3) 期望 8

  printf ("%d %d %d %d\n", t, a, b, d);
  return 0;
}
