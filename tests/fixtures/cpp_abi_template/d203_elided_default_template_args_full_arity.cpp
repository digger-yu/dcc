// D203: **省略的默认模板实参必须在「特化匹配 / 实例 key / 实例类名」之前补齐到主模板
// 声明的完整元数** ([temp.arg]/9: 省略的尾部实参在使用点即代入其默认; [temp.type]/1:
// `S<false>` 与 `S<false,true>` 是同一个特化、同一个类型)。
//
// 真源形状取自 `gcc/wide-int.h`:
//   :350  template <bool SE, bool HDP = true> class wide_int_ref_storage;   (默认只在声明上)
//   :353  typedef generic_wide_int <wide_int_ref_storage <false> > wide_int_ref;  (只给 1 个实参)
//   :427  template <typename T> struct int_traits;                          (主模板只有前置声明)
//   :1106 template <bool SE, bool HDP> struct int_traits <wide_int_ref_storage <SE, HDP> >
//                                                             ;             (模式按 2 段书写)
// 元数不归一时, 1 段的使用点与 2 段的模式**段数不符 -> 偏特化永不匹配**, 取值退到只有
// 前置声明的主模板。同一个缺陷在 dcc 里打印成两条不同的首错 (所以只数通过数会低估它):
//   - 基类位置 (`struct box : tr<X>`):  `base class '..._n0' not found`   (generator 24/26)
//   - 直接访问位置 (`tr<S<false>>::v`):  `undeclared tpl static access: v` (gcc/cp 整组)
//
// 省略式与完整式在这里**成对**出现, 二者必须给出同一个值、同一个 `sizeof`/偏移, 并且是
// 同一个类实体。类型身份那一半尤其要紧: 名字来源不一致时同一个类会有两个实体 (一个有
// 类体、一个只有壳), 基类子对象偏移与 traits 取值都会漂 —— 比「编不过」更糟的静默错值。
//
// 形状 B (`bool D = SE`) 守住 [temp.param] 的另一半: 默认实参可以**引用更早的形参**,
// 补齐时代入的必须是本次已定型的实参**值**, 不能把形参名原样留在实例 key 里。
//
// 已知边界 (与元数无关, 故不在本夹具里, 各自另有站点):
//   - 先用 `box<S<false> > be;` 建实例、**再**写 `tr<S<false> >::v` 的 TU 内顺序会报
//     `base class '..._n0_n1' is incomplete` —— 把默认实参全部写出 (`S<false, true>`) 同样
//     复现, 所以那是「同一特化先实例化后再做静态成员访问会把类降级成不完整占位」的独立缺陷;
//   - 用**别名**当模板实参 (`typedef S<false> ea; box<ea>`) 报 `base class '..._tr_ea'
//     not found` —— 别名未被穿透, 与元数无关。
#include <cstdio>
#include <cstddef>

// ---- 形状 A: 默认实参是闭合常量 (`bool D = true`), 对应 wide-int.h:350 ----
template <bool SE, bool D = true> struct S { long x; char c; };

// 主模板只有前置声明 (对应 `int_traits` 在 wide-int.h:427)。
template <typename T> struct tr;
// 偏特化按**完整元数**书写 (对应 wide-int.h:1106)。
template <bool B, bool D> struct tr< S<B, D> > { static const int v = 7; long pad; };

// 依赖基类本身是一个 template-id (对应 wide-int.h:1026: 偏特化的基类又是另一个
// `int_traits` 实例化)。
template <typename X> struct box : tr<X> { };

// ---- 形状 B: 默认实参**引用更早的形参** (`bool D = SE`) ----
template <bool SE, bool D = SE> struct U { long y; };
template <bool B, bool D> struct tr< U<B, D> > { static const int v = 11; long pad; };
template <typename X> struct ubox : tr<X> { };

int main ()
{
  // 直接访问位置 (不是基类), 省略式与完整式必须同为 7 —— 两条书写走同一次偏特化匹配。
  printf ("direct_elided=%d direct_written=%d\n",
          tr<S<false> >::v, tr<S<false, true> >::v);

  // 形状 B: `U<true>` 补齐成 `U<true,true>`、`U<false>` 补齐成 `U<false,false>`;
  // 两个实例都命中同一条按完整元数书写的模式, 且互不串值。
  printf ("u_elided=%d u_written=%d\n", tr<U<true> >::v, tr<U<true, true> >::v);

  // 基类位置: 省略式与完整式都要拿到偏特化体里的 `v` 与 `pad` (主模板只有前置声明,
  // 匹配失败时这里不是「值算错」而是根本没有类体)。
  box<S<false> > be;
  box<S<false, true> > bw;
  be.pad = 100;
  bw.pad = 200;
  printf ("base_elided=%d base_written=%d\n", be.v, bw.v);

  ubox<U<false> > uf;
  printf ("ubox_elided=%d ubox_written=%d\n", uf.v, ubox<U<false, false> > ().v);

  // 布局: 省略式与完整式必须是同一份对象布局 (漏一个基类子对象会整体漂移)。
  S<false> a; S<false, true> b;
  a.x = 3; b.x = 4;
  printf ("size_s=%zu size_s2=%zu size_box=%zu size_u=%zu pad_off=%td x_off=%td c_off=%td\n",
          sizeof (a), sizeof (b), sizeof (be), sizeof (U<false>),
          (const char*) &be.pad - (const char*) &be,
          (const char*) &a.x - (const char*) &a,
          (const char*) &a.c - (const char*) &a);
  printf ("assign=%ld\n", a.x + b.x);
  return 0;
}
