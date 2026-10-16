// 缺陷 D115（g++ 逐值交叉夹具）—— 嵌套类**自身**的成员别名，以及「以该嵌套类为
// 实参被单态化」的自由函数模板，必须一起走通（`hash-map.h:42-47` + `hash-table.h:887`
// 的合流形状，真源树上就是这条链产出 `unknown class type: hash_entry`）。
//
// 本站根因修的是实例名，而这条墙上有三个名字互相咬合：
//   1. `struct entry { typedef entry value_type; };` —— 别名**目标**就是嵌套类自己，
//      它在实例里被改名后目标必须跟着改 (靠 `substitute_decl` 同一张替换表: 嵌套类
//      递归时拿到自己的新名，注入类名 `entry` -> 新名，typedef 目标随之折出)；
//   2. `vt` = `typename entry::value_type` 在**声明类型位置**要用到，折出的必须也是
//      同一个实例名 (r3/r4 的 sizeof 钉死)；
//   3. `tpl_addr (e)` —— 自由函数模板以**嵌套类**为实参被单态化（真源上是
//      `hash-table.h:887` 的 `std::move (x)` 位），产物名与签名里出现的都必须是
//      **实例名**。D115 前这里 bake 出的伪实体名里嵌的是**裸短名** `entry`（真树实测：
//      `__dcc_tplfn_std_move_2_hash_entry`，签名也含 `hash_entry`），它按被调模板
//      锚点插回声明流、早于提供该名字的实例类，sema 只能报
//      `unknown class type: entry` (= 真源树上的 `unknown class type: hash_entry`)。
//
// 为什么写本地 `tpl_addr` 而不是直接 `std::move (e)`：两者对**本站根因**的牙完全
// 等价（都是「自由函数模板 + 实例嵌套类作实参」的单态化），但真 `std::move` 会同时
// 拖进两条与本站无关的既有缺口，把别人的缺陷算成本站的牙：
//   • dcc 内置 `<utility>` 里 `T& move (T& x) { return x; }` 命中「`return 引用形参;`」
//     静默错值缺陷 —— 实测普通全局类 `P x = std::move (y);` g++=37 / dcc=垃圾（见 §0.3，
//     本站已把它登记成优先级最高的 D116）；
//   • 改成值返回的本地替身 (`T tpl_move (const T& x) { T r = x; return r; }`) 则要求
//     实例类在该锚点已**完整** (`invalid use of incomplete type`，另一条锚点排序缺口)。
// `tpl_addr` 只把 T 用在**引用/指针**位置，既能把实例名顶到伪实体名与签名里（牙到位），
// 又不要求完整类型，也不会碰引用返回。
//
// 刻意剥离的**正交**缺口 (各自另立，见 §0.3)：`return 引用形参;` 静默错值、按值/按
// 引用返回形参的伪实体锚点完整性。二者都不属于「嵌套类实例名」这一根因。
#include <cstdio>
#include <cstddef>
using std::printf;

template <typename T>
T* tpl_addr (T& x) { return &x; }   // std::move (x) 位的同形替身: T 只出现在引用/指针位

template <typename K, typename V>
struct holder {
    struct entry {
        K m_key;
        V m_value;
        int tag;
        typedef entry value_type;   // 目标是**自己** (hash-map.h:45 同形)
    };
    typedef typename entry::value_type vt;
    entry head;
    int run (const K &k) {
        entry e;                    // 体内裸用嵌套类名
        e.m_key = k;
        e.m_value = 2;
        e.tag = 30;
        entry* p = tpl_addr (e);            // 以实例嵌套类为实参的单态化自由函数模板
        entry moved = *p;                   // 解引用拷回，继续逐字段算值
        return moved.tag + (int) moved.m_key + (int) moved.m_value;
    }
    int alias_probe () { return (int) sizeof (vt); }
};

int main () {
    holder<int, int> h;
    holder<long, long> g;
    h.head.tag = 3;
    g.head.tag = 4;
    printf ("r1=%d\n", h.run (5));          // 30 + 5 + 2 = 37
    printf ("r2=%d\n", g.run (6));          // 30 + 6 + 2 = 38
    printf ("r3=%d\n", h.alias_probe ());    // sizeof entry<int,int>   = 12
    printf ("r4=%d\n", g.alias_probe ());    // sizeof entry<long,long> = 24
    printf ("r5=%d\n", (int) sizeof (h));    // 别名折到的是自己那一份: 12 / 24
    printf ("r6=%d\n", (int) sizeof (g));
    return 0;
}
