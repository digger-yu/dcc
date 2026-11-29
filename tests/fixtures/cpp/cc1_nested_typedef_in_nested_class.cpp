// 第 18 轮（续 13）：**嵌套类字段引用的外围成员 typedef**。
//
// 真源是 GCC `gcc/timevar.h` 的 `class timer`：
//   :123  struct timevar_def;                      // 嵌套类前向声明
//   :132  typedef hash_map<timevar_def *, timevar_time_def> child_map_t;
//   :135  struct timevar_def { … child_map_t *children; };   // 字段引用上面那枚别名
//   :184  timevar_def m_timevars[TIMEVAR_LAST];    // 外层按值字段 ⇒ 嵌套类必须提前成体
//
// 修前：第 0 遍为了给 `m_timevars` 定布局会先把 `timevar_def` 构建出来，而那一刻
// 它自己的字段类型 `child_map_t *children` 要在第 1 遍 `convert_type` 里解析 ——
// 成员 typedef 的提前登记（D112）只看**本类自己的**数据成员，于是别名还没进类作用域，
// 报 `unknown class type: child_map_t (使用点: timevar_def)`
// （`c-family/c-lex.cc` 的首错）。
//
// 判据：[class.mem]/1 的类作用域对**嵌套类的成员声明**同样成立（嵌套类体在类作用域
// 内），所以外围成员 typedef 在嵌套类的字段类型位置同样可见；指针字段不要求所指完整
// （[basic.types]/4），故 `child_map_t` 的目标可以是任意模板特化。

template <typename K, typename V>
struct hash_map
{
  struct entry
  {
    K key;
    V value;
  };

  entry *m_slots;
  int m_n;

  hash_map () : m_slots (0), m_n (0) {}
  int size () const { return m_n; }
  bool empty () const { return m_n == 0; }
};

class timer
{
 public:
  void push (int x) { m_pushes += x; }

  int pushes () const { return m_pushes; }

 private:
  struct timevar_def;
  void push_internal (struct timevar_def *tv);

  typedef hash_map<timevar_def *, int> child_map_t;

  struct timevar_def
  {
    int elapsed;
    const char *name;
    unsigned used : 1;
    child_map_t *children;
  };

  timevar_def m_timevars[3];
  int m_pushes;

 public:
  timer () : m_pushes (0)
  {
    for (int i = 0; i < 3; i++)
      {
	m_timevars[i].elapsed = 0;
	m_timevars[i].name = 0;
	m_timevars[i].used = 0;
	m_timevars[i].children = 0;
      }
  }

  bool all_empty () const
  {
    return m_timevars[0].children == 0 && m_timevars[2].used == 0;
  }
};

#include <stdio.h>

int main ()
{
  timer t;
  t.push (7);

  /* 3 个 timevar_def = 3 * (int + 指针 + 位域) —— 只打印结构尺寸与成员值 */
  printf ("%d %d\n", (int) sizeof (timer), (int) sizeof (hash_map<int, long>));
  printf ("%d %d %d\n", t.pushes (), t.all_empty () ? 1 : 0,
	  (int) sizeof (((timer *) 0)->pushes ()));
  return 0;
}
