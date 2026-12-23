include!("pipeline.rs");
include!("fold.rs");
include!("branch.rs");
include!("dce.rs");
include!("forward.rs");
include!("inline.rs");
include!("inline_more.rs");

#[cfg(test)]
pub(crate) const OPT_SOURCE: &str = concat!(
    include_str!("pipeline.rs"),
    include_str!("fold.rs"),
    include_str!("branch.rs"),
    include_str!("dce.rs"),
    include_str!("forward.rs"),
    include_str!("inline.rs"),
    include_str!("inline_more.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
