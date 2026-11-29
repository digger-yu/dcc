// link_names.cpp — D5 符号名差距夹具 (tests/cpp_mangling_symbol_gap.rs 扫这个目录)
//
// 形状取自方案 §0.3 D5 的实测清单: 自由函数、同名异签重载、零参函数、成员函数、
// 模板函数实例、`extern "C"` 各一个 —— 这六类正好覆盖主路径当前**全部**用自定义
// `A_b_c` / `__dcc_tplfn_*` 风格而不是真 Itanium 编码的地方。
// g++ 侧期望: _Z4gfooi / _Z4gfooii / _Z7use_allv / _ZN1K1mEi / _Z4tmaxIiET_S0_S0_ / cfoo
extern "C" int cfoo(int x);
int gfoo(int x) { return x + 1; }
int gfoo(int x, int y) { return x + y; }
template <typename T> T tmax(T a, T b) { return a > b ? a : b; }
struct K {
    int m(int x) { return x * 2; }
};
int cfoo(int x) { return x - 1; }
int use_all() {
    K k;
    return gfoo(1) + gfoo(2, 3) + tmax(1, 2) + k.m(4) + cfoo(9);
}
