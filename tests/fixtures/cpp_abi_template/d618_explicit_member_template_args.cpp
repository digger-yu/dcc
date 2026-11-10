// D618 [temp.arg.explicit]/3 + [temp.names]/3: 成员模板的**显式模板实参**调用 ——
// 后缀位 `s.f<int>` 与依赖形 `s.template f<U>` 两种书写各留一格，外加箭头形、
// 两枚不同特化并存、基类属主、实例类的显式/依赖两形，「实参类型由书写决定而非推导」
// （`size_of<char> (65)` 只能是 1），以及**省略可推导尾部**那一形 (`conv<int> (3, 4)`)。
// 观察值逐行 printf。
#include <cstdio>

struct S {
    template <class T> int f (T x) { return (int) x + 1; }
    template <class T> int size_of (T) { return (int) sizeof (T); }
    template <class U> int dep (U x) { return this->template f<U> (x) + 1; }
    template <class T, class U> int conv (T a, U b) { return (int) a * 10 + (int) b; }
};

struct B { template <class T> int f (T x) { return (int) x + 10; } };
struct D : B { };

template <class T> struct Box {
    T base;
    Box () : base () {}
    template <class U> int f (U x) { return (int) x + (int) base; }
    template <class U> int m (U x) { return this->template f<U> (x) + 1; }
};

int main () {
    S s;
    printf ("postfix %d\n", s.f<int> (4));
    printf ("arrow %d\n", (&s)->f<long> (6));
    printf ("two %d %d\n", s.f<int> (1), s.f<long> (2));
    printf ("explicit_wins %d\n", s.size_of<char> (65));
    printf ("dep %d\n", s.dep (3));
    D d;
    printf ("base %d\n", d.f<int> (5));
    Box<int> b;
    b.base = 20;
    printf ("inst %d\n", b.template f<int> (3));
    printf ("instdep %d\n", b.m (4));
    printf ("partial %d %d\n", s.conv<int> (3, 4), s.conv<long, int> (3, 4));
    return 0;
}
