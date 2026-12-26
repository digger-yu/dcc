// src/ssa/analysis.rs —— on-the-side 分析缓存与失效协议
//
// GCC 的 SSA 操作数表 / 立即使用表 / loop 结构 / SCEV 都遵循同一条纪律：
// **谁改写 IR，谁负责让依赖它的分析结果失效**。dcc 以前把支配树、后支配树、
// RPO、前驱表当作「谁要算谁再算一遍」，于是一个函数在一轮 -O2 里能重复跑
// 十几次 Cooper–Harvey–Kennedy 不动点。
//
// 这里把四种结果集中放到 `Function.analysis`（旁路，不进语义），并提供：
//   * 显式失效：`invalidate_analysis(func)` —— 改 CFG 的 pass 主动调用；
//   * 隐式失效：每次读取先比对 `cfg_fingerprint`，任何结构改动（哪怕调用方
//     忘了显式失效）都会在下一次读取时自动丢弃旧结果。这是「谁修改谁失效」
//     的可执行兜底，而不是靠纪律口号。
//
// 指纹只覆盖分析结果真正依赖的东西：块集合 / 块序 / 终结符形状 / phi 与指令
// 条数。**不**覆盖指令的操作数——那些是数据流 pass 的输入，不是 CFG 分析的输入；
// 覆盖它们只会让 SCCP/GVN 每改一个常量就把支配树作废。
//
// 不参与产物字节，也不改变任何分析结论：读缓存与现算走的是同一批 `cfg.rs` 函数。

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::ssa::cfg::{compute_dominators, compute_ipdoms, Dominators};
use crate::ssa::ir::{Function, Operand};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn mix(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(FNV_PRIME);
}

fn mix_str(h: &mut u64, s: &str) {
    for b in s.as_bytes() {
        mix(h, *b as u64);
    }
    mix(h, 0xff);
}

/// CFG 结构指纹：支配/后支配/RPO/前驱只依赖这些位。
pub(crate) fn cfg_fingerprint(func: &Function) -> u64 {
    let mut h = FNV_OFFSET;
    mix_str(&mut h, &func.entry);
    mix(&mut h, func.blocks.len() as u64);
    for name in &func.block_order {
        mix_str(&mut h, name);
    }
    // Fingerprint is only compared in-process against the cache; iterating the
    // map directly avoids the old O(B²) `block_order.contains` filter and the
    // per-call Vec sort.  A map reorder merely causes a harmless cache miss.
    for (name, bb) in &func.blocks {
        mix_str(&mut h, name);
        let mut dh = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&bb.term).hash(&mut dh);
        mix(&mut h, dh.finish());
        mix(&mut h, bb.phis.len() as u64);
        mix(&mut h, bb.insts.len() as u64);
        match &bb.term {
            crate::ssa::ir::Terminator::Jump(t) => mix_str(&mut h, t),
            crate::ssa::ir::Terminator::Branch { t, f, .. } => {
                mix_str(&mut h, t);
                mix_str(&mut h, f);
            },
            crate::ssa::ir::Terminator::SwitchTable {
                values,
                targets,
                default,
                ..
            } => {
                mix(&mut h, values.len() as u64);
                for (v, t) in values.iter().zip(targets) {
                    mix(&mut h, *v as u64);
                    mix_str(&mut h, t);
                }
                mix_str(&mut h, default);
            },
            crate::ssa::ir::Terminator::Dispatch { target, targets } => {
                for t in targets {
                    mix_str(&mut h, t);
                }
                match target {
                    Operand::Var(v) => {
                        mix_str(&mut h, &v.base);
                        mix(&mut h, v.version as u64);
                    },
                    Operand::Int(v) => {
                        mix(&mut h, *v as u64);
                        mix(&mut h, (*v >> 64) as u64);
                    },
                    Operand::IntTy(v, _) => {
                        mix(&mut h, *v as u64);
                        mix(&mut h, (*v >> 64) as u64);
                    },
                    other => {
                        let mut dh = std::collections::hash_map::DefaultHasher::new();
                        std::mem::discriminant(other).hash(&mut dh);
                        mix(&mut h, dh.finish());
                    },
                }
            },
            crate::ssa::ir::Terminator::Ret { .. } | crate::ssa::ir::Terminator::Unreachable => {},
        }
    }
    h
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AnalysisCache {
    fp: u64,
    doms: Option<Rc<Dominators>>,
    ipdom: Option<Rc<HashMap<String, String>>>,
    rpo: Option<Vec<String>>,
    preds: Option<HashMap<String, Vec<String>>>,
    /// 命中/未命中计数（`DCC_SSA_ANALYSIS_STATS=1` 时在退出打印）。
    hits: u64,
    misses: u64,
}

impl AnalysisCache {
    fn reconcile(&mut self, fp: u64) {
        if self.fp != fp {
            self.invalidate();
            self.fp = fp;
        }
    }

    /// 显式失效：下一次读取必定重算。
    pub(crate) fn invalidate(&mut self) {
        self.doms = None;
        self.ipdom = None;
        self.rpo = None;
        self.preds = None;
        self.fp = 0;
    }

    fn hit(&mut self) {
        self.hits += 1;
    }

    fn miss(&mut self) {
        self.misses += 1;
    }

    fn fresh_doms(&mut self, fp: u64) -> Option<Rc<Dominators>> {
        self.reconcile(fp);
        let d = self.doms.as_ref().map(Rc::clone);
        if let Some(d) = d {
            self.hit();
            Some(d)
        } else {
            self.miss();
            None
        }
    }

    fn fresh_ipdom(&mut self, fp: u64) -> Option<Rc<HashMap<String, String>>> {
        self.reconcile(fp);
        let d = self.ipdom.as_ref().map(Rc::clone);
        if let Some(d) = d {
            self.hit();
            Some(d)
        } else {
            self.miss();
            None
        }
    }

    fn fresh_rpo(&mut self, fp: u64) -> Option<Vec<String>> {
        self.reconcile(fp);
        if self.rpo.is_some() {
            self.hit();
            self.rpo.clone()
        } else {
            self.miss();
            None
        }
    }

    fn fresh_preds(&mut self, fp: u64) -> Option<HashMap<String, Vec<String>>> {
        self.reconcile(fp);
        if self.preds.is_some() {
            self.hit();
            self.preds.clone()
        } else {
            self.miss();
            None
        }
    }

    fn store_doms(&mut self, fp: u64, d: Rc<Dominators>) {
        self.reconcile(fp);
        self.doms = Some(d);
    }

    fn store_ipdom(&mut self, fp: u64, d: Rc<HashMap<String, String>>) {
        self.reconcile(fp);
        self.ipdom = Some(d);
    }

    fn store_rpo(&mut self, fp: u64, d: &[String]) {
        self.reconcile(fp);
        self.rpo = Some(d.to_vec());
    }

    fn store_preds(&mut self, fp: u64, d: &HashMap<String, Vec<String>>) {
        self.reconcile(fp);
        self.preds = Some(d.clone());
    }

    pub(crate) fn stats() -> (u64, u64) {
        // 统计按线程聚合即可：dcc 的 SSA 管线是单线程逐函数跑的。
        CACHE_STATS.with(|c| {
            let c = c.borrow();
            (c.0, c.1)
        })
    }
}

thread_local! {
    static CACHE_STATS: RefCell<(u64, u64)> = const { RefCell::new((0, 0)) };
}

/// 显式失效入口：所有改块集合/终结符/块序的 pass 都应在出口调用。
/// 即便漏调，`cfg_fingerprint` 也会兜住（见文件头）。
pub(crate) fn invalidate_analysis(func: &Function) {
    func.analysis.borrow_mut().invalidate();
}

/// 支配树（带缓存）。语义与 `cfg::compute_dominators` 完全一致。
pub(crate) fn dominators(func: &Function) -> Rc<Dominators> {
    let fp = cfg_fingerprint(func);
    dominators_with_fp(func, fp)
}

/// Same as [`dominators`] with a caller-computed fingerprint (rebuilt once per
/// reconstruction and shared with `ipdoms_with_fp`).
pub(crate) fn dominators_with_fp(func: &Function, fp: u64) -> Rc<Dominators> {
    if let Some(d) = func.analysis.borrow_mut().fresh_doms(fp) {
        return d;
    }
    let d = Rc::new(compute_dominators(func));
    func.analysis.borrow_mut().store_doms(fp, Rc::clone(&d));
    CACHE_STATS.with(|c| c.borrow_mut().1 += 1);
    d
}

/// 只读访问缓存支配树（避免 `dominators()` 每次克隆整张表）。
pub(crate) fn with_dominators<R>(func: &Function, f: impl FnOnce(&Dominators) -> R) -> R {
    let fp = cfg_fingerprint(func);
    let d = dominators_with_fp(func, fp);
    f(&d)
}

/// 后支配映射（带缓存）。
pub(crate) fn ipdoms(func: &Function) -> Rc<HashMap<String, String>> {
    let fp = cfg_fingerprint(func);
    ipdoms_with_fp(func, fp)
}

pub(crate) fn ipdoms_with_fp(func: &Function, fp: u64) -> Rc<HashMap<String, String>> {
    if let Some(d) = func.analysis.borrow_mut().fresh_ipdom(fp) {
        return d;
    }
    let d = Rc::new(compute_ipdoms(func));
    func.analysis.borrow_mut().store_ipdom(fp, Rc::clone(&d));
    CACHE_STATS.with(|c| c.borrow_mut().1 += 1);
    d
}

/// 从 entry 出发的逆后序（带缓存），口径与 `passes::rpo_order` 一致。
pub(crate) fn rpo(func: &Function) -> Vec<String> {
    let fp = cfg_fingerprint(func);
    if let Some(d) = func.analysis.borrow_mut().fresh_rpo(fp) {
        return d;
    }
    let d = compute_rpo(func);
    func.analysis.borrow_mut().store_rpo(fp, &d);
    CACHE_STATS.with(|c| c.borrow_mut().1 += 1);
    d
}

/// 从终结符派生的前驱表（带缓存），口径与 `cfg::collect_all_preds` 一致。
pub(crate) fn preds(func: &Function) -> HashMap<String, Vec<String>> {
    let fp = cfg_fingerprint(func);
    if let Some(d) = func.analysis.borrow_mut().fresh_preds(fp) {
        return d;
    }
    let d = crate::ssa::cfg::collect_all_preds(func);
    func.analysis.borrow_mut().store_preds(fp, &d);
    CACHE_STATS.with(|c| c.borrow_mut().1 += 1);
    d
}

/// 迭代 DFS 逆后序。与旧 `passes::rpo_order` 逐行同构，搬到这里只是把
/// 「RPO 只有一份实现」这件事落到纸面（cfg.rs 的两份内联 RPO 仍服务于
/// 支配/后支配不动点，不被本函数替代）。
fn compute_rpo(func: &Function) -> Vec<String> {
    let mut post = Vec::new();
    if !func.blocks.contains_key(&func.entry) {
        return post;
    }
    let mut visited: HashSet<String> = HashSet::default();
    let mut stack: Vec<(String, usize)> = vec![(func.entry.clone(), 0)];
    visited.insert(func.entry.clone());
    while let Some((name, idx)) = stack.pop() {
        let Some(bb) = func.blocks.get(&name) else {
            post.push(name);
            continue;
        };
        let succs: Vec<String> = crate::ssa::cfg::term_succs_pub(&bb.term);
        if idx < succs.len() {
            stack.push((name.clone(), idx + 1));
            let s = &succs[idx];
            if visited.insert(s.clone()) {
                stack.push((s.clone(), 0));
            }
        } else {
            post.push(name);
        }
    }
    post.reverse();
    post
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Function {
        let (prog, _) = crate::parser::parse(
            b"int f(int x){ int s=0; for(int i=0;i<x;i++) s+=i; return s; }",
            "<analysis-test>",
        );
        let crate::ast::Decl::Func(f) = &prog.decls[0] else {
            panic!("fixture")
        };
        crate::ssa::build::build_from_func(f).expect("SSA 构建成功")
    }

    #[test]
    fn cache_hits_after_first_call() {
        let f = fixture();
        let d1 = dominators(&f);
        let d2 = dominators(&f);
        assert!(d1.dominates(&f.entry, &f.entry));
        assert!(d2.dominates(&f.entry, &f.entry));
        assert!(f.analysis.borrow().hits >= 1, "第二次读取必须命中缓存");
    }

    #[test]
    fn explicit_invalidation_forces_recompute() {
        let f = fixture();
        let _ = dominators(&f);
        let hits = f.analysis.borrow().hits;
        invalidate_analysis(&f);
        let _ = dominators(&f);
        assert_eq!(f.analysis.borrow().hits, hits, "失效后第一次读取应当是 miss");
    }

    #[test]
    fn fingerprint_change_auto_invalidates() {
        let mut f = fixture();
        let _ = dominators(&f);
        let _ = preds(&f);
        let hits = f.analysis.borrow().hits;
        let misses = f.analysis.borrow().misses;
        // 绕过显式失效直接改终结符：指纹必须兜住，两次读取都应是 miss。
        let entry = f.entry.clone();
        {
            let bb = f.blocks.get_mut(&entry).unwrap();
            // 换成与原来必然不同的终结符（entry 原本通常是 Jump/Branch）。
            bb.term = crate::ssa::ir::Terminator::Unreachable;
        }
        let _ = dominators(&f);
        let _ = preds(&f);
        let c = f.analysis.borrow();
        assert_eq!(c.hits, hits, "CFG 改了必须自动失效，不该命中旧结果");
        assert_eq!(c.misses, misses + 2, "两项分析都应重算");
    }

    #[test]
    fn cached_preds_match_canonical() {
        let f = fixture();
        assert_eq!(preds(&f), crate::ssa::cfg::collect_all_preds(&f));
    }

    #[test]
    fn cached_rpo_matches_old_impl() {
        let f = fixture();
        let got = rpo(&f);
        let mut post = Vec::new();
        let mut seen = HashSet::default();
        let mut stack = vec![(f.entry.clone(), 0usize)];
        seen.insert(f.entry.clone());
        while let Some((n, i)) = stack.pop() {
            let succs = crate::ssa::cfg::term_succs_pub(&f.blocks[&n].term);
            if i < succs.len() {
                stack.push((n.clone(), i + 1));
                if seen.insert(succs[i].clone()) {
                    stack.push((succs[i].clone(), 0));
                }
            } else {
                post.push(n);
            }
        }
        post.reverse();
        assert_eq!(got, post);
    }
}
