// 转义记法的**单一真源**回归护栏: 把「同一张转义表曾有九份平行实现」的形状在各
// 自身语境里定住取值 (枚举量初值 / case 标签 / 全局数组内容 / 局部表达式 / 条件编译)。
// 全部投影成整数打印, 只看取到的值与字节数。
//
// 覆盖的历史缺陷 (族 R 归一前每份实现漏的规则不同, 值以 g++ 实测为准):
//   * 枚举量里的 BEL 与八进制 101 —— C++ 那份实现只认 6 种转义, 其余折不出值 (静默丢弃);
//   * case 标签里的十六进制转义    —— 同一份表的漏项, 折不出值时 switch 走 default;
//   * 窄串末尾的未知转义 z         —— 那份表保留反斜杠 (g++ 只留 z 一个字节);
//   * 窄串里的通用字符名           —— 按执行字符集 UTF-8 出两个字节, 而十六进制转义只出 1 字节;
//   * 条件编译里的八进制转义常量   —— 预处理那份表把反斜杠 0 抢在八进制分支前, 静默折成 0。
#include <cstdio>
#include <cstring>

enum {
  E_BEL = '\a',     // 7
  E_OCT = '\101',   // 65
  E_HEX = '\x41',   // 65
  E_NUL = '\0',     // 0
  E_OCT10 = '\010', // 8
};

static const char kNarrow[] = "A\B\z";     // 'A' 'B' 'z' + NUL (未知转义只留字符)
static const char kUcn[] = "\u00e9";          // 执行字符集 UTF-8: C3 A9
static const char kHexByte[] = "\xff\x00"; // 两个字节, strlen 为 1

#if '\101' == 65
static const int kCond = 65;
#else
static const int kCond = 0; // 走错分支 = 预处理侧转义表漏八进制
#endif

int main() {
  printf("enum=%d %d %d %d %d\n", E_BEL, E_OCT, E_HEX, E_NUL, E_OCT10);
  printf("narrow=%d %d %d len=%zu\n", kNarrow[0], kNarrow[1], kNarrow[2],
         strlen(kNarrow));
  printf("ucn=%d %d len=%zu\n", (unsigned char)kUcn[0], (unsigned char)kUcn[1],
         strlen(kUcn));
  printf("hexbyte=%d %d len=%zu\n", (unsigned char)kHexByte[0],
         (unsigned char)kHexByte[1], strlen(kHexByte));
  printf("ifcond=%d\n", kCond);
  int acc = 0;
  switch (7) {
    case '\a':   acc += 7; break;  // case 标签里的转义
    case '\x42': acc += 66; break;
    default: break;
  }
  switch (66) {
    case '\B': acc += 66; break;
    default: break;
  }
  // 局部语境: 与枚举量/case 走的是同一条字面量折叠路径
  int local = '\101';
  printf("local=%d switch=%d\n", local, acc);
  return 0;
}
