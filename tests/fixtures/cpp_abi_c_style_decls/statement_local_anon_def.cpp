// 语句作用域的**匿名**内联聚合/枚举定义 + 尾随实例声明符 (D43, 即 D32 子形状 (i))。
//
// 真实触发点 (GCC libcpp):
//   expr.cc:570   `enum {NOT_FLOAT = 0, AFTER_POINT, AFTER_EXPON} float_flag;`
//   lex.cc:482    `union { vc v; unsigned long l[...]; } u;`  (成员经 `u.v` / `u.l[i]` 用)
// 修复前整条语句降级 `unsupported statement kind: OpaqueStmt(" {NOT_FLOAT = …")`,
// 因为 `is_local_var_decl_start` 在 tag 关键字后不跳 `{...}` 体就看下一个 token
// 是否为实例名, 判据落空 → 走表达式路径 → 语句容错吞掉整条声明。
//
// 本夹具只覆盖**匿名**形态: 具名 (`enum Phase {…} phase = PHASE_PREFIX;`) 本轮刻意
// 不收 (见 parser.rs `at_local_inline_aggr_def` 注释), 它今天仍是干净拒绝。
// 同理, 局部聚合/数组的 **brace 初值**属正交缺陷 D23 (未物化, 读到垃圾), 故下面
// 一律逐字段赋值; printf 实参里凡有副作用的调用都先落成变量, 消除未定序。
#include <cstdio>

struct Host {
    int n;
    int m;
};

class Runner {
public:
    Runner() : calls(0) {}
    // 方法体内同样能前置登记 (定义被 hoist 到文件作用域, 名字唯一)
    int mode(int k) {
        enum {MODE_OFF, MODE_LOW, MODE_HIGH} chosen;
        chosen = MODE_OFF;
        if (k > 0) chosen = MODE_LOW;
        if (k > 9) chosen = MODE_HIGH;
        calls++;
        return (int)chosen;
    }
    int calls;
};

// expr.cc:570 的真实形状
static int classify(int k) {
    enum {NOT_FLOAT = 0, AFTER_POINT, AFTER_EXPON} float_flag;
    float_flag = NOT_FLOAT;
    if (k == 1) float_flag = AFTER_POINT;
    if (k == 2) float_flag = AFTER_EXPON;
    return (int)float_flag;
}

// 匿名 enum + 多声明符 + 标量初值 + 枚举量参与常量运算
static int bounds() {
    enum {LO = 1, MID = 5, HI = 9} a = LO, b = HI;
    int delta = HI - LO;
    int half = MID / 2;                       // 整数除法, 真值 2
    return a + b + delta + half + (int)sizeof(a);
}

// 枚举量在常量表达式语境: switch 的 case 标签 ([stmt.switch]/2 要求整型常量表达式)
static int as_case(int k) {
    enum {CASE_A = 10, CASE_B = 20} probe = CASE_B;
    switch ((int)probe) {
    case CASE_A: return 1;
    case CASE_B: return 2 + k;
    default: return 0;
    }
}

// lex.cc:482 的形状: 匿名 union + 尾随实例, 成员经 `u.xxx` 取用
static int punned(int which) {
    union { unsigned int int_no; long offset; } u;
    u.offset = 0;                             // 先整体写满, 不读未初始化存储
    if (which) u.int_no = 7; else u.offset = 8L;
    return (int)u.int_no + (int)(u.offset % 100);
}

// 匿名 struct + 数组成员 + 指针声明符 + sizeof (布局必须由内联定义登记才能算对)
static int layout(Host *hp) {
    struct { int a; int b; int hist[3]; unsigned char c; } box, *bp;
    box.a = 1; box.b = 2;
    box.hist[0] = 10; box.hist[1] = 20; box.hist[2] = 30;
    box.c = 250;
    bp = &box;
    hp->n = box.a + bp->b;
    hp->m = box.hist[2] + (int)box.c;
    return hp->n + hp->m + (int)sizeof(box) + (int)sizeof(bp);
}

// 护栏: 文件作用域枚举与语句内匿名枚举并存, 名字互不干扰
enum global_kind { GK_A = 3, GK_B = 4 };
static int mixed(int k) {
    enum {LOCAL_A = 100} local = LOCAL_A;
    return local + GK_A + GK_B + k;
}

int main() {
    printf("classify=%d,%d,%d\n", classify(0), classify(1), classify(2));

    printf("bounds=%d\n", bounds());
    printf("case=%d\n", as_case(1));

    int p0 = punned(0);
    int p1 = punned(1);
    printf("punned=%d,%d\n", p0, p1);

    Host h;
    h.n = 0; h.m = 0;                         // 避开正交 D23: 局部聚合 brace 初值
    int r = layout(&h);
    printf("layout=%d n=%d m=%d\n", r, h.n, h.m);

    Runner run;
    int m0 = run.mode(0);
    int m5 = run.mode(5);
    int m50 = run.mode(50);
    printf("mode=%d,%d,%d calls=%d\n", m0, m5, m50, run.calls);

    printf("mixed=%d\n", mixed(2));
    return 0;
}
