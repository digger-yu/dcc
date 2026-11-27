// src/pass_metrics.rs —— `DCC_PASS_COUNT=1` 下的迭代记账（W43）。
//
// 目的：把「每轮重走整树」从直觉变成可核对的数字。故意**不**用「同一块被访问
// >2 次即 panic」这种判据 —— SCCP 内部就是最多 16 轮不动点
// （`ssa/passes.rs` 的 `sparse_conditional_constant_propagation`），同一块天然
// 会被访问十几轮，那条判据会立刻误报。这里用**按轮次的比例上界**：
//
//     block_visits <= (rounds + 2) * total_blocks
//
// `rounds` 是整树扫描的轮数，`total_blocks` 是该函数 SSA 块数。+2 是给
// 「轮数与块数不是同一时刻采样」留的余量。
//
// 纪律与 `pass_probe` / `DCC_DBG_MEM` 相同：只在环境变量开启时记账，不参与任何
// 判据、不进产物字节；关闭时每个调用点只多一次 `OnceLock` 读 + 分支。
//
// 计数分两类：
//   * `block/function/rounds` 按**线程**存放：`-j` 并行编译时每个 TU 一个线程，
//     `report_tu` 因此天然是「每 TU 一条」，debug 断言也只看到本函数的增量；
//   * `items` 是进程级原子量：整树 AST 走查发生在 codegen 阶段，可能被
//     `DCC_CODEGEN_THREADS` 分发到工作线程，线程局部会丢账。它只用于报告，
//     不参与断言，所以跨线程合并是安全的。

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

static ENABLED: OnceLock<bool> = OnceLock::new();

fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("DCC_PASS_COUNT")
            .map(|v| v == "1")
            .unwrap_or(false)
    })
}

thread_local! {
    static BLOCK_VISITS: Cell<u64> = const { Cell::new(0) };
    static FUNCTION_VISITS: Cell<u64> = const { Cell::new(0) };
    static ROUNDS: Cell<u64> = const { Cell::new(0) };
}

static ITEMS_VISITS: AtomicU64 = AtomicU64::new(0);

fn load(c: &'static std::thread::LocalKey<Cell<u64>>) -> u64 {
    c.with(|v| v.get())
}

fn bump(c: &'static std::thread::LocalKey<Cell<u64>>, n: u64) {
    c.with(|v| v.set(v.get() + n));
}

/// 一个函数进入 pass 管线时的计数快照。`function_leave` 用差值做 debug 断言。
pub struct Scope {
    block0: u64,
    rounds0: u64,
    total_blocks: u64,
}

/// 对每个跑 pass 管线的函数调一次（`ssa::passes::run_with_opts` 入口）。
pub fn function_enter(total_blocks: usize) -> Scope {
    if enabled() {
        bump(&FUNCTION_VISITS, 1);
    }
    Scope {
        block0: if enabled() { load(&BLOCK_VISITS) } else { 0 },
        rounds0: if enabled() { load(&ROUNDS) } else { 0 },
        total_blocks: total_blocks as u64,
    }
}

/// 与 [`function_enter`] 成对调用。
///
/// debug 构建里断言「块访问次数不超过 轮数上界」；release 构建不做断言 ——
/// 「每轮重走整树」作为报告项由 [`report_tu`] 每 TU 打印一条告警。
pub fn function_leave(scope: Scope) {
    if !enabled() {
        return;
    }
    let db = load(&BLOCK_VISITS).saturating_sub(scope.block0);
    let dr = load(&ROUNDS).saturating_sub(scope.rounds0);
    debug_assert!(
        db <= (dr + 2).saturating_mul(scope.total_blocks),
        "pass_metrics: block_visits={db} 超出 (rounds={dr}+2)×blocks={} 的上界",
        scope.total_blocks
    );
}

/// 一次「扫过一个 SSA 块」。
pub fn block_visit() {
    if enabled() {
        bump(&BLOCK_VISITS, 1);
    }
}

/// 一次「整树扫描的一轮」（SCCP 的每个不动点迭代算一轮）。
pub fn round() {
    if enabled() {
        bump(&ROUNDS, 1);
    }
}

/// AST 项列表层面的一次扫描（`items` 是本次扫过的项数）。
pub fn items_visit(items: usize) {
    if enabled() {
        ITEMS_VISITS.fetch_add(items as u64, Ordering::Relaxed);
    }
}

/// 每个 TU 结束时调一次：打印一条告警并清空计数（下个 TU 从 0 开始）。
pub fn report_tu() {
    if !enabled() {
        return;
    }
    let functions = load(&FUNCTION_VISITS);
    let blocks = load(&BLOCK_VISITS);
    let items = ITEMS_VISITS.swap(0, Ordering::Relaxed);
    let rounds = load(&ROUNDS);
    BLOCK_VISITS.with(|v| v.set(0));
    FUNCTION_VISITS.with(|v| v.set(0));
    ROUNDS.with(|v| v.set(0));
    if functions == 0 && items == 0 {
        return;
    }
    // 报告项，不是失败项：release 下每 TU 一条，便于在 `kernel_perf_baseline.sh`
    // 的日志里直接看到「这一 TU 的 pass 重复走查到了什么量级」。
    eprintln!(
        "dcc: warning: pass_metrics(TU): functions={functions} blocks={blocks} \
         items={items} rounds={rounds}（每轮重走整树为报告项，非错误）"
    );
}
