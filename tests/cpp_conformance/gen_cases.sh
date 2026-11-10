#!/usr/bin/env bash
# cpp 前端一致性语料生成器。
#
# 用法：gen_cases.sh <输出目录>
#
# 每个用例都是「main 返回一个编译期/运行期可预测值」的自包含程序：
# run_conformance.sh 先用 host g++ 建立 oracle（返回码 + 是否可编译），
# 再让 dcc 跑同一个程序比对。用例本身入库可审，生成矩阵保持小巧可读。

set -u
OUT=${1:?用法：gen_cases.sh <输出目录>}
mkdir -p "$OUT"
N=0

# emit <标签>：从标准入（heredoc）读程序体，写成一个用例文件，文件名带自增序号 + 标签。
emit() {
    local tag=$1
    N=$((N + 1))
    cat > "$OUT/$(printf '%04d' "$N")_$tag.cpp"
}

# ============================================================================
# 1. 语句 / 表达式 / 整型语义
# ============================================================================
emit stmt <<'EOF'
int main () { int a = 1; a = a; return a; }
EOF
emit stmt_ops <<'EOF'
int main () { int a = 6; int b = 4; return (a + b) - (a - b) * 0 + (a % b); }
EOF
emit stmt_compound <<'EOF'
int main () { int a = 10; a += 5; a -= 3; a *= 2; a /= 4; a %= 7; a &= 12; a |= 1; a ^= 8; a <<= 2; a >>= 3; return a; }
EOF
emit stmt_incdec <<'EOF'
int main () { int a = 5; int b = 0; b = a++; b += ++a; b += a--; b += --a; return b + a; }
EOF
emit stmt_unary <<'EOF'
int main () { int a = 7; return ~a + (-a) + (+a) + (!a) * 100 + (a > 3 ? 1 : 0); }
EOF
emit stmt_ternary_rref <<'EOF'
int f () { return 3; }
int g () { return 7; }
int main () { int v = (f () > 0) ? f () : g (); return v; }
EOF
emit stmt_comma <<'EOF'
int main () { int a = (1, 2, 3); int b = 0; b = (a = 5, a + 1); return b; }
EOF
emit stmt_switch <<'EOF'
int main () { int s = 0; for (int i = 0; i < 8; i++) switch (i) { case 0: case 1: s += 1; break; case 2: s += 2; case 3: s += 3; break; default: s += 10; break; case 7: s += 100; } return s; }
EOF
emit stmt_dowhile <<'EOF'
int main () { int i = 0, s = 0; do { s += i; i++; } while (i < 5); while (i < 8) { s += i; i++; } return s; }
EOF
emit stmt_goto <<'EOF'
int main () { int s = 0; goto L; L: s = 3; goto E; E: return s + 1; }
EOF
emit stmt_labels <<'EOF'
int main () { int s = 0, i = 0; L: s += i; i += 1; if (i < 3) goto L; return s; }
EOF
emit stmt_volatile <<'EOF'
int main () { volatile int v = 3; v += 4; int u = v; return u; }
EOF
emit stmt_register <<'EOF'
int main () { register int r = 4; return r + 1; }
EOF
emit stmt_typedef <<'EOF'
typedef int myint; typedef myint *pint; int main () { myint a = 5; pint p = &a; return *p + a; }
EOF
emit stmt_externc <<'EOF'
extern "C" int cf (int x) { return x + 1; }
int main () { return cf (3); }
EOF
emit stmt_staticfn <<'EOF'
int f () { static int c = 0; return ++c; }
int main () { f (); f (); return f (); }
EOF
emit stmt_constexpr <<'EOF'
constexpr int k = 7; constexpr int kf (int x) { return x * 2; }
int main () { static_assert (k + kf (1) == 9, "constexpr"); int arr[kf (2)] = {1, 2, 3, 4}; return arr[1] + k; }
EOF
emit stmt_constinit <<'EOF'
constinit int g = 5; int main () { g += 1; return g; }
EOF
emit stmt_threadlocal <<'EOF'
thread_local int tls = 3; int main () { tls += 4; return tls; }
EOF
emit stmt_sizeof <<'EOF'
struct S { char a; int b; };
int main () { S s {1, 2}; return (int) (sizeof s * 2 + sizeof (s) + sizeof (S) + sizeof (int) * 0); }
EOF
emit stmt_alignof <<'EOF'
struct A { char c; double d; };
int main () { return (int) (alignof (A) + sizeof (long) * 2); }
EOF
emit stmt_noexceptop <<'EOF'
int f () noexcept { return 2; }
int main () { return noexcept (f ()) ? f () + 1 : 0; }
EOF
emit stmt_decltype <<'EOF'
struct T { int m; };
T t;
int main () { decltype (t.m) x = 5; decltype (t) y {3}; return x + y.m; }
EOF
emit stmt_auto <<'EOF'
int main () { auto a = 3; auto &r = a; const auto *p = &a; r += 4; return a + *p + (int) sizeof (a); }
EOF

# ============================================================================
# 2. 引用 / 指针 / const 限定
# ============================================================================
emit ref_alias <<'EOF'
int main () { int a = 1; int &r = a; int &&rr = a + 2; int &c = rr; c += 4; return a + rr; }
EOF
emit ref_ptr <<'EOF'
int main () { int a = 3; int *p = &a; int &* const fake = a; return fake; }
EOF
emit ref_arr <<'EOF'
int main () { int a[3] = {1, 2, 3}; int (&r)[3] = a; r[1] += 5; return a[1] + r[2]; }
EOF
emit ref_func <<'EOF'
int add (int a, int b) { return a + b; }
int main () { int (&f) (int, int) = add; return f (2, 3); }
EOF
emit ref_rebind <<'EOF'
int main () { int a = 1, b = 2; int &r = a; r = b; return r + a; }
EOF
emit ref_nullptr <<'EOF'
struct N { int *p; N (): p (nullptr) {} };
int main () { N n; return n.p == nullptr ? 4 : 0; }
EOF
emit ref_nullref <<'EOF'
struct R { int &m; R (int &v): m (v) {} };
int main () { int v = 5; R r (v); r.m += 2; return v; }
EOF
emit ptr_ptrptr <<'EOF'
int main () { int a = 4; int *p = &a; int **q = &p; return **q + *p + a; }
EOF
emit ptr_void <<'EOF'
struct C { int m; };
int main () { C c {7}; void *v = &c; C *d = (C *) v; return d->m; }
EOF
emit ptr_arith <<'EOF'
int main () { int a[5] = {1, 2, 3, 4, 5}; int *p = a + 2; return *(p + 1) + p[-1] + (int) (p - a); }
EOF
emit ptr_compare <<'EOF'
int main () { int a[3] = {1, 2, 3}; return (a < a + 2) + (a + 2 > a) + (a != a + 1) + (a == a); }
EOF
emit ptr_mem <<'EOF'
struct M { int a; M (): a (5) {} int f () const { return a + 1; } };
int M::*mp = &M::a;
int (M::*mf) () const = &M::f;
int main () { M m; return (m.*mp) + (m.*mf) (); }
EOF
emit ptr_member_arrow <<'EOF'
struct X { int v; X (): v (4) {} };
struct Holder { X *p; X *operator->() { return p; } };
int main () { X x; Holder h {&x}; return h->v + 1; }
EOF
emit const_quals <<'EOF'
int main () { const int a = 3; int b = 4; const int *p = &b; int *const q = &b; *q += a; p = &a; return b + a; }
EOF
emit const_member <<'EOF'
struct CM { int v; const int c; CM (): v (1), c (2) {} int get () const { return v + c; } };
int main () { CM cm; return cm.get (); }
EOF
emit const_this_cast <<'EOF'
struct Mut { int v; Mut (): v (0) {} void bump () const { const_cast<Mut *> (this)->v += 3; } };
int main () { const Mut m; m.bump (); return m.v; }
EOF
emit const_reassign_reject <<'EOF'
int main () { const int a = 1; return a; }
EOF

# ============================================================================
# 3. 数组 / 结构 / 联合 / 位域
# ============================================================================
emit arr_partial <<'EOF'
int main () { int a[5] = {1, 2}; return a[3] + a[0] + a[1]; }
EOF
emit arr_nested_init <<'EOF'
struct P { int x; int y[2]; };
int main () { P ps[2] = {{1, {2, 3}}, {4, {5, 6}}}; return ps[0].y[1] + ps[1].x; }
EOF
emit arr_brace_elision <<'EOF'
struct Q { int a, b; };
int main () { Q qs[2] = {1, 2, 3, 4}; return qs[1].a + qs[0].b; }
EOF
emit arr_multidim <<'EOF'
int main () { int m[2][3] = {{1, 2, 3}, {4, 5, 6}}; return m[1][2] + m[0][0] + sizeof (m) / sizeof (m[0][0]); }
EOF
emit arr_decltype_auto <<'EOF'
int main () { int a[] = {1, 2, 3}; auto &r = a; return r[1] + sizeof (a) / sizeof (a[0]); }
EOF
emit str_literal_concat <<'EOF'
int main () { const char *s = "ab" "cd"; return s[2] + s[0]; }
EOF
emit str_array_init <<'EOF'
int main () { char buf[] = "abc"; return buf[0] + buf[3] + (int) sizeof (buf); }
EOF
emit struct_named <<'EOF'
struct N { int m; N (): m (2) {} };
struct S { int m; S (int v): m (v) {} };
int main () { N n; S s (n.m + 3); return s.m; }
EOF
emit struct_anon <<'EOF'
struct Unnamed { struct { int a; } inner; Unnamed (): inner {5} {} };
int main () { Unnamed u; return u.inner.a; }
EOF
emit union_basic <<'EOF'
union U { int i; float f; };
int main () { U u; u.i = 4; return u.i; }
EOF
emit union_anon <<'EOF'
struct A { union { int x; int y; }; A (): x {0} {} };
int main () { A a; a.x = 3; return a.y; }
EOF
emit bitfield_pack <<'EOF'
struct BF { int a : 3; int b : 5; BF (): a (0), b (0) {} };
int main () { BF bf; bf.a = 3; bf.b = 5; return bf.a * 10 + bf.b; }
EOF
emit bitfield_wide <<'EOF'
struct BW { unsigned long w : 40; BW (): w (0) {} };
int main () { BW b; b.w = 5; return (int) b.w; }
EOF
emit bitfield_unnamed <<'EOF'
struct BU { int a : 4; int : 2; int b : 4; BU (): a (0), b (0) {} };
int main () { BU u; return (int) sizeof (BU) + (u.a = 1) + (u.b = 2); }
EOF
emit bitfield_zero <<'EOF'
struct BZ { int z : 0; int a; BZ (): a (3) {} };
int main () { BZ b; return b.a; }
EOF
emit bitfield_member <<'EOF'
struct BM { int f0 : 2; int f1 : 3; };
int main () { BM bm {}; bm.f0 = 1; bm.f1 = 2; return bm.f0 + bm.f1; }
EOF
emit bitfield_ptr_reject <<'EOF'
struct BP { int b : 2; };
int main () { BP p; return (int) sizeof (BP); }
EOF
emit bitfield_compound <<'EOF'
struct B1 { unsigned b : 4; B1 (): b (0) {} };
int main () { B1 y; y.b += 1; return y.b + 4; }
EOF
emit enum_scoped <<'EOF'
enum class E : unsigned char { A = 3, B };
enum Old { X = 1, Y };
int main () { return (int) E::A + (int) E::B + X + Y; }
EOF
enum_neg () {
    emit enum_negative <<'EOF'
enum Neg { N = -1, P = 1 };
int main () { return (N < 0) + (int) N + P + (int) sizeof (Neg); }
EOF
}
enum_neg
emit enum_uvalue <<'EOF'
enum class U: short { V = 4 };
int main () { U u = U::V; return static_cast<int> (u) + 1; }
EOF
emit fwd_params <<'EOF'
struct A; struct B;
struct A { B *b; };
struct B { A *a; int v; B (): v (2) {} };
int main () { B b; A a {&b}; return a.b->v; }
EOF

# ============================================================================
# 4. 构造 / 析构 / 成员初始化
# ============================================================================
emit ctor_default <<'EOF'
struct TA { int m; TA (): m (0) {} TA (int x): m (x) {} };
int main () { TA a (TA (1)); return a.m; }
EOF
emit ctor_copymove <<'EOF'
struct TM { int m; TM (): m (1) {} TM (int x): m (x) {} TM (const TM&) { m = 100; } TM (TM&&) { m = 200; } };
int main () { TM a (2); TM b (a); TM c (4); return c.m + 2; }
EOF
emit ctor_defaultcopy <<'EOF'
struct T2 { int m; T2 (): m (0) {} T2 (int x): m (x) {} T2 (const T2&) = default; };
int main () { T2 a (5); T2 b (a); return b.m; }
EOF
emit ctor_byval <<'EOF'
struct TB { int m; TB (): m (0) {} TB (int x): m (x) {} TB (const TB&) { m = 100; } TB (int x, int): m (x) {} };
int main () { TB a (1); TB b (TB (2)); return b.m + 98; }
EOF
emit ctor_default_copy <<'EOF'
struct TD { int m; TD (): m (0) {} TD (int x): m (x) {} TD (const TD&) = default; };
int main () { TD a (5); TD b (a); return b.m; }
EOF
emit ctor_copyfirst <<'EOF'
struct TC { int m; TC (): m (0) {} TC (const TC&) { m = 100; } TC (int x): m (x) {} };
int main () { TC a (3); TC b (a); TC c (TC (1)); return b.m + c.m - 100; }
EOF
emit ctor_movefirst <<'EOF'
struct TS { int m; TS (): m (0) {} TS (TS&&) { m = 50; } TS (int x): m (x) {} };
int main () { TS a (TS (3)); return a.m; }
EOF
emit ctor_delegate <<'EOF'
struct TG { int m; TG (): m (1) {} TG (int x): m (x + 1) {} TG (const TG& o): TG (o.m) {} };
int main () { TG a (2); TG b (a); return a.m + b.m; }
EOF
emit ctor_delegatetmpl <<'EOF'
struct TX { int m; TX (): m (1) {} template <typename U> TX (U u): m (u + 1) {} TX (const TX& o): TX (o.m) {} };
int main () { TX a (2); TX b (a); return b.m + 96; }
EOF
emit ctor_defaultarg <<'EOF'
struct TW { int m; TW (int x = 4): m (x) {} };
int main () { TW a (1); TW b (TW (2)); return a.m + b.m; }
EOF
emit ctor_copyelision <<'EOF'
struct TE { int m; TE (): m (0) {} TE (const TE&) { m = 100; } };
TE mk () { return TE (4); }
int main () { TE t (4); TE u (t); TE v (mk ()); return v.m + u.m; }
EOF
emit ctor_aggcopyelision <<'EOF'
struct TF { int m; TF (): m (0) {} TF (int x): m (x) {} };
TF mk () { return TF (4); }
int main () { TF t (mk ()); return t.m + 100; }
EOF
emit ctor_nsDMI <<'EOF'
struct TN { int m = 7; int n; TN (int v): n (v) {} };
int main () { TN t (1); return t.m + t.n; }
EOF
emit ctor_nsDMI_brace <<'EOF'
struct TK { int m {3}; int n; TK (int v): n (v + m) {} };
int main () { TK t (1); return t.n; }
EOF
emit ctor_inh <<'EOF'
struct Base { int v; Base (int x): v (x) {} };
struct Derived : Base { using Base::Base; };
int main () { Derived d (3); return d.v; }
EOF
emit ctor_inhov <<'EOF'
struct B1 { int v; B1 (int x): v (x) {} };
struct B2 { int w; B2 (char c): w (c) {} };
struct D : B1, B2 { using B1::B1; using B2::B2; D (int x): B1 (x), B2 ('a') {} };
int main () { D a (5); D b ('x'); return a.v + 1; }
EOF
emit ctor_vbase <<'EOF'
struct V { int v; V (): v (3) {} };
struct D1 : virtual V {};
struct D2 : virtual V { D2 (): V () {} };
int main () { D2 d; return d.v; }
EOF
emit ctor_order <<'EOF'
struct D;
struct A { D &d; A (D &o): d (o) {} void set () const; };
struct D { int v; A a; D (): v (0), a (*this) {} };
void A::set () const { d.v = 42; }
int main () { D x; x.a.set (); return x.v; }
EOF
emit dtor_member <<'EOF'
struct M1 { int *p; M1 (): p (new int (3)) {} ~M1 () { delete p; } };
int main () { M1 m; int v = *m.p; delete m.p; m.p = new int (1); int r = v + *m.p; delete m.p; return r; }
EOF
emit dtor_stack <<'EOF'
struct Guard { int &r; Guard (int &v): r (v) { r = 1; } ~Guard () { r += 2; } };
int main () { int v = 0; { Guard g (v); } return v; }
EOF
emit dtor_order <<'EOF'
int log_[4]; int li = 0;
struct L1 { ~L1 () { log_[li++] = 1; } };
struct L2 : L1 { ~L2 () { log_[li++] = 2; } };
int main () { { L2 x; } return log_[0] * 10 + log_[1]; }
EOF
emit new_delete_arr <<'EOF'
int main () { int *p = new int[3]; p[0] = 1; p[1] = 2; p[2] = 3; int s = p[0] + p[2]; delete[] p; return s; }
EOF
emit new_class <<'EOF'
struct ND { int v; ND (int x): v (x) {} ~ND () {} };
int main () { ND *p = new ND (5); int r = p->v; delete p; return r; }
EOF
emit new_placement <<'EOF'
#include <new>
struct NP { int v; NP (int x): v (x) {} };
alignas (NP) static char buf[sizeof (NP)];
int main () { NP *p = new (buf) NP (4); int r = p->v; p->~NP (); return r; }
EOF
emit new_nothrow <<'EOF'
#include <new>
struct NN { int v; NN (int x): v (x) {} };
int main () { NN *p = new (std::nothrow) NN (2); int r = p ? p->v : 9; delete p; return r; }
EOF
emit new_ops <<'EOF'
struct NO { int v; NO (int x): v (x) {} };
void *operator new (__SIZE_TYPE__, int tag) { static char pool[16]; (void) tag; return pool; }
void operator delete (void *, int) {}
int main () { NO *p = new (1) NO (5); int r = p->v; operator delete (p, 1); return r; }
EOF

# ============================================================================
# 5. 重载 / 转换 / 运算符
# ============================================================================
emit over_rank <<'EOF'
struct WR { operator bool () const { return true; } operator int () const { return 3; } };
int f (int) { return 1; } int f (bool) { return 2; }
int main () { WR w; return f (w) + 1; }
EOF
emit over_ellipsis <<'EOF'
struct EV { int v; EV (): v (0) {} EV (int x): v (x) {} };
int f (int) { return 1; } int f (...) { return 0; }
int main () { return f (1) + 1; }
EOF
emit over_int <<'EOF'
int f (int) { return 1; } int f (...) { return 0; }
int main () { EV_0: ; int g = 2; return f (g) + f (1, 2); }
EOF
emit over_byval <<'EOF'
struct O1 { int m; O1 (): m (0) {} O1 (int x): m (x) {} };
int f (O1) { return 1; } int f (int) { return 2; }
int main () { return f (4) + 1; }
EOF
emit over_byval_reject <<'EOF'
struct O2 { int m; O2 (): m (0) {} O2 (int x): m (x) {} };
int f (O2) { return 1; } int f (int) { return 2; }
int main () { O2 o; return f (o); }
EOF
emit over_refrank <<'EOF'
struct RR { int v; RR (): v (0) {} };
int f (RR &) { return 1; } int f (const RR&) { return 2; }
int main () { RR r; const RR c; return f (r) + f (c); }
EOF
emit over_boolint <<'EOF'
struct BI { operator bool () const { return true; } };
int f (bool) { return 1; } int f (int) { return 2; }
int main () { BI b; return f (b) + f (1); }
EOF
emit over_ambig <<'EOF'
struct AC { int m; AC (): m (0) {} AC (int x): m (x) {} };
int f (AC) { return 1; } int f (const AC&) { return 2; }
int main () { AC a; return f (a) + 1; }
EOF
emit over_call <<'EOF'
struct OC { int v; OC (): v (2) {} int operator() (int x) const { return v + x; } };
int main () { OC o; return o (3) + 1; }
EOF
emit over_shift <<'EOF'
struct OS { int v; OS (): v (4) {} };
OS operator<< (OS o, int x) { o.v += x; return o; }
int main () { OS o; o = o << 1; return o.v; }
EOF
emit over_subscript <<'EOF'
struct OB { int d[3]; int &operator[] (int i) { return d[i]; } const int &operator[] (int i) const { return d[i]; } };
int main () { OB b; b[1] = 5; return b[1] + b[0]; }
EOF
emit over_compound <<'EOF'
struct OA { int v; OA (): v (1) {} OA operator+ (int x) const { OA r; r.v = v + x; return r; } OA &operator+= (int x) { v += x; return *this; } };
int main () { OA a; a = a + 1; a += 2; return a.v; }
EOF
emit over_unary <<'EOF'
struct OU { int v; OU (): v (3) {} OU operator- () const { OU r; r.v = -v; return r; } OU operator~ () const { OU r; r.v = v + 1; return r; } };
int main () { OU u; OU w = -u; return (-w).v; }
EOF
emit over_incpref <<'EOF'
struct OI { int v; OI (): v (5) {} OI &operator++ () { ++v; return *this; } OI operator++ (int) { OI t = *this; ++v; return t; } };
int main () { OI o; ++o; return o++ + 1; }
EOF
emit over_incptr <<'EOF'
struct IP { int m; IP (): m (3) {} };
IP arr[2];
int main () { IP *p = arr; ++p; p->m = 1; return arr[0].m + arr[1].m; }
EOF
emit over_incqual <<'EOF'
struct IQ { int m; IQ (): m (3) {} };
int main () { IQ a[2]; IQ *p = a + 1; p->m = 1; return a[0].m + a[1].m; }
EOF
emit over_incparam <<'EOF'
struct IP2 { int m; IP2 (): m (3) {} };
int f (IP2 *p) { ++p; return (int) (p[0].m + 3); }
int main () { IP2 arr[2]; return f (arr); }
EOF
emit over_ref_ret <<'EOF'
int g = 1;
int &f () { return g; }
int main () { f () = 5; int &&r = f () + 2; return g + r; }
EOF
emit over_ternary_ref <<'EOF'
int a = 1, b = 2;
int &pick (int v) { return v ? a : b; }
int main () { pick (1) = 7; pick (0) = 8; return a + b; }
EOF
emit over_new_delete <<'EOF'
struct ON { int v; ON (int x): v (x) {} };
int main () { ON *p = new ON (3); int r = p->v; delete p; return r; }
EOF
emit over_conv <<'EOF'
struct CV { operator int () const { return 4; } };
int main () { CV c; return (int) c + 1; }
EOF
emit over_explicit <<'EOF'
struct EX { explicit EX (int) {} explicit operator bool () const { return true; } };
int main () { EX e (1); return e ? 2 : 0; }
EOF
emit over_delete_expr <<'EOF'
struct DR { int m; DR (): m (0) {} };
int main () { DR **pp; return (int) (sizeof (pp) + sizeof (*pp)); }
EOF
emit adl_swap <<'EOF'
struct NS { int v; };
void ns_swap (NS &a, NS &b) { NS t = a; a = b; b = t; }
NS &getr (NS &n) { return n; }
void f (const NS &) {}
int main () { NS a {1}, b {2}; ns_swap (a, b); f (getr (a)); return a.v + b.v; }
EOF
emit adl_qual <<'EOF'
struct QT { int m; QT (): m (0) {} };
void qf (QT &) {}
int main () { QT q; qf (q); q.m = 1; return q.m; }
EOF
emit adl_tmpl <<'EOF'
template <typename T> struct S { T v; };
template <typename T> void consume (S<T> &) {}
template <typename T> T &get (S<T> &s) { return s.v; }
int main () { S<int> s {4}; consume (s); int &r = get (s); return r; }
EOF

# ============================================================================
# 6. 模板
# ============================================================================
emit tmpl_fn <<'EOF'
template <typename T> T ident (T v) { return v; }
int main () { return ident (4) + 1; }
EOF
emit tmpl_byval <<'EOF'
struct BV { int m; BV (): m (0) {} BV (int x): m (x) {} };
template <typename T> T id (T v) { return v; }
int main () { BV b (3); return id (b).m; }
EOF
emit tmpl_class <<'EOF'
template <typename T> struct Box { T v; Box (): v (0) {} Box (T x): v (x) {} };
int main () { Box<int> b (5); return b.v; }
EOF
emit tmpl_spec <<'EOF'
template <typename T> struct Kind { static int id () { return 0; } };
template <> struct Kind<char> { static int id () { return 3; } };
int main () { return Kind<int>::id () + Kind<char>::id (); }
EOF
emit tmpl_partspec <<'EOF'
template <typename T> struct Ptr { static int id () { return 1; } };
template <typename T> struct Ptr<T *> { static int id () { return 2; } };
int main () { return Ptr<int>::id () + Ptr<int *>::id (); }
EOF
emit tmpl_nttp <<'EOF'
template <int N> struct Fixed { int a[N]; int sum () const { int s = 0; for (int i = 0; i < N; i++) s += a[i]; return s; } };
int main () { Fixed<2> f {{1, 2}}; Fixed<5> g {{1, 2, 3, 4, 5}}; return f.sum () + g.sum (); }
EOF
emit tmpl_nttp_class <<'EOF'
struct NTP { int v; constexpr NTP (int x): v (x) {} };
template <NTP p> struct Use { static int id () { return p.v + 1; } };
int main () { return Use<NTP (3)>::id (); }
EOF
emit tmpl_auto_nttp <<'EOF'
template <auto V> struct A { static int id () { return (int) V + 1; } };
int main () { return A<3>::id () + A<'a'>::id (); }
EOF
emit tmpl_default <<'EOF'
template <typename T, typename U = int> struct Pair { T a; U b; Pair (T x, U y): a (x), b (y) {} };
int main () { Pair<char, short> p (1, 2); Pair<int, int> q (3, 4); return p.b + q.b + 2; }
EOF
emit tmpl_defaultfn <<'EOF'
template <typename T = int> T twice (T v) { return v * 2; }
int main () { return twice<> (2) + twice (1.0) * 0 + twice<char> (3); }
EOF
emit tmpl_dflt_tmpl <<'EOF'
template <template <typename> class C> struct Uses { C<int> v; Uses (): v {3} {} };
template <typename T> struct Holder { T m; Holder (): m (0) {} };
int main () { Uses<Holder> u; return u.v.m; }
EOF
emit tmpl_pack <<'EOF'
template <typename... T> int count (T... args) { return sizeof... (args); }
template <typename... U> int count2 (U... u) { int arr[sizeof... (u)] = {u...}; int s = 0; for (unsigned i = 0; i < sizeof... (u); i++) s += arr[i]; return s; }
int main () { return count (1, 2, 3) + count2 (1, 2, 3); }
EOF
emit tmpl_pack_fold <<'EOF'
template <typename... T> int add_all (T... v) { return (0 + ... + v); }
template <typename... T> bool all_pos (T... v) { return ((v > 0) && ...); }
int main () { return add_all (1, 2, 3) + (all_pos (1, 2, 3) ? 10 : 0); }
EOF
emit tmpl_pack_cls <<'EOF'
template <typename... T> struct Tup;
template <> struct Tup<> { int size () const { return 0; } };
template <typename H, typename... R> struct Tup<H, R...> { H head; Tup<R...> tail; int size () const { return 1 + tail.size (); } };
int main () { Tup<int, int, int> t {1, {2, {3, {}}}}; return t.size () + t.head; }
EOF
emit tmpl_pack_ambig <<'EOF'
template <typename... T> struct Pack { T... v; };
template <typename... U> struct Wrap { U... w; };
int main () { return (int) sizeof (Pack<>); }
EOF
emit tmpl_inject <<'EOF'
template <typename T> struct A { T m; void g () {} };
template <typename T> struct B : A<T> { void f () { this->g (); } };
int main () { B<int> b; b.m = 4; b.f (); return b.m; }
EOF
emit tmpl_dep_base <<'EOF'
struct Base { int m; Base (): m (2) {} };
template <typename T> struct D : Base { T v; int f () const { return m + (int) v; } };
int main () { D<char> d {3}; return d.f (); }
EOF
emit tmpl_sfinae <<'EOF'
template <typename T> struct HasR { typedef T type; };
template <typename T> typename HasR<T>::type pick (T v) { return v; }
int main () { return pick (2) + 2; }
EOF
emit tmpl_decltype_auto <<'EOF'
template <typename T, typename U> auto add (T a, U b) -> decltype (a + b) { return a + b; }
int main () { auto v = add (1, 2); decltype (v) w = 3; return v + w; }
EOF
emit tmpl_variadic_using <<'EOF'
template <typename... T> struct Over;
struct Node { int v; Node (): v (0) {} };
template <typename T> T idf (T v) { return v; }
int main () { return idf (3) + 1; }
EOF
emit tmpl_special <<'EOF'
template <typename T> T call (T v) { return v; }
template <> int call<int> (int v) { return v + 1; }
template <> int call (int v) { return v + 1; }
int main () { return call (1) + 1; }
EOF
emit tmpl_static_call <<'EOF'
template <typename T> struct ST { static int id () { return 1; } };
int main () { return ST<int>::id () + ST<char>::id (); }
EOF
emit tmpl_using <<'EOF'
template <typename T> struct Using { T v; };
struct Real { int m; Real (): m (2) {} };
template <typename T> struct Holder { typedef T value_type; value_type d; };
int main () { Holder<Real> h; return h.d.m + 4; }
EOF
emit tmpl_typenamerecall <<'EOF'
struct Base { typedef int type; };
template <typename D> struct Derived : D { typename D::type v; };
int main () { Derived<Base> d; d.v = 1; return d.v; }
EOF
emit tmpl_typenamequal <<'EOF'
struct Inner { typedef int type; };
template <typename T> struct Holder { T x; Holder (): x {0} {} };
int main () { Holder<Inner::type> h; return (int) sizeof (h.x); }
EOF
emit tmpl_typenamefn <<'EOF'
struct TT { typedef int type; };
template <typename T> struct Wrap { T v; };
int main () { Wrap<TT::type> w {3}; return w.v; }
EOF
emit tmpl_typenamearr <<'EOF'
struct TA { typedef int type; };
template <typename T> struct Wrap { T a[2]; };
int main () { Wrap<TA::type> w; w.a[1] = 3; return w.a[1]; }
EOF
emit tmpl_typenamepair <<'EOF'
struct TA2 { typedef int type; };
template <typename T> struct Wrap { T m; };
template <typename V> struct Pair { V x; V y; };
int main () { Pair<Wrap<TA2::type>> p; p.x.m = 1; p.y.m = 2; return p.x.m + p.y.m; }
EOF
emit tmpl_typenamescope <<'EOF'
struct TA3 { typedef int type; };
template <typename T> struct Wrap { T m; };
int main () { Wrap<TA3::type>::type q = 2; return q; }
EOF
emit tmpl_typenameinjected <<'EOF'
template <typename T> struct Wrapper { typedef T type; T v; };
template <typename U> struct User { typename U::type m; };
int main () { User<Wrapper<int>> u; u.m = 3; return u.m; }
EOF
emit tmpl_typenamefriend <<'EOF'
template <typename T> struct TA4 { typedef T type; };
struct Outer { TA4<int>::type v; };
int main () { Outer o; o.v = 2; return o.v; }
EOF
emit tmpl_typenamesibling <<'EOF'
template <typename T> struct TA5 { typedef T type; };
template <typename U> struct Sibling { U base; };
struct SiblingImpl { typedef int type; };
template <typename V> struct Use { typename V::type m; };
int main () { Use<Sibling<TA5<int>>> u; u.m = 3; return u.m; }
EOF
emit tmpl_typenamestruct <<'EOF'
template <typename T> struct TA6 { typedef int type; };
struct Derived : TA6<int> { };
int main () { Derived d; Derived::type v = 1; return v; }
EOF
emit tmpl_typenameholder <<'EOF'
template <typename T> struct Holder2 { typedef T value_type; T v; };
template <typename U> struct User2 { typename U::value_type m; };
int main () { User2<Holder2<int>> u; u.m = 4; return u.m; }
EOF
emit tmpl_typenameagg <<'EOF'
template <typename T> struct Holder3 { typedef T value_type; };
int main () { Holder3<int>::value_type v {3}; return v; }
EOF
emit tmpl_typenamespec <<'EOF'
template <typename T> struct TS { typedef T type; int m; };
template <typename T> struct TS<T *> { typedef T type; int m; };
int main () { TS<int *>::type v = 0; TS<int>::type w = 2; return w + v; }
EOF
emit tmpl_typenamedefspec <<'EOF'
template <typename T> struct TD { typedef T type; };
template <> struct TD<char> { typedef int type; };
int main () { TD<char>::type v = 2; TD<int>::type w = 1; return v + w; }
EOF
emit tmpl_typenamealias <<'EOF'
template <typename T> using Ident = T;
struct B { typedef int type; };
template <typename D> struct Holder4 { typedef D d; };
template <typename U> struct Use2 { typename Holder4<U>::d m; };
int main () { Use2<B> u; u.m = 3; return u.m; }
EOF
emit tmpl_alias_tmpl <<'EOF'
template <typename T> struct Holder5 { T m; };
template <typename U> using AliasT = Holder5<U>;
struct B2 { typedef int type; };
template <typename V> struct Use3 { typename V::type m; };
int main () { Use3<B2> u; u.m = 3; return u.m; }
EOF
emit tmpl_alias_sib <<'EOF'
template <typename T> struct Pair2 { T x; T y; };
template <typename T> using IdentT = T;
struct B3 { typedef int type; };
template <typename U> struct Use4 { typename U::type m; };
int main () { Use4<Pair2<B3>> u; u.m = 2; return u.m; }
EOF
emit tmpl_alias_wrap <<'EOF'
template <typename T> struct Wrap2 { typedef T type; };
template <typename U> using WrapAlias = Wrap2<U>;
struct B4 { typedef int type; };
template <typename V> struct Use5 { typename V::type m; };
int main () { Use5<WrapAlias<B4>> u; u.m = 3; return u.m; }
EOF
emit tmpl_wrapbase <<'EOF'
struct B5 { typedef int type; };
template <typename T> struct Wrap3 { T m; };
template <typename U> struct Use6 { typename U::type v; };
int main () { Use6<Wrap3<B5>> u; u.v = 2; return u.v; }
EOF
emit tmpl_wrapbase2 <<'EOF'
struct B6 { typedef int type; };
template <typename T> struct Wrap4 { T m; };
template <typename U> struct Use7 { typename U::type v; };
int main () { Use7<Wrap4<B6>> u; u.v = 2; return u.v; }
EOF
emit tmpl_wrapbase3 <<'EOF'
struct B7 { typedef int type; };
template <typename T> struct Wrap5 { T m; };
template <typename U> struct Use8 { typename U::type v; };
int main () { Use8<Wrap5<B7>> u; u.v = 2; return u.v; }
EOF
emit tmpl_wrapbase4 <<'EOF'
struct B8 { typedef int type; };
template <typename T> struct Wrap6 { typedef T m; };
template <typename U> struct Use9 { typename U::m v; };
int main () { Use9<Wrap6<int>> u; u.v = 5; return u.v; }
EOF
emit tmpl_typenameint <<'EOF'
template <typename T> struct Holder7 { typedef T type; };
int main () { Holder7<int>::type v = 3; return v; }
EOF
emit tmpl_typenamebool <<'EOF'
template <typename T> struct Holder8 { typedef T type; };
int main () { Holder8<bool>::type v = true; return v ? 2 : 0; }
EOF
emit tmpl_typenamestructdef <<'EOF'
struct TD2 { typedef int type; };
template <typename T> struct Holder9 { T x; };
int main () { Holder9<TD2::type> h {4}; return h.x; }
EOF
emit tmpl_typenamespec_call <<'EOF'
template <typename T> struct TS2 { typedef T type; };
int main () { TS2<char>::type v = 3; return v + 1; }
EOF
emit tmpl_typenamefwd <<'EOF'
struct FWD;
template <typename T> struct Holder10 { typedef T type; };
struct FWD { typedef int type; };
int main () { return Holder10<FWD>::type (0) + 1; }
EOF
emit tmpl_typenamefwd2 <<'EOF'
struct FWD2;
template <typename T> struct Holder11 { typedef T type; };
struct FWD2 { typedef int type; };
int main () { Holder11<FWD2>::type v = 2; return v; }
EOF
emit tmpl_typenamefwd3 <<'EOF'
struct FWD3;
template <typename T> struct Holder12 { T m; };
struct FWD3 { typedef int type; };
int main () { Holder12<FWD3> h; h.m.type = 1; return 1; }
EOF
emit tmpl_typenamefwd4 <<'EOF'
struct FWD4;
template <typename T> struct Holder13 { typedef T type; };
struct FWD4 { int v; };
int main () { Holder13<FWD4>::type h; h.v = 2; return h.v; }
EOF
emit tmpl_typenamefwd5 <<'EOF'
struct FWD5;
template <typename T> struct Holder14 { T *p; };
struct FWD5 { int v; };
int main () { FWD5 f {2}; Holder14<FWD5> h {&f}; return h.p->v; }
EOF
emit tmpl_typenamefwd6 <<'EOF'
struct FWD6;
template <typename T> struct Holder15 { typedef T *type; };
struct FWD6 { int v; };
int main () { FWD6 f {2}; Holder15<FWD6>::type p = &f; return p->v; }
EOF
emit tmpl_typenamefwd7 <<'EOF'
struct FWD7;
template <typename T> struct Holder16 { typedef T type; };
struct FWD7 { int v; };
int main () { Holder16<FWD7>::type f {3}; return f.v; }
EOF
emit tmpl_typenamefwd8 <<'EOF'
struct FWD8;
template <typename T> struct Holder17 { T m; };
struct FWD8 { typedef FWD8 type; };
int main () { Holder17<FWD8> h; h.m.type = 2; return 2; }
EOF

# ============================================================================
# 7. 继承 / 虚函数 / 多态
# ============================================================================
emit inh_data <<'EOF'
struct B { int x; B (): x (1) {} };
struct D : B { int y; D (): y (2) {} };
int main () { D d; return d.x + d.y; }
EOF
emit inh_ctor_order <<'EOF'
int seq[4]; int si = 0;
struct B { B () { seq[si++] = 1; } };
struct M { M () { seq[si++] = 2; } };
struct D : B, M { D () { seq[si++] = 3; } };
int main () { D d; return seq[0] * 100 + seq[1] * 10 + seq[2]; }
EOF
emit inh_shadow <<'EOF'
struct B { int v; B (): v (1) {} int f () const { return 1; } };
struct D : B { int v; D (): v (2) {} int f () const { return 2; } };
int main () { D d; B *b = &d; return d.v + b->v + d.f () + b->f (); }
EOF
emit inh_override <<'EOF'
struct B { virtual int f () const { return 1; } virtual ~B () {} };
struct D : B { int f () const override { return 2; } };
int main () { B *p = new D; int r = p->f (); delete p; D d; B &b = d; return r + b.f (); }
EOF
emit inh_abstract <<'EOF'
struct A { virtual int f () const = 0; virtual ~A () {} };
struct D : A { int v; D (int x): v (x) {} int f () const override { return v + 1; } };
int main () { A *p = new D (3); int r = p->f (); delete p; return r; }
EOF
emit inh_final_over <<'EOF'
struct B { virtual int f () const { return 1; } };
struct M : B { int f () const override { return 2; } };
struct L final : M { int f () const final { return 3; } };
int main () { B *p = new L; int r = p->f (); delete p; return r; }
EOF
emit inh_covariant <<'EOF'
struct B { virtual B *clone () { return new B; } virtual ~B () {} };
struct D : B { D *clone () override { return new D; } };
int main () { B *b = new D; B *c = b->clone (); int r = (c != nullptr) ? 3 : 0; delete b; delete c; return r; }
EOF
emit inh_priv <<'EOF'
struct B { int v; B (): v (1) {} };
struct D : private B { using B::v; };
int main () { D d; return d.v; }
EOF
emit inh_prot <<'EOF'
struct B { protected: int v = 2; };
struct D : B { int f () const { return v; } };
int main () { D d; return d.f (); }
EOF
emit inh_virt_inh <<'EOF'
struct V { int v; V (): v (1) {} };
struct A : virtual V {};
struct B : virtual V {};
struct C : A, B { int f () const { return v; } };
int main () { C c; return c.f (); }
EOF
emit inh_diamond_cast <<'EOF'
struct V { int v; V (): v (1) {} };
struct A : virtual V { A () { v = 2; } };
struct B : virtual V { B () { v = 3; } };
struct C : A, B {};
int main () { C c; V *p = &c; return p->v; }
EOF
emit virt_call_during_ctor <<'EOF'
struct B { B () { setup (); } virtual void setup () { v = 1; } public: int v = 0; virtual ~B () {} };
struct D : B { void setup () override { v = 2; } };
int main () { D d; return d.v + 1; }
EOF
emit virt_via_ref <<'EOF'
struct B { virtual int f () const { return 1; } };
struct D : B { int f () const override { return 5; } };
int call (const B &b) { return b.f (); }
int main () { D d; return call (d) + call (B ()); }
EOF
emit pure_mixed <<'EOF'
struct A { virtual int f () const = 0; virtual int g () const { return 2; } };
struct D : A { int f () const override { return 3; } };
int main () { D d; A &a = d; return a.f () + a.g (); }
EOF

# ============================================================================
# 8. 命名空间 / using / 可见性
# ============================================================================
emit ns_basic <<'EOF'
namespace N { int v = 2; int f () { return v + 1; } }
int main () { return N::f (); }
EOF
emit ns_nested <<'EOF'
namespace A { namespace B { int v = 3; } }
namespace C = A::B;
int main () { return A::B::v + C::v; }
EOF
emit ns_anon <<'EOF'
namespace { int hidden = 4; }
int main () { return hidden; }
EOF
emit ns_using <<'EOF'
namespace N { int f (int x) { return x + 1; } }
using namespace N;
int main () { return f (3); }
EOF
emit ns_using_decl <<'EOF'
namespace N { int v = 5; }
using N::v;
int main () { return v; }
EOF
emit ns_inline <<'EOF'
namespace N { inline int g () { return 1; } }
inline namespace M { int h () { return 2; } }
int main () { return N::g () + h (); }
EOF
emit ns_class_member <<'EOF'
namespace N { struct C { static int v; C () {} }; int mk () { return 3; } }
int N::C::v = 7;
int main () { N::C c; return N::C::v + N::mk (); }
EOF
emit friend_basic <<'EOF'
class F { int v = 3; friend int peek (const F &f) { return f.v; } public: F () {} };
int main () { F f; return peek (f); }
EOF
emit friend_class <<'EOF'
class A;
class B { public: int f (const A &a); };
class A { int v = 4; friend int B::f (const A &); public: A () {} };
int B::f (const A &a) { return a.v; }
int main () { A a; B b; return b.f (a); }
EOF
emit friend_tmpl <<'EOF'
template <typename T> class P { T v; public: P (T x): v (x) {} template <typename U> friend U get (const P<U> &p); };
template <typename U> U get (const P<U> &p) { return p.v; }
int main () { P<int> p (5); return get (p); }
EOF
emit access_using <<'EOF'
struct B { public: int x = 1; protected: int y = 2; };
struct D : B { public: using B::y; };
int main () { D d; return d.x + d.y; }
EOF
emit this_qual <<'EOF'
struct TQ { int v; TQ (): v (1) {} void set () const { } int f () const { return v; } };
int main () { TQ t; t.set (); return t.f (); }
EOF

# ============================================================================
# 9. 异常（native 路径支持的部分）
# ============================================================================
emit exc_try <<'EOF'
int main () { int r = 0; try { r = 3; } catch (int e) { r = 100 + e; } return r; }
EOF
emit exc_throw_int <<'EOF'
int main () { int r = 0; try { throw 5; } catch (int e) { r = e; } return r; }
EOF
emit exc_catch_ref <<'EOF'
struct E { int v; E (int x): v (x) {} };
int main () { int r = 0; try { throw E (4); } catch (E &e) { r = e.v + 1; } return r; }
EOF
emit exc_catch_base <<'EOF'
struct B { virtual ~B () {} };
struct D : B { int v = 3; };
int main () { int r = 0; try { throw D (); } catch (B &b) { r = static_cast<D &> (b).v; } return r; }
EOF
emit exc_rethrow <<'EOF'
int inner () { try { throw 2; } catch (int) { throw; } }
int main () { int r = 0; try { inner (); } catch (int e) { r = e + 1; } return r; }
EOF
emit exc_dtor_unwind <<'EOF'
int hits = 0;
struct G { ~G () { hits += 1; } };
int main () { try { G g; throw 1; } catch (int) { } return hits; }
EOF
emit exc_nested <<'EOF'
int main () { int r = 0; try { try { throw 1; } catch (int a) { r = a; try { throw 2; } catch (int b) { r += b; } } } catch (...) { r = 99; } return r; }
EOF
emit exc_noexcept_t <<'EOF'
struct NT { void f () noexcept {} };
int main () { NT n; n.f (); return noexcept (n.f ()) ? 3 : 0; }
EOF

# ============================================================================
# 10. 转换 / 整型 / 其他
# ============================================================================
emit cast_static <<'EOF'
struct B { virtual ~B () {} };
struct D : B { int v = 4; };
int main () { B *b = new D; D *d = static_cast<D *> (b); int r = d->v; delete b; return r; }
EOF
emit cast_dyn_bad <<'EOF'
struct B { virtual ~B () {} };
struct D : B { int v = 4; };
int main () { B *b = new B; D *d = dynamic_cast<D *> (b); int r = (d == nullptr) ? 2 : 9; delete b; return r + 2; }
EOF
emit cast_const <<'EOF'
int main () { const int c = 3; int *p = const_cast<int *> (&c); *p = 4; return c; }
EOF
emit cast_reinterp <<'EOF'
int main () { int a = 0x41424344; char *p = reinterpret_cast<char *> (&a); return p[0] + 1; }
EOF
emit cast_oldstyle <<'EOF'
struct X { int v; X (int x): v (x) {} };
int main () { X x (3); int y = ((X) x).v; return y; }
EOF
emit cast_func <<'EOF'
struct CF { operator int () const { return 3; } };
int main () { CF c; return int (c) + 1; }
EOF
emit cast_class_rvalue <<'EOF'
struct CR { int v; CR (int x): v (x) {} };
int main () { int a = 1; CR c = CR (a); return c.v; }
EOF
emit limit_longlong <<'EOF'
long long f (long long x) { return x * 2; }
int main () { return (int) (f (3) + 4); }
EOF
emit limit_unsigned <<'EOF'
unsigned char c = 255; signed char s = -1;
int main () { return (c == 255) + (s < 0) + (int) sizeof (wchar_t) * 2; }
EOF
emit limit_int128 <<'EOF'
__int128 f (__int128 x) { return x + 3; }
int main () { return (int) f (1); }
EOF
emit limit_sizeof_pack <<'EOF'
template <typename... T> constexpr int n () { return (int) sizeof... (T); }
int main () { return n<int, char> () + n<> (); }
EOF
emit expr_throw_expr <<'EOF'
int main () { int x = 0; if (x == 0) throw 3; return 1; }
EOF
emit stmt_asm_block <<'EOF'
int main () { int a; __asm__ volatile ("movl $3, %0" : "=r" (a)); return a; }
EOF
emit stmt_attribute <<'EOF'
__attribute__ ((always_inline)) inline int f (int x) { return x + 1; }
struct S { int v __attribute__ ((aligned (8))); S (): v (2) {} };
int main () { return f (S ().v); }
EOF
emit stmt_asm_goto <<'EOF'
int main () { int x = 2; asm goto ("" : : : : L); L: return x; }
EOF
emit stmt_static_assert_msg <<'EOF'
struct SA { static constexpr int n = 4; };
static_assert (SA::n > 1, "n must exceed one");
int main () { return SA::n; }
EOF
emit stmt_asm_label <<'EOF'
int main () { int x = 3; { x += 1; } return x; }
EOF
emit expr_lambda <<'EOF'
int main () { auto f = [] (int x) { return x + 2; }; int v = 1; auto g = [v] () { return v + 1; }; return f (2) + g (); }
EOF
emit expr_lambda_init <<'EOF'
int main () { auto h = [x = 4] () mutable { x += 1; return x; }; return h (); }
EOF
emit expr_generic_lambda <<'EOF'
auto id = [] (auto v) { return v; };
int main () { return id (2) + id (3); }
EOF
emit expr_init_lambda <<'EOF'
int main () { auto f = [v = 3] { return v + 1; }; return f (); }
EOF
emit stmt_asm_constexpr <<'EOF'
constexpr int kf () { return 3; }
static_assert (kf () == 3, "constexpr call");
int main () { return kf (); }
EOF
emit stmt_asm_constexpr_branch <<'EOF'
constexpr int kf (int x) { if (x > 0) { return x + 1; } return 0; }
int main () { static int arr[kf (2)]; return 3; }
EOF

echo "generated $N cases into $OUT"

