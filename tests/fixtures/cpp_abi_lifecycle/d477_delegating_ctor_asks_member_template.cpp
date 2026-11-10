// D477 夹具（g++ 逐值）—— **委托构造**那一格（[class.base.init]/9：mem-initializer-id 就是
// 本类自己）从前是 native 那张「这条初始化落到哪个类」的表里**缺的第三半**：前两半
// （成员 `: s(x)` 与基类 `: B(x)`）各自在 `D413` 站接进过构造需求环，委托那一格整条没人问
// ⇒ 被委托的那枚**成员模板**构造永不适化 ⇒ sema 的候选表里没有它 ⇒
// `no matching function for call to '…::__ctor(int &)' while initializing delegating constructor`
// （语料 `gcc/poly-int.h:453-456` 那条委托链，`D475` 落地后 generator 的榜首 **13** 枚 TU）。
//
// 本站补的是那半张表，**不是**再写一条请求代码：委托那一格走的仍是 mem-init 已有的那一个
// `ensure_ctor_for_init` 位点 ⇒ 形状件里表 +1 而圈 +0（`d413b_ctor_request_has_one_judge_and_
// four_rings`），给委托另写一圈就当场红。
//
// 牙取在**委托选中了哪一枚构造**与**委托传过去的那个值有没有落地**，不是「编得过」：每格先把
// `which` 清 0，构造体各落一码；被委托的那一枚先跑、委托者体后跑，所以码只可能是「后写的那一
// 枚」，而 coeff 必须由被委托那一枚写进去 —— 两件事合起来才排掉「决议落空 ⇒ 发射端拿裸名撞上
// 零元构造 ⇒ 编译链接全过而值错」（`D457` 记的那条红线，本条正是它缺的那一格）。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 3 7        委托到一枚**成员模板**构造 —— 本条新轴（码 3 = 委托者体，值 7 由被委托那枚写）
//   B 4 7        委托到一枚**非模板**构造 —— 对照组，本站前后都该是 `4 7`
//   C 100 0      零元构造那一格仍可达，没被委托那一问抢走
//   D 7 0        变参那一枚委托 + **包转发**（语料那一形的牙）：外层 `packy (4)` 委托到
//                `packy (const tag &, 0, 4)`，码 7 只能来自后者
//   E 9 21       **非模板类**的委托构造（`D378`/`D457` 那一族，本站不许换掉它）
//   F 8 6        同族的直接初始化对照组（不经委托）
//   G 11 12      实例类里**基类**那一格仍按 `D413` 走 —— 新表行不许把基类那一半抢走
//
// 本站**不放**「实参是类 prvalue」那几形（`poly<1,int> b (tag (), 5)`）：那是另一条独立的轴
// （`D478`，实测与委托无关 —— 直接把一枚类 prvalue 交进成员模板构造就红），混进来只会盖住
// 本条的读数。

#include <cstdio>

static int which;

struct tag { int v; };
tag g_tag;

template<int N, typename C> struct poly {
  C coeff;
  poly () : coeff () { which = 100; }
  // 被委托的那一枚：单参成员模板构造
  template<typename C0> poly (const C0 &c0) : coeff (c0) { which = 1; }
  // 委托者：两个实参，委托到上面那一枚
  template<typename T> poly (int k, const T &x) : poly (x) { which = 3; (void) k; }
};

template<int N, typename C> struct plain {
  C coeff;
  plain (int x) : coeff (x) { which = 5; }
  plain (int a, int b) : plain (a) { which = 4; (void) b; }
};

template<int N, typename C> struct packy {
  C coeff;
  packy () : coeff (0) { which = 0; }
  template<typename C0, typename... Cs>
  packy (const tag &, const C0 &x, const Cs &...rest) : coeff (x) { which = 7; }
  template<typename... Cs>
  packy (const Cs &...xs) : packy (g_tag, 0, xs...) {}
};

struct Q {
  int v;
  Q (int x) : v (x) { which = 8; }
  Q () : Q (21) { which = 9; }
};

template<int N, typename C> struct base_of { C c; base_of (int x) : c (x) { which = 6; } };
template<int N, typename C> struct der : base_of<N, C> {
  der () : base_of<N, C> (12) { which = 11; }
};

int
main (void)
{
  which = 0;
  poly<1, int> a (3, 7);
  printf ("A %d %d\n", which, a.coeff);

  which = 0;
  plain<1, int> b (7, 8);
  printf ("B %d %d\n", which, b.coeff);

  which = 0;
  poly<1, int> c;
  printf ("C %d %d\n", which, c.coeff);

  which = 0;
  packy<1, int> d (4);
  printf ("D %d %d\n", which, d.coeff);

  which = 0;
  Q e;
  printf ("E %d %d\n", which, e.v);

  which = 0;
  Q f (6);
  printf ("F %d %d\n", which, f.v);

  which = 0;
  der<1, int> g;
  printf ("G %d %d\n", which, g.c);

  return 0;
}
