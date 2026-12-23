include!("address.rs");
include!("cpu_isa.rs");

#[cfg(test)]
pub(crate) const SEMANTICS_SOURCE: &str = concat!(
    include_str!("address.rs"),
    include_str!("cpu_isa.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
