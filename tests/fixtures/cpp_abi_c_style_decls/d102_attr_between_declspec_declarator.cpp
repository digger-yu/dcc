// 缺陷 D102：GNU attribute 夹在「返回类型 / decl-specifier-seq」与「声明符」之间
// 的函数声明曾被 parser 整条降级 OpaqueStmt 硬拒。GCC 树最上游的
// `gcc/genmodes.cc` 等 generator TU 首错即 `void __attribute__ ((__unused__))
// foo (void);`；libcpp `errors.cc` 的 `void __attribute__((__noreturn__))
// fatal();`、`extern void __attribute__ ((__format__ (__printf__, 1, 2))) pf(...)`
// 同形。GNU [attr.attr-common] 允许 attribute-specifier-seq 出现在声明符前缀位；
// parse_free_fn 此前只在「声明最前」(D68) 和「参数表之后」(M30.2 尾缀) 吞属性，
// 中间位无人认领 → `expect_ident`/`::` 撞上 `__attribute__` → 整条声明降级
// Opaque → sema 硬报 `unsupported opaque declaration`。修复：在返回类型与声明符
// 边界用 D68 的严格门控（只吃 `[[` 或 `__attribute__(`）消费属性序列。
//
// 本夹具走完全确定的子集：中间位 attribute 的多种真实形态（unused / format /
// noinline / extern 前缀 / C++11 方括号属性）的函数声明与定义 + 真实调用取值。
// attribute 本身是 codegen 提示、不参与运行结果，g++ 与 dcc 据同一份定义产出
// 相同可观测输出，保证 g++ 为有效 oracle。
#include <cstdio>
#include <cstdarg>

// D102 本体形状 1：`__attribute__((__unused__))` 夹在返回类型与声明符之间。
int __attribute__((__unused__)) add_one(int x) { return x + 1; }

// 形状 2：`__format__(__printf__, 1, 2)` 中间位 attribute 的变参声明 + 下方定义
// （coretypes/genmodes 里 `pf` 的真实形状；format 属性要求末参为 `...`）。
void __attribute__((__format__(__printf__, 1, 2))) report(const char *fmt, ...);

void report(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vprintf(fmt, ap);
    va_end(ap);
}

// 形状 3：`extern` 前缀 + 中间位 attribute 的声明, 定义在下方并被调用。
extern int __attribute__((__noinline__)) twice(int x);

int __attribute__((__noinline__)) twice(int x) { return x * 2; }

// 形状 4：attribute 在最前（D68 站点, 回归护栏——确保本修法不扰动既有通过形态）。
__attribute__((__unused__)) static int front_attr(int x) { return x + 100; }

// 形状 5：C++11 `[[...]]` 属性夹在返回类型与声明符之间（同一消费路径的另一形态）。
[[maybe_unused]] int bracket_attr(int x) { return x - 1; }

int main() {
    int a = add_one(40);      // 41
    int b = twice(3);         // 6
    int c = front_attr(1);    // 101
    int d = bracket_attr(8);  // 7
    printf("add_one=%d\n", a);
    printf("twice=%d\n", b);
    printf("front_attr=%d\n", c);
    printf("bracket_attr=%d\n", d);
    report("report=%d\n", 2024);  // 走 format 声明的定义
    return (a == 41 && b == 6 && c == 101 && d == 7) ? 0 : 1;
}
