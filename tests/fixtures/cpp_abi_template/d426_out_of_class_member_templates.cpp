// D426 [temp.decls]/1.2 + [class.members]/1: **非模板类**的成员模板两形各留一格 ——
// 方法调用形 (类外定义 `int S::f`) 与构造决议形 (类外定义 `P::P`) —— 外加类内定义、
// const 成员、基类属主、体内非限定调用、类模板实例成员六个值面。
// 另加两格由 D426 的落法带出来的面: 变参成员模板 (类内定义, 包展开) 与成员模板
// **重载集** (偏序必须选更特化者, 首个可行会静默选错)。
// 观察值全部 printf 出来, stdout 逐行相等就是逐条一致。
#include <cstdio>

struct S {
    int v;
    S () : v (0) {}
    S (int x) : v (x) {}
    template <class T> int f (T x); // 类内声明
};
template <class T> int S::f (T x) { return v + (int) x; } // 类外定义

struct P {
    int v;
    P () : v (0) {}
    template <class T> P (const T &x); // 构造模板: 类内声明
};
template <class T> P::P (const T &x) : v ((int) x * 10) { } // 类外定义

struct Q {
    int v;
    Q () : v (0) {}
    template <class T> Q (const T &x) : v ((int) x * 100) { } // 类内定义
};

struct C {
    int v;
    C () : v (7) {}
    template <class T> int f (T x) const { return v + (int) x; } // const 成员模板
};

struct B { template <class T> int f (T x) { return (int) x + 10; } };
struct D : B { };

struct G {
    template <class T> int g (T x) { return (int) x * 2; }
    template <class T> int h (T x) { return g (x) + 1; } // 体内非限定成员模板调用
};

template <class T> struct Box {
    T base;
    Box () : base () {}
    template <class U> int m (U x) { return (int) base + (int) x; }
};

struct V {
    template <class... Cs> int count (const Cs &...) { return sizeof... (Cs); }
};

struct O {
    template <class T> int pick (T) { return 1; }
    template <class T> int pick (T *) { return 2; }
};

int main () {
    S s (5);
    printf ("outclass %d\n", s.f (2));
    P p (3);
    printf ("ctor_out %d\n", p.v);
    Q q (4);
    printf ("ctor_in %d\n", q.v);
    const C c;
    printf ("constfn %d\n", c.f (1));
    D d;
    printf ("base %d\n", d.f (4));
    G g;
    printf ("nested %d\n", g.h (4));
    Box<int> b;
    b.base = 6;
    printf ("instance %d\n", b.m (1));
    V v;
    printf ("variadic %d\n", v.count (1, 2.5));
    O o;
    int ov = 0;
    printf ("overload %d %d\n", o.pick (0), o.pick (&ov));
    return 0;
}
