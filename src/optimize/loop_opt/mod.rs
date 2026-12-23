//! 循环优化：不变式外提（LICM）、展开、SIMD 向量逐元素循环向量化。
include!("licm.rs");
include!("transforms.rs");

#[cfg(test)]
pub(crate) const LOOP_OPT_SOURCE: &str = concat!(
    include_str!("licm.rs"),
    include_str!("transforms.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/mod.rs"),
    include_str!("tests/tile_equiv_tests.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}

#[cfg(test)]
mod tile_equiv_tests {
    include!("tests/tile_equiv_tests.rs");
}
