// D413 第③片：构造请求还缺**三圈** —— 带括号的直接初始化、`new`、`return`；而那条问句
// 原先只会问**一枚**实参。
//
// 判据此前只看整枚初始化式**自己的类型**，于是同一件事的几种写法里只有一部分问得到
// （修前实测，全部与 g++ 逐值对照）：
//   * `S s = 4;` / `S s = {x};` → 问得到（`ctorapply host=S args=[Int]` + `ctorinst S::ctor`）；
//   * `S s(4);` / `S s(x);` / `S s{x};` / `S s = S(4);` → **连请求都不发**，停在
//     `no matching function for call to 'S::S(int)' in initialization`；
//   * `new S(x)` → 同上，措辞是 `while initializing new-expression`；
//   * `S g(){ return 4; }` → `conversion from 'int' to non-scalar type 'S' in return`；
//   * `S g(int x){ return S(x); }` → 最坏的一枚：**rc=0 交 `0`**（g++ `12`）。声明的初始化式
//     是 `Call(Ident("S"), [x])`，整枚的类型是 `S` ⇒ 被「实参是类 ⇒ 拷贝轴」那条排除放过。
// 而 `S s(a, b)` 这类**两枚实参**的构造此前根本物化不出来：需求清单每一位只有一个类型，
// mem-initializer 那一圈还写着「实参不是一枚就跳过」。
//
// **每一格的实参类型都独一无二**（long / int / unsigned / short / float，二元格各占一种组合）。
// 这不是花样，是为了让每一格真的承重：同一份 TU 里，只要前面某一格已经把 `S::ctor<T>` 物化
// 出来，后面同类型那一格就**白捡**到它 —— 本站的变异电池第一版就被这一点照出「夹具全绿而
// 最小式红」：K1（退掉 return 那一圈）跑 `--filter=d413_` 仍然 `pass=4 fail=0`，因为 return
// 那格的实参 `long` 早被 A 格请求过了。把实参类型逐格错开之后，退掉任何一圈都会让**那一格**
// 自己找不到候选（重测读数写在进度文档的站点里）。
//
// 判据是**值**：默认构造写 0，一元成员模板构造写 `x + 3`，二元写 `a + 2b` ⇒「选中哪一条、
// 几枚实参进了哪一枚」在读数上分得开；默认那一支写 0，所以「静默退成默认构造」当场露形
// （这正是修前 `return S(x);` 交出 0 的样子）。
//
// 本站**不收**的一形写在 `D439`：这一族的类**不带**用户拷贝构造。带上之后 `S a(4);` 会读成
// 「临时量 + 一次拷贝」交出 `107`（g++ `7`），`S o(a);` 跟着读 `207`（g++ `107`）—— 而实测
// 同一形在**完全没有构造模板**的类上（只有 `S(const S&)` 与 `S(const long&)`）也是
// `107 207` ⇒ 与本站那三圈无关，是 `D434` 那一族的既有缺口。
#include <cstdio>

struct S {
    long v;
    S() : v(0) {}
    template<typename T> S(const T& x) : v((long)x + 3) {}
};

struct S2 {
    long v;
    S2() : v(0) {}
    template<typename A, typename B> S2(const A& a, const B& b) : v((long)a + 2 * (long)b) {}
};

// 反向件一：聚合的多子句列表不是构造实参表 ([dcl.init.aggr]/1，聚合那条轴归 `D377` 一家)。
// `Ag` 没有构造模板 ⇒ 这一圈查空即过，读数照常。
struct Ag { long a; long b; };

// 反向件二：callee 是**普通函数**而不是类型 —— 那条返回值仍是拷贝轴，构造圈不得认领。
struct P { long v; P() : v(0) {} P(const long& x) : v(x * 3) {} };
P make_p() { P p; p.v = 7; return p; }

// 三枚 return 格，各自一种实参类型（互不顶包）。
S ret_scalar(long x) { return x; }                 // G 格
S ret_cast(unsigned u) { return S(u); }            // H 格（修前 rc=0 交 0）
S2 ret_two(float a, double b) { return S2(a, b); } // K 格：两枚实参

// L 格：mem-initializer 的**两枚**实参 —— 那条圈原先写着「不是一枚就跳过」。
struct D2 : S2 {
    D2(short x) : S2(x, 5) {}
};

// O 格：identity 判据「不能松」的反向件 —— 本站新那一臂的 `**to == *a` 是 identity 的
// **本体**，不是「只要引用是 const-lref 就 Exact」。`Xo` 的两枚非模板构造按 `<float>`
// 先、`<long>` 后声明；一枚 `long` **右值**实参在 g++ 里走 `<long>` (identity)，若把
// identity 判据拉松成「const-lref 一律 Exact」，严格匹配那一步会先命中 `<float>` ⇒
// 读数从 `12` 掉到 `104`。这一格把「新臂只在所指类型相同那一支开火」钉在夹具上，
// 光有单元测的 rank 直测不够 —— 变异 m3 (identity 恒真) 只有此格红。
struct Xo {
    long v;
    Xo() : v(0) {}
    Xo(const float& y) : v((long)y + 100) {}
    Xo(const long& x) : v(x * 3) {}
};

int main() {
    int i = 9;
    unsigned u = 10u;
    short sh = 11;
    float fl = 3.0f;
    S a(4L);              // A 格：直接初始化，long
    printf("A %ld\n", a.v);
    S b(i);               // B 格：直接初始化，int
    printf("B %ld\n", b.v);
    S c{u};               // C 格：直接列表初始化，unsigned
    printf("C %ld\n", c.v);
    S d = S(fl);          // D 格：拷贝初始化，源是函数式转换，float
    printf("D %ld\n", d.v);
    S* e = new S(sh);     // E 格：new-expression，short
    printf("E %ld\n", e->v);
    S f = 21L;            // F 格：拷贝初始化（修前就好，作对照）
    printf("F %ld\n", f.v);
    printf("G %ld\n", ret_scalar(4L).v);
    printf("H %ld\n", ret_cast(9u).v);
    S2 g(4, 5);           // I 格：两枚实参的直接初始化 (int, int)
    printf("I %ld\n", g.v);
    S2 h{6L, 7u};         // J 格：两枚子句的直接列表初始化 (long, unsigned)
    printf("J %ld\n", h.v);
    printf("K %ld\n", ret_two(2.0f, 4.0).v);
    D2 l(3);              // L 格：mem-init 两枚实参 (short, int)
    printf("L %ld\n", l.v);
    Ag m = {1, 2};        // M 格：反向件一
    printf("M %ld %ld\n", m.a, m.b);
    P n = make_p();       // N 格：反向件二
    printf("N %ld\n", n.v);
    Xo o(4L);             // O 格：identity 判据不能松 —— long 右值必须走 `<long>` 那一支
    printf("O %ld\n", o.v);
    delete e;
    return 0;
}
