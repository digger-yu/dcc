// D483 夹具（g++ 逐值）—— 一枚**光的花括号**写在**实参位**上时，被初始化的是**形参**那一枚
// 对象，而 `D481` 落的那条判据从前只接到**返回圈**：实参圈收的是 `hir_args: Vec<HirExprId>`，
// `InitList` 那枚 AST 形状在传进这一圈之前就没了 ⇒ 八种调用位统统交回一枚没被写过的槽。
//
// 本站把**写出来的实参 AST** 从调用点交进这一圈，判据仍是 `D481` 那一份
// （`Sema::brace_temporary`）—— 形状件钉「实参圈内不许出现 `CppExpr::InitList` /
// `build_class_temporary`」（不自己拼第二份形状），手里没有 AST 的那两圈（运算符、ADL 回落）
// 交**空表**而不是猜。
//
// 顺手照出**另一条既存红线**（与花括号无关）：函数指针调用的被调签名写在**指针所指**那一枚
// 函数类型上，从前把指针类型原样交出去 ⇒ `if let CxxType::Function` 认不出来 ⇒ **整条实参圈
// 一圈都没走**：`fp (7)` g++ 交 `7 8`（叫 `F (int)` 转换构造）而 dcc 交 `7 0` 且 rc=0。
// 剥一层指针（与既有 `callee_return_type` 同一口径）把两形一起接上 —— `G` 格就是那一形的牙。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 222 333      自由函数按值（`take ({})`）—— 本条主形，也是 `D481` 探针剩的那一形
//   B 222 333      按 `const F &`：临时量要造出来**并且**绑到引用上（`D375` 那一圈不许被抢走）
//   C 222 333 7    花括号**不在首位**：实参下标与形参下标的对应不许错位
//   D 222 333      **成员**调用（隐式 `this` 占了 `hir_args[0]`，偏移一格）
//   E 222          **模板**实参位（`tpl_take<F> ({})`，显式实参 ⇒ 签名已知）
//   F 222 333      **函数指针**调用的花括号实参（与 `G` 合起来钉「整条圈从前没走」）
//   G 7 8          **函数指针**调用的 `int` 实参 ⇒ 必须叫 `F (int)` 转换构造（修前交 `7 0`）
//   H 7 8          带**子句**的花括号交进 `P (int, int)`（子句那一半在实参位同样要落地）
//   I 222 333      对照组：`take (F ())` 非花括号 —— 本站前后都必须同值，不许被改写
//   J 222 333 222 333 222 333
//                  对照组：三处**已经在跑**的圈（声明 `F t{};` / 拷贝初始化 `F x = {};` /
//                  mem-initializer `H () : m () {}`）—— 新接的圈不许把它们的活抢过来重做
//   K 222 333      **前置声明**的函数（决议走另一条查找路径，同一问）
//
// 本站**不放**构造实参位那四形（`H h ({})` / `H h {{}}` / `new H ({})` / `H ({})`）：那一圈
// 是 `plan_ctor_args`，十六个来路里只有一部分手里有 AST，实测四形仍交栈垃圾而 `new H {{}}`
// 还假拒 ⇒ 另立 `D485`，混进来只会把「已闭合的圈」与「未闭合的圈」写成同一格。本站也**不放**
// 判决面那几形（无默认构造/private/抽象/多余子句该拒而没拒）：见 `D484`。

#include <cstdio>

struct F {
    int v;
    int w;
    F () : v (222), w (333) {}
    F (int x) : v (x), w (x + 1) {}
};

struct P {
    int a;
    int b;
    P (int x, int y) : a (x), b (y) {}
};

void take (F x) { printf ("A %d %d\n", x.v, x.w); }
void take_ref (const F &x) { printf ("B %d %d\n", x.v, x.w); }
void take_two (F x, int k) { printf ("C %d %d %d\n", x.v, x.w, k); }
void take_p (P p) { printf ("H %d %d\n", p.a, p.b); }
// I 格用**另一枚**函数（同一形参类型、自己的标签）：若复用 `take`，它的输出会和 A 格撞成
// 同一行文案，「非花括号那一形没被改写」这条反证就读不出来了。
void take_ctrl (F x) { printf ("I %d %d\n", x.v, x.w); }

struct W {
    void mem (F x) { printf ("D %d %d\n", x.v, x.w); }
};

template <typename T> void tpl_take (T t) { printf ("E %d\n", t.v); }

void fwd_take (F x);
void fwd_take (F x) { printf ("K %d %d\n", x.v, x.w); }

// F/G 两格各用一枚自己的函数：同一枚形参类型、两个标签，才分得开「花括号那一形」与
// 「int 交进类那一形」是不是同一发修好的。
void take_fp_brace (F x) { printf ("F %d %d\n", x.v, x.w); }
void take_fp_int (F x) { printf ("G %d %d\n", x.v, x.w); }

struct H {
    F m;
    H () : m () {}
    H (F x) : m (x) {}
};

int main () {
    take ({});
    take_ref ({});
    take_two ({}, 7);
    W w;
    w.mem ({});
    tpl_take<F> ({});
    void (*fp_b) (F) = take_fp_brace;
    void (*fp_i) (F) = take_fp_int;
    fp_b ({});
    fp_i (7);
    take_p ({7, 8});
    take_ctrl (F ());
    F t{};
    F x = {};
    H hh;
    printf ("J %d %d %d %d %d %d\n", t.v, t.w, x.v, x.w, hh.m.v, hh.m.w);
    fwd_take ({});
    return 0;
}
