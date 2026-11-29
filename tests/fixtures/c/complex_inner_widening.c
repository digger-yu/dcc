/* **本站转正（D346）** —— 这枚夹具曾是 `c_xfail/` 里的档案件：D340 站修掉复数内型转换
   整族之后，它 `-O0`/`-O1` 全绿而 `-O2`/`-O3` 残 4 行（`DECL D 8.00000 8.00000` /
   `DECL L -nan …`），那 4 行登记为 **D339**「同一个复数 lvalue 被交付两次」。

   D346 站把这条残量闭合了，取证同时否掉了「后端重复交付」那个定性：真正失守的是
   **-O2 值编号把「窄交付之后的目的变量」当成源值的住址**（`_Complex float cf = cd0;`
   那次换内型的拷贝被登记成「`cd0` 的值现在住在 `cf`」，第二次交付于是按 16 字节的
   `double` stride 去读那对 `float` ⇒ `8.00000` / `-nan`）。判据是值身份必须带上
   「结果表示」这一轴，AST 层与 SSA 层各一份，见
   `tests/fixtures/c/gvn_narrowing_copy.c`（同根的整型/浮点形状 + 两条相邻的值身份缺陷）。
   四档现已逐行与 gcc 全等。

   下面这张表是 **D340 修前** 的读数，原样保留（它是「哪些格子当初怎么错」的证据）：

   重跑口径：

     for L in 0 1 2 3; do
       gcc -std=gnu11 -O$L -w -o /tmp/g$L tests/fixtures/c/complex_inner_widening.c && /tmp/g$L > /tmp/g$L.txt
       DCC_NO_PARALLEL=1 nice -n 19 target/release/dcc -std=gnu11 -O$L -o /tmp/d$L \
           tests/fixtures/c/complex_inner_widening.c && /tmp/d$L > /tmp/d$L.txt
       diff /tmp/g$L.txt /tmp/d$L.txt
     done

   `-O0` 的实测（修前；左 gcc，右 dcc）：

   | 交付位点 · 内型格 | gcc | dcc |
   |---|---|---|
   | 声明初值 同内型（`ff`/`dd`/`ll`） | 1.5 2.5 / 3.7 2.5 / 4.7 5.5 | **全对** |
   | 声明初值 `double` ← `float` | 3.70000 2.50000 | `-0.00000 2.50000`（实部丢） |
   | 声明初值 `float` ← `double` | 3.7 2.5 | **对** |
   | 声明初值 `long double` ← `float`/`double` | 4.7 5.5 / 3.7 2.5 | `-0.00000 -0.00000` |
   | 声明初值 `float` ← `long double` | 4.7 5.5 | `1.5 -0`（实部来自别的槽） |
   | 声明初值 `double` ← `long double` | 4.70000 5.50000 | `-0.00000 -0.00000` |
   | 赋值 `double` ← `float` | 1.50000 2.50000 | `0.00000 2.50000` |
   | 赋值 `float`/`double` ← `long double` | 4.7 5.5 / 4.70000 5.50000 | `1.432405e-16 1.432405e-16` / `0.00000 0.00000` |
   | 显式 cast `(long double) ← double` | 3.70000 2.50000 | `-nan nan` |
   | 显式 cast `(double) ← long double` | 4.70000 5.50000 | `0.00000 0.00000` |
   | 整型内型目标 `(int) ← long double` | 4 5 | `0 0` |
   | 返回值 `(double) ← long double` | 4.70000 5.50000 | `0.00000 0.00000` |

   另一条**独立轴**（不混进本夹具）：登记为 D344 的那枚 `rc=139`。它的形状后来被复测
   否掉 —— `_Complex int` 源初值形 12 个变体 × 四档全对，真正的崩形是**显式**
   scalar → `_Complex`（`(__complex__ T) x` 整条没有臂）与它的反向 `int x = (__complex__ int)3;`，
   两形现均由 `complex_inner_matrix.c` 的 SCALAR-* / BACK-* 九格钉住。

   ## 本站试过的一条修法（已回退，记在这里省得下一个人重走）

   把 `src/codegen/x86_64/emit/expr/aggregate.rs` 的 `int_cx_src` 臂从「整数内型源 →
   float/double 目标」一般化成「内型不同的任何 `Complex` 源 → 浮点目标」：分量按**源**
   stride 读、按**目标** stride 写，换轨交 `emit_scalar_to_xmm0_if_needed_ty`，staged
   目标补 `fstpt tbyte [rcx+disp]`。**实测不通过** —— -O0 下 24 行仍有 10+ 行不对，并出现
   `-12410217…0208.00000` 这种数量级的新垃圾。反汇编（`objdump -d -M att`）照出两条根由：

   1. 「源那对分量在哪」在这一臂里有两种互不相容的约定 —— lvalue 源的对象自己就是源，
      rvalue 源由 `gen_expr` 落进复数结果带（`complex_result_off`）。照旧写法读带，
      对 `_Complex double dl = cl;`（源是变量）读到的是邻槽垃圾。
   2. `emit_scalar_to_xmm0_if_needed_ty(LongDouble, Double)` 在**分量**粒度上发的不是
      「换轨到 xmm0」，而是 80-bit 的 `fstpt` 落槽 —— 于是「目标 double 槽」里躺着一个
      x87 值，后续 `movsd` 读回的就是垃圾。

   所以这一族要修，得先把「复数那对分量的**地址 + stride** 从哪来」和「x87↔SSE 换轨在
   分量粒度上的入口」这两条约定各收成一份真源，而不是在 `gen_aggregate_assign_to` 中间
   再加一条臂。这与 **D339**（同一函数里两次交付复数 lvalue 在 -O2/-O3 读垃圾）是同一地盘
   的两半，宜并成一站做。

   ── 以下为原夹具说明（D340 起点描述与形状约束，仍然有效）─────────────────

   起点（台账登记的描述）：`_Complex long double cl = vc;` 交 0/0。取证后形状
   比那句**更宽也更具体**：方向要反过来读（拓宽那一形在「单条声明初值 + 就地打印」
   下是对的，收窄与 x87 侧才是普遍失效面）。内型只在浮点族里换宽度时，复数对的
   **元素宽度**跟着变（8↔16 字节），而 D336 那一站的交付出口只按「源是复数」认过
   一遍门；这一族的失效面正是那条门之后的「按内型逐分量换算 + 落进目标宽度的对」。 */

#include <stdio.h>

_Complex float cs = 1.5f + 2.5fi;
_Complex double cd = 3.7 + 2.5i;
_Complex long double cl = 4.7l + 5.5li;

/* 整型内型只做「目标」用（源是 `_Complex int` 的那条轴会崩，见 D344）。 */
_Complex int ci_d;
_Complex int ci_l;

static __attribute__((noinline)) void show_f(const char *tag, _Complex float v)
{
  printf("%s F %.7g %.7g\n", tag, (double)__real__ v, (double)__imag__ v);
}

static __attribute__((noinline)) void show_d(const char *tag, _Complex double v)
{
  printf("%s D %.5f %.5f\n", tag, (double)__real__ v, (double)__imag__ v);
}

static __attribute__((noinline)) void show_l(const char *tag, _Complex long double v)
{
  printf("%s L %.5Lf %.5Lf\n", tag, (long double)__real__ v, (long double)__imag__ v);
}

/* 返回值位点：函数声明的返回内型与被 return 的表达式内型不同。 */
static __attribute__((noinline)) _Complex double ret_dl(void) { return cl; }
static __attribute__((noinline)) _Complex float ret_fd(void) { return cd; }

int main(void)
{
  /* 声明初值位点：目标内型 float。 */
  _Complex float ff = cs;
  _Complex float fd = cd;
  _Complex float fl = cl;
  /* 声明初值位点：目标内型 double。 */
  _Complex double df = cs;
  _Complex double dd = cd;
  _Complex double dl = cl;
  /* 声明初值位点：目标内型 long double。 */
  _Complex long double lf = cs;
  _Complex long double ld = cd;
  _Complex long double ll = cl;

  show_f("DECL", ff);
  show_d("DECL", fd);
  show_l("DECL", fl);
  show_f("DECL", df);
  show_d("DECL", dd);
  show_l("DECL", dl);
  show_f("DECL", lf);
  show_d("DECL", ld);
  show_l("DECL", ll);

  /* 赋值位点：同一张 3×3，走另一个交付出口。 */
  _Complex float af;
  _Complex double ad;
  _Complex long double al;
  af = cs;
  show_f("ASSIGN", af);
  af = cd;
  show_f("ASSIGN", af);
  af = cl;
  show_f("ASSIGN", af);
  ad = cs;
  show_d("ASSIGN", ad);
  ad = cd;
  show_d("ASSIGN", ad);
  ad = cl;
  show_d("ASSIGN", ad);
  al = cs;
  show_l("ASSIGN", al);
  al = cd;
  show_l("ASSIGN", al);
  al = cl;
  show_l("ASSIGN", al);

  /* 显式 cast 位点（`( _Complex T)` 形式）：与声明初值同一条门，但走 Cast 节点。 */
  show_d("CAST", (_Complex double)cl);
  show_f("CAST", (_Complex float)cd);
  show_l("CAST", (_Complex long double)cd);

  /* 整型作目标内型：分量按 [conv.fpint] 逐分量截断。 */
  ci_d = (_Complex int)cd;
  printf("INT-D %d %d\n", (int)__real__ ci_d, (int)__imag__ ci_d);
  ci_l = (_Complex int)cl;
  printf("INT-L %d %d\n", (int)__real__ ci_l, (int)__imag__ ci_l);

  /* 返回值位点。 */
  show_d("RET", ret_dl());
  show_f("RET", ret_fd());
  return 0;
}
