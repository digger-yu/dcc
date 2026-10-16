// 缺陷 (libcpp probe top-1: `member 'val' not found`, 3/16 TU `expr init lex`):
//
// GCC libcpp `include/cpplib.h` 的 `struct cpp_token` 里
//     union cpp_token_u {
//       struct cpp_identifier node;
//       struct cpp_string str;
//       unsigned int token_no;
//       ...
//     } val;
// —— 一个**具 tag** 的聚合体 (`union cpp_token_u`) 在类内**内联定义**，闭合 `}`
// 之后紧跟**成员声明符** `val;`。全树 12 个 `.cc` 经 `token->val.str.len` /
// `token->val.node.node` 使用它 (cpplib.h:290，另有 :932 `parm;` / :981 `exp;`)。
//
// 这是 D18 (elaborated `class Tag m;`) 修法的**遗留形状**：`src/cpp/parser.rs::
// parse_member_decl` 的 defines 前瞻命中「内联聚合定义」时路由到
// `parse_aggr_decl`，而 `parse_aggr_decl_impl` 对**具 tag** 定义只发类本身、
// **丢弃尾随实例声明符** (旧注释「变量实例罕见, 忽略实例名」)。于是 `val` 成员
// 根本不存在 → 使用点报 `member 'val' not found`。（匿名定义 `union {..} temp;`
// 走 AnonAggr 一体发射，早已正常；只有具 tag 才丢。）
//
// 修法分两层 (最小 blast radius)：
//   * parser: `parse_aggr_decl_impl` 把已解析却被丢弃的尾随实例名作为**第三个
//     返回值**透出；`parse_member_decl` 的 defines 分支对「具 tag + 尾随声明符」
//     直取该实例名，在类定义之后**额外发一个类型为该聚合 tag 的成员变量**
//     (`MangleType::Class("union cpp_token_u")`，与 D18 elaborated 成员同形)。
//   * sema: `build_class_members` 新增**第 0 遍**——先把类内的嵌套**具 tag 类定义**
//     构建 (标记完整)，再跑数据成员遍。因为数据成员遍会对每个非静态成员跑
//     `require_complete_type`，而 `val` 的类型正是刚声明的嵌套 `cpp_token_u`；
//     C++ 声明序要求「先定义类型再声明成员」，嵌套类无隐式 outer this，提前构建
//     不引入对外层字段的依赖。否则 `val` 会命中 `invalid use of incomplete type`。
//
// 本夹具覆盖已修形状 (类内具 tag union / struct 内联定义 + 尾随成员声明符，经
// `x.val.field` 读写)，与 g++ 逐行一致。
#include <cstdio>

struct cpp_string {
  const unsigned char *text;
  unsigned int len;
};
struct cpp_identifier {
  void *node;
  int dummy;
};

// 复刻 `struct cpp_token`：类体内联定义**具 tag** union + 尾随成员声明符 `val;`。
struct cpp_token {
  unsigned short flags;
  union cpp_token_u {
    struct cpp_identifier node;
    struct cpp_string str;
    unsigned int token_no;
  } val; // <-- 具 tag 内联定义 + 尾随声明符 (D18 遗留形状)
};

// 尾随声明符是 `struct Tag {..} obj;` 的同一条分支 (struct 而非 union)。
struct holder {
  struct inner_s {
    int a;
    int b;
  } pair; // 又一个具 tag 内联定义 + 尾随声明符
};

int main() {
  cpp_token t;
  t.val.str.len = 7;
  t.val.str.text = 0;
  t.flags = 3;
  // 只读写入过的 union 成员 `str` (跨成员 type-punning 读 `token_no` 布局相关、
  // 非可移植, 不进交叉验证)。
  printf("len=%u flags=%u\n", t.val.str.len, t.flags);

  holder h;
  h.pair.a = 10;
  h.pair.b = 20;
  printf("sum=%d\n", h.pair.a + h.pair.b); // 30
  return 0;
}
