// D573 ABI 交叉验证: 非 const 对象上 **const 成员是合法候选** ([over.match.funcs]:
// 隐式对象实参 `T*` → `const T*` 是资格转换)。早期三档裁决把 is_const 当相等判据,
// 非 const 对象看不见 const 候选, 落进「同元数取第一枚」的宽容回退:
// `f.get(p)` 先抢 `get(int)`, 再在实参转换处硬拒 (cannot convert 'P' to 'int')。
// 本夹具逐条打印成员重载 / 运算符重载 / 返回类与引用 / 同签名 cv 重载的选择结果。
#include <cstdio>

struct P { int x; };

struct Getter {
    int get(int v) const { return v + 1; }
    int get(P& p) const { return p.x; }
};

struct Mixed {
    int base;
    Mixed() : base(0) {}
    int pick(int v) { return v + 1; }
    int pick(P& p) const { return p.x + 100; }
    int pickv(int v) { return v + 1; }
    int pickv(P p) const { return p.x + 200; }
    int operator()(int v) const { return base + v; }
    int operator()(int a, int b) const { return base + a + b; }
    int operator()(int a) { base += a; return base; }
};

struct Ret {
    P operator()(int v) const { P p; p.x = v; return p; }
    int& operator()(P& p) const { return p.x; }
};

struct Cv {
    int n;
    Cv() : n(0) {}
    int bump() { n += 1; return n; }
    int bump() const { return -1; }
};

int main() {
    Getter g;
    P p;
    p.x = 9;
    printf("getInt=%d getP=%d\n", g.get(2), g.get(p));

    Mixed m;
    printf("pickInt=%d pickP=%d\n", m.pick(2), m.pick(p));
    printf("pickvInt=%d pickvP=%d\n", m.pickv(2), m.pickv(p));
    int o1 = m(1);
    int o2 = m(2, 3);
    printf("op1=%d op2=%d\n", o1, o2);
    int after = m(4);
    printf("opMut=%d base=%d\n", after, m.base);

    Ret r;
    P q;
    q.x = 5;
    int ri = r(q);
    q = r(7);
    printf("retRef=%d retClass=%d\n", ri, q.x);

    Cv c;
    const Cv& cc = c;
    int c1 = c.bump();
    int c2 = c.bump();
    int c3 = cc.bump();
    printf("cv=%d %d %d n=%d\n", c1, c2, c3, c.n);
    return 0;
}
