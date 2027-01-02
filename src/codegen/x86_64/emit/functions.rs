// src/codegen/x86_64/emit/functions.rs
// Function-level driver: walks the program's function definitions and
// delegates each one to compile_func. Manually migrated from the
// pre-refactor monolithic x86_64.rs (commit 2ff718b) during solution v2
// phase 0.

use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::x86_64::abi::layout::LayoutMap;
use crate::codegen::x86_64::emit::func_setup::{slot_trace_on, SpillDepth};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AbiClass, Codegen};
use std::collections::HashMap;

/// 当前线程可见的模块事实集（`compile_func` 逐函数读取）。
///
/// `DCC_FACTS_OFF=1` 一律 `None`（即使外层恰好装着事实集也退回旧路径）。
fn emit_facts() -> Option<std::sync::Arc<crate::facts::ModuleFacts>> {
    if crate::facts::facts_off() {
        return None;
    }
    crate::facts::current()
}

/// 进入发射前把模块事实算一次，装到线程局部。
///
/// `DCC_FACTS_OFF=1` 返回 `None`：`compile_func` 逐函数回到旧的现场计算路径。
/// 并行 worker 是不带这个线程局部的（各自 `compile_func` 走旧路径），
/// 产物与串行路径逐字节一致。
fn install_emit_facts(prog: &Program) -> Option<crate::facts::FactsScope> {
    if crate::facts::facts_off() {
        return None;
    }
    let facts = crate::facts::ModuleFacts::build_materialized(prog);
    Some(crate::facts::install(std::sync::Arc::new(facts)))
}

/// 回退开关（`DCC_FRAME_TEMP_ZERO=0`）：`SpillDepth::NoSite` 仍保留 1 个 temp 槽。
///
/// 默认（未设置）= 按需：没有溅出站点的函数一个 temp 槽也不留。置 `0` 是同一编译器上的
/// A/B 对照臂，回到「至少 1 槽」的旧地板。
fn temp_zero_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_FRAME_TEMP_ZERO")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

impl Codegen {
    pub fn emit_functions(&mut self, prog: &Program) {
        // MIR TU-wide facts are computed once before serial/parallel dispatch.
        crate::codegen::x86_64::mir::prepare_tu(self, prog);
        // Compute the TU-wide address-escape and asm-operand scans once on the
        // main instance so parallel workers can inherit them instead of
        // rescanning the whole Program for every function.
        self.collect_addr_escaped(prog);
        self.collect_asm_operand_names(prog);
        // 本模块事实集只算一次，逐函数消费者从它取 guard / escaped / jump_edges。
        let _facts_scope = install_emit_facts(prog);
        // Collect names of __attribute__((copy(fn))) functions: they must
        // not emit code because their namesake symbol is replaced by an
        // alias.
        let copy_fn_names: std::collections::HashSet<String> = prog
            .decls
            .iter()
            .filter_map(|d| {
                if let Decl::Func(f) = d {
                    f.alias_name.as_ref().map(|_| f.name.name.to_string())
                } else {
                    None
                }
            })
            .collect();
        // GNU89 `extern __inline__` 副本：同一 TU 里若该名字还有**另一枚**声明
        // （典型：extern inline 原型在前、外部定义在后 —— torture `20000120-2`/
        // `20050215-*`/`20021120-2` 的形状），则 extern inline 那一枚只是内联
        // 材料，**不发射任何体**（gcc 实测 `nm`：外部定义那份是唯一符号；两枚都
        // 发会在并行发射合并时以同名 `.L` 标号撞车，E1101）。单枚出现（g1 形）
        // 时保住现有发射 —— -O0 不内联时它是唯一的可用体。
        // 判据按「同 TU 内该名字存在**非 inline** 的带体定义」走，不读 gnu89 档位
        // 旗：C99 的 `inline 定义 + extern 定义`（`20021120-2`）与 gnu89 的
        // `extern __inline__ 定义 + 外部定义`（`20000120-2`/`20050215-*`）是同一
        // 格 —— gcc 在两种档下都只发射**非 inline** 那一枚。同名全部是 inline
        // （无外部定义）时不跳过（`g1` 形，-O0 不内联时它是唯一的可用体）。
        let mut gnu89_extern_inline_shadowed: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        {
            let mut has_non_inline_body: std::collections::HashMap<&str, bool> =
                std::collections::HashMap::new();
            for d in &prog.decls {
                if let Decl::Func(f) = d {
                    if f.body.is_some() && !f.is_inline {
                        has_non_inline_body.insert(f.name.name.as_str(), true);
                    }
                }
            }
            for d in &prog.decls {
                if let Decl::Func(f) = d {
                    if f.body.is_some()
                        && f.is_inline
                        && !f.is_static
                        && has_non_inline_body.get(f.name.name.as_str()).copied() == Some(true)
                    {
                        gnu89_extern_inline_shadowed.insert(f.name.name.to_string());
                    }
                }
            }
        }
        let top_funcs: Vec<&FuncDecl> = prog
            .decls
            .iter()
            .filter_map(|d| {
                if let Decl::Func(f) = d {
                    // copy(fn) -> alias_name=Some(fn); do not emit a body.
                    if f.alias_name.is_some() {
                        return None;
                    }
                    // Same name as an earlier copy-attribute decl: treat
                    // this decl as an alias and skip its body.
                    if copy_fn_names.contains(f.name.name.as_str()) {
                        return None;
                    }
                    // GNU89 extern inline 副本被同 TU 的另一枚同名额（外部定义）
                    // 遮蔽 ⇒ 这一枚不发射。发射哪一枚的取舍：后写的（外部定义）
                    // 保留 —— 它是非 inline 定义，先写的 extern inline 跳过。
                    if gnu89_extern_inline_shadowed.contains(f.name.name.as_str())
                        && f.is_inline
                        && !f.is_static
                    {
                        return None;
                    }
                    // __attribute__((error("..."))): compile-time assertion
                    // only (e.g. kernel __compiletime_assert_*); never emit
                    // a body even if the parser attached one.
                    if f.error_msg.is_some() {
                        return None;
                    }
                    if std::env::var_os("DCC_SKIP_AI_BODY").is_some()
                        && f.is_always_inline
                        && f.is_static
                    {
                        return None;
                    }
                    if f.body.is_some() {
                        Some(&**f)
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect();
        // 排障用：`DCC_EMIT_TRACE=1` 打出本 TU 真正进入发射的函数名。判定
        // 「某个函数体/内联副本漏发射或误发射」时，这是唯一能分清
        // 「根本没发射」与「发射了但诊断把名字记成 callee」的观测点。
        if std::env::var_os("DCC_EMIT_TRACE").is_some() {
            for f in &top_funcs {
                eprintln!(
                    "EMIT| {} static={} always_inline={} body_items={}",
                    f.name.name,
                    f.is_static,
                    f.is_always_inline,
                    f.body.as_ref().map(|b| b.items.len()).unwrap_or(0)
                );
            }
        }
        // 临时探针（DCC_DUMP_LEFTOVER）：列出「内联之后仍被直接调用」的强制内联函数，
        // 用来定位“某个调用点没能内联、于是要发射一份带 asm goto 的外带副本”的现场。
        if std::env::var_os("DCC_DUMP_LEFTOVER").is_some() {
            let names: crate::common::fast_hash::FastStrSet =
                top_funcs.iter().map(|f| f.name.name.to_string()).collect();
            for f in &top_funcs {
                let (calls, _) = crate::ssa::passes::collect_func_refs(f, &names);
                let mut left: Vec<&String> = calls
                    .iter()
                    .filter(|c| {
                        top_funcs
                            .iter()
                            .any(|g| g.name.name == **c && g.is_always_inline)
                    })
                    .collect();
                left.sort();
                left.dedup();
                if !left.is_empty() {
                    eprintln!("LEFTOVER {} -> {:?}", f.name.name, left);
                }
            }
        }
        let auto_mir_parallel = self.opt_level >= 1
            && crate::codegen::x86_64::mir::is_enabled_at(self.opt_level)
            && self.relocatable
            && !self.emit_asm_text
            && std::env::var_os("DCC_NO_PARALLEL").is_none()
            && !matches!(
                std::env::var("DCC_PARALLEL").as_deref(),
                Ok("0") | Ok("false") | Ok("off") | Ok("no")
            );
        if (self.parallel_codegen || auto_mir_parallel)
            && self.relocatable
            && !self.emit_asm_text
            && top_funcs.len() >= 2
        {
            self.emit_functions_parallel(&top_funcs, prog);
            return;
        }
        // 诊断窗口（`DCC_FN_RSS=1`）：逐函数打印本进程 RSS 与耗时。
        // 为什么必须有：单 TU 的 RSS 会随函数数单调上涨（实测 `net/unix/af_unix.c`
        // 单跑爬到 6.7 GB 被 OOM 杀，而 `-fsyntax-only` 只有 247 MB、`-O0` 照涨），
        // 没有逐函数读数就分不清「某个函数一次爆」与「每个函数都留下一块不回收的
        // 内存」—— 两种根因的修法完全不同。只写 stderr，不进产物字节。
        let fn_rss = std::env::var_os("DCC_FN_RSS").is_some();
        for f in &top_funcs {
            let r0 = fn_rss.then(crate::opt::memdbg_rss_kb);
            let t0 = fn_rss.then(std::time::Instant::now);
            self.compile_func_l1(f, prog);
            if let (Some(r0), Some(t0)) = (r0, t0) {
                let now = crate::opt::memdbg_rss_kb();
                eprintln!(
                    "dcc: fn-rss {} rss={}kB (+{}kB) dt={}ms",
                    f.name.name,
                    now,
                    now.saturating_sub(r0),
                    t0.elapsed().as_millis()
                );
            }
        }
    }
    /// 汇总全程序里「地址被取走」的对象根名，一个 Codegen 实例只算一次。
    ///
    /// 为什么全局对象是程序级而不是当前函数级：file-scope 的 `register asm` 变量可以在
    /// **任何**一个函数里被取址，只看本函数体会漏。判据本身复用
    /// `ast_gvn::addr_escaped_names`，后端不再自己爬一遍 AST —— 两套逸出判据里弱的
    /// 那一套会决定产物正确性。
    ///
    /// **但局部对象必须按函数作用域判**（本函数改动）：集合按名字索引，若把局部
    /// 变量也并进程序级集合，则「别的函数里有个同名变量被取址」会连带取消本函数
    /// 同名局部（典型是 `p`/`i`/`j`/`flags`/`n` 这类短名）的寄存器家。实测
    /// SQLite `sqlite3.c -O2`：程序级并集让 `sqlite3SrcListDup` 的 `p`/`flags`
    /// 两个形参的 `Param::home`（`%r12`/`%r14`）在发射时被跳过、形参改落帧槽，
    /// 每次使用都从内存重载（`sqlite3.o` 上帧重载 42 783 条，占全部指令 10.2%）。
    /// 局部变量的取址只可能被**本函数**（及其嵌套函数体，`addr_escaped_names`
    /// 对嵌套体递归）看到，所以局部判据取本函数集合即可；file-scope 对象仍走程序级。
    fn collect_addr_escaped(&mut self, prog: &Program) {
        if self.addr_escaped_done {
            return;
        }
        self.addr_escaped_done = true;
        // 有事实集时直接并所有函数的 `escaped_names`（`addr_escaped_names` 对
        // 嵌套函数体是递归的，顶层函数的集合已经覆盖它）。旧路径保留给
        // `DCC_FACTS_OFF=1`。
        if let Some(facts) = emit_facts() {
            let escaped = std::sync::Arc::make_mut(&mut self.addr_escaped);
            for ff in facts.funcs.values() {
                escaped.extend(ff.escaped_names.iter().cloned());
            }
            return;
        }
        // 只递一个入口：嵌套函数体由判据本身递归（`ast_gvn::walk_addr_of` 的
        // `Decl::Func` 臂）。后端再手写一份递归就是第二套逸出判据，
        // 而两套里弱的那一套会决定产物。
        for d in &prog.decls {
            let crate::ast::Decl::Func(f) = d else {
                continue;
            };
            let Some(b) = &f.body else {
                continue;
            };
            std::sync::Arc::make_mut(&mut self.addr_escaped)
                .extend(crate::ast_gvn::addr_escaped_names(b));
        }
    }

    /// **局部**对象的名字是否允许绑定到物理寄存器（地址逸出者不允许）。
    ///
    /// 判据取**本函数**的逸出集合，而不是程序级并集：`addr_escaped` 是全程序
    /// 按名字的并集，用它判局部变量会把「别的函数里的同名变量被取址」误判成
    /// 「本函数的这个局部被取址」。短名（`p`/`i`/`j`/`flags`/`n`）在 C 程序里
    /// 到处都是，这个误判会成片地取消形参的寄存器家 —— SQLite 上实测的后果是
    /// 形参落帧槽 + 每次使用重载（帧重载占全部指令 10.2%）。
    ///
    /// 正确性依据：本函数的局部变量只可能被**本函数**的代码取址；嵌套函数经
    /// 静态链访问外层变量，而 `ast_gvn::addr_escaped_names` 对嵌套函数体是
    /// **递归**的（`walk_addr_of` 的 `Decl::Func` 臂），所以本函数的集合已经
    /// 覆盖「嵌套函数取了外层变量的地址」这一情形。
    pub(crate) fn local_binding_allowed(&self, fname: &str, name: &str) -> bool {
        // file-scope 对象不在任何函数的名字空间里，判据只能是程序级并集。
        if self.is_global_not_local(name) {
            return !self.addr_escaped.contains(name);
        }
        if let Some(facts) = emit_facts() {
            if let Some(ff) = facts.funcs.get(fname) {
                return !ff.escaped_names.contains(name);
            }
        }
        // 无事实集（`DCC_FACTS_OFF=1`）：退回程序级并集（旧行为，偏保守但不错值）。
        !self.addr_escaped.contains(name)
    }

    /// 该名字是否允许绑定到物理寄存器（地址逸出者不允许）。声明处的两条路径共用。
    pub(crate) fn register_binding_allowed(&self, name: &str) -> bool {
        !self.addr_escaped.contains(name)
    }

    /// 汇总全程序里「被内联汇编操作数引用」的对象根名，一个 Codegen 实例只算一次。
    ///
    /// 消费方是 `func_setup::resolve_asm_reg`：GNU C 的 `register T v asm("rN")` 只在
    /// asm 操作数里是可观察约定（GCC 文档的 supported use），未被引用、又在声明处有
    /// 初值的声明按普通变量处理 —— `asmgoto-5.c` 的 14 个 `register int vN asm("rXX") = aN`
    /// 就是这个形状（它们一个也没进 asm 模板，GCC 直接当普通局部变量）。
    ///
    /// 为什么程序级：file-scope 的绑定可以在**另一个**函数里被 asm 引用，而
    /// `compile_rel` 要在任何函数体发射之前给定它的家。判据单源在
    /// `ast_asm::program_asm_operand_names`（穷举遍历，含嵌套函数体）。
    pub(crate) fn collect_asm_operand_names(&mut self, prog: &Program) {
        if self.asm_operand_names_done {
            return;
        }
        self.asm_operand_names_done = true;
        self.asm_operand_names =
            std::sync::Arc::new(crate::ast_asm::program_asm_operand_names(prog));
    }

    /// 递归收集块内（含嵌套语句）的全部局部变量声明。
    ///
    /// 只取声明、不取表达式：本函数只用来统计「这个名字在函数里被声明了几次」。
    /// `Switch` 的两块（`prelude` 与各 `case.body`）都要走 —— 漏了一处，
    /// 同一名字在两处声明就会被误判成「唯一」。
    fn collect_local_decls<'a>(
        items: &'a [crate::ast::BlockItem],
        out: &mut Vec<&'a crate::ast::VarDecl>,
    ) {
        use crate::ast::{BlockItem, Decl};
        for it in items {
            match it {
                BlockItem::Decl(Decl::Var(v)) => out.push(v),
                BlockItem::Decl(_) => {},
                BlockItem::Stmt(s) => Self::collect_stmt_decls(s, out),
            }
        }
    }

    fn collect_stmt_decls<'a>(s: &'a crate::ast::Stmt, out: &mut Vec<&'a crate::ast::VarDecl>) {
        use crate::ast::Stmt;
        match s {
            Stmt::If { then_, else_, .. } => {
                Self::collect_stmt_decls(then_, out);
                if let Some(e) = else_ {
                    Self::collect_stmt_decls(e, out);
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::Label { stmt: body, .. } => {
                Self::collect_stmt_decls(body, out)
            },
            // `for` 的声明在 `init` 里（`for (int i = 0; ...)`）—— 漏掉它就会让
            // 一个真住在池号上的循环变量跑到计划外（实测 `-O2` 冷格外置夹具的
            // `i` 落 r12 ⇒ E1137）。
            Stmt::For { init, body, .. } => {
                if let Some(i) = init {
                    Self::collect_stmt_decls(i, out);
                }
                Self::collect_stmt_decls(body, out);
            },
            Stmt::Block { b, .. } => Self::collect_local_decls(&b.items, out),
            Stmt::Switch { cases, prelude, .. } => {
                Self::collect_local_decls(prelude, out);
                for c in cases {
                    Self::collect_local_decls(&c.body.items, out);
                }
            },
            Stmt::Invoke { call, .. } => Self::collect_stmt_decls(call, out),
            _ => {},
        }
    }

    /// `-fstack-protector-strong` 的逐函数准入判据（GCC `cfgexpand.c` 口径）。
    ///
    /// GCC 对 strong 的定义是「basic 的判据 + 数组局部 + 取局部地址」，不是
    /// 「所有函数都插」：只有标量局部的函数（内核 `native_write_cr4()` 就是一例）
    /// 不插桩。这不是加固口味问题 —— `x86_64_start_kernel()` 在本 CPU 的 GS 基址
    /// 建立之前就调 `native_write_cr4()`，无条件插 canary 会在 `%gs:0x28` 上取线性
    /// 地址 0x28，直接 #PF → #DF，PVH 启动卡在这里。
    ///
    /// 判据只取保守方向：漏插只会降低加固强度，不会改变语义；
    /// - 数组局部 / 含 VLA 的局部（`Type::Array` 或 `has_vla()`）；
    /// - 地址被取的局部/形参（`ast_gvn::addr_escaped_names` 的根名 ∩ 本函数绑定名）；
    /// - 显式 `alloca` 调用未覆盖（同上，只影响加固强度）。
    fn func_canary_needed(
        &self,
        f: &FuncDecl,
        func_facts: Option<&crate::facts::FuncFacts>,
    ) -> bool {
        if !self.target.stack_protector_strong {
            // basic / all：保持原有「所有函数都插」的行为。
            return true;
        }
        let Some(body) = &f.body else { return false };
        if f.is_naked {
            return false;
        }
        let mut locals = Vec::new();
        Self::collect_frame_var_decls(
            &body.items,
            &self.static_local_map,
            &f.name.name,
            &mut locals,
        );
        if locals
            .iter()
            .any(|v| matches!(v.ty, Type::Array(..)) || v.ty.has_vla())
        {
            return true;
        }
        // 地址逃逸读 `FuncFacts.escaped_names`；没有事实集时现场计算。
        let escaped = match func_facts {
            Some(ff) => ff.escaped_names.clone(),
            None => crate::ast_gvn::addr_escaped_names(body),
        };
        if escaped.is_empty() {
            return false;
        }
        let mut bound: std::collections::HashSet<&str> =
            locals.iter().map(|v| v.name.name.as_str()).collect();
        for p in &f.params {
            if let Some(pn) = &p.name {
                bound.insert(pn.name.as_str());
            }
        }
        escaped.iter().any(|n| bound.contains(n.as_str()))
    }

    /// 给**没走 SSA**的函数挑一批热局部变量，让它们住进 callee-saved 号。
    ///
    /// 为什么需要：`VarDecl::home` 只有 SSA 分配器会写（`ssa::regalloc`），而
    /// 含 `goto`/computed-goto/`switch` 的函数整函数退出 SSA（`is_structured`）。
    /// `luaV_execute` 正是这种：于是它的 `base`/`pc`/`cl`/`k` 每次都从栈上取，
    /// 静态栈引用是 gcc 的 10 倍。而 fib(32) 的耗时比 ≈ 静态指令数比（实测两边
    /// 都是 4.3x），说明每个 opcode 多发的指令就是全部代价 —— 不存在「指令多但
    /// 被乱序执行掩盖」这回事。
    ///
    /// 为什么是 callee-saved 而不是 caller-saved：`register asm` 那种**用户显式**
    /// 绑定的语义是「调用后可能被破坏」，每次 call 前后都要存/取；实测手绑
    /// `base`/`pc`/`cl`/`k` 后 mov-rr 少了 1815 条，栈引用反而**多了 1518 条**。
    /// 后端自选的家是优化，必须跨 call 正确 ⇒ 只能落在 callee-saved 上，那样
    /// 不需要任何存取，两端都减。
    ///
    /// 判据全部是保守的，任何一条不满足就退回栈槽（不绑是不会错的，绑错是静默错值）：
    /// - 名字在**整个函数**里只声明一次（同名遮蔽时 `homes` 只有一张表，两个对象
    ///   会共用一个号）；
    /// - 类型可绑（`ssa::regalloc::bindable_ty`）、宽度 1..=8、非静态存储、非 volatile、
    ///   非段地址空间、非 VLA；
    /// - 地址未被取走（`register_binding_allowed`：绑定后那个栈槽再没人写，
    ///   `&v` 的读者会拿到旧值）；
    /// - 该名字还没有家（用户 `register asm` 优先，file-scope 绑定也不覆盖）。
    fn plan_auto_homes(&mut self, f: &FuncDecl) {
        let Some(body) = &f.body else { return };
        // 本后端能当变量之家的 callee-saved 号：%r13 是帧基址、%rbp 在
        // -fno-omit-frame-pointer 下是帧指针、%rsp 是栈顶，三者都不行。
        // 顺序进产物，所以按既有分配器的习惯从小到大。
        //
        // 号数可调（`DCC_AUTO_HOME=0..4`，**默认 0 即关闭**）。
        //
        // 实测（`luaV_execute`，-O2）：打开 1/2/3/4 个号时指令数
        // 16810/16810/16809/16662，栈引用 3616/4030/4282/4708 —— mov-rr 减多少，
        // 栈引用就增多少，两边精确互补。原因很硬：这些号与 Binop 的临时值
        // **同一个池**，变量占一个，暂存就只能落帧槽。没有 CFG 活性就分不清
        // 「这个变量在这个区间真的值一个号」，在 emit 层分只能做成零和。
        // 开关留着是为了不靠记忆重复这个实验；它不是第二套行为。
        const POOL: [u8; 4] = [3, 12, 14, 15];
        let budget: usize = std::env::var("DCC_AUTO_HOME")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0)
            .min(POOL.len());
        if budget == 0 {
            return;
        }
        let pool = &POOL[..budget];
        let mut decls: Vec<&crate::ast::VarDecl> = Vec::new();
        Self::collect_frame_var_decls(
            &body.items,
            &self.static_local_map,
            &f.name.name,
            &mut decls,
        );
        if decls.is_empty() {
            return;
        }
        // 名字 → 声明次数。只绑「唯一一次」的名字。
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for v in &decls {
            *seen.entry(v.name.name.as_str()).or_insert(0) += 1;
        }
        let mut used: std::collections::HashSet<u8> = self
            .homes
            .values()
            .filter_map(|(l, _)| l.reg())
            .map(|r| r.n)
            .collect();
        let mut pool_idx = 0usize;
        for v in decls {
            if pool_idx >= pool.len() {
                break;
            }
            let name = &v.name.name;
            if seen.get(name.as_str()).copied() != Some(1) {
                continue;
            }
            if self.auto_homes.contains_key(name.as_str()) || self.homes.contains_key(name.as_str())
            {
                continue;
            }
            if v.is_static || v.is_extern || v.is_thread_local {
                continue;
            }
            if v.register_name.is_some() || v.home.is_some() {
                continue;
            }
            if v.quals.is_volatile() || !matches!(v.addr_space, crate::ast::AddrSpace::None) {
                continue;
            }
            let sz = v.ty.size();
            if sz == 0 || sz > 8 {
                continue;
            }
            if !crate::ssa::regalloc::bindable_ty(&v.ty) {
                continue;
            }
            if !self.local_binding_allowed(&f.name.name, name) {
                continue;
            }
            // 取一个还没被占的号；被占就跳过它（不挤掉用户/全局的绑定）。
            let mut reg = None;
            while pool_idx < pool.len() {
                let cand = pool[pool_idx];
                pool_idx += 1;
                if used.insert(cand) {
                    reg = Some(cand);
                    break;
                }
            }
            let Some(reg) = reg else { break };
            let Some(loc) = Self::reg_home_location(reg) else {
                continue;
            };
            let name_sym = crate::symbol::Sym::intern(name);
            self.auto_homes.insert(name_sym, loc);
            self.homes.insert(name_sym, (loc, v.ty.clone()));
        }
    }

    /// 本函数帧头要开几个 callee-saved 保存槽的**计划位图**。
    ///
    /// 为什么必须是个静态计划而不是「发完了再数」：序言里的 `sub $帧长`、变量区顶、
    /// temp 槽坐标全部在函数体发射前就算完（单遍发射），所以帧头的 cs 槽数一旦
    /// 定下就回不了头。旧口径恒给 4 个槽（32B）+ 8B 洞，内核 trace 上 119 帧里平均
    /// 只真用 1.11 个号 —— 白付接近 3KB，直接吃掉 16KB 任务栈的余量。
    ///
    /// 计划来源（全部在发射前可定稿）：
    ///  1. 已定稿的家表：file-scope `register asm`、形参家（`DCC_HOME_PARAMS`）、
    ///     后端自选家（`plan_auto_homes`）；
    ///  2. 函数体里**所有**局部声明：分配器写的 `home` 与用户写的 `register_name`
    ///     （`collect_local_decls` 是递归的，块内/语句表达式里的都收）；
    ///  3. 内联汇编：固定寄存器约束点名的池号（`"b"`→rbx、显式名 `{r12}` 等，
    ///     判据单源于 `fixed_gp_of_constraint`）；另外只要含 asm 就留 r12 ——
    ///     `alloc_asm_mem_scratch` 池耗尽时回退它（旧行为），不保存就是毁调用者。
    ///
    /// 计划之外的号在发射期不会被发出（`RegBank::set_plan_mask` 的过滤），
    /// 而 `claim` 撞图外号会被记下并由收尾报 `E1137`（fail-closed）。
    pub(crate) fn compute_callee_plan(&self, f: &FuncDecl) -> u8 {
        use crate::codegen::x86_64::abi::regbank::RegBank;
        // 验收/回归用的 A/B 开关：强制旧口径（四个号全部预留）。帧几何在新公式下
        // 与旧 `48 + 8*temps` 逐字节相等（`hdr_of` 的 16 = 48 - 4*8），所以这一个
        // 环境变量就能把「按需化前/后」做成**同一编译器**上的对照，而不是拿两个
        // 不同日期的二进制比帧。未设置时零副作用。
        if std::env::var_os("DCC_CS_PLAN_ALL").is_some() {
            return 0x0F;
        }
        fn add(mask: &mut u8, n: u8) {
            if let Some(bit) = RegBank::pool_bit_of(n) {
                *mask |= bit;
            }
        }
        let mut mask = 0u8;
        for (loc, _) in self.homes.values() {
            if let Some(r) = loc.reg() {
                add(&mut mask, r.n);
            }
        }
        let Some(body) = &f.body else { return mask };
        let mut decls: Vec<&crate::ast::VarDecl> = Vec::new();
        Self::collect_frame_var_decls(
            &body.items,
            &self.static_local_map,
            &f.name.name,
            &mut decls,
        );
        for v in decls {
            if let Some(loc) = &v.home {
                if let Some(r) = loc.reg() {
                    add(&mut mask, r.n);
                }
            }
            if let Some(rn) = &v.register_name {
                if let Some(n) = Self::parse_reg_name(rn) {
                    add(&mut mask, n);
                }
            }
        }
        let facts = crate::ast_asm::collect_asm_facts(body);
        if facts.has_asm {
            // 含 asm ⇒ 四个池号全部预留。为什么不能只算固定约束：`q`/`Q` 是「任一
            // legacy 号」，而且一条 asm 的 `r` 操作数 + clobber 可能把 9 个
            // caller-saved 号吃光（`call_on_stack` 形态：8 clobber + 4 个 `r`
            // 操作数），规划器只能从池里补。逐句复算发射期的 owned/scratch 状态
            // 是做两份真源，而少预留的后果是**编不过**（E0311）或毁调用者。
            // 多付的上限是 (4-实用数)*8B，小于一个 16 字节对齐单位。
            //
            // 2026-11-22 试过按约束文本收窄（clobber 点名的池号 + 固定字母 + 仅
            // 内存操作数时只留 r12）：实测 `mm/page_alloc.o` 的 248 个函数一个都没
            // 变（内核 asm 几乎都带 `r` 类通用操作数），收益为零而风险为正 —— 保持
            // 原判据。
            mask |= 0x0F;
        }
        mask
    }

    /// 号 → 家。复用 `parse_reg_home` 的名字表，避免在这里再编一份「几号对应谁」。
    fn reg_home_location(reg: u8) -> Option<crate::location::Location> {
        const NAMES: [&str; 16] = [
            "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11",
            "r12", "r13", "r14", "r15",
        ];
        Self::parse_reg_home(NAMES.get(reg as usize)?)
    }

    /// 规划期的局部变量预注册（两个帧规划分支共用**这一份**）。
    ///
    /// 以前 `compile_func` 的「带形参」与「`main`/无参」两个分支各抄了一遍这段
    /// （`pre_register_vars` 连同样的 12 个实参），改一处漏一处就是两个分支的变量区
    /// 口径分叉。`var_map_total_slots` 的过对齐锚点格也在这里一起占。
    fn pre_register_locals(
        &mut self,
        f: &FuncDecl,
        temp_slots: i32,
        cs_slots: i64,
        top_cell: bool,
        kasan_rz_slots: i32,
        spill_slots: &mut i64,
    ) {
        // 先预注册函数体中的局部变量 (使参数偏移自然在局部变量下方).
        // 使用 var_map_total_slots 累加器替代 O(n) 遍历.
        if let Some(body) = &f.body {
            // 过对齐帧: 先占掉变量区最高那一格作为「对齐前帧顶」锚点槽,
            // 变量整体下移 8 字节, 锚点落在 -(hdr) 处 (pre_register_vars 之上).
            if self.cur_func_over_align > 0 {
                self.var_map_total_slots = 1;
            }
            Self::pre_register_vars(
                &mut self.var_map,
                &body.items,
                temp_slots,
                cs_slots as i32,
                top_cell,
                kasan_rz_slots,
                &self.static_local_map,
                &f.name.name,
                &mut self.var_map_total_slots,
                spill_slots,
                self.cur_func_over_align,
                &self.addr_escaped,
            );
        }
    }

    /// 帧规划、解算与「两分支完全同形」的那一段序言发射。
    ///
    /// 调用点：带形参的普通函数（形参落位之后、`param_slots` 已写回
    /// `var_map_total_slots`）与 `main`/无参分支（`pre_register_locals` 之后）。
    /// 两者只在 `va_slots` / `static_chain_slot` / `tramp_reserve` / `over_align_ok`
    /// 这四个输入上不同（见 `abi/layout.rs` 文件头「不对称 1」），几何算式只有这一份。
    #[allow(clippy::too_many_arguments)]
    fn plan_and_emit_frame(
        &mut self,
        f: &FuncDecl,
        temp_slots: i32,
        cs_slots: i64,
        top_cell: bool,
        sret_need: i64,
        func_has_sret: bool,
        spill_slots: i64,
        va_slots: i64,
        static_chain_slot: i64,
        tramp_reserve: i64,
        over_align_ok: bool,
    ) {
        // 与变量区同一条轴: 复合字面量 / VM 尺寸元信息等只在代码生成时才
        // `register_var` 的对象现在有自己的一条带（步 3），它的尺寸就是
        // 本函数在这里定下的 `late_slot_budget`，没有再挤变量区。
        self.plan_late_slot_budget(f.body.as_ref(), &f.params, &f.ret_ty);
        if std::env::var_os("DCC_SLOT_HOME").is_some() {
            eprintln!(
                "FRAME-IN {} slots={} late={}",
                f.name.name, self.var_map_total_slots, self.late_slot_budget
            );
        }
        // 帧布局**解算**：以前这里是一段现场求和，现在只保留
        // 输入；所有带边界由 `abi::layout::LayoutMap::resolve` 一次算完。
        // 求和项与求和顺序与搬迁前字面一致（`var_bytes + hdr + sret_need +
        // sc_slot + cx_band + va_slots + vec_reserve + bf_rmw_reserve +
        // tramp_reserve + stack_reserve`，再 16 对齐）。
        let var_bytes: i64 = self.var_map_total_slots.saturating_mul(8);
        // bf_rmw 带也改成**按需**：尺寸 = 本函数最深那条位域 RMW 链的层数
        // × 32B，判据与发射器同源（`Codegen::bf_rmw_chain_depth`）。这一步同时修掉了
        // 一个旧坑：恒 64B 只容 2 层，而 `bitfield_rmw_deep_nest.c` 的
        // `s.a = (s.b = (s.c = …))` 是 9 层，它一直在往带外写 224B，只是外面碰巧是
        // 恒预留的富余。trampoline / complex / bitfield 三条带现在各占自己的区间，
        // 见 `abi/layout.rs` 里 `bf_rmw_band_top` / `tramp_top` 的推导。
        let bf_rmw_reserve =
            crate::codegen::x86_64::abi::layout::bf_rmw_band_reserve(self.bf_rmw_max_depth);
        let cx_band = crate::codegen::x86_64::abi::layout::cx_band_reserve(
            self.needs_cx_band,
            self.max_cx_bytes,
        );
        let vec_reserve = crate::codegen::x86_64::abi::layout::vec_band_reserve(self.max_vec_bytes);
        // 过对齐帧: 仅当「非变参 + 无栈传参」才真把 %r13 动态对齐下来.
        // 栈传参走 [r13+16] 寻址 (帧顶之上), r13 一下移就会错位, 故这类
        // 函数退回不对齐 (过对齐局部退化为现状, 不引入新错误).
        if over_align_ok {
            self.cur_func_do_align = true;
            self.cur_func_anchor_off = -crate::codegen::x86_64::abi::layout::LayoutMap::hdr_of(
                temp_slots as i64,
                cs_slots,
                top_cell,
            );
        }
        let plan = crate::codegen::x86_64::abi::layout::FramePlan {
            temp_slots: temp_slots as i64,
            cs_slots,
            top_cell,
            var_bytes,
            // 晚分配带（步 3）：尺寸就是规划期那份可枚举预算。
            // 带为 0 的函数（一个发射期对象也没有）仍与今天逐字节相同。
            late_slots: self.late_slot_budget,
            sret_need,
            // sret 隐藏指针（rdi）的专用槽：坐标是帧底那 8 字节，必须显式计入帧大小。
            sret_ptr_slot: if func_has_sret { 8 } else { 0 },
            va_slots,
            static_chain_slot,
            bf_rmw_reserve,
            cx_band,
            vec_reserve,
            tramp_reserve,
            stack_reserve: self.stack_reserve_bytes(),
            spill_slots,
        };
        self.frame_dump(&f.name.name, &plan);
        let layout = crate::codegen::x86_64::abi::layout::LayoutMap::resolve(&plan);
        self.frame_layout = layout;
        // 前后对账（`DCC_SLOT_TRACE`）：旧行为下每个 spill 槽还对应一个变量槽，
        // 现在变量区与 spill 带互不重复计费。把两边的槽数、解算出的帧头与帧大小打一行，
        // 便于在同一编译器上对拍「改前 / 改后」的账。只写 stderr，不进产物。
        if slot_trace_on() {
            eprintln!(
                "SLOT-RECON func={} temp_slots={} var_slots={} spill_slots={} late_slots={} \
                 hdr={} var_bytes={} spill_bytes={} frame={} skip_homed={} skip_spill={} kasan={}",
                f.name.name,
                temp_slots,
                self.var_map_total_slots,
                spill_slots,
                self.late_slot_budget,
                layout.hdr,
                var_bytes,
                layout.spill_band_bytes,
                layout.frame_size,
                crate::codegen::x86_64::emit::func_setup::skip_homed_frame_slots(),
                crate::codegen::x86_64::emit::func_setup::skip_spill_frame_slots(),
                self.kasan,
            );
        }
        // sret/物化槽区顶界：紧邻变量区底（变量区占 -(hdr+var_bytes)）。
        // 这一条**生成期会变**（`register_var` 会把它跟变量区一起往下压），
        // 所以它留在 Codegen 当游标；而 `frame_size` / `vec_temp_off` 解算后不再变，
        // 镜像字段已删，花费者一律直读 `LayoutMap`（帧的坐标从此只有一份）。
        self.sret_region_base = layout.sret_region_base;
        // 过对齐帧: 先把 %r13/%rsp 对齐到局部最大对齐值. 必须在 sub_rsp
        // 之前, 这样 sub 出来的帧底落在对齐基线之下, 被调帧不会盖到本帧.
        self.emit_over_align_base();
        if self.frame_layout.frame_size > 0 {
            if self.target.stack_clash_protection && self.frame_layout.frame_size > 4096 {
                self.emit_stack_clash_probes(self.frame_layout.frame_size);
            } else {
                self.emit_sub_rsp(self.frame_layout.frame_size);
            }
        }
        // 帧已分配 ⇒ 此刻 rsp 正落在帧线上，从这里开始记「体内比帧线低多少」的账
        // （尾声据此决定发 `add $帧长,%rsp` 还是退回 `mov %r13,%rsp`）。
        self.arm_rsp_ledger();
        // KSTACK_ERASE 的 `__sanitizer_cov_stack_depth()` 调用在**两分支汇合点**
        // （形参全部落位之后）统一发射，见函数体发射之前的那一处。
        // -ftrivial-auto-var-init=zero: 零初始化整个栈帧. 对超大帧跳过.
        if self.target.auto_var_init_zero
            && self.frame_layout.frame_size > 0
            && self.frame_layout.frame_size <= 16 * 1024 * 1024
        {
            self.emit_zero_init_frame(self.frame_layout.frame_size);
        }
        // 过对齐帧: 把对齐前的帧顶写进锚点槽 (供尾声恢复 rsp). 须在 sub 之后,
        // 且**必须晚于零初始化**: 零初始化覆盖 `[r13-frame_size, r13)`，锚点槽
        // （`-hdr_of(temp_slots)`，实测 -0x50）正落在这一段里 —— 先写锚点再清帧
        // 会把「对齐前的帧顶」清成 0，尾声 `mov -0x50(%r13),%rsp` 于是把 rsp
        // 置 0，`pop %r13` 当场 #PF→#DF（kbuild14 boot 的停点）。
        // emit_zero_init_frame 自行 push/pop rax，对齐前的帧顶跨它存活。
        self.emit_over_align_anchor();
        // Stack canary: 在帧顶部 (r13-8) 存储金丝雀值
        if self.func_canary && self.frame_layout.canary_fits() {
            // mov rax, <guard> → 加载 canary（guard 的寻址形态见 `emit_canary_load`）
            self.emit_canary_load();
            // mov [r13 - 8], rax  → 存储在帧顶部
            self.emit_insn(&Insn::mov_rm_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                13,
                -8,
            ));
        }
        // KASAN/ASan 栈插桩：进函数先清整帧的陈旧毒，再只毒真实红区。
        // 旧写法「毒整帧 + 只解具名变量」会让晚分配带（发射期才登记）、spill 槽与
        // 对象尾部终身带毒，未插桩库正常写入就报 use-after-poison 假阳性
        // （判据本体见 `special/sanitizer.rs::emit_kasan_stack_poison_redzones`）。
        if self.kasan && self.frame_layout.frame_size > 0 {
            self.emit_kasan_stack_poison_redzones();
        }
    }

    pub fn compile_func(&mut self, f: &FuncDecl, prog: &Program) {
        let arg_regs: [u8; 6] = [7, 6, 2, 1, 8, 9];
        // 本函数从 `pending` 的哪个位置开始追加跳转。收尾的「内部标号必须闭合」
        // 断言只看这一段，避免每个函数重扫整个 TU 的累积表（O(F×P)）。
        let pending_start = self.pending.len();
        // 顶层函数从模块事实集取；嵌套函数调用到这里时已被重命名
        // （`nested_func_renames`），「外层::内层」键对不上，现场计算保持原样。
        let func_facts: Option<crate::facts::FuncFacts> = if self.nonlocal_parent_frame.is_some() {
            None
        } else {
            emit_facts().and_then(|fs| fs.funcs.get(f.name.name.as_str()).cloned())
        };
        // 逐函数定 canary（见 `func_canary_needed`）：必须在任何发射之前算完，
        // 序言（两处）、尾声、跳表基址判据都只读这一个读数。
        self.func_canary =
            self.target.stack_protector && self.func_canary_needed(f, func_facts.as_ref());
        self.var_map.clear();
        self.frame_slot_cache.clear();
        // 槽 CSE 缓冲在函数开始时清零，避免跨函数泄漏
        // 段地址槽登记表是逐函数状态：不清就会把上一个函数的 `t = &gv` 广播到
        // 下一个函数的同名槽位（误发前缀 = 访存到错误的段）。
        self.local_addr_seg.clear();
        self.var_map_total_slots = 0;
        // 过对齐局部 (__attribute__((aligned(N>16))) / alignas): 需要序言把
        // %r13 动态对齐到该值 (pr16660)。变参函数暂不参与 (va_start 机构依赖
        // 固定帧顶)。栈传参函数在参数规划后再决定是否真对齐。
        let over_align = f.body.as_ref().map_or(0, |b| {
            Self::max_local_over_align(&b.items, &self.static_local_map, &f.name.name)
        });
        self.cur_func_over_align = if over_align > 16 && !f.is_variadic {
            over_align
        } else {
            0
        };
        self.cur_func_do_align = false;
        self.cur_func_anchor_off = 0;
        self.vla_offsets.clear();
        // VM 类型尺寸绑定槽是每函数帧内状态 (槽偏移在各函数独立
        // 分配), 跨函数残留会导致 sizeof 读到别的函数帧的槽
        // (20040423-1: 匿名 struct 的空 tag 在 main/sub1 同 key)
        self.vm_struct_size_slots.clear();
        // VM 成员偏移 scratch 槽池同样是每函数状态：槽偏移在各函数独立分配，
        // 残留会让下一个函数复用到别人的帧槽（读到上一个函数的 sizeof 残值）。
        self.vm_off_scratch.clear();
        self.homes.clear();
        // file-scope 绑定也要过同一道逸出判据：地址被取走的对象必须留在内存里。
        self.collect_addr_escaped(prog);
        // 并行 worker 不复用主 Codegen 的扫描结果（`compile_func` 拿到的是完整
        // `prog`，判据又只需一次 AST 遍历），所以这里也要收；主 Codegen 在
        // `compile_module` 已收过，`done` 位让它成为空操作。
        self.collect_asm_operand_names(prog);
        let global_homes = std::sync::Arc::clone(&self.global_homes);
        for (n, b) in global_homes.iter() {
            if !self.register_binding_allowed(n) {
                continue;
            }
            self.homes.insert(*n, b.clone());
        }
        // 形参的家（`DCC_HOME_PARAMS=1` 时由 `ssa::regalloc::deliver` 写在 `Param::home`）。
        // 同样必须在 `resync_pins` / `reset_reg_tracker` **之前**注入：那两个函数从
        // `homes` 取号去 claim 与补序言保存，晚一步就会把刚分给形参的 callee-saved 当
        // 空闲临时号发掉（踩掉另一个变量家 = 静默错值）。
        for p in f.params.iter() {
            let (Some(nm), Some(loc)) = (p.name.as_ref(), p.home) else {
                continue;
            };
            // 形参是**局部**对象：逸出判据按本函数作用域取，不用程序级并集。
            // 短名（`p`/`i`/`j`/`flags`）在别的函数里被取址时，本函数的同名形参
            // 不该跟着失去寄存器家 —— 那会让形参落帧槽、每次使用都从内存重载。
            if !self.local_binding_allowed(&f.name.name, &nm.name) {
                continue;
            }
            self.homes.insert(nm.name, (loc, p.ty.clone()));
        }
        // 诊断探针：`DCC_PARAM_HOME_DUMP=1` 时打印每个形参的 `Param::home` 与
        // 注入后的 `homes` 查表结果（两者不一致 ⇒ 形参家在中途被改写或没注入）。
        // 只读诊断，不进产物字节。
        if std::env::var_os("DCC_PARAM_HOME_DUMP").is_some() {
            for p in f.params.iter() {
                let nm = p
                    .name
                    .as_ref()
                    .map(|n| n.name.to_string())
                    .unwrap_or_default();
                let got = self
                    .homes
                    .get(nm.as_str())
                    .map(|(l, _)| match l {
                        crate::location::Location::Reg(r) => {
                            format!("Reg({})", r.n)
                        },
                        crate::location::Location::Stack(o) => format!("Stack({o})"),
                        crate::location::Location::Spill(s) => format!("Spill({s})"),
                        crate::location::Location::Imm(_) => "Imm".to_string(),
                    })
                    .unwrap_or_else(|| "none".to_string());
                eprintln!(
                    "PARAM-HOME fn={} param={nm} param_home={:?} homes={got}",
                    f.name.name,
                    p.home.map(|l| match l {
                        crate::location::Location::Reg(r) => format!("Reg({})", r.n),
                        crate::location::Location::Stack(o) => format!("Stack({o})"),
                        crate::location::Location::Spill(s) => format!("Spill({s})"),
                        crate::location::Location::Imm(_) => "Imm".to_string(),
                    })
                );
            }
        }
        // 后端自选的家必须在 `resync_pins` / `reset_reg_tracker` **之前**注入：
        // 那两个函数从 `homes` 里取号去 claim 与 patch 序言保存，晚一步就会把
        // 刚分出去的 callee-saved 号当空闲临时号发掉（覆盖变量家 = 静默错值）。
        self.auto_homes.clear();
        self.plan_auto_homes(f);
        // 帧头 cs 保存槽的静态计划。必须在 `reset_reg_tracker`（序言内）
        // 与任何 `claim`/`alloc_temp` **之前**定稿：帧尺寸、变量区顶、temp 槽坐标
        // 全跟着它走，而 `RegBank` 的发号器从此刻起只在这个集合里取号。
        self.callee_plan = self.compute_callee_plan(f);
        self.reg_bank.set_plan_mask(self.callee_plan);
        // 绑定表定稿了，把钉住集合重投影一遍。**为什么现在就要做**：`naked` 分支在
        // 下面的 `reset_reg_tracker()` 之前就 `return`，而旧代码的 `owned_gp` 是当时现查
        // `reg_bindings` 算的；如果 `pinned` 等到 reset 才清，naked 函数里的内联 asm
        // 就会拿上一个函数的绑定当本函数家的名单（多排除会换发号，少排除会盖掉变量）。
        // 只同步名单，不动位图 —— 位图在 naked 路径上旧代码就是保留残值的。
        self.reg_bank.resync_pins(
            self.homes
                .values()
                .filter_map(|(l, _)| l.reg())
                .map(|r| r.n),
        );
        self.cleanup_vars.clear();
        self.sret_watermark = 0;
        // 发射站点日志也是逐函数状态：不清会把上一个函数的site 拼进本函数的 E1128，
        // 而那条诊断的全部价值就是「本函数哪几个发射站点分过槽」。
        self.sret_site_log.clear();
        self.sret_region_base = 0;
        // 帧解算表也是**逐函数**状态：`frame_size` 要等本函数的 `LayoutMap::resolve` 才算出来，
        // 在那之前 `check_frame_budget` 必须处于「尚未知帧底」而不检查的状态（`unresolved()`
        // frame_size = 0，正是那个状态）。不复位就是拿**上一个函数**的帧底来量本函数
        // 规划期的分配：实测 `long_double_abi.cpp` 的 `main`（帧 1000B 左右）在规划期登记
        // `<agg_member_tmp>` 时，被上一个函数的 976B 帧判成 `E1128` 越界 —— 一条假硬错误。
        self.frame_layout = crate::codegen::x86_64::abi::layout::LayoutMap::unresolved();
        // 晚分配账面也是逐函数的（步 2/3）。
        self.late_slot_budget = 0;
        self.late_slot_used = 0;
        self.late_var_cursor = 0;
        self.frame_planned = false;
        // 持有记录不得活过一个函数：不准则本函数开头的任何一次 `eval_held()` 会拿到
        // 上一个函数留下的号（那时代码里那个寄存器早已不是那个值）。
        self.eval_holding = None;
        // 窥孔的「上一条」同样不得跨函数：上一个函数的尾指令和本函数首指令
        // 之间隔着序言/栈帧建立，不存在任何相邻关系。
        self.peep_last = None;
        self.peep_prev = None;
        // 块内等价事实同理：上一函数末的基本块与函数边界隔开了。volatile 登记表是
        // 本帧坐标/本帧声明，泄漏到下一个函数会把别人的槽当成屏障（少削一条）或把
        // 真 volatile 槽漏掉（静默错值）—— 后者才是必须逐函数清空的原因。
        self.block_state
            .reset_at(crate::codegen::x86_64::blockopt::stat::site("reset_fn_boundary"));
        // `DCC_KILL_ALL_STAT=1`：逐函数归因，计数器在本函数开头清零。
        if crate::codegen::x86_64::blockopt::stat::enabled() {
            crate::codegen::x86_64::blockopt::stat::zero();
            crate::codegen::x86_64::blockopt::stat::zero_variants();
        }
        // 影子表（`DCC_SLOT_SHADOW=1`）同样逐函数配对：不清零就会把上一个函数
        // 存槽事实当成下一个函数可转发的来源，那种读数能把上限高估一个量级。
        if crate::codegen::x86_64::blockopt::shadow::enabled() {
            crate::codegen::x86_64::blockopt::shadow::zero();
        }
        // 上一个函数残留的冷块（嵌套函数报错等异常路径）不得混进本函数体。
        self.cold_arms.clear();
        self.cold_merged = 0;
        self.volatile_frames.clear();
        self.volatile_locals.clear();
        self.volatile_slots_overflow = false;
        self.escaped_frames.clear();
        // 本帧的控制流护栏必须在**第一条指令之前**定好：「帧槽事实跨 call 存活」在
        // 第一条 call 处就要读它。volatile 全局名集与 SSA 准入读同一个真源。
        // 顶层函数读 `FuncFacts.guard`；嵌套函数（无 facts）现场计算。
        self.frame_guard = match func_facts.as_ref() {
            Some(ff) => ff.guard.clone(),
            None => crate::frame_guard::FrameGuard::for_func(
                f,
                &crate::frame_guard::volatile_global_names(prog),
            ),
        };
        // 标签汇合的先验事实同样逐函数重算：每条标签的**入边计数**与「有没有间接跳转/内联
        // asm」都必须在本函数第一条 `label()` 之前就绪，否则那个位只能在下一个函数上生效。
        // 取交那一臂另外需要两个本函数现场累加器（seen / snap），与计数同一真源。
        // 迁到 `FuncFacts.jump_edges`（同一 `frame_guard::jump_edges` 真源）。
        let edges = match func_facts.as_ref() {
            Some(ff) => ff.jump_edges.clone(),
            None => crate::frame_guard::jump_edges(f),
        };
        self.a2_incoming = edges.counts;
        self.a2_seen.clear();
        self.a2_snap.clear();
        self.a2_no_inherit = crate::frame_guard::has_unnamed_jump(f)
            // 内联 asm 单独叠一层：`%l0` 形式的标号操作数就是一条本模块数不到的边，
            // 而 `Stmt::Asm` 的文本里还可能直接 `jmp` 到一个标签上。宁关一档也不拿
            // 「看不见的边」当落空前驱用。
            || self.frame_guard.inline_asm;
        // 区域家的函数级开工判定：旋钮 + 函数级硬互斥 + `-O0`。
        //
        // `-g` 不在互斥列里，因为本层**从不推迟存出**（见 `region.rs` 头部那段推导）：
        // 内存一直是权威，单 `DW_AT_location` 就是正确答案，不需要 loclist 描述任何区间。
        // 将来谁要往本层加「内存落后于家」的形状，必须同时把区间记进
        // `Codegen::debug_loc_windows`（loclist 的生产点），并把下面这一行加回来。
        {
            let rg = &self.frame_guard;
            let body_shape_ok = !rg.blocks_region_home();
            self.region_begin_func(body_shape_ok && self.opt_level >= 1, &f.name.name);
        }
        // 程序点级家与保存通道的两个函数级事实同样不得活过一个函数：覆盖表泄漏会把下一个函数的
        // 变量钉在错误的内存位置上；保存槽表则是本帧坐标，跳帧用它们是直接错值。
        self.home_overrides.clear();
        self.ext_home_saves.clear();
        // 分段位置窗口同属本帧：它们拿的是本函数的 pc 与保存槽位移，活到下一个函数
        // 就是拿别人的区间给别人发 loclist。
        self.debug_loc_windows.clear();
        self.vla_total_size = 0;
        // 静态扫描函数体是否含 VLA 声明 (决定跳转前是否恢复动态栈基)
        self.cur_func_has_vla = f
            .body
            .as_ref()
            .is_some_and(|b| Self::block_contains_vla(&b.items));
        self.cur_func_has_alloca = f
            .body
            .as_ref()
            .is_some_and(|b| Self::block_contains_alloca(&b.items));
        // 跳表基址要不要常驻 %rbp（阶段 6 批 4）：与上面同一批「发射开始之前定完」的
        // 函数级事实。必须在序言之前定，因为序言要插那对存/取，而站点与尾声都读它。
        self.disptab_base_reg_sym = self.decide_disptab_base_reg(f);
        // naked 形态必须在下面那个早返**之前**就定下来：内联 asm 的保存/恢复守护
        // 不得往用户的裸汇编里插 push/pop。
        self.cur_func_is_naked = f.is_naked;
        self.current_sret_offset = None;
        // 记录当前函数名 (用于嵌套函数重命名作用域)
        self.current_func_name = f.name.name.to_string();
        // static local 的可见绑定同样是逐函数状态。嵌套函数在本函数体内**就地**
        // 编译, 所以只清本函数自己那一格 —— 清整张表会把父函数已绑的名字抹掉,
        // 回到无绑定的父体内后引用就只能按名字猜了。(`static_scope_undo` 不能
        // 在这里清: 那上面还有父函数正在使用的块帧。)
        self.static_visible.remove(&self.current_func_name);
        // 记录当前函数返回类型 (用于 return 语句截断)
        self.current_func_ret_ty = f.ret_ty.clone();
        // 设置嵌套函数状态
        self.current_func_is_nested = f.is_nested;
        self.current_returns_nonnull = f.returns_nonnull;
        // noreturn: 函数末尾插入 trap 指令
        self.current_is_noreturn = f.is_noreturn;
        // 记录当前函数是否标记 no_instrument_function
        self.current_no_instrument = f.no_instrument;
        self.upvar_offsets.clear();
        // upvar_chain_depth / upvar_intermediate_offsets:
        // 嵌套函数的父级 handler 在调用 compile_func 之前通过
        // save→clear→set 预先填好这两个 map, 子 handler 负责
        // save/restore. compile_func 不再清理它们以免覆盖.
        // 顶层函数首次调用时 map 已为空 (new() 初始化), 后续
        // 顶层调用前由最后一个嵌套 handler 的 restore 清理干净.
        self.trampoline_slots.clear();
        self.trampoline_total_size = 0;
        // 收集当前函数体内定义的标签 (用于嵌套函数的 non-local goto 检测)
        self.local_labels.clear();
        // C++ 零成本异常: 受保护调用点与序言信息都是**每函数一份**; 残留上一条
        // 函数的调用点会让 LSDA 把区间登记到错误的函数 FDE 上。
        self.eh_sites.clear();
        self.cur_prologue_end = 0;
        if let Some(body) = &f.body {
            for item in &body.items {
                if let BlockItem::Stmt(s) = item {
                    Self::collect_local_labels_stmt(s, &mut self.local_labels);
                }
            }
        }
        if f.is_nested {
            for (name, off) in &f.upvars {
                self.upvar_offsets.insert(name.clone(), *off);
            }
        }
        let min_align = self
            .patchable_function_entry
            .map(|(n, _)| n.max(1))
            .unwrap_or(1);
        let func_align = f
            .alignment
            .unwrap_or(1)
            .max(min_align)
            // `-falign-functions=N`（内核 `CONFIG_FUNCTION_ALIGNMENT=y` 传 16）：gcc 靠它为
            // 每个函数发一条 `.p2align 4`，所以函数入口和包含它的自定义代码节
            // (`.noinstr.text`/`.init.text`/`.entry.text`) 的 `sh_addralign` 一起抬到 N。
            // 没传时保持 1（不影响普通构建的任何 fixture）。
            .max(self.target.align_functions.max(1) as usize)
            .max(1);
        self.text_align = self.text_align.max(func_align as u64);
        while !self.code.len().is_multiple_of(func_align) {
            self.emit_insn(&Insn::nop());
        }
        let func_start = if let Some((n, m)) = self.patchable_function_entry {
            let prefix_len = m.min(n);
            let suffix_len = n.saturating_sub(prefix_len);
            self.text_align = self.text_align.max(n.max(1) as u64);
            for _ in 0..prefix_len {
                self.emit_insn(&Insn::nop());
            }
            let func_start = self.pos();
            // 使用 asm label 覆盖符号名 (如果有)
            let sym_name = self.resolve_asm_label(&f.name.name).to_string();
            self.label(&sym_name);
            for _ in 0..suffix_len {
                self.emit_insn(&Insn::nop());
            }
            func_start
        } else {
            let func_start = self.pos();
            // 使用 asm label 覆盖符号名 (如果有)
            let sym_name = self.resolve_asm_label(&f.name.name).to_string();
            self.label(&sym_name);
            func_start
        };
        // -fcf-protection=branch|full: 函数入口（patchable 前缀 nop 之后）先发 endbr64。
        // gcc 在 `arch/x86/mm/fault.o` 里就是这个形态（16 字节 nop → 符号 → `f3 0f 1e fa`），
        // 内核 IBT 靠它把函数入口认定成合法的间接分支目标。
        if self.target.cf_protection {
            self.emit_insn(&Insn::raw_with_mnemonic(&[0xF3, 0x0F, 0x1E, 0xFA], "endbr64"));
        }
        // __attribute__((naked)): 不生成 prologue/epilogue，
        // 函数体完全由内联汇编组成，直接发射 asm 指令后返回。
        // 必须在 ftrace/prologue 之前检查，避免插入编译器生成的代码。
        // x86_64 MIR backend: lower -> ISel -> global graph-coloring RA ->
        // unified frame/shrink-wrap -> emit.  Rejection is a hard error (E0323)
        // unless DCC_MIR_FALLBACK=1 explicitly allows the legacy fallback.
        if !self.mir_suppress
            && crate::codegen::x86_64::mir::try_emit_function(
                self,
                f,
                prog,
                func_start,
                pending_start,
            )
        {
            self.mir_probe_succeeded = true;
            return;
        }
        if f.is_naked {
            self.compile_naked_func(f, prog, func_start);
            return;
        }
        if self.mir_probe_only {
            return;
        }
        // ftrace: `-pg` 在序言后插 `call mcount`，`-mfentry` 改成序言前插
        // `call __fentry__`（内核两种都是后者）；`-mrecord-mcount` 只负责把该调用点
        // 记进 `__mcount_loc`，**自己不开插桩**（否则 vdso 把 `-pg -mfentry` 过滤掉、
        // 只留 `-mrecord-mcount` 时会引用不存在的 `__fentry__`）。
        let ftrace_callee = match self.target.ftrace_mode {
            crate::cli::FtraceMode::MCount => Some("mcount"),
            crate::cli::FtraceMode::FEntry | crate::cli::FtraceMode::RecordMCount => {
                Some("__fentry__")
            },
            crate::cli::FtraceMode::None => None,
        };
        // `__attribute__((no_instrument_function))`（内核 `notrace`，`noinstr` 的
        // `__noinstr_section` 里也带）必须**同时**关掉 fentry 与 `__mcount_loc`
        // 记录 —— GCC 对这类函数既不插桩也不记录站点。漏掉这一条时，内核里所有
        // `notrace`/`noinstr` 函数仍被 ftrace 当成可跟踪函数改写入口：启动期的
        // 函数追踪自检先把它们入口打成 int3，而 `smp_text_poke_int3_handler`
        // 本身就是 `noinstr` —— 它一被调用就命中自己入口的 int3，处理器在
        // `exc_int3 → handler → exc_int3 → …` 上自递归，16KB 内核栈被几十层
        // handler 帧打穿（PID 1 栈溢出即此形状）。
        if let Some(callee) = ftrace_callee.filter(|_| !self.current_no_instrument) {
            let call_pos = self.pos();
            self.call_label(callee);
            // -mrecord-mcount: record call site address in __mcount_loc section
            if self.target.record_mcount
                || matches!(self.target.ftrace_mode, crate::cli::FtraceMode::RecordMCount)
            {
                self.emit_mcount_loc_entry(call_pos, &f.name.name);
            }
        }
        if self.target.frame_pointer {
            self.emit_insn(
                &Insn::stack_op_reg(crate::codegen::x86_64::opcode::StackOp::Push, 5)
                    .with_gas("push %rbp".to_string()),
            );
        }
        // 序言固定序列: push %r13; mov %rsp, %r13. 拆成两条 Insn 以便 -S 渲染各自的 gas 行.
        // 单条 5 字节发射会被 disasm 拆成两行 gas 文本, 渲染器无 gas_text 时只能 fallback.
        self.emit_insn(
            &Insn::stack_op_reg(crate::codegen::x86_64::opcode::StackOp::Push, 13)
                .with_gas("push %r13".to_string()),
        );
        self.emit_insn(
            &Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 13, 4)
                .with_gas("mov %rsp, %r13".to_string()),
        );
        if self.target.frame_pointer {
            self.emit_insn(
                &Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 5, 4)
                    .with_gas("mov %rsp, %rbp".to_string()),
            );
            // frame-pointer 模式下序言推了**两个**寄存器（rbp 与 r13），而入口时
            // rsp ≡ 8 (mod 16)，两次 8 字节之后仍就是 8 —— 本端的不变式是「体内每个 call
            // 点 rsp ≡ 0 (mod 16)」（`emit/stmt.rs` 里 pr44575 就是它的代价）。实测
            // `-fno-omit-frame-pointer` 下调用 printf("%.1f") 直接 SIGSEGV(139)，
            // 而 gcc 同一源正常。这里多下推 8 字节把它对齐；尾声用 `mov %rsp, %r13`
            // 复位栈指针，所以这 8 字节不需要（也不应该）手写回去。
            // 它必须在 `cur_prologue_end` 之前发出：FDE 的 CFA 规则从那个偏移之后才生效，
            // 落在规则之外的 prologue 差异展开器就看不到了。
            self.emit_insn(&Insn::sub_rsp_imm(8).with_gas("sub $8, %rsp".to_string()));
        }
        // C++ 零成本异常: 序言到此结束 —— FDE 的 CFA 规则必须从这一偏移之后
        // 才生效 (之前 rsp 还在变动, CFA 沿用 CIE 的 `rsp + 8`)。
        self.cur_prologue_end = self.pos() - func_start;
        self.expr_depth = 0;
        self.max_expr_depth = 0;
        self.temp_slots = 0;
        self.bf_rmw_depth = 0;
        // 序章结束时 rsp 已恢复 16 对齐 (push r13 [+ rbp] [+ 补推 8] 之后,
        // 帧 sub 的字节数也是 16 的倍数)。`stack_shift` 从这一刻起计量
        // 「相对 16 对齐基线的偏移」—— 序章里那些 push 不再计入, 否则
        // 每个调用点都会凭空多算 8 (见 call.rs 的 misalign 补偿)。
        self.stack_shift = 0;
        self.reset_reg_tracker();
        // 逃逸用的 `asm goto` clobber 掉的池号不得再当临时值发出（必须在任何发射**之前**
        // 定完：第一个表达式就可能把值放进那个号）。与分配器读同一个判据。
        //
        // `asm_sets_direction` 在**顶层函数**入口复位，与「一个函数一份 Codegen」的
        // 并行分块路径同口径。以前它是整个实例的单调 OR，于是串行路径一旦发过
        // `memmove`（那里面自己 `std` 过并置位），后面**每个**函数的 `rep movs` 前都
        // 留一条多余 `cld` —— 实测同一份 `net/core/dev.i -O2` 的 `.text` 因此比并行长
        // 32 字节、452 个函数的相对偏移全被推后。gcc 参照树里 `rep movs/stos` 有 266 条、
        // `cld` **0** 条，所以复位后的「不发」才是要的口径。
        //
        // 只在顶层复位：嵌套函数的体是在外层体中间发射的（下面 `compile_func` 递归），
        // 在嵌套入口清零会把外层**已经收进事实的** `std` 抹掉，之后外层那几条
        // `rep movs` 就少了必需的一条 `cld`。嵌套体的 asm 事实本来就由外层
        // `collect_asm_facts` 递归收全（那个遍历会进 `Decl::Func`），所以继承是对的。
        // 自己发过 `std` 的那种情况（`special/builtins.rs` 的 memmove 反向拷贝）由置位点
        // 在同一次发射里立刻补回 `cld`，与复位无关。
        if self.nonlocal_parent_frame.is_none() {
            self.asm_sets_direction = false;
        }
        self.ban_escaping_asm_regs(f.body.as_ref());
        // 本函数序言/尾声补丁点在 sites 中的起始下标 (与嵌套函数隔离)
        let callee_sites_base = self.callee_save_patch_sites.len();
        let mut spill_depth = SpillDepth::NoSite;
        if let Some(body) = &f.body {
            self.max_expr_depth = Self::max_expr_depth_stmt(&body.items);
            // `temp_slot` 只服务 Binop 左值溅出槽；按发射期**真正推进
            // `expr_depth`** 的两条边（Binop 的 RHS、`++/--` 操作数）数，
            // 而不是整棵 AST 的嵌套（旧口径把 call/成员链也算进去，内核里
            // 普遍高估 4–8 个槽）。含浮点/向量时退回旧上界（那些路径另有
            // 自己的 `expr_depth += 1`）。
            spill_depth = Self::spill_slot_depth_stmt(&body.items);
        }
        // 三态：`NoSite`（体里没有溅出站点）一个槽也不留；`At(d)` 要 d+1 个；
        // `Unsupported`（浮点/复数/向量）退回旧上界 `(max_expr_depth+1).max(2)`。
        // `DCC_FRAME_TEMP_ZERO=0` 是回退臂：`NoSite` 仍保留 1 槽地板（旧行为）。
        let temp_slots = match spill_depth {
            SpillDepth::NoSite => {
                if temp_zero_enabled() {
                    0
                } else {
                    1
                }
            },
            SpillDepth::At(d) => d as i32 + 1,
            SpillDepth::Unsupported => (self.max_expr_depth as i32 + 1).max(2),
        };
        self.temp_slots = temp_slots;
        // 帧头里 callee-saved 保存槽的个数 = 计划位图的 popcount。
        // 它是帧几何的一个输入（`hdr_of(temp_slots, cs_slots, top_cell)`），所以必须在
        // 第一处形参偏移计算之前就定下 —— 而计划本身在 `compile_func` 入口由
        // `compute_callee_plan` 写完（homes/局部声明的家/asm 固定约束）。
        let cs_slots = self.callee_plan.count_ones() as i64;
        // 帧顶那一格只有栈金丝雀与跳表基址两个主人。两者都不存在的函数
        // （内核 16KB 栈上占多数）不再为它付 8B —— 启动路径实测溢出缺口只有 24–56B。
        let top_cell = self.frame_top_cell();
        // sret/物化槽最大同时存活字节水位 (与运行时分配器同口径静态扫描)
        let mut sret_need: i64 = f
            .body
            .as_ref()
            .map_or(0, |b| Self::max_sret_bytes(&b.items));
        // D(options-urls): 聚合按值返回时, 返回语句会把返回值物化到一个 sret 槽
        // (stmt.rs:564/593 的 `materialize_value_slot`, 槽尺寸 = `ty.size().max(16)`
        // 向上取整到 16B, 见 aggregate.rs:525), 而 `max_sret_bytes` 只遍历**表达式
        // 子树**、看不到返回级别的物料化 ⇒ `sret_need` 偏小 ⇒ 发射期 E1128。
        // 典型触发: options-urls 的 `cpp_substring_ranges_get_range_iK` 一句
        // `return m_ranges[idx];` 返回 8 字节 `source_range`, 却被静态扫描算成 0,
        // 帧没给 sret 区留高度, 第一个 16B 槽即穿帧底。与「宁可多留 16B 也不能少留」
        // 的纪律一致, 这里在**函数级**补这一笔: 任一 size>0 的聚合按值返回的 TU 都
        // 多留一个槽 (直接 `return 局部变量;` 走 var_offset 直载、不物料化的情况会
        // 多预留 16B, 无害 —— 少预留才会 E1128)。
        // 返回类型还要覆盖 **ABI 本身走 sret** 的那些 (整数内型 `_Complex` 被
        // `abi_classes` force 成 Memory 类): 它们的返回转换 (`gen_complex_return` →
        // `materialize_value_slot`) 会在 sret 区分配 16B 槽, 而 `max_sret_bytes`
        // 同样看不到返回级物料化。漏这一笔时帧不够高, 第一个槽直接压在
        // `sret_ptr_off` 上 —— 保存的隐藏指针被分量值覆盖, 返回时按那个值写内存
        // (`_Complex float` → `_Complex int` 的返回函数 rc=139)。
        // (`_Complex float` → `_Complex int` 的返回函数 rc=139)。上游同一笔取证是
        // `_Complex double int_to_cd(int n){ return n; }` 返回 0+0i：`SpillDepth::NoSite`
        // 收走 temp 槽余量后，这份物化槽会落进帧底复数带，被
        // `finish_complex_assign_value` 的 slot→band 拷贝覆盖实部。
        if f.ret_ty.size() > 0
            && (matches!(
                f.ret_ty,
                Type::Struct(..)
                    | Type::Union(..)
                    | Type::Array(..)
                    | Type::Complex(_)
                    | Type::Imaginary(_)
            ) || Self::needs_memory_return(&f.ret_ty))
        {
            sret_need += Self::sret_slot_bytes(f.ret_ty.size().max(16) as i64);
        }
        // 复数形参的实参转换格同理：`max_sret_bytes` 只看表达式树，而形参类型住在
        // `func_param_types` 里（判据与宽度口径见 `cx_param_arg_slots`）。
        if let Some(body) = &f.body {
            sret_need += Self::cx_param_arg_slots(body, &self.func_param_types);
        }
        // KASAN 红区: 每个局部变量后追加 32 字节 (4 个 8 字节槽位)
        let kasan_rz_slots: i32 = if self.kasan { 4 } else { 0 };
        // Static 局部变量: 已由分析 pass 预注册到 data/bss,
        // 此处仅需计算 real_global_names (排除 static local 的 mangled 名)
        // (mangled 名以 ".Lsl" 开头, 不会与 C 标识符冲突)
        self.real_global_names = self
            .globals_raw
            .keys()
            .filter(|k| !k.starts_with(".Lsl"))
            .cloned()
            .collect();
        // VLA 形参: (名字, 维度表达式, 元素大小)。`char a[2][++N]`
        // 已退化为 Ptr(Array(Char, Var(++N))), 维度表达式保留但需在
        // 序言求值 (C11 6.9.1p10: 每次调用求值, 副作用生效)
        let mut vla_param_dims: Vec<(String, Expr, usize)> = Vec::new();
        // 一维 VLA 形参被丢弃的最外层维度表达式 (Param::vla_dim):
        // 仅需在入口求值副作用, 不影响类型语义 (C11 6.9.1p10)
        let mut param_dim_effects: Vec<Expr> = Vec::new();
        // spill band 的尺寸：由 `pre_register_vars` 在同一个逐声明循环里
        // 从**已交付的家**（`VarDecl::home == Spill(slot)`）数出来，而不是另开一份分配或扫描。
        // 起 Spill 家**不再**同时占一个变量槽（`ScopedVarAlloc::alloc_one` 走同一道
        // `home_skips_frame_slot`），于是「带是解算输入，不是事后发明」真正兑现成
        // 「一个溢出对象只付一份帧」；`DCC_FRAME_SPILL_SKIP=0` 回到旧的 double-charge。
        let mut spill_slots: i64 = 0;
        // 内存返回（sret）：隐藏第一参数 rdi 指向调用方缓冲区。两个分支的帧规划都要
        // 知道它 —— 它在帧底住一格（`FramePlan::sret_ptr_slot`），不登记就会被
        // 晚分配带 / sret 物化区的底格覆盖。
        let func_has_sret = Self::needs_memory_return(&f.ret_ty);
        if f.name.name != "main" || self.relocatable {
            // 先预注册函数体中的局部变量（见 `pre_register_locals`：两个帧规划分支共用）。
            self.pre_register_locals(
                f,
                temp_slots,
                cs_slots,
                top_cell,
                kasan_rz_slots,
                &mut spill_slots,
            );
            // 参数必须落在已占用的变量区下方。占用量只准问分配器自己维护的游标
            // `var_map_total_slots`：它在 `pre_register_vars` 的同一循环里递增，已经含
            // 过对齐锚点格、逐变量对齐补齐与 KASAN 红区。以前这里是把 var_map 里的类型
            // 用 `var_alloc_slots` 重加一遍，那份「按类型重算」看不见对齐圆整吃掉的字节：
            // 一个 128 字节对齐的局部向量会让游标多走 56B，而重算值不知道，于是第一个
            // 参数落到该变量的中间，两者共用同一段栈。实测
            // gcc-torture `pr126405-3.c`（128 字节向量形参 + `v16di old = p; p = g0;`）
            // 因此把 `old` 一起清成 100，读回 0/200 而 gcc 读回 1..16。
            // limits-fndefn.c 的 100,000 参数场景仍是 O(1)，不会退回遍历。
            let mut param_used_total: i64 = self.var_map_total_slots.saturating_mul(8);
            // 注册参数到 var_map (偏移公式自动避开已注册的局部变量)
            // 记录命名参数数量 (va_start 需要)
            self.variadic_named_params =
                f.params.iter().filter(|p| p.name.is_some()).count() as i32;
            self.variadic_named_gp = 0;
            self.variadic_named_fp = 0;
            // 内存返回 (sret) — 隐藏第一参数 rdi 指向调用方缓冲区.
            // 真实参数从 rsi (gp_idx=1) 开始. sret 指针保存在帧底部专用槽
            // (帧建立后计算偏移), 避免与 alloc_sret_slot 的嵌套调用临时缓冲冲突.
            let has_sret = func_has_sret;
            if has_sret {
                self.variadic_named_gp = 1;
            }
            let mut param_stores: Vec<(u8, i64)> = Vec::new(); // (gp reg, offset)
                                                               // 形参有 callee-saved 家时，入站值直接搬进那个号而不是存槽。
                                                               // 只出现在 `DCC_HOME_PARAMS=1` 且该形参确实拿到家时；默认表为空。
                                                               // (入站号, 家号, 声明宽度)。**必须带宽度**：入站寄存器只有低 32 位
                                                               // 有效（SysV 对窄于 64 位的整型实参不规定高位），而家寄存器的读出侧
                                                               // 约定是「低位有效、高位为 0」（见 `mov_reg_extend`）。裸 64 位 `mov`
                                                               // 把调用方留在高位的垃圾一起搬进家，`(long long)unsigned_int` 之类
                                                               // 的加宽就读到 0xFFFFFFFFFFFFFFFF（execute/20230802-1.c 的 bar/baz）。
            let mut param_home_moves: Vec<(u8, u8, usize)> = Vec::new(); // (入站号, 家号, 宽度)
                                                                         // (xmm reg, offset, ty, wide128): wide128=true 表示该 Sse chunk
                                                                         // 与紧随的 SseUp 共用同一 xmm, 一次性保存完整 16 字节。
            let mut xmm_param_stores: Vec<(u8, i64, Type, bool)> = Vec::new();
            // (栈上字节偏移, var offset)。SysV 栈参数按类型对齐:
            // long double / __int128 / 16 字节对齐聚合体须落在 16 的
            // 倍数上, 否则 callee 读取位置与 caller 布局错位 (pr44942)。
            let mut stack_param_stores: Vec<(i64, i64)> = Vec::new();
            // 栈传参**且**有寄存器家的具名形参：(入站栈偏移, 家号)。
            //
            // 为什么需要单列一张表而不是塞进 `param_home_moves`：那张表的语义是
            // 「入站号 → 家号」的两寄存器 `mov`，而这里的入站值在**调用方的栈**上
            // （`16 + stack_arg_off`）。
            //
            // 漏掉这一类就是一个静默错值：分配器给形参发家时只看类型与名字
            // （`home_param_names`），不看 ABI 位置，所以第 7 个及以后的整型/指针
            // 形参照样会拿到 callee-saved 号；而本分支只把入站值存进帧槽，
            // 家号从头到尾**没人写**，函数体却按家去读 —— 读到的是调用者那份
            // `%rbx/%r12/...`。实测 sqlite3.c 的 `sqlite3SrcListAppendFromTerm`
            // （7 个形参，`pOnUsing` 走栈）在 `DCC_HOME_PARAMS=1` 下就是这条：
            // 序言 `mov %r12,-0x10(%r13)` 之后没有任何一条写 %r12，而
            // `if(!p && pOnUsing!=0 && (pOnUsing->pOn||pOnUsing->pUsing))` 直接从
            // %r12 读 —— 首个 INSERT 就 SIGSEGV。
            // (入站栈偏移, 家号, 声明宽度)：栈槽同理，调用方只写声明宽度的
            // 低若干字节，64 位读会把高位的调用方栈垃圾带进家号。
            let mut stack_param_home_moves: Vec<(i64, u8, usize)> = Vec::new();
            // 栈传的具名 `long double` 形参单独登记：它们不能逐字搬运，
            // 必须在入口处把 SysV 的 80-bit 编码降级成 dcc 内部表示（见消费端）。
            let mut ld_param_stores: Vec<(i64, i64)> = Vec::new();
            // `_Complex long double` 具名形参: (入站 real 偏移, 局部 real 偏移)。
            // imag 紧随各自 real +16。入口处用 fldt/fstpt 逐分量拷贝。
            let mut cld_param_stores: Vec<(i64, i64)> = Vec::new();
            // VM 聚合形参的 stride 槽（运行时恒 0）：入口处清零。
            let mut vm_param_zero_slots: Vec<i64> = Vec::new();
            let mut gp_idx = if has_sret { 1 } else { 0 };
            let mut fp_idx = 0usize;
            let mut stack_arg_off: i64 = 0;
            for p in f.params.iter() {
                let nm_opt = p.name.as_ref();
                // VLA 形参检测: 记录维度表达式, 序言中求值并存 stride 槽
                if let Some(nm) = nm_opt {
                    if let Type::Ptr(q) = &p.ty {
                        if let Type::Array(elem, ArraySize::Var(se)) = &q.base {
                            vla_param_dims.push((
                                nm.name.to_string(),
                                (**se).clone(),
                                elem.base.size(),
                            ));
                        }
                    }
                    if let Some(se) = &p.vla_dim {
                        param_dim_effects.push((**se).clone());
                    }
                }
                // __int128 / 聚合体按 8 字节块占用 GP 寄存器或栈槽
                // 所有 struct/union/array 均走聚合路径, 确保 SSE 类
                // 小结构体 (<=8B) 也能正确从 XMM 寄存器接收.
                //
                // 关键: gp_idx / fp_idx / stack_arg_off / param_used_total
                // 必须在有/无名字参数上**一致推进**, 因为 SysV ABI 的
                // 寄存器分配不看参数是否有名字 — 无名字参数 (如原型
                // `f(uint32_t, int32_t *r)`) 也要占 rdi, 后续有名字参数
                // 才会落到正确的寄存器 (rsi). 之前这些推进逻辑全部包
                // 在 `if let Some(nm)` 里, 导致 pr103209 / simple7 中
                // 有名字参数被错误地分配到前一个无名字参数应占据的寄
                // 存器, 栈槽里是垃圾值.
                let is_agg_param = matches!(&p.ty, Type::Int128 | Type::UInt128 | Type::Complex(_))
                    || matches!(
                        &p.ty,
                        Type::Struct(_, _, _, _, _)
                            | Type::Union(_, _, _, _, _)
                            | Type::Array(_, ArraySize::Const(_))
                            | Type::Atomic(_)
                            | Type::Vector(_, _)
                    );
                // complex LD 具名形参: 整体走内存, 两个 16 字节栈槽。
                // 与 caller emit_sysv_call 的规划保持一致, 不能进通用聚合
                // 8 字节 chunk 路径 (会破坏 tbyte)。
                let is_cld_param = matches!(&p.ty, Type::Complex(inner)
                    if matches!(&inner.base, Type::LongDouble));
                // VM 聚合形参（含 VLA 成员的 struct/union）：大小是运行时值，
                // 不能按静态 eightbyte 拆分。与 caller 约定交付 (副本地址,
                // 大小) 两个整数槽（call.rs 的 VM 分支）；形参按 VLA 元数据
                // 三元组绑定：[off]=调用方副本地址, [off+8]=stride(0),
                // [off+16]=声明时大小。成员访问/聚合拷贝/`sizeof` 全走
                // 现有 VM 局部路径，被调方不再需要重算边界表达式。
                let is_vm_param = Self::type_has_vla(&p.ty)
                    && matches!(&p.ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _));
                if is_vm_param {
                    let used_before = param_used_total;
                    param_used_total += 24;
                    let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                    let off = -(used_before + hdr) - 16;
                    if let Some(nm) = nm_opt {
                        self.var_map
                            .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                        self.vla_offsets.insert(nm.name.to_string(), off);
                        vm_param_zero_slots.push(off + 8);
                    }
                    for k in 0..2 {
                        let dst = off + k as i64 * 16;
                        if gp_idx < 6 {
                            let reg = arg_regs[gp_idx];
                            gp_idx += 1;
                            if nm_opt.is_some() {
                                param_stores.push((reg, dst));
                                self.variadic_named_gp += 1;
                            }
                        } else {
                            let my_stack_off = stack_arg_off;
                            stack_arg_off += 8;
                            if nm_opt.is_some() {
                                stack_param_stores.push((my_stack_off, dst));
                                self.variadic_named_gp += 1;
                            }
                        }
                    }
                } else if is_cld_param {
                    let used_before = param_used_total;
                    param_used_total += 32;
                    let aligned = (stack_arg_off + 15) & !15;
                    stack_arg_off = aligned + 32;
                    if let Some(nm) = nm_opt {
                        let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                        // 32 字节 (real@off, imag@off+16) 在帧槽中占 4 个
                        // 8 字节槽。局部槽公式与标量 LD (16B→-(SIZE-8)=-8)
                        // 及通用聚合 base=-(u+hdr)-(chunks-1)*8 一致:
                        // SIZE=32 → -(32-8)=-24。误用 -16 会让 imag 槽顶 2
                        // 字节与相邻 GP 参数槽重叠 (tag qword 覆盖 imag
                        // 指数字节, complex LD 后随的指针/整数参数被踩坏)。
                        let off = -(used_before + hdr) - 24;
                        self.var_map
                            .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                        cld_param_stores.push((aligned, off));
                    }
                } else if is_agg_param {
                    let classes = Self::abi_classes(&p.ty);
                    let chunks = p.ty.size().div_ceil(8);
                    let need_gp = classes.iter().filter(|c| **c == AbiClass::Integer).count();
                    // SseUp 是前一个 Sse 所在 xmm 高 64 位的延续, 不单独占用
                    // 寄存器, 故寄存器计数只数 Sse (SysV ABI 3.2.3)。
                    let need_fp = classes.iter().filter(|c| **c == AbiClass::Sse).count();
                    let agg_align = (p.ty.align() as i64).max(8);
                    let used_before = param_used_total;
                    param_used_total += (p.ty.size().div_ceil(8) * 8) as i64;
                    // SysV ABI: 聚合参数可以部分通过寄存器、部分通过栈传递。
                    // 例如 _Complex double 在只有 1 个 XMM 可用时，实部用寄存器，
                    // 虚部通过栈传递。必须逐个 chunk 处理，不能整体判断。
                    let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                    let base_off = -(used_before + hdr) - (chunks as i64 - 1) * 8;
                    if let Some(nm) = nm_opt {
                        self.var_map
                            .insert(nm.name.to_string().into(), (base_off, p.ty.clone()));
                    }
                    let mut local_gp = gp_idx;
                    let mut local_fp = fp_idx;
                    // SysV 3.5.1 all-or-nothing: 任一 eightbyte 放不进剩余寄存器,
                    // 整个对象一次性走 overflow 区。必须与 caller `emit_sysv_call`
                    // 共用同一真源 (aggregate_forces_memory), 否则两侧对同一聚合
                    // 得出不同的拆分方案: caller 整体入栈、callee 却按"低半进
                    // r9 + 高半进栈"取参, 被调方读到的低半是垃圾。
                    let force_mem_agg =
                        Self::aggregate_forces_memory(&classes, 6 - local_gp, 8 - local_fp);
                    // 上一个 Sse chunk 的位置, SseUp 复用之 (同一 xmm 的高半)。
                    // Some((reg, off)): 在寄存器; Some((None, off)): 在栈。
                    let mut prev_sse: Option<(Option<u8>, i64)> = None;
                    for c in 0..chunks {
                        let raw_cls = classes.get(c).copied().unwrap_or(AbiClass::Memory);
                        // 整体走内存时把首 chunk 的分类改写成 Memory, 由下方
                        // Memory 分支一次性排好 chunks 个 overflow 槽并 break。
                        let cls = if force_mem_agg { AbiClass::Memory } else { raw_cls };
                        let chunk_off = base_off + c as i64 * 8;
                        match cls {
                            AbiClass::Integer => {
                                if local_gp < 6 {
                                    // 通过 GP 寄存器传递
                                    if nm_opt.is_some() {
                                        param_stores.push((arg_regs[local_gp], chunk_off));
                                        self.variadic_named_gp += 1;
                                    }
                                    local_gp += 1;
                                } else {
                                    // GP 寄存器不足，通过栈传递
                                    let aligned =
                                        (stack_arg_off + agg_align - 1) & !(agg_align - 1);
                                    stack_arg_off = aligned + 8;
                                    if nm_opt.is_some() {
                                        stack_param_stores.push((aligned, chunk_off));
                                        self.variadic_named_gp += 1;
                                    }
                                }
                            },
                            AbiClass::Sse => {
                                // 下一 chunk 是否为 SseUp: 若是, 本 Sse 与它共用
                                // 同一 xmm, 标记 wide128 一次性保存 16 字节。
                                let next_up = classes.get(c + 1).copied() == Some(AbiClass::SseUp);
                                if local_fp < 8 {
                                    // 通过 XMM 寄存器传递。仅当类型真正占满
                                    // 16 字节 (而非 16B 对齐但只含 8B double
                                    // aligned_d) 时, 才与 SseUp 合并做一次
                                    // 128 位保存, 否则高半是相邻栈槽, 会被覆盖。
                                    let wide128 = next_up && p.ty.size() == 16;
                                    if nm_opt.is_some() {
                                        xmm_param_stores.push((
                                            local_fp as u8,
                                            chunk_off,
                                            p.ty.clone(),
                                            wide128,
                                        ));
                                        self.variadic_named_fp += 1;
                                    }
                                    prev_sse = Some((Some(local_fp as u8), chunk_off));
                                    local_fp += 1;
                                } else {
                                    // XMM 寄存器不足，通过栈传递
                                    let aligned =
                                        (stack_arg_off + agg_align - 1) & !(agg_align - 1);
                                    stack_arg_off = aligned + 8;
                                    if nm_opt.is_some() {
                                        stack_param_stores.push((aligned, chunk_off));
                                        self.variadic_named_fp += 1;
                                    }
                                    prev_sse = Some((None, aligned));
                                }
                            },
                            AbiClass::SseUp => {
                                // SseUp 不占新寄存器: 它复用前一个 Sse 的同一
                                // xmm 的高 64 位。寄存器情形已由 Sse 以 wide128
                                // 一次性 movups 保存, 这里不再推进 fp、不发 store;
                                // 仅当 Sse 落在栈上时, 高 8 字节位于相邻栈槽。
                                match prev_sse {
                                    Some((Some(_), _)) => {
                                        // 寄存器: 无需额外动作 (wide128 已覆盖)
                                    },
                                    Some((None, prev_aligned)) => {
                                        if nm_opt.is_some() {
                                            stack_param_stores.push((prev_aligned + 8, chunk_off));
                                        }
                                        stack_arg_off = prev_aligned + 16;
                                    },
                                    None => {},
                                }
                                // 计数需要与 caller 一致: SseUp 不增加已用 xmm。
                            },
                            AbiClass::Memory
                            | AbiClass::X87
                            | AbiClass::X87Up
                            | AbiClass::ComplexX87 => {
                                // 强制内存类：整个参数通过栈传递
                                let aligned = (stack_arg_off + agg_align - 1) & !(agg_align - 1);
                                stack_arg_off = aligned + chunks as i64 * 8;
                                if nm_opt.is_some() {
                                    for i in 0..chunks {
                                        let off = base_off + i as i64 * 8;
                                        stack_param_stores.push((aligned + i as i64 * 8, off));
                                    }
                                    self.variadic_named_gp += need_gp as i32;
                                    self.variadic_named_fp += need_fp as i32;
                                }
                                break; // 所有 chunks 都已处理
                            },
                            AbiClass::NoClass => unreachable!(),
                        }
                    }
                    // 更新全局索引
                    gp_idx = local_gp;
                    fp_idx = local_fp;
                } else if matches!(&p.ty, Type::LongDouble) && self.target.sse {
                    let used_before = param_used_total;
                    param_used_total += 16;
                    let aligned = (stack_arg_off + 15) & !15;
                    stack_arg_off = aligned + 16;
                    if let Some(nm) = nm_opt {
                        let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                        let off = -(used_before + hdr) - 8;
                        self.var_map
                            .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                        // 不走逐字 8+8 搬运：改由 ld_param_stores 在入口降级。
                        ld_param_stores.push((aligned, off));
                    }
                } else if matches!(&p.ty, Type::Float128) && self.target.sse {
                    // binary128 标量：占 16 字节栈槽但只消耗**一个** XMM 寄存器
                    // （`[Sse, SseUp]`，SseUp 是前一 SSE 的高半）。gcc -O0 实测
                    // `f(__float128 a, __float128 b)` 装 a→xmm0、b→xmm1。
                    //
                    // 帧槽必须**下移 8 字节**：标量槽公式 `off = -(used_before+hdr)`
                    // 让槽从 `off` 往上长 `size` 字节，而 16 字节的槽若不额外下移，
                    // 就会与前一个参数的 8 字节槽重叠 —— 前者的 `mov %rdi,off` 会
                    // 盖掉 binary128 的高 8 字节，callee 读回的是半截值
                    // （实测 `void d(const char*, __float128)` 直接段错误：
                    //  `n` 的槽尾被 v 的高半覆盖，`printf("%s", n)` 拿到垃圾指针）。
                    // 16 字节聚合体走的是同一个约定（见上面的
                    // `base_off = -(used_before+hdr) - (chunks-1)*8`）。
                    let used_before = param_used_total;
                    param_used_total += 16;
                    if fp_idx < 8 {
                        let saved_fp = fp_idx;
                        fp_idx += 1;
                        if let Some(nm) = nm_opt {
                            let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                            let off = -(used_before + hdr) - 8;
                            self.var_map
                                .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                            // wide128=true ⇒ 入口用 movups 保存完整 16 字节。
                            xmm_param_stores.push((saved_fp as u8, off, p.ty.clone(), true));
                            self.variadic_named_fp += 1;
                        }
                    } else {
                        // XMM 耗尽：按 16 字节对齐走栈，分两个 8 字节搬运。
                        let aligned = (stack_arg_off + 15) & !15;
                        stack_arg_off = aligned + 16;
                        if let Some(nm) = nm_opt {
                            let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                            let off = -(used_before + hdr) - 8;
                            self.var_map
                                .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                            stack_param_stores.push((aligned, off));
                            stack_param_stores.push((aligned + 8, off + 8));
                            self.variadic_named_fp += 1;
                        }
                    }
                } else if matches!(&p.ty, Type::Float | Type::Double) && self.target.sse {
                    let used_before = param_used_total;
                    param_used_total += 8;
                    if fp_idx < 8 {
                        let saved_fp = fp_idx;
                        fp_idx += 1;
                        if let Some(nm) = nm_opt {
                            let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                            let off = -(used_before + hdr);
                            self.var_map
                                .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                            xmm_param_stores.push((saved_fp as u8, off, p.ty.clone(), false));
                            self.variadic_named_fp += 1;
                        }
                    } else {
                        let my_stack_off = stack_arg_off;
                        stack_arg_off += 8;
                        if let Some(nm) = nm_opt {
                            let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                            let off = -(used_before + hdr);
                            self.var_map
                                .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                            stack_param_stores.push((my_stack_off, off));
                            self.variadic_named_fp += 1;
                        }
                    }
                } else if gp_idx < 6 {
                    let used_before = param_used_total;
                    let reg = arg_regs[gp_idx];
                    param_used_total += 8;
                    gp_idx += 1;
                    if let Some(nm) = nm_opt {
                        let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                        let off = -(used_before + hdr);
                        self.var_map
                            .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                        // 家有号 ⇒ 入站值直接搬到家号，不写帧槽。两边都是 GP 号且
                        // 家限定在 callee-saved（与入站号不相交），所以这里不可能出现
                        // 「后面的形参从已被覆写的入站号里读」那种顺移错误。
                        match self.homes.get(nm.name.as_str()).map(|(l, _)| *l) {
                            Some(crate::location::Location::Reg(rid))
                                if rid.bank == crate::location::RegBank::Gp && rid.n != reg =>
                            {
                                param_home_moves.push((reg, rid.n, p.ty.size()));
                            },
                            // 家恰好就是入站号（参数位置与家重合）：什么都不用发。
                            Some(crate::location::Location::Reg(rid))
                                if rid.bank == crate::location::RegBank::Gp => {},
                            _ => param_stores.push((reg, off)),
                        }
                        self.variadic_named_gp += 1;
                    }
                } else {
                    let used_before = param_used_total;
                    param_used_total += 8;
                    let my_stack_off = stack_arg_off;
                    stack_arg_off += 8;
                    if let Some(nm) = nm_opt {
                        let hdr = LayoutMap::hdr_of(temp_slots as i64, cs_slots, top_cell);
                        let off = -(used_before + hdr);
                        self.var_map
                            .insert(nm.name.to_string().into(), (off, p.ty.clone()));
                        // 与上文寄存器传参那一支同一条判据：有 GP 家就搬进家，
                        // 否则落帧槽。家限定在 callee-saved，与入站号不相交。
                        match self.homes.get(nm.name.as_str()).map(|(l, _)| *l) {
                            Some(crate::location::Location::Reg(rid))
                                if rid.bank == crate::location::RegBank::Gp =>
                            {
                                stack_param_home_moves.push((my_stack_off, rid.n, p.ty.size()));
                            },
                            _ => stack_param_stores.push((my_stack_off, off)),
                        }
                        self.variadic_named_gp += 1;
                    }
                }
            }
            // 记录栈传参数量 (va_start overflow_arg_area 需要):
            // overflow_arg_area 指向最后一个命名栈参数之后,
            // 与 caller 的对齐布局一致
            self.variadic_overflow_offset = 16 + stack_arg_off;
            // 将参数占用的栈空间计入 var_map_total_slots,
            // 使后续 register_var 运行时分配 (如 compound literal 临时变量)
            // 不会与参数栈槽重叠 (根因: compound lit temp 分配到参数 s 的
            // 栈位导致 pr114207.c 等测试 segfault/abort)
            //
            // 赋值而不是累加：`param_used_total` 的初值就是
            // `var_map_total_slots * 8`（局部变量区已占字节），每个形参再往上加 ——
            // 它本身就是「局部 + 形参」的**总数**。以前写成
            // `var_map_total_slots += param_used_total / 8`，于是局部变量被数了两遍，
            // 变量区大约翻倍：实测 `__schedule` 的 37 槽局部 + 1 个形参被算成 76 槽
            // （608 B，而帧里真正用到的只有 296 B）。
            let param_slots = param_used_total / 8;
            self.var_map_total_slots = param_slots;
            if std::env::var_os("DCC_SLOT_HOME").is_some() {
                eprintln!(
                    "PARAM-SLOTS {} param_used={} assigned={}",
                    f.name.name, param_used_total, param_slots
                );
            }
            // 过对齐帧: 仅当「非变参 + 无栈传参」才真把 %r13 动态对齐下来.
            // 栈传参走 [r13+16] 寻址 (帧顶之上), r13 一下移就会错位, 故这类
            // 函数退回不对齐 (过对齐局部退化为现状, 不引入新错误).
            let over_align_ok = self.cur_func_over_align > 0
                && stack_param_stores.is_empty()
                && ld_param_stores.is_empty()
                && cld_param_stores.is_empty();
            let sc_slot: i64 = if f.is_nested { 8 } else { 0 }; // 嵌套函数需要静态链槽位
                                                                // honest reservation：有多少直接嵌套函数就需要多少个 32B trampoline。
                                                                // 之前固定 256B 意味着无嵌套函数每帧白开 256B；现在从「全函数统一」
                                                                // 变成「按 body.items 里直接嵌套函数个数 × 32B」。
            let p3_nested_count: i64 = f.body.as_ref().map_or(0, |body| {
                let mut collected: Vec<crate::ast::FuncDecl> = Vec::new();
                Self::collect_direct_nested_funcs(&body.items, &mut collected);
                collected.len() as i64
            });
            let tramp_reserve: i64 = p3_nested_count.saturating_mul(32);
            let va_slots: i64 = if f.is_variadic {
                if self.target.sse {
                    48 + 128
                } else {
                    48
                }
            } else {
                0
            };
            // 帧规划 + 解算 + 序言里与分支无关的那一段发射（与 `main`/无参分支
            // 共用 `plan_and_emit_frame`；两个分支只在上面那四个输入上不同）。
            self.plan_and_emit_frame(
                f,
                temp_slots,
                cs_slots,
                top_cell,
                sret_need,
                func_has_sret,
                spill_slots,
                va_slots,
                sc_slot,
                tramp_reserve,
                over_align_ok,
            );
            if std::env::var_os("DCC_SLOT_HOME").is_some() {
                eprintln!(
                    "VARBYTES {} slots={} param_used={} params={}",
                    f.name.name,
                    self.var_map_total_slots,
                    param_used_total,
                    f.params.len()
                );
            }
            // 被调用者保存寄存器: 只保存**计划里有的**号（按需化）。
            //
            // 旧口径无条件发 4 条、函数体发完后再把没用到的改 nop，而帧槽恒占 32B ——
            // 内核 trace 上 119 帧平均只真用 1.11 个号，白付的槽直接吃任务栈余量。
            // 现在帧头的槽数 = plan 的 popcount，第 j 个被规划的号落在 -(16+8j)；
            // 发射顺序仍是 rbx/r12/r14/r15（位序即产物，换序就是换产物）。
            //
            // 补丁点只在**真发了字节**时登记：`emit_insn` 可能因块内等价事实而整条
            // 不发，而 `patch_callee_saves` 是按「起点 + 4 字节」写 nop 的，
            // 一条没发的指令留下一个陈旧起点就会把后面 4 字节（可能是 `mov %r13,%rsp`
            // 前半）涂成 nop —— 实测症状是尾声只剩 `pop %rbp; ret`，SIGSEGV。
            let mut cs_j: i64 = 0;
            for (bit, reg, name) in [
                (0x01u8, 3u8, "rbx"),
                (0x02, 12, "r12"),
                (0x04, 14, "r14"),
                (0x08, 15, "r15"),
            ] {
                if self.callee_plan & bit == 0 {
                    continue;
                }
                let off = self.frame_layout.cs_save_slot(cs_j) as i32;
                Self::emit_callee_save_site(
                    self,
                    bit,
                    Insn::mov_rm_mem(
                        false,
                        crate::codegen::shared::asm_operand::Width::B64,
                        reg,
                        13,
                        off,
                    )
                    .with_gas(format!("mov %{name}, {off}(%r13)")),
                );
                cs_j += 1;
            }
            // 跳表基址常驻 `%rbp`：先把调用者的 `%rbp` 存进帧顶那一格，
            // 再把表地址取一次。存槽与金丝雀共用 `%r13-8`，两者由
            // `decide_disptab_base_reg` 的互斥判据分开，所以下面必须先问「帧里放得下吗」
            // ——放不下就整体退出（把字段清成 None），发射站点与尾声都跟着回到原形状。
            //
            // 不在 `patch_callee_saves` 的位图里：那四条是「可能本函数根本不用」的号，
            // 而这一条用不用在序言这一刻已经确定（AST 扫描完），不需要回填。
            if self.disptab_base_reg_sym.is_some() {
                if !self.frame_layout.canary_fits() {
                    self.disptab_base_reg_sym = None;
                } else {
                    let sym = self.disptab_base_reg_sym.clone().unwrap();
                    self.emit_insn(
                        &Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            5,
                            13,
                            -8,
                        )
                        .with_gas("mov %rbp, -8(%r13)".to_string()),
                    );
                    // lea <表>(%rip), %rbp：与 `emit_global_addr` 同一条重定位通道
                    // （传入的已是 mangled 名，它内部的 `resolve_global_key` 对原名字是恒等）。
                    self.emit_global_addr(5, &sym);
                }
            }
            // 变参 reg save area 放在 frame 底部 (紧贴 rsp 之后).
            // 帧布局 (自下而上, ):
            //   r13+0 saved r13 / r13+8 ret addr
            //   r13-8 canary / 跳表基址槽
            //   r13-16..-(16+8*cs) callee-saved 保存区 (仅计划内的号, 紧凑编号)
            //   往下 temp_slots 个 binop 槽 (槽 d 在 -(16+8*cs+8*d))
            //   再往下 var_bytes 变量区（帧头 hdr = 16 + 8*cs + temp_slots*8；
            //   `+16` 的第二个 8 就是变量区第一槽，可参见 `LayoutMap::hdr_of`）
            //   r13-frame_size..r13-frame_size+cx_band 复数 rvalue 物化带 (见 CX_FRAME_BAND)
            //   r13-frame_size+cx_band..+cx_band+va_slots 变参 reg save area
            // 关键: save area 必须在变量下方, 否则 XMM 槽位会与
            //       变量 (尤其 for-init 的 i) 重叠, 导致变参读取
            //       错误返回循环变量值. 而 save area 下方还要留出复数物化带,
            //       否则复数内存对会写坏 GP 槽 1 (保存的 rsi), 使后续
            //       `va_arg` 从 gp_offset=8 读回复数位模式。
            self.variadic_reg_save_offset = self.frame_layout.variadic_reg_save_off;
            if f.is_variadic {
                for (i, reg) in arg_regs.iter().enumerate() {
                    self.store_stack(*reg, self.variadic_reg_save_offset + i as i64 * 8);
                }
                if self.target.sse {
                    for i in 0..8u8 {
                        self.store_xmm128_stack(
                            i,
                            self.variadic_reg_save_offset + 48 + i as i64 * 16,
                        );
                    }
                }
            }
            // 嵌套函数: 保存静态链. 调用方约定以 r10 传入父帧指针
            // (gen_call: mov r10, r13; trampoline: mov r10, r13), 序言必须
            // 保存同一寄存器. 注意不能用 rdx: rdx 是第 3 个整型参数寄存器,
            // 嵌套函数有 ≥3 个整型参数时静态链会覆盖第 3 个参数.
            if f.is_nested {
                self.static_chain_offset = self.frame_layout.static_chain_off;
                // mov [r13 + static_chain_offset], r10
                self.store_stack(10, self.static_chain_offset);
                // 登记本帧链槽偏移: 后代嵌套函数多层上溯静态链时逐帧使用
                std::sync::Arc::make_mut(&mut self.nested_chain_offsets)
                    .insert(self.current_func_name.clone(), self.static_chain_offset);
            }
            // ftrace: -pg inserts call mcount after prologue
            if matches!(self.target.ftrace_mode, crate::cli::FtraceMode::MCount) {
                self.call_label("mcount");
            }
            // 帧已建立 (r13 已设置), 现在存储参数到栈槽
            for (reg, off) in param_stores {
                self.store_stack(reg, off);
            }
            for off in vm_param_zero_slots {
                self.mov_imm(11, 0);
                self.store_stack(11, off);
            }
            // 入站值 → 家号。上面的 callee-saved 保存已经完成（序言开头），现在写
            // 它们不会丢任何东西；与存栏同一批次，不依赖顺序（号集不相交）。
            // 按声明宽度搬（窄于 8 字节用 32/16/8 位操作），把高位规范成 0。
            for (incoming, home, sz) in param_home_moves {
                if sz < 8 {
                    self.mov_reg_truncate(home, incoming, sz);
                } else {
                    self.mov(home, incoming);
                }
            }
            // 栈传参的家：入站值在 `16+off(%r13)`（调用方栈），直接读进家号。
            // 必须先于函数体、且在 callee-saved 保存之后（保存在上面已经发完）。
            for (arg_off, home, sz) in stack_param_home_moves {
                if sz < 8 {
                    self.load_stack_sized(home, 16 + arg_off, sz);
                } else {
                    self.load_stack(home, 16 + arg_off);
                }
            }
            for (xmm, off, ty, wide128) in xmm_param_stores {
                if matches!(ty, Type::Float) {
                    // K&R / 无原型函数: float 参数经默认提升后以 double 传入.
                    // callee 必须先将 xmm 中的 double 转为 float 再存储.
                    if f.is_old_style {
                        // cvtsd2ss xmmN, xmmN: double → float
                        // 两个 ModRM 字段都是同一个号 ⇒ xmm>=8 必须同时置 REX.R 与 REX.B。
                        // 旧写法先算 `let lo = xmm & 7` 再拿 `lo >= 8` 判扩张，而掩蔽后的
                        // 值永远 <8，于是 xmm 落在 8..15 时两个字段都编成了低 8 号
                        // （写的不是 %xmm8-15而是 %xmm0-7）。
                        self.emit_insn(&Insn::raw_bytes(&[0xF2]));
                        if xmm >= 8 {
                            self.emit_insn(&Insn::raw_bytes(&[0x45])); // REX.R+B，同一个号既在 reg 又在 r/m
                        }
                        self.emit_insn(&Insn::raw_bytes(&[
                            0x0F,
                            0x5A,
                            0xC0 | ((xmm & 7) << 3) | (xmm & 7),
                        ]));
                    }
                    self.store_xmm32_stack(xmm, off);
                } else if wide128 || (ty.size() == 16 && matches!(ty, Type::Vector(_, _))) {
                    // 128-bit vector 参数 (如 __int128 vector), 或聚合中
                    // [Sse, SseUp] 共用同一 xmm 的 16 字节 (如含向量字段的
                    // 结构体): 保存完整 16 字节。
                    self.store_xmm128_stack(xmm, off);
                } else {
                    self.store_xmm64_stack(xmm, off);
                }
            }
            for (arg_off, off) in ld_param_stores {
                // SysV AMD64 下 x87 **参数走内存** —— 每个具名
                // `long double` 占一个 16 字节栈槽，内容是调用方 `fstpt` 写出的
                // **真 80-bit 编码**（gcc callee 就是 `fldt 0x10(%rbp)` 读它）。
                //
                // 旧实现在此做 `fldt` → `fstp qword` → `movq $0, off+8` 的“入口
                // 降级一次”，目的是维持“局部槽低 8 字节 = f64 位型、高 8 字节 = 0”
                // 这个旧不变量。现在对象表示与 rvalue 值通道都已是真 80-bit，那次
                // 降级反而**把调用方送来的 64 位尾数舍回 53 位**（并且 `fstp qword`
                // 不写指数字节，配合槽高位清零会把值读成 0）。故改为槽→槽的
                // `fldt`/`fstpt` 直拷，不再有任何精度损失。
                let incoming = 16i64 + arg_off;
                // typed x87 fldt/fstpt via emit_x87_fld_at/fstp_at (base=r13).
                self.emit_x87_fld_at(13, incoming as i32, &Type::LongDouble);
                self.emit_x87_fstp_at(13, off as i32, &Type::LongDouble);
            }
            for (arg_off, off) in cld_param_stores {
                // complex LD: 两个 16 字节栈槽, 逐分量 fldt/fstpt 直拷
                // (real@arg_off→off, imag@arg_off+16→off+16), 无精度损失。
                for k in 0..2 {
                    let incoming = 16i64 + arg_off + k * 16;
                    let dst = off + k * 16;
                    self.emit_x87_fld_at(13, incoming as i32, &Type::LongDouble);
                    self.emit_x87_fstp_at(13, dst as i32, &Type::LongDouble);
                }
            }
            // 连续 chunk 的栈参数落位：逐 chunk 的 `load; store` 对 256KB 的
            // by-value 聚合参数是 65536 条指令（pr28982b 的 `bar`，目标文件
            // 696KB vs gcc 5.2KB）。把 (源, 目标) 同步递增的区间合并，>=128B
            // 用 `rep movsb` 整块搬运。源在 r13 上方（调用方栈）、目标在帧内，
            // 两者不可能重叠。
            {
                let mut i = 0usize;
                while i < stack_param_stores.len() {
                    let (a0, o0) = stack_param_stores[i];
                    let delta = a0 - o0;
                    let mut n = 1usize;
                    while i + n < stack_param_stores.len() {
                        let (a, o) = stack_param_stores[i + n];
                        let k = n as i64;
                        if a - o == delta && o == o0 + k * 8 {
                            n += 1;
                        } else {
                            break;
                        }
                    }
                    let bytes = n as i64 * 8;
                    if bytes >= 128 {
                        // rdi 可能还是尚未落位的 sret 指针（它在本段之后才保存），
                        // rcx/rsi 名义上是 caller-saved，但同批参数落位仍以
                        // 不改写任何入站寄存器为准。
                        for r in [1u8, 6, 7] {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                                    op: crate::codegen::x86_64::opcode::StackOp::Push,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        r,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            ));
                        }
                        self.mov_imm(1, bytes as i128);
                        self.emit_lea_r13(6, 16 + a0);
                        self.emit_lea_r13(7, o0);
                        self.emit_insn(&Insn::noarg(
                            crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                        ));
                        for r in [7u8, 6, 1] {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                                    op: crate::codegen::x86_64::opcode::StackOp::Pop,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        r,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            ));
                        }
                    } else {
                        for k in 0..n {
                            let (arg_off, off) = stack_param_stores[i + k];
                            self.load_stack(0, 16 + arg_off);
                            self.store_stack(0, off);
                        }
                    }
                    i += n;
                }
            }
            // 保存 sret 指针 (rdi) 到帧底部专用槽, 供返回时写回聚合结果
            if has_sret {
                // 位于变参保存区之上、向量临时区之下 (静态链同位置, 二者互斥)
                let sret_off = self.frame_layout.sret_ptr_off;
                self.store_stack(7, sret_off);
                self.current_sret_offset = Some(sret_off);
            }
        } else {
            // `main`/无参分支：局部预注册与帧规划都走与普通函数**同一份**实现
            // （`pre_register_locals` / `plan_and_emit_frame`），不再各抄一遍。
            // 该分支今天不**参与**变参 save area / 静态链 / trampoline 三个预留
            // （见 `abi/layout.rs` 文件头记的「不对称 1」），于是这三个输入传 0：
            // 不对称从「两份公式」变成「可见的输入」。位域 RMW 带 / cx 带 / 向量带
            // 同口径按需给，两个分支必须走同一套几何。
            self.pre_register_locals(
                f,
                temp_slots,
                cs_slots,
                top_cell,
                kasan_rz_slots,
                &mut spill_slots,
            );
            // `main`/无参分支无栈传参, 过对齐局部一旦存在就对齐帧基.
            self.plan_and_emit_frame(
                f,
                temp_slots,
                cs_slots,
                top_cell,
                sret_need,
                func_has_sret,
                spill_slots,
                0,
                0,
                0,
                self.cur_func_over_align > 0,
            );
        }
        // KSTACK_ERASE (`-fsanitize-coverage=stack-depth`): 帧已分配、rsp 正落在
        // 帧线上，此刻调 `__sanitizer_cov_stack_depth()` 记最低栈线。**必须晚于
        // 形参落位**：该函数在核心里带 `__no_caller_saved_registers`，gcc 据此保证
        // 不改写任何调用者保存寄存器；dcc 尚未实现该属性，被调方（kstack_erase.c
        // 由 dcc 编）仍按普通 ABI 使用 r8 等 —— 早调会把尚未落栈的第 5 个及以后的
        // 形参清成垃圾（实测 `bsearch` 的 cmp 指针变 0，`call *%r11` 撞 NULL）。
        // objtool 认得这个符号（check.c 的 KSTACK_ERASE 项）。阈值与 clang 同口径：
        // 只看帧大小。
        if let Some(min) = self.stack_depth_min {
            if self.frame_layout.frame_size >= min as i64 {
                self.call_label("__sanitizer_cov_stack_depth");
            }
        }
        // 帧规划到此结束 —— 「哪些局部的帧槽读写每一次都是可观察事件」
        // 可以定了。先记名字→槽数（预注册与晚分配共用同一张表），再把偏移已定的那批
        // 直接登记成帧槽屏障；晚分配的会在 `register_var` 定下偏移时自己补登记。
        // 必须在任何函数体指令发射**之前**完成：块内事实一旦建立就不能事后撤销。
        if let Some(body) = &f.body {
            Self::collect_volatile_locals(
                &body.items,
                &self.static_local_map,
                &f.name.name,
                &mut self.volatile_locals,
            );
            let planned: Vec<(String, i64)> = self
                .var_map
                .iter()
                .filter(|(n, _)| self.volatile_locals.contains_key(n.as_str()))
                .map(|(n, &(off, _))| (n.as_str().to_string(), off))
                .collect();
            for (n, off) in planned {
                self.note_volatile_var_slots(&n, off);
            }
            // 逃逸地址的槽同样要按**槽**登记（而不是按函数）：判据与 volatile 同源，
            // 但拦住的是「推迟存出」与「跨 call 存活」两件事。
            // 一个名字可能多次声明（遮蔽），每一个偏移都要登记。
            if !self.frame_guard.escaped_names.is_empty() {
                let hits: Vec<(i64, crate::ast::Type)> = self
                    .var_map
                    .iter()
                    .filter(|(n, _)| self.frame_guard.escaped_names.contains(n.as_str()))
                    .map(|(_, &(off, ref ty))| (off, ty.clone()))
                    .collect();
                for (off, ty) in hits {
                    let slots = Self::var_alloc_slots(&ty);
                    // 与 `note_volatile_var_slots` 同一条上限：枚举不完一个大对象时
                    // 不能慢慢插入（那是分钟级的编译时间），也不能只插一半（那就是
                    // 漏登记的逃逸槽 = 静默错值）。整体关掉本函数的家与跨调用分流才是保守方向。
                    if slots > crate::codegen::x86_64::instructions::VOLATILE_SLOT_CAP {
                        self.region_disable();
                        break;
                    }
                    for i in 0..slots.max(1) {
                        self.escaped_frames.insert(off.saturating_add(i * 8));
                    }
                }
            }
        }
        // VLA 形参维度求值: 序言尾 (非 main 路径两分支汇合点) 执行,
        // 此时帧已建立、参数槽与静态链槽均已写入。副作用 (++N 等) 每次
        // 调用生效 (C11 6.9.1p10); 行大小 = 维度表达式值 * 元素大小,
        // 存入形参指针槽前 off-8 的 stride 槽, 供 sizeof(a[i]) 与索引
        // 步长读取声明时绑定的行大小 (C11 6.2.4p7)。
        // 一维 VLA 形参维度副作用求值 (声明顺序, 先于 stride 求值:
        // 多维参数的内层维度表达式可能依赖外层维度副作用后的值)
        for se in &param_dim_effects {
            self.gen_expr(se, Self::EVAL_BASE);
        }
        for (pname, se, elem_sz) in &vla_param_dims {
            let off = self.var_offset(pname);
            self.gen_expr(se, Self::EVAL_BASE);
            if *elem_sz != 1 {
                self.imul_imm(0, *elem_sz as i128);
            }
            self.emit_store_rax_r13(off - 8);
        }
        // 预收集嵌套函数（编译体之前需要它们的声明列表拿 trampoline 槽）。
        // 唯一符号名已由 `compile_module` 的预扫描一次性定完（见
        // `elf::prescan_nested_names`）：这里**只查不分配**。旧形状在本函数里递增
        // 全局计数并改写三张表，并行下每个 worker 从同一份快照起号、回传又不存
        // 这些表 ⇒ 并行与串行符号名不同且嵌套函数符号整个失踪。
        let mut nested_decls: Vec<FuncDecl> = Vec::new();
        if let Some(body) = &f.body {
            Self::collect_direct_nested_funcs(&body.items, &mut nested_decls);
        }
        // 嵌套函数 trampoline 预分配 + 运行时写入 (在重命名之后):
        // 为全部直接嵌套函数预分配 trampoline 槽 (不仅是被取地址者):
        // 兄弟/后代嵌套函数的引用经静态链访问定义父帧中的 trampoline,
        // 编译后代时父帧序言已发射完毕, 无法回补槽位, 必须在此统一定位。
        let parent_name = f.name.name.to_string();
        for nf_decl in &nested_decls {
            let orig_name = nf_decl.name.name.to_string();
            let unique_name = self
                .nested_func_renames
                .get(parent_name.as_str())
                .and_then(|m| m.get(orig_name.as_str()))
                .cloned()
                .unwrap_or_else(|| orig_name.to_string());
            let tramp_off = self.gen_trampoline(&unique_name);
            std::sync::Arc::make_mut(&mut self.nested_tramp_offsets).insert(unique_name, tramp_off);
        }
        if !self.trampoline_slots.is_empty() {
            self.emit_mprotect_for_stack();
            self.emit_trampoline_to_stack();
        }
        // -finstrument-functions: 在函数序言后插入 __cyg_profile_func_enter 调用
        if self.target.instrument_functions && !self.current_no_instrument {
            self.emit_instrument_func_enter();
        }
        let ends_ret = if let Some(body) = &f.body {
            // noreturn 调用（abort/exit/_exit/_Exit/__builtin_trap/…）之后的
            // 同级语句不可达，一格码都不发：torture/builtin-noret-1.c 是
            // dg-do link，`abort(); link_failure();` 里 link_failure 的引用
            // 必须消失（-O0 也如此，GCC 在 CFG 层就删不可达块）。
            // `gen_block_items` 里有一份同形守卫，两处口径必须一致。
            let mut dead = false;
            for item in &body.items {
                if dead {
                    match item {
                        // 死代码里的语句不发射，除非带 label：C 允许 goto
                        // 跳进死代码，标签及其后的代码必须照发。
                        BlockItem::Stmt(s) => {
                            if !Self::stmt_contains_label(s) {
                                continue;
                            }
                            dead = false;
                        },
                        // 死代码里变量声明的初始化永不执行；函数声明/定义
                        // 只是符号，照发（否则活代码引用它会链接失败）。
                        BlockItem::Decl(Decl::Var(_)) => continue,
                        BlockItem::Decl(_) => {},
                    }
                }
                // 顶层声明的行号必须在这里记：本循环把 `BlockItem::Decl(Decl::Var)` 就地
                // 展开（不经过 `gen_block_item`），而 `Stmt` 分支走 `gen_stmt` 自带行号。
                // 缺了这一条，`int t = sink(0);` 这样的声明行在 `.debug_line` 里根本没有
                // entry，gdb 的 `break file.c:那一行` 依旧绑不上。
                if let BlockItem::Decl(Decl::Var(v)) = item {
                    self.note_src_line(v.span.line);
                }
                // Stmt/Decl 边界 save/restore 物化槽水位; Decl 变量本身已加入 var_map,
                // 全程保留; 但初始化表达式内部经 alloc_sret_slot / alloc_local
                // 分配的 materialize 临时槽须在 item 结束后回收, 否则长 cld/ild
                // 链会一路累加导致 sret_watermark 与静态扫描口径失配。
                match item {
                    BlockItem::Stmt(s) => {
                        let mark = self.save_sret_watermark();
                        self.gen_stmt(s);
                        self.restore_sret_watermark(mark);
                        if let Stmt::Expr { e, .. } = s {
                            if crate::semantics::call_is_noreturn(e) {
                                dead = true;
                            }
                        }
                    },
                    BlockItem::Decl(Decl::Var(v)) => {
                        let mark = self.save_sret_watermark();
                        // 函数顶层的 static 同样要在**声明点**绑定: 下面两条
                        // `continue` 之后就没有发射点了, 再往后引用只能按名字猜。
                        self.bind_static_local(v);
                        // extern 声明不分配栈槽 (与 gen_block_items / collect_frame_var_decls 口径一致)
                        if v.is_extern && v.init.is_none() {
                            continue;
                        }
                        if v.is_static
                            && self
                                .static_local_map
                                .is_static_local(&self.current_func_name, &v.name.name)
                        {
                            if self
                                .static_local_map
                                .needs_runtime_init(&self.current_func_name, &v.name.name)
                            {
                                // static local 需要运行时初始化: 发射初始化代码到全局
                                // 地址。形状判据与发射都在 `gen_static_local_init`
                                // 一处 (与 `gen_block_item` 同一个入口)。
                                self.gen_static_local_init(v);
                                continue;
                            }
                            continue; // static 局部变量已在全局数据段分配
                        }
                        // 声明处的绑定走唯一入口 `bind_decl_home`（以前这里是 `compile_func`
                        // 自己抄的一份 `gen_block_items` 逻辑，两处必须同步改）。
                        self.bind_decl_home(v);
                        if let Some(ref fn_name) = v.cleanup_fn {
                            self.cleanup_vars
                                .push((v.name.name.to_string(), fn_name.clone()));
                        }
                        // 定义+声明一体的 struct/union 类型绑定 (同 gen_block_items)
                        if matches!(v.ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _))
                        {
                            self.gen_vm_type_bind(&v.ty);
                        }
                        if !self.decl_skips_frame_slot(v) {
                            self.register_var(&v.name.name, &v.ty);
                        }
                        if Self::type_has_vla(&v.ty) {
                            self.gen_vla_alloc(v);
                        } else if let Some(init) = &v.init {
                            if let Expr::InitList { inits, .. } = init {
                                self.gen_init_list(&v.name.name, &v.ty, inits);
                            } else if let Expr::String { data: str_data, .. } = init {
                                // 字符数组逐字节落镜像并补零 ([dcl.init.string], 与嵌套块
                                // 共用一份实现); 指针初始化 (`char *p = "str"`) 走普通求值。
                                // 「是不是数组」的判据内聚在 `gen_char_array_string_init`
                                // 里（返回 bool），不在每个站点重写 `Type::Array` 匹配 ——
                                // 生成入口与块内声明共用同一座，口径不会分叉。
                                if !self.gen_char_array_string_init(&v.name.name, &v.ty, str_data) {
                                    self.gen_expr(init, Self::EVAL_BASE);
                                    self.mov_to_stack(0, &v.name.name);
                                }
                            } else {
                                // **D150 / D157**: 函数体顶层声明初始化端不再自写第二份
                                // 「是否整块拷贝」判据。旧写法是 `size() > 8` 阈值 +
                                // 裸 `CompoundLit` 条款, 两者都不剥 no-op `Cast` (D150),
                                // 且漏掉尺寸 ∈ {3,5,6,7} 的聚合 —— 顶层
                                // `struct P3 x = h.p;` (packed 3 字节成员左值源) 落到
                                // 标量 store 阶梯发 8 字节 movq, 读出栈残值
                                // (实测 dcc `41 51 64` / gcc `4 5 6`, D157)。
                                // 与内层块 `gen_block_item` 一样只问 D136 立的单一真源
                                // `agg_assign_is_whole_copy` (它自己剥壳、自己看 CL 形态、
                                // 自己按存储宽度轴收 {3,5,6,7})。`Type::Vector` 仍在该
                                // 真源队集之外, 保持原有 SIMD 路径单独拦截。
                                let is_vec_init = matches!(&v.ty, Type::Vector(_, _));
                                // 聚合初始化一律问 `agg_assign_is_whole_copy`：它已把
                                // D136 的存储宽度轴（尺寸 ∈ {3,5,6,7} 的越界写）与交付轴
                                // （StmtExpr / 链式赋值在 rax 里交地址）
                                // 并成一处，两侧实测缺陷都由这一问覆盖；站点不再重写
                                // 形状/尺寸判据，与内层块 `stmt.rs` 同一口径。
                                if is_vec_init || Self::agg_assign_is_whole_copy(&v.ty, init) {
                                    // struct/array/vector 初始化: 整体拷贝
                                    let dst_ty = v.ty.clone();
                                    let dst_name = v.name.name.to_string();
                                    self.gen_aggregate_assign(&dst_name, &dst_ty, init);
                                } else if matches!(&v.ty, Type::Complex(_)) {
                                    self.gen_complex_decl_init(&v.name.name, &v.ty, init);
                                } else if let Type::Imaginary(ref inner) = &v.ty {
                                    // _Imaginary 变量初始化: 存储单个浮点值 (虚部)
                                    self.gen_imaginary_init(&v.name.name, &inner.base, init);
                                } else if matches!(
                                    &v.ty,
                                    Type::Float | Type::Double | Type::LongDouble | Type::Float128
                                ) {
                                    self.gen_expr(init, Self::EVAL_BASE);
                                    if matches!(&v.ty, Type::Float128) {
                                        // binary128: 归一到 xmm0 的 16 字节通道
                                        self.emit_to_float128(&init.ty());
                                    } else {
                                        // int 常量初始化浮点变量: 先转换到 xmm0 (double x = 1;)
                                        self.emit_scalar_to_xmm0_if_needed(init, &v.ty);
                                    }
                                    self.gen_float_store(&v.name.name, &v.ty);
                                } else if matches!(&v.ty, Type::Int128 | Type::UInt128) {
                                    // __int128 变量初始化 (rax=low, rdx=high)。
                                    // 归一与落槽走**唯一**入口 `store_int128_value`
                                    // （`emit/stmt.rs` / `emit/expr/dispatch.rs` 共用）。
                                    self.gen_expr(init, Self::EVAL_BASE);
                                    let init_ty = init.ty();
                                    self.store_int128_value(&v.name.name, &init_ty, true);
                                } else if self.try_store_local_const(&v.name.name, &v.ty, init) {
                                } else {
                                    // P2：标量/指针声明初始化直接算进家。
                                    if !self.try_gen_scalar_init_into_home(v, init) {
                                        self.gen_expr(init, Self::EVAL_BASE);
                                        // D332: 这条路径过去只补了「浮点→整型」这一半,
                                        // 没有 `bool` 那一半 —— 于是函数体**顶层**的
                                        // `bool a = 5;` 直接把 5 当数据存进 1 字节对象
                                        // (内层块的声明走 stmt.rs, 已修; 这是同一判据的第二份拷贝,
                                        // 见台账 D150)。走声明初始化专用出口：目的槽紧接着就按
                                        // 对象宽度存, 不需要赋值那侧的宽度归约（理由与实测见
                                        // `convert_implicit_init_value_in_reg`）。
                                        let init_ty = init.ty();
                                        // D332：`bool` 真值归一与浮点→整型都收在这一座里。
                                        // 上游那一臂只在 init 为浮点时触发，漏掉整型的
                                        // `bool a = 5;`（把 5 直接存进 1 字节对象）。
                                        self.convert_implicit_init_value_in_reg(0, &v.ty, &init_ty);
                                        self.mov_to_stack(0, &v.name.name);
                                    }
                                }
                            }
                        }
                        self.restore_sret_watermark(mark);
                    },
                    // 函数体顶层的局部 struct/union 定义: 含 VLA 字段时
                    // 声明点绑定总大小槽 (与 gen_block_items 同处理)
                    BlockItem::Decl(Decl::StructDef(sd)) => {
                        self.gen_vm_struct_bind(sd, false);
                    },
                    BlockItem::Decl(Decl::UnionDef(sd)) => {
                        self.gen_vm_struct_bind(sd, true);
                    },
                    _ => {},
                }
            }
            Self::ends_with_return(&body.items)
        } else {
            false
        };
        if !ends_ret {
            // C99 5.1.2.2.3: main 无 return 语句时隐式 return 0.
            // 否则 epilogue 直接 ret, eax 为启动代码残留值.
            if f.name.name == "main" && matches!(f.ret_ty, Type::Int) {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0),
                    },
                    &[],
                )); // mov eax, 0
            }
            // -finstrument-functions: 自然结尾的函数也需要 exit hook
            // (之前只在 Stmt::Return 路径发射, fallthrough 到函数末尾时遗漏)
            if self.target.instrument_functions && !self.current_no_instrument {
                self.emit_instrument_func_exit();
            }
            self.emit_func_epilogue();
        }
        // 冷格外置（`DCC_COLD_OUTLINE`）：必须在尾声之后、`func_end` 之前发。尾声以 `ret`
        // 收尾，控制流不会顺落进冷区；而 `func_end` 之后的字节会被 `func_sizes` 切片裁掉。
        // 默认旋钮下 `cold_arms` 为空，这一句不发任何字节。
        self.flush_cold_arms();
        // 区域家必须在函数结束前全部写回：字节要排在尾声之前，而 `cold_arms` 已发完。
        // 忘一步就是「变量在寄存器里死了」——函数返回后那个号被调用方拿走，帧里留旧值。
        self.region_flush();
        // 逐函数机制读数（只在旋钮开着时打，产物不受影响）。
        self.region_dump_stats(&f.name.name);
        // 合并读数（只在旋钮开着时打）：S6 的判据要能回答「到底合了几对」。
        if crate::codegen::x86_64::emit::stmt::cold_merge_on() && self.cold_merged != 0 {
            eprintln!("coldmerge fn={} merged={}", f.name.name, self.cold_merged);
        }
        // 记录函数大小
        let func_end = self.pos();
        std::sync::Arc::make_mut(&mut self.func_sizes)
            .insert(f.name.name.to_string(), func_end - func_start);
        // 影子表读数：`total` 是影子表本可转发而真实表
        // 没转发的总次数（= 总上限），四个 `hit_*` 按「存槽之后发生得最晚的那一种
        // 屏障」归桶。判据读的是 `hit_call+hit_label+hit_pressure+hit_capacity`，不是 total。
        if crate::codegen::x86_64::blockopt::shadow::enabled() {
            let s = crate::codegen::x86_64::blockopt::shadow::dump();
            eprintln!(
                "slotshadow fn={} total={} hit_call={} hit_label={} hit_pressure={} hit_capacity={} hit_raw={} never={}",
                f.name.name,
                s.total,
                s.hit_call,
                s.hit_label,
                s.hit_pressure,
                s.hit_capacity,
                s.hit_raw,
                s.miss_never
            );
            crate::codegen::x86_64::blockopt::shadow::zero();
        }
        if crate::codegen::x86_64::blockopt::stat::enabled() {
            for (site, hits, slots_lost, copies_lost) in
                crate::codegen::x86_64::blockopt::stat::dump()
            {
                eprintln!(
                    "killstat fn={} site={} hits={} slots_lost={} copies_lost={}",
                    f.name.name, site, hits, slots_lost, copies_lost
                );
            }
            let mut vs: Vec<(String, u64, u64, u64)> =
                crate::codegen::x86_64::blockopt::stat::dump_variants();
            vs.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
            for (variant, hits, slots_lost, copies_lost) in vs {
                eprintln!(
                    "killvar fn={} variant={} hits={} slots_lost={} copies_lost={}",
                    f.name.name, variant, hits, slots_lost, copies_lost
                );
            }
            crate::codegen::x86_64::blockopt::stat::zero();
            crate::codegen::x86_64::blockopt::stat::zero_variants();
        }
        // C++ 零成本异常: 归档本函数的受保护调用点与 CFI 事实。必须在嵌套函数
        // 生成之前完成 (嵌套函数会重新 clear `eh_sites`)。
        if !self.eh_sites.is_empty() {
            self.eh_funcs
                .push(crate::codegen::x86_64::eh_tables::EhFuncInfo {
                    name: f.name.name.to_string(),
                    text_start: func_start,
                    sites: std::mem::take(&mut self.eh_sites),
                });
        }
        self.func_cfi.insert(
            f.name.name.to_string(),
            crate::codegen::x86_64::eh_tables::FuncCfi {
                prologue_end: self.cur_prologue_end,
                callee_saved_used: self.reg_bank.used_mask(),
                frame_pointer: self.target.frame_pointer,
                // 基址常驻在序言那一刻才最终定下（帧顶放得下吗），而这一行在函数体之后，
                // 读到的就是最终值：序言里清成 None 的那些函数不会多带这条规则。
                rbp_saved: self.disptab_base_reg_sym.is_some(),
                mir: false,
                cfa_reg: 0,
                cfa_offset: 0,
                saved_len: 0,
                saved: [(0, 0); 6],
            },
        );
        // 函数体+尾声已生成, callee_saved_used 完整: 回填序言/尾声中
        // 未使用寄存器的保存/恢复指令为 nop. 必须在嵌套函数生成前
        // (嵌套函数会 reset tracker 并追加自己的 sites).
        self.patch_callee_saves(callee_sites_base);
        // 本帧的位置表在此刻是完整的（`homes` 与 `var_map` 都是最终值），
        // 而下一个函数一开始就把两者复位 —— 所以采集必须卡在这里，嵌套函数之前
        // （见 `collect_debug_var_facts` 的注释）。
        self.collect_debug_var_facts(f, func_start, self.pos());
        // 父函数布局确定后再生成嵌套函数，把捕获变量的真实 r13 偏移传入。
        // 使用预收集的 nested_decls 和预注册的重命名
        if !nested_decls.is_empty() {
            let parent_var_map = self.var_map.clone();
            let parent_name = f.name.name.to_string();
            let parent_static_chain_off = self.static_chain_offset;
            // 父帧长必须在循环**外**取一次快照：`compile_func` 会把
            // `self.frame_layout` 换成子函数自己的且返回时不恢复（父的体/尾声
            // 此时已发完，本就不该再读它）。循环里每轮重读就会让第二个及以后
            // 嵌套函数拿到**上一个兄弟**的帧长 —— 实测 torture `pr128464.c`：
            // g1 的 nonlocal goto 用 `lea -112(%r13),%rsp`（f 帧 112 ✓），到 g2
            // 变成 `lea -48(%r13),%rsp`（g1 的帧 48 ✗），跳回 f 的 .Ll_f_l2 后
            // `add $112,%rsp; pop %r13; ret` 从帧外取返回地址，SIGSEGV。
            let parent_frame_size = self.frame_layout.frame_size;
            // 父级 upvars: name → (origin_offset, chain_depth, intermediate_offsets)
            let parent_upvar_info: HashMap<String, (i64, u32, Vec<i64>)> = f
                .upvars
                .iter()
                .map(|(n, o)| {
                    let off = *o;
                    // 父函数的 upvar 深度 = 当前 upvar_chain_depth.get(n)?
                    // 若无 (一级 upvar), 默认为 1, intermediate 为空
                    let depth = self.upvar_chain_depth.get(n).copied().unwrap_or(1);
                    let intermediates = self
                        .upvar_intermediate_offsets
                        .get(n)
                        .cloned()
                        .unwrap_or_default();
                    (n.clone(), (off, depth, intermediates))
                })
                .collect();
            for mut nf_decl in nested_decls {
                // 计算 upvar 偏移 + 链深度 + 中间偏移
                // intermediates 语义: load_upvar 先做一次
                //   r11 = [child_r13 + child.chain_off] → 父帧
                // 然后对每个 intermediate 做
                //   r11 = [r11 + intermediate] → 再上溯一层
                // 最后访问 [r11 + origin_off]
                // depth=1 (直接父): intermediates = []  (父帧即起源帧)
                // depth=2 (祖父): intermediates = [parent.chain_off]  (再上溯一次到祖父)
                let mut new_upvars: Vec<(String, i64, u32, Vec<i64>)> = Vec::new();
                for (name, off) in &mut nf_decl.upvars {
                    if let Some((parent_off, _)) = parent_var_map.get(name.as_str()) {
                        // 直接父级 upvar: depth=1, intermediates=[]
                        *off = *parent_off;
                        new_upvars.push((name.clone(), *off, 1, vec![]));
                    } else if let Some(&parent_off) = self.vla_offsets.get(name) {
                        // VLA upvar: 元数据槽在 vla_offsets 里 (不在 var_map),
                        // 父帧 [parent_off] 是元数据指针槽, 二次加载才是数据基址
                        // (921017-1.c: 嵌套函数 g 读外层 VLA a)。
                        *off = parent_off;
                        new_upvars.push((name.clone(), *off, 1, vec![]));
                    } else if let Some((origin_off, parent_depth, parent_intermediates)) =
                        parent_upvar_info.get(name)
                    {
                        // 祖父级 upvar: depth+1, intermediates = [parent.chain_off] + parent_intermediates
                        let mut intermediates = vec![parent_static_chain_off];
                        intermediates.extend(parent_intermediates.iter().copied());
                        *off = *origin_off;
                        new_upvars.push((name.clone(), *off, parent_depth + 1, intermediates));
                    } else {
                        eprintln!(
                            "[WARN] nested upvar {} not found in parent var_map or upvars",
                            name
                        );
                    }
                }
                // 写入新的 upvars + 临时设置 self 的链深度/中间偏移
                nf_decl.upvars = new_upvars
                    .iter()
                    .map(|(n, o, _, _)| (n.clone(), *o))
                    .collect();
                // 保存父级链状态, 设置子级链状态
                let saved_upvar_chain_depth = self.upvar_chain_depth.clone();
                let saved_upvar_intermediate = self.upvar_intermediate_offsets.clone();
                self.upvar_chain_depth.clear();
                self.upvar_intermediate_offsets.clear();
                for (name, _off, depth, intermediates) in &new_upvars {
                    self.upvar_chain_depth.insert(name.clone(), *depth);
                    self.upvar_intermediate_offsets
                        .insert(name.clone(), intermediates.clone());
                }
                // 从预注册的重命名映射中查找唯一名称
                let orig_name = nf_decl.name.name.to_string();
                let unique_name = self
                    .nested_func_renames
                    .get(parent_name.as_str())
                    .and_then(|m| m.get(orig_name.as_str()))
                    .cloned()
                    .unwrap_or(orig_name.to_string());
                // 重命名函数声明并编译
                nf_decl.name.name = unique_name.clone().into();
                // 将嵌套函数加入 defined_funcs，这样 ELF 发射器知道它的符号
                std::sync::Arc::make_mut(&mut self.defined_funcs).insert(unique_name.clone());
                // 非局部 goto 要用父帧长把 %rsp 拉回父帧底（见
                // `Codegen::nonlocal_parent_frame`）。用循环外取的
                // `parent_frame_size` 快照：父函数正在发体中段时
                // `frame_layout` 已解算定稿，但编完一个子函数就会被子函数覆盖。
                let saved_parent_frame = self.nonlocal_parent_frame;
                self.nonlocal_parent_frame = Some(parent_frame_size);
                self.compile_func(&nf_decl, prog);
                self.nonlocal_parent_frame = saved_parent_frame;
                // 恢复父级链状态 (父函数可能还有兄弟嵌套函数)
                self.upvar_chain_depth = saved_upvar_chain_depth;
                self.upvar_intermediate_offsets = saved_upvar_intermediate;
            }
        }
        // 缺陷 B: 本函数 (含上面刚发的嵌套函数) 收尾时, 指向内部 `.L` 标号的
        // 跳转必须已全部可解析。并行 worker 里这一条把「标号在别的 chunk 被
        // 同名覆盖」从静默误编译变成发射期错误 (而不是等到合并/回填之后)。
        self.check_pending_labels_closed_from(&f.name.name, pending_start);
        // 对账：生成期 sret_watermark 峰值不得超过规划期 sret_need 预算。
        // 漏算的站点 (F9 那类复数变宽 cast 链) 会在这里以 ICE 现形，而不是
        // 在运行期压穿帧底 (C1 的"静默错值" → 编译期归因)。
        self.reconcile_sret_watermark();
    }

    /// `reconcile_frame_demand` 的第一个子对账——sret/物化带。
    /// 对比生成期累积的实际水位 `sret_watermark` 与规划期静态扫描得出的
    /// `frame_layout.sret_need`。溢出即 ICE (E1128)，同时给出行级提示指
    /// 到 `func_setup.rs::sret_bytes_expr` 需要登记的站点。
    fn reconcile_sret_watermark(&mut self) {
        if self.frame_layout.frame_size <= 0 {
            // unresolved() 占位帧 (规划尚未走)：裸函数 / naked / 内联 asm。
            return;
        }
        let peak = self.sret_watermark;
        let budget = self.frame_layout.sret_need;
        if peak <= budget {
            return;
        }
        self.report_internal_bug(
            "E1128",
            format!(
                "sret watermark exceeded plan in `{}`: generated {}B peak vs planned {}B budget \
                 (overshoot {}B). A new `alloc_sret_slot` call site was not reflected in \
                 `max_sret_bytes` in func_setup.rs.",
                self.current_func_name,
                peak,
                budget,
                peak - budget,
            ),
            "Look for an unregistered alloc_sret_slot site and add its bytes to \
             sret_bytes_expr / SretRule.  Silence until honest scanning rolls out.",
        );
    }
}
