// D613: 「书写点作用域」这一块事实必须长在节点上 —— 相对拼写按**书写它的那一层**补全。
// 覆盖面 (逐行打印, 与 g++ 逐值对照):
//   ① 类外定义里的裸名 (`int A::f(){ Box<4>::got; }`)
//   ② 同一份书写 `Shadow::v` 在两个书写点作用域里两个答案 (`A` 里 9 / `D` 里 1)
//   ③ 裸名与限定名两种书写 = 同一枚实体 ([temp.spec]/5), 且**布局**也按书写点取值
//   ④ 两枚同名成员模板分属两枚普通类, 都用裸名书写 (D612 移交的 `z1`/`z3`)
//   ⑤ 派生类书写点沿基类链找到那枚成员模板 ([basic.lookup.classref])
#include <cstdio>

enum Shadow : int { v = 1 };

struct A {
    enum Shadow : int { v = 9 };
    template <int N> struct Box { static const int got = N; char buf[N]; };
    int bare() { return (int) Box<4>::got; }
    int qual() { return (int) A::Box<4>::got; }
    int shadow_value() { return (int) Box<Shadow::v>::got; }
    int shadow_size() { return (int) sizeof(Box<Shadow::v>); }
    int box_size() { return (int) sizeof(Box<4>); }
    int rel();  // 类外定义, 书写点仍是 A
};

struct C {
    template <int N> struct Box { static const int got = N + 100; };
    int rel() { return (int) Box<4>::got; }
};

struct D {
    int shadow_value() { return (int) Shadow::v; }
    int box_value() { return (int) A::Box<Shadow::v>::got; }
};

struct Base { template <int N> struct Box { static const int got = N * 7; }; };
struct Derived : Base { int via_base() { return (int) Box<3>::got; } };

int A::rel() { return (int) Box<6>::got; }

int main() {
    A a;
    C c;
    D d;
    Derived dd;
    printf("out_of_class %d\n", a.rel());
    printf("bare %d qual %d\n", a.bare(), a.qual());
    printf("one_entity_layout %d %d\n", a.box_size(), a.shadow_size());
    printf("writer_scoped_value %d %d\n", a.shadow_value(), d.shadow_value());
    printf("two_same_name_bare %d %d\n", (int) A::Box<4>::got, c.rel());
    printf("base_class_writer %d\n", dd.via_base());
    printf("qualified_from_other_scope %d\n", d.box_value());
    return 0;
}
