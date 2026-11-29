// 缺陷 (D202: 经 typedef / 模板实例名到达的**静态成员**与**函数式构造**全部被判成
// 「把类名当值用」):
//
// GCC `gcc/wide-int.h:1292` 的 `wide_int result = wide_int::create (precision);`
// 一行里同时踩到三条规则, 而 dcc 三条都不认:
//   1. [expr.type.conv]/2 —— `wide_int (val, bound)` 这种**函数式记法**构造临时对象,
//      当 `wide_int` 是「指向类的 typedef」时, callee 解析走的是值查找, 于是
//      `identifier 'wide_int' is not a value`;
//   2. [dcl.typedef]/1 + [basic.lookup.qual]/1 —— typedef 名指向类时它就是**那个类的
//      另一个名字**, 可以合法地作限定符前缀 (`wide::create`), 而限定名逐段解析的循环
//      只认 Class / Namespace, 别名段直接报 `'wide' is not a class or namespace`;
//   3. [temp.spec]/4 + [class.static]/2 —— 模板单态化把 `G<int>::create` 的限定符改名
//      成实例类名之后, 表达式形状从 `QualifiedAccess` 变成 `Member(Ident(实例名), ...)`;
//      那条臂原先只试「限定常量」一条路, 剩下就按普通成员访问去 `build_expr(Ident(类名))`
//      ⇒ 又是 `identifier '__dcc_template_...' is not a value`。
// 第 3 条正是 2026-10-15 夜里 generator **24/26** 与 gcc/cp **23/24** 的共同首错 ——
// 之前排行的成因写成「模板实例化/偏特化没选中」, 实际用带位置的诊断一查, 使用点是
// `from` 里的 `wide_int::create`, 与实例化无关 (D196 的轨迹里 `is_sign_extended => Some(1)`
// 已经折对了)。
//
// 修法 (一条事实一处真源):
//   - 函数式构造在 callee 解析处**并进**既有的 `build_class_temporary` —— 与直接写
//     `S(args...)` 同一条路 (构造器选择、临时槽发射都在那里), 不另开第二套构造语义;
//   - 限定符逐段解析增加 `TypeAlias` 分支, 作用域取**被指向的类符号**的 scope
//     (别名符号自己的 scope 是声明处的命名空间, 拿它会查到隔壁名字);
//   - `Member` 臂新增 `static_member_via_class_qualifier`, 走「表达式形状→类」的
//     唯一那座桥 `class_symbol_of_qualifier` (它又用 `class_symbol_named` 的别名穿透),
//     发射节点与 `QualifiedAccess` 臂对同一事实的选择逐字一致 (`HirExprKind::Global`)。
// 静态成员函数虽 `kind == Method` 但 `is_static`, 因此调用点不会补 `this` —— 这条判据
// 沿用 Call 臂已有的 `is_static_callee`, 没有第二份判定。

#include <cstdio>

// (1) 指向类的 typedef + 函数式构造 + 经别名访问静态成员。
struct Storage {
    Storage(int a, int b) : len(a + b) {}
    static int create(int p) { return p * 3; }
    static const int tag = 7;
    int len;
};
typedef Storage wide;

// (2) 类模板: 直接用实例名访问, 以及用「指向实例的别名」访问。
template <typename T>
struct Box {
    Box(T v, T w) : sum(v + w) {}
    static int make(int p) { return p + 1; }
    static const int kind = 11;
    T sum;
};
typedef Box<int> boxed;

wide build(int v, int b) { return wide(v, b); }

int main() {
    // (1) 函数式构造: 值来自构造器, 不是「猜一个 0」。
    wide w = build(2, 5);
    printf("ctor=%d tag=%d\n", w.len, wide::tag);
    // (2) 静态成员函数经**别名**限定。
    printf("alias_static=%d\n", wide::create(4));
    // (3) 静态成员函数经**实例名**限定 (单态化后的形状)。
    printf("inst_static=%d inst_static_direct=%d\n", Box<int>::make(9), boxed::make(9));
    // (3) 静态数据成员经实例名 / 别名读常量。
    printf("inst_const=%d %d\n", Box<int>::kind, boxed::kind);
    // (1) 别名限定的函数式构造, 与直接写类名同值。
    boxed bx = boxed(3, 4);
    Box<int> direct = Box<int>(3, 4);
    printf("boxed=%d direct=%d\n", bx.sum, direct.sum);
    // 尺寸证据: 别名与实例名必须是同一个类。
    printf("size=%zu %zu\n", sizeof(wide), sizeof(Storage));
    return 0;
}
