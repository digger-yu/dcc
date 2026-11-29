// 第 18 轮（续 9）：ctor 的 mem-init 里「`(T)` 是 C 风格转换还是括号表达式」
// 不能按「`)` 后面不是分隔符」判定 —— `->` / `.` / `?` 这些**只能跟在操作数
// 后面**的 token 会漏网。
//
// 真源是 GCC `gcc/calls.h:34-56` 的 `function_arg_info`：第三个构造函数
//   function_arg_info (tree type, bool named)
//     : type (type), mode (… (type)->type_common.mode …), named (named), …
// 形参名 `type` 与全局 typedef 同名（libstdc++ 的 `typedef T type;` 经
// `ensure_type_names` 的全名集就是这一形），mem-init 解析时形参还没进
// `value_name_scopes`，于是 `(type)` 被当成「转换到类型 type 的 type-id」，
// 在 `->` 处报 `Unsupported("expression")`；整个 ctor 随之降级 `Opaque`，
// sema 硬报 `unparsable class member declaration in class 'function_arg_info'`。
// 判据改成「`)` 之后试解析一枚操作数，失败就整盘回滚成括号表达式」后，
// 两编译器逐值一致；同一张否定清单里的 `(type) 3` 这种真转换必须照旧成立。

typedef struct tree_node *tree;
typedef int type; /* 与 libstdc++ `typedef T type;` 同形：全名集里的 `type` */

enum tree_code { ARRAY_TYPE = 1, VECTOR_TYPE = 2 };

struct tree_base
{
  enum tree_code code;
};

struct tree_common
{
  int mode;
};

struct tree_node
{
  tree_base base;
  tree_common type_common;
};

static int vector_type_mode (tree t) { return t->type_common.mode + 100; }

class function_arg_info
{
public:
  function_arg_info ()
    : type (0), mode (0), named (false),
      pass_by_reference (false)
  {}

  function_arg_info (int mode, bool named)
    : type (0), mode (mode), named (named), pass_by_reference (false)
  {}

  // 整站复现的那一枚：形参名 `type`、mem-init 里的 `(type)->…`
  function_arg_info (tree type, bool named)
    : type (type),
      mode ((((type)->base.code == VECTOR_TYPE) ? vector_type_mode (type)
						: (type)->type_common.mode)),
      named (named), pass_by_reference (false)
  {}

  function_arg_info (tree type, int mode, bool named)
    : type (type), mode (mode), named (named), pass_by_reference (false)
  {}

  bool aggregate_type_p () const
  {
    return type && type->base.code == ARRAY_TYPE;
  }

  // 成员函数体里同一个歧义：成员 `type` 与全局 typedef `type` 同名，
  // 成员名同样不在 `value_name_scopes` 里。
  int via_paren_p () const { return ((type)->base.code); }
  int ternary_p () const { return (type) ? (type)->type_common.mode : -1; }

  // `(v)` 后面只能是操作数后缀的一族
  int dot_p (tree_node v) const { return (v).base.code + (v).type_common.mode; }

  tree type;
  int mode;
  bool named;
  bool pass_by_reference;
};

// 真转换必须照旧判成 cast（否定清单之外的正面覆盖）
static int cast_value () { return (type) 3 + (type) 4; }

#include <stdio.h>

int main ()
{
  tree_node n;
  n.base.code = VECTOR_TYPE;
  n.type_common.mode = 7;

  tree_node m;
  m.base.code = ARRAY_TYPE;
  m.type_common.mode = 9;

  function_arg_info a;
  function_arg_info b (&n, true);
  function_arg_info c (&m, false);
  function_arg_info d (&n, 5, true);

  printf ("%d %d %d\n", b.mode, c.mode, d.mode);
  printf ("%d %d %d\n", b.aggregate_type_p () ? 1 : 0, c.aggregate_type_p () ? 1 : 0,
	  a.aggregate_type_p () ? 1 : 0);
  printf ("%d %d %d\n", b.via_paren_p (), b.ternary_p (), a.ternary_p ());
  printf ("%d %d %d\n", a.dot_p (n), a.dot_p (m), cast_value ());
  printf ("%d %d\n", (int) b.pass_by_reference, (int) b.named);
  return 0;
}
