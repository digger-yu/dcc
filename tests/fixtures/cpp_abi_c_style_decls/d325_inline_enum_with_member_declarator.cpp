// D325-B: 类体内**内联 enum 定义 + 尾随成员声明符**曾被降级成 `CppDecl::Opaque`
// (`struct S { enum E { SA } e; };`, g++ -std=c++14 rc=0)。
//
// 根因是分发器缺的那半边, 不是 enum 解析器缺能力: `parse_member_decl` 的 `defines`
// 前瞻 (`enum [Tag] {`) 命中后直接 `return Ok(vec![self.parse_enum_decl()?])`,
// 而 `parse_enum_decl` **止于 `}`** —— 尾随的 `e;` 落回类体循环, 以「下一条成员」的
// 身份重进解析器, 于是 D324 的「成员位 Opaque = 硬错」那一臂在合法代码上开火。
// 实测三种尾随形态的 Opaque 原文分别是 `; }`、`[3]; }`、`; E`, 与顶层 D20/D234 为
// struct/union 记下的 `4];` 症状同一族:
// ```
// struct S { enum E { SA } e; };      → unparsable class member: '; }'
// struct S { enum E { SA } e[3]; };   → unparsable class member: '[3]; }'
// ```
//
// 修法**不新写平行规则**: struct/union 那一臂早就把「内联定义 + init-declarator-list」
// 整条交回成员变量的唯一真源 `parse_member_var` (D234), 本站把同一枚谓词补上 enum 半边
// (`at_inline_enum_def`), 分发器的 enum `defines` 臂也改成分给 `parse_member_var`。
// 「定义后面还有没有声明符」用既有前瞻真源 `scan_name_after_aggr_body`
// (`typedef enum {…} Kind;` 同一枚), 而不读 `aggr_def_terminated_by_semi` —— 那面旗
// 只由 `parse_aggr_decl_impl` 写, `parse_enum_decl` 自己在末尾已吃掉收尾 `;`
// (D272 记的正是读错这一位导致的「上一条定义的值被当成这一条的判据」)。
//
// 判据 (§5: 双向 + 自己 printf 出全部观察值): 字段**存在**、枚举量值、sizeof/offsetof、
// 以及 d117 那对同名遮蔽 (顶层 `enum E : unsigned char` 与类内 `enum E`) 各自的底层宽度
// —— 后者是 `struct U { E m; };` 按外层 `E` 布局 (8 位 unsigned char) 的可观测形式。
// 匿名内联枚举 (`enum { value = N }` 的 traits 惯用法与 `enum { A } x;`) 一并钉住,
// 因为本站把分发器那一臂从「恒走 parse_enum_decl」改成了「恒走 parse_member_var」,
// 纯定义形态必须逐 token 等价才谈得上零回归。
#include <cstdio>
#include <cstddef>

// 尾随声明符与外层同名枚举的底层类型互不污染 (d117 的形状)。
enum E : unsigned char { GA = 100 };

struct holder {
    enum E { SA, SB = 7 } e;
    char tail;
};

// 尾随声明符带数组层: `}` 之后是 `arr[2]` 而非 `;`。
struct with_arr {
    enum Kind { K0, K1 } arr[2];
    int after;
};

// 逗号续列: 一条声明展开成两个字段, 类型同为刚定义的枚举。
struct two_fields {
    enum Color { CRed, CGreen } a, b;
};

// 匿名内联枚举 + 尾随声明符 (g++ rc=0), 以及纯匿名定义 (traits 惯用法)。
struct anon {
    enum { AV = 5, BV } v;
    enum { TV = 9 };
    int more;
};

// 回归护栏: 纯定义 `enum E2 { … };` 与 elaborated 引用 `E2 m;` 修前就正常。
struct guarded {
    enum E2 { E2A, E2B };
    E2 m;
    enum E2 n;
};

int main() {
    holder h;
    with_arr w;
    two_fields t;
    anon an;
    guarded g;

    h.e = holder::SB;
    h.tail = 3;
    w.arr[0] = with_arr::K1;
    w.arr[1] = with_arr::K0;
    w.after = 5;
    t.a = two_fields::CGreen;
    t.b = two_fields::CRed;
    an.v = anon::BV;
    an.more = 7;
    g.m = guarded::E2B;
    g.n = guarded::E2A;

    printf("holder=%d %d sz=%zu off_e=%zu off_tail=%zu\n", h.e, h.tail, sizeof(holder),
           __builtin_offsetof(holder, e), __builtin_offsetof(holder, tail));
    printf("enums=%d %d %d %d\n", holder::SA, holder::SB, GA, (int)sizeof(E));
    printf("arr=%d %d sz=%zu after=%d\n", w.arr[0], w.arr[1], sizeof(with_arr), w.after);
    printf("fields=%d %d sz=%zu\n", t.a, t.b, sizeof(two_fields));
    printf("anon=%d %d %d sz=%zu more=%d\n", an.v, anon::AV, anon::BV, sizeof(anon), an.more);
    printf("guarded=%d %d %d sz=%zu\n", g.m, g.n, guarded::E2B, sizeof(guarded));
    return 0;
}
