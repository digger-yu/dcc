#![allow(non_upper_case_globals)]
include!("dwarf.rs");
include!("line.rs");
include!("btf.rs");
include!("misc.rs");

#[cfg(test)]
pub(crate) const DEBUG_SOURCE: &str = concat!(
    include_str!("dwarf.rs"),
    include_str!("line.rs"),
    include_str!("btf.rs"),
    include_str!("misc.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
