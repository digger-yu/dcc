// D302 交叉夹具（g++ 逐值）—— **类型谓词** `__has_trivial_destructor (type-id)`：
// 圆括号里的实参在语法上是类型 ([meta.unary.trait]/1 的 `trait-name ( type-id )`),
// 求值是编译期 `bool` 常量。
//
// 真源入口 `gcc/ggc.h:182-186`:
// ```cpp
// template<typename T> inline bool need_finalization_p () { return !__has_trivial_destructor (T); }
// ```
// 修前 `T` 被当**值**找, 报 `identifier '<类>' is not a value (它登记的类别是 class;
// 使用点: __dcc_tplfn_need_finalization_p_453_…)`, 17 只 generator TU 的榜首。
//
// 判据 (与 g++ 逐条实测对齐, 见下面每一行的期望值):
//   GCC 这个内建说的是「销毁这个对象要不要做任何事」, 不是标准里
//   `is_trivially_destructible` 的「无虚函数 + 无虚基类」那两条 —— 实测
//   `struct P { virtual int f (); }` 给 1、`struct Der : virtual VB` 给 1,
//   而 `struct VD { virtual ~VD () = default; }` 给 0。所以 dcc 的判据是:
//   析构 user-provided ⇒ 0; 析构本身是虚的 ⇒ 0; 否则看直接基类与非静态成员。
//
// 观察点 (打印的就是 `__has_trivial_destructor` 本身, 与 g++ 逐字节):
//   Plain=1 WithDtor=0 DeclaredOnly=0 Defaulted=1 PolyFn=1 VirtualDefaulted=0
//   Holds=0 Derived=0 ArrHolder=0 PtrHolder=1 probe<Plain>=1 probe<WithDtor>=0
#include <cstdio>
using std::printf;

struct Plain {
  int v;
};
struct WithDtor {
  int v;
  ~WithDtor() {}
};
struct DeclaredOnly {
  int v;
  ~DeclaredOnly();  // 声明了、本 TU 没写体: g++ 仍答「不平凡」
};
struct Defaulted {
  int v;
  ~Defaulted() = default;
};
struct PolyFn {
  virtual int f() { return 1; }
};
struct VirtualDefaulted {
  virtual ~VirtualDefaulted() = default;
};
struct Holds {
  WithDtor w;
  int v;
};
struct Derived : WithDtor {
  int z;
};
struct ArrHolder {
  WithDtor a[2];
};
struct PtrHolder {
  WithDtor *p;
};

template <typename T>
struct box {
  T v;
};

// 依赖形参那一形: `T` 必须先被代入实参类型, 谓词才答得出 (三条替换路都要认这一位)。
template <typename T>
int probe() {
  return __has_trivial_destructor(T) ? 1 : 0;
}

int main() {
  printf("%d %d %d %d %d %d %d %d %d %d %d %d\n",
         (int)__has_trivial_destructor(Plain),
         (int)__has_trivial_destructor(WithDtor),
         (int)__has_trivial_destructor(DeclaredOnly),
         (int)__has_trivial_destructor(Defaulted),
         (int)__has_trivial_destructor(PolyFn),
         (int)__has_trivial_destructor(VirtualDefaulted),
         (int)__has_trivial_destructor(Holds),
         (int)__has_trivial_destructor(Derived),
         (int)__has_trivial_destructor(ArrHolder),
         (int)__has_trivial_destructor(PtrHolder),
         probe<Plain>(),
         probe<WithDtor>());
  return 0;
}
