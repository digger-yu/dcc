// D88: 后置自增/自减的**值**是修改前的旧值 ([expr.post.inc]/1: 结果类型是操作数
// 类型, 值为旧值)，而它所在的**循环条件**必须先于本次比较完成修改的副作用。
// 两个独立缺陷合在本夹具里锁死：
//   * D88a (`src/cpp/lower_ir.rs::lower_incdec_local`)：旧值先存进一个临时量,
//     再算新值。此前用 `fresh_var(&name)` 的版本重绑定 + `post = old + 0`，而
//     `ssa::rebuild_block` 的两条规则会把这条临时量**内联**到使用点 (同 base
//     版本坍缩 + 单次使用内联)：读时机因此从「自增前」被搬到「自增后」——
//     实测 C++ 侧 `int a = j++;` 得 1 (旧值被自增后的值覆盖)，C 侧同源码得 0。
//     修法是让冻结点有**两个使用者** (新值 + 后置旧值) → `use_count <= 1` 不成立
//     → 不可内联，定义作为一条真语句留在原地 (与已拿对的静态存储支同构)。
//   * D88b (`src/ssa.rs::rebuild_cycle`)：节点头块的普通指令只在 `cond_expr`
//     提不出来时才发射；能提出条件时**整体丢弃**。C++ 前端把带副作用的条件求值
//     整个放在头块 (C 前端不会)，于是 `while (j++ < 3) {...}` 的自增连同比较一起
//     消失 (实测挂死)，`while ((i = i + 1) < 3) {...}` 的赋值消失 (挂死)，
//     `while (*s++)` 读到从未赋值的局部 (段错误)。修法是把物化下来的头块指令
//     按序折成**逗号表达式前缀**接在条件之前 (`fold_cond_prefix`)：与「按序执行
//     头块指令再判条件」逐字等价，`continue` 会重跑前缀 (见 s21)。
//
// 判据全部是逐值：这两处错了都不报错，只是数值不同或循环不终止。
//
// 刻意不覆盖的正交缺口（放开只会把干净拒绝升级成静默错值）：
//   * `buf[i]++` / `*p++ `作**自增对象**(`(*p)++`) / `++buf[i]`：报
//     `increment/decrement of non-local object` = §0.3 D92；
//   * `buf[i++] += 5`：复合赋值把左侧降两遍 ([expr.ass]/6 要求只求值一次)，
//     读与写因此落在不同元素上 = §0.3 D91；
//   * `char s[] = "abc"` 之后解引用：局部字符数组的字符串字面量初始化在 C++
//     原生管线被静默丢弃 = §0.3 D90 —— 本夹具因此只用**全局** int 数组做
//     `while (*p++)` 的哨兵表，不用局部字符数组。
#include <cstdio>

struct S
{
  int v;
  int w;
};

int buf[8];
int gcnt;
S objs[4];
int seq[6] = { 1, 2, 3, 4, 5, 0 };

int &
sub (int i)
{
  return buf[i];
}

void
fill ()
{
  for (int k = 0; k < 8; k++)
    buf[k] = 100 + k;
  objs[0].v = 3;
  objs[0].w = 4;
}

// 1) 下标 + 后置自增 (自增在体内, 条件干净)。
int
s1 ()
{
  fill ();
  int i = 0;
  while (i < 5)
    buf[i++] = 7;
  return buf[0] * 1000 + buf[1] * 10 + i;
}

// 2) `total += *p++` (指针后置自增, 体在循环里)。
int
s2 ()
{
  fill ();
  int *p = buf;
  int t = 0;
  while (p < buf + 3)
    t += *p++;
  return t * 10 + (int)(p - buf);
}

// 3) D88a + D88b 核心: 自增就在条件里。
int
s3 (int *post_j)
{
  int j = 0;
  int s = 0;
  while (j++ < 3)
    s += j;
  *post_j = j;
  return s;
}

// 4) 条件里是带副作用的赋值 (纯 D88b)。
int
s4 (int *out_i)
{
  int i2 = 0;
  int a = 0;
  while ((i2 = i2 + 1) < 4)
    a += i2;
  *out_i = i2;
  return a;
}

// 5) `while (*p++)` —— 条件的值必须是指针**自增前**指向的元素。
int
s5 (int *out_last, int *out_steps)
{
  int *p = seq;
  int c = 0;
  int last = 0;
  while (*p++)
    {
      c++;
      last = *(p - 1);
    }
  *out_last = last;
  *out_steps = (int)(p - seq);
  return c;
}

// 6) 后置自减在条件里。
int
s6 (int *out_n)
{
  int n = 4;
  int d = 0;
  while (n-- > 0)
    d += n;
  *out_n = n;
  return d;
}

// 7) 前置自增在条件里 (对照: 前置用新值)。
int
s7 (int *out_i)
{
  int i3 = 0;
  int sq = 0;
  while (++i3 < 5)
    sq += i3 * i3;
  *out_i = i3;
  return sq;
}

// 8) 冻结点双引用: 旧值与新值都要读 (同一变量连着两次后置自增)。
int
s8 (int *out_j)
{
  int j2 = 10;
  int A = j2++;
  int B = ++j2;
  *out_j = j2;
  return A * 100 + B;
}

// 9) 后置自增参与表达式 (旧值进乘法, 新值留变量)。
int
s9 (int *out_i)
{
  int i4 = 3;
  int x = i4++ * 2;
  *out_i = i4;
  return x;
}

// 10) 全局变量的后置自增在条件里 (走静态存储支, 与新写的局部支必须同值)。
int
s10 (int *out_g)
{
  gcnt = 0;
  int ga = 0;
  while (gcnt++ < 3)
    ga += gcnt;
  *out_g = gcnt;
  return ga;
}

// 11) for 的增量表达式。
int
s11 ()
{
  int o = 0;
  for (o = 0; o < 4; o++)
    ;
  return o;
}

// 12) 指针前置自减后解引用。
int
s12 (int *out_off)
{
  fill ();
  int *q = buf + 3;
  q--;
  *out_off = (int)(q - buf);
  return *q;
}

// 13) 成员的自增自减 (对象是全局类的成员)。
int
s13 ()
{
  fill ();
  int old3 = objs[0].v++;
  return old3 * 100 + objs[0].v;
}

// 14) 条件里读下标 + 体内自增下标 (对照 1: 条件无副作用)。
int
s14 (int *out_c)
{
  fill ();
  int c = 0;
  int i6 = 0;
  while (buf[i6] < 105)
    {
      i6++;
      c++;
    }
  *out_c = i6;
  return c;
}

// 15) 后置自增作函数实参 (下标是引用返回的调用)。
int
s15 (int *out_i)
{
  fill ();
  int i7 = 2;
  int got = sub (i7++);
  *out_i = i7;
  return got;
}

// 16) volatile 局部 (走另一支, 不得被内联)。
int
s16 (int *out_vi)
{
  volatile int vi = 4;
  int vo = vi++;
  *out_vi = vi;
  return vo;
}

// 17) D88b 的 `continue`: 前缀必须在每次迭代 (含 continue 之后) 都重跑。
int
s17 (int *out_ci)
{
  int ci = 0;
  int cs = 0;
  while (ci++ < 5)
    {
      if (ci == 3)
        continue;
      cs += ci;
    }
  *out_ci = ci;
  return cs;
}

// 18) 连续两次后置自增读到的旧值必须是各自的旧值。
int
s18 (int *out_i)
{
  int i = 0;
  int v = i++;
  int w = i++;
  *out_i = i;
  return v * 100 + w * 10 + i;
}

// 19) 全局标量的后置自增 (值 = 旧值)。
int
s19 (int *out_g)
{
  gcnt = 5;
  int gg = gcnt++;
  *out_g = gcnt;
  return gg;
}

// 20) 通过指针的成员后置自增。
int
s20 ()
{
  fill ();
  S *pp = &objs[0];
  int mm = (pp->v)++;
  return mm * 100 + objs[0].v;
}

// 21) do-while 条件里的后置自增。
int
s21 (int *out_k)
{
  int k = 0;
  int acc = 0;
  do
    {
      acc += k;
    }
  while (k++ < 2);
  *out_k = k;
  return acc;
}

// 22) 条件里后置自增 + 循环体读同一变量 (旧值/新值各一次)。
int
s22 (int *out_q)
{
  int q = 0;
  int prod = 1;
  while (q++ < 4)
    prod = prod * (q + 10);
  *out_q = q;
  return prod;
}

// 23) 三元里两侧各一次后置自增。
int
s23 (int *out_a, int *out_b)
{
  int a = 1;
  int b = 20;
  int flag = 1;
  int t = flag ? a++ : b++;
  *out_a = a;
  *out_b = b;
  return t;
}

int
main ()
{
  // 每个形状先单独调用 (写入输出参数), 再打印 —— 实参之间的求值顺序在 C++ 里
  // 是**未指定**的, `printf ("%d", f (&x), x)` 测的是参数求值序而不是本站语义。
  int rv;

  rv = s1 ();
  printf ("s1 %d\n", rv);
  rv = s2 ();
  printf ("s2 %d\n", rv);

  int oj = 0;
  rv = s3 (&oj);
  printf ("s3 %d %d\n", rv, oj);
  int oi = 0;
  rv = s4 (&oi);
  printf ("s4 %d %d\n", rv, oi);

  int olast = 0;
  int osteps = 0;
  rv = s5 (&olast, &osteps);
  printf ("s5 %d %d %d\n", rv, olast, osteps);

  int on = 0;
  rv = s6 (&on);
  printf ("s6 %d %d\n", rv, on);

  oi = 0;
  rv = s7 (&oi);
  printf ("s7 %d %d\n", rv, oi);

  oi = 0;
  rv = s8 (&oi);
  printf ("s8 %d %d\n", rv, oi);

  oi = 0;
  rv = s9 (&oi);
  printf ("s9 %d %d\n", rv, oi);

  int og = 0;
  rv = s10 (&og);
  printf ("s10 %d %d\n", rv, og);

  rv = s11 ();
  printf ("s11 %d\n", rv);

  int off = 0;
  rv = s12 (&off);
  printf ("s12 %d %d\n", rv, off);

  rv = s13 ();
  printf ("s13 %d\n", rv);

  int oc = 0;
  rv = s14 (&oc);
  printf ("s14 %d %d\n", rv, oc);

  oi = 0;
  rv = s15 (&oi);
  printf ("s15 %d %d\n", rv, oi);

  oi = 0;
  rv = s16 (&oi);
  printf ("s16 %d %d\n", rv, oi);

  oi = 0;
  rv = s17 (&oi);
  printf ("s17 %d %d\n", rv, oi);

  oi = 0;
  rv = s18 (&oi);
  printf ("s18 %d %d\n", rv, oi);

  og = 0;
  rv = s19 (&og);
  printf ("s19 %d %d\n", rv, og);

  rv = s20 ();
  printf ("s20 %d\n", rv);

  int ok = 0;
  rv = s21 (&ok);
  printf ("s21 %d %d\n", rv, ok);

  int oq = 0;
  rv = s22 (&oq);
  printf ("s22 %d %d\n", rv, oq);

  int oa = 0;
  int ob = 0;
  rv = s23 (&oa, &ob);
  printf ("s23 %d %d %d\n", rv, oa, ob);
  return 0;
}
