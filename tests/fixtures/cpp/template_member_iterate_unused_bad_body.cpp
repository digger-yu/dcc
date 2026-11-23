// §5.10 / §4.4 版本化夹具 (原 /tmp/dccbug/vecit8.cpp)。
//
// `T = struct S` 时 `T *` 版的体 `*p = 0;` 不合法 (int → S 的转换不存在)。
// 只调用 `T **` 版，因此判据是**只实例化被调用的那一枚**：`T *` 的体不许被
// 实例化 ([temp.inst]/8)，否则整个 TU 会报
// `conversion from 'int' to non-scalar type 'S'`。
//
// 期望: 编译成功，只有 `V<S>::iterate(unsigned, S **)` 的定义；退出码 0
// (`T **` 把 p 写 0)。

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

struct S {};

int main ()
{
  V<S> v;
  v.m_num = 0;
  v.m_vec = 0;
  S s;
  S *p = &s;
  v.iterate (0, &p);
  return p != 0;
}
