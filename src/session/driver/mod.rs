include!("pipeline.rs");
include!("compile.rs");
include!("link.rs");

#[cfg(test)]
pub(crate) const DRIVER_SOURCE: &str = concat!(
    include_str!("pipeline.rs"),
    include_str!("compile.rs"),
    include_str!("link.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
