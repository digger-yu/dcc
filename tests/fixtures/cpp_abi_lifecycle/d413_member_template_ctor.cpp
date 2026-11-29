// D413（第一片）：类的**构造函数模板**要能在三类请求点上被推导、物化并落到宿主类里。
//
// 修前成员模板整条不登记（`register_instance_member_templates` 只认 `MemberFn`，
// 构造模板那一条 `CppDecl::Ctor` 既进不了注册表、也就没有候选表可推），
// 于是 `struct storage { template <typename T> storage (const T &x); }; storage s = 7;`
// 这条最普通的转换构造形硬错 `no matching function`。本站把收集端、推导端、落位端
// 各接了一格：注册（`{类}::ctor` 这一枚规范名）、`deduce_for_ctor`（与函数调用同一条
// 可行性判据，不另写一份）、以及**请求点**这一张表 —— 局部/全局/静态局部声明、
// `new`、以及 mem-initializer `: s(x)`（`h.cpp` 那一形修前编得过而死在链接期
// `undefined reference to 'S_ctor_complete'`，因为它只物化了最外层那一枚特化）。
//
// **基类那一圈 (`: B(x)` / 依赖基类 `: storage(x)`) 是 J/K/L 三格的主人**：mem-init 条目只
// 带名字，而「这一格落到哪个类」那张表修前只记成员 (`MemberVar`)，于是基类那一圈根本不发
// 构造请求 —— 实测停在 `no matching function for call to 'B::B(long)' while initializing
// base 'B'`（`D427` 站的 ③′ 那一格，值仍欠的那一半）。现在成员与基类同一张表、同一次问句
// （`TplResolver::init_target_tys`），请求判据仍只有 `ensure_ctor_for_init` 一份。
//
// 判据是双向的：值必须逐行与 g++ 相同；`Ag x = {1, 2}` 这一形（多枚子句 = 聚合那条轴）
// 与 `S s3 = other;`（类→类 = 拷贝那条轴）都不许被本站的改道碰坏 —— 它们是防修法过宽
// 的反向件，`ensure_ctor_for_init` 的三处收窄（具名类、实参非类、单子句列表）各挡其一。
#include <cstdio>

struct S {
    int v;
    template <typename T> S(const T& x) : v((int)x) {}
};

// C 格: mem-initializer 转发 —— 下一层构造模板必须由 `: s(x)` 那一格请求到。
// 这一形要有牙齿，成员那枚特化的**实参类型**就不能与本 TU 别处请求过的同一枚：
// `S` 的 `int` 特化在 A/B 两格已经被请求过，若 `G` 也转发 `int`，mem-init 那一格
// 关掉也照样绿（本站实测踩过这条，故 `G` 转发的是 `unsigned`，只有 `: s(x)`
// 这一条请求点能物化 `S::ctor<unsigned>`）。
struct G {
    S s;
    template <typename T> G(const T& x) : s(x) {}
};

// I 格: mem-init 请求点的**专属**证据。C 格那枚 `S` 在 A/B 两格已经被直接请求过，
// 所以即使 mem-init 那一格整条关掉，`: s(x)` 还能退而选中已注入的 `S::ctor<int>`
// （本站实测：M1 变异下 C 格仍交出正确的 9 —— 判据没有牙齿）。`OnlyViaMemInit`
// 在本 TU 里**只有** mem-init 这一条请求路，因此这一形是唯一能证伪那一格的东西。
struct OnlyViaMemInit {
    long v;
    template <typename T> OnlyViaMemInit(const T& x) : v((long)x * 3) {}
};
struct H2 {
    OnlyViaMemInit m;
    template <typename T> H2(const T& x) : m(x) {}
};

// E 格: 三层链（每一层都只物化自己那一枚就会在中间某层断掉）
struct GG {
    G g;
    template <typename T> GG(const T& x) : g(x) {}
};

// 反向件 1: 聚合初始化（多枚子句），不许被构造模板那条轴接走
struct Ag { int a, b; };

// D 格: 类模板实例下的构造模板（宿主类名要用**实例的声明名**去查注册表）
template <typename T> struct generic {
    int v;
    template <typename U> generic(const U& x) : v((int)x + 1) {}
};

// J 格: **直基类**的 mem-init 也是一枚构造请求点。基类只有构造模板时，修前连请求都不发，
// 于是 `no matching function for call to 'B::B(long)' while initializing base 'B'`。
struct B {
    long v;
    B() : v(0) {}
    template <typename T> B(const T& x) : v((long)x + 2) {}
};
struct D : B {
    long w;
    D(long x) : B(x), w(x) {}
};

// K 格: **依赖基类** (`: storage(x)`) —— 请求要落到实例化之后的那一枚宿主 (`G2<B>` 的 `B`)。
template <typename storage> struct G2 : storage {
    template <typename T> G2(const T& x) : storage(x) {}
};

// L 格: **虚基类**同一圈（`D427` 那五圈门里虚基是独立的一圈，请求端也得各问一次）。
struct VV {
    long v;
    VV() : v(0) {}
    template <typename T> VV(const T& x) : v((long)x + 3) {}
};
struct DV : virtual VV {
    DV(long x) : VV(x) {}
};

int main() {
    S s = 5;                       // A 格: 拷贝初始化的转换构造
    printf("A %d\n", s.v);
    S d(7);                        // B 格: 直接初始化
    printf("B %d\n", d.v);
    G g = 9u;                      // C 格: 转发 unsigned ⇒ 只有 mem-init 那一格请求得到
    printf("C %d\n", g.s.v);
    GG gg = 13;                    // E 格: 三层链, 最外层是 `int`(已请求过), 中间层 `int`
    printf("D %d\n", gg.g.s.v);
    generic<int> gi = 20;          // D 格: 实例类
    printf("E %d\n", gi.v);
    S* p = new S(30);              // F 格: new 那条请求点
    printf("F %d\n", p->v);
    delete p;
    H2 hh = 100;                   // I 格: 只有 mem-init 那一格能物化这枚特化
    printf("I %d\n", hh.m.v);
    Ag x = { 1, 2 };               // 反向件 1
    printf("G %d %d\n", x.a, x.b);
    S other(40);
    S s3 = other;                  // 反向件 2: 类→类走拷贝那条轴
    printf("H %d\n", s3.v);
    D dd(5L);                      // J 格: 直基类的构造模板被 mem-init 请求到
    printf("J %ld %ld\n", dd.v, dd.w);
    G2<B> gb(7L);                  // K 格: 依赖基类
    printf("K %ld\n", gb.v);
    DV dv(8L);                     // L 格: 虚基类
    printf("L %ld\n", dv.v);
    return 0;
}
