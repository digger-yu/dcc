// D614: 别名模板的登记键必须带**声明处的命名空间链** ([basic.link]/4 + [temp.alias]),
// 且目标文本里的相对别名名也按同一层补全 —— 否则两枚同名别名模板并成一格 (后登记覆盖),
// 限定书写两形读到同一个值且零诊断。
// 覆盖面 (逐行打印, 与 g++ 逐值对照):
//   ① 两命名空间各一枚同名 `Al`, 限定书写 `p::Al` / `q::Al` 各折各的目标
//   ② 别名套别名: `Al2 = Al1<T>`, 第二层展开落在**声明它的那一层**
//   ③ 嵌套命名空间: 键是整条链 (`a::b::N`)
//   ④ 同一命名空间里的**裸名书写**照旧命中 (收紧不许变成假拒)
#include <cstdio>

namespace n1 { template <class T> struct w1 { static const int v = 1; }; }
namespace n2 { template <class T> struct w2 { static const int v = 2; }; }

namespace p {
template <class T> using Al = n1::w1<T>;
template <class T> using Al1 = n1::w1<T>;
template <class T> using Al2 = Al1<T>;
}  // namespace p

namespace q {
template <class T> using Al = n2::w2<T>;
template <class T> using Al1 = n2::w2<T>;
template <class T> using Al2 = Al1<T>;
}  // namespace q

namespace a { namespace b { template <class T> using N = n1::w1<T>; } }

namespace r {
template <class T> using Al = n1::w1<T>;
int bare() { return (int) Al<int>::v; }
}  // namespace r

int main() {
    printf("two_owners %d %d\n", (int) p::Al<int>::v, (int) q::Al<int>::v);
    printf("alias_of_alias %d %d\n", (int) p::Al2<int>::v, (int) q::Al2<int>::v);
    printf("nested_chain %d\n", (int) a::b::N<int>::v);
    printf("bare_in_owner %d\n", r::bare());
    return 0;
}
