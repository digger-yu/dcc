include!("flags.rs");
include!("instrument.rs");
include!("asan.rs");
include!("ubsan.rs");
include!("misc.rs");

#[cfg(test)]
pub(crate) const SANITIZER_SOURCE: &str = concat!(
    include_str!("flags.rs"),
    include_str!("instrument.rs"),
    include_str!("asan.rs"),
    include_str!("ubsan.rs"),
    include_str!("misc.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    include_str!("tests/part03.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
