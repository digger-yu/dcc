// D429 交叉夹具（g++ 逐值）—— **拷贝/移动构造永远是候选表的一员**，包括类一句都没写时
// 隐式声明的那一枚 ([class.copy.ctor]/1 + [over.match.ctor]/1)。
//
// 修前 dcc 的候选表里根本没有它：合成只补默认构造那一支，于是「一枚本类实参」交进
// `resolve_ctor_symbol` 的**元数宽容回退**，选中的是任意一枚元数凑得上的别的构造。
// 实测三形各自静默错值（本夹具把这三形全部编进来）:
//   • `P q = p;` 拷贝初始化 —— 发 `ctor: None` + 一条被丢的实参，后端整对象搬字节 ⇒ 交 `7`
//     而用户拷贝构造写的是 `v + 100` (g++ `107`);
//   • `H(const N& o): n_(o) {}` —— 选中 `N(int)`，把一枚 `N` 对象当 `int` 交进构造 ⇒
//     那枚子对象一个字节都没写 (实测 `1160517096`、`-366821912`，每次读数不同);
//   • `T u(t)` / `Ag s_(make_ag())` —— 纯聚合**没有构造实体**，降级端按类名拼出
//     `Ag_ctor_complete` ⇒ 编得过而死在链接期 (一枚坏 `.o`)。
// 拷贝构造写成 `v + 100`、基类那一份写 `+ 1000`：任何「按字节搬源对象」或「压根没写」的
// 读数一眼可辨，这就是本夹具的牙。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   1 107        直接初始化 `P q1(p)` —— 修前唯一走对的一形
//   2 107        **拷贝初始化** `P q2 = p` ([dcl.init]/16)
//   3 107        成员初始化列表 `HP(const P& o): m(o)`
//   4 107        `new P(p)`
//   5 107        按值形参 `take_p(p)` ([over.match.funcs]/4)
//   6 207 107    拷贝初始化的产物再被拷一次（两次 +100，证每一次都真调了构造）
//   7 5 6        隐式拷贝构造逐成员搬: `T u(t)`（T 一句构造都没写）
//   8 5 6        同一形的拷贝初始化那一支 `T v = t`
//   9 3 4        纯聚合的 mem-init `Holder(): s_(make_ag())` —— 修前是坏 `.o`
//  10 7          `: n_(o)` 选中 `N` 的**隐式拷贝构造**，而不是 `N(int)`
//  11 1007 7     合成体的**基类子对象**也拷到了（[over.match.copy]/1 的派生→基那一支）
//  12 5 5 6      同一个类被问两次 ⇒ 只合成一枚实体、两次调用同值（重复定义会被
//                `fn_defined` 当场拒成 `redefinition`）
//  13 5 6 6 6 5 5  三条拷贝**串成一条链** (拷贝初始化 → 直接初始化 → 拷贝初始化) ——
//                变异 M3 (「创建一个对象要不要跑一条构造」那一问不再排除合成实体) 在
//                7/8/12 三格与全三条纯拷贝初始化上都全绿，只有这一串红：链里的直接初始化
//                那一格读的是上一次拷贝初始化对象的第二个字段 (`x2.b` 交 `0`)。形状实测在
//                `/tmp/d429/{x1,c15}.cpp` 上复现过两次，因此钉在夹具里而不是留最小式账。
//
// 刻意**不**放进本夹具的形状（各自是独立根因，绝不把别人的缺陷当本站的牙）:
//   • `B bb(d)` 里 `B` 是 `D : A, B` 的**非首**基类 —— 那条构造实参路上的指针偏移还没实现
//     (实测 g++ `2008` / dcc `7`，与修前同值)，归拷贝切片那一族;
//   • `A2 a = { t }`（聚合列表里一枚同类左值交进类成员）—— 这一形归 **D433** 站（已修:
//     [dcl.init.aggr]/3 单枚同型子句拆括号等价于整枚对象拷入，见
//     `d433_aggregate_init_single_element.cpp`），不再躺在本站;
//   • `H(int x): m(P(x))` 的拷贝省略 (prvalue 源那一次拷贝) —— 独立的一条轴;
//   • 聚合**整体赋值** `qs[0] = ps[0]` → [class.assign]，本站不动赋值那条圈。
#include <cstdio>
using std::printf;

struct P {
  int v;
  P (int x) : v (x) {}
  P (const P &o) : v (o.v + 100) {}
};
struct T {  // 一句构造都没写: 隐式拷贝构造是唯一的候选
  int a;
  int b;
};
struct N {  // 有构造、拿不出默认构造 —— 拷贝初始化根本不需要默认构造
  int v;
  N (int x) : v (x) {}
};
struct Ag {  // 纯聚合，且**没有**任何用户构造
  long a;
  long b;
};
Ag make_ag () { Ag r; r.a = 3; r.b = 4; return r; }

struct HP {  // 成员带用户拷贝构造
  P m;
  HP (const P &o) : m (o) {}
  int g () const { return m.v; }
};
struct H {  // 成员是一枚拿不出默认构造的类
  N n_;
  H (const N &o) : n_ (o) {}
  int g () const { return n_.v; }
};
struct Holder {
  Ag s_;
  Holder () : s_ (make_ag ()) {}
};
struct Base {
  int v;
  Base (int x) : v (x) {}
  Base (const Base &o) : v (o.v + 1000) {}
};
struct Derived : Base {  // 合成的拷贝构造要**同时**拷基类子对象与自己的成员
  int w;
  Derived (int x) : Base (x), w (x) {}
};

int take_p (P x) { return x.v; }

int main () {
  P p (7);
  P q1 (p);
  printf ("1 %d\n", q1.v);
  P q2 = p;
  printf ("2 %d\n", q2.v);
  HP hp (p);
  printf ("3 %d\n", hp.g ());
  P *heap = new P (p);
  printf ("4 %d\n", heap->v);
  delete heap;
  printf ("5 %d\n", take_p (p));
  printf ("6 %d %d\n", take_p (q2), q2.v);

  T t;
  t.a = 5;
  t.b = 6;
  T u (t);
  printf ("7 %d %d\n", u.a, u.b);
  T v = t;
  printf ("8 %d %d\n", v.a, v.b);

  Holder holder;
  printf ("9 %ld %ld\n", holder.s_.a, holder.s_.b);

  N n (7);
  H hn (n);
  printf ("10 %d\n", hn.g ());

  Derived d (7);
  Derived d2 (d);
  printf ("11 %d %d\n", d2.v, d2.w);
  printf ("12 %d %d %d\n", u.a, v.a, v.b);
  T x1 = t;
  T x2 (x1);
  T x3 = x2;
  printf ("13 %d %d %d %d %d %d\n", x1.a, x1.b, x2.b, x3.b, x2.a, x3.a);
  return 0;
}
