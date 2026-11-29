// 缺陷 (D16: 模板内**依赖边界数组** `T items[N]`):
//
// 一个数据成员的类型是「元素 = 类型形参、边界 = 非类型形参」的数组。
// [temp.dep.constexpr]: 形参在模板定义处没有定长值, parser 无从折叠。
// 早前 native parser 把折不出常量的维度**整条丢弃** (声明符退化成标量 `T`),
// 于是实例化 `vec<int, 8>` 后 `v.items[0] = 5;` 在 sema 报
// `subscripted value is not an array or pointer` —— 成员根本不是数组类型。
// GCC libcpp `include/rich-location.h` 的
// `template<...> class semi_embedded_vec { T m_embedded[NUM_EMBEDDED]; ... }`
// 正是这一形状 (16 个 TU 里 12 个卡在这里)。
//
// 修法: parser 在维度是**当前模板的非类型形参名**时, 用新变体
// `MangleType::ArrayDyn(元素, 形参名)` **留住数组性与形参名**; 实例化时
// `substitute_type` 把形参名代成已折好的 `NonType(v)` 实参, 折回定长 `Array(_, v)`。
// 只有在未实例化的模板定义体里才会残留 `ArrayDyn` (按不完整数组处理)。
// 维度标识符**不是**形参时 (如同名类内 static const 作边界) 保持旧的丢弃行为,
// 不会退化成无法解析的 `ArrayDyn` 而崩溃。
#include <cstdio>

// 元素与边界都由形参决定的数组成员, 且成员函数体内也下标它。
template <typename T, int N>
struct vec {
  T items[N];
  int first() const { return items[0]; }
  int last() const { return items[N - 1]; }
};

// 二维: `T cells[N][2]` —— 外层依赖形参、内层定长。
template <typename T, int N>
struct grid2 {
  T cells[N][2];
  int at(int i, int j) const { return cells[i][j]; }
};

int main() {
  // (1) vec<int,8>: 跨边界写读 + 成员函数下标。
  vec<int, 8> v;
  v.items[0] = 5;
  v.items[3] = 77;
  v.items[7] = 999;
  printf("v.first=%d v[3]=%d v.last=%d direct=%d\n",
         v.first(), v.items[3], v.last(), v.items[7]);

  // (2) 同模板不同边界/元素实例共存: vec<char,4> 布局彼此独立。
  vec<char, 4> c;
  c.items[0] = 65;
  c.items[3] = 66;
  printf("c.first=%d c.last=%d\n", c.first(), c.last());

  // (3) 另一 int 实例, 验证不同 N 的独立布局。
  vec<int, 2> s;
  s.items[0] = 111;
  s.items[1] = 222;
  printf("s.first=%d s.last=%d\n", s.first(), s.last());

  // (4) 二维: 外层依赖边界 + 内层定长。
  grid2<int, 3> g;
  g.cells[0][0] = 1;
  g.cells[2][1] = 6;
  printf("g.at00=%d g.at21=%d\n", g.at(0, 0), g.at(2, 1));

  return 0;
}
