// D579 交叉夹具（g++ 逐值）—— **第一次声明处写成 `= default` 的构造函数就是这条构造的定义**
// ([dcl.fct.def.default]/1)，实体必须由编译器提供。
//
// 修前 parser 只把 `= default` 记在析构那一条上 (`CppDecl::Dtor::is_defaulted`, D302)，
// `CppDecl::Ctor` 那一形没有这一位，sema 的构造臂因此把 `X(const X&) = default;` 与
// `X(const X&);` 看成同一件事 —— 只登记符号、不建体 (`build_constructor` 的
// `if body.is_decl { return }` 早退)，而引用它的两处照发 ⇒ 编得过而死在链接期:
//   `undefined reference to 'T2_ctor_complete_RKCT2'`（拷贝构造）、
//   `undefined reference to 'A_ctor_complete'`（`A() = default;` + NSDMI）。
// 少体不是「表里少一个符号」而是**坏 `.o`**，所以本夹具的牙两面都有：读数 + 符号表
// (见 `tests/integration/cpp_lang.rs::cpp_explicitly_defaulted_ctor_emits_a_body`)。
//
// 兑现的内容不是新写一份「怎么拷」：逐子对象表交 [`Sema::memberwise_copy_inits`]，
// 隐式拷贝构造与 explicitly-defaulted 的拷贝/移动构造按 [dcl.fct.def.default]/2 必须
// 行为相同，因此共用同一份。移动那一形多一层 xvalue ([class.copy.ctor]/24-25)——
// 少了它 `src.成员` 是左值，重载决议只看见 `Mem(const Mem&)`，实测 g++ 走 `Mem(Mem&&)`
// 得 `6 12` 而逐成员拷会得 `2 102`。
//
// 观察值 (g++ 15 -std=c++17 实测，与本文件输出逐字节一致):
//    copy 2 102 3          `= default` 拷贝构造逐子对象拷: 基类 +1、成员 +100、标量原样
//    copy-src 1 2 3        源对象一个字节没被改动
//    move 6 12 6 0 0       `= default` 移动构造**真的在移**: 基类 +2、成员 +7、源清零
//    nsdmi 5 7             `Nsdmi () = default;` 落类内默认初始化式 ([class.base.init]/8)
//    base-nsdmi 20 30      `DDer () = default;` 连基类的 NSDMI 一起落
//    const-src 9 9         无名形参 `Plain (const Plain&) = default;` 从 const 源对象拷
//    const-member 110 10   const 成员接不住 `Mem&&` ⇒ 按 [class.copy.ctor]/25 留在拷贝那一条
//    by-value 2 102        值形参那一格也走同一条默认拷贝构造 ([over.match.funcs]/4)
//    out-of-line 12 12     类外的 `Out::Out (const Out&) = default;` 兑现成同一个实体
//
// 界外（本站不动，读数已如实记录在账本）：返回**形参**时「按右值初始化」那一格
// ([class.copy.elision]/3.2) 在带基类的类上不生效 —— `/tmp/d579/rm5.cpp` 的
// `Der v = take_by_value (a);` 交 g++ `4 109` / dcc `2 102`，而同一个调用的直接初始化
// 形 `Der w (take_by_value (a));` 两侧同为 `4 109`；把移动构造改回用户手写
// (`/tmp/d579/rm6.cpp`) 读数不变 ⇒ 与 `= default` 无关。

#include <cstdio>

// 源子对象自己写了拷贝与移动两条构造: 值类别决定走哪一条 (拷贝 +100 / 移动 +7 并把源清 0)。
struct Mem {
  int v;
  Mem (int x): v (x) {}
  Mem (const Mem& o): v (o.v + 100) {}
  Mem (Mem&& o): v (o.v + 7) { o.v = 0; }
};
struct Base {
  int b;
  Base (int x): b (x) {}
  Base (const Base& o): b (o.b + 1) {}
  Base (Base&& o): b (o.b + 2) { o.b = 0; }
};

// 一形: 类体内 `= default` 的拷贝与移动, 同时带基类、类成员与标量。
struct Der : Base {
  Mem m;
  int s;
  Der (int x, int y, int z): Base (x), m (y), s (z) {}
  Der (const Der&) = default;
  Der (Der&&) = default;
};
// 二形: `= default` 默认构造 + 类内默认初始化式。
struct Nsdmi { int p = 5; int q = 7; Nsdmi () = default; };
// 三形: `= default` 默认构造, 基类自己也带类内默认初始化式。
struct DBase { int d = 20; };
struct DDer : DBase { int e = 30; DDer () = default; };
// 四形: 形参没写名字的拷贝构造 + 从 const 源对象拷贝。
struct Plain { int a; Plain (int x): a (x) {} Plain (const Plain&) = default; };
// 五形: const 成员接不住 `Mem&&`, 只能留在拷贝那一条上。
struct HasConst { const Mem c; HasConst (int x): c (x) {} HasConst (HasConst&&) = default; };
// 六形: 类外 `= default` 定义 (声明在类体内, 实体在类体外)。
struct Out { int w; Out (int x): w (x) {} Out (const Out&); };
Out::Out (const Out&) = default;

static void show_by_value (Der d) { printf ("by-value %d %d\n", d.b, d.m.v); }

int main () {
  Der a (1, 2, 3);
  Der b (a);
  printf ("copy %d %d %d\n", b.b, b.m.v, b.s);
  printf ("copy-src %d %d %d\n", a.b, a.m.v, a.s);
  Der e (4, 5, 6);
  Der c ((Der&&) e);
  printf ("move %d %d %d %d %d\n", c.b, c.m.v, c.s, e.b, e.m.v);
  Nsdmi n;
  printf ("nsdmi %d %d\n", n.p, n.q);
  DDer dd;
  printf ("base-nsdmi %d %d\n", dd.d, dd.e);
  const Plain p (9);
  Plain q (p);
  printf ("const-src %d %d\n", q.a, p.a);
  HasConst h (10);
  HasConst k ((HasConst&&) h);
  printf ("const-member %d %d\n", k.c.v, h.c.v);
  show_by_value (a);  // 值形参那一格也走同一条默认拷贝构造
  Out x (12);
  Out y (x);
  printf ("out-of-line %d %d\n", x.w, y.w);
  return 0;
}
