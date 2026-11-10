// D408 [dcl.init]/8: 值初始化 = **先零初始化，再默认构造**，一条真源。
//
// mem-initializer 的**空实参表**形（`h()` 与 `h{}` 是同一问）在修前被当成一条构造调用
// 发进 `CtorInitMember`，于是同一问坏成两样：
//   * 纯数据成员（`Plain q; : q() {}`）引用一枚从未发射的 `Plain_ctor_complete` ——
//     隐式默认构造只在 `class_needs_construction` 为真时合成，所以这一形编得过而死在
//     链接期（坏 `.o`）；数组那一形 `Arr a; : a() {}`、基类那一形 `D3 : B2() {}` 同根。
//   * 需要构造的聚合成员（`H2 h; : h() {}`）整个丢掉零初始化半边，`k` 读出栈垃圾
//     （实测 `A 3 32765`，g++ `A 3 0` —— 静默错值）。
// 直基类那一圈还多一条：既无显式初始化又不需要构造的基类子对象根本没有构造可发（虚基
// 那一圈早就有这条门，直基这一圈没有），于是 `B2_ctor_base` 同样从未定义。
//
// 判据是**双向**的：值必须与 g++ 逐字节相同（下面每一格都先 poison 栈，让「没清零」露成
// 0x5a5a5a5a 而不是侥幸的 0），而「拿不到可用默认构造」那一形必须硬错 —— 后者由
// `cpp_value_init_is_one_question_at_every_delivery_site` 逐形与 g++ 对照判决。
#include <cstdio>

// 把随后要用到的栈区间涂满 0x5a：值初始化漏清零时读数会露出来，而不是侥幸等于 0。
__attribute__((noinline)) static void poison() {
  volatile char buf[512];
  for (int i = 0; i < 512; i++) buf[i] = (char)0x5a;
}

struct W2 {
  int v;
  W2() : v(3) {}
};                       // 用户提供的默认构造
struct H2 {
  W2 w;
  int k;
};                       // 聚合而需要构造：零初始化半边 + 构造半边
struct HH {
  H2 inner;
  int z;
};                      // 聚合套聚合，值初始化必须递归
struct Plain {
  int a;
  double b;
  char* p;
};                      // 纯数据聚合：值初始化只有零那半边
struct Arr {
  int d[3];
};
union U {
  int i;
  char ch;
};
struct WithU {
  U u;
  int k;
};
struct Mix {
  W2 w;
  double d;
  int* p;
};                      // 构造槽与数据槽混排

struct B2 {
  int x;
};                      // 纯数据基类
struct D3 : B2 {
  int y;
  D3() : B2(), y(7) {}
};                      // 基类的值初始化形
struct D2 : B2 {
  int y;
  D2() : y(7) {}
};                      // 基类连隐式初始化都不需要发（修前引用 B2_ctor_base）
struct Z4 {
  H2 h;
  Z4() : h() {}
};
struct Z5 {
  Plain q;
  Z5() : q() {}
};
struct Z6 {
  Arr a;
  Z6() : a() {}
};
struct Z7 {
  HH hh;
  Z7() : hh() {}
};
struct Z8 {
  WithU u;
  Z8() : u() {}
};
struct Z9 {
  Mix m;
  Z9() : m() {}
};
struct Z10 {
  H2 h;
  Z10() : h{} {}
};                      // 空花括号与空括号同一问

int target = 4;

// 命名作用域：静态存储本就被零初始化，这一格钉的是「值初始化不会把构造半边丢掉」。
Z4 gz;

int main() {
  poison();
  Z4 a;
  printf("A %d %d\n", a.h.w.v, a.h.k);
  poison();
  Z5 b;
  printf("B %d %d %d\n", b.q.a, b.q.b != 0.0, b.q.p != nullptr);
  poison();
  Z6 c;
  printf("C %d %d %d\n", c.a.d[0], c.a.d[1], c.a.d[2]);
  poison();
  Z7 d;
  printf("D %d %d %d\n", d.hh.inner.w.v, d.hh.inner.k, d.hh.z);
  poison();
  Z8 e;
  printf("E %d %d\n", e.u.u.i, e.u.k);
  poison();
  Z9 f;
  printf("F %d %d %d\n", f.m.w.v, f.m.d != 0.0, f.m.p != nullptr);
  poison();
  Z10 g;
  printf("G %d %d\n", g.h.w.v, g.h.k);
  poison();
  D3 h;
  printf("H %d %d\n", h.x, h.y);
  printf("I %d\n", gz.h.k);
  poison();
  Plain pq{};
  printf("J %d %d %d\n", pq.a, pq.b != 0.0, pq.p != nullptr);
  Plain* np = new Plain();
  H2* nh = new H2();
  printf("K %d %d %d / %d %d\n", np->a, np->b != 0.0, np->p != nullptr, nh->w.v, nh->k);
  poison();
  D2 il;
  printf("L %d\n", il.y);
  return 0;
}
