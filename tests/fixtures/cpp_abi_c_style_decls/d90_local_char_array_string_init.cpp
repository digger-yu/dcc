// D90: 局部**字符数组**由字符串字面量初始化 ([dcl.init.string]) 在 native C++
// 管线里被静默丢弃。两处根因，缺一不可：
//   * `src/cpp/parser.rs::parse_init_declarator` 的两条数组分支（定长
//     `is_array && Assign`、省略最外层边界 `suffix.deduce_outer && Assign`）对
//     非列表初值「仅消费不建模」：D23 修好了 `= {…}` 那一半，字符串那一半留着
//     —— 实测 `char l1[] = "hello"` 在 AST 里就是 `init: None`（整个字面量节点
//     不存在，全程序只剩 printf 格式串一个 `Expr::String`），后端连「有一个初始化
//     式」都不知道。边界推导（D24）本来就是对的，所以缺的只有初值。
//   * `src/cpp/lower_ir.rs` 的 `HirStmtKind::Decl` 对聚合只用 `lower_init_value` +
//     `InstKind::Cast{ty: Array}`，而 `lower_init_list` 把内容写进**临时**数组并
//     返回它的地址 —— 被声明对象自己的存储从未被写。SSA 又只能表达标量/指针操作数,
//     所以这条路对「一个数组值」根本不存在正确形态。
// 修法与 C 前端同一条真源：`VarDecl{ty: Array, init: Expr::String}` 交给 codegen
// 的「字符数组用字符串字面量初始化」分支逐字节复制 + 零填充；native 侧用既有容器
// `InstKind::PreservedDecl` 把这条声明原样送进去（重建时跳过自动声明），字节账
// 与管线里其它字面量同一处（`decode_string_escapes` + [lex.string] 终止符）。
//
// 判据全部是逐值：这一处错了不报错，只是读到未初始化栈垃圾（改动前实测
// 16 形里 14 形为 `-6 -42 13 127` 一类的栈内容，g++ 是字面量字节）。
//
// 刻意不覆盖的正交缺口（放开只会把一种错值换成另一种没验证过的错值）：
//   * `static char s[] = "abc"`：静态存储局部的存储不在栈帧上，实测把初值接上后
//     读回 `127 0 0`（不接时是确定的 `0 0 0`，g++ 是 `115 99 0`）—— 与 D23 对
//     `static` 数组同一条码住「不拿静默错值换静默垃圾」；
//   * 装不下边界的 `char c[2] = "hi"`（本就不合法规则）与元素非字符的
//     `int a[4] = "abc"`：parser 门控直接不接，维持改动前的逐字行为；
//   * 多维 `char s[2][3] = "ab"`（brace elision 的另一族）与 `char *p[] = "abc"`；
//   * 宽字符字面量：C++ 词法层没有 `L"…"` / `u8"…"` 前缀，本形不可能出现；
//   * `buf[i]++` / `(*p)++` = §0.3 D92；`buf[i++] += 5`（复合赋值把左侧降两遍，
//     [expr.ass]/6 要求只求值一次）= §0.3 D91。
#include <cstdio>
#include <cstring>

// 省略最外层边界: 长度 = 解码字节数 + 1。
static void
f_deduced ()
{
  char l1[] = "hello";
  printf ("f_deduced %d %d %d %d %d %d\n", l1[0], l1[1], l1[3], l1[4], l1[5],
	  (int) sizeof (l1));
}

// 定长边界: 尾部零填充到整个数组。
static void
f_fixed ()
{
  char g[8] = "abc";
  printf ("f_fixed %d %d %d %d %d\n", g[0], g[2], g[3], g[6], g[7]);
}

// 边界恰好等于「解码字节数 + \0」: 这是门控接受的下界 (`char c[2] = "hi"` 那种
// 装不下的形本就不合法规则, 门控不接, 见文件头)。
static void
f_exact ()
{
  char c[3] = "hi";
  printf ("f_exact %d %d %d\n", c[0], c[1], c[2]);
}

// 转义按解码后的字节记账, 不是源文本字符数; \x80 在 signed char 里是 -128。
static void
f_escapes ()
{
  char e[] = "a\nb\xff";
  signed char s[] = "\x80\x7f";
  printf ("f_escapes %d %d %d %d %d | %d %d %d\n", e[0], e[1], e[2], e[3], e[4],
	  s[0], s[1], s[2]);
}

// 相邻字面量拼接是一条字面量 ([lex.string]/16)。
static void
f_concat ()
{
  char t[] = "xy"
	     "z";
  printf ("f_concat %d %d %d %d\n", t[0], t[1], t[2], t[3]);
}

// unsigned char 同样按字节初始化 (元素宽 1)。
static void
f_uchar ()
{
  unsigned char u[] = "ab";
  printf ("f_uchar %d %d %d\n", u[0], u[1], u[2]);
}

// const 字符数组: 初值同样要物化, const 只限制后续写入。
static void
f_const ()
{
  const char k[] = "kk";
  printf ("f_const %d %d %d\n", k[0], k[1], k[2]);
}

// 超过 D23 就地物化叶子预算 (64) 的长串照样对: 本站走的是 codegen 整块拷贝,
// 不是在 IR 里灌 N 条字节 store。
static void
f_long ()
{
  char L[] = "0123456789012345678901234567890123456789012345678901234567890123456789";
  printf ("f_long %d %d %d %d %d\n", L[0], L[68], L[69], L[70], (int) sizeof (L));
}

// 指针初始化 (char *p = "…") 是另一条既有路径, 本件必须一个字节都没改动它。
// 不断言 `p == "hello"`: 字面量是否合并是实现定义的, 它不是本件的判据。
static void
f_pointer_untouched ()
{
  const char *p = "hello";
  printf ("f_pointer_untouched %d %d %d\n", p[0], p[4], (int) strlen (p));
}

// 数组可写 (非 const): 覆盖一个字节后其余仍是字面量内容 + 零尾巴。
static void
f_mutable ()
{
  char w[] = "abc";
  w[0] = 'Z';
  printf ("f_mutable %d %d %d %d\n", w[0], w[1], w[2], w[3]);
}

// D88 的 s5 形: 局部字符数组 + 指针遍历到 NUL。改动前数组里没有 NUL,
// 这个循环会越过数组读到栈垃圾 (实测 6 而非 5)。
static void
f_walk_to_nul ()
{
  char str[] = "hello";
  char *sp = str;
  int n = 0;
  while (*sp++)
    n++;
  printf ("f_walk_to_nul %d %d %d\n", n, (int) (sp - str), (int) strlen (str));
}

// 下标遍历与按值返回: 读侧的形状 (Index / 返回元素) 同样取到物化后的字节。
static int
f_return_element ()
{
  char l1[] = "hello";
  int sum = 0;
  for (int i = 0; i < 5; i++)
    sum += l1[i];
  printf ("f_return_element %d\n", sum);
  return l1[1];
}

// 同一函数里两个字符数组 + 一个 int 数组: 三种物化路径不得互相污染
// (D23 的 int 列表支与 D90 的字符串支在同一处 `HirStmtKind::Decl` 分派)。
static void
f_mixed ()
{
  char a[] = "ab";
  int n[3] = { 10, 20, 30 };
  char b[5] = "cd";
  printf ("f_mixed %d %d | %d %d %d | %d %d %d\n", a[0], a[2], n[0], n[1], n[2],
	  b[0], b[3], b[4]);
}

int
main ()
{
  f_deduced ();
  f_fixed ();
  f_exact ();
  f_escapes ();
  f_concat ();
  f_uchar ();
  f_const ();
  f_long ();
  f_pointer_untouched ();
  f_mutable ();
  f_walk_to_nul ();
  int got = f_return_element ();
  printf ("f_return_element_ret %d\n", got);
  f_mixed ();
  return 0;
}
