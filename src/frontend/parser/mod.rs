include!("types.rs");
include!("impl_01.rs");
include!("impl_02.rs");
include!("impl_03.rs");
include!("impl_04.rs");
include!("impl_05.rs");
include!("impl_06.rs");
include!("impl_07.rs");
include!("impl_08.rs");

#[cfg(test)]
pub(crate) const PARSER_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("impl_01.rs"),
    include_str!("impl_02.rs"),
    include_str!("impl_03.rs"),
    include_str!("impl_04.rs"),
    include_str!("impl_05.rs"),
    include_str!("impl_06.rs"),
    include_str!("impl_07.rs"),
    include_str!("impl_08.rs"),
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
