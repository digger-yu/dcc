// 缺陷 D391：函数模板的形参类型是**命名空间作用域的枚举**时，调用点解析不到
// 模板（E0500 'f' not found in qualified name）。枚举类型进 `MangleType` 后只带
// 短名，推导环境里没有它的身份；限定调用 `n::f(4, n::A)` 与非限定调用
// `f(4, A)`（在命名空间内）同形失败。
//
// 修法：模板推导环境登记枚举常量（裸名 + `ns::name` 两把键，冲突记 None 保守
// 拒），`infer_expr_ty` 认识 `Ident` 与 `QualifiedAccess` 两种写法。本站钉住：
// 限定调用、命名空间内非限定调用、enum class 作实参、同一枚举类型推导两次。
#include <cstdio>

namespace n {
enum e { A, B };
enum class C { X = 5, Y };

template <class T> int f(T x, e v) { return (int)x * 10 + (int)v; }
template <class T> int h(T t) { return (int)t; }
template <class T> int k(T a, T b) { return (int)a * 10 + (int)b; }

int g() { return f(4, A); }
int q() { return f(2, B) + (int)B; }
}  // namespace n

int main() {
  printf("qualified=%d\n", n::f(4, n::A));
  printf("unqualified=%d\n", n::g());
  printf("second=%d\n", n::q());
  printf("enumclass=%d\n", n::h(n::C::X));
  printf("enumclass2=%d\n", n::k(n::C::Y, n::C::X));
  return 0;
}
