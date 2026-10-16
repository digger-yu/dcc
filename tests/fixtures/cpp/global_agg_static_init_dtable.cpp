// D62 回归夹具: 全局**聚合对象**的链接期静态初值必须覆盖 libcpp `dtable`
// 的全部成员形状 (旧行为: 只要有一个成员不可表示, 整个聚合被拒, 报
// "static initializer that is not representable at link time")。
//
// dtable 的真实形状是
//   { do_##name, (const uchar *)#name, sizeof #name - 1, origin, flags }
// 逐成员覆盖:
//   1. 函数名衰减成函数指针 (裸名 `do_x`、`&do_x`、函数指针 typedef cast)
//   2. 字符串字面量 cast 成 `const unsigned char *` 指针初值
//   3. `sizeof "字面量" - 1` (作用域无关的编译期常量, 需 parser 折叠)
//   4. 枚举成员 + 位或算术成员 (`origin`, `1|2`)
//
// 验证点以 `return N` 编号; 编译期可证的量用 `static_assert` 卡死。
// 函数指针槽不只验非空 —— 通过**实际调用**证明那个地址就是正确的函数,
// 而非随便一个非零值 (链接期重定位指向错对象时值也可能非零)。

typedef int (*handler)(int);
enum origin_t { KANDR = 3, STDC89 = 4 };

struct directive {
  handler h;
  const unsigned char *name;
  unsigned short length;
  unsigned char origin;
  unsigned char flags;
};

// 三个被取址的函数: 裸名 / &名 / 函数指针 cast 各用一条, 返回值互不相同,
// 使"指向正确函数"可被运行期区分 (同值巧合不可作证据, 见夹具规范)。
int do_a(int x) { return x + 1; }
int do_b(int x) { return x + 2; }
int do_c(int x) { return x + 3; }

static const directive dtable[] = {
    // handler 槽: 函数名衰减
    { do_a, (const unsigned char *)"define", sizeof "define" - 1, KANDR, 1 | 2 },
    // &函数 与裸函数同值
    { &do_b, (const unsigned char *)"undef", sizeof "undef" - 1, STDC89, 4 | 8 },
    // 函数指针 typedef cast
    { (handler)do_c, (const unsigned char *)"if", sizeof "if" - 1, KANDR, 0 },
};

// `sizeof #name - 1` 是纯编译期常量: 字符串长度 + 终结符 - 1 = 字节数。
static_assert(sizeof "define" == 7, "sizeof 字符串含终结符");
static_assert(sizeof "" == 1, "空字符串的 sizeof 是 1");

int probe() {
  // 成员 3: `sizeof "define" - 1` = 6 (parser 折叠的字符串 sizeof)。
  if (dtable[0].length != 6) return 1;
  if (dtable[1].length != 5) return 2;
  if (dtable[2].length != 2) return 3;
  // 成员 4: 枚举 + 位或算术。
  if (dtable[0].origin != 3) return 4;
  if (dtable[0].flags != (1 | 2)) return 5;
  if (dtable[1].origin != 4) return 6;
  if (dtable[1].flags != (4 | 8)) return 7;
  if (dtable[2].flags != 0) return 8;
  // 成员 2: 字符串 cast 指针 —— 逐字节内容证明槽里就是 rodata 里那个串
  // (本后端对静态指针 `->`/下标有已知缺陷, 用等价的 `*(p + n)` 形态)。
  if (*(dtable[0].name + 0) != 'd') return 9;
  if (*(dtable[0].name + 5) != 'e') return 10;
  if (*(dtable[0].name + 6) != '\0') return 11;
  if (*(dtable[1].name + 0) != 'u') return 12;
  if (*(dtable[2].name + 1) != 'f') return 13;
  // 成员 1: 函数指针 —— 实际调用证明地址就是正确的函数, 三条各不同值。
  if (dtable[0].h(10) != 11) return 14;
  if (dtable[1].h(10) != 12) return 15;
  if (dtable[2].h(10) != 13) return 16;
  return 0;
}

int main() { return probe(); }
