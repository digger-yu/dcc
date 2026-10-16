// D199 机制 #2: **成员访问 (`x.m` / `p->m`) 本身就是一个「要求完整类型」的使用点**,
// 而当被访问的对象声明成**引用**时, 它常常是该特化在整个 TU 里唯一的使用点。
//
// 形状逐字取自 `gcc/wide-int.h`:
//   :775   class GTY(()) generic_wide_int : public storage
//   :350   template <bool SE, bool HDP = true> class wide_int_ref_storage;  (前向声明带默认实参)
//   :1056  template <bool SE, bool HDP> class wide_int_ref_storage : public wi::storage_ref
//   :347   typedef generic_wide_int <wide_int_ref_storage<false> > wide_int_ref;
//   :1442  template <int N> inline FIXED_WIDE_INT (N)
//          fixed_wide_int_storage <N>::from (const wide_int_ref &x, signop sgn) { ... x.len ... }
//
// 为什么这一条必须存在: [basic.types]/4 说引用/指针所指**不**要求完整类型, D195 据此
// 把别名目标、引用形参、函数指针签名全部判为 `Need::Deferred` (本夹具同时守住这个契约:
// `extern int via_ref (const wide_int_ref &)` 与 `typedef ... ref_fn` 都不许实例化)。
// 可 `from` 体里的 `x.len` 要求 `wide_int_ref` 的**目标**完整。dcc 此前没有把这个使用点
// 送进实例化工作表 (收集器 `RefSink::vars` 只建了半边, `CppExpr::Member` 那条臂只递归
// 子表达式), 于是 `generic_wide_int<wide_int_ref_storage<false>>` 永远不开实例, 表现是
// generator 24/26 与 `gcc/cp` 几乎全部 TU 的同一首错 (且**不带源位置**):
//   invalid use of incomplete type '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'
// 修复点: `src/cpp/native.rs` 的 `CppExpr::Member | CppExpr::PtrMember` 臂 +
// `RefSink` 的词法作用域栈 (`enter_fn_scope` / `declare_var` / `lookup_var`)。
//
// 默认非类型实参也在这里一起钉住: 前向声明写 `<bool SE, bool HDP = true>`、定义写
// `<bool SE, bool HDP>`、别名只传 **一个** 实参 (`<false>`) —— 延迟登记的键与完整性
// 使用点的键必须是同一个实例, 否则「实例化了但没定义」。
typedef long int HOST_WIDE_INT;

namespace wi
{
  struct storage_ref
  {
    const HOST_WIDE_INT *val;
    unsigned int len;
    unsigned int precision;
    storage_ref (const HOST_WIDE_INT *v, unsigned int l, unsigned int p)
      : val (v), len (l), precision (p) {}
  };
}

template <typename Storage> class generic_wide_int;
template <bool SE, bool HDP = true> class wide_int_ref_storage;
template <int N> class fixed_wide_int_storage;

typedef generic_wide_int<wide_int_ref_storage<false> > wide_int_ref;

template <typename Storage>
class generic_wide_int : public Storage
{
public:
  generic_wide_int () {}
};

template <bool SE, bool HDP>
class wide_int_ref_storage : public wi::storage_ref
{
public:
  wide_int_ref_storage () : storage_ref (0, 0, 64) {}
};

template <int N>
class fixed_wide_int_storage
{
public:
  static int from (const wide_int_ref &, int);
};

template <int N>
inline int fixed_wide_int_storage<N>::from (const wide_int_ref &x, int k)
{
  // 全 TU 唯一要求 `wide_int_ref` 完整的地方 (两处实例化 N=64 与 N=32)。
  return (int) x.len + (int) x.precision + k + N;
}

// 引用形参与函数指针签名都不要求完整类型 —— 这三行不得触发实例化 (D195 契约)。
extern int via_ref (const wide_int_ref &);
typedef int (*ref_fn) (const wide_int_ref &, int);
extern ref_fn pick ();

ref_fn pick () { return &fixed_wide_int_storage<64>::from; }

int via_ref (const wide_int_ref &x) { return (int) x.val[0] + (int) x.len; }

#include <cstdio>
#include <cstddef>

int main ()
{
  static const HOST_WIDE_INT backing[2] = { 5, 9 };
  wide_int_ref w;
  w.val = backing;
  w.len = 2;
  w.precision = 64;
  // 同一个 `from` 的两个 N 实例: 每个体里的成员访问都要能触发同一个别名特化。
  printf ("from64=%d from32=%d picked=%d\n",
          fixed_wide_int_storage<64>::from (w, 1),
          fixed_wide_int_storage<32>::from (w, 2),
          pick () != 0);
  printf ("via_ref=%d size=%zu off_val=%td off_len=%td\n",
          via_ref (w), sizeof (wide_int_ref),
          (const char *) &w.val - (const char *) &w,
          (const char *) &w.len - (const char *) &w);
  return 0;
}
