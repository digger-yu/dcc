// D199: 一条函数声明的**完整性画像**只由「声明 vs 定义」这一个判据决定
// ([dcl.fct]/6 + [temp.inst]/2), 收集端 (`src/cpp/native.rs::fn_needs`) 与 sema 端
// (`src/cpp/sema.rs::build_function` 的 `require_complete_type`) 必须用同一个位。
//
// g++ 15.3 实测的分界 (本夹具把「接受」的那一侧全部编进来, 于是它既是正向夹具也是
// 反向护栏 —— 任何一端单独收紧都会让这个文件在 dcc 或 g++ 一侧编不过):
//   `struct Fwd; void h (Fwd a);`            接受, 不实例化/不要求完整
//   `struct Fwd; Fwd g ();`                  接受
//   `struct Fwd; void h (Fwd a) {}`          错误: 'a' has incomplete type
//   `struct Fwd; Fwd g () { ... }`           错误: invalid use of incomplete type
//   `void h (Fwd *a);` / `Fwd *g ();`        永远接受 ([basic.types]/4)
// 模板侧同一个判据 (旧版把返回类型**无条件** Deferred, 于是「函数定义按值返回一个
// 特化」永远不进工作表, 就是 D184/D199 那一墙):
//   `template <int N> struct answer { ... };  answer<1> g () { return answer<1> (); }`
//   `template <typename T> struct W { int v; };  W<int> h () { return W<int>{7}; }`
// 这两条写法正是 `gcc/wide-int.h` 里成百条 `inline wide_int_ref get_range (...) { ... }`
// 的形状。
#include <cstdio>

// --- 纯声明: 按值形参与按值返回都**不**要求完整类型 -------------------------------
struct Fwd;
void take_by_value (Fwd);
Fwd make_by_value ();
Fwd *make_ptr ();
void take_ptr (Fwd *);

// --- 定义在这里: 类型此时才完整, 上面四条声明都不许提前实例化/要求完整 ------------
struct Fwd
{
  int x;
  Fwd () : x (0) {}
};

void take_by_value (Fwd a) { a.x = 1; }
Fwd make_by_value () { Fwd r; r.x = 2; return r; }
Fwd *make_ptr () { static Fwd s; s.x = 3; return &s; }
void take_ptr (Fwd *p) { p->x = 4; }

// --- 模板侧: 「函数定义按值返回一个类模板特化」必须实例化那个特化 ------------------
template <int N> struct answer {
  int v;
  answer () : v (N) {}
};
answer<1> g_answer () { return answer<1> (); }

template <typename T> struct W { int v; };
W<int> g_w () { return W<int>{7}; }

// 只有**定义**才要求按值形参完整; 同一类型的纯声明不要求 (两行必须都在)。
template <typename T> void use_value (T t);
template <typename T> void use_value (T t) { t.v += 1; }

int main ()
{
  Fwd v;
  take_by_value (v);                 // 形参是副本, v 不变
  Fwd w = make_by_value ();
  Fwd *p = make_ptr ();
  take_ptr (p);
  printf ("v=%d w=%d p=%d\n", v.x, w.x, p->x);

  answer<1> a = g_answer ();
  W<int> x = g_w ();
  use_value (x);                     // 走定义一侧: 要求 W<int> 完整
  printf ("answer=%d w=%d\n", a.v, x.v);
  return 0;
}
