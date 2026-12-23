//! Parser AST 与机器码后端之间的 typed IR。
//!
//! 该层保留 AST 作为后端迁移期间的语义载荷，同时建立独立、可验证的
//! 类型化函数/表达式图。后端入口只接受通过验证的 `Module`。
include!("types.rs");
include!("lower.rs");
include!("layout.rs");

#[cfg(test)]
pub(crate) const IR_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("lower.rs"),
    include_str!("layout.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
