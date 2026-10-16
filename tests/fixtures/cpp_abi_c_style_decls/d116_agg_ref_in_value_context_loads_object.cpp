// D116 交叉夹具（g++ 逐值）—— **聚合所指的引用**出现在**值位置**时必须拿到所指对象
// 本体 ([conv.lval])，而不是引用存储里的那个地址。
//
// 本站根因（真源树 `include/hash-table.h:887` 的 `std::move (x)` 位，实测
// `.work_tmp/d116/f1_first_run.log`：g++=`5` / dcc=`-1114711096`）：
//   `lower_expr` 只对**标量**所指的具名引用发 `ref_rvalue` 间接读；聚合引用在
//   `scalar_ref_referent` 那张表里被整族排除，而同一张表又被**值语境入口**
//   `lower_value` 消费 —— 于是 `P f (const P &o) { return o; }` 返回的是**栈地址位**
//   （objdump 坐实：`mov %rdi,-0x40(%r13); mov -0x40(%r13),%rax; ret`，其后无一次间接；
//   而同一函数写成 `return *p;` 早就是 `mov (%rax),%eax` = 正确形状）。
//   dcc 内置 `<utility>` 的 `template <typename T> T& move (T& x) { return x; }` 正是
//   这个形状 → 一切 `P x = std::move (y);` 按值消费都静默错值，受害面覆盖整个语料。
//
// 修法是把那张判定表补成**互补两支**（标量所指一支由 `scalar_ref_referent` 管、聚合
// 所指一支由 `aggregate_ref_referent` 管），所以本夹具既钉「聚合引用在值位置要补一次
// 整体载入」，也钉「**地址**语境绝不能被补」—— 后者是本站最容易全站回归的方向
// （`o->m` 在 sema 里就是 `(*o).m`，若基数被补成整体载入，全站最常见的 `ref->member`
// 形状当场静默错值）。
//
// 刻意**不**放进本夹具的形状（各自是先于本站的独立根因，见 §0.3，绝不把别人的缺陷
// 当本站的牙）：
//   • 聚合**整体赋值** `out = src;`（写臂未实现，静默无操作 `0 0`）→ §0.3 D125；
//   • 按值返回**大于 8 字节**的聚合值（第 3 个字段丢，实测 `30 5 <垃圾>`）→ §0.3 D126；
//     所以本夹具的聚合体一律是 `int a; int b;`（8 字节）；
//   • 隐式拷贝构造被发射成调用却无定义（`undefined reference to P_ctor_complete`）
//     → §0.3 D124，故不用 `P q(p);` 那种**括号**形式的拷贝初始化（花括号聚合初始化
//     与 `P q = expr;` 均走已验证过的路径）。
#include <cstdio>
using std::printf;

struct P {
    int a;
    int b;
};

P gobj = {11, 12};

// (1) 引用形参**按值返回**（本站核心形状，= `std::move` 的函数体）。
P byvalue_from_ref(const P& o) {
    return o;
}

// (2) 引用变量作**按值形参的实参**。
int sum_byvalue(P v) {
    return v.a * 100 + v.b;
}
int via_refvar(const P& r) {
    return sum_byvalue(r);
}

// (3) 引用变量作**运算数**（值语境里参与算术）。
int arithmetic_through_ref(const P& o) {
    return o.a + o.b + o.a;
}

// (4) **返回引用的调用**在值位置（初值 = 引用调用）。
P& alias_of_gobj() {
    return gobj;
}
int init_from_ref_call() {
    P v = alias_of_gobj();
    return v.a * 10 + v.b;
}

// (5) 引用调用的返回值作**比较操作数**（值语境的另一个入口：补多/补少都会把
// 等式判反或算错值，所以这一项把「取到对象本体」钉成可回读的数字）。
int compare_through_ref(const P& o) {
    return (alias_of_gobj().b == gobj.b) ? (o.a * 10 + o.b) : -1;
}

// (6) 对照（**必须逐值不变**）：成员访问走的是「引用的 ABI 表示就是所指对象地址」
// 那条地址约定，一次载入都不许补。
int field_through_ref(const P& o) {
    return o.a * 1000 + o.b;
}
int arrow_after_ref(const P& o) {
    const P* p = &o;
    return p->a * 1000 + p->b;
}

// (7) 对照：指针基数的 `return *p`（本站之前就正确的形状，同一条发射体）。
P byvalue_from_ptr(const P* p) {
    return *p;
}

// (8) 对照：**数组**在值位置是 array-to-pointer 退化 ([conv.array])，要的就是那个地址
// —— 补整体载入反而是错的，故 `aggregate_ref_referent` 刻意只认 `Class` 而不认数组。
// （这里不用 `int (&r)[3] = arr;` 声明数组引用变量：那是另一条**既有**缺口（实测
// `undeclared identifier: r`，数组引用变量的声明未被登记），与本站的「值语境是否补
// 载入」判定无关；数组所指被排除这件事由 `d116_*` 单测直接钉在谓词上。）
int array_ref_control() {
    int arr[3] = {7, 8, 9};
    int* p = arr;  // 数组 → 指针: 地址语义, 不得被当成对象本体
    return p[0] + arr[1] + *(arr + 2);
}

// (9) 对照：**标量**所指的引用在值位置（由 `scalar_ref_referent` 那一臂管，本站零改动）。
int scalar_ref_control(int& r) {
    int v = r;
    return v * 2;
}

int main() {
    P p = {3, 4};

    P q = byvalue_from_ref(p);
    printf("v1 %d %d\n", q.a, q.b);  // 3 4

    printf("v2 %d\n", via_refvar(p));                    // 304
    printf("v3 %d\n", arithmetic_through_ref(p));        // 3+4+3 = 10
    printf("v4 %d\n", init_from_ref_call());             // 11*10+12 = 122
    printf("v5 %d\n", compare_through_ref(p));            // 3*10+4 = 34

    printf("v6 %d %d\n", field_through_ref(p), arrow_after_ref(p));  // 3004 3004

    P w = byvalue_from_ptr(&p);
    printf("v7 %d %d\n", w.a, w.b);  // 3 4

    printf("v8 %d\n", array_ref_control());  // 7+8+9 = 24
    int x = 21;
    printf("v9 %d\n", scalar_ref_control(x));  // 42

    // 经引用形参改成员, 再从源头读回: 引用仍是别名 ([dcl.ref]/5), 与值语境的载入不冲突。
    P mut = {5, 6};
    {
        // 用一个按值返回把引用摊平成对象, 再验证源头未被改动
        P copy = byvalue_from_ref(mut);
        printf("v10 %d %d | %d %d\n", copy.a, copy.b, mut.a, mut.b);  // 5 6 | 5 6
    }
    return 0;
}
