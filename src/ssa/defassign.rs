// src/ssa/defassign.rs - 「必定已赋值」数据流（非结构化函数的准入判据）
//
// 放什么: `definitely_assigned` —— 每个基名是否在**每一条**通往使用的路径上都已被
//   定义过。只回答这个事实，不做任何分配决定（那在 regalloc.rs）。
// 不放什么: 活性/干涉（liveness.rs）、支配（cfg.rs）、家（regalloc.rs）。
//
// 为什么需要它（而不是继续用 `Span::entry_def`）：
//   `entry_def` 是「第一次出现必须是 entry 块里的定义」—— 那是结构化函数的代理判据，
//   对 goto 形态**过严到失真**：解释器主循环把 `base/pc/cl/k` 声明在函数开头、赋值
//   在 `newframe:` 标签之后（`cl = ci_func(ci); k = cl->p->k; pc = ...; base = ...`），
//   而那段代码支配全部使用点。按 entry_def 判，这四个最热的指针全部被拒，
//   「让它们驻留寄存器」就永远做不到。
//
//   `entry_def` 想挡的是另一件事：**某条路径上没初始化就读**（`int x; if (c) x = 1;
//   return x;` 里 x 在 else 路径读到的是调用者留在寄存器里的值）。这件事的正解就是
//   必定已赋值 —— 它同时比 entry_def 更准（放过 newframe 那种形态）和更严
//   （`int x; if (c) x = 1; else x = 2;` 在 entry_def 下是拒，在它下面是收）。
//
// 保守方向：宁少算「已赋值」。多算一个就是在未初始化读上把一个**未定义行为**固定成
// 「某个确定的寄存器值」，两档对拍会变成抛硬币。

use crate::ssa::cfg::ordered_block_names;
use crate::ssa::ir::{kind_operand_ssa_vars, Function};
use std::collections::{HashMap, HashSet};

/// 每个基名是否「处处都已赋值」。
///
/// 判据：**每一次**使用所在的位置上，该基名的至少一个版本必然已经执行过。
/// 实现是块级前向数据流 + 块内顺序：
///   `IN[b] = ∩ OUT[p]`（p 遍历 b 的全部前驱），`OUT[b] = IN[b] ∪ DEF[b]`。
/// 入口块的 `IN` 是形参（值由 ABI 送进来）。不可达块的前驱集为空 ⇒ `IN = ∅`
/// （不可达块里的使用一律不算「已赋值」；它们不会被发射，宁保守）。
/// 每个基名是否「处处都已赋值」。
///
/// 判据：**每一次**使用所在的位置上，该基名的至少一个版本必然已经执行过。
/// 实现是块级前向数据流 + 块内顺序：
///   `IN[b] = ∩ OUT[p]`（p 遍历 b 的全部前驱），`OUT[b] = IN[b] ∪ DEF[b]`。
/// 入口块的 `IN` 是形参（值由 ABI 送进来）。不可达块的前驱集为空 ⇒ `IN = ∅`
/// （不可达块里的使用一律不算「已赋值」；它们不会被发射，宁保守）。
///
/// 表示：基名先 intern 成位号，IN/OUT 是 `(V+63)/64` 个 `u64` 的位图。旧实现给
/// 每个块、每一轮不动点都克隆一张 `HashSet<String>` 全集，800 块的 goto 函数
/// （解释器主循环一类）单函数要 3–4 ms；位图版把求交/并集压成词级按位运算，并
/// 用工作队列只在前驱结果真的变小时重算后继。
pub fn definitely_assigned(func: &Function) -> HashSet<String> {
    let order = ordered_block_names(func);
    let index: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let n = order.len();

    let mut names: Vec<String> = Vec::new();
    let mut ids: HashMap<String, u32> = HashMap::new();
    // 形参先占位：入口块的 IN 就是它们（未被使用的形参不进结果，见末尾的 `present`）。
    for p in &func.params {
        intern(&mut names, &mut ids, &p.base);
    }
    // 登记 IR 里出现的全部基名（旧实现的 `seen`），并留下「出现过」的位号。
    let mut ir_ids: Vec<u32> = Vec::new();
    for bb in func.blocks.values() {
        for phi in &bb.phis {
            ir_ids.push(intern(&mut names, &mut ids, &phi.dest.base));
            for (v, _) in &phi.incoming {
                ir_ids.push(intern(&mut names, &mut ids, &v.base));
            }
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                ir_ids.push(intern(&mut names, &mut ids, &d.base));
            }
            for v in kind_operand_ssa_vars(&inst.kind) {
                ir_ids.push(intern(&mut names, &mut ids, &v.base));
            }
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            ir_ids.push(intern(&mut names, &mut ids, &v.base));
        }
    }

    let nwords = names.len().div_ceil(64);
    let mut present = vec![0u64; nwords];
    for &id in &ir_ids {
        set_bit(&mut present, id);
    }
    drop(ir_ids);

    let mut params_bits = vec![0u64; nwords];
    for p in &func.params {
        if let Some(&id) = ids.get(p.base.as_str()) {
            set_bit(&mut params_bits, id);
        }
    }

    // 本块定义的全部基名（phi dest 也是定义）。
    let mut defs: Vec<Vec<u64>> = vec![vec![0u64; nwords]; n];
    for (i, name) in order.iter().enumerate() {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        for phi in &bb.phis {
            if let Some(&id) = ids.get(phi.dest.base.as_str()) {
                set_bit(&mut defs[i], id);
            }
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if let Some(&id) = ids.get(d.base.as_str()) {
                    set_bit(&mut defs[i], id);
                }
            }
        }
    }

    // 前驱/后继表从终结符派生（`bb.preds` 是构造期缓存，改过 terminator 即为脏）。
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, name) in order.iter().enumerate() {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        for s in crate::ssa::cfg::term_succs_pub(&bb.term) {
            if let Some(&j) = index.get(s.as_str()) {
                succs[i].push(j);
                preds[j].push(i);
            }
        }
    }

    let entry_idx = index.get(func.entry.as_str()).copied();

    // 可达性：不可达块对「必定已赋值」必须当作 ⊤（不提供任何约束），不能当作 ∅。
    //
    // 为什么这条是必需而不是保守：`build.rs` 把 `goto *expr` 之后的代码放进
    // `.dead` 块，而**紧跟其后的 label 会把那个死块的 terminator 从 Unreachable
    // 改成 Jump(label)**（label 降级只在 `Unreachable` 时才连线）。于是 label BB
    // 多出一个永远不执行的前驱，一条「求交」的数据流会把它当成「什么都没赋值」，
    // 把整张 label 表后面的 `base/pc/cl/k` 全判成未赋值 —— 实测就是这个前提让
    // 四个指针在 analysis-only 通道上依旧全被拒。
    let reachable: Vec<bool> = {
        let mut seen = vec![false; n];
        let mut stack: Vec<usize> = Vec::new();
        if let Some(e) = entry_idx {
            seen[e] = true;
            stack.push(e);
        }
        while let Some(i) = stack.pop() {
            for &j in &succs[i] {
                if !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        seen
    };

    // 不动点：**从 ⊤ 往下收**。
    //
    // 这一步不能从空集或「前驱已定义集」往上长：求交是单调减的方向，从小的初值
    // 出发会把自己锁在一个过小的不动点上（循环里的块永远拿不回走过一圈才有的
    // 赋值）。实测就是这个错法：`luaV_execute` 的 799 个块里 `label.startfunc`
    // IN 被算成不含形参 `L`，连带 `base/pc/cl/k` 全被拒。正确做法是标准
    // must 分析的初值：全部可达块 = 全集，入口 = 形参，再迭代求交。
    let mut universe = vec![!0u64; nwords];
    if nwords > 0 && !names.len().is_multiple_of(64) {
        universe[nwords - 1] = (1u64 << (names.len() % 64)) - 1;
    }
    let mut in_sets: Vec<Vec<u64>> = vec![universe.clone(); n];
    let mut out_sets: Vec<Vec<u64>> = vec![universe; n];
    if let Some(e) = entry_idx {
        in_sets[e] = params_bits.clone();
        let mut out = params_bits.clone();
        or_into(&mut out, &defs[e]);
        out_sets[e] = out;
    }

    // 工作队列版不动点：初值全是 ⊤，只有 IN/OUT 真的变小时才重算后继。
    let mut queued = vec![false; n];
    let mut work: Vec<usize> = Vec::new();
    for i in 0..n {
        if reachable[i] {
            queued[i] = true;
            work.push(i);
        }
    }
    while let Some(i) = work.pop() {
        queued[i] = false;
        let new_in = if Some(i) == entry_idx {
            params_bits.clone()
        } else {
            let mut acc: Option<Vec<u64>> = None;
            for &p in &preds[i] {
                // 不可达前驱按 ⊤ 处理（跳过）：它不约束任何事实。
                if !reachable[p] {
                    continue;
                }
                if let Some(a) = acc.as_mut() {
                    and_into(a, &out_sets[p]);
                } else {
                    acc = Some(out_sets[p].clone());
                }
            }
            // 可达非入口块必有可达前驱（否则它不可达）。防御性回退到 ⊤。
            acc.unwrap_or_else(|| in_sets[i].clone())
        };
        let mut new_out = new_in.clone();
        or_into(&mut new_out, &defs[i]);
        if new_in != in_sets[i] || new_out != out_sets[i] {
            in_sets[i] = new_in;
            out_sets[i] = new_out;
            for &s in &succs[i] {
                if reachable[s] && !queued[s] {
                    queued[s] = true;
                    work.push(s);
                }
            }
        }
    }

    // 逐点走一遍：任何一次使用不在「此刻已赋值」集合里，就把该基名标成不安全。
    //
    // `DCC_DEFASSIGN_DUMP=1`：把「第一次被判定为未赋值」的现场记下来（块 + 位置）。
    // 没有它，一个「没绑上」就只能看到 `not-defined-in-entry-block` 这行字。
    // 现场字符串只在 dump 打开且真判为未赋值时才构造（旧实现对每个使用点无条件
    // `format!`，大函数上本身就是一笔可观的开销）。
    static DUMP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let dump = *DUMP.get_or_init(|| std::env::var("DCC_DEFASSIGN_DUMP").is_ok());
    let mut bad = vec![0u64; nwords];
    let mut bad_at: HashMap<String, String> = HashMap::new();
    macro_rules! first_use {
        ($id:expr, $avail:expr, $at:expr) => {{
            let id: u32 = $id;
            if !get_bit($avail, id) {
                set_bit(&mut bad, id);
                if dump {
                    bad_at
                        .entry(names[id as usize].clone())
                        .or_insert_with(|| $at);
                }
            }
        }};
    }
    for (i, name) in order.iter().enumerate() {
        // 不可达块里的使用一律不算「已赋值」（它们不会被发射）。
        if !reachable[i] {
            continue;
        }
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        let mut avail = in_sets[i].clone();
        // phi 的入值在前驱末尾求值；这里按「块入口即使用」处理（保守方向）。
        for phi in &bb.phis {
            for (v, _) in &phi.incoming {
                first_use!(ids[v.base.as_str()], &avail, format!("{name}:phi"));
            }
        }
        for (k, inst) in bb.insts.iter().enumerate() {
            for v in kind_operand_ssa_vars(&inst.kind) {
                first_use!(ids[v.base.as_str()], &avail, format!("{name}:inst{k}"));
            }
            if let Some(d) = &inst.dest {
                if let Some(&id) = ids.get(d.base.as_str()) {
                    set_bit(&mut avail, id);
                }
            }
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            first_use!(ids[v.base.as_str()], &avail, format!("{name}:term"));
        }
    }
    if dump {
        let reachable_count = reachable.iter().filter(|r| **r).count();
        eprintln!("dcc: defassign {} blocks={n} reachable={reachable_count}", func.name,);
        let mut bad_names: Vec<&String> = names
            .iter()
            .enumerate()
            .filter(|(i, _)| get_bit(&bad, *i as u32))
            .map(|(_, n)| n)
            .collect();
        bad_names.sort();
        for n in bad_names {
            let at = bad_at.get(n).map(|s| s.as_str()).unwrap_or("?");
            eprintln!("  defassign bad {n} at {at}");
        }
    }

    // 结果 = 「在 IR 里出现过」减去 bad。没出现过的名字不在这里回答（交给调用方的
    // `no-ir-presence` 拒因），避免把「没有生命期」误说成「已赋值」。
    let mut out: HashSet<String> = HashSet::new();
    for (id, name) in names.iter().enumerate() {
        let id = id as u32;
        if get_bit(&present, id) && !get_bit(&bad, id) {
            out.insert(name.clone());
        }
    }
    out
}

fn intern(names: &mut Vec<String>, ids: &mut HashMap<String, u32>, base: &str) -> u32 {
    if let Some(&id) = ids.get(base) {
        return id;
    }
    let id = names.len() as u32;
    names.push(base.to_string());
    ids.insert(base.to_string(), id);
    id
}

#[inline]
fn set_bit(words: &mut [u64], id: u32) {
    words[(id >> 6) as usize] |= 1u64 << (id & 63);
}

#[inline]
fn get_bit(words: &[u64], id: u32) -> bool {
    (words[(id >> 6) as usize] >> (id & 63)) & 1 != 0
}

#[inline]
fn and_into(dst: &mut [u64], src: &[u64]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d &= *s;
    }
}

#[inline]
fn or_into(dst: &mut [u64], src: &[u64]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d |= *s;
    }
}

#[cfg(test)]
mod tests {
    use super::definitely_assigned;
    use crate::ast::{BinOp, Type};
    use crate::ssa::*;

    fn span() -> crate::diagnostics::Span {
        crate::diagnostics::Span::point("t.c", 1, 1)
    }

    fn var(base: &str) -> SsaVar {
        SsaVar {
            base: base.into(),
            version: 0,
            ty: Type::Int,
            span: span(),
        }
    }

    fn def(base: &str) -> Inst {
        Inst {
            dest: Some(var(base)),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::Int(1),
                r: Operand::Int(2),
            },
            span: span(),
        }
    }

    fn use_var(base: &str) -> Inst {
        Inst {
            dest: Some(var("_t_use")),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::Var(var(base)),
                r: Operand::Int(3),
            },
            span: span(),
        }
    }

    fn func_with_blocks(names: &[&str]) -> Function {
        let mut f = Function::new("f".into(), Type::Int, span());
        for n in names {
            f.add_block((*n).to_string());
        }
        f
    }

    fn set_term(f: &mut Function, bb: &str, term: Terminator) {
        f.blocks.get_mut(bb).unwrap().term = term;
    }

    fn push(f: &mut Function, bb: &str, inst: Inst) {
        f.blocks.get_mut(bb).unwrap().insts.push(inst);
    }

    /// 只有一条路径定义了 `a`，join 处读它就是未初始化 ⇒ 必须判为不安全。
    #[test]
    fn one_arm_definition_is_unsafe() {
        let mut f = func_with_blocks(&["then", "else", "join"]);
        set_term(
            &mut f,
            "entry",
            Terminator::Branch {
                cond: Operand::Int(1),
                t: "then".into(),
                f: "else".into(),
            },
        );
        push(&mut f, "then", def("a"));
        set_term(&mut f, "then", Terminator::Jump("join".into()));
        set_term(&mut f, "else", Terminator::Jump("join".into()));
        push(&mut f, "join", use_var("a"));
        set_term(&mut f, "join", Terminator::Ret { val: None });

        let assigned = definitely_assigned(&f);
        assert!(!assigned.contains("a"), "one-arm init must stay unsafe");
    }

    /// 两条路径都定义 ⇒ 安全。
    #[test]
    fn both_arms_definition_is_safe() {
        let mut f = func_with_blocks(&["then", "else", "join"]);
        set_term(
            &mut f,
            "entry",
            Terminator::Branch {
                cond: Operand::Int(0),
                t: "then".into(),
                f: "else".into(),
            },
        );
        push(&mut f, "then", def("a"));
        push(&mut f, "else", def("a"));
        set_term(&mut f, "then", Terminator::Jump("join".into()));
        set_term(&mut f, "else", Terminator::Jump("join".into()));
        push(&mut f, "join", use_var("a"));
        set_term(&mut f, "join", Terminator::Ret { val: None });

        let assigned = definitely_assigned(&f);
        assert!(assigned.contains("a"), "both arms init must be safe");
    }

    /// `.dead` 块（不可达，但 label 降级会把它连成前驱）不能把「已赋值」冲掉。
    #[test]
    fn unreachable_predecessor_does_not_poison() {
        let mut f = func_with_blocks(&["dead", "live"]);
        push(&mut f, "entry", def("a"));
        set_term(&mut f, "entry", Terminator::Jump("live".into()));
        // dead 没有任何来自可达块的入边，但它有指向 live 的终结符。
        set_term(&mut f, "dead", Terminator::Jump("live".into()));
        push(&mut f, "live", use_var("a"));
        set_term(&mut f, "live", Terminator::Ret { val: None });

        let assigned = definitely_assigned(&f);
        assert!(assigned.contains("a"), "unreachable predecessor is ⊤, not ∅");
    }

    /// 循环体只在第一圈之后才有的赋值，不能拿来喂循环头的首次使用。
    #[test]
    fn loop_body_definition_does_not_reach_header_use() {
        let mut f = func_with_blocks(&["head", "body", "exit"]);
        set_term(&mut f, "entry", Terminator::Jump("head".into()));
        push(&mut f, "head", use_var("a"));
        set_term(
            &mut f,
            "head",
            Terminator::Branch {
                cond: Operand::Int(1),
                t: "body".into(),
                f: "exit".into(),
            },
        );
        push(&mut f, "body", def("a"));
        set_term(&mut f, "body", Terminator::Jump("head".into()));
        set_term(&mut f, "exit", Terminator::Ret { val: None });

        let assigned = definitely_assigned(&f);
        assert!(
            !assigned.contains("a"),
            "a definition that is only in the body is not loop-carried"
        );
    }

    /// 入口处的定义要能穿过「体里不定义」的循环：这要求不动点从 ⊤ 往下收。
    #[test]
    fn entry_definition_survives_a_loop() {
        let mut f = func_with_blocks(&["head", "body", "exit"]);
        push(&mut f, "entry", def("a"));
        set_term(&mut f, "entry", Terminator::Jump("head".into()));
        set_term(
            &mut f,
            "head",
            Terminator::Branch {
                cond: Operand::Int(1),
                t: "body".into(),
                f: "exit".into(),
            },
        );
        set_term(&mut f, "body", Terminator::Jump("head".into()));
        push(&mut f, "exit", use_var("a"));
        set_term(&mut f, "exit", Terminator::Ret { val: None });

        let assigned = definitely_assigned(&f);
        assert!(
            assigned.contains("a"),
            "entry def must flow through a loop body that does not kill it"
        );
    }
}
