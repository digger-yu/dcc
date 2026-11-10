// D436 [class.base.init]/3: mem-initializer-id 可以写成 **simple-template-id**
// (`: stor<false,true>(x)`), g++ 收。修前 `parse_ctor_init_list` 在成员名之后只认得一个
// 标识符, 一遇 `<` 就退化成「裸名字 + 默认初始化」, 于是 `<false,true>(x)` 整段留在
// 构造头后面, `parse_ctor` 失败, 顶层容错把**整条成员声明降级成 Opaque** —— 实测
// `unparsable class member declaration in class 'der2'`。坏的不止拒绝: 那条诊断自己写着
// 「它不会被登记成字段, 因此本类的尺寸/偏移都是错的」, 即同一条声明里它**后面的字段一起被吞**。
//
// 落地按「与基类子句同一条算路, 一处消解」:
//   * 解析端 `CppCtorInit::template_args` 用与 `BaseSpec::template_args` 同一个
//     `parse_template_args_until_gt` 收实参表 (不新增第二份闭合算法);
//   * 消解点在 native `replace_template_types_in_decl` 的 Ctor 臂, 用与基类子句同一枚
//     `reg.instance_class_name(...).unwrap_or_else(declared_instance_name)` 把 id 摊成
//     实例名 —— 「同源」由结构保证, sema 的 `resolve_mem_init_id` 于是拿到的是已代入的名字,
//     不需要在决议端再比一次 `<…>` 拼写 (那正是本站明令避免的第二份字符串比对)。
//
// 反向件 (防修法过宽 / 防摊错实参):
//   * B 格 —— 同一 TU 里同时实例化 `sel<1,4>` 与 `sel<4,1>` 两枚特化, mem-init 落错那枚
//     会读出 `401` 而不是 `104`; 这一格钉「实参表按顺序进 key, 不能取首枚同名实例」。
//   * C 格 —— 限定 template-id (`: ns::sel2<7>(x)`), 走 `name.contains("::")` 那半条算路。
//   * D 格 —— 花括号形态 (`: sel<2,3>{x}`), 摊名之后 `braces` 位必须保留 (列表初始化 vs
//     直接初始化在窄化判据上不同形)。
//   * E 格 —— **模板**里的非依赖 template-id (`derT` 的基类与 id 都是 `sel<0,5>`),
//     这一格走 template.rs 的 `substitute_decl` 实例化路径, 验证实参表在那里被透传而不是丢弃。
#include <cstdio>

struct Base { long v; Base() : v(0) {} Base(long x) : v(x) {} };

// 非类型形参编码进 tag, 让「落错特化」一眼可辨。
template <int A, int B> struct sel : Base {
    long tag;
    sel() : tag(-999) {}
    sel(long x) : Base(x), tag(A * 100 + B) {}
};

// A 格: D436 最小形 —— 普通派生类, template-id mem-init。
struct DA : sel<2, 3> {
    long o;
    DA(long x) : sel<2, 3>(x), o(9) {}
};

// B 格 (反向件): 两枚特化共存, 摊错实参则读 401。
struct DB : sel<1, 4> {
    DB(long x) : sel<1, 4>(x) {}
};
struct DB2 : sel<4, 1> {
    DB2(long x) : sel<4, 1>(x) {}
};

// C 格 (反向件): 限定 template-id。
namespace ns {
template <int A> struct sel2 : Base {
    long tag;
    sel2(long x) : Base(x), tag(A) {}
};
}
struct DC : ns::sel2<7> {
    DC(long x) : ns::sel2<7>(x) {}
};

// D 格 (反向件): 花括号形态, 摊名后 braces 位必须保留。
struct DD : sel<2, 3> {
    long o;
    DD(long x) : sel<2, 3>{x}, o(8) {}
};

// E 格 (反向件): 模板里的非依赖 template-id —— 走 substitute_decl 那条实例化路径。
template <typename T> struct DT : sel<0, 5> {
    DT(long x) : sel<0, 5>(x) {}
};

// F 格 (D437): mem-init id 写成**裸模板名** (`: sel(x)`) 而基类是它的特化 (`: sel<5,6>`) ——
// [class.base.init]/2 + [class.name]/2 说这个裸名指的就是那枚直基。修前 sema 拿不到源模板名,
// 报 `class 'DF' does not have any field named 'sel'`。消解点在 native 类摊平臂 (与基类子句
// 同一条算路), 把裸名 id 摊成 `__dcc_template_sel_n5_n6`。tag=506。
struct DF : sel<5, 6> {
    DF(long x) : sel(x) {}
};

// G 格 (D437 反向件): 同名**数据成员**遮蔽裸模板名基类 —— [class.base.init]/9 类作用域查找
// 先于基类 (D425 同一条序)。`sel(3)` 初始化的是字段 `sel` (long), 基类走默认构造 (tag=-999)。
// 若摊裸名时不看字段名集合, 会把这条改成落基类 → 读到 `3 506`; 正确读数是 `3 -999`。
struct DG : sel<5, 6> {
    long sel;
    DG() : sel(3) {}
};

int main() {
    DA a(20);
    printf("A %ld %ld %ld\n", a.v, a.tag, a.o);
    DB b(30);
    DB2 b2(31);
    printf("B %ld %ld %ld %ld\n", b.v, b.tag, b2.v, b2.tag);
    DC c(40);
    printf("C %ld %ld\n", c.v, c.tag);
    DD d(50);
    printf("D %ld %ld %ld\n", d.v, d.tag, d.o);
    DT<long> e(60);
    printf("E %ld %ld\n", e.v, e.tag);
    DF f(70);
    printf("F %ld %ld\n", f.v, f.tag);
    DG g;
    printf("G %ld %ld %ld\n", g.v, g.tag, g.sel);
    return 0;
}
