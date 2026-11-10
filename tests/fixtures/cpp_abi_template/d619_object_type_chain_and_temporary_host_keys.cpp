// D619 [class.member.lookup]/2 + [temp.arg.explicit]/1 + D623 [class.default.ctor]/1:
// 成员模板的宿主键由「对象表达式的静态类型」决定，而使用点交出的类名常被剥成**末段短名**
// (`O::I i;` 的 `Class("I")`、`struct J : IB` 的基名 `IB`)，临时量 `S ()` 更没有类型可推。
// 三面各留一格：嵌套类对象、函数式构造的临时量、写成裸末段的嵌套基类；外加命名空间链、
// 三层链、箭头 / 引用 / 显式模板实参三面，以及带 NSDMI 的嵌套类默认构造 (D623)。
// 观察值逐行 printf，与 g++ 逐字节比对。
#include <cstdio>

struct S { int v = 7; template <class T> int f (T x) { return (int) x + v; } };

// ① 嵌套类对象 (带 NSDMI, 同时是 D623 的那一格)
struct O { struct I { int w = 7; template <class T> int f (T x) { return (int) x + w; } }; };

// 命名空间链与三层链
namespace ns { struct Out { struct In { int k = 100; template <class T> int f (T x) { return (int) x + k; } }; }; }
struct L1 { struct L2 { struct L3 { int m = 5; template <class T> int f (T x) { return (int) x + m; } }; }; };

// 嵌套基类写成裸末段 (`struct J : IB`): 属主上溯那一格问的是同一条链还原
struct OB { struct IB { template <class T> int g (T x) { return (int) x + 1000; } };
    struct ID : IB { }; };

// 同一枚嵌套类里的重载集与依赖形 (宿主键同一格, 候选选择走 D618 那一条)
struct P { struct Q { int a = 100;
    template <class T> int g (T x) { return (int) x + a; }
    template <class T> int g (T *x) { return (int) (*x) + 1; }
    template <class U> int dep (U x) { return this->template g<U> (x) + 1; }
}; };

int main () {
    // 控制面: 顶层对象的三面 (D426/D618 已绿, 本站逐字不许动)
    S s;
    printf ("control %d %d %d\n", s.f (4), (&s)->f (5), s.f (6));
    // ① 嵌套类对象 / ② 函数式构造的临时量
    O::I i;
    printf ("nested %d\n", i.f (4));
    printf ("temp %d\n", S ().f (2));
    printf ("nested_temp %d\n", O::I ().f (4));
    // 同一宿主上的箭头 / 引用 / 显式实参
    O::I *pi = &i;
    O::I &ri = i;
    printf ("arrow_ref %d %d\n", pi->f (1), ri.f (2));
    printf ("explicit %d\n", i.template f<long> (5));
    // 链的其余两格
    ns::Out::In in;
    L1::L2::L3 l3;
    printf ("chain %d %d\n", in.f (1), l3.f (2));
    printf ("chain_temp %d\n", ns::Out::In ().f (1));
    // 裸末段写的嵌套基类里的成员模板
    OB::ID d;
    printf ("sibling_base %d\n", d.g (5));
    // 同一枚嵌套类上的重载集 (标量 / 指针两形) 与依赖形
    P::Q q;
    int v = 3;
    printf ("overload %d %d\n", q.g (v), q.g (&v));
    printf ("dep %d\n", q.dep (v));
    printf ("inner_nsdmi %d\n", q.a);
    return 0;
}
