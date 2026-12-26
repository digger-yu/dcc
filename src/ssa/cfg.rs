// src/ssa/cfg.rs - CFG 与支配关系 (SSA pass 基础设施)
//
// 放什么: 从 Terminator 派生 CFG 的前驱/后继 (term_succs / term_succs_pub /
//   collect_all_preds / refresh_cfg)、支配与后支配 (compute_dominators / compute_ipdoms /
//   intersect_post_dom / is_back_edge / is_cycle_entry / reverse_postorder / dfs_rpo)、
//   自然循环与确定遍历序 (find_loop_body{,_multi} / predecessor_counts / ordered_block_names)、
//   结构不变式判据 (dangling_refs / duplicate_ssa_defs)。
// 不放什么: 合法性判据以外的任何 IR 改写。

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet, FastStrBuildHasher};

use crate::ssa::ir::{collect_uses_kind, collect_uses_operand, Function, Terminator};

/// 计算 BB 的 dominator set (经典迭代算法)。
/// Derive successor block names from a BB's terminator.
/// `bb.succs` can become stale after SSA passes mutate terminators
/// without updating it, so every analysis that needs successors must
/// derive them from the Terminator directly.
pub(super) fn term_succs(term: &Terminator) -> Vec<&str> {
    match term {
        Terminator::Jump(t) => vec![t.as_str()],
        Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
        Terminator::SwitchTable {
            targets, default, ..
        } => {
            let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
            if !s.contains(&default.as_str()) {
                s.push(default.as_str());
            }
            s
        },
        // computed goto: 目标集合就是全部 label BB（构造期已定）。
        Terminator::Dispatch { targets, .. } => targets.iter().map(|t| t.as_str()).collect(),
        _ => vec![],
    }
}

/// Derive predecessor block names from all BB terminators.
/// Same rationale as `term_succs`: `bb.preds` can become stale.
///
/// 已 pub：循环识别同样只能从终结符派生前驱 —— `bb.preds` 是构造期缓存，改过
/// terminator 即脏，另写一份派生逻辑必然与这里漂移。
pub(super) fn collect_all_preds(func: &Function) -> HashMap<String, Vec<String>> {
    let mut preds: HashMap<String, Vec<String>> = HashMap::default();
    // 遍历序必须确定。直接 `for (name, bb) in &func.blocks` 迭代的是 HashMap,
    // 进程随机哈希种子会让同一个目标块的前驱列表每次给出不同顺序 —— 集合
    // 内容不变, 但这个序会随 `refresh_cfg` 写进 `bb.preds` 缓存, 于是
    // `DCC_SSA_IR_DUMP` 的读数逐次不稳定 (实测同一二进制连跑 8 次出两种序),
    // 拿它做差分对拍时会把「同一个二进制」误当成「两个行为」。
    // 走本模块的 `ordered_block_names`: 与 `passes::preds_from_terminators`
    // 用同一套确定序, 也让任何依赖前驱序的消费者天然可复现。
    for name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&name) else {
            continue;
        };
        for t in term_succs(&bb.term) {
            preds.entry(t.to_string()).or_default().push(name.clone());
        }
    }
    preds
}

/// 支配关系，按**支配树 + 区间编号**表示。
///
/// 旧实现是 `HashMap<块名, HashSet<块名>>`：每个块一份「全部支配者」的字符串集合，
/// 初始值还是 `all.clone()`（= 全体块名）。那是 Θ(B²) 个 `String`，在 B 只有几万
/// 时就吃掉几 GB —— 实测 `gcc.c-torture/compile/20001226-1.c`（8192 条
/// `if (a>b) goto gt;` ⇒ 16k+ 块）在 `-O2` 跑 30 s 后 `E1137: compiler ran out of
/// memory`，`pr34093.c`（1000 个 case 的 switch）建 IR 就花 7.8 s / 1.27 GB。两者
/// 都死在同一条 Θ(B²) 上，和函数写得好不好无关 —— 是分析本身的内存阶。
///
/// 现在：Cooper–Harvey–Kennedy 不动点求**直接支配者**（每块一个下标，O(B) 内存），
/// 再在支配树上做一次迭代 DFS 记 `tin/tout`，于是「a 支配 b」是两次区间比较。
/// 算法与 `compute_ipdoms` 同一套（那份早就不是集合形态了）。
///
/// 语义与旧实现逐条对齐，调用点只需把 `doms.get(b).contains(a)` 读成
/// `doms.dominates(a, b)`：
///   * entry 只支配自己与后继，不「支配全体」；
///   * **不可达块**的支配集只有它自己（旧实现在定点迭代后专门收敛成这个形状，
///     否则它每条出边都会被判成回边，重建凭空造 `while(1){}`）；
///   * 名字不在图里 ⇒ 一律 false（旧 `get()` 返回 None）。
#[derive(Clone, Debug)]
pub(crate) struct Dominators {
    names: Vec<String>,
    index: HashMap<String, usize>,
    /// `idom[i]`：i 的直接支配者。`SELF` = 没有（entry 或不可达块）。
    idom: Vec<usize>,
    /// 支配树上的 DFS 进入/离开时刻。`a` 支配 `b` ⇔ `tin[a] <= tin[b] && tout[b] <= tout[a]`。
    tin: Vec<u32>,
    tout: Vec<u32>,
    /// 是否从 entry 可达。不可达块的支配集只有自己。
    reachable: Vec<bool>,
}

const SELF: usize = usize::MAX;

impl Dominators {
    pub(crate) fn empty() -> Self {
        Self {
            names: Vec::new(),
            index: HashMap::default(),
            idom: Vec::new(),
            tin: Vec::new(),
            tout: Vec::new(),
            reachable: Vec::new(),
        }
    }

    /// `a` 是否支配 `b`（含 `a == b`）。
    pub(crate) fn dominates(&self, a: &str, b: &str) -> bool {
        let (Some(&i), Some(&j)) = (self.index.get(a), self.index.get(b)) else {
            return false;
        };
        self.dominates_index(i, j)
    }

    /// 已解析下标形态的 `dominates`，供热循环避免每次两次 `HashMap` 查名。
    pub(crate) fn dominates_index(&self, i: usize, j: usize) -> bool {
        if i >= self.reachable.len() || j >= self.reachable.len() {
            return false;
        }
        if !self.reachable[j] {
            // 不可达块：旧实现的支配集收敛成 {自己}。
            return i == j;
        }
        if !self.reachable[i] {
            return false;
        }
        self.tin[i] <= self.tin[j] && self.tout[j] <= self.tout[i]
    }

    /// 名字是否在图里（旧 `HashMap::get` 的 `Some/None` 语义）。
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    /// 该块是否从 entry 可达。不可达块在支配树里只有自己，不应被当成
    /// 循环的 preheader/出口前驱（否则会漏插循环 phi）。
    pub(crate) fn is_reachable(&self, name: &str) -> bool {
        self.index
            .get(name)
            .map(|&i| self.reachable[i])
            .unwrap_or(false)
    }

    pub(crate) fn block_count(&self) -> usize {
        self.names.len()
    }

    pub(crate) fn index_of(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub(crate) fn name_at(&self, idx: usize) -> Option<&str> {
        self.names.get(idx).map(|s| s.as_str())
    }

    /// Index form of [`Self::idom_of`] for hot dominator walks.
    pub(crate) fn idom_index_of(&self, j: usize) -> Option<usize> {
        if !self.reachable.get(j).copied().unwrap_or(false) {
            return None;
        }
        let i = *self.idom.get(j)?;
        if i == SELF || i == j {
            return None;
        }
        Some(i)
    }

    /// `b` 的**直接支配者**（`idom`）。
    ///
    /// entry 与不可达块没有支配者 ⇒ `None`。调用方沿这条链向上走就得到
    /// 「b 的支配链」—— 用来把「祖先上的定义在本块有效」这件事写成一张
    /// 可累加的表（见 `lower.rs::insert_label_phis`）。
    pub(crate) fn idom_of(&self, b: &str) -> Option<&str> {
        let &j = self.index.get(b)?;
        if !self.reachable[j] {
            // 不可达块的支配集只有自己 ⇒ 没有（可用的）直接支配者。
            return None;
        }
        let i = self.idom[j];
        // `compute_dominators` 把 entry 的 idom 设成它自己（`idom[entry] = entry`），
        // 所以「idom 指向自己」就是「没有支配者」—— 必须在这里断开，否则
        // 「沿 idom 链向上走」的调用方会绕成死循环。
        if i == SELF || i == j {
            return None;
        }
        self.names.get(i).map(|s| s.as_str())
    }
}

pub(super) fn compute_dominators(func: &Function) -> Dominators {
    let mut doms = Dominators::empty();
    if !func.blocks.contains_key(&func.entry) {
        return doms;
    }
    // 1. 确定序编号（`ordered_block_names`：创建序 + 未登记块按名字排序）。
    let names = ordered_block_names(func);
    let n = names.len();
    let mut index: HashMap<String, usize> =
        HashMap::with_capacity_and_hasher(n, FastStrBuildHasher);
    for (i, name) in names.iter().enumerate() {
        index.insert(name.clone(), i);
    }
    // 2. 后继/前驱（下标形态；未登记的目标直接忽略）。
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, name) in names.iter().enumerate() {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        for s in term_succs(&bb.term) {
            if let Some(&j) = index.get(s) {
                succs[i].push(j);
                preds[j].push(i);
            }
        }
    }
    // 3. 从 entry 出发的逆后序（迭代 DFS：旧实现是递归的，块数一多本身就是栈溢出源）。
    let entry = index[&func.entry];
    let mut post: Vec<usize> = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(entry, 0)];
    visited[entry] = true;
    while let Some(&(node, next)) = stack.last() {
        if next < succs[node].len() {
            let child = succs[node][next];
            stack.last_mut().unwrap().1 += 1;
            if !visited[child] {
                visited[child] = true;
                stack.push((child, 0));
            }
        } else {
            post.push(node);
            stack.pop();
        }
    }
    let rpo: Vec<usize> = post.iter().rev().copied().collect();
    // `num[i]`：在 RPO 里的位置（未达块 `usize::MAX`）。CHK 的 `intersect` 要它。
    let mut num = vec![usize::MAX; n];
    for (pos, &i) in rpo.iter().enumerate() {
        num[i] = pos;
    }
    let reachable: Vec<bool> = num.iter().map(|&p| p != usize::MAX).collect();
    // 4. Cooper–Harvey–Kennedy 不动点：idom[n] = 前驱 idom 在支配树上的最近公共祖先。
    let mut idom = vec![SELF; n];
    idom[entry] = entry;
    let mut changed = true;
    while changed {
        changed = false;
        for &node in rpo.iter().skip(1) {
            let mut cand = SELF;
            for &p in &preds[node] {
                // 前驱还没算出 idom（本遍刚进 RPO 的块）时跳过 —— 与经典 CHK 同。
                if !reachable[p] || (idom[p] == SELF && p != entry) {
                    continue;
                }
                cand = if cand == SELF {
                    p
                } else {
                    // 沿支配树上行到最近公共祖先。RPO 编号在树上**不**单调，所以
                    // 两边各自往上走到同号 —— 与 `intersect_post_dom` 同一写法。
                    let (mut a, mut b) = (cand, p);
                    while a != b {
                        while num[a] > num[b] {
                            a = idom[a];
                        }
                        while num[b] > num[a] {
                            b = idom[b];
                        }
                    }
                    a
                };
            }
            if cand != SELF && idom[node] != cand {
                idom[node] = cand;
                changed = true;
            }
        }
    }
    // 5. 支配树的区间编号（迭代 DFS：儿子 = idom 为自己的块）。
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        if reachable[i] && i != entry && idom[i] != SELF {
            children[idom[i]].push(i);
        }
    }
    let mut tin = vec![0u32; n];
    let mut tout = vec![0u32; n];
    let mut clock = 0u32;
    let mut st: Vec<(usize, usize)> = vec![(entry, 0)];
    tin[entry] = clock;
    clock += 1;
    while let Some(&(node, next)) = st.last() {
        if next < children[node].len() {
            let child = children[node][next];
            st.last_mut().unwrap().1 += 1;
            tin[child] = clock;
            clock += 1;
            st.push((child, 0));
        } else {
            tout[node] = clock;
            clock += 1;
            st.pop();
        }
    }
    // 不可达块：`idom = SELF`、区间给一个独占点，`dominates` 里另按 `reachable` 收敛。
    for i in 0..n {
        if !reachable[i] {
            tin[i] = clock;
            tout[i] = clock;
            clock += 1;
        }
    }
    doms.names = names;
    doms.index = index;
    doms.idom = idom;
    doms.tin = tin;
    doms.tout = tout;
    doms.reachable = reachable;
    doms
}

/// 结构不变式检查: SSA IR 里每个被引用的名字都必须有定义。
///
/// 自检谓词的用途: 删除指令的 pass (值编号、死代码消除) 都是
/// 「改写引用 + 删除定义」两步动作, 其中任一步因guards/去重而被跳过时, 留下的就是
/// 指向已删定义的悬空引用 —— 重建后表现为读一个从未赋值的临时名/槽位, 是**静默**错值。
/// GVN 曾因「拒绝第二次改写同一源名但仍记录删除」造出过 `if (_tbin_2)` 这种引用。
/// 把它做成可调用的谓词, 单测就能把该不变式长期钉住。
pub(super) fn dangling_refs(func: &Function) -> Vec<String> {
    let mut defined: HashSet<String> = HashSet::default();
    for p in &func.params {
        defined.insert(p.name());
    }
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                defined.insert(d.name());
            }
        }
        for phi in &bb.phis {
            defined.insert(phi.dest.name());
        }
    }
    let mut bad: Vec<String> = Vec::new();
    for bb in ordered_block_names(func) {
        let Some(b) = func.blocks.get(&bb) else {
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        for inst in &b.insts {
            names.extend(collect_uses_kind(&inst.kind));
        }
        for phi in &b.phis {
            for (v, _) in &phi.incoming {
                names.push(v.name());
            }
        }
        match &b.term {
            Terminator::Ret { val: Some(o) } => names.extend(collect_uses_operand(o)),
            Terminator::Branch { cond, .. } => names.extend(collect_uses_operand(cond)),
            Terminator::SwitchTable { idx, .. } => names.extend(collect_uses_operand(idx)),
            Terminator::Dispatch { target, .. } => names.extend(collect_uses_operand(target)),
            _ => {},
        }
        for n in names {
            if !defined.contains(&n) {
                bad.push(format!("{bb}: {n}"));
            }
        }
    }
    bad.sort();
    bad.dedup();
    bad
}

/// 结构不变式：全函数**单赋值** —— 每个 SSA 名最多被定义一次
/// (一个 dest 指令或一个 phi)。返回违反该不变式的名字列表。
///
/// 为什么必须有这条检查而不只靠 `dangling_refs`：pass 可以保留原有指令不动、
/// 只把一批副本追到同一个块末尾，就造成同 SSA 名的多条定义。那在真 SSA 里
/// 不会报错（读的都是名字），但 SSA→AST 重建按**基名塌缩 + 发射序**产出语句，
/// 副本会被**再执行一遍**：如果两份中间夹了对同一基名的写入，第二份算出的就是
/// 错值。已删的 SSA 层伪 `loop_tiling`（“把纯运算指令复制一份追加”）就是这条
/// 不变式的真实反例，当时实测 -O3 得 38 而应 32。
pub(super) fn duplicate_ssa_defs(func: &Function) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::default();
    let mut dup: HashSet<String> = HashSet::default();
    for bb in func.blocks.values() {
        for phi in &bb.phis {
            if !seen.insert(phi.dest.name()) {
                dup.insert(phi.dest.name());
            }
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if !seen.insert(d.name()) {
                    dup.insert(d.name());
                }
            }
        }
    }
    let mut out: Vec<String> = dup.into_iter().collect();
    out.sort();
    out
}

/// 由终结符重建 `bb.preds` / `bb.succs` —— 这两个字段是全函数唯一的缓存型 CFG 数据。
///
/// 为什么必须由本函数统一维护: `preds`/`succs` 是在接线时逐个 `push` 上去的, 而任何
/// 改写 terminator 的动作 (for 循环的旋转、`lower_switches_in_func`、SCCP 的常量 switch
/// 折叠、跳转穿线) 都**不会**同步它们。而 `find_loop_body_multi` 这类分析又是沿
/// `preds` 反向走的 —— 读到的就是旧边。实测后果不是「少优化一点」而是重建出错:
/// `for (...) { if (i==1) continue; ... }` 的回边被发成空的 `if (i<n) {}`, 循环一次也不跑。
/// 本模块开头 `term_succs` / `collect_all_preds` 的注释早就写明「preds 会陈旧」,
/// 但没人负责让它不陈旧 —— 现在有两个读取点就有一份真源。
pub(crate) fn refresh_cfg(func: &mut Function) {
    // 显式失效：CFG 刚被改写或即将被规范化，旁路分析全部作废。
    // 即使这里漏了，`analysis::cfg_fingerprint` 也会在下次读取时兜住。
    super::invalidate_analysis(func);
    let preds = collect_all_preds(func);
    for bb in func.blocks.values_mut() {
        bb.succs = term_succs(&bb.term)
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        bb.preds = preds.get(&bb.name).cloned().unwrap_or_default();
    }
}

/// 从终结符派生后继的共享入点 (与 `term_succs` 同一真源, 供 `ssa` 内的 pass 使用)。
pub(crate) fn term_succs_pub(term: &Terminator) -> Vec<String> {
    term_succs(term)
        .into_iter()
        .map(|s| s.to_string())
        .collect()
}

/// Find the body blocks of a natural loop (header, latch).
/// Loop body = {header} ∪ {blocks that can reach latch without going through header}
///
/// 已 pub：「在环内」与「受头支配」不是同一个关系 —— 循环出口也受头支配
/// （实测 `while.end` 的支配集含 `while.cond`），拿支配关系当环内判据会把出口
/// 误当成环内后继，然后把整个 `while` 形态错拒。循环识别必须用这里的结果；
/// 另写一份自然循环收集只会与这里漂移。
///
/// 返回值按名字排序: 调用方会用它决定 phi 插入序, 直接 `HashSet::into_iter()`
/// 会把进程随机哈希序泄到下游。
pub(super) fn find_loop_body(func: &Function, header: &str, latch: &str) -> Vec<String> {
    find_loop_body_multi(func, header, std::slice::from_ref(&latch.to_string()))
}

/// 多 latch 版本的自然循环体收集。
///
/// 多个 latch (如 `if (c) continue;` 的 latch 与尾部回边共存) 必须全部参与
/// 反向 DFS: 只从单个 latch 出发会漏掉其它 latch 所在的分支区域, SSA→AST
/// 重建时那部分会被误判为“循环外后继”而发成 `break` (continue 语义丢失,
/// 循环提前终止)。
pub(crate) fn find_loop_body_multi(
    func: &Function,
    header: &str,
    latches: &[String],
) -> Vec<String> {
    let mut body: HashSet<String> = HashSet::default();
    body.insert(header.to_string());
    // Reverse DFS from every latch, not going through header
    let mut stack: Vec<String> = latches
        .iter()
        .filter(|l| l.as_str() != header)
        .cloned()
        .collect();
    while let Some(bb) = stack.pop() {
        if !body.insert(bb.clone()) {
            continue;
        }
        if let Some(bb_data) = func.blocks.get(&bb) {
            for pred in &bb_data.preds {
                if pred != header && !body.contains(pred) {
                    stack.push(pred.clone());
                }
            }
        }
    }
    let mut v: Vec<String> = body.into_iter().collect();
    v.sort();
    v
}

/// 返回确定性的 BB 遍历序: 先按 `block_order` (创建序), 再补上 `blocks`
/// 里未出现在 `block_order` 的 key (按名字排序)。
///
/// 为什么需要: `blocks: HashMap<String, BasicBlock>` 的 `values()`/`keys()`
/// 迭代序由进程随机种子决定。任何“递增编号”或“首个胜出”型逻辑（如 alias set id、
/// 变量类型/声明序）一旦建立在它之上, 就会泄漏到产物字节里。同时保留
/// `block_order` 未能覆盖的块, 以免新增块静默丢失。
pub(super) fn ordered_block_names_ref(func: &Function) -> Vec<&str> {
    let mut emitted: HashSet<&str> =
        HashSet::with_capacity_and_hasher(func.blocks.len(), FastStrBuildHasher);
    let mut out: Vec<&str> = Vec::with_capacity(func.blocks.len());
    for n in &func.block_order {
        if func.blocks.contains_key(n) && emitted.insert(n.as_str()) {
            out.push(n.as_str());
        }
    }
    let mut rest: Vec<&str> = func
        .blocks
        .keys()
        .map(String::as_str)
        .filter(|k| !emitted.contains(k))
        .collect();
    rest.sort_unstable();
    out.extend(rest);
    out
}

pub(super) fn ordered_block_names(func: &Function) -> Vec<String> {
    ordered_block_names_ref(func)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Precompute the set of block names that are targets of a back edge once per
/// rebuild / CFG analysis.  `is_cycle_entry` used to rescan every block (and
/// allocate a successor vec per block) for each visited block, giving O(B²).
pub(crate) fn cycle_headers(func: &Function, doms: &Dominators) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::default();
    for (name, bb) in &func.blocks {
        let mut check = |to: &str| {
            if is_back_edge(name, to, doms) {
                out.insert(to.to_owned());
            }
        };
        match &bb.term {
            Terminator::Jump(t) => check(t),
            Terminator::Branch { t, f, .. } => {
                check(t);
                check(f);
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for t in targets {
                    check(t);
                }
                check(default);
            },
            Terminator::Dispatch { targets, .. } => {
                for t in targets {
                    check(t);
                }
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
    }
    out
}

/// Check if a block is the target of a back edge (cycle entry).
pub(super) fn is_cycle_entry(bb_name: &str, func: &Function, doms: &Dominators) -> bool {
    for (name, bb) in &func.blocks {
        if !is_back_edge(name, bb_name, doms) {
            continue;
        }
        let succs = match &bb.term {
            Terminator::Jump(t) => vec![t.as_str()],
            Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
                if !s.contains(&default.as_str()) {
                    s.push(default.as_str());
                }
                s
            },
            Terminator::Dispatch { targets, .. } => targets.iter().map(|t| t.as_str()).collect(),
            _ => vec![],
        };
        if succs.contains(&bb_name) {
            return true;
        }
    }
    false
}

/// 计算每个块的前驱个数 (含回边; 同一终结符重复的目标只计一次)。
pub(super) fn predecessor_counts(func: &Function) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::default();
    for bb in func.blocks.values() {
        let mut succs: Vec<&str> = Vec::new();
        match &bb.term {
            Terminator::Jump(t) => succs.push(t.as_str()),
            Terminator::Branch { t, f, .. } => {
                succs.push(t.as_str());
                succs.push(f.as_str());
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for tg in targets {
                    succs.push(tg.as_str());
                }
                succs.push(default.as_str());
            },
            Terminator::Dispatch { targets, .. } => {
                for tg in targets {
                    succs.push(tg.as_str());
                }
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
        let mut uniq: HashSet<&str> = HashSet::default();
        for s in succs {
            if uniq.insert(s) {
                *counts.entry(s.to_string()).or_insert(0) += 1;
            }
        }
    }
    counts
}

/// 反向 CFG 的直接后支配者 (`ipdom[b] = j`: 从 `b` 走到函数出口的**全部**路径
/// 都必经过的、离 `b` 最近的那个块)。
///
/// 为什么需要它: 旧的 `branch_join` 只沿「唯一前驱 + 无条件跳转」链前进, 碰到
/// 二分支就放弃。于是「分支的某一条路径本身又是一个分支」时凝聚点被判为不存在,
/// `rebuild_bb` 就把凝聚块内联进**第一条**展开的路径并用共享的 `visited` 把它标成
/// 已处理 —— 另一条路径重建时它返回空, `If` 之后的所有语句只在条件为真时执行。
/// 实测: `x = a > 10 ? 1 : (a > 3 && a < 9);` 编译后整个主函数在赋值之后就提前
/// 返回, 后面的 `printf` 一句也不执行 (静默丢代码, 不是编不过)。
///
/// 算法: Cooper–Harvey–Kennedy 不动点迭代在反向 CFG (以虚拟出口为根) 上求支配树,
/// 即原 CFG 的后支配树。`Unreachable` / 不可达出口的块不进入结果。
pub(super) fn compute_ipdoms(func: &Function) -> HashMap<String, String> {
    /// 虚拟出口: 所有 `return` 块的共同后继。
    const EXIT: &str = "\u{1}[postdom-exit]";
    // 1. 正向后继 (`Ret` 额外指向虚拟出口)
    let mut succs: HashMap<&str, Vec<&str>> = HashMap::default();
    for (name, bb) in &func.blocks {
        let mut v: Vec<&str> = term_succs(&bb.term);
        if matches!(bb.term, Terminator::Ret { .. }) {
            v.push(EXIT);
        }
        succs.insert(name.as_str(), v);
    }
    // 2. 反向边
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::default();
    rev.entry(EXIT).or_default();
    for (from, ss) in &succs {
        for s in ss {
            rev.entry(s).or_default().push(from);
        }
    }
    // 3. 反向 CFG 的逆后序 (RPO) 与编号
    let mut post: Vec<&str> = Vec::new();
    let mut visited: HashSet<&str> = HashSet::default();
    visited.insert(EXIT);
    let mut stack: Vec<(&str, usize)> = vec![(EXIT, 0)];
    // `last().copied()`：`(&str, usize)` 是 Copy，先取值再匹配，循环体里
    // `stack.last_mut()` / `stack.pop()` 就不会和循环条件里的借用打架。
    while let Some((n, idx)) = stack.last().copied() {
        let children: &[&str] = match rev.get(n) {
            Some(v) => v.as_slice(),
            None => &[],
        };
        if idx < children.len() {
            let c = children[idx];
            // 只能在子列表不再被借用时才拿可变引用
            let need_push = visited.insert(c);
            if let Some(top) = stack.last_mut() {
                top.1 += 1;
            }
            if need_push {
                stack.push((c, 0));
            }
        } else {
            post.push(n);
            stack.pop();
        }
    }
    post.reverse();
    let num: HashMap<&str, usize> = post
        .iter()
        .copied()
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();
    // 4. 不动点迭代 (Cooper–Harvey–Kennedy)
    //
    // 注意两张表用途不同:**遍历序**用反向图的邻接 (`rev`, 即从出口能走到谁),
    // 而求 `n` 的直接后支配者要看的是反向图的**前驱** = 正向 CFG 的**后继**
    // (`succs[n]`) —— 混用 `rev` 会把所有块的 idom 算成空。
    let mut idom: HashMap<&str, &str> = HashMap::default();
    idom.insert(EXIT, EXIT);
    let mut changed = true;
    while changed {
        changed = false;
        for n in post.iter().skip(1) {
            let forward_succs: &[&str] = match succs.get(n) {
                Some(v) => v.as_slice(),
                None => &[],
            };
            let mut cand: Option<&str> = None;
            for p in forward_succs {
                if !idom.contains_key(p) {
                    continue;
                }
                cand = Some(match cand {
                    None => *p,
                    Some(x) => intersect_post_dom(x, p, &idom, &num),
                });
            }
            if let Some(d) = cand {
                if idom.get(n) != Some(&d) {
                    idom.insert(n, d);
                    changed = true;
                }
            }
        }
    }
    // 5. 去掉虚拟出口与自己, 只留真实块名的后支配关系
    let mut out: HashMap<String, String> = HashMap::default();
    for (n, d) in idom {
        if n == EXIT || d == EXIT || n == d {
            continue;
        }
        out.insert(n.to_string(), d.to_string());
    }
    out
}

/// 在 RPO 编号上取两个候选后支配者的最近公共祖先。
fn intersect_post_dom<'a>(
    mut a: &'a str,
    mut b: &'a str,
    idom: &HashMap<&'a str, &'a str>,
    num: &HashMap<&'a str, usize>,
) -> &'a str {
    while a != b {
        while num[a] < num[b] {
            b = idom[b];
        }
        while num[b] < num[a] {
            a = idom[a];
        }
    }
    a
}

/// Check if edge from→to is a back edge (to dominates from).
pub(super) fn is_back_edge(from: &str, to: &str, doms: &Dominators) -> bool {
    doms.dominates(to, from)
}
