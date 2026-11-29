// D561-G [expr.prim.lambda]/3-4: 泛型 lambda 是「闭包类的成员函数模板」的简写,
// 每个不同的推导后调用签名各自单态化出一份 operator()。每一格用不同退出码
// 点名一条判据, 0 表示与 g++ 逐项一致 (反侧: g++ 编译同一源码也必须 0)。

struct S {
    int base;
    S(int b) : base(b) {}
    int run() {
        auto f = [this](auto d) { return base + d; };
        return f(4);
    }
};

// 12) 模板体里由参数包展开推出数组边界 ([dcl.array]/4): parser 在展开前
// 只数得出 1 个子句, 边界要等摊平后在初始化点补齐。
template <typename... A>
int size_sum3(A... a) {
    const int vals[] = { (int)sizeof(a)... };
    return vals[0] + vals[1] + vals[2];
}

template <typename... A>
int sum3(A... a) {
    const int vals[] = { (int)a... };
    return vals[0] + vals[1] + vals[2];
}

int main() {
    // 1) 基本形: 同一闭包对象按不同实参类型各实例化一次。
    auto id = [](auto x) { return x; };
    if (id(7) != 7) return 1;
    if (id(9L) != 9L) return 2;
    if (id('a') != 'a') return 3;

    // 2) 返回类型由体推导, 且随实例化不同 (sizeof)。
    auto sz = [](auto x) { return sizeof(x); };
    if (sz(1) != sizeof(int)) return 4;
    if (sz(1L) != sizeof(long)) return 5;
    if (sz('1') != 1) return 6;

    // 3) 显式尾置返回类型对所有实例化一致。
    auto inc = [](auto x) -> long { return (long)x + 1; };
    if (inc(41) != 42L) return 7;
    if (sz(2.0f) != sizeof(float)) return 8;

    // 4) 参数包: `auto&&... args` + `sizeof...` + 列表里的 `args...`;
    //    元素个数由展开后的子句数决定 (修前按展开前的 1 个子句记 int[1])。
    auto tinybits = [](auto&&... args) {
        auto istiny = [](auto x) { return sizeof(x) == 1UL ? 1 : 0; };
        const int aretiny[] = { istiny(args)... };
        return aretiny[0] + aretiny[1] + aretiny[2] + aretiny[3];
    };
    if (tinybits(1, 2L, 3.0f, '1') != 1) return 9;
    if (tinybits('a', 'b', 'c', 'd') != 4) return 10;

    // 5) `auto&` 形参写回原对象; `const auto&` 只读。
    int v = 1;
    auto bump = [](auto& x) { x += 2; };
    bump(v);
    if (v != 3) return 11;
    auto rd = [](const auto& x) { return x; };
    if (rd(v) != 3) return 12;

    // 6) `auto&&` 转发引用: 左值实参推导成 T&, 赋值写回。
    auto set9 = [](auto&& x) { x = 9; };
    set9(v);
    if (v != 9) return 13;

    // 7) `auto*` 形参。
    int n = 100;
    auto deref = [](auto* p) { return *p + 1; };
    if (deref(&n) != 101) return 14;

    // 8) 捕获 + 泛型形参; mutable 改的是闭包自己的成员。
    int k = 2;
    auto addk = [k](auto a) mutable { k += 1; return a + k; };
    if (addk(5) != 8) return 15;
    if (addk(5) != 9) return 16;
    if (k != 2) return 17;

    // 9) 嵌套泛型 lambda: 内层捕获外层的泛型形参。
    auto outer = [](auto a) {
        auto inner = [a](auto b) { return a * b + 1; };
        return inner(4);
    };
    if (outer(5) != 21) return 18;

    // 10) 成员函数体里的 this 捕获。
    S s(30);
    if (s.run() != 34) return 19;

    // 11) 同一签名的多次调用复用同一特化, 结果不串; 不同类型各走各的。
    auto add = [](auto a, auto b) { return a + b; };
    if (add(1, 2) != 3) return 20;
    if (add(1.5, 2.5) != 4.0) return 21;
    if (add(1, 2) != 3) return 22;

    // 12) 模板体里的包展开数组边界。
    if (size_sum3(1, 2L, 3.0f) != (int)(sizeof(int) + sizeof(long) + sizeof(float))) return 23;
    if (sum3(1, 2, 3) != 6) return 24;

    return 0;
}
