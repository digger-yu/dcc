// 第 18 轮（续 43）：枚举常量作全局标量初值（`((void) 0, E_…)` 逗号式）
//
// 首错来自 GCC `c-family/c-common.cc:64`：
//   machine_mode c_default_pointer_mode = VOIDmode;
//   global object 'c_default_pointer_mode' has a static initializer that is
//   not representable at link time (dynamic initialization is not emitted);
//   refusing to silently zero-initialize it
//
// 根因不在枚举常量本身：`machine_mode` 是 `build/gcc/insn-modes.h` 里的枚举，
// `E_VOIDmode` 是首个枚举量（= 0），单独作初值时两个编译器都编得过。真正挡住
// 折叠的是同文件给的宏拼法：
//
//   #ifdef USE_ENUM_MODES
//   #define VOIDmode E_VOIDmode
//   #else
//   #define VOIDmode ((void) 0, E_VOIDmode)
//   #endif
//
// 即初值是一棵**逗号运算符**树 `Comma([Cast(Void, 0), Ident(E_VOIDmode)])`。
// [expr.comma]/1 规定它的值就是右操作数；parser 的整型常量折叠
// (`fold_int_const_expr`) 与链接期折叠 (`const_init_int` /
// `cpp_static_initializer`) 都没有 Comma 臂，于是整个初值折不出，被如实拒绝。
//
// 修法：两层折叠都补 Comma 臂，取右操作数的值，但**被丢弃的左操作数必须是
// 常量表达式**（`(void) 0` 这类拼法先剥 void 转型壳）；左侧有调用/赋值时是
// 真正的运行期动态初始化，仍走「拒绝而不是零初始化」的守卫。
//
// 本夹具钉住四条通道：
//   1. 非 const 枚举全局量 = 宏展开的逗号式（c-common.cc 那一形）；
//   2. static 枚举量取非零枚举量（证明取的是右操作数，不是零）；
//   3. 逗号式作数组下标的取址初值（`&arr[((void) 0, k)]`，链接期地址常量）；
//   4. 逗号式嵌进算术（`((void) 0, QImode) * 5`）与数组维度。
#include <stdio.h>

/* ---- 形一：insn-modes.h 的机器模式枚举与宏拼法 ---- */

enum machine_mode
{
  E_VOIDmode,			/* machmode.def:194 */
#define HAVE_VOIDmode
#ifdef USE_ENUM_MODES
#define VOIDmode E_VOIDmode
#else
#define VOIDmode ((void) 0, E_VOIDmode)
#endif
  E_BLKmode,			/* machmode.def:198 */
#define HAVE_BLKmode
#ifdef USE_ENUM_MODES
#define BLKmode E_BLKmode
#else
#define BLKmode ((void) 0, E_BLKmode)
#endif
  E_QImode,			/* machmode.def:230 */
#define HAVE_QImode
#ifdef USE_ENUM_MODES
#define QImode E_QImode
#else
#define QImode ((void) 0, E_QImode)
#endif
  MAX_MACHINE_MODE
};

/* c-common.cc:64 —— 非 const 的命名空间作用域标量，初值是逗号式。 */
machine_mode c_default_pointer_mode = VOIDmode;

/* 同一宏拼法的第二种用法：值与零初始化不同，能分清「取右操作数」与「补零」。 */
static enum machine_mode saved_mode = QImode;

/* 逗号式嵌进算术：链接期折叠要能穿过 Comma 取左值再算。 */
static int mode_scaled = ((void) 0, E_QImode) * 5;

/* 逗号式作数组维度：[expr.comma]/1 的值同样是右操作数。 */
static int vec[((void) 0, 3)] = { 1, 2, 3 };

/* ---- 形二：逗号式作取址下标（链接期地址常量） ---- */

static int integer_types[4];

static int *int_ptr = &integer_types[((void) 0, 2)];

int
main ()
{
  int ok1 = c_default_pointer_mode == 0;
  int ok2 = saved_mode == E_QImode;

  /* 真正解引用：证明落盘的是可用的重定位而不是被静默补零。 */
  integer_types[2] = 42;
  int ok3 = int_ptr == &integer_types[2] && *int_ptr == 42;

  int ok4 = mode_scaled == 10 && vec[0] == 1 && vec[1] == 2 && vec[2] == 3
	    && sizeof (vec) == 3 * sizeof (int);

  printf ("%d %d %d %d %d %d %d %d\n", ok1, ok2, ok3, ok4,
	  (int) c_default_pointer_mode, (int) saved_mode, mode_scaled,
	  (int) (sizeof (vec) / sizeof (vec[0])));
  return ok1 && ok2 && ok3 && ok4 ? 0 : 1;
}
