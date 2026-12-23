// src/pass_probe.rs —— `DCC_PASS_STATS=1` 下的优化管线体检。
//
// `-O1`/`-O2` 相对 `-O0` 的编译时间差距（内核全树实测约 10×）必须
// 落到**具体 pass** 上，才能回答「删 pass」还是「补 cost model」。两条现成的路都不够：
//   * `perf`：release 产物 `strip = "symbols"`（见 Cargo.toml），拿不到 pass 级符号；
//     即使带符号，抽样也只能给时间、给不出「这个 pass 到底改没改东西」。
//   * `DCC_OPT_SKIP` 逐个关掉重编：拿到的是墙钟差，且一次实验 = pass 数 × 重编，
//     噪声还会把「本来就没命中的 pass」和「命中了但很便宜」搅在一起。
// 这里在 **pass 调用点**直接测两件事：墙钟时间 + 是否真改了模块。
//   * AST 层 pass 大多不汇报改动 ⇒ 用**结构指纹**判（模块前后指纹是否相同）；
//   * SSA 层每个 pass 本来就返回 `bool`（:passes 顶部契约）⇒ 直接采信。
//
// 纪律与 `DCC_DUMP_PASS` / `DCC_OPT_SKIP` 相同：只在环境变量开启时运行，
// 不参与任何判据，不进产物字节。关闭时每个调用点只多一次 `OnceLock` 读 + 分支。
//
// 输出（stderr，一行一个 pass，按耗时降序）：
//   PASSSTAT|level=2|pass=fold_constants|calls=1|hits=1|hit_pct=100.0|ms=12.345|hit_ms=12.345|miss_ms=0.000

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::ast::{Block, BlockItem, Decl, Expr, Program, Stmt};
use crate::ir::Module;

#[derive(Default, Clone, Copy)]
struct Stat {
    calls: u64,
    hits: u64,
    ns: u128,
    hit_ns: u128,
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static LEVEL: AtomicU8 = AtomicU8::new(0);
static STATS: Mutex<BTreeMap<&'static str, Stat>> = Mutex::new(BTreeMap::new());

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("DCC_PASS_STATS")
            .map(|v| v != "0" && !v.is_empty())
            .unwrap_or(false)
    })
}

/// stats 与 ledger 任一打开就走计时路径；两者都关时每个调用点仍只有
/// 两次 `OnceLock`/`Cell` 读加分支，不进产物字节。
fn tracking() -> bool {
    enabled() || ledger_enabled()
}

/// 每个模块的优化入口调一次：记下 -O 档、清空上一模块的累计，
/// 并用**当前真树**复位 pass 管理器的 gate 读数（循环/内建调用存在性）。
/// ledger 与 stats 独立开关：即使 `DCC_PASS_STATS` 关着，`DCC_PASS_LEDGER` 仍可单独用。
pub(crate) fn begin(level: u8, prog: &Program) {
    LEVEL.store(level, Ordering::Relaxed);
    MANAGER.with(|m| m.borrow_mut().reset(level, prog));
    if !enabled() {
        return;
    }
    STATS.lock().unwrap().clear();
}

fn record(name: &'static str, hit: bool, ns: u128) {
    let mut g = STATS.lock().unwrap();
    let st = g.entry(name).or_default();
    st.calls += 1;
    st.ns += ns;
    if hit {
        st.hits += 1;
        st.hit_ns += ns;
    }
}

// ─────────────────────────── Pass 管理器 ───────────────────────────
//
// `probe`/`probe_fn` 只解决「这个 pass 花了多久、改没改」。但一个 pass 还需要三件
// 与时序强相关的东西，散落在 opt.rs 的各个 `if` 里容易写漏：
//   * **gate**：本模块是否值得跑（事实判据 / 上游是否命中）；
//   * **独立 dump 名**：`DCC_DUMP_PASS` 用的名字可以与 stats 名不同（同一 pass 的
//     多次调用用 `#N` 区分 stats，dump 却共用一个名字）；
//   * **脏位联动**：IR 自上次运行以来没变过 ⇒ 不必再跑。
// 这里把三者收进一张静态表 + 一个 per-TU 管理器，调用点只查 `gate(name)`，
// 命中后再照旧 `probe`。`DCC_PASS_LEDGER=1` 在退出时打印每个 pass 的
// 「跑/没跑 + 原因 + 耗时」，与 `DCC_PASS_STATS` 正交（后者只管真跑了的时间）。

/// gate 的读数。每个 pass 只应看**精确可判**的位；不精确的判据宁可不进这里。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GateEnv {
    pub(crate) level: u8,
    pub(crate) has_loop: bool,
    pub(crate) has_builtin_constant_p: bool,
    /// 事实集版本号：任何 `Invalidates` pass 跑完都会 +1。
    pub(crate) facts_epoch: u64,
}

pub(crate) type GateFn = fn(&GateEnv, &HashSet<&'static str>) -> bool;

/// 一个 pass 的静态描述。`min_level` 与 `gate` 都是「运行条件」，
/// `dump` 是独立于 stats 键的 dump 名。
#[derive(Clone, Copy)]
pub(crate) struct PassDef {
    pub(crate) name: &'static str,
    pub(crate) dump: &'static str,
    pub(crate) min_level: u8,
    pub(crate) gate: GateFn,
}

fn gate_always(_: &GateEnv, _: &HashSet<&'static str>) -> bool {
    true
}
fn gate_has_loop(e: &GateEnv, _: &HashSet<&'static str>) -> bool {
    e.has_loop
}
fn gate_has_builtin_constant_p(e: &GateEnv, _: &HashSet<&'static str>) -> bool {
    e.has_builtin_constant_p
}
/// 脏位闸：IR 自上次缓存失效以来没变过就不跑。与 `opt.rs` 已有的
/// `unreach_dirty` 位并用——前者管「事实集版本」，后者管「具体语句形状」。
fn gate_dirty(e: &GateEnv, _: &HashSet<&'static str>) -> bool {
    // 事实集为 1 表示刚建好、尚无 pass 改写；真正的「脏」是 epoch 前进过。
    e.facts_epoch > 1
}

/// 静态 pass 表。名字与 `opt.rs` 的 `facts::run_pass("…")` 调用点一一对应；
/// 未登记的名字走默认描述（永远运行、dump 名 = stats 名），所以加表不会改变
/// 任何未登记 pass 的行为。`#N` 后缀只在查表时剥掉（`facts::pass_policy` 同口径）。
pub(crate) static PASS_DEFS: &[PassDef] = &[
    PassDef {
        name: "fold_compare_identities",
        dump: "fold_compare_identities",
        min_level: 0,
        gate: gate_always,
    },
    PassDef {
        name: "fold_const_return_calls",
        dump: "fold_const_return_calls",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "printf_return_value",
        dump: "printf_return_value",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "propagate_function_pointer_locals",
        dump: "propagate_function_pointer_locals",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "ipa_specialize",
        dump: "ipa_specialize",
        min_level: 2,
        gate: gate_always,
    },
    PassDef {
        name: "function_inline",
        dump: "function_inline",
        min_level: 0,
        gate: gate_always,
    },
    PassDef {
        name: "fold_unused_pure_calls",
        dump: "fold_unused_pure_calls",
        min_level: 2,
        gate: gate_always,
    },
    PassDef {
        name: "fold_asm_immediate_consts",
        dump: "fold_asm_immediate_consts",
        min_level: 0,
        gate: gate_always,
    },
    PassDef {
        name: "drop_unused_static_inline_defs",
        dump: "drop_unused_static_inline_defs",
        min_level: 0,
        gate: gate_always,
    },
    PassDef {
        name: "ipa_modref",
        dump: "ipa_modref",
        min_level: 1,
        gate: gate_has_builtin_constant_p,
    },
    PassDef {
        name: "loop_opt",
        dump: "loop_opt",
        min_level: 1,
        gate: gate_has_loop,
    },
    PassDef {
        name: "propagate_const_locals_in_conditions",
        dump: "propagate_const_locals_in_conditions",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "bit_ccp",
        dump: "bit_ccp",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "eliminate_unreachable",
        dump: "eliminate_unreachable",
        min_level: 1,
        gate: gate_dirty,
    },
    PassDef {
        name: "fold_nonnull_aggregate_conditions",
        dump: "fold_nonnull_aggregate_conditions",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "fold_aggregate_value_conditions",
        dump: "fold_aggregate_value_conditions",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "propagate_const_stores_forward",
        dump: "propagate_const_stores_forward",
        min_level: 1,
        gate: gate_always,
    },
    PassDef {
        name: "run_ssa_passes",
        dump: "run_ssa_passes",
        min_level: 1,
        gate: gate_always,
    },
];

pub(crate) fn pass_def(name: &str) -> Option<&'static PassDef> {
    let base = name.split('#').next().unwrap_or(name);
    PASS_DEFS.iter().find(|d| d.name == base)
}

/// 没登记的 pass 用这个默认描述；不能返回引用到临时值，所以调用点统一走
/// [`def_for`] 拿一份拷贝。
pub(crate) fn def_for(name: &'static str) -> PassDef {
    pass_def(name).copied().unwrap_or(PassDef {
        name,
        dump: name,
        min_level: 0,
        gate: gate_always,
    })
}

/// `DCC_DUMP_PASS` 的别名解析：同一个 stats 名（`x#3`）共用 dump 名。
pub(crate) fn dump_name(name: &str) -> &str {
    pass_def(name).map(|d| d.dump).unwrap_or(name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkipReason {
    Ran,
    OptSkip,
    Level,
    Gate,
    DirtyClean,
}

#[derive(Clone, Debug)]
struct PassRecord {
    name: &'static str,
    dump: &'static str,
    reason: SkipReason,
    ns: u128,
}

#[derive(Default)]
struct PassManager {
    env: GateEnv,
    /// 已经真正跑过且报告改动的 pass。gate 用它做「上游命中」判据。
    changed: HashSet<&'static str>,
    ledger: Vec<PassRecord>,
}

impl PassManager {
    fn new() -> Self {
        Self::default()
    }

    fn reset(&mut self, level: u8, prog: &Program) {
        self.env = GateEnv {
            level,
            has_loop: crate::facts::any_func_has_loop(prog),
            has_builtin_constant_p: crate::facts::any_func_has_builtin_constant_p(prog),
            facts_epoch: 1,
        };
        self.changed.clear();
        self.ledger.clear();
    }

    /// 由 `facts::post_pass` 在 `Invalidates` 后调用：推进事实版本，使
    /// `gate_dirty` 能区分「自上次以来 IR 变过」。
    fn bump_facts_epoch(&mut self) {
        self.env.facts_epoch = self.env.facts_epoch.wrapping_add(1);
    }

    fn decide(&mut self, name: &'static str) -> SkipReason {
        let def = def_for(name);
        let reason = if opt_skip(name) {
            SkipReason::OptSkip
        } else if def.min_level > self.env.level {
            SkipReason::Level
        } else if !(def.gate)(&self.env, &self.changed) {
            // 区分「事实门」与「脏位门」：两者在 ledger 里要能分别计数。
            if (def.gate as *const ()) == (gate_dirty as *const ()) {
                SkipReason::DirtyClean
            } else {
                SkipReason::Gate
            }
        } else {
            SkipReason::Ran
        };
        self.ledger.push(PassRecord {
            name: def.name,
            dump: def.dump,
            reason,
            ns: 0,
        });
        reason
    }

    fn finish(&mut self, name: &'static str, hit: bool, ns: u128) {
        if hit {
            let base = name.split('#').next().unwrap_or(name);
            if let Some(slot) = PASS_DEFS.iter().find(|d| d.name == base) {
                self.changed.insert(slot.name);
            }
        }
        if let Some(rec) = self
            .ledger
            .iter_mut()
            .rev()
            .find(|r| r.name == def_for(name).name)
        {
            rec.ns += ns;
        }
    }
}

fn opt_skip(name: &str) -> bool {
    static SKIP: OnceLock<HashSet<String>> = OnceLock::new();
    SKIP.get_or_init(|| {
        std::env::var("DCC_OPT_SKIP")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    })
    .contains(name)
}

thread_local! {
    static MANAGER: RefCell<PassManager> = RefCell::new(PassManager::new());
    static LEDGER_ENABLED: OnceLock<bool> = const { OnceLock::new() };
}

fn ledger_enabled() -> bool {
    LEDGER_ENABLED.with(|v| {
        *v.get_or_init(|| {
            std::env::var("DCC_PASS_LEDGER")
                .map(|v| v != "0" && !v.is_empty())
                .unwrap_or(false)
        })
    })
}

/// 查询 gate；返回 `false` 时调用点必须跳过 pass。`name` 用 `'static`
/// 是因为它同时是 stats 键与 ledger 键（与 `probe` 的口径一致）。
pub(crate) fn gate(name: &'static str) -> bool {
    MANAGER.with(|m| m.borrow_mut().decide(name) == SkipReason::Ran)
}

/// pass 真正跑完后登记时间/命中。由 [`probe`] / [`probe_fn`] 自动调用。
fn finish(name: &'static str, hit: bool, ns: u128) {
    MANAGER.with(|m| m.borrow_mut().finish(name, hit, ns));
}

/// 由 `facts::post_pass` 在 `Invalidates` 后推进脏位版本。
pub(crate) fn bump_facts_epoch() {
    MANAGER.with(|m| m.borrow_mut().bump_facts_epoch());
}

fn ledger_flush() {
    if !ledger_enabled() {
        return;
    }
    MANAGER.with(|m| {
        let m = m.borrow();
        for r in &m.ledger {
            eprintln!(
                "PASSLEDGER|pass={}|dump={}|ran={}|reason={:?}|ms={:.3}",
                r.name,
                r.dump,
                r.reason == SkipReason::Ran,
                r.reason,
                r.ns as f64 / 1e6
            );
        }
    });
}

/// 模块级 pass：前后各算一次结构指纹，指纹变化即「命中」。
pub(crate) fn probe<T>(name: &'static str, m: &mut Module, f: impl FnOnce(&mut Module) -> T) -> T {
    if !tracking() {
        return f(m);
    }
    let before = fp_module(m);
    let t0 = std::time::Instant::now();
    let r = f(m);
    let ns = t0.elapsed().as_nanos();
    let after = fp_module(m);
    record(name, before != after, ns);
    finish(name, before != after, ns);
    r
}

/// `bool` 返回值的 pass：`true` 即命中（SSA 层的既有契约）。
pub(crate) trait Hit {
    fn hit(&self) -> Option<bool>;
}
impl Hit for bool {
    fn hit(&self) -> Option<bool> {
        Some(*self)
    }
}
impl Hit for () {
    fn hit(&self) -> Option<bool> {
        None
    }
}

/// 函数级 pass：时间照测；返回值是 `bool` 时顺带记命中，其余类型只记时间。
pub(crate) fn probe_fn<R: Hit>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !tracking() {
        return f();
    }
    let t0 = std::time::Instant::now();
    let r = f();
    let ns = t0.elapsed().as_nanos();
    let hit = r.hit().unwrap_or(false);
    record(name, hit, ns);
    finish(name, hit, ns);
    r
}

/// 子阶段计时守卫：`DCC_PASS_STATS` 关闭时 [`span`] 返回 `None`，调用点只剩一次
/// `OnceLock` 读 + 分支（与 `probe`/`probe_fn` 同一纪律）。
///
/// 名字用 `<parent>#<phase>`（如 `function_inline#snapshot`），`flush` 的降序表
/// 会把它排在父 pass 旁边——父行仍是「含子阶段」的总时间，子行是其中一段，
/// **不要**把父子相加。
pub(crate) struct Span {
    name: &'static str,
    t0: std::time::Instant,
}

impl Drop for Span {
    fn drop(&mut self) {
        record(self.name, false, self.t0.elapsed().as_nanos());
    }
}

/// 打开一段子阶段计时；统计关闭时返回 `None`（`?` 用不上，调用点写 `let _s = …;`
/// 即可——守卫在作用域结束时自动记账）。
pub(crate) fn span(name: &'static str) -> Option<Span> {
    if !enabled() {
        return None;
    }
    Some(Span {
        name,
        t0: std::time::Instant::now(),
    })
}

/// 诊断探针：统计「每个函数被构建了几次 SSA IR」。
///
/// `DCC_SSA_BUILD_COUNT=1` 时按函数名累计，进程退出时打印直方图。用途是
/// 量化「探针遍 + 真实遍」的双重构建代价——`build_from_func_mode` 先建一遍
/// 收集取址事实，若有取址则再重建一遍；无取址时本可省掉第二遍。
/// 只读诊断，不进产物字节。
fn build_counts() -> &'static Mutex<BTreeMap<String, u32>> {
    static COUNTS: OnceLock<Mutex<BTreeMap<String, u32>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(crate) fn count_build(fname: &str) {
    build_counts()
        .lock()
        .unwrap()
        .entry(fname.to_string())
        .and_modify(|c| *c += 1)
        .or_insert(1);
}

/// 打印 `count_build` 采集的直方图（由驱动在收尾时调用）。
pub(crate) fn flush_build_counts() {
    if std::env::var_os("DCC_SSA_BUILD_COUNT").is_none() {
        return;
    }
    let g = build_counts().lock().unwrap();
    if g.is_empty() {
        return;
    }
    let mut hist: BTreeMap<u32, usize> = BTreeMap::new();
    let mut total = 0u64;
    for c in g.values() {
        *hist.entry(*c).or_insert(0) += 1;
        total += *c as u64;
    }
    eprintln!("SSA-BUILD-COUNT functions={} total_builds={}", g.len(), total);
    for (per, n) in &hist {
        eprintln!("SSA-BUILD-COUNT builds_per_fn={per} functions={n}");
    }
}

/// 打印本模块的体检表并清空（stats 与 ledger 各自按开关打印）。
pub(crate) fn flush(tag: &str) {
    ledger_flush();
    if !enabled() {
        return;
    }
    let mut g = STATS.lock().unwrap();
    if g.is_empty() {
        return;
    }
    let level = LEVEL.load(Ordering::Relaxed);
    let mut rows: Vec<(&'static str, Stat)> = g.iter().map(|(k, v)| (*k, *v)).collect();
    // 按耗时降序：报告的表头就是「先砍谁」。
    rows.sort_by(|a, b| b.1.ns.cmp(&a.1.ns).then(a.0.cmp(b.0)));
    for (name, st) in rows {
        let ms = st.ns as f64 / 1e6;
        let hit_ms = st.hit_ns as f64 / 1e6;
        let pct = if st.calls == 0 {
            0.0
        } else {
            100.0 * st.hits as f64 / st.calls as f64
        };
        eprintln!(
            "PASSSTAT|level={level}|pass={name}|{tag}calls={}|hits={}|hit_pct={pct:.1}|ms={ms:.3}|hit_ms={hit_ms:.3}|miss_ms={:.3}",
            st.calls,
            st.hits,
            ms - hit_ms
        );
    }
    g.clear();
}

// 结构指纹
//
// 目的只有一个：判「这次 pass 调用有没有改动模块」。因此只混入**优化会改的**东西
// （语句/表达式形状、整型常量值、标识符名、标签/跳转目标），不混类型与 span：
// 类型不参与这些 pass 的判据，span 则会被内联整段重写而不代表语义变化。

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 门禁断言用：把结构指纹暴露给 `opt.rs`（`DCC_GATE_CHECK`/debug 下证明
/// 「门判为可跳过 ≡ 跑一遍也不改树」）。口径与 `probe` 的命中判定同一条。
pub(crate) fn module_fingerprint(m: &Module) -> u64 {
    fp_module(m)
}

fn fp_module(m: &Module) -> u64 {
    let mut h = FNV_OFFSET;
    for d in &m.source().decls {
        match d {
            Decl::Func(f) => {
                mix(&mut h, 1);
                mix_str(&mut h, &f.name.name);
                if let Some(b) = &f.body {
                    fp_block(b, &mut h);
                }
            },
            Decl::Var(v) => {
                mix(&mut h, 2);
                mix_str(&mut h, &v.name.name);
                if let Some(e) = &v.init {
                    fp_exprs(e, &mut h);
                }
            },
            // 类型定义 / 文件级 asm 不是这些 pass 的改写对象；只按「是否存在」入账。
            _ => mix(&mut h, 3),
        }
    }
    h
}

fn fp_block(b: &Block, h: &mut u64) {
    mix(h, 0xb10c);
    for it in &b.items {
        fp_item(it, h);
    }
}

fn fp_item(it: &BlockItem, h: &mut u64) {
    match it {
        BlockItem::Stmt(s) => fp_stmt(s, h),
        BlockItem::Decl(Decl::Func(f)) => {
            mix(h, 4);
            mix_str(h, &f.name.name);
            if let Some(b) = &f.body {
                fp_block(b, h);
            }
        },
        BlockItem::Decl(Decl::Var(v)) => {
            mix(h, 5);
            mix_str(h, &v.name.name);
            if let Some(e) = &v.init {
                fp_exprs(e, h);
            }
        },
        BlockItem::Decl(_) => mix(h, 6),
    }
}

fn fp_case(c: &crate::ast::Case, h: &mut u64) {
    if let Some(e) = &c.val {
        fp_exprs(e, h);
    }
    if let Some(e) = &c.range_end {
        fp_exprs(e, h);
    }
    fp_block(&c.body, h);
}

fn fp_stmt(s: &Stmt, h: &mut u64) {
    mix_disc(h, s);
    match s {
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                fp_exprs(e, h);
            }
        },
        Stmt::Expr { e, .. } => fp_exprs(e, h),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            fp_exprs(cond, h);
            fp_stmt(then_, h);
            if let Some(x) = else_ {
                fp_stmt(x, h);
            }
        },
        Stmt::While { cond, body, .. } => {
            fp_exprs(cond, h);
            fp_stmt(body, h);
        },
        Stmt::Do { body, cond, .. } => {
            fp_stmt(body, h);
            fp_exprs(cond, h);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                fp_stmt(i, h);
            }
            if let Some(c) = cond {
                fp_exprs(c, h);
            }
            if let Some(s2) = step {
                fp_exprs(s2, h);
            }
            fp_stmt(body, h);
        },
        Stmt::Block { b, .. } => fp_block(b, h),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Fallthrough { .. } => {},
        Stmt::Goto { target, .. } => mix_str(h, &target.name),
        Stmt::GotoIndirect { expr, .. } => fp_exprs(expr, h),
        Stmt::Label { name, stmt, .. } => {
            mix_str(h, &name.name);
            fp_stmt(stmt, h);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            fp_exprs(expr, h);
            for c in cases {
                fp_case(c, h);
            }
            for it in prelude {
                fp_item(it, h);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                asm_str,
                outputs,
                inputs,
                goto_labels,
                ..
            } = &**data;
            mix_str(h, asm_str);
            for e in outputs.iter().chain(inputs.iter()) {
                fp_exprs(e, h);
            }
            for l in goto_labels {
                mix_str(h, &l.name);
            }
        },
        Stmt::Invoke {
            call, landing_pad, ..
        } => {
            fp_stmt(call, h);
            if let Some(l) = landing_pad {
                mix_str(h, &l.name);
            }
        },
        Stmt::EhLandingPad {
            label,
            object,
            selector,
            ..
        } => {
            mix_str(h, &label.name);
            fp_exprs(object, h);
            fp_exprs(selector, h);
        },
    }
}

/// 表达式子树：借 `opt::walk_expr_ref` 的穷举遍历（含 `StmtExpr` 里的块），
/// 每个节点混入变体判别 + 少量「优化会改」的载荷。
fn fp_exprs(e: &Expr, h: &mut u64) {
    crate::opt::walk_expr_ref(e, &mut |x| {
        mix_disc(h, x);
        match x {
            Expr::Int { v, .. } => mix(h, *v as u64),
            Expr::Ident { name, .. } => mix_str(h, &name.name),
            _ => {},
        }
    });
}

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

fn mix_disc<T>(h: &mut u64, v: &T) {
    let mut dh = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(v).hash(&mut dh);
    mix(h, dh.finish());
}

#[cfg(test)]
mod manager_tests {
    use super::*;

    fn prog(src: &str) -> Program {
        let (p, diags) = crate::parser::parse(src.as_bytes(), "<pass-probe-test>");
        assert!(diags
            .iter()
            .all(|d| d.sev != crate::diagnostics::Severity::Error));
        p
    }

    #[test]
    fn pass_def_strips_hash_suffix() {
        assert_eq!(
            dump_name("propagate_const_locals_in_conditions#3"),
            "propagate_const_locals_in_conditions"
        );
        assert_eq!(dump_name("unregistered"), "unregistered");
        assert_eq!(def_for("loop_opt").min_level, 1);
    }

    #[test]
    fn gate_reads_module_facts_and_level() {
        let p = prog("int f(int x){ return x + 1; }");
        begin(1, &p);
        assert!(!gate("loop_opt"), "无循环模块应跳过 loop_opt");
        assert!(!gate("ipa_modref"), "无 __builtin_constant_p 应跳过 ipa_modref");
        assert!(gate("bit_ccp"), "已登记且无门控的 pass 应运行");

        let p2 = prog("int f(int x){ int i=0; while(i<x) i++; return i; }");
        begin(1, &p2);
        assert!(gate("loop_opt"), "有循环模块应运行 loop_opt");
        // -O0 下 level 门生效
        begin(0, &p2);
        assert!(!gate("loop_opt"), "-O0 应被 min_level 拦下");
    }

    #[test]
    fn gate_tracks_facts_epoch_for_dirty_linkage() {
        let p = prog("int f(void){ return 0; }");
        begin(1, &p);
        // 事实集刚建好（epoch=1）⇒ 尚未变脏
        assert!(!gate("eliminate_unreachable"));
        // 一个 Invalidates pass 跑完 ⇒ 脏位前进
        bump_facts_epoch();
        assert!(gate("eliminate_unreachable"));
    }

    #[test]
    fn finish_records_upstream_change() {
        let p = prog("int f(void){ return 0; }");
        begin(1, &p);
        finish("function_inline", false, 0);
        MANAGER.with(|m| assert!(!m.borrow().changed.contains("function_inline")));
        finish("function_inline", true, 0);
        MANAGER.with(|m| assert!(m.borrow().changed.contains("function_inline")));
    }
}
