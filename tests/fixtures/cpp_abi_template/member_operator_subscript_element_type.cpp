// D295 交叉夹具（g++ 逐值）—— 类类型的 `E[I]` 就是 `E.operator[](I)`，而**元素类型**
// 是那个成员运算符的返回类型 ([over.sub]/1 + [over.match.oper]/3.2)。这条在类型推导
// 通道里原先无处可查: `TplEnv` 的表只收 `MemberFn` (按成员函数名建键), 运算符那条
// `CppDecl::OperatorFn` 整条不进任何表, 于是 `infer_expr_ty` 的下标臂对类类型一律
// 返回 `None` (D284 的「不猜」) ⇒ 模板实参推导静默跳过 ⇒ sema 只剩裸模板名 ⇒
// 真源 GCC `gcc/rtl.h:2420` 的 `wi::fits_shwi_p (CONST_POLY_INT_COEFFS (x)[i])` 报
// `'fits_shwi_p' not found in qualified name` (generator 组件 18/34 TU 的榜首首错)。
//
// 本站的另一半是**书写身份**: GCC `gcc/wide-int.h:1777+1782-1783` 把同一个类型的两枚
// `operator[]` 写成两种拼法 —— 非 const 版返回 TU typedef (`trailing_wide_int`),
// const 版返回**实例自己的成员别名** (`typename trailing_wide_ints<N>::const_reference`)。
// [dcl.typedef]/1: 别名与它命名的是同一个类型, 所以这不是歧义; 而候选表的比较只折得动
// TU typedef, 折不动成员别名链 ⇒ 同一个类型被判成两个候选 ⇒ 整条推不出。修法是在
// **注册表还在手边的那一刻** (登记实例类的成员运算符时) 沿唯一真源
// `TemplateRegistry::resolve_type_chain` 折一次, 见 `fold_operator_ret`。
//
// 观察点 (与 g++ 逐字节):
//   nonconst=100 101   非 const 对象选非 const 版
//   const=7 8          const 对象选 const 版 (两版返回类型**书写不同、类型相同**)
//   fits=1 1           两版各自驱动一次 `fits(T)` 推导 = 本站主形状
//   reffits=1 1        同一推导落在**引用形参**上 (D289 的牙: 临时量必须传地址)
//   val=109            元素类型还能当值用: 两版相加 (101 + 8)
#include <cstdio>
using std::printf;

struct storage {
  int v;
};

// TU typedef: 与下面成员别名的目标是同一个类型。
typedef storage element_t;

template <int N>
class ints {
 public:
  typedef element_t const_reference;  // 实例自己的成员别名
  element_t operator[](unsigned int i);
  const_reference operator[](unsigned int i) const;
};

template <int N>
typename ints<N>::const_reference ints<N>::operator[](unsigned int i) const {
  storage s;
  s.v = 7 + (int)i;
  return s;
}

template <int N>
element_t ints<N>::operator[](unsigned int i) {
  storage s;
  s.v = 100 + (int)i;
  return s;
}

// 推导通道: 实参类型必须由 `a[i]` 的元素类型推出来, 否则 `fits` 永不被实例化。
template <typename T>
int fits(const T &x) {
  return x.v > 0 ? 1 : 0;
}

template <typename T>
int fits_val(T x) {
  return x.v > 0 ? 1 : 0;
}

int main() {
  ints<2> a;
  const ints<2> c;
  printf("nonconst=%d %d\n", a[0].v, a[1].v);
  printf("const=%d %d\n", c[0].v, c[1].v);
  printf("fits=%d %d\n", fits_val(a[0]), fits_val(c[1]));
  printf("reffits=%d %d\n", fits(a[0]), fits(c[1]));
  printf("val=%d\n", a[1].v + c[1].v);
  return 0;
}
