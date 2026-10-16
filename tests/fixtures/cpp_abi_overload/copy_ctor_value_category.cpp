// D131 交叉验证: 类**左值**实参参与重载决议时必须走拷贝构造 (`T(const T&)`) /
// `take(const T&)`, 不得被一个同元数、却**根本没有标准转换路径**的标量候选
// (`T(int)` / `take(int)`) 按声明顺序抢先 -> 静默错值。
//
// 修复前实测: `Probe cb(pa)` (类左值) 落到声明在前的 `Probe(int)`, tag=1 而非 2。
// 根因 = `rank_param_arg` 只看类型、不看值类别: 拷贝构造 `const T&` 对类左值实参
// 既不 `p == a` 也非「只差 cv」, 掉进 `Inexact`, 与标量候选同档, 被调用点的
// 「同元数取第一个」回退按声明顺序抢先。修法 = 值类别线程化, 左值实参绑同类型
// 左值引用 = identity (Exact)。
//
// 移动/右值路径 (`T(T&&)` vs `T(const T&)` 的 prvalue 取舍) 属另一条开墙
// (guaranteed copy elision + prvalue/xvalue 移动构造, 实测 `Probe mv(Probe(9))`
// 崩溃、`take(Probe(3))` 误选 `const T&`), 不在本夹具内; 本站的回归护栏是
// `cpp_abi_lifecycle/copy_move_ctor.cpp` 与 `cpp_abi_c_style_decls/deferred_member_lookup.cpp`
// (右值仍走移动、无浅拷贝 double-free)。
#include <cstdio>

struct Probe {
    int tag;
    int payload;
    Probe(int x) : tag(1), payload(x) {}                        // 标量构造 (声明在前)
    Probe(const Probe &o) : tag(2), payload(o.payload + 100) {} // 拷贝: 左值实参
    Probe(Probe &&o) : tag(3), payload(o.payload + 1000) {}     // 移动: 右值实参 (本站不观测)
};

// 自由函数同口径: 左值实参必须绑 `const T&` 而非抢先的 `int`。
int take(const Probe &) {
    return 20;
}
int take(Probe &&) {
    return 30;
}
int take(int) {
    return 10;
}

int main() {
    Probe pa(7);
    Probe cb(pa);   // 类左值 -> 拷贝: tag=2 payload=107
    printf("copy=%d %d\n", cb.tag, cb.payload);
    Probe fn(9);    // 标量实参 -> 标量构造: tag=1 payload=9
    printf("scalar=%d %d\n", fn.tag, fn.payload);
    const Probe cp(5);
    Probe cc(cp);   // const 类左值 -> 拷贝: tag=2 payload=105
    printf("constcopy=%d %d\n", cc.tag, cc.payload);
    printf("free_l=%d\n", take(pa)); // 左值 -> const T&: 20
    printf("free_i=%d\n", take(4));  // 标量 -> int: 10
    return 0;
}
