// D603: 「限定枚名作非类型模板实参」这一族在**实例落地**时的三半判据。
//   ① 折叠的形状判据要认得「拼成裸名的限定名」(`Ident("Owner::E14::z")`), 否则那条
//      初值连未决池都不进 —— 永不重折 (实测 `missing=false`, 使用点读一枚没写过的槽);
//   ② 未决池必须在**本类成员体开建之前**收一遍: 普通类的成员体就在同一遍里建,
//      而 `实例::got` 的取值只问那张表;
//   ③ 枚名自己是一级作用域 ([basic.lookup.qual]/1): `E14::zz` 的值要能在注册表同一张
//      `scope_consts` 里问到, 否则实参停在「一个名字」上 —— 实例按名建键,
//      `char buf[V]` 的边界折不出 ⇒ 静默坏布局 (实测 `sizeof` 读 1 / g++ 6)。
#include <cstdio>

// ① + ② —— 从属主自己的成员体里请求嵌套模板的实例 (四种拼写同一个数)
struct Owner {
    enum E14 : int { z = 4 };
    template <int V> struct Box { static const int got = V; };
    template <int V> struct Twice { static const int got = V; static const int twice = got * 2; };
    int bare() { return (int) Box<(int) E14::z>::got; }
    int written() { return (int) Box<(int) Owner::E14::z>::got; }
    int qualified_tpl() { return (int) Owner::Box<(int) Owner::E14::z>::got; }
    int mixed() { return (int) Owner::Box<(int) E14::z>::got; }
    int second_order() { return (int) Twice<(int) Owner::E14::z>::twice; }
};

// ③ —— 枚名作作用域: 全局枚 / 命名空间枚 / 成员枚 / 带 cast / 二阶
enum G14 : int { gz = 6 };
namespace ns { const int nk = 7; enum N14 : int { nz = 5 }; }
struct Outer { enum O14 : int { oz = 3, oz2 = oz * 2 }; };
template <int V> struct Sized { char buf[V]; static const int got = V; };
template <int V> struct WithNs { static const int got = V; static const int plus = V + ns::nk; };

// 需要「整型常量表达式」的两个语境 (本站修前这两形连 TU 都编不过或读回垃圾)
int bound_use() { char buf[Sized<(int) Outer::O14::oz2>::got]; (void) buf; return (int) sizeof(buf); }
int case_use() { int acc = -1; switch (6) { case (int) G14::gz: acc = 1; break; default: break; } return acc; }

int main() {
    Owner o;
    printf("bare %d\n", o.bare());
    printf("written %d\n", o.written());
    printf("qualified_tpl %d\n", o.qualified_tpl());
    printf("mixed %d\n", o.mixed());
    printf("second_order %d\n", o.second_order());
    printf("global_enum_scope %d\n", (int) sizeof(Sized<(int) G14::gz>));
    printf("ns_enum_scope %d\n", (int) sizeof(Sized<(int) ns::N14::nz>));
    printf("member_enum_scope %d\n", (int) sizeof(Sized<(int) Outer::O14::oz>));
    printf("cast_arg %d\n", (int) sizeof(Sized<(int) G14::gz>));
    printf("ns_plus %d\n", (int) WithNs<(int) G14::gz>::plus);
    printf("bound_use %d\n", bound_use());
    printf("case_use %d\n", case_use());
    printf("literal_control %d\n", (int) sizeof(Sized<3>));
    return 0;
}
