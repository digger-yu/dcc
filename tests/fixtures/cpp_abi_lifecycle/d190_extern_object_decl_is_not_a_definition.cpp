// D190 [basic.def]/2 + [basic.link]: `extern` 的对象声明**不是定义**，而命名作用域
// 的对象定义是**外部链接的强符号** —— 这两条过去在 C++ 原生前端都没带。
//
// 实测修前：`extern int ee;` 与 glibc `<stdio.h>`:154 的 `extern FILE *stdout;` 都被
// 发成本 TU 的一份 `.bss` 定义（`nm` 里是小写 `b`），于是
//   * `fprintf(stderr, ...)` 拿到的是那份 NULL，`__vfprintf_internal` 当场段错误
//     （rc=139，而编译与链接都 rc=0 —— 台账 §0.3 里最难发现的一类）；
//   * 另一个 TU 里 `int g = 5;` 永远接不上，本 TU 读自己那份 0（跨 TU 全局静默错值）。
// 第一次只翻定义侧（把绑定交给 `CxxSymbol::linkage`）是不够的：引用侧还会替引用者
// 懒分配一份本地 `.bss`，同一个变量在一个程序里出现「定义侧 `D` + 另一份定义」⇒ 装载期
// abort。本站声明与定义两侧一起翻，判据各只有一份：`is_extern_decl`（符号上）与
// 「本 TU 有没有初值」（`global_var_inits`）。
//
// 每一格都同时压一个**值**与一个**符号形状**（形状由
// `cpp_extern_object_declaration_is_a_reference_not_a_definition` 用 `nm` 逐名判）：
// `A`/`B` 两格要求「先声明后定义」与「先定义后声明」在同一条真源下同形（书写次序
// 不该改变结论）；`D` 格压内部链接（`static` 写的对象仍是本 TU 私有的定义）；
// `F` 格是这条站最响的那一处 —— 修前它是 rc=139。
#include <cstdio>

extern int g_declared_then_defined;      // 声明在前
extern const int g_const_extern;

static int g_internal = 3;              // D 格: `static` 仍是本 TU 的定义

int main() {
    printf("A %d\n", g_declared_then_defined);
    printf("B %d\n", g_const_extern);
    printf("C %d\n", g_internal);
    g_internal += 1;
    printf("D %d\n", g_internal);
    // F 格: 标准流的三个对象都是 `extern FILE *` 声明。
    fprintf(stderr, "F stderr-via-libc\n");
    fflush(stderr);
    printf("E %d\n", 5);
    return 0;
}

// 定义在后（同一 TU）：本 TU 有初值 ⇒ 这一形发的是定义，不是引用。
int g_declared_then_defined = 41;
const int g_const_extern = 7;
