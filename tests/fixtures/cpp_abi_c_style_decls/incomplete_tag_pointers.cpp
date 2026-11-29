// incomplete_tag_pointers.cpp — C++ native 后端「不完整类类型」正向夹具 (缺陷 B4)
//
// 覆盖 GCC/glibc 头里大量出现、此前被 native 后端当作 `unknown class type`
// 硬拒的形态: 一个 tag 从未被声明, 只以「指向它的指针 / 指针数组 / typedef 到
// 不完整指针」出现。这些在 C++ 里完全合法 ([basic.types] 允许指向不完整类型的
// 指针; [dcl.type.elab] 允许 elaborated-type-specifier 首次引入 tag)。
//
// 同时固定住「同一个 ClassId 复用」这条关键路径: 指针声明先于完整定义出现时,
// 后续通过该指针的成员访问必须落在同一个类符号上 (否则报 member not found)。
//
// 本夹具只做 g++ 也接受的正向形态; 「对不完整类型取 sizeof / 成员访问」这类
// 必须报错的负向形态由 sema 单元测试与 errors snapshot 覆盖, 不放这里
// (cpp_abi_fixtures_are_standard_cxx 要求本目录每条夹具都能被 g++ 编译)。
//
// 补充 (方案 Step 1 测试项要求的第三种形态): **跨结构体引用** —— 结构体 A 的
// 成员是指向「从未声明 tag」的指针, 该 tag 的完整定义在 A 之后才出现, 使用点
// 走 `a->b->field` 两级解引用。这条形状同时压两个易错点:
//  (a) 成员声明处与后续定义处的 elaborated-type-specifier 必须复用同一个
//      ClassId (否则跨结构体访问报 member not found);
//  (b) 不完整指针作为**成员**时不得被误判成内联子对象 (否则布局与访问都错)。
// 另外追加「形参是指向未声明 tag 的双指针」(`struct brand_new **pp`) ——
// 指针层数不影响完整性要求, 这是 libcpp 之外 glibc 头里同样常见的形态。
#include <cstdio>

// 1) 形似 glibc `struct __locale_struct`: 成员是指向「从未声明」tag 的数组。
struct locale_like {
    struct never_declared *__locales[13];
    const unsigned short *__ctype_b;
    int currencynumber_;
};

// 2) 先用后定义: 指针先出现, 完整定义在后, 使用点必须落在同一个类。
struct late_bound *make_late();
struct late_bound {
    int v;
};

// 3) typedef 到不完整指针 (opaque handle 惯用法)。
typedef struct opaque_tag *opaque_handle;

// 4) 类字段: 指向从未声明 tag 的普通指针。
struct ptr_field {
    struct only_ptr *p;
};

// 5) 形参 / 返回值为不完整类型指针。
int consume_ptr(struct never_declared *l);
struct only_ptr *produce_ptr();

// 6) 跨结构体引用: holder 先定义, 它的成员指向**此刻从未声明**的 far_away;
//    far_away 的完整定义在后面才出现。holder 自身的 sizeof 与 far_away 是否
//    完整无关 (成员只是指针), 但使用点必须落回同一个 far_away 类符号。
struct holder {
    struct far_away *target;
    int tag_id;
};

struct far_away {
    int payload;
    char kind;
};

// 7) 形参是指向未声明 tag 的**双**指针 (指针层数不要求所指类型完整)。
int consume_double_ptr(struct brand_new **pp);

int main() {
    struct locale_like loc;
    loc.currencynumber_ = 42;
    loc.__ctype_b = 0;
    printf("currency=%d\n", loc.currencynumber_);

    struct late_bound lb;
    lb.v = 7;
    struct late_bound *lp = &lb;
    printf("late=%d\n", lp->v); // 验证 ClassId 复用: 成员可访问

    opaque_handle h = 0;
    printf("handle_null=%d\n", (h == 0));

    struct ptr_field q;
    q.p = 0;
    printf("ptr_null=%d\n", (q.p == 0));

    // 指针的 sizeof 与所指类型是否完整无关, 恒等于指针宽度。
    printf("ptrsizeof_nonzero=%d\n", ((int)sizeof(struct never_declared *)) > 0);

    // 跨结构体引用 (形态 6): 经由「先声明的 holder」访问「后定义的 far_away」
    // 的成员。两级解引用都要求 ClassId 复用正确。
    struct far_away fa;
    fa.payload = 7;
    fa.kind = 65;
    struct holder hh;
    hh.target = &fa;
    hh.tag_id = 9;
    struct holder *hp = &hh;
    hp->target->payload = 1234; // 写入落在 late-defined far_away 上
    printf("cross_payload=%d cross_kind=%d tag=%d\n",
           hp->target->payload, (int)hp->target->kind, hp->tag_id);
    printf("cross_same_obj=%d\n", (hp->target == &fa));

    // 双指针形参 (形态 7): 元素类型只以指针数组出现, 从未有定义。
    struct brand_new *bnarr[2];
    bnarr[0] = 0;
    bnarr[1] = 0;
    struct brand_new **bnpp = bnarr;
    printf("dblptr_null=%d dblptr_arrnull=%d\n",
           (*bnpp == 0), (bnarr[1] == 0));
    printf("dblptrsizeof_nonzero=%d\n", ((int)sizeof(struct brand_new **)) > 0);
    return 0;
}
