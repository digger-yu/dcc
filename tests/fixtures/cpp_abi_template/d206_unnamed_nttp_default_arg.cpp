// D206: **无名非类型模板形参带默认实参** —— GCC `gcc/poly-int.h:65` 的
//   template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
//   struct poly_coeff_traits;
// 此前整条模板声明被顶层容错降级成 `CppDecl::Opaque`，sema 硬报
// `unsupported opaque declaration: <typename T, wi::precision_type = wi::int_traits<T>::`
// —— generator 层 25/34 TU 的同一条首错 (genextract/genattr/genflags/genopinit …)。
//
// 机理边界 (为什么旧实现只在「有默认」时塌): 无名 NNTP 的 D172 臂只接手
// 「类型后直接 `>`/`,`」；类型后是 `=` 时整体回滚，再由 `expect_ident()` 把
// **类型词本身**当成形参名。于是
//   * 类型是关键字 (`int`) 或限定名 (`wi::precision_type`) -> 后续 `=`/`::` 无法收尾
//     -> 解析期硬错 -> Opaque (本夹具的主诉)；
//   * 类型是裸标识符 (`bare_e = BA`) -> 反而「编得过」，但记的是 `name="bare_e"`
//     且默认值按**类型**解析 —— 误parse，默认实参整条丢失 (`bs` 那一行钉住它)。
//
// 本夹具只钉 D206 这一层「语法收下 + 主模板取值 + 有名/无名默认值求值」。
// 偏特化在**默认实参补齐后**被选中是另一条债 (任务 #16 残留：同一份声明写成
// `pct<T, wi::VAR>` 偏特时 dcc 仍静默取主模板的值)，故意不在此处断言，
// 以免把已知未闭合的行为钉成期望。
#include <cstdio>

namespace wi
{
  enum precision_type { CONST_PRECISION, VAR_PRECISION };

  template <typename T> struct int_traits
  {
    static const enum precision_type precision_type = VAR_PRECISION;
    static const unsigned int size = sizeof (T);
  };
}

/* 1) 真源形状：无名 NNTP，限定枚举类型 + 依赖默认式，且**只有前置声明**。 */
template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
struct poly_coeff_traits;

/* 2) 同上但带定义，成员取值走主模板 (gcc/wide-int.h:2041 的形状)。 */
template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
struct holder
{
  static const int v = 7;
  static const unsigned s = sizeof (T);
};

/* 3) 无名 NNTP + 字面量默认 (libstdc++ `template<typename T, int = 4>` 一族)。 */
template<typename T, int = 4> struct li { static const int v = 5; };

/* 4) 无名 NNTP + bool 默认 (D169/D172 形)。 */
template<typename T, bool = true> struct bl { static const int v = 9; };

/* 5) 形参类型是裸枚举名：D206 前是「类型词被当形参名」的误parse，默认值丢失。 */
enum bare_e { BA, BB };
template<typename T, bare_e = BA> struct bs { static const int v = 6; };

/* 6) 有名 NNTP 带默认：对照零回归，默认值必须真的参与实例化。 */
template<typename T, int N = 3> struct nm { static const int v = N; };

/* 7) 真 libstdc++ 的 B 族 (`<algorithm>` 的 __is_memcmp_ordered_with): 默认式是含
   `sizeof` 与 `==` 的**依赖常量表达式**，账本任务 #10 的原始证据。 */
template <typename _Tp, typename _Up, bool = sizeof (_Tp) == sizeof (_Up)>
struct fam_b { static const int v = 11; };

int main ()
{
  poly_coeff_traits<int> *p = 0;
  printf ("v=%d s=%u li=%d bl=%d bs=%d nm=%d fam=%d fwd=%d\n",
          holder<short>::v, holder<short>::s, li<char>::v, bl<char>::v,
          bs<char>::v, nm<char>::v, fam_b<int, long>::v, p == 0);
  return 0;
}
