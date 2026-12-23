include!("types.rs");
include!("impls.rs");

#[cfg(test)]
pub(crate) const AST_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("impls.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
