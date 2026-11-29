// D91: 复合赋值 `E1 op= E2` 的左侧被降了**两遍** ([expr.ass]/6 要求 E1 只求值
// 一次)。`src/cpp/lower_ir.rs::lower_compound_assign` 的分解是
// `tmp = lower_binary_op(op, lhs, rhs); lower_assign(lhs, tmp)` —— 读侧与写侧各
// 把左侧降一次, 于是左侧里每一份求值代价都翻倍:
//   * `buf[i++] += 5`: 下标自增走两遍 → 读 `buf[0]` 却写进 `buf[1]` (改动前实测
//     18 个形状里 14 个是这种「写偏一个元素」的静默错值, g++ 是 `105 106 107`,
//     dcc 是 `100 105 102`);
//   * `*p++ += 5`: 指针步进两次; `gbase()[0] += 5` / `gsobj(1).v += 7`: 调用发出
//     两次 (实测调用计数 g++ 1 vs dcc 2) —— 少看一次副作用同样是静默错值;
//   * 赋值的结果 ([expr.ass]/1: 结果是左侧 lvalue, 值为写入值) 在旧分解里是
//     `lower_assign` 返回的 `Operand::Void`, 于是 `int v = (buf[0] += 5);` 直接
//     拿到 0 (实测 g++ 105 vs dcc 0)。
// 修法: 新增 `lower_mem_lvalue_compound_assign`, 对下标 / 解引用 / 成员三类内存
// 左值把**地址材料只求一次**, 读写共用它, 并返回被写进去的值。判据抽成纯函数
// `mem_lvalue_compound_form` (决策表直测见 `d91_` 单测)。
//
// 成员那一支必须以**字段地址** (`&o.f` = 对象基址 + 布局层偏移) 做读写, 不能沿用
// `MemberLoad` + `MemberStore` 共用同一个对象操作数: 当下标元素是 class 时那个操作数
// 是**结构体临时副本**, 副本被读写两处共用后写入落在副本上 (实测 `objs[1].v += 5`
// 丢写) —— 旧分解里 store 的 obj 是紧邻定义的那个 IndexLoad (SSA 单使用点被折叠回
// `objs[1].v`) 才侥幸生效。取地址走 `field_lvalue_addr`, 与 `lower_address_of` 的
// `FieldAccess` 臂同一真源。
//
// 刻意不覆盖的正交缺口:
//   * `g += f()` 且 f 改写 g: 标量存储左侧的 E1 值在 E2 之前读, 与 g++ 不一致
//     (实测 `gsc += gsink()` g++ 95 / dcc 6, 而元素左侧 `glob[0] += gsink()` 两边
//     都是 6 —— g++ 自己就分形)。本站**不动定序**: 翻转它会把今天与 g++ 一致的
//     元素形状改坏。登记为 §0.3 D93。
//   * `buf[i]++` / `(*p)++` / `++f()`: §0.3 D92 (自增自减的左侧形态)。
//   * 元素/字段是 class 的复合赋值 (要走拷贝或 operator+=): 决策表按聚合值形
//     退回旧分解, 不在本形内。
//   * 引用返回调用作左侧 (`f() += v`): §0.3 D75, 由它自己的臂接手 (本夹具
//     `f_ref_call` 只是钉住两条臂不相撞)。
#include <cstdio>
struct S
{
  int v;
  int w;
};
struct Outer
{
  S in;
  int z;
};
struct Acc
{
  int total;
  void bump (int i);
};

int ccalls;
int glob[8];
S objs[4];
Outer outers[2];

int &
cref (int *p)
{
  ccalls++;
  return *p;
}

S &
gsobj (int i)
{
  ccalls++;
  return objs[i];
}

int *
gbase ()
{
  ccalls++;
  return glob;
}

static void
fill (int *b, int n)
{
  for (int k = 0; k < n; k++)
    b[k] = 100 + k;
}

// 下标左值, 下标表达式带后缀自增: 本形的正主。
static void
f_index_postinc ()
{
  int buf[8];
  fill (buf, 8);
  int i = 0;
  while (i < 3)
    buf[i++] += 5;
  printf ("f_index_postinc %d %d %d %d\n", buf[0], buf[1], buf[2], buf[3]);
}

// 解引用左值, 指针基数带后缀自增: 指针只能步进一次。
static void
f_deref_postinc ()
{
  int buf[8];
  fill (buf, 8);
  int *p = buf;
  int n = 0;
  while (n < 3)
    {
      *p++ += 5;
      n++;
    }
  printf ("f_deref_postinc %d %d %d %d\n", buf[0], buf[1], buf[2], buf[3]);
}

// 全部值语义算子在同一「下标带副作用」形状上: 决策表的算子臂逐个都得对。
static void
f_ops ()
{
  int a[8];
  int b[8];
  int c[8];
  int d[8];
  int e[8];
  int g[8];
  fill (a, 8);
  fill (b, 8);
  fill (c, 8);
  fill (d, 8);
  fill (e, 8);
  fill (g, 8);
  int i = 0;
  while (i < 3)
    a[i++] *= 2;
  i = 0;
  while (i < 3)
    b[i++] -= 5;
  i = 0;
  while (i < 3)
    c[i++] |= 1;
  i = 0;
  while (i < 3)
    d[i++] &= 6;
  i = 0;
  while (i < 3)
    e[i++] <<= 1;
  i = 0;
  while (i < 3)
    g[i++] /= 2;
  printf ("f_ops %d %d %d | %d %d %d | %d %d %d\n", a[0], a[1], a[2], b[0], b[1],
	  b[2], c[0], c[1], c[2]);
  printf ("f_ops2 %d %d %d | %d %d %d\n", d[0], d[1], d[2], e[0], e[1], e[2]);
  printf ("f_ops3 %d %d %d\n", g[0], g[1], g[2]);
}

// 无副作用的普通形状: 回归护栏, 改动前后都必须逐值一致。
static void
f_plain ()
{
  int buf[8];
  fill (buf, 8);
  int k = 2;
  buf[0] += 5;
  buf[k] += 5;
  buf[k + 1] += 5;
  int *p = buf + 1;
  *p += 5;
  (*p) += 5;
  printf ("f_plain %d %d %d %d\n", buf[0], buf[1], buf[2], buf[3]);
}

// 赋值结果就是写入值 ([expr.ass]/1): 旧分解在这里给 Void, 于是拿到 0。
static void
f_value_context ()
{
  int buf[8];
  fill (buf, 8);
  int v = (buf[0] += 5);
  int i = 0;
  int w = (buf[i++] += 5);
  printf ("f_value_context %d %d %d %d %d\n", v, w, buf[0], buf[1], i);
}

// 左右都带副作用: 两侧的求值次数各自独立。
static void
f_both_sides ()
{
  int a[8];
  int b[8];
  fill (a, 8);
  fill (b, 8);
  int i = 0;
  int j = 0;
  while (i < 3)
    a[i++] += b[j++];
  printf ("f_both_sides %d %d %d %d %d\n", a[0], a[1], a[2], i, j);
}

// 只有右侧带副作用: 定序不受本站影响 (与 g++ 一致)。
static void
f_rhs_only ()
{
  int buf[8];
  fill (buf, 8);
  int i = 0;
  buf[0] += i++;
  buf[1] += i++;
  printf ("f_rhs_only %d %d %d\n", buf[0], buf[1], i);
}

// 元素步宽: short / long / float / char 都按元素类型收发。
static void
f_element_widths ()
{
  short sh[8];
  long L[8];
  float fb[6];
  char cb[6];
  for (int k = 0; k < 8; k++)
    {
      sh[k] = (short) (100 + k);
      L[k] = 100 + k;
    }
  for (int k = 0; k < 6; k++)
    {
      fb[k] = 100.0f + k;
      cb[k] = (char) (20 + k);
    }
  int i = 0;
  while (i < 3)
    sh[i++] += 3;
  int j = 0;
  while (j < 3)
    L[j++] += 3;
  int m = 0;
  while (m < 3)
    fb[m++] += 1.5f;
  int n = 0;
  while (n < 3)
    cb[n++] += 200;
  printf ("f_element_widths %d %d %d %d\n", sh[0], sh[1], (int) L[0], (int) L[1]);
  printf ("f_element_widths2 %d %d %d\n", (int) fb[0], (int) fb[1], (int) fb[2]);
  printf ("f_element_widths3 %d %d %d\n", cb[0], cb[1], cb[2]);
}

// volatile 元素: 读写都必须带 volatile, 且只读一次。
static void
f_volatile ()
{
  volatile int vb[8];
  for (int k = 0; k < 8; k++)
    vb[k] = 100 + k;
  int i = 0;
  while (i < 3)
    vb[i++] += 5;
  int a = vb[0];
  int b = vb[1];
  int c = vb[2];
  printf ("f_volatile %d %d %d\n", a, b, c);
}

// 全局数组 + 指针基数下标。
static void
f_globals ()
{
  fill (glob, 8);
  int i = 0;
  while (i < 3)
    glob[i++] += 7;
  int *p = glob + 1;
  int j = 0;
  while (j < 3)
    p[j++] += 5;
  printf ("f_globals %d %d %d %d\n", glob[0], glob[1], glob[2], glob[3]);
}

// 成员左值: 基数带副作用的下标 + 箭头 + 具名对象。
static void
f_fields ()
{
  for (int k = 0; k < 4; k++)
    {
      objs[k].v = 100 + k;
      objs[k].w = 200 + k;
    }
  S *ps = objs;
  int i = 0;
  ps[i++].v += 5;
  ps->w += 5;
  objs[1].v += 5;
  objs[2].w -= 7;
  printf ("f_fields %d %d %d %d\n", objs[0].v, objs[0].w, objs[1].v, i);
  printf ("f_fields2 %d\n", objs[2].w);
}

// 嵌套成员 `out.in.v += 5` / `po->in.w += 3`: 字段地址要递归。
static void
f_nested_field ()
{
  for (int k = 0; k < 2; k++)
    {
      outers[k].in.v = 10 + k;
      outers[k].in.w = 20 + k;
      outers[k].z = 30 + k;
    }
  Outer *po = outers;
  int i = 0;
  outers[0].in.v += 5;
  po[i++].in.w += 3;
  po->in.v += 100;
  outers[0].z += 1;
  printf ("f_nested_field %d %d %d %d\n", outers[0].in.v, outers[0].in.w,
	  outers[0].z, i);
}

// this->total 复合赋值 (成员函数体内的字段左值)。
void
Acc::bump (int i)
{
  total += i++;
  this->total += 2;
  printf ("f_this %d %d\n", total, i);
}

static void
f_this_field ()
{
  Acc a;
  a.total = 0;
  a.bump (3);
}

// 调用只发一次: 基数是「返回 class 引用的调用」。
static void
f_ref_call_field ()
{
  for (int k = 0; k < 4; k++)
    {
      objs[k].v = 100 + k;
      objs[k].w = 200 + k;
    }
  ccalls = 0;
  gsobj(1).v += 7;
  int n = ccalls;
  printf ("f_ref_call_field %d %d %d\n", n, objs[1].v, objs[2].v);
}

// 基数是一次返回指针的调用: 调用只能发一次。
static void
f_call_base ()
{
  fill (glob, 8);
  ccalls = 0;
  gbase()[0] += 5;
  int n = ccalls;
  printf ("f_call_base %d %d\n", n, glob[0]);
}

// 具名引用作左值链 (`(**pp) += 5`): D79 的引用基数与本形共存。
static void
f_ref_chain ()
{
  int buf[8];
  fill (buf, 8);
  int *p = buf + 2;
  int **pp = &p;
  (**pp) += 5;
  *pp += 1;
  **pp += 5;
  printf ("f_ref_chain %d %d %d\n", buf[1], buf[2], buf[3]);
}

// 链式复合赋值 (内层的结果要作外层的右值): 内层旧分解给 Void => 外层读到 0。
static void
f_chained ()
{
  int buf[8];
  fill (buf, 8);
  int i = 0;
  int j = 0;
  buf[i++] += buf[j++] += 5;
  printf ("f_chained %d %d %d %d\n", buf[0], buf[1], i, j);
}

// D75 的臂与本形不相撞: `cref(&x) += 2` 仍走引用返回调用那一支。
static void
f_ref_call ()
{
  int x = 41;
  ccalls = 0;
  cref(&x) += 2;
  printf ("f_ref_call %d %d\n", ccalls, x);
}

int
main ()
{
  f_index_postinc ();
  f_deref_postinc ();
  f_ops ();
  f_plain ();
  f_value_context ();
  f_both_sides ();
  f_rhs_only ();
  f_element_widths ();
  f_volatile ();
  f_globals ();
  f_fields ();
  f_nested_field ();
  f_this_field ();
  f_ref_call_field ();
  f_call_base ();
  f_ref_chain ();
  f_chained ();
  f_ref_call ();
  return 0;
}
