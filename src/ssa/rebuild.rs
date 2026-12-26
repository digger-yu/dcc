// src/ssa/rebuild.rs - SSA→AST 的控制流重建 (优化 pass 基础设施)
//
// 放什么: rebuild_block / RebuildCtx / rebuild_bb / rebuild_cycle / push_inst_stmt /
//   rebuild_eh_blocks / emit_rebuild_inst / walk_to_join / fold_join / loop_entry_join /
//   branch_join / arm_join / side_only_exits / phi_name / is_lower_ir_temp_base /
//   is_pass_hint_inst / inst_has_side_effect / is_loop_exit_pure_return。
// 不放什么: 单条指令→表达式的翻译与类型推导在 expr_rebuild.rs, 不在本文件。
//   出口边的归属判据在 loop_exit.rs, 本文件的发射点必须与它同源。

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet, FastStrBuildHasher};
use std::rc::Rc;

use crate::ast::{Block, BlockItem, Case, Decl, Expr, Stmt, Type};

use crate::ssa::cfg::{
    cycle_headers, is_back_edge, ordered_block_names, ordered_block_names_ref, predecessor_counts,
    Dominators,
};
use crate::ssa::expr_rebuild::{inst_to_expr_resolved, resolve_operand};
use crate::ssa::inline_temps::{
    is_synthetic_temp_base, lazy_operand_landed, plan_inlined_temps, InlinePlan,
};
use crate::ssa::ir::{Function, Inst, InstKind, Operand, SsaMap, SsaVar, Terminator};
use crate::ssa::loop_exit::{
    clear_rebuild_caches, loop_exit_owner, loop_exit_plan_cached, loop_shape_cached, LoopExitOwner,
};

/// 一次重建允许的**总递归展开步数**（`rebuild_bb` + `rebuild_cycle` 的调用次数）。
///
/// 为什么按步数而不是只按「循环头被展开几次」：路径重入的代价不只发生在循环本身，
/// 外层循环体的每条路径都会把它可达的块再展开一遍（`resolve_operand` 的表达式内联
/// 随之复制整棵树）。实测 `updateAccumulator`：`DCC_SSA_CYCLE_BUDGET=8` 把循环头展开
/// 截到 9 次，`rebuild_block` 仍分配 245 MB / 9.9 s —— 那笔内存是在**块级**路径展开里
/// 花的，只有总步数才罩得住。
///
/// 超预算 ⇒ 置作废标志并逐层立即返回；调用方（`run_ssa_passes`）丢弃重建结果、保留
/// SSA 往返之前的 AST 原形（correct-by-bail，与 `has_multi_exit_cycle` 同一退路）。
///
/// 预算怎么定的（实测）：1819 个 opt 夹具函数的 `steps=` 分布是 p99=22、最大 170，
/// 而病理形状（`updateAccumulator`）一次走 185 305 步、产 823 MB AST —— 平均每步
/// 4.4 KB。取 20 000 步：给正常代码 100 倍以上余量，同时把单个函数的重建压到
/// ~90 MB 以内（`-O2` 编 `sqlite3.c` 的实测峰值由此从 >4 GB 降到可编译）。
const DEFAULT_REBUILD_STEPS: usize = 20_000;

// 巨型 CFG 的全量 dominator 集是 Θ(B²)；越过此限直接走线性 CFG 直译。
pub(super) const MAX_STRUCTURED_REBUILD_BLOCKS: usize = 2048;

/// L3 dispatch-aware：含 `Dispatch` 的函数在本开关下走结构化重建。
/// 判据与 `opt.rs` 的 promotion 一致 —— 只认 IR 上真有 `Dispatch` 的函数。
fn dispatch_struct_rebuild(func: &Function) -> bool {
    crate::ssa::structure::dispatch_struct_rebuild_enabled()
        && func
            .blocks
            .values()
            .any(|b| matches!(b.term, crate::ssa::ir::Terminator::Dispatch { .. }))
}

pub(super) fn needs_flat_rebuild(func: &Function) -> bool {
    func.force_flat
        || (func.blocks.len() > MAX_STRUCTURED_REBUILD_BLOCKS && !dispatch_struct_rebuild(func))
        || (crate::ssa::has_multi_exit_cycle(func) && !dispatch_struct_rebuild(func))
        // 版本分裂（`DCC_VERSION_HOME`）后，同基名的不同版本是**不同的 AST 局部**，
        // 结构化重建不能再把 phi dest 当成「某个入值版本的别名」折叠 —— 那条路径
        // 假定一个基名在重建后是一个可变变量。平面化重建用 `emit_phi_copies` 在
        // 每条边上发真实拷贝（读写都经 `local_splits.ast_name`），是唯一能承载
        // 「同基名版本各有各家」的通路。默认档分裂表恒空，所以产物逐字节不变。
        || !func.local_splits.is_empty()
}

thread_local! {
    /// 本次重建里「循环头 id → 已展开次数」。线程本地 = 每个 worker 一份，且
    /// `rebuild_block` 开头清空，因此等价于「本函数一份」。
    static CYCLE_EXPANSIONS: std::cell::RefCell<HashMap<u32, usize>> =
        std::cell::RefCell::new(HashMap::default());
    /// 本次重建里单个头的最大展开次数（`DCC_MEMDBG` 的 `exp=` 读数）。
    static CYCLE_EXPANSION_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 本次重建已走的展开步数（`DCC_MEMDBG` 的 `steps=` 读数）。
    static REBUILD_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 本次重建是否已经超预算（一旦置位，后续循环头一律不再展开）。
    static CYCLE_OVER_BUDGET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// L3 dispatch-aware：派发汇聚块必须贴出标签（目标臂的 Goto 要落点）。
    static DISPATCH_JOINS: std::cell::RefCell<HashSet<u32>> =
        std::cell::RefCell::new(HashSet::default());
    /// 本次重建是否因「短路右操作数被落到守卫之外」而作废（判据在
    /// `inline_temps::lazy_operand_landed`，一旦置位整函数退出 SSA 往返）。
    static LAZY_GUARD_LANDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn cycle_budget() -> usize {
    static BUDGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("DCC_SSA_CYCLE_BUDGET")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    })
}

fn rebuild_step_budget() -> usize {
    static BUDGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("DCC_SSA_REBUILD_STEPS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_REBUILD_STEPS)
    })
}

fn loop_dbg_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_LOOPDBG").is_ok())
}

/// `DCC_SSA_OFF=phicopy` 时保留重建出的 phi 自赋值，供反向对照定位。
fn phi_self_copy_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        std::env::var("DCC_SSA_OFF")
            .map(|v| v.split(',').any(|s| s.trim() == "phicopy"))
            .unwrap_or(false)
    })
}

/// 本次 `rebuild_block` 的「单个循环头最大展开次数」读数（诊断窗口用）。
pub fn rebuild_expansion_peak() -> usize {
    CYCLE_EXPANSION_PEAK.with(|c| c.get())
}

/// 本次 `rebuild_block` 走过的总展开步数（诊断窗口用）。
pub fn rebuild_steps() -> usize {
    REBUILD_STEPS.with(|c| c.get())
}

/// 本次 `rebuild_block` 是否因超预算而作废 —— 调用方必须丢弃重建结果、保留 AST 原形。
pub fn rebuild_over_budget() -> bool {
    CYCLE_OVER_BUDGET.with(|c| c.get())
}

/// 本次 `rebuild_block` 是否因「短路右操作数会被落到守卫之外」而作废 —— 与
/// [`rebuild_over_budget`] 同一处置: 调用方丢弃重建结果、保留 AST 原形。
/// 判据真源在 [`crate::ssa::inline_temps::lazy_operand_landed`]。
pub fn rebuild_broke_lazy_guard() -> bool {
    LAZY_GUARD_LANDED.with(|c| c.get())
}

/// 记一步展开：超过总步数预算就置「本次重建作废」。返回是否已作废。
fn account_rebuild_step() -> bool {
    let steps = REBUILD_STEPS.with(|c| {
        let s = c.get() + 1;
        c.set(s);
        s
    });
    if steps > rebuild_step_budget() {
        CYCLE_OVER_BUDGET.with(|c| c.set(true));
    }
    CYCLE_OVER_BUDGET.with(|c| c.get())
}

/// 记一次「本循环头按路径展开」，返回累计次数；超预算就把作废标志置位。
fn account_cycle_expansion(header_id: u32) -> usize {
    let peak = CYCLE_EXPANSIONS.with(|m| {
        let mut m = m.borrow_mut();
        let c = m.entry(header_id).or_insert(0);
        *c += 1;
        *c
    });
    CYCLE_EXPANSION_PEAK.with(|c| c.set(c.get().max(peak)));
    if peak > cycle_budget() {
        CYCLE_OVER_BUDGET.with(|c| c.set(true));
    }
    peak
}

/// 平面重建后的标号都带 `label.` 前缀；把保留声明/表达式里的 `&&源label`
/// 与显式 `goto 源label` 同步改到那个名字。只对已存在的 label BB 改名，
/// 避免影响恰好同名的全局变量/普通标识符。
fn rewrite_source_labels(items: &mut [BlockItem]) {
    fn expr(e: &mut Expr) {
        match e {
            Expr::LabelAddr { label, .. } => {
                label.name = crate::ssa::build::label_bb_name(&label.name).into();
            },
            Expr::Comma { l, r, .. } | Expr::Binop { l, r, .. } => {
                expr(l);
                expr(r);
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Deref { e, .. } => expr(e),
            Expr::Index { arr, idx, .. } => {
                expr(arr);
                expr(idx);
            },
            Expr::Member { expr: e, .. } => expr(e),
            Expr::Assign { l, r, .. } => {
                expr(l);
                expr(r);
            },
            Expr::Call { callee, args, .. } => {
                expr(callee);
                for a in args {
                    expr(a);
                }
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                expr(cond);
                expr(then_);
                expr(else_);
            },
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                for i in inits {
                    match i {
                        crate::ast::InitItem::Expr(e) => expr(e),
                        crate::ast::InitItem::Designated { value, .. } => expr(value),
                    }
                }
            },
            Expr::StmtExpr { block, .. } => {
                for i in &mut block.items {
                    item(i);
                }
            },
            _ => {},
        }
    }
    fn stmt(s: &mut Stmt) {
        match s {
            Stmt::GotoIndirect { expr: e, .. } => expr(e),
            Stmt::Return { val: Some(e), .. } => expr(e),
            Stmt::Expr { e, .. } => expr(e),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                expr(cond);
                stmt(then_);
                if let Some(e) = else_ {
                    stmt(e);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
                expr(cond);
                stmt(body);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(i) = init {
                    stmt(i);
                }
                if let Some(c) = cond {
                    expr(c);
                }
                if let Some(s) = step {
                    expr(s);
                }
                stmt(body);
            },
            Stmt::Label { stmt: s, .. } => stmt(s),
            Stmt::Switch {
                expr: e, prelude, ..
            } => {
                expr(e);
                for i in prelude {
                    item(i);
                }
            },
            Stmt::Block { b, .. } => {
                for i in &mut b.items {
                    item(i);
                }
            },
            _ => {},
        }
    }
    fn item(i: &mut BlockItem) {
        match i {
            BlockItem::Stmt(s) => stmt(s),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    expr(init);
                }
            },
            _ => {},
        }
    }
    for i in items {
        item(i);
    }
}

/// 把 SSA Function 重建为 AST Block (codegen 仍走 AST 路径)。
///
/// 策略:
///   1. 只声明原始局部变量 (来自 func.original_locals) 与**未被内联**的 SSA 临时变量。
///   2. 单次使用且顺序安全的 SSA 临时变量在其使用处内联展开, 避免多余栈槽。
///   3. phi 节点在 merge BB 用对原变量赋值处理。
pub fn rebuild_block(func: &Function) -> Block {
    // 展开账本按「一次重建」计，进来先清空（见 `DEFAULT_REBUILD_STEPS`）。
    CYCLE_EXPANSIONS.with(|m| m.borrow_mut().clear());
    CYCLE_EXPANSION_PEAK.with(|c| c.set(0));
    REBUILD_STEPS.with(|c| c.set(0));
    CYCLE_OVER_BUDGET.with(|c| c.set(false));
    LAZY_GUARD_LANDED.with(|c| c.set(false));
    DISPATCH_JOINS.with(|s| s.borrow_mut().clear());
    clear_rebuild_caches();
    let mut items: Vec<BlockItem> = Vec::new();
    let entry = func.entry.clone();
    let mut visited: ScopedVisited = ScopedVisited::new();
    let mut env: SsaMap<SsaVar> =
        SsaMap::with_capacity(func.original_locals.len().saturating_add(16));
    let block_ids: HashMap<String, u32> = ordered_block_names_ref(func)
        .into_iter()
        .enumerate()
        .map(|(i, n)| (n.to_owned(), i as u32))
        .collect();

    // D321: `loop_exit_plan(...).expressible=false` 的函数按契约必须**退出 SSA 往返**
    // (见 loop_exit.rs 的 correct-by-bail)。C/opt 通道有 `orig_body` 可退；C++ native
    // 只有 `ssa::Function`, 没有 AST 原形，于是结构化重建只能硬发 —— 循环体内每个
    // `Branch` 的两臂都把下游路径各展开一遍，形成 2^N 份 AST (makeucnid.cc 的
    // `.text` 2 472 949 B vs g++ 4 142 B)。这里改走 CFG 直译: 每块恰好一次，控制流
    // 用 Label + Goto 表达，步数与块数线性，且不依赖原形。
    //
    // EH 落地垫不再是禁用平面化的理由：`rebuild_flat` 给**每一个**块都发 `Stmt::Label`
    // (含垫块、EH 回入块与用户 goto 标签)，`push_inst_stmt` 统一翻译 `EhLandingPad` /
    // `Invoke`，而 LSDA call-site 以标号寻址、发射后按 PC 排序 (见 eh_tables.rs) —— 垫块
    // 在 .text 中的物理顺序不参与语义。旧代码用 `eh_unwind_blocks.is_empty()` 挡住这道
    // 退路，导致带 try/局部析构的函数有 inexpressible 循环时硬发半截结构化 AST：实测
    // gcc.cc::do_spec_1 (2 个垫块, while_cond.6 出口被判成 `expressible=false`) 把
    // `while ((c = *p++))` 的 NUL 退出边接回循环体, p 越界 SIGSEGV (xgcc --version rc=139)。
    let dispatch_linear = dispatch_struct_rebuild(func);
    let flat = needs_flat_rebuild(func) || dispatch_linear;
    if loop_dbg_enabled() {
        eprintln!(
            "[loopdbg] rebuild fn={} flat={flat} blocks={} eh={}",
            func.name,
            func.blocks.len(),
            func.eh_unwind_blocks.len()
        );
    }

    // 0. 内联计划 (必须先于局部声明, 见 `plan_inlined_temps` 注释)
    let inline_plan = plan_inlined_temps(func);
    // 短路 (`&&`/`||`) 的右操作数里只要有一个值没能内联进树, 它就会作为一条独立语句
    // 发在带守卫的分支**之前** ⇒ 那次被守卫保护的求值提前发生。SSA 通道不为短路造块,
    // 也没有别的地方能补救, 所以整函数退出 SSA 往返: 这里交出空体, 调用方按
    // [`rebuild_broke_lazy_guard`] 丢弃并保留 AST 原形。判据与实测见
    // `inline_temps::lazy_operand_landed`。元数据已由 plan 同一趟扫描产出。
    if lazy_operand_landed(func, &inline_plan) {
        LAZY_GUARD_LANDED.with(|c| c.set(true));
        return Block {
            items: Vec::new(),
            span: func.span.clone(),
        };
    }
    let InlinePlan {
        subst,
        kept_temp_bases,
        discard_result,
        ..
    } = inline_plan;
    let _ = &kept_temp_bases;

    // 1. 只声明原始局部变量 (不声明 SSA 临时变量)
    let order_ref = ordered_block_names_ref(func);
    let param_names: HashSet<&str> = func.params.iter().map(|p| p.base.as_str()).collect();
    // 单趟合并 preserved 变量、所有定义的类型/首次出现序、phi dest 集合。
    // 借用 func 内已有字符串，替代之前多趟全函数扫描与每 dest 两次 String clone。
    let mut all_def_order: Vec<&str> = Vec::with_capacity(order_ref.len().saturating_add(8));
    let mut all_def_seen: HashSet<&str> =
        HashSet::with_capacity_and_hasher(order_ref.len(), FastStrBuildHasher);
    let mut all_def_types: HashMap<&str, Type> = HashMap::default();
    let mut preserved_vars: HashSet<&str> = HashSet::default();
    let mut phi_dest_names: HashSet<&str> = HashSet::default();
    for bb_name in &order_ref {
        let Some(bb) = func.blocks.get(*bb_name) else {
            continue;
        };
        for inst in &bb.insts {
            if let InstKind::PreservedDecl { var } = &inst.kind {
                preserved_vars.insert(var.name.name.as_str());
            }
            if let Some(d) = &inst.dest {
                if all_def_seen.insert(d.base.as_str()) {
                    all_def_order.push(d.base.as_str());
                    all_def_types.insert(d.base.as_str(), d.ty.clone());
                }
            }
        }
        for phi in &bb.phis {
            if all_def_seen.insert(phi.dest.base.as_str()) {
                all_def_order.push(phi.dest.base.as_str());
                all_def_types.insert(phi.dest.base.as_str(), phi.dest.ty.clone());
            }
            if phi.dest.version == 0 {
                phi_dest_names.insert(phi.dest.base.as_str());
            }
        }
    }
    let mut decl_names: Vec<String> = Vec::with_capacity(
        func.original_locals.len() + all_def_order.len() + func.local_splits.new_locals().len(),
    );
    let mut decl_seen: HashSet<String> =
        HashSet::with_capacity_and_hasher(decl_names.capacity(), FastStrBuildHasher);
    for name in func.original_locals.iter() {
        if decl_seen.insert(name.clone()) {
            decl_names.push(name.clone());
        }
    }
    // 追加: 非 _ 开头、非参数、非 original_locals、非 preserved 的变量
    // 这些是 lower_ir 生成的非临时变量（如 fresh_var 生成的非临时名），
    // 需要声明否则 codegen 会按隐式 int 处理导致类型错误
    // 注意: 这里遵循 `all_def_order`(首次定义序) 而非 HashMap 随机序。
    for &name in &all_def_order {
        // 平面化模式里 phi dest 是**真局部变量** (前驱在边上给它赋值)，必须声明；
        // 结构化模式里它只被映射进 env、没有任何写入，声明了反而会读到未初始化槽。
        if phi_dest_names.contains(name) && !flat {
            continue;
        }
        // 合成临时值默认**不**声明 —— 它们通常已被内联成表达式。
        // 只有内联被判定为顺序不安全 (见 `plan_inlined_temps`) 因而会发射成一条
        // 对它的真实赋值时, 才必须给它声明, 否则后端按隐式 int 处理。
        // 用户自己的 `_s` 已在 `original_locals` 里, 不走这条跳过分支。
        if is_synthetic_temp_base(func, name) && !kept_temp_bases.contains(name) {
            continue;
        }
        if param_names.contains(name) {
            continue;
        }
        if func.original_locals.contains(name) {
            continue;
        }
        if preserved_vars.contains(name) {
            continue;
        }
        if decl_seen.insert(name.to_owned()) {
            decl_names.push(name.to_owned());
        }
    }
    // 分裂出的真局部也必须声明（它们不在 `original_locals` 里）。
    // 表由 `regalloc` 算一次存进 `func.local_splits`，重建与交付读同一个答案；
    // 默认档恒空（同基名的版本同一个家）⇒ 产物逐字节不变；`DCC_VERSION_HOME=1`
    // 时按版本挑号会产生条目，这里按各自的类型声明它们。
    for (ast_name, _base, _) in func.local_splits.new_locals() {
        if decl_seen.insert(ast_name.clone()) {
            decl_names.push(ast_name.clone());
        }
    }

    for name in &decl_names {
        if param_names.contains(name.as_str()) {
            continue;
        }
        // 已通过 PreservedDecl 保留原始声明, 跳过自动声明
        if preserved_vars.contains(name.as_str()) {
            continue;
        }
        // 分裂出的局部优先从 `local_splits` 拿自己的类型；其次 original_locals
        // 的类型，再其次单趟索引里首次定义的类型。旧代码在最后还按名字重扫全
        // 函数指令（O(声明数×指令数)），但该索引已覆盖全部指令 dest base，那段
        // 扫描在逻辑上永远只能返回同一个结果或 None。
        let ty = func.local_splits.type_of_local(name).unwrap_or_else(|| {
            func.local_types
                .get(name.as_str())
                .cloned()
                .or_else(|| all_def_types.get(name.as_str()).cloned())
                .unwrap_or(Type::Int)
        });
        // 保留原始类型限定符 (volatile/const/restrict),
        // 防止 volatile 变量的读写被优化器错误移除
        let quals = func
            .local_quals
            .get(name)
            .copied()
            .unwrap_or(crate::ast::QualifierFlags::NONE);
        items.push(BlockItem::Decl(Decl::Var(Box::new(crate::ast::VarDecl {
            ty,
            name: crate::ast::Ident {
                name: name.as_str().into(),
                span: func.span.clone(),
            },
            init: None,
            span: func.span.clone(),
            is_extern: false,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            register_name: None,
            // 家不由重建写：位置表在 `rebuild_block` **之后**才由 regalloc 建好
            // （它的准入判据要扫重建后的体），所以唯一写入点是 `apply_bindings`。
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: vec![],
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals,
            addr_space: crate::ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }))));
    }

    let (doms, ipdom, pred_counts, cycle_heads): (
        Rc<Dominators>,
        Rc<HashMap<String, String>>,
        HashMap<String, usize>,
        HashSet<String>,
    ) = if flat {
        (
            Rc::new(Dominators::empty()),
            Rc::new(HashMap::default()),
            HashMap::default(),
            HashSet::default(),
        )
    } else {
        // One fingerprint serves both doms/ipdom; both are Rc-cached so no
        // whole-map deep clone on each rebuild.  predecessor counts and cycle
        // headers are also computed once instead of per Branch/is_cycle_entry.
        let fp = crate::ssa::analysis::cfg_fingerprint(func);
        let doms = crate::ssa::dominators_with_fp(func, fp);
        let ipdom = crate::ssa::ipdoms_with_fp(func, fp);
        let pred_counts = predecessor_counts(func);
        let cycle_heads = cycle_headers(func, &doms);
        (doms, ipdom, pred_counts, cycle_heads)
    };
    let mut cx = RebuildCtx {
        func,
        doms: &doms,
        ipdom: &ipdom,
        subst: &subst,
        discard_result: &discard_result,
        visited: &mut visited,
        env: &mut env,
        hard_stop: None,
        cycle_headers: &cycle_heads,
        pred_counts: &pred_counts,
        block_ids: &block_ids,
    };
    let decl_end = items.len();
    if flat {
        // 平面化已经发射了**所有**块 (含回入点标签)，不需要 EH 尾巴补发。
        if dispatch_linear {
            rebuild_dispatch_linear(func, &mut cx, &mut items);
        } else {
            rebuild_flat(func, &mut cx, &mut items);
        }
        // 平面化给每个源 label 发 `label.<源名>`。计算跳转的静态表里的 `&&label`
        // 与显式 `goto label` 还带着源名，必须同步改到新名字 —— 否则 tail jump
        // 会跳到一个不存在的标号（实测所有 computed-goto 样例在 -O1+ 直接 SIGSEGV）。
        if func
            .blocks
            .keys()
            .any(|n| crate::ssa::build::source_label_of(n).is_some())
        {
            rewrite_source_labels(&mut items);
        }
    } else {
        rebuild_bb(&entry, &mut cx, &mut items, None, None);
        // C++ 零成本异常: 落地垫区不属于正常 CFG (只由 unwinder 按地址区间进入),
        // 上面的结构化重建从 entry 出发走不到它们。在函数体末尾以
        // `Label + 平铺语句 + Goto` 的形式补发射。
        rebuild_eh_blocks(func, &mut cx, &mut items);
        // D321: 超预算时 `account_rebuild_step` 已让重建逐层立即返回，交出的是
        // **半截 AST**。C/opt 通道按契约丢弃并恢复 `orig_body`；native 没有原形，
        // 于是把半截结果直接拿去发射 —— 实测 makeucnid.cc 的 `write_table`
        // `steps=20014 / over_budget=true`，循环不退出，产物跑值 90s 超时零输出。
        // 这里补上同一条退路：丢掉半截结果，用 CFG 直译重发一次。
        // 故意**不**重置 `CYCLE_OVER_BUDGET`：`run_ssa_passes` 仍会按原契约
        // bail 回 AST 原形，C 通道行为逐字不变；只有没有原形的 native 用平面化体。
        // 第二类是发射器同源的 `expressible=false`：预扫描 `has_multi_exit_cycle`
        // 会漏判某些旋转/共享出口形状（makeucnid.cc 的 `read_ucnid` 实测
        // `steps=467`、未超预算、却仍出现 1 次 `expressible=false`，结构化结果
        // 把 `flags` 表填错）。两者都意味着「结构化重建不可信」，同一条退路。
        if loop_dbg_enabled() {
            eprintln!(
                "[loopdbg] flat-gate fn={} over_budget={} needs_flat={} eh={}",
                func.name,
                rebuild_over_budget(),
                crate::ssa::loop_exit::needs_flat(),
                func.eh_unwind_blocks.len()
            );
        }
        // 第三类是「按路径展开」：同一个循环头被重建 >1 次，说明循环体内的
        // 分支把下游复制了多份。`CYCLE_EXPANSION_PEAK` 就是这份账本，语义风险
        // 与体积爆炸同源（read_ucnid 62 次 / read_derived 65 次 /
        // write_context_switch 157 次）。结构化结果在这些函数上会把 phi/短路
        // 选错版本（实测 `flags` 表缺 C11 项），一律改走 CFG 直译。
        // 这道兜底同样不再排除带 EH 落地垫的函数（理由见文件开头 `flat` 那一段）：
        // 对 inexpressible 循环硬发半截结构化 AST 是 xgcc do_spec_1 NUL 退出边接回
        // 循环体的直接成因。`rebuild_flat` 的逐块 Label+Goto 与 `push_inst_stmt` 的
        // EhLandingPad/Invoke 翻译对垫块同样成立，且这里 `truncate(decl_end)` 会把
        // 上面 `rebuild_eh_blocks` 已补发的垫块一并撤掉，由平面化重新逐块发一次，
        // 不会重复定义标号。
        if rebuild_over_budget()
            || crate::ssa::loop_exit::needs_flat()
            || rebuild_expansion_peak() > 1
        {
            items.truncate(decl_end);
            cx.visited.clear();
            cx.env.clear();
            rebuild_flat(func, &mut cx, &mut items);
        }
    }
    if loop_dbg_enabled() {
        eprintln!(
            "[loopdbg] done fn={} steps={} over_budget={} items={}",
            func.name,
            rebuild_steps(),
            rebuild_over_budget(),
            items.len()
        );
    }
    Block {
        items,
        span: func.span.clone(),
    }
}

/// 把一条 SSA 指令翻译成 AST 语句并追加到 `out`。
///
/// `rebuild_bb` (结构化重建) 与 `rebuild_eh_blocks` (落地垫平铺发射) 共用同一份
/// 翻译规则: 否则受保护调用与落地垫序言在两条路径上的语义会漂移 —— 实测只
/// 在其中一处特殊处理, `Stmt::Invoke` 的包装会时有时无, LSDA 登记的地址区间
/// 因此指向不存在的调用指令 (抛异常时找不到帧)。
fn push_inst_stmt(inst: &Inst, bb_name: &str, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    let func = cx.func;
    let subst = cx.subst;
    // `PreservedDecl` 不是 SSA 指令: 它是「聚合法初始化 / 初始化列表」整条保留的
    // 原始声明, 必须原样回填。**放在这里**而不是只放在结构化重建的调用点: 平面
    // 直译 (`rebuild_flat`) 也走这个函数, 漏掉时 `inst_to_expr_resolved` 会把它
    // 当成 `Expr::Int(0)` 静默发一条空语句 —— 实测 `const struct F i = { x++, }`
    // 的初始化式（含 `x++` 副作用）整条消失, gcc-torture `20000605-3.c` 因此读
    // 未初始化的 `i.x` 并在 6 轮后 `abort()`。
    if let InstKind::PreservedDecl { var } = &inst.kind {
        out.push(BlockItem::Decl(Decl::Var(Box::new(var.clone()))));
        return;
    }
    // C++ 零成本异常: 落地垫序言必须是一条**专用语句** (后端要在标签后的第一
    // 条指令把 %rax/%rdx 溢出到槽位), 不能退化成一次赋值表达式。
    if let InstKind::EhLandingPad { selector } = &inst.kind {
        let Some(obj) = inst.dest.as_ref() else {
            return;
        };
        let sel = selector;
        cx.env.insert(obj, obj.clone());
        cx.env.insert(sel, sel.clone());
        let mk_ident = |v: &SsaVar| Expr::Ident {
            name: crate::ast::Ident {
                name: func.local_splits.ast_name(v).into(),
                span: v.span.clone(),
            },
            span: v.span.clone(),
            ty: v.ty.clone(),
        };
        out.push(BlockItem::Stmt(Stmt::EhLandingPad {
            label: crate::ast::Ident {
                name: bb_name.to_string().into(),
                span: func.span.clone(),
            },
            object: Box::new(mk_ident(obj)),
            selector: Box::new(mk_ident(sel)),
            span: func.span.clone(),
        }));
        return;
    }
    // 受保护调用: 先按普通调用生成一条语句, 再用 `Stmt::Invoke` 把那条语句整体
    // 包起来 —— 后端以被包装语句的地址区间作为 LSDA call-site 区间。
    let eh_wrap: Option<(Option<String>, Vec<crate::ast::EhAction>)> = match &inst.kind {
        InstKind::Invoke {
            unwind, actions, ..
        } => Some((unwind.clone(), actions.clone())),
        _ => None,
    };
    if let Some(d) = &inst.dest {
        cx.env.insert(d, d.clone());
        if let Some(Some(_)) = subst.get(d) {
            return;
        }
        let rhs = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, Some(d));
        if cx.discard_result.contains_key(d) {
            out.push(BlockItem::Stmt(Stmt::Expr {
                e: rhs,
                span: inst.span.clone(),
            }));
            return;
        }
        let assign = Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    // 赋值左端用版本自己的局部名（否则读写会落到不同变量上）
                    name: func.local_splits.ast_name(d).into(),
                    span: d.span.clone(),
                },
                span: d.span.clone(),
                ty: d.ty.clone(),
            }),
            r: Box::new(rhs),
            span: inst.span.clone(),
            ty: d.ty.clone(),
        };
        out.push(BlockItem::Stmt(Stmt::Expr {
            e: assign,
            span: inst.span.clone(),
        }));
    } else {
        let e = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, None);
        out.push(BlockItem::Stmt(Stmt::Expr {
            e,
            span: inst.span.clone(),
        }));
    }
    if let Some((lp, actions)) = eh_wrap {
        // 上面必定刚追入了一条语句; 取回它并包装。若拿不到 (不是语句形态)
        // 则保持原样推回, 不牺牲已有代码。
        let Some(BlockItem::Stmt(call)) = out.pop() else {
            return;
        };
        out.push(BlockItem::Stmt(Stmt::Invoke {
            call: Box::new(call),
            landing_pad: lp.map(|name| crate::ast::Ident {
                name: name.into(),
                span: func.span.clone(),
            }),
            actions,
            span: func.span.clone(),
        }));
    }
}

/// 在函数体末尾平铺发射落地垫区。
///
/// 发射顺序 = `eh_unwind_blocks` 的登记序 (由 lowering 保证确定), 因为该顺序
/// 直接决定落地垫在 `.text` 中的位置与 LSDA call-site 表里的 landing pad 偏移,
/// 必须是产物可复现的单一真源。区内**不**做结构化循环/条件恢复: 每条边都用
/// 显式 `goto`, 因此一个块只会发射一次, 且跳转目标可以是任意块
/// (其他落地垫块, 或带 `eh_reentry_labels` 标签的正常规块)。
fn rebuild_eh_blocks(func: &Function, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    if func.eh_unwind_blocks.is_empty() {
        return;
    }
    // 兜底: 仍有回入点没被发射过就不能留悬空 `goto`。
    //
    // 正常情况下的 try 汇合块一定在入口可达的条带上 (lowering 把 `current_bb`
    // 切到它继续下探)。但整块 try 处于死代码 (如 `if (0) { try{...}catch{...} }`)
    // 时, 结构化重建从 entry 走不到它, 而落地垫区仍会发 catch 体里的
    // `goto try_end` —— 链接期就是 undefined reference。这里按平铺模式补发射
    // 未贴标签的回入点 (`rebuild_bb` 自己负责贴标签, 并已访问的后继直接为空),
    // 而不是只报错: 死代码不该让编译失败。
    // 回入点名单是两类标签的并集 (EH 回入 + 用户 `goto` 标签), 判据与 `rebuild_bb`
    // 贴标签时用的是同一条 [`Function::is_forced_label`] —— 两边必须同源, 否则
    // `rebuild_bb` 贴过的标签这里再补一次, 或反过来漏补成 undefined reference。
    let mut forced: Vec<&String> = func.eh_reentry_labels.iter().collect();
    forced.extend(func.goto_labels.iter());
    let missing: Vec<String> = forced
        .into_iter()
        .filter(|name| func.blocks.contains_key(*name) && !cx.visited.contains(&cx.key_eh(name)))
        .map(|name| name.to_string())
        .collect();
    let mut seen_missing: std::collections::HashSet<String> = std::collections::HashSet::default();
    let missing: Vec<String> = missing
        .into_iter()
        .filter(|name| seen_missing.insert(name.clone()))
        .collect();
    for name in missing {
        rebuild_bb(&name, cx, out, None, None);
    }
    for name in &func.eh_unwind_blocks {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        // 同一个落地垫块可能被多个调用点共享, 只发射一次。
        if !cx.visited.insert(cx.key_block(name)) {
            continue;
        }
        let mut items: Vec<BlockItem> = Vec::new();
        for phi in &bb.phis {
            if let Some((src, _)) = phi.incoming.first() {
                cx.env.insert(&phi.dest, src.clone());
            }
        }
        for inst in &bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            push_inst_stmt(inst, name, cx, &mut items);
        }
        match &bb.term {
            Terminator::Ret { val } => {
                let e = val
                    .as_ref()
                    .map(|o| resolve_operand(o, cx.env, cx.subst, func));
                items.push(BlockItem::Stmt(Stmt::Return {
                    val: e,
                    span: func.span.clone(),
                }));
            },
            Terminator::Jump(t) => items.push(BlockItem::Stmt(Stmt::Goto {
                target: crate::ast::Ident {
                    name: t.clone().into(),
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            })),
            Terminator::Branch { cond, t, f } => {
                let cond_e = resolve_operand(cond, cx.env, cx.subst, func);
                let mk_goto = |n: &str| Stmt::Goto {
                    target: crate::ast::Ident {
                        name: n.to_string().into(),
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                };
                items.push(BlockItem::Stmt(Stmt::If {
                    cond: cond_e,
                    then_: Box::new(mk_goto(t)),
                    else_: Some(Box::new(mk_goto(f))),
                    span: func.span.clone(),
                }));
            },
            // 落地垫区内的 `Unreachable` = 正常永远走不到 (如 `_Unwind_Resume`
            // 后的填充); 不发任何跳转, 自然落入下一段。
            // `SwitchTable` 不出现在落地垫区 (分派只按 selector 比较)。
            // `Dispatch` 同样不会到重建：含 computed goto 的函数在
            // `opt::run_ssa_passes` 里走 analysis-only 路径（只取分配决策，体不重建）。
            Terminator::Unreachable
            | Terminator::SwitchTable { .. }
            | Terminator::Dispatch { .. } => {},
        }
        out.push(BlockItem::Stmt(Stmt::Label {
            name: crate::ast::Ident {
                name: name.clone().into(),
                span: func.span.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items,
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            }),
            span: func.span.clone(),
        }));
    }
}

fn phi_name(v: &SsaVar) -> String {
    v.name()
}

/// 识别 lower_ir `fresh_syn` 产出的合成临时值 base 名: `dcc_t<序号>_<后缀>`.
///
/// 这些名字由编译器生成、全局唯一、从不与用户局部变量重名 (`fresh_syn` 会跳过
/// 重名候选), 因此可以和 `_` 前缀名一样参与「单次使用即内联」的重建: 内联后进
/// 循环条件的表达式会在每次迭代重算, 语义正确.
pub(super) fn is_lower_ir_temp_base(base: &str) -> bool {
    let rest = match base.strip_prefix("dcc_t") {
        Some(r) => r,
        None => return false,
    };
    match rest.find('_') {
        Some(idx) => {
            let digits = &rest[..idx];
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        },
        None => false,
    }
}

/// 判断某条 SSA 指令是否为优化 pass 插入的 hint/metadata (不对应真实计算).
/// 这些指令以 Store 到 `__dcc_` 前缀符号的形式存在, 例如:
///   - register_allocation: `__dcc_regalloc_done`（该 pass 已删，名单形状未变）
///   - auto_parallelization: `__dcc_parallel_hint`
///   - pgo: `__dcc_hot_hint` / `__dcc_cold_hint`
///
/// 在 SSA→AST 重建时必须丢弃: 它们向**不存在的符号**发内存写, 送到后端会被按
/// 「未声明名字」回退成本帧栈槽, 于是产出一条 向未初始化地址的写 → 运行期 SEGV
/// (旧的函数属性传播的 `__dcc_section_hot/cold` 就是这么崩的, 该 pass 已删)。
/// 因此丢弃规则不分例外: `__dcc_` 前缀的 Store 一律是 pass 内部元数据。
pub(super) fn is_pass_hint_inst(kind: &InstKind) -> bool {
    if let InstKind::Store {
        e: Operand::SymAddr(name, _),
        ..
    } = kind
    {
        name.starts_with("__dcc_")
    } else {
        false
    }
}

/// 指令是否带有不可消除的副作用 (Call / Store / volatile InlineAsm 等)。
/// SSA→AST 重建时, 即使其结果未被使用也不能整条丢弃。
pub(super) fn inst_has_side_effect(kind: &InstKind) -> bool {
    match kind {
        InstKind::Call { .. }
        | InstKind::Invoke { .. }
        | InstKind::EhLandingPad { .. }
        | InstKind::Store { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberStore { .. } => true,
        // volatile asm 始终保留；非 volatile asm 带输出也保留
        InstKind::InlineAsm {
            volatile, outputs, ..
        } => *volatile || !outputs.is_empty(),
        _ => false,
    }
}

/// 循环体重建时判断「自然循环之外、但只能整体返回」的块。
///
/// `find_loop_body` 只收集能沿前驱走到 latch 的块 (自然循环定义), 因此**循环体内
/// 直接 `return`** 的块 (terminator 是 `Ret`, 没有任何后继) 不在 body_set 里。
/// 旧实现在这种目标上一律发 `Stmt::Break`, 于是
/// `while (n > 0) { if (n == 3) return 42; n = n - 1; } return 0;`
/// 被重建成 `if (n==3) break;` —— **返回值 42 静默消失**, 函数返回循环之后的值
/// (C++ 后端经 `rebuild_block` 走这条路, C 前端直接建 AST 故不受影响)。
///
/// 只有当该块 ① 无 phi、② 仅有单一前驱 (即它不是多条路径的汇聚出口, 不存在
/// 需要按路径合并的值) 时, 才可以原地展开成 `Stmt::Return`; 其余情形仍按
/// `break` 处理, 保持循环出口汇聚块 (带 phi 的 `while_end`) 的既有正确行为。
pub(super) fn is_loop_exit_pure_return(target: &str, func: &Function) -> bool {
    let Some(bb) = func.blocks.get(target) else {
        return false;
    };
    if !matches!(bb.term, Terminator::Ret { .. }) {
        return false;
    }
    if !bb.phis.is_empty() {
        return false;
    }
    let mut uniq: HashSet<&str> = HashSet::default();
    for p in &bb.preds {
        uniq.insert(p.as_str());
    }
    uniq.len() == 1
}

/// SSA→AST 结构化重建 (`rebuild_bb` / `rebuild_cycle`) 的共享上下文。
///
/// 把一路沿递归透传的 5 个参数 (`func` / `doms` / `subst` / `visited` /
/// `env`) 聚成一个结构体, 让两条重建入口的签名不再超长。其中前三个是
/// 只读视角, 后两个是随重建推进的可变状态。
///
/// 分支 / `switch` 的每条路径需要各自独立的 `env`/`visited` 副本；`subst`
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum VisitedKey {
    Block(u32),
    EhLabel(u32),
    DispatchLabel(u32),
}

/// Scoped visited set: can roll back keys inserted while rebuilding a branch
/// or switch arm instead of cloning the whole `HashSet<String>` per arm.
#[derive(Default)]
struct ScopedVisited {
    seen: HashSet<VisitedKey>,
    undo: Vec<VisitedKey>,
}
impl ScopedVisited {
    fn new() -> Self {
        Self::default()
    }
    fn insert(&mut self, key: VisitedKey) -> bool {
        if self.seen.insert(key) {
            self.undo.push(key);
            true
        } else {
            false
        }
    }
    fn contains(&self, key: &VisitedKey) -> bool {
        self.seen.contains(key)
    }
    fn mark(&self) -> usize {
        self.undo.len()
    }
    fn rollback(&mut self, mark: usize) {
        while self.undo.len() > mark {
            let k = self.undo.pop().expect("undo nonempty");
            self.seen.remove(&k);
        }
    }
    fn clear(&mut self) {
        self.seen.clear();
        self.undo.clear();
    }
}

/// 只读，所有路径共享同一张表，避免复制其中的整棵表达式树。
struct RebuildCtx<'a> {
    /// 正在重建的 SSA 函数: 块表 / block_order / span 等只读信息
    func: &'a Function,
    /// 支配树 (块名 → 支配它的块名集合): 回边与循环识别用, 只读
    doms: &'a Dominators,
    /// 反向支配（直接后支配者），**每个函数算一次**。
    ///
    /// 旧代码在每个 `Terminator::Branch` / `Stmt::SwitchTable` 的发射点上各自调
    /// `compute_ipdoms(func)`：那是一次完整的 Cooper–Harvey–Kennedy 迭代，O(B·E)。
    /// 于是一个 600 层 `if` 阶梯（1802 块）要算 600 遍 ⇒ -O2 实测 **82 s**（其中
    /// SSA 各 pass 合计只 ~1.1 s）。这不是「某个 pass 慢」，是把一次 O(B·E) 的分析
    /// 放在了 O(B) 个发射点里。算一次、随上下文传下去。
    ipdom: &'a HashMap<String, String>,
    /// SSA 变量名 → 可内联表达式 (`None` = 已定义但不可内联), 只读
    subst: &'a SsaMap<Option<Expr>>,
    /// 零使用但有副作用的合成临时值：只发表达式语句，不赋给局部、不声明局部。
    discard_result: &'a SsaMap<()>,
    /// 已整体发射过的块; 仅直线条带区 (`loop_ctx.is_none()`) 生效
    visited: &'a mut ScopedVisited,
    /// SSA 变量名 → 当前活跃的 SSA 版本, 随 phi / 指令赋值推进
    env: &'a mut SsaMap<SsaVar>,
    /// 每个函数算一次的循环头集合（替代每块 is_cycle_entry 的 O(B²) 扫描）
    cycle_headers: &'a HashSet<String>,
    /// 每个函数算一次的前驱计数（替代每 Branch 的 predecessor_counts）
    pred_counts: &'a HashMap<String, usize>,
    /// 块名 -> id（visited 用紧凑 Copy key，避免每条分支复制 String 集合）
    block_ids: &'a HashMap<String, u32>,
    /// 本层的**硬停止点**: 重建走到这个块就立即返回, 由调用方在结构语句之后
    /// 统一发一次。
    ///
    /// 与 `stop_at` 分开的理由: `stop_at` 只在直线条带区生效
    /// (`loop_ctx.is_none()`, 见 `rebuild_bb` 开头), 而这里要管的是**循环体内**的
    /// `switch`。D(xgcc hang): `gcc.cc::process_command` 里
    /// `for (...) { switch (...) { case OPT_c: have_c = 1; break; } if (have_c) break; }`
    /// 的 case 臂沿 `Jump` 把**switch 之后的续体**内联进了 case 体 ——
    /// 续体里的 `break` 属于外层 `for`, 嵌进 case 体后改绑到 `switch`, 循环永不
    /// 退出 (dcc 编出的 xgcc 带任意输入文件即死循环)。
    /// case 臂重建时把「switch 的汇聚块」挂在 `hard_stop` 上: 各臂在这里收尾并补
    /// `Stmt::Break`, 续体由本层在 `Stmt::Switch` 之后发一次, `break` 的词法归属
    /// 因此与源码一致。
    hard_stop: Option<String>,
}

impl<'a> RebuildCtx<'a> {
    fn id_of(&self, name: &str) -> u32 {
        self.block_ids.get(name).copied().unwrap_or(u32::MAX)
    }
    fn key_block(&self, name: &str) -> VisitedKey {
        VisitedKey::Block(self.id_of(name))
    }
    fn key_eh(&self, name: &str) -> VisitedKey {
        VisitedKey::EhLabel(self.id_of(name))
    }
    fn key_dispatch(&self, name: &str) -> VisitedKey {
        VisitedKey::DispatchLabel(self.id_of(name))
    }
}

/// 重建后的 case 体是否已经自己终止 (return/break/continue/goto)。
///
/// `Terminator::Jump(switch_end)` 在 `rebuild_bb` 里只是**递归内联**后继块的语句,
/// 不产出任何 `Stmt::Break`; switch_end 为空 (void 函数、switch 后无语句) 时整条
/// case 就落空, 重建出的 `Stmt::Switch` 各臂静默贯穿 —— 实测 GCC
/// `diagnostic_context::set_text_art_charset` 的每个 case 都落进 default 的
/// `gcc_unreachable()`。这里按重建产物的最后一条语句判终止, 未终止就补一条
/// `break`, 与源码里显式 break 的语义一致; 已经 return/break/goto 的臂不受影响。
fn switch_case_needs_break(items: &[BlockItem]) -> bool {
    let Some(BlockItem::Stmt(stmt)) = items.last() else {
        return true;
    };
    match stmt {
        Stmt::Return { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. } => false,
        Stmt::Block { b, .. } => switch_case_needs_break(&b.items),
        _ => true,
    }
}

/// 把属于**本层 while 循环**的 `Break` 改成 `goto label`（嵌套循环/switch 里的
/// break 保持不动）。循环头是 `SwitchTable` 时，重建出的 case 体嵌在
/// `Stmt::Switch` 里：C 的 `break` 会绑到 switch 只会跳出 switch 而不是 while，
/// 导致退化成死循环；循环出口必须用 goto 绕开 switch 的 break 绑定。
fn rewrite_loop_break_to_goto(items: &mut [BlockItem], label: &str) {
    fn stmt(s: &mut Stmt, label: &str) {
        match s {
            Stmt::Break { span, .. } => {
                *s = Stmt::Goto {
                    target: crate::ast::Ident {
                        name: label.to_string().into(),
                        span: span.clone(),
                    },
                    span: span.clone(),
                };
            },
            Stmt::If { then_, else_, .. } => {
                stmt(then_, label);
                if let Some(e) = else_ {
                    stmt(e, label);
                }
            },
            Stmt::Block { b, .. } => rewrite_loop_break_to_goto(&mut b.items, label),
            Stmt::Label { stmt: inner, .. } => stmt(inner, label),
            // 嵌套的循环/switch 自己拥有 break 绑定。
            Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } | Stmt::Switch { .. } => {},
            _ => {},
        }
    }
    for it in items {
        if let BlockItem::Stmt(s) = it {
            stmt(s, label);
        }
    }
}

/// 在 SSA-CFG 区域模型下，把短路/三元 diamond 折叠成结构化条件赋值。
///
/// `pre` 块已由调用方先发完普通指令，这里只负责 Branch 及其后两臂：
/// * `&&`/`||`：只发一条 `if (cond) { <rhs 子区域> }`（`||` 按真实分支极性取反）；
/// * `?:`：发 `if (cond) { <then> } else { <else> }`；
/// 两臂都以 `join` 为 `stop_at`，因此不会把 join 后的代码按路径复制；join 由
/// 调用方在区域后只发一次。
fn emit_cond_region(
    region: &crate::ssa::ir::CondRegion,
    pre_bb: &str,
    pre_term: &Terminator,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
    loop_ctx: Option<(&str, &HashSet<String>)>,
) -> bool {
    let Terminator::Branch { cond, t, f } = pre_term else {
        return false;
    };
    if !cx.func.blocks.contains_key(&region.join)
        || !cx.func.blocks.contains_key(&region.rhs_or_then)
    {
        return false;
    }
    let func = cx.func;
    let doms = cx.doms;
    let subst = cx.subst;
    let cond_e = resolve_operand(cond, cx.env, subst, func);
    match region.kind {
        crate::ssa::ir::CondRegionKind::Cond => {
            let Some(else_entry) = region.else_entry.as_deref() else {
                return false;
            };
            if !cx.func.blocks.contains_key(else_entry) {
                return false;
            }
            // 只按真实入口识别，避免 pass 改写边后的错配。
            let then_t = if t == &region.rhs_or_then {
                t.as_str()
            } else if f == &region.rhs_or_then {
                f.as_str()
            } else {
                return false;
            };
            let else_t = if t == else_entry {
                t.as_str()
            } else if f == else_entry {
                f.as_str()
            } else {
                return false;
            };
            let mut then_items = Vec::new();
            let env_mark = cx.env.scope_enter();
            emit_phi_copies(func, subst, cx.env, pre_bb, then_t, &mut then_items);
            rebuild_bb(
                then_t,
                &mut RebuildCtx {
                    func,
                    doms,
                    ipdom: cx.ipdom,
                    cycle_headers: cx.cycle_headers,
                    pred_counts: cx.pred_counts,
                    block_ids: cx.block_ids,
                    subst,
                    discard_result: cx.discard_result,
                    visited: &mut *cx.visited,
                    env: &mut *cx.env,
                    hard_stop: cx.hard_stop.clone(),
                },
                &mut then_items,
                loop_ctx,
                Some(region.join.as_str()),
            );
            cx.env.scope_leave(env_mark);
            let mut else_items = Vec::new();
            let env_mark = cx.env.scope_enter();
            emit_phi_copies(func, subst, cx.env, pre_bb, else_t, &mut else_items);
            rebuild_bb(
                else_t,
                &mut RebuildCtx {
                    func,
                    doms,
                    ipdom: cx.ipdom,
                    cycle_headers: cx.cycle_headers,
                    pred_counts: cx.pred_counts,
                    block_ids: cx.block_ids,
                    subst,
                    discard_result: cx.discard_result,
                    visited: &mut *cx.visited,
                    env: &mut *cx.env,
                    hard_stop: cx.hard_stop.clone(),
                },
                &mut else_items,
                loop_ctx,
                Some(region.join.as_str()),
            );
            cx.env.scope_leave(env_mark);
            out.push(BlockItem::Stmt(Stmt::If {
                cond: cond_e,
                then_: Box::new(Stmt::Block {
                    b: Block {
                        items: then_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                else_: if else_items.is_empty() {
                    None
                } else {
                    Some(Box::new(Stmt::Block {
                        b: Block {
                            items: else_items,
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    }))
                },
                span: func.span.clone(),
            }));
            true
        },
        crate::ssa::ir::CondRegionKind::AndAnd | crate::ssa::ir::CondRegionKind::OrOr => {
            let (rhs_on_true, join_ok) = if t == &region.rhs_or_then && f == &region.join {
                (true, true)
            } else if f == &region.rhs_or_then && t == &region.join {
                (false, true)
            } else {
                (false, false)
            };
            if !join_ok {
                return false;
            }
            let arm_cond = if rhs_on_true {
                cond_e
            } else {
                Expr::Unary {
                    op: crate::ast::UnOp::Not,
                    e: Box::new(cond_e),
                    span: func.span.clone(),
                    ty: Type::Int,
                }
            };
            let mut arm_items = Vec::new();
            let env_mark = cx.env.scope_enter();
            emit_phi_copies(func, subst, cx.env, pre_bb, &region.rhs_or_then, &mut arm_items);
            rebuild_bb(
                &region.rhs_or_then,
                &mut RebuildCtx {
                    func,
                    doms,
                    ipdom: cx.ipdom,
                    cycle_headers: cx.cycle_headers,
                    pred_counts: cx.pred_counts,
                    block_ids: cx.block_ids,
                    subst,
                    discard_result: cx.discard_result,
                    visited: &mut *cx.visited,
                    env: &mut *cx.env,
                    hard_stop: cx.hard_stop.clone(),
                },
                &mut arm_items,
                loop_ctx,
                Some(region.join.as_str()),
            );
            cx.env.scope_leave(env_mark);
            out.push(BlockItem::Stmt(Stmt::If {
                cond: arm_cond,
                then_: Box::new(Stmt::Block {
                    b: Block {
                        items: arm_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                else_: None,
                span: func.span.clone(),
            }));
            true
        },
    }
}

fn rebuild_bb(
    bb_name: &str,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
    loop_ctx: Option<(&str, &HashSet<String>)>,
    // 直线条带区里的**汇聚点**: 走到它就立即返回, 由调用方 (产生分支的那个
    // `Terminator::Branch`) 在 If **之后**发射一次。仅在 `loop_ctx.is_none()`
    // 时有意义 (循环体内两条路径本来各自以 continue/break 结束)。
    stop_at: Option<&str>,
) {
    // 从上下文取出只读视角: 都是 Copy 的共享引用, 取出后与 `cx` 的可变借用
    // 互不冲突 (就地派生子上下文时仍可继续使用)。
    let func = cx.func;
    let doms = cx.doms;
    let subst = cx.subst;
    // 步数闸门（见 `DEFAULT_REBUILD_STEPS`）：一旦作废就逐层立即返回，重建结果由调用方丢弃。
    if account_rebuild_step() {
        return;
    }
    // 硬停止点 (见 [`RebuildCtx::hard_stop`]): 本层只管到它之前, 它本身由调用方在
    // 结构语句 (switch) 之后发一次。位置在任何发射之前, 且**不看** `loop_ctx` ——
    // 这正是它与 `stop_at` 的分工。
    if cx.hard_stop.as_deref() == Some(bb_name) {
        return;
    }
    // C++ 零成本异常：落地垫块**不得被结构化重建消费**。它只由 unwinder 按 `.text`
    // 地址区间、以及其他块的 `goto` 进入，正文与标签由 `rebuild_eh_blocks` 在主体之后
    // 统一发一次。这里沿正常控制流递归进来就会把本块记进 `visited`，于是尾巴跳过发射
    // —— 「语句已发射」被当成「标签已发射」，其他回入点的 `goto` 全部悬空（实测
    // `eh_loop_and_scope_exit.cpp`：`.Ll_main_eh_resume.8` 被 3 条 `goto` 引用却零个定义，
    // 链接前 E1102）。正确发法：此处只发 `goto`，正文留给尾巴。
    //
    // 位置必须在下面那个 `visited.insert` **之前** —— 那个 insert 就是「已发射」的唯一
    // 真源，在它后面拦等于先记账再拦，尾巴照样不发（本轮实测过：插在 `blocks.get` 之后
    // 仍然 E1102）。
    if func.eh_unwind_blocks.iter().any(|p| p == bb_name) {
        out.push(BlockItem::Stmt(Stmt::Goto {
            target: crate::ast::Ident {
                name: bb_name.to_string().into(),
                span: func.span.clone(),
            },
            span: func.span.clone(),
        }));
        return;
    }
    if let Some(s) = stop_at {
        if bb_name == s {
            return;
        }
    }
    // In loop-internal mode, we rebuild blocks per-path so that join points
    // (e.g. for_inc reached from both branches of an if) are not skipped.
    // Each *straight-line* path in a structured loop ends with continue or
    // break; a nested loop header reached inside the body is a cycle entry
    // whose back edge would otherwise be followed as a normal edge and
    // recurse forever (header -> body -> latch -> header -> ...). That case
    // is converged by the `is_cycle_entry` branch below (nested
    // `rebuild_cycle`), which is also why the check must run in loop-internal
    // mode, not only at top level.
    if loop_ctx.is_none() {
        // 根因修复: 以前这里直接把汇聚块内联进**第一条**被重建的路径
        // (`Jump(join)` 递归下去) 并用共享的 `visited` 把它标记成已处理,
        // 于是另一条路径重建时它返回空 (`else_: None`), If **之后**的所有
        // 语句只会在条件为真时执行 —— 静默错值/跳初始化后的全部代码.
        // 典型现场: `if (__cxa_guard_acquire(g)) { init; release; } 后续代码`
        // 使函数局部 static 只在首次调用时执行函数体 (其余调用直接返回),
        // `if (c) {...} ...` 同理 (C 路径不受影响, 它不走这个重建)。
        if let Some(s) = stop_at {
            if bb_name == s {
                return;
            }
        }
        if !cx.visited.insert(cx.key_block(bb_name)) {
            // 「本块已被另一条臂展开」不等于「本臂不再需要它」。旧代码在这里一律返回空,
            // 于是兄弟臂跳过本块的全部语句 —— `Ret` 终结块丢的就是**返回值本身**（实测
            // else-if 阶梯 `if(c){if(..){..}else return 11;} else {if(..){*o=7;} else return 11;}`
            // else 臂在 -O2 下丢掉尾部 `return 0`，%rax 留着上一次给 `*o` 的赋值当返回值;
            // SQLite `btreeInitPage` 因此对内部页返回 11 = 「database disk image is malformed」）。
            // `join` 检测（`branch_join`）本该让两条臂都在汇聚块前停下、由外层发一次，但它对
            // 「两臂自己都是分支」的阶梯给不出候选（`walk_to_join` 只沿 Jump 直链走，而早退的
            // `Ret` 臂使 `from` 的真实后支配者只剩 EXIT 占位）⇒ 走到这里。
            // `Ret` 块没有后继，重复展开的代价有界（每条路径至多一份），所以照常展开；
            // 块里带原始局部声明时不展开（同一栈槽会被声明两次），留给上面的 `stop_at` 机制。
            let re_expand = func.blocks.get(bb_name).is_some_and(|b| {
                matches!(b.term, Terminator::Ret { .. })
                    && !b
                        .insts
                        .iter()
                        .any(|i| matches!(i.kind, InstKind::PreservedDecl { .. }))
            });
            if !re_expand {
                return;
            }
        }
    }
    let bb = match func.blocks.get(bb_name) {
        Some(b) => b,
        None => return,
    };
    // In loop-internal mode, reaching the loop header means continue.
    if let Some((lh, body_set)) = loop_ctx {
        if bb_name == lh {
            out.push(BlockItem::Stmt(Stmt::Continue {
                span: func.span.clone(),
            }));
            return;
        }
        // D321: 该块是当前循环头 `lh` 的**祖先** (支配 `lh`) 且不在本循环体内 ⇒
        // 控制流已跳出本循环、回到外层循环体 (无出口 `for(;;)` + 内层循环时,
        // 出口边会被 `loop_exit_plan` 折叠回外层循环体入口)。旧代码继续递归展开
        // 这个祖先块, 于是重新进入外层循环体、再次抵达本循环头 ⇒ 续体环 /
        // 指数路径展开, 产出 GB 级 AST 并 OOM (E1137)。正确语义是跳出本循环
        // (`Break`) 把控制交还外层循环; 正常 break 续体是 `lh` 的后代 (被 `lh`
        // 支配), 不在 `doms[lh]` 里, 不受影响。
        if !body_set.contains(bb_name) && doms.dominates(bb_name, lh) {
            if loop_dbg_enabled() {
                eprintln!("[loopdbg] ancestor block -> break: {bb_name} inner_lh={lh}");
            }
            out.push(BlockItem::Stmt(Stmt::Break {
                span: func.span.clone(),
            }));
            return;
        }
    }
    // Detect if this block is a cycle entry (target of a back edge).
    // If so, emit a while loop to represent the cyclic CFG.
    //
    // 这一检查在循环体内同样必须做: 到达当前循环 header 的路径在上面的
    // `bb_name == lh` 分支已经变成 `continue` 提前返回, 所以循环内模式走到
    // 这里的块若仍是回边目标, 它必然是**嵌套内层循环**的 header。以前只在
    // `loop_ctx.is_none()` 时识别环, 内层回边 (latch -> inner header) 被当作
    // 普通边继续递归展开, `header -> body -> latch -> header -> ...` 无限互
    // 递归 —— C++ 后端任意两层 for/while 嵌套都栈溢出 (根因修复)。
    // C++ 零成本 EH: 落地垫 / catch 区用 `goto` 回入正常规块, 这些块因此必须留下标签。
    //
    // 标签挂在**空块**上: 后端发射 `label:` 后紧跟空块不产生任何指令, 所以正常
    // 执行流照常落到本块的第一条语句, `goto label` 也恰好落到同一位置 —— 两者
    // 共用同一个入口点, 不需要把整个块的内容包进一层嵌套 (那会改变块内变量的
    // 作用域)。
    //
    // 重复标签 = 汇编器错误, 所以单独用一个带命名空间前缀的 `visited` key 记录
    // 「已贴过标签」, 而不是只处理直线条带区:
    //   * 直线条带区本来就由上面的 `visited` 保证每个块只展开一次, 于是这里也只会
    //     贴一次标签。
    //   * 循环体内 (`loop_ctx.is_some()`) 由 `rebuild_cycle` 按**路径**分别重建 ——
    //     这是为了让循环里的汇聚点不被某条路径吃掉, 代价是同一个汇聚块会被展开多次。
    //     以前只在这种模式下不贴标签, 于是「循环体内的 try 正常走完」的回入点成为
    //     悬空 `goto` (链接期 undefined reference)。现在按第一次贴标签并就地展开,
    //     后续路径改成 `goto label`: 两条路径本就是同一个汇聚块, 落到同一份后续代码
    //     正是它们应有的语义。
    //
    // 本检查必须在 `is_cycle_entry` 之前: 回入点恰好是循环头 (如 `while (true)` 里
    // 最后一句是 try) 时, 标签仍要发在循环之前, `goto` 才能正确重入循环。
    let dispatch_join_label = DISPATCH_JOINS.with(|s| s.borrow().contains(&cx.id_of(bb_name)));
    if func.is_forced_label(bb_name) || dispatch_join_label {
        let label_key = cx.key_eh(bb_name);
        if cx.visited.insert(label_key) {
            out.push(BlockItem::Stmt(Stmt::Label {
                name: crate::ast::Ident {
                    name: bb_name.to_string().into(),
                    span: func.span.clone(),
                },
                stmt: Box::new(Stmt::Block {
                    b: Block {
                        items: Vec::new(),
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                span: func.span.clone(),
            }));
        } else if loop_ctx.is_some() {
            out.push(BlockItem::Stmt(Stmt::Goto {
                target: crate::ast::Ident {
                    name: bb_name.to_string().into(),
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            }));
            return;
        }
    }
    if cx.cycle_headers.contains(bb_name) {
        if loop_dbg_enabled() {
            eprintln!(
                "[loopdbg] enter-cycle {bb_name} stop_at={stop_at:?} outer_loop={:?}",
                loop_ctx.map(|(h, _)| h)
            );
        }
        rebuild_cycle(bb_name, cx, out, stop_at, loop_ctx);
        return;
    }
    // 0. phi 处理: 将前驱的 SSA 值映射到 phi dest 的基础名
    for phi in &bb.phis {
        // SSA pass（尤其 Cast/拷贝传播）可以把 phi 的某条入边换成**另一个基名**
        // 的值（本轮的显式条件 CFG 就常见：`dcc_sc = phi(dcc_sc, call_tmp)`）。
        // 这时结构化重建不能只把 dest 映射到第一条入边：另一条路径写的是别的
        // 局部。边的拷贝由 `emit_phi_copies` 在 Jump/Branch 发射点补上，这里把
        // 读取指向 dest 自己的基名。
        if phi_has_mixed_sources(func, phi) {
            cx.env.insert(&phi.dest, phi.dest.clone());
            continue;
        }
        for (src, pred) in &phi.incoming {
            if pred == bb_name || cx.env.contains_key(&phi.dest) {
                cx.env.insert(&phi.dest, src.clone());
            }
        }
        if let Some((src, _)) = phi.incoming.first() {
            cx.env.insert(&phi.dest, src.clone());
        }
    }
    // 1. 翻译指令为 AST 赋值语句
    for inst in &bb.insts {
        // 跳过 SSA pass 插入的 hint/metadata 指令
        if is_pass_hint_inst(&inst.kind) {
            continue;
        }
        push_inst_stmt(inst, bb_name, cx, out);
    }
    // 2. 翻译 terminator -> AST 后, 继续后继
    match &bb.term {
        Terminator::Ret { val } => {
            let e = val
                .as_ref()
                .map(|o| resolve_operand(o, cx.env, subst, func));
            out.push(BlockItem::Stmt(Stmt::Return {
                val: e,
                span: func.span.clone(),
            }));
        },
        Terminator::Jump(t) => {
            // 结构化重建把目标块内联进来，phi 的边拷贝必须在**跳转前**发。
            // `emit_phi_copies` 对同基名的边是 no-op，因此正常 if/循环的产物不变；
            // 只有 pass 把入边换成别的基名（见 `phi_has_mixed_sources`）时才多一条赋值。
            emit_phi_copies(func, subst, cx.env, bb_name, t, out);
            if let Some((lh, body_set)) = loop_ctx {
                if t == lh {
                    out.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                } else if body_set.contains(t) {
                    rebuild_bb(t, cx, out, loop_ctx, stop_at);
                } else if matches!(
                    loop_exit_owner(t, func, lh, body_set, doms),
                    LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge
                ) {
                    // 出口边守卫 (5 个发射点的唯一真源, 见 [`loop_exit_owner`]):
                    // 体内 `return` 块与「先做事再跳出循环」的 break 路径块都在**到达边**
                    // 展开成对应语句; 续体 (`Continuation`) 与无路可发的保守回退
                    // (`Unsupported`) 只发 `break`, 由 `rebuild_cycle` 在循环之后发一次。
                    rebuild_bb(t, cx, out, loop_ctx, stop_at);
                } else {
                    out.push(BlockItem::Stmt(Stmt::Break {
                        span: func.span.clone(),
                    }));
                }
            } else {
                rebuild_bb(t, cx, out, loop_ctx, stop_at);
            }
        },
        Terminator::Branch { cond, t, f } => {
            // SSA-CFG 区域模型：短路/三元 diamond 直接折叠成结构化条件赋值，
            // 不进入下方通用的 branch_join/路径展开逻辑。
            if let Some(region) = func.cond_regions.iter().find(|r| r.pre == bb_name).cloned() {
                if emit_cond_region(&region, bb_name, &bb.term, cx, out, loop_ctx) {
                    if Some(region.join.as_str()) != stop_at {
                        rebuild_bb(&region.join, cx, out, loop_ctx, stop_at);
                    }
                    return;
                }
            }
            // 两条路径的**公共汇聚点** (沿「唯一前驱 + 无条件跳转」链向前走的
            // 第一个多入边块)。发现后: 两条路径都走到它即返回, If 之后把它作为
            // 续体发射一次 —— 否则它会被内联进第一条路径, 另一条路径直接跳过
            // (见函数开头 `stop_at` 处的根因说明)。
            //
            // 循环体内也要找局部汇聚点（loop-local merge）：`for(){ if (c) A;
            // else B; tail(); }` 的两条臂必须停在 `tail` 之前，If 之后只发一份
            // 循环尾巴；旧行为只在直线条带区找 join，循环体内每条臂都把
            // continue/exit 尾巴各复制一份。只接受仍在当前循环体内（不含循环头）
            // 的汇聚点，跳循环外的出口仍由 `loop_exit_plan` / Break 管。
            let join = {
                let bj = branch_join_with_preds(bb_name, t, f, func, cx.ipdom, cx.pred_counts);
                let raw = if bj.as_deref().is_some_and(|j| func.blocks.contains_key(j)) {
                    bj
                } else {
                    // 虚拟后支配者占位名 (`compute_ipdoms` 的 `\u{1}[postdom-exit]`) 不是块:
                    // 拿它当汇聚点会让两条路径都**不发**汇聚块, 而 If 之后的发射又因
                    // 块不存在而空转 —— 体内有 `return` 时 (一条路径不经过任何后续块就出
                    // 函数) `from` 根本没有后支配者, 正是这种形态。此时先试「循环入口边」
                    // 那种汇聚点 (见 [`loop_entry_join`]), 再把原来的值留作兼容回退。
                    loop_entry_join(t, f, func, doms, cx.cycle_headers).or(bj)
                };
                // **口径对齐** (实测新查出的根因): 汇聚点必须与循环续体走同一条
                // 折叠链。`branch_join` 给的是**未折叠**的汇聚块 (如 `for.end`: 零语句桩,
                // `Jump if.end`), 而续体由 `loop_exit_plan` 给的是**折叠后**的块 (`if.end`)。
                // 两者不等时 `path_stop` 就管不住循环尾部那次续体发射: 续体被内联进**第一
                // 个**到达它的臂, 兄弟臂因共享 `visited` 拿到空 (实测 -O2 下
                // `if(k==1){for(...)}else{while(k-->0)...}` 的 else 臂丢掉整个累加并落到
                // 函数尾部返回 0)。折叠条件与 [`resolve_loop_exit_stub`] 完全同一套。
                raw.filter(|j| func.blocks.contains_key(j.as_str()) && j.as_str() != bb_name)
                    .map(|j| fold_join(&j, func, stop_at))
                    .filter(|j| match loop_ctx {
                        Some((_, body_set)) => body_set.contains(j),
                        None => true,
                    })
            };
            // 停止点必须取「先遇到的那个」。本层给出的 `join` 不一定比外层 `stop_at`
            // 更近: 若外层停止点在上游 (`stop_at` 可达 `join`)，臂在到达 `join` 之前
            // 一定先经过它，必须停在那里把控制交回外层。旧写法 `join.or(stop_at)` 让
            // 内层 join 无条件覆盖外层停止点，于是内层臂把外层续体内联进自己这一支，
            // 兄弟臂再因 `visited` 拿空 —— 实测 `if(c){if(d)return;f(1);}f(2);` 中
            // c==false 路径整体丢掉 f(2)（xgcc `end_going_arg` 的 `store_arg` 即此）。
            let path_stop = match (join.as_deref(), stop_at) {
                (Some(j), Some(s)) if j != s => {
                    // 循环回边让「stop_at 可达 join」双向成立：for.step 经回边
                    // 能到循环体里的任何块，但这不代表它是 join 的上游。双向
                    // 可达时取更近的 join，否则两条臂会一路发过 join，外层
                    // 再发一次同一段循环尾（SQLite 条件短路重试在 DELETE 上
                    // 因此把 VdbeAddOp3 发成三份、索引删错）。
                    let s_to_j = can_reach_block(s, j, func);
                    let j_to_s = can_reach_block(j, s, func);
                    if s_to_j && !j_to_s {
                        Some(s)
                    } else {
                        Some(j)
                    }
                },
                (Some(j), _) => Some(j),
                (None, s) => s,
            };
            if loop_dbg_enabled() {
                eprintln!(
                    "[loopdbg] branch bb={bb_name} t={t} f={f} join={join:?} stop_at={stop_at:?} outer_loop={:?}",
                    loop_ctx.map(|(h, _)| h)
                );
            }
            let cond_e = resolve_operand(cond, cx.env, subst, func);
            let mut then_items: Vec<BlockItem> = Vec::new();
            let env_mark_then = cx.env.scope_enter();
            emit_phi_copies(func, subst, cx.env, bb_name, t, &mut then_items);
            match loop_ctx {
                Some((lh, _)) if t == lh => {
                    then_items.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                },
                Some((lh, body_set)) if !body_set.contains(t) => {
                    if matches!(
                        loop_exit_owner(t, func, lh, body_set, doms),
                        LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge
                    ) {
                        rebuild_bb(
                            t,
                            &mut RebuildCtx {
                                func,
                                doms,
                                ipdom: cx.ipdom,
                                cycle_headers: cx.cycle_headers,
                                pred_counts: cx.pred_counts,
                                block_ids: cx.block_ids,
                                subst,
                                discard_result: cx.discard_result,
                                visited: &mut *cx.visited,
                                env: &mut *cx.env,
                                hard_stop: cx.hard_stop.clone(),
                            },
                            &mut then_items,
                            loop_ctx,
                            path_stop,
                        );
                    } else {
                        then_items.push(BlockItem::Stmt(Stmt::Break {
                            span: func.span.clone(),
                        }));
                    }
                },
                _ => {
                    rebuild_bb(
                        t,
                        &mut RebuildCtx {
                            func,
                            doms,
                            ipdom: cx.ipdom,
                            cycle_headers: cx.cycle_headers,
                            pred_counts: cx.pred_counts,
                            block_ids: cx.block_ids,
                            subst,
                            discard_result: cx.discard_result,
                            visited: &mut *cx.visited,
                            env: &mut *cx.env,
                            hard_stop: cx.hard_stop.clone(),
                        },
                        &mut then_items,
                        loop_ctx,
                        path_stop,
                    );
                },
            }
            cx.env.scope_leave(env_mark_then);
            let mut else_items: Vec<BlockItem> = Vec::new();
            let env_mark_else = cx.env.scope_enter();
            emit_phi_copies(func, subst, cx.env, bb_name, f, &mut else_items);
            match loop_ctx {
                Some((lh, _)) if f == lh => {
                    else_items.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                },
                Some((lh, body_set)) if !body_set.contains(f) => {
                    if matches!(
                        loop_exit_owner(f, func, lh, body_set, doms),
                        LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge
                    ) {
                        rebuild_bb(
                            f,
                            &mut RebuildCtx {
                                func,
                                doms,
                                ipdom: cx.ipdom,
                                cycle_headers: cx.cycle_headers,
                                pred_counts: cx.pred_counts,
                                block_ids: cx.block_ids,
                                subst,
                                discard_result: cx.discard_result,
                                visited: &mut *cx.visited,
                                env: &mut *cx.env,
                                hard_stop: cx.hard_stop.clone(),
                            },
                            &mut else_items,
                            loop_ctx,
                            path_stop,
                        );
                    } else {
                        else_items.push(BlockItem::Stmt(Stmt::Break {
                            span: func.span.clone(),
                        }));
                    }
                },
                _ => {
                    rebuild_bb(
                        f,
                        &mut RebuildCtx {
                            func,
                            doms,
                            ipdom: cx.ipdom,
                            cycle_headers: cx.cycle_headers,
                            pred_counts: cx.pred_counts,
                            block_ids: cx.block_ids,
                            subst,
                            discard_result: cx.discard_result,
                            visited: &mut *cx.visited,
                            env: &mut *cx.env,
                            hard_stop: cx.hard_stop.clone(),
                        },
                        &mut else_items,
                        loop_ctx,
                        path_stop,
                    );
                },
            }
            cx.env.scope_leave(env_mark_else);
            out.push(BlockItem::Stmt(Stmt::If {
                cond: cond_e,
                then_: Box::new(Stmt::Block {
                    b: Block {
                        items: then_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                else_: if else_items.is_empty() {
                    None
                } else {
                    Some(Box::new(Stmt::Block {
                        b: Block {
                            items: else_items,
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    }))
                },
                span: func.span.clone(),
            }));
            // 汇聚点作为 If **之后**的续体发射 (只发一次: `stop_at` 已经阻止任何
            // 一条路径把它内联进去)。若它就是外层区域的停止点, 则交给外层发射。
            if let Some(j) = join {
                if Some(j.as_str()) != stop_at {
                    rebuild_bb(&j, cx, out, loop_ctx, stop_at);
                }
            }
        },
        Terminator::Unreachable => {},
        // L3 dispatch-aware：把 `goto *表[下标]` 当作已知目标集的多路分支重建。
        // 与 SwitchTable 同一纪律：① 先发 `GotoIndirect` 原样交回运行期目标表达式；
        // ② 每个目标一块，带自己的 visited/env 副本（避免在汇聚点互相吃掉）；
        // ③ 汇聚块用 `hard_stop` 划界，只在全部目标之后发一次 —— 这正是平坦重建
        //    逐块展开做不到的那份紧凑（VdbeExec 186 目标 × M 活值的 phi 拷贝）。
        // 非本开关的路径保持原来的 debug_assert（analysis-only 闸门失效才会到这）。
        Terminator::Dispatch { target, targets } => {
            if !dispatch_struct_rebuild(func) {
                debug_assert!(false, "Dispatch 不应进入 SSA→AST 重建（analysis-only 闸门失效）");
                return;
            }
            out.push(BlockItem::Stmt(Stmt::GotoIndirect {
                expr: Box::new(resolve_operand(target, cx.env, subst, func)),
                span: func.span.clone(),
            }));
            // 汇聚块取后支配者，与 SwitchTable 的 switch_join 同一口径；循环体内只认
            // 仍在 body_set / 就是循环头的点，循环外退出边交给 rebuild_cycle 的出口计划。
            let dispatch_join: Option<String> = {
                let ipdom = cx.ipdom;
                ipdom.get(bb_name).cloned().filter(|j| {
                    j != bb_name
                        && func.blocks.contains_key(j.as_str())
                        && match loop_ctx {
                            Some((lh, body_set)) => j == lh || body_set.contains(j),
                            None => true,
                        }
                })
            };
            for t in targets {
                // 多个派发块可能共享同一批目标 label BB（本夹具就有两处 goto *）。
                // label 只能定义一次：第一次带正文发标签，后续只发 phi 拷贝 + Goto。
                let label_key = cx.key_dispatch(t);
                let already = !cx.visited.insert(label_key);
                let mut target_items: Vec<BlockItem> = Vec::new();
                let env_mark = cx.env.scope_enter();
                let vis_mark = cx.visited.mark();
                emit_phi_copies(func, subst, cx.env, bb_name, t, &mut target_items);
                if already {
                    out.extend(target_items);
                    out.push(BlockItem::Stmt(Stmt::Goto {
                        target: crate::ast::Ident {
                            name: t.clone().into(),
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    }));
                    cx.env.scope_leave(env_mark);
                    cx.visited.rollback(vis_mark);
                    continue;
                }
                if cx.hard_stop.as_deref() != Some(t.as_str()) {
                    rebuild_bb(
                        t,
                        &mut RebuildCtx {
                            func,
                            doms,
                            ipdom: cx.ipdom,
                            cycle_headers: cx.cycle_headers,
                            pred_counts: cx.pred_counts,
                            block_ids: cx.block_ids,
                            subst,
                            discard_result: cx.discard_result,
                            visited: &mut *cx.visited,
                            env: &mut *cx.env,
                            hard_stop: dispatch_join.clone(),
                        },
                        &mut target_items,
                        loop_ctx,
                        None,
                    );
                }
                cx.env.scope_leave(env_mark);
                cx.visited.rollback(vis_mark);
                // 目标正文在汇聚块处被 `hard_stop` 截住（Jump 的目标正是它 ⇒
                // rebuild_bb 第一行就返回，不发 Goto）。这里补一条显式跳转，否则
                // 各 case 顺序落到下一 label —— 实测所有输入都算成同一个分支。
                if switch_case_needs_break(&target_items) {
                    if let Some(j) = dispatch_join.as_deref() {
                        target_items.push(BlockItem::Stmt(Stmt::Goto {
                            target: crate::ast::Ident {
                                name: j.to_string().into(),
                                span: func.span.clone(),
                            },
                            span: func.span.clone(),
                        }));
                    }
                }
                out.push(BlockItem::Stmt(Stmt::Label {
                    name: crate::ast::Ident {
                        name: t.clone().into(),
                        span: func.span.clone(),
                    },
                    stmt: Box::new(Stmt::Block {
                        b: Block {
                            items: target_items,
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    }),
                    span: func.span.clone(),
                }));
            }
            if let Some(j) = dispatch_join {
                // 目标臂的 `Goto(j)` 必须有落点。汇聚块由外层结构 (if/loop) 发射，
                // 结构化重建平时把它内联进单一路径、不发标签 —— 登记到本集合后，
                // `rebuild_bb` 的强制标签门会保证它在被发时贴出 `Stmt::Label`。
                DISPATCH_JOINS.with(|s| s.borrow_mut().insert(cx.id_of(&j)));
                // 续体在目标标签之后发一次（与 `Stmt::Switch` 同一口径）；若它同时
                // 是本层停止点，交给外层发射。
                if Some(j.as_str()) != stop_at {
                    rebuild_bb(&j, cx, out, loop_ctx, stop_at);
                }
            }
        },
        Terminator::SwitchTable {
            idx,
            values,
            targets,
            default,
        } => {
            let idx_e = resolve_operand(idx, cx.env, subst, func);
            // 出口边发射点 (第 6 个, 本轮实测新发现): 旧代码对每个 case 目标与 default
            // **无条件**递归展开, 于是在「循环内 switch + case 落到循环外的合并块」上
            // 会把同一个续体**发两份** (一份在 case 体内, 一份在 `rebuild_cycle` 的循环
            // 之后), 而体内 `return` 块被当成续体时返回值又整个丢掉。现在与其余 5 个
            // 点走同一个 [`loop_exit_owner`] (判据与发射器的唯一真源)。
            let switch_edge_blocked = |target: &str| -> bool {
                match loop_ctx {
                    Some((lh, body_set)) => {
                        target != lh
                            && !body_set.contains(target)
                            && !matches!(
                                loop_exit_owner(target, func, lh, body_set, doms),
                                LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge
                            )
                    },
                    None => false,
                }
            };
            let mut cases = Vec::new();
            // D(xgcc hang): switch 各臂**不得**把 switch 之后的续体内联进 case 体。
            // 续体里的 `break` 属于外层循环 (或外层 switch); 嵌进本 switch 的 case 体
            // 之后词法归属就变了 —— 实测 `gcc.cc::process_command` 的
            // `for (...) { switch (...) { case OPT_c: have_c = 1; break; } if (have_c) break; }`
            // 被重建成 case 体里的 `break` => 循环永不退出 (dcc 版 xgcc 编任何文件都
            // 死循环)。汇聚块取后支配者 (与 [`branch_join`] 的第三条判据同源); 循环体内
            // 只认「仍在 body_set 里 / 就是循环头」的汇聚点 —— 循环外的退出边已由
            // `switch_edge_blocked` 交给 `rebuild_cycle` 的出口计划。
            let switch_join: Option<String> = {
                let ipdom = cx.ipdom;
                ipdom.get(bb_name).cloned().filter(|j| {
                    j != bb_name
                        && func.blocks.contains_key(j.as_str())
                        && match loop_ctx {
                            Some((lh, body_set)) => j == lh || body_set.contains(j),
                            None => true,
                        }
                })
            };
            // Each case branch rebuilds its path independently with its own
            // visited set, so that shared downstream blocks (e.g. switch_end)
            // are processed for each case rather than skipped on subsequent
            // cases due to the first case marking them visited.
            for (v, target) in values.iter().zip(targets.iter()) {
                let mut target_items: Vec<BlockItem> = Vec::new();
                let env_mark = cx.env.scope_enter();
                let vis_mark = cx.visited.mark();
                emit_phi_copies(func, subst, cx.env, bb_name, target, &mut target_items);
                // `None`: 每条 case 自带 visited 副本, 链上的多入边块在各条
                // case 路径里各自展开 (与旧行为一致), 因此不走 `stop_at` 机制。
                // 续体的边界由 `hard_stop` 划 (见 [`RebuildCtx::hard_stop`])。
                if switch_edge_blocked(target) {
                    target_items.push(BlockItem::Stmt(Stmt::Break {
                        span: func.span.clone(),
                    }));
                } else {
                    rebuild_bb(
                        target,
                        &mut RebuildCtx {
                            func,
                            doms,
                            ipdom: cx.ipdom,
                            cycle_headers: cx.cycle_headers,
                            pred_counts: cx.pred_counts,
                            block_ids: cx.block_ids,
                            subst,
                            discard_result: cx.discard_result,
                            visited: &mut *cx.visited,
                            env: &mut *cx.env,
                            hard_stop: switch_join.clone(),
                        },
                        &mut target_items,
                        loop_ctx,
                        None,
                    );
                }
                cx.env.scope_leave(env_mark);
                cx.visited.rollback(vis_mark);
                if switch_case_needs_break(&target_items) {
                    target_items.push(BlockItem::Stmt(Stmt::Break {
                        span: func.span.clone(),
                    }));
                }
                cases.push(Case {
                    val: Some(Expr::Int {
                        v: *v,
                        span: func.span.clone(),
                        ty: Type::Int,
                    }),
                    range_end: None,
                    body: Block {
                        items: target_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                });
            }
            // default case
            let mut def_items: Vec<BlockItem> = Vec::new();
            let env_mark = cx.env.scope_enter();
            let vis_mark = cx.visited.mark();
            emit_phi_copies(func, subst, cx.env, bb_name, default, &mut def_items);
            if switch_edge_blocked(default) {
                def_items.push(BlockItem::Stmt(Stmt::Break {
                    span: func.span.clone(),
                }));
            } else {
                rebuild_bb(
                    default,
                    &mut RebuildCtx {
                        func,
                        doms,
                        ipdom: cx.ipdom,
                        cycle_headers: cx.cycle_headers,
                        pred_counts: cx.pred_counts,
                        block_ids: cx.block_ids,
                        subst,
                        discard_result: cx.discard_result,
                        visited: &mut *cx.visited,
                        env: &mut *cx.env,
                        hard_stop: switch_join.clone(),
                    },
                    &mut def_items,
                    loop_ctx,
                    None,
                );
            }
            cx.env.scope_leave(env_mark);
            cx.visited.rollback(vis_mark);
            if switch_case_needs_break(&def_items) {
                def_items.push(BlockItem::Stmt(Stmt::Break {
                    span: func.span.clone(),
                }));
            }
            cases.push(Case {
                val: None,
                range_end: None,
                body: Block {
                    items: def_items,
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            });
            out.push(BlockItem::Stmt(Stmt::Switch {
                expr: idx_e,
                cases,
                prelude: vec![],
                span: func.span.clone(),
            }));
            // 续体在 `Stmt::Switch` **之后**发一次 —— 各臂一律在 `hard_stop` 处停下,
            // 因此续体里的 `break`/`continue` 词法归属仍是外层循环 (D(xgcc hang))。
            // 若它同时是本层的直线区停止点, 交给外层发, 与本函数 `If` 那一臂同一口径。
            if let Some(j) = switch_join {
                if Some(j.as_str()) != stop_at {
                    rebuild_bb(&j, cx, out, loop_ctx, stop_at);
                }
            }
        },
    }
}

/// Emit a while loop for a cyclic CFG region.
///
/// Strategy:
/// 1. Find the latch block (source of the back edge to header).
/// 2. Collect loop body blocks via reverse DFS from latch (not going through header).
/// 3. Header instructions are NOT emitted outside the loop; the loop condition
///    is resolved via `resolve_operand` which inlines temporary variables.
/// 4. Body blocks are emitted in order; back edges become `continue`, exits become `break`.
///
/// `outer_ctx` 是调用方所处的**外层**循环上下文 (`loop_ctx`, 顶层为 `None`):
/// 重建嵌套循环时, 循环出口的续体必须回到外层上下文 (外层循环体里的
/// 后继块仍要按外层循环展开, 落到外层 header 时发 `continue`), 而不是
/// 当作顶层直线条带。
fn rebuild_cycle(
    header: &str,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
    stop_at: Option<&str>,
    outer_ctx: Option<(&str, &HashSet<String>)>,
) {
    // 同 `rebuild_bb`: 只读视角取出为局部, 与下面的可变上下文互不借用。
    let func = cx.func;
    let doms = cx.doms;
    let subst = cx.subst;
    let header_bb = match func.blocks.get(header) {
        Some(b) => b,
        None => return,
    };
    // 路径展开闸门：总步数预算 + 可选的单头预算（`DCC_SSA_CYCLE_BUDGET`，默认不限）。
    // 超预算就停止展开并置「本次重建作废」，由 `run_ssa_passes` 丢弃结果并保留 AST 原形
    // （见 `DEFAULT_REBUILD_STEPS` 的实测读数与理由）。
    if account_rebuild_step() {
        return;
    }
    if account_cycle_expansion(cx.id_of(header)) > cycle_budget() {
        return;
    }
    // Mark header as visited so we don't re-enter it via rebuild_bb
    cx.visited.insert(cx.key_block(header));

    // Find all back edges that target the header (latch -> header).
    //
    // latch 与循环体由 [`loop_shape`] 给出 —— 与判据 `has_multi_exit_cycle` 共用**同一份**
    // 结构事实。两边各算一次就会因 `preds`/`succs` 缓存过期而看到不同的循环,
    // 那正是「判据放行但发射器无路可发」的另一半根源 (单 latch 会漏掉 continue 类
    // latch 所在的分支区域, 见 `find_loop_body_multi` 注释)。
    let (latches, body_incl_header) = match loop_shape_cached(func, header, doms) {
        Some(v) => v,
        // 找不到回边 —— 对 cycle entry 不该发生; 退化为按普通块重建 (与旧行为一致)。
        None => return,
    };
    let body_bbs_set: HashSet<String> = body_incl_header
        .iter()
        .filter(|b| b.as_str() != header)
        .cloned()
        .collect();
    // 出口所有权计划：续体唯一化 + 提升许可 + 5 个发射点共用的同一真源。
    let plan = loop_exit_plan_cached(func, header, &body_bbs_set, &latches, doms);

    // Handle header phi nodes: map phi dest to the entry (first incoming) version.
    // In the AST representation, there is only one variable per base name,
    // so SSA phi semantics are captured by mutable variable assignments in the body.
    for phi in &header_bb.phis {
        if let Some((entry_src, _)) = phi.incoming.first() {
            cx.env.insert(&phi.dest, entry_src.clone());
        }
    }

    // Determine loop condition from header's branch terminator.
    // For a while-loop, the header is the condition block and we extract
    // the condition expression.  For a do-while (header is a body block
    // whose terminator is a Jump), the condition lives inside the loop
    // body and is expressed as `if (!cond) break;`.
    //
    // 提取出 `cond_expr` 的形态会**整体丢弃**节点头块的普通指令 (见下方
    // `if cond_expr.is_none()`), 因为它的答案已按 `subst` 内联进条件表达式。
    // 只有当每条指令都确实「只是被内联掉的合成临时值」时这个丢弃才不丢语义:
    // 头块里写入**具名对象**的指令一旦被丢掉就是静默错值/死循环 ——
    // `while (k-- > 0) s += k;` 的 `k_2 = k_1 - 1` 正落在节点头, 丢掉后 `k`
    // 永不递减 (实测 -O2 忙等)。
    let header_insts_droppable = header_bb.insts.iter().all(|inst| {
        is_pass_hint_inst(&inst.kind)
            || inst
                .dest
                .as_ref()
                .is_some_and(|d| matches!(subst.get(d), Some(Some(_))))
    });
    let cond_expr_raw: Option<Expr> = match &header_bb.term {
        Terminator::Branch { cond, t, f } => {
            let t_in_body = body_bbs_set.contains(t);
            let f_in_body = body_bbs_set.contains(f);
            let t_back = is_back_edge(header, t, doms);
            let f_back = is_back_edge(header, f, doms);
            let t_continues = t_in_body || t_back;
            let f_continues = f_in_body || f_back;
            if t_continues && !f_continues {
                Some(resolve_operand(cond, cx.env, subst, func))
            } else if f_continues && !t_continues {
                // Negate condition
                let cond_e = resolve_operand(cond, cx.env, subst, func);
                Some(Expr::Unary {
                    op: crate::ast::UnOp::Not,
                    e: Box::new(cond_e),
                    span: func.span.clone(),
                    ty: Type::Int,
                })
            } else {
                None
            }
        },
        _ => None, // infinite loop or non-branch header (e.g. do-while)
    };
    // 循环头若是短路/三元区域入口：不能把头块 Branch 当普通 while 条件提升，
    // 而是把区域折叠成循环体顶部的结构化条件赋值前缀，再按 join 的真实条件
    // 决定进入/退出循环。
    let header_cond_region = func.cond_regions.iter().find(|r| r.pre == header).cloned();
    let cond_expr: Option<Expr> =
        if header_cond_region.is_none() && header_insts_droppable && plan.allow_header_lift {
            cond_expr_raw
        } else {
            None
        };

    // Determine loop body entry block(s) from header terminator.
    // For while-loop: header is cond block, body entry = the successor that's
    // inside the loop. For do-while/infinite: header is a body block, we start
    // recursing from it.
    //
    // 出口块集合**不再在这里手工收集**: 续体由 [`loop_exit_plan`] 唯一确定。
    // 旧做法 `exit_blocks.into_iter().next()` 把头块出边排最前, 而头块那条体外出边
    // 常常正好就是体内 `return` 块 ⇒ 循环之后发的是那条 `return`, 于是「出口边发射点
    // 缺守卫」与「续体取法随意」互相掩盖 (核心认识)。
    let mut body_entries: Vec<String> = Vec::new();
    match &header_bb.term {
        Terminator::Branch { t, f, .. } => {
            let t_in_body = body_bbs_set.contains(t);
            let f_in_body = body_bbs_set.contains(f);
            let t_back = is_back_edge(header, t, doms);
            let f_back = is_back_edge(header, f, doms);
            if t_in_body && !t_back {
                body_entries.push(t.clone());
            }
            if f_in_body && !f_back {
                body_entries.push(f.clone());
            }
        },
        Terminator::Jump(t) => {
            if body_bbs_set.contains(t) && !is_back_edge(header, t, doms) {
                body_entries.push(t.clone());
            }
        },
        Terminator::SwitchTable {
            targets, default, ..
        } => {
            for t in targets {
                if body_bbs_set.contains(t) && !is_back_edge(header, t, doms) {
                    body_entries.push(t.clone());
                }
            }
            if body_bbs_set.contains(default) && !is_back_edge(header, default, doms) {
                body_entries.push(default.clone());
            }
        },
        _ => {},
    }
    let exit_succ: Option<String> = plan.cont.clone();

    // Emit loop body using rebuild_bb in loop-internal mode.
    // Start with the header instructions if the header is a body block
    // (do-while, infinite loop). Then recurse from each body entry block;
    // rebuild_bb handles all control flow recursively, converting jumps to
    // the loop header into `continue` and jumps out of the loop into `break`.
    let mut body_items: Vec<BlockItem> = Vec::new();
    // header 自己就是一个**分支点**时 (无限循环 / 旋转后的 do-while 形态, 即
    // `cond_expr.is_none()`), 必须把它的 Branch 发成 `if (c) {…} else {…}`。
    // 旧做法是把 header 的两个 in-body 后继都归进 `body_entries` 再**顺序**展开 ——
    // 「选哪条边」的条件仍丢掉: `for (...) { if (i==1) continue; s+=i; }` 被重建为
    // 「先 i++ 再测 i<n」的两段直线代码, 循环第一圈就 return (实测 `cont(4)` 返回 0)。
    let mut branched_from_header = false;
    // 边是否还在循环内 (含头块自身 —— 回到头块就是 `continue`)。
    let side_in_loop = |target: &str| -> bool { target == header || body_bbs_set.contains(target) };
    // 出口边发射点 (5 个中的第 4/5 个): 旧做法在头块分支那里**直接发裸 `Stmt::Break`**,
    // 不过出口边守卫 —— 在「节点头本身就是分支点」的循环 (旋转后的 do-while /
    // 无限循环) 上体内 `return` 的返回值会被整个丢掉 (未修项 1)。现在与
    // `rebuild_bb` 那三处走同一个 [`loop_exit_owner`] (判据与发射器的唯一真源)。
    let expand_on_edge = |target: &str| -> bool {
        !side_in_loop(target)
            && matches!(
                loop_exit_owner(target, func, header, &body_bbs_set, doms),
                LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge
            )
    };
    // 循环头直接是 `SwitchTable`（`while (1) { switch (s) { ... } }` 旋转后
    // 的常态）：各 case 目标可能跳出循环，C 的 `break` 在 `switch` 内会绑到
    // switch 自身，所以这类出口走循环后的专属标签。
    let mut loop_break_label: Option<String> = None;
    if cond_expr.is_none() {
        for inst in &header_bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            emit_rebuild_inst(inst, &mut body_items, cx.env, subst, cx.discard_result, func);
        }
        if let Some(region) = header_cond_region.as_ref() {
            let lctx = Some((header, &body_bbs_set));
            if emit_cond_region(region, header, &header_bb.term, cx, &mut body_items, lctx) {
                if region.join == header {
                    body_items.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                } else {
                    rebuild_bb(&region.join, cx, &mut body_items, lctx, stop_at);
                }
                branched_from_header = true;
            }
        }
        if !branched_from_header {
            if let Terminator::Branch { cond, t, f } = &header_bb.term {
                let both_in_body = body_bbs_set.contains(t) && body_bbs_set.contains(f);
                let neither_is_header = t != header && f != header;
                // 头块指令不可丢弃时 (`while (k-- > 0)` 这种「条件里带自增」的形态)
                // 必须连 header 的 Branch 一起发成 `if (c) {…} else {…}`: 那种情况下
                // 退出判据无法被提到 `while (...)` 里 (提上去就要丢掉头块的写)。
                // 第三个触发条件 `!plan.allow_header_lift`: 提升被计划否掉时 (头块那条出口边
                // **不是**续体), 必须把 `Branch` 当语句发出去, 那条出口边才有发射点 —— 否则
                // 体内 `return` 随提升整个丢掉 (那 14 条错值的根因)。
                let has_exit_side = !(side_in_loop(t) && side_in_loop(f));
                if (both_in_body && neither_is_header)
                    || !header_insts_droppable
                    || (!plan.allow_header_lift && has_exit_side)
                {
                    branched_from_header = true;
                    let cond_e = resolve_operand(cond, cx.env, subst, func);
                    let mut then_items: Vec<BlockItem> = Vec::new();
                    let mut else_items: Vec<BlockItem> = Vec::new();
                    let lctx = Some((header, &body_bbs_set));
                    // `side_in_loop` 与 `expand_on_edge` 在这里的落点是同一段代码：
                    // 两者都是「把该后继就地展开进本分支」。
                    let then_env_mark = cx.env.scope_enter();
                    if side_in_loop(t) || expand_on_edge(t) {
                        rebuild_bb(
                            t,
                            &mut RebuildCtx {
                                func,
                                doms,
                                ipdom: cx.ipdom,
                                cycle_headers: cx.cycle_headers,
                                pred_counts: cx.pred_counts,
                                block_ids: cx.block_ids,
                                subst,
                                discard_result: cx.discard_result,
                                visited: &mut *cx.visited,
                                env: &mut *cx.env,
                                hard_stop: cx.hard_stop.clone(),
                            },
                            &mut then_items,
                            lctx,
                            stop_at,
                        );
                    } else {
                        then_items.push(BlockItem::Stmt(Stmt::Break {
                            span: func.span.clone(),
                        }));
                    }
                    cx.env.scope_leave(then_env_mark);
                    let else_env_mark = cx.env.scope_enter();
                    if side_in_loop(f) || expand_on_edge(f) {
                        rebuild_bb(
                            f,
                            &mut RebuildCtx {
                                func,
                                doms,
                                ipdom: cx.ipdom,
                                cycle_headers: cx.cycle_headers,
                                pred_counts: cx.pred_counts,
                                block_ids: cx.block_ids,
                                subst,
                                discard_result: cx.discard_result,
                                visited: &mut *cx.visited,
                                env: &mut *cx.env,
                                hard_stop: cx.hard_stop.clone(),
                            },
                            &mut else_items,
                            lctx,
                            stop_at,
                        );
                    } else {
                        else_items.push(BlockItem::Stmt(Stmt::Break {
                            span: func.span.clone(),
                        }));
                    }
                    cx.env.scope_leave(else_env_mark);
                    body_items.push(BlockItem::Stmt(Stmt::If {
                        cond: cond_e,
                        then_: Box::new(Stmt::Block {
                            b: Block {
                                items: then_items,
                                span: func.span.clone(),
                            },
                            span: func.span.clone(),
                        }),
                        else_: if else_items.is_empty() {
                            None
                        } else {
                            Some(Box::new(Stmt::Block {
                                b: Block {
                                    items: else_items,
                                    span: func.span.clone(),
                                },
                                span: func.span.clone(),
                            }))
                        },
                        span: func.span.clone(),
                    }));
                }
            } else if let Terminator::SwitchTable {
                idx,
                values,
                targets,
                default,
            } = &header_bb.term
            {
                // SwitchTable 作为循环头：必须真的发射分派，而不是把各目标
                // 顺序展开（旧行为会丢掉 selector 选择，所有 case 依次落入）。
                let idx_e = resolve_operand(idx, cx.env, subst, func);
                let lctx = Some((header, &body_bbs_set));
                // 分派后的公共续体（循环体内 switch 尾/步进块）：各 case 路径在
                // 这里收尾并 break 出 switch，续体在 switch 之后只发一次。否则每个
                // case 都会把循环尾巴整段内联一份（128 臂状态机 ≈ 256 份尾巴）。
                let switch_join: Option<String> = cx.ipdom.get(header).cloned().filter(|j| {
                    j != header
                        && func.blocks.contains_key(j.as_str())
                        && (j == header || body_bbs_set.contains(j))
                });
                let break_lbl = loop_break_label
                    .get_or_insert_with(|| {
                        let mut s = String::from("__dcc_lbreak_");
                        for ch in header.chars() {
                            if ch.is_ascii_alphanumeric() || ch == '_' {
                                s.push(ch);
                            } else {
                                s.push('_');
                            }
                        }
                        s
                    })
                    .clone();
                let emit_switch_target =
                    |target: &str, cx: &mut RebuildCtx<'_>, items: &mut Vec<BlockItem>| {
                        emit_phi_copies(func, subst, cx.env, header, target, items);
                        let in_loop = target == header || body_bbs_set.contains(target);
                        let owner = if in_loop {
                            None
                        } else {
                            Some(loop_exit_owner(target, func, header, &body_bbs_set, doms))
                        };
                        if in_loop
                            || matches!(
                                owner,
                                Some(LoopExitOwner::PureReturn | LoopExitOwner::InlineOnEdge)
                            )
                        {
                            let env_mark = cx.env.scope_enter();
                            let vis_mark = cx.visited.mark();
                            rebuild_bb(
                                target,
                                &mut RebuildCtx {
                                    func,
                                    doms,
                                    ipdom: cx.ipdom,
                                    cycle_headers: cx.cycle_headers,
                                    pred_counts: cx.pred_counts,
                                    block_ids: cx.block_ids,
                                    subst,
                                    discard_result: cx.discard_result,
                                    visited: &mut *cx.visited,
                                    env: &mut *cx.env,
                                    hard_stop: switch_join.clone().or_else(|| cx.hard_stop.clone()),
                                },
                                items,
                                lctx,
                                None,
                            );
                            cx.env.scope_leave(env_mark);
                            cx.visited.rollback(vis_mark);
                        } else {
                            items.push(BlockItem::Stmt(Stmt::Goto {
                                target: crate::ast::Ident {
                                    name: break_lbl.clone().into(),
                                    span: func.span.clone(),
                                },
                                span: func.span.clone(),
                            }));
                        }
                        // rebuild_bb 在 case 路径里为「跳出外层 while」发的 Break
                        // 会绑到 switch 上，先改写成循环出口 goto；随后补的
                        // `Break` 才是「跳出 switch、走公共续体」的 switch break。
                        rewrite_loop_break_to_goto(items, &break_lbl);
                        if switch_case_needs_break(items) {
                            items.push(BlockItem::Stmt(Stmt::Break {
                                span: func.span.clone(),
                            }));
                        }
                    };
                let mut cases: Vec<Case> = Vec::new();
                for (v, target) in values.iter().zip(targets.iter()) {
                    let mut items = Vec::new();
                    emit_switch_target(target, cx, &mut items);
                    cases.push(Case {
                        val: Some(Expr::Int {
                            v: *v,
                            span: func.span.clone(),
                            ty: Type::Int,
                        }),
                        range_end: None,
                        body: Block {
                            items,
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    });
                }
                let mut def_items = Vec::new();
                emit_switch_target(default, cx, &mut def_items);
                cases.push(Case {
                    val: None,
                    range_end: None,
                    body: Block {
                        items: def_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                });
                body_items.push(BlockItem::Stmt(Stmt::Switch {
                    expr: idx_e,
                    cases,
                    prelude: vec![],
                    span: func.span.clone(),
                }));
                if let Some(j) = switch_join {
                    if Some(j.as_str()) != stop_at {
                        rebuild_bb(&j, cx, &mut body_items, lctx, stop_at);
                    }
                }
                branched_from_header = true;
            }
        }
    }
    if !branched_from_header {
        for entry in &body_entries {
            let env_mark = cx.env.scope_enter();
            rebuild_bb(
                entry,
                &mut RebuildCtx {
                    func,
                    doms,
                    ipdom: cx.ipdom,
                    cycle_headers: cx.cycle_headers,
                    pred_counts: cx.pred_counts,
                    block_ids: cx.block_ids,
                    subst,
                    discard_result: cx.discard_result,
                    visited: &mut *cx.visited,
                    env: &mut *cx.env,
                    hard_stop: cx.hard_stop.clone(),
                },
                &mut body_items,
                Some((header, &body_bbs_set)),
                stop_at,
            );
            cx.env.scope_leave(env_mark);
        }
    }
    // Emit the while loop
    let cond = cond_expr.unwrap_or(Expr::Int {
        v: 1,
        span: func.span.clone(),
        ty: Type::Int,
    });
    out.push(BlockItem::Stmt(Stmt::While {
        cond,
        body: Box::new(Stmt::Block {
            b: Block {
                items: body_items,
                span: func.span.clone(),
            },
            span: func.span.clone(),
        }),
        span: func.span.clone(),
    }));
    if let Some(lbl) = loop_break_label {
        out.push(BlockItem::Stmt(Stmt::Label {
            name: crate::ast::Ident {
                name: lbl.into(),
                span: func.span.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items: Vec::new(),
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            }),
            span: func.span.clone(),
        }));
    }
    // Continue from exit block (回到外层循环上下文, 顶层调用时 outer_ctx 为 None)
    if loop_dbg_enabled() {
        eprintln!(
            "[loopdbg] cycle header={header} cont={exit_succ:?} stop_at={stop_at:?} outer_loop={:?}",
            outer_ctx.map(|(h, _)| h)
        );
    }
    if let Some(exit) = exit_succ {
        // D321: 续体不能是「当前循环头的支配者」(上游/祖先块)。
        //
        // 无出口无限循环 `for(;;)` + 数据相关 `if` + 内层循环时, 内层循环的出口
        // (`while_end` → `for_inc` → `for_cond` → `for_body`) 会被 `loop_exit_plan`
        // 折叠成**外层循环体入口** `for_body`, 并被判为 `expressible` 续体。旧代码
        // 在这里无条件 `rebuild_bb(for_body, outer_ctx)` 重新展开整个外层循环体,
        // 于是再次抵达内层循环头 ⇒ `rebuild_cycle(内层)` 自递归、按路径指数展开,
        // 产出 GB 级 AST 并 OOM (E1137)。`while(1)` / `for(;1;)` 有出口边, 不触发。
        //
        // 语义: 内层循环结束后本就应回到外层循环下一次迭代, 结构化 AST 里表现为
        // 「内层 while 结束、由外层 While 回去」, 这个续体不该在本层发射。判据用
        // 支配关系区分: 支配当前 header 的是上游块 (回边形状, 跳过); 正常的循环后
        // 直线续体 (如 `for(){while(){} s+=i;}` 的 `s+=i`) 被 header 支配, 不在
        // `doms[header]` 里, 照常发射。
        let is_ancestor_cont = doms.dominates(&exit, header);
        if is_ancestor_cont && outer_ctx.is_some() {
            if loop_dbg_enabled() {
                eprintln!(
                    "[loopdbg] skip ancestor continuation: header={header} cont={exit} outer_loop={:?}",
                    outer_ctx.map(|(h, _)| h)
                );
            }
        } else {
            rebuild_bb(&exit, cx, out, outer_ctx, stop_at);
        }
    }
}

/// CFG 直译: `expressible=false` 的函数在 native 侧的 correct-by-bail 出口。
///
/// 超过结构化重建块数上限或 [`crate::ssa::has_multi_exit_cycle`] 判为不可表达时启用；
/// EH 落地垫也由这里逐块直译。
/// 结构化重建在这种 CFG 上「按路径」展开: 循环体内每个 `Branch` 的两臂都把下游
/// 各自复制一遍, 于是同一批块被展开 2^N 份 (makeucnid.cc 的 `read_ucnid` 因此
/// `.text` 2 472 949 B, 而 g++ 只有 4 142 B, 更早的版本直接 E1137 OOM)。
///
/// 这里每个基本块**恰好发射一次**, 控制流用 `Label` + `Goto` 直译, 步数与块数线性,
/// 语义就是 CFG 本身, 不需要恢复结构化形状。phi 由前驱在**边上**赋值 (SSA 并行
/// 拷贝语义), 所以 `env` 不再承担「按路径选版本」的职责: 同 base 的所有 SSA 版本
/// 都落到同一个局部变量, 与 `emit_rebuild_inst` 写左端时用的是同一份名字。
/// L3 dispatch-aware 的线性直译（派发函数的结构化重建作废/超预算时的正确退路）。
///
/// 与 `rebuild_flat` 的区别：
///   * 只为真正需要落点的块贴标签（派发目标 / 源标签 / 非落入边目标），而不是每块一枚；
///   * 后继恰好在下一物理位置时不发 `goto`（落入），二分支的一侧落入时直接发
///     条件跳转，另一侧才带显式 `goto`；
///   * `Dispatch` 边的 phi 拷贝按目标在标签入口补（同基名版本塌缩后是 no-op，
///     只有混合基名才需要；必要时用合成前驱选择变量区分派发边与普通边）。
///
/// 语义上与逐块 CFG 直译等价，但码尺寸不再随块数每条边都长一对 Label/Goto ——
/// 这正是 §2.18.2 否决「严格通道 + force_flat」时量到的 +47.7% 静态指令来源。
fn rebuild_dispatch_linear(func: &Function, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    let subst = cx.subst;
    let span = func.span.clone();
    // 块序按 CFG 深度优先布局：让 `Jump` / `Branch` 的优先后继紧挨源块，这样
    // 绝大多数边能靠物理落入表达，只有真正跨分支的边才发 `goto`。旧口径直接
    // 用构造期 block_order，`cond-cfg` 展开后的块常常与源块不相邻，静态指令和
    // 跳转都被无谓的 label/goto 撑大。
    let ordered = ordered_block_names(func);
    let mut names: Vec<String> = Vec::with_capacity(ordered.len());
    let mut placed: HashSet<String> =
        HashSet::with_capacity_and_hasher(ordered.len(), FastStrBuildHasher);
    let layout_succs = |n: &str| -> Vec<String> {
        let Some(bb) = func.blocks.get(n) else {
            return Vec::new();
        };
        match &bb.term {
            Terminator::Jump(t) => vec![t.clone()],
            Terminator::Branch { t, f, .. } => vec![t.clone(), f.clone()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut v = targets.clone();
                v.push(default.clone());
                v
            },
            // Dispatch 的运行期落点由跳表决定，静态上不从它选物理后继；
            // 目标臂留给后面的有序扫描（block_order 保持源码序）。
            Terminator::Dispatch { .. } | Terminator::Ret { .. } | Terminator::Unreachable => {
                Vec::new()
            },
        }
    };
    let visit_from = |start: String, names: &mut Vec<String>, placed: &mut HashSet<String>| {
        let mut stack = vec![start];
        while let Some(n) = stack.pop() {
            if !placed.insert(n.clone()) {
                continue;
            }
            names.push(n.clone());
            let succs = layout_succs(&n);
            for s in succs.into_iter().rev() {
                if !placed.contains(&s) && func.blocks.contains_key(&s) {
                    stack.push(s);
                }
            }
        }
    };
    visit_from(func.entry.clone(), &mut names, &mut placed);
    for n in &ordered {
        if !placed.contains(n) && func.blocks.contains_key(n) {
            visit_from(n.clone(), &mut names, &mut placed);
        }
    }
    let pos_of: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let next_of = |name: &str| -> Option<&str> {
        pos_of
            .get(name)
            .and_then(|&i| names.get(i + 1))
            .map(String::as_str)
    };

    // 孤立函数尾 return 块（与 rebuild_flat 同一口径）。
    let mut ret_names: Vec<&String> = func
        .blocks
        .iter()
        .filter(|(_, b)| b.preds.is_empty() && matches!(b.term, Terminator::Ret { .. }))
        .map(|(n, _)| n)
        .collect();
    ret_names.sort();
    let ret_block = ret_names.first().map(|n| (*n).clone()).or_else(|| {
        names
            .iter()
            .find(|n| {
                func.blocks
                    .get(*n)
                    .is_some_and(|b| matches!(b.term, Terminator::Ret { .. }))
            })
            .cloned()
    });

    // 所有 Dispatch 源块的稳定编号（仅混合基名 phi 才用到；id 从 1 开始，0 表示普通边）。
    let mut dispatch_ids: HashMap<String, u32> = HashMap::default();
    let mut dispatch_blocks: Vec<String> = Vec::new();
    for n in &names {
        if func
            .blocks
            .get(n)
            .is_some_and(|b| matches!(b.term, Terminator::Dispatch { .. }))
        {
            let id = (dispatch_blocks.len() as u32) + 1;
            dispatch_ids.insert(n.clone(), id);
            dispatch_blocks.push(n.clone());
        }
    }
    let mut dispatch_targets: HashSet<String> = HashSet::default();
    for n in &dispatch_blocks {
        if let Some(bb) = func.blocks.get(n) {
            if let Terminator::Dispatch { targets, .. } = &bb.term {
                dispatch_targets.extend(targets.iter().cloned());
            }
        }
    }
    let dispatch_phi_copy = |src: &str,
                             phi: &crate::ssa::ir::Phi,
                             cx: &RebuildCtx<'_>|
     -> Option<(String, Expr, Type)> {
        for (v, pred) in &phi.incoming {
            if pred != src {
                continue;
            }
            let dst = func.local_splits.ast_name(&phi.dest);
            let rhs = resolve_operand(&Operand::Var(v.clone()), cx.env, subst, func);
            let identical = matches!(
                &rhs,
                Expr::Ident { name, .. } if name.name.as_str() == dst.as_str()
            ) && rhs.ty() == phi.dest.ty
                && !crate::ast::type_has_volatile(&phi.dest.ty);
            if !identical {
                return Some((dst, rhs, phi.dest.ty.clone()));
            }
        }
        None
    };
    let has_dispatch_mixed_phi = dispatch_blocks.iter().any(|src| {
        let Some(bb) = func.blocks.get(src) else {
            return false;
        };
        let Terminator::Dispatch { targets, .. } = &bb.term else {
            return false;
        };
        targets.iter().any(|t| {
            func.blocks.get(t).is_some_and(|tbb| {
                tbb.phis
                    .iter()
                    .any(|phi| dispatch_phi_copy(src, phi, cx).is_some())
            })
        })
    });
    let pred_var = "__dcc_dispatch_pred";
    if has_dispatch_mixed_phi {
        let v = crate::opt::plain_var_decl(
            Type::UInt,
            pred_var.to_string(),
            Some(Expr::Int {
                v: 0,
                span: span.clone(),
                ty: Type::UInt,
            }),
            &span,
        );
        out.push(BlockItem::Decl(Decl::Var(Box::new(v))));
    }

    // 需要贴标签的块：派发目标、所有源标签（静态跳表的 &&label 会被改写到这里）、
    // 以及任何不能靠物理落入到达的跳转目标。
    let mut need_label: HashSet<String> = dispatch_targets.clone();
    for n in &names {
        if crate::ssa::build::source_label_of(n).is_some() {
            need_label.insert(n.clone());
        }
    }
    for n in &names {
        let Some(bb) = func.blocks.get(n) else {
            continue;
        };
        let next = next_of(n);
        match &bb.term {
            Terminator::Jump(t) => {
                if next != Some(t.as_str()) {
                    need_label.insert(t.clone());
                }
            },
            Terminator::Branch { t, f, .. } => {
                if next != Some(t.as_str()) {
                    need_label.insert(t.clone());
                }
                if next != Some(f.as_str()) {
                    need_label.insert(f.clone());
                }
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                need_label.extend(targets.iter().cloned());
                need_label.insert(default.clone());
            },
            Terminator::Unreachable => {
                if let Some(r) = ret_block.as_deref() {
                    if r != n.as_str() {
                        need_label.insert(r.to_string());
                    }
                }
            },
            _ => {},
        }
    }

    let mk_goto = |n: &str| {
        BlockItem::Stmt(Stmt::Goto {
            target: crate::ast::Ident {
                name: n.to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
        })
    };
    let mk_assign = |name: &str, ty: Type, rhs: Expr| {
        BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign {
                op: crate::ast::BinOp::Add,
                l: Box::new(Expr::Ident {
                    name: crate::ast::Ident {
                        name: name.to_string().into(),
                        span: span.clone(),
                    },
                    span: span.clone(),
                    ty: ty.clone(),
                }),
                r: Box::new(rhs),
                span: span.clone(),
                ty,
            },
            span: span.clone(),
        })
    };
    for name in &names {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        let next = next_of(name);
        let mut body: Vec<BlockItem> = Vec::new();
        // Dispatch 边的混合基名 phi 拷贝：在目标标签入口按前驱选择变量分流。
        if has_dispatch_mixed_phi && dispatch_targets.contains(name) {
            for src in &dispatch_blocks {
                let src_id = dispatch_ids[src];
                let Some(src_bb) = func.blocks.get(src) else {
                    continue;
                };
                let Terminator::Dispatch { targets, .. } = &src_bb.term else {
                    continue;
                };
                if !targets.iter().any(|t| t == name) {
                    continue;
                }
                let mut copies: Vec<BlockItem> = Vec::new();
                for phi in &bb.phis {
                    if let Some((dst, rhs, ty)) = dispatch_phi_copy(src, phi, cx) {
                        copies.push(mk_assign(&dst, ty, rhs));
                    }
                }
                if copies.is_empty() {
                    continue;
                }
                let cond = Expr::Binop {
                    op: crate::ast::BinOp::EqEq,
                    l: Box::new(Expr::Ident {
                        name: crate::ast::Ident {
                            name: pred_var.to_string().into(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                        ty: Type::UInt,
                    }),
                    r: Box::new(Expr::Int {
                        v: src_id as i128,
                        span: span.clone(),
                        ty: Type::UInt,
                    }),
                    span: span.clone(),
                    ty: Type::Int,
                };
                body.push(BlockItem::Stmt(Stmt::If {
                    cond,
                    then_: Box::new(Stmt::Block {
                        b: Block {
                            items: copies,
                            span: span.clone(),
                        },
                        span: span.clone(),
                    }),
                    else_: None,
                    span: span.clone(),
                }));
            }
            body.push(mk_assign(
                pred_var,
                Type::UInt,
                Expr::Int {
                    v: 0,
                    span: span.clone(),
                    ty: Type::UInt,
                },
            ));
        }
        for inst in &bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            push_inst_stmt(inst, name, cx, &mut body);
        }
        match &bb.term {
            Terminator::Ret { val } => {
                let e = val
                    .as_ref()
                    .map(|o| resolve_operand(o, cx.env, subst, func));
                body.push(BlockItem::Stmt(Stmt::Return {
                    val: e,
                    span: span.clone(),
                }));
            },
            Terminator::Jump(t) => {
                emit_phi_copies(func, subst, cx.env, name, t, &mut body);
                if next != Some(t.as_str()) {
                    body.push(mk_goto(t));
                }
            },
            Terminator::Dispatch { target, .. } => {
                if has_dispatch_mixed_phi {
                    let id = dispatch_ids[name];
                    body.push(mk_assign(
                        pred_var,
                        Type::UInt,
                        Expr::Int {
                            v: id as i128,
                            span: span.clone(),
                            ty: Type::UInt,
                        },
                    ));
                }
                body.push(BlockItem::Stmt(Stmt::GotoIndirect {
                    expr: Box::new(resolve_operand(target, cx.env, subst, func)),
                    span: span.clone(),
                }));
            },
            Terminator::Branch { cond, t, f } => {
                let cond_e = resolve_operand(cond, cx.env, subst, func);
                let mut then_items = Vec::new();
                let mut else_items = Vec::new();
                emit_phi_copies(func, subst, cx.env, name, t, &mut then_items);
                emit_phi_copies(func, subst, cx.env, name, f, &mut else_items);
                let t_fall = next == Some(t.as_str());
                let f_fall = next == Some(f.as_str());
                if t_fall && then_items.is_empty() && else_items.is_empty() {
                    // 条件真直接落入下一块；假则跳到 else。
                    let neg = Expr::Unary {
                        op: crate::ast::UnOp::Not,
                        e: Box::new(cond_e),
                        span: span.clone(),
                        ty: Type::Int,
                    };
                    body.push(BlockItem::Stmt(Stmt::If {
                        cond: neg,
                        then_: Box::new(Stmt::Goto {
                            target: crate::ast::Ident {
                                name: f.clone().into(),
                                span: span.clone(),
                            },
                            span: span.clone(),
                        }),
                        else_: None,
                        span: span.clone(),
                    }));
                } else if f_fall && then_items.is_empty() && else_items.is_empty() {
                    body.push(BlockItem::Stmt(Stmt::If {
                        cond: cond_e,
                        then_: Box::new(Stmt::Goto {
                            target: crate::ast::Ident {
                                name: t.clone().into(),
                                span: span.clone(),
                            },
                            span: span.clone(),
                        }),
                        else_: None,
                        span: span.clone(),
                    }));
                } else {
                    if !t_fall {
                        then_items.push(mk_goto(t));
                    }
                    if !f_fall {
                        else_items.push(mk_goto(f));
                    }
                    body.push(BlockItem::Stmt(Stmt::If {
                        cond: cond_e,
                        then_: Box::new(Stmt::Block {
                            b: Block {
                                items: then_items,
                                span: span.clone(),
                            },
                            span: span.clone(),
                        }),
                        else_: if else_items.is_empty() {
                            None
                        } else {
                            Some(Box::new(Stmt::Block {
                                b: Block {
                                    items: else_items,
                                    span: span.clone(),
                                },
                                span: span.clone(),
                            }))
                        },
                        span: span.clone(),
                    }));
                }
            },
            Terminator::SwitchTable {
                idx,
                values,
                targets,
                default,
            } => {
                let idx_e = resolve_operand(idx, cx.env, subst, func);
                let mut cases: Vec<Case> = Vec::new();
                for (v, t) in values.iter().zip(targets.iter()) {
                    let mut ci = Vec::new();
                    emit_phi_copies(func, subst, cx.env, name, t, &mut ci);
                    ci.push(mk_goto(t));
                    cases.push(Case {
                        val: Some(Expr::Int {
                            v: *v,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        range_end: None,
                        body: Block {
                            items: ci,
                            span: span.clone(),
                        },
                        span: span.clone(),
                    });
                }
                let mut di = Vec::new();
                emit_phi_copies(func, subst, cx.env, name, default, &mut di);
                di.push(mk_goto(default));
                cases.push(Case {
                    val: None,
                    range_end: None,
                    body: Block {
                        items: di,
                        span: span.clone(),
                    },
                    span: span.clone(),
                });
                body.push(BlockItem::Stmt(Stmt::Switch {
                    expr: idx_e,
                    cases,
                    prelude: vec![],
                    span: span.clone(),
                }));
            },
            Terminator::Unreachable => {
                if let Some(r) = ret_block.as_deref() {
                    if r != name.as_str() {
                        body.push(mk_goto(r));
                    }
                } else {
                    body.push(BlockItem::Stmt(Stmt::Return {
                        val: None,
                        span: span.clone(),
                    }));
                }
            },
        }
        if need_label.contains(name) {
            out.push(BlockItem::Stmt(Stmt::Label {
                name: crate::ast::Ident {
                    name: name.clone().into(),
                    span: span.clone(),
                },
                stmt: Box::new(Stmt::Block {
                    b: Block {
                        items: body,
                        span: span.clone(),
                    },
                    span: span.clone(),
                }),
                span: span.clone(),
            }));
        } else {
            out.extend(body);
        }
    }
}

fn rebuild_flat(func: &Function, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    let subst = cx.subst;
    let span = func.span.clone();
    // entry 必须是第一枚被发射的块: 正常执行流从函数体第一条语句落下。
    let mut names = ordered_block_names(func);
    if let Some(pos) = names.iter().position(|n| n == &func.entry) {
        let e = names.remove(pos);
        names.insert(0, e);
    }
    // SSA lower 把「函数体自然结束」记成孤立 `return` 块 (preds=[]), 并把尾部
    // 块的 terminator 标成 `Unreachable`。结构化重建靠 AST 的自然落入处理它；
    // 平面化的物理顺序是 block_order, 不是落入顺序, 所以必须显式跳到该块 ——
    // 否则会落进下一个物理块 (makeucnid.cc 的 `for_end.3` 打印 `};` 后落回
    // 循环体, `i` 越过 0x110000 一直跑到越界 SIGSEGV)。
    // 优先「孤立的函数尾 return 块」(`preds=[]`，lower 为函数体自然结束生成的
    // 占位)，其次按 block_order 取第一枚 Ret 块；按名字排序保证确定性，不依赖
    // HashMap 的迭代顺序。
    let mut ret_names: Vec<&String> = func
        .blocks
        .iter()
        .filter(|(_, b)| b.preds.is_empty() && matches!(b.term, Terminator::Ret { .. }))
        .map(|(n, _)| n)
        .collect();
    ret_names.sort();
    let ret_block = ret_names.first().map(|n| (*n).clone()).or_else(|| {
        names
            .iter()
            .find(|n| {
                func.blocks
                    .get(*n)
                    .is_some_and(|b| matches!(b.term, Terminator::Ret { .. }))
            })
            .cloned()
    });
    let mk_goto = |n: &str| Stmt::Goto {
        target: crate::ast::Ident {
            name: n.to_string().into(),
            span: span.clone(),
        },
        span: span.clone(),
    };
    let mk_block = |items: Vec<BlockItem>| Stmt::Block {
        b: Block {
            items,
            span: span.clone(),
        },
        span: span.clone(),
    };
    for name in names {
        let Some(bb) = func.blocks.get(&name) else {
            continue;
        };
        let mut items: Vec<BlockItem> = Vec::new();
        for inst in &bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            push_inst_stmt(inst, &name, cx, &mut items);
        }
        match &bb.term {
            Terminator::Ret { val } => {
                let e = val
                    .as_ref()
                    .map(|o| resolve_operand(o, cx.env, subst, func));
                items.push(BlockItem::Stmt(Stmt::Return {
                    val: e,
                    span: span.clone(),
                }));
            },
            Terminator::Jump(t) => {
                emit_phi_copies(func, subst, cx.env, &name, t, &mut items);
                items.push(BlockItem::Stmt(mk_goto(t)));
            },
            // computed goto 的目标集合是全部 label BB，只能线性直译：
            // 目标表达式原样发回 `goto *expr`，运行期由后端跳到对应 label。
            Terminator::Dispatch { target, .. } => {
                items.push(BlockItem::Stmt(Stmt::GotoIndirect {
                    expr: Box::new(resolve_operand(target, cx.env, subst, func)),
                    span: func.span.clone(),
                }));
            },
            Terminator::Branch { cond, t, f } => {
                let cond_e = resolve_operand(cond, cx.env, subst, func);
                let mut then_items = Vec::new();
                emit_phi_copies(func, subst, cx.env, &name, t, &mut then_items);
                then_items.push(BlockItem::Stmt(mk_goto(t)));
                let mut else_items = Vec::new();
                emit_phi_copies(func, subst, cx.env, &name, f, &mut else_items);
                else_items.push(BlockItem::Stmt(mk_goto(f)));
                items.push(BlockItem::Stmt(Stmt::If {
                    cond: cond_e,
                    then_: Box::new(mk_block(then_items)),
                    else_: Some(Box::new(mk_block(else_items))),
                    span: span.clone(),
                }));
            },
            Terminator::SwitchTable {
                idx,
                values,
                targets,
                default,
            } => {
                let idx_e = resolve_operand(idx, cx.env, subst, func);
                let mut cases: Vec<Case> = Vec::new();
                for (v, t) in values.iter().zip(targets.iter()) {
                    let mut ci = Vec::new();
                    emit_phi_copies(func, subst, cx.env, &name, t, &mut ci);
                    ci.push(BlockItem::Stmt(mk_goto(t)));
                    cases.push(Case {
                        val: Some(Expr::Int {
                            v: *v,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        range_end: None,
                        body: Block {
                            items: ci,
                            span: span.clone(),
                        },
                        span: span.clone(),
                    });
                }
                let mut di = Vec::new();
                emit_phi_copies(func, subst, cx.env, &name, default, &mut di);
                di.push(BlockItem::Stmt(mk_goto(default)));
                cases.push(Case {
                    val: None,
                    range_end: None,
                    body: Block {
                        items: di,
                        span: span.clone(),
                    },
                    span: span.clone(),
                });
                items.push(BlockItem::Stmt(Stmt::Switch {
                    expr: idx_e,
                    cases,
                    prelude: vec![],
                    span: span.clone(),
                }));
            },
            Terminator::Unreachable => {
                if let Some(r) = ret_block.as_deref() {
                    if r != name {
                        items.push(BlockItem::Stmt(mk_goto(r)));
                    }
                } else {
                    items.push(BlockItem::Stmt(Stmt::Return {
                        val: None,
                        span: span.clone(),
                    }));
                }
            },
        }
        out.push(BlockItem::Stmt(Stmt::Label {
            name: crate::ast::Ident {
                name: name.clone().into(),
                span: span.clone(),
            },
            stmt: Box::new(mk_block(items)),
            span: span.clone(),
        }));
    }
}

/// phi 的入边里是否有**另一个基名**（而不是 dest 自己的基名/版本）。
///
/// 结构化重建按 AST 基名塌缩 SSA 版本；若某条入边被 pass 传播成别的基名
/// （典型：`dcc_sc = phi(dcc_sc, call_tmp)`），仅靠「把 dest 映射到第一条入边」
/// 会让另一条路径读到未初始化/过期的槽。判据只看重建后真正落地的局部名。
fn phi_has_mixed_sources(func: &Function, phi: &crate::ssa::ir::Phi) -> bool {
    if func.local_splits.is_empty() {
        return false;
    }
    let dst = func.local_splits.ast_name_cow(&phi.dest);
    phi.incoming
        .iter()
        .any(|(src, _)| func.local_splits.ast_name_cow(src).as_ref() != dst.as_ref())
}

/// 在 `from -> to` 这条边上发射 `to` 的 phi 副本赋值。
///
/// phi 是**并行**拷贝: 所有右端都读跳转前的值, 左端是 phi dest 自己的局部变量,
/// 因此按 incoming 顺序逐条发不会串味 (循环回边读的是本迭代已写好的值)。
fn emit_phi_copies(
    func: &Function,
    subst: &SsaMap<Option<Expr>>,
    env: &SsaMap<SsaVar>,
    from: &str,
    to: &str,
    out: &mut Vec<BlockItem>,
) {
    let Some(bb) = func.blocks.get(to) else {
        return;
    };
    for phi in &bb.phis {
        let dst_name = func.local_splits.ast_name_cow(&phi.dest);
        for (src, pred) in &phi.incoming {
            if pred != from {
                continue;
            }
            let rhs = resolve_operand(&Operand::Var(src.clone()), env, subst, func);
            // SSA 版本按基名塌缩后，退化 phi 会在边上发出 `x = x`：两侧重建到
            // 同一个局部变量，既不搬值也不产生副作用。volatile 赋值是外部
            // 可见事件，类型转换也不能按纯拷贝删，因此只在同类型、非 volatile
            // 且变量名逐字相同时抑制。`DCC_SSA_OFF=phicopy` 可恢复旧形态做对照。
            let identical_local = matches!(
                &rhs,
                Expr::Ident { name, .. } if name.name.as_str() == dst_name.as_ref()
            ) && rhs.ty() == phi.dest.ty
                && !crate::ast::type_has_volatile(&phi.dest.ty);
            if identical_local && !phi_self_copy_off() {
                continue;
            }
            out.push(BlockItem::Stmt(Stmt::Expr {
                e: Expr::Assign {
                    op: crate::ast::BinOp::Add,
                    l: Box::new(Expr::Ident {
                        name: crate::ast::Ident {
                            name: dst_name.as_ref().into(),
                            span: phi.dest.span.clone(),
                        },
                        span: phi.dest.span.clone(),
                        ty: phi.dest.ty.clone(),
                    }),
                    r: Box::new(rhs),
                    span: phi.dest.span.clone(),
                    ty: phi.dest.ty.clone(),
                },
                span: phi.dest.span.clone(),
            }));
        }
    }
}

/// 从 `start` 沿「唯一前驱 + 无条件跳转」链向前走, 返回第一个多条入边的块。
///
/// 链上没有汇聚点 (碰到 return / 二分支 / 缺失块) 或回到已访问块时返回 `None`。
fn walk_to_join(
    start: &str,
    func: &Function,
    preds: &HashMap<String, usize>,
    seen: &mut HashSet<String>,
) -> Option<String> {
    let mut cur = start.to_string();
    loop {
        if !seen.insert(cur.clone()) {
            return None;
        }
        if preds.get(&cur).copied().unwrap_or(0) > 1 {
            return Some(cur);
        }
        let bb = func.blocks.get(&cur)?;
        match &bb.term {
            Terminator::Jump(s) => cur = s.clone(),
            _ => return None,
        }
    }
}

/// 汇聚点的折叠: 沿「无 phi + 零真实语句 + 无条件 `Jump`」链向前走, 遇到**外层停止点**
/// `stop_at`、块不存在、有 phi/有真实语句、或多目标终结符即停。
///
/// 与 [`resolve_loop_exit_stub`] 同一套条件 (那里额外要求不折回循环体内, 因为它的对象
/// 是出口边; 汇聚链在循环外, 没有 header/body 可比), 目的是让「这条边到底谁发」与
/// 「落点发几次」用**同一个块名**说话 —— 只要两边口径不一致, `stop_at` 就管不住
/// 循环尾部那次续体发射 (见 `rebuild_bb` 的 `join` 计算)。
fn fold_join(target: &str, func: &Function, stop_at: Option<&str>) -> String {
    let mut cur = target.to_string();
    let mut seen: HashSet<String> = HashSet::default();
    loop {
        if !seen.insert(cur.clone()) {
            return cur;
        }
        if Some(cur.as_str()) == stop_at {
            return cur;
        }
        let Some(bb) = func.blocks.get(&cur) else {
            return cur;
        };
        if !bb.phis.is_empty() || !bb.insts.iter().all(|i| is_pass_hint_inst(&i.kind)) {
            return cur;
        }
        let Terminator::Jump(n) = &bb.term else {
            return cur;
        };
        cur = n.clone();
    }
}

/// 二路分支的**循环入口形态**的汇聚点: 一侧是循环头, 另一侧正是那个循环的续体。
///
/// 为什么 [`branch_join`] 判不出它: 两条路径的 `walk_to_join` 各自立刻返回不同的块
/// (循环头本身入边数就 >1: preheader + latch), 于是回落到 `from` 的后支配者; 而体内有
/// `return` 时 `from` 根本没有真正的后支配者 (一条路径直接从 `return` 出函数), 拿到的是
/// 虚拟 EXIT 占位名。不补这一条, 循环的续体就会被**内联进进入循环的那条路径** (发在 `if`
/// 里面), 另一条路径什么也没有: 实测 `for(int i=0;i<n;i++){if(i==2)return 7;} return 1;`
/// 在 `n=0` 时返回 0 而不是 1 (落出路径后面空无一物, 函数直接落到序言)。
///
/// 续体由 [`loop_exit_plan_cached`] 唯一给出 —— 与所有权模型同一个真源: 「续体只能发
/// 一次」在入口边上就等价于「续体就是汇聚点」。
fn loop_entry_join(
    t: &str,
    f: &str,
    func: &Function,
    doms: &Dominators,
    cycle_heads: &HashSet<String>,
) -> Option<String> {
    for (entry, other) in [(t, f), (f, t)] {
        if !cycle_heads.contains(entry) {
            continue;
        }
        let Some((latches, body)) = loop_shape_cached(func, entry, doms) else {
            continue;
        };
        let body_excl: HashSet<String> = body
            .iter()
            .filter(|b| b.as_str() != entry)
            .cloned()
            .collect();
        let plan = loop_exit_plan_cached(func, entry, &body_excl, &latches, doms);
        if plan.cont.as_deref() == Some(other) {
            return Some(other.to_string());
        }
    }
    None
}

/// CFG 上从 `start` 是否存在一条到达 `target` 的路径 (沿任意后继, 含分支两条边)。
///
/// 与 [`walk_to_join`] 的区别: 后者只沿**无条件 `Jump` 直链**走, 一旦某块以 `Ret`
/// 或嵌套 `Branch` 终结就立刻返回 `None`; 这里把 `Ret`/`Unreachable` 当自然终止
/// (无后继), 仍可经由嵌套分支的另一条边抵达目标。仅供 [`branch_join`] 的非对称
/// 汇聚判据使用。
fn can_reach_block(start: &str, target: &str, func: &Function) -> bool {
    if start == target {
        return true;
    }
    let mut stack = vec![start.to_string()];
    let mut seen: HashSet<String> = HashSet::default();
    seen.insert(start.to_string());
    while let Some(name) = stack.pop() {
        let Some(bb) = func.blocks.get(&name) else {
            continue;
        };
        let mut push = |s: &str| {
            if s == target {
                return true;
            }
            if seen.insert(s.to_string()) {
                stack.push(s.to_string());
            }
            false
        };
        let hit = match &bb.term {
            Terminator::Jump(s) => push(s),
            Terminator::Branch { t, f, .. } => push(t) || push(f),
            Terminator::SwitchTable {
                targets, default, ..
            } => targets.iter().any(|s| push(s)) || push(default),
            Terminator::Dispatch { targets, .. } => targets.iter().any(|s| push(s)),
            Terminator::Ret { .. } | Terminator::Unreachable => false,
        };
        if hit {
            return true;
        }
    }
    false
}

/// 二路分支的公共汇聚块: 先走「唯一前驱 + 无条件跳转」快路径, 不行再取
/// 分支块的**直接后支配者** (见 [`compute_ipdoms`])。
///
/// `from` 是发出这个 `Terminator::Branch` 的块名。
pub(super) fn branch_join(
    from: &str,
    t: &str,
    f: &str,
    func: &Function,
    ipdom: &HashMap<String, String>,
) -> Option<String> {
    let preds = predecessor_counts(func);
    branch_join_with_preds(from, t, f, func, ipdom, &preds)
}

fn branch_join_with_preds(
    from: &str,
    t: &str,
    f: &str,
    func: &Function,
    ipdom: &HashMap<String, String>,
    preds: &HashMap<String, usize>,
) -> Option<String> {
    if t == f {
        return Some(t.to_string());
    }
    let jt = walk_to_join(t, func, preds, &mut HashSet::default());
    let jf = walk_to_join(f, func, preds, &mut HashSet::default());
    if let (Some(a), Some(b)) = (&jt, &jf) {
        if a == b {
            return Some(a.clone());
        }
    }
    // 非对称汇聚 (实测根因): 一条臂沿 Jump 直链走到了多入边汇聚块, 另一条臂的
    // `walk_to_join` 却因「路径上有一块以 `Ret` 终结」而返回 `None` —— 例如
    // `if(c){ if(c2) return; } tail;` 的 then 臂可经内层 return 出函数, else 臂
    // 直达 tail 块。此时两臂并非真正「不汇聚」: 只要不 return 的那条路径仍能走到
    // tail, tail 就是两臂的公共续体, 必须在 If 之后只发一次。
    //
    // 旧代码只在 jt/jf 都为 Some 时认汇聚, 这里漏判后回退到 `compute_ipdoms`;
    // 而一条路径直接 `Ret` 出函数时, `from` 没有真实后支配者, ipdom 给出虚拟 EXIT
    // 占位名 (非真实块) 又被上层过滤成 `None`。结果续体被内联进**第一个**到达它的
    // 内层臂, 另一条臂 (这里是外层 else) 因 `visited` 去重拿到空 —— 假分支路径上
    // If 之后的尾部语句整体丢失 (SQLite `mallocWithAlarm` 启动期 `je` 直奔尾声、
    // 跳过 `p=xMalloc` 与 `*out=p` 的段错误即此)。
    //
    // 判据: 任一臂给出候选块 j, 只要另一臂在 CFG 上**可达** j (可达路径可包含嵌套
    // 分支, `Ret`/`Unreachable` 自然终止), j 就是合法公共汇聚块。
    for cand in jt.iter().chain(jf.iter()) {
        let (other, other_join) = if cand == jt.as_ref().unwrap_or(&String::new()) {
            (f, &jf)
        } else {
            (t, &jt)
        };
        // 另一臂给出候选有两种等价形态:
        //   1. 在 CFG 上可达 cand (非返回路径继续到 tail);
        //   2. walk_to_join 给出 None 是因为这条臂**只会出函数** (直接 `Jump` 到共享的
        //      `return` 块, 或 `Ret`/`Unreachable`), 沿途不落进任何其它多入边块 ——
        //      此时 cand 仍是 If 之后的公共续体。
        // 情形 2 此前漏判, 落到 compute_ipdoms: 而 `end_going_arg` 这类 void 函数的
        // 正常路径以 `Unreachable` 结尾 (不是 `Ret`), compute_ipdoms 只把 `Ret` 连虚拟
        // 出口, 正常半张反向图断开 ⇒ ipdom 错把 early-return 臂 (`Jump return`) 当真实
        // 后支配者返回, 汇聚点于是成了那条 return, 后续 `store_arg(string,...)` /
        // `arg_going=0` 全被跳过 (xgcc `greater_than_spec_func` argc=0 即此)。
        // `side_only_exits` 与 arm_join 的死侧判据同源, 这里补齐快路径的同款判据。
        let other_reaches = can_reach_block(other, cand, func)
            || (other_join.is_none() && side_only_exits(other, func, preds, cand));
        // 候选还须能从给出它的那条臂自身可达 (walk_to_join 已保证), 且不能是分支块自己。
        if other_reaches && cand != from {
            return Some(cand.clone());
        }
    }
    // 快路径判不出凝聚点 (典型: 某一条路径自己又是一个分支 —— 嵌套三元
    // `a ? b : c ? d : e`, 或三元分支里的 `&&`/`||` 短路链), 用后支配者这个
    // 正确判据。它比启发式宽, 因此必须同时要求凝聚点不是分支块自己。
    let j = ipdom.get(from).cloned();
    if let Some(j) = j.as_ref() {
        if j == from {
            return None;
        }
        // 真实块: 后支配者就是答案, 保持原判据。
        if func.blocks.contains_key(j.as_str()) {
            return Some(j.clone());
        }
    }
    // 走到这里说明三条判据 (Jump 直链、非对称可达、后支配者) 全部落空。剩下的形态是
    // **两臂各自又是一层分支**: 后支配者只剩虚拟 EXIT 占位名 (体内有 `return`), 而
    // `walk_to_join` 在臂的第一条 `Branch` 就返回 `None`。此时若判空, 重建会把公共
    // 尾部内联进**第一条**展开它的臂, 兄弟臂因共享 `visited` 拿到空 —— 尾部语句连同
    // `return` 的取值一起丢失, `%rax` 留着上一条指令的旧值 (实测 SQLite
    // `sqlite3SrcListAppend`: `if(pList==0){…}else{if(!pNew)return 0;…}` 之后的
    // `pItem=&pList->a[…]` 与 `return pList` 全被跳过, 任何两表 JOIN 段错误)。
    // 这里用 [`arm_join`] 穿过嵌套分支再试一次, 只接受真实存在的汇聚块。
    let arm_join_depth = 4;
    let at = arm_join(t, func, preds, &mut HashSet::default(), arm_join_depth);
    let af = arm_join(f, func, preds, &mut HashSet::default(), arm_join_depth);
    if let (Some(a), Some(b)) = (&at, &af) {
        if a == b && a != from && func.blocks.contains_key(a.as_str()) {
            return Some(a.clone());
        }
    }
    for cand in at.iter().chain(af.iter()) {
        if !func.blocks.contains_key(cand.as_str()) || cand == from {
            continue;
        }
        let other_reaches = if cand == at.as_ref().unwrap_or(&String::new()) {
            can_reach_block(f, cand, func)
        } else {
            can_reach_block(t, cand, func)
        };
        if other_reaches {
            return Some(cand.clone());
        }
    }
    // 最后一条兜底: 两臂各自在内部先嵌套分支、再在外层汇合时, `arm_join` 会因为
    // 各层给出不同的内层 merge 而失败 (SQLite `updateVirtualTable` 的
    // `if(pSrc->nSrc>1){...嵌套...}else{...早退 return...for...}`)。这时真正的
    // 汇聚点满足一个更朴素的事实: 两臂都能到达、且入边数 >1。取创建序最靠前的
    // 这种块即可 —— 内层 merge 只被单侧可达, 不会误选。
    if let Some(c) = nearest_common_block(t, f, from, func, preds) {
        return Some(c);
    }
    j
}

/// 两臂都能到达、且有多个前驱的块中，按创建序取第一个。
///
/// 这是 [`branch_join`] 在「臂内各自嵌套分支」形态下的最后兜底：`walk_to_join`
/// 遇到臂首的 `Branch` 就放弃，`arm_join` 又只接受「两侧给出同一个块」，于是
/// 两层嵌套汇合（内层各自 merge、外层再 merge）会整条链返回 `None`。交汇集里
/// 的**内层** merge 只被一条臂可达，天然被排除；剩下的第一个多入边块就是外层
/// 汇聚点。
fn nearest_common_block(
    t: &str,
    f: &str,
    from: &str,
    func: &Function,
    preds: &HashMap<String, usize>,
) -> Option<String> {
    let rt = reachable_blocks(t, func);
    let rf = reachable_blocks(f, func);
    for name in ordered_block_names(func) {
        if name == from || name == t || name == f {
            continue;
        }
        if preds.get(&name).copied().unwrap_or(0) <= 1 {
            continue;
        }
        if func.blocks.contains_key(&name) && rt.contains(&name) && rf.contains(&name) {
            return Some(name);
        }
    }
    None
}

/// 从 `start` 出发沿任意后继可达的块集合（`Ret`/`Unreachable` 自然终止）。
fn reachable_blocks(start: &str, func: &Function) -> HashSet<String> {
    let mut seen: HashSet<String> = HashSet::default();
    let mut stack = vec![start.to_string()];
    seen.insert(start.to_string());
    while let Some(name) = stack.pop() {
        let Some(bb) = func.blocks.get(&name) else {
            continue;
        };
        let mut push = |s: &str| {
            if seen.insert(s.to_string()) {
                stack.push(s.to_string());
            }
        };
        match &bb.term {
            Terminator::Jump(s) => push(s),
            Terminator::Branch { t, f, .. } => {
                push(t);
                push(f);
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for s in targets {
                    push(s);
                }
                push(default);
            },
            Terminator::Dispatch { targets, .. } => {
                for s in targets {
                    push(s);
                }
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
    }
    seen
}

/// 一条臂能下沉到的汇聚块 —— [`walk_to_join`] 的推广。
///
/// 区别: `walk_to_join` 只沿**无条件 `Jump` 直链**走, 碰到 `Branch` 立刻 `None`;
/// 这里允许穿过臂自己的嵌套分支, 但只在「内层另一侧确实不再需要别的东西」时接受候选:
/// 两侧给出同一个块, 或一侧出候选、另一侧只会**出函数或直接落到该候选**
/// (见 [`side_only_exits`])。真实分岔 (内层两侧各奔不同多入边块) 一律返回 `None`,
/// 让调用方保持原有兜底。
///
/// `seen` 在整次搜索中共享 ⇒ 每个块至多入队一次, 代价只与块数成正比而与下钻深度无关
/// (SQLite 的 `sqlite3Select` 一类上千块的函数不会因此爆炸)。
fn arm_join(
    start: &str,
    func: &Function,
    preds: &HashMap<String, usize>,
    seen: &mut HashSet<String>,
    depth: usize,
) -> Option<String> {
    let mut cur = start.to_string();
    loop {
        if !seen.insert(cur.clone()) {
            return None;
        }
        if preds.get(&cur).copied().unwrap_or(0) > 1 {
            return Some(cur);
        }
        let bb = func.blocks.get(&cur)?;
        match &bb.term {
            Terminator::Jump(s) => cur = s.clone(),
            Terminator::Branch { t, f, .. } => {
                if depth == 0 {
                    return None;
                }
                let jt = arm_join(t, func, preds, &mut *seen, depth - 1);
                let jf = arm_join(f, func, preds, &mut *seen, depth - 1);
                return match (jt, jf) {
                    (Some(a), Some(b)) if a == b => Some(a),
                    (Some(a), None) if side_only_exits(f, func, preds, &a) => Some(a),
                    (None, Some(b)) if side_only_exits(t, func, preds, &b) => Some(b),
                    _ => None,
                };
            },
            _ => return None,
        }
    }
}

/// `start` 一侧是否「只会出函数, 或者直接落进 `stop`」: 沿途不经过任何**其它**多入边块。
///
/// 用于 [`arm_join`] 判定嵌套分支的死侧: 它给出 `None` 可能是因为 `Ret` 出函数 (无害),
/// 也可能是因为它另有一个属于自己的汇聚块 —— 后者意味着两臂真的分岔, 不能拿单侧候选当
/// 公共汇聚点, 否则兄弟臂会被 `visited` 去重掏空。
fn side_only_exits(
    start: &str,
    func: &Function,
    preds: &HashMap<String, usize>,
    stop: &str,
) -> bool {
    let mut stack = vec![start.to_string()];
    let mut seen: HashSet<String> = HashSet::default();
    seen.insert(start.to_string());
    while let Some(name) = stack.pop() {
        if name == stop {
            continue;
        }
        if preds.get(&name).copied().unwrap_or(0) > 1 {
            return false;
        }
        let Some(bb) = func.blocks.get(&name) else {
            continue;
        };
        match &bb.term {
            Terminator::Jump(s) => {
                if seen.insert(s.clone()) {
                    stack.push(s.clone());
                }
            },
            Terminator::Branch { t, f, .. } => {
                for s in [t, f] {
                    if seen.insert(s.clone()) {
                        stack.push(s.clone());
                    }
                }
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for s in targets.iter().chain(std::iter::once(default)) {
                    if seen.insert(s.clone()) {
                        stack.push(s.clone());
                    }
                }
            },
            Terminator::Dispatch { targets, .. } => {
                for s in targets {
                    if seen.insert(s.clone()) {
                        stack.push(s.clone());
                    }
                }
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
    }
    true
}

/// Emit a single SSA instruction as an AST statement during rebuild.
fn emit_rebuild_inst(
    inst: &Inst,
    out: &mut Vec<BlockItem>,
    env: &mut SsaMap<SsaVar>,
    subst: &SsaMap<Option<Expr>>,
    discard_result: &SsaMap<()>,
    func: &Function,
) {
    // PreservedDecl: 直接输出原始变量声明 (跳过 SSA 化)
    if let InstKind::PreservedDecl { var } = &inst.kind {
        out.push(BlockItem::Decl(Decl::Var(Box::new(var.clone()))));
        return;
    }
    if let Some(d) = &inst.dest {
        env.insert(d, d.clone());
        if let Some(Some(_)) = subst.get(d) {
            return;
        }
        let rhs = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, Some(d));
        if discard_result.contains_key(d) {
            out.push(BlockItem::Stmt(Stmt::Expr {
                e: rhs,
                span: inst.span.clone(),
            }));
            return;
        }
        let assign = Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    // 赋值左端用版本自己的局部名（否则读写会落到不同变量上）
                    name: func.local_splits.ast_name(d).into(),
                    span: d.span.clone(),
                },
                span: d.span.clone(),
                ty: d.ty.clone(),
            }),
            r: Box::new(rhs),
            span: inst.span.clone(),
            ty: d.ty.clone(),
        };
        out.push(BlockItem::Stmt(Stmt::Expr {
            e: assign,
            span: inst.span.clone(),
        }));
    } else {
        let e = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, None);
        out.push(BlockItem::Stmt(Stmt::Expr {
            e,
            span: inst.span.clone(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ssa::ir::Phi;

    fn span() -> Span {
        Span::point("t.c", 1, 1)
    }

    fn sv(base: &str, version: u32, ty: Type) -> SsaVar {
        SsaVar {
            base: base.into(),
            version,
            ty,
            span: span(),
        }
    }

    fn func_with_phi(src: SsaVar, dest: SsaVar) -> Function {
        let mut func = Function::new("f".into(), Type::Int, span());
        func.add_block("merge".into());
        func.blocks.get_mut("merge").unwrap().phis.push(Phi {
            dest,
            incoming: vec![(src, "entry".into())],
        });
        func
    }

    #[test]
    fn emit_phi_copies_drops_identical_local_copy() {
        let func = func_with_phi(sv("x", 1, Type::Int), sv("x", 2, Type::Int));
        let mut out = Vec::new();
        emit_phi_copies(&func, &SsaMap::new(), &SsaMap::new(), "entry", "merge", &mut out);
        assert!(out.is_empty(), "重建到同一局部名的 phi 副本必须消失");
    }

    #[test]
    fn emit_phi_copies_keeps_real_copy() {
        let func = func_with_phi(sv("y", 1, Type::Int), sv("x", 2, Type::Int));
        let mut out = Vec::new();
        emit_phi_copies(&func, &SsaMap::new(), &SsaMap::new(), "entry", "merge", &mut out);
        assert_eq!(out.len(), 1, "不同局部名之间仍是真实赋值");
    }

    #[test]
    fn emit_phi_copies_keeps_type_changing_copy() {
        let func = func_with_phi(sv("x", 1, Type::LongLong), sv("x", 2, Type::Int));
        let mut out = Vec::new();
        emit_phi_copies(&func, &SsaMap::new(), &SsaMap::new(), "entry", "merge", &mut out);
        assert_eq!(out.len(), 1, "同型抑制不能吞掉带转换的赋值");
    }
}
