// D320: 字符串字面量在**常量求值**里必须是一个「内容已知的对象」 ([expr.const]/5)。
//
// 修前的形状不是「编不过」而是「空过」: 折不出常量时 `check_static_assert` 只打印
// 警告并放行 (D196 的既有姿态), 于是 `deref("a") == 97` 这类断言一条都没被检查,
// 门禁读数看着是绿的。真正的判据是双向的 —— 本夹具钉住「右值算得出」, 反例
// (写一个必须失败的断言) 钉在同源的单元测试
// `native::tests::d320_string_literal_is_a_known_content_object` 里, 因为只有
// 正例能同时被 g++ 与 dcc 编过并跑出同一个答案。
//
// 覆盖的是同一份对象模型的消费形状:
//   * 字面量下标 `"ab"[1]`、字面量指针窗口 `*("ab" + 1)`;
//   * 指针形参的解引用 `deref("Z")`, 以及 `p == nullptr`;
//   * 递归里的 `s + 1` (逐元素移动, 不是按字节);
//   * 具名 `constexpr char[]` 的内容 (含 `\0` 终止符 —— 长度的递归就靠它收尾);
//   * GCC `configure` C++14 门禁第 11 块 `11__test_constexpr` 的**模板**形状
//     (`strlen_c<char>`: 依赖类型 `const CharT *const`, 定义处写 `unsigned long constexpr`)。
// 运行期那一半同时验证对象真的被物化 (D323 那条链), 不是只有常量折叠看得见它。
#include <cstdio>
#include <cstddef>

constexpr char msg[] = "hi there";
constexpr char second = "ab"[1];
constexpr char window = *("ab" + 1);

constexpr int deref(const char *s)
{
  return *s;
}

constexpr int isnull(const char *p)
{
  return p == nullptr ? 1 : 2;
}

constexpr unsigned long len_r(const char *s, unsigned long acc)
{
  return *s ? len_r(s + 1, acc + 1) : acc;
}

// GCC configure 的真实拼写: function-specifier 在类型**之后**, 形参是依赖类型。
template <typename CharT>
unsigned long constexpr
strlen_c_r(const CharT *const s, const unsigned long acc) noexcept
{
  return *s ? strlen_c_r(s + 1, acc + 1) : acc;
}

template <typename CharT>
unsigned long constexpr
strlen_c(const CharT *const s) noexcept
{
  return strlen_c_r(s, 0UL);
}

static_assert(second == 'b', "literal subscript must fold to the second character");
static_assert(window == 'b', "pointer window then deref must fold");
static_assert(msg[0] == 'h' && msg[8] == '\0', "named const array content");
static_assert(deref("Z") == 90, "deref of a literal argument");
static_assert(isnull(nullptr) == 1 && isnull("x") == 2, "null pointer comparison");
static_assert(len_r("example", 0) == 7UL, "recursive length over a pointer window");
static_assert(len_r("", 0) == 0UL, "the terminating NUL ends the recursion");
static_assert(strlen_c("example") == 7UL, "gcc configure 11__test_constexpr");
static_assert(strlen_c("") == 0UL, "empty literal through the template");

int main()
{
  int a = second;
  int b = window;
  int c = msg[3];
  int d = deref("Z");
  int e = isnull(nullptr);
  int f = (int)len_r("example", 0);
  int g = (int)strlen_c("example");
  int h = (int)strlen_c("");
  int i = (int)sizeof(msg);
  printf(
      "second=%d window=%d msg3=%d deref=%d isnull=%d len_r=%d strlen_c=%d empty=%d sz=%zu\n",
      a, b, c, d, e, f, g, h, (size_t)sizeof(msg));
  return 0;
}
