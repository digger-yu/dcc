// D371: 标量的**直接初始化** `T x(e)` / `T x{e}` 与拷贝初始化 `T x = e` 是两种语境，
// 这一位在 parser 就必须活下来 —— [dcl.init]/3 与 [expr.type.conv]/2 规定
// 「目标是标量时，`T(e)` 与 `(T)e` 是同一个转换」，而 `D363` 的显式语境臂只在
// 拿到 `Cast` 形状时才会去问 `explicit` 的转型函数。
//
// 修前的失效形态是**比 gcc 窄**（`D363` 站 28 格矩阵里剩下的两格）：
// `struct C { operator int() const {return 1;} explicit operator long() const {return 2;} };`
// `long x(c);` 与 `long x{c};` g++ 都是 2，dcc 都是 1 —— 因为 parser 在声明器尾巴上
// 把非类声明符的单实参 paren/brace 形式**摊成裸初始化式**
// （`src/cpp/parser.rs` 的 `parse_init_declarator` 与 `list_init_expr`），
// 「直接 vs 拷贝」那一位在到达 sema 之前就没了，sema 只能按拷贝初始化（隐式语境）处理。
//
// 本站的归约有**边界**，边界本身就是本夹具的一半内容：
//  * 类目标**不**归约（走构造函数候选，`W w(5)` / `W w{5}` 仍就地构造）；
//  * 引用目标**不**归约（[dcl.init.ref] 是绑定不是取值，`int &r(i)` 改 `r` 必须动 `i`）；
//  * `Auto` / `decltype` / 数组 / 函数**不**归约（类型此刻还没推导 / 没有「转换成一个值」）。
// 归约过的形必须与「同一个类型的显式转义」逐字节同值，否则就是把绑定读成拷贝。
//
// 口径边界：命名作用域上的 `int g(7);`（带实参的全局声明）本身是另一条既有缺口
// （`D132` 那一族：本站实测把归约整个关掉它仍是 `unsupported opaque declaration`），
// 所以本夹具的直接初始化全部落在块作用域，不把别人的债记在本站账上。
#include <cstdio>

static int g_calls = 0;

// 隐式 + 显式成对：语境决定哪一枚被选中（值 1 vs 2 是可分辨的）
class Mixed {
 public:
  operator int() const {
    g_calls += 1;
    return 1;
  }
  explicit operator long() const {
    g_calls += 1;
    return 2;
  }
};

// 只有显式转型函数：直接初始化收、拷贝初始化拒（拒绝那一半在 D363 的夹具里）
class OnlyLong {
 public:
  explicit operator long() const {
    g_calls += 1;
    return 7;
  }
};

struct fmt {
  int x;
};
static fmt g_f = {31};

// 指针目标的直接初始化：`fmt *p(h)` 应走 `operator fmt *()`
class ToPtr {
 public:
  explicit operator fmt *() const {
    g_calls += 1;
    return &g_f;
  }
};

// 类目标不归约的对照： ctor 与显式转型函数同时存在时，`W w(5)` 必须是构造
class Both {
 public:
  int v;
  Both(int x) {
    g_calls += 1;
    v = x * 3;
  }
  operator int() const {
    g_calls += 1;
    return 99;
  }
};

int fx(int v) { return v + 1; }
typedef int (*FP)(int);
typedef int IntAlias;

int main() {
  int base = g_calls;
  Mixed m;
  OnlyLong ol;
  ToPtr tp;

  // ---- 1. 直接初始化（paren / brace）在标量目标上走显式语境 ----
  long a(m);
  long b{m};
  long c = m;  // 拷贝初始化：隐式语境，仍是 operator int → 1
  printf("D %ld %ld %ld\n", a, b, c);

  // ---- 2. 只有显式转型函数的类，直接初始化两条记法 ----
  long d(ol);
  long e{ol};
  printf("O %ld %ld\n", d, e);

  // ---- 3. 指针目标的直接初始化 ----
  fmt *p(tp);
  printf("P %d %d\n", p->x, (int)(p == &g_f));

  // ---- 4. 不归约的边界：类目标走构造函数 ----
  Both w(5);
  Both w2{6};
  printf("C %d %d\n", w.v, w2.v);

  // ---- 5. 不归约的边界：引用目标是绑定 ----
  int i = 3;
  int &r(i);
  r = 4;
  int &r2{i};
  printf("R %d %d\n", i, r2);

  // ---- 6. 归约之后仍是普通标量声明（与显式转义同值）----
  int k(7);
  int z{8};
  double dd(3.5);
  char ch(65);
  const int N(5);
  int t[N];
  IntAlias alias(9);
  printf("S %d %d %.1f %d %d %d\n", k, z, dd, ch, (int)sizeof t, alias);

  // ---- 7. 函数指针目标（Pointer 形）的直接初始化 ----
  FP f(fx);
  FP f2{fx};
  printf("F %d %d\n", f(3), f2(4));

  // ---- 8. 与显式转义逐字节同值的对照 ----
  long via_cast = (long)m;
  long via_func = long(m);
  printf("E %ld %ld %ld\n", via_cast, via_func, a);

  printf("CALLS %d\n", g_calls - base);
  return 0;
}
