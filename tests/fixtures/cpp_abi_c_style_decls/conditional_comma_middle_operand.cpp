// 缺陷: native C++ parser 的三元 `?:` **中间操作数**不接受逗号运算符 (D54)。
//
// 真实源码形状 (libcpp `files.cc:1817` 的 `gcc_assert`, 展开自 `system.h:408`):
//     ((void)(!(EXPR) ? fancy_abort (__FILE__, __LINE__, __FUNCTION__), 0 : 0))
// 按 [expr.cond] 三元的文法是 `logical-OR ? expression : conditional-expression`,
// 中间那个 `expression` **含逗号运算符**; C 前端 (src/parser.rs 的 Question 分支)
// 用完整表达式入口所以一直是对的, native C++ 侧 `parse_conditional` 调的是
// `parse_expr` (= assignment 层, 不含逗号), 于是停在 `,` 上报「预期 :」, 整条
// 表达式语句降级 OpaqueStmt —— libcpp 有 8/16 个 TU 使用 gcc_assert/assert。
//
// 修法 (src/cpp/parser.rs::parse_conditional): 中间操作数解析完后再消费逗号,
// 但**带前瞻护栏** —— 只在同一括号层向前能找到配对的 `:` 时才把 `,` 当运算符,
// 否则 `,` 属于外层实参表/初始化列表/声明符表的分隔符 (维持原报错)。这条护栏
// 使本改动只可能把「本来就失败的解析」变成「解析成功」, 不会改动任何已成功的解析。
//
// 夹具刻意用 `note()` 累计侧效果 (`calls = calls*10 + tag`) 而不是只打印结果值:
// 若逗号被当分隔符丢弃, 则 then 支的 `note()` 不会执行, 侧效果序列会不同 ——
// 避免「两支恰好同值」这种巧合把错解析掩盖成 SAME。
#include <stdio.h>

static int calls;

static void note (int tag)
{
    calls = calls * 10 + tag;
}

static int twice (int v)
{
    return v + v;
}

int main ()
{
    int t = 1, f = 0;

    // 1) gcc_assert 原形: 条件为真 -> then 支两支都求值, 整个三元取末值 0。
    calls = 0;
    (void)(t ? note (1), 0 : 0);
    printf ("c1_calls=%d c1_taken=%d\n", calls, t ? 1 : 0);

    // 2) 条件为假: then 支的逗号序列一个都不能求值 (短路语义)。
    calls = 0;
    (void)(f ? note (2), 0 : 0);
    printf ("c2_calls=%d\n", calls);

    // 3) 三元结果 = 逗号表达式的**末**操作数, 不是第一个。
    calls = 0;
    int v3 = t ? note (3), 7 : 9;
    printf ("c3_v=%d calls=%d\n", v3, calls);

    // 4) 多段逗号: 求值顺序按书写次序 (侧效果序列可证)。
    calls = 0;
    int v4 = t ? note (4), note (5), 41 : 42;
    printf ("c4_v=%d calls=%d\n", v4, calls);

    // 5) 嵌套三元, 逗号在内层: `a ? b ? c, d : e : f`。
    calls = 0;
    int v5 = t ? (f ? note (6), 1 : 2) : 3;
    printf ("c5_v=%d calls=%d\n", v5, calls);
    calls = 0;
    int v5b = t ? f ? note (6), 1 : 2 : 3;
    printf ("c5b_v=%d calls=%d\n", v5b, calls);

    // 6) 三元写在实参位置且 then 支含逗号: 按文法仍是**一个**实参。
    //    (侧效果 `calls` 必须在**另一条语句**里读: 同一实参表内的求值次序未指定, 那样
    //    写会得到一个 g++ 与 dcc 都有理由不同的、语义不确定的夹具。)
    calls = 0;
    int n6 = twice (t ? note (7), 11 : 12);
    printf ("c6=%d calls=%d\n", n6, calls);

    // 7) 三元写在初始化列表里: else 之后的 `,` 必须是元素分隔符 (护栏不许吞它)。
    //    等价绕行: 只读**元素个数**。本项里 `note()` 的侧效果**不能**作为观测点 ——
    //    已登记的 **D23**（native 路径局部聚合的 brace 初值从未物化）使得整个初始化列表
    //    里的表达式在 dcc 侧一次都不求值（g++ 求, dcc 不求），而 `sizeof/sizeof([0])` 由
    //    D24 的边界推导得出, 是纯解析层可观测量: 逗号若被误吞, 元素个数会变小。
    //    （初值本身也不读, 同样是为了避开 D23 的栈垃圾。）
    calls = 0;
    int arr[] = { t ? 21 : 22, 23, f ? 24 : 25 };
    printf ("c7_n=%d\n", (int) (sizeof (arr) / sizeof (arr[0])));
    int arr2[] = { t ? note (8), 21 : 22, 23, f ? note (9), 24 : 25 };
    printf ("c7b_n=%d\n", (int) (sizeof (arr2) / sizeof (arr2[0])));

    // 8) 三元写在声明符列表里: else 之后的 `,` 是声明符分隔符。
    calls = 0;
    int q = t ? note (10), 31 : 32, r = 33;
    printf ("c8=%d %d calls=%d\n", q, r, calls);

    // 9) 中间操作数本身是赋值 + 逗号 (两支都要, 覆盖 parse_expr 层之上的组合)。
    calls = 0;
    int acc = 0;
    int v9 = t ? acc = twice (3), note (11), acc : -1;
    printf ("c9=%d acc=%d calls=%d\n", v9, acc, calls);

    // 10) for 的 step 与条件里出现同族形状 (既有逗号层调用点不得被改动影响)。
    calls = 0;
    int sum = 0;
    for (int i = 0; i < 3; note (12), i = i + 1)
        sum += i;
    printf ("c10_sum=%d calls=%d\n", sum, calls);

    return 0;
}
