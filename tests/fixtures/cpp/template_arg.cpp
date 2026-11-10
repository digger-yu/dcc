// P2.3: C++ 模板实参语法 T<U> (Section 6 / 模板实例化行)
// 验证 dcc cpp 解析器接受 `std::vector<int>` / `Map<K, V>` 等
// 模板实例化语法 (M18 阶段实装 parse_mangle_type 的 `<` 识别
// + looks_like_template_args_after_lt 嵌套判断). 完整单态化
// 仍走 M10+ `try_substitute` 简化版, 本 fixture 只验证
// 解析 + lower 阶段不报错.

struct Box {
    int v;
    Box(int x) : v(x) {}
};

// 模板类: 仅声明, 不要求单态化
template <class T> struct Holder {
    T payload;
};

// 用 T<U> 语法声明指针/引用, 仅走解析路径
int test_template_arg_parse() {
    Holder<int>* h = 0;
    // 嵌套模板实参: `Holder<Holder<int>>*` 需要 lexer 把
    // 末尾的 `>>` 正确处理 (我们 M18 把 `Shr` 视作两层 `>`).
    Holder<Holder<int>> nested;
    // D372 站改动: 这一形的**指针版** `Holder<Holder<int>>* hh = 0;` 不能留在这里 ——
    // 偶数层嵌套的闭合链把 `*` 吃进模板实参表 (`D373` 登记的形状)，`hh` 的类型因此
    // 记成类对象本身，`= 0` 于是从「指针初始化」变成「整型初始化类对象」，
    // 撞上 `D372` 新立的判据并被硬拒。本用例考的是 `>>` 的词法拆分，与指针层数无关，
    // 这里改用**奇数层**的指针形保留同一份拆分覆盖；`D373` 落地时应翻回偶数层。
    Holder<Holder<Holder<int>>>* hh = 0;
    Box b(7);
    int x = b.v;
    // 用 `(void)` 抑制 unused warnings
    (void)h;
    (void)nested;
    (void)hh;
    return x; // 期望 7
}
