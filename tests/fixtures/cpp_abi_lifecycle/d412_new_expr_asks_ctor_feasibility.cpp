// D412 [expr.new]/15: new-expression 的「拿不出可用的默认构造」这一问必须问**别处已有的
// 那一份判据**（`require_ctor_entity`，`D408` 站为 mem-initializer 三圈立的那扇门），
// 而不是在降级端留一条「有实参或有构造名就调一下」的经验规则。
//
// 修前 `new` 这一圈是那条规则唯一没接上的消费点：
//   struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };
//   int f(){ OnlyInt* p = new OnlyInt(); return p->v; }   // g++ 拒 / 实测 dcc rc=0
// `plan_ctor_for_type` 在零候选时交回 `ctor: None` 而不报错，`lower_new` 那边
// 「`args` 非空或有实体才发构造」于是正好放过：分配回来的存储一个字节都没被写，程序照编照跑。
//
// 本站把**判决**接上（拒绝侧复用那一扇门，接受侧逐形核对没有把 gcc 合法的形状挡死）。
// 逐形的接受/拒绝两侧一致性由
// `tests/integration/cpp_lang.rs::cpp_new_expression_ctor_feasibility_matches_gcc_on_every_form`
// 钉；本夹具钉的是接受侧的**运行值**。
//
// 堆涂污：把同尺寸级的空闲块填满 0x5A 再全部放回，之后每一枚 `new` 都复用脏内存 ——
// 「分配回来的存储没被写」在这一族会露出垃圾而不是侥幸的 0 或 7。
//
// 本站**不**在本夹具里放这两族，因为它们要的是另一条根（各自登记，不在本站混修）：
//   * `new int()` / `new H2()`（零初始化半边）：`D418` —— 同一份涂污探针下实测
//     `int* s = new int()` ⇒ `S=88033`、`H2* c = new H2()` ⇒ `C 3 29101`，g++ 两处都是 0。
//     [dcl.init]/8 那条判据（`value_init_place`）在 new-expression 这个消费点整个没接上，
//     本站动的是「有没有构造可调」那一问，不是这一问。
//   * `new T[N]` 的逐元素构造：`D400` 已登记「数组那一形没有逐元素循环」，本站复测把它
//     从花括号形扩到**圆括号与无初始化形**（实测 `new ND[2]` ⇒ `D -1407112504 29101`、
//     `new W[3]` ⇒ `G -1407112504 29101 -1407112504`，g++ `7 7` / `3 3 3`）。判决本站已经
//     接上（`new OnlyInt[2]` 两侧同拒），执行那一半仍在那一条上。
#include <cstdio>
#include <cstdlib>
#include <cstring>

struct ND { int x = 7; };                           // 默认构造是合成的（NSDMI，D411 轴）
struct W { int v; W() : v(3) {} };                   // 用户默认构造
struct OnlyInt { int v; OnlyInt(int x) : v(x) {} };  // 只有带参构造 ⇒ `new OnlyInt()` 必拒
struct Poly { virtual int f() { return 1; } };       // 需要 vptr：默认构造必须落地
struct Pad { int v; };                               // 纯数据类：没有构造可指，本站不许抢
struct Holds { W w; Holds() : w() {} };              // 显式 mem-init 走的是 D408 那一圈

int main() {
    void* keep[48];
    for (int i = 0; i < 48; ++i) { keep[i] = malloc(48); memset(keep[i], 0x5A, 48); }
    for (int i = 0; i < 48; ++i) free(keep[i]);

    ND* a = new ND();               printf("A %d\n", a->x);              fflush(stdout);
    OnlyInt* b = new OnlyInt(3);    printf("B %d\n", b->v);              fflush(stdout);
    Poly* e = new Poly();           printf("E %d\n", e->f());            fflush(stdout);
    Pad* f = new Pad();             f->v = 6; printf("F %d\n", f->v);    fflush(stdout);
    Holds* h = new Holds();         printf("H %d\n", h->w.v);            fflush(stdout);
    int* ia = new int[4];           for (int i = 0; i < 4; ++i) ia[i] = i;
                                    printf("I %d %d\n", ia[1], ia[3]);   fflush(stdout);
    W* g = new W();                 printf("G %d\n", g->v);              fflush(stdout);
    ND nd[2];                       printf("K %d %d\n", nd[0].x, nd[1].x); fflush(stdout);

    delete a; delete b; delete e; delete f; delete h; delete[] ia; delete g;
    return 0;
}
