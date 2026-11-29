// D386 命名作用域引用对象: 初始化 (直接绑定 / 标量临时量 / 类临时量 / 引用链)
// 与读穿、写穿、取地址。main 返回 0 = 全部观察与 g++ 一致。
#include <cstdio>

struct W { int v; W(int x) : v(x * 3) {} };
struct S { int x; };

S g;
S &rg = g;             // 直接绑命名作用域左值
const W &rw = 4;       // 标量初值 → 类临时量 (W(4))
int gx = 1;
int &ri = gx;          // 标量所指的引用
int &ri2 = ri;         // 引用绑引用 = 同一个对象
const int &ci = 3;     // 标量临时量
int &&rr = 4;          // 右值引用绑右值 (合法)
W &&wr = 5;            // 右值引用 → 类临时量
const W &cw = 6;
const W &rw2 = W(7);   // 类源构造调用 → 静态存储期的临时量
W &&wr2 = W(8);

int &pick() { return gx; }

int read_via_ref() { return ri; }

int static_ref() {
    static int &sr = gx; // 块作用域 static 引用: 槽里同样是被绑地址
    sr = 40;
    return sr;
}

int main() {
    int bad = 0;
    rg.x = 7;
    if (g.x != 7 || &rg != &g) bad += 1;
    if (rw.v != 12) bad += 1;
    ri = 5;
    if (gx != 5 || ri != 5 || read_via_ref() != 5) bad += 1;
    ri++;
    if (gx != 6 || ri2 != 6 || &ri != &gx) bad += 1;
    pick() = 33;
    if (gx != 33 || ri != 33) bad += 1;
    if (ci != 3 || rr != 4 || wr.v != 15 || cw.v != 18) bad += 1;
    if (rw2.v != 21 || wr2.v != 24) bad += 1;
    if (static_ref() != 40 || gx != 40) bad += 1;
    printf("D386 %d\n", bad);
    return bad;
}
