// 第 18 轮（续 14）：**new 表达式的类型拼写与实例请求**。
//
// 真源：`gcc/debug.h:264` `typedef hash_map<const_tree, int>
// decl_to_instance_map_t;` 与 `:268`/`:274` 的
// `new decl_to_instance_map_t (count)` —— 这枚别名在本 TU 里**只以 `new`
// 表达式按值使用**（`gcc/timevar.h:132` 的成员别名 `child_map_t` 是同一形）。
//
// 修前 `CppExpr::New (ty, args)` 的类型拼写在收集器那一臂被整枚丢掉
// （`New (_, args)` 只下钻实参），`new <别名>` 于是从不发出实例化请求；
// 被推迟的实例只剩前向壳，使用点按 [expr.new]/4（`new` 要求完整类型）报
// `invalid use of incomplete type '__dcc_template_hash_map_…'`
// （`c-family/c-lex.cc` / `c-family/c-pch.cc` 的首错）。
//
// 判据：[temp.inst]/2 的用法表 —— `new T` 要求 T 完整；别名只是另一个名字，
// 完整性要求必须穿透到别名目标（`map_alias_t` → `pair_box<const void *, int>`）。
// 实例请求落在别名目标的特化上，不是别名本身。
//
// 夹具用 `sizeof (new T (…))`：new 表达式不评值（不产生 `operator new` 调用，
// 夹具用主机 gcc 链接），但类型仍必须完整 —— 正是本轮要钉的那一问。

#include <stdio.h>

template <typename K, typename V>
struct pair_box
{
  K key;
  V value;

  explicit pair_box (int n = 0) : key (0), value (n) {}
  int size () const { return value; }
};

/* 第一形：命名空间级别名（真源 debug.h 的 decl_to_instance_map_t） */
typedef pair_box<const void *, int> map_alias_t;
/* 别名链：完整性要求要逐层穿透到目标特化 */
typedef map_alias_t map_alias2_t;

int alias_new_bytes ()
{
  return (int) sizeof (new map_alias_t (13));
}

int alias_chain_new_bytes ()
{
  return (int) sizeof (new map_alias2_t (5));
}

/* 第二形：类型操作数直接写 template-id（不经别名） */
int direct_new_bytes ()
{
  return (int) sizeof (new pair_box<const void *, int> (1));
}

int main ()
{
  printf ("%d %d %d\n", alias_new_bytes (), alias_chain_new_bytes (),
	  direct_new_bytes ());
  return 0;
}
