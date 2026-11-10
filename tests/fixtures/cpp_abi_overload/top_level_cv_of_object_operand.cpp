// D312 [dcl.type.cv]/1: 对象自身的顶层 cv 是它**类型**的一部分, 于是「用一枚 const /
// volatile 对象」的三条通道都必须带着这一位 —— `&c` 的所指 cv、`f (c)` 的实参类型、
// 以及经指针/引用别名再调用时的那一格。早期 `MangleType`/`CxxType` 只在指针/引用的
// `to_cv` 上有表示位, 对象自身的 cv 只活在符号的一个布尔上, 于是 `h(&c)` 选到 `int*`、
// `f(c)` 选到 `int&` (两条都是**假收**: 后者甚至把 const 对象交进非 const 引用)。
// 判据双向: 每一族同时给 const 侧与非 const 侧, 只测一侧会把「永远选第一枚候选」
// 这种错判藏住 (非 const 侧必须选**不带 cv** 的那枚, 因为 `T*`→`const T*` 是限定转换,
// 输给精确匹配)。
#include <cstdio>

struct C {
    int v;
    C() : v(0) {}
};

void h(const int*) { printf("h(const int*)\n"); }
void h(int*) { printf("h(int*)\n"); }
void h(const C*) { printf("h(const C*)\n"); }
void h(C*) { printf("h(C*)\n"); }

void f(int&) { printf("f(int&)\n"); }
void f(const int&) { printf("f(const int&)\n"); }

void k(volatile int*) { printf("k(volatile int*)\n"); }
void k(int*) { printf("k(int*)\n"); }

void m(volatile int&) { printf("m(volatile int&)\n"); }
void m(int&) { printf("m(int&)\n"); }

int main() {
    const int c = 3;
    int d = 4;
    const C cc;
    C dd;
    volatile int vc = 5;
    h(&c);
    h(&d);
    h(&cc);
    h(&dd);
    f(c);
    f(d);
    k(&vc);
    k(&d);
    m(vc);
    m(d);
    // 别名通道: cv 一旦落进指针/引用类型本身, 与直接取址同判 (D312 的 p3/p4)。
    const int* p = &c;
    const int& r = c;
    int* q = &d;
    int& s = d;
    h(p);
    f(r);
    h(q);
    f(s);
    return 0;
}
