// 第 18 轮（续 25）：GCC 生成的 gt-*.h 在声明符上的三种
// `ATTRIBUTE_UNUSED`（展开为 `__attribute__ ((__unused__))`）位置。
//
//   * `gt_ggc_mx (struct c_token& x_r ATTRIBUTE_UNUSED)` —— 形参声明符之后的尾随属性；
//   * `gt_pch_p_8c_parser (ATTRIBUTE_UNUSED void *this_obj, …)` —— 形参
//     decl-specifier-seq **之前**的属性；
//   * `struct c_token * ATTRIBUTE_UNUSED x = &x_r;` —— `*` 与声明符名**之间**的属性。
//
// 另含函数指针变量与类成员的尾随属性：属性是语义 no-op，逐值检查证明这些声明
// 被正确解析并正常发射（否则 dcc 报 `undeclared identifier: __unused__` 或
// `unsupported opaque declaration`）。

struct c_token { int x; };
struct c_parser { c_token tok; };

void gt_ggc_mx (c_token &x_r __attribute__ ((__unused__)))
{
  c_token * __attribute__ ((__unused__)) x = &x_r;
  x->x = 3;
}

void gt_pch_p_8c_parser (__attribute__ ((__unused__)) void *this_obj,
                         void *x_p,
                         __attribute__ ((__unused__)) int op,
                         __attribute__ ((__unused__)) void *cookie)
{
  (void) this_obj;
  (void) op;
  (void) cookie;
  c_parser *p = (c_parser *) x_p;
  p->tok.x = 7;
}

// 命名空间作用域的**函数指针变量**之后的 GNU 尾缀属性。
void (*gt_fp_unused) (void) __attribute__ ((__unused__));

// 类作用域：成员函数的尾随属性与 `*` 后的属性。
struct holder
{
  int * __attribute__ ((__unused__)) p;
  void bump () __attribute__ ((__unused__));
  int v;
};

void holder::bump () { v = v + 1; }

int main ()
{
  c_token t;
  t.x = 0;
  gt_ggc_mx (t);

  c_parser p;
  p.tok.x = 0;
  gt_pch_p_8c_parser (0, &p, 0, 0);

  holder h;
  h.v = 41;
  h.p = &h.v;
  h.bump ();

  return (t.x == 3 && p.tok.x == 7 && *h.p == 42) ? 0 : 1;
}
