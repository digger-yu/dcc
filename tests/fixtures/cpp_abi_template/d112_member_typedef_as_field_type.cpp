// 缺陷 D112（GCC generator 探针曾现 top-1 `unknown class type: T`）——**机制一**：
// 类内的成员 typedef / using 别名（`using iterator = T*;` / `using value_type = T;`，
// 乃至别名链 `using alias2 = value_type;`）被**非静态数据成员**的类型引用时，
// `sema::build_class_members` 把成员 typedef 迟至第 3 遍才登记成 `TypeAlias` 符号，
// 而数据成员在第 1 遍就 `convert_type(ty)` 解析——于是 `iterator m_base;` 查不到
// `iterator`，报 `unknown class type: value_type/iterator`。GCC `vec.h:2424`
// `array_slice<T>::iterator m_base;`（`using iterator = T*;`）正是此形，generator
// 一族 genmodes 等因此整块卡死。
//
// 修法（**单一真源、非窄门控**）：仿 D20（按值引用嵌套类）/ D31（嵌套 enum）的前置登记，
// 在数据成员遍（pass1）之前加 pass0c——把「被本类某非静态数据成员类型以任意深度引用的
// 成员 typedef」提前登记，别名链按声明序迭代到不动点；登记为 best-effort（`is_ok` 才收），
// 目标此刻解析不出即跳过、仍由 pass3 原路登记（与修改前一致，`existing_type_alias_in_scope`
// 命中只更新不重复 push），绝不静默错值。
//
// 本夹具走 g++ 为有效 oracle、逐值确定的形状（守零静默错值红线）：成员别名（含别名链）
// 既作数据成员类型、又参与可观测求值——撤 pass0c 则整 TU 在 build_class_members 硬拒
// `unknown class type`（夹具无法编译 → 与 g++ 分叉、翻红）。
//
// 注：D112 **机制二**（偏特类外定义体内对裸模板形参值调 `std::swap` 被过早单态化成
// 签名含裸形参的伪实体 `__dcc_tplfn_std_swap_T`）只在真实 GCC 源上重现（本机最小合成
// 触发不到那条注册/走查状态），其回归由 generator 探针 `unknown class type: T` 计数
// 归零覆盖（见收敛计划 §0.2）。
#include <cstdio>

// 机制一真形（非模板类）：成员 typedef/别名（含别名链）作非静态数据成员类型。
struct Holder {
    using value_type = int;
    using ptr_type = int*;
    using alias2 = value_type;   // 别名链：目标又引用本类另一成员别名
    value_type a;                // 成员别名作数据成员类型
    ptr_type p;
    alias2 b;
};

// 机制一真形（模板类，对应 GCC vec.h array_slice<T>）：成员别名作数据成员类型。
template<typename T>
struct slice {
    using value_type = T;
    using iterator = T*;
    iterator m_base;             // 成员别名（T*）作数据成员类型
    value_type m_val;
    T get() const { return *m_base + m_val; }
};

int main() {
    int x = 5;
    Holder h{40, &x, 2};
    slice<int> s{&x, 3};
    int sum = h.a + h.b + *h.p;   // 40 + 2 + 5 = 47
    int g = s.get();              // *(&5) + 3 = 8
    int r = sum + g;              // 55
    printf("sum=%d get=%d r=%d\n", sum, g, r);
    return (sum == 47 && g == 8 && r == 55) ? 0 : 1;
}
