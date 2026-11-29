// 缺陷 (libcpp probe: 顶层 `static bool fn(iconv_t cd ATTRIBUTE_UNUSED, ...)`
// 因**形参名之后带 GNU `__attribute__((...))` 尾缀**整条函数声明降级 `Opaque`,
// charset.cc 首错——D26 解除 conversion_loop 后 charset 下沉到的下一站):
//
// GCC libcpp `charset.cc::convert_no_conversion` (line 610):
//     static bool
//     convert_no_conversion (iconv_t cd ATTRIBUTE_UNUSED,
//                            const uchar *from, size_t flen, struct _cpp_strbuf *to)
// `ATTRIBUTE_UNUSED` 展开为 `__attribute__((__unused__))`, 出现在**形参名之后**。
//
// `src/cpp/parser.rs::parse_param_list` 的非函数指针形参分支解析完
// 类型 → 名字 → 数组后缀后, 直接 `params.push(...)`; 它**不消化**形参层的
// GNU attribute 尾缀。于是 `cd __attribute__((__unused__))` 在 push 完 `cd` 后,
// 循环下一迭代撞 `__attribute__` (它是个普通 Ident token, 不是 `,`/`)`) →
// 被 `parse_mangle_type` 当成类型误吞 → 整条形参表 Err → 冒泡顶层容错降级
// `CppDecl::Opaque` → sema `unsupported opaque declaration`。
// (注: 返回类型独占一行 `static bool`\n`name(...)` 本身**不是**阻塞, bisect
//  确认删去该 attribute 后 multiline 形状照常通过。)
//
// 修法 (与 free-fn / global-var 声明符路径同一真源, 最小 blast radius):
// `parse_param_list` 在解析完形参名/数组后缀、`params.push` 之前调用既有的
// `skip_gnu_suffixes`——它已能循环吞掉连续多组 `__attribute__((...))` /
// `__asm__(...)` 尾缀 (按括号 depth 原文移除, 不参与语义)。
//
// 注: 本夹具刻意用**逐元素赋值**的裸数组 + 非空调用 (而非 `struct S s={..}`
// 局部聚合 brace 初始化), 以避开与之正交的 D23 缺口; 也不经函数指针间接调用。
#include <cstdio>

typedef unsigned long size_t;
typedef unsigned char uchar;

// 单个形参名后带 __attribute__((__unused__)) (charset.cc convert_no_conversion 形状)。
static bool
conv(int cd __attribute__((__unused__)), const uchar *from, size_t flen) {
    return from != 0 && flen > 0;
}
// 连续多组尾缀属性 (验证 skip_gnu_suffixes 的循环把两组都吞掉)。
static int
pick(int a __attribute__((__unused__)) __attribute__((__unused__)), int b) {
    return b * 10;
}

int main() {
    uchar data[2];
    data[0] = 1;
    data[1] = 2;
    printf("r1=%d\n", conv(0, data, 2) ? 1 : 0); // from!=0 && flen>0 -> 1
    printf("r2=%d\n", conv(5, 0, 0) ? 1 : 0);    // from==0 -> 0
    printf("r3=%d\n", pick(99, 7));              // 7*10 -> 70
    return 0;
}
