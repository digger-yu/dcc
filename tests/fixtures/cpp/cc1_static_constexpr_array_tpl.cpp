// CC1 站 (GCC `gcc/tree-core.h:2393-2408` 的真实形状):
//   template <int N> struct tree_code_type_tmpl {
//     static constexpr enum tree_code_class tree_code_type[] = { … };
//   };
//   template <int N> constexpr enum tree_code_class
//     tree_code_type_tmpl<N>::tree_code_type[];
//   #define TREE_CODE_CLASS(CODE) \
//     tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]
//
// [class.static.data]/1: 静态数据成员是**有链接的对象**, 类内初值 (C++17 起
// 隐式 inline) 与类模板实例的成员都由类定义给出定义。修前 dcc 的读侧发
// `Global(符号)`, 实体发射那一半只认类外定义, 于是类内初值数组在 lower 期落进
// 「全局表里查不到 ⇒ 替引用者分配栈槽」的旧兜底: 读到未初始化栈内存 (每次运行
// 不同)。非模板类与「类内初值 + 类外定义」两形作对照列。
#include <stdio.h>

enum tree_code_class
{
  tcc_exceptional,
  tcc_constant,
  tcc_type,
  tcc_declaration
};

template <int N>
struct tree_code_type_tmpl
{
  static constexpr enum tree_code_class tree_code_type[] = {
    tcc_exceptional, tcc_constant, tcc_type, tcc_declaration
  };
};

template <int N>
constexpr enum tree_code_class tree_code_type_tmpl<N>::tree_code_type[];

#define TREE_CODE_CLASS(CODE) \
  tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]

// 非模板对照: 同一形状的具体类 (类内初值 + 类外定义)。
struct plain_codes
{
  static constexpr int table[3] = { 11, 22, 33 };
};

constexpr int plain_codes::table[3];

// 运行期下标: 常量下标可以在读取口折成字面量, 变量下标必须走真实符号。
static int gi = 1;

// 取首地址 (ODR-用) + 指针下标: 没有真实符号就过不了链接。
static const enum tree_code_class *
codes_base ()
{
  return tree_code_type_tmpl <0>::tree_code_type;
}

int
main ()
{
  printf ("%d %d %d\n", (int) TREE_CODE_CLASS (0), (int) TREE_CODE_CLASS (2),
	  (int) TREE_CODE_CLASS (gi + 1));
  printf ("%d %d %d\n", plain_codes::table[0], plain_codes::table[1],
	  plain_codes::table[gi]);
  const enum tree_code_class *p = codes_base ();
  printf ("%d %d\n", (int) p[gi], (int) p[3]);
  return 0;
}
