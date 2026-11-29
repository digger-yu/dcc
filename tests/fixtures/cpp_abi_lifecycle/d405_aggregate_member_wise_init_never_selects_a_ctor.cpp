// D405 [dcl.init.aggr]/1 + /7: 「成员需要构造」与「类自己有用户构造」是两问。
//
// `struct H { W w; int k; };` 里 `H` 没有用户构造、没有基类、没有虚函数、成员全 public，
// 按 [dcl.init.aggr]/1 它**仍是聚合** —— 于是 `H h = {5,6}` 的形状是「逐成员拷贝初始化」
// （[dcl.init.aggr]/7），而不是一条 `H::H(int, int)` 的构造函数调用。
//
// 修前 dcc 把这两问合成一问（判据是 `class_needs_construction(H)`，而它为真只因为**子对象**
// 需要构造），于是同一形在四种存储期上各坏一样：
//   * 块作用域 `H h = {5,6}`  ⇒ 报 `no matching function for call to 'H::H(int, int)'`；
//   * 命名作用域 `H nh = {5,6}` ⇒ 编得过而死在链接期 `undefined reference to 'W_ctor_complete'`
//     （合成的 `H_ctor_complete` 体内那格「成员默认构造」引用了一枚从未发射的构造名）；
//   * 命名作用域 `W gw = {7}`  ⇒ 同一条链的另一半：花括号子句表被整个丢掉，按默认构造发射；
//   * 临时量 `H{1,2}`          ⇒ 又是 `H_ctor_complete` 的链接期 undefined。
// 四处的判据是**同一条聚合性**，所以修点只有这一条判据本身：新增 `class_is_aggregate`，
// 槽表（省略分配与就地成员初始化）共用同一份 `aggregate_field_slots`，聚合在四种存储期
// 上都走 `place_aggregate_members`，而隐式默认构造在「子对象拿不出默认构造」时按
// [class.default.ctor]/2 定义为 deleted —— 一句都不发（g++ 亦然）。
#include <cstdio>

struct W {
  int v;
  W(int x) : v(x * 10) {}
};
struct H {
  W w;
  int k;
};

// 命名作用域：静态存储上的聚合按 [dcl.init.aggr]/7 逐成员构造。
H nh = {5, 6};          // 全省略：w 拿 5（W(int) ⇒ 50），k 拿 6
H nhe = { {7} };        // 显式加括号 + 尾部缺子句 ⇒ w.v=70，k 零初始化
W gw = { 3 };           // 非聚合那一半：一枚子句就是构造实参表 ⇒ 30

// 元素需要构造的数组：每个元素按自己的类型拷贝初始化（[dcl.init.aggr]/2）。
H narr[2] = { {1, 2}, {3, 4} };

int target = 4;

struct Outer {
  H h;
  int z;
};
struct P {
  int x;
  int y;
};
struct WithP {
  W w;
  P p;
};
union U {
  int i;
  char c;
};
struct WithU {
  W w;
  U u;
};
struct Mixed {
  W w;
  double d;
  int *p;
};

// 块作用域 static：构造发生在 guard 之下，两次调用只构造一次。
int block_static_twice() {
  static H s = {5, 6};
  s.k += 1;
  return s.w.v + s.k;
}

// 临时量（prvalue）上的聚合列表初始化：同一条逐成员轴，不发构造调用。
H make_temp() {
  return H{1, 2};
}

int main() {
  printf("ns %d %d / %d %d / %d\n", nh.w.v, nh.k, nhe.w.v, nhe.k, gw.v);
  printf("nsarr %d %d %d %d\n", narr[0].w.v, narr[0].k, narr[1].w.v, narr[1].k);

  // 块作用域（自动存储期）。
  H h = {5, 6};
  printf("auto %d %d\n", h.w.v, h.k);
  H he = { {9} };       // k 缺 ⇒ 零初始化
  printf("auto_tail %d %d\n", he.w.v, he.k);
  H arr[2] = {1, 2, 3, 4}; // 数组那一层省略：每格吃满自己的叶子数
  printf("autoarr %d %d %d %d\n", arr[0].w.v, arr[0].k, arr[1].w.v, arr[1].k);

  // 嵌套：聚合套聚合（`Outer` 的首格是 `H`，它自己也需要构造）。
  Outer o = {5, 6, 7};
  printf("nested %d %d %d\n", o.h.w.v, o.h.k, o.z);

  // 槽位是**纯数据聚合**时，成员初始化交回数据那一轴（逐叶子写 + 未覆盖补零）。
  WithP wp = {5, 6, 7};
  printf("data_slot %d %d %d\n", wp.w.v, wp.p.x, wp.p.y);

  // 槽位是**联合体**时只初始化首成员（[dcl.init.aggr]/1 给联合体的那条例外）。
  WithU wu = {5, 7};
  printf("union_slot %d %d\n", wu.w.v, wu.u.i);

  // 缺子句的**非整型**槽位：值初始化 = 标量零 / 指针空。
  Mixed m = {5};
  Mixed m2 = {5, 2.5, &target};
  printf("zero_tail %d %d %d / %d %d %d\n", m.w.v, (int)m.d, m.p != nullptr, m2.w.v, (int)m2.d,
         *m2.p);

  // 两次调用之间有序列，所以先把结果落进变量再打印（`printf` 的实参求值序是 unspecified，
  // 直接写两次调用会在两个编译器之间给出反序的读数 —— 那是夹具的错，不是后端的错）。
  int first = block_static_twice();
  int second = block_static_twice();
  printf("block_static %d %d\n", first, second);

  H fromtmp = make_temp();
  printf("temp %d %d\n", fromtmp.w.v, fromtmp.k);

  // 已构造好的聚合对象之间的拷贝仍是既有那条轴（本站不许把它换成逐成员构造）。
  H copy = nh;
  printf("copy %d %d\n", copy.w.v, copy.k);
  return 0;
}
