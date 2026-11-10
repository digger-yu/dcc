// D612: **书写给出属主段**的 template-id (`A::Box<4>::got` / `O::A::NBox<5>::got` /
//   `A::Box<4> b;` / `n::id<int>(3)`) 在 AST 里必须留住那一段限定链。
//   此前四条限定名出口 (表达式两条 `parse_template_id_tail` 调用点 + 声明子一条 +
//   表达式 template-id 一支) 都只取 `parts.last()`, 于是使用点按**裸末段**问注册表,
//   而成员模板的登记名带类段 (`register_with_prefix`) —— 同一 TU 里两枚同名成员模板
//   使裸名归一必然失败 (`canonical_name` 的「前缀集合 size>1 不猜」, D268 那条纪律),
//   症状不是「这一形不通」而是**整本 TU** 撞 `undeclared tpl static access` /
//   `unknown class type: __dcc_template_Box_n4`。本站修的是语法层丢事实这一侧;
//   书写点**没给出**属主段那一形 (`Box<4>::got` 写在 `A` 的成员体里) 缺的是另一块
//   事实 (书写点的作用域), 按实测留给 `D613`。
#include <cstdio>

// ① 两枚同名成员类模板, 体不同: 值 + 布局两条判据
struct A { template <int V> struct Box { char buf[V]; static const int got = V; };
           template <int V> static int pick() { return V; } };
struct C { template <int V> struct Box { long long payload; static const int got = V * 10; };
           template <int V> static int pick() { return V * 2; } };

// ② 属主段是多段的嵌套链 (`O::A::NBox` / `P::B::NBox`)
struct O { struct In { template <int V> struct NBox { static const int got = V; }; }; };
struct P { struct In { template <int V> struct NBox { static const int got = V + 100; }; }; };

// ③ 命名空间 + 类两段限定, 同名成员模板 (`x::H::SBox` / `y::H::SBox`)
namespace x { struct H { template <int V> struct SBox { static const int got = V; }; }; }
namespace y { struct H { template <int V> struct SBox { static const int got = V + 7; }; }; }

// ④ 别名模板以**限定拼写**出现在表达式里 (M29 展开不许因带作用域段而失效)
namespace n { template <class T> struct wrap { using type = T; };
              template <class T> using Al = wrap<T>; }

// ⑤ 裸限定的函数模板调用 (`n::id<int>` / `::g<int>` —— 全局标记那一段必须剥掉)
namespace m { template <class T> T id(T v) { return v; } }
template <class T> T g(T v) { return v + 1; }

// ⑥ 同一实参、两枚不同实体: 两枚重载形参类型必须不同 (塌成一枚就是重定义)
void take(A::Box<4>) { printf("overload 1\n"); }
void take(C::Box<4>) { printf("overload 2\n"); }

// ⑦ **限定返回类型**那一条 template-id 出口 (自由函数声明位): 四条出口各自掉过
// 同一段属主链, 少修一条就少一形通路 (实测这一形修前是 `unknown class type:
// __dcc_template_Box_n4`, 与 ⑤ 同一句但走的是另一处 `parts.last()`)
struct G { template <int V> struct Wrap { char buf[V]; static const int got = V; }; };
struct K { template <int V> struct Wrap { long long payload; static const int got = V * 10; }; };
G::Wrap<2> mk();
K::Wrap<2> mk2();
G::Wrap<2> mk() { G::Wrap<2> w; w.buf[0] = 5; return w; }
K::Wrap<2> mk2() { K::Wrap<2> w; w.payload = 6; return w; }

int main() {
    printf("owner_value %d\n", (int) A::Box<4>::got);
    printf("other_owner_value %d\n", (int) C::Box<4>::got);
    printf("layout %d %d\n", (int) sizeof(A::Box<4>), (int) sizeof(C::Box<4>));
    printf("member_fn_tpl %d %d\n", A::pick<3>(), C::pick<3>());
    printf("nested_chain %d %d\n", (int) O::In::NBox<5>::got, (int) P::In::NBox<5>::got);
    printf("two_ns_owner %d %d\n", (int) x::H::SBox<4>::got, (int) y::H::SBox<4>::got);
    A::Box<2> a_local; C::Box<2> c_local;
    a_local.buf[0] = 3; c_local.payload = 9;
    printf("local_decl %d %d %d\n", (int) A::Box<2>::got, (int) a_local.buf[0], (int) c_local.payload);
    printf("alias_qualified %d %d\n", (int) n::Al<int>::type(6), (int) n::Al<int>::type(7));
    printf("qualified_call %d %d\n", (int) m::id<int>(3), (int) ::g<int>(4));
    take(A::Box<4>{});
    take(C::Box<4>{});
    G::Wrap<2> gw = mk();
    K::Wrap<2> kw = mk2();
    printf("ret_type_exit %d %d %d\n", (int) G::Wrap<2>::got, (int) gw.buf[0], (int) kw.payload);
    return 0;
}
