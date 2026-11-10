// D431: 命名作用域的 `T name(实参);` 是**带实参直接初始化的对象定义**，不是函数声明
// —— [dcl.meaning]/1 只在括号内能读成 parameter-declaration-list 时才判给函数。
// 修前这一形在顶层被整条交给自由函数路径（`DD` 当返回类型、`e(1)` 当形参表），形参表里
// 撞开字面量就解析失败，顶层容错降级 `CppDecl::Opaque` →
// `unsupported opaque declaration:  e(1);`（实测 `struct DD e(1);`）。
// 反探针一起锁住：`C cdef();` 与 `C cfrom();` **必须仍是函数声明**（那是 most-vexing-parse
// 的标准答案），且 `C cfrom()` 的类外定义与调用都照常工作。
struct DD {
    int v;
    DD(int x) : v(x) {}
};
struct TT {
    int a;
    int b;
    TT(int x, int y) : a(x), b(y) {}
};
struct C {
    int w;
    C() : w(0) {}
    C(long x) : w(1) {}
    C(int x) : w(2) {}
};

DD e(1);              // 单实参
TT t(2, 5);           // 多实参
int q(9);             // 标量: T x(e) 与 T(e) 是同一个转换
struct DD elab(4);    // elaborated-specifier 开头的同一条文法: 走的是顶层分流的**另一条**入口
C cobj(3);            // 重载选择: int 实参 ⇒ 选 C(int) ⇒ w == 2
C clng(3L);           // long 实参 ⇒ 选 C(long) ⇒ w == 1
C cdef();             // most vexing: 函数声明（本 TU 既无定义也不调用 ⇒ 对象文件里必须没有 `cdef` 这枚**对象**符号）
C cfrom();            // 函数声明（下面给出定义并被调用）
int sf_named(int);    // 函数声明: 括号里是**类型**而非字面量 ⇒ 判别式必须不认下它
int sf_two(int, char); // 同上，多格

C cfrom() { return C(7); }   // 上面那格的类外定义

int main() {
    int ok = 1;
    ok = ok && e.v == 1;
    ok = ok && t.a == 2 && t.b == 5;
    ok = ok && q == 9;
    ok = ok && elab.v == 4;
    ok = ok && cobj.w == 2;   // 实参 `3` 是 int ⇒ 重载选到 C(int)
    ok = ok && clng.w == 1;   // 实参 `3L` 是 long ⇒ 重载选到 C(long)
    ok = ok && cfrom().w == 2; // 函数声明那一格仍可用: 返回 C(7) ⇒ 选 C(int)
    return ok ? 0 : 1;
}
