/* D319 —— 右操作数暂存号取不到时的两条退路。
   判据全部 printf 出来, 与 gcc 逐字节对照 (tests/integration/opt_ssa_gate.rs)。

   为什么这份夹具长这样: 二元运算的右操作数需要一个「此刻没人握着」的寄存器。
   候选表就是分配器的延伸池 {r8, r9} —— 同一批号也能当变量的家。把这两个号都用
   文件作用域 `register asm` 钉住之后, 取号器必然返 None, 剩下的就只由**左操作数
   停在哪儿**决定走哪条退路:
     * 停在 callee-saved 寄存器里  → dst 那份是死副本, 右操作数直接用它 (dead-dst);
     * 停在帧槽里 (池被更深的左操作数占满) → 借 %rcx 装右操作数, push/pop 保住它 (borrow-rcx)。
   两条退路都不向 callee-saved 池发号 —— 这正是本站修掉的第二个缺陷: 旧的兜底
   `alloc_temp()` 发出去的号从不归还, 池每漏一次就少一格, 爬到 00001111 之后
   连它也返 None, 于是 `-O2` 编 libiberty md5.c/sha1.c 全死在 E1135。

   `index_and_ptrdiff` 那一组不是陪跑: 除法族 (`/`、`%`、ptr-ptr 的商) 把被除数钉在
   `%rax`、把符号扩展的高半钉在 `%rdx`, 所以「拿 dst 那份死副本当右操作数」这条退路
   对 `dst == 0/2` 必须先让位给 `%rcx`。这条判据就是本夹具抓出来的 —— 第一版让
   `dst == 0` 走了 dead-dst, `&arr[i+9] - &arr[i+1]` 于是算成 `x / x` (8 变 1)。
   下面每个函数都故意把运算种类铺开: 加减乘除/模/位运算/移位/比较都要走一遍
   `binop`, 而 borrow-rcx 改变的正是这些臂的操作数寄存器 (移位计数必须落在 %cl,
   idiv 的除数、指针下标的 scale、ptr-ptr 的商都借用同一个号)。
   全局寄存器变量只**钉号**, 程序从不读它们, 所以读数与两个编译器都无关。 */

#include <stdio.h>

register long pin_r8 asm ("r8");
/* pin_r9 故意**不**钉: 候选表要留一个空闲号, 浅嵌套那批取号失败才有东西可落 ——
   两个候选都钉住时每条退路都会退成 borrow-rcx, dead-dst 那条就永远不被执行。 */

static long arr[24];
static long gv;

/* 退路一 (dead-dst): 一层嵌套, 池里还有空闲号。
   空 asm 的作用只是让帧规划为本函数预留整池（`compute_callee_plan`：含 asm ⇒
   0x0F），否则没有变量家的函数连一个「空闲池号」都不会被规划出来，这条退路
   在夹具里根本走不到。asm 本身不改任何值。 */
long shallow_sum (long k, long m)
{
  __asm__ volatile ("" ::: "memory");
  return k + (k * 3 + (k - 1) * (k + 2) + ((k ^ 5) * (m + 7)));
}

/* 退路二 (borrow-rcx): 深右嵌套把池占满, 并把每种整数运算都放进借用窗口里。 */
long deep_mix (long k, long m)
{
  __asm__ volatile ("" ::: "memory");
  long p = k | (m & (k + (m << 2) + (k >> (m & 7))));
  long q = (p % (k | 1)) + (p / (m | 1));
  long r = (p & 0xFFFF) | (q ^ (p - q));
  return k + (m * 2 + (r - (p + (q * 3 + (r ^ (k + (m - p)))))));
}

/* 同一条退路上还要覆盖: 数组下标的 scale (imul 右操作数) 与 ptr-ptr 的商 (idiv)。 */
long index_and_ptrdiff (long i)
{
  long base = i & 3;
  long scaled = arr[base + 5] + arr[(base << 1) & 7] * (base + 3);
  long diff = &arr[base + 9] - &arr[base + 1];
  return scaled + diff * 7 + (scaled > diff) + (diff <= base);
}

int main (void)
{
  long k, m;
  long acc_s = 0, acc_d = 0, acc_i = 0;
  for (k = 1; k <= 6; k++)
    {
      for (m = -3; m <= 3; m++)
        {
          long s = shallow_sum (k, m);
          long d = deep_mix (k * 5 + m, m * 3 + 1);
          long i = index_and_ptrdiff (k + m);
          acc_s += s;
          acc_d += d;
          acc_i += i;
          if ((k == 2 && m == -1) || (k == 5 && m == 3))
            printf ("k=%ld m=%ld shallow=%ld deep=%ld idx=%ld\n", k, m, s, d, i);
        }
    }
  printf ("acc shallow=%ld deep=%ld idx=%ld\n", acc_s, acc_d, acc_i);
  /* 非零退出码会被当成运行失败, 所以这里只把累加和折成 0。 */
  gv = acc_s + acc_d + acc_i;
  return (int) (gv % 1 == 0 ? 0 : 1);
}
