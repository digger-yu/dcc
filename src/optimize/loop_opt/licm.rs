use crate::ast::TyBox;
use crate::ast::{
    ArraySize, BinOp, Block, BlockItem, Decl, Expr, FuncDecl, Ident, Program, QualType, Stmt, Type,
};
use crate::const_eval;
use crate::diagnostics::Span;
use crate::ir::Module;
use std::collections::{HashMap, HashSet};

/// `DCC_PGO=0` 关闭 profile 驱动的循环展开阈值（hot O2 展开 / cold 收紧）。
fn pgo_hot_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_PGO").as_deref() != Ok("0"))
}

/// `-O1+` LICM；`-O3` 额外展开与向量循环向量化。
///
/// Profile-guided: hot 函数 (FuncDecl.is_hot, 由 PGO 设置) 在 O3
/// 享受更激进的展开上限 (max_trip 4 -> 16)。
pub fn run(module: &mut Module, level: u8) {
    run_with_target(module, level, false, 0, true);
}

/// 带目标信息的循环优化入口。
///
/// `has_vnni`: 目标是否支持 VNNI 指令 (AVX-VNNI / AVX-512VNNI)
/// `vec_bits`: 向量寄存器位宽 (256 for AVX2, 512 for AVX-512)
/// `emit_parallel_marker`: 该目标的汇编器能把 `#pragma omp simd` 当注释吞掉
///   （今天只有 x86_64）。为 false 时不插那条 `asm volatile` —— 别的后端会把它
///   当未知助记符报 `E0311`（见 `parallelize_block`）。
pub fn run_with_target(
    module: &mut Module,
    level: u8,
    has_vnni: bool,
    vec_bits: u32,
    emit_parallel_marker: bool,
) {
    // GCC -O1 起就做循环不变量外提（`-ftree-loop-im`）；本函数只跑 LICM 时
    // 风险与 `fold_constant_branches` 同级。-O3 的展开/向量化/分块仍由下方
    // `level >= 3` 块控制，不受这条门槛影响。
    if level < 1 {
        return;
    }
    let prog = module.source_mut();
    // 根因 1/2：不变式判据要升级成"名字集合"，而集合的含义（谁是全局、谁是函数名、
    // 谁带 volatile）只有程序级视图才给得出，故先一次性算好再逐函数下传。
    let facts = GlobalFacts::of(prog);
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if f.body.is_some() {
                licm_func(f, &facts);
            }
            if let Some(body) = &mut f.body {
                // Profile-guided: hot 函数在 -O2 即可展开（`DCC_PGO=0` 回退），
                // O1 也对热函数展开；O3 仍对全函数展开；cold 函数收紧到 2 次以控制体积。
                let pgo_hot = pgo_hot_enabled() && level >= 1 && f.is_hot;
                if level >= 1 || pgo_hot {
                    let max_trip: usize = if f.is_hot {
                        if level >= 3 {
                            16
                        } else {
                            4
                        }
                    } else if pgo_hot_enabled() && f.is_cold {
                        2
                    } else if level >= 3 {
                        4
                    } else {
                        2
                    };
                    unroll_block(body, max_trip);
                }
                if level >= 3 {
                    // 常量 trip 的循环已被 unroll 消化；peel 只看符号上界的小循环。
                    // 保守单轮 peel 已实现（见 try_peel_first_for_stmt），但 A/B 实测
                    // 在含 `if (i==0)` 的循环上 **+68.7% 回归**：guard 插在 for 之前
                    // 使归纳变量不再定义在 entry block，regalloc 把它从 %r12 赶到栈，
                    // 残余循环每次迭代多一次 load/store。按"退化即回滚"保持默认关，
                    // 显式 `DCC_LOOP_PEEL=1` 可打开做后续实验。
                    if std::env::var("DCC_LOOP_PEEL").is_ok_and(|v| v == "1") {
                        peel_block(body);
                    }
                    let restrict_ptrs: HashSet<String> = f
                        .params
                        .iter()
                        .filter_map(|p| {
                            let ptr_restrict = p.quals.is_restrict()
                                || matches!(
                                    &p.ty,
                                    Type::Ptr(q) if q.quals.is_restrict()
                                );
                            let arr_restrict = matches!(
                                &p.ty,
                                Type::Ptr(q)
                                    if matches!(&q.base, Type::Array(e, _) if e.quals.is_restrict())
                            );
                            (ptr_restrict || arr_restrict)
                                .then(|| p.name.as_ref().map(|n| n.name.to_string()))
                                .flatten()
                        })
                        .collect();
                    let mut next_vec_id = 0u32;
                    vectorize_block(body, has_vnni, vec_bits, &restrict_ptrs, &mut next_vec_id);
                    // 完美两层嵌套的 ts×ts 分块 (逐字保留循环体)。
                    let mut tile_names: u32 = 0;
                    tile_block(body, 4, &mut tile_names);
                    // 自动并行化标注（只有能编码 `#pragma omp simd` 的目标才插，
                    // 见 `parallelize_block` 的注释）。
                    parallelize_block(body, emit_parallel_marker);
                    // 软件流水不在此实现：见 `src/ssa/passes.rs` 的 `run_pipelining`
                    // 与 `src/ssa/pipelining.rs`（原 AST 层实现只插一条后端当注释的空
                    // asm，属伪 pass，已删除）。
                }
            }
        }
    }
}

// LICM
//
// 根因链（对应 `f(n){int s=0;while(n>0){s+=n;n--;}return s;}` 在 -O2 死循环）：
//   1. `Stmt::While` 分支调用 LICM 时把 `loop_var` 传成 `None`（For 分支传归纳变量名）；
//   2. `expr_mentions(e, None)` 恒为 false ⇒ "不涉及"，于是循环体**每一条**语句都被
//      判为不变式；
//   3. `split_invariants` 把整个体 drain 走 ⇒ `while(n>0){}` 忙等；
//   4. 外提语句被 prepend 到所在块最前面 ⇒ 块内语句序被打破（`s+=n` 跑到 `s=0` 之前），
//      而块内顺序是本项目的"顺序单一真源"，直接决定 codegen 栈槽与产物字节。
//
// 本节的机制级修复：不变式判据从"单个 loop_var 名字"升级为**名字栅栏**（`NameScan`），
// For / While / Do 三条分支共用同一个收集器（不再有 `None` 这条退化路径），任何拿不到
// 信息的情形一律"不是不变式"（fail-safe），外提语句插回原循环所在下标之前，并带
// "体被搬空 / 搬走 cond 所需写入"的退化护栏。

/// 文件作用域事实：判断"循环里某个名字会不会被改掉"所需的背景。
#[derive(Default)]
struct GlobalFacts {
    /// 文件作用域对象名（含 `extern` 声明）：任何调用都可能改写它们。
    globals: HashSet<String>,
    /// 文件作用域函数名：外提的声明与之同名会改变既有名字绑定，须排除。
    func_names: HashSet<String>,
    /// 文件作用域 volatile / `_Atomic` 对象名：读写它们本身就是可观测副作用。
    volatile_globals: HashSet<String>,
}

impl GlobalFacts {
    fn of(prog: &Program) -> Self {
        let mut f = GlobalFacts::default();
        for d in &prog.decls {
            match d {
                Decl::Var(v) => {
                    f.globals.insert(v.name.name.to_string());
                    if v.quals.is_volatile()
                        || v.quals.is_atomic()
                        || matches!(v.ty, Type::Atomic(_))
                    {
                        f.volatile_globals.insert(v.name.name.to_string());
                    }
                },
                Decl::Func(func) => {
                    f.func_names.insert(func.name.name.to_string());
                },
                _ => {},
            }
        }
        f
    }
}

/// 一次 AST 遍历的名字产物：既用作函数级逃逸扫描，也用作单个循环的名字栅栏。
///
/// 为什么两种用途共用一套遍历（`licm_func` 先全函数扫一遍，`licm_loop` 再对每个
/// 循环扫一遍）：两处若各自展开 AST 形态，漏案概率翻倍，而漏案在这里意味着"把
/// 非常量的东西当成不变式"（根因 2/3）—— 正是本缺陷的成因形态。
#[derive(Default)]
struct NameScan {
    /// 出现过调用或间接写入 ⇒ 所有可观测对象（见 [`LicmCtx::is_observable`]）都算被写。
    ///
    /// 这里只记标志、**不把名字逐条塞进 `written`**：可观测集含程序级的全部全局名
    /// （内核 TU 数千个），每遇到一次调用/间接写就复制一遍是平方级。实测
    /// `net/ipv4/tcp_input.o` 因此 25 分钟不出产物（perf 热点 60%+ 在
    /// `malloc`/`free`/`memmove`/`sip::Hasher::write`）。
    clobbered_all: bool,
    /// 循环内被写的名字 → 写次数。写入来源：直接赋值、自增/自减、复合赋值、
    /// 成员与数组元素写（记到根对象名）、以及调用/间接写带来的全部可观测对象。
    written: HashMap<String, u32>,
    /// 循环控制流（cond / for-init / for-step）读**或**写的名字。
    control: HashSet<String>,
    /// 仅 cond 读到的名字：退化护栏据此判断"外提是否搬走了循环推进所需的写入"。
    cond_reads: HashSet<String>,
    /// 地址逃逸的对象名（被 `&` 取址、或数组/函数名衰减成指针）。
    escaped: HashSet<String>,
    /// volatile / `_Atomic` 对象名（本函数内的局部与参数）。
    volatiles: HashSet<String>,
    /// `static` / `_Thread_local` 局部名：存储期跨调用，性质等同全局。
    persistent: HashSet<String>,
    /// 函数体内各变量名的声明次数（含嵌套块、循环体、for-init）。
    decl_counts: HashMap<String, u32>,
    /// 出现无法用名字表达的构造（goto / label / switch / asm / 未知语句或表达式形态 /
    /// 判定不了写入目标的左值）⇒ 该作用域放弃一切外提（根因 3：fail-safe）。
    reject_all: bool,
    /// 含内联汇编 ⇒ 其读写集合只能靠字符串约定，本函数的具名对象全部按可观测处理。
    poison: bool,
    /// 含嵌套函数定义 ⇒ 嵌套函数按 upvars 直接读写外层局部，名字栅栏表达不了 ⇒ 整个
    /// 函数放弃 LICM。
    gives_up: bool,
}

impl NameScan {
    /// 读侧判据：该名字在循环期间是否可能变化。
    fn may_change(&self, name: &str, ctx: &LicmCtx<'_>) -> bool {
        self.reject_all
            || self.written.contains_key(name)
            || self.control.contains(name)
            || (self.clobbered_all && ctx.is_observable(name))
    }

    /// 写侧判据：该名字是否**只**被候选语句自身这一次写覆盖（≤1 次即候选自己的声明）。
    fn only_self_write(&self, name: &str, ctx: &LicmCtx<'_>) -> bool {
        !self.reject_all
            && !self.control.contains(name)
            && !(self.clobbered_all && ctx.is_observable(name))
            && self.written.get(name).copied().unwrap_or(0) <= 1
    }
}

/// 遍历位置：区分"体内"与"循环控制流"，只有控制流上的读才进 `control` 栅栏。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    /// 循环体内（含体内嵌套循环的控制表达式：对当前循环而言那就是体内）。
    Body,
    /// 本循环的 cond（While / Do / For 三条分支共用同一判据）。
    Cond,
    /// 本循环的 for-init / for-step。
    Ctl,
}

/// 循环形态。三条分支只是"哪个表达式算 cond"不同，收集器完全共用（要求 2）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoopKind {
    For,
    While,
    Do,
}

/// 函数级 LICM 上下文（由一次全函数名字扫描 + 程序级事实合成）。
struct LicmCtx<'a> {
    /// 程序级事实：全局对象名 / 函数名 / volatile 全局。
    facts: &'a GlobalFacts,
    /// 本函数的全函数名字扫描（逃逸 / static 局部 / volatile 局部 / 声明次数 / poison）。
    scan: &'a NameScan,
    /// 参数名：与全局/函数名同名时改变名字绑定，poison 时也并入可观测集。
    params: HashSet<String>,
}

impl<'a> LicmCtx<'a> {
    fn of(f: &FuncDecl, facts: &'a GlobalFacts, scan: &'a NameScan) -> Self {
        let params = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|n| n.name.to_string()))
            .collect();
        LicmCtx {
            facts,
            scan,
            params,
        }
    }

    /// 一旦循环内出现调用或间接写入，就可能被改写的对象：
    /// 全局变量 ∪ volatile 全局 ∪ volatile 局部 ∪ static/_Thread_local 局部 ∪ 地址逃逸的局部
    /// （含内联汇编时再加上本函数全部具名对象）。
    fn is_observable(&self, name: &str) -> bool {
        self.facts.globals.contains(name)
            || self.facts.volatile_globals.contains(name)
            || self.scan.escaped.contains(name)
            || self.scan.persistent.contains(name)
            || self.scan.volatiles.contains(name)
            || (self.scan.poison
                && (self.scan.decl_counts.contains_key(name) || self.params.contains(name)))
    }

    /// volatile / `_Atomic` 对象名：读它们本身就是可观测副作用，与有没有调用无关
    /// （要求：体内 volatile 读禁止外提）。
    fn is_volatile(&self, name: &str) -> bool {
        self.facts.volatile_globals.contains(name) || self.scan.volatiles.contains(name)
    }

    /// 外提的声明与之同名会改变既有名字绑定（参数 ∪ 文件作用域对象名 ∪ 函数名）。
    fn shadows(&self, name: &str) -> bool {
        self.facts.globals.contains(name)
            || self.facts.func_names.contains(name)
            || self.params.contains(name)
    }

    /// 该名字在全函数里的声明次数。
    fn decl_count(&self, name: &str) -> u32 {
        self.scan.decl_counts.get(name).copied().unwrap_or(0)
    }

    /// 该标识符是否可被外提候选当作"稳定的纯读"。
    fn read_is_stable(&self, name: &str, scan: &NameScan) -> bool {
        !scan.may_change(name, self) && !self.is_volatile(name)
    }
}

/// 单个函数的 LICM：先做全函数名字扫描（拿到逃逸/声明次数/嵌套函数事实），
/// 再自顶向下逐块外提。
fn licm_func(f: &mut FuncDecl, facts: &GlobalFacts) {
    let Some(body) = &f.body else { return };
    let mut scan = NameScan::default();
    for p in &f.params {
        if let Some(n) = &p.name {
            if p.quals.is_volatile() || p.quals.is_atomic() {
                scan.volatiles.insert(n.name.to_string());
            }
        }
    }
    scan_block(&mut scan, body, Site::Body);
    // 嵌套函数按 upvars 直接读写外层局部，任何名字栅栏都表达不了这种别名。
    if scan.gives_up {
        return;
    }
    let ctx = LicmCtx::of(f, facts, &scan);
    if let Some(body) = &mut f.body {
        licm_block(body, &ctx);
    }
}

/// 块级 LICM 驱动。
///
/// 根因 4：外提语句**插回该循环语句所在的下标之前**（`out` 边扫边收，遇到循环就
/// 先 extend 外提项再 push 循环本身），于是块内其它语句的相对顺序一个都不动；
/// 旧实现是 `block.items = hoisted; items.extend(kept)`，等于把外提项 prepend 到块首。
fn licm_block(block: &mut Block, ctx: &LicmCtx) {
    let items = std::mem::take(&mut block.items);
    let mut out: Vec<BlockItem> = Vec::with_capacity(items.len());
    for item in items {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                let hoisted = licm_loop(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    &mut body,
                    LoopKind::For,
                    ctx,
                );
                out.extend(hoisted);
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::While {
                cond,
                mut body,
                span,
            }) => {
                // 根因 1：这里过去传 `None`，与 For 分支各走各的判据。现在两条分支
                // 只差"哪个表达式是 cond"，栅栏由同一个 `scan_*` 收集器产出。
                let hoisted = licm_loop(None, Some(&cond), None, &mut body, LoopKind::While, ctx);
                out.extend(hoisted);
                out.push(BlockItem::Stmt(Stmt::While { cond, body, span }));
            },
            BlockItem::Stmt(Stmt::Do {
                mut body,
                cond,
                span,
            }) => {
                // do-while 的 cond 在体内语句之后求值，但它读的仍是"本轮迭代后的值"，
                // 因此名字栅栏与 while 完全同构，同样共用收集器。
                let hoisted = licm_loop(None, Some(&cond), None, &mut body, LoopKind::Do, ctx);
                out.extend(hoisted);
                out.push(BlockItem::Stmt(Stmt::Do { body, cond, span }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                licm_block(&mut b, ctx);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 对一个循环体做外提，返回应插到该循环之前的语句（保持它们彼此的原相对顺序）。
fn licm_loop(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &mut Stmt,
    kind: LoopKind,
    ctx: &LicmCtx,
) -> Vec<BlockItem> {
    // 先处理体内更内层的循环：它们的外提项落在体内正确位置上，随后的栅栏扫描看到
    // 才是"即将真正执行"的体，判据不会用到已被搬走的东西。
    if let Stmt::Block { b, .. } = body {
        licm_block(b, ctx);
    }
    // 非块体（`while (c) f();`）里没有声明可外提，而存储类语句一律不外提（见
    // `hoistable_item` 的说明），故直接返回；旧实现把这种体塞进伪块再 drain，
    // 一旦误判就会把整个体搬空——同一根因的另一条路径。
    let Stmt::Block { b, .. } = body else {
        return Vec::new();
    };
    let mut scan = NameScan::default();
    if let Some(i) = init {
        scan_stmt(&mut scan, i, Site::Ctl);
    }
    if let Some(c) = cond {
        // `kind` 只区分"cond 在体前还是体后"，而栅栏关心的是"哪些名字会被改"，
        // 两者对 While / Do / For 完全同构 ⇒ 同一 Site::Cond、同一收集器。
        let _ = kind;
        scan_expr(&mut scan, c, Site::Cond);
    }
    if let Some(s) = step {
        scan_expr(&mut scan, s, Site::Ctl);
    }
    for item in b.items.iter() {
        scan_item(&mut scan, item, Site::Body);
    }
    split_invariants(b, &scan, ctx)
}

/// 把体内可外提的项搬到块外，并施加退化护栏（根因 3/5）。
fn split_invariants(body: &mut Block, scan: &NameScan, ctx: &LicmCtx) -> Vec<BlockItem> {
    if scan.reject_all {
        return Vec::new();
    }
    let keep: Vec<bool> = body
        .items
        .iter()
        .map(|it| !hoistable_item(it, scan, ctx))
        .collect();
    if keep.iter().all(|k| *k) {
        return Vec::new();
    }
    // 护栏必须在**真正搬动之前**判定：此时 `body.items` 还是完整的原序，能直接对比
    // "外提前后是否还有写入命中 cond"，放弃时也不必重建顺序。
    if degenerate_split(&body.items, &keep, scan, ctx) {
        return Vec::new();
    }
    let all = std::mem::take(&mut body.items);
    let mut hoisted = Vec::new();
    let mut kept = Vec::new();
    for (i, it) in all.into_iter().enumerate() {
        if keep[i] {
            kept.push(it);
        } else {
            hoisted.push(it);
        }
    }
    body.items = kept;
    hoisted
}

/// 退化护栏（根因 3/5）：外提绝不能把"让循环有条件终止"的写入搬走。
/// `all` 是外提前的完整体、`keep[i]` 表示第 i 项留在体内。
fn degenerate_split(all: &[BlockItem], keep: &[bool], scan: &NameScan, ctx: &LicmCtx<'_>) -> bool {
    // 整个体被搬空 —— 原复现形态：`while (n > 0) {}` 忙等。
    if !keep.iter().any(|k| *k) {
        return true;
    }
    // cond 里不含名字（`while (1)`）时无从判断，交给名字栅栏本身。
    if scan.cond_reads.is_empty() {
        return false;
    }
    let reaches_cond = |scope: Option<bool>| -> bool {
        let mut local = NameScan::default();
        for (i, it) in all.iter().enumerate() {
            // None = 外提前的完整体；Some(true) = 外提后仍留在体内的项。
            if scope.is_some_and(|k| keep[i] != k) {
                continue;
            }
            scan_item(&mut local, it, Site::Body);
        }
        let hits_cond = |local: &NameScan| -> bool {
            scan.cond_reads.iter().any(|n| {
                local.written.contains_key(n) || (local.clobbered_all && ctx.is_observable(n))
            })
        };
        hits_cond(&local)
    };
    // 体内原本存在能改变 cond 的写、外提后不再有 ⇒ 可能构造忙等 ⇒ 放弃外提。
    reaches_cond(None) && !reaches_cond(Some(true))
}

/// 候选语句能否外提。
///
/// 只接受"体内声明 + 不变初值"这一类（`int stride = w * sizeof(int);`）。**存储类
/// 语句一律不外提**：把体内的 store 搬到循环前，在 0 次迭代的循环里会把该对象改成
/// "循环前就被赋值"，与源语义不符（GCC/LLVM 的 LICM 同样只外提 load 与纯计算，
/// 不外提 store）。根因 2 的教训正是"把体内每条语句都当不变式"，故此处宁可窄。
fn hoistable_item(item: &BlockItem, scan: &NameScan, ctx: &LicmCtx) -> bool {
    let BlockItem::Decl(Decl::Var(v)) = item else {
        return false;
    };
    let name = v.name.name.as_str();
    // static / _Thread_local 的存储期不是"每轮迭代"；extern 根本没有本帧槽位；
    // cleanup / register asm / alias 的语义都锚定在声明所在作用域，搬动即改变语义。
    if v.is_static || v.is_extern || v.is_thread_local {
        return false;
    }
    if v.cleanup_fn.is_some() || v.register_name.is_some() || v.alias_name.is_some() {
        return false;
    }
    // volatile / _Atomic 对象的定义本身就是一次可观测写入。
    if v.quals.is_volatile() || v.quals.is_atomic() || matches!(v.ty, Type::Atomic(_)) {
        return false;
    }
    // VLA 的维度每轮重求值，不能提前。
    if type_has_vla(&v.ty) {
        return false;
    }
    let Some(init) = &v.init else {
        // 无初值的声明外提没有收益，却会把名字暴露到循环之后的作用域。
        return false;
    };
    // 作用域安全（根因 4）：只有"全函数唯一一次声明、且不与参数/全局/函数名同名"
    // 局部才能外提 —— 此时循环外不可能有合法代码引用它，把它移到循环前不改变
    // 任何既有名字绑定，也不需要改名（改名会新增栈槽，扰动"顺序单一真源"）。
    if ctx.decl_count(name) != 1 {
        return false;
    }
    if ctx.shadows(name) || ctx.is_volatile(name) {
        return false;
    }
    // 该名字在循环里还有别的写入 ⇒ 提前初始化会被覆盖，或迭代中被读到旧值。
    if !scan.only_self_write(name, ctx) {
        return false;
    }
    // 初值本身必须是不变式：涉及的每个名字都不在栅栏内，且不含调用/汇编/间接读。
    !expr_mentions(init, scan, ctx)
}

/// 表达式是否"不是不变式的成分"：读到栅栏内的名字、volatile 对象，或含任何无法
/// 判定为纯读的形态（调用、汇编、取址、解引用、赋值、逗号、语句表达式……）。
///
/// 根因 3：默认分支**必须**保守返回 true（拿不到信息 ⇒ 不是不变式）。旧实现的
/// 默认分支是 `false`，且 `name == None` 时整个函数直接 `false`，这正是把一个
/// 不变式判据反转成"全都可外提"的地方。
fn expr_mentions(e: &Expr, scan: &NameScan, ctx: &LicmCtx) -> bool {
    match e {
        // 编译期即定的值，不读任何运行期对象。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => false,
        // 仍含运行期子表达式的"看似编译期"形态
        Expr::Offsetof { data, .. } => data.indices.iter().any(|i| expr_mentions(i, scan, ctx)),
        Expr::SizeofExpr { e: inner, .. } | Expr::AlignofExpr { e: inner, .. } => {
            // sizeof/alignof 的操作数不求值（除 VLA），但 dcc 的语义里仍按读处理：
            // 只要它读到的东西可能被改写，外提就不安全，故与子表达式同判。
            expr_mentions(inner, scan, ctx)
        },
        Expr::Ident { name, .. } => !ctx.read_is_stable(name.name.as_str(), scan),
        Expr::Binop { l, r, .. } => expr_mentions(l, scan, ctx) || expr_mentions(r, scan, ctx),
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. } => expr_mentions(inner, scan, ctx),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_mentions(cond, scan, ctx)
                || expr_mentions(then_, scan, ctx)
                || expr_mentions(else_, scan, ctx)
        },
        // 数组元素的稳定读：只接受"数组对象名[不变下标]"。指针下标 `p[i]` 指向的对象
        // 没有名字可记进栅栏，无法排除被循环内其它写（或调用）改动。
        Expr::Index { arr, idx, .. } => {
            !stable_object_read(arr, scan, ctx)
                || mentions_unstable_index(arr, scan, ctx)
                || expr_mentions(idx, scan, ctx)
        },
        // `.` 成员读可判定（根对象有名字）；`->` 经指针，同 `p[i]` 一样不可判定。
        // 但「根对象稳定」不等于整个基址稳定：`aQ[iMid].iFirst` 的下标也得查，
        // 否则 Member 分支就把每轮重算的下标读当成了不变式（见
        // [`mentions_unstable_index`]）。
        Expr::Member {
            expr: base,
            is_arrow,
            ..
        } => {
            *is_arrow
                || !stable_object_read(base, scan, ctx)
                || mentions_unstable_index(base, scan, ctx)
        },
        // 以下形态都无法用名字栅栏表达其读写集合 ⇒ 不是不变式（根因 3 的 fail-safe）。
        Expr::Deref { .. } | Expr::AddrOf { .. } => true,
        Expr::Call { .. } | Expr::AsmExpr { .. } => true,
        Expr::Assign { .. }
        | Expr::PostInc { .. }
        | Expr::PostDec { .. }
        | Expr::PreInc { .. }
        | Expr::PreDec { .. } => true,
        Expr::Comma { .. } | Expr::StmtExpr { .. } => true,
        Expr::CompoundLit { .. } | Expr::InitList { .. } => true,
        Expr::VaArg { .. } | Expr::LabelAddr { .. } => true,
        // 新增表达式形态默认即为"不是不变式"，不需要同步改这里。
        _ => true,
    }
}

/// `e` 是否是一个"根对象有名字、且该名字在栅栏外"的内存读目标（数组/结构体对象）。
fn stable_object_read(e: &Expr, scan: &NameScan, ctx: &LicmCtx) -> bool {
    match e {
        // 指针类型的 Ident 不是对象本体（`p[i]` 的 p 指向别处），只接受数组/结构体对象。
        Expr::Ident { name, ty, .. } => {
            matches!(ty, Type::Array(..) | Type::Struct(..) | Type::Union(..))
                && ctx.read_is_stable(name.name.as_str(), scan)
        },
        Expr::Index { arr, .. } => stable_object_read(arr, scan, ctx),
        Expr::Member {
            expr: base,
            is_arrow,
            ..
        } => !is_arrow && stable_object_read(base, scan, ctx),
        _ => false,
    }
}

/// 基址链上的**下标表达式**是否读了栅栏内的名字（极性同 [`expr_mentions`]：
/// true = 不是不变式的成分）。
///
/// [`stable_object_read`] 只回答「根对象稳不稳定」，它沿 `Index`/`Member` 往下走时
/// 天然不看下标。于是 `aQ[iMid].iFirst` 这种「数组元素再取成员」的形状，在
/// `Expr::Member` 分支里查到「aQ 是文件级 const、没人写」就放行了，而下标里的
/// `iMid` 是循环体每轮重新赋值的局部量 —— 漏判的后果是把
/// `int cMid = aQ[iMid].iFirst;` 外提到循环之前，那里 `iMid` 还没被定义过。
/// 实测 `shell.c` 的 `sqlite3_qrf_wcwidth()`（二分查这张 151 项的宽字符表）在
/// `-O2` 下拿未初始化槽位当索引：小夹具是错值，`qrf01-1.10` 的 `db format`
/// 直接野指针段错误。
fn mentions_unstable_index(e: &Expr, scan: &NameScan, ctx: &LicmCtx) -> bool {
    match e {
        Expr::Index { arr, idx, .. } => {
            mentions_unstable_index(arr, scan, ctx) || expr_mentions(idx, scan, ctx)
        },
        // `->` 的基址已经由 `stable_object_read` 判否，这里再保一层守（默认保守）。
        Expr::Member {
            expr: base,
            is_arrow,
            ..
        } => *is_arrow || mentions_unstable_index(base, scan, ctx),
        Expr::Cast { e: inner, .. } => mentions_unstable_index(inner, scan, ctx),
        _ => false,
    }
}

fn type_has_vla(ty: &Type) -> bool {
    match ty {
        Type::Array(inner, size) => matches!(size, ArraySize::Var(_)) || type_has_vla(&inner.base),
        Type::Ptr(inner) => type_has_vla(&inner.base),
        Type::Atomic(inner) => type_has_vla(&inner.base),
        Type::Complex(inner) | Type::Imaginary(inner) => type_has_vla(&inner.base),
        Type::Vector(inner, _) => type_has_vla(&inner.base),
        _ => false,
    }
}

// 名字收集（For / While / Do 与函数级扫描共用）

fn scan_block(s: &mut NameScan, b: &Block, site: Site) {
    for item in &b.items {
        scan_item(s, item, site);
    }
}

fn scan_item(s: &mut NameScan, item: &BlockItem, site: Site) {
    match item {
        BlockItem::Stmt(st) => scan_stmt(s, st, site),
        BlockItem::Decl(Decl::Var(v)) => {
            let name = v.name.name.as_str();
            *s.decl_counts.entry(name.to_string()).or_insert(0) += 1;
            if v.quals.is_volatile() || v.quals.is_atomic() || matches!(v.ty, Type::Atomic(_)) {
                s.volatiles.insert(name.to_string());
            }
            if v.is_static || v.is_thread_local {
                s.persistent.insert(name.to_string());
            }
            if let Some(e) = &v.init {
                scan_expr(s, e, site);
            }
            scan_type(s, &v.ty, site);
            // 声明即一次写入（每轮迭代都执行初始化），这也是候选需要 `only_self_write`
            // 放行自己这一次的原因。
            mark_written(s, name, site);
        },
        // 嵌套函数定义：按 upvars 直接读写外层局部，整个函数放弃 LICM。
        BlockItem::Decl(Decl::Func(_)) => s.gives_up = true,
        BlockItem::Decl(_) => {},
    }
}

/// VLA 维度是每轮重求值的运行期表达式，必须进栅栏。
fn scan_type(s: &mut NameScan, ty: &Type, site: Site) {
    match ty {
        Type::Array(inner, ArraySize::Var(e)) => {
            scan_expr(s, e, site);
            scan_type(s, &inner.base, site);
        },
        Type::Array(inner, ArraySize::Const(_)) | Type::Ptr(inner) | Type::Atomic(inner) => {
            scan_type(s, &inner.base, site);
        },
        _ => {},
    }
}

fn scan_stmt(s: &mut NameScan, st: &Stmt, site: Site) {
    match st {
        Stmt::Expr { e, .. } => scan_expr(s, e, site),
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                scan_expr(s, e, site);
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            scan_expr(s, cond, Site::Body);
            scan_stmt(s, then_, site);
            if let Some(el) = else_ {
                scan_stmt(s, el, site);
            }
        },
        Stmt::While { cond, body, .. } => {
            // 体内嵌套循环的控制表达式对**当前**循环而言就是体内语句。
            scan_expr(s, cond, Site::Body);
            scan_stmt(s, body, site);
        },
        Stmt::Do { body, cond, .. } => {
            scan_stmt(s, body, site);
            scan_expr(s, cond, Site::Body);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                scan_stmt(s, i, site);
            }
            if let Some(c) = cond {
                scan_expr(s, c, Site::Body);
            }
            if let Some(sp) = step {
                scan_expr(s, sp, Site::Body);
            }
            scan_stmt(s, body, site);
        },
        Stmt::Block { b, .. } => scan_block(s, b, site),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Fallthrough { .. } => {},
        // 这些形态的控制流可以落到 AST 的任意位置（或读写集合只写在字符串里），名字
        // 栅栏无法表达"从这里外提的语句会不会被绕过" ⇒ fail-safe（根因 3）。仍尽量把
        // 其中可见的表达式扫一遍，让函数级逃逸扫描不丢信息。
        Stmt::Switch { expr, cases, .. } => {
            s.reject_all = true;
            scan_expr(s, expr, Site::Body);
            for c in cases {
                if let Some(v) = &c.val {
                    scan_expr(s, v, Site::Body);
                }
                if let Some(re) = &c.range_end {
                    scan_expr(s, re, Site::Body);
                }
                scan_block(s, &c.body, Site::Body);
            }
        },
        Stmt::Label { stmt, .. } => {
            s.reject_all = true;
            scan_stmt(s, stmt, site);
        },
        Stmt::Goto { .. } => s.reject_all = true,
        Stmt::GotoIndirect { expr, .. } => {
            s.reject_all = true;
            scan_expr(s, expr, Site::Body);
        },
        Stmt::AsmGoto { .. } => {
            s.reject_all = true;
            s.poison = true;
        },
        Stmt::Invoke { call, .. } => {
            s.reject_all = true;
            scan_stmt(s, call, site);
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            s.reject_all = true;
            scan_expr(s, object, Site::Body);
            scan_expr(s, selector, Site::Body);
        },
        // 新增语句形态默认放弃外提，不需要同步改这里。
        _ => s.reject_all = true,
    }
}

fn scan_expr(s: &mut NameScan, e: &Expr, site: Site) {
    match e {
        Expr::Ident { name, ty, .. } => {
            // 数组名/函数名出现在表达式里即等价于衰减成指针：其元素/对象对调用可见。
            if matches!(ty, Type::Array(..) | Type::Func(..)) {
                s.escaped.insert(name.name.to_string());
            }
            mark_read(s, name.name.as_str(), site);
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            scan_expr(s, l, site);
            scan_expr(s, r, site);
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. }
        | Expr::AlignofExpr { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. } => scan_expr(s, inner, site),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            scan_expr(s, cond, site);
            scan_expr(s, then_, site);
            scan_expr(s, else_, site);
        },
        Expr::Assign { l, r, .. } => {
            scan_lvalue(s, l, site);
            scan_expr(s, r, site);
        },
        Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => scan_lvalue(s, inner, site),
        Expr::Index { arr, idx, .. } => {
            scan_expr(s, arr, site);
            scan_expr(s, idx, site);
        },
        Expr::Member { expr: base, .. } => scan_expr(s, base, site),
        Expr::AddrOf { e: inner, .. } => {
            // 被取址的对象对任何调用都可见（哪怕指针只在函数内部传递）。
            if let Some(root) = root_object_name(inner) {
                s.escaped.insert(root);
            }
            scan_expr(s, inner, site);
        },
        Expr::Deref { e: inner, .. } => scan_expr(s, inner, site),
        Expr::Call { callee, args, .. } => {
            scan_expr(s, callee, site);
            for a in args {
                scan_expr(s, a, site);
            }
            // 被调者可改写全局、volatile、被取址/衰减逃逸的对象以及 static 局部：
            // 记下「所有可观测对象都算被写」这个事实，候选语句只要提到其中之一就不可外提。
            s.clobbered_all = true;
        },
        Expr::AsmExpr { .. } => {
            // asm 的读写集合由字符串里的约束式约定，AST 拿不到信息 ⇒ 全部放弃。
            s.reject_all = true;
            s.poison = true;
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    crate::ast::InitItem::Expr(v) => scan_expr(s, v, site),
                    crate::ast::InitItem::Designated { designator, value } => {
                        scan_designator(s, designator, site);
                        scan_expr(s, value, site);
                    },
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for i in indices {
                scan_expr(s, i, site);
            }
        },
        Expr::StmtExpr { block, .. } => {
            s.reject_all = true;
            scan_block(s, block, Site::Body);
        },
        Expr::VaArg { ap, .. } => {
            s.reject_all = true;
            scan_expr(s, ap, site);
        },
        Expr::LabelAddr { .. } => s.reject_all = true,
        // 字面量一类不读不写的形态：显式列出，其余（将来新增的表达式形态）一律
        // 按"拿不到信息"处理 ⇒ fail-safe（根因 3）。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => {},
        _ => s.reject_all = true,
    }
}

fn scan_designator(s: &mut NameScan, d: &crate::ast::Designator, site: Site) {
    match d {
        crate::ast::Designator::Field(_) => {},
        crate::ast::Designator::Index(e) => scan_expr(s, e, site),
        crate::ast::Designator::Range(a, b) => {
            scan_expr(s, a, site);
            scan_expr(s, b, site);
        },
        crate::ast::Designator::Chain(sub) => {
            for sd in sub {
                scan_designator(s, sd, site);
            }
        },
    }
}

/// 写入目标：把写记到"被写对象的名字"上；表达不了的按间接写/未知处理。
fn scan_lvalue(s: &mut NameScan, l: &Expr, site: Site) {
    // 先按读扫一遍左值链：下标表达式、指针变量本身都会被读。
    scan_expr(s, l, site);
    let lv = lvalue_of(l);
    if lv.indirect {
        // 间接写：`*p = x` / `p->f = x` / `p[i] = x`。被写的对象没有可记的名字，
        // 只能把"所有可观测对象都被写"这个事实记下（同 `Expr::Call` 分支）。
        s.clobbered_all = true;
    } else if let Some(name) = lv.root {
        mark_written(s, &name, site);
    } else {
        // 判定不了写入目标的左值形态 ⇒ fail-safe（根因 3）。
        s.reject_all = true;
    }
}

/// 左值链解析结果：`root` 是链的根对象名，`indirect` 表示真正被写的对象没有名字
/// （链上出现过 `*` / `->` / 指针下标），`is_arr` 表示该表达式本身仍是数组对象。
struct Lvalue {
    root: Option<String>,
    indirect: bool,
    is_arr: bool,
}

/// `a[i] = x` 只有当 `a` 是**数组对象**时才是写在 a 上；`p` 是指针时 `p[i] = x` 与
/// `*(p+i) = x` 同义 ⇒ 间接写。`s.f = x` 写在 s 上，`p->f = x` 写在 p 指向的对象上。
fn lvalue_of(e: &Expr) -> Lvalue {
    match e {
        Expr::Ident { name, ty, .. } => Lvalue {
            root: Some(name.name.to_string()),
            indirect: false,
            is_arr: matches!(ty, Type::Array(..)),
        },
        Expr::Index { arr, ty, .. } => {
            let base = lvalue_of(arr);
            // 基址不是数组对象（是指针或更深的间接链）⇒ 元素写无法按名字记账。
            Lvalue {
                root: base.root,
                indirect: base.indirect || !base.is_arr,
                is_arr: matches!(ty, Type::Array(..)),
            }
        },
        Expr::Member {
            expr: base,
            is_arrow,
            ty,
            ..
        } => {
            let b = lvalue_of(base);
            Lvalue {
                root: b.root,
                indirect: b.indirect || *is_arrow,
                is_arr: matches!(ty, Type::Array(..)),
            }
        },
        Expr::Deref { ty, .. } => Lvalue {
            root: None,
            indirect: true,
            is_arr: matches!(ty, Type::Array(..)),
        },
        Expr::Cast { e: inner, .. } => lvalue_of(inner),
        // 其余形态（调用结果、复合字面量、位域之外的怪左值…）一律判不了。
        _ => Lvalue {
            root: None,
            indirect: false,
            is_arr: false,
        },
    }
}

fn mark_written(s: &mut NameScan, name: &str, site: Site) {
    *s.written.entry(name.to_string()).or_insert(0) += 1;
    if site != Site::Body {
        s.control.insert(name.to_string());
    }
}

fn mark_read(s: &mut NameScan, name: &str, site: Site) {
    if site != Site::Body {
        s.control.insert(name.to_string());
        if site == Site::Cond {
            s.cond_reads.insert(name.to_string());
        }
    }
}

/// `&a[i].b` / `&p[3]` 这类取址表达式的根对象名。
fn root_object_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Index { arr, .. } => root_object_name(arr),
        Expr::Member { expr: base, .. } => root_object_name(base),
        Expr::Deref { e: inner, .. } | Expr::Cast { e: inner, .. } => root_object_name(inner),
        _ => None,
    }
}

// 循环展开

fn unroll_block(block: &mut Block, max_trip: usize) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                if let Some(unrolled) = try_unroll_for_stmt(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    body.as_ref(),
                    max_trip,
                ) {
                    out.extend(unrolled);
                    continue;
                }
                unroll_in_stmt(body.as_mut(), max_trip);
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                unroll_block(&mut b, max_trip);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

pub(crate) fn unroll_aggregate_loops(prog: &mut Program, aggregates: &HashSet<String>) -> bool {
    let mut changed = false;
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                changed |= unroll_aggregate_block(body, aggregates);
            }
        }
    }
    changed
}

fn unroll_aggregate_block(block: &mut Block, aggregates: &HashSet<String>) -> bool {
    let mut out = Vec::new();
    let mut changed = false;
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                if let Some(unrolled) = try_unroll_aggregate_for_stmt(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    body.as_ref(),
                    aggregates,
                ) {
                    out.extend(unrolled);
                    changed = true;
                    continue;
                }
                if let Stmt::Block { b, .. } = body.as_mut() {
                    changed |= unroll_aggregate_block(b, aggregates);
                }
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                changed |= unroll_aggregate_block(&mut b, aggregates);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
    changed
}

fn try_unroll_aggregate_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    aggregates: &HashSet<String>,
) -> Option<Vec<BlockItem>> {
    let mut reads_aggregate = false;
    crate::opt::walk_stmt_ref(body, &mut |e| {
        if let Expr::Index { arr, .. } = e {
            reads_aggregate |= matches!(arr.as_ref(), Expr::Ident { name, .. } if aggregates.contains(name.name.as_str()));
        }
    });
    if !reads_aggregate {
        return None;
    }
    let (ivar, _) = parse_counted_for(init, cond, step, 4)?;
    let body_items = loop_body_items(body)?;
    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body_items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    if writes.contains_key(&ivar)
        || incdec.contains(&ivar)
        || addr_taken.contains(&ivar)
        || asm_mentioned.contains(&ivar)
    {
        return None;
    }
    try_unroll_for_stmt(init, cond, step, body, 4)
}

fn unroll_in_stmt(body: &mut Stmt, max_trip: usize) {
    if let Stmt::Block { b, .. } = body {
        unroll_block(b, max_trip);
    }
}

fn try_unroll_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    max_trip: usize,
) -> Option<Vec<BlockItem>> {
    let (ivar, trip) = parse_counted_for(init, cond, step, max_trip)?;
    let body_items = loop_body_items(body)?;
    if trip == 0 || trip > max_trip || !unroll_body_is_safe(&body_items) {
        return None;
    }
    // 体内写 `ivar` / 自增自减它 / 取 `&ivar` / 在 asm 里提到它时不能展开：
    // `subst_induction` 会把**左值**也换成常量（`i = 5` 变成 `5 = 5`），而
    // `&i` 变成 `&0`。初版漏了这条判据，实测
    // `for (i=0;i<2;i++){ s+=10; i=5; }` 在 -O3 直接错值（应为 10、i 为 6）。
    {
        let mut writes = HashMap::new();
        let mut addr_taken = HashSet::new();
        let mut asm_mentioned = HashSet::new();
        let mut incdec = HashSet::new();
        crate::opt::scan_copy_facts_items(
            &body_items,
            &mut writes,
            &mut addr_taken,
            &mut asm_mentioned,
            &mut incdec,
        );
        if writes.contains_key(&ivar)
            || incdec.contains(&ivar)
            || addr_taken.contains(&ivar)
            || asm_mentioned.contains(&ivar)
        {
            return None;
        }
    }
    // 只展开归纳变量在 for 头里声明的形态 (`for (int i = 0; ...)`)。它的作用域随
    // 循环结束，循环之后不可能被读，因此不需要补写终值。
    //
    // 外置归纳变量 (`int i; for (i = 0; ...)`) 不展开。展开后必须把 `i` 补成 trip
    // （`execute/20050502-2.c` 的 `x[i + i]`），但这条补写在 SSA 里是一条无读者的
    // 存储：寄存器分配会把它分到 `return` 仍在读的活跃变量同一个家，实际发射时
    // 把那个活跃值冲掉（实测 `for (i=0;i<4;i++){...} return s + n;` 在 -O3 得 11
    // 而不是 53，`ssa_pipe_rotation.c::rot_short` 即此形状）。保持原循环即可，
    // 归纳变量由循环自己的 `i++` 递增，语义天然正确。
    let init = init?;
    let Stmt::Block { b, .. } = init else {
        return None;
    };
    let mut items: Vec<BlockItem> = b.items.clone();
    for k in 0..trip {
        // 逐份先构造到本地副本: 任一条目替换不了就得整条不展开, 不能只丢一个
        // 条目 (那会丢掉循环体的一部分语义)。
        let mut copy: Vec<BlockItem> = Vec::with_capacity(body_items.len());
        for bi in &body_items {
            {
                let rewritten = subst_induction(bi, &ivar, k as i128)?;
                copy.push(rewritten)
            }
        }
        items.extend(copy);
    }
    Some(items)
}

// O3 单轮 peel（保守形态）
//
// 与 unroll 的区别：unroll 要求 trip count 是编译期常量，peel 处理符号上界
// (`i < n`)。只剥第一轮：生成守卫 `if (0 < n) { BODY[i:=0] }` + 残余循环
// `for (i = 1; i < n; i++) BODY`。收益是首轮专属分支（`if (i == 0)`）在
// prologue 里被常量折叠、在残余体里被消掉。
//
// 安全纪律（任一不满足就整条放弃，原循环不动）：
//   * cond 必须是 `i < bound`，bound 是不含 i 的简单标识符（重复求值无副作用）；
//   * body 通过 `unroll_body_is_safe`（无悬空 break/continue/goto/label）；
//   * body 不写 i、不取 &i（否则 `subst_induction` 会产出 `0 = x` / `&0` 这类无效 AST）；
//   * `subst_induction` 对 body 每条 BlockItem 全有或全无成功。

/// peel 驱动：递归 Block，对 For 先试 peel，失败则下钻 body。
fn peel_block(block: &mut Block) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                if let Some(peeled) = try_peel_first_for_stmt(
                    init.as_deref(),
                    cond.as_deref(),
                    step.as_deref(),
                    body.as_ref(),
                    &span,
                ) {
                    out.extend(peeled);
                    continue;
                }
                peel_in_stmt(body.as_mut());
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                peel_block(&mut b);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

fn peel_in_stmt(body: &mut Stmt) {
    if let Stmt::Block { b, .. } = body {
        peel_block(b);
    }
}

/// `cond` 是否为 `ivar < bound`，bound 是不含 ivar 的简单标识符。
fn peel_cond_is_simple(cond: &Expr, ivar: &str) -> bool {
    match cond {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            let lhs_ok = matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar);
            let rhs_ok = matches!(r.as_ref(), Expr::Ident { name, .. } if name.name != ivar);
            lhs_ok && rhs_ok && !crate::semantics::expr_has_side_effects(r)
        },
        _ => false,
    }
}

/// body 是否写 ivar 或取 &ivar（这两种形态 `subst_induction` 会产出无效 AST）。
fn peel_body_is_safe(items: &[BlockItem], ivar: &str) -> bool {
    if !unroll_body_is_safe(items) {
        return false;
    }
    // `subst_induction` 会把 ivar 的每次出现都换成常量；若它出现在赋值左值、
    // 自增目标或取址操作数上，替换后就是 `0 = x` / `&0` 这类非法 AST。
    items.iter().all(|it| peel_item_has_no_ivar_write(it, ivar))
}

fn peel_item_has_no_ivar_write(item: &BlockItem, ivar: &str) -> bool {
    match item {
        BlockItem::Stmt(s) => peel_stmt_has_no_ivar_write(s, ivar),
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .is_none_or(|e| peel_expr_has_no_ivar_write(e, ivar)),
        _ => true,
    }
}

fn peel_stmt_has_no_ivar_write(s: &Stmt, ivar: &str) -> bool {
    match s {
        Stmt::Expr { e, .. } => peel_expr_has_no_ivar_write(e, ivar),
        Stmt::Return { val, .. } => val
            .as_ref()
            .is_none_or(|e| peel_expr_has_no_ivar_write(e, ivar)),
        Stmt::Block { b, .. } => b
            .items
            .iter()
            .all(|it| peel_item_has_no_ivar_write(it, ivar)),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            peel_expr_has_no_ivar_write(cond, ivar)
                && peel_stmt_has_no_ivar_write(then_, ivar)
                && else_
                    .as_ref()
                    .is_none_or(|e| peel_stmt_has_no_ivar_write(e, ivar))
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .is_none_or(|i| peel_stmt_has_no_ivar_write(i, ivar))
                && cond
                    .as_ref()
                    .is_none_or(|e| peel_expr_has_no_ivar_write(e, ivar))
                && step
                    .as_ref()
                    .is_none_or(|e| peel_expr_has_no_ivar_write(e, ivar))
                && peel_stmt_has_no_ivar_write(body, ivar)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            peel_expr_has_no_ivar_write(cond, ivar) && peel_stmt_has_no_ivar_write(body, ivar)
        },
        Stmt::Switch { cases, .. } => cases.iter().all(|c| {
            c.body
                .items
                .iter()
                .all(|it| peel_item_has_no_ivar_write(it, ivar))
        }),
        // 其余形态（break/continue/goto/label/asm/EH）已在 `unroll_body_is_safe`
        // 里拒收；到这里只剩下没有表达式子项的语句。
        _ => true,
    }
}

fn peel_expr_has_no_ivar_write(e: &Expr, ivar: &str) -> bool {
    let is_ivar = |x: &Expr| matches!(x, Expr::Ident { name, .. } if name.name == ivar);
    match e {
        Expr::Assign { l, r, .. } => !is_ivar(l) && peel_expr_has_no_ivar_write(r, ivar),
        Expr::PreInc { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::AddrOf { e: x, .. } => !is_ivar(x),
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            peel_expr_has_no_ivar_write(l, ivar) && peel_expr_has_no_ivar_write(r, ivar)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            peel_expr_has_no_ivar_write(cond, ivar)
                && peel_expr_has_no_ivar_write(then_, ivar)
                && peel_expr_has_no_ivar_write(else_, ivar)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => peel_expr_has_no_ivar_write(x, ivar),
        Expr::Call { callee, args, .. } => {
            peel_expr_has_no_ivar_write(callee, ivar)
                && args.iter().all(|a| peel_expr_has_no_ivar_write(a, ivar))
        },
        // 未知形态：`subst_induction` 也会拒收，这里放行无所谓。
        _ => true,
    }
}

/// 把 init 里的 `ivar = 0` 改成 `ivar = 1`（只改那个字面量，其余逐字保留）。
fn set_peel_init_to_one(init: &mut Stmt, ivar: &str) -> bool {
    match init {
        Stmt::Expr {
            e: Expr::Assign { l, r, .. },
            ..
        } => {
            if !matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar) {
                return false;
            }
            match r.as_mut() {
                Expr::Int { v, .. } if *v == 0 => {
                    *v = 1;
                    true
                },
                _ => false,
            }
        },
        Stmt::Block { b, .. } if b.items.len() == 1 => match &mut b.items[0] {
            BlockItem::Decl(Decl::Var(v)) if v.name.name == ivar => match v.init.as_mut() {
                Some(Expr::Int { v, .. }) if *v == 0 => {
                    *v = 1;
                    true
                },
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

/// 尝试把 `for (i = 0; i < bound; i++) BODY` 剥出第一轮。
fn try_peel_first_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    for_span: &Span,
) -> Option<Vec<BlockItem>> {
    let ivar = init_stmt_var(init?)?;
    if !is_inc_step(step?, &ivar) {
        return None;
    }
    let cond = cond?;
    if !peel_cond_is_simple(cond, &ivar) {
        return None;
    }
    let body_items = loop_body_items(body)?;
    if !peel_body_is_safe(&body_items, &ivar) {
        return None;
    }

    // 守卫：cond 代入 i=0 → `0 < bound`。
    let mut guard_cond = cond.clone();
    if !rewrite_expr_ivars(&mut guard_cond, &ivar, 0) {
        return None;
    }
    // 首轮体：subst_induction 全有或全无。
    let mut prologue_items = Vec::with_capacity(body_items.len());
    for bi in &body_items {
        prologue_items.push(subst_induction(bi, &ivar, 0)?);
    }
    let guard = Stmt::If {
        cond: guard_cond,
        then_: Box::new(Stmt::Block {
            b: Block {
                items: prologue_items,
                span: for_span.clone(),
            },
            span: for_span.clone(),
        }),
        else_: None,
        span: for_span.clone(),
    };

    // 残余循环：原样克隆，只把 init 的 0 改成 1。
    let mut residual_init = init?.clone();
    if !set_peel_init_to_one(&mut residual_init, &ivar) {
        return None;
    }
    let residual = Stmt::For {
        init: Some(Box::new(residual_init)),
        cond: Some(Box::new(cond.clone())),
        step: Some(Box::new(step?.clone())),
        body: Box::new(body.clone()),
        span: for_span.clone(),
    };

    Some(vec![BlockItem::Stmt(guard), BlockItem::Stmt(residual)])
}

fn loop_body_items(body: &Stmt) -> Option<Vec<BlockItem>> {
    match body {
        Stmt::Block { b, .. } => Some(b.items.clone()),
        other => Some(vec![BlockItem::Stmt(other.clone())]),
    }
}

/// 展开前检查: 体内是否存在「绑定到本循环」的控制流, 或无法安全复制的形态。
///
/// `break`/`continue` 只在**没有被更内层的循环/switch 屏蔽**时绑定本循环: 旧实现
/// 只看循环体的**直接**条目, 于是 `for (i<4) { if (x) break; }` 会被展开成四份带
/// `break` 的语句 —— 展开后已没有本循环, 那个 `break` 于是绑到更外层的循环/switch
/// (或直接变成悬空 break), 静默改变控制流。`goto`/标签/asm-goto/EH 形态把复制体
/// 里的标签重名 (汇编器报错) 或跨副本跳转, 一律放弃。
///
/// `return` 则是**可安全复制**的: 原来第一次迭代就退出函数, 展开后第一份副本同样
/// 立即退出, 后续副本不可达 (仅体积代价)。
fn unroll_body_is_safe(items: &[BlockItem]) -> bool {
    items.iter().all(|it| unroll_item_is_safe(it, false, false))
}
