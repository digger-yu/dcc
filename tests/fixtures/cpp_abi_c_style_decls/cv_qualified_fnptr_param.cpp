// 缺陷 (libcpp probe: 顶层 `static inline <Ret> fn(... , int (*const cb)(...), ...)`
// 因**函数指针形参的 `*` 后夹 cv-qualifier** 整条声明降级 `Opaque`, charset.cc 首错):
//
// GCC libcpp `charset.cc::conversion_loop` 的形参
//     int (*const one_conversion)(iconv_conversion_struct *p, ...)
// 是「指向函数的指针」声明符, 且 `*` 与参数名之间带 `const`。
//
// `src/cpp/parser.rs::parse_param_list` 的函数指针形参分支此前写死:
//     self.bump(); // (
//     self.bump(); // *
//     let name = self.expect_ident()...
// 即假定 `(` 后**恰好**一个 `*` 紧跟名字。于是 `(*const one_conversion)`:
// expect_ident 撞上 `const` → 整条形参表解析 Err → 冒泡到顶层容错降级
// `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration`。
// (对比: 类内同形 `parse_member_fnptr` 早已用 `Star|KwConst|KwVolatile`
// 循环消化 `*` 后的 cv-qualifier; 只有**参数表**这条路径漏了。)
//
// 修法 (与类内同形同一真源, 最小 blast radius): `(` 之后改成循环, 同时跳过
// `Star` 与 cv-qualifier, 直到遇见参数名。cv-qualifier 在 C++ lexer 下可能是
// `CppTok::Kw(CppKw::Const/Volatile)` **或** `CppTok::C(Tok{kind:KwConst/KwVolatile})`
// 双 token 形态 (参 `parse_mangle_type` 注释), 两者都跳。
//
// 注: 早期版本因为 dcc native codegen 不支持**经函数指针的间接调用**而刻意**不**
// 调用指针本身, 只在形参内做非空指针比较。那条缺口已作为 D40 修掉
// (`src/cpp/lower_ir.rs` 新增 `HirCallee::Indirect` 臂 + `src/cpp/sema.rs`
// `CxxType::callee_return_type()`), 本夹具因此升级为**真的调用** `cb(x)` ——
// 这样同时验证「带 cv-qualifier 的函数指针形参」被登记成真正可用的指针类型
// (旧路径下若类型塔塌成返回类型, 调用点连返回值都拿不到)。
#include <cstdio>

typedef int (*Converter)(int);

int tripler(int x) { return x * 3; }
int doubler(int x) { return x * 2; }

// 函数指针形参, `*` 后带 const (charset.cc conversion_loop 形状)。
int pick_const(int (*const cb)(int), int seed) {
    return (cb != 0 ? cb(seed) : -1);
}
// `*` 后带 volatile。
int pick_volatile(int (*volatile cb)(int), int seed) {
    return (cb != 0 ? cb(seed) : -2);
}
// `*` 后带 const volatile, 且与一个普通函数指针形参混排。
int mixed(int (*const volatile a)(int), Converter b, int seed) {
    return (a != 0 ? a(seed) : 0) + (b != 0 ? b(seed) : 0);
}

int main() {
    printf("c=%d\n", pick_const(tripler, 5));   // 3*5 = 15
    printf("cn=%d\n", pick_const(0, 7));        // 空指针 → -1
    printf("v=%d\n", pick_volatile(doubler, 3)); // 2*3 = 6
    printf("vn=%d\n", pick_volatile(0, 3));      // 空指针 → -2
    printf("m=%d\n", mixed(tripler, doubler, 1)); // 3*1 + 2*1 = 5
    printf("m0=%d\n", mixed(0, 0, 2));          // 0 + 0 = 0
    return 0;
}
