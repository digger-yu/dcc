// [basic.link]/3: 命名空间作用域的 `const` / `constexpr` 对象默认**内部链接**
// (除非显式 `extern`)。`gcc/vec.h:569` 的 `constexpr vnull vNULL{ };` 正是这一形:
// 留成外部链接时每个包含 vec.h 的 TU 各发一份强 `vNULL`,
// `read-md.o` 与 `genmddeps.o` 相链即 `multiple definition of 'vNULL'`,
// 整条 generator 链接断掉。
struct vnull
{
};

constexpr vnull vNULL { };

const int g_const = 5;

// `static` 函数让同一源文件编两次 (= 两个 TU) 时不撞函数名, 只留
// const/constexpr 对象的链接性这一处被测事实。
static int
use_namespace_constants ()
{
  return g_const;
}
