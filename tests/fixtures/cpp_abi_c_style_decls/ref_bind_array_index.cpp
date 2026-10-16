// 缺陷 (libcpp probe: `traditional` 越过 D34 后与 `pch` **同形**的 2-TU 簇首错
// `native backend unsupported: address of non-addressable object`):
//
// 需要对**数组下标元素**取地址的所有场景——引用绑定 `T& r = a[i];`、引用形参
// 实参 `f(a[i])`、`&a[i]` 参与成员链 `&arr[i].x`——在降级时都要走
// `lower_object_lvalue_addr`（求 class/对象左值地址，用于 `&obj.field`、引用
// ABI 传址、拷贝构造实参、引用返回等）。但该函数的 match 只覆盖
// `Dereference / UnaryOp(Deref) / This / Local / Global / FieldAccess`,
// **没有 `Index` 臂**；而 `is_addressable_glvalue`（引用形参实参的准入谓词）
// 同样不含 `Index`。于是：
//   * `int& r = a[i];`（sema 把 Index 节点直送 `lower_init_value`→本函数）
//   * `f(a[i])`（形参 `int&`，旧版 `is_addressable_glvalue` 判否→M53 临时量
//     物化，语义错：被调改的是临时量而非 `a[i]`）
//   * `&arr[i].x` / `arr[i].field`（FieldAccess 递归基址 = Index）
// 都落到末尾 `_` 分支：因 Index 节点类型是**元素值类型**（非引用）→
// `address of non-addressable object`。
//
// 此前 `&a[i]` 单独出现不报错，是因为 sema 把它折成指针算术 `a + i`，绕过了
// 本函数——一旦下标元素成为「被引用/被取地址的左值对象」就直接命中缺口。
//
// 修法（`src/cpp/lower_ir.rs`, 单函数 + 单谓词，最小 blast radius）:
//   1. `is_addressable_glvalue` 增补 `| HirExprKind::Index { .. }`，使
//      `f(a[i])` 走「元素地址」而非临时量物化（顺带修正引用形参按值改临时量的语义）。
//   2. `lower_object_lvalue_addr` 新增 `Index` 臂：元素地址 = 数组基址
//      (`lower_expr(array)`) + `i * sizeof(元素)`。步长刻意用与 `lower_index`
//      的 IndexLoad **同一** `type_size(元素 lowered 类型)`，保证「取址」与
//      「读写」命中同一元素；再复用 `compute_member_ptr(.., 0, ..)` 归一成 void*。
//
// 注: `int& fr(){ return a[i]; } fr() = 88;`（**经引用返回赋值的左值是 Call**）
// 属另一处正交缺口（`assignment to lvalue kind: "Call"`），本夹具不覆盖。
// 亦刻意不用局部聚合 brace 初值（避开正交 D23），数组初值放全局。
#include <cstdio>

struct P {
    int x;
    int y;
    P() : x(0), y(0) {}
};

int a[5] = {1, 2, 3, 4, 5};
P arr[3];

// 引用形参：经 `T&` 就地修改被传入的元素（验证 Index 地址即元素本身）。
static void bump(int& r) { r += 100; }
static void bumpP(P& p) { p.x += 7; }

int main() {
    arr[0].x = 10; arr[0].y = 11;
    arr[1].x = 20; arr[1].y = 21;
    arr[2].x = 30; arr[2].y = 31;
    int i = 2;

    // (1) 引用绑定到数组元素。
    int& r = a[i];
    r = 77;
    printf("a2=%d\n", a[2]);          // 77

    // (2) 下标元素作引用形参实参（就地修改，非临时量）。
    bump(a[0]);
    printf("a0=%d\n", a[0]);          // 101

    // (3) 对下标元素取地址并解引用。
    int* p = &a[i];
    printf("p=%d\n", *p);             // 77

    // (4) 类类型元素绑定引用。
    P& pr = arr[1];
    pr.y = 999;
    printf("arr1y=%d\n", arr[1].y);   // 999

    // (5) 类元素作引用形参实参。
    bumpP(arr[2]);
    printf("arr2x=%d\n", arr[2].x);   // 37

    // (6) 下标元素的字段取地址（FieldAccess 递归基址 = Index）。
    int* q = &arr[i].x;
    printf("qx=%d\n", *q);            // 37
    return 0;
}
