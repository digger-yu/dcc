// 缺陷 (libcpp probe: line-map.cc 越过 D74/D75 族后的当前首错, 登记 D77):
//
//   静态成员函数 (static member function) 的调用被错误地按「实例方法」处理。
//   libcpp `line-map.cc` 的形状是
//     struct source_range { static source_range from_location (location_t); };
//     source_range line_maps::get_range_from_pos (location_t loc)
//       { ... return source_range::from_location (loc); }
//   即在**一个无关类 `line_maps` 的成员函数体内**, 限定调用**另一个类
//   `source_range` 的静态成员函数**。此前 Sema 的调用分派里, 只要被调符号
//   `kind==Method` 且「当前在某个类内」, 就当作隐式 `this->m()` 补 this, 并对
//   成员做 base-adjust (见 `adjust_pointer_to_member_base`)。静态成员函数虽
//   `kind==Method` 却**没有 this**, 于是对 `from_location` 按其属主 `source_range`
//   相对当前类 `line_maps` 做 base-adjust -> `member does not belong to this class
//   hierarchy` (干净拒绝)。同一缺口还会让「在本类里裸调本类静态函数」被塞进一个
//   多余的 this 实参 (潜在静默错值)。
//
//   修法 (单一真源): 把「静态」这一真实语义属性落到符号上 (`CxxSymbol::is_static`,
//   由 `build_function` 从 `FnSym::is_static` 登记, 声明与类外定义复用同一符号时
//   取值一致), 调用点在隐式补 this 的判据里排除静态成员函数; 静态成员函数按自由
//   函数那样 `Direct` 调用 (无 this)。
//
//   本夹具 (全部与 g++ 逐项对照数值, 覆盖被修分派的各条边):
//     * 无关类成员函数体内限定调用他类静态函数 —— 正是 line-map 触发形状;
//     * 全局作用域限定调用静态函数 (返回带字段的聚合, 验证无 this 时字段正确);
//     * 本类内裸调本类静态函数 (曾潜在多塞 this 的静默错值面);
//     * 类外定义 (out-of-line) 的静态成员函数复用同一符号仍按无 this 调用;
//     * 反护栏: 普通实例成员调用仍正确绑定 this/字段 (未被误排除)。
extern "C" int printf(const char *fmt, ...);

struct source_range {
    int m_start;
    int m_finish;
    // 静态成员函数: 返回一个 source_range, 无 this。
    static source_range from_location(int loc) {
        source_range r;
        r.m_start = loc;
        r.m_finish = loc + 1;
        return r;
    }
};

// line_maps 与 source_range 无继承关系; 其成员函数体内限定调用他类静态函数,
// 正是触发 `member does not belong to this class hierarchy` 的形状。base 字段
// 参与运算, 保证「修静态」没把「实例 this」一起弄坏。
class line_maps {
public:
    int base;
    source_range get_range(int loc) {
        source_range r = source_range::from_location(loc);   // 他类限定静态调用
        r.m_start += base;                                   // this->base 正常参与
        return r;
    }
};

// 静态成员函数「类内声明 + 类外定义」: 类外定义复用同一符号, is_static 取值一致,
// 调用点仍不得隐式补 this。
class counter {
public:
    int v;
    counter(int x) : v(x) {}
    static int twice(int x);                         // 类内声明 (静态)
    int use_bare(int x) { return twice(x) + v; }     // 本类内裸调本类静态 (曾潜在塞 this)
    int inst_get() { return v; }                     // 实例成员 (反护栏: 仍需 this)
};
int counter::twice(int x) { return x * 2; }          // 类外定义 (复用同一符号)

// 回归护栏 (与 `access_legitimate_privates` 同形, 段错误级): 静态函数**类内声明
// + 类外定义**且**取对象引用并解引用**。C++ 规定类外定义不重复 `static`, 若把符号
// is_static 直接赋值 (非 OR 吸收), 类外定义会把 true 降级为 false → 调用点按无
// this 发射、定义却塞回 this 形参 → 指针形参错位 → 运行期解引用野指针段错误。
class ledger {
public:
    int open_;
    ledger(int x) : open_(x) {}
    static int total(const ledger& a, const ledger& b);          // 类内声明 (静态)
    int use_total(const ledger& other) { return total(*this, other); }  // 本类裸调静态(引用)
};
int ledger::total(const ledger& a, const ledger& b) { return a.open_ + b.open_; }  // 类外定义

int main() {
    // (1) 全局限定静态调用: loc=5 -> m_start=5, m_finish=6。
    source_range r = source_range::from_location(5);
    printf("qualified_static=%d,%d\n", r.m_start, r.m_finish);       // 5,6

    // (2) 无关类成员函数体内调用他类静态 + this 字段参与: 7+100, 7+1。
    line_maps lm;
    lm.base = 100;
    source_range r2 = lm.get_range(7);
    printf("cross_class_static=%d,%d\n", r2.m_start, r2.m_finish);   // 107,8

    // (3) 本类内裸调类外定义的静态: twice(20)=40, +v(3)=43。
    counter c(3);
    printf("bare_static_in_class=%d\n", c.use_bare(20));             // 43

    // (4) 反护栏: 实例成员仍正确绑定 this (v=3)。
    printf("instance_member=%d\n", c.inst_get());                    // 3

    // (5) 回归护栏: 类外定义、取对象引用并解引用的静态函数, 调用/定义参数不错位。
    ledger l1(4), l2(5);
    printf("out_of_class_static_deref=%d\n", l1.use_total(l2));       // 9
    return 0;
}
