// 缺陷 (D492 的两格根 + 本站语料审计照出的三条既存假拒，逐形与 g++ 15.3 对照数值):
//
//   ① **合成实例类的成员表**：`pod_mode<int>` 是单态化产物，「这枚类有没有转型函数」
//      从前说的是登记表的事实而不是类的事实（空表 ⇒ 候选筛子看不见
//      `operator M` / `operator T`，于是 mem-init `m (p)` 落进错误的转型函数）。
//   ② **枚举的类型身份**：字段类型与转换函数的返回类型以前各自折算到底层整数，
//      `operator machine_mode ()` 与 `operator int ()` 失去区别（GCC `machmode.h:510`
//      的 `scalar_mode (const scalar_int_mode_pod &m) : m_mode (m) {}` 因此选错那一枚）；
//      补回身份后 [conv.prom]/3 那一档（unscoped 枚举 → 整型）与 scoped enum 的
//      「没有任何隐式转换」必须由同一份判据回答。
//   ③ **嵌套实例类作基类**：`template<typename D> struct default_hash_traits : D {}`
//      本层一个成员也没有，`::value_type` 全在基类链上，而那一枚基类是
//      `mem_alloc_description<T>` 的**嵌套类**（摊平名挂在外面那枚实例的成员里，
//      不是注册表的顶层项）。链断掉的后果比硬错更坏：限定类型名的末段回退按短名
//      全局搜第一枚同名符号，把 `mem_location *` 静默解成不相干类的 `char *`
//      （generator 11 枚 TU 的首错）。
//   ④ 两支都是指针的 `?:`：公共类型按 [expr.cond]/5 取**复合指针类型**（所指 cv 取
//      并集），不是「取 then 那一支」。从前那一格无人问，本站补了隐式指针判据之后
//      它就把合法的「加 const」那一支当「去 const」拒（`gengtype.cc` 的
//      `read_input_list` 榜首）。
//   ⑤ `nullptr` 的数据段表示：GCC `system.h` 在 C++ 下把 `NULL` 重定义成 `nullptr`，
//      于是 `{ "config.h", …, NULL }` 这类哨兵数组的初值里有 `CppExpr::NullPtr`，
//      而「常量形状」判据只认字面量 ⇒ 块作用域 static 数组被当成动态初始化硬拒。
//
//   未闭合的两格按实测另立（不混进本件）：`(void*)0` 那一挡与显式 `(int) p` 的宽度
//   规则是另外两条轴；`mkdeps::velt` 这类「嵌套类按短名登记」的限定名回退仍受 D31
//   的「候选唯一」守卫，本站只是把**别名**那一挡从回退里摘出来。

#include <cstdio>

// ① + ② 枚举身份与合成实例类的转型函数（GCC `machmode.h` 那一族的最小形）。
enum M { M0, M1, M2 };

template <typename T>
struct pod_mode {
    M m_mode;
    pod_mode (M m) : m_mode (m) {}
    operator M () const { return m_mode; }
    operator T () const { return T (); }
};

// 目的 `M`：`operator T`（= int）交不进枚举（没有 int → 枚举的隐式转换），
// 只有 `operator M` 可行 ⇒ 2。目的 `int`：`operator int` 是恒等、`operator M`
// 还要再过一次 [conv.prom]/3 ⇒ 选前者 ⇒ 0。
struct ToM { M m; ToM (const pod_mode<int> &p) : m (p) {} };
struct ToT { int m; ToT (const pod_mode<int> &p) : m (p) {} };

// ② 的另一半：枚举源经**转换构造**交进类（GCC `mode_to_inner` 的
// `scalar_mode::from_int (…)` 形状）—— 枚举 → 类之间没有标准转换，但可以有
// 用户定义转换构造，可行性归构造候选那一轴。
struct IntCls { int v; IntCls (M m) : v ((int) m + 10) {} };
IntCls from_enum (M m) { return IntCls (m); }

// 反证：scoped enum 只能显式转，本行读的是显式 `(int)` 的结果，不是隐式转换。
enum class S { A, B };

// ③ 嵌套实例类作基类时的成员别名链（GCC `hash-traits.h` + `mem-stats.h` 那一族）。
struct mem_location { const char *fn; };
template <typename T> struct pointer_hash { typedef T *value_type; };
template <typename D> struct default_hash_traits : D {};
template <typename T> class description {
public:
    struct loc_hash : pointer_hash<mem_location> {};
    typedef typename default_hash_traits<loc_hash>::value_type key_t;
};

// ④ 两支都是指针（其中一支是字面量）的三元。
const char *ternary_a (int c, const char *const *names) {
    const char *v = c ? "(all)" : names[0];
    return v;
}
const char *ternary_b (int c, const char *const *names) {
    return c ? names[1] : "(none)";
}

// ⑤ 块作用域 static 哨兵数组（`NULL` 在 C++ 下就是 `nullptr`）。
int sentinels () {
    static const char *const tbl[] = { "alpha", "beta", NULL };
    int n = 0;
    for (const char *const *p = tbl; *p; p++) n++;
    return n;
}

const char *g_names[2] = { "zero", "one" };

int main () {
    pod_mode<int> p (M2);
    ToM a (p);
    ToT b (p);
    printf ("enum_udc %d %d\n", (int) a.m, b.m);
    printf ("from_enum %d\n", from_enum (M1).v);
    printf ("scoped_int %d\n", (int) S::B);
    // `key_t` 必须是 `mem_location *`：这一句既是取值也是类型判据（若链断掉并被
    // 短名回退解成别的指针类型，本站的隐式指针判据当场红）。
    description<int>::key_t k = 0;
    mem_location loc = { "fn" };
    k = &loc;
    printf ("key %s\n", k ? k->fn : "?");
    printf ("ternary %s %s %s %s\n", ternary_a (1, g_names), ternary_a (0, g_names),
            ternary_b (1, g_names), ternary_b (0, g_names));
    printf ("sentinels %d\n", sentinels ());
    return 0;
}
