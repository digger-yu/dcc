/* D615: a bare member-template name is resolvable only from the scope it is
   written in — the enclosing class, its base classes, or a namespace the class
   sits in. This fixture pins the *accepting* half of that rule: every row must
   keep compiling to the g++ value after the foreign-owner fallback is closed. */
#include <cstdio>

struct A {
    template <int V> struct Box { static const int got = V; };
    int via_bare () { return (int) Box<4>::got; }
    int via_written () { return (int) A::Box<4>::got; }
};

struct Base { template <int N> struct Box { static const int got = N; }; };
struct Derived : Base { int f () { return (int) Box<4>::got; } };

namespace n {
template <class T> struct W { static const int v = 3; };
struct B { int f () { return (int) W<int>::v; } };
}

struct C { template <int N> struct Box { static const int got = N + 100; };
           int f () { return (int) Box<4>::got; } };

int main () {
    A a; C c; Derived d; n::B b;
    printf ("own_bare_written %d %d\n", a.via_bare (), a.via_written ());
    printf ("base_owner %d\n", d.f ());
    printf ("ns_bare %d\n", b.f ());
    printf ("two_owners_each_own %d %d\n", a.via_bare (), c.f ());
    return 0;
}
