// D298 交叉夹具（g++ 逐值）—— 被下标的**对象的 cv** 决定成员 `operator[]` 选哪一枚，
// 而选出来的那一枚的返回类型才是模板实参推导看到的元素类型 ([over.sub]/1 +
// [over.match.viable]/1 + [over.match.best]/2)。
//
// 这是 D295 站的「最后一里」，也是真源 18 只 generator TU 的首错本体:
// `gcc/wide-int.h:1777+1782-1783` 的两枚 `operator[]` 返回**两个不同的类**
// (非 const 版 `trailing_wide_int`，const 版 `WIDE_INT_REF_FOR(...)` =
// `generic_wide_int<wide_int_ref_storage<...,false>>`)，而 `gcc/rtl.h:2420` 的对象是
// `const_rtx x`。折掉别名之后仍然「两个候选不一样」，所以只能靠 cv 位选；选错不是报错
// 而是**另一个值** —— 本夹具把两版的返回值写成 201 / 101，错选一眼可见。
//
// 观察点 (与 g++ 逐字节):
//   via_const_ptr=201   const box* → 对象的 cv 从**所指**进来 → const 版
//   via_ptr=101         box*       → 非 const 对象 → 非 const 版 (两枚都可行时它更优)
//   via_const_ref=201   const box& → 引用变量就是被引用对象 ([dcl.ref]/1)
//   via_member=200      const box* → cv 沿成员访问一路传递到 `u.coeffs` 那一层 (下标 0)
//
// 刻意**不**覆盖的形（这一层看不见，留给 cv-on-leaves 那个独立站）：
//   `const arr<2> c; fits (c[0]);` —— `MangleType` 的顶层 cv 只挂在指针/引用上，
//   「对象自身的 cv」(`const 类类型 变量`) 在推导通道里没有表示。此时
//   `object_is_const` 如实给 `None`，`member_operator_ret` 退回「候选折完必须全等才答」，
//   两版类型不等 ⇒ **整条推不出**（诚实硬错），绝不猜一边。所以这条不能写进本夹具:
//   它今天的行为是拒绝，不是错值，把它写进来只会把「拒绝」固化成期望。
#include <cstdio>
using std::printf;

struct ref_res {
  int v;
};
struct val_res {
  int v;
};

template <int N>
class arr {
 public:
  typedef ref_res const_reference;  // 与 `val_res` 是不同的类
  val_res operator[](unsigned int i);
  const_reference operator[](unsigned int i) const;
};

template <int N>
typename arr<N>::const_reference arr<N>::operator[](unsigned int i) const {
  ref_res r;
  r.v = 200 + (int)i;
  return r;
}

template <int N>
val_res arr<N>::operator[](unsigned int i) {
  val_res r;
  r.v = 100 + (int)i;
  return r;
}

struct bundle {
  arr<2> coeffs;
};
struct box {
  bundle u;
};

// 推导通道: 实参类型必须由 `b->u.coeffs[i]` 的元素类型推出。选错重载 ⇒ 推出另一个类
// ⇒ `fits` 被实例化成不同的特化、取到另一个值。
template <typename T>
int fits(const T &x) {
  return x.v;
}

int via_const_ptr(const box *b) { return fits(b->u.coeffs[1]); }
int via_ptr(box *b) { return fits(b->u.coeffs[1]); }
int via_const_ref(const box &b) { return fits(b.u.coeffs[1]); }
// 深一层的同一条链: cv 要能穿过 union/struct 成员传到 `coeffs` 那一层。
int via_member(const box *b) { return fits((b->u).coeffs[0]); }

int main() {
  static box s;
  printf("via_const_ptr=%d\n", via_const_ptr(&s));
  printf("via_ptr=%d\n", via_ptr(&s));
  printf("via_const_ref=%d\n", via_const_ref(s));
  printf("via_member=%d\n", via_member(&s));
  return 0;
}
