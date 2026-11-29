// out_of_class_template_members.cpp — C++ native 后端「类模板的类外定义」正向夹具
// (方案 D11 / Step 12)
//
// 真实触发点是 libcpp 的 `include/rich-location.h`:
//     template <typename T, int NUM_EMBEDDED>
//     semi_embedded_vec<T, NUM_EMBEDDED>::semi_embedded_vec () : m_num (0) { }
// 即**限定名里出现模板实参** (`X<args>::member`) 的类外定义。它与早已支持的
// `X::member` (普通类的类外定义) 只差那个 `<...>`: 旧 parser 收集限定链时撞上
// `<` 就断链, `parse_param_list` 拿到 `<T>::V (...)` 报错, 整条声明冒泡到顶层
// 容错降级成 `CppDecl::Opaque`, sema 随即硬报
// `unsupported opaque declaration:  <typename T, int NUM_EMBEDDED>`
// —— libcpp 16 个 TU 里 12 个的统一首错。
//
// 覆盖形态 (每行都 printf 出观察值, 与 g++ 真值逐行比对):
//   1) 构造函数      `template <class T> V<T>::V() {}`
//   2) 析构函数      `template <class T> V<T>::~V() {}`
//   3) const 成员函数 `template <class T> int V<T>::f() const {}`
//   4) 双形参类模板   `template <class T, int N> W<T, N>::W()` + `W<T, N>::sz()`
//   5) 返回类型本身是 template-id 的自由函数 `template <class T> Box<T>* mk()`
//      (它必须**不**被误认成类外定义, 两者只差那个 `::`)
//   6) 定义写在另一个同名 `namespace ns {}` 块里的类模板 (GCC 头的常见排布)
//
// 刻意**不放**本目录的两种形态 (语法已由 parser 单测固定, 但下游消费另有缺口,
// 放进来只会让「每条夹具都必须被 g++ 接受且逐行一致」的门禁变红):
//   * 静态数据成员定义 `template <class T> int V<T>::cnt = 0;` —— 解析成保留限定名
//     (`V<T>::cnt`) 的 `CppDecl::GlobalVar`, 实例化侧还没有消费它的通路;
//   * 多级限定 `template <class T> void A<T>::B::f() {}` —— 所属类是类模板的
//     嵌套类, 而「实例化类模板的嵌套类」本身在下游就是既有缺口 (与类外定义无关:
//     `A<int>::B b; b.z = 6;` 纯类内定义同样报 `unknown class type`)。
//   另外 `T d[N]` 数组成员只观察 sizeof, 不做下标访问: 对实例化类的数组成员取
//   下标是既有缺口 (`subscripted value is not an array or pointer`), 同样与 D11 无关。
#include <cstdio>

// ---- 形态 1/2/3: 单形参类模板, 构造/析构/const 成员函数全部写在类外 ----
template <class T>
struct V {
    T* p;
    int tag;
    V();
    ~V();
    int f() const;
};

template <class T>
V<T>::V() { p = 0; tag = 11; }

template <class T>
V<T>::~V() { tag = -11; }

template <class T>
int V<T>::f() const { return tag + 1; }

// ---- 形态 4: 类型形参 + 非类型形参, 限定名里写的是 `W<T, N>` ----
template <class T, int N>
struct W {
    T d[N];
    int filled;
    W();
    int sz() const;
};

template <class T, int N>
W<T, N>::W() { filled = N; }

template <class T, int N>
int W<T, N>::sz() const { return N * 2; }

// ---- 形态 5: 返回类型是 template-id 的自由函数 (限定名里没有 `::member`) ----
template <class T>
struct Box {
    int v;
    Box();
};

template <class T>
Box<T>::Box() { v = 5; }

template <class T>
Box<T>* make_box() { Box<T> b; return 0; }

// ---- 形态 6: 类模板与类外定义分处两个同名 namespace 块 ----
namespace ns {
template <class T>
struct K {
    T head;
    int n;
    K();
    int push(const T& x);
};
}

namespace ns {
template <class T>
K<T>::K() { head = T(); n = 0; }

template <class T>
int K<T>::push(const T& x) { head = x; n = n + 1; return n; }
}

int main() {
    // 形态 1: 构造函数体必须真的落进实例化出来的类 (不并回时读到的是栈垃圾)
    V<int> v;
    printf("ctor_p=%d ctor_tag=%d\n", (int)(long)v.p, v.tag);
    // 形态 3: 带 const 限定的类外成员函数
    printf("const_fn=%d\n", v.f());
    // 形态 2: 类外析构函数
    {
        V<int> scoped;
        printf("dtor_tag_before=%d\n", scoped.tag);
    }
    printf("after_scope_tag=%d\n", v.tag);

    // 形态 4: 非类型形参 `N` 在类外定义体里必须被代入; 不同实参各自单态化
    W<char, 3> w;
    printf("tpl_nt_filled=%d sz=%d\n", w.filled, w.sz());
    W<int, 5> w5;
    printf("tpl_nt5_filled=%d sz=%d\n", w5.filled, w5.sz());

    // 形态 5: 自由函数的返回类型是 `Box<T>*`, 而 `Box<T>::Box()` 仍是类外定义
    Box<long> bb;
    int made = (int)(long)make_box<int>();
    printf("box_v=%d make_null=%d\n", bb.v, made);

    // 形态 6: 命名空间里的类模板 (libcpp 的 `namespace cpp` 就是这一形)。
    // `kk.n` 必须在调用 `push` **之前**取好: printf 实参的求值顺序是 unspecified,
    // 写在同一个调用里 g++ 与 dcc 可以各给一个数, 那就不是可比对的观察值。
    ns::K<int> kk;
    int kk_n0 = kk.n;
    int kk_pushed = kk.push(7);
    printf("ns_ctor_n=%d ns_push=%d ns_head=%d\n", kk_n0, kk_pushed, kk.head);

    // 布局不因为「定义写在类外」而改变 (与 g++ 的 sizeof 逐一对齐)
    printf("sizeof_v=%d sizeof_w=%d sizeof_box=%d\n",
           (int)sizeof(V<int>), (int)sizeof(W<char, 3>), (int)sizeof(Box<long>));
    return 0;
}
