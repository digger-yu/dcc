// src/symbol.rs - 字符串驻留表 (String Interner)
// 标识符/字符串字面量在源码中重复率极高,
//   驻留后用 4 字节 SymbolId 替代 24+ 字节的 String, 显著降低内存与克隆开销。
// 哈希表 + 互斥锁足够; 不引入第三方 crate。
//
// 设计要点:
//   * Interner 内部用 Arc<Mutex<Inner>> 共享状态, 克隆廉价 (一次原子引用计数).
//   * SymbolId 是 Copy 的 newtype, 适合作为 CompactTok 载荷.
//   * 字符串原文使用 Box::leak 取得 'static 生命周期, 保证 resolve() 返回 &str
//     时不依赖 MutexGuard 的借用. 该内存永不释放 (编译器进程内可接受).
//   * 锁定粒度为整个表 (简单够用, 高并发场景可后续细化).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 驻留字符串的唯一标识符.
///
/// 是 Copy 的 newtype, 可自由克隆并按值传递.
/// 数值 0 是占位 "空槽位"; 首个真实字符串从 1 开始计数.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SymbolId(pub u32);

impl SymbolId {
    /// 不存在的占位 ID (供 CompactTok 默认值使用).
    pub const EMPTY: SymbolId = SymbolId(0);

    /// 内部原始值.
    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// 共享内部状态: 字符串池 + 反向索引表.
#[derive(Debug)]
struct Inner {
    /// 字符串原文数组 (按 SymbolId 索引).
    /// `symbols[0]` 永远为空串, 留作占位.
    /// 元素为 `&'static str`, 由 `Box::leak` 取得, 不依赖 MutexGuard 的借用.
    symbols: Vec<&'static str>,
    /// 字符串 -> SymbolId 反查表.
    map: HashMap<String, u32>,
}

impl Default for Inner {
    fn default() -> Self {
        // 索引 0 预留给空串, 避免 ID 为 0 表示"真实空字符串"引起歧义.
        Self {
            symbols: vec![""],
            map: HashMap::new(),
        }
    }
}

/// 字符串驻留器: 把 &str 映射为紧凑的 SymbolId.
///
/// 多个 Interner 之间可以共享同一个内部表 (通过 Arc), 克隆仅递增引用计数.
/// `Send + Sync` 保证可在多线程流水线 (分词/解析/常量折叠) 之间共享.
#[derive(Debug, Clone, Default)]
pub struct Interner {
    inner: Arc<Mutex<Inner>>,
}

impl Interner {
    /// 创建空的 Interner.
    pub fn new() -> Self {
        Self::default()
    }

    /// 驻留字符串并返回其 ID.
    ///
    /// 重复字符串返回相同 ID (零拷贝).
    /// 线程安全: 调用会短暂持有内部互斥锁.
    pub fn intern(&self, s: &str) -> SymbolId {
        // 快路径: 反向表已命中则无需分配.
        // 注: 即便锁内 double-check 也不会显著影响性能;
        //      此实现保持简单, 不引入 RwLock 升级.
        let mut guard = self.inner.lock().expect("interner mutex poisoned");
        if let Some(&id) = guard.map.get(s) {
            return SymbolId(id);
        }
        let id = guard.symbols.len() as u32;
        // 把字符串拷一份并泄漏成 'static, 使后续 resolve() 可返回长生命周期 &str.
        // 编译器进程内 intern 通常全程有效, 泄漏代价可接受.
        let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
        guard.symbols.push(leaked);
        guard.map.insert(s.to_owned(), id);
        SymbolId(id)
    }

    /// 按 ID 查回字符串原文.
    ///
    /// 返回的 `&str` 生命周期与 `&self` 绑定; ID=0 始终映射到空串.
    /// 越界 ID 也回退到空串, 避免 panic 影响编译流程.
    pub fn resolve(&self, id: SymbolId) -> &str {
        // 关键: 池中元素为 &'static str (由 Box::leak 取得),
        // 因此即便短暂持有 MutexGuard, 最终返回的 &str 也不借用 guard.
        let guard = self.inner.lock().expect("interner mutex poisoned");
        // 通过 copied() 把 &&'static str 转为 &'static str, 跳出 guard 借用.
        guard.symbols.get(id.0 as usize).copied().unwrap_or("")
    }

    /// 当前已驻留字符串总数 (含 ID=0 占位).
    pub fn len(&self) -> usize {
        let guard = self.inner.lock().expect("interner mutex poisoned");
        guard.symbols.len()
    }

    /// 是否未驻留任何字符串 (仅含 ID=0 占位).
    pub fn is_empty(&self) -> bool {
        self.len() <= 1
    }
}

// ---------------------------------------------------------------------------
// P2：进程级驻留句柄 `Sym`
// ---------------------------------------------------------------------------
//
// `Interner` 需要调用方持有句柄，而 `Ident` 里没有地方放它，所以 P2 另加一张
// **进程级**表：`Sym` 只有 4 B，读写都走全局表。
//
// 编码沿用 `docs/design/alloc-arena-interning-plan.md` §P2：`(shard:4, idx:28)`。分片是为了让读路径只锁 1/16 的表；
// 每个分片的槽 0 预置空串，因此 `Sym::EMPTY` 恒等于 `""`。

use std::sync::{OnceLock, RwLock};

const SHARD_BITS: u32 = 4;
const SHARD_COUNT: usize = 1 << SHARD_BITS;
const IDX_MASK: u32 = (1 << (32 - SHARD_BITS)) - 1;

/// 进程级驻留字符串句柄（4 B）。
///
/// 与 `String`（24 B + 堆分配）相比，`Sym` 是 `Copy` 的、克隆零成本、比较是整数比较。
/// 解引用即可当 `&str` 用（`Deref<Target = str>`）。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Sym(u32);

// 这三个实现**不能**从 u32 句柄派生：`Borrow<str>` 要求借用前后的
// `Eq`/`Hash`/`Ord` 完全一致，否则 `HashMap<Sym,_>::get(&str)` 会静默查不到。
// 句柄值取决于驻留顺序（同一文本在不同进程里 id 不同），按它排序/哈希
// 还会把不确定性带进输出。统一走原文。
impl std::hash::Hash for Sym {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl PartialOrd for Sym {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Sym {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl std::borrow::Borrow<str> for Sym {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Debug for Sym {
    /// 与 `String`/`str` 的 `Debug` 同形（带引号的原文）。
    ///
    /// 这一点是**语义要求**而非美观：`Type` 的聚合摘要（`<N fields>` 那套）
    /// 以及 SSA 调试输出都靠 `{:?}` 打类型名，若渲染成 `Sym(1342177281)`
    /// 会把内部句柄泄漏到用户可见的诊断里。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

struct Shard {
    /// 槽 0 恒为空串。
    names: Vec<&'static str>,
    map: HashMap<&'static str, u32>,
}

impl Shard {
    fn new() -> Self {
        Self {
            names: vec![""],
            map: HashMap::new(),
        }
    }
}

fn shards() -> &'static [RwLock<Shard>] {
    static SHARDS: OnceLock<Box<[RwLock<Shard>]>> = OnceLock::new();
    let table = SHARDS.get_or_init(|| {
        (0..SHARD_COUNT)
            .map(|_| RwLock::new(Shard::new()))
            .collect::<Vec<_>>()
            .into_boxed_slice()
    });
    &table[..]
}

/// 分片选择用的廉价哈希（与字符串内容的其它用途无关，只求分散）。
#[inline]
fn shard_hash(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

impl Sym {
    /// 空串。
    pub const EMPTY: Sym = Sym(0);

    /// 驻留一个字符串并返回句柄；相同内容恒返回同一句柄。
    pub fn intern(s: &str) -> Sym {
        if s.is_empty() {
            return Sym::EMPTY;
        }
        let h = shard_hash(s);
        let si = (h as usize) & (SHARD_COUNT - 1);
        {
            let g = shards()[si].read().unwrap();
            if let Some(&idx) = g.map.get(s) {
                return Sym(((si as u32) << (32 - SHARD_BITS)) | idx);
            }
        }
        let mut g = shards()[si].write().unwrap();
        if let Some(&idx) = g.map.get(s) {
            return Sym(((si as u32) << (32 - SHARD_BITS)) | idx);
        }
        let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
        let idx = g.names.len() as u32;
        debug_assert!(idx <= IDX_MASK, "Sym 分片溢出");
        g.names.push(leaked);
        g.map.insert(leaked, idx);
        Sym(((si as u32) << (32 - SHARD_BITS)) | idx)
    }

    /// 取回字符串原文（`'static`，表只追加）。
    pub fn as_str(self) -> &'static str {
        let si = (self.0 >> (32 - SHARD_BITS)) as usize;
        if si >= SHARD_COUNT {
            return "";
        }
        let idx = self.0 & IDX_MASK;
        let g = shards()[si].read().unwrap();
        g.names.get(idx as usize).copied().unwrap_or("")
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn from_raw(v: u32) -> Sym {
        Sym(v)
    }
}

impl std::ops::Deref for Sym {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Display for Sym {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for Sym {
    fn from(s: &str) -> Self {
        Sym::intern(s)
    }
}

impl From<String> for Sym {
    fn from(s: String) -> Self {
        Sym::intern(&s)
    }
}

impl PartialEq<str> for Sym {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Sym {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for Sym {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl AsRef<str> for Sym {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_returns_same_id_for_same_string() {
        let it = Interner::new();
        let a = it.intern("foo");
        let b = it.intern("foo");
        assert_eq!(a, b);
    }

    #[test]
    fn intern_distinguishes_different_strings() {
        let it = Interner::new();
        let a = it.intern("foo");
        let b = it.intern("bar");
        assert_ne!(a, b);
    }

    #[test]
    fn resolve_round_trip() {
        let it = Interner::new();
        let id = it.intern("hello");
        assert_eq!(it.resolve(id), "hello");
    }

    #[test]
    fn empty_id_resolves_to_empty_string() {
        let it = Interner::new();
        assert_eq!(it.resolve(SymbolId::EMPTY), "");
    }

    #[test]
    fn interner_is_cheaply_cloneable_and_shared() {
        let a = Interner::new();
        let b = a.clone();
        let id_a = a.intern("shared");
        // 克隆端应看到同一份表 (同一 ID).
        assert_eq!(b.resolve(id_a), "shared");
        let id_b = b.intern("shared");
        assert_eq!(id_a, id_b);
    }

    #[test]
    fn out_of_range_id_returns_empty_string() {
        let it = Interner::new();
        assert_eq!(it.resolve(SymbolId(u32::MAX)), "");
    }

    #[test]
    fn len_counts_interned_strings() {
        let it = Interner::new();
        // 0 号槽位预留给空串.
        assert_eq!(it.len(), 1);
        it.intern("x");
        it.intern("y");
        assert_eq!(it.len(), 3);
        // 重复字符串不增加计数.
        it.intern("x");
        assert_eq!(it.len(), 3);
    }

    #[test]
    fn resolved_str_outlives_lock_scope() {
        // 关键不变量: resolve 返回的 &str 不能借用 MutexGuard.
        // 通过把返回值赋给独立变量并跨语句使用, 验证其生命周期独立于锁.
        let it = Interner::new();
        let id = it.intern("durable");
        let s1 = it.resolve(id);
        let s2 = it.resolve(id);
        assert_eq!(s1, "durable");
        assert_eq!(s2, "durable");
        assert_eq!(s1, s2);
    }

    #[test]
    fn sym_is_canonical_and_derefs_to_str() {
        let a = Sym::intern("counter");
        let b = Sym::intern("counter");
        assert_eq!(a, b, "同一内容必须得到同一句柄");
        assert_eq!(a.as_str(), "counter");
        // Deref<Target = str> 让 `&*sym` / `sym.len()` 直接可用
        assert_eq!(&*a, "counter");
        assert_eq!(a.len(), 7);
        assert_eq!(a, "counter");
        assert_eq!(format!("{}", a), "counter");
    }

    #[test]
    fn sym_empty_is_zero() {
        assert_eq!(Sym::EMPTY, Sym::intern(""));
        assert_eq!(Sym::EMPTY.as_str(), "");
        assert!(Sym::EMPTY.is_empty());
        assert!(!Sym::intern("x").is_empty());
    }

    #[test]
    fn sym_is_four_bytes() {
        assert_eq!(std::mem::size_of::<Sym>(), 4, "Sym 必须是 4 B，否则 P2 的尺寸收益不成立");
    }

    #[test]
    fn sym_borrows_as_str_for_name_keyed_maps() {
        // `Borrow<str>` 要求 Hash/Eq 与 &str 一致；这条测试是容器键 Sym 化的前置钉子。
        use std::collections::HashMap;
        let mut m = HashMap::new();
        m.insert(Sym::intern("home"), 7u32);
        assert_eq!(m.get("home").copied(), Some(7));
        assert_eq!(m.get("other").copied(), None);
        m.insert(Sym::intern("zeta"), 1);
        m.insert(Sym::intern("alpha"), 2);
        let mut keys: Vec<&str> = m.keys().map(|s| s.as_str()).collect();
        keys.sort();
        assert_eq!(keys, vec!["alpha", "home", "zeta"], "Ord 必须按原文");
    }
}
