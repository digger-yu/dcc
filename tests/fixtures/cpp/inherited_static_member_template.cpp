// D(genmatch-isempty) + D(is-a-ref): 类限定调用 `C::f` 的两个既有缺口,
// 真源 `gcc/hash-map-traits.h` / `gcc/hash-map.h` / `gcc/is-a.h`。
//
//   ① `sinfo_hashmap_traits` 只派生自 `simple_hashmap_traits<…>`, 而 `is_empty`
//      是**基类**里的成员函数模板 (类内声明 + 类外定义)。派生类那一段什么都没有,
//      按直接限定名查注册表恒空 ⇒ sema 报 `'is_empty' not found in qualified name`。
//   ② 同名的两个 `is_a` 重载 (machmode 的 `is_a (machine_mode)` 与 is-a.h 的
//      `is_a (U *)`) 在实参是 `T&` (vec 的 `operator[]` 对 `T = operand *` 的返回)
//      时必须按类族否决前者 —— 否则实例体里的 `T::includes_p` 拿指针去限定名查找,
//      报 `'T' not found in qualified name`。

#include <stdio.h>

// ① 继承来的成员函数模板 (类外定义)。
template <class H, class V> struct simple_hashmap_traits {
  typedef typename H::value_type key_type;
  template <class T> static bool is_empty (const T &);
};

template <class H, class V> template <class T>
bool simple_hashmap_traits<H, V>::is_empty (const T &entry)
{
  return H::is_empty (entry.m_key);
}

struct ptr_hash {
  typedef int value_type;
  static bool is_empty (int v) { return v == 0; }
};

struct sinfo_hashmap_traits : simple_hashmap_traits<ptr_hash, int> {};

template <class Key, class Traits> struct table {
  struct entry {
    Key m_key;
    int m_value;
  };
  static bool empty_p (const entry &e) { return Traits::is_empty (e); }
};

// ② 同名重载: 标量形参那一枚对指针/引用实参必须不可行。
struct mode_like {
  int m;
};

struct operand {
  int k;
};

struct expr : operand {
  int what;
};

template <class T> inline bool is_a (mode_like) { return T::includes_p (0); }

template <class T, class U> inline bool is_a (U *p) { return p != 0; }

template <class T> struct vec_like {
  T *data;
  T &operator[] (int i) const { return data[i]; }
};

int
main ()
{
  table<int, sinfo_hashmap_traits>::entry e;
  e.m_key = 0;
  e.m_value = 7;
  int empty = table<int, sinfo_hashmap_traits>::empty_p (e) ? 1 : 0;

  expr *ops[2];
  expr one;
  ops[0] = &one;
  ops[1] = 0;
  vec_like<expr *> v;
  v.data = ops;
  int hit = is_a<expr *> (v[0]) ? 1 : 0;
  int miss = is_a<expr *> (v[1]) ? 1 : 0;
  printf ("%d %d %d\n", empty, hit, miss);
  return 0;
}
