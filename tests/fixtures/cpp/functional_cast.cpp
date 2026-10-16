// functional_cast.cpp —— **D60: 函数式类型转换记法 `T(expr)` / 临时量默认初始化 `T()`**
// ([expr.type.conv])
//
// 一个**单个**简单类型说明符关键字紧跟 `(` 时, 其标量语义与 C 风格 `(T)expr`
// **完全同义**, 因此解析期直接 desugar 成既有的 `CppExpr::Cast` 单一真源 (与
// LParen cast 分支同构), 不新增贯穿 sema/lower/codegen 的变体。本夹具逐形态钉住:
//   * `int(3.9)`  截断为 3         —— 标量转换 = C 风格 (int)3.9
//   * `int()`     值初始化为 0       —— 临时量默认初始化, 零值
//   * `unsigned(x)` x=-7 → 32 位绕回 —— 符号性由 parse_mangle_type 归一, 与 (unsigned)x 同
//   * `double(1)` / `float(2)`      —— 整数→浮点 widening
//   * `char(65)` / `long(...)`      —— 各标量档
// 反护栏 (绝不误判, 且证明这些形态本就无需 D60):
//   * `myint(42)` —— typedef 名是 Ident 非关键字, 走既有 Call/构造路径
//   * `P(3, 4)`   —— 类名多参构造走既有 Call 路径 (标量转换至多 1 实参)
// 退出码与 stdout 逐条与 `g++ -std=c++20` 真值对照。
#include <cstdio>

struct P {
    int a, b;
    P(int x, int y) : a(x), b(y) {}
};

typedef int myint;

int main() {
    int x = -7;
    int a = int(3.9);          // 截断 → 3
    int z = int();             // 值初始化 → 0
    unsigned u = unsigned(x);  // 绕回 → 4294967289
    double d = double(1);      // → 1.0
    float f = float(2);        // → 2.0f
    char c = char(65);         // → 'A'
    long l = long(1000000000); // → 1000000000
    myint mi = myint(42);      // 反护栏: typedef 名
    P p = P(3, 4);             // 反护栏: 类名多参构造

    printf("%d %d %u %g %g %d %ld %d %d\n", a, z, u, d, (double)f, (int)c, l, mi, p.a + p.b);

    return (a == 3 && z == 0 && u == 4294967289u && d == 1.0 && f == 2.0f && c == 'A'
            && l == 1000000000 && mi == 42 && (p.a + p.b) == 7)
        ? 0
        : 1;
}
