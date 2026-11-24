// CC1 站 (第 18 轮续 4): 以 `(int) sizeof (嵌套类)` 初始化的 `static const int`。
// [class.mem]/6 的 complete-class context **不含**静态数据成员初值: 初值只看得见
// 声明在它**之前**的嵌套类。修前嵌套类要到第 3 遍才构建, 第 1 遍折初值时
// `sizeof` 的操作数仍不完整 ⇒ 折不出、也不进待折池, 使用点退化成读一枚从未分配
// 的栈槽 (每次运行打印不同的垃圾值)。修法是第 0 遍按成员**声明序**把「更早的
// 嵌套类 + 后续静态初值类型操作数里引用它」这一对提前构建 (体仍延后)。
#include <stdio.h>

template <class K, class V>
struct m
{
  typedef K key_type;
  struct e
  {
    K k;
    V v;
  };
  static const int sz = (int) sizeof (e);
};

struct M
{
  struct e
  {
    char k;
    int v;
  };
  // 对照列: 不涉及 sizeof 的静态常量初值, 折叠路径不受本次改动影响。
  static const int plain = 2 * 3;
  static const int sz = (int) sizeof (e);
};

int
main ()
{
  // 模板形: 实参替换后嵌套类为 `m<K, V>::e` (char+int=8, long+int=16)。
  printf ("%d %d\n", m<char, int>::sz, m<long, int>::sz);
  // 非模板形: 嵌套类定义在静态成员之前 (char+int=8)。
  printf ("%d %d\n", M::sz, M::plain);
  // 对照: 运行期直接 sizeof 同一批嵌套类对象, 必须与上面的折叠值一致。
  m<char, int>::e me;
  m<long, int>::e ml;
  M::e mm;
  printf ("%d %d %d\n", (int) sizeof (me), (int) sizeof (ml), (int) sizeof (mm));
  return 0;
}
