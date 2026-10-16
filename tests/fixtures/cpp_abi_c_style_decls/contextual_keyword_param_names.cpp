// 缺陷 (libcpp probe top-1: `deps_add_module_target` 声明降级 opaque, 5/16 TU):
//
// GCC libcpp `include/mkdeps.h:55` 有
//     extern void deps_add_module_target (struct mkdeps *, const char *module,
//                                         const char *cmi, bool is_header,
//                                         bool is_exported);
// 形参名直接写成 **`module`** —— C++20 的上下文关键字 (contextual keyword)。
// `import` 同理。按 [module.keywords] / basic.key.word，`module`/`import`
// **只在模块语法位置**是关键字，其余位置都是合法标识符；GCC 默认 (非
// `-fmodules-ts`) 就把它们当普通标识符编译，因此这个原型能被 g++ 接受。
//
// `src/cpp/lexer.rs` 把 `module`/`import`/`export` 一律产成硬
// `CppTok::Kw(CppKw::Module|Import|Export)` 以保留模块语法。而
// `parse_param_list` 的可选形参名检查只认 `TokKind::Ident`，`expect_ident`
// 也拒绝任何 `CppTok::Kw`，于是 `const char *module` 里名字位置命中的是
// Kw(Module) 而非 Ident —— 声明解析中断，整条原型被顶层容错降级成
// opaque declaration。
//
// 修法 (最小 blast radius，只覆盖 libcpp 真实需求的**声明级**):
//   * 新增 `at_name_ident()`：普通 `Ident` 或 `Kw(Module|Import|Export)`
//     都算「可作名字」；`parse_param_list` 的可选名改用它。
//   * `expect_ident` 命中这三种上下文关键字时按文本回收
//     (`"module"`/`"import"`/`"export"`)。
//   * 声明**首 token** 命中这三个关键字时，仍先走 `parse_decl` 顶层
//     `at(CppKw::Module/Import/Export)` 的模块语法分支，两者不冲突
//     (`export module M;` / `module M;` 等模块语法照旧解析)。
//
// 注意: `export` 是**保留**关键字 (非上下文)，g++ 拒绝它作标识符，故本夹具
// 不用它作名字；把上下文关键字用在**函数体内的表达式操作数** (`x = module +
// 1`) 仍会降级 OpaqueStmt —— 那是表达式级消歧、blast radius 大且 libcpp 不
// 需要 (其 `.cc` 定义用 `m` 而非 `module`)，留作已知遗留。本夹具只覆盖已修
// 的**声明/原型形参名**形状，与 g++ 逐行一致。
#include <cstdio>

struct mkdeps {
  int x;
};

// C++20 上下文关键字 `module` 作原型形参名 —— 复刻 mkdeps.h:55。
extern void deps_add_module_target(struct mkdeps *deps, const char *module,
                                   const char *cmi, bool is_header,
                                   bool is_exported);

// 定义用普通名字 (与 libcpp 的 .cc 一致)。
void deps_add_module_target(struct mkdeps *deps, const char *m, const char *cmi,
                            bool is_header, bool is_exported) {
  deps->x = (int)(is_header && is_exported);
  printf("target %s %s %d\n", m, cmi, deps->x);
}

// 同一形参列表里多个上下文关键字 (`module`/`import`) 作名字。
extern int ctx_bounds(int low, int module, int import, int high);
int ctx_bounds(int low, int m, int im, int high) {
  return high - low + m + im;
}

int main() {
  struct mkdeps d;
  d.x = 0;
  deps_add_module_target(&d, "mod", "mod.cmi", true, false);
  printf("bounds=%d\n", ctx_bounds(1, 2, 3, 10)); // 10-1+2+3 = 14
  return 0;
}
