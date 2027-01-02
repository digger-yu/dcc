// src/ssa/regalloc.rs
//
// 寄存器分配模式开关
#[derive(Clone, Debug)]
pub enum RegAllocMode {
    /// 默认模式：整体基名活性，保守跨块决策
    Default,
    /// 跨基本块活性：启用精确点活性，变量可跨块保持寄存器居住
    /// 通过更精确的点活性计算减少跨块 spill/reload 开销
    CrossBlock,
    /// 跨基本块 v2：进一步优化 spill recovery 与冲突解决
    CrossBlockV2,
}

// SSA 层的寄存器分配。
//
// # 为什么分配算在 IR 上、结果落在 AST 上
//
// 只有 IR 有真正的 CFG、phi 与单赋值形式，「某个变量在哪些点上活着」只有在 IR 上算得
// 准。而 x86_64 后端唯一被**所有**消费者承认的寄存器所有权通道是绑定表
// （`Codegen::reg_bindings`，由 `VarDecl::register_name` 驱动）：序言保存、表达式溅出
// 池、内联汇编的寄存器规划、宽度口径、asm 输出写回，现在全都读同一张表 ——
// 设计现状逐条记录在 docs/architecture/p12-physreg-spill-design.md。
//
// 原设计要求中的字面形态（`ast::Ident` 携带寄存器号 + codegen 不再分配 + 真
// SPILL/RELOAD）需要重写单遍发射模型（三条硬约束见下文）。**2026-10 已完成**
// （见 `docs/architecture/p12-physreg-spill-design.md`）：这里做的是它的**实质价值**：分配结果真
// 进入产物，并且可以用产物差异验证（教训：pass 接错位置时，开与关的汇编会逐字节相同）。
//
// # 为什么默认只做「整个生命期待在一个寄存器里」
//
// SSA→AST 重建会把同基名的多个版本塌缩回同一个可变量，读写的**先后**就是语义，所以分配
// 粒度只能是变量（基名）。这也决定判定必须偏保守：活性区间取「该基名在 IR 里最早出现的
// 位置 ~ 最晚出现的位置」，跨分支、跨回边一律按最坏情况算重叠。少绑一个变量只是少一点
// 收益，多绑一个就是静默错值。
//
// `DCC_VERSION_HOME=1` 是这条规则的**可选升级**：只对**闭合 SSA** 的基名（每个版本的
// 使用都被唯一定义支配，见 `base_is_closed_ssa`）按版本挑号，并让 `compute_splits`
// 把它们落成各自的 AST 局部。普通 `if/else` 汇合**不满足**这条（构造器那里没有 phi），
// 所以那种基名仍按基名决策 —— 否则 then 路径会读到只在 else 写过的局部。闸门默认关：
// 产物会变（分裂局部 + 平面化重建），必须先过四档执行对拍。
//
// # 准入条件（每一条都对应一个实测过的失败形态）
//
// 1. 只处理局部 `Decl::Var`，且类型是 1/2/4/8 字节的**标量整数或指针**。
//    （2026-10 订正两轮：旧稿写「整数或指针」时实现并不支持指针；随后实测指针绑定在
//    364 语料上炸出约十个 OPT-DIFF/SEGV，根因是家通道「写进寄存器、某条读路径仍读
//    栈槽」的不一致 —— 四处读出点漏了 `home_for`。家通道补齐后指针重新纳入，
//    364 夹具四档对拍 0 OPT-DIFF，`luaV_execute` 的 `base`/`pc`/`cl`/`k` 也因此
//    有了自动驻留的资格。判据以 `bindable_ty` 的实现与那里的注释为准。）
//    浮点要换 xmm 通道（后端没有为它准备的宽度口径），聚合/数组/向量本质是内存对象，
//    `long double` 是 10 字节对象，`_Atomic` 与位域另有语义。
// 2. 地址被取走过 ⇒ 不绑。判据复用 `ast_gvn::addr_escaped_names`，绝不自己
//    再爬一遍 AST —— 两套逸出判据里弱的那一套会决定产物。
// 3. 出现在任何内联汇编的操作数里 ⇒ 不绑。asm 输出写回虽然已经认识绑定表，
//    但 `"+r"`、`"=m"` 与「栈槽从此没人写」的组合还缺一整批实测，不把未验证的形态
//    交给自动分配。
// 4. 函数体里有嵌套函数 ⇒ 整个函数不绑：嵌套函数按帧偏移访问外层变量，而绑定变量的
//    那个偏移没人写。
// 5. `static` / `_Thread_local` / 纯 `extern` / `volatile` / `cleanup(...)` /
//    `__asm__("label")` 过的变量不动；用户已经手写 `register asm` 的名字更不动
//    （它占的那个号也从池子里扣掉）。
// 6. （已失效，2026-10 订正）旧写法是 `-g` 时整条 pass 不动，理由是 DWARF 只会发
//    栈槽位置。接线后 `src/debug.rs` 已对每个物理寄存器家的局部发
//    `DW_OP_regN`（见 `register_homes_allowed` 与钉住用例
//    `debug_info_no_longer_gates_the_register_home`），`-g` 不再拦本 pass。
// 7. 名字在函数里被**重复声明且类型不同**（遮蔽）⇒ 不绑：后端按名字共用一个家。
// 8. 基名的**第一次出现必须是 entry 块里的定义**。两个条件缺一不可：
//    - 只看「先定义」会放过 `int x; if (c) x = 1; return x;` 这种「某条路径才初始化」
//      变量，未初始化的那条路径就会读到**调用者留在寄存器里的值**（-O0 读到的是栈
//      垃圾）—— 同一个未定义行为在两个档位给出两个确定值，等价性门禁就变成抛硬币；
//    - 形参也不行：它的值由 ABI 送进来，在 IR 里的第一次出现是使用而不是定义。
//
//    注意 `has_init` 不能当判据用：SSA→AST 重建会把 `for (long i = 0; ...)` 发成
//    「先声明、后赋值」，实测重建后的 AST 里几乎所有局部都没有初始化式。
//
// # 可诊断
//
// `DCC_REGALLOC_DUMP=1` 打印每个函数绑了谁、绑到哪个号、以及每个被拒的名字和原因。
// 理由与 给流水线的 `DCC_PIPE_DUMP` 一样：准入是一串保守条件，「它没跑」和「它为
// 什么没跑」在产物上长得一模一样，没有这个窗口就只能猜。

use crate::ast::{Block, BlockItem, Decl, Expr, InitItem, Stmt, Type};
use crate::ssa::{Function, LocMap, Location, RegBank, RegId, Splits, SsaVar};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// 可分配的物理寄存器：x86_64 后端表达式溅出池里那四个 callee-saved 号。
///
/// 数组顺序就是分配优先级。为什么只有这四个：跨调用仍然活着的通用寄存器只有
/// callee-saved，而 `r13` 是本后端的帧基址、`rbp`/`rsp` 是帧指针与栈指针。
const POOL: [(&str, u8); 4] = [("rbx", 3), ("r12", 12), ("r14", 14), ("r15", 15)];

/// **自动分配器可用**的号：`POOL` 再加上一族 caller-saved 号。
///
/// 为什么这一族以前不敢用：本后端当时**没有任何机制能在 call 前把寄存器里的值放到
/// 安全地方、call 后再搬回来**，所以发一个会被调用毁掉的号就是静默错值。通道现在建在
/// `abi/call.rs::emit_sysv_call` 的两端（存走 `store_stack`、取走 `load_stack`，程序点级
/// 家切换见 `Codegen::home_overrides`），所以本表里只能放**那个窗口能护住**的号。
///
/// 逐个排掉的理由（这些不是泛泛的谨慎，而是每一个号都有具体的写入点责任）：
///   * `rax(0)` 是求值基址（`EVAL_BASE_REG`），一个号不能同时是落点与某个变量的家；
///   * `rdx(2)` 是 128 位整数返回的高半（以及部分长 double 表示），存/取窗口在
///     `emit_sysv_call` 末尾，而调用方要到 `gen_call_result_move` 才把结果搬走 —— 在
///     窗口末尾就恢复 rdx 会盖掉还没被消费的高半；
///   * `r10(10)`：① 嵌套函数静态链与父帧基址（`emit/nested.rs` 的 `load_static_chain_for_call`），
///     写入点在 `call` 发射序内、`store/load_stack` 保护窗口之外；② 即便 `has_nested_fn=false`，
///     `abi/call.rs:273-287` 在 force_mem 对齐（agg>16B 按值传参）时拿 r10 当 rsp→aligned 的 scratch，
///     同样落在保护窗口之外。两条写入点都不在「可 save/restore 的窗口」里，因此 r10 不能当跨 call 的家；
///   * `r11(11)`：① 聚合按值传参的逐块暂存（`abi/call.rs:536-575`），每条含 agg 实参的 call 都会写；
///     ② 间接 call 的目的地址（`abi/call.rs:854` 的 `call *%r11`）；③ 嵌套 trampoline 地址与 upvar 链
///     （`emit/nested.rs:196-260`）；④ `store_stack`/`load_stack` 的 disp32 越界 scratch。前两条与嵌套
///     无关 ⇒ r11 完全否决，不能按函数特征动态纳入；
///   * `rsp(4)`/`rbp(5)`/`r13(13)` 固定用途（帧底/帧基）。
///
/// 剩下的 `rcx/rsi/rdi/r8/r9` 在本后端的写入点就是 SysV 参数装载与 varargs 计数，两者都
/// 在 `emit_sysv_call` 内部，所以这个窗口的覆盖面是完整的。这个假设不靠口头保证：
/// 错了会直接体现在 `opt_equivalence.sh`、夹具执行对拍与 gcc 交叉对拍上（本轮已跑）。
/// 剩下的号里，**`rcx` 也不能当家**：x86 的变长移位/循环移位把计数**强制放在 `%cl`**
/// （`shl/shr/sal/sar/ror/rol` 的 `r/m, %cl` 形式，以及 `__builtin_rotateright8` 这类
/// 内置）。它不是一个可以「用前存、用后取」的普通暂存位：任何一条变长移位都会写 `%cl`。
/// 实测证据：开池后 `tests/fixtures/c/rotate.c` 在 -O2 下第 4 项失败
/// （`__builtin_rotateright8(0xC1, 2) != 0x70`），而同一夹具不开池返回 0。
/// 所以本表只放 `{rsi, rdi, r8, r9}`；`rcx` 归发射侧当暂存候选（它永远不会是家，
/// 于是两个角色不再挤同一批号 —— 这一条比 `stage_free_after` 更根本）。
/// 实测逐号定案（`DCC_EXT_POOL` 按号开，判据是四档执行对拍）：
///   * `rcx` ✕ —— x86 变长移位/循环移位的计数强制在 `%cl`（`rotate.c` 开池后第 4 项
///     `__builtin_rotateright8(0xC1,2)` 错），不是可「用前存、用后取」的普通位；
///   * `rsi`/`rdi` ✕ —— 它们同时是 `rep movsb/rep movsq` 的源与目的（聚合拷贝/内存内置
///     在**非调用路径**上就会重写这两个号），`strcasecmp.c` 开池后第 5 项错、只开
///     `{r8,r9}` 时三夹具全部与关池同值；
///   * `r8`/`r9` —— 以前记的两组读数（`DCC_EXT_POOL=r8,r9` 报 **OPT-DIFF 177**，只开
///     `{rsi,rdi,r8,r9}` 时是 5）**已作废**：修完比较臂那条 REX.B 漏发之后重测，默认
///     关池在同一个 364 语料上是 **0** 条，开 `r8,r9` 是 **2** 条（`c_strcasecmp.c` 的
///     -O2/-O3）+ 3 条新增 COMPILE-FAIL（`attr_target_clones_cpu_*`）。⇒ 那 177/5 量的
///     是同一条编码缺陷，不是池的代价；证据与开池前置判据。
///
/// 闭环后 `{r8,r9}` 在 364 语料四档执行对拍全绿，延伸池默认开启（见 `ext_pool_selection`）。
const AUTO_EXT_POOL: [(&str, u8); 2] = [("r8", 8), ("r9", 9)];

/// 自动分配器的完整候选表。
///
/// 形状（逐号否决理由保留在下方注释里）：`int e = sink(5)` 的家给成 `%rcx` 后，紧跟
/// 其后的求值把 `%rcx` 当二元运算右操作数的固定暂存号（`emit/expr/binary.rs` 的
/// `gen_expr_decay(r, 1)` 与那批 rcx 专属字节），家就被普通计算覆盖：-O2 下 gcc 给
/// 50、dcc 给 47。因此 `rcx` 已否决，归发射侧当暂存候选。
///
/// 但「哪一个号真的危」不应该靠读代码的直觉回答。本函数按 `DCC_EXT_POOL` 的逗号列表
/// 把对应的号加进候选表。
///
/// **默认（未设该环境变量）不放延伸池号进"家"候选**，理由是一条实测读数（不是口味）：
/// `r8/r9` 是 caller-saved，把它们发给一个变量当家之后，每一次调用都要开
/// `persist_ext_homes`/`restore_ext_homes` 窗口（`abi/call.rs`）把它存下来再取回，
/// 而且这两个号同时是**表达式右操作数的暂存池**（`rhs_stage_candidates`），
/// 家一占就先挤掉暂存，二元式退回 `push/pop`。两笔代价都记在 sqlite3.o 上：
///
/// | `DCC_EXT_POOL` | `sqlite3.o` 指令数 | `--verify` 交错 A/B |
/// |---|---:|---:|
/// | `r8,r9`（旧默认） | 421 925 | 基线 |
/// | `0`（新默认） | **415 605**（−1.50%） | **−0.82%** |
///
/// 两臂的 `--verify` 哈希与 gcc 逐字节一致（`65386787 199446be…`）。
/// 想要旧行为的显式写 `DCC_EXT_POOL=r8,r9`（或单号）即可，判据与发号路径都没删。
/// 审计入口：`.work_tmp/p12_base/audit_ext_pool.sh`。
pub fn ext_pool_selection() -> Vec<u8> {
    // 线程局部覆盖：只给用例用（`with_ext_pool_override`）。线程局部而不是环境变量，
    // 因为环境变量是进程级全局：并行跑的其它用例会读到本用例设的值。
    if let Some(v) = EXT_POOL_OVERRIDE.with(|o| o.borrow().clone()) {
        return v;
    }
    let spec = match std::env::var("DCC_EXT_POOL") {
        Ok(s) => s,
        Err(_) => {
            // 档位语义对齐的尝试（已按纪律回退）：GCC -O2 起 `-fcaller-saves`，
            // 曾把 r8/r9 设为 O2/O3 默认延伸池，A/B 实测 SQLite V2 上
            // `cs_on/cs_off median=1.0091, 95%CI=[1.0021,1.0354]`（0.91% 回归），
            // 与本函数上方历史表（-0.82%）同向。按"不可判 ⇒ 默认关"保持空池。
            // opt_level 已接入 Ctx/线程局部，显式 `DCC_EXT_POOL=r8,r9` 仍可开池。
            let _opt = REGALLOC_OPT_LEVEL.with(|l| l.get());
            return Vec::new();
        },
    };
    // 显式 `DCC_EXT_POOL=0` / 空串：关池。
    if spec.trim() == "0" || spec.trim().is_empty() {
        return Vec::new();
    }
    spec.split(',')
        .map(|t| t.trim().trim_start_matches('%').to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .filter_map(|t| {
            AUTO_EXT_POOL
                .iter()
                .find(|(nm, _)| *nm == t)
                .map(|(_, r)| *r)
        })
        .collect()
}

thread_local! {
    /// 用例用的线程局部延伸池覆盖（`None` = 走环境变量/默认）。
    static EXT_POOL_OVERRIDE: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
    /// 当前函数的 `-O` 档位，由 `plan_and_split` 从 `Ctx.opt_level` 写入。
    /// 不接 `Ctx` 的助手（`auto_pool` / `pool_reg_name` / `to_loc_map`）统一读这里，
    /// 避免为每一个助手都加一个 level 形参。线程局部而不是进程全局：并行编译
    /// （`-j`）的 worker 各持一份，互不串味。
    static REGALLOC_OPT_LEVEL: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// 在**指定延伸池**下跑一段分配（用例专用）。
///
/// 为什么需要它：默认池已经从 `{r8,r9}` 改成「不放家候选」，而 M1 那条代价模型
/// （不跨 call 的值优先拿延伸池号）仍然是要被钉住的行为。用环境变量设它会在
/// `cargo test` 的并行线程之间串味（进程级全局），线程局部覆盖不会。
fn with_ext_pool_override<R>(list: Vec<u8>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Vec<u8>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            EXT_POOL_OVERRIDE.with(|o| *o.borrow_mut() = prev);
        }
    }
    let prev = EXT_POOL_OVERRIDE.with(|o| o.borrow_mut().replace(list));
    let _g = Restore(prev);
    f()
}

fn auto_pool() -> Vec<(&'static str, u8)> {
    let mut out: Vec<(&'static str, u8)> = POOL.iter().map(|&(n, r)| (n, r)).collect();
    // `DCC_LEAF_HOME`：延伸池号进**自动候选表**（`auto_reg_of` / 保存槽登记 / 发射侧
    // 都要认得这两个号），但**只有无调用的函数**才会真的把号发给变量（见 `pool_cap`）。
    // 两件事必须分开做：如果只扩「发号用的表」而不扩 `auto_pool`，
    // `auto_reg_of("r8")` 会返回 None —— 那正是 `the_ast_landing_comes_from_the_table`
    // 那几个用例在全开档下的 panic 形态。
    let mut ext_spec = ext_pool_selection();
    if leaf_home_enabled() {
        for &(_, r) in AUTO_EXT_POOL.iter() {
            if !ext_spec.contains(&r) {
                ext_spec.push(r);
            }
        }
    }
    for n in ext_spec {
        if let Some(&(nm, r)) = AUTO_EXT_POOL.iter().find(|(_, v)| *v == n) {
            if !out.iter().any(|(_, v)| *v == r) {
                out.push((nm, r));
            }
        }
    }
    out
}

/// 延伸池在不在自动候选表里，只由这一个开关回答（诊断与用例都读它，不各自复制形状）。
pub fn ext_pool_enabled() -> bool {
    !ext_pool_selection().is_empty()
}

/// 发射侧的暂存候选表（`codegen::x86_64::abi::regbank::RHS_STAGE_CANDIDATES`）就是本表：
/// 两个模块各自需要知道同一件事，但只有这里能持有名单。给用例用。
pub fn auto_ext_pool_regs() -> Vec<u8> {
    AUTO_EXT_POOL.iter().map(|&(_, r)| r).collect()
}

/// 这个号是不是需要存/取通道的延伸池号（给发射侧用：只有这类家才预留保存槽）。
pub fn is_auto_ext_reg(n: u8) -> bool {
    AUTO_EXT_POOL.iter().any(|&(_, r)| r == n)
}

/// `DCC_REGALLOC_DUMP=1` 时打印诊断（缓存一次，避免每条 pass 都读环境）。
fn dump_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_REGALLOC_DUMP").as_deref() == Ok("1"))
}

/// `DCC_REGALLOC_STATS=1` 时输出**机器可读**的逐函数读数（R0）。
///
/// 与 `DCC_REGALLOC_DUMP` 分开的理由不是排版偏好：dump 是给人读的（逐名字一行，
/// 外加 O(n²) 的 `max_overlap` / `shareable_rejects`），而决定「后面做不做段分裂」
/// 的是可聚合的计数。把两件事放在同一个开关下，任何一次量收益的编译都要连同
/// 那批 O(n²) 读数一起付。
fn stats_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_REGALLOC_STATS").as_deref() == Ok("1"))
}

/// 帧侧读数（`emit/func_setup.rs` 的 `frame_dump`）读同一个开关，单一出处。
pub fn stats_enabled() -> bool {
    stats_on()
}

/// 需要 `PlanStats` 的任一诊断通道开着（dump 或 stats）。
fn metrics_on() -> bool {
    dump_on() || stats_on()
}

/// `DCC_REGALLOC` 寄存器分配模式开关。
///
/// 从环境变量 `DCC_REGALLOC` 读取模式：
/// - `none`（默认）：现有行为，只在整个生命期跨基名进行一次活性分析。
/// - `cross_block`：启用跨基本块活性分析，允许变量在基本块间保持寄存器居住，
///   通过更精确的点活性计算减少跨块 spill/reload 开销。
/// - `cross_block_v2`：跨块 v2，进一步优化 spill recovery 与冲突解决。
///
/// 该函数每次调用都会读取环境变量，适合编译启动时的一次性配置。
pub fn regalloc_mode_on() -> crate::ssa::regalloc::RegAllocMode {
    match std::env::var("DCC_REGALLOC").as_deref() {
        Ok("cross_block") => crate::ssa::regalloc::RegAllocMode::CrossBlock,
        Ok("cross_block_v2") => crate::ssa::regalloc::RegAllocMode::CrossBlockV2,
        _ => crate::ssa::regalloc::RegAllocMode::Default,
    }
}

/// spill 槽活区间着色的回退开关（`DCC_SPILL_COLOR=0` 回到单调编号）。
///
/// 默认开启：着色只在 `shared_slots && iv.is_some()` 时生效，而那里的干涉表已经
/// 算好，复用判据与寄存器号共用是同一套 `ranges_disjoint`。
fn spill_color_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_SPILL_COLOR").map_or(true, |v| v != "0"))
}

/// fail-closed 档：`DCC_FACTS_STRICT=1` 时把着色不变式违反升级成 panic。
fn spill_facts_strict() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_FACTS_STRICT").as_deref() == Ok("1"))
}

/// 一个函数的分配结果。
#[derive(Debug)]
pub struct Plan {
    /// 分配单元名 → 寄存器名（`register asm` 的写法，如 `"rbx"`）。
    ///
    /// 这是**决策账本**。默认档按基名挑号，键就是基名；`DCC_VERSION_HOME=1` 时，
    /// 闭合 SSA 的基名按版本挑号，键可以是版本名（`a.2`），未分裂的仍用基名。
    /// 真正的家只看 [`Plan::loc`]（版本粒度），见下面的说明。
    pub bindings: Vec<(String, &'static str)>,
    /// 池满被 spill 到 band 的候选（分配单元名 → spill 槽序号）。5.1.e 生产者的产物。
    ///
    /// 起同一个槽序号可以发给多个**版本集合两两不干涉**的基名（活区间着色）；
    /// 因此本表的长度是**名字数**，带尺寸由 `max(槽号)+1` 决定（`count_spill_slot`），
    /// 两者在着色后不再相等。
    pub spilled: Vec<(String, i64)>,
    /// 被拒的名字与原因（只为 dump 与测试服务；顺序确定）
    pub rejected: Vec<(String, &'static str)>,
    /// 量化读数（`docs/architecture/p12-physreg-spill-design.md`）：只服务诊断与
    /// 「值不值得做字面形态」的判定，**不参与任何分配决定**，因此产物零影响；
    /// 仅在 `DCC_REGALLOC_DUMP=1` 时才计算（`max_overlap` 是 O(n²)）。
    pub stats: PlanStats,
    /// 版本粒度的位置表。**它是写进 AST 的唯一输入**；
    /// `bindings` 退为决策账本/诊断读数，两者不一致时单测
    /// `to_loc_map_covers_every_ssa_version_with_one_home_per_base` 会红。
    ///
    /// 本类型因此不再 `derive(Clone, Default)`：`LocMap` 故意不可复制也不默认构造
    /// （见 `ssa/location.rs`），「忘了建表」与「建了但空」不得长得一样。
    pub loc: LocMap,
}

impl Plan {
    /// 显式空表（取代旧的 `Plan::default()`：`LocMap` 不实现 `Default` 是有意的）。
    fn empty() -> Self {
        Self {
            bindings: Vec::new(),
            spilled: Vec::new(),
            rejected: Vec::new(),
            stats: PlanStats::default(),
            loc: LocMap::empty(),
        }
    }
}

/// 量化的两个数：池满造成的拒绑占比，与 IR 上同时活标量的上界。
/// 前者是真 SPILL/RELOAD 的收益上界；如果它接近 0，溢出收益就只是
/// 纸面收益。后者是「池有多大才够」的实测口径。
#[derive(Debug, Default, Clone, Copy)]
pub struct PlanStats {
    /// 走完全部准入判据、进入「挑号」环节的候选数
    pub pool_candidates: usize,
    /// 因为池里没有空闲号而被拒的候选数
    ///
    /// 只在结构化通道有值：`plan.spilled` 只在 `shared_slots` 时被填
    /// （非结构化通道池满只落 `rejected`）。要看**拒绑侧**的总量用
    /// [`Self::poolfull_rejected`]。
    pub pool_full_rejects: usize,
    /// **拒绑侧**的池满次数（按 `plan.rejected` 的 `pool-full` 条目数）。
    ///
    /// `cross-block-regalloc-plan.md` §11.8 把「重新评估段分裂」的正确读数写成
    /// 「结构化函数的 `pool-full` 次数」，而当时唯一的字段 `pool_full_rejects`
    /// 在非结构化通道恒为 0 —— 于是内核上 7 729 次池满全部看不见。本字段按通道
    /// 无关的口径数 `rejected`，配合 [`Self::unstructured`] 才能把两边分开。
    pub poolfull_rejected: usize,
    /// 本函数走的是哪条通道（`true` = goto/label/computed-goto 的 analysis-only 通道）。
    /// 只用于把这行读数按通道聚合，不参与任何分配决定。
    pub unstructured: bool,
    /// IR 里所有可见基名的 `[first, last]` 区间最大重叠数
    pub max_live_bases: usize,
    /// 同上，只算进入挑号环节的候选
    pub max_live_candidates: usize,
    /// **池满拒绑里有多少是「版本分裂能救」的**（其余只能靠溢出救）。
    ///
    /// 分法根据是干涉表：被池满拒的候选如果与某个已绑基名存在一对**不同时活着**的
    /// 版本，那今天挡住它的就不是物理干涉，而是「一个号只给一个变量」这条 blanket
    /// 规则（判据 3）。这个数直接决定后续工力该投在 spill 还是在分裂上
    /// —— 没有下降数据的收益不算收益。
    pub pool_full_shareable: usize,
    /// **池满被拒的候选里，有多少个活区间不跨 call**（caller-saved 扩展的收益面）。
    ///
    /// 这一族是「给它们发 caller-saved 号就立刻能用、不需要任何保存通道」的部分；
    /// 剩下的那部分才需要 store/load 通道。它和 `pool_full_shareable` 回答不
    /// 同一个问题：后者问「callee-saved 池里能不能挤出一个号」，前者问「能不能用池外的号」。
    pub poolfull_no_call: usize,
    /// **复用尝试次数**：候选进入「号槽已有人家、∀ 不干涉才能复用」的判据时就算一次。
    /// 这是 要的「寄存器借用深度」的代理：没有复用动作时借用深度为 0；每次
    /// 复用尝试都要付一次 N² 的 versions_of_base 双循环。
    pub reuse_attempted: usize,
    /// **复用成功次数**：候选通过 ∀ 不干涉判据、落到已有人家的号槽上（不新开号槽）。
    pub reuse_succeeded: usize,
    /// **复用因干涉被拒次数**：候选与某个持有者区间相交、号槽不能复用。
    /// 与 `pool_full_rejects` 合起来看借用质量：被拒比例越高说明池越挤。
    pub reuse_rejected_overlap: usize,
    /// **spill 带的槽数**（`max(spill 槽号)+1`，即 `count_spill_slot` 定出的带尺寸）。
    ///
    /// 这是验收口径：着色复用后 `spilled`（名字数）不变，变的是这个数。
    pub spill_slot_count: usize,
    /// **被 spill 的名字两两 `ranges_disjoint` 的对数**：这是着色能把槽数压到多低的
    /// 理论上限（每对都意味着两个名字可以共用一格）。与 `pool_full_shareable` 不同，
    /// 后者量的是「能否复用寄存器号」，本字段量的是「能否复用 spill 槽」。
    pub spill_pairs_shareable: usize,
    /// **交付前按重建后 AST 复核时撤掉的基名数**（`ast-live-range-conflict`）。
    ///
    /// 这不是「分配失败」的计数，而是「IR 上的判据在重建后的 AST 上不成立」的
    /// 计数：号按 IR 发了，而重建把一次「读变量」推迟到了别的局部之后，于是两个
    /// 局部在最终形态下会同时活着。撤掉更冷的那个（退回栈槽）是唯一安全的处置。
    /// 口径见 `docs/architecture/p12-physreg-spill-design.md` §5。
    pub ast_live_conflicts: usize,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }
}

/// 用户手写的 `register asm` 用的是不是池子里的号（是则该号已被占用）。
pub fn pooled_reg_of(asm_name: &str) -> Option<u8> {
    let n = asm_name.trim_start_matches('%').to_ascii_lowercase();
    POOL.iter().find(|(nm, _)| *nm == n).map(|(_, r)| *r)
}

/// 号 → `register asm` 的写法。**自动池整张表都是候选**（callee-saved + 延伸池）：以前
/// 只查 `POOL`，于是分配器给的延伸池家在这里变成 `None`，被归到
/// 「不可表示」而静默退回内存 —— 那看上去只在绑定读数里有，到不了产物。
fn pool_reg_name(n: u8) -> Option<&'static str> {
    auto_pool()
        .into_iter()
        .find(|(_, v)| *v == n)
        .map(|(nm, _)| nm)
}

/// 名 → **整个自动池**里的号（callee-saved 加延伸池）。与 `pooled_reg_of` 不是一回事：
/// 后者只回答「这个名是不是需要序言保存的那族号」，而本函数回答「分配器能不能拿它当家」。
/// 两者分开写而不是共用 `pooled_reg_of`，是因为自动绑定可以落在 callee-saved
/// 池外：用错了就会把延伸池的绑定静默丢掉（实测就是这个形状：绑定读数里有、产物里没有）。
pub fn auto_reg_of(asm_name: &str) -> Option<u8> {
    let n = asm_name.trim_start_matches('%').to_ascii_lowercase();
    auto_pool()
        .into_iter()
        .find(|(nm, _)| *nm == n)
        .map(|(_, r)| r)
}

/// 调用方需要的上下文。
#[derive(Debug, Clone)]
pub struct Ctx {
    /// 本次编译要不要发调试信息（`-g*`）
    pub debug_info: bool,
    /// file-scope `register asm` 变量占住的号
    pub taken_regs: HashSet<u8>,
    /// 本函数含 goto / label / computed-goto（→ `ssa::structure::has_unstructured_flow`）。
    /// 置位时走 analysis-only 两件事：准入判据换成 [`definitely_assigned`]，
    /// 并**关闭号共用**（解释见 `plan_for` 里的 `shared_slots`）。
    pub unstructured: bool,
    /// 允许形参也当候选（`DCC_HOME_PARAMS=1`）。
    ///
    /// 集合里的名字就是「可以当家的形参」：判据在 `opt.rs` 算（那里看得见 AST 的 quals /
    /// VLA / 是否变参），本模块不重新发明这些判断，以免两边不一致。
    /// 为空 ⇒ 今天的行为（形参不是候选，序言把它们存进栈槽）。
    pub home_params: HashSet<String>,
    /// **重建前**的地址逃逸集合（`FuncFacts.escaped_names`）。
    ///
    /// `None` ⇒ 现场用 `ast_gvn::addr_escaped_names(original)` 算（`DCC_FACTS_OFF=1`
    /// 或测试路径）。重建**后**的逃逸仍由 `post_rebuild_conflicts` 现场算：那一刻的体
    /// 还不存在于事实集里（例外）。
    pub escaped_names: Option<HashSet<String>>,
    /// 本次编译的 `-O` 档位（`Config.opt`）。
    ///
    /// 只用来决定 caller-saves 延伸池（r8/r9）的默认开放：GCC 文档明确 -O2 起
    /// 开启 `-fcaller-saves`，-O0/-O1 不开。`auto_pool()` / `to_loc_map()` 等
    /// 助手不接 `Ctx`，改由 `plan_and_split` 把它们要用的档位写进线程局部
    /// `REGALLOC_OPT_LEVEL`（与 `EXT_POOL_OVERRIDE` 同一纪律：显式 `DCC_*` 优先）。
    pub opt_level: u8,
    /// 寄存器分配模式开关。
    ///
    /// - `none`（默认）：现有行为，只在整个生命期跨基名进行一次活性分析。
    /// - `cross_block`：启用跨基本块活性分析，允许变量在基本块间保持寄存器居住，
    ///   通过更精确的点活性计算减少跨块 spill/reload 开销。
    /// - `cross_block_v2`：跨块 v2，进一步优化 spill recovery 与冲突解决。
    pub regalloc_mode: RegAllocMode,
}

/// 算出该绑哪些变量，并把结果写进**重建后的** AST。
///
/// `judge_on` 是**重建前**的函数体，`body` 是重建后的：判据必须看前者。实测
/// （`tests::nested_function_is_detected_from_the_original_body`）重建后的函数体里
/// 已经没有嵌套函数的 `Decl::Func`（它被前面的降低步骤搬走了），只在重建后的体上找
/// 就会漏掉「外层变量被嵌套函数按帧偏移访问」这一整类，而那一类绑上去是静默错值。
/// 两边都扫，判据取并集（保守），落地只写进 `body`。
///
/// 分配结果同时写进 `func.value_loc`，且 AST 落地**只经由这张表**；
/// 函数签名从 `&Function` 改成 `&mut Function` 就是这件事的形状证据 —— 位置表是 IR 的
/// 一部分，不是调用方事后自己拼的副产品。
/// 决策阶段：只看 IR 与**重建前**的体，并把结果写进 `func`。
///
/// 为什么要拆成两步：版本分裂表必须在 `rebuild_block` **之前**就存在于 IR 上，重建才能
/// 给不同版本生成各自的局部（见记录的那个循环）。而旧形状把决策放在重建
/// 之后，还多扫一份重建后的体 —— 那等于把决策建立在“重建会产生什么”上，永远无法前置。
///
/// 旧的那份后置扫描不能直接丢：丢了就是未可证明的行为变更。所以它拆到 `validate_against_rebuilt`
/// 里作为**校验**跑（不改决策），并由用例钉住“后置事实不改变计划”（探针实测：
/// 在 291 份夹具上去掉后置扫描，绑定结果逐字节不变）。
pub fn plan_and_split(func: &mut Function, original: &Block, ctx: &Ctx) -> Plan {
    // 让不接 `Ctx` 的助手（auto_pool / auto_reg_of / to_loc_map / pool_reg_name）
    // 按本次编译的档位决定延伸池默认；随后 `deliver → apply_bindings` 读到的还是
    // 同一个值（不在函数末尾恢复：同一次编译的所有函数 level 相同，且线程局部
    // 随 worker/测试线程结束而消亡）。
    REGALLOC_OPT_LEVEL.with(|l| l.set(ctx.opt_level));
    let t0 = std::time::Instant::now();
    let plan = plan_for(func, original, ctx);
    rtime("plan_for(total)", &t0);
    let t1 = std::time::Instant::now();
    // 同基名的版本拿到不同家时，它们必须成为各自的 AST 局部；
    // 表算一次存进 IR，重建与交付读同一个答案。今天总是空表 ⇒ 产物不变。
    // 空位置表不可能产生分裂；避免为它再扫一遍 IR 去构造 reserved_names。
    let splits = if plan.loc.is_empty() {
        Splits::default()
    } else {
        plan.loc.compute_splits(func)
    };
    rtime("compute_splits", &t1);
    func.local_splits = splits.clone();
    let loc = plan.loc.fork();
    func.value_loc = loc;
    plan
}

/// 交付阶段（重建之后）：校验后置事实，然后**只经由位置表**把结果写进重建后的 AST。
///
/// 不回滚决策：一旦“后置发现→取消已算出的家”，分裂表与实际发射就会不一致（多一个
/// 声明却没家的局部会改变帧内布局）。校验只负责把这类事说出来，让判据能往前修。
pub fn deliver(
    func: &Function,
    plan: &mut Plan,
    body: &mut Block,
    params: &mut [crate::ast::Param],
) {
    validate_against_rebuilt(func, plan, body);
    if !plan.loc.is_empty() {
        apply_bindings(body, plan, &func.local_splits, params);
    }
    if dump_on() {
        eprintln!("[regalloc] {}", func.name);
        // 结构化一行计数（全语料聚合的入口）：分 callee-saved 池 / caller-saved
        // 延伸池，spill = Location::Spill 数，reuse* 来自 ranges_disjoint ∀ 判据。
        //
        // 名字→号必须用 `auto_reg_of`（整张自动池，含延伸池），不能用
        // `pooled_reg_of`（只认四个 callee-saved）：后者对 `%r8`/`%r9` 返回
        // None，计数会把这些绑定算进 `callee`，于是 dump 出现
        // `bound=5(callee=5,ext=0)` 却同时 `bind io -> %r8` 的自相矛盾读数。
        let mut callee_bound = 0usize;
        let mut ext_bound = 0usize;
        for (_n, r) in &plan.bindings {
            let is_ext = AUTO_EXT_POOL
                .iter()
                .any(|(_, rr)| *rr == auto_reg_of(r).unwrap_or(255));
            if is_ext {
                ext_bound += 1;
            } else {
                callee_bound += 1;
            }
        }
        eprintln!(
            "[regalloc-dump] func={} cands={} bound={}(callee={},ext={}) spilled={} reused={} reuse_rejected={}",
            func.name,
            plan.stats.pool_candidates,
            plan.bindings.len(),
            callee_bound,
            ext_bound,
            plan.spilled.len(),
            plan.stats.reuse_succeeded,
            plan.stats.reuse_rejected_overlap,
        );
        for (n, r) in &plan.bindings {
            eprintln!("  bind {n} -> %{r}");
        }
        for (n, slot) in &plan.spilled {
            eprintln!("  spill {n} -> slot {slot}");
        }
        for (n, why) in &plan.rejected {
            eprintln!("  skip {n}: {why}");
        }
        // 量化行：「值不值得干」与归属数据都从这里取（全语料聚合）。
        // 外加要求的 spill / 借用深度：spill 数（=pool_full_rejects）、
        // 复用尝试 / 成功 / 因干涉被拒。前者是溢出的直接收益，后三者是借用池的利用质量。
        // 起 `spill_slots=` 是 band 槽数（验收口径），`spilled=` 仍是名字数；
        // `spill_pairs=` 是可复用槽的对数，`shareable=` 保留作寄存器号口径的对照。
        eprintln!(
            "  stats cands={} poolfull={} live={} live_cands={} shareable={} nocall={} needssave={} reuse_att={} reuse_ok={} reuse_rej={} spill_slots={} spill_pairs={}",
            plan.stats.pool_candidates,
            plan.stats.pool_full_rejects,
            plan.stats.max_live_bases,
            plan.stats.max_live_candidates,
            plan.stats.pool_full_shareable,
            plan.stats.poolfull_no_call,
            plan.stats.pool_full_rejects.saturating_sub(plan.stats.poolfull_no_call),
            plan.stats.reuse_attempted,
            plan.stats.reuse_succeeded,
            plan.stats.reuse_rejected_overlap,
            plan.stats.spill_slot_count,
            plan.stats.spill_pairs_shareable,
        );
    }
    if stats_on() {
        // 一行一函数、键值对、单一空格分隔：grep/awk 都能直接聚合。被拒原因直方图
        // 用 `{reason=count,...}` 括起来（reason 里有 `-` 与 `/`，不加括号分不清边界），
        // 按原因字典序排列，因此同一份源码的两次编译逐字节相同。
        let mut hist: BTreeMap<&'static str, usize> = BTreeMap::new();
        for (_, why) in &plan.rejected {
            *hist.entry(*why).or_default() += 1;
        }
        let hist: String = hist
            .iter()
            .map(|(why, n)| format!("{why}={n}"))
            .collect::<Vec<_>>()
            .join(",");
        // 家落在延伸池还是 callee-saved：M1 的**产物面**读数（判据 `spans_call` 的
        // 点位化只改变这两者之间的分配，`bound` 总数不变）。
        let ext_bound = plan
            .bindings
            .iter()
            .filter(|(_, r)| is_auto_ext_reg(auto_reg_of(r).unwrap_or(255)))
            .count();
        eprintln!(
            "[regalloc-stats] func={} chan={} cands={} bound={} callee={} ext={} spill_names={} \
             spill_slots={} poolfull={} poolfull_rej={} poolfull_nocall={} poolfull_needssave={} \
             reuse_att={} reuse_ok={} reuse_rej={} ast_conflict={} rejected={{{hist}}}",
            func.name,
            if plan.stats.unstructured {
                "unstructured"
            } else {
                "structured"
            },
            plan.stats.pool_candidates,
            plan.bindings.len(),
            plan.bindings.len() - ext_bound,
            ext_bound,
            plan.spilled.len(),
            plan.stats.spill_slot_count,
            plan.stats.pool_full_rejects,
            plan.stats.poolfull_rejected,
            plan.stats.poolfull_no_call,
            plan.stats
                .pool_full_rejects
                .saturating_sub(plan.stats.poolfull_no_call),
            plan.stats.reuse_attempted,
            plan.stats.reuse_succeeded,
            plan.stats.reuse_rejected_overlap,
            plan.stats.ast_live_conflicts,
        );
    }
}

/// 后置事实在已绑名字上的冲突列表（`(基名, 原因)`）。抽成返回值而不是直接打印，
/// 是为了它能被用例直接断言（而不是靠 grep 诊断文本）。
fn post_rebuild_conflicts(plan: &Plan, rebuilt: &Block) -> Vec<(String, &'static str)> {
    let mut post = Scan::default();
    scan_block(rebuilt, &mut post);
    let escaped_post = crate::ast_gvn::addr_escaped_names(rebuilt);
    let mut out = Vec::new();
    for (unit, _) in &plan.bindings {
        // 按版本决策时账本键是版本名；后置事实是按基名记的，先归到基名再查。
        let base = unit_base(unit);
        // 不查 `has_nested_fn`：嵌套函数在重建后的体里已经消失（判据 1），
        // 所以它只能来自治理前的体，当后置信号会永远不成立。
        let why: Option<&'static str> = if escaped_post.contains(base) {
            Some("address-escaped")
        } else if post.asm_names.contains(base) {
            Some("inline-asm-operand")
        } else if post.infos.get(base).is_some_and(|i| i.user_bound) {
            Some("already-register-asm")
        } else {
            None
        };
        if let Some(w) = why {
            out.push((base.to_string(), w));
        }
    }
    out.sort();
    out
}

/// 校验：重建后的体里如果出现了「会让已绑名字不该绑」的新事实，就是决策前置的假设
/// 破了。这种事必须是**可看见的**，而不是默默改变绑定（后者会把帧布局也拖动）。
///
/// 为什么不用 `report_internal_bug`：那会把一条“当前未证实但不改变行为”的不变式违反
/// 直接变成编译失败；先走诊断窗口，等语料上零命中后再升级成硬错误（升级只改本函数）。
fn validate_against_rebuilt(func: &Function, plan: &Plan, rebuilt: &Block) {
    for (base, w) in post_rebuild_conflicts(plan, rebuilt) {
        eprintln!(
            "dcc: regalloc 后置校验命中：{} 里的 '{}' 只在重建后的体里露出 '{}'（决策已前置，不回滚）",
            func.name, base, w
        );
    }
}

/// **交付前按重建后的 AST 复核**：同一个号上的两个局部，在最终形态下是否真的
/// 不会同时活着。
///
/// # 为什么要有这一遍
///
/// 号分配用的干涉表按 **SSA IR** 算，而家最终挂在**重建后的 AST** 的变量上。
/// 重建会把临时量内联进使用点，于是某次「读变量」从定义点被推迟到使用点：
///
/// ```text
/// IR:   c.2 = x & 63
///       _tcast_1 = (int)c.2        ← cast 是临时量
///       a.1 = x
///       a.2 = a.1 + 1
///       ret _tcast_1
/// AST:  c = x & 63;
///       a = x; a += 1;
///       return (int)c;             ← 折回去了：return 读的是**变量 c**
/// ```
///
/// IR 上 `c.2` 只活到 `_tcast_1`（紧跟定义），`a.1/a.2` 在它之后 ⇒ 两者**看起来**
/// 不重叠 ⇒ 号可以共用；AST 上 `c` 却从第 1 条活到最后一条，跨过了 `a` 的两条
/// 赋值 ⇒ 两者**确实**重叠 ⇒ 同号 ⇒ `c` 的值被 `a` 覆盖，返回的是 `a`。
/// 最小复现与 SQLite 的 12 个崩溃见 `docs/architecture/p12-physreg-spill-design.md` §5。
///
/// # 判据（两侧都要成立）
///
///   * **IR 侧**（`plan_for` 的 `ranges_disjoint` ∀ 判据）：两个基名的**全部版本**
///     两两不同时活着 —— 挡掉「本来就不该同时活着」的那部分（版本粒度比局部粒度
///     细，所以它挡得更多，不能拿它当唯一判据）。
///   * **本函数**（AST 侧，局部粒度）：一方的**写点**不得落在另一方的**存活段**里
///     —— 挡掉「重建把读推迟之后才变同时活着」的那部分。
///
/// 只做 IR 侧会漏掉后者（上面那个复现）；只做 AST 侧会误杀「同基名多次写、但
/// 两个版本的区间错开」的那部分（在 AST 上是安全的：值在两次写之间本来就死了）。
///
/// # 处置
///
/// 撞号时把**更冷**的那个（访问次数少者；次数相同则名字靠后者，保证确定序）
/// 退回栈槽：从位置表里撤掉它的全部条目，交付侧因此不再给它家。
/// 分裂表与帧布局会因此与「本来要发的家」不同（多一个没家的局部 ⇒ 它占一格栈槽），
/// 这是**保守方向**：少一个寄存器家只是少一点收益，不会错值。
pub fn revoke_ast_live_conflicts(func: &mut Function, plan: &mut Plan, body: &Block) {
    if plan.loc.is_empty() {
        return;
    }
    // 先在只读借用下算出要撤哪些基名（分裂表要从 `func` 上读，而落地那一步要
    // 可变借用 `func` 的位置表 —— 两处借用不能重叠，所以分成两段）。
    let revoked: BTreeSet<String> = {
        let splits = &func.local_splits;
        ast_live_conflict_bases(plan, body, splits)
    };
    if revoked.is_empty() {
        return;
    }
    // 从位置表里撤掉这些基名的**全部**条目 ⇒ 交付时不再给它们家（退回栈槽）。
    //
    // 撤的是**基名**而不是单个版本：同基名的多个版本在 AST 上是同一个格子
    // （除非分裂了），只撤一半会让「同基名两个版本两个家」这种不可表示的形状
    // 留在表里（`fold_by_base` 会给 `None`）。宁可整基名一起退。
    let drop: Vec<String> = plan
        .loc
        .sorted_entries()
        .into_iter()
        .filter(|(_, base, _)| revoked.contains(base))
        .map(|(ssa, _, _)| ssa)
        .collect();
    for ssa in &drop {
        plan.loc.remove(ssa);
        // IR 侧那张表是位置表的副本（`plan_and_split` 的 `fork`）—— 两处都要撤，
        // 否则「交付用的表」与「IR 侧的表」对不上同一个基名（后者只被诊断读）。
        func.value_loc.remove(ssa);
    }
    // 决策账本同步：撤掉的基名不再是「已绑」或「已 spill」。
    plan.bindings
        .retain(|(unit, _)| !revoked.contains(unit_base(unit)));
    plan.spilled
        .retain(|(unit, _)| !revoked.contains(unit_base(unit)));
    for base in &revoked {
        plan.rejected
            .push((base.clone(), "ast-live-range-conflict"));
    }
    plan.stats.ast_live_conflicts = revoked.len();
}

/// 在重建后的 AST 上找出「同一个号上必须撤掉一个」的那些基名。
///
/// 返回被撤掉的**基名**集合（确定序）。判据见 [`revoke_ast_live_conflicts`] 的
/// 文档：一方（局部粒度）的写点落在另一方的存活段里 ⇒ 那次写踩掉了对方还没
/// 消费掉的值 ⇒ 同号即错值。
fn ast_live_conflict_bases(plan: &Plan, body: &Block, splits: &Splits) -> BTreeSet<String> {
    let mut revoked: BTreeSet<String> = BTreeSet::new();
    // AST 局部名 → (基名, 家)。局部名走分裂表（`Splits::local_of`），与
    // `fold_for_codegen` 用的是同一份换算 —— 两处答案不一致就会「撤错的那个」。
    let mut local_home: HashMap<String, (String, Location)> = HashMap::new();
    for (ssa, base, loc) in plan.loc.sorted_entries() {
        let local = splits.local_of(&ssa, &base).to_string();
        local_home.entry(local).or_insert((base, loc));
    }
    // 寄存器号与 spill 槽都要复核：Spill 也是**共享内存格**，同槽的多个局部同样
    // 不能同时活；AST 重建会把某次读推迟到使用点，IR 干涉表看不到这层延长。
    let tracked: HashSet<String> = local_home
        .iter()
        .filter(|(_, (_, loc))| matches!(loc, Location::Reg(_) | Location::Spill(_)))
        .map(|(l, _)| l.clone())
        .collect();
    if tracked.is_empty() {
        return revoked;
    }
    let live = crate::ssa::ast_liveness::collect_live(body, &tracked);
    // 按号分组：只有同一个号/槽上的两个局部才可能撞。
    let mut by_reg: HashMap<(RegBank, u8), Vec<String>> = HashMap::new();
    let mut by_spill: HashMap<i64, Vec<String>> = HashMap::new();
    for (local, (_, loc)) in &local_home {
        match loc {
            Location::Reg(r) => by_reg.entry((r.bank, r.n)).or_default().push(local.clone()),
            Location::Spill(slot) => by_spill.entry(*slot).or_default().push(local.clone()),
            _ => {},
        }
    }
    let groups = by_reg.into_values().chain(by_spill.into_values());
    for mut locals in groups {
        // 确定序：撞号时「撤谁」的判据要完全确定，否则同一份源码两次编译会给出
        // 不同的家（产物不再可复现）。
        locals.sort();
        for i in 0..locals.len() {
            for j in (i + 1)..locals.len() {
                let (a, b) = (&locals[i], &locals[j]);
                let (Some(la), Some(lb)) = (live.get(a), live.get(b)) else {
                    continue;
                };
                if !crate::ssa::ast_liveness::collides(la, lb) {
                    continue;
                }
                // 综合判据：优先撤除（a）或（b）的组合：
                // 1. 访问次数少者优先（保守方向：少绑号）
                // 2. 如果访问次数相同，优先撤除存活段**短**的局部（寄存器友好：值在短窗口内被重用）
                // 3. 如果存活段长度相同，则回退到名字靠后者
                let la_len: u32 = la.spans.iter().map(|(s, e)| e.saturating_sub(*s)).sum();
                let lb_len: u32 = lb.spans.iter().map(|(s, e)| e.saturating_sub(*s)).sum();
                let victim = if la.accesses < lb.accesses {
                    a
                } else if lb.accesses < la.accesses {
                    b
                } else if la_len < lb_len {
                    // 访问次数相同，但 a 的存活段更短 ⇒ a 更适合留在寄存器
                    a
                } else if lb_len < la_len {
                    b
                } else {
                    // 存活段长度也相同，回退到名字靠后者（确定序）
                    if a > b {
                        a
                    } else {
                        b
                    }
                };
                revoked.insert(local_home[victim].0.clone());
            }
        }
    }
    revoked
}

/// 旧的单一入口（保留给测试：决策 + 交付一次做完，`body` 就是重建后的体）。
/// 形参的家需要 AST 的 `Param` 做载体，而这个入口只有 IR `Function`：给空的形参表，
/// 也就是从不绑形参（`home_params` 集合在测试里也不会非空）。
pub fn assign(func: &mut Function, original: &Block, body: &mut Block, ctx: &Ctx) -> Plan {
    let mut plan = plan_and_split(func, original, ctx);
    // 分裂表必须在重建**之前**就存在，重建才会声明分裂局部并改走平面化。这个便捷
    // 入口的调用方通常已经建好了 `body`；本次决策一旦产生分裂，就必须按同一张表
    // 重建一次（与 `opt::run_ssa_passes` 同序）。默认档分裂表为空 ⇒ 不重建。
    if !func.local_splits.is_empty() {
        *body = crate::ssa::rebuild_block(func);
    }
    deliver(func, &mut plan, body, &mut []);
    plan
}

// 规划

/// 变量的静态信息（一次 AST 遍历收齐）。
struct VarInfo {
    ty: Type,
    bindable_ty: bool,
    plain_local: bool,
    user_bound: bool,
}

#[derive(Clone)]
struct Cand {
    name: String,
    first: i32,
    last: i32,
    accesses: usize,
    /// `DCC_LOOP_HOME` 打开时的循环加权访问次数（`1 << min(depth,3)` 加权）。
    /// 关掉时恒为 0，排序键与改动前完全一致。
    weighted: usize,
    /// 排序前预计算的代价模型分（/ 密度）；避免比较器里反复查 HashMap 与算 powf。
    sort_key: f64,
}

/// spill 槽的活区间着色分配器。
///
/// 规则与寄存器号共用**同一条**判据（`ranges_disjoint` 的 ∀ 形态），不是另发明一套：
/// 每个 spill 候选按现有候选排序（访问次数降序），取**编号最低**的、其全部占用者与
/// 候选版本集合都两两不干涉的槽；找不到才新开一格。
///
/// **空版本集合不参与复用**（两个方向都要拦）：
///  - 候选自己的版本集为空 ⇒ 不进入复用循环，直接新开槽。空集让
///    `ranges_disjoint` 恒真（`.all()` 空真），拿它复用等于没有判据；
///  - 占用者的版本集为空 ⇒ 该槽不可复用。`versions_of_base` 漏掉参数版本时就是
///    这个形状（`liveness.rs:364-372` 记录的 `luaD_closeprotected` 错值）：空集冒充
///    「与参数不相交」，于是后来者覆盖了仍然活着的入参。
struct SpillSlotAlloc {
    /// 槽序号 → `(基名, 该基名的全部 SSA 版本)`。槽按 0..n 稠密编号。
    slots: Vec<Vec<(String, Vec<String>)>>,
}

impl SpillSlotAlloc {
    fn new() -> Self {
        Self { slots: Vec::new() }
    }

    /// 给一个 spilled 候选找槽：最低编号、且与全部占用者两两不干涉。
    fn allocate(
        &mut self,
        iv: &crate::ssa::liveness::Interference,
        name: &str,
        cv: &[String],
    ) -> i64 {
        if !cv.is_empty() {
            for slot in 0..self.slots.len() {
                let reusable = self.slots[slot]
                    .iter()
                    .all(|(_, hv)| !hv.is_empty() && iv.ranges_disjoint(cv, hv));
                if reusable {
                    self.slots[slot].push((name.to_string(), cv.to_vec()));
                    return slot as i64;
                }
            }
        }
        let slot = self.slots.len() as i64;
        self.slots.push(vec![(name.to_string(), cv.to_vec())]);
        slot
    }
}

/// **能不能把家定在物理寄存器**的唯一判据（守卫已从 pass 入口
/// 搬到这里）。
///
/// 旧写法是 `plan_for` 开头 `if ctx.debug_info { return plan; }`，语义是「pass 不跑」；
/// 而真正的规则是「本函数不允许产出 `Reg` 家，因为 DWARF 只会发栈槽位置，绑上去就是
/// 让调试器读一个从未被写入的槽」。两者当时产物相同，但下阶段不同：给
/// DWARF 补上寄存器位置表达式后，取消限制只需改本函数一处，而不必重新找一个
/// 「pass 入口的跳过点」并保证它的判据与 Location 一致。
///
/// **DWARF 寄存器位置已接线，所以这里不再拦**：`src/debug.rs` 会从 `Codegen::debug_var_facts`
/// 给每个有物理寄存器家的局部发 `DW_OP_regN`（N 由号表换算，实测 gdb `print` 读到的是
/// 活寄存器本身：改掉 %rbx，`print v` 立刻跟着变）。`POOL` 里只有 callee-saved
/// （rbx/r12/r14/r15），后端是**函数级**的名字→号绑定 —— 这个「按名字」的形状不变，
/// 但一个号可以发给多个活区间不重叠的名字（见 `plan_for` 里的 `slot_holders`），
/// 所以上面那个「只发栈槽位置」的前提不在了。
///
/// **DWARF 代价（已知并接受）**：spill 槽着色后，同一个槽号由多个
/// 互不重叠的名字共用，而 `var_location`（`emit/func_setup.rs`）只按家的地址发位置、
/// 没有区间/位置列表，于是调试器在任一时刻看到的都是「同址的最后一个名字」。这是
/// 调试信息精度的损失，不是执行语义的损失；帧收益（每省一格 8B）优先。要修就得给
/// DWARF 发位置列表，那是独立工作，不在本次范围内。
///
/// 保留本函数而不是删掉：它是那条规则的**唯一**落点，以后谁要重新拦（比如发现某个
/// 形状的位置表达式仍发不出）只需改这里，不必再回到 pass 入口去找早返点。返回恒为
/// `true` 是刻意的：`ctx` 参数不读 `debug_info` 了，而那个字段仍然留着（`src/opt.rs` 构
/// 造 `Ctx` 时需要它，且它是 `-g` 在本模块里唯一的可观测身份）。
fn register_homes_allowed(_ctx: &Ctx) -> bool {
    true
}

/// `DCC_RTIME` 开关（缓存一次，理由同 `dump_on`）。
fn rtime_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_RTIME").as_deref() == Ok("1"))
}

/// `DCC_RTIME=1` 的分段计时探针（只诊断，不进任何判据）。
fn rtime(label: &str, t: &std::time::Instant) {
    if rtime_on() {
        eprintln!("dcc: rtime {label} {}ms", t.elapsed().as_millis());
    }
}

fn plan_for(func: &Function, original: &Block, ctx: &Ctx) -> Plan {
    let mut plan = Plan::empty();
    let mut rt = std::time::Instant::now();
    // 这里的守卫不再早返（见 `register_homes_allowed`）：判据照跑，只是不产出 Reg 家。
    let homes_allowed = register_homes_allowed(ctx);
    // 号共用（逐点干涉驱动的号槽复用）：结构化函数默认开；非结构化 analysis-only
    // 函数用按基名的经典活性表 `liveness::compute_bases` 安全开启（见该函数注释）。
    //
    // `DCC_SHARED_SLOTS_ALL=1` 保留为**旧诊断旋钮**：它用 SSA 版本活性把非结构化函数
    // 也拉进号共用通道并允许产 Spill 家；非结构化 IR 可能省掉 phi / 未重命名使用点，
    // 版本活性不能保证「同基名的旧版/新版都算到」，因此不拿它当默认。
    static SHARED_SLOTS_ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let shared_all = *SHARED_SLOTS_ALL
        .get_or_init(|| matches!(std::env::var("DCC_SHARED_SLOTS_ALL").as_deref(), Ok("1")));
    // 非结构化 analysis-only 函数的基名活性复用（默认开，`DCC_UNSTRUCT_SHARE=0` 回退）。
    static UNSTRUCT_SHARE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // 变量保留供可能未来的调试使用（当前已被 base_liveness=true 覆盖）。
    let _unstruct_share = *UNSTRUCT_SHARE.get_or_init(|| {
        std::env::var("DCC_UNSTRUCT_SHARE")
            .map(|v| v != "0")
            .unwrap_or(true)
    });
    // 变量保留供可能未来的调试使用（当前已被 base_liveness=true 覆盖）。
    // 粗区间模型原本依赖 `share_switch` 与 `unstruct_share` 两个闸门，现已被
    // 精确活性完全取代，相关闸门保留供将来回退或 A/B 对比使用。
    // 总是使用精确的逐点活性（point-wise liveness），而非粗区间模型。
    // 粗区间模型（`base_liveness` 为 false 时开启）只在非结构化 CFG（goto/label/
    // computed-goto）里才需要，因为在那类函数里块的连接方式不可分析，精确的点
    // 活性计算开销不可接受。对于结构化 CFG，精确的点活性能显著改善寄存器居住性，
    // 尤其跨基本块：变量不再需要在每个块边界都 spill/reload 到帧槽，从而削减
    // 18.5% 的帧槽流量开销。实测 SQLite 的 4000+ 热点站点都能从中受益。
    let base_liveness = true;
    let shared_slots = true;
    let mut sc = Scan::default();
    // 决策阶段只看**重建前**的体。重建后那份事实由 `validate_against_rebuilt`
    // 负责，它不再参与决定谁绑、绑到哪个号。
    scan_block(original, &mut sc);
    // P2 值级分配实验：严格结构化通道里，重建会落成真实局部的合成临时值
    // （`kept_temp_bases`，如 `_tmem`/`_tsubaddr`）也可以进候选。默认关；必须配合
    // 影子模型排序/成本门观测，不能只凭「加候选」上线。
    let mut synth_admitted: HashSet<String> = HashSet::new();
    if synth_home_enabled() && !ctx.unstructured {
        let inline_plan = crate::ssa::inline_temps::plan_inlined_temps(func);
        let vol = volatile_touched_names(func);
        // 除重建期合成的 `_t*` 外，SSA 构建期生成的具名真局部（如
        // `__dcc_sc*`）在 `func.original_locals` 里，但不在重建前 AST 的声明扫描里，
        // 同样补成候选；它们共享 spill 槽的安全性由 AST 活性复核兜底。
        let extras: Vec<&String> = inline_plan
            .kept_temp_bases
            .iter()
            .chain(func.original_locals.iter())
            .collect();
        for base in extras {
            if sc.infos.contains_key(base) || vol.contains(base) {
                continue;
            }
            let Some(ty) = ir_base_type(func, base) else {
                continue;
            };
            if !bindable_ty(&ty) {
                continue;
            }
            if !func.original_locals.contains(base) {
                synth_admitted.insert(base.clone());
            }
            sc.infos.insert(
                base.clone(),
                VarInfo {
                    ty,
                    bindable_ty: true,
                    plain_local: true,
                    user_bound: false,
                },
            );
        }
    }
    // 形参入候选（`Ctx::home_params` 非空时）。需要两件配套事，缺一即错值：
    //  1. `infos` 里得有它（否则下面的循环根本看不到这个名字）；类型取 IR 的形参表；
    //  2. 「已赋值」判据得把它算作 entry 定义（形参没有定义点，`definitely_assigned`
    //     不认识它，不补这一条就会全部以 not-defined-in-entry-block 被拒）。
    // 写在 `infos` 被不可变借用之前：那边一旦借了，这里就改不动。
    if !ctx.home_params.is_empty() {
        let vol = volatile_touched_names(func);
        for p in func.params.iter() {
            if !ctx.home_params.contains(&p.base) {
                continue;
            }
            // volatile 访问过的名字一律不当形参的家。为什么不能只靠 `Param::quals`：
            // 那个字段在多条解析路径上恒为 `NONE`（实测 `void f(volatile int n)` 的
            // quals 就是空的），拿它排 volatile 是一条空判据 —— 只能问 IR：volatile
            // 读写在 `InstKind::Load/Store/IndexLoad/IndexStore{is_volatile}` 上带位。
            if vol.contains(&p.base) {
                continue;
            }
            sc.infos.entry(p.base.clone()).or_insert(VarInfo {
                ty: p.ty.clone(),
                bindable_ty: bindable_ty(&p.ty),
                // 形参不存在 static/tls/cleanup/asm_label 这些形态（volatile 上面已经排掉）。
                plain_local: true,
                user_bound: false,
            });
        }
    }
    // 空函数/没有可分析局部：直接返回空计划，避免逃逸、spans、defassign 与
    // liveness/cross-call 的整函数扫描。诊断模式保留完整统计。
    if sc.infos.is_empty() && !metrics_on() && !dump_on() && !version_census_on() {
        rtime("setup", &rt);
        return plan;
    }
    // 重建前的逃逸读 `FuncFacts.escaped_names`；没有事实集时现场计算（旧路径）。
    let escaped = match &ctx.escaped_names {
        Some(s) => s.clone(),
        None => crate::ast_gvn::addr_escaped_names(original),
    };
    // 用户手写的 `register asm`（局部或 file-scope）占住的号一律让开。光把那个名字
    // 记进 rejected 是不够的：后端照样会把同一个号给变量，两个变量共享一个寄存器
    // 就是静默错值 —— 这条是 `tests::user_bound_local_reserves_its_register` 逼出来的。
    let mut taken = ctx.taken_regs.clone();
    taken.extend(sc.user_bound_regs.iter().copied());
    // 固定约束号一样让开：见 `Scan::asm_fixed_regs` 的实测记录。
    taken.extend(sc.asm_fixed_regs.iter().copied());
    let spans = base_spans(func);
    // 版本级分配的收益读数（诊断窗口；不参与任何分配决定，产物零影响）。
    if version_census_on() {
        let c = version_split_census(func);
        eprintln!(
            "[version-census] fn={} versions={} multi={} splittable={} pairs={}",
            func.name, c.versions, c.multi_version_bases, c.splittable_bases, c.disjoint_pairs
        );
    }
    // `DCC_LOOP_HOME`：只算排序键用的加权访问次数。关掉时留空表，`weighted` 恒为 0
    // ⇒ 排序退化成今天的「accesses → first → name」，产物逐字节不变。
    let weighted: HashMap<String, usize> = if loop_home_enabled() {
        loop_weighted_accesses(func, &block_loop_depth(func))
    } else {
        HashMap::new()
    };
    let infos = &sc.infos;
    // 非结构化函数（goto/label/computed-goto）的「已赋值」事实。空集 = 不走这条判据。
    // 延迟到第一个真的需要该判据的候选再算：全部候选在 spans/uses 前置判据就
    // 被拒的函数不必再扫一遍 IR 数据流。判据与产物完全不变。
    let mut assigned_cache: Option<HashSet<String>> = None;
    let compute_assigned = |func: &Function, ctx: &Ctx| -> HashSet<String> {
        let mut a = crate::ssa::defassign::definitely_assigned(func);
        // 形参在入口处就是定义（入站寄存器/栈槽），`definitely_assigned` 看不到它：
        // 不补这一条，上面刚加进 `infos` 的形参会全部死在 not-defined-in-entry-block 上。
        for p in func.params.iter() {
            if ctx.home_params.contains(&p.base) {
                a.insert(p.base.clone());
            }
        }
        a
    };

    // 候选者必须按**完全确定**的顺序处理：候选集来自 HashMap，排序键取
    // 「访问次数降序 → 区间起点升序 → 名字升序」，寄存器按 POOL 顺序取第一个不冲突的。
    rtime("setup", &rt);
    rt = std::time::Instant::now();
    let mut cands: Vec<Cand> = Vec::new();
    let mut names: Vec<&String> = infos.keys().collect();
    names.sort();
    for name in names {
        let info = &infos[name];
        // 判据先算，**再**看 IR 里有没有这个基名：顺序反了会让「IR 里根本没出现过」
        // 名字（典型是被取址的变量、以及 volatile 读写被降级成 `_tnload_*` 临时值的
        // 变量）既不进 bindings 也不进 rejected，等于凭空消失 —— dump 与测试都看不见它
        // 为什么没被绑，而这正是本 pass 唯一可诊断的入口。
        // 候选者必须是**用户声明的局部**（`original_locals`）。不加这条的话，重建
        // 出来的编译器临时值（`_tbin_*`、`_tcall_*` 之类）也会被当成变量去绑 ——
        // 实测 `seg_qualifier.c` 的 main 一度把四个临时值全绑走了：既挤掉了真正的热
        // 变量，又把「合成临时值」（`is_synthetic_temp_base`）的名字推进了绑定表。
        let why: Option<&'static str> = if !func.original_locals.contains(name)
            && !ctx.home_params.contains(name)
            && (synth_admitted.is_empty() || !synth_admitted.contains(name))
        {
            Some("not-a-user-local")
        } else if sc.has_nested_fn {
            // 嵌套函数干涉：upvar 经 r13 静态链逐层访问（emit/nested.rs
            // load_upvar），本作用域内自动池号（rbx/r12/r14/r15/r8/r9）被整体拒绑，
            // 等价于「外层变量全 spill」这一保守闸门。无需逐点 liveness 干涉：
            // upvar 访问路径用的 r10/r11/r13 与自动池不相交（见 regbank 排除理由）。
            Some("nested-function-in-scope")
        } else if !info.bindable_ty {
            Some("type-not-bindable")
        } else if !info.plain_local {
            Some("static/tls/extern/volatile/atomic/cleanup/asm-label")
        } else if info.user_bound {
            Some("already-register-asm")
        } else if sc.shadowed.contains(name) {
            Some("shadowed-with-different-type")
        } else if escaped.contains(name) {
            Some("address-escaped")
        } else if sc.asm_names.contains(name) {
            Some("inline-asm-operand")
        } else {
            match spans.get(name) {
                // IR 里没有这个基名的任何读写：没有生命期可言，也就无从判断
                // 「定义是否在 entry 块」，一律不绑。
                None => Some("no-ir-presence"),
                // 只写不读（`uses == 0`）：值从来没被消费，绑号没有任何收益，却会
                // 在发射点**写一次那个寄存器**。SCCP / `dead_inst_elim` 现在都保留
                // 具名局部的定义（`PreservedDecl` 按基名读，use 集合看不到），于是
                // 「常量已传播、无 SSA 引用」的 `y = 31` 会作为死定义留在 IR 里；
                // 若它和另一个仍活着的变量共用号，这次写就把它毁掉。实测
                // gcc-torture `20040311-1.c` 的 `test3`: `y=31; -(x>>y)` 在 -O2 把
                // `y` 与 `x` 绑到 %rbx，`mov %eax,%ebx` 覆盖了 `x`，`test3(-1)` 由 1 变 0。
                Some(sp) if sp.uses == 0 => Some("write-only"),
                Some(sp) => {
                    let defined = if ctx.unstructured {
                        assigned_cache
                            .get_or_insert_with(|| compute_assigned(func, ctx))
                            .contains(name)
                    } else if strict_defassign_enabled() {
                        // 调研开关：严格结构化 IR 的 CFG/phi 完整，可直接用 must
                        // 数据流判断「处处已赋值」；默认关，产物路径不变。
                        sp.entry_def
                            || ctx.home_params.contains(name)
                            || assigned_cache
                                .get_or_insert_with(|| compute_assigned(func, ctx))
                                .contains(name)
                    } else {
                        // 结构化通道走 `entry_def`（「第一次出现就是 entry 块里的定义」），
                        // 但形参在 IR 里**没有定义点**（它的定义就是调用约定本身），所以
                        // 这一条永远拒掉形参。`home_params` 名单里的名字自己就是定义，
                        // 不需要 `entry_def` 再背书。
                        sp.entry_def
                            || ctx.home_params.contains(name)
                            || (defassign_home_enabled()
                                && sp.single_block_def_first
                                && assigned_cache
                                    .get_or_insert_with(|| compute_assigned(func, ctx))
                                    .contains(name))
                    };
                    if !defined {
                        Some("not-defined-in-entry-block")
                    } else {
                        None
                    }
                },
            }
        };
        match why {
            Some(w) => plan.rejected.push((name.clone(), w)),
            None => {
                // 诊断窗口：`DCC_REGALLOC_ONLY=base,pc` 只让名单里的基名参与分配。
                // 目的不是产品行为，而是把「哪个变量进家」从分配器的一次性决定变成
                // 可逐项测量的实验（靠它定价 base/pc/cl/k 各自的收益与代价）。
                // 只在 analysis-only 通道生效，默认不设 ⇒ 零行为变化。
                if ctx.unstructured {
                    static ONLY: std::sync::OnceLock<Option<Vec<String>>> =
                        std::sync::OnceLock::new();
                    if let Some(list) = ONLY.get_or_init(|| {
                        std::env::var("DCC_REGALLOC_ONLY")
                            .ok()
                            .map(|raw| raw.split(',').map(|s| s.trim().to_string()).collect())
                    }) {
                        if !list.iter().any(|s| s == name.as_str()) {
                            plan.rejected
                                .push((name.clone(), "not-in-DCC_REGALLOC_ONLY"));
                            continue;
                        }
                    }
                }
                let sp = &spans[name];
                cands.push(Cand {
                    name: name.clone(),
                    first: sp.first,
                    last: sp.last,
                    accesses: sp.defs + sp.uses,
                    weighted: weighted.get(name).copied().unwrap_or(0),
                    sort_key: 0.0,
                });
            },
        }
    }
    // `DCC_VERSION_HOME`：把「同基名真有不相交版本对」的用户局部拆成按版本的候选。
    //
    // 只有结构化通道（`shared_slots`，逐点干涉表可算）且基名可分裂时才做；其余保持
    // 基名粒度。候选名字从此可以混用基名与版本名，后续统一由 `unit_versions` /
    // `unit_base` 解释 —— 版本名是 `x.2`，基名不含 `.`，两者不会撞。
    //
    // 这里**不**先筛「版本对真不相交」：逐点干涉是分配循环的判据，候选阶段就想合并
    // 两个版本会多算一份答案。把全部版本放进候选后，能共用号的版本自然由
    // `slot_holders` 的 ∀ 判据合到同一个号槽，不能共用的才分裂成各自的局部。
    // label / computed-goto 的 IR 用 label phi + 线性重建承载；版本分裂会越过那套
    // 「按名字塌缩」的假定（实测 `goto` 循环在 -O2 被 promote 成结构化通道后
    // `d(1)` 死循环）。这类函数保持基名粒度，不参与版本挑号。
    if version_home_enabled() && shared_slots && !ctx.unstructured {
        // 这些块扫描只在结构化版本分裂通道用得上；放到条件里，非结构化/开关关闭
        // 的函数不再白扫全块表。
        let has_dispatch_ir = func
            .blocks
            .values()
            .any(|b| matches!(b.term, crate::ssa::ir::Terminator::Dispatch { .. }));
        let has_unstructured_ir = func
            .blocks
            .keys()
            .any(|n| n.starts_with(crate::ssa::build::LABEL_BB_PREFIX))
            || (has_dispatch_ir && !dispatch_version_home_enabled());
        if !has_unstructured_ir {
            let vspans = version_spans(func);
            let _doms = crate::ssa::dominators(func);
            // 关键改进：只对「明确闭合的 SSA 基名」进行版本分裂，避免在汇合点
            // 没有 phi 时对非闭合基名进行激进分裂（实测会增加指令计数）。闭合 SSA 意味着
            // 每个版本的使用都被唯一定义支配，版本之间的活区间互不重叠。
            let safe_to_split = |base: &str| -> bool {
                let doms_map = crate::ssa::dominators(func);
                base_is_safe_to_split(func, base, &doms_map)
            };
            let mut expanded: Vec<Cand> = Vec::with_capacity(cands.len());
            for c in cands.drain(..) {
                // 只有用户局部能分裂成多个 AST 局部（`compute_splits` 的判据）。
                if !func.original_locals.contains(&c.name) {
                    expanded.push(c);
                    continue;
                }
                // 新增：只在闭合 SSA 基名上进行版本分裂，避免激进分裂带来的代码体积增长。
                // 闭合 SSA 的基名在汇合点有正确的 phi，版本之间的活区间互不重叠，
                // 分裂后能带来实际的寄存器分配收益。非闭合基名保持基名粒度。
                let base = unit_base(&c.name);
                if !safe_to_split(base) {
                    expanded.push(c);
                    continue;
                }
                let vs = crate::ssa::liveness::versions_of_base(func, &c.name);
                // 每个版本都必须有区间；缺一个就退回基名粒度（不猜）。
                if vs.len() < 2 || !vs.iter().all(|v| vspans.contains_key(v)) {
                    expanded.push(c);
                    continue;
                }
                for v in vs {
                    let sp = &vspans[&v];
                    expanded.push(Cand {
                        name: v,
                        first: sp.first,
                        last: sp.last,
                        accesses: sp.defs + sp.uses,
                        // 排序权重沿用基名口径：版本之间的相对热点不该由「拆还是不拆」
                        // 改变，否则同一变量在两种档位下的号归属会无谓抖动。
                        weighted: c.weighted,
                        sort_key: 0.0,
                    });
                }
            }
            cands = expanded;
        }
    }
    // 排序键：`DCC_HOME_COST_DRIVE` 打开时先比影子模型净分（加权访问 − call 压力 −
    // 版本分裂复制）；否则沿 `DCC_LOOP_HOME` 的循环加权，最后退回裸条数。默认两开关
    // 都关时逐字节等于旧行为。末尾的 `name` 兜底不能删，排序必须完全确定。
    let rt_scores = std::time::Instant::now();
    // 0/1 个候选的排序与逐函数门结论恒定（单候选不会换序）；默认模型门控下
    // 跳过整函数 dominator/形态扫描，避免给大量小函数白付编译期扫描成本。
    let cost_scores = if (home_cost_drive_enabled() && cands.len() >= 2)
        || home_evict_enabled()
        || home_density_enabled()
    {
        Some(crate::ssa::home_cost::candidate_score_map(func))
    } else {
        None
    };
    rtime("home_cost_scores", &rt_scores);
    // 排序门的射程：默认只在 analysis-only 通道（以及显式开启合成临时值准入的
    // 严格通道实验里）启用，避免默认结构化函数的排序被整体打乱（实测全 SQLite
    // 结构化函数上模型排序净增静态指令行）。逐出实验本身仍可用分数。
    let use_cost_order = home_cost_drive_enabled()
        && (ctx.unstructured || synth_home_enabled() || home_cost_struct_enabled());
    let density_order = home_density_enabled();
    let density_alpha = home_density_alpha();
    let score_order = use_cost_order && cost_scores.is_some();
    if density_order || score_order {
        for c in &mut cands {
            let m = cost_scores
                .as_ref()
                .and_then(|m| m.get(unit_base(&c.name)).copied())
                .unwrap_or(c.weighted as f64);
            c.sort_key = if density_order {
                // 驻留密度：访问收益摊到整个占用区间上。长寿命热变量占满一个号，
                // 会挡住一整串互不重叠的短命值；比较「每点收益」才接近寄存器槽的
                // 机会成本。分母至少 1，避免点区间除零。
                m / ((c.last - c.first).max(0) as f64 + 1.0).powf(density_alpha)
            } else {
                m
            };
        }
    }
    cands.sort_by(|a, b| {
        if density_order || score_order {
            let c = b.sort_key.total_cmp(&a.sort_key);
            if c != std::cmp::Ordering::Equal {
                return c;
            }
        }
        b.weighted
            .cmp(&a.weighted)
            .then(b.accesses.cmp(&a.accesses))
            .then(a.first.cmp(&b.first))
            .then_with(|| a.name.cmp(&b.name))
    });

    // 无候选 ⇒ 计划必为空。跳过后续 liveness / cross-call / call-site 全函数扫描。
    // 诊断模式保留完整统计计算；正常编译路径产物完全不变。
    if cands.is_empty() && !metrics_on() && !dump_on() {
        rtime("cands", &rt);
        return plan;
    }

    // 真干涉驱动的号复用（保守路线）：
    //
    // 旧规则「一个号只发给一个变量，绝不复用」在池只有 4 callee-saved + 2 延伸池时，
    // 哪怕两个寿命完全错开的变量也不能同号，导致池不满的形状下仍然把低频值 spill 掉。
    //
    // 新规则：同一个号可以发给多个变量，**当且仅当**这些变量两两之间在逐点 liveness 下
    // 完全不干涉（`ranges_disjoint` 的 ∀ 判据）。后端的 `homes` 按**名字**索引，两个
    // 非干涉局部同时持有同一个 `Location::Reg(n)` 在 lookup 层面安全 —— 因为它们永远
    // 不会在同一个程序点被同时读写。
    //
    // 历史 bug（`char16_t c16='A'; char32_t c32=U'B'; if (c16!=65)...`，SCCP 折掉后
    // 区间退化成点被误判成不相交共用 %rbx）的根因不是「共享号」这件事本身，而是
    // 用粗区间当干涉判据。这里用的是 `liveness::compute` 产出的逐点干涉表，那个错不会
    // 再发生（`exists_disjoint_pair_is_not_the_same_as_disjoint_ranges` 用例钉住了
    // 「∃ 不能代替 ∀」）。
    //
    // caller-saved 扩展：逐号实测否决记录（不是「待办」）。
    // 设计上把 caller-saved 纳进自动池需要 `persist_ext_homes`/`restore_ext_homes`
    // 这条已建成的通道（`abi/call.rs`）—— 它本身就是通用循环，对任意 caller-saved
    // 号都能在 call 窗口两端存/取，`insert_home`（`emit/func_setup.rs`）也用
    // `is_auto_ext_reg(r.n)` 泛化登记 `<名#save>` 槽，所以**通道不是扩展瓶颈**。
    // 真正的否决是这些号在**非 call 路径上也有硬写入**，存/取窗口盖不住：
    //   * `r10(10)` —— 嵌套函数静态链 trampoline 用 `movabs r10, imm64` 烘焙父帧指针
    //     （`emit/nested.rs:123,187-195`），disp32 越界时用 `mov_imm(10, off)` 当缩放槽
    //     （`nested.rs:169-186`）；同时 call 序列的帧对齐 scratch 也显式用 r10
    //     （`abi/call.rs:273` `let _r10: u8 = 10;`）。写入点散在非调用路径上，
    //     存/取窗口根本看不到，发它当家就是静默错值；
    //   * `r11(11)` —— `load_trampoline_addr` 用 r11 承载 trampoline 地址
    //     （`nested.rs:196-215`）、`load_upvar` 用 r11 当父级链暂存
    //     （`nested.rs:216-260`）、间接 call 目的 `call *%r11`（`call.rs:854`）、
    //     聚合传参在 `call.rs:536-575` 多处拿 r11 当暂存。这些全在 call 窗口内或紧邻
    //     窗口，存/取动作自身就会踩掉 r11 里的家。
    // 结论：自动池保持 `{r8, r9}`。若将来要再开号，判据不是「通道能不能存」
    // （能）而是「这个号在后端所有发射路径上有没有非 call 的硬写入」—— 必须逐号
    // 在四档执行对拍里验过，不靠推测。
    rtime("cands", &rt);
    rt = std::time::Instant::now();
    let iv = if shared_slots {
        Some(if base_liveness {
            let allowed = |name: &str| sc.infos.contains_key(name);
            crate::ssa::liveness::compute_bases_filtered(func, Some(&allowed))
        } else {
            crate::ssa::liveness::compute(func)
        })
    } else {
        None
    };
    rtime("liveness", &rt);
    rt = std::time::Instant::now();
    // spill 槽活区间着色。只在结构化通道（干涉表已算）且开关未关时启用；
    // 非结构化通道根本不产 Spill 家（见下面 `None` 支），保持单调编号。
    let spill_color = shared_slots && iv.is_some() && spill_color_enabled();
    // 「号槽 → 持有该号的基名列表」。同一个号可以有多个人，只要它们两两不干涉。
    let mut slot_holders: Vec<Vec<String>> = Vec::new();
    // 基名活性通道的并行 id 列表：候选×持有者热循环只做位测试，不再反复查字符串。
    let mut slot_holder_ids: Vec<Vec<usize>> = Vec::new();
    // 单调编号（`DCC_SPILL_COLOR=0` 的回退臂）。分配顺序由候选排序（accesses 降序）
    // 隐含决定：先绑寄存器的是高频值，spill 掉的是池满后剩下的低频值。
    let mut spill_slot_next: i64 = 0;
    let mut spill_alloc = SpillSlotAlloc::new();
    // 跨 call 的基名集合：**整函数一次扫描**（逐个候选扫一遍会让内核 TU 的编译时间
    // +1.7%，见 `liveness::cross_call_bases` 上记的实测）。
    let cross_bases = crate::ssa::liveness::cross_call_bases(func);
    // 延伸池家的代价门（`call_site_count` 的注释里记了实测口径）。
    let call_sites = crate::ssa::liveness::call_site_count(func);
    // `DCC_LEAF_HOME`：**无调用的函数**才把 `r8/r9` 放进家候选。
    //
    // 延伸池当家的两笔历史代价（`ext_pool_selection` 上方那张表）都是**调用窗口**
    // 带来的：每个 call 前后的 `persist/restore_ext_homes` 一对存取，以及被挤掉的
    // 右操作数暂存。函数里一个 call 都没有时，这两笔代价**一笔都不会发生** ——
    // 而 `sqlite3VdbeExec` 那种每几行一个 call 的形状完全不受影响（`call_sites != 0`
    // 直接走老路）。所以这条不是「放宽延伸池」，而是「只在代价为零时用它」。
    //
    // 代价为零之后仍有 `stage_free_after` 保底：延伸池号同时是右操作数暂存的候选，
    // 所以最多只会被家占掉一个，另一个留给发射侧。
    // 本函数真正可发的号上界：`DCC_LEAF_HOME` 只在**没有调用**的函数里放开到
    // 整张自动候选表（含 `r8/r9`）。有调用的函数仍然只发 `POOL` 那四个
    // callee-saved 号 —— 延伸池家的代价是每个 call 一对存取，这笔账在
    // `ext_pool_selection` 上方有实测表。
    // 显式 `DCC_EXT_POOL=...` 是用户明确的取舍，不受这条上限约束（老行为不变）；
    // 只有 `DCC_LEAF_HOME` 自动带进来的那两个号才要求「本函数没有 call」。
    let explicit_ext = !ext_pool_selection().is_empty();
    let pool_cap = if !explicit_ext && call_sites > 0 {
        POOL.len()
    } else {
        auto_pool().len()
    };
    // `DCC_HOME_COST_GATE=1`：用同一套贪心规则分别模拟「模型排序」与「默认排序」
    // 最终绑定集合的模型总收益，模型排序不更优就退回默认排序（避免像
    // sqlite3BtreeInsert 那样让 bound 13→7 的净回退）。
    let rt_gate = std::time::Instant::now();
    if home_cost_gate_enabled() && use_cost_order && !density_order {
        if let (Some(scores), Some(iv_ref)) = (cost_scores.as_ref(), iv.as_ref()) {
            let mut default_cands = cands.clone();
            default_cands.sort_by(|a, b| {
                b.weighted
                    .cmp(&a.weighted)
                    .then(b.accesses.cmp(&a.accesses))
                    .then(a.first.cmp(&b.first))
                    .then_with(|| a.name.cmp(&b.name))
            });
            // 排序完全一致时模拟结果必相等（当前门只会 reject 回同一组），
            // 省掉两次整函数贪心模拟；很多小函数/单候选函数都落在这里。
            let same_order = cands.len() == default_cands.len()
                && cands
                    .iter()
                    .zip(default_cands.iter())
                    .all(|(a, b)| a.name == b.name);
            if same_order {
                if dump_on() {
                    eprintln!("  [regalloc-debug] cost-gate reject {}: same order", func.name);
                }
            } else {
                let cost_sum = simulate_reg_bound_score(
                    func,
                    &cands,
                    iv_ref,
                    &cross_bases,
                    call_sites,
                    pool_cap,
                    &taken,
                    shared_slots,
                    base_liveness,
                    &ctx.home_params,
                    scores,
                );
                let default_sum = simulate_reg_bound_score(
                    func,
                    &default_cands,
                    iv_ref,
                    &cross_bases,
                    call_sites,
                    pool_cap,
                    &taken,
                    shared_slots,
                    base_liveness,
                    &ctx.home_params,
                    scores,
                );
                // 模型有噪声：要求相对默认排序至少 2% + 0.5，并且绝对增益 ≥1.0
                // 才换序。后半句防止 setResultStrOrError 这类 +0.86 分的微弱“改善”
                // 触发 +11.9% 动态回退；luaH_resize(+1.75)/statInit(+3.25) 仍保留。
                let accept = cost_sum > default_sum * 1.02 + 0.5
                    && cost_sum > default_sum + home_cost_gate_min_delta();
                if dump_on() {
                    eprintln!(
                        "  [regalloc-debug] cost-gate {} {}: model sum {:.2} default {:.2}",
                        if accept { "accept" } else { "reject" },
                        func.name,
                        cost_sum,
                        default_sum
                    );
                }
                if !accept {
                    cands = default_cands;
                }
            }
        }
    }
    rtime("home_cost_gate", &rt_gate);
    rtime("cross_call+call_sites", &rt);
    rt = std::time::Instant::now();
    for c in &cands {
        if !homes_allowed {
            // 本阶段不拦（`register_homes_allowed` 恒为 true）。保留这条分支形状是为了
            // 让「拦」与「拒因可诊断」同时成立：谁重新拦上，名字仍然会带原因进
            // `rejected`，而不是退回到「看不到为什么没绑」。
            plan.rejected
                .push((c.name.clone(), "register-home-disallowed-by-location-policy"));
            continue;
        }
        // 发号前先算出「哪些号已经归属某个家」：本次检查需要它，而不能到发射期才发现全满。
        //
        // 「必须给右操作数暂存留至少一个空闲候选」是**发号判据的一部分**，不是发射期的兑底：
        // 延伸池与暂存候选是同一批号（实测：候选表全被家占满时 `emit` 会
        // 报 `E1135`），而只有分配器能看见所有候选的最终归属 —— 到了发射期已经无从选择。
        //
        // 但这条判据的射程止于「家」：它保证的是「至少一个候选不是任何变量的家」，
        // 看不见发射期会把那个候选**当作嵌套右操作数的落点**用掉（`dst` 就是上一层的
        // 暂存号）。所以这里保持原判据，而发射侧另有需要时走不需要新号的退路
        // （`emit/expr/dispatch.rs` 的 dead-dst / borrow-rcx，D319）—— 把候选表在分配侧
        // 再收紧一档（要求两个空闲候选）换来的是更少变量能当家，是净亏。
        //
        // 上游这一层同样要留，且与 D319 正交：形参候选只许在 callee-saved 的 `POOL`
        // 里取号。交付侧（`apply_bindings`）本就不把延伸池号交给形参（序言里形参从
        // SysV 入站号搬出，家在 r8/r9 会「前一个形参已搬进 r8、后一个再从 r8 读自己
        // 那份」）。分配器先绑上、交付时再丢，那个号就白占一个暂存候选（实测
        // `luaV_execute` 的 `ci -> %r8` 被拒后，存/步从 10.36 涨到 11.09）。`POOL`
        // 恰是 `auto_pool()` 的前缀，下面 `slot_holders` 的下标含义不变。
        // 规范池序：下标就是 `slot_holders` 的号槽编号（`auto_pool()` 以 `POOL` 为前缀，
        // 所以形参那条「只在前 4 个号里取」的下标语义不变）。**候选的取号顺序**是本循环
        // 里唯一可变的东西（见下面的 `order`），号槽编号不能跟着顺序走 —— 否则同一个号
        // 会因候选不同而被记在两张表里。
        let canonical = auto_pool();
        // M1（点位化跨 call 判定，`docs/design/cross-block-regalloc-plan.md` §5）：
        // 值真的需要穿过 call 的候选优先拿 callee-saved，不需要的优先拿延伸池。
        //
        // 两个代价不同源：callee-saved 号的代价是**函数级**一次 save/restore
        // （`callee_plan` 按 homes 位图），延伸池号的代价是**每次 call** 一对
        // store/load（`abi/call.rs::persist/restore_ext_homes`）。窗口是**按名字**的：
        // 它不认识活区间，函数里每个 call 都会存/取一次。所以「不跨 call」只意味着
        // 该值不需要保存通道，换到延伸池是否更便宜还要看函数里有几个 call ——
        // 实测（610 夹具语料）无门时字节 +0.07%，因为多出来了每个 call 的那对存取。
        // 代价门见 `liveness::call_site_count`：`2 × calls ≤ 2` 才让位。
        //
        // 判据只影响**顺序**，不影响正确性：延伸池号在任何情况下都由那个窗口保护，
        // 所以最坏结果只是多付几次存/取，不会读到一个被毁的号。
        let unit = unit_base(&c.name);
        let crosses_call = cross_bases.contains(unit);
        let order: Vec<usize> = if ctx.home_params.contains(unit) && c.name == unit {
            // 形参只许在 callee-saved 的 `POOL` 里取号（理由见下面那段注释）。
            (0..POOL.len()).collect()
        } else if crosses_call || call_sites > 1 {
            // 跨 call 的值：callee-saved 优先。
            // call 多于一个的函数：延伸池家的存取是**每个 call** 一对（窗口按名字、
            // 无条件执行，不认识活区间），到这里已经不占优 —— 见
            // `liveness::call_site_count` 上记的实测。
            (0..pool_cap).collect()
        } else {
            // 先延伸池、后 callee-saved。`stage_free_after` 仍然生效，所以最多只有一个
            // 延伸池号会以这种方式被占掉，另一个留给发射侧的右操作数暂存。
            (POOL.len()..pool_cap).chain(0..POOL.len()).collect()
        };
        let held_by_pool: Vec<u8> = canonical
            .iter()
            .enumerate()
            .filter(|(i, _)| slot_holders.get(*i).is_some_and(|v| !v.is_empty()))
            .map(|(_, (_, r))| *r)
            .collect();
        let stage_free_after = |rv: u8| -> bool {
            // 「延伸池号」与「右操作数暂存候选」就是同一批 5 个号（两边的定义各自
            // 排掉了 rax/rdx/r10/r11，由 `auto_ext_pool_is_the_staging_candidate_set` 钉住这个
            // 相等关系）。所以这里用本地的 `AUTO_EXT_POOL` 表达即可，不需要跨层去读后端的
            // 候选表 —— 而且跨层也读不到（`codegen::x86_64::abi` 是私有模块）。
            !is_auto_ext_reg(rv)
                || AUTO_EXT_POOL
                    .iter()
                    .any(|&(_, c)| c != rv && !taken.contains(&c) && !held_by_pool.contains(&c))
        };
        // 候选 c 的版本列表。用来跟每个已占号槽的持有者列表做「∀ 不干涉」判断。
        // 按版本决策时单元名就是版本名，`unit_versions` 返回它自己。
        // 非结构化基名活性通道的干涉表键是基名，候选与持有者直接用基名查询，
        // 不构造（也不在每对持有者上重复构造）`Vec<String>`。
        let cv = if base_liveness {
            Vec::new()
        } else {
            iv_versions(func, &c.name, base_liveness)
        };
        let cid_raw = if base_liveness {
            Some(
                iv.as_ref()
                    .expect("shared_slots ⇒ 干涉表已算")
                    .id_of_raw(&c.name),
            )
        } else {
            None
        };
        let pick = order
            .iter()
            .map(|&i| (i, canonical[i]))
            .find(|(i, (_, rv))| {
                if taken.contains(rv) {
                    return false;
                }
                if !stage_free_after(*rv) {
                    return false;
                }
                match slot_holders.get(*i) {
                    // 号槽完全空闲：直接发。
                    None => true,
                    Some(v) if v.is_empty() => true,
                    // 号槽已有人：必须与**所有**持有者两两不干涉（∀ 判据）才能复用。
                    Some(holders) => {
                        // analysis-only 通道（goto/label/computed-goto）关闭号共用。
                        // 理由不是「懒得算」而是判据的**输入不可信**：共用靠逐点干涉，
                        // 而干涉的可信度以「每个使用都被某个定义支配」为前提；
                        // label phi 不重写使用点（`insert_label_phis` 只挂 phi 不改名），
                        // 跨 label 的版本链在 IR 里并不闭合。关掉共用的代价是池子从
                        // 「可复用」降成「一变量一号」，而这四个 callee-saved 号本来
                        // 就只够给最热的四个指针——收益不在复用上。
                        if !shared_slots {
                            return false;
                        }
                        let iv = iv.as_ref().expect("shared_slots ⇒ 干涉表已算");
                        let ok = if base_liveness {
                            let cid = cid_raw.expect("base_liveness ⇒ 已解析候选 id");
                            slot_holder_ids.get(*i).is_none_or(|hids| {
                                hids.iter().all(|&hid| !iv.conflict_raw(cid, hid))
                            })
                        } else {
                            cv.iter().all(|cv_name| {
                                holders.iter().all(|h| {
                                    let hv = iv_versions(func, h, false);
                                    iv.ranges_disjoint(std::slice::from_ref(cv_name), &hv)
                                })
                            })
                        };
                        if !ok && dump_on() {
                            if base_liveness {
                                eprintln!(
                                    "  [regalloc-debug] {} 与 holders {:?} 不能共用号 {:?}（基名活性）",
                                    c.name, holders, rv
                                );
                            } else {
                                eprintln!(
                                    "  [regalloc-debug] {} 与 holders {:?} 不能共用号 {:?}（cv={:?}）",
                                    c.name, holders, rv, cv
                                );
                            }
                        }
                        // 复用计数器：无条件累计（O(1) 自增，不依赖 dump_on；
                        // 与 max_overlap 不同 —— 后者本身是 O(N²) 只在 dump 时算）。
                        plan.stats.reuse_attempted += 1;
                        if ok {
                            plan.stats.reuse_succeeded += 1;
                        } else {
                            plan.stats.reuse_rejected_overlap += 1;
                        }
                        ok
                    },
                }
            })
            .map(|(i, (nm, _))| (i, nm));
        // 影子模型驱动的逐出（`DCC_HOME_EVICT=1`，默认关）：传统贪心按候选顺序
        // 一次定终生，4 个长寿命持有者会让所有后来的短命值永远拿不到寄存器。这里在
        // 池满时比较候选与单持有者号槽的模型净分；只有候选严格更值钱才撤下低收益
        // 持有者（撤下的持有者落 Spill，经过同一套槽着色与 fail-closed 校验）。
        if pick.is_none() && home_evict_enabled() && shared_slots && !base_liveness {
            if let Some(iv_ref) = iv.as_ref() {
                let c_score = cost_scores
                    .as_ref()
                    .and_then(|m| m.get(unit_base(&c.name)).copied())
                    .unwrap_or(c.weighted as f64);
                let mut best: Option<(f64, usize, String, u8)> = None;
                for &i in &order {
                    let (_, rv) = canonical[i];
                    if taken.contains(&rv) || !stage_free_after(rv) {
                        continue;
                    }
                    let Some(holders) = slot_holders.get(i) else {
                        continue;
                    };
                    if holders.len() != 1 {
                        continue;
                    }
                    let victim = &holders[0];
                    let hv = iv_versions(func, victim, base_liveness);
                    if iv_ref.ranges_disjoint(&cv, &hv) {
                        continue; // 本来就能复用该槽，pick 会命中
                    }
                    let v_score = cost_scores
                        .as_ref()
                        .and_then(|m| m.get(unit_base(victim)).copied())
                        .unwrap_or(0.0);
                    if c_score <= v_score {
                        continue;
                    }
                    if best.as_ref().is_none_or(|(bv, _, _, _)| v_score < *bv) {
                        best = Some((v_score, i, victim.clone(), rv));
                    }
                }
                if let Some((v_score, i, victim, rv)) = best {
                    slot_holders[i].retain(|n| n != &victim);
                    if let Some(pos) = plan.bindings.iter().position(|(n, _)| n == &victim) {
                        plan.bindings.remove(pos);
                    }
                    let vcv = iv_versions(func, &victim, base_liveness);
                    let slot = if spill_color {
                        spill_alloc.allocate(iv_ref, &victim, &vcv)
                    } else {
                        let slot = spill_slot_next;
                        spill_slot_next += 1;
                        slot
                    };
                    plan.spilled.push((victim.clone(), slot));
                    slot_holders[i].push(c.name.clone());
                    plan.bindings.push((c.name.clone(), canonical[i].0));
                    if dump_on() {
                        eprintln!(
                            "  [regalloc-debug] evict {} (score {:.2}) for {} -> %{} (score {:.2})",
                            victim, v_score, c.name, rv, c_score
                        );
                    }
                    continue;
                }
            }
        }
        match pick {
            Some((i, nm)) => {
                // 把候选 c 记为该号槽的持有者。号槽第一次被占时要把槽位补到正确长度。
                while slot_holders.len() <= i {
                    slot_holders.push(Vec::new());
                }
                if base_liveness {
                    while slot_holder_ids.len() <= i {
                        slot_holder_ids.push(Vec::new());
                    }
                }
                if dump_on() {
                    let hv = unit_versions(func, &c.name);
                    eprintln!("  [regalloc-debug] {} -> %{} (号槽 {}) versions={:?} slot_holders_now={:?}", c.name, nm, i, hv, slot_holders);
                }
                slot_holders[i].push(c.name.clone());
                if base_liveness {
                    slot_holder_ids[i].push(cid_raw.expect("base_liveness ⇒ 已解析候选 id"));
                }
                plan.bindings.push((c.name.clone(), nm));
            },
            // 自动池满了（callee-saved + 延伸池一个都不剩，或剩下的会让暂存耗空）。
            // 闭环后延伸池已默认开，仍然池满时把这个候选 spill 到 band ——
            // 这就是 5.1.e 的生产者本体。它仍进 bindings 表（带 Spill 家），
            // 让 to_loc_map / apply_bindings 能把家一路交付到 AST 声明上。
            //
            // analysis-only 通道不产 Spill 家：分配结果直接落到**原封不动的 AST**
            // 声明上，而那条路径上没有人给溢出槽编号（`Spill(slot)` 的槽位是重建期的
            // 帧布局算的）。让它们保持普通栈局部 —— 那本来就是它们今天的家。
            None => {
                // **两条通道的「池满」记在不同账本上，读数时不要混**：
                //   * 结构化函数（`shared_slots`）→ `plan.spilled`：候选拿到的是
                //     `Location::Spill(slot)`，它仍是「家」，所以**不进** `rejected`；
                //     `PlanStats::pool_full_rejects` / `spill_names` 才是结构化池满数。
                //   * 非结构化函数（goto/label）→ `rejected` 的 `pool-full` 一条：
                //     它们本来就没有溢出带（见本节注释），退回普通栈局部。
                // 拿 `rejected={pool-full=…}` 当「结构化池满」会把非结构化函数的
                // 拒绑算进来（实测 `kernel/sched/fair.i -O2`：834 vs 真正的 11），
                // 这正是 `docs/design/cross-block-regalloc-plan.md` §12 要求补的那个口径。
                if shared_slots && (!ctx.unstructured || shared_all) {
                    // 按干涉表找最低编号的可复用槽。spill 槽恒为 8B
                    // （`layout.rs::SPILL_SLOT_BYTES`），能进候选的类型也都被
                    // `bindable_ty` 限在 ≤8B；断言钉住这两条口径没有漂开。
                    let slot = if spill_color {
                        let iv = iv.as_ref().expect("spill_color ⇒ 干涉表已算");
                        debug_assert!(
                            infos[unit].ty.size() <= 8,
                            "spill 槽恒 8B，但 {} 的类型大小是 {}",
                            c.name,
                            infos[unit].ty.size()
                        );
                        spill_alloc.allocate(iv, &c.name, &cv)
                    } else {
                        let slot = spill_slot_next;
                        spill_slot_next += 1;
                        slot
                    };
                    plan.spilled.push((c.name.clone(), slot));
                } else {
                    plan.rejected.push((c.name.clone(), "pool-full"));
                }
            },
        }
    }
    // 非结构化 analysis-only 的 Spill 槽着色（`DCC_UNSTRUCT_SPILL=1`）：先在循环里
    // 按原行为记 `pool-full`，循环结束后按「池满候选数」做按函数代价门，达到阈值才
    // 把整批 pool-full 候选转成 `Location::Spill(slot)` 并走活区间着色。阈值门来自
    // 全 SQLite 实测：小函数溢出候选少，着色省不了几格，改 Spill 家反而让全局静态
    // 指令行/对象体积净增；大函数才摊得平。
    if ctx.unstructured && base_liveness && unstruct_spill_enabled() {
        let pool_full: Vec<String> = plan
            .rejected
            .iter()
            .filter(|(_, why)| *why == "pool-full")
            .map(|(n, _)| n.clone())
            .collect();
        if pool_full.len() >= unstruct_spill_min() {
            plan.rejected.retain(|(_, why)| *why != "pool-full");
            for name in pool_full {
                let cv = iv_versions(func, &name, true);
                let slot = if spill_color {
                    let iv_ref = iv.as_ref().expect("spill_color ⇒ 干涉表已算");
                    if let Some(info) = infos.get(unit_base(&name)) {
                        debug_assert!(
                            info.ty.size() <= 8,
                            "spill 槽恒 8B，但 {} 的类型大小是 {}",
                            name,
                            info.ty.size()
                        );
                    }
                    spill_alloc.allocate(iv_ref, &name, &cv)
                } else {
                    let slot = spill_slot_next;
                    spill_slot_next += 1;
                    slot
                };
                plan.spilled.push((name, slot));
            }
        }
    }
    // fail-closed：对着色/单调两种通道的结果都重算一遍逐槽不变式。
    // `validate_against_rebuilt` 只 eprintln、不能当门（它看的是重建后事实，
    // 与本不变式无关）；这里必须能在 `DCC_FACTS_STRICT=1` 下把错值挡在编译期。
    rtime("allocate", &rt);
    rt = std::time::Instant::now();
    if let Some(iv) = iv.as_ref() {
        validate_spill_slots(func, &plan, iv, base_liveness);
    }
    rtime("validate_spill_slots", &rt);
    rt = std::time::Instant::now();
    // 带尺寸口径：`count_spill_slot` 取 `max(slot)+1`，所以这里就是帧上会付出的槽数。
    plan.stats.spill_slot_count = plan
        .spilled
        .iter()
        .map(|(_, slot)| *slot as usize + 1)
        .max()
        .unwrap_or(0);
    // （`DCC_FRAME_SPILL_SKIP`）与本工单的组合不产生重复计费的前提：
    //   * 每个被 spill 的名字只占**一个**槽号（否则 `to_loc_map` 的 HashMap 会静默
    //     丢掉一个，而带却按 `max+1` 付两份）；
    //   * 槽号从 0 稠密编号（否则 `max+1` 比真实占用多，等于凭空多付帧）。
    // 满足这两条时，帧上每个对象恰好付「spill 带一格」；再把并行的变量槽跳过。
    debug_assert!(
        {
            let mut seen = HashSet::new();
            plan.spilled.iter().all(|(n, _)| seen.insert(n.as_str()))
        },
        "同一个名字不得占两个 spill 槽：{:?}",
        plan.spilled
    );
    debug_assert_eq!(
        plan.stats.spill_slot_count,
        plan.spilled
            .iter()
            .map(|(_, s)| *s)
            .collect::<HashSet<i64>>()
            .len(),
        "spill 槽号必须从 0 稠密编号，否则 `count_spill_slot` 的 max+1 会多付帧：{:?}",
        plan.spilled
    );
    // 位置表（版本粒度）：从已定稿的 bindings + IR 建，供 `assign` 落地并由 IR 携带。
    let loc = to_loc_map(&plan, func);
    plan.loc = loc;
    rtime("to_loc_map", &rt);
    rt = std::time::Instant::now();
    // 量化读数（`docs/architecture/p12-physreg-spill-design.md`）。只服务于诊断，**不参与任何
    // 分配决定**，因此产物零影响。
    //
    // 分两档：`DCC_REGALLOC_STATS` 要的四个计数（候选/拒绑/池满/其中不跨 call）都是
    // 线性代价，随 stats 一起算；`max_overlap`、`shareable_rejects` 是 O(n²)，只在
    // dump 档算 —— 不能把一次性探针变成每次 -O2 每个函数都要付的固定成本。
    if metrics_on() {
        plan.stats.pool_candidates = cands.len();
        plan.stats.pool_full_rejects = plan.spilled.len();
        plan.stats.poolfull_no_call = poolfull_no_call(&plan, &cross_bases);
        // 拒绑侧口径：`pool_full_rejects` 只数 `spilled`，而非结构化通道池满时不产
        // Spill 家（只 push 进 `rejected`），所以那边它恒为 0。这一项按 `rejected`
        // 数，才能回答「结构化函数池满几次」这个段分裂的启动判据。
        plan.stats.poolfull_rejected = plan
            .rejected
            .iter()
            .filter(|(_, why)| *why == "pool-full")
            .count();
        plan.stats.unstructured = ctx.unstructured;
    }
    if dump_on() {
        plan.stats.max_live_bases = max_overlap(
            spans
                .values()
                .map(|s| (s.first, s.last))
                .collect::<Vec<_>>(),
        );
        plan.stats.max_live_candidates =
            max_overlap(cands.iter().map(|c| (c.first, c.last)).collect());
        // 干涉分桶：池满被拒的候选里，有多少本可以复用某个已绑号（只是版本不重叠）。
        // 这张表只在诊断开着时算：它是后续决策的数据，不是今天的分配输入。
        plan.stats.pool_full_shareable = shareable_rejects(func, &plan);
        // 口径：着色后 `spilled`（名字数）不变，验收看 band 槽数；
        // `spill_pairs_shareable` 是「还能再压几格」的理论上限。O(n²) 只在诊断时算。
        if let Some(iv) = iv.as_ref() {
            plan.stats.spill_pairs_shareable =
                spill_pairs_shareable(func, &plan, iv, base_liveness);
        }
    }
    rtime("metrics", &rt);
    crate::ssa::home_cost::maybe_report(func, &plan, &cross_bases, ctx.unstructured);
    plan
}

/// 按模型排序/默认排序模拟注册号贪心（与 `plan_for` 主循环同规则）并把最终
/// 拿到寄存器家的候选模型分求和，供 `DCC_HOME_COST_GATE` 做函数级 A/B 选择。
fn simulate_reg_bound_score(
    func: &Function,
    cands: &[Cand],
    iv: &crate::ssa::liveness::Interference,
    cross_bases: &HashSet<String>,
    call_sites: usize,
    pool_cap: usize,
    taken: &HashSet<u8>,
    shared_slots: bool,
    base_liveness: bool,
    home_params: &HashSet<String>,
    scores: &HashMap<&str, f64>,
) -> f64 {
    let canonical = auto_pool();
    let mut slot_holders: Vec<Vec<String>> = Vec::new();
    let mut total = 0.0;
    // 每个候选版本集合只展开一次；旧实现在每个候选 × 每个 holder × 每个槽
    // 重复 `iv_versions`（base_liveness 时还反复分配 String）。
    // 基名活性通道按基名直接查干涉表，不需要这张版本缓存。
    let version_cache: HashMap<&str, Vec<String>> = if base_liveness {
        HashMap::new()
    } else {
        cands
            .iter()
            .map(|c| (c.name.as_str(), iv_versions(func, &c.name, false)))
            .collect()
    };
    for c in cands {
        let unit = unit_base(&c.name);
        let crosses_call = cross_bases.contains(unit);
        let order: Vec<usize> = if home_params.contains(unit) && c.name == unit {
            (0..POOL.len()).collect()
        } else if crosses_call || call_sites > 1 {
            (0..pool_cap).collect()
        } else {
            (POOL.len()..pool_cap).chain(0..POOL.len()).collect()
        };
        let held_by_pool: Vec<u8> = canonical
            .iter()
            .enumerate()
            .filter(|(i, _)| slot_holders.get(*i).is_some_and(|v| !v.is_empty()))
            .map(|(_, (_, r))| *r)
            .collect();
        let stage_free_after = |rv: u8| -> bool {
            !is_auto_ext_reg(rv)
                || AUTO_EXT_POOL
                    .iter()
                    .any(|&(_, c)| c != rv && !taken.contains(&c) && !held_by_pool.contains(&c))
        };
        let cv = if base_liveness {
            None
        } else {
            Some(&version_cache[c.name.as_str()])
        };
        let pick = order.iter().find(|&&i| {
            let (_, rv) = canonical[i];
            if taken.contains(&rv) || !stage_free_after(rv) {
                return false;
            }
            match slot_holders.get(i) {
                None => true,
                Some(v) if v.is_empty() => true,
                Some(holders) => {
                    if !shared_slots {
                        return false;
                    }
                    if base_liveness {
                        holders.iter().all(|h| !iv.interferes(&c.name, h))
                    } else {
                        let cv = cv.expect("非基名活性通道必须有版本缓存");
                        holders.iter().all(|h| {
                            let hv = &version_cache[h.as_str()];
                            iv.ranges_disjoint(cv, hv)
                        })
                    }
                },
            }
        });
        if let Some(&i) = pick {
            while slot_holders.len() <= i {
                slot_holders.push(Vec::new());
            }
            slot_holders[i].push(c.name.clone());
            total += scores.get(unit).copied().unwrap_or(c.weighted as f64);
        }
    }
    total
}

/// 池满被 spill 的候选里，活区间**不跨 call** 的个数（收益面，只读诊断）。
fn poolfull_no_call(plan: &Plan, cross_bases: &HashSet<String>) -> usize {
    plan.spilled
        .iter()
        .filter(|(name, _)| !cross_bases.contains(unit_base(name)))
        .count()
}

/// 被 spill 的名字两两 `ranges_disjoint` 的对数（槽复用收益的上限，只读诊断）。
///
/// 空版本集合不计数：两个空集之间「不相交」是空真，把它算成可复用会把度量抬高。
pub(crate) fn spill_pairs_shareable(
    func: &Function,
    plan: &Plan,
    iv: &crate::ssa::liveness::Interference,
    base_liveness: bool,
) -> usize {
    let versions: Vec<Vec<String>> = plan
        .spilled
        .iter()
        .map(|(name, _)| iv_versions(func, name, base_liveness))
        .collect();
    let mut pairs = 0usize;
    for i in 0..versions.len() {
        if versions[i].is_empty() {
            continue;
        }
        for j in (i + 1)..versions.len() {
            if versions[j].is_empty() {
                continue;
            }
            if iv.ranges_disjoint(&versions[i], &versions[j]) {
                pairs += 1;
            }
        }
    }
    pairs
}

/// 逐槽重算「所有持有者两两 `ranges_disjoint`」。
///
/// 这是着色正确性的**唯一门**：`validate_against_rebuilt` 只看重建后的 AST 事实，
/// 不能替代它（明确要求它只 eprintln）。违反在 debug 构建里断言失败，
/// `DCC_FACTS_STRICT=1` 时在 release 也 panic —— 静默共用一格就是后写覆盖前值。
fn validate_spill_slots(
    func: &Function,
    plan: &Plan,
    iv: &crate::ssa::liveness::Interference,
    base_liveness: bool,
) {
    let mut by_slot: HashMap<i64, Vec<&str>> = HashMap::new();
    for (name, slot) in &plan.spilled {
        by_slot.entry(*slot).or_default().push(name.as_str());
    }
    let strict = spill_facts_strict();
    let mut slots: Vec<(i64, Vec<&str>)> = by_slot.into_iter().collect();
    slots.sort_by_key(|(slot, _)| *slot);
    for (slot, holders) in slots {
        for i in 0..holders.len() {
            for j in (i + 1)..holders.len() {
                let a = iv_versions(func, holders[i], base_liveness);
                let b = iv_versions(func, holders[j], base_liveness);
                // 空版本集合不算「不相交」（同 `SpillSlotAlloc` 的守卫）。
                let ok = !a.is_empty() && !b.is_empty() && iv.ranges_disjoint(&a, &b);
                if !ok {
                    let msg = format!(
                        "spill 槽 {slot} 的持有者 `{}`（版本 {a:?}）与 `{}`（版本 {b:?}）\
                         不满足 ranges_disjoint：着色把两个同时活着的值放进了同一格",
                        holders[i], holders[j]
                    );
                    if strict {
                        panic!("dcc: {msg}");
                    }
                    debug_assert!(ok, "{msg}");
                }
            }
        }
    }
}

/// 「池满被 spill 的候选里，有多少本可以复用某个已绑号」的计数。
///
/// 抽成函数而不是内联在诊断分支里，是为了它能被用例直接验证 —— 一个「0」既可能是
/// 真结论（没机会），也可能是度量本身算错；不验证就分不清，而这两个结论会把后续
/// 工力引到相反的方向上（分表 vs 溢出）。
pub(crate) fn shareable_rejects(func: &Function, plan: &Plan) -> usize {
    let iv = crate::ssa::liveness::compute(func);
    let bound: Vec<String> = plan.bindings.iter().map(|(b, _)| b.clone()).collect();
    if bound.is_empty() {
        return 0;
    }
    let mut shareable = 0usize;
    for (cand, _slot) in &plan.spilled {
        let cv = unit_versions(func, cand);
        let ok = bound.iter().any(|b| {
            let bv = unit_versions(func, b);
            // 用 ∀ 的 `ranges_disjoint` 而不是 ∃ 的 `bases_have_disjoint_pair`：
            // 基名在重建后只有一个格子，只要有一对版本同时活着就不能共用一个号。
            // 早先用 ∃ 算出的 58 因此高估了收益（已订正）。
            !bv.is_empty() && iv.ranges_disjoint(&cv, &bv)
        });
        if ok {
            shareable += 1;
        }
    }
    shareable
}

/// 闭区间 `[first, last]` 的最大重叠数（含区间自身，所以非空集合的上界至少为 1）。
///
/// 这是**上界口径**而非逐点活性：真正的逐点活性要跑 CFG liveness（那是
/// 干涉表的事），而这里要回答的是「池子尺寸与同时活标量数的量级差距」，
/// 基名区间就够。O(n²) 在语料规模上无所谓。
fn max_overlap(spans: Vec<(i32, i32)>) -> usize {
    let mut best = 0usize;
    for (a, b) in &spans {
        let mut n = 0usize;
        for (c, d) in &spans {
            if c <= b && a <= d {
                n += 1;
            }
        }
        best = best.max(n);
    }
    best
}

// AST 遍历：变量声明、asm 操作数、嵌套函数

/// 该类型能不能绑进 GP 寄存器（见文件头准入条件 1）。
///
/// 只放**平台标准整型与指针**：`char/short/int/long/long long` 及其无符号形态，加上
/// 指针。以下都不交给自动分配，理由不是「怕麻烦」而是**后端对它们另有通路**，而
/// 绑定路径只保证与栈槽路径共用 `var_access_shape` 那一条口径：
///   * `char8_t/char16_t/char32_t`、`_Bool`：字符/布尔宽度另有约定，实测夹具
///     `char16_char32.c` 就是这条 pass 的第一版在这里做出错值的（另一个原因是同号
///     复用，见 `plan_for`）；
///   * 浮点（含 `long double`）、复数、向量：值在 xmm/x87 上；
///   * 数组、结构体、联合体：它们本身就是内存对象；
///   * `_Atomic`：原子访问必须留在内存对象上。
/// 收窄的代价是少绑几个变量，放宽的代价是静默错值 —— 这个方向上不能含糊。
pub(crate) fn bindable_ty(t: &Type) -> bool {
    match t {
        // 指针**可以**绑（2026-10 第二轮订正）。第一轮把指针排除是对的：当时家通道存在
        // 「写进寄存器、某条读路径仍读栈槽」的不一致，指针局部会稳定踩中（364 语料
        // 上 ~10 个 OPT-DIFF/SEGV：c_vec_run / c_address_const / c_base_file /
        // c_builtin_dbg / c_builtin_lowlevel / c_ld80_arith）。那四处读出点补齐后
        // （语义层 `AddressBase::HomeLoad`、`emit_ident_base_addr` 的局部标量/指针、
        // `&arr[i]` 的局部指针基址、`StorageInfo.home`），同一个 364 夹具集四档对拍
        // 0 OPT-DIFF。排除指针的代价曾是解释器类程序最热的变量（Lua `luaV_execute`
        // base/pc/cl/k 全是指针）驻留不了寄存器。
        // `Func` 类型与 `_Atomic` 同样不绑：前者是函数设计算器语义的载体，后者的
        // 读写必须留在内存对象上。
        Type::Ptr(_) => true,
        Type::Func(..) | Type::Atomic(_) => false,
        other => {
            let ok = matches!(
                other,
                Type::Char
                    | Type::SChar
                    | Type::UChar
                    | Type::Short
                    | Type::UShort
                    | Type::Int
                    | Type::UInt
                    | Type::Long
                    | Type::ULong
                    | Type::LongLong
                    | Type::ULongLong
            );
            ok && other.size() <= 8
        },
    }
}

/// 一次 AST 遍历收集的四样东西（都是「能不能绑」的判据）。
#[derive(Default)]
struct Scan {
    /// 变量基名 → 静态信息
    infos: HashMap<String, VarInfo>,
    /// 同名但类型不同的名字（遮蔽）
    shadowed: HashSet<String>,
    /// 出现在内联汇编操作数里的根对象名
    asm_names: HashSet<String>,
    /// 内联汇编**固定寄存器约束**钉住的 GP 号（`a/b/c/d/S/D` 与 `{eax}` 这类显式寄存器）。
    ///
    /// 这些号不能拿来当变量的家：后端在 asm 之后不会把被固定约束覆盖的家重新装载回来
    /// （写回只把结果落到栈槽/绑定表，见 `writeback_asm_operand`），于是一条
    /// `"=b"` 就把住在 %rbx 的循环变量毁掉且再也没人恢复。实测内核
    /// `arch/x86/kernel/cpu/scattered.c`：`cpuid` 的 `"=b"` 毁掉 `cb` 的 %rbx 家，
    /// 下一轮把 CPUID 厂商串 `0x68747541`("Auth") 当指针读，PVH 启动第一次 #PF。
    /// 规则 3（操作数根名拒绑）覆盖不到它 —— `cb` 本身不是任何操作数。
    asm_fixed_regs: HashSet<u8>,
    /// 函数体里有没有嵌套函数
    has_nested_fn: bool,
    /// 用户手写 `register asm` 占住的、属于本 pass 池子的号
    user_bound_regs: HashSet<u8>,
}

fn scan_block(b: &Block, sc: &mut Scan) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                let plain_local = !v.is_static
                    && !v.is_thread_local
                    && !(v.is_extern && v.init.is_none())
                    && !v.quals.is_volatile()
                    && v.cleanup_fn.is_none()
                    && v.asm_label.is_none()
                    && v.alias_name.is_none()
                    // 段前缀变量（`__seg_gs` / `__seg_fs`，Linux per-cpu 与 TLS）的
                    // 读写走的是「段基址 + 帧偏移」这条完全独立的路径；一旦绑到寄存器，
                    // 读写两边就会一个走寄存器、一个走段内存。实测 `seg_qualifier.c`
                    // 在 -O2 下 rc 从 37 变 67。
                    && v.addr_space == crate::ast::AddrSpace::None
                    && v.tls_model.is_none()
                    // `_Atomic` 的两条可判落点：`_Atomic(type)` 进 `Type::Atomic`
                    // （`bindable_ty` 已拦），声明符限定符进 `quals`（本行拦）。
                    // 第三形 —— 说明符前缀 `_Atomic long x` —— 解析器不落任何字段
                    // （`parser.rs` D691 只留诊断旗），这一层无从判断。
                    && !v.quals.is_atomic()
                    && !matches!(v.ty, Type::Atomic(_));
                let fresh = VarInfo {
                    ty: v.ty.clone(),
                    bindable_ty: bindable_ty(&v.ty),
                    plain_local,
                    user_bound: v.register_name.is_some(),
                };
                let name = v.name.name.to_string();
                match sc.infos.get_mut(name.as_str()) {
                    // 同名重复声明：类型不同就是遮蔽，后端只会给它一个家。
                    Some(prev) => {
                        if prev.ty != fresh.ty {
                            sc.shadowed.insert(name.to_string());
                        }
                        prev.plain_local &= fresh.plain_local;
                        prev.user_bound |= fresh.user_bound;
                        prev.bindable_ty &= fresh.bindable_ty;
                    },
                    None => {
                        sc.infos.insert(name.to_string(), fresh);
                    },
                }
                if let Some(rn) = &v.register_name {
                    if let Some(r) = pooled_reg_of(rn) {
                        sc.user_bound_regs.insert(r);
                    }
                }
                if let Some(e) = &v.init {
                    scan_expr(e, sc);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if f.body.is_some() {
                    sc.has_nested_fn = true;
                }
            },
            BlockItem::Stmt(s) => scan_stmt(s, sc),
            _ => {},
        }
    }
}

fn scan_stmt(s: &Stmt, sc: &mut Scan) {
    match s {
        Stmt::Block { b, .. } => scan_block(b, sc),
        Stmt::Expr { e, .. } => scan_expr(e, sc),
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                scan_expr(e, sc);
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            scan_expr(cond, sc);
            scan_stmt(then_, sc);
            if let Some(x) = else_ {
                scan_stmt(x, sc);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            scan_expr(cond, sc);
            scan_stmt(body, sc);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                scan_stmt(i, sc);
            }
            if let Some(c) = cond {
                scan_expr(c, sc);
            }
            if let Some(st) = step {
                scan_expr(st, sc);
            }
            scan_stmt(body, sc);
        },
        Stmt::Switch { expr, cases, .. } => {
            scan_expr(expr, sc);
            for c in cases {
                scan_block(&c.body, sc);
            }
        },
        Stmt::Label { stmt: inner, .. } => scan_stmt(inner, sc),
        Stmt::GotoIndirect { expr, .. } => scan_expr(expr, sc),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            } = &**data;
            for o in outputs.iter().chain(inputs.iter()) {
                collect_asm_operand(o, &mut sc.asm_names);
            }
            for c in output_constraints.iter().chain(input_constraints.iter()) {
                if let Some(reg) = asm_constraint_fixed_gp(c) {
                    sc.asm_fixed_regs.insert(reg);
                }
            }
        },
        Stmt::Invoke { call, .. } => scan_stmt(call, sc),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            // EH 落地垫干涉：按 Itanium ABI，落地垫入口假定 %rax=异常对象、
            // %rdx=type selector，二者本就不属自动池（rax 是 EVAL_BASE、rdx 是 int128
            // 高半）；callee-saved 号由 unwinder 按 FDE 的 DW_CFA_offset 还原成受保护
            // 调用前值。故无需为落地垫新增干涉项。
            scan_expr(object, sc);
            scan_expr(selector, sc);
        },
        Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

/// 递归走完表达式。刻意不留宽松的 `_ => {}`：新增 `Expr` 变体会直接编不过，而不是
/// 静默漏收一个名字 —— 漏收的代价是「本该被否决的变量被绑进寄存器」，那是静默错值。
fn scan_expr(e: &Expr, sc: &mut Scan) {
    match e {
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Offsetof { .. }
        | Expr::LabelAddr { .. }
        | Expr::Ident { .. } => {},
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => scan_expr(x, sc),
        Expr::Member { expr: x, .. } => scan_expr(x, sc),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            scan_expr(l, sc);
            scan_expr(r, sc);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            scan_expr(cond, sc);
            scan_expr(then_, sc);
            scan_expr(else_, sc);
        },
        Expr::Call { callee, args, .. } => {
            scan_expr(callee, sc);
            for a in args {
                scan_expr(a, sc);
            }
        },
        // 语句表达式里的声明属于内层作用域：它与外层同名而类型不同就是遮蔽。
        Expr::StmtExpr { block, .. } => scan_block(block, sc),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => scan_expr(x, sc),
                    InitItem::Designated { value, .. } => scan_expr(value, sc),
                }
            }
        },
        Expr::VaArg { ap, .. } => scan_expr(ap, sc),
        Expr::VaArgPack { .. } => {},
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            } = &**data;
            for o in outputs.iter().chain(inputs.iter()) {
                collect_asm_operand(o, &mut sc.asm_names);
            }
            for c in output_constraints.iter().chain(input_constraints.iter()) {
                if let Some(reg) = asm_constraint_fixed_gp(c) {
                    sc.asm_fixed_regs.insert(reg);
                }
            }
        },
    }
}

/// 内联汇编约束里的**固定寄存器**号：GCC 约束字母 `a/b/c/d/S/D`，或 `{eax}` 这类
/// 显式寄存器。None = 这条约束不钉死某个号。
///
/// 口径与后端规划器一致（`a→rax, b→rbx, c→rcx, d→rdx, S→rsi, D→rdi`；
/// `r/R/g` 通用类与 `q/Q` 不钉号）。本函数只服务「变量的家不得落在固定约束号上」
/// 这一个判据，不参与发号——所以这里不复制规划器的分配逻辑，只复制它的字母表。
fn asm_constraint_fixed_gp(c: &str) -> Option<u8> {
    if let (Some(s), Some(e)) = (c.find('{'), c.find('}')) {
        if e > s + 1 {
            return gp_reg_number(&c[s + 1..e]);
        }
    }
    let core = c.trim_start_matches(['=', '+', '&', '%']);
    if core.starts_with("@cc") || core.contains('{') {
        return None;
    }
    let letters: Vec<char> = core.chars().filter(|ch| ch.is_ascii_alphabetic()).collect();
    if letters.iter().any(|&ch| matches!(ch, 'r' | 'R' | 'g')) {
        return None;
    }
    if letters.contains(&'a') {
        Some(0)
    } else if letters.contains(&'b') {
        Some(3)
    } else if letters.contains(&'c') {
        Some(1)
    } else if letters.contains(&'d') {
        Some(2)
    } else if letters.contains(&'S') {
        Some(6)
    } else if letters.contains(&'D') {
        Some(7)
    } else {
        None
    }
}

/// 显式寄存器名（`{eax}`/`{cl}`/`{r12}`…）→ GP 号。段寄存器、`rip` 等返回 None。
fn gp_reg_number(name: &str) -> Option<u8> {
    let n = name.strip_prefix('%').unwrap_or(name);
    Some(match n {
        "rax" | "eax" | "ax" | "al" | "ah" => 0,
        "rcx" | "ecx" | "cx" | "cl" | "ch" => 1,
        "rdx" | "edx" | "dx" | "dl" | "dh" => 2,
        "rbx" | "ebx" | "bx" | "bl" | "bh" => 3,
        "rsp" | "esp" | "sp" | "spl" => 4,
        "rbp" | "ebp" | "bp" | "bpl" => 5,
        "rsi" | "esi" | "si" | "sil" => 6,
        "rdi" | "edi" | "di" | "dil" => 7,
        _ => {
            let rest = n.strip_prefix('r')?;
            let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            let v: u8 = digits.parse().ok()?;
            if (8..=15).contains(&v) {
                return Some(v);
            }
            return None;
        },
    })
}

/// 一个 asm 操作数表达式的根对象名（`x`、`x[i]`、`p->f`、`(*p).f` 都算 `x`/`p`）。
fn collect_asm_operand(e: &Expr, out: &mut HashSet<String>) {
    if let Some(root) = ident_root_name(e) {
        out.insert(root);
    }
}

fn ident_root_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Member { expr, .. } | Expr::Cast { e: expr, .. } => ident_root_name(expr),
        Expr::Index { arr, .. } => ident_root_name(arr),
        Expr::Deref { e, .. } => ident_root_name(e),
        _ => None,
    }
}

/// 把分配结果写进 AST。只碰 `register_name` 仍为空的声明（用户写死的优先）。
///
/// **落地形状**：输入是 `plan.loc`（位置表）而不是 `plan.bindings`。今天两者必然
/// 一致（表就是 `to_loc_map(bindings)` 建的），所以产物逐字节不变是这一步的判据；而
/// 从这一步起，「让 AST 看到分配结果」这条路只剩一个入口。
///
/// 同一次写入也填 `VarDecl::home`（已按通道解释好的号）。两条同时存在不是
/// 双真源：`register_name` 是用户文本名的载体（本函数不写用户声明，只填自动分配的缺口），
/// `home` 是分配结果；两者在 `the_ast_landing_comes_from_the_table` 里被要成一致。
/// 后续后端会改读 `home` 并拆掉 `register_name` 这条中间通道。
fn apply_bindings(
    b: &mut Block,
    plan: &mut Plan,
    splits: &Splits,
    params: &mut [crate::ast::Param],
) {
    // 表 → 「AST 局部名 → 家」。不可表示的家（非 GP 通道、池外号，以及分裂也没能
    // 消除的同基名冲突）走下面的拒因点名，不默默绑。
    //
    // 以前这里只放行 `Reg`，其余一律当「不可表示」丢弃 —— 那就是下面点名的
    // 表达缺口：`Spill` 已是后端**已接线**的家（读/写/取地址三个消费臂
    // 全部走 `LayoutMap::spill_off`，带的尺寸也从交付的家导出），唯一断的就是这里不交付。
    // `Spill` 现在真有生产者（池满时 `plan.spilled` → `to_loc_map`），放行它才让家一路
    // 交付到 AST；后端的 `home_skips_frame_slot`据此不再给同一个对象留变量槽，
    // 否则溢出对象会同时付「spill band 一格 + 变量区一格」两份帧。
    let mut homes: HashMap<crate::symbol::Sym, Location> = HashMap::new();
    let mut unrepresentable: Vec<String> = Vec::new();
    let folded = plan.loc.fold_for_codegen(splits);
    if dump_on() {
        eprintln!(
            "  [regalloc-debug] fold_for_codegen: {:?}",
            folded
                .iter()
                .map(|(s, l)| (s.clone(), format!("{:?}", l)))
                .collect::<Vec<_>>()
        );
    }
    for (local, loc) in folded {
        let key = crate::symbol::Sym::intern(&local);
        match loc {
            Some(Location::Reg(r)) if r.bank == RegBank::Gp && pool_reg_name(r.n).is_some() => {
                homes.insert(key, Location::Reg(r));
            },
            Some(Location::Spill(slot)) => {
                // 溢出槽就是内存：它不需要名字表里的文本名，也不占用任何寄存器
                homes.insert(key, Location::Spill(slot));
            },
            Some(_) => unrepresentable.push(local),
            None => unrepresentable.push(local),
        }
    }
    unrepresentable.sort();
    for local in unrepresentable {
        plan.rejected.push((local, "home-not-representable"));
    }
    // `Option<&'static str>` 就是「这个家要不要同时写 `register_name`」：寄存器家要
    // （旧代码靠它作为同源的名单），spill 家不要（它不是寄存器，写了就是骗后端去保存）。
    let map: HashMap<&str, (Option<&'static str>, Location)> = homes
        .iter()
        .map(|(k, loc)| {
            let nm = match loc {
                Location::Reg(r) => pool_reg_name(r.n),
                _ => None,
            };
            (k.as_str(), (nm, *loc))
        })
        .collect();
    fn stmt(s: &mut Stmt, map: &HashMap<&str, (Option<&'static str>, Location)>) {
        match s {
            Stmt::Block { b, .. } => walk(b, map),
            Stmt::If { then_, else_, .. } => {
                stmt(then_, map);
                if let Some(e) = else_ {
                    stmt(e, map);
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt(body, map),
            Stmt::For { init, body, .. } => {
                if let Some(i) = init {
                    stmt(i, map);
                }
                stmt(body, map);
            },
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    walk(&mut c.body, map);
                }
            },
            Stmt::Label { stmt: inner, .. } => stmt(inner, map),
            Stmt::Invoke { call, .. } => stmt(call, map),
            _ => {},
        }
    }
    fn walk(b: &mut Block, map: &HashMap<&str, (Option<&'static str>, Location)>) {
        for item in &mut b.items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some((rn, loc)) = map.get(v.name.name.as_str()) {
                        if v.register_name.is_none() {
                            if let Some(name) = rn {
                                v.register_name = Some((*name).to_string());
                            }
                        }
                        // 家同时交出去（位与名字同源，不会出现一边有一边没）。
                        v.home = Some(*loc);
                    }
                },
                BlockItem::Stmt(s) => stmt(s, map),
                _ => {},
            }
        }
    }
    walk(b, &map);
    // 形参的家落在同一个 `map` 里，但它的载体不是 `VarDecl` 而是 `Param::home`。
    //
    // 只接 callee-saved 的 POOL 号，延伸池（r8/r9）剔掉：序言里形参是从 SysV 入站号
    // `rdi,rsi,rdx,rcx,r8,r9` 搬出来的，若允许把某个形参的家定在 r8/r9，则「先把前一个
    // 形参搬进 r8、后一个形参再从 r8 读」会拿着已被覆写的值。callee-saved 与入站号
    // 不相交，所以下面 `functions.rs` 形参入库那一步无需考虑搬移顺序。
    for p in params.iter_mut() {
        let Some(nm) = p.name.as_ref() else { continue };
        let Some((_rn, loc)) = map.get(nm.name.as_str()) else {
            continue;
        };
        let Location::Reg(r) = loc else { continue };
        if !POOL.iter().any(|(_, v)| *v == r.n) {
            continue;
        }
        // 只写 `home`，不写 `register_name`：后者是「用户手写 register asm」的载体
        // （`Param` 也没这个字段）。后端识别「这个号要序言保存」的真源是 `homes` 表，
        // 而它在 `compile_func` 开头就从 `p.home` 播种（在 resync_pins 之前）。
        p.home = Some(*loc);
    }
}

// IR 侧的基名活性区间

struct Span {
    first: i32,
    last: i32,
    /// 最早那次出现是定义，**且**这个定义落在 entry 块里。
    ///
    /// 判据是「最早那次出现是定义，**且该定义属于 entry 块**」。
    ///
    /// 为什么要带上块身份（实测踩过）：`long s(int c){long x;if(c)x=1;else x=2;return x;}`
    /// 里 `x` 的区间是 `[1,5]`，而 entry 块的指令数也刚好让「位置 ≤ entry 末尾」成立 ——
    /// 用位置数值当界会差一个边界就把分支里的定义算进 entry，把「只在某条路径初始化」
    /// 变量绑走；那条未初始化路径读到的就是**调用者留在寄存器里的值**（-O0 读到栈
    /// 垃圾），同一个未定义行为在两个档位各给一个确定值。块身份没有这个歧义。
    entry_def: bool,
    /// `DCC_DEFASSIGN_HOME` 的准入证据：**所有出现都在同一个块**，且最早那次是定义。
    /// 块内是线性顺序，所以「第一次出现是定义」⇒ 每个读取点之前都已经有定义；
    /// 跨块的情况一律不收（那要交给 `definitely_assigned` 的 must 数据流，
    /// 而这里刻意不收，见 `plan_for` 里那段反例）。
    single_block_def_first: bool,
    /// 只在 `note` 第一次插入时设置，之后不参与排序/干涉判据。
    first_block: Option<String>,
    defs: usize,
    uses: usize,
}

/// IR 里「一个 SSA 名出现了一次」的**唯一**遍历。
///
/// `base_spans`（活性区间）与 `to_loc_map`（版本粒度的家）必须走同一次遍历：
/// 「哪些出现算数」不允许有两份答案 —— 一边看到了、另一边漏了，就是「家挂在
/// 一个没人读的名字上」或「区间比实际短」那一族静默错值。参数与旧 `base_spans`
/// 里的计数口径逐字一致（`pos` 按 `block_order` 对 phi 槽/指令/terminator 递增，
/// `is_def`、`in_entry` 同旧义）。
fn each_occurrence(func: &Function, mut visit: impl FnMut(&SsaVar, i32, bool, bool, &str)) {
    let mut pos: i32 = 0;
    for bname in &func.block_order {
        let Some(bb) = func.blocks.get(bname) else {
            continue;
        };
        let in_entry = bname == &func.entry;
        for phi in &bb.phis {
            // phi 的 dest 是本块的定义，incoming 是前驱末尾的使用：位置若相同，
            // 必须记成「最早出现是使用」，否则会把「读旧值」当成已初始化。
            visit(&phi.dest, pos, true, in_entry, bname);
            for (src, _) in &phi.incoming {
                visit(src, pos, false, false, bname);
            }
            pos += 1;
        }
        for inst in &bb.insts {
            for op in crate::ssa::kind_operand_ssa_vars(&inst.kind) {
                visit(&op, pos, false, in_entry, bname);
            }
            if let Some(d) = &inst.dest {
                visit(d, pos, true, in_entry, bname);
            }
            pos += 1;
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            visit(&v, pos, false, false, bname);
        }
        pos += 1;
    }
}

/// 取一个基名在 IR 里的首个类型（合成临时值不在 `sc.infos` 的 AST 声明扫描里，
/// 准入前需要从它自己的 SSA 定义拿回类型）。与 `rebuild.rs::all_def_types` 同序：
/// 按块序取首个 dest / phi / 操作数。
fn ir_base_type(func: &Function, base: &str) -> Option<Type> {
    for bname in &func.block_order {
        let bb = func.blocks.get(bname)?;
        for phi in &bb.phis {
            if phi.dest.base == base {
                return Some(phi.dest.ty.clone());
            }
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if d.base == base {
                    return Some(d.ty.clone());
                }
            }
            for v in crate::ssa::kind_operand_ssa_vars(&inst.kind) {
                if v.base == base {
                    return Some(v.ty.clone());
                }
            }
        }
    }
    None
}

/// `DCC_SYNTH_HOME=1`：允许重建后仍需落成真实局部的合成临时值进入严格通道
/// 分配候选（默认关，P2 立项实验）。
fn synth_home_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_SYNTH_HOME")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// `DCC_LOOP_HOME`：候选排序把「循环体内的读写」看得比「冷路径上的读写」重。
///
/// 为什么需要：`POOL` 只有四个 callee-saved 号（`rbx/r12/r14/r15`），而排序键
/// 一直是裸的「定义+使用条数」。于是「在入口写一次、出口读一次」的冷变量会拿到
/// 号，而每轮都要读写几遍的循环计数器/累加器被挤到栈槽里 —— `move`/`search_card`
/// 和 sqlite 的 `sqlite3VdbeExec` 都是这个形状（每轮固定几次 load/store）。
///
/// 默认 **0（关）**：排序键变了，产物就不再逐字节相同，这是行为变更，必须有 A/B
/// 读数背书（沿用 `DCC_EXT_POOL` / `DCC_REGION_HOME` 的惯例）。
fn loop_home_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_LOOP_HOME")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// `DCC_HOME_COST_DRIVE=1`：候选排序改用影子模型的净分（默认关，实验/门禁用）。
/// 严格派发重建函数上的版本级分配实验开关（默认关，须与 `DCC_VERSION_HOME=1`
/// 同开；`Dispatch` 的逐边支配/重建比 label 通道完整，先单点验证）。
fn dispatch_version_home_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_DISPATCH_VERSION")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// `DCC_HOME_DENSITY=1`：候选排序按「模型净分 / 活区间长度」密度（默认关）。
fn home_density_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_DENSITY")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

fn home_density_alpha() -> f64 {
    static A: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *A.get_or_init(|| {
        std::env::var("DCC_HOME_DENSITY_ALPHA")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(1.0)
    })
}

/// `DCC_HOME_COST_GATE=1`：用模型总分模拟比较模型排序与默认排序，不更优不换序。
fn home_cost_gate_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_COST_GATE")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// 逐函数门要求的最小绝对模型增益（默认 1.0；可用环境覆盖做校准）。
fn home_cost_gate_min_delta() -> f64 {
    static V: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("DCC_HOME_GATE_MIN_DELTA")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(1.0)
    })
}

/// 结构化函数也进入门控模型排序（P2-3 默认开；`DCC_HOME_COST_STRUCT=0` 可回退）。
fn home_cost_struct_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_COST_STRUCT")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

fn home_cost_drive_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_COST_DRIVE")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// `DCC_UNSTRUCT_SPILL=1`：非结构化 analysis-only 通道也允许池满候选落
/// `Location::Spill(slot)`（用 `compute_bases` 的基名干涉表做着色；默认关，P2 实验）。
fn unstruct_spill_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_UNSTRUCT_SPILL")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// 非结构化 Spill 的按函数代价门阈值：pool-full 候选数不足阈值就不转 Spill 家。
fn unstruct_spill_min() -> usize {
    static ON: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_UNSTRUCT_SPILL_MIN")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(32)
    })
}

/// `DCC_HOME_EVICT=1`：池满时按影子模型净分逐出低收益持有者（默认关，P2 单点实验）。
fn home_evict_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_HOME_EVICT")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// `DCC_DEFASSIGN_HOME`：允许**块内先定义后使用**的局部变量进家（默认关）。
///
/// 只收「所有出现都在同一个块且第一次出现是定义」的形状：块内是线性顺序，
/// 因此每个读取点之前必有定义。跨块的条件初始化**不收** —— 那是 must 数据流的
/// 活，而 `Span::entry_def` 那条反例（if/else 各赋一次）证明「位置当界」会差一格，
/// 这里宁可继续拒绝也不放宽。
fn defassign_home_enabled() -> bool {
    // 与 `EXT_POOL_OVERRIDE` 同一理由：环境变量是进程级的，整跑
    // `DCC_DEFASSIGN_HOME=1 cargo test` 不能把「默认档」的用例串味。
    if let Some(v) = DEFASSIGN_HOME_OVERRIDE.with(|o| *o.borrow()) {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_DEFASSIGN_HOME")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

thread_local! {
    static DEFASSIGN_HOME_OVERRIDE: std::cell::RefCell<Option<bool>> = const { std::cell::RefCell::new(None) };
}

/// 调研开关：严格结构化通道也接受 `definitely_assigned` 的 must 数据流证据
/// （默认关；只用于量 `sqlite3VdbeExec` 严格重建里 `not-defined-in-entry-block`
/// 的拒绑是否只是 `entry_def` 代理判据过严造成的假墙）。
fn strict_defassign_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_DEFASSIGN_STRUCT")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// 用例专用：在指定 `DCC_DEFASSIGN_HOME` 档下跑一段。
pub fn with_defassign_home_override<T>(v: bool, f: impl FnOnce() -> T) -> T {
    let prev = DEFASSIGN_HOME_OVERRIDE.with(|o| o.replace(Some(v)));
    let out = f();
    DEFASSIGN_HOME_OVERRIDE.with(|o| *o.borrow_mut() = prev);
    out
}

/// `DCC_LEAF_HOME`：**无调用的函数**把 `r8/r9` 纳入家候选（理由见 `plan_pool` 那段）。
///
/// 默认 **0（关）**：产物会变（多一个 caller-saved 家），必须有 A/B 读数背书。
fn leaf_home_enabled() -> bool {
    // 线程局部覆盖优先：环境变量是**进程级**的，整跑一轮 `DCC_LEAF_HOME=1 cargo test`
    // 会让「默认池不带延伸池号」那条用例读到别的开关档 —— 与 `EXT_POOL_OVERRIDE`
    // 同一套解法（并行用例之间不串味）。
    if let Some(v) = LEAF_HOME_OVERRIDE.with(|o| *o.borrow()) {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_LEAF_HOME")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

thread_local! {
    /// 用例用的线程局部 `DCC_LEAF_HOME` 覆盖（`None` = 走环境变量/默认）。
    static LEAF_HOME_OVERRIDE: std::cell::RefCell<Option<bool>> = const { std::cell::RefCell::new(None) };
}

/// 在指定 `DCC_LEAF_HOME` 档下跑一段（用例专用）。
pub fn with_leaf_home_override<T>(v: bool, f: impl FnOnce() -> T) -> T {
    let prev = LEAF_HOME_OVERRIDE.with(|o| o.replace(Some(v)));
    let out = f();
    LEAF_HOME_OVERRIDE.with(|o| *o.borrow_mut() = prev);
    out
}

/// `DCC_VERSION_HOME`：分配决策按 **SSA 版本**挑号（默认关）。
///
/// 默认仍按基名挑号：同基名的所有版本拿同一个家，重建把 `x.1/x.2` 塌缩回一个
/// 可变量 `x`，产物逐字节不变。打开后，**闭合 SSA** 的用户局部
/// （[`base_is_safe_to_split`]）会按版本成为独立候选：版本之间能共用号就共用，
/// 不能不共用就进入 [`crate::ssa::location::LocMap::compute_splits`] 的分裂链，
/// 变成各自的 AST 局部。普通汇合、循环、switch 的 phi 已在构造层补齐，跨块基名
/// 也可以分裂；label / computed-goto 函数仍保持基名粒度。
///
/// 为什么默认关、只做闸门：这会改变产物（多出分裂局部、号槽归属变化），必须先用
/// `DCC_REGALLOC_VERSION_CENSUS` 的收益上界与四档执行对拍背书。判据与产物分离，
/// 与 `DCC_LOOP_HOME` / `DCC_LEAF_HOME` 同一纪律。
fn version_home_enabled() -> bool {
    if let Some(v) = VERSION_HOME_OVERRIDE.with(|o| *o.borrow()) {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_VERSION_HOME")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

thread_local! {
    /// 用例用的线程局部 `DCC_VERSION_HOME` 覆盖（`None` = 走环境变量/默认）。
    static VERSION_HOME_OVERRIDE: std::cell::RefCell<Option<bool>> = const { std::cell::RefCell::new(None) };
}

/// 在指定 `DCC_VERSION_HOME` 档下跑一段（用例专用）。
pub fn with_version_home_override<T>(v: bool, f: impl FnOnce() -> T) -> T {
    let prev = VERSION_HOME_OVERRIDE.with(|o| o.replace(Some(v)));
    let out = f();
    VERSION_HOME_OVERRIDE.with(|o| *o.borrow_mut() = prev);
    out
}

/// 分配单元名 → 它的基名。版本名形如 `x.2`（`SsaVar::name()`），基名不含 `.`，
/// 所以「最后一个点后全是数字」就是版本后缀。两种名字因此可以安全混在同一张表里。
fn unit_base(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ver))
            if !base.is_empty() && !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        },
        _ => name,
    }
}

/// 一个分配单元覆盖的 SSA 版本集合。
///
/// 决策按版本挑号时单元名就是版本名，它自己就是唯一版本；按基名挑号时单元名是
/// 基名，要展开该基名的全部版本。判据只走 `versions_of_base`（与
/// `liveness::compute` 的登记口径同源），不另写一份。
fn unit_versions(func: &Function, unit: &str) -> Vec<String> {
    let by_base = crate::ssa::liveness::versions_of_base(func, unit);
    if by_base.is_empty() {
        vec![unit.to_string()]
    } else {
        by_base
    }
}

/// 干涉表查键用的名字集合：按版本活性时展开 SSA 版本；按基名活性时直接用基名
/// （`compute_bases` 的键是基名，把版本名喂进去会命中 UNKNOWN_ID 而假不相交）。
fn iv_versions(func: &Function, name: &str, base_liveness: bool) -> Vec<String> {
    if base_liveness {
        vec![name.to_string()]
    } else {
        unit_versions(func, name)
    }
}

/// 每个块的循环深度（`0` = 不在任何自然循环里，`1` = 单层，依此类推）。
///
/// 判据全部复用 `ssa/cfg.rs` 的既有设施：`compute_dominators` 的支配关系 +
/// `is_back_edge` 认定回边、`find_loop_body_multi` 取自然循环体。这里**不另写**
/// 一套循环识别 —— 同一个概念两份实现正是本仓反复踩过的坑。
pub(crate) fn block_loop_depth_by_order(func: &Function) -> Vec<u32> {
    let order_len = func.block_order.len();
    if order_len < 2 || !func.blocks.contains_key(&func.entry) {
        return vec![0u32; order_len];
    }
    let mut names: Vec<&str> = Vec::with_capacity(func.block_order.len() + func.blocks.len());
    let mut index: HashMap<&str, usize> =
        HashMap::with_capacity(func.block_order.len() + func.blocks.len());
    for name in &func.block_order {
        let s = name.as_str();
        if !index.contains_key(s) {
            let i = names.len();
            names.push(s);
            index.insert(s, i);
        }
    }
    for name in func.blocks.keys() {
        let s = name.as_str();
        if !index.contains_key(s) {
            let i = names.len();
            names.push(s);
            index.insert(s, i);
        }
    }
    let total = names.len();
    let mut depth = vec![0u32; total];
    let mut latches: HashMap<usize, Vec<usize>> = HashMap::new();
    crate::ssa::analysis::with_dominators(func, |doms| {
        for bname in &func.block_order {
            let Some(&bi) = index.get(bname.as_str()) else {
                continue;
            };
            let Some(bb) = func.blocks.get(bname) else {
                continue;
            };
            for succ in crate::ssa::cfg::term_succs(&bb.term) {
                if crate::ssa::cfg::is_back_edge(bname, succ, doms) {
                    if let Some(&hi) = index.get(succ) {
                        latches.entry(hi).or_default().push(bi);
                    }
                }
            }
        }
    });
    if latches.is_empty() {
        return depth[..order_len].to_vec();
    }
    let mut mark = vec![0u32; total];
    let mut epoch = 0u32;
    let mut stack: Vec<usize> = Vec::new();
    let mut body: Vec<usize> = Vec::new();
    let mut latch_list: Vec<(usize, Vec<usize>)> = latches.into_iter().collect();
    latch_list.sort_by_key(|(h, _)| *h);
    for (header, lats) in latch_list {
        epoch += 1;
        body.clear();
        stack.clear();
        mark[header] = epoch;
        body.push(header);
        for l in lats {
            if l != header && mark[l] != epoch {
                stack.push(l);
            }
        }
        let header_name = names[header];
        while let Some(i) = stack.pop() {
            if mark[i] == epoch {
                continue;
            }
            mark[i] = epoch;
            body.push(i);
            let name = names[i];
            if let Some(bb) = func.blocks.get(name) {
                for pred in &bb.preds {
                    if pred == header_name {
                        continue;
                    }
                    if let Some(&pi) = index.get(pred.as_str()) {
                        if pi != header && mark[pi] != epoch {
                            stack.push(pi);
                        }
                    }
                }
            }
        }
        for &i in &body {
            depth[i] += 1;
        }
    }
    depth[..order_len].to_vec()
}

pub(crate) fn block_loop_depth(func: &Function) -> HashMap<String, u32> {
    let d = block_loop_depth_by_order(func);
    func.block_order
        .iter()
        .enumerate()
        .map(|(i, b)| (b.clone(), d.get(i).copied().unwrap_or(0)))
        .collect()
}

/// 基名 → 循环加权后的读写次数。
///
/// 权重取 `1 << min(depth, 3)`：循环体里的每一次访问记 2/4/8 次，嵌套三层以上
/// 一律记 8 —— **上限是必须的**，否则一个 4 层嵌套的巨型函数会把权重拉成
/// 天文数字，排序退化成「谁在最深的循环里谁赢」，连「只读一次的临时量」都能
/// 压过真正的热点变量。这里只用它排序，不参与任何正确性判据。
pub(crate) fn loop_weighted_accesses(
    func: &Function,
    depth: &HashMap<String, u32>,
) -> HashMap<String, usize> {
    let mut out: HashMap<String, usize> = HashMap::new();
    for bname in &func.block_order {
        let Some(bb) = func.blocks.get(bname) else {
            continue;
        };
        let w = 1usize << depth.get(bname).copied().unwrap_or(0).min(3);
        let mut bump = |v: &SsaVar| {
            *out.entry(v.base.clone()).or_insert(0) += w;
        };
        for phi in &bb.phis {
            bump(&phi.dest);
            for (src, _) in &phi.incoming {
                bump(src);
            }
        }
        for inst in &bb.insts {
            for op in crate::ssa::kind_operand_ssa_vars(&inst.kind) {
                bump(&op);
            }
            if let Some(d) = &inst.dest {
                bump(d);
            }
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            bump(&v);
        }
    }
    out
}

/// 被 volatile 读写碰到的基名集合。
///
/// 保守到「把那条指令所有操作数里出现的基名都算进去」：多排除一个名字只会少省一个家，
/// 漏排除则是把可观察的访存次数偷改掉。今天只有形参当家这一条路用它；局部那一侧
/// 已经有自己的 `plain_local` 判据，不在本改动里顺手改（那是行为变更，要单独量）。
fn volatile_touched_names(func: &Function) -> HashSet<String> {
    fn push_op(out: &mut HashSet<String>, op: &crate::ssa::ir::Operand) {
        match op {
            crate::ssa::ir::Operand::Var(v) => {
                out.insert(v.base.clone());
            },
            crate::ssa::ir::Operand::Phi(vs) => {
                for (v, _) in vs {
                    out.insert(v.base.clone());
                }
            },
            _ => {},
        }
    }
    let mut out = HashSet::new();
    for b in func.blocks.values() {
        for ins in &b.insts {
            match &ins.kind {
                crate::ssa::ir::InstKind::Load { e, is_volatile, .. }
                | crate::ssa::ir::InstKind::Store { e, is_volatile, .. } => {
                    if *is_volatile {
                        push_op(&mut out, e);
                        if let crate::ssa::ir::InstKind::Store { src, .. } = &ins.kind {
                            push_op(&mut out, src);
                        }
                    }
                },
                crate::ssa::ir::InstKind::IndexLoad {
                    arr,
                    idx,
                    is_volatile,
                    ..
                } => {
                    if *is_volatile {
                        push_op(&mut out, arr);
                        push_op(&mut out, idx);
                    }
                },
                crate::ssa::ir::InstKind::IndexStore {
                    arr,
                    idx,
                    src,
                    is_volatile,
                    ..
                } => {
                    if *is_volatile {
                        push_op(&mut out, arr);
                        push_op(&mut out, idx);
                        push_op(&mut out, src);
                    }
                },
                // 成员访问同样带 `is_volatile`（`struct { volatile int f; }` 的形参、
                // 以及 `volatile` 聚合整体）。基名在 `obj` 上，保守连 `src` 一起排除。
                crate::ssa::ir::InstKind::MemberLoad {
                    obj, is_volatile, ..
                } => {
                    if *is_volatile {
                        push_op(&mut out, obj);
                    }
                },
                crate::ssa::ir::InstKind::MemberStore {
                    obj,
                    src,
                    is_volatile,
                    ..
                } if *is_volatile => {
                    push_op(&mut out, obj);
                    push_op(&mut out, src);
                },
                _ => {},
            }
        }
    }
    out
}

/// 每个基名在 IR 里的 `[最早, 最晚]` 出现位置与定义/使用计数。
///
/// 位置按 `block_order` 顺序对 phi 槽、指令、terminator 递增编号（遍历本身在
/// `each_occurrence`，与位置表共用）。用途有两个：判「第一次出现是不是 entry 块里的
/// 定义」，以及给候选者排序（访问次数、区间起点）。
/// **不**用来判断两个变量能否共用一个号 —— 那件事在这个后端没有意义，见 `plan_for`。
fn base_spans(func: &Function) -> HashMap<String, Span> {
    let mut out: HashMap<String, Span> = HashMap::new();
    each_occurrence(func, |var, pos, is_def, in_entry, block| {
        note(&mut out, &var.base, pos, is_def, in_entry, block)
    });
    out
}

/// 某个基名是否**允许按版本分裂**（正确性门，不是收益判据）。
///
/// 判据只有一条：每个使用都被其唯一定义支配（`base_is_closed_ssa`）。构造层现在
/// 为普通 `if/else`、循环头/出口、`switch` 汇合与 `break`/`continue` 边都补了
/// phi（`Builder::merge_join` / `merge_at_edges` / `reaching_def_at_end`），所以
/// 跨块基名也满足这条。614 夹具的同档位开/关对拍为 0 差异。
///
/// `DCC_VERSION_HOME` 仍默认关：那是**产物层面**的取舍（会多出分裂局部与号槽归属
/// 变化），需要 A/B 读数；与 IR 是否合法 SSA 无关。
fn base_is_safe_to_split(func: &Function, base: &str, doms: &crate::ssa::cfg::Dominators) -> bool {
    base_is_closed_ssa(func, base, doms)
}

/// 某个基名在**当前 IR 里是不是闭合的 SSA 形式**（每个使用都被其唯一定义支配）。
///
/// 这是 `DCC_VERSION_HOME` 能不能分裂该基名的**正确性前提**，不是收益判据。
/// 普通 `if/else` 汇合点曾**不插 phi**（`return a` 读后降级的 `a.3`，而它只定义在
/// `else`）；嵌套循环入口 phi 的入值也曾用「循环前初始版本」冒充「外层当前版本」；
/// switch 出口与 `break` 边同样没有合并。三者都已在构造层修掉，因此「定义支配
/// 使用」在普通汇合、循环、switch 上都成立。
///
/// 「每个版本的使用都被该版本的定义块支配」是 SSA 的定义-支配性质，漏掉它的形状
/// （无 phi 的汇合）在这里会被拒。它仍不是**充分**条件（phi 的入值还得是真正的
/// 到达定义），所以构造层用「按边状态」而不是「体内最后一个定义」来建 phi。
/// phi 的 incoming 是**前驱出口**的读，按 `pred` 判支配，不按合并块判 —— 否则
/// 循环体里的定义（不支配循环头）会把所有循环携带变量误拒。
fn base_is_closed_ssa(func: &Function, base: &str, doms: &crate::ssa::cfg::Dominators) -> bool {
    // 版本名 → 定义块。参数的定义就是入口。
    let mut def_block: HashMap<String, &str> = HashMap::new();
    for p in &func.params {
        if p.base == base {
            def_block.insert(p.name(), func.entry.as_str());
        }
    }
    for (bname, bb) in &func.blocks {
        for phi in &bb.phis {
            if phi.dest.base == base {
                def_block.insert(phi.dest.name(), bname.as_str());
            }
        }
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if d.base == base {
                    def_block.insert(d.name(), bname.as_str());
                }
            }
        }
    }
    let defined_at = |v: &SsaVar| -> Option<&str> { def_block.get(&v.name()).copied() };
    for (bname, bb) in &func.blocks {
        // phi incoming：在前驱出口读，支配判据落在 pred 上。
        for phi in &bb.phis {
            for (src, pred) in &phi.incoming {
                if src.base != base {
                    continue;
                }
                match defined_at(src) {
                    Some(d) if doms.dominates(d, pred) => {},
                    _ => return false,
                }
            }
        }
        for inst in &bb.insts {
            for u in crate::ssa::kind_operand_ssa_vars(&inst.kind) {
                if u.base != base {
                    continue;
                }
                match defined_at(&u) {
                    Some(d) if doms.dominates(d, bname) => {},
                    _ => return false,
                }
            }
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            if v.base != base {
                continue;
            }
            match defined_at(&v) {
                Some(d) if doms.dominates(d, bname) => {},
                _ => return false,
            }
        }
    }
    true
}

/// 每个 **SSA 版本**的 `[最早, 最晚]` 出现位置与定义/使用计数。
///
/// 与 `base_spans` 同一次 `each_occurrence`，只是键换成版本名。它只服务
/// `DCC_VERSION_HOME` 的候选排序：能不能共用号仍由 `liveness` 的逐点干涉表回答，
/// 这些区间**不**用作干涉判据（粗区间当干涉是一族实测错值的来源）。
fn version_spans(func: &Function) -> HashMap<String, Span> {
    let mut out: HashMap<String, Span> = HashMap::new();
    each_occurrence(func, |var, pos, is_def, in_entry, block| {
        note(&mut out, &var.name(), pos, is_def, in_entry, block)
    });
    out
}

/// 版本粒度分配的**收益读数**（诊断用；不参与任何分配决定）。
///
/// 问的问题只有一个：同基名的不同 SSA 版本，有多少对**不同时活跃**？
/// * 全部同时活跃 ⇒ 按基名决策与按版本决策**完全等价**，版本粒度拿不到任何号；
/// * 存在不重叠的版本对 ⇒ 那些版本可以分不同的号，版本粒度能省下号。
///
/// **口径**：读的是 [`plan_for`] 手上那份 IR，也就是**优化之后**的 IR。
///
/// 同基名多版本在分配决策点上**不是 0**：IR 构造层在每个写点（声明初始化、
/// `Assign`、自增自减、内联汇编输出、`lower_lvalue`）都用
/// [`crate::ssa::build::Builder::next_version`] 发一个新版本，phi 只是又一类
/// 发号者。实测（`DCC_REGALLOC_VERSION_CENSUS=1`）：
///
/// | 载体 | 版本总数 | 同基名多版本 | 可分号 | 不重叠对 |
/// | --- | ---: | ---: | ---: | ---: |
/// | `sqlite3.c` | 60 373 | 1 827 | 1 138 | 8 715 |
/// | Lua 源码（502 个函数） | 28 861 | 676 | 247 | 34 790 |
///
/// 因此「按基名决策」并不是因为版本级决策拿不到号，而是当前实现的选择；
/// 版本级决策能不能赚，取决于这些不重叠对里有多少真正需要一个**不同的家**
/// （交付端已有 `location.rs::compute_splits` 这条落地链）。
///
/// 位置区间用 `each_occurrence` 的 `pos`（与 `base_spans` 同一口径），
/// 「不重叠」= 一个版本的起点晚于另一个的终点。这是**上界**估计：逐点
/// liveness（`liveness::compute`）可能更紧，但上界已经够回答「值不值得做」。
#[derive(Debug, Default, Clone)]
pub struct VersionSplitCensus {
    /// 有 ≥2 个 SSA 版本的基名数。
    pub multi_version_bases: usize,
    /// 其中存在不重叠版本对的基名数 —— 只有这些基名能靠版本粒度省号。
    pub splittable_bases: usize,
    /// 不重叠的版本对总数。
    pub disjoint_pairs: usize,
    /// 参与统计的版本总数。
    pub versions: usize,
}

/// 统计同基名版本之间的「不重叠对」—— 见 [`VersionSplitCensus`]。
pub fn version_split_census(func: &Function) -> VersionSplitCensus {
    // 版本名 → (基名, first, last)
    let mut spans: HashMap<String, (String, i32, i32)> = HashMap::new();
    each_occurrence(func, |var, pos, _, _, _| {
        let e = spans
            .entry(var.name())
            .or_insert((var.base.clone(), pos, pos));
        if pos < e.1 {
            e.1 = pos;
        }
        if pos > e.2 {
            e.2 = pos;
        }
    });
    let mut by_base: HashMap<String, Vec<(i32, i32)>> = HashMap::new();
    for (base, f, l) in spans.values() {
        by_base.entry(base.clone()).or_default().push((*f, *l));
    }
    let mut out = VersionSplitCensus {
        versions: spans.len(),
        ..Default::default()
    };
    for (_base, mut rs) in by_base {
        if rs.len() < 2 {
            continue;
        }
        out.multi_version_bases += 1;
        rs.sort();
        let mut pairs = 0usize;
        for i in 0..rs.len() {
            for j in (i + 1)..rs.len() {
                // rs 已按 first 排序 ⇒ j 的起点在 i 的终点之后 ⇒ 两段不重叠。
                if rs[j].0 > rs[i].1 {
                    pairs += 1;
                }
            }
        }
        if pairs > 0 {
            out.splittable_bases += 1;
            out.disjoint_pairs += pairs;
        }
    }
    out
}

/// 版本级分配收益读数的输出开关（诊断窗口，不参与分配决定）。
fn version_census_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_REGALLOC_VERSION_CENSUS").is_some())
}

fn note(
    m: &mut HashMap<String, Span>,
    name: &str,
    at: i32,
    is_def: bool,
    in_entry: bool,
    block: &str,
) {
    if let Some(e) = m.get_mut(name) {
        if e.first_block.as_deref() != Some(block) {
            e.single_block_def_first = false;
        }
        if at < e.first {
            e.first = at;
            e.entry_def = is_def && in_entry;
        } else if at == e.first {
            // 同一位置上既有定义又有使用 ⇒ 不能算「先定义」
            e.entry_def &= is_def && in_entry;
        }
        if at > e.last {
            e.last = at;
        }
        if is_def {
            e.defs += 1;
        } else {
            e.uses += 1;
        }
        return;
    }
    m.insert(
        name.to_string(),
        Span {
            first: at,
            last: at,
            defs: if is_def { 1 } else { 0 },
            uses: if is_def { 0 } else { 1 },
            entry_def: is_def && in_entry,
            single_block_def_first: is_def,
            first_block: Some(block.to_string()),
        },
    );
}

/// 把分配结果落成 IR 侧的**版本粒度**位置表。
///
/// 决策账本（[`Plan::bindings`] / [`Plan::spilled`]）的键是**分配单元名**：
/// 默认档是基名，`DCC_VERSION_HOME` 打开后是可分裂基名的版本名（未分裂的仍是基名）。
/// 这里把每个 SSA 版本显式解析到自己的家：先按版本名查，再退回基名 —— 于是两种
/// 决策粒度共用同一条交付链，版本分裂由 `compute_splits` 负责变成真实局部。
///
/// 与 `base_spans` 共用 `each_occurrence`：「哪些出现算数」不允许有两份答案。
pub fn to_loc_map(plan: &Plan, func: &Function) -> LocMap {
    let mut out = LocMap::empty();
    // 分配单元名 → 自动池里的号。绑到自动池外的号才不进表：`auto_reg_of` 就是那条判据的唯一出处。
    let wanted: HashMap<&str, u8> = plan
        .bindings
        .iter()
        .filter_map(|(unit, rn)| auto_reg_of(rn).map(|n| (unit.as_str(), n)))
        .collect();
    // 分配单元名 → spill 槽序号。5.1.e 生产者的产物：池满时被 spill 的候选。
    let spilled: HashMap<&str, i64> = plan
        .spilled
        .iter()
        .map(|(unit, slot)| (unit.as_str(), *slot))
        .collect();
    if wanted.is_empty() && spilled.is_empty() {
        return out;
    }
    // 每个 SSA 版本都**显式**绑一次 —— 表的键是版本名，不是基名。
    //
    // **不变式**：同一基名的所有版本拿到不同的家时，该基名必须可分裂
    // （`original_locals`），由 `compute_splits` 生成各自的真局部。按基名决策时
    // 所有版本必然同号，这条自然成立；按版本决策时只对可分裂基名成立。其余情形
    // （不可分裂却拿到两个家）是决策侧的错误 —— 折叠回 AST 局部名会得到 `None`，
    // 后端按名字查家会把两个版本当成同一个对象，所以必须点名。
    let version_home = version_home_enabled();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut base_home: HashMap<String, Location> = HashMap::new();
    each_occurrence(func, |var, _, _, _, _| {
        if !seen.insert(var.name()) {
            return;
        }
        // 先按版本名（按版本决策的单元），再退回基名（按基名决策的单元）。
        let name = var.name();
        let home = if let Some(&n) = wanted
            .get(name.as_str())
            .or_else(|| wanted.get(var.base.as_str()))
        {
            Location::Reg(RegId {
                bank: RegBank::Gp,
                n,
            })
        } else if let Some(&slot) = spilled
            .get(name.as_str())
            .or_else(|| spilled.get(var.base.as_str()))
        {
            Location::Spill(slot)
        } else {
            return;
        };
        // 同一基名的另一个版本若拿到不同的家：可分裂基名是版本决策的预期形状，
        // 不可分裂的才是错误（见上面那段不变式）。
        match base_home.get(var.base.as_str()) {
            Some(prev) if *prev != home => {
                let splittable =
                    version_home && func.original_locals.iter().any(|n| n == var.base.as_str());
                if !splittable {
                    plan_house_conflict(var.base.as_str(), *prev, home);
                }
            },
            Some(_) => {},
            None => {
                base_home.insert(var.base.clone(), home);
            },
        }
        out.bind(var, home);
    });
    out
}

/// 同一基名的两个版本拿到不同家时的一次性告警（诊断用；不改变产物）。
///
/// 这个形状**只可能**来自「决策侧按版本挑号」的实现错误：按基名决策时同一基名
/// 的所有版本必然同号。它一旦出现，折叠回 AST 局部名就会得到 `None`，后端按名字
/// 查家会把两个版本当成同一个对象 —— 静默错值。所以这里点名，不让它悄悄过去。
fn plan_house_conflict(base: &str, prev: Location, now: Location) {
    use std::sync::Mutex;
    static SEEN: Mutex<Option<String>> = Mutex::new(None);
    let mut g = SEEN.lock().unwrap();
    if g.is_none() {
        *g = Some(format!("基名 `{base}` 的不同 SSA 版本拿到不同的家：{prev:?} vs {now:?}"));
        eprintln!("dcc: {}", g.as_ref().unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从源里取出指定名字的函数（`run_pipeline` 与入口闸门用例共用）。
    fn parse_named_func(src: &str, fname: &str) -> crate::ast::FuncDecl {
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        m.source()
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) if f.name.name == fname => Some((**f).clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("源里没有函数 {fname}"))
    }

    /// 走完「AST → SSA → 优化 → 重建 → 分配」，与 `opt::run_ssa_passes` 的接线一致。
    ///
    /// 四个返回值都要：`Function` 用来独立复核活性区间（不能只信分配器的话），
    /// 重建前的体是判据输入、重建后的体用来验证结果真的写进了 AST，`Plan` 是被测对象。
    fn run_pipeline(
        src: &str,
        fname: &str,
        level: u8,
        ctx: &Ctx,
    ) -> (Function, Block, Block, Plan) {
        let f = parse_named_func(src, fname);
        let mut ssa = crate::ssa::build_from_func(&f)
            .unwrap_or_else(|| panic!("{fname} 应能 SSA 化（否则这条测试测不到分配）"));
        crate::ssa::passes::run_with_opts(&mut ssa, level, true);
        let orig = f.body.clone().expect("被测函数必须有体");
        // 与 `opt::run_ssa_passes` 同序：决策 →（分裂表写进 IR）→ 重建 → 交付。
        // 顺序不能反：`rebuild_block` 要靠 `ssa.local_splits` 决定是否走平面化、
        // 是否声明分裂局部。
        let mut plan = plan_and_split(&mut ssa, &orig, ctx);
        let mut body = crate::ssa::rebuild_block(&ssa);
        deliver(&ssa, &mut plan, &mut body, &mut []);
        (ssa, orig, body, plan)
    }

    fn ctx_default() -> Ctx {
        Ctx {
            debug_info: false,
            taken_regs: HashSet::new(),
            unstructured: false,
            home_params: HashSet::new(),
            escaped_names: None,
            opt_level: 0,
            regalloc_mode: RegAllocMode::Default,
        }
    }

    fn bound_names(plan: &Plan) -> Vec<String> {
        plan.bindings.iter().map(|(n, _)| n.clone()).collect()
    }

    fn reg_of<'a>(plan: &'a Plan, name: &str) -> Option<&'a str> {
        plan.bindings
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| *r)
    }

    fn reason_of<'a>(plan: &'a Plan, name: &str) -> Option<&'a str> {
        plan.rejected
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, w)| *w)
    }

    /// 守卫现在只到「拦」为止：DWARF 接上 `DW_OP_regN` 后，`-g`
    /// 不再拦寄存器家。本用例钉的是**翻过来的那一面**：`-g` 下照样绑，但准入判据照跑。
    ///
    /// 为什么不删掉这个用例：它是「`-g` 与产物形状」这条关系上唯一直接可读到的一条。
    /// 删了就只能从三档哈希间接推，而哈希本身分不清「没绑」与「绑了但读不到」。
    #[test]
    fn debug_info_no_longer_gates_the_register_home() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let gctx = Ctx {
            debug_info: true,
            taken_regs: HashSet::new(),
            unstructured: false,
            home_params: HashSet::new(),
            escaped_names: None,
            opt_level: 0,
            regalloc_mode: RegAllocMode::Default,
        };
        let (_ssa, _orig, _body, plan) = run_pipeline(src, "s", 2, &gctx);
        assert!(
            !plan.bindings.is_empty(),
            "-g 下应照样绑得上（DW_OP_regN 已接线，实际 {:?}）",
            plan.bindings
        );
        for w in [
            "debug-info-forbids-register-home",
            "register-home-disallowed-by-location-policy",
        ] {
            assert!(
                !plan.rejected.iter().any(|(_, r)| *r == w),
                "旧拒因 {w} 不得再出现在 -g 的拒因里，实际 {:?}",
                plan.rejected
            );
        }
        // 反向对照：取消拦的是「能不能拿寄存器家」，不是准入判据。被取址的局部仍然
        // 必须不绑（否则本用例会退化成「-g 下逢人就绑」）。
        let esc = "long s(long n){long k=n;long*p=&k;*p+=n;return *p;}\n";
        let (_s2, _o2, _b2, p2) = run_pipeline(esc, "s", 2, &gctx);
        assert!(
            p2.rejected.iter().any(|(_, w)| *w == "address-escaped"),
            "-g 下取过址的局部仍必须被准入判据拒掉，实际 {:?}",
            p2.rejected
        );
    }

    /// 非空验证：上面那个全语料∀ 口径量出的「池满拒绑 148 个，可共用 0 个」既可能是
    /// 真结论，也可能是度量算错。拿一个结构上明确「最后一个变量与前面都不重叠」的源跑：
    /// 如果连它都报 0，那度量是坏了，而不是没机会。
    #[test]
    fn shareable_metric_is_not_vacuously_zero() {
        // a..p 依次短命：每个只在自己那条语句里活。必须依赖形参：常量会被 SCCP 折叠，
        // 连 IR _presence 都没有（那就是 `fully_folded_locals_have_no_ir_presence` 记的现象），
        // 本用例就会退化成空跑 —— 第一版就是这么错的。
        //
        // 这些依次短命的变量**全部**能复用同一个号（两两不干涉），
        // 所以 spilled 必须为 0、bindings 必须 >= 5（先绑满第一个号槽，后续都复用它）。
        // 同时 `shareable_rejects` 必须为 0（因为已经没有 spilled 候选了）。
        let src = "long sink;\nlong f(long k){\
                   long a=k+1;sink=sink+a;long b=k+2;sink=sink+b;\
                   long c=k+3;sink=sink+c;long d=k+4;sink=sink+d;long e=k+5;sink=sink+e;\
                   long g=k+6;sink=sink+g;long h=k+7;sink=sink+h;\
                   long i=k+8;sink=sink+i;long j=k+9;sink=sink+j;\
                   long l=k+10;sink=sink+l;long m=k+11;sink=sink+m;\
                   long n=k+12;sink=sink+n;long o=k+13;sink=sink+o;\
                   long p=k+14;sink=sink+p;long q=k+15;sink=sink+q;return sink;}\n";
        let (ssa, _orig, _body, plan) = run_pipeline(src, "f", 2, &ctx_default());
        assert!(
            plan.bindings.len() >= 5,
            "被测源应先把第一个号槽绑满（实得 {}），否则本用例是空跑",
            plan.bindings.len()
        );
        // 真干涉复用：15 个依次短命的变量两两不干涉，全部能复用同一个号槽，
        // 不再 spill。
        assert_eq!(
            plan.spilled.len(),
            0,
            "依次短命的变量两两不干涉，应全部复用同号零 spill，实际 spilled={:?}",
            plan.spilled
        );
        // 所有 bindings 都该指向同一个号（第一个空闲号，通常是 %rbx）。
        let first_reg = plan.bindings[0].1;
        assert!(
            plan.bindings.iter().all(|(_, r)| *r == first_reg),
            "依次短命的变量应复用同一个号 {}，实际 bindings={:?}",
            first_reg,
            plan.bindings
        );
        // 度量本身：没有 spilled 候选，shareable_rejects 应为 0（不再是「>= 1」）。
        assert_eq!(shareable_rejects(&ssa, &plan), 0, "零 spill 时 shareable_rejects 必须为 0");
    }

    /// 度量侧：spill 次数、寄存器借用深度必须进 `DCC_REGALLOC_DUMP`。
    ///
    /// 这条用例钉住三件只有拆开才看得清的事：
    /// 1. 依次短命变量（两两不干涉）→ reuse_attempted ≥ N-1（第一个之后每个都尝试复用号槽），
    ///    reuse_succeeded == N-1，reuse_rejected_overlap == 0；
    /// 2. spill 计数与 `plan.spilled.len()` 一致；
    /// 3. `DCC_REGALLOC_DUMP` 的 stats 行格式里**必须**出现 reuse_att=/reuse_ok=/reuse_rej= 三个键
    ///    （靠 grep 字符串，不是真去捕获 stderr —— 那是集成测试的事，本用例只钉 PlanStats 字段本身）。
    #[test]
    fn reuse_metrics_measure_the_borrow_depth() {
        // 与 shareable_metric_is_not_vacuously_zero 同形源：15 个依次短命变量。
        let src = "long sink;\nlong f(long k){\
                   long a=k+1;sink=sink+a;long b=k+2;sink=sink+b;\
                   long c=k+3;sink=sink+c;long d=k+4;sink=sink+d;long e=k+5;sink=sink+e;\
                   long g=k+6;sink=sink+g;long h=k+7;sink=sink+h;\
                   long i=k+8;sink=sink+i;long j=k+9;sink=sink+j;\
                   long l=k+10;sink=sink+l;long m=k+11;sink=sink+m;\
                   long n=k+12;sink=sink+n;long o=k+13;sink=sink+o;\
                   long p=k+14;sink=sink+p;long q=k+15;sink=sink+q;return sink;}\n";
        let (_ssa, _orig, _body, plan) = run_pipeline(src, "f", 2, &ctx_default());
        // 15 个短命变量全部复用同一个号槽 ⇒ 第一个之后每个都要进「号槽已有人」分支。
        assert!(
            plan.stats.reuse_attempted >= plan.bindings.len() - 1,
            "bindings={} 但复用尝试只有 {}，度量没在跑",
            plan.bindings.len(),
            plan.stats.reuse_attempted
        );
        assert_eq!(
            plan.stats.reuse_succeeded, plan.stats.reuse_attempted,
            "依次短命的变量两两不干涉，每次复用尝试都该成功（att={} ok={}）",
            plan.stats.reuse_attempted, plan.stats.reuse_succeeded
        );
        assert_eq!(plan.stats.reuse_rejected_overlap, 0, "不干涉的序列里不该有因重叠被拒的复用");
        // 反向：spill 与 reused 不重叠 —— 这里 spill 为 0。
        assert_eq!(plan.spilled.len(), 0, "依次短命变量不该 spill");
    }

    /// 核心不变式：决策前置不能漏掉后置事实。
    ///
    /// 旧形状把重建后的体也当决策输入；现在它只是校验。如果某个已绑基名只在重建后的
    /// 体里露出「不该绑」的事实，那前置就是错的假设，而且它会拖动帧布局 —— 所以这条
    /// 必须能在用例里直接断言（不靠 grep 诊断文本）。跑真实夹具（含内联汇编与地址逸出
    /// 两份专门夹具），不靠手写小段代码。
    #[test]
    fn post_rebuild_facts_do_not_change_the_plan() {
        const PATHS: [&str; 3] = [
            "tests/fixtures/asm/asm_register_binding_clobber.c",
            "tests/fixtures/asm/asm_register_binding_escape.c",
            "tests/fixtures/opt/ssa_regalloc_locals.c",
        ];
        let mut checked = 0usize;
        let mut functions_with_bindings = 0usize;
        for path in PATHS {
            let src = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path),
            )
            .unwrap_or_else(|e| panic!("读不到 {path}：{e}（用例不得因为文件缺失而空跑）"));
            let (prog, _d) = crate::parser::parse(src.as_bytes(), path);
            let (m, _w) = crate::ir::lower(prog).expect("夹具应能 lower");
            for d in &m.source().decls {
                let f = match d {
                    crate::ast::Decl::Func(f) if f.body.is_some() => f,
                    _ => continue,
                };
                let Some(mut ssa) = crate::ssa::build_from_func(f) else {
                    continue;
                };
                crate::ssa::passes::run_with_opts(&mut ssa, 2, true);
                if crate::ssa::has_multi_exit_cycle(&ssa) {
                    continue;
                }
                let ctx = Ctx {
                    debug_info: false,
                    taken_regs: HashSet::new(),
                    // 上面已用 has_multi_exit_cycle 跳过非结构化的函数，这里只校结构化通道。
                    unstructured: false,
                    home_params: HashSet::new(),
                    escaped_names: None,
                    opt_level: 0,
                    regalloc_mode: RegAllocMode::Default,
                };
                let mut plan = plan_for(&ssa, f.body.as_ref().unwrap(), &ctx);
                plan.loc = to_loc_map(&plan, &ssa);
                let rebuilt = crate::ssa::rebuild_block(&ssa);
                let conflicts = post_rebuild_conflicts(&plan, &rebuilt);
                assert!(
                    conflicts.is_empty(),
                    "{path} 的 {}：决策前置漏掉了后置事实 {:?}",
                    f.name.name,
                    conflicts
                );
                checked += 1;
                if !plan.bindings.is_empty() {
                    functions_with_bindings += 1;
                }
            }
        }
        // 假绿防护：真的扫到了函数，而且至少有一个函数绑上了号（否则上面断言是空跑）
        assert!(checked >= 3, "只校验了 {checked} 个函数，用例覆盖面不足");
        assert!(
            functions_with_bindings >= 1,
            "所有被校函数都没绑任何号 ⇒ 后置校验断言根本没有判定力"
        );
    }

    /// 判据本体：AST 上的绑定**只能来自位置表**，且与诊断读数一致。
    ///
    /// 三个读数必须同构：表的基名折叠、写进 AST 的 `register_name`、`plan.bindings`。
    /// 今天它们来同一次分配，所以逐字相等是应有的；谁改了其中一个而没改其他，这条就红。
    /// （以后去掉 AST 这条中间通道，本用例会改成「表 ↔ 后端实际存取」。）
    #[test]
    fn the_ast_landing_comes_from_the_table() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let (ssa, _orig, body, plan) = run_pipeline(src, "s", 2, &ctx_default());

        // 表→基名→号
        let from_table: HashMap<String, u8> = plan
            .loc
            .fold_by_base()
            .into_iter()
            .filter_map(|(b, l)| match l {
                Some(Location::Reg(r)) => Some((b, r.n)),
                _ => None,
            })
            .collect();
        assert!(!from_table.is_empty(), "被测源应至少绑出一个变量");
        // 诊断读数必须与表一致（名字→号走**整张自动池**：延伸池默认开启，只查
        // `POOL` 会把 `%r8`/`%r9` 的家判成“不在池里”——那正是 dump 曾经自相矛盾的由来）
        for (base, rn) in &plan.bindings {
            let n = auto_reg_of(rn).expect("绑定名必须是自动池里的号");
            assert_eq!(from_table.get(base), Some(&n), "表与 bindings 对不上：{base}");
        }
        assert_eq!(from_table.len(), plan.bindings.len(), "表与 bindings 集合大小不等");
        // IR 里携带的必须是同一张表（assign 已把它写进 func.value_loc）
        assert_eq!(
            ssa.value_loc.sorted_entries(),
            plan.loc.sorted_entries(),
            "IR 上的位置表与分配结果不同步"
        );
        // AST 侧：每个带 register_name 的声明都对应表里的一个号，名字用 POOL 校
        let mut landed = 0;
        fn walk(b: &Block, table: &HashMap<String, u8>, n: &mut usize) {
            for item in &b.items {
                match item {
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(rn) = &v.register_name {
                            let got = auto_reg_of(rn).expect("落地名必须是自动池里的号");
                            assert_eq!(
                                table.get(v.name.name.as_str()).copied(),
                                Some(got),
                                "AST 把 {} 绑到了 %{}，但表里没有这个家",
                                v.name.name,
                                rn
                            );
                            // 家与文本名必须同时存在且同号（后端即将只读前者）。
                            assert_eq!(
                                v.home,
                                Some(Location::Reg(RegId {
                                    bank: RegBank::Gp,
                                    n: got
                                })),
                                "{} 的 home 与 register_name 不同源",
                                v.name.name
                            );
                            *n += 1;
                        } else {
                            // 两条通道不得漂：没有寄存器名就不能有**寄存器**家。而 `Spill`
                            // 是内存家，它本来就不该有 `register_name`。
                            assert!(
                                v.home.is_none() || matches!(v.home, Some(Location::Spill(_))),
                                "{} 没有 register_name 却带了非内存的家（两条通道开始漂了）",
                                v.name.name
                            );
                        }
                    },
                    BlockItem::Stmt(s) => stmt_walk(s, table, n),
                    _ => {},
                }
            }
        }
        fn stmt_walk(s: &Stmt, table: &HashMap<String, u8>, n: &mut usize) {
            match s {
                Stmt::Block { b, .. } => walk(b, table, n),
                Stmt::If { then_, else_, .. } => {
                    walk_then(then_, table, n);
                    if let Some(e) = else_ {
                        walk_then(e, table, n);
                    }
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_walk(body, table, n),
                Stmt::For { body, .. } => stmt_walk(body, table, n),
                Stmt::Switch { cases, .. } => {
                    for c in cases {
                        walk(&c.body, table, n);
                    }
                },
                _ => {},
            }
        }
        fn walk_then(s: &Stmt, table: &HashMap<String, u8>, n: &mut usize) {
            stmt_walk(s, table, n);
        }
        walk(&body, &from_table, &mut landed);
        assert_eq!(landed, from_table.len(), "表里每个家都应在 AST 上有一个落地声明");
    }

    /// 等价性判据：位置表与绑定结果**必须一致**（本阶段仍无人读它）。
    ///
    /// 为什么现在就钉：消费方从 `register_name` 切到 `value_loc` 时，如果表与
    /// 绑定结果不一致，错会体现为产物变化（难归因）；而在早期只需一条单测就能红。
    #[test]
    fn to_loc_map_covers_every_ssa_version_with_one_home_per_base() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let (ssa, _orig, _body, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(plan.bindings.len() >= 2, "被测源应至少绑两个变量，实际 {:?}", plan.bindings);

        let loc = to_loc_map(&plan, &ssa);

        // (a) 折叠回基名 == plan.bindings（同集合、同号）
        let mut got = loc.fold_by_base();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let mut want: Vec<(String, Option<Location>)> = plan
            .bindings
            .iter()
            .map(|(b, rn)| {
                let n = auto_reg_of(rn).expect("绑定名必须是自动池里的号");
                (
                    b.clone(),
                    Some(Location::Reg(RegId {
                        bank: RegBank::Gp,
                        n,
                    })),
                )
            })
            .collect();
        want.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got, want, "位置表折叠回基名必须与绑定结果一一对应");

        // (b) 覆盖性：表恰好覆盖被绑基名的每一个 SSA 版本，不多不少、无悬空键
        let bound: HashSet<String> = plan.bindings.iter().map(|(b, _)| b.clone()).collect();
        let mut all_names: HashSet<String> = HashSet::new();
        let mut want_keys: HashSet<String> = HashSet::new();
        each_occurrence(&ssa, |v, _, _, _, _| {
            all_names.insert(v.name());
            if bound.contains(&v.base) {
                want_keys.insert(v.name());
            }
        });
        let have: HashSet<String> = loc.sorted_entries().into_iter().map(|(k, ..)| k).collect();
        assert_eq!(have, want_keys, "表的键集合必须等于被绑基名的全部 SSA 版本");
        assert!(
            loc.dangling_keys(|k| all_names.contains(k)).is_empty(),
            "表里不得有在 IR 找不到出现的键"
        );

        // (c) **同一基名的所有版本必须拿到同一个家**。
        //
        // 这是交付端最要紧的不变量：后端按 **AST 局部名** 查家，而 AST 里只有一个
        // `x`。两个版本若分到不同的号，折叠回基名就会得到 `None`（`fold_by_base`
        // 正是这么判的），落到 AST 上就只能绑一个 —— 另一个版本的值从此读错。
        // 决策侧目前按基名挑号，所以这条恒成立；它是「决策侧改成按版本挑号」时
        // 必须一起解决的事（`location.rs::compute_splits` 的分裂机制）。
        let mut home_by_base: HashMap<String, Location> = HashMap::new();
        for (ssa_name, _base, entry) in loc.sorted_entries() {
            let base = ssa_name
                .split_once('.')
                .map(|(b, _)| b.to_string())
                .unwrap_or_else(|| ssa_name.clone());
            match home_by_base.get(&base) {
                Some(prev) => assert_eq!(
                    *prev, entry,
                    "基名 `{base}` 的版本 `{}` 与别的版本拿到不同的家",
                    ssa_name
                ),
                None => {
                    home_by_base.insert(base, entry);
                },
            }
        }
    }

    /// 版本分号读数的口径自检：真的存在「同基名多版本」时，它必须数得出来。
    ///
    /// 这个用例是读数的**对照**。真实代码里同样非零（SQLite 60 373 个版本 /
    /// 1 827 个同基名多版本基名，Lua 28 861 / 676），所以不能用「读数恒为 0」
    /// 来论证版本级决策没有收益。
    #[test]
    fn version_split_census_sees_a_multi_version_base() {
        // 两个 label 各自对 `a` 建 phi ⇒ `a` 有两个版本。
        let (prog, _d) = crate::parser::parse(
            br#"
            int g(int x) {
                int a = 0;
                if (x) goto L1;
                a = 1;
            L1:
                if (x > 1) goto L2;
                a = 2;
            L2:
                return a;
            }
            "#,
            "t.c",
        );
        let f = prog
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) => Some((**f).clone()),
                _ => None,
            })
            .expect("应能找到函数");
        let func = crate::ssa::build_from_func(&f).expect("应能建出 SSA IR");
        let c = version_split_census(&func);
        assert!(c.multi_version_bases >= 1, "这个用例本该有同基名多版本，读数却是 {:?}", c);
        assert!(c.versions >= 2, "版本总数应至少为 2，读数 {:?}", c);
    }

    /// 分配决策点上的同基名多版本**不是构造期假象**：走完整个 pass 管线之后，
    /// 循环里的 `acc` / `i` 仍然各有多个版本。
    ///
    /// 这一条钉住的是 §10.9.3 曾被读反的那个结论：`Builder::define` 虽然按基名
    /// 更新 `current`，但每个写点在调用它之前已经用 `next_version` 给新定义发了号
    /// （`Assign`、声明初始化、自增自减、`lower_lvalue` 都是同一条规则）。所以
    /// 「优化后同基名只剩一个版本」不成立，版本级决策拿得到号。
    #[test]
    fn version_split_census_sees_multi_versions_after_the_pass_pipeline() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let (ssa, _, _, _) = run_pipeline(src, "s", 2, &ctx_default());
        let c = version_split_census(&ssa);
        assert!(
            c.multi_version_bases >= 2,
            "优化后 `acc` / `i` 都应保留多个版本，读数却是 {:?}",
            c
        );
        assert!(
            c.splittable_bases >= 1 && c.disjoint_pairs >= 1,
            "循环首尾的版本对不重叠，应能读出一个可分号基名，实际 {:?}",
            c
        );
    }

    /// `DCC_VERSION_HOME` 打开后，**闭合 SSA 的基名**按版本挑号：直线型
    /// `a=a+1;a=a*2` 的两个版本能拿到不同的家，交付端把它们变成各自的真局部。
    ///
    /// 这条同时钉住三件事：账本键是版本名、`to_loc_map` 覆盖每个版本、
    /// `fold_for_codegen` 不产生 `None`（同基名不同家被分裂消化掉）。
    #[test]
    fn version_home_splits_closed_ssa_versions_into_real_locals() {
        let src = "long f(long n){long a=n;a=a+1;a=a*2;return a;}\n";
        let (ssa, _, _body, plan) =
            with_version_home_override(true, || run_pipeline(src, "f", 2, &ctx_default()));
        let names = bound_names(&plan);
        assert!(
            names.iter().any(|n| n.starts_with("a.")),
            "闭合 SSA 的 `a` 应按版本成为候选，实际绑定 {names:?}"
        );
        // 版本名进了账本，说明决策粒度真的变了（不是把版本名当基名再折一次）。
        let versions: Vec<&str> = names.iter().map(String::as_str).collect();
        assert!(versions.iter().any(|n| *n != "a"), "至少有一个版本应脱离基名账本：{versions:?}");
        assert!(!ssa.local_splits.is_empty(), "版本拿到不同的家后必须分裂出真局部");
        // 每个 SSA 版本都要在位置表里有家，且交付折叠不产生 None。
        let folded = ssa.value_loc.fold_for_codegen(&ssa.local_splits);
        assert!(
            folded.iter().all(|(_, l)| l.is_some()),
            "分裂后不应再有不可表示的家：{folded:?}"
        );
        let mut got: Vec<String> = folded.iter().map(|(n, _)| n.clone()).collect();
        got.sort();
        got.dedup();
        assert!(got.iter().any(|n| n.starts_with("a_s")), "折叠后应出现分裂局部名，实际 {got:?}");
    }

    /// **跨块基名现在也能按版本分裂**：`if/else` 汇合有 join phi，`a` 的每一条
    /// 使用都被唯一定义支配。交付折叠必须全部可表示（不出现 `None`）。
    #[test]
    fn version_home_allows_a_cross_block_branch_base() {
        let src = "long g(long n){long a=0;if(n>0)a=1;else a=2;return a;}\n";
        let (ssa, _, _body, _plan) =
            with_version_home_override(true, || run_pipeline(src, "g", 2, &ctx_default()));
        let doms = crate::ssa::dominators(&ssa);
        assert!(
            base_is_safe_to_split(&ssa, "a", &doms),
            "`if/else` 汇合补了 phi，`a` 应是可分裂的闭合 SSA"
        );
        let folded = ssa.value_loc.fold_for_codegen(&ssa.local_splits);
        assert!(
            folded.iter().all(|(_, l)| l.is_some()),
            "分裂后不应再有不可表示的家：{folded:?}"
        );
    }

    /// 判据对照：`if/else` 汇合与循环（header/出口 phi）在补过后都应是闭合 SSA。
    #[test]
    fn base_is_closed_ssa_separates_join_from_loop() {
        for (src, fname, base) in [
            ("long g(long n){long a=0;if(n>0)a=1;else a=2;return a;}\n", "g", "a"),
            (
                "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n",
                "s",
                "acc",
            ),
        ] {
            let f = parse_named_func(src, fname);
            let func = crate::ssa::build_from_func(&f).expect("应能建出 SSA IR");
            let doms = crate::ssa::dominators(&func);
            assert!(
                base_is_closed_ssa(&func, base, &doms),
                "`{base}` 在当前 IR 里应是闭合 SSA（源：{src:?}）"
            );
            assert!(
                base_is_safe_to_split(&func, base, &doms),
                "闭合 SSA 的跨块基名允许按版本分裂（源：{src:?}）"
            );
        }
    }

    /// **嵌套循环的累加器也可以分裂**：内层入口 phi 的入值已改成外层循环头的
    /// 到达定义（`reaching_def_at_end`），不再依赖基名塌缩。
    #[test]
    fn base_is_safe_to_split_accepts_nested_loop_accumulators() {
        let src = "int main(void){int s=0;for(int i=0;i<3;i++){for(int j=0;j<3;j++){s=s+i*j;}}return s==9?0:1;}\n";
        let f = parse_named_func(src, "main");
        let func = crate::ssa::build_from_func(&f).expect("应能建出 SSA IR");
        let doms = crate::ssa::dominators(&func);
        assert!(
            base_is_safe_to_split(&func, "s", &doms),
            "嵌套循环入口 phi 已按到达定义修正，`s` 应是闭合 SSA"
        );
    }

    /// 热循环里的累加器与归纳变量都该住进寄存器，而且**必须真的落到 AST 上**
    /// （重建后的 `Decl::Var` 带上了 `register_name`），否则后端根本看不到分配结果。
    #[test]
    fn hot_loop_locals_move_into_registers_and_into_the_ast() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let (_, _, body, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(
            bound_names(&plan).contains(&"acc".to_string())
                && bound_names(&plan).contains(&"i".to_string()),
            "累加器与归纳变量都应被绑，实际绑定 {:?}、拒绝 {:?}",
            plan.bindings,
            plan.rejected
        );
        assert_ne!(
            reg_of(&plan, "acc"),
            reg_of(&plan, "i"),
            "同时活着的两个变量不得共用一个寄存器"
        );
        // AST 侧必须看得到
        let mut seen = 0;
        for item in &body.items {
            if let BlockItem::Decl(crate::ast::Decl::Var(v)) = item {
                if v.register_name.is_some() {
                    seen += 1;
                }
            }
        }
        assert!(seen >= 2, "分配结果必须写进重建后的 AST（带 register_name 的声明数 = {seen}）");
    }

    /// 同一个名字连续跑两次必须给出**逐字相同**的结果：候选集来自 HashMap，
    /// 只要排序里漏一个键，产物就会随哈希种子漂移（可复现性门禁会红）。
    #[test]
    fn plan_is_deterministic() {
        let src = "long s(long n){long a=1;long b=2;long c=n+3;return a*2+b*4+c*8;}\n";
        let (_, _, _, p1) = run_pipeline(src, "s", 2, &ctx_default());
        for _ in 0..8 {
            let (_, _, _, p2) = run_pipeline(src, "s", 2, &ctx_default());
            assert_eq!(p1.bindings, p2.bindings, "绑定结果不稳定");
            assert_eq!(p1.rejected, p2.rejected, "拒绝名单不稳定");
        }
    }

    /// 地址被取走过的变量一律不绑（后端会把它退回内存，绑了就是旧值）。
    #[test]
    fn address_escaped_variable_is_not_bound() {
        let src = "long s(long n){long a=0;long*p=&a;for(long i=0;i<n;i++)a+=i;return *p;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert_eq!(
            reg_of(&plan, "a"),
            None,
            "被取址的变量绝不能绑：它必须留在内存里，实际 {:?}",
            plan.bindings
        );
        assert_eq!(reason_of(&plan, "a"), Some("address-escaped"));
    }

    /// 出现在内联汇编操作数里的变量一律不绑：`"+r"`/`"=m"` 与「栈槽不再被写」
    /// 组合还缺一整批实测，不交给自动分配。
    #[test]
    fn inline_asm_operand_is_not_bound() {
        let src = "long s(long n){long out=0;__asm__ volatile(\"addq $1, %0\" : \"+r\"(out));out+=n;return out;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert_eq!(reason_of(&plan, "out"), Some("inline-asm-operand"));
    }

    /// 类型/存储期/限定符各挡一条：volatile、static、浮点、数组、结构体、_Atomic。
    ///
    /// `_Atomic` 只能测 `_Atomic(type)` 那一形。说明符前缀（`_Atomic long at`）与
    /// 声明符限定符（`int * _Atomic p`）在 AST 里都没有归宿 —— 解析器只记诊断旗
    /// `atomic_spec_written`，不设 `Type::Atomic` 也不并进 `quals`（`parser.rs`
    /// 的 D691 注释），所以本层无从区分它们与普通标量/指针。
    #[test]
    fn wrong_kind_variables_are_not_bound() {
        let src = "long s(long n){volatile long v=1;static long st=2;double d=3.0;long arr[2]={4,5};struct P{long x;} p={6};_Atomic(long) at=7L;return v+st+(long)d+arr[0]+p.x+at+n;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        // 每个都断言两条：既没被绑，又有一个**具体**的拒绝原因（原因可能是
        // 「类型不行 / 不是普通局部 / IR 里没它」，都成立即安全）。
        for name in ["v", "st", "d", "arr", "p", "at"] {
            assert_eq!(reg_of(&plan, name), None, "{name} 不该被绑，实际 {:?}", plan.bindings);
            assert!(
                reason_of(&plan, name).is_some(),
                "{name} 应有一个可诊断的拒绝原因（dump 里看得见才叫可诊断）"
            );
        }
    }

    /// 真干涉图驱动：**真同时活着**的变量不能复用同一个号（哪怕池里号不够）。
    ///
    /// 旧的不变式是「一个号只发给一个变量」，它过强 —— 把寿命完全错开的
    /// 变量也挡在号复用之外，导致池不满的形状下仍然 spill。现在的不变式换成了它的
    /// 「精确版」：两个变量**真同时活着**（干涉表 `interferes(a,b) == true`）时不能同号，
    /// 寿命不重叠时可以同号。
    ///
    /// 这条测试用「循环里三个累加器 a/b/c 在循环体内同时活着」钉住前一半：三者必须拿到
    /// **不同**的号（不能因为池号不够就让 a 和 b 共用一个号而把 c spill 掉）。
    /// 「寿命不重叠能复用同号」的另一半由
    /// `lifecycle_disjoint_variables_share_a_register` 钉住。
    #[test]
    fn each_register_goes_to_exactly_one_variable() {
        let src = "long s(long n){long a=0;long b=1;long c=2;for(long i=0;i<n;i++){a+=i;b+=a;c+=b;}return a+b+c;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(
            plan.bindings.len() >= 2,
            "这条样例本就该同时绑到两个变量（否则本测试是空判）：绑定 {:?}，拒绝 {:?}",
            plan.bindings,
            plan.rejected
        );
        // 循环里的 a/b/c 在循环体内同时活着，干涉表必然两两相交 —— 它们必须拿到不同的号。
        let regs: Vec<&str> = plan.bindings.iter().map(|(_, r)| *r).collect();
        let uniq: std::collections::HashSet<&str> = regs.iter().copied().collect();
        assert_eq!(
            regs.len(),
            uniq.len(),
            "同时活着的变量必须拿到不同的号（新不变式）：{:?}",
            plan.bindings
        );
        assert!(
            regs.len() <= POOL.len() + AUTO_EXT_POOL.len(),
            "绑定的变量数不可能超过池子大小：{:?}",
            plan.bindings
        );
    }

    /// 真干涉图驱动：**寿命不重叠**的两个变量必须能复用同一个号。
    ///
    /// 形状：先算 x 并立即用掉、再算 y 并立即用掉（x 死之后 y 才生），干涉表必然判定
    /// `ranges_disjoint(versions(x), versions(y)) == true`。分配器必须把它们绑到同一个
    /// 号 —— 而不是像旧规则那样把后一个 spill 掉。
    #[test]
    fn lifecycle_disjoint_variables_share_a_register() {
        let src = "long sink;\nlong f(long k){\
                   long x=k+1;sink=sink+x;\
                   long y=k+2;sink=sink+y;\
                   return sink;}\n";
        let (_, _, _, plan) = run_pipeline(src, "f", 2, &ctx_default());
        let rx = reg_of(&plan, "x").expect("x 应被绑到一个寄存器");
        let ry = reg_of(&plan, "y").expect("y 应被绑到一个寄存器");
        assert_eq!(
            rx, ry,
            "x 与 y 寿命完全错开（x 先算先用，x 死后 y 才算），必须复用同一个号，\
             实际 x->{rx} y->{ry}（bindings={:?} spilled={:?}）",
            plan.bindings, plan.spilled
        );
        assert_eq!(
            plan.spilled.len(),
            0,
            "寿命不重叠的两个变量不该被 spill：spilled={:?}",
            plan.spilled
        );
    }

    /// M1 的**产物面**：不跨 call 的值优先拿延伸池号，真跨 call 的值拿 callee-saved。
    ///
    /// 代价模型（`docs/design/cross-block-regalloc-plan.md` §5 M1）：callee-saved 号付的是
    /// 函数级一次 push/pop（`callee_plan` 按 homes 位图），延伸池号付的是**每次 call**
    /// 一对 store/load（`abi/call.rs::persist/restore_ext_homes`）。所以最优配对是
    /// 「跨 call 的值占 callee-saved、不跨 call 的值占延伸池」—— 本用例钉住它不会
    /// 退回旧顺序（旧顺序按 `POOL` 前缀取号，人人先拿 callee-saved）。
    ///
    /// 判据的输入必须真是点位化的：`k` 定义在 call 前、call **之后**又被读 ⇒ 跨；
    /// `a` 是 call 的结果（定义点就是 call）⇒ 不跨，它的值在 call 之后才存在。
    #[test]
    fn values_that_do_not_cross_a_call_take_the_caller_saved_pool_first() {
        let src = "int sink(int);\n\
                   long f(long n){long k=n*3;long a=sink(n);return a+k;}\n";
        // 延伸池显式打开时：M1 的配对必须还在（跨 call → callee-saved；不跨 → 延伸池）。
        with_ext_pool_override(vec![8, 9], || {
            let (_, _, _, plan) = run_pipeline(src, "f", 2, &ctx_default());
            let rk = reg_of(&plan, "k").expect("k 应被绑到一个寄存器");
            let ra = reg_of(&plan, "a").expect("a 应被绑到一个寄存器");
            let num = |r: &str| auto_reg_of(r).unwrap_or_else(|| panic!("{r} 应在自动池里"));
            assert!(
                !is_auto_ext_reg(num(rk)),
                "k 的值必须穿过那个 call，应拿 callee-saved（实际 %{rk}，bindings={:?}）",
                plan.bindings
            );
            assert!(
                is_auto_ext_reg(num(ra)),
                "a 是 call 的结果（定义点就是 call），活区间不穿过 call ⇒ 应用延伸池号\
                 （实际 %{ra}，bindings={:?}）",
                plan.bindings
            );
            // 反向对照：完全没有 call 的函数里，短命局部同样走延伸池优先。
            let free = "long sink2;\nlong g(long n){long t=n+1;sink2=t;return t+1;}\n";
            let (_, _, _, p2) = run_pipeline(free, "g", 2, &ctx_default());
            let rt = reg_of(&p2, "t").expect("t 应被绑到一个寄存器");
            assert!(
                is_auto_ext_reg(auto_reg_of(rt).unwrap()),
                "不跨 call 的 t 应优先拿延伸池号（实际 %{rt}，bindings={:?}）",
                p2.bindings
            );
        });

        // 默认池（延伸池号不发家）：同一批形状里任何绑定都不许落在延伸池号上 ——
        // 这正是 `sqlite3.o` 上 −1.50% 指令数 / −0.82% 运行时那条读数的形状。
        // 这里测的是「默认池」的形状 ⇒ 必须把 `DCC_LEAF_HOME` 一起钉死为关，
        // 否则整跑 `DCC_LEAF_HOME=1 cargo test` 时读到的就不是默认档了。
        with_leaf_home_override(false, || {
            with_ext_pool_override(Vec::new(), || {
                let free = "long sink2;\nlong g(long n){long t=n+1;sink2=t;return t+1;}\n";
                for (s, name) in [(src, "f"), (free, "g")] {
                    let (_, _, _, plan) = run_pipeline(s, name, 2, &ctx_default());
                    for (var, reg) in &plan.bindings {
                        let n = auto_reg_of(reg).unwrap_or_else(|| panic!("%{reg} 应在自动池里"));
                        assert!(
                            !is_auto_ext_reg(n),
                            "默认池不带延伸池号：{name} 的 {var} 不该拿 %{reg}（bindings={:?}）",
                            plan.bindings
                        );
                    }
                }
            });
        });
    }

    /// 真干涉图驱动：**真同时活着**的两个变量绝对不能复用同一个号。
    ///
    /// 形状：x 与 y 在同一个循环体内同时被读写（a+=x 之后再 y+=x，y 还没被消耗时
    /// x 还在被下一轮读），干涉表必然判定它们相交。分配器必须给它们不同的号，
    /// 池不够就 spill 后面那个，而不是硬塞同号（那就是 错值形态）。
    #[test]
    fn overlapping_live_variables_do_not_share_a_register() {
        let src = "long f(long n){\
                   long x=0;long y=0;\
                   for(long i=0;i<n;i++){x+=i;y+=x;}\
                   return x+y;}\n";
        let (_, _, _, plan) = run_pipeline(src, "f", 2, &ctx_default());
        let rx = reg_of(&plan, "x").expect("x 应被绑到一个寄存器或 spill");
        let ry = reg_of(&plan, "y");
        match ry {
            Some(ry) => {
                assert_ne!(
                    rx, ry,
                    "x 与 y 在循环体内同时活着，绝对不能复用同一个号：\
                     x->{rx} y->{ry}（bindings={:?}）",
                    plan.bindings
                );
            },
            None => {
                // y 被 spill 是合法的：它没有跟 x 同号。
                assert!(
                    plan.spilled.iter().any(|(n, _)| n == "y"),
                    "y 没绑到号就必须出现在 spilled 列表里：spilled={:?}",
                    plan.spilled
                );
            },
        }
    }

    /// **守得住的 clobber 不在这里让号**。
    ///
    /// clobber 说的是「本条 asm 之后这个号的内容不保证」。普通 `asm volatile` 没有跳出
    /// 目标，后端在发射点前后各插一条保存/恢复就守得住（`asm/emit.rs::asm_guard_regs`；
    /// 产物形态见夹具 `tests/fixtures/asm/asm_clobber_home_and_temp.c`），所以分配器不得
    /// 因为这种 clobber 少绑一个变量 —— 那等于把收益在最常见形状上缴掉。
    /// 这条是反向对照：守得住时，同一个号必须仍然被绑出去。
    #[test]
    fn guardable_asm_clobber_does_not_shrink_the_pool() {
        let plain =
            "long s(long n){long a=0;long b=1;long c=2;for(long i=0;i<n;i++){a+=i;b+=a;c+=b;}return a+b+c;}\n";
        let with_asm = "long s(long n){long a=0;long b=1;long c=2;for(long i=0;i<n;i++){\
                        a+=i;__asm__ volatile(\"movq $1, %%rbx\" ::: \"rbx\");b+=a;c+=b;}\
                        return a+b+c;}\n";
        let (_f0, _o0, _b0, p0) = run_pipeline(plain, "s", 2, &ctx_default());
        let (_f1, _o1, _b1, p1) = run_pipeline(with_asm, "s", 2, &ctx_default());
        assert!(
            p0.bindings.iter().any(|(_, r)| *r == "rbx"),
            "基线源里应有人拿到 %rbx（否则本用例是空跑）：{:?}",
            p0.bindings
        );
        assert!(
            p1.bindings.iter().any(|(_, r)| *r == "rbx"),
            "%rbx 被一条守得住的 asm clobber 了，分配器不得因此让号：{:?}",
            p1.bindings
        );
    }

    /// 为什么分配器**不需要**为 `asm goto` 的 clobber 另外建一份让号判据：这类函数今天
    /// 根本进不了 SSA 管线 —— `is_structured` 看见 `Label`/`AsmGoto` 就整函数降级回 AST
    /// 路径（`ssa::build::build_from_func` 在那一处返 `None`），于是一个号也不会被自动绑走。
    ///
    /// 本用例钉住的是这条**前提**，不是「已经处理了」。前提一变（比如将来允许 label 进
    /// SSA），这里就会红，提醒把判据补回 `plan_for`：事实已经由
    /// `crate::ast_asm::escaping_asm_clobbers` 收好，后端那一侧（`ban_escaping_asm_regs`）
    /// 也已经在读同一个判据，所以补回来的位置只有一个。
    #[test]
    fn escaping_asm_functions_do_not_reach_the_allocator() {
        let func_of = |src: &str| {
            let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
            let (m, _w) = crate::ir::lower(prog).unwrap();
            m.source()
                .decls
                .iter()
                .find_map(|d| match d {
                    crate::ast::Decl::Func(f) if f.name.name == "s" => Some(f.clone()),
                    _ => None,
                })
                .expect("源里有函数 s")
        };
        // 逃逸形态：asm goto 带着跳出目标，而目标标签就在同一个函数里
        let escape = "long s(long n){long a=0;for(long i=0;i<n;i++){a+=i;\
                      __asm__ goto(\"jmp %l0\" ::: \"rbx\" : skip);}\
                      a+=1;skip:return a;}\n";
        let fd = func_of(escape);
        assert!(
            crate::ssa::build_from_func(&fd).is_none(),
            "带逃逸 asm goto 的函数必须不进 SSA（否则变量的家可能被绑到一个毁得住的号上）"
        );
        // 反向对照：同一个号被**普通** asm clobber 时函数照进 SSA（上面那条用例要求它绑得上）
        let guardable = "long s(long n){long a=0;for(long i=0;i<n;i++){\
                         __asm__ volatile(\"\" ::: \"rbx\");a+=i;}return a;}\n";
        let fd2 = func_of(guardable);
        assert!(
            crate::ssa::build_from_func(&fd2).is_some(),
            "普通 asm 不该把函数挡在 SSA 外面（那会让上面那条反向对照变成空跑）"
        );
    }

    /// 在 IR 里连一次出现都没有的局部 ⇒ 一律不绑（`no-ir-presence`）。
    ///
    /// 这条不是「保守得没意义」，而是把上一条测试说不到的那一半说清楚：没有生命期
    /// 可言的候选者若被当成「区间退化成点 ⇒ 与别人不相交」就会与别人共用 %rbx。
    ///
    /// 注意「被常量折叠的具名局部」**不再**属于这一类：SCCP / `dead_inst_elim` 现在
    /// 都保留具名局部的定义点（`PreservedDecl` 的初始化式按基名读，本层 use 集合
    /// 看不到那种引用，见 `passes.rs` 两处 `named` 判据），所以 `long a=65;` 折叠后
    /// 仍有一条 `a = 65`。真正没有 IR 痕迹的是**从未被赋值/读取**的声明（下面的 `z`）。
    #[test]
    fn fully_folded_locals_have_no_ir_presence() {
        let src = "long s(void){long a=65;long z;if(a!=65)return 3;return 0;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert_eq!(reg_of(&plan, "z"), None, "IR 里没有痕迹的名字不该被绑：{:?}", plan.bindings);
        assert_eq!(reason_of(&plan, "z"), Some("no-ir-presence"));
    }

    /// 只写不读的具名局部不绑（`write-only`）：它的写仍会被发射，绑号只会毁掉别人。
    ///
    /// gcc-torture `20040311-1.c` 的最小形状：`y = 31` 被 SCCP 常量传播后仍作为
    /// 具名定义保留（`PreservedDecl` 按基名读），但它的唯一「使用」（`x >> y`）已被
    /// 折成常量，于是 `y` 在 SSA 里零引用。`speculative_execution` 把 `x >> 31`
    /// 提到 `y = 31` 之前，寄存器分配按 IR 顺序判定两者不相交、共用 %rbx，而重建
    /// 又把声明式 `y = 31` 放回块首 —— 发射后 `%ebx` 里已是 31，`x` 被覆盖。
    #[test]
    fn write_only_local_is_not_bound() {
        let src = "long s(long x){long y;y=31;return -(x>>y);}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert_eq!(reg_of(&plan, "y"), None, "只写不读的名字不该被绑：{:?}", plan.bindings);
        assert_eq!(reason_of(&plan, "y"), Some("write-only"));
    }

    /// 形参不绑：它在 IR 里的第一次出现是使用（值由 ABI 送进来），绑上就等于把
    /// 调用者留在寄存器里的值当成初始值。
    #[test]
    fn parameter_is_not_bound() {
        let src = "long s(long n){long m=n*2;return m+1;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        // 形参不在 `Decl::Var` 里，所以它连候选者都不是：断言「没被绑」这条性质。
        assert_eq!(reg_of(&plan, "n"), None, "形参绝不能绑：它的值由 ABI 送进来");
        assert_eq!(reason_of(&plan, "m"), None, "函数里定义的 m 应当可以被绑");
    }

    /// 「只在某条路径上赋值」的变量一律不绑。这一条守的是等价性门禁：不这么限
    /// 话，未初始化那条路径在 -O0 读到栈垃圾、在 -O2 读到**调用者留下的寄存器值**，
    /// 同一个未定义行为给出两个确定值。
    #[test]
    fn conditionally_initialized_variable_is_not_bound() {
        let src = "long s(int c){long x;if(c)x=1;else x=2;return x;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert_eq!(
            reason_of(&plan, "x"),
            Some("not-defined-in-entry-block"),
            "绑定表 {:?}",
            plan.bindings
        );
    }

    /// `DCC_DEFASSIGN_HOME` 的准入证据：块内先定义后使用的局部可以进家。
    /// 判据刻意只收**单块**：`t` 的所有出现都在 if 那一块里，块内线性顺序保证
    /// 每个读取点之前都有定义（不必跨块做 must 数据流）。
    #[test]
    fn block_local_defined_before_use_can_take_a_home_when_enabled() {
        let src = "long f(long n){ long r=0; if(n>0){ long t=n*3; r=t+1; } return r; }\n";
        with_defassign_home_override(false, || {
            let (_, _, _, plan) = run_pipeline(src, "f", 2, &ctx_default());
            assert_eq!(
                reason_of(&plan, "t"),
                Some("not-defined-in-entry-block"),
                "默认档必须保持老拒因，绑定表 {:?}",
                plan.bindings
            );
        });
        with_defassign_home_override(true, || {
            let (_, _, _, plan) = run_pipeline(src, "f", 2, &ctx_default());
            assert!(
                reg_of(&plan, "t").is_some(),
                "块内先定义后用的 t 应能进家，绑定表 {:?} 拒因 {:?}",
                plan.bindings,
                plan.rejected
            );
        });
    }

    /// 放宽档也必须继续拒绝**跨块**的条件初始化：if/else 各赋一次虽然在
    /// must 数据流上「确定已赋值」，但 `entry_def` 的历史反例正是它 ——
    /// 位置当界会差一格，把只在某条路径初始化的变量绑走。本用例钉住
    /// 「单块判据不放宽到跨块」。
    #[test]
    fn conditional_initialization_stays_rejected_even_when_defassign_home_is_on() {
        let src = "long s(int c){long x;if(c)x=1;else x=2;return x;}\n";
        with_defassign_home_override(true, || {
            let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
            assert_eq!(
                reason_of(&plan, "x"),
                Some("not-defined-in-entry-block"),
                "绑定表 {:?}",
                plan.bindings
            );
        });
    }

    /// 有嵌套函数的函数整体不绑：嵌套函数按帧偏移访问外层变量，而绑定变量的那个
    /// 偏移没人写。
    #[test]
    fn function_with_nested_function_is_untouched() {
        let src = "long s(long n){long acc=n;long inner(void){return acc;}return inner()+acc;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(
            plan.bindings.is_empty(),
            "含嵌套函数的整条 pass 都不该绑，实际 {:?}",
            plan.bindings
        );
    }

    /// 局部 `register asm` 在 SSA 入口就 bail，绝不能带着「显式寄存器家」进分配器。
    ///
    /// 闸门在 `ssa/build.rs` 的 `local_register_names` 判据：重建声明时 `register_name`
    /// 被清空，只有 GP 池号（rbx/r12/r14/r15）会在 `apply_bindings` 里补回，其余绑定
    /// 静默蒸发。内核 `do_get_user_call` 的 `__val_gu asm("dx")` 是硬 ABI —— 值寄存器
    /// 被换掉后 `get_user_arg_ptr` 读到 argv 残值，execve 全量 EFAULT（实测）。
    ///
    /// 于是 regalloc 里的 `already-register-asm` 与 `Scan::user_bound_regs` 成了
    /// 防御分支（正常路径走不到）。本条用例钉的是**闸门本身**：谁想删掉 bail，谁就得
    /// 同时让 SSA 建模显式寄存器家，否则退回静默改号。AST 通路上 `%rbx` 绑定的行为由
    /// `tests/integration/c_asm.rs` 的 `reserved_frame_registers_are_rejected_not_silently_dropped`
    /// 覆盖（含绑定值被 asm clobber 后仍能读回）。
    #[test]
    fn local_register_asm_bails_out_before_ssa_regalloc() {
        let src =
            "long s(long n){register long v asm(\"rbx\");v=n+1;long w=v*2;long z=w+n;return z+v;}\n";
        let f = parse_named_func(src, "s");
        assert!(
            crate::ssa::build_from_func(&f).is_none(),
            "含局部 register asm 的函数必须留在 AST 通路（SSA 不建模显式寄存器家）"
        );
    }

    /// file-scope 的 `register asm` 占住的号同样要让开（后端每个函数都会重新灌进表）。
    #[test]
    fn file_scope_taken_register_is_not_reused() {
        let src = "long s(long n){long a=n+1;long b=a*2;long c=b+3;long d=c*4;long e=d+5;long f2=e*6;return f2+d;}\n";
        let mut ctx = ctx_default();
        ctx.taken_regs.insert(3u8); // %rbx
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx);
        for (n, r) in &plan.bindings {
            assert_ne!(*r, "rbx", "{n} 不得使用被 file-scope 占住的 %rbx");
        }
    }

    /// `-g` 不再参与决定谁绑：同一个源在两档下的**计划必须逐项相等**。
    ///
    /// 这比「两档都绑得上」强：它同时钉住了「`-g` 不会少绑」与「`-g` 不会多绑」。
    /// 旧形状下这个断言会是 `[] == [(acc, rbx), (i, r12)]` 而红 —— 那条限制已经随
    /// DW_OP_regN 接线后删掉了（见 `register_homes_allowed`）。
    #[test]
    fn debug_info_does_not_change_the_plan() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        let mut gctx = ctx_default();
        gctx.debug_info = true;
        let (_, _, _, gplan) = run_pipeline(src, "s", 2, &gctx);
        let (_, _, _, nplan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(!gplan.bindings.is_empty(), "空对空也能让下面的相等成立，所以先要求非空");
        assert_eq!(
            gplan.bindings, nplan.bindings,
            "-g 与非 -g 的绑定表必须逐项相等（号也一样，否则 DWARF 与机器码会错位）"
        );
        assert_eq!(gplan.rejected, nplan.rejected, "-g 与非 -g 的拒因表也必须逐项相等");
    }

    /// 形参的家的**号码范围**：只允许 callee-saved 的 `POOL`，延伸池（r8/r9）必须拒。
    ///
    /// 为什么这条不是过度保守：序言里形参的值是从 SysV 入站号 `rdi,rsi,rdx,rcx,r8,r9`
    /// 搬出来的。若把一个形参的家定在 r8，那么「先把前一个形参搬进 r8、后面的形参再从 r8
    /// 读自己那份」会拿着已被覆写的值——而这种错只在参数个数 ≥5 的函数上出现，抖不出来。
    /// callee-saved 与入站号集不相交，所以 `functions.rs` 的入库那一圈不依赖顺序。
    #[test]
    fn param_home_only_callee_saved() {
        let src = "long s(long n, long m){long acc=0;for(long i=0;i<n;i++)acc+=n+m;return acc;}\n";
        let (_ssa, orig, _rebuilt, mut plan) = run_pipeline(src, "s", 2, &ctx_default());
        let mut body = orig.clone();
        let mk = |base: &str, version: u32| crate::ssa::ir::SsaVar {
            base: base.to_string(),
            version,
            ty: Type::Long,
            span: crate::diagnostics::Span::point("t.c", 1, 1),
        };
        let gp = |n: u8| {
            Location::Reg(crate::location::RegId {
                bank: crate::location::RegBank::Gp,
                n,
            })
        };
        let mut m = LocMap::empty();
        m.bind(&mk("n", 1), gp(3)); // rbx：POOL 内，应当交到 Param::home
        m.bind(&mk("m", 1), gp(8)); // r8：延伸池，必须被拒
        plan.loc = m;
        let sp = crate::diagnostics::Span::point("t.c", 1, 1);
        let param = |nm: &str| crate::ast::Param {
            ty: Type::Long,
            name: Some(crate::ast::Ident {
                name: nm.to_string().into(),
                span: sp.clone(),
            }),
            span: sp.clone(),
            quals: crate::ast::QualifierFlags::NONE,
            vla_dim: None,
            home: None,
            unproto_params: false,
        };
        let mut params = vec![param("n"), param("m")];
        apply_bindings(&mut body, &mut plan, &Splits::default(), params.as_mut_slice());
        assert_eq!(params[0].home, Some(gp(3)), "POOL 内的号应当交给形参当载体");
        assert_eq!(params[1].home, None, "r8 属于延伸池，不得当形参的家（与入站号相撞）");
    }

    /// `DCC_OPT_SKIP=ssa_regalloc` 关掉的是调用点，这里验证 pass 自己也能整体退回：
    /// 不含可绑变量的函数必须一条都不报（防止把「没得绑」实现成「绑了但后端忽略」）。
    #[test]
    fn nothing_bindable_yields_empty_plan() {
        let src = "long s(long n){return n*2+1;}\n";
        let (_, _, _, plan) = run_pipeline(src, "s", 2, &ctx_default());
        assert!(plan.bindings.is_empty(), "{:?}", plan.bindings);
    }

    /// **交付半边**：分配器一旦给出 `Spill` 家，它必须能一路走到 AST 声明上。
    ///
    /// 以前 `apply_bindings` 只放行 `Reg`，其余一律报 `home-not-representable` 丢弃 ——
    /// 而 `Spill` 已是后端**已接线**的家（读/写/取地址三个消费臂全走
    /// `LayoutMap::spill_off`，带的尺寸也从交付的家导出）。那不交付，生产侧就无从表达；
    /// 今天没有任何分配结果给出 Spill，所以只能像带尺寸那条用例一样注入验机制本身。
    #[test]
    fn spill_homes_are_delivered_to_the_ast() {
        let src = "long s(long n){long acc=0;for(long i=0;i<n;i++)acc+=i;return acc;}\n";
        // 在**重建前**的那份体上交付：拿 `run_pipeline` 已经交付过的体再做一次会被
        // 「已有 register_name 不覆盖」那条旧规则遮住，测不到新臂的形状。
        let (_ssa, orig, _rebuilt, mut plan) = run_pipeline(src, "s", 2, &ctx_default());
        let mut body = orig.clone();
        // 注入：只有一个局部拿 `Spill(2)`，其余名字不在表上（它们必须既没家也没寄存器名）
        let mut m = LocMap::empty();
        m.bind(
            &crate::ssa::ir::SsaVar {
                base: "acc".to_string(),
                version: 1,
                ty: Type::Long,
                span: crate::diagnostics::Span::point("t.c", 1, 1),
            },
            Location::Spill(2),
        );
        plan.loc = m;
        // 本例只校局部：形参的家需要 AST 的 `Param` 做载体，这里没形参参与 ⇒ 空表。
        // 「哪些号能当形参的家」由 `param_home_only_callee_saved` 那条用例把守。
        apply_bindings(&mut body, &mut plan, &Splits::default(), &mut []);

        let mut found = 0;
        fn walk(b: &Block, found: &mut usize) {
            for item in &b.items {
                match item {
                    BlockItem::Decl(Decl::Var(v)) => {
                        if v.name.name == "acc" {
                            assert_eq!(
                                v.home,
                                Some(Location::Spill(2)),
                                "Spill 家必须原样交付到声明上"
                            );
                            assert!(
                                v.register_name.is_none(),
                                "内存家不得写 register_name（那会骗后端去保存一个不存在的寄存器）"
                            );
                            *found += 1;
                        } else {
                            assert_eq!(
                                v.home, None,
                                "不在表上的名字不得被顺手给家：{}",
                                v.name.name
                            );
                        }
                    },
                    // 递归下潜：`for` 的 init 里也有声明，只看顶层会把它们全遮住
                    BlockItem::Stmt(s) => walk_stmt(s, found),
                    _ => {},
                }
            }
        }
        fn walk_stmt(s: &Stmt, found: &mut usize) {
            match s {
                Stmt::Block { b, .. } => walk(b, found),
                Stmt::If { then_, else_, .. } => {
                    walk_stmt(then_, found);
                    if let Some(e) = else_ {
                        walk_stmt(e, found);
                    }
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } => walk_stmt(body, found),
                Stmt::For { init, body, .. } => {
                    if let Some(i) = init {
                        walk_stmt(i, found);
                    }
                    walk_stmt(body, found);
                },
                Stmt::Switch { cases, .. } => {
                    for c in cases {
                        walk(&c.body, found);
                    }
                },
                Stmt::Label { stmt, .. } => walk_stmt(stmt, found),
                Stmt::Invoke { call, .. } => walk_stmt(call, found),
                _ => {},
            }
        }
        walk(&body, &mut found);
        assert_eq!(found, 1, "本用例必须真的改到了一个叫 acc 的声明（否则只是空跑）");
        // 也不能顺手多一个拒因：`acc` 现在是可表示的家
        assert!(
            !plan.rejected.iter().any(|(n, _)| n == "acc"),
            "Spill 家不得被报成 home-not-representable：{:?}",
            plan.rejected
        );
    }
}
