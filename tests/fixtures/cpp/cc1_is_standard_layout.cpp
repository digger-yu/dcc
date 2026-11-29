#include <stdio.h>
#include <type_traits>

template <typename T>
struct box { T value; };

template <typename T>
struct select {
  using type = typename std::conditional<
    std::is_standard_layout<T>::value, box<T>, T>::type;
};

struct Plain { int a; char b; };
struct Base { int i; };
struct Derived : Base { char c; };
struct FieldChild : Base {};
struct WithRef { int &r; };
struct Virtual { virtual void f(); };
class Mixed { public: int a; private: int b; };
union Union { int i; double d; };
enum Color { Red };

struct R {};
struct Q {};
struct S : R {};
struct T : Q {};
struct Distinct : S, T {};
struct RepeatedQ {};
struct RS : RepeatedQ {};
struct RT : RepeatedQ {};
struct Repeated : RS, RT {};
struct BitDerived : Base { unsigned : 3; };

namespace a { struct Shadow { int x; }; }
namespace b { struct Shadow { int &x; }; }
using IntAlias = int;

static_assert(__is_standard_layout(Plain), "plain");
static_assert(!__is_standard_layout(Derived), "derived");
static_assert(!__is_standard_layout(WithRef), "reference field");
static_assert(!__is_standard_layout(Virtual), "virtual method");
static_assert(!__is_standard_layout(Mixed), "mixed access");
static_assert(__is_standard_layout(Union), "union");
static_assert(__is_standard_layout(Color), "enum");
static_assert(__is_standard_layout(FieldChild), "inherited field");
static_assert(__is_standard_layout(Distinct), "distinct empty bases");
static_assert(!__is_standard_layout(Repeated), "repeated empty base");
static_assert(!__is_standard_layout(BitDerived), "unnamed bit-field");
static_assert(__is_standard_layout(a::Shadow), "namespace a");
static_assert(!__is_standard_layout(b::Shadow), "namespace b");
static_assert(__is_standard_layout(IntAlias), "alias");

int main() {
  select<Plain>::type plain;
  select<Derived>::type derived;
  plain.value.a = 7;
  derived.c = 9;
  printf("%d %d\n", plain.value.a, derived.c);
  return 0;
}
