// D199: 别名特化作为**函数定义的按值返回类型** —— `gcc/wide-int.h` 的主流形状
// (`:1074` 起成百条 `inline wide_int_ref get_range (...) { ... }`)。
//
// 三个易错点同时钉住:
//   1. 别名目标本身不要求完整类型 ([temp.inst]/2, D195) —— `typedef` 那一行不得实例化;
//   2. 但**定义**（有体）的按值返回要求完整 ([dcl.fct]/6) —— 返回对象要能求尺寸;
//      纯声明则不要求。判据只有 `body.is_decl` 这一个位, 收集端与 sema 端共用。
//   3. `wide_int_ref_storage` 的前向声明带默认非类型实参 (`template <bool SE,
//      bool HDP = true>`), 定义不带 (`template <bool SE, bool HDP>`), 而别名只传
//      **一个** 实参 —— 延迟登记的实例键与完整性使用点的键必须是同一个实例。
#include <cstdio>
#include <cstddef>

template <typename storage> class generic_wide_int {
public:
  long val[2];
  generic_wide_int () { val[0] = 0; val[1] = 0; }
  typedef long ref_t;
  ref_t get () const { return val[0]; }
};

template <bool SE, bool HDP = true> class wide_int_ref_storage;   // 前向声明: 带默认实参

typedef generic_wide_int<wide_int_ref_storage<false> > wide_int_ref;   // 不得在此实例化

template <bool SE, bool HDP> class wide_int_ref_storage {              // 定义: 不带默认
public:
  long s[2];
  wide_int_ref_storage () { s[0] = 0; s[1] = 0; }
};

// 纯声明: 按值返回不要求完整类型。
wide_int_ref declared_only ();

// 定义: 按值返回要求完整类型 ⇒ 特化必须在这里被隐式实例化。
inline wide_int_ref get_range (int prec)
{
  wide_int_ref w;
  w.val[0] = prec;
  return w;
}

// 只有别名目标 + sizeof (要求完整) 的组合。
std::size_t size_of_alias () { return sizeof (wide_int_ref); }

int main ()
{
  wide_int_ref a = get_range (7);
  wide_int_ref b = get_range (30);
  printf ("a=%ld b=%ld sz=%zu\n", a.get (), b.get (), size_of_alias ());
  return 0;
}
