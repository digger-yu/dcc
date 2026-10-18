// D301 交叉夹具（g++ 逐值）—— 类模板实例的**嵌套类**, 按 `Tpl<Args>::nested` 这个拼写
// 取用时必须落到实例化时真正登记的那一枚类 ([temp.local]/1: 嵌套类名在它的外层类作用域
// 中就是那个名字; [basic.lookup.qual]/1: 限定名逐段解析)。
//
// dcc 的实例化给实例体里的嵌套类**另起了名字** (`nested_instance_name`: 外层实例名 +
// `_` + 源短名, D115), 体内使用点、访问表键、符号登记三处都用这个新名。而类型通道
// 此前只会把限定名拼成「实例名::源短名」—— 那一拼写从未登记过, 于是
// `unknown class type: __dcc_template_table_int_n5::iterator`。真源是
// `gcc/hash-set.h:112,135` 的 `typename hash_table<Traits, Lazy>::iterator`
// (D299 之后 19 只 generator TU 的榜首)。
//
// 观察点 (与 g++ 逐字节):
//   direct=5        直接写 `table<int,5>::iterator` 取那个嵌套类, 它的成员值来自实参 N
//   alias=5         别名模板 `using it_t = typename table<T,5>::iterator` 走同一条链
//   two_instances=5 9  同一模板的两个实例各自的嵌套类是**不同**实体, 值互不串
//   assigned=5      体内短名 `iterator` 造出的对象, 能用外面写的限定名接住 (同一枚类)
//
// 刻意**不**覆盖 `t5.begin().get()`: 在右值临时量上调成员函数是另一条既有的洞
// (`address of complex expression`, 非模板类同样翻车 —— 实测 /tmp/d301/b4.cpp,
// 先于本站存在, 属 #14 那一族), 写进来只会把「拒绝」固化成期望。
#include <cstdio>
using std::printf;

template <typename T, int N>
struct table {
  class iterator {
   public:
    int v;
    int get() const { return v; }
  };
  iterator begin() { iterator i; i.v = N; return i; }
};

template <typename T, int N>
using it_t = typename table<T, N>::iterator;

int main() {
  table<int, 5>::iterator direct;
  direct.v = 5;
  it_t<int, 5> via_alias;
  via_alias.v = 5;

  static table<int, 5> t5;
  static table<int, 9> t9;
  table<int, 5>::iterator a = t5.begin();
  table<int, 9>::iterator b = t9.begin();

  printf("direct=%d alias=%d two_instances=%d %d assigned=%d\n",
         direct.get(), via_alias.v, a.v, b.v, a.get());
  return 0;
}
