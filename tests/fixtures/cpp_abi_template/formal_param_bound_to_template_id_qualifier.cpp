// D299 交叉夹具（g++ 逐值）—— 模板**形参**当限定名的限定符用时, 它在实例化后绑定的
// 实参如果是 **template-id** (`default_traits<KeyId>` 这种「默认实参引用同模板另一个
// 形参」的写法), 限定名必须换成保结构的形态, 而不是留下裸形参名 ([temp.dep.type]/1:
// 依赖名要等代入实参才指着哪个类; [temp.res]/8: 实例化期按代入后的实体做名字查找)。
//
// 真源入口 `gcc/hash-set.h:35-39,58` ——
// ```cpp
// template<typename KeyId, typename Traits = default_hash_traits<KeyId> >
// class hash_set {
//   bool add (const KeyId &k) { ... Traits::hash (k) ... }
// };
// ```
// 修前 `Traits::hash` 在单态化产物里第一段仍是 `Traits`, sema 在限定名第一段就
// 报 `'Traits' not found in qualified name`, 19 只 generator TU 的首错。
// 反向对照 (`explicit_ 那一枚用普通类名做实参`) 修前就通过 —— 差别只在**实参是不是
// template-id**, 这正是本站的定性依据。
#include <cstdio>
using std::printf;

template <typename Key>
struct default_traits {
  static unsigned long hash(const Key &k) { return (unsigned long)k * 3u + 1u; }
  static bool equal_keys(const Key &a, const Key &b) { return a == b; }
};

// 与 `default_traits<int>` 同形但**不是 template-id** 的实参: 走 D219 那条既有代入规则。
struct plain_traits {
  static unsigned long hash(const int &k) { return (unsigned long)k * 3u + 1u; }
  static bool equal_keys(const int &a, const int &b) { return a == b; }
};

template <typename KeyId, typename Traits = default_traits<KeyId> >
class hash_set {
 public:
  unsigned long put(const KeyId &k) { return Traits::hash(k); }
  int same(const KeyId &a, const KeyId &b) { return Traits::equal_keys(a, b) ? 1 : 0; }
};

int main() {
  hash_set<int> via_default_arg;         // Traits = default_traits<int>  (template-id)
  hash_set<int, plain_traits> via_named; // Traits = plain_traits         (普通类名)
  printf("tplid=%u named=%u eq=%d ne=%d\n",
         (unsigned)via_default_arg.put(7),
         (unsigned)via_named.put(7),
         via_default_arg.same(2, 2),
         via_default_arg.same(2, 3));
  return 0;
}
