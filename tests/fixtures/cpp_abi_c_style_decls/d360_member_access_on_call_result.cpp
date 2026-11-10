// D360 第一形: **在「调用结果」上访问成员**时, 被调对象的类模板实例必须被要求完整。
//
// 起点是 `D355`/`D358` 之后 GCC 生成器组件的 top-1 (`--component=generator` 实测
// 9 枚 TU 同错):
// ```
// error[E0500]: ... invalid use of incomplete type '__dcc_template_mem_alloc_description_mem_usage'
// ```
// 取证 (`DCC_INCOMPLETE_DEBUG=1`, 打在 `sema.rs` 的 `require_complete_type`) 读出的
// 使用位点不是那枚声明, 而是 `hash_table<...>::expand()` **体内**的
// `hash_table_usage ().release_instance_overhead (...)` (`gcc/hash-table.h:861`,
// 同族还在 `:667` `:702` `:743` `:748` `:762`) —— 类型只写在
// `extern mem_alloc_description<mem_usage>& hash_table_usage (void);` 的**返回类型**里。
//
// 修前的判据缺口: 完整性使用点的类型来自「被访问对象**名字**的声明」(D199 的
// `RefSink::vars`), 表达式树上没有类型, 于是 `f().m` 这一形**没有任何一条路径**
// 为 `desc<mem_usage>` 发实例化请求 —— 同一枚实例先绑到具名引用 (`auto &r = f(); r.m;`)
// 就完全正常, 这是本站取证的关键对照 (见下 NAME 那两格)。
//
// 口径边界: 源码级 `&右值` 仍必须被拒 (D360 第二形的反向件已钉住); 限定名调用
// (`ns::f().m`) 与非唯一重载名不在本条判据里 (本站宁可少一个候选, 也不猜返回类型)。
#include <cstdio>

static int g_calls = 0;

struct stat_obj {
  int total;
  stat_obj() : total(0) {}
  void add(int n) {
    g_calls += 1;
    total += n;
  }
};

// 实例在「函数返回类型的引用」里被索要完整。
template <class T>
class bag {
 public:
  T *item;
  bag(T *i) : item(i) {}
  void register_descriptor(int n) {
    g_calls += 1;
    item->add(n);
  }
  int peek() const { return item->total; }
};

static stat_obj g_stat;
// 对象本体是一枚**局部量**: 「命名作用域上类模板实例的动态初值」是另一条既有缺口
// (其 `__dcc_global_init_*` 引用了从未发射的 `bag_stat_obj_ctor_complete`),
// 混进来会让本夹具红在无关的轴上。本条轴要的是**返回类型**里那个实例。
static bag<stat_obj> *g_bagp;

bag<stat_obj> &usage(void) { return *g_bagp; }
bag<stat_obj> *mkp(void) { return g_bagp; }

int main() {
  int base = g_calls;
  bag<stat_obj> local{&g_stat};
  g_bagp = &local;
  // 1) 承重点: 在调用结果上访问成员 / 调成员函数 (修前整条报不完整类型)
  usage().register_descriptor(5);
  printf("CALLRESULT %d %d\n", g_stat.total, usage().peek());
  // 2) 同一枚实例先绑到具名引用 —— 修前就绿的那条形, 必须仍然绿 (回归件)
  bag<stat_obj> &r = usage();
  r.register_descriptor(2);
  printf("NAME %d %d\n", r.peek(), usage().peek());
  // 3) `->` 那一侧: 返回指针的调用结果
  mkp()->register_descriptor(1);
  printf("ARROW %d %d\n", usage().peek(), mkp()->peek());
  // 4) 链: 调用结果上再取成员, 成员的返回类型又是实例引用
  printf("PEEKONLY %d\n", usage().peek());
  // 5) 调用真的发生了: register_descriptor 4 次 + stat_obj::add 4 次
  printf("CALLS %d\n", g_calls - base);
  return 0;
}
