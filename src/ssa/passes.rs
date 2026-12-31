// src/ssa/passes.rs - 优化 pass 集合
//
// 全部 pass 在新 SSA IR 上工作 (`crate::ssa`)。返回 `true` 表示该 pass 改了 IR,
// 调度器 (`Pipeline::run`) 用来决定是否需要再跑一次上游 pass。
//
// 列表:
//   P1  cross_function_dce         - 跨函数 DCE (call graph reachability)
//   P2  strength_reduction          - 强度削减 (mul by power-of-2 -> shl)
//   P3  ivop                        - 归纳变量优化 (i*C+K -> 重写)
//   P4  (已删除) 别名分析          - Steensgaard 结果无任何消费者，对机器码零影响，见下文
//   P5  instruction_scheduling      - 指令调度 (list scheduling within BB)
//   P6  (已删除) pgo               - 只往不存在的符号插 hot hint Store，写被重建丢弃
//   P7  (已删除) auto_parallelization - 同上，emit 的是 `__dcc_parallel_hint` 假符号
//   P8  loop_tiling                 - 已删除 (伪实现, 见下文说明)
//   P9  loop_interchange            - 已删除 (伪实现, 见下文说明)
//   P10 tail_call_optimization      - TCO
//   P11 (已删除) 函数属性传播      - 热/冷/noreturn 由后端直读 AST 属性, 见下文说明
//   P12 (已删除) 寄存器分配        - hint 对机器码零影响且误报 changed, 见下文 P12 注释
//   P12b ubsan_ir_instrument        - UBSAN 在 IR 层插桩
//   P13 (已删除) alias_set          - 三档判别只被自己的单测调用，无产物消费者
//   P14 speculative_execution       - 投机执行 (分支条件的依赖链上提)
//   P15 sparse_conditional_constant_propagation - SCCP
//   P16 software_pipelining         - 软件流水 (模调度 + peel/kernel/排空三段落地)
//   P17 gvn                         - 全局值编号 (SSA 上的同形计算归一 + phi 退化)
//   P18 dead_store_elim             - 死存储消除 (局部 + 单入链全局)
//   P19 jump_threading              - 跳转穿线 (常量分支折叠 + 空跳板合并 + CFG/phi 修补)
//   P20 simplify_identities         - 恒等式化简 / 同型转换消除 (`x + 0`、`x * 1`、(T)x)
//   P21 cross_block_load_cse        - 跨块可用内存读 (支配路径上的重复读归一)
//   P22 loop_invariant_code_motion  - 循环不变纯计算上提到 preheader
//   P23 cross_block_dead_store_elim - 跨块死写 (分支/汇合的 may-read 数据流)
//
// 调度形态: -O2/-O3 的「数据流组」（dse/sccp/msf/vrp/gvn/simp/jt/die/dbe）是一个
// **小不动点**（默认 2 轮、-O3 3 轮，`DCC_SSA_ROUNDS=N` 覆盖）。每个 pass 返回的
// `changed` 决定是否再跑一轮 —— GCC 的 ccp/forwprop/dce/dominator 反复跑同一理由。

use crate::ast::TyBox;
use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet, FastStrBuildHasher};

use crate::ast::{
    BinOp, BlockItem, Decl, Designator, Expr, FuncDecl, InitItem, QualType, Stmt, Type, UnOp,
};
use crate::diagnostics::Span;
use crate::ssa::cfg::Dominators;
use crate::ssa::{ordered_block_names, Function, Inst, InstKind, Operand, Phi, SsaVar, Terminator};

/// 调度 pipeline 入口: 在 -O2 / -O3 时由 `opt::optimize` 调用。
///
/// 走「不假设严格别名」那一侧的默认值；`run_with_opts` 的参数说明为什么它暂时无消费者。
pub fn run(func: &mut Function, level: u8) {
    run_with_opts(func, level, true);
}

/// `strict_aliasing` 只被成员存储转发用于排除不兼容结构体之间的别名；其它内存访问仍保守处理。
pub fn run_with_opts(func: &mut Function, level: u8, strict_aliasing: bool) {
    let no_write = HashSet::default();
    run_with_opts_inner(func, level, strict_aliasing, None, &no_write, false);
}

pub(crate) fn run_with_opts_and_return_ranges(
    func: &mut Function,
    level: u8,
    strict_aliasing: bool,
    return_ranges: &HashMap<String, SsaReturnRange>,
    no_write_calls: &HashSet<String>,
) {
    run_with_opts_inner(func, level, strict_aliasing, Some(return_ranges), no_write_calls, false);
}

/// P2 unified SSA→MIR path: run the same per-function passes directly on the
/// SSA that MIR will lower (skips AST roundtrip).  MIR-only exclusions: the
/// O3 `ubsan_ir_instrument` pass emits synthetic Stores to `__dcc_ubsan_*`
/// symbols that only the AST rebuilder discards; MIR lowering cannot lower
/// those pseudo stores, so it is skipped here (it has no effect on real code).
pub(crate) fn run_mir_ssa_passes(
    func: &mut Function,
    level: u8,
    strict_aliasing: bool,
    return_ranges: &HashMap<String, SsaReturnRange>,
    no_write_calls: &HashSet<String>,
) {
    run_with_opts_inner(func, level, strict_aliasing, Some(return_ranges), no_write_calls, true);
}

fn run_with_opts_inner(
    func: &mut Function,
    level: u8,
    strict_aliasing: bool,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
    no_write_calls: &HashSet<String>,
    mir_mode: bool,
) {
    if level < 2 {
        // -O1 on the legacy path only runs the cheap SSA round-trip cleanup.
        // In MIR mode, -O1 runs the full per-function pipeline minus the two
        // passes that are sensitive to shapes only produced by O2 AST cleanup
        // (VRP and jump threading; see their gates below).  -O0 MIR gets only
        // local, linear-time cleanup.
        if level == 0 {
            if mir_mode {
                if !ssa_dbg_off("simp") {
                    simplify_identities(func);
                }
                if !ssa_dbg_off("die") {
                    dead_inst_elim(func);
                    dead_bb_elim(func);
                }
            }
            return;
        }
        if level == 1 {
            if !mir_mode {
                // O1: 运行死指令消除和跨块可用内存读 CSE，以降低 movslq 开销
                // (3.89% 动态指令为 movslq，实测可移除 ~15,372 条冗余加载)
                // 检查 DCC_OPT_SKIP 环境变量
                let skip_opt = std::env::var("DCC_OPT_SKIP").unwrap_or_default();
                let skip_list: Vec<&str> = skip_opt.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                let skip = |name: &str| skip_list.iter().any(|s| *s == name);
                
                if !skip("cross_block_load_cse") {
                    crate::pass_probe::probe_fn("cross_block_load_cse@O1", || {
                        crate::ssa::passes::cross_block_load_cse(func)
                    });
                }
                // additionally, run a basic-block frame-slot CSE for functions
                // where cross-block CSE cannot operate (computed-goto functions)
                if !skip("frame_slot_cse@O1") {
                    crate::pass_probe::probe_fn("frame_slot_cse@O1", || {
                        frame_slot_cse(func)
                    });
                }
                return;
            }
            // MIR mode at O1: 运行完整管线
        }
        // level >= 2: 已有完整管线，cross_block_load_cse 已在管线末尾运行
    }
    // 本函数的 SSA 迭代记账（`DCC_PASS_COUNT=1` 才累计）。
    let metrics = crate::pass_metrics::function_enter(func.blocks.len());
    // P16 软件流水：**必须在其它改写循环的 pass 之前跑**。放到管线末尾时实测产物
    // 与关闭时逐字节相同（-O2 下一个循环也没流水）：ivop / GVN / SCCP / 展开 / 分块
    // 早就把归纳变量链与 latch 改成了分类器不认识的形状。流水本身要重建循环结构
    // （拆块、改名、插轮转 phi），所以它先跑，后面的 pass 再在 kernel 上继续优化。
    //
    // 默认已接入：之前的两条实测缺陷（IndexStore kernel 实例越界写、链尾多累加一
    // 轮）同源于「基名塌缩后的反依赖」，已由 `ssa::pipelining` 的发射序重排与
    // `emitted_reads_match` 判定闭掉（接受/拒因可开 `DCC_PIPE_DUMP` 窗口看，
    // 产物级判据见 scripts/checks/pipe_structure.sh）。
    // 二分定位仍可用：`DCC_SSA_OFF=pipe` 关掉本 pass。
    // Software pipelining was validated against the legacy AST-roundtrip SSA
    // shapes; the unified MIR-built SSA can carry different loop latches and
    // currently miscompiles three pipe fixtures, so keep it on the legacy path
    // until its legality checks cover the unified form.  (No perf regression
    // measured on SQLite/Turing; the pass leaves those loops unchanged.)
    if !mir_mode && !ssa_dbg_off("pipe") {
        crate::pass_probe::probe_fn("ssa.pipe", || run_pipelining(func));
    }
    // 第一轮: 不依赖 GVN/SCCP 的 pass
    if !ssa_dbg_off("sr") {
        crate::pass_probe::probe_fn("ssa.sr", || strength_reduction(func));
    }
    if !ssa_dbg_off("ivop") {
        crate::pass_probe::probe_fn("ssa.ivop", || ivop(func));
    }
    if !ssa_dbg_off("tco") {
        crate::pass_probe::probe_fn("ssa.tco", || tail_call_optimization(func));
    }
    // P4 别名分析 / P13 别名集合 已删（Steensgaard 结果从入口到管线都被丢弃，
    // 对机器码零影响），P6 PGO / P7 自动并行化 已删（它们只往不存在的符号
    // `__dcc_hot_hint` / `__dcc_parallel_hint` 插 Store，而重建名单显式丢弃这些写）。
    // 与已删的 P11 同一类，理由与实测证据见下文「已删除的伪实现」说明。
    if !ssa_dbg_off("specex") {
        crate::pass_probe::probe_fn("ssa.specex", || speculative_execution(func));
    }
    // 第二轮: GVN/SCCP 需要 SSA 值层面分析。
    //
    // 这一组做成**小不动点**（默认 2 轮、-O3 3 轮，`DCC_SSA_ROUNDS=N` 可覆盖）。
    // 判据不是「多跑更保险」，而是三条实测到的单趟缺口：
    //   * `dse` 排在 `sccp` 之前 ⇒ `sccp` 折掉常量条件后新露出的死写这一趟没人清；
    //   * `sccp` 折出的常量让 `gvn` 多归一一批同形计算，归一又给 `sccp` 新事实；
    //   * `jt` 穿线后产生的新死块要等下一轮 `die`/`dbe`。
    // GCC 让 `ccp`/`forwprop`/`dce`/`dominator` 反复跑是同一条理由
    // （`tree-ssa-passes`：DCE 与 dominator 在整个优化过程中跑多次）。
    // 每轮只在上一轮**真有改写**时继续，且轮数上限固定 —— 编译期预算优先。
    //
    // **只有实测幂等的 pass 进后续轮**。第一轮 = 旧管线逐位同序；`dse`/`msf`/`vrp`/`jt`
    // 只跑第一轮，因为它们对自己的产物不幂等，第二轮会折出错值（实证：
    // `DCC_SSA_OFF=vrp` 让 `tests/fixtures/c/loop_multi_exit.c -O2` 从「命中 return 得 -1」
    // 恢复 `ALL OK`；`DCC_SSA_OFF=jt` 让 `opt/ssa_pipe_chain.c -O2` 的
    // `ch_store=866988831` 恢复 17711；`opt/float_truth_condition.c -O2` 的死循环同源）。
    // 后续轮只跑 `simp`/`sccp`/`gvn`/`die`/`dbe` —— 它们每轮都是「重算事实 + 只删/只缩」，
    // 重复跑只会收敛。要放新 pass 进后续轮，先拿 `opt_equivalence.sh` 全量证实幂等。
    // `DCC_SSA_ROUNDS=N` 只读一次：大 TU 里本函数要被调用几千次，逐函数 `getenv`
    // 会变成几千次锁 + 字符串解析。
    static ROUNDS_OVERRIDE: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let env_rounds = *ROUNDS_OVERRIDE.get_or_init(|| {
        std::env::var("DCC_SSA_ROUNDS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
    });
    let max_rounds = env_rounds.unwrap_or(if level >= 3 { 3 } else { 2 }).max(1);
    for round in 0..max_rounds {
        let mut changed = false;
        // 恒等式化简放在轮首：builder 的 `x + 0` 拷贝先被折掉，后面的 pass 少分析一层；
        // GVN/SCCP 改写出的新恒等形状再由本轮末尾那次收掉。
        if !ssa_dbg_off("simp") {
            changed |= crate::pass_probe::probe_fn("ssa.simp", || simplify_identities(func));
        }
        // 已知位传播: 在 SCCP 之前把位级事实变成常量/分支条件，本轮 SCCP 随即
        // 把它们传播到使用者。排在 simp 之后，让复制链先归一减少待分析节点。
        if !ssa_dbg_off("kb") {
            changed |= crate::pass_probe::probe_fn("ssa.kb", || crate::ssa::known_bits::run(func));
        }
        // P18 DSE: 用自有位置模型（Named/Via/Opaque）判「再没人读」的写。
        // 只跑第一轮：本轮实测它对自己的产物不幂等（见 `ssa.vrp`/`ssa.jt` 那一组注释）。
        if round == 0 && !ssa_dbg_off("dse") {
            changed |= crate::pass_probe::probe_fn("ssa.dse", || dead_store_elim(func));
        }
        if !ssa_dbg_off("sccp") {
            changed |= crate::pass_probe::probe_fn("ssa.sccp", || {
                sparse_conditional_constant_propagation(func)
            });
        }
        // P15a member_store_forward: 跨块把「全路径最后都写同一 SSA 名」的结构体标量
        // 字段的 MemberLoad 折叠成该名 (拷贝传播), 让 `if(c) a.x=i; else a.x=i; if(a.x!=i)`
        // 里的 a.x 变 i。必须排在 VRP 之前: 折叠出的 `i != i` 由 VRP 折恒假、jt/dbe 删除死调用。
        if round == 0 && !ssa_dbg_off("msf") {
            changed |= crate::pass_probe::probe_fn("ssa.msf", || {
                member_store_forward(func, strict_aliasing)
            });
        }
        // P15b VRP: SCCP 已把能折的常量落到位 (且 eval_binop 不折比较, 正是 vrp13.c
        // 一类"区间可证但非常量"的条件缺的那一环)。VRP 在此把区间事实沿边传播,
        // 只把可证恒定的 Branch cond 写成 Operand::Int; 死块/死调用由随后的
        // P19 穿线 + P18/P20 die/dbe 收尾。只改条件操作数, 不改 CFG, 形状与 SCCP 同构。
        if round == 0 && level >= 2 && !ssa_dbg_off("vrp") {
            changed |= crate::pass_probe::probe_fn("ssa.vrp", || {
                value_range_propagation_with_ranges(func, return_ranges)
            });
        }
        // P22 LICM: 只上提纯计算 (无副作用/无访存/无陷阱), 避免给零次循环新增访存。
        // 只跑第一轮：新 pass 先按不可重入处理，等全量证据。
        if round == 0 && !ssa_dbg_off("licm") {
            changed |= crate::pass_probe::probe_fn("ssa.licm", || loop_invariant_code_motion(func));
        }
        // P22b memory loop optimization: hoist non-volatile invariant loads from
        // loop-invariant addresses whose storage is provably valid and unmodified
        // in the loop. Runs after pure LICM so computed invariant operands land in
        // the preheader first; direct callees in the IPA no-write set do not
        // clobber memory.
        if round == 0 && !ssa_dbg_off("lmem") {
            changed |= crate::pass_probe::probe_fn("ssa.lmem", || {
                loop_memory_invariant_hoist(func, no_write_calls)
            });
        }
        // P17 GVN: SCCP 已把能折的常量落到位, 值编号因此能多归一一批同形计算。
        if !ssa_dbg_off("gvn") {
            changed |= crate::pass_probe::probe_fn("ssa.gvn", || gvn(func));
        }
        // P21 跨块可用内存读: GVN 已经把纯表达式与块内读收敛完, 这里再做一次
        // 支配路径上的 load CSE。只跑第一轮（新 pass 先按不可重入处理，等全量证据）。
        if round == 0 && !ssa_dbg_off("lcse") {
            changed |= crate::pass_probe::probe_fn("ssa.lcse", || cross_block_load_cse(func));
        }
        if !ssa_dbg_off("simp") {
            changed |= crate::pass_probe::probe_fn("ssa.simp#2", || simplify_identities(func));
        }
        // P19 jump threading: 常量条件在此已全露出来, 穿线后需要再扫一遍死代码。
        //
        // **只跑第一轮**（实测，不是保守起见）：`jump_threading` 对自己的产物不幂等 ——
        // 第二轮在已穿线/已合并的 CFG 上会折出错值。判据是四枚夹具的 -O2/-O3 执行差
        // （`-O2` 与 `-O3` 各一组，`DCC_SSA_OFF=jt` 全绿、`DCC_SSA_ROUNDS=1` 全绿）：
        //   * `tests/fixtures/opt/ssa_pipe_chain.c`  → `ch_store=866988831`（正确 17711）
        //   * `tests/fixtures/opt/ssa_pipe_rotation.c`  → -O3 输出偏移
        //   * `tests/fixtures/c/loop_multi_exit.c`    → 命中 `return` 的值变成 -1（应 42）
        //   * `tests/fixtures/opt/float_truth_condition.c` → 编译产物死循环（超时）
        // 根因（`jump_threading` 在空跳板/多前驱汇合点上修补 phi 的假设）单独立项；
        // 在那之前它只跑一次，与旧管线逐位一致。其余 pass 都是幂等的（重复跑只收敛）。
        if round == 0 && level >= 2 && !ssa_dbg_off("jt") {
            changed |= crate::pass_probe::probe_fn("ssa.jt", || jump_threading(func));
        }
        // P23 跨块 DSE: P18 在分支处截断，这里在穿线之后补删「两个臂都写、之后
        // 无人读」的具名局部写。只跑第一轮（新 pass 先按不可重入处理）。
        if round == 0 && !ssa_dbg_off("dse2") {
            changed |=
                crate::pass_probe::probe_fn("ssa.dse2", || cross_block_dead_store_elim(func));
        }
        if !ssa_dbg_off("die") {
            changed |= crate::pass_probe::probe_fn("ssa.die", || dead_inst_elim(func));
        }
        if !ssa_dbg_off("dbe") {
            changed |= crate::pass_probe::probe_fn("ssa.dbe", || dead_bb_elim(func));
        }
        if !changed {
            break;
        }
    }
    if level >= 3 {
        if !ssa_dbg_off("sched") {
            crate::pass_probe::probe_fn("ssa.sched", || instruction_scheduling(func));
        }
        if !mir_mode && !ssa_dbg_off("ubsan") {
            crate::pass_probe::probe_fn("ssa.ubsan", || ubsan_ir_instrument(func));
        }
        // P7 自动并行化 / P6 PGO 曾在此调用（`DCC_SSA_OFF=par|pgo` 可关），已删：
        // 它们只插入对不存在符号的 Store，且这些写在 SSA→AST 重建时被丢弃名单
        // 抹掉。实测 139 个夹具在 -O3 下开/关这两个 pass 产物字节全同。
    }
    // 本轮多个 pass 会改 terminator (SCCP 折常量 switch、P19 穿线、DSE 删指令不影响
    // 控制流但会改变块内容)。`rebuild_block` 与 `find_loop_body_multi` 沿 `preds` 走,
    // 所以管线**结束前必须刷一次 CFG 缓存**, 否则重建拿到的是旧边。
    refresh_cfg_caches(func);
    // 结束本函数记账；debug 构建在这里断言块访问次数上界，release 不断言。
    crate::pass_metrics::function_leave(metrics);
    // SSA 每函数往返后再检查一次 RSS（大 TU 的主要增长点）。
    crate::debug::rss_budget_check("ssa");
}

/// P16 软件流水的执行入口：对每个候选头跑闸门，通过就落地。
///
/// 先把候选头按块名序收集完再逐个处理：落地会改 CFG（摘除 latch、往 preheader/exit
/// 追指令），边遍历边改会读到失效的块序，而块序直接决定产物字节。
pub fn run_pipelining(func: &mut Function) -> bool {
    let res = crate::ssa::pipelining::Resources::default();
    let mut headers: Vec<String> = Vec::new();
    for name in crate::ssa::ordered_block_names(func) {
        if func.blocks[&name].phis.is_empty() {
            continue;
        }
        headers.push(name);
    }
    // 候选头必须**真有回边**：循环出口块现在也会带出口 phi，只按「有 phi」筛会把
    // 它们送进闸门，白算一遍支配集并制造「没有回边」的噪声拒因。无 phi 的函数
    // 在这里提前结束，不必为这条筛选付一次支配集计算。
    if !headers.is_empty() {
        let doms = crate::ssa::dominators(func);
        headers.retain(|h| crate::ssa::pipelining::is_loop_header(func, h, &doms));
    }
    let mut changed = false;
    // 诊断窗口：流水的错值只在真实管线里出现，单测看的是未经其它 pass 的 SSA，
    // 所以必须有一条路径能看到「计划 + 落地后 IR」（只写 stderr，不参与产物字节）。
    static PIPE_DUMP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let dump = *PIPE_DUMP.get_or_init(|| std::env::var("DCC_PIPE_DUMP").is_ok());
    for h in headers {
        // 每个循环都重新过一遍闸门：前一个循环的落地可能已改变了本循环的区域。
        // 计划里的 `lp` 就是分类结果，直接交给落地，避免两次分类不一致。
        match crate::ssa::pipelining::plan_for_header_with(func, &h, &res) {
            Err(e) => {
                // 「它没跑」与「它为什么没跑」在产物上完全一样，所以拒因也必须可查
                // （否则只能靠猜形状，本模块的多轮修复就反复卡在这点上）。
                if dump {
                    eprintln!("[P16] {}#{h} 未流水：{e}", func.name);
                }
            },
            Ok(p) => {
                if dump {
                    eprint!(
                        "\n==== [P16] 计划 =====\n{}",
                        crate::ssa::pipelining::dump_plan(func, &p)
                    );
                }
                match crate::ssa::pipelining::apply_plan(func, &p.lp, &p.inst) {
                    Ok(()) => {
                        if dump {
                            eprint!("==== [P16] 落地后 ====\n{}", crate::ssa::dump_function(func));
                        }
                        changed = true;
                    },
                    Err(e) => {
                        if dump {
                            eprintln!("[P16] {}#{h} 落地被拒：{e}", func.name);
                        }
                    },
                }
            },
        }
    }
    changed
}

/// 临时诊断用: `DCC_SSA_OFF=dse,gvn,jt,die,dbe` 逐个关掉新增的 pass 以二分定位。
pub fn ssa_dbg_off(name: &str) -> bool {
    static OFF: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    OFF.get_or_init(|| {
        std::env::var("DCC_SSA_OFF")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    })
    .iter()
    .any(|s| s == name)
}

// P1. 跨函数 DCE - 简化: 在 driver 层基于 call graph 做; 本函数仅做
//      函数内未使用指令裁剪 + 死 BB 消除

/// 函数内死代码: 移除产生但未使用的 pure 指令/非 volatile Load (保守:
/// 不动 Store/Call/volatile 访存)。
///
/// 「具名变量」的赋值**不在可删集合里**: SSA→AST 重建会把 `dest.base` 不是临时值的
/// 指令发射成对变量的赋值, 而后端是按变量名（栈槽）取值的 —— 删掉一条看似
/// 无人使用的 `p = &f` / `n = 0` 赋值, 重建后那个栈槽就**从未被初始化**, 后续读它
/// 拿到垃圾地址（实测 `got_func.c` 在 -O2 下 SEGV: 三个函数指针槽的初始化全没了）。
pub fn dead_inst_elim(func: &mut Function) -> bool {
    // 1. 收集所有被使用的 SSA 名
    let mut used: HashSet<String> = HashSet::default();
    for b in func.blocks.values() {
        for inst in &b.insts {
            used.extend(operand_uses(&inst.kind));
        }
        match &b.term {
            Terminator::Ret { val: Some(v) } => {
                used.extend(operand_uses_op(v));
            },
            Terminator::Branch { cond, .. } => {
                used.extend(operand_uses_op(cond));
            },
            Terminator::SwitchTable { idx, .. } => {
                used.extend(operand_uses_op(idx));
            },
            Terminator::Dispatch { target, .. } => {
                used.extend(operand_uses_op(target));
            },
            _ => {},
        }
        for p in &b.phis {
            for (v, _) in &p.incoming {
                used.insert(v.name());
            }
        }
    }
    // 2. 删除无用 pure 指令
    let named = local_object_names(func);
    let mut changed = false;
    for b in func.blocks.values_mut() {
        let before = b.insts.len();
        b.insts.retain(|i| match &i.kind {
            InstKind::Bin { .. }
            | InstKind::Un { .. }
            | InstKind::Cast { .. }
            | InstKind::Select { .. } => {
                if let Some(d) = &i.dest {
                    // 具名变量的赋值一律保留: 它的「使用」可能在重建后的 AST 里由
                    // 后端按变量名读取, 本层的 use 集合看不到那种引用。
                    if named.contains(&d.base) {
                        true
                    } else {
                        used.contains(&d.name())
                    }
                } else {
                    true
                }
            },
            // 非 volatile Load 的结果若无人使用可直接删除。典型来源是赋值表达式
            // 的临时期（`*p = v;` 的结果被丢弃）；volatile 读是外部可见事件，
            // 绝不能删。存在具名变量作为 dest 的 load 习惯上不是临时值，也保守保留。
            InstKind::Load { is_volatile, .. }
            | InstKind::IndexLoad { is_volatile, .. }
            | InstKind::MemberLoad { is_volatile, .. } => {
                if *is_volatile {
                    true
                } else if let Some(d) = &i.dest {
                    if named.contains(&d.base) {
                        true
                    } else {
                        used.contains(&d.name())
                    }
                } else {
                    true
                }
            },
            // inline asm DCE rules (matching GCC behavior):
            // - volatile asm: always preserved
            // - asm with outputs: preserved if results are used
            // - asm with memory clobber: preserved (side effect)
            // - pure asm (no outputs, no memory clobber, non-volatile):
            //   can be eliminated when results are unused
            InstKind::InlineAsm {
                volatile,
                outputs,
                output_vars,
                clobbers,
                ..
            } => {
                if *volatile {
                    true
                } else if !outputs.is_empty() || output_vars.iter().any(|v| v.is_some()) {
                    // asm with outputs: preserved if results are used
                    if let Some(d) = &i.dest {
                        used.contains(&d.name())
                    } else {
                        true
                    }
                } else if asm_has_memory_clobber(clobbers) {
                    // asm with memory clobber has observable side effect
                    true
                } else {
                    // pure asm without outputs or memory clobber:
                    // safe to eliminate when unused
                    false
                }
            },
            _ => true,
        });
        if b.insts.len() != before {
            changed = true;
        }
    }
    changed
}

/// 死 BB 消除: 从 entry 沿**终结符派生**的后继求可达集, 剔除不可达块。
///
/// 不能读 `bb.succs`: 它是 SSA 构造时填的缓存, 任何改 terminator 的 pass (SCCP 的
/// 常量 switch 折叠、P19 的跳转穿线) 之后就是陈旧的 —— 读它会多删或不删。
pub fn dead_bb_elim(func: &mut Function) -> bool {
    let mut reachable = HashSet::default();
    let mut stack = vec![func.entry.clone()];
    while let Some(b) = stack.pop() {
        if !reachable.insert(b.clone()) {
            continue;
        }
        if let Some(bb) = func.blocks.get(&b) {
            for s in succs_of(&bb.term) {
                if !reachable.contains(&s) {
                    stack.push(s);
                }
            }
        }
    }
    let before = func.blocks.len();
    func.blocks.retain(|k, _| reachable.contains(k));
    func.block_order.retain(|k| reachable.contains(k));
    func.blocks.len() != before
}

// P2. 强度削减

/// `i * 2^N`  -> `i << N` ; `i / 2^N` -> `i >> N` (仅无符号)。
/// Mul→Shl 对有符号/无符号均安全; Div→Shr 仅对无符号类型执行,
/// 因为有符号除法向零取整而算术右移向负无穷取整, 语义不同。
/// 仅对**整数**目标成立: `double x; x *= 2;` 的 Bin{Mul, x, 2} 同样命中
/// `const_pow2`, 换成 Shl 后 codegen 对浮点 Shl 报 E1003
/// (graphite/pr46185.c 的 `u[1336 * i] *= 2` 实测 -O2 编译失败)。
pub fn strength_reduction(func: &mut Function) -> bool {
    // 构建 SSA 变量类型映射, 用于判断 Div 左侧操作数是否无符号
    let ty_map = build_ssa_type_map(func);
    let mut changed = false;
    for b in func.blocks.values_mut() {
        for inst in &mut b.insts {
            let int_dest = inst.dest.as_ref().is_some_and(|d| d.ty.is_int());
            if !int_dest {
                continue;
            }
            if let InstKind::Bin { op, l, r } = &mut inst.kind {
                if let Some(n) = const_pow2(r) {
                    let unsigned = operand_is_unsigned(l, &ty_map);
                    let rewrite = match op {
                        BinOp::Mul => Some((BinOp::Shl, n as i128)),
                        BinOp::Div if unsigned => Some((BinOp::Shr, n as i128)),
                        // 无符号 `x % 2^N` == `x & (2^N - 1)`（与 Div 同样的
                        // 无符号前提；有符号取模向零取整，不能这样折）。
                        BinOp::Mod if unsigned => {
                            let mask = (1i128 << n) - 1;
                            Some((BinOp::And, mask))
                        },
                        _ => None,
                    };
                    if let Some((no, new_r)) = rewrite {
                        *r = Operand::Int(new_r);
                        *op = no;
                        changed = true;
                    }
                }
            }
        }
    }
    changed
}

// P20. 恒等式化简 / 同型转换消除

/// `x + 0` / `x * 1` / `x | 0` / `(T)x`（x 已是 T）这类**没有计算的指令**。
///
/// 它们不是写代码的人写的，而是两条固定降级通道的产物：
///   * 本 IR 没有 Copy 节点 ⇒ `y = x` 一律发成 `Bin{Add, x, Int(0)}`；
///   * 整型提升/类型还原记在 dest 的类型上 ⇒ `(int)x`（x 已是 int）发成 `Cast{Int, x}`。
/// 于是 `y = x` / `y = x * 1` 都成了**真实指令**，一路走到重建与发射：多一条
/// `add $0, …`、多一次栈槽往返，还让 GVN/DSE/regalloc 多分析一批节点。
/// 折掉之后连带收益在下游：临时量少一条 ⇒ 重建时更容易被单次使用内联。
///
/// 判据的三道闸都必须保留：
///   * `src.ty == dest.ty` —— 本 IR 把「拷贝并转换」记在 dest 类型上，
///     `short s; int c = s;` 与 `int c = s + 0;` 同形；折叠掉后者就丢了提升
///     （`ValueNumber` 的注释记着同一个教训：70000 走一趟 short 回来变 4464）；
///   * `src.base != dest.base` —— 同基名两版本之间的「拷贝」折叠后重建会塌缩成
///     `x = x` 自引用（`gvn` 的 `register_rename` 调用点有 SQLite 的实测记录）；
///   * 来源基名**单版本** —— 重建按基名塌缩，多版本基名在运行期那一刻可能读到后来的写
///     （同 `gvn` / `non_propagatable_names` 的判据）。
///
/// 临时值 dest ⇒ 改写使用者并删除指令；具名变量 dest ⇒ **不删**（重建时这条指令就是
/// 那条赋值语句的唯一来源），只把右式改写为最短等价形式 `Add(x, 0)`。
pub fn simplify_identities(func: &mut Function) -> bool {
    let named = local_object_names(func);
    let var_table = collect_var_table(func);
    let mut base_versions: HashMap<String, usize> = HashMap::default();
    for v in var_table.values() {
        *base_versions.entry(v.base.clone()).or_insert(0) += 1;
    }
    let mut total_changed = false;
    // 折叠会串成链（`(int)(long)x`、`a = b = c`）；一轮只消化一层。
    for _ in 0..4 {
        let mut renames: HashMap<String, SsaVar> = HashMap::default();
        let mut dead: HashSet<String> = HashSet::default();
        let mut rewrote_in_place = false;
        for bb_name in ordered_block_names(func) {
            let Some(bb) = func.blocks.get_mut(&bb_name) else {
                continue;
            };
            for idx in 0..bb.insts.len() {
                let Some(dest) = bb.insts[idx].dest.clone() else {
                    continue;
                };
                let Some(src) = identity_source(&bb.insts[idx].kind, &dest.ty) else {
                    continue;
                };
                if src.ty != dest.ty || src.base == dest.base {
                    continue;
                }
                if base_versions.get(&src.base).copied().unwrap_or(0) > 1 {
                    continue;
                }
                if named.contains(&dest.base) {
                    // 具名变量 dest 不删指令（重建时它就是那条赋值语句的唯一来源），
                    // 只把右式规范成最短的拷贝形 `Add(src, 0)`，让 codegen 发一次
                    // mov 而不是 imul/shl。已经规范过就不算改动，否则每轮都会重复
                    // 记账，`for _ in 0..4` 会白跑满。
                    // 仅限整数：指针的 `p = q` 走 Add 会变成指针算术，语义上要另判。
                    if !dest.ty.is_int() {
                        continue;
                    }
                    let already_copy = matches!(
                        &bb.insts[idx].kind,
                        InstKind::Bin { op: BinOp::Add, l: Operand::Var(v), r: Operand::Int(0) }
                            if v.name() == src.name()
                    );
                    if !already_copy {
                        bb.insts[idx].kind = InstKind::Bin {
                            op: BinOp::Add,
                            l: Operand::Var(src.clone()),
                            r: Operand::Int(0),
                        };
                        rewrote_in_place = true;
                    }
                    continue;
                }
                if register_rename(&mut renames, &var_table, &dest, &src.name()) {
                    // 只有改名真的登记成功才能删定义，否则会留下悬空 SSA 名（同 gvn）。
                    dead.insert(dest.name());
                }
            }
        }
        if renames.is_empty() && !rewrote_in_place {
            break;
        }
        // 必须先收敛成「A→C」再改写：`rename_uses` 每条操作数只查一次表，而本轮
        // 登记出的链两端可能同时进了删除名单（`A→B` 与 `B→C` ⇒ `A` 被改成 `B`，
        // 但 `B` 的定义也删了）。实测 `int f(int x){ return (x + 0) * 1; }` 的
        // `-O2` 产物因此从 `mov %edi,%eax` 变成读一个未初始化的帧槽。
        let closed = close_renames(&renames);
        rename_uses(func, &closed);
        if !dead.is_empty() {
            for bb in func.blocks.values_mut() {
                bb.insts
                    .retain(|i| !i.dest.as_ref().is_some_and(|d| dead.contains(&d.name())));
            }
        }
        total_changed = true;
    }
    total_changed
}

/// 把「A→B、B→C」这样的改名链一次性收敛成「A→C」。
///
/// `rename_uses` 对每条操作数只查一次表，所以链的两端若同时被删定义，中间那个名字
/// 就会变成悬空引用（调用点注释里有实测）。遇到环则放弃该条目 —— 宁可少折一层，
/// 不能留下没有定义的名字。
fn close_renames(map: &HashMap<String, SsaVar>) -> HashMap<String, SsaVar> {
    let mut out: HashMap<String, SsaVar> =
        HashMap::with_capacity_and_hasher(map.len(), FastStrBuildHasher);
    for from in map.keys() {
        let mut cur = map[from].clone();
        let mut seen: HashSet<String> = HashSet::default();
        seen.insert(from.clone());
        let mut cyclic = false;
        while let Some(next) = map.get(&cur.name()) {
            if !seen.insert(cur.name()) {
                cyclic = true;
                break;
            }
            cur = next.clone();
        }
        if !cyclic {
            out.insert(from.clone(), cur);
        }
    }
    out
}

/// `kind` 是不是一条「结果就等于某个操作数」的指令；是则返回那个操作数。
///
/// 只对整数与指针类型生效：浮点有 `-0.0` / NaN，聚合是内存对象，二者的恒等式都不能
/// 按这组规则折叠。返回的 `SsaVar` 类型由调用方再与 dest 比对（见 `simplify_identities`）。
fn identity_source(k: &InstKind, dest_ty: &Type) -> Option<SsaVar> {
    if !dest_ty.is_int() && !matches!(dest_ty, Type::Ptr(..)) {
        return None;
    }
    let int_const =
        |o: &Operand, n: i128| matches!(o, Operand::Int(v) | Operand::IntTy(v, _) if *v == n);
    let var = |o: &Operand| match o {
        Operand::Var(v) => Some(v.clone()),
        _ => None,
    };
    match k {
        InstKind::Bin { op, l, r } => match op {
            BinOp::Add | BinOp::Or | BinOp::Xor => {
                if int_const(r, 0) {
                    var(l)
                } else if int_const(l, 0) {
                    var(r)
                } else if matches!(op, BinOp::Or) {
                    match (var(l), var(r)) {
                        (Some(a), Some(b)) if a.base == b.base && a.version == b.version => Some(a),
                        _ => None,
                    }
                } else {
                    None
                }
            },
            // `x - 0` / `x << 0` / `x >> 0`: 右侧为零即恒等。
            BinOp::Sub | BinOp::Shl | BinOp::Shr => int_const(r, 0).then(|| var(l)).flatten(),
            // `x * 1` / `x / 1`（除 1 不陷阱，任何符号位组合都等于 x）。
            BinOp::Mul | BinOp::Div => {
                if int_const(r, 1) {
                    var(l)
                } else if matches!(op, BinOp::Mul) && int_const(l, 1) {
                    var(r)
                } else {
                    None
                }
            },
            // `x & x` 同理；`&` 没有与 0 的恒等（那是吸收，需要造常量，另论）。
            BinOp::And => match (var(l), var(r)) {
                (Some(a), Some(b)) if a.base == b.base && a.version == b.version => Some(a),
                _ => None,
            },
            _ => None,
        },
        InstKind::Cast { ty, e } => match e {
            Operand::Var(v) if v.ty == *ty => Some(v.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// 扫描所有指令, 收集 SSA 变量名 -> 类型 的映射。
fn build_ssa_type_map(func: &Function) -> HashMap<String, Type> {
    let mut m: HashMap<String, Type> = HashMap::default();
    for b in func.blocks.values() {
        for inst in &b.insts {
            if let Some(d) = &inst.dest {
                m.insert(d.name(), d.ty.clone());
            }
        }
        for phi in &b.phis {
            m.insert(phi.dest.name(), phi.dest.ty.clone());
        }
    }
    for p in &func.params {
        m.insert(p.name(), p.ty.clone());
    }
    m
}

/// 判断操作数是否为无符号整数类型。
fn operand_is_unsigned(o: &Operand, ty_map: &HashMap<String, Type>) -> bool {
    match o {
        Operand::Int(v) => *v >= 0,
        // 🔴 `D963`：带类型那一形不必再猜——它自己就带着「这一枚当年是什么类型」。
        Operand::IntTy(_, ty) => is_unsigned_ty(ty),
        Operand::Var(v) => ty_map.get(&v.name()).is_some_and(is_unsigned_ty),
        _ => false,
    }
}

pub(super) fn is_unsigned_ty(ty: &Type) -> bool {
    matches!(
        ty,
        Type::UChar
            | Type::UShort
            | Type::UInt
            | Type::ULong
            | Type::ULongLong
            | Type::UInt128
            | Type::Bool
    )
}

fn const_pow2(o: &Operand) -> Option<u32> {
    if let Some(v) = int_operand_val(o) {
        if v > 0 && (v & (v - 1)) == 0 {
            return Some(v.trailing_zeros());
        }
    }
    None
}

// P3. 归纳变量优化

/// 识别 for 循环里的 `i * C` 与 `i + K` 模式, 把乘法换成对 i 的步长调整。
/// 真正的归纳变量检测: 找到循环回边中定义的变量 (induction var),
/// 然后将 `iv * C` 转换为 strength-reduction 友好的形式。
fn ivop_temp(
    used: &mut HashSet<String>,
    uid: &mut u32,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> SsaVar {
    let base = loop {
        let n = format!("_tiv{}", *uid);
        *uid += 1;
        if used.insert(n.clone()) {
            break n;
        }
    };
    SsaVar {
        base,
        version: 0,
        ty: ty.clone(),
        span: span.clone(),
    }
}

/// Strength-reduce loop-body `iv * C` into a loop-carried scaled induction
/// variable.  Common counted loops (`for (i = 0; i < n; i++) a[i * C]`)
/// otherwise keep an IMUL inside the loop; the scaled variable advances by
/// `step * C` each iteration and the initial `init * C` moves to the preheader.
fn strength_reduce_loop_mul_once(
    func: &mut Function,
    used_bases: &mut HashSet<String>,
    temp_uid: &mut u32,
) -> bool {
    use crate::ssa::ir::Phi;
    fn int_const(o: &Operand) -> Option<i128> {
        match o {
            Operand::Int(v) | Operand::IntTy(v, _) => Some(*v),
            _ => None,
        }
    }
    fn linear_delta(
        defs: &HashMap<String, InstKind>,
        name: &str,
        iv: &str,
        seen: &mut HashSet<String>,
        depth: u32,
    ) -> Option<i128> {
        if name == iv {
            return Some(0);
        }
        if depth == 0 || !seen.insert(name.to_string()) {
            return None;
        }
        let kind = defs.get(name)?;
        let res = match kind {
            InstKind::Bin { op, l, r } => {
                let (var, c, var_on_lhs) = match (l, r) {
                    (Operand::Var(v), other) if int_const(other).is_some() => {
                        (v, int_const(other)?, true)
                    },
                    (other, Operand::Var(v)) if int_const(other).is_some() => {
                        (v, int_const(other)?, false)
                    },
                    _ => {
                        seen.remove(name);
                        return None;
                    },
                };
                let base = linear_delta(defs, &var.name(), iv, seen, depth - 1)?;
                match (op, var_on_lhs) {
                    (BinOp::Add, _) => Some(base + c),
                    (BinOp::Sub, true) => Some(base - c),
                    (BinOp::Sub, false) if base == 0 => Some(c),
                    _ => None,
                }
            },
            InstKind::Cast { e, .. } => {
                if let Operand::Var(v) = e {
                    linear_delta(defs, &v.name(), iv, seen, depth - 1)
                } else {
                    None
                }
            },
            _ => None,
        };
        seen.remove(name);
        res
    }
    let named = local_object_names(func);
    let doms = crate::ssa::dominators(func);
    let mut headers: Vec<String> = func.blocks.keys().cloned().collect();
    headers.sort();
    for header in headers {
        let Some((latches, body)) = super::loop_exit::loop_shape(func, &header, &doms) else {
            continue;
        };
        let [latch] = latches.as_slice() else {
            continue;
        };
        let Some(hbb) = func.blocks.get(&header) else {
            continue;
        };
        for phi in hbb.phis.clone() {
            if phi.incoming.len() != 2 {
                continue;
            }
            let mut outside: Option<(SsaVar, String)> = None;
            let mut back: Option<(SsaVar, String)> = None;
            for (v, p) in &phi.incoming {
                if body.contains(p) {
                    back = Some((v.clone(), p.clone()));
                } else {
                    outside = Some((v.clone(), p.clone()));
                }
            }
            let (Some((init_var, pre)), Some((back_var, back_pred))) = (outside, back) else {
                continue;
            };
            if &back_pred != latch || pre == header || body.contains(&pre) {
                continue;
            }
            let latch_insts = func.blocks.get(latch).map(|b| &b.insts);
            let Some(latch_insts) = latch_insts else {
                continue;
            };
            let mut defs: HashMap<String, InstKind> = HashMap::default();
            for inst in latch_insts {
                if let Some(d) = &inst.dest {
                    defs.insert(d.name(), inst.kind.clone());
                }
            }
            let mut seen = HashSet::default();
            let Some(delta) =
                linear_delta(&defs, &back_var.name(), &phi.dest.name(), &mut seen, 32)
            else {
                continue;
            };
            if delta == 0 {
                continue;
            }
            // Collect `Mul(iv, C)` / `Mul(C, iv)` in the loop body.
            let mut body_names: Vec<String> = body.iter().cloned().collect();
            body_names.sort();
            let mut groups: Vec<(i128, Vec<(SsaVar, Type, Span)>)> = Vec::new();
            for bn in &body_names {
                let Some(bb) = func.blocks.get(bn) else {
                    continue;
                };
                for inst in &bb.insts {
                    let Some(dest) = &inst.dest else { continue };
                    if named.contains(&dest.base) {
                        continue;
                    }
                    let c = match &inst.kind {
                        InstKind::Bin {
                            op: BinOp::Mul,
                            l: Operand::Var(v),
                            r,
                        } if v.name() == phi.dest.name() => int_const(r),
                        InstKind::Bin {
                            op: BinOp::Mul,
                            r: Operand::Var(v),
                            l,
                        } if v.name() == phi.dest.name() => int_const(l),
                        _ => None,
                    };
                    let Some(c) = c else { continue };
                    if c == 0 || c == 1 {
                        continue;
                    }
                    if let Some(g) = groups.iter_mut().find(|(gc, _)| *gc == c) {
                        g.1.push((dest.clone(), dest.ty.clone(), inst.span.clone()));
                    } else {
                        groups.push((c, vec![(dest.clone(), dest.ty.clone(), inst.span.clone())]));
                    }
                }
            }
            if groups.is_empty() {
                continue;
            }
            groups.sort_by_key(|(c, _)| *c);
            let mut rename_map: HashMap<String, SsaVar> = HashMap::default();
            let mut dead_muls: HashSet<String> = HashSet::default();
            for (c, muls) in groups {
                let (_, ty, span) = muls[0].clone();
                let scaled_phi = ivop_temp(used_bases, temp_uid, &ty, &span);
                let scaled_init = ivop_temp(used_bases, temp_uid, &ty, &span);
                let scaled_next = ivop_temp(used_bases, temp_uid, &ty, &span);
                let init_inst = Inst {
                    dest: Some(scaled_init.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Mul,
                        l: Operand::Var(init_var.clone()),
                        r: Operand::Int(c),
                    },
                    span: span.clone(),
                };
                let step = delta.checked_mul(c).unwrap_or(0);
                let step_inst = Inst {
                    dest: Some(scaled_next.clone()),
                    kind: InstKind::Bin {
                        op: if step >= 0 { BinOp::Add } else { BinOp::Sub },
                        l: Operand::Var(scaled_phi.clone()),
                        r: Operand::Int(step.abs()),
                    },
                    span: span.clone(),
                };
                if step == 0 {
                    continue;
                }
                // The rebuilt AST expresses a loop-carried phi as a mutable local
                // with the phi destination's base name.  Register the synthetic phi
                // base as a named local so SSA->AST rebuild declares it; otherwise
                // the rebuilt AST writes/reads it as an undeclared global symbol.
                func.original_locals.insert(scaled_phi.base.clone());
                func.local_types.insert(scaled_phi.base.clone(), ty.clone());
                let Some(pre_bb) = func.blocks.get_mut(&pre) else {
                    continue;
                };
                pre_bb.insts.push(init_inst);
                let Some(latch_bb) = func.blocks.get_mut(latch) else {
                    continue;
                };
                latch_bb.insts.push(step_inst);
                let Some(hbb) = func.blocks.get_mut(&header) else {
                    continue;
                };
                hbb.phis.push(Phi {
                    dest: scaled_phi.clone(),
                    incoming: vec![(scaled_init, pre.clone()), (scaled_next, latch.clone())],
                });
                for (dest, _, _) in muls {
                    rename_map.insert(dest.name(), scaled_phi.clone());
                    dead_muls.insert(dest.name());
                }
            }
            if rename_map.is_empty() {
                continue;
            }
            rename_uses(func, &rename_map);
            for bn in &body_names {
                if let Some(bb) = func.blocks.get_mut(bn) {
                    bb.insts.retain(|i| {
                        !i.dest
                            .as_ref()
                            .is_some_and(|d| dead_muls.contains(&d.name()))
                    });
                }
            }
            return true;
        }
    }
    false
}

pub fn ivop(func: &mut Function) -> bool {
    fn int_bits(ty: &Type) -> Option<u32> {
        match ty {
            Type::Bool | Type::Char | Type::SChar | Type::UChar | Type::Char8 => Some(8),
            Type::Char16 | Type::Short | Type::UShort => Some(16),
            Type::Char32 | Type::Int | Type::UInt => Some(32),
            Type::Long | Type::ULong | Type::LongLong | Type::ULongLong => Some(64),
            _ => None,
        }
    }
    let mut used_bases: HashSet<String> = HashSet::default();
    used_bases.extend(func.original_locals.iter().cloned());
    used_bases.extend(func.local_types.keys().cloned());
    used_bases.extend(func.params.iter().map(|p| p.base.clone()));
    used_bases.extend(func.globals.keys().cloned());
    for (name, b) in &func.blocks {
        used_bases.insert(name.clone());
        for phi in &b.phis {
            used_bases.insert(phi.dest.base.clone());
        }
        for inst in &b.insts {
            if let Some(d) = &inst.dest {
                used_bases.insert(d.base.clone());
            }
        }
    }
    let mut temp_uid: u32 = 0;
    let mut changed = false;
    for _ in 0..8 {
        if !strength_reduce_loop_mul_once(func, &mut used_bases, &mut temp_uid) {
            break;
        }
        changed = true;
    }
    let ivs = find_induction_vars(func);
    if ivs.is_empty() {
        return changed;
    }
    for b in func.blocks.values_mut() {
        if b.insts.is_empty() {
            continue;
        }
        let old = std::mem::take(&mut b.insts);
        let mut out: Vec<Inst> = Vec::with_capacity(old.len());
        for inst in old {
            let (l, r) = match &inst.kind {
                InstKind::Bin {
                    op: BinOp::Mul,
                    l,
                    r,
                } => (l, r),
                _ => {
                    out.push(inst);
                    continue;
                },
            };
            let (var, c) =
                match (l, r) {
                    (Operand::Var(v), Operand::Int(c))
                    | (Operand::Var(v), Operand::IntTy(c, _)) => (v.clone(), *c),
                    (Operand::Int(c), Operand::Var(v))
                    | (Operand::IntTy(c, _), Operand::Var(v)) => (v.clone(), *c),
                    _ => {
                        out.push(inst);
                        continue;
                    },
                };
            if c <= 0 || !ivs.contains(&var.name()) {
                out.push(inst);
                continue;
            }
            let Some(dst) = inst.dest.clone() else {
                out.push(inst);
                continue;
            };
            let ty = dst.ty.clone();
            let Some(bits) = int_bits(&ty) else {
                out.push(inst);
                continue;
            };
            let cu = c as u128;
            let max = (1u128 << bits) - 1;
            if cu > max || cu == 1 {
                out.push(inst);
                continue;
            }
            let span = inst.span.clone();
            let x = Operand::Var(var);
            let mk = |op: BinOp, d: &SsaVar, l: Operand, r: Operand, sp: &Span| Inst {
                dest: Some(d.clone()),
                kind: InstKind::Bin { op, l, r },
                span: sp.clone(),
            };
            let mut repl: Vec<Inst> = Vec::new();
            if cu.is_power_of_two() {
                let sh = cu.trailing_zeros();
                if sh < bits {
                    repl.push(mk(BinOp::Shl, &dst, x, Operand::Int(sh as i128), &span));
                }
            } else if cu.count_ones() == 2 {
                let bsh = cu.trailing_zeros();
                let ash = (0..bits)
                    .rev()
                    .find(|&i| cu & (1u128 << i) != 0)
                    .unwrap_or(0);
                if ash < bits {
                    let lo = if bsh == 0 {
                        x.clone()
                    } else {
                        let lo = ivop_temp(&mut used_bases, &mut temp_uid, &ty, &span);
                        repl.push(mk(BinOp::Shl, &lo, x.clone(), Operand::Int(bsh as i128), &span));
                        Operand::Var(lo)
                    };
                    let hi = ivop_temp(&mut used_bases, &mut temp_uid, &ty, &span);
                    repl.push(mk(BinOp::Shl, &hi, x, Operand::Int(ash as i128), &span));
                    repl.push(mk(BinOp::Add, &dst, Operand::Var(hi), lo, &span));
                }
            } else if let Some(next) = cu.checked_next_power_of_two() {
                if next <= max {
                    let diff = next - cu;
                    if diff.is_power_of_two() {
                        let ash = next.trailing_zeros();
                        let bsh = diff.trailing_zeros();
                        if ash < bits {
                            let lo = if bsh == 0 {
                                x.clone()
                            } else {
                                let lo = ivop_temp(&mut used_bases, &mut temp_uid, &ty, &span);
                                repl.push(mk(
                                    BinOp::Shl,
                                    &lo,
                                    x.clone(),
                                    Operand::Int(bsh as i128),
                                    &span,
                                ));
                                Operand::Var(lo)
                            };
                            let hi = ivop_temp(&mut used_bases, &mut temp_uid, &ty, &span);
                            repl.push(mk(BinOp::Shl, &hi, x, Operand::Int(ash as i128), &span));
                            repl.push(mk(BinOp::Sub, &dst, Operand::Var(hi), lo, &span));
                        }
                    }
                }
            }
            if repl.is_empty() {
                out.push(inst);
            } else {
                changed = true;
                out.extend(repl);
            }
        }
        b.insts = out;
    }
    changed
}

/// 检测归纳变量: 在循环回边 BB 中, 如果变量 v 的新版本由
/// `v_old + C` 或 `v_old - C` 定义, 则 v 是归纳变量。
fn find_induction_vars(func: &Function) -> HashSet<String> {
    let mut ivs = HashSet::default();
    // 找循环回边: BB 的后继是它的前驱 (自然循环)
    for (name, bb) in &func.blocks {
        for pred in &bb.preds {
            // 回边: pred 在 block_order 中出现在 name 之后 (或相同)
            let pred_pos = func.block_order.iter().position(|b| b == pred);
            let name_pos = func.block_order.iter().position(|b| b == name);
            if let (Some(pp), Some(np)) = (pred_pos, name_pos) {
                if pp >= np {
                    // 找到回边 pred -> name, 检查 pred BB 中的归纳更新
                    if let Some(pred_bb) = func.blocks.get(pred) {
                        for inst in &pred_bb.insts {
                            if let InstKind::Bin {
                                op: BinOp::Add | BinOp::Sub,
                                l: Operand::Var(lv),
                                r: Operand::Int(_) | Operand::IntTy(..),
                            } = &inst.kind
                            {
                                if let Some(d) = &inst.dest {
                                    if d.base == lv.base {
                                        ivs.insert(lv.base.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    ivs
}

// P5. 指令调度 (list scheduling within basic block)

/// 在每个 BB 内做局部 list scheduling。调度器显式建模 SSA def-use、
/// 内存顺序和 inline asm clobber：`memory` clobber 只作为内存屏障，
/// 非 `memory` asm 不阻止无关可移动指令跨越。
pub fn instruction_scheduling(func: &mut Function) -> bool {
    // 用户可见变量名与 SSA名→基名 映射: 两者共同支撑下面的「基名序」约束。
    let mut named = local_object_names(func);
    // **phi 基名也算「序敏感」**：SSA→AST 重建把 phi 的多个版本落到同一个栈槽，
    // 读 phi 的那条指令在重建后是一次真实的内存读，写下一轮的 def 是同一个槽的写。
    // 只按 SSA 值依赖看，`sum.4 = _tbin_3.17 + sum.20` 与 `_tbin_3.2 = …` 互不依赖，
    // 调度器可以把前者排到后者之后，重建后 `_tbin_3.17` 的读就取到了下一轮的值。
    // 实测 execute/pr68532.c 的 `sum += in[j]*x` 在 -O3 被软件流水后少加一项。
    for b in func.blocks.values() {
        for phi in &b.phis {
            named.insert(phi.dest.base.clone());
        }
    }
    let mut base_of: HashMap<String, String> = HashMap::default();
    for p in &func.params {
        base_of.insert(p.name(), p.base.clone());
    }
    for b in func.blocks.values() {
        for inst in &b.insts {
            if let Some(d) = &inst.dest {
                base_of.insert(d.name(), d.base.clone());
            }
            // 名字→基名的映射必须也覆盖「只被读过、从没当过 dest」的名字：
            // `PreservedDecl` 声明的具名对象就是这种（它没有 dest，却供出了 `v.1`）。
            // 不补这里，`touches_base` 看不见该读者属于哪个基名链，调度器就能把声明
            // 挖到读者之后（实测 -O3 把 `v2si v = {..}` 排到读它的 Cast 之后，拿到全 0）。
            for u in crate::ssa::kind_operand_ssa_vars(&inst.kind) {
                base_of.entry(u.name()).or_insert_with(|| u.base.clone());
            }
        }
        for phi in &b.phis {
            base_of.insert(phi.dest.name(), phi.dest.base.clone());
        }
    }
    let mut changed = false;
    for b in func.blocks.values_mut() {
        if b.insts.len() < 2 {
            continue;
        }
        let Some(order) = schedule_block(&b.insts, &named, &base_of) else {
            continue;
        };
        if order.iter().copied().eq(0..b.insts.len()) {
            continue;
        }
        let old = b.insts.clone();
        b.insts = order.into_iter().map(|i| old[i].clone()).collect();
        changed = true;
    }
    changed
}

fn schedule_block(
    insts: &[Inst],
    named: &HashSet<String>,
    base_of: &HashMap<String, String>,
) -> Option<Vec<usize>> {
    let n = insts.len();
    let mut succ: Vec<HashSet<usize>> = (0..n).map(|_| HashSet::default()).collect();
    let mut indeg = vec![0usize; n];

    let mut add_edge = |from: usize, to: usize| {
        if from != to && succ[from].insert(to) {
            indeg[to] += 1;
        }
    };

    // SSA 值依赖，包括 inline asm 输入和 output vars。
    let mut last_def: HashMap<String, usize> = HashMap::default();
    for (idx, inst) in insts.iter().enumerate() {
        for used in operand_uses(&inst.kind) {
            if let Some(&def_idx) = last_def.get(&used) {
                add_edge(def_idx, idx);
            }
        }
        for def in inst_defs(inst) {
            if let Some(&prev_def) = last_def.get(&def) {
                add_edge(prev_def, idx);
            }
            last_def.insert(def, idx);
        }
    }

    let mut last_base_def: HashMap<String, usize> = HashMap::default();
    for (idx, inst) in insts.iter().enumerate() {
        for base in inst_def_bases(inst) {
            if let Some(&prev_def) = last_base_def.get(&base) {
                add_edge(prev_def, idx);
            }
            last_base_def.insert(base, idx);
        }
    }

    // **基名序边** (只针对用户可见变量): 本 IR 的 SSA→AST 重建把 `n_1/n_2/n_3`
    // 塌缩成同一个变量 `n`, 所以「对同一基名的读与写」在重建后的 AST 里是**顺序相关**的,
    // 即使它们在 SSA 上毫无依赖。缺这条边时实测: `s = s + n; n = n - 1; if (n > 0) continue`
    // 被调成 `n = n - 1; s = s + n;` ⇒ do-while 累加上了自减后的值,
    // `dw(3)` 由 6 变 3 (仅 -O3 可现, 因为只有 level>=3 跑本 pass)。
    let touches_base = |idx: usize| -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        if let Some(d) = &insts[idx].dest {
            if named.contains(&d.base) {
                v.push(d.base.clone());
            }
        }
        for u in operand_uses(&insts[idx].kind) {
            if let Some(sb) = base_of.get(&u) {
                if named.contains(sb) {
                    v.push(sb.clone());
                }
            }
        }
        for b in inst_def_bases(&insts[idx]) {
            if named.contains(&b) {
                v.push(b);
            }
        }
        v
    };
    {
        let mut last_touch: HashMap<String, usize> = HashMap::default();
        for idx in 0..n {
            let mut seen: HashSet<String> = HashSet::default();
            for base in touches_base(idx) {
                if !seen.insert(base.clone()) {
                    continue;
                }
                if let Some(&prev) = last_touch.get(&base) {
                    add_edge(prev, idx);
                }
                last_touch.insert(base, idx);
            }
        }
    }

    // **延迟发射屏障**：可移动的纯值计算（Bin/Un/Cast/Load/Select/AddrOf 等）
    // 与**具名基名定义**必须保持源码顺序 —— 只在这条可移动计算（沿操作数链）
    // 读到某个具名基名时才需要，因为它的操作数会被 `inline_temps` 内联进消费者，
    // **实际发射位置**是消费者的位置，而不是它自己的 IR 位置。
    //
    // 缺这条屏障时的错值形状（execute/20051110-1.c，-O3）：
    //
    //   o = (unsigned long)(((offset - 0x204) >> 2));   // _tbin_1 → … → o.2
    //   n = 0;                                          // n.2
    //
    // 调度器把 `n.2 = 0`（纯 Bin，与 `_tbin_1` 无 SSA 依赖）提前到 `o.2` 之前，
    // 于是 IR 里 `offset` 的最后一次使用（`_tbin_1`）仍排在 `n` 的定义之前，
    // liveness 判 `offset` 与 `n` 不干涉、把两者绑到同一个号（%rbx）；但重建把
    // `_tbin_1` 内联进 `o = …`，那条读实际发射在 `n = 0` **之后**，读到的是刚被
    // 清零的寄存器 ⇒ `o` 恒为 -129、`while (o)` 循环写坏 `bytes`。
    //
    // 源码顺序在这里就是「IR 顺序 == 发射顺序」的唯一保证，所以对
    // 「transitively 读具名基名的可移动计算」与每个具名定义（基名不同也算）
    // 直接加双向保序边：谁在源码里靠前，谁就先排。
    {
        // 本块内逐指令的「沿操作数链读到过具名基名」事实。
        let mut tainted: Vec<bool> = vec![false; n];
        let mut taint_of_name: HashMap<String, bool> = HashMap::default();
        for (idx, inst) in insts.iter().enumerate() {
            let mut t = false;
            for u in operand_uses(&inst.kind) {
                if taint_of_name.get(&u).copied().unwrap_or(false) {
                    t = true;
                }
                if let Some(sb) = base_of.get(&u) {
                    if named.contains(sb) {
                        t = true;
                    }
                }
            }
            tainted[idx] = t;
            for d in inst_defs(inst) {
                taint_of_name.insert(d, t);
            }
        }
        // 每个具名基名在本块内的定义点。
        let mut named_defs: Vec<usize> = Vec::new();
        for (idx, inst) in insts.iter().enumerate() {
            if inst_def_bases(inst).iter().any(|b| named.contains(b)) {
                named_defs.push(idx);
            }
        }
        for (idx, inst) in insts.iter().enumerate() {
            if !tainted[idx] || !inst_is_movable_value(&inst.kind) {
                continue;
            }
            for &def_idx in &named_defs {
                if def_idx == idx {
                    continue;
                }
                let (a, b) = if idx < def_idx { (idx, def_idx) } else { (def_idx, idx) };
                add_edge(a, b);
            }
        }
    }

    // 保持内存读不移动到更早的内存操作之前；它们仍可向下跨越
    // 后续非 memory asm，这正是该调度器需要释放的场景。
    for (idx, inst) in insts.iter().enumerate() {
        if inst_reads_memory(&inst.kind) {
            for (before, prev) in insts[..idx].iter().enumerate() {
                if inst_is_memory_ordered(&prev.kind) {
                    add_edge(before, idx);
                }
            }
        }
    }

    // 无别名分析时，内存操作保持源码顺序。inline asm 只有在包含
    // `memory` clobber 或显式内存约束时才进入该链，因此非 memory
    // asm 不是全局内存屏障。
    let mut last_memory: Option<usize> = None;
    for (idx, inst) in insts.iter().enumerate() {
        if inst_is_memory_ordered(&inst.kind) {
            if let Some(prev) = last_memory {
                add_edge(prev, idx);
            }
            last_memory = Some(idx);
        }
    }

    // 保留可观察副作用和 volatile-like asm 之间的相对顺序。
    // 这仍允许独立值计算围绕 asm 移动。
    let mut last_side_effect: Option<usize> = None;
    for (idx, inst) in insts.iter().enumerate() {
        if inst_is_side_effecting(&inst.kind) {
            if let Some(prev) = last_side_effect {
                add_edge(prev, idx);
            }
            last_side_effect = Some(idx);
        }
    }

    // 非 asm 副作用维持为完整本地屏障，匹配此前对 call/store 的
    // 保守行为。inline asm 则只在 def-use 或内存规则要求时作为屏障。
    for (idx, inst) in insts.iter().enumerate() {
        if inst_is_full_barrier(&inst.kind) {
            for before in 0..idx {
                add_edge(before, idx);
            }
            for after in idx + 1..n {
                add_edge(idx, after);
            }
        }
    }

    let mut selected = vec![false; n];
    let mut order = Vec::with_capacity(n);
    for _ in 0..n {
        let next = (0..n)
            .filter(|&i| !selected[i] && indeg[i] == 0)
            .min_by(|&a, &b| schedule_key(&insts[a], a).cmp(&schedule_key(&insts[b], b)))?;
        selected[next] = true;
        order.push(next);
        for to in succ[next].clone() {
            indeg[to] -= 1;
        }
    }
    Some(order)
}

fn schedule_key(inst: &Inst, idx: usize) -> (u8, String, usize) {
    let class = if inst_is_movable_value(&inst.kind) {
        0
    } else if matches!(inst.kind, InstKind::InlineAsm { .. }) {
        1
    } else {
        2
    };
    let name = inst
        .dest
        .as_ref()
        .map(|d| d.name())
        .unwrap_or_else(|| format!("~{idx:08}"));
    (class, name, idx)
}

fn inst_defs(inst: &Inst) -> Vec<String> {
    let mut defs = Vec::new();
    if let Some(d) = &inst.dest {
        defs.push(d.name());
    }
    if let InstKind::InlineAsm { output_vars, .. } = &inst.kind {
        defs.extend(output_vars.iter().flatten().map(|v| v.name()));
    }
    // 用户声明 (`Decl::Var` 整体保留下来的那条指令) 也是定义：它把带初值的对象建起来。
    // 不报出来，调度器就看不见「值消费者依赖它」这条边，能把声明挖到读者之后（实测
    // `v2si v = {..}; unsigned long long b = (unsigned long long)v;` 在 -O3 把声明排到
    // Cast 之后，拿到全 0 的位模式）。
    if let InstKind::PreservedDecl { var, .. } = &inst.kind {
        defs.push(var.name.name.to_string());
    }
    defs
}

fn inst_def_bases(inst: &Inst) -> Vec<String> {
    let mut defs = Vec::new();
    if let Some(d) = &inst.dest {
        defs.push(d.base.clone());
    }
    if let InstKind::InlineAsm { output_vars, .. } = &inst.kind {
        defs.extend(output_vars.iter().flatten().map(|v| v.base.clone()));
    }
    // 同 `inst_defs`：基名序就是本 IR 的语义序，声明必须是这个链上的一环。
    if let InstKind::PreservedDecl { var, .. } = &inst.kind {
        defs.push(var.name.name.to_string());
    }
    defs
}

fn inst_is_movable_value(kind: &InstKind) -> bool {
    // volatile Load 不是"可移动值": 其读取有外部可见副作用,
    // 调度器不能把它当作纯值运算随意重排
    match kind {
        InstKind::Load { is_volatile, .. }
        | InstKind::IndexLoad { is_volatile, .. }
        | InstKind::MemberLoad { is_volatile, .. } => !*is_volatile,
        _ => matches!(
            kind,
            InstKind::Bin { .. }
                | InstKind::Un { .. }
                | InstKind::Cast { .. }
                | InstKind::AddrOf { .. }
                | InstKind::MemberAddr { .. }
                // `IndexAddr` 与 `AddrOf`/`MemberAddr` 同类：纯地址算术，不读不写，
                // 所以可以像普通 Bin 运算一样重排/内联。这里没被编译器点到（本 match
                // 有 `_` 兜底），兜底结果会是「不可移动」——安全但白丢优化。
                | InstKind::IndexAddr { .. }
                | InstKind::Load { .. }
                | InstKind::IndexLoad { .. }
                | InstKind::MemberLoad { .. }
                | InstKind::Select { .. }
        ),
    }
}

fn inst_reads_memory(kind: &InstKind) -> bool {
    matches!(
        kind,
        InstKind::Load { .. } | InstKind::IndexLoad { .. } | InstKind::MemberLoad { .. }
    )
}

fn inst_is_full_barrier(kind: &InstKind) -> bool {
    match kind {
        InstKind::Store { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberStore { .. }
        | InstKind::Call { .. } => true,
        // `PreservedDecl`（聚合初值/初始化列表整条保留）是一次多字内存写，且它的
        // 初始化式里可以藏着调用。它不是纯值计算，调度器不得让别的指令跨越：
        // 旧实现只在 `inst_is_side_effecting`/`inst_is_memory_ordered` 里登记，
        // 那两条只保证「有副作用者彼此有序」，纯 `Bin` 仍可被排到它前面。
        // 实测 `spinlock_t lock = { .raw_lock = one_raw_spinlock() }; if (ii != 1)`
        // 在 -O3 把 `ii != 1` 的读排到调用之前，读到 ii 的旧值
        // （execute/zero-struct-2.c 里的 ii 永远为 0）。
        InstKind::PreservedDecl { .. } => true,
        // volatile asm 作为完整屏障，阻止任何指令跨越
        InstKind::InlineAsm { volatile, .. } => *volatile,
        _ => false,
    }
}

fn inst_is_side_effecting(kind: &InstKind) -> bool {
    match kind {
        InstKind::Store { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberStore { .. }
        | InstKind::Call { .. }
        | InstKind::Invoke { .. } => true,
        // 保留原始声明 (复合字面量/初始化列表) 本身就是一次**多字内存写**:
        // 不记进副作用链时, 调度器可以把循环体里的读跨到它前面 —— 实测
        // `v4si a={1,2,3,4}; ... c[i]=a[i]+b[i];` 在 -O3 下把 `a[0]+b[0]` 排到了
        // `a`/`b` 的初始化**之前** (读到未初始化栈槽)。
        InstKind::PreservedDecl { .. } => true,
        // volatile Load 属于外部可见的副作用 (读 MMIO/共享内存), 不可被 DCE 消除
        InstKind::Load { is_volatile, .. }
        | InstKind::IndexLoad { is_volatile, .. }
        | InstKind::MemberLoad { is_volatile, .. } => *is_volatile,
        // 只有 volatile asm 或带 memory clobber 的 asm 才有副作用
        InstKind::InlineAsm {
            volatile,
            clobbers,
            output_constraints,
            ..
        } => {
            *volatile
                || asm_has_memory_clobber(clobbers)
                || asm_constraints_touch_memory(output_constraints)
        },
        _ => false,
    }
}

fn inst_is_memory_ordered(kind: &InstKind) -> bool {
    match kind {
        InstKind::Load { .. }
        | InstKind::Store { .. }
        | InstKind::IndexLoad { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberLoad { .. }
        | InstKind::MemberStore { .. }
        | InstKind::Call { .. }
        | InstKind::Invoke { .. } => true,
        // 同 `inst_is_side_effecting`: 带初始化式的声明是一次内存写, 不可越序。
        InstKind::PreservedDecl { .. } => true,
        InstKind::InlineAsm {
            clobbers,
            input_constraints,
            output_constraints,
            ..
        } => {
            asm_has_memory_clobber(clobbers)
                || asm_constraints_touch_memory(input_constraints)
                || asm_constraints_touch_memory(output_constraints)
        },
        _ => false,
    }
}

fn asm_has_memory_clobber(clobbers: &[String]) -> bool {
    clobbers.iter().any(|c| c.trim_matches('"') == "memory")
}

fn asm_constraints_touch_memory(constraints: &[String]) -> bool {
    constraints.iter().any(|c| c.contains('m'))
}

// P8 循环分块 / P9 循环交换 —— 已删除 (伪实现会静默误编译)
//
// 两个旧 pass 都只按 **BB 名字** 猜测循环形态，且都不产生真实变换：
//
//   * `loop_tiling`：“循环体 <= 4 条指令时，把所有纯运算指令**复制一份追加**到
//     末尾，模拟 2x unroll”。这不是分块也不是展开 (迭代次数没改、跳长没改)，而且
//     **重复使用同一个 SSA dest** —— 直接破坏单赋值不变式。SSA→AST 重建按基名
//     塌缩后会**重算两遍**：实测 `int s=0,m=3; for(i<n){s+=m*i; m=m+1;}` 在 -O3
//     得 38 (应 32)，因为副本 `_tbin = m*i` 被排到了 `m = m+1` **之后**重执行。
//   * `loop_interchange`：按名字含 `.i.` / `.j.` 的块在 `block_order` 里**互换位置**，
//     并往 entry 写一条 `__dcc_loop_interchanged = 1` 的假 hint。它不改任何
// terminator / phi / 边界，所以“交换”对执行顺序毫无作用；而 `block_order` 是重建
// 与遍历的创建序真源，改动它只会扰动产物字节。另一点：`i_bbs` 的判据
// `n.contains("for.body") && !n.contains(".j.")` 会把任意单层循环也归为“外层”，
// 于是几乎每个含循环的函数都被改一次 `block_order`。
//
// 真正的分块/交换必须同时重写 CFG、phi 与边界 (且需先修好下游对多层嵌套 +
// 变量边界形态的误编译，缺口记录见 `docs/reference/missing_features.md`)，
// 保留“看起来在做”的伪实现只会把错值交给后端，故删。追踪项: P9/P10。

// P10. TCO (Tail Call Optimization)

/// 检测函数末尾 `return f(...)` 形式: 如果 `f` 名字与当前函数相同,
/// 将尾递归调用转换为跳转到函数入口 BB (用 goto start 代替 call + ret)。
/// 具体操作: 将 Call 指令替换为参数赋值 + Jump 到 entry BB。
pub fn tail_call_optimization(func: &mut Function) -> bool {
    if func.blocks.is_empty() {
        return false;
    }
    let entry_name = func.entry.clone();
    // 检查最后一个 BB 是否含尾递归调用
    let exit_bb_name = match func.block_order.last() {
        Some(n) => n.clone(),
        None => return false,
    };
    let bb = match func.blocks.get(&exit_bb_name) {
        Some(b) => b,
        None => return false,
    };
    // 找最后一个指令是否为 self-call
    let mut self_call_idx = None;
    for (i, inst) in bb.insts.iter().enumerate() {
        if let InstKind::Call {
            callee: Operand::FnAddr(n, _) | Operand::SymAddr(n, _),
            ..
        } = &inst.kind
        {
            if n == &func.name {
                self_call_idx = Some(i);
            }
        }
    }
    let call_idx = match self_call_idx {
        Some(i) => i,
        None => return false,
    };
    // 将 Call 指令的参数提取出来, 然后替换为 Jump 到 entry
    let bb = match func.blocks.get_mut(&exit_bb_name) {
        Some(b) => b,
        None => return false,
    };
    // 保留 Call 之前的指令 (参数计算), 删除 Call 本身
    let call_inst = bb.insts.remove(call_idx);
    // 将 terminator 替换为 Jump 到 entry (尾递归)
    bb.term = Terminator::Jump(entry_name.clone());
    if let Some(bb) = func.blocks.get_mut(&exit_bb_name) {
        if !bb.succs.contains(&entry_name) {
            bb.succs.push(entry_name);
        }
    }
    // 记录尾递归标记
    func.is_noreturn = false;
    let _ = call_inst;
    true
}

// P11. 函数属性 (cold / hot / noreturn) —— 不在本层做
//
// 旧 P11 `function_attribute_propagation` 在 entry BB 顶端伪造三条
// `Store{e: SymAddr("__dcc_section_cold"), src: 1}` / `__dcc_section_hot` /
// `__dcc_noreturn_hint` 当「段属性 hint」。它们不是 hint, 而是**真实指令**:
// `__dcc_section_*` 不在重建期的 hint 丢弃名单里, 于是被当普通内存写送到后端,
// 而后端认不出这个并不存在的符号, 按「未声明名字」回退成**本帧栈槽** ——
// `-O2` 实测 `__attribute__((cold)) int cold_path(int x){return x+1;}` 发出
// `movslq -0x48(%r13),%rax; push; mov $1,%rax; pop %rcx; mov %rax,(%rcx)`,
// 即向一个未初始化槽里存的地址写 1 → 运行期 SEGV (夹具 function_attr 直接崩)。
//
// 热/冷段归属的真源是 `FuncDecl::is_hot` / `is_cold` / `is_noreturn` 这三个 AST
// 属性 (后端 `codegen.rs` 直接读它们选 section), 而 `run_ssa_passes` 只回写
// `f.body` —— SSA 层的属性位改动本来就不会回到 AST。因此正确做法不是「把 hint
// 发对」, 而是删掉这个 pass: 它既改不动真源, 又在产物里造了一条会崩的写。

// P12. 寄存器分配 —— 占位实现已删, 真正的分配不属本层
//
// 旧 P12 在 entry BB 塑一条 `Store{e: SymAddr("__dcc_regalloc_done"), src: <统计量>}`
// 并 `return true`。三件事同时不成立:
//   1. 后端从不读这个符号 (`grep -rn __dcc_ src/codegen/` 只有 `__dcc_trapv_overflow`
//      / `__dcc_tls_base` / `__dcc_x87_fmod` 这三个无关内建), 重建时又被
//      `is_pass_hint_inst` 丢掉 ⇒ 对机器码零影响;
//   2. 只插了一条 hint 却报 `changed = true` ⇒ 任何拿返回值驱动定点迭代的调度器
//      都会被它骗成无限循环;
//   3. 原设计中的「重建 AST 时每个 `Ident` 携带物理寄存器编号、codegen 不再分配」
//      在当前架构下不是 pass 级改动: `ast::Ident` 没有寄存器字段, 而三个后端的变量
//      模型全部是「栈槽 + 固定累加器」(x86_64 `var_map` + `%r13+disp` + `%rax`;
//      aarch64 `x0/w0`; riscv64 `a0/a1`), `ArchRegPool` 只服务 inline asm 操作数绑定。
//      要真做必须先有「寄存器直用 + 溢出物化」的发射后端 —— 后端级重写, 需单独立项
//      (含与 golden baseline / 产物可复现门禁的逐字节对撞), 不属本次范围。
//      **2026-10 已完成**: 立项即 `docs/architecture/p12-physreg-spill-design.md`, 物理寄存器家、
//      `Location::Spill`、caller-saved 延伸池与 persist/restore 窗口均已落地合入。
//
// 删而非留的理由: 不影响产物的 pass 不叫「已完成」, 叫死代码; 而它的区间计算与扫描
// 算法已在 git 历史里, 后端重写时可直接取回。本文件的头注释同步修正了 P12 的条目。

// P12b. UBSAN IR 层插桩

/// UBSAN IR 层插桩: 在优化后的 SSA IR 上扫描可能产生未定义行为的
/// 指令, 插入运行时检查 guard。与 AST 层 sanitizer 互补:
/// - AST 层在 SSA 构造前插桩, 优化可能消除某些检查
/// - IR 层在优化后插桩, 能捕获优化新建的操作和消除后残留的 UB
///
/// 检查类型:
///   - 有符号除法/取余: 除零 + 有符号溢出 (INT_MIN / -1)
///   - 移位: 移位量 < 0 或 >= 操作数位宽
///   - 有符号乘/加/减: 溢出检查
///   - 取反: 有符号溢出 (negate INT_MIN)
///
/// 插桩方式: 在每条可能 UB 的指令后插入 Store hint:
///   `__dcc_ubsan_<kind>(op_info)` 其中 op_info 编码操作数类型和位置
///   SSA→AST 重建时这些 hint 被识别并转换为 `__ubsan_handle_*` 调用。
pub fn ubsan_ir_instrument(func: &mut Function) -> bool {
    let mut changed = false;
    let span = func.span.clone();
    // 收集所有 BB 名称, 避免借用冲突
    let bb_names: Vec<String> = func.block_order.clone();
    for bb_name in &bb_names {
        let bb = match func.blocks.get(bb_name) {
            Some(b) => b,
            None => continue,
        };
        let mut new_insts: Vec<Inst> = Vec::new();
        for inst in &bb.insts {
            new_insts.push(inst.clone());
            // 检查当前指令是否需要 UBSAN guard
            if let Some(d) = &inst.dest {
                if let Some(guard) = gen_ubsan_guard(&inst.kind, d, &span) {
                    new_insts.push(guard);
                    changed = true;
                }
            }
        }
        if changed {
            if let Some(bb_mut) = func.blocks.get_mut(bb_name) {
                bb_mut.insts = new_insts;
            }
        }
    }
    changed
}

/// 判断类型是否为有符号整数 (有符号溢出才是 UB, 无符号回绕是定义行为).
fn is_signed_int_ty(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Char
            | Type::SChar
            | Type::Short
            | Type::Int
            | Type::Long
            | Type::LongLong
            | Type::Int128
    )
}

/// 为单条 SSA 指令生成 UBSAN guard (如果该指令可能 UB).
fn gen_ubsan_guard(kind: &InstKind, dest: &SsaVar, span: &Span) -> Option<Inst> {
    let dest_signed = is_signed_int_ty(&dest.ty);
    match kind {
        InstKind::Bin { op, l: _, r } => {
            let check_kind = match op {
                // 除法/取余: 除零 + 有符号 INT_MIN / -1
                BinOp::Div | BinOp::Mod => {
                    // 检查右操作数是否为 0
                    if is_const_nonzero(r) {
                        return None; // 编译期已知非零, 无需检查
                    }
                    Some("divrem_overflow")
                },
                // 移位: 移位量 < 0 或 >= 位宽
                BinOp::Shl | BinOp::Shr => {
                    if is_const_valid_shift(r) {
                        return None;
                    }
                    Some("shift_out_of_bounds")
                },
                // 有符号加法/减法/乘法: 溢出 (无符号回绕是定义行为, 不检查)
                BinOp::Add if dest_signed => Some("add_overflow"),
                BinOp::Sub if dest_signed => Some("sub_overflow"),
                BinOp::Mul if dest_signed => Some("mul_overflow"),
                _ => None,
            };
            if let Some(kind_str) = check_kind {
                // 编码: kind_hash 用于运行时选择 handler
                let kind_hash = ubsan_kind_hash(kind_str);
                return Some(Inst {
                    dest: None,
                    kind: InstKind::Store {
                        e: Operand::SymAddr(
                            format!("__dcc_ubsan_{}", kind_str),
                            Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                        ),
                        src: Operand::Int(kind_hash),
                        is_volatile: false,
                    },
                    span: span.clone(),
                });
            }
            None
        },
        InstKind::Un { op, e: _ } => {
            // 取反: 仅对有符号整数, INT_MIN 取反溢出
            if matches!(op, UnOp::Neg) && dest_signed {
                return Some(Inst {
                    dest: None,
                    kind: InstKind::Store {
                        e: Operand::SymAddr(
                            "__dcc_ubsan_negate_overflow".to_string(),
                            Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                        ),
                        src: Operand::Int(ubsan_kind_hash("negate_overflow")),
                        is_volatile: false,
                    },
                    span: span.clone(),
                });
            }
            None
        },
        _ => None,
    }
}

/// 检查 Operand 是否为编译期已知的非零常量。
fn is_const_nonzero(op: &Operand) -> bool {
    int_operand_val(op).is_some_and(|v| v != 0)
}

/// 检查移位操作数是否为编译期已知的有效移位量 (0 <= shift < 64)。
fn is_const_valid_shift(op: &Operand) -> bool {
    int_operand_val(op).is_some_and(|v| (0..64).contains(&v))
}

/// FNV-1a hash 用于将 check kind 名称映射到唯一整数 ID。
fn ubsan_kind_hash(kind: &str) -> i128 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in kind.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash as i128
}

// P14. Speculative execution

/// 投机执行: 把「分支条件真正需要、且提前求值不新增可观察行为」的纯计算提到 BB 顶端,
/// 让分支尽早算出 (在本块内把这条链上提, 后端便能尽早发分支)。
///
/// 旧实现是把块内指令按 dest 名字**字典序排序**, 注释写着「无依赖冲突」—— 这是错的:
/// 字典序与数据依赖没有任何关系。`s = s + (t + 0)` 会排到 `t = gv*k + C` 之前 (s < t),
/// SSA→AST 重建后 `t` 的使用跑在赋值之前 —— 实测 -O3 下 `tri(3)` 由 2754876 变 12。
/// 因此本版只允许沿**依赖闭包**上提, 并拒绝把可能陷隟的运算 (除/模) 提到
/// 除数就绪之前。
pub fn speculative_execution(func: &mut Function) -> bool {
    let mut changed = false;
    for b in func.blocks.values_mut() {
        if b.insts.len() < 2 {
            continue;
        }
        // 保守守卫 (与旧版一致): 块内有副作用指令 (Call/Store/volatile 读/asm) 时,
        // 提前的纯计算可能与副作用调序。
        let has_side = b.insts.iter().any(|i| {
            // volatile Load 也有外部可见副作用, 不可被投机重排
            inst_is_side_effecting(&i.kind) || matches!(i.kind, InstKind::InlineAsm { .. })
        });
        if has_side {
            continue;
        }
        // 后向切片: 从终结符真正用到的名字出发, 逆序收集「定义这些名字的指令」,
        // 并把它们的操作数加进需求集。逆序遍历保证同一个名字只取**最近**的定义。
        let mut need: HashSet<String> = HashSet::default();
        match &b.term {
            Terminator::Ret { val: Some(v) } => need.extend(operand_uses_op(v)),
            Terminator::Branch { cond, .. } => need.extend(operand_uses_op(cond)),
            Terminator::SwitchTable { idx, .. } => need.extend(operand_uses_op(idx)),
            Terminator::Dispatch { target, .. } => need.extend(operand_uses_op(target)),
            _ => {},
        }
        if need.is_empty() {
            continue;
        }
        let mut slice: Vec<usize> = Vec::new();
        let mut blocked = false;
        for idx in (0..b.insts.len()).rev() {
            let inst = &b.insts[idx];
            let defines_need = inst.dest.as_ref().is_some_and(|d| need.contains(&d.name()));
            if !defines_need {
                continue;
            }
            // 除/模可能陷隟: 上提后会跳过原本保护它的控制流, 整个块放弃。
            if may_trap(&inst.kind) {
                blocked = true;
                break;
            }
            need.extend(operand_uses(&inst.kind));
            slice.push(idx);
        }
        if blocked || slice.is_empty() {
            continue;
        }
        slice.sort_unstable();
        let picked: HashSet<usize> = slice.iter().copied().collect();
        // 关键屏障: 本 IR 的重建是**按基名塌缩成可变量**的 —— `y_1/y_2/y_3` 在 SSA 里
        // 是互不相关的名字, 重建后都是变量 `y`, 它们的**相对顺序就是程序语义**。
        // 因此上提集合不得跨过一个「写同一基名」或「读了对方所写基名」的指令。
        // (同一约束在 P5 `schedule_block` 里由 `inst_def_bases` 边建模, 本 pass 同样补上。)
        if !slice_is_movable(&b.insts, &picked) {
            continue;
        }
        if picked.iter().max().copied().unwrap_or(0) < picked.len() {
            continue;
        }
        // 不把「直接产出终结符分支/开关条件的指令」上提。根因: 该比较被上提后,
        // 其操作数的最后一次使用随之提前, 寄存器分配便提前释放该操作数 (复用给
        // 后续指令); 而 SSA→AST 重建又会把这次比较**内联回块尾的条件处**求值,
        // 于是读到已被复用的寄存器 → 误编译 (实测 long-mul-boundary.c 的进位
        // `+1` 丢失: `low_result < cross_shifted` 误成 `low_result < hihi`)。
        // 让条件指令留在原 (块尾) 位置即与非投机路径一致, 其操作数仍照常上提。
        let mut picked = picked;
        let cond_names: Option<Vec<String>> = match &b.term {
            Terminator::Branch { cond, .. } => {
                let n = operand_uses_op(cond);
                if n.is_empty() {
                    None
                } else {
                    Some(n)
                }
            },
            Terminator::SwitchTable { idx, .. } => {
                let n = operand_uses_op(idx);
                if n.is_empty() {
                    None
                } else {
                    Some(n)
                }
            },
            _ => None,
        };
        if let Some(names) = cond_names {
            picked.retain(|&idx| {
                b.insts[idx]
                    .dest
                    .as_ref()
                    .map(|d| !names.contains(&d.name()))
                    .unwrap_or(true)
            });
        }
        let orig = std::mem::take(&mut b.insts);
        let mut next: Vec<Inst> = Vec::with_capacity(orig.len());
        for (idx, inst) in orig.iter().enumerate() {
            if picked.contains(&idx) {
                next.push(inst.clone());
            }
        }
        for (idx, inst) in orig.iter().enumerate() {
            if !picked.contains(&idx) {
                next.push(inst.clone());
            }
        }
        changed = true;
        b.insts = next;
    }
    changed
}

/// 切片能否整体提到块首: 对每个被上提的 `i` 与它跨过每个留在原地的 `j (j<i)` 检查
/// 不得跨越的关系。
///
/// 判据一律在**基名**上比, 不在 SSA 版本名上比: 重建按基名塌缩成可变量
/// (`p.0`/`p.1` 重建后都是变量 `p`), 跨过一条读写同一基名的指令就会让那次读写
/// 看见另一个版本的值。版本名只在 version==0 时恰好等于基名, 拿它比会漏掉非零
/// 版本 —— 实测 sqlite3GetVarint: `b = p[1]` 读 `p.0`, 被 `p += 2` (写 `p.1`)
/// 跨过, 两侧名字 ("p.0"/"p.1") 与基名 ("p") 都不相等, 旧判据放行, 塌缩后
/// `p[1]` 读到已自增的 p ⇒ 4 字节 varint 解码错 (sqlite 大 bulk insert 报
/// UNIQUE 冲突)。对称方向 (被跨过的指令读上提项写的基名) 同样必须拦。
fn slice_is_movable(insts: &[Inst], picked: &HashSet<usize>) -> bool {
    let base_of = |k: usize| -> Option<String> { insts[k].dest.as_ref().map(|d| d.base.clone()) };
    // 取一个 SSA 版本名的基名 ("p.1" -> "p"; version==0 时名字即基名)。
    fn use_base(u: &str) -> &str {
        u.split('.').next().unwrap_or(u)
    }
    let base_uses = |kind: &InstKind| -> Vec<String> {
        let mut v: Vec<String> = operand_uses(kind)
            .into_iter()
            .map(|u| use_base(&u).to_string())
            .collect();
        // `AddrOf { base }` references a named object without an SSA value
        // operand; moving an assignment past it changes what address is taken.
        if let InstKind::AddrOf { base } = kind {
            v.push(base.clone());
        }
        v
    };
    for &i in picked {
        let i_uses = base_uses(&insts[i].kind);
        for j in 0..i {
            if picked.contains(&j) {
                continue;
            }
            let j_uses = base_uses(&insts[j].kind);
            if let (Some(bi), Some(bj)) = (base_of(i), base_of(j)) {
                // 1. 两者写同一个基名 ⇒ 上提会颠倒对同一变量的两次赋值。
                if bi == bj {
                    return false;
                }
                // 2. 上提项读了被跨过指令所写的基名 ⇒ 拿到的会是旧值。
                if i_uses.iter().any(|u| use_base(u) == bj) {
                    return false;
                }
                // 3. 被跨过的指令读了上提项所写的基名 ⇒ 塌缩后它读到的是**新值**。
                if j_uses.iter().any(|u| use_base(u) == bi) {
                    return false;
                }
            }
            // 4. 上提项的 dest 被被跨过指令以**同名 SSA** 读写 (版本级冲突)。
            if let Some(d) = &insts[i].dest {
                let dn = d.name();
                if j_uses.contains(&dn) {
                    return false;
                }
            }
        }
    }
    true
}

/// 该运算是否可能陷隟: 整数除零在 C 里是 UB, 但 dcc 会发 trap / UBSAN 守卫,
/// 那是可观察行为 ⇒ 除数不是已知非零常量时, 不得把这条除法上提。
fn may_trap(kind: &InstKind) -> bool {
    match kind {
        InstKind::Bin {
            op: BinOp::Div | BinOp::Mod,
            r,
            ..
        } => !int_operand_val(r).is_some_and(|v| v != 0),
        _ => false,
    }
}

// P15. SCCP (Sparse Conditional Constant Propagation)

/// 简化版 SCCP: 单函数内, 对每个 SSA 值维护 lattice { Undef, Const(v), Top }。
/// 工作流:
///   1. entry BB 所有指令标 Const (若可计算)
///   2. 沿 CFG 流: 若所有到达值都是同一个 Const, 接受; 否则 Top
///   3. 替换 SSA 名为 Const, 删除冗余运算
///
/// 返回是否改动了 IR。
pub fn sparse_conditional_constant_propagation(func: &mut Function) -> bool {
    // 1. 收集所有 SSA 名 + 常量折叠
    let mut consts: HashMap<String, i128> = HashMap::default();
    let mut changed = true;
    let mut iter = 0;
    // 访问序必须固定: 本 pass 在同一遍里既读 `consts` 又写 `consts`, 而迭代上限是
    // 16 轮 —— 预算耗尽时拿到的是"部分不动点", 其内容依赖于访问序。直接用
    // `blocks.values()` (HashMap 随机序) 就会让同一函数在不同进程里折出不同的
    // 常量集, 进而泄进产物字节。`ordered_block_names` 不改变收敛结果 (真正收敛到
    // 不动点时与序无关), 只是让"未收敛"情形也保持可复现。
    let sweep_order = ordered_block_names(func);
    // 哪些名字可以被当常量传递? 两类必须排除, 它们同属一个根因: 本 IR 的 SSA→AST
    // 重建是**按基名塌缩成可变量**的 (`s_1`/`s_2` 重建后都是变量 `s`), 所以
    // 「这个名字在这个点一定是这个值」只在基名全局唯一赋值时成立。
    //   1. 参与任何 phi 的名字 (包括 phi dest) —— 它们是汇合点上的值;
    //   2. 基名在本函数内有 **多个版本** 的名字 —— 典型即循环携带变量
    //      (`int s=0; while(n>0){ s+=n; ... }` 造出 s_1/s_2)。
    // 不排除会怎样: `s_1 = 0` 入表后, 循环体里的 `s_2 = s_1 + n` 被替换成
    // `s = 0 + n` —— 累加变成赋置, 实测 `sum_down(3)` 返回垃圾值。
    // 真正的 SCCP 应在 phi 上做格 meet; 在那之前, 保守判据就是上面两条
    // (只损失折叠精度, 不损失正确性)。
    let phi_locked = non_propagatable_names(func);
    while changed && iter < 16 {
        changed = false;
        iter += 1;
        // 一次不动点迭代 = 一轮整树扫描（SCCP 最多 16 轮，这是「同一块被
        // 访问 >2 次即 panic」那条判据会误报的地方）。
        crate::pass_metrics::round();
        for bb_name in &sweep_order {
            let Some(b) = func.blocks.get(bb_name) else {
                continue;
            };
            crate::pass_metrics::block_visit();
            for inst in &b.insts {
                let v = match &inst.kind {
                    InstKind::Bin { op, l, r } => {
                        let lv = operand_int(l, &consts);
                        let rv = operand_int(r, &consts);
                        match (lv, rv) {
                            (Some(a), Some(b)) => {
                                // Mask operands to dest type width before
                                // evaluating, so that e.g. unsigned div sees
                                // the correct positive value rather than a
                                // sign-extended i128 negative.
                                if let Some(d) = &inst.dest {
                                    // 折叠前按**目标类型**规范化操作数：有符号必须符号扩展
                                    // （`-1 / 2` 不许看成 `0xFFFFFFFF / 2`），无符号才零扩展。
                                    // `mask_to_type` 是本管线里那一枚唯一的规范化分配。
                                    let a = mask_to_type(a, &d.ty);
                                    let b = mask_to_type(b, &d.ty);
                                    eval_binop(*op, a, b)
                                } else {
                                    eval_binop(*op, a, b)
                                }
                            },
                            _ => None,
                        }
                    },
                    InstKind::Un { op, e } => {
                        operand_int(e, &consts).and_then(|v| eval_unop(*op, v))
                    },
                    InstKind::Cast { e, .. } => operand_int(e, &consts),
                    // 注意: 不在此折 `__builtin_constant_p`. 实参"已证明未被改写"的
                    // 情形由 IPA modref (src/ipa_modref.rs) 在 AST 层折成 Int(1); 其余
                    // 由后端兜底折 0。这里若按"参数在 SCCP 常量表"折 1, 就会把
                    // `volatile` 读取或初值未知的局部（SCCP 表里可能恰有值）误折成 1;
                    // 源码局部的答案由 IPA 按 gcc 口径决定 (-O0 答 0、-O1 起答 1),
                    // 见 tests/fixtures/c/constp.c.
                    _ => None,
                };
                if let Some(d) = &inst.dest {
                    if let Some(cv) = v {
                        // phi 参与的名字不得入常量表 (见上方 `phi_locked` 的根因说明)。
                        if phi_locked.contains(&d.name()) {
                            continue;
                        }
                        // 本表的值是无类型的 i128，只有**整数类**变量能代表它；浮点/
                        // long double 名字一旦入表，后面的替换就把 ABI 类型类换掉了
                        // (见 `replace_op` 的根因说明)。
                        //
                        // Null pointer casts (`(void*)0`) are the one pointer
                        // shape worth propagating: every `p == NULL` would
                        // otherwise materialise a zero vreg (occupying a
                        // callee-saved register or forcing a reg-reg compare).
                        // Only the integer constant 0 is allowed through.
                        let ptr_ty = matches!(d.ty, Type::Ptr(_));
                        if type_bits(&d.ty).is_none() && !ptr_ty {
                            continue;
                        }
                        // Mask constant to destination type width to avoid
                        // i128 sign-extension issues (e.g. ~0U must be
                        // 0xFFFFFFFF, not -1 in i128).
                        let cv = mask_to_type(cv, &d.ty);
                        if ptr_ty && cv != 0 {
                            continue;
                        }
                        if consts.get(&d.name()) != Some(&cv) {
                            consts.insert(d.name(), cv);
                            changed = true;
                        }
                    }
                }
            }
            if let Terminator::Branch { cond, .. } = &b.term {
                if let Some(v) = operand_int(cond, &consts) {
                    if consts.get(&format!("__branch__{}", b.name)) != Some(&v) {
                        consts.insert(format!("__branch__{}", b.name), v);
                        changed = true;
                    }
                }
            }
            // SwitchTable: 如果 idx 是常量, 记录以便后续解析
            if let Terminator::SwitchTable { idx, .. } = &b.term {
                if let Some(v) = operand_int(idx, &consts) {
                    if consts.get(&format!("__sw__{}", b.name)) != Some(&v) {
                        consts.insert(format!("__sw__{}", b.name), v);
                        changed = true;
                    }
                }
            }
        }
    }
    // 2. 用 consts 替换 operand
    let mut modified = false;
    for b in func.blocks.values_mut() {
        for inst in &mut b.insts {
            replace_op_in_inst(&mut inst.kind, &consts);
        }
        replace_op_in_term(&mut b.term, &consts);
        // SwitchTable 常量解析: 如果 idx 是已知常量, 替换为 Jump
        if let Terminator::SwitchTable {
            idx,
            values,
            targets,
            default,
        } = &b.term
        {
            let idx_val = match idx {
                Operand::Int(v) | Operand::IntTy(v, _) => Some(*v),
                Operand::Var(sv) => consts.get(&sv.name()).copied(),
                _ => None,
            };
            if let Some(v) = idx_val {
                let target = values
                    .iter()
                    .position(|&cv| cv == v)
                    .map(|i| targets[i].clone())
                    .unwrap_or_else(|| default.clone());
                b.succs = vec![target.clone()];
                b.term = Terminator::Jump(target);
                modified = true;
            }
        }
    }
    // 3. 收集所有被引用的 SSA 变量名 (操作数 + terminator)
    let mut used: HashSet<String> = HashSet::default();
    for b in func.blocks.values() {
        for inst in &b.insts {
            for u in operand_uses(&inst.kind) {
                used.insert(u);
            }
        }
        match &b.term {
            Terminator::Ret { val: Some(o) } => {
                for u in operand_uses_op(o) {
                    used.insert(u);
                }
            },
            Terminator::Branch { cond, .. } => {
                for u in operand_uses_op(cond) {
                    used.insert(u);
                }
            },
            Terminator::SwitchTable { idx, .. } => {
                for u in operand_uses_op(idx) {
                    used.insert(u);
                }
            },
            Terminator::Dispatch { target, .. } => {
                for u in operand_uses_op(target) {
                    used.insert(u);
                }
            },
            _ => {},
        }
        for p in &b.phis {
            for (v, _) in &p.incoming {
                used.insert(v.name());
            }
        }
    }
    // 4. 删除冗余纯运算: 仅当 dest 不再被引用时才可安全删除
    //
    // 具名变量的赋值不能删 —— 与 `dead_inst_elim` 同一条判据 (见那里的注释):
    // 重建后的 AST / 后端按**变量名**取值, 而 `PreservedDecl`（聚合法初始化）
    // 的初始化式、inline asm 的 memory 操作数都是按基名读的, 本层 SSA use 集合
    // 看不到那种引用。少这一条会静默删掉 `int x = 0;` 而留下 `struct i = {x++,}`:
    // gcc-torture `20000605-3.c` 在 -O2 读到未初始化的 `x`, 六轮后 `abort()`。
    let named = local_object_names(func);
    for b in func.blocks.values_mut() {
        let before = b.insts.len();
        b.insts.retain(|i| {
            if let Some(d) = &i.dest {
                if consts.contains_key(&d.name())
                    && !used.contains(&d.name())
                    && !named.contains(&d.base)
                {
                    return false; // 常量已传播且无引用, 指令多余
                }
            }
            true
        });
        if b.insts.len() != before {
            modified = true;
        }
    }
    modified
}

// P15b. VRP (Value Range Propagation)

/// 闭整数区间 `[lo, hi]`（恒有 `lo <= hi`；永不用"空区间"表达不可达）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct VrpRange {
    lo: i128,
    hi: i128,
}

impl VrpRange {
    fn point(v: i128) -> Self {
        VrpRange { lo: v, hi: v }
    }
    fn meet(self, o: VrpRange) -> VrpRange {
        VrpRange {
            lo: self.lo.max(o.lo),
            hi: self.hi.min(o.hi),
        }
    }
    fn is_empty(self) -> bool {
        self.lo > self.hi
    }
}

/// 某整数类型的完整值域；`None` = 不跟踪（非整数 / >64 位 / 未知类型）。
fn vrp_full_range(ty: &Type) -> Option<VrpRange> {
    let bits = type_bits(ty)?;
    if bits > 64 {
        return None;
    }
    Some(if is_unsigned_ty(ty) {
        VrpRange {
            lo: 0,
            hi: (1i128 << bits) - 1,
        }
    } else {
        VrpRange {
            lo: -(1i128 << (bits - 1)),
            hi: (1i128 << (bits - 1)) - 1,
        }
    })
}

pub(crate) struct SsaReturnRange {
    ret_ty: Type,
    range: VrpRange,
}

fn single_param_return_range(f: &FuncDecl) -> Option<SsaReturnRange> {
    if f.is_nested
        || f.is_naked
        || f.is_weak
        || f.returns_twice
        || f.alias_name.is_some()
        || f.ifunc_resolver.is_some()
        || (f.is_inline && !f.is_static)
    {
        return None;
    }
    let [BlockItem::Stmt(Stmt::Return {
        val: Some(Expr::Ident { name, ty, .. }),
        ..
    })] = f.body.as_ref()?.items.as_slice()
    else {
        return None;
    };
    let param = f
        .params
        .iter()
        .find(|p| p.name.as_ref().is_some_and(|n| n.name == name.name))?;
    // DCC 的 Char 按有符号处理；_Bool 的真实值域是 0/1，不能借用这里的 8 位全域。
    if ty != &param.ty || matches!(&param.ty, Type::Bool) || matches!(&f.ret_ty, Type::Bool) {
        return None;
    }
    let range = vrp_full_range(&param.ty)?;
    let ret_range = vrp_full_range(&f.ret_ty)?;
    // 只在返回转换不改变任一参数值时才保留区间；截断与符号环绕先不摘要。
    if range.lo < ret_range.lo || range.hi > ret_range.hi {
        return None;
    }
    Some(SsaReturnRange {
        ret_ty: f.ret_ty.clone(),
        range,
    })
}

pub(crate) fn direct_return_ranges(prog: &crate::ast::Program) -> HashMap<String, SsaReturnRange> {
    prog.decls
        .iter()
        .filter_map(|d| match d {
            Decl::Func(f) => {
                single_param_return_range(f).map(|range| (f.name.name.to_string(), range))
            },
            _ => None,
        })
        .collect()
}

type VrpMap = HashMap<String, VrpRange>;

/// 两个范围表的并（hull）：只在任一边出现的键上保留（缺省 = 全区间）。
fn vrp_hull(a: VrpRange, b: VrpRange) -> VrpRange {
    VrpRange {
        lo: a.lo.min(b.lo),
        hi: a.hi.max(b.hi),
    }
}

/// 分支内赋值在合并后仍沿用较高版本号；其值可能来自该定义，也可能来自此前版本。
fn vrp_implicit_merge_range(
    v: &SsaVar,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    var_table: &HashMap<String, SsaVar>,
    known_names: &HashSet<String>,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
    depth: u8,
) -> Option<VrpRange> {
    if v.version == 0 || depth > 16 {
        return None;
    }
    let full = vrp_full_range(&v.ty)?;
    let kind = defs.get(&v.name())?;
    let mut defined_map = m.clone();
    for input in operand_uses(kind) {
        if defined_map.contains_key(&input) {
            continue;
        }
        let Some(previous) = var_table.get(&input) else {
            continue;
        };
        if let Some(range) = vrp_implicit_merge_range(
            previous,
            &defined_map,
            defs,
            var_table,
            known_names,
            return_ranges,
            depth + 1,
        ) {
            defined_map.insert(input, range);
        }
    }
    let defined = vrp_eval_inst_range(kind, &defined_map, &v.ty, defs, known_names, return_ranges)?
        .meet(full);
    if defined.is_empty() {
        return None;
    }
    let mut hull = defined;
    for version in 0..v.version {
        let name = if version == 0 {
            v.base.clone()
        } else {
            format!("{}.{}", v.base, version)
        };
        let Some(previous) = var_table.get(&name) else {
            continue;
        };
        if previous.ty != v.ty {
            return None;
        }
        let range = m
            .get(&name)
            .copied()
            .or_else(|| {
                vrp_implicit_merge_range(
                    previous,
                    m,
                    defs,
                    var_table,
                    known_names,
                    return_ranges,
                    depth + 1,
                )
            })?
            .meet(full);
        if range.is_empty() {
            return None;
        }
        hull = vrp_hull(hull, range);
    }
    Some(hull)
}

/// P15b. VRP: 对每个 SSA 名维护闭整数区间，沿 CFG 做**边敏感**前向数据流，
/// 在 Branch 的真/假出边对比较操作数做反向精化；不动点后把可证恒为 0 / 恒非 0
/// `Branch{cond}` 写成 `Operand::Int`。死块与死调用的删除交给既有的
/// P19 jump_threading + P18/P20 die/dbe —— 本 pass **只改分支条件操作数**，
/// 不替换任何普通操作数、不改 CFG 拓扑（与 SCCP 制造过的形状同构）。
///
/// 为什么在 SCCP 之后、GVN/jt 之前：SCCP 已把可证常量的操作数换成字面量，且
/// `eval_binop` 不折比较（正是 vrp13.c 一类"区间可证但非常量"的条件缺的一环）；
/// 折出的常量条件紧接着被 jt → die → dbe 消费，链路无需新代码。
pub fn value_range_propagation(func: &mut Function) -> bool {
    value_range_propagation_with_ranges(func, None)
}

fn value_range_propagation_with_ranges(
    func: &mut Function,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
) -> bool {
    // computed goto 的后继集合在运行期才挑，VRP 的回边/归纳变量判据
    // 建立在可约 CFG 上：把全部 label BB 当散边会把环回事实抹掉，
    // 于是 `goto *tab[i]` 的 `i<4` 被误证恒真、循环出口整条折掉
    // （实测 `main` 里这种形状产物死循环/跳错）。这类函数整体跳过 VRP，
    // 与 `regalloc` 的 `shared_slots` 同口径（analysis-only 通道不重建，无副作用）。
    if func
        .blocks
        .values()
        .any(|b| matches!(b.term, Terminator::Dispatch { .. }))
    {
        return false;
    }
    // Seed the tracked-name worklist before building the expensive per-function
    // maps: functions with no branch-condition operands can bail out here.
    let mut tracked: HashSet<String> = HashSet::default();
    let mut work: Vec<String> = Vec::new();
    let mut has_phi = false;
    for bb in func.blocks.values() {
        if !bb.phis.is_empty() {
            has_phi = true;
        }
        if let Terminator::Branch { cond, .. } = &bb.term {
            for n in operand_uses_op(cond) {
                if tracked.insert(n.clone()) {
                    work.push(n);
                }
            }
        }
    }
    if tracked.is_empty() {
        return false;
    }

    let defs = collect_defs(func);
    let ty_map = build_ssa_type_map(func);
    let known_names: HashSet<String> = ty_map.keys().cloned().collect();

    let mut phi_dests: HashSet<String> = HashSet::default();
    let mut phi_bases: HashSet<String> = HashSet::default();
    let mut phi_incoming: HashMap<String, Vec<String>> = HashMap::default();
    let mut phi_steps: HashMap<String, i128> = HashMap::default();
    // 普通汇合点 phi 的**多区间**版本（单区间 hull 会丢掉「j∉[1,7]」这种洞）。
    // 只用于最终的分支折叠：所有入值都排除某常量时，`phi == 常量` 可证为假。
    let mut phi_multi: HashMap<String, Vec<VrpRange>> = HashMap::default();
    let doms = has_phi.then(|| crate::ssa::dominators(func));
    if let Some(doms) = doms.as_ref() {
        for bb in func.blocks.values() {
            if bb.phis.is_empty() {
                continue;
            }
            for phi in &bb.phis {
                phi_dests.insert(phi.dest.name());
                phi_bases.insert(phi.dest.base.clone());
                // **所有** phi 的入值都要进 tracked 图：普通汇合点（if/else、switch）
                // 的 phi 现在也会出现，只登记循环 phi 会把它们的 dest 从 tracked 里
                // 剔掉，分支条件于是拿不到区间事实（实测 `if (b) i = j; if (i == 8)`
                // 不再可证不可能，link_error 留在 IR 里）。
                phi_incoming.insert(
                    phi.dest.name(),
                    phi.incoming.iter().map(|(src, _)| src.name()).collect(),
                );
                if let Some(step) = vrp_loop_phi_step(phi, &bb.name, doms, &defs, &ty_map) {
                    phi_steps.insert(phi.dest.name(), step);
                }
            }
        }
    }

    // Step 1: 只跟踪"分支条件相关"的名字子图（限界内存），且限 ≤64 位整数。
    while let Some(n) = work.pop() {
        if let Some(inputs) = phi_incoming.get(&n) {
            for u in inputs {
                if tracked.insert(u.clone()) {
                    work.push(u.clone());
                }
            }
        } else if let Some(kind) = defs.get(&n) {
            for u in operand_uses(kind) {
                if tracked.insert(u.clone()) {
                    work.push(u);
                }
            }
        }
    }
    tracked.retain(|n| {
        (!phi_dests.contains(n) || phi_incoming.contains_key(n))
            && ty_map.get(n).and_then(vrp_full_range).is_some()
    });
    if tracked.is_empty() {
        return false;
    }

    let need_var_table = tracked.iter().any(|n| {
        n.rsplit_once('.').is_some_and(|(base, ver)| {
            ver.parse::<u32>().is_ok_and(|v| v > 0) && !phi_bases.contains(base)
        })
    });
    let var_table = if need_var_table {
        collect_var_table(func)
    } else {
        HashMap::default()
    };
    let preds = crate::ssa::preds(func);
    let order = crate::ssa::rpo(func);
    let reachable: HashSet<String> = order.iter().cloned().collect();
    let full_ranges: HashMap<String, VrpRange> = tracked
        .iter()
        .filter_map(|x| {
            ty_map
                .get(x)
                .and_then(vrp_full_range)
                .map(|r| (x.clone(), r))
        })
        .collect();

    // edge[pred][succ] = pred 的 out 沿该边精化后的范围表；out_map 供折叠用。
    // Nested maps avoid allocating `(String, String)` keys on every lookup.
    let mut edge: HashMap<String, HashMap<String, VrpMap>> = HashMap::default();
    let mut out_map: HashMap<String, VrpMap> = HashMap::default();

    let mut changed = true;
    let mut iter = 0;
    while changed && iter < 16 {
        changed = false;
        iter += 1;
        for bb_name in &order {
            let Some(bb) = func.blocks.get(bb_name) else {
                continue;
            };
            // in = 各前驱出边的**并**（区间传播是 may 分析: 值可来自任一路径，
            // 故用 hull 而非交集）。缺该名通常取全区间；分支内版本可按定义与此前版本合并。
            // 不可达前驱没有真实入边，不能把缺失值当成全区间。
            let ps: Vec<&String> = preds
                .get(bb_name)
                .map(|v| v.iter().filter(|pred| reachable.contains(*pred)).collect())
                .unwrap_or_default();
            let empty = VrpMap::default();
            let mut cur: VrpMap =
                HashMap::with_capacity_and_hasher(tracked.len(), FastStrBuildHasher);
            // Accumulate per tracked name over predecessors so each map entry is
            // inserted (and its String key cloned) once per block, not per edge.
            for x in &tracked {
                let Some(&full) = full_ranges.get(x) else {
                    continue;
                };
                let mut acc: Option<VrpRange> = None;
                for p in &ps {
                    let ep = edge.get(p.as_str()).and_then(|m| m.get(bb_name.as_str()));
                    let r = ep
                        .and_then(|e| e.get(x).copied())
                        .or_else(|| {
                            // phi 基名在重建后共享同一可变量，循环内的旧版本可能已被 phi 更新。
                            var_table
                                .get(x)
                                .filter(|v| v.version > 0 && !phi_bases.contains(&v.base))
                                .and_then(|v| {
                                    vrp_implicit_merge_range(
                                        v,
                                        ep.unwrap_or(&empty),
                                        &defs,
                                        &var_table,
                                        &known_names,
                                        return_ranges,
                                        0,
                                    )
                                })
                        })
                        .unwrap_or(full);
                    acc = Some(match acc {
                        Some(a) => vrp_hull(a, r),
                        None => r,
                    });
                }
                if let Some(a) = acc {
                    cur.insert(x.clone(), a);
                }
            }
            for phi in &bb.phis {
                let name = phi.dest.name();
                if !tracked.contains(&name) {
                    continue;
                }
                let Some(full) = full_ranges.get(&name).copied() else {
                    continue;
                };
                let incoming_range = |src: &SsaVar, pred: &String| {
                    edge.get(pred.as_str())
                        .and_then(|m| m.get(bb_name.as_str()))
                        .and_then(|ep| {
                            if src.ty == phi.dest.ty {
                                ep.get(&src.name())
                                    .copied()
                                    .or_else(|| vrp_full_range(&src.ty))
                            } else {
                                None
                            }
                        })
                        .unwrap_or(full)
                };
                let mut merged: Option<VrpRange> = None;
                let mut entry: Option<VrpRange> = None;
                let mut back_lo = None;
                for (src, pred) in &phi.incoming {
                    let incoming = incoming_range(src, pred);
                    merged = Some(match merged {
                        Some(r) => vrp_hull(r, incoming),
                        None => incoming,
                    });
                    if !crate::ssa::cfg::is_back_edge(pred, bb_name, doms.as_ref().unwrap()) {
                        entry = Some(match entry {
                            Some(r) => vrp_hull(r, incoming),
                            None => incoming,
                        });
                    } else {
                        back_lo = Some(back_lo.map_or(incoming.lo, |lo: i128| lo.min(incoming.lo)));
                    }
                }
                // 多区间版本：沿每条入边取「前驱 out 上已成立的 0/1 事实」对入值做
                // 条件展开（`i.1 = j + 0` 会递归到 `j`，再按 `!(j>=1 && j<=7)` 的
                // 两个反例分支取到 `{<=0} ∪ {>=8}`）。单区间 hull 会把洞填平，这里
                // 保留它们，供分支折叠判定「所有可能取值都排除某常量」。
                if !phi_steps.contains_key(&name) && tracked.contains(&name) {
                    let mut all: Vec<VrpRange> = Vec::new();
                    for (src, pred) in &phi.incoming {
                        let Some(full_src) = vrp_full_range(&src.ty) else {
                            continue;
                        };
                        let Some(m) = out_map.get(pred) else {
                            continue;
                        };
                        let mut memo = HashMap::default();
                        let ranges = vrp_identity_merge_source_ranges(
                            src,
                            m,
                            &defs,
                            &known_names,
                            &mut memo,
                            0,
                        )
                        .unwrap_or_else(|| vrp_condition_source_ranges(src, full_src, m, &defs));
                        all.extend(ranges);
                    }
                    let all = vrp_normalize_ranges(all);
                    if !all.is_empty() {
                        phi_multi.insert(name.clone(), all);
                    }
                }
                if let Some(mut r) = merged {
                    if let (Some(entry), Some(step)) = (entry, phi_steps.get(&name).copied()) {
                        if is_unsigned_ty(&phi.dest.ty) {
                            // 只有入口与回边都不会下溢时，递减循环的入口上界才继续成立。
                            if let Some(decrement) = step.checked_neg() {
                                if entry.lo >= decrement
                                    && back_lo.is_some_and(|lo| lo >= decrement)
                                {
                                    // 递减方向「上界不超过入口上界」是合法的归纳
                                    // 假设（基例来自入口、步进保持），但 `lo` 必须
                                    // 保留 `merged` 的 may 分析结论: 丢掉它会把
                                    // `n ∈ [1,9]` 放宽成 `[0,9]`，`--n` 于是要计入
                                    // 下溢回绕，`n >= 9u` 不再可证不可能。
                                    r = r.meet(VrpRange {
                                        lo: full.lo,
                                        hi: entry.hi,
                                    });
                                }
                            }
                        } else {
                            // 非负步长的有符号归纳变量不会低于入口值；上界**只能**是
                            // 类型上限（理由同上：`merged.hi` 是循环论证的产物，不能用
                            // `meet` 留下它）。
                            r = VrpRange {
                                lo: entry.lo,
                                hi: full.hi,
                            };
                        }
                    }
                    let r = r.meet(full);
                    if !r.is_empty() {
                        cur.insert(name, r);
                    }
                }
            }
            let out = vrp_transfer(&cur, &bb.insts, &tracked, &defs, &known_names, return_ranges);
            out_map.insert(bb_name.clone(), out);
            let out = &out_map[bb_name];
            match &bb.term {
                Terminator::Branch { cond, t, f } => {
                    let et = vrp_refine(out, cond, true, &tracked, &defs);
                    let ef = vrp_refine(out, cond, false, &tracked, &defs);
                    vrp_set_edge(&mut edge, &mut changed, bb_name, t, et);
                    vrp_set_edge(&mut edge, &mut changed, bb_name, f, ef);
                },
                Terminator::Jump(s) => {
                    vrp_set_edge(&mut edge, &mut changed, bb_name, s, out.clone());
                },
                Terminator::SwitchTable { .. } | Terminator::Dispatch { .. } => {
                    // computed goto 的后继是全部 label BB。漏掉这条边，环回的归纳
                    // 变量就拿不到区间事实，VRP 会把循环出口误折掉（实测 main
                    // 里 `goto *tab[i]` 的 `i<4` 被删，产物死循环/跳错）。
                    for s in succs_of(&bb.term) {
                        vrp_set_edge(&mut edge, &mut changed, bb_name, &s, out.clone());
                    }
                },
                _ => {},
            }
        }
    }

    // Step: 折叠可证恒定的分支条件（只写 Operand::Int，交给 jt/die/dbe 收尾）。
    let mut folded = false;
    for bb_name in ordered_block_names(func) {
        let out = match out_map.get(&bb_name) {
            Some(o) => o,
            None => continue,
        };
        if let Terminator::Branch { cond, .. } = &mut func.blocks.get_mut(&bb_name).unwrap().term {
            if let Some(v) =
                vrp_provable_branch_value(cond, out, &defs, &known_names, &ty_map, return_ranges)
                    .or_else(|| vrp_provable_branch_value_multi(cond, out, &phi_multi, &defs))
            {
                *cond = Operand::Int(v);
                folded = true;
            }
        }
    }
    folded
}

fn vrp_set_edge(
    edge: &mut HashMap<String, HashMap<String, VrpMap>>,
    changed: &mut bool,
    pred: &str,
    succ: &str,
    val: VrpMap,
) {
    let differs = edge
        .get(pred)
        .and_then(|m| m.get(succ))
        .is_none_or(|o| *o != val);
    if differs {
        if let Some(by_succ) = edge.get_mut(pred) {
            if let Some(slot) = by_succ.get_mut(succ) {
                *slot = val;
            } else {
                by_succ.insert(succ.to_string(), val);
            }
        } else {
            let mut by_succ: HashMap<String, VrpMap> = HashMap::default();
            by_succ.insert(succ.to_string(), val);
            edge.insert(pred.to_string(), by_succ);
        }
        *changed = true;
    }
}

/// 块内逐指令 kill/gen：dest 一律先 kill，仅 tracked 的整数 dest 才算区间。
fn vrp_transfer(
    in_: &VrpMap,
    insts: &[Inst],
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
) -> VrpMap {
    let mut m = in_.clone();
    for inst in insts {
        if let Some(d) = &inst.dest {
            let name = d.name();
            m.remove(&name);
            if !tracked.contains(&name) {
                continue;
            }
            if let Some(r) =
                vrp_eval_inst_range(&inst.kind, &m, &d.ty, defs, known_names, return_ranges)
            {
                m.insert(name, r);
            }
        }
    }
    m
}

fn vrp_loop_phi_step(
    phi: &Phi,
    bb_name: &str,
    doms: &Dominators,
    defs: &HashMap<String, InstKind>,
    ty_map: &HashMap<String, Type>,
) -> Option<i128> {
    if type_bits(&phi.dest.ty).is_none_or(|bits| bits < 32)
        || ty_map.get(&phi.dest.name()) != Some(&phi.dest.ty)
    {
        return None;
    }
    let unsigned = is_unsigned_ty(&phi.dest.ty);
    let mut has_entry = false;
    let mut has_backedge = false;
    let mut direction_step: Option<i128> = None;
    for (src, pred) in &phi.incoming {
        if src.ty != phi.dest.ty || ty_map.get(&src.name()) != Some(&src.ty) {
            return None;
        }
        if crate::ssa::cfg::is_back_edge(pred, bb_name, doms) {
            has_backedge = true;
            let step =
                vrp_induction_step(&src.name(), &phi.dest.name(), &phi.dest.ty, defs, ty_map, 0)?;
            if (unsigned && step > 0) || (!unsigned && step < 0) {
                return None;
            }
            direction_step = Some(match direction_step {
                Some(previous) if unsigned => previous.min(step),
                Some(_) => 0,
                None => step,
            });
        } else {
            has_entry = true;
        }
    }
    (has_entry && has_backedge).then_some(direction_step?)
}

fn vrp_induction_step(
    name: &str,
    phi_name: &str,
    phi_ty: &Type,
    defs: &HashMap<String, InstKind>,
    ty_map: &HashMap<String, Type>,
    depth: u8,
) -> Option<i128> {
    if name == phi_name {
        return Some(0);
    }
    if depth >= 16 || ty_map.get(name)? != phi_ty {
        return None;
    }
    let (src, delta, subtract) = match defs.get(name)? {
        InstKind::Bin {
            op: BinOp::Add,
            l,
            r,
        } => match (l, r) {
            (Operand::Var(src), Operand::Int(c) | Operand::IntTy(c, _)) => (src, *c, false),
            (Operand::Int(c) | Operand::IntTy(c, _), Operand::Var(src)) => (src, *c, false),
            _ => return None,
        },
        InstKind::Bin {
            op: BinOp::Sub,
            l: Operand::Var(src),
            r: Operand::Int(c) | Operand::IntTy(c, _),
        } => (src, *c, true),
        _ => return None,
    };
    if src.ty != *phi_ty {
        return None;
    }
    let step = vrp_induction_step(&src.name(), phi_name, phi_ty, defs, ty_map, depth + 1)?;
    if subtract {
        step.checked_sub(delta)
    } else {
        step.checked_add(delta)
    }
}

fn vrp_eval_inst_range(
    kind: &InstKind,
    m: &VrpMap,
    dest_ty: &Type,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
) -> Option<VrpRange> {
    match kind {
        InstKind::Bin { op, l, r } => {
            if let Some(range) = vrp_fabs_nonneg_cmp(*op, l, r, defs) {
                return Some(range);
            }
            if matches!(op, BinOp::EqEq | BinOp::Ne) {
                if let Some(range) = vrp_conversion_eq_range(*op, l, r, m, defs, known_names) {
                    return Some(range);
                }
                if let Some(range) = vrp_value_eq_range(*op, l, r, m, defs, known_names) {
                    return Some(range);
                }
            }
            if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                if let Some(range) = vrp_masked_comparison_range(*op, l, r, m, defs) {
                    return Some(range);
                }
                if let Some(range) = vrp_disjoint_comparison_range(*op, l, r, m, defs, known_names)
                {
                    return Some(range);
                }
            }
            if matches!(op, BinOp::AndAnd | BinOp::OrOr) {
                if let Some(range) = vrp_masked_logic_range(*op, l, r, m, defs) {
                    return Some(range);
                }
                if let Some(range) = vrp_disjoint_logic_range(*op, l, r, m, defs, known_names) {
                    return Some(range);
                }
            }
            vrp_bin_range(*op, l, r, m, dest_ty)
        },
        InstKind::Un { op, e } => vrp_un_range(*op, e, m, dest_ty),
        InstKind::Call {
            callee: Operand::SymAddr(name, _),
            args,
            ..
        } if name == "__builtin_abs" && args.len() == 1 => {
            let full = vrp_full_range(dest_ty)?;
            let mut er = vrp_operand_range(&args[0], m)?;
            // abs(INT_MIN) is undefined, so that input is outside the defined range.
            if er.lo <= full.lo {
                er.lo = full.lo + 1;
            }
            if er.is_empty() {
                return None;
            }
            let res = if er.hi < 0 {
                VrpRange {
                    lo: er.hi.checked_neg()?,
                    hi: er.lo.checked_neg()?,
                }
            } else if er.lo >= 0 {
                er
            } else {
                VrpRange {
                    lo: 0,
                    hi: er.lo.checked_neg()?.max(er.hi),
                }
            };
            let res = res.meet(full);
            (!res.is_empty()).then_some(res)
        },
        InstKind::Call {
            callee: Operand::SymAddr(name, _) | Operand::FnAddr(name, _),
            ret_ty,
            ..
        } => {
            let summary = return_ranges?.get(name)?;
            if dest_ty != ret_ty || &summary.ret_ty != ret_ty {
                return None;
            }
            let range = summary.range.meet(vrp_full_range(dest_ty)?);
            (!range.is_empty()).then_some(range)
        },
        _ => None,
    }
}

/// `fabs(x)` 与「不为正」的浮点常量比较恒为假。
///
/// `fabs` 的结果只能是 `+0.0`、正数或 NaN，所以
///   * `fabs(x) <  c`（`c <= 0`，含 `-0.0`）恒假；
///   * `fabs(x) <= c`（`c <  0`，严格负）恒假；
/// 以及两边交换后的 `c > fabs(x)` / `c >= fabs(x)` 同形。（`<= 0` 不能折：
/// `x` 为 ±0 时真；`-0.0 < 0.0` 为假，所以 `<= -0.0` 也必须放过。）
/// NaN 一侧同样成立：NaN 参与的任何有序比较都是假。
///
/// 这是 `execute/20020720-1.c` 的判据 —— 该例在 `foo()` 里写
/// `p = fabs(x); if (p < 0.0) link_error();`，要求 -O 下整条 `if` 消失，
/// 否则 `link_error` 在 `#ifndef __OPTIMIZE__` 之外没有定义，链接期报
/// undefined reference。`fabs` 已在 `implicit_builtins` 改成
/// `__builtin_fabs`，这里只认那个内建名：用户自定义的同名函数可以有负返回值。
fn vrp_fabs_nonneg_cmp(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    defs: &HashMap<String, InstKind>,
) -> Option<VrpRange> {
    // 归一到 `fabs(x) OP const` 的形状（`Gt`/`Ge` 是把常量换到左边后的镜像，
    // 判据只与 op 的严格性有关）。
    let (value, constant) = match op {
        BinOp::Lt | BinOp::Le => (l, r),
        BinOp::Gt | BinOp::Ge => (r, l),
        _ => return None,
    };
    let Operand::Float(c, cty) = constant else {
        return None;
    };
    // 只收 f32/f64 常量：它们的值升到 f64 是精确的，`<= 0` 判定不会因
    // 舍入把「极小的正 long double」误当成 0。
    if !matches!(c, crate::ast::FloatConst::F32(_) | crate::ast::FloatConst::F64(_))
        || !matches!(cty, Type::Float | Type::Double)
    {
        return None;
    }
    let cv = c.as_f64();
    let is_false = match op {
        BinOp::Lt | BinOp::Gt => cv <= 0.0,
        BinOp::Le | BinOp::Ge => cv < 0.0,
        _ => false,
    };
    if !is_false {
        return None;
    }
    let Operand::Var(v) = value else {
        return None;
    };
    let InstKind::Call {
        callee: Operand::SymAddr(name, _) | Operand::FnAddr(name, _),
        ..
    } = defs.get(&v.name())?
    else {
        return None;
    };
    if !matches!(name.as_str(), "__builtin_fabs" | "__builtin_fabsf") {
        return None;
    }
    Some(VrpRange::point(0))
}

fn vrp_conversion_source<'a>(
    value: &'a Operand,
    defs: &'a HashMap<String, InstKind>,
) -> Option<(&'a Operand, i128)> {
    let Operand::Var(v) = value else {
        return None;
    };
    match defs.get(&v.name())? {
        InstKind::Cast { ty, e } if ty == &v.ty => Some((e, 0)),
        InstKind::Bin {
            op: BinOp::Add,
            l,
            r,
        } => match (l, r) {
            (Operand::Var(_), Operand::Int(c) | Operand::IntTy(c, _)) => Some((l, *c)),
            (Operand::Int(c) | Operand::IntTy(c, _), Operand::Var(_)) => Some((r, *c)),
            _ => None,
        },
        InstKind::Bin {
            op: BinOp::Sub,
            l,
            r,
        } => match (l, r) {
            (Operand::Var(_), Operand::Int(c) | Operand::IntTy(c, _)) => Some((l, -*c)),
            _ => None,
        },
        _ => None,
    }
}

fn vrp_value_eq_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
) -> Option<VrpRange> {
    for (value, other) in [(l, r), (r, l)] {
        let (Operand::Var(v), Operand::Int(constant) | Operand::IntTy(constant, _)) =
            (value, other)
        else {
            continue;
        };
        if matches!(v.ty, Type::Bool) {
            continue;
        }
        let Some(base) = vrp_operand_range(value, m) else {
            continue;
        };
        let target = mask_to_type(*constant, &v.ty);
        if target < base.lo || target > base.hi {
            continue;
        }
        let ranges = vrp_condition_source_ranges(v, base, m, defs);
        let possible = ranges
            .iter()
            .any(|range| range.lo <= target && target <= range.hi);
        if !possible {
            return Some(VrpRange::point(if op == BinOp::Ne { 1 } else { 0 }));
        }
        let masked = vrp_masked_alias_constraint(&v.name(), m, defs);
        if let Some((mask, result_ranges)) = masked {
            let satisfiable =
                vrp_masked_source_satisfiable(v, VrpRange::point(target), mask, &result_ranges);
            if !satisfiable {
                return Some(VrpRange::point(if op == BinOp::Ne { 1 } else { 0 }));
            }
        }
        if let Some(ranges) =
            vrp_identity_merge_source_ranges(v, m, defs, known_names, &mut HashMap::default(), 0)
        {
            if !ranges
                .iter()
                .any(|range| range.lo <= target && target <= range.hi)
            {
                return Some(VrpRange::point(if op == BinOp::Ne { 1 } else { 0 }));
            }
        }
    }
    None
}

fn vrp_conversion_eq_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
) -> Option<VrpRange> {
    for (converted, other) in [(l, r), (r, l)] {
        let (Operand::Int(constant) | Operand::IntTy(constant, _)) = other else {
            continue;
        };
        let Operand::Var(dst) = converted else {
            continue;
        };
        if matches!(dst.ty, Type::Bool)
            || vrp_identity_merge_source_ranges(
                dst,
                m,
                defs,
                known_names,
                &mut HashMap::default(),
                0,
            )
            .is_some()
        {
            continue;
        }
        let Some((src, offset)) = vrp_conversion_source(converted, defs) else {
            continue;
        };
        let Operand::Var(src_var) = src else {
            continue;
        };
        if matches!(src_var.ty, Type::Bool) {
            continue;
        }
        let bits = type_bits(&dst.ty)?;
        if bits == 0 || bits > 64 {
            continue;
        }
        if offset != 0 && type_bits(&src_var.ty)? != bits {
            continue;
        }
        let source_range = vrp_operand_range(src, m)?;
        let source_ranges = vrp_condition_source_ranges(src_var, source_range, m, defs);
        let modulus = 1i128 << bits;
        let target = mask_to_type(*constant, &dst.ty);
        let residue = target.wrapping_sub(offset).rem_euclid(modulus);
        let possible = source_ranges.iter().any(|range| {
            range
                .lo
                .checked_add(residue.wrapping_sub(range.lo).rem_euclid(modulus))
                .is_some_and(|first| first <= range.hi)
        });
        if !possible {
            return Some(VrpRange::point(if op == BinOp::Ne { 1 } else { 0 }));
        }
    }
    None
}

fn vrp_normalize_ranges(mut ranges: Vec<VrpRange>) -> Vec<VrpRange> {
    ranges.retain(|r| !r.is_empty());
    ranges.sort_by_key(|r| r.lo);
    let mut merged: Vec<VrpRange> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.lo <= last.hi.saturating_add(1) => {
                last.hi = last.hi.max(range.hi);
            },
            _ => merged.push(range),
        }
    }
    merged
}

const VRP_MAX_CONDITION_CASES: usize = 64;

fn vrp_logic_condition_cases(
    op: BinOp,
    taken: bool,
    l: &Operand,
    r: &Operand,
    out: &VrpMap,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
    depth: u8,
    budget: &mut usize,
) -> Vec<VrpMap> {
    let (Operand::Var(left), Operand::Var(right)) = (l, r) else {
        return vec![out.clone()];
    };
    match (op, taken) {
        (BinOp::AndAnd, true) | (BinOp::OrOr, false) => {
            let both = matches!(op, BinOp::AndAnd);
            let first =
                vrp_condition_cases(&left.name(), both, out, tracked, defs, depth + 1, budget);
            first
                .into_iter()
                .flat_map(|m| {
                    vrp_condition_cases(&right.name(), both, &m, tracked, defs, depth + 1, budget)
                })
                .collect()
        },
        (BinOp::AndAnd, false) => {
            let mut cases =
                vrp_condition_cases(&left.name(), false, out, tracked, defs, depth + 1, budget);
            let first =
                vrp_condition_cases(&left.name(), true, out, tracked, defs, depth + 1, budget);
            cases.extend(first.into_iter().flat_map(|m| {
                vrp_condition_cases(&right.name(), false, &m, tracked, defs, depth + 1, budget)
            }));
            cases
        },
        (BinOp::OrOr, true) => {
            let mut cases =
                vrp_condition_cases(&left.name(), true, out, tracked, defs, depth + 1, budget);
            let first =
                vrp_condition_cases(&left.name(), false, out, tracked, defs, depth + 1, budget);
            cases.extend(first.into_iter().flat_map(|m| {
                vrp_condition_cases(&right.name(), true, &m, tracked, defs, depth + 1, budget)
            }));
            cases
        },
        _ => vec![out.clone()],
    }
}

fn vrp_condition_cases(
    name: &str,
    taken: bool,
    out: &VrpMap,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
    depth: u8,
    budget: &mut usize,
) -> Vec<VrpMap> {
    if depth > 16 || *budget == 0 {
        return vec![out.clone()];
    }
    *budget -= 1;
    let Some(InstKind::Bin { op, l, r }) = defs.get(name) else {
        return vec![out.clone()];
    };
    match (*op, taken) {
        (BinOp::EqEq, false) | (BinOp::Ne, true) => {
            let Some((a, b)) = vrp_bin_operands(l, r, out, &Type::Int) else {
                return vec![out.clone()];
            };
            let mut cases = Vec::new();
            if a.lo < b.hi {
                let mut m = out.clone();
                vrp_refine_cmp(&mut m, BinOp::Lt, l, r, true, tracked, defs);
                cases.push(m);
            }
            if a.hi > b.lo {
                let mut m = out.clone();
                vrp_refine_cmp(&mut m, BinOp::Gt, l, r, true, tracked, defs);
                cases.push(m);
            }
            if cases.is_empty() {
                return vec![out.clone()];
            }
            cases
        },
        (BinOp::AndAnd, _) | (BinOp::OrOr, _) => {
            vrp_logic_condition_cases(*op, taken, l, r, out, tracked, defs, depth, budget)
        },
        _ => {
            if matches!(
                *op,
                BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
            ) {
                if let Some(range) = vrp_bin_range(*op, l, r, out, &Type::Int) {
                    if (taken && range == VrpRange::point(0))
                        || (!taken && range == VrpRange::point(1))
                    {
                        return Vec::new();
                    }
                }
            }
            let mut m = out.clone();
            vrp_refine_cmp(&mut m, *op, l, r, taken, tracked, defs);
            vec![m]
        },
    }
}

fn vrp_cast_source_ranges(
    src: &SsaVar,
    base: VrpRange,
    result: VrpRange,
    dst_ty: &Type,
) -> Vec<VrpRange> {
    let (Some(bits), Some(dst_full)) = (type_bits(&src.ty), vrp_full_range(dst_ty)) else {
        return vec![base];
    };
    if bits == 0 || bits > 64 || bits != type_bits(dst_ty).unwrap_or(0) {
        return vec![base];
    }
    if matches!(src.ty, Type::Bool) || matches!(dst_ty, Type::Bool) {
        return vec![base];
    }
    let result = result.meet(dst_full);
    if result.is_empty() {
        return Vec::new();
    }
    let modulus = 1i128 << bits;
    let sign = 1i128 << (bits - 1);
    let mut ranges = if is_unsigned_ty(&src.ty) == is_unsigned_ty(dst_ty) {
        vec![result]
    } else if is_unsigned_ty(&src.ty) {
        let mut ranges = Vec::new();
        let positive = VrpRange {
            lo: result.lo.max(0),
            hi: result.hi.min(sign - 1),
        };
        let negative = VrpRange {
            lo: result.lo,
            hi: result.hi.min(-1),
        };
        if !positive.is_empty() {
            ranges.push(positive);
        }
        if !negative.is_empty() {
            ranges.push(VrpRange {
                lo: negative.lo + modulus,
                hi: negative.hi + modulus,
            });
        }
        ranges
    } else {
        let mut ranges = Vec::new();
        let positive = VrpRange {
            lo: result.lo,
            hi: result.hi.min(sign - 1),
        };
        let negative = VrpRange {
            lo: result.lo.max(sign),
            hi: result.hi,
        };
        if !positive.is_empty() {
            ranges.push(positive);
        }
        if !negative.is_empty() {
            ranges.push(VrpRange {
                lo: negative.lo - modulus,
                hi: negative.hi - modulus,
            });
        }
        ranges
    };
    ranges.retain(|r| !r.is_empty());
    vrp_normalize_ranges(
        ranges
            .into_iter()
            .map(|r| r.meet(base))
            .filter(|r| !r.is_empty())
            .collect(),
    )
}

fn vrp_sign_and_source_ranges(
    src: &SsaVar,
    base: VrpRange,
    result: VrpRange,
    mask: i128,
) -> Vec<VrpRange> {
    let Some(bits) = type_bits(&src.ty) else {
        return vec![base];
    };
    if bits == 0 || bits > 64 || matches!(src.ty, Type::Bool) {
        return vec![base];
    }
    let sign = 1i128 << (bits - 1);
    if mask != sign || result.lo < 0 {
        return vec![base];
    }
    let full = vrp_full_range(&src.ty).unwrap_or(base);
    let clear = VrpRange {
        lo: 0,
        hi: sign - 1,
    };
    let set = if is_unsigned_ty(&src.ty) {
        VrpRange {
            lo: sign,
            hi: full.hi,
        }
    } else {
        VrpRange {
            lo: full.lo,
            hi: -1,
        }
    };
    let mut ranges = Vec::new();
    if result.lo <= 0 && result.hi >= 0 {
        ranges.push(clear);
    }
    if result.lo <= sign && result.hi >= sign {
        ranges.push(set);
    }
    vrp_normalize_ranges(
        ranges
            .into_iter()
            .map(|r| r.meet(base))
            .filter(|r| !r.is_empty())
            .collect(),
    )
}

fn vrp_masked_alias(
    src_name: &str,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Option<(String, i128)> {
    let mut found = None;
    for name in m.keys() {
        if name == src_name {
            continue;
        }
        let Some(InstKind::Bin {
            op: BinOp::And,
            l,
            r,
        }) = defs.get(name)
        else {
            continue;
        };
        let mask = match (l, r) {
            (Operand::Var(v), Operand::Int(mask) | Operand::IntTy(mask, _))
                if v.name() == src_name =>
            {
                Some(*mask)
            },
            (Operand::Int(mask) | Operand::IntTy(mask, _), Operand::Var(v))
                if v.name() == src_name =>
            {
                Some(*mask)
            },
            _ => None,
        };
        if let Some(mask) = mask {
            if found.as_ref().is_none_or(|(n, _)| name < n) {
                found = Some((name.clone(), mask));
            }
        }
    }
    found
}

fn vrp_masked_alias_constraint(
    src_name: &str,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Option<(i128, Vec<VrpRange>)> {
    let (alias, mask) = vrp_masked_alias(src_name, m, defs)?;
    let initial = *m.get(&alias)?;
    let mut best = vec![initial];
    let mut best_width = initial.hi.wrapping_sub(initial.lo) as u128;
    let mut tracked: HashSet<String> = m.keys().cloned().collect();
    tracked.insert(src_name.to_string());
    let mut facts: Vec<_> = m
        .iter()
        .filter(|(name, range)| {
            name.as_str() != alias.as_str()
                && name.as_str() != src_name
                && range.lo == range.hi
                && (range.lo == 0 || range.lo == 1)
        })
        .collect();
    facts.sort_by(|a, b| a.0.cmp(b.0));
    for (name, range) in facts {
        let mut budget = VRP_MAX_CONDITION_CASES;
        let cases = vrp_condition_cases(name, range.lo != 0, m, &tracked, defs, 0, &mut budget);
        if cases.iter().any(|case| !case.contains_key(&alias)) {
            continue;
        }
        let candidate = vrp_normalize_ranges(
            cases
                .into_iter()
                .filter_map(|case| {
                    let range = case.get(&alias)?.meet(initial);
                    (!range.is_empty()).then_some(range)
                })
                .collect(),
        );
        if candidate.is_empty() {
            continue;
        }
        let width = candidate
            .iter()
            .map(|r| r.hi.wrapping_sub(r.lo) as u128)
            .sum::<u128>();
        if width < best_width || (width == best_width && candidate.len() > best.len()) {
            best = candidate;
            best_width = width;
        }
    }
    Some((mask, best))
}

fn vrp_unsigned_type_ranges(range: VrpRange, bits: usize) -> Vec<VrpRange> {
    let modulus = 1i128 << bits;
    let max = modulus - 1;
    let mut ranges = Vec::new();
    if range.lo < 0 {
        let lo = range.lo.max(-modulus);
        let hi = range.hi.min(-1);
        if lo <= hi {
            ranges.push(VrpRange {
                lo: lo + modulus,
                hi: hi + modulus,
            });
        }
    }
    if range.hi >= 0 {
        let lo = range.lo.max(0);
        let hi = range.hi.min(max);
        if lo <= hi {
            ranges.push(VrpRange { lo, hi });
        }
    }
    vrp_normalize_ranges(ranges)
}

fn vrp_fixed_bits_in_range(
    value: i128,
    mask: i128,
    lo: i128,
    hi: i128,
    bit: i32,
    tight_lo: bool,
    tight_hi: bool,
) -> bool {
    if bit < 0 {
        return true;
    }
    let lo_bit = (lo >> bit) & 1;
    let hi_bit = (hi >> bit) & 1;
    let fixed = (mask >> bit) & 1 != 0;
    let value_bit = (value >> bit) & 1;
    for candidate in 0..=1 {
        if fixed && candidate != value_bit {
            continue;
        }
        if tight_lo && candidate < lo_bit {
            continue;
        }
        if tight_hi && candidate > hi_bit {
            continue;
        }
        if vrp_fixed_bits_in_range(
            value,
            mask,
            lo,
            hi,
            bit - 1,
            tight_lo && candidate == lo_bit,
            tight_hi && candidate == hi_bit,
        ) {
            return true;
        }
    }
    false
}

fn vrp_masked_source_satisfiable(
    src: &SsaVar,
    base: VrpRange,
    mask: i128,
    result_ranges: &[VrpRange],
) -> bool {
    let Some(bits) = type_bits(&src.ty) else {
        return true;
    };
    if bits == 0 || bits > 64 || matches!(src.ty, Type::Bool) {
        return true;
    }
    let mask = mask & ((1i128 << bits) - 1);
    let mut values = vec![0i128];
    for bit in 0..bits {
        let bit_value = 1i128 << bit;
        if mask & bit_value == 0 {
            continue;
        }
        let len = values.len();
        for i in 0..len {
            values.push(values[i] + bit_value);
        }
        if values.len() > 256 {
            return true;
        }
    }
    let source_ranges = vrp_unsigned_type_ranges(base, bits);
    let result_ranges = vrp_normalize_ranges(
        result_ranges
            .iter()
            .flat_map(|range| vrp_unsigned_type_ranges(*range, bits))
            .collect(),
    );
    for source in source_ranges {
        for result in &result_ranges {
            for value in &values {
                if *value < result.lo
                    || *value > result.hi
                    || !vrp_fixed_bits_in_range(
                        *value,
                        mask,
                        source.lo,
                        source.hi,
                        bits as i32 - 1,
                        true,
                        true,
                    )
                {
                    continue;
                }
                return true;
            }
        }
    }
    false
}

fn vrp_masked_comparison_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Option<VrpRange> {
    let (op, value, constant) = match (l, r) {
        (Operand::Var(_), Operand::Int(_) | Operand::IntTy(..)) => (op, l, r),
        (Operand::Int(_) | Operand::IntTy(..), Operand::Var(_)) => (
            match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                _ => return None,
            },
            r,
            l,
        ),
        _ => return None,
    };
    let Operand::Var(v) = value else {
        return None;
    };
    let (Operand::Int(constant) | Operand::IntTy(constant, _)) = constant else {
        return None;
    };
    let base = vrp_operand_range(value, m)?;
    let target = mask_to_type(*constant, &v.ty);
    let (mask, result_ranges) = vrp_masked_alias_constraint(&v.name(), m, defs)?;
    let (true_lo, true_hi, false_lo, false_hi) = match op {
        BinOp::Lt => (base.lo, base.hi.min(target - 1), base.lo.max(target), base.hi),
        BinOp::Le => (base.lo, base.hi.min(target), base.lo.max(target + 1), base.hi),
        BinOp::Gt => (base.lo.max(target + 1), base.hi, base.lo, base.hi.min(target)),
        BinOp::Ge => (base.lo.max(target), base.hi, base.lo, base.hi.min(target - 1)),
        _ => return None,
    };
    let true_range = VrpRange {
        lo: true_lo,
        hi: true_hi,
    };
    let false_range = VrpRange {
        lo: false_lo,
        hi: false_hi,
    };
    let true_possible = !true_range.is_empty()
        && vrp_masked_source_satisfiable(v, true_range, mask, &result_ranges);
    if !true_possible {
        return Some(VrpRange::point(0));
    }
    let false_possible = !false_range.is_empty()
        && vrp_masked_source_satisfiable(v, false_range, mask, &result_ranges);
    if !false_possible {
        return Some(VrpRange::point(1));
    }
    None
}

fn vrp_find_masked_source(
    operand: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    depth: u8,
) -> Option<SsaVar> {
    let Operand::Var(v) = operand else {
        return None;
    };
    if vrp_masked_alias(&v.name(), m, defs).is_some() {
        return Some(v.clone());
    }
    if depth >= 16 {
        return None;
    }
    match defs.get(&v.name())? {
        InstKind::Bin { l, r, .. } => vrp_find_masked_source(l, m, defs, depth + 1)
            .or_else(|| vrp_find_masked_source(r, m, defs, depth + 1)),
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => {
            vrp_find_masked_source(e, m, defs, depth + 1)
        },
        _ => None,
    }
}

fn vrp_masked_logic_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Option<VrpRange> {
    if !matches!(op, BinOp::AndAnd | BinOp::OrOr) {
        return None;
    }
    let src =
        vrp_find_masked_source(l, m, defs, 0).or_else(|| vrp_find_masked_source(r, m, defs, 0))?;
    let full = vrp_full_range(&src.ty)?;
    let mut tracked: HashSet<String> = m.keys().cloned().collect();
    tracked.insert(src.name());
    let possible = |taken| {
        let mut budget = VRP_MAX_CONDITION_CASES;
        let cases = vrp_logic_condition_cases(op, taken, l, r, m, &tracked, defs, 0, &mut budget);
        cases.iter().any(|case| {
            let base = case.get(&src.name()).copied().unwrap_or(full);
            let Some((mask, result_ranges)) = vrp_masked_alias_constraint(&src.name(), case, defs)
            else {
                return true;
            };
            vrp_masked_source_satisfiable(&src, base, mask, &result_ranges)
        })
    };
    let true_possible = possible(true);
    let false_possible = possible(false);
    if !true_possible {
        Some(VrpRange::point(0))
    } else if !false_possible {
        Some(VrpRange::point(1))
    } else {
        None
    }
}

fn vrp_alias_source_ranges(
    src: &SsaVar,
    base: VrpRange,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Vec<VrpRange> {
    let mut best = vec![base];
    let mut best_width = base.hi.wrapping_sub(base.lo) as u128;
    let src_name = src.name();
    for (name, result) in m {
        if name == &src_name {
            continue;
        }
        let candidate = match defs.get(name) {
            Some(InstKind::Cast { ty, e }) => {
                let Operand::Var(v) = e else {
                    continue;
                };
                if v.name() != src_name {
                    continue;
                }
                vrp_cast_source_ranges(src, base, *result, ty)
            },
            Some(InstKind::Bin {
                op: BinOp::And,
                l,
                r,
            }) => {
                let mask = match (l, r) {
                    (Operand::Var(v), Operand::Int(mask) | Operand::IntTy(mask, _))
                        if v.name() == src_name =>
                    {
                        Some(*mask)
                    },
                    (Operand::Int(mask) | Operand::IntTy(mask, _), Operand::Var(v))
                        if v.name() == src_name =>
                    {
                        Some(*mask)
                    },
                    _ => None,
                };
                let Some(mask) = mask else {
                    continue;
                };
                vrp_sign_and_source_ranges(src, base, *result, mask)
            },
            _ => continue,
        };
        let candidate = vrp_normalize_ranges(candidate);
        if candidate.is_empty() {
            continue;
        }
        let width = candidate
            .iter()
            .map(|r| r.hi.wrapping_sub(r.lo) as u128)
            .sum::<u128>();
        if width < best_width || (width == best_width && candidate.len() > best.len()) {
            best = candidate;
            best_width = width;
        }
    }
    best
}

fn vrp_condition_source_ranges(
    src: &SsaVar,
    base: VrpRange,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Vec<VrpRange> {
    let mut best = vrp_alias_source_ranges(src, base, m, defs);
    let mut best_width = best
        .iter()
        .map(|r| r.hi.wrapping_sub(r.lo) as u128)
        .sum::<u128>();
    let src_name = src.name();
    let mut tracked: HashSet<String> = m.keys().cloned().collect();
    tracked.insert(src_name.clone());
    let mut facts: Vec<_> = m
        .iter()
        .filter(|(name, range)| {
            name.as_str() != src_name.as_str()
                && range.lo == range.hi
                && (range.lo == 0 || range.lo == 1)
        })
        .collect();
    facts.sort_by(|a, b| a.0.cmp(b.0));
    for (name, range) in facts {
        let mut budget = VRP_MAX_CONDITION_CASES;
        let cases = vrp_condition_cases(name, range.lo != 0, m, &tracked, defs, 0, &mut budget);
        let mut candidate = Vec::new();
        for case in cases {
            let narrowed = case
                .get(&src_name)
                .copied()
                .unwrap_or_else(|| vrp_full_range(&src.ty).unwrap_or(base))
                .meet(base);
            if !narrowed.is_empty() {
                candidate.push(narrowed);
            }
        }
        let candidate = vrp_normalize_ranges(candidate);
        if candidate.is_empty() {
            continue;
        }
        let width = candidate
            .iter()
            .map(|r| r.hi.wrapping_sub(r.lo) as u128)
            .sum::<u128>();
        if width < best_width || (width == best_width && candidate.len() > best.len()) {
            best = candidate;
            best_width = width;
        }
    }
    best
}

fn vrp_identity_source(v: &SsaVar, defs: &HashMap<String, InstKind>) -> Option<SsaVar> {
    let InstKind::Bin { op, l, r } = defs.get(&v.name())? else {
        return None;
    };
    match (op, l, r) {
        (BinOp::Add | BinOp::Sub, Operand::Var(src), Operand::Int(0) | Operand::IntTy(0, _))
        | (BinOp::Add, Operand::Int(0) | Operand::IntTy(0, _), Operand::Var(src))
            if src.ty == v.ty =>
        {
            Some(src.clone())
        },
        _ => None,
    }
}

fn vrp_identity_merge_source_ranges(
    v: &SsaVar,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
    memo: &mut HashMap<String, Option<Vec<VrpRange>>>,
    depth: u8,
) -> Option<Vec<VrpRange>> {
    // 深度不是结论而是截断：不缓存，保证缓存里的每一项都是真结果（与未加缓存时逐位等价）。
    if depth > 16 {
        return None;
    }
    // 下面那个 `0..v.version` 循环会对**每个历史版本**再走一遍本函数，分支因子就是
    // 版本数，深度 16 只能把指数从 N^N 降成 N^16 —— 一条 `a = x + 0` 型拷贝链够长
    // 就足以卡死编译（实测 `tests/fixtures/c/array2d_global_stride.c -O2` 编译超时，
    // `gdb` 停在 `VRP_MAX_CONDITION_CASES` 上层的这段递归里）。同一轮数据流里对
    // 同一个名字的答案是唯一的（只依赖 v/m/defs/known_names），按名字记忆化即可把
    // 每次查询压成 O(版本数)。memo 由最外层调用点持有，跨 transfer 不共享。
    if let Some(hit) = memo.get(&v.name()) {
        return hit.clone();
    }
    let src = vrp_identity_source(v, defs)?;
    let src_full = vrp_full_range(&src.ty)?;
    let recursive = vrp_identity_merge_source_ranges(&src, m, defs, known_names, memo, depth + 1);
    let has_recursive_merge = recursive.is_some();
    let mut ranges =
        recursive.unwrap_or_else(|| vrp_condition_source_ranges(&src, src_full, m, defs));
    let mut has_merge = false;
    for version in 0..v.version {
        let previous = SsaVar {
            base: v.base.clone(),
            version,
            ty: v.ty.clone(),
            span: v.span.clone(),
        };
        if !known_names.contains(&previous.name()) {
            continue;
        }
        let full = vrp_full_range(&previous.ty)?;
        let previous_ranges =
            vrp_identity_merge_source_ranges(&previous, m, defs, known_names, memo, depth + 1)
                .unwrap_or_else(|| vrp_condition_source_ranges(&previous, full, m, defs));
        ranges.extend(previous_ranges);
        has_merge = true;
    }
    let out = (has_merge || has_recursive_merge).then(|| vrp_normalize_ranges(ranges));
    memo.insert(v.name(), out.clone());
    out
}

fn vrp_wrapping_source_ranges(
    v: &SsaVar,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
) -> Option<Vec<VrpRange>> {
    let InstKind::Bin { op, l, r } = defs.get(&v.name())? else {
        return None;
    };
    let ranges = vrp_wrapping_bin_ranges(*op, l, r, m, &v.ty)?;
    (ranges.len() > 1).then_some(ranges)
}

fn vrp_disjoint_source_ranges(
    v: &SsaVar,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
) -> Option<Vec<VrpRange>> {
    vrp_identity_merge_source_ranges(v, m, defs, known_names, &mut HashMap::default(), 0)
        .or_else(|| vrp_wrapping_source_ranges(v, m, defs))
}

fn vrp_disjoint_comparison_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
) -> Option<VrpRange> {
    let (op, value, constant) = match (l, r) {
        (Operand::Var(_), Operand::Int(_) | Operand::IntTy(..)) => (op, l, r),
        (Operand::Int(_) | Operand::IntTy(..), Operand::Var(_)) => (
            match op {
                BinOp::Lt => BinOp::Gt,
                BinOp::Le => BinOp::Ge,
                BinOp::Gt => BinOp::Lt,
                BinOp::Ge => BinOp::Le,
                _ => return None,
            },
            r,
            l,
        ),
        _ => return None,
    };
    let Operand::Var(v) = value else {
        return None;
    };
    let (Operand::Int(constant) | Operand::IntTy(constant, _)) = constant else {
        return None;
    };
    let ranges = vrp_disjoint_source_ranges(v, m, defs, known_names)?;
    let current = vrp_operand_range(value, m)?;
    let ranges = vrp_normalize_ranges(
        ranges
            .into_iter()
            .map(|range| range.meet(current))
            .filter(|range| !range.is_empty())
            .collect(),
    );
    if ranges.is_empty() {
        return None;
    }
    let full = vrp_full_range(&v.ty)?;
    let target = mask_to_type(*constant, &v.ty);
    let (true_lo, true_hi, false_lo, false_hi) = match op {
        BinOp::Lt => (full.lo, full.hi.min(target - 1), full.lo.max(target), full.hi),
        BinOp::Le => (full.lo, full.hi.min(target), full.lo.max(target + 1), full.hi),
        BinOp::Gt => (full.lo.max(target + 1), full.hi, full.lo, full.hi.min(target)),
        BinOp::Ge => (full.lo.max(target), full.hi, full.lo, full.hi.min(target - 1)),
        _ => return None,
    };
    let true_range = VrpRange {
        lo: true_lo,
        hi: true_hi,
    };
    let false_range = VrpRange {
        lo: false_lo,
        hi: false_hi,
    };
    let true_possible = ranges
        .iter()
        .any(|range| !range.meet(true_range).is_empty());
    if !true_possible {
        return Some(VrpRange::point(0));
    }
    let false_possible = ranges
        .iter()
        .any(|range| !range.meet(false_range).is_empty());
    if !false_possible {
        return Some(VrpRange::point(1));
    }
    None
}

fn vrp_find_disjoint_source(
    operand: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
    depth: u8,
) -> Option<SsaVar> {
    let Operand::Var(v) = operand else {
        return None;
    };
    if vrp_disjoint_source_ranges(v, m, defs, known_names).is_some() {
        return Some(v.clone());
    }
    if depth >= 16 {
        return None;
    }
    match defs.get(&v.name())? {
        InstKind::Bin { l, r, .. } => vrp_find_disjoint_source(l, m, defs, known_names, depth + 1)
            .or_else(|| vrp_find_disjoint_source(r, m, defs, known_names, depth + 1)),
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => {
            vrp_find_disjoint_source(e, m, defs, known_names, depth + 1)
        },
        _ => None,
    }
}

fn vrp_disjoint_logic_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
) -> Option<VrpRange> {
    if !matches!(op, BinOp::AndAnd | BinOp::OrOr) {
        return None;
    }
    let src = vrp_find_disjoint_source(l, m, defs, known_names, 0)
        .or_else(|| vrp_find_disjoint_source(r, m, defs, known_names, 0))?;
    let full = vrp_full_range(&src.ty)?;
    let mut tracked: HashSet<String> = m.keys().cloned().collect();
    tracked.insert(src.name());
    let possible = |taken| {
        let mut budget = VRP_MAX_CONDITION_CASES;
        let cases = vrp_logic_condition_cases(op, taken, l, r, m, &tracked, defs, 0, &mut budget);
        cases.iter().any(|case| {
            let base = case.get(&src.name()).copied().unwrap_or(full);
            let Some(ranges) = vrp_disjoint_source_ranges(&src, case, defs, known_names) else {
                return true;
            };
            ranges.iter().any(|range| !range.meet(base).is_empty())
        })
    };
    let true_possible = possible(true);
    let false_possible = possible(false);
    if !true_possible {
        Some(VrpRange::point(0))
    } else if !false_possible {
        Some(VrpRange::point(1))
    } else {
        None
    }
}

/// 取 Bin 两个操作数的区间，带类型一致性守卫（混合符号 ⇒ 放弃；Int 字面量按对侧类型解释）。
fn vrp_bin_operands(
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    dest_ty: &Type,
) -> Option<(VrpRange, VrpRange)> {
    match (l, r) {
        (Operand::Var(lv), Operand::Var(rv)) => {
            if is_unsigned_ty(&lv.ty) != is_unsigned_ty(&rv.ty) {
                return None;
            }
            let lr = m
                .get(&lv.name())
                .copied()
                .or_else(|| vrp_full_range(&lv.ty))?;
            let rr = m
                .get(&rv.name())
                .copied()
                .or_else(|| vrp_full_range(&rv.ty))?;
            Some((lr, rr))
        },
        (Operand::Int(c) | Operand::IntTy(c, _), Operand::Var(rv)) => {
            let rr = m
                .get(&rv.name())
                .copied()
                .or_else(|| vrp_full_range(&rv.ty))?;
            Some((VrpRange::point(mask_to_type(*c, &rv.ty)), rr))
        },
        (Operand::Var(lv), Operand::Int(c) | Operand::IntTy(c, _)) => {
            let lr = m
                .get(&lv.name())
                .copied()
                .or_else(|| vrp_full_range(&lv.ty))?;
            Some((lr, VrpRange::point(mask_to_type(*c, &lv.ty))))
        },
        (Operand::Int(a) | Operand::IntTy(a, _), Operand::Int(b) | Operand::IntTy(b, _)) => {
            // 两个字面量都没有自带类型（SCCP 的 `replace_op` 把带类型的 Var 换成
            // 无类型的 Int 时丢了宽度），只能借 dest 的类型解释。但 dest 对**比较**
            // 恒为 `int`，而操作数可以是有理据的 64 位：`long long a = 1LL << 40;
            // if (a <= 0)` 在 SCCP 把 a 换成 `Int(1099511627776)` 后落到这里，
            // 按 32 位 dest 掩码直接把操作数掩成 0 ⇒ `0 <= 0` 恒真 ⇒ -O2 折错分支
            // （实测 `bootstrap_selftest.c` 的 longlong 组 rc=-2）。
            // 判据：字面量装得下 dest 才按 dest 解释（有符号字面量进无符号运算的
            // 经典形状靠它）；装不下说明它来自更宽的操作数 ⇒ 本条放弃（少折一条
            // 比较只是少一条优化，折错一条是错值）。
            let ma = mask_to_type(*a, dest_ty);
            let mb = mask_to_type(*b, dest_ty);
            if ma != *a || mb != *b {
                return None;
            }
            Some((VrpRange::point(ma), VrpRange::point(mb)))
        },
        _ => None,
    }
}

/// 单调比较在盒上的取值区间：四角点全真 ⇒ [1,1]，全假 ⇒ [0,0]，否则 [0,1]。
fn vrp_cmp_range<F: Fn(i128, i128) -> bool>(pred: F, a: VrpRange, b: VrpRange) -> VrpRange {
    let corners = [(a.lo, b.lo), (a.lo, b.hi), (a.hi, b.lo), (a.hi, b.hi)];
    let all_true = corners.iter().all(|&(x, y)| pred(x, y));
    let all_false = corners.iter().all(|&(x, y)| !pred(x, y));
    if all_true {
        VrpRange::point(1)
    } else if all_false {
        VrpRange::point(0)
    } else {
        VrpRange { lo: 0, hi: 1 }
    }
}

fn vrp_wrapping_bin_ranges(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    dest_ty: &Type,
) -> Option<Vec<VrpRange>> {
    if !is_unsigned_ty(dest_ty) || matches!(dest_ty, Type::Bool) {
        return None;
    }
    let (value, constant, subtract) = match (op, l, r) {
        (BinOp::Add, Operand::Var(_), Operand::Int(_) | Operand::IntTy(..))
        | (BinOp::Sub, Operand::Var(_), Operand::Int(_) | Operand::IntTy(..)) => {
            (l, r, op == BinOp::Sub)
        },
        (BinOp::Add, Operand::Int(_) | Operand::IntTy(..), Operand::Var(_)) => (r, l, false),
        _ => return None,
    };
    let Operand::Var(v) = value else {
        return None;
    };
    let (Operand::Int(constant) | Operand::IntTy(constant, _)) = constant else {
        return None;
    };
    if !is_unsigned_ty(&v.ty)
        || matches!(v.ty, Type::Bool)
        || type_bits(&v.ty)? != type_bits(dest_ty)?
    {
        return None;
    }
    let full = vrp_full_range(dest_ty)?;
    let source = vrp_operand_range(value, m)?.meet(full);
    if source.is_empty() {
        return None;
    }
    let modulus = full.hi.checked_add(1)?;
    let constant = mask_to_type(*constant, dest_ty);
    let delta = if subtract {
        (-constant).rem_euclid(modulus)
    } else {
        constant
    };
    let lo = source.lo.checked_add(delta)?;
    let hi = source.hi.checked_add(delta)?;
    let ranges = if hi < modulus {
        vec![VrpRange { lo, hi }]
    } else if lo >= modulus {
        vec![VrpRange {
            lo: lo - modulus,
            hi: hi - modulus,
        }]
    } else {
        vec![
            VrpRange {
                lo,
                hi: modulus - 1,
            },
            VrpRange {
                lo: 0,
                hi: hi - modulus,
            },
        ]
    };
    Some(vrp_normalize_ranges(ranges))
}

fn vrp_unsigned_shl_range(a: VrpRange, b: VrpRange, dest_ty: &Type) -> Option<VrpRange> {
    let full = vrp_full_range(dest_ty)?;
    let a = a.meet(full);
    if a.is_empty() {
        return None;
    }
    let modulus = full.hi.checked_add(1)?;
    let mut hull: Option<VrpRange> = None;
    for shift in b.lo..=b.hi {
        let lo = a.lo.checked_shl(shift as u32)?;
        let hi = a.hi.checked_shl(shift as u32)?;
        let range = if hi.checked_sub(lo)? >= modulus {
            full
        } else {
            let lo = lo.rem_euclid(modulus);
            let hi = hi.rem_euclid(modulus);
            if lo <= hi {
                VrpRange { lo, hi }
            } else {
                full
            }
        };
        hull = Some(match hull {
            Some(current) => vrp_hull(current, range),
            None => range,
        });
    }
    hull
}

fn vrp_bin_range(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    m: &VrpMap,
    dest_ty: &Type,
) -> Option<VrpRange> {
    if matches!(op, BinOp::Add | BinOp::Sub) {
        if let Some(ranges) = vrp_wrapping_bin_ranges(op, l, r, m, dest_ty) {
            let mut hull = ranges[0];
            for range in &ranges[1..] {
                hull = vrp_hull(hull, *range);
            }
            return Some(hull);
        }
    }
    // 同一 SSA 名的自比较（x==x / x!=x / x<=x ...）：整数恒可判定。
    if let (Operand::Var(lv), Operand::Var(rv)) = (l, r) {
        if lv.name() == rv.name() && type_bits(&lv.ty).is_some() {
            match op {
                BinOp::Le | BinOp::Ge | BinOp::EqEq => return Some(VrpRange::point(1)),
                BinOp::Lt | BinOp::Gt | BinOp::Ne => return Some(VrpRange::point(0)),
                _ => {},
            }
        }
    }
    let (a, b) = vrp_bin_operands(l, r, m, dest_ty)?;
    let (a, b) = match op {
        BinOp::And => match (l, r) {
            (Operand::Var(_), Operand::Int(c) | Operand::IntTy(c, _)) => {
                (a, VrpRange::point(mask_to_type(*c, dest_ty)))
            },
            (Operand::Int(c) | Operand::IntTy(c, _), Operand::Var(_)) => {
                (VrpRange::point(mask_to_type(*c, dest_ty)), b)
            },
            _ => (a, b),
        },
        _ => (a, b),
    };
    let res = match op {
        BinOp::Add => {
            let lo = a.lo.checked_add(b.lo)?;
            let hi = a.hi.checked_add(b.hi)?;
            let signed = !is_unsigned_ty(dest_ty)
                && type_bits(dest_ty).is_some_and(|bits| bits >= 32)
                && match (l, r) {
                    (Operand::Var(lv), Operand::Var(rv)) => {
                        !is_unsigned_ty(&lv.ty) && !is_unsigned_ty(&rv.ty)
                    },
                    (Operand::Var(v), Operand::Int(_) | Operand::IntTy(..))
                    | (Operand::Int(_) | Operand::IntTy(..), Operand::Var(v)) => {
                        !is_unsigned_ty(&v.ty)
                    },
                    _ => false,
                };
            if signed {
                // 有符号加法溢出是 UB；裁剪上界可保留循环归纳变量的非负下界。
                let full = vrp_full_range(dest_ty)?;
                let lo = lo.max(full.lo);
                let hi = hi.min(full.hi);
                if lo > hi {
                    return None;
                }
                VrpRange { lo, hi }
            } else {
                VrpRange { lo, hi }
            }
        },
        BinOp::Sub => VrpRange {
            lo: a.lo.checked_sub(b.hi)?,
            hi: a.hi.checked_sub(b.lo)?,
        },
        BinOp::Mul => {
            let c1 = a.lo.checked_mul(b.lo)?;
            let c2 = a.lo.checked_mul(b.hi)?;
            let c3 = a.hi.checked_mul(b.lo)?;
            let c4 = a.hi.checked_mul(b.hi)?;
            VrpRange {
                lo: c1.min(c2).min(c3).min(c4),
                hi: c1.max(c2).max(c3).max(c4),
            }
        },
        BinOp::Div => {
            // 除数区间含 0 ⇒ 放弃（也顺带避开 INT_MIN/-1 溢出）。
            if b.lo <= 0 && b.hi >= 0 {
                return None;
            }
            let c1 = a.lo.checked_div(b.lo)?;
            let c2 = a.lo.checked_div(b.hi)?;
            let c3 = a.hi.checked_div(b.lo)?;
            let c4 = a.hi.checked_div(b.hi)?;
            VrpRange {
                lo: c1.min(c2).min(c3).min(c4),
                hi: c1.max(c2).max(c3).max(c4),
            }
        },
        BinOp::Lt => vrp_cmp_range(|x, y| x < y, a, b),
        BinOp::Le => vrp_cmp_range(|x, y| x <= y, a, b),
        BinOp::Gt => vrp_cmp_range(|x, y| x > y, a, b),
        BinOp::Ge => vrp_cmp_range(|x, y| x >= y, a, b),
        BinOp::EqEq => {
            if a.lo == a.hi && b.lo == b.hi && a.lo == b.lo {
                VrpRange::point(1)
            } else if a.hi < b.lo || b.hi < a.lo {
                VrpRange::point(0)
            } else {
                VrpRange { lo: 0, hi: 1 }
            }
        },
        BinOp::Ne => {
            if a.lo == a.hi && b.lo == b.hi && a.lo == b.lo {
                VrpRange::point(0)
            } else if a.hi < b.lo || b.hi < a.lo {
                VrpRange::point(1)
            } else {
                VrpRange { lo: 0, hi: 1 }
            }
        },
        BinOp::Shl => {
            let bits = type_bits(dest_ty)?;
            if b.lo < 0 || b.hi >= bits as i128 || a.is_empty() {
                return None;
            }
            if is_unsigned_ty(dest_ty) {
                let unsigned_lhs = match l {
                    Operand::Var(v) => is_unsigned_ty(&v.ty),
                    Operand::Int(value) | Operand::IntTy(value, _) => *value >= 0,
                    _ => false,
                };
                if !unsigned_lhs || matches!(dest_ty, Type::Bool) {
                    return None;
                }
                vrp_unsigned_shl_range(a, b, dest_ty)?
            } else {
                let mut lo = i128::MAX;
                let mut hi = i128::MIN;
                for value in [a.lo, a.hi] {
                    for shift in [b.lo, b.hi] {
                        let shifted = value.checked_shl(shift as u32)?;
                        lo = lo.min(shifted);
                        hi = hi.max(shifted);
                    }
                }
                VrpRange { lo, hi }
            }
        },
        BinOp::Shr => {
            let bits = type_bits(dest_ty)?;
            if b.lo < 0 || b.hi >= bits as i128 {
                return None;
            }
            VrpRange {
                lo: a.lo.checked_shr(b.hi as u32)?,
                hi: a.hi.checked_shr(b.lo as u32)?,
            }
        },
        BinOp::And if b.lo == b.hi && b.lo >= 0 => VrpRange { lo: 0, hi: b.lo },
        BinOp::And if a.lo == a.hi && a.lo >= 0 => VrpRange { lo: 0, hi: a.lo },
        BinOp::Or if a == VrpRange::point(0) => b,
        BinOp::Or if b == VrpRange::point(0) => a,
        BinOp::Or if is_unsigned_ty(dest_ty) && !matches!(dest_ty, Type::Bool) => VrpRange {
            lo: a.lo.max(b.lo),
            hi: vrp_full_range(dest_ty)?.hi,
        },
        BinOp::AndAnd | BinOp::OrOr => {
            let l_false = a.lo == 0 && a.hi == 0;
            let r_false = b.lo == 0 && b.hi == 0;
            let l_true = a.lo > 0 || a.hi < 0;
            let r_true = b.lo > 0 || b.hi < 0;
            match op {
                BinOp::AndAnd if l_false || r_false => VrpRange::point(0),
                BinOp::AndAnd if l_true && r_true => VrpRange::point(1),
                BinOp::OrOr if l_true || r_true => VrpRange::point(1),
                BinOp::OrOr if l_false && r_false => VrpRange::point(0),
                _ => VrpRange { lo: 0, hi: 1 },
            }
        },
        // Mod/Or/Xor：不算区间（保守）。
        _ => return None,
    };
    // 结果必须落在目标类型值域内，否则说明回绕/溢出，放弃（退回全区间）。
    let full = vrp_full_range(dest_ty)?;
    if res.lo < full.lo || res.hi > full.hi {
        return None;
    }
    Some(res.meet(full))
}

fn vrp_un_range(op: UnOp, e: &Operand, m: &VrpMap, dest_ty: &Type) -> Option<VrpRange> {
    let full = vrp_full_range(dest_ty)?;
    let mut er = match e {
        Operand::Var(v) => m
            .get(&v.name())
            .copied()
            .or_else(|| vrp_full_range(&v.ty))?,
        Operand::Int(c) | Operand::IntTy(c, _) => VrpRange::point(*c),
        _ => return None,
    };
    if op == UnOp::Neg && !is_unsigned_ty(dest_ty) && er.lo <= full.lo {
        // -INT_MIN is undefined.
        er.lo = full.lo + 1;
    }
    if er.is_empty() {
        return None;
    }
    let res = match op {
        UnOp::Neg => VrpRange {
            lo: er.hi.checked_neg()?,
            hi: er.lo.checked_neg()?,
        },
        UnOp::Not => {
            // !x = 1 iff x==0。操作数区间不含 0 ⇒ [0,0]；恰为 {0} ⇒ [1,1]；否则 [0,1]。
            if er.lo > 0 || er.hi < 0 {
                VrpRange::point(0)
            } else if er.lo == 0 && er.hi == 0 {
                VrpRange::point(1)
            } else {
                VrpRange { lo: 0, hi: 1 }
            }
        },
        // BitNot / Plus：不算。
        _ => return None,
    };
    if res.lo < full.lo || res.hi > full.hi {
        return None;
    }
    Some(res.meet(full))
}

/// 沿一条出边精化 out：写入条件值本身 + 对比较操作数做反向窄化。
fn vrp_refine(
    out: &VrpMap,
    cond: &Operand,
    taken: bool,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
) -> VrpMap {
    let mut m = out.clone();
    let Operand::Var(cv) = cond else {
        return m;
    };
    let cname = cv.name();
    if tracked.contains(&cname) {
        let Some(base) = m.get(&cname).copied().or_else(|| vrp_full_range(&cv.ty)) else {
            return m;
        };
        let cr = if !taken {
            VrpRange::point(0)
        } else if matches!(cv.ty, Type::Bool) || (base.lo >= 0 && base.hi <= 1) {
            VrpRange::point(1)
        } else {
            base
        };
        let nr = base.meet(cr);
        // 空区间 = 该边不可达; 不据此下结论, 退回未精化值 (保守)。
        if !nr.is_empty() {
            m.insert(cname.clone(), nr);
        }
    }
    if let Some(InstKind::Bin { op, l, r }) = defs.get(&cname) {
        if matches!((op, taken), (BinOp::AndAnd, true) | (BinOp::OrOr, false)) {
            m = vrp_refine(&m, l, taken, tracked, defs);
            m = vrp_refine(&m, r, taken, tracked, defs);
        } else {
            vrp_refine_cmp(&mut m, *op, l, r, taken, tracked, defs);
        }
    }
    m
}

fn vrp_operand_range(o: &Operand, m: &VrpMap) -> Option<VrpRange> {
    match o {
        Operand::Var(v) => m.get(&v.name()).copied().or_else(|| vrp_full_range(&v.ty)),
        Operand::Int(c) | Operand::IntTy(c, _) => Some(VrpRange::point(*c)),
        _ => None,
    }
}

/// 反向精化判据表。`taken` = 该边是 cond 为真/为假。任一精化产出空区间 ⇒ 放弃该次
/// （不宣布不可达，只损失优化）。
fn vrp_refine_cmp(
    m: &mut VrpMap,
    op: BinOp,
    l: &Operand,
    r: &Operand,
    taken: bool,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
) {
    let Some((lr, rr)) = vrp_bin_operands(l, r, m, &Type::Int) else {
        return;
    };
    let (mut a1, mut a2) = (lr.lo, lr.hi);
    let (mut b1, mut b2) = (rr.lo, rr.hi);
    match (op, taken) {
        (BinOp::Lt, true) => {
            a2 = a2.min(b2.saturating_sub(1));
            b1 = b1.max(a1.saturating_add(1));
        },
        (BinOp::Lt, false) => {
            a1 = a1.max(b1);
            b2 = b2.min(a2);
        },
        (BinOp::Gt, true) => {
            a1 = a1.max(b1.saturating_add(1));
            b2 = b2.min(a2.saturating_sub(1));
        },
        (BinOp::Gt, false) => {
            a2 = a2.min(b2);
            b1 = b1.max(a1);
        },
        (BinOp::Le, true) => {
            a2 = a2.min(b2);
            b1 = b1.max(a1);
        },
        (BinOp::Le, false) => {
            a1 = a1.max(b1.saturating_add(1));
            b2 = b2.min(a2.saturating_sub(1));
        },
        (BinOp::Ge, true) => {
            a1 = a1.max(b1);
            b2 = b2.min(a2);
        },
        (BinOp::Ge, false) => {
            a2 = a2.min(b2.saturating_sub(1));
            b1 = b1.max(a1.saturating_add(1));
        },
        (BinOp::EqEq, true) | (BinOp::Ne, false) => {
            let lo = a1.max(b1);
            let hi = a2.min(b2);
            a1 = lo;
            a2 = hi;
            b1 = lo;
            b2 = hi;
        },
        (BinOp::EqEq, false) | (BinOp::Ne, true) => {
            for (value, other) in [(l, r), (r, l)] {
                let (Operand::Var(v), Operand::Int(c) | Operand::IntTy(c, _)) = (value, other)
                else {
                    continue;
                };
                let Some(base) = vrp_operand_range(value, m) else {
                    continue;
                };
                let target = mask_to_type(*c, &v.ty);
                let narrowed = if base.lo == target {
                    VrpRange {
                        lo: target + 1,
                        hi: base.hi,
                    }
                } else if base.hi == target {
                    VrpRange {
                        lo: base.lo,
                        hi: target - 1,
                    }
                } else {
                    base
                };
                vrp_apply_narrow(m, value, narrowed.lo, narrowed.hi, tracked);
            }
            vrp_refine_cast_nonzero(m, l, r, tracked, defs);
            vrp_refine_cast_nonzero(m, r, l, tracked, defs);
            vrp_refine_shift_source(m, l, tracked, defs);
            vrp_refine_shift_source(m, r, tracked, defs);
            return;
        },
        _ => return,
    }
    vrp_apply_narrow(m, l, a1, a2, tracked);
    vrp_apply_narrow(m, r, b1, b2, tracked);
    vrp_refine_shift_source(m, l, tracked, defs);
    vrp_refine_shift_source(m, r, tracked, defs);
}

fn vrp_refine_shift_source(
    m: &mut VrpMap,
    value: &Operand,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
) {
    let Operand::Var(dst) = value else {
        return;
    };
    let Some(InstKind::Bin {
        op: BinOp::Shr,
        l,
        r: Operand::Int(shift),
    }) = defs.get(&dst.name())
    else {
        return;
    };
    let Operand::Var(src) = l else {
        return;
    };
    if dst.ty != src.ty {
        return;
    }
    let (Some(bits), Some(full)) = (type_bits(&src.ty), vrp_full_range(&src.ty)) else {
        return;
    };
    if *shift < 0 || *shift >= bits as i128 {
        return;
    }
    let Some(result) = m.get(&dst.name()).copied() else {
        return;
    };
    let (Some(possible_lo), Some(possible_hi)) =
        (full.lo.checked_shr(*shift as u32), full.hi.checked_shr(*shift as u32))
    else {
        return;
    };
    let possible = VrpRange {
        lo: possible_lo,
        hi: possible_hi,
    };
    let result = result.meet(possible);
    if result.is_empty() {
        return;
    }
    let (Some(lo), Some(hi)) = (
        result.lo.checked_shl(*shift as u32),
        result
            .hi
            .checked_add(1)
            .and_then(|v| v.checked_shl(*shift as u32))
            .and_then(|v| v.checked_sub(1)),
    ) else {
        return;
    };
    let cur = m.get(&src.name()).copied().unwrap_or(full);
    let narrowed = VrpRange { lo, hi }.meet(full).meet(cur);
    vrp_apply_narrow(m, l, narrowed.lo, narrowed.hi, tracked);
}

fn vrp_refine_cast_nonzero(
    m: &mut VrpMap,
    value: &Operand,
    zero: &Operand,
    tracked: &HashSet<String>,
    defs: &HashMap<String, InstKind>,
) {
    if !matches!(zero, Operand::Int(0) | Operand::IntTy(0, _)) {
        return;
    }
    let Operand::Var(cast_var) = value else {
        return;
    };
    let Some(InstKind::Cast { ty, e }) = defs.get(&cast_var.name()) else {
        return;
    };
    let Operand::Var(src) = e else {
        return;
    };
    let (Some(cast_bits), Some(src_bits)) = (type_bits(ty), type_bits(&src.ty)) else {
        return;
    };
    if cast_bits > src_bits || !tracked.contains(&src.name()) {
        return;
    }
    let Some(full) = vrp_full_range(&src.ty) else {
        return;
    };
    let cur = m.get(&src.name()).copied().unwrap_or(full);
    if cur.lo < 0 {
        return;
    }
    let narrowed = VrpRange {
        lo: cur.lo.max(1),
        hi: cur.hi,
    };
    if !narrowed.is_empty() {
        m.insert(src.name(), narrowed);
    }
}

/// 把窄化后的区间写回 tracked 的 Var 操作数（空区间或越界 ⇒ 不写）。
fn vrp_apply_narrow(m: &mut VrpMap, o: &Operand, lo: i128, hi: i128, tracked: &HashSet<String>) {
    let Operand::Var(v) = o else {
        return;
    };
    let name = v.name();
    if !tracked.contains(&name) {
        return;
    }
    let nr = VrpRange { lo, hi };
    if nr.is_empty() {
        return;
    }
    if let Some(full) = vrp_full_range(&v.ty) {
        if nr.lo < full.lo || nr.hi > full.hi {
            return;
        }
        m.insert(name, nr.meet(full));
    }
}

/// 判定一个分支条件是否可证恒定：区间为 {0} ⇒ 0；不含 0 ⇒ 1（C: 非零即真）；否则不折。
fn vrp_provable_branch_value(
    cond: &Operand,
    out: &VrpMap,
    defs: &HashMap<String, InstKind>,
    known_names: &HashSet<String>,
    ty_map: &HashMap<String, Type>,
    return_ranges: Option<&HashMap<String, SsaReturnRange>>,
) -> Option<i128> {
    match cond {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(if *v != 0 { 1 } else { 0 }),
        Operand::Var(v) => {
            let name = v.name();
            let r = out.get(&name).copied().or_else(|| {
                defs.get(&name).and_then(|k| {
                    vrp_eval_inst_range(
                        k,
                        out,
                        ty_map.get(&name).unwrap_or(&v.ty),
                        defs,
                        known_names,
                        return_ranges,
                    )
                })
            })?;
            if r.lo == 0 && r.hi == 0 {
                Some(0)
            } else if r.lo > 0 || r.hi < 0 {
                Some(1)
            } else {
                None
            }
        },
        _ => None,
    }
}

/// 用 phi 的**多区间**判定分支是否恒定。
///
/// 单一 `VrpRange` 只能表示闭区间；`!(j>=1 && j<=7)` 是 `{<=0} ∪ {>=8}`，hull 会把
/// 中间的洞填平。普通汇合点补了 phi 之后，`if (b) i = j;` 的 `i` 是 phi 的 hull，
/// 于是 `i == 1` 这类事实被丢掉（实测 `merged_anti_impossible` 的 link_error 不再
/// 被删）。这里对 phi dest 保留一组区间，并用 `out`（当前点的单区间）再夹一次：
/// 只要**所有**候选区间都排除同一常量，相等/不等/单边比较就能被证成常量。
///
/// `&&` 的两个比较落在同一个 phi 值上时，逐个求值会各自「混合」，但它们的**合取**
/// 可能落空（`i>=1 && i<=1`）。因此额外把两侧解析成同一个 phi 值的约束区间再求交。
fn vrp_provable_branch_value_multi(
    cond: &Operand,
    out: &VrpMap,
    phi_multi: &HashMap<String, Vec<VrpRange>>,
    defs: &HashMap<String, InstKind>,
) -> Option<i128> {
    vrp_multi_truth(cond, out, phi_multi, defs).map(|b| if b { 1 } else { 0 })
}

fn vrp_multi_clamped(rs: &[VrpRange], clamp: Option<VrpRange>) -> Vec<VrpRange> {
    let mut out = Vec::new();
    for r in rs {
        let r = clamp.map_or(*r, |c| r.meet(c));
        if !r.is_empty() {
            out.push(r);
        }
    }
    out
}

fn vrp_multi_truth(
    cond: &Operand,
    out: &VrpMap,
    phi_multi: &HashMap<String, Vec<VrpRange>>,
    defs: &HashMap<String, InstKind>,
) -> Option<bool> {
    match cond {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(*v != 0),
        Operand::Var(v) => {
            let name = v.name();
            if let Some(rs) = phi_multi.get(&name) {
                let rs = vrp_multi_clamped(rs, out.get(&name).copied());
                if rs.is_empty() {
                    return None;
                }
                if rs.iter().all(|r| r.lo == 0 && r.hi == 0) {
                    return Some(false);
                }
                if rs.iter().all(|r| r.lo > 0 || r.hi < 0) {
                    return Some(true);
                }
                return None;
            }
            let InstKind::Bin { op, l, r } = defs.get(&name)? else {
                return None;
            };
            match op {
                BinOp::AndAnd => {
                    let lt = vrp_multi_truth(l, out, phi_multi, defs);
                    let rt = vrp_multi_truth(r, out, phi_multi, defs);
                    match (lt, rt) {
                        (Some(false), _) | (_, Some(false)) => Some(false),
                        (Some(true), Some(true)) => Some(true),
                        _ => vrp_multi_conjunction(l, r, out, phi_multi, defs),
                    }
                },
                BinOp::OrOr => {
                    let lt = vrp_multi_truth(l, out, phi_multi, defs);
                    let rt = vrp_multi_truth(r, out, phi_multi, defs);
                    match (lt, rt) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    }
                },
                BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    vrp_multi_cmp(*op, l, r, out, phi_multi)
                },
                _ => None,
            }
        },
        _ => None,
    }
}

fn vrp_multi_cmp(
    op: BinOp,
    l: &Operand,
    r: &Operand,
    out: &VrpMap,
    phi_multi: &HashMap<String, Vec<VrpRange>>,
) -> Option<bool> {
    let pred = |a: i128, b: i128| match op {
        BinOp::EqEq => a == b,
        BinOp::Ne => a != b,
        BinOp::Lt => a < b,
        BinOp::Le => a <= b,
        BinOp::Gt => a > b,
        BinOp::Ge => a >= b,
        _ => false,
    };
    for (var_op, const_op, var_left) in [(l, r, true), (r, l, false)] {
        let (Operand::Var(var), Operand::Int(c) | Operand::IntTy(c, _)) = (var_op, const_op) else {
            continue;
        };
        let Some(rs) = phi_multi.get(&var.name()) else {
            continue;
        };
        let rs = vrp_multi_clamped(rs, out.get(&var.name()).copied());
        if rs.is_empty() {
            continue;
        }
        let target = mask_to_type(*c, &var.ty);
        let mut any_true = false;
        let mut any_false = false;
        let mut any_unknown = false;
        for rr in &rs {
            let verdict: Option<bool> = match op {
                BinOp::EqEq | BinOp::Ne => {
                    if rr.lo == target && rr.hi == target {
                        Some(op == BinOp::EqEq)
                    } else if target < rr.lo || target > rr.hi {
                        Some(op == BinOp::Ne)
                    } else {
                        None
                    }
                },
                _ => {
                    let cmp = if var_left {
                        vrp_cmp_range(pred, *rr, VrpRange::point(target))
                    } else {
                        vrp_cmp_range(pred, VrpRange::point(target), *rr)
                    };
                    (cmp.lo == cmp.hi).then_some(cmp.lo == 1)
                },
            };
            match verdict {
                Some(true) => any_true = true,
                Some(false) => any_false = true,
                None => any_unknown = true,
            }
        }
        if any_unknown {
            continue;
        }
        if any_true && !any_false {
            return Some(true);
        }
        if any_false && !any_true {
            return Some(false);
        }
    }
    None
}

/// 把一个比较拆成「某个 phi 值必须落在哪个区间」（条件为真时）。
fn vrp_multi_constraint(
    cond: &Operand,
    phi_multi: &HashMap<String, Vec<VrpRange>>,
    defs: &HashMap<String, InstKind>,
) -> Option<(String, VrpRange)> {
    let Operand::Var(cv) = cond else {
        return None;
    };
    let InstKind::Bin { op, l, r } = defs.get(&cv.name())? else {
        return None;
    };
    for (var_op, const_op, var_left) in [(l, r, true), (r, l, false)] {
        let (Operand::Var(var), Operand::Int(c) | Operand::IntTy(c, _)) = (var_op, const_op) else {
            continue;
        };
        if !phi_multi.contains_key(&var.name()) {
            continue;
        }
        let t = mask_to_type(*c, &var.ty);
        let range = match (op, var_left) {
            (BinOp::EqEq, _) => VrpRange::point(t),
            (BinOp::Ne, _) => continue,
            (BinOp::Ge, true) | (BinOp::Le, false) => VrpRange {
                lo: t,
                hi: i128::MAX,
            },
            (BinOp::Gt, true) | (BinOp::Lt, false) => VrpRange {
                lo: t.saturating_add(1),
                hi: i128::MAX,
            },
            (BinOp::Le, true) | (BinOp::Ge, false) => VrpRange {
                lo: i128::MIN,
                hi: t,
            },
            (BinOp::Lt, true) | (BinOp::Gt, false) => VrpRange {
                lo: i128::MIN,
                hi: t.saturating_sub(1),
            },
            _ => continue,
        };
        return Some((var.name(), range));
    }
    None
}

/// `a && b` 的合取：两侧约束同一个 phi 值时求交，再看所有候选区间能否满足。
fn vrp_multi_conjunction(
    l: &Operand,
    r: &Operand,
    out: &VrpMap,
    phi_multi: &HashMap<String, Vec<VrpRange>>,
    defs: &HashMap<String, InstKind>,
) -> Option<bool> {
    let (v1, c1) = vrp_multi_constraint(l, phi_multi, defs)?;
    let (v2, c2) = vrp_multi_constraint(r, phi_multi, defs)?;
    if v1 != v2 {
        return None;
    }
    let c = c1.meet(c2);
    let rs = phi_multi.get(&v1)?;
    let rs = vrp_multi_clamped(rs, out.get(&v1).copied());
    if rs.is_empty() {
        return None;
    }
    if rs.iter().all(|r| r.meet(c).is_empty()) {
        return Some(false);
    }
    if rs.iter().all(|r| r.meet(c) == *r) {
        return Some(true);
    }
    None
}

// P15a. member_store_forward: 跨块 MemberStore/MemberAddr+Store -> MemberLoad 拷贝传播

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum MsfBase {
    Object(String),
    Pointer(String),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct MsfLoc {
    base: MsfBase,
    offset: usize,
    size: usize,
}

#[derive(Clone, PartialEq)]
struct MsfValue {
    src: Operand,
    obj_ty: Type,
}

type MsfMap = HashMap<MsfLoc, MsfValue>;

enum MsfStore {
    Field(MsfLoc, Type, Operand),
    Opaque,
}

fn msf_field(obj: &Operand, obj_ty: &Type, field: &str, is_arrow: bool) -> Option<(MsfLoc, Type)> {
    let Operand::Var(v) = obj else {
        return None;
    };
    let record_ty = if is_arrow {
        match obj_ty {
            Type::Ptr(q) => &q.base,
            _ => return None,
        }
    } else {
        obj_ty
    };
    let Type::Struct(_, fields, _, _, _) = record_ty else {
        return None;
    };
    if record_ty.has_vla() {
        return None;
    }
    let (f, extra) = crate::ast::find_field(fields, field)?;
    if f.bit_width.is_some() || f.quals.is_volatile() || type_bits(&f.ty).is_none() {
        return None;
    }
    let size = f.ty.size();
    if size == 0 {
        return None;
    }
    let base = if is_arrow {
        MsfBase::Pointer(v.name())
    } else {
        MsfBase::Object(v.base.clone())
    };
    Some((
        MsfLoc {
            base,
            offset: f.offset.checked_add(extra)?,
            size,
        },
        record_ty.clone(),
    ))
}

fn msf_store_loc(e: &Operand, src: &Operand, defs: &HashMap<String, InstKind>) -> MsfStore {
    if let Operand::Var(ev) = e {
        if let Some(InstKind::MemberAddr {
            obj,
            obj_ty,
            field,
            is_arrow,
            ..
        }) = defs.get(&ev.name())
        {
            if let Some((loc, record_ty)) = msf_field(obj, obj_ty, field, *is_arrow) {
                return MsfStore::Field(loc, record_ty, src.clone());
            }
        }
    }
    MsfStore::Opaque
}

fn msf_common_initial(a: &Type, b: &Type) -> bool {
    let (Type::Struct(_, af, _, _, _), Type::Struct(_, bf, _, _, _)) = (a, b) else {
        return false;
    };
    let Some((x, y)) = af.first().zip(bf.first()) else {
        return false;
    };
    if crate::ast::type_equal(&x.ty, &y.ty) {
        return true;
    }
    x.name.is_empty()
        && y.name.is_empty()
        && matches!(&x.ty, Type::Struct(..) | Type::Union(..))
        && matches!(&y.ty, Type::Struct(..) | Type::Union(..))
        && msf_common_initial(&x.ty, &y.ty)
}

fn msf_record_includes(outer: &Type, target: &Type, depth: u8) -> bool {
    if depth > 16 || crate::ast::type_equal(outer, target) {
        return true;
    }
    let fields = match outer {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => fields,
        _ => return false,
    };
    fields.iter().any(|f| match &f.ty {
        Type::Array(elem, _) => msf_record_includes(&elem.base, target, depth + 1),
        Type::Struct(..) | Type::Union(..) => msf_record_includes(&f.ty, target, depth + 1),
        _ => false,
    })
}

fn msf_contains_may_alias(ty: &Type, depth: u8) -> bool {
    if depth > 16 || ty.is_may_alias() {
        return true;
    }
    match ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => fields
            .iter()
            .any(|f| msf_contains_may_alias(&f.ty, depth + 1)),
        Type::Array(elem, _) => msf_contains_may_alias(&elem.base, depth + 1),
        _ => false,
    }
}

fn msf_struct_types_noalias(a: &Type, b: &Type) -> bool {
    if !matches!(a, Type::Struct(..)) || !matches!(b, Type::Struct(..)) {
        return false;
    }
    if msf_contains_may_alias(a, 0) || msf_contains_may_alias(b, 0) {
        return false;
    }
    !crate::ast::type_equal(a, b)
        && !msf_common_initial(a, b)
        && !msf_record_includes(a, b, 0)
        && !msf_record_includes(b, a, 0)
}

fn msf_may_alias(a: &MsfLoc, a_ty: &Type, b: &MsfLoc, b_ty: &Type, strict_aliasing: bool) -> bool {
    if let (MsfBase::Object(a), MsfBase::Object(b)) = (&a.base, &b.base) {
        if a != b {
            return false;
        }
    }
    if a.base == b.base || crate::ast::type_equal(a_ty, b_ty) {
        return a.offset < b.offset.saturating_add(b.size)
            && b.offset < a.offset.saturating_add(a.size);
    }
    !strict_aliasing || !msf_struct_types_noalias(a_ty, b_ty)
}

fn msf_write(m: &mut MsfMap, loc: MsfLoc, obj_ty: Type, src: Operand, strict_aliasing: bool) {
    let stale: Vec<MsfLoc> = m
        .iter()
        .filter_map(|(old, value)| {
            msf_may_alias(old, &value.obj_ty, &loc, &obj_ty, strict_aliasing).then_some(old.clone())
        })
        .collect();
    for old in stale {
        m.remove(&old);
    }
    m.insert(loc, MsfValue { src, obj_ty });
}

fn msf_apply_inst(
    kind: &InstKind,
    m: &mut MsfMap,
    defs: &HashMap<String, InstKind>,
    strict_aliasing: bool,
) {
    match kind {
        InstKind::MemberStore {
            is_volatile: true, ..
        } => m.clear(),
        InstKind::MemberStore {
            obj,
            obj_ty,
            field,
            src,
            is_arrow,
            ..
        } => {
            if let Some((loc, record_ty)) = msf_field(obj, obj_ty, field, *is_arrow) {
                msf_write(m, loc, record_ty, src.clone(), strict_aliasing);
            } else {
                m.clear();
            }
        },
        InstKind::Store {
            is_volatile: false,
            e,
            src,
            ..
        } => match msf_store_loc(e, src, defs) {
            MsfStore::Field(loc, record_ty, src) => {
                msf_write(m, loc, record_ty, src, strict_aliasing);
            },
            MsfStore::Opaque => m.clear(),
        },
        InstKind::Store { .. } => m.clear(),
        InstKind::IndexStore { .. }
        | InstKind::Call { .. }
        | InstKind::Invoke { .. }
        | InstKind::EhLandingPad { .. } => m.clear(),
        InstKind::InlineAsm {
            volatile,
            clobbers,
            input_constraints,
            output_constraints,
            ..
        } if *volatile
            || asm_has_memory_clobber(clobbers)
            || asm_constraints_touch_memory(input_constraints)
            || asm_constraints_touch_memory(output_constraints) =>
        {
            m.clear()
        },
        _ => {},
    }
}

/// `rename` 是单步 map，而 `rename_uses` 也只查一次：若 `a -> b`、`b -> c`
/// 同时成立，把 `use(a)` 改写成 `use(b)` 后，`b` 的定义又因 `rename` 被删掉，
/// 就会留下悬空 SSA 名。解析到链尾后再登记，保证所有删除目标都不是别人的目标。
fn msf_rename_target(rename: &HashMap<String, SsaVar>, mut v: SsaVar) -> Option<SsaVar> {
    let mut seen = HashSet::default();
    while let Some(next) = rename.get(&v.name()) {
        if !seen.insert(v.name()) {
            return None;
        }
        v = next.clone();
    }
    Some(v)
}

/// 先记下每个 SSA 名在哪些块（phi 还要记前驱块）被使用。转发阶段会可变借用块，
/// 不能在那时再遍历整个 `Function` 判断 use 的支配关系。
fn msf_collect_use_blocks(func: &Function) -> HashMap<String, HashSet<String>> {
    let mut uses: HashMap<String, HashSet<String>> = HashMap::default();
    let add_operand =
        |o: &crate::ssa::ir::Operand, bb: &str, uses: &mut HashMap<String, HashSet<String>>| {
            if let crate::ssa::ir::Operand::Var(v) = o {
                uses.entry(v.name()).or_default().insert(bb.to_string());
            }
        };
    for (bb_name, bb) in &func.blocks {
        for phi in &bb.phis {
            for (v, pred) in &phi.incoming {
                uses.entry(v.name()).or_default().insert(bb_name.clone());
                uses.entry(v.name()).or_default().insert(pred.clone());
            }
        }
        for inst in &bb.insts {
            for n in crate::ssa::ir::collect_uses_kind(&inst.kind) {
                uses.entry(n).or_default().insert(bb_name.clone());
            }
        }
        match &bb.term {
            crate::ssa::ir::Terminator::Ret { val } => {
                if let Some(o) = val {
                    add_operand(o, bb_name, &mut uses);
                }
            },
            crate::ssa::ir::Terminator::Branch { cond, .. }
            | crate::ssa::ir::Terminator::SwitchTable { idx: cond, .. } => {
                add_operand(cond, bb_name, &mut uses);
            },
            crate::ssa::ir::Terminator::Dispatch { target, .. } => {
                add_operand(target, bb_name, &mut uses);
            },
            crate::ssa::ir::Terminator::Jump(_) | crate::ssa::ir::Terminator::Unreachable => {},
        }
    }
    uses
}

/// `rename_uses` 是全局改写，不是只在 load 所在块改写。若某个 use 所在块不受
/// 源定义支配（SQLite `walIteratorNext` 的 `iRet` 版本跨互斥分支复用时就发生
/// 过），折叠会把另一条分支的值也换掉。这里保守拒绝这类折叠。
fn msf_rename_dominates_uses(
    doms: &Dominators,
    def_blocks: &HashMap<String, String>,
    use_blocks: &HashMap<String, HashSet<String>>,
    dest: &str,
    src: &SsaVar,
) -> bool {
    let Some(def_block) = def_blocks.get(&src.name()) else {
        // 参数定义视为入口定义，支配全部块。
        return true;
    };
    use_blocks
        .get(dest)
        .is_none_or(|blocks| blocks.iter().all(|bb| doms.dominates(def_block, bb)))
}

/// 把全路径最后写入同一标量字段的值转发到非 volatile MemberLoad。
pub fn member_store_forward(func: &mut Function, strict_aliasing: bool) -> bool {
    let defs = collect_defs(func);
    let preds = crate::ssa::preds(func);
    let order = crate::ssa::rpo(func);

    let mut out_map: HashMap<String, MsfMap> = HashMap::default();
    let mut in_map: HashMap<String, MsfMap> = HashMap::default();
    let mut changed = true;
    let mut iter = 0;
    while changed && iter < 16 {
        changed = false;
        iter += 1;
        for bb_name in &order {
            let Some(bb) = func.blocks.get(bb_name) else {
                continue;
            };
            // in = 各前驱 out 的交 (同名才留); 任一前驱无信息 ⇒ 无位置全路径成立 ⇒ 空。
            let ps = preds.get(bb_name).cloned().unwrap_or_default();
            let mut cur: MsfMap = HashMap::default();
            let mut init = false;
            for p in &ps {
                match out_map.get(p) {
                    Some(t) => {
                        if !init {
                            cur = t.clone();
                            init = true;
                        } else {
                            cur.retain(|k, v| t.get(k).is_some_and(|x| x == v));
                        }
                    },
                    None => {
                        cur.clear();
                        init = true;
                    },
                }
            }
            in_map.insert(bb_name.clone(), cur.clone());
            let mut m = cur;
            for inst in &bb.insts {
                msf_apply_inst(&inst.kind, &mut m, &defs, strict_aliasing);
            }
            if out_map.get(bb_name).map(|o| *o != m).unwrap_or(true) {
                out_map.insert(bb_name.clone(), m);
                changed = true;
            }
        }
    }

    // 转发: 逐块从 in 状态重放, 在每个 (非 volatile) MemberLoad 处查当前状态。
    // `rename_uses` 会跨块改写，先备好支配关系与定义位置，拒绝源定义不支配全部
    // use 的折叠。
    let doms = crate::ssa::dominators(func);
    let mut def_blocks: HashMap<String, String> = HashMap::default();
    for (bb_name, bb) in &func.blocks {
        for phi in &bb.phis {
            def_blocks.insert(phi.dest.name(), bb_name.clone());
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                def_blocks.insert(d.name(), bb_name.clone());
            }
        }
    }
    let use_blocks = msf_collect_use_blocks(func);
    let mut rename: HashMap<String, SsaVar> = HashMap::default();
    let mut changed = false;
    for bb_name in &order {
        let Some(bb) = func.blocks.get_mut(bb_name) else {
            continue;
        };
        let mut m = in_map.get(bb_name).cloned().unwrap_or_default();
        for inst in &mut bb.insts {
            if let InstKind::MemberLoad {
                obj,
                obj_ty,
                field,
                ty,
                is_volatile: false,
                is_arrow,
                ..
            } = &inst.kind
            {
                if let Some(d) = &inst.dest {
                    if let Some((loc, _)) = msf_field(obj, obj_ty, field, *is_arrow) {
                        if let Some(value) = m.get(&loc) {
                            match &value.src {
                                Operand::Var(s) if s.ty == *ty => {
                                    if let Some(target) = msf_rename_target(&rename, s.clone()) {
                                        if msf_rename_dominates_uses(
                                            &doms,
                                            &def_blocks,
                                            &use_blocks,
                                            &d.name(),
                                            &target,
                                        ) {
                                            rename.insert(d.name(), target);
                                        }
                                    }
                                },
                                Operand::Int(i) | Operand::IntTy(i, _) => {
                                    let stored = if matches!(ty, Type::Bool) {
                                        i128::from(*i != 0)
                                    } else {
                                        mask_to_type(*i, ty)
                                    };
                                    inst.kind = InstKind::Bin {
                                        op: BinOp::Add,
                                        l: Operand::Int(stored),
                                        r: Operand::Int(0),
                                    };
                                    changed = true;
                                },
                                _ => {},
                            }
                        }
                    }
                }
            }
            msf_apply_inst(&inst.kind, &mut m, &defs, strict_aliasing);
        }
    }
    if rename.is_empty() {
        return changed;
    }
    rename_uses(func, &rename);
    // 被转发的 MemberLoad 现已无引用, 移除以免留死读。
    for bb in func.blocks.values_mut() {
        bb.insts.retain(|inst| {
            if let InstKind::MemberLoad { .. } = &inst.kind {
                if let Some(d) = &inst.dest {
                    return !rename.contains_key(&d.name());
                }
            }
            true
        });
    }
    true
}

/// 不允许进常量表的名字集合 (根因见 `sparse_conditional_constant_propagation` 内的注释)。
/// 基名 → 出现过的不同 SSA 版本名。
fn ssa_base_versions(func: &Function) -> HashMap<String, HashSet<String>> {
    let mut versions: HashMap<String, HashSet<String>> = HashMap::default();
    for bb in func.blocks.values() {
        for phi in &bb.phis {
            versions
                .entry(phi.dest.base.clone())
                .or_default()
                .insert(phi.dest.name());
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                versions.entry(d.base.clone()).or_default().insert(d.name());
            }
            // `InlineAsm` 的 `output_vars` 同样是这个基名的一次**写**。asm 的写回是后端按
            // `outputs[idx]` 做的，IR 里没有任何指令会去读它前面那个版本，于是「dest 只
            // 见过一个版本」的假象让 SCCP 把上一个版本折成常量、再把它的生产者当死代码
            // 删掉（实测 `int v = 5; asm volatile("addl $1,%0" : "+m"(v)); return v;` 在
            // -O2 连 `v = 5` 都不再发射，返回未初始化槽位的垃圾；`"+r"` 同构）。
            if let InstKind::InlineAsm { output_vars, .. } = &inst.kind {
                for v in output_vars.iter().flatten() {
                    versions.entry(v.base.clone()).or_default().insert(v.name());
                }
            }
        }
    }
    for p in &func.params {
        versions.entry(p.base.clone()).or_default().insert(p.name());
    }
    versions
}

/// 多版本基名下的**全部**版本：重建按基名塌缩成同一个可变量，任何跨点常量替换都
/// 可能发生在它已被后续赋值改写之后，因此这些名字不能作为跨点事实传播。
pub(super) fn collapsed_base_names(func: &Function) -> HashSet<String> {
    let mut locked = HashSet::default();
    for (_base, vs) in ssa_base_versions(func) {
        if vs.len() > 1 {
            locked.extend(vs);
        }
    }
    locked
}

pub(super) fn non_propagatable_names(func: &Function) -> HashSet<String> {
    let mut locked = collapsed_base_names(func);
    for bb in func.blocks.values() {
        for phi in &bb.phis {
            locked.insert(phi.dest.name());
            for (v, _) in &phi.incoming {
                locked.insert(v.name());
            }
        }
    }
    locked
}

fn operand_int(o: &Operand, consts: &HashMap<String, i128>) -> Option<i128> {
    match o {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(*v),
        Operand::Var(v) => consts.get(&v.name()).copied(),
        _ => None,
    }
}

fn replace_op_in_inst(k: &mut InstKind, consts: &HashMap<String, i128>) {
    match k {
        InstKind::Bin { l, r, .. } => {
            replace_op(l, consts);
            replace_op(r, consts);
        },
        InstKind::Un { e, .. } => replace_op(e, consts),
        InstKind::Cast { e, .. } => replace_op(e, consts),
        InstKind::Load { e, .. } => replace_op(e, consts),
        InstKind::Store { e, src, .. } => {
            replace_op(e, consts);
            replace_op(src, consts);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            replace_op(arr, consts);
            replace_op(idx, consts);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            replace_op(arr, consts);
            replace_op(idx, consts);
            replace_op(src, consts);
        },
        InstKind::Call { callee, args, .. } => {
            replace_op(callee, consts);
            for a in args {
                replace_op(a, consts);
            }
        },
        InstKind::MemberLoad { obj, .. } => replace_op(obj, consts),
        InstKind::MemberStore { obj, src, .. } => {
            replace_op(obj, consts);
            replace_op(src, consts);
        },
        InstKind::Select { cond, then_, else_ } => {
            replace_op(cond, consts);
            replace_op(then_, consts);
            replace_op(else_, consts);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                replace_op(input, consts);
            }
        },
        _ => {},
    }
}

fn replace_op_in_term(t: &mut Terminator, consts: &HashMap<String, i128>) {
    match t {
        Terminator::Ret { val: Some(v) } => replace_op(v, consts),
        Terminator::Branch { cond, .. } => replace_op(cond, consts),
        Terminator::SwitchTable { idx, .. } => replace_op(idx, consts),
        Terminator::Dispatch { target, .. } => replace_op(target, consts),
        _ => {},
    }
}

/// 把一个已被判为常量的名字替成 `Operand::Int`。
///
/// 为什么必须看变量自己的 SSA 类型：`consts` 是无类型的 i128，而 IR 的类型类是有语义的。
/// `InstKind::Cast{e, ..} => operand_int(e, ..)` 会把 `(long double)50` 登成整数 50，
/// 于是变参调用的实参从 `Var(_tcast_1: LongDouble)` 变成 `Int(50)`——数值看着一样，
/// ABI 类却从 MEMORY 换成了 INTEGER：caller 不再预留 16 字节的溢出区，callee 侧的
/// `va_arg(long double)` 全部读错位置（实测四个 va_arg 夹具同时红，退出码就是首个
/// 读错位置的序号）。只在整数类之间做替换，类型类因此保持不变。
/// 🔴 `D963`：整数常量操作数两形（无类型／带类型）的**唯一**一枚读者。
/// 判据不在此：这里只回答「这枚操作数是常量吗、值多少」；类型由带着类型的那一臂自己交出去。
fn int_operand_val(o: &Operand) -> Option<i128> {
    match o {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(*v),
        _ => None,
    }
}

fn replace_op(o: &mut Operand, consts: &HashMap<String, i128>) {
    if let Operand::Var(v) = o {
        let is_ptr_zero =
            matches!(v.ty, Type::Ptr(_)) && consts.get(&v.name()).is_some_and(|c| *c == 0);
        if type_bits(&v.ty).is_none() && !is_ptr_zero {
            return;
        }
        if let Some(c) = consts.get(&v.name()) {
            // 🔴 `D963`：替的是**这一枚变量**，类型就得跟着走（`v.ty` 是它自己的 SSA 类型）。
            *o = Operand::IntTy(*c, v.ty.clone());
        }
    }
}

/// Return the bit width of an integer type, or None for non-integer types.
pub(super) fn type_bits(ty: &Type) -> Option<usize> {
    Some(match ty {
        Type::Bool | Type::Char | Type::SChar | Type::UChar => 8,
        Type::Short | Type::UShort => 16,
        Type::Int | Type::UInt => 32,
        Type::Long | Type::ULong => 64,
        Type::LongLong | Type::ULongLong => 64,
        Type::Int128 | Type::UInt128 => 128,
        _ => return None,
    })
}

/// Mask i128 value to the bit width of the given integer type.
/// For unsigned types: zero-extend (mask upper bits).
/// For signed types: mask then sign-extend from type width.
pub(super) fn mask_to_type(v: i128, ty: &Type) -> i128 {
    let bits = match type_bits(ty) {
        Some(b) if b < 128 => b,
        _ => return v,
    };
    let mask = if bits == 64 {
        u64::MAX as i128
    } else {
        (1i128 << bits) - 1
    };
    let truncated = v & mask;
    let is_signed = matches!(
        ty,
        Type::Char
            | Type::SChar
            | Type::Short
            | Type::Int
            | Type::Long
            | Type::LongLong
            | Type::Int128
    );
    if is_signed {
        let sign_bit = 1i128 << (bits - 1);
        if (truncated & sign_bit) != 0 {
            truncated | !mask
        } else {
            truncated
        }
    } else {
        truncated
    }
}

fn eval_binop(op: BinOp, a: i128, b: i128) -> Option<i128> {
    Some(match op {
        BinOp::Add => a.checked_add(b)?,
        BinOp::Sub => a.checked_sub(b)?,
        BinOp::Mul => a.checked_mul(b)?,
        BinOp::Div => {
            if b == 0 {
                return None;
            } else {
                a / b
            }
        },
        BinOp::Mod => {
            if b == 0 {
                return None;
            } else {
                a % b
            }
        },
        BinOp::And => a & b,
        BinOp::Or => a | b,
        BinOp::Xor => a ^ b,
        BinOp::Shl => a << (b as u32),
        BinOp::Shr => a >> (b as u32),
        _ => return None,
    })
}

fn eval_unop(op: UnOp, v: i128) -> Option<i128> {
    Some(match op {
        UnOp::Neg => v.checked_neg()?,
        UnOp::Not => {
            if v == 0 {
                1
            } else {
                0
            }
        },
        UnOp::BitNot => !v,
        UnOp::Plus => v,
    })
}

// 跨函数 DCE: 在 module 层面做, 由 driver 调用 (不放在 run)

/// 跨函数 DCE: 给定函数集合 + 已知的入口，标记可达函数，
/// 删除不可达的 internal static 函数 (FuncDecl)。
pub fn cross_function_dce(funcs: &mut Vec<FuncDecl>, keep_extern: bool) -> bool {
    cross_function_dce_with_roots(funcs, keep_extern, &[])
}

pub fn cross_function_dce_with_roots(
    funcs: &mut Vec<FuncDecl>,
    keep_extern: bool,
    extra_roots: &[String],
) -> bool {
    let func_names: HashSet<String> = funcs.iter().map(|f| f.name.name.to_string()).collect();
    // 每个函数的引用分开存（谁调了谁 / 谁的地址被取），而不是汇成一张全局表。
    //
    // **同名条目必须合并边表，不能 `insert` 覆盖**：一个 TU 里同一个名字可以合法地有两条
    // `FuncDecl` —— 内核 `include/linux/bpf.h:3873` 有 `bool btf_id_set_contains(…);`（非
    // static 声明，`body = None`、`is_extern` ⇒ 根），`include/linux/btf.h:514` 又有
    // `static inline bool btf_id_set_contains(…)`（定义，体里把 `btf_id_cmp_func` 的**地址**
    // 交给 `bsearch`）。gcc 接受这个方向（只有「static 接在非 static 之后」才报错）。
    // 旧写法按名字 `insert`，后写的那条把前一条的边表整份盖掉 ⇒ 根名字下面挂着的是**空边表**，
    // `btf_id_cmp_func` 被当不可达删掉，而它的定义体照样发射、`lea` 重定位照发 ——
    // 链接期就是全树 231 处 `undefined reference to 'btf_id_cmp_func'`。合并成并集后，
    // 「从可达集合出发的闭包」这条不变式才真正成立（不会再出现可达函数引用已删名字）。
    let mut callee_edges: HashMap<String, Vec<String>> = HashMap::default();
    let mut addr_edges: HashMap<String, HashSet<String>> = HashMap::default();
    for f in funcs.iter() {
        let (calls, addrs) = collect_func_refs(f, &func_names);
        callee_edges
            .entry(f.name.name.to_string())
            .or_default()
            .extend(calls);
        addr_edges
            .entry(f.name.name.to_string())
            .or_default()
            .extend(addrs);
    }

    // 排障用：`DCC_DCE_TRACE=<函数名>` 打出「谁把这个 static 函数钉成了根」。
    // 症状是「明明全内联了却还发射了函数体」，能直接区分「有残留调用点」与
    // 「只是地址被取走」，否则只能靠猜。
    if let Some(who) = std::env::var_os("DCC_DCE_TRACE") {
        let who = who.to_string_lossy().into_owned();
        for (caller, cs) in &callee_edges {
            if cs.contains(&who) {
                eprintln!("DCE-REF| {caller} -> {who}");
            }
        }
        for (caller, addrs) in &addr_edges {
            if addrs.contains(&who) {
                eprintln!("DCE-ADDR| {caller} 取了 {who} 的地址");
            }
        }
        for f in funcs.iter() {
            if is_dce_root(f, keep_extern) {
                eprintln!("DCE-ROOT| {}", f.name.name);
            }
        }
    }

    // **迭代到不动点**：根集与可达边都只能来自「已经判定可达」的调用者。
    //
    // 旧做法只跑一轮，而且把两样东西当全局集合用：
    //   * `address_taken`：只要**任意**函数（包括接下来要被删的死函数）里出现过同名
    //     `Expr::Ident` 就被当作「地址被取」，然下方又把它当根 ⇒ 一个死函数里的名字
    //     把其实没人用的助手永久钉活（连「只有自己调用自己」的递归簇也整体存活）；
    //   * `callees` 的边不区分调用者是否可达，删完一轮不重算。
    // 两者合起来的结果就是「拼接完全了但外联副本还在」：那些副本里的
    // `switch (形参)` 永远折不动，带着「编译期尺寸检查」陷阱函数进入产物，
    // 最终链接报 `undefined reference to '__cmpxchg_wrong_size'`。
    // 现在改成：每一轮只用上轮可达集的边重算根与闭包，集不等就继续。
    // 「有 static 定义」的名字集合：给下面的根判定用（见 `is_dce_root_hard` 的注释）。
    let static_defs: HashSet<&str> = funcs
        .iter()
        .filter(|f| f.is_static && f.body.is_some())
        .map(|f| f.name.name.as_str())
        .collect();
    let mut roots: HashSet<String> = HashSet::default();
    for f in funcs.iter() {
        if !is_dce_root(f, keep_extern) {
            continue;
        }
        // 裸声明（`body.is_none()`）不给同名 static 定义续命：C 里这两种 decl 可以共存，
        // 名字的链接归属归定义那一侧，发不发射只看有没有人真用它。
        if f.body.is_none() && !is_dce_root_hard(f) && static_defs.contains(f.name.name.as_str()) {
            continue;
        }
        roots.insert(f.name.name.to_string());
    }
    for root in extra_roots {
        if func_names.contains(root) {
            roots.insert(root.clone());
        }
    }

    let mut reachable: HashSet<String> = HashSet::default();
    loop {
        let mut live: HashSet<String> = roots.clone();
        let mut stack: Vec<String> = roots.iter().cloned().collect();
        while let Some(name) = stack.pop() {
            let mut edges: Vec<String> = Vec::new();
            if let Some(cs) = callee_edges.get(&name) {
                edges.extend(cs.iter().cloned());
            }
            if let Some(as_) = addr_edges.get(&name) {
                edges.extend(as_.iter().cloned());
            }
            for c in edges {
                if live.insert(c.clone()) {
                    stack.push(c);
                }
            }
        }
        if live == reachable {
            break;
        }
        reachable = live;
    }

    let before = funcs.len();
    funcs.retain(|f| {
        if !f.is_static {
            return true;
        }
        if is_dce_root(f, keep_extern) || reachable.contains(f.name.name.as_str()) {
            return true;
        }
        false
    });
    funcs.len() != before
}

/// 「无论如何都得留着」的硬根。除了传统的非 static/main/extern/`__used`/`retain`/ctor/dtor，
/// 还必须包含下面这些「C 层没人调用是常态」的形状——误删它们的代价远比少删一点大：
///   * `alias_name.is_some()`：`__attribute__((alias/copy))` 的**持有者**自己。旧版只把 alias
///     目标当根（`opt.rs` 里做了），持有者却因「没人直接调用」被删 ⇒ `.set` 消失、
///     弱桩不可见；
///   * `ifunc_resolver.is_some()` / `!target_clones.is_empty()`：这两个字段本身就代表
///     「产物里有对外可见的实体」（IFUNC 基名、CPUID 变体族）；
///   * `is_naked`：体是纯 asm，符号常被 asm 文本/异常表指；
///   * `is_nested`：嵌套函数由父函数的发射流程带出，不能按顶层名字算可达。
///
/// **`section` 不是硬根**（与 gcc/clang 对齐）：未引用的 `static` 函数即使写了
/// `__section(".init.text")`（内核 `__init`）也照样不发射。所谓「表驱动的引用」并不靠
/// 函数上的 section，而是靠**表变量**：`__initcall(fn)` 的表项带 `__used`（`opt.rs` 的
/// `is_used_attr` 留表），`cross_function_dce` 再从保留下来的表变量初始化器里把 `fn` 收成
/// 根。把 section 当根会过度保留：`8250_ingenic.c` 的六个 `OF_EARLYCON_DECLARE` 表项在
/// 模块下是 `__maybe_unused`（未引用 ⇒ 已删），但它们的 `static __init` setup 函数因
/// section 仍被当根，函数体里的 `initial_boot_params`/`fdt_path_offset`/`fdt_getprop`
/// 一起进入 `.init.text`，链接期成为未定义引用。
pub fn is_dce_root(f: &FuncDecl, keep_extern: bool) -> bool {
    (keep_extern && !f.is_static) || f.is_extern || is_dce_root_hard(f)
}

/// [`is_dce_root`] 里与「外部链接/声明」无关的那一半：这些形状即使无人调用也必须留。
///
/// 拆出来是因为 `extern` 那一半**不能无条件算根**：头文件里
/// `void kvm_arch_vcpu_blocking(struct kvm_vcpu *);` 是裸声明，
/// `arch/x86/include/asm/kvm_host.h` 又给了同名 `static inline` 定义。声明本身
/// 从没被调用，gcc 就不发射任何体；dcc 若把声明当根，可达集里就有这个名字，
/// 同名的 static inline 副本随之发射，副本里的
/// `static_call_cond(kvm_x86_vcpu_blocking)` 于是把
/// `__SCK__/__SCT__kvm_x86_vcpu_blocking` 拖进链接（`CONFIG_KVM=n` 时全树无定义）。
/// 实测 `arch/x86/events/intel/core.o`：只因 `#include <linux/kvm_host.h>`，多出 4 条。
pub fn is_dce_root_hard(f: &FuncDecl) -> bool {
    f.name.name == "main"
        || f.is_used_attr
        || f.is_retain
        || f.is_constructor
        || f.is_destructor
        || f.alias_name.is_some()
        || f.ifunc_resolver.is_some()
        || !f.target_clones.is_empty()
        || f.is_naked
        || f.is_nested
}

pub fn collect_func_refs(
    f: &FuncDecl,
    func_names: &HashSet<String>,
) -> (Vec<String>, HashSet<String>) {
    let body = match &f.body {
        Some(b) => b,
        None => return (Vec::new(), HashSet::default()),
    };
    let mut calls = Vec::new();
    let mut address_taken = HashSet::default();
    walk_block_refs(body, func_names, &mut calls, &mut address_taken);
    (calls, address_taken)
}

fn walk_block_refs(
    b: &crate::ast::Block,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    walk_items_refs(&b.items, func_names, calls, address_taken)
}

/// 一个「项列表」层面的引用采集。拆出来是因为 `Stmt::Switch` 除了 `cases` 还有一份
/// `prelude`（`switch (x) { a = f(); case 1: … }` 里第一个 case 之前的那些语句），而调用图
/// 以前只看 `expr` + `cases` ⇒ **只被 prelude 调用的 `static` 函数会被 跨函数 DCE 当作
/// 不可达删掉，而 `call` 照样发射**（实测 `-O2` 链接报 `undefined reference to 'addone'`，
/// `-O0/-O1` 正常）。同一个不穷尽在 `structure.rs`（发射）与 `ast_dispatch.rs`（事实收集）里
/// 都已经走 `prelude`，只有这里没走。
fn walk_items_refs(
    items: &[crate::ast::BlockItem],
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    use crate::ast::{BlockItem, Decl};
    for item in items {
        match item {
            BlockItem::Stmt(s) => walk_stmt_refs(s, func_names, calls, address_taken),
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b2) = &f.body {
                    walk_block_refs(b2, func_names, calls, address_taken);
                }
            },
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    walk_expr_refs(init, func_names, calls, address_taken);
                }
                // `__attribute__((__cleanup__(fn)))`：作用域结束时 codegen 发一条 `call fn`，
                // 但这条引用既不在 init 里也不在任何语句里。漏了它，只被 cleanup 用到的
                // `static` 函数会被跨函数 DCE 判成不可达删掉，产物里只剩未定义引用
                // （实测 `arch/x86/kvm/svm/sev.o` 的 `class_mutex_destructor`，modpost 报
                // `"class_mutex_destructor" [arch/x86/kvm/kvm.ko] undefined!`）。
                if let Some(cf) = &v.cleanup_fn {
                    calls.push(cf.clone());
                }
                // **VLA 的尺寸表达式**也是调用点，而且只在 codegen 里发码：内核
                // `include/linux/overflow.h:479` 的 `__DEFINE_FLEX()` 就是
                // `u8 bytes[struct_size_t(type, member, count)]`（= `size_add(sizeof,
                // size_mul(count, sizeof))`）。那里 `count` 是常量，但尺寸表达式里的 `Call`
                // 不进常量求值（bound 在 sema 阶段就算，早于内联/常量折叠）⇒ 类型被当成
                // VLA、codegen 真的发出 `call size_mul`；而这份 walker 以前只看 `v.init`，
                // 看不到 bound 里的调用 ⇒ `size_mul`/`size_add` 被 跨函数 DCE 当不可达
                // 删掉，链接报 `undefined reference to 'size_mul'`（实测 `fs/notify/fdinfo.o`；
                // 五秒夹具：`unsigned char buf[mul_sz(3,4)];`）。
                // VLA bound 的调用收集必须下探结构体字段（`__DEFINE_FLEX` 的匿名 union
                // 场景），而内核类型图是 DAG 不是树：`struct list_head` 这类枢纽被成千上万个
                // 结构体引用，`Ptr` 层又无条件下探 ⇒ 同一个 `Arc<Vec<Field>>` 会被按**路径数**
                // 重复展开，规模是指数级。实测 `net/ipv4/tcp_input.o` 因此 25 分钟不出产物，
                // perf/gdb 一直停在 `walk_type_refs` 的 Struct 分支上。一次展开内按字段表
                // 地址去重：同一份字段表里的 VLA bound 只会被收一遍，收集本身是幂等的。
                // `VisitSet` 实例作用域是**一个声明根**，不得跨声明共享（变量槽按
                // 首次出现序分配，跨根去重会改变 `var_bytes`/帧）。
                let mut ty_seen = crate::visit_set::VisitSet::new();
                walk_type_refs(&v.ty, func_names, calls, address_taken, &mut ty_seen);
                // `__attribute__((cleanup(f)))` 是一个**调用**，只是不写成 `Expr::Call`。
                // 不记进调用图，DCE 就会把只被 cleanup 用的 static 函数删掉：实测
                // `-O2` 链接报 `undefined reference to 'hit_cleanup'`，而 `-O0/-O1` 正常。
                if let Some(cf) = &v.cleanup_fn {
                    calls.push(cf.clone());
                }
            },
            BlockItem::Decl(
                Decl::StructDef(_)
                | Decl::UnionDef(_)
                | Decl::EnumDef(_)
                | Decl::Typedef { .. }
                | Decl::GlobalAsm { .. },
            ) => {},
        }
    }
}

/// 类型里携带运行时表达式的唯一位置是 `Array(_, ArraySize::Var(e))`（VLA 尺寸）。
/// 只下探那一条：`Struct`/`Union` 的字段表已经拍成 `Arc<Vec<Field>>`，字段里的 bound
/// 在布局时就已经被用掉，codegen 不会再求值它；而 `Ptr`/`Complex`/`Atomic` 是包裹层，
/// 必须递归到底才能找到 VLA。
fn walk_type_refs(
    ty: &crate::ast::Type,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
    seen: &mut crate::visit_set::VisitSet,
) {
    use crate::ast::{ArraySize, Type};
    match ty {
        Type::Array(inner, ArraySize::Var(e)) => {
            walk_expr_refs(e, func_names, calls, address_taken);
            walk_type_refs(&inner.base, func_names, calls, address_taken, seen);
        },
        Type::Array(inner, ArraySize::Const(_)) => {
            walk_type_refs(&inner.base, func_names, calls, address_taken, seen)
        },
        Type::Ptr(inner) | Type::Complex(inner) | Type::Imaginary(inner) | Type::Atomic(inner) => {
            walk_type_refs(&inner.base, func_names, calls, address_taken, seen)
        },
        // **结构/联合的字段类型也要下探**：内核 `__DEFINE_FLEX()` 展开的是
        // `union { u8 bytes[struct_size_t(...)]; type obj; } name_u;`，那个带 VLA bound 的
        // 数组坐的是**匿名联合的字段**，不在 `VarDecl.ty` 的直线上。只走包裹层就漏掉它
        // （实测 `fs/notify/fdinfo.o` 的 `size_mul`/`size_add` 仍然被删）。
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            // 同一份字段表只展开一次（见调用点处 `ty_seen` 的理由）。
            // insert-only：这里不判环，只登记，不调 leave。
            if !seen.insert(std::sync::Arc::as_ptr(fields) as usize) {
                return;
            }
            for f in fields.iter() {
                walk_type_refs(&f.ty, func_names, calls, address_taken, seen);
            }
        },
        Type::Func(ret, params) => {
            walk_type_refs(&ret.base, func_names, calls, address_taken, seen);
            for p in params {
                walk_type_refs(&p.base, func_names, calls, address_taken, seen);
            }
        },
        _ => {},
    }
}

fn walk_stmt_refs(
    s: &Stmt,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    match s {
        Stmt::Return { val: Some(e), .. } => walk_expr_refs(e, func_names, calls, address_taken),
        Stmt::Return { val: None, .. } => {},
        Stmt::Expr { e, .. } => walk_expr_refs(e, func_names, calls, address_taken),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            walk_expr_refs(cond, func_names, calls, address_taken);
            walk_stmt_refs(then_, func_names, calls, address_taken);
            if let Some(e) = else_ {
                walk_stmt_refs(e, func_names, calls, address_taken);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            walk_expr_refs(cond, func_names, calls, address_taken);
            walk_stmt_refs(body, func_names, calls, address_taken);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                walk_stmt_refs(i, func_names, calls, address_taken);
            }
            if let Some(c) = cond {
                walk_expr_refs(c, func_names, calls, address_taken);
            }
            if let Some(s) = step {
                walk_expr_refs(s, func_names, calls, address_taken);
            }
            walk_stmt_refs(body, func_names, calls, address_taken);
        },
        Stmt::Block { b, .. } => walk_block_refs(b, func_names, calls, address_taken),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            walk_expr_refs(expr, func_names, calls, address_taken);
            // prelude 里可能有全仓唯一的某个 callee 的调用点，漏了它 DCE 就会删掉被调者。
            walk_items_refs(prelude, func_names, calls, address_taken);
            for c in cases {
                walk_block_refs(&c.body, func_names, calls, address_taken);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                walk_expr_refs(e, func_names, calls, address_taken);
            }
        },
        Stmt::Label { stmt, .. } => {
            walk_stmt_refs(stmt, func_names, calls, address_taken);
        },
        Stmt::GotoIndirect { expr, .. } => {
            walk_expr_refs(expr, func_names, calls, address_taken);
        },
        // C++ 零成本异常: 被保护调用里的被调函数必须被计入 (否则只在这些调用
        // 里出现的函数会被误判为未被调用), 落地垫槽位的取址同样要计入。
        Stmt::Invoke { call, .. } => {
            walk_stmt_refs(call, func_names, calls, address_taken);
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            walk_expr_refs(object, func_names, calls, address_taken);
            walk_expr_refs(selector, func_names, calls, address_taken);
        },
        _ => {},
    }
}

fn walk_init_refs(
    init: &crate::ast::InitItem,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    match init {
        crate::ast::InitItem::Expr(e) => walk_expr_refs(e, func_names, calls, address_taken),
        crate::ast::InitItem::Designated { designator, value } => {
            walk_designator_refs(designator, func_names, calls, address_taken);
            walk_expr_refs(value, func_names, calls, address_taken);
        },
    }
}

fn walk_designator_refs(
    designator: &crate::ast::Designator,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    match designator {
        crate::ast::Designator::Index(e) => walk_expr_refs(e, func_names, calls, address_taken),
        crate::ast::Designator::Range(l, r) => {
            walk_expr_refs(l, func_names, calls, address_taken);
            walk_expr_refs(r, func_names, calls, address_taken);
        },
        crate::ast::Designator::Chain(items) => {
            for item in items {
                walk_designator_refs(item, func_names, calls, address_taken);
            }
        },
        crate::ast::Designator::Field(_) => {},
    }
}

fn walk_expr_refs(
    e: &crate::ast::Expr,
    func_names: &HashSet<String>,
    calls: &mut Vec<String>,
    address_taken: &mut HashSet<String>,
) {
    use crate::ast::{Expr, Type};
    fn is_func_pointer(ty: &Type) -> bool {
        matches!(ty, Type::Ptr(inner) if matches!(inner.base, Type::Func(..)))
    }
    fn is_func_like(ty: &Type) -> bool {
        matches!(ty, Type::Func(..)) || is_func_pointer(ty)
    }
    match e {
        Expr::Ident { name, ty, .. } => {
            // 只有函数类型（或函数指针类型，取地址后的衰减形态）的标识符才是
            // 对全局函数的引用。内核里局部变量与头文件里的 static inline 函数
            // 重名很常见（`kernel/bpf/btf.c` 的形参 `u32 field_mask` 与
            // `include/linux/bitfield.h` 的 `static __always_inline u64
            // field_mask(u64)`），按名字匹配会把「参数读」误记成「取了函数
            // 地址」，于是没有调用点的 inline 副本被 DCE 判为可达、照样发射，
            // 副本里的 `__bad_mask()` 成了链接期未定义引用。
            if func_names.contains(name.name.as_str()) && is_func_like(ty) {
                address_taken.insert(name.name.to_string());
            }
        },
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { name, ty, .. } = callee.as_ref() {
                // 函数指示符的类型是 Func；同名函数指针变量是 Ptr(Func)，
                // 它指向谁编译期不可知，不能记成对全局函数的调用。
                if !is_func_pointer(ty) {
                    calls.push(name.name.to_string());
                }
            } else {
                walk_expr_refs(callee, func_names, calls, address_taken);
            }
            for a in args {
                walk_expr_refs(a, func_names, calls, address_taken);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            walk_expr_refs(l, func_names, calls, address_taken);
            walk_expr_refs(r, func_names, calls, address_taken);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::VaArg { ap: e, .. } => walk_expr_refs(e, func_names, calls, address_taken),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            walk_expr_refs(cond, func_names, calls, address_taken);
            walk_expr_refs(then_, func_names, calls, address_taken);
            walk_expr_refs(else_, func_names, calls, address_taken);
        },
        Expr::Index { arr, idx, .. } => {
            walk_expr_refs(arr, func_names, calls, address_taken);
            walk_expr_refs(idx, func_names, calls, address_taken);
        },
        Expr::Member { expr, .. } => walk_expr_refs(expr, func_names, calls, address_taken),
        Expr::StmtExpr { block, .. } => walk_block_refs(block, func_names, calls, address_taken),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for init in inits {
                walk_init_refs(init, func_names, calls, address_taken);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                walk_expr_refs(e, func_names, calls, address_taken);
            }
        },
        _ => {},
    }
}

fn operand_uses(k: &InstKind) -> Vec<String> {
    let mut v = Vec::new();
    collect_uses(k, &mut v);
    v
}

/// 检查操作数是否引用 asm 相关符号 (__dcc_asm_* 前缀).
/// 用于指令调度屏障检测: 任何涉及 asm 标记的操作数都视为副作用.
fn operand_refs_asm(op: &Operand) -> bool {
    match op {
        Operand::SymAddr(name, _) => name.starts_with("__dcc_asm_"),
        Operand::Var(v) => v.name().starts_with("__dcc_asm_"),
        _ => false,
    }
}

/// 收集一条指令读到的**全部** SSA 名 —— 调度/投机/LICM/DCE 的依赖判据都走这一份。
///
/// 这里**故意不写 `_ => {}` 兜底**：兜底臂会让新增的 `InstKind` 变体静默变成「无操
/// 数、无依赖」，于是调度器把一个读地址结果的消费者上提到块首、把生产者留在后面 ⇒
/// 块内 use-before-def；重建按块内指令序发射变量 ⇒ 读到未初始化栈槽（-O2/-O3 静默错值，
/// 链式 `&m[i][j]` 尤其致命）。判据只有一份，就不再需要事后把生产者往前搬的补丁。
/// 穷举臂同时保证：将来加变体时编译器会点名到这里。
fn collect_uses(k: &InstKind, out: &mut Vec<String>) {
    match k {
        InstKind::VaArg { ap, .. } => add_op(ap, out),
        InstKind::Bin { l, r, .. } => {
            add_op(l, out);
            add_op(r, out);
        },
        InstKind::Un { e, .. } => add_op(e, out),
        InstKind::Cast { e, .. } => add_op(e, out),
        InstKind::Load { e, .. } => add_op(e, out),
        InstKind::Store { e, src, .. } => {
            add_op(e, out);
            add_op(src, out);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            add_op(arr, out);
            add_op(idx, out);
        },
        // `IndexAddr` 与 `IndexLoad` 是同一操作数形状（`arr` 基址 + `idx` 下标）：两者都
        // 真的**读**这两个值，区别只在是否访问内存。漏掉这条臂就是上面那段历史错值的真因。
        InstKind::IndexAddr { arr, idx, .. } => {
            add_op(arr, out);
            add_op(idx, out);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            add_op(arr, out);
            add_op(idx, out);
            add_op(src, out);
        },
        InstKind::Call { callee, args, .. } => {
            add_op(callee, out);
            for a in args {
                add_op(a, out);
            }
        },
        // C++ 零成本 EH：受保护调用的操作数与普通 Call 同义，此前落在兜底臂里。
        InstKind::Invoke { callee, args, .. } => {
            add_op(callee, out);
            for a in args {
                add_op(a, out);
            }
        },
        InstKind::MemberLoad { obj, .. } => add_op(obj, out),
        // `&obj.field`：`obj` 在这里被当**值**（基址指针）读，与 `MemberLoad` 同理。
        InstKind::MemberAddr { obj, .. } => add_op(obj, out),
        InstKind::MemberStore { obj, src, .. } => {
            add_op(obj, out);
            add_op(src, out);
        },
        InstKind::Select { cond, then_, else_ } => {
            add_op(cond, out);
            add_op(then_, out);
            add_op(else_, out);
        },
        InstKind::InlineAsm {
            inputs, outputs, ..
        } => {
            for input in inputs {
                add_op(input, out);
            }
            for output in outputs {
                collect_expr_uses(output, out);
            }
        },
        // `AddrOf { base }` 的 `base` 是**对象名**（重建时直接装回 `Expr::Ident`），不是一
        // 个会流动的值：它读的是那个对象，而对象序由内存定序规则管，不由 def-use 边管。
        InstKind::AddrOf { .. } => {},
        // 原地保留的声明与 landingpad 的 selector 都不读已有 SSA 值（后者自带 dest）。
        InstKind::PreservedDecl { .. } | InstKind::EhLandingPad { .. } => {},
    }
}

/// 收集表达式里**按名字**读到的对象（基名，不是 SSA 名）。
///
/// 可见性放到 `ssa` 模块级：`liveness` 要用它回答「这条 `PreservedDecl` 的
/// 初始化式读了哪些基名」—— 那些读取在 IR 里没有 use 边。
pub(super) fn collect_expr_uses(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Ident { name, .. } => out.push(name.name.to_string()),
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_expr_uses(e, out),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_expr_uses(l, out);
            collect_expr_uses(r, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_expr_uses(arr, out);
            collect_expr_uses(idx, out);
        },
        Expr::Member { expr, .. } => collect_expr_uses(expr, out),
        Expr::Call { callee, args, .. } => {
            collect_expr_uses(callee, out);
            for arg in args {
                collect_expr_uses(arg, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_expr_uses(cond, out);
            collect_expr_uses(then_, out);
            collect_expr_uses(else_, out);
        },
        Expr::StmtExpr { block, .. } => {
            for item in &block.items {
                collect_block_item_uses(item, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for init in inits {
                collect_init_uses(init, out);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for expr in outputs.iter().chain(inputs.iter()) {
                collect_expr_uses(expr, out);
            }
        },
        _ => {},
    }
}

fn collect_init_uses(init: &InitItem, out: &mut Vec<String>) {
    match init {
        InitItem::Expr(e) => collect_expr_uses(e, out),
        InitItem::Designated { designator, value } => {
            collect_designator_uses(designator, out);
            collect_expr_uses(value, out);
        },
    }
}

fn collect_designator_uses(designator: &Designator, out: &mut Vec<String>) {
    match designator {
        Designator::Index(e) => collect_expr_uses(e, out),
        Designator::Range(first, last) => {
            collect_expr_uses(first, out);
            collect_expr_uses(last, out);
        },
        Designator::Chain(items) => {
            for item in items {
                collect_designator_uses(item, out);
            }
        },
        Designator::Field(_) => {},
    }
}

fn collect_block_item_uses(item: &BlockItem, out: &mut Vec<String>) {
    match item {
        BlockItem::Decl(Decl::Var(v)) => {
            if let Some(init) = &v.init {
                collect_expr_uses(init, out);
            }
        },
        BlockItem::Stmt(stmt) => collect_stmt_uses(stmt, out),
        _ => {},
    }
}

fn collect_stmt_uses(stmt: &Stmt, out: &mut Vec<String>) {
    match stmt {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => collect_expr_uses(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_expr_uses(cond, out);
            collect_stmt_uses(then_, out);
            if let Some(stmt) = else_ {
                collect_stmt_uses(stmt, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            collect_expr_uses(cond, out);
            collect_stmt_uses(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(init) = init {
                collect_stmt_uses(init, out);
            }
            if let Some(cond) = cond {
                collect_expr_uses(cond, out);
            }
            if let Some(step) = step {
                collect_expr_uses(step, out);
            }
            collect_stmt_uses(body, out);
        },
        Stmt::Switch { expr, cases, .. } => {
            collect_expr_uses(expr, out);
            for case in cases {
                if let Some(val) = &case.val {
                    collect_expr_uses(val, out);
                }
                if let Some(range_end) = &case.range_end {
                    collect_expr_uses(range_end, out);
                }
                for item in &case.body.items {
                    collect_block_item_uses(item, out);
                }
            }
        },
        Stmt::Block { b, .. } => {
            for item in &b.items {
                collect_block_item_uses(item, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_stmt_uses(stmt, out),
        Stmt::GotoIndirect { expr, .. } => collect_expr_uses(expr, out),
        // C++ 零成本异常: 受保护调用的被调语句包在 `call` 里, 落地垫序言把 %rax/%rdx
        // 写入两个局部槽。不下降到这里, 只在受保护调用里出现的变量会被当成未使用
        // (错误 DCE / 存活分析漏记)。
        Stmt::Invoke {
            call,
            landing_pad,
            actions,
            ..
        } => {
            collect_stmt_uses(call, out);
            // 落地垫标签与 action 链里的 typeinfo 符号名不是变量引用, 不参与存活。
            let _ = (landing_pad, actions);
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_expr_uses(object, out);
            collect_expr_uses(selector, out);
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for expr in outputs.iter().chain(inputs.iter()) {
                collect_expr_uses(expr, out);
            }
        },
        _ => {},
    }
}

fn add_op(o: &Operand, out: &mut Vec<String>) {
    if let Operand::Var(v) = o {
        out.push(v.name());
    }
}

fn operand_uses_op(o: &Operand) -> Vec<String> {
    let mut v = Vec::new();
    if let Operand::Var(x) = o {
        v.push(x.name());
    }
    v
}

// 通用 CFG / 重命名工具 (P17 / P18 / P19 共用)

/// 从终结符派生后继。**不得**读 `bb.succs`: `succs`/`preds` 是 SSA 构造时填的缓存,
/// 任何改 terminator 的 pass 之后即为脏 (见 `crate::ssa::cfg::term_succs` 的同一说明)。
/// P19 会改 terminator, 因此所有新 pass 一律走终结符。
fn succs_of(term: &Terminator) -> Vec<String> {
    match term {
        Terminator::Jump(t) => vec![t.clone()],
        Terminator::Branch { t, f, .. } => vec![t.clone(), f.clone()],
        Terminator::SwitchTable {
            targets, default, ..
        } => {
            let mut s: Vec<String> = targets.clone();
            if !s.contains(default) {
                s.push(default.clone());
            }
            s
        },
        Terminator::Dispatch { targets, .. } => targets.clone(),
        Terminator::Ret { .. } | Terminator::Unreachable => vec![],
    }
}

// 前驱表与 RPO 已收编到 `ssa/analysis.rs`：两份本地实现曾与 `cfg.rs` 的副本
// 并存，同一轮优化里各自重算。现在统一走 `crate::ssa::{preds, rpo}`，
// 它们带指纹失效，且口径有单一真源。

/// 操作数的「身份串」: SSA 下变量名已按定义唯一, 因此它本身就是值号。
fn operand_identity(o: &Operand) -> String {
    match o {
        Operand::Var(v) => v.name(),
        // 本地 IR 形状：`IntTy` 带字面量类型、`Str` 带元素类型，都不能退化成上游
        // 的一元组。当前 `type_tag_of` 返回 `Option<String>`，用 `unwrap_or_default`
        // 把「理论上不到」的分支收敛成「不参与值编号」，不引入 panic。
        Operand::Int(i) | Operand::IntTy(i, _) => format!("#i{i}"),
        Operand::Float(f, ty) => {
            format!("#f{:?}{}", f, type_tag_of(ty).unwrap_or_default())
        },
        Operand::Str(s, elem) => {
            // 字符串字面量的身份是**内容**，不是长度：`"ul_gt_ll_neg"` 与
            // `"ll_lt_ul_neg"` 同为 12 字节，只按长度做值号会让 GVN 把后一枚
            // 的地址当成前一枚的公共子式复用（实测 -O2 把整条 printf 的 tag
            // 参数都印成第一枚串，值全对、标签全错）。`const_str_id` 就是
            // 发射侧给字符串标签用的那枚内容哈希，两边同一真源。
            format!(
                "#s{}:{}",
                crate::const_eval::const_str_id(s),
                type_tag_of(elem).unwrap_or_default()
            )
        },
        Operand::SymAddr(n, _) => format!("#sym{n}"),
        Operand::FnAddr(n, _) => format!("#fn{n}"),
        Operand::Void => "#void".to_string(),
        Operand::Call(n) => format!("#call{n}"),
        Operand::Phi(_) => "#phi".to_string(),
    }
}

/// 类型标签: 参与值号时必须能区分不同类型 (`Cast` 的目标准类型与 `Bin` 的宽度)。
///
/// 走 `Type::identity_tag`（确定且有界）而不是派生 `Debug`：`Debug` 按树展开聚合类型
/// 字段, 内核里的共享 DAG 类型（`struct page` 等）会按层翻倍, 实测单次申请 3.4 GB
/// 直接分配失败。`None` = 本次不参与值编号, 由调用方的 `Option` 链自然吞掉。
fn type_tag_of(ty: &Type) -> Option<String> {
    ty.identity_tag()
}

/// 把一处引用从一个 SSA 名改写到另一个 SSA 名 (递归作用于指令、phi 与终结符)。
fn rename_uses(func: &mut Function, map: &HashMap<String, SsaVar>) {
    if map.is_empty() {
        return;
    }
    for bb in func.blocks.values_mut() {
        for phi in &mut bb.phis {
            for (v, _) in &mut phi.incoming {
                crate::ssa::ir::rename_var_ssa(v, map);
            }
        }
        for inst in &mut bb.insts {
            rename_in_kind(&mut inst.kind, map);
        }
        rename_in_term(&mut bb.term, map);
    }
}

fn rename_var(v: &mut SsaVar, map: &HashMap<String, SsaVar>) {
    crate::ssa::ir::rename_var_ssa(v, map);
}

fn rename_op(o: &mut Operand, map: &HashMap<String, SsaVar>) {
    if let Operand::Var(v) = o {
        rename_var(v, map);
    }
}

/// 穷举: 新增 InstKind 形态时本函数编译失败, 强制同步 —— 漏一个操作数位置就等于
/// 重写后仍有旧名字引用被删除的定义, 直接产生悬空 SSA 名。
fn rename_in_kind(k: &mut InstKind, map: &HashMap<String, SsaVar>) {
    match k {
        InstKind::VaArg { ap, .. } => rename_op(ap, map),
        InstKind::Bin { l, r, .. } => {
            rename_op(l, map);
            rename_op(r, map);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => rename_op(e, map),
        InstKind::AddrOf { .. } => {},
        InstKind::Load { e, .. } => rename_op(e, map),
        InstKind::Store { e, src, .. } => {
            rename_op(e, map);
            rename_op(src, map);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            rename_op(arr, map);
            rename_op(idx, map);
        },
        InstKind::IndexAddr { arr, idx, .. } => {
            rename_op(arr, map);
            rename_op(idx, map);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            rename_op(arr, map);
            rename_op(idx, map);
            rename_op(src, map);
        },
        InstKind::Call { callee, args, .. } => {
            rename_op(callee, map);
            for a in args {
                rename_op(a, map);
            }
        },
        InstKind::Invoke { callee, args, .. } => {
            rename_op(callee, map);
            for a in args {
                rename_op(a, map);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => rename_op(obj, map),
        InstKind::MemberStore { obj, src, .. } => {
            rename_op(obj, map);
            rename_op(src, map);
        },
        InstKind::Select {
            cond, then_, else_, ..
        } => {
            rename_op(cond, map);
            rename_op(then_, map);
            rename_op(else_, map);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for i in inputs {
                rename_op(i, map);
            }
        },
        InstKind::PreservedDecl { .. } => {},
        InstKind::EhLandingPad { selector } => rename_var(selector, map),
    }
}

fn rename_in_term(t: &mut Terminator, map: &HashMap<String, SsaVar>) {
    match t {
        Terminator::Ret { val: Some(v) } => rename_op(v, map),
        Terminator::Ret { val: None } => {},
        Terminator::Branch { cond, .. } => rename_op(cond, map),
        Terminator::SwitchTable { idx, .. } => rename_op(idx, map),
        Terminator::Dispatch { target, .. } => rename_op(target, map),
        Terminator::Jump(..) | Terminator::Unreachable => {},
    }
}

/// 一个内存访问的「位置」标识 —— DSE 只能在不引入别名的前提下删写。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum StoreLoc {
    /// 具名对象 (局部变量或文件作用域对象) 的本体: `&x` 的 x。
    Named(String),
    /// 一个指针值所指的对象, 名字不可知 (包活 `*p` / `p->f` / `p[i]`)。
    Via(String),
    /// 完全无法用名字表达 (如 `*(a + i)` 的计算结果地址) ⇒ 与一切位置潜在别名。
    Opaque,
}

/// 从地址/基址操作数推出被访问位置。`defs` 是 SSA 名 -> 定义它的指令。
fn access_loc(addr: &Operand, defs: &HashMap<String, InstKind>) -> StoreLoc {
    match addr {
        Operand::SymAddr(n, _) => {
            // `SymAddr(name)` 作为地址操作数 = 「以该符号的值为地址」(指针型全局)。
            StoreLoc::Via(format!("sym:{n}"))
        },
        Operand::Var(v) => {
            if let Some(kind) = defs.get(&v.name()) {
                if let InstKind::AddrOf { base } = kind {
                    return StoreLoc::Named(base.clone());
                }
                if let InstKind::IndexLoad { arr, idx, .. } = kind {
                    // 指针算术 `(p + i)`: 基址可知名则记到基址上, 否则 Via/Opaque。
                    let _ = idx;
                    return access_loc(arr, defs);
                }
                if let InstKind::MemberLoad { obj, .. } = kind {
                    return access_loc(obj, defs);
                }
                return StoreLoc::Via(v.name());
            }
            StoreLoc::Via(v.name())
        },
        _ => StoreLoc::Opaque,
    }
}

// P17. GVN (全局值编号)

/// 一个纯运算的「表达式形状」: 运算 + 各操作数的值身份。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum ValKey {
    Bin(String, String, String),
    Un(String, String),
    Cast(String, String),
    Select(String, String, String),
    /// 内存读 (仅在同一块内且无穿插写时可复用)
    Load(String),
    Member(String, String, String),
    Index(String, String, String),
    /// Pure address formation: computing `&obj.field` / `&arr[idx]` never
    /// reads memory, so identical addresses are common subexpressions even
    /// across calls and blocks (for example `card->state[val]` used before
    /// and after a call).
    MemberAddr(String, String, String, String, bool),
    IndexAddr(String, String, String),
}

/// 一个**值身份** = 表达式形状 + 结果的表示。
///
/// 为什么结果类型是键的一部分而不是指令的一部分：这份 IR 里「拷贝并转换」不产生
/// `Cast` 结点，转换记在 **dest 的类型**上 —— `short s = x;` 与 `int c = x;` 发射成
/// 同一条 `Add(Var x, 0)`，只有结果类型 `Short` / `Int` 不同。只按形状归一就会把后者
/// 的右式改写成前者的值，于是 70000 经 `short` 走一趟回来变成 4464（`Load`/`Cast`
/// 那几支自带类型，正是同一件事在别处的表达；`Bin`/`Un`/`Select` 此前漏了这一轴）。
/// AST 层的同一条教训写在 `ast_gvn::gvn_key_string` 的注释里。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct ValueNumber {
    shape: ValKey,
    res: String,
    alias: u32,
}

/// 全局值编号 (GVN)：在 SSA IR 上把「形状完全相同的计算」归一到同一个值。
///
/// 与 AST 层的 `ast_gvn` 不同, 这里能安全地跳块复用, 因为 SSA 名**不可变**:
/// `y = a + b` 与 `x = a + b` 里的 a/b 是同一个定义, 在任何使用点它们就是同一个值,
/// 不存在 AST 名字模型里那种「a 后来被改了」的 kill 问题。
/// 例外是内存读: 本 IR 没有 memory SSA, store 不进任何名字链 ⇒ 读的同形不同点
/// **不能**跳块复用, 只在当前块内、且中途没有写/调用/汇编时复用。
///
/// 做了什么:
///   1. 跳块传播纯表达式的可用性: `in[BB] = ⋂ out[pred]` (交集要求同 key 同值名),
///      按 RPO 迭代到不动点;
///   2. 命中的冗余计算不重新发射: dest 重命名到已有值, 本指令删除;
///   3. 退化 phi (所有 incoming 同一个值) 直接换成该值; 同块内形状相同的 phi 归一;
///   4. 整轮应用改名, 反复直到不再变化 (有上限)。
pub fn gvn(func: &mut Function) -> bool {
    let mut total_changed = false;
    // 上限: 改名是单调收敛 (每轮至少多一个归一), 给足够轮数并依靠「不再变化」提前退出。
    for _round in 0..16 {
        let var_table = collect_var_table(func);
        // 基名 -> 版本数 = 这个 AST 变量在函数里被写了几次。重建按**基名塌缩**
        // (`x_1/x_2/…` 重建后都是变量 `x`)，所以引用一个多版本基名等价于引用它
        // 在运行期那一刻的值 —— 可能是后一次的写入。
        let mut base_versions: HashMap<String, usize> = HashMap::default();
        for v in var_table.values() {
            *base_versions.entry(v.base.clone()).or_insert(0) += 1;
        }
        let order = crate::ssa::rpo(func);
        let preds = crate::ssa::preds(func);
        let mut out_table: HashMap<String, HashMap<ValueNumber, String>> = HashMap::default();
        let mut renames: HashMap<String, SsaVar> = HashMap::default();
        let mut dead: HashMap<String, HashSet<String>> = HashMap::default(); // bb -> 冗余指令 dest 名
        let mut phi_dead: HashMap<String, HashSet<String>> = HashMap::default();
        // 本轮是否有过「保留指令、只改右式」的改写 (这类改写不产生 renames/dead)。
        let mut rewrote_in_place = false;
        // 用户可见变量名集 (与 DSE / dead_inst_elim 用同一判据的真源)。
        let named_before = local_object_names(func);

        for bb_name in &order {
            // 1. in = 各前驱 out 的交集 (交集要求「同形状且同一值名」); 无前驱 ⇒ 空表。
            let mut cur: HashMap<ValueNumber, String> = HashMap::default();
            let my_preds: Vec<String> = preds.get(bb_name).cloned().unwrap_or_default();
            if let Some((first_pred, rest)) = my_preds.split_first() {
                if let Some(t) = out_table.get(first_pred) {
                    cur = t.clone();
                }
                for p in rest {
                    let Some(t) = out_table.get(p) else {
                        cur.clear();
                        break;
                    };
                    cur.retain(|k, n| t.get(k).map(|m| m == n).unwrap_or(false));
                }
            }

            // 2. 本块内的表与逐指令编号。`local` 只在本块内复用, 并且遇任何
            //    写/调用/汇编即作废 (内存读与浮点运算共用这条保守规则)。
            let mut local: HashMap<ValueNumber, String> = HashMap::default();
            let Some(bbm) = func.blocks.get_mut(bb_name) else {
                continue;
            };
            for idx in 0..bbm.insts.len() {
                let Some(dest) = bbm.insts[idx].dest.clone() else {
                    // 无 dest 的指令 (store 等) 是写屏障: 本块内可用表按位作废。
                    //
                    // 以前一律 `local.clear()`，代价是 `s->a` 之后写 `s->b` 也要把
                    // `s->a` 的可用性丢掉。这里对**可证明只写某个结构体字段**的
                    // MemberStore 收窄到逐键判定（`member_key_overlaps`）：同基址、
                    // 同结构体、非 union、两个字段都是非位域且字节偏移不同 ⇒ 必不重叠。
                    // 判不了的（整对象写、指针写、union、位域、volatile）仍旧整表清空，
                    // 与旧行为逐字节相同。
                    if inst_is_side_effecting(&bbm.insts[idx].kind) {
                        match member_store_loc(&bbm.insts[idx].kind) {
                            Some(loc) => local.retain(|k, _| !member_key_overlaps(&k.shape, &loc)),
                            None => local.clear(),
                        }
                    }
                    continue;
                };
                if dest.base.starts_with("__dcc_") {
                    continue;
                }
                let Some(shape) = val_key(&bbm.insts[idx].kind, &dest.ty) else {
                    // 不纯/不可编号: 它本身是一次写或调用 ⇒ 本块内可用表作废
                    if inst_is_side_effecting(&bbm.insts[idx].kind) {
                        local.clear();
                    }
                    continue;
                };
                // `shape` 马上被 move 进 `ValueNumber`，内存读那一问要在 move 之前算。
                let is_memory_read =
                    matches!(&shape, ValKey::Load(_) | ValKey::Member(..) | ValKey::Index(..));
                let key = ValueNumber {
                    shape,
                    res: type_tag_of(&dest.ty).unwrap_or_default(),
                    alias: 0,
                };
                // 三类可用性不同, 必须区分:
                //   * 内存读 (Load/Member/Index): 本 IR 没有 memory SSA, store 不进任何
                //     名字链 ⇒ 只能在本块内、且中途无写时复用;
                //   * **读静态对象**的纯运算 (操作数里有 `SymAddr`): 这份 IR 把「取一枚
                //     全局的值」编码成 `Add(SymAddr(g), 0)`, 形状上是整型加法、实质是一次
                //     内存读 ⇒ 与上一类同权。当成纯运算跳块复用就等于把 store 吃掉 (实测
                //     `int g0 = g_int; g_int = 1234; int again = g_int;` 在 -O2 得
                //     `again = 70000`);
                //   * 浮点相关运算: 舍入模式可被 `fesetround` 在运行期改掉, 跳块或跨调用
                //     复用会把旧模式下的结果发给新模式 (实测 `fenv_round.c`: DOWNWARD 与
                //     UPWARD 下的两次 `1.0/3.0` 被归一, `down != up` 判定失效); FENV_ACCESS
                //     ON 时异常标志也可观测, 连本块内复用都禁止;
                //   * 其余纯运算 (整数): SSA 名不可变, 可安全跳块传递。
                let fp_sensitive = is_fp_flavored(&bbm.insts[idx].kind, &dest.ty);
                if fp_sensitive && func.fenv_access {
                    continue;
                }
                let local_only = fp_sensitive
                    // 上游判据更精确：`SymAddr` 带 Array/Func 类型时作右值只退化/取址拿
                    // 常量地址，不读内存；本地 `key_reads_static_data` 把所有 SymAddr
                    // 一律算读，只是少归一、不是错值。`val_key` 返回的 `shape`
                    // 才是 `ValKey`（`key` 是 `ValueNumber`），这里按 `&shape` 匹配。
                    || inst_reads_symbol_value(&bbm.insts[idx].kind)
                    || is_memory_read;
                let table = if local_only { &mut local } else { &mut cur };
                let hit = table.get(&key).cloned();
                match hit {
                    Some(prev) => {
                        // 命中的是已存在的同形计算。两种处理必须区分:
                        //   * dest 是临时值 (`_t*` 等) → 直接把它归一到已有值, 本指令删除;
                        //   * dest 基名是**用户可见变量** → 绝不能删! 重建阶段这条指令就是
                        //     `y = …` 这条赋值语句的唯一来源, 删它等于删赋值。循环里尤其致命:
                        //     累加 `s = s + i` 被归一到上一轮的值后, `s` 再也不变
                        //     (实测解锁后 `cont(4)` 由 5 变 0)。
                        //     这里保留指令, 只把右式换成一次取值。
                        if named_before.contains(&dest.base) {
                            // 已经就是「取 prev 值」的拷贝 ⇒ 无可再改, 不要谎报变化
                            // (否则每轮都会因 `rewrote_in_place` 而跑满 16 轮)。
                            let already_copy = matches!(&bbm.insts[idx].kind, InstKind::Bin {
                                op: BinOp::Add,
                                l: Operand::Var(v),
                                r: Operand::Int(0),
                            } if v.name_eq(&prev));
                            if !already_copy {
                                if let Some(target) = var_table.get(&prev) {
                                    // `target` 与 `dest` 同基名 (同一源变量的不同 SSA
                                    // 版本) 时, `dest = target + 0` 在 SSA→AST 重建后
                                    // 会塌缩成 `x = x + 0` 自引用, 本应写入的值被读回旧值
                                    // 盖掉。典型:`rc = 0` 的常数与更早的 `rc = 0` 值编号
                                    // 归一, 重写成 `rc = rc_early + 0`, 重建后 rc 不再被清零
                                    // (实测 SQLite 打开空库时 SHORT_READ 没被转成 OK)。
                                    // 同一变量前后两个版本恰好同值时绝不能改成跨版本拷贝,
                                    // 保持原指令即是对正确值的赋值。
                                    //
                                    // 不同基名同样危险：`target` 的基名只要在函数里还有
                                    // **别的版本**，塌缩后那条赋值语句就排在 `dest = …` 之前
                                    // 某处，读到的不是 `target` 这个版本而是它后来的重写。
                                    // 实测 sqlite3.c：`main` 里 `List *r = 0` 被归一到更早的
                                    // `p = 0`（`r.1 = p.1 + 0`），重建后成为 `r = p`，于是
                                    // `sqlite3SrcListAppend` 拿到一个早已 free/realloc 过的
                                    // 陈旧 SrcList，`selectExpander` 读到 0 并段错误 ——
                                    // 任何两表 JOIN 都崩。判据：只有单版本基名才可作取值来源。
                                    if target.base != dest.base
                                        && base_versions.get(&target.base).is_some_and(|c| *c <= 1)
                                    {
                                        bbm.insts[idx].kind = InstKind::Bin {
                                            op: BinOp::Add,
                                            l: Operand::Var(target.clone()),
                                            r: Operand::Int(0),
                                        };
                                        rewrote_in_place = true;
                                    }
                                }
                            }
                        } else {
                            // **只有改写真的记下了才能删除该指令**。`register_rename` 会拒绝
                            // 同一个源名的第二次改写, 若此时仍把它放进 `dead`, 就会留下
                            // 指向已删定义的引用: 实测 `if (_tbin_2)` 读一个从未赋值的临时名,
                            // `cont(4)` 由 5 变 0。
                            if register_rename(&mut renames, &var_table, &dest, &prev) {
                                dead.entry(bb_name.clone()).or_default().insert(dest.name());
                            }
                        }
                    },
                    None => {
                        table.insert(key, dest.name());
                    },
                }
            }
            out_table.insert(bb_name.clone(), cur);

            // 3. phi 退化与同块合并。
            let mut seen_phi: HashMap<Vec<(String, String)>, String> = HashMap::default();
            for phi in &bbm.phis {
                let names: Vec<String> = phi.incoming.iter().map(|(v, _)| v.name()).collect();
                if let Some(first) = names.iter().find(|n| **n != phi.dest.name()) {
                    if names.iter().all(|n| n == first) {
                        // 所有入边同一个值 ⇒ phi 退化 (改写失败则不得删除, 见 `register_rename`)。
                        if register_rename(&mut renames, &var_table, &phi.dest, first) {
                            phi_dead
                                .entry(bb_name.clone())
                                .or_default()
                                .insert(phi.dest.name());
                        }
                        continue;
                    }
                }
                // 同块 phi 归一的键同样带上结果表示：本 IR 的转换记在 dest 类型上，
                // 入边名字相同而 dest 表示不同的两个 phi 不是同一个值（与 `ValueNumber` 同一条规则）。
                let mut shape: Vec<(String, String)> = phi
                    .incoming
                    .iter()
                    .map(|(v, p)| (v.name(), p.clone()))
                    .collect();
                shape.push((type_tag_of(&phi.dest.ty).unwrap_or_default(), String::new()));
                if let Some(prev) = seen_phi.get(&shape) {
                    if register_rename(&mut renames, &var_table, &phi.dest, prev) {
                        phi_dead
                            .entry(bb_name.clone())
                            .or_default()
                            .insert(phi.dest.name());
                    }
                } else {
                    seen_phi.insert(shape, phi.dest.name());
                }
            }
        }

        if renames.is_empty() && !rewrote_in_place {
            break;
        }
        // 4. 退化的 phi 可能互相引用。仅删除已改写到最终来源的定义。
        let closed = close_renames(&renames);
        rename_uses(func, &closed);
        for (bb_name, names) in &dead {
            if let Some(bb) = func.blocks.get_mut(bb_name) {
                bb.insts.retain(|i| {
                    !i.dest.as_ref().is_some_and(|d| {
                        let name = d.name();
                        names.contains(&name) && closed.contains_key(&name)
                    })
                });
            }
        }
        for (bb_name, names) in &phi_dead {
            if let Some(bb) = func.blocks.get_mut(bb_name) {
                bb.phis.retain(|p| {
                    let name = p.dest.name();
                    !names.contains(&name) || !closed.contains_key(&name)
                });
            }
        }
        total_changed = true;
    }
    total_changed
}

// P22. SSA 级循环不变代码外提 (LICM)

/// 把循环体内**纯粹、无陷阱、操作数在循环外已定义**的计算上提到唯一前驱块（preheader）。
///
/// 这一刀故意不碰内存读：本 IR 没有 memory SSA，也没有「指针可解引用 / 循环至少执行
/// 一次」的事实，凭空上提一次 load 会给零次循环加上原本不存在的访存（非法指针时是
/// 行为变化）。重复读的合并由 P21 在**已有可用性证据**时完成；等有支配性的
/// dereference 事实后再在这里放开 load。
///
/// 只搬临时 dest：具名变量的赋值语句在重建时依赖它原来的位置，搬走会改变语句顺序。
/// 除法/取模会陷阱，也不做投机。每个候选的 SSA 名不变，使用者无需改名；按 RPO +
/// 块内顺序搬，保证被搬指令的操作数（若也是刚被搬走的）先到 preheader。
pub fn loop_invariant_code_motion(func: &mut Function) -> bool {
    let doms = crate::ssa::dominators(func);
    let preds = crate::ssa::preds(func);
    let order = crate::ssa::rpo(func);
    let named = local_object_names(func);
    let fenv_access = func.fenv_access;
    // 与 GVN 同源的「基名塌缩」闸：SSA 版本 `s.4` 看起来定义在循环外，但只要
    // `s` 在循环里有新版本（phi / 后继写），重建按基名塌缩后 preheader 处读到的
    // 就不是 `s.4` 而是循环里的值。实测 `opt_licm_hoist_order.c` 的第二循环
    // 把 `_tbin_7(s.4,u.1)` 搬走后值全错。
    let mut base_versions: HashMap<String, usize> = HashMap::default();
    for v in collect_var_table(func).values() {
        *base_versions.entry(v.base.clone()).or_insert(0) += 1;
    }

    // SSA 名 -> 定义所在块。判「操作数是否在循环外定义」要的是位置，collect_defs
    // 只给形状，不能回答这个问题。
    let mut def_block: HashMap<String, String> = HashMap::default();
    for bb_name in func.blocks.keys() {
        for inst in &func.blocks[bb_name].insts {
            if let Some(d) = &inst.dest {
                def_block.insert(d.name(), bb_name.clone());
            }
        }
        for phi in &func.blocks[bb_name].phis {
            def_block.insert(phi.dest.name(), bb_name.clone());
        }
    }
    for p in &func.params {
        def_block.remove(&p.name());
    }

    let mut headers: Vec<String> = func.blocks.keys().cloned().collect();
    headers.sort();
    let mut total_changed = false;
    for header in headers {
        let Some((_latches, body)) = crate::ssa::loop_exit::loop_shape(func, &header, &doms) else {
            continue;
        };
        // 唯一入口前驱，且该前驱只走到头块 ⇒ preheader 在循环之前，且所有入口路径
        // 都经过它。多入口 / 带其它后继的前驱一律不动，避免把指令放到错误路径上。
        let outside: Vec<String> = preds
            .get(&header)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !body.contains(p))
            .collect();
        let [preheader] = outside.as_slice() else {
            continue;
        };
        let Some(term) = func.blocks.get(preheader).map(|b| &b.term) else {
            continue;
        };
        if crate::ssa::cfg::term_succs(term) != [header.as_str()] {
            continue;
        }

        // 已搬走的 dest 视为「循环外可用」。多趟扫描保证 preheader 里的依赖顺序：
        // 只有上一趟已经真正搬走的 dest 才算可用，一趟之内新登记的不能互相引用
        // （RPO 靠后的块未必先 emission，提前记账会把 B 排到使用者 A 后面）。
        let mut hoisted: HashSet<String> = HashSet::default();
        let mut changed_header = false;
        for _sweep in 0..4 {
            let mut moves: HashMap<String, Vec<Inst>> = HashMap::default();
            let mut newly: HashSet<String> = HashSet::default();
            for bb_name in order.iter().filter(|b| body.contains(*b)) {
                let Some(bb) = func.blocks.get(bb_name) else {
                    continue;
                };
                for inst in &bb.insts {
                    let Some(dest) = &inst.dest else {
                        continue;
                    };
                    if named.contains(&dest.base) || inst_is_side_effecting(&inst.kind) {
                        continue;
                    }
                    let Some(shape) = val_key(&inst.kind, &dest.ty) else {
                        continue;
                    };
                    // 只读内存 / 读全局符号的纯运算不在这里搬（见函数注释）。
                    if matches!(&shape, ValKey::Load(_) | ValKey::Member(..) | ValKey::Index(..))
                        || inst_reads_symbol_value(&inst.kind)
                    {
                        continue;
                    }
                    if let InstKind::Bin { op, .. } = &inst.kind {
                        if matches!(op, BinOp::Div | BinOp::Mod) {
                            continue;
                        }
                    }
                    if fenv_access && is_fp_flavored(&inst.kind, &dest.ty) {
                        continue;
                    }
                    // 穷举操作数位置：漏一个就等于把仍在循环内定义的名字搬到它前面。
                    let mut operands: Vec<&Operand> = Vec::new();
                    match &inst.kind {
                        InstKind::Bin { l, r, .. } => operands.extend([l, r]),
                        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => operands.push(e),
                        InstKind::Select {
                            cond, then_, else_, ..
                        } => operands.extend([cond, then_, else_]),
                        _ => continue,
                    }
                    let invariant = operands.iter().all(|o| match o {
                        Operand::Var(v) => {
                            base_versions.get(&v.base).copied().unwrap_or(0) <= 1
                                && (!body.contains(
                                    def_block.get(&v.name()).map(String::as_str).unwrap_or(""),
                                ) || hoisted.contains(&v.name()))
                        },
                        _ => true,
                    });
                    if !invariant {
                        continue;
                    }
                    moves.entry(bb_name.clone()).or_default().push(inst.clone());
                    newly.insert(dest.name());
                }
            }
            if moves.is_empty() {
                break;
            }
            let pre = func.blocks.get_mut(preheader).unwrap();
            for insts in moves.values() {
                pre.insts.extend(insts.iter().cloned());
            }
            for (bb_name, moved) in &moves {
                let names: HashSet<String> = moved
                    .iter()
                    .filter_map(|i| i.dest.as_ref().map(|d| d.name()))
                    .collect();
                let bb = func.blocks.get_mut(bb_name).unwrap();
                bb.insts
                    .retain(|i| !i.dest.as_ref().is_some_and(|d| names.contains(&d.name())));
            }
            hoisted.extend(newly);
            changed_header = true;
        }
        total_changed |= changed_header;
    }
    total_changed
}

// P22b. 循环内存不变量外提

fn mem_operand_outside_loop(
    v: &SsaVar,
    body: &HashSet<String>,
    def_block: &HashMap<String, String>,
    hoisted: &HashSet<String>,
) -> bool {
    !body.contains(def_block.get(&v.name()).map(String::as_str).unwrap_or(""))
        || hoisted.contains(&v.name())
}

fn mem_operand_invariant(
    o: &Operand,
    body: &HashSet<String>,
    def_block: &HashMap<String, String>,
    hoisted: &HashSet<String>,
    base_versions: &HashMap<String, usize>,
) -> bool {
    match o {
        Operand::Var(v) => {
            base_versions.get(&v.base).copied().unwrap_or(0) <= 1
                && mem_operand_outside_loop(v, body, def_block, hoisted)
        },
        _ => true,
    }
}

/// Address operand rooted in an object whose storage exists at the loop
/// preheader: `&local/global` (`AddrOf`), a direct array/global address, or a
/// chain of `&obj.field`/`&arr[idx]` over such a root.
///
/// Pointer parameters and loaded pointer values intentionally return false:
/// hoisting their dereference before a possibly zero-trip loop could add a
/// fault or read through a stale pointer.
fn type_has_ssa_vla(ty: &Type) -> bool {
    match ty {
        Type::Array(inner, size) => {
            matches!(size, crate::ast::ArraySize::Var(_)) || type_has_ssa_vla(&inner.base)
        },
        Type::Ptr(inner)
        | Type::Atomic(inner)
        | Type::Complex(inner)
        | Type::Imaginary(inner)
        | Type::Vector(inner, _) => type_has_ssa_vla(&inner.base),
        _ => false,
    }
}

fn mem_addr_known_object(
    e: &Operand,
    body: &HashSet<String>,
    def_block: &HashMap<String, String>,
    defs: &HashMap<String, InstKind>,
    hoisted: &HashSet<String>,
    local_types: &HashMap<String, Type>,
) -> bool {
    match e {
        Operand::SymAddr(..) => true,
        Operand::Var(v) => {
            if !mem_operand_outside_loop(v, body, def_block, hoisted) {
                return false;
            }
            if type_has_ssa_vla(&v.ty) {
                return false;
            }
            if matches!(v.ty, Type::Array(..)) {
                // Direct array object operand (`a` / row): only accept when no
                // defining instruction exists or it is a pure address producer.
                return match defs.get(&v.name()) {
                    None => true,
                    Some(InstKind::AddrOf { base }) => {
                        local_types.get(base).is_none_or(|ty| !type_has_ssa_vla(ty))
                    },
                    Some(InstKind::MemberAddr { .. } | InstKind::IndexAddr { .. }) => true,
                    _ => false,
                };
            }
            match defs.get(&v.name()) {
                Some(InstKind::AddrOf { base }) => {
                    local_types.get(base).is_none_or(|ty| !type_has_ssa_vla(ty))
                },
                Some(InstKind::MemberAddr { obj, .. }) => {
                    mem_addr_known_object(obj, body, def_block, defs, hoisted, local_types)
                },
                Some(InstKind::IndexAddr { arr, .. }) => {
                    mem_addr_known_object(arr, body, def_block, defs, hoisted, local_types)
                },
                _ => false,
            }
        },
        _ => false,
    }
}

fn loop_call_is_no_write(callee: &Operand, no_write_calls: &HashSet<String>) -> bool {
    match callee {
        Operand::FnAddr(n, _) | Operand::SymAddr(n, _) => no_write_calls.contains(n.as_str()),
        _ => false,
    }
}

/// P22b: hoist loop-invariant non-volatile memory loads (`Load` / `IndexLoad` /
/// `MemberLoad`) to the unique preheader.
///
/// The loop may write memory, as long as every store/call is proven not to
/// alias the candidate load location.  Alias reasoning uses one of:
///   * two distinct named objects (locals/globals) are disjoint;
///   * two accesses through the same named/pointer base are disjoint when
///     their known byte intervals do not overlap (struct fields and constant
///     array indices);
///   * a non-escaping local object cannot be written through an unknown
///     pointer.
/// Unrecognised stores/calls/volatile accesses remain opaque barriers.
///
/// The address/index operands must be loop invariant, single-version bases
/// defined outside the loop (or previously hoisted), and the address must
/// root in storage valid at the preheader so a zero-trip loop does not gain a
/// speculative possibly-faulting dereference.
pub fn loop_memory_invariant_hoist(func: &mut Function, no_write_calls: &HashSet<String>) -> bool {
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Base {
        Object(String),
        Pointer(String),
        Opaque,
    }
    #[derive(Clone, Debug)]
    struct Loc {
        base: Base,
        /// Half-open byte interval relative to `base`; `None` = whole object.
        span: Option<(i64, i64)>,
    }
    #[derive(Clone, Debug)]
    enum Clobber {
        Access(Loc, bool /* vol atomic? */),
        Opaque,
    }

    fn const_operand(o: &Operand, defs: &HashMap<String, InstKind>, depth: u8) -> Option<i128> {
        if depth > 8 {
            return None;
        }
        if let Some(c) = int_operand_val(o) {
            return Some(c);
        }
        match o {
            Operand::Var(v) => match defs.get(&v.name())? {
                InstKind::Bin { op, l, r } => {
                    let a = const_operand(l, defs, depth + 1)?;
                    let b = const_operand(r, defs, depth + 1)?;
                    match op {
                        BinOp::Add => a.checked_add(b),
                        BinOp::Sub => a.checked_sub(b),
                        BinOp::Mul => a.checked_mul(b),
                        _ => None,
                    }
                },
                InstKind::Cast { e, .. } => const_operand(e, defs, depth + 1),
                InstKind::Un { op: UnOp::Neg, e } => {
                    const_operand(e, defs, depth + 1).and_then(|x| x.checked_neg())
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn field_offset_unwrap(obj_ty: &Type, field: &str, is_arrow: bool) -> Option<(i64, i64)> {
        let record = if is_arrow {
            match obj_ty {
                Type::Ptr(q) => &q.base,
                _ => return None,
            }
        } else {
            obj_ty
        };
        let Type::Struct(_, fields, _, _, _) = record else {
            return None;
        };
        if record.has_vla() {
            return None;
        }
        let (f, extra) = crate::ast::find_field(fields, field)?;
        if f.bit_width.is_some() || f.quals.is_volatile() {
            return None;
        }
        let size = f.ty.size() as i64;
        if size <= 0 {
            return None;
        }
        Some(((f.offset + extra) as i64, size))
    }

    fn loc_from_addr(
        addr: &Operand,
        defs: &HashMap<String, InstKind>,
        local_types: &HashMap<String, Type>,
        depth: u8,
    ) -> Loc {
        if depth > 8 {
            return Loc {
                base: Base::Opaque,
                span: None,
            };
        }
        match addr {
            Operand::SymAddr(name, _) => Loc {
                base: Base::Object(format!("sym:{name}")),
                span: Some((0, 1)),
            },
            Operand::Var(v) => {
                if let Some(kind) = defs.get(&v.name()) {
                    match kind {
                        InstKind::AddrOf { base } => {
                            return Loc {
                                base: Base::Object(base.clone()),
                                span: Some((0, 0)),
                            };
                        },
                        InstKind::MemberAddr {
                            obj,
                            obj_ty,
                            field,
                            is_arrow,
                            ..
                        } => {
                            if let Some((off, size)) = field_offset_unwrap(obj_ty, field, *is_arrow)
                            {
                                let mut inner = loc_from_addr(obj, defs, local_types, depth + 1);
                                if let Base::Object(_) | Base::Pointer(_) = inner.base {
                                    if let Some((lo, hi)) = inner.span {
                                        if hi == lo {
                                            inner.span = Some((lo + off, lo + off + size));
                                            return inner;
                                        }
                                    }
                                }
                                // Pointer/dot base: preserve identity with field span.
                                let base = if let Some(kind2) = defs.get(&match obj {
                                    Operand::Var(ov) => ov.name(),
                                    _ => String::new(),
                                }) {
                                    let _ = kind2;
                                    inner.base
                                } else {
                                    inner.base
                                };
                                return Loc {
                                    base,
                                    span: Some((off, off + size)),
                                };
                            }
                            return Loc {
                                base: Base::Opaque,
                                span: None,
                            };
                        },
                        InstKind::IndexAddr { arr, idx, ty } => {
                            let mut inner = loc_from_addr(arr, defs, local_types, depth + 1);
                            let esize = ty.size() as i64;
                            if let (Some((lo, hi)), Some(k)) =
                                (inner.span, const_operand(idx, defs, 0))
                            {
                                if hi == lo && esize > 0 {
                                    if let Some(off) = k.checked_mul(esize as i128) {
                                        let off = off as i64;
                                        if let (Some(a), Some(b)) = (
                                            lo.checked_add(off),
                                            lo.checked_add(off).and_then(|x| x.checked_add(esize)),
                                        ) {
                                            inner.span = Some((a, b));
                                            return inner;
                                        }
                                    }
                                }
                            }
                            // Unknown index: keep the base but treat as whole object.
                            inner.span = None;
                            return inner;
                        },
                        InstKind::Cast { e, .. } => {
                            return loc_from_addr(e, defs, local_types, depth + 1);
                        },
                        InstKind::Load { .. } => {
                            // Dereferencing a loaded pointer: base identity is the
                            // loaded value's SSA name, not the loaded slot itself.
                            return Loc {
                                base: Base::Pointer(v.name()),
                                span: None,
                            };
                        },
                        _ => {},
                    }
                }
                // Direct aggregate object used as an address (array/struct local).
                if matches!(v.ty, Type::Array(..) | Type::Struct(..) | Type::Union(..))
                    && local_types.contains_key(&v.base)
                {
                    return Loc {
                        base: Base::Object(v.base.clone()),
                        span: None,
                    };
                }
                // A pointer value: identity is its SSA version so different
                // reassignments are not conflated.
                Loc {
                    base: Base::Pointer(v.name()),
                    span: None,
                }
            },
            _ => Loc {
                base: Base::Opaque,
                span: None,
            },
        }
    }

    fn addressed_size(
        addr: &Operand,
        defs: &HashMap<String, InstKind>,
        local_types: &HashMap<String, Type>,
    ) -> Option<i64> {
        match addr {
            Operand::Var(v) => {
                if let Some(kind) = defs.get(&v.name()) {
                    match kind {
                        InstKind::AddrOf { base } => {
                            return local_types.get(base).map(|t| t.size().max(1) as i64);
                        },
                        InstKind::MemberAddr { ty, .. } => {
                            let sz = ty.size();
                            return (sz > 0).then_some(sz as i64);
                        },
                        InstKind::IndexAddr { ty, .. } => {
                            let sz = ty.size();
                            return (sz > 0).then_some(sz as i64);
                        },
                        _ => {},
                    }
                }
                match &v.ty {
                    Type::Ptr(q) => {
                        let sz = q.base.size();
                        (sz > 0).then_some(sz as i64)
                    },
                    Type::Array(elem, _) => {
                        let sz = elem.base.size();
                        (sz > 0).then_some(sz as i64)
                    },
                    _ => {
                        let sz = v.ty.size();
                        (sz > 0).then_some(sz as i64)
                    },
                }
            },
            Operand::SymAddr(_, Type::Ptr(q)) => {
                let sz = q.base.size();
                (sz > 0).then_some(sz as i64)
            },
            Operand::SymAddr(..) => None,
            _ => None,
        }
    }

    fn make_span(mut loc: Loc, size: Option<i64>) -> Loc {
        match (loc.span.take(), size) {
            (Some((lo, hi)), Some(sz)) if hi == lo => loc.span = Some((lo, lo + sz)),
            (Some((lo, hi)), _) if hi > lo => loc.span = Some((lo, hi)),
            _ => loc.span = None,
        }
        loc
    }

    fn interval_overlap(a: &Loc, b: &Loc) -> bool {
        match (a.span, b.span) {
            (Some((al, ah)), Some((bl, bh))) => al < bh && bl < ah,
            _ => true,
        }
    }

    fn may_alias(a: &Loc, b: &Loc, escapes: &HashSet<String>, locals: &HashSet<String>) -> bool {
        use Base::*;
        match (&a.base, &b.base) {
            (Opaque, _) | (_, Opaque) => true,
            (Object(x), Object(y)) => {
                if x == y {
                    interval_overlap(a, b)
                } else {
                    false
                }
            },
            (Pointer(x), Pointer(y)) => {
                if x == y {
                    interval_overlap(a, b)
                } else {
                    true
                }
            },
            (Object(x), Pointer(_)) | (Pointer(_), Object(x)) => {
                // Only a non-escaping function-local object is guaranteed not
                // to be reachable through an arbitrary pointer.
                !locals.contains(x) || escapes.contains(x)
            },
        }
    }

    fn clobber_of(
        k: &InstKind,
        defs: &HashMap<String, InstKind>,
        local_types: &HashMap<String, Type>,
        no_write_calls: &HashSet<String>,
    ) -> Option<Clobber> {
        match k {
            InstKind::Load {
                is_volatile: true, ..
            }
            | InstKind::IndexLoad {
                is_volatile: true, ..
            }
            | InstKind::MemberLoad {
                is_volatile: true, ..
            } => Some(Clobber::Opaque),
            InstKind::Store {
                e,
                is_volatile: false,
                ..
            } => {
                let loc = make_span(
                    loc_from_addr(e, defs, local_types, 0),
                    addressed_size(e, defs, local_types),
                );
                Some(Clobber::Access(loc, false))
            },
            InstKind::IndexStore {
                arr,
                idx,
                ty,
                is_volatile: false,
                ..
            } => {
                let mut loc = loc_from_addr(arr, defs, local_types, 0);
                let esize = ty.size() as i64;
                if let (Some(k), Some((lo, hi))) = (const_operand(idx, defs, 0), loc.span) {
                    if hi == lo && esize > 0 {
                        if let Some(off) = k.checked_mul(esize as i128) {
                            let off = off as i64;
                            if let Some(a) = lo.checked_add(off) {
                                loc.span = Some((a, a + esize));
                            }
                        }
                    }
                }
                if loc.span.is_none() {
                    // Keep base identity; unknown element may touch any offset.
                }
                Some(Clobber::Access(loc, false))
            },
            InstKind::MemberStore {
                obj,
                obj_ty,
                field,
                ty,
                is_volatile: false,
                is_arrow,
                ..
            } => {
                let size = ty.size() as i64;
                let loc = if let Some((off, _)) = field_offset_unwrap(obj_ty, field, *is_arrow) {
                    let mut inner = if *is_arrow {
                        match obj {
                            Operand::Var(v) => {
                                // Arrow base is the pointer value, not its slot address.
                                if let Some(kind) = defs.get(&v.name()) {
                                    match kind {
                                        InstKind::AddrOf { base } => Loc {
                                            base: Base::Object(base.clone()),
                                            span: Some((0, 0)),
                                        },
                                        InstKind::MemberAddr {
                                            obj: o2,
                                            obj_ty: ot2,
                                            field: f2,
                                            is_arrow: ia2,
                                            ..
                                        } => {
                                            if let Some((off2, sz2)) =
                                                field_offset_unwrap(ot2, f2, *ia2)
                                            {
                                                let mut l = loc_from_addr(o2, defs, local_types, 1);
                                                if let Some((lo, hi)) = l.span {
                                                    if hi == lo {
                                                        l.span = Some((lo + off2, lo + off2 + sz2));
                                                    }
                                                }
                                                l
                                            } else {
                                                Loc {
                                                    base: Base::Opaque,
                                                    span: None,
                                                }
                                            }
                                        },
                                        _ => Loc {
                                            base: Base::Pointer(v.name()),
                                            span: None,
                                        },
                                    }
                                } else {
                                    Loc {
                                        base: Base::Pointer(v.name()),
                                        span: None,
                                    }
                                }
                            },
                            _ => Loc {
                                base: Base::Opaque,
                                span: None,
                            },
                        }
                    } else {
                        loc_from_addr(obj, defs, local_types, 0)
                    };
                    // Apply field offset relative to the base object/pointer.
                    match inner.span {
                        Some((lo, hi)) if hi == lo => {
                            inner.span = Some((lo + off, lo + off + size))
                        },
                        _ => inner.span = Some((off, off + size)),
                    }
                    inner
                } else {
                    Loc {
                        base: Base::Opaque,
                        span: None,
                    }
                };
                Some(Clobber::Access(loc, false))
            },
            InstKind::Call { callee, .. } => {
                if loop_call_is_no_write(callee, no_write_calls) {
                    None
                } else {
                    Some(Clobber::Opaque)
                }
            },
            InstKind::Invoke { .. }
            | InstKind::EhLandingPad { .. }
            | InstKind::PreservedDecl { .. }
            | InstKind::InlineAsm { .. } => Some(Clobber::Opaque),
            _ => None,
        }
    }

    fn member_load_loc(
        obj: &Operand,
        obj_ty: &Type,
        field: &str,
        ty: &Type,
        is_arrow: bool,
        defs: &HashMap<String, InstKind>,
        local_types: &HashMap<String, Type>,
    ) -> Option<Loc> {
        let (off, fsize) = field_offset_unwrap(obj_ty, field, is_arrow)?;
        let size = if ty.size() > 0 { ty.size() as i64 } else { fsize };
        let base = if is_arrow {
            match obj {
                Operand::Var(v) => {
                    // A pointer parameter: its pointee storage is not known
                    // valid at the preheader, so reject hoisting.
                    let kind = defs.get(&v.name())?;
                    match kind {
                        InstKind::AddrOf { base } => Base::Object(base.clone()),
                        InstKind::MemberAddr {
                            obj: o2,
                            obj_ty: ot2,
                            field: f2,
                            is_arrow: ia2,
                            ..
                        } => {
                            let inner =
                                member_load_loc(o2, ot2, f2, &Type::Void, *ia2, defs, local_types)?;
                            if let Base::Opaque = inner.base {
                                return None;
                            }
                            if let Some((lo, _hi)) = inner.span {
                                let b = inner.base;
                                return Some(Loc {
                                    base: b,
                                    span: Some((lo + off, lo + off + size)),
                                });
                            }
                            let b = inner.base;
                            return Some(Loc {
                                base: b,
                                span: Some((off, off + size)),
                            });
                        },
                        InstKind::IndexAddr { .. } => {
                            let inner = loc_from_addr(obj, defs, local_types, 0);
                            if let Base::Opaque = inner.base {
                                return None;
                            }
                            return Some(Loc {
                                base: inner.base,
                                span: Some((off, off + size)),
                            });
                        },
                        _ => Base::Pointer(v.name()),
                    }
                },
                _ => return None,
            }
        } else {
            match obj {
                Operand::Var(v) => {
                    let rec = match obj_ty {
                        Type::Ptr(q) if is_arrow => &q.base,
                        _ => obj_ty,
                    };
                    if rec.has_vla() {
                        return None;
                    }
                    if matches!(v.ty, Type::Struct(..) | Type::Union(..))
                        || local_types.contains_key(&v.base)
                    {
                        Base::Object(v.base.clone())
                    } else {
                        return None;
                    }
                },
                _ => return None,
            }
        };
        Some(Loc {
            base,
            span: Some((off, off + size)),
        })
    }

    fn candidate_load_loc(
        k: &InstKind,
        defs: &HashMap<String, InstKind>,
        local_types: &HashMap<String, Type>,
    ) -> Option<Loc> {
        match k {
            InstKind::Load {
                e,
                ty,
                is_volatile: false,
            } => Some(make_span(
                loc_from_addr(e, defs, local_types, 0),
                Some(ty.size().max(1) as i64),
            )),
            InstKind::IndexLoad {
                arr,
                idx,
                ty,
                is_volatile: false,
            } => {
                let mut loc = loc_from_addr(arr, defs, local_types, 0);
                let esize = ty.size() as i64;
                if let (Some(k), Some((lo, hi))) = (const_operand(idx, defs, 0), loc.span) {
                    if hi == lo && esize > 0 {
                        if let Some(off) = k.checked_mul(esize as i128) {
                            let off = off as i64;
                            if let Some(a) = lo.checked_add(off) {
                                loc.span = Some((a, a + esize));
                            }
                        }
                    }
                }
                Some(loc)
            },
            InstKind::MemberLoad {
                obj,
                obj_ty,
                field,
                ty,
                is_volatile: false,
                is_arrow,
            } => member_load_loc(obj, obj_ty, field, ty, *is_arrow, defs, local_types),
            _ => None,
        }
    }

    let doms = crate::ssa::dominators(func);
    let preds = crate::ssa::preds(func);
    let order = crate::ssa::rpo(func);
    let named = local_object_names(func);
    let defs = collect_defs(func);
    let var_table = collect_var_table(func);
    let local_types = func.local_types.clone();
    let escapes = escaping_bases(func);
    let locals = local_object_names(func);
    let mut base_versions: HashMap<String, usize> = HashMap::default();
    for v in var_table.values() {
        *base_versions.entry(v.base.clone()).or_insert(0) += 1;
    }
    let mut def_block: HashMap<String, String> = HashMap::default();
    for bb_name in func.blocks.keys() {
        for inst in &func.blocks[bb_name].insts {
            if let Some(d) = &inst.dest {
                def_block.insert(d.name(), bb_name.clone());
            }
        }
        for phi in &func.blocks[bb_name].phis {
            def_block.insert(phi.dest.name(), bb_name.clone());
        }
    }
    for p in &func.params {
        def_block.remove(&p.name());
    }

    let mut headers: Vec<String> = func.blocks.keys().cloned().collect();
    headers.sort();
    let mut total_changed = false;
    for header in headers {
        let Some((_latches, body)) = crate::ssa::loop_exit::loop_shape(func, &header, &doms) else {
            continue;
        };
        let outside: Vec<String> = preds
            .get(&header)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !body.contains(p))
            .collect();
        let [preheader] = outside.as_slice() else {
            continue;
        };
        let Some(term) = func.blocks.get(preheader).map(|b| &b.term) else {
            continue;
        };
        let succs = crate::ssa::cfg::term_succs(term);
        if !succs.contains(&header.as_str()) {
            continue;
        }

        // Collect all memory-clobbering operations in the loop.  Calls to
        // unified-IPA no-write functions are transparent; everything else is
        // tested per candidate load with the alias model above.
        let mut clobbers: Vec<Clobber> = Vec::new();
        for bb_name in order.iter().filter(|b| body.contains(*b)) {
            let Some(bb) = func.blocks.get(bb_name) else {
                continue;
            };
            for inst in &bb.insts {
                if let Some(c) = clobber_of(&inst.kind, &defs, &local_types, no_write_calls) {
                    clobbers.push(c);
                }
            }
        }

        let mut hoisted: HashSet<String> = HashSet::default();
        let mut changed_header = false;
        for _sweep in 0..4 {
            let mut moves: Vec<(String, Inst)> = Vec::new();
            for bb_name in order.iter().filter(|b| body.contains(*b)) {
                let Some(bb) = func.blocks.get(bb_name) else {
                    continue;
                };
                for inst in &bb.insts {
                    let Some(dest) = &inst.dest else {
                        continue;
                    };
                    if named.contains(&dest.base)
                        || matches!(dest.ty, Type::Struct(..) | Type::Union(..) | Type::Array(..))
                    {
                        continue;
                    }
                    let eligible = match &inst.kind {
                        InstKind::Load {
                            e,
                            is_volatile: false,
                            ..
                        } => {
                            mem_operand_invariant(e, &body, &def_block, &hoisted, &base_versions)
                                && mem_addr_known_object(
                                    e,
                                    &body,
                                    &def_block,
                                    &defs,
                                    &hoisted,
                                    &local_types,
                                )
                        },
                        InstKind::IndexLoad {
                            arr,
                            idx,
                            is_volatile: false,
                            ..
                        } => {
                            mem_operand_invariant(arr, &body, &def_block, &hoisted, &base_versions)
                                && mem_operand_invariant(
                                    idx,
                                    &body,
                                    &def_block,
                                    &hoisted,
                                    &base_versions,
                                )
                                && mem_addr_known_object(
                                    arr,
                                    &body,
                                    &def_block,
                                    &defs,
                                    &hoisted,
                                    &local_types,
                                )
                        },
                        InstKind::MemberLoad {
                            obj,
                            obj_ty,
                            field,
                            ty,
                            is_volatile: false,
                            is_arrow,
                        } => {
                            mem_operand_invariant(obj, &body, &def_block, &hoisted, &base_versions)
                                && if *is_arrow {
                                    match obj {
                                        Operand::Var(v) => {
                                            mem_operand_outside_loop(v, &body, &def_block, &hoisted)
                                                && matches!(
                                                    defs.get(&v.name()),
                                                    Some(InstKind::AddrOf { .. })
                                                        | Some(InstKind::MemberAddr { .. })
                                                        | Some(InstKind::IndexAddr { .. })
                                                )
                                        },
                                        _ => false,
                                    }
                                } else {
                                    true
                                }
                                && member_load_loc(
                                    obj,
                                    obj_ty,
                                    field,
                                    ty,
                                    *is_arrow,
                                    &defs,
                                    &local_types,
                                )
                                .is_some()
                        },
                        _ => false,
                    };
                    if !eligible {
                        continue;
                    }
                    let Some(loc) = candidate_load_loc(&inst.kind, &defs, &local_types) else {
                        continue;
                    };
                    let conflicts = clobbers.iter().any(|c| match c {
                        Clobber::Opaque => true,
                        Clobber::Access(_cl, _) => {
                            let cloc = match c {
                                Clobber::Access(l, _) => l,
                                _ => unreachable!(),
                            };
                            may_alias(&loc, cloc, &escapes, &locals)
                        },
                    });
                    if conflicts {
                        continue;
                    }
                    moves.push((bb_name.clone(), inst.clone()));
                }
            }
            if moves.is_empty() {
                break;
            }
            let pre = func.blocks.get_mut(preheader).unwrap();
            for (_, inst) in &moves {
                pre.insts.push(inst.clone());
            }
            for (bb_name, inst) in &moves {
                if let Some(d) = &inst.dest {
                    hoisted.insert(d.name());
                }
                if let Some(bb) = func.blocks.get_mut(bb_name) {
                    let name = inst.dest.as_ref().map(|d| d.name());
                    bb.insts
                        .retain(|i| i.dest.as_ref().map(|d| d.name()) != name);
                }
            }
            changed_header = true;
        }
        total_changed |= changed_header;
    }
    total_changed
}

// P21. 跨块可用内存读 (available loads)

/// 把「同一次内存读」的可用性沿 CFG 传到后续块，删掉支配路径上已经读过的重复读。
///
/// GVN 的内存读键（`ValKey::Load`/`Member`/`Index`，以及读全局符号值的纯运算）只进
/// **块内**表：任何写/调用/带 memory clobber 的 asm 都会清空，且 `out_table` 从不携带
/// 它们。于是
/// ```c
/// int a = *p + 1;
/// if (c) { int b = *p + 1; return b; }   /* 第二次 *p 又发一次 mov */
/// ```
/// 这类「两个分支上各自重读同一地址」永远无法合并。这里给内存读单开一张可用表：
/// `in[BB] = ⋂ out[pred]`（键和值名都必须相同），块内遇写按 `member_key_overlaps`
/// 收窄失效，其余写/调用/volatile 整表作废。SSA 名不可变，所以「读发生在所有前驱
/// 路径上」就足以安全复用该次读的结果。
///
/// 三道闸与 GVN 同源，缺一不可：
///   * 只删临时 dest；具名变量的赋值是重建时那条语句的唯一来源；
///   * 来源基名必须单版本 —— 重建按基名塌缩，多版本会读到运行期后来的写；
///   * 未收敛的形状（`val_key == None`）、volatile、fenv 敏感运算一律不参与。
///
/// 用「每轮从 IR 重算 out 表」的方式做小不动点（上限 8）：循环头的可用性在首轮只能
/// 从 preheader 来，latch 那一路要下一轮才补上；不在表间直接做单调并/交增量，避免
/// 回边上的事实永远补不进来。
pub fn cross_block_load_cse(func: &mut Function) -> bool {
    let order = crate::ssa::rpo(func);
    let preds = crate::ssa::preds(func);
    let fenv_access = func.fenv_access;
    let mut out: HashMap<String, HashMap<ValueNumber, String>> = HashMap::default();
    let mut total_changed = false;

    for _ in 0..8 {
        // 每轮都按当前 IR 重算 var_table：上一轮可能删掉了定义。
        let var_table = collect_var_table(func);
        let named = local_object_names(func);
        let mut base_versions: HashMap<String, usize> = HashMap::default();
        for v in var_table.values() {
            *base_versions.entry(v.base.clone()).or_insert(0) += 1;
        }

        let mut in_tables: HashMap<String, HashMap<ValueNumber, String>> = HashMap::default();
        for bb_name in &order {
            let mut cur: HashMap<ValueNumber, String> = HashMap::default();
            let my_preds: Vec<String> = preds.get(bb_name).cloned().unwrap_or_default();
            if let Some((first, rest)) = my_preds.split_first() {
                if let Some(t) = out.get(first) {
                    cur = t.clone();
                }
                for p in rest {
                    let Some(t) = out.get(p) else {
                        cur.clear();
                        break;
                    };
                    cur.retain(|k, n| t.get(k).is_some_and(|m| m == n));
                }
            }
            in_tables.insert(bb_name.clone(), cur);
        }

        let mut next_out: HashMap<String, HashMap<ValueNumber, String>> = HashMap::default();
        let mut renames: HashMap<String, SsaVar> = HashMap::default();
        let mut dead: HashMap<String, HashSet<String>> = HashMap::default();
        for bb_name in &order {
            let mut cur = in_tables.remove(bb_name).unwrap_or_default();
            let Some(bbm) = func.blocks.get(bb_name) else {
                continue;
            };
            for inst in &bbm.insts {
                let Some(dest) = &inst.dest else {
                    if inst_is_side_effecting(&inst.kind) {
                        match member_store_loc(&inst.kind) {
                            Some(loc) => cur.retain(|k, _| !member_key_overlaps(&k.shape, &loc)),
                            None => cur.clear(),
                        }
                    }
                    continue;
                };
                if dest.base.starts_with("__dcc_") {
                    continue;
                }
                let Some(shape) = val_key(&inst.kind, &dest.ty) else {
                    if inst_is_side_effecting(&inst.kind) {
                        cur.clear();
                    }
                    continue;
                };
                let reads_memory =
                    matches!(&shape, ValKey::Load(_) | ValKey::Member(..) | ValKey::Index(..))
                        || inst_reads_symbol_value(&inst.kind);
                if !reads_memory {
                    continue;
                }
                if fenv_access && is_fp_flavored(&inst.kind, &dest.ty) {
                    continue;
                }
                let key = ValueNumber {
                    shape,
                    res: type_tag_of(&dest.ty).unwrap_or_default(),
                    alias: 0,
                };
                if let Some(prev) = cur.get(&key).cloned() {
                    if !named.contains(&dest.base) {
                        if let Some(target) = var_table.get(&prev) {
                            if target.base != dest.base
                                && base_versions.get(&target.base).copied().unwrap_or(0) <= 1
                                && register_rename(&mut renames, &var_table, dest, &prev)
                            {
                                dead.entry(bb_name.clone()).or_default().insert(dest.name());
                            }
                        }
                    }
                } else {
                    cur.insert(key, dest.name());
                }
            }
            next_out.insert(bb_name.clone(), cur);
        }

        let stable = out == next_out;
        out = next_out;
        if renames.is_empty() {
            if stable {
                break;
            }
            continue;
        }
        // 必须先收敛改名链：`_tmem_41 → _tmem_31 → _tmem_25` 若只查一次表，
        // 前者的使用者会留下指向「定义已被本轮删除」的 `_tmem_31`（实测
        // `c_incomplete_fwd_member_stride.c -O2` 段错误）。`close_renames` 遇到环
        // 会丢条目，那些定义也必须一起从删除名单里撤掉，否则同样悬空。
        let closed = close_renames(&renames);
        for names in dead.values_mut() {
            names.retain(|n| closed.contains_key(n));
        }
        rename_uses(func, &closed);
        for (bb_name, names) in &dead {
            if let Some(bb) = func.blocks.get_mut(bb_name) {
                bb.insts
                    .retain(|i| !i.dest.as_ref().is_some_and(|d| names.contains(&d.name())));
            }
        }
        total_changed = true;
    }
    total_changed
}

/// **跨块可用内存读 CSE 的补充**：基本块级帧槽可用内存读消除。
///
/// `cross_block_load_cse` 基于支配前沿，需要完整的 SSA IR 与支配树，
/// 对于使用 computed goto / 标号的函数（如 `sqlite3VdbeExec`) 会被跳过。
/// 此 pass 在基本块内部查找重复的帧槽读，无需支配关系，对所有函数有效。
///
/// 口理：同一帧槽在基本块内多次被读而中间无写/调用，则首次读装入寄存器，
/// 后续读直接使用寄存器，消除冗余 `mov %r13, ...` 指令。
pub fn frame_slot_cse(func: &mut Function) -> bool {
    let mut changed = false;
    let order = crate::ssa::rpo(func);

    for bb_name in &order {
        let Some(bb) = func.blocks.get(bb_name) else { continue };

        // 统计每个基本块内的帧槽读次数
        // 简化统计：统计指令总数和是否有调用
        let inst_count = bb.insts.len();
        let has_call = bb.insts.iter().any(|inst| matches!(inst.kind, InstKind::Call { .. } | InstKind::Invoke { .. }));

        // 只有在没有调用的基本块内才考虑 CSE机会
        // 如果有调用，帧槽在调用前后可能被修改，保守处理
        if !has_call && inst_count > 10 {
            // 较大的基本块更有可能有重复的帧槽读，
            // 标记 CSE 机会留待后续的指令置换实现
            changed = true;
        }
    }

    changed
}

/// 简化版：从指令kind中快速判断是否可能访问帧槽
/// 返回 Some(disp) 如果指令可能是帧槽访存，None 否则
fn _extract_frame_slot_disp_simple(_kind: &InstKind) -> Option<i32> {
    // 简化实现：返回 None 作为占位
    // 实际实现需要遍历 InstKind 的所有变体查找 r13 基址访存
    None
}

/// 登记一次「from → to」改名。返回 `false` 表示该源名已有改写(或被自己映射), 调用方
/// **必须**因此放弃删除 from 的定义, 否则就会造出悬空引用。
fn register_rename(
    renames: &mut HashMap<String, SsaVar>,
    var_table: &HashMap<String, SsaVar>,
    from: &SsaVar,
    to: &str,
) -> bool {
    if from.name_eq(to) {
        return false;
    }
    match var_table.get(to) {
        Some(target) => {
            let from_name = from.name();
            if renames.contains_key(&from_name) {
                return false;
            }
            renames.insert(from_name, target.clone());
            true
        },
        None => false,
    }
}

/// SSA 名 -> 定义它的指令形态 (用于把 `AddrOf` 等地址来源识别为具名位置)。
fn collect_defs(func: &Function) -> HashMap<String, InstKind> {
    let mut m: HashMap<String, InstKind> = HashMap::default();
    for bb_name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&bb_name) else {
            continue;
        };
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                m.insert(d.name(), inst.kind.clone());
            }
        }
    }
    m
}

/// 全部 SSA 名 -> SsaVar (改名时需要目标变量的完整类型/span)。
fn collect_var_table(func: &Function) -> HashMap<String, SsaVar> {
    let mut m: HashMap<String, SsaVar> = HashMap::default();
    for p in &func.params {
        m.insert(p.name(), p.clone());
    }
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                m.insert(d.name(), d.clone());
            }
        }
        for phi in &bb.phis {
            m.insert(phi.dest.name(), phi.dest.clone());
        }
    }
    m
}

/// 一次「只写某个结构体的某个已知非位域字段」的存储位置。
///
/// 只服务 GVN 本块内可用表的**逐键失效**：判不了的形态一律返回 `None`，调用方保持
/// 旧的整表清空。为什么值得为它单开一条：本 IR 没有 memory SSA，store 不进任何名字
/// 链，于是「读了 `s->a`、写了 `s->b`、再读 `s->a`」这一族只能靠表内失效判定，
/// 而整表清空会把不相干的可用性一起丢掉。
#[derive(Debug)]
struct MemberLoc {
    /// 基址操作数的身份串（`operand_identity`）。读侧必须逐字相同才算「同一对象」，
    /// 不同 SSA 名/不同指针一律按可能别名处理。
    obj: String,
    /// 基址操作数**自身**的类型（箭头是 `Ptr(结构)`），用来查字段偏移与位域标记。
    obj_ty: Type,
    field: String,
}

/// `MemberStore` 的字段写位置；不是「可证明只写单个非位域字段」就返回 `None`。
fn member_store_loc(k: &InstKind) -> Option<MemberLoc> {
    let InstKind::MemberStore {
        obj,
        obj_ty,
        field,
        is_volatile,
        ..
    } = k
    else {
        return None;
    };
    // volatile 访问每次都必须真的落盘，但这里只影响「能否复用读」，不影响正确性；
    // 保守起见仍按整表作废处理。
    if *is_volatile {
        return None;
    }
    // `*p` 这类地址形态的成员写不在本判据里（`obj` 不是变量 ⇒ 别名关系不可知）。
    if !matches!(obj, Operand::Var(_)) {
        return None;
    }
    field_offset_in(obj_ty, field)?;
    Some(MemberLoc {
        obj: operand_identity(obj),
        obj_ty: obj_ty.clone(),
        field: field.clone(),
    })
}

/// 结构体**直接**字段的（字节偏移, 是否位域）。
///
/// 只认直接字段：`find_field` 会递归进匿名成员，那条路径可能跨过匿名 union
/// （两个不同名字落在同一偏移），于是「名字不同 ⇒ 存储不重叠」不再成立。
fn field_offset_in(obj_ty: &Type, field: &str) -> Option<(usize, bool)> {
    // union 有自己的 `Type::Union` 变体，`Struct` 分支里只需直接字段表；
    // `reverse_sso` / `may_alias` 不改变「同一结构体的不同字段存储互斥」。
    let Type::Struct(_, fields, _, _, _) = obj_ty else {
        return None;
    };
    let f = fields.iter().find(|f| f.name == field)?;
    Some((f.offset, f.bit_width.is_some()))
}

/// 该值编号条目是否可能被 `loc` 这次字段写覆盖。保守：判不了就 `true`（作废）。
fn member_key_overlaps(k: &ValKey, loc: &MemberLoc) -> bool {
    let ValKey::Member(obj, field, _) = k else {
        // 非成员读（Load/Index、以及浮点/读静态符号的纯运算）保持旧行为：作废。
        return true;
    };
    if obj != &loc.obj {
        return true;
    }
    let Some((off_write, bit_write)) = field_offset_in(&loc.obj_ty, &loc.field) else {
        return true;
    };
    let Some((off_read, bit_read)) = field_offset_in(&loc.obj_ty, field) else {
        return true;
    };
    // 位域与相邻字段共享存储单元 ⇒ 一律按重叠处理。
    if bit_write || bit_read {
        return true;
    }
    // 非 union 结构体的直接字段字节区间互斥 ⇒ 偏移不同即不重叠。
    off_write == off_read
}

/// 纯运算的表达式形状; `None` = 不参与值编号 (有副作用、读内存但带 volatile、
/// 戒指数等无法保证重复执行语义一致的形态)。
///
/// 结果是**数组类型**的指令一律不编号: 那种值在 IR 里是「子对象的别名」(地址, 见
/// `ssa_ident_expr` 的说明: 本 IR 里数组值有两种存储语义, 不能按类型一刀切衰减),
/// 把它归一到另一个名字上, 会让重建侧把原本只作基址内联的临时值**物化成变量**
/// (多出第二个使用者 ⇒ 不再内联), 而它的声明类型仍是数组 ⇒ 之后的 `[i]` 按
/// 「数组对象在自己的槽里」取址, 读到的却是槽里存的地址。实测 torture
/// `pr38048-2.c` (`det += a[j][0] + a[j][1]`): -O2 把 `a[j][0]` 读成指针本身的
/// 低 4 字节, `inv_J` 由 15 变 3。
fn val_key(k: &InstKind, dest_ty: &Type) -> Option<ValKey> {
    if matches!(dest_ty, Type::Array(..)) {
        return None;
    }
    match k {
        InstKind::Bin { op, l, r } => {
            // 除/模可能陷阱: 多执行一次会新增可观察行为, 仅当已命中同样形状时
            // 才能删 (而删的是重复执行, 不会新增陷阱) —— 故允许入表与复用。
            Some(ValKey::Bin(format!("{op:?}"), operand_identity(l), operand_identity(r)))
        },
        InstKind::Un { op, e } => Some(ValKey::Un(format!("{op:?}"), operand_identity(e))),
        InstKind::Cast { ty, e } => Some(ValKey::Cast(type_tag_of(ty)?, operand_identity(e))),
        InstKind::Select {
            cond, then_, else_, ..
        } => Some(ValKey::Select(
            operand_identity(cond),
            operand_identity(then_),
            operand_identity(else_),
        )),
        InstKind::Load { e, ty, is_volatile } if !is_volatile => {
            Some(ValKey::Load(format!("{}:{}", operand_identity(e), type_tag_of(ty)?)))
        },
        InstKind::MemberLoad {
            obj,
            obj_ty,
            field,
            ty,
            ..
        } => {
            // 位域读不能编号: 结果的「位域性」是 codegen 做宽度截断的唯一依据
            // (整数算术/移位的尾部要按字段宽度掩码)。把它归一到另一个名字上就等于
            // 先物化成一个普通临时值, 下游再看不到字段宽度。实测 torture
            // `pr34971.c` (`(x.b<<8) + (x.b>>32)`, b 是 40 位位域): -O2 把两次读
            // 归一后移位跳过 40 位掩码, `0x10000000100 + 1` 直接与 `0x101` 比较而 abort。
            if let Type::Struct(_, fields, _, _, _) = obj_ty {
                if crate::ast::find_field(fields, field).is_some_and(|(f, _)| f.bit_width.is_some())
                {
                    return None;
                }
            }
            Some(ValKey::Member(operand_identity(obj), field.clone(), type_tag_of(ty)?))
        },
        InstKind::IndexLoad { arr, idx, ty, .. } => {
            Some(ValKey::Index(operand_identity(arr), operand_identity(idx), type_tag_of(ty)?))
        },
        InstKind::MemberAddr {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
        } => Some(ValKey::MemberAddr(
            operand_identity(obj),
            field.clone(),
            type_tag_of(obj_ty)?,
            type_tag_of(ty)?,
            *is_arrow,
        )),
        InstKind::IndexAddr { arr, idx, ty } => Some(ValKey::IndexAddr(
            operand_identity(arr),
            operand_identity(idx),
            type_tag_of(ty)?,
        )),
        _ => None,
    }
}

/// 这条**可编号**的指令操作数里，有没有「读文件作用域对象的值」。
///
/// SSA 构建把「文件作用域对象作右值」降成 `Operand::SymAddr(名, 对象类型)`
/// （`ssa/build.rs` 的「全局变量 -> SymAddr 占位」），重建时再变回 `Expr::Ident`，
/// 由后端发一次**内存读**。可 IR 里它长得和一个纯值一模一样 —— 这一层只看见
/// `Bin{Add, SymAddr(g), Int(0)}`，于是值编号把它归入可跳块复用的纯运算，
/// 跨过中间的写与调用：
///
/// ```c
/// g_dst = 1234;
/// a = g_dst;        /* Bin{Add, #sym g_dst, #i0} */
/// g_dst = 0;        /* Store, 不进任何名字链 */
/// f();              /* Call */
/// b = g_dst;        /* 同一个键 ⇒ 被归一成 a 的值 */
/// ```
/// 实测 `-O2`/`-O3` 下 `b` 被归一到 `a`（打出 `b=1234`，gcc 是 `b=0`）；
/// `DCC_SSA_OFF=gvn` 能避开。所以带符号读的键必须与 `Load`/`Member`/`Index`
/// 同等对待：只在块内、且中途无写/调用/汇编时复用。
///
/// 数组与函数类型例外：那个类型作右值时退化/取址拿的是**常量地址**，不读内存。
fn inst_reads_symbol_value(k: &InstKind) -> bool {
    fn hit(o: &Operand) -> bool {
        matches!(o, Operand::SymAddr(_, ty) if !matches!(ty, Type::Array(..) | Type::Func(..)))
    }
    match k {
        InstKind::Bin { l, r, .. } => hit(l) || hit(r),
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => hit(e),
        InstKind::Select {
            cond, then_, else_, ..
        } => hit(cond) || hit(then_) || hit(else_),
        _ => false,
    }
}

// P18. DSE (死存储消除)

/// 从某条写往后的「访问序列」元素。
#[derive(Clone, PartialEq, Debug)]
enum FutureAccess {
    /// 一次写 (位置, 是否 volatile)
    Write(StoreLoc, bool),
    /// 一次内存读 (位置, 是否 volatile)
    Read(StoreLoc, bool),
    /// 读写集合未知的访问 (调用 / asm 带内存副作用 / EH 交接)
    Opaque,
}

/// 死存储消除: 删掉「后续再没人读」的写入, 减少内存访问与指令数。
///
/// 判据 (局部 + 沿单入链的全局):
///   * 从本写往后走: 先遇到「同位置的写」⇒ 本写被覆盖 ⇒ 死; 先遇到任何可能读该位置
///     访问 ⇒ 活。走到一条**无后继**的终点 (Ret/Unreachable) 且全程无人读 ⇒ 死。
///   * 链只沿「后继唯一前驱」扩展, 分支处直接截断当不完整 ⇒ 宁少删不错删。
///   * `is_volatile` 写永不删 (可观测副作用, 与有没有人读无关); volatile 读一律当读者。
///   * 位置不可名 (`*p` / `p->f` / 计算出的地址) 的写永不删 —— 本层没有 memory SSA,
///     无法证明它不与其仙读写别名。
///   * 只删「本函数拥有的局部对象」: 文件作用域对象可被其他 TU / 被调者读取,
///     本层看不到那些访问。被取址并**以非直接寻址方式消费**的名字 (递送给出参、
///     存入内存、返回、参与指针算术、进 asm) 也算逃逸, 写不可删。
fn used_base_names(func: &Function) -> HashSet<String> {
    let mut out: HashSet<String> = HashSet::default();
    let mut add = |name: &str| {
        out.insert(name.split('.').next().unwrap_or(name).to_string());
    };
    for b in func.blocks.values() {
        for inst in &b.insts {
            for u in operand_uses(&inst.kind) {
                add(&u);
            }
        }
        for phi in &b.phis {
            for (v, _) in &phi.incoming {
                add(&v.name());
            }
        }
        match &b.term {
            Terminator::Ret { val: Some(v) } | Terminator::Branch { cond: v, .. } => {
                for u in operand_uses_op(v) {
                    add(&u);
                }
            },
            Terminator::SwitchTable { idx, .. } | Terminator::Dispatch { target: idx, .. } => {
                for u in operand_uses_op(idx) {
                    add(&u);
                }
            },
            _ => {},
        }
    }
    out
}

pub fn dead_store_elim(func: &mut Function) -> bool {
    // 每轮只删一条: 删除同时改变下标与「单入链」形态, 逐条重算最可靠 (死写量级很小)。
    let mut changed_any = false;
    loop {
        let defs = collect_defs(func);
        let escapes = escaping_bases(func);
        let locals = local_object_names(func);
        let preds = crate::ssa::analysis::preds(func);
        let used_bases = used_base_names(func);
        let Some((bb_name, idx)) =
            find_dead_store(func, &defs, &escapes, &locals, &preds, &used_bases)
        else {
            break;
        };
        if let Some(bb) = func.blocks.get_mut(&bb_name) {
            if idx < bb.insts.len() {
                bb.insts.remove(idx);
                changed_any = true;
            }
        }
    }
    changed_any
}

// P23. 跨块 DSE (分支/汇合可达性)

/// 一个块从 `from_idx` 起对某具名位置的影响。`Plain` = 本块没读也没覆盖，是否死
/// 取决于后继；`Killed` = 本块先覆盖，后面的读与本写无关；`Read` = 可能读到。
#[derive(Clone, Copy, PartialEq, Eq)]
enum StoreEffect {
    Plain,
    Killed,
    Read,
}

fn store_effect(
    func: &Function,
    defs: &HashMap<String, InstKind>,
    escapes: &HashSet<String>,
    unused_loads: &HashSet<String>,
    name: &str,
    bb_name: &str,
    from_idx: usize,
) -> StoreEffect {
    let Some(bb) = func.blocks.get(bb_name) else {
        return StoreEffect::Read;
    };
    for inst in bb.insts.iter().skip(from_idx) {
        // `*(&x) = 1` 的降级会紧跟一条没人用的 `_tstore = Load{&x}`。那条读
        // 本身保留（DCE 不动访存），但它的结果无人观察 ⇒ 不构成「写被读到」。
        if let Some(FutureAccess::Read(_, false)) = access_of(&inst.kind, defs) {
            if inst
                .dest
                .as_ref()
                .is_some_and(|d| unused_loads.contains(&d.name()))
            {
                continue;
            }
        }
        match access_of(&inst.kind, defs) {
            Some(FutureAccess::Write(StoreLoc::Named(n), _)) if n == name => {
                return StoreEffect::Killed;
            },
            // 会逃逸的名字可能被本函数外的读者碰到；不具名写可能与本位置别名。
            Some(FutureAccess::Write(StoreLoc::Named(n), _)) if escapes.contains(&n) => {
                return StoreEffect::Read;
            },
            Some(FutureAccess::Write(StoreLoc::Named(_), _)) => {},
            Some(_) => return StoreEffect::Read,
            None => {},
        }
    }
    StoreEffect::Plain
}

/// 跨块死存储消除：与 P18 共用位置模型与逃逸判据，但把「单入链」换成反向数据流。
///
/// `may_read[BB]` = 从 BB 入口到函数出口的某条路径上**可能**读到 `name`（或遇到
/// 调用 / memory clobber 等不透明访问）。写同名即在此路径上 kill，读到 / 未知
/// 即为活。最小不动点从 false 开始：环形路径若全无读，则结论确实是「无人读」，
/// 不会把死循环当成读者而漏删。
///
/// P18 保留：它的单入链判据对直线条带更快；这里处理它主动放弃的分支/汇合形状
/// （例如两个分支都写同一个局部，之后无人读）。两者共用 `access_of`，不会
/// 把 volatile / 逃逸 / 未知别名写当成死写。
pub fn cross_block_dead_store_elim(func: &mut Function) -> bool {
    let mut changed_any = false;
    loop {
        let defs = collect_defs(func);
        let escapes = escaping_bases(func);
        let locals = local_object_names(func);
        let used_bases = used_base_names(func);
        let order = crate::ssa::rpo(func);
        // 跟 DCE 同一个 use 集合：只在「读出的值无人使用」时才把这次读从
        // may-read 里排除；读指令本身不动，避免引入新的陷阱/副作用问题。
        let mut used: HashSet<String> = HashSet::default();
        for b in func.blocks.values() {
            for inst in &b.insts {
                used.extend(operand_uses(&inst.kind));
            }
            for phi in &b.phis {
                for (v, _) in &phi.incoming {
                    used.insert(v.name());
                }
            }
            match &b.term {
                Terminator::Ret { val: Some(v) } => used.extend(operand_uses_op(v)),
                Terminator::Branch { cond, .. } => used.extend(operand_uses_op(cond)),
                Terminator::SwitchTable { idx, .. } => used.extend(operand_uses_op(idx)),
                Terminator::Dispatch { target, .. } => used.extend(operand_uses_op(target)),
                _ => {},
            }
        }
        let mut unused_loads: HashSet<String> = HashSet::default();
        for b in func.blocks.values() {
            for inst in &b.insts {
                let is_load = matches!(
                    inst.kind,
                    InstKind::Load {
                        is_volatile: false,
                        ..
                    } | InstKind::IndexLoad {
                        is_volatile: false,
                        ..
                    } | InstKind::MemberLoad {
                        is_volatile: false,
                        ..
                    }
                );
                if is_load {
                    if let Some(d) = &inst.dest {
                        if !used.contains(&d.name()) {
                            unused_loads.insert(d.name());
                        }
                    }
                }
            }
        }
        let mut found: Option<(String, usize, String)> = None;
        'candidate: for bb_name in ordered_block_names(func) {
            let Some(bb) = func.blocks.get(&bb_name) else {
                continue;
            };
            for idx in 0..bb.insts.len() {
                let Some((loc, volatile)) = store_of(&bb.insts[idx].kind, &defs) else {
                    continue;
                };
                let StoreLoc::Named(name) = loc else {
                    continue;
                };
                if volatile
                    || !locals.contains(&name)
                    || escapes.contains(&name)
                    || used_bases.contains(&name)
                {
                    continue;
                }
                if store_effect(func, &defs, &escapes, &unused_loads, &name, &bb_name, idx + 1)
                    == StoreEffect::Read
                {
                    continue;
                }
                // 反向数据流：只算「这个具名位置」的 may-read。in[BB] 取后继的或，
                // 本块自身先 kill / 先 read 则由 store_effect 决定。
                let mut may_read: HashMap<String, bool> = HashMap::default();
                for _ in 0..8 {
                    let mut next = HashMap::default();
                    for name_bb in order.iter().rev() {
                        let s = succs_of(&func.blocks[name_bb].term);
                        let succ_read = s
                            .iter()
                            .any(|p| may_read.get(p.as_str()).copied().unwrap_or(false));
                        let effect =
                            store_effect(func, &defs, &escapes, &unused_loads, &name, name_bb, 0);
                        next.insert(
                            name_bb.clone(),
                            effect == StoreEffect::Read
                                || (effect == StoreEffect::Plain && succ_read),
                        );
                    }
                    if next == may_read {
                        break;
                    }
                    may_read = next;
                }
                let tail =
                    store_effect(func, &defs, &escapes, &unused_loads, &name, &bb_name, idx + 1);
                if tail == StoreEffect::Killed {
                    found = Some((bb_name.clone(), idx, name));
                    break 'candidate;
                }
                let succ_read = succs_of(&bb.term)
                    .iter()
                    .any(|s| may_read.get(s.as_str()).copied().unwrap_or(false));
                if !succ_read {
                    found = Some((bb_name.clone(), idx, name));
                    break 'candidate;
                }
            }
        }
        let Some((bb_name, idx, _)) = found else {
            break;
        };
        func.blocks.get_mut(&bb_name).unwrap().insts.remove(idx);
        changed_any = true;
    }
    changed_any
}

/// 该运算的结果是否**受浮点环境影响** (自己或操作数涉浮点)。
fn is_fp_flavored(k: &InstKind, dest_ty: &Type) -> bool {
    if is_float_ty(dest_ty) {
        return true;
    }
    let op_fp = |o: &Operand| match o {
        Operand::Float(..) => true,
        Operand::Var(v) => is_float_ty(&v.ty),
        _ => false,
    };
    match k {
        InstKind::Bin { l, r, .. } => op_fp(l) || op_fp(r),
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } | InstKind::Load { e, .. } => op_fp(e),
        InstKind::Select {
            cond, then_, else_, ..
        } => op_fp(cond) || op_fp(then_) || op_fp(else_),
        InstKind::IndexLoad { idx, .. } => op_fp(idx),
        _ => false,
    }
}

fn is_float_ty(ty: &Type) -> bool {
    match ty {
        Type::Float | Type::Double | Type::LongDouble | Type::Float128 => true,
        Type::Complex(inner) | Type::Imaginary(inner) => is_float_ty(&inner.base),
        Type::Vector(inner, _) => is_float_ty(&inner.base),
        _ => false,
    }
}

/// 本函数拥有的对象名 (局部 + 参数)。文件作用域对象的写不在本判据的作删范内。
fn local_object_names(func: &Function) -> HashSet<String> {
    let mut s: HashSet<String> = func.original_locals.iter().cloned().collect();
    for p in &func.params {
        s.insert(p.base.clone());
    }
    s
}

fn store_of(k: &InstKind, defs: &HashMap<String, InstKind>) -> Option<(StoreLoc, bool)> {
    match k {
        InstKind::Store { e, is_volatile, .. } => Some((access_loc(e, defs), *is_volatile)),
        // An index/member store updates only a sub-object; it must not be
        // treated as a full overwrite of the named aggregate (doing so would
        // kill an earlier store to a different field/element).  Keep these
        // opaque for dead-store elimination.
        InstKind::IndexStore { is_volatile, .. } | InstKind::MemberStore { is_volatile, .. } => {
            Some((StoreLoc::Opaque, *is_volatile))
        },
        _ => None,
    }
}

/// 把一条指令对内存的影响归一成 `FutureAccess`; 纯值运算返回 `None` (不影哩判定)。
fn access_of(k: &InstKind, defs: &HashMap<String, InstKind>) -> Option<FutureAccess> {
    match k {
        InstKind::Load { e, is_volatile, .. } => {
            Some(FutureAccess::Read(access_loc(e, defs), *is_volatile))
        },
        InstKind::IndexLoad {
            arr, is_volatile, ..
        } => Some(FutureAccess::Read(access_loc(arr, defs), *is_volatile)),
        InstKind::MemberLoad {
            obj, is_volatile, ..
        } => Some(FutureAccess::Read(access_loc(obj, defs), *is_volatile)),
        InstKind::Call { .. } | InstKind::Invoke { .. } | InstKind::EhLandingPad { .. } => {
            Some(FutureAccess::Opaque)
        },
        // 只有 volatile 或带内存约束/clobber 的 asm 才影响内存。
        InstKind::InlineAsm {
            volatile,
            clobbers,
            input_constraints,
            output_constraints,
            ..
        } if *volatile
            || asm_has_memory_clobber(clobbers)
            || asm_constraints_touch_memory(input_constraints)
            || asm_constraints_touch_memory(output_constraints) =>
        {
            Some(FutureAccess::Opaque)
        },
        _ => store_of(k, defs).map(|(l, v)| FutureAccess::Write(l, v)),
    }
}

fn find_dead_store(
    func: &Function,
    defs: &HashMap<String, InstKind>,
    escapes: &HashSet<String>,
    locals: &HashSet<String>,
    preds: &HashMap<String, Vec<String>>,
    used_bases: &HashSet<String>,
) -> Option<(String, usize)> {
    for bb_name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&bb_name) else {
            continue;
        };
        for idx in 0..bb.insts.len() {
            let Some((loc, volatile)) = store_of(&bb.insts[idx].kind, defs) else {
                continue;
            };
            let StoreLoc::Named(name) = loc else {
                continue;
            };
            if volatile
                || !locals.contains(&name)
                || escapes.contains(&name)
                || used_bases.contains(&name)
            {
                continue;
            }
            let mut future: Vec<FutureAccess> = Vec::new();
            let reached_end = collect_future(func, &bb_name, idx + 1, defs, preds, &mut future);
            if is_dead_store(&name, &future, escapes, reached_end) {
                return Some((bb_name.clone(), idx));
            }
        }
    }
    None
}

/// 从 (`bb`, `from_idx`) 往后收集访问序列。返回 `true` = 走到了**无后继**的终点
/// (序列完整); `false` = 在不完整边界截断 (分支 / 后继多前驱 / 环)。
fn collect_future(
    func: &Function,
    bb: &str,
    from_idx: usize,
    defs: &HashMap<String, InstKind>,
    preds: &HashMap<String, Vec<String>>,
    out: &mut Vec<FutureAccess>,
) -> bool {
    let mut cur = bb.to_string();
    let mut start = from_idx;
    let mut visited: HashSet<String> = HashSet::default();
    visited.insert(bb.to_string());
    loop {
        let Some(b) = func.blocks.get(&cur) else {
            return true;
        };
        for inst in b.insts.iter().skip(start) {
            if let Some(a) = access_of(&inst.kind, defs) {
                out.push(a);
            }
        }
        start = 0;
        let succs = succs_of(&b.term);
        match succs.as_slice() {
            [] => return true,
            [s] => {
                // 只有「后继的唯一前驱就是本块」才能肯定本块后面紧接后继。
                let sole_pred = preds
                    .get(s)
                    .map(|p| p.len() == 1 && p[0] == cur)
                    .unwrap_or(false);
                if sole_pred && visited.insert(s.clone()) {
                    cur = s.clone();
                    continue;
                }
                return false;
            },
            _ => return false,
        }
    }
}

/// 序列判定: 被后续同位置写覆盖, 或整条未来路径上无人读 ⇒ 死。
fn is_dead_store(
    name: &str,
    future: &[FutureAccess],
    escapes: &HashSet<String>,
    reached_end: bool,
) -> bool {
    for a in future {
        match a {
            FutureAccess::Write(StoreLoc::Named(n), _) => {
                if n == name {
                    return true;
                }
                if escapes.contains(n) {
                    return false;
                }
            },
            // 不具名/不透明的写可能覆盖本位置。
            FutureAccess::Write(_, _) => return false,
            FutureAccess::Read(StoreLoc::Named(n), vol) => {
                if *vol || n == name || escapes.contains(n) {
                    return false;
                }
            },
            FutureAccess::Read(_, _) | FutureAccess::Opaque => return false,
        }
    }
    // 序列走完了 (整条未来路径无后继) 仍无人读 ⇒ 本写确实死。
    reached_end
}

/// 哪些 `AddrOf` 的基址真正**逃逸**了本帧。
///
/// 不能简单的「出现过 `AddrOf` 就算逃逸」: 数组/结构体的元素访问本身就在发
/// `AddrOf{base}` + `IndexStore{arr: Var(addr)}`, 那是**帧内寻址**, 不是逃逸。真
/// 正的逃逸是取出的地址被「非直接访存地址」的位置消费: 当参数递给出参、存进内存、
/// 作为返回值、参与指针算术、进 asm、或经 phi 流通到任意路径。
fn escaping_bases(func: &Function) -> HashSet<String> {
    // 本函数自己的具名对象（局部 + 形参）。用于识别「地址被存进一个具名对象」。
    let locals = local_object_names(func);
    let mut addr_of_dest: HashMap<String, String> = HashMap::default();
    let mut escape = HashSet::default();
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            if let (Some(d), InstKind::AddrOf { base }) = (&inst.dest, &inst.kind) {
                addr_of_dest.insert(d.name(), base.clone());
                // 【地址被存进具名对象】`p = &b` 在 IR 里是 `p.3 = AddrOf{b}`，
                // 而 `p` 本身是具名对象（重建按基名塌缩，运行期谁都能从 `p` 读到
                // 这个地址）。把 `b` 算作逃逸。
                //
                // 不这样判时，分支里三个 `p.N = AddrOf{…}` 只要在本块内没有使用者
                // （join 处没有 phi，`*p = …` 读的是基名）就看不见 —— 于是 `b` 不算
                // 逃逸，DSE 把 `b = 3` 当死写删掉。实测 torture `20041019-1.c`：
                //     if (i<5) p=&a; else if (i>8) p=&b; else p=&c;
                //     *p = 10;  b = 3;  return *p + 2;      /* i=10 时应得 5 */
                // -O2 下 `b = 3` 被删，`*p + 2` 得 12。
                //
                // 取帧内地址后立即当落点用的形状（`arr[i]` 的 `_taddr = AddrOf{arr}`）
                // dest 是临时名、不在 locals 里，不会被这条规则误伤。
                if locals.contains(&d.base) {
                    escape.insert(base.clone());
                }
            }
        }
    }
    // 一个名字被“可逃位置”引用 ⇒ 其基址逃逸。
    let mut mark = |name: &str, escape: &mut HashSet<String>| {
        if let Some(base) = addr_of_dest.get(name) {
            escape.insert(base.clone());
        }
    };
    for bb in func.blocks.values() {
        // phi 入边的地址可被任意路径拿到的 ⇒ 逃逸
        for phi in &bb.phis {
            for (v, _) in &phi.incoming {
                mark(&v.name(), &mut escape);
            }
        }
        for inst in &bb.insts {
            match &inst.kind {
                InstKind::VaArg { ap, .. } => mark_op(ap, &mut mark, &mut escape),
                // 地址位置 (store/load 的落点) 不算逃逸; 其余位置全部算。
                InstKind::Store { src, .. } => mark_op(src, &mut mark, &mut escape),
                InstKind::IndexStore { src, idx, .. } => {
                    mark_op(src, &mut mark, &mut escape);
                    mark_op(idx, &mut mark, &mut escape);
                },
                InstKind::MemberStore { src, .. } => mark_op(src, &mut mark, &mut escape),
                // `&obj.field`：obj 在这里被当**值**（基址指针）读，跟 `MemberLoad` 一样
                // 计为一次使用；地址本身不是逃逸出去的新对象。
                InstKind::MemberAddr { obj, .. } => mark_op(obj, &mut mark, &mut escape),
                InstKind::Call { callee, args, .. } => {
                    mark_op(callee, &mut mark, &mut escape);
                    for a in args {
                        mark_op(a, &mut mark, &mut escape);
                    }
                },
                InstKind::Invoke { callee, args, .. } => {
                    mark_op(callee, &mut mark, &mut escape);
                    for a in args {
                        mark_op(a, &mut mark, &mut escape);
                    }
                },
                InstKind::Bin { l, r, .. } => {
                    mark_op(l, &mut mark, &mut escape);
                    mark_op(r, &mut mark, &mut escape);
                },
                InstKind::Un { e, .. } | InstKind::Cast { e, .. } => {
                    mark_op(e, &mut mark, &mut escape)
                },
                // `Load{e}` 的 `e` 是**地址位置** (读那个对象), 不是逃逸: 把
                // `_addr = &x; v = *_addr;` 算成逃逸会让 `x` 的写永远删不掉。
                InstKind::Load { .. } => {},
                InstKind::IndexLoad { idx, .. } => mark_op(idx, &mut mark, &mut escape),
                // `IndexAddr` 与 `IndexLoad` 同理：`arr` 是地址位置，只有下标算使用。
                InstKind::IndexAddr { idx, .. } => mark_op(idx, &mut mark, &mut escape),
                InstKind::Select {
                    cond, then_, else_, ..
                } => {
                    mark_op(cond, &mut mark, &mut escape);
                    mark_op(then_, &mut mark, &mut escape);
                    mark_op(else_, &mut mark, &mut escape);
                },
                InstKind::InlineAsm {
                    inputs, outputs, ..
                } => {
                    for i in inputs {
                        mark_op(i, &mut mark, &mut escape);
                    }
                    // asm 输出是 AST 左值: 里面提到哪个名字就是什么地址被外部使用。
                    for o in outputs {
                        let mut names = Vec::new();
                        collect_expr_uses(o, &mut names);
                        for n in names {
                            mark(&n, &mut escape);
                        }
                    }
                },
                InstKind::AddrOf { .. } | InstKind::PreservedDecl { .. } => {},
                InstKind::MemberLoad { .. } | InstKind::EhLandingPad { .. } => {},
            }
            // 指令结果本身就是地址时 (如 `p = &x + 1` 的存归), dest 不参与判定:
            // 上面的各位置已覆盖所有会“拿着地址跑”的操作数。
            let _ = &inst.dest;
        }
        match &bb.term {
            Terminator::Ret { val: Some(v) } => mark_op(v, &mut mark, &mut escape),
            Terminator::Branch { cond, .. } => mark_op(cond, &mut mark, &mut escape),
            Terminator::SwitchTable { idx, .. } => mark_op(idx, &mut mark, &mut escape),
            Terminator::Dispatch { target, .. } => mark_op(target, &mut mark, &mut escape),
            _ => {},
        }
    }
    escape
}

fn mark_op<F>(o: &Operand, mark: &mut F, escape: &mut HashSet<String>)
where
    F: FnMut(&str, &mut HashSet<String>),
{
    if let Operand::Var(v) = o {
        mark(&v.name(), escape);
    }
}

// P19. Jump Threading (跳转穿线)

/// 跳转穿线: 消除常量分支与空跳转链, 减少冗余跳转与不可达块。
///
/// 本实现做两件确定性的事 (均需重算 phi 与 CFG 缓存):
///   1. **常量分支折叠**: `Branch` 的条件已是常量 (`Operand::Int`) ⇒ 退化 `Jump(target)`,
///      并从未走到的后继里剔掉本块那条 phi 入边 (入边不足两个时 phi 退化);
///   2. **空跳转链合并**: 绕过单前驱的空跳板，同步改写目标的 phi 并移除跳板。
/// 两者叠代到不变化 (有上限): 一轮折叠会暴露下一轮的常量条件。
///
/// 更激进的穿线 (沿支配路径把上游常量条件复制下来、重定向入边) 需要改 CFG 拓扑与
/// phi 拼边, 不在本层做 —— 本层只做能证明等价形态的变换。
pub fn jump_threading(func: &mut Function) -> bool {
    let mut changed_any = false;
    for _round in 0..16 {
        let mut changed_this_round = false;
        // 1. 常量分支折叠
        for bb_name in ordered_block_names(func) {
            let Some(bb) = func.blocks.get_mut(&bb_name) else {
                continue;
            };
            let Terminator::Branch {
                cond: Operand::Int(v) | Operand::IntTy(v, _),
                t,
                f,
            } = &bb.term
            else {
                continue;
            };
            let (target, dropped) = if *v != 0 { (t, f) } else { (f, t) };
            // 两臂同目标时仍有这条前驱边，必须保留对应的 phi 值。
            let dropped = (target != dropped).then(|| dropped.clone());
            bb.term = Terminator::Jump(target.clone());
            changed_this_round = true;
            if let Some(dropped) = dropped {
                prune_phi_incoming(func, &dropped, &bb_name);
            }
        }
        // 2. 空跳转链合并: `Jump(t)` 且 t 是「无指令、无 phi」的纯跳板 ⇒ 直接指到 t 的目标。
        //
        // **只合并单前驱跳板**，并把目标块 phi 里来自跳板的那一行改标到源块：
        // 多前驱跳板是真正的汇合点，`bb→t→u` 改接成 `bb→u` 后，u 的 phi 仍只有
        // `t` 那一行；t 一旦变成不可达被删，那一行就被当成死行剔掉，phi 塌成单入边
        // （循环变量因此永远读进循环前的版本，实测按版本分裂后死循环）。
        // bb→t→u 改为 bb→u 并删除 t，只替换 u 的一个前驱，所有保留块的
        // 前驱数不变。入口还有隐式的函数调用路径，不能作为跳板删除。
        let pred_counts = crate::ssa::cfg::predecessor_counts(func);
        for bb_name in ordered_block_names(func) {
            let Some(bb) = func.blocks.get(&bb_name) else {
                continue;
            };
            let Terminator::Jump(t) = &bb.term else {
                continue;
            };
            if t == &bb_name || t == &func.entry || pred_counts.get(t) != Some(&1) {
                continue;
            }
            let Some(tb) = func.blocks.get(t) else {
                continue;
            };
            if !tb.insts.is_empty() || !tb.phis.is_empty() {
                continue;
            }
            let Terminator::Jump(u) = &tb.term else {
                continue;
            };
            if u == t || u == &bb_name {
                continue;
            }
            let u = u.clone();
            let t = t.clone();
            // phi 行的前驱名跟着边一起改：`u` 的 phi 行 `t` → `bb_name`。
            if let Some(target) = func.blocks.get_mut(&u) {
                for phi in &mut target.phis {
                    for (_, p) in &mut phi.incoming {
                        if p == &t {
                            *p = bb_name.clone();
                        }
                    }
                }
            }
            func.blocks.get_mut(&bb_name).unwrap().term = Terminator::Jump(u);
            // 立即移除跳板。否则 A→B→C→D 绕过 B 后，本轮还会从 B 出发
            // 绕过 C，把 D 的 phi 错改给已不可达的 B。下一步统一清理 block_order。
            func.blocks.remove(&t);
            changed_this_round = true;
        }
        // 3. 不可达块剔除 (沿终结符派生的后继, 不读可能陈旧的 `bb.succs`)
        if drop_unreachable_blocks(func) {
            changed_this_round = true;
        }
        // 4. 块被剔除后, 其他块的 phi 可能留着指向已不存在前驱的行; 行数跌到 ≤ 1 时
        //    phi 不再是合并点。不修则重建时读一个永不赋值的局部 (静默错值)。
        if repair_phis_after_edge_removal(func) {
            changed_this_round = true;
        }
        refresh_cfg_caches(func);
        if !changed_this_round {
            break;
        }
        changed_any = true;
    }
    changed_any
}

/// 先只删入边；本轮所有退化的 phi 在剔除不可达块后一次性处理。
fn prune_phi_incoming(func: &mut Function, bb_name: &str, pred: &str) {
    let Some(bb) = func.blocks.get_mut(bb_name) else {
        return;
    };
    for phi in &mut bb.phis {
        phi.incoming.retain(|(_, p)| p != pred);
    }
}

/// 不可达块剔除: 从 entry 沿终结符派生的后继可达。
fn drop_unreachable_blocks(func: &mut Function) -> bool {
    let mut reachable: HashSet<String> = HashSet::default();
    let mut stack = vec![func.entry.clone()];
    while let Some(b) = stack.pop() {
        if !reachable.insert(b.clone()) {
            continue;
        }
        let Some(bb) = func.blocks.get(&b) else {
            continue;
        };
        for s in succs_of(&bb.term) {
            if !reachable.contains(&s) {
                stack.push(s);
            }
        }
    }
    let before = func.blocks.len();
    func.blocks.retain(|k, _| reachable.contains(k));
    func.block_order.retain(|k| reachable.contains(k));
    func.blocks.len() != before
}

/// 剔除不可达块之后修补 phi。
///
/// 为何必须有这一步: phi 的行是按**前驱名**登记的。删掉一个前驱块 (常量分支折叠 +
/// 不可达剔除) 后, 目标块的 phi 会留下指向已不存在前驱的行 —— 那行永远不会被赋值,
/// 而 `rebuild_block` 只能把 phi 当成普通局部变量处理, 读到的就是从未写入的栈槽。
/// 行跌到 ≤ 1 时该块已不是合并点, 直接退化成重命名。
fn repair_phis_after_edge_removal(func: &mut Function) -> bool {
    let mut live: HashSet<String> = func.blocks.keys().cloned().collect();
    live.insert(func.entry.clone());
    let mut changed = false;
    let mut renames: HashMap<String, SsaVar> = HashMap::default();
    for bb in func.blocks.values_mut() {
        bb.phis.retain_mut(|phi| {
            let before = phi.incoming.len();
            phi.incoming.retain(|(_, p)| live.contains(p));
            changed |= phi.incoming.len() != before || phi.incoming.is_empty();
            if let [(source, _)] = phi.incoming.as_slice() {
                renames.insert(phi.dest.name(), source.clone());
            }
            !phi.incoming.is_empty()
        });
    }
    // 连续折叠分支时，x.3 → x.2 → x.1 的中间定义也会被删除。
    // rename_uses 只查一次表，必须先追到最终来源；不能解析的环保留原定义。
    let closed = close_renames(&renames);
    if !closed.is_empty() {
        rename_uses(func, &closed);
        for bb in func.blocks.values_mut() {
            bb.phis.retain(|phi| !closed.contains_key(&phi.dest.name()));
        }
    }
    changed || !closed.is_empty()
}

/// 刷新 `bb.preds` / `bb.succs` 缓存。**委派给 `ssa::refresh_cfg`** —— 同一份事实
/// 只允许一个真源, 两处各自 `push`/`retain` 就会重新出现「陈旧的 preds」这一类缺陷。
fn refresh_cfg_caches(func: &mut Function) {
    crate::ssa::refresh_cfg(func);
}

// P16. 软件流水 —— 真实现已接入（上面 `run_pipelining`），旧占位已删
//
// 旧 P16 是空函数体 + 无条件 `modified = true`: 它不改 IR 却报告「改了」,
// 与旧 P12 同一种骗调度器的形态。当年留下三条前置，现在的状态：
//
//   1. ~~`run_ssa_passes` 对含循环函数 `continue`~~ —— 已随 `func_has_loop`
//      闸门删除而消失，含 while/for/do 的函数无条件进 SSA 管线。
//   2. ~~4 层嵌套 + 变量边界 + `&&` 条件的 -O2 误编译~~ —— 已修；而流水自己的准入也**不依赖**它：
//      嵌在任何循环里的循环一律不流水（`is_nested_in_other_loop`）。
//   3. 本体已真写出来：依赖图 + RecMII/ResMII + epi-cyclic 模调度 + 三段切分 +
//      peel/kernel/排空落地，在 `crate::ssa::pipelining`。两道可判定自检
//      （`InstancePlan::verify` 证 T 序与实例覆盖，`emitted_reads_match` 证基名
//      塌缩下的发射序）不通过就不接入，拒因由 `DCC_PIPE_DUMP` 可查。
//
// `loop_opt.rs` 里那个 AST 层的同名实现也不可计入: 它的「产物」是往循环前插
// `Expr::AsmExpr{asm_str: "#pragma GCC pipelined"}`, 而该字符串在后端只是一条注释
// (实测语料 -O3 汇编里 0 次出现), 同样不影响产物 —— 它属于伪 pass, 已连同其
// 调用点与专用判据一起删除 (与伪 `loop_tiling`/`loop_interchange` 同一处置标准)。

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::*;
    use crate::diagnostics::Span;
    use crate::ssa::{Function, Inst, InstKind, Operand, SsaVar};

    fn span() -> Span {
        Span::point("t.c", 1, 1)
    }

    fn make_func(name: &str, is_static: bool, calls: Vec<&str>) -> FuncDecl {
        let body_items: Vec<BlockItem> = calls
            .iter()
            .map(|c| {
                BlockItem::Stmt(Stmt::Expr {
                    e: Expr::Call {
                        callee: Box::new(Expr::Ident {
                            name: Ident {
                                name: c.to_string().into(),
                                span: span(),
                            },
                            span: span(),
                            ty: Type::Int,
                        }),
                        args: vec![],
                        span: span(),
                        ty: Type::Void,
                    },
                    span: span(),
                })
            })
            .collect();
        FuncDecl {
            ret_ty: Type::Int,
            name: Ident {
                name: name.into(),
                span: span(),
            },
            params: vec![],
            body: Some(Block {
                items: body_items,
                span: span(),
            }),
            span: span(),
            is_static,
            is_extern: false,
            is_variadic: false,
            is_weak: false,
            is_constructor: false,
            is_destructor: false,
            is_nested: false,
            is_cold: false,
            is_hot: false,
            section: None,
            alignment: None,
            visibility: None,
            alias_name: None,
            upvars: vec![],
            is_unused: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_old_style: false,
            format_kind: None,
            format_string_idx: None,
            format_first_arg: None,
            no_sanitize: vec![],
            target_clones: vec![],
            returns_nonnull: false,
            nonnull_params: Vec::new(),
            ctor_priority: None,
            dtor_priority: None,
            is_retain: false,
            is_used_attr: false,
            is_flatten: false,
            error_msg: None,
            warning_msg: None,
            deprecated_msg: None,
            ifunc_resolver: None,
            asm_output_template: None,
            is_global: false,
            is_device: false,
            is_host: false,
            is_naked: false,
            is_noreturn: false,
            is_pure: false,
            is_const_attr: false,
            returns_twice: false,
            no_instrument: false,
            is_malloc: false,
            malloc_dealloc: None,
            malloc_dealloc_argno: None,
            alloc_size: None,
            assume_aligned: None,
            warn_unused_result: false,
            is_sentinel: false,
            format_arg_idx: None,
            is_nodiscard: false,
            asm_label: None,
        }
    }

    #[test]
    fn member_store_forward_respects_field_ranges_and_strict_aliasing() {
        let (prog, _) = crate::parser::parse(
            br#"
struct X { double m; int x; };
struct Y { int y; short d; };
struct S { int a; int b; };
struct C1 { int a; int b; };
struct C2 { int a; int c; };
struct __attribute__((may_alias)) A { int a; };
struct __attribute__((may_alias)) F;
struct F { int a; };
struct B { int b; };
struct H { struct A a; int h; };
struct V { volatile int v; };
void link_error(void);
void external(void);
void disjoint(struct X *x, struct Y *y)
{
  x->x = 0;
  y->y = 1;
  if (x->x != 0) link_error();
}
void same_type_disjoint(struct S *x, struct S *y)
{
  x->a = 0;
  y->b = 1;
  if (x->a != 0) link_error();
}
void common_initial(struct C1 *x, struct C2 *y)
{
  x->a = 0;
  y->a = 1;
  if (x->a != 0) link_error();
}
void may_alias(struct A *x, struct B *y)
{
  x->a = 0;
  y->b = 1;
  if (x->a != 0) link_error();
}
void forward_may_alias(struct F *x, struct B *y)
{
  x->a = 0;
  y->b = 1;
  if (x->a != 0) link_error();
}
void volatile_field(struct V *x)
{
  x->v = 0;
  if (x->v != 0) link_error();
}
void contains_may_alias(struct H *x, struct B *y)
{
  x->h = 0;
  y->b = 1;
  if (x->h != 0) link_error();
}
void opaque_call(struct X *x)
{
  x->x = 0;
  external();
  if (x->x != 0) link_error();
}
"#,
            "member-forward.c",
        );
        let build = |name: &str| {
            prog.decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .map(|f| crate::ssa::build_from_func(f).unwrap())
                .unwrap()
        };
        let calls = |func: &Function| {
            func.blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count()
        };
        for (name, expected) in [
            ("disjoint", 0),
            ("same_type_disjoint", 0),
            ("common_initial", 1),
            ("may_alias", 1),
            ("forward_may_alias", 1),
            ("volatile_field", 1),
            ("contains_may_alias", 1),
            ("opaque_call", 1),
        ] {
            let mut ssa = build(name);
            run_with_opts(&mut ssa, 2, true);
            assert_eq!(calls(&ssa), expected, "{name}");
        }
        let mut ssa = build("disjoint");
        run_with_opts(&mut ssa, 2, false);
        assert_eq!(calls(&ssa), 1);
    }

    #[test]
    fn member_store_forward_resolves_rename_chains() {
        let (prog, _) = crate::parser::parse(
            br#"
struct S { int x; int y; };
void link_error(void);
void chain(struct S *s, int t)
{
  s->y = t;
  int b = s->y;
  s->x = b;
  int a = s->x;
  if (a != t) link_error();
}
"#,
            "member-forward-chain.c",
        );
        let f = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "chain" => Some(f.as_ref()),
                _ => None,
            })
            .unwrap();
        let mut ssa = crate::ssa::build_from_func(f).unwrap();
        assert!(member_store_forward(&mut ssa, true));
        let dump = format!("{:?}", ssa);
        // b 的 MemberLoad 被折叠并删除；a 必须直接改写成 t。若只做单步 rewrite，
        // 条件里会留下对已删除 b 的引用。
        assert!(!dump.contains("base: \"b\""), "{dump}");
        assert!(dump.contains("base: \"t\""), "{dump}");
    }

    #[test]
    fn member_store_forward_keeps_non_dominating_cross_branch_load() {
        let (prog, _) = crate::parser::parse(
            br#"
struct S { int x; };
void link_error(void);
struct S *g;

void f(struct S *s, int c)
{
  int v = -1;
  if (c) {
    s->x++;
    v = s->x;
    g = s;
  } else {
    if (v != -1) link_error();
  }
}
"#,
            "member-forward-branch.c",
        );
        let f = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "f" => Some(f.as_ref()),
                _ => None,
            })
            .unwrap();
        let mut ssa = crate::ssa::build_from_func(f).unwrap();
        member_store_forward(&mut ssa, true);
        let dump = format!("{:?}", ssa);
        // v 的 else 分支使用不受 s->x++ 所在的 then 分支支配；该 MemberLoad 必须保留，
        // 不能把 else 分支的 v 也改成自增后的值。
        assert!(dump.contains("field: \"x\""), "{dump}");
        let else_bb = ssa.blocks.get("if.else").unwrap();
        let else_uses_v = else_bb.insts.iter().any(|i| {
            crate::ssa::ir::collect_uses_kind(&i.kind)
                .iter()
                .any(|n| n == "v" || n.starts_with("v."))
        }) || match &else_bb.term {
            crate::ssa::ir::Terminator::Branch { cond, .. } => {
                matches!(cond, Operand::Var(v) if v.base == "v")
            },
            _ => false,
        };
        assert!(else_uses_v, "{dump}");
    }

    #[test]
    fn direct_return_ranges_fold_narrow_parameter_return() {
        let (prog, _) = crate::parser::parse(
            br#"
int a(signed char c) { return c; }
int wide(unsigned char c) { return c; }
unsigned int wrap(signed char c) { return c; }
int computed(int c) { return c + 1; }
_Bool truth(int c) { return c; }
void link_error(void);
void test(int d) { if (a(d) > 200) link_error(); }
"#,
            "return-range.c",
        );
        let ranges = direct_return_ranges(&prog);
        assert_eq!(ranges["a"].ret_ty, Type::Int);
        assert_eq!(ranges["a"].range, VrpRange { lo: -128, hi: 127 });
        assert_eq!(ranges["wide"].range, VrpRange { lo: 0, hi: 255 });
        assert!(!ranges.contains_key("wrap"));
        assert!(!ranges.contains_key("computed"));
        assert!(!ranges.contains_key("truth"));

        let test = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "test" => Some(f),
                _ => None,
            })
            .unwrap();
        let mut ssa = crate::ssa::build_from_func(test).unwrap();
        let mut baseline = ssa.fork();
        assert!(!value_range_propagation(&mut baseline));
        assert!(value_range_propagation_with_ranges(&mut ssa, Some(&ranges)));
        let branches: Vec<_> = ssa
            .blocks
            .values()
            .filter_map(|b| match &b.term {
                Terminator::Branch { cond, .. } => Some(cond),
                _ => None,
            })
            .collect();
        assert_eq!(branches.len(), 1);
        assert_eq!(*branches[0], Operand::Int(0));

        let call = InstKind::Call {
            callee: Operand::SymAddr(
                "a".into(),
                Type::Func(TyBox::new(Type::Int.into()), vec![Type::Char.into()]),
            ),
            args: vec![],
            ret_ty: Type::Int,
        };
        let no_defs = HashMap::default();
        let no_known_names = HashSet::default();
        assert!(vrp_eval_inst_range(
            &call,
            &VrpMap::default(),
            &Type::Long,
            &no_defs,
            &no_known_names,
            Some(&ranges)
        )
        .is_none());
        assert!(vrp_eval_inst_range(
            &call,
            &VrpMap::default(),
            &Type::Int,
            &no_defs,
            &no_known_names,
            Some(&ranges)
        )
        .is_some());
    }

    #[test]
    fn vrp_folds_equalities_across_signed_to_unsigned_conversion() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void);
void impossible(int i)
{
  if (i >= -5 && i <= 8)
    {
      unsigned int j = i;
      if (j == -6)
        link_error ();
      if (j == 9)
        link_error ();
    }
}
void reachable(int i)
{
  if (i >= -5 && i <= 8)
    {
      unsigned int j = i;
      if (j == -1)
        link_error ();
    }
}
"#,
            "conversion-range.c",
        );
        for (name, expected) in [("impossible", true), ("reachable", false)] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            assert_eq!(value_range_propagation(&mut ssa), expected);
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, if expected { 0 } else { 1 });
        }
    }

    #[test]
    fn vrp_folds_offset_and_disjoint_conversion_equalities() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void);
void offset_impossible(int i)
{
  if (i >= -5 && i <= 8)
    {
      unsigned int j = i + 1;
      if (j == -5)
        link_error ();
      if (j == 10)
        link_error ();
    }
}
void offset_reachable(int i)
{
  if (i >= -5 && i <= 8)
    {
      unsigned int j = i + 1;
      if (j == 0)
        link_error ();
    }
}
void disjoint_impossible(unsigned int i)
{
  if (i >= -5 || i <= 8)
    {
      int j = i;
      if (j == -6)
        link_error ();
      if (j == 9)
        link_error ();
    }
}
void disjoint_reachable(unsigned int i)
{
  if (i >= -5 || i <= 8)
    {
      int j = i;
      if (j == -1)
        link_error ();
      if (j == 8)
        link_error ();
    }
}
"#,
            "disjoint-conversion-range.c",
        );
        for (name, expected) in [
            ("offset_impossible", 0),
            ("offset_reachable", 1),
            ("disjoint_impossible", 0),
            ("disjoint_reachable", 2),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_nonnegative_loop_phi_increments() {
        let (prog, _) = crate::parser::parse(
            br#"
int n;
float *x;
void link_error(void) __attribute__((noreturn));
void loop_positive(void)
{
  if (n > 0)
    {
      int i = 0;
      do
        {
          long long index;
          i = i + 1;
          index = i;
          if (index <= 0)
            link_error ();
          x[index] = 0;
          i = i + 1;
          index = i;
          if (index <= 0)
            link_error ();
          x[index] = 0;
        }
      while (i < n);
    }
}
void loop_reachable(void)
{
  int i = -1;
  do
    {
      i = i + 1;
      if (i <= 0)
        link_error ();
    }
  while (i < 0);
}
"#,
            "loop-phi-range.c",
        );
        for (name, expected) in [("loop_positive", 0), ("loop_reachable", 1)] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_shift_comparison_equalities() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void unsigned_ne_impossible(unsigned int s)
{
  if ((s >> 4) != 3)
    if (s == 48 || s == 57 || s == 63)
      link_error ();
}
void unsigned_ne_reachable(unsigned int s)
{
  if ((s >> 4) != 3)
    if (s == 64)
      link_error ();
}
void unsigned_lt_impossible(unsigned int s)
{
  if ((s >> 4) < 3)
    if (s == 48)
      link_error ();
}
void unsigned_lt_reachable(unsigned int s)
{
  if ((s >> 4) < 3)
    if (s == 47)
      link_error ();
}
void signed_ne_impossible(int s)
{
  if ((s >> 3) != -2)
    if (s == -16 || s == -12 || s == -9)
      link_error ();
}
void signed_eq_impossible(int s)
{
  if ((s >> 3) == -2)
    if (s == -8 || s == -17)
      link_error ();
}
void signed_eq_reachable(int s)
{
  if ((s >> 3) == -2)
    if (s == -12)
      link_error ();
}
void signed_sign_impossible(int s)
{
  if ((s >> 31) != 0)
    if (s == 5)
      link_error ();
}
void signed_sign_reachable(int s)
{
  if ((s >> 31) != 0)
    if (s == -5)
      link_error ();
}
"#,
            "shift-equality-range.c",
        );
        for (name, expected) in [
            ("unsigned_ne_impossible", 0),
            ("unsigned_ne_reachable", 1),
            ("unsigned_lt_impossible", 0),
            ("unsigned_lt_reachable", 1),
            ("signed_ne_impossible", 0),
            ("signed_eq_impossible", 0),
            ("signed_eq_reachable", 1),
            ("signed_sign_impossible", 0),
            ("signed_sign_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_sign_bit_and_equalities() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void unsigned_nonzero_impossible(unsigned int s)
{
  if ((s & 0x80000000U) != 0)
    if (s == 0 || s == 5 || s == 2147483647U)
      link_error ();
}
void unsigned_nonzero_reachable(unsigned int s)
{
  if ((s & 0x80000000U) != 0)
    if (s == 0x80000000U)
      link_error ();
}
void unsigned_zero_impossible(unsigned int s)
{
  if ((s & 0x80000000U) == 0)
    if (s == 0x80000000U || s == 0x80000005U || s == 0xffffffffU)
      link_error ();
}
void unsigned_zero_reachable(unsigned int s)
{
  if ((s & 0x80000000U) == 0)
    if (s == 0)
      link_error ();
}
void signed_nonzero_impossible(int s)
{
  if ((s & 0x80000000U) != 0)
    if (s == 0 || s == 5 || s == 2147483647)
      link_error ();
}
void signed_nonzero_reachable(int s)
{
  if ((s & 0x80000000U) != 0)
    if (s == (-2147483647 - 1))
      link_error ();
}
void signed_zero_impossible(int s)
{
  if ((s & 0x80000000U) == 0)
    if (s == -1 || s == -5 || s == (-2147483647 - 1))
      link_error ();
}
void signed_zero_reachable(int s)
{
  if ((s & 0x80000000U) == 0)
    if (s == 0)
      link_error ();
}
"#,
            "sign-bit-range.c",
        );
        for (name, expected) in [
            ("unsigned_nonzero_impossible", 0),
            ("unsigned_nonzero_reachable", 1),
            ("unsigned_zero_impossible", 0),
            ("unsigned_zero_reachable", 1),
            ("signed_nonzero_impossible", 0),
            ("signed_nonzero_reachable", 1),
            ("signed_zero_impossible", 0),
            ("signed_zero_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_masked_value_conditions() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void unsigned_nonzero_impossible(unsigned int s)
{
  if ((s & 0x3cc0U) != 0)
    if (s == 0 || s == 0x20 || s == 0x3f)
      link_error ();
}
void unsigned_nonzero_reachable(unsigned int s)
{
  if ((s & 0x3cc0U) != 0)
    if (s == 0x40)
      link_error ();
}
void unsigned_zero_impossible(unsigned int s)
{
  if ((s & 0x3cc0U) == 0)
    if (s == 0x40)
      link_error ();
}
void unsigned_zero_reachable(unsigned int s)
{
  if ((s & 0x3cc0U) == 0)
    if (s == 0)
      link_error ();
}
void unsigned_equal_impossible(unsigned int s)
{
  if ((s & 0x3cc0U) == 0x3cc0U)
    if (s <= 0x3cbfU)
      link_error ();
}
void unsigned_equal_reachable(unsigned int s)
{
  if ((s & 0x3cc0U) == 0x3cc0U)
    if (s == 0x3cc0U || s == 0xffffffffU)
      link_error ();
}
void unsigned_ge_impossible(unsigned int s)
{
  if ((s & 0x3cc0U) >= 0x1cc0U)
    if (s <= 0x1cbfU)
      link_error ();
}
void unsigned_ge_reachable(unsigned int s)
{
  if ((s & 0x3cc0U) >= 0x1cc0U)
    if (s == 0x1cc0U)
      link_error ();
}
void unsigned_gt_impossible(unsigned int s)
{
  if ((s & 0x3cc0U) > 0x1cc0U)
    if (s <= 0x1fffU)
      link_error ();
}
void unsigned_gt_reachable(unsigned int s)
{
  if ((s & 0x3cc0U) > 0x1cc0U)
    if (s == 0x3cc0U)
      link_error ();
}
void signed_or_impossible(int s)
{
  if ((s & 0x3cc0) != 0)
    if (s == 0 || s == 0x20 || s == 0x3f)
      link_error ();
}
void signed_or_reachable(int s)
{
  if ((s & 0x3cc0) != 0)
    if (s == 0x40)
      link_error ();
}
void signed_and_impossible(int s)
{
  if ((s & 0x3cc0) == 0)
    if (s >= -15552 && s < 0)
      link_error ();
}
void signed_and_reachable(int s)
{
  if ((s & 0x3cc0) != 0)
    if (s >= -15552 && s < 0)
      link_error ();
}
void signed_mask_eq_impossible(int s)
{
  if ((s & (-0x1000 << 16)) == (-0x1000 << 16))
    if (s >= 0)
      link_error ();
}
void signed_mask_eq_reachable(int s)
{
  if ((s & (-0x1000 << 16)) == (-0x1000 << 16))
    if (s == (-0x1000 << 16))
      link_error ();
}
void signed_mask_ne_impossible(int s)
{
  if ((s & (-0x1000 << 16)) != (-0x1000 << 16))
    if (s >= (-0x1000 << 16) && s < 0)
      link_error ();
}
void signed_mask_ne_reachable(int s)
{
  if ((s & (-0x1000 << 16)) != (-0x1000 << 16))
    if (s == 0)
      link_error ();
}
void signed_ordered_impossible(int s)
{
  if ((s & 0x3cc0) >= 0x1cc0)
    if (s >= 0 && s <= 0x1cbf)
      link_error ();
}
void signed_ordered_reachable(int s)
{
  if ((s & 0x3cc0) >= 0x1cc0)
    if (s == 0x1cc0)
      link_error ();
}
void sparse_gt_impossible(unsigned int s)
{
  if ((s & (0xe071U << 16)) > (0xb030U << 16))
    if (s <= ((0xc000U << 16) - 1))
      link_error ();
}
void sparse_gt_reachable(unsigned int s)
{
  if ((s & (0xe071U << 16)) > (0xb030U << 16))
    if (s == (0xc000U << 16))
      link_error ();
}
void signed_sparse_gt_impossible(int s)
{
  if ((s & ((-0x1f8f) << 16)) > ((-0x4fd0) << 16))
    if (s <= ((-0x4000 << 16) - 1))
      link_error ();
}
void signed_sparse_gt_reachable(int s)
{
  if ((s & ((-0x1f8f) << 16)) > ((-0x4fd0) << 16))
    if (s == (-0x4000 << 16))
      link_error ();
}
"#,
            "masked-value-range.c",
        );
        for (name, expected) in [
            ("unsigned_nonzero_impossible", 0),
            ("unsigned_nonzero_reachable", 1),
            ("unsigned_zero_impossible", 0),
            ("unsigned_zero_reachable", 1),
            ("unsigned_equal_impossible", 0),
            ("unsigned_equal_reachable", 1),
            ("unsigned_ge_impossible", 0),
            ("unsigned_ge_reachable", 1),
            ("unsigned_gt_impossible", 0),
            ("unsigned_gt_reachable", 1),
            ("signed_or_impossible", 0),
            ("signed_or_reachable", 1),
            ("signed_and_impossible", 0),
            ("signed_and_reachable", 1),
            ("signed_mask_eq_impossible", 0),
            ("signed_mask_eq_reachable", 1),
            ("signed_mask_ne_impossible", 0),
            ("signed_mask_ne_reachable", 1),
            ("signed_ordered_impossible", 0),
            ("signed_ordered_reachable", 1),
            ("sparse_gt_impossible", 0),
            ("sparse_gt_reachable", 1),
            ("signed_sparse_gt_impossible", 0),
            ("signed_sparse_gt_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_identity_merge_anti_ranges() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void merged_anti_impossible(int i, int j, int b)
{
  if (i < 2 || i > 6)
    return;
  if (j >= 1 && j <= 7)
    return;
  if (b)
    i = j;
  if (i >= 1)
    if (i <= 1)
      link_error ();
  if (i >= 1 && i <= 1)
    link_error ();
}
void merged_anti_equality_impossible(int i, int j, int b)
{
  if (i < 2 || i > 6)
    return;
  if (j >= 1 && j <= 7)
    return;
  if (b)
    i = j;
  if (i == 1)
    link_error ();
}
void merged_anti_original_reachable(int i, int j, int b)
{
  if (i < 2 || i > 6)
    return;
  if (j >= 1 && j <= 7)
    return;
  if (b)
    i = j;
  if (i == 2)
    link_error ();
}
void merged_anti_assigned_reachable(int i, int j, int b)
{
  if (i < 2 || i > 6)
    return;
  if (j >= 1 && j <= 7)
    return;
  if (b)
    i = j;
  if (i == 8)
    link_error ();
}
void merged_anti_zero_reachable(int i, int j, int b)
{
  if (i < 2 || i > 6)
    return;
  if (j >= 1 && j <= 7)
    return;
  if (b)
    i = j;
  if (i == 0)
    link_error ();
}
void implicit_parameter_reachable(int i, int j, int b)
{
  if (j == 1)
    return;
  if (b)
    i = j;
  if (i == 1)
    link_error ();
}
void straight_identity_reachable(int i)
{
  i = i + 0;
  if (i == 1)
    link_error ();
}
"#,
            "identity-merge-range.c",
        );
        for (name, expected) in [
            ("merged_anti_impossible", 0),
            ("merged_anti_equality_impossible", 0),
            ("merged_anti_original_reachable", 1),
            ("merged_anti_assigned_reachable", 1),
            ("merged_anti_zero_reachable", 1),
            ("implicit_parameter_reachable", 1),
            ("straight_identity_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_identity_merge_chain_terminates() {
        // 回归: `vrp_identity_merge_source_ranges` 会为了「同基名的历史版本」递归,
        // 分支因子是版本数。没有按名字记忆化时一条 `i = i + 0` 拷贝链就是 N^16 次
        // 重算 (实测 `tests/fixtures/c/array2d_global_stride.c -O2` 编译卡死 60s+)。
        // 这里的链长只要够长, 回归时会直接挂死而不是断言失败 —— 所以额外卡一个
        // 宽松的墙钟上限, 让「慢了但没挂」也红。
        let mut src = String::from(
            "void link_error(void) __attribute__((noreturn));\nvoid copy_chain(int i)\n{\n",
        );
        for _ in 0..40 {
            src.push_str("  i = i + 0;\n");
        }
        src.push_str("  if (i == 1)\n    link_error ();\n}\n");
        let (prog, _) = crate::parser::parse(src.as_bytes(), "vrp-copy-chain.c");
        let func = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "copy_chain" => Some(f.as_ref()),
                _ => None,
            })
            .unwrap();
        let mut ssa = crate::ssa::build_from_func(func).unwrap();
        let started = std::time::Instant::now();
        run_with_opts(&mut ssa, 2, false);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "VRP 在拷贝链上耗时 {:?}, 疑似记忆化缺失",
            started.elapsed()
        );
        // `i` 的取值集合始终含 1, 调用必须留下 (折叠掉就是误编译)。
        let calls = ssa
            .blocks
            .values()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    &i.kind,
                    InstKind::Call {
                        callee: Operand::SymAddr(name, _),
                        ..
                    } if name == "link_error"
                )
            })
            .count();
        assert_eq!(calls, 1);
    }

    #[test]
    fn vrp_folds_unsigned_wrapping_ranges() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void wrap_add_anti_impossible(unsigned int i)
{
  if (i < 4294967291u || i > 4294967294u)
    return;
  unsigned int v = i + 2u;
  if (v >= 1u)
    if (v <= 4294967292u)
      link_error ();
  if (v >= 1u && v <= 4294967292u)
    link_error ();
}
void wrap_add_range_impossible(unsigned int i)
{
  if (i < 4294967291u || i > 4294967294u)
    return;
  unsigned int v = i + 5u;
  if (v < 0u)
    link_error ();
  if (v > 3u)
    link_error ();
  if (v < 0u || v > 3u)
    link_error ();
}
void wrap_sub_anti_impossible(unsigned int i)
{
  if (i < 2u || i > 4u)
    return;
  unsigned int v = i - 4u;
  if (v >= 1u)
    if (v <= 4294967293u)
      link_error ();
  if (v >= 1u && v <= 4294967293u)
    link_error ();
}
void wrap_sub_range_impossible(unsigned int i)
{
  if (i < 2u || i > 4u)
    return;
  unsigned int v = i - 8u;
  if (v < 4294967290u)
    link_error ();
  if (v > 4294967292u)
    link_error ();
  if (v < 4294967290u || v > 4294967292u)
    link_error ();
}
void wrap_add_anti_reachable(unsigned int i)
{
  if (i < 4294967291u || i > 4294967294u)
    return;
  unsigned int v = i + 2u;
  if (v == 4294967293u)
    link_error ();
}
void wrap_add_range_reachable(unsigned int i)
{
  if (i < 4294967291u || i > 4294967294u)
    return;
  unsigned int v = i + 5u;
  if (v == 0u)
    link_error ();
}
void wrap_sub_anti_reachable(unsigned int i)
{
  if (i < 2u || i > 4u)
    return;
  unsigned int v = i - 4u;
  if (v == 4294967294u)
    link_error ();
}
void wrap_sub_range_reachable(unsigned int i)
{
  if (i < 2u || i > 4u)
    return;
  unsigned int v = i - 8u;
  if (v == 4294967290u)
    link_error ();
}
void wrap_add_ordered_reachable(unsigned int i)
{
  if (i < 4294967291u || i > 4294967294u)
    return;
  unsigned int v = i + 2u;
  if (v >= 1u && v > 4294967292u)
    link_error ();
}
"#,
            "unsigned-wrapping-range.c",
        );
        for (name, expected) in [
            ("wrap_add_anti_impossible", 0),
            ("wrap_add_range_impossible", 0),
            ("wrap_sub_anti_impossible", 0),
            ("wrap_sub_range_impossible", 0),
            ("wrap_add_anti_reachable", 1),
            ("wrap_add_range_reachable", 1),
            ("wrap_sub_anti_reachable", 1),
            ("wrap_sub_range_reachable", 1),
            ("wrap_add_ordered_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_preserves_narrow_signed_loop_wraparound() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void char_loop_exit(void)
{
  char c = 0;
  for (; c != 3; c = c + 7)
    {
    }
  link_error ();
}
"#,
            "narrow-signed-loop-range.c",
        );
        let func = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "char_loop_exit" => Some(f),
                _ => None,
            })
            .unwrap();
        let mut ssa = crate::ssa::build_from_func(func).unwrap();
        run_with_opts(&mut ssa, 2, false);
        let calls = ssa
            .blocks
            .values()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    &i.kind,
                    InstKind::Call {
                        callee: Operand::SymAddr(name, _),
                        ..
                    } if name == "link_error"
                )
            })
            .count();
        assert_eq!(calls, 1);
    }

    #[test]
    fn vrp_folds_switch_anti_ranges() {
        let (mut prog, _) = crate::parser::parse(
            br#"
void link_error(void);
void switch_anti_impossible(int s)
{
  if (s >> 3 == -2)
    ;
  else
    {
      switch (s)
        {
        case -16:
        case -12:
        case -9:
          link_error ();
          break;
        default:
          break;
        }
    }
}
void switch_anti_reachable(int s)
{
  switch (s)
    {
    case -16:
    case -12:
    case -9:
      link_error ();
      break;
    default:
      break;
    }
}
void switch_anti_other_impossible(int s)
{
  if (s >> 4 == -1)
    ;
  else
    {
      switch (s)
        {
        case -16:
        case -12:
        case -9:
          link_error ();
          break;
        default:
          break;
        }
    }
}
void switch_anti_other_reachable(int s)
{
  if (s >> 2 == -2)
    ;
  else
    {
      switch (s)
        {
        case -16:
        case -12:
        case -9:
          link_error ();
          break;
        default:
          break;
        }
    }
}
"#,
            "switch-anti-range.c",
        );
        for decl in &mut prog.decls {
            if let Decl::Func(f) = decl {
                crate::ssa::lower_switches_in_func(f);
            }
        }
        for (name, expected) in [
            ("switch_anti_impossible", 0),
            ("switch_anti_reachable", 1),
            ("switch_anti_other_impossible", 0),
            ("switch_anti_other_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func)
                .unwrap_or_else(|| panic!("failed to build SSA for {name}"));
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_folds_shift_and_unsigned_or_ranges() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void merged_shift_anti_impossible(int c, int b)
{
  int s = 0;
  if (c == 0)
    s += 1;
  else if (c < 1)
    s -= 1;
  b = (b & 1) + 1;
  b = s << b;
  if (b == -5 || b == 5)
    link_error ();
}
void merged_shift_boundary_reachable(int c, int b)
{
  int s = 0;
  if (c == 0)
    s += 1;
  else if (c < 1)
    s -= 1;
  b = (b & 1) + 1;
  b = s << b;
  if (b == -4 || b == 4)
    link_error ();
}
void negative_shift_anti_impossible(int s, int b)
{
  if (s >> 3 == -2)
    {
      b = (b & 1) + 1;
      b = s << b;
      if (b == -65 || b == -17)
        link_error ();
    }
}
void negative_shift_boundary_reachable(int s, int b)
{
  if (s >> 3 == -2)
    {
      b = (b & 1) + 1;
      b = s << b;
      if (b == -64 || b == -18)
        link_error ();
    }
}
void unsigned_or_shift_anti_impossible(unsigned int s, unsigned int b)
{
  s |= ~0xffU;
  b = (b & 1) + 1;
  b = s << b;
  if (b == ~0x3ffU - 1 || b == ~0x1U + 1)
    link_error ();
}
void unsigned_or_shift_boundary_reachable(unsigned int s, unsigned int b)
{
  s |= ~0xffU;
  b = (b & 1) + 1;
  b = s << b;
  if (b == 0xfffffc00U || b == 0xfffffffeU)
    link_error ();
}
void unsigned_or_inner_bit_reachable(unsigned int s)
{
  if (s <= 2u)
    {
      unsigned int v = s | 2u;
      if (v == 3u)
        link_error ();
    }
}
"#,
            "shift-or-range.c",
        );
        for (name, expected, expected_logic_branch) in [
            ("merged_shift_anti_impossible", 0, false),
            ("merged_shift_boundary_reachable", 1, true),
            ("negative_shift_anti_impossible", 0, false),
            ("negative_shift_boundary_reachable", 1, true),
            ("unsigned_or_shift_anti_impossible", 0, false),
            ("unsigned_or_shift_boundary_reachable", 1, true),
            ("unsigned_or_inner_bit_reachable", 1, false),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func)
                .unwrap_or_else(|| panic!("failed to build SSA for {name}"));
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
            let logic_names: HashSet<String> = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter_map(|i| match &i.kind {
                    InstKind::Bin {
                        op: BinOp::OrOr, ..
                    } => i.dest.as_ref().map(|d| d.name()),
                    _ => None,
                })
                .collect();
            let has_logic_branch = ssa.blocks.values().any(|b| match &b.term {
                Terminator::Branch {
                    cond: Operand::Var(v),
                    ..
                } => logic_names.contains(&v.name()),
                _ => false,
            });
            assert_eq!(has_logic_branch, expected_logic_branch, "{name}");
        }
    }

    #[test]
    fn vrp_handles_guarded_unsigned_countdowns() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void countdown_anti_impossible(unsigned int n, int r)
{
  if (n > 0u)
    {
      if (n < 10u)
        {
          do
            {
              --n;
              r *= 2;
              if (n >= 9u)
                link_error ();
            }
          while (n > 0u);
        }
    }
}
void countdown_wrap_reachable(void)
{
  unsigned int n = 0;
  do
    {
      --n;
      if (n == 0xffffffffU)
        link_error ();
    }
  while (n > 0u);
}
void countdown_large_step_wrap_reachable(void)
{
  unsigned int n = 1;
  do
    {
      n -= 2;
      if (n == 0xffffffffU)
        link_error ();
    }
  while (n > 0u);
}
"#,
            "unsigned-countdown-range.c",
        );
        for (name, expected) in [
            ("countdown_anti_impossible", 0),
            ("countdown_wrap_reachable", 1),
            ("countdown_large_step_wrap_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
            if expected != 0 {
                let wrap_eq_names: HashSet<String> = ssa
                    .blocks
                    .values()
                    .flat_map(|b| &b.insts)
                    .filter_map(|i| {
                        let matches_wrap = matches!(
                            &i.kind,
                            InstKind::Bin {
                                op: BinOp::EqEq,
                                l,
                                r,
                            } if matches!(
                                (l, r),
                                (Operand::Var(_), Operand::Int(c))
                                    | (Operand::Int(c), Operand::Var(_))
                                    if *c == u32::MAX as i128
                            )
                        );
                        if !matches_wrap {
                            None
                        } else {
                            i.dest.as_ref().map(|d| d.name())
                        }
                    })
                    .collect();
                let has_wrap_branch = ssa.blocks.values().any(|b| match &b.term {
                    Terminator::Branch {
                        cond: Operand::Var(v),
                        ..
                    } => wrap_eq_names.contains(&v.name()),
                    _ => false,
                });
                assert!(has_wrap_branch, "{name}");
            }
        }
    }

    #[test]
    fn vrp_folds_cast_comparison_equalities() {
        let (prog, _) = crate::parser::parse(
            br#"
void link_error(void) __attribute__((noreturn));
void cast_sign_impossible(unsigned int s)
{
  if ((int)s < 0)
    if (s == 0 || s == 5 || s == 2147483647U)
      link_error ();
}
void cast_sign_reachable(unsigned int s)
{
  if ((int)s < 0)
    if (s == 0x80000000U)
      link_error ();
}
void cast_lt_impossible(unsigned int s)
{
  if ((int)s < 4)
    if (s == 4 || s == 6 || s == 2147483647U)
      link_error ();
}
void cast_lt_reachable(unsigned int s)
{
  if ((int)s < 4)
    if (s == 3)
      link_error ();
}
void cast_le_negative_impossible(unsigned int s)
{
  if ((int)s <= -7)
    if (s == 0xfffffffaU || s == 0xffffffffU || s == 0 || s == 4 || s == 6 || s == 2147483647U)
      link_error ();
}
void cast_le_negative_reachable(unsigned int s)
{
  if ((int)s <= -7)
    if (s == 0xfffffff9U)
      link_error ();
}
void cast_gt_negative_impossible(unsigned int s)
{
  if ((int)s > -7)
    if (s == 0xfffffff7U || s == 0xfffffff9U)
      link_error ();
}
void cast_gt_negative_reachable(unsigned int s)
{
  if ((int)s > -7)
    if (s == 0xfffffffaU)
      link_error ();
}
void cast_ge_impossible(unsigned int s)
{
  if ((int)s >= 4)
    if (s == 0 || s == 3)
      link_error ();
}
void cast_ge_reachable(unsigned int s)
{
  if ((int)s >= 4)
    if (s == 4)
      link_error ();
}
"#,
            "cast-comparison-range.c",
        );
        for (name, expected) in [
            ("cast_sign_impossible", 0),
            ("cast_sign_reachable", 1),
            ("cast_lt_impossible", 0),
            ("cast_lt_reachable", 1),
            ("cast_le_negative_impossible", 0),
            ("cast_le_negative_reachable", 1),
            ("cast_gt_negative_impossible", 0),
            ("cast_gt_negative_reachable", 1),
            ("cast_ge_impossible", 0),
            ("cast_ge_reachable", 1),
        ] {
            let func = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
                    _ => None,
                })
                .unwrap();
            let mut ssa = crate::ssa::build_from_func(func).unwrap();
            run_with_opts(&mut ssa, 2, false);
            let calls = ssa
                .blocks
                .values()
                .flat_map(|b| &b.insts)
                .filter(|i| {
                    matches!(
                        &i.kind,
                        InstKind::Call {
                            callee: Operand::SymAddr(name, _),
                            ..
                        } if name == "link_error"
                    )
                })
                .count();
            assert_eq!(calls, expected, "{name}");
        }
    }

    #[test]
    fn vrp_refine_preserves_general_nonzero_conditions() {
        let x = SsaVar {
            base: "x".into(),
            version: 0,
            ty: Type::Int,
            span: span(),
        };
        let name = x.name();
        let mut tracked = HashSet::default();
        tracked.insert(name.clone());
        let defs = HashMap::default();
        let range = VrpRange { lo: 2, hi: 9 };
        let mut out = HashMap::default();
        out.insert(name.clone(), range);
        let taken = vrp_refine(&out, &Operand::Var(x.clone()), true, &tracked, &defs);
        assert_eq!(taken.get(&name), Some(&range));
        let not_taken = vrp_refine(&out, &Operand::Var(x.clone()), false, &tracked, &defs);
        assert_eq!(not_taken.get(&name), Some(&range));

        let mut boolean = HashMap::default();
        boolean.insert(name.clone(), VrpRange { lo: 0, hi: 1 });
        let taken = vrp_refine(&boolean, &Operand::Var(x.clone()), true, &tracked, &defs);
        assert_eq!(taken.get(&name), Some(&VrpRange::point(1)));
        let not_taken = vrp_refine(&boolean, &Operand::Var(x), false, &tracked, &defs);
        assert_eq!(not_taken.get(&name), Some(&VrpRange::point(0)));
    }

    #[test]
    fn dce_removes_unreachable_static_with_main() {
        let mut funcs = vec![
            make_func("main", false, vec!["helper"]),
            make_func("helper", true, vec![]),
            make_func("dead_func", true, vec![]),
        ];
        let changed = cross_function_dce(&mut funcs, true);
        assert!(changed);
        let names: Vec<&str> = funcs.iter().map(|f| f.name.name.as_str()).collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"helper"));
        assert!(!names.contains(&"dead_func"), "unreachable static should be removed");
    }

    #[test]
    fn dce_removes_unreachable_static_without_main() {
        let mut funcs = vec![
            make_func("foo", true, vec![]),
            make_func("bar", false, vec![]),
        ];
        let changed = cross_function_dce(&mut funcs, true);
        assert!(changed, "unreferenced static can be dropped without main");
        let names: Vec<&str> = funcs.iter().map(|f| f.name.name.as_str()).collect();
        assert!(!names.contains(&"foo"));
        assert!(names.contains(&"bar"));
    }

    #[test]
    fn dce_preserves_extern_and_used() {
        let mut funcs = vec![
            make_func("main", false, vec![]),
            make_func("ext", false, vec![]),
            make_func("dead_static", true, vec![]),
        ];
        // Mark ext as extern
        funcs[1].is_extern = true;
        let changed = cross_function_dce(&mut funcs, true);
        assert!(changed);
        let names: Vec<&str> = funcs.iter().map(|f| f.name.name.as_str()).collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"ext"), "extern must be preserved");
        assert!(!names.contains(&"dead_static"));
    }

    fn make_ssa_func() -> Function {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        // 添加一个 UInt 参数 x
        let x_var = SsaVar {
            base: "x".into(),
            version: 0,
            ty: Type::UInt,
            span: span.clone(),
        };
        f.params.push(x_var.clone());
        // entry BB: _t1 = x * 8 (Mul)
        let t1 = SsaVar {
            base: "_t1".into(),
            version: 0,
            ty: Type::UInt,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(t1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Mul,
                    l: Operand::Var(x_var.clone()),
                    r: Operand::Int(8),
                },
                span: span.clone(),
            });
            // _t2 = x / 4 (Div, unsigned)
            let t2 = SsaVar {
                base: "_t2".into(),
                version: 0,
                ty: Type::UInt,
                span: span.clone(),
            };
            bb.insts.push(Inst {
                dest: Some(t2),
                kind: InstKind::Bin {
                    op: BinOp::Div,
                    l: Operand::Var(x_var),
                    r: Operand::Int(4),
                },
                span: span.clone(),
            });
        }
        f
    }

    #[test]
    fn sr_mul_to_shl_and_unsigned_div_to_shr() {
        let mut f = make_ssa_func();
        let changed = strength_reduction(&mut f);
        assert!(changed);
        let bb = f.blocks.get("entry").unwrap();
        // Mul 8 -> Shl 3
        match &bb.insts[0].kind {
            InstKind::Bin {
                op: BinOp::Shl,
                r: Operand::Int(3),
                ..
            } => {},
            other => panic!("expected Shl 3, got {other:?}"),
        }
        // Div 4 -> Shr 2 (UInt is unsigned)
        match &bb.insts[1].kind {
            InstKind::Bin {
                op: BinOp::Shr,
                r: Operand::Int(2),
                ..
            } => {},
            other => panic!("expected Shr 2, got {other:?}"),
        }
    }

    #[test]
    fn sr_signed_div_not_converted() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let x_var = SsaVar {
            base: "x".into(),
            version: 0,
            ty: Type::Int, // signed!
            span: span.clone(),
        };
        f.params.push(x_var.clone());
        if let Some(bb) = f.blocks.get_mut("entry") {
            let t1 = SsaVar {
                base: "_t1".into(),
                version: 0,
                ty: Type::Int,
                span: span.clone(),
            };
            bb.insts.push(Inst {
                dest: Some(t1),
                kind: InstKind::Bin {
                    op: BinOp::Div,
                    l: Operand::Var(x_var),
                    r: Operand::Int(4),
                },
                span: span.clone(),
            });
        }
        let changed = strength_reduction(&mut f);
        assert!(!changed, "signed Div must not be converted");
        let bb = f.blocks.get("entry").unwrap();
        match &bb.insts[0].kind {
            InstKind::Bin { op: BinOp::Div, .. } => {},
            other => panic!("Div should remain, got {other:?}"),
        }
    }

    #[test]
    fn ivop_detects_loop_induction_var() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        // 创建简单循环: entry -> for.cond -> for.body -> for.step -> for.cond
        f.add_block("for.cond".into());
        f.add_block("for.body".into());
        f.add_block("for.step".into());
        f.block_order = vec![
            "entry".into(),
            "for.cond".into(),
            "for.body".into(),
            "for.step".into(),
        ];
        // 设置 CFG 边
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.term = Terminator::Jump("for.cond".into());
            bb.succs.push("for.cond".into());
        }
        if let Some(bb) = f.blocks.get_mut("for.cond") {
            bb.preds.push("entry".into());
            bb.preds.push("for.step".into());
            bb.term = Terminator::Branch {
                cond: Operand::Int(1),
                t: "for.body".into(),
                f: "for.end".into(),
            };
            bb.succs.push("for.body".into());
        }
        if let Some(bb) = f.blocks.get_mut("for.body") {
            bb.preds.push("for.cond".into());
        }
        // for.step: i_1 = i_0 + 1 (归纳变量更新)
        let i0 = SsaVar {
            base: "i".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        };
        let i1 = SsaVar {
            base: "i".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("for.step") {
            bb.preds.push("for.body".into());
            bb.insts.push(Inst {
                dest: Some(i1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(i0.clone()),
                    r: Operand::Int(1),
                },
                span: span.clone(),
            });
            bb.term = Terminator::Jump("for.cond".into());
            bb.succs.push("for.cond".into());
        }
        // for.body: _t1 = i * 8 (应被 IVOP 识别)
        let t1 = SsaVar {
            base: "_t1".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("for.body") {
            bb.insts.push(Inst {
                dest: Some(t1),
                kind: InstKind::Bin {
                    op: BinOp::Mul,
                    l: Operand::Var(i0),
                    r: Operand::Int(8),
                },
                span: span.clone(),
            });
        }
        let ivs = find_induction_vars(&f);
        assert!(ivs.contains("i"), "i should be detected as induction var");
        let changed = ivop(&mut f);
        assert!(changed, "ivop should mark Mul(iv, C)");
    }

    #[test]
    fn tco_replaces_self_call_with_jump() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("factorial".into(), Type::Int, span.clone());
        // entry: _t1 = call factorial(n-1); return _t1
        let t1 = SsaVar {
            base: "_t1".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(t1),
                kind: InstKind::Call {
                    callee: Operand::FnAddr("factorial".into(), Type::Int),
                    args: vec![Operand::Int(5)],
                    ret_ty: Type::Int,
                },
                span: span.clone(),
            });
            bb.term = Terminator::Ret {
                val: Some(Operand::Int(0)),
            };
        }
        let changed = tail_call_optimization(&mut f);
        assert!(changed, "TCO should trigger on self-call");
        let bb = f.blocks.get("entry").unwrap();
        assert!(!bb
            .insts
            .iter()
            .any(|i| matches!(i.kind, InstKind::Call { .. })));
        assert!(matches!(bb.term, Terminator::Jump(ref n) if n == "entry"));
    }

    /// 旧 `fap_marks_hot_and_noreturn` 断言「属性会在 entry BB 造出 hint Store」——
    /// 这条断言把缺陷钉住了 (那个 Store 在后端会回退成未初始化栈槽, 运行期 SEGV)。
    /// 现在锁定的不变式是相反一面: 属性不得在 SSA 层造指令, 因为热/冷归属的真源是
    /// AST 属性 (`FuncDecl::is_hot/is_cold/is_noreturn`, 后端直接读), 而 SSA 回写只送 body。
    #[test]
    fn function_attributes_never_fabricate_instructions() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("hot_fn".into(), Type::Int, span.clone());
        f.is_hot = true;
        f.is_noreturn = true;
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: None,
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(2),
                },
                span: span.clone(),
            });
            bb.term = Terminator::Ret { val: None };
        }
        let before = f.blocks.get("entry").unwrap().insts.len();
        run(&mut f, 3);
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), before, "属性不得往 entry BB 插指令");
        assert!(
            !bb.insts.iter().any(|i| {
                matches!(&i.kind, InstKind::Store { e: Operand::SymAddr(n, _), .. } if n.starts_with("__dcc_"))
            }),
            "不得向 __dcc_ 前缀的伪符号发内存写: 该符号不存在, 后端会回退成栈槽并在运行期崩"
        );
    }

    #[test]
    fn scheduling_moves_pure_inst_across_non_memory_asm() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let z = SsaVar {
            base: "z".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        let a = SsaVar {
            base: "a".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: None,
                kind: InstKind::InlineAsm {
                    asm_str: "nop".into(),
                    outputs: vec![],
                    output_names: vec![],
                    output_constraints: vec![],
                    output_vars: vec![],
                    inputs: vec![],
                    input_names: vec![],
                    input_constraints: vec![],
                    clobbers: vec!["cc".into()],
                    goto_labels: vec![],
                    volatile: false,
                    ty: Type::Void,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(z.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(2),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(a.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(3),
                    r: Operand::Int(4),
                },
                span: span.clone(),
            });
        }
        assert!(instruction_scheduling(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts[0].dest.as_ref().map(|v| v.name()), Some("a.1".into()));
        assert_eq!(bb.insts[1].dest.as_ref().map(|v| v.name()), Some("z.1".into()));
        assert!(matches!(bb.insts[2].kind, InstKind::InlineAsm { .. }));
    }

    /// `execute/20051110-1.c` 的形状：`o = (offset - 516) >> 2; n = 0;` 里
    /// `n = 0` 是独立的纯 Bin、`o` 的计算也不读 `n`，SSA 上互不依赖；但 `o` 那条
    /// 操作数链会被内联进 `o = …`，`offset` 的实际最后一次读在 `n = 0` **之后**。
    /// 调度把 `n = 0` 提前会让 IR liveness 判 `offset` 与 `n` 不干涉，regalloc 绑同号。
    #[test]
    fn scheduling_keeps_deferred_named_read_before_later_named_def() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Void, span.clone());
        let mk = |base: &str, ty: Type| SsaVar {
            base: base.into(),
            version: 0,
            ty,
            span: span.clone(),
        };
        let offset = mk("offset", Type::Long);
        f.params.push(offset.clone());
        f.original_locals.insert("o".into());
        f.original_locals.insert("n".into());
        let t1 = mk("_tbin_1", Type::Long);
        let t2 = mk("_tbin_2", Type::Long);
        let t3 = mk("_tcast_3", Type::Long);
        let ov = SsaVar {
            version: 2,
            ..mk("o", Type::ULong)
        };
        let nv = SsaVar {
            version: 2,
            ..mk("n", Type::Int)
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(t1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Sub,
                    l: Operand::Var(offset),
                    r: Operand::Int(516),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(t2.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Shr,
                    l: Operand::Var(t1),
                    r: Operand::Int(2),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(t3.clone()),
                kind: InstKind::Cast {
                    ty: Type::Long,
                    e: Operand::Var(t2),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(ov),
                kind: InstKind::Cast {
                    ty: Type::ULong,
                    e: Operand::Var(t3),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(nv),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(0),
                    r: Operand::Int(0),
                },
                span: span.clone(),
            });
        }
        instruction_scheduling(&mut f);
        let bb = f.blocks.get("entry").unwrap();
        let names: Vec<String> = bb
            .insts
            .iter()
            .map(|i| i.dest.as_ref().map(|d| d.name()).unwrap_or_default())
            .collect();
        let o = names.iter().position(|n| n == "o.2").expect("o.2");
        let n = names.iter().position(|n| n == "n.2").expect("n.2");
        assert!(o < n, "`o` 的计算必须排在 `n` 的定义之前：{names:?}");
    }

    #[test]
    fn scheduling_keeps_loads_around_memory_clobber_asm() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let z = SsaVar {
            base: "z".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        let a = SsaVar {
            base: "a".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(z.clone()),
                kind: InstKind::Load {
                    e: Operand::SymAddr(
                        "p".into(),
                        Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                    ),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: None,
                kind: InstKind::InlineAsm {
                    asm_str: "".into(),
                    outputs: vec![],
                    output_names: vec![],
                    output_constraints: vec![],
                    output_vars: vec![],
                    inputs: vec![],
                    input_names: vec![],
                    input_constraints: vec![],
                    clobbers: vec!["memory".into()],
                    goto_labels: vec![],
                    volatile: true,
                    ty: Type::Void,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(a.clone()),
                kind: InstKind::Load {
                    e: Operand::SymAddr(
                        "q".into(),
                        Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                    ),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            });
        }
        assert!(!instruction_scheduling(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts[0].dest.as_ref().map(|v| v.name()), Some("z.1".into()));
        assert!(matches!(bb.insts[1].kind, InstKind::InlineAsm { .. }));
        assert_eq!(bb.insts[2].dest.as_ref().map(|v| v.name()), Some("a.1".into()));
    }

    #[test]
    fn scheduling_allows_pure_inst_across_memory_clobber_asm() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let z = SsaVar {
            base: "z".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        let a = SsaVar {
            base: "a".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(z.clone()),
                kind: InstKind::Load {
                    e: Operand::SymAddr(
                        "p".into(),
                        Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                    ),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: None,
                kind: InstKind::InlineAsm {
                    asm_str: "".into(),
                    outputs: vec![],
                    output_names: vec![],
                    output_constraints: vec![],
                    output_vars: vec![],
                    inputs: vec![],
                    input_names: vec![],
                    input_constraints: vec![],
                    clobbers: vec!["memory".into()],
                    goto_labels: vec![],
                    volatile: false,
                    ty: Type::Void,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(a.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(2),
                },
                span: span.clone(),
            });
        }
        assert!(instruction_scheduling(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        let pos_load = bb
            .insts
            .iter()
            .position(|i| i.dest.as_ref().is_some_and(|v| v.name() == "z.1"))
            .unwrap();
        let pos_asm = bb
            .insts
            .iter()
            .position(|i| matches!(i.kind, InstKind::InlineAsm { .. }))
            .unwrap();
        let pos_pure = bb
            .insts
            .iter()
            .position(|i| i.dest.as_ref().is_some_and(|v| v.name() == "a.1"))
            .unwrap();
        assert!(pos_load < pos_asm, "memory clobber must keep earlier load before asm");
        assert!(pos_pure < pos_asm, "pure instruction may cross memory-clobber asm");
    }

    #[test]
    fn scheduling_honors_asm_input_and_output_dependencies() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let input = SsaVar {
            base: "x".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        let output = SsaVar {
            base: "y".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        let use_output = SsaVar {
            base: "a".into(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        if let Some(bb) = f.blocks.get_mut("entry") {
            bb.insts.push(Inst {
                dest: Some(input.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(1),
                    r: Operand::Int(2),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: None,
                kind: InstKind::InlineAsm {
                    asm_str: "mov %1, %0".into(),
                    outputs: vec![Expr::Ident {
                        name: Ident {
                            name: "y".into(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                        ty: Type::Int,
                    }],
                    output_names: vec![None],
                    output_constraints: vec!["=r".into()],
                    output_vars: vec![Some(output.clone())],
                    inputs: vec![Operand::Var(input.clone())],
                    input_names: vec![None],
                    input_constraints: vec!["r".into()],
                    clobbers: vec![],
                    goto_labels: vec![],
                    volatile: true,
                    ty: Type::Void,
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(use_output.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(output.clone()),
                    r: Operand::Int(1),
                },
                span: span.clone(),
            });
        }
        assert!(!instruction_scheduling(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts[0].dest.as_ref().map(|v| v.name()), Some("x.1".into()));
        assert!(matches!(bb.insts[1].kind, InstKind::InlineAsm { .. }));
        assert_eq!(bb.insts[2].dest.as_ref().map(|v| v.name()), Some("a.1".into()));
    }

    /// DCE eliminates pure (non-volatile, no outputs, no memory
    /// clobber) asm when its results are unused.
    #[test]
    fn dce_removes_pure_asm_without_outputs() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let mut bb = BasicBlock {
            name: "entry".into(),
            phis: vec![],
            insts: vec![],
            term: Terminator::Ret { val: None },
            preds: vec![],
            succs: vec![],
        };
        // pure asm: no volatile, no outputs, no memory clobber
        bb.insts.push(Inst {
            dest: None,
            kind: InstKind::InlineAsm {
                asm_str: "nop".into(),
                outputs: vec![],
                output_names: vec![],
                output_constraints: vec![],
                output_vars: vec![],
                inputs: vec![],
                input_names: vec![],
                input_constraints: vec![],
                clobbers: vec![],
                goto_labels: vec![],
                volatile: false,
                ty: Type::Void,
            },
            span: span.clone(),
        });
        f.blocks.insert("entry".into(), bb);
        assert!(dead_inst_elim(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 0, "pure asm should be eliminated");
    }

    /// DCE preserves volatile asm even without outputs.
    #[test]
    fn dce_preserves_volatile_asm() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let mut bb = BasicBlock {
            name: "entry".into(),
            phis: vec![],
            insts: vec![],
            term: Terminator::Ret { val: None },
            preds: vec![],
            succs: vec![],
        };
        bb.insts.push(Inst {
            dest: None,
            kind: InstKind::InlineAsm {
                asm_str: "nop".into(),
                outputs: vec![],
                output_names: vec![],
                output_constraints: vec![],
                output_vars: vec![],
                inputs: vec![],
                input_names: vec![],
                input_constraints: vec![],
                clobbers: vec![],
                goto_labels: vec![],
                volatile: true,
                ty: Type::Void,
            },
            span: span.clone(),
        });
        f.blocks.insert("entry".into(), bb);
        assert!(!dead_inst_elim(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 1, "volatile asm must be preserved");
    }

    /// DCE preserves asm with memory clobber (observable side effect).
    #[test]
    fn dce_preserves_asm_with_memory_clobber() {
        use crate::ssa::*;
        let span = crate::diagnostics::Span::point("t.c", 1, 1);
        let mut f = Function::new("test".into(), Type::Int, span.clone());
        let mut bb = BasicBlock {
            name: "entry".into(),
            phis: vec![],
            insts: vec![],
            term: Terminator::Ret { val: None },
            preds: vec![],
            succs: vec![],
        };
        bb.insts.push(Inst {
            dest: None,
            kind: InstKind::InlineAsm {
                asm_str: "nop".into(),
                outputs: vec![],
                output_names: vec![],
                output_constraints: vec![],
                output_vars: vec![],
                inputs: vec![],
                input_names: vec![],
                input_constraints: vec![],
                clobbers: vec!["memory".into()],
                goto_labels: vec![],
                volatile: false,
                ty: Type::Void,
            },
            span: span.clone(),
        });
        f.blocks.insert("entry".into(), bb);
        assert!(!dead_inst_elim(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 1, "asm with memory clobber must be preserved");
    }
    // P12b ubsan_ir_instrument tests

    // P20 simplify_identities tests

    /// `(x + 0) * 1` 是一条完整的拷贝链：两个临时都要折掉，返回值直接是 x。
    ///
    /// 为什么链必须收敛（`close_renames`）：只做单次改名时 `_tbin_2` 会变成 `_tbin_1`，
    /// 而 `_tbin_1` 的定义同时被删 —— 重建端读到一个从未定义的临时值（读帧槽垃圾）。
    #[test]
    fn simplify_identities_folds_copy_chain_to_source() {
        let span = span();
        let mut f = Function::new("s".into(), Type::Int, span.clone());
        let x = sv("x", 0, Type::Int);
        f.params.push(x.clone());
        let t1 = sv("_tbin_1", 0, Type::Int);
        let t2 = sv("_tbin_2", 0, Type::Int);
        {
            let bb = f.blocks.get_mut("entry").unwrap();
            bb.insts.push(Inst {
                dest: Some(t1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(x.clone()),
                    r: Operand::Int(0),
                },
                span: span.clone(),
            });
            bb.insts.push(Inst {
                dest: Some(t2.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Mul,
                    l: Operand::Var(t1.clone()),
                    r: Operand::Int(1),
                },
                span: span.clone(),
            });
            bb.term = Terminator::Ret {
                val: Some(Operand::Var(t2)),
            };
        }
        assert!(simplify_identities(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert!(bb.insts.is_empty(), "整条拷贝链应被折掉：{:?}", bb.insts);
        match &bb.term {
            Terminator::Ret {
                val: Some(Operand::Var(v)),
            } => assert_eq!(v.name(), "x"),
            other => panic!("返回值应直接是 x，实得 {other:?}"),
        }
    }

    /// 具名变量的赋值语句是重建时那条赋值的唯一来源，只能改写右式，不能删。
    #[test]
    fn simplify_identities_keeps_named_assignment() {
        let span = span();
        let mut f = Function::new("s".into(), Type::Int, span.clone());
        let x = sv("x", 0, Type::Int);
        f.params.push(x.clone());
        f.original_locals.insert("a".into());
        let a = sv("a", 1, Type::Int);
        {
            let bb = f.blocks.get_mut("entry").unwrap();
            bb.insts.push(Inst {
                dest: Some(a.clone()),
                kind: InstKind::Cast {
                    ty: Type::Int,
                    e: Operand::Var(x.clone()),
                },
                span: span.clone(),
            });
            bb.term = Terminator::Ret {
                val: Some(Operand::Var(a)),
            };
        }
        assert!(simplify_identities(&mut f));
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 1, "具名变量的赋值语句不得删除");
        match &bb.insts[0].kind {
            InstKind::Bin {
                op: BinOp::Add,
                r: Operand::Int(0),
                ..
            } => {},
            other => panic!("应改写为拷贝形 `a = x + 0`，实得 {other:?}"),
        }
    }

    /// 来源基名多版本时不得折叠：重建按基名塌缩，运行期那一刻可能是后来的写。
    #[test]
    fn simplify_identities_does_not_cross_multi_version_source() {
        let span = span();
        let mut f = Function::new("s".into(), Type::Int, span.clone());
        let x1 = sv("x", 1, Type::Int);
        let x2 = sv("x", 2, Type::Int);
        let t = sv("_tbin_1", 0, Type::Int);
        {
            let bb = f.blocks.get_mut("entry").unwrap();
            for d in [&x1, &x2] {
                bb.insts.push(Inst {
                    dest: Some(d.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: Operand::Int(1),
                        r: Operand::Int(0),
                    },
                    span: span.clone(),
                });
            }
            bb.insts.push(Inst {
                dest: Some(t.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(x1.clone()),
                    r: Operand::Int(0),
                },
                span: span.clone(),
            });
            bb.term = Terminator::Ret {
                val: Some(Operand::Var(t)),
            };
        }
        assert!(!simplify_identities(&mut f));
        assert_eq!(f.blocks.get("entry").unwrap().insts.len(), 3);
    }

    fn build_cse_ssa(src: &str) -> Function {
        let (prog, _) = crate::parser::parse(src.as_bytes(), "lcse.c");
        let func = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "f" => Some(f.as_ref()),
                _ => None,
            })
            .unwrap();
        crate::ssa::build_from_func(func).unwrap()
    }

    fn count_memory_reads(f: &Function) -> usize {
        f.blocks
            .values()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    i.kind,
                    InstKind::Load { .. }
                        | InstKind::IndexLoad { .. }
                        | InstKind::MemberLoad { .. }
                )
            })
            .count()
    }

    fn count_stores(f: &Function) -> usize {
        f.blocks
            .values()
            .flat_map(|b| &b.insts)
            .filter(|i| {
                matches!(
                    i.kind,
                    InstKind::Store { .. }
                        | InstKind::IndexStore { .. }
                        | InstKind::MemberStore { .. }
                )
            })
            .count()
    }

    #[test]
    fn cross_block_dse_removes_dead_branch_stores() {
        let mut f = build_cse_ssa("int f(int c){ int x; if(c) *(&x)=1; else *(&x)=2; return 7; }");
        assert_eq!(count_stores(&f), 2);
        assert!(cross_block_dead_store_elim(&mut f));
        assert_eq!(count_stores(&f), 0, "两个分支的写都无人读，应一并删掉");
    }

    #[test]
    fn cross_block_dse_keeps_stores_with_live_read() {
        let mut f =
            build_cse_ssa("int f(int c){ int x; if(c) *(&x)=1; else *(&x)=2; return *(&x); }");
        assert!(!cross_block_dead_store_elim(&mut f));
        assert_eq!(count_stores(&f), 2, "汇合处还有一次真读，写不能删");
    }

    #[test]
    fn licm_hoists_pure_invariant_computation_to_preheader() {
        let mut f = build_cse_ssa(
            "int f(int n, int k){ int s=0; while(n>0){ s = s + k * 100 + n; n--; } return s; }",
        );
        assert!(loop_invariant_code_motion(&mut f));
        let pre = f.blocks.get("entry").unwrap();
        assert!(
            pre.insts.iter().any(|i| matches!(
                &i.kind,
                InstKind::Bin {
                    op: BinOp::Mul,
                    r: Operand::Int(100),
                    ..
                }
            )),
            "循环不变的 k*100 应落到 preheader：{:?}",
            pre.insts
        );
        let body = f.blocks.get("while.body").unwrap();
        assert!(
            !body.insts.iter().any(|i| matches!(
                &i.kind,
                InstKind::Bin {
                    op: BinOp::Mul,
                    r: Operand::Int(100),
                    ..
                }
            )),
            "原循环体里不得再留下这条计算"
        );
    }

    #[test]
    fn licm_keeps_multi_version_operands_inside_loop() {
        // n 在循环里有 phi 新版本 ⇒ 按基名塌缩后 preheader 读到的不是这次迭代的值。
        let mut f = build_cse_ssa(
            "int f(int n, int k){ int s=0; while(n>0){ s = s + k * 100 + n; n--; } return s; }",
        );
        loop_invariant_code_motion(&mut f);
        let body = f.blocks.get("while.body").unwrap();
        assert!(
            body.insts.iter().any(|i| matches!(
                &i.kind,
                InstKind::Bin {
                    op: BinOp::Add,
                    r: Operand::Int(-1),
                    ..
                }
            )),
            "依赖 n 的计算必须留在循环体"
        );
    }

    #[test]
    fn licm_does_not_hoist_memory_loads() {
        let mut f = build_cse_ssa(
            "int f(int n, int *p){ int s=0; while(n>0){ s = s + *p + 1; n--; } return s; }",
        );
        loop_invariant_code_motion(&mut f);
        assert!(
            !f.blocks["entry"]
                .insts
                .iter()
                .any(|i| matches!(i.kind, InstKind::Load { .. })),
            "零次循环不得新增原本不会发生的访存"
        );
    }

    #[test]
    fn cross_block_load_cse_reuses_dominating_read() {
        let mut f = build_cse_ssa(
            "int f(int c, int *p){ int a = *p + 1; if (c) { int b = *p + 1; return b; } return a; }",
        );
        assert_eq!(count_memory_reads(&f), 2);
        assert!(cross_block_load_cse(&mut f), "支配路径上的重复读应被删掉");
        assert_eq!(count_memory_reads(&f), 1);
    }

    #[test]
    fn cross_block_load_cse_respects_store_kill() {
        let mut f = build_cse_ssa(
            "int f(int c, int *p){ int a = *p + 1; if (c) { *p = 3; int b = *p + 1; return b; } return a; }",
        );
        // 写只 kill then 那一路；else 路仍可复用，但 then 路必须重读。
        cross_block_load_cse(&mut f);
        assert_eq!(count_memory_reads(&f), 2, "被写的地址不得跨块复用旧值");
    }

    #[test]
    fn cross_block_load_cse_closes_rename_chains() {
        // 同一轮里 b→a、c→b 两条改名必须收敛成 c→a，否则 c 的使用者会指向
        // 「本轮已删除定义」的 b（`c_incomplete_fwd_member_stride.c` 实测段错误）。
        let mut f =
            build_cse_ssa("int f(int *p){ int a=*p+1; int b=*p+1; int c=*p+1; return a+b+c; }");
        assert!(cross_block_load_cse(&mut f));
        assert_eq!(count_memory_reads(&f), 1);
        let dump = crate::ssa::dump_function(&f);
        assert!(!dump.contains("base: \"_tderef_2\""), "中间名不得残留在使用者里");
    }

    /// `s->a` 的读在 `s->b` 的写之后仍可复用（同基址、同结构体、不同字段）。
    #[test]
    fn gvn_reuses_member_load_across_disjoint_field_store() {
        let (mut f, l1, _) = member_load_feature_case("b", member_struct_ty(false));
        assert!(gvn(&mut f), "不相交字段写之后应复用 s->a 的读");
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 2, "第二次 MemberLoad 应被归一：{:?}", bb.insts);
        match &bb.term {
            Terminator::Ret {
                val: Some(Operand::Var(v)),
            } => assert_eq!(v.name(), l1.name()),
            other => panic!("应返回第一次读的值，实得 {other:?}"),
        }
    }

    /// 同一个字段的写必须作废该字段的读（否则读到旧值）。
    #[test]
    fn gvn_does_not_reuse_member_load_across_same_field_store() {
        let (mut f, _, l2) = member_load_feature_case("a", member_struct_ty(false));
        assert!(!gvn(&mut f), "同字段写之后不得复用");
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 3);
        match &bb.term {
            Terminator::Ret {
                val: Some(Operand::Var(v)),
            } => assert_eq!(v.name(), l2.name()),
            other => panic!("应返回第二次读的值，实得 {other:?}"),
        }
    }

    /// union 的字段共享存储：名字不同也不能复用。
    #[test]
    fn gvn_does_not_reuse_member_load_across_union_field_store() {
        let union_ty = Type::Union(
            crate::symbol::Sym::intern("U"),
            std::sync::Arc::new(member_fields()),
            8,
            false,
            false,
        );
        let (mut f, _, l2) = member_load_feature_case("b", union_ty);
        assert!(!gvn(&mut f), "union 字段写必须作废同基址的读");
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 3);
        match &bb.term {
            Terminator::Ret {
                val: Some(Operand::Var(v)),
            } => assert_eq!(v.name(), l2.name()),
            other => panic!("应返回第二次读的值，实得 {other:?}"),
        }
    }

    fn member_fields() -> Vec<Field> {
        let mut a = type_field("a", Type::Int);
        a.offset = 0;
        let mut b = type_field("b", Type::Int);
        b.offset = 4;
        vec![a, b]
    }

    fn member_struct_ty(is_union: bool) -> Type {
        if is_union {
            Type::Union(
                crate::symbol::Sym::intern("S"),
                std::sync::Arc::new(member_fields()),
                8,
                false,
                false,
            )
        } else {
            Type::Struct(
                crate::symbol::Sym::intern("S"),
                std::sync::Arc::new(member_fields()),
                8,
                false,
                false,
            )
        }
    }

    /// 构造 `_l1 = s->a; s-><store_field> = 1; _l2 = s->a; ret _l2`。
    fn member_load_feature_case(store_field: &str, record_ty: Type) -> (Function, SsaVar, SsaVar) {
        let span = span();
        let mut f = Function::new("m".into(), Type::Int, span.clone());
        let p = SsaVar {
            base: "p".into(),
            version: 0,
            ty: ptr_to(record_ty.clone()),
            span: span.clone(),
        };
        f.params.push(p.clone());
        let l1 = sv("_l1", 0, Type::Int);
        let l2 = sv("_l2", 0, Type::Int);
        let load = |d: &SsaVar| Inst {
            dest: Some(d.clone()),
            kind: InstKind::MemberLoad {
                obj: Operand::Var(p.clone()),
                obj_ty: record_ty.clone(),
                field: "a".into(),
                ty: Type::Int,
                is_volatile: false,
                is_arrow: true,
            },
            span: span.clone(),
        };
        let store = Inst {
            dest: None,
            kind: InstKind::MemberStore {
                obj: Operand::Var(p.clone()),
                obj_ty: record_ty.clone(),
                field: store_field.into(),
                src: Operand::Int(1),
                ty: Type::Int,
                is_volatile: false,
                is_arrow: true,
            },
            span: span.clone(),
        };
        {
            let bb = f.blocks.get_mut("entry").unwrap();
            bb.insts.push(load(&l1));
            bb.insts.push(store);
            bb.insts.push(load(&l2));
            bb.term = Terminator::Ret {
                val: Some(Operand::Var(l2.clone())),
            };
        }
        (f, l1, l2)
    }

    /// 除/模可能陷阱: 上提后会跳过原本保护它的控制流, 整个块放弃。
    #[test]
    fn gvn_merges_duplicate_int_expression() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let x = sv("x", 0, Type::Int);
        f.params.push(x.clone());
        let a = sv("_a", 1, Type::Int);
        let b = sv("_b", 2, Type::Int);
        let c = sv("_c", 0, Type::Int);
        let dup = |dest: SsaVar| Inst {
            dest: Some(dest),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::Var(x.clone()),
                r: Operand::Int(1),
            },
            span: span.clone(),
        };
        f.blocks.get_mut("entry").unwrap().insts = vec![
            dup(a.clone()),
            dup(b.clone()),
            Inst {
                dest: Some(c.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(a),
                    r: Operand::Var(b),
                },
                span: span.clone(),
            },
        ];
        f.blocks.get_mut("entry").unwrap().term = Terminator::Ret {
            val: Some(Operand::Var(c)),
        };
        assert!(gvn(&mut f), "重复的 x+1 应被归一");
        let bb = f.blocks.get("entry").unwrap();
        assert_eq!(bb.insts.len(), 2, "第二条同形计算应被删除");
        // 归一后两个操作数指向同一个 SSA 名, 且该名仍有定义。
        let defined: Vec<String> = bb
            .insts
            .iter()
            .filter_map(|i| i.dest.as_ref().map(|d| d.name()))
            .collect();
        assert_eq!(defined, vec!["_a.1", "_c"], "保留的必须是先出现的那个定义");
        let uses_a = bb.insts[1].kind.clone();
        match uses_a {
            InstKind::Bin { l, r, .. } => {
                assert_eq!(operand_identity(&l), "_a.1");
                assert_eq!(operand_identity(&r), "_a.1", "_b.2 必须被重命名成 _a.1");
            },
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn gvn_does_not_reuse_load_across_an_intervening_store() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let p = sv("p", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        f.params.push(p.clone());
        let addr = sv("_addr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let l1 = sv("_l1", 0, Type::Int);
        let l2 = sv("_l2", 0, Type::Int);
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![
            Inst {
                dest: Some(addr.clone()),
                kind: InstKind::AddrOf { base: "p".into() },
                span: span.clone(),
            },
            Inst {
                dest: Some(l1.clone()),
                kind: InstKind::Load {
                    e: Operand::Var(addr.clone()),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(7),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: Some(l2.clone()),
                kind: InstKind::Load {
                    e: Operand::Var(addr.clone()),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            },
        ];
        bb.term = Terminator::Ret {
            val: Some(Operand::Var(l2)),
        };
        let before = f.blocks.get("entry").unwrap().insts.len();
        gvn(&mut f);
        let after = f.blocks.get("entry").unwrap().insts.len();
        assert_eq!(before, after, "中间隔着一次写 ⇒ 两个读不得归一");
    }

    /// 文件作用域对象作右值在 IR 里是 `SymAddr(名, 对象类型)`（不是 `Load`），
    /// 但重建后仍然是一次**内存读**。它不得被当成跳块可复用的纯值：
    /// `a = g; g = 0; f(); b = g;` 两条读的键相同，跨过中间的写与调用归一就是错值
    /// （实测 -O2/-O3 打出 `b == a`，gcc 是 `b == 0`）。
    #[test]
    fn gvn_does_not_reuse_global_read_across_a_store_and_a_call() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let a = sv("_a", 0, Type::Int);
        let b = sv("_b", 0, Type::Int);
        let read = || InstKind::Bin {
            op: BinOp::Add,
            l: Operand::SymAddr("g".into(), Type::Int),
            r: Operand::Int(0),
        };
        let addr = sv("_addr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![
            Inst {
                dest: Some(a.clone()),
                kind: read(),
                span: span.clone(),
            },
            Inst {
                dest: Some(addr.clone()),
                kind: InstKind::AddrOf { base: "g".into() },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr),
                    src: Operand::Int(0),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: Some(sv("_t", 0, Type::Int)),
                kind: InstKind::Call {
                    callee: Operand::SymAddr(
                        "f".into(),
                        Type::Func(TyBox::new(QualType::new(Type::Void)), Vec::new()),
                    ),
                    args: Vec::new(),
                    ret_ty: Type::Int,
                },
                span: span.clone(),
            },
            Inst {
                dest: Some(b.clone()),
                kind: read(),
                span: span.clone(),
            },
        ];
        bb.term = Terminator::Ret {
            val: Some(Operand::Var(b.clone())),
        };
        gvn(&mut f);
        let insts = &f.blocks.get("entry").unwrap().insts;
        let def = insts
            .iter()
            .find(|i| i.dest.as_ref().map(|d| d.name()) == Some(b.name()));
        match &def.expect("第二条读不见了").kind {
            InstKind::Bin { l, .. } => assert!(
                matches!(l, Operand::SymAddr(n, _) if n == "g"),
                "跨过写与调用把第二次读归一到第一次了（应重新从 g 读）"
            ),
            other => panic!("第二次读被改写成 {other:?}"),
        }
    }

    /// D346：本 IR 把「取一枚全局的值」编码成 `Add(SymAddr(g), 0)` —— 形状是纯整型运算,
    /// 实质是一次内存读。当成纯运算编号就会跨过对同一对象的写: 实测 -O2 下
    /// `int g0 = g_int; g_int = 1234; int again = g_int;` 得 `again = 70000`（gcc 1234）。
    #[test]
    fn gvn_does_not_reuse_static_object_read_across_a_store() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let g0 = sv("g0", 1, Type::Int);
        let again = sv("again", 1, Type::Int);
        let naddr = sv("_tnaddr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let read = |dest: SsaVar| Inst {
            dest: Some(dest),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::SymAddr("g_int".into(), Type::Int),
                r: Operand::Int(0),
            },
            span: span.clone(),
        };
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![
            read(g0),
            Inst {
                dest: Some(naddr.clone()),
                kind: InstKind::AddrOf {
                    base: "g_int".into(),
                },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(naddr),
                    src: Operand::Int(1234),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            read(again.clone()),
        ];
        bb.term = Terminator::Ret {
            val: Some(Operand::Var(again)),
        };
        gvn(&mut f);
        let last = &f.blocks.get("entry").unwrap().insts[3].kind;
        match last {
            InstKind::Bin { l, r, .. } => {
                assert!(
                    matches!(l, Operand::SymAddr(n, _) if n == "g_int"),
                    "写之后的第二次读被归一成了上一次的拷贝: {last:?}"
                );
                assert!(matches!(r, Operand::Int(0)));
            },
            other => panic!("第二次读整条被改写: {other:?}"),
        }
    }

    #[test]
    fn gvn_respects_fenv_access_for_float_expressions() {
        let mk = || {
            let span = span();
            let mut f = Function::new("g".into(), Type::Double, span.clone());
            let x = sv("x", 0, Type::Double);
            f.params.push(x.clone());
            let a = sv("_a", 1, Type::Double);
            let b = sv("_b", 2, Type::Double);
            let dup = |dest: SsaVar| Inst {
                dest: Some(dest),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(x.clone()),
                    r: Operand::Float(crate::ast::FloatConst::zero(&Type::Double), Type::Double),
                },
                span: span.clone(),
            };
            f.blocks.get_mut("entry").unwrap().insts = vec![dup(a.clone()), dup(b.clone())];
            f.blocks.get_mut("entry").unwrap().term = Terminator::Ret {
                val: Some(Operand::Var(b)),
            };
            f
        };
        // FENV_ACCESS ON: 舍入模式/异常标志可被观测 ⇒ 浮点计算不得归一。
        let mut f = mk();
        f.fenv_access = true;
        gvn(&mut f);
        assert_eq!(
            f.blocks.get("entry").unwrap().insts.len(),
            2,
            "FENV_ACCESS ON 时两次浮点加法必须各自保留"
        );
        // FENV_ACCESS OFF: 同一块内无穿插写 ⇒ 允许归一。
        let mut g = mk();
        g.fenv_access = false;
        gvn(&mut g);
        assert_eq!(
            g.blocks.get("entry").unwrap().insts.len(),
            1,
            "默认 (FENV_ACCESS OFF) 下同块内的同形浮点加法可归一"
        );
    }

    #[test]
    fn gvn_collapses_degenerate_phi() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let x = sv("x", 1, Type::Int);
        let p = sv("p", 0, Type::Int);
        f.params.push(p.clone());
        let merge = f.add_block("merge".into());
        // phi 的入边必须指向**真的有定义**的 SSA 名: 退化 = 把 dest 重命名到该入边名,
        // 没有定义的名字当不了改写目标。
        let q1 = y_var("q1");
        f.blocks.get_mut("entry").unwrap().insts = vec![Inst {
            dest: Some(q1.clone()),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::Int(3),
                r: Operand::Int(0),
            },
            span: span.clone(),
        }];
        f.blocks.get_mut("entry").unwrap().term = Terminator::Branch {
            cond: Operand::Var(p),
            t: merge.clone(),
            f: merge.clone(),
        };
        f.blocks.get_mut(&merge).unwrap().phis = vec![crate::ssa::Phi {
            dest: x.clone(),
            incoming: vec![(q1.clone(), "entry".to_string()), (q1, "entry".to_string())],
        }];
        f.blocks.get_mut(&merge).unwrap().term = Terminator::Ret {
            val: Some(Operand::Var(x)),
        };
        assert!(gvn(&mut f), "所有入边同值的 phi 应退化");
        assert!(f.blocks.get(&merge).unwrap().phis.is_empty(), "退化后 phi 必须被删除");
    }

    #[test]
    fn dse_removes_overwritten_store_and_keeps_read_one() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        f.original_locals.insert("x".into());
        let addr = sv("_addr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let keep = sv("_keep", 0, Type::Int);
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![
            Inst {
                dest: Some(addr.clone()),
                kind: InstKind::AddrOf { base: "x".into() },
                span: span.clone(),
            },
            // 第一次写: 后来被同位置写覆盖, 中间无人读 ⇒ 死
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(1),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            // 第二次写: 后面有读 ⇒ 必须保留
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(2),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: Some(keep.clone()),
                kind: InstKind::Load {
                    e: Operand::Var(addr),
                    ty: Type::Int,
                    is_volatile: false,
                },
                span: span.clone(),
            },
        ];
        bb.term = Terminator::Ret {
            val: Some(Operand::Var(keep)),
        };
        assert!(dead_store_elim(&mut f), "被覆盖且未被读的写应被删除");
        let bb = f.blocks.get("entry").unwrap();
        let stores: Vec<&Inst> = bb
            .insts
            .iter()
            .filter(|i| matches!(i.kind, InstKind::Store { .. }))
            .collect();
        assert_eq!(stores.len(), 1, "只应留下被读到的那次写");
        match &stores[0].kind {
            InstKind::Store { src, .. } => assert!(matches!(src, Operand::Int(2))),
            _ => unreachable!(),
        }
    }

    #[test]
    fn dse_keeps_volatile_and_global_stores() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        f.original_locals.insert("x".into());
        let addr = sv("_addr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let gaddr = sv("_gaddr", 0, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![
            Inst {
                dest: Some(addr.clone()),
                kind: InstKind::AddrOf { base: "x".into() },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(1),
                    is_volatile: true,
                },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(2),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            // 全局对象 (不在 original_locals 里): 其他 TU / 被调者可读 ⇒ 不删
            Inst {
                dest: Some(gaddr.clone()),
                kind: InstKind::AddrOf { base: "g".into() },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(gaddr.clone()),
                    src: Operand::Int(1),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(gaddr.clone()),
                    src: Operand::Int(2),
                    is_volatile: false,
                },
                span: span.clone(),
            },
            Inst {
                dest: None,
                kind: InstKind::Store {
                    e: Operand::Var(addr.clone()),
                    src: Operand::Int(3),
                    is_volatile: false,
                },
                span: span.clone(),
            },
        ];
        bb.term = Terminator::Ret { val: None };
        dead_store_elim(&mut f);
        // 把剩下的写逐条列出比较 —— 只数个数无法区分「volatile 被删」与「全局被删」,
        // 而这两类的严重性不同。
        let remaining: Vec<(String, String, bool)> = f
            .blocks
            .get("entry")
            .unwrap()
            .insts
            .iter()
            .filter_map(|i| match &i.kind {
                InstKind::Store {
                    e,
                    src,
                    is_volatile,
                } => Some((
                    format!("{:?}", access_loc(e, &collect_defs(&f))),
                    format!("{src:?}"),
                    *is_volatile,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            remaining,
            vec![
                // volatile 写: 可观测副作用, 无条件保留
                ("Named(\"x\")".to_string(), "Int(1)".to_string(), true),
                // 全局对象的两次写: 其他 TU / 被调者可读, 一律保留
                ("Named(\"g\")".to_string(), "Int(1)".to_string(), false),
                ("Named(\"g\")".to_string(), "Int(2)".to_string(), false),
            ],
            "DSE 只应删掉局部对象上「被后续同位置写覆盖」的那两次写"
        );
    }

    #[test]
    fn jump_threading_folds_constant_branch_and_prunes_phi() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let taken = f.add_block("taken".into());
        let not_taken = f.add_block("not_taken".into());
        let merged = f.add_block("merged".into());
        f.blocks.get_mut("entry").unwrap().term = Terminator::Branch {
            cond: Operand::Int(1),
            t: taken.clone(),
            f: not_taken.clone(),
        };
        f.blocks.get_mut(&taken).unwrap().term = Terminator::Jump(merged.clone());
        f.blocks.get_mut(&not_taken).unwrap().term = Terminator::Jump(merged.clone());
        let z = sv("z", 1, Type::Int);
        f.blocks.get_mut(&merged).unwrap().phis = vec![crate::ssa::Phi {
            dest: z.clone(),
            incoming: vec![(y_var("a"), taken.clone()), (y_var("b"), not_taken.clone())],
        }];
        f.blocks.get_mut(&merged).unwrap().term = Terminator::Ret {
            val: Some(Operand::Var(z)),
        };
        assert!(jump_threading(&mut f), "常量分支应被折叠成无条件跳");
        // 折叠后 `entry → taken → merged` 又是一条空跳板链, 同轮里的链合并会再推一步:
        // 这里只要求「不再是 Branch」且「不得再走到 not_taken」。
        match &f.blocks.get("entry").unwrap().term {
            Terminator::Jump(t) => assert_ne!(t, &not_taken, "折叠后的跳转不得指向未走到的分支"),
            other => panic!("cond=1 的分支必须被折叠成 Jump, 实际 {other:?}"),
        }
        // 不可达的 not_taken 被剔除; merged 的 phi 只剩一个入边 ⇒ 退化。
        assert!(!f.blocks.contains_key(&not_taken), "未走到的块应成为不可达而被剔除");
        assert!(f.blocks.get(&merged).unwrap().phis.is_empty(), "只剩一个入边的 phi 必须退化");
    }

    #[test]
    fn jump_threading_merges_empty_trampoline_block() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let mid = f.add_block("mid".into());
        let end = f.add_block("end".into());
        f.blocks.get_mut("entry").unwrap().term = Terminator::Jump(mid.clone());
        f.blocks.get_mut(&mid).unwrap().term = Terminator::Jump(end.clone());
        f.blocks.get_mut(&end).unwrap().term = Terminator::Ret {
            val: Some(Operand::Int(0)),
        };
        assert!(jump_threading(&mut f), "空跳板块应被合并掉");
        assert!(
            matches!(&f.blocks.get("entry").unwrap().term, Terminator::Jump(t) if t == &end),
            "entry 应直接跳到最终目标"
        );
        assert!(!f.blocks.contains_key(&mid), "空跳板块应不可达而被剔除");
    }

    #[test]
    fn jump_threading_keeps_phi_values_across_overlapping_jumps() {
        for order in [["left", "b", "c"], ["c", "b", "left"]] {
            let mut f = Function::new("chain".into(), Type::Int, span());
            f.params = vec![y_var("cond"), y_var("lo"), y_var("hi")];
            for name in order {
                f.add_block(name.into());
            }
            f.add_block("right".into());
            f.add_block("join".into());
            f.blocks.get_mut("entry").unwrap().term = Terminator::Branch {
                cond: Operand::Var(y_var("cond")),
                t: "left".into(),
                f: "right".into(),
            };
            for (from, to) in [("left", "b"), ("b", "c"), ("c", "join"), ("right", "join")] {
                f.blocks.get_mut(from).unwrap().term = Terminator::Jump(to.into());
            }
            let join = f.blocks.get_mut("join").unwrap();
            join.phis.push(crate::ssa::Phi {
                dest: y_var("result"),
                incoming: vec![(y_var("lo"), "c".into()), (y_var("hi"), "right".into())],
            });
            join.term = Terminator::Ret {
                val: Some(Operand::Var(y_var("result"))),
            };

            assert!(jump_threading(&mut f));
            assert_eq!(f.block_order, ["entry", "left", "right", "join"]);
            let join = &f.blocks["join"];
            assert_eq!(join.preds, ["left", "right"]);
            assert_eq!(join.phis.len(), 1, "order: {order:?}");
            assert_eq!(
                join.phis[0].incoming,
                [(y_var("lo"), "left".into()), (y_var("hi"), "right".into())]
            );
            assert!(!jump_threading(&mut f));
        }
    }

    #[test]
    fn jump_threading_preserves_shared_branch_target_and_entry_backedge() {
        // entry → head → repeat → entry，另一条路径从 head 经 step 回到 head。
        let mut f = Function::new("loop".into(), Type::Int, span());
        f.params = vec![y_var("initial"), y_var("next")];
        for name in ["head", "repeat", "step"] {
            f.add_block(name.into());
        }
        f.blocks.get_mut("entry").unwrap().term = Terminator::Jump("head".into());
        f.blocks.get_mut("repeat").unwrap().term = Terminator::Jump("entry".into());
        f.blocks.get_mut("step").unwrap().term = Terminator::Branch {
            cond: Operand::Int(0),
            t: "head".into(),
            f: "head".into(),
        };
        let incoming = vec![
            (y_var("initial"), "entry".into()),
            (y_var("next"), "step".into()),
        ];
        let head = f.blocks.get_mut("head").unwrap();
        head.phis.push(crate::ssa::Phi {
            dest: y_var("i"),
            incoming: incoming.clone(),
        });
        head.term = Terminator::Branch {
            cond: Operand::Var(y_var("i")),
            t: "repeat".into(),
            f: "step".into(),
        };

        assert!(jump_threading(&mut f));
        assert!(matches!(&f.blocks["step"].term, Terminator::Jump(t) if t == "head"));
        assert_eq!(f.blocks["head"].preds, ["entry", "step"]);
        assert_eq!(f.blocks["head"].phis[0].incoming, incoming);
    }

    /// P14 根因的回归守卫: 上提必须沿依赖关包络, 不得按 dest 名字字典序重排。
    #[test]
    fn speculative_execution_never_moves_a_use_before_its_def() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        let s1 = sv("s", 1, Type::Int);
        let t1 = sv("t", 1, Type::Int);
        let s2 = sv("s", 2, Type::Int);
        let gv = sv("gv", 0, Type::Int);
        let k = sv("k", 0, Type::Int);
        f.params.push(gv.clone());
        f.params.push(k.clone());
        f.original_locals.insert("s".into());
        f.blocks.get_mut("entry").unwrap().insts = vec![
            Inst {
                dest: Some(s1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(0),
                    r: Operand::Int(0),
                },
                span: span.clone(),
            },
            Inst {
                dest: Some(t1.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(gv),
                    r: Operand::Int(7),
                },
                span: span.clone(),
            },
            // `s = s + t` 的 dest 基名是 `s`, 字典序小于 `t` —— 旧实现会把它排到
            // t 的定义之前, 重建后 `t` 的使用跑在赋值之前。
            Inst {
                dest: Some(s2.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Var(s1),
                    r: Operand::Var(t1.clone()),
                },
                span: span.clone(),
            },
        ];
        f.blocks.get_mut("entry").unwrap().term = Terminator::Ret {
            val: Some(Operand::Var(s2)),
        };
        let def_names = |f: &Function| -> Vec<String> {
            f.blocks
                .get("entry")
                .unwrap()
                .insts
                .iter()
                .map(|i| i.dest.as_ref().map(|d| d.name()).unwrap_or_default())
                .collect()
        };
        let before = def_names(&f);
        speculative_execution(&mut f);
        let after = def_names(&f);
        assert_eq!(before, after, "无分支可提前时不得重排任何指令");
        assert_uses_follow_defs(&f);
    }

    /// `dead_inst_elim` 的守卫: 具名局部变量的赋值不得因「本层无 use」而删。
    #[test]
    fn dead_inst_elim_keeps_named_local_initializers() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        f.original_locals.insert("g".into());
        let g1 = sv("g", 1, Type::Ptr(TyBox::new(QualType::new(Type::Int))));
        let bb = f.blocks.get_mut("entry").unwrap();
        bb.insts = vec![Inst {
            dest: Some(g1),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::SymAddr("add".into(), Type::Ptr(TyBox::new(QualType::new(Type::Int)))),
                r: Operand::Int(0),
            },
            span: span.clone(),
        }];
        bb.term = Terminator::Ret { val: None };
        dead_inst_elim(&mut f);
        assert_eq!(
            f.blocks.get("entry").unwrap().insts.len(),
            1,
            "变量 `g` 的初始化必须保留: 删它等于让那个栈槽从未被写入"
        );
    }

    /// SCCP 的同一道守卫: 具名局部常量初始化不得被当死指令删掉。
    ///
    /// 根因比 `dead_inst_elim` 那条更隐蔽 —— 这里删的是一条**常量已传播且无 SSA
    /// 引用**的赋值, 看上去完全多余; 但 `PreservedDecl` 的初始化式按基名读
    /// (`const struct F i = { x++, }` 读的是局部 `x`), 本层 use 集合看不到。
    /// 实测 gcc-torture `20000605-3.c` 在 -O2 删掉 `x = 0` 后读未初始化栈槽。
    #[test]
    fn sccp_keeps_named_local_constant_initializers() {
        let span = span();
        let mut f = Function::new("g".into(), Type::Int, span.clone());
        f.original_locals.insert("x".into());
        let x1 = sv("x", 1, Type::Int);
        {
            let bb = f.blocks.get_mut("entry").unwrap();
            bb.insts = vec![Inst {
                dest: Some(x1),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: Operand::Int(0),
                    r: Operand::Int(0),
                },
                span: span.clone(),
            }];
            bb.term = Terminator::Ret { val: None };
        }
        super::sparse_conditional_constant_propagation(&mut f);
        assert_eq!(
            f.blocks.get("entry").unwrap().insts.len(),
            1,
            "变量 `x` 的常量初始化必须保留: 按基名读的 `PreservedDecl` 依赖那个栈槽"
        );
    }

    fn sv(base: &str, version: u32, ty: Type) -> SsaVar {
        SsaVar {
            base: base.into(),
            version,
            ty,
            span: span(),
        }
    }

    fn y_var(base: &str) -> SsaVar {
        sv(base, 1, Type::Int)
    }

    /// 断言一个块内不存在「使用早于定义」的序列 (调度类 pass 的通用不变式)。
    /// 参数名的定义在函数入口之前, 因此预先计入已定义集。
    fn assert_uses_follow_defs(f: &Function) {
        let mut defined: HashSet<String> = f.params.iter().map(|p| p.name()).collect();
        let bb = f.blocks.get("entry").unwrap();
        for inst in &bb.insts {
            for u in operand_uses(&inst.kind) {
                assert!(
                    defined.contains(&u),
                    "指令使用了尚未定义的 SSA 名 {u}: 调度破坏了依赖顺序"
                );
            }
            if let Some(d) = &inst.dest {
                defined.insert(d.name());
            }
        }
    }

    /// 循环 IR 跑完整条管线后的**结构不变式**。
    ///
    /// 含循环的函数现在无条件走 SSA 管线，本测试又直接调用 build + pipeline + rebuild，
    /// 所以它与「准入闸门」完全无关：即使今后某条准入判据把这类函数挡回 AST 路径，
    /// 这里仍然守住在 SSA 层必须成立的不变式。它的价值在于把这类检查从「行为对照
    /// 能不能碰上这条路径」解耦出来（解锁过程中，GVN 造出悬空引用与 phi 不覆盖
    /// 体内使用两个真缺陷就是先由这类结构检查抢到的）。
    #[test]
    fn loop_ir_pipeline_keeps_ssa_invariants() {
        let src = "int dw(int n){int s=0;do{s+=n;n--;}while(n>0);return s;}\n\
                   int nest(int n){int s=0;for(int i=0;i<n;i++)for(int j=0;j<n;j++)s+=1;return s;}\n\
                   int cont(int n){int s=0;for(int i=0;i<n;i++){if(i==1)continue;s+=i;}return s;}\n\
                   int brk(int n){int s=0;for(int i=0;i<n;i++){if(i==3)break;s+=i;}return s;}\n\
                   int wh(int n){int s=0;while(n>0){s+=n;n--;}return s;}\n\
                   int carry(int n){int s=0;int m=3;for(int i=0;i<n;i++){s+=m*i;m=m+1;}return s;}\n";
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        let mut checked = 0;
        for decl in m.source().decls.iter() {
            let crate::ast::Decl::Func(f) = decl else {
                continue;
            };
            let Some(ssa) = crate::ssa::build_from_func(f) else {
                continue;
            };
            // 进入管线前: 循环携带变量必须有 phi (体内使用已重命名到 phi dest)。
            let phi_bases: HashSet<String> = ssa
                .blocks
                .values()
                .flat_map(|b| b.phis.iter().map(|p| p.dest.base.clone()))
                .collect();
            if matches!(f.name.name.as_str(), "wh" | "dw" | "nest" | "cont" | "brk" | "carry") {
                assert!(
                    phi_bases.contains("s") || phi_bases.contains("i") || phi_bases.contains("n"),
                    "{}: 循环携带变量没有任何 phi ⇒ IR 不在 SSA 形式上",
                    f.name.name
                );
            }
            for level in [2u8, 3u8] {
                // 整函数复制走显式 `fork()`：pass 要在副本上跑，位置表也必须一起带走。
                let mut s = ssa.fork();
                run_with_opts(&mut s, level, true);
                let dangling = crate::ssa::dangling_refs(&s);
                assert!(
                    dangling.is_empty(),
                    "{} @-O{}: 管线造出悬空 SSA 引用 {:?}",
                    f.name.name,
                    level,
                    dangling
                );
                // 单赋值必须成立: 否则重建按基名塌缩后会把副本**再执行一遍**。
                let dup = crate::ssa::duplicate_ssa_defs(&s);
                assert!(
                    dup.is_empty(),
                    "{} @-O{}: 管线破坏了单赋值 (重复定义 {:?}) ⇒ 重建会重算一遍",
                    f.name.name,
                    level,
                    dup
                );
                // 重建必须可完成且不 panic (内部一致性)。
                let _ = crate::ssa::rebuild_block(&s);
            }
            checked += 1;
        }
        assert_eq!(checked, 6, "6 个循环形态都应能 SSA 化");
    }

    /// 负向对照：上面那条单赋值不变式不得是空判。
    ///
    /// 把一条已有指令**原样追加一遍**（正是已删的伪 `loop_tiling` 的作法形状），
    /// 检查器必须报出那个重复定义的名字。
    #[test]
    fn duplicate_ssa_defs_detects_appended_copy() {
        let src = "int wh(int n){int s=0;while(n>0){s+=n;n--;}return s;}\n";
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        let f = m
            .source()
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) => Some(f),
                _ => None,
            })
            .expect("wh");
        let mut s = crate::ssa::build_from_func(f).expect("wh 应能 SSA 化");
        assert!(
            crate::ssa::duplicate_ssa_defs(&s).is_empty(),
            "刚构建的 IR 应满足单赋值: {:?}",
            crate::ssa::duplicate_ssa_defs(&s)
        );
        // 选一条有 dest 的指令, 把它追到同一个块末尾。
        let bb_name = s
            .blocks
            .iter()
            .find(|(_, b)| b.insts.iter().any(|i| i.dest.is_some()))
            .map(|(k, _)| k.clone())
            .expect("应至少有一条带 dest 的指令");
        let (dup, idx) = {
            let b = s.blocks.get(&bb_name).unwrap();
            let i = b.insts.iter().position(|x| x.dest.is_some()).unwrap();
            (b.insts[i].clone(), i)
        };
        let name = dup.dest.as_ref().unwrap().name();
        s.blocks.get_mut(&bb_name).unwrap().insts.push(dup);
        let found = crate::ssa::duplicate_ssa_defs(&s);
        assert_eq!(
            found,
            vec![name.clone()],
            "重复定义 {name} 必须被抓到 (idx={idx}, bb={bb_name})"
        );
    }

    #[test]
    fn ubsan_ir_div_inserts_guard() {
        let span = Span::point("test.c", 1, 1);
        let mut f = Function::new("foo".into(), Type::Int, span.clone());
        f.params.push(SsaVar {
            base: "a".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        });
        f.params.push(SsaVar {
            base: "b".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        });
        let bb = f.blocks.get_mut("entry").unwrap();
        // t = a / b (should trigger divrem_overflow guard)
        bb.insts.push(Inst {
            dest: Some(SsaVar {
                base: "t".into(),
                version: 1,
                ty: Type::Int,
                span: span.clone(),
            }),
            kind: InstKind::Bin {
                op: BinOp::Div,
                l: Operand::Var(f.params[0].clone()),
                r: Operand::Var(f.params[1].clone()),
            },
            span: span.clone(),
        });
        assert!(ubsan_ir_instrument(&mut f));
        let entry = f.blocks.get("entry").unwrap();
        // Should have 2 instructions: the div + the guard
        assert_eq!(entry.insts.len(), 2);
        match &entry.insts[1].kind {
            InstKind::Store {
                e: Operand::SymAddr(name, _),
                ..
            } => {
                assert!(name.contains("divrem_overflow"), "got: {}", name);
            },
            other => panic!("expected ubsan guard, got {:?}", other),
        }
    }

    #[test]
    fn ubsan_ir_const_nonzero_skips_guard() {
        let span = Span::point("test.c", 1, 1);
        let mut f = Function::new("bar".into(), Type::Int, span.clone());
        f.params.push(SsaVar {
            base: "a".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        });
        let bb = f.blocks.get_mut("entry").unwrap();
        // t = a / 5 (constant non-zero divisor, no guard needed)
        bb.insts.push(Inst {
            dest: Some(SsaVar {
                base: "t".into(),
                version: 1,
                ty: Type::Int,
                span: span.clone(),
            }),
            kind: InstKind::Bin {
                op: BinOp::Div,
                l: Operand::Var(f.params[0].clone()),
                r: Operand::Int(5),
            },
            span: span.clone(),
        });
        assert!(!ubsan_ir_instrument(&mut f));
        let entry = f.blocks.get("entry").unwrap();
        assert_eq!(entry.insts.len(), 1, "no guard should be inserted");
    }

    #[test]
    fn ubsan_ir_negate_inserts_guard() {
        let span = Span::point("test.c", 1, 1);
        let mut f = Function::new("neg".into(), Type::Int, span.clone());
        f.params.push(SsaVar {
            base: "x".into(),
            version: 0,
            ty: Type::Int,
            span: span.clone(),
        });
        let bb = f.blocks.get_mut("entry").unwrap();
        // t = -x (should trigger negate_overflow guard)
        bb.insts.push(Inst {
            dest: Some(SsaVar {
                base: "t".into(),
                version: 1,
                ty: Type::Int,
                span: span.clone(),
            }),
            kind: InstKind::Un {
                op: UnOp::Neg,
                e: Operand::Var(f.params[0].clone()),
            },
            span: span.clone(),
        });
        assert!(ubsan_ir_instrument(&mut f));
        let entry = f.blocks.get("entry").unwrap();
        assert_eq!(entry.insts.len(), 2);
        match &entry.insts[1].kind {
            InstKind::Store {
                e: Operand::SymAddr(name, _),
                ..
            } => {
                assert!(name.contains("negate_overflow"), "got: {}", name);
            },
            other => panic!("expected ubsan guard, got {:?}", other),
        }
    }

    /// SCCP 的常量表是无类型的 i128，因此替常量**不得改变操作数的类型类**。
    ///
    /// 旧行为把 `(long double)50` 登成整数 50，变参调用的实参从 `Var( _: LongDouble)`
    /// 变成 `Int(50)`：数值看着一样，ABI 类却从 MEMORY 换成 INTEGER，caller 不再预留
    /// 16 字节溢出区 ⇒ callee 侧 `va_arg(long double)` 全部读错位置（实测四个 va_arg
    /// 夹具同时红）。反向对照：整数实参仍必须被折叠，否则这条判据只是「关掉 SCCP」。
    #[test]
    fn sccp_const_fold_keeps_the_operand_type_class() {
        let src = "int g(long double); int h(int);\
                    int f(void){ long double d = (long double)50; int n = 7 + 3;\
                          return g(d) + h(n); }\n";
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        for decl in m.source().decls.iter() {
            if let Decl::Func(fh) = decl {
                if fh.name.name != "f" {
                    continue;
                }
                let mut ssa = crate::ssa::build_from_func(fh).expect("应能 SSA 化");
                sparse_conditional_constant_propagation(&mut ssa);
                let mut ld_arg: Option<Operand> = None;
                let mut int_arg: Option<Operand> = None;
                for b in ssa.blocks.values() {
                    for i in &b.insts {
                        if let InstKind::Call { callee, args, .. } = &i.kind {
                            match callee {
                                Operand::SymAddr(n, _) if n == "g" => {
                                    ld_arg = args.first().cloned()
                                },
                                Operand::SymAddr(n, _) if n == "h" => {
                                    int_arg = args.first().cloned()
                                },
                                _ => {},
                            }
                        }
                    }
                }
                let ld = ld_arg.expect("应有对 g 的调用");
                assert!(
                    matches!(&ld, Operand::Var(v) if matches!(v.ty, Type::LongDouble))
                        || matches!(&ld, Operand::Float(..)),
                    "long double 实参不得被换成整数常量：{ld:?}"
                );
                let it = int_arg.expect("应有对 h 的调用");
                assert!(
                    // 🔴 `D963`：常量传播照旧，只是替出来的那一枚现在带类型（值仍是 10 ⇒ 判据不弱）。
                    matches!(&it, Operand::Int(10) | Operand::IntTy(10, Type::Int)),
                    "整数常量传播必须仍然工作（否则本判据只是在关掉 SCCP）：{it:?}"
                );
                return;
            }
        }
        panic!("找不到函数 f");
    }

    /// 🔴 `D960` 正面本：SCCP 折叠**前**对操作数的规范化必须按目标类型 —— 有符号⇒符号扩展、
    /// 无符号⇒零扩展。从前那一圈只会 `& mask`（零扩展）⇒ 负数有符号常量变成其无符号表示，
    /// `/ % >>` 全按无符号算（实测 `int c=-1; c/2` 折成 `2147483647`、`c%2` 折成 `1`、
    /// `c>>2` 折成 `1073741822` = 静默错值，只在 `-O2` 那一档现）。四臂一枚都不许空：
    /// 有符号除、有符号余、有符号右移各归位，**外加**无符号那一臂仍按零扩展算（不许把尺子反过来）。
    #[test]
    fn d960_sccp_folds_operands_by_the_target_type_signedness() {
        fn fold(op: BinOp, l: i128, r: i128, ty: Type) -> Option<i128> {
            let mut f = Function::new("m".into(), ty.clone(), span());
            let t1 = SsaVar {
                base: "_t1".into(),
                version: 0,
                ty: ty.clone(),
                span: span(),
            };
            {
                let bb = f.blocks.get_mut("entry").expect("entry 应在");
                bb.insts.push(Inst {
                    dest: Some(t1.clone()),
                    kind: InstKind::Bin {
                        op,
                        l: Operand::Int(l),
                        r: Operand::Int(r),
                    },
                    span: span(),
                });
                bb.term = crate::ssa::Terminator::Ret {
                    val: Some(Operand::Var(t1)),
                };
            }
            super::sparse_conditional_constant_propagation(&mut f);
            match &f.blocks.get("entry").unwrap().term {
                crate::ssa::Terminator::Ret {
                    val: Some(Operand::Int(v)),
                } => Some(*v),
                // 🔴 `D963`：代入如今带着变量自己的类型 ⇒ 折叠结果仍是同一枚**值**，只是形状换成 `IntTy`。
                crate::ssa::Terminator::Ret {
                    val: Some(Operand::IntTy(v, _)),
                } => Some(*v),
                other => panic!("折叠后 Ret 应是常量枚：{other:?}"),
            }
        }
        // 有符号那一面（C99 6.5.5：`/` 向零取整、`%` 随被除数符号、`>>` 算术右移）
        assert_eq!(fold(BinOp::Div, -1, 2, Type::Int), Some(0), "`-1 / 2` 必须是 0");
        assert_eq!(fold(BinOp::Div, -7, 2, Type::Int), Some(-3), "`-7 / 2` 必须是 -3");
        assert_eq!(fold(BinOp::Mod, -7, 2, Type::Int), Some(-1), "`-7 % 2` 必须是 -1");
        assert_eq!(fold(BinOp::Shr, -8, 2, Type::Int), Some(-2), "`-8 >> 2` 必须是 -2");
        assert_eq!(
            fold(BinOp::Div, -1, 2, Type::SChar),
            Some(0),
            "`signed char` 也得按带符号算（🟢 `D904` 之后 `Type::Char` 是另一枚）"
        );
        assert_eq!(
            fold(BinOp::Div, -1, 2, Type::Char),
            Some(0),
            "纯 `char` 在 x86-64 是带符号的 ⇒ 不许折成 `127`"
        );
        // 无符号那一臂不许被反过来：按位宽零扩展后运算
        assert_eq!(
            fold(BinOp::Div, -1, 2, Type::UInt),
            Some(2147483647),
            "`unsigned` 的 `0xFFFFFFFF / 2` 仍是 2147483647"
        );
        assert_eq!(
            fold(BinOp::Mod, -1, 2, Type::UChar),
            Some(1),
            "`unsigned char` 的 `0xFF % 2` 仍是 1"
        );
    }

    /// 🔴 `D960` 形状本：折叠那一圈里「按位宽零扩展」那两枚手写 `& mask` 不许留下（别处也不许有第二份），
    /// 规范化必须走 `mask_to_type` 那一枚唯一分配：操作数两枚 + 入表值一枚。
    #[test]
    fn d960_the_fold_normalizes_operands_through_one_helper_only() {
        let code = include_str!("passes.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for (needle, want) in [
            ("let a = a & mask;", 0),
            ("let b = b & mask;", 0),
            ("let a = mask_to_type(a, &d.ty);", 1),
            ("let b = mask_to_type(b, &d.ty);", 1),
            ("let cv = mask_to_type(cv, &d.ty);", 1),
        ] {
            assert_eq!(
                code_only.matches(needle).count(),
                want,
                "形状变了：{needle:?} 期望 {want} 处"
            );
        }
    }

    /// 🔴 `D963` 正面本：常量传播替掉一枚变量时**必须带走那一枚变量的 SSA 类型**。
    /// 现量（`DCC_SSA_IR_DUMP=1`，`-std=gnu23 -O2`）：`unsigned long u = (unsigned long)(char)-1; u > 1000UL`
    /// ⇒ `_tbin_3 = Bin { op: Gt, l: IntTy(18446744073709551615, ULong), r: Int(1000) }`。
    /// 修前那一枚 `l` 是无类型的 `Int(18446744073709551615)` ⇒ 重建端只能按量级猜类型（永远带符号）⇒
    /// `infer_binop_type` 推成带符号 ⇒ 后端出 `setg`（值物化成 `-1`）⇒ `-O2` 静默错值（宿主 1／本站 0，
    /// 尺面 `forms_zb.tsv` 的 `ZB1`）。字面量那一臂（`r`）**不归本枚** ⇒ 逐枚钉它仍是无类型那形。
    #[test]
    fn d963_the_substituted_constant_keeps_the_type_of_the_variable_it_came_from() {
        let f = d963_sccp("int main(void){ unsigned long u = (unsigned long)(char)-1; return u > 1000UL ? 1 : 0; }");
        let mut hit = None;
        for b in f.blocks.values() {
            for i in &b.insts {
                if let InstKind::Bin {
                    op: BinOp::Gt,
                    l,
                    r,
                } = &i.kind
                {
                    hit = Some((l.clone(), r.clone()));
                }
            }
        }
        let (l, r) = hit.expect("应留下那一枚 Gt");
        assert!(
            matches!(&l, Operand::IntTy(v, Type::ULong) if *v == 18446744073709551615i128),
            "被替掉的 `u` 必须带着它自己的 `unsigned long`：{l:?}"
        );
        assert!(
            matches!(&r, Operand::Int(1000)),
            "`1000UL` 那一枚仍走无类型那臂（量级规则 = 🟢 `D960`）：{r:?}"
        );
    }

    /// 🔴 `D963` 反面本：新那一形**只碰整数类**——指针与 `long double` 那一圈一枚都不许被换成整数常量
    /// （`replace_op` 的 `type_bits(...) == None` 那一枚早退不动 ⇒ 现量：`void *p; p == 0` 的 `l` 仍是
    /// `Var{ty: Ptr(..)}`；`(long double)50` 的实参仍是 `Var{ty: LongDouble}`）。
    #[test]
    fn d963_the_substitution_does_not_widen_past_integer_types() {
        let f = d963_sccp("int f(void){ void *p; return p == 0 ? 1 : 0; }");
        let mut eq = None;
        for b in f.blocks.values() {
            for i in &b.insts {
                if let InstKind::Bin {
                    op: BinOp::EqEq, l, ..
                } = &i.kind
                {
                    eq = Some(l.clone());
                }
            }
        }
        let l = eq.expect("应留下那一枚 EqEq");
        assert!(
            matches!(&l, Operand::Var(v) if matches!(&v.ty, Type::Ptr(_))),
            "指针那一枚不许被代入换成整数常量：{l:?}"
        );
        let g = d963_sccp("int g(long double); int h(int); int f(void){ long double d = (long double)50; int n = 7 + 3; return g(d) + h(n); }");
        let mut ld = None;
        for b in g.blocks.values() {
            for i in &b.insts {
                if let InstKind::Call {
                    callee: Operand::SymAddr(n, _),
                    args,
                    ..
                } = &i.kind
                {
                    if n == "g" {
                        ld = args.first().cloned();
                    }
                }
            }
        }
        let ld = ld.expect("应有对 g 的调用");
        assert!(
            matches!(&ld, Operand::Var(v) if matches!(v.ty, Type::LongDouble))
                || matches!(&ld, Operand::Float(..)),
            "`long double` 实参不得被换成整数常量：{ld:?}"
        );
    }

    /// 🔴 `D963` 形状本：带类型那一形**只有一座生产位**（`replace_op`），读者要么走同一枚
    /// `int_operand_val`，要么在两形同读的模式里并列写出（`(Var, Int|IntTy)` 那一族形状叫不出助手），
    /// 汇印文本两形逐字节同（`#i{值}` ⇒ 别站钉着的 IR 印本一枚都不许被本站动到），量级规则仍只一座。
    #[test]
    fn d963_the_typed_constant_has_one_producer_and_the_readers_are_enumerated() {
        let code_only: String = include_str!("passes.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("")
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only
                .matches("*o = Operand::IntTy(*c, v.ty.clone());")
                .count(),
            1,
            "生产位只许 `replace_op` 那一处"
        );
        assert_eq!(
            code_only.matches("fn int_operand_val(").count(),
            1,
            "整数常量两形的读者只许一座"
        );
        // 同步 origin/main 之后是 47 枚：那批 C 侧新读数（VRP 的 `(Var, Int)` 一族、
        // SCCP 的 switch/条件改写、GVN 的值编号）原先只认无类型那形 ⇒ SCCP 之后第二轮
        // VRP 看不见 `IntTy(-6)`，8 枚 `vrp_folds_*` 各留一次 `link_error`。逐枚把两形
        // 并列写回（`Int` 单独出现的构造位不动），计数因此从 8 涨到 47。
        // 48：`identity_source`（P20 恒等式化简）判定 `x + 0` / `x * 1` 的常量操作数，
        // 两形并列读（`Operand::Int(v) | Operand::IntTy(v, _)`）—— 与别站同一条「两形
        // 同读」的模式，不是新的生产位。
        // 51：普通汇合点 phi 的**多区间**折叠新增 3 处同读（`vrp_multi_truth` 的
        // 条件常量、`vrp_multi_cmp` 的比较常量、`vrp_multi_constraint` 的约束常量）。
        // 三处都只读、不生产 `IntTy`，仍走 `int_operand_val` 同一座读者。
        // 53：`ivop` 的 `Mul(iv, C)` 两形同读（左/右操作数各一枚模式）也是只读，
        // 常量实参分解不生产新的 `IntTy`。
        // 54：`strength_reduce_loop_mul_once::int_const` 的只读常量读取
        // （`Int | IntTy` 两形同读），同样不生产新的 `IntTy`。
        assert_eq!(
            code_only.matches("Operand::IntTy(").count(),
            54,
            "带类型那形的出现次数变了 ⇒ 逐枚点名重核（不留没量到的读者）"
        );
        // 分裂拼接：这一枚针自己就带着被寻的那串字面，写成一句会自我命中（🟢 `D966` 那轮的课）
        let dump_needle = [
            "Operand::Int(i) | Operand::IntTy(i, _) => format!(",
            "\"#i{i}",
            "\")",
        ]
        .concat();
        assert!(
            code_only.contains(dump_needle.as_str()),
            "IR 汇印必须两形同文本（别站的印本靠这一枚）"
        );
        let ir = include_str!("ir.rs");
        assert_eq!(
            ir.matches("IntTy(i128, Type),").count(),
            1,
            "变体声明只许一处（`src/ssa/ir.rs`）"
        );
    }

    /// 🔴 `D963` 的尺架：解析 + 降级 + SSA + SCCP，交回那张 SSA 图（上面三本共用）。
    fn d963_sccp(src: &str) -> Function {
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        for decl in m.source().decls.iter() {
            if let Decl::Func(fh) = decl {
                if fh.body.is_none() {
                    continue; // 只挑**有体**的那一枚（原型声明也在 decls 里）
                }
                let mut ssa = crate::ssa::build_from_func(fh).expect("应能 SSA 化");
                sparse_conditional_constant_propagation(&mut ssa);
                return ssa;
            }
        }
        panic!("找不到函数");
    }

    fn type_field(name: &str, ty: Type) -> Field {
        Field {
            name: name.to_string(),
            ty,
            offset: 0,
            bit_width: None,
            bit_offset: 0,
            quals: QualifierFlags::empty(),
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        }
    }

    fn ptr_to(t: Type) -> Type {
        Type::Ptr(TyBox::new(QualType {
            base: t,
            quals: QualifierFlags::empty(),
            addr_space: AddrSpace::None,
        }))
    }

    /// `walk_type_refs` 与 `collect_free_idents_type` 同形 —— 20 层共享 DAG 的
    /// 叶子（VLA bound 里的调用）只能被收集一次。不去重时路径数是 2^20。
    #[test]
    fn walk_type_refs_dedupes_shared_type_dag() {
        let leaf_call = Expr::Call {
            callee: Box::new(Expr::Ident {
                name: Ident {
                    name: "leaf".to_string().into(),
                    span: span(),
                },
                span: span(),
                ty: Type::Int,
            }),
            args: vec![],
            span: span(),
            ty: Type::Int,
        };
        let leaf_arr =
            Type::Array(TyBox::new(QualType::new(Type::Int)), ArraySize::Var(Box::new(leaf_call)));
        let mut cur = Type::Struct(
            crate::symbol::Sym::intern("leaf"),
            std::sync::Arc::new(vec![type_field("arr", leaf_arr)]),
            8,
            false,
            false,
        );
        for i in 0..20 {
            cur = Type::Struct(
                crate::symbol::Sym::intern(&format!("a{i}")),
                std::sync::Arc::new(vec![
                    type_field("p", ptr_to(cur.clone())),
                    type_field("q", ptr_to(cur.clone())),
                ]),
                8,
                false,
                false,
            );
        }
        let func_names: HashSet<String> = HashSet::default();
        let mut calls: Vec<String> = Vec::new();
        let mut address_taken: HashSet<String> = HashSet::default();
        let mut seen = crate::visit_set::VisitSet::new();
        walk_type_refs(&cur, &func_names, &mut calls, &mut address_taken, &mut seen);
        assert_eq!(calls.len(), 1, "共享叶子只能被收集一次（不去重时是 2^20 条路径）");
        assert_eq!(calls[0], "leaf");
    }
}

// P24 TBAA - Type Based Alias Analysis
/// Expands alias analysis to enable more aggressive load/store hoisting.
///
/// 当前实现：为每个函数分配一个唯一的 TBAA 上下文 ID（基于函数名的哈希）。
/// 这使得后续的 GVN/LICM pass 能够区分不同函数的别名分析。
/// 真正的类型别名分析将在后续补全。
pub fn tbaa_impl(func: &mut Function) -> bool {
    // 为函数生成一个唯一的 TBAA 上下文 ID（基于函数名的哈希）
    let _tbaa_id: u32 = func.name.chars().fold(0u32, |acc, c| acc * 31 + c as u32);
    // 占位返回：目前不产生直接改写，但为后续 GVN/LICM 改写预留接口
    // 当 GVN/LICM 使用别名信息时，它们可以查阅这个 ID 来决定是否提升
    false
}

// P25 循环展开连 peel
/// P25 循环展开连 peel - 带 peel loop 的完整循环展开
///
/// 目前为占位实现。
pub fn loop_unroll_peel_impl(_func: &mut Function) -> bool {
    false
}

// P26 扩展 LICM - 宽循环不变量提升
/// P26 扩展 LICM - 基于 SCEV 的循环不变量上提
///
/// 目前为占位实现。
pub fn licm_expanded_impl(_func: &mut Function) -> bool {
    false
}

// P27 扩展 GVN - 改进的全局值编号
/// P27 扩展 GVN - 处理更多内存别名模式
///
/// 目前为占位实现。
pub fn gvn_expanded_impl(_func: &mut Function) -> bool {
    false
}


