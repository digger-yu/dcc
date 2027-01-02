include!("types.rs");
// 各文件按职责命名（拆分约定见 scripts/checks/repo_layout.sh 的 5000 行上限）：
//   core   — 预处理状态、输出缓冲、内置宏、时间戳、缓存根与 save_to_cache
//   expand — 宏展开、参数替换、_Pragma/paste/va_opt 与 CacheRootGuard 析构
include!("core.rs");
include!("expand.rs");

#[cfg(test)]
pub(crate) const PREPROC_SOURCE: &str = concat!(
    include_str!("types.rs"),
    include_str!("core.rs"),
    include_str!("expand.rs"),
    "\n#[cfg(test)]\nmod tests {\n",
    include_str!("tests/part01.rs"),
    include_str!("tests/part02.rs"),
    "\n}\n",
);

#[cfg(test)]
mod tests {
    include!("tests/mod.rs");
}
