// D196: 类内 `static const` 成员的初值**引用另一个类的编译期常量**必须折得出来。
//
// [class.static.data]/5 让类内带初值的 `static const`/`constexpr` 成员成为编译期
// 常量, [basic.lookup.qual] 让 `Cls::m` / `Ns::Cls::m` / `Cls<args>::m` 成为限定名。
// 两者相加就是 GCC 的写法 (`gcc/wide-int.h:835`):
//     static const bool is_sign_extended
//       = wi::int_traits <generic_wide_int <storage> >::is_sign_extended;
// dcc 旧的常量折叠器 (`eval_cpp_const`) 只看得见「同类先前声明的名字」这张
// `HashMap<String, i128>`, 够不着符号表, 于是这条初值折不出 -> 不登记值 ->
// 使用点 `Cls<args>::v` 退化成把**类名**当左值求值, 报
// `identifier '__dcc_template_...' is not a value` (generator 24/26 只 TU 的首错)。
#include <cstdio>

template <typename T>
struct traits {
    static const int s = 3;
};

// 依赖: 初值引用**另一个类模板实例**的常量。
template <typename T>
struct box {
    static const int v = traits<T>::s;
};

// 自指: 实参就是正在实例化的那个类 (naive 重折会来回改写, 这里必须有界收敛)。
template <typename T>
struct self_box {
    static const int v = traits<self_box<T>>::s;
};

// 常量还可以是**继承**来的, 并且参与算术。
struct base_const {
    static const int inherited = 11;
};
struct derived : base_const {};
template <typename T>
struct wrapper : base_const {
    static const int w = derived::inherited + 1;
};

// 命名空间限定的模板 (真源 `wi::int_traits`) 同样是这条规则: 实例类落在**它自己
// 的命名空间**里, 折叠器只按全局/公式名回查就会落空。
namespace wi {
template <typename T>
struct int_traits {
    static const int s = 21;
};
template <typename T>
struct uses_ns_qual {
    static const int v = wi::int_traits<T>::s * 2;
};
} // namespace wi

// 注: 命名空间作用域的 `static_assert` 走的是 parser 侧折叠口径 (M54), 看不见
// 符号表里的类常量, 会如实报 warning 而不是假通过 —— 那一条不在本夹具的判据里,
// 由 `printf` 的可观察值承担证据。
int main() {
    printf("v=%d self=%d w=%d ns=%d\n",
           box<int>::v, self_box<int>::v, wrapper<char>::w,
           wi::uses_ns_qual<int>::v);
    return 0;
}
