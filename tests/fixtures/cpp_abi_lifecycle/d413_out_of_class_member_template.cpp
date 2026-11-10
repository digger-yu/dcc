// D413 第③片：成员模板的**类外定义**（两重模板头）必须并回所属类模板的类体，
// 并且带着自己那一重头 —— GCC `gcc/wide-int.h` 的书写形态就是这一种
// （`generic_wide_int` 的 `template <typename T> generic_wide_int (const T &)`
// 声明在 `:781`、定义在 `:846`；`wide_int_ref_storage` 同理在 `:1070`/`:1088`）。
//
// 修前的形状（全部实测过，不是推测）：
//  1. 采集端 `take_out_of_class_template_members` 只看 `Template` 的**一层**内体，
//     两重头那条既不摘下也不放回 ⇒ 整条定义被 `native.rs::filter_template_decls`
//     剔除，实例类里只剩类内那一条**纯声明**；
//  2. 类内那条声明本身还先被**降级成 `Opaque`**：判据表
//     `template_args_content_is_type_like` 收了 `typename` 却没收 `class`
//     ([temp.param]/1 里两者是同一个 `class-specifier`)，于是
//     `template <class T> gw (const T &x);` 的尖括号被判成「不像实参表」，
//     分发器走 `Other`（顶层声明机器），那一台锚不住没有返回类型的 ctor 形。
//     同一形把 `class` 换成 `typename` 就过 —— 一张表漏一个枚举值；
//  3. `ensure_ctor_instance` 无条件 `body.is_decl = false`，把「只有声明」折成
//     「有体」⇒ 实例类里多出一枚**空体转换构造**。
// 三者叠起来的结果是 `gw<st> xi (x);` 静默退成 `xi()` 的值（g++ `1` / dcc `0`，
// 编译链接全绿）—— 本站的红线，不是「拒得不对」。
//
// 判据是**值**而不是「编得过」：`st` 的两条构造各写不同的值（默认 0 / `long` 版乘 3），
// `gw` 的构造模板写 `(long)x`，所以「选中哪一条」在值上分得开；`D` 格前把同尺寸级的
// 空闲堆块涂成 0x5A，于是「分配回来却没构造」露成垃圾而不是侥幸的 0。
//
// 本站明确**不收**的两形（按实测登记，不在这里顺手修）：
//  * 非模板类的成员模板写在类外 (`struct S { template <class T> int f(T); };`
//    + `template <class T> int S::f(T) {}`) —— 归属判据 `template_owner_qualifier`
//    要求所属名是 template-id (`V<T>`)，普通类名 `S` 根本不进这条分拨，仍报
//    `member 'f' not found`（响亮，不是错值）；
//  * 方法形成员模板的**调用**（`D413` 那片 ① 的同一形）。本夹具的 `F` 格只钉
//    「类模板实例的成员模板方法在类外定义后能调用」，不覆盖 ①。
#include <cstdio>
#include <cstdlib>
#include <cstring>

// 存储类：两条构造各写不同的值，选中哪一条在值上看得出来。
struct st {
    long v;
    st() : v(0) {}
    st(const long& x) : v(x * 3) {}
};

// 被测类：构造模板与方法形成员模板**都只有类内声明**。
// 头写 `class`（而不是 `typename`）—— 那正是缺口 2 的触发拼写。
template <class S> struct gw {
    S s;
    gw() {}
    template <class T> gw(const T& x);
};
template <class S> template <class T> gw<S>::gw(const T& x) : s((long)x) {}

// 对照件：同一枚成员模板构造**写在类内**（这条轴第一片已经通了）。
template <class S> struct gwi {
    S s;
    gwi() {}
    template <class T> gwi(const T& x) : s((long)x) {}
};

// 转发链：`H` 的构造模板也写在类外，而它的 mem-initializer `: g(x)` 是
// **下一层**构造请求点 —— 少发那一跳就只物化最外层，死在链接期。
// （`H` 必须是**类模板**：普通类的类外成员模板定义不归本条分拨，见文件头。）
template <class G> struct H {
    G g;
    template <class T> H(const T& x);
};
template <class G> template <class T> H<G>::H(const T& x) : g(x) {}

// `new gw<st>(9)` 与 `H<gw<st>> h(11);` 这两形要先跨过 **`D422`**（template-id 拼写
// 在「字符串→类型」那一处不解析；实测 `new gw<st>(9)` 报
// `unknown type name: gw<st> (使用点: main)`，而 `gw<st> a(5);` 的声明位是过的），
// 本站不顺手修它。改写成 typedef 之后请求点与实例化都不变，这一格仍在 ③ 这条轴上。
typedef gw<st> GS;
typedef H<GS> HGS;

// 反向件：聚合初始化不许被构造模板那条轴接走。
struct Ag { int a, b; };

int main() {
    void* keep[48];
    for (int i = 0; i < 48; ++i) { keep[i] = malloc(48); memset(keep[i], 0x5A, 48); }
    for (int i = 0; i < 48; ++i) free(keep[i]);

    gw<st> a((long)5);            printf("A %ld\n", a.s.v);  fflush(stdout);
    gw<st> b = 7;                 printf("B %ld\n", b.s.v);  fflush(stdout);
    gwi<st> c = 8;                printf("C %ld\n", c.s.v);  fflush(stdout);
    GS* p = new GS((long)9);      printf("D %ld\n", p->s.v); fflush(stdout);
    HGS h(11);                    printf("E %ld\n", h.g.s.v); fflush(stdout);
    gw<st> r((long)5);
    gw<st> t(7);
    printf("G %ld %ld\n", r.s.v, t.s.v); fflush(stdout);
    Ag x = { 1, 2 };              printf("H %d %d\n", x.a, x.b); fflush(stdout);

    delete p;
    return 0;
}
