/// 守卫存活期间, 本线程 `init_cache_dir` 用指定根当缓存根; 离开作用域自动复原。
#[cfg(test)]
struct CacheRootGuard;

#[cfg(test)]
fn set_cache_root(root: &Path) -> CacheRootGuard {
    CACHE_ROOT_OVERRIDE.with(|c| *c.borrow_mut() = Some(root.to_path_buf()));
    CacheRootGuard
}

#[cfg(test)]
impl Drop for CacheRootGuard {
    fn drop(&mut self) {
        CACHE_ROOT_OVERRIDE.with(|c| *c.borrow_mut() = None);
    }
}
