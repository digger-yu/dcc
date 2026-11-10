// D325-A: 类内成员的**声明符之后**带 attribute-specifier-seq, 整条成员曾被降级成
// `CppDecl::Opaque` (g++ -std=c++14 全部 rc=0)。
//
// 症状起点是分发器, 不是消费点。`parse_member_decl` 里「类型关键字起手」那一臂用
// 一条前瞻启发式决定这条成员是变量还是函数: 「Ident 后面还跟 Ident ⇒ 前一个是类型词」。
// `__attribute__` 也是 Ident, 于是
// ```cpp
// struct S { int x __attribute__((unused)); };
// ```
// 里的 `x` 被当成又一个类型词、`__attribute__` 被当成函数名 → 派给
// `parse_member_fn_inline` → 它先吃掉 `int` 再在 `(` 上失败**且不回滚** →
// 剩下的 `x __attribute__((unused));` 以「下一条成员」身份重进解析器 → Opaque 原文
// 从 `x` 起头 (D324 结算问「谁提前消费了类型说明符」, 就是这一臂)。
// 判据实测: `int *p __attribute__((unused));` 与 `MyT x __attribute__((unused));`
// 两形**本来就是对的** —— 前者在 `*` 处 break, 后者走 ident 起手分发, 只有
// 「类型关键字 + 裸声明符」这一条路会翻车。
//
// 修法只改判据 (属性不参与「后跟 Ident ⇒ 类型词」), 消费点仍是 `parse_member_var`
// 声明符尾流上既有的 `skip_attribute_specifier_seq` (真源复用, 不另发明文法)。
//
// 属性语义 (aligned / packed) 本站**不**建模 —— 与 D102、命名空间属性等所有既有属性
// 消费点一致, native 后端一律丢弃; 因此本夹具只取「属性不影响可观测值」的那一子集,
// 逐值取自 g++ -std=c++14。被钉住的是**字段的存在、顺序、偏移与尺寸**: 那正是
// 「降级成 Opaque ⇒ 静默丢字段 ⇒ 本类尺寸/偏移全错」会破坏的东西, 也是 sema
// D324 那一臂现在硬报的东西。
#include <cstdio>
#include <cstddef>

// 形状 1: GNU `__attribute__((unused))` 直接缀在裸声明符后 (本站主缺陷本体)。
struct bare {
    int x __attribute__((unused));
    char c;
    long y;
};

// 形状 2: C++11 `[[...]]` 的另一拼写 —— 同一枚 attribute-specifier-seq。
struct cxx11 {
    int x [[maybe_unused]];
    char c;
};

// 形状 3: 属性只属于**它前面那个**声明符, 逗号续列照常展开成两个字段
// (`int p __attribute__((unused)), q;`)。
struct list {
    int p __attribute__((unused)), q;
    int r [[maybe_unused]];
};

// 形状 4: glibc `max_align_t` 的真实形状 —— `__attribute__((__aligned__
// (__alignof__(...))))`, 属性实参里嵌套圆括号与内建关键字。
struct max_align_like {
    long long __max_align_ll __attribute__((__aligned__(__alignof__(long long))));
};

// 形状 5: 指针声明符 + 属性 (回归护栏: 这一形修前就正常, 不许被改坏)。
struct ptr_attr {
    int *p __attribute__((unused));
    char tail;
};

int main() {
    bare b;
    cxx11 k;
    list l;
    max_align_like m;
    ptr_attr pa;

    b.x = 7;
    b.c = 3;
    b.y = 11;
    k.x = 13;
    k.c = 17;
    l.p = 19;
    l.q = 23;
    l.r = 29;
    m.__max_align_ll = 31;
    int v = 37;
    pa.p = &v;
    pa.tail = 41;

    printf("bare=%d %d %ld sz=%zu off_c=%zu off_y=%zu\n", b.x, b.c, b.y, sizeof(bare),
           __builtin_offsetof(bare, c), __builtin_offsetof(bare, y));
    printf("cxx11=%d %d sz=%zu off_c=%zu\n", k.x, k.c, sizeof(cxx11),
           __builtin_offsetof(cxx11, c));
    printf("list=%d %d %d sz=%zu off_q=%zu off_r=%zu\n", l.p, l.q, l.r, sizeof(list),
           __builtin_offsetof(list, q), __builtin_offsetof(list, r));
    printf("maxalign=%lld sz=%zu\n", m.__max_align_ll, sizeof(max_align_like));
    printf("ptr=%d %d sz=%zu\n", *pa.p, pa.tail, sizeof(ptr_attr));
    return 0;
}
