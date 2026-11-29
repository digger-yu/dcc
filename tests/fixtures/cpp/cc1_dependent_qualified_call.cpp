// 第 18 轮（续 38）: 依赖限定名作 callee 时被当成类型构造。
//
// 真源 `gcc/vector-builder.h:347`（GCC 15.3.0）:
//
//   poly_uint64 nelts = Derived::nelts_of (vec1);
//
// `Derived` 是类模板 `vector_builder<T, Shape, Derived>` 的**模板形参**，
// `nelts_of` 不是本类的成员（`vector-builder.h:98` 只是文档约定，由 CRTP 派生类
// 以静态成员函数提供）。[temp.dep.type]/[temp.dep.expr] 说 `Derived::nelts_of`
// 是**依赖限定名**，定义点不能按 [expr.type.conv]/1 当成类型名解析。
//
// dcc 的 native 走查修前对任何限定 callee 都交回 `Class(末段)`：
//   * 定义点（头段还是形参 `Derived`）直接假定末段是类型；
//   * 代入后的实例体里 callee 写成 `derived_builder::nelts_of`，头段已是具体类，
//     也没有去问属主类的成员表。
// 于是 `u64pack nelts = Derived::nelts_of (vec);` 向 `u64pack` 发一条
// `Class("nelts_of")` 的构造需求，catch-all 构造模板被代出 `const nelts_of&`
// 形参注入实例类体，sema 解析该形参类型时硬错
// `unknown class type: nelts_of (使用点: __dcc_template_poly_int_n1_ulong)`
// （夹具里实例名是 `__dcc_template_u64pack`）。
//
// 下面的类按真源摆出同形：`poly_int` 的 catch-all 构造模板（`gcc/poly-int.h:386`）、
// CRTP 的 `builder<…>`（本类不声明 `nelts_of`）、派生类提供静态成员函数。
// 判据是**编译期**的（native 走查实例体），运行期只取标量字段，不依赖 `poly_int`
// 的拷贝/返回值语义（那是另一族独立缺陷）。

#include <stdio.h>

// 真源 `gcc/poly-int.h:386` 的 catch-all 构造模板的同一形。
template <typename T>
struct poly_int
{
  poly_int () : coeff (0) {}
  poly_int (const poly_int &) = default;

  template <typename ...Cs>
  poly_int (const Cs &... cs);

  T coeff;
};

template <typename T>
template <typename ...Cs>
poly_int<T>::poly_int (const Cs &... cs) : coeff (0)
{
  (void) sizeof... (cs);
}

typedef poly_int<unsigned long> poly_uint64;

// 真源 `gcc/vector-builder.h:111`：CRTP 宿主。本类**不声明** `nelts_of`
// （它只出现在 `:98` 的文档注释里），依赖派生类提供。
template <typename T, typename Shape, typename Derived>
struct builder
{
  // 真源 `vector-builder.h:347` 的同一行：以依赖限定名调用作初始化式。
  template <typename V>
  int build (V vec)
  {
    poly_uint64 nelts = Derived::nelts_of (vec);
    return (int) nelts.coeff + 1;
  }
};

// 真源 `gcc/rtx-vector-builder.h:54` 同形：派生类以静态成员函数提供 CRTP 接口。
struct rtx_builder : builder<int, int, rtx_builder>
{
  static poly_uint64 nelts_of (int x)
  {
    poly_uint64 r;
    r.coeff = (unsigned long) x;
    return r;
  }
};

int main ()
{
  rtx_builder b;
  printf ("%d\n", b.build (41));
  return 0;
}
