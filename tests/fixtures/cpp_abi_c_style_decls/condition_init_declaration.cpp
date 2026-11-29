// 缺陷 (libcpp probe: `directives` TU 越过 D32 embed_params 后的新首错):
//
//   `if (const line_map *map = linemap_add (pfile->line_table, reason, sysp, to_file, to_line))`
//   —— **条件内 init-declaration** (C++ [stmt.cond])：`if`/`while` 的圆括号里不是
//   一般表达式, 而是一条「单声明符简单声明」`T name = init`, 其值 = 所声明变量转
//   bool, 且变量作用域恰覆盖 then/else。libcpp `directives.cc` 的 line-table 更新
//   循环正是此形态。
//
//   根因：`parse_if_stmt` / `parse_while_stmt` 的条件直接调 `parse_expr()`, 而
//   `parse_expr` 期望一个值表达式; 遇到 `const line_map *map = ...` 时把首词 `map`
//   当标识符、`=` 当赋值, 语义不匹配 → 整条 `if (...)` 降级 `OpaqueStmt`。
//
// 修法 (`src/cpp/parser.rs`, `parse_if_stmt` 单点 desugar, 最小 blast radius):
//   消费 `(` 后先 `try_parse_condition_decl()`：若首词是类型说明符
//   (`is_local_var_decl_start`) 则按局部变量声明解析, 条件取所声明变量名
//   `CppExpr::Ident(name)`, 并把「声明 + if」包进一个 `CppStmt::Block`, 使变量
//   作用域恰覆盖 then/else 且不及其后 ([stmt.cond]/1)。`parse_local_var_decl` 的
//   结尾 `;` 吞吃受 `if peek==Semi` 保护, 条件位置只有 `)` 无 `;`, 不会误吞右括号。
//
// 注: `while (T name = init)` **未**同样 desugar —— 折成 `Block{decl; While}` 会让
//   所声明变量只初始化一次, 而标准 [stmt while] 要求每次迭代重新初始化, 该 desugar
//   语义错误 (如 `while (int z = n) { n = 0; }` 会因 z 不随 n 更新而无限循环)。
//   当前 L0 (libcpp top-1) 只需 `if` 条件声明, while 仍走普通表达式条件, 不冒险落地。
//   亦避开正交 D23（局部聚合 brace 初值），本夹具初值均为标量/指针。
#include <cstdio>

struct line_map { int reason; const char *file; };
static line_map g_map;  // 全局而非函数内 static, 避免 __cxa_guard 依赖 (与本缺陷正交)
line_map *linemap_add(int r, const char *f) { g_map.reason = r; g_map.file = f; return &g_map; }
int next_flag(int s) { return s % 3; }

int main() {
    // 指针条件声明 (directives 同形): if (const line_map *map = ...)
    if (const line_map *map = linemap_add(2, "a.c")) {
        printf("map=%d,%s\n", map->reason, map->file);   // 2,a.c
    }
    // int 条件声明, 值非零 → then
    if (int x = next_flag(4)) {
        printf("x=%d\n", x);                             // x=1
    } else {
        printf("x0\n");
    }
    // int 条件声明, 值为零 → else (变量转 bool 的假分支)
    if (int y = next_flag(3)) {
        printf("hi\n");
    } else {
        printf("y0\n");                                  // y0
    }
    // 非 const 指针条件声明, 变量在 then 内可见
    if (line_map *nm = linemap_add(9, "z")) {
        printf("nm=%d,%s\n", nm->reason, nm->file);      // 9,z
    }
    printf("done\n");
    return 0;
}
