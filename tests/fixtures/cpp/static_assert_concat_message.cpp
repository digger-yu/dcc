// D72 交叉夹具: `static_assert` 消息为**相邻字符串字面量拼接** ([assert] / [lex.string]/16)。
//
// 缺陷形状: libcpp `identifiers.cc:122` 首错 —— `static_assert (offsetof (cpp_hashnode,
// ident) == 0, "..." "..." "...")` 的消息是跨行多段相邻字符串字面量。此前
// `parse_static_assert_decl` 的消息位只 `bump()` 单个 StringLit, 撞到第二段字符串时
// `expect_c_tok(RParen)` 失败 → 整条 static_assert 被顶层容错降级成 `CppDecl::Opaque`
// → sema `unsupported opaque declaration`。修复让消息位走 `parse_expr`, 复用
// `parse_primary` 的相邻字面量拼接真源。
//
// 本夹具只含**语义完全确定**且全部为真 (g++/dcc 都必须编过) 的断言: 单串 (护栏: 与
// 既有格式逐字节一致的往返) / 单行多段拼接 / 跨行多段拼接 / 带转义段的拼接。被断言的
// 事实 (`sizeof` 常量) 参与 main 的实际求和, 产出确定 stdout 与 g++ 逐字节比对。
#include <cstdio>

struct P
{
  int x;
  int y;
};

// 单串消息: 护栏 —— 修复后单串形态须与改前逐字节一致 (带外层引号还原)。
static_assert (sizeof (P) == 8, "P is two ints");

// 单行多段相邻拼接。
static_assert (sizeof (int) == 4, "platform "
                                  "assumes a 4-byte int");

// 跨行多段拼接 (identifiers.cc:122 原形: 消息分多行)。
static_assert (sizeof (P) == 2 * sizeof (int),
               "struct P must be"
               " exactly two"
               " int members");

// 带转义内容的拼接段。
static_assert (sizeof (char) == 1, "a\tb"
                                    "c\n");

int
main ()
{
  // 让被断言的事实参与实际计算, 产出确定的 stdout (不止"编过")。
  int sum = (int) sizeof (P) + (int) sizeof (int) + (int) sizeof (char);
  printf ("sum=%d\n", sum);
  // 8 + 4 + 1 = 13
  return sum == 13 ? 0 : 1;
}
