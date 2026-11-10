// 缺陷 (D310: `decltype(expr)` 在**类型位置**被折成 `int`, 而 `decltype(expr)::name`
// 这一形根本解析不出来):
//
// GCC `config/ax_cxx_compile_stdcxx.m4` 的 C++14 探针 `test_rvalue_references` 写
// `static_assert(decltype(f(i))::value == 1, "");` —— configure 判定「这台机器的 C++
// 编译器支持 C++14」的门禁, 编不过它 configure 直接终止。同一形在 GCC 树里另有 5 处
// (`grep -rl 'decltype *(.*)::' gcc libcpp`)。两条根因各在一层:
//   1. **类型位置**: parser 的 decltype 分支解析完操作数就把它丢掉 (`let _expr = …`)
//      并 `return MangleType::Int`, 源码注释自称「简化」。于是
//      `struct Point{…}; Point p; decltype(p) q;` 把 `q` **静默声明成 int** ——
//      尺寸、对齐、成员访问全错, 编译一声不响 (与本项目红线禁止的「静默错值」同族,
//      也正是 `ArrayBound::Deferred` 当初修掉的那个形状);
//   2. **表达式位置**: `parse_primary` 的限定分支只从 `Ident` 起步, 而
//      [expr.prim.id.qual]/2 允许 nested-name-specifier 是一个 **decltype-specifier**。
//      `decltype` 开头的前缀在这里直接解析失败 → 整条声明被顶层容错降级成 Opaque,
//      报出来的却是 `unsupported statement kind: OpaqueStmt(...)` —— 看不出真正缺的是语法。
//
// 修法 (一条事实一处真源):
//   - 类型层新增 `MangleType::DecltypeOf(Rc<DeferredDecltype>)`, 负载是**操作数表达式
//     本身** + 其源码原文, 形状与 [`ArrayBound::Deferred`] 同族 (规则按表达式种类分岔,
//     类型层表达不了); `Sema::convert_type` 落位这一支, 于是指针/引用/数组/形参/字段
//     等所有声明形态一次到位, 不必在每个声明点各写一遍;
//   - 语法层 `parse_primary` 新增 `decltype ( expr ) (:: seg)+` 一条臂, 操作数交给
//     **同一座** [`parse_decltype_operand_after_lparen`] 真源, 与类型位置不再各写一份;
//   - 求值层新增 `CppExpr::DecltypeQualified`, 前缀折成类之后, 末段交给
//     `static_member_of_class_scope` (内部只问 `lookup_in_class`, 已含基类链) ——
//     「写类名 `C::m`」「写 template-id `C<args>::m`」「写 `decltype(e)::m`」三种书写
//     因此不可能选中不同符号;
//   - `static_assert` 的折叠入口是 `&self`, 而 decltype 前缀的类型只有 `&mut self` 那条
//     权威答得出, 于是在进折叠器之前把这一形换成字面量 (`prefold_decltype_qualifier_consts`),
//     折叠器一行规则都不加。节点身份按 `Rc` **指针**配对, 不按原文 —— 同一 TU 里两处同拼写
//     的 `decltype` 完全可以指不同的类, 按文本配对就是静默绑错值。
//
// 已知残差 (本站不假装完成): [expr.decltype]/5-6「非成员表达式按值类别补引用」需要
// 值类别, 而 `HirExpr` 只携带 (kind, ty)。于是 `decltype((x))` 对 `int x` 本站给 `int`
// 而非 `int&`。补它要先补 HIR 的值类别, 不是本站能顺手带上的 —— 本站只覆盖 /3-4
// (id-expression 与类成员访问取声明类型)。

#include <cstdio>

struct Point {
    static const int kind = 7;
    static int scale(int v) { return v * 3; }
    struct Nested {
        static const int depth = 4;
    };
    int x, y;
};

template <int N>
struct answer {
    static constexpr int value = N;
};

answer<7> chosen() { return answer<7>(); }

Point make_point() { Point p; p.x = 1; p.y = 2; return p; }

int main() {
    Point p;
    p.x = 5;
    p.y = 6;

    // (1) 类型位置: `decltype(p)` 必须是 Point 那个类, 不是 int。
    printf("size=%zu %zu\n", sizeof(decltype(p)), sizeof(Point));
    decltype(p) q = make_point();
    printf("field=%d %d\n", q.x, q.y);

    // (2) decltype-specifier 作前缀的静态常量 —— configure 门禁那一形。
    printf("qual_const=%d\n", decltype(p)::kind);

    // (3) 同一前缀上的静态成员函数。
    printf("qual_fn=%d\n", decltype(p)::scale(9));

    // (4) 前缀之后还有中间段 (嵌套类)。
    printf("qual_nested=%d\n", decltype(p)::Nested::depth);

    // (5) 前缀的操作数是一次函数调用 (返回类型才是那个类)。
    printf("qual_from_call=%d %d\n", decltype(make_point())::kind,
           decltype(make_point())::scale(1));

    // (6) 前缀的操作数是一次返回类对象的函数调用, 末段是 `static constexpr`。
    //
    // NOTE: 这一组原本写的是「三个重载各选一个特化」(`pick(int&)` /
    // `pick(const int&)` / `pick(int&&)`) —— 那正是 configure C++14 门禁
    // `11__test_rvalue_references` 的真形。它挡在两站**之外**的两条缺陷上, 与本站
    // 要证的 `decltype` 无关, 各自留了 reproducer:
    //   D311 —— `MangleType` 里根本没有 `T&&` 这个值 (parser 把 `TokKind::Amp` 与
    //          `TokKind::AndAnd` 走同一支), 于是 `f(int&)` 与 `f(int&&)` 得到同一个
    //          链接名 `f_Ri` ⇒ 链接期 `multiple definition of 'f_Ri'`;
    //   D312 —— 重载可行性判据忽略实参的 const: `const int c; f(c)` 照样选中
    //          `f(int&)`, 而 g++ 那里这条绑定根本不成立。
    // 两条都是**静默绑错实现** (发出去的对象带着错答案), 比编不过危险, 各自另案修。
    printf("from_fn=%d\n", decltype(chosen())::value);

    // (7) 同一个类用三种书写访问同一个成员, 值必须一致 (单源性判据)。
    printf("three_spellings=%d %d %d\n", Point::kind, decltype(p)::kind,
           p.kind);
    return 0;
}
