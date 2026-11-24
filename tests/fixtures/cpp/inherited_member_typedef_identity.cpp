// D(genmatch-trait): 两条互补的类型身份 + 完整性链路, 真源 `gcc/hash-traits.h`
// 与 `gcc/hash-map.h`:
//
//   ① 继承来的成员 typedef (`nofree_string_hash` → `string_hash` →
//      `typed_noop_remove<const char *>` 的 `value_type`) 作为模板实参时必须折成
//      目标 (`const char *`) —— 否则 `pair<T::value_type,int>` 与
//      `pair<const char*,int>` 是两枚实体 (`invalid initialization of reference of
//      type … from expression of type …` 那一条)。
//   ② 嵌套类 `hash_entry` 的字段类型 `Key` 经**多跳**成员 typedef 链折到
//      `std::pair<…>` 之后, 该 pair 必须是**完整**的: `__has_trivial_destructor
//      (hash_entry)` 会递归检查字段 (`type trait requires a complete type: …
//      is incomplete` 那一条)。

#include <stdio.h>

namespace std {
template <class A, class B> struct pair {
  A first;
  B second;
};
}

template <class T> struct pointer_hash {
  typedef T *value_type;
  typedef T *compare_type;
};

struct string_hash : pointer_hash<const char> {};

template <class T> struct typed_noop_remove {
  static inline void remove (T &) {}
};

struct nofree_string_hash : string_hash, typed_noop_remove<const char *> {};

template <class T> struct int_hash {
  typedef T value_type;
  typedef T compare_type;
};

template <class T1, class T2> struct pair_hash {
  typedef std::pair<typename T1::value_type, typename T2::value_type> value_type;
  typedef std::pair<typename T1::compare_type, typename T2::compare_type> compare_type;
  static bool equal (const value_type &x, const compare_type &y)
  {
    return x.first == y.first && x.second == y.second;
  }
};

template <class H, class V> struct simple_hashmap_traits {
  typedef typename H::value_type key_type;
};

template <class T> inline bool need_finalization_p () {
  return !__has_trivial_destructor (T);
}

template <class KeyId, class Value, class Traits> struct hash_map {
  typedef typename Traits::key_type Key;
  struct hash_entry {
    Key m_key;
    Value m_value;
  };
};

typedef pair_hash<nofree_string_hash, int_hash<int> > location_hash;
typedef hash_map<location_hash, int, simple_hashmap_traits<location_hash, int> > map_t;

// 与真源同形: hash_map 实例在命名空间作用域**成对象**, 实例类体与其嵌套
// `hash_entry` 因此在 `main` 之前登记 (trait 求值点在其后)。
static map_t the_map;

int
main ()
{
  (void) the_map;
  std::pair<const char *, int> a, b;
  a.first = "x";
  a.second = 2;
  b.first = "x";
  b.second = 2;
  int eq = location_hash::equal (a, b) ? 1 : 0;
  // sizeof(pair<const char *, int>) = 16 ⇒ hash_entry 是 16 + 4 → 24, 析构平凡。
  int needs = need_finalization_p<map_t::hash_entry> () ? 1 : 0;
  printf ("%d %d %d\n", eq, (int) sizeof (map_t::hash_entry), needs);
  return 0;
}
