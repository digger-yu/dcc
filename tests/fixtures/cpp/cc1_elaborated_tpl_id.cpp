// 第 18 轮（续 26）：GCC 生成的 gt-*.h 把 class-template-id 写成
// **elaborated type specifier**（`build/gcc/gt-c-c-decl.h:2311`）：
//
//   struct vec<c_token,va_gc> * x = (struct vec<c_token,va_gc> *) x_p;
//
// [dcl.type.elab]/1 + [temp.type]/1：`struct vec<T,A>` 与 `vec<T,A>` 是同一个
// class-template-id，tag 关键字只是语法修饰。修前模板名连 tag 一起进注册表查找
// 与实例名铸造 ⇒ 实例名含空格 `__dcc_template_struct vec_token_va_gc`，sema 报
// `unknown class type`（c/c-decl.cc 的首错）。
//
// 夹具覆盖四种书写点：成员声明的类型、局部变量的类型、C 风格 cast 的类型、
// 以及 `class` 键的同形拼写；「elaborated 形 ↔ 裸形」的赋值与指针互赋只有在
// 两者是**同一枚实例**时才成立（两枚实例会报类型错），逐值输出因此也钉住了身份。
#include <stdio.h>

struct token { int t; };
struct va_gc { };

template <typename T, typename A> struct vec
{
  T *p;
  int n;
  int push (const T &v) { p[n] = v; return n++; }
};

static token storage[8];

// 成员声明：elaborated 键 + elaborated 实参（GTY 里 vec 字段的书写形）。
struct wrapper { struct vec<struct token, struct va_gc> *v; };

// GTY 原形：局部变量的类型与初始化里的 C 风格 cast 都是 elaborated 形。
void gty_fill (void *x_p)
{
  struct vec<struct token, struct va_gc> *x
      = (struct vec<struct token, struct va_gc> *) x_p;
  x->n = 3;
}

int main ()
{
  vec<token, va_gc> real; // 裸形实例
  real.p = storage;
  real.n = 0;
  token a;
  a.t = 4;
  token b;
  b.t = 9;
  real.push (a);
  real.push (b);
  gty_fill ((void *) &real);

  wrapper w;
  w.v = &real; // 裸形 → elaborated 成员类型（同一类型才收）
  class vec<token, va_gc> *cw = (class vec<token, va_gc> *) &real;

  printf ("%d %d %d %d\n", w.v->n, w.v->p[0].t, cw->p[1].t,
          (int) sizeof (struct vec<struct token, struct va_gc>));
  return (w.v->n == 3 && w.v->p[0].t == 4 && cw->p[1].t == 9) ? 0 : 1;
}
