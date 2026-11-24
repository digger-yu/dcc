// CC1 站（gcc/vec.h:2361 `array_slice` + gcc/langhooks.h:552 的字段形状）:
//   `array_slice<const struct scoped_attribute_specs *const>` 由 4 元数组
//   `c_objc_attribute_table` 在**聚合初始化**里构造。三处真源一起参与：
//   ① [dcl.array]/1: 数组元素的顶层 cv 属于元素类型（`const S *const[3]`）；
//   ② [temp.deduct.call]/2: `T (&)[N]` 从数组元素推出**带 cv 的** T；
//   ③ [dcl.init.aggr]/2: 聚合字段的子句可以是一次构造模板调用。
#include <stdio.h>

template <typename T> class array_slice
{
public:
  array_slice () : m_base (0), m_size (0) {}
  template <unsigned long N>
  array_slice (T (&array)[N]) : m_base (array), m_size ((unsigned) N) {}
  unsigned size () const { return m_size; }

  T *m_base;
  unsigned m_size;
};

struct spec
{
  int a;
  int b;
};

static const struct spec *const table[] = { 0, 0, 0 };

struct hooks
{
  array_slice<const struct spec *const> attribute_table;
  int tail;
};

hooks h = { table, 7 };

int main ()
{
  printf ("%u %d\n", h.attribute_table.size (), h.tail);
  return 0;
}
