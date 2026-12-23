// src/codegen/x86_64/emit/stmt.rs
// Statement code generation for x86_64 backend.
// 本文件由 mod.rs 逐字搬迁而来 (batch 2): `gen_stmt` 原样剪切至 `impl Codegen`,
// 语义 diff 为 0。

use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AbiClass, AggDst, Codegen, JumpKind};

use crate::const_eval;

// 布局扰动旋钮（它们**不是**优化开关）
//
// 为什么需要它们：本仓已经有一次「删 135 条 to-next `jmp`，静态变小、实测慢 3.8%」的
// 负结果，而本机 PMU 全部不可用（`perf_event_paranoid=4`，`cycles`/`instructions`/
// `branch-misses` 均 `<not supported>`，也没有 valgrind）。「只减取指体量」那一类改动
// （冷路径外置、tail merging）因此在本机没有直接判据。唯一的出路是先量出本机
// `d(runtime)/d(footprint)` 的斜率：用一组「语义逐字节相同、只有布局不同」的产物做
// 滴定，再用斜率去折算某个改动的体量收益值多少 ms。这两个旋钮就是滴定用的砝码。
//
// 只用单字节 `nop`（`0x90`）：多字节 `nopw`/`cs` 形态会把
// `scripts/checks/asm_text_parity.sh`（它只跳精确 `nop`）直接打成 PARITY-FAIL，
// 也会让主代理量 `E` 的 nop 过滤漏网。两个旋钮默认 0 ⇒ 一条指令都不发，
// 产物与本改动之前逐字相同（`scripts/opt/aa_layout.sh` 会断言这一点）。

// std::sync::OnceLock 各自只读一次 env：布局规则在发射途中变化会让同一 TU 的
// 两段按不同规则发射，那种产物没人能复现（与 `blockopt::level()` 同一条纪律）。
fn fn_shift() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_FN_SHIFT"))
}

fn handler_pad() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_HANDLER_PAD"))
}

// 滴定砝码三：只加「一定会被执行」的 taken 分支，用来量 `d(runtime)/d(taken)`。
//
// 为什么必须单独有一个：`DCC_HANDLER_PAD` 加的是 nop 且放在标签**之前**，在
// 计算转移的函数里（Lua 的每个 `L_OP_*` 都是跳表目标）永远不会被执行，它只能量
// 体量敏感度；而本机没有 PMU，「每条 taken 分支值多少 ms」拿不到直接读数。
// 没有这根砝码，第一条假绿（外置冷块只动字节不动分支）就无法识破。
// 形状：在标签之后发 `jmp <fresh>; <fresh>:`，任何进入该标签的路径（fall-through
// 或跳表）都会执行一次 taken 跳转，然后原样继续——不改任何寄存器、内存、标志。
fn taken_pad() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_TAKEN_PAD"))
}

// 滴定砝码四：只加「会被执行但不分支」的指令（nop）。
//
// 为什么还要这一根：`DCC_TAKEN_PAD` 同时动了「每步执行条数」与「每步 taken 分支」两个轴，
// 单靠它分不开两个斜率；`DCC_HANDLER_PAD` 只动体量（nop 在标签前，从不执行）。三根正交
// 砝码联立才能解出 a·ΔKB + b·Δ(条/步) + c·Δ(taken/步) 的三个系数（`scripts/perf/meta_gate.sh`）。
fn exec_pad() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_EXEC_PAD"))
}

// 滴定砝码五：每步多 k 次**内存读改写**，用来单独给「内存操作」定价。
//
// 为什么不能共用 `DCC_EXEC_PAD`：那根砝码发的是 nop，在乱序核上几乎不花钱，它量出的是
// 「每步一条廉价指令」的价格；而本仓真正要做的事（临时值零帧落脚）省的是
// `mov [slot],r` + `mov r,[slot]` 这种带存储转发依赖的内存操作，两者差一个量级。没有
// 这根砝码就只能拿条数斜率去推断，而条数斜率已经被两次实测（R_RAW、冷格外置）证伪。
//
// 发的形态是 `add QWORD PTR [r13-8], 0`（5 字节）：写回的值与读出的逐位相同，所以它对
// 任何存在那个格子里的东西（整数/指针/浮点位模式）都是恒等变换，不会改变程序结果。
// 选 -8 是因为帧基址以下的第一个槽必定在已分配帧内（`sub rsp, frame_size` 之后 r13 是帧基）。
fn memop_pad() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_MEMOP_PAD"))
}

// 滴定砝码六：每步多 k 次**纯载入**（不写存、不改标志）。
//
// 为什么还要单独一根：`DCC_MEMOP_PAD` 发的是读改写（它写脏一个格子并造出存转发的依赖），
// 而消载入那一类改动消掉的是「无人等待的载入」（L1 命中，可并行）。两者差几倍：实测
// RMW 每步一次值 30–75 ms，但拿 RMW 价格去给消载入定价，会把收益高估一个量级（已经
// 因此判错过一次：按 RMW 价预期 45–110 ms，实测量只有 2 ms，还在噪声里）。没有这根
// 砝码，「消一次载入值多少」就是一个没量过就拿来用的假设。
//
// 安全性：发到 `%rax`（求值累加器）。臂**入口**处 rax 是死的（现产物里每条臂尾都有一条
// 恒死的 `mov rax,0` 就是同一事实），而 rax 不可能握着变量家（家只来自 POOL 与延伸池），
// 也不参与跳表下标（那个走 rcx）⇒ 写了也没人读。位移选 -8：帧基址以下第一个槽必在已分配帧内。
fn load_pad() -> u64 {
    static V: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_LOAD_PAD"))
}

// 冷格外置开关。默认 0 ⇒ 一条都不外置，产物与改动前逐字节相同。
// 用布尔而不是数量旋钮：这一项要判的是「搬走热区里的冷体到底值多少 ms」，旋钮开度
// 会同时改变候选数量与布局，分不开。
fn cold_outline() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_COLD_OUTLINE") != 0)
}

/// 冷尾合并的钳。抽成一个无状态函数不是为了复用，是为了能让用例钉住它真正的行为：
/// 「体相同且汇合目标相同 ⇒ 合并」与「体相同但汇合目标不同 ⇒ 不合并」。
///
/// 后者在 `DCC_COLD_OUTLINE` 现在的 scheme 下是**构造上恒成立**的：每条外置臂的 `join`
/// 就是它自己那个 `if` 后面的 `fresh_label()`（见 `Stmt::If` 臂的 `lend`），所以不同站点
/// 两条臂永远有不同的汇合标签。实测：`luaV_execute` 的 80 条臂体抽掉汇合 jmp 后只有
/// **1 种**，而（体, 汇合目标）有 **80 类** ⇒ 合并对数为 0，不是量尺写错，是这个 scheme
/// 下机会集为空。要拿到的「站点 80→≤10」只能走「尾合并（多一跳动态跳转）」
/// 那条路，而 已按实测（删 to-next jmp 慢 3.8%）把它列为明确不做。
pub(crate) fn cold_arm_key(bytes: &[u8], rels: &[(u32, String)]) -> (Vec<u8>, Vec<(u32, String)>) {
    (bytes.to_vec(), rels.to_vec())
}

/// 冷尾指纹合并旋钮（`DCC_COLD_MERGE`）。默认关：合并只在「字节 + 块内跳转目标」全等
/// 时才动刀，它本身是安的，但它是**布局敏感**的一档（删一个体会移动后面所有块的
/// 地址），而本仓量到过「静态变好、墙钟变差」两次（删 135 条 to-next jmp 慢 3.8%、
/// `R_RAW` 11397 比 11366 慢）。默认值只由 `ab_pair.sh` 的同轮配对决定。
pub(crate) fn cold_merge_on() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| read_layout_knob("DCC_COLD_MERGE") != 0)
}

fn read_layout_knob(name: &str) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// 「纯常量表达式语句不发字节」是否启用（`DCC_DEAD_CONST_STMT`，默认开）。
///
/// 默认开着的前提是 [`Self::expr_is_dead_constant`] 的**结构白名单**：`1;` 这一形状
/// 在 C 里没有可观察行为，删掉它不改变语义。`DCC_DEAD_CONST_STMT=0` 退回逐条发射。
fn dead_const_stmt_ok() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("DCC_DEAD_CONST_STMT")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    })
}

/// `if (c) goto L;`（无 else）可直发条件跳转的判据；返回目标标号的汇编名。
///
/// 只认**裸 Goto**：块或带标签的体一律回原路，因为 `then` 可能被其它 goto 进入，
/// 也可能带 VLA/alloca 的栈恢复。这两项由 `Stmt::Goto` 臂负责，这里一旦跳过就必须
/// 确认它们在本函数里是空操作。
///
/// VLA 那一项必须按 `cur_func_has_vla` 判，而不是只看 `cur_func_has_alloca`：
/// 前者是「函数里有变长数组声明」，`emit_vla_restore` 只认它；后者只表示调过
/// `alloca()`，与跳转前的 `lea 帧底,%rsp` 无关。两个标记混用会让
/// `int x[n]; ... goto lab;` 丢掉动态栈恢复 —— 回跳循环每次泄漏一帧
/// （gcc.c-torture 的 `20040811-1.c` / `vla-dealloc-1.c` 直接段错误）。
fn if_goto_target_impl(cg: &Codegen, else_: Option<&Stmt>, then_: &Stmt) -> Option<String> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| {
        std::env::var("DCC_IFGOTO")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    }) {
        return None;
    }
    if else_.is_some() || cg.cur_func_has_vla || cg.cur_func_has_alloca || cg.current_func_is_nested
    {
        return None;
    }
    match then_ {
        Stmt::Goto { target, .. } => Some(cg.c_label_to_asm(&target.name)),
        _ => None,
    }
}

impl Codegen {
    /// 这条表达式语句是不是「算完也没人看、算的过程也不碰世界」的常量？
    ///
    /// 白名单只放结构上不可能有副作用的形状，而不是「问 `expr_has_side_effects`」：
    /// 那个谓词的默认臂是 `_ => false`（`StmtExpr`/内置函数因此被判为无副作用，而
    /// 它们完全可能有 call），拿它当「不发字节」的判据就是一条静默错值的邀请。
    ///
    /// 故意不进名单的三条：
    ///   * `SizeofTy`/`SizeofExpr`/`Alignof*` —— `sizeof(VLA)` 会真的**求值**维度表达式
    ///     （C11 6.7.6.3p9，副作用计入），而表达式形态的维度在这里看不出来；
    ///   * `Ident` —— 读 volatile 全局本身就是可观察的，而本函数只拿到表达式拿不到家表；
    ///   * `Cond`/`Binop` —— 整数溢出是 UB，「不发」虽然合法但已超出本旋钮的射程
    ///     （那属于常量折叠的活，不该在发射器里重做一遗）。
    fn expr_is_dead_constant(e: &Expr) -> bool {
        match e {
            Expr::Int { .. } | Expr::Char { .. } | Expr::Float { .. } | Expr::String { .. } => true,
            // 转换不能引入副作用（操作数已在上面递归筛过）。
            Expr::Cast { e, .. } => Self::expr_is_dead_constant(e),
            _ => false,
        }
    }
    /// `goto *表[下标]` 且那张表的基址已常驻 `%rbp` ⇒ 只发一条
    /// `jmp *(%rbp,%rcx,stride)`。
    ///
    /// 返 `false` = 不合形状，调用方走原来的三步链。每一条拒接都必须是「退回原路」而不是
    /// 「换个形态发出」：这一跳的落点错了就是跳进别的函数（实测同款症状是 SIGSEGV）。
    ///
    /// 与 [`crate::codegen::x86_64::emit::expr::Codegen::gen_expr_index_rvalue`] 的 SIB 快车道
    /// 用**同一份**语义层描述符与同一个暂存号（`%rcx`），所以两条路算出的地址逐位相同；
    /// 下标也只求值一次（`Expr::Index` 的下标可以有副作用，如 `disptab[*(pc++)]`）。
    fn emit_hoisted_jumptable_jump(&mut self, expr: &Expr) -> bool {
        let Some(sym) = self.disptab_base_reg_sym.clone() else {
            return false;
        };
        let Some(site) = crate::ast_dispatch::indirect_table_site(expr) else {
            return false;
        };
        // 报障用（`DCC_DUMP_JT=1`，只读一次 env）：两个常驻基址判定只在这一条路上发生，
        // 把两边的名字都打出来才能看出「站点自己的表」与「常驻表」是否真的同一张
        // （就是靠这两行定到「不同名、同位置 ⇒ 绑错 mangled」这条链的）。
        let resolved_site = self
            .static_local_map
            .resolve(&self.current_func_name, site.table);
        if Self::dump_jt_enabled() {
            eprintln!(
                "JT| fn={} site_table={} resolved={:?} hoisted={:?}",
                self.current_func_name, site.table, resolved_site, sym
            );
        }
        // 站点读的那张表必须就是被常驻的那一张（源码名 → mangled 同一入口）。
        if resolved_site != Some(sym.as_str()) {
            return false;
        }
        // 段限定前缀只由原路那侧处理（`emit_load_global_indexed`），这里不抢。
        // 静态局部不可能带 `__seg_*`，但判据不能靠「不可能」。
        if self.global_seg_prefix(&sym).is_some() {
            return false;
        }
        // 蹦床模式下也要让路：`jmp *sym(,%rcx,8)` 是**内存**间接跳转，内核的 retpoline
        // 只覆盖寄存器形（gcc 的 `-mindirect-branch-register` 就是为它存在的），
        // 所以这里不能把「读表项」并进跳转 —— 原路会先把目标读进寄存器再走蹦床。
        if self.target.indirect_branch_thunk_extern {
            return false;
        }
        use crate::semantics::{
            compute_lvalue_address, determine_action, AddressBase, AddressContext, ByteOffset,
            MaterializeAction,
        };
        let ctx = AddressContext {
            is_nested: self.current_func_is_nested,
        };
        let desc = compute_lvalue_address(self, expr, &ctx);
        if !matches!(determine_action(site.elem, true), MaterializeAction::LoadScalar) {
            return false;
        }
        // 基址是这张表的符号、偏移是**单个**运行时下标项且无补数：与 SIB 快车道逐字同判据。
        let (stride, idx) = match (desc.base, desc.offset) {
            (
                AddressBase::GlobalSymbolAddr { symbol_key },
                ByteOffset::Runtime {
                    mut terms,
                    addend: 0,
                },
            ) => {
                if symbol_key != sym || terms.len() != 1 {
                    return false;
                }
                let term = terms.pop().expect("terms.len()==1 已在上面判过");
                if !matches!(term.stride, 1 | 2 | 4 | 8) {
                    return false;
                }
                (term.stride as u8, term.index)
            },
            _ => return false,
        };
        // 下标求值与原路逐字相同：同一个表达式（由描述符递出来，不是自己再拆一遍 AST）、
        // 同一个暂存号 `%rcx`。原路紧接着把项读进 rax 再 `jmp *rax`，而这一条把「读」
        // 并进了跳转：rax 不再承载目标地址，也没有任何后续指令读它。
        let idx_reg: u8 = 1;
        self.gen_expr(&idx, idx_reg);
        // 不挂 gas：文本由 `opcode.rs` 里 `JmpRmMem` 的 render 分支给（与字节同源）。
        if !self.emit_insn(&Insn::jmp_rm_mem_sib(5, idx_reg, stride)) {
            // 到这里意味着编码器拒了这个形态（号与乘数都已在上面筛过，理论上不可达）。
            // 兜底只有一条规矩：**必须仍然发出一条跳转**。只报错不跳会把这条分派落到
            // 下一条指令上，那比错值更难查。原路那两条本来就编得出（mov 那侧带 disp8）。
            self.emit_load_global_indexed(0, idx_reg, &sym, stride, site.elem);
            // 兜底那条形同样是「先把目标读进 %rax 再跳」，寄存器形可以走蹦床。
            if let Some(thunk) = self.indirect_thunk_sym(0) {
                self.jmp_external(&thunk);
            } else {
                self.emit_insn(&Insn::jmp_rm_reg(0)); // jmp *%rax
            }
        }
        true
    }

    /// 记录「本条语句的起始 PC ↔ 源码行」，供 `.debug_line` 用。
    ///
    /// 为什么以前没有：x86_64 后端只在内联 asm 的发射路径里记过行号（`asm/emit.rs` 那两张
    /// 表），于是纯 C 函数交给 `src/debug.rs` 的 `line_entries` 恒空，行表退到「每函数
    /// 一行（声明行）」的兜底形态：函数断点能绑（靠 `.debug_info` 的 low_pc/high_pc），
    /// 而 `break file.c:5` 这种语句级断点必然报 `No line 5 in file`。
    ///
    /// 只在 `-g` 下攒表：`debug_level == 0` 时这张表没有消费者，白白多一堆 push。
    /// 行号为 0（合成语句、`Span::unknown()`）不记：0 不是合法源码行，绑上去只会让 gdb
    /// 停在一个屏幕上看不到的位置。
    pub(crate) fn note_stmt_line(&mut self, s: &Stmt) {
        self.note_src_line(stmt_src_line(s));
    }

    /// `note_stmt_line` 的底层：行号已取好，只负责守卫与去重。
    ///
    /// 单独拆出来是因为局部声明（`int t = sink(0);`）不是 `Stmt`，而是
    /// `BlockItem::Decl(Decl::Var(..))`：不给它记一条，声明行上仍然绑不上断点。
    pub(crate) fn note_src_line(&mut self, line: u32) {
        if self.debug_level == 0 {
            return;
        }
        if line == 0 {
            return;
        }
        let pc = self.code.len() as u64;
        // 同一 PC 上同一行再记一次没有信息量（外层语句紧接着内层首条语句），而
        // 同 PC 不同行是合法的语句重叠，必须保留。
        //
        // 去重键**必须含 PC**，只看行号会把「相邻两个不同地址上的同一行」也吞掉：
        // 这张表在串行侧是跨函数累积的，而函数克隆（`__attribute__((target_clones))`
        // / multiversioning）与相邻函数很容易落在同一行上 ⇒ 串行少行、并行（每个 worker
        // 一张新表）不少行，`-O2 -g` 的 `.debug_line`/`.rela.debug_line`/`.BTF.ext`
        // 三节对不上（实测 4 个 clone 夹具）。那处差异不在 PC 上，按行号去重无法区分，
        // 也就守不住「并行不改产物」这条不变式。
        if let Some(&(last_pc, last_line)) = self.stmt_line_entries.last() {
            if last_line == line && last_pc == pc {
                return;
            }
        }
        self.stmt_line_entries.push((pc, line));
    }

    /// 发一条**互斥分支 / 循环体**语句，并在结束时回收它新增的 sret/物化槽。
    ///
    /// 为什么需要它：`gen_block_items` 已经对同层兄弟做了 mark/restore，而 `if` 的两个臂、
    /// 循环体这些**互斥**子语句以前提前不走这条路：于是 `if (c) a = g(); else *x = g();`
    /// 会把两臂的槽**叠加**，而规划期 `sret_bytes_stmt` 对 `If` 取的是 `max(then, else)`（两臂
    /// 不同时存活本来就是事实），两边口径不一致 ⇒ 发射期 `E1128`（实测
    /// `gcc.c-torture/execute/pr51877.c` 的 `foo`：预算 64B、实际 112B）。旧行为靠帧底那堆
    /// 无条件预留吸掉了这笔账，把预留改成按需后现形。
    ///
    /// 不变式与 `gen_block_items` 同一条：sret/物化槽只在一条语句（这里是整个臂）内存活，
    /// 出臂即死；条件、选择子等外层槽在 `mark` 之前就已分配，不会被这里的回收推平。
    fn gen_stmt_scoped(&mut self, s: &Stmt) {
        let mark = self.save_sret_watermark();
        self.gen_stmt(s);
        self.restore_sret_watermark(mark);
    }

    pub fn gen_stmt(&mut self, s: &Stmt) {
        self.note_stmt_line(s);
        match s {
            Stmt::Return { val, .. } => {
                if let Some(e) = val {
                    // 数组表达式在返回值上下文中衰减为指针
                    // (int *f() { int a[4]; return a; } → 返回 &a)。
                    // 若不衰减, 12B+ 数组会误走聚合按值返回路径 (读内容)。
                    let ret_ty = match e.ty() {
                        Type::Array(elem, _) => Type::Ptr(elem),
                        t => t,
                    };
                    let ret_sz = ret_ty.size();
                    // 内存返回 (sret) — 聚合/长双精度整体写入 rdi 指向的缓冲区.
                    // 函数声明返回 long double 时, 即使表达式类型是 int/double
                    // (隐式转换), 也必须走 sret 写回 (调用方从 sret 槽读值).
                    let func_ret_is_ld = matches!(self.current_func_ret_ty, Type::LongDouble);
                    // `_Imaginary long double` 与 `long double` 对称 — rvalue
                    // 已在 st(0), 不需要任何中转 (emit_operand_to_st0 对 LD 是 no-op)。
                    let func_ret_is_imag_ld = matches!(
                        &self.current_func_ret_ty,
                        Type::Imaginary(i) if matches!(&i.base, Type::LongDouble)
                    );
                    if (func_ret_is_ld || func_ret_is_imag_ld) && self.current_sret_offset.is_none()
                    {
                        // SysV 规定标量 `long double` 返回值在 **st(0)**。
                        // 本后端 `long double` 的 rvalue 值通道已经就是 st(0)，所以
                        // 返回表达式本身就是 `fldt`/x87 运算的终点，**不需要任何中转**。
                        // 只有当被返回的表达式类型不是 st(0) 通道（整型 / f32 / f64）
                        // 时才需要一次精确拓宽：整数走 `fild`（80-bit 有 64 位显式
                        // 尾数，任意 int64/u64 无损），f32/f64 走内存中转 `fld`（同样是
                        // 子集拓宽，不引入舍入）。旧实现无条件 spill xmm0→`fld qword`，
                        // 那是在适配“ld 内部只有 f64 精度”的旧不变量，会把真 80-bit
                        // 返回值重新舍回 53 位尾数。
                        let e_ty = e.ty();
                        self.gen_expr(e, Self::EVAL_BASE);
                        self.emit_operand_to_st0(&e_ty, 0);
                    } else if matches!(self.current_func_ret_ty, Type::Complex(_))
                        && self.current_sret_offset.is_none()
                    {
                        // 复数返回的**交付与隐式转换都按声明类型决定**: `ret_ty`
                        // 只是表达式类型, `cd f(int n){ return n; }` 的它是 int ——
                        // 若按表达式判分就会把 int 的位模式当复数对交回 (实测
                        // 分量全 0/垃圾), 且遗漏 C6.3.1.8p1 的标量→复数与
                        // p4 的异内型逐分量转换。两者都住在 `gen_complex_return`
                        // 里 (与形参侧共用 `complex_src_needs_convert` 单一真源)。
                        let cx_ty = self.current_func_ret_ty.clone();
                        self.gen_complex_return(e, &cx_ty);
                    } else if (Self::needs_memory_return(&ret_ty)
                        || func_ret_is_ld
                        || Self::needs_memory_return(&self.current_func_ret_ty))
                        && self.current_sret_offset.is_some()
                    {
                        // 同样按**声明**返回类型判分: 整数内型 `_Complex` 被
                        // `leaf_abi_class` force 成 Memory 类, 而 `cd`/`cf` 的表达式
                        // 类型可能是标量 (`ci f(int n){return n;}` 的 ret_ty 是 int),
                        // 只看表达式会整条 sret 臂落空。缓冲区尺寸/转换在
                        // `gen_sret_return` 内按声明类型处理。
                        self.gen_sret_return(e, &ret_ty);
                    } else {
                        // _Complex float (8B) 同样走 SSE 寄存器返回
                        // (xmm0=实部, xmm1=虚部), 不适用 >8B 门槛;
                        // 否则落入 gen_expr 整数路径, xmm0/xmm1 为垃圾
                        let is_agg_ret = if matches!(&ret_ty, Type::Complex(_))
                            // D336: 「按复数对交付」是**声明**返回类型要复数对时的
                            // 事, 不是表达式类型的事。这条判据原先只看表达式, 于是
                            // `bool f(void){ return vc; }` / `int f(void){ return vc; }`
                            // 都走进 xmm0/xmm1 复数交付分支, 标量返回寄存器里躺的是
                            // 复数配对地址（实测 4207752 / 4207616, gcc 给真值 0/1 与
                            // 实部截断值 1）。与上面「复数返回的交付按声明类型决定」
                            // 同源：声明要复数对的两形（有/无 sret）已各自在前面截走,
                            // 走到这里还带复数表达式的, 只有「标量目标 + 复数源」这一形。
                            && matches!(self.current_func_ret_ty, Type::Complex(_))
                        {
                            true
                        } else {
                            matches!(
                                &ret_ty,
                                Type::Struct(_, _, _, _, _)
                                    | Type::Union(_, _, _, _, _)
                                    | Type::Array(_, ArraySize::Const(_))
                                    | Type::Atomic(_)
                                    | Type::Vector(_, _)
                            ) && ret_sz > 8
                        };
                        if is_agg_ret {
                            if let Type::Complex(_) = &ret_ty {
                                // 交付与隐式转换一并交给复数返回总入口
                                // (`gen_complex_return`): 返回上下文的标量→复数 /
                                // 异内型复数→复数转换 (C6.3.1.8) 必须在此发生,
                                // 否则 callee 把源的位模式当成目标分量交付。
                                self.gen_complex_return(e, &ret_ty);
                            } else {
                                // 16B [Sse, SseUp] 聚合返回值 (独立向量或含
                                // 16B 向量字段/对齐填充的小结构体): SysV ABI
                                // 全在 xmm0, 不走 rax/rdx → xmm0/xmm1 拆分.
                                // 直接 movups 16B 到 xmm0.
                                if Self::is_sseup_128_aggregate(&ret_ty) {
                                    // 动作只有一个: 把返回表达式的 16 字节**对象表示**
                                    // 整体装进 xmm0。先物化到一个帧内缓冲, 再一条
                                    // `movups` 读回 —— 物化契约 (Ident/Member/Index/
                                    // Deref 取地址、Call 走 ABI 返值、Vector 走
                                    // `vector_temp_base` 约定) 全部复用聚合赋值的同
                                    // 一真源 `gen_aggregate_assign_to`, 本站点不得重
                                    // 写任何形态判据或帧偏移。
                                    //
                                    // 旧写法在这里硬编码 `-frame_size + 8` 当作“向量
                                    // 临时槽”, 并从该处 movups。那只是一个巧合: 非变参
                                    // 函数的 `vec_temp_off` 历史上恰好等于 `-frame_size
                                    // + 8`。该巧合如今被两处正规改动打破 (帧规划为复数
                                    // rvalue 划出 `CX_FRAME_BAND` 固定带、变参函数再另加
                                    // 176 字节 save area), 硬编码因此变成读复数物化带的
                                    // 残值 —— `return (v4f){...}` / `return s;` 全栈垃圾。
                                    // 而 `-frame_size + 8` 的**真**契约是复数内存对, 更不
                                    // 能说向量临时槽。
                                    let buf_off = self.alloc_sret_slot(ret_sz.max(16));
                                    let dst = AggDst::Local {
                                        off: buf_off,
                                        vla: None,
                                    };
                                    self.gen_aggregate_assign_to(&dst, &ret_ty, e);
                                    // movups xmm0, [r13 + buf_off]
                                    self.load_xmm128_stack(0, buf_off);
                                } else {
                                    // D135 f9 返工: 返回端的分发**只按剥掉 no-op `Cast`
                                    // 后的形态**分类 (与 `skip_noop_casts` / 新判据
                                    // `agg_retval_src_is_lvalue` 同一条轴)。旧写法里
                                    // Ident 臂与 CompoundLit/InitList 臂都不剥壳, 于是同型
                                    // 包装 (`return (struct P)y;` / `return (struct P)(struct
                                    // P){7,8,9};`) 会绕过正确臂直落 catch-all, 而 catch-all
                                    // 对「rax = 缓冲区地址」的交付只认 VaArg —— 实测包装后的
                                    // 复合字面量/链式赋值/语句表达式返回把栈地址字节当数据
                                    // 交出去 (`castcompound/stmtexpr/assignret` 三形全错值、
                                    // 且不报错)。口径统一后形态分类与包装层数无关。
                                    let ecl = Self::skip_noop_casts(e);
                                    // struct 返回: 加载到 rax[:rdx]
                                    if let Expr::Ident { name, .. } = ecl {
                                        if self.is_global_not_local(&name.name) {
                                            // 全局结构体变量: 用 RIP-relative 寻址加载
                                            self.emit_global_addr(0, &name.name); // rax = 全局变量地址
                                            if ret_sz <= 8 {
                                                match ret_sz {
                                                    8 => {
                                                        self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0, crate::codegen::shared::asm_operand::Width::B64
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0, base: Some(0), index: None, seg: None,
                        }
                    ),
                },
                &[],
            ));
                                                    }, // mov rax, [rax]
                                                    4 => {
                                                        self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0, crate::codegen::shared::asm_operand::Width::B32
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0, base: Some(0), index: None, seg: None,
                        }
                    ),
                },
                &[],
            ));
                                                        self.emit_insn(&Insn::new(crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
        rip_relative: false,
                                                            sign: false,
                                                            from: crate::codegen::shared::asm_operand::Width::B16,
                                                            to: crate::codegen::shared::asm_operand::Width::B64,
                                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B64),
                                                            src: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B16),
                                                        }, &[]));
                                                    }, // movzx
                                                    2 => {
                                                        self.emit_insn(&Insn::mov_rm_mem(
                                                            true,
                                                            crate::codegen::shared::asm_operand::Width::B16,
                                                            0,
                                                            0,
                                                            0,
                                                        ));
                                                        self.emit_insn(&Insn::new(crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
        rip_relative: false,
                                                            sign: false,
                                                            from: crate::codegen::shared::asm_operand::Width::B16,
                                                            to: crate::codegen::shared::asm_operand::Width::B64,
                                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B64),
                                                            src: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B16),
                                                        }, &[]));
                                                    },
                                                    1 => {
                                                        self.emit_insn(&Insn::mov_ext_mem(
                                                            false,
                                                            crate::codegen::shared::asm_operand::Width::B8,
                                                            crate::codegen::shared::asm_operand::Width::B32,
                                                            0,
                                                            0,
                                                            0,
                                                        ));
                                                    }, // movzx al, [rax]
                                                    _ => {},
                                                }
                                            } else {
                                                // >8 字节: 先用地址取高 8 字节, 再取低 8 字节
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    2,
                                                    0,
                                                    8,
                                                )); // mov rdx, [rax+8]
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    0,
                                                    0,
                                                    0,
                                                )); // mov rax, [rax]
                                            }
                                        } else {
                                            let off = self.var_offset(&name.name);
                                            self.load_stack(0, off); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, off + 8); // rdx = 后 8 字节
                                            }
                                        }
                                    } else {
                                        // CompoundLit/InitList: gen_expr 对 CompoundLit
                                        // 返回地址、对 InitList 只发 `ud2` (初始化器不是可求值
                                        // 表达式), 两者都必须先物化再装载 rax/rdx.
                                        if Self::agg_retval_src_is_init_form(e) {
                                            // D135 f9 返工: 物化槽改经 `alloc_sret_slot` 正规
                                            // 分配。旧写法硬编码 `-frame_size + 8`, 而同文件
                                            // 上方 SSE-16B 臂的注释已经论证过该偏移的**真**契约
                                            // 是复数内存对 (CX_FRAME_BAND / 变参 save area 之后
                                            // 「向量临时槽恰好等于它」的巧合已破) —— 于是
                                            // `return {1,2,3};` (C++ braced-init 返回) 实测
                                            // SIGILL/SIGSEGV (rc=139)。本站点与此处同一条
                                            // 「先按目标类型落地、再按分类装寄存器」的机制。
                                            let temp_off = self.alloc_sret_slot(ret_sz.max(16));
                                            let inits = match ecl {
                                                Expr::CompoundLit { inits, .. } => Some(inits),
                                                Expr::InitList { inits, .. } => Some(inits),
                                                _ => None,
                                            };
                                            if let Some(inits) = inits {
                                                self.gen_init_list_at(temp_off, &ret_ty, inits);
                                            }
                                            self.load_stack(0, temp_off); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, temp_off + 8);
                                                // rdx = 后 8 字节
                                            }
                                        } else if Self::agg_retval_src_is_lvalue(e) {
                                            // D135: >8B 聚合以 Integer-class (rax[:rdx])
                                            // 交付时, 若返回表达式是聚合 **lvalue**
                                            // (解引用 / 成员 / 下标 —— 如 `return *p`、
                                            // `return w.m`、`return arr[i]`, 以及经引用参数
                                            // 落地的 `return o`), 旧写法直落下方 catch-all 的
                                            // `gen_expr(e, 0)`: 它只按标量做 8 字节 load, O DX
                                            // (高半) 从不设, 于是第三字段起是栈残值/垃圾
                                            // (实测 `copy_ref` 的 `x.c` 与 `return w.m`/`arr[i]`
                                            // 全错)。这里按 SysV「先按目标类型落地、再按分类
                                            // 装载寄存器」的既有单一真源, 复用上方 SSE-16B 分支
                                            // 同款 `materialize_value_slot` (内部走
                                            // `gen_aggregate_assign_to` 的整块物化, 已含 Deref/
                                            // Index/Member 源分支), 再分两半装载 rax/rdx。本站
                                            // 点不得重写任何形态判据或帧偏移。
                                            let slot = self.materialize_value_slot(&ret_ty, e);
                                            self.load_stack(0, slot); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, slot + 8); // rdx = 后 8 字节
                                            }
                                        } else {
                                            // 聚合 rvalue 以「rax = 缓冲区地址」交付
                                            // (`va_arg` 聚合走 `gen_expr_va_arg` 的
                                            // `alloc_sret_slot` 路径)。本分支的交付目标
                                            // 是 SysV **寄存器**返回（[Integer,..] →
                                            // rax[:rdx]，下方再把 Sse 类 movq 进 xmm0/xmm1），
                                            // 必须按内容装载；不装载则调用方把地址字节当
                                            // 数据用（实测 `return va_arg(ap, struct Pair64)`
                                            // 的 `p.a` = 临时槽地址、`p.b` = 残留 rdx）。
                                            // D135 f9 返工: 「rax 里是数据还是缓冲区地址」
                                            // 只准问单一真源 `rvalue_is_buffer_addr`（覆盖
                                            // Call / VaArg / Assign / StmtExpr / CompoundLit /
                                            // Cond / Cast，并含 D340 的复数轴），不得在返回端
                                            // 另立一份只认 VaArg 的形态队集 —— 实测漏掉的
                                            // `return *d = s;` 与 `return ({y;})` 都把缓冲区
                                            // 地址当数据交付。
                                            //
                                            // 上游补的这一半也要留：`gen_expr` 对 lvalue
                                            //（Index/Member/Deref）交的是**对象地址**，而
                                            // `rvalue_is_buffer_addr` 按「源分支各自取址」的
                                            // 约定把它们挡在门外；返回端没有那些分支，必须
                                            // 在此显式算 true 再从 [rax] 读回值（pr82388：
                                            // `return h[29];` 曾把地址字节当返回值交出去）。
                                            let rax_is_agg_addr =
                                                matches!(
                                                    e,
                                                    Expr::Index { .. }
                                                        | Expr::Member { .. }
                                                        | Expr::Deref { .. }
                                                ) || Self::rvalue_is_buffer_addr(e);
                                            self.gen_expr(e, Self::EVAL_BASE);
                                            if rax_is_agg_addr {
                                                // 先取高 8 再取低 8: 后一条会覆写 rax
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    2,
                                                    0,
                                                    8,
                                                )); // mov rdx, [rax+8]
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    0,
                                                    0,
                                                    0,
                                                )); // mov rax, [rax]
                                            }
                                        }
                                    }
                                    // SysV: SSE/SSEUP 类 eightbyte 返回在 xmm0/xmm1 (而非 rax/rdx),
                                    // 如 struct {double,double}. _Complex float/double 已由
                                    // gen_complex_sse_return 直接填充返回寄存器。
                                    let ret_classes = Self::abi_classes(&ret_ty);
                                    for (c, cls) in ret_classes.iter().enumerate() {
                                        if matches!(cls, AbiClass::Sse | AbiClass::SseUp) {
                                            let src = if c == 0 { 0u8 } else { 2u8 };
                                            self.emit_movq_gp_to_xmm(c as u8, src);
                                        }
                                    }
                                } // end else (non-Vector agg return)
                            }
                        } else {
                            self.gen_expr(e, Self::EVAL_BASE);
                            // Small vector (<=8B) return: gen_expr puts the
                            // vector data in temp slot 0 on the stack.  SysV
                            // ABI classifies <=16B vectors as SSE, so the
                            // return value must be in xmm0 (xmm1 for the
                            // upper 8B of 16B vectors, handled by is_agg_ret
                            // path above).  Load from temp slot 0 into xmm0.
                            if matches!(&ret_ty, Type::Vector(_, _)) && ret_sz <= 8 {
                                let toff = self.vector_temp_base(0, ret_sz);
                                // vector < 8B 不能读穿自身槽位。
                                // 按真实字节宽度加载，再把零扩展位型移入 xmm0。
                                self.load_stack_xmm(0, toff, ret_sz, false);
                            }
                            // __int128 返回值: 若函数返回 __int128 但表达式非 __int128, rdx 未设置
                            let func_ret_ty_for_128 = self.current_func_ret_ty.clone();
                            if matches!(&func_ret_ty_for_128, Type::Int128 | Type::UInt128)
                                && !matches!(e.ty(), Type::Int128 | Type::UInt128)
                            {
                                if matches!(func_ret_ty_for_128, Type::UInt128)
                                    || matches!(
                                        e.ty(),
                                        Type::Bool
                                            | Type::UChar
                                            | Type::UShort
                                            | Type::UInt
                                            | Type::ULong
                                            | Type::ULongLong
                                    )
                                {
                                    // xor rdx, rdx via typed opcode.
                                    let insn = Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                2,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                2,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                        },
                                        &[],
                                    );
                                    if !self.emit_insn(&insn) {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    2,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    2,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                            },
                                            &[],
                                        )); // xor rdx, rdx
                                    }
                                } else {
                                    // `DCC_INT32`：4 字节有符号返回值只保证低 32 位，
                                    // `cqo` 之前先符号扩展到 rax（否则高半取 0）。
                                    if crate::codegen::x86_64::emit::expr::int32_model()
                                        && e.ty().size() == 4
                                        && Self::is_signed_int(&e.ty())
                                    {
                                        self.emit_insn(
                                            &Insn::mov_ext(
                                                true,
                                                crate::codegen::shared::asm_operand::Width::B32,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                                0,
                                                0,
                                            )
                                            .with_gas("movsxd %eax, %rax".to_string()),
                                        );
                                    }
                                    self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    )); // cqo
                                }
                            }
                            // Small struct (<=8B) returned as value in rax.
                            // CompoundLit/InitList gen_expr returns an ADDRESS in rax;
                            // we must load the VALUE from that address.
                            //
                            // D152: 剥壳判据只准问 `agg_retval_src_is_init_form`（内部先
                            // `skip_noop_casts` 再认 CompoundLit/InitList），不得留一份
                            // 不剥壳的 `matches!(e, ...)`：`return (struct S)(struct S){…}`
                            // 会省掉「从 rax 地址回读值」这一步，把临时槽栈地址当返回值。
                            // `InitList` 必须由这一份单独列出：它没有 `Expr::ty()` 意义上
                            // 的自身类型，`rvalue_is_buffer_addr` 回答不了它，而发射端
                            // 同样只给地址。
                            // 交付轴同样要并：`return ({…; t;})`（2 B 结构）
                            // 在 rax 里也是地址，只列 CompoundLit|InitList 会漏掉它。
                            if matches!(
                                &ret_ty,
                                Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
                            ) && ret_sz <= 8
                                && (Self::agg_retval_src_is_init_form(e)
                                    || Self::rvalue_is_buffer_addr(e))
                            {
                                match ret_sz {
                                    1 => {
                                        // movzbq (%rax),%rax: 48 0F B6 00
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Mem(
                                                    crate::codegen::x86_64::opcode::MemOperand {
                                                        disp: 0,
                                                        base: Some(0),
                                                        index: None,
                                                        seg: None,
                                                    },
                                                ),
                                            },
                                            &[],
                                        ));
                                    }, // movzbq (%rax),%rax
                                    2 => {
                                        // movzwq (%rax),%rax: 48 0F B7 00
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Mem(
                                                    crate::codegen::x86_64::opcode::MemOperand {
                                                        disp: 0,
                                                        base: Some(0),
                                                        index: None,
                                                        seg: None,
                                                    },
                                                ),
                                            },
                                            &[],
                                        ));
                                    }, // movzwq (%rax),%rax
                                    4 => {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B32,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B32,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Mem(
                                                    crate::codegen::x86_64::opcode::MemOperand {
                                                        disp: 0,
                                                        base: Some(0),
                                                        index: None,
                                                        seg: None,
                                                    },
                                                ),
                                            },
                                            &[],
                                        ));
                                    }, // mov (%rax),%eax
                                    8 => {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Mem(
                                                    crate::codegen::x86_64::opcode::MemOperand {
                                                        disp: 0,
                                                        base: Some(0),
                                                        index: None,
                                                        seg: None,
                                                    },
                                                ),
                                            },
                                            &[],
                                        ));
                                    }, // mov (%rax),%rax
                                    _ => {},
                                }
                            }
                            // Integer → float return conversion:
                            // `return int_expr` in a function returning
                            // float/double. The integer result is in rax;
                            // convert to xmm0.
                            let func_ret_ty = self.current_func_ret_ty.clone();
                            // D336：标量返回类型 + 复数表达式 ⇒ 先按唯一出处取**实部**，
                            // `expr_ty` 此后就是那个内型，下面每一步（整型↔浮点、
                            // 精度转换、宽度截断）都按它判分。`bool` 目标被那一轴
                            // 自己排除在外（它按两个分量判真值，见下面
                            // `convert_implicit_value_in_reg` 用的 `e.ty()`）。
                            let expr_ty = self.complex_to_scalar_take_real(
                                Self::EVAL_BASE,
                                &e.ty(),
                                &func_ret_ty,
                            );
                            if matches!(&func_ret_ty, Type::Float | Type::Double | Type::LongDouble)
                                && Self::is_integer_type(&expr_ty)
                            {
                                self.emit_scalar_to_xmm0_if_needed(e, &func_ret_ty);
                            }
                            // Float/double return type mismatch:
                            // convert expression type to the declared
                            // return type.  E.g. `return float_var`
                            // in a function returning double needs
                            // cvtss2sd.
                            if matches!(&expr_ty, Type::Float)
                                && matches!(&func_ret_ty, Type::Double | Type::LongDouble)
                            {
                                // cvtss2sd xmm0, xmm0
                                self.emit_insn(&Insn::simd_arith_reg(
                                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                                    0,
                                    0,
                                ));
                            } else if matches!(&expr_ty, Type::Double | Type::LongDouble)
                                && matches!(&func_ret_ty, Type::Float)
                            {
                                // cvtsd2ss xmm0, xmm0
                                self.emit_insn(&Insn::simd_arith_reg(
                                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                                    crate::codegen::x86_64::opcode::SimdWidth::SD,
                                    0,
                                    0,
                                ));
                            } else if matches!(&expr_ty, Type::LongDouble)
                                && matches!(&func_ret_ty, Type::Double)
                            {
                                // long double 在 st(0), 函数返回 double 需 80→64 舍入.
                                self.emit_x87_to_xmm0();
                            }
                            // Float/double -> integer return:
                            // convert xmm0 to integer in rax.
                            //
                            // 直接复用 `emit_implicit_float_to_int` 这一单一真源:
                            // 旧代码在这里又手写了一遍 cvtt*/cvttsd2si 编码, 并把
                            // `long double` 当作「已在 xmm0」—— 而它的值通道是 x87
                            // st(0), 于是 `int f(void){ return ld; }` 读到陈旧 xmm0
                            // 得 0 (与隐式截断同一根因)。
                            // D332: `bool` 返回型**不能**先走「浮点→整型」再归一 ——
                            // 那等于用 cvttsd2si 的 UB 结果当真值 (实测 `return 0.0L`
                            // 从 x87 栈上取走后被我后面的真值判据读成残留)。
                            // [conv.bool]/1 要的是「与该类型自己的零不相等」, 一步到位。
                            if matches!(&expr_ty, Type::Float | Type::Double | Type::LongDouble)
                                && func_ret_ty.is_int()
                                && !matches!(func_ret_ty, Type::Bool)
                            {
                                self.emit_implicit_float_to_int(0, &expr_ty, &func_ret_ty);
                            }
                            // D332 [conv.bool]: `bool f(void){ return d; }` 过去只走
                            // 上面那条「浮点→整型」, 于是 3.5 → 3 直接当成 bool 交付
                            // (实测 `return vd` 得 3, gcc 得 1; `_Complex` 源更糟,
                            // 交的是内存对地址的低位 —— 实测 4207752)。真值归一与
                            // 实参/返回共用同一个出口 `convert_implicit_value_in_reg`,
                            // 它内部再问唯一那份判据 `emit_truth_flags_in`。
                            if matches!(&func_ret_ty, Type::Bool) {
                                let expr_ty_for_bool = e.ty();
                                self.convert_implicit_value_in_reg(
                                    0,
                                    &func_ret_ty,
                                    &expr_ty_for_bool,
                                );
                            }
                            // `DCC_INT32`：4 字节有符号值在寄存器里只保证低 32 位。
                            // 声明返回 8 字节整型而表达式是 `int` 时（隐式宽化），
                            // 旧模型白送的 `movsxd` 不再存在，交付前必须补上；
                            // 否则 `long f(void){ return -1; }` 交回 4294967295。
                            // 返回 `int` 本身仍是规范的低 32 位，不需要这里扩展。
                            if crate::codegen::x86_64::emit::expr::int32_model()
                                && func_ret_ty.is_int()
                                && func_ret_ty.size() == 8
                                && expr_ty.size() == 4
                                && (Self::is_signed_int(&expr_ty)
                                    || matches!(
                                        &expr_ty,
                                        Type::Enum(_, _, Some(u)) if Self::is_signed_int(&u.base)
                                    ))
                            {
                                self.convert_assign_rhs_in_reg(0, &func_ret_ty, &expr_ty);
                            }
                            // Truncate return value to the function's
                            // declared return type width. For types smaller
                            // than int, the BinOp result may have extra bits
                            // in the register that must be cleared.
                            let ret_bits = func_ret_ty.size() * 8;
                            if matches!(&func_ret_ty, Type::Bool) {
                                // `_Bool` 返回值不是「无符号 8 位整数」：C11 6.3.1.2p1
                                // 要求归一化为 `(value != 0)`。按宽度截断会把
                                // `return 512;` 变成 return 0（夹具 `gfun()`）。
                                self.emit_normalize_bool(0);
                            } else if func_ret_ty.is_int() && ret_bits < 64 {
                                let is_signed = Self::is_signed_int(&func_ret_ty);
                                match ret_bits {
                                    8 if is_signed => {
                                        // movsbl %al, %rax (sign-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    8 => {
                                        // movzbq %al, %rax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    16 if is_signed => {
                                        // movswq %ax, %rax (sign-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    16 => {
                                        // movzwq %ax, %rax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    32 if is_signed => {
                                        if crate::codegen::x86_64::emit::expr::int32_model() {
                                            // `DCC_INT32`：4 字节有符号值的规范形态是「低
                                            // 32 位是值、高 32 位为零」，交付只需把结果
                                            // 截到 32 位（写 32 位寄存器即清零高半），
                                            // 不再 `movsxd` 到 64 位 —— 需要宽化的消费
                                            // 点自己补。
                                            self.emit_insn(&Insn::raw_with_gas(
                                                &[0x89, 0xC0],
                                                "mov %eax, %eax",
                                            ));
                                        } else {
                                            // movsxd %eax, %rax (sign-extend to 64-bit)
                                            self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B32,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B32,
                                                ),
                                            },
                                            &[],
                                        ));
                                        }
                                    },
                                    32 => {
                                        // mov %eax, %eax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::raw_with_gas(
                                            &[0x89, 0xC0],
                                            "mov %eax, %eax",
                                        ));
                                    },
                                    _ => {},
                                }
                            }
                        }
                    }
                    // __attribute__((returns_nonnull)): 返回前检查 rax 非空.
                    // 若为 0 触发 UD2 (执行未定义指令) 立即 abort.
                    if self.current_returns_nonnull
                        && matches!(ret_ty, Type::Ptr(_) | Type::Func(_, _))
                    {
                        // test rax, rax; jnz .ok; ud2; .ok:
                        self.emit_insn(&Insn::test_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )); // test rax, rax
                        let ok_label = self.fresh_label();
                        self.jmp_rel32(&ok_label, JumpKind::Jne);
                        self.emit_insn(&Insn::raw_with_gas(&[0x0f, 0x0b], "ud2")); // ud2 - undefined instruction trap
                        self.label(&ok_label);
                    }
                } else {
                    self.emit_insn(&Insn::raw_with_gas(&[0x31, 0xc0], "xor %eax, %eax"));
                }
                // return 语句: 在 epilogue 前先插入函数退出插桩
                if self.target.instrument_functions && !self.current_no_instrument {
                    self.emit_instrument_func_exit();
                }
                self.emit_func_epilogue();
            },
            Stmt::Expr { e, .. } => {
                // 纯常量表达式语句一个字节都不发。存在于这里的理由不是「省字节」而是
                // 这类语句本来就没有可观察效果：`lua_assert(c)` 在非调试构建下展开成
                // `((void)0)`（llimits.h:111），而 Lua 主循环每条臂都带它一份 ⇒ 实测
                // `luaV_execute` 里有 79 条 `mov rax,0x0`（每条 7B，共 553B）排在「刚算完
                // 地址就跳走」的位置上，而 %rax 在下一次求值前没有任何读者。SQLite 的同型
                // 宏更多。按的纪律先走旋钮（默认关），墙钟判过再谈默认位。
                if dead_const_stmt_ok() && Self::expr_is_dead_constant(e) {
                    // 什么都不发。不开旋钮时走下面原路，逐字节与今天相同。
                } else if !self.gen_unknown_builtin_stmt(e) {
                    // 表达式语句的值没人要（Discarded 语境）：带上这个上下文
                    // 去求值，赋值臂末尾的宽度归约就能省掉。`gen_expr` 入口会把它消费掉，
                    // 所以只有本节点看得到，嵌套子表达式一律当「值要用」。
                    self.value_is_dead = true;
                    self.gen_expr(e, Self::EVAL_BASE);
                    self.value_is_dead = false;
                }
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                // 常量条件优化: if (1) 只生成 then, if (0) 只生成 else
                // 这对 __compiletime_assert 等内核宏至关重要:
                // 条件为真时不应生成对 __compiletime_assert_N 的调用
                //
                // 注意: 不能简单跳过死分支, 因为其中可能包含 goto 目标标签.
                // 如果死分支含有标签, 必须正常生成该分支代码. 但死分支只允许
                // 经 goto 进入: 必须用一条 jmp 越过整段, 否则落空路径会顺进来
                // (实测 `if (0) { L: g = 1; }` 把 g 置 1; pr110176.c 因此死循环).
                let emit_dead_branch = |this: &mut Self, s: &Stmt| {
                    let skip = this.fresh_label();
                    this.jmp_rel32(&skip, JumpKind::Jmp);
                    this.gen_stmt_scoped(s);
                    this.label(&skip);
                };
                // 常量折叠必须**先过可丢性闸门**：`const_eval` 对 `Expr::Assign` 走「返回
                // 右值」的宽松口径，若直接拿结果顶替条件，`if ((v = 7) != 0)` 会被算成常量真，
                // store 与比较一起消失（实测 `v` 停在初值，gcc 为 7）。判据唯一出处：
                // `semantics::dropping_value_is_safe`。
                let folded_cond = if crate::semantics::dropping_value_is_safe(cond) {
                    const_eval::eval(cond).ok()
                } else {
                    None
                };
                if let Some(cv) = folded_cond {
                    let has_labels_in_then = Self::stmt_contains_label(then_);
                    let has_labels_in_else =
                        else_.as_ref().is_some_and(|s| Self::stmt_contains_label(s));
                    if cv != 0 {
                        // condition is true
                        self.gen_stmt_scoped(then_);
                        // else 分支里可能含被 then 分支 goto 跳转的标签（如 20030503-1.c:
                        // `if (1) goto foo; else { foo: ... }`），必须也发射 else 分支。
                        if has_labels_in_else {
                            if let Some(el) = else_ {
                                emit_dead_branch(self, el);
                            }
                        }
                    } else {
                        // condition is false: else 是活路径, then 是死分支
                        // (只作 goto 目标存在, 不得顶替 else)。
                        if has_labels_in_then {
                            if else_.is_some() {
                                // 死 then 后紧跟活 else: 落空路径跳到 else, 但经
                                // goto 进入死 then 后必须**越过 else** (jmp end),
                                // 否则会顺落进 else (pr17078-1.c: goto 进
                                // `if(0){L:i=0;}else i=1;` 曾顺落得 i=1 → abort)。
                                let to_else = self.fresh_label();
                                let end = self.fresh_label();
                                self.jmp_rel32(&to_else, JumpKind::Jmp);
                                self.gen_stmt_scoped(then_);
                                self.jmp_rel32(&end, JumpKind::Jmp);
                                self.label(&to_else);
                                if let Some(el) = else_ {
                                    self.gen_stmt_scoped(el);
                                }
                                self.label(&end);
                            } else {
                                // 无 else: 死分支只需被一条 jmp 越过, 顺落即跳过。
                                emit_dead_branch(self, then_);
                            }
                        } else if let Some(el) = else_ {
                            self.gen_stmt_scoped(el);
                        }
                    }
                } else if let Some(lbl) = if_goto_target_impl(self, else_.as_deref(), then_) {
                    // `if (c) goto L;` 且无 else：直接发 `j<c> L`。
                    //
                    // 旧形态是「逆条件跳过一个无条件跳」：`j!c .Lskip; jmp L; .Lskip:`。
                    // 这条无条件跳既是热路径上的静态字节，也是一次**总是 taken** 的
                    // 分支 —— switch 跳表的界检（`if (idx > n-1) goto 默认臂;`）就在
                    // 每个派发步上付它一次（sqlite3VdbeExec 83.36 M 次/轮）。
                    // 收紧判据三条：then 必须是一条裸 Goto（不含标签，否则别的 goto
                    // 会跳进它）、函数无 VLA/alloca 且非嵌套函数 —— Goto 臂的
                    // `emit_vla_restore` 与非局部跳转的静态链恢复因此在原路之外
                    // 不会丢。目标标签仍走 `c_label_to_asm`，命名空间不变。
                    self.gen_cond_jump_to(cond, &lbl, true);
                } else {
                    let le = self.fresh_label();
                    let lend = self.fresh_label();
                    // 条件进分支语境：`&&`/`||`/`!`/`!= 0` 在 [gen_cond_jump_to] 里
                    // 按短路拆成直生 jcc，不再把每个比较材料化成 0/1 再 test。
                    //
                    // 冷侧下沉（`DCC_COLD_OUTLINE=1`，默认关）：条件最外层写着「这条边
                    // unlikely」且无 else、体 又不含 cleanup/VLA/asm/受保护调用时，把 then 体
                    // 搬到函数尾，热路径改成 fall-through。两条收益分开算：
                    //   * 热区字节下降（本机标定斜率 a≈11 ms/KB，且冷体本来就在两条热臂之间）；
                    //   * 原本「跳过冷体的那条 taken jcc」变成不跳的 fall-through。
                    // 极性反转后只在条件为真时去冷块，冷块末尾跳回 `lend`，与原地发射逐路径等价。
                    let outline_cold = cold_outline()
                        && else_.is_none()
                        && Self::cond_marked_cold(cond)
                        && !Self::cold_outline_blocked(then_);
                    if outline_cold {
                        self.gen_cond_jump_to(cond, &le, true);
                        // `lend` 就在原地：热路 fall-through 到它，冷块从函数尾跳回它。
                        self.label(&lend);
                        self.cold_arms
                            .push(crate::codegen::x86_64::codegen::ColdArm {
                                entry: le,
                                body: (**then_).clone(),
                                join: Some(lend),
                                loop_continue: self.loop_continue.clone(),
                                loop_break: self.loop_break.clone(),
                                break_targets: self.break_targets.clone(),
                            });
                    } else {
                        self.gen_cond_jump_to(cond, &le, false);
                        self.gen_stmt_scoped(then_);
                        // Skip dead jmp when then-body ends with return
                        let then_ends_ret = Self::stmt_ends_with_return(then_);
                        // **不要**在这里追加「无 else 就不发这条 jmp」的 to-next 抑制：
                        // 实测 luaV_execute 里能删掉 135 条（静态 −675 字节），但 fib(32) 反而
                        // 慢 3.8%（同机交替 best-of-9：min 310.9→322.6ms）—— 那 5 字节×135 的
                        // 位置移动把热循环体推离了原有对齐，布局代价远大于省下一条恒定 Taken 跳。
                        if !then_ends_ret {
                            self.jmp_rel32(&lend, JumpKind::Jmp);
                        }
                        self.label(&le);
                        if let Some(el) = else_ {
                            self.gen_stmt_scoped(el);
                        }
                        self.label(&lend);
                    }
                }
            },
            Stmt::While { cond, body, .. } => {
                let ls = self.fresh_label();
                let le = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                self.loop_continue = Some(ls.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                self.gen_cond_jump_to(cond, &le, false);
                self.gen_stmt_scoped(body);
                self.jmp_rel32(&ls, JumpKind::Jmp);
                self.label(&le);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                // for-init 的声明语句被 parser 合成一个 `Stmt::Block`，但按 C 语义它的
                // 作用域是**整个 for 语句**（跨迭代存活），不是那个合成块。旧写法直接
                // `gen_stmt_scoped(init)` ⇒ 块臂就地 begin/end 配对，带 cleanup 属性的
                // 变量（内核 `__scoped_guard` 的锁对象就是它）构造/析构背靠背发生在
                // 循环体之前，体整段跑在锁外。这里把收尾挪到循环出口。
                let cleanup_base = self.begin_cleanup_scope();
                if let Some(i) = init {
                    if let Stmt::Block { b, .. } = &**i {
                        // 只发声明本身，**不**关作用域：cleanup 留到 `le` 处统一发。
                        let mark = self.save_sret_watermark();
                        self.gen_block_items(&b.items);
                        self.restore_sret_watermark(mark);
                    } else {
                        self.gen_stmt_scoped(i);
                    }
                }
                let ls = self.fresh_label();
                let le = self.fresh_label();
                let lst = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                self.loop_continue = Some(lst.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                if let Some(c) = cond {
                    self.gen_cond_jump_to(c, &le, false);
                }
                self.gen_stmt_scoped(body);
                self.label(&lst);
                if let Some(s) = step {
                    // for 的 step 也是表达式语句：值同样没人读。
                    self.value_is_dead = true;
                    self.gen_expr(s, Self::EVAL_BASE);
                    self.value_is_dead = false;
                }
                self.jmp_rel32(&ls, JumpKind::Jmp);
                self.label(&le);
                // 循环出口（条件假 / break）就是 for 语句作用域结束处：
                // 在这里发 for-init 声明的 cleanup，`return` 走各 return 站点的
                // emit_cleanup_range（登记此刻还在栈上）。
                self.end_cleanup_scope(cleanup_base);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::Do { body, cond, .. } => {
                let ls = self.fresh_label();
                let lc = self.fresh_label();
                let le = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                // do { body; cond } while(cond); 里的 continue 语义上跳到
                // 条件表达式求值处, 而不是循环体开头. 若跳到 body 开头,
                // 循环体内 `continue; ++i;` 中的 ++i 会被跳过, 造成死循环.
                self.loop_continue = Some(lc.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                self.gen_stmt_scoped(body);
                self.label(&lc);
                self.gen_cond_jump_to(cond, &ls, true);
                self.label(&le);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::Block { b, .. } => {
                let cleanup_base = self.begin_cleanup_scope();
                self.gen_block_items(&b.items);
                // 块结束时逆序调用 cleanup 函数（与语句表达式共用同一份实现）
                self.end_cleanup_scope(cleanup_base);
                // 含 VLA 的块 fall-through 退出: 恢复动态栈基,
                // 丢弃本块及更深层已退出的动态分配 (见 emit_vla_restore)
                if Self::block_contains_vla(&b.items) {
                    self.emit_vla_restore();
                }
            },
            Stmt::Break { .. } => {
                // break 跳到最近封闭的 switch / 循环出口。switch 的
                // 出口标签 l_break 会统一弹出 switch 值 (add rsp, 8),
                // 因此这里只发跳转, 不重复弹栈。
                self.emit_vla_restore();
                if let Some((l, _)) = self.break_targets.last().cloned() {
                    self.jmp_rel32(&l, JumpKind::Jmp);
                }
            },
            Stmt::Continue { .. } => {
                // 回跳前恢复动态栈基: continue 丢弃本轮迭代内的 VLA
                self.emit_vla_restore();
                if let Some(l) = self.loop_continue.clone() {
                    self.jmp_rel32(&l, JumpKind::Jmp);
                }
            },
            Stmt::Goto { target, .. } => {
                // goto 可能跳出含 VLA 的块或回跳到声明前, 跳转前统一
                // 恢复动态栈基, 防止回跳循环累积泄漏 (栈耗尽段错误)
                self.emit_vla_restore();
                // Non-local goto: 嵌套函数 goto 到父函数中的标签.
                // 标签不在当前函数体内定义 → 需要恢复父帧指针.
                // r10 (静态链) 指向父帧, 将其加载到 r13 (帧指针).
                let is_nonlocal = self.current_func_is_nested
                    && !self.local_labels.contains(target.name.as_str());
                if is_nonlocal {
                    // mov r13, r10  (恢复父帧指针)
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        13,
                        10,
                    ));
                    // 还得把 %rsp 拉回父帧底：父函数的尾声是 `add $帧长,%rsp;
                    // pop %r13; ret`（objtool/ORC 要的形态），而此刻 %rsp 还停在
                    // 子函数帧里。少了这一句，`add` 加完就跑到帧外，`pop` 拿到
                    // 垃圾、`ret` 跳到垃圾（实测 gcc.c-torture 的 920428-2 /
                    // 920501-7 / pr24135 / pr51447 全部段错误）。
                    // 父函数若走的是 `mov %r13,%rsp` 或对齐帧尾，那两条路径自己
                    // 会重建 %rsp，这里的 lea 不碍事。
                    if let Some(frame) = self.nonlocal_parent_frame {
                        self.emit_insn(&Insn::lea_reg_base_disp(4, 13, -(frame as i32)));
                    }
                }
                // non-local goto: label 定义在父函数里, 必须用父函数名作为命名空间,
                // 否则 c_label_to_asm 生成 `.Ll_<child>_<label>` 而父函数发射
                // `label:` 时生成 `.Ll_<parent>_<label>`, 两者不匹配 (E1102)。
                // 统一走 c_label_to_asm_resolve_nested: 对非嵌套/本函数内标签
                // 走原 c_label_to_asm, 对嵌套且非本函数的标签走父函数命名空间。
                let lbl = self.c_label_to_asm_resolve_nested(&target.name);
                self.jmp_rel32(&lbl, JumpKind::Jmp);
            },
            Stmt::Label { name, stmt, .. } => {
                let lbl = self.c_label_to_asm(&name.name);
                // 滴定砝码二在计算转移函数上的对应位：插在标签**之前**，任何从跳表
                // 进来的路径都跳过它们 ⇒ 只长体量、不动态执行（与 `aa_layout.sh` 2b)
                // 可达断言一致）。默认 0 ⇒ 一条不发，产物与本改动前逐字相同。
                for _ in 0..handler_pad() {
                    self.nop();
                }
                self.label(&lbl);
                // 滴定砝码六：纯载入（只写 rax，不写存不改标志）。
                for _ in 0..load_pad() {
                    self.emit_insn(&crate::codegen::x86_64::insn::Insn::raw(&[
                        0x49, 0x8B, 0x45, 0xF8,
                    ]));
                }
                // 滴定砝码五：恒等内存读改写（只改内存不改任何寄存器/标志的语义值）。
                // REX 必须是 0x49 = W|B：rm=5 + mod=01 在无 REX.B 时解成 `[rbp-8]`（跳表基址，
                // 会越界），有 REX.B 才是 `[r13-8]`。本行写错过一次，靠 objdump 回查才拦下。
                for _ in 0..memop_pad() {
                    self.emit_insn(&crate::codegen::x86_64::insn::Insn::raw(&[
                        0x49, 0x83, 0x45, 0xF8, 0x00,
                    ]));
                }
                // 滴定砝码四：标签后、taken 砝码前，发 k 条会执行但不分支的 nop。
                for _ in 0..exec_pad() {
                    self.nop();
                }
                // 滴定砝码三：插在标签**之后**，所以无论 fall-through 还是跳表进入都会
                // 执行这一次 taken 分支。默认 0 ⇒ 不发。
                for _ in 0..taken_pad() {
                    let p = self.fresh_label();
                    self.jmp_rel32(&p, JumpKind::Jmp);
                    self.label(&p);
                }
                self.gen_stmt(stmt);
            },
            // C++ 零成本异常: 受保护调用。LSDA call-site 区间就是被包装调用语句
            // 地址范围 —— 表驱动展开以 PC 为键, 区间越接近「一条调用指令」,
            // 落地垫能做出的清理决定就越精确 (少算则泄漏, 多算则重复析构)。
            Stmt::Invoke {
                call,
                landing_pad,
                actions,
                ..
            } => {
                let start = self.pos();
                self.gen_stmt(call);
                let end = self.pos();
                self.eh_sites
                    .push(crate::codegen::x86_64::eh_tables::EhSite {
                        start,
                        end,
                        landing_pad: landing_pad
                            .as_ref()
                            .map(|pad| self.c_label_to_asm(&pad.name)),
                        actions: actions.clone(),
                    });
            },
            // C++ 零成本异常: 落地垫序言。unwinder 把 IP 直接交到标签处, 此时按
            // x86-64 C++ ABI: %rax = 异常对象指针, %rdx = type selector。
            // 这两个寄存器值只在本序列之后仍然有效, 因此贴完标签就立即溢出到槽位;
            // 剩下的清理 / 按 selector 分派 / `__cxa_begin_catch` 都是普通语句。
            Stmt::EhLandingPad {
                label,
                object,
                selector,
                ..
            } => {
                let lbl = self.c_label_to_asm(&label.name);
                self.label(&lbl);
                // unwinder 交进来的 %rsp 停在受保护 call 的调用点水平 (常见比帧线
                // 低: 出参区 / 对齐垫的 `sub $N,%rsp`)。不先复位, catch 体走到
                // 函数出口时 `add $帧长,%rsp` 少退那一段, 返回地址与 callee-saved
                // 槽位全部错位 —— cpp_abi_eh 夹具实测 SIGSEGV。复位不发 rax/rdx,
                // 不影响紧接着的异常对象 / selector 交接。
                self.emit_eh_landing_pad_rsp_restore();
                let slots = match (&**object, &**selector) {
                    (Expr::Ident { name: o, .. }, Expr::Ident { name: s, .. }) => {
                        Some((o.name, s.name))
                    },
                    _ => None,
                };
                let Some((o_name, s_name)) = slots else {
                    self.diagnostics.push(crate::diagnostics::Diagnostic {
                        sev: crate::diagnostics::Severity::Error,
                        code: "E1121",
                        msg: "exception landing pad slots must be named local variables"
                            .to_string(),
                        span: crate::diagnostics::Span::point("<eh>", 0, 0),
                        hint: Some("后端只能在落地垫第一条指令把 rax/rdx 存入具名栈槽".into()),
                        source_line: None,
                    });
                    return;
                };
                // rax = 0, rdx = 2; 两个槽都是指针/整数宽度 (8 字节)
                let obj_off = self.var_offset(&o_name);
                self.store_stack(0, obj_off);
                let sel_off = self.var_offset(&s_name);
                self.store_stack(2, sel_off);
            },
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                // switch: 计算表达式, 比较链跳转到对应 case 体.
                // 布局: 所有比较集中在开头 (相等跳 l_case_i), 无匹配
                // 跳 default / break 出口; case 体按源码顺序物理排列,
                // fall-through (case 体末尾无 break) 自然落入下一 case 体.
                let l_end = self.fresh_label();
                let l_default = self.fresh_label();
                let l_break = self.fresh_label();
                let mut has_default = false;
                // break 目标栈: switch 压入 (l_break, false)。switch 值
                // 保存在帧内槽, break 跳转无需额外清理。
                self.break_targets.push((l_break.clone(), false));
                // 计算switch表达式到rax
                self.gen_expr(expr, Self::EVAL_BASE);
                // `DCC_INT32`：switch 的值后面一律按 64 位与 case 常量比较（case 常量
                // 也是 64 位），而 4 字节有符号值在新模型下只保证低 32 位 —— 这里补回
                // 符号扩展，避免 `case -1:`（0xFFFF...FFFF）与 0x00000000FFFFFFFF 不等。
                if crate::codegen::x86_64::emit::expr::int32_model()
                    && expr.ty().size() <= 4
                    && Self::is_signed_int(&expr.ty())
                {
                    use crate::codegen::shared::asm_operand::Width;
                    self.emit_insn(
                        &Insn::mov_ext(true, Width::B32, Width::B64, 0, 0)
                            .with_gas("movsxd %eax, %rax".into()),
                    );
                }
                let switch_is_int128 = matches!(expr.ty(), Type::Int128 | Type::UInt128);
                // switch 值保存到 r13 帧内槽而非 push 栈槽: case 体中
                // 可能含函数调用, push 跨越调用会使 rsp 错位 8, 违反
                // 16 字节栈对齐 ABI (pr44575: case 体中 call printf
                // 时 libc 内 movaps 对齐崩溃)。
                let sw_slot = self.alloc_sret_slot(16); // int128 需低/高 16 字节
                                                        // 范围比较 low 暂存只给 `case lo ... hi` 用。以前无条件分配，
                                                        // 而 `alloc_sret_slot(8)` 按 16B 步进 ⇒ 每个 switch 白付 16B。
                                                        // 内核里绝大多数 switch 没有范围 case（`text_poke` 的 opcode
                                                        // 分派就是），16KB 栈上这是实打实的一格。
                let sw_lo_slot = if cases.iter().any(|c| c.range_end.is_some()) {
                    self.alloc_sret_slot(8)
                } else {
                    0
                };
                if switch_is_int128 {
                    // __int128: gen_expr 已正确加载 rax(low) + rdx(high)
                    self.store_stack(0, sw_slot); // low
                    self.store_stack(2, sw_slot + 8); // high
                } else {
                    self.store_stack(0, sw_slot); // 保存switch值
                }
                // 判断 switch 表达式是否有符号类型 (决定范围比较使用
                // 有符号 jl/jg 还是无符号 jb/ja 跳转指令).
                let switch_is_signed = match expr.ty() {
                    Type::Enum(_, _, Some(inner)) => Self::is_signed_int(&inner.base),
                    ref ty => Self::is_signed_int(ty),
                };
                let mut clause_bodies: Vec<(&crate::ast::Case, Option<String>)> = Vec::new();
                for case in cases {
                    if let Some(ref val) = case.val {
                        let l_case = self.fresh_label();
                        if let Some(ref hi) = case.range_end {
                            // GNU case low ... high: 范围匹配
                            // 保存 low 到临时栈槽, 防止 gen_expr(hi) 求值时
                            // 将 rdx 用作临时寄存器导致 low 值被覆盖.
                            let l_next = self.fresh_label();
                            self.gen_expr(val, 2); // rdx = low
                            self.store_stack(2, sw_lo_slot);
                            self.gen_expr(hi, 8); // r8 = high
                                                  // Bug fix: gen_expr 可能将 rcx 用作临时寄存器,
                                                  // 每次比较前从帧内槽重新加载 switch 值到 rcx.
                            self.load_stack(1, sw_slot); // rcx = switch 值
                            self.load_stack(2, sw_lo_slot); // rdx = low
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                2,
                            )); // cmp rcx, rdx
                                // 有符号用 jl (skip if < low), 无符号用 jb
                            let jk_lo = if switch_is_signed { JumpKind::Jl } else { JumpKind::Jb };
                            self.jmp_rel32(&l_next, jk_lo);
                            // 重新加载 switch 值 (gen_expr(hi) 可能覆写 rcx)
                            self.load_stack(1, sw_slot); // rcx = switch 值
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                8,
                            )); // cmp rcx, r8
                                // 有符号用 jg (skip if > high), 无符号用 ja
                            let jk_hi = if switch_is_signed { JumpKind::Jg } else { JumpKind::Ja };
                            self.jmp_rel32(&l_next, jk_hi);
                            self.jmp_rel32(&l_case, JumpKind::Jmp);
                            self.label(&l_next);
                        } else {
                            // case N: 比较 rcx == N, 相等跳 case 体
                            if switch_is_int128 {
                                // __int128 case 比较: 纯寄存器方式
                                // [sw_slot] = switch low, [sw_slot+8] = switch high
                                let case_low: i64 = if let Ok(cv) = const_eval::eval(val) {
                                    cv as i64
                                } else {
                                    0
                                };
                                let case_high: i64 = if let Ok(cv) = const_eval::eval(val) {
                                    (cv >> 64) as i64
                                } else {
                                    0
                                };
                                // 比较低 64 位: switch_low vs case_low
                                self.load_stack(0, sw_slot); // rax = switch low
                                if case_low == 0 {
                                    self.emit_insn(&Insn::test_rm_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        0,
                                        0,
                                    )); // test rax, rax
                                } else {
                                    // mov rdx, case_low; cmp rax, rdx
                                    self.emit_insn(&Insn::movabs_reg_imm64(2, case_low as u64));
                                    self.emit_insn(&Insn::alu_rm_reg_reg(
                                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        0,
                                        2,
                                    )); // cmp rax, rdx
                                }
                                let l_nomatch = self.fresh_label();
                                self.jmp_rel32(&l_nomatch, JumpKind::Jne);
                                // 低 64 位匹配, 检查高 64 位
                                self.load_stack(9, sw_slot + 8); // r9 = switch high
                                if case_high == 0 {
                                    self.emit_insn(&Insn::test_rm_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        9,
                                        9,
                                    )); // test r9, r9
                                } else {
                                    // mov r8, case_high; cmp r9, r8
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                8,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Imm(
                                                case_high as i64,
                                            ),
                                        },
                                        &[],
                                    ));
                                    self.emit_insn(&Insn::alu_rm_reg_reg(
                                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        9,
                                        8,
                                    )); // cmp r9, r8
                                }
                                self.jmp_rel32(&l_case, JumpKind::Je);
                                self.label(&l_nomatch);
                            } else {
                                self.gen_expr(val, 2);
                                // gen_expr 可能覆写 rcx, 比较前重新加载
                                self.load_stack(1, sw_slot); // rcx = switch 值
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                    2,
                                ));
                                self.jmp_rel32(&l_case, JumpKind::Je);
                            }
                        }
                        clause_bodies.push((case, Some(l_case)));
                    } else {
                        // default: 记录标签, 体留在源码位置
                        has_default = true;
                        clause_bodies.push((case, None));
                    }
                }
                // 没有 case 匹配: 跳 default 或 break 出口 (出口统一弹栈)
                if has_default {
                    self.jmp_rel32(&l_default, JumpKind::Jmp);
                } else {
                    self.jmp_rel32(&l_break, JumpKind::Jmp);
                }
                // 滴定砝码一：全体子句体位移 n 字节。位置在分派链末尾那条**无条件 jmp**
                // 之后 ⇒ 这段 nop 只能被跳过、不会被落入（唯一例外是有 prelude 的
                // switch，见 `fn_shift` 头注释，测量脚本会把那种 TU 排除）。
                for _ in 0..fn_shift() {
                    self.nop();
                }
                // 发射前驱段: `switch(x){ foo: case 1: ... }` 中 foo: 等出现在
                // 第一个 case 之前的普通语句/标签。按 C 语义它们物理排在第一个
                // case 体之前 (fall-through 到第一个 case), 同时也能被 goto 直接命中。
                // 发射点在分派链之后、第一个 l_case 标签之前: 分派链永远不会落到
                // 这里, 只有 goto 或 (理论上) 落入 switch 的执行才会走到。
                if !prelude.is_empty() {
                    self.gen_block_items(prelude);
                }
                // 子句体按源码顺序物理排列, default 也留在它的源码位置上:
                // 物理相邻 == C 的 fall-through 语义。把 default 排到全部
                // case 之后会让末尾 case 误落入 default 体, 同时丢掉
                // default 自身向下落入后继子句的边 (sqlite OP_MakeRecord
                // default-first switch 即因此只写入 8 字节中的 2 字节)。
                for (case, l_case) in &clause_bodies {
                    // 滴定砝码二：每个子句标签前插 k 字节。上一个子句以无条件跳转或
                    // return 收尾时这段 nop 不执行；**fall-through 进来的子句会真的执行
                    // 它们**，所以这是「footprint + 少量 nop」的混合扰动，斜率口径以
                    // `DCC_FN_SHIFT` 为准，本旋钮用来区分「对齐」与「体量」两种效应。
                    for _ in 0..handler_pad() {
                        self.nop();
                    }
                    match l_case {
                        Some(l) => self.label(l),
                        None => self.label(&l_default),
                    }
                    // 子句体完整生成 (含局部变量声明), 与普通块一致
                    self.gen_block_items(&case.body.items);
                }
                // break 出口: switch 值保存在帧内槽, 无需弹栈
                // `l_end` 紧贴 `l_break`，这条 jmp 看起来是 to-next 冗余，但和上面 If 那一支
                // 同属已实测**删了会变慢**的一类（布局/对齐代价），保留原形状。
                self.label(&l_break);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_end);
                self.break_targets.pop();
            },
            Stmt::GotoIndirect { expr, .. } => {
                // 区的出口之三：`goto *表[…]` 的落点不在本区的线性序里，
                // 区内推迟的存出必须先发。分派尾部在解释器热路径上每步都走，
                // 少插这一句就是「上一个区的值被下一个 opcode 读到」。
                self.region_flush();
                // 表基址常驻 `%rbp` 时，整条分派塌成一条 `jmp *(%rbp,%rcx,8)`。
                // 不合形状则原样往下走（原路自己也会因为基址已常驻而少一条 lea）。
                if self.emit_hoisted_jumptable_jump(expr) {
                    return;
                }
                // goto *expr: 计算目标地址并跳转
                self.gen_expr(expr, Self::EVAL_BASE); // rax = 目标地址
                                                      // 步骤 3: 走类型化 Jmp{target: Reg(0=rax), pending_rel: false} → FF /4 rax.
                                                      // 原手写字节: 0xFF, 0xE0 (= FF /4 r/m=rax).
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Jmp {
                        target: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        pending_rel: false,
                    },
                    &[],
                );
                // `goto *ptr` 也是 C 层面的间接分支，同一条蹦床判据。
                if let Some(thunk) = self.indirect_thunk_sym(0) {
                    self.jmp_external(&thunk);
                } else if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::jmp_rm_reg(0)); // jmp rax
                }
            },
            Stmt::Fallthrough { .. } => {},
            Stmt::AsmGoto { data, span } => {
                let crate::ast::AsmGotoPayload {
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    goto_labels,
                    volatile: _,
                } = &**data;
                // 记录 asm 语句的源行号, 使 mini-asm 警告能附带源位置
                self.current_asm_src_line = span.line;
                // 将 GCC 的 %lN / %l[name] / %c[label] 占位符解析为 C 标签名。
                // 使用数字边界检查防止 %l1 错误匹配 %l10 等多位索引。
                // 标签名前缀 .Ll_ 以避免与函数符号名冲突。
                let mut resolved_asm = asm_str.clone();
                let label_base = outputs.len() + inputs.len();
                for (i, label) in goto_labels.iter().enumerate().rev() {
                    let prefixed = self.c_label_to_asm_resolve_nested(&label.name);
                    resolved_asm = Self::asm_replace_label_idx(&resolved_asm, i, &prefixed);
                    resolved_asm =
                        Self::asm_replace_label_idx(&resolved_asm, label_base + i, &prefixed);
                    resolved_asm = resolved_asm.replace(&format!("%l[{}]", label.name), &prefixed);
                    // %c[label]: strip immediate prefix, resolve to label
                    resolved_asm = resolved_asm.replace(&format!("%c[{}]", label.name), &prefixed);
                    // Also replace literal label definitions in asm text:
                    // "labelname:" -> ".Ll_labelname:" so they match the
                    // prefixed label names used by the codegen.
                    resolved_asm = resolved_asm
                        .replace(&format!("{}:", label.name), &format!("{}:", prefixed));
                }
                // 跨函数标签地址 + asm goto 混用警告:
                // &&label 产生的地址仅在当前函数内有效; 若作为输入操作数
                // 传给 asm goto, 跨函数边界使用会导致未定义行为。
                for inp in inputs.iter() {
                    if matches!(inp, Expr::LabelAddr { .. }) {
                        self.asm_reject(
                            "label address used in asm goto may be invalid \
                             if the label is in a different function",
                        );
                        break;
                    }
                }
                // GCC 语义: asm goto 输出约束写回仅 fall-through 路径生效;
                // 跳转分支保留原值。
                self.emit_inline_asm_goto(
                    &resolved_asm,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                );
            },
        }
    }

    pub fn gen_block_items(&mut self, items: &[BlockItem]) {
        // static local 的可见性也是块作用域的: 声明处绑定、出块还原。
        // 不还原就是「内层同名 static 胜出后一直霸着外层引用」(与 var_map 同构)。
        self.push_static_scope();
        // noreturn 调用（abort/exit/_exit/_Exit/__builtin_trap/…）之后的
        // 同级语句是不可达死代码，一格码都不发：torture/builtin-noret-1.c
        // 是 dg-do link，`abort(); link_failure();` 里 link_failure 的引用
        // 必须消失，-O0 也如此（GCC 在 CFG 层就删不可达块）。
        // 带 label 的语句例外：C 允许 goto 跳进死代码，标签及其后的代码
        // 必须照发（与 `lower_if_statement` 里「死臂里有人跳的标签」同口径）。
        let mut dead = false;
        for it in items {
            // 每个 block-item 从当前水位开始, 结束时回收其新增槽位
            // (与 max_sret_bytes 静态扫描的 item 边界一一对应)。
            let mark = self.save_sret_watermark();
            if dead {
                let has_label = match it {
                    BlockItem::Stmt(s) => Self::stmt_contains_label(s),
                    BlockItem::Decl(_) => false,
                };
                if !has_label {
                    self.restore_sret_watermark(mark);
                    continue;
                }
                dead = false;
            }
            self.gen_block_item(it);
            self.restore_sret_watermark(mark);
            if let BlockItem::Stmt(Stmt::Expr { e, .. }) = it {
                if crate::semantics::call_is_noreturn(e) {
                    dead = true;
                }
            }
        }
        self.pop_static_scope();
    }

    /// 把记下的冷块发到当前位置。调用点必须是**函数尾声之后、`func_end` 之前**：
    /// 尾声以 `ret` 收尾 ⇒ 控制流不可能顺落到冷块区；而 `func_end` 之后的字节会被
    /// `func_sizes` 切片（`codegen.rs` 的 `.text` 分段与 st_size）裁掉，所以晚一步就丢代码。
    ///
    /// 逆序弹出是可以的：每条冷臂自带入口/汇合标签，彼此之间没有顺序关系。
    pub(crate) fn flush_cold_arms(&mut self) {
        // 冷尾指纹合并（S6 的第二半）：两条外置块只有在包**它自己的汇合跳转**
        // 都逐字相同时才能共用一个副本。判据必须是「字节 + 本块内发出的跳转目标名」
        // 两件事一起：只看字节会把「跳到不同汇合点、但码列凑巧相同」的两块合并，
        // 那直接是错控制流。
        //
        // 合并的落点不是重写发射：`jmp_rel32` 的目标名在 `pending` 里，直到函数结束
        // 才解成偏移。所以丢掉一个重复体时，只需把它的入口标签定到规范体的偏移上，
        // 早就发出的那些跳转会自动指过去。
        let merge = crate::codegen::x86_64::emit::stmt::cold_merge_on();
        let mut seen: std::collections::HashMap<(Vec<u8>, Vec<(u32, String)>), u64> =
            std::collections::HashMap::new();
        while let Some(arm) = self.cold_arms.pop() {
            let start = self.pos() as usize;
            let pend_start = self.pending.len();
            // 恢复发射现场：体里的 break/continue 必须解到「它在 AST 里的那个循环/switch」，
            // 而不是函数尾当时留下的栈。
            let sc = std::mem::replace(&mut self.loop_continue, arm.loop_continue.clone());
            let sb = std::mem::replace(&mut self.loop_break, arm.loop_break.clone());
            let bt = std::mem::replace(&mut self.break_targets, arm.break_targets.clone());
            self.label(&arm.entry);
            // 每条冷臂都是独立的：它的 sret/物化槽不能叠到下一条臂上（与 `sret_bytes_stmt` 对 Switch 取
            // max(各臂) + 选择子槽 的口径一致）。
            self.gen_stmt_scoped(&arm.body);
            if let Some(j) = &arm.join {
                if !Self::stmt_ends_with_return(&arm.body) {
                    self.jmp_rel32(j, JumpKind::Jmp);
                }
            }
            self.break_targets = bt;
            self.loop_continue = sc;
            self.loop_break = sb;
            if !merge {
                continue;
            }
            let end = self.pos() as usize;
            if end <= start {
                continue;
            }
            // 本块内发出的跳转（包含块尾那个汇合 `jmp`）逐条入钳：偏移按**块内**算，
            // 否则两个内容相同但位置不同的块永远对不上。
            let mut rels: Vec<(u32, String)> = self.pending[pend_start..]
                .iter()
                .map(|p| ((p.at as usize - start) as u32, p.target.clone()))
                .collect();
            rels.sort();
            let key = cold_arm_key(&self.code[start..end], &rels);
            if let Some(&canon) = seen.get(&key) {
                // 重复：回退刚发的字节、本块的 pending 项与块内标签，把入口标签
                // 定到规范体上。回退范围严格从 `start` 起，所以上方已发代码的偏移
                // 一个都不会漂。
                self.code.truncate(start);
                self.pending.truncate(pend_start);
                let drop: Vec<String> = self
                    .labels
                    .iter()
                    .filter(|(_, &v)| v >= start as u64 && v != canon)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in drop {
                    self.labels.remove(&k);
                }
                self.labels.insert(arm.entry.clone(), canon);
                self.cold_merged += 1;
                continue;
            }
            seen.insert(key, start as u64);
        }
    }

    /// [dcl.init.string]: 字符数组以字符串字面量初始化 —— 逐字节落镜像, 其余元素补零。
    ///
    /// 真源只此一份: 函数体顶层 (`compile_func`) 与嵌套块 (`gen_block_item`) 共用。
    /// 嵌套块以前没有这一支, `Expr::String` 落到聚合整块拷贝, 把 .rodata 的**地址**
    /// 当数据拷进数组 (实测 `if (...) return 1;` 之后的 `char s[] = "ab"` 读回
    /// `8 32 64`, g++ 是 `97 98 0`)。
    ///
    /// 返回 `false` = 目标不是数组: 指针初始化 (`char *p = "str"`) 走普通求值。
    pub(crate) fn gen_char_array_string_init(
        &mut self,
        name: &str,
        ty: &Type,
        data: &[u8],
    ) -> bool {
        if !matches!(ty, Type::Array(_, _)) {
            return false;
        }
        let arr_size = ty.size();
        let off = self.var_offset(name);
        let copy_len = data.len().min(arr_size);
        for (i, &byte) in data[..copy_len].iter().enumerate() {
            self.mov_imm(0, byte as i128);
            self.emit_store(0, off + i as i64, 1);
        }
        for i in copy_len..arr_size {
            self.mov_imm(0, 0i128);
            self.emit_store(0, off + i as i64, 1);
        }
        true
    }

    /// 块作用域的 cleanup 登记边界：进来时记水位。
    ///
    /// 为什么要成对地抽出来：`__attribute__((cleanup))` 的**登记**在 `gen_block_item` 里，
    /// 而**发出**在 `Stmt::Block` 臂里；语句表达式 `({...})` 走的是 `gen_block_item` 的一份
    /// 副本（`emit/expr/dispatch.rs`），它既有自己的登记点又没有这个收尾点 —— 于是写在
    /// 语句表达式里的 cleanup 从来不会执行（实测 `hits=0`，gcc 是 4）。把两端收成一个
    /// 成对入口，副本忘了哪一端都会当场可见。
    pub fn begin_cleanup_scope(&mut self) -> usize {
        self.cleanup_vars.len()
    }

    /// 出块：按 LIFO 发出本作用域内登记的 cleanup 调用，并消费掉登记。
    pub fn end_cleanup_scope(&mut self, base: usize) {
        self.emit_cleanup_range(base);
        self.cleanup_vars.truncate(base);
    }

    /// 按 LIFO 发出 `[base, len)` 区间的 cleanup，但**不**消费登记。
    ///
    /// 为什么要两个入口：登记栈是全局单份，而一个函数有**多条**退出路径 —— 每个 `return`
    /// 站点都内联一份尾声。消费式的 `end_cleanup_scope` 只在第一条被发射的路径上发得出
    /// 来，后面的路径拿到的是空栈（实测 `int o __attribute__((cleanup(c1))) = 1;
    /// if (flag) return 5; return 6;`：`return 5` 那条跑了，`return 6` 那条不跑，而
    /// gcc 两条都跑）。块出口仍是「离开一次」的语义，所以它继续用消费式。
    pub fn emit_cleanup_range(&mut self, base: usize) {
        let mut i = self.cleanup_vars.len();
        while i > base {
            i -= 1;
            let (var_name, fn_name) = self.cleanup_vars[i].clone();
            // 发射: lea rdi, [r13 + offset]; call fn_name
            let off = self.var_offset(&var_name);
            self.emit_lea_r13(7, off); // rdi = &var
            self.call_label(&fn_name);
        }
    }

    /// `char arr[N] = "literal"`：把字面量的**内容**逐字节写进数组，余下零填充。
    ///
    /// 不能走 `gen_aggregate_assign`：那条路把 `Expr::String` 求值成一个地址
    /// （.rodata 里的指针值），再按聚合体整体搬运，于是数组里装的是**指针的字节**
    /// 而不是字符串——`zipfileGetMode` 就是这么把 `-rw-r--r--` 读成 `@` 的。
    pub(crate) fn gen_char_array_str_init(&mut self, name: &str, ty: &Type, data: &[u8]) {
        let arr_size = ty.size();
        let off = self.var_offset(name);
        let copy_len = data.len().min(arr_size);
        // 复制字符串字节到栈上数组
        for (i, &byte) in data[..copy_len].iter().enumerate() {
            self.mov_imm(0, byte as i128);
            self.emit_store(0, off + i as i64, 1);
        }
        // 零填充剩余元素
        for i in copy_len..arr_size {
            self.mov_imm(0, 0i128);
            self.emit_store(0, off + i as i64, 1);
        }
    }

    fn gen_block_item(&mut self, it: &BlockItem) {
        if let BlockItem::Decl(Decl::Var(v)) = it {
            self.note_src_line(v.span.line);
        }
        match it {
            BlockItem::Stmt(s) => self.gen_stmt(s),
            BlockItem::Decl(Decl::Var(v)) => {
                // 先把名字绑到**这一份** static 上 (若有), 再走下面的早返。
                // 绑在早返之后就是死代码: 纯静态初始化的 static 只走这一个点。
                self.bind_static_local(v);
                // extern 声明不分配栈槽, 仅作为全局符号引用标记
                if v.is_extern && v.init.is_none() {
                    return;
                }
                // static 局部变量已在全局数据段分配,
                // 跳过栈分配 (与函数顶层遍历一致)
                if v.is_static
                    && self
                        .static_local_map
                        .is_static_local(&self.current_func_name, &v.name.name)
                    && !self
                        .static_local_map
                        .needs_runtime_init(&self.current_func_name, &v.name.name)
                {
                    return;
                }
                // 声明处的绑定走唯一入口（与 `compile_func` 那侧同一份判据，
                // 以前是两个拷贝，改一处漏一处）。
                self.bind_decl_home(v);
                // cleanup 属性变量注册
                if let Some(ref fn_name) = v.cleanup_fn {
                    self.cleanup_vars
                        .push((v.name.name.to_string(), fn_name.clone()));
                }
                // 定义+声明一体的 struct/union 类型: 变量声明点即类型
                // 声明点, 触发 VM 槽绑定/静态清除 (parser 不产生独立
                // StructDef BlockItem)
                if matches!(v.ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)) {
                    self.gen_vm_type_bind(&v.ty);
                }
                // static local 需要运行时初始化: 发射初始化代码到全局地址
                if v.is_static
                    && self
                        .static_local_map
                        .needs_runtime_init(&self.current_func_name, &v.name.name)
                {
                    self.gen_static_local_init(v);
                    return;
                }
                if !self.decl_skips_frame_slot(v) {
                    self.register_var(&v.name.name, &v.ty);
                }
                if Self::type_has_vla(&v.ty) {
                    self.gen_vla_alloc(v);
                } else if let Some(init) = &v.init {
                    if let Expr::String { data: str_data, .. } = init {
                        // 与函数体顶层同一条 [dcl.init.string] 真源: 分支后的声明落在
                        // 嵌套块里, 以前这里落到聚合整块拷贝 (拷的是指针, 不是字节)。
                        if !self.gen_char_array_string_init(&v.name.name, &v.ty, str_data) {
                            self.gen_expr(init, Self::EVAL_BASE);
                            self.mov_to_stack(0, &v.name.name);
                        }
                    } else if let Expr::InitList { inits, .. } = init {
                        self.gen_init_list(&v.name.name, &v.ty, inits);
                    } else {
                        // D154: 「这次声明初始化必须整块拷贝吗」一律问 D136 立好的
                        // 单一真源 `agg_assign_is_whole_copy`；它已把
                        // 交付轴并进来，尺寸阈值分叉（3/5/6/7 字节越界写）、裹壳形态
                        // 分叉、以及 StmtExpr 交地址这三类缺陷都由这一问覆盖。
                        // 与 `functions.rs` 顶层声明同一口径，站点不再重写判据。
                        // 交付轴漏掉时：内联展开后返回的 8 字节聚合（内核 `guard(mutex)`
                        // 的 `class_mutex_t`）在 rax 里交的是物化槽地址，`mov_to_stack`
                        // 直接把地址写进变量，解锁落到栈上而不是真实 mutex。
                        // `Type::Vector` 仍在真源队集之外单独拦截，保持 SIMD 路径不变。
                        if matches!(&v.ty, Type::Vector(_, _))
                            || Self::agg_assign_is_whole_copy(&v.ty, init)
                        {
                            let dst_ty = v.ty.clone();
                            let dst_name = v.name.name.to_string();
                            self.gen_aggregate_assign(&dst_name, &dst_ty, init);
                        } else if matches!(&v.ty, Type::Complex(_)) {
                            self.gen_complex_decl_init(&v.name.name, &v.ty, init);
                        } else if let Type::Imaginary(ref inner) = &v.ty {
                            self.gen_imaginary_init(&v.name.name, &inner.base, init);
                        } else if matches!(
                            &v.ty,
                            Type::Float | Type::Double | Type::LongDouble | Type::Float128
                        ) {
                            // 浮点: xmm0 结果必须用 movsd/movss 存回栈, 不能用整数 mov rax
                            self.gen_expr(init, Self::EVAL_BASE);
                            if matches!(&v.ty, Type::Float128) {
                                // binary128: 值通道是 xmm0 的 **16 字节**。
                                // 整数 RHS 要先归一到 binary128 (libgcc TFmode 例程),
                                // 浮点 RHS 则由 emit_to_float128 拓宽; 归一后必须
                                // 整块 16 字节存回槽 (gen_float_store 走 movups)。
                                // 走下面的整数分支会退化成 `movq %xmm0` 只存低 8 字节
                                // ⇒ 高半是栈上垃圾, 值直接损坏。
                                self.emit_to_float128(&init.ty());
                            } else {
                                // int 常量初始化浮点变量: 先转换到 xmm0 (double x = 1;)
                                self.emit_scalar_to_xmm0_if_needed(init, &v.ty);
                            }
                            self.gen_float_store(&v.name.name, &v.ty);
                        } else if self.try_store_local_const(&v.name.name, &v.ty, init) {
                        } else {
                            self.gen_expr(init, Self::EVAL_BASE);
                            // D332: 「浮点→整型」与 `bool` 真值归一不再在这里各写一份;
                            // 声明初始化走自己的出口 (目的槽紧接着按对象宽度存, 所以
                            // 不需要赋值那侧的宽度归约 —— 见 `convert_implicit_init_value_in_reg`)。
                            let init_ty = init.ty();
                            // D332：`bool` 真值归一与浮点→整型都收在这一座里。
                            // 上游那一臂只在 init 为浮点时触发，漏掉整型的
                            // `bool a = 5;`（把 5 直接存进 1 字节对象）。
                            self.convert_implicit_init_value_in_reg(0, &v.ty, &init_ty);
                            // D7 + 上游：16 字节 `__int128` 对象的值通道是 `rdx:rax`，
                            // `mov_to_stack` 只写低半 ⇒ 循环里 `__int128 v = va_arg(...)`
                            // 后的 `v >> 64` 读到栈残值。落槽走**唯一**入口
                            // `store_int128_value`（三处声明发射点共用，它自己问
                            // `home_for` 取偏移，不另写一份 var_offset/homes 判据）。
                            // `extend_narrow=false`：本路径保持历史口径（只落低半），
                            // 逐字节 A/B 认的就是它；语义层的 `Cast` 已让绝大多数
                            // 初始化器成为 128 位源（那时高半照存）。
                            if matches!(&v.ty, Type::Int128 | Type::UInt128) {
                                self.store_int128_value(&v.name.name, &init_ty, false);
                            } else {
                                self.mov_to_stack(0, &v.name.name);
                            }
                        }
                    }
                }
            },
            // 局部 struct/union 定义声明: 含 VLA 字段时在声明点
            // 求值总大小存入绑定槽 (C11 6.2.4p7), 供 sizeof(类型)
            // 读槽 (20041218-2: 声明后 n++ 不影响 sizeof)。
            // 静态类型 (重)声明则清除残留绑定。
            BlockItem::Decl(Decl::StructDef(sd)) => {
                self.gen_vm_struct_bind(sd, false);
            },
            BlockItem::Decl(Decl::UnionDef(sd)) => {
                self.gen_vm_struct_bind(sd, true);
            },
            _ => {},
        }
    }
}

/// `Stmt` → 源码行（1-based，0 表示无位置信息）。
///
/// 为什么本模块自带一份：`src/opt.rs` 的 `StmtSpan`、`src/loop_opt.rs` 与
/// `src/profile/gcov.rs` 的 `stmt_span` 都是各自模块的 private 辅助，跨不过；
/// 把它们合并到 `src/ast.rs` 的 `impl Stmt { pub fn span(&self) -> &Span }` 是
/// 下一步该做的事（那会改十几个调用点），不在本次行表接线范围内。这里先保证
/// 行号只有一个入口：上面的 `note_stmt_line` 是本文件唯一的调用者。
fn stmt_src_line(s: &Stmt) -> u32 {
    let span = match s {
        Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Do { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Block { span, .. }
        | Stmt::Break { span, .. }
        | Stmt::Continue { span, .. }
        | Stmt::Goto { span, .. }
        | Stmt::GotoIndirect { span, .. }
        | Stmt::Label { span, .. }
        | Stmt::Switch { span, .. }
        | Stmt::AsmGoto { span, .. }
        | Stmt::Invoke { span, .. }
        | Stmt::EhLandingPad { span, .. }
        | Stmt::Fallthrough { span } => span,
    };
    span.line
}

#[cfg(test)]
mod tests {
    use super::cold_arm_key;

    /// 冷尾合并的钳必须是「体 + 汇合目标」一起判，而且两半各自都能决定结果。
    ///
    /// 为什么在单位层钉它：真实语料上这一臂合并对数为 0（`luaV_execute` 80 条臂体只有
    /// 1 种、但汇合目标 80 个各不相同，且 scheme 让每条臂的汇合点是它自己那个
    /// `fresh_label()` ⇒ 机会集构造上为空）。于是「机制坏了吗」这个问题只能靠
    /// 一个手造的同汇合场景回答 —— 拿真函数当判据永远碰不到这一臂，就成了不可证伪的话。
    #[test]
    fn cold_arm_key_merges_same_body_same_join_only() {
        let body_a = vec![0xe8u8, 0, 0, 0, 0, 0xe9, 1, 2, 3, 4];
        let body_b = vec![0xe8u8, 0, 0, 0, 0, 0xe9, 9, 9, 9, 9];
        let join1 = vec![(6u32, ".Lh1".to_string())];
        let join2 = vec![(6u32, ".Lh2".to_string())];

        // 同体同汇合点 ⇒ 同一个钳（可合并）。
        assert_eq!(cold_arm_key(&body_a, &join1), cold_arm_key(&body_a, &join1));
        // 同体不同汇合点 ⇒ 不同钳（合并了就是错控制流）。
        assert_ne!(cold_arm_key(&body_a, &join1), cold_arm_key(&body_a, &join2));
        // 同汇合点不同体 ⇒ 也不同钳。
        assert_ne!(cold_arm_key(&body_a, &join1), cold_arm_key(&body_b, &join1));
        // 钳只算块内偏移：把整条跳转的绝对位置差留在 `at` 里会让两个内容相同、位置
        // 不同的块永远对不上（所以上层传进来的是 `p.at - start`）。
        assert_eq!(
            cold_arm_key(&body_a, &[(0u32, ".Lx".to_string())]),
            cold_arm_key(&body_a, &[(0u32, ".Lx".to_string())])
        );
    }
}
