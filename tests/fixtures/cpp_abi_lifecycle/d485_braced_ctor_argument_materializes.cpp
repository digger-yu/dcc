// D485 夹具（g++ 逐值）—— `D483` 落的是**调用**实参圈，构造实参那一圈（`plan_ctor_args` →
// `coerce_ctor_args`）从前收的是建好的 HIR，同一份花括号判据**没被问** ⇒ 一枚光的花括号写在
// 构造实参位上不造对象（实测四形 rc=0 交栈垃圾）。本站补的是 **plumbing**：把写出来的 AST
// 交进那一圈，判据仍是 `D481` 立的 `brace_temporary` **那一份**（形状件把圈数钉成 3）。
//
// `plan_ctor_args` 有 **16 个来路**，本站逐个判定手里有没有 AST：有 AST 的交自己那一份
// （`build_class_temporary`、声明圈、`new` / placement new、mem-init 的**委托 / 直基 / 虚基 /
// 成员**四格、全局静态初始化、引用目标临时量、就地构造 `construct_place_from_clauses`），
// 没有的交**空表**（合成实参 `vec![raw]` / `vec![id]` 与「无初始化式」那几支）。正因为动的
// 是 mem-init 那几格与全局静态初始化，下面 `F`/`G`/`H` 三格是本站的**反证**：那些圈从前就把
// 正常实参交得到位，本站一条都不许换红。
//
// 本站**试过又撤回**的一处（按实测记在这里，免得下一站再试一遍）：`construct_place_from_clauses`
// 那道可行性门（`require_viable_ctor`，`D424` 立的）读的是**造之前**的 HIR 类型，看上去应当改到
// 造之后 —— 本站一度把它改过去，随后 M3 实测：撤掉这一改，本枚夹具十格与两张探针**逐值不变**
// ⇒ 它今天**无牙** ⇒ 撤回，不带没有读数支撑的改动。同一问在构造环里的「先造后读」次序也无牙
// （M4：把类型读取挪到物化之前，构造圈 6/7、调用圈 10/12、三枚夹具全绿），那一处只由形状件的
// **相对次序**断言钉着，读数面上不主张任何效果。
//
// 每形都用**只有一枚候选**的目标类（`G` 只有 `G (F)`；`Q` 的两枚元数不同）：上一版给目标类
// 同时写了 `H ()` 与 `H (F)`，g++ 对 `H h ({})` 直接报 `call of overloaded
// 'H(<brace-enclosed initializer list>)' is ambiguous`（三枚候选）—— 那一形量不出本站，
// 只会把「歧义」误读成「花括号没造对象」。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 222 333      声明圈的构造实参 `G g1 ({})` —— 本条主形
//   B 222 333      同一问写成 `G g2{{}}`（省略展开后把 `{}` 交进构造）
//   C 222 333      `new G ({})`
//   D 222 333      临时量 `G ({})` 直接用（走 `build_class_temporary` 那一格）
//   E 222 333 5    **委托** mem-init 的第一枚实参是花括号（`Q () : Q ({}, 4) {}`）—— 动的是
//                  `plan_ctor_args` 的委托那一格，也是 `D480` 那一族的书写近邻；`which` 先由
//                  被委托那枚写 4、再由委托者体改成 5 ⇒ 「选中哪一枚」与「有没有真的跑」分得开
//   F 222 333      **成员** mem-init 的正常构造实参（`K k (F ())`，非花括号）—— 反证
//   G 5            **直基** mem-init 正常实参 —— 反证
//   H 1 2 3 4      **数组元素就地构造** `P arr[2] = {{1, 2}, {3, 4}}` —— 反证：可行性那一问
//                  （本站没动它的读类型时机，见上面那条「试过又撤回」）标量子句那一支一条没动
//   I 222 333      **块作用域 static** 带花括号构造实参（`static G gh ({})`，走静态存储那一格，
//                  guard 之下只造一次）
//   J 222 333      第二次拿回同一枚静态对象 —— 与 `I` 逐字相同才钉住「构造发生在 guard 之内、
//                  且只发生一次」（`D402` 那一族的口径）
//
// 本站**不放** `new G {{}}`：那一形仍**假拒**（g++ 交 `222 333`，dcc 报 `no matching function
// for call to 'G::G()' while initializing new-expression`）—— 根在 new 那一圈多吃了一层括号，
// 与「造不造对象」不是同一条判据，另立台账 `D486`。也不放「目标类同时有零元与一元构造」那几形
// （g++ 报**歧义**而 dcc 按注册顺序选一枚 —— 那是 `D482` 那一族的延长线，读数记在该条）。

#include <cstdio>

struct F {
    int v;
    int w;
    F () : v (222), w (333) {}
};

// A–D 与 I 的目标类：只有 `G (F)` 一枚候选，`{}` 交进去时没有第二枚可争。
struct G {
    F m;
    G (F x) : m (x) {}
    void show () const { printf ("%d %d\n", m.v, m.w); }
};

// 被委托那一枚取**两枚**形参：`{}` 与 `4` 各归各位，隐式拷贝构造因元数不对退出竞争。
struct Q {
    F m;
    int which;
    Q (F x, int k) : m (x), which (k) {}
    Q () : Q ({}, 4) { which = 5; }
};

struct K {
    F m;
    K (F x) : m (x) {}
};

struct B {
    int v;
    B (int x) : v (x) {}
};
struct Dr : B {
    Dr (int x) : B (x) {}
};

struct P {
    int a;
    int b;
    P (int x, int y) : a (x), b (y) {}
};

// I 格走**块作用域 static** 那一格（`build_stmt` 的静态存储初始化）：同一问写在命名作用域时
// dcc 的 parser 把 `G gh ({})` 读成一枚 opaque declaration 而**压根没进到这一圈**（实测
// `unsupported opaque declaration:  gh ({})`，而 `G gh{{}};` 命名作用域那一形是好的）——
// 那是声明解析那一侧的缺口，另立 `D486`，不在本件里冒充本站的读数。
G make_static () {
    static G gh ({});
    return gh;
}

int main () {
    G g1 ({});
    printf ("A ");
    g1.show ();
    G g2{{}};
    printf ("B ");
    g2.show ();
    G *p = new G ({});
    printf ("C ");
    p->show ();
    delete p;
    printf ("D ");
    G ({}).show ();
    Q q;
    printf ("E %d %d %d\n", q.m.v, q.m.w, q.which);
    K k{F ()};   // 写成 `K k (F ())` 会被Most-Vexing-Parse 读成一枚**函数声明**（实测 g++
                 // `-Wvexing-parse`），那一格就什么都量不出来。
    printf ("F %d %d\n", k.m.v, k.m.w);
    Dr d (5);
    printf ("G %d\n", d.v);
    P arr[2] = {{1, 2}, {3, 4}};
    printf ("H %d %d %d %d\n", arr[0].a, arr[0].b, arr[1].a, arr[1].b);
    printf ("I ");
    make_static ().show ();
    printf ("J ");
    make_static ().show ();   // 同一枚静态对象第二次拿回：值必须与 I 行相同（guard 只造一次）
    return 0;
}
