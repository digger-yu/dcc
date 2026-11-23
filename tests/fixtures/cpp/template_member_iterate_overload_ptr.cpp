// §5.10 / §4.4 版本化夹具 (原 /tmp/dccbug/vecit.cpp)。
//
// 类外给出两枚**同元数**的 `V<T>::iterate` 定义 (`T *` 与 `T **`)。parser 曾按
// (kind, name, arity) 认同一成员，合并时丢掉第一枚定义；这里只调用 `T *` 那一枚，
// 判据是产物里该重载**有定义** (W)，而不是一条只有调用的 U。
//
// 期望: 编译成功，`V<int>::iterate(unsigned, int *)` 有定义；退出码 0
// (`iterate` 把 `x` 写成 0)。

template <typename T>
struct V
{
  unsigned m_num;
  T *m_vec;

  void iterate (unsigned, T *);
  void iterate (unsigned, T **);
};

template <typename T>
void V<T>::iterate (unsigned, T *p)
{
  *p = 0;
}

template <typename T>
void V<T>::iterate (unsigned, T **p)
{
  *p = 0;
}

int main ()
{
  V<int> v;
  v.m_num = 0;
  v.m_vec = 0;
  int x = 7;
  v.iterate (0, &x);
  return x != 0;
}
