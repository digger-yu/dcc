// D31: 嵌套 **enum** 的类型身份必须在「声明顺序之外」也查得到。
//
// libcpp `macro.cc` 的形状是
//     class vaopt_state { public: enum update_type { ERROR, .. }; update_type m_update; };
// 即枚举名出现在**非静态数据成员的类型**里。早前 `build_class_members` 把
// `CppDecl::Enum` 的登记排在第 3 遍, 而数据成员的类型转换在第 1 遍就发生,
// 于是报 `unknown class type: update_type`。另一半机制: parser 会把类型位置的
// 限定名 `T::ut` 剥成短名 `ut`, Class 符号有一条全局按名兜底、Enum 没有,
// 所以类外的限定用法同样报死。本夹具把两侧使用点都钉住, 并保留修复前
// **就已经能过**的形状 (返回类型 / 参数类型 / 全局与 namespace enum) 作护栏。
//
// 注: 歧义同名 (`struct A { enum E; }; struct B { enum E; };` 类外用裸短名) 不在
// 本夹具内 —— g++ 接受而 dcc 按设计维持干净拒绝 (见单测反向护栏)。
#include <cstdio>

class State {
public:
    enum update_type { ERROR, DROP, INCLUDE, BEGIN, END };

    // (1) 构造函数初始列表里用同类枚举器名
    State() : m_update(ERROR), m_ptr(nullptr), m_n(0) {
        // (2) 数组成员: 逐格赋值, 不依赖聚合初值
        m_hist[0] = DROP;
        m_hist[1] = INCLUDE;
        m_hist[2] = END;
    }

    // (3) 按值数据成员 —— 本缺陷的直接触发点
    update_type m_update;
    // (4) 指针成员: 不要求完整类型, 但同样需要名字身份
    update_type *m_ptr;
    // (5) 数组成员
    update_type m_hist[3];
    int m_n;

    // (6) 返回类型 / (7) 参数类型: 修复前已可用, 留作护栏
    update_type f() {
        m_n++;
        return INCLUDE;
    }
    int count(update_type k) { return (int)k; }

    // (8) 类内 typedef 转发嵌套枚举名
    typedef update_type ut_alias;
    ut_alias via_typedef() { return DROP; }
};

// (9) 类外定义里用 qualified 名作返回类型
State::update_type g(State &s) { return s.f(); }

// 另一个**不同名**的嵌套枚举: 兜底按名回扫时两条候选分属不同名字,
// 必须互不干扰 (唯一候选守卫只在同名歧义时才收紧)。
class Other {
public:
    enum mode_type { M_FAST, M_SAFE };
    Other() : m_mode(M_SAFE) {}
    mode_type m_mode;
};

// 全局 enum 与 namespace enum 的既有路径不得受影响
enum global_color { GC_RED, GC_GREEN };

namespace ns {
enum ns_kind { NK_A, NK_B };
} // namespace ns

int main() {
    State s;
    printf("init=%d,%d,%d,%d ptr_null=%d\n", (int)s.m_update, (int)s.m_hist[0],
           (int)s.m_hist[1], (int)s.m_hist[2], (s.m_ptr == nullptr));

    // 实参求值顺序未定: 有副作用的调用与读取其状态必须拆成两条语句取值
    int r = (int)s.f();
    int n = s.m_n;
    printf("f=%d n=%d\n", r, n);

    // 类内 unscoped enum 的枚举器注入**类作用域**, 类外必须限定取用
    printf("count=%d typedef=%d\n", s.count(State::BEGIN), (int)s.via_typedef());

    // (10) 类外限定名作局部变量类型 + sizeof
    State::update_type q = State::END;
    int sq = (int)sizeof(State::update_type);
    printf("q=%d size=%d\n", (int)q, sq);

    int gv = (int)g(s); // g 会再次 bump m_n, 单独取好序
    int n2 = s.m_n;
    printf("g=%d n2=%d via_ptr=%d\n", gv, n2, (int)(s.m_ptr == nullptr));

    Other o;
    printf("other=%d\n", (int)o.m_mode);

    printf("glob=%d ns=%d gsize=%d\n", GC_GREEN, (int)ns::NK_B, (int)sizeof(global_color));
    return 0;
}
