// D372: 非类实参交进**类**目标时，转换构造函数 (converting constructor) 必须真的被调用，
// 而 `explicit` 的那一枚在拷贝初始化里必须**不**被调用 ([class.conv]/1 + [dcl.init]/16)。
//
// 修前这一条轴整条不存在：声明初始化只认「以类名命名的 Call」那一形
// (`ctor_call_of_init` / `direct_init_ctor_args`)，其余初始化式交 `coerce_to`，而
// `coerce_to` 的用户转换轴只服务标量/指针目标 (`udc_target_shape_ok`)，类目标原样返回
// 实参 ⇒ 后端把那个标量写进对象存储的**头几字节**。构造函数体一律写成 `v(x * 3)`：
// 只有真跳进构造函数才会得到 12，读字节得到 4 —— 值本身就是分辨器（`D351` 站教训：
// 「恰好读对」的假绿必须用形状不同的构造函数体排除）。
//
// 口径边界（不属本条轴，混进来会让门禁红在无关轴上）：
//  * 引用目标（`const W &r = 4;` / `int f(const W &w); f(4);`）要先物化临时量再把引用
//    绑上去，那是 `D350` 那条已登记的轴 —— 实测把 LValueRef/RValueRef 一起放进来只多造
//    出一条本站自己的新错法，两形读数记在站点里；
//  * 赋值右边 `w = 5;` 要构造临时量之后再调 `operator=`（本站不动，读数记在站点里）；
//  * 类→类是拷贝/移动构造那条轴 ([over.match.copy]，`D137`/`D124`)；
//  * 命名作用域上带实参的声明 (`W g(4);`) 属 `D132` 那一族。
#include <cstdio>

static int g_calls = 0;

// 1. 三族源类型各一枚目标形参的构造：证明「跳进了构造」而不是「读了头几字节」
class FromInt {
 public:
  int v;
  FromInt(int x) {
    g_calls += 1;
    v = x * 3;
  }
};
class FromLong {
 public:
  int v;
  FromLong(long x) {
    g_calls += 1;
    v = (int)(x * 5);
  }
};
class FromDouble {
 public:
  int v;
  FromDouble(double x) {
    g_calls += 1;
    v = (int)(x * 2);
  }
};

// 2. 候选取舍：`FromTwo(int)` 是恒等档，`FromTwo(long)` 是「再叠一段标准转换」档
class FromTwo {
 public:
  int v;
  FromTwo(long x) {
    g_calls += 1;
    v = (int)(x * 100);
  }
  FromTwo(int x) {
    g_calls += 1;
    v = x;
  }
};

// 3. `explicit` 的那一枚只在直接初始化里可用（拷贝初始化那一半在拒绝件里钉）
class Tagged {
 public:
  int v;
  Tagged(int x) {
    g_calls += 1;
    v = x + 1;
  }
};

// 4. 空参构造 + 一枚带默认值的构造：`Tagged t;` 必须走空参那一枚，
//    而 `Tagged u = 3;` 走带默认值那一条路时 gcc 用的是 `Tagged(int)`。
class Mixed3 {
 public:
  int v;
  Mixed3() {
    g_calls += 1;
    v = 1000;
  }
  Mixed3(int x, int y) {
    g_calls += 1;
    v = x + y;
  }
};

// 5. 体外定义的转换构造（声明侧写 explicit、定义侧不重复 [dcl.fct.spec]/1）
class Deferred {
 public:
  int v;
  Deferred(int x);
};
Deferred::Deferred(int x) {
  g_calls += 1;
  v = x * 7;
}

FromInt take_by_value(FromInt f) { return f; }
int read_of(const FromInt &f) { return f.v; }
// 返回值语境: `return 9;` 在返回 `FromInt` 的函数里是一次拷贝初始化 ([class.copy]/1
// 的「返回表达式的值拷贝初始化返回对象」)，本站的第二个交付位点。
FromInt ret_from_int() { return 9; }

int main() {
  int base = g_calls;

  // ---- 拷贝初始化的三个源族 ----
  FromInt a = 4;
  FromLong b = 4;
  FromDouble c = 4;
  printf("A %d %d %d\n", a.v, b.v, c.v);

  // ---- 按值实参绑定 ----
  FromInt d = take_by_value(4);
  printf("B %d\n", d.v);

  // ---- 返回值语境 ----
  FromInt e = ret_from_int();
  printf("C %d\n", e.v);

  // ---- 候选取舍 ----
  FromTwo h = 4;
  printf("D %d\n", h.v);

  // ---- 直接初始化仍走构造（这条本来就对，留作回归件）----
  Tagged i(5);
  Tagged j{6};
  printf("E %d %d\n", i.v, j.v);

  // ---- 空参构造与多参构造不被本条轴抢走 ----
  Mixed3 k;
  Mixed3 l(2, 3);
  printf("F %d %d\n", k.v, l.v);

  // ---- 体外定义的转换构造 ----
  Deferred mm = 3;
  printf("G %d\n", mm.v);

  // ---- 类→类仍是拷贝构造那条轴（本条轴不得抢走它）----
  FromInt nn = a;
  printf("H %d %d\n", nn.v, read_of(a));

  printf("CALLS %d\n", g_calls - base);
  return 0;
}
