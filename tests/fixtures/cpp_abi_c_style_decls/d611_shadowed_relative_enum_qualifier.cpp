// D611: **合成实例类**里写着的「相对枚限定拼写」(`Shadow::v`, 属主那一段省在书写上) 必须按
//   属主链回答, 而不是按实例类落在顶层这件事所够得着的**外层同名枚**回答。
//   本站修的是读取口那一侧的代答条件 (三条准入, 一条不许多一条不许少):
//     ① 限定符单段 (书写给出多段就不是相对拼写, 拿使用点的链重解它是另一条静默错值的路);
//     ② 包围类是合成实例类 (普通类那条「作用域链 + 本类/基类链」本来就按内到外走对了);
//     ③ 本类(含基类)链里没有同名枚 (实例自己带一枚枚时, 那才是 [basic.lookup.qual] 的第一候选)。
//   本站**不**修的两形按实测留给 `D613`: `char buf[N]` 的边界 (实参没折成值 ⇒ 依赖边界 ⇒
//   `Array(_, None)` ⇒ 静默坏布局) 与「书写点在**外层**作用域而实例链最内层另有同名枚」那一形
//   —— 两形缺的是同一块事实: 书写点的作用域。
#include <cstdio>

enum Shadow : int { v = 1 }; // 全局同名枚: 修前它就是那枚被安上来的答案

// ① + ② —— 遮蔽: 成员枚赢全局枚 (取值路, 三条各钉一种坏形状)
struct A {
    enum Shadow : int { v = 9 };
    template <int N> struct Box { static const int got = N; };
    int shadowed() { return (int) Box<Shadow::v>::got; }
    int written_full() { return (int) Box<A::Shadow::v>::got; }
};

// ② 的反面: 书写点根本不在类里 ⇒ 全局那枚就是正解, 代答不许开火
template <int N> struct GBox { static const int got = N; };
int outer_is_correct() { return (int) GBox<Shadow::v>::got; }

// 控制组 (修前修后都必须逐形同): 三枚同名成员枚无全局同名 / 基类链上的枚 / 遮蔽的 enum class /
// 实例体自己带一枚同名枚 (③) / 类内 static const 遮蔽全局同名量 (邻族, `D609` 收的)
struct P { enum Dup { v = 2 }; };
struct Q { enum Dup { v = 5 }; };
struct C { enum Dup { v = 7 };
           template <int N> struct CBox { static const int got = N; };
           int three_owners() { return (int) CBox<Dup::v>::got; } };
struct B { enum EB : int { v = 3 }; };
struct D : B { template <int N> struct DBox { static const int got = N; };
               int base_class() { return (int) DBox<EB::v>::got; } };
enum class K : int { n = 1 };
struct E { enum class K : int { n = 7 };
           template <int N> struct EBox { static const int got = N; };
           int scoped_shadow() { return (int) EBox<(int) K::n>::got; } };
struct F { enum S2 : int { v = 9 };
           template <int N> struct FBox { enum S2 : int { v = 4 }; static const int got = N; };
           int instance_own_enum() { return (int) FBox<S2::v>::got; } };
int sv = 1;
struct G { static const int sv = 9;
           template <int N> struct GBox2 { static const int got = N; };
           int static_const_shadow() { return (int) GBox2<sv>::got; } };

int main() {
    A a; C c; D d; E e; F f; G g;
    printf("shadowed %d\n", a.shadowed());
    printf("written_full %d\n", a.written_full());
    printf("outer_is_correct %d\n", outer_is_correct());
    printf("three_owners %d\n", c.three_owners());
    printf("base_class %d\n", d.base_class());
    printf("scoped_shadow %d\n", e.scoped_shadow());
    printf("instance_own_enum %d\n", f.instance_own_enum());
    printf("static_const_shadow %d\n", g.static_const_shadow());
    return 0;
}
