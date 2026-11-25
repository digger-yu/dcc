// 第 18 轮（续 15）：**同一拼写的两枚实体**在转换检查里被当成同一个类型。
//
// 真源：`gcc/c-family/c-lex.cc:1014` 的
//   `wi::overflow_type wioverflow;` + `wi::umul (wval, ten, &wioverflow)`
// 与 `gcc/wide-int.h:3069` 的**命名空间限定类外定义**
//   `template <typename T1, typename T2> T1 wi::mul (…, overflow_type *overflow)`
//   { … `mul_internal (…, overflow)` … }
// —— 全局另有一枚同名 `enum overflow_type`（`c-family/c-common.h:1485`）。
//
// 两处各自把名字查错了一层，症状合起来是「源与目标逐字相同的转换拒绝」：
//   (1) **实例签名**：`wi::mul` 的实例按使用点（全局）解析形参拼写
//       `overflow_type` ⇒ 绑到全局那枚枚，而体内 `mul_internal` 的形参在
//       `namespace wi` 声明点解析 ⇒ 报
//       `invalid conversion from 'overflow_type *' to 'overflow_type *'`；
//   (2) **局部声明**：`wi::overflow_type o;` 的末段口径（D612）只留裸名，
//       属主只在 `qual_path`，非限定查找先撞上全局同名枚。
//
// 判据：[basic.lookup.unqual]/8（命名空间限定定义的形参表按该命名空间查）+
// [basic.lookup.qual]/1（限定名的末段在该级作用域里查）。两处都必须走**限定**查找，
// 才与 g++ 同解。
//
// 夹具用同名**类**钉住 (2) 的另一半（`wi::widget w; w.wi_w`）：修前报
// `member 'wi_w' not found`（变量被定成全局 `widget`）。

#include <stdio.h>

/* 全局同名实体：真源 c-family/c-common.h 的 enum 与任意全局类 */
enum overflow_type { OT_NONE = 0, OT_OVERFLOW = 1 };
struct widget { int g_w; };

namespace wi
{
  enum overflow_type { OVF_NONE = 0, OVF_OVERFLOW = 1 };
  struct widget { int wi_w; };

  /* 定义点：这里的 overflow_type 就是 wi::overflow_type */
  inline int take (overflow_type *o) { return (int) *o; }

  template <typename T1, typename T2>
  T1 mul_checked (const T1 &, const T2 &, overflow_type *);
}

/* 命名空间限定的类外定义：形参表与实例签名都按 namespace wi 查 */
template <typename T1, typename T2>
T1 wi::mul_checked (const T1 &x, const T2 &y, overflow_type *overflow)
{
  *overflow = OVF_OVERFLOW;
  return x + y + take (overflow) - take (overflow);
}

int main ()
{
  int a = 20, b = 22;
  wi::overflow_type o = wi::OVF_NONE; /* (2): 局部声明写限定名 */
  int r = wi::mul_checked (a, b, &o);

  wi::widget w; /* (2) 的另一半：同名类的限定声明 */
  w.wi_w = 7;
  struct widget g;
  g.g_w = 1000;

  printf ("%d %d %d %d\n", r, (int) o, w.wi_w, g.g_w);
  return 0;
}
