// D473: 类的数组类型成员（元素需要构造）在默认初始化那一圈一条构造都不发。
//
// 修前 `class_needs_construction_rec` 遍历字段时只认 `CxxType::Class`，而 `N arr[3]`
// 是 `CxxType::Array` —— 整条字段循环跳过它，于是 `S` 被判成「不需要构造」：
//   * 块作用域 `S a;` 的构造闸门不进，数组成员读到栈残值 (gcc `7 7 7` / dcc `1 0 <垃圾>`);
//   * 命名作用域对象调用合成出来的 `S_ctor_complete`，而 `build_ctor_initializers` 的
//     「隐式成员初始化器」那一圈同样只认 `member_class`，构造体里一条元素构造都不发,
//     `S gs;` / `static S f;` 读出 `0 0 0`。
//
// 修法两处同一判据：`class_needs_construction_rec` 的字段循环经
// `type_needs_construction_rec` 看穿数组（与 `type_needs_construction` 同真源）；
// 合成构造体那圈对「隐式 + 数组 + 元素需要构造」复用 `list_init_place` 就地逐元素构造。
//
// 对照格不可少：纯数据数组 `P arr[3]` 必须保持「补零、不合成构造」，不能因判据放宽
// 而误发构造；单成员 `N m;` 是修前就对的那一格，防止改动把它带红。
#include <cstdio>

struct P { int v; };
struct N { int v; N() : v(7) {} };
struct S { N arr[3]; };
struct SP { P arr[3]; };
struct SNN { N arr[2][2]; };
struct SM { N m; };

S gs;                 // 命名作用域: 必须逐元素构造

int main() {
    S a;              // 块作用域默认初始化 (台账读数对应的主形态)
    SP b = {};        // 纯数据数组: 补零, 不该发构造
    SNN c;            // 嵌套数组: 传递地看穿元素
    SM d;             // 单成员对照
    S e{};            // 空花括号值初始化
    static S f;       // 块作用域 static
    printf("%d %d %d | %d | %d %d %d %d | %d | %d %d %d | %d %d %d | %d %d %d\n",
           a.arr[0].v, a.arr[1].v, a.arr[2].v,
           b.arr[0].v,
           c.arr[0][0].v, c.arr[0][1].v, c.arr[1][0].v, c.arr[1][1].v,
           d.m.v,
           e.arr[0].v, e.arr[1].v, e.arr[2].v,
           f.arr[0].v, f.arr[1].v, f.arr[2].v,
           gs.arr[0].v, gs.arr[1].v, gs.arr[2].v);
    return 0;
}
// gcc/g++ 15.3.0 -std=c++14 -O0: 7 7 7 | 0 | 7 7 7 7 | 7 | 7 7 7 | 7 7 7 | 7 7 7
