// D387: 默认实参是一次**拷贝初始化** ([dcl.fct.default]/5) —— 省略的尾部形参
// 补出来的那一条表达式, 必须走与写出来的实参**同一条**下游: 先在**声明作用域**里
// 求值 ([dcl.fct.default]/6), 再按形参类型转换 (D375 那枚 `coerce_to`), 需要时
// 物化临时量。
//
// 修前这条下游一步都没有: 默认实参在出参表那一步被丢掉, 调用点按写出来的实参数发
// `Call` —— 被调方按形参读一个从未写的槽。三处实测 (构造函数体一律 `v = x * 3`):
//  * `int f(int x = 5)` 调 `f()` 交出 2 (g++ 6);
//  * `int f(W w = 7)` 交出 1 (g++ 21) —— 整型被当对象值读;
//  * `int g(const W &w = 7)` 交出能编能链、跑起来 SIGSEGV 的产物。
//
// 本夹具的每一格都自带一个「只有真按默认实参算过才对」的值, `CALLS` 那一列直接钉
// 「转换构造真的跳进去了」: 只比值的单向绿会把「恰好读对了头几字节」读成通过。
//
// 口径边界 (不属本条轴, 混进来会让门禁红在无关轴上):
//  * 声明处与调用点的 `gv` 同名遮蔽 —— 修前块作用域局部会**复用**全局符号 (另行登记);
//  * 重载集里「带默认」与「不带默认」同时可行 (g++ 判歧义) —— 那是 [over.match.best] 那条轴;
//  * 实参**多于**形参 ([expr.call]/2 的上界) 本站未判, 不在此夹具里钉。
#include <cstdio>

static int g_calls = 0;

class W {
 public:
  int v;
  W(int x) {
    g_calls += 1;
    v = x * 3;
  }
};

// 1. 标量形参: 补出来的实参与写出来的完全等价
int f_int(int x = 5) { return x + 1; }

// 2. 类形参: 默认实参要经过转换构造 (D372/D375 那条下游)
int f_val(W w = 7) { return w.v; }

// 3. 引用形参: 先物化临时量再绑引用 ([dcl.init.ref]/5)
int g_cref(const W &w = 7) { return w.v; }

// 4. 多个默认实参: 只补被省略的那一段
int f_multi(int a, int b = 20, int c = 30) { return a + b + c; }

// 5. 默认实参在本形参表前面的形参名之外, 还可以是调用
int base() { return 3; }
int f_call(int x = base()) { return x + 1; }

// 6. 默认实参是类类型的临时量
struct Z {
  int v;
  Z() : v(11) {}
};
int f_obj(Z z = Z()) { return z.v; }

// 7. 算术语境
int f_arith(int x = 2 + 3, int y = 7) { return x * y; }

// 8. 字符 / 真假 / 空指针这三形在 C++ 里都是「默认实参 -> 形参类型」的拷贝初始化
int f_char(char c = 97) { return c; }
int f_bool(bool b = true) { return b ? 1 : 0; }
int g_ptr_target = 6;
int f_ptr(int *p = 0) { return p ? *p : g_ptr_target; }

// 9. 字符串字面量: 数组 -> 指针的标准转换
int f_str(const char *s = "hi") { return s[0]; }

// 10. 成员函数的默认实参 (隐式对象不进实参数)
struct S {
  int v;
  int add(int a = 10) { return v + a; }
  int mul(int a, int b = 5, int c = 7) { return v * (a + b + c); }
};
S ss = {5};

// 11. 声明与定义分写: 默认实参只在声明里 ([dcl.fct.default]/4)
int f_split(int x = 5);
int f_split(int x) { return x + 1; }

// 12. 先声明、后定义、调用点在后 —— 与 11 同一形, 只换顺序
int f_def_first(int x) { return x + 1; }
int f_def_first(int x = 5);

// 13. `(void)` 声明的是**没有形参**的函数 ([dcl.fct]/6): 调用点元数正好
int f_void(void) { return 7; }

// 14. 声明作用域的查找 ([dcl.fct.default]/6): 默认实参里的名字在**声明处**解析,
//     不是调用点 —— 下面三个名字在 `main` 的作用域里都不可见, 只有在声明作用域
//     里求值才拿得到。
namespace ns {
int nb = 5;
int f_ns(int x = nb) { return x * 2; }
}  // namespace ns

struct C {
  static int sb;
  enum { kConst = 40 };
  int g_static(int x = sb) { return x + 1; }
  int g_enum(int x = kConst) { return x + 2; }
};
int C::sb = 30;

// 15. 命名空间作用域对象: 默认实参是左值, 引用绑定**不许**构造临时量
struct Q {
  int v;
  Q() : v(11) {}
};
Q gq;
int f_lval_ref(const Q &q = gq) { return q.v; }

// 16. 让「实参比默认值更优先」可见: 写出来了就不补
int f_written(W w = 7) { return w.v; }

// 17. 重载集里的元数上界要按默认表放开 ([over.match.funcs]/4): 声明序在前的
//     `v(double,double)` 元数不够, 不许被 `Some(syms[0])` 那条回退选中。
int v_over(double a, double b) { return (int)(a + b) + 100; }
int v_over(int a, int b = 2) { return a + b; }

// 9. D387 [dcl.fct.default]/4: 默认实参只写在**声明**上、定义侧省掉 —— 函数模板的
//    同一实体两条书写 (D253) 必须共用同一份默认表。GCC 的 `wi::neg_p` 正是这个形,
//    generator 普查当场照出「实例表为空 -> 合法调用被误拒」。
namespace tq {
template <class T>
int neg_p(const T &x, int sgn = 1);
template <class T>
int neg_p(const T &x, int sgn) { return (int)x * 10 + sgn; }
int call_omitted(int a) { return neg_p(a); }
int call_written(int a) { return neg_p(a, 0); }
}  // namespace tq
int f_tpl_decl_split(int a) { return tq::call_omitted(a); }
int f_tpl_decl_written(int a) { return tq::call_written(a); }

int main() {
  // 所有调用先落到局部量, 免得 printf 实参求值次序影响 `g_calls` 的读数。
  int a = f_int();
  int b = f_val();
  int b_calls = g_calls;
  int c = g_cref();
  int c_calls = g_calls;
  int d = f_multi(1);
  int e = f_multi(1, 2);
  int e3 = f_multi(1, 2, 3);
  int g = f_call();
  int h = f_obj();
  int i1 = f_arith();
  int i2 = f_arith(4);
  int j1 = f_char();
  int j2 = f_bool();
  int j3 = f_ptr();
  int k = f_str();
  int l1 = ss.add();
  int l2 = ss.add(1);
  int m1 = ss.mul(1);
  int m2 = ss.mul(1, 2);
  int m3 = ss.mul(1, 2, 3);
  int n = f_split();
  int o = f_def_first();
  int p = f_void();
  int q1 = ns::f_ns();
  C cc;
  int q2 = cc.g_static();
  int q3 = cc.g_enum();
  int r = f_lval_ref();
  W explicit_arg(2);
  int s = f_written(explicit_arg);
  int t = v_over(3);
  int u1 = f_tpl_decl_split(4);
  int u2 = f_tpl_decl_written(4);

  printf("A %d\n", a);            // 6
  printf("B %d %d\n", b, b_calls);  // 21 1  <- 转换构造真的跳进去了
  printf("C %d %d\n", c, c_calls);  // 21 2  <- 引用形参也构造了一枚临时量
  printf("D %d %d %d\n", d, e, e3);  // 51 33 6
  printf("E %d\n", g);            // 4
  printf("F %d\n", h);            // 11
  printf("G %d %d\n", i1, i2);    // 35 28
  printf("H %d %d %d\n", j1, j2, j3);  // 97 1 6
  printf("I %d\n", k);            // 104
  printf("J %d %d\n", l1, l2);    // 15 6
  printf("K %d %d %d\n", m1, m2, m3);  // 13 10 6
  printf("L %d %d\n", n, o);      // 6 6
  printf("M %d\n", p);            // 7
  printf("N %d %d %d\n", q1, q2, q3);  // 10 31 42
  printf("O %d\n", r);            // 11  <- 全局对象是左值, 绑定不构造
  printf("P %d\n", s);            // 6   <- 写出来的实参优先
  printf("Q %d\n", t);            // 5   <- 重载按默认表放开元数, 不是 syms[0]
  printf("R %d %d\n", u1, u2);    // 41 40 <- 模板声明/定义分写, 默认表并到同一实体
  printf("CALLS %d\n", g_calls);  // 3: f_val + g_cref + explicit_arg (f_written 绑左值不构造)
  return 0;
}
