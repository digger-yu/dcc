// D674: `decltype ( expression )` 的操作数是一枚 *expression*（[dcl.type.decltype]/1），
// [expr.comma] 的逗号式**算在内**；折出来的类型按 [expr.decltype]/4 由**末操作数的值类别**答。
//
// 修前实测（g++ 全收、dcc `rc=1`，首错 `unsupported opaque declaration:  (ca, cb) gvar`，
// 原文从那个逗号组之后起算 —— 见 `.work_tmp/st_d674/b/c1.sh` 的 r1-r4 四行，就是这四形的
// 原样书写）：
//   `decltype (ca, cb) gvar = cb;`               变量位
//   `using TC = decltype (ca, cb); TC cvfn (void) { return cb; }`   别名 + 返回
//   `void pdfn (decltype (ca, cb) x);`           形参位
//   `decltype (cf (), cb) gq (void) { return cb; }`                 调用 + 逗号
// 红在**操作数那一臂**按 assignment-expression 进入：整条声明没人接，落回顶层容错降级。
//
// 值类别是本站的另一半，它的读数不是推出来的，是 g++ 两把尺量出来的
// （`.work_tmp/st_d674/b/c2.sh`，判据 = 两侧 exe 的退出码逐行同）：
//   末操作数是左值 ⇒ `int&`（`v = 7` 之后**原变量**跟着变 7）；
//   末操作数是纯右值 ⇒ `int`（`decltype (cb, cb + 1)` 那一格写 7 之后 `cb` 纹丝不动）；
//   末操作数自己声明成引用 ⇒ 仍 `int&`，不套第二层（[expr]/1「引用表达式的类型就是
//   其所指类型」）；三段组取**最后一段**，不是第一段、也不是「最后一个 token」。
// 本站**不**碰的两问（各自另立，见台账）：`decltype ((cb))` 的括号（C++ AST 里括号不留痕，
// 与 `decltype (cb)` 长成同一个操作数）、`sizeof` 落到引用类型上答 8。
//
// 真值（`-std=c++14` 与 `-std=c++17` 逐字同，g++ 与 dcc 两侧同）：
// (gv 7) (cvfn 4) (pdfn 9) (gq 1) (callref 6) (three 3 3) (three2 8) (again 5 5)
// (lval 7 7) (prval 7 7) (pr 8)

#include <cstdio>

int ca;
int cb = 2;
int cf () { return 5; }
int &rf () { return cb; }
int &rr = cb;

// 1) 变量位（登记那一形）：`decltype (ca, cb)` 是 `int&`，`gv` 就是 `cb` 的别名
decltype (ca, cb) gv = cb;

// 2) 别名 + 函数返回：返回类型是引用 ⇒ 调用点是左值，写进去改的是 `cb`
using TC = decltype (ca, cb);
TC cvfn (void) { return cb; }

// 3) 形参位：引用形参 ⇒ 被调方写 `x` 就是写实参本体
void pdfn (decltype (ca, cb) x) { x = 9; }

// 4) 调用 + 逗号：前一段 `cf ()` 是纯右值也照样要收下，末段是左值 ⇒ `int&`
decltype (cf (), cb) gq (void) { return cb; }

// 5) 末操作数是纯右值 ⇒ `int`（见逗号就加引用会在这格留下静默错）
decltype (cb, cb + 1) pr (void) { return cb + 1; }

// 6) 三段组取最后一段 ⇒ `int&` 绑 `c3`
int c1, c2, c3;
decltype (c1, c2, c3) three = c3;

// 7) 末操作数自己声明成引用 ⇒ 仍是 `int&`（不套第二层引用）
decltype (ca, rr) again = cb;

// 8) 末操作数是「返回左值引用的调用」⇒ `int&`
decltype (ca, rf ()) callref (void) { return cb; }

int main (void) {
  gv = 7;
  printf ("(gv %d)\n", cb);
  cvfn () = 4;
  printf ("(cvfn %d)\n", cb);
  pdfn (cb);
  printf ("(pdfn %d)\n", cb);
  gq () = 1;
  printf ("(gq %d)\n", cb);
  callref () = 6;
  printf ("(callref %d)\n", cb);
  three = 3;
  printf ("(three %d %d)\n", three, c3);
  c3 = 8;
  printf ("(three2 %d)\n", three);
  again = 5;
  printf ("(again %d %d)\n", rr, cb);
  // 这一对是**值类别那一半**的正面读法：同一个形状，末操作数一个是左值、一个是纯右值，
  // 「见逗号就加引用」与「一律折成 int」两档错法各打其中一半。
  {
    decltype (ca, cb) rv = cb;
    rv = 7;
    printf ("(lval %d %d)\n", rv, cb);
  }
  {
    decltype (cb, cb + 1) pv = 1;
    pv = 7;
    printf ("(prval %d %d)\n", pv, cb);
  }
  int p = pr ();
  printf ("(pr %d)\n", p);
  return 0;
}
