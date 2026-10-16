// 缺陷 (libcpp probe: 函数体内 **typedef 元素数组** `const uchar masks[6] = {...}`
// 整条语句降级 `OpaqueStmt`, charset.cc 首错):
//
// GCC libcpp `charset.cc` 的 `static const uchar masks[] = { 0x7F, ... }`
// (及同族以 **typedef 名**作元素类型的局部数组) —— `uchar` 是本 TU 前文定义的
// typedef, 不是 builtin 关键字, 也不是 struct/union/enum tag。
//
// `src/cpp/parser.rs::is_local_var_decl_start` 判断一条 `Type name [...]` 是否
// 局部变量声明。它的 `[` 放行分支此前只写:
//     first_is_builtin || (first_is_tag_spec && after_name 是 '[')
// —— **不含** `first_is_known_type`(typedef) / `first_is_deduced`(auto) /
// 限定名。于是 `uchar masks[6]` 的第一 token 是 typedef (非 builtin/tag) → `[`
// 不放行 → 整条不被认成声明 → 当表达式语句解析失败 → 降级 `OpaqueStmt`。
// (对比: 同一函数里 `allows_declarator_list`(`,` 多声明符) 与
// `allows_brace_init`(`{` 列表初始化) 早已用更宽的 `type_is_identifiable` 门控,
// 只有 `[` 这条被漏在 builtin/tag 窄集里。)
//
// 修法 (与相邻两条门控同一真源, 最小 blast radius): `[` 放行条件从
// `first_is_tag_spec` 泛化为 `type_is_identifiable` (= builtin || tag ||
// known-type typedef || deduced(auto/decltype) || 限定名)。安全性依据:
// 一条**表达式语句不可能以类型名开头** (类型名不是合法的表达式起始), 因此
// 「首 token 是已识别类型 + 紧跟一个名字 + 再跟 `[`」必是声明而非下标表达式,
// 与 `allows_declarator_list`/`allows_brace_init` 采用同一前提。
//
// 注: 本夹具用 **`sizeof`/元素数**(编译期由声明的定长决定) + 逐元素赋值验证
// typedef 元素数组被正确识别为数组; 不读 brace 初值(那属正交的 D23 缺口)。
#include <cstdio>

typedef unsigned char uchar;
typedef unsigned int uint;

int main() {
  // 1) typedef 元素定长数组 (复刻 charset.cc 的 masks[])。
  const uchar masks[6] = {0x7F, 0x1F, 0x0F, 0x07, 0x03, 0x01};
  printf("masks_n=%zu\n", sizeof(masks) / sizeof(masks[0])); // 6

  // 2) typedef 元素 + 逐元素赋值再读回, 证明 `masks` 名字可下标 (非被丢弃的初值)。
  uchar buf[4];
  for (int i = 0; i < 4; ++i)
    buf[i] = (uchar)(i * 10);
  int sum = 0;
  for (int i = 0; i < 4; ++i)
    sum += buf[i];
  printf("sum=%d\n", sum); // 0+10+20+30 = 60

  // 3) 另一 typedef 元素类型 (uint) 的数组类型识别。
  uint counters[3];
  for (int i = 0; i < 3; ++i)
    counters[i] = (uint)(i + 1);
  printf("cnt=%zu n=%u\n", sizeof(counters), counters[2]); // 12 3

  return 0;
}
