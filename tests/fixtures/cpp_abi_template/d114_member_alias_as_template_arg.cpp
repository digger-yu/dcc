// 缺陷 D114（GCC generator 探针 top-1 `unknown class type: value_type`，19/26 TU）——
// Stage-8 模板函数单态化把「**裸成员别名名**」当具体实参类型 bake 进顶层伪实体签名。
//
// 真形（GCC `gcc/hash-table.h:376` `typedef typename Descriptor::value_type value_type;`
// + `:887` `new ((void*) q) value_type (std::move (x));`）：类模板 `hash_table`
// 的成员体里对一个**成员别名**类型的量调用函数模板。原实现有两处缺口叠成这堵墙：
//   1. `substitute_type` 只比对**整串**类型名，`Descriptor::value_type` 这种「限定名
//      首段是形参」的间接依赖名在实例化后**原样留着形参名**（实测实例的 typedef 目标
//      仍是 `Class("Descriptor::value_type")`），成员别名链因此折不到具体类型；
//   2. 调用点推得的实参是裸别名名 `Class("value_type")`，被拿去单态化就产出签名含该
//      裸名的伪实体 `__dcc_tplfn_std_move_<cand>_value_type`；而伪实体按**被调模板
//      锚点**插回声明流（早于提供该别名的实例类），sema 在全局作用域解析不到成员
//      别名 → `unknown class type: value_type`。
//
// 修法（**单一真源、非窄门控**，`native.rs`）：给成员别名建立真源表
// `TplEnv::class_typedefs`（类名 -> 别名名 -> 目标，同短名给出不同目标时置 `None`
// = 不可解析，绝不静默取错），并据此走**两条出路**——
//   A. 能折就折：`resolve_member_aliases` 沿本表（传递、带上界防环）把调用点实参里的
//      成员别名折成**具体类型**再推导/单态化，于是伪实体签名里再也不出现裸别名名；
//      同时**不抑制**那些本来就能正常实例化的调用（若只「一律判依赖 → 交棒 sema」，
//      `id (v)` 这类 `vt = int` 的调用会被一起拦掉 = 回归，见
//      d114_nonmember_call_with_member_alias_arg.cpp）；
//   B. 折不动才判依赖：目标仍是依赖名/并集冲突/超深度时落回 `type_is_dependent`
//      的第二依赖源（[temp.dep]/3「当前实例的成员」），保守不单态化。
// 并配套 `substitute_type` 补限定名首段代入（出路 A 的前提）。
//
// 本夹具走 g++ 为有效 oracle、逐值确定的形状（守零静默错值红线）：别名目标经
// 「成员别名 → 依赖限定名 → 具体类型」两跳才折得出来，且折出的类型参与可观测求值——
// 撤掉 A 则实参退回裸别名名、整 TU 硬拒 `unknown class type: value_type`（翻红）。
#include <cstdio>

template <typename T> struct traits { typedef T value_type; };

// 成员别名目标本身是依赖限定名（GCC hash-table.h:376 真形）。
template <typename Descriptor> class table {
public:
    typedef typename Descriptor::value_type value_type;
    value_type entries[4];
    void collide ();
};

// 被成员别名类型调用的函数模板（自包含，不引 <utility> 以免拖进运行时符号）。
template <typename T> T tpl_move (T& x) { T t = x; return t; }

template <typename Descriptor> void table<Descriptor>::collide () {
    value_type x = entries[0];
    value_type *q = &entries[1];
    *q = tpl_move (x);
}

int main () {
    table<traits<int>> t;
    t.entries[0] = 7; t.entries[1] = 0; t.entries[2] = 3; t.entries[3] = 4;
    t.collide ();
    int e1 = (int) t.entries[1];
    int e2 = (int) t.entries[2];
    printf ("e1=%d e2=%d\n", e1, e2);
    return (e1 == 7 && e2 == 3) ? 0 : 1;
}
