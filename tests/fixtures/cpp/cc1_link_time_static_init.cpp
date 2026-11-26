// 第 18 轮（续 30）：链接期静态初值里的地址常量（GTY root 表 / 格式字符表）
//
// 两只 TU 的首错同属一族：
//   c-family/c-cppbuiltin.cc:
//     global object 'gt_ggc_r_gt_c_family_c_cppbuiltin_h' has a static
//     initializer that is not representable at link time …
//   c-family/c-format.cc:
//     global object 'print_char_table' has a static initializer …
//
// 三处缺口都在「取址表达式的链接期表示」：
//
// 1. `&arr[0].field`（`build/gcc/gt-c-family-c-cppbuiltin.h:26` 的
//    `&lazy_hex_fp_values[0].hex_str`）：成员链的根只认裸 `Ident`/`Member`，
//    中间夹一层数组下标就整条折不出来。地址 = 数组基址 + 常量下标 × 元素宽度
//    + 字段偏移，三者都是链接期常量，由后端的 `AddrOf(Index)` / `AddrOf(Member)`
//    递归落在 `R_X86_64_64` 的 addend 上。
//
// 2. `&arr[enum_constant]`（`gcc/tree.h` 的 `T_I` 展开成
//    `&integer_types[itk_int]`，出现在 `print_char_table` 每一行的
//    `format_type_detail` 里）：语法层的 `fold_static_init_operands` 不进入
//    取址根节点（`AddrOf` 本身是「链接期地址」），下标因此保留 `Ident`；
//    链接期这一侧必须按 `arr + k` 同一份常量折叠求下标。
//
// 3. 数组元素本身是聚合体时，元素内的指针字段（`const char *`）同样是
//    「地址常量 + 常量偏移」—— 与 1 是同一座算式，只换字段。
//
// 修后两张表逐字节落进数据段，运行期读回的值与 g++ 一致。本夹具同时钉住
// `1 * (LAZY_HEX_FP_VALUES_CNT)`、`sizeof (arr[0])`、函数地址转型
// `(gt_pointer_walker) &f`、`LAST_GGC_ROOT_TAB` 的全零尾项与
// `NOLENGTHS` 的部分初始化（数组元素少于声明数时余项补零）。
#include <stdio.h>

/* ---- 形一：GTY root 表（c-cppbuiltin.cc） ---- */

struct lazy_hex_fp_value_struct
{
  const char *hex_str;
  int mode;
  const char *fp_suffix;
};

#define NUM_FLOATN_NX_TYPES 2
#define LAZY_HEX_FP_VALUES_CNT (5 * (3 + NUM_FLOATN_NX_TYPES))

static struct lazy_hex_fp_value_struct lazy_hex_fp_values[LAZY_HEX_FP_VALUES_CNT];
static unsigned lazy_hex_fp_value_count;

typedef void (*gt_pointer_walker) (void *);

static void gt_ggc_m_S (const void *) { }
static void gt_pch_n_S (const void *) { }

struct ggc_root_tab
{
  void *base;
  unsigned long nelt;
  unsigned long stride;
  gt_pointer_walker cb;
  gt_pointer_walker pchw;
};

#define LAST_GGC_ROOT_TAB { 0, 0, 0, 0, 0 }

static const struct ggc_root_tab gt_ggc_r_gt_c_family_c_cppbuiltin_h[] = {
  {
    &lazy_hex_fp_values[0].hex_str,
    1 * (LAZY_HEX_FP_VALUES_CNT),
    sizeof (lazy_hex_fp_values[0]),
    (gt_pointer_walker) &gt_ggc_m_S,
    (gt_pointer_walker) &gt_pch_n_S
  },
  {
    &lazy_hex_fp_values[0].fp_suffix,
    1 * (LAZY_HEX_FP_VALUES_CNT),
    sizeof (lazy_hex_fp_values[0]),
    (gt_pointer_walker) &gt_ggc_m_S,
    (gt_pointer_walker) &gt_pch_n_S
  },
  LAST_GGC_ROOT_TAB
};

static const struct ggc_root_tab gt_pch_rs_gt_c_family_c_cppbuiltin_h[] = {
  { &lazy_hex_fp_value_count, 1, sizeof (lazy_hex_fp_value_count), 0, 0 },
  { &lazy_hex_fp_values, 1, sizeof (lazy_hex_fp_values), 0, 0 },
  LAST_GGC_ROOT_TAB
};

/* ---- 形二：printf 格式字符表（c-format.cc） ---- */

enum format_std_version { STD_C89, STD_C94, STD_C9L, STD_C99, STD_C23, STD_EXT };
enum integer_type_kind { itk_char, itk_schar, itk_int, itk_uint };
enum format_lengths { FMT_LEN_none, FMT_LEN_hh, FMT_LEN_h, FMT_LEN_l, FMT_LEN_MAX };

static int integer_types[4];

struct format_type_detail
{
  enum format_std_version std;
  const char *name;
  int *type;
};

struct format_char_info
{
  const char *format_chars;
  int pointer_count;
  enum format_std_version std;
  format_type_detail types[FMT_LEN_MAX];
  const char *flag_chars;
  const char *flags2;
  const struct format_char_info *chain;
};

#define T_I { STD_C89, 0, &integer_types[itk_int] }
#define T_UI { STD_C89, 0, &integer_types[itk_uint] }
#define BADLEN { STD_C89, 0, 0 }
/* `NOLENGTHS` 比 `types[FMT_LEN_MAX]` 短：余项必须补零，不能把下一行的值
   平铺进来。 */
#define NOLENGTHS { BADLEN, BADLEN, BADLEN, BADLEN }

static const format_char_info print_char_table[] =
{
  { "di",  0, STD_C89, { T_I,  BADLEN, BADLEN, BADLEN }, "-wp0 +'I", "i",  0 },
  { "oxX", 0, STD_C89, { T_UI, BADLEN, BADLEN, BADLEN }, "-wp0#",    "i",  0 },
  { 0,     0, STD_C89, NOLENGTHS,                       "",         0,    0 }
};

int
main ()
{
  int ok1 = gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].base
	    == (void *) &lazy_hex_fp_values[0].hex_str
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[1].base
	       == (void *) &lazy_hex_fp_values[0].fp_suffix
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].nelt
	       == 1 * (LAZY_HEX_FP_VALUES_CNT)
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].stride
	       == sizeof (lazy_hex_fp_values[0])
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].cb
	       == (gt_pointer_walker) &gt_ggc_m_S
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].pchw
	       == (gt_pointer_walker) &gt_pch_n_S
	    && gt_ggc_r_gt_c_family_c_cppbuiltin_h[2].base == 0;
  int ok2 = gt_pch_rs_gt_c_family_c_cppbuiltin_h[0].base
	    == (void *) &lazy_hex_fp_value_count
	    && gt_pch_rs_gt_c_family_c_cppbuiltin_h[1].base
	       == (void *) &lazy_hex_fp_values
	    && gt_pch_rs_gt_c_family_c_cppbuiltin_h[2].base == 0;

  /* 真正解引用两张表：证明落盘的是可用的重定位，而不是被静默补零。 */
  lazy_hex_fp_values[0].hex_str = "hx";
  lazy_hex_fp_values[0].fp_suffix = "sfx";
  integer_types[itk_int] = 42;
  integer_types[itk_uint] = 7;

  const char *hex = *(const char **) gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].base;
  const char *suf = *(const char **) gt_ggc_r_gt_c_family_c_cppbuiltin_h[1].base;
  int vi = *print_char_table[0].types[0].type;
  int vu = *print_char_table[1].types[0].type;
  int ok3 = print_char_table[0].types[0].type == &integer_types[itk_int]
	    && print_char_table[1].types[0].type == &integer_types[itk_uint]
	    && print_char_table[2].types[0].type == 0
	    && print_char_table[0].chain == 0;

  printf ("%d %d %d %d %s %s %d %d %d\n", ok1, ok2, ok3,
	  (int) gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].nelt,
	  hex, suf, vi, vu,
	  (int) gt_ggc_r_gt_c_family_c_cppbuiltin_h[0].stride);
  return ok1 && ok2 && ok3 && hex[0] == 'h' && suf[0] == 's'
	 && vi == 42 && vu == 7 ? 0 : 1;
}
