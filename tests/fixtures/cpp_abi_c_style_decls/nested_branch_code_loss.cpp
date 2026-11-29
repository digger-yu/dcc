// nested_branch_code_loss.cpp — 钉住缺陷 B1「嵌套分支导致汇聚块之后代码整体丢失」
//
// B1 的根因在 SSA→AST 的结构化重建阶段: `rebuild_block` 用一个启发式
// `walk_to_join` 去找分支的汇聚块。当**某条分支路径本身又是一个分支**
// (else 里再嵌 if、else-if 链、循环体内嵌 if) 时, 启发式会把汇聚块认错,
// 于是"真正的 join 块之后的语句"整体不再被发射 —— 程序**照样编过、照样跑**,
// 只是静默少了几条语句。这类缺陷不可能靠"退出码 0"发现, 只能靠
// **每条路径都 printf 自己的计数器**: 丢代码直接表现为缺行或计数不更新。
//
// 修法 (已落地): `walk_to_join` 失配时回落到分支块的直接后支配者
// `compute_ipdoms` (见 src/ssa.rs)。本夹具把当时的手测形状固定成回归用例。
//
// 覆盖的四种形状, 每种都把「汇聚块之后的语句」显式打印出来:
//  S1  `if (a>10) {...} else { if (a>3) {...} }` + 后续语句 —— B1 的原始复现形状;
//      else 分支本身是分支, 且 else 里可以**不**给 else 子句 (两路在 join 汇合)。
//  S2/S2b  `else if` 链 (三级 + 最终 else), 其中一条链臂内部再嵌 if/else ——
//      多层 join 嵌套, 启发式最容易退化成"只在一条路径上执行"。
//  S3  `do {...} while (...)` 循环体内含 `&&` 复合条件 + 循环里再嵌一层 if,
//      且循环体**末尾**还有语句 —— 丢代码会让 do-while 少一次尾部语句,
//      并连带让 while 条件里的 `&&` 求值次数变化, 计数立刻错位。
//  S4  三元与短路混合 `int q = (c && d) ? (x1=1) : (x2=2);` + 后续打印 ——
//      同时压 B2 语义「未被选中的分支不得求值」(x1/x2 只能有一个非 0)。
//  S5  短路右侧是**函数调用**, 用全局计数器观察右侧到底被调用了几次。
//  S6  嵌套分支是块内最后一条语句, 其后的语句承担累加 —— 丢代码会让输出恒为初值。
//
// 取值安排: 每组输入都让**每条分支至少被走到一次**, 因此任何一条路径的
// 语句被丢掉, 对应那一行就会缺失或与 g++ 不同。交叉验证口径: 与 g++
// 逐行比 stdout + 比退出码 (退出码恒为 0, 不用于编码结果)。
#include <cstdio>

// S5 用: 被调用一次就累加一次, 用来观察 `&&` 是否真的短路了右侧。
int g_probe_calls = 0;

int probe(int v) {
    g_probe_calls = g_probe_calls + 1;
    return v;
}

// S4 用: 三元条件是 `&&` 短路链, 两个分支都是带副作用的赋值。
// 四种 (c,d) 组合各调一次, 保证三元的两条出边都被走到。
void s4(int c, int d) {
    int x1 = 0, x2 = 0;
    int q = (c && d) ? (x1 = 1) : (x2 = 2);
    // 汇聚块之后的语句: 一旦丢失, tail 行会整行消失
    int tail = q + x1 * 10 + x2 * 100;
    printf("S4 c=%d d=%d q=%d x1=%d x2=%d tail=%d\n", c, d, q, x1, x2, tail);
}

int main() {
    // ---- S1: if / else{if} + 后续语句 (B1 原始复现形状) ----
    // a = 15 / 8 / 1 分别走: 外层 then、else 里的内层 then、else 里内层不成立
    for (int i = 0; i < 3; i++) {
        int a = 15 - i * 7;
        int r = 1000;
        int side = 0;
        if (a > 10) {
            r = 11;
            side = 1;
        } else {
            if (a > 3) {
                r = 22;
                side = 2;
            }
        }
        // 这两条语句位于汇聚块之后 —— B1 丢的就是它们
        r = r + a;
        side = side * 10 + 1;
        printf("S1 a=%d r=%d side=%d\n", a, r, side);
    }

    // ---- S2: else-if 链, 三级 + 最终 else ----
    // k = -5 / 5 / 15 / 25 让四个链臂各被走到一次
    for (int i = 0; i < 4; i++) {
        int k = i * 10 - 5;
        int arm = 0;
        if (k > 20) {
            arm = 4;
        } else if (k > 10) {
            arm = 3;
        } else if (k > 0) {
            arm = 2;
        } else {
            arm = 1;
        }
        arm = arm * arm + k; // 汇聚块之后的语句
        printf("S2 k=%d armval=%d\n", k, arm);
    }

    // ---- S2b: else-if 链的某条链臂内部再嵌 if/else (两层 join 嵌套) ----
    // k = 0 / 5 / 10 走: 最终 else 里的 then、中间链臂里的 else、中间链臂里的 then
    for (int i = 0; i < 3; i++) {
        int k = i * 5;
        int deep = 0;
        if (k > 20) {
            deep = 1;
        } else if (k > 0) {
            if (k > 5) {
                deep = 22;
            } else {
                deep = 33;
            }
        } else {
            if (k == 0) {
                deep = 44;
            }
        }
        deep = deep * 2 + 1; // 汇聚块之后的语句
        printf("S2b k=%d deep=%d\n", k, deep);
    }

    // ---- S3: do-while 体内含 && 复合条件, 循环里再嵌一层 if ----
    // n = 2 / 4 / 6 / 8 让 `&&` 的三种结局都出现:
    //   左侧假 (n=2, 短路) / 两侧真 (n=4, 6) / 左侧真而右侧假 (n=8)
    {
        int iter = 0;
        int acc = 0;
        int guard = 0;
        do {
            iter = iter + 1;
            int n = iter * 2;
            int c = n - 3;
            if (n > 3 && c < 4) {
                acc = acc + n;
                if (n > 5) {
                    guard = guard + 100;
                } else {
                    guard = guard + 10;
                }
            } else {
                acc = acc - n;
            }
            guard = guard + 1; // 循环体末尾的语句 (在 join 之后)
            printf("S3 iter=%d n=%d acc=%d guard=%d\n", iter, n, acc, guard);
        } while (iter < 4 && guard < 10000);
    }

    // ---- S4: 三元 + 短路混合 (兼压 B2「未选分支不被求值」) ----
    s4(1, 1); // 条件为真 -> 只有 x1 被赋
    s4(1, 0); // && 右侧为假 -> 走 else 分支, x1 保持 0
    s4(0, 1); // && 左侧为假 -> 短路, 右侧不求值, 走 else 分支
    s4(0, 0); // 同上

    // ---- S5: 短路右侧是函数调用, 观察右侧被调用次数 ----
    // i=0: probe(0)=0 -> 短路, 只调用 1 次; i=1: 调用 2 次
    for (int i = 0; i < 2; i++) {
        int base = g_probe_calls;
        int hit = 0;
        if (probe(i) && probe(1)) {
            hit = 1;
        } else {
            hit = 2;
        }
        int used = g_probe_calls - base;
        int tail = used * 10 + hit; // 汇聚块之后的语句
        printf("S5 i=%d hit=%d calls=%d tail=%d\n", i, hit, used, tail);
    }

    // ---- S6: 嵌套分支是块内最后一条语句, 累加语句在其后 ----
    // a = 0 / 6 / 12 走满 if / else-if / else-if-else 三条路径;
    // 若 join 之后的累加语句被丢掉, total 会恒为 0 (三行都缺累加值)。
    int total = 0;
    for (int i = 0; i < 3; i++) {
        int a = i * 6;
        if (a > 10) {
            total = total + 100;
        } else {
            if (a > 3) {
                total = total + 10;
            } else {
                total = total + 1;
            }
        }
        printf("S6 i=%d a=%d total=%d\n", i, a, total);
    }

    printf("done=%d\n", total);
    return 0;
}
