// D587 [class.virtual]/2 + D590 [class.abstract]/1: 纯度落在非虚函数上是**声明期**的错，
// 而抽象类不能被**实例化**（对象定义 / `static` / 命名作用域 / 数组 / `new` / 按值形参各圈），
// 但引用与指针、以及「派生类拿着隐式析构覆写基类的纯析构」都合法。
// 这里全部是 g++ **收**的形，观察值逐行 printf 并与 g++ 逐字节比对；
// 拒收的那些形（非法程序）由 `cpp::sema::tests::d587_*` / `d590_*` 两枚牙齿按形取证。
#include <cstdio>

// 纯虚函数 + 纯虚析构的抽象基类 (A::~A 有类外定义 —— 纯虚也可以有体)
struct A {
    virtual int f () = 0;
    virtual int k () { return 3; }
    virtual ~A () = 0;
};
A::~A () {}

// 派生①: 覆写 f, 析构显式写出
struct D : A { int f () override { return 7; } ~D () override {} };

// 派生②: 覆写 f 与 k
struct E : A { int f () override { return 11; } int k () override { return 5; } ~E () override {} };

// 派生③: **不写析构** —— 隐式析构就是那条纯析构槽的最终覆写者 (g++ 收, 本站曾因按名字配
// 那条槽而误判 D 仍抽象, 实测 `struct D : A {};  D d;` 三形对照)
struct F : A { int f () override { return 13; } };

// 非虚成员带 `= 0` 是错的 (D587)，但**普通非虚成员**与 `= delete` / `= default` 都合法
struct P {
    int v = 4;
    P () = default;
    int g () { return v; }
    static void s () {}
    void operator delete (void *ptr, unsigned long n) { (void) ptr; (void) n; }
};

// 只经引用/指针用抽象类: 不是对象, 抽象性那一问不作答
void byref (A &r, int &acc) { acc += r.f () + r.k (); }
void byptr (A *p, int &acc) { acc += p->f (); }
A &pick (D &d, E &e, bool take_e) { if (take_e) { return e; } return d; }

int main () {
    D d; E e; F f; P p;
    int acc = 0;
    byref (d, acc); byref (e, acc); byptr (&f, acc);
    printf ("through %d\n", acc);
    printf ("sizes %d %d %d %d\n", (int) sizeof (A), (int) sizeof (D), (int) sizeof (F), (int) sizeof (P));
    printf ("nonvirtual_members %d %d\n", p.g (), (int) (sizeof (P) > 0));
    P q; q.v = 6;
    printf ("defaulted_ctor %d\n", q.g ());
    printf ("virtual_slots %d %d %d\n", d.f (), e.f (), f.f ());
    A &r = pick (d, e, true);
    printf ("ref_result %d\n", r.f ());
    A *ps[2] = { &d, &e };
    printf ("ptr_array %d %d\n", ps[0]->k (), ps[1]->k ());
    return 0;
}
