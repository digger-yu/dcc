// D470 交叉夹具（g++ 逐值）—— 初始化式自己是一枚**函数式类型转换** `U(a)`，而声明
// 目标是**另一枚类** `T` 时，那一次初始化问的是「以那枚 U 造 T」([dcl.init]/3 +
// [dcl.init]/16 + [expr.type.conv]/1)，**两条**构造需求都要成立：
//   (a) 以 `a` 造 `U`；
//   (b) 以那枚 `U` 的 prvalue 造 `T`。
//
// 修前 `ctor_request_of` 的 `Call` 支把声明目标**换成** callee 的类型，于是只问 (a)、
// 从不问 (b)：`T` 那张候选表里因此没有能收下 `U` 的一枚（连成员模板构造的特化都不物化），
// 使用点只能硬拒 `conversion from '…' to non-scalar type '…'` —— 实测语料
// `gcc/rtl.h:2388-2398` 的 `wi::to_poly_wide`（返回 `poly_int<1, generic_wide_int<…>>`
// 而返回式写作 `rtx_mode_t (x, mode)`）在 generator 榜首挡下 **18** 枚 TU。
//
// 牙取在**选中了哪一枚构造**上，不是「编得过」：每格先把 `which` 清 0，构造体各自落码
// （默认=1 / `poly<N,Ca>`=2 / 单参模板那枚=3 / 隐式拷贝构造不改码 ⇒ 留在 0），而 3 那一枚
// 还要把实参真的换算成系数 (`: coeff (c0)` ⇒ `v = a*10+b`) —— 只测「编得过」会把
// 「多问了一条需求但选错了构造」和「压根没问」混成同一种读数。
//
// 另一半牙在**推导**上（同站照出并一并修）：`collect_bindings` 原先只看「两边都是模板
// 特化」就逐位 zip，于是 `template<typename Ca> poly (const poly<N, Ca> &)` 与一枚
// **别的模板** `pr<int, int>` 配成了对、把 `Ca` 绑成了它的第二个实参（语料上的实测读数
// `ctorinst …::ctor args=[Class("machine_mode")]`）—— 静默物化一枚错构造。收紧成
// [temp.deduct.call]/1 的「A 必须是同一枚模板的特化」之后那一枚候选才不再收下 `pr`，
// 单参模板那枚才问得到；A/B/C/D/E/F/H 每一格的 `3` 是这两半合起来的读数。
//
// 同一族形状里照出的**三条别的缺陷，本站不混修**（各自的最小件与 g++ 真值记在台账）：
//   * 语料那一形的构造是**变参**的 (`template<typename... Cs> poly_int (const Cs &...)`)，
//     其**体**里 `coeffs { C (cs)... }`（mem-initializer 里的包展开）报
//     `undeclared identifier: C` —— 与本夹具同形的单参版编得过，故本夹具写单参版；
//   * 类的**数组类型成员**（元素需要构造）在默认初始化那一圈不逐元素构造：
//     `struct H { C a[2]; H (int x) { a[1].v = x; } };` 的 `a[0].v` 是栈垃圾（g++ `11`）；
//   * **赋值**右侧需要一次用户定义转换时一个字节都不写/按源对象头几字节搬：
//     `G g; g = G (p);` 交 `0`、`G g; g = p;` 交 `2`（g++ 两形都 `23`）。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 3 23       `return rtx_mode_t (x, y);` 交进返回类型 poly1 —— 语料那一形
//   B 3 45       块作用域拷贝初始化 `poly1 b = pr_t (4, 5)`
//   C 3 67       直接初始化 `poly1 c (pr_t (6, 7))` ([dcl.init]/3 同一问)
//   D 3 89       mem-initializer `H(): m (pr_t (8, 9))`
//   E 3 111      按值形参 `take (pr_t (10, 11))`
//   F 3 133      `new poly1 (pr_t (12, 13))`
//   G 0 14       **对照组** `poly1 g2 = src;`（src 先由 `pr_t (1, 4)` 造好）—— 同类那一枚
//                是**隐式拷贝构造**（码留在 0）：同一枚类的两条需求必须并成一条，不许多问、
//                也不许多跑一枚用户构造
//   H 3 177      callee 写作 typedef 名 `rtx_mode_t (16, 17)`（别名折开之后才判同类）
//   I 1 0        默认构造那一格仍可达（`poly1 df;` → 码 1），没被本条轴抢走
//   J 2 42       **同族另一枚特化** `poly<1, gw2<storage> >` 交进 `poly1` —— 走的是
//                `template<typename Ca> poly (const poly<N, Ca> &)`（码 2，单参模板那一枚
//                在偏序下输了）。这一格是推导收紧的反证件：同一枚模板的特化仍必须推得出
//                `Ca`，收紧不能把合法那条轴一起挡掉
//
// 命名作用域那一格本站**不放**，两条都在别处已登记、混进来只会盖住本站读数：
// `poly1 gq = poly1 (pr_t (14, 15));` 撞「静态初始化器不可表示 ⇒ 响亮拒绝」那条出口，
// `poly1 gq (pr_t (14, 15));` 撞 `D132`（带实参的构造声明被当类型名解析，实测
// `unsupported opaque declaration: gcopy (pr (14, 15))`）。
#include <cstdio>

template <typename T1, typename T2>
struct pr {
  T1 a;
  T2 b;
  pr (T1 x, T2 y) : a (x), b (y) {}
};

typedef pr<int, int> pr_t;

struct storage {
  int v;
  storage () : v (0) {}
  storage (const pr_t &p) : v (p.a * 10 + p.b) {}
};

template <typename T>
struct gw {
  T s;
  gw () : s () {}
  gw (const T &o) : s (o) {}
  template <typename U>
  gw (const U &u) : s (u) {}
};

static int which;

template <int N, typename C>
struct poly {
  C coeff;
  poly () : coeff () { which = 1; }
  template <typename Ca>
  poly (const poly<N, Ca> &o) : coeff () {
    which = 2;
    coeff.s.v = o.coeff.s.v;
  }
  template <typename C0>
  poly (const C0 &c0) : coeff (c0) { which = 3; }
};
template <typename T>
struct gw2 {
  T s;
  gw2 () : s () {}
};

typedef poly<1, gw<storage> > poly1;
typedef poly<1, gw2<storage> > poly_other_coeff;
typedef pr_t rtx_mode_t;

poly1
A (int x, int y)
{
  return rtx_mode_t (x, y);
}

struct H {
  poly1 m;
  H () : m (pr_t (8, 9)) {}
};

static void
take (poly1 p)
{
  printf ("E %d %d\n", which, p.coeff.s.v);
}

int
main ()
{
  which = 0;
  poly1 a = A (2, 3);
  printf ("A %d %d\n", which, a.coeff.s.v);

  which = 0;
  poly1 b = pr_t (4, 5);
  printf ("B %d %d\n", which, b.coeff.s.v);

  which = 0;
  poly1 c (pr_t (6, 7));
  printf ("C %d %d\n", which, c.coeff.s.v);

  which = 0;
  H h;
  printf ("D %d %d\n", which, h.m.coeff.s.v);

  which = 0;
  take (pr_t (10, 11));

  which = 0;
  poly1 *f = new poly1 (pr_t (12, 13));
  printf ("F %d %d\n", which, f->coeff.s.v);
  delete f;

  poly1 src = pr_t (1, 4);
  which = 0;
  poly1 g2 = src;
  printf ("G %d %d\n", which, g2.coeff.s.v);

  which = 0;
  poly1 i = rtx_mode_t (16, 17);
  printf ("H %d %d\n", which, i.coeff.s.v);

  which = 0;
  poly1 df;
  printf ("I %d %d\n", which, df.coeff.s.v);

  poly_other_coeff wide;
  wide.coeff.s.v = 42;
  which = 0;
  poly1 k = wide;
  printf ("J %d %d\n", which, k.coeff.s.v);
  return 0;
}
