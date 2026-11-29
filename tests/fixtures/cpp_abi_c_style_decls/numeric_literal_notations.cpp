// 数字字面量记法的**单一真源**回归护栏：把「同一判据曾有五份平行实现」的所有形状在
// 六个语境里各自定住取值（枚举量初值 / 数组维度 / 全局静态初值 / case 标签 / 局部初值 /
// 表达式操作数）。全部投影成整数打印，只验证取到的**值**，不依赖浮点 printf 格式化。
//
// 覆盖的历史缺陷（族 R 归一前，各份实现漏的规则不同）：
//   * 0xBEEF  —— 枚举量那份实现按「字母且非 x/X/b/B」剥后缀, 剥成 0xBEE (48879->3054);
//   * 1'000   —— C++14 数字分隔符, 只有部分实现认;
//   * '\a'    —— 枚举量那份实现只认 6 种转义, 其余一律折不出值 (静默丢弃);
//   * 0b101 / 0755 —— 多基数, 模板那份实现只认 0x 与十进制;
//   * -0x10   —— 前导一元符号;
//   * 0xFFFFFFFFFFFFFFFF —— 超出 i64, 旧的 from_str_radix(..).unwrap_or(0) **静默给 0**;
//   * 0x1e + 3 —— 十六进制里 e 是数字, 旧的回接谓词把它粘成单个 token 再静默给 0 (D59);
//   * case 0x004e —— 旧的整/浮分类只看 contains('e'), 误判成浮点后 case 标签折不出 (D59);
//   * .5e-1   —— 前导点形式的词法截断文本是 .5e, 回接谓词必须容忍首位是 '.' (D51)。
#include <cstdio>

enum E {
  A = 0xBEEF,   // 以字母结尾的十六进制: 后缀剥除不得吃掉数字
  B = 1'000,    // C++14 数字分隔符
  C = '\a',     // 字符字面量转义 (与字符串字面量共用同一个解码器)
  D = 0b101,    // 二进制
  F = 0755,     // 前导 0 八进制
  H = -0x10,    // 前导一元负号
  I = 0xFFu,    // 无符号后缀
};

static char buf[0x10]; // 数组维度用十六进制

// 全局静态初值: 超出 i64 的字面量要按 [lex.icon] 推出的类型取**位模式**,
// 而不是旧实现的静默 0。
static unsigned long long big = 0xFFFFFFFFFFFFFFFFULL;
static long long high = 0x7FFFFFFFFFFFFFFFLL;
static unsigned int umax = 0xFFFFFFFFu;

int
main (void)
{
  printf ("enum=%d,%d,%d,%d,%d,%d,%d\n",
	  (int)A, (int)B, (int)C, (int)D, (int)F, (int)H, (int)I);
  printf ("dim=%d\n", (int)sizeof (buf));
  printf ("big=%llu high=%lld umax=%u\n", big, high, umax);

  int acc = 0;
  switch (3)
    {
    case 0x004e:
      acc += 1;
      break;
    case 1'000:
      acc += 2;
      break;
    case 3:
      acc += 0x1e + 3; // 十六进制的 e 是数字: 不得把 `+ 3` 吞进字面量
      break;
    case '\a':
      acc += 8;
      break;
    }
  printf ("switch=%d\n", acc);

  double le = .5e-1; // 前导点 + 负指数
  printf ("dotexp=%d loc=%d\n", (int)(le * 100), 0x004e);
  return 0;
}
