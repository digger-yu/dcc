// D481 夹具（g++ 逐值）—— **花括号初值列表当作表达式**时，被初始化的对象从前根本没有被
// 造出来：`build_expr` 的 `InitList` 臂只把元素逐个建好、取「第一个元素的类型」当整个列表的
// 类型（空列表 ⇒ `Void`），**不发** `Construct` ⇒ `return {};` 交出一枚未初始化的返回槽，
// rc=0 而值是栈残渣（`D480` 起手站那条 `p.f().v` 读数是它的巧合外衣：现场不在返回类型，
// 别名折的每一步都是对的 —— 本站分家探针 12 形里不落 `return {}` 的 7 形在修前就同侧）。
//
// 判据只有一份：`Sema::brace_temporary`（[dcl.init.list]/3 + [dcl.fct.return.typ]/[dcl.init]/3
// 的「按目的类型初始化一枚临时对象」）。各圈只负责交回**自己那一格的语境目的类型**，本件把
// 返回圈接上；实参圈拿到的已是建好的 HIR（AST 形状早没了），那一格另立 `D483`，**不在本件**。
//
// 牙取在**对象真被构造**（每枚类的默认构造各写不同的值）与**目的类折对**（两枚特化同 TU 各
// 返回一次），不是「编得过」：修前 `u_ctor_brace` 交 -1686689184 32764 这一量级的栈垃圾而
// rc=0，只比退出码会整条放过。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 222 333      带**用户默认构造**的类：`return {};` 必须跑那枚构造（本站主形）
//   B 0 0          纯聚合：`return {};` = 值初始化 ⇒ 零，不是空列表 ⇒ Void
//   C 5 6          带子句的花括号返回式：按序初始化聚合元素
//   D 7            带子句而选中**转换构造**（`C (int)`，不是默认构造那枚 99）
//   E 42           **NSDMI**（非用户构造）那一格同样要跑
//   F 8            子句是**别的类**的 prvalue ⇒ 走 `G (O)` 转换构造（5 + 1）
//   G 222 333      对照组：`return F ();` 函数式转换构造（本站前后都必须同值）
//   H 222 333 111  同一 TU 里两枚特化的别名各作返回类型、各 `return {};` —— 键碰撞的反证：
//                  折错任何一枚，这两行的 `v` 会相同
//   I 222 333 7    类模板成员函数里、返回类型依赖**类**形参（`D480` 起手站那一形）
//   J 222 333 222 333 222 333
//                  三处**已经在跑**的圈：声明 `F t{};` / 拷贝初始化 `F x = {};` /
//                  mem-initializer `H () : m () {}` —— 本站没换掉它们，也不许换
//
// 本站**不放** `take({})`（实参位的花括号）：那一形仍交栈垃圾（g++ `222 333` / dcc
// `-1686689184 32764`），记在 `D483`，混进来只会把「已闭合的圈」与「未闭合的圈」写成同一格。

#include <cstdio>

struct F {
    int v;
    int w;
    F () : v (222), w (333) {}
};

F a_brace () { return {}; }
F g_call () { return F (); }

struct A { int v; int w; };
A b_brace () { return {}; }
A c_brace_clauses () { return {5, 6}; }

struct C {
    int v;
    C (int x) : v (x) {}
    C () : v (99) {}
};
C d_brace_one () { return {7}; }

struct N { int v = 42; };
N e_nsdmi () { return {}; }

struct O { int v; O (int x) : v (x) {} };
struct G {
    int v;
    G () : v (5) {}
    G (O o) : v (o.v + 1) {}
};
G f_other () { return {O (7)}; }

// 两枚全特化各带一份 `using type`，类体里的默认构造各写**不同**的值 —— 别名折错或对象没造
// 都逃得过「编得过」这一问，逃不过这两行读数。
struct hungry { int v; hungry () : v (111) {} };
template <bool> struct fullness;
template <> struct fullness<false> { using type = hungry; };
template <> struct fullness<true> { using type = F; };

typename fullness<true>::type h_full () { return {}; }
typename fullness<false>::type h_hungry () { return {}; }

template <int N2, typename Cc> struct P {
    Cc c;
    typename fullness<(N2 >= 1)>::type i_f () { return {}; }
};

struct H {
    F m;
    H () : m () {}
};

int main () {
    F fa = a_brace ();
    printf ("A %d %d\n", fa.v, fa.w);
    A ga = b_brace ();
    printf ("B %d %d\n", ga.v, ga.w);
    A gc = c_brace_clauses ();
    printf ("C %d %d\n", gc.v, gc.w);
    C cd = d_brace_one ();
    printf ("D %d\n", cd.v);
    N ne = e_nsdmi ();
    printf ("E %d\n", ne.v);
    G gf = f_other ();
    printf ("F %d\n", gf.v);
    F fg = g_call ();
    printf ("G %d %d\n", fg.v, fg.w);
    F h1 = h_full ();
    hungry h2 = h_hungry ();
    printf ("H %d %d %d\n", h1.v, h1.w, h2.v);
    P<1, int> p;
    p.c = 7;
    F pi = p.i_f ();
    printf ("I %d %d %d\n", pi.v, pi.w, p.c);
    F t{};
    F x = {};
    H hh;
    printf ("J %d %d %d %d %d %d\n", t.v, t.w, x.v, x.w, hh.m.v, hh.m.w);
    return 0;
}
