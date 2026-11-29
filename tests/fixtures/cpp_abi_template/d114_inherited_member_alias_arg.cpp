// 缺陷 D114（CodeReview M2 返工锁牙、g++ 逐值交叉夹具）——
// 「**继承自类模板**的成员别名」在调用点必须被折成具体类型，不得被误抑。
//
// 形状（libstdc++ / GCC 树里最高频的别名来源）：
//   template <typename D> struct holder { typedef D value_type; };
//   struct derived : holder<int> { ... };   // 类作用域链 = [derived, holder, holder_int]
// 别名真源表 `TplEnv::class_typedefs` 按**短名**建键，于是链上同时出现
//   - 模板**源**键 `holder`：目标是**未代入**的 `Class("D")`（形参名），
//   - 实例键 `holder_int`：目标是已代入的 `Int`，
// 两者天然不同。旧实现把「链上多层给出不同目标」一律当冲突 -> 不可解析 ->
// 保守抑制，结果把这一整族本来能正常折到底的调用拦掉了（实测本形状报
// `undeclared identifier: tpl_add`，而 g++ 接受）。
//
// 返工：链上聚合时**跳过仍是依赖名的目标**（`mentions_dep_param`）—— 它本来也
// 折不动，跳过它不会把任何「原本 Resolved」的结果改成不 Resolved，因此
// 不削弱「同名别名给出不同**具体**目标时一律不可解析」那条安侧 posture
// （见 d114_short_name_alias_conflict 单测）。
//
// 观察点设计成**折出的类型参与可观测求值**：
//   r1 走单跳继承别名 (`value_type` -> `int`)，
//   r2 走两跳继承别名链 (`reference` -> `value_type` -> `long`)，
//   r3 走非限定成员体内调用（与 D114 主形状同侧，确认未因本返工倒退）。
// 任一折错/折不动都会与 g++ 分叉。
#include <cstdio>

template <typename T> T tpl_add (const T& x) { T r = x; r = r + 1; return r; }

// 单跳：value_type -> D。
template <typename D> struct holder { typedef D value_type; };
struct derived : holder<int> {
    int run (int x);
};
int derived::run (int x) {
    value_type a = x;
    a = tpl_add (a);
    return a;
}

// 两跳：reference -> value_type -> D（别名指向另一个成员别名）。
template <typename D> struct two_hop {
    typedef D value_type;
    typedef value_type reference;
};
struct derived2 : two_hop<long> {
    int run (int x);
};
int derived2::run (int x) {
    reference b = x;
    b = tpl_add (b);
    return (int) b;
}

// 非限定成员体内调用同一模板：确认主形状未倒退。
struct plain {
    typedef int own_type;
    int run (int x);
};
int plain::run (int x) {
    own_type c = x;
    c = tpl_add (c);
    return c;
}

int main () {
    derived d;
    derived2 e;
    plain p;
    int r1 = d.run (41);
    int r2 = e.run (1);
    int r3 = p.run (9);
    printf ("r1=%d r2=%d r3=%d\n", r1, r2, r3);
    return (r1 == 42 && r2 == 2 && r3 == 10) ? 0 : 1;
}
