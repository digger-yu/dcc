// D316 / D63: 枚举量作**非类型模板实参**时, 折出来的必须是它自己的值。
//
// 原状: [`cpp_const_eval::eval_cpp_const`] 手上只有一张「名字→整数」的环境表, 这张
// 表从不收录枚举量。`template <int N> struct answer { static const int value = N; };`
// 写 `answer<E_A>::value` 时, 单态化代进成员初值的那一枚是裸名 `Ident("E_A")` ——
// 折不出。而发射端把「折不出」当正常值发射: 实测产物是 `movsxd -88(%r13), %rax`,
// 读一枚从未写过的栈槽, 每次运行给出不同的数 (静默错值, 本项目红线)。
// `gcc/unpack-c.h` / `gcc/varasm.cc` 一类真实码里枚举量出现在数组边界与位掩码上,
// 同一条缺口在那里给出的是**布局错**而不只是取值错。
//
// 判据双向 (§5): 正例逐条得出 g++ 的真值; 反例 (`== 66`) 由
// `d316_enumerator_as_nontype_template_argument_folds` 单测钉成**必须报错** ——
// 折不出时 `static_assert` 只警告并放行, 只测正例等于没测。
//
// 覆盖面按「同一个入口的三个消费位点」排: 裸名、由枚举量推出来的枚举量、
// 作用域枚举的限定拼写 (`(int)C::Red`)、数组边界、`switch` 的 `case` 标签。
#include <cstdio>

enum E
{
  E_A = 65,
  E_B = E_A + 2,
  E_C = 1 << 3
};

enum class C : unsigned
{
  Red = 3,
  Green = Red + 1
};

template <int N> struct answer
{
  static const int value = N;
};

int main ()
{
  int bounds[E_B];
  printf ("plain=%d %d %d\n", (int)E_A, (int)E_B, (int)E_C);
  printf ("nttp=%d %d %d\n", answer<E_A>::value, answer<E_B>::value,
          answer<E_C>::value);
  printf ("scoped=%d %d\n", answer<(int)C::Red>::value,
          answer<(int)C::Green>::value);
  printf ("bound=%zu\n", sizeof bounds);
  int sw = 65;
  switch (sw)
    {
    case E_A:
      printf ("case=A\n");
      break;
    case E_B:
      printf ("case=B\n");
      break;
    default:
      printf ("case=none\n");
    }
  return 0;
}
