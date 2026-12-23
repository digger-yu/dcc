include!("collect.rs");
include!("rewrite.rs");

#[cfg(test)]
pub(crate) const IMPLICIT_BUILTINS_SOURCE: &str = concat!(
    include_str!("collect.rs"),
    include_str!("rewrite.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
