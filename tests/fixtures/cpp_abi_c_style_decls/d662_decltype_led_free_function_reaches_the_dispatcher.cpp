// D662: `decltype` 起手的**自由函数**声明/定义在顶层分发器那一圈必须进入「函数 vs 变量」前瞻
// （[dcl.type.decltype]/1 + [dcl.fct]）。`decltype (...)` 是一枚**跨 token 的类型说明符**：
// 前瞻要整段跨过它的 `)` 才看得见声明符名，否则那一形既不像函数也不像变量，整条被顶层容错
// 降级成 `unsupported opaque declaration:  (C::v) gfn`（关键字已被吃掉，原文从 `(` 起算）。
//
// 修前实测（g++ 全收、dcc `rc=1`，`/root/dcc/.work_tmp/st_d662/b/c1.sh`）：
//   `decltype (C::v) gfn2 (void);`               降级 Opaque（**只有声明也红**）
//   `decltype (C::v) gfn (void) { return 1; }`   同上
//   `const decltype (C::v) fns (void) {...}`     同上（`const` 起手的形红在前瞻 break 在关键字上）
//   `static decltype (C::v) fs (void) {...}`     同上
//   `decltype (C::v) *gfp (void) {...}`          同上（指针返回层那一臂）
//
// 本页全是正向格，并且**每格都把 `decltype` 折出来的类型读成值**：操作数按 [expr.decltype]/3-6
// 分别是 `int` / `double&` / `int`，所以「一律折成 `Int`」那一档旧错会落在 `sizeof` 与
// `%.1f` 两处读数上，读不出侥幸。
//
// 真值（`-std=c++14` 与 `-std=c++17` 逐字同，g++ 与 dcc 两侧同）：
// (gfn 7 4) (dfn 1.5 8) (cfn 2) (sfn 11) (pfn 13) (rfn 19) (kfn 5 4)
// (cmfn 23) (csfn 2) (zfn 5) (gv 29 31) (gva 6) (trf 37) (tdf 41) (kv 0)

#include <cstdio>

struct C {
  static int v;
};
int C::v = 3;

double gd = 1.5;

// 1) 裸 `decltype` 起手 + 函数声明符（登记的第一形）
decltype (C::v) gfn (void) {
  return 7;
}

// 2) 操作数是左值标识符 → `double&`（[expr.decltype]/4）：返回类型必须是引用，
//    `sizeof (dfn ())` 读出 8 而不是 4
decltype (gd) dfn (void) {
  return gd;
}

// 3) `const` 起手的形：说明符**不在第 0 格**，前瞻仍要跨过整枚 decltype 组
const decltype (C::v) cfn (void) {
  return 2;
}

// 4) `static` 起手的形（存储说明符 + decltype）
static decltype (C::v) sfn (void) {
  return 11;
}

// 5) 指针返回层：跨过组之后 `j` 还要继续走 `*`
decltype (C::v) *pfn (void) {
  static int q = 13;
  return &q;
}

// 6) 引用返回层：`rfn () = 19` 那一格证明返回类型确实是引用
decltype (C::v) &rfn (void) {
  static int q = 17;
  return q;
}

// 7) 操作数是一枚函数调用（prvalue → `int`，[expr.decltype]/3）
int cf (int k) {
  return k * 2;
}
decltype (cf (1)) kfn (void) {
  return 5;
}

// 8) 操作数里带 `>` / `?` / `:`：跨过整枚组时这些 token 都不许当成声明符的一部分。
//    两个分支同为 lvalue ⇒ [expr.decltype]/4 折成 `int&`
//    （带 `,` 的操作数是**另一问**：`decltype` 的操作数折型那一圈还不认逗号表达式，
//     形如 `decltype (ca, cb) gvar;` 在变量/别名/形参位置都红，与顶层分发无关 ⇒ 另立一条）
int ca = 1;
int cb = 23;
decltype (ca > 0 ? cb : ca) cmfn (void) {
  return cb;
}

// 8b) 操作数是下标表达式（组内带 `[` `]`，深度口径同样要跨过）
int carr[3] = {1, 2, 3};
decltype (carr[1]) csfn (void) {
  return carr[1];
}

// 9) 操作数是成员访问（组内带 `.`）。
//    （模板里的 `decltype (P<T>::t)` 那一形**不在本页**：它撞的是
//     「模板成员在unevaluated 操作数里折型」那一座（`undeclared tpl static access: t`），
//     与顶层分发无关，本站只在电池里量 `-fsyntax-only` 那一半）
struct Z {
  int m;
};
Z zz = {5};
decltype (zz.m) zfn (void) {
  return zz.m;
}

// 10) 变量臂不许被函数前瞻抢走：同名作用域里的三种变量拼写
decltype (C::v) gv = 29;
const decltype (C::v) gvc = 31;
decltype (C::v) gva[3] = {1, 2, 3};

// 11) 旧的 `decltype` 拼写逐字不变：尾置返回、typedef 别名、成员声明
auto trf (void) -> decltype (C::v) {
  return 37;
}
typedef decltype (C::v) TV;
TV tdf (void) {
  return 41;
}

// 12) 类外定义那一族（`decltype (K::sv) K::sv;`：限定链要**停在首段**）
struct K {
  static int sv;
};
decltype (K::sv) K::sv;

int main () {
  printf ("(gfn %d %d) ", gfn (), (int)sizeof (gfn ()));
  printf ("(dfn %.1f %d) ", dfn (), (int)sizeof (dfn ()));
  printf ("(cfn %d) ", cfn ());
  printf ("(sfn %d) ", sfn ());

  int *pp = pfn ();
  printf ("(pfn %d) ", *pp);

  rfn () = 19;
  printf ("(rfn %d) ", rfn ());

  printf ("(kfn %d %d) ", kfn (), (int)sizeof (kfn ()));
  printf ("(cmfn %d) ", cmfn ());
  printf ("(csfn %d) ", csfn ());
  printf ("(zfn %d) ", zfn ());

  printf ("(gv %d %d) ", gv, gvc);
  printf ("(gva %d) ", gva[0] + gva[1] + gva[2]);

  printf ("(trf %d) ", trf ());
  printf ("(tdf %d) ", tdf ());

  printf ("(kv %d)\n", K::sv);
  return 0;
}
