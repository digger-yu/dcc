// 缺陷 (D23, 静默错值类): native C++ 管线里**局部聚合对象的 brace 初始化式从未
// 被物化** —— 声明发出来后初值要么在解析层就被丢掉, 要么在降级层被当成标量
// 指针写进聚合对象, 读回的全是未初始化栈槽。
//
// 本站取证把它劈成**两个互相独立的半边** (登记原文只写了后半, 已回写订正):
//
// (α) **parser 半边** (`src/cpp/parser.rs::parse_init_declarator`): 数组声明带
//     `= {…}` 的两条分支 (定长数组 / 省略最外层边界由初值推长度) 都是
//     `self.parse_expr()?;` **只消费不建模**, 于是 `int a[3] = {10,20,30};` 在
//     AST 里是 `LocalVar { ty: Array(Int,3), name:"a", init: None }` —— 整个
//     `InitList` 节点根本不存在, 后端连「有一个初始化式」都不知道。
//     实测读回 `32768 0 462878680`。
//
// (β) **lower_ir 半边** (`src/cpp/lower_ir.rs` 的 `HirStmtKind::Decl`): 初值到达
//     了降级层 (结构体形 `struct P p = {1,2}` 的 AST 里确有 `InitList`), 但那里
//     对聚合 var 发的是 `InstKind::Cast { ty: Array/Struct, e: <列表物化出的
//     指针> }` —— 拿一个地址去「转换」成聚合类型再写进对象, 目标存储从未被
//     真正初始化。实测该族形状 (结构体/嵌套/直接初始化) 一律 SIGSEGV。
//
// 修法 (两处各自窄门控, sema / ssa / codegen 一行未动):
//   (α) 数组分支把**纯列表**初值挂进 `declarator.init`; 字符串初值 (`char s[]
//       = "abc"`, 要按解码字节序物化) 与 `static` 局部数组 (存储不在栈帧上,
//       就地物化的写点与读点会分家) **仍不建模**, 行为逐字不变。
//   (β) `Decl` 新增一条就地物化路径: `AddrOf(var)` + 按布局层偏移做指针算术 +
//       **逐叶子标量 `Store`** (数组用 `IndexStore` 等价的定步长算术, 结构体用
//       `ClassAbi::fields[i].offset` 作单一真源)。任何「不敢写」的判定都在发射
//       第一条 Store **之前**完成, 不留半写状态。被门控拒掉的形状退回原路径。
//
// 门控 (纯机械可判, 由单测与负向探针钉住; 本夹具只包含**已接**的形状, 被拒的
// 形状仍与 g++ 不一致, 写进来只会把夹具变成无效对照): 有基类 / 虚基类 / 需要 vptr 的类、
// union、**任何存在构造函数符号的类** (非 [dcl.init.aggr] 意义上的聚合, 按位置
// 写成员会静默盖掉构造结果 —— 实测 `struct ND{ND():v(7){} int v;}` 嵌在
// `struct H{ND m; int t;} h = {{},5};` 里时误写得 `0 5`, g++ 是 `7 5`)、
// VLA / 未知边界、元素多于子对象、**brace elision** (`struct S{int a[3];} s =
// {1,2,3}`: 聚合子对象位置配了标量元素)、零值形状给不出的叶子 (复数/向量等)、
// 叶子数 > 64 或嵌套深度 > 6 —— 一律不接。
//
// 夹具刻意让每个观察点都「不物化就必然不同」: 未初始化栈槽给不出这些确定的
// 数字, 而 side-effect 序列 (`note` 累加) 进一步钉住「列表被求值且**只**求值
// 一次、按书写次序」—— 若只读值不读侧效果, 重复降级或漏降级都可能看不出来。
#include <cstdio>

static int trace;

// 侧效果累加器: 十进制移位, 因此调用次序与次数都直接落在返回值上。
static int note(int tag) {
    trace = trace * 10 + tag;
    return tag;
}

// 类型全放在**文件作用域**: 本站实测把具名类定义写在函数体内
// (`int main() { struct P { int x; }; ... }`) 仍会整条降级
// `OpaqueStmt(" P { int x; int y; int z; };\n    struct")` —— 那是与本缺陷**正交**的
// 另一层缺口, 混进来只会让夹具因为别的原因编不过, 什么也钉不住。
//
// `struct Conv` + `make_conv()` 复刻 libcpp `files.cc:2846` 的真实形状
// (`cpp_converted_source res = {}; ... return res;` —— `{}` 初值 + 按值返回)。
struct P {
    int x;
    int y;
    int z;
};
struct F {
    int i;
    double d;
    char c;
};
struct S {
    int a[3];
    int tail;
};
struct R {
    const char *p;
    int *q;
    int n;
};
struct Conv {
    const char *data;
    unsigned long len;
    int ok;
};

static Conv make_conv() {
    Conv res = {};
    res.len = 7;
    return res;
}

int main() {
    // 1) 定长数组 + 尾部补零 ([dcl.init.aggr]: 未覆盖的元素按值初始化)。
    int a[5] = {11, 22};
    printf("a=%d %d %d %d %d\n", a[0], a[1], a[2], a[3], a[4]);

    // 2) 省略最外层边界: 长度由列表元素个数推出, 边界与初值要同时成立。
    int primes[] = {2, 3, 5, 7, 11, 13};
    int sum = 0;
    for (int i = 0; i < 6; ++i) {
        sum += primes[i];
    }
    printf("b_n=%d b_sum=%d\n", (int)(sizeof(primes) / sizeof(primes[0])), sum);

    // 3) 二维数组 (嵌套聚合逐层下传)。
    int grid[2][3] = {{101, 102, 103}, {201, 202, 203}};
    printf("c=%d %d %d %d\n", grid[0][0], grid[0][2], grid[1][0], grid[1][2]);

    // 4) 字符数组 (libcpp 里最常见的 `char buf[N] = {'a', ..., '\0'}`)。
    char buf[4] = {'a', 'b', 'c', '\0'};
    printf("d=%s d0=%d d3=%d\n", buf, (int)buf[0], (int)buf[3]);

    // 5) 结构体: 标量成员按位置初始化 + 尾部补零。
    struct P p = {1004, 2005};
    printf("e=%d %d %d\n", p.x, p.y, p.z);

    // 6) 混合成员类型 (int / double / char): 零值必须按**各自类型**给形状,
    //    用整数 0 去填 double 槽只会清掉半个对象 (与 D52 同族错法)。
    struct F f = {7, 0.0, 'Z'};
    struct F f2 = {8};
    printf("g=%d %.2f %c | %d %.2f %d\n", f.i, f.d, f.c, f2.i, f2.d, (int)f2.c);

    // 7) 含数组成员的结构体 (初值列表要下传到子对象内部)。
    struct S s = {{1, 2, 3}, 99};
    printf("h=%d %d %d %d\n", s.a[0], s.a[1], s.a[2], s.tail);

    // 8) 结构体数组: 内层列表缺省的那整个元素必须整块补零。
    struct P ps[3] = {{1, 2, 3}, {4}};
    printf("i=%d %d %d %d %d %d\n", ps[0].x, ps[1].x, ps[2].x, ps[2].y, ps[2].z, ps[1].z);

    // 9) 指针数组取自变量 + 末尾 NULL (libcpp `files.cc:2302` 的
    //    `const char *names[] = { mi_def_cmacro, NULL };` 形状)。
    const char *first = "def";
    const char *second = "sec";
    const char *names[] = {first, second, (const char *)0};
    printf("j=%s %s n=%d\n", names[0], names[1], names[2] == 0);

    // 10) 空列表值初始化 (`T x = {};`): 整个对象清零, 含指针成员。
    struct R r = {};
    int v = 42;
    struct R r2 = {"hi", &v, 3};
    printf("k=%d %d %d | %s %d %d\n", r.p == 0, r.q == 0, r.n, r2.p, *r2.q, r2.n);

    // 11) 按值返回 `{}` 初始化的聚合 (真实来源形状, 见文件头)。
    Conv cv = make_conv();
    printf("l=%d %d %d\n", cv.data == 0, cv.len == 7, cv.ok == 0);

    // 12) 求值次数与次序: 每个元素只求一次, 按书写次序 (未覆盖的元素不得调用)。
    trace = 0;
    int seq[4] = {note(1), note(2), note(3)};
    printf("m=%d %d %d %d trace=%d\n", seq[0], seq[1], seq[2], seq[3], trace);

    // 13) 结构体成员的初值里带侧效果, 且尾成员缺省。
    trace = 0;
    struct P p3 = {note(4), note(5)};
    printf("n=%d %d %d trace=%d\n", p3.x, p3.y, p3.z, trace);

    // 14) 数组元素本身是带侧效果的表达式 (初值物化后仍可被后续语句改写)。
    trace = 0;
    int w[3] = {note(6), 10, 10};
    w[1] = w[0] + 1;
    printf("o=%d %d %d trace=%d\n", w[0], w[1], w[2], trace);

    return 0;
}
