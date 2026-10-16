// 缺陷 D114 **反侧（不过度抑制）**：成员别名作函数模板实参，但别名目标**已经具体**
// (`struct S { using vt = int; ... }`)，且被调模板定义在类**之后**。
//
// 这条夹具专门钉住 D114 修法里最容易做错的一种「修法」：把「当前类链上的成员别名」
// 一律判成依赖类型 → 不单态化 → 交棒 sema。那样做会让本例的 `id (v)` 一起被拦掉，
// 而 sema 并不做函数模板调用解析 → `undeclared identifier: id` = **回归**（g++ 为 7）。
// 正确做法是先沿 `TplEnv::class_typedefs` 把能折的别名折成具体类型 (`vt` -> `int`)
// 再单态化 (`id<int>`)，只有**折不动**的才落回依赖判定（另一侧见
// d114_member_alias_as_template_arg.cpp）。
//
// 别名链 (`vt` -> `vt2` -> `int`) 一并覆盖：`resolve_member_aliases` 是传递的，
// 只折一跳的版本在这里就会退回裸别名名、产出签名含 `vt2` 的伪实体。
//
// g++ 为有效 oracle、逐值确定。
#include <cstdio>

// 目标已具体的成员别名（含两跳别名链）。
struct S {
    using vt = int;
    using vt2 = vt;
    vt v;
    vt2 w;
    int f ();
    int g ();
};

// 被调函数模板**定义在类之后** —— 交棒 sema 的话这里就查不到 `id`。
template <typename T> T id (const T& x) { return x + 1; }
template <typename T> T thr (const T& x) { return x + 3; }

int S::f () { return id (v); }     // 实参类型 = 成员别名 vt -> int
int S::g () { return thr (w); }    // 实参类型 = 成员别名 vt2 -> vt -> int

int main () {
    S s; s.v = 6; s.w = 10;
    int r1 = s.f ();               // id<int>(6) = 7
    int r2 = s.g ();               // thr<int>(10) = 13
    printf ("r1=%d r2=%d\n", r1, r2);
    return (r1 == 7 && r2 == 13) ? 0 : 1;
}
