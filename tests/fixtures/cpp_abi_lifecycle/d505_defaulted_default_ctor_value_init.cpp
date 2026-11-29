// D505: `T() = default;`（user-declared 但 **not user-provided** 的默认构造）在
// 值初始化那一格。
//
// [dcl.init]/8 问的是「默认构造是否 user-provided」：不是 ⇒ 值初始化先零初始化整枚
// 对象再默认构造；是 ⇒ 值初始化就是那条构造调用 (标量叶子不保证为 0)。
// [dcl.fct.def.default]/5: 类体内**首次声明**即 `= default` ⇒ not user-provided;
// 类外 `B::B() = default;` 的首次声明不带 `= default` ⇒ user-provided。
//
// 修前 dcc 用 `class_has_user_ctor` (user-declared) 顶替这一问, 于是 A/E 的值初始化
// 被判成「有用户构造 ⇒ 直接调构造」, 而 defaulted 构造体不写标量叶子 ⇒ 读出栈残值
// (g++ `0` / dcc `109122264`); mem-initializer `: a()` 与基类 `: A()` 同格。
//
// 不把 B/C 打印进对照: 它们是 user-provided, 值初始化后标量叶子是**未定义值**,
// 打印只会拿到栈噪声。夹具只钉「标准保证为 0」的那一半。
#include <cstdio>

struct A { int x; A() = default; };           // 类内 defaulted: not user-provided
struct E { int x; E() = default; E(int v) : x(v) {} };  // 另有用户构造, 默认构造仍 defaulted
struct D { int x; };                          // 隐式默认构造: not user-provided
struct H { A a; H() : a() {} };               // mem-initializer 空实参表 = 值初始化
struct HB : A { int y; HB() : A(), y(9) {} }; // 基类空实参表 = 值初始化

A ga{};                                       // 命名作用域值初始化

int main() {
    A a{};                                    // 空花括号值初始化
    A a2 = A();                               // 函数式值初始化
    E e{}; E e2 = E();
    D d{}; D d2 = D();
    H h; HB b;
    printf("%d %d | %d %d | %d %d | %d %d %d | %d\n",
           a.x, a2.x,
           e.x, e2.x,
           d.x, d2.x,
           h.a.x, b.x, b.y,
           ga.x);
    return 0;
}
// gcc/g++ 15.3.0 -std=c++14 -O0: 0 0 | 0 0 | 0 0 | 0 0 9 | 0
