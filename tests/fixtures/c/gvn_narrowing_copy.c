/* D346（由 D339 重新取证而来）—— 值编号必须带上「结果表示」这一轴。
 *
 * 失效形状（修前 -O2/-O3 实测，与 gcc 逐行不同）：
 *
 *     int g0 = g;          // g = 70000
 *     short s = g0;        // 存进 s 的是**截断后**的 4464
 *     int   c = g0;        // gcc 70000；dcc -O2 得 4464
 *
 * 根因不在复数、也不在后端交付，而在四条各自独立成立的「值编号归一」：
 *   1. AST 层 `ast_gvn`：`avail` 表把「被赋值的那个变量」登记成「这个值身份现在住在
 *      这里」，而键的类型取自**源表达式**（`Ident(g0)` 是 `int`），登记的对象却是
 *      **目标**（`s` 是 `short`）。于是后面同键的 `int c = g0;` 被改写成 `c = s`。
 *   2. SSA 层 `gvn`：`ValKey::Bin/Un/Select` 不带结果类型（`Load/Member/Index/Cast`
 *      带），而这份 IR 里「拷贝并转换」是把结果的类型记在 dest 上的 ——
 *      `s.1 = Add(g0.1, 0)`（结果 Short）与 `c.1 = Add(g0.1, 0)`（结果 Int）同键 ⇒
 *      `c.1` 的右式被改写成 `s.1`。
 * 同一站的第二、第三条根（本站复跑本夹具时才照出来，两形各自独立成立）：
 *   3. AST 层 `coalesce_block` 的别名表**只解一层**：`b → a → g0` 三段里每条都单独过了
 *      闸门，而删声明是整张表一起删 ⇒ `b` 被改写到 `a`，`a` 的声明却没了 —— 名字留在
 *      原地，后端只能读一个从未写入的栈槽。实测 `-O2` 下 `int g0 = 70000; int a = g0;
 *      int b = a;` 打印 `b = 32768`（本夹具的 SAME-TYPE / NARROW-KEEP 两格）。修法是把
 *      别名表一次走到链头（成环则整条放弃）。
 *   4. SSA 层把「读一枚静态对象的值」编码成 `Add(SymAddr(g), 0)` —— 形状是纯整型运算，
 *      实质是一次内存读。`val_key` 因此把它归进「可跳块复用」那一类，跨 store 复用等于
 *      把写吃掉：实测 `int g0 = g_int; g_int = 1234; int again = g_int;` 在 `-O2` 得
 *      `again = 70000`。判据：操作数里出现 `SymAddr` 的被编号运算与 `Load` 同权，只能
 *      在本块内、且中途无写时复用（`key_reads_static_data`）。
 * 复数那一族（`_Complex float` 与 `_Complex double` 的 8↔16 字节分量 stride）因此是
 * 这条轴的**症状**而不是另一条根：修前 -O2 把 `double d = cd` 的源地址换成了那个
 * `_Complex float` 局部，后端按 16 字节读一对 float ⇒ `8.00000` / `-nan`。同一症状的
 * 逐格读数由 `tests/fixtures/c/complex_inner_widening.c` 钉住（本站从 `c_xfail/` 转正）。
 *
 * 判据是双向的，缺一条就等于没判：
 *   * 正向：截断/拓宽/换复数内型之后，原值再被读一次必须还是**原值**；
 *   * kill：窄拷贝之后改写源，再读源必须是**新值**（别名式「侥幸对」会被这条照出）；
 *   * 同型拷贝仍然要正确（防止修法顺手把合法那条路一起关掉）；
 *   * 窄变量自身必须保持**它自己**被截断后的值（防止修法把方向修反）。
 * 每一格都 printf 出来，四档与 gcc stdout 逐字节对照。
 */
#include <stdio.h>

int g_int = 70000;
long g_long = 0x1122334455667788L;
unsigned g_u = 4000000000u;
double g_d = 1.5;
_Complex double g_cd = 3.7 + 2.5i;
_Complex long double g_cl = 4.7l + 5.5li;

/* ── 1. 整型：窄拷贝之后再读源 ─────────────────────────────────────────── */
static __attribute__((noinline)) void int_narrow_then_read(void)
{
  int g0 = g_int;
  short s = g0;
  int c = g0;
  printf("INT-SHORT  s=%d c=%d g0=%d\n", (int)s, c, g0);
}

static __attribute__((noinline)) void long_narrow_then_read(void)
{
  long L0 = g_long;
  int i = L0;
  long M = L0;
  printf("LONG-INT   i=%d M=%ld L0=%ld\n", i, M, L0);
}

static __attribute__((noinline)) void long_char_then_read(void)
{
  long L0 = g_long;
  char ch = L0;
  long M = L0;
  printf("LONG-CHAR  ch=%d M=%ld\n", (int)ch, M);
}

static __attribute__((noinline)) void uint_narrow_then_read(void)
{
  unsigned u0 = g_u;
  unsigned short us = u0;
  unsigned u1 = u0;
  printf("UINT-SHORT us=%u u1=%u u0=%u\n", (unsigned)us, u1, u0);
}

/* ── 2. 浮点：窄拷贝之后再读源 ─────────────────────────────────────────── */
static __attribute__((noinline)) void double_float_then_read(void)
{
  double d0 = g_d;
  float f = d0;
  double e = d0;
  printf("DBL-FLOAT  f=%.5f e=%.5f d0=%.5f\n", (double)f, e, d0);
}

/* ── 3. 复数：内型换宽度（D339 当年的读数） ─────────────────────────────── */
static __attribute__((noinline)) void complex_inner_then_read(void)
{
  _Complex double cd0 = g_cd;
  _Complex float cf = cd0;
  _Complex double cd1 = cd0;
  printf("CX-INNER   cf=%.5f,%.5f cd1=%.5f,%.5f\n",
         (double)__real__ cf, (double)__imag__ cf,
         (double)__real__ cd1, (double)__imag__ cd1);
}

static __attribute__((noinline)) void complex_ld_then_read(void)
{
  _Complex long double cl0 = g_cl;
  _Complex double cd = cl0;
  _Complex long double cl1 = cl0;
  printf("CX-LD      cd=%.5f,%.5f cl1=%.5Lf,%.5Lf\n",
         (double)__real__ cd, (double)__imag__ cd,
         (long double)__real__ cl1, (long double)__imag__ cl1);
}

/* ── 4. kill：窄拷贝之后改写源，再读源必须看到新值 ──────────────────────── */
static __attribute__((noinline)) void kill_after_narrow(void)
{
  int g0 = g_int;
  short s = g0;
  g0 = 9;
  int c = g0;
  printf("KILL       s=%d c=%d\n", (int)s, c);
}

/* ── 5. 同型拷贝仍要正确（合法那条路不能被顺手关掉） ────────────────────── */
static __attribute__((noinline)) void same_type_copy(void)
{
  int g0 = g_int;
  int a = g0;
  int b = g0;
  printf("SAME-TYPE  a=%d b=%d g0=%d\n", a, b, g0);
}

/* ── 6. 窄变量自己保持截断值（防止将修反） ──────────────────────────────── */
static __attribute__((noinline)) void narrow_keeps_its_own_value(void)
{
  int g0 = g_int;
  short s = g0;
  g_int = 1234;
  int again = g_int;
  printf("NARROW-KEEP s=%d again=%d\n", (int)s, again);
  g_int = 70000;
}

/* ── 7. 拓宽那一向：窄源 → 宽目标，之后再读窄源 ─────────────────────────── */
static __attribute__((noinline)) void widen_then_read(void)
{
  short s = 4464;
  long L = s;
  int i = s;
  printf("WIDEN      L=%ld i=%d s=%d\n", L, i, (int)s);
}

/* ── 8. 跨语句边界：窄拷贝在 if 之后（值编号的块间传播路径） ─────────────── */
static __attribute__((noinline)) void narrow_across_branch(int pick)
{
  int g0 = g_int;
  int x = pick ? 1 : 2;
  short s = g0;
  int c = g0;
  printf("BRANCH     x=%d s=%d c=%d\n", x, (int)s, c);
}

/* ── 9. 循环携带：窄拷贝在体内（跨块可用性最容易出错的地方） ─────────────── */
static __attribute__((noinline)) void narrow_in_loop(void)
{
  int sum_c = 0, sum_s = 0;
  for (int k = 0; k < 3; k++) {
    int g0 = g_int + k;
    short s = g0;
    int c = g0;
    sum_c += c;
    sum_s += (int)s;
  }
  printf("LOOP       sum_c=%d sum_s=%d\n", sum_c, sum_s);
}

int main(void)
{
  int_narrow_then_read();
  long_narrow_then_read();
  long_char_then_read();
  uint_narrow_then_read();
  double_float_then_read();
  complex_inner_then_read();
  complex_ld_then_read();
  kill_after_narrow();
  same_type_copy();
  narrow_keeps_its_own_value();
  widen_then_read();
  narrow_across_branch(1);
  narrow_across_branch(0);
  narrow_in_loop();
  return 0;
}
