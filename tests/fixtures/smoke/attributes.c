// 测试预处理器第二轮增强 (期望返回 30)

// 1. __attribute__ 剥离
__attribute__((unused)) int foo(void) {
    return 10;
}

// 2. __has_attribute (应返回 0)
#if __has_attribute(packed)
int bad1 = 999;
#endif

// 3. likely 展开为 (x)
//
// `likely`/`unlikely` 不是 ISO C 也不是 GCC 的预定义宏：它们由使用方头文件
// 自己定义（内核 include/linux/compiler.h）。dcc 曾无条件预定义，会污染用户
// 命名空间（用户自己的 `void unlikely(void)` 被当成宏），已随 72a1d65b 删除。
// 本夹具因此自带定义，保留「条件提示不影响求值」的原意。
#define likely(x) (x)
int bar(int x) {
    if (likely(x)) return x;
    return 0;
}

int main(void) {
    int r = 0;
    r += foo();
    r += bar(10);
    r += bar(10);
    return r;
}
