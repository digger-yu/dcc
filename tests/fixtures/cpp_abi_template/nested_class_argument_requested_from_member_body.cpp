// D307 交叉夹具（g++ 逐值）—— 一枚类实例的**成员体**里请求到的另一枚类实例，如果它
// 的模板实参正是包围类自己的嵌套实体，它必须落在包围类**之后**。
//
// 语义根据有两条，缺一条这个落位就无从谈起：
//   [temp.inst]/8  隐式实例化一个类特化只实例化成员的**声明**；成员函数的**定义**要到
//                  被使用时才实例化 —— 所以体里的这次使用发生在全部顶层声明之后
//                  （dcc 里就是 D303 那条 drain 遍）。
//   [temp.local]/1 类模板里的嵌套类是**依赖实体**：`holder<Inner>` 里的 `Inner` 要到
//                  代入之后才成为 `box<int>::Inner` 这个真实类型 —— 而它由包围类发射
//                  时才登记，所以包围类必须先在场。
// 把 holder 排到 box<int> 之前，就是
// `invalid use of incomplete type '__dcc_template_box_int_Inner'`
// （修复前实测：`nested_arg` 这一臂连编译都过不去）。
//
// 三条臂各钉一个方向，任何一条被反向都会以不同方式失败：
//   nested_arg=5    请求来自**类实例的成员体** ⇒ 反向边（被请求者在包围类之后）
//   layout=10       请求来自**类体里的字段类型** ⇒ 布局使用点，正向边照旧
//                   （`mid<int>` 必须先在，`top<int>` 才算得出大小）
//   fn_body=42      请求来自**函数模板实例的体** ⇒ 那一遍是就地构建的，正向边照旧
//                   （D246 那条边不能被本站撤销）
//   twice=5/5       同一枚实例的第二次请求走 dedup 短路 —— 那条支路上也必须不记
//                   「落位上界」（cap），否则第二次请求会把它按回包围类之前
//
// 反护栏在 `native.rs` 的 `d307_*` 三枚单测里：它们直接断**终序**（`struct:` 标签的
// 先后），因为「编得过」分不清定义落在包围类之前还是之后。
template <typename T>
struct holder {
  T x;
  int get() const { return x.v + 1; }
};

template <typename T>
struct box {
  struct Inner {
    int v;
  };
  int f();
  T tag;
};

// 类外定义：体里以包围类自己的嵌套类为实参请求另一枚特化。
template <typename T>
int box<T>::f() {
  holder<Inner> h;
  h.x.v = 4;
  return h.get();
}

int use(box<int>& b) { return b.f(); }

// 臂 2：字段链（布局使用点，方向与臂 1 相反）。
template <typename T>
struct leaf {
  T v;
};
template <typename T>
struct mid {
  leaf<T> a;
  int n;
};
template <typename T>
struct top {
  mid<T> m;
};

// 臂 3：函数模板实例的体（方向也与臂 1 相反）。
template <typename T>
struct payload {
  T* self;
  int twice() const { return self->tag * 2; }
};
struct host {
  int tag;
};
template <typename T>
int drive(T* p) {
  payload<T> q;
  q.self = p;
  return q.twice();
}

#include <cstdio>
using std::printf;

int main() {
  box<int> b;
  b.tag = 0;
  printf("nested_arg=%d\n", use(b));

  top<int> t;
  t.m.a.v = 7;
  t.m.n = 3;
  printf("layout=%d\n", t.m.a.v + t.m.n);

  host h;
  h.tag = 21;
  printf("fn_body=%d\n", drive(&h));

  // 同一枚实例被第二个对象再次请求（dedup 那条支路），再加另一组实参的特化。
  box<int> c;
  c.tag = 1;
  int second = c.f();
  box<char> d;
  d.tag = 2;
  printf("twice=%d/%d\n", second, d.f());
  return 0;
}
