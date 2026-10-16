// 缺陷 (libcpp probe: `pch.cc` 编译期栈溢出崩溃 + `goto` 清理体静默丢失):
//
// `lower_goto` 为前向引用创建的占位标签块 `label_<L>` 终态是默认的
// `Terminator::Unreachable`。而每个外层构造的「隐式落通」修补
// (`lower_if`/`lower_while`/`lower_do_while`/`lower_for` 的
// `unreachable_blocks()` 环) 会把**任何新增的** `Unreachable` 块改写成
// `Jump(落点)`。于是 `for (;;) { if (..) goto fail; } … fail: …` 里的
// `label_fail` 拿到一条指回循环的边 → **不可归约环** (`label_fail` 不被
// 环入口支配, `is_back_edge`/`is_cycle_entry` 都不成立), SSA 重建的
// `rebuild_bb` 在循环内模式不做 visited 记账 → 无限自递归直至
// `fatal runtime error: stack overflow` (实测 pch.cc `cpp_valid_state`,
// 256MB 栈仍溢出)。
//
// 同一根因的第二条症状: 函数体 compound 一见当前块被终结就 `break`,
// 所以 GCC 无处不在的 `… goto error; return 0;  error: …` 收尾形态里
// `error:` 的语句体**整块被丢掉**, 占位块成为空壳 (goto 落进零指令块)。
//
// 修法 (对齐 C 侧 `src/ssa.rs::Stmt::Goto`/`Stmt::Label` 既有模型):
// 1. `pending_label_blocks`: 占位标签块在 `lower_label` 接管前排除在
//    `unreachable_blocks()` 之外 (与 `eh_owned_blocks` 同构) → 不再产生回边。
// 2. compound 在当前块被终结**且仍有待落地标签**时, 分流到无人跳转的
//    `<bb>.dead` 块继续降级 → 标签体能被接回来。
// 3. `lower_label` 只在当前块仍是 `Unreachable` 时才连边, 否则会把
//    `return 0;` 的终态覆盖成跳板。
//
// 本夹具断言**运行期**语义 (逐值 printf, 与 g++ 真值比对), 覆盖:
// 循环内前向 goto → 循环后标签 (且标签在 `return` 之后)、标签链落通、
// 同层前向/后向 goto、goto 跳出嵌套 if、清理体里的变量读取。
#include <cstdio>

static int g_marker = 0;

// pch.cc `cpp_valid_state` 形态: 循环内 goto, 标签在循环与 `return` 之后。
static int valid_state(unsigned n, void *buf) {
    for (;;) {
        if (n == 0)
            goto fail;
        if (n == 7) {
            if (buf)
                goto fail;
        }
        if (n > 40)
            return 40;
        n--;
    }
    return 0;
fail:
    g_marker = 99;
    return 1;
}

// GCC 清理链形态: 多个标签互相落通, 每个只多做一步清理。
static int open_chain(int mode) {
    int a = -1, b = -1, c = -1;
    a = mode + 1;
    if (a > 2)
        goto fail_a;
    b = mode + 2;
    if (b > 5)
        goto fail_b;
    c = mode + 3;
    if (c > 9)
        goto fail_c;
    return a * 100 + b * 10 + c;
fail_c:
    c = -1;
fail_b:
    b = -1;
fail_a:
    if (a != -1)
        a = -1;
    return -1;
}

// 同层前向 goto (`continue` 的手工写法) 与后向 goto。
static int scan(int m) {
    int total = 0;
    int i = 0;
loop:
    if (i >= m)
        goto done;
    if (i % 3 == 0) {
        i++;
        goto loop;
    }
    total += i;
    i++;
    goto loop;
done:
    return total;
}

// goto 跳出嵌套 if/while, 清理体读取 goto 之前赋值的变量。
static int escape_nested(int seed) {
    int acc = seed;
    int step = 0;
    while (step < 10) {
        step++;
        acc += step;
        if (acc > 20) {
            if (step > 3)
                goto bail;
        }
    }
    return acc;
bail:
    g_marker += acc;
    return -acc;
}

// 前向 goto 落在**同一个循环体内**的标签 (GCC 的 `goto next;` … `next: ;` 惯用法)。
static int hop_inside(int n) {
    int total = 0;
    for (int i = 0; i < n; i++) {
        if (i % 2 == 0)
            goto next;
        total += i;
    next:
        total += 10;
    }
    return total;
}

// 后向 goto **进入**循环 (从循环外跳进循环体), 再跳出去。
static int enter_loop(int n) {
    int s = 0;
    if (n > 2)
        goto enter;
    s = 100;
    goto out;
enter:
    for (int i = 0; i < n; i++)
        s += i;
out:
    return s;
}

// goto 跳出 switch (含 case 落通)。
static int out_of_switch(int k) {
    int r = 0;
    switch (k) {
    case 1:
        r += 1;
        goto done;
    case 2:
        r += 2;
    default:
        r += 99;
    }
    r += 1000;
done:
    return r;
}

int main() {
    printf("vs0=%d\n", valid_state(0, (void *)0));
    printf("vs1=%d\n", valid_state(5, (void *)0));
    printf("vs2=%d\n", valid_state(7, (void *)1));
    printf("vs3=%d\n", valid_state(50, (void *)0));
    printf("marker=%d\n", g_marker);

    printf("oc0=%d\n", open_chain(0));
    printf("oc1=%d\n", open_chain(2));
    printf("oc2=%d\n", open_chain(4));
    printf("oc3=%d\n", open_chain(7));

    printf("scan0=%d\n", scan(0));
    printf("scan1=%d\n", scan(10));
    printf("scan2=%d\n", scan(1));

    printf("en0=%d\n", escape_nested(0));
    printf("en1=%d\n", escape_nested(18));
    printf("marker2=%d\n", g_marker);

    printf("hop=%d\n", hop_inside(5));
    printf("enter=%d\n", enter_loop(4));
    printf("enter2=%d\n", enter_loop(1));
    printf("os1=%d\n", out_of_switch(1));
    printf("os2=%d\n", out_of_switch(2));
    return 0;
}
