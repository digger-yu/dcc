// 缺陷 (libcpp probe: 函数体内 `fancy_abort(__FILE__, __LINE__, __FUNCTION__)`
// 等 GCC 函数名内在常量报 `undeclared identifier: __FUNCTION__`，
// directives + pch 组成的新 2-TU top-1 簇):
//
// GCC libcpp `system.h` 把断言语义铺满全树:
//     #define abort()        fancy_abort (__FILE__, __LINE__, __FUNCTION__)
//     #define gcc_assert(EXPR) ((void)(!(EXPR) ? fancy_abort(..., __FUNCTION__), 0 : 0))
// 于是几乎每个函数体都会引用 `__FUNCTION__`（以及 C99 的 `__func__`、
// C++ 的 `__PRETTY_FUNCTION__`）。这三个是**编译期函数名内在常量**。
//
// C 前端 `src/parser.rs`（TokKind::Ident 分支）早已把它们折叠成当前函数名的
// 字符串字面量; 但 **C++ native 路径**（`src/cpp/sema.rs::build_expr` 的
// `CppExpr::Ident`）没有对应处理 → 走 `lookup_unqualified` 落空 →
// `undeclared identifier: __FUNCTION__`。
//
// 修法 (与 C 前端同一真源, 最小 blast radius): `CppExpr::Ident` 开头拦截
// `__func__`/`__FUNCTION__`/`__PRETTY_FUNCTION__`, 折叠为
// `HirExprKind::StringLiteral(所在函数名)` (类型 `const char*`)。函数名取自
// `current_fn_sym`(函数体构建期间由 `build_function` 设定) 的符号 `name`——
// 对自由函数与成员/静态成员函数, GCC 的 `__func__`/`__FUNCTION__` 都是**裸名**
// (方法 `Widget::render` → "render"), 与符号登记名一致。`__PRETTY_FUNCTION__`
// 真值是完整签名 (ABI 相关), 但 L0 只需其解析为 `const char*` 使编译通过,
// 且本夹具只对其取非空判定, 不比精确内容。
//
// 注: 刻意不打印 `__FILE__`/`__LINE__` (路径/行号随编译环境而变, 不利于逐行
// 比对); 也不经函数指针间接调用、不用局部聚合 brace 初始化 (避开 D23)。
#include <cstdio>

// 模拟 libcpp system.h 的 fancy_abort: 只回显函数名参数, 不真的 abort。
static const char *abort_probe(const char *fn) { return fn; }
#define ASSERT_FN() abort_probe(__FUNCTION__)

struct Widget {
    // 成员函数: __func__ / __FUNCTION__ 都是裸方法名。
    const char *render(int k) {
        if (k) return ASSERT_FN();
        return __func__;
    }
    // 静态成员函数同理。(带一个形参以避开正交的 D29: 零参静态成员调用被误判需 this)
    static const char *stat(int) { return __FUNCTION__; }
};

// 自由函数: __func__ 与 __FUNCTION__ 值相同。
const char *freestanding() { return __func__; }

int main() {
    Widget w;
    printf("free=%s\n", freestanding());          // "freestanding"
    printf("method=%s\n", w.render(0));           // "render"  (via __func__)
    printf("method_assert=%s\n", w.render(1));    // "render"  (via __FUNCTION__ in macro)
    printf("static=%s\n", Widget::stat(0));      // "stat"
    printf("pretty_nonempty=%d\n", __PRETTY_FUNCTION__[0] != '\0' ? 1 : 0); // 1
    return 0;
}
