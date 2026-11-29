/* D336 + D338 —— `_Complex` 交进标量，以及标量浮点值进 `long double` 对象。
   每条观察都 printf 出来，由 tests/integration/opt_ssa_gate.rs 逐档与 gcc 对照。

   本站照出来的失效面比台账登记的 D336 大得多。台账原来只写「`bool` 函数 return
   一个复数」，实测是**整条转换轴在树上没有出处**：[GCC 扩展]「复数 → 标量 = 取实部」
   （`_Complex` → `_Bool` 另按 [conv.bool] 用两个分量一起判）在交付的五个位点上
   全都缺位，每个位点各按自己的猜测取值。修复前逐枚实测（`volatile double _Complex vc`
   置 `3.7 + 2.5i`，`-O0`；下列全是 gcc 与 dcc 的真实读数，不是推断）：

     * `double d = vc;`            → **2.5**（虚部）    gcc 3.7
     * `int a = vc;`               → **-510194568**    gcc 3      （配对地址被当整数）
     * `long double l = vc;`       → **-nan**          gcc 3.7
     * `bool b = vc;`              → 对                （D332 的真值判据已覆盖）
     * `g_dbl = vc;`（全局赋值）    → **2.5**          gcc 3.7
     * `take_d(vc)`（实参）         → **2.5**          gcc 3.7
     * `bool f(void){return vc;}`  → **4207528**       gcc 0/1    （配对地址被返回）
     * `int f(void){return vc;}`   → **4207664**       gcc 3
     * `(double)vc` / `(long double)vc` / `(unsigned)vc` → `E1008` 硬错，gcc 全收
     * `(bool)vc`                  → **216**           gcc 1

   同一轮照出来、根因不同但落在**同一条通道交界**上的第二形（记为 D338）：值从 SSE/GP
   通道进 `long double` 对象时，声明初始化与局部变量赋值这两份拷贝没有换轨那一步，
   `fstp tbyte` 取的是 x87 栈上的残留：

     * `long double a = dd;`（dd 是 double）→ **-nan**  gcc 3.5
     * `long double a = 5;`                → **-nan**  gcc 5.0
     * `ldx = dd;`（局部 long double 赋值）  → **-nan**  gcc 3.5

   两条的修点各收成一份：`Codegen::complex_to_scalar_take_real`（复数 → 标量取实部，
   此后源就是内型）与 `Codegen::emit_operand_to_st0`（双通道交界的唯一入口）。

   **本夹具的形状约束**：一个函数只做**一次**分量交付。这不是随意收窄 —— 同一函数里
   对同一个复数 lvalue 做两次交付、且两次里有一次是 `long double` 目标时，`-O2/-O3`
   读垃圾（实测 `double d = vc; long double l = vc; return d * 2 + (double)l;`
   gcc 11.1 / dcc 7.4；`long double l = vc; double d = vc; return d + (double)d;`
   gcc 7.4 / dcc 数量级 1e78 的垃圾；同一对形状在 `-O0/-O1` 全对，换成两个**不同**
   复数变量也全对）。产物里坏的那两枚多出一条把**第一次交付的标量槽**当源、整体
   `rep movsb` 覆写复数带的聚合拷贝 —— 那是 -O2 重复物化的独立缺陷，登记为 **D339**。
   把 D339 的形状混进本夹具，门禁就会红在与「转换轴缺失」无关的轴上，两条判据都
   失去可核对的边界。
   复数 → 复数的内型拓宽（`_Complex long double cl = vc;` 实测 dcc 0/0 而 gcc
   3.7/2.5）同样是既有缺陷，登记为 **D340**，也不在本夹具里。

   **门禁可反证性**（本站实测两轮，不是推断）：
     * 把 `complex_to_scalar_take_real` 的发载删掉（只留类型改写）—— 本夹具 `-O0`
       的产物少 25 条「交付点从复数带重读分量」的载入（`decl_*` / `assign_*` /
       `ret_*` / `cast_*` / `split_*` / `print_all` 各点），执行值随之翻红。
       这条同时暴露了一枚**恒绿的假指纹**：只查「函数体里有没有 `movsd (%rax)`」
       在变异后仍然全绿，因为物化复数值本身的那次拷贝形态一模一样 —— 门禁因此
       改成「取帧内带地址」紧跟「按分量宽度载入」这一对指令。
     * 把 D338 那两条换轨臂（声明初始化与局部赋值）删掉 —— `decl_ld_from_dbl` /
       `assign_ld_from_dbl` 的函数体只剩尾声，`movsd %xmm0, (%rsp)` + `fldl (%rsp)`
       一并消失，执行值五形全回 `-nan`（`ld_d` / `ld_i` / `ld_f` / `as_ld_d` /
       `as_ld_i`），`ld=`（复数 → `long double`）回 `0.000000`。
       全局对象那一形不受影响 —— 它走 `emit_global_float_store` 那第三份拷贝。 */

#include <stdio.h>
#include <stdbool.h>
#include <complex.h>

volatile double _Complex vc;
volatile float _Complex vcf;
volatile long double _Complex vcl;
volatile double dd;
volatile long double g_ld;
volatile bool g_bool;
volatile int g_int;
volatile double g_dbl;

/* 1. 声明初始化：每个函数一形，目标类型 × 复数内型逐一钉住。返回目标本身，
      由 main 打印 —— 打印也保证「读回来的是那个对象」而不只是分支走对。 */
int decl_int(void) { int x = vc; return x; }
unsigned decl_us(void) { unsigned x = vc; return x; }
short decl_sh(void) { short x = vc; return x; }
double decl_dbl(void) { double x = vc; return x; }
float decl_flt_from_f(void) { float x = vcf; return x; }
double decl_dbl_from_f(void) { double x = vcf; return x; }
long double decl_ld(void) { long double x = vc; return x; }
bool decl_bool(void) { bool x = vc; return x; }
int decl_int_from_f(void) { int x = vcf; return x; }
double decl_dbl_from_l(void) { double x = vcl; return x; }
long double decl_ld_from_l(void) { long double x = vcl; return x; }
int decl_int_from_l(void) { int x = vcl; return x; }

/* 2. D338：非复数的 SSE/GP 值进 `long double` 对象，声明与赋值两份拷贝都要在。 */
long double decl_ld_from_dbl(void) { long double x = dd; return x; }
long double decl_ld_from_int(void) { long double x = 5; return x; }
long double decl_ld_from_flt(void) { volatile float tf = 1.5f; long double x = tf; return x; }
long double assign_ld_from_dbl(void) { long double x = 0; x = dd; return x; }
long double assign_ld_from_int(void) { volatile int t = 7; long double x = 0; x = t; return x; }

/* 3. 赋值到位点：全局对象与局部对象。每个函数只做一次复数交付（理由见文件头
      的形状约束 —— 同一函数里第二次交付是 D339）。 */
void assign_global_dbl(void) { g_dbl = 0; g_dbl = vc; }
void assign_global_int(void) { g_int = 0; g_int = vc; }
void assign_global_ld(void) { g_ld = 0; g_ld = vc; }
void assign_global_bool(void) { g_bool = 0; g_bool = vc; }
double assign_local(void) { double y = 0; y = vc; return y; }
int assign_local_int(void) { int y = 0; y = vc; return y; }
bool assign_local_bool(void) { bool y = 0; y = vc; return y; }

/* 4. 返回值：声明返回类型是标量而表达式是复数。 */
bool ret_bool(void) { return vc; }
bool ret_bool_from_f(void) { return vcf; }
int ret_int(void) { return vc; }
long ret_long(void) { return vc; }
double ret_dbl(void) { return vc; }
float ret_flt(void) { return vcf; }
long double ret_ld(void) { return vc; }
long double ret_ld_from_cxld(void) { return vcl; }

/* 5. 实参：形参是标量而实参是复数。 */
double take_d(double x) { return x; }
int take_i(int x) { return x; }
long double take_l(long double x) { return x; }
bool take_b(bool x) { return x; }

/* 6. 显式转换：gcc 全部接受（复数 → 指针除外 —— gcc 也报
      “cannot convert to a pointer type”，那一形留在夹具外）。 */
int cast_int(void) { return (int)vc; }
unsigned cast_us(void) { return (unsigned)vc; }
double cast_dbl(void) { return (double)vc; }
long double cast_ld(void) { return (long double)vc; }
bool cast_bool(void) { return (bool)vc; }
int cast_int_from_f(void) { return (int)vcf; }
double cast_dbl_from_f(void) { return (double)vcf; }
long double cast_ld_from_l(void) { return (long double)vcl; }

/* 7. `bool` 与「取实部」两条判据的分岔：虚部非零而实部为零时，
      标量目标必须给 0，`bool` 目标必须给真。 */
int split_int(void) { return (int)vc; }
bool split_bool(void) { return vc; }

void print_all(const char *tag)
{
  printf("%s DECL i=%d u=%u sh=%d d=%f f=%f df=%f ld=%.6Lf b=%d i_f=%d\n",
         tag, decl_int(), decl_us(), decl_sh(), decl_dbl(), decl_flt_from_f(),
         decl_dbl_from_f(), decl_ld(), (int)decl_bool(), decl_int_from_f());
  printf("%s DECL_L d=%f ld=%.6Lf i=%d\n", tag, decl_dbl_from_l(),
         decl_ld_from_l(), decl_int_from_l());
  printf("%s D338 ld_d=%.6Lf ld_i=%.6Lf ld_f=%.6Lf as_ld_d=%.6Lf as_ld_i=%.6Lf\n",
         tag, decl_ld_from_dbl(), decl_ld_from_int(), decl_ld_from_flt(),
         assign_ld_from_dbl(), assign_ld_from_int());
  assign_global_dbl();
  assign_global_int();
  assign_global_ld();
  assign_global_bool();
  printf("%s ASSIGN_G d=%f i=%d ld=%.6Lf b=%d | ASSIGN_L d=%f i=%d b=%d\n",
         tag, g_dbl, g_int, g_ld, (int)g_bool, assign_local(), assign_local_int(),
         (int)assign_local_bool());
  printf("%s RET b=%d bf=%d i=%d l=%ld d=%f f=%f ld=%.6Lf lcl=%.6Lf\n",
         tag, (int)ret_bool(), (int)ret_bool_from_f(), ret_int(), ret_long(),
         ret_dbl(), ret_flt(), ret_ld(), ret_ld_from_cxld());
  printf("%s ARG d=%f i=%d l=%.6Lf b=%d | ARG_f d=%f i=%d\n",
         tag, take_d(vc), take_i(vc), take_l(vc), (int)take_b(vc),
         take_d(vcf), take_i(vcf));
  printf("%s CAST i=%d u=%u d=%f ld=%.6Lf b=%d | i_f=%d d_f=%f ld_l=%.6Lf\n",
         tag, cast_int(), cast_us(), cast_dbl(), cast_ld(), (int)cast_bool(),
         cast_int_from_f(), cast_dbl_from_f(), cast_ld_from_l());
  printf("%s SPLIT i=%d b=%d\n", tag, split_int(), (int)split_bool());
}

int main(void)
{
  dd = 3.5;
  /* 第一组：实部虚部都非零。 */
  vc = 3.7 + 2.5i;
  vcf = 1.25f + 9.5fi;
  vcl = 8.5L + 4.0Li;
  print_all("A");
  /* 第二组：只有虚部非零 —— 「取实部」的全部标量形必须变 0，而 `bool` 必须仍为真。
     这一组是「实部 vs 虚部」的方向盘：修前 `double d = vc` 读的正是虚部，
     只看第一组值时它恰好也是非零，必须换值才照得出。 */
  vc = 0.0 + 2.5i;
  vcf = 0.0f + 9.5fi;
  vcl = 0.0L + 4.0Li;
  dd = -0.25;
  print_all("B");
  /* 第三组：两个分量都是零 —— 真值方向的反侧，防「恒真」。 */
  vc = 0.0 + 0.0i;
  vcf = 0.0f + 0.0fi;
  vcl = 0.0L + 0.0Li;
  print_all("C");
  /* 第四组：负实部 + 负虚部，截断方向（向零）与符号都要对上。 */
  vc = -0.25 - 7.0i;
  vcf = -1.5f + -2.5fi;
  vcl = -3.5L + -1.0Li;
  print_all("D");
  return 0;
}
