// 缺陷 D106：类模板的**默认模板实参只写在前置声明、定义里省略**（GCC 惯用法，
// `gcc/wide-int.h:350-351 template<bool SE, bool HDP = true> class
// wide_int_ref_storage;` 带默认，`:1056-1057` 的定义省略）时，前置声明走 D101 的
// 自指占位分支从不 `register`，其默认实参被丢弃；注册表里只有定义那份形参表
// （不含默认），于是 `wide_int_ref_storage<false>` 这类**少给实参**的使用点凑不齐
// 形参 → `template argument deduction/substitution failed`（generator 探针 top 墙）。
// 修复（[temp.param] 默认实参跨声明累加、单一真源）：① `FwdClassTemplate` 记下
// 前置声明的「形参名 -> 默认实参」；② `TemplateRegistry::apply_fwd_defaults` 在
// 真正 `register` 定义时按形参名把默认并回形参表——仅填定义自己缺失的位置、绝不
// 覆盖定义已给出的默认；③ 命名空间护栏（仅当该裸名在本 TU 内唯一对应一个命名
// 空间且前缀与定义一致时才并），杜绝 `a::W` 的默认串味到同名 `b::W` 的静默错值。
//
// 本夹具走完全确定的子集（g++ 为有效 oracle）：
// ① 前置声明带默认、定义省略默认、定义前 typedef 使用（指针语境仅需不完整类型，
//    合法）；② 定义后按值实例化 `wrs<false>`（依赖前置声明的默认补齐 HDP，若默认
//    丢失整个 TU 直接编译失败）；③ 非塌缩身份锁：仅靠特化实参（`wrs<false>*` vs
//    `wrs<true>*`）区分的重载必须命中不同分支，且少给实参的 `wrs<false>` 与全显式
//    `wrs<false, true>` 必须指向同一特化。所有输出值为固定、可逐行核对。
#include <cstdio>

// (A) 前置声明带默认 (真实 wide-int.h:350 形状)。
template <bool SE, bool HDP = true> struct wrs;

// 定义前的 typedef 使用: 指针语境不要求完整类型 (合法)。
template <typename T> struct gw { T *p; };
typedef gw<wrs<false>> ref_ptr;

// (B) 定义省略默认 (真实 wide-int.h:1056 形状)。
template <bool SE, bool HDP> struct wrs { int x; };

// (C) 非塌缩身份锁: 两个重载只差特化实参, 少给实参靠默认补齐。
static int pick(wrs<false> *) { return 11; } // 实为 wrs<false, true>
static int pick(wrs<true> *) { return 22; }  // 实为 wrs<true, true>

// 少给实参的 `wrs<false>` 与全显式 `wrs<false, true>` 必须是同一特化。
static int same_type() {
    wrs<false> *a = 0;
    wrs<false, true> *b = a; // 仅在两者同型时合法
    (void)b;
    return 1;
}

int main() {
    wrs<false> o; // 定义后按值实例化 (依赖前置声明的默认补齐 HDP)
    o.x = 7;
    ref_ptr r;
    r.p = &o;

    int s1 = pick(&o);          // 命中 wrs<false, true> 分支 = 11
    int s2 = pick((wrs<true> *)0); // 命中 wrs<true, true> 分支 = 22
    int s3 = r.p->x;            // 7 (定义前 typedef、定义后完整使用)
    int s4 = same_type();       // 1 (少实参特化与全实参特化同型)

    printf("s1=%d\n", s1);
    printf("s2=%d\n", s2);
    printf("s3=%d\n", s3);
    printf("s4=%d\n", s4);
    return (s1 == 11 && s2 == 22 && s3 == 7 && s4 == 1) ? 0 : 1;
}
