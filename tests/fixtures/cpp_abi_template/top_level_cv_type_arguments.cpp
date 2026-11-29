// D576 [temp.arg.type]/1 + [dcl.type.cv]/1 + [temp.class.spec]: 模板的**类型实参**与
// 偏特化**模式**都要带上对象自身的顶层 cv。此前两侧都丢这一位: 使用点
// `CppParser::parse_template_arg` 把 `parse_mangle_type` 交出的 `type_top_cv` 直接扔掉,
// 文本侧 `PatternArg` 根本没有 cv 层 —— 于是 `is_same<const int, int>` 判**真** (静默
// 错值), `Q<const T>` 这条偏特化永远匹配不上 `Q<const int>` (退回主模板, 又是静默错值),
// 而 `decltype(&c)` 把 cv 留在错误的层上 (`int*` 而不是 `const int*`)。
// 判据双向: const 侧必须选带 cv 的那一支, 非 const 侧必须**不**选它 —— 只测一侧会把
// 「永远选偏特化」这种反向错误藏住。每形都打印, 不靠退出码编码结果。
#include <cstdio>

template <typename A, typename B> struct is_same { static const bool value = false; };
template <typename A> struct is_same<A, A> { static const bool value = true; };

// 三条候选: 主模板 / 顶层 const / 指针形状。g++ 的八形读数依次 1 2 1 2 3 3 2 2。
template <typename T> struct Q { static const int v = 1; };
template <typename T> struct Q<const T> { static const int v = 2; };
template <typename T> struct Q<T*> { static const int v = 3; };

const int c = 3;
int d = 4;

int main() {
    // 1) 类型实参的身份: const 与非 const 是两个类型 ([temp.arg.type]/1 不把顶层 cv 抹平)。
    printf("%d\n", (int)is_same<const int, int>::value);
    printf("%d\n", (int)is_same<const int, const int>::value);
    // 2) 偏特化匹配。`const T` 对 `const volatile int` **是**匹配的 (T 推得
    //    `volatile int`), 对 `volatile int` 不匹配 —— 包含关系, 不是相等。
    printf("%d\n", Q<int>::v);
    printf("%d\n", Q<const int>::v);
    printf("%d\n", Q<volatile int>::v);
    printf("%d\n", Q<const volatile int>::v);
    printf("%d\n", Q<int*>::v);
    printf("%d\n", Q<const int*>::v);
    printf("%d\n", Q<int* const>::v);
    printf("%d\n", Q<const int* const>::v);
    // 3) `&c` / `&d`: 对象自身的 cv 跟着进**所指**那一格 ([expr.unary.op]/1 + [dcl.ptr])。
    printf("%d\n", (int)is_same<const int*, decltype(&c)>::value);
    printf("%d\n", (int)is_same<int*, decltype(&c)>::value);
    printf("%d\n", (int)is_same<int*, decltype(&d)>::value);
    printf("%d\n", (int)is_same<const int, decltype(c)>::value);
    // 4) `sizeof` 不看顶层 cv ([expr.sizeof]) —— 补 cv 位不许把尺寸问句也改坏。
    printf("%d\n", (int)sizeof(const int));
    // 5) 运行期同一件事: 经 const 对象取址再解引用, 读到的还是那个值。
    const int* p = &c;
    printf("%d\n", *p + *(&d));
    return 0;
}
