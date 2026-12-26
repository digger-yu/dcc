// src/facts.rs — 函数级 / 模块级事实集
//
// 函数级 / 模块级事实集：把 `FrameGuard`、`addr_escaped_names`、
// `func_direct_callees`、`jump_edges` 等真源按作用域限定名捆成一个对象，
// 用逐函数脏位控制重算粒度。
//
// 约束：
//   1. 每个字段都从既有真源算，不重新发明判据（方向仍是「命中 ⇒ 保守」）。
//   2. 键必须是作用域限定名：顶层用函数名；嵌套函数用「外层路径::内层名」。
//      构建时只收 `body.is_some()` 的声明 —— 原型会以 `FrameGuard::default()` 覆盖定义。
//   3. `DCC_FACTS_OFF=1` 时消费者继续走旧的「每消费者自算」路径。

use crate::ast::{Block, BlockItem, Decl, Expr, FuncDecl, Program, Stmt};
use crate::frame_guard::{FrameGuard, JumpEdges};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::OnceLock;

/// 只保留**精确可判**的函数体形状位。不精确的（例如「有没有常量选择子」）不进这里。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShapeFlags {
    pub is_variadic: bool,
    pub is_naked: bool,
    pub has_unstructured_flow: bool,
}

/// 一个函数（按作用域限定名索引）的全部事实。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FuncFacts {
    pub guard: FrameGuard,
    pub escaped_names: HashSet<String>,
    /// 直接调用的被调函数名（排序后存放，便于稳定比较）。
    pub callees: Vec<String>,
    pub asm_written: HashSet<String>,
    pub has_loop: bool,
    pub has_builtin_constant_p: bool,
    pub shape: ShapeFlags,
    pub jump_edges: JumpEdges,
}

/// 模块级事实集。`funcs` 的键见文件头第 2 条约束。
#[derive(Clone)]
pub struct ModuleFacts {
    pub volatile_globals: HashSet<String>,
    pub funcs: HashMap<String, FuncFacts>,
    /// (epoch, 摘要)。只在 `ipa_modref` 之后、且没有 `Invalidates` pass 之前有效。
    pub modref: Option<(u64, HashMap<String, crate::ipa_modref::ModRefSummary>)>,
    pub generation: u64,
    pub dirty: HashSet<String>,
}

/// `DCC_FACTS_OFF=1` ⇒ 消费者回到旧的「每消费者自算」路径。
pub fn facts_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| {
        std::env::var("DCC_FACTS_OFF")
            .map(|v| v != "0" && !v.is_empty())
            .unwrap_or(false)
    })
}

pub fn facts_enabled() -> bool {
    !facts_off()
}

/// `DCC_FACTS_STRICT=1` 时对每个 `PreservesFacts` pass 比较事实子集前后相等。
///
/// 测试构建（`cfg(test)`）默认打开，优化后的 release 产物默认关闭（只保留 O(1) 的
/// dirty 检查）。显式环境变量优先。
pub fn strict_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_FACTS_STRICT")
            .map(|v| v != "0" && !v.is_empty())
            .unwrap_or(cfg!(test))
    })
}

fn qualify(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}::{name}")
    }
}

/// 只从既有真源算一个函数的全部事实。
fn compute_func_facts(f: &FuncDecl, volatile_globals: &HashSet<String>) -> FuncFacts {
    let body = match &f.body {
        Some(b) => b,
        None => return FuncFacts::default(),
    };
    let guard = FrameGuard::for_func(f, volatile_globals);
    let escaped_names = crate::ast_gvn::addr_escaped_names(body);
    let mut callees: Vec<String> = crate::opt::func_direct_callees(f).into_iter().collect();
    callees.sort();
    let asm_written: HashSet<String> = crate::opt::asm_written_roots_of(body).into_iter().collect();
    let has_builtin_constant_p = callees.iter().any(|c| c == "__builtin_constant_p");
    let shape = ShapeFlags {
        is_variadic: f.is_variadic,
        is_naked: f.is_naked,
        has_unstructured_flow: crate::ssa::structure::has_unstructured_flow(body),
    };
    FuncFacts {
        guard,
        escaped_names,
        callees,
        asm_written,
        has_loop: block_has_loop(body),
        has_builtin_constant_p,
        shape,
        jump_edges: crate::frame_guard::jump_edges(f),
    }
}

impl ModuleFacts {
    /// 只收模块级事实（volatile 全局名集）。函数事实按需 `materialize_all` / `get`。
    pub fn build(prog: &Program) -> ModuleFacts {
        ModuleFacts {
            volatile_globals: crate::frame_guard::volatile_global_names(prog),
            funcs: HashMap::new(),
            modref: None,
            generation: 1,
            dirty: HashSet::new(),
        }
    }

    /// 建好并把全部函数事实算出来（含嵌套函数）。codegen 与测试用。
    pub fn build_materialized(prog: &Program) -> ModuleFacts {
        let mut m = ModuleFacts::build(prog);
        m.materialize_all(prog);
        m
    }

    /// 把 prog 里所有（顶层 + 嵌套）有函数体的声明的全量事实算出来。
    ///
    /// 先重算 volatile 全局名集：`cross_variable_dce` 等 pass 会删 static 变量，
    /// 让入口时的那一份过期；过期集合会改变「哪些函数跳过 SSA」的判据。
    pub fn materialize_all(&mut self, prog: &Program) {
        if !facts_enabled() {
            return;
        }
        self.volatile_globals = crate::frame_guard::volatile_global_names(prog);
        let vol = self.volatile_globals.clone();
        for d in &prog.decls {
            if let Decl::Func(f) = d {
                self.index_func(f, "", &vol);
            }
        }
    }

    fn index_func(&mut self, f: &FuncDecl, parent: &str, vol: &HashSet<String>) {
        let Some(body) = &f.body else {
            // 原型：不得覆盖定义（第 1 条约束）。
            return;
        };
        let key = qualify(parent, &f.name.name);
        if self.dirty.contains(&key) || !self.funcs.contains_key(&key) {
            let ff = compute_func_facts(f, vol);
            self.funcs.insert(key.clone(), ff);
            self.dirty.remove(&key);
        }
        let mut nested: Vec<&FuncDecl> = Vec::new();
        collect_nested_decls(body, &mut nested);
        for nf in nested {
            self.index_func(nf, &key, vol);
        }
    }

    /// 取一个函数的事实：dirty 或不存在则**只重算该函数**。
    pub fn get(&mut self, key: &str, f: &FuncDecl) -> &FuncFacts {
        if self.dirty.contains(key) || !self.funcs.contains_key(key) {
            let ff = compute_func_facts(f, &self.volatile_globals);
            self.funcs.insert(key.to_string(), ff);
            self.dirty.remove(key);
        }
        self.funcs.get(key).expect("facts 刚插入")
    }

    pub fn lookup(&self, key: &str) -> Option<&FuncFacts> {
        self.funcs.get(key)
    }

    /// 逐函数脏位：只把被改写的函数标脏。
    pub fn mark_dirty(&mut self, key: &str) {
        self.dirty.insert(key.to_string());
        // 函数体变了，模块级不动点摘要也不再可信。
        self.modref = None;
        // 与 pass 管理器的脏位闸联动：一次 mark_dirty = 一次 IR 版本前进。
        crate::pass_probe::bump_facts_epoch();
    }

    /// 无法报告改写函数名的 pass ⇒ 保守地把**全部**函数标脏。
    ///
    /// 这里清空 `funcs` 而不是枚举全部名字：`get` 的判据是
    /// 「`dirty.contains` 或 `!funcs.contains_key`」，二者等价；清表还避免了为了
    /// 枚举嵌套函数而每 pass 走一遍函数体。
    pub fn invalidate_all(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirty.extend(self.funcs.keys().cloned());
        self.funcs.clear();
        self.modref = None;
        crate::pass_probe::bump_facts_epoch();
    }

    /// 记录 `ipa_modref` 的摘要。epoch 取当前 generation。
    pub fn set_modref(&mut self, summaries: HashMap<String, crate::ipa_modref::ModRefSummary>) {
        self.modref = Some((self.generation, summaries));
    }

    /// 过期（epoch 与当前 generation 不符）就当「无摘要」。
    pub fn modref(&self) -> Option<&HashMap<String, crate::ipa_modref::ModRefSummary>> {
        match &self.modref {
            Some((epoch, s)) if *epoch == self.generation => Some(s),
            _ => None,
        }
    }
}

/// pass 对事实集的影响分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// 只改类型等，不改事实子集（安全网会逐一核对）。
    PreservesFacts,
    /// 改 body / 调用图 / 声明集 ⇒ 事实失效。
    Invalidates,
}

/// 按**去掉 `#N` 后缀**的 probe 名查表；未登记的一律保守 `Invalidates`。
///
/// 分类依据见 `function_inline` / `cross_function_dce` /
/// `cross_variable_dce` / `drop_unused_static_inline_defs` / `fold_*` / `prune_dead_*` /
/// `ast_gvn` / `loop_opt` / `ipa_modref` / `ssa_regalloc`(= `run_ssa_passes`) 全部
/// `Invalidates`。`qualifier_aware` 只作为事实策略单测里的历史名字保留，
/// 是唯一 `PreservesFacts`；对应走查已从优化器中删除。
pub fn pass_policy(name: &str) -> Policy {
    let base = name.split('#').next().unwrap_or(name);
    match base {
        "qualifier_aware" => Policy::PreservesFacts,
        _ => Policy::Invalidates,
    }
}

/// 事实子集：`FrameGuard` 全部字段 + `escaped_names` + `callees` + `jump_edges`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactSubset {
    guard: FrameGuard,
    escaped_names: HashSet<String>,
    callees: Vec<String>,
    jump_edges: JumpEdges,
}

fn subset_of(ff: &FuncFacts) -> FactSubset {
    FactSubset {
        guard: ff.guard.clone(),
        escaped_names: ff.escaped_names.clone(),
        callees: ff.callees.clone(),
        jump_edges: ff.jump_edges.clone(),
    }
}

/// 从当前 AST 重新算一份全量事实子集（不读缓存）。只给 STRICT 安全网用。
fn fresh_subsets(prog: &Program) -> BTreeMap<String, FactSubset> {
    let vol = crate::frame_guard::volatile_global_names(prog);
    let mut out = BTreeMap::new();
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            collect_subsets(f, "", &vol, &mut out);
        }
    }
    out
}

fn collect_subsets(
    f: &FuncDecl,
    parent: &str,
    vol: &HashSet<String>,
    out: &mut BTreeMap<String, FactSubset>,
) {
    let Some(body) = &f.body else { return };
    let key = qualify(parent, &f.name.name);
    out.insert(key.clone(), subset_of(&compute_func_facts(f, vol)));
    let mut nested: Vec<&FuncDecl> = Vec::new();
    collect_nested_decls(body, &mut nested);
    for nf in nested {
        collect_subsets(nf, &key, vol, out);
    }
}

/// 断言：声明为 `PreservesFacts` 的 pass 前后事实子集必须相等。
///
/// 独立函数（不走 `strict_enabled` 的缓存）方便用例直接触发。
pub fn verify_preserved(
    name: &str,
    before: &BTreeMap<String, FactSubset>,
    after: &BTreeMap<String, FactSubset>,
) {
    if before == after {
        return;
    }
    let mut changed: Vec<String> = Vec::new();
    for (k, b) in before {
        match after.get(k) {
            Some(a) if a == b => {},
            Some(_) => changed.push(format!("{k} 事实改变")),
            None => changed.push(format!("{k} 被删除")),
        }
    }
    for k in after.keys() {
        if !before.contains_key(k) {
            changed.push(format!("{k} 新增"));
        }
    }
    panic!(
        "DCC_FACTS_STRICT: pass `{name}` 声明 PreservesFacts，但事实子集改变了: {}",
        changed.join("；")
    );
}

/// 包住一个模块级 pass：按分类失效事实；`PreservesFacts` + STRICT 时做子集核对。
pub fn run_pass<T>(
    name: &'static str,
    module: &mut crate::ir::Module,
    facts: &mut ModuleFacts,
    f: impl FnOnce(&mut crate::ir::Module) -> T,
) -> T {
    if !facts_enabled() {
        return crate::pass_probe::probe(name, module, f);
    }
    let before = pre_pass(name, module, facts);
    let r = crate::pass_probe::probe(name, module, f);
    post_pass(name, module, facts, before);
    r
}

pub fn pre_pass(
    name: &str,
    module: &crate::ir::Module,
    _facts: &ModuleFacts,
) -> Option<BTreeMap<String, FactSubset>> {
    if !facts_enabled() {
        return None;
    }
    if pass_policy(name) == Policy::PreservesFacts && strict_enabled() {
        Some(fresh_subsets(module.source()))
    } else {
        None
    }
}

pub fn post_pass(
    name: &str,
    module: &crate::ir::Module,
    facts: &mut ModuleFacts,
    before: Option<BTreeMap<String, FactSubset>>,
) {
    if !facts_enabled() {
        return;
    }
    match pass_policy(name) {
        Policy::PreservesFacts => {
            if let Some(b) = before {
                let after = fresh_subsets(module.source());
                verify_preserved(name, &b, &after);
            }
        },
        Policy::Invalidates => facts.invalidate_all(),
    }
}

// 给「一次 AST 遍历」的消费者用：当前线程安装的 ModuleFacts

thread_local! {
    static CURRENT: RefCell<Option<Arc<ModuleFacts>>> = const { RefCell::new(None) };
}

/// 安装当前线程可见的 facts；drop 时恢复上一层（嵌套调用安全）。
pub struct FactsScope {
    prev: Option<Arc<ModuleFacts>>,
}

impl Drop for FactsScope {
    fn drop(&mut self) {
        let prev = self.prev.take();
        CURRENT.with(|c| *c.borrow_mut() = prev);
    }
}

pub fn install(facts: Arc<ModuleFacts>) -> FactsScope {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(facts));
    FactsScope { prev }
}

pub fn current() -> Option<Arc<ModuleFacts>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// SSA 构建（`build.rs:2432`）用：取本函数的 `escaped_names`。
pub fn escaped_names_for(f: &FuncDecl) -> Option<HashSet<String>> {
    if facts_off() {
        return None;
    }
    current().and_then(|m| {
        m.funcs
            .get(f.name.name.as_str())
            .map(|ff| ff.escaped_names.clone())
    })
}

// 模块级 `any(...)`：只允许用模块级判据做门

/// 任一有函数体的函数（含嵌套函数）体内有循环。
///
/// 为什么不读 `ModuleFacts.funcs`：`loop_opt` 的门在 `run_ssa_passes` 之前求值，
/// 那时逐函数事实还没 materialize；而在内联/代回之后逐函数位也必然会过期。
/// 这里直接扫**当前** AST，得到的是「此刻真树」的答案（要求）。
pub fn any_func_has_loop(prog: &Program) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Func(f) => func_or_nested_has_loop(f),
        _ => false,
    })
}

fn func_or_nested_has_loop(f: &FuncDecl) -> bool {
    let Some(body) = &f.body else { return false };
    // `block_has_loop` 不穿进嵌套函数（那是独立的一帧），所以嵌套函数单独递归。
    if block_has_loop(body) {
        return true;
    }
    let mut nested: Vec<&FuncDecl> = Vec::new();
    collect_nested_decls(body, &mut nested);
    nested.iter().any(|nf| func_or_nested_has_loop(nf))
}

/// 任一函数体里出现过 `__builtin_constant_p` 调用。
///
/// 与 `FuncFacts.has_builtin_constant_p` 同一真源（`opt::func_direct_callees`），
/// 但按 ipa_modref 的实际处理范围只看顶层函数 —— 它的 `run` 只遍历
/// `prog.decls` 的 `Decl::Func`，嵌套函数体不在其改写范围内。
pub fn any_func_has_builtin_constant_p(prog: &Program) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Func(f) => {
            f.body.is_some() && crate::opt::func_direct_callees(f).contains("__builtin_constant_p")
        },
        _ => false,
    })
}

/// 任一顶层函数体（含嵌套函数）里出现过 `Stmt::Switch`。
pub fn any_func_has_switch(prog: &Program) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Func(f) => f.body.as_ref().is_some_and(|b| block_has_shape(b, true)),
        _ => false,
    })
}
/// 任一顶层函数体里出现过表达式级/语句级内联汇编。
pub fn any_func_has_inline_asm(prog: &Program) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Func(f) => f.body.as_ref().is_some_and(|b| block_has_shape(b, false)),
        _ => false,
    })
}
/// `want_switch == true` 查 `Stmt::Switch`；false 查内联汇编（`AsmExpr`/`AsmGoto`）。
fn block_has_shape(b: &Block, want_switch: bool) -> bool {
    b.items.iter().any(|it| match it {
        BlockItem::Stmt(s) => stmt_has_shape(s, want_switch),
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .is_some_and(|e| expr_has_shape(e, want_switch)),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .is_some_and(|b| block_has_shape(b, want_switch)),
        _ => false,
    })
}
fn stmt_has_shape(s: &Stmt, want_switch: bool) -> bool {
    match s {
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            want_switch
                || expr_has_shape(expr, want_switch)
                || prelude.iter().any(|it| match it {
                    BlockItem::Stmt(x) => stmt_has_shape(x, want_switch),
                    BlockItem::Decl(Decl::Var(v)) => v
                        .init
                        .as_ref()
                        .is_some_and(|e| expr_has_shape(e, want_switch)),
                    _ => false,
                })
                || cases.iter().any(|c| block_has_shape(&c.body, want_switch))
        },
        Stmt::Block { b, .. } => block_has_shape(b, want_switch),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_shape(cond, want_switch)
                || stmt_has_shape(then_, want_switch)
                || else_
                    .as_ref()
                    .is_some_and(|e| stmt_has_shape(e, want_switch))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            expr_has_shape(cond, want_switch) || stmt_has_shape(body, want_switch)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .is_some_and(|s| stmt_has_shape(s, want_switch))
                || cond
                    .as_ref()
                    .is_some_and(|e| expr_has_shape(e, want_switch))
                || step
                    .as_ref()
                    .is_some_and(|e| expr_has_shape(e, want_switch))
                || stmt_has_shape(body, want_switch)
        },
        Stmt::Label { stmt, .. } => stmt_has_shape(stmt, want_switch),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => expr_has_shape(e, want_switch),
        Stmt::GotoIndirect { expr, .. } => expr_has_shape(expr, want_switch),
        Stmt::Invoke { call, .. } => stmt_has_shape(call, want_switch),
        Stmt::EhLandingPad {
            object, selector, ..
        } => expr_has_shape(object, want_switch) || expr_has_shape(selector, want_switch),
        Stmt::AsmGoto { .. } => !want_switch,
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::Fallthrough { .. } => false,
    }
}
fn expr_has_shape(e: &Expr, want_switch: bool) -> bool {
    use Expr as E;
    match e {
        E::AsmExpr { data, .. } => {
            if !want_switch {
                return true;
            }
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs
                .iter()
                .chain(inputs.iter())
                .any(|x| expr_has_shape(x, want_switch))
        },
        E::StmtExpr { block, .. } => block_has_shape(block, want_switch),
        E::Binop { l, r, .. }
        | E::Assign { l, r, .. }
        | E::Comma { l, r, .. }
        | E::Index { arr: l, idx: r, .. } => {
            expr_has_shape(l, want_switch) || expr_has_shape(r, want_switch)
        },
        E::Real { e, .. }
        | E::Imag { e, .. }
        | E::Unary { e, .. }
        | E::Cast { e, .. }
        | E::SizeofExpr { e, .. }
        | E::AlignofExpr { e, .. }
        | E::AddrOf { e, .. }
        | E::Deref { e, .. }
        | E::PostInc { e, .. }
        | E::PostDec { e, .. }
        | E::PreInc { e, .. }
        | E::PreDec { e, .. }
        | E::Member { expr: e, .. }
        | E::VaArg { ap: e, .. } => expr_has_shape(e, want_switch),
        E::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_shape(cond, want_switch)
                || expr_has_shape(then_, want_switch)
                || expr_has_shape(else_, want_switch)
        },
        E::Call { callee, args, .. } => {
            expr_has_shape(callee, want_switch)
                || args.iter().any(|x| expr_has_shape(x, want_switch))
        },
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => inits.iter().any(|i| match i {
            crate::ast::InitItem::Expr(x) => expr_has_shape(x, want_switch),
            crate::ast::InitItem::Designated { value, .. } => expr_has_shape(value, want_switch),
        }),
        E::Offsetof { data, .. } => data.indices.iter().any(|i| expr_has_shape(i, want_switch)),
        E::Int { .. }
        | E::Float { .. }
        | E::ComplexLit { .. }
        | E::ComplexIntLit { .. }
        | E::String { .. }
        | E::Char { .. }
        | E::Ident { .. }
        | E::SizeofTy { .. }
        | E::AlignofTy { .. }
        | E::LabelAddr { .. }
        | E::VaArgPack { .. } => false,
    }
}

// 只读遍历器（新增判据，但不另立真源：都是「有没有某种语句」的精确判定）

fn collect_nested_decls<'a>(b: &'a Block, out: &mut Vec<&'a FuncDecl>) {
    for it in &b.items {
        match it {
            BlockItem::Decl(Decl::Func(f)) => out.push(f),
            BlockItem::Stmt(s) => collect_nested_decls_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_nested_decls_stmt<'a>(s: &'a Stmt, out: &mut Vec<&'a FuncDecl>) {
    match s {
        Stmt::Block { b, .. } => collect_nested_decls(b, out),
        Stmt::If { then_, else_, .. } => {
            collect_nested_decls_stmt(then_, out);
            if let Some(e) = else_ {
                collect_nested_decls_stmt(e, out);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::Label { stmt: body, .. } => {
            collect_nested_decls_stmt(body, out)
        },
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_nested_decls_stmt(i, out);
            }
            collect_nested_decls_stmt(body, out);
        },
        Stmt::Switch { prelude, cases, .. } => {
            for it in prelude {
                if let BlockItem::Decl(Decl::Func(f)) = it {
                    out.push(f);
                } else if let BlockItem::Stmt(x) = it {
                    collect_nested_decls_stmt(x, out);
                }
            }
            for c in cases {
                collect_nested_decls(&c.body, out);
            }
        },
        Stmt::Invoke { call, .. } => collect_nested_decls_stmt(call, out),
        _ => {},
    }
}

fn block_has_loop(b: &Block) -> bool {
    b.items.iter().any(item_has_loop)
}

fn item_has_loop(it: &BlockItem) -> bool {
    match it {
        BlockItem::Stmt(s) => stmt_has_loop(s),
        BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(expr_has_loop),
        // 嵌套函数是独立的一帧，它的循环不算外层函数的循环。
        BlockItem::Decl(Decl::Func(_)) => false,
        _ => false,
    }
}

fn stmt_has_loop(s: &Stmt) -> bool {
    match s {
        Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } => true,
        Stmt::Block { b, .. } => block_has_loop(b),
        Stmt::If { then_, else_, .. } => {
            stmt_has_loop(then_) || else_.as_ref().is_some_and(|s| stmt_has_loop(s))
        },
        Stmt::Label { stmt, .. } => stmt_has_loop(stmt),
        Stmt::Switch { prelude, cases, .. } => {
            prelude.iter().any(item_has_loop) || cases.iter().any(|c| block_has_loop(&c.body))
        },
        Stmt::Invoke { call, .. } => stmt_has_loop(call),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => expr_has_loop(e),
        _ => false,
    }
}

fn expr_has_loop(e: &Expr) -> bool {
    use Expr as E;
    match e {
        E::Binop { l, r, .. }
        | E::Assign { l, r, .. }
        | E::Comma { l, r, .. }
        | E::Index { arr: l, idx: r, .. } => expr_has_loop(l) || expr_has_loop(r),
        E::Real { e, .. }
        | E::Imag { e, .. }
        | E::Unary { e, .. }
        | E::Cast { e, .. }
        | E::SizeofExpr { e, .. }
        | E::AlignofExpr { e, .. }
        | E::AddrOf { e, .. }
        | E::Deref { e, .. }
        | E::PostInc { e, .. }
        | E::PostDec { e, .. }
        | E::PreInc { e, .. }
        | E::PreDec { e, .. }
        | E::Member { expr: e, .. }
        | E::VaArg { ap: e, .. } => expr_has_loop(e),
        E::Cond {
            cond, then_, else_, ..
        } => expr_has_loop(cond) || expr_has_loop(then_) || expr_has_loop(else_),
        E::Call { callee, args, .. } => expr_has_loop(callee) || args.iter().any(expr_has_loop),
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => inits.iter().any(|i| match i {
            crate::ast::InitItem::Expr(x) => expr_has_loop(x),
            crate::ast::InitItem::Designated { value, .. } => expr_has_loop(value),
        }),
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs.iter().chain(inputs.iter()).any(expr_has_loop)
        },
        E::StmtExpr { block, .. } => block_has_loop(block),
        E::Offsetof { data, .. } => data.indices.iter().any(|i| expr_has_loop(i)),
        E::Int { .. }
        | E::Float { .. }
        | E::ComplexLit { .. }
        | E::ComplexIntLit { .. }
        | E::String { .. }
        | E::Char { .. }
        | E::Ident { .. }
        | E::SizeofTy { .. }
        | E::AlignofTy { .. }
        | E::LabelAddr { .. }
        | E::VaArgPack { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Decl;

    fn parse_ok(src: &str) -> Program {
        let (prog, diags) = crate::parser::parse(src.as_bytes(), "<facts-test>");
        let errs: Vec<String> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .map(|d| d.msg.clone())
            .collect();
        assert!(errs.is_empty(), "夹具不该有错: {errs:?}\n源: {src}");
        prog
    }

    fn func<'a>(prog: &'a Program, name: &str) -> &'a FuncDecl {
        for d in &prog.decls {
            if let Decl::Func(f) = d {
                if f.name.name == name {
                    return f;
                }
            }
        }
        panic!("没有函数 {name}");
    }

    /// 原型 + 定义同名 ⇒ facts 取**定义**，不得被 `FrameGuard::default()` 覆盖。
    #[test]
    fn prototype_does_not_shadow_definition() {
        let src = r#"
            void helper(int *p);
            int f(int *p);
            int f(int *p) { int v = 0; helper(&v); return v; }
        "#;
        let prog = parse_ok(src);
        let facts = ModuleFacts::build_materialized(&prog);
        let ff = facts.lookup("f").expect("定义必须有条目");
        assert!(ff.escaped_names.contains("v"), "必须取定义体的事实，而不是原型的 default");
        assert!(ff.guard.addr_escaped, "取址事实来自定义体");
    }

    /// 嵌套函数同名 ⇒ 两份 facts 独立。
    #[test]
    fn nested_same_name_functions_are_independent() {
        let src = r#"
            void helper(int *p);
            void a(void) { int x = 1; void g(void) { helper(&x); } g(); }
            void b(void) { int y = 1; void g(void) { y = y + 1; } g(); }
        "#;
        let prog = parse_ok(src);
        let facts = ModuleFacts::build_materialized(&prog);
        let ga = facts.lookup("a::g").expect("a 的嵌套 g");
        let gb = facts.lookup("b::g").expect("b 的嵌套 g");
        assert!(ga.escaped_names.contains("x"), "a::g 取过 x 的地址");
        assert!(!gb.escaped_names.contains("x"), "b::g 没有取 x 的地址");
        assert_ne!(ga, gb, "同名嵌套函数必须各自独立");
    }

    /// 注册一个改 body 却声明 PreservesFacts 的假 pass ⇒ 安全网 panic。
    #[test]
    #[should_panic(expected = "DCC_FACTS_STRICT")]
    fn fake_preserves_pass_trips_the_safety_net() {
        let src = r#"
            void helper(int *p);
            int f(void) { int v = 0; return v; }
        "#;
        let prog = parse_ok(src);
        let (mut module, _) = crate::ir::lower(prog).unwrap();
        let mut facts = ModuleFacts::build(module.source());
        // 声明 PreservesFacts 的 pass 名（`pass_policy` 查表命中）。
        let name: &'static str = "qualifier_aware";
        let before = pre_pass(name, &module, &facts);
        // 假 pass：把函数体换成一个取址体 —— 事实子集必然改变。
        {
            let prog = module.source_mut();
            let extra =
                parse_ok("void helper(int*); int f(void){ int q=0; helper(&q); return q; }");
            let new_body = func(&extra, "f").body.clone();
            if let Decl::Func(f) = prog
                .decls
                .iter_mut()
                .find(|d| matches!(d, Decl::Func(f) if f.name.name == "f"))
                .unwrap()
            {
                f.body = new_body;
            }
        }
        post_pass(name, &module, &mut facts, before);
    }

    /// `cross_function_dce` 删除 + 重排后，按名取 facts 仍正确。
    #[test]
    fn facts_lookup_survives_dce_delete_and_reorder() {
        let src = r#"
            void helper(int *p);
            int keep(int *p) { int v = 0; helper(&v); return v; }
            static int dead(int x) { return x * 2; }
        "#;
        let prog = parse_ok(src);
        let (mut module, _) = crate::ir::lower(prog).unwrap();
        let mut facts = ModuleFacts::build_materialized(module.source());
        let before = facts.lookup("keep").cloned().unwrap();
        crate::opt::cross_function_dce(&mut module);
        facts.invalidate_all();
        let fresh = ModuleFacts::build_materialized(module.source());
        for (name, want) in &fresh.funcs {
            if name.contains("::") {
                continue;
            }
            let f = func(module.source(), name);
            assert_eq!(facts.get(name, f), want, "{name} 的 facts 必须按名取对");
        }
        // keep 未被改写 ⇒ DCE 前后事实一致。
        assert_eq!(facts.lookup("keep"), Some(&before));
    }

    #[test]
    fn pass_policy_strips_hash_suffix() {
        assert_eq!(pass_policy("fold_constants#3"), Policy::Invalidates);
        assert_eq!(pass_policy("qualifier_aware"), Policy::PreservesFacts);
        assert_eq!(pass_policy("unregistered_pass"), Policy::Invalidates);
    }
}
