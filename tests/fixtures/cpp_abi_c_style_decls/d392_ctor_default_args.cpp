// 缺陷 D392：**构造函数**调用点不补默认实参（函数那半边已由 D387 接通）。
// `H(int x = 1, int y = 100)` 调 `H h(1)` 时选中的是双参构造，缺的第二枚实参
// 没有补，产物里发的是双参构造名而定义只有单参那条 ⇒ 链接期才响。
//
// 修法：parser 的 `CppDecl::Ctor` 携带 `param_defaults`，sema 在
// `build_constructor` 之后把表交给 `record_fn_param_defaults`；`plan_ctor_args`
// 在选符号与实参转换之间补一次 `pad_default_args`。本站钉住：类内定义 / 类外
// 定义 / 部分形参带默认 / `G()` 与 `G(int,int=5)` 的重载 / 成员初始值列表里的
// 构造调用。
#include <cstdio>

struct H {
  int v;
  H(int x = 1, int y = 100) : v(x + y) {}
};

struct O {
  int v;
  O(int x = 2, int y = 3);
};
O::O(int x, int y) : v(x * y) {}

struct G {
  int v;
  G() : v(0) {}
  G(int x, int y = 5) : v(x * y) {}
};

struct Owner {
  H h;
  O o;
  G g;
  Owner() : h(4), o(), g(6) {}
};

int main() {
  H h1;
  H h2(1);
  H h3(1, 2);
  O o1;
  O o2(4);
  G g1;
  G g2(6);
  Owner ow;
  printf("h=%d %d %d\n", h1.v, h2.v, h3.v);
  printf("o=%d %d\n", o1.v, o2.v);
  printf("g=%d %d\n", g1.v, g2.v);
  printf("owner=%d %d %d\n", ow.h.v, ow.o.v, ow.g.v);
  return 0;
}
