/* D332 —— C 后端 `[conv.bool]` 的**消费位点**全家。
   每条观察都 printf 出来, 由 tests/integration/opt_ssa_gate.rs 逐档与 gcc 对照。

   为什么需要这么大一份夹具: 本站修的不是「一处少个转换」, 而是「真值判据有若干份拷贝,
   每份都假设值在通用寄存器里」。C 后端里「一个值要按目标类型交付」有五个位点
   (声明初始化 × 3 份拷贝 / 赋值 / return / 实参), 「一个值要变成真假」有六个
   (if / while / do / for / `?:` / `&&` `||` `!`)。它们过去各自写判据, 于是:

     * `volatile double vd = 0.0; if (vd)` → 真  (产物: `movsd …,%xmm0` 之后
       `testq %rax,%rax` —— 比较的对象与 vd 毫无关系, 是上一条指令留在 rax 里的残值)
     * `bool a = 3.5;` → 3, `bool b = 5;` → 5, `bool c = p;` → 指针低字节
     * `bool f(void){ return 3.5; }` → 3, `return 0.0L` → 真
     * `vd ? 11 : 12` → 11, `(int)(vd && x)` → 1, `(int)!vd` → 0

   现在判据只有一份: `Codegen::emit_truth_flags_in`（「与同类型的零不相等」, 通道由
   它自己认: GP / `xmm0` / x87 `st(0)` / 复数内存对 / `rax:rdx`）与
   `Codegen::convert_implicit_value_in_reg`（交付到 bool 目标时复用同一份判据）。
   本夹具因此要**同时**踩到这些通道, 否则测的是不会跑的分支。

   两处相邻缺口**不在**本夹具里 (各自已单独登记, 混进来会让门禁红在无关的缺陷上):
     * D336: 复数 → 标量的整条轴 (`return (double)vc;` / `int i = vc;` / `vc` 作实参)。
       复数交付到 `bool` 用的是**两个分量**一起判 (与标量源的「取实部」不同一条规则),
       已由 `tests/fixtures/c/complex_to_scalar_delivery.c` 钉住。
     * D339: 同一个函数里对同一个复数 lvalue 做两次**标量交付**时 `-O2/-O3` 读垃圾。
       同一形状在真值语境下 (`vc && vc`) 是对的 (四档实测与 gcc 全等), 本夹具保留那一形。
   复数的真值判定本身在 `if` / `?:` / `!` / `&&` / `||` / 声明交付六条路上都要踩:
   `&&` / `||` 那一形原为 `E1008 unsupported complex operation AndAnd` 硬错
   (IR 的允许表把逻辑运算当算术运算拒了, 而判据早就认识复数), 由 **D337** 放开。 */

#include <stdio.h>
#include <stdbool.h>
#include <complex.h>

/* 值从外部来, 不给优化器折叠条件的机会 —— 上一版台账把「语句级条件已正确」记成事实,
   就是因为探针用的是可折叠的常量局部。 */
volatile double vd;
volatile long double vl;
volatile int vi;
volatile _Complex double vc;
static int arr[8];

double getd(void)
{
  return vd;
}

/* 1. 语句级条件: if / while / do / for, 分别踩 GP、SSE、x87、复数四条通道。 */
void stmt_conditions(void)
{
  int n = 0;
  if (getd())
    printf("IF-call-T\n");
  else
    printf("IF-call-F\n");
  if (vd)
    printf("IF-double-T\n");
  else
    printf("IF-double-F\n");
  if (vi)
    printf("IF-int-T\n");
  else
    printf("IF-int-F\n");
  if (vl)
    printf("IF-ld-T\n");
  else
    printf("IF-ld-F\n");
  if (vc)
    printf("IF-complex-T\n");
  else
    printf("IF-complex-F\n");
  n = 0;
  while (vd)
    {
      if (++n > 2)
        break;
    }
  printf("WHILE-double=%d\n", n);
  n = 0;
  do
    {
      if (++n > 2)
        break;
    }
  while (vl);
  printf("DO-ld=%d\n", n);
  n = 0;
  for (int i = 0; i < 2 && vd; i++)
    n += 100;
  printf("FOR-and-cond=%d\n", n);
}

/* 2. 表达式位置的真值: 三目 / && / || / ! */
void expr_truth(void)
{
  printf("TERNARY=%d %d %d %d\n", vd ? 11 : 12, vl ? 11 : 12, vc ? 11 : 12, vi ? 11 : 12);
  printf("LOGIC=%d %d %d %d\n",
         (int)(vd && vi),
         (int)(vi && vd),
         (int)(vd || vi),
         (int)(vl || vi));
  /* D337：复数作 `&&` / `||` 的操作数。判据与上面四形共用同一份
     （`emit_truth_flags_in` 的 `Complex` 臂 —— 两个分量一起判），缺的从来不是算法而是
     IR 那张允许表把 `AndAnd` / `OrOr` 当成算术运算拒了：`vi && vc` 发
     `E1008 unsupported complex operation AndAnd`，而 gcc 给 1。左/右操作数两个位置
     都要在：短路跳过的那一侧与被求值的那一侧走的是不同的求值位置。
     `vc && vc` 是同一份复数在同一个函数里被求值两次 —— 这一形在**真值**语境下是对的
     （四档实测与 gcc 全等），标量交付语境下的同一形状是另一枚缺陷 **D339**。 */
  printf("LOGIC-complex=%d %d %d %d\n",
         (int)(vi && vc),
         (int)(vc && vi),
         (int)(vc || vi),
         (int)(vc && vc));
  printf("NOT=%d %d %d %d\n", (int)!vd, (int)!vl, (int)!vc, (int)!vi);
  printf("AND-chain=%d\n", (int)(vi && vd && vl));
}

/* 3. 交付到 bool 目标的四个位点: 声明 / 赋值 / return / 实参。 */
bool ret_double(void)
{
  return vd;
}
bool ret_ld(void)
{
  return vl;
}
bool ret_int(void)
{
  return vi;
}
bool ret_ptr(void)
{
  return arr + 3;
}
int consume(bool b)
{
  return (int)b; /* 打印形参**自己** —— 只看分支会把 3 读成「真」而蒙过去 */
}

void delivery(void)
{
  bool a = vd, b = vi, c = arr - 7, e = vl, f = 0.0, g = -1;
  printf("DECL=%d %d %d %d %d %d\n", (int)a, (int)b, (int)c, (int)e, (int)f, (int)g);
  bool z = false;
  z = vi;
  printf("ASSIGN-int=%d\n", (int)z);
  z = 0;
  z = vd;
  printf("ASSIGN-double=%d\n", (int)z);
  printf("RETURN=%d %d %d %d\n", ret_double(), ret_ld(), ret_int(), ret_ptr());
  printf("ARG=%d %d %d\n", consume(vd), consume(vi), consume(0));
  /* 顶层声明与内层块声明过去走两份不同的拷贝, 两形都要在。 */
  if (vi >= 0)
    {
      bool inner = vd;
      printf("DECL-inner=%d\n", (int)inner);
    }
}

/* 4. 64 位整数 / 指针条件的宽度口径。
   真值判据按**类型宽度**选 test 的尺寸：`long`/指针必须 `test %rax,%rax`，`int` 及
   更窄必须 `test %eax,%eax`。方向不对称 —— 把 64 位类型按 32 位判，`0x1_0000_0000`
   这种「高半非零、低 32 位为零」的值会被读成假（C 说它非零 ⇒ 真）；反过来把 `int`
   按 64 位判，会读到上一条 64 位运算留在高半的残值而把假读成真。下面两形各钉一边,
   并在真假两个方向上各跑一次。 */
volatile long vli;
volatile void *vp;

void wide_conditions(void)
{
  if (vli)
    printf("IF-long-T\n");
  else
    printf("IF-long-F\n");
  if (vp)
    printf("IF-ptr-T\n");
  else
    printf("IF-ptr-F\n");
  printf("LOGIC-long=%d %d %d\n", (int)(vli && 1), (int)(vli || 0), (int)!vli);
  printf("TERNARY-ptr=%d %d\n", vp ? 21 : 22, (int)(!vp));
  while (vli)
    {
      printf("WHILE-long-once\n");
      vp = 0; /* 让它只转一圈, 且第二圈的退出条件也走 long 判据 */
      break;
    }
}

/* 宽度口径的可寻址证据: 下面两个函数**不被调用**（不产生任何输出行），存在的唯一
   理由是让门禁能在各自的名字下逐函数检查 `test` 的尺寸 —— 同一份判据、两种类型宽度,
   混在一个大函数里就分不出哪条 test 属于哪个类型。 */
volatile int w_int;
volatile long w_long;

void width_probe_int(void)
{
  if (w_int)
    printf("WI\n");
}

void width_probe_long(void)
{
  if (w_long)
    printf("WL\n");
}

/* 5. 交付顺序的口径: 绝对值小于 1 的**非零**浮点。
   上一版本站把 `[conv.bool]` 记成「已修完」，用的值全是 |v| ≥ 1（3.5 / 0.0 / -1）——
   那些值「先截断再判」和「直接判」答案相同，于是赋值形的错被完全盖住：
   `dispatch.rs` 与 `convert_assign_rhs_in_reg` 的浮点→整型臂把 `bool` 也算作整型
   （`is_integer_type(Type::Bool)` 为真），先做 [conv.fpint] 截断，真值判据再读那个
   截断结果。实测（`-O0` 与 `-O2` 同，声明形一直是对的，因为它直接进
   `convert_implicit_value_in_reg`）：
     `bool z; z = 0.4;`            dcc 0 / gcc 1   (float / double / long double 三形同错)
     `bool z; printf("%d", (int)(z = 0.4));`  dcc 0 / gcc 1
   口径: 交付到 `bool` 目标**只问源类型**，中间不许有任何截断。
   可反证性（实测，不是推断）：
     * 修前读数（`reduce_assign_value_to_lvalue` 还不知道源类型、按左值类型在 GP
       里再判一次的那一版）：`a = 0.4` 三形全错 —— double / float / long double
       源各得 0，局部变量源 `a = loc`（0.4）也得 0，gcc 四形全是 1。夹具里
       `ASSIGN-double` 那一形（`vd = 3.5` / `0.0`）修前就是绿的：|v| ≥ 1 时
       「先截断再判」与「直接判」答案相同，**换值才照得出** —— 上一版台账把
       `[conv.bool]` 记成修完，正是栽在这组值上。
     * 变异实验：只把 `!matches!(l_ty, Type::Bool)` 那条守卫删掉（保留 `rty` 参数
       的传递），翻红的**只有** `FRAC-assign-ld` —— 因为 [conv.fpint] 对
       `long double` 源要先 `emit_x87_to_xmm0` 把 `st(0)` 弹掉，真值判据随后读到的
       是空栈；而 double/float 源留在 `xmm0` 里没被消费，侥幸还对。
       两条修点缺一各错一形，所以两边都要钉。 */
volatile double vsd;
volatile float vsf;
volatile long double vsl;

bool ret_frac(void)
{
  return vsd;
}

void fractional_truth(void)
{
  bool z;
  z = true;
  z = vsd;
  printf("FRAC-assign-double=%d\n", (int)z);
  z = true;
  z = vsf;
  printf("FRAC-assign-float=%d\n", (int)z);
  z = true;
  z = vsl;
  printf("FRAC-assign-ld=%d\n", (int)z);
  printf("FRAC-assign-expr=%d\n", (int)(z = vsf));
  z = true;
  z = -0.0;
  printf("FRAC-assign-negzero=%d\n", (int)z);
  {
    bool b = vsd;
    printf("FRAC-decl-double=%d\n", (int)b);
  }
  printf("FRAC-arg=%d\n", consume(vsf));
  printf("FRAC-return=%d\n", (int)ret_frac());
  printf("FRAC-cond=%d\n", vsl ? 31 : 32);
}

int main(void)
{
  vd = 3.5;
  vl = 0.0L;
  vi = 5;
  vc = 0.0 + 0.0i;
  /* 「非零但小于 1」的一组: 只有「不先截断」才可能对。 */
  vsd = 0.4;
  vsf = 0.4f;
  vsl = 0.4L;
  /* 高半非零、低 32 位为零: 只有按 64 位判才可能对。 */
  vli = 0x100000000L;
  vp = (void *)0x100000000L;
  stmt_conditions();
  expr_truth();
  delivery();
  wide_conditions();
  fractional_truth();
  /* 换一组值再跑一遍: 判据必须在「真/假」两个方向上都对, 单向绿不算绿。 */
  vd = 0.0;
  vl = 2.0L;
  vi = 0;
  vc = 1.0 + 0.0i;
  vli = 0;
  vp = 0;
  vsd = -0.0;
  vsf = 0.0f;
  vsl = 0.0L;
  stmt_conditions();
  expr_truth();
  delivery();
  wide_conditions();
  fractional_truth();
  return 0;
}
