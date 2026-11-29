// §5.10 / §4.4 版本化夹具 (原 /tmp/dccbug/vecit6.cpp)。
//
// 两枚同元数的 `V<T>::iterate` 都被调用。修前合并丢弃 `T *` 定义后，产物里只剩
// `T **` 的体；判据是**两枚都有定义** (W)。
//
// 期望: 编译成功，`V<int>::iterate` 的 `T *` 与 `T **` 两个符号都有定义；
// 退出码 0 (`T *` 把 x 写 0，`T **` 把 p 写 0)。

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
  int *p = &x;
  v.iterate (0, &x);
  v.iterate (0, &p);
  return x != 0 || p != 0;
}
