// D349: 类类型的 `->` 走 `operator->` 重载 ([over.ref]/1)。
//
// 修前的失效形态是一条硬错 (`dereference of non-pointer type`)，所以本条不是静默
// 错值而是「整条未实现」。判据两半都收：① `E1->E2` 的 `E1` 是类时先调
// `E1.operator->()`；② 返回值要么是指针、要么**自己有** `operator->`（链式那一环，
// 见 `L1`/`Outer`）。
//
// 与 D351 同一手法：每一格都进一次转型/重载函数体并计数，防止「读对象字节恰好
// 读对」这种假绿 —— 只比值挡不住它（D351 站实测过）。
//
// 口径边界（不属本条轴）：一元 `*` 的重载 `operator*` 早已由
// `try_unary_operator_overload` 收；`x.operator->()` 这种**显式**调用属 `D348`
// （表达式位置的 conversion-function-id / 运算符名）；带 `explicit` 的 `operator->`
// 属 `D363`。
#include <cstdio>

static int g_calls = 0;

struct B {
  int x;
  int get() const {
    g_calls += 1;
    return x + 1;
  }
  void set(int v) {
    x = v;
  }
  int raw() const { return x; }
};

// 句柄形：`operator->` 是 const 成员，返回裸指针。
struct Handle {
  B *p;
  Handle(B *i) : p(i) {}
  B *operator->() const {
    g_calls += 1;
    return p;
  }
};

// 非常量版 `operator->`：非 const 对象必须选它（cv 相符优先，D293 立的判据）。
struct Mut {
  B *p;
  Mut(B *i) : p(i) {}
  B *operator->() {
    g_calls += 1;
    return p;
  }
  B *operator->() const {
    g_calls += 1;
    return p;
  }
};

// 链式：`Outer->field` 要走 Outer::operator-> () → Handle → Handle::operator-> () → B*。
struct Outer {
  Handle inner;
  Outer(Handle i) : inner(i) {}
  Handle operator->() const {
    g_calls += 1;
    return inner;
  }
};

int main() {
  int base = g_calls;
  B b;
  b.x = 7;
  Handle h{&b};
  // 1) 字段读 / 写
  printf("FIELD %d\n", h->x);
  h->x = 11;
  printf("FIELDW %d %d\n", b.x, h->raw());
  // 2) 成员函数调用（const 与非 const）
  printf("METHOD %d\n", h->get());
  h->set(13);
  printf("METHODW %d\n", b.x);
  // 3) cv 取舍：非 const 对象选非 const 版，const 对象选 const 版
  B m;
  m.x = 21;
  Mut mu{&m};
  const Mut cm{&m};
  printf("CV %d %d\n", mu->get(), cm->get());
  // 4) 链式
  B c2;
  c2.x = 100;
  Handle ih{&c2};
  Outer o{ih};
  printf("CHAIN %d %d\n", o->x, o->get());
  o->set(150);
  printf("CHAINW %d\n", c2.x);
  // 5) 调用真的发生了：8 次 operator-> + 4 次 B::get/raw
  printf("CALLS %d\n", g_calls - base);
  return 0;
}
