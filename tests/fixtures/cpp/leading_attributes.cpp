// leading_attributes.cpp —— **D68: 声明级 GNU/C++ 前导属性** ([dcl.attr]/[attr.common])
//
// GCC 惯把属性宏放在**整条声明最前** (先于 `static` / 返回类型 / 函数名), 例如
// libcpp `errors.cc`:
//     ATTRIBUTE_CPP_PPDIAG (5, 0)      // 展开为两组连续 __attribute__((...))
//     static bool
//     cpp_diagnostic_at (...) { ... }
// 此前这类前导属性不落在 parse_decl_list / parse_member_decl 的任何分支, 会被
// 容错拆成 `((__format__ ...))` / `__attribute__` / `((__nonnull__ ...))` 等碎片
// Opaque, sema 硬报 `unsupported opaque declaration` (libcpp `errors` TU 首错)。
// 修复: 在两条声明起点各跳过一次「真正的属性形态」(仅 `[[` 或
// `__attribute__`/`__attribute` 紧跟 `(`), 属性元数据在 native 后端一致丢弃
// (不参与 codegen), 其后声明照常解析。
//
// 属性是语义 no-op, 故本夹具的**逐值真值**证明的是「带前导属性的函数/字段被正确
// 解析并正常发射」; 结构层面的「不再降级 Opaque」由 parser 单测钉住, 解锁面由
// libcpp probe (errors TU 翻绿) 钉住。退出码与 stdout 逐条与 `g++ -std=c++20` 对照。
//
// 反护栏 (证明保守门控不吃声明引入宏) 见 parser 单测, 不放此: 宏夹具依赖具体
// 宏展开语义, 会稀释「前导属性」这一被测形。
#include <cstdio>

// 形 1: 两组连续 GNU 前导属性先于 `static` (含嵌套圆括号 + 标识符实参 printf,
// 正是把 parse_decl_list 打散的形态)。variadic 声明但不真正消费 va_list, 语义安全。
__attribute__((__format__(__printf__, 2, 3))) __attribute__((__nonnull__(2)))
static int emit_unused(const char *tag, const char *fmt, ...) {
    (void)tag;
    (void)fmt;
    return 7; // 前导属性不得影响函数体求值
}

// 形 2: 单个 GNU 前导属性 + C++11 `[[...]]` 前导属性, 分别钉住两种属性语法
__attribute__((__always_inline__)) static int add3(int a, int b, int c) {
    return a + b + c;
}
[[maybe_unused]] static int unused_fn() { return 12345; }

// 形 3: 类内成员声明的前导属性 (GNU 作用于成员函数 / C++11 作用于成员函数 /
// GNU `aligned` 作用于数据成员) —— parse_member_decl 同判据。
struct S {
    __attribute__((__always_inline__)) int f() const { return 1; }
    [[nodiscard]] int g() const { return 2; }
    int arr[3];
    __attribute__((__aligned__(16))) long aligned_field;
};

int main() {
    S s;
    s.arr[0] = add3(1, 2, 3);        // 6
    s.aligned_field = s.f() + s.g(); // 3
    int r = emit_unused("t", "%d", 1);
    // 若任一前导属性把声明打散成 Opaque, 符号缺失会直接编不过 / 链接不过。
    printf("res=%d\n", r + s.arr[0] + (int)s.aligned_field + (unused_fn() == 12345));
    return (r == 7 && s.arr[0] == 6 && s.aligned_field == 3) ? 0 : 1;
}
