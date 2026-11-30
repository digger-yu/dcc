/* D685 [C11 6.7.2.1/3 × 字段完整性]：「这一枚字段的类型在此刻完整吗」那一问，dcc 原来**一句都不问**
 * ——不完整类型的字段照收并**写出 `.o`**（尺寸按 0 算 ⇒ 后续读写全错位），红线方向。
 * gcc 交两句（实测 `.work_tmp/st_d685/b/c1.sh`..`c5.sh` 共 105 形）：
 *   字段位上                 -> `error: field ‘x’ has incomplete type`（点名**字段**）
 *   数组元素位上             -> `error: array type has incomplete element type ‘struct S’`（点名**tag 带种类**）
 * 三条实测分界钉住那座判据的写法：
 *   ① **空定义是完整的**（`struct S {};` 之后的字段照收）⇒ 分界是「空字段 **+ `align == 0`**」，
 *      只看字段空不空会把 GNU 那两枚前向声明臂（`Type::Struct(nm, empty, 0, …)`）误拒；
 *   ② **指针永远完整**（`struct S *x[3];` 收，`struct S x[3];` 与 `struct S (*p)[3];` 撞元素那一句）
 *      ⇒ 探针只钻 `Array`/`Ptr` 两层，别的构造一律不钻；
 *   ③ **位域与纯前向声明那一枚成员不归这一问**（`bit-field ‘b’ has invalid type` 另有其主、
 *      `struct T { struct S; };` 两侧同收）⇒ 问在 `should_add` 之内、位域之外。
 *
 * 本页只放**相容**那一半（gcc `rc=0`）：本站的红线是「过收」，而**过拒**同样杀程序——真世界
 * 那些形（自指链表、`struct S *s[4]`、前向声明 + 后定义、柔性数组、`int x[0]`、`typedef int ARR[]`、
 * 匿名内嵌类、`const struct {…}`、匿名位域、枚举字段、完整元素的数组）若被误读成不完整，
 * 合法程序当场被拒，落进读数。反向件不进本页（电池里逐形量过 gcc `rc=1` 且文本逐字同）。
 *
 * 期望输出（gcc 与 dcc 逐字节同，实测）：
 * (ptr 41) (parr 3) (list 7) (empty 0) (byvalue 41) (anon 11) (flex 8) (fwdonly 0) (mix 8) (typedef 3)
 */
#include <stdio.h>

/* 1) 指针位永远完整：前置声明的 tag 只被指针拿着（实测 K5/C1/P1/P2/P3/F3/A4/Q5） */
struct S;
struct T_ptr {
  struct S *x;
};
struct T_parr {
  struct S *p[3];
};
struct list {
  struct list *next, *prev;
};

/* 2) 前向声明 + 其后的定义：定义之后按值拿它才是完整的（实测 P8/P10/F2） */
struct S {
  int a;
};
struct U {
  struct S q;
};

/* 3) 空定义是完整的（GNU 那一档 ⇒ 分界不是「字段列表空不空」，实测 E1/E3/E4） */
struct Empty {
};
union EmptyU {
};
struct Fwd;
struct Fwd {};
struct T_empty {
  struct Empty e;
  union EmptyU u;
  struct Fwd f;
};

/* 4) 匿名内嵌类：有无名字都收（实测 K15/K16/C6/P6） */
struct T_anon {
  struct {
    int a;
  } anon;
};
struct T_anon_noName {
  struct {
    int a;
  };
};
struct T_const_anon {
  const struct {
    int a;
  } anon;
};

/* 5) 柔性数组那一格不归本站（实测 K9/K12/K17） */
struct Flex {
  int n;
  int x[];
};
struct Zero {
  int x[0];
};
/* GCC 15 accepts a sole flexible-array member reached through a typedef;
 * older GCCs reject it before reaching the incomplete-field rule under test.
 * The integration test compiles this snippet for dcc unconditionally and
 * feature-detects it separately for the host comparison. */
#ifdef DCC_TEST_GCC15_FLEXIBLE_ARRAY_MEMBERS
typedef int ARR[];
struct FlexTypedef {
  ARR x;
};
#endif

/* 6) 纯前向声明那一枚成员不算字段（实测 B2/P4/P5） */
struct Fwd3;
struct T_fwdonly {
  struct Fwd3;
};
struct Fwd3 {
  int a;
};
struct T_fwd_and_field {
  struct Fwd3;
  int n;
};

/* 7) 控制：真类型、枚举、完整元素的数组、函数指针、匿名位域（实测 C4/C5/K20/K21/B4） */
enum E {
  EA = 5
};
struct T_mix {
  enum E x;
  struct S arr[2];
  int (*fn)(int);
  int : 3;
  _Bool b;
  char c;
};
typedef int A;
struct T_typedef {
  A x;
};

static int twice (int x) {
  return x + x;
}

int main (void) {
  struct S s = { 41 };
  struct T_ptr tp = { &s };
  struct T_parr pa;
  pa.p[0] = &s;
  pa.p[1] = &s;
  pa.p[2] = 0;
  struct list node = { 0, 0 };
  node.next = &node;
  node.prev = &node;
  struct U u;
  u.q.a = s.a;
  struct T_empty te;
  (void) te; /* 三枚空定义字段：本页要的是「收」，不碰布局 */
  struct T_anon an = { 11 };
  struct T_anon_noName ann;
  ann.a = 0;
  struct T_fwdonly fo;
  (void) fo;
  struct Flex f = { 8 };
  struct Zero zo;
  (void) zo;
  struct T_mix mx;
  mx.x = EA;
  mx.arr[0].a = 1;
  mx.arr[1].a = 2;
  mx.fn = twice;
  mx.b = 1;
  mx.c = 2;
  struct T_typedef td = { 3 };
  printf ("(ptr %d) (parr %d) (list %d) (empty %d) (byvalue %d) (anon %d) (flex %d) (fwdonly %d) (mix %d) (typedef %d)\n",
          tp.x->a, pa.p[0] == &s && pa.p[1] == &s && pa.p[2] == 0 ? 3 : 0,
          node.next == &node && node.prev == &node ? 7 : 0,
          0, u.q.a, an.anon.a + ann.a,
          f.n, 0,
          mx.arr[0].a + mx.arr[1].a + mx.c + mx.b + mx.fn (1),
          td.x);
  return 0;
}
