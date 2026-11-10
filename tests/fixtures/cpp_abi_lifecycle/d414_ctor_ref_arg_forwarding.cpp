// D414: 构造函数的**引用形参**在四圈交付点上必须是同一真源（按地址交付）。
//
// 「引用形参的实参要按 ABI 传地址」这条规则最早只在 `lower_construct`（`S s(a)`）与
// `lower_new`（`new S(a)`）两圈各抄了一份（D84 → D116 R7），而 mem-initializer 的两圈
// —— `lower_ctor_init_member`（`: s(x)`）与 `lower_ctor_init_base`（`: S(x)`，含委托构造）
// —— 写的是无条件的 `for arg in args { lower_expr(arg) }`。于是**转发构造**这一整个形状
// 全塌：`struct G { S s; G(const int& x) : s(x) {} };` 里 `S_ctor_complete` 收到 `rsi = 5`
// （值而不是地址），函数体内按地址解引用 → rc=139，而编译与链接都报成功（§0.3：门禁
// 最难发现的一类）。本站把这条规则收进 `lower_ctor_args` 一个函数，四圈共用。
//
// 每一格都同时压三件事：引用形参是不是被按地址交付（错则当场段错误）、被绑对象是不是
// **同一个**对象（写成拷贝则 `D2`/`E` 的写回看不到）、右值实参是不是物化成临时量后再
// 传址（`G`/`L`）。判据双向：值与 g++ 逐行相同。
#include <cstdio>

struct S { int v; S(const int& x) : v(x) {} };

// A格: mem-initializer 转发引用形参到**成员**构造（本站最小复现）
struct G { S s; G(const int& x) : s(x) {} };
// B格: mem-initializer 转发到**直基类**构造
struct H : S { H(const int& x) : S(x) {} };
// C格: **委托构造**转发（委托走 complete 变体）
struct D { S s; D(const int& x) : s(x) {} D(const int& x, int) : D(x) {} };
// D格: 混合形参 —— 只有中间那枚是引用，两侧按值（防修法过宽）
struct M { int a; int& r; int b; M(int p, int& q, int s) : a(p), r(q), b(s) {} };
// E格: 非 const 引用形参
struct R { int& r; R(int& x) : r(x) {} };
// F格: 类引用形参绑到成员（拷贝构造自己就是引用形参）
struct P { int a; P(int x) : a(x) {} P(const P& o) : a(o.a + 1) {} };
struct Q { P p; Q(const P& o) : p(o) {} };
// G格: 右值实参绑 const 引用形参（必须物化临时量再传址）
struct V { int v; V(const int& x) : v(x) {} };
// J格: 两层转发（类必须定义在文件作用域：块内类定义是 D308 族另一站）
struct GG { G x; GG(const int& y) : x(y) {} };

int main() {
    int a = 5, b = 9, c = 20;
    G g(a);        printf("A %d\n", g.s.v);
    H h(b);        printf("B %d\n", h.v);
    D d(c, 1);     printf("C %d\n", d.s.v);
    M m(1, b, 3);  printf("D %d %d %d\n", m.a, m.r, m.b);
    m.r = 77;      printf("D2 %d %d\n", b, m.r);
    R r(a);        r.r = 91; printf("E %d %d\n", a, r.r);
    P base(7);     Q q(base);  printf("F %d\n", q.p.a);
    V v(123);      printf("G %d\n", v.v);
    // new 轴（`lower_new` 那一圈）
    G* pg = new G(a);   printf("H %d\n", pg->s.v);
    H* ph = new H(b);   printf("I %d\n", ph->v);
    delete pg; delete ph;
    // 两层转发（mem-initializer 圈递归）
    GG gg(c);           printf("J %d\n", gg.x.s.v);
    // 直接构造（`lower_construct` 那一圈）
    printf("K %d\n", S(a).v);
    return 0;
}
