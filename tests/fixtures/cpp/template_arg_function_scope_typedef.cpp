// 第 16 轮: genrecog TU 收敛带出的三处类型身份 / 名字解析缺陷。
//
// 形状一 (函数作用域 typedef 作模板实参): `typedef pair<parameter *, unsigned>
// local_param;` 之后写 `auto_vec<local_param, 2>` —— 别名与目标是**同一个**特化
// ([dcl.typedef]/1)。修前重写侧不认块作用域别名, 按拼写铸出第二枚实例类, 而它的
// 类体落在命名空间作用域、别名在那里不可见: `alignas argument of member
// 'm_pfx' is not a complete type: unknown class type: local_param`
// (真源 `gcc/genrecog.cc:2666` 的 `auto_vec <pending_param, 32>`)。
//
// 形状二 (派生实例继承基类的成员运算符): `auto_vec<T, N> : vec<T, embed>` 的
// `operator[]` 定义在基类里, 而成员表按**实例类名**建键 —— 基类那一档必须沿
// 实例化后的基类名查。修前 `pending[0]` 推不出元素类型 ⇒ 外层模板调用整条放弃
// (真源 `gcc/genrecog.cc:4105` 的 `&worklist[0] + reverse_s`)。
//
// 形状三 (限定名写的嵌套类): `holder::range r (a, b);` 在 AST 里只剩末段
// `range` (D612), 属主在 `qual_path` 里; 修前 sema 的平行通道只认成员 typedef,
// 嵌套类落到非限定查找: `unknown class type: range`
// (真源 `gcc/genrecog.cc:3732` 的 `state::range r (start, end)`)。

template <typename T1, typename T2> struct pair
{
  T1 first;
  T2 second;
};

struct parameter
{
  int v;
};

struct heap
{
};
struct embed
{
};

template <typename T, typename L> struct vec
{
  /* 与 GCC `vec.h:655` 同形: `alignas (T)` 要求 T 在实例类那一格已完整。 */
  alignas (T) alignas (long) long m_pfx;
  T *m_vec;
  T &operator[] (unsigned i) { return m_vec[i]; }
  unsigned length () const { return 2; }
};

template <typename T, unsigned N> struct auto_vec : vec<T, embed>
{
  T m_data[N];
};

static int check (parameter **p)
{
  typedef pair<parameter *, unsigned> local_param;
  local_param slot;
  slot.first = p[0];
  slot.second = 7;
  auto_vec<local_param, 2> pending;
  pending.m_vec = &slot;
  return pending[0].second == 7 && pending.length () == 2 ? 0 : 1;
}

struct holder
{
  struct range
  {
    int lo, hi;
    range (int a, int b)
    {
      lo = a;
      hi = b;
    }
  };
  int f (int a, int b)
  {
    range r (a, b);
    return r.hi;
  }
};

int main ()
{
  parameter p;
  p.v = 5;
  parameter *pp = &p;
  auto_vec<parameter, 4> v;
  v.m_vec = v.m_data;
  v.m_data[0].v = 1;
  v.m_data[1].v = 2;
  holder h;
  int ok = check (&pp) == 0 && h.f (3, 4) == 4 && v[1].v == 2;
  return ok ? 0 : 1;
}
