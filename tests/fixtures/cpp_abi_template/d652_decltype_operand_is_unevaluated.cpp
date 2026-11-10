// D652: `decltype` 的操作数是**不求值语境** —— 限定写的实体名在那里只问「声明成什么类型」，
// 不问「能不能当值用」。
//
// 判据：[expr.unary.op]/1（`decltype` 的操作数是不求值操作数）+ [expr.decltype]/1
// （操作数是 unparenthesized id-expression 或类成员访问时，类型是**那枚实体声明的类型**）。
// 修前这座的查找算术与「值语境那一问」绑在 `build_expr` 的 `QualifiedAccess` 臂里，于是
// `decltype (C::m)` 整条被拒 —— 实测修前同一本夹具在**第一格**就断：
// `'v' is not a value (使用点: v_scalar)`（A/B 用 `D652` 站起站前的那份 sema 复现）。
// 这正是 libcpp 十三枚 TU 的首错 `'diagnostic' is not a value`（`D517` 登记的墙），
// 源头 `libcpp/include/cpplib.h:1709` 的 `const decltype (cpp_callbacks::diagnostic) m_cb;`。
//
// 交付把两问分开：`Self::resolve_qualified_syms` 只答「这条限定路径查到哪些符号」（唯一一座，
// 整段 148 行从 `build_expr` 里搬过去，值语境那一问留在自己臂里）；
// `Self::decl_type_of_expr` 那一臂据此**根本不问值语境**，只读那枚实体的声明类型。
// 「这一登记类别是不是类型名」两处共用 [`Self::kind_is_type_name`] —— 值语境据此说
// `is a type, not a value`，本站那一臂据此拒 `argument to 'decltype' must be an expression`
// （实测 `decltype (Nested::Inner)` g++ 拒：`argument to 'decltype' must be an expression`，
// 少了这一问就是**过收**，所以它是本夹具的一枚反向件，见单元测）。
//
// 每一格都把折出来的类型**用出去**再打印（能存、能调、能赋值），读数因此同时钉
// 「折成了什么」与「用起来是对的」；重载集合在不求值语境里仍按歧义拒（不按「取第一枚」猜）。
//
// 本站之后另照出一格（**与本页判据不同轴**，登 `D654` 🔴）：
// `decltype ((base))` 少加一层引用 —— g++ 交 `(paren 9 9)`（`ref` 就是 `base` 本身），
// dcc 交 `(paren 3 9)`（建成独立对象，静默错值）。修前那一形被本墙上更早的拒绝挡住，
// 本站之后才看得见；本站那一臂只认 `QualifiedAccess` 书写，故非本站引入。

#include <cstdio>

struct C { int v; };
struct S { static int s; };
int S::s = 5;
struct P { int (*diagnostic) (int a); };
struct Nested { struct Inner { int x; }; };
enum Color { kRed = 3 };
struct Holder { enum Kind { kLeaf = 11 }; };

int twice (int n) { return 2 * n; }

// 1) 墙本尊的形状：限定写的**非静态数据成员**（标量）
int v_scalar () {
  typedef decltype (C::v) iv;
  iv x = 7;
  printf ("(scalar %d) ", x);
  return x;
}

// 2) 限定写的**函数指针成员** —— `cpplib.h:1709` 那一枚的形状，折出来必须能存能调
int v_fnptr () {
  typedef decltype (P::diagnostic) fp;
  fp f = twice;
  printf ("(fnptr %d) ", f (21));
  return f (21);
}

// 3) 限定写的**静态数据成员**
int v_static () {
  typedef decltype (S::s) sv;
  sv y = 1;
  S::s = 4;
  printf ("(static %d %d) ", y, S::s);
  return y + S::s;
}

// 5) 限定写的**枚举量**（本类内的）
int v_enum () {
  typedef decltype (Holder::kLeaf) kt;
  kt k = Holder::kLeaf;
  printf ("(enum %d) ", k);
  return k;
}

// 6) 非限定写的枚量（本来就走值语境那条路，钉「本站没改动它」）
int v_plain_enum () {
  typedef decltype (kRed) pt;
  pt p = kRed;
  printf ("(plain %d) ", p);
  return p;
}

// 8) 别名当限定符（D202 那一条与本站共用同一座查找）：折出来的类型仍指得着成员
struct Alias : C {};
typedef Alias al;
int v_alias_qualifier () {
  typedef decltype (al::v) iv;
  iv z = 12;
  printf ("(alias %d) ", z);
  return z;
}

// ---------------------------------------------------------------------------
// 第二形（`D652` 站按实测收掉的那一格）：`decltype` 作**类成员声明符的第一个记号**。
//
// 分发器 (`parse_member_decl`) 的起始判据是「内建说明符表 + `Ident` 一族」，
// `CppTok::Kw(CppKw::Decltype)` 不在表上 ⇒ 整条成员声明落到
// `Err(Unsupported("class member"))`，类体容错降级 `CppDecl::Opaque`，而 sema 的成员位
// Opaque 是硬错（D324 那一臂），那句诊断自己写着「它不会被登记成字段，因此本类的
// 尺寸/偏移都是错的」。修前十形全红；带一层 `const` 就好（`const decltype (C::v) p;`
// 走 `parse_member_var` 自己的说明符循环），而那正是 `cpplib.h:1709` 的真实拼写。
//
// 每一格都同时读「折成了什么尺寸」与「用起来对不对」：`decltype` 的叶子若丢了操作数就
// 退化成 `int`（D310 记过的静默错值），`M_scalar` 的 8 与 `M_cls` 的 7 量得出这一格。
// ---------------------------------------------------------------------------

struct E { double w; };
struct Big { char b[7]; };
Big gb;

// 7) 标量成员（`double` 写的操作数 —— 折成 `int` 就把 8 读成 4）
struct M_scalar { decltype (E::w) p; };
int m_scalar () {
  M_scalar m;
  m.p = 1.5;
  printf ("(m_scalar %d %.3f) ", (int) sizeof (M_scalar), m.p);
  return (int) sizeof (M_scalar);
}

// 8) 墙本尊那一形写在成员位（限定写的非静态数据成员，本文件既有的 `C::v`）
struct M_int { decltype (C::v) q; };
int m_int () {
  M_int m;
  m.q = 9;
  printf ("(m_int %d %d) ", (int) sizeof (M_int), m.q);
  return m.q;
}

// 9) 函数指针成员（`cpplib.h:1709` 的类内形状，不写 `const` 的那一拼）
struct M_fnptr { decltype (P::diagnostic) cb; };
int m_fnptr () {
  M_fnptr m;
  m.cb = twice;
  printf ("(m_fnptr %d %d) ", (int) sizeof (M_fnptr), m.cb (21));
  return m.cb (21);
}

// 10) 一条声明两枚声明符 ([dcl.meaning]/1 的 init-declarator-list)
struct M_two { decltype (C::v) a, b; };
int m_two () {
  M_two m;
  m.a = 3;
  m.b = 4;
  printf ("(m_two %d %d %d) ", (int) sizeof (M_two), m.a, m.b);
  return m.a + m.b;
}

// 11) 指针成员与函数指针**声明符**（`*p` / `(*fp) (int)` 两形的前瞻落点不同）
struct M_ptr { decltype (C::v) *pp; };
struct M_fpdecl { decltype (C::v) (*fp) (int); };
int m_ptr_and_fpdecl () {
  int n = 6;
  M_ptr mp;
  mp.pp = &n;
  M_fpdecl mf;
  mf.fp = twice;
  printf ("(m_ptr %d %d) (m_fpdecl %d %d) ", (int) sizeof (M_ptr), *mp.pp,
          (int) sizeof (M_fpdecl), mf.fp (5));
  return *mp.pp + mf.fp (5);
}

// 12) 数组成员
struct M_arr { decltype (C::v) arr[2]; };
int m_arr () {
  M_arr m;
  m.arr[0] = 8;
  m.arr[1] = 9;
  printf ("(m_arr %d %d %d) ", (int) sizeof (M_arr), m.arr[0], m.arr[1]);
  return m.arr[0] + m.arr[1];
}

// 13) 类内初值（NSDMI）与**静态**成员（静态那一臂先记位再回头解析本条声明）
struct M_nsDMI { decltype (E::w) p = 2.5; };
struct M_static { static decltype (C::v) s; };
int M_static::s = 5;
int m_nsdmi_and_static () {
  M_nsDMI a;
  printf ("(m_nsdmi %d %.3f) (m_static %d %d) ", (int) sizeof (M_nsDMI), a.p,
          (int) sizeof (M_static), M_static::s);
  return (int) a.p + M_static::s;
}

// 14) 返回类型是 `decltype` 的**成员函数**（声明 + 类外定义，两处的类型必须折成同一枚）
struct M_mf { decltype (C::v) mf (); };
int M_mf::mf () { return 6; }
int m_mf () {
  M_mf m;
  printf ("(m_mf %d %d) ", (int) sizeof (M_mf), m.mf ());
  return m.mf ();
}

// 15) 类类型的成员：折出的是 `Big` 而不是任何标量（`sizeof` 7 是唯一读得出的一格）
struct M_cls { decltype (gb) m; };
int m_cls () {
  M_cls x;
  x.m.b[3] = 'x';
  printf ("(m_cls %d %c) ", (int) sizeof (M_cls), x.m.b[3]);
  return (int) sizeof (M_cls);
}

// 16) 限定符是**同一 TU 里另一枚类的成员**（`M_int::q` 自己也是 decltype 折出来的）
struct M_again { decltype (M_int::q) r; };
int m_again () {
  M_again x;
  x.r = 7;
  printf ("(m_again %d %d) ", (int) sizeof (M_again), x.r);
  return x.r;
}

int main () {
  int acc = 0;
  acc += v_scalar ();
  acc += v_fnptr ();
  acc += v_static ();
  acc += v_enum ();
  acc += v_plain_enum ();
  acc += v_alias_qualifier ();
  acc += m_scalar ();
  acc += m_int ();
  acc += m_fnptr ();
  acc += m_two ();
  acc += m_ptr_and_fpdecl ();
  acc += m_arr ();
  acc += m_nsdmi_and_static ();
  acc += m_mf ();
  acc += m_cls ();
  acc += m_again ();
  printf ("(end %d) ", acc);
  return 0;
}
