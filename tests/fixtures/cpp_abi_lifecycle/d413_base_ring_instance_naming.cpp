// D413 ①：mem-initializer 的**基类那一格**要按实例类的真实身份去问构造判据。
//
// 修前两形都实测过（不是推测）：
//  1. 表按**书写名**建键，而类模板实例的类体里那条 mem-init 的 id 已被代入成**注册名**
//     （与 sema 的 `substitute_init_id` 同一条代入）⇒ 查不中 ⇒ 连请求都不发：
//     `gw<stor<int>> xi (7L);` 停在
//     `no matching function for call to '__dcc_template_stor_int::__dcc_template_stor_int(long &)'
//      while initializing base '__dcc_template_stor_int'`（使用点 `__dcc_template_gw_t_stor_int`）。
//  2. 请求端自己拼实例名（`instantiated_class_name(书写名, 未折叠实参)`），登记端走的是
//     「规范名 + [`TemplateRegistry::fold_args`]」那一条桥 ⇒ 实参是依赖常量表达式时算出
//     **两个名字**：请求端 `__dcc_template_gw_t_stor_tm_tr_long_se_tm_tr_long_hdp`，
//     登记端 `__dcc_template_gw_t_stor_n0_n0` ⇒ 候选表查空，墙停在
//     `conversion from 'long' to non-scalar type '__dcc_template_gw_t_stor_n0_n0' in
//      initialization`。这一形就是 generator 榜首 22 枚 TU 的那堵墙：
//     `gcc/wide-int.h:2214` 的 `WIDE_INT_REF_FOR (T) xi (x);`，其尖括号里的实参正是
//     `wi::int_traits <T>::is_sign_extended` 这类依赖常量子式（修后 22 枚全部越过它）。
//
// 判据是**值**而不是「编得过」：`sref(long)` 写 `x * 2`，`stor` 的成员模板构造按 `SE`
// 写 tag = 70 / 7，`gw` 的成员模板构造写 outer = x + 100 —— 于是「选中哪一条构造、
// 选中哪个实例」在三格读数上分得开；默认那一条各写 -1 / 0 / 0，静默退化成默认构造时
// 读数立刻变。
//
// 本站明确**不收**的三形（按实测另登红线，不在这里顺手修）：
//  * mem-init 的 id 写成 **template-id**：`struct der2 : stor<false,true> { der2(const long& x)
//    : stor<false,true>(x) {} }` ⇒ 前端 `unparsable class member declaration in class 'der2'`
//    （诊断自己写明「不会被登记成字段，本类的尺寸/偏移都是错的」）；
//  * mem-init 的 id 写成**裸模板名**而基类是它的特化：`struct der1 : stor<false,true> {
//    der1(const long& x) : stor(x) {} }` ⇒ sema `class 'der1' does not have any field named
//    'stor'`（g++ 同形收，值 `10 7 1`）；
//  * **实例类**的拷贝初始化：`stor<false,true> dst = src;` ⇒ `cannot convert
//    '__dcc_template_stor_n0_n1' to 'long' in explicit cast` —— 带 catch-all 成员模板构造的
//    普通类同形是好的（`cp dst = src;` 与 g++ 同值），缺的是「实例类里那条隐式拷贝构造
//    排在同签名成员模板特化之前」那一问，与 `D429` 同一族但另一根。
#include <cstdio>

// 最外层的存储：默认写 -1，`long` 版写 x*2。
struct sref {
    long v;
    sref() : v(-1) {}
    sref(long x) : v(x * 2) {}
};

// 中间层：类模板，构造是**成员模板**且写在类外（`generic_wide_int` 的书写形态）。
// tag 按 SE 分岔 ⇒ 折叠后的非类型实参选错实例时在值上看得出来。
template<bool SE, bool HDP> struct stor : sref {
    long tag;
    stor() : sref(-1), tag(0) {}
    template<typename T> stor(const T& x);
};
template<bool SE, bool HDP> template<typename T>
stor<SE,HDP>::stor(const T& x) : sref((long)x), tag(SE ? 70 : 7) {}

// 最外层：基类子句就是一个类型形参（`generic_wide_int : public storage` 那一形）。
template<typename storage> struct gw : storage {
    long outer;
    gw() : outer(0) {}
    template<typename T> gw(const T& x);
};
template<typename storage> template<typename T>
gw<storage>::gw(const T& x) : storage(x), outer((long)x + 100) {}

// 依赖常量子式的来源（`wi::int_traits <T>::is_sign_extended` 那一形）。
template<typename T> struct tr { static const bool se = false; static const bool hdp = true; };

// 基类子句是类型形参、但**宿主类是普通类模板实例**：id 代入成特化名后仍要问得着。
template<typename S> struct der3 : S {
    long o;
    der3(const long& x) : S(x), o(3) {}
};

// 反向件一：基类构造收**两条**实参 —— 那条圈按 `args.len() != 1` 放过，值必须照常。
struct two { long a, b; two(long x, long y) : a(x), b(y) {} };
struct need : two { need(const long& x) : two(x, x + 1) {} };

// 反向件二：类 → 类的初始化走拷贝那条轴，这一圈必须**看穿引用**把 `const cp&` 认成类实参
// 然后放过。`cp` 同时带一条用户拷贝构造与一条 catch-all 成员模板构造 ⇒ 圈若越界认领，
// 物化出的 `cp::ctor<cp>` 会撞上它自己的拷贝构造（实测 `redefinition of 'cp'`）；
// 而「选中哪一条」在值上分得开（拷贝写 o.v + 1，模板构造写 x * 2）。两圈各一格。
struct cp {
    long v;
    cp() : v(-1) {}
    cp(const cp& o) : v(o.v + 1) {}
    template<typename T> cp(const T& x) : v((long)x * 2) {}
};
struct baseh : cp { baseh(const cp& o) : cp(o) {} };
struct memh { cp slot; memh(const cp& o) : slot(o) {} };

template<typename T> long deep(const T& x) {
    gw<stor<tr<T>::se, tr<T>::hdp>> c(x);
    return c.v + c.tag + c.outer;
}

int main() {
    // A/B：基类是特化、实参是字面量 —— 两个不同的实例，值分得开。
    gw<stor<false,false>> a(5L);
    printf("A %ld %ld %ld\n", a.v, a.tag, a.outer);
    gw<stor<true,false>> b(5L);
    printf("B %ld %ld %ld\n", b.v, b.tag, b.outer);
    // C：实参是依赖常量子式（修前算出另一个名字 ⇒ 候选表查空）。
    gw<stor<tr<long>::se, tr<long>::hdp>> c(5L);
    printf("C %ld %ld %ld\n", c.v, c.tag, c.outer);
    // D：普通类模板实例的基类子句由类型形参代入成特化。
    der3<stor<false,true>> d(5L);
    printf("D %ld %ld %ld\n", d.v, d.tag, d.o);
    // E/F：请求点在**实例化出来的函数模板体**里（`wi::fits_uhwi_p<long>` 那一圈）。
    printf("E %ld\n", deep<long>(5L));
    printf("F %ld\n", deep<int>(3L));
    // G：反向件一。
    need g(5L);
    printf("G %ld %ld\n", g.a, g.b);
    // H/I：反向件二（基类一圈与成员一圈各一格）。
    cp src;
    src.v = 11;
    baseh h(src);
    memh i(src);
    printf("H %ld %ld\n", h.v, src.v);
    printf("I %ld %ld\n", i.slot.v, src.v);
    return 0;
}
