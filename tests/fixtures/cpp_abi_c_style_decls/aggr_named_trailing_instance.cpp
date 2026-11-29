// 缺陷 (libcpp probe: `directives` + `expr` 2-TU 簇首错，全局作用域内联
// 聚合定义携带尾随实例声明符时实例名被丢弃):
//
//   `struct S { int x; int y; } s1;` —— 全局具名 tag 定义后面跟一个裸实例
//   声明符。`parse_aggr_decl` 只返回**类定义**，把第三返回值 `s1`（尾随实例
//   名）丢弃（该返回值此前仅类内成员位路径 D20/D21 消费）。于是引用 `s1`
//   报 `undeclared identifier: s1`，整个 TU 退回 legacy 文本降级。
//
//   匿名定义 + 实例 (`struct { double a; } anon;`) 早已由 `parse_aggr_decl_impl`
//   返回 `AnonAggr`、sema 拆成「合成唯一类 + 该类变量」两条普通声明处理，故
//   匿名形态不报错——本夹具把它作为回归参考一并覆盖。
//
// 修法 (`src/cpp/parser.rs`, 单新增函数 + 3 个顶层调用点，最小 blast radius):
//   新增 `emit_top_aggr(is_union)`：直取 `parse_aggr_decl_impl` 的
//   `(定义, tag 名, 尾随实例)`，当**具 tag** 且**有尾随裸实例名**时，在类定义
//   之后额外发一条类型为该聚合 tag 的 `GlobalVar`（与类内成员位同构）；匿名 +
//   实例仍由 `_impl` 返回 `AnonAggr`（不重复登记）。struct/union 两处顶层路由
//   改用该函数。
//
// 注: 尾随声明符列表 (`struct S {..} s1, s2;`)、带初值 (`= {...}`)、数组
//   (`[N]`)、指针 (`*p`) 等复合声明符形态属正交缺口（本函数只处理单裸实例名，
//   与成员位 D20/D21 同范围）；亦刻意避开局部聚合 brace 初值（正交 D23）。
#include <cstdio>

struct S {
    int x;
    int y;
} s1; // D32: 具名 struct + 尾随裸实例（曾 `undeclared identifier: s1`）

union U {
    int i;
    unsigned char b[4];
} u1; // D32: 具名 union + 尾随裸实例

struct {
    double a;
} anon; // 匿名 + 实例（AnonAggr 路径，回归参考）

// 跨函数引用该全局实例，验证它确为一个链接期可见对象而非局部。
static int sum(S& r) { return r.x + r.y; }

int main() {
    s1.x = 3;
    s1.y = 4;
    printf("s=%d,%d\n", s1.x, s1.y); // 3,4

    anon.a = 2.5;
    printf("anon=%d\n", (int)anon.a); // 2

    u1.i = 0;
    u1.b[0] = 1;
    u1.b[1] = 2;
    printf("u=%d,%d\n", u1.b[0], u1.b[1]); // 1,2

    printf("sum=%d\n", sum(s1)); // 7
    return 0;
}
