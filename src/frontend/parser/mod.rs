include!("types.rs");
// 各文件按职责命名（拆分约定见 scripts/checks/repo_layout.sh 的 5000 行上限）：
//   core           — Parser 状态、词法交互、类型解析工具、typedef 登记簿、字面量助手
//   decl_top       — 顶层声明/函数定义/语句终止/static_assert
//   specs_diags    — 声明说明符、存储类与 D8xx 诊断座
//   decl_diags     — 对齐/VLA/声明座诊断发射
//   declarator     — 声明符、指针后缀、形参、块与影子重命名
//   expr_diags     — 表达式解析与 return/assign/实参诊断座
//   postfix_compat — 后缀/主表达式、类型相容判据与整数字面量
include!("core.rs");
include!("decl_top.rs");
include!("specs_diags.rs");
include!("decl_diags.rs");
include!("declarator.rs");
include!("expr_diags.rs");
include!("postfix_compat.rs");

#[cfg(test)]
pub(crate) const PARSER_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("core.rs"),
    include_str!("decl_top.rs"),
    include_str!("specs_diags.rs"),
    include_str!("decl_diags.rs"),
    include_str!("declarator.rs"),
    include_str!("expr_diags.rs"),
    include_str!("postfix_compat.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    include_str!("tests/part03.rs"),
    include_str!("tests/part04.rs"),
    include_str!("tests/part05.rs"),
    include_str!("tests/part06.rs"),
    include_str!("tests/part07.rs"),
    include_str!("tests/part08.rs"),
    include_str!("tests/part09.rs"),
    "\n}\n",
);

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    include!("tests/mod.rs");
}
