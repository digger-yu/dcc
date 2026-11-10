// D347: **属性夹在 decl-specifier-seq 与 declarator 之间**的类内成员声明曾被整条拒收。
// (`int x __attribute__((unused));` 那一站是 D325-A：属性在声明符**之后**，不同位、不同根。)
//
// 起点是 GCC 树里三枚生成器 TU 的共同首错（`--component=generator` 修前 26 枚失败里
// **18 枚**的第一条错误都是这一句）：
// ```
// unparsable class member declaration in class 'file_cache':
//     __attribute__ ((__used__)) dump () const;
// ```
// 原文是 `gcc/input.h:142` 的 `void DEBUG_FUNCTION dump () const;`，宏展开成
// `void __attribute__ ((__used__)) dump () const;`。GNU [attr.attr-common] 把
// attribute-specifier-seq 允许放在**声明符前缀位**，此前本机构只在三个位置认领属性：
// 声明最前（D68 `skip_leading_attributes`）、顶层/命名域函数与变量的「类型与声明符之间」
// （D102）、成员声明符之后（D325-A）。类内这一位没人认领 —— 分发器把
// `__attribute__` 当成「后跟 `(` 的声明符名」，派给函数臂后又在那里失败，
// 于是 `D324` 的「成员位 Opaque = 硬错」在合法代码上开火。
//
// 修法两处，都不新发明文法：
//   * 分发前瞻遇到 attribute-specifier-seq 时**整段跨过**再看下一个 token
//     （`attribute_specifier_seq_end_at`，深度口径与消费端一致）；
//   * 消费点用**同一个** `skip_leading_attributes`（严格门控：只吃 `[[` 或
//     `__attribute__ (`，绝不吃任意 `IDENT(args)` 宏），函数臂与数据成员臂各接一次。
//
// 判据（§5：双向 + 自己 printf 出全部观察值）：属性在 native 后端一律丢弃、不参与
// codegen，所以被钉的是**成员的存在、顺序、偏移与尺寸** —— 那正是「降级成 Opaque ⇒
// 成员丢失 ⇒ 本类布局全错」会破坏的东西。同时保留 D325-A 那一形作为同族的另一侧
// （属性在声明符之后），两形必须同时成立，否则改一处会把另一处改回红。
// 形状 5（**本站不修**，登记为 `D353`）：属性贴在**指针层之后**
// (`int * __attribute__((unused)) p;`)。那是 ptr-declarator 里 `*` 与 direct-declarator
// 之间的另一个位置，消费点在声明符层的解析器里，不在本站改的分发前瞻上。实测
// ```
// unparsable class member declaration in class 'both_sides':
//     * __attribute__((unused)) p __attribute__((unused));
// ```
// 而 `int x __attribute__((unused));`（形状 4，声明符之后）与
// `int __attribute__((unused)) v;`（形状 2，类型之后）两形本站之后同时成立。
#include <cstdio>
#include <cstddef>

// 形状 1: GCC 的原形状 —— 重载的 `dump` 一对，其中一条带声明符前缀属性。
class file_cache_like {
    int n;

  public:
    file_cache_like() {
        n = 3;
    }
    void dump(int out, int indent) const {
        (void)out;
        (void)indent;
    }
    void __attribute__((__used__)) dump() const { }
    int count() const {
        return n;
    }
};

// 形状 2: 数据成员的声明符前缀属性 (`int __attribute__((unused)) v;`)。
struct data_after_type {
    int __attribute__((unused)) v;
    char t;
    long tail;
};

// 形状 3: C++11 `[[...]]` 的同一位置。
struct cxx11_prefix {
    int [[maybe_unused]] x;
    char c;
};

// 形状 4: 属性在声明符**之后**（D325-A 那一形，回归护栏: 两形要同时成立）。
struct suffix_attr {
    int x __attribute__((unused));
    char c;
    long y;
};

int main() {
    file_cache_like fc;
    fc.dump(1, 2);
    fc.dump();
    data_after_type d;
    d.v = 7;
    d.t = 2;
    d.tail = 11;
    cxx11_prefix k;
    k.x = 13;
    k.c = 17;
    suffix_attr s;
    s.x = 19;
    s.c = 23;
    s.y = 29;

    printf("cache=%d %d sz=%zu\n", fc.count(), d.v, sizeof(file_cache_like));
    printf("data=%d %d %ld sz=%zu off_t=%zu off_tail=%zu\n", d.v, (int)d.t, d.tail,
           sizeof(data_after_type), __builtin_offsetof(data_after_type, t),
           __builtin_offsetof(data_after_type, tail));
    printf("cxx11=%d %d sz=%zu off_c=%zu\n", k.x, (int)k.c, sizeof(cxx11_prefix),
           __builtin_offsetof(cxx11_prefix, c));
    printf("suffix=%d %d %ld sz=%zu off_c=%zu off_y=%zu\n", s.x, (int)s.c, s.y,
           sizeof(suffix_attr), __builtin_offsetof(suffix_attr, c),
           __builtin_offsetof(suffix_attr, y));
    return 0;
}
