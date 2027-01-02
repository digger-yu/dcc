// 第 18 轮（续 20）：wide-int / poly_int 的**转换**族（五根因各钉一形）。
//
// 真源 `gcc/wide-int.h` / `gcc/tree.h`：
//   1. `tree.h:6400-6409` 的同名重载 —— `tree_to_wide_ref to_wide (const_tree)`
//      与 `wide_int to_wide (const_tree, unsigned int)`：返回类型只能按**实参个数**
//      唯一确定（`wide_int wi = wi::to_wide (i);`）。
//   2. `wide-int-print.h:34-35` 的两枚同元数重载
//      `void print_hex (const wide_int_ref &, char *)` /
//      `(const wide_int_ref &, FILE *)`：首参形参类型一致，转换构造模板必须物化。
//   3. `wide-int.h:1395-1400` 的 `fixed_wide_int_storage<N>` 构造模板：
//      目标类同时带 `<extended_tree<128>>` 与 `<extended_tree<131072>>` 两枚同元数
//      特化，`int` 实参落到 `unsigned` 形参那一格时两枚的**最差档**相同
//      ([over.match.best]/2 要求按逐位等级取支配者，声明序/注入序不算数)。
//   4. `wide-int.h:1057-1105` 的 `wide_int_ref_storage<SE,HDP>` 与
//      `tree.h:6649` 的 `poly_int` 转换构造 —— 引用绑定要物化临时量。
//   5. `value-range.h:1044-1048 / 1348-1352` 的成员调用实参转换：
//      `contains_p (wi::to_wide (cst))` 要把 ref-storage 临时量转成 `wide_int`，
//      同名 `contains_p(tree)` 与 `contains_p(const wide_int&)` 还是一元重载；
//      dot / arrow / 继承 / 成员体内非限定调用都必须登记同一枚构造需求。
//
// 两编译器都必须逐值相同地打印 `42 5 2 42 2 5 / 42 5 / 42 5 42 5`。

#include <stdio.h>

template <bool SE, bool HDP = true>
struct ref_storage
{
  unsigned long *p;
  ref_storage () : p (0) {}
  ref_storage (unsigned long *q) : p (q) {}
  template <typename T> ref_storage (const T &x) : p (x.p) {}
  template <typename T> ref_storage (const T &x, unsigned) : p (x.p) {}
};

struct int_storage
{
  unsigned long *p;
  int_storage () : p (0) {}
  int_storage (unsigned long *q) : p (q) {}
  template <typename T> int_storage (const T &x) : p (x.p) {}
};

// 成员调用用独立存储类，避免前面的 wide_int 初始化提前物化同一枚构造。
struct member_int_storage
{
  unsigned long *p;
  member_int_storage () : p (0) {}
  member_int_storage (unsigned long *q) : p (q) {}
  template <typename T> member_int_storage (const T &x) : p (x.p) {}
};

template <typename storage>
struct generic_wide_int : storage
{
  generic_wide_int () : storage () {}
  generic_wide_int (unsigned long *q) : storage (q) {}
  template <typename T> generic_wide_int (const T &x) : storage (x) {}
  template <typename T> generic_wide_int (const T &x, unsigned n) : storage (x, n) {}
};

typedef generic_wide_int<int_storage> wide_int;
typedef generic_wide_int<member_int_storage> member_wide_int;
typedef generic_wide_int<ref_storage<false> > wide_int_ref;
typedef const generic_wide_int<ref_storage<false, false> > tree_to_wide_ref;

/* 根因 1：同名重载，返回类型由实参个数唯一确定。 */
tree_to_wide_ref to_wide (unsigned long *);
wide_int to_wide (unsigned long *, unsigned);

/* 根因 2：两枚同元数重载，首参形参类型相同。 */
extern void emit (const wide_int_ref &wi, char *buf);
extern void emit (const wide_int_ref &wi, FILE *file);

/* 根因 3：目标类的两枚同元数转换构造（不同 precision 的 extended_tree 实参）。 */
template <int N>
struct extended_tree
{
  unsigned long *p;
  extended_tree () : p (0) {}
  extended_tree (unsigned long *q) : p (q) {}
};

typedef generic_wide_int<extended_tree<128> > offset_ref;
typedef generic_wide_int<extended_tree<131072> > widest_ref;
typedef generic_wide_int<ref_storage<false, false> > wide_int_r;

/* 根因 4：poly_int 的转换构造 + 两级 ref_storage 转换。 */
template <unsigned int N, typename C>
struct poly_int
{
  C coeffs[N];
  poly_int () {}
  template <typename Ca> poly_int (const Ca &c) : coeffs { C (c) } {}
};

typedef poly_int<1, wide_int_ref> poly_wide_int_ref;

offset_ref
to_offset_ref (unsigned long *q)
{
  offset_ref r = q;
  return r;
}

widest_ref
to_widest_ref (unsigned long *q)
{
  widest_ref r = q;
  return r;
}

static unsigned long first = 7;
static unsigned long second = 11;

static void
bump (const poly_wide_int_ref &x)
{
  *x.coeffs[0].p = 42;
}

tree_to_wide_ref
to_wide (unsigned long *q)
{
  tree_to_wide_ref r = q;
  return r;
}

wide_int
to_wide (unsigned long *q, unsigned)
{
  wide_int r = q;
  return r;
}

void
emit (const wide_int_ref &wi, char *buf)
{
  *buf = (char) ('0' + *wi.p % 10);
}

extern "C" {
int fprintf (FILE *__restrict __stream, const char *__restrict __format, ...);
}

void
emit (const wide_int_ref &wi, FILE *file)
{
  fprintf (file, "%lu", *wi.p);
}

struct tree_node
{
};

struct reader
{
  int read (const member_wide_int &wi) { return (int) *wi.p; }
  int read (const tree_node *) { return -1; }
  int read_unqualified (const wide_int_r &wi) { return read (wi); }
};

struct derived_reader : reader
{
};

int
main ()
{
  /* 根因 1 + 4：一元重载 ⇒ 转换构造 + 引用绑定。 */
  wide_int wi = to_wide (&first);
  *wi.p = 21;
  bump (to_wide (&first));

  /* 根因 1：二元重载 = `wide_int` 本身（拷贝轴）。 */
  wide_int w2 = to_wide (&second, 0);
  *w2.p = 5;

  /* 根因 2：首参 wide_int → const wide_int_ref & 的转换。 */
  char buf[2];
  emit (wi, buf);

  /* 根因 3：int 字面量落到 unsigned 形参，首参在两枚同元数构造里必须选精确那枚。 */
  wide_int_r r1 (to_offset_ref (&first), 0u);
  wide_int_r r2 (to_widest_ref (&second), 0u);

  reader r;
  reader *rp = &r;
  derived_reader dr;

  printf ("%lu %lu %c %lu %c %lu / %lu %lu / %d %d %d %d\n",
          *wi.p, *w2.p, buf[0], first, '0' + *r1.p % 10, *r2.p, *r1.p, *r2.p,
          r.read (r1), rp->read (r2), dr.read (r1), r.read_unqualified (r2));
  return 0;
}
