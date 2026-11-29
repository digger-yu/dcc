// D379: 左侧是类对象时，`lhs = rhs` 必须走 `operator=` 的**候选表**；而候选表落空时
// 内建赋值那一格并不存在（[class.assign]/4 + [expr.ass]/1）。
//
// 修前的失效形态是**静默错值**：`Z p(1); Z q(2); p = q;` 里 `Z` 明明有
// `Z &operator=(const Z &) { v = o.v + 100; }`，dcc 一次也不跳，直接把右侧按成员拷过去
// （g++ 102 / dcc 2）。构造函数与 `operator->`（`D349`）、转型函数（`D351`）都是同一条形状：
// **被调对象是重载成员，而位点绕过了候选表**。
//
// 每一格都必须同时满足两件事：值与 g++ 相同，且 `CALLS` 那一列等于「本应发生的
// `operator=` / `operator+=` 调用次数」——只比值的单向绿会把「成员拷贝恰好也对」读成通过
// （`plain_memberwise` 那一格就是故意的对照：它的正确值 6 用成员拷贝也能凑出来，
// 靠的是 `Z` 那一格的计数器把它区分开）。
//
// 口径边界（不属本条轴，混进来会让门禁红在无关轴上）：
//  * `w += 2;` 在没有 `operator+=` 时 gcc 当场拒，本站同样拒（拒绝件在集成件里钉，
//    夹具不收拒形）；
//  * 右侧是非类实参时，隐式拷贝赋值那一枚候选的形参是 `const X &` —— 先按 `D372` 那张
//    转换构造函数候选表调整实参，再重跑决议（`D376`，本站同轴落地，K/L 两格钉它）；
//  * 自赋值别名（`a = a;` 里 `&rhs == &lhs`）在真实库里靠析构/复制顺序才出错，本站不碰；
//  * 派生类赋值给基类子对象要基类 ctor 实体，那是 `D124`/`D85` 那一片地。
#include <cstdio>

static int g_calls = 0;

// 1. 用户声明的拷贝赋值：+100 是「真的跳进了实体」的分辨器
class Z {
 public:
  int v;
  Z(int x) : v(x) {}
  Z& operator=(const Z& o) {
    g_calls += 1;
    v = o.v + 100;
    return *this;
  }
};

// 2. 按值形参的赋值运算符（签名不同的一枚候选）
class Zc {
 public:
  int v;
  Zc(int x) : v(x) {}
  Zc& operator=(Zc o) {
    g_calls += 1;
    v = o.v + 7;
    return *this;
  }
};

// 3. 右侧是**标量**的赋值运算符：候选表要按实参类型挑形参那一枚
class Zi {
 public:
  int v;
  Zi() : v(0) {}
  Zi& operator=(int x) {
    g_calls += 1;
    v = x * 10;
    return *this;
  }
};

// 4. 没有用户赋值运算符的类：隐式逐成员拷贝那一格不许被本站抢走
struct W {
  int v;
  W(int x) : v(x) {}
};

// 5. 复合赋值的重载形（`operator+=` 存在时必须跳进去）
class P {
 public:
  int v;
  P(int x) : v(x) {}
  P& operator+=(int d) {
    g_calls += 1;
    v = v + d + 1;
    return *this;
  }
};

// 6. cv 成对：只有非 const 的 `operator=` 一枚，但左侧是 const 对象时必须拒
//    （拒绝件在集成件里，这里只留可赋值的那一枚）
class Both {
 public:
  int v;
  Both(int x) : v(x) {}
  Both& operator=(const Both& o) {
    g_calls += 1;
    v = o.v * 2;
    return *this;
  }
};

int main() {
  int base = g_calls;

  // ---- 用户声明的拷贝赋值 ----
  Z p(1);
  Z q(2);
  p = q;
  printf("A %d\n", p.v);  // 102  (2 + 100)

  // ---- 链式赋值（返回 `Z&` 才接得住下一环）----
  Z s(3);
  p = q = s;
  printf("B %d %d\n", p.v, q.v);  // 203 103

  // ---- 括号左侧与表达式语句里的赋值 ----
  (p) = q;
  printf("C %d\n", p.v);  // 203  (q 此刻是 103)
  int t = 1;
  t ? (p = s) : s;
  printf("D %d\n", p.v);  // 103

  // ---- 按值形参的赋值运算符 ----
  Zc c1(1);
  Zc c2(2);
  c1 = c2;
  printf("E %d\n", c1.v);  // 9

  // ---- 标量右侧的赋值运算符 ----
  Zi zi;
  zi = 4;
  printf("F %d\n", zi.v);  // 40

  // ---- 隐式逐成员拷贝（本条轴不得抢走它）----
  W w1(1);
  W w2(2);
  w1 = w2;
  printf("G %d\n", w1.v);  // 2  ← 这一格 `CALLS` 不加: 走的是隐式逐成员拷贝

  // ---- 复合赋值走重载 ----
  P add(5);
  add += 2;
  printf("H %d\n", add.v);  // 8

  // ---- 赋值表达式的值本身是左值引用：`(p = q).v` 读的必须是赋值之后的左侧 ----
  Z r0(0);
  Z r1(9);
  printf("I %d\n", (r0 = r1).v);  // 109

  // ---- cv 同一枚候选，两侧都是同类 ----
  Both b1(2);
  Both b2(5);
  b1 = b2;
  printf("J %d\n", b1.v);  // 10

  // ---- D376: 标量右侧经**转换构造函数**喂给隐式拷贝赋值 (W 没有用户 operator=) ----
  W wd(1);
  wd = 7;
  printf("K %d\n", wd.v);  // 7  ← 走的是 `W(7)` 临时量 + 逐成员拷贝，`CALLS` 不加

  // ---- D376 + D379 的交界: 实参调整后**用户那一枚仍要赢** ----
  Z zu(0);
  zu = 5;
  printf("L %d\n", zu.v);  // 105 ← `Z(5)` 之后仍跳进 `operator=(const Z &)`:
                          //       `v = o.v + 100` 里的 `o.v` 是那个临时量的 5。
                          //       实参调整若抢在决议前面而**不再跑一次决议**，
                          //       这一格就会退成逐成员拷贝的 5。

  printf("CALLS %d\n", g_calls - base);
  return 0;
}
