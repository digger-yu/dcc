// 缺陷 (libcpp probe top-1: `member 'line_table' not found`, 12/16 TU):
//
// GCC libcpp `include/internal.h` 的 `struct cpp_reader` 里有
//     class line_maps *line_table;
// 即数据成员的类型写成 **elaborated-type-specifier**（`class Tag` / `struct Tag`
// / `union Tag` / `enum Tag` 前缀），这里用 `class` 关键字。大量 `.cc`
// (`charset`/`directives`/`errors`/`expr`/`files`/`identifiers`/`init`/`lex`/
// `line-map`/`macro`/`pch`/`traditional`) 都通过 `pfile->line_table->...` 用它。
//
// `src/cpp/parser.rs::parse_member_decl` 的「成员类型是 elaborated tag」分支
// 只匹配 `TokKind::KwStruct | TokKind::KwUnion`（以及单独的 `KwEnum`）。而
// `class` 在 C++ 词法里是 `CppTok::Kw(CppKw::Class)`——**不是 `TokKind`**——
// 所以永远进不了那个 match。于是 `class line_maps *line_table;` 整条成员声明
// 无人认领、被顶层/成员级容错静默丢弃，成员 `line_table` 根本不存在，
// 使用点报 `member 'line_table' not found`。
//
// 修法: 用 `self.at(CppKw::Class)` 把 `class` 并入 struct/union 那一条分支——
// 下游的「非定义 elaborated 成员」派发（函数指针成员 / 返回聚合的成员函数 /
// 成员变量）只按 `peek_token_at` 的**相对** token 判定，与具体关键字无关；
// 且 `parse_mangle_type` 早已把 `class Tag` 与 `struct Tag` 同形编码成带 tag
// key 的 `Class("class Tag")`（`sema::convert_type` 靠 `elaborated_tag_kind()`
// 区分首次引入的不完整 tag 与未声明名字）。`class Tag { ... };` 的嵌套定义
// (defines 前瞻命中) 则路由到 `parse_class_decl`（默认私有访问），与
// struct/union 路由到 `parse_aggr_decl` 对称。
//
// 本夹具只覆盖已修形状（`class Tag *m;` 指针成员、`class Tag m;` 值成员，
// 及经由二者的成员链读写），与 g++ 逐行一致。
#include <cstdio>

// 被引用的类类型, 用作成员的元素/对象类型。
class line_maps {
 public:
  int highest_line;
  int depth;
  line_maps() : highest_line(0), depth(0) {}
};

// 复刻 libcpp `struct cpp_reader { class line_maps *line_table; ... }`。
struct cpp_reader {
  class line_maps *line_table; // elaborated-type-specifier 作指针成员
  int other;
};

// `class Tag` 作**值成员**（同一条分支的另一形态）。
struct holder {
  class line_maps lm;
};

// 经由 `->line_table->字段` 的成员链读写。
int read_chain(cpp_reader *pfile) {
  pfile->line_table->highest_line = 42;
  return pfile->line_table->depth + pfile->line_table->highest_line;
}

int main() {
  line_maps tbl;
  cpp_reader r;
  r.line_table = &tbl;
  r.other = 7;
  printf("chain=%d other=%d\n", read_chain(&r), r.other); // 42, 7

  holder h;
  h.lm.depth = 3;
  printf("holder=%d\n", h.lm.depth + h.lm.highest_line); // 3

  return 0;
}
