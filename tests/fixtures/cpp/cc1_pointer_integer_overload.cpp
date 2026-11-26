// 第 18 轮（续 22）：**指针不能转整型**，重载集里那一枚指针候选必须被选中。
//
// 真源：`gcc/diagnostic-core.h:141-143`（GCC 15.3）的两枚同元数 `error_at`
//   extern void error_at (location_t, const char *, ...);
//   extern void error_at (rich_location *, const char *, ...);
// （`warning_at` / `permerror_opt` / `pedwarn` 同形；`location_t` 是 `unsigned long`）
// 而 `gcc/c-family/c-type-mismatch.h:112` 的 `binary_op_rich_location` 是
// `gcc_rich_location : rich_location` 这一条两级派生链的末梢。
//
// 调用形 `error_at (&richloc, OPT_W…, "…")` 的第一实参是 `gcc_rich_location *`：
//  * 指针那一枚是**精确匹配**（派生到基类指针上转型）；
//  * 整型那一枚根本不可行 —— [conv.ptr]/1 与 [over.match.viable]/1 里指针族与
//    整型族之间没有任何隐式标准转换（那是 `reinterpret_cast` 的活）。
//
// 修前 dcc 的排序把「指针 → 整型」记成 `Inexact`（「接不住」与「要一次转换」同档），
// 于是整型那一枚留在候选表里；若同一条签名的**别位**又落在 `User` 档
// （这里正是 `diagnostic_option_id`：一枚可由 `int` 隐式构造的类，而实参是枚举
//  常量），整条签名的最差档两枚都是 `User`，档位阶梯全部落空，声明序第一枚
// （`location_t`）抢先，选定之后硬错
//   `cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument`
// （c-decl / c-parser / c-typeck / c-warn 四只 TU 的首错）。
//
// 夹具钉四形：
//   (1) 定长两枚同元数重载（`at`），第二形参是「可由 int 隐式构造的类」；
//   (2) 变参（`…`，与 `diagnostic-core.h` 逐字同形）；
//   (3) 两级派生末梢 `binary_op_rich_location *`（c-warn 的形状）；
//   (4) 反面对：[conv.bool] 的指针 → `bool` 仍可行（不许被这一刀误剪）。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`2 2 2 1`

#include <stdio.h>

typedef unsigned long location_t;

// 与 `diagnostic-core.h:71-77` 的 `diagnostic_option_id` 同形：一枚带
// `diagnostic_option_id (int)` 的**类**，于是枚举常量实参要一次用户定义转换。
struct option_id {
  option_id (int idx) : m_idx (idx) {}
  int m_idx;
};

enum opt_code { OPT_WA, OPT_WB };

struct rich_location {
  rich_location (int tag) : m_tag (tag) {}
  int m_tag;
};

struct gcc_rich_location : rich_location {
  gcc_rich_location (int tag) : rich_location (tag) {}
};

// c-warn 的 `binary_op_rich_location : gcc_rich_location : rich_location`。
struct binary_op_rich_location : gcc_rich_location {
  binary_op_rich_location (int tag) : gcc_rich_location (tag) {}
};

// (1) 定长：整型那一枚声明在前（与 diagnostic-core.h 同序）。
static int at (location_t, option_id, const char *) { return 1; }
static int at (rich_location *, option_id, const char *) { return 2; }

// (2) 变参：与 `error_at (rich_location *, const char *, ...)` 逐字同形。
static int vat (location_t, option_id, const char *, ...) { return 1; }
static int vat (rich_location *, option_id, const char *, ...) { return 2; }

// (3) 两级派生：形参是**中间**那一层（`gcc_rich_location *`）。
static int bat (location_t, option_id, const char *) { return 1; }
static int bat (gcc_rich_location *, option_id, const char *) { return 2; }

// (4) 反面对：只有 `bool` 那一枚形参时，[conv.bool] 的指针 → bool 仍要成立。
static int ob (bool) { return 1; }

int main () {
  gcc_rich_location richloc (7);
  binary_op_rich_location binloc (8);

  int a = at (&richloc, OPT_WA, "x");
  int v = vat (&richloc, OPT_WB, "x", 1, 2);
  int b = bat (&binloc, OPT_WA, "x");
  int o = ob (&richloc);

  printf ("%d %d %d %d\n", a, v, b, o);
  return 0;
}
