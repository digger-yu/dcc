// 第 18 轮（续 35）：**类模板实例的完整性（第二组）**。
//
// 真源两处：
//   * `gcc/c-family/c-spellcheck.cc:82` 的
//     `best_macro_match::best_macro_match (…) : best_match <goal_t, candidate_t> (…)`
//     —— `goal_t` / `candidate_t` 是**基类自己的成员 typedef**，继承进派生类
//     作用域。修前 dcc 把这条 mem-initializer-id 按**书写形态**摊成
//     `__dcc_template_best_match_goal_t_candidate_t`（实参停在 typedef 名上），
//     sema 既找不到这个字段也找不到这个类 ⇒
//     `class 'best_macro_match' does not have any field named '…' (使用点:
//     best_macro_match)`（c-spellcheck.cc 首错）。
//     判据：[class.base.init]/2 —— mem-initializer-id 指的就是那枚直基；[temp.type]/1
//     —— 实例身份由**代入后的实参表**决定 (`best_match<tree, cpp_hashnode *>`)。
//   * `gcc/debug.h:264` 的 `typedef hash_map<const_tree, int>
//     decl_to_instance_map_t;` / `gcc/timevar.h:132` 的成员别名 `child_map_t`。
//     成员别名 / `new <别名>` / 按值字段都要求目标特化在**使用点之前**已完整
//     （[basic.types]/4、[expr.new]/4）：只能停在别名本身就会得到前向壳 ⇒
//     `invalid use of incomplete type '__dcc_template_hash_map_…'`。
//     夹具把 `hash_map` 的默认实参声明（`gcc/mem-stats.h:22` 那一形）与真定义分开，
//     字段一律按值 —— 完整性要求必须穿透别名、落到同一枚特化上。
//
// 两个形状都走 `cpp_gcc_cross_check`：两个编译器的输出逐字对照。

#include <stdio.h>

/* ── 形状一：基类实例子对象 + mem-initializer-id 用基类自己的 typedef ── */

template <typename G, typename C>
class best_match
{
public:
  typedef G goal_t;
  typedef C candidate_t;

  best_match (G goal, unsigned int best_distance_so_far)
    : m_goal (goal), m_len (best_distance_so_far)
  {
  }

  void consider (C candidate) { m_best = candidate; }
  C best () const { return m_best; }
  unsigned int len () const { return m_len; }

protected:
  G m_goal;
  unsigned int m_len;
  C m_best = 0;
};

struct tree_node
{
  int ident;
};

class best_macro_match : public best_match<int, tree_node *>
{
public:
  best_macro_match (int goal, unsigned int best_distance_so_far, int tag);
};

/* 类外定义：id 写成基类的 `goal_t` / `candidate_t`（继承名）。 */
best_macro_match::best_macro_match (int goal, unsigned int best_distance_so_far,
				    int tag)
  : best_match <goal_t, candidate_t> (goal, best_distance_so_far)
{
  m_goal += tag;
}

/* ── 形状二：成员别名 / 按值字段里的 hash_map 特化 ── */

/* 与 `gcc/mem-stats.h:22` 同形：只有声明，带默认第三实参。 */
template <typename Key, typename Value,
	  typename Traits = void *>
class hash_map;

template <typename KeyId, typename Value, typename Traits>
class hash_map
{
public:
  struct hash_entry
  {
    KeyId m_key;
    Value m_value;
  };

  hash_map () : m_table (0), m_size (0) {}
  explicit hash_map (int n) : m_table (0), m_size (n) {}

  int size () const { return m_size; }

private:
  hash_entry *m_table;
  int m_size;
};

struct timevar_def
{
  int elapsed;
};

/* 成员别名：目标特化必须在 `timer` 的布局之前完整。 */
class timer
{
public:
  timer () : m_timevars (), m_children () {}

  int elapsed (int i) const { return m_timevars[i].elapsed; }

private:
  typedef hash_map<int, timevar_def> child_map_t;

  timevar_def m_timevars[3];
  child_map_t m_children;
};

int main ()
{
  tree_node n;
  n.ident = 7;

  best_macro_match b (5, 3, 2);
  b.consider (&n);

  printf ("%d %d %d %d\n", (int) sizeof (best_macro_match), b.len (),
	  b.best () == &n ? 1 : 0, (int) (b.best ()->ident));

  timer t;
  printf ("%d %d %d\n", (int) sizeof (timer), t.elapsed (0),
	  (int) sizeof (hash_map<int, timevar_def>));
  return 0;
}
