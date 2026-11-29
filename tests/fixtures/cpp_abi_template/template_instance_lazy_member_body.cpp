// 缺陷 (libcpp probe: mkdeps.cc 越过 D73 后的当前首错, 登记 D74):
//
//   类内嵌类型被用作类模板实参、且模板的**成员函数体**需要该实参完整时崩溃。
//   libcpp `mkdeps.cc` 的形状是
//     template<typename T> struct vec { T *ary; ~vec(){ delete[] ary; } ... };
//     class mkdeps { struct velt {...}; vec<velt> vpath; };
//   native Step 0 把 `vec<velt>` 单态化成**顶层合成实例类**, 并按**模板定义锚点**
//   排在包围类 `mkdeps` 之前; 而其实参 `velt` 要等 `mkdeps` 被处理 (第二遍
//   `build_class_members`) 才标记完整。此前 Sema 在实例锚点处**内联**构建实例的
//   成员函数体, 于是 `~vec{delete[] ary;}` / `sizeof(T)` 这类需 T 完整的体在
//   `velt` 尚未完整时被构建 → `invalid use of incomplete type 'velt'`。
//
//   关键张力 (为何不能简单改锚点/重排): 包围类 `mkdeps` 的**按值字段** `vec<velt>
//   vpath` 要求实例类 `vec<velt>` 的**布局**先于 `mkdeps` 完整 (C1); 而其实参嵌套
//   类型 `velt` 的**完整**又发生在 `mkdeps` 之内 (C2)。二者对整条声明方向相反,
//   唯有把「实例布局」(早) 与「实例成员体」(晚) 拆开 —— 即 C++ [temp.inst]/4 的
//   **惰性成员函数体实例化**: 成员体只在所有类型都完整后才构建。
//
//   修法 (单一真源): Sema 第三遍 —— 合成实例类 (名以 `__dcc_template_` 起) 的带体
//   成员函数在 pass 3 只登记符号、把体延到 `build_hir_from_decls` 处理完全部顶层
//   声明后统一构建。体构建复用预声明遍登记的同一符号 (`find_class_member_symbol`
//   + `FnSym::*_existing`), 符号身份/发射记账不变, 体内成员名/`this` 靠 `current_class`
//   解析。构造/析构「是否已有实体可调」的门控 (`class_needs_construction` /
//   `class_needs_destruction` / `delete_dtor_for`) 经 `deferred_member_syms` 与体构建
//   时机解耦, 避免「稍后内联构建的包围类误判无需构造/析构而静默漏发调用」。
//
//   本夹具 (全部与 g++ 逐项对照数值):
//     * 实例成员体需实参完整: 析构体 `delete[] ary`、成员体 `sizeof(T)`;
//     * 反「拆体破坏构造语义」的静默错值护栏: 构造 init-list (`ary=0,num=0`) 必须
//       真的执行 —— 读出 num/ary 的初值, 若延迟破坏了构造即读到未初始化错值;
//     * 成员函数体复用符号身份: `set()` 写入并回读, 值须正确;
//     * 内嵌类型直接取大小 (`sizeof(velt)`), 与实例体里的 `sizeof(T)` 互为对照。
extern "C" int printf(const char *fmt, ...);

template <typename T>
struct vec {
    T *ary;
    unsigned num;
    vec() : ary(0), num(0) {}
    ~vec() { delete[] ary; }                        // 体需 T 完整 (析构元素)
    unsigned elem_size() const { return (unsigned) sizeof(T); } // 需 T 完整
    void set(unsigned n) { num = n; }               // 复用同一方法符号
};

class mkdeps {
public:
    struct velt {
        const char *str;
        unsigned long len;
    };
    vec<velt> vpath;   // 内嵌类型作模板实参; 指针字段 (布局不需 velt 完整)
};

int main() {
    mkdeps m;
    // 构造体 init-list (ary=0,num=0) 必须真的执行 —— 惰性成员体若破坏构造语义,
    // 这里会读到未初始化的错值 (正是原型「拆体到线外」踩中的静默错值)。
    printf("init_num=%u ary_null=%d\n", m.vpath.num, m.vpath.ary ? 1 : 0); // 0 1
    // sizeof(velt): const char*(8) + unsigned long(8) = 16; 成员体在延迟遍构建。
    printf("elem_size=%u\n", m.vpath.elem_size());                         // 16
    m.vpath.set(7);
    printf("after_set=%u\n", m.vpath.num);                                 // 7
    printf("outer_sizeof_velt=%d\n", (int) sizeof(mkdeps::velt));              // 16
    return 0;
    // 作用域退出: ~mkdeps -> ~vec -> `delete[] ary` (ary=0, 安全)。析构体同样
    // 在延迟遍构建并真的被调用。
}
