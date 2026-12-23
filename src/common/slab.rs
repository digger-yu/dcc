// src/slab.rs - append-only, address-stable slab for AST nodes (P5 gate 1)
//
// `docs/design/alloc-arena-interning-plan.md` §3.2 要求 P5 的 arena 是「只追加、不搬移」的页式 slab：优化期仍要
// 原地写节点，且 `Arc<FuncDecl>` 与 `&mut arena` 天然冲突——一旦节点被
// 搬到新地址，任何已经发出去的引用/Arc 都会失效。
//
// 这里用 `Vec<Box<[Option<T>; PAGE]>>` 而不是 `Vec<Vec<T>>`：
//   * 页是 `Box` 固定的数组，加入新页不会搬动旧页里的元素；
//   * `Option<T>` 是 `[T; PAGE]` 的安全等价物（AST 节点没有 `Default`，
//     无法用空值填满整页；也不必引入 `MaybeUninit` 的 unsafe Drop 逻辑）。
// 句柄是裸 `u32`（页内线性下标），无 lifetime、可 `Copy`、可跨 pass 传递。

/// 页大小。256 个节点/页：`Expr` 约 96 B ⇒ 24 KiB/页，缓存友好且页分配次数少。
pub const DEFAULT_PAGE_SIZE: usize = 256;

/// 只追加、地址稳定的 slab。
///
/// # 生命周期约定（`docs/design/alloc-arena-interning-plan.md` §3.2）
///
/// - slab 必须由 `Program` **owned**；句柄是裸 `u32`，不携带 lifetime。
/// - 节点地址在 slab 存活期间**永不改变**；`get_mut` 是原地写。
/// - `&StableSlab` 只读共享即可供并行发射使用（`T: Sync` 时 `Sync`）。
/// - **不得把句柄存进跨 slab 存活的容器**（如全局表、`Arc<FuncDecl>` 的
///   字段、序列化输出）——句柄只对产生它的那个 slab 有意义。
#[derive(Debug, Clone)]
pub struct StableSlab<T, const PAGE: usize = DEFAULT_PAGE_SIZE> {
    pages: Vec<Box<[Option<T>; PAGE]>>,
    len: usize,
}

impl<T, const PAGE: usize> Default for StableSlab<T, PAGE> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<T, const PAGE: usize> StableSlab<T, PAGE> {
    /// 每页的节点数。
    pub const PAGE_SIZE: usize = PAGE;

    /// 追加一个节点，返回稳定句柄。
    ///
    /// 句柄是线性下标 `(id / PAGE, id % PAGE)`，只增不复用；超过 `u32::MAX`
    /// 个节点时 panic（编译器单次运行不会触及，但必须显式设界）。
    pub fn alloc(&mut self, value: T) -> u32 {
        assert!(PAGE > 0, "slab 页大小不能为 0");
        assert!(self.len < u32::MAX as usize, "slab 句柄是 u32，节点数已达上限");
        if self.len.is_multiple_of(PAGE) {
            self.pages.push(Box::new(std::array::from_fn(|_| None)));
        }
        let page = self.len / PAGE;
        let idx = self.len % PAGE;
        self.pages[page][idx] = Some(value);
        let id = self.len as u32;
        self.len += 1;
        id
    }

    /// 取节点引用；句柄越界返回 `None`。
    #[inline]
    pub fn get(&self, id: u32) -> Option<&T> {
        self.slot(id)?.as_ref()
    }

    /// 原地取可变引用；句柄越界返回 `None`。
    ///
    /// 这是 P5 能替换 `Box<Expr>` 的关键：优化 pass 需要 `&mut Expr`，
    /// 而不是重新分配一个节点。
    #[inline]
    pub fn get_mut(&mut self, id: u32) -> Option<&mut T> {
        self.slot_mut(id)?.as_mut()
    }

    #[inline]
    fn slot(&self, id: u32) -> Option<&Option<T>> {
        let (p, i) = split(id, PAGE)?;
        self.pages.get(p)?.get(i)
    }

    #[inline]
    fn slot_mut(&mut self, id: u32) -> Option<&mut Option<T>> {
        let (p, i) = split(id, PAGE)?;
        self.pages.get_mut(p)?.get_mut(i)
    }

    /// 已分配节点数。
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 已分配的页数（测试与容量诊断用）。
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 节点地址（仅用于测试地址稳定性；不得据此构造引用）。
    #[cfg(test)]
    pub(crate) fn addr_of(&self, id: u32) -> Option<usize> {
        self.get(id).map(|v| v as *const T as usize)
    }
}

#[inline]
fn split(id: u32, page: usize) -> Option<(usize, usize)> {
    if page == 0 {
        return None;
    }
    let i = id as usize;
    Some((i / page, i % page))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}

    #[test]
    fn handles_survive_page_growth() {
        let mut s = StableSlab::<u64, 4>::default();
        let first = s.alloc(11);
        let addr = s.addr_of(first).unwrap();
        for i in 0..40 {
            s.alloc(i);
        }
        assert_eq!(s.page_count(), 11, "41 个节点 / 4 每页 = 11 页");
        assert_eq!(s.addr_of(first), Some(addr), "扩容不得搬移旧节点");
        assert_eq!(*s.get(first).unwrap(), 11);
    }

    #[test]
    fn get_mut_is_in_place() {
        let mut s = StableSlab::<u64, 8>::default();
        let h = s.alloc(1);
        let addr = s.addr_of(h).unwrap();
        *s.get_mut(h).unwrap() = 99;
        assert_eq!(s.addr_of(h), Some(addr));
        assert_eq!(*s.get(h).unwrap(), 99);
    }

    #[test]
    fn handles_are_dense_and_out_of_range_is_none() {
        let mut s = StableSlab::<u32, 2>::default();
        assert!(s.is_empty());
        assert_eq!(s.alloc(1), 0);
        assert_eq!(s.alloc(2), 1);
        assert_eq!(s.alloc(3), 2);
        assert_eq!(s.len(), 3);
        assert!(s.get(3).is_none());
        assert!(s.get(u32::MAX).is_none());
    }

    #[test]
    fn slabs_are_independent() {
        // 句柄只对产生它的 slab 有意义；两个 slab 的内容互不干扰。
        let mut a = StableSlab::<u32, 2>::default();
        let mut b = StableSlab::<u32, 2>::default();
        let ha = a.alloc(7);
        let hb = b.alloc(9);
        assert_eq!(*a.get(ha).unwrap(), 7);
        assert_eq!(*b.get(hb).unwrap(), 9);
    }

    #[test]
    fn slab_is_send_and_sync() {
        assert_send::<StableSlab<u64>>();
        assert_sync::<StableSlab<u64>>();
    }
}
