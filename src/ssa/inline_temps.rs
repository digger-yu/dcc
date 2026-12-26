// src/ssa/inline_temps.rs - 合成临时值的内联窗口 (SSA→AST 重建的前置决策)
//
// 放什么: ExpandedTemp / InlinePlan / plan_inlined_temps / inline_window_safe /
//   is_synthetic_temp_base / is_addr_producer / find_use_site。
// 不放什么: 出口边的归属判据在 loop_exit.rs; 单条指令→表达式的翻译在 expr_rebuild.rs;
//   控制流重建与内联结果的实际发射在 rebuild.rs。
// 注: plan_inlined_temps 必须在生成局部声明之前调用 —— 未内联的临时值会退化成一条
//   赋值语句, 其名字必须进局部声明表, 声明序因此依赖内联决策。

use std::collections::HashSet;

use crate::ast::{BinOp, Expr, InitItem, Type};

use crate::ssa::expr_rebuild::{inst_to_expr_resolved, op_count_in_kind, op_count_in_op};
use crate::ssa::ir::{
    for_each_operand_var, for_each_written_base, inst_clobbers_memory, inst_reads_memory,
    inst_unremovable, Function, Inst, InstKind, Operand, OrderedNameSet, SsaMap, SsaVar,
    Terminator,
};
use crate::symbol::Sym;

fn same_ssa(a: &SsaVar, b: &SsaVar) -> bool {
    a.version == b.version && a.base == b.base
}
use crate::ssa::rebuild::{inst_has_side_effect, is_lower_ir_temp_base, is_pass_hint_inst};

// 每个 subst 条目都拥有整棵展开树；不设上限会让长链形成平方级复制。
const MAX_INLINE_EXPR_NODES: usize = 256;

fn expr_nodes(expr: &Expr) -> usize {
    match expr {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => 1usize
            .saturating_add(expr_nodes(l))
            .saturating_add(expr_nodes(r)),
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => 1usize.saturating_add(expr_nodes(e)),
        Expr::Index { arr, idx, .. } => 1usize
            .saturating_add(expr_nodes(arr))
            .saturating_add(expr_nodes(idx)),
        Expr::Call { callee, args, .. } => args
            .iter()
            .fold(1usize, |n, arg| n.saturating_add(expr_nodes(arg)))
            .saturating_add(expr_nodes(callee)),
        Expr::Cond {
            cond, then_, else_, ..
        } => 1usize
            .saturating_add(expr_nodes(cond))
            .saturating_add(expr_nodes(then_))
            .saturating_add(expr_nodes(else_)),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().fold(1usize, |n, item| {
                let value = match item {
                    InitItem::Expr(value) | InitItem::Designated { value, .. } => value,
                };
                n.saturating_add(expr_nodes(value))
            })
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs
                .iter()
                .chain(inputs.iter())
                .fold(1usize, |n, value| n.saturating_add(expr_nodes(value)))
        },
        Expr::Offsetof { data, .. } => data
            .indices
            .iter()
            .fold(1usize, |n, value| n.saturating_add(expr_nodes(value))),
        Expr::StmtExpr { block, .. } => usize::saturating_add(1, block.items.len()),
        _ => 1,
    }
}

fn operand_nodes_lb(
    o: &Operand,
    subst: &SsaMap<Option<Expr>>,
    expanded: &SsaMap<ExpandedTemp>,
) -> usize {
    if let Operand::Var(v) = o {
        if matches!(subst.get(v), Some(Some(_))) {
            return expanded.get(v).map(|i| i.expr_nodes).unwrap_or(1);
        }
    }
    1
}

/// Cheap lower bound on the expanded expression node count, used to reject
/// oversized inline chains before constructing (and repeatedly cloning) the
/// whole expression tree.  Exact for Bin/Un/Cast/Index arithmetic; complex
/// assignment/address wrappers add their extra wrapper nodes below.
fn inst_nodes_lower_bound(
    kind: &InstKind,
    subst: &SsaMap<Option<Expr>>,
    expanded: &SsaMap<ExpandedTemp>,
) -> usize {
    let mut n = 1usize;
    crate::ssa::ir::for_each_operand(kind, |o| {
        n = n.saturating_add(operand_nodes_lb(o, subst, expanded));
    });
    match kind {
        InstKind::Store { .. } | InstKind::IndexStore { .. } | InstKind::MemberStore { .. } => {
            n.saturating_add(2)
        },
        InstKind::IndexAddr { .. } | InstKind::MemberAddr { .. } => n.saturating_add(1),
        _ => n,
    }
}

/// `name` 在指令/terminator 中的**首个**使用点: (块名, 序号), 序号 == insts.len()
/// 表示它出现在该块的 terminator 上。
fn find_use_site(func: &Function, name: &str) -> Option<(String, usize)> {
    for bb_name in &func.block_order {
        let Some(bb) = func.blocks.get(bb_name) else {
            continue;
        };
        for (i, inst) in bb.insts.iter().enumerate() {
            if op_count_in_kind(&inst.kind, name) > 0 {
                return Some((bb_name.clone(), i));
            }
        }
        let in_term = match &bb.term {
            Terminator::Ret { val: Some(o) } => op_count_in_op(o, name) > 0,
            Terminator::Branch { cond, .. } => op_count_in_op(cond, name) > 0,
            Terminator::SwitchTable { idx, .. } => op_count_in_op(idx, name) > 0,
            Terminator::Dispatch { target, .. } => op_count_in_op(target, name) > 0,
            _ => false,
        };
        if in_term {
            return Some((bb_name.clone(), bb.insts.len()));
        }
    }
    None
}

/// `name` 是否被某个块的 **phi** 读（作为 incoming）。
///
/// phi 的入边**不在** `find_use_site`/`use_count` 的视野里（它们只扫 inst 与
/// terminator），但 `rebuild_cycle` 会把头块 phi 的 dest **别名**到第一个 incoming
/// （基名塌缩），于是「读那个 phi」在 AST 里就是「读那个名字的槽」。所以一个只被
/// phi 读的合成临时值不是「无人读」，而是**那个槽的初始化**：把它的定义当内联丢掉，
/// 槽就再也没人写过 —— 静默读未初始化，不是编译错误。
///
/// 实测形状（轮转 phi 造的）：`tests/fixtures/opt/ssa_pipe_chain.c::chain_load4`
/// 与 `tests/fixtures/opt/ssa_pipe_rotation.c::rot_load4` 这类依赖载入链 ——
/// prologue 的最后一条 `_tbin_4 = a & 7` 只被 kernel 头的轮转 phi 读，丢掉后第一轮
/// `_tidx_9 = idx[_tbin_4]` 读到 0，-O2 得 372 而 gcc 四档都是 375。
fn read_by_phi(func: &Function, v: &SsaVar) -> bool {
    func.blocks.values().any(|bb| {
        bb.phis
            .iter()
            .any(|p| p.incoming.iter().any(|(src, _)| same_ssa(src, v)))
    })
}

/// 把一个临时值内联到使用点后, 该表达式**实际**读取的基名与内存/副作用需求。
struct ExpandedTemp {
    read_bases: HashSet<String>,
    reads_mem: bool,
    has_side_effect: bool,
    /// 展开链上是否有**不可整条丢弃**的指令 (Call/Store/volatile 访问)。
    /// 与 `has_side_effect` 分开: 后者只管「重算时机」, 这一格管「能不能不发射」。
    unremovable: bool,
    /// 展开链上最早一环在本块内的序号 (安全窗口的左边界)
    min_idx: usize,
    /// 这条展开链包含的指令序号（会被整体搬到使用点；窗口判定必须跳过它们自身，
    /// 否则把 Call 内联进 Branch 时，窗口会扫到 Call 自己而误判为「被自己 clobber」）。
    moved: Vec<usize>,
    expr_nodes: usize,
}

/// 判定「把 `inst` 的结果内联到它唯一的使用点」是否保持语义。
///
/// 返回 `None` = 不安全 (调用方必须保留为独立赋值语句)。判定窗口是块内的
/// `[min_idx, use_pos)`:
///   * 窗口内不得写入表达式读到的任何**基名** —— 基名塌缩后这就是重算时机错;
///   * 表达式若读内存或自带副作用, 窗口内不得有任何写内存/调用/volatile 访问;
///   * 使用点必须与定义点同块 —— 跨块时中间可能经过任意循环回边/分支,
///     无法在「一条直线窗口」里证明稳定, 保守拒绝;
///   * 链式内联的操作数也必须同块且在窗口左界之前。
fn inline_window_safe(
    func: &Function,
    def_var: &SsaVar,
    def_bb: &str,
    def_idx: usize,
    inst: &Inst,
    def_pos: &SsaMap<(Sym, usize)>,
    addr_base: &SsaMap<String>,
    subst: &SsaMap<Option<Expr>>,
    expanded: &SsaMap<ExpandedTemp>,
    use_sites: &SsaMap<Vec<(Sym, usize)>>,
    phi_reads: &SsaMap<()>,
) -> Option<ExpandedTemp> {
    let mut info = ExpandedTemp {
        read_bases: HashSet::new(),
        reads_mem: inst_reads_memory(&inst.kind),
        has_side_effect: inst_has_side_effect(&inst.kind),
        unremovable: inst_unremovable(&inst.kind),
        min_idx: def_idx,
        moved: vec![def_idx],
        expr_nodes: 1,
    };
    let mut failed = false;
    for_each_operand_var(&inst.kind, |uvar| {
        if failed {
            return;
        }
        if !matches!(subst.get(uvar), Some(Some(_))) {
            // 操作数保留为真实变量 (具名局部 / 未内联的临时值): 它按基名参与检查。
            info.read_bases.insert(uvar.base.clone());
            return;
        }
        let Some(&(blk, idx)) = def_pos.get(uvar) else {
            failed = true;
            return;
        };
        if blk.as_str() != def_bb {
            failed = true;
            return;
        }
        let Some(inner) = expanded.get(uvar) else {
            failed = true;
            return;
        };
        info.read_bases.extend(inner.read_bases.iter().cloned());
        info.reads_mem |= inner.reads_mem;
        info.has_side_effect |= inner.has_side_effect;
        info.unremovable |= inner.unremovable;
        info.min_idx = info.min_idx.min(inner.min_idx).min(idx);
        info.moved.extend(inner.moved.iter().copied());
        info.moved.push(idx);
        info.expr_nodes = info.expr_nodes.saturating_add(inner.expr_nodes);
    });
    if failed {
        return None;
    }
    let (u_bb, u_pos) = match use_sites.get(def_var).and_then(|v| v.first()) {
        Some((b, i)) => (*b, *i),
        // 没有指令级消费者。这里必须**分两种**，不能一律放行：
        //   * 真的无人读 ⇒ 丢掉定义是安全的（也确实是原来的收益来源）；
        //   * 只被 phi 读 ⇒ **不能丢**（见 `read_by_phi`：重建把 phi 的 dest 别名到
        //     第一个 incoming，那条定义就是槽的初始化）。
        None => {
            return if phi_reads.contains_key(def_var) {
                None
            } else {
                Some(info)
            }
        },
    };
    if u_bb.as_str() != def_bb || u_pos <= def_idx {
        return None;
    }
    let bb = func.blocks.get(def_bb)?;
    for (other_idx, other) in bb
        .insts
        .iter()
        .enumerate()
        .take(u_pos)
        .skip(info.min_idx + 1)
    {
        // 展开链自身会被整体搬到使用点：它们不是夹在定义与使用之间的 clobber。
        // 漏掉这条会把「`_tcall = call; if (_tcall) ...`」判成被 Call 自己 clobber，
        // 导致 `_tcall_*` 全部落成真实局部（严格 VdbeExec 帧膨胀的主因之一）。
        if info.moved.contains(&other_idx) {
            continue;
        }
        if (info.reads_mem || info.has_side_effect) && inst_clobbers_memory(&other.kind) {
            return None;
        }
        // 反方向：带副作用的定义（Call/Store）被推迟到一条**普通内存读**之后，那次读
        // 就会看到副作用写之前的值。`Load` 不是写，`inst_clobbers_memory` 不认它，
        // 于是下面这条曾被漏掉：`x[0] |= foo()` 的 SSA 序列是
        // `call foo; load x[0]; or; store`，重建把 call 内联进 `or` 的右操作数后，
        // 代码生成先算左操作数（读 x[0]）再调 foo，读到 foo 写之前的 2，
        // 最终 x[0]=3 而不是 131（execute/pr58943.c）。
        if info.has_side_effect && inst_reads_memory(&other.kind) {
            return None;
        }
        let mut clobbered = false;
        for_each_written_base(&other.kind, other.dest.as_ref(), addr_base, |b| {
            if info.read_bases.contains(b) {
                clobbered = true;
            }
        });
        if clobbered {
            return None;
        }
    }
    Some(info)
}

/// 「合成临时值」的判据: **先排除用户可见存储**, 再认已知的合成命名方案。
///
/// 两个方向都不能只用名字前缀:
///   * `_s` / `__d` / `_tbin` 是 C 合法的用户标识符。把它们当合成值会在重建时
///     内联掉它们的赋值、丢掉循环推进 —— 实测 `int _s=0; for(i<n) _s+=i;` 从 -O2
///     起算错。它们在 `original_locals ∪ params` 里, 所以上面那一律优先。
///   * 反向也不行: 本仓 pass 生成的临时名不必以 `_` 开头 (`dcc_t<序号>_xxx`)。
///   * 还有一类既不在 `original_locals` 也不属于合成命名方案的名字 —— C++ 后端的
///     短路求值结果变量 `dcc_land1` / `dcc_lor2` 就是这样的**具名局部** (它们不靠
///     `Decl::Var` 节点存在, 而靠重建按定义序合成声明), 把它们当合成值会让
///     `a ? b : c` 的结果丢失 (实测 cpp 夹具 `ternary=` 第二项变成 0.0000)。
///
/// 所以「是不是合成值」只能问「它匹配哪一套已登记的合成命名方案」, 并且用户可见
/// 声明集永远优先。`SsaVar::name()` 的分符改成 `.` 后, 版本名不会再与合成 base 撞名
/// (旧写法下 `int _tbin` 的第 2 版 = `_tbin_2` = `fresh("bin")` 的 base)。
pub(super) fn is_synthetic_temp_base(func: &Function, base: &str) -> bool {
    if func.original_locals.contains(base) {
        return false;
    }
    if func.params.iter().any(|p| p.base == base) {
        return false;
    }
    base.starts_with('_') || is_lower_ir_temp_base(base)
}

/// 本窗口的分级开关（`DCC_ADDR_FOLD`，默认开）：与 `DCC_BLOCKOPT` 同一条纪律 ——
/// 折叠类改动一旦削错，症状是「别处读到垃圾」，必须能用一个环境变量把它整体关掉
/// 复现，否则无法与同阶段的其他改动二分。
fn addr_fold_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_ADDR_FOLD")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    })
}

/// `MemberAddr` 的结果只被**紧邻**的成员读消费时的折叠窗口。
///
/// 与 [`addr_temp_folds_at_sole_memop`] 同一条判据，只把生产者放宽到 `MemberAddr`、
/// 消费方限定为 `MemberLoad`：成员读的发射顺序是**先读基址**
/// （`gen_expr_member_rvalue` 第一步就是 `gen_expr(expr, dst)`），
/// 所以内联后重建出的 `(&(base).f)->g` 与「先落槽再读槽」逐位等价。
///
/// 排除 **数组成员**（`MemberAddr.ty` 是 `Array`）：`dp->a->z` 里的 `dp->a` 要先做
/// 数组退化，内联会把退化点搬走 —— 实测 `arrow_on_array_member` 的 `arrow2`
/// 算成 `z=600000011`（应为 `700000013`）。成员写（`MemberStore`）也不收：
/// 它不保证先读地址，实测把这条放宽会段错误。
fn member_addr_folds_at_sole_memberop(
    func: &Function,
    def_var: &SsaVar,
    def_bb: &str,
    def_idx: usize,
    kind: &InstKind,
    use_sites: &SsaMap<Vec<(Sym, usize)>>,
    phi_reads: &SsaMap<()>,
) -> bool {
    let InstKind::MemberAddr { obj, ty, .. } = kind else {
        return false;
    };
    if matches!(ty, Type::Array(..)) {
        return false;
    }
    if let Operand::Var(v) = obj {
        if is_synthetic_temp_base(func, &v.base) {
            return false;
        }
    }
    if phi_reads.contains_key(def_var) {
        return false;
    }
    let Some((u_bb, u_pos)) = use_sites.get(def_var).and_then(|v| v.first()) else {
        return false;
    };
    let (u_bb, u_pos) = (*u_bb, *u_pos);
    if u_bb.as_str() != def_bb || u_pos != def_idx + 1 {
        return false;
    }
    let Some(next) = func.blocks.get(def_bb).and_then(|b| b.insts.get(u_pos)) else {
        return false;
    };
    match &next.kind {
        InstKind::MemberLoad {
            obj, is_volatile, ..
        } => !*is_volatile && operand_is_var(obj, def_var),
        _ => false,
    }
}

/// 地址临时值就地内联的**唯一豁免窗口**（真正的折叠动作在
/// `expr_rebuild::fold_direct_named_access`，这里只决定「敢不敢把 `AddrOf` 交出去」）。
///
/// `is_addr_producer` 的禁令对它成立的那些父级（按指针**值**做算术、再套一层取址、当
/// 下标基址）一概不变；这里只放开一种父子形态：`*(&sym) = v` / `x = *(&sym)` —— 地址
/// 就是对象自己的位置，中间没有任何指针值参与运算，摘掉这层 deref 后语义逐位相同。
///
/// 每个条件都必要：
///   * 生产者必须是最纯的 `AddrOf{base}`：`MemberAddr`/`IndexAddr` 带字段偏移与下标
///     步长，折叠后要重算落点，不属本窗口；
///   * `base` 不得是合成临时名 —— 它可能已被别的内联决策消掉声明，折进去会引用一个
///     从未声明的名字（后端按隐式 int 处理，指针/double 直接截断，见下方 kept_temp_bases
///     那段注释的同一条案底）；
///   * 不得被 phi 读（见 `read_by_phi`：那时它是槽的初始化，不是「无人读」）；
///   * 有使用点时必须是**紧邻的下一条**指令、且位置是那条 `Store`/`Load` 的地址操作数：
///     中间隔着任何指令，重建出的 AST 就把「取地址」与「访问」拆成两次，时机不再等价；
///   * 那条访存不得是 volatile（volatile 局部走的正是「`*(&v)` 保住访问次数」那条通路）。
fn addr_temp_folds_at_sole_memop(
    func: &Function,
    def_var: &SsaVar,
    def_bb: &str,
    def_idx: usize,
    kind: &InstKind,
    use_sites: &SsaMap<Vec<(Sym, usize)>>,
    phi_reads: &SsaMap<()>,
) -> bool {
    if !addr_fold_enabled() {
        return false;
    }
    let InstKind::AddrOf { base } = kind else {
        return false;
    };
    if is_synthetic_temp_base(func, base) || phi_reads.contains_key(def_var) {
        return false;
    }
    let (u_bb, u_pos) = match use_sites.get(def_var).and_then(|v| v.first()) {
        Some((b, i)) => (*b, *i),
        // 一次都没人读：`AddrOf` 不碰内存、无副作用（`inst_unremovable` 也不认它），
        // 放开等于扔掉那条 `lea` 和它的落槽写。
        None => return true,
    };
    if u_bb.as_str() != def_bb || u_pos != def_idx + 1 {
        return false;
    }
    let Some(bb) = func.blocks.get(def_bb) else {
        return false;
    };
    // `u_pos == insts.len()`（用在 terminator 上）在这里自然取不到，一并拒掉。
    let Some(next) = bb.insts.get(u_pos) else {
        return false;
    };
    match &next.kind {
        InstKind::Store { e, is_volatile, .. } | InstKind::Load { e, is_volatile, .. } => {
            !*is_volatile && operand_is_var(e, def_var)
        },
        _ => false,
    }
}

fn operand_is_var(o: &Operand, v: &SsaVar) -> bool {
    matches!(o, Operand::Var(x) if same_ssa(x, v))
}

/// 地址临时值只被「直接访存」消费时允许内联（可多使用，但要求同块且基名不被改写）。
///
/// 旧口径把 `AddrOf`/`MemberAddr`/`IndexAddr` 一律钉成栈槽，于是 SSA 重建出的
/// `_tsubaddr_*`/`_tnaddr_*` 变成真实局部（`sqlite3VdbeExec` 里约 600+ 个），
/// 帧从 0.9 KB 涨到 11.7 KB，静态多出 3 295 条指令、动态 Ir +6.3%。
/// 这里只在**所有使用点都是直接访存**（`Load`/`Store` 的地址、`IndexLoad`/`IndexStore`
/// 的数组基址）时内联：这些位置重建端会折成 `p->f` / `p->arr[i]` 直接形态，不经
/// 指针值算术/再取址，避开 `is_addr_producer` 注释里那类步长漂移。
fn addr_temp_folds_at_mem_uses(
    func: &Function,
    def_var: &SsaVar,
    def_bb: &str,
    def_idx: usize,
    inst: &Inst,
    def_pos: &SsaMap<(Sym, usize)>,
    addr_base: &SsaMap<String>,
    subst: &SsaMap<Option<Expr>>,
    expanded: &SsaMap<ExpandedTemp>,
    use_sites: &SsaMap<Vec<(Sym, usize)>>,
    phi_reads: &SsaMap<()>,
) -> Option<ExpandedTemp> {
    if !is_addr_producer(&inst.kind) || phi_reads.contains_key(def_var) {
        return None;
    }
    if let InstKind::AddrOf { base } = &inst.kind {
        if is_synthetic_temp_base(func, base) {
            return None;
        }
    }
    let mut read_bases = HashSet::new();
    let mut reads_mem = false;
    let mut min_idx = def_idx;
    let mut moved = vec![def_idx];
    let mut expr_nodes = 1usize;
    let mut failed = false;
    for_each_operand_var(&inst.kind, |uvar| {
        if failed {
            return;
        }
        if matches!(subst.get(uvar), Some(Some(_))) {
            let Some(&(blk, idx)) = def_pos.get(uvar) else {
                failed = true;
                return;
            };
            if blk.as_str() != def_bb {
                failed = true;
                return;
            }
            let Some(inner) = expanded.get(uvar) else {
                failed = true;
                return;
            };
            // 内存读可以随地址表达式一起搬到使用点，但只能在「窗口内没有任何写内存/
            // 调用」时成立（具体由下面的 clobber 检查把关）；携带副作用/不可丢弃的
            // 展开链仍拒绝，避免把调用或 volatile 访问复制到多个地址使用点。
            if inner.has_side_effect || inner.unremovable {
                failed = true;
                return;
            }
            reads_mem |= inner.reads_mem;
            read_bases.extend(inner.read_bases.iter().cloned());
            min_idx = min_idx.min(inner.min_idx).min(idx);
            moved.extend(inner.moved.iter().copied());
            moved.push(idx);
            expr_nodes = expr_nodes.saturating_add(inner.expr_nodes);
        } else {
            read_bases.insert(uvar.base.clone());
        }
    });
    if failed {
        return None;
    }
    let sites = use_sites.get(def_var)?;
    if sites.is_empty() {
        return None;
    }
    // 含内存读的地址表达式只放行单使用点：多使用点会把那次 load 复制到每个使用点，
    // 两个使用点之间若夹着写入，读到的值就不再等价于原定义点的一次 load。
    if reads_mem && sites.len() > 1 {
        return None;
    }
    let producer_is_array = match &inst.kind {
        InstKind::MemberAddr { ty, .. } => matches!(ty, Type::Array(_, _)),
        _ => matches!(
            inst.dest.as_ref().map(|d| &d.ty),
            Some(Type::Ptr(inner)) if matches!(inner.base, Type::Array(_, _))
        ),
    };
    let bb = func.blocks.get(def_bb)?;
    let mut max_pos = def_idx;
    for (ub, u_pos) in sites {
        if ub.as_str() != def_bb || *u_pos <= def_idx || *u_pos > bb.insts.len() {
            return None;
        }
        if *u_pos == bb.insts.len() {
            if matches!(
                &bb.term,
                Terminator::Ret { val: Some(o) } if operand_is_var(o, def_var)
            ) {
                max_pos = max_pos.max(*u_pos);
                continue;
            }
            return None;
        }
        let use_kind = &bb.insts[*u_pos].kind;
        let ok = match use_kind {
            InstKind::Load { e, .. } => operand_is_var(e, def_var),
            InstKind::Store { e, src, .. } => {
                operand_is_var(e, def_var) && !operand_is_var(src, def_var)
            },
            // 非箭头 `s.f` 的 obj 是结构体**值**而不是指针；把地址临时值塞进去会
            // 造出 `(&s)->f`/`(&s).f` 错形（C++ 夹具实测字段读出垃圾）。只收箭头。
            // 数组字段的 MemberAddr 也不能塞进箭头的 obj：它重建出来是
            // `&arr`（`Ptr(Array)`），`(&gd.a)->z` 会把字段类型退化成 int，64 位
            // 指针写回被截成低 32 位（arrow_on_array_member 夹具实测）。
            InstKind::MemberLoad { obj, is_arrow, .. }
            | InstKind::MemberAddr { obj, is_arrow, .. } => {
                *is_arrow && !producer_is_array && operand_is_var(obj, def_var)
            },
            InstKind::MemberStore { obj, src, .. } => {
                !operand_is_var(obj, def_var) && operand_is_var(src, def_var)
            },
            InstKind::Cast { e, .. } => operand_is_var(e, def_var),
            InstKind::Call { callee, args, .. } | InstKind::Invoke { callee, args, .. } => {
                !operand_is_var(callee, def_var) && args.iter().any(|a| operand_is_var(a, def_var))
            },
            InstKind::IndexLoad { arr, idx, .. } => {
                producer_is_array && operand_is_var(arr, def_var) && !operand_is_var(idx, def_var)
            },
            InstKind::IndexAddr { arr, idx, .. } => {
                producer_is_array && operand_is_var(arr, def_var) && !operand_is_var(idx, def_var)
            },
            InstKind::IndexStore { arr, idx, src, .. } => {
                (producer_is_array
                    && operand_is_var(arr, def_var)
                    && !operand_is_var(idx, def_var)
                    && !operand_is_var(src, def_var))
                    || operand_is_var(src, def_var)
            },
            _ => false,
        };
        if !ok {
            return None;
        }
        max_pos = max_pos.max(*u_pos);
    }
    for (other_idx, other) in bb.insts.iter().enumerate().take(max_pos).skip(min_idx + 1) {
        if moved.contains(&other_idx) {
            continue;
        }
        if reads_mem && inst_clobbers_memory(&other.kind) {
            return None;
        }
        let mut clobbered = false;
        for_each_written_base(&other.kind, other.dest.as_ref(), addr_base, |b| {
            if read_bases.contains(b) {
                clobbered = true;
            }
        });
        if clobbered {
            return None;
        }
    }
    Some(ExpandedTemp {
        read_bases,
        reads_mem,
        has_side_effect: false,
        unremovable: false,
        min_idx,
        moved,
        expr_nodes,
    })
}

/// 该地址临时值是否会**流进**某条内联汇编的**内存类输入**操作数。
///
/// 为什么这是 `is_addr_producer` 禁令的安全豁免: 内存操作数的发射侧
/// (`asm_memory_operand_str`) 需要的就是一个左值地址, 绝不会把它按指针**值**参与
/// 算术或再取址 —— 与 `addr_temp_folds_at_sole_memop` 的「紧邻访存」同一条逻辑,
/// 只是父级换成了 InlineAsm。
///
/// 不放开时地址会落进一个栈槽: 内核 `call *%[opptr]`（`"m"(pv_ops.op)`）被编成
/// `lea pv_ops+off(%rip),%rax; mov %rax,-N(%r13); mov -N(%r13),%rbx; call *(%rbx)`
/// (`40 ff 13`), 而 x86 alternatives 的 `alt_replace_call()` 只认 `ff 15 disp32`
/// (instrlen==6), boot 在 `arch/x86/kernel/alternative.c:558` 直接 BUG()。
fn asm_mem_operand_addr(func: &Function, v: &SsaVar) -> bool {
    addr_feeds_asm_mem(func, v, 0)
}

/// `asm_mem_operand_addr` 的递归体。
///
/// 链式形态是实测出来的：`"m"(pv_ops.cpu.a)` 在 SSA 里是两层地址临时值 ——
/// `_t1 = &pv_ops.cpu`（`MemberAddr{obj: pv_ops}`）被 `_t2 = &_t1->a`
/// （`MemberAddr{obj: _t1}`）使用，只有 `_t2` 直接出现在 asm 操作数里。
/// 只沿 `MemberAddr{obj}` 链内联：obj 是子对象基址，重建后是 `&(base).f`，
/// 不带任何步长算术。**`IndexAddr.arr` 绝不能沿** —— 那条路径会把地址临时值
/// 内联成嵌套取址，历史上实拍过段错误（见 `is_addr_producer` 的注释）。
fn addr_feeds_asm_mem(func: &Function, def_var: &SsaVar, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            match &inst.kind {
                InstKind::InlineAsm {
                    inputs,
                    input_names,
                    input_constraints,
                    ..
                } => {
                    for (idx, o) in inputs.iter().take(input_names.len()).enumerate() {
                        if !operand_is_var(o, def_var) {
                            continue;
                        }
                        let raw = input_constraints
                            .get(idx)
                            .map(String::as_str)
                            .unwrap_or("r");
                        if crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                            raw,
                            raw.contains('+'),
                        ) {
                            return true;
                        }
                    }
                },
                InstKind::MemberAddr { obj, .. } if operand_is_var(obj, def_var) => {
                    if let Some(d) = inst.dest.as_ref() {
                        if addr_feeds_asm_mem(func, d, depth + 1) {
                            return true;
                        }
                    }
                },
                _ => {},
            }
        }
    }
    false
}

/// SSA→AST 重建的内联计划。
pub(super) struct InlinePlan {
    /// SSA 名 -> 内联表达式 (`Some(None)` = 不可内联, 保留为独立赋值语句)
    pub(super) subst: SsaMap<Option<Expr>>,
    /// 未内联因而必须以独立赋值发射、并且需要**局部声明**的 `_` 前缀临时基名
    pub(super) kept_temp_bases: OrderedNameSet,
    /// 零使用但有副作用、结果被丢弃的合成临时值：重建只发 `Stmt::Expr(rhs)`，
    /// **不**声明局部、不写回帧槽（如 `_tcall = f();` 的返回值没人用）。
    pub(super) discard_result: SsaMap<()>,
    /// Metadata precomputed in the same scan for `lazy_operand_landed`, so the
    /// guard check never re-walks the whole function.
    lazy_def_ops: SsaMap<Vec<SsaVar>>,
    lazy_def_pure: SsaMap<bool>,
    lazy_guarded: Vec<SsaVar>,
}

/// 该指令的**结果**重建后是否是一个 `Expr::AddrOf{ .. }`（即一个左值地址，而非载入值）。
/// 只有这三类会：`AddrOf`（具名对象基址）、`MemberAddr`（`&obj.field`）、`IndexAddr`
/// （`&arr[idx]`）。它们的值是「地址」，一旦被就地内联进父表达式，父级若按指针**值**再
/// 参与算术（减法求元素差、作为另一条取址/下标的基址），重建 AST 会把这层
/// `AddrOf{ Index }` 连同步长语义一起搬过去 —— 实测把单用例地址临时值内联进指针减法会
/// 把结果算成 0 / 负数 / 巨大垃圾，内联进 `IndexAddr.arr` 更会退化成段错误的嵌套取址。
/// 故地址类临时值一律**不内联**，保留成真实变量（值不变，代价只是多一个栈槽）。
fn is_addr_producer(kind: &InstKind) -> bool {
    matches!(
        kind,
        InstKind::AddrOf { .. } | InstKind::MemberAddr { .. } | InstKind::IndexAddr { .. }
    )
}

/// 把 SSA→AST 重建「单次使用临时值就地内联」的决策算一遍, 产出 `subst` 表。
///
/// 必须独立成函数并在**生成局部声明之前**调用: 被拒绝内联的临时值会退化成一条
/// 对 `_xxx` 变量的赋值语句, 于是那个名字必须进局部声明表 (否则后端按隐式 int
/// 处理, 指针/double 临时值直接被截断) —— 声明序因此依赖内联决策。
pub(super) fn plan_inlined_temps(func: &Function) -> InlinePlan {
    // 一次扫描出每个 SSA 名的**全部**使用点（按 block_order / 块内顺序）。
    // 旧实现每个定义都重扫整函数（use_count + find_use_site + read_by_phi 都是
    // O(定义数×指令数)）；`sqlite3VdbeExec` 5.7k 定义 × 6.7k 指令把重建拖到 ~5 s。
    // 这里一次建表，后续 O(1) 查询，决策结果与原逐次扫描逐位一致。
    let est = func.blocks.len().saturating_add(8);
    let mut use_sites: SsaMap<Vec<(Sym, usize)>> = SsaMap::with_capacity(est);
    let mut lazy_def_ops: SsaMap<Vec<SsaVar>> = SsaMap::new();
    let mut lazy_def_pure: SsaMap<bool> = SsaMap::new();
    let mut lazy_guarded: Vec<SsaVar> = Vec::new();
    let mut phi_reads: SsaMap<()> = SsaMap::new();
    let mut def_pos: SsaMap<(Sym, usize)> = SsaMap::with_capacity(est);
    let mut addr_base: SsaMap<String> = SsaMap::new();
    for bb_name in &func.block_order {
        let Some(bb) = func.blocks.get(bb_name) else {
            continue;
        };
        let bb_sym = Sym::from(bb_name.as_str());
        for phi in &bb.phis {
            for (v, _) in &phi.incoming {
                phi_reads.insert(v, ());
            }
        }
        for (idx, inst) in bb.insts.iter().enumerate() {
            if let Some(d) = &inst.dest {
                if !def_pos.contains_key(d) {
                    def_pos.insert(d, (bb_sym, idx));
                }
                if let InstKind::AddrOf { base } = &inst.kind {
                    if !addr_base.contains_key(d) {
                        addr_base.insert(d, base.clone());
                    }
                }
            }
            let mut ops_vec: Option<Vec<SsaVar>> = inst.dest.as_ref().map(|_| Vec::new());
            for_each_operand_var(&inst.kind, |v| {
                use_sites
                    .get_mut_or_insert_with(v, Vec::new)
                    .push((bb_sym, idx));
                if let Some(ops) = ops_vec.as_mut() {
                    ops.push(v.clone());
                }
            });
            if let Some(d) = &inst.dest {
                if let Some(ops) = ops_vec {
                    if !lazy_def_ops.contains_key(d) {
                        lazy_def_ops.insert(d, ops);
                    }
                }
                let pure = is_synthetic_temp_base(func, &d.base)
                    && match &inst.kind {
                        InstKind::Bin { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
                        InstKind::Un { .. }
                        | InstKind::Cast { .. }
                        | InstKind::Select { .. }
                        | InstKind::AddrOf { .. } => true,
                        _ => false,
                    };
                lazy_def_pure.insert(d, pure);
            }
            if let InstKind::Bin { op, r, .. } = &inst.kind {
                if matches!(op, BinOp::AndAnd | BinOp::OrOr) {
                    if let Operand::Var(v) = r {
                        lazy_guarded.push(v.clone());
                    }
                }
            }
        }
        let mut push_term = |o: &Operand| {
            if let Operand::Var(v) = o {
                use_sites
                    .get_mut_or_insert_with(v, Vec::new)
                    .push((bb_sym, bb.insts.len()));
            }
        };
        match &bb.term {
            Terminator::Ret { val: Some(o) } => push_term(o),
            Terminator::Branch { cond, .. } => push_term(cond),
            Terminator::SwitchTable { idx, .. } => push_term(idx),
            Terminator::Dispatch { target, .. } => push_term(target),
            _ => {},
        }
    }

    let mut subst: SsaMap<Option<Expr>> = SsaMap::with_capacity(est);
    let mut kept_temp_bases = OrderedNameSet::new();
    let mut discard_result: SsaMap<()> = SsaMap::new();
    let mut expanded: SsaMap<ExpandedTemp> = SsaMap::new();

    // 对每个 SSA 定义: 如果是临时变量且只被使用一次, 标记为内联
    for bb_name in &func.block_order {
        let Some(bb) = func.blocks.get(bb_name) else {
            continue;
        };
        for (idx, inst) in bb.insts.iter().enumerate() {
            let Some(d) = &inst.dest else { continue };
            // 「合成临时值」的判定必须覆盖生产端的**全部**命名方案 (`_xxx` 与
            // `dcc_t<序号>_xxx` 都在内): 漏掉一类不是「少内联一次」, 而是**静默错值** ——
            // `rebuild_cycle` 在能提出循环条件时会整体丢弃节点头块的普通指令 (那里只有
            // `cond_expr.is_none()` 才 emit), 前提是条件操作数已被本表 (subst) 内联成
            // 表达式; 判定失效后 `while (i < 3)` 的这次比较连同写入一起消失, 只剩
            // `Stmt::While{cond: Ident "dcc_t1__tmp"}` 读一个从未赋值的局部 (0),
            // 循环体一次都不执行。但判定也不能把**用户变量**当临时值 (前缀启发式的错),
            // 所以用 `is_synthetic_temp_base`: 它只信「局部声明集 + 参数」。
            let is_temp = is_synthetic_temp_base(func, &d.base);
            // 短路/三元结果局部（`__dcc_sc*`）必须保留成真实赋值：它是两条控制流
            // 臂共同写、汇合点按基名读的槽。内联掉其中一条臂的赋值会让另一条路径
            // 读到未定义值；GVN 也已按 `__dcc_` 前缀跳过它。
            let is_sc_result = d.base.starts_with("__dcc_sc");
            let use_count = use_sites.get(d).map_or(0, |v| v.len());
            // 有副作用的临时结果 (如返回值被丢弃的 Call) 在
            // use_count==0 时不允许内联: 表达式存入 subst 后没有任何
            // 使用点消费, 重建时会被跳过, 副作用随之丢失. volatile 访问
            // (含未被读的 volatile 局部) 同理 —— 那次访问本身就是结果.
            let side_effect_unused = use_count == 0 && inst_unremovable(&inst.kind);
            // C++ 零成本 EH: 受保护调用与落地垫序言**永不内联**。
            // 内联等于把定义点丢掉、在使用处重算: 前者会让 LSDA 里登记
            // 地址区间指向一条不存在的调用指令 (异常找不到帧), 后者会
            // 让落地垫序言不再是一条独立语句 (rax/rdx 被覆盖)。
            let is_eh_pinned =
                matches!(inst.kind, InstKind::Invoke { .. } | InstKind::EhLandingPad { .. });
            // 地址类临时值一律不内联：`AddrOf`/`MemberAddr`/`IndexAddr` 的结果重建后是
            // `Expr::AddrOf{ .. }`，把它就地塞进任一父表达式都会让地址语义漂移（父级按
            // 指针值重算步长 / 再包一层取址）。保留成真实临时变量后，消费方走 codegen 的
            // 「载入指针值再按其类型偏移」分支，语义无歧义。代价只是多一个栈槽，不改变值。
            // 唯一豁免见 `addr_temp_folds_at_sole_memop`：紧邻的
            // `*(&sym)=v` / `x=*(&sym)` 还原成对 `sym` 的直接访问，地址临时值连同它的
            // 栈槽与那条落槽写一起消失；内联汇编的内存操作数是第二个豁免
            // （`asm_mem_operand_addr`）。
            let mut addr_multi_info = if is_addr_producer(&inst.kind) {
                addr_temp_folds_at_mem_uses(
                    func, d, bb_name, idx, inst, &def_pos, &addr_base, &subst, &expanded,
                    &use_sites, &phi_reads,
                )
            } else {
                None
            };
            let addr_multi_ok = addr_multi_info.is_some();
            let addr_operand_pinned = is_addr_producer(&inst.kind)
                && !addr_multi_ok
                && !addr_temp_folds_at_sole_memop(
                    func, d, bb_name, idx, &inst.kind, &use_sites, &phi_reads,
                )
                && !member_addr_folds_at_sole_memberop(
                    func, d, bb_name, idx, &inst.kind, &use_sites, &phi_reads,
                )
                && !asm_mem_operand_addr(func, d);
            let mut chain: Option<ExpandedTemp> = None;
            let mut inlineable = is_temp
                && !is_sc_result
                && (use_count <= 1 || addr_multi_ok)
                && !side_effect_unused
                && !is_eh_pinned
                && !addr_operand_pinned
                && {
                    if let Some(info) = addr_multi_info.take() {
                        let chain_unremovable = info.unremovable;
                        chain = Some(info);
                        !(use_count == 0 && chain_unremovable)
                    } else {
                        // SSA→AST 重建把 `n_1`/`n_2` 塌缩回同一个变量 `n`, 于是内联
                        // 「在使用点重算表达式」会把对 `n` 的读**搬到中途赋值之后**。
                        // 真 SSA 里无害, 塌缩后就是静默错值: 调度后
                        // `_tbin = 2*n; _tupd = n-1; n = _tupd; s = _tbin + s`
                        // 内联成 `s = (2*n) + s`, 乘的是**已自减**的 `n` —— 实测
                        // `int s=0; while(n>0){int step=2; s+=step*n; n--;}` 的
                        // `a(4)` 在 -O3 返回 6 而不是 12。因此内联必须过窗口判定。
                        match inline_window_safe(
                            func, d, bb_name, idx, inst, &def_pos, &addr_base, &subst, &expanded,
                            &use_sites, &phi_reads,
                        ) {
                            Some(info) => {
                                // `D560` ①: 「无人使用」这一格必须问**整条展开链**，不能只问本条。
                                // `t1 = call g; t2 = t1 + 0;` 里 `t2` 自己只是一条 Bin（可消除），
                                // 可它展开成的表达式带着那条 Call —— 把它内联进 `subst` 之后没有
                                // 任何使用点消费，重建时整条不发射，于是 `g () + 0;` 这一句**一次也
                                // 不跑**（实测 `v` 停在 0 而 g++ 是 2；`v += 1` 后 dcc `1`/g++ `3`）。
                                // 上面那道 `side_effect_unused` 只问得到「本条是不是 Call/Store」，
                                // 问不到链，所以这一格只能落在窗口判据的出口上。
                                let chain_unremovable = info.unremovable;
                                chain = Some(info);
                                !(use_count == 0 && chain_unremovable)
                            },
                            None => false,
                        }
                    }
                };
            let est_nodes = if inlineable {
                inst_nodes_lower_bound(&inst.kind, &subst, &expanded)
            } else {
                0
            };
            if inlineable && est_nodes > MAX_INLINE_EXPR_NODES {
                inlineable = false;
            }
            if inlineable {
                let resolved =
                    inst_to_expr_resolved(&inst.kind, &subst, &inst.span, func, inst.dest.as_ref());
                // （这里曾加过一道「展开表达式的类型必须等于 dest 类型才内联」的守卫；
                // 实测它不是必需的：-O2 丢 `__seg_gs` 的真因在 `ast_gvn::coalesce_block`
                // 类型判据（见那里的说明），修完之后它只会把 C++ 降级里大量合法的
                // 类型转换拷贝阻挡在链式内联之外，实测表现为 `g + 6 - g` 算错。)
                // Use the incremental count accumulated from child `ExpandedTemp`
                // for the common expression shapes; only exotic instruction kinds
                // fall back to walking the constructed tree.
                let nodes = if matches!(
                    inst.kind,
                    InstKind::Bin { .. }
                        | InstKind::Un { .. }
                        | InstKind::Cast { .. }
                        | InstKind::Load { .. }
                        | InstKind::IndexLoad { .. }
                        | InstKind::MemberLoad { .. }
                        | InstKind::MemberAddr { .. }
                        | InstKind::AddrOf { .. }
                        | InstKind::Store { .. }
                        | InstKind::IndexStore { .. }
                        | InstKind::MemberStore { .. }
                        | InstKind::Select { .. }
                        | InstKind::Call { .. }
                        | InstKind::Invoke { .. }
                ) {
                    est_nodes
                } else {
                    expr_nodes(&resolved)
                };
                if nodes > MAX_INLINE_EXPR_NODES {
                    inlineable = false;
                    static DBG_MEM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                    if *DBG_MEM.get_or_init(|| std::env::var_os("DCC_DBG_MEM").is_some()) {
                        eprintln!(
                            "DBGINLINE cap fn={} ssa={}.{} nodes={nodes}",
                            func.name, d.base, d.version
                        );
                    }
                } else {
                    if let Some(info) = chain.as_mut() {
                        info.expr_nodes = nodes;
                    }
                    subst.insert(d, Some(resolved));
                    if let Some(info) = chain {
                        expanded.insert(d, info);
                    }
                }
            }
            if !inlineable {
                subst.insert(d, None);
                // 零使用、但本身有副作用（Call / volatile 访问）的合成临时值：
                // 结果没人用，重建只发表达式语句即可，不需要局部声明与写回帧槽。
                // phi incoming 也算使用（`phi_reads` 不包含在 use_sites 里），必须排除。
                let discard = is_temp
                    && !is_sc_result
                    && !is_eh_pinned
                    && use_count == 0
                    && !phi_reads.contains_key(d)
                    && inst_unremovable(&inst.kind)
                    && matches!(
                        inst.kind,
                        InstKind::Call { .. }
                            | InstKind::Load {
                                is_volatile: true,
                                ..
                            }
                            | InstKind::IndexLoad {
                                is_volatile: true,
                                ..
                            }
                            | InstKind::MemberLoad {
                                is_volatile: true,
                                ..
                            }
                    );
                if discard {
                    discard_result.insert(d, ());
                }
                // 未内联的合成临时值会发射成对 `_xxx`/`dcc_tX_xxx` 的赋值: 必须有
                // 声明, 否则后端按隐式 int 处理。用户自己的 `_s` 不在这里 (它已在
                // `original_locals` 里被声明), 用 is_temp 区分。
                if is_temp && !is_pass_hint_inst(&inst.kind) && !discard {
                    kept_temp_bases.insert(d.base.clone());
                }
            }
        }
    }

    InlinePlan {
        subst,
        kept_temp_bases,
        discard_result,
        lazy_def_ops,
        lazy_def_pure,
        lazy_guarded,
    }
}

/// `&&` / `||` 的**右**操作数只在左操作数为真 (假) 时才该求值。SSA 通道不为短路求值造块:
/// 整个条件是一棵交给重建的表达式树, 于是树里每一个值都必须**内联**进那棵树 —— 否则它就
/// 退化成块里的一条独立赋值语句 (`plan_inlined_temps` 给的 `subst[name] == Some(None)`),
/// 而独立语句按块序发射, 发在带守卫的那条分支**之前**, 那次被守卫保护的求值就提前发生了:
/// 轻则读到未初始化/过期的值而走进错误分支, 重则直接打空段错误。
///
/// 实测 (`tests/fixtures/opt/lazy_guard_and.c::land_addr`, -O2/-O3 SIGSEGV, 而 -O0/-O1
/// 与 gcc 四档都对): `if( pl && pl->nExpr > db->aLimit[5] && !nested )` 里 `db->aLimit`
/// 基址先落进 `-0x58(%r13)`、比较结果落进 `-0x60(%r13)`, 而 `test %rax,%rax / je`
/// (pl 的非空判断) 直到它们**之后**才发, `pl==0` 时 `movslq (%rax)` 打空。同一条式子改成
/// `> 5`、改成 `aLimit[5] < ...`(操作数互换)、改成嵌套 if 都不犯 —— 犯不犯取决于内联窗口
/// 里是否恰好卡进一条 `MemberAddr` 的定义 (`is_addr_producer` 的政策让那种临时值永不内联),
/// 那是排布巧合, 不是语义, 所以不能靠调窗口判据的松紧来解决。
///
/// 判据沿「被守卫的名字 → 其定义的操作数」传递: 定义已内联的继续往下查 (它此刻在同一棵
/// 被守卫的树里), 定义被落地的就是本判据要拦的。名字不在 `subst` 里 (参数 / 具名局部 /
/// phi 别名) 视为安全: 它们读的是真实槽, 块序保证写在前、读在后。
///
/// 三元 `?:` 不走这条路 —— 降级阶段就把含 `Expr::Cond` 的表达式判为不支持而整函数退出
/// SSA (实测 `p ? p->x : 0` 的函数不进 SSA), 所以这里只认 `&&` / `||`。
///
/// 判据**保守**: 落地一次就整体退出, 不去判「提前的那次求值其实没有副作用」。少退出的
/// 代价是丢优化 (与 SSA 关闭同一产物), 多退出的代价是错值 —— 两边不对称。
pub(super) fn lazy_operand_landed(func: &Function, plan: &InlinePlan) -> bool {
    let subst = &plan.subst;
    let def_ops = &plan.lazy_def_ops;
    let def_pure = &plan.lazy_def_pure;
    let mut guarded = plan.lazy_guarded.clone();
    let mut seen: SsaMap<()> = SsaMap::new();
    while let Some(v) = guarded.pop() {
        if seen.contains_key(&v) {
            continue;
        }
        seen.insert(&v, ());
        match subst.get(&v) {
            // 不是指令定义出来的名字: 读真实槽, 块序已保证先后。
            None => {},
            // 已内联 ⇒ 值仍在被守卫的树里, 继续查这棵树自己的操作数。
            Some(Some(_)) => {
                if let Some(ops) = def_ops.get(&v) {
                    guarded.extend(ops.iter().cloned());
                }
            },
            // 被落成守卫之外的一条独立语句 ⇒ 求值时机已经变了。
            //
            // `subst[name] == None` 有四种来源，`DCC_LAZY_PROBE` 把它们打印出来：
            // 合成的 `_t*`/`dcc_t*` 临时值、内联器与语句表达式造的 `__inlN$*` 副本、
            // 用户具名局部、以及内联窗口拒绝的临时值。2026-12-11 的实测（见
            // `docs/design/cross-block-regalloc-plan.md` §15.3）表明：把具名局部放行会让
            // sqlite 的 46 个函数重新进入 SSA 往返，而它们**全部**变大（合计 +2 610
            // 条，+0.64%），所以这里保持一律拦截 —— 它同时是正确性闸门和性能保护。
            Some(None) => {
                // 纯合成临时值落地成独立语句也不会改变可观察行为（无内存读/写、
                // 无除法/余数、无调用）：只有仍要沿它的操作数继续看有没有不纯依赖。
                if func.cond_retry && def_pure.get(&v).copied().unwrap_or(false) {
                    if let Some(ops) = def_ops.get(&v) {
                        guarded.extend(ops.iter().cloned());
                    }
                    continue;
                }
                // 严格短路径重试（`if_cond_cfg`）里能留下来的 `&&`/`||` 右操作数
                // 已由 `expr_is_pure_for_cfg` 保证无赋值/调用/内存访问；若它只是读一个
                // 在守卫之前已定义的具名局部（如 `a && b` 的 `b`），落地语句是那个
                // 局部原本的赋值，提前读它与原求值顺序等价。普通通道仍保持一贯拦截，
                // 避免让那批 46 个 SQLite 函数重新进 SSA 后变大。
                if func.cond_retry {
                    let base = v.base.as_str();
                    if func.original_locals.contains(base)
                        || func.params.iter().any(|p| p.base == base)
                    {
                        continue;
                    }
                }
                static LAZY_PROBE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if *LAZY_PROBE.get_or_init(|| std::env::var_os("DCC_LAZY_PROBE").is_some()) {
                    probe_landed(func, &v);
                }
                return true;
            },
        }
    }
    false
}

/// 内联器 / 语句表达式的临时名（`__inl<N>$p`、`__inl<N>_$p`、`__inl<N>$rv`、
/// `__inlexp<N>$rv` 等）。
///
/// 它们**会**被加进 `original_locals`（内联器与 StmtExpr 降级都声明了对应的
/// `Decl::Var`），所以 `is_synthetic_temp_base` 看不到它们；但它们在语义上是
/// 「插在调用/表达式原位置的一条赋值」。只用于 `DCC_LAZY_PROBE` 的读数口径
/// （`syn=` 一栏），不参与任何决定。`__` 开头是 C 保留给实现的命名空间。
fn is_inliner_temp_base(base: &str) -> bool {
    base.starts_with("__inl")
}

/// 诊断窗口（`DCC_LAZY_PROBE=1`，零产物影响）：报告**哪一个**右操作数落地了，
/// 以及它在 IR 里的定义形态。bail 后的整函数退出只能看到函数名，看不出该修内联
/// 政策还是该修重建，所以这里补上「落地名字 → 基名/是否合成临时值/定义指令/使用数」。
fn probe_landed(func: &Function, needle: &SsaVar) {
    let name = needle.name();
    fn tag(k: &InstKind) -> &'static str {
        match k {
            InstKind::Bin { .. } => "bin",
            InstKind::Un { .. } => "un",
            InstKind::Cast { .. } => "cast",
            InstKind::AddrOf { .. } => "addrof",
            InstKind::Load { .. } => "load",
            InstKind::Store { .. } => "store",
            InstKind::IndexLoad { .. } => "indexload",
            InstKind::IndexStore { .. } => "indexstore",
            InstKind::Call { .. } => "call",
            InstKind::MemberAddr { .. } => "memberaddr",
            _ => "other",
        }
    }
    let mut def: Option<(&'static str, String)> = None;
    let mut uses = 0usize;
    for bb_name in &func.block_order {
        let Some(bb) = func.blocks.get(bb_name) else {
            continue;
        };
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if same_ssa(d, needle) {
                    def = Some((tag(&inst.kind), d.base.clone()));
                }
            }
            uses += op_count_in_kind(&inst.kind, &name);
        }
    }
    let base = def.as_ref().map(|(_, b)| b.clone()).unwrap_or_default();
    let (kind, _) = def.unwrap_or(("?", String::new()));
    eprintln!(
        "dcc: lazy-land fn={} name={} base={} syn={} def={} uses={}",
        func.name,
        name,
        base,
        is_synthetic_temp_base(func, &base) || is_inliner_temp_base(&base),
        kind,
        uses,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Type;
    use crate::diagnostics::Span;
    use crate::ssa::{BasicBlock, Phi, SsaVar};

    fn v(base: &str, version: u32) -> SsaVar {
        SsaVar {
            base: base.to_string(),
            version,
            ty: Type::Int,
            span: Span::point("", 0, 0),
        }
    }
    fn blk(name: &str, phis: Vec<Phi>) -> BasicBlock {
        BasicBlock {
            name: name.to_string(),
            phis,
            insts: Vec::new(),
            term: Terminator::Ret { val: None },
            preds: Vec::new(),
            succs: Vec::new(),
        }
    }
    fn func(phis: Vec<Phi>) -> Function {
        let mut f = Function::new("f".to_string(), Type::Int, Span::point("", 0, 0));
        f.blocks.insert("head".to_string(), blk("head", phis));
        f.block_order = vec!["head".to_string()];
        f
    }

    /// phi 的入边**是**一次读。`find_use_site`/`use_count` 看不到它，而 `rebuild_cycle`
    /// 把头块 phi 的 dest 别名到第一个 incoming，所以那条定义就是槽的初始化。
    /// 把「只被 phi 读」当成「无人读」⇒ 定义被内联丢掉 ⇒ 槽从未被写 ⇒ 静默读未初始化
    /// （实测 -O2 得 372 而 gcc 四档 375，见 `read_by_phi` 的注释与
    /// `tests/integration/p16_rotation.rs` 的槽初始化判据）。
    #[test]
    fn a_phi_incoming_counts_as_a_read() {
        let f = func(vec![Phi {
            dest: v("_tbin", 2),
            incoming: vec![
                (v("_tbin", 1), "pre".to_string()),
                (v("_tbin", 3), "head".to_string()),
            ],
        }]);
        assert!(read_by_phi(&f, &v("_tbin", 1)), "phi 的 incoming 必须算一次读");
        assert!(read_by_phi(&f, &v("_tbin", 3)), "latch 侧那份同样是 phi 的入边");
        assert!(!read_by_phi(&f, &v("_tbin", 2)), "phi 的 dest 不是它自己的入边");
        assert!(
            !read_by_phi(&f, &v("nobody.reads.me", 0)),
            "无人读就是无人读（这条捷径是本 pass 的收益来源）"
        );
        assert!(find_use_site(&f, "_tbin.1").is_none(), "本例正是要暴露「指令侧无人读」这一面");
    }

    /// 反向：真的无人读时 `read_by_phi` 给出 `false`，上面那条「可以内联」的捷径仍然成立
    /// （它是这条 pass 的收益来源，不能一并关掉）。
    #[test]
    fn an_unread_name_is_still_recognised_as_unread() {
        let f = func(vec![Phi {
            dest: v("a", 2),
            incoming: vec![
                (v("a", 1), "pre".to_string()),
                (v("a", 3), "head".to_string()),
            ],
        }]);
        assert!(!read_by_phi(&f, &v("nobody.reads.me", 0)));
        assert!(find_use_site(&f, "nobody.reads.me").is_none());
        assert!(!read_by_phi(&f, &v("a", 9)), "不存在的版本当然没被读");
        assert!(read_by_phi(&f, &v("a", 1)), "preheader 侧那份是被读的");
    }

    /// `D560` ①: 「无人使用」那一问必须问**整条展开链**, 不能只问本条指令。
    /// `t1 = call g; t2 = t1 + 0;` 里 `t2` 自己只是一条 `Bin`（在「可消除」那一格里），
    /// 可它展开成的表达式树带着那条 `Call` —— 存进 `subst` 后没有任何使用点消费它,
    /// 重建时整条不发射, 于是 `g () + 0;` 这一句**一次也不跑**（实测修前 C 夹具
    /// `tests/fixtures/opt/discarded_call_stmt.c` 四档同判 `1` 而 gcc 是 `45`,
    /// C++ 侧 `/tmp/d560/t02`–`t05`/`t13` 五形同判 `1`/`3`）。
    /// 反向件一并钉住: 链里没有不可消除指令的临时值**必须继续被内联** —— 那是本 pass
    /// 的收益来源, 把它一并关掉等于把这条判据换成「永不内联」。
    #[test]
    fn an_unused_temp_whose_expanded_chain_holds_a_call_is_not_inlined() {
        use crate::ast::Type;
        let mut f = func(Vec::new());
        {
            let bb = f.blocks.get_mut("head").expect("head 块");
            bb.insts.push(Inst {
                dest: Some(v("_tcall", 1)),
                kind: InstKind::Call {
                    callee: Operand::SymAddr("g".to_string(), Type::Int),
                    args: Vec::new(),
                    ret_ty: Type::Int,
                },
                span: Span::point("", 0, 0),
            });
            bb.insts.push(Inst {
                dest: Some(v("_tbin", 2)),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(v("_tcall", 1)),
                    r: Operand::Int(0),
                },
                span: Span::point("", 0, 0),
            });
            // 纯链那一枚: 无人使用, 但展开后只有常量 ⇒ 必须照旧内联。
            bb.insts.push(Inst {
                dest: Some(v("_tpure", 3)),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(2),
                },
                span: Span::point("", 0, 0),
            });
            bb.term = Terminator::Ret {
                val: Some(Operand::Int(0)),
            };
        }
        let plan = plan_inlined_temps(&f);
        assert!(
            matches!(plan.subst.get_name("_tbin.2"), Some(&None)),
            "D560 ①: 展开链带 Call 的临时值在无使用点时不许内联 —— 内联就等于让那次调用消失"
        );
        assert!(
            matches!(plan.subst.get_name("_tpure.3"), Some(Some(_))),
            "D560 ①: 纯链仍须内联 (反向件, 否则这条判据退化成「整条 pass 不干活」)"
        );
    }

    /// 展开链里较早的操作数已被内联时，窗口起点会早于当前指令；当前指令自身
    /// 也在窗口内。它不能把自己算成 clobber —— 否则 `call; if (call) ...` 的
    /// 返回值永远无法内联，严格 VdbeExec 会凭空多出上百个 `_tcall_*` 帧槽。
    #[test]
    fn inlined_call_result_is_not_rejected_by_its_own_side_effect() {
        let mut f = func(Vec::new());
        {
            let bb = f.blocks.get_mut("head").expect("head 块");
            bb.insts.push(Inst {
                dest: Some(v("_ta", 1)),
                kind: InstKind::AddrOf {
                    base: "x".to_string(),
                },
                span: Span::point("", 0, 0),
            });
            bb.insts.push(Inst {
                dest: Some(v("_tc", 1)),
                kind: InstKind::Call {
                    callee: Operand::SymAddr("sink".to_string(), Type::Int),
                    args: vec![Operand::Var(v("_ta", 1))],
                    ret_ty: Type::Int,
                },
                span: Span::point("", 0, 0),
            });
            bb.term = Terminator::Branch {
                cond: Operand::Var(v("_tc", 1)),
                t: "then".to_string(),
                f: "else".to_string(),
            };
        }
        let plan = plan_inlined_temps(&f);
        assert!(
            matches!(plan.subst.get_name("_tc.1"), Some(Some(_))),
            "调用结果应内联进 Branch 条件，而不是被自身副作用误拒"
        );
        assert!(!plan.kept_temp_bases.contains("_tc"), "内联成功后不应为 _tc 保留局部声明");
    }

    /// 结果没人用的 Call 不能被当成普通未内联临时值保留声明；重建只发表达式语句，
    /// 但结果丢弃集合必须保留，否则 `g();` 这条副作用会连同局部一起消失。
    #[test]
    fn unused_call_result_is_discarded_without_keeping_temp() {
        let mut f = func(Vec::new());
        {
            let bb = f.blocks.get_mut("head").expect("head 块");
            bb.insts.push(Inst {
                dest: Some(v("_tcall", 1)),
                kind: InstKind::Call {
                    callee: Operand::SymAddr("sink".to_string(), Type::Int),
                    args: Vec::new(),
                    ret_ty: Type::Int,
                },
                span: Span::point("", 0, 0),
            });
        }
        let plan = plan_inlined_temps(&f);
        assert!(plan.discard_result.get_name("_tcall.1").is_some());
        assert!(!plan.kept_temp_bases.contains("_tcall"));
        assert!(matches!(plan.subst.get_name("_tcall.1"), Some(&None)));
    }

    #[test]
    fn long_inline_chains_stop_at_the_node_budget() {
        let mut f = func(Vec::new());
        let count = MAX_INLINE_EXPR_NODES + 32;
        {
            let bb = f.blocks.get_mut("head").expect("head 块");
            bb.insts.push(Inst {
                dest: Some(v("_t0", 1)),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(1),
                },
                span: Span::point("", 0, 0),
            });
            for i in 1..count {
                bb.insts.push(Inst {
                    dest: Some(v(&format!("_t{i}"), (i + 1) as u32)),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: Operand::Var(v(&format!("_t{}", i - 1), i as u32)),
                        r: Operand::Int(1),
                    },
                    span: Span::point("", 0, 0),
                });
            }
            bb.term = Terminator::Ret {
                val: Some(Operand::Var(v(&format!("_t{}", count - 1), count as u32))),
            };
        }

        let plan = plan_inlined_temps(&f);
        let first_over = (MAX_INLINE_EXPR_NODES - 1) / 2;
        assert!(matches!(
            plan.subst
                .get_name(&format!("_t{}.{}", first_over - 1, first_over)),
            Some(Some(_))
        ));
        assert!(matches!(
            plan.subst
                .get_name(&format!("_t{}.{}", first_over, first_over + 1)),
            Some(&None)
        ));
        assert!(plan.kept_temp_bases.contains(&format!("_t{first_over}")));
        for expr in plan.subst.values().flatten() {
            assert!(expr_nodes(expr) <= MAX_INLINE_EXPR_NODES);
        }
    }
}
