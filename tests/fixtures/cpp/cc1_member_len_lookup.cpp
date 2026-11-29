// 第 18 轮（续 11）：成员名 `len` / `length` 的查找缺口（两形都来自 cc1 首错）。
//
// 形一 —— `c-family/c-lex.cc` 的 `member 'len' not found`。
//   真源 `gcc/wide-int.h:1289` 的 `wide_int_storage::from`：
//     static wide_int from (const wide_int_ref &x, unsigned int p, signop sgn)
//       { ... x.len ... }
//   `wide_int_ref` = `generic_wide_int <wide_int_ref_storage <false> >`，而 `len`
//   在更下一层 `wi::storage_ref`（`wide_int_ref_storage` 的基类）。成员查找沿
//   基类链走；链上那枚基类实例此刻若还只有壳（它的定义排在用点之后），旧实现
//   把「还没建」报成 `member 'len' not found`，且报错不带使用点。
//   判据 [class.member.access]/2：成员访问要求对象（含其基类链）完整 —— 链断在
//   不完整基类上时必须如实报这一格，交给拉前链先把它建出来。
//   下面按真源的三层结构摆出这条链：模板基类 + 两层继承 + **类外**成员定义。
//
// 形二 —— `c-family/c-attribs.cc` 的 `member 'length' not found`。
//   真源 `c-family/c-attribs.cc:5407` 的 `if (!spec.length ())`（`std::string
//   spec`）。dcc 的 `<string>` 替身缺 `length ()`（[string.accessors]/1：与
//   `size ()` 同值），补上后这条使用点才成立。这里用 unevaluated 的 `decltype`
//   钉住这枚成员的存在：本夹具由 host `gcc` 链接（不经 libstdc++），`decltype`
//   不产生任何 `std::string` 运行期引用。
//
// 期望输出（两编译器逐字一致）：`7 7 7 32 8`，退出码 0。

#include <string>
#include <stdio.h>

// host `gcc` 链接时不带 libstdc++，而 dcc 对含 `<string>` 的 TU 会发一条
// `DW.ref.__gxx_personality_v0`（.data 里存地址）。这里自备空桩只为让对照夹具
// 保持零运行期依赖；两侧都不会调用它（没有异常被抛出）。
extern "C" void __gxx_personality_v0 () {}

namespace wi
{
  // 真源 `wi::storage_ref`：`len` 就落在这一层（派生链的最底层）。
  class storage_ref
  {
  public:
    storage_ref () : val (0), len (0), precision (0) {}

    unsigned int val;
    unsigned int len;
    unsigned int precision;

    unsigned int get_len () const { return len; }
  };
}

// 与真源同形：`template <bool SE, bool HDP = true> class wide_int_ref_storage;`
// 先声明、后定义，且默认实参写在**声明**上。
template <bool SE, bool HDP = true>
class ref_storage;

// 真源 `template <typename storage> class generic_wide_int : public storage`
template <typename storage>
class gwi : public storage
{
public:
  gwi () {}
  // 基类是依赖名（`storage`），所以按 [temp.dep.type] 必须经 `this->` 访问
  // 继承来的字段 —— 真源 `generic_wide_int` 的成员体正是这一形。
  unsigned int get_len () const { return this->len; }
};

// 真源 `typedef generic_wide_int <wide_int_ref_storage <false> > wide_int_ref;`
// —— 这行写在 ref_storage 定义**之前**，只要求声明，不要求完整。
typedef gwi<ref_storage<false> > wide_int_ref;

template <bool SE, bool HDP>
class ref_storage : public wi::storage_ref
{
public:
  ref_storage () : wi::storage_ref () {}
};

// 真源里 `from` / `to_shwi` 这些成员体都写在**类外**，体里直接读 `x.len`：
// 成员查找要沿 wide_int_ref → ref_storage<…> → wi::storage_ref 三层走。
class reader
{
public:
  unsigned int first_len (const wide_int_ref &x) const;
  unsigned int second_len (const wide_int_ref &x) const;
};

unsigned int
reader::first_len (const wide_int_ref &x) const
{
  return x.len;
}

unsigned int
reader::second_len (const wide_int_ref &x) const
{
  return x.get_len ();
}

int
main ()
{
  wide_int_ref x;
  x.len = 7;
  x.precision = 32;
  reader r;

  // 形二：[string.accessors]/1 的 `length ()`（unevaluated，不产生运行期引用）。
  typedef decltype (((std::string *) 0)->length ()) len_ty;

  printf ("%u %u %u %u %d\n", r.first_len (x), r.second_len (x), x.len, x.precision,
	  (int) sizeof (len_ty));
  return 0;
}
