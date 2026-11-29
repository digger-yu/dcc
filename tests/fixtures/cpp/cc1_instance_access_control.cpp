// 第 18 轮（续 28）：实例类的访问控制上下文 —— 友元函数模板与成员模板
//
// [temp.friend]/1：类体内
//   template <typename T> friend void gt_ggc_mx (hash_table<T> *);
// 授予的是该函数模板**全部特化**的访问权，且类模板的**每个实例**都带着同一份
// friend 声明（类体被逐实例展开）。真源 `gcc/hash-table.h:515-526` 的六条友元
// 全是这一形，而 `gcc/hash-table.h:1244` 的模板体读 `h->m_entries`（private）：
//
//   template <typename E>
//   inline void gt_ggc_mx (hash_table<E> *h)
//   { if (!ggc_test_and_set_mark (h->m_entries)) return; ... }
//
// dcc 修前把 friend 模板的模板头整条吞掉、按普通 friend 登记成一枚具体函数
// 符号；而使用点那枚特化是 `__dcc_tplfn_gt_ggc_mx_…` 的另一枚符号，两枚 id
// 对不上，于是合法访问被判越权：
//   'm_entries' is a private member of
//   '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'
// （`c/c-decl.cc` 首错）。
//
// 修后：parser 保留模板头并把实体标成 `MemberFn { is_friend: true }`，sema 把
// 名字记进实例的 `ClassInfo::friend_fn_templates`，访问检查把当前函数符号名
// 折回「模板名 + 候选下标」比对（`hash_table` 的友元 = 它每个实例的友元）。
// 同一个类里「成员（模板）读自己的 private」与 `friend struct` 一并钉住。
#include <stdio.h>

struct hasher
{
  typedef int value_type;
  static bool is_empty (int v) { return v == 0; }
  static bool is_deleted (int v) { return v == -1; }
};

struct char_hasher
{
  typedef int value_type;
  static bool is_empty (int v) { return v == 0; }
  static bool is_deleted (int v) { return v == -1; }
};

template <typename Descriptor>
class hash_table
{
  typedef typename Descriptor::value_type value_type;

public:
  hash_table ()
  {
    for (int i = 0; i < 4; i++)
      m_entries[i] = 0;
  }

  // 普通成员函数：读本实例的 private（实例与它的模板「同一上下文」）。
  int count () const
  {
    int n = 0;
    for (int i = 0; i < 4; i++)
      if (!Descriptor::is_empty (m_entries[i])
	  && !Descriptor::is_deleted (m_entries[i]))
	n++;
    return n;
  }

  // 成员函数模板：同一实例的 private 同样可读。
  template <typename U>
  int first_index () const
  {
    for (int i = 0; i < 4; i++)
      if (!Descriptor::is_empty (m_entries[i]))
	return i;
    return -1;
  }

  void put (int i, int v) { m_entries[i] = v; }

private:
  // `hash-table.h:535-556` 同形的私有静态判据：友元模板经限定名访问它们。
  static bool is_empty (value_type v) { return Descriptor::is_empty (v); }

  // `gcc/hash-table.h:515-526` 的真形：带自己的模板形参的 friend 声明。
  template <typename T> friend int gt_ggc_mx (hash_table<T> *);
  template <typename T> friend int gt_pch_nx (hash_table<T> *, int);
  // 非模板友元类仍照旧（`friend struct` 走另一条哨兵路）。
  friend struct probe;

  value_type m_entries[4];
};

// 友元函数模板的特化：访问 hash_table<T> 的 private 成员。
template <typename E>
int gt_ggc_mx (hash_table<E> *h)
{
  int n = 0;
  for (int i = 0; i < 4; i++)
    {
      if (hash_table<E>::is_empty (h->m_entries[i]))
	continue;
      n += h->m_entries[i];
    }
  return n;
}

template <typename E>
int gt_pch_nx (hash_table<E> *h, int base)
{
  return base + h->m_entries[3];
}

// 友元类读另一个实例的 private。
struct probe
{
  int last (hash_table<char_hasher> *h) { return h->m_entries[2]; }
};

int main ()
{
  hash_table<hasher> a;
  a.put (0, 0);
  a.put (1, 5);
  a.put (2, -1);
  a.put (3, 7);

  hash_table<char_hasher> b;
  b.put (0, 0);
  b.put (1, 0);
  b.put (2, 3);
  b.put (3, 0);

  probe p;
  int o1 = a.count ();
  int o2 = a.first_index<int> ();
  int o3 = gt_ggc_mx (&a);
  int o4 = gt_pch_nx (&a, 100);
  int o5 = b.count ();
  int o6 = b.first_index<char> ();
  int o7 = gt_ggc_mx (&b);
  int o8 = p.last (&b);

  printf ("%d %d %d %d %d %d %d %d\n", o1, o2, o3, o4, o5, o6, o7, o8);
  return (o1 == 2 && o2 == 1 && o3 == 11 && o4 == 107 && o5 == 1 && o6 == 2
	  && o7 == 3 && o8 == 3)
	     ? 0
	     : 1;
}
