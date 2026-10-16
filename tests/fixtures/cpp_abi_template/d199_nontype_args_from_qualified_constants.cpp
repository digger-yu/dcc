// D199: 类模板实参是**限定类常量的折叠值**时, 延迟登记的实例键与完整性使用点的键
// 必须归一到同一个实例 —— `gcc/wide-int.h:347` 的
//   typedef generic_wide_int <wide_int_ref_storage
//              <wi::int_traits<T>::is_sign_extended,
//               wi::int_traits<T>::host_dependent_precision> > wide_int_ref;
// 这类写法把两个 `static const` 量 (其中一个还带默认实参) 直接当非类型实参用。
//
// 三条容易各自错位的规则在这里一起钉住:
//   * 常量折叠要在**键计算之前** (D196), 否则别名行与定义行落到两个不同的键上,
//     结果是「别名要求完整 ⇒ 去查一个从没被实例化过的键」;
//   * 前向声明 `template <bool SE, unsigned HDP = 1024>` 带默认实参、定义不带,
//     只传一个实参的调用必须与传两个实参的调用命中同一个实例;
//   * 别名目标不要求完整类型 (D195), 而后面定义对象 / `sizeof` 要求。
#include <cstdio>
#include <cstddef>

namespace wi
{
  template <typename T> struct int_traits {
    static const bool is_sign_extended = true;
    static const unsigned host_dependent_precision = 64u;
  };
}

template <typename storage> class generic_wide_int {
public:
  long val[2];
  generic_wide_int () { val[0] = 0; val[1] = 0; }
  long get () const { return val[0]; }
};

// 前向声明带默认非类型实参; 定义不带 (gcc/wide-int.h:350 与 :1056 的真实分歧)。
template <bool SE, unsigned HDP = 1024> class ref_storage;

typedef generic_wide_int<
    ref_storage<wi::int_traits<int>::is_sign_extended,
                wi::int_traits<int>::host_dependent_precision> > wide_int_ref;

template <bool SE, unsigned HDP> class ref_storage {
public:
  long s[2];
  ref_storage () { s[0] = 0; s[1] = 0; }
};

// 另一个别名走**单个**实参 + 默认实参的路径, 键必须与上面不同 (HDP 不同) 且可实例化。
typedef generic_wide_int<ref_storage<false> > narrow_int_ref;

// 模板侧重复一遍同样的形状 (默认实参 + 依赖限定常量), 并让按值返回出现在**定义**上。
template <typename T>
struct maker {
  static generic_wide_int<ref_storage<wi::int_traits<T>::is_sign_extended,
                                      wi::int_traits<T>::host_dependent_precision> >
  build (long v);
};

template <typename T>
generic_wide_int<ref_storage<wi::int_traits<T>::is_sign_extended,
                             wi::int_traits<T>::host_dependent_precision> >
maker<T>::build (long v)
{
  generic_wide_int<ref_storage<wi::int_traits<T>::is_sign_extended,
                               wi::int_traits<T>::host_dependent_precision> > r;
  r.val[0] = v;
  return r;
}

int main ()
{
  wide_int_ref w;
  w.val[0] = 3;
  narrow_int_ref n;
  n.val[0] = 4;
  wide_int_ref m = maker<int>::build (11);
  printf ("wide=%ld narrow=%ld built=%ld sz_wide=%zu sz_narrow=%zu same=%d\n",
          w.get (), n.get (), m.get (),
          sizeof (wide_int_ref), sizeof (narrow_int_ref),
          sizeof (wide_int_ref) == sizeof (narrow_int_ref));
  return 0;
}
