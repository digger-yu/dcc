// 缺陷 (D480，逐形与 g++ 15.3 对照数值)：委托 mem-init 里那枚写成
// `typename X<…>::type ()` 的 tag 实参，在**登记侧**折不出类型 ⇒ 整条构造需求被
// `why=arg_type_unknown` 一句静默丢掉，被委托的那一枚构造从来没有实体
// （`gcc/poly-int.h:455` 那一族，generator 榜首 13 枚 TU 的共同首错
//  `no matching function … while initializing delegating constructor`）。
//
// 两处落点，都只**问已有的判据**，不新建第二份算路：
//   (a) `callee_written_type` 对 `TplStaticAccess { member: "type" }` 那一形交回 `None`
//       —— 展开只接 D209/D212 那一份真源 `called_type_member_name`（归一 template-id →
//       `resolve_type_chain` → 目标自身是模板再折一层），所以 `sizeof... (Cs) >= N` 这种
//       依赖子式走的是代入 + 求值的既有通道，不在这里另拼类名；
//   (b) `infer_call_arg_ty` 的 `Call` 支只把 callee 当**函数**查 `fn_rets`，从来不问
//       「callee 写的是一枚类型」那一句 ⇒ `P (full (), cs...)` 里那枚 tag 整条丢掉。
//       顺序是必须的：先问函数表、落空才问类型那一侧，反过来会把「不在那三张函数表里的
//       普通函数」误判成类型。
//
// 牙在**选中了哪一枚候选**与**链有没有基例**上（`D480` 与 `D495` 在同一格分岔）：
// catch-all `P (const Cs &…)` 的包能接住任何东西，它对 `[full, int]` 也「推导成功」，
// 而它的体**又把 tag 加回实参表** —— 选中它，委托链每轮变长、不动点没有基例（实测一枚宿主
// 独占 1152 条 `ctorinst`、实参表长到 7600+，60 s 不收敛）。本件把「同一枚 tag、
// 两条候选都摆着」这一形钉成逐形与 g++ 同值，`N=1 / N=3` 两格分别落在 `full` 与 `hungry`
// 那一枚上 —— 只测「编得过」会把「折错了别名」与「压根没折」混成同一种读数。
//
// 未闭合的两格按实测另立（不混进本件）：`sizeof... (Cs)` 写在委托 mem-init 的**实参位**时
// 本站整条拒（g++ 收）—— 断点在包展开那一圈，见 `D498`；tag 写成**成员别名模板**
// (`…::template init_cast<Cs>::type`) 那一形仍响 `undeclared tpl static access`，
// 是语料那 13 枚 TU 在本站之后的新榜首，见 `D499`。
#include <cstdio>

static int which;

struct hungry { int v; };
struct full { int v; };

template<bool> struct fullness;
template<> struct fullness<false> { using type = hungry; };
template<> struct fullness<true> { using type = full; };

template<int N, typename C> struct P {
  C c;
  P () : c (0) { which = 0; }
  template<typename C0, typename... Cs>
  P (full, const C0 &x, const Cs &...r) : c (x) { which = 4; }
  template<typename C0, typename... Cs>
  P (hungry, const C0 &x, const Cs &...r) : c (x) { which = 5; }
  // 语料那一形：tag 由 `sizeof... (Cs) >= N` 选出来的偏特化成员别名写成。
  template<typename... Cs>
  P (const Cs &...xs) : P (typename fullness<sizeof... (Cs) >= N>::type (), 0, xs...) {}
};

// 对照组一：tag 直写，不经成员别名（本站不许换掉这一形）。
template<typename C> struct Q {
  C c;
  template<typename C0, typename... Cs>
  Q (full, const C0 &x, const Cs &...r) : c (x) { which = 6; }
  template<typename C0, typename... Cs>
  Q (hungry, const C0 &x, const Cs &...r) : c (x) { which = 7; }
};

// 对照组二：tag 写成常量布尔的别名（依赖子式换成一枚已知的 `false`/`true`）。
template<typename C> struct R {
  C c;
  template<typename C0, typename... Cs>
  R (full, const C0 &x, const Cs &...r) : c (x) { which = 8; }
  template<typename C0, typename... Cs>
  R (hungry, const C0 &x, const Cs &...r) : c (x) { which = 9; }
  template<typename... Cs>
  R (const Cs &...xs) : R (typename fullness<false>::type (), 0, xs...) {}
};

int main (void) {
  which = 0; P<1, int> a (7); printf ("A %d %d\n", which, a.c);
  which = 0; P<3, int> b (3); printf ("B %d %d\n", which, b.c);
  which = 0; P<2, int> c (5); printf ("C %d %d\n", which, c.c);
  which = 0; P<1, int> d; printf ("D %d %d\n", which, d.c);
  which = 0; Q<int> e (full (), 11); printf ("E %d %d\n", which, e.c);
  which = 0; Q<int> f (hungry (), 12); printf ("F %d %d\n", which, f.c);
  which = 0; R<int> g (13); printf ("G %d %d\n", which, g.c);
  return 0;
}
