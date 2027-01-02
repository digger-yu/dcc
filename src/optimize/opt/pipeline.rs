// src/opt.rs - typed IR 优化 passes
// 优化在 IR 层做数据流/常量传播，后端只负责指令选择。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::ast::{
    AddrSpace, ArraySize, BinOp, Block, BlockItem, Decl, Expr, FuncDecl, Ident, InitItem, Program,
    QualifierFlags, Stmt, Type, UnOp, VarDecl,
};
use crate::const_eval;
use crate::diagnostics::Span;
use crate::ir::Module;

// Inline policy constants
//
// These govern the inliner's behaviour at each optimisation level.
// The Linux kernel relies on `__always_inline` / `__attribute__((always_inline))`
// being honoured unconditionally, and on `__attribute__((noinline))` preventing
// inlining.  Getting these wrong can cause functional correctness issues
// (e.g. percpu access macros, bit-op inline functions).

/// Maximum call-chain depth for speculative (non-forced) inlining.
/// `always_inline` / `flatten` bypass this limit.
/// 含 computed-goto 的函数进入严格派发重建的 IR 块数上限。
/// 超过它保持 analysis-only：严格重建在超大派发函数上的质量仍不达标（§2.21）。
const MAX_DISPATCH_STRICT_IR_BLOCKS: usize = 1024;

/// 诊断级块数上限覆盖（`DCC_DISPATCH_STRICT_BLOCKS=N`）。
///
/// 只用于给超预算热函数（如 `sqlite3VdbeExec` 2491 块）做严格重建的 A/B 与代价
/// 模型立项调研；默认仍用 `MAX_DISPATCH_STRICT_IR_BLOCKS`，不改变任何产品路径。
/// 不缓存：每个函数读一次环境变量可接受，且避免测试并行时线程局部状态不一致。
fn dispatch_strict_ir_block_budget() -> usize {
    std::env::var("DCC_DISPATCH_STRICT_BLOCKS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(MAX_DISPATCH_STRICT_IR_BLOCKS)
}

const INLINE_MAX_DEPTH: u32 = 8;

/// 「强制内联」（`always_inline` / `flatten`）的深度上限，与投机的 8 层分开。
///
/// 为什么必须分开：`__always_inline` 是**语义**要求（GCC 展开不了就直接报错），
/// 而内核 `mm/memory.c` 那条链自己就有 7 层：
/// `copy_p4d_range → copy_pud_range → copy_pmd_range → copy_pte_range →
///  folio_dup_file_rmap_* → __folio_dup_file_rmap → __folio_rmap_sanity_checks`，
/// 中间任何一层再叠一个局部助手就撞 8 层线。撞线的后果不是「少一个优化」而是**多留
/// 一份外带副本**：副本里 `switch (level) { … default: BUILD_BUG(); }` 的选择子是
/// **运行时形参**，`default` 永远可达 ⇒ 产物里留下 `__compiletime_assert_NNN` 的
/// 调用 ⇒ 链接期未定义引用（实测 `mm/memory.o` 3 条；gcc 侧这两个名字连定义都不存在）。
///
/// 仍不是无限（24）：真正的无限展开只可能来自 `always_inline` 互递归，而那在 GCC 里
/// 本来就是编译错误；内核实测最深一条 ≤ 10 层，撞到 24 说明有环，应当拒绝。
const INLINE_MAX_DEPTH_FORCED: u32 = 24;

// Inline decision tracing
//
// Set DCC_INLINE_TRACE=1 in the environment to emit one line per inline
// decision to stderr.  Useful for debugging kernel builds where
// __always_inline / noinline correctness is critical.

static INLINE_TRACE_ENABLED: OnceLock<bool> = OnceLock::new();

/// `DCC_REBUILD_DUMP=1` 诊断窗口：打印 `rebuild_block` 产出的函数体 AST；
/// `DCC_REBUILD_DUMP_FN=<名>` 只打印指定函数。与 `DCC_DUPARG_DUMP`/
/// `DCC_MEMDBG` 同风格。重建后的 AST 是「IR 已走完、汇编已太远」的盲区：
/// torture pr104814 的「`if(c) break else break` 被发在内层循环」就是靠它看到的。
/// 用 `OnceLock` 缓存：本判据在**每个函数**的重建点上求值，`env::var` 每次都要拿锁。
static REBUILD_DUMP: OnceLock<(bool, Option<String>)> = OnceLock::new();

fn rebuild_dump_cfg() -> &'static (bool, Option<String>) {
    REBUILD_DUMP.get_or_init(|| {
        (
            std::env::var("DCC_REBUILD_DUMP").is_ok(),
            std::env::var("DCC_REBUILD_DUMP_FN").ok(),
        )
    })
}

fn inline_trace_enabled() -> bool {
    *INLINE_TRACE_ENABLED.get_or_init(|| {
        std::env::var("DCC_INLINE_TRACE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

/// P0 的 analysis-only 半边：严格通道因 `&&`/`||`/`?:` 的急切求值 bail 时，
/// 是否仍用 analysis IR 给原 AST 分配寄存器家。
///
/// 默认**关**：实测 SQLite speedtest 的墙钟在噪声内（home 9.06 s vs 无 home
/// 9.08 s，5 轮交错），而 `bar(int,double*)` 这类函数的帧反而从 0x30 涨到 0x40
/// （多保存两个 callee-saved 号）。这与 `DCC_SHARED_SLOTS_ALL` 的 +1.8% 教训同源：
/// 先给「本来没有家」的函数加号不是收益，必须连同 live-range/分配质量一起量。
/// `DCC_IF_COND_HOMES=1` 保留为实验档（readout 与产物都必须显式打开）。
fn cond_home_fallback_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_IF_COND_HOMES")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// Emit a single trace line for an inline decision.
/// Format: `dcc-inline: <decision> <callee> [reason]`
fn trace_inline_decision(callee: &str, decision: &str, reason: &str) {
    if inline_trace_enabled() {
        eprintln!("dcc-inline: {} {} ({})", decision, callee, reason,);
    }
}

/// 按 -O 级别运行 IR 优化。
///
/// 优化语义约束:
/// - `-fno-strict-aliasing`: 关闭标量记录字段存储转发中的跨类型不别名推断。
///   其余别名分析仍保持类型不敏感和保守。
/// - `-fno-strict-overflow` (默认): 不假设有符号溢出为未定义行为. 常量折
///   叠使用 wrapping 算术, 循环优化不做基于无溢出的范围推断. 未来若添
///   加基于有符号溢出 UB 的优化需检查 target.strict_overflow.
/// - 常量折叠 (fold_constants): 编译期常量使用 wrapping_add/sub/mul,
///   与 C 标准整数语义一致 (模算术).
///
/// 内联策略:
/// - `-O0`: 仅内联 `always_inline` / `flatten` 标记的函数 (内核正确性
///   依赖, 如 percpu 宏). 不受尺寸限制.
/// - `-O1-O2`: 仅 `always_inline` / `flatten` (未来计划加入成本模型
///   驱动的 `static inline` 内联).
/// - `-O3`: 额外启发式内联小型 `static` 零参函数 (cost ≤ 20 AST nodes).
/// - `noinline` 属性始终被尊重 (除非与 `always_inline` 冲突, 此时
///   `always_inline` 优先, 与 GCC 行为一致).
/// - speculative 内联深度上限 `INLINE_MAX_DEPTH` (8)，强制内联另有
///   `INLINE_MAX_DEPTH_FORCED` (24) —— 两者不能共用一条线，理由见后者的注释。
///   递归函数通过 callee-name 检测阻止直接递归内联。
pub fn optimize(module: &mut Module, level: u8) {
    optimize_with_target(module, level, false, 0);
}

/// 带目标信息的优化入口。
///
/// `has_vnni`: 目标是否支持 VNNI 指令
/// `vec_bits`: 向量寄存器位宽 (256/512)
pub fn optimize_with_target(module: &mut Module, level: u8, has_vnni: bool, vec_bits: u32) {
    // Default: strict_aliasing=true (C standard semantics), debug_info=false
    // (`optimize_with_target` 的既有调用方都不带 -g 信息; 需要时走
    // `optimize_with_full_target`)。`register_homes=true`：这条入口的既有调用方
    // 都是 x86_64 单测与宿主路径。
    optimize_with_full_target(
        module, level, has_vnni, vec_bits, true, false, true, false, false, true, true, false,
    );
}

/// 带完整目标信息的优化入口。
///
/// `strict_aliasing`: -fno-strict-aliasing 时为 false, 别名分析合并所有指针
/// `strict_overflow`: -fno-strict-overflow 时为 false, 禁止依赖有符号不溢出的推理
/// `code16`: -m16（16 位实模式 setup 代码）。该目标的产物受 `setup.ld` 的
///   `_end <= 0x8000` 硬约束，而 gcc 在 `-Os` 下对 `arch/x86/boot/*.c` 的
///   `static` 函数**保持独立副本**（`enable_a20` 296 字节 vs 内联后的 3574 字节）。
///   因此这一档默认把投机内联（成本模型推断）降到 `level 0`，只保留
///   `always_inline`/`flatten` 这条语义必需的通道（`DCC_M16_INLINE` 可显式抬高）；
///   不影响 x86_64 产物。
/// `register_homes`: 目标后端是否认寄存器家（`home_support(arch) ==
///   StackAndRegister`，今天只有 x86_64）。为 false 时整条寄存器分配不跑：
///   非 x86_64 后端的变量模型只有栈，给出 `Reg` 家会被 `check_program_homes`
///   判成 E1130 硬错误。
/// `x86_backend`: 目标是 x86_64（含 `-m16`）。只用来决定要不要插那条注释式
///   `asm volatile("#pragma omp simd")`：其它后端的汇编器把它当未知助记符报 E0311。
pub fn optimize_with_full_target(
    module: &mut Module,
    level: u8,
    has_vnni: bool,
    vec_bits: u32,
    strict_aliasing: bool,
    debug_info: bool,
    strict_overflow: bool,
    pic: bool,
    code16: bool,
    register_homes: bool,
    x86_backend: bool,
    mir_owns_ra: bool,
) {
    // 体检（`DCC_PASS_STATS=1`，见 `pass_probe` 模块）：记下 -O 档并清空上一模块的累计。
    // 必须在第一个 `probe` 调用点之前，否则首个 pass 的统计会算进上一个模块。
    crate::pass_probe::begin(level, module.source());
    // TEMP DIAGNOSTIC (agent2): DCC_OPT_SKIP=prune,gvn,loop,ssa,...
    // 与下面的 `opt_skipped` 同一开关；保留这个闭包是因为 SSA 门控 (`skip("ssa")`)
    // 仍在用它，删掉闭包就得连那条调用一起换，属于非冲突区的无谓改动。
    let skip = |n: &str| -> bool {
        std::env::var("DCC_OPT_SKIP")
            .map(|v| v.split(',').any(|p| p.trim() == n))
            .unwrap_or(false)
    };
    // 比较恒等式折叠: `(a < b) != (b > a)` 这类关系恒等式在**任何** -O 档都要折掉,
    // 与 GCC 前端 fold-const 一致; 否则 `link_error()` 之类的死调用会留在产物里
    // (gcc.dg pr27302 / pr27302-2 在默认档位链接失败)。必须排在 level==0 提前返回之前。
    // 本 TU 的「被哪些门跳过」从空表开始（`DCC_GATE_TRACE=1` 时在出口打印）。
    gate_trace_reset();
    // 本 TU 的表达式位置展开预算复位（见 `INLINE_EXPR_SPLICE_NODE_BUDGET`）。
    reset_expr_splice_budget(module);
    // 本模块的事实集。AST 层 pass 无法逐函数报告改写名，统一按
    // `Invalidates` 失效（`facts::run_pass`）；真正的逐函数重算发生在
    // `run_ssa_passes` 的逐函数循环里（那里天然知道改的是谁）。
    let mut facts = crate::facts::ModuleFacts::build(module.source());
    if !opt_skipped("fold_compare_identities") {
        crate::facts::run_pass("fold_compare_identities", module, &mut facts, |m| {
            crate::ast_cmp_fold::run(m, strict_overflow)
        });
    }
    // 「体只有 `return <编译期常量>;` 的 static 桩」的调用直接换成那个常量。
    //
    // **必须排在 `function_inline` 之前**（以前放在它之后，是错的，实测推翻）：
    // `static inline unsigned long stub(void) { return 0UL; }` + `if (stub()) trap();`
    // 交给内联先跑，调用点就不再有 `Call` 节点了 —— 内联展开成一个语句块，里面
    // `VarDecl __inl0$rv`（无初值）+ `__inl0$rv += 0;`，条件位置读的是这个**嵌块内的
    // 临时量**（`/tmp/kwred/w.c` + `DCC_DUMP_PASS=fold_const_return_calls` 实测），
    // 于是条件位置的常量桩引用一条都消不掉。内核里配置关掉的桩绝大多数是
    // `static inline` 一行 `return 0;/return NULL;`（`sme_get_me_mask()`、`bio_integrity()`、
    // `__blk_crypto_*` 守的那批），全部落在这条路上 ⇒ 换成先代回常量、再内联。
    // `-O0` 不做（保持「调试时看得见控制流」的原契约，与下面 `level == 0` 提前返回一致）。
    if level > 0 && !opt_skipped("fold_const_return_calls") {
        crate::facts::run_pass(
            "fold_const_return_calls",
            module,
            &mut facts,
            fold_const_return_calls,
        );
        dump_after_pass("fold_const_return_calls", module);
    }
    // `__builtin_sprintf` 返回值的编译期区间：把 `result != N` /
    // `result < MIN || MAX < result` 折成常量。必须在内联前做，格式实参里的
    // `int_range(min,max)` 还是直接调用，能拿到确定的区间摘要。
    if level > 0 && !opt_skipped("printf_return_value") {
        crate::facts::run_pass("printf_return_value", module, &mut facts, crate::printf_fold::run);
        dump_after_pass("printf_return_value", module);
    }
    if level > 0 && !opt_skipped("propagate_function_pointer_locals") {
        crate::facts::run_pass(
            "propagate_function_pointer_locals",
            module,
            &mut facts,
            propagate_function_pointer_locals,
        );
        dump_after_pass("propagate_function_pointer_locals", module);
    }
    // 内联: O0-O2 仅 always_inline/flatten; O3 额外启发式
    //
    // `code16`（-m16）例外：默认**收紧**到 level 0，即只保留成本模型之外的
    // `always_inline`/`flatten` 通道（`DCC_M16_INLINE` 可显式抬高）。
    //
    // 这一档的约束是**尺寸**而不是速度：setup 段只有 32KB（`setup.ld` 的
    // `_end <= 0x8000`）。gcc `-Os` 在同一个 TU 上把 `_parse_integer`、
    // `simple_guess_base`、`isdigit` 这类单点调用的 `static` 助手展开并删掉
    // 定义；但那套收益要靠 gcc 的成本模型逐站点判，dcc 的 `level 3` 全量启发式
    // 在 boot 代码上反而把 `enable_a20` 之类滚成 3574B（gcc 296B）。实测
    // 24 个 setup 对象：level 0 的尺寸最接近 gcc，`_end` 才过得了断言。
    let inline_level = if code16 {
        std::env::var("DCC_M16_INLINE")
            .ok()
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0)
    } else {
        level
    };
    // Unified IPA constant-argument specialization: clone branch-controlled
    // callees for literal call sites so downstream constant folding can remove
    // the specialized branches. Runs before inlining so the specialized body is
    // visible to the normal inline/fold pipeline.
    if level >= 1 && !opt_skipped("ipa_specialize") {
        crate::facts::run_pass("ipa_specialize", module, &mut facts, |m| {
            crate::ipa::specialize(m, level)
        });
        dump_after_pass("ipa_specialize", module);
    }
    if !opt_skipped("function_inline") {
        crate::facts::run_pass("function_inline", module, &mut facts, |m| {
            function_inline(m, inline_level)
        });
        dump_after_pass("function_inline", module);
    }
    // asm 只立即数操作数的常量代回：必须紧跟内联（内联产生的形参临时量就是它的主客户），
    // 而且必须在 `level == 0` 提前返回**之前** —— `-O0` 下 `always_inline` 照样会被展开，
    // 不代回就只能拿到寄存器（产物里的 `.altinstructions`/`__bug_table` 条目会坏掉，
    // 而编译本身不报错）。
    if !opt_skipped("fold_asm_immediate_consts") {
        if gate_skips(
            "fold_asm_immediate_consts",
            !crate::facts::any_func_has_inline_asm(module.source()),
        ) {
            gate_check_noop("fold_asm_immediate_consts", module, fold_asm_immediate_consts);
        } else {
            crate::facts::run_pass(
                "fold_asm_immediate_consts",
                module,
                &mut facts,
                fold_asm_immediate_consts,
            );
        }
    }
    // Unified IPA: drop discarded direct calls to leaf helpers proven
    // readnone/no-write/terminating, when every argument is side-effect-free.
    if level >= 1 && !opt_skipped("fold_unused_pure_calls") {
        crate::facts::run_pass(
            "fold_unused_pure_calls",
            module,
            &mut facts,
            crate::ipa::fold_unused_pure_calls,
        );
        dump_after_pass("fold_unused_pure_calls", module);
    }
    // `static inline` 的定义就是内联体：调用点全展开后没人引用就不发副本。
    // 必须排在内联之后（判据看的是展开后还剩不剩引用），且必须在 `level == 0`
    // 提前返回**之前** —— 内核 `arch_static_branch` 这类 `"i"(形参)` 的
    // `__always_inline` 助手在 -O0/-O1 没有跨函数 DCE，副本会直接编不出来。
    if !opt_skipped("drop_unused_static_inline_defs") {
        crate::facts::run_pass(
            "drop_unused_static_inline_defs",
            module,
            &mut facts,
            drop_unused_static_inline_defs,
        );
        dump_after_pass("drop_unused_static_inline_defs", module);
    }
    if level == 0 {
        // -O0 still skips the full AST optimizer, but on the MIR path run a
        // deliberately small, linear-time runtime cleanup set: scalar constant
        // folding, constant-local conditions, constant branches and their
        // unreachable cleanup.  No inlining/loop passes/dead-store loops, so
        // O0 compile time stays low and debuggability is preserved.  MIR then
        // lowers the cleaned AST directly.
        //
        // 选机制: DCC_SKIP_SSA_FOR_SMALL 环境变量可在 -O0 时跳过 SSA 重建。
        // 仅影响 run_ssa_passes 调用，其他 -O0 passes 始终运行。
        let func_node_count = module
            .source()
            .decls
            .iter()
            .filter_map(|d| match d {
                Decl::Func(f) => Some(
                    f.body
                        .as_ref()
                        .map(|b| b.items.iter().map(item_node_count).sum::<usize>())
                        .unwrap_or(0),
                ),
                _ => None,
            })
            .sum::<usize>();
        let skip_ssa_for_small = std::env::var("DCC_SKIP_SSA_FOR_SMALL")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(2000);
        let skip_ssa = func_node_count > 0 && func_node_count <= skip_ssa_for_small;
        if mir_owns_ra && !code16 && !skip("ssa") {
            if !opt_skipped("fold_constants") {
                crate::facts::run_pass("fold_constants@O0", module, &mut facts, fold_constants);
            }
            if !opt_skipped("propagate_const_locals_in_conditions") {
                crate::facts::run_pass(
                    "propagate_const_locals_in_conditions@O0",
                    module,
                    &mut facts,
                    propagate_const_locals_in_conditions,
                );
            }
            if !opt_skipped("fold_constant_branches") {
                crate::facts::run_pass(
                    "fold_constant_branches@O0",
                    module,
                    &mut facts,
                    fold_constant_branches,
                );
            }
            if !opt_skipped("eliminate_unreachable") {
                crate::facts::run_pass(
                    "eliminate_unreachable@O0",
                    module,
                    &mut facts,
                    eliminate_unreachable,
                );
            }
            if !opt_skipped("run_ssa_passes") && !skip_ssa {
                let snap = crate::facts::pre_pass("run_ssa_passes", module, &facts);
                crate::pass_probe::probe("run_ssa_passes", module, |m| {
                    run_ssa_passes(
                        m,
                        0,
                        strict_aliasing,
                        debug_info,
                        pic,
                        register_homes,
                        mir_owns_ra,
                        &mut facts,
                    )
                });
                crate::facts::post_pass("run_ssa_passes", module, &mut facts, snap);
            }
            if !pic && !opt_skipped("lower_switch_tables") {
                crate::facts::run_pass("lower_switch_tables@O0", module, &mut facts, |m| {
                    let mut changed = false;
                    for d in &mut m.source_mut().decls {
                        if let Decl::Func(f) = d {
                            if crate::ssa::structure::lower_switches_to_jumptable_in_func(f) {
                                changed = true;
                            }
                        }
                    }
                    changed
                });
            }
        }
        crate::pass_probe::flush("");
        gate_trace_flush(module);
        return;
    }
    // 未使用返回值的 `__printf_chk` 一族降成 `puts`/`putchar`/`fwrite`/`fputc`
    // （GCC 的 `gimple_fold_builtin_printf` 同一判据）。放在这里是因为它只看
    // 「语句位置上、结果被丢弃」的原样调用：过早的内联/传播会把 `__*_chk`
    // 包进临时量，反而看不见；-O0 不做，保持真实调用便于调试。
    if !opt_skipped("lower_unused_io_calls") {
        crate::facts::run_pass(
            "lower_unused_io_calls",
            module,
            &mut facts,
            crate::printf_fold::lower_unused_io_calls,
        );
        dump_after_pass("lower_unused_io_calls", module);
    }
    // 常量桩的代回在内联**之前**已经跑过一次（见上面的理由：晚于内联就只能看见
    // `__inl0$rv` 这种嵌块临时量，看不见桩调用）。这里再跑一次是便宜的：内联可能把
    // 新的桩调用带进原本不可达的位置，后面的 `while (0)` / `if (0)` 判据需要它们。
    if !opt_skipped("fold_const_return_calls") {
        crate::facts::run_pass(
            "fold_const_return_calls",
            module,
            &mut facts,
            fold_const_return_calls,
        );
        dump_after_pass("fold_const_return_calls", module);
    }
    // 同 TU 内「空体 void 函数」的调用就地吸收（上一行只管 `static` 常量桩，这一行管
    // 非 static、无返回值的空壳；两者合起来才能把内核那一族条件编译的空实现从产物里清掉）。
    if !opt_skipped("fold_empty_void_calls") {
        crate::facts::run_pass("fold_empty_void_calls", module, &mut facts, fold_empty_void_calls);
        dump_after_pass("fold_empty_void_calls", module);
    }
    // 常量桩折完后的第二跳：常量现在坐在局部里，循环条件读的是变量，
    // 不把它代回条件/选择子位置，`while (0)` / `if (0)` 删不掉（这是
    // 全树剩下 253 行未定义引用的主机制）。必须排在死分支折叠之前。
    if !opt_skipped("propagate_const_locals_in_conditions") {
        crate::facts::run_pass(
            "propagate_const_locals_in_conditions",
            module,
            &mut facts,
            propagate_const_locals_in_conditions,
        );
        dump_after_pass("propagate_const_locals_in_conditions", module);
    }
    // 位级常量传播：`a &= 1`、`a <<= 31`、`a *= 4` 这类直线运算后，
    // 用已知 0/1 位证明 `a & 1 == 0`、`a >= 0` 等条件恒假。它只改条件，
    // 判定不了就保持原样。
    if !opt_skipped("bit_ccp") {
        crate::facts::run_pass("bit_ccp", module, &mut facts, crate::bit_ccp::run);
        dump_after_pass("bit_ccp", module);
    }
    // `fabs` 非负 ⇒ `fabs(x) < 0.0` 一族恒假。与 `bit_ccp` 同层（只改条件，
    // 判不了就原样保留）。-O1 必须做：SSA 管线的入口是 `level < 2` 直接返回，
    // 而 execute/20020720-1.c 的判据在 -O1 就要求这条 `if` 消失（否则
    // `link_error` 在 -O1 产物里是链接期 undefined reference）。
    if !opt_skipped("fold_fabs_nonneg_compares") {
        crate::facts::run_pass(
            "fold_fabs_nonneg_compares",
            module,
            &mut facts,
            fold_fabs_nonneg_compares,
        );
        dump_after_pass("fold_fabs_nonneg_compares", module);
    }
    // 等值事实传播：`a.x = i;` 之后 `a.x != i` 恒假（含 `if` 两支给同一个值的合流）。
    // 与 `bit_ccp` 同层：都只改条件、判定不了就原样保留。
    if !opt_skipped("equal_prop") {
        crate::facts::run_pass("equal_prop", module, &mut facts, crate::equal_prop::run);
        dump_after_pass("equal_prop", module);
    }
    // IPA modref: 跨过程 "哪些指针形参被写穿" 摘要 + 只对「地址逃逸点全部是已证明
    // 不写的调用实参」的局部折叠 __builtin_constant_p。必须排在 fold_constants 之前:
    // 折出的 Int(1) 之后的 fold_expr / SCCP 才能把 `!1` 折成 0、删掉 `if(!1) abort();`。
    //
    // 从 **-O1** 起就要跑：`__builtin_constant_p` 是编译期谓词，GCC 从 -O1 起就会
    // 把「内联后已实体化成字面量初值的形参」答成 1（execute/builtin-constant.c、
    // bcp-1.c 的 opt0/opt1 在 -O1 就断言 1）。更关键的是它同时把剩余的
    // `__builtin_constant_p(非常量实参)` 在 AST 层解析成 0 —— 漏到 SSA 后 SCCP 会
    // 先代回实参常量、codegen 再误判成常量表达式。
    if level >= 1 && !opt_skipped("ipa_modref") {
        // 门只能用模块级 any —— 逐函数位在内联之后必然过期。真源是
        // 「全模块有没有任何一处 `__builtin_constant_p` 调用」；没有就是无事可做。
        // pass 管理器的门与这里的模块级判据同源；并查一次是为了把决定记进
        // `DCC_PASS_LEDGER`（跳过的 pass 也有可查的原因，而不是靠猜）。
        let mgr_gate = crate::pass_probe::gate("ipa_modref");
        if gate_skips(
            "ipa_modref",
            !crate::facts::any_func_has_builtin_constant_p(module.source()) || !mgr_gate,
        ) {
            gate_check_noop("ipa_modref", module, |m| {
                crate::ipa_modref::run(m, level);
            });
        } else {
            let summaries = crate::facts::run_pass("ipa_modref", module, &mut facts, |m| {
                crate::ipa_modref::run(m, level)
            });
            // 摘要只在 `ipa_modref` 之后、且没有 `Invalidates` pass 之前有效；
            // 下一轮 pass 一失效，epoch 就对不上。
            if crate::facts::facts_enabled() {
                facts.set_modref(summaries);
            }
            dump_after_pass("ipa_modref", module);
        }
    }
    if !opt_skipped("fold_constants") {
        crate::facts::run_pass("fold_constants", module, &mut facts, fold_constants);
        dump_after_pass("fold_constants", module);
    }
    // GCC -O1 起就折叠「非空聚合条件」：这是纯局部条件折叠，与上方
    // `fold_aggregate_value_conditions` 同层，不再等 -O2。
    if !opt_skipped("fold_nonnull_aggregate_conditions") {
        crate::facts::run_pass(
            "fold_nonnull_aggregate_conditions",
            module,
            &mut facts,
            fold_nonnull_aggregate_conditions,
        );
    }
    // 固定聚合路径在 -O1 就可能决定链接期死分支，与下方死分支折叠同一准入。
    if !opt_skipped("fold_aggregate_value_conditions") {
        crate::facts::run_pass(
            "fold_aggregate_value_conditions",
            module,
            &mut facts,
            fold_aggregate_value_conditions,
        );
    }
    // 死分支折叠与不可达截断从 **-O1** 起就要跑（以前放在 `level >= 2` 里）。
    // 为什么不能等 -O2：内核那一族「编译期尺寸检查」宏（`__cmpxchg_wrong_size` /
    // `__xadd_wrong_size` / `__bad_size_call_parameter` / `__get_user_bad` …）是**故意不定义**
    // 函数，完全指望死代码消除把引用弄消失；gcc 连 -O0 都会把常量 switch 折掉，
    // 而 dcc 在 -O1 不折就是链接期 `undefined reference to 'trap_d'`（集成用例
    // `const_switch_fold_handles_braced_arm_and_fallthrough_chain` 跑 -O1 时实测到）。
    // -O0 仍在上面提前 return，保留「调试时看得见控制流」的原契约。
    // `fold_constant_branches`/`eliminate_unreachable` 里「恒假分支整个抽掉」顺带完成了
    // dead asm elimination：纯 asm（非 volatile、无输出、无 memory clobber）在结果没人用
    // 时随臂一起消失，与 gcc 同；volatile 与有副作用的 asm 永远保留。
    // `fold_constant_branches` **不加门**（它至少做五类会改产物的事：常量
    // switch、区间真值、语句表达式尾值、`do{…}while(0)` 拍平、`else if` 塌缩）。
    // 它返回的 changed 用来驱动后面几处 `eliminate_unreachable`。
    if !opt_skipped("fold_constant_branches") {
        crate::facts::run_pass(
            "fold_constant_branches",
            module,
            &mut facts,
            fold_constant_branches,
        );
        dump_after_pass("fold_constant_branches", module);
    }
    // `eliminate_unreachable` 不做**入口语法门**（它的输入正是上游刚造出来的
    // 不可达代码：内联把 `return` 改写成 `goto end;` 后其后的语句仍然紧跟，源码本身
    // 也可能带不可达尾段）。这一处是整条管线**第一次** dce，必须无条件跑；后面几处
    // 才由「上游真的改了」驱动。
    if !opt_skipped("eliminate_unreachable") {
        crate::facts::run_pass("eliminate_unreachable", module, &mut facts, eliminate_unreachable);
        dump_after_pass("eliminate_unreachable", module);
    }
    // 第二跳：上面两条 pass 之后，某些 void 助手才第一次露出**空体**。
    // 实测现场 `arch/x86/kernel/alternative.c` 的 `__apply_fineibt`（!CONFIG_FINEIBT
    // 那一份定义）体内只剩
    //     if (IS_ENABLED(CONFIG_CFI) && builtin)
    //             pr_info("CFI: Using standard kCFI\n");
    // 条件折假 ⇒ 体空。不在这里补一次吸收，`alternative_instructions()` 的调用点就继续
    // 把实参算出来：`__cfi_sites`/`__cfi_sites_end` 只在 `CONFIG_FINEIBT` 的
    // `vmlinux.lds.S` 段里定义，本配置下最终链接报 undefined reference（gcc 把
    // 空体调用连同实参求值一起删掉）。第一次跑时体里还带着那条死分支，扫描不到空体。
    if !opt_skipped("fold_empty_void_calls") {
        crate::facts::run_pass(
            "fold_empty_void_calls#2",
            module,
            &mut facts,
            fold_empty_void_calls,
        );
        dump_after_pass("fold_empty_void_calls#2", module);
    }
    // 第二跳：上一轮死分支/不可达截除之后，**剩下的写入才可能只剩一个**。
    // 实测形状（`mm/shmem.c` 的错误路径）：
    //     pages = 1;                             /* else 分支 */
    //     while (suitable_orders) { pages = 1UL << order; … }   /* 死循环，本轮刚被删 */
    //     … else if (pages > 1) { if (pages == HPAGE_PMD_NR) 陷阱 }
    // 死循环删前，`pages` 有两个不同的写入值（1 与 `1<<order`）→ 第一跳不候选；
    // 删后就只剩 1 了 → 必须再跑一次才能把 `pages > 1` 判死（实测 `mm/shmem.o`
    // 530/531/532 三条就卡在这里）。两跳不引入新规则，只是把同一个判据
    // 在新事实上看一遍。
    if !opt_skipped("propagate_const_locals_in_conditions") {
        crate::facts::run_pass(
            "propagate_const_locals_in_conditions",
            module,
            &mut facts,
            propagate_const_locals_in_conditions,
        );
    }
    let mut folded2 = false;
    if !opt_skipped("fold_constant_branches") {
        folded2 = crate::facts::run_pass(
            "fold_constant_branches",
            module,
            &mut facts,
            fold_constant_branches,
        );
        dump_after_pass("fold_constant_branches#2", module);
    }
    // 第三跳：**块内向前**的常量代回。上面两个 pass 都靠「声明初值」或 SSA 层的
    // 常量传播，而含 `goto` 的函数在 SSA 层只走 analysis-only（不重建、不跑 SCCP）——
    // 内核的错误路径全是 `goto out;`，于是「常量存进局部→后拿它当条件读」整族一条都折不掉。
    // 这里按位置补一次：`x = C` 之后的读点代回，直到 x 被写或遇到有 goto 指向的标号。
    //
    // 两跳之间会互相喂料，所以做成不动点（实测 `mm/shmem.c` 两轮收敛）：
    // 第一轮将死块删掉后，`else { pages = 1; }` 被拍平进函数体顶层 ⇒ `pages` 这才有一条常量
    // 可代 ⇒ 第二轮才能将 `pages > 1` 判死（剩下那两条陷阱）。
    // `unreach_dirty` 是 `eliminate_unreachable` 的唯一驱动 —— 只有上游 pass
    // **真的改了语句结构**（fold / 向前代回 / 守卫排除值收窄）才需要再截一次。
    // 初始值来自上面那次 fold#2；管线入口的第一次 dce 已经在前面无条件跑过。
    let mut unreach_dirty = folded2;
    for _ in 0..3 {
        if opt_skipped("propagate_const_stores_forward") {
            break;
        }
        // 先把内联器留下的 `goto L; L:` 跳板拆掉：`forward_memory_values` 对
        // 「提到 goto/标号」的函数整函数跳过，而纯直线函数体只要被内联过一次
        // 就会带上这种装饰（见 [`drop_inliner_trampolines`]）。
        let tramp = if opt_skipped("drop_inliner_trampolines") {
            false
        } else {
            crate::facts::run_pass(
                "drop_inliner_trampolines",
                module,
                &mut facts,
                drop_inliner_trampolines,
            )
        };
        let snap = crate::facts::pre_pass("propagate_const_stores_forward", module, &facts);
        let again = crate::pass_probe::probe_fn("propagate_const_stores_forward", || {
            propagate_const_stores_forward(module)
        });
        crate::facts::post_pass("propagate_const_stores_forward", module, &mut facts, snap);
        // 守卫排除值：`for (…; E != K; step)` 的 step 里 `case K` 不可达。与上面同一轮
        // 不动点里做：它丢掉的臂可能让别的写入只剩一个值，反过来又喂给下一轮。
        //
        // 补 `opt_skipped` 守卫（以前只有 `probe_fn` 调用，
        // `scripts/opt/pass_audit.sh:39-43` 从 `opt_skipped("…")` 抽名字时抽不到它）。
        let narrowed = if opt_skipped("narrow_switch_by_excluded_guard") {
            false
        } else if gate_skips(
            "narrow_switch_by_excluded_guard",
            !crate::facts::any_func_has_switch(module.source()),
        ) {
            gate_check_noop("narrow_switch_by_excluded_guard", module, |m| {
                let _ = narrow_switch_by_excluded_guard(m);
            });
            false
        } else {
            let snap = crate::facts::pre_pass("narrow_switch_by_excluded_guard", module, &facts);
            let narrowed = crate::pass_probe::probe_fn("narrow_switch_by_excluded_guard", || {
                narrow_switch_by_excluded_guard(module)
            });
            crate::facts::post_pass("narrow_switch_by_excluded_guard", module, &mut facts, snap);
            narrowed
        };
        // 复制传播：`b = a` 之后读 b 等价于读 a，条件里的 `a == b` 变成
        // `a == a` 后由 ast_cmp_fold 判恒等（tree-ssa/pr20913）。放在不动点里
        // 是因为「唯一写」要等上一轮的死分支删掉才成立：pr20913 的 x 在 `else`
        // 里还有一次写，第一轮删掉 else 后才只剩 `x = c`。
        let copied = if opt_skipped("propagate_copy_locals") {
            false
        } else {
            let ch = crate::facts::run_pass(
                "propagate_copy_locals",
                module,
                &mut facts,
                propagate_copy_locals,
            );
            if ch {
                crate::ast_cmp_fold::run(module, strict_overflow);
            }
            dump_after_pass("propagate_copy_locals", module);
            ch
        };
        // 直线内存转发：`ex1->a = 1; … if (ex1->a != 1)` 的读点直接代回存储的值
        // （torture/pr2480、tree-ssa/ssa-fre-61、tree-ssa/20040721-1）。放在折分支
        // 之前：代回后条件才成为常量，本轮就折。
        let forwarded = if opt_skipped("forward_memory_values") {
            false
        } else {
            let ch = crate::facts::run_pass("forward_memory_values", module, &mut facts, |m| {
                forward_memory_values(m, strict_aliasing)
            });
            dump_after_pass("forward_memory_values", module);
            ch
        };
        let pointer_origins = if opt_skipped("fold_pointer_origin_comparisons") {
            false
        } else {
            let ch = crate::facts::run_pass(
                "fold_pointer_origin_comparisons",
                module,
                &mut facts,
                fold_pointer_origin_comparisons,
            );
            dump_after_pass("fold_pointer_origin_comparisons", module);
            ch
        };
        if !opt_skipped("fold_constant_branches") {
            // 本轮这六个 pass 一个都没改树 ⇒ 当前输入与上一轮 fold 跑完时逐字节相同。
            // `fold_constant_branches` 是纯函数（只看 `Module`，没有外部状态），相同输入
            // 只能给出相同输出，因此再跑一次必然 no-op。门判为可跳过时，
            // `gate_check_noop` 会在模块副本上真跑一遍并断言结构指纹不变
            // （debug 构建默认开，release 用 `DCC_GATE_CHECK=1` 跑真实 `.i` 验证）。
            let round_dirty = tramp || again || narrowed || copied || forwarded || pointer_origins;
            let manager_ok = crate::pass_probe::gate("fold_constant_branches");
            let folded = if gate_skips("fold_constant_branches", !round_dirty || !manager_ok) {
                gate_check_noop("fold_constant_branches", module, |m| {
                    let _ = fold_constant_branches(m);
                });
                false
            } else {
                crate::facts::run_pass(
                    "fold_constant_branches",
                    module,
                    &mut facts,
                    fold_constant_branches,
                )
            };
            unreach_dirty |= again || narrowed || copied || forwarded || pointer_origins || folded;
            // 本轮的折法（常量代回后的 `if (1) return …;`、空 switch 臂）**留下的常常是
            // 一条 `return`/`goto`**，它后面的语句本轮就该截掉。上面的
            // `eliminate_unreachable` 只跑过一次，位置在 cprop 之前，越不过这一批：
            // 现场是 `arch/x86/kernel/fpu/signal.c` 的 `convert_to_fxsr`（`if (likely(!ia32_fxstate))`
            // 代回后成为无条件 return，后面的 `convert_to_fxsr(&xstate, &env)` 还在发引用）
            // 与 `lib/vsprintf.c` 的 `rust_fmt_argument`（同一个形状）。
            if !opt_skipped("eliminate_unreachable") {
                if gate_skips(
                    "eliminate_unreachable",
                    !unreach_dirty || !crate::pass_probe::gate("eliminate_unreachable"),
                ) {
                    gate_check_noop("eliminate_unreachable", module, |m| {
                        eliminate_unreachable(m);
                    });
                } else {
                    crate::facts::run_pass(
                        "eliminate_unreachable",
                        module,
                        &mut facts,
                        eliminate_unreachable,
                    );
                    unreach_dirty = false;
                }
            }
        } else {
            break;
        }
        if !again && !narrowed && !copied && !forwarded && !pointer_origins && !tramp {
            break;
        }
    }
    dump_after_pass("propagate_const_stores_forward", module);
    // 【第二轮强制内联】`ilog2()` 那类宏要等 `fold_constants`/`fold_constant_branches`
    // 选完边才露出真正的被调者（`include/linux/log2.h:156` 的
    // `… ? __ilog2_u32(n) : __ilog2_u64(n)`），而第一轮 `function_inline` 跑在它们之前
    // ⇒ 选出来的那个 `__always_inline` 调用再没人展开。`__always_inline` 是**硬契约**
    // （gcc 在这种情况直接报错），所以这里补一轮：传 level 0 ⇒ 该轮只做
    // always_inline/flatten，不带启发式，不会把代码尺寸再吹一遍（实测
    // `drivers/gpu/drm/i915/gt/uc/intel_guc_ads.o` 的 `__ilog2_u32` 调用）。
    // 补完再跑一次分支折叠与不可达截除：内联出来的体里同样可能有常量条件。
    if !opt_skipped("function_inline") {
        let second_level = if inline_level >= 3 && !giant_amalgamation_tu() {
            3
        } else {
            0
        };
        // 第二轮在 -O0/-O1/-O2 只负责强制内联（__always_inline / flatten）。
        // TU 里没有任何强制内联定义时整轮必为 no-op，跳过它的全表快照与遍历。
        let has_forced_inline = second_level >= 3
            || module
                .source()
                .decls
                .iter()
                .any(|d| matches!(d, Decl::Func(f) if f.is_always_inline || f.is_flatten));
        if has_forced_inline {
            crate::facts::run_pass("function_inline#2", module, &mut facts, |m| {
                function_inline(m, second_level)
            });
            dump_after_pass("function_inline#2", module);
        }
    }
    // 第二轮内联（或它之前的代回）新造的常量形状**没有任何表达式折法看过**：
    //   * `udelay(10)` 的形参经 `__inlN$_usec` 实体化，于是
    //     `if (__inlN$_usec >= 20000)` 只能在 `propagate_const_locals_in_conditions`
    //     之后才能折成 `if (0)`；
    //   * `X && 常量桩(0)` 要在 `fold_constants` 的 `fold_expr` 里才能吸成
    //     `(X, 0)`（内核 `static_branch_unlikely(&zoned_enabled) && bdev_is_zoned(...)`，
    //     `CONFIG_BLK_DEV_ZONED=n` 时右操作数是 0）。
    // 而这两个 pass 都只跑在第二轮内联**之前** ⇒ 这里按同一顺序补一轮，否则死臂里的
    // `__bad_udelay()` / `dm_zone_endio()` 全留在产物里（前者是链接期未定义引用，
    // 后者把整条 `dm_dax_ops` 链的同类问题遮在后面）。
    // 汇合点上的「多值常量」条件折叠：`fc_thres_m` 在两条分支里各赋一个常量，
    // 汇合之后的 `field_multiplier()` 守卫对两个取值都为假 —— 折掉它，否则
    // `__bad_mask()` 成为链接期未定义引用（见 [`fold_multi_value_conditions`]）。
    // 必须排在 `fold_constants#3` 之前：折出来的 `Int` 由它后面的分支折叠删掉。
    if !opt_skipped("fold_multi_value_conditions") {
        crate::facts::run_pass(
            "fold_multi_value_conditions",
            module,
            &mut facts,
            fold_multi_value_conditions,
        );
        dump_after_pass("fold_multi_value_conditions", module);
    }
    if !opt_skipped("fold_constants") {
        crate::facts::run_pass("fold_constants#3", module, &mut facts, fold_constants);
    }
    if !opt_skipped("propagate_const_locals_in_conditions") {
        crate::facts::run_pass(
            "propagate_const_locals_in_conditions#3",
            module,
            &mut facts,
            propagate_const_locals_in_conditions,
        );
    }
    if !opt_skipped("fold_constant_branches") {
        let folded3 = crate::facts::run_pass(
            "fold_constant_branches#3",
            module,
            &mut facts,
            fold_constant_branches,
        );
        // `fold_constants#3` / `propagate_const_locals_in_conditions#3` 只改
        // 表达式、不产生不可达语句，所以这一处仍由 fold#3 的 changed 驱动。
        unreach_dirty |= folded3;
        if !opt_skipped("eliminate_unreachable") {
            if gate_skips("eliminate_unreachable", !unreach_dirty) {
                gate_check_noop("eliminate_unreachable", module, |m| {
                    eliminate_unreachable(m);
                });
            } else {
                crate::facts::run_pass(
                    "eliminate_unreachable#3",
                    module,
                    &mut facts,
                    eliminate_unreachable,
                );
            }
        }
    }
    // 便宜的局部 pass：DSE / DCE（以及 `fold_nonnull_aggregate_conditions`）。
    // 三者只看函数内信息，且只删「死写 / 零引用声明 / 恒真的聚合非空判断」，
    // 不引入投机、不重排、不跨过程 ⇒ 与档位无关地每档都跑（GCC 把 DSE 放在 -O1+，
    // 这里更保守的取舍是：删掉死写只可能让产物更小，不会改变可观察行为）。
    // 跨过程的 GVN 与 TU 级 DCE 仍在 -O2。
    //
    // 口径后果：`-O0` 的产物因此不再等于「AST 直译」的旧形状
    // （`tests/fixtures/g10_*.sha256` 因此重录）。允许 O0 变，但要求同档重复编译
    // 逐字节一致 —— 由 `scripts/checks/reproducible_output.sh` 的四档门禁钉住。
    if !opt_skipped("prune_dead_stores") {
        crate::facts::run_pass("prune_dead_stores", module, &mut facts, prune_dead_stores);
    }
    // 紧跟 `prune_dead_stores`：它削掉死写之后，被削空的声明才能被认出来。
    // 顺序不能反（反了就是「写还在、声明没了」 ⇒ 未定义名字）。
    if !opt_skipped("prune_dead_locals") {
        crate::facts::run_pass("prune_dead_locals", module, &mut facts, prune_dead_locals);
    }
    // `ast_gvn` 是函数级 GVN + 拷贝传播 + 临时合并（见 `ast_gvn.rs` 的 -O2+ 注释），
    // 且 `opt_ssa_gate.rs` 第 6 条记录过它的全函数写入集合陷阱，保持 -O2 起。
    if level >= 1 && !opt_skipped("ast_gvn") {
        crate::facts::run_pass("ast_gvn", module, &mut facts, |m| crate::ast_gvn::run(m, level));
        dump_after_pass("ast_gvn", module);
    }
    if !opt_skipped("loop_opt") {
        // 门只能用模块级 `any(func.has_loop)`。内核对这条几乎恒真，跳过率
        // 可能接近 0 —— 先上线测量，若 <5% 就保留门但不计收益。
        //
        // 所有优化档都要求无循环时不改变 AST，包括 -O3 的分块与向量化。
        let loop_gate = !crate::facts::any_func_has_loop(module.source())
            || !crate::pass_probe::gate("loop_opt");
        if gate_skips("loop_opt", loop_gate) {
            gate_check_noop("loop_opt", module, |m| {
                crate::loop_opt::run_with_target(m, level, has_vnni, vec_bits, x86_backend);
            });
        } else {
            crate::facts::run_pass("loop_opt", module, &mut facts, |m| {
                crate::loop_opt::run_with_target(m, level, has_vnni, vec_bits, x86_backend)
            });
            dump_after_pass("loop_opt", module);
        }
    }
    if level >= 2 {
        if !opt_skipped("fold_aggregate_values_after_loops") {
            crate::facts::run_pass(
                "fold_aggregate_values_after_loops",
                module,
                &mut facts,
                fold_aggregate_values_after_loops,
            );
            dump_after_pass("fold_aggregate_values_after_loops", module);
        }
        // 跨函数 DCE (call graph reachability)
        if !opt_skipped("cross_variable_dce") {
            crate::facts::run_pass("cross_variable_dce", module, &mut facts, cross_variable_dce);
            dump_after_pass("cross_variable_dce", module);
        }
        if !opt_skipped("cross_function_dce") {
            crate::facts::run_pass("cross_function_dce", module, &mut facts, cross_function_dce);
        }
        // 旧的 `qualifier_aware` 走查已删除：它只收集 const 全局后把检测
        // 结果丢在注释里，既无调用点也无诊断输出。若将来真要发诊断，另立项。
    }
    if level >= 1 && !code16 && !skip("ssa") {
        // SSA pass pipeline (strength reduction, IVOP, TCO, etc.)
        //
        // **`-m16` 不走 SSA 往返**（实测，24 个 setup 对象）：SSA 重建出来的
        // AST 会把「成员地址」值化成合成临时量（`_tsubaddr_N = &p->f`）再走
        // `*t` 解引用，而 16 位后端没有寄存器分配，临时量只能落帧槽 ⇒ 每次
        // 成员访问多 2 条帧访存 + 2 条 push/pop。同一批对象：走 SSA 31765 B，
        // 跳过 SSA 27334 B（-14%），`setup.ld` 的 `_end <= 0x8000` 卡的就是这个。
        // 丢掉的是 SSA 层的强度削减/IVOP，而 `-Os` 下 boot 代码以 8/16 位
        // 字段访问与字符串循环为主，实测收益远小于临时量开销。x86_64 不受影响。
        if !opt_skipped("run_ssa_passes") {
            let snap = crate::facts::pre_pass("run_ssa_passes", module, &facts);
            crate::pass_probe::probe("run_ssa_passes", module, |m| {
                run_ssa_passes(
                    m,
                    level,
                    strict_aliasing,
                    debug_info,
                    pic,
                    register_homes,
                    mir_owns_ra,
                    &mut facts,
                )
            });
            crate::facts::post_pass("run_ssa_passes", module, &mut facts, snap);
            // 诊断窗口：`DCC_DUMP_PASS=run_ssa_passes` 看 SSA 往返后重建出来的 AST。
            // SSA IR 与最终 AST 之间的「内联、基名塌缩、寄存器绑定」都可能改发射顺序，
            // 只看 IR 或只看汇编都定位不到是谁动的（见 execute/pr58943.c 的读被提到调用前）。
            dump_after_pass("run_ssa_passes", module);
        }
        // 稠密 switch → 静态表 + `goto *`（覆盖所有仍带 `Stmt::Switch` 的函数）。
        // SSA 重建成功/退避回原 AST/被其它门跳过（不安全形态、volatile 等）都可能
        // 留下 `Stmt::Switch`；统一在这里收口，避免任何路径退回 O(臂数) 比较链。
        // PIC 下表项是绝对地址重定位，必须保持比较链。
        if !code16 && !pic && !opt_skipped("lower_switch_tables") {
            crate::facts::run_pass("lower_switch_tables", module, &mut facts, |m| {
                let mut changed = false;
                for d in &mut m.source_mut().decls {
                    if let Decl::Func(f) = d {
                        if crate::ssa::structure::lower_switches_to_jumptable_in_func(f) {
                            changed = true;
                        }
                    }
                }
                changed
            });
            dump_after_pass("lower_switch_tables", module);
        }
    }
    crate::pass_probe::flush("");
    crate::pass_probe::flush_build_counts();
    gate_trace_flush(module);
}

/// 诊断用：`DCC_OPT_SKIP=prune_dead_stores,ast_gvn,loop_opt,...` 逐个关掉 AST 层 pass。
///
/// 为什么必须有它：优化器改动行为时的定位手段只有「关掉某个 pass 再看产物」，
/// 而没有开关就只能读代码猜。本轮就是这么错过一次的：`-O2` 下浮点一元负号被
/// 降级成 `addsd +0.0`（错值），先前的二分只能覆盖 SSA 层（`DCC_SSA_OFF`），
/// 而那个缺陷恰好在 AST 层。两个开关合起来才是整条管线（名字与本函数里的调用一一对应）。
fn opt_skipped(name: &str) -> bool {
    static SKIP: OnceLock<Vec<String>> = OnceLock::new();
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
    .iter()
    .any(|s| s == name)
}

// 门禁三件套
//
// 两条纪律：
//   1. 每个门的调用点必须保留**字面** `opt_skipped("name")` ——
//      `scripts/opt/pass_audit.sh:39-43` 靠正则从本文件抽 pass 名，改写成变量就抽不到。
//   2. 门只能用精确且可驱动的判据（模块级 `any(...)` 或上游 pass 的 changed）；
//      判为「可跳过」时用 [`gate_check_noop`] 在副本上证明跑一遍也不改树。

/// `DCC_GATE_OFF=<pass>[,<pass>…]`：逐门关闭（强制跑该 pass，用于隔离门的问题）。
fn gate_off(name: &str) -> bool {
    static OFF: OnceLock<Vec<String>> = OnceLock::new();
    OFF.get_or_init(|| {
        std::env::var("DCC_GATE_OFF")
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

/// `DCC_GATE_TRACE=1`：每个 TU 结束前打印一行被哪些门跳过。
fn gate_trace_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_GATE_TRACE")
            .map(|v| v != "0" && !v.is_empty())
            .unwrap_or(false)
    })
}

thread_local! {
    /// 本 TU 真正被跳过（门成立且未被 `DCC_GATE_OFF` 关掉）的 pass 名。
    static GATE_SKIPPED: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn gate_trace_reset() {
    if gate_trace_enabled() {
        GATE_SKIPPED.with(|v| v.borrow_mut().clear());
    }
}

fn gate_trace_flush(module: &Module) {
    if !gate_trace_enabled() {
        return;
    }
    let names = GATE_SKIPPED.with(|v| std::mem::take(&mut *v.borrow_mut()));
    if names.is_empty() {
        return;
    }
    let tu = module
        .source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) => Some(f.span.file().to_string()),
            Decl::Var(v) => Some(v.span.file().to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "<tu>".to_string());
    eprintln!("GATE|tu={tu}|skipped={}", names.join(","));
}

/// `gate` 为真 = 事实判定「本 pass 无事可做」。返回 true 表示**实际跳过**。
fn gate_skips(name: &'static str, gate: bool) -> bool {
    if !gate || gate_off(name) {
        return false;
    }
    if gate_trace_enabled() {
        GATE_SKIPPED.with(|v| v.borrow_mut().push(name));
    }
    true
}

/// 门断言开关：debug 构建默认开；release 用 `DCC_GATE_CHECK=1` 强制开
/// （验收时用真实 `.i` 跑一遍，证明「门 ≡ skip」）。
fn gate_check_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(debug_assertions)
            || std::env::var("DCC_GATE_CHECK")
                .map(|v| v != "0" && !v.is_empty())
                .unwrap_or(false)
    })
}

/// 门判为「可跳过」时，在 `Module` 的**副本**上仍跑一遍 pass，用 `pass_probe` 的
/// 结构指纹断言前后相同 —— 不碰真树，这是「门 ≡ skip」的唯一可执行证明。
fn gate_check_noop(name: &'static str, module: &Module, f: impl FnOnce(&mut Module)) {
    if !gate_check_enabled() {
        return;
    }
    let before = crate::pass_probe::module_fingerprint(module);
    let mut copy = module.clone();
    f(&mut copy);
    let after = crate::pass_probe::module_fingerprint(&copy);
    assert_eq!(before, after, "GATE-CHECK: 门 `{name}` 判为可跳过，但 pass 在副本上改动了模块");
}

/// 报障用：在**指定 pass 之后**把点名的函数 AST 打到 stderr。
/// `DCC_DUMP_PASS=function_inline,ast_gvn` 配 `DCC_DUMP_FN=sqlite3VdbeDelete`
/// （后者留空 = 一切函数）。只读不改：不参与任何判据、不进产物字节。
///
/// 为什么需要它：`-O2` 的「static body inline」展开后，某个空指针卫兵在产物里
/// 成了常量真（实测 `mov $1,%eax; test %eax,%eax`，于是 `aOp==0` 时照算
/// `&aOp[nOp-1]`，读野地址）。要定「是展开自己错还是后面某个 pass 折错」，
/// 靠逐 pass 关掉重编要十几轮（每轮一次全量重编）；直接看每个 pass 之后的树，
/// 一次编译就够。
pub(crate) fn dump_after_pass(name: &str, module: &mut Module) {
    // 与其余 `DCC_INLINE_*` 闸门同一纪律：`OnceLock` 只读一次 env。本函数在**每个函数×
    // 每个 pass** 上都会被叫一次，直接 `env::var` 就是上万次 getenv，会把配对计时的
    // 现场搅乱（而对计时无关的开关来说，那是白白改变待测量）。
    static SPEC: std::sync::OnceLock<(Vec<String>, String)> = std::sync::OnceLock::new();
    let (passes, want_fn) = SPEC.get_or_init(|| {
        let p = std::env::var("DCC_DUMP_PASS")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        (p, std::env::var("DCC_DUMP_FN").unwrap_or_default())
    });
    // 独立 dump 名：stats 名带 `#N` 后缀时仍按静态表里登记的 dump 名匹配
    // （`DCC_DUMP_PASS=function_inline` 能同时抓到 `function_inline#2`）。
    let dump = crate::pass_probe::dump_name(name);
    if passes.is_empty() || !passes.iter().any(|s| s == dump) {
        return;
    }
    let prog = module.source_mut();
    for decl in prog.decls.iter() {
        if let Decl::Func(f) = decl {
            if !want_fn.is_empty() && f.name.name != *want_fn {
                continue;
            }
            if f.body.is_some() {
                eprintln!("DUMP| pass={name} fn={}", f.name.name);
                eprintln!("{:#?}", f.body);
            }
        }
    }
}

/// `DCC_HOME_PARAMS=1` 的判据：哪些形参可以当家。
///
/// 为什么需要形参当家：解释器类函数（`luaV_execute(lua_State *L, CallInfo *ci)`）每步要读
/// 热值就是那两个形参。实测本函数帧存 10.4/载 21.3 次每步（gcc 各 2.2），其中
/// `L`/`ci` 的槽就占 6.8 次载入/步；而候选真源 `original_locals` 不含形参，它们连候选
/// 都不是。按本机标定（一次载入/步 ≈ 5 ms），这项值约 34 ms。
///
/// 排除项（都是“拿了就错值”，不是保守好看）：
///  * 变参函数：`va_start` 要把入站寄存器区存下来，家在号上时这套机制还没跟它对调；
///  * volatile 限定：读写次数本身就是语义；
///  * VLA 形参与不可绑定的类型（聚合/宽值）：它们本来就走内存/成对通道；
///  * 重名或被取址：`escaped` 那一侧的判据在分配器里已经逐名跑过，这里不抢它的活。
fn home_param_names(f: &crate::ast::FuncDecl, enabled: bool) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if !enabled || f.is_variadic {
        return out;
    }
    // 有内联汇编约束的函数一律不给形参发家。
    //
    // 判据不是「怕」，是一条实测的硬失败：形参占掉 `%rbx/%r12/%r14/%r15` 之后，
    // 内联汇编的具名号分配器没号可用，`asm_operand_callee_saved.c` 直接报
    // `E0311 impossible constraint: 'q' has no free legacy register` —— 编译不过。
    // 这个夹具的 10 个 `"=r"` 输出本来就要吃满 caller-saved，剩下的 legacy 号
    // 被形参家拿走就没有余量了。`constraints` 非空即「本函数体里有带操作数的 asm」，
    // 与 `Codegen::compute_callee_plan` 用的是同一份事实。
    if let Some(body) = &f.body {
        if !crate::ast_asm::collect_asm_facts(body)
            .constraints
            .is_empty()
        {
            return out;
        }
    }
    for p in f.params.iter() {
        let Some(nm) = p.name.as_ref() else { continue };
        if p.quals.is_volatile() || p.vla_dim.is_some() {
            continue;
        }
        if !crate::ssa::regalloc::bindable_ty(&p.ty) {
            continue;
        }
        out.insert(nm.name.to_string());
    }
    out
}

/// 把 AST -> SSA, 跑 ssa::passes::run, 再 SSA -> AST 重建。
/// 含循环的函数进 SSA；goto/label/computed-goto 由 `has_unstructured_flow` 走
/// analysis-only（可约族可被 `DCC_SSA_UNSTRUCT` 提升回严格重建）；稠密且可忠实
/// 表达的 switch 保留 `SwitchTable` 进 SSA，重建后再由 `lower_switch_tables`
/// 统一改写成跳表分派。
/// 单函数 SSA 往返的产物：是否改写了 AST、是否需要让模块事实失效。
struct SsaFuncOutcome {
    modified: bool,
    dirty: bool,
}

/// 对单个顶层函数执行 SSA 往返（构建 → inner passes → rebuild/regalloc）。
fn run_ssa_pass_on_func(
    f: &mut crate::ast::FuncDecl,
    level: u8,
    strict_aliasing: bool,
    debug_info: bool,
    pic: bool,
    register_homes: bool,
    home_params_on: bool,
    facts_on: bool,
    memdbg: bool,
    shape_probe: bool,
    ssa_only: Option<&String>,
    ssa_only_list: Option<&std::collections::HashSet<String>>,
    return_ranges: &crate::common::fast_hash::FastMap<String, crate::ssa::passes::SsaReturnRange>,
    no_write_calls: &crate::common::fast_hash::FastSet<String>,
    volatile_globals: &std::collections::HashSet<String>,
    taken_regs: &std::collections::HashSet<u8>,
    rt_cone: &std::collections::HashSet<String>,
    facts_snapshot: Option<&std::sync::Arc<crate::facts::ModuleFacts>>,
    fenv_access: bool,
    memdbg_idx: &std::sync::atomic::AtomicUsize,
) -> SsaFuncOutcome {
    let _facts_scope = facts_snapshot.map(|a| crate::facts::install(a.clone()));
    let mut modified = false;
    let mut dirty = false;
    // Prototypes have no body and need no SSA round-trip.  Skipping
    // them early removes thousands of no-op gate/build spans per TU.
    if f.body.is_none() {
        return SsaFuncOutcome { modified, dirty };
    }
    let fkey = f.name.name.to_string();
    // 含循环的函数**从本轮起进入** SSA 管线。旧实现在此 `continue`, 理由是
    // 「rebuild_cycle 对循环 CFG 的重建尚不完全正确」; 逐层查下去, 真正缺的是
    // 四个上游不变式, 本轮已逐项修完并有测试兜底:
    //   * `insert_loop_phis` 只从 header 收集使用且不改写体内引用 ⇒ 循环携带值
    //     在 IR 里根本没经过 phi (SCCP 因此能把 `s=0` 直传进循环体);
    //   * `bb.preds`/`succs` 缓存改过 terminator 后不刷新 ⇒ `find_loop_body_multi`
    //     沿旧边循环体算错;
    //   * 构建器把 `for.cond` 的入口 Branch 改写成 `Jump` ⇒ 零次迭代的 `for`
    //     多跑一圈 (`nest(0)` 由 0 变 1);
    //   * 调度/值编号/投机上提只看 SSA 依赖, 而重建按**基名塌缩**成可变量 ⇒
    //     同基名的读写序就是语义。
    // 证据: `tests/fixtures/opt/ssa_loop_shapes.c` 与 326 个夹具的 -O0≡-O2≡-O3
    // 扫描在解锁下与不解锁持平, 零额外失效。
    // 非结构化控制流（goto / label / computed goto）的判据：决定 SSA 通道
    // **怎么落地**，不再决定准入（见 `ssa::structure::has_unstructured_flow`）。
    // 它在准入判据之前算：`func_has_unsafe_ssa_pattern` 里「static const 局部」
    // 那一条只对**会重建**的通道成立（重建会丢掉 `is_static`），analysis-only
    // 不重建、不产代码，所以那里要放行（见该函数内的注释）。
    let mut unstructured = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_unstructured");
        f.body
            .as_ref()
            .is_some_and(crate::ssa::structure::has_unstructured_flow)
    };
    // Skip functions with unsafe SSA patterns
    let unsafe_pattern = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_unsafe_pattern");
        func_has_unsafe_ssa_pattern(f, unstructured)
    };
    if unsafe_pattern {
        opt_skip_trace(f, "unsafe-ssa-pattern");
        return SsaFuncOutcome { modified, dirty };
    }
    // returns_twice 影响域 (含 setjmp 的函数及其调用链): 二次返回会让 SSA 在
    // 调用点两侧做的移动/寄存器提升 / 实参槽位重叠破坏栈态 —— 整函数退出 SSA
    // 往返, 退回与 -O1 同口径的 AST 路径 (经验证 -O0/-O1 完全正确)。
    if rt_cone.contains(f.name.name.as_str()) {
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            eprintln!("dcc: SSA bail: returns_twice cone ({})", f.name.name);
        }
        opt_skip_trace(f, "returns-twice-cone");
        return SsaFuncOutcome { modified, dirty };
    }
    if let Some(only) = ssa_only {
        if &f.name.name != only {
            return SsaFuncOutcome { modified, dirty };
        }
    }
    if let Some(set) = ssa_only_list {
        if !set.contains(f.name.name.as_str()) {
            return SsaFuncOutcome { modified, dirty };
        }
    }
    // 诊断窗口 `DCC_SSA_SHAPE=1`：逐函数打 AST 规模读数（语句上界 / 最大
    // switch 臂数 / 臂数总和）。阈值是拿这份读数在真实语料上定的
    // （`sqlite3.c`、`lua`、gcc-torture），改阈值前先重跑它，别凭感觉调。
    if shape_probe {
        if let Some(body) = &f.body {
            let sh = crate::ssa::structure::ssa_shape(body);
            eprintln!(
                "dcc: ssa-shape {} stmts={} max_arms={} arms_total={}",
                f.name.name, sh.statements, sh.max_switch_arms, sh.switch_arms_total
            );
        }
    }
    // SSA 往返的规模准入（`ssa::structure::{MAX_SSA_STATEMENTS,
    // MAX_IFCHAIN_ARMS, ssa_admission_reject}`）。放在 `lower_switches_in_func`
    // **之前**：降级本身就把 switch 展开成一层深 if-chain，先降级再拒收等于
    // 白付代价（十万臂的输入在降级那一步就会把 AST 撑成十万层）。
    // 判据只看 AST 形态 ⇒ 与档位无关，-O2/-O3 的「进不进」答案必须一致。
    let shape_reject = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_shape_budget");
        crate::ssa::structure::ssa_admission_reject(f)
    };
    if let Some(why) = shape_reject {
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            let shape = f
                .body
                .as_ref()
                .map(crate::ssa::structure::ssa_shape)
                .unwrap_or(crate::ssa::structure::SsaShape {
                    statements: 0,
                    max_switch_arms: 0,
                    switch_arms_total: 0,
                });
            eprintln!(
                "dcc: SSA bail: {why} ({}, stmts={}, max_arms={}, arms_total={})",
                f.name.name, shape.statements, shape.max_switch_arms, shape.switch_arms_total
            );
        }
        opt_skip_trace(f, "ssa-shape-budget");
        return SsaFuncOutcome { modified, dirty };
    }
    // Skip functions that access volatile objects. 除了 volatile 全局,
    // **volatile 局部/参数**同样要跳过: SSA pass 会在它们上面做常量传播与
    // 值复用, 把第二次读换成前一次的求值结果 (volatile 要求每次读都真的访存),
    // 且 int128 一类的宽值在 SSA 往返后会被拼错 (`s128 = u128` 这条
    // 128 位搬运实测在 -O2 变成 high+high, 结果整个量级错掉)。
    let refs_volatile = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_volatile");
        func_refs_volatile(f, volatile_globals)
    };
    if refs_volatile {
        opt_skip_trace(f, "volatile-access");
        return SsaFuncOutcome { modified, dirty };
    }
    // 稠密 switch 换跳表分派，**只对非结构化函数做**。
    // 理由在 `ssa::structure` 的头注释里：结构化函数的 switch 要走
    // `lower_switches_in_func` 降级成 if 链交给 SSA 重建，那个通道重建不了
    // 合成的 label/goto/静态局部表；非结构化函数不重建，AST 改成什么样就
    // 发什么样，用的就是 Lua 解释器每天在走的 `&&label` + `goto *` 通路。
    // 开关 `DCC_SWITCHTABLE` **默认开**（与 `ssa::structure::jumptable_enabled()` 同一
    // 事实：默认值已由 15 轮配对实测定为开，
    // median(r)=0.7245、95%CI [0.713,0.755]、15/15 轮同向）；`DCC_SWITCHTABLE=0` 仍是
    // 那条归因用的反向闸：实测单是布局就能让 SQLite 动 10%，链/表两臂必须
    // 能在同一二进制里交替配对。
    // PIC 下不能上表：表项是 `.quad 标号` 的**绝对** 64 位地址（
    // `R_X86_64_64`）。EFI stub 用 `-fPIC` 编，它禁止任何绝对重定位
    // （`libstub/Makefile` 的 STUBCPY 发现 vsprintf.o 的 `.data` 表就
    // 直接报 “absolute symbol references not allowed in the EFI stub”）；
    // PIC 的语义也不允许把地址固定在表里。退回比较链分派。
    // 非 PIC（内核主体 `-fno-PIE`）不变，跳表照旧。
    let jumptable_changed = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_jumptable");
        unstructured && !pic && crate::ssa::lower_switches_to_jumptable_in_func(f)
    };
    if jumptable_changed && std::env::var("DCC_SWITCHTABLE_DUMP").is_ok() {
        eprintln!("dcc: switch 跳表已降级：{}", f.name.name);
    }
    // 先将 switch 降级为 if-chain, 使含 switch 的函数也能 SSA 化
    let lowered = {
        let _s = crate::pass_probe::span("run_ssa_passes#gate_switch_lower");
        crate::ssa::lower_switches_in_func(f)
    };
    // 降级改写了本函数 ⇒ 只把这一个函数标脏（`escaped_names` 等按需重算）。
    if (jumptable_changed || lowered) && facts_on {
        dirty = true;
    }
    // regalloc 决策（重建前）的地址逃逸读 `FuncFacts.escaped_names`。
    // `DCC_FACTS_OFF=1` 时给 `None`，由 regalloc 现场计算（旧路径）。
    let escaped_names = if facts_on {
        let _s = crate::pass_probe::span("run_ssa_passes#fact_escaped");
        if dirty {
            f.body.as_ref().map(crate::ast_gvn::ssa_addr_escaped_names)
        } else {
            facts_snapshot
                .and_then(|a| a.funcs.get(&fkey).map(|ff| ff.escaped_names.clone()))
                .or_else(|| f.body.as_ref().map(crate::ast_gvn::ssa_addr_escaped_names))
        }
    } else {
        None
    };
    let memdbg_t0 = memdbg.then(std::time::Instant::now);
    let mut memdbg_ir = (0usize, 0usize);
    let mut memdbg_marks: Vec<(&'static str, u64)> = Vec::new();
    // 逐段进入/离开的现场。`memdbg` 只在函数**结束**时打一行；某个阶段自己把
    // 进程撑死（栈溢出 / OOM）时那一行永远打不出来，现场就只剩 `stack overflow`
    // 或 E1137 一句。这三条 enter 让「死在 build 还是死在 passes」当场可读。
    if memdbg {
        eprintln!(
            "dcc: memdbg #{} {} enter",
            f.name.name,
            memdbg_idx.load(std::sync::atomic::Ordering::Relaxed) + 1
        );
    }
    let built = {
        // 子阶段计时：`DCC_PASS_STATS=1` 时打印 `run_ssa_passes#build`。
        let _s = crate::pass_probe::span("run_ssa_passes#build");
        if unstructured {
            // 非结构化通道：不因「急切求值」退避（那条危害只存在于重建后的产物上）。
            crate::ssa::build_from_func_analysis(f)
        } else {
            crate::ssa::build_from_func(f)
        }
    };
    if memdbg {
        eprintln!(
            "dcc: memdbg #{} {} built rss={}KB dt={}ms",
            f.name.name,
            memdbg_idx.load(std::sync::atomic::Ordering::Relaxed) + 1,
            memdbg_rss_kb(),
            memdbg_t0.map(|t| t.elapsed().as_millis()).unwrap_or(0)
        );
    }
    if let Some(mut ssa) = built {
        // 非结构化函数里「CFG 可约」的那一族也走完整 SSA 往返（开关
        // `DCC_SSA_UNSTRUCT`，默认开）。
        //
        // 判据与重建器同源，两条都会让重建沉默地出错，所以只认它们的反面：
        //   * `has_multi_exit_cycle` —— 循环体与续体共享，结构化 AST 表达不了
        //     （结构化通道本来就因此整函数退出）。`Dispatch`（`goto *expr`）
        //     不再是退出理由：非结构化通道用 `force_flat` 线性直译，终结符
        //     把目标表达式原样发回 `goto *expr`；结构化重建仍拒绝它。
        //
        // 为什么必须换一份 IR：上面那次是按 `analysis_only` 建的，它放松了
        // 「短路右操作数带副作用」与「三元两侧都执行」两条拒收判据（见
        // `Builder::analysis_only`）—— 那份 IR 若直接重建，被保护的求值会
        // 提前发生。所以这里用严格通道重建一次；它拒收（`None`）就退回分析
        // 通道的结果，行为与旧路径逐字相同。
        // L3 dispatch-aware：含 `Dispatch` 的函数走严格通道 + 结构化重建。
        // `has_multi_exit_cycle` 是结构化重建的约束，但派发环的多出口由
        // `Dispatch` 的多路分支承载（重建器新增派发臂），不再是退出理由。
        let has_dispatch_ir = ssa
            .blocks
            .values()
            .any(|b| matches!(b.term, crate::ssa::ir::Terminator::Dispatch { .. }));
        let dispatch_struct =
            crate::ssa::structure::dispatch_struct_rebuild_enabled() && has_dispatch_ir;
        // 严格派发的 IR 规模质量门：重建后的临时槽/条件 CFG 在超大派发函数上
        // 仍会把静态码和动态 Ir 撑高（`sqlite3VdbeExec` analysis IR 实测 2417 块，
        // 严格重建静态 13 984 vs 基线 11 571、`main` Ir 38.82 B vs 37.04 B）。
        // 越过预算就保持 analysis-only；等全局寄存器分配/条件重建把严格路径
        // 做到不慢于基线后再抬阈值。默认关时这条不参与产物。
        let dispatch_budget = dispatch_strict_ir_block_budget();
        let dispatch_budget_ok = !dispatch_struct || ssa.blocks.len() <= dispatch_budget;
        if dispatch_struct
            && !dispatch_budget_ok
            && std::env::var_os("DCC_SSA_STRUCT_PROBE").is_some()
        {
            eprintln!(
                "dcc: ssa-struct fn={} family=dispatch-skip-budget blocks={} limit={}",
                f.name.name,
                ssa.blocks.len(),
                dispatch_budget
            );
        }
        if unstructured
            && crate::ssa::structure::unstructured_rebuild_enabled()
            && crate::ssa::structure::unstructured_rebuild_only_allows(&f.name.name)
            && dispatch_budget_ok
            && (dispatch_struct || !crate::ssa::has_multi_exit_cycle(&ssa))
        {
            if let Some(mut strict) = crate::ssa::build_from_func(f) {
                // 预筛读的是 analysis IR；严格通道可能因拒收而改变形状，
                // 所以两条门禁在真正要重建的 IR 上再确认一次。
                if dispatch_struct || !crate::ssa::has_multi_exit_cycle(&strict) {
                    if dispatch_struct {
                        // 派发感知重建：不设 force_flat，交给重建器的
                        // `rebuild_dispatch_linear` 按 Dispatch 目标逐边安排
                        // phi 拷贝并做落入布局。
                        strict.force_flat = false;
                        if std::env::var_os("DCC_SSA_STRUCT_PROBE").is_some() {
                            eprintln!(
                                "dcc: ssa-struct fn={} family=dispatch-struct blocks={}",
                                f.name.name,
                                strict.blocks.len()
                            );
                        }
                    } else {
                        // 这类函数的块与边是 `goto` 拼出来的：结构化重建要把标签块
                        // 压回 while/if 树，而「标签块同时是汇合点、前驱里有一条
                        // `return` 边」的形状会丢块体（实测 `sqlite3Malloc` 的
                        // `sqlite3_mutex_leave` 消失 ⇒ 死锁）。改走已验证的线性
                        // CFG 直译：块序、标签与内边拷贝逐块机械展开。
                        strict.force_flat = true;
                        if std::env::var_os("DCC_SSA_STRUCT_PROBE").is_some() {
                            eprintln!(
                                "dcc: ssa-struct fn={} family=rebuildable-promoted-flat blocks={}",
                                f.name.name,
                                strict.blocks.len()
                            );
                        }
                    }
                    ssa = strict;
                    unstructured = false;
                }
            }
        }
        // CFG 规模闸门（精确读数，AST 那条预算只是上界估计）。超过它：
        // 结构化重建本来就已改走线性 CFG 直译，而 passes 的代价随块数
        // 超线性（实测 4005 块 = 82 s、16k 块 = E1137 OOM）⇒ 整函数退回
        // AST（correct-by-bail）。必须放在 passes **之前**：那一阶段正是
        // 会 OOM/挂死的阶段，跑完再拒收等于没拒。
        //
        // 注意 `analysis_only`（非结构化）通道不走这里：它只算活性/家，
        // 不跑 passes、不重建，代价与块数是线性的（16k 块实测可接受）。
        if !unstructured
            && !dispatch_struct
            && ssa.blocks.len() > crate::ssa::structure::MAX_SSA_BLOCKS
        {
            if std::env::var("DCC_SSA_BAIL").is_ok() {
                eprintln!(
                    "dcc: SSA bail: CFG 块数超预算 ({}, blocks={} > {})",
                    f.name.name,
                    ssa.blocks.len(),
                    crate::ssa::structure::MAX_SSA_BLOCKS
                );
            }
            opt_skip_trace(f, "ssa-block-budget");
            return SsaFuncOutcome { modified, dirty };
        }
        // 诊断窗口：`DCC_SSA_IR_PRE=1` 打印**进 pass 之前**的 IR（`DCC_SSA_IR_DUMP`
        // 打的是过完 pass 的）。区别这两份才能分清「构建器造错了」与「某个 pass
        // 改错了」——`DCC_SSA_UNSTRUCT` 这条通道上的重建错误以前只能二选一地猜。
        if std::env::var_os("DCC_SSA_IR_PRE").is_some() {
            let want = std::env::var("DCC_SSA_IR_PRE_FN").ok();
            if want.as_deref().map(|w| f.name.name == w).unwrap_or(true) {
                eprintln!(
                    "==== [SSA IR PRE] {} ====\n{}",
                    f.name.name,
                    crate::ssa::dump_function(&ssa)
                );
            }
        }
        if memdbg {
            memdbg_ir = (
                ssa.blocks.len(),
                ssa.blocks
                    .values()
                    .map(|b| b.insts.len() + b.phis.len())
                    .sum(),
            );
            memdbg_marks.push(("built", memdbg_rss_kb()));
        }
        // TU 级 FENV_ACCESS 事实随 IR 下去: GVN 等值编号 pass 靠它判定
        // 「浮点运算不得复用」(舍入模式可在运行期被 fesetround 改掉)。
        ssa.fenv_access = fenv_access;
        // analysis-only 通道：含 goto/label/computed goto 的函数**不重建**。
        //
        // 它要的只是两件事实：哪些局部其实一直活在一个号上（活性/干涉），
        // 以及它们的家该是哪个号。这两件事在 IR 上算得准，而「把不可约 CFG
        // 重新结构化成一棵 while/if 树」是重建器做不到的（`rebuild_cycle` 按
        // 循环头展开路径，要求 CFG 可约）。旧口径是整函数连准入都拒掉，于是
        // 解释器主循环里的 `base/pc/cl/k` 连候选都不是。
        //
        // 分配结果直接写回**原封不动的 AST** 声明（`VarDecl::home`），所以这条
        // 路径上没有 phi 物化、没有表达式内联、没有块序重排 —— 产物只在
        // 「某个局部从栈槽变成了 callee-saved 号」这一件事上变化。
        if unstructured {
            // 普查窗口 `DCC_SSA_STRUCT_PROBE=1`：把**仍留在 analysis-only** 的
            // 非结构化函数分成三族。`rebuildable` 一族说明它本可走
            // `DCC_SSA_UNSTRUCT` 通道却被挡下（开关关闭，或严格构建拒收）：
            //   * `Dispatch`（`goto *expr`）—— 重建只能表达常量标号，无法枚举边；
            //   * `has_multi_exit_cycle` —— 循环体与续体共享，结构化重建表达不了；
            //   * 其余 —— CFG 可约，走 `force_flat` 的线性直译即可重建。
            // 只写 stderr，不进任何判据，也不影响产物。
            if std::env::var_os("DCC_SSA_STRUCT_PROBE").is_some() {
                let has_dispatch = ssa
                    .blocks
                    .values()
                    .any(|b| matches!(b.term, crate::ssa::ir::Terminator::Dispatch { .. }));
                let multi_exit = !has_dispatch && crate::ssa::has_multi_exit_cycle(&ssa);
                let insts: usize = ssa
                    .blocks
                    .values()
                    .map(|b| b.insts.len() + b.phis.len())
                    .sum();
                let family = if has_dispatch {
                    "dispatch"
                } else if multi_exit {
                    "multi-exit-cycle"
                } else {
                    "rebuildable"
                };
                eprintln!(
                    "dcc: ssa-struct fn={} family={} blocks={} insts={}",
                    f.name.name,
                    family,
                    ssa.blocks.len(),
                    insts
                );
            }
            // 只有「后端认寄存器家」的目标才跑分配。非 x86_64 后端的变量模型
            // 只有栈（`codegen::shared::homes::home_support`），给出 `Reg` 家会被
            // 发射前的 `check_program_homes` 判成 E1130 硬错误 —— 实测
            // `dcc --target aarch64-linux-gnu -O2` 对任何一个拿到家的函数都编不过。
            if register_homes && !opt_skipped("ssa_regalloc") {
                // 诊断：analysis-only 通道的决策 + 交付（不重建、只改家）。
                let _s = crate::pass_probe::span("run_ssa_passes#regalloc_analysis_only");
                let ctx = crate::ssa::regalloc::Ctx {
                    debug_info,
                    taken_regs: taken_regs.clone(),
                    unstructured: true,
                    home_params: home_param_names(f, home_params_on),
                    escaped_names: escaped_names.clone(),
                    opt_level: level,
                    regalloc_mode: crate::ssa::regalloc::regalloc_mode_on(),
                };
                let plan = {
                    let _s = crate::pass_probe::span("run_ssa_passes#plan_only");
                    f.body
                        .as_ref()
                        .map(|orig| crate::ssa::regalloc::plan_and_split(&mut ssa, orig, &ctx))
                };
                if let (Some(mut plan), Some(body)) = (plan, f.body.as_mut()) {
                    let ps = f.params.as_mut_slice();
                    let _s = crate::pass_probe::span("run_ssa_passes#deliver_only");
                    crate::ssa::regalloc::deliver(&ssa, &mut plan, body, ps);
                    modified = true;
                    // 本函数的 AST 被改写 ⇒ 只把本函数标脏。
                    if facts_on {
                        dirty = true;
                    }
                }
            }
            if let Some(t0) = memdbg_t0 {
                let _ = memdbg_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                eprintln!(
                    "dcc: memdbg #{} {} ir={}b/{}i analysis-only dt={}ms",
                    memdbg_idx.load(std::sync::atomic::Ordering::Relaxed),
                    f.name.name,
                    ssa.blocks.len(),
                    ssa.blocks
                        .values()
                        .map(|b| b.insts.len() + b.phis.len())
                        .sum::<usize>(),
                    t0.elapsed().as_millis()
                );
            }
            return SsaFuncOutcome { modified, dirty };
        }
        {
            let _s = crate::pass_probe::span("run_ssa_passes#inner_passes");
            crate::ssa::passes::run_with_opts_and_return_ranges(
                &mut ssa,
                level,
                strict_aliasing,
                return_ranges,
                no_write_calls,
            );
            // P21: 跨块可用内存读 CSE——在支配路径上消除重复的 load。
            // 3.89% 的动态指令是 movslq 符号扩展；大部分源自重复读取同一局部。
            // 实测可移除 ~15,372 条冗余加载，直接削减 movslq 开销。
            if !opt_skipped("cross_block_load_cse") {
                crate::pass_probe::probe_fn("cross_block_load_cse", || {
                    crate::ssa::passes::cross_block_load_cse(&mut ssa)
                });
            }
        }
        if memdbg {
            eprintln!(
                "dcc: memdbg #{} {} passes rss={}KB dt={}ms",
                f.name.name,
                memdbg_idx.load(std::sync::atomic::Ordering::Relaxed) + 1,
                memdbg_rss_kb(),
                memdbg_t0.map(|t| t.elapsed().as_millis()).unwrap_or(0)
            );
        }
        if memdbg {
            memdbg_marks.push(("post-passes", memdbg_rss_kb()));
        }
        // 诊断窗口：`DCC_SSA_IR_DUMP=1` 打印过完 SSA 管线的 IR 与重建后的 AST。
        // 为什么必须有：这两样之间发生的事（内联、类型还原、基名塌缩）在产物上
        // 常常只剩一个错值或一个丢掉的限定符，没窗口就只能猜。只在报障时打开，
        // 不进任何判据。
        if std::env::var("DCC_SSA_IR_DUMP").is_ok() {
            let want = std::env::var("DCC_SSA_IR_DUMP_FN").ok();
            if want.as_deref().map(|w| f.name.name == w).unwrap_or(true) {
                eprintln!(
                    "==== [SSA IR] {} ====\n{}",
                    f.name.name,
                    crate::ssa::dump_function(&ssa)
                );
            }
        }
        // 注：这里曾有一个 `stabilize_addr_def_use` 事后把被落到后面的地址生产者
        // 往前搬的补丁。它的根因（`ssa::passes::collect_uses` 对 `IndexAddr`/`MemberAddr`/`Invoke`
        // 盲视，导致调度/投机在块内造出 use-before-def）已在那一份依赖判据里穷举修掉，
        // 所以上面那个搬动不再需要（实测：去掉它之后 lvalue_addr_rows 夹具仍逐档与 gcc 一致）。
        // 循环的续体与外层构造共享时，结构化重建表达不了（判据与实测两端失败见
        // `has_multi_exit_cycle`）⇒ 整函数退出 SSA 往返，f 保持 AST 原形。
        let multi_exit = {
            let _s = crate::pass_probe::span("run_ssa_passes#multi_exit_check");
            // L3 dispatch-aware：派发环的多出口由重建器的 Dispatch 多路分支承载。
            !dispatch_struct && crate::ssa::has_multi_exit_cycle(&ssa)
        };
        if multi_exit {
            if std::env::var("DCC_SSA_BAIL").is_ok() {
                eprintln!("dcc: SSA bail: 共享续体的循环 ({})", f.name.name);
            }
            return SsaFuncOutcome { modified, dirty };
        }
        // **决策在重建之前**。`plan_and_split` 只看 IR 与重建前的体，
        // 并把版本分裂表写进 `ssa.local_splits` —— 重建必须看得见它，才能给不同
        // 版本生成各自的局部。只有 x86_64 后端读这张表，其他后端产物不受影响。
        let regalloc_plan = if !register_homes || opt_skipped("ssa_regalloc") {
            None
        } else {
            let ctx = crate::ssa::regalloc::Ctx {
                debug_info,
                taken_regs: taken_regs.clone(),
                unstructured: false,
                home_params: home_param_names(f, home_params_on),
                escaped_names: escaped_names.clone(),
                opt_level: level,
                regalloc_mode: crate::ssa::regalloc::regalloc_mode_on(),
            };
            let _s = crate::pass_probe::span("run_ssa_passes#regalloc_plan");
            f.body
                .as_ref()
                .map(|orig| crate::ssa::regalloc::plan_and_split(&mut ssa, orig, &ctx))
        };
        if memdbg {
            memdbg_marks.push(("post-regalloc-plan", memdbg_rss_kb()));
        }
        // 原形是作废路径的退路：重建失败时把它原样放回，所以这里**借**而不是克隆
        // （克隆会把整棵 AST 再抄一份，正是要避免的那种开销）。
        let cond_trace = ssa.cond_retry && std::env::var_os("DCC_COND_TRACE").is_some();
        let max_grow_pct = std::env::var("DCC_COND_MAX_GROW_PCT")
            .ok()
            .and_then(|v| v.parse::<usize>().ok());
        let need_node_count = cond_trace || max_grow_pct.is_some();
        let orig_nodes = if need_node_count {
            f.body
                .as_ref()
                .map(|b| b.items.iter().map(item_node_count).sum::<usize>())
                .unwrap_or(0)
        } else {
            0
        };
        let orig_body = f.body.take();
        let rebuilt = {
            let _s = crate::pass_probe::span("run_ssa_passes#rebuild");
            crate::ssa::rebuild_block(&ssa)
        };
        let (dump_on, dump_fn) = rebuild_dump_cfg();
        if *dump_on && dump_fn.as_deref().map(|w| f.name.name == w).unwrap_or(true) {
            eprintln!("==== [SSA REBUILD] {} ====\n{:#?}", f.name.name, rebuilt);
        }
        if std::env::var("DCC_DUPARG_DUMP").is_ok() {
            dbg_dup_call_args(&f.name.name, &rebuilt);
        }
        if memdbg {
            memdbg_marks.push(("rebuilt", memdbg_rss_kb()));
        }
        let rebuilt_nodes = if need_node_count {
            rebuilt.items.iter().map(item_node_count).sum::<usize>()
        } else {
            0
        };
        if cond_trace {
            eprintln!(
                "dcc: cond-retry fn={} orig_nodes={} rebuilt_nodes={}",
                f.name.name, orig_nodes, rebuilt_nodes
            );
        }
        let cond_reject = ssa.cond_retry
            && orig_nodes > 0
            && max_grow_pct
                .is_some_and(|pct| rebuilt_nodes > orig_nodes.saturating_mul(100 + pct) / 100 + 32);
        if crate::ssa::rebuild_over_budget() || cond_reject {
            // 路径展开超预算 ⇒ 本次重建作废，函数保持 SSA 往返之前的 AST 原形
            // （correct-by-bail，与 `has_multi_exit_cycle` 的退路同一处置）。
            if std::env::var("DCC_SSA_BAIL").is_ok() {
                eprintln!(
                    "dcc: SSA bail: 重建展开超预算 ({}, steps={}, 单头 peak={})",
                    f.name.name,
                    crate::ssa::rebuild_steps(),
                    crate::ssa::rebuild_expansion_peak()
                );
            }
            f.body = orig_body;
        } else if crate::ssa::rebuild_broke_lazy_guard() {
            // `&&` / `||` 的右操作数没能整体内联 ⇒ 那个值会作为一条独立语句发在
            // 带守卫的分支之前, 被守卫保护的那次求值因此提前发生 (读未初始化的值、
            // 或直接打空)。SSA 通道不为短路求值造块, 重建之后没有任何地方还能把它
            // 搬回去 ⇒ 整函数退出 SSA 往返 (correct-by-bail，判据真源见
            // `crate::ssa::inline_temps::lazy_operand_landed`)。
            if std::env::var("DCC_SSA_BAIL").is_ok() {
                eprintln!("dcc: SSA bail: 短路右操作数被落到守卫之外 ({})", f.name.name);
            }
            f.body = orig_body;
        } else {
            f.body = Some(rebuilt);
            if let (Some(mut plan), Some(body)) = (regalloc_plan, f.body.as_mut()) {
                // 交付（重建之后）：先校验后置事实（拿的就是重建后的体），再把位置表写进 AST。
                // 决策阶段已经用完重建前的体，这里不再需要它。
                let _s = crate::pass_probe::span("run_ssa_passes#deliver");
                // **交付前的最终形态复核**：号是按 IR 发的，而重建会把临时量
                // 内联进使用点（把一次「读变量」推迟到别的局部之后）⇒ 重建后
                // 的 AST 上两个局部可能真的同时活着，而号已经共用。撞号时把
                // 更冷的那个退回栈槽（撤掉它的家）—— 少绑一个只是少一点收益，
                // 撞号则是静默错值。口径见 `docs/architecture/p12-physreg-spill-design.md` §5。
                let _s = crate::pass_probe::span("run_ssa_passes#ast_live_recheck");
                crate::ssa::regalloc::revoke_ast_live_conflicts(&mut ssa, &mut plan, body);
                crate::ssa::regalloc::deliver(&ssa, &mut plan, body, f.params.as_mut_slice());
            }
            if memdbg {
                memdbg_marks.push(("post-deliver", memdbg_rss_kb()));
            }
            modified = true;
            // 重建改写了本函数的 AST ⇒ 只把本函数标脏。
            if facts_on {
                dirty = true;
            }
        }
    } else {
        // P0 的保守半边：严格通道因短路/三元 bail 的函数不重建（保留 AST
        // 布局与码尺寸），但仍用 analysis-only IR 跑一次寄存器分配，把家写回
        // 原封不动的 AST。这是「22.2% frame traffic 来自根本不进 SSA 的函数」
        // 里最安全的一段收益：没有 phi 物化、没有路径展开、没有产物形状变化，
        // 只有局部从栈槽变成 callee-saved 号。
        //
        // 只对**能建出 analysis IR** 的函数生效；其他 bail（聚合赋值、无法
        // 降级的表达式）在 analysis 通道同样失败，行为与旧路径逐字相同。
        let mut delivered = false;
        if register_homes && !opt_skipped("ssa_regalloc") && cond_home_fallback_enabled() {
            if let Some(mut ssa) = crate::ssa::build_from_func_analysis(f) {
                // 结构化函数的数据流与 rebuild 无关，这里只借它的活性/干涉；
                // `unstructured: true` 让分配器按「不重建、只改家」的准入走。
                let ctx = crate::ssa::regalloc::Ctx {
                    debug_info,
                    taken_regs: taken_regs.clone(),
                    unstructured: true,
                    home_params: home_param_names(f, home_params_on),
                    escaped_names: escaped_names.clone(),
                    opt_level: level,
                    regalloc_mode: crate::ssa::regalloc::regalloc_mode_on(),
                };
                let plan = {
                    let _s = crate::pass_probe::span("run_ssa_passes#plan_only_cond_home");
                    f.body
                        .as_ref()
                        .map(|orig| crate::ssa::regalloc::plan_and_split(&mut ssa, orig, &ctx))
                };
                if let (Some(mut plan), Some(body)) = (plan, f.body.as_mut()) {
                    let ps = f.params.as_mut_slice();
                    let _s = crate::pass_probe::span("run_ssa_passes#deliver_cond_home");
                    crate::ssa::regalloc::deliver(&ssa, &mut plan, body, ps);
                    modified = true;
                    delivered = true;
                    if facts_on {
                        dirty = true;
                    }
                }
            }
        }
        if !delivered {
            opt_skip_trace(f, "ssa-build-none");
        }
    }
    // 残留的稠密 `Stmt::Switch` 由 `lower_switch_tables` 模块 pass 统一
    // 改写成跳表（在 run_ssa_passes 之后运行，覆盖 include 重建/退避/跳门）。
    // 本函数的 SSA `Function` 已随上面的 `if let` 块结束而释放，此刻的 RSS 才是
    // 「留给下一个函数的存量」——单调上涨就是留存，个别尖峰就是单函数 IR 爆炸。
    if let Some(t0) = memdbg_t0 {
        let _ = memdbg_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let marks = memdbg_marks
            .iter()
            .map(|(l, r)| format!("{l}={r}KB"))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!(
            "dcc: memdbg #{} {} ir={}b/{}i steps={} exp={} {marks} kept={}KB dt={}ms",
            memdbg_idx.load(std::sync::atomic::Ordering::Relaxed),
            f.name.name,
            memdbg_ir.0,
            memdbg_ir.1,
            crate::ssa::rebuild_steps(),
            crate::ssa::rebuild_expansion_peak(),
            memdbg_rss_kb(),
            t0.elapsed().as_millis()
        );
    }
    SsaFuncOutcome { modified, dirty }
}

fn run_ssa_passes(
    module: &mut Module,
    level: u8,
    strict_aliasing: bool,
    debug_info: bool,
    pic: bool,
    register_homes: bool,
    mir_owns_ra: bool,
    facts: &mut crate::facts::ModuleFacts,
) {
    // O1 的 SSA 往返只跑 die/dbe，随后 MIR 会从最终 AST 重新建 SSA 并跑自己的
    // known_bits；在 MIR 接管且不允许静默回退的普通路径上，这一整遍（含 switch
    // 降级）是重复成本。MIR 拒绝函数时会报 E0323 硬错误，因此跳过不会留下
    // “回退到 legacy 却没做清理”的缺口。保留诊断/回退环境走旧路径做 A/B。
    if mir_owns_ra {
        // x86_64 MIR 路径在 codegen 里直接用同一份 SSA 跑 inner passes / lower，
        // 不再在优化阶段重建 AST 后再让 MIR 重算一遍 SSA（P2 一条函数只构建一次）。
        // 先把「哪些函数原本会被 run_ssa_passes 准入」在**当前 AST**（switch 尚未被
        // lower_switch_tables 改成跳表之前）算好，连同 Module 交给 MIR：否则大 switch
        // 函数（如 SQLite yy_reduce）的形状预算门会失效，把整段 SSA pass 搬进 MIR 后
        // 反而在 dispatch CFG 上跑出病态成本。
        let mut pass_funcs = std::collections::HashSet::new();
        let facts_on = crate::facts::facts_enabled();
        if facts_on {
            let _s = crate::pass_probe::span("run_ssa_passes#setup_materialize");
            facts.materialize_all(module.source());
        }
        let prog = module.source();
        let volatile_globals = if facts_on {
            facts.volatile_globals.clone()
        } else {
            crate::frame_guard::volatile_global_names(prog)
        };
        let rt_cone = ssa_rt_cone_for(prog, if facts_on { Some(facts) } else { None });
        for d in &prog.decls {
            let Decl::Func(f) = d else { continue };
            let Some(body) = &f.body else { continue };
            let unstructured = crate::ssa::structure::has_unstructured_flow(body);
            // MIR lowers the SSA CFG directly and never rebuilds C source, so
            // label/goto/computed-goto blocks (including the synthetic labels
            // emitted by AST inlining for early returns) are representable and
            // must stay eligible for the per-function SSA pass pipeline.  The
            // legacy AST-roundtrip path still needs the structured-only gate.
            if crate::ssa::structure::ssa_admission_reject(f).is_some()
                || func_has_unsafe_ssa_pattern(f, unstructured)
                || func_refs_volatile(f, &volatile_globals)
                || rt_cone.contains(f.name.name.as_str())
                || (!unstructured && crate::ssa::structure::structured_reject(body).is_some())
            {
                continue;
            }
            pass_funcs.insert(f.name.name.to_string());
        }
        // 与旧 run_ssa_passes 同一顺序：对准入函数先把稠密 switch 降成 if-chain，
        // 再构建 SSA。这样 MIR 侧见到的 SSA 形状与旧路径一致（否则 yy_reduce 的
        // 跳表 dispatch CFG 会让 VRP 进入病态循环），而后续 lower_switch_tables 只
        // 处理未准入/非结构化函数（保持旧路径的 goto* 跳表形态）。
        if !pic && !pass_funcs.is_empty() {
            for d in &mut module.source_mut().decls {
                if let Decl::Func(f) = d {
                    if pass_funcs.contains(f.name.name.as_str()) {
                        crate::ssa::lower_switches_in_func(f);
                    }
                }
            }
        }
        module.ssa_pass_funcs = Some(pass_funcs);
        return;
    }
    // `DCC_HOME_PARAMS`：形参能不能进家的候选表（默认关 ⇒ 空集 ⇒ 今天的行为）。
    // 进程内只读一次：同一个 TU 里两个函数按不同规则发号，产物就没人能复现。
    static HP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let home_params_on = *HP.get_or_init(|| {
        std::env::var("DCC_HOME_PARAMS")
            .map(|s| s != "0")
            .unwrap_or(true)
    });
    // 把模块事实算全（含嵌套），并安装到线程局部，供 SSA 构建
    // （`ssa/build.rs:2432`）复用。`DCC_FACTS_OFF=1` 时整条退回旧的「每消费者自算」路径。
    let facts_on = crate::facts::facts_enabled();
    if facts_on {
        let _s = crate::pass_probe::span("run_ssa_passes#setup_materialize");
        facts.materialize_all(module.source());
    }
    let _facts_scope = if facts_on {
        // `#facts_clone`：`ModuleFacts` 整表深拷（1647 函数规模下 `funcs` 是主体）。
        // L2 值不值得做，就看这一格占 TU 的比例。
        let _s = crate::pass_probe::span("ssa_passes#facts_clone");
        Some(crate::facts::install(std::sync::Arc::new(facts.clone())))
    } else {
        None
    };
    let return_ranges = {
        let _s = crate::pass_probe::span("run_ssa_passes#setup_return_ranges");
        crate::ssa::passes::direct_return_ranges(module.source())
    };
    let no_write_calls: crate::common::fast_hash::FastSet<String> = {
        let _s = crate::pass_probe::span("run_ssa_passes#setup_ipa_no_write");
        if level >= 2 && crate::facts::any_func_has_loop(module.source()) {
            crate::ipa::no_write_functions(module.source())
                .into_iter()
                .collect()
        } else {
            Default::default()
        }
    };
    let prog = module.source_mut();
    // Collect volatile global variable names - SSA passes must not
    // propagate constants through volatile accesses.
    //
    // 表本身挪到 `frame_guard::volatile_global_names`：发射侧（`compile_func` 里算的
    // `FrameGuard`）与这里必须是同一个答案，否则同一个形状在 -O0 与 -O2 下会得到
    // 不同的保守决定，而「volatile 每次访问都是可观察事件」这条语义就不成立了。
    // 迁移到 `ModuleFacts.volatile_globals`（事实集的唯一真源）。
    let volatile_globals: std::collections::HashSet<String> = {
        let _s = crate::pass_probe::span("run_ssa_passes#setup_volatile_globals");
        if facts_on {
            facts.volatile_globals.clone()
        } else {
            crate::frame_guard::volatile_global_names(&*prog)
        }
    };
    // file-scope 的 `register asm` 变量占住的号要让开（循环里不能再借 `prog`，所以先算）。
    let taken_regs = file_scope_bound_regs(&prog.decls);
    // 诊断窗口：`DCC_MEMDBG=1` 逐函数打印 SSA 往返前后的本进程 RSS 与耗时。
    // 为什么必须有：`-O2` 编 `sqlite3.c` 的 RSS 随函数数单调上涨（实测 >4 GB，而
    // `-O0`/跳掉本 pass 只要 1.6 GB），没有逐函数读数就分不清「某个函数 IR 爆炸」和
    // 「每个函数都留下一块不回收的内存」这两种完全不同的根因。只写 stderr，不进产物。
    let memdbg = std::env::var("DCC_MEMDBG").is_ok();
    let shape_probe: &'static bool = {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        ON.get_or_init(|| std::env::var_os("DCC_SSA_SHAPE").is_some())
    };
    // 诊断窗口：`DCC_SSA_ONLY_FN=<name>` 只让同名函数进 SSA 管线，其余保持 AST 原形。
    // 用途：把「单函数的病理」（实测 `updateAccumulator` 一次 SSA 往返吃 938 MB / 22.8 s）
    // 与整文件的固定成本（AST pass + 后端）分开，一次实验从分钟级降到十秒级。
    // 与 `DCC_OPT_SKIP` 同级：只在报障时设置，不参与任何判据，不进产物字节。
    let ssa_only = std::env::var("DCC_SSA_ONLY_FN").ok();
    // 同上，但名单来自文件（一行一个函数名）：整文件级别的分诊（ddmin 二分「哪几个函数
    // 进 SSA 就复现错值」）只能靠名单，单名开关要跑几千轮。
    let ssa_only_list: Option<std::collections::HashSet<String>> =
        std::env::var("DCC_SSA_ONLY_LIST")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|s| {
                s.lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            });
    // returns_twice 函数名全集: 已知 libc 名字 ∪ 声明上带 returns_twice 属性的函数。
    let rt_names: std::collections::HashSet<String> = {
        let mut s: std::collections::HashSet<String> = KNOWN_RETURNS_TWICE
            .iter()
            .map(|n| (*n).to_string())
            .collect();
        for d in &prog.decls {
            if let Decl::Func(f) = d {
                if f.returns_twice {
                    s.insert(f.name.name.to_string());
                }
            }
        }
        s
    };
    // returns_twice 影响域 (cone): 直接含 returns_twice 调用的函数 + 传递调用它们的函数。
    // 这条链上的函数要么自身有「二次返回」控制流汇合点, 要么身处其调用链中参与非局部
    // 控制流, 整条链退出 SSA 管线走保守的 AST 路径最稳妥 (见下方退避)。
    // `rt_cone` 读 `FuncFacts.callees`（事实集的唯一真源）。
    let rt_cone = {
        let _s = crate::pass_probe::span("run_ssa_passes#setup_rt_cone");
        if facts_on {
            compute_rt_cone_from_facts(facts, &rt_names)
        } else {
            compute_rt_cone(prog, &rt_names)
        }
    };
    let facts_snapshot = if facts_on {
        Some(std::sync::Arc::new(facts.clone()))
    } else {
        None
    };
    let modified = std::sync::atomic::AtomicBool::new(false);
    let dirty_keys: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let memdbg_idx = std::sync::atomic::AtomicUsize::new(0);
    let fenv_access = prog.fenv_access;
    // memdbg / shape probe / SSA_ONLY_* 是诊断窗口，强制串行以保持逐函数输出顺序。
    let workers = if memdbg || *shape_probe || ssa_only.is_some() || ssa_only_list.is_some() {
        1
    } else {
        crate::optimize::par::opt_workers(prog.decls.len())
    };
    crate::optimize::par::par_for_decls_with(prog.decls.as_mut_slice(), workers, |decl| {
        let Decl::Func(f) = decl else { return };
        let outcome = run_ssa_pass_on_func(
            f,
            level,
            strict_aliasing,
            debug_info,
            pic,
            register_homes,
            home_params_on,
            facts_on,
            memdbg,
            *shape_probe,
            ssa_only.as_ref(),
            ssa_only_list.as_ref(),
            &return_ranges,
            &no_write_calls,
            &volatile_globals,
            &taken_regs,
            &rt_cone,
            facts_snapshot.as_ref(),
            fenv_access,
            &memdbg_idx,
        );
        if outcome.modified {
            modified.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if outcome.dirty {
            dirty_keys.lock().unwrap().push(f.name.name.to_string());
        }
    });
    for key in dirty_keys.into_inner().expect("dirty_keys poisoned") {
        facts.mark_dirty(&key);
    }
    let _ = modified.load(std::sync::atomic::Ordering::Relaxed);
}

/// `DCC_MEMDBG` 的读数来源：本进程当前常驻集（KB）。
///
/// 临时诊断：扫描重建后的 AST，报告参数里出现「结构相同实参」的 Call。
/// 仅 `DCC_DUPARG_DUMP` 开启时由 SSA 往返后调用，不进产物字节。
fn dbg_dup_call_args(func_name: &str, b: &crate::ast::Block) {
    use crate::ast::{BlockItem, Expr, Stmt};
    fn walk_block<'a>(b: &'a crate::ast::Block, out: &mut Vec<&'a Expr>) {
        for bi in &b.items {
            walk_item(bi, out);
        }
    }
    fn walk_item<'a>(bi: &'a BlockItem, out: &mut Vec<&'a Expr>) {
        match bi {
            BlockItem::Stmt(s) => walk_stmt(s, out),
            BlockItem::Decl(_) => {},
        }
    }
    fn walk_stmt<'a>(s: &'a Stmt, out: &mut Vec<&'a Expr>) {
        match s {
            Stmt::Return { val: Some(v), .. } => walk_expr(v, out),
            Stmt::Return { val: None, .. } => {},
            Stmt::Expr { e, .. } => walk_expr(e, out),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                walk_expr(cond, out);
                walk_stmt(then_, out);
                if let Some(x) = else_ {
                    walk_stmt(x, out);
                }
            },
            Stmt::While { cond, body, .. } => {
                walk_expr(cond, out);
                walk_stmt(body, out);
            },
            Stmt::Do { body, cond, .. } => {
                walk_stmt(body, out);
                walk_expr(cond, out);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(x) = init {
                    walk_stmt(x, out);
                }
                if let Some(x) = cond {
                    walk_expr(x, out);
                }
                if let Some(x) = step {
                    walk_expr(x, out);
                }
                walk_stmt(body, out);
            },
            Stmt::Block { b, .. } => walk_block(b, out),
            Stmt::Label { stmt, .. } => walk_stmt(stmt, out),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                walk_expr(expr, out);
                for p in prelude {
                    walk_item(p, out);
                }
                for c in cases {
                    if let Some(v) = &c.val {
                        walk_expr(v, out);
                    }
                    if let Some(v) = &c.range_end {
                        walk_expr(v, out);
                    }
                    walk_block(&c.body, out);
                }
            },
            Stmt::Invoke { call, .. } => walk_stmt(call, out),
            Stmt::AsmGoto { data, .. } => {
                let crate::ast::AsmGotoPayload {
                    outputs, inputs, ..
                } = &**data;
                for o in outputs {
                    walk_expr(o, out);
                }
                for i in inputs {
                    walk_expr(i, out);
                }
            },
            _ => {},
        }
    }
    fn walk_expr<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
        match e {
            Expr::Call { callee, args, .. } => {
                out.push(e);
                walk_expr(callee, out);
                for a in args {
                    walk_expr(a, out);
                }
            },
            Expr::Binop { l, r, .. } => {
                walk_expr(l, out);
                walk_expr(r, out);
            },
            Expr::Unary { e: x, .. } => walk_expr(x, out),
            Expr::Cast { e: x, .. } => walk_expr(x, out),
            Expr::AddrOf { e: x, .. } => walk_expr(x, out),
            Expr::Deref { e: x, .. } => walk_expr(x, out),
            Expr::Index { arr, idx, .. } => {
                walk_expr(arr, out);
                walk_expr(idx, out);
            },
            Expr::Member { expr, .. } => walk_expr(expr, out),
            Expr::Assign { l, r, .. } => {
                walk_expr(l, out);
                walk_expr(r, out);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                walk_expr(cond, out);
                walk_expr(then_, out);
                walk_expr(else_, out);
            },
            Expr::Comma { l, r, .. } => {
                walk_expr(l, out);
                walk_expr(r, out);
            },
            Expr::StmtExpr { block, .. } => walk_block(block, out),
            Expr::PostInc { e: x, .. }
            | Expr::PostDec { e: x, .. }
            | Expr::PreInc { e: x, .. }
            | Expr::PreDec { e: x, .. } => walk_expr(x, out),
            _ => {},
        }
    }
    let mut all = Vec::new();
    walk_block(b, &mut all);
    for e in &all {
        if let Expr::Call { callee, args, .. } = e {
            if args.len() >= 2 {
                let dbgs: Vec<String> = args.iter().map(|a| format!("{:?}", a)).collect();
                let mut dup = false;
                for i in 0..dbgs.len() {
                    for j in (i + 1)..dbgs.len() {
                        // 只在「涉及变量/地址」的实参上判定：常量重复（如两个字面量 0）
                        // 通常是源码本意，不是塌缩 bug。塌缩 bug 的标志是多个本应不同的
                        // 变量/取址实参变成同一个 Ident。
                        if dbgs[i] == dbgs[j]
                            && (dbgs[i].contains("Ident")
                                || dbgs[i].contains("AddrOf")
                                || dbgs[i].contains("Deref"))
                        {
                            dup = true;
                        }
                    }
                }
                if dup {
                    let callee_name = match callee.as_ref() {
                        Expr::Ident { name, .. } => name.name,
                        _ => "<?>".to_string().into(),
                    };
                    let sigs: Vec<String> = args.iter().map(dbg_short_arg).collect();
                    eprintln!(
                        "[DUPARGS] {}: callee={} args=[{}]",
                        func_name,
                        callee_name,
                        sigs.join(", ")
                    );
                }
            }
        }
    }
}

fn dbg_short_arg(e: &crate::ast::Expr) -> String {
    match e {
        crate::ast::Expr::Ident { name, .. } => format!("Id:{}", name.name),
        crate::ast::Expr::AddrOf { e: x, .. } => match x.as_ref() {
            crate::ast::Expr::Ident { name, .. } => format!("&{}", name.name),
            _ => "AddrOf".to_string(),
        },
        crate::ast::Expr::Deref { e: x, .. } => format!("*{:?}", x),
        crate::ast::Expr::Int { v, .. } => format!("I:{}", v),
        crate::ast::Expr::Float { c, .. } => format!("F:{:?}", c),
        _ => "Other".to_string(),
    }
}

/// 读 `/proc/self/statm` 第二字段（常驻页数）。页大小按 4 KB 计（x86_64 默认，本机
/// `getconf PAGESIZE` 实测就是这个值）—— 诊断窗口只看趋势，不值得为跨平台再引依赖。
pub(crate) fn memdbg_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|p| p.parse::<u64>().ok())
                .map(|pages| pages * 4)
        })
        .unwrap_or(0)
}

/// file-scope 的 `register asm` 变量占住了哪些 callee-saved 号（自动分配要让开）。
///
/// 为什么必须让开而不是复用：后端对每个函数都会把 file-scope 绑定重新灌进绑定表，
/// 两个变量共享一个寄存器就是静默错值（修的是同一类问题）。
fn file_scope_bound_regs(decls: &[crate::ast::Decl]) -> std::collections::HashSet<u8> {
    let mut out = std::collections::HashSet::new();
    for d in decls {
        if let crate::ast::Decl::Var(v) = d {
            if let Some(rn) = &v.register_name {
                if let Some(r) = crate::ssa::regalloc::pooled_reg_of(rn) {
                    out.insert(r);
                }
            }
        }
    }
    out
}

/// `DCC_OPT_SKIP=1`：打印每个函数被 SSA 通道拒收的原因（定位用）。
///
/// 与 `DCC_SSA_BAIL` 的分工：后者报「已进入 SSA 但退回了 AST」，本节报「根本没进」。
/// 帧总和只降 4% 就是卡在这里：帧 >=64 B 的大函数里有 41 个没进 regalloc，
/// 无法从 `DCC_SLOT_TRACE` / `DCC_REGALLOC_DUMP` 看出来。
fn opt_skip_trace(f: &FuncDecl, why: &str) {
    if std::env::var_os("DCC_OPT_SKIP").is_some() {
        eprintln!("dcc: opt skip {}: {why}", f.name.name);
    }
}

/// Returns true if the function references any volatile global variable.
pub(crate) fn func_refs_volatile(
    f: &FuncDecl,
    volatile_globals: &std::collections::HashSet<String>,
) -> bool {
    // volatile 形参: 读它同样必须真的访存, 不能被 SSA 复用。
    if f.params
        .iter()
        .any(|p| p.quals.is_volatile() || crate::ast::type_has_volatile(&p.ty))
    {
        return true;
    }
    if let Some(body) = &f.body {
        for item in &body.items {
            if block_item_refs_volatile(item, volatile_globals) {
                return true;
            }
        }
    }
    false
}

fn block_item_refs_volatile(item: &BlockItem, vol: &std::collections::HashSet<String>) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_refs_volatile(s, vol),
        BlockItem::Decl(Decl::Var(v)) => {
            // 声明的对象本身就是 volatile: 即便初值里没出现 volatile 名字,
            // 后续对它的读也不许被 SSA 复用。
            if v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty) {
                return true;
            }
            if let Some(init) = &v.init {
                expr_refs_volatile(init, vol)
            } else {
                false
            }
        },
        _ => false,
    }
}

fn stmt_refs_volatile(s: &Stmt, vol: &std::collections::HashSet<String>) -> bool {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => expr_refs_volatile(e, vol),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_refs_volatile(cond, vol)
                || stmt_refs_volatile(then_, vol)
                || else_.as_ref().is_some_and(|e| stmt_refs_volatile(e, vol))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_refs_volatile(cond, vol) || stmt_refs_volatile(body, vol)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().is_some_and(|i| stmt_refs_volatile(i, vol))
                || cond.as_ref().is_some_and(|c| expr_refs_volatile(c, vol))
                || step.as_ref().is_some_and(|s| expr_refs_volatile(s, vol))
                || stmt_refs_volatile(body, vol)
        },
        Stmt::Block { b, .. } => b.items.iter().any(|i| block_item_refs_volatile(i, vol)),
        // `prelude` 也是体的一部分：`switch (x) { v = *vp; case 1: … }` 里那次 volatile 读
        // 漏了就等于允许这一条语句被当成可移动/可删的参与其他变换。
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            expr_refs_volatile(expr, vol)
                || prelude.iter().any(|i| block_item_refs_volatile(i, vol))
                || cases.iter().any(|c| {
                    c.body
                        .items
                        .iter()
                        .any(|i| block_item_refs_volatile(i, vol))
                })
        },
        // C++ 零成本异常: volatile 引用可以只出现在受保护调用里 (例如 `volatile`
        // 全局当作参)。不下降到这里会让调用点看似不碰 volatile, 参与不该做的移动/
        // 删除 —— volatile 语义要求按可观察顺序执行, 这类判定必须保守。
        Stmt::Invoke { call, .. } => stmt_refs_volatile(call, vol),
        Stmt::EhLandingPad {
            object, selector, ..
        } => expr_refs_volatile(object, vol) || expr_refs_volatile(selector, vol),
        _ => false,
    }
}

fn expr_refs_volatile(e: &Expr, vol: &std::collections::HashSet<String>) -> bool {
    if crate::ast::type_has_volatile(&e.ty()) {
        return true;
    }
    match e {
        Expr::Ident { name, .. } => vol.contains(name.name.as_str()),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_refs_volatile(l, vol) || expr_refs_volatile(r, vol)
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. } => expr_refs_volatile(e, vol),
        Expr::Call { callee, args, .. } => {
            expr_refs_volatile(callee, vol) || args.iter().any(|a| expr_refs_volatile(a, vol))
        },
        Expr::Index { arr, idx, .. } => {
            expr_refs_volatile(arr, vol) || expr_refs_volatile(idx, vol)
        },
        Expr::Member { expr, .. } => expr_refs_volatile(expr, vol),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_refs_volatile(cond, vol)
                || expr_refs_volatile(then_, vol)
                || expr_refs_volatile(else_, vol)
        },
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => expr_refs_volatile(e, vol),
        Expr::StmtExpr { block, .. } => {
            block.items.iter().any(|i| block_item_refs_volatile(i, vol))
        },
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            inits.iter().any(|init| match init {
                crate::ast::InitItem::Expr(e) => expr_refs_volatile(e, vol),
                crate::ast::InitItem::Designated { value, .. } => expr_refs_volatile(value, vol),
            })
        },
        _ => false,
    }
}

/// 已知会「返回两次」(returns_twice) 的函数名。
///
/// **真源不在这里**：本文件的影响域、内联闸门与 `frame_guard` 的护栏必须读同一张表
/// （「不许另写一份」），所以这里是 `frame_guard::RETURNS_TWICE_NAMES` 的
/// 局部别名。那张表的注释里写清了为什么 libc 的 `longjmp` 一族**不能**进来。
///
/// glibc 头在 `__GNUC__ >= 11` 时会给它们打 `__attribute__((__returns_twice__))`,
/// 但这是最后的兜底: 任何头都不保证标记 (dcc 也刚补齐 `__returns_twice__` 拼写),
/// 且自举 / 其它 libc / 交叉头都不会。因此这里按名字全局识别, 与声明上的
/// `returns_twice` 属性取并集, 保证无论头怎么说, SSA 管线都能正确识别。
const KNOWN_RETURNS_TWICE: &[&str] = crate::frame_guard::RETURNS_TWICE_NAMES;

/// 函数体是否调用了任一 returns_twice 函数。
///
/// `pub(crate)` 的理由：`frame_guard` 的「本函数自己有没有二次返回点」必须与影响域
/// 用同一个遍历器，否则两边对「什么叫调用到 setjmp」会给出不同答案。
pub(crate) fn func_contains_rt_call(
    f: &FuncDecl,
    rt_names: &std::collections::HashSet<String>,
) -> bool {
    f.body
        .as_ref()
        .is_some_and(|b| block_contains_rt_call(b, rt_names))
}

fn block_contains_rt_call(b: &Block, rt_names: &std::collections::HashSet<String>) -> bool {
    b.items
        .iter()
        .any(|i| block_item_contains_rt_call(i, rt_names))
}

fn block_item_contains_rt_call(
    item: &BlockItem,
    rt_names: &std::collections::HashSet<String>,
) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_contains_rt_call(s, rt_names),
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .is_some_and(|e| expr_contains_rt_call(e, rt_names)),
        _ => false,
    }
}

fn stmt_contains_rt_call(s: &Stmt, rt_names: &std::collections::HashSet<String>) -> bool {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            expr_contains_rt_call(e, rt_names)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_contains_rt_call(cond, rt_names)
                || stmt_contains_rt_call(then_, rt_names)
                || else_
                    .as_ref()
                    .is_some_and(|e| stmt_contains_rt_call(e, rt_names))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_contains_rt_call(cond, rt_names) || stmt_contains_rt_call(body, rt_names)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .is_some_and(|i| stmt_contains_rt_call(i, rt_names))
                || cond
                    .as_ref()
                    .is_some_and(|c| expr_contains_rt_call(c, rt_names))
                || step
                    .as_ref()
                    .is_some_and(|s| expr_contains_rt_call(s, rt_names))
                || stmt_contains_rt_call(body, rt_names)
        },
        Stmt::Block { b, .. } => block_contains_rt_call(b, rt_names),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            expr_contains_rt_call(expr, rt_names)
                || prelude
                    .iter()
                    .any(|i| block_item_contains_rt_call(i, rt_names))
                || cases.iter().any(|c| {
                    c.body
                        .items
                        .iter()
                        .any(|i| block_item_contains_rt_call(i, rt_names))
                })
        },
        // C++ 零成本异常: returns_twice 调用可藏在受保护调用里, 同样要下降。
        Stmt::Invoke { call, .. } => stmt_contains_rt_call(call, rt_names),
        Stmt::EhLandingPad {
            object, selector, ..
        } => expr_contains_rt_call(object, rt_names) || expr_contains_rt_call(selector, rt_names),
        _ => false,
    }
}

fn expr_contains_rt_call(e: &Expr, rt_names: &std::collections::HashSet<String>) -> bool {
    match e {
        Expr::Call { callee, args, .. } => {
            callee_rt_name(callee).is_some_and(|n| rt_names.contains(&n))
                || args.iter().any(|a| expr_contains_rt_call(a, rt_names))
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_contains_rt_call(l, rt_names) || expr_contains_rt_call(r, rt_names)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. } => expr_contains_rt_call(x, rt_names),
        Expr::Index { arr, idx, .. } => {
            expr_contains_rt_call(arr, rt_names) || expr_contains_rt_call(idx, rt_names)
        },
        Expr::Member { expr, .. } => expr_contains_rt_call(expr, rt_names),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_contains_rt_call(cond, rt_names)
                || expr_contains_rt_call(then_, rt_names)
                || expr_contains_rt_call(else_, rt_names)
        },
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => expr_contains_rt_call(x, rt_names),
        Expr::StmtExpr { block, .. } => block_contains_rt_call(block, rt_names),
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            inits.iter().any(|init| match init {
                crate::ast::InitItem::Expr(x) => expr_contains_rt_call(x, rt_names),
                crate::ast::InitItem::Designated { value, .. } => {
                    expr_contains_rt_call(value, rt_names)
                },
            })
        },
        _ => false,
    }
}

/// 从调用表达式的 callee 中取出被调函数名 (剥掉 `Cast` 包裹), 用于 returns_twice 判定。
/// 直接调用 `foo(...)` 的 callee 是 `Expr::Ident`; 经过函数指针转换的 `((T)fp)(...)`
/// 仍是 `Ident` 经 `Cast` 包裹, 一并处理。函数指针间接调用 (`(*fp)(...)`) 取不到名字,
/// 保守地不触发退避 —— 这类调用在 Lua/SQLite 等真实项目里不出现于 setjmp 路径。
fn callee_rt_name(callee: &Expr) -> Option<String> {
    match callee {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Cast { e, .. } => callee_rt_name(e),
        _ => None,
    }
}

fn direct_function_designator_name(callee: &Expr) -> Option<String> {
    match callee {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Cast { e, .. } => match e.as_ref() {
            Expr::Ident {
                name,
                ty: Type::Func(..),
                ..
            } => Some(name.name.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// 收集函数体内所有「直接调用」的被调函数名 (构建调用图用)。
pub(crate) fn func_direct_callees(f: &FuncDecl) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Some(b) = &f.body {
        collect_callees_block(b, &mut out);
    }
    out
}

fn collect_callees_block(b: &Block, out: &mut std::collections::HashSet<String>) {
    for i in &b.items {
        match i {
            BlockItem::Stmt(s) => collect_callees_stmt(s, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    collect_callees_expr(e, out);
                }
            },
            _ => {},
        }
    }
}

fn collect_callees_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => collect_callees_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_callees_expr(cond, out);
            collect_callees_stmt(then_, out);
            if let Some(e) = else_ {
                collect_callees_stmt(e, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_callees_expr(cond, out);
            collect_callees_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_callees_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_callees_expr(c, out);
            }
            if let Some(s) = step {
                collect_callees_expr(s, out);
            }
            collect_callees_stmt(body, out);
        },
        Stmt::Block { b, .. } => collect_callees_block(b, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_callees_expr(expr, out);
            // prelude 里的调用点也是调用点：漏了就与 `ssa::passes::walk_items_refs` 那次
            // 同一病灶（只被 prelude 调用的 static 函数被当作不可达，而 `call` 照样发射）。
            for i in prelude {
                collect_callees_block_item(i, out);
            }
            for c in cases {
                for i in &c.body.items {
                    collect_callees_block_item(i, out);
                }
            }
        },
        Stmt::Invoke { call, .. } => collect_callees_stmt(call, out),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_callees_expr(object, out);
            collect_callees_expr(selector, out);
        },
        _ => {},
    }
}

fn collect_callees_block_item(i: &BlockItem, out: &mut std::collections::HashSet<String>) {
    match i {
        BlockItem::Stmt(s) => collect_callees_stmt(s, out),
        BlockItem::Decl(Decl::Var(v)) => {
            if let Some(e) = &v.init {
                collect_callees_expr(e, out);
            }
        },
        _ => {},
    }
}

fn collect_callees_expr(e: &Expr, out: &mut std::collections::HashSet<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            if let Some(n) = callee_rt_name(callee) {
                out.insert(n);
            }
            for a in args {
                collect_callees_expr(a, out);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_callees_expr(l, out);
            collect_callees_expr(r, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. } => collect_callees_expr(x, out),
        Expr::Index { arr, idx, .. } => {
            collect_callees_expr(arr, out);
            collect_callees_expr(idx, out);
        },
        Expr::Member { expr, .. } => collect_callees_expr(expr, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_callees_expr(cond, out);
            collect_callees_expr(then_, out);
            collect_callees_expr(else_, out);
        },
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => collect_callees_expr(x, out),
        Expr::StmtExpr { block, .. } => collect_callees_block(block, out),
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            for init in inits {
                match init {
                    crate::ast::InitItem::Expr(x) => collect_callees_expr(x, out),
                    crate::ast::InitItem::Designated { value, .. } => {
                        collect_callees_expr(value, out)
                    },
                }
            }
        },
        _ => {},
    }
}

/// 计算 `returns_twice` 影响域 (cone): 直接含 returns_twice 调用的函数, 以及 (传递地)
/// 调用这类函数的所有函数。这些函数要么自身有「二次返回」控制流汇合点, 要么身处其
/// 调用链中参与非局部控制流, 整条链都退出 SSA 管线走保守的 AST 路径最稳妥。
fn compute_rt_cone(
    prog: &Program,
    rt_names: &std::collections::HashSet<String>,
) -> std::collections::HashSet<String> {
    // seed: 直接含 returns_twice 调用的函数
    let mut cone: std::collections::HashSet<String> = prog
        .decls
        .iter()
        .filter_map(|d| {
            if let Decl::Func(f) = d {
                if func_contains_rt_call(f, rt_names) {
                    Some(f.name.name.to_string())
                } else {
                    None
                }
            } else {
                None
            }
        })
        .collect();

    // 调用图: caller -> 直接被调函数名集合
    let mut graph: std::collections::HashMap<String, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            graph.insert(f.name.name.to_string(), func_direct_callees(f));
        }
    }

    // 反向传播: 若 g ∈ cone 且 f 直接调用 g, 则 f ∈ cone (直到不动点)
    let mut changed = true;
    while changed {
        changed = false;
        for d in &prog.decls {
            if let Decl::Func(f) = d {
                if cone.contains(f.name.name.as_str()) {
                    continue;
                }
                if let Some(callees) = graph.get(f.name.name.as_str()) {
                    if callees.iter().any(|c| cone.contains(c)) {
                        cone.insert(f.name.name.to_string());
                        changed = true;
                    }
                }
            }
        }
    }
    cone
}

/// `rt_cone` 的事实集版本。
///
/// 种子 = `FuncFacts.callees` 里出现 returns_twice 名字的函数；反向传播沿同一张
/// 调用图。只处理顶层函数（嵌套函数不单独进 SSA 管线）。与 [`compute_rt_cone`]
/// 同口径：`func_direct_callees` 就是 `FuncFacts.callees` 的真源。
/// `run_ssa_passes` 的 returns_twice 影响域（供 MIR 侧重建同一准入集合）。
pub(crate) fn ssa_rt_cone_for(
    prog: &Program,
    facts: Option<&crate::facts::ModuleFacts>,
) -> std::collections::HashSet<String> {
    let mut rt_names: std::collections::HashSet<String> = KNOWN_RETURNS_TWICE
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.returns_twice {
                rt_names.insert(f.name.name.to_string());
            }
        }
    }
    if let Some(facts) = facts {
        compute_rt_cone_from_facts(facts, &rt_names)
    } else {
        compute_rt_cone(prog, &rt_names)
    }
}

fn compute_rt_cone_from_facts(
    facts: &crate::facts::ModuleFacts,
    rt_names: &std::collections::HashSet<String>,
) -> std::collections::HashSet<String> {
    let mut graph: std::collections::HashMap<&str, &Vec<String>> = std::collections::HashMap::new();
    let mut cone: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (name, ff) in &facts.funcs {
        // 嵌套函数用「外层::内层」作键，不参与顶层 SSA 准入。
        if name.contains("::") {
            continue;
        }
        if ff.callees.iter().any(|c| rt_names.contains(c)) {
            cone.insert(name.clone());
        }
        graph.insert(name.as_str(), &ff.callees);
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (name, callees) in &graph {
            if cone.contains(*name) {
                continue;
            }
            if callees.iter().any(|c| cone.contains(c)) {
                cone.insert((*name).to_string());
                changed = true;
            }
        }
    }
    cone
}

/// 检测函数是否包含 SSA→AST 重建当前无法正确处理的模式:
///   - asm goto (非结构化控制流)
///   - 数组类型带初始化式 (SSA 无法表示复合字面量)
///
/// 取址/解引用/索引已由 SSA 指令集 (AddrOf/Load/Store/IndexLoad/IndexStore)
/// 完整支持, 不再跳过。
pub(crate) fn func_has_unsafe_ssa_pattern(f: &FuncDecl, allow_static_locals: bool) -> bool {
    f.body
        .as_ref()
        .is_some_and(|b| block_has_unsafe_ssa_pattern(b, allow_static_locals))
}

/// `DCC_OPT_SKIP_WHY=1`：把 unsafe 形态的**第一个命中点**打到 stderr。
///
/// 调用点全部就在 [`items_have_unsafe_ssa_pattern`] / [`stmt_has_unsafe_ssa_pattern`]
/// 返回 `true` 的那几条分支上 —— 与判据同源，不存在第二份遍历可漂移。输出紧接在
/// `opt skip <func>: unsafe-ssa-pattern` 之前（同一个函数的两次打印相邻），用于回答
/// 「这个大家伙为什么进不了 SSA」，例如 里 `get_page_from_freelist` 帧 600 B。
fn unsafe_hit(what: &str, name: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("DCC_OPT_SKIP_WHY").is_some()) {
        eprintln!("dcc: unsafe-hit {what} {name}");
    }
}

fn block_has_unsafe_ssa_pattern(b: &Block, allow_static_locals: bool) -> bool {
    items_have_unsafe_ssa_pattern(&b.items, allow_static_locals)
}

/// 项列表层面（`switch` 的 `prelude` 不是 `Block`，但同样可能带 unsafe 形态）。
fn items_have_unsafe_ssa_pattern(items: &[BlockItem], allow_static_locals: bool) -> bool {
    items.iter().any(|item| match item {
        // analysis-only 通道（含 goto / computed goto 的函数，不重建、不产代码）上，
        // `static` 局部不构成风险：分配器的候选判据把 `is_static` 一向排除在
        // `plain_local` 之外（`regalloc::scan_block`），它既拿不到家也不会改变帧布局，
        // 而整棵 AST 原封不动。下面那条 `static` 判据的真正理由是**重建**会丢掉
        // `is_static`（重建后的声明变成普通栈局部）—— 这条通道不重建。
        // 典型样本就是解释器主循环里的
        // `static const void *const disptab[NUM_OPCODES] = { &&L_OP_MOVE, ... };`
        // —— 它是 `luaV_execute` 进不了 SSA 的唯一原因（同时命中下面两条：static、
        // 数组带初始化式）。
        BlockItem::Decl(Decl::Var(v)) if allow_static_locals && v.is_static => false,
        BlockItem::Decl(Decl::Var(v)) => {
            // 数组类型带初始化式 (复合字面量 SSA 无法表示)
            if matches!(v.ty, crate::ast::Type::Array(_, _)) && v.init.as_ref().is_some() {
                unsafe_hit("array-with-init", &v.name.name);
                return true;
            }
            // static 局部变量跨调用持久, SSA 无法正确建模
            if v.is_static {
                unsafe_hit("static-local", &v.name.name);
                return true;
            }
            // `cleanup` 是块作用域上的一个**隐式调用**，而 IR 里没有它的表示：实测
            // `rebuild_block` 重建声明时写的是 `cleanup_fn: None`
            // （`ssa/rebuild.rs:183`），于是 -O2/-O3 把清理**整个丢掉**（普通块与语句
            // 表达式两类作用域都受影响），同一个源在 -O0/-O1 与 -O2 给出两个答案。
            // 这里让整函数退回 AST 路径（与同列的 static/extern/VLA 同一处理口径），
            // 而不是在 IR 里新增一个副作用调用 —— 后者是另一个数量级的改动。
            if v.cleanup_fn.is_some() {
                unsafe_hit("cleanup", &v.name.name);
                return true;
            }
            // **VLA / VM 聚合（带运行时尺寸的对象）整函数退回 AST 路径**。
            // IR 里没有「运行时尺寸对象」这个表示：`collect_local_decls` 存的是名字
            // 与类型快照，`rebuild_block` 重建后那个对象在两张表（`var_map` /
            // `vla_offsets`）里的身份不再是发射期那条判据 —— 实测：
            //   `int n=c+3; long a[n]; …; a[2]=7; sizeof a/8 + a[2] - 12`
            //     gcc / dcc -O0 / -O1 = 255，dcc -O2 / -O3 = **252**（`sizeof a` 读回 0，
            //     元素访问与写各自落进描述符区，自洽但错）；
            //   `struct { char data[size]; } a; …; probe(1, a)`
            //     -O2/-O3 **SIGSEGV(139)**（调用侧 `mov -104(%r13),%rcx; mov (%rcx),%rax`
            //     解引用一个被数据踩掉的描述符槽）。
            // 与 `vla.c` 那种「写完再读回」的夹具不同，上面两条把 `sizeof`/传参与
            // 元素访问放在一起，才把「基址错但自洽」照出来。
            // 真正的修法是让 IR 能表达运行时尺寸对象（尺寸槽、运行时 stride、
            // 地址身份三件），那是另一个数量级的改动；在此之前正确的口径与
            // `static`/`cleanup`/嵌套函数同一档：IR 表达不了的就留在 AST 上。
            if v.ty.has_vla() {
                unsafe_hit("vla", &v.name.name);
                return true;
            }
            // 初始化式也是声明位置：内联后的 VLA 体就藏在
            // `int t = avx(n)` 展开出的 `({ int v[n]; … })` 里。旧实现只看声明
            // **本身**的类型，语句表达式里的 VLA / `cleanup` / static 全部漏网
            // ⇒ 函数进了 SSA，重建把 `v[n]` hoist 到函数顶部，尺寸按尚未赋值的
            // 局部求值：实测 m37 `for (k…) { int t = avx((k%7)+1); … }` 得 9133，
            // gcc / AST 通道是 8991。
            if let Some(init) = &v.init {
                if expr_has_unsafe_ssa_pattern(init, allow_static_locals) {
                    return true;
                }
            }
            false
        },
        // 嵌套函数：重建后的体里**没有** `Decl::Func`（被前面的降低步骤按帧偏移另存），
        // 于是 -O2 产物里它的定义直接消失。实测最小复现
        // `int main(void){ int id(void){ return 3; } return id()==3?0:1; }`：
        // -O0 链得过、-O2 `undefined reference to 'id'`。为寄存器分配记过同一事实
        // （那边是「不能把被嵌套函数访达的变量绑进寄存器」），这边把整函数退出 SSA。
        //
        // **但本条判据只能盖住有体的嵌套函数定义，不能盖住块作用域的原型声明**
        // （`body == None`）。原型不产生任何代码，重建丢掉它不会丢语义：调用目标靠
        // `referenced_reloc_symbols`（重定位里出现的名字）建 UND 条目，而
        // `__attribute__((error/warning/deprecated))` 与 `__compiletime_error` 的诊断扫描
        // 只看 `prog.decls` 顶层那一条（`codegen.rs:1340-1371`），块内原型**本来就不参与**。
        // 一律当 unsafe 的代价极大：内核陷阱宏的固有形状是
        //     do { extern void __compiletime_assert_N(void) __compiletime_error(msg);
        //          if (!(cond)) __compiletime_assert_N(); } while (0)
        // （`include/linux/compiler_types.h:670-681`，经 `build_bug.h:40` 展开），块里多这一条
        // 原型声明就把整函数踢出 SSA 通道，`if (常量)` 再没人折 ⇒ 实测全树 181 处
        // `undefined reference to '__compiletime_assert_NNN'`（外加 `__scoped_seqlock_*` 一族）。
        // 逐形实测（`-O2`，判据=产物里是否还有指向陷阱的重定位）：
        //   原型在文件作用域 ✔ 折 / 原型在同一个块 ✗ / 原型在内层块 ✗ /
        //   原型带 `__attribute__((noreturn))` ✗ / 条件写成 `y == 0` ✗ —— 即与原型的位置和
        //   属性无关，只与「这个函数里有没有块作用域 `Decl::Func`」有关（gcc 六形全折）。
        BlockItem::Decl(Decl::Func(f)) => {
            if f.body.is_some() {
                unsafe_hit("nested-func", &f.name.name);
                true
            } else {
                false
            }
        },
        BlockItem::Stmt(s) => stmt_has_unsafe_ssa_pattern(s, allow_static_locals),
        _ => false,
    })
}

fn stmt_has_unsafe_ssa_pattern(s: &Stmt, allow_static_locals: bool) -> bool {
    match s {
        // asm goto 包含无法 SSA 化的非结构化控制流
        Stmt::AsmGoto { span, .. } => {
            // 位置进诊断：内核里 asm goto 几乎都是宏（try_cmpxchg / static_key）
            // 展开来的，只报「有 asm goto」定位不到源行。
            unsafe_hit("asm-goto", &format!("{}:{}", span.line, span.col));
            true
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_unsafe_ssa_pattern(cond, allow_static_locals)
                || stmt_has_unsafe_ssa_pattern(then_, allow_static_locals)
                || else_
                    .as_ref()
                    .is_some_and(|e| stmt_has_unsafe_ssa_pattern(e, allow_static_locals))
        },
        Stmt::Block { b, .. } => block_has_unsafe_ssa_pattern(b, allow_static_locals),
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            expr_has_unsafe_ssa_pattern(cond, allow_static_locals)
                || stmt_has_unsafe_ssa_pattern(body, allow_static_locals)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .is_some_and(|i| stmt_has_unsafe_ssa_pattern(i, allow_static_locals))
                || cond
                    .as_ref()
                    .is_some_and(|c| expr_has_unsafe_ssa_pattern(c, allow_static_locals))
                || step
                    .as_ref()
                    .is_some_and(|st| expr_has_unsafe_ssa_pattern(st, allow_static_locals))
                || stmt_has_unsafe_ssa_pattern(body, allow_static_locals)
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            // prelude 里也能带「 unsafe 形态」（位域 RMW、可取址局部、VLA……），漏了它
            // 这个函数就会进到 SSA 并在重建时错值。
            expr_has_unsafe_ssa_pattern(expr, allow_static_locals)
                || items_have_unsafe_ssa_pattern(prelude, allow_static_locals)
                || cases
                    .iter()
                    .any(|c| block_has_unsafe_ssa_pattern(&c.body, allow_static_locals))
        },
        // 标号语句的体里也能带声明（`out: struct {int d[n];} b;`）：不递归就与
        // 上面那条注释里「只看顶层 item 会漏掉语句表达式里的声明」同一病灶。
        Stmt::Label { stmt, .. } => stmt_has_unsafe_ssa_pattern(stmt, allow_static_locals),
        // 语句表达式 `({...})` 里的声明也是声明：只看顶层 item 会漏掉它（实测：
        // `({ __attribute__((cleanup(cb))) long c = 4; ... })` 的清理在 -O2 静默消失）。
        // `return ({…});` 与 `if (({…}))` 一类**表达式位置**同理 —— 只认 `Stmt::Expr`
        // 会让 `return avx(n);`（内联出带 VLA 的 `({…})`）溜进 SSA。
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            expr_has_unsafe_ssa_pattern(e, allow_static_locals)
        },
        Stmt::GotoIndirect { expr, .. } => expr_has_unsafe_ssa_pattern(expr, allow_static_locals),
        _ => false,
    }
}

/// 表达式树里有没有「只能待在 AST 上」的形态（目前就是语句表达式块里的声明）。
///
/// 与 `ast_asm::walk_expr` 同构地穷举写：新增 `Expr` 变体会直接编不过，而不是静默
/// 漏掉一个子树（漏一个就是上面那条注释里那个静默错值的又一个版本）。
fn expr_has_unsafe_ssa_pattern(e: &Expr, allow_static_locals: bool) -> bool {
    use crate::ast::Expr as E;
    match e {
        E::Int { .. }
        | E::Float { .. }
        | E::ComplexLit { .. }
        | E::ComplexIntLit { .. }
        | E::String { .. }
        | E::Char { .. }
        | E::SizeofTy { .. }
        | E::AlignofTy { .. }
        | E::Offsetof { .. }
        | E::LabelAddr { .. }
        | E::VaArgPack { .. }
        | E::Ident { .. } => false,
        E::Unary { e: x, .. }
        | E::Cast { e: x, .. }
        | E::AddrOf { e: x, .. }
        | E::Deref { e: x, .. }
        | E::Real { e: x, .. }
        | E::Imag { e: x, .. }
        | E::SizeofExpr { e: x, .. }
        | E::AlignofExpr { e: x, .. }
        | E::PostInc { e: x, .. }
        | E::PostDec { e: x, .. }
        | E::PreInc { e: x, .. }
        | E::PreDec { e: x, .. } => expr_has_unsafe_ssa_pattern(x, allow_static_locals),
        E::Member { expr: x, .. } => expr_has_unsafe_ssa_pattern(x, allow_static_locals),
        E::Binop { l, r, .. }
        | E::Assign { l, r, .. }
        | E::Comma { l, r, .. }
        | E::Index { arr: l, idx: r, .. } => {
            expr_has_unsafe_ssa_pattern(l, allow_static_locals)
                || expr_has_unsafe_ssa_pattern(r, allow_static_locals)
        },
        E::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_unsafe_ssa_pattern(cond, allow_static_locals)
                || expr_has_unsafe_ssa_pattern(then_, allow_static_locals)
                || expr_has_unsafe_ssa_pattern(else_, allow_static_locals)
        },
        E::Call { callee, args, .. } => {
            expr_has_unsafe_ssa_pattern(callee, allow_static_locals)
                || args
                    .iter()
                    .any(|a| expr_has_unsafe_ssa_pattern(a, allow_static_locals))
        },
        E::StmtExpr { block, .. } => block_has_unsafe_ssa_pattern(block, allow_static_locals),
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                crate::ast::InitItem::Expr(x) => {
                    expr_has_unsafe_ssa_pattern(x, allow_static_locals)
                },
                crate::ast::InitItem::Designated { value, .. } => {
                    expr_has_unsafe_ssa_pattern(value, allow_static_locals)
                },
            })
        },
        E::VaArg { ap, .. } => expr_has_unsafe_ssa_pattern(ap, allow_static_locals),
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs
                .iter()
                .any(|o| expr_has_unsafe_ssa_pattern(o, allow_static_locals))
                || inputs
                    .iter()
                    .any(|i| expr_has_unsafe_ssa_pattern(i, allow_static_locals))
        },
    }
}

/// 未被引用的 `static` 数据对象的跨函数 DCE。
///
/// 为什么必须有：「配置开关关掉后整条数据链失去引用」在内核里是常态，而 gcc 从不
/// 发射无人引用的 static 数据。实测现场 `drivers/md/dm.c`：`dm_dax_ops` 只由
/// `alloc_dax(md, &dm_dax_ops)` 引用，而 `CONFIG_DAX=n` 时 `alloc_dax` 是忽略参数的
/// static inline 桩 ⇒ gcc 把 `dm_dax_ops` 连同它初始化器引用的三个 static 函数
/// （`dm_dax_direct_access`/`zero_page_range`/`recovery_write`）一起删。dcc 保留了这个
/// 对象，三个函数随之保活，函数体里的 `dax_get_private(...)` 就成为链接期的未定义
/// 引用（`CONFIG_DAX=n` 时全树无定义）。
///
/// 判据只删「本文件内定义、`static`、且名字在任何保留实体里都没出现过」的对象；
/// 保守方向一律选择留：
///   * 非 static / `extern`（可能有外部引用）;
///   * `used`/`retain`（**`section` 本身不是保留理由**：gcc/clang 对无人引用的
///     static 数据照样删除，哪怕写了 `__section(...)`；内核里靠 `__used` 保活的
///     `__initcall`/内置 `__earlycon_table` 表项走的是上一条，不依赖 section）；
///   * `alias_name`/`copy_fn`（符号别名的目标）；
///   * 任何 asm 文本里点名过的名字（与函数 DCE 共用 `collect_asm_names`）。
///
/// 引用集从**所有**实体上收（函数体、变量初始化器、文件级 asm 操作数）。只从活实体
/// 上收才能删得干净，但那要函数 DCE 先跑一轮；本轮取「全收」的保守口径：最多是
/// 「只被另一个待删 static 引用的对象也留下」，不会多删。
fn cross_variable_dce(module: &mut Module) {
    let prog = module.source_mut();
    let mut referenced: HashSet<String> = collect_asm_names(prog);
    let collect = |e: &Expr, out: &mut HashSet<String>| {
        if let Expr::Ident { name, .. } = e {
            out.insert(name.name.to_string());
        }
    };
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                if let Some(b) = &f.body {
                    walk_block_ref(b, &mut |e| collect(e, &mut referenced));
                    // `__cleanup__(fn)` 的回调名挂在声明上，表达式遍历看不见；
                    // codegen 会为它发一条 `call fn`（见 collect_cleanup_fn_names）。
                    collect_cleanup_fn_names(b, &mut referenced);
                    // VLA 维度表达式不在语句树上（住在 `Type::Array(_, Var(e))`），
                    // `walk_block_ref` 看不见。只被 VLA 维度引用的 `static` 变量
                    // 因此会被判成死定义删掉，而发射期仍要读它 ⇒ 退化成读一个
                    // 从未写入的帧槽（实测 `subscript_valid_shapes.c` 的
                    // `static int n` + `int vla[n]`：-O2 下 VLA 长度读到垃圾，
                    // `sub rsp` 偏出 64MB，rc=139）。
                    collect_vla_dim_names_items(&b.items, &mut referenced);
                }
            },
            Decl::Var(v) => {
                // 变量别名的「引用」在符号层（`.set 别名, 目标`），表达式遍历看不见：
                // 目标必须当根，否则别名指向一块被删掉的存储（tree-ssa/ssa-fre-42）。
                if let Some(target) = &v.alias_name {
                    referenced.insert(target.clone());
                }
                if let Some(init) = &v.init {
                    walk_expr_ref(init, &mut |e| collect(e, &mut referenced));
                }
            },
            Decl::GlobalAsm {
                outputs, inputs, ..
            } => {
                for e in outputs.iter().chain(inputs.iter()) {
                    walk_expr_ref(e, &mut |e| collect(e, &mut referenced));
                }
            },
            _ => {},
        }
    }
    prog.decls.retain(|d| match d {
        Decl::Var(v) => {
            if !v.is_static || v.is_extern {
                return true;
            }
            if v.is_used_attr
                || v.is_retain
                || v.alias_name.is_some()
                || v.copy_fn.is_some()
                || v.asm_label.is_some()
                || v.is_weak
            {
                return true;
            }
            referenced.contains(v.name.name.as_str())
        },
        _ => true,
    });
}

pub(crate) fn cross_function_dce(module: &mut Module) {
    let prog = module.source_mut();
    // **文件里任何 asm 文本提到的名字都当根**（函数体内的 + 文件级 `asm(...)`）。
    // `collect_func_refs` 只走 AST 操作数，不看 `asm_str`；不补这一条，被删的函数
    // 会变成链接期的 `undefined reference`，比不删更坏。这里复用同一个取词器
    // [`collect_asm_names`]（与内联表用的是同一份判据，不另升一套）。
    let asm_names = collect_asm_names(prog);
    let mut funcs: Vec<FuncDecl> = Vec::new();
    let mut others: Vec<Decl> = Vec::new();
    let mut extra_roots = Vec::new();
    for d in prog.decls.drain(..) {
        match d {
            Decl::Func(f) => {
                // `__attribute__((copy(fn)))` 在产物里是 `.set 别名, 目标`；目标必须当根，
                // 否则它因「没人直接调用」被 DCE 吃掉，剩下一条指向上定义已消失的
                // `.set` —— 链接期只报 `undefined reference to 别名`，完全看不出真正被
                // 删的是谁。实测（-O0 对、-O2/-O3 链接失败）：
                //     static int _internal_impl(int a,int b){return a+b;}
                //     int public_api(int,int) __attribute__((copy("_internal_impl")));
                if let Some(target) = f.alias_name.clone() {
                    extra_roots.push(target);
                }
                funcs.push(*f);
            },
            Decl::Var(v) => {
                if let Some(init) = &v.init {
                    collect_global_func_roots(init, &mut extra_roots);
                }
                others.push(Decl::Var(v));
            },
            Decl::GlobalAsm {
                ref outputs,
                ref inputs,
                ..
            } => {
                for e in outputs.iter().chain(inputs.iter()) {
                    collect_global_func_roots(e, &mut extra_roots);
                }
                others.push(d);
            },
            other => others.push(other),
        }
    }
    for name in asm_names {
        extra_roots.push(name);
    }
    crate::ssa::passes::cross_function_dce_with_roots(&mut funcs, true, &extra_roots);
    let mut all: Vec<Decl> = others;
    for f in funcs {
        all.push(Decl::Func(Box::new(f)));
    }
    prog.decls = all;
}

/// Static initialisers name real functions; keep them as DCE roots.
///
/// The `addr_of` dimension matters for D366: the C++ front end builds
/// `AddrOf { e: Ident { ty: Ptr(Void) }, .. }` for `.init_array`, so the
/// old `Ident { ty: Func(..) }` test missed it and DCE removed the
/// synthetic init function at `-O2`. An identifier under `AddrOf` is
/// always a reference; a bare identifier still needs a function type.
/// 「定义即内联体」：`static inline` / `__always_inline`，**以及**非 static 的 `inline`。
///
/// 非 static 那一条不是猜的：内核在 `include/linux/compiler_types.h` 里把 `inline`
/// 重定义成 `inline __gnu_inline __inline_maybe_unused notrace`，而 `__gnu_inline__`
/// 语义（GCC 手册 Common Function Attributes）就是「**只用于内联，绝不发射
/// 独立副本**」——无论 static 与否。内核 `__FORTIFY_INLINE` 正是
/// `extern __always_inline __gnu_inline …`（`include/linux/fortify-string.h:9`），
/// 以前把它归成「发射 weak 副本」，每个 TU 都带一份 `strnlen`/`strcpy`/`memcpy`
/// 外带体，体里 `__builtin_object_size()` 折不出去 ⇒ 留下 `__fortify_panic`
/// 引用。vdso 是 `-nostdinc` 且没有内核符号，于是
/// `ld: undefined reference to __fortify_panic` 直接挡在 vDSO 链接上。
fn is_inline_only_def(f: &crate::ast::FuncDecl) -> bool {
    (f.is_inline || f.is_always_inline) && !f.is_weak
}

/// 这个定义是否属于「不发射独立副本」的 `inline` 定义。
///
/// 与 [`is_inline_only_def`] 的区别：后者回答「能不能内联」（非 static 的
/// `inline` 也可以）；这里回答「没有 out-of-line 引用时能不能把定义删掉」。
/// C 的规则是：非 static 的 `inline` 定义只有在本 TU 里同时存在一个非
/// inline 声明时才提供外部定义（GCC 实测如此），否则它只是内联定义。
fn is_droppable_inline_def(f: &crate::ast::FuncDecl, extern_decl_names: &HashSet<String>) -> bool {
    if f.is_weak || !(f.is_inline || f.is_always_inline) {
        return false;
    }
    if f.is_static {
        return true;
    }
    // `extern` 的 `__always_inline` 就是 FORTIFY 的 `__FORTIFY_INLINE`
    // （`extern __always_inline __gnu_inline`，`include/linux/fortify-string.h:9`）：
    // `__gnu_inline` 让 GCC 只内联、绝不发射独立副本。
    if f.is_always_inline && f.is_extern {
        return true;
    }
    // 其余非 static 的 `__always_inline` 与普通 `inline` 同规则：带 extern 关键字，
    // 或本 TU 里有非 inline 原型/定义时，它就是外部定义，必须发射。
    // 内核那一族 `__always_inline` 正是靠头里的原型换来符号：
    // `mm/page_alloc.c` 的 `get_pfnblock_migratetype`（`include/linux/pageblock-flags.h`）、
    // `arch/x86/kernel/tsc.c` 的 `cyc2ns_read_begin/end`（`arch/x86/include/asm/timer.h`）、
    // `kernel/entry/common.c` 的 `exit_to_user_mode_loop`（`include/linux/irq-entry-common.h`）、
    // `arch/x86/kernel/traps.c` 的 `is_valid_bugaddr`（`include/linux/bug.h`）。
    // 以前这里对**所有**非 static `__always_inline` 无条件 `return true`，它们的副本
    // 全被删 ⇒ 别的 TU 的外部调用在 vmlinux 链接期变成 undefined reference。
    !(f.is_extern || extern_decl_names.contains(f.name.name.as_str()))
}

/// 收集函数体里「按名引用」的一切实体：表达式标识符（含 `AddrOf`/`InitList`/
/// vtable 槽/内联 asm 的 outputs+inputs）与局部声明上的 `__cleanup__` 回调名。
///
/// 抽成小函数是为了让 C 的 `drop_unused_static_inline_defs` 与 C++ 的
/// [`drop_unused_cxx_vague_defs`] 用同一份引用采集；行为与原先内联在 C 路径里的
/// 三行完全一致（`walk_block_ref` + `collect_cleanup_fn_names`）。
fn collect_body_refs(b: &Block, out: &mut HashSet<String>) {
    walk_block_ref(b, &mut |e| {
        if let Expr::Ident { name, .. } = e {
            out.insert(name.name.to_string());
        }
    });
    collect_cleanup_fn_names(b, out);
    // VLA 维度表达式住在 `Type::Array(_, ArraySize::Var(e))` 里，`walk_block_ref`
    // 只走语句/表达式树，看不到它。漏掉这一支时「只被 VLA 维度引用的名字」会被
    // 下面的 DCE 判成无人引用：函数被删 ⇒ 链接期 undefined reference；`static`
    // 变量被删 ⇒ 发射期退回「懒注册的帧槽」，读一个从未写入的槽。实测
    // `tests/fixtures/c/subscript_valid_shapes.c` 的 `static int n` + `int vla[n]`
    // 在 -O2 下就是这样：`n` 被 DCE 掉，VLA 长度读到垃圾，`sub rsp` 直接把栈
    // 拉到 64MB 外（rc=139）。
    collect_vla_dim_names_items(&b.items, out);
}

/// 丢弃「无人引用」的 `static inline` 函数定义。
///
/// GCC 对 `static` + `inline` 的语义是「定义即内联体」：没有任何 out-of-line
/// 引用（调用点全部被内联展开、地址没被取、asm 文本没点名）时**不发射**独立
/// 副本 —— `-O0` 实测同样如此（未使用的普通 `static` 会发射，`static inline`
/// 不会：`nm` 里前者有 `t`、后者一个符号都没有）。
///
/// dcc 的 `cross_function_dce` 只在 `level >= 2` 跑，`-O0`/`-O1` 于是把副本
/// 照样发射；而副本体里的 `"i"(形参)`（内核 `__always_inline` 的
/// `arch_static_branch` 这类）离开调用点的常量实参根本折不出立即数 ⇒ 整个 TU
/// 硬错误。实测默认档位：analyzer/torture/asm-x86-linux-cpuid-paravirt-2.c、
/// asm-x86-linux-wfx_get_ps_timeout-full.c。
///
/// 判据刻意保守：从**所有**实体上收名字（函数体、全局初始化器、文件级 asm、
/// asm 文本），只删「除自己体里的引用外没人提到」的 `static inline` 定义。
/// 自引用（递归）是唯一放不下的形状：那点保守只会多留一份体，不会误删。
fn drop_unused_static_inline_defs(module: &mut Module) {
    let prog = module.source_mut();
    // 非 static 的 `inline` 定义在 C 里是**内联定义**，只有当本 TU 里还有
    // 一个非 inline 的声明（原型或定义）时，它才同时提供外部定义，GCC 会
    // 发射这个符号。内核里 `fs/freevxfs/vxfs_subr.c` 的
    // `inline void vxfs_put_page(...)`（原型在 vxfs_extern.h）、
    // `fs/smb/server/misc.c` 的 `inline u64 ksmbd_UnixTimeToNT(...)`
    // （原型在 misc.h）都靠这条规则给别的 TU 提供符号。
    // `extern __always_inline`（FORTIFY 的 `__FORTIFY_INLINE`）例外：GCC
    // 不发射它的副本，所以仍按「定义即内联体」丢弃。
    let extern_decl_names: HashSet<String> = prog
        .decls
        .iter()
        .filter_map(|d| match d {
            Decl::Func(f) if !f.is_static && !f.is_inline && !f.is_always_inline => {
                Some(f.name.name.to_string())
            },
            _ => None,
        })
        .collect();
    // 一次建引用计数 + 待删队列（对应 GCC 的 IPA remove symbols 可达性分析）。
    // 旧实现每删一轮就把全 TU 重扫一遍（所有函数体、全局初始化器、文件级 asm），
    // 链式删除时是 O(轮数 × TU)；这里只扫一遍，删除时按「出边」减计数。
    //
    // 计数口径与旧实现逐字一致：根（非候选实体）与候选定义体里的按名引用都算一次，
    // 候选被删时把它出边上的名字各减一；计数归零的候选进队列。自引用/环因此仍然
    // 保留（与旧实现「递归是唯一放不下的形状」同一保守度）。
    let mut refcount: HashMap<String, u32> = HashMap::new();
    // 每个候选定义的出边（它按名引用到的名字）；非候选为 `None` —— 它的引用是根，永不减。
    let mut edges: Vec<Option<HashSet<String>>> = Vec::with_capacity(prog.decls.len());
    // 名字 → 同名候选定义的下标（同名声明/定义并列时一起删）。
    let mut candidates: HashMap<String, Vec<usize>> = HashMap::new();
    let collect = |e: &Expr, out: &mut HashSet<String>| {
        if let Expr::Ident { name, .. } = e {
            out.insert(name.name.to_string());
        }
    };
    for (idx, d) in prog.decls.iter().enumerate() {
        let mut out: HashSet<String> = HashSet::new();
        let droppable = match d {
            Decl::Func(f) => {
                // alias/ifunc/copy 的目标是按**名字**引用的，asm 文本取词器看不见。
                if let Some(t) = &f.alias_name {
                    out.insert(t.clone());
                }
                if let Some(t) = &f.ifunc_resolver {
                    out.insert(t.clone());
                }
                if let Some(b) = &f.body {
                    walk_block_ref(b, &mut |e| collect(e, &mut out));
                    // `__cleanup__(fn)` 的回调名只挂在局部变量声明上，表达式遍历看不见；
                    // 漏掉它就会把「只被 cleanup 用到」的 static inline 定义删掉，而
                    // codegen 照样发 `call fn` ⇒ 链接期 undefined reference。
                    collect_cleanup_fn_names(b, &mut out);
                    // 同理：`int a[f()]` 的调用住在 VLA 维度表达式里，语句树
                    // 遍历看不见；漏了会把只在这一处被调用的 static inline 删掉。
                    collect_vla_dim_names_items(&b.items, &mut out);
                    // 函数体里的内联 asm 文本可能点名本 TU 的 static 函数。
                    asm_names_in_block(b, &mut out);
                }
                // 硬根（used/retain/ctor/dtor/非 inline 的 section/alias/ifunc/…）
                // 与 weak 一律保留：链接期还有别人可能引用它们。
                f.body.is_some()
                    && !f.is_weak
                    && !crate::ssa::passes::is_dce_root_hard(f)
                    && is_droppable_inline_def(f, &extern_decl_names)
            },
            Decl::Var(v) => {
                if let Some(init) = &v.init {
                    walk_expr_ref(init, &mut |e| collect(e, &mut out));
                }
                false
            },
            Decl::GlobalAsm {
                asm_str,
                outputs,
                inputs,
                ..
            } => {
                // 文件级 `asm(...)` 里的符号引用同样是「有人用」的证据。
                push_asm_idents(asm_str, &mut out);
                for e in outputs.iter().chain(inputs.iter()) {
                    walk_expr_ref(e, &mut |e| collect(e, &mut out));
                }
                false
            },
            _ => false,
        };
        for n in &out {
            *refcount.entry(n.clone()).or_insert(0) += 1;
        }
        if droppable {
            if let Decl::Func(f) = d {
                candidates
                    .entry(f.name.name.to_string())
                    .or_default()
                    .push(idx);
            }
            edges.push(Some(out));
        } else {
            edges.push(None);
        }
    }
    // 待删队列：初值即「没人引用」的候选。
    let mut dropped = vec![false; prog.decls.len()];
    let mut queue: Vec<String> = candidates
        .keys()
        .filter(|n| refcount.get(*n).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    // 死 inline 链靠「删一个 → 减它的出边 → 归零的再进队列」推进，与旧实现逐轮
    // retain 到不动点是同一个不动点，但只扫一遍全 TU。
    while let Some(name) = queue.pop() {
        let Some(idxs) = candidates.get(&name) else {
            continue;
        };
        if idxs.iter().all(|&i| dropped[i]) {
            continue;
        }
        for &i in idxs {
            if dropped[i] {
                continue;
            }
            dropped[i] = true;
            let Some(out) = edges[i].as_ref() else {
                continue;
            };
            for n in out {
                let Some(c) = refcount.get_mut(n) else {
                    continue;
                };
                if *c == 0 {
                    continue;
                }
                *c -= 1;
                if *c == 0 && candidates.contains_key(n) {
                    queue.push(n.clone());
                }
            }
        }
    }
    if dropped.iter().any(|&d| d) {
        let mut i = 0usize;
        prog.decls.retain(|_| {
            let keep = !dropped[i];
            i += 1;
            keep
        });
    }
}

/// C++ native 专用：丢弃**不可达**的 vague（weak）函数定义。
///
/// C++ 的 `inline` / 模板实例 / 类体内定义在 native 侧统一由
/// `CxxLinkage::Vague` => `is_weak` 表达；C 的
/// [`drop_unused_static_inline_defs`] 只看 `is_inline` 位，并且对 `is_weak`
/// 一律放行，于是头文件里每个 inline 定义都在每个 TU 发一份 `W`
/// （`diagnostic-spec.o` 实测 2988 个定义，宿主只有 14 个）。
///
/// 只由 `driver::emit_native_program` 在这条 C++ 路径上调用，**不进入**
/// `optimize()`，C 路径行为逐字不变。候选 = 有体 + `is_weak` + 非 `static`
/// + 非 `is_inline`（C++ native 没有别的 weak 来源）。
///
/// 保守性：从硬根（`is_dce_root_hard` 的 main/used/retain/ctor/dtor/alias/
/// ifunc、所有全局初始化器、文件级 asm、`__cleanup__` 回调）出发，只沿
/// **候选函数体里按名引用**做闭包；非候选（含所有无体声明）无条件保留，
/// 它们体里的引用同样是根。递归/自引用安全，漏删只会多留一份体。
pub fn drop_unused_cxx_vague_defs(module: &mut Module) {
    let prog = module.source_mut();
    // 候选 = 本 TU 私有定义（内部链接 `static`）或模糊链接（`inline`/模板实例）。
    // 内部链接的未引用定义同样必须丢：GCC 头里的 `static inline` 助手
    // （如 `build/gcc/tm-preds.h` 的 `lookup_constraint`）在 -O0 下会被
    // 无条件发射成局部 `t`，其体内引用的后端符号（`lookup_constraint_1` 等）
    // 于是留在重定位表里，链接期成为 undefined —— 宿主用 -O2 把这些助手内联
    // 掉了才看不到。删掉不可达的定义既不改语义（内部链接无外部引用），
    // 也与 GCC 的「未使用 inline 不发副本」一致。
    let is_candidate =
        |f: &FuncDecl| f.body.is_some() && (f.is_weak || f.is_static) && !f.is_inline;
    // 名字 => decl 下标 (只收候选)。`candidate_index` 供「按名字问是否存在」;
    // 可达性必须用 `candidate_all`: dcc 的 native 侧「同一链接名只发一条」是
    // **输出**口径, AST 里仍可能留有多条同名 FuncDecl (懒重放的已知缺陷,
    // diagnostic-path.o 单个符号 38 条), 而且各条的体**不一定相同**。
    // 只扫最后一条会漏掉别的副本体里的引用 —— 实测
    // `diagnostic-format-sarif.cc` 的 `diagnostic_text_output_format`
    // 构造函数: 写 `&_ZTV29diagnostic_text_output_format` 的那一条不是最后
    // 一条, vtable 因此被判「无人引用」裁掉, 而构造函数保留 ⇒ vptr 写成
    // 未声明符号的局部临时地址, xgcc 启动即 SIGSEGV。
    let mut candidate_index: HashMap<String, usize> = prog
        .decls
        .iter()
        .enumerate()
        .filter_map(|(i, d)| match d {
            Decl::Func(f) if is_candidate(f) => Some((f.name.name.to_string(), i)),
            _ => None,
        })
        .collect();
    let mut candidate_all: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, d) in prog.decls.iter().enumerate() {
        if let Decl::Func(f) = d {
            if is_candidate(f) {
                candidate_all
                    .entry(f.name.name.to_string())
                    .or_default()
                    .push(i);
            }
        }
    }
    if candidate_index.is_empty() {
        return;
    }

    let mut roots: HashSet<String> = collect_asm_names(prog);
    let add_expr_refs = |e: &Expr, out: &mut HashSet<String>| {
        walk_expr_ref(e, &mut |x| {
            if let Expr::Ident { name, .. } = x {
                out.insert(name.name.to_string());
            }
        });
    };
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                // alias/ifunc 的目标按名字引用，asm 文本取词器看不见。
                if let Some(t) = &f.alias_name {
                    roots.insert(t.clone());
                }
                if let Some(t) = &f.ifunc_resolver {
                    roots.insert(t.clone());
                }
                if crate::ssa::passes::is_dce_root_hard(f) {
                    roots.insert(f.name.name.to_string());
                }
                // 非候选一定保留 => 它体里引用的候选也就是根。
                if !is_candidate(f) {
                    if let Some(b) = &f.body {
                        collect_body_refs(b, &mut roots);
                    }
                }
            },
            Decl::Var(v) => {
                // ABI 数据 (`_ZTV` / `_ZTI` / `_ZTS`) 的初值引用**暂不作为根**:
                // dcc 的保守策略是「见到多态类体就发一份 weak vtable/typeinfo」,
                // 这些数据本身可能整份无人引用。若把它们的初值也当根, 弱定义里
                // 指向 vfunc / typeinfo 的槽位会把「本该丢弃的类」的符号拖进链接
                // (实测 `gcc-urlifier.o` 的 `_ZTV18attribute_urlifier` 槽位引用
                // `attribute_urlifier::get_url_for_quoted_text`, 定义在另一个
                // 不进 driver 链接的 TU; 真实 g++ 在这里根本不发 vtable)。
                // 它们是否保留由下面的不动点按「被保留代码是否引用」决定。
                if !is_cxx_abi_data_name(&v.name.name) {
                    if let Some(init) = &v.init {
                        add_expr_refs(init, &mut roots);
                    }
                }
            },
            Decl::GlobalAsm {
                outputs, inputs, ..
            } => {
                for e in outputs.iter().chain(inputs.iter()) {
                    add_expr_refs(e, &mut roots);
                }
            },
            _ => {},
        }
    }

    // ABI 构造/析构变体（C1/C2、D1/D2）在**同一签名**内必须成套存在：g++ 在定义
    // 可见时会同时发 `ctor_base` 与 `ctor_complete`。但只按「类」成组会把同一类
    // 其它签名的未使用 ctor 也留下（`dump_location_t_ctor_complete_PKCgimple…`
    // 会拖进 `dump_user_location_t` 的 extern ctor → 链接期 undefined）。因此
    // 分组键 = 变体标记之前 + 之后（= 类名 + 形参签名），只有**该签名**的某一个
    // 变体出现在根集合里时，才保留它的兄弟变体。
    let variant_key = |name: &str| -> Option<String> {
        for tok in [
            "_ctor_complete",
            "_ctor_base",
            "_dtor_complete",
            "_dtor_base",
        ] {
            if let Some(pos) = name.rfind(tok) {
                return Some(format!("{}{}", &name[..pos], &name[pos + tok.len()..]));
            }
        }
        None
    };
    let mut used_variant_keys: HashSet<String> = HashSet::new();
    for r in &roots {
        if let Some(k) = variant_key(r) {
            used_variant_keys.insert(k);
        }
    }
    candidate_index.retain(|name, _| {
        !matches!(
            variant_key(name),
            Some(k) if used_variant_keys.contains(&k)
        )
    });
    candidate_all.retain(|name, _| {
        !matches!(
            variant_key(name),
            Some(k) if used_variant_keys.contains(&k)
        )
    });
    // 被强制保留的变体不再是候选 ⇒ 它们体里的引用也要升为根。
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if matches!(
                variant_key(&f.name.name),
                Some(k) if used_variant_keys.contains(&k)
            ) {
                if let Some(b) = &f.body {
                    collect_body_refs(b, &mut roots);
                }
            }
        }
    }

    // 不动点：可达候选体里按名引用的其它候选。
    //
    // 写成局部闭包是为了在下面「ABI 数据判定」之后用**补过根的种子**重算一次
    // (vtable 的槽位引用析构/实现函数; 只有被保留的 vtable 才把它们带成根)。
    let compute_keep = |seed: &HashSet<String>,
                        candidate_all: &HashMap<String, Vec<usize>>,
                        prog: &crate::ast::Program|
     -> HashSet<String> {
        let mut keep: HashSet<String> = HashSet::new();
        let mut queue: Vec<String> = Vec::new();
        for name in seed {
            if candidate_all.contains_key(name) && keep.insert(name.clone()) {
                queue.push(name.clone());
            }
        }
        let mut cursor = 0usize;
        while cursor < queue.len() {
            let name = queue[cursor].clone();
            cursor += 1;
            let Some(idxs) = candidate_all.get(&name) else {
                continue;
            };
            // 同名多条声明 (重复副本) 的**每一个**体都算: 只要其中一条体
            // 引用了某个候选, 那条候选就是可达的 —— 被裁掉的副本不会进产物,
            // 但留下来的副本可能是任何一条 (native 按第一条有体的发), 少扫
            // 一条就少一条引用 (见上面 `candidate_all` 的说明)。
            for &idx in idxs {
                let Decl::Func(f) = &prog.decls[idx] else {
                    continue;
                };
                let Some(body) = &f.body else {
                    continue;
                };
                let mut refs = HashSet::new();
                collect_body_refs(body, &mut refs);
                for r in refs {
                    if candidate_all.contains_key(&r) && keep.insert(r.clone()) {
                        queue.push(r);
                    }
                }
            }
        }
        keep
    };
    let mut keep = compute_keep(&roots, &candidate_all, prog);

    // ABI 数据 (`_ZTV` / `_ZTI` / `_ZTS`) 只保留「被最终保留的代码/数据按名引用」的
    // 那些, 并沿它们初值里的引用做闭包 (vtable → typeinfo → 名字串)。dcc 的
    // vtable/typeinfo 是「每个多态类、每个 TU 各一份 weak 定义」, 但**不构造对象、
    // 不做虚调用**的 TU 里那一份完全没人引用; 留着它就把槽位里的 vfunc 变成
    // 链接期未解析符号 (真实 g++ 按 key-function 规则根本不发这份 vtable)。
    // 判定用**名字**: 代码里的 `&_ZTV…` / `_ZTI…` 引用就是保留依据。
    //
    // 两件事必须**迭代到不动点**, 不能各做一遍:
    //   1) `live` 只扫当前 `keep` 的体;
    //   2) 保下来的 ABI 数据把槽位里的 vfunc 升为新根, 让 `keep` 变大 —— 而
    //      新进来的函数体又可能引用**更多** ABI 数据。
    // 只做一遍时, 第二轮才被保下来的构造函数体里的 `&_ZTV…` 不再参与判定:
    // 实测 `diagnostic-format-sarif.o` 的 `diagnostic_text_output_format`
    // 构造函数 (`..._ctor_complete_...`) 由 vtable 槽位引的 vfunc 链带进 keep,
    // 它的 `&_ZTV29diagnostic_text_output_format` 却晚了一步 ⇒ vtable 被裁,
    // 而构造函数留下, vptr 写成未声明符号的局部临时地址, xgcc 启动 SIGSEGV。
    let mut abi_keep: HashSet<String> = HashSet::new();
    loop {
        let mut live: HashSet<String> = roots.clone();
        for name in &keep {
            let Some(idxs) = candidate_all.get(name) else {
                continue;
            };
            for &idx in idxs {
                let Decl::Func(f) = &prog.decls[idx] else {
                    continue;
                };
                if let Some(b) = &f.body {
                    collect_body_refs(b, &mut live);
                }
            }
        }
        let before_abi = abi_keep.len();
        loop {
            let mut changed = false;
            for d in prog.decls.iter() {
                let Decl::Var(v) = d else { continue };
                if !is_cxx_abi_data_name(&v.name.name) || abi_keep.contains(v.name.name.as_str()) {
                    continue;
                }
                if !live.contains(v.name.name.as_str()) {
                    continue;
                }
                abi_keep.insert(v.name.name.to_string());
                if let Some(init) = &v.init {
                    add_expr_refs(init, &mut live);
                }
                changed = true;
            }
            if !changed {
                break;
            }
        }
        // 被保留的 vtable 槽位引用了实现函数 (析构 / vfunc / thunk) —— 它们同样是根。
        let mut seed = roots.clone();
        for d in prog.decls.iter() {
            let Decl::Var(v) = d else { continue };
            if abi_keep.contains(v.name.name.as_str()) {
                if let Some(init) = &v.init {
                    add_expr_refs(init, &mut seed);
                }
            }
        }
        let new_keep = compute_keep(&seed, &candidate_all, prog);
        if new_keep == keep && abi_keep.len() == before_abi {
            break;
        }
        keep = new_keep;
    }

    prog.decls.retain(|d| match d {
        Decl::Func(f) => {
            !is_candidate(f)
                || keep.contains(f.name.name.as_str())
                || matches!(
                    variant_key(&f.name.name),
                    Some(k) if used_variant_keys.contains(&k)
                )
        },
        // 未命中的 weak vtable/typeinfo 整份丢弃; 其它数据 (普通全局/静态对象)
        // 一律保留。
        Decl::Var(v) => {
            !is_cxx_abi_data_name(&v.name.name) || abi_keep.contains(v.name.name.as_str())
        },
        _ => true,
    });
}

/// 本 TU 里由 native 发射的 C++ ABI 弱数据符号 (vtable / typeinfo / 名字串)。
///
/// `weak_static_var` 只服务这三族 (`_ZTV…` / `_ZTI…` / `_ZTS…`), 用户声明不会
/// 以这三个前缀命名。
fn is_cxx_abi_data_name(name: &str) -> bool {
    name.starts_with("_ZTV") || name.starts_with("_ZTI") || name.starts_with("_ZTS")
}

fn collect_global_func_roots(expr: &Expr, out: &mut Vec<String>) {
    collect_global_func_roots_at(expr, out, false);
}

fn collect_global_func_roots_at(expr: &Expr, out: &mut Vec<String>, addr_of: bool) {
    use crate::ast::Type::Func;
    match expr {
        Expr::Ident { name, ty, .. } => {
            if addr_of || matches!(ty, Func(_, _)) {
                out.push(name.name.to_string());
            }
        },
        Expr::AddrOf { e, .. } => collect_global_func_roots_at(e, out, true),
        Expr::Cast { e, .. }
        | Expr::Unary { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_global_func_roots_at(e, out, addr_of),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_global_func_roots_at(l, out, addr_of);
            collect_global_func_roots_at(r, out, addr_of);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_global_func_roots_at(cond, out, addr_of);
            collect_global_func_roots_at(then_, out, addr_of);
            collect_global_func_roots_at(else_, out, addr_of);
        },
        Expr::Index { arr, idx, .. } => {
            collect_global_func_roots_at(arr, out, addr_of);
            collect_global_func_roots_at(idx, out, addr_of);
        },
        Expr::Member { expr, .. } => collect_global_func_roots_at(expr, out, addr_of),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for init in inits {
                match init {
                    crate::ast::InitItem::Expr(e) => collect_global_func_roots_at(e, out, addr_of),
                    crate::ast::InitItem::Designated { value, .. } => {
                        collect_global_func_roots_at(value, out, addr_of)
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                collect_global_func_roots_at(e, out, addr_of);
            }
        },
        _ => {},
    }
}

fn fold_constants(module: &mut Module) {
    let prog = module.source_mut();
    // FENV_ACCESS ON 时浮点运算依赖运行时舍入模式, 编译期折叠会改变语义
    // (C99 F.8): 折叠器跳过浮点二元运算折叠.
    let fenv_access = prog.fenv_access;
    fold_program(prog, fenv_access);
}

fn fold_program(prog: &mut Program, fenv_access: bool) {
    crate::optimize::par::par_for_decls(&mut prog.decls, |decl| {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                fold_block(&mut body.items, fenv_access);
            }
        }
    });
}

fn fold_block(items: &mut [BlockItem], fenv_access: bool) {
    for item in items.iter_mut() {
        match item {
            BlockItem::Stmt(s) => fold_stmt(s, fenv_access),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    fold_expr_mut(init, fenv_access);
                }
            },
            _ => {},
        }
    }
}

fn fold_stmt(s: &mut Stmt, fenv_access: bool) {
    match s {
        // 标签包着的语句是一等公民：内联展开器会把整个 callee 体再套一层
        // `__inlN__l__inlN__end:` 标签（`rewrite_returns_to_dest` 的出口），
        // 以前 `_ => {}` 把它整棵子树一起跳过，于是标签里的三元/常量分支
        // 一个都不折。实测 `kernel/sched/build_utility.c` 的 `__wait_on_bit`：
        // `fold_constants` 只折了另外两份副本，标签里那份留到 codegen ⇒ E0311。
        Stmt::Label { stmt, .. } => fold_stmt(stmt, fenv_access),
        // 选择子与每个 case 体：`fold_stmt` 以前完全不进 `switch`（同理，`_ => {}`）。
        // 只折子节点，不在这里选臂（选臂是 `fold_branches_stmt` 的活）。
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            fold_expr_mut(expr, fenv_access);
            fold_block(prelude, fenv_access);
            for c in cases.iter_mut() {
                if let Some(v) = &mut c.val {
                    fold_expr_mut(v, fenv_access);
                }
                if let Some(v) = &mut c.range_end {
                    fold_expr_mut(v, fenv_access);
                }
                fold_block(&mut c.body.items, fenv_access);
            }
        },
        // asm goto 的输入操作数里就坐着 `"i"(常量表达式)`。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                inputs, outputs, ..
            } = &mut **data;
            for e in inputs.iter_mut().chain(outputs.iter_mut()) {
                fold_expr_mut(e, fenv_access);
            }
        },
        Stmt::GotoIndirect { expr, .. } => {
            fold_expr_mut(expr, fenv_access);
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            fold_expr_mut(cond, fenv_access);
            fold_stmt(then_, fenv_access);
            if let Some(e) = else_ {
                fold_stmt(e, fenv_access);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            fold_expr_mut(cond, fenv_access);
            fold_stmt(body, fenv_access);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(c) = cond {
                fold_expr_mut(c, fenv_access);
            }
            if let Some(st) = step {
                fold_expr_mut(st, fenv_access);
            }
            if let Some(i) = init {
                fold_stmt(i, fenv_access);
            }
            fold_stmt(body, fenv_access);
        },
        Stmt::Return { val: Some(e), .. } => {
            fold_expr_mut(e, fenv_access);
        },
        Stmt::Expr { e, .. } => fold_expr_mut(e, fenv_access),
        Stmt::Block { b, .. } => fold_block(&mut b.items, fenv_access),
        Stmt::Invoke { call, .. } => fold_stmt(call, fenv_access),
        _ => {},
    }
}

/// `fold_expr` 在初始化器里的臂：逐项就地折（按借用收，省一次整表 move/分配）。
fn fold_init_items(items: &mut [crate::ast::InitItem], fenv_access: bool) {
    for it in items.iter_mut() {
        match it {
            crate::ast::InitItem::Expr(x) => fold_expr_mut(x, fenv_access),
            crate::ast::InitItem::Designated { value, .. } => fold_expr_mut(value, fenv_access),
        }
    }
}

/// 只看「值」求常量，允许穿过**可丢的**逗号左操作数。
///
/// `Comma{l, r}` 的值只看 `r`；能否穿过去取决于 `l` 的求值能不能丢，判据只有一个出处：
/// [`crate::semantics::discarded_value_needs_code`]（volatile 读、调用、除法陷入、汇编
/// 都算「不能丢」）。这个函数只回答值，**不代表可以整条不发** —— 要不要保留 `l` 的求值
/// 由调用方按同一个判据决定。
fn const_eval_through_comma(e: &Expr) -> Option<i128> {
    // 0) 还挂着**未解析**的 `__builtin_constant_p` ⇒ 这条表达式此刻没有「值」。
    //    `const_eval` 对它是「实参此刻是不是字面量」，不是「这个局部已被证成常量」：
    //    `static int probe(int n) { return __builtin_constant_p(n); }` 在这里会被答成 0，
    //    而 `fold_const_return_calls` 拿这个 0 当替体就把所有 `probe(…)` 折成 0（实测
    //    `builtin_constant_p_of_inline_temp_still_true` 从 1 变 0）。真正的答案只能由
    //    `ipa_modref` 用 proven 局部表给（它跑在前面，折完这里就没有调用可问了）——
    //    与 [`expr_has_unresolved_constp`] 头注里 `arch/x86/.../amd.c` 那个 0 是同一条坑。
    if expr_has_unresolved_constp(e) {
        return None;
    }
    // 先过「不带可观察效果」这一关，理由有两层：
    //   ① `const_eval::eval_full` 对 `Expr::Assign` 走的是**宽松口径**（返回右值，
    //      副作用留给运行期）——那是给全局初始化器用的，在值语境里它不是常量：
    //      `(*p = 5) != 0` 会被算成常量 1，于是 `a != 0 || (*p = 5) != 0` 整式被吸成 1、
    //      赋值连同 store 一起消失（实测 lor_branch_order 夹具 v 停在 -1）。
    //   ② 逗号左操作数同样不能有副作用，而 `discarded_value_needs_code` 对 `Comma`
    //      两侧都递归，所以这一条就顺带把它盖住了。
    //
    // 第二个闸门只看「编译期折叠型内建」：`discarded_value_needs_code` 对**任何** `Call`
    // 都答「要代码」，于是 `__builtin_expect(0, 0)`（内核 `unlikely()` 展开）把整条
    // `&&` 的定值吸收拦下 —— 实测 `drivers/md/dm.c` 的
    // `static_branch_unlikely(&zoned_enabled) && unlikely(bdev_is_zoned(…))`
    // （`CONFIG_BLK_DEV_ZONED=n` 时右操作数是 0）折不掉，死臂里的 `dm_zone_endio()`
    // 留在产物里。`dropping_value_is_safe` 就是为这种「纯内建调用可以整条不发」
    // 准备的：它只放行 `const_eval` 能算出常量、且实参各自也安全的直接调用。
    if crate::semantics::discarded_value_needs_code(e)
        && !crate::semantics::dropping_value_is_safe(e)
    {
        return None;
    }
    if let Expr::Comma { r, .. } = e {
        return const_eval_through_comma(r);
    }
    const_eval::eval(e).ok()
}

/// `e` 在**不求值**「短路掉的那一侧」的前提下是否定值；答 `Some(v)` 时那个值就是运行期
/// 值，而且被跳过的部分在 C 语义里本来就不会被执行。
///
/// 与 [`const_eval_through_comma`] 的唯一区别就在这一句：后者先把整个表达式过一遍
/// `discarded_value_needs_code`（对 volatile 读一律答「要代码」），而短路侧里坐着的
/// volatile 读**不会真的发生**。内核现场（`kernel/sched/fair.c` 的
/// `is_rd_overutilized()`）：`return !sched_energy_enabled() || READ_ONCE(rd->overutilized);`
/// 里 `READ_ONCE` 展开的 `*(const volatile unsigned int *)&…` 就是这种「永不执行但
/// 类型带 volatile」的右操作数，按旧口径整条判不成常量。
///
/// 左操作数仍按最严口径（[`const_eval_through_comma`]）——它**总是**要被求值的，
/// 带副作用就必须留住。
fn const_value_short_circuit(e: &Expr) -> Option<i128> {
    match e {
        Expr::Binop {
            op: crate::ast::BinOp::OrOr,
            l,
            r,
            ..
        } => {
            if const_value_short_circuit(l)? != 0 {
                return Some(1);
            }
            Some((const_value_short_circuit(r)? != 0) as i128)
        },
        Expr::Binop {
            op: crate::ast::BinOp::AndAnd,
            l,
            r,
            ..
        } => {
            if const_value_short_circuit(l)? == 0 {
                return Some(0);
            }
            Some((const_value_short_circuit(r)? != 0) as i128)
        },
        // `?:` 同一条规则：没选中的那一支不求值（C11 6.5.15p4）。
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let c = const_value_short_circuit(cond)?;
            const_value_short_circuit(if c != 0 { then_ } else { else_ })
        },
        _ => const_eval_through_comma(e),
    }
}

/// `&&`/`||` 的「右操作数已定值」吸收：整式恒为 `v`，`l` 的求值按需保成逗号左操作数。
///
/// `l` 在 `&&`/`||` 里**总是**被求值（短路只发生在右操作数上），所以只有它确实不带可观察
/// 效果时才能整体丢掉；否则必须留成 `(l, v)` 这种形状，不能省成裸常量。
fn and_or_result(l: Expr, v: i128, span: Span, ty: crate::ast::Type) -> Expr {
    if crate::semantics::discarded_value_needs_code(&l) {
        Expr::Comma {
            l: Box::new(l),
            r: Box::new(Expr::Int {
                v,
                span: span.clone(),
                ty: ty.clone(),
            }),
            span,
            ty,
        }
    } else {
        Expr::Int { v, span, ty }
    }
}

/// 条件/选择子里是否还挂着**未解析**的 `__builtin_constant_p(...)` 调用。
///
/// 为什么要在折分支与三元之前问这一句：`ipa_modref`（-O2）会把函数体里每个
/// `__builtin_constant_p` 折成 `Int`，而它的答案靠「这个局部是否已证常量」的跨过程事实。
/// 在那之前，凡是用 `const_eval` 折条件的地方只能得到 0 —— `const_eval` 只答得了「实参
/// 此刻是不是字面量」，答不了「内联出来的临时量是不是已证常量」。把这个 0 当定论折下去
/// 就再也回不来：
///
///   实测 `arch/x86/kernel/cpu/mce/amd.c` 的 `min(u32, 0xFFF)`，`__types_ok` 依赖
///   `__is_nonneg(uy) = (__builtin_constant_p((long long)(uy) >= 0) && …)`；内联展开后
///   `prune_spliced_items` 立刻折分支，constp 被答成 0 ⇒ `!__types_ok` 判恒真 ⇒
///   `BUILD_BUG_ON_MSG` 里的 `if` 被换成**无条件** `__compiletime_assert_505()`，之后
///   `ipa_modref` 就算把 constp 证成 1 也无从改起（`if` 已经不在了）。
///   二阶夹具 `.work_tmp/minmax_typesok_twice.c`：gcc -O2 产物 0 条陷阱重定位，dcc 1 条；
///   同一 TU 里只出现一份时（`minmax_typesok.c`）反而是好的 —— 只有「内联拼接」那条路
///   会踩到它，这正是本条只挡「未解析」而不是「永远不折」的理由。
///
/// 判据不设开关：`ipa_modref` 之后函数体里已经没有 constp 调用，这条自动失效，
/// 所以「延后」不会把折叠永久丢掉。
fn expr_has_unresolved_constp(e: &Expr) -> bool {
    match e {
        Expr::Call { callee, args, .. } => {
            if matches!(callee.as_ref(), Expr::Ident { name, .. } if name.name == "__builtin_constant_p")
            {
                return true;
            }
            expr_has_unresolved_constp(callee) || args.iter().any(expr_has_unresolved_constp)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_has_unresolved_constp(l) || expr_has_unresolved_constp(r)
        },
        Expr::Unary { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => expr_has_unresolved_constp(e),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_unresolved_constp(cond)
                || expr_has_unresolved_constp(then_)
                || expr_has_unresolved_constp(else_)
        },
        Expr::Index { arr, idx, .. } => {
            expr_has_unresolved_constp(arr) || expr_has_unresolved_constp(idx)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => expr_has_unresolved_constp(x),
                InitItem::Designated { value, .. } => expr_has_unresolved_constp(value),
            })
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs.iter().any(expr_has_unresolved_constp)
                || inputs.iter().any(expr_has_unresolved_constp)
        },
        // 语句表达式：`min()/max()` 把整条 `BUILD_BUG_ON` 装在这里面，不能不看。
        Expr::StmtExpr { block, .. } => block.items.iter().any(item_has_unresolved_constp),
        _ => false,
    }
}
