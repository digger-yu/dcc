//! 直线代码上的「等值事实」传播，供条件折叠使用。
//!
//! 只服务一类判据：`LV = RHS;` 之后，`LV == RHS` 恒真、`LV != RHS` 恒假。
//! 典型现场 `gcc.dg/tree-ssa/20041008-1.c`：
//!
//! ```c
//! baz (&a);
//! if (i > 10) a.x = i; else a.x = i;
//! if (a.x != i) link_error ();   /* 两支给的是同一个值 ⇒ 恒假 */
//! ```
//!
//! 保守面（宁可不折，不许折错）：
//! - 只把「纯表达式」（标识符 / 成员链 / 常量下标 / 整型常量）记进事实表，
//!   带运算的右值一律不记；
//! - 任何函数调用清空事实表（被调方可以写穿任意可达对象），取地址只杀相关项；
//! - `if` 两支合流只保留**两侧完全相同**的事实，循环体从空表开始；
//! - 函数体里有 `goto`/标号就整个跳过（直线性质不再成立）。

use crate::ast::*;
use crate::diagnostics::Span;
use std::collections::HashMap;

/// `lvalue-键 -> 右值-键`。键是纯表达式的规范文本（见 [`key`]）。
type Env = HashMap<String, String>;

pub fn run(module: &mut crate::ir::Module) -> bool {
    let prog = module.source_mut();
    let mut changed = false;
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else {
            continue;
        };
        let Some(body) = f.body.as_mut() else {
            continue;
        };
        let mut env = Env::new();
        changed |= walk_block(body, &mut env);
    }
    changed
}

fn has_goto_or_label(items: &[BlockItem]) -> bool {
    items.iter().any(|it| match it {
        BlockItem::Stmt(s) => stmt_has_goto_or_label(s),
        BlockItem::Decl(Decl::Func(f)) => {
            f.body.as_ref().is_some_and(|b| has_goto_or_label(&b.items))
        },
        BlockItem::Decl(_) => false,
    })
}

fn stmt_has_goto_or_label(s: &Stmt) -> bool {
    match s {
        Stmt::Goto { .. } | Stmt::Label { .. } => true,
        Stmt::If { then_, else_, .. } => {
            stmt_has_goto_or_label(then_)
                || else_.as_ref().is_some_and(|e| stmt_has_goto_or_label(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            stmt_has_goto_or_label(body)
        },
        Stmt::Block { b, .. } => has_goto_or_label(&b.items),
        Stmt::Switch { prelude, cases, .. } => {
            has_goto_or_label(prelude) || cases.iter().any(|c| has_goto_or_label(&c.body.items))
        },
        _ => false,
    }
}

/// 纯表达式的规范键。返回 `None` 表示「这个右值不配进事实表」。
///
/// 为什么不支持 `Cast`：`a.x = (long) i;` 之后再比 `a.x != i` 未必等值
/// （截断/符号扩展），按类型无关的文本键比较会折错。
fn key(e: &Expr) -> Option<String> {
    match e {
        Expr::Int { v, .. } => Some(format!("#{v}")),
        Expr::Char { v, .. } => Some(format!("#c{v}")),
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        Expr::Member {
            expr,
            field,
            is_arrow,
            ..
        } => {
            let base = key(expr)?;
            Some(if *is_arrow {
                format!("{base}->{}", field.name)
            } else {
                format!("{base}.{}", field.name)
            })
        },
        Expr::Index { arr, idx, .. } => Some(format!("{}[{}]", key(arr)?, key(idx)?)),
        _ => None,
    }
}

fn is_lvalue(e: &Expr) -> bool {
    matches!(e, Expr::Ident { .. } | Expr::Member { .. } | Expr::Index { .. })
}

/// 两个键是否指涉同一块存储（`a` 与 `a.x` / `a[0]`）。
fn related(a: &str, b: &str) -> bool {
    let sub = |base: &str, full: &str| {
        full == base
            || full.starts_with(&format!("{base}."))
            || full.starts_with(&format!("{base}->"))
            || full.starts_with(&format!("{base}["))
    };
    sub(a, b) || sub(b, a)
}

fn kill(env: &mut Env, k: &str) {
    // 既要删「以 k 为左值」的事实，也要删「右值引用了 k」的事实：
    // `old = db->flags; db->flags &= mask; if (old != db->flags)` 里，
    // 后者记录的是 `old -> db->flags`，被改写的是右值端。只按 key 删会把
    // 这条事实留下，条件随即被折成恒假（SQLite `sqlite3_db_config` 的
    // `SQLITE_DBCONFIG_ENABLE_VIEW` 因此失效）。
    env.retain(|kk, vv| !related(kk, k) && !related(vv, k));
}

fn walk_block(b: &mut Block, env: &mut Env) -> bool {
    walk_items(&mut b.items, env)
}

fn walk_items(items: &mut Vec<BlockItem>, env: &mut Env) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < items.len() {
        let mut collapsed = false;
        match &mut items[i] {
            BlockItem::Stmt(s) => {
                changed |= walk_stmt(s, env);
                collapsed = is_placeholder(s);
            },
            BlockItem::Decl(Decl::Var(v)) => {
                // 新声明遮蔽同名事实；初值里的副作用照旧传播。
                kill(env, &v.name.name);
                if let Some(init) = v.init.as_mut() {
                    changed |= walk_expr(init, env);
                    if let Some(rk) = key(init) {
                        env.insert(v.name.name.to_string(), rk);
                    }
                }
            },
            BlockItem::Decl(_) => env.clear(),
        }
        if collapsed {
            // 整条 `if` 塌缩成空语句后要把这条 item 摘掉：留着它，空体判定
            // （`fold_empty_void_calls` 看 `items.is_empty()`）就永远不成立，
            // 内核那种「恒假分支折掉后才露出空体」的 void 助手吸收不到
            // （fixtures/c/empty_void_call_absorbed.c 的第 4 条）。
            items.remove(i);
            changed = true;
        } else {
            i += 1;
        }
    }
    changed
}

/// 塌缩后的占位语句（空块语句）。源码里裸的 `{ }` 同样无害，一并摘掉。
fn is_placeholder(s: &Stmt) -> bool {
    matches!(s, Stmt::Block { b, .. } if b.items.is_empty())
}

fn empty_stmt() -> Stmt {
    Stmt::Block {
        b: Block {
            items: Vec::new(),
            span: Span::point("", 0, 0),
        },
        span: Span::point("", 0, 0),
    }
}

fn walk_stmt(s: &mut Stmt, env: &mut Env) -> bool {
    if matches!(s, Stmt::If { .. }) {
        return walk_if(s, env);
    }
    match s {
        Stmt::Expr { e, .. } => walk_expr(e, env),
        Stmt::Return { val, .. } => {
            let mut changed = false;
            if let Some(v) = val.as_mut() {
                changed |= walk_expr(v, env);
            }
            changed
        },
        // 循环体可能执行任意轮：进体前把一切事实作废，出循环后同样不留。
        Stmt::While { cond, body, .. } => {
            let mut changed = walk_expr(cond, env);
            let mut body_env = Env::new();
            changed |= walk_stmt(body, &mut body_env);
            env.clear();
            changed
        },
        Stmt::Do { body, cond, .. } => {
            let mut body_env = Env::new();
            let mut changed = walk_stmt(body, &mut body_env);
            changed |= walk_expr(cond, &mut body_env);
            env.clear();
            changed
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut changed = false;
            if let Some(i) = init.as_deref_mut() {
                changed |= walk_stmt(i, env);
            }
            if let Some(c) = cond.as_mut() {
                changed |= walk_expr(c, env);
            }
            let mut body_env = Env::new();
            changed |= walk_stmt(body, &mut body_env);
            if let Some(st) = step.as_mut() {
                changed |= walk_expr(st, &mut body_env);
            }
            env.clear();
            changed
        },
        Stmt::Block { b, .. } => walk_block(b, env),
        // 标号是潜在的跳转入口：到达它时不知道从哪儿来，事实全部作废。
        Stmt::Label { stmt, .. } => {
            env.clear();
            walk_stmt(stmt, env)
        },
        Stmt::Goto { .. } | Stmt::GotoIndirect { .. } => {
            env.clear();
            false
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            let mut changed = walk_expr(expr, env);
            let mut pre_env = env.clone();
            changed |= walk_items(prelude, &mut pre_env);
            for c in cases.iter_mut() {
                let mut case_env = env.clone();
                changed |= walk_block(&mut c.body, &mut case_env);
            }
            env.clear();
            changed
        },
        // 内联汇编视作任意写（它可以把任何对象的地址塞进约束里）。
        Stmt::AsmGoto { .. } => {
            env.clear();
            false
        },
        _ => false,
    }
}

/// `if` 单独拿出来：条件折成常量后要能把**整条语句**塌缩成保留臂，
/// 只改条件不够 —— `function_inline` 之后内联会往臂里插标签，下游的
/// `fold_constant_branches` 见标签就拒绝删臂（`20041008-1.c` 的 `main` 现场）。
fn walk_if(s: &mut Stmt, env: &mut Env) -> bool {
    let Stmt::If {
        mut cond,
        mut then_,
        mut else_,
        span,
    } = std::mem::replace(s, empty_stmt())
    else {
        return false;
    };
    let mut changed = walk_expr(&mut cond, env);
    changed |= fold_cond(&mut cond, env);
    match const_truth(&cond) {
        Some(v) => {
            // 要丢掉的那一臂里若藏着标号/跳转，可能有 goto 从别处跳进去：不塌缩。
            let droppable = if v {
                else_.as_ref().is_none_or(|e| !stmt_has_goto_or_label(e))
            } else {
                !stmt_has_goto_or_label(&then_)
            };
            if !droppable {
                *s = Stmt::If {
                    cond,
                    then_,
                    else_,
                    span,
                };
                return changed;
            }
            if v {
                changed |= walk_stmt(&mut then_, env);
                *s = *then_;
            } else if let Some(e) = else_.as_mut() {
                changed |= walk_stmt(e, env);
                *s = std::mem::replace(e.as_mut(), empty_stmt());
            } else {
                *s = empty_stmt();
            }
        },
        None => {
            let mut then_env = env.clone();
            changed |= walk_stmt(&mut then_, &mut then_env);
            let mut else_env = env.clone();
            if let Some(e) = else_.as_mut() {
                changed |= walk_stmt(e, &mut else_env);
            }
            // 合流：只留两支都相同的事实。
            *env = then_env
                .into_iter()
                .filter(|(k, v)| else_env.get(k) == Some(v))
                .collect();
            *s = Stmt::If {
                cond,
                then_,
                else_,
                span,
            };
        },
    }
    changed
}

fn walk_expr(e: &mut Expr, env: &mut Env) -> bool {
    match e {
        Expr::Assign { l, r, .. } => {
            let mut changed = walk_expr(r, env);
            let lk = if is_lvalue(l) { key(l) } else { None };
            match (lk, key(r)) {
                // `LV = RHS`（复合赋值在 AST 里已展开成运算，右值不是纯表达式 ⇒ 落下面一支）
                (Some(lk), Some(rk)) if rk != lk => {
                    kill(env, &lk);
                    env.insert(lk, rk);
                },
                (Some(lk), _) => kill(env, &lk),
                (None, _) => env.clear(),
            }
            changed |= false;
            changed
        },
        Expr::Call { callee, args, .. } => {
            let mut changed = walk_expr(callee, env);
            for a in args.iter_mut() {
                changed |= walk_expr(a, env);
            }
            // 被调方可能写穿任何可达对象。
            env.clear();
            changed
        },
        Expr::AddrOf { e, .. } => {
            if let Some(k) = key(e) {
                kill(env, &k);
            } else {
                env.clear();
            }
            false
        },
        Expr::Binop { l, r, .. } => walk_expr(l, env) | walk_expr(r, env),
        Expr::Unary { e, .. } => walk_expr(e, env),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let mut changed = walk_expr(cond, env);
            let mut a = env.clone();
            changed |= walk_expr(then_, &mut a);
            let mut b = env.clone();
            changed |= walk_expr(else_, &mut b);
            *env = a.into_iter().filter(|(k, v)| b.get(k) == Some(v)).collect();
            changed
        },
        Expr::Index { arr, idx, .. } => walk_expr(arr, env) | walk_expr(idx, env),
        Expr::Member { expr, .. } => walk_expr(expr, env),
        Expr::Deref { e, .. } => {
            walk_expr(e, env);
            // 指针写：不知道落点，全清。
            env.clear();
            false
        },
        Expr::Cast { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. } => walk_expr(e, env),
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => {
            let changed = walk_expr(e, env);
            match key(e) {
                Some(k) => kill(env, &k),
                None => env.clear(),
            }
            changed
        },
        Expr::Comma { l, r, .. } => walk_expr(l, env) | walk_expr(r, env),
        // 内联 asm 的输出是「不可见」的写：`"=r"(x)` 直接改 x、`"+m"(*p)` 写穿
        // 内存。旧实现落到 `_ => false`，事实会穿过 asm（`int r = 0; asm(.."=r"(r));
        // int a = r;` 里仍认为 a == 0）。
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            let mut changed = false;
            for i in inputs.iter_mut() {
                changed |= walk_expr(i, env);
            }
            for o in outputs.iter_mut() {
                changed |= walk_expr(o, env);
                match key(o) {
                    Some(k) => kill(env, &k),
                    None => env.clear(),
                }
            }
            changed
        },
        // 语句表达式里的块不经本 pass 分析，里面的写看不见：等值事实整张作废。
        Expr::StmtExpr { .. } => {
            env.clear();
            false
        },
        _ => false,
    }
}

fn const_truth(e: &Expr) -> Option<bool> {
    match e {
        Expr::Int { v, .. } => Some(*v != 0),
        _ => None,
    }
}

/// 把 `LV == RHS` / `LV != RHS` 折成常量（两侧都与事实表里的一对键同形）。
fn fold_cond(cond: &mut Expr, env: &Env) -> bool {
    let Expr::Binop { op, l, r, .. } = cond else {
        return false;
    };
    if !matches!(op, BinOp::EqEq | BinOp::Ne) {
        return false;
    }
    let (Some(lk), Some(rk)) = (key(l), key(r)) else {
        return false;
    };
    let equal = env.get(&lk) == Some(&rk) || env.get(&rk) == Some(&lk);
    if !equal {
        return false;
    }
    let v = if *op == BinOp::EqEq { 1 } else { 0 };
    *cond = Expr::Int {
        v,
        span: Span::point("", 0, 0),
        ty: Type::Int,
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_if_cond(src: &str) -> Expr {
        let (prog, diags) = crate::parser::parse(src.as_bytes(), "equal-prop.c");
        assert!(!diags
            .iter()
            .any(|d| d.sev == crate::diagnostics::Severity::Error));
        let (mut module, _) = crate::ir::lower(prog).expect("lower");
        run(&mut module);
        let prog = module.source();
        let body = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == "f" => f.body.as_ref(),
                _ => None,
            })
            .expect("function f")
            .clone();
        body.items
            .into_iter()
            .find_map(|it| match it {
                BlockItem::Stmt(Stmt::If { cond, .. }) => Some(cond),
                _ => None,
            })
            .expect("if statement")
    }

    /// 改写事实的右值端必须让 `old -> obj.field` 失效；否则旧值比较会被折成恒假。
    #[test]
    fn changing_rhs_end_invalidates_equality_fact() {
        let cond = first_if_cond(
            "struct S { int x; };
             int f(struct S *s) {
               int old = s->x;
               s->x += 1;
               if (old != s->x) return 1;
               return 0;
             }",
        );
        assert!(
            matches!(cond, Expr::Binop { op: BinOp::Ne, .. }),
            "old 与 s->x 已不再等值, 条件不能被折: {cond:?}"
        );
    }

    #[test]
    fn plain_store_invalidates_equality_fact() {
        let cond = first_if_cond(
            "struct S { int x; };
             int f(struct S *s) {
               int old = s->x;
               s->x = 5;
               if (old != s->x) return 1;
               return 0;
             }",
        );
        assert!(
            matches!(cond, Expr::Binop { op: BinOp::Ne, .. }),
            "s->x 被重写后 old 不再等于它, 条件不能被折: {cond:?}"
        );
    }
}
