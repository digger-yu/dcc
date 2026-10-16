// 缺陷 D111：函数模板的**声明符形参表**里带默认实参（`signop sgn = SIGNED`），而调用点
// **省略**了那个带默认值的尾部形参（`wi::neg_p(xi)` 只给 1 个实参）时，`template.rs::deduce_args`
// 的元数闸门此前要求「实参个数 == 形参个数」，不看函数形参是否带默认，于是把这条 g++ 完全合法的
// 少实参调用判成 `no matching function for call to 'neg_p(...)': all template candidates were
// excluded...` 硬拒。GCC generator 探针里 `wi::neg_p`（`gcc/wide-int.h:2224`，声明 `UNARY_PREDICATE
// neg_p(const T&, signop = SIGNED)`）以 24/34 的频次位列新的 top-1 阻塞。
//
// 根因不是「闸门太严」这么简单：M30.2 的 parser 对形参 `= expr` **depth-skip 直接丢值**，任何调用
// 路径（模板 + 非模板）都**没有默认实参的应用机制**。若只放宽闸门而不补齐缺省实参，调用点会漏传
// `sgn`、实例体读到垃圾 —— 把硬错变成**静默错值**（实测 gcc r=15 / 只放宽 dcc r=14），踩红线。
//
// 修法（**单一真源、非窄门控、red-line 安全**）：parser `parse_param_list` 改为**尝试解析**默认
// 表达式，仅当它是「安全叶子」（字面量 / 不引用本函数形参的 Ident）才随 `TemplateArgs::fn_param_defaults`
// 携带到 `TemplateDecl`；`deduce_args` 只在「被省略的**每个**尾部形参都是已解析默认」时放宽元数闸门，
// 且 native `fn_call_site` 在单态化改写的同时把这些缺省实参**补齐**到调用点。默认不可解析 / 无默认 /
// 非本路径注册的模板一律维持硬拒（保守假阴性，绝不静默错值）。非模板形参默认的应用是**另一条正交缺陷**
// （本夹具不触及，另行成站）。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（守零静默错值红线）：模板 `widen` 体内按 `sgn` 选出
// **不同**结果（SIGNED→×2 / 否则 +100），使「缺省实参是否被补齐、补的是否为 SIGNED」可被逐值观测：
//   ① `widen<long>(5)`  —— 显式模板实参 + 少给带默认尾形参（走默认 SIGNED → 10）；
//   ② `widen<long>(5, SIGNED)` —— 显式给满、显式同值（10）；
//   ③ `widen<long>(5, UNSIGNED)` —— 显式给满、走非默认支（105）；
//   ④ `widen(20)` —— **隐式**推导 T=int + 少给带默认尾形参（走默认 SIGNED → 40）。
// 任一缺省未被正确补齐，①④ 会落进 +100 支（105/120），与 g++ 分叉、夹具翻红。
#include <cstdio>

enum signop { SIGNED, UNSIGNED };

// D111 触发形状：函数模板 + 声明符尾部形参带默认 `sgn = SIGNED`，体内依赖 sgn 出不同值。
template<typename T>
T widen(const T& x, signop sgn = SIGNED) {
    if (sgn == SIGNED) return x * 2;
    return x + 100;
}

int main() {
    long a = widen<long>(5);            // 10  (少给 -> 默认 SIGNED -> *2)
    long b = widen<long>(5, SIGNED);   // 10  (显式同值)
    long c = widen<long>(5, UNSIGNED); // 105 (显式非默认支)
    int  d = widen(20);                // 40  (隐式推导 T=int + 少给 -> 默认 SIGNED)
    long e;
    {
        int SIGNED = 1; // 调用点同名局部: 若默认以裸 Ident 携带会被解析成 1 -> 走 +100 支 (e=130)。
        e = widen(15);  // D111(B-2) 正确须走**声明作用域**默认 SIGNED(=0) -> *2 = 30 (免疫遮蔽)。
    }
    printf("a=%ld b=%ld c=%ld d=%d e=%ld\n", a, b, c, d, e);
    return (a == 10 && b == 10 && c == 105 && d == 40 && e == 30) ? 0 : 1;
}
