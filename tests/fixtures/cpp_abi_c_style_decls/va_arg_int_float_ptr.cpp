// va_arg_int_float_ptr.cpp — C++ native 后端 `__builtin_va_arg` 端到端夹具 (缺陷 B3)
//
// 这条链路的价值在于**压两轴**（项目已有 va_arg ABI 陷阱记忆）:
//   - 字节来源轴: 参数到底取自寄存器保存区 (gp/fp) 还是溢出区 (overflow_arg_area);
//   - 值表示轴: 取到的字节按什么类型/宽度/符号解释 (char 提升成 int、long double
//     占 16 字节、__int128 按 16 字节对齐等)。
// 任一轴错位, 后面的参数会整串偏移, 表现为"前几个对、越往后越错"。
//
// B3 的原始症状: `__builtin_va_arg(ap, T)` 的第二个实参位置放的是**类型**,
// native parser 按表达式解析直接失败, 于是整条语句降级成 OpaqueStmt —— 任何含
// `<stdarg.h>` 变参函数体的 TU 都编不出来 (libcpp 的硬门)。
//
// 所有观察值都靠 printf 自己打出来, 不用退出码编码, 否则"算错但没触发断言"
// 会被放过 (夹具约定: 观察值自己打印, 不用退出码编码)。
// 两边的 `<stdarg.h>` 本质就是下面这组 GCC 内建名的宏包装。这里手写而不是
// `#include <cstdarg>`: dcc 的标准库头集合目前没有 `cstdarg`/`stdarg.h`
// (那是 Step 6/8 的独立缺口), 而内建名在 g++ 里同样合法, 于是夹具能与
// libcpp 里 `va_list` / `__builtin_va_list` 的实际用法同形。
typedef __builtin_va_list va_list;
#define va_start(ap, last) __builtin_va_start(ap, last)
#define va_arg(ap, T) __builtin_va_arg(ap, T)
#define va_copy(dst, src) __builtin_va_copy(dst, src)
#define va_end(ap) __builtin_va_end(ap)
#include <cstdio>
#include <cstring>

struct Pair {
    int a;
    long b;
};

// 把任意类型按原始字节拆开: 避免用 `__int128` 的移位/除法这类前端未必支持的
// 运算去验证 va_arg —— 夹具要压的是取参 ABI, 不是算术。
static void dump16(const char *tag, const void *p) {
    unsigned char bytes[16];
    memcpy(bytes, p, 16);
    unsigned long long lo, hi;
    memcpy(&lo, bytes, 8);
    memcpy(&hi, bytes + 8, 8);
    printf("%s lo=%llu hi=%llu\n", tag, lo, hi);
}

// 1) 整数 / 浮点 / 指针 / 结构体 / long double / __int128 混合取参。
//    顺序刻意交错 (gp 与 fp 寄存器类交替消耗), 这样任一侧的游标算错都会串位。
void consume_mixed(int n, ...) {
    va_list ap;
    va_start(ap, n);
    long total = 0;
    for (int i = 0; i < n; i++) {
        total += va_arg(ap, int);
    }
    printf("int_sum=%ld\n", total);
    double d = va_arg(ap, double);
    printf("double=%.4f\n", d);
    int small = va_arg(ap, int); // char 按 int 宽度提升后取出
    printf("promoted_char=%d\n", small);
    char *p = va_arg(ap, char *);
    printf("ptr_is_abc=%d\n", p && p[0] == 'a' && p[1] == 'b' && p[2] == 'c');
    Pair q = va_arg(ap, Pair);
    printf("pair=%d/%ld\n", q.a, q.b);
    long double ld = va_arg(ap, long double);
    printf("long_double=%.4Lf\n", ld);
    __int128 w = va_arg(ap, __int128);
    dump16("int128", &w);
    double fs = va_arg(ap, double); // 实参 `2.5f` 经 `...` 提升成 double ([expr.call]/7)
    printf("float=%.3f\n", fs);
    long lastn = va_arg(ap, long);
    printf("last_long=%ld\n", lastn);
    va_end(ap);
}

// 2) 跨函数传 `va_list *`: 被调函数继续从同一个游标取参。
//    这压的是"游标是内存对象、可被别的功能推进"这条语义 (SysV 下 va_list 是数组,
//    退化成指针后两边的 ap 必须是同一块存储)。
//    这里只取 int: 若游标错位, 读回来的会是别的整型参数的值 (仍确定可复现),
//    而如果混着指针读, 打印出来就是随 ASLR 变化的地址低位, 夹具本身会变得不稳定。
void take_two_more(va_list *ap) {
    // 必须分两条语句取: 同一个函数调用里两个 `va_arg` 的求值顺序是**未指定**的
    // ([expr]/8), g++ 从右往左取会打印成 "400/300", 夹具就会依赖调用约定而非取参 ABI。
    int first = va_arg(*ap, int);
    int second = va_arg(*ap, int);
    printf("via_ptr=%d/%d\n", first, second);
}

void forward_from_here(int marker, ...) {
    va_list ap;
    va_start(ap, marker);
    printf("marker=%d\n", marker);
    printf("before_copy=%d\n", va_arg(ap, int));
    va_list ap2;
    va_copy(ap2, ap);
    printf("copied=%d\n", va_arg(ap2, int));   // 副本独立推进
    printf("orig_after_copy=%d\n", va_arg(ap, int)); // 原游标不受副本影响
    take_two_more(&ap);
    va_end(ap2);
    va_end(ap);
}

// 3) 溢出区路径: 参数数量超过可变寄存器 (gp>6 + fp>8) 后必须走栈。
long consume_many(int count, ...) {
    va_list ap;
    va_start(ap, count);
    long acc = 0;
    for (int i = 0; i < count; i++) {
        acc += va_arg(ap, long);
    }
    va_end(ap);
    return acc;
}

int main() {
    // 用命名变量而不是 `Pair{7, 800}` 传结构体: 后者是「花括号初始化式经 `...`
    // 传值」这一独立缺陷 (dcc 报 `identifier 'Pair' is not a value`), 与 va_arg
    // 本身无关, 混在一起会让失败归因失真。
    Pair passed;
    passed.a = 7;
    passed.b = 800;
    consume_mixed(
        3,
        10, 20, 30, // int x3
        3.5,        // double
        (int)'Z',   // char 提升
        (char *)"abc",
        passed,
        (long double)1.0L / 3.0L,
        (__int128)1234567890123LL,
        2.5f,
        999L);

    // 300/400 留给 take_two_more 经 `va_list *` 继续取: 参数若已耗尽,
    // 读回来的就是残留字节 (实现相关的 UB), 夹具会不稳定, 所以这里刻意备足。
    forward_from_here(42, 100, 200, 300, 400);

    // 20 个 long: 前 6 个走寄存器, 其余落溢出区。
    printf("many=%ld\n",
        consume_many(20, 1L, 2L, 3L, 4L, 5L, 6L, 7L, 8L, 9L, 10L, 11L, 12L, 13L, 14L, 15L,
            16L, 17L, 18L, 19L, 20L));
    return 0;
}
