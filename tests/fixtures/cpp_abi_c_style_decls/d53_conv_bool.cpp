// D53 / [conv.bool]/1 + [expr.unary.op]/1 + [expr.log.and]:
// 「真值」是**与同类型的零做不等比较** —— 不是截断低字节, 也不是浮点值的整数侧 lane。
// 修复前实测 (每形都先经 `g++ -std=c++14` 对照):
//   `(bool)3.5` -> 3, `(bool)5` -> 5, `(bool)p` -> 地址低字节, `!0.0` -> 0,
//   `if (double 0.0)` -> 真, `while (double 0.0)` -> **无限循环**, `(bool)NaN` -> 0,
//   `bool f(){return 3.5;}` -> 3, `bool gb = 3.5;`(数据段) -> 3,
//   `static bool sb = dn;`(运行期 guard) -> 3, 浮点的 `&&`/`||` 结果 -> 截断值。
#include <cstdio>

struct P {
    bool ok;
    double v;
};

double dz = 0.0, dn = 3.5;
float fz = 0.0f, fn = 2.0f;
long double lz = 0.0L, ln = 1.0L;
int five = 5;
bool gb = 3.5;

double mknan() { return dz / dz; }
int two(int a, bool b) { return a + (int)b; }
bool retb(double x) { return x; }
int useb(bool x) { return x ? 100 : 200; }

// 编译期半边只能折**整数域**的形状 (浮点常量求值不在 `cpp_const_eval` 的定义域里,
// 写成 `static_assert((bool)3.5 == 1)` 会得到「not evaluatable」的空过警告 ——
// 那正是 §5 反对的单向判据, 所以浮点那一半全部放到下面的运行期 printf 里)。
static_assert((bool)5 == 1, "conv.bool: 5 -> true");
static_assert((bool)0 == 0, "conv.bool: 0 -> false");
static_assert((bool)(1 << 8) == 1, "conv.bool: 256 -> true (低字节为 0 也算真)");
static_assert(!5 == 0, "expr.unary.op: !5 -> false");
static_assert(!0 == 1, "expr.unary.op: !0 -> true");
static_assert((5 && 3) == 1, "expr.log.and 的结果是 0/1");
static_assert((0 || 7) == 1, "expr.log.or 的结果是 0/1");

int main() {
    // 1. 值语义：显式转换与 `static_cast<bool>`。
    printf("cast: %d %d %d %d %d %d %d\n", (int)(bool)dz, (int)(bool)dn, (int)(bool)fz,
           (int)(bool)fn, (int)(bool)lz, (int)(bool)ln, (int)static_cast<bool>(dn));
    // 2. `!`：三型浮点 + 整数 + 指针空值。
    printf("not: %d %d %d %d %d %d %d %d\n", (int)!dz, (int)!dn, (int)!fz, (int)!fn, (int)!lz,
           (int)!ln, (int)!five, (int)!(void*)0);
    // 3. 控制流：分支与三种循环。判据写成「走哪条边」, 静默错值会以 BAD 现形。
    printf("if: %s %s %s %s\n", dz ? "BAD" : "OK", dn ? "OK" : "BAD", fz ? "BAD" : "OK",
           fn ? "OK" : "BAD");
    int n = 0;
    while (dz) {
        ++n;
        if (n > 5) break;
    }
    printf("while_dz: %d\n", n);
    n = 0;
    do {
        ++n;
        if (n > 5) break;
    } while (dz);
    printf("do_dz: %d\n", n);
    n = 0;
    for (; fz;) {
        ++n;
        if (n > 5) break;
    }
    printf("for_fz: %d\n", n);
    printf("ternary: %d %d\n", (int)(dn ? 11 : 12), (int)(dz ? 11 : 12));
    // 4. 短路：两端都按各自的类型判零, 结果必须是 0/1。
    printf("short: %d %d %d %d\n", (int)(dz && dn), (int)(dz || dn), (int)(fz && fn),
           (int)(five && dz));
    // 5. 隐式转换：拷贝初始化 (局部 / 块作用域 static 的运行期 guard / 数据段全局)、
    //    赋值、成员、数组元素、按值形参、返回值。
    bool lb = dn;
    static bool sb = dn;
    P p;
    p.ok = dn;
    bool arr[2];
    arr[0] = dn;
    arr[1] = dz;
    gb = fz;
    printf("implicit: %d %d %d %d %d %d %d\n", (int)lb, (int)sb, (int)p.ok, (int)arr[0],
           (int)arr[1], useb(dn), (int)retb(dn));
    printf("gb: %d\n", (int)gb);
    // 6. `switch` 分发比的是 **case 的值**，不是真值 ([stmt.switch]/1)。这一形是本站
    //    自己踩出来的回归：把归一化误装到 switch 索引上，每个 case 都对不上，
    //    于是 `switch=57` 变成 `switch=17`（下面两枚分别命中 case 与 default）。
    int sw = 0;
    switch (five) { case 1: sw += 10; break; case 5: sw += 50; break; default: sw += 7; }
    switch (0) { case 1: sw += 10; break; case 5: sw += 50; break; default: sw += 7; }
    printf("switch: %d\n", sw);
    // 7. 按值 `bool` 形参 ([expr.call] + [dcl.init])：实参按形参类型做拷贝初始化。
    //    修复前 `five` 原样传成 5（`two` 得 12），`fn` 的位型被当整数读成 0。
    printf("param: %d %d %d\n", two(five, five), two(five, fn), two(five, dz));
    // 8. NaN：[conv.bool]/1 说的「不等于零」对 NaN 为真；`== 0.0` 必须为假。
    double nd = mknan();
    printf("nan: %d %d %d %d\n", (int)(bool)nd, (int)!nd, (int)(nd == 0.0), (int)(nd != 0.0));
    return 0;
}
