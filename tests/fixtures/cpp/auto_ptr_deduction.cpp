// auto_ptr_deduction.cpp —— **D69: 带指针 declarator 的 `auto` 类型推导** ([dcl.type.auto.deduct])
//
// GCC/libstdc++ 惯写 `auto *p = expr;` / `auto **q = expr;` (libcpp `init.cc` 首错
// 即此形)。parser 把这类声明编码成 `Pointer(..Pointer(Auto)..)` —— **Auto 是叶子**,
// 而此前 sema 的 auto 推导臂只 match **顶层裸** `MangleType::Auto`, 于是这类形态落到
// `convert_type`, 递归进指针内层撞上 Auto 叶子 → `unsupported type: Auto`。
//
// 修复: 对「k 层 Pointer 包裹 Auto 叶子」的 declarator, 按 [dcl.type.auto.deduct]
// 从 init 类型推导 —— 先对 init 类型做数组→指针 decay, 要求 decay 后至少 k 层连续
// 指针, 剥 k 层得 T 再把同样的 k 层套回 T 恰等于 decay(init) 即变量类型; 层数不足
// (非指针初值配 `auto *`) 保持**干净拒绝**, 绝不静默给错类型。
//
// 与既有 `auto_deduction.cpp` 分工: 后者测**值 auto** (`auto c = get_count()` /
// `new`/成员/`sizeof`), 本夹具专测**指针修饰 auto**。每个 auto 变量的推导类型都经
// 实际解引用 / 成员访问参与最终取值, 若推导错成非指针或错类型, 解引用会编不过或值
// 不符。反护栏 (`auto *p = 3` 非指针初值须被拒) 见 sema 单测, 不放此处 (它无法编过)。
#include <cstdio>

int arr[4] = {7, 8, 9, 10};

struct P {
    int m;
};

// 形 1: 值 auto (既有能力) —— 反护栏证明 D69 未把它改坏。
int val_auto() {
    auto x = 3;
    return x; // x: int
}

// 形 2: `auto *p = 数组名` (数组 decay 成元素指针)。
int ptr_auto_decay() {
    auto *p = arr;
    return *p + *(p + 2); // p: int*, 7 + 9 = 16
}

// 形 3: `auto *r = 指针变量` 与 `auto *s = &对象` (指针初值 / 取地址)。
int ptr_auto_init() {
    int v = 11;
    int *vp = &v;
    auto *r = vp; // r: int*
    auto *s = &v; // s: int*
    return *r + *s; // 22
}

// 形 4: 多指针 `auto **q = vpp` (k=2)。
int multi_ptr_auto() {
    int v = 5;
    int *vp = &v;
    int **vpp = &vp;
    auto **q = vpp; // q: int**
    return **q;     // 5
}

// 形 5: 指向类对象的 `auto *pp`, 经 `->` 成员访问验证推导出的确是 P*。
int class_ptr_auto() {
    P p;      // 默认初始化的 POD (避开聚合 brace-init, 那会触发与本站无关的 ctor 符号问题)
    p.m = 40;
    auto *pp = &p; // pp: P*
    return pp->m;  // 40
}

int main() {
    int r = val_auto() + ptr_auto_decay() + ptr_auto_init() + multi_ptr_auto() + class_ptr_auto();
    // 3 + 16 + 22 + 5 + 40 = 86
    printf("res=%d\n", r);
    return (r == 86) ? 0 : 1;
}
