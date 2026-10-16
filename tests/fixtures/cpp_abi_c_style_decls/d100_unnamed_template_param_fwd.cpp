// 缺陷 D100：匿名模板类型形参的前置声明曾被 parser 降级 OpaqueStmt 硬拒整 TU。
// GCC `gcc/coretypes.h:64` 的 `template<typename> class opt_mode;`（被几乎整个
// gcc/ 包含）用「只给关键字、不给名字」的类型形参做前置声明——[temp.param] 合法
// 惯用法（只关心形参「种类」）。parse_template_decl 的形参循环此前缺这一分支，
// `has_kw` 消费 `typename`/`class` 后落到 `expect_ident()` 对 `>` 直接 Err，整条
// 冒泡降级 Opaque、sema 硬报 `unsupported opaque declaration`（曾阻塞 24/34
// generator TU）。修复：与无名参数包 (B5) 同构地合成占位名、完整消耗语法。
//
// 本夹具刻意只走完全确定的子集：匿名形参前置声明（opt_mode 形状，仅需被正确解析、
// 不扰动后续布局）＋ 具名/命名混合模板的真实定义与实例化取值。mangling、异常等
// 不确定面一概不碰，保证 g++ 为有效 oracle。
#include <cstdio>

// D100 本体形状：匿名类型形参的前置声明（不实例化，仅证明其所在 TU 完整编译）。
template <typename>
class opt_mode_fwd;

// 具名形参、真实实例化并观察取值的类模板（走既有正常路径）。
template <typename T>
struct box {
    T v;
    T get() { return v; }
};

// 命名 + 匿名混合形参的模板定义 + 实例化：匿名形参在「定义」里也必须被正确解析。
template <typename T, typename>
struct mixed {
    T v;
};

int main() {
    box<int> b;
    b.v = 41;
    mixed<char, int> m;
    m.v = 7;
    printf("box=%d\n", b.get());
    printf("mixed=%d\n", (int)m.v);
    return (b.get() == 41 && (int)m.v == 7) ? 0 : 1;
}
