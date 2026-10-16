// 缺陷 (libcpp probe: `directives` TU 首错):
//
//   `static struct { int len; const char *name; } embed_params[N] = { {..}, {..} };`
//   —— **内联聚合定义** (匿名 struct/union 体) 后面跟一个**复合声明符**
//   (数组维度 + brace 聚合并初值)。libcpp `directives.cc:1090` 的 `embed_params`
//   正是此形态，全树经 `embed_params[i].len/.name` 使用。
//
//   根因：带 storage-class 前缀 (`static`) 的声明走顶层 `parse_global_var_decl`,
//   该函数在剥掉说明符后直接 `parse_mangle_type()` 取类型——但 `parse_mangle_type`
//   只吃 **elaborated** `struct Tag`（tag 名），**无法消费 `struct {…}` 的体内联
//   定义**，遇 `{` 失败 → 整条 `static struct {..} name[N] = {..}` 降级
//   `unsupported opaque declaration`。注意：匿名 + **裸** 实例 (`struct {..} v;`)
//   早已由 `parse_aggr_decl → AnonAggr`（无 static 前缀路径）处理；具名类型的
//   数组 + brace 初值 (`P a[2] = {{..},{..}}`) 也早已由 `finish_global_var` +
//   静态初值 `InitList` 递归处理。**唯一缺失的一步**是「内联定义登记为类型」。
//
// 修法 (`src/cpp/parser.rs`, 单点拦截 + 复用既有声明符路径，最小 blast radius):
//   在 `parse_global_var_decl` 剥完说明符、调用 `parse_mangle_type` **之前**新增
//   分支：若 `at_inline_aggr_def()`（首 token 是 `struct`/`union` 且其后跟 `{`/`:`/
//   `;`/`tag{`），用 `parse_aggr_decl_impl(consume_inst=false)` 解析并登记内联定义
//   （匿名用唯一占位名 `__anon_aggr_N`，具名用 tag），取得类名；若定义后紧跟声明符
//   名字，则把**类定义排在最前**（必须早于引用它的变量被 sema 登记，否则报
//   unknown class type），再把 `name[N] = {…}` 交给既有 `finish_global_var`。
//
// 注: 本分支只处理「内联定义 + 声明符」在**带说明符前缀**（static/const）下的
//   全局形态（directives 需求）。不带前缀的匿名 + 裸实例仍走 `AnonAggr`；语句作用域
//   的内联类型定义（expr TU 的 `enum {..} float_flag;` 等在函数体内）是另一处
//   整体未实现的缺口，本夹具不覆盖。亦避开正交 D23（局部聚合 brace 初值）。
#include <cstdio>

// D32: static + 匿名 struct 内联定义 + 定长数组 + brace 聚合并初值（libcpp embed_params 同形）。
static struct {
    int len;
    const char *name;
} embed_params[3] = { {3, "abc"}, {5, "hello"}, {2, "ok"} };

// 同形但具 tag：内联定义 + 数组声明符也应登记类型并挂上变量。
static union {
    int i;
    unsigned char b[4];
} puns[2] = { {0x01020304}, {0x0a0b0c0d} };

int main() {
    printf("p0=%d,%s\n", embed_params[0].len, embed_params[0].name);   // 3,abc
    printf("p1=%d,%s\n", embed_params[1].len, embed_params[1].name);   // 5,hello
    printf("p2=%d,%s\n", embed_params[2].len, embed_params[2].name);   // 2,ok

    // 具 tag union 数组：验证内联定义 + 声明符路径对 union 同样成立。
    printf("pun0b0=%d\n", puns[0].b[0]); // 小端最低字节 0x04 = 4
    printf("pun0i=%d\n", puns[0].i);     // 0x01020304 = 16909060
    return 0;
}
