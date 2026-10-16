// 变参实参的**默认参数促升** ([expr.call]/7 + [conv.prom]) 回归护栏。
//
// `printf("%g", 2.5f)` 里实参的静态类型是 `float`, 但它落在变参槽, 标准强制先
// 促升成 `double`。漏掉这一步不会报错: f32 的位模式被 `movss` 按 4 字节写进
// 8 字节槽, 高 4 字节是垃圾, `%g` 读出 5.31535e-315 一类的值 (实测 g++ 2.5,
// 修复前 dcc 5.31535e-315 —— 静默错值, D67)。
//
// 促升的判据只有一条: **callee 的类型表里有 `...`, 且该实参下标超过固定形参数**。
// 因此本站同时钉住三个方向 —— 该促升的要促升 (变参槽)、不该促升的不许动
// (`f(float)` 形参)、按不同途径拿到的 `...` 必须给同一个答案 (头文件原型 /
// 本 TU 定义 / 函数指针 / 成员函数 / typedef 名)。
#include <cstdio>
#include <cstdarg>

// 非变参: 形参就是 `float`, 实参**不许**被促升 (促升了会按 double 取到垃圾)。
static double take_float(float x) { return (double)x + 1.0; }

// 本 TU **定义**的变参函数: 促升正确与否, 由被调侧按 `double` 读回来直接证伪。
static void show(const char *tag, ...) {
  va_list ap;
  va_start(ap, tag);
  double a = va_arg(ap, double);
  double b = va_arg(ap, double);
  int c = va_arg(ap, int);
  double d = va_arg(ap, double);
  va_end(ap);
  printf("%s a=%.4f b=%.4f c=%d d=%.4f\n", tag, a, b, c, d);
}

// 只声明不定义的变参外部函数由**下面的 `printf` 本身**代表 (同一个途径:
// 头文件原型 → 类型表带 `...`)。本站不另外引入只声明不定义的符号 —— 单一
// 文件的夹具需要能被 g++ 与 dcc 各自链接, 引入未定义符号会让两侧都链不动。
struct Sink {
  void m(const char *tag, ...);
};
void Sink::m(const char *tag, ...) {
  va_list ap;
  va_start(ap, tag);
  double x = va_arg(ap, double);
  int n = va_arg(ap, int);
  va_end(ap);
  printf("member %s x=%.4f n=%d\n", tag, x, n);
}

typedef float myf;  // typedef 一侧: 促升判据要看穿别名
union Box { float f; };
float ret_f() { return 4.25f; }

int main() {
  float v = 2.5f;
  myf t = 1.5f;
  Box u;
  u.f = 0.75f;
  float arr[2] = {3.5f, 6.25f};
  long double ld = 8.0L;

  // 1) 六种实参来源, 每一格的期望值都不同 —— 少促升一个就会露出一格错值。
  printf("lit=%g var=%g typedef=%g field=%g idx=%g call=%g\n",
         1.25f, v, t, u.f, arr[1], ret_f());
  // 整数投影: 错值在这里被放大成可观察的整数 (0 vs 125/250/...)。
  printf("scaled=%d %d\n", (int)(1.25f * 100), (int)(v * 100));

  // 2) 反向护栏: 非变参的 float 形参不能被促升。
  printf("nonvariadic=%.4f %f\n", take_float(v), take_float(1.0f));

  // 3) 本 TU 定义的变参函数 —— float/int 交错, 分类错一个全体错位。
  show("defined", v, 1.0f, 7, t);

  // 4) 只声明不定义的外部变参函数 = `printf` 自己 (见下面第 6 格的间接调用,
  //    以及第 1/7/8 格的直接调用)。

  // 5) 成员函数 (this 占一个 GP 槽, 实参下标偏移不能把变参槽算错)。
  Sink s;
  s.m("via_member", arr[0], 42);

  // 6) 函数指针间接调用: 变参身份来自指针所指的函数类型。
  int (*vp)(const char *, ...) = printf;
  vp("fnptr=%g\n", v);

  // 7) 超过 8 个 XMM 槽 → 尾部走栈, 栈上的变参槽同样必须是 double。
  printf("spill9 %g %g %g %g %g %g %g %g %g\n",
         1.0f, 2.0f, 3.0f, 4.0f, 5.0f, 6.0f, 7.0f, 8.0f, 9.0f);

  // 8) `long double` 不参与默认促升 (它已经是变参里最宽的浮点)。
  printf("ld=%.4Lg mixed=%d %g\n", ld, 1, v);
  return 0;
}
