// 缺陷 (libcpp probe: `traditional`/`directives`/`files` 首错,
// `unsupported statement kind: OpaqueStmt(" class line_maps *line_table = ...")`):
//
// GCC libcpp 的函数体里有大量**语句级 elaborated-type-specifier 声明**:
//     class line_maps *line_table = pfile->line_table;      // directives.cc:1481
//     const class line_maps *line_table = pfile->line_table; // files.cc:2140
// 即把 `class Tag` / `struct Tag` / `union Tag` / `enum Tag` 前缀的类型写成
// 局部变量声明。与 D17/D18 修掉的**成员声明**（`parse_member_decl`）同源，
// 这是它在**语句侧**的镜像缺口。
//
// `src/cpp/parser.rs::is_local_var_decl_start` 判断一条语句是否为局部声明时,
// 先用 `is_type_specifier(first)` 过滤首词。而 `class` 在 C++ 词法里是
// `CppTok::Kw(CppKw::Class)`——**不是 `TokKind`**——`is_type_specifier` 的
// match 里只有 `KwStruct | KwUnion | KwEnum`，对 `class` 直接返回 false，
// 于是 `class Tag *x = ...;` 还没进入声明符识别就被判为「非声明语句」,
// 整条降级成 OpaqueStmt。
//
// 修法（两处，与 D17/D18 对称）:
//   1. `is_type_specifier` 增补 `Some(CppTok::Kw(CppKw::Class, _)) => true`,
//      该函数在语句侧仅被 `is_local_var_decl_start` 单点调用, 影响面收敛。
//   2. `is_local_var_decl_start` 的「首词是 tag 关键字」分支把 `CppKw::Class`
//      并入 `KwStruct|KwUnion|KwEnum`, 从而把紧随的 tag 名一并计入类型部分
//      （否则 tag 名被当变量名、真正的变量名落在「名字后须为 `;`/`=`/`(`」
//      的检查上失败）。`enum class X`（scoped enum）的子分支在首词为 `class`
//      时 peek 到的是 tag 名 Ident, 不会误吞。
// 类型主体 `class Tag` 的编码早已由 `parse_mangle_type` 支持（与 `struct Tag`
// 同形），故本缺口只在「peek 是否认它是个声明」这一层。
//
// 本夹具只覆盖已修形状（语句级 `class Tag *p = ...` / `const class Tag *p`
// / `struct Tag *p` / `class Tag obj` 值对象经成员链读写），与 g++ 逐行一致。
// 注: 局部聚合体 `class Tag obj = {…};` 的花括号初值是另一独立缺口（D23），
// 本夹具用构造函数 + 逐字段赋值规避，只验证声明本身被正确识别。
#include <cstdio>

class line_maps {
 public:
  int entries;
  int idx;
  line_maps() : entries(0), idx(0) {}
};

struct cpp_reader {
  class line_maps *line_table;
  int other;
};

// 语句级 `class Tag *p = ...`（普通指针）。
int read_ptr(cpp_reader *pfile) {
  class line_maps *line_table = pfile->line_table;
  return line_table->entries + line_table->idx;
}

// 语句级 `const class Tag *p = ...`（限定符前置）。
int read_const(cpp_reader *pfile) {
  const class line_maps *line_table = pfile->line_table;
  return line_table->entries * 10 + line_table->idx;
}

// 语句级 `struct Tag *p = ...`（同分支的 struct 形态, 回归对照）。
int read_struct(cpp_reader *pfile) {
  struct line_maps *line_table = pfile->line_table;
  return line_table->entries - line_table->idx;
}

// 语句级 `class Tag obj;` 值对象 + 逐字段赋值 + 取地址（验证被当声明而非表达式）。
int value_local() {
  class line_maps lm;
  lm.entries = 5;
  lm.idx = 2;
  class line_maps *pl = &lm;
  return pl->entries * 100 + pl->idx;
}

int main() {
  line_maps tbl;
  tbl.entries = 3;
  tbl.idx = 7;
  cpp_reader r;
  r.line_table = &tbl;
  r.other = 11;
  printf("ptr=%d const=%d struct=%d val=%d other=%d\n", read_ptr(&r),
         read_const(&r), read_struct(&r), value_local(), r.other);
  return 0;
}
