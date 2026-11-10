// D610: 模板实参里**省掉属主的枚限定拼写** (`E14::z`, 属主 `A` 写在语法上却省在书写上)。
//   本站修的是注册表那一侧: 相对拼写只有「全 TU 里这枚枚名唯一对应一个属主作用域」时才敢
//   补出那一段 (取值仍走同一座 `scope_const`, 不新建第二套口径)。
//   折不出的后果不是报错而是实参停在「一个名字」上: 实例**按名建键**, 于是
//   ① 同一特化的两种拼写落进两枚实体 (D170 红线 = 两份布局),
//   ② 实例体里 `char buf[V]` 的边界与 `enum K { got = V }` 都取不到值 (静默坏布局 / 假拒)。
//   反向件: 同名枚有两枚及以上时一律不动 —— 书写点的词法作用域注册表手上没有, 挑一枚就是
//   静默错值 (那一族归 `D611`)。
#include <cstdio>

// 唯一属主 —— 成员枚的相对拼写 (取值 / 边界 / 实例内枚量 / 二阶 / 两种拼写同一枚实体)
struct A {
    enum E14 : int { z = 4 };
    template <int V> struct Box { static const int got = V; char buf[V]; };
    template <int V> struct Twice { static const int got = V; static const int twice = got * 2; };
    template <int V> struct EK { enum K { got = V }; };
    int value_and_size() { return (int) Box<(int) E14::z>::got + (int) sizeof(Box<(int) E14::z>); }
    int bound() { return (int) sizeof(Box<(int) E14::z>); }
    int in_instance_enum() { return (int) EK<(int) E14::z>::got; }
    int second_order() { return (int) Twice<(int) E14::z>::twice; }
    int two_spellings() {
        return (int) Box<(int) E14::z>::got + (int) Box<(int) A::E14::z>::got
             + (int) sizeof(Box<(int) E14::z>);
    }
    int case_label() { int acc = -1; switch ((int) E14::z) { case (int) E14::z: acc = 1; break; default: break; } return acc; }
};

// 唯一属主 —— 命名空间枚的相对拼写 (写在同一个 namespace 体内, 与 g++ 的查找路径同形)
namespace n {
    enum EN : int { w = 5 };
    template <int V> struct Sized { char buf[V]; static const int got = V; };
    int probe() { return (int) Sized<EN::w>::got + (int) sizeof(Sized<EN::w>); }
}

// 控制组: 完整拼写 (D603 那一半, 一直绿) 与字面量两形。
// 「歧义相对拼写」(`Dup::v` 有三枚同名成员枚) **不在本夹具里** —— 实测它与本 TU 里另一枚
// 同名成员模板 `Box` 相撞时整本 TU 编不过 (`undeclared tpl static access: got`),
// 那一形是 `D612`, 与歧义折叠本身无关; 折叠侧的「不许猜」判据由 `template.rs` 的
// `d610_relative_enum_qualifier_folds_only_under_a_unique_owner` 直接问注册表钉住。
struct Outer { enum O14 : int { oz = 3 }; };
template <int V> struct Sized { char buf[V]; static const int got = V; };

int main() {
    A a;
    printf("value_and_size %d\n", a.value_and_size());
    printf("bound %d\n", a.bound());
    printf("in_instance_enum %d\n", a.in_instance_enum());
    printf("second_order %d\n", a.second_order());
    printf("two_spellings %d\n", a.two_spellings());
    printf("case_label %d\n", a.case_label());
    printf("ns_relative %d\n", n::probe());
    printf("written_control %d\n", (int) sizeof(Sized<(int) Outer::O14::oz>));
    printf("literal_control %d\n", (int) sizeof(Sized<3>));
    return 0;
}
