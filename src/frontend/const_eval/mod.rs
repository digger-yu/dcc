//! 可复用的整数常量表达式求值。
//!
//! parser、typed IR 验证和后端必须共享同一套规则，避免某个阶段把
//! “无法求值”误当成数值 0。
include!("unary.rs");
include!("binop.rs");
include!("builtins.rs");
include!("misc.rs");

#[cfg(test)]
pub(crate) const CONST_EVAL_SOURCE: &str = concat!(
    include_str!("unary.rs"),
    include_str!("binop.rs"),
    include_str!("builtins.rs"),
    include_str!("misc.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
