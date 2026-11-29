// D51: 省略整数部分的浮点字面量 (`.0001`) 被原生词法切成 `Dot` + `Number`,
// `parse_primary` 认不下 `Dot` → 整条语句连同**后续语句**一起被语句级容错吞成
// OpaqueStmt。真实形状逐字取自 libcpp `symtab.cc:353-368` 的 `approx_sqrt`
// (全树唯一一处代码位置的 `.DIGIT` 字面量)，其余语境是把它按作用面铺开。
//
// 全部投影成整数打印: 只验证「字面量取到正确的值」, 不依赖浮点 printf 格式化。
#include <cstdio>

static double
approx_sqrt (double x)
{
  double s, d;

  if (x < 0)
    return 0;
  if (x == 0)
    return 0;

  s = x;
  do
    {
      d = (s * s - x) / (2 * s);
      s -= d;
    }
  while (d > .0001);
  return s;
}

/* 前导点字面量在各表达式语境的取值, 逐一定住 */
static int
literal_projections (void)
{
  double a = .5;     /* 声明初值 */
  double b = .25;    /* 声明初值 */
  double c = .5f;    /* 带 f 后缀 */
  double e = .5e1;   /* 正指数 */
  double ne = .5e-1; /* 负指数 (词法截断后由 parse 回接) */
  /* 负值走二元减法, 不走一元负号: 一元负号作用在浮点上另有**正交**缺陷
     (D52, 静默错值; 隔离复现见 .work_tmp/d51/attr2.cpp), 不属本站账目。 */
  double neg = 0.0 - .5;
  int total = 0;
  total += (int) (a * 1000);
  total += (int) (b * 1000);
  total += (int) (c * 1000);
  total += (int) (e * 10);
  total += (int) (ne * 100);
  total += (int) (neg * 1000);
  return total;
}

static double
scale_by (double v)
{
  return v * .0001;
}

/* 词法改动不得影响 `.` 后跟标识符的成员访问 */
struct P
{
  int a;
  double v;
};

int
main (void)
{
  printf ("sqrt2=%d\n", (int) (approx_sqrt (2.0) * 1000));
  printf ("sqrt100=%d\n", (int) (approx_sqrt (100.0) * 1000));
  /* 负参数同样用二元减法造。这也是 symtab.cc 的**真实调用点形状**
     (`approx_sqrt (exp_len2 - exp2_len)`), 并避开 D52。 */
  printf ("sqrt_neg=%d\n", (int) (approx_sqrt (0.0 - 1.0) * 1000));
  printf ("lits=%d\n", literal_projections ());

  P p;
  p.a = 3;
  p.v = 1.;
  printf ("member=%d\n", p.a + (int) p.v);

  /* 判定性最强的一条: 若 `.0001` / `.00005` 被静默折成 0.0, 计数会从 1 变 0 */
  int hits = 0;
  for (int i = 0; i < 5; i++)
    {
      double scaled = scale_by (i);
      if (scaled < .00005)
	++hits;
    }
  printf ("cond=%d\n", hits);

  /* 前导点字面量参与算术, 而不是只作比较右操作数 */
  double acc = 0;
  for (int i = 0; i < 4; i++)
    acc += .25;
  printf ("arith=%d\n", (int) (acc * 100));

  return 0;
}
