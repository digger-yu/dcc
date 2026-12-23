include!("config.rs");
include!("parse.rs");
include!("help.rs");

#[cfg(test)]
pub(crate) const CLI_SOURCE: &str = concat!(
    include_str!("config.rs"),
    include_str!("parse.rs"),
    include_str!("help.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
