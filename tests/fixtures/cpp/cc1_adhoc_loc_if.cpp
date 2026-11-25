// 第 18 轮（续 18）：`IS_ADHOC_LOC` / `EXPR_HAS_LOCATION` 展开出的 if 语句。
//
// 真源是 GCC `gcc/c/c-tree.h:201-207` 的 `c_expr::get_location`：
//   if (EXPR_HAS_LOCATION (value))
//     return EXPR_LOCATION (value);
//   else
//     return make_location (get_start (), get_start (), get_finish ());
// 其中 `EXPR_HAS_LOCATION`（tree.h:1328）经 `LOCATION_LOCUS`（input.h:193）、
// `EXPR_LOCATION`（tree.h:1325）、`EXPR_P`/`TREE_CODE_CLASS`（tree.h:203/298）
// 展开成一条条件表达式，形如
//   ((IS_ADHOC_LOC (X)) ? get_location_from_adhoc_loc (line_table, X) : (X)) != 0
// 而 X 自身又是 `CAN_HAVE_LOCATION_P (...) ? (value)->exp.locus : 0` ——
// 于是条件里出现「`(IS_ADHOC_LOC (…))` 紧跟 `?`」这一形。
//
// 本夹具按真源头文件的三层宏原样拼出该形状，并把 `c_expr::get_location`
// 真正调用起来：函数体若不发射，语句级降级就不可见。
// 唯一改写是 `TREE_CODE_CLASS` 的拼写 —— 这里用 c++20 的
// `constexpr inline tree_code_type[]`（tree-core.h:2395 的一支），因为
// gnu++14 的 `tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]` 另有
// 独立的发射缺口（类模板静态 constexpr 数组被当成未初始化的局部临时量，
// 见台账「残留」），与本语句的形状无关。

typedef unsigned long location_t; /* 真源: uint64_t（line-map.h:297） */

/* 真源: tree.h 的 enum tree_code_class（顺序即真源顺序） */
enum tree_code_class
{
  tcc_exceptional,
  tcc_constant,
  tcc_type,
  tcc_declaration,
  tcc_reference,
  tcc_comparison,
  tcc_unary,
  tcc_binary,
  tcc_statement,
  tcc_vl_exp,
  tcc_expression
};

/* 三个 tree_code: 非表达式类与两个表达式类 */
enum tree_code
{
  INTEGER_CST = 0, /* class tcc_constant */
  ARRAY_REF = 1,   /* class tcc_reference */
  CALL_EXPR = 2    /* class tcc_expression */
};

struct tree_node
{
  struct
  {
    enum tree_code code;
  } base;
  struct
  {
    location_t locus;
  } exp;
};

typedef tree_node *tree;

/* 真源: tree-core.h:2395-2397（`__cpp_inline_variables >= 201606L` 的一支）。
   本夹具编译在 c++20 下, 走的就是这一支; gnu++14 下同一张表写作
   `tree_code_type_tmpl <0>::tree_code_type[…]`（类模板静态数据成员），
   那条拼写另有独立的发射缺口（见台账「残留」）, 与本语句的形状无关。 */
constexpr inline enum tree_code_class tree_code_type[] = {
  tcc_constant, tcc_reference, tcc_expression
};

/* 真源: tree.h:207 */
#define TREE_CODE_CLASS(CODE) tree_code_type[(int) (CODE)]

/* 真源: tree.h:298 / 288 */
#define TREE_CODE(NODE) (((enum tree_code) (NODE)->base.code))
#define IS_EXPR_CODE_CLASS(CLASS) \
  ((CLASS) >= tcc_reference && (CLASS) <= tcc_expression)
#define EXPR_P(NODE) IS_EXPR_CODE_CLASS (TREE_CODE_CLASS (TREE_CODE (NODE)))

/* 真源: tree.h:1347 / 1325 */
#define CAN_HAVE_LOCATION_P(NODE) ((NODE) && EXPR_P (NODE))
#define UNKNOWN_LOCATION ((location_t) 0)
#define EXPR_LOCATION(NODE) \
  (CAN_HAVE_LOCATION_P ((NODE)) ? (NODE)->exp.locus : UNKNOWN_LOCATION)

/* 真源: line-map.h:599-611 与 input.h:193-195 */
#define MAX_LOCATION_T ((location_t) 0x7fffffff)
#define ADHOC_BIT ((location_t) 0x80000000)

struct line_maps
{
  int dummy;
};

extern line_maps *line_table;
line_maps *line_table = 0;

inline bool
IS_ADHOC_LOC (location_t loc)
{
  return loc > MAX_LOCATION_T;
}

location_t
get_location_from_adhoc_loc (const line_maps *, location_t loc)
{
  return loc & ~ADHOC_BIT;
}

#define LOCATION_LOCUS(LOC) \
  ((IS_ADHOC_LOC (LOC)) ? get_location_from_adhoc_loc (line_table, LOC) \
			: (LOC))

/* 真源: tree.h:1328 —— 被展开进 if 条件的那一层 */
#define EXPR_HAS_LOCATION(NODE) \
  (LOCATION_LOCUS (EXPR_LOCATION (NODE)) != UNKNOWN_LOCATION)

struct source_range
{
  location_t m_start;
  location_t m_finish;
};

location_t
make_location (location_t start, location_t, location_t finish)
{
  return ADHOC_BIT | (start + finish + 100);
}

/* 真源: c/c-tree.h:170-218 */
struct c_expr
{
  tree value;
  enum tree_code original_code;
  tree original_type;
  source_range src_range;
  bool m_decimal : 1;

  location_t get_start () const { return src_range.m_start; }
  location_t get_finish () const { return src_range.m_finish; }

  location_t get_location () const
  {
    if (EXPR_HAS_LOCATION (value))
      return EXPR_LOCATION (value);
    else
      return make_location (get_start (), get_start (), get_finish ());
  }

  void set_error ()
  {
    value = 0;
    src_range.m_start = UNKNOWN_LOCATION;
    src_range.m_finish = UNKNOWN_LOCATION;
    m_decimal = 0;
  }
};

#include <stdio.h>

static void
fill (c_expr &e, tree_node &n, enum tree_code code, location_t locus,
      location_t start, location_t finish)
{
  n.base.code = code;
  n.exp.locus = locus;
  e.value = &n;
  e.original_code = code;
  e.original_type = 0;
  e.src_range.m_start = start;
  e.src_range.m_finish = finish;
  e.m_decimal = false;
}

int
main ()
{
  c_expr e;
  tree_node n;

  /* 1) 表达式类 + 普通位置: 走 then 分支, 返回原始位置 */
  fill (e, n, CALL_EXPR, 42, 0, 0);
  printf ("%lu\n", (unsigned long) e.get_location ());

  /* 2) 表达式类 + ad-hoc 位置: `IS_ADHOC_LOC` 为真, 条件仍为真 */
  fill (e, n, ARRAY_REF, ADHOC_BIT | 42, 0, 0);
  printf ("%lu\n", (unsigned long) e.get_location ());

  /* 3) 非表达式类: `CAN_HAVE_LOCATION_P` 为 false, 走 else 的 make_location */
  fill (e, n, INTEGER_CST, 42, 3, 5);
  printf ("%lu\n", (unsigned long) e.get_location ());

  /* 4) 表达式类但位置为 0: `EXPR_LOCATION` 为 0, 同样走 else */
  fill (e, n, CALL_EXPR, UNKNOWN_LOCATION, 7, 9);
  printf ("%lu\n", (unsigned long) e.get_location ());

  /* 5) set_error 之后的形状 (同一类里的第二个成员体) */
  e.set_error ();
  printf ("%d %lu\n", e.value == 0 ? 1 : 0, (unsigned long) e.get_start ());
  return 0;
}
