// 缺陷 D107：类成员函数体内**非限定调用**另一个成员函数，若本 TU 存在**同名**
// 的全局/命名空间**函数模板**（如 `gcc/wide-int.h` 的 `wi::signop::sign_mask
// (const T&)` 与 `generic_wide_int<storage>::sign_mask()` 同名），dcc 会误入
// `native.rs::fn_call_site` 的自由函数模板单态化路径（`has_template_named`
// 命中即劫持），推导失败后假报 `no matching function for call to 'sign_mask()':
// all template candidates were excluded by substitution failure or unsatisfied
// constraints`（generator 探针 top 墙，25 枚）。
//
// C++ [class.member.lookup]：非限定名字查找在类作用域即命中成员并**停止**，
// 外层/全局同名函数模板被成员遮蔽、根本不进候选集。修法（`native.rs::
// fn_call_site` 头部统一守卫）：在解析被调名前（对无显式实参的 `CppExpr::Ident`
// 与有显式模板实参的 `CppExpr::TemplateIdent` **同判**），若该名字命中当前类
// 作用域引入的任一成员名，直接返回交给 sema 的成员解析，不进自由模板推导。
// 守卫**单一真源**是 `class_member_names`（由 `index_class` 单点填充，数据成员 /
// 成员函数 / 成员函数模板[类内 `Template{FreeFn}` 与类外 `Template{MemberFn}` 两形] /
// 嵌套类名全收），沿 `class_bases` 上溯基类链；基类为类模板特化时（`D : Base<int>`，
// gcc `wide-int.h` 一族现场）用 `reg.instance_class_name` 把基名换算成实例化键再命中。
// 限定名 `ns::foo()` 由调用者显式指定作用域、语义绕过类成员查找，仍走模板单态化。
//
// 本夹具走完全确定的子集（g++ 为有效 oracle）：
// ① 普通 struct 成员 `pick_member()` 内非限定调用同名成员 `f()`，全局另有
//    模板 `f(const T&)` → 应命中成员 `f()` 返回 -1（若被模板劫持则整 TU 编译失败）；
// ② 类模板 + 类外定义成员 `elt()` 内非限定调用成员 `sign_mask()`，命名空间
//    另有模板 `ns::signop::sign_mask(const T&)` → 应命中成员（复刻真实 wide-int
//    形状，去依赖基类避免与本站正交的「dependent base 未解析」独立墙）；
// ③ 限定调用 `ns::pick<int>(x)` 仍走模板单态化（护栏：证明本站未过度抑制限定
//    名的模板路径）；
// ④ 类内有成员、外层有**同 arity 0 参**函数模板竞争（t7 决例） → 成员仍胜出；
// ⑤ **类模板特化作基类** (`struct Der : Base<int>`)，成员体内非限定调基类成员，
//    外层另有同名全局模板竞争 → 应沿继承链上溯命中基类实例化成员（二轮 CodeReview
//    Blocker 现场，去该修复会被同名全局模板劫持成 200）。
// ⑥ **同短名跨作用域类**（`OuterA::Inner` 与 `OuterB::Inner`、`na::Ns` 与 `nb::Ns`）：
//    守卫真源按短类名建键，后写那份若覆盖前一份会使前者类体内非限定 `nm()` 看不到
//    成员名、被同名零参全局模板劫持成 200 → `index_class` 改用并集(extend)后应命中
//    成员返回 -1（三轮 CodeReview Blocker 现场）。
// 所有输出值为固定、可逐行核对。
#include <cstdio>

// ① 普通 struct + 竞争全局模板
template <typename T> int collision(const T&) { return 100; }
struct S1 {
    int collision() const { return -1; }
    int pick_member() const { return collision(); }  // 非限定, 类作用域命中成员
};

// ② 类模板 + 类外定义 + 命名空间模板竞争 (真实 wide-int 形状的自足版本)
namespace ns {
    namespace signop {
        template <typename T> int sign_mask(const T&) { return 200; }
    }
}
template <typename storage>
class gw {
public:
    int sign_mask() const;
    int elt(unsigned i) const;
};
template <typename storage>
inline int gw<storage>::sign_mask() const { return -1; }
template <typename storage>
inline int gw<storage>::elt(unsigned i) const {
    if (i >= 1u) return sign_mask();  // 非限定, 应命中本类成员
    return 0;
}
struct st {};

// ③ 限定调用护栏: ns::tmpl<int>(x) 应命中模板
namespace ns2 {
    template <typename T> int tmpl(T x) { return (int)x * 3; }
}
struct S2 {
    int via_qual(int x) const { return ns2::tmpl<int>(x); }
};

// ④ 同 arity 竞争 (t7 决例): 全局 0 参模板, 类内成员, 应命中成员
template <typename T> int zero_arity() { return 1000; }
struct S3 {
    int zero_arity() const { return -1; }
    int call() const { return zero_arity(); }
};

// ⑤ 类模板特化作基类 (二轮 Blocker 现场): `Der::h` 内非限定 `basemask()` 沿继承链
//    命中基类实例 `B<int>::basemask()` (返回 -1), 外层同名零参全局模板被遮蔽。
template <typename T = int> int basemask() { return 200; }
template <typename U> struct B {
    int basemask() const { return -1; }
};
struct Der : B<int> {
    int h() const { return basemask(); }
};

// ⑥ 同短名跨作用域类不互擦守卫真源 (三轮 CodeReview Blocker 现场): 两个都叫 `Inner`
//    的嵌套类分属不同外层 (`OuterA`/`OuterB`)、两个都叫 `Ns` 的类分属不同命名空间
//    (`na`/`nb`)。守卫真源按短类名建键时, 后定义那份若**覆盖**前一份, 则 `OuterA::Inner::pick`
//    与 `na::Ns::pick` 内的非限定 `nm()` 看不到成员名、被同名零参全局模板劫持成 200。
//    现 `index_class` 改用**并集** (extend 而非覆盖) -> 命中成员返回 -1。
template <typename T = int> int nm() { return 200; }
struct OuterA {
    struct Inner {
        int nm() const { return -1; }
        int pick() const { return nm(); }
    };
};
struct OuterB {
    struct Inner {
        int other() const { return 0; }
    };
};
namespace na {
    struct Ns {
        int nm() const { return -1; }
        int pick() const { return nm(); }
    };
}
namespace nb {
    struct Ns {
        int other() const { return 0; }
    };
}

int main() {
    S1 a;
    gw<st> b;
    S2 c;
    S3 d;
    Der e;
    OuterA::Inner f;
    na::Ns g;
    int s1 = a.pick_member();      // -1 (命中成员, 非全局模板 100)
    int s2 = b.elt(5);             // -1 (类模板 out-of-class 成员, 命名空间模板 200 被遮蔽)
    int s3 = c.via_qual(7);        // 21 (限定调用走模板路径护栏)
    int s4 = d.call();             // -1 (t7 决例: 同 arity 竞争仍命中成员)
    int s5 = e.h();                // -1 (类模板特化基类成员遮蔽同名全局模板)
    int s6 = f.pick();             // -1 (同短名嵌套类跨外层, 不互擦守卫真源)
    int s7 = g.pick();             // -1 (同短名类跳命名空间, 不互擦守卫真源)

    printf("s1=%d\n", s1);
    printf("s2=%d\n", s2);
    printf("s3=%d\n", s3);
    printf("s4=%d\n", s4);
    printf("s5=%d\n", s5);
    printf("s6=%d\n", s6);
    printf("s7=%d\n", s7);
    return (s1 == -1 && s2 == -1 && s3 == 21 && s4 == -1 && s5 == -1 && s6 == -1 && s7 == -1) ? 0 : 1;
}
