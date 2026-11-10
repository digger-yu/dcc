// D561: lambda 表达式求值成一个闭包类临时量, `lam (args)` 是它的
// `operator()` 成员调用 —— 捕获落成闭包类的数据成员, 由合成构造函数
// 在 lambda 表达式处初始化。每一格用不同的退出码点名一条判据,
// 0 表示与 g++ 逐项一致 (反侧: g++ 编译同一源码也必须 0)。

int g_global = 4;

struct Counter {
    static int copies;
    int v;
    Counter(int x) : v(x) {}
    Counter(const Counter &o) : v(o.v) { copies += 1; }
    int add(int d) { v += d; return v; }
};

int Counter::copies = 0;

struct Widget {
    int v;
    Widget(int x) : v(x) {}
    int run() {
        int base = 1;
        auto f = [this, base](int k) { return v + base + k; };
        return f(2);
    }
    int bump() {
        auto f = [this]() { this->v += 5; return this->v; };
        return f();
    }
    int read() const {
        auto f = [=]() { return v; };
        return f();
    }
};

template <typename T>
T twice(T v) {
    auto f = [](T x) { return x + x; };
    return f(v);
}

template <typename T>
struct Wrap {
    T v;
    T run() {
        auto f = [this]() { return v; };
        return f();
    }
};

auto make_adder(int k) {
    return [k]() { return k + 1; };
}

int main() {
    // 1) 无捕获, 立即调用。
    int r0 = []() { return 7; }();
    if (r0 != 7) return 1;

    // 2) 按值捕获标量: mutable 改的是闭包自己的成员, 原变量不动。
    int a = 2;
    auto f = [a]() mutable { a += 1; return a; };
    int x1 = f();
    int x2 = f();
    if (x1 != 3 || x2 != 4 || a != 2) return 2;

    // 3) 默认按引用捕获: 写回外层变量。
    int b = 5;
    auto g = [&]() { b += 2; };
    g();
    if (b != 7) return 3;

    // 4) 显式混合 [&m, n]: 引用项写回, 值项保持捕获时的值。
    int m = 1, n = 10;
    auto h = [&m, n](int k) { m += k; return n + k; };
    int h1 = h(3);
    if (m != 4 || n != 10 || h1 != 13) return 4;

    // 5) 默认捕获 + 显式项 [&, i] / [=, &y]。
    int total = 0;
    for (int i = 1; i <= 3; ++i) {
        auto acc = [&, i]() { total += i; };
        acc();
    }
    if (total != 6) return 5;
    int y = 0, z = 8;
    auto mix = [=, &y]() { y += z; };
    mix();
    if (y != 8 || z != 8) return 6;

    // 6) 类对象按值捕获: 恰好一次拷贝构造 (lambda 处), 闭包内看到捕获时的值。
    Counter c(10);
    Counter::copies = 0;
    int seen = 0;
    {
        auto cf = [c]() { return c.v; };
        seen = cf();
    }
    if (seen != 10 || Counter::copies != 1) return 7;

    // 7) 类对象按引用捕获: 成员调用写回原对象, 不产生拷贝。
    Counter rc(1);
    auto rf = [&rc]() { return rc.add(4); };
    int rv = rf();
    if (rv != 5 || rc.v != 5 || Counter::copies != 1) return 8;

    // 8) 闭包对象可复制, 副本各自持有成员 (拷贝点上 a 的值是 4)。
    auto cp = f;
    int x3 = cp();
    if (x3 != 5 || x2 != 4) return 9;

    // 9) this 捕获: 裸 `v` 与 `this->v` 都走闭包对象的 this 指针。
    Widget w(30);
    if (w.run() != 33) return 10;
    if (w.bump() != 35) return 11;
    const Widget cw(9);
    if (cw.read() != 9) return 12;

    // 10) 非 mutable 闭包的 operator() 是 const 成员, 可经 const 引用调用。
    const auto &cr = h;
    if (cr(1) != 11 || m != 5) return 13;

    // 11) 函数模板 / 类模板成员里的 lambda, 捕获类型随实例化走。
    if (twice(21) != 42) return 14;
    if (twice(5L) != 10L) return 15;
    Wrap<int> wi;
    wi.v = 33;
    if (wi.run() != 33) return 16;

    // 12) 从函数返回闭包对象后仍可调用。
    auto add1 = make_adder(5);
    if (add1() != 6) return 17;

    // 13) 全局量与静态成员不捕获, 闭包体内直接读; 无捕获闭包可赋给
    //     同一形状的另一个变量。
    auto wf = []() { return g_global; };
    if (wf() != 4) return 18;
    auto wf2 = wf;
    if (wf2() != 4) return 19;

    return 0;
}
