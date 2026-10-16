// 缺陷 (template-id 作成员类型 + 类内 static const 作值):
//
// (A) 类内的数据成员, 其类型是一个带实参表的模板名 (`Vec<T, N> m_field;`)。
//     [class.mem] 允许成员的类型是 template-id。早前 native parser 的类体 ident
//     起始分支只枚举了第二 token 为 `(` / ident / `*` / `&` / 关键字 / `::` 五种
//     形态, 独独漏了 `<`, 于是 `Box<int, 4> m_a;` 整条成员声明落进
//     `Err(Unsupported("class member"))`, 被顶层容错降级成 `CppDecl::Opaque`:
//       * 通过字段名访问    → `undeclared identifier: m_a`
//       * 通过对象访问成员  → `member 'm_a' not found`
//     GCC libcpp `include/rich-location.h:554` 的
//     `semi_embedded_vec <location_range, ...> m_ranges;` 正是这一形状
//     (16 个 TU 里 12 个卡在这里)。
//     修法: ident + `<` 走 parse_member_decl_qualified —— 用 parse_mangle_type 作
//     单一语法真源吞掉 template-id 类型, 再据其后续 token 判定 变量/成员函数/函数指针。
//
// (B) 类内带初值的整型 `static const` / `constexpr` 成员是编译期常量
//     ([class.static.data]/[dcl.constexpr]), 限定访问 `C::K` 必须折成字面量。
//     早前 sema 的限定名取值路径把数据成员一律按 Field/Global 引用处理, 对
//     `Field` 直接报 `'K' is not a value` (K 从未分配存储)。
//     修法: 限定访问解析到带 class_const_value 的 Field/Variable 时走 const_int_expr。
//
// (C) 把类内 static const 的名字直接作为**非类型模板实参** (`Box<int, CAP> m_c;`)。
//     [temp.arg.nontype] 允许常量名作 NTTP。parser 的模板实参分支上下文无关:
//     裸名 `CAP` 不当场是字面量就整体进类型分支, 编成 `MangleType::Class("CAP")`;
//     实例化时这个实参被绑到 `template<...,int N>` 的 N 上, `return N` 就变成
//     裸 `Ident("CAP")` → sema 报 `undeclared identifier: CAP` (libcpp
//     `rich-location.h` 的 `semi_embedded_vec<location_range, STATICALLY_ALLOCATED_RANGES>`
//     正是 12/16 TU 的统一首错)。
//     修法: `TemplateRegistry::fold_arg` 对 `Class(name)` 形态的实参调用
//     `resolve_bare_nttp_name` —— 仅当该 name 既非已登记的类/模板/别名 (否则是合法
//     类型实参), 又唯一命中某普通类的 `static const` 常量表时, 才折成 `NonType` 值。
//
// 注: 若模板成员是**依赖边界数组** (`T items[N];`, 下标是 NTTP 形参), 那是
//     "模板内依赖数组边界" 这条**独立**空缺 (见 parser.rs 声明符维度循环注释:
//     维度依赖非类型形参时 parser 阶段无从求值), 需给 `MangleType::Array(_, i64)`
//     引入符号维度表示, 不在本夹具覆盖内 —— 本夹具的非类型参一律用标量成员承载。
//
// 交叉验证口径: 全部观察值自己 printf 出来, 与 g++ 逐行比。
#include <cstdio>

// 模板带类型参 + 非类型参 (非类型参仅影响 capacity, 用普通标量成员避免牵入数组下标)
template <typename T, int N>
struct Box {
    T value;
    int n;
    Box() : value(T()), n(0) {}
    int capacity() const { return N; }
    int count() const { return n; }
    void store(T v) { value = v; n = 1; }
    T load() const { return value; }
};

// (A) 数据成员类型是 template-id (字面量 NTTP), 以及同类的第二个成员
struct Holder {
    Box<int, 4> m_a;      // 修复前: 整条声明被降级 Opaque
    Box<double, 2> m_b;   // 第二个 template-id 成员, 验证不被吞并
    int probe() const { return m_a.count() + (m_b.capacity() * 10); }
};

// (A)+(B) 成员类型是 template-id, 且类内有 static const 整型常量供限定访问
struct WithStatic {
    static const int K = 3;
    Box<int, 8> m_v;      // template-id 成员 (字面量 NTTP)
    int kplus() const { return K + 1; }   // 非限定引用类内 static const 作值
};

// (C) 类内 static const 的名字作非类型模板实参 (NTTP-名折叠)
struct WithNttpArg {
    static const int CAP = 5;
    Box<int, CAP> m_c;    // 修复前: undeclared identifier: CAP
    int twice_cap() const { return CAP * 2; }   // 同一常量的非限定作值
};

int use_static_value() { return WithStatic::K * 10; }  // 限定访问 static const 作值

int main() {
    // 1. 直接成员访问 (template-id 字段)
    Holder h;
    h.m_a.store(42);
    h.m_b.store(3.5);
    printf("a.count=%d a.load=%d b.load=%d\n",
           h.m_a.count(), h.m_a.load(), (int)h.m_b.load());
    printf("probe=%d\n", h.probe());

    // 2. 经指针访问 template-id 成员
    Holder *p = &h;
    printf("p->a.count=%d\n", p->m_a.count());

    // 3. template-id 成员 + static const 作值 (限定与非限定)
    WithStatic w;
    w.m_v.store(7);
    printf("w.v.load=%d w.v.cap=%d w.kplus=%d K=%d use=%d\n",
           w.m_v.load(), w.m_v.capacity(), w.kplus(), WithStatic::K, use_static_value());

    // 4. NTTP-名 (类内 static const 作非类型模板实参) 折叠进实例
    WithNttpArg c;
    c.m_c.store(9);
    printf("c.m.load=%d c.m.cap=%d c.twice=%d CAP=%d\n",
           c.m_c.load(), c.m_c.capacity(), c.twice_cap(), WithNttpArg::CAP);

    return 0;
}
