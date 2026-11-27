// src/visit_set.rs —— 类型图遍历的「访问集」（W41/W42）。
//
// 背景：仓里有三套同义实现，各自维护 `HashSet<usize>`（键是 `Arc::as_ptr`）：
//   * `func_setup::collect_free_idents_type{,_seen}` —— 需要 `stack` + `done` 两道闸；
//   * `LateNeed::ty_seen` —— 只需要 insert-only 去重；
//   * `ssa::passes::walk_type_refs` —— 同样只需要 insert-only 去重。
// 本模块把「进入时判环/判重」的**顺序**收敛到一处，避免三份实现哪天各写各的。
//
// W42（每根作用域）：一个 `VisitSet` 实例只服务**一个根**，不得跨声明共享。
// 理由不是性能而是产物稳定：变量槽按首次出现顺序分配（`func_setup.rs` 的
// `pre_alloc_one` 调用序列），跨根去重会改变「某个类型第一次被看到」的先后，
// 从而改变 `var_map` 的插入序与 `var_bytes`、整个帧 —— 那是行为变更。
// 因此所有调用点都在**每个根（每个声明/类型）内部**新建实例；本约束由
// `tests::instances_are_scoped_to_one_root` 钉死。

use std::collections::HashSet;

/// `enter` 的三态结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visit {
    /// 首次进入：调用方展开该节点，展开完必须调 `leave`。
    First,
    /// 已完成过（或 insert-only 登记过）：整棵子图可以跳过，**不是**环。
    Done,
    /// 仍在当前递归路径上：真自引用，必须直接返回（不得继续下探）。
    Cycle,
}

/// 类型图访问集。`seen` 是「完整扫过/已登记」，`stack` 是「当前递归路径」。
#[derive(Default)]
pub struct VisitSet {
    seen: HashSet<usize>,
    stack: Vec<usize>,
}

impl VisitSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// 进入一个节点。判定顺序**必须**是：
    ///
    /// 1. 已在 `stack` ⇒ [`Visit::Cycle`]（自引用，`Done` 会让环逃过切断）；
    /// 2. 已在 `seen` ⇒ [`Visit::Done`]（共享子图，整棵跳过）；
    /// 3. 否则登记进 `seen`、压入 `stack`，返回 [`Visit::First`]。
    ///
    /// 顺序写反（先查 `seen`）会把「正在展开自己的记录」误判成 `Done` 而继续
    /// 下探，指数级展开的防线就没了。
    pub fn enter(&mut self, key: usize) -> Visit {
        if self.stack.contains(&key) {
            return Visit::Cycle;
        }
        if self.seen.contains(&key) {
            return Visit::Done;
        }
        self.seen.insert(key);
        self.stack.push(key);
        Visit::First
    }

    /// 与 [`Self::enter`] 对称地退出当前递归路径。
    ///
    /// insert-only 调用方不调本函数，所以 `stack` 允许始终为空。
    pub fn leave(&mut self, key: usize) {
        if self.stack.last().copied() == Some(key) {
            self.stack.pop();
            return;
        }
        if let Some(pos) = self.stack.iter().rposition(|&k| k == key) {
            self.stack.remove(pos);
        }
    }

    /// insert-only 语义：只登记 `seen`，**不压 `stack`**。
    ///
    /// 返回 `false` 表示该节点之前已经登记过。这类调用方不调 [`Self::leave`]，
    /// 因此同一个节点第二次遇到时 `enter` 会给出 `Done` 而不是 `Cycle` ——
    /// `Cycle`/`Done` 不会混淆。
    pub fn insert(&mut self, key: usize) -> bool {
        self.seen.insert(key)
    }

    /// 该节点是否已完整扫过/登记（只读，不改变状态）。
    pub fn is_done(&self, key: usize) -> bool {
        self.seen.contains(&key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_reports_cycle_before_done() {
        let mut vs = VisitSet::new();
        assert_eq!(vs.enter(7), Visit::First);
        // 仍在路径上 ⇒ Cycle（如果先查 seen 会错报 Done）。
        assert_eq!(vs.enter(7), Visit::Cycle);
        vs.leave(7);
        // 已离开路径但扫过 ⇒ Done。
        assert_eq!(vs.enter(7), Visit::Done);
    }

    #[test]
    fn insert_only_keeps_stack_empty_and_reports_done() {
        let mut vs = VisitSet::new();
        assert!(vs.insert(9), "首次登记返回 true");
        assert!(!vs.insert(9), "重复登记返回 false");
        assert!(vs.is_done(9));
        // stack 为空 ⇒ enter 看到的是 Done 而不是 Cycle。
        assert_eq!(vs.enter(9), Visit::Done);
    }

    /// W42：实例作用域是「一个根」。同一个键在两个根的实例里都必须判 First，
    /// 否则跨根共享会改变首次出现顺序（进而改变变量槽序与帧）。
    #[test]
    fn instances_are_scoped_to_one_root() {
        let mut root_a = VisitSet::new();
        let mut root_b = VisitSet::new();
        assert_eq!(root_a.enter(42), Visit::First);
        root_a.leave(42);
        assert_eq!(root_b.enter(42), Visit::First, "不同根不得共享 seen/stack");
        assert_eq!(root_a.enter(42), Visit::Done, "同一根内仍然去重");
    }
}
