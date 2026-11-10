/* D340 + D344 —— `_Complex` 内型转换的完整矩阵：4×4 内型（float / double / long
   double / int）× 5 个交付位点（声明初值 / 赋值 / 实参隐式转换 / 实参处的显式
   cast / 函数返回），共 80 行观察，逐档与 gcc 对照（`tests/integration/c_lang.rs`
   的 `c_complex_inner_type_matrix_matches_gcc_at_all_levels`）。

   这一族的规则是 C11 6.3.1.8/4：复数转换是**逐分量**的 —— 元素类型参与值表示，
   所以「按对象表示整体搬运」在内型不同的任何一格都是错的。站上之前这条只有
   「整数内型源 → float/double 目标」一格有实现，其余各格落到按「分量已在 xmm0」
   猜的浮点臂、或按 `cvttsd2si` 恒用 SD 宽度的整数臂里；实测症状覆盖四型：
     * 实部丢（`_Complex double dl = cl;` 交 `-0.00000 2.50000`）；
     * 虚部来自邻槽（`_Complex float fl = cl;` 交 `1.5 -0`）；
     * 位模式误读（`_Complex int x = cf;` 把 1.5f 的位模式打成 1069547520）；
     * 缓冲地址当数据（`show_i(f())` 的 `f` 返回 `_Complex int` 时交一个栈地址）。
   修好后 80 格四档全 SAME。四条根由各收成一份真源，不在站点重写判据：
     1. `complex_src_needs_convert` 是「要不要逐分量」的唯一判据，cast 站点此前
        自写了一张「源内型 ≠ 目标内型」的表，把**标量 → `_Complex` 的显式转换**
        （GNU 的 `(__complex__ T)x`，D344 那一半）整个漏掉 —— 同形的隐式转换一直
        是对的，`(_Complex double)5` 却交 0/0，而 `int x = (__complex__ int)3;`
        带着一个从未物化的复数对继续走取实部那条轴，当场 `rc=139`；
     2. 「源那对分量的地址从哪来」= D336 立的 complex rvalue 约定（对象形态取对象
        地址，其余求值后取交付在求值基址上的带地址），`_Imaginary` 与 no-op cast
        壳各自归自己的出口；
     3. 分量换轨按**目标**通道二选一：浮点目标 → `emit_scalar_to_xmm0_if_needed_ty`
        （它此前对 `long double` 源**静默返回**，把「值已在 xmm0」当成真，于是存的
        是上一次 SSE 运算的残值）；整数目标 → `convert_assign_rhs_in_reg`；
     4. `rvalue_is_buffer_addr` 是「这个 rvalue 交的是地址还是数据」的唯一判据，
        它此前只认 >8 字节的聚合，8 字节的 `_Complex int` 因此被报成寄存器交付。

   形状约束（混进来会让门禁红在无关的轴上）：每格**只求值一次**（同一个 cast 读
   `__real__`/`__imag__` 两次是另一条轴 —— D339 的重复物化，实测在 `-O2/-O3` 仍
   残 4 格，见 `tests/fixtures/c_xfail/complex_inner_widening.c`）；打印一律走
   `(double)__real__` / `(double)__imag__` + `%.5f`，以免打印格式自己成为第二条轴。 */
#include <stdio.h>

_Complex float s_f = 1.5f + 2.5fi;
_Complex double s_d = 3.7 + 2.5i;
_Complex long double s_l = 4.7l + 5.5li;
_Complex int s_i = 6 + 7i;

/* D344 —— 显式 scalar → `_Complex`（GNU 的 `(__complex__ T) x`：实部 = x、虚部 = 0）
   与它的反向（复数 → 标量按 GCC 扩展取实部）。隐式同形一直是对的，缺的是 Cast
   节点那一条臂；`int back = (__complex__ int)3;` 在修前是**当场段错误**（rc=139）。 */
_Complex double sq_d = (__complex__ double)5;
_Complex float sq_f = (__complex__ float)2.5f;
_Complex long double sq_l = (__complex__ long double)3.5l;
_Complex int sq_i = (__complex__ int)6;

static __attribute__((noinline)) void show_f(const char *tag, _Complex float v)
{
  printf("%s F %.5f %.5f\n", tag, (double)__real__ v, (double)__imag__ v);
}
static __attribute__((noinline)) void show_d(const char *tag, _Complex double v)
{
  printf("%s D %.5f %.5f\n", tag, (double)__real__ v, (double)__imag__ v);
}
static __attribute__((noinline)) void show_l(const char *tag, _Complex long double v)
{
  printf("%s L %.5f %.5f\n", tag, (double)__real__ v, (double)__imag__ v);
}
static __attribute__((noinline)) void show_i(const char *tag, _Complex int v)
{
  printf("%s I %.5f %.5f\n", tag, (double)__real__ v, (double)__imag__ v);
}

static __attribute__((noinline)) _Complex float ret_ff(void)
{
  return s_f;
}
static __attribute__((noinline)) _Complex float ret_fd(void)
{
  return s_d;
}
static __attribute__((noinline)) _Complex float ret_fl(void)
{
  return s_l;
}
static __attribute__((noinline)) _Complex float ret_fi(void)
{
  return s_i;
}
static __attribute__((noinline)) _Complex double ret_df(void)
{
  return s_f;
}
static __attribute__((noinline)) _Complex double ret_dd(void)
{
  return s_d;
}
static __attribute__((noinline)) _Complex double ret_dl(void)
{
  return s_l;
}
static __attribute__((noinline)) _Complex double ret_di(void)
{
  return s_i;
}
static __attribute__((noinline)) _Complex long double ret_lf(void)
{
  return s_f;
}
static __attribute__((noinline)) _Complex long double ret_ld(void)
{
  return s_d;
}
static __attribute__((noinline)) _Complex long double ret_ll(void)
{
  return s_l;
}
static __attribute__((noinline)) _Complex long double ret_li(void)
{
  return s_i;
}
static __attribute__((noinline)) _Complex int ret_if(void)
{
  return s_f;
}
static __attribute__((noinline)) _Complex int ret_id(void)
{
  return s_d;
}
static __attribute__((noinline)) _Complex int ret_il(void)
{
  return s_l;
}
static __attribute__((noinline)) _Complex int ret_ii(void)
{
  return s_i;
}

int main(void)
{
  { _Complex float x = s_f;
    printf("DECL-ff %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex float x = s_d;
    printf("DECL-fd %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex float x = s_l;
    printf("DECL-fl %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex float x = s_i;
    printf("DECL-fi %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex double x = s_f;
    printf("DECL-df %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex double x = s_d;
    printf("DECL-dd %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex double x = s_l;
    printf("DECL-dl %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex double x = s_i;
    printf("DECL-di %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex long double x = s_f;
    printf("DECL-lf %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex long double x = s_d;
    printf("DECL-ld %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex long double x = s_l;
    printf("DECL-ll %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex long double x = s_i;
    printf("DECL-li %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex int x = s_f;
    printf("DECL-if %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex int x = s_d;
    printf("DECL-id %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex int x = s_l;
    printf("DECL-il %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  { _Complex int x = s_i;
    printf("DECL-ii %.5f %.5f\n", (double)__real__ x, (double)__imag__ x); }
  _Complex float w_f = 0;
  _Complex double w_d = 0;
  _Complex long double w_l = 0;
  _Complex int w_i = 0;
  w_f = 0; w_f = s_f;
  printf("ASSIGN-ff %.5f %.5f\n", (double)__real__ w_f, (double)__imag__ w_f);
  w_f = 0; w_f = s_d;
  printf("ASSIGN-fd %.5f %.5f\n", (double)__real__ w_f, (double)__imag__ w_f);
  w_f = 0; w_f = s_l;
  printf("ASSIGN-fl %.5f %.5f\n", (double)__real__ w_f, (double)__imag__ w_f);
  w_f = 0; w_f = s_i;
  printf("ASSIGN-fi %.5f %.5f\n", (double)__real__ w_f, (double)__imag__ w_f);
  w_d = 0; w_d = s_f;
  printf("ASSIGN-df %.5f %.5f\n", (double)__real__ w_d, (double)__imag__ w_d);
  w_d = 0; w_d = s_d;
  printf("ASSIGN-dd %.5f %.5f\n", (double)__real__ w_d, (double)__imag__ w_d);
  w_d = 0; w_d = s_l;
  printf("ASSIGN-dl %.5f %.5f\n", (double)__real__ w_d, (double)__imag__ w_d);
  w_d = 0; w_d = s_i;
  printf("ASSIGN-di %.5f %.5f\n", (double)__real__ w_d, (double)__imag__ w_d);
  w_l = 0; w_l = s_f;
  printf("ASSIGN-lf %.5f %.5f\n", (double)__real__ w_l, (double)__imag__ w_l);
  w_l = 0; w_l = s_d;
  printf("ASSIGN-ld %.5f %.5f\n", (double)__real__ w_l, (double)__imag__ w_l);
  w_l = 0; w_l = s_l;
  printf("ASSIGN-ll %.5f %.5f\n", (double)__real__ w_l, (double)__imag__ w_l);
  w_l = 0; w_l = s_i;
  printf("ASSIGN-li %.5f %.5f\n", (double)__real__ w_l, (double)__imag__ w_l);
  w_i = 0; w_i = s_f;
  printf("ASSIGN-if %.5f %.5f\n", (double)__real__ w_i, (double)__imag__ w_i);
  w_i = 0; w_i = s_d;
  printf("ASSIGN-id %.5f %.5f\n", (double)__real__ w_i, (double)__imag__ w_i);
  w_i = 0; w_i = s_l;
  printf("ASSIGN-il %.5f %.5f\n", (double)__real__ w_i, (double)__imag__ w_i);
  w_i = 0; w_i = s_i;
  printf("ASSIGN-ii %.5f %.5f\n", (double)__real__ w_i, (double)__imag__ w_i);
  show_f("ARG-ff", s_f);
  show_f("ARG-fd", s_d);
  show_f("ARG-fl", s_l);
  show_f("ARG-fi", s_i);
  show_d("ARG-df", s_f);
  show_d("ARG-dd", s_d);
  show_d("ARG-dl", s_l);
  show_d("ARG-di", s_i);
  show_l("ARG-lf", s_f);
  show_l("ARG-ld", s_d);
  show_l("ARG-ll", s_l);
  show_l("ARG-li", s_i);
  show_i("ARG-if", s_f);
  show_i("ARG-id", s_d);
  show_i("ARG-il", s_l);
  show_i("ARG-ii", s_i);
  show_f("CASTARG-ff", (_Complex float) s_f);
  show_f("CASTARG-fd", (_Complex float) s_d);
  show_f("CASTARG-fl", (_Complex float) s_l);
  show_f("CASTARG-fi", (_Complex float) s_i);
  show_d("CASTARG-df", (_Complex double) s_f);
  show_d("CASTARG-dd", (_Complex double) s_d);
  show_d("CASTARG-dl", (_Complex double) s_l);
  show_d("CASTARG-di", (_Complex double) s_i);
  show_l("CASTARG-lf", (_Complex long double) s_f);
  show_l("CASTARG-ld", (_Complex long double) s_d);
  show_l("CASTARG-ll", (_Complex long double) s_l);
  show_l("CASTARG-li", (_Complex long double) s_i);
  show_i("CASTARG-if", (_Complex int) s_f);
  show_i("CASTARG-id", (_Complex int) s_d);
  show_i("CASTARG-il", (_Complex int) s_l);
  show_i("CASTARG-ii", (_Complex int) s_i);
  show_f("RET-ff", ret_ff());
  show_f("RET-fd", ret_fd());
  show_f("RET-fl", ret_fl());
  show_f("RET-fi", ret_fi());
  show_d("RET-df", ret_df());
  show_d("RET-dd", ret_dd());
  show_d("RET-dl", ret_dl());
  show_d("RET-di", ret_di());
  show_l("RET-lf", ret_lf());
  show_l("RET-ld", ret_ld());
  show_l("RET-ll", ret_ll());
  show_l("RET-li", ret_li());
  show_i("RET-if", ret_if());
  show_i("RET-id", ret_id());
  show_i("RET-il", ret_il());
  show_i("RET-ii", ret_ii());

  /* scalar → 复数的四个内型 + 复数 → 标量的反向（整数 / double / long double）。 */
  printf("SCALAR-d %.5f %.5f\n", (double)__real__ sq_d, (double)__imag__ sq_d);
  printf("SCALAR-f %.5f %.5f\n", (double)__real__ sq_f, (double)__imag__ sq_f);
  printf("SCALAR-l %.5f %.5f\n", (double)__real__ sq_l, (double)__imag__ sq_l);
  printf("SCALAR-i %.5f %.5f\n", (double)__real__ sq_i, (double)__imag__ sq_i);
  {
    int back_i = (__complex__ int)3;
    double back_d = (__complex__ double)5;
    long double back_l = (__complex__ long double)7;
    printf("BACK-I %d\n", back_i);
    printf("BACK-D %.5f\n", back_d);
    printf("BACK-L %.5f\n", (double)back_l);
  }
  {
    _Complex int ci2 = (__complex__ int)3 + (__complex__ int)4i;
    _Complex double cd2 = 2 + (__complex__ double)4i;
    printf("BACK-CX-I %d %d\n", (int)__real__ ci2, (int)__imag__ ci2);
    printf("BACK-CX-D %.5f %.5f\n", (double)__real__ cd2, (double)__imag__ cd2);
  }
  return 0;
}
