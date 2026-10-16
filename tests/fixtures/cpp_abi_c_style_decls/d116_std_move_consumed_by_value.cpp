// D116 交叉夹具（g++ 逐值）—— dcc 内置 `<utility>` 的 `std::move` 在**按值消费**时的
// 真实受害面。这不是「为了凑一个 std::move 用例」，而是本站根因在语料里的**第一现场**：
//
//     template <typename T> T& move (T& x) { return x; }   // dcc 内置 <utility>
//
// 函数体正是「引用形参按值返回」= 本站的根因形状（`return x;` 拿到的是引用持有的
// **地址**而不是对象本体）。于是每一条 `P v = std::move (p);` 都静默错值 —— 真源树
// `include/hash-table.h:887` 就是这么写的，实测修前 g++=`37` / dcc=`630663494`
// （`.work_tmp/d116/f1_first_run.log`）。修的是 lowering 侧那张「引用类型节点给值还是
// 给地址」的判定表，所以 `<utility>` 头不必改一行。
//
// 刻意**不**放进本夹具（各自独立根因，见 §0.3）：
//   • `*dst = std::move(*src)` 形态的聚合**整体赋值**（写臂未实现，静默无操作）→ D125；
//   • 大于 8 字节的聚合值**按值返回**（第 3 个字段丢）→ D126。本夹具的 12 字节聚合
//     一律只走「`std::move` 返回引用 → 初始化/按值实参」那条整体搬运路径（实测逐值
//     正确），不经过按值返回的寄存器搬运；
//   • `P q(p);` 括号形式拷贝构造 → D124。
#include <cstdio>
#include <utility>
using std::printf;

struct P {
    int a;
    int b;
    int c;  // 12 字节: 真源树上 hash_table 的 value_type 就是这个量级
};

struct Q {
    int n;
    int* p;  // 8 字节, 含指针字段
};

P gval = {100, 200, 300};

// (1) 按值形参消费 move 结果（12 字节）。
int sum_by_value(P v) {
    return v.a + v.b + v.c;
}

// (2) 成员访问消费 move 结果：走的是「引用的 ABI 表示 = 所指对象地址」那条**地址**
// 约定，一次整体载入都不许补（与 (1)(3) 方向相反，同夹具钉住分派没写反）。
int field_of_moved() {
    P src;
    src.a = 7;
    src.b = 8;
    src.c = 9;
    return std::move(src).a * 100 + std::move(src).b * 10 + std::move(src).c;
}

int main() {
    // (3) 12 字节聚合: 由 move 出来的引用做**拷贝初始化**
    P y;
    y.a = 30;
    y.b = 5;
    y.c = 2;
    P x = std::move(y);
    printf("m1 %d %d %d\n", x.a, x.b, x.c);  // 30 5 2
    printf("m2 %d\n", x.a + x.b + x.c);      // 37 —— 修前这里是 630663494

    // (4) move 结果直接进按值形参
    printf("m3 %d\n", sum_by_value(std::move(y)));  // 37

    // (5) move 全局对象
    P g = std::move(gval);
    printf("m4 %d %d %d\n", g.a, g.b, g.c);  // 100 200 300

    // (6) 含指针字段的聚合（8 字节）
    int backing = 4242;
    Q q;
    q.n = 6;
    q.p = &backing;
    Q r = std::move(q);
    printf("m5 %d %d\n", r.n, *r.p);  // 6 4242

    // (7) 对照: 标量所指的 move（由 scalar_ref_referent 那一臂管, 本站零改动）
    int i = 21;
    int j = std::move(i);
    printf("m6 %d %d\n", j, i);  // 21 21

    printf("m7 %d\n", field_of_moved());  // 789

    // (8) 对照: 不经过 move 的直接拷贝初始化（本站之前的形状, 必须逐值不变）
    P plain = y;
    printf("m8 %d %d %d\n", plain.a, plain.b, plain.c);  // 30 5 2
    return 0;
}
