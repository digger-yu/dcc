// 缺陷 (libcpp probe: init.cc 首错, 登记 D70):
//
//   整份 GCC <internal.h> 包在 `extern "C" { ... }` 里。此前 native 前端把块体当
//   不透明原文透传, 于是:
//     (a) 块内枚举量对主解析器的**常量折叠**不可见 -> `const char *inits[M_HWM]`
//         这类局部数组维度折不动, 整条声明降级 OpaqueStmt;
//     (b) 块体文本截取一旦边界错位 (吃掉首个 `typedef` 关键字), 块内
//         `typedef struct {...} imaxdiv_t;` 退化成「定义一个名为 imaxdiv_t 的变量」,
//         把它当类型引用即报 `unknown class type: imaxdiv_t`。
//
//   修法 (单一真源): parse_linkage_spec 块形态用**边界精确到 token** 的 inner 文本,
//   在主解析器里解析一次, 携带真实 decls, 并把其编译期常量表回灌进主解析器
//   (`absorb_fold_tables`); 匿名唯一名计数器跨子解析器连续 (`anon_counter`)。
//   sema/native 直接消费携带的 decls, 不再另起子解析器重解析。
//
//   本夹具把三条路径全部铺开并与 g++ 逐项对照数值 (静默错值可检):
//     * 块内枚举量 M_HWM 作局部数组维度, 逐元素写回求和;
//     * 块内匿名 struct typedef (glibc imaxdiv_t 同形) 被块内函数与块外函数引用;
//     * 块内具名 struct typedef 被块外函数引用;
//     * sizeof 布局随匿名 / 具名 struct 一并核对。
extern "C" int printf(const char *fmt, ...);

extern "C" {
// (a) 块内枚举量: 末尾哨兵 M_HWM 用作局部数组维度
enum { M_EXPORT, M_MODULE, M_IMPORT, M_HWM };
// (b1) 块内匿名 struct typedef (glibc imaxdiv_t 同形)
typedef struct {
    long int quot;
    long int rem;
} mydiv_t;
// (b2) 块内具名 struct + typedef 别名
struct named_pair {
    long int a;
    long int b;
};
typedef struct named_pair named_t;
// (b1') 块内函数引用块内匿名 typedef (原型: imaxdiv 就定义在 extern "C" 里)
long use_anon_inside() {
    mydiv_t d;
    d.quot = 100;
    d.rem = 1;
    return d.quot - d.rem;
}
}

// (a) 用块内枚举量 M_HWM 作维度; 折不动会整条降级 OpaqueStmt。
int fold_via_enum_dim() {
    int acc[M_HWM];
    for (int i = 0; i < M_HWM; i++) acc[i] = i + 1;
    int s = 0;
    for (int i = 0; i < M_HWM; i++) s += acc[i];
    return s;
}

// (b1) 块外函数按值引用块内匿名 typedef 类
long use_anon_outside(mydiv_t d) {
    d.quot = 7;
    d.rem = 3;
    return d.quot + d.rem;
}

// (b2) 块外函数按值引用块内具名 typedef 类
long use_named_outside(named_t p) {
    p.a = 50;
    p.b = 25;
    return p.a - p.b;
}

int main() {
    mydiv_t m;
    m.quot = 0;
    m.rem = 0;
    named_t np;
    np.a = 0;
    np.b = 0;

    // M_HWM == 4 -> sum(1..4) == 10
    printf("dim_sum=%d\n", fold_via_enum_dim());
    printf("sizeof_mydiv=%d\n", (int) sizeof(mydiv_t));
    printf("sizeof_named=%d\n", (int) sizeof(named_t));
    printf("anon_inside=%ld\n", use_anon_inside());
    printf("anon_outside=%ld\n", use_anon_outside(m));
    printf("named_outside=%ld\n", use_named_outside(np));
    return 0;
}
