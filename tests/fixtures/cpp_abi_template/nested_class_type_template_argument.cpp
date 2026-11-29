// 缺陷 (libcpp probe: mkdeps.cc 首错, 登记 D73):
//
//   类内嵌类型被用作类模板实参时崩溃。libcpp `mkdeps.cc` 的形状是
//     class mkdeps { struct velt {...}; vec<velt> vpath; vec<mkdeps::velt> ...; };
//   native 后端 Step 0 把 `vec<...>` 单态化成**顶层合成实例类**, 并按**模板定义
//   锚点**排在包围类之前; 该实例类字段类型 `velt` / `mkdeps::velt` 要等包围类
//   第二遍 (`build_class_members`) 才登记。此前前向注册遍 (`register_classes_deep`)
//   只对 **namespace** 递归登记其嵌套 tag (所以 `n::X` 作实参一直能用), 却漏了
//   类体 —— 于是实例类字段解析不到 `velt` → `unknown class type: velt`。
//
//   修法 (单一真源): 前向注册遍镜像 namespace 的处理, 递归登记类体内的嵌套 tag,
//   使 `Owner::Nested` / 裸 `Nested` 的短名在符号表里提前可见、限定名可正确推出。
//   递归推进的作用域**仅携带类名、不设 owner_symbol**, 因此不会把包围类误标成
//   已拥有 class_scope (否则第二遍占位复用被扰动、且裸名会在普通查找里命中未
//   构建的前向壳, 把按值嵌套类用法从「已能编译」退化成 `invalid use of incomplete
//   type`)。
//
//   本夹具覆盖 (全部与 g++ 逐项对照数值):
//     * 裸内嵌名 `velt` 作类模板实参 (包围类内使用点, mkdeps 同形);
//     * 限定自引用 `mkdeps::velt` 作类模板实参;
//     * 命名空间内类持同样形状;
//     * 两个独立类各嵌同名 `tag` 作模板实参, 且按值各建不同布局的对象 —— 反
//       护栏: 前向登记不得把不同 owner 的同名嵌套类型混为一个 (静默错值)。
extern "C" int printf(const char *fmt, ...);

// 模板成员是指针 (实例只需实参的身份, 与 mkdeps 的 vec<T>{ T *ary; } 同形)。
template <typename T>
struct vec {
    T *arr;
    unsigned num;
    unsigned alloc;
};

class mkdeps {
public:
    struct velt {
        const char *str;
        unsigned long len;
    };
    vec<velt> vpath;            // 裸内嵌名作实参
    vec<mkdeps::velt> spare;    // 限定自引用作实参
    velt head;                  // 内嵌类型直接按值成员 (mkdeps 构建后 velt 完整)

    unsigned count() const { return vpath.num + spare.num; }
    unsigned long head_len() const { return head.len; }
};

namespace ns {
class holder {
public:
    struct item {
        int v;
    };
    vec<item> pool;
    item seed;
    unsigned total() const { return pool.num + (unsigned) seed.v; }
};
}  // namespace ns

// 反护栏: 两个独立类各嵌一个**同名但布局不同**的 tag, 分别作模板实参并按值建对象。
// 若前向登记把 `tag` 的短名在全局混成一个, 这里会读出错误的字段布局。
class alpha {
public:
    struct tag {
        long a;
    };
    vec<tag> t;
    long probe() const {
        tag x;
        x.a = 11;
        return x.a + (long) t.num;
    }
};
class beta {
public:
    struct tag {
        long b;
        long c;
    };
    vec<tag> t;
    long probe() const {
        tag x;
        x.b = 20;
        x.c = 5;
        return x.b - x.c + (long) t.num;
    }
};

int main() {
    mkdeps m;
    m.vpath.num = 1;
    m.spare.num = 2;
    m.head.len = 7;

    ns::holder h;
    h.pool.num = 3;
    h.seed.v = 4;

    alpha a;
    beta b;
    a.t.num = 0;
    b.t.num = 0;

    printf("mkdeps_count=%u\n", m.count());        // 1 + 2 = 3
    printf("mkdeps_head_len=%lu\n", m.head_len()); // 7
    printf("holder_total=%u\n", h.total());        // 3 + 4 = 7
    printf("alpha_probe=%ld\n", a.probe());        // 11 + 0 = 11
    printf("beta_probe=%ld\n", b.probe());         // 20 - 5 = 15
    // 同名嵌套 tag 属不同类型: alpha::tag 是单 long, beta::tag 是两 long。
    printf("sizeof_alpha_tag=%d\n", (int) sizeof(alpha::tag)); // 8
    printf("sizeof_beta_tag=%d\n", (int) sizeof(beta::tag));   // 16
    return 0;
}
