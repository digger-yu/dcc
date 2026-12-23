// D335: conversion-type-id 的**两侧 cv 限定符**都要被消费（`operator const T *()` /
// `operator T * const()` / `operator const T &() const`）。
//
// 登记的失效形是「`operator` 后面带 cv 的类型」三形全崩（`operator const R*()` /
// `operator const int()` / `operator int* const()`，无 cv 的同形可过），根因写成
// 「类型起始」判据有三份实现而真源 `is_type_start_token` 恰好含 cv。挡的位置是
// `gcc/real.h:222`，另有 `gcc/escaped_string.h:34`、`gcc/value-range.h:772/950`。
// 本夹具把**这四处的原文形状**逐条钉住。
//
// 为什么「编得过」本身就是判据的一半：`D324` 站把「类内 Opaque 成员」从静默 `Ok(())`
// 改成硬错，所以这四条声明若没被语法层收下会当场报错而不是悄悄丢成员；另一半是
// `value_range::operator const vrange &() const` 那两笔**体外限定定义**必须与类内声明
// 配成同一条成员（配不上会报「类里没有这个成员」），`D11` 那条轴正卡在这类名字上。
//
// 判据（双向 + 自己 printf 出全部观察值）：消费侧一律走「返回成员」那一形，
// 因为「转换函数体返回编译期常量」是另一条独立的红线（`D351`，静默错值），混进来会让
// 本夹具红在无关的轴上、两条判据都失去可核对的边界。
//
// 三条本站**不**混修的相邻缺口（写这枚夹具时逐条实测照出来的，都与「声明位置的 cv」不同根）：
//   * `D348` 表达式位置的 conversion-function-id：`rr.operator const fmt *()` 被降级成
//     `OpaqueStmt`（g++ rc=0）；
//   * `D349` 类类型的 `->` 走 `operator->` 重载：`rr->b` 报
//     `dereference of non-pointer type [DIAG ty=Class(..)]` —— 非 const 的 `operator->()`
//     同样报，所以与 cv 无关（`docs/reference/cpp_native_gcc_ledger_local.md` 的 D335 早记过「刻意留下、响错不静默」，
//     但从未入台账）；
//   * `D350` 用引用目标的转换重载初始化引用：`vrange &mut = vr;` 报
//     `reference binding a class N object to M, which is not a base class of it` ——
//     那条判据只建模基类↔派生类的引用绑定，用户定义的 conversion function 没进候选集。
#include <cstdio>

struct fmt {
    int b;
};
static fmt the_fmt = {10};

struct vrange {
    int kind;
};
static vrange the_range = {7};

static const char the_str[] = "escaped";

// 形状 1 (gcc/real.h:221-222): 相邻两行 —— cv 限定的 `operator->` 与 cv 限定的
// conversion-type-id 指针形。两条都要被解析并收下；`operator->` 只声明不消费（消费侧是
// `D349` 那条轴）。
class real_ref {
    const fmt *m_format;

  public:
    real_ref() {
        m_format = &the_fmt;
    }
    const fmt *operator->() const {
        return m_format;
    }
    operator const fmt *() const {
        return m_format;
    }
};

// 形状 2 (gcc/escaped_string.h:34): `operator const char *() const`。
class escaped_str {
    const char *m_str;

  public:
    escaped_str() {
        m_str = the_str;
    }
    operator const char *() const {
        return m_str;
    }
};

// 形状 3 (gcc/value-range.h:772-773): 一对 cv 互补的引用转换重载（只声明，消费侧是 D350）。
class value_range {
    vrange *m_vrange;

  public:
    value_range() {
        m_vrange = &the_range;
    }
    int marker() const {
        return m_vrange->kind;
    }
    operator vrange &();
    operator const vrange &() const;
};

// 形状 4 (gcc/value-range.h:949-952): 体外限定定义，目标类型带 cv 与引用。
inline value_range::operator const vrange &() const {
    return *m_vrange;
}

value_range::operator vrange &() {
    return *m_vrange;
}

// 尾部 cv 那一形：cv 属于**转换的目标类型**而不是成员函数。
class int_holder {
    int *m_p;

  public:
    int_holder() {
        m_p = &the_fmt.b;
    }
    operator int * const() const {
        return m_p;
    }
};

int main() {
    real_ref rr;
    const fmt *p = rr;
    const fmt *q = rr;
    printf("real=%d b=%d same=%d\n", p == &the_fmt, p->b, p == q);

    escaped_str es;
    const char *s = es;
    printf("escaped=%s\n", s);

    value_range vr;
    const value_range cvr;
    printf("ranges=%d %d sz=%zu\n", vr.marker(), cvr.marker(), sizeof(value_range));

    int_holder ih;
    int *const z = ih;
    printf("tailcv=%d val=%d\n", z == &the_fmt.b, *z);
    return 0;
}
