// 缺陷 (D197: **限定类常量作数组边界**时整个维度被静默丢掉, 对象按标量大小发射):
//
// [dcl.array]/5 要求声明符里写出的显式边界是**转换后的整型常量表达式**;
// [class.static.data]/5 让类内带初值的 `static const`/`constexpr` 成员成为编译期
// 常量; [basic.lookup.qual] 让 `Cls::m` / `Ns::Cls::m` / `Cls<args>::m` 成为限定名。
// 三条相加就是 GCC 的写法 (`gcc/tree.cc` 里以 traits 常量作下标的静态表、
// libcpp `include/rich-location.h` 引用成员常量的维度): 边界的值**只存在于符号表
// 里**, parser 单趟扫描 (它的常量池只有枚举量与 `const int`) 折不动它。
//
// 旧行为有两处静默降级, 都没有一条诊断:
//   1. 全局路径 (`finish_global_var`) 见维度折不出就置 `unmodeled`, 整个数组层不套
//      —— `struct S { static const int K = 4; }; int h[S::K];` 被编成 **4 字节**
//      对象 (g++ 是 16), `h[3]` 越界写进隔壁全局;
//   2. 类成员路径同理 —— `struct X { int a[S::K]; };` 得到 `sizeof(X)==4`。
// 而 `MangleType::ArrayDyn(元素, 边界名字)` 的那个 `String` 负载, 把
// [temp.dep.constexpr] 的**依赖边界** (非类型模板形参名, 合法地没有定长值) 与上面
// 这种**必须当场可求**的显式边界塌成同一个值, sema 只能统一按「不完整数组」放过去。
//
// 修法 (改在类型层, 一处生效于 名后缀/类成员/typedef 三条 declarator 路径):
//   - `ArrayDim` 新增 `Deferred(边界原文 + 边界表达式)`: 折不出常量时**留住表达式
//      本身**, 编成 `MangleType::ArrayDyn(元素, ArrayBound::Deferred)`;
//   - `ArrayDyn` 的负载从 `String` 换成 `ArrayBound` 枚举 —— `Dep` = 依赖边界
//      (仍按不完整数组处理, 由 `substitute_type` 代回定长), `Deferred` = 显式边界;
//   - `Sema::convert_type` 的 `ArrayDyn` 臂对 `Deferred` 走 D196 的**唯一**折叠入口
//      `fold_int_const_qual` (取值权威仍是 `class_constant_member` /
//      `tpl_instance_constant_value`, 没有第二份查值路径), 折出正整数才定长;
//      证不出就硬诊断并**点名边界原文** —— 红线: 宁可干净报错, 绝不静默给错的 size。
//   - 类型键 `type_key` 取边界**原文**, 两个不同的边界不塌成同一个实例 key。
// 注: (4) 的全特化是这条修法必须落在 sema 的理由 —— 值要按实参解析出的那个特化算,
// parser 拿主模板的 3 去猜就会静默给出 12 而不是 36。
#include <cstdio>

// (1) 枚举量作边界, 以及枚举量的算术 —— 旧口径就支持, 这里是回归基线。
enum { N = 5 };
int g_enum[N];       // g++: 20
char c_enum[2 * N];  // g++: 10

// (2) 非模板类的 `static const` 成员 ([class.static.data]/5)。
struct S {
    static const int K = 4;
};
int h_qual[S::K];              // g++: 16 (旧 dcc: 4, 静默)
int h_arith[S::K + 2 * S::K];  // 边界可参与算术, g++: 48

// (3) 命名空间限定的类常量 ([basic.lookup.qual])。
namespace ns {
struct C {
    static const int M = 6;
};
} // namespace ns
int b_ns[ns::C::M];  // g++: 24

// (4) 类模板**特化**成员的常量: 值必须按实参解析出来的那个特化算。
template <typename T>
struct traits {
    static const int s = 3;
};
template <>
struct traits<char> {
    static const int s = 9;
};
int globals[traits<int>::s + 2];  // g++: 20 (5 个 int), 旧 dcc: 4 (静默)
int spec[traits<char>::s];        // g++: 36 —— 必须是全特化的 9

// (5) 边界来自**继承链**上的类常量。
struct base_k {
    static const int value = 2;
};
struct derived_k : base_k {};
int inherit[derived_k::value * 3];  // g++: 24

// (6) 类成员数组的边界是限定类常量 (旧行为: 成员退化成标量)。
struct X {
    int a[S::K];
    char t[traits<char>::s];
    char tail;
};

// (7) 局部数组同一条规则 (旧行为: 整条语句退化成 OpaqueStmt)。
int local_sizes() {
    int h[S::K];
    char c[traits<int>::s];
    return (int)(sizeof(h) + sizeof(c));  // g++: 16 + 3
}

// (8) `extern int ea[];` **省略**边界 + 他处定义: 这是真的不完整数组类型,
// 必须继续合法 ([extern.array]/3 由后续定义补齐边界), 不能被 (2)~(5) 新增的
// 硬诊断顺手打死。带显式类常量边界的 extern 重声明同样要能过。
extern int ea[];
int ea[6];
extern int eb[S::K];
int eb[S::K] = {1, 2, 3, 4};

// (9) 由初值推出最外层省略边界 (`char s[] = "abc"`) 也必须继续合法。
char deduced[] = "abcd";
int deduced_list[] = {7, 8, 9};

// (10) 静态存储的**初值布局**: 边界折对了, 逐元素初值才落在正确偏移上。
// 旧实现里 `h_qual_init` 整个对象只有 4 字节, 第 3 个元素写在 +12 就是越界。
int h_qual_init[S::K] = {10, 20, 30, 40};
char spec_init[traits<char>::s] = {1, 2, 3, 4, 5, 6, 7, 8, 9};

// (11) 依赖边界 (非类型模板形参名) 仍走 `ArrayBound::Dep`, 不受本修复影响。
template <typename T, int M>
struct vec {
    T items[M];
};

int main() {
    // size 证据: 旧实现把 (2)~(6) 全部静默编成标量大小。
    printf(
        "g=%zu c=%zu h=%zu harith=%zu bns=%zu globals=%zu spec=%zu inherit=%zu\n",
        sizeof(g_enum), sizeof(c_enum), sizeof(h_qual), sizeof(h_arith), sizeof(b_ns),
        sizeof(globals), sizeof(spec), sizeof(inherit));
    // 成员数组 + 尾部填充: 旧实现给 4, g++ 给 16。
    X x;
    printf("X=%zu a=%zu t=%zu\n", sizeof(X), sizeof(x.a), sizeof(x.t));
    // 越界证据: 每个数组都写/读**最后一个**元素 (旧实现里那些偏移落在对象外)。
    printf(
        "tail=%d %d %d %d %d %d\n",
        h_qual_init[3], spec_init[8], globals[4], spec[8], inherit[5], eb[3]);
    // 局部数组的栈帧大小。
    printf("local=%d\n", local_sizes());
    // 省略边界的两条合法出路: 由初值推出 / 由定义补齐。
    printf("deduced=%zu %d list=%zu %d ea=%zu %d\n",
           sizeof(deduced), deduced[3], sizeof(deduced_list), deduced_list[2],
           sizeof(ea), ea[3]);
    // 依赖边界 (`ArrayBound::Dep`) 回归基线。
    vec<int, 8> v;
    v.items[7] = 999;
    printf("dep=%zu last=%d\n", sizeof(v), v.items[7]);
    return 0;
}
