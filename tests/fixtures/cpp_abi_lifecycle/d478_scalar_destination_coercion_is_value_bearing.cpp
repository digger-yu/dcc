// D478 夹具（g++ 逐值）—— `D471` 那条轴的**镜像**：源与目的之间存在可行的隐式标准转换吗。
// 本站立的判据是**拒**（`int v = "s";` 一类，读数在下面「本站不放」那段里），所以这枚夹具
// 反过来钉两件事：
//   ① 「该收的形一条没被挡」—— `bool` 目的、显式转型、数组退化、算术互转、空指针常量；
//   ② 「该建的构造真的建了」—— **类源交进标量/指针目的**在不经 `coerce_to` 的那几圈
//      （构造实参 / mem-init / 三元）从前**原样交出源对象**，后端按目的宽度读对象的
//      头几字节。`Cv` 的头几字节是 `pad = -1` 而不是 `v = 7` ⇒ 那三格在修前必交 -1，
//      修后交 `operator int ()` 的 7 —— 这一枚 pad 就是本站值面上的牙。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 7            实参圈（`take_i (k)`）—— 修前就绿：那一圈走 `coerce_to`，反证
//   B 7            构造实参圈（`B b (k)`，`B (int)`）—— 本站新建
//   C 7            mem-init 圈（`RC () : c (), v (c) {}`）—— 本站新建
//   D 7            三元圈（`gz () ? 0 : k`，目的类型是 `int`）—— 本站新建
//   E 7            返回圈（`int g_ret () { Cv k; return k; }`）—— 修前就绿，反证
//   F 1            构造实参圈的**指针**目的（`P p (tk)`，`P (long *)` 接 `operator long *`）
//                  —— 同一尾的另一挡，修前按目的宽度读出 `tk` 的头几字节
//   G 1            赋值的右边是类（`av = k`）—— 那一格从前由 D351 的「类操作数」支接住，反证
//   H 1            `bool` 目的（[conv.bool] 那一档真实存在，本站判据**不许**碰它）
//   I 1            显式转型（`(long) lp` 是 `reinterpret_cast` 语境，与隐式圈无关）
//   J 1            三元一支是**空指针常量**（`gz () ? 0 : ip`）—— 本站按 [expr.cond]/2 把
//                  公共类型算成 `int *` 而不是 `then` 的 `int`，否则镜像判据会把合法形假拒
//   K 1            数组退化（`take_p` 那形换成指针算术，隐式圈内合法）
//   L 5            int → int（算术互转一条没动）
//   M 4            无枚举量 → int（[conv.prom] 合法）
//   N 0            `bool` → int
//   O 1            double → int
//   P 14           聚合与数组的**元素位**由 lower_ir 的 `emit_agg_place` 逐叶子写 —— 本站
//                  没把那一圈的写改道，所以它是「判据接线没动数据写端」的反证
//   R 4            **两枚指针相减**的结果类型（[ptr.sub]/1 的 `ptrdiff_t`）—— 本站语料审计
//                  照出并同站修掉的一格：修前 `size_t n = p - q;` 的结果按左操作数记成
//                  `char *`，于是它交进 `unsigned long` 目的时撞上新补的镜像判据（语料
//                  `gcc/gensupport.cc` 的 `size_t n = next_code - code;` 成为两枚 TU 的新首错）。
//                  两侧宽度都是 8 字节 ⇒ 值面本来看不出来，这是**类型记账**的缺口。
//   Q 3            命名作用域的**常量数据段**初值（`int gd_ = 3;`）—— 同上反证：
//                  `native::cpp_static_initializer` 那一条折叠路完全不问本判据
//
// 本站**不放**进夹具的形（写进夹具就编不过，逐形读数在 `cpp_lang.rs` 的双向件里）：
// `int v = "s";`、`long v = "s";`、`Color c = p;`、`wchar_t w = p;`、`unsigned long v = p;`、
// `int v = a;`（数组源）、`int x = this;`、`take_i ("s");`、`return "s";`、`B b (p);`、
// `B b (t);`（`t` 是没有转型函数的类）、`R () : v (t) {}`、`v = p;`、`p = 5;`、`v += p;`、
// `const int &r = p;`、`new B (p)`、三元两支里的指针 / 无转型函数的类源 —— g++ 全拒、修前
// dcc 全收且交出地址数量级的静默错值。

#include <cstdio>

int gd_ = 3;

struct Cv {
    long pad;
    int v;
    Cv () : pad (-1), v (7) {}
    operator int () const { return v; }
};

struct ToP {
    long pad;
    long *q;
    ToP () : pad (-1), q ((long *) &gd_) {}
    operator long * () const { return q; }
};

struct B { int v; B (int x) : v (x) {} };
struct P { long *p; P (long *x) : p (x) {} };
struct RC { Cv c; int v; RC () : c (), v (c) {} };

void take_i (int x) { printf ("%d\n", x); }
int gz () { return 0; }
int g_ret () { Cv k; return k; }
enum Color { kRed = 4 };

int main () {
    Cv k;
    printf ("A ");
    take_i (k);
    B b (k);
    printf ("B %d\n", b.v);
    RC r;
    printf ("C %d\n", r.v);
    int t = (gz () ? 0 : k);
    printf ("D %d\n", t);
    printf ("E %d\n", g_ret ());
    ToP tk;
    P pp (tk);
    printf ("F %d\n", pp.p == tk.q);
    int av = 0;
    av = k;
    printf ("G %d\n", av);
    long *lp = (long *) &gd_;
    printf ("H %d\n", (int) (bool) lp);
    printf ("I %d\n", (long) lp != 0);
    int *ip = 0;
    void *qv = (gz () ? 0 : ip);
    printf ("J %d\n", qv == 0);
    char s[3] = "ab";
    printf ("K %d\n", *(&s[0] + 1) == 'b');
    int vi = 5;
    int vj = vi;
    printf ("L %d\n", vj);
    Color ce = kRed;
    int le = ce;
    printf ("M %d\n", le);
    int mb = false;
    printf ("N %d\n", mb);
    double de = 1.5;
    int ve = de;
    printf ("O %d\n", ve);
    struct AG { int a; int b; } ag = {5, 6};
    int arr[2] = {1, 2};
    printf ("P %d\n", ag.a + ag.b + arr[0] + arr[1]);
    printf ("Q %d\n", gd_);
    const char *hs = "abcdef";
    const char *hp = hs + 4;
    printf ("R %lu\n", (unsigned long) (hp - hs));
    return 0;
}
