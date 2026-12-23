include!("types.rs");
include!("impl_01.rs");
include!("impl_02.rs");
include!("impl_03.rs");
include!("impl_04.rs");

#[cfg(test)]
pub(crate) const PREPROC_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("impl_01.rs"),
    include_str!("impl_02.rs"),
    include_str!("impl_03.rs"),
    include_str!("impl_04.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
