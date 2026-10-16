// D116 交叉夹具（g++ 逐值）—— **结果类型是引用的表达式, 拿到的是被引用对象的地址**。
//
// 为什么单独一枚: 本站给值语境补「聚合引用 → 整体载入」那次间接时, 只修了**值语境**
// 那一侧, 而同一个真相还有三个**地址语境**的入口 (实测逐一坐实, 全部是本站引入的回归):
//   • `lower_cast` 无条件 `lower_value` 内层 —— `const_cast<S &>(cref).y` 把对象本体当
//     arrow 基址用, 当场 SIGSEGV (rc=139, `.work_tmp/d116/z6 z7`; objdump 铁证是比正确
//     形状多出的一条 `mov (%rax),%rax`);
//   • `lower_conditional` 两个分支走 `lower_value` —— `(c ? r1 : r2).x = 9` 与返回引用的
//     函数里 `return c ? a : b;` 同样段错误 (`.work_tmp/d116/p1 p2`);
//   • `HirExprKind::Comma` 的结果侧走 `lower_value` —— `(0, r).x = 9` 段错误 (`p4`)。
// 修法不写四份判据: 引用初始化、cast 到引用、条件/逗号的结果分支、聚合初始化的叶子
// 元素全部收敛到 `lower_operand_for_target`, 由纯函数 `ref_init_form` 按**期望类型**
// 决定「绑地址」还是「取值」。本夹具就是这条真源的逐值牙。
//
// 观察值 (g++ 15 实测, 与本文件输出逐字节一致):
//   1 20        const_cast<S &>(cref).b —— 读经别名转发
//   2 30        const_cast<S &>(cref).a = 30 —— 写穿透原对象 (少了地址就写不到)
//   3 7         static_cast<const S &>(obj).a —— 目标是引用、内层是**对象** → 取对象地址
//   4 91 92     条件式作 glvalue, 两个分支都按地址写
//   5 81 82     返回引用的函数里 `return c ? x : y;`
//   6 71        逗号式作 glvalue
//   7 30 61 5   引用数据成员的聚合初始化 = 绑定 (w.r.b = 61 改到 s.b)
//   8 30        cast 到引用再作引用形参的实参
//   9 31        **对照**: 目标不是引用的 cast 仍走值语境 (`const_cast<int>` 是非法程序,
//               int 既非指针也非引用, 故用 static_cast<long>)
//   10 81       **对照**: 条件式的结果出现在值位置 (赋给 int) —— 补一次载入才对
//
//   11 2010     标量引用的**条件式**作按值实参
//   12 20       标量引用的条件式作拷贝初始化 (`int qv = c ? sr1 : sr2;`)
//   13 2010     **到引用的 cast** 作按值实参 (真 libstdc++ 的 `std::move` 就是这个形状)
//   14 506      聚合引用的条件式 (真分支) 作按值实参
//   15 708      聚合引用的条件式 (假分支) 作按值实参
//   16 506      聚合引用的**逗号式**结果作按值实参
//   17 5        上那条逗号式的左侧确实求了一次值
//   18 506      `const_cast<S&>` 的结果作按值实参
//   19 506      **引用数据成员** (`w2.r`) 作按值实参
//   20 55 7     引用数据成员的 plain 赋值写穿 `m1`, 而 `xx.t` 逐字节不动
//   21 58      `xx.r += 3` 写穿所指对象 (复合赋值)
//   22 60       `xx.r++` 与 `++xx.r` 写穿所指对象 (自增)
//   23 1 8      `yy.r--` 写穿 `m2`, `yy.t` 不动
//   24 1 2 30 4 `B& br = gd;` 绑的是 **B 子对象基址**, 写只落在 `gd.z`
//   25 30 30    同一偏移在按值实参 (经 `BaseCast`) 与显式 cast 两条路上同解
//   26 31       逗号式的结果作**赋值左侧**仍走同一地址
//   27 500 2    **引用数据成员的 mem-initializer** (`SV() : r (gs)`) = 绑定, 读回所指
//   28 600      同一形的**标量**所指 (`IV() : r (gi)`) —— R6 不区分所指形状
//   29 501 9    带**类引用形参**的构造调用点 (`CV cv (gs);` 绑 `CV(S& x) : r (x)`) = R7
//   30 555      经那个引用成员写穿全局 `gs.a`
//   31 4 4      **拷贝构造**被调用 (`PV(const PV&) : a (o.a + 1)`), 证类左值实参传的是地址
//   32 555      `new CV (gs)` —— `new` 路径上的同一判据 (与 `lower_construct` 同真源)
//
// 观察值 11..32 是 **f9 复审返工 (R1/R2/R3 + R6/R7) 的牙**, 与上面 1..10 是两类形状:
//   • 11..19 (复审 B1/B2): 引用型节点落在**纯值位置**。本站把条件式的两个分支、逗号式
//     的结果侧、cast 到引用的操作数接到「绑定 = 地址」之后, 这几个节点的 `lower_expr`
//     产出**从值变成地址**; 上面 1..10 全部把它们放在地址语境 (成员访问基址 / 赋值左侧),
//     一个都没放过值语境, 于是 `take (c ? r1 : r2)` 把栈地址位当值发出去 (实测
//     `.work_tmp/d116/review_verify/p32` g++ 1010 / dcc 1234215928)。真 libstdc++ 的
//     `std::move` 是 `static_cast<_Tp&&>(__x)` 形状而非dcc 替身头的 `Local` 形状,
//     这条盲区换真头文件就会原样复现 (p3/p13)。
//   • 20..23 (复审 M1): **引用数据成员**的写臂 —— `MemberStore` 写的是存放地址的那个槽,
//     而 [dcl.ref]/5 要求写穿所指对象; plain / `+=` / `++` 三形原本静默丢失 (p30/p35/p36)。
//   • 24..26 (复审 M2): 引用绑**派生类对象**时的基类偏移 —— `BindObjectAddr` 那条支原本
//     不算偏移, 而按值实参那条路经 sema 插入的 `BaseCast` 会算, 于是多继承下
//     `B& br = d; br.z = 30;` 写到 `d.x` (p23)。条件: 引用在**值语境**与**地址语境**都要
//     与 g++ 逐值一致。这里的 MI 对象必须是**文件作用域**: 局部 (自动存储) 的**含基类**
//     类的 brace 初值是 §0.3 **D23** 登记的**刻意不接**形 (`b9` 派生类聚合初始化, 实测
//     仍 rc=139, 与本站判据无任何关系 —— 本形里一个引用都没有), 绝不拿别的站的缺陷
//     当本站的牙。
//   • 27..32 (f9 返工 R6/R7): 同一真相在**构造管线**上的两个漏掉的消费点 —— mem-init
//     的下派 (`lower_ctor_init_member`) 与构造调用点的实参 (`lower_construct` / `new`)。
//     两者都是本站「值语境 vs 地址语境」的单一真源该管而未管的地方, 实测均为 rc=139
//     (崩溃而不是错值), 因为引用槽里的整数被下游当地址解引用。
//
// 刻意**不**放进本夹具的形状 (各自是先于本站的独立根因, 见 §0.3, 绝不把别人的缺陷
// 当本站的牙):
//   • `int &pick (bool c) { return c ? gx : gy; }` —— sema 把这个条件式的结果类型记成
//     `int` 而非 `int&`, 于是**返回引用**一侧的 `lower_object_lvalue_addr` 认不出它,
//     干净拒绝 `address of non-addressable object` (实测 `.work_tmp/d116/p3`)。是 glvalue
//     性质在类型层就丢了, 与「补几次间接」无关;
//   • 函数局部 `static S& sr = g;` —— 静态存储引用的物化是既有缺口 (§0.3 D96 家族),
//     本站前后同样错值 (实测 `.work_tmp/d116/p6`), 撤销本站那次载入也照样错;
//   • 聚合**整体赋值** / >8 字节聚合的按值搬运 / 括号形式拷贝初始化 → §0.3 D125/D126/D124;
//   • `int (&r)[3] = arr;` 数组引用变量声明 → 未实现的声明形态, 干净拒绝 (§0.3 D127)。
//   • 同名同元的 `S(int)` 与 `S(const S&)` 重载选法 → 实测 `CopyProbe cb (ca);` 被选成
//     `CopyProbe(int)` (`ctor_complete_i`) 而非拷贝构造, g++ `107` / dcc `7` 的**静默错值**
//     (实测 `.work_tmp/d116/r6b/w7.cpp`), 是重载决议的独立根因, 与引用绑定无关;
//     本夹具 31 号观察因此故意用**元数可区分**的 `PV (int, int)` / `PV (const PV&)`。
#include <cstdio>
using std::printf;
struct S { int a; int b; };
struct W { S& r; int t; };
struct X { int& r; int t; };
struct A { int x; int y; };
struct B { int z; };
struct D : A, B { int w; };
S g1 = {1, 2};
S g2 = {3, 4};
S gs = {500, 501};
int gi = 600;
D gd = {1, 2, 3, 4};
// R6/R7 的牙所需: 引用成员的 mem-initializer 与带引用形参的构造调用点。
struct SV { S& r; int k; SV () : r (gs), k (2) {} };
struct IV { int& r; int k; IV () : r (gi), k (5) {} };
struct CV { S& r; int k; CV (S& x) : r (x), k (9) {} };
struct PV { int a; int b; PV (int x, int y) : a (x), b (y) {} PV (const PV& o) : a (o.a + 1), b (o.b) {} };

int side = 0;
int bump () { side = 5; return 0; }
int take_i (int v) { return v + 2000; }
int f_by_val (S v) { return v.a * 100 + v.b; }
int read_z (const B& b) { return b.z; }

S& pick (bool c, S& x, S& y) { return c ? x : y; }
int read_a (const S& s) { return s.a; }

int main () {
  S s = {10, 20};
  const S &cref = s;
  printf ("1 %d\n", const_cast<S&> (cref).b);
  const_cast<S&> (cref).a = 30;
  printf ("2 %d\n", s.a);
  S obj = {7, 8};
  printf ("3 %d\n", static_cast<const S&> (obj).a);
  S &r1 = g1, &r2 = g2;
  (true ? r1 : r2).a = 91;
  (false ? r1 : r2).a = 92;
  printf ("4 %d %d\n", g1.a, g2.a);
  pick (true, g1, g2).b = 81;
  pick (false, g1, g2).b = 82;
  printf ("5 %d %d\n", g1.b, g2.b);
  (0, r1).a = 71;
  printf ("6 %d\n", g1.a);
  W w = {s, 5};
  w.r.b = 61;
  printf ("7 %d %d %d\n", s.a, s.b, w.t);
  printf ("8 %d\n", read_a (const_cast<S&> (cref)));
  printf ("9 %ld\n", static_cast<long> (cref.a) + 1);
  int v = (true ? r1 : r2).b;
  printf ("10 %d\n", v);

  // 11..19: 引用型节点在**纯值位置** (条件 / 逗号 / 到引用的 cast / 引用数据成员)。
  {
    int sx = 10, sy = 20;
    int& sr1 = sx;
    int& sr2 = sy;
    printf ("11 %d\n", take_i (true ? sr1 : sr2));
    int qv = (false ? sr1 : sr2);
    printf ("12 %d\n", qv);
    printf ("13 %d\n", take_i (static_cast<int&> (sx)));
    S sa = {5, 6}, sb = {7, 8};
    S& ar1 = sa;
    S& ar2 = sb;
    const S& car = sa;
    W w2 = {sa, 5};
    printf ("14 %d\n", f_by_val (true ? ar1 : ar2));
    printf ("15 %d\n", f_by_val (false ? ar1 : ar2));
    printf ("16 %d\n", f_by_val ((bump (), ar1)));
    printf ("17 %d\n", side);
    printf ("18 %d\n", f_by_val (const_cast<S&> (car)));
    printf ("19 %d\n", f_by_val (w2.r));
  }

  // 20..23: **引用数据成员**的写臂 (plain / 复合 / 后置自增 / 前置自增) 写穿所指对象。
  {
    int m1 = 1, m2 = 2;
    X xx = {m1, 7};
    xx.r = 55;
    printf ("20 %d %d\n", m1, xx.t);
    xx.r += 3;
    printf ("21 %d\n", m1);
    xx.r++;
    ++xx.r;
    printf ("22 %d\n", m1);
    X yy = {m2, 8};
    yy.r--;
    printf ("23 %d %d\n", m2, yy.t);
  }

  // 24..26: 引用绑**派生类对象** = 非引用源 → 绑那个子对象基址 (基类偏移)。
  {
    B& br = gd;
    br.z = 30;
    printf ("24 %d %d %d %d\n", gd.x, gd.y, gd.z, gd.w);
    printf ("25 %d %d\n", read_z (gd), read_z (static_cast<B&> (gd)));
    (0, br).z = 31;
    printf ("26 %d\n", gd.z);
  }

  // 27..32: **构造调用点**上的引用绑定 —— 同一真源被漏掉的两处消费点 (f9 返工 R6/R7)。
  //   • R6 (`lower_ctor_init_member`): 引用数据成员的 mem-initializer 把**所指的值**
  //     写进了存地址的那个槽 (`movslq (%rax),%rax; mov %rax,(%rcx)` 而非 `lea`),
  //     读回时把整数当指针 → rc=139 (实测 `.work_tmp/d116/reg/r1_vonly`、`r2_scalar_meminit`);
  //   • R7 (`lower_construct` / `new` 的 ctor 实参): D84 的门控只放行**标量**所指,
  //     类引用形参落回 `lower_expr` → 调用方发 `mov` 而非 `lea`, 被调 ctor 把对象头
  //     8 字节当地址解引用 → rc=139 (实测 `.work_tmp/d116/r6b/{x1,w4}`)。
  {
    SV sv;                       // SV() : r(gs) —— 非引用源 (具名全局) 的绑定
    printf ("27 %d %d\n", sv.r.a, sv.k);
    IV iv;                       // IV() : r(gi) —— 标量所指的同一形
    printf ("28 %d\n", iv.r);
    CV cv (gs);                  // CV(S& x) : r(x) —— 类引用形参的调用点
    printf ("29 %d %d\n", cv.r.b, cv.k);
    cv.r.a = 555;
    printf ("30 %d\n", gs.a);
    PV p1 (3, 4);
    PV p2 (p1);                  // PV(const PV&) 被选中而非 PV(int,int)
    printf ("31 %d %d\n", p2.a, p2.b);
    CV* np = new CV (gs);        // `new` 路径上的同一判据
    printf ("32 %d\n", np->r.a);
    delete np;
  }
  return 0;
}
