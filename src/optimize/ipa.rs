// src/ipa.rs - Unified interprocedural analysis and IPA transforms.
//
// This module intentionally owns the module-wide facts used by the Stage C
// passes:
//   * direct call graph / call-site counts
//   * conservative readnone / no-write summaries (fixpoint over direct calls)
//   * removable-unused-call summary for truly pure leaf helpers
//   * constant-argument function specialization (IPA-CP style cloning)
//   * dead pure call elimination
//
// Every summary is conservative: unknown/indirect calls and unrecognised AST
// shapes clear the optimistic bit.  A missed optimization is acceptable; a
// false "no side effect" summary is not.

use std::collections::{HashMap, HashSet};

use crate::ast::{
    BinOp, Block, BlockItem, Decl, Designator, Expr, FuncDecl, Ident, InitItem, Program, Stmt, Type,
};
use crate::ir::Module;
use crate::symbol::Sym;

/// Per-function summary computed by [`analyze`].
#[derive(Clone, Debug, Default)]
pub struct FunctionSummary {
    pub has_body: bool,
    /// Function can execute without writing caller-visible memory or producing
    /// external side effects.  Calls to known no-write functions are allowed.
    pub no_write: bool,
    /// Function does not read or write memory visible outside its own frame.
    pub readnone: bool,
    /// Safe to delete an unused call: no side effects, no memory reads,
    /// terminates (no loops/gotos), no trapping arithmetic, no asm, no calls.
    pub removable_unused: bool,
    /// Direct callees in source order (duplicates preserved for call counts).
    pub calls: Vec<String>,
}

/// Module-wide unified IPA database.
#[derive(Clone, Debug, Default)]
pub struct ModuleSummary {
    pub funcs: HashMap<String, FunctionSummary>,
    /// Direct call-site count keyed by callee name, across the whole TU.
    pub call_counts: HashMap<String, usize>,
}

impl ModuleSummary {
    pub fn no_write_function(&self, name: &str) -> bool {
        self.funcs
            .get(name)
            .is_some_and(|f| f.has_body && f.no_write)
    }

    pub fn no_write_functions(&self) -> HashSet<String> {
        self.funcs
            .iter()
            .filter(|(_, f)| f.has_body && f.no_write)
            .map(|(n, _)| n.clone())
            .collect()
    }
}

/// Analyze a module AST on demand.  The analysis is pure and deterministic.
pub fn analyze(prog: &Program) -> ModuleSummary {
    let (globals, volatile_globals) = collect_globals(prog);
    let mut defined: HashSet<String> = HashSet::new();
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.body.is_some() {
                defined.insert(f.name.name.to_string());
            }
        }
    }

    let mut funcs: HashMap<String, FunctionSummary> = HashMap::new();
    for d in &prog.decls {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &f.body else {
            funcs.insert(
                f.name.name.to_string(),
                FunctionSummary {
                    has_body: false,
                    ..Default::default()
                },
            );
            continue;
        };
        let scan = scan_function(f, body, &globals, &volatile_globals);
        // Collect local/param names for shadowing in direct-call detection.
        let mut locals = HashSet::new();
        for p in &f.params {
            if let Some(n) = &p.name {
                locals.insert(n.name.to_string());
            }
        }
        collect_local_names_block(body, &mut locals);
        let calls = scan.calls;
        // A direct call whose callee name is shadowed was already classified
        // as unknown_call by the scanner, so here we only reject names without
        // a definition in this TU.
        let has_missing_callee = calls.iter().any(|c| !defined.contains(c));
        let _ = locals;

        funcs.insert(
            f.name.name.to_string(),
            FunctionSummary {
                has_body: true,
                no_write: scan.local_no_write && !scan.unknown_call && !has_missing_callee,
                readnone: scan.local_readnone && !scan.unknown_call && !has_missing_callee,
                removable_unused: scan.local_no_write
                    && scan.local_readnone
                    && scan.removable_shape
                    && !scan.unknown_call
                    && calls.is_empty(),
                calls,
            },
        );
    }

    // Monotone fixpoint: a function can only become more conservative when a
    // callee loses a bit.
    let n = funcs.len();
    for _ in 0..n.max(1) {
        let mut changed = false;
        let snapshot = funcs.clone();
        for (name, s) in funcs.iter_mut() {
            if !s.has_body {
                continue;
            }
            let mut nw = s.no_write;
            let mut rn = s.readnone;
            for c in &s.calls {
                match snapshot.get(c) {
                    Some(cs) if cs.has_body => {
                        nw &= cs.no_write;
                        rn &= cs.readnone;
                    },
                    _ => {
                        nw = false;
                        rn = false;
                    },
                }
            }
            if nw != s.no_write || rn != s.readnone {
                s.no_write = nw;
                s.readnone = rn;
                changed = true;
            }
            let _ = name;
        }
        if !changed {
            break;
        }
    }

    let mut call_counts: HashMap<String, usize> = HashMap::new();
    for s in funcs.values() {
        for c in &s.calls {
            *call_counts.entry(c.clone()).or_insert(0) += 1;
        }
    }

    ModuleSummary { funcs, call_counts }
}

pub fn no_write_functions(prog: &Program) -> HashSet<String> {
    analyze(prog).no_write_functions()
}

struct FnScan {
    local_no_write: bool,
    local_readnone: bool,
    removable_shape: bool,
    unknown_call: bool,
    calls: Vec<String>,
    locals: HashSet<String>,
    globals: HashSet<String>,
    volatile_names: HashSet<String>,
    static_locals: HashSet<String>,
    addr_taken: HashSet<String>,
    saw_loop: bool,
}

fn collect_globals(prog: &Program) -> (HashSet<String>, HashSet<String>) {
    let mut globals = HashSet::new();
    let mut volatiles = HashSet::new();
    for d in &prog.decls {
        if let Decl::Var(v) = d {
            let name = v.name.name.to_string();
            globals.insert(name.clone());
            if v.quals.is_volatile() || v.quals.is_atomic() || matches!(v.ty, Type::Atomic(_)) {
                volatiles.insert(name);
            }
        }
    }
    (globals, volatiles)
}

fn scan_function(
    f: &FuncDecl,
    body: &Block,
    globals: &HashSet<String>,
    volatile_globals: &HashSet<String>,
) -> FnScan {
    let mut locals = HashSet::new();
    let mut static_locals = HashSet::new();
    let mut volatile_names = volatile_globals.clone();
    for p in &f.params {
        if let Some(n) = &p.name {
            let name = n.name.to_string();
            locals.insert(name.clone());
            if p.quals.is_volatile() || p.quals.is_atomic() {
                volatile_names.insert(name);
            }
        }
    }
    collect_local_info_block(body, &mut locals, &mut static_locals, &mut volatile_names);

    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    // Any name in `writes` with an `&` inside its lvalue is not a simple local
    // write; scan_copy_facts only records plain Ident writes, so that part is
    // already filtered.  Address-taken writes are handled in scan_expr via
    // addr_taken below.
    let mut scan = FnScan {
        local_no_write: true,
        local_readnone: true,
        removable_shape: true,
        unknown_call: false,
        calls: Vec::new(),
        locals,
        globals: globals.clone(),
        volatile_names,
        static_locals,
        addr_taken,
        saw_loop: false,
    };
    scan_block_effects(&mut scan, body);
    scan.removable_shape = scan.removable_shape && !scan.saw_loop && !scan.unknown_call;
    scan
}

fn collect_local_info_block(
    b: &Block,
    locals: &mut HashSet<String>,
    static_locals: &mut HashSet<String>,
    volatiles: &mut HashSet<String>,
) {
    for it in &b.items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                let name = v.name.name.to_string();
                locals.insert(name.clone());
                if v.is_static || v.is_thread_local {
                    static_locals.insert(name.clone());
                }
                if v.quals.is_volatile() || v.quals.is_atomic() || matches!(v.ty, Type::Atomic(_)) {
                    volatiles.insert(name);
                }
                if let Some(init) = &v.init {
                    collect_local_info_expr(init, locals, static_locals, volatiles);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &f.body {
                    collect_local_info_block(body, locals, static_locals, volatiles);
                }
            },
            BlockItem::Stmt(s) => collect_local_info_stmt(s, locals, static_locals, volatiles),
            _ => {},
        }
    }
}

fn collect_local_info_stmt(
    s: &Stmt,
    locals: &mut HashSet<String>,
    static_locals: &mut HashSet<String>,
    volatiles: &mut HashSet<String>,
) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            collect_local_info_expr(e, locals, static_locals, volatiles)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_local_info_expr(cond, locals, static_locals, volatiles);
            collect_local_info_stmt(then_, locals, static_locals, volatiles);
            if let Some(el) = else_ {
                collect_local_info_stmt(el, locals, static_locals, volatiles);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_local_info_expr(cond, locals, static_locals, volatiles);
            collect_local_info_stmt(body, locals, static_locals, volatiles);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_local_info_stmt(i, locals, static_locals, volatiles);
            }
            if let Some(c) = cond {
                collect_local_info_expr(c, locals, static_locals, volatiles);
            }
            if let Some(st) = step {
                collect_local_info_expr(st, locals, static_locals, volatiles);
            }
            collect_local_info_stmt(body, locals, static_locals, volatiles);
        },
        Stmt::Block { b, .. } => collect_local_info_block(b, locals, static_locals, volatiles),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_local_info_expr(expr, locals, static_locals, volatiles);
            for it in prelude {
                match it {
                    BlockItem::Stmt(st) => {
                        collect_local_info_stmt(st, locals, static_locals, volatiles)
                    },
                    BlockItem::Decl(Decl::Var(v)) => {
                        let name = v.name.name.to_string();
                        locals.insert(name.clone());
                        if v.is_static || v.is_thread_local {
                            static_locals.insert(name.clone());
                        }
                        if v.quals.is_volatile()
                            || v.quals.is_atomic()
                            || matches!(v.ty, Type::Atomic(_))
                        {
                            volatiles.insert(name);
                        }
                        if let Some(init) = &v.init {
                            collect_local_info_expr(init, locals, static_locals, volatiles);
                        }
                    },
                    BlockItem::Decl(Decl::Func(f)) => {
                        if let Some(body) = &f.body {
                            collect_local_info_block(body, locals, static_locals, volatiles);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                if let Some(v) = &c.val {
                    collect_local_info_expr(v, locals, static_locals, volatiles);
                }
                if let Some(re) = &c.range_end {
                    collect_local_info_expr(re, locals, static_locals, volatiles);
                }
                collect_local_info_block(&c.body, locals, static_locals, volatiles);
            }
        },
        Stmt::GotoIndirect { expr, .. } => {
            collect_local_info_expr(expr, locals, static_locals, volatiles)
        },
        Stmt::Label { stmt, .. } => collect_local_info_stmt(stmt, locals, static_locals, volatiles),
        Stmt::AsmGoto { data, .. } => {
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                collect_local_info_expr(e, locals, static_locals, volatiles);
            }
        },
        Stmt::Invoke { call, .. } => {
            collect_local_info_stmt(call, locals, static_locals, volatiles)
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_local_info_expr(object, locals, static_locals, volatiles);
            collect_local_info_expr(selector, locals, static_locals, volatiles);
        },
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

fn collect_local_info_expr(
    e: &Expr,
    locals: &mut HashSet<String>,
    static_locals: &mut HashSet<String>,
    volatiles: &mut HashSet<String>,
) {
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_local_info_expr(l, locals, static_locals, volatiles);
            collect_local_info_expr(r, locals, static_locals, volatiles);
        },
        Expr::Index { arr, idx, .. } => {
            collect_local_info_expr(arr, locals, static_locals, volatiles);
            collect_local_info_expr(idx, locals, static_locals, volatiles);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_local_info_expr(cond, locals, static_locals, volatiles);
            collect_local_info_expr(then_, locals, static_locals, volatiles);
            collect_local_info_expr(else_, locals, static_locals, volatiles);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_local_info_expr(e, locals, static_locals, volatiles),
        Expr::Call { callee, args, .. } => {
            collect_local_info_expr(callee, locals, static_locals, volatiles);
            for a in args {
                collect_local_info_expr(a, locals, static_locals, volatiles);
            }
        },
        Expr::StmtExpr { block, .. } => {
            collect_local_info_block(block, locals, static_locals, volatiles)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => {
                        collect_local_info_expr(e, locals, static_locals, volatiles)
                    },
                    InitItem::Designated { value, .. } => {
                        collect_local_info_expr(value, locals, static_locals, volatiles)
                    },
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for idx in &data.indices {
                collect_local_info_expr(idx, locals, static_locals, volatiles);
            }
        },
        Expr::AsmExpr { data, .. } => {
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                collect_local_info_expr(e, locals, static_locals, volatiles);
            }
        },
        _ => {},
    }
}

fn collect_local_names_block(b: &Block, out: &mut HashSet<String>) {
    for it in &b.items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                out.insert(v.name.name.to_string());
                if let Some(init) = &v.init {
                    collect_local_names_expr(init, out);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &f.body {
                    collect_local_names_block(body, out);
                }
            },
            BlockItem::Stmt(s) => collect_local_names_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_local_names_stmt(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Expr { e, .. } => collect_local_names_expr(e, out),
        Stmt::Return { val: Some(e), .. } => collect_local_names_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_local_names_expr(cond, out);
            collect_local_names_stmt(then_, out);
            if let Some(el) = else_ {
                collect_local_names_stmt(el, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_local_names_expr(cond, out);
            collect_local_names_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_local_names_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_local_names_expr(c, out);
            }
            if let Some(st) = step {
                collect_local_names_expr(st, out);
            }
            collect_local_names_stmt(body, out);
        },
        Stmt::Block { b, .. } => collect_local_names_block(b, out),
        Stmt::Switch { expr, cases, .. } => {
            collect_local_names_expr(expr, out);
            for c in cases {
                collect_local_names_block(&c.body, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_local_names_stmt(stmt, out),
        Stmt::Invoke { call, .. } => collect_local_names_stmt(call, out),
        Stmt::GotoIndirect { expr, .. } => collect_local_names_expr(expr, out),
        Stmt::AsmGoto { data, .. } => {
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                collect_local_names_expr(e, out);
            }
        },
        _ => {},
    }
}

fn collect_local_names_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_local_names_expr(l, out);
            collect_local_names_expr(r, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_local_names_expr(cond, out);
            collect_local_names_expr(then_, out);
            collect_local_names_expr(else_, out);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. } => collect_local_names_expr(e, out),
        Expr::Call { callee, args, .. } => {
            collect_local_names_expr(callee, out);
            for a in args {
                collect_local_names_expr(a, out);
            }
        },
        Expr::StmtExpr { block, .. } => collect_local_names_block(block, out),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => collect_local_names_expr(e, out),
                    InitItem::Designated { value, .. } => collect_local_names_expr(value, out),
                }
            }
        },
        _ => {},
    }
}

fn scan_block_effects(s: &mut FnScan, b: &Block) {
    for it in &b.items {
        scan_item_effects(s, it);
    }
}

fn scan_item_effects(s: &mut FnScan, it: &BlockItem) {
    match it {
        BlockItem::Stmt(st) => scan_stmt_effects(s, st),
        BlockItem::Decl(Decl::Var(v)) => {
            if v.is_static
                || v.is_thread_local
                || v.quals.is_volatile()
                || v.quals.is_atomic()
                || matches!(v.ty, Type::Atomic(_))
            {
                s.local_no_write = false;
                s.local_readnone = false;
                s.removable_shape = false;
            }
            if let Some(init) = &v.init {
                scan_expr_effects(s, init);
            }
        },
        BlockItem::Decl(Decl::Func(_)) => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            s.unknown_call = true;
        },
        _ => {},
    }
}

fn scan_stmt_effects(s: &mut FnScan, st: &Stmt) {
    match st {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            scan_expr_effects(s, e);
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            scan_expr_effects(s, cond);
            scan_stmt_effects(s, then_);
            if let Some(el) = else_ {
                scan_stmt_effects(s, el);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            s.saw_loop = true;
            s.removable_shape = false;
            scan_expr_effects(s, cond);
            scan_stmt_effects(s, body);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            s.saw_loop = true;
            s.removable_shape = false;
            if let Some(i) = init {
                scan_stmt_effects(s, i);
            }
            if let Some(c) = cond {
                scan_expr_effects(s, c);
            }
            if let Some(stp) = step {
                scan_expr_effects(s, stp);
            }
            scan_stmt_effects(s, body);
        },
        Stmt::Block { b, .. } => scan_block_effects(s, b),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            scan_expr_effects(s, expr);
            for it in prelude {
                scan_item_effects(s, it);
            }
            for c in cases {
                if let Some(v) = &c.val {
                    scan_expr_effects(s, v);
                }
                if let Some(re) = &c.range_end {
                    scan_expr_effects(s, re);
                }
                scan_block_effects(s, &c.body);
            }
        },
        Stmt::Goto { .. } | Stmt::Label { .. } | Stmt::GotoIndirect { .. } => {
            s.removable_shape = false;
            if let Stmt::GotoIndirect { expr, .. } = st {
                scan_expr_effects(s, expr);
            }
            if let Stmt::Label { stmt, .. } = st {
                scan_stmt_effects(s, stmt);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                scan_expr_effects(s, e);
            }
        },
        Stmt::Invoke { call, .. } => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            scan_stmt_effects(s, call);
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            scan_expr_effects(s, object);
            scan_expr_effects(s, selector);
        },
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

fn is_scalar_ty(ty: &Type) -> bool {
    !matches!(
        ty,
        Type::Void | Type::Array(..) | Type::Struct(..) | Type::Union(..) | Type::Func(..)
    )
}

fn scan_expr_effects(s: &mut FnScan, e: &Expr) {
    match e {
        Expr::Ident { name, .. } => {
            let n = name.name.as_str();
            if s.globals.contains(n) {
                s.local_readnone = false;
            }
            if s.static_locals.contains(n) {
                s.local_readnone = false;
            }
            if s.volatile_names.contains(n) {
                s.local_no_write = false;
                s.local_readnone = false;
                s.removable_shape = false;
            }
        },
        Expr::Deref { e, .. } => {
            s.local_readnone = false;
            scan_expr_effects(s, e);
        },
        Expr::Index { arr, idx, .. } => {
            s.local_readnone = false;
            scan_expr_effects(s, arr);
            scan_expr_effects(s, idx);
        },
        Expr::Member { expr, .. } => {
            s.local_readnone = false;
            scan_expr_effects(s, expr);
        },
        Expr::Assign { l, r, .. } => {
            match l.as_ref() {
                Expr::Ident { name, .. } => {
                    let n = name.name.as_str();
                    let observable = s.globals.contains(n)
                        || s.static_locals.contains(n)
                        || s.addr_taken.contains(n)
                        || s.volatile_names.contains(n)
                        || !s.locals.contains(n)
                        || !is_scalar_ty(&l.ty());
                    if observable {
                        s.local_no_write = false;
                    }
                },
                _ => {
                    s.local_no_write = false;
                },
            }
            scan_expr_effects(s, l);
            scan_expr_effects(s, r);
        },
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => {
            match e.as_ref() {
                Expr::Ident { name, .. } => {
                    let n = name.name.as_str();
                    let observable = s.globals.contains(n)
                        || s.static_locals.contains(n)
                        || s.addr_taken.contains(n)
                        || s.volatile_names.contains(n)
                        || !s.locals.contains(n)
                        || !is_scalar_ty(&e.ty());
                    if observable {
                        s.local_no_write = false;
                    }
                },
                _ => {
                    s.local_no_write = false;
                },
            }
            scan_expr_effects(s, e);
        },
        Expr::AddrOf { e, .. } => scan_expr_effects(s, e),
        Expr::Call { callee, args, .. } => {
            let mut direct = None;
            if let Expr::Ident { name, .. } = callee.as_ref() {
                let n = name.name.as_str();
                if !s.locals.contains(n) && !s.globals.contains(n) {
                    direct = Some(n.to_string());
                }
            }
            match direct {
                Some(n) => s.calls.push(n),
                None => {
                    s.unknown_call = true;
                    s.local_no_write = false;
                    s.local_readnone = false;
                    s.removable_shape = false;
                    scan_expr_effects(s, callee);
                },
            }
            for a in args {
                scan_expr_effects(s, a);
            }
        },
        Expr::AsmExpr { data, .. } => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            s.unknown_call = true;
            for op in data.inputs.iter().chain(data.outputs.iter()) {
                scan_expr_effects(s, op);
            }
        },
        Expr::VaArg { ap, .. } => {
            s.local_no_write = false;
            s.local_readnone = false;
            s.removable_shape = false;
            scan_expr_effects(s, ap);
        },
        Expr::Binop { op, l, r, .. } => {
            if matches!(op, BinOp::Div | BinOp::Mod) {
                s.removable_shape = false;
            }
            scan_expr_effects(s, l);
            scan_expr_effects(s, r);
        },
        Expr::Unary { e, .. } => scan_expr_effects(s, e),
        Expr::Comma { l, r, .. } => {
            scan_expr_effects(s, l);
            scan_expr_effects(s, r);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            scan_expr_effects(s, cond);
            scan_expr_effects(s, then_);
            scan_expr_effects(s, else_);
        },
        Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. } => scan_expr_effects(s, e),
        Expr::StmtExpr { block, .. } => scan_block_effects(s, block),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => scan_expr_effects(s, e),
                    InitItem::Designated { value, .. } => scan_expr_effects(s, value),
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for idx in &data.indices {
                scan_expr_effects(s, idx);
            }
        },
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
    }
}

/// True when the expression is a literal suitable for specialization.
fn const_literal_value(e: &Expr) -> Option<i128> {
    match e {
        Expr::Int { v, .. } => Some(*v),
        Expr::Char { v, .. } => Some(*v),
        _ => None,
    }
}

fn is_simple_arg_expr(e: &Expr) -> bool {
    match e {
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => true,
        Expr::Ident { ty, .. } => is_scalar_ty(ty),
        Expr::Unary { e, .. } | Expr::Cast { e, .. } => is_simple_arg_expr(e),
        Expr::Binop { op, l, r, .. } => {
            !matches!(op, BinOp::Div | BinOp::Mod) && is_simple_arg_expr(l) && is_simple_arg_expr(r)
        },
        _ => false,
    }
}

/// Substitute immutable parameter identifiers with literal expressions.
fn substitute_params_block(b: &mut Block, map: &HashMap<String, Expr>) {
    if map.is_empty() {
        return;
    }
    for it in &mut b.items {
        match it {
            BlockItem::Stmt(s) => substitute_params_stmt(s, map),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    substitute_params_expr(init, map);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &mut f.body {
                    substitute_params_block(body, map);
                }
            },
            _ => {},
        }
    }
}

fn substitute_params_stmt(s: &mut Stmt, map: &HashMap<String, Expr>) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => substitute_params_expr(e, map),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            substitute_params_expr(cond, map);
            substitute_params_stmt(then_, map);
            if let Some(el) = else_ {
                substitute_params_stmt(el, map);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            substitute_params_expr(cond, map);
            substitute_params_stmt(body, map);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                substitute_params_stmt(i, map);
            }
            if let Some(c) = cond {
                substitute_params_expr(c, map);
            }
            if let Some(s) = step {
                substitute_params_expr(s, map);
            }
            substitute_params_stmt(body, map);
        },
        Stmt::Block { b, .. } => substitute_params_block(b, map),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            substitute_params_expr(expr, map);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    substitute_params_stmt(st, map);
                }
            }
            for c in cases {
                if let Some(v) = &mut c.val {
                    substitute_params_expr(v, map);
                }
                if let Some(re) = &mut c.range_end {
                    substitute_params_expr(re, map);
                }
                substitute_params_block(&mut c.body, map);
            }
        },
        Stmt::GotoIndirect { expr, .. } => substitute_params_expr(expr, map),
        Stmt::Label { stmt, .. } => substitute_params_stmt(stmt, map),
        Stmt::AsmGoto { data, .. } => {
            for e in data.inputs.iter_mut().chain(data.outputs.iter_mut()) {
                substitute_params_expr(e, map);
            }
        },
        Stmt::Invoke { call, .. } => substitute_params_stmt(call, map),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            substitute_params_expr(object, map);
            substitute_params_expr(selector, map);
        },
        _ => {},
    }
}

fn substitute_params_expr(e: &mut Expr, map: &HashMap<String, Expr>) {
    if let Expr::Ident { name, .. } = e {
        if let Some(rep) = map.get(name.name.as_str()) {
            *e = rep.clone();
            return;
        }
    }
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            substitute_params_expr(l, map);
            substitute_params_expr(r, map);
        },
        Expr::Index { arr, idx, .. } => {
            substitute_params_expr(arr, map);
            substitute_params_expr(idx, map);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            substitute_params_expr(cond, map);
            substitute_params_expr(then_, map);
            substitute_params_expr(else_, map);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => substitute_params_expr(e, map),
        Expr::Call { callee, args, .. } => {
            substitute_params_expr(callee, map);
            for a in args {
                substitute_params_expr(a, map);
            }
        },
        Expr::StmtExpr { block, .. } => substitute_params_block(block, map),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => substitute_params_expr(e, map),
                    InitItem::Designated { designator, value } => {
                        substitute_designator(designator, map);
                        substitute_params_expr(value, map);
                    },
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for idx in &mut data.indices {
                substitute_params_expr(idx, map);
            }
        },
        Expr::AsmExpr { data, .. } => {
            for e in data.inputs.iter_mut().chain(data.outputs.iter_mut()) {
                substitute_params_expr(e, map);
            }
        },
        _ => {},
    }
}

fn substitute_designator(d: &mut Designator, map: &HashMap<String, Expr>) {
    match d {
        Designator::Index(e) => substitute_params_expr(e, map),
        Designator::Range(a, b) => {
            substitute_params_expr(a, map);
            substitute_params_expr(b, map);
        },
        Designator::Chain(v) => {
            for sub in v {
                substitute_designator(sub, map);
            }
        },
        Designator::Field(_) => {},
    }
}

/// Call-site traversal: visit every call expression (including nested in
/// StmtExpr and declarations' initializers), immutable borrow.
fn visit_calls_expr<'a>(e: &'a Expr, f: &mut impl FnMut(&'a Expr, &'a Expr, &'a [Expr])) {
    match e {
        Expr::Call { callee, args, .. } => {
            f(callee, e, args);
            visit_calls_expr(callee, f);
            for a in args {
                visit_calls_expr(a, f);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            visit_calls_expr(l, f);
            visit_calls_expr(r, f);
        },
        Expr::Index { arr, idx, .. } => {
            visit_calls_expr(arr, f);
            visit_calls_expr(idx, f);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            visit_calls_expr(cond, f);
            visit_calls_expr(then_, f);
            visit_calls_expr(else_, f);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => visit_calls_expr(e, f),
        Expr::StmtExpr { block, .. } => visit_calls_block(block, f),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => visit_calls_expr(e, f),
                    InitItem::Designated { value, .. } => visit_calls_expr(value, f),
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for idx in &data.indices {
                visit_calls_expr(idx, f);
            }
        },
        Expr::AsmExpr { data, .. } => {
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                visit_calls_expr(e, f);
            }
        },
        _ => {},
    }
}

fn visit_calls_block<'a>(b: &'a Block, f: &mut impl FnMut(&'a Expr, &'a Expr, &'a [Expr])) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => visit_calls_stmt(s, f),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    visit_calls_expr(init, f);
                }
            },
            BlockItem::Decl(Decl::Func(fd)) => {
                if let Some(body) = &fd.body {
                    visit_calls_block(body, f);
                }
            },
            _ => {},
        }
    }
}

fn visit_calls_stmt<'a>(s: &'a Stmt, f: &mut impl FnMut(&'a Expr, &'a Expr, &'a [Expr])) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => visit_calls_expr(e, f),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            visit_calls_expr(cond, f);
            visit_calls_stmt(then_, f);
            if let Some(el) = else_ {
                visit_calls_stmt(el, f);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            visit_calls_expr(cond, f);
            visit_calls_stmt(body, f);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                visit_calls_stmt(i, f);
            }
            if let Some(c) = cond {
                visit_calls_expr(c, f);
            }
            if let Some(stp) = step {
                visit_calls_expr(stp, f);
            }
            visit_calls_stmt(body, f);
        },
        Stmt::Block { b, .. } => visit_calls_block(b, f),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            visit_calls_expr(expr, f);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    visit_calls_stmt(st, f);
                } else if let BlockItem::Decl(Decl::Var(v)) = it {
                    if let Some(init) = &v.init {
                        visit_calls_expr(init, f);
                    }
                }
            }
            for c in cases {
                if let Some(v) = &c.val {
                    visit_calls_expr(v, f);
                }
                if let Some(re) = &c.range_end {
                    visit_calls_expr(re, f);
                }
                visit_calls_block(&c.body, f);
            }
        },
        Stmt::GotoIndirect { expr, .. } => visit_calls_expr(expr, f),
        Stmt::Label { stmt, .. } => visit_calls_stmt(stmt, f),
        Stmt::AsmGoto { data, .. } => {
            for e in data.inputs.iter().chain(data.outputs.iter()) {
                visit_calls_expr(e, f);
            }
        },
        Stmt::Invoke { call, .. } => visit_calls_stmt(call, f),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            visit_calls_expr(object, f);
            visit_calls_expr(selector, f);
        },
        _ => {},
    }
}

fn visit_calls_mut_expr(e: &mut Expr, f: &mut impl FnMut(&mut Expr, &mut Vec<Expr>)) {
    match e {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { .. } = callee.as_ref() {
                f(callee, args);
            }
            visit_calls_mut_expr(callee, f);
            for a in args {
                visit_calls_mut_expr(a, f);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            visit_calls_mut_expr(l, f);
            visit_calls_mut_expr(r, f);
        },
        Expr::Index { arr, idx, .. } => {
            visit_calls_mut_expr(arr, f);
            visit_calls_mut_expr(idx, f);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            visit_calls_mut_expr(cond, f);
            visit_calls_mut_expr(then_, f);
            visit_calls_mut_expr(else_, f);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => visit_calls_mut_expr(e, f),
        Expr::StmtExpr { block, .. } => visit_calls_mut_block(block, f),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => visit_calls_mut_expr(e, f),
                    InitItem::Designated { value, .. } => visit_calls_mut_expr(value, f),
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for idx in &mut data.indices {
                visit_calls_mut_expr(idx, f);
            }
        },
        Expr::AsmExpr { data, .. } => {
            for e in data.inputs.iter_mut().chain(data.outputs.iter_mut()) {
                visit_calls_mut_expr(e, f);
            }
        },
        _ => {},
    }
}

fn visit_calls_mut_block(b: &mut Block, f: &mut impl FnMut(&mut Expr, &mut Vec<Expr>)) {
    for it in &mut b.items {
        match it {
            BlockItem::Stmt(s) => visit_calls_mut_stmt(s, f),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    visit_calls_mut_expr(init, f);
                }
            },
            BlockItem::Decl(Decl::Func(fd)) => {
                if let Some(body) = &mut fd.body {
                    visit_calls_mut_block(body, f);
                }
            },
            _ => {},
        }
    }
}

fn visit_calls_mut_stmt(s: &mut Stmt, f: &mut impl FnMut(&mut Expr, &mut Vec<Expr>)) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => visit_calls_mut_expr(e, f),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            visit_calls_mut_expr(cond, f);
            visit_calls_mut_stmt(then_, f);
            if let Some(el) = else_ {
                visit_calls_mut_stmt(el, f);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            visit_calls_mut_expr(cond, f);
            visit_calls_mut_stmt(body, f);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                visit_calls_mut_stmt(i, f);
            }
            if let Some(c) = cond {
                visit_calls_mut_expr(c, f);
            }
            if let Some(stp) = step {
                visit_calls_mut_expr(stp, f);
            }
            visit_calls_mut_stmt(body, f);
        },
        Stmt::Block { b, .. } => visit_calls_mut_block(b, f),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            visit_calls_mut_expr(expr, f);
            for it in prelude {
                match it {
                    BlockItem::Stmt(st) => visit_calls_mut_stmt(st, f),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(init) = &mut v.init {
                            visit_calls_mut_expr(init, f);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                if let Some(v) = &mut c.val {
                    visit_calls_mut_expr(v, f);
                }
                if let Some(re) = &mut c.range_end {
                    visit_calls_mut_expr(re, f);
                }
                visit_calls_mut_block(&mut c.body, f);
            }
        },
        Stmt::GotoIndirect { expr, .. } => visit_calls_mut_expr(expr, f),
        Stmt::Label { stmt, .. } => visit_calls_mut_stmt(stmt, f),
        Stmt::AsmGoto { data, .. } => {
            for e in data.inputs.iter_mut().chain(data.outputs.iter_mut()) {
                visit_calls_mut_expr(e, f);
            }
        },
        Stmt::Invoke { call, .. } => visit_calls_mut_stmt(call, f),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            visit_calls_mut_expr(object, f);
            visit_calls_mut_expr(selector, f);
        },
        _ => {},
    }
}

/// Collect parameter names that appear in a controlling condition somewhere in
/// the function body.  Only those parameters are specialization candidates:
/// replacing them exposes a branch or switch fold.
fn collect_cond_params_block(b: &Block, out: &mut HashSet<String>) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => collect_cond_params_stmt(s, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    collect_cond_params_expr(init, out);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &f.body {
                    collect_cond_params_block(body, out);
                }
            },
            _ => {},
        }
    }
}

fn collect_ident_names_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Ident { name, .. } => {
            out.insert(name.name.to_string());
        },
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_ident_names_expr(l, out);
            collect_ident_names_expr(r, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_ident_names_expr(cond, out);
            collect_ident_names_expr(then_, out);
            collect_ident_names_expr(else_, out);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_ident_names_expr(e, out),
        Expr::Call { callee, args, .. } => {
            collect_ident_names_expr(callee, out);
            for a in args {
                collect_ident_names_expr(a, out);
            }
        },
        Expr::StmtExpr { block, .. } => collect_cond_params_block(block, out),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => collect_ident_names_expr(e, out),
                    InitItem::Designated { value, .. } => collect_ident_names_expr(value, out),
                }
            }
        },
        _ => {},
    }
}

fn collect_cond_params_stmt(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Expr { e, .. } => collect_cond_params_expr(e, out),
        Stmt::Return { val: Some(e), .. } => collect_cond_params_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_ident_names_expr(cond, out);
            collect_cond_params_stmt(then_, out);
            if let Some(el) = else_ {
                collect_cond_params_stmt(el, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_ident_names_expr(cond, out);
            collect_cond_params_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_cond_params_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_ident_names_expr(c, out);
            }
            if let Some(stp) = step {
                collect_cond_params_expr(stp, out);
            }
            collect_cond_params_stmt(body, out);
        },
        Stmt::Block { b, .. } => collect_cond_params_block(b, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_ident_names_expr(expr, out);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_cond_params_stmt(st, out);
                }
            }
            for c in cases {
                collect_cond_params_block(&c.body, out);
            }
        },
        Stmt::GotoIndirect { expr, .. } => collect_ident_names_expr(expr, out),
        Stmt::Label { stmt, .. } => collect_cond_params_stmt(stmt, out),
        Stmt::Invoke { call, .. } => collect_cond_params_stmt(call, out),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_ident_names_expr(object, out);
            collect_ident_names_expr(selector, out);
        },
        _ => {},
    }
}

fn collect_cond_params_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_ident_names_expr(cond, out);
            collect_cond_params_expr(then_, out);
            collect_cond_params_expr(else_, out);
        },
        Expr::Binop {
            op: BinOp::AndAnd | BinOp::OrOr,
            l,
            r,
            ..
        } => {
            collect_ident_names_expr(l, out);
            collect_ident_names_expr(r, out);
            collect_cond_params_expr(l, out);
            collect_cond_params_expr(r, out);
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_cond_params_expr(l, out);
            collect_cond_params_expr(r, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_cond_params_expr(arr, out);
            collect_cond_params_expr(idx, out);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_cond_params_expr(e, out),
        Expr::Call { callee, args, .. } => {
            collect_cond_params_expr(callee, out);
            for a in args {
                collect_cond_params_expr(a, out);
            }
        },
        Expr::StmtExpr { block, .. } => collect_cond_params_block(block, out),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(e) => collect_cond_params_expr(e, out),
                    InitItem::Designated { value, .. } => collect_cond_params_expr(value, out),
                }
            }
        },
        _ => {},
    }
}

struct SpecTarget {
    params: Vec<Option<String>>,
    param_tys: Vec<Type>,
    specializable: Vec<bool>,
}

/// Constant-argument function specialization (IPA-CP style cloning).
///
/// For direct calls passing a compile-time integer literal to a parameter that
/// controls a branch, clone the callee as a private function with that
/// parameter substituted by the literal.  Existing callers of the original
/// keep the original definition; only matching constant-argument call sites
/// are redirected to the clone.  The clone is marked `noinline` so it remains
/// a stable optimization unit and downstream branch folding rewrites its body.
pub fn specialize(module: &mut Module, level: u8) -> bool {
    // 现在在 -O1 起也运行：常量参数专业化让 downstream fold_constants
    // 能把 `__builtin_constant_p(非常量实参)` 折成 0，这在 -O1 对链接期
    // 稳定性很重要。较高档位保留额外的保守判据。
    if level < 1 {
        return false;
    }
    let prog = module.source_mut();

    let mut defined_names: HashSet<String> = HashSet::new();
    let mut all_names: HashSet<String> = HashSet::new();
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                all_names.insert(f.name.name.to_string());
                if f.body.is_some() {
                    defined_names.insert(f.name.name.to_string());
                }
            },
            Decl::Var(v) => {
                all_names.insert(v.name.name.to_string());
            },
            _ => {},
        }
    }

    // Build metadata for candidate callees.
    let mut targets: HashMap<String, SpecTarget> = HashMap::new();
    for d in &prog.decls {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &f.body else { continue };
        if f.is_variadic
            || f.is_old_style
            || f.is_nested
            || f.is_naked
            || f.is_always_inline
            || f.is_inline
            || f.is_noinline
            || f.is_constructor
            || f.is_destructor
            || f.alias_name.is_some()
            || f.ifunc_resolver.is_some()
            || f.asm_label.is_some()
            || f.error_msg.is_some()
            || f.warning_msg.is_some()
            || f.returns_twice
            || f.is_noreturn
            || f.section.is_some()
            || f.is_weak
            || f.visibility.is_some()
            || !f.target_clones.is_empty()
            || f.params.iter().any(|p| type_has_clone_vla(&p.ty))
            || body_has_clone_hazard(body)
        {
            continue;
        }
        let mut writes = HashMap::new();
        let mut addr_taken = HashSet::new();
        let mut asm_mentioned = HashSet::new();
        let mut incdec = HashSet::new();
        crate::opt::scan_copy_facts_items(
            &body.items,
            &mut writes,
            &mut addr_taken,
            &mut asm_mentioned,
            &mut incdec,
        );
        let mut cond_params = HashSet::new();
        collect_cond_params_block(body, &mut cond_params);
        let mut local_decls = HashSet::new();
        collect_local_names_block(body, &mut local_decls);

        let mut params = Vec::with_capacity(f.params.len());
        let mut param_tys = Vec::with_capacity(f.params.len());
        let mut specializable = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let name = p.name.as_ref().map(|n| n.name.to_string());
            params.push(name.clone());
            param_tys.push(p.ty.clone());
            let ok = match &name {
                Some(n) => {
                    // Reject a parameter that is shadowed or assigned anywhere
                    // in the body: substitution is only valid for a read-only
                    // formal with no competing local binding.
                    !local_decls.contains(n)
                        && (is_integer_specializable(&p.ty) || matches!(p.ty, Type::Ptr(_)))
                        && cond_params.contains(n)
                        && !writes.contains_key(n)
                        && !incdec.contains(n)
                        && !addr_taken.contains(n)
                        && !asm_mentioned.contains(n)
                },
                None => false,
            };
            specializable.push(ok);
        }
        if specializable.iter().any(|b| *b) {
            targets.insert(
                f.name.name.to_string(),
                SpecTarget {
                    params,
                    param_tys,
                    specializable,
                },
            );
        }
    }
    if targets.is_empty() {
        return false;
    }

    // First pass: read-only scan of direct call sites and assign deterministic
    // clone names.  Call sites inside a caller whose local scope shadows the
    // callee name are rejected.
    let mut clone_for: HashMap<(String, Vec<Option<i128>>), String> = HashMap::new();
    let mut clones: Vec<(String, String, Vec<Option<i128>>)> = Vec::new();
    let mut per_target: HashMap<String, usize> = HashMap::new();
    for d in &prog.decls {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &f.body else { continue };
        let mut caller_locals = HashSet::new();
        for p in &f.params {
            if let Some(n) = &p.name {
                caller_locals.insert(n.name.to_string());
            }
        }
        collect_local_names_block(body, &mut caller_locals);
        visit_calls_block(body, &mut |callee, _call, args| {
            let Expr::Ident { name, .. } = callee else {
                return;
            };
            let callee_name = name.name.as_str();
            if caller_locals.contains(callee_name) {
                return;
            }
            let Some(t) = targets.get(callee_name) else {
                return;
            };
            if args.len() != t.params.len() {
                return;
            }
            let mut key: Vec<Option<i128>> = Vec::with_capacity(t.params.len());
            let mut any = false;
            for (i, a) in args.iter().enumerate() {
                let v = if t.specializable[i] {
                    specializable_arg_value(a, &t.param_tys[i])
                } else {
                    None
                };
                if v.is_some() {
                    any = true;
                }
                key.push(v);
            }
            if !any {
                return;
            }
            let map_key = (callee_name.to_string(), key.clone());
            if clone_for.contains_key(&map_key) {
                return;
            }
            if clones.len() >= 64 {
                return;
            }
            let cnt = per_target.entry(callee_name.to_string()).or_insert(0);
            if *cnt >= 4 {
                return;
            }
            let mut candidate = format!("__dcc_spec_{}_{}", callee_name, *cnt);
            while all_names.contains(&candidate) || defined_names.contains(&candidate) {
                *cnt += 1;
                candidate = format!("__dcc_spec_{}_{}", callee_name, *cnt);
            }
            *cnt += 1;
            defined_names.insert(candidate.clone());
            all_names.insert(candidate.clone());
            clone_for.insert(map_key, candidate.clone());
            clones.push((candidate, callee_name.to_string(), key));
        });
    }
    if clones.is_empty() {
        return false;
    }

    // Snapshot original functions that need cloning before mutating calls.
    let mut originals: HashMap<String, FuncDecl> = HashMap::new();
    for (_, orig, _) in &clones {
        if originals.contains_key(orig) {
            continue;
        }
        for d in &prog.decls {
            if let Decl::Func(f) = d {
                // 取带体的定义而不是前面的同名原型：只克隆原型会生成一份
                // 无体声明，调用改写后留下 undefined reference。
                if f.body.is_some() && f.name.name.as_str() == orig.as_str() {
                    originals.insert(orig.clone(), (**f).clone());
                    break;
                }
            }
        }
    }

    let mut new_decls: Vec<Decl> = Vec::with_capacity(clones.len());
    for (clone_name, orig_name, key) in &clones {
        let Some(orig) = originals.get(orig_name) else {
            continue;
        };
        let Some(t) = targets.get(orig_name) else {
            continue;
        };
        let mut c = orig.clone();
        c.name = Ident {
            name: Sym::intern(clone_name),
            span: orig.name.span.clone(),
        };
        c.is_static = true;
        c.is_inline = false;
        c.is_always_inline = false;
        c.is_flatten = false;
        // Keep external-origin specialized clones out of the inliner so
        // caller-side constant folding (notably __builtin_constant_p) cannot
        // leak literal arguments into a specialization that was only cloned
        // on a different controlling parameter. Small static clones stay
        // inlinable at -O2 so their constant-specialized dead branches fold
        // away; large clones are kept out so a single call site does not
        // duplicate a large body into every caller, and -O3 aggressive/arm
        // inlining of clones is suppressed entirely (SQLite 2.3 MB -> 4.6 MB
        // and several times compile time when clones were re-inlined).
        let clone_nodes = c.body.as_ref().map_or(0, |b| {
            b.items
                .iter()
                .map(crate::opt::item_node_count)
                .sum::<usize>()
        });
        c.is_noinline = level >= 3
            || !orig.is_static
            || clone_nodes > 64
            || crate::opt::giant_amalgamation_tu();
        c.is_extern = false;
        c.section = None;
        c.is_weak = false;
        c.visibility = None;
        c.alias_name = None;
        c.ifunc_resolver = None;
        let mut subst = HashMap::new();
        for (i, v) in key.iter().enumerate() {
            if let Some(val) = v {
                if let Some(Some(pname)) = t.params.get(i) {
                    let ty = t.param_tys[i].clone();
                    let expr = if matches!(ty, Type::Ptr(_)) && *val == 0 {
                        Expr::Cast {
                            ty: ty.clone(),
                            e: Box::new(Expr::Int {
                                v: 0,
                                span: orig.span.clone(),
                                ty: Type::Int,
                            }),
                            span: orig.span.clone(),
                        }
                    } else {
                        Expr::Int {
                            v: *val,
                            span: orig.span.clone(),
                            ty,
                        }
                    };
                    subst.insert(pname.clone(), expr);
                }
            }
        }
        if let Some(body) = &mut c.body {
            substitute_params_block(body, &subst);
        }
        new_decls.push(Decl::Func(Box::new(c)));
    }

    // Second pass: rewrite matching direct calls in pre-existing functions.
    let original_count = prog.decls.len();
    for d in prog.decls.iter_mut().take(original_count) {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &mut f.body else { continue };
        let mut caller_locals = HashSet::new();
        for p in &f.params {
            if let Some(n) = &p.name {
                caller_locals.insert(n.name.to_string());
            }
        }
        collect_local_names_block(body, &mut caller_locals);
        let targets_ref = &targets;
        let clone_for_ref = &clone_for;
        let caller_locals_ref = &caller_locals;
        visit_calls_mut_block(body, &mut |callee, args| {
            let Expr::Ident { name, .. } = callee else {
                return;
            };
            let callee_name = name.name.as_str().to_string();
            if caller_locals_ref.contains(&callee_name) {
                return;
            }
            let Some(t) = targets_ref.get(&callee_name) else {
                return;
            };
            if args.len() != t.params.len() {
                return;
            }
            let mut key: Vec<Option<i128>> = Vec::with_capacity(t.params.len());
            for (i, a) in args.iter().enumerate() {
                key.push(if t.specializable[i] {
                    specializable_arg_value(a, &t.param_tys[i])
                } else {
                    None
                });
            }
            if let Some(clone_name) = clone_for_ref.get(&(callee_name.clone(), key)) {
                if let Expr::Ident { name, .. } = callee {
                    name.name = Sym::intern(clone_name);
                }
            }
        });
    }

    prog.decls.extend(new_decls);
    true
}

/// Extra admission guard for aggressive -O3 inlining of non-static
/// definitions: reject bodies whose control flow or storage shape is known to
/// interact badly with statement-expression splicing or external symbol
/// preservation (weak symbols, switches/labels/gotos, asm/VLA, observable
/// writes, static locals).
/// Metadata/body-hazard checks for cloning a function body into a caller.
/// Unlike `aggressive_inline_body_ok`, this does not require the body to be
/// side-effect-free: a single-call-site small helper with local stores and
/// memory reads is still safe to splice at its caller.
pub(crate) fn inline_clone_body_ok(f: &FuncDecl) -> bool {
    let Some(body) = &f.body else { return false };
    !(f.is_weak
        || f.visibility.is_some()
        || f.is_noinline
        || f.is_variadic
        || f.is_nested
        || f.is_old_style
        || f.is_naked
        || f.is_constructor
        || f.is_destructor
        || f.is_always_inline
        || f.is_inline
        || f.alias_name.is_some()
        || f.ifunc_resolver.is_some()
        || f.asm_label.is_some()
        || f.returns_twice
        || f.is_noreturn
        || body_has_clone_hazard(body))
}

pub(crate) fn aggressive_inline_body_ok(f: &FuncDecl) -> bool {
    if !inline_clone_body_ok(f) {
        return false;
    }
    let Some(body) = &f.body else { return false };
    let empty = HashSet::new();
    let scan = scan_function(f, body, &empty, &empty);
    scan.local_no_write && !scan.unknown_call
}

fn type_has_clone_vla(ty: &Type) -> bool {
    match ty {
        Type::Array(inner, size) => {
            matches!(size, crate::ast::ArraySize::Var(_)) || type_has_clone_vla(&inner.base)
        },
        Type::Ptr(inner)
        | Type::Atomic(inner)
        | Type::Complex(inner)
        | Type::Imaginary(inner)
        | Type::Vector(inner, _) => type_has_clone_vla(&inner.base),
        _ => false,
    }
}

fn body_has_clone_hazard(b: &Block) -> bool {
    b.items.iter().any(item_has_clone_hazard)
}

fn item_has_clone_hazard(it: &BlockItem) -> bool {
    match it {
        BlockItem::Decl(Decl::Func(_)) => true,
        BlockItem::Decl(Decl::Var(v)) => {
            v.is_static
                || v.is_thread_local
                || v.cleanup_fn.is_some()
                || v.register_name.is_some()
                || v.alias_name.is_some()
                || v.asm_label.is_some()
                || type_has_clone_vla(&v.ty)
                || v.init.as_ref().is_some_and(expr_has_clone_hazard)
        },
        BlockItem::Stmt(s) => stmt_has_clone_hazard(s),
        _ => false,
    }
}

fn stmt_has_clone_hazard(s: &Stmt) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_has_clone_hazard(e),
        Stmt::Return { val, .. } => val.as_ref().is_some_and(expr_has_clone_hazard),
        // The existing constant-switch/goto reconstruction has conservative
        // prelude/label semantics; keep specialized clones out of those shapes.
        Stmt::Switch { .. }
        | Stmt::Label { .. }
        | Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. }
        | Stmt::Invoke { .. }
        | Stmt::EhLandingPad { .. }
        | Stmt::AsmGoto { .. } => true,
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_clone_hazard(cond)
                || stmt_has_clone_hazard(then_)
                || else_.as_ref().is_some_and(|e| stmt_has_clone_hazard(e))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_has_clone_hazard(cond) || stmt_has_clone_hazard(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().is_some_and(|i| stmt_has_clone_hazard(i))
                || cond.as_ref().is_some_and(|e| expr_has_clone_hazard(e))
                || step.as_ref().is_some_and(|e| expr_has_clone_hazard(e))
                || stmt_has_clone_hazard(body)
        },
        Stmt::Block { b, .. } => body_has_clone_hazard(b),
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => false,
    }
}

fn expr_has_clone_hazard(e: &Expr) -> bool {
    match e {
        Expr::AsmExpr { .. } | Expr::VaArg { .. } | Expr::VaArgPack { .. } => true,
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            expr_has_clone_hazard(l) || expr_has_clone_hazard(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_clone_hazard(cond)
                || expr_has_clone_hazard(then_)
                || expr_has_clone_hazard(else_)
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. } => expr_has_clone_hazard(e),
        Expr::Call { callee, args, .. } => {
            let builtin_constp = matches!(
                callee.as_ref(),
                Expr::Ident { name, .. } if name.name.as_str() == "__builtin_constant_p"
            );
            builtin_constp
                || expr_has_clone_hazard(callee)
                || args.iter().any(expr_has_clone_hazard)
        },
        Expr::StmtExpr { block, .. } => body_has_clone_hazard(block),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(e) => expr_has_clone_hazard(e),
                InitItem::Designated { value, .. } => expr_has_clone_hazard(value),
            })
        },
        Expr::Offsetof { data, .. } => data.indices.iter().any(|e| expr_has_clone_hazard(e)),
        _ => false,
    }
}

fn is_integer_specializable(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Int128
            | Type::UInt128
            | Type::BitInt { .. }
            | Type::Enum(..)
    )
}

/// Null pointer literals (including the usual `(void *)0` cast from `NULL`)
/// are safe and profitable to specialize for pointer parameters that control
/// a branch.  Non-zero pointer constants are intentionally not specialized.
fn const_null_pointer_value(e: &Expr) -> Option<i128> {
    match e {
        Expr::Int { v: 0, .. } => Some(0),
        Expr::Cast { e, .. } => const_null_pointer_value(e),
        _ => None,
    }
}

fn specializable_arg_value(e: &Expr, ty: &Type) -> Option<i128> {
    if matches!(ty, Type::Ptr(_)) {
        const_null_pointer_value(e)
    } else if is_integer_specializable(ty) {
        const_literal_value(e)
    } else {
        None
    }
}

/// Delete discarded calls to `removable_unused` functions.
pub fn fold_unused_pure_calls(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let summary = analyze(prog);
    let mut changed = false;
    for d in &mut prog.decls {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &mut f.body else { continue };
        let mut caller_locals = HashSet::new();
        for p in &f.params {
            if let Some(n) = &p.name {
                caller_locals.insert(n.name.to_string());
            }
        }
        collect_local_names_block(body, &mut caller_locals);
        changed |= fold_pure_calls_block(body, &summary, &caller_locals);
    }
    changed
}

fn callee_pure_removable(
    callee: &Expr,
    args: &[Expr],
    summary: &ModuleSummary,
    caller_locals: &HashSet<String>,
) -> bool {
    let Expr::Ident { name, .. } = callee else {
        return false;
    };
    let n = name.name.as_str();
    if caller_locals.contains(n) {
        return false;
    }
    if !summary
        .funcs
        .get(n)
        .is_some_and(|s| s.has_body && s.removable_unused)
    {
        return false;
    }
    args.iter().all(is_simple_arg_expr)
}

fn fold_pure_calls_block(
    b: &mut Block,
    summary: &ModuleSummary,
    caller_locals: &HashSet<String>,
) -> bool {
    let mut changed = false;
    let mut out = Vec::with_capacity(b.items.len());
    for mut it in std::mem::take(&mut b.items) {
        match &mut it {
            BlockItem::Stmt(s) => {
                if let Stmt::Expr {
                    e: Expr::Call { callee, args, .. },
                    ..
                } = s
                {
                    if callee_pure_removable(callee, args, summary, caller_locals) {
                        changed = true;
                        continue;
                    }
                }
                if fold_pure_calls_stmt(s, summary, caller_locals) {
                    changed = true;
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &mut f.body {
                    if fold_pure_calls_block(body, summary, caller_locals) {
                        changed = true;
                    }
                }
            },
            _ => {},
        }
        out.push(it);
    }
    b.items = out;
    changed
}

fn fold_pure_calls_stmt(
    s: &mut Stmt,
    summary: &ModuleSummary,
    caller_locals: &HashSet<String>,
) -> bool {
    match s {
        // A discarded call in a single-statement body (`if (c) f();`) is
        // replaced by an empty block; value-position calls are never touched.
        Stmt::Expr { e, span } => {
            if let Expr::Call { callee, args, .. } = e {
                if callee_pure_removable(callee, args, summary, caller_locals) {
                    let empty = Block {
                        items: Vec::new(),
                        span: span.clone(),
                    };
                    *s = Stmt::Block {
                        b: empty,
                        span: span.clone(),
                    };
                    return true;
                }
            }
            if let Expr::StmtExpr { block, .. } = e {
                return fold_pure_calls_block(block, summary, caller_locals);
            }
            false
        },
        Stmt::If { then_, else_, .. } => {
            let mut ch = fold_pure_calls_stmt(then_, summary, caller_locals);
            if let Some(el) = else_ {
                ch |= fold_pure_calls_stmt(el, summary, caller_locals);
            }
            ch
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            fold_pure_calls_stmt(body, summary, caller_locals)
        },
        Stmt::For { init, body, .. } => {
            let mut ch = false;
            if let Some(i) = init {
                ch |= fold_pure_calls_stmt(i, summary, caller_locals);
            }
            ch |= fold_pure_calls_stmt(body, summary, caller_locals);
            ch
        },
        Stmt::Block { b, .. } => fold_pure_calls_block(b, summary, caller_locals),
        Stmt::Switch { cases, prelude, .. } => {
            let mut ch = false;
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    ch |= fold_pure_calls_stmt(st, summary, caller_locals);
                }
            }
            for c in cases {
                ch |= fold_pure_calls_block(&mut c.body, summary, caller_locals);
            }
            ch
        },
        Stmt::Label { stmt, .. } => fold_pure_calls_stmt(stmt, summary, caller_locals),
        Stmt::Invoke { call, .. } => fold_pure_calls_stmt(call, summary, caller_locals),
        _ => false,
    }
}
