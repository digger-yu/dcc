// G11 + D440: 模板模板形参 (template template parameter) 的**端到端**夹具。
//
// 挂载说明 (§7.4-B): 本夹具原先 `#include <vector>` + `#include <deque>`, 而 dcc 的
// std 头注册表 (src/cpp/stdlib/mod.rs 的 STD_HEADERS) 里没有 `deque` —— `#include <deque>`
// 会以 E0206 "include file not found" 先失败, 把 G11 真正要验的东西 (模板模板形参) 全部
// 挡住, 使夹具既不是正例也无从判定. 之后它长期只用一枚 std 容器 (`std::vector`) 作第二个
// 容器实参; 本站把那一格换成用户自己的 `Wrap<T>`: **「两个不同的容器实参」这一覆盖点逐字
// 保持**, 而产物不再需要 C++ 运行库 (`dccpp_vector_new` / `__gxx_personality_v0`) 就能被
// 宿主 gcc 链接 —— 读数因此可以在测试里真的**跑**出来, 而不是只验证编译通过。
//
// D440 补的那一格是**名位上的头段代入**: 模板体里写 `Container<T>::tag (x)` 时,
// `Container` 是模板模板形参, 它必须被换成容器实参那个**模板名** (`Box` / `Wrap`), 于是
// 这一行在 `Adapter<double, Box>` 里就是 `Box<double>::tag (x)`。旧实现只代入实参表、
// 不换头段, 实例体里留下 `Container<double>` 这种从未定义的类名 (实测 E0500
// `unknown class type: __dcc_template_Container_double`)。同一件事在**类型位**
// (`Container<T> data`)、**名位** (`Container<T>::tag`) 与**偏特头段**
// (`Adapter<void, Container>`) 三处必须走同一条判据 —— 三条都放进夹具, 每条各承一个
// 可观察读数: 头段没换对时 `t` 就不是 110, 字段位没折对时 `a.data.v` 读不到 3。

template<typename T>
class Box {
public:
    T v;
    // 经模板模板形参访问的**静态**成员: 名位代入的唯一观察点
    static long tag (const T& x) { return (long) x + 100; }
};

// 第二枚容器实参: 与 `Box` 给出**不同**的 tag, 于是选错容器实参必然改变读数
template<typename T>
class Wrap {
public:
    T v;
    static long tag (const T& x) { return (long) x + 7; }
};

// Primary template with template template parameter
template<typename T, template<typename> class Container>
class Adapter {
public:
    Container<T> data;

    long push(T value) {
        // 头段 `Container` 代入容器实参本身 (`Box<double>::tag` / `Wrap<int>::tag`)
        return Container<T>::tag (value);
    }
};

// Specialization with different container type
template<template<typename> class Container>
class Adapter<void, Container> {
public:
    Container<void*> data;
};

// Test basic instantiation
int main() {
    Adapter<int, Wrap> a;
    Adapter<double, Box> b;
    Adapter<void, Box> c;          // 偏特那一形: 字段是 `Box<void*>`

    a.data.v = 3;                  // 类型位: `Wrap<int>` 的字段
    c.data.v = 0;                  // 偏特头段代入后的字段

    long t = b.push (1.5) + a.push (2);   // 101 + 9
    return (t == 110 && a.data.v == 3 && c.data.v == 0 && a.push (2) == 9) ? 0 : 1;
}
