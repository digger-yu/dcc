// src/ssa/scope_rename.rs - 严格 SSA 通道前的同名异型局部唯一化
//
// 为什么必须做：parser 只重命名「嵌套块遮蔽外层」的局部；兄弟块（典型是
// switch 的相邻 case 各自带 `{}`）里的同名声明互不遮蔽，于是 collect_local_decls
// 看到同一基名对应两种类型（VdbeExec 的 `int i` / `i64 i`、`int n` / `u32 n`）。
// SSA 按基名建版本、重建只发一条声明，宽度/符号不同就会被压成窄的那一种 ——
// 静默错值。这里在严格通道构建 IR 之前克隆一份 AST，按词法作用域把**冲突名字**
// 的每个自动存储局部声明改成唯一名，并同步改写该作用域内的引用；原 AST 不动
// （strict 构建拒收时仍能原样退回）。

use std::collections::{HashMap, HashSet};

use crate::ast::{Block, BlockItem, Decl, Designator, Expr, InitItem, Stmt};

pub(crate) fn rename_conflicting_locals(body: &mut Block, conflicts: &HashSet<String>) {
    let mut r = Renamer {
        conflicts,
        counter: 0,
        scopes: Vec::new(),
    };
    r.push_scope();
    r.items(&mut body.items);
    r.pop_scope();
}

struct Renamer<'a> {
    conflicts: &'a HashSet<String>,
    counter: u32,
    scopes: Vec<HashMap<String, String>>,
}

impl Renamer<'_> {
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }
    fn lookup(&self, name: &str) -> Option<String> {
        self.scopes.iter().rev().find_map(|m| m.get(name).cloned())
    }

    fn items(&mut self, items: &mut [BlockItem]) {
        for item in items {
            match item {
                BlockItem::Stmt(s) => self.stmt(s),
                BlockItem::Decl(Decl::Var(v)) => {
                    let old = v.name.name.to_string();
                    if !v.is_extern && !v.is_static && self.conflicts.contains(&old) {
                        let new = loop {
                            let cand = format!("{old}__dcc_s{}", self.counter);
                            self.counter += 1;
                            if !self.conflicts.contains(&cand) {
                                break cand;
                            }
                        };
                        v.name.name = new.clone().into();
                        self.scopes
                            .last_mut()
                            .expect("scope stack 非空")
                            .insert(old, new);
                    }
                    if let Some(init) = &mut v.init {
                        self.expr(init);
                    }
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    if let Some(b) = &mut f.body {
                        self.push_scope();
                        self.items(&mut b.items);
                        self.pop_scope();
                    }
                },
                _ => {},
            }
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => self.expr(e),
            Stmt::Return { val: None, .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Fallthrough { .. }
            | Stmt::Goto { .. } => {},
            Stmt::Block { b, .. } => {
                self.push_scope();
                self.items(&mut b.items);
                self.pop_scope();
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                self.expr(cond);
                self.stmt(then_);
                if let Some(e) = else_ {
                    self.stmt(e);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
                self.expr(cond);
                self.stmt(body);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                // for 初始化里的声明作用域覆盖 cond/step/body。
                self.push_scope();
                if let Some(i) = init {
                    if let Stmt::Block { b, .. } = i.as_mut() {
                        self.items(&mut b.items);
                    } else {
                        self.stmt(i);
                    }
                }
                if let Some(c) = cond {
                    self.expr(c);
                }
                if let Some(st) = step {
                    self.expr(st);
                }
                self.stmt(body);
                self.pop_scope();
            },
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                self.expr(expr);
                self.push_scope();
                self.items(prelude);
                for c in cases.iter_mut() {
                    if let Some(v) = &mut c.val {
                        self.expr(v);
                    }
                    if let Some(r) = &mut c.range_end {
                        self.expr(r);
                    }
                    // C switch cases share the switch block scope: a
                    // declaration in one case is visible in later cases.
                    self.items(&mut c.body.items);
                }
                self.pop_scope();
            },
            Stmt::Label { stmt, .. } => self.stmt(stmt),
            Stmt::GotoIndirect { expr, .. } => self.expr(expr),
            Stmt::AsmGoto { data, .. } => {
                let crate::ast::AsmGotoPayload {
                    outputs, inputs, ..
                } = &mut **data;
                for o in outputs {
                    self.expr(o);
                }
                for i in inputs {
                    self.expr(i);
                }
            },
            Stmt::Invoke { call, .. } => self.stmt(call),
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                self.expr(object);
                self.expr(selector);
            },
        }
    }

    fn designator(&mut self, d: &mut Designator) {
        match d {
            Designator::Index(e) => self.expr(e),
            Designator::Range(l, r) => {
                self.expr(l);
                self.expr(r);
            },
            Designator::Chain(items) => {
                for item in items {
                    self.designator(item);
                }
            },
            Designator::Field(_) => {},
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident { name, .. } => {
                if let Some(new) = self.lookup(&name.name) {
                    name.name = new.into();
                }
            },
            Expr::Binop { l, r, .. }
            | Expr::Assign { l, r, .. }
            | Expr::Comma { l, r, .. }
            | Expr::Index { arr: l, idx: r, .. } => {
                self.expr(l);
                self.expr(r);
            },
            Expr::Call { callee, args, .. } => {
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Deref { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::AlignofExpr { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::Member { expr: e, .. }
            | Expr::VaArg { ap: e, .. } => self.expr(e),
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                self.expr(cond);
                self.expr(then_);
                self.expr(else_);
            },
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                for i in inits {
                    match i {
                        InitItem::Expr(x) => self.expr(x),
                        InitItem::Designated {
                            value, designator, ..
                        } => {
                            self.expr(value);
                            self.designator(designator);
                        },
                    }
                }
            },
            Expr::StmtExpr { block, .. } => {
                self.push_scope();
                self.items(&mut block.items);
                self.pop_scope();
            },
            Expr::AsmExpr { data, .. } => {
                let crate::ast::AsmPayload {
                    outputs, inputs, ..
                } = &mut **data;
                for o in outputs {
                    self.expr(o);
                }
                for i in inputs {
                    self.expr(i);
                }
            },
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
            | Expr::VaArgPack { .. } => {},
        }
    }
}
