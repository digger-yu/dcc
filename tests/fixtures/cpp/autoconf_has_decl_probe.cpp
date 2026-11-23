// gcc_AC_CHECK_DECLS 探针形 (`gcc/configure:12339` 一族的统一模板):
//
//   char *(*pfn) = (char *(*)) NAME;
//
// 两个形态此前 dcc 都不认:
//   ① 块语句里的括号声明符 `char *(*pfn)`: 括号只是多余的括号, pfn 的类型是
//      `char **`。语句侧判据只放行「括号指针 + `(` / `[` 后缀」, 该形直接落
//      表达式路径 → OpaqueStmt。
//   ② C 风格 cast 的目标类型 `(char *(*))`: type-id 解析在 `char *` 之后就
//      返回, 没有分组声明符后缀。
//
// 后果不止一条语句: GCC configure 的 60+ 个 HAVE_DECL_* 全用这一模板, 探针
// 失败把它们全写成 0, `gcc/system.h` 于是按「系统没声明」给 strsignal 补
// `extern const char *strsignal(int);`, 与 glibc 的 `char *` 返回类型冲突,
// gcc 主体第一步就报 `'strsignal' conflicts with a previous declaration`。

extern char *probe_target (const char *);

// ① + ②: 探针本体。
int
probe_declared ()
{
  char *(*pfn) = (char *(*)) probe_target;
  return pfn != 0;
}

// ①: 无初始化器的括号指针声明 (`pfn` 是 `char **`)。
int
probe_uninitialized ()
{
  char *(*pfn);
  pfn = 0;
  return pfn == 0;
}

// ②: 带形参表的 cast 目标 `(int (*)(int))` 必须解析成「指向函数的指针」,
// 不能多包一层 (否则是 `int (**)(int)`, sema 会拒绝同型初始化)。
int
probe_cast_fnptr ()
{
  int (*f) (int) = (int (*)(int)) 0;
  return f == 0;
}

int
main ()
{
  return probe_declared () + probe_uninitialized () + probe_cast_fnptr ();
}
