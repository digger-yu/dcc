// D661: `const` 写在 `decltype (...)` **之前** —— 类型位置的那一枚说明符。
//
// 判据：[dcl.type.cv]/1（`const`/`volatile` 是 decl-specifier-seq 的说明符，可以写在任何
// 类型说明符之前）+ [dcl.type.decltype]/1（`decltype (expr)` 整体是一枚类型说明符）。
//
// 修前的根：`parse_mangle_type_depth` 里 `decltype` 那一臂排在 `const` 的消费圈**之前**，
// 于是 `[cv] decltype (expr)` 走不进那一臂；而 `volatile` 排在臂**之后**的那圈里早就被吃掉
// （`void fv (volatile decltype (C::v) p);` 实测修前就收）。同一问的两半各有住处，
// `const` 那一半整条落空 —— 七形实测 g++ 收 / dcc 拒，症状是
// `unsupported opaque declaration: … const decltype (C::v) …` 与
// `unparsable class member declaration in class 'D': ); }`。
//
// 交付两格，都不新增判据：
//   ① `const` 挪进 `decltype` 臂**之前**那圈（与 `volatile` 同一处、同一个 `lead_cv`）；
//   ② `decltype (expr)` 那一臂的「剩余声明符层 + 顶层 cv 交付」交回唯一一座
//      `finish_type_layers`。它此前自带一份简化版：只认 `*`、不认 `&`、顶层 cv 写死
//      `CvBits::NONE` —— 那份简化就是②的静默面：`const` 收下而丢掉。
//      `void fpa (const decltype (C::v) p) { p = 1; }` 实测 g++ 拒
//      (`assignment of read-only parameter`)，丢掉那一格就会收。
// 本夹具因此每一格都读**值**，反向件（写只读实体必须拒）在单元测里钉，不写在页面上：
// 两端都拒的形状读不出谁承载了 cv。
//
// `decltype (auto)` 不在本站射程：占位类型的顶层 cv 要推导之后才有去处。实测
// `typedef const decltype (auto) ta;` 两侧同拒，而 `const decltype (auto) cv1 = 1;`
// g++ 拒 (`‘decltype (auto)' cannot be cv-qualified`) 而 dcc **收** —— 那一半住在变量说明符
// 自己那圈 cv 剥离里（进类型解析器之前 cv 就被剥掉了），按实测单立 `D664` 而不混进本站。

#include <cstdio>

struct C { int v; };
int gg = 1;

int twice (int n) { return 2 * n; }

// 1) `typedef const decltype (C::v) ct;` —— 折出来必须是 const int，且尺寸仍是 4
typedef const decltype (C::v) ct;
int c_typedef () {
  ct x = 7;
  printf ("(typedef %zu %d) ", sizeof (ct), x);
  return x;
}

// 2) 按值形参带 const decltype：能读、能算，返回值交出去
int c_byval (const decltype (C::v) p) { return p + 1; }
int c_byval_cell () {
  printf ("(byval %d) ", c_byval (9));
  return c_byval (9);
}

// 3) 引用形参**不带** const：`&` 那一层由同一座消费（修前那一臂根本不认 `&`），
//    写 must 生效 —— 这一格钉「层没丢」
void c_ref (decltype (C::v) &r) { r += 2; }
int c_ref_cell () {
  c_ref (gg);
  printf ("(ref %d) ", gg);
  return gg;
}

// 4) const 引用的所指 cv 与顶层 cv 分家：`const decltype (C::v) &cr` 绑到 `gg`，
//    读得到值，尺寸是指针宽
void c_const_ref (const decltype (C::v) &cr) { printf ("(cref %d) ", cr); }
int c_const_ref_cell () {
  c_const_ref (gg);
  return 0;
}

// 5) 指针：`const decltype (C::v) *gp` 的 const 落在**所指**上（读得回写进去的值）
int c_ptr_cell () {
  int n = 5;
  const decltype (C::v) *gp = &n;
  printf ("(ptr %zu %d) ", sizeof (gp), *gp);
  return *gp;
}

// 6) 类内：`const decltype (C::v)` 作成员函数的返回类型（分发器要跨过整枚说明符
//    才看得见声明符名，修前这一形派给成员变量臂、在形参表处失败，实测首错原文 `); }`）
struct Box {
  int seed;
  const decltype (C::v) get () { return seed + 1; }
};
int c_member_fn_cell () {
  Box b = {41};
  printf ("(memberfn %d) ", b.get ());
  return b.get ();
}

// 7) 类内：`const decltype (C::v) (*cfp) (int);` —— 函数指针**声明符**，
//    前瞻跨过说明符之后仍要认出后面那一层 `(`。
//    所指函数的返回类型写成 `const int`（与 `const decltype (C::v)` 折出来同一枚）；
//    把返回类型也写成 `const decltype (...)` 的自由函数定义是**另一格**（顶层分发器
//    那一族，实测 g++ 收 / dcc 拒，按实测另登而未混进本站）。
const int cube (int n) { return n * n; }
struct Holder { const decltype (C::v) (*cfp) (int); };
int c_fnptr_cell () {
  Holder h = {cube};
  printf ("(holderfnptr %d) ", h.cfp (9));
  return h.cfp (9);
}

int main () {
  int acc = 0;
  acc += c_typedef ();
  acc += c_byval_cell ();
  acc += c_ref_cell ();
  acc += c_const_ref_cell ();
  acc += c_ptr_cell ();
  acc += c_member_fn_cell ();
  acc += c_fnptr_cell ();
  printf ("(end %d) ", acc);
  return 0;
}
