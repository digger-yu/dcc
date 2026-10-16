// 缺陷 (libcpp probe: 函数体内 `alloca(len + 1)` 报
// `undeclared identifier: __builtin_alloca`，charset + pch 组成的新 2-TU top-1 簇):
//
// GCC libcpp `system.h` 把 `alloca` 统一映射到编译器内建:
//     #define alloca __builtin_alloca
// 于是 `charset.h`/`pch.cc` 等 TU 里的临时缓冲分配都经 `__builtin_alloca(n)`
// 展开。它既不是普通库函数（glibc **不导出** `alloca` 符号，GCC 用**内联
// `sub rsp`** 实现栈帧调整），也不是此前已注册的 Eager 语言级内建，故
// C++ native 路径在 sema 名字查找处落空 → `undeclared identifier: __builtin_alloca`。
//
// 修法 (声明层 + 后端, 与 `__builtin_memcmp` 等同一真源表):
//   1. `src/cpp/builtin_symbols.rs` 的 `BUILTIN_SYMBOLS` 加
//      `ef("__builtin_alloca", VoidPtr, &[ULong], false, Some(VoidPtr))`
//      (Eager 前导, 使每个 native TU 都能在 sema 解析该名字) 与
//      `od("alloca", VoidPtr, &[ULong])` (OnDemand, 覆盖未定义宏的裸 `alloca`)。
//   2. 后端 `gen_builtin`（`special/builtins.rs`）对 `"__builtin_alloca" | "alloca"`
//      **内联** `sub rsp`：把大小取到 rcx、`(n+15)&~15` 向上对齐到 16 字节、
//      `sub rsp, rcx`、返回新 `rsp` 到 dst。与 GCC 语义等价，且无需 libc 符号
//      （转发 `call alloca` 在静态/glibc 环境下会 `undefined reference to alloca`）。
//
// 注: 刻意不用局部聚合 brace 初始化 (避开正交的 D23)、不经函数指针间接调用;
// 分配后逐字节写、再逐字节读回, 值完全确定, 可逐行比对。
#include <cstdio>
#include <alloca.h>

// 经 __builtin_alloca 分配 n 字节, 填入 'A'+i 后原样读回求和。
static int fill_read_back(int n) {
    unsigned char *buf = (unsigned char *)__builtin_alloca((unsigned long)n);
    int sum = 0;
    for (int i = 0; i < n; i++) {
        buf[i] = (unsigned char)('A' + i);
    }
    for (int i = 0; i < n; i++) {
        sum += buf[i];
    }
    return sum;
}

// 裸 alloca 形 (OnDemand 声明) 同样内联分配, 写读 int 数组。
static int alloca_ints(int count) {
    int *q = (int *)alloca((unsigned long)(count * (int)sizeof(int)));
    int acc = 0;
    for (int i = 0; i < count; i++) {
        q[i] = i * i;
    }
    for (int i = 0; i < count; i++) {
        acc += q[i];
    }
    return acc;
}

// 两次独立分配互不干扰 (各自 sub rsp, 均在本帧内有效)。
static int two_allocas() {
    char *a = (char *)__builtin_alloca(4);
    char *b = (char *)__builtin_alloca(4);
    a[0] = 'x'; a[1] = 'y'; a[2] = 'z'; a[3] = '\0';
    b[0] = '1'; b[1] = '2'; b[2] = '3'; b[3] = '\0';
    return (a[0] == 'x' && a[3] == '\0' && b[0] == '1' && b[3] == '\0') ? 7 : 0;
}

int main() {
    // 'A'..'D' = 65+66+67+68 = 266
    printf("fill=%d\n", fill_read_back(4));
    // 0^2+1^2+2^2+3^2 = 0+1+4+9 = 14
    printf("ints=%d\n", alloca_ints(4));
    printf("two=%d\n", two_allocas());
    return 0;
}
