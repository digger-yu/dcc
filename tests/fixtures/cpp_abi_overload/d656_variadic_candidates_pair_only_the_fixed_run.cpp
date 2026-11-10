// D656: 两枚**同元数的变参**重载并存时，候选必须按固定段分级，绑到类型收得下的那一枚
//
// 判据：[over.match.funcs]/4 —— 变参函数的转换序列定义在**固定形参**上；[expr.call]/6 ——
// `...` 只要求把余下实参按默认 Promotion 可移植地传递，它不接收任何 typed 实参。
// [dcl.fct.default]/2 另禁 `...` 前那一枚带默认实参，所以变参的可接受区间是
// `[固定段枚数, ∞)`，而下界就是固定段枚数本身。
//
// 修前的读数（`/tmp/fx656/p1.cpp`，两档同判）：
//   g++: RB 7            // 选中 `g(RB *, const char *, ...)`
//   dcc: cannot convert 'RB *' to 'unsigned long' in call argument (使用点: h)
// 两座各自都站得住的错处叠在一起：其一 `fn_arity_window` 对变参交回 `None`（当「无从判断」），
// 于是 `arity_acceptable` 退回「元数正好相等」—— 3 枚形参 vs 2 枚实参，**两枚候选一起被判
// 不收**；其二 `rank_candidate_params` 因为同样的长度不齐直接判 `Inexact`，于是 `RB *` 那一支
// 的派生→基类上转型（`PtrUpcast` 档）永远够不到档位阶梯。两枚候选同时掉出档位与元数，
// 最后由「同元数取第一枚」的宽容回退按**声明序**抢位 —— 真实源头是 libcpp
// `cpplib.h:1450-1455` 那两枚 `cpp_error_at` 重载，`charset.cc` / `directives.cc` 两枚 TU
// 因此首错 `cannot convert '...rich_location *' to 'unsigned long'`。
//
// 交付分三处，各答一问：元数窗口 (`ArityWindow { min, slots, variadic }`) 把「收不收」与
// 「还要补几格」拆成两份料 —— 无限上界**不许**写成 `slots = usize::MAX`，否则
// `pad_default_args` 会拿它当循环上界，实测把「选错候选」整族变成
// `too few arguments to function 'g' (2 of 18446744073709551615)`；分级只配前「固定段」那一截。
//
// 每对重载的**声明序都故意把收不下的那一支放在前面**：任何「按第一个候选」的实现当场给错
// tag；而同一对里 `location_t` 实参那一格必须落到**第一支** —— 两格合起来才说得出「按可行性
// 分级」而不是「按声明序倒着取」。
//
// 契约里**不收**两形：其一「实参少于固定段」（两端都拒绝，读不出谁选中谁）；其二在没写
// 变参的调用里 `va_arg` 取余下实参（未定义行为，实测两端各交一份垃圾：
// `(rb 7 1998202424)` 对 `(rb 7 196009512)` —— 本站第一版就栽在这一格上）。

#include <cstdarg>
#include <cstdio>

struct RB {
  int v;
};
struct ER : RB {};
typedef unsigned long location_t;

// 形 A：固定段两枚、调用也只写两枚 —— libcpp 首错那一形（`given == 固定段`）。
// 函数体不碰 `va_arg`：这一形没有余下的实参可读。
void q(location_t, const char*, ...);
void q(RB*, const char*, ...);
void q(location_t l, const char* f, ...) {
  (void)f;
  printf("(qlong %lu)\n", l);
}
void q(RB* p, const char* f, ...) {
  (void)f;
  printf("(qrb %d)\n", p->v);
}

// 形 B：固定段两枚、调用写三枚 —— `given > 固定段` 那一形，分级只配前两格。
void g(location_t, const char*, ...);
void g(RB*, const char*, ...);
void g(location_t l, const char* f, ...) {
  va_list ap;
  va_start(ap, f);
  int extra = va_arg(ap, int);
  va_end(ap);
  printf("(glong %lu %d)\n", l, extra);
}
void g(RB* p, const char* f, ...) {
  va_list ap;
  va_start(ap, f);
  int extra = va_arg(ap, int);
  va_end(ap);
  printf("(grb %d %d)\n", p->v, extra);
}

// 形 C：定长同族对照 —— 分级那一条只在变参这一臂补过，定长一臂是既成行为。
void k(location_t, int);
void k(RB*, int);
void k(location_t l, int i) {
  printf("(klong %lu %d)\n", l, i);
}
void k(RB* p, int i) {
  printf("(krb %d %d)\n", p->v, i);
}

// 形 D：**固定段为空**的变参函数（`f (...)`，一枚 typed 形参都没有）。
// [over.ics.ellipsis]/1 说整条调用的隐式转换序列就是 Ellipsis 序列，而
// [over.ics.rank]/3.2.5 把它排在任何标准转换序列之后 —— 于是它与 `f(int)` 对同一个 `int`
// 实参**不是平局**：非变参那一支赢 ([over.match.best]/2.4 同向)。这一形是本站把变参
// 接进档位阶梯之后**自己照出来的**：修后第一版让分级循环 `0..n` 空转、`worst` 保持初值
// `Exact`，于是两枚同为 `Exact`、声明序决定 —— 实测 `int f(...); int f(int);` 调 `f(g)`
// 交 `0` 而 g++ 交 `1`（两端都编得过 ⇒ 静默错值，且是本站引入的）。两枚反向声明都收进契约，
// 再加一枚「只有变参那支收得下」的形，钉住「降级不许把它判成不可行」。
int f_fixed_first(int) {
  return 1;
}
int f_fixed_first(...) {
  return 0;
}
int f_var_first(...) {
  return 0;
}
int f_var_first(int) {
  return 1;
}

void use_derived(ER* p) {
  q(p, "x");      // 收得下的那一支在**后面**：取第一枚的实现给 qlong
  q(1UL, "x");    // 同一对里 `location_t` 实参必须落回第一支
  g(p, "x", 6);   // 实参超出固定段
  g(1UL, "x", 5);
  k(p, 1);        // 定长对照
  printf("(e1 %d)\n", f_fixed_first(2));  // 非变参那支在前
  printf("(e2 %d)\n", f_var_first(2));     // 变参那支在前：同一问，声明序反过来
  printf("(e3 %d)\n", f_var_first(2, 9));  // 只有变参那支收得下：不许把它判废
}

int main() {
  ER e;
  e.v = 7;
  use_derived(&e);
  return 0;
}
