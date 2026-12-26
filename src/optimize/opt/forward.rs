impl PinScan {
    fn items(&mut self, items: &[BlockItem]) {
        for it in items {
            match it {
                BlockItem::Decl(Decl::Var(v)) => {
                    if let (Some(Expr::AddrOf { e: target, .. }), crate::ast::Type::Ptr(_)) =
                        (&v.init, &v.ty)
                    {
                        if let Some(k) = lval_key(target, &Pins::new()) {
                            self.cands.push((v.name.name.to_string(), k));
                        }
                    }
                    if let Some(e) = &v.init {
                        self.expr(e);
                    }
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    if let Some(b) = &f.body {
                        self.items(&b.items);
                    }
                },
                BlockItem::Stmt(s) => self.stmt(s),
                _ => {},
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Block { b, .. } => self.items(&b.items),
            Stmt::Expr { e, .. } => self.expr(e),
            Stmt::Return { val: Some(e), .. } => self.expr(e),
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
                if let Some(i) = init {
                    self.stmt(i);
                }
                if let Some(e) = cond {
                    self.expr(e);
                }
                if let Some(e) = step {
                    self.expr(e);
                }
                self.stmt(body);
            },
            Stmt::Label { stmt, .. } => self.stmt(stmt),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                self.expr(expr);
                for it in prelude {
                    if let BlockItem::Stmt(ss) = it {
                        self.stmt(ss);
                    }
                }
                for c in cases {
                    self.items(&c.body.items);
                }
            },
            Stmt::AsmGoto { .. } => self.asm_seen = true,
            _ => {},
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::AddrOf { e: x, .. } => {
                if let Some(k) = lval_key(x, &Pins::new()) {
                    *self.addr_count.entry(k).or_insert(0) += 1;
                }
                self.expr(x);
                return;
            },
            Expr::Assign { l, r, .. } => {
                if let Expr::Ident { name, .. } = l.as_ref() {
                    *self.writes.entry(name.name.to_string()).or_insert(0) += 1;
                }
                self.expr(l);
                self.expr(r);
                return;
            },
            Expr::PreInc { e: x, .. }
            | Expr::PreDec { e: x, .. }
            | Expr::PostInc { e: x, .. }
            | Expr::PostDec { e: x, .. } => {
                if let Expr::Ident { name, .. } = x.as_ref() {
                    *self.writes.entry(name.name.to_string()).or_insert(0) += 1;
                }
                self.expr(x);
                return;
            },
            Expr::AsmExpr { data, .. } => {
                let crate::ast::AsmPayload {
                    outputs, inputs, ..
                } = &**data;
                self.asm_seen = true;
                for x in outputs.iter().chain(inputs.iter()) {
                    self.expr(x);
                }
                return;
            },
            _ => {},
        }
        // 子表达式递归（只走「可能再出现取地址/写」的那几种）
        match e {
            Expr::Binop { l, r, .. }
            | Expr::Comma { l, r, .. }
            | Expr::Index { arr: l, idx: r, .. } => {
                self.expr(l);
                self.expr(r);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                self.expr(cond);
                self.expr(then_);
                self.expr(else_);
            },
            Expr::Unary { e: x, .. }
            | Expr::Cast { e: x, .. }
            | Expr::Deref { e: x, .. }
            | Expr::Member { expr: x, .. }
            | Expr::SizeofExpr { e: x, .. }
            | Expr::AlignofExpr { e: x, .. } => self.expr(x),
            Expr::Call { callee, args, .. } => {
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
            },
            Expr::StmtExpr { block, .. } => self.items(&block.items),
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                for it in inits {
                    match it {
                        InitItem::Expr(x) => self.expr(x),
                        InitItem::Designated { value, .. } => self.expr(value),
                    }
                }
            },
            _ => {},
        }
    }
}

/// 每个函数里哪些指针局部可以被当成「钉住到某个对象」的别名。
///
/// 只有同时满足下面三条才立：初值是 `&<简单左值>`；这个名字在函数里**再没有被写过**；
/// `&根` 出现的次数恰好等于钉到这个根的指针个数（多出来的那几次就是逃逸 —— 交给了调用、
/// 存进了某个指针、进了内联汇编，那些地方可能把它写到别处去）。
fn build_pins(body: &Block) -> Pins {
    let mut scan = PinScan::default();
    scan.items(&body.items);
    let mut out: Pins = HashMap::new();
    for (name, key) in &scan.cands {
        if scan.writes.get(name).copied().unwrap_or(0) > 0 {
            continue;
        }
        out.insert(name.clone(), key.clone());
    }
    // 逃逸判据：`&根` 的出现次数必须被钉住关系全部解释掉。
    //
    // 这一条也覆盖了内联汇编：操作数里的 `&根` 会被 [`PinScan::expr`] 数进去，多出来的
    // 那次就是逃逸 ⇒ 这个根不出事实。反过来，函数里**别处**的 asm（`_s` 根本不沾）
    // 不该一棍子打死所有钉住关系 —— `build_policy.c` 里 `thread_group_cputime()` 就
    // 满是 `__preempt_count` 一类的 asm，旧写法因此把 `__inlN$_sst = &_s` 也拒了。
    let mut pinned: HashMap<String, usize> = HashMap::new();
    for k in out.values() {
        *pinned.entry(key_root(k).to_string()).or_insert(0) += 1;
    }
    out.retain(|_, k| {
        let root = key_root(k).to_string();
        scan.addr_count.get(&root).copied().unwrap_or(0) == pinned.get(&root).copied().unwrap_or(0)
    });
    if std::env::var_os("DCC_GUARD_TRACE").is_some() {
        eprintln!(
            "GUARD| pins={:?} addr_count={:?} writes={:?} asm={}",
            out, scan.addr_count, scan.writes, scan.asm_seen
        );
    }
    out
}

/// `E != K`（K 是整常量）⇒ `(E 的键, K)`。
fn guard_fact(cond: &Expr, pins: &Pins) -> Option<(String, i128)> {
    let Expr::Binop {
        op: BinOp::Ne,
        l,
        r,
        ..
    } = cond
    else {
        return None;
    };
    if let Ok(v) = const_eval::eval(r) {
        let f = (lval_key(l, pins)?, v);
        if std::env::var_os("DCC_GUARD_TRACE").is_some() {
            eprintln!("GUARD| fact {:?}", f);
        }
        return Some(f);
    }
    if let Ok(v) = const_eval::eval(l) {
        return Some((lval_key(r, pins)?, v));
    }
    None
}

/// 臂体是不是以终止语句收尾（后面的臂因此不可能从它落下来）。
fn case_arm_terminates(b: &Block) -> bool {
    let term = |it: Option<&BlockItem>| {
        matches!(
            it,
            Some(BlockItem::Stmt(
                Stmt::Break { .. }
                    | Stmt::Return { .. }
                    | Stmt::Goto { .. }
                    | Stmt::Continue { .. }
            ))
        )
    };
    match b.items.last() {
        Some(BlockItem::Stmt(Stmt::Block { b: inner, .. })) => term(inner.items.last()),
        other => term(other),
    }
}

/// 丢掉被守卫排除的 case 臂。
fn narrow_switch_cases(
    expr: &Expr,
    cases: &mut Vec<crate::ast::Case>,
    facts: &[(String, i128)],
    pins: &Pins,
) -> bool {
    if facts.is_empty() {
        return false;
    }
    let Some(sel) = lval_key(expr, pins) else {
        return false;
    };
    if std::env::var_os("DCC_GUARD_TRACE").is_some() {
        eprintln!("GUARD| switch sel={sel} facts={:?}", facts);
    }
    let mut drop = vec![false; cases.len()];
    let mut any = false;
    for (i, c) in cases.iter().enumerate() {
        let Some(v) = &c.val else { continue };
        if c.range_end.is_some() {
            continue;
        }
        let Ok(k) = const_eval::eval(v) else { continue };
        if !facts.iter().any(|(fk, fv)| fk == &sel && *fv == k) {
            continue;
        }
        // 孤立臂：首臂，或前一臂以终止语句收尾（否则可能从上一臂落下来）。
        if i > 0 && !case_arm_terminates(&cases[i - 1].body) {
            continue;
        }
        // 臂体里有标号 ⇒ 可能有人 `goto` 跳进去。
        if block_has_label(&c.body) {
            continue;
        }
        drop[i] = true;
        any = true;
    }
    if !any {
        return false;
    }
    let mut i = 0;
    cases.retain(|_| {
        let d = drop[i];
        i += 1;
        !d
    });
    true
}

fn narrow_items(items: &mut [BlockItem], facts: &mut Vec<(String, i128)>, pins: &Pins) -> bool {
    let mut changed = false;
    for it in items.iter_mut() {
        match it {
            BlockItem::Stmt(s) => {
                changed |= narrow_stmt(s, facts, pins);
                facts.retain(|(k, _)| !stmt_may_write_key(s, k, pins));
            },
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    changed |= narrow_expr(e, facts, pins);
                }
                // 声明初值不用再判逃逸：`&根` 出现次数多于「钉住的指针个数」时
                // [`build_pins`] 已经把那个根整个排除在外，根本不会有事实可杀。
            },
            _ => {},
        }
    }
    changed
}

fn narrow_stmt(s: &mut Stmt, facts: &Vec<(String, i128)>, pins: &Pins) -> bool {
    match s {
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            let mut changed = narrow_switch_cases(expr, cases, facts, pins);
            for it in prelude.iter_mut() {
                if let BlockItem::Stmt(ss) = it {
                    changed |= narrow_stmt(ss, facts, pins);
                }
            }
            // 臂体里外面那层事实仍然成立（它们不因选择子改变）。
            let mut inner = facts.clone();
            for c in cases.iter_mut() {
                changed |= narrow_items(&mut c.body.items, &mut inner, pins);
            }
            changed
        },
        Stmt::Block { b, .. } => {
            let mut inner = facts.clone();
            narrow_items(&mut b.items, &mut inner, pins)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut changed = narrow_expr(cond, &mut facts.clone(), pins);
            let mut t = facts.clone();
            if let Some(f) = guard_fact(cond, pins) {
                t.push(f);
            }
            changed |= narrow_stmt(then_, &t, pins);
            if let Some(e) = else_ {
                let ef = facts.clone();
                changed |= narrow_stmt(e, &ef, pins);
            }
            changed
        },
        Stmt::While { cond, body, .. } => {
            let changed = narrow_expr(cond, &mut facts.clone(), pins);
            let mut bf = facts.clone();
            if let Some(f) = guard_fact(cond, pins) {
                bf.push(f);
            }
            changed | narrow_stmt(body, &bf, pins)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut changed = false;
            if let Some(i) = init {
                changed |= narrow_stmt(i, facts, pins);
            }
            let g = match cond {
                Some(c) => {
                    changed |= narrow_expr(c, &mut facts.clone(), pins);
                    guard_fact(c, pins)
                },
                None => None,
            };
            // 体：条件为真才进来，所以事实成立。
            let mut bf = facts.clone();
            if let Some((k, v)) = &g {
                bf.push((k.clone(), *v));
            }
            changed |= narrow_stmt(body, &bf, pins);
            // 步进：条件在**体之前**求值，体里写过 E 的话这里就不成立（C 语义）。
            if let Some(st) = step {
                let mut sf = facts.clone();
                if let Some((k, v)) = &g {
                    if !stmt_may_write_key(body, k, pins) {
                        sf.push((k.clone(), *v));
                    }
                }
                changed |= narrow_expr(st, &mut sf, pins);
            }
            changed
        },
        Stmt::Label { stmt, .. } => narrow_stmt(stmt, facts, pins),
        Stmt::Expr { e, .. } => narrow_expr(e, &mut facts.clone(), pins),
        Stmt::Return { val: Some(e), .. } => narrow_expr(e, &mut facts.clone(), pins),
        _ => false,
    }
}

fn narrow_expr(e: &mut Expr, facts: &mut Vec<(String, i128)>, pins: &Pins) -> bool {
    match e {
        Expr::StmtExpr { block, .. } => narrow_items(&mut block.items, facts, pins),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            let c = narrow_expr(l, facts, pins);
            c | narrow_expr(r, facts, pins)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let mut c = narrow_expr(cond, facts, pins);
            c |= narrow_expr(then_, facts, pins);
            c | narrow_expr(else_, facts, pins)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => narrow_expr(x, facts, pins),
        Expr::Call { callee, args, .. } => {
            let mut c = narrow_expr(callee, facts, pins);
            for a in args {
                c |= narrow_expr(a, facts, pins);
            }
            c
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            let mut c = false;
            for it in inits {
                match it {
                    InitItem::Expr(x) => c |= narrow_expr(x, facts, pins),
                    InitItem::Designated { value, .. } => c |= narrow_expr(value, facts, pins),
                }
            }
            c
        },
        _ => false,
    }
}

/// 本句是否**可能写** `key`，或把这个根交给别人（取地址交给调用/存进指针）。
/// 宁可多答 true（少折一点）；但 false 必须是真的写不到。
fn stmt_may_write_key(s: &Stmt, key: &str, pins: &Pins) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_may_write_key(e, key, pins),
        Stmt::Return { val, .. } => val
            .as_ref()
            .map(|e| expr_may_write_key(e, key, pins))
            .unwrap_or(false),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_may_write_key(cond, key, pins)
                || stmt_may_write_key(then_, key, pins)
                || else_
                    .as_ref()
                    .map(|e| stmt_may_write_key(e, key, pins))
                    .unwrap_or(false)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            expr_may_write_key(cond, key, pins) || stmt_may_write_key(body, key, pins)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .map(|i| stmt_may_write_key(i, key, pins))
                .unwrap_or(false)
                || cond
                    .as_ref()
                    .map(|c| expr_may_write_key(c, key, pins))
                    .unwrap_or(false)
                || step
                    .as_ref()
                    .map(|c| expr_may_write_key(c, key, pins))
                    .unwrap_or(false)
                || stmt_may_write_key(body, key, pins)
        },
        Stmt::Block { b, .. } => block_may_write_key(b, key, pins),
        Stmt::Label { stmt, .. } => stmt_may_write_key(stmt, key, pins),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            expr_may_write_key(expr, key, pins)
                || prelude.iter().any(|it| match it {
                    BlockItem::Stmt(ss) => stmt_may_write_key(ss, key, pins),
                    _ => false,
                })
                || cases
                    .iter()
                    .any(|c| block_may_write_key(&c.body, key, pins))
        },
        // 内联汇编的读写集合看不见：一律当「可能写」。
        Stmt::AsmGoto { .. } => true,
        _ => false,
    }
}

fn block_may_write_key(b: &Block, key: &str, pins: &Pins) -> bool {
    b.items.iter().any(|it| match it {
        BlockItem::Stmt(ss) => stmt_may_write_key(ss, key, pins),
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .map(|e| expr_may_write_key(e, key, pins))
            .unwrap_or(false),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .map(|bb| block_may_write_key(bb, key, pins))
            .unwrap_or(false),
        _ => false,
    })
}

fn expr_may_write_key(e: &Expr, key: &str, pins: &Pins) -> bool {
    let writes_this = |l: &Expr| -> bool {
        match lval_key(l, pins) {
            Some(k) => {
                k == key || key.starts_with(&format!("{k}.")) || k.starts_with(&format!("{key}."))
            },
            None => false,
        }
    };
    match e {
        Expr::Assign { l, r, .. } => {
            // 右边把这个根交出去（`p = &s;`、`x.state = …` 除外）也算可能写。
            writes_this(l)
                || expr_may_write_key(l, key, pins)
                || expr_may_write_key(r, key, pins)
                || expr_addr_of_key(r, key, pins)
        },
        Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => writes_this(x) || expr_may_write_key(x, key, pins),
        Expr::Call { callee, args, .. } => {
            // 把根（或指向它的指针）交给调用：callee 可能写它。
            args.iter().any(|a| expr_addr_of_key(a, key, pins))
                || expr_addr_of_key(callee, key, pins)
                || args.iter().any(|a| expr_may_write_key(a, key, pins))
                || expr_may_write_key(callee, key, pins)
        },
        Expr::AsmExpr { .. } => true,
        Expr::StmtExpr { block, .. } => block.items.iter().any(|it| match it {
            BlockItem::Stmt(ss) => stmt_may_write_key(ss, key, pins),
            BlockItem::Decl(Decl::Var(v)) => v
                .init
                .as_ref()
                .map(|x| expr_may_write_key(x, key, pins))
                .unwrap_or(false),
            _ => false,
        }),
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            expr_may_write_key(l, key, pins) || expr_may_write_key(r, key, pins)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_may_write_key(cond, key, pins)
                || expr_may_write_key(then_, key, pins)
                || expr_may_write_key(else_, key, pins)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => expr_may_write_key(x, key, pins),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => expr_may_write_key(x, key, pins),
                InitItem::Designated { value, .. } => expr_may_write_key(value, key, pins),
            })
        },
        _ => false,
    }
}

/// 表达式里有没有把这个根「交出去」：`&根`，或一个钉到它的指针被当成值用。
fn expr_addr_of_key(e: &Expr, key: &str, pins: &Pins) -> bool {
    let root = key_root(key);
    let mut hit = false;
    walk_expr_ref(e, &mut |x: &Expr| match x {
        Expr::AddrOf { e: t, .. } => {
            if let Some(k) = lval_key(t, pins) {
                if key_root(&k) == root {
                    hit = true;
                }
            }
        },
        Expr::Ident { name, .. } => {
            if let Some(k) = pins.get(name.name.as_str()) {
                if key_root(k) == root {
                    hit = true;
                }
            }
        },
        _ => {},
    });
    hit
}

/// 只读遍历：把 `e` 及其全部子表达式依次交给 `f`。
///
/// **必须穷尽写**（与 `stmt_node_count`/`stmt_max_local_object_bytes` 同一条纪律）：
/// 落进 `_ => {}` 的子表达式在调用方就是「不存在」—— `prune_dead_locals` 据此判
/// 「整函数体一次引用都没有」时，漏一个变体就是把活的声明删掉。实测漏掉
/// `Expr::Real`/`Expr::Imag` 就删掉了 `float _Complex z = …; __real__ z` 里的 `z`
/// （夹具 `vec_cast.c` 的 `check_vector_to_complex` 返回值从 0 变成 7），漏掉
/// `Expr::VaArg`/`Expr::Offsetof` 是同一类。
pub(crate) fn walk_expr_ref<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a Expr)) {
    f(e);
    match e {
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            walk_expr_ref(l, f);
            walk_expr_ref(r, f);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            walk_expr_ref(cond, f);
            walk_expr_ref(then_, f);
            walk_expr_ref(else_, f);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => walk_expr_ref(x, f),
        Expr::Call { callee, args, .. } => {
            walk_expr_ref(callee, f);
            for a in args {
                walk_expr_ref(a, f);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                walk_expr_ref(x, f);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => walk_expr_ref(x, f),
                    InitItem::Designated { designator, value } => {
                        walk_designator_ref(designator, f);
                        walk_expr_ref(value, f);
                    },
                }
            }
        },
        Expr::StmtExpr { block, .. } => walk_block_ref(block, f),
        // 下面这几条以前全部落进 `_ => {}`：它们的子表达式不是「不需要看」，而是
        // 写的时候漏了。`__real__ z` / `__imag__ z` / `va_arg(ap, T)` / `offsetof(T, a[i])`
        // 都是对局部/变量的真实读取。
        Expr::Real { e: x, .. } | Expr::Imag { e: x, .. } | Expr::VaArg { ap: x, .. } => {
            walk_expr_ref(x, f)
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for x in indices {
                walk_expr_ref(x, f);
            }
        },
        // 叶子：没有子表达式。列全而不是靠兜底，新增 `Expr` 变体时这里会直接编不过。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
    }
}

fn walk_designator_ref<'a>(d: &'a crate::ast::Designator, f: &mut dyn FnMut(&'a Expr)) {
    match d {
        crate::ast::Designator::Index(e) => walk_expr_ref(e, f),
        crate::ast::Designator::Range(first, last) => {
            walk_expr_ref(first, f);
            walk_expr_ref(last, f);
        },
        crate::ast::Designator::Chain(parts) => {
            for part in parts {
                walk_designator_ref(part, f);
            }
        },
        crate::ast::Designator::Field(_) => {},
    }
}

pub(crate) fn walk_block_ref<'a>(b: &'a Block, f: &mut dyn FnMut(&'a Expr)) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => walk_stmt_ref(s, f),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    walk_expr_ref(e, f);
                }
            },
            BlockItem::Decl(Decl::Func(ff)) => {
                if let Some(body) = &ff.body {
                    walk_block_ref(body, f);
                }
            },
            _ => {},
        }
    }
}

/// 收集块内局部变量声明上的 `__attribute__((__cleanup__(fn)))` 名字（递归整棵块/语句树）。
///
/// 为什么要单独走一遍：[`walk_block_ref`] 只按**表达式**遍历，而 cleanup 回调的名字挂在
/// 声明上，`codegen` 会在离开作用域时发一条 `call fn`。只被 cleanup 用到的
/// `static` / `static inline` 函数于是被判成「无人引用」删掉，产物里只剩一条
/// 未定义引用 —— 实测 `arch/x86/kvm/svm/sev.o` 的
/// `class_mutex_destructor` / `__class_mutex_cleanup_ctx`，modpost 报
/// `"class_mutex_destructor" [arch/x86/kvm/kvm.ko] undefined!`（allmodconfig round 16）。
fn collect_cleanup_fn_names(b: &Block, out: &mut HashSet<String>) {
    collect_cleanup_fn_names_block(b, out);
    // `CLASS_INIT` 这类宏把「带 __cleanup__ 的变量」声明在语句表达式
    // `({ ... })` 里，cleanup 调用发生在该语句表达式结束时。只走语句/声明树
    // 会漏掉它，于是 `class_fd_prepare_destructor` 被 DCE 删掉、codegen 仍发
    // `call` ⇒ modpost `undefined!`（实测 `fs/autofs/dev-ioctl.o`）。
    walk_block_ref(b, &mut |e| {
        if let Expr::StmtExpr { block, .. } = e {
            collect_cleanup_fn_names_block(block, out);
        }
    });
}

fn collect_cleanup_fn_names_block(b: &Block, out: &mut HashSet<String>) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => collect_cleanup_fn_names_stmt(s, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(cf) = &v.cleanup_fn {
                    out.insert(cf.clone());
                }
            },
            BlockItem::Decl(Decl::Func(ff)) => {
                if let Some(body) = &ff.body {
                    collect_cleanup_fn_names_block(body, out);
                }
            },
            _ => {},
        }
    }
}

fn collect_cleanup_fn_names_stmt(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => collect_cleanup_fn_names(b, out),
        Stmt::If { then_, else_, .. } => {
            collect_cleanup_fn_names_stmt(then_, out);
            if let Some(e) = else_ {
                collect_cleanup_fn_names_stmt(e, out);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            collect_cleanup_fn_names_stmt(body, out)
        },
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_cleanup_fn_names_stmt(i, out);
            }
            collect_cleanup_fn_names_stmt(body, out);
        },
        Stmt::Label { stmt, .. } => collect_cleanup_fn_names_stmt(stmt, out),
        Stmt::Invoke { call, .. } => collect_cleanup_fn_names_stmt(call, out),
        Stmt::Switch { cases, prelude, .. } => {
            for it in prelude {
                match it {
                    BlockItem::Stmt(s) => collect_cleanup_fn_names_stmt(s, out),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(cf) = &v.cleanup_fn {
                            out.insert(cf.clone());
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                collect_cleanup_fn_names(&c.body, out);
            }
        },
        _ => {},
    }
}

pub(crate) fn walk_stmt_ref<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Expr)) {
    match s {
        Stmt::Block { b, .. } => walk_block_ref(b, f),
        Stmt::Expr { e, .. } => walk_expr_ref(e, f),
        Stmt::Return { val: Some(e), .. } => walk_expr_ref(e, f),
        Stmt::Return { val: None, .. } => {},
        Stmt::If {
            cond, then_, else_, ..
        } => {
            walk_expr_ref(cond, f);
            walk_stmt_ref(then_, f);
            if let Some(e) = else_ {
                walk_stmt_ref(e, f);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            walk_expr_ref(cond, f);
            walk_stmt_ref(body, f);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                walk_stmt_ref(i, f);
            }
            if let Some(e) = cond {
                walk_expr_ref(e, f);
            }
            if let Some(e) = step {
                walk_expr_ref(e, f);
            }
            walk_stmt_ref(body, f);
        },
        Stmt::Label { stmt, .. } => walk_stmt_ref(stmt, f),
        // 这两处以前漏了：`asm goto` 的操作数与 `goto *expr` 里的表达式同样是对
        // 局部变量的**真实读取**。内联的形参活跃性判定（[`try_static_inline_general`]
        // 里的死参数裁剪）要是收不到它们，就会把被 asm 读的形参当成死参数、
        // 删掉绑定，产物里就多一条指向未定义名字的重定位。
        Stmt::GotoIndirect { expr, .. } => walk_expr_ref(expr, f),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                walk_expr_ref(x, f);
            }
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            walk_expr_ref(expr, f);
            // `prelude` 里的**声明初始化式**以前没走：`switch (…) { int t = x; case 0: … }`
            // `x` 是对局部的一次真实读取，漏了它「从未被引用」就成了假事实
            // （[`prune_dead_locals`] 会据此把 `x` 的声明删掉）。
            for it in prelude {
                match it {
                    BlockItem::Stmt(ss) => walk_stmt_ref(ss, f),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(e) = &v.init {
                            walk_expr_ref(e, f);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                walk_block_ref(&c.body, f);
            }
        },
        // C++ 的两条语句同样可能读局部（`invoke` 的调用、landing pad 的两个操作数）。
        // 以前落进 `_ => {}`：对活名字是漏计，对「从未被引用」是假事实。
        Stmt::Invoke { call, .. } => walk_stmt_ref(call, f),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            walk_expr_ref(object, f);
            walk_expr_ref(selector, f);
        },
        _ => {},
    }
}

/// 循环/分支条件上的排除值窄化（详见 [`narrow_switch_cases`]）。
fn narrow_switch_by_excluded_guard(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let changed = std::sync::atomic::AtomicBool::new(false);
    crate::optimize::par::par_for_decls(&mut prog.decls, |decl| {
        if let Decl::Func(f) = decl {
            let Some(body) = &mut f.body else { return };
            let pins = build_pins(body);
            let mut facts: Vec<(String, i128)> = Vec::new();
            if narrow_items(&mut body.items, &mut facts, &pins) {
                changed.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    changed.load(std::sync::atomic::Ordering::Relaxed)
}

/// 把一项认成「`x = <整常量>`」：左边必须是裸名字，右边必须折成一个整常量。
///
/// 复合赋值（`+=` 等）与别的一切写法都不算存储 —— 它们在 `Expr::Assign` 里同形，
/// 靠 `op` 分辨（`op == BinOp::Add` 就是普通 `=`，判据与 `collect_cprop_disq_expr` 同源）。
fn store_const_stmt(it: &BlockItem) -> Option<(String, i128, crate::ast::Type, Span)> {
    let BlockItem::Stmt(Stmt::Expr { e, .. }) = it else {
        return None;
    };
    let Expr::Assign { op, l, r, .. } = e else {
        return None;
    };
    if !matches!(op, crate::ast::BinOp::Add) {
        return None;
    }
    let Expr::Ident { name, ty, span } = l.as_ref() else {
        return None;
    };
    let v = store_value_ctx(r)?;
    Some((name.name.to_string(), v, ty.clone(), span.clone()))
}

/// 「这条 store 到底存进去什么」：与 `const_eval::eval_full` 的差别只有赋值表达式一臂。
///
/// `eval_full` 的 `Assign` 臂是给**全局初始化器**用的宽松口径（直接返回原始 RHS，
/// 副作用留给运行期执行），而值语境里赋值表达式的值是「存入之后的对象值」
/// （C11 6.5.16p3）—— 每多一层窄化就多一次截断。按宽松口径把 `u = uc = 300` 记成
/// `u = 300` 之后，`u != 44` 被折成真（`tests/fixtures/c/chained_assign_truncation.c`
/// -O1/-O2/-O3 实测 abort，-O0 正常）。
///
/// 嵌在别的写法里的赋值（`x = (a = 1) + 2`）同样会被宽松口径错算，那一形交给
/// [`crate::semantics::discarded_value_needs_code`]：它一路下探，遇到赋值/调用/volatile 读
/// 就答「要代码」，而这里的语义正是「不求值就不能算常量」。
fn store_value_ctx(e: &Expr) -> Option<i128> {
    if let Expr::Assign { op, l, r, span, .. } = e {
        // 复合赋值（`x += 3`）的值是旧值与 RHS 运算后的结果；`eval_full` 的 `Assign`
        // 臂连 `op` 都不看，不能借它的答案。
        if !matches!(op, crate::ast::BinOp::Add) {
            return None;
        }
        // 位域成员的写值还要按**声明宽度**再截一次，而 AST 的 `Expr::Member` 只带
        // 结构体字段类型、不带位宽（`unsigned x : 3` 与普通 `unsigned x` 同型）
        // ⇒ 这一形算不出真值，宁可放弃：`long r = (b.x = 300u);` 真值是 4，按 300
        // 代回去 `ssa_assign_value` 的 narrow 立刻错（实测）。非位域成员跟着一起
        // 放弃只是少折一条，方向保守。
        if matches!(l.as_ref(), Expr::Member { .. }) {
            return None;
        }
        let v = store_value_ctx(r)?;
        // 转换语义不另写一份：把值包成一次 `Cast` 交给 `const_eval`，截断/符号扩展
        // 与别处的 `(T)` 同源（`uc = 300` ⇒ 44，`sc = 200` ⇒ -56）。
        let conv = Expr::Cast {
            ty: l.ty(),
            e: Box::new(Expr::Int {
                v,
                span: span.clone(),
                ty: l.ty(),
            }),
            span: span.clone(),
        };
        return const_eval::eval(&conv).ok();
    }
    if crate::semantics::discarded_value_needs_code(e) {
        return None;
    }
    const_eval::eval(e).ok()
}

/// 一个 `ty` 类型的对象用 `e` 初始化/赋值之后，**对象里真正躺着的值**。
///
/// 与 [`store_value_ctx`] 的分工：那个只算「存进去的原始值」，转换交给调用方按需做；
/// 这里把 C11 6.7.9p11 的「初始化 = 一次赋值转换」一起做完，供**候选常量表**用 ——
/// 表里的值会被当成「任何时刻读这个名字都得到它」，差一位就是静默错值：
///   * `long r = (*dp = 300);`（`dp` 是 `i8 *`）的对象值是 44，不是 300；
///   * `unsigned int y = 1;` 的对象值是 `1U`，不是 `1`（按 `1` 代进 `x > y` 会把
///     比较退回有符号，`mixed_signedness_usual_arith` 的 prop_* 四条 -O1 实测）。
///
/// `_Bool` 单独按 C11 6.3.1.2 归一成 0/1：`const_eval` 的 `Cast` 对 `Bool` 走的是
/// 8 位无符号掩码（`(_Bool)256` 会得 0），而 C 里任何非零值都存成 1。
fn store_value_as(e: &Expr, ty: &Type, span: &Span) -> Option<i128> {
    let v = store_value_ctx(e)?;
    if matches!(ty, Type::Bool) {
        return Some((v != 0) as i128);
    }
    if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
        return None;
    }
    let conv = Expr::Cast {
        ty: ty.clone(),
        e: Box::new(Expr::Int {
            v,
            span: span.clone(),
            ty: ty.clone(),
        }),
        span: span.clone(),
    };
    const_eval::eval(&conv).ok()
}

/// 收候选（顶层 + 嵌套块）。安全边界三条，缺一条宁可漏收：
///  1. 名字在整个函数里只声明一次，且不是形参（`decl_counts` / `param_names`）；
///  2. 声明所在的项列表里没有任何标号 —— 有标号就可能被 `goto` 跳进去绕过初始化。
///     内联自造的出口标号不算（`stmt_has_label` 已经把 `__inl<N>__…__end` 当非标号）；
///  3. `switch` 的 `prelude` 与 `case` 体这两层不收：跳 `case` 标号能跳过前面声明的
///     初始化，而 `case` 标号不在 `items` 里、第 2 条看不见。往这两层里面的普通块继续下探。
///
/// 「嵌套块里的同名局部遮蔽外层/全局同名对象」不靠这里判：代回那侧按 C 作用域走
/// （`subst_cprop_items`），只在自己被声明的项列表里代。
fn collect_cprop_candidates(
    items: &[BlockItem],
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    collect_here: bool,
    fn_top: bool,
    out: &mut HashMap<String, Expr>,
) {
    // 函数体顶层保持旧口径：那里的局部对整个函数体可见，而且带标号的函数体极常见
    // （错误路径的 `goto out;`），一并拒掉会把老覆盖面全退回去。嵌套块没这个待遇：
    // 那里的声明可能被 `goto` 跳过去绕过初始化。
    if collect_here && (fn_top || !items_have_label(items)) {
        for it in items {
            let BlockItem::Decl(Decl::Var(v)) = it else {
                continue;
            };
            if v.is_static
                || v.is_extern
                || v.is_thread_local
                || v.cleanup_fn.is_some()
                || v.register_name.is_some()
                || v.asm_label.is_some()
                || v.quals.is_volatile()
                || crate::ast::type_has_volatile(&v.ty)
                || !is_int_scalar_for_cprop(&v.ty)
            {
                continue;
            }
            let name = v.name.name.to_string();
            if std::env::var_os("DCC_CPROP_TRACE").is_some() {
                eprintln!(
                    "[cprop] 局部 {name} 声明次数={} 是形参={} 整型标量={} 初值可折={}",
                    decl_counts.get(name.as_str()).copied().unwrap_or(0),
                    param_names.contains(name.as_str()),
                    is_int_scalar_for_cprop(&v.ty),
                    const_foldable_init(v).is_some(),
                );
            }
            if decl_counts.get(name.as_str()).copied().unwrap_or(0) != 1
                || param_names.contains(name.as_str())
            {
                continue;
            }
            let Some(init) = const_foldable_init(v) else {
                continue;
            };
            // 候选值必须是「初始化执行完之后对象里**真躺着**的值」，不是初值表达式的
            // 原始值：`long r = (*dp = 300);`（`dp` 是 `i8 *`）的对象值是 44，按 300
            // 代回会让 `return r;` 返回 300 —— 实测 `ssa_assign_value` 的 narrow、
            // `nested_vla_upvar_capture` 的 v 只在 -O1 红（-O2/-O3 的 SSA 重建会按左值
            // 重新载入，把错盖住），定性后才回到这里。值与类型一起按**声明类型**取：
            // `unsigned int y = 1;` 的对象值是 `1U`，按字面量自带的 `int` 代进
            // `x > y` 会折成有符号比较（`mixed_signedness_usual_arith` 的 prop_* 四条）。
            // 也不能只认「已经折叠成字面量」的那一种：负常量在 AST 里是 `Unary{Neg,Int}`，
            // 内核 `clamp_val(v, -20, 19)` 的 `lo` 正是这个形状。
            let Some(c) = store_value_as(&init, &v.ty, &v.span) else {
                continue;
            };
            out.entry(name.to_string()).or_insert(Expr::Int {
                v: c,
                span: v.span.clone(),
                ty: v.ty.clone(),
            });
        }
    }
    for it in items {
        match it {
            BlockItem::Stmt(s) => collect_cprop_candidates_stmt(s, decl_counts, param_names, out),
            // 初始化式里的语句表达式是主力客户：`BUILD_BUG_ON` 所在的 `({ … })`
            // 常常就是某个局部（`addr`）的初值。
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    collect_cprop_candidates_expr(e, decl_counts, param_names, out);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &f.body {
                    collect_cprop_candidates(&b.items, decl_counts, param_names, true, true, out);
                }
            },
            _ => {},
        }
    }
}

/// 一个**块作用域**自己（不含嵌套块）可以直接代回的 `const` 局部量：名字 → 常量值。
///
/// 与 [`collect_cprop_candidates`] 的分工：那张表按**名字**建、覆盖整个函数，所以要求
/// `decl_counts==1`；而 KUnit 的断言宏把 `const typeof(left) __left = (left);` 放进
/// 自己的 `do { … } while (0)` 块里 —— `lib/tests/overflow_kunit.c` 的 `same_type_test`
/// 有 8704 份同名声明，整族被 `decl_counts` 拒掉，每个断言都只剩运行时 `cmp`，
/// `same_type_test` 因此长到 1.6 MB / 2.7 万次条件跳转，objtool 的 `validate_branch`
/// 深递归把 8 MB 栈耗尽（`SIGSEGV: objtool stack overflow!`）。块内的事实与别处同名
/// 声明无关，所以这条只看本项列表。
///
/// 只认 `const`：块内没有「写集」判据（跨 goto/循环做不到完备），而 `const` 对象从
/// 语言层面就不可写（C11 6.7.3p6），声明之后每个读点都是同一个值。带标号的块整块
/// 不认 —— `goto` 可以绕过初始化，与 [`collect_cprop_candidates`] 对嵌套块的口径一致。
///
/// 单个声明是不是「本块可代回的常量」；是则给出（常量，是否无需写集判据）。
///
/// 第二元为 `true` 表示语言层面（或编译器内部约定）已保证声明后不可写；
/// 为 `false` 时调用方还要用 [`collect_cprop_disqualifiers`] 确认本块没有写点。
///
/// 为什么需要「无写点」这条退路：KUnit 的断言宏写的是
/// `const typeof(left) __left = (left);`，而 parser 对 `const typeof(<复杂表达式>)`
/// **不保留 `const`**（`typeof` 分支自己保存/恢复了限定符，但再往下的
/// `finish_type` 会清 `spec_quals`；实测 `lib/tests/overflow_kunit.o` 的 8704 个
/// `__left` 全部 `quals=0`）—— 只看 `quals` 的话块表一个名字都收不到，
/// `same_type_test` 依旧 470 KB。用写集判据既安全（只读变量每次读都是初值）
/// 又覆盖这一族。
fn block_cand_of(v: &VarDecl) -> Option<(Expr, bool)> {
    if v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty) {
        return None;
    }
    if !is_int_scalar_for_cprop(&v.ty) {
        return None;
    }
    // `const` 附着在声明上（`const int x` 的 `spec_quals` 落到 `VarDecl::quals`）。
    //
    // 例外：KCOV 插桩自己造的临时量（[`crate::sanitizer::wrap_with_compare_trace`]
    // `__dcc_cmp_a`/`__dcc_cmp_b`、`__dcc_switch_v`）是「声明即唯一存储」的
    // 编译器内部名字，不可能是 `const`，但同一个不变式成立。没有这条，
    // `if (__builtin_expect(!!(__left == __right), 1))` 被包成
    // `({ __dcc_cmp_a = __left; …, __dcc_cmp_a == __dcc_cmp_b; })` 后永远折不动。
    let trusted = v.quals.is_const()
        || v.name.name.starts_with("__dcc_cmp_")
        || v.name.name == "__dcc_switch_v";
    let init = const_foldable_init(v)?;
    let c = store_value_as(&init, &v.ty, &v.span)?;
    Some((
        Expr::Int {
            v: c,
            span: v.span.clone(),
            ty: v.ty.clone(),
        },
        trusted,
    ))
}

/// 「块内无写点」的判据：把不可信候选喂给 [`collect_cprop_disqualifiers`]（
/// `hazards_only=false`：取址 / asm 操作数 / `++`/`--` / 被赋别的值全部算脏），
/// 清掉脏名字。
fn prune_by_write_set(
    items: &[BlockItem],
    out: &mut HashMap<String, Expr>,
    untrusted: &HashMap<String, (i128, bool)>,
) {
    if untrusted.is_empty() {
        return;
    }
    let mut bad: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_cprop_disqualifiers(items, untrusted, &mut bad, false);
    out.retain(|n, _| !bad.contains(n));
}

/// [`block_cand_of`] 的项列表版：本块（不含嵌套块）所有可代回的常量。
fn block_const_local_cands(items: &[BlockItem]) -> HashMap<String, Expr> {
    let mut out: HashMap<String, Expr> = HashMap::new();
    if items_have_label(items) {
        return out;
    }
    let mut untrusted: HashMap<String, (i128, bool)> = HashMap::new();
    for it in items {
        let BlockItem::Decl(Decl::Var(v)) = it else {
            continue;
        };
        let Some((c, trusted)) = block_cand_of(v) else {
            continue;
        };
        if !trusted {
            if let Expr::Int { v: val, .. } = &c {
                untrusted.insert(v.name.name.to_string(), (*val, false));
            }
        }
        out.entry(v.name.name.to_string()).or_insert(c);
    }
    prune_by_write_set(items, &mut out, &untrusted);
    out
}

/// 把块内声明的可见性叠到 `scope` 上（候选入表，非候选照样遮蔽外层同名）。
///
/// 遮蔽不能省：`int x = 1; { long x = 2; use(x); }` 内层读的绝不是 1。
fn apply_block_scope(
    items: &[BlockItem],
    here: &HashMap<String, Expr>,
    scope: &mut HashMap<String, Expr>,
) {
    for it in items {
        if let BlockItem::Decl(Decl::Var(v)) = it {
            match here.get(v.name.name.as_str()) {
                Some(c) => {
                    scope.insert(v.name.name.to_string(), c.clone());
                },
                None => {
                    scope.remove(v.name.name.as_str());
                },
            }
        }
    }
}

fn collect_cprop_candidates_stmt(
    s: &Stmt,
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    out: &mut HashMap<String, Expr>,
) {
    match s {
        Stmt::Block { b, .. } => {
            collect_cprop_candidates(&b.items, decl_counts, param_names, true, false, out)
        },
        Stmt::Expr { e, .. } => collect_cprop_candidates_expr(e, decl_counts, param_names, out),
        Stmt::Return { val: Some(e), .. } => {
            collect_cprop_candidates_expr(e, decl_counts, param_names, out)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_cprop_candidates_expr(cond, decl_counts, param_names, out);
            collect_cprop_candidates_stmt(then_, decl_counts, param_names, out);
            if let Some(el) = else_ {
                collect_cprop_candidates_stmt(el, decl_counts, param_names, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_cprop_candidates_expr(cond, decl_counts, param_names, out);
            collect_cprop_candidates_stmt(body, decl_counts, param_names, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_cprop_candidates_stmt(i, decl_counts, param_names, out);
            }
            if let Some(c) = cond {
                collect_cprop_candidates_expr(c, decl_counts, param_names, out);
            }
            if let Some(st) = step {
                collect_cprop_candidates_expr(st, decl_counts, param_names, out);
            }
            collect_cprop_candidates_stmt(body, decl_counts, param_names, out);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_cprop_candidates_expr(expr, decl_counts, param_names, out);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_cprop_candidates_stmt(st, decl_counts, param_names, out);
                }
            }
            for c in cases {
                for it in &c.body.items {
                    if let BlockItem::Stmt(st) = it {
                        collect_cprop_candidates_stmt(st, decl_counts, param_names, out);
                    }
                }
            }
        },
        Stmt::Label { stmt, .. } => {
            collect_cprop_candidates_stmt(stmt, decl_counts, param_names, out)
        },
        _ => {},
    }
}

/// 表达式里的候选：主要为钻进**语句表达式**（`({ … })`）。内核里 `BUILD_BUG_ON`
/// 大量坐在这种块里（`apic_mem_write` 那条 `({ … })` 把 `fix_to_virt` 里的断言整段
/// 装了进来），不下探就一条也折不动。块里按普通块收（同样过标号而拒）。
fn collect_cprop_candidates_expr(
    e: &Expr,
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    out: &mut HashMap<String, Expr>,
) {
    match e {
        Expr::StmtExpr { block, .. } => {
            collect_cprop_candidates(&block.items, decl_counts, param_names, true, false, out)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_cprop_candidates_expr(l, decl_counts, param_names, out);
            collect_cprop_candidates_expr(r, decl_counts, param_names, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => {
            collect_cprop_candidates_expr(x, decl_counts, param_names, out)
        },
        Expr::Call { callee, args, .. } => {
            collect_cprop_candidates_expr(callee, decl_counts, param_names, out);
            for a in args {
                collect_cprop_candidates_expr(a, decl_counts, param_names, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_cprop_candidates_expr(cond, decl_counts, param_names, out);
            collect_cprop_candidates_expr(then_, decl_counts, param_names, out);
            collect_cprop_candidates_expr(else_, decl_counts, param_names, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_cprop_candidates_expr(arr, decl_counts, param_names, out);
            collect_cprop_candidates_expr(idx, decl_counts, param_names, out);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for op in inputs.iter().chain(outputs.iter()) {
                collect_cprop_candidates_expr(op, decl_counts, param_names, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => {
                        collect_cprop_candidates_expr(x, decl_counts, param_names, out)
                    },
                    InitItem::Designated { value, .. } => {
                        collect_cprop_candidates_expr(value, decl_counts, param_names, out)
                    },
                }
            }
        },
        _ => {},
    }
}

fn is_int_scalar_for_cprop(ty: &crate::ast::Type) -> bool {
    matches!(
        ty,
        crate::ast::Type::Bool
            // 枚举行必须算：内核那一族 `switch (level) { … default: BUILD_BUG(); }`
            // 形参就是 `enum pgtable_level`，内联后临时量 `__inlN$_level` 也是枚举型。
            // 不认枚举 ⇒ 选择子代不回去 ⇒ 常量 switch 折不动 ⇒ `default:` 臂里的
            // `BUILD_BUG()` 留在产物里（实测 `mm/memory.o` 7 条、`mm/rmap.o` 4 条、
            // `kernel/signal.o` 7 条 `__compiletime_assert_NNN`；五秒夹具 `/tmp/kwsw2/sw.c`）。
            | crate::ast::Type::Enum(..)
            | crate::ast::Type::Char
            | crate::ast::Type::SChar
            | crate::ast::Type::UChar
            | crate::ast::Type::Short
            | crate::ast::Type::UShort
            | crate::ast::Type::Int
            | crate::ast::Type::UInt
            | crate::ast::Type::Long
            | crate::ast::Type::ULong
            | crate::ast::Type::LongLong
            | crate::ast::Type::ULongLong
    )
}

fn count_var_decls(items: &[BlockItem], out: &mut HashMap<String, usize>) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                *out.entry(v.name.name.to_string()).or_insert(0) += 1;
                // 初始化式里可能藏着语句表达式块（内联展开后的形参临时量常在里面），
                // 不进去数就会把它们算成「声明 0 次」而拒掉。
                if let Some(e) = &v.init {
                    count_var_decls_expr(e, out);
                }
            },
            BlockItem::Decl(Decl::Func(ff)) => {
                if let Some(b) = &ff.body {
                    count_var_decls(&b.items, out);
                }
            },
            BlockItem::Stmt(s) => count_var_decls_stmt(s, out),
            _ => {},
        }
    }
}

fn count_var_decls_stmt(s: &Stmt, out: &mut HashMap<String, usize>) {
    match s {
        Stmt::Block { b, .. } => count_var_decls(&b.items, out),
        Stmt::Expr { e, .. } => count_var_decls_expr(e, out),
        Stmt::Return { val: Some(e), .. } => count_var_decls_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            count_var_decls_expr(cond, out);
            count_var_decls_stmt(then_, out);
            if let Some(e) = else_ {
                count_var_decls_stmt(e, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            count_var_decls_expr(cond, out);
            count_var_decls_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                count_var_decls_stmt(i, out);
            }
            if let Some(c) = cond {
                count_var_decls_expr(c, out);
            }
            if let Some(st) = step {
                count_var_decls_expr(st, out);
            }
            count_var_decls_stmt(body, out);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            count_var_decls_expr(expr, out);
            count_var_decls(prelude, out);
            for c in cases {
                count_var_decls(&c.body.items, out);
            }
        },
        Stmt::Label { stmt, .. } => count_var_decls_stmt(stmt, out),
        _ => {},
    }
}

fn count_var_decls_expr(e: &Expr, out: &mut HashMap<String, usize>) {
    match e {
        Expr::StmtExpr { block, .. } => count_var_decls(&block.items, out),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            count_var_decls_expr(l, out);
            count_var_decls_expr(r, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => count_var_decls_expr(x, out),
        Expr::Call { callee, args, .. } => {
            count_var_decls_expr(callee, out);
            for a in args {
                count_var_decls_expr(a, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            count_var_decls_expr(cond, out);
            count_var_decls_expr(then_, out);
            count_var_decls_expr(else_, out);
        },
        Expr::Index { arr, idx, .. } => {
            count_var_decls_expr(arr, out);
            count_var_decls_expr(idx, out);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for op in inputs.iter().chain(outputs.iter()) {
                count_var_decls_expr(op, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => count_var_decls_expr(x, out),
                    InitItem::Designated { designator, value } => {
                        count_var_decls_designator(designator, out);
                        count_var_decls_expr(value, out);
                    },
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for index in indices {
                count_var_decls_expr(index, out);
            }
        },
        _ => {},
    }
}

fn count_var_decls_designator(d: &crate::ast::Designator, out: &mut HashMap<String, usize>) {
    match d {
        crate::ast::Designator::Index(e) => count_var_decls_expr(e, out),
        crate::ast::Designator::Range(first, last) => {
            count_var_decls_expr(first, out);
            count_var_decls_expr(last, out);
        },
        crate::ast::Designator::Chain(parts) => {
            for part in parts {
                count_var_decls_designator(part, out);
            }
        },
        crate::ast::Designator::Field(_) => {},
    }
}

/// 收全函数（含嵌套块与语句表达式）里**声明带 `const`** 的局部名。
///
/// 只服务于 cprop 的「取地址」判据：[`collect_cprop_disq_expr`] 对 `&x` 一律判死，
/// 而 `const` 对象取地址不等于它的值会变（C11 6.7.3p6：写 const 对象是未定义行为），
/// 代回仍然成立。KUnit 的 `KUNIT_EXPECT_EQ` 正是这个形状。
///
/// 漏收的方向是安全的：名字没进集合 ⇒ 取地址照旧判死 ⇒ 只是少一次优化。
fn collect_const_decl_names(items: &[BlockItem], out: &mut std::collections::HashSet<String>) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.quals.is_const() {
                    out.insert(v.name.name.to_string());
                }
                if let Some(e) = &v.init {
                    collect_const_decl_names_expr(e, out);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &f.body {
                    collect_const_decl_names(&b.items, out);
                }
            },
            BlockItem::Stmt(s) => collect_const_decl_names_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_const_decl_names_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => collect_const_decl_names(&b.items, out),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_const_decl_names_expr(e, out)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_const_decl_names_expr(cond, out);
            collect_const_decl_names_stmt(then_, out);
            if let Some(el) = else_ {
                collect_const_decl_names_stmt(el, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_const_decl_names_expr(cond, out);
            collect_const_decl_names_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_const_decl_names_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_const_decl_names_expr(c, out);
            }
            if let Some(st) = step {
                collect_const_decl_names_expr(st, out);
            }
            collect_const_decl_names_stmt(body, out);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_const_decl_names_expr(expr, out);
            collect_const_decl_names(prelude, out);
            for c in cases {
                collect_const_decl_names(&c.body.items, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_const_decl_names_stmt(stmt, out),
        Stmt::Invoke { call, .. } => collect_const_decl_names_stmt(call, out),
        _ => {},
    }
}

fn collect_const_decl_names_expr(e: &Expr, out: &mut std::collections::HashSet<String>) {
    match e {
        Expr::StmtExpr { block, .. } => collect_const_decl_names(&block.items, out),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_const_decl_names_expr(l, out);
            collect_const_decl_names_expr(r, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. } => collect_const_decl_names_expr(x, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_const_decl_names_expr(cond, out);
            collect_const_decl_names_expr(then_, out);
            collect_const_decl_names_expr(else_, out);
        },
        Expr::Call { callee, args, .. } => {
            collect_const_decl_names_expr(callee, out);
            for a in args {
                collect_const_decl_names_expr(a, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => collect_const_decl_names_expr(x, out),
                    InitItem::Designated { value, .. } => collect_const_decl_names_expr(value, out),
                }
            }
        },
        _ => {},
    }
}

/// 收「不能让这个局部当常量」的事实：取址、asm 操作数里的名字、`++`/`--` 目标，
/// 以及「赋成了不同的常量」。与 `collect_cand_writes_*` 同口径，但那边不区分
/// 「普通的 `x = 常量`」与「`x = 其他`」，而本判据要允前者。
fn collect_cprop_disqualifiers(
    items: &[BlockItem],
    consts: &HashMap<String, (i128, bool)>,
    out: &mut std::collections::HashSet<String>,
    hazards_only: bool,
) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    collect_cprop_disq_expr(e, consts, out, hazards_only);
                }
            },
            BlockItem::Stmt(s) => collect_cprop_disq_stmt(s, consts, out, hazards_only),
            _ => {},
        }
    }
}

/// `hazards_only`：只收「地址逃逸 / asm 操作数 / `++`/`--` 」这三类**与写值无关**的
/// 全局危害，不看「被赋了别的值」。
///
/// 为什么要这个模式：本判据有两组消费者，它们要的事实不同。
///   * `propagate_one_func` 要的是「任何时刻读 x 都是 C」，所以「被赋过别的值」也算死（`false`）。
///   * `propagate_const_stores_forward` 是**逐条语句**问「这一条有没有动过 x」，
///     「被写」由它自己按位置处理（写之前代回、写之后作废）；但它**不能**容忍
///     x 的地址在任何地方逃逸过 —— 那时代回值可能已被别人改掉。这里就要 `true`。
/// 两个模式共用一张臂表，不另起第二套判据（本仓的 walker 不一致已经出过几次问题）。
fn collect_cprop_disq_stmt(
    s: &Stmt,
    consts: &HashMap<String, (i128, bool)>,
    out: &mut std::collections::HashSet<String>,
    hazards_only: bool,
) {
    match s {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_cprop_disq_expr(e, consts, out, hazards_only)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_cprop_disq_expr(cond, consts, out, hazards_only);
            collect_cprop_disq_stmt(then_, consts, out, hazards_only);
            if let Some(el) = else_ {
                collect_cprop_disq_stmt(el, consts, out, hazards_only);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_cprop_disq_expr(cond, consts, out, hazards_only);
            collect_cprop_disq_stmt(body, consts, out, hazards_only);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_cprop_disq_stmt(i, consts, out, hazards_only);
            }
            if let Some(c) = cond {
                collect_cprop_disq_expr(c, consts, out, hazards_only);
            }
            if let Some(st) = step {
                collect_cprop_disq_expr(st, consts, out, hazards_only);
            }
            collect_cprop_disq_stmt(body, consts, out, hazards_only);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_cprop_disq_expr(expr, consts, out, hazards_only);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_cprop_disq_stmt(st, consts, out, hazards_only);
                }
            }
            for c in cases {
                collect_cprop_disqualifiers(&c.body.items, consts, out, hazards_only);
            }
        },
        Stmt::Block { b, .. } => collect_cprop_disqualifiers(&b.items, consts, out, hazards_only),
        Stmt::Label { stmt, .. } => collect_cprop_disq_stmt(stmt, consts, out, hazards_only),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                inputs,
                input_constraints,
                ..
            } = &**data;
            for o in outputs {
                mark_all_idents(o, consts, out);
            }
            for (i, c) in inputs.iter().zip(input_constraints.iter()) {
                // 「非要立即数不可」的约束 + 操作数是**裸 Ident** ⇒ 这一次访问只是把值当
                // 字面量灌进模板（jump-label 的 `JUMP_TABLE_ENTRY("%c0 + %c1", …)` 里那个
                // `branch`），既不写它也不取它地址 ⇒ 不该判死。以前 inputs 一律 mark，
                // 内联造的临时量因此进不了候选表（实测 `FWD| fn=use hazard=["__inl2$_branch"]`），
                // 代回根本无从发生，最后编码期报 E0311。
                // 其它形状照旧判死：`"i"(&x)`、`"i"(a[3])` 这类是把地址交给 asm。
                let bare_ident = matches!(i, Expr::Ident { .. });
                if bare_ident
                    && crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c)
                {
                    continue;
                }
                mark_all_idents(i, consts, out);
            }
        },
        _ => {},
    }
}

fn collect_cprop_disq_expr(
    e: &Expr,
    consts: &HashMap<String, (i128, bool)>,
    out: &mut std::collections::HashSet<String>,
    hazards_only: bool,
) {
    let mark_root = |x: &Expr, out: &mut std::collections::HashSet<String>| {
        if let Expr::Ident { name, .. } = x {
            if consts.contains_key(name.name.as_str()) {
                out.insert(name.name.to_string());
            }
        }
    };
    match e {
        Expr::Assign { op, l, r, .. } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if let Some(c) = consts.get(name.name.as_str()) {
                    // `x = <同一个常量>` 不会弄坏不变式；其他一律判死（包括复合赋值）
                    let ok = matches!(op, crate::ast::BinOp::Add)
                        && match const_eval::eval_full(r, false) {
                            Ok(crate::const_eval::ConstValue::Int(v)) => v == c.0,
                            _ => false,
                        };
                    if !ok && !hazards_only {
                        out.insert(name.name.to_string());
                    }
                }
            }
            collect_cprop_disq_expr(l, consts, out, hazards_only);
            collect_cprop_disq_expr(r, consts, out, hazards_only);
        },
        Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => {
            mark_root(x, out);
            collect_cprop_disq_expr(x, consts, out, hazards_only);
        },
        Expr::AddrOf { e: x, .. } => {
            // `const` 对象例外：取地址不等于它的值会变 —— 按 C11 6.7.3p6，写 const
            // 对象是未定义行为，gcc 的常量传播同样以这条为前提。`KUNIT_EXPECT_EQ`
            // 正是这个形状（`const typeof(left) __left = (left);` + 失败臂里
            // `&__left`）：一律判死时 `lib/tests/overflow_kunit.c` 的 8704 个断言
            // 全只剩运行时比较，`same_type_test` 长到 1.6 MB / 2.7 万次条件跳转，
            // objtool 的 `validate_branch` 深递归把 8 MB 栈耗尽。
            if let Some(n) = ident_root_name(x) {
                if !consts.get(&n).is_some_and(|c| c.1) {
                    out.insert(n);
                }
            }
            collect_cprop_disq_expr(x, consts, out, hazards_only);
        },
        // 初始化器里同样可能取址：`int *arr[3] = {&a, &b, &c};` 若看不见这三个 `&`，
        // `a/b/c` 就留在候选表里，代回器随后把 `&a` 代成 `&1`（-O1 实测：数组里存的是
        // 1/2/3，`*arr[0]` 当场 SIGSEGV；-O0 正常）。以前这一形整棵落进 `_ => {}`。
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => collect_cprop_disq_expr(x, consts, out, hazards_only),
                    InitItem::Designated { value, .. } => {
                        collect_cprop_disq_expr(value, consts, out, hazards_only)
                    },
                }
            }
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_cprop_disq_expr(l, consts, out, hazards_only);
            collect_cprop_disq_expr(r, consts, out, hazards_only);
        },
        Expr::Call { callee, args, .. } => {
            collect_cprop_disq_expr(callee, consts, out, hazards_only);
            for a in args {
                collect_cprop_disq_expr(a, consts, out, hazards_only);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_cprop_disq_expr(cond, consts, out, hazards_only);
            collect_cprop_disq_expr(then_, consts, out, hazards_only);
            collect_cprop_disq_expr(else_, consts, out, hazards_only);
        },
        Expr::Index { arr, idx, .. } => {
            collect_cprop_disq_expr(arr, consts, out, hazards_only);
            collect_cprop_disq_expr(idx, consts, out, hazards_only);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::VaArg { ap: x, .. } => collect_cprop_disq_expr(x, consts, out, hazards_only),
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for o in outputs {
                mark_all_idents(o, consts, out);
            }
            for i in inputs {
                mark_all_idents(i, consts, out);
            }
        },
        Expr::StmtExpr { block, .. } => {
            collect_cprop_disqualifiers(&block.items, consts, out, hazards_only)
        },
        _ => {},
    }
}

/// asm 的操作数：子树里出现的**任何**候选名字都判死（内存约束不发 `&`，取址计数看不见）。
fn mark_all_idents(
    e: &Expr,
    consts: &HashMap<String, (i128, bool)>,
    out: &mut std::collections::HashSet<String>,
) {
    match e {
        Expr::Ident { name, .. } => {
            if consts.contains_key(name.name.as_str()) {
                out.insert(name.name.to_string());
            }
        },
        Expr::Member { expr, .. }
        | Expr::Index { arr: expr, .. }
        | Expr::AddrOf { e: expr, .. }
        | Expr::Deref { e: expr, .. }
        | Expr::Cast { e: expr, .. }
        | Expr::Unary { e: expr, .. } => mark_all_idents(expr, consts, out),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            mark_all_idents(l, consts, out);
            mark_all_idents(r, consts, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            mark_all_idents(cond, consts, out);
            mark_all_idents(then_, consts, out);
            mark_all_idents(else_, consts, out);
        },
        Expr::Call { callee, args, .. } => {
            mark_all_idents(callee, consts, out);
            for a in args {
                mark_all_idents(a, consts, out);
            }
        },
        _ => {},
    }
}

/// 只改语句的条件与 switch 选择子（不碰赋值右边、不碰普通表达式位置），返回是否改过。
///
/// 作用域按 C 规则走：候选只在自己被声明的那个项列表里、且只在其声明之后可见。
/// `visible` 是外层已经可见的那部分（嵌套块继承）；本层再声明同名局部时以本层为准。
///
/// `here` 是本块自己声明的候选（[`block_const_local_cands`]），优先于继承表 `cands`
/// —— 同名声明在**不同**块里各有一份是常态（KUnit 断言宏），内层那一份说了算。
fn subst_cprop_items(
    items: &mut [BlockItem],
    cands: &HashMap<String, Expr>,
    here: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> bool {
    CPROP_ITEMS_VISITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut scope = visible.clone();
    let mut changed = false;
    for it in items.iter_mut() {
        match it {
            BlockItem::Stmt(s) => changed |= subst_cprop_stmt(s, cands, &scope, clean),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    changed |= subst_cprop_in_expr(e, cands, &scope, clean);
                }
                // 候选到这里才进作用域：初始化式自己读同名 (int x = x;) 不能代成新值。
                match here
                    .get(v.name.name.as_str())
                    .or_else(|| cands.get(v.name.name.as_str()))
                {
                    Some(c) => {
                        scope.insert(v.name.name.to_string(), c.clone());
                    },
                    // 非候选的声明同样要遮蔽外层同名候选：`int x = 1; { long x = 2; use(x); }`
                    // 内层读的绝不是 1。函数级候选表全函数唯一，这条在旧口径下用不上；
                    // 块内表按每块各建一张，遮蔽必须在这里挡。
                    None => {
                        scope.remove(v.name.name.as_str());
                    },
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &mut f.body {
                    // GNU 嵌套函数自成作用域，外面可见的候选也不往外层带。
                    let empty: HashMap<String, Expr> = HashMap::new();
                    changed |= subst_cprop_items(&mut b.items, cands, &empty, &empty, clean);
                }
            },
            _ => {},
        }
    }
    changed
}

/// 进入一个**新块作用域**：本块自己声明的 `const` 局部叠在继承表之上。
///
/// 旧口径是「每轮重收一次表 + 整块重走，最多三轮」（每轮都递归到全部嵌套块）。
/// 在 KCOV 插桩后的 AST 上这是 **3^嵌套深度**：实测 `net/bridge/br_multicast.c`
/// 单次代回访问 4291 万个块（日志 2.5 GB、500 s 未收敛、RSS 900 MB），而该文件
/// 正常一个数量级是 2 万块。代回本身只在条件/赋值右值里换字面量，换出来的值又是
/// 字面量，所以**同一张表重复走一遍是幂等的**；表能长只因为某个声明的初值刚被
/// 折成字面量（KCOV 的 `int __dcc_cmp_a = __left;`）。于是把「让表长大」和
/// 「真代回」拆开：[`settle_block_cands`] 只反复折本块顶层声明的初值把表收敛
/// （不下探嵌套块），随后用收敛后的表**做一次**深度代回。
fn subst_cprop_block(
    items: &mut [BlockItem],
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> bool {
    CPROP_BLOCK_VISITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let here = settle_block_cands(items, cands, visible, clean);
    subst_cprop_items(items, cands, &here, visible, clean)
}

/// 把本块的候选表折到不动点：反复对**本块顶层声明**的初值做代回，直到表不再变大。
///
/// 只动声明初值，不进语句不进嵌套块 —— 本块的表只由本块顶层声明决定
/// （[`block_const_local_cands`]），所以把初值折成字面量就够了。每轮都按声明顺序
/// 维护 `scope`，与 [`subst_cprop_items`] 同一口径（只在声明之后可见）。
/// 表要么变大要么不变（值只能是字面量，不会变），故比较长度即可判收敛。
fn settle_block_cands(
    items: &mut [BlockItem],
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> HashMap<String, Expr> {
    let trace = std::env::var_os("DCC_CPROP_TRACE").is_some();
    let mut here = block_const_local_cands(items);
    for _ in 0..3 {
        if trace && !here.is_empty() {
            let mut names: Vec<&String> = here.keys().collect();
            names.sort();
            eprintln!("[cprop-block] here={names:?} items={}", items.len());
        }
        let mut scope = visible.clone();
        for it in items.iter_mut() {
            let BlockItem::Decl(Decl::Var(v)) = it else {
                continue;
            };
            if let Some(e) = &mut v.init {
                // 与 [`subst_cprop_items`] 一致：先用当前可见表折一遍初值。
                subst_cprop_expr_scoped(e, cands, &scope, clean);
            }
            match here
                .get(v.name.name.as_str())
                .or_else(|| cands.get(v.name.name.as_str()))
            {
                Some(c) => {
                    scope.insert(v.name.name.to_string(), c.clone());
                },
                None => {
                    scope.remove(v.name.name.as_str());
                },
            }
        }
        let next = block_const_local_cands(items);
        // 表没长（或反而变小，例如写集判据刷掉了某条）⇒ 再用同一张表走一遍不会多代任何东西。
        if next.len() <= here.len() {
            break;
        }
        here = next;
    }
    here
}

fn subst_cprop_in_expr(
    e: &mut Expr,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> bool {
    // 返回值只用于「有没有可能改过」的粗粒度判断：位置里只要有可见候选的读就当成改过，
    // 真正的等值性由入选条件保证，不在这里比字符串。
    let touched = expr_mentions_any(e, visible);
    subst_cprop_expr_scoped(e, cands, visible, clean);
    touched
}

/// `subst_cand_reads_expr` 的作用域版：多一条 `StmtExpr` 臂 —— 代回器本体（内联那边
/// 也在用）故意不下探语句表达式，而本 pass 必须进去：内核 `BUILD_BUG_ON` 大量坐在
/// `({ … })` 里，块内条件读的又是块内刚声明的形参临时量，不按块代就永远折不动。
///
/// 未逐个列出的表达式型别交给 `subst_cand_reads_expr` 兜底（它按 `visible` 整棵代一遍，
/// 集合内都是可见候选，不会代错，只是可能漏掉更深层的语句表达式）。
fn subst_cprop_expr_scoped(
    e: &mut Expr,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) {
    match e {
        Expr::Ident { .. } => subst_cand_reads_expr(e, visible, clean),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_cprop_expr_scoped(l, cands, visible, clean);
            subst_cprop_expr_scoped(r, cands, visible, clean);
        },
        // `&` 的操作数不是一次**读**，而是左值指示符：把候选常量代进 `&a` 只会
        // 得到 `&1`。见 [`subst_cprop_designator`]。
        Expr::AddrOf { e: x, .. } => subst_cprop_designator(x, cands, visible, clean),
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => subst_cprop_expr_scoped(x, cands, visible, clean),
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => subst_cprop_expr_scoped(x, cands, visible, clean),
        Expr::Call { callee, args, .. } => {
            subst_cprop_expr_scoped(callee, cands, visible, clean);
            // `__builtin_constant_p` 的操作是**语法查询**，不是一次求值：
            // 代回候选值等于把问题从「这个表达式是不是常量」换成「这个值是不是常量」。
            if !is_syntactic_query_callee(callee) {
                for a in args {
                    subst_cprop_expr_scoped(a, cands, visible, clean);
                }
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            subst_cprop_expr_scoped(cond, cands, visible, clean);
            subst_cprop_expr_scoped(then_, cands, visible, clean);
            subst_cprop_expr_scoped(else_, cands, visible, clean);
        },
        Expr::Index { arr, idx, .. } => {
            subst_cprop_expr_scoped(arr, cands, visible, clean);
            subst_cprop_expr_scoped(idx, cands, visible, clean);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &mut **data;
            for op in inputs.iter_mut().chain(outputs.iter_mut()) {
                subst_cprop_expr_scoped(op, cands, visible, clean);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => subst_cprop_expr_scoped(x, cands, visible, clean),
                    InitItem::Designated { value, .. } => {
                        subst_cprop_expr_scoped(value, cands, visible, clean)
                    },
                }
            }
        },
        Expr::StmtExpr { block, .. } => {
            subst_cprop_block(&mut block.items, cands, visible, clean);
            // **尾值的读点必须单独代一次**：语句表达式的值是块里最后那条表达式语句，
            // 而 [`subst_cprop_stmt`] 对普通表达式语句走的是 reads=false 通道
            // （[`subst_cprop_into_stmt_exprs`]：值被丢弃，只进 StmtExpr 与赋值右值）。
            // 对块值来说那个「丢弃值」假设不成立：
            //   `({ int __dcc_cmp_a = __left; …; __dcc_cmp_a == __dcc_cmp_b; })`
            // 尾项就是整个条件，不代回它，KCOV 包装的常量比较永远折不成字面量 ⇒
            // `if (likely(1 == 1))` 塌不掉（实测 `lib/tests/overflow_kunit.o` 的
            // `same_type_test` 留 1092 组 `cmp/sete`）。
            let has_tail_expr =
                matches!(block.items.last(), Some(BlockItem::Stmt(Stmt::Expr { .. })));
            if has_tail_expr {
                // 重建一次块顶层表（与 `subst_cprop_block` 同一口径；最后一项自己
                // 不参与建表，它在这里被读）。
                let here = block_const_local_cands(&block.items);
                let mut scope = visible.clone();
                apply_block_scope(&block.items, &here, &mut scope);
                if let Some(BlockItem::Stmt(Stmt::Expr { e, .. })) = block.items.last_mut() {
                    subst_cprop_expr_scoped(e, cands, &scope, clean);
                }
            }
        },
        _ => subst_cand_reads_expr(e, visible, clean),
    }
}

/// `__builtin_constant_p` 的操作数**不求值**，只问「这个表达式在语法上是不是常量」
/// （`sizeof` 同理，但那里代回不改变答案，所以只在这里闸）。代回器一律不进它的实参：
///
/// ```text
/// int x = 1;
/// if (__builtin_constant_p(x) != 0) return 2;   /* 答案只由 IPA modref 定 */
/// ```
///
/// 不闸的后果（实测 `tests/fixtures/c/constp.c`）：`propagate_const_locals_in_conditions`
/// 把 `x` 的声明初值代进实参，长成 `__builtin_constant_p(1)`，紧接着 `fold_constants`
/// 折成 1。这条捷径只看「初值是常量」，不看对象是否被写过、地址是否逃逸，也会把
/// `volatile` 读取或初值未知的局部误答成 1。答案统一交给 IPA modref（它按 gcc
/// 口径给源码局部定档：-O0 答 0、-O1 起答 1）。
fn is_syntactic_query_callee(callee: &Expr) -> bool {
    matches!(callee, Expr::Ident { name, .. } if name.name == "__builtin_constant_p")
}

/// `&` 的操作数位置：左值**指示符**，不是值读。这里只下探「求值的那个位置」
/// （下标、`*p` 的 `p`），裸名字一律留着。
///
/// 现场（-O1 实测，`tests/fixtures/c/pointer.c`）：
/// ```text
/// int a = 1, b = 2, c = 3;
/// int *arr[3] = {&a, &b, &c};   /* 存进数组的成了 1/2/3 */
/// *arr[0]                        /* 解引用 1 当场 SIGSEGV */
/// ```
/// 根因是 [`collect_cprop_disq_expr`] 的判据没下探初始化器（见那里的 `InitList` 臂）
/// ⇒ 「取过址」这件事没被记上 ⇒ `a` 留在候选表里。修好那一处之后这里仍要保留：
/// 代回器不该依赖「上游一定没漏」，`&x` 里的 `x` 本来就不是一次读。
fn subst_cprop_designator(
    e: &mut Expr,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) {
    match e {
        Expr::Ident { .. } => {},
        // `&*p`：`p` 自己是个值，照常代。
        Expr::Deref { e: x, .. } => subst_cprop_expr_scoped(x, cands, visible, clean),
        Expr::Index { arr, idx, .. } => {
            subst_cprop_designator(arr, cands, visible, clean);
            subst_cprop_expr_scoped(idx, cands, visible, clean);
        },
        Expr::Member { expr, .. } => subst_cprop_designator(expr, cands, visible, clean),
        // 其余形状（语句表达式、复合字面量……）拿不准就不动。
        _ => {},
    }
}

/// 这条表达式（含子树、含语句表达式的块体、含初始化器）里是否出现了候选名字。
fn expr_mentions_any(e: &Expr, cands: &HashMap<String, Expr>) -> bool {
    expr_mentions_name(e, &|n| cands.contains_key(n))
}

/// `expr_mentions_any` 的谓词版：哪些名字算「命中」交给调用方定（常量候选表、
/// 或是「被调方的形参/局部名单」）。
fn expr_mentions_name(e: &Expr, hit: &dyn Fn(&str) -> bool) -> bool {
    match e {
        Expr::Ident { name, .. } => hit(&name.name),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_mentions_name(l, hit) || expr_mentions_name(r, hit)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::VaArg { ap: x, .. } => expr_mentions_name(x, hit),
        Expr::Index { arr, idx, .. } => {
            expr_mentions_name(arr, hit) || expr_mentions_name(idx, hit)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_mentions_name(cond, hit)
                || expr_mentions_name(then_, hit)
                || expr_mentions_name(else_, hit)
        },
        Expr::Call { callee, args, .. } => {
            expr_mentions_name(callee, hit) || args.iter().any(|a| expr_mentions_name(a, hit))
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            inputs.iter().any(|o| expr_mentions_name(o, hit))
                || outputs.iter().any(|o| expr_mentions_name(o, hit))
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => expr_mentions_name(x, hit),
                InitItem::Designated { designator, value } => {
                    designator_mentions_name(designator, hit) || expr_mentions_name(value, hit)
                },
            })
        },
        Expr::StmtExpr { block, .. } => block.items.iter().any(|it| item_mentions_name(it, hit)),
        Expr::Offsetof { data, .. } => data.indices.iter().any(|e| expr_mentions_name(e, hit)),
        _ => false,
    }
}

fn designator_mentions_name(d: &crate::ast::Designator, hit: &dyn Fn(&str) -> bool) -> bool {
    match d {
        crate::ast::Designator::Index(e) => expr_mentions_name(e, hit),
        crate::ast::Designator::Range(first, last) => {
            expr_mentions_name(first, hit) || expr_mentions_name(last, hit)
        },
        crate::ast::Designator::Chain(parts) => {
            parts.iter().any(|part| designator_mentions_name(part, hit))
        },
        crate::ast::Designator::Field(_) => false,
    }
}

fn item_mentions_name(it: &BlockItem, hit: &dyn Fn(&str) -> bool) -> bool {
    match it {
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_ref()
            .map(|e| expr_mentions_name(e, hit))
            .unwrap_or(false),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .map(|b| b.items.iter().any(|i| item_mentions_name(i, hit)))
            .unwrap_or(false),
        BlockItem::Stmt(s) => stmt_mentions_name(s, hit),
        _ => false,
    }
}

fn stmt_mentions_name(s: &Stmt, hit: &dyn Fn(&str) -> bool) -> bool {
    match s {
        Stmt::Block { b, .. } => b.items.iter().any(|i| item_mentions_name(i, hit)),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => expr_mentions_name(e, hit),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_mentions_name(cond, hit)
                || stmt_mentions_name(then_, hit)
                || else_
                    .as_ref()
                    .map(|e| stmt_mentions_name(e, hit))
                    .unwrap_or(false)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_mentions_name(cond, hit) || stmt_mentions_name(body, hit)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref()
                .map(|i| stmt_mentions_name(i, hit))
                .unwrap_or(false)
                || cond
                    .as_ref()
                    .map(|c| expr_mentions_name(c, hit))
                    .unwrap_or(false)
                || step
                    .as_ref()
                    .map(|c| expr_mentions_name(c, hit))
                    .unwrap_or(false)
                || stmt_mentions_name(body, hit)
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            expr_mentions_name(expr, hit)
                || prelude.iter().any(|i| item_mentions_name(i, hit))
                || cases
                    .iter()
                    .any(|c| c.body.items.iter().any(|i| item_mentions_name(i, hit)))
        },
        Stmt::Label { stmt, .. } => stmt_mentions_name(stmt, hit),
        // **`asm goto` 的操作数也是「提到」**。漏了这条，`drop_dead_inline_temps` 会把
        // 只在 `"i"(形参临时量)` 里出现的声明当死代码删掉 —— 删的是声明，留下的是
        // 指向它的 asm goto，codegen 只能报
        // `E0311: impossible constraint ... (expression: __inlN$_key)`。
        // 实测 `kernel/sched/fair.c`：`static_branch_likely(&sched_feat_keys[…]` 一族
        // （26 条）全部死在这一步，`reweight_task_fair` 的 AST 里只剩操作数、没有声明。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            inputs.iter().any(|o| expr_mentions_name(o, hit))
                || outputs.iter().any(|o| expr_mentions_name(o, hit))
        },
        Stmt::GotoIndirect { expr, .. } => expr_mentions_name(expr, hit),
        _ => false,
    }
}

fn subst_cprop_stmt(
    s: &mut Stmt,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> bool {
    let mut changed = false;
    match s {
        Stmt::If {
            cond, then_, else_, ..
        } => {
            changed |= subst_cprop_in_expr(cond, cands, visible, clean);
            changed |= subst_cprop_stmt(then_, cands, visible, clean);
            if let Some(el) = else_ {
                changed |= subst_cprop_stmt(el, cands, visible, clean);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            changed |= subst_cprop_in_expr(cond, cands, visible, clean);
            changed |= subst_cprop_stmt(body, cands, visible, clean);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                changed |= subst_cprop_stmt(i, cands, visible, clean);
            }
            if let Some(c) = cond {
                changed |= subst_cprop_in_expr(c, cands, visible, clean);
            }
            if let Some(st) = step {
                changed |= subst_cprop_in_expr(st, cands, visible, clean);
            }
            changed |= subst_cprop_stmt(body, cands, visible, clean);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            changed |= subst_cprop_in_expr(expr, cands, visible, clean);
            // prelude 里声明的候选不外泄到 case 体：跳 `case` 标号能跳过它的初始化。
            changed |= subst_cprop_block(prelude, cands, visible, clean);
            for c in cases.iter_mut() {
                changed |= subst_cprop_block(&mut c.body.items, cands, visible, clean);
            }
        },
        Stmt::Block { b, .. } => changed |= subst_cprop_block(&mut b.items, cands, visible, clean),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            changed |= subst_cprop_into_stmt_exprs(e, cands, visible, clean)
        },
        Stmt::Label { stmt, .. } => changed |= subst_cprop_stmt(stmt, cands, visible, clean),
        // asm 语句（含 `asm goto`）的**输入**操作数也是对局部名的真实读取，以前整臂
        // 漏了：内联把 `static_key_false(arch_static_branch(key, false))` 逐层展开后，
        // 操作数停在临时量 `__inlN$_branch` 上，编码期拿不到立即数，直接
        // `error[E0311]: impossible constraint in 'asm' … (expression: __inl2$_branch,
        // in function use)`（站点 `arch/x86/include/asm/jump_label.h:37` 的
        // `JUMP_TABLE_ENTRY("%c0 + %c1", "%l[l_yes]")`）—— jump-label 全内核在用，
        // 不代这一条就是整批 TU 编不过。
        //
        // 两道限制：① 只代 `inputs`，不代 `outputs` —— 输出/读写操作数是 asm 要**写**的
        // 地方，换成常量等于把写入目标变成一个立即数；② 只在约束「非要立即数不可」时代，
        // 判据沿用 `asm_constraints::constraint_is_immediate_only`（与上面
        // `Expr::AsmExpr` 那一臂、以及内联器的操作数裁剪共用同一份口径），寄存器/内存约束
        // 保持原样，不改变它们的编码路径。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                inputs,
                input_constraints,
                ..
            } = &mut **data;
            for (op, c) in inputs.iter_mut().zip(input_constraints.iter()) {
                if crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c) {
                    // 只在真的会换东西时报 changed（`subst_cprop_expr_scoped` 不回报结果，
                    // 拿它当“已改”会把上层迭代当成无限收敛信号）。
                    let will = matches!(&*op, Expr::Ident { name, .. }
                        if cands.contains_key(name.name.as_str()) && !clean.contains(name.name.as_str()));
                    subst_cprop_expr_scoped(op, cands, visible, clean);
                    changed |= will;
                }
            }
        },
        _ => {},
    }
    changed
}

/// 只下探到**语句表达式**块与**赋值右值**为止：块里按项/作用域正常走
/// （`subst_cprop_items`），块外只有「即将被存进左值的值」会被代成常量，其余值位置
/// （`return x;`、`f(x);` ……）一个字符也不改 —— 本 pass 的职责是「把常量送进存储，
/// 让位置轴接下去」，不是通用常量传播。
///
/// 为什么值位置必须挡住（这一条是实测打回来的）：本轮修好候选值模型（[`store_value_as`]）
/// 之前，`long r1 = (*dp = 300);` 的候选值按宽松口径算成 300（真值 44），而语句值位置的
/// 读一被代回，`return r1;` 就静默返回 300 —— `ssa_assign_value` 的 narrow 与
/// `nested_vla_upvar_capture` 的 v 只在 -O1 红（-O2/-O3 的 SSA 重建按左值重新载入，
/// 把错盖住）。值模型修好后这条不再产生错值，但该位置本来就不在职责内：多代只会让
/// 产物无谓漂移，且每多一处值位置（位域、volatile、左值转换）就多一条要单独论证的格。
///
/// 赋值右值是唯一例外，而且必须保留：`r1 = r2;`（r2 已知常量）代成 `r1 = 0;` 之后
/// 位置轴才看得见这条存储，`if (r1)` 才能折 —— 内核那族「只有声明没有定义」的编译期
/// 陷阱函数就靠这一步清掉（`iommu_amdv1.o` 的 `__pt_no_sw_bit`、`net/ethtool/ioctl.o`
/// 等 6 处 `____wrong_branch_error`）。
///
/// 为什么要进语句表达式：`BUILD_BUG_ON` 所在的 `({ … })` 常常只是某条表达式语句/返回值
/// 一部分（`r = fv(514);`、`return fv(514);`），不进去就永远折不动那条断言的死分支。
fn subst_cprop_into_stmt_exprs(
    e: &mut Expr,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
) -> bool {
    subst_cprop_values(e, cands, visible, clean, false)
}

/// [`subst_cprop_into_stmt_exprs`] 的本体。`reads` 只在**赋值右值**里为真：那里换掉
/// 一个已知常量是等值改写，而且正是位置轴要的「常量存储」；其余位置只负责往下找
/// 语句表达式块。
fn subst_cprop_values(
    e: &mut Expr,
    cands: &HashMap<String, Expr>,
    visible: &HashMap<String, Expr>,
    clean: &std::collections::HashSet<String>,
    reads: bool,
) -> bool {
    match e {
        Expr::StmtExpr { block, .. } => subst_cprop_block(&mut block.items, cands, visible, clean),
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_cprop_values(l, cands, visible, clean, reads)
                | subst_cprop_values(r, cands, visible, clean, reads)
        },
        // **赋值只代源位，不代目标位**：目标位是「要往哪儿写」，把它换成常量就是把
        // 写入目标改成立即数。而源位本来就是「这次要存进去的值」—— 代成已知常量后
        // 位置轴（`propagate_const_stores_forward`）才能把名字当常量读。
        // 实测代价（`if (0) { r2 = 1; goto e; } else { r2 = 0; goto e; } e: ; r1 = r2;
        // if (r1) 陷阱;`，最小件 `.work_tmp/repro_cprop_across_label.c`）：函数里有
        // `goto`+标号就进不了 SSA/SCCP 的回写通道，cprop 是唯一的代回机会，代不动 ⇒
        // 恒假支塌不掉 ⇒ 内核那族「只有声明没有定义」的编译期陷阱函数活到链接期。
        Expr::Assign { r, .. } => subst_cprop_values(r, cands, visible, clean, true),
        Expr::Ident { name, .. } => {
            if reads
                && visible.contains_key(name.name.as_str())
                && !clean.contains(name.name.as_str())
            {
                subst_cand_reads_expr(e, visible, clean);
                return true;
            }
            false
        },
        // `&x` 是左值指示符不是读：代成 `&常量` 就错了（与
        // [`subst_cprop_designator`] 同一口径）。
        Expr::AddrOf { e: x, .. } => {
            if reads {
                subst_cprop_designator(x, cands, visible, clean);
                false
            } else {
                subst_cprop_values(x, cands, visible, clean, false)
            }
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => subst_cprop_values(x, cands, visible, clean, reads),
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => subst_cprop_values(x, cands, visible, clean, reads),
        Expr::Call { callee, args, .. } => {
            let mut ch = subst_cprop_values(callee, cands, visible, clean, reads);
            for a in args {
                ch |= subst_cprop_values(a, cands, visible, clean, reads);
            }
            ch
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            // 三元选择子的**条件位**按「读」代回，两支仍按调用方的 `reads` 口径：
            // 条件不属于「值位置」，它正是本 pass 明文负责的条件/选择子替换。
            // 现场 execute/20010119-1.c：内联后 `__inl0$_a = 10;` 后面紧跟
            // `(__builtin_constant_p(__inl0$_a) ? ((__inl0$_a) > 20000 ? undef() : bar(...))
            //   : baz(...));`，谓词已经答 1，但 `__inl0$_a > 20000` 若留在运行时，
            // `undef` 的引用就活到链接期。代回条件位后由 `fold_expr` 折成 `bar(...)`。
            subst_cprop_values(cond, cands, visible, clean, true)
                | subst_cprop_values(then_, cands, visible, clean, reads)
                | subst_cprop_values(else_, cands, visible, clean, reads)
        },
        Expr::Index { arr, idx, .. } => {
            subst_cprop_values(arr, cands, visible, clean, reads)
                | subst_cprop_values(idx, cands, visible, clean, reads)
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &mut **data;
            let mut ch = false;
            for op in inputs.iter_mut().chain(outputs.iter_mut()) {
                ch |= subst_cprop_values(op, cands, visible, clean, reads);
            }
            ch
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            let mut ch = false;
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => ch |= subst_cprop_values(x, cands, visible, clean, reads),
                    InitItem::Designated { value, .. } => {
                        ch |= subst_cprop_values(value, cands, visible, clean, reads)
                    },
                }
            }
            ch
        },
        _ => false,
    }
}

fn function_inline(module: &mut Module, level: u8) {
    let prog = module.source_mut();
    let fenv_access = prog.fenv_access;
    // 函数体只按 `Arc` 快照一次（展开时读的是这一份**原始**体，与旧实现同语义，
    // 保证产物逐字节不变）。先用原始 `prog` 扫描全 TU 的调用点/事实，随后只对
    // 真正作为直接调用目标的函数克隆快照：未调用的函数体不再深拷。
    let has_body = prog
        .decls
        .iter()
        .any(|d| matches!(d, Decl::Func(f) if f.body.is_some()));
    if !has_body {
        return;
    }
    // `forced_only()` 现在只筛 `always_inline` 的 `Arc`，不再深拷整张表。
    // At level 0 only `__always_inline` callees (or flatten callers) can be
    // expanded.  When no flatten caller exists, build the forced-only table
    // directly so the second O2 pass does not snapshot or query the full TU.
    let only_forced_table = level == 0
        && !prog
            .decls
            .iter()
            .any(|d| matches!(d, Decl::Func(f) if f.is_flatten && f.body.is_some()));
    let (table, forced_table) = if only_forced_table {
        (InlineTable::build_forced_from_program(prog), None)
    } else {
        let table = InlineTable::build_from_program(prog);
        let forced = if inline_walk_enabled() {
            Some(table.forced_only())
        } else {
            None
        };
        (table, forced)
    };
    // The arm-body helper table depends only on the immutable snapshot table;
    // build it once per call instead of once per huge caller.  Rebuilding it
    // inside the caller loop showed up as ~0.4s on sqlite3.c.
    let arm_single_table =
        if arm_small_pass_enabled() && inline_walk_enabled() && inline_arm_expr_enabled() {
            Some(table.single_return_only())
        } else {
            None
        };
    let _s_walk = crate::pass_probe::span("function_inline#walk");
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            let caller_flatten = f.is_flatten;
            let caller_is_hot = f.is_hot;
            if let Some(body) = &mut f.body {
                // 判决行只带 callee 名，而同一 callee 可能在十几个 caller 里展开；
                // 报障时要能把每条 INLINE 归到具体 caller（同一个 caller 的判决是连着的）。
                if inline_trace_enabled() {
                    eprintln!("CALLER| {}", f.name.name);
                }
                // 闸门关着时这一条通道什么都不管，不必再付一次全树量尺与站点收集。
                let walk_arms = {
                    let _s = crate::pass_probe::span("function_inline#prepare");
                    inline_walk_enabled() && arms_walkable(body)
                };
                if inline_trace_enabled() && inline_walk_enabled() {
                    // 预算的归因行：调格阵时要知道「哪个 caller 被哪条线挡住」，而不只是
                    // 产物变了。`walk_arms` 直接打真实判决，**不在这里重算公式**：上一版
                    // 就是在这重算少了一个 `threaded_channel_enabled()`，默认档恒报
                    // 「walk_arms=true」，会把「通道没开」读成「开了但没收益」。
                    let nodes = arm_body_nodes(body);
                    eprintln!(
                        "BUDGET| func={} nodes={nodes} limit={} threaded={} walk_arms={}",
                        f.name.name,
                        arm_budget_limit(),
                        has_threaded_dispatch(body),
                        walk_arms
                    );
                }
                // 本 caller 的语句位置展开预算：每个 caller 独立复位，所以一个巨型
                // caller 再也不会把整棵 AST 撑大（TU 级预算见 `DCC_INLINE_BODY_TU_NODES`）。
                let caller_budget = caller_splice_budget();
                CALLER_SPLICE_NODES_LEFT.with(|c| c.set(caller_budget));
                CALLER_SPLICE_NODES_TOTAL.with(|c| c.set(caller_budget));
                {
                    let _s = crate::pass_probe::span("function_inline#visit");
                    // 记「首趟有没有整块跳过 `Label`/`Switch`/`GotoIndirect`」，
                    // 兜底那趟只在有时才有活可干。
                    reset_inline_walk_skipped();
                    inline_calls_in_block(
                        body,
                        &table,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        0,
                        walk_arms,
                    );
                }
                // 臂体预算闸门关掉时（`nodes` 超上限：实测 `intel_pmu_init` 6109 对 800），
                // 上面那趟整体不进 `switch`/`Label` 臂体，于是臂里的 `__always_inline`
                // 调用点一字未动 —— 而它是**语义要求**，不是「要不要顺便内联」的成本判断。
                // 残留调用点会让 DCE 保留 callee 定义，定义体里的 `"i"(形参)` 直接编不出来。
                // 这里补一趟只带强制内联函数的遍历：表里没别的函数，成本模型全部落空，
                // 真正被展开的只剩 `__always_inline`。
                // `flatten` 调用者要求体内所有调用都展开，那一档只能用完整表。
                // 首趟什么都没跳过时（体内没有 Label/Switch/GotoIndirect）这一趟是空转，
                // 直接省掉 —— 展开的判决与产物都逐字节不变。
                if !walk_arms
                    && inline_walk_enabled()
                    && inline_walk_skipped()
                    && arm_small_pass_enabled()
                {
                    let sub = match (&forced_table, caller_flatten) {
                        (Some(forced), false) => forced,
                        _ => &table,
                    };
                    let _s = crate::pass_probe::span("function_inline#visit_forced");
                    inline_calls_in_block(
                        body,
                        sub,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        0,
                        true,
                    );
                    if inline_arm_expr_enabled() && inline_walk_skipped() {
                        if let Some(single) = arm_single_table.as_ref() {
                            if !single.funcs.is_empty() {
                                let _s = crate::pass_probe::span("function_inline#visit_arm_expr");
                                ARM_EXPR_PASS.with(|c| c.set(true));
                                inline_calls_in_block(
                                    body,
                                    single,
                                    level,
                                    caller_flatten,
                                    caller_is_hot,
                                    fenv_access,
                                    0,
                                    true,
                                );
                                ARM_EXPR_PASS.with(|c| c.set(false));
                            }
                        }
                    }
                }
                if caller_budget != 0 {
                    let left = CALLER_SPLICE_NODES_LEFT.with(|c| c.get());
                    let used = caller_budget.saturating_sub(left);
                    CALLER_SPLICE_MAX_USED.with(|c| {
                        if used > c.get() {
                            c.set(used);
                        }
                    });
                }
            }
        }
    }
    if inline_trace_enabled() {
        let left = BODY_SPLICE_NODES_LEFT.with(|c| c.get());
        let total = BODY_SPLICE_NODES_TOTAL.with(|c| c.get());
        let max_caller = CALLER_SPLICE_MAX_USED.with(|c| c.get());
        let n_funcs = prog
            .decls
            .iter()
            .filter(|d| matches!(d, Decl::Func(f) if f.body.is_some()))
            .count();
        eprintln!(
            "INLINE| funcs={n_funcs} body_budget_left={left} total={total} max_caller_splice_used={max_caller}"
        );
    }
}

// Inline cost model
//
// Estimates the code-size impact of inlining a function call.
// Used by the O3 heuristic path and reserved for future O1/O2 cost-driven
// inlining.
//
// The model is intentionally simple (AST node counting) since dcc operates
// on the pre-lowering AST, not a CFG/SSA.  The goal is to prevent
// code-size blow-up from inlining large or complex callees while still
// capturing the common kernel pattern of small accessor/macro functions.

// 内联成本上限的**唯一来源**
//
// 五套上限以前散在六个地方（`try_inline_call` 的 20/40/120、`stmt_splice_cost_ok`
// 200/4000/100000），任一处改动都不会被另外几处看见 —— 那正是「放宽表达式位置」
// 回归里无法判断「是准入变了还是成本变了」的原因。现在只有 [`cost_limit`] 一处
// 决定限额，实测值只在这里出现。

/// `-O3` 零参小函数的投机上限（gcc `max-inline-insns-single` 口径的旧值）。
/// 现在只作为 [`INLINE_COST_LIMIT_HOT`] 的基数：表达式位置自 起统一走
/// [`INLINE_COST_LIMIT_EXPR`]（120 ⊇ 20），这一档因此不再单独生效。
const INLINE_COST_LIMIT_O3_ZERO_ARG: usize = 20;

/// `__attribute__((hot))` callers：`-O2` 起按 2× 零参档放宽（40）。
const INLINE_COST_LIMIT_HOT: usize = 2 * INLINE_COST_LIMIT_O3_ZERO_ARG;

/// PGO/hot 语句位置的整块展开上限：普通档（200）的 2 倍（400）。
/// hot 调用点或 hot 被调方的调用频率由 profile 证明，放宽到 2× 与 gcc PGO
/// 的热调用点内联预算同向，仍受 TU/调用点预算与单点/强制档优先级约束。
const INLINE_COST_LIMIT_HOT_STMT: usize = 2 * INLINE_COST_LIMIT_STMT;

/// 表达式位置、`static` 小函数在 `-O2` 起的成本上限（AST 节点数）。
///
/// 对齐 gcc `-O2 -finline-functions` 的口径 —— 表达式位置的内部链接小函数
/// 也照样展开（gcc 的 `max-inline-insns-single` 约 70 条指令，AST 节点数约为其两倍）。
///
/// 为什么必须做：语句位置早有 [`INLINE_COST_LIMIT_STMT`]（200）的通用路，
/// 表达式位置却一直卡在 20，于是 `VM_BUG_ON_PAGE(bad_range(zone, page), page)` 这类
/// **实参位置**的小 static 函数（cost 22）永远留独立副本，深调用链上每个都白占
/// 一层帧（16KB 内核栈上 40 层就是几千字节）。判据仍要求实参无副作用
/// （逐表达式替换会按形参出现次数克隆实参）。
const INLINE_COST_LIMIT_EXPR: usize = 120;

/// 语句位置、多调用点 `static` 函数整块展开的上限（200）。
///
/// 按 Lua/SQLite 实测分布选的：`ldo.c`/`lstate.c` 里那批小助手（`checkmode` 26、
/// `unroll` 43、`resetCI` 68、`resume_error` 75、`stack_init` 84、`preinit_thread` 100、
/// `finishCcall` 125、`correctstack` 127）全在 200 以内，而 `moveresults` 210 这类
/// 已不值得整块搬进 caller。单调用点另有 [`INLINE_COST_LIMIT_SINGLE_SITE`]（单点不
/// 复制代码，放宽到不设限）；按统一 200 内联时 Lua fib 反而慢 2.5%，I-cache 代价盖过
/// 省下的 call。
const INLINE_COST_LIMIT_STMT: usize = 200;

/// `always_inline`/`flatten` 整块展开的上限：多调用点档的 20 倍（4000）。
/// 它保护的是 I-cache（「把一个 500 行的体复制 50 遍」），不是语义。
const INLINE_COST_LIMIT_ALWAYS: usize = 20 * INLINE_COST_LIMIT_STMT;

/// 只有一个调用点时整块展开的上限：单点不复制代码，放宽到「实际上不设限」。
const INLINE_COST_LIMIT_SINGLE_SITE: usize = 100_000;

/// `-O1` 的语句位置预算（只作用于「显式 inline 的普通调用点」——`-O1` 的
/// level 门只放这类 callee 进来，见 [`cost_limit`] 上方 `LEVEL_ALWAYS_ONLY` 的判据）。
///
/// 为什么与 [`INLINE_COST_LIMIT_STMT`]（200）分开：200 是 `-O2` 的口径，`-O1`
/// 按它展开内核头文件里成批的 `static inline`（`mm/memory.i` 实测 19 470 次内联、
/// 节点成本合计 529 791，`.text` 877 KB 对 12-07 的「-O1 不展开显式 inline」
/// 677 KB，+30%），后续每个 pass 都要在放大后的 AST 上重扫一遍 —— 一个 TU 多
/// 2.2 s / +45 MB。`-O1` 的定位是「便宜的优化」，gcc 的 early inliner 在 `-O1`
/// 也只搬小体（cost 12 个 AST 节点 ≈ gcc `early-inlining-insns` 的几条指令）。
/// 这两条线在 `mm/memory.i` 上把 `-O1` 拉回 12-02 的水平（同机交替测：4.2 s /
/// 282 MB 对 4.5 s / 280 MB），`.text` 还比它小 5%。
const INLINE_COST_LIMIT_STMT_O1: usize = 12;

/// `-O1` 的单调用点预算。`-O2` 起单点放宽到不设限（不复制代码），但 `-O1`
/// 仍要挡「只有一个调用点的大体」：它一样把调用者的 AST 撑大，下游 pass 的
/// 成本随之上来。
const INLINE_COST_LIMIT_SINGLE_SITE_O1: usize = 48;

/// 尺寸护栏（单元增长预算）：本 TU 里**非强制、表达式位置**的整块展开总共
/// 只许搬这么多 AST 节点。
///
/// 为什么单靠 `cost_limit` 不够：它管的是「一个体多大」，而尺寸是「体大小 × 副本数」。
/// 表达式位置的展开会跟着 caller 的每一份**展开副本**走，即使只放行 `cost <= 20`
/// 小体，`sched/core` 也能累出 +6.5%（1000+ 个站点，每个站点一份体）。
/// 预算按节点计费、按 TU 复位，口径与 gcc 的 `inline-unit-growth` 同向：小 TU
/// （夹具、驱动）感觉不到它，大 TU 里它把「小体 × 海量站点」压住。
const INLINE_EXPR_SPLICE_NODE_BUDGET: usize = 1200;

/// 巨型 TU（含 > [`INLINE_GIANT_FUNC_NODES`] 函数，如 `sqlite3.c`）的表达式位置
/// 展开预算：普通 TU 保持 1200（size-guard 语义不变），巨型 TU 放宽到 5000 ——
/// 实测 `sqlite3.c -O2` 静态指令 −914、`.text` −3.7 KB，编译时间不变；再放到
/// 2500 会因边界分支把整 TU 撑到 4 MB，禁止盲调。
const INLINE_GIANT_TU_EXPR_NODES: usize = 5000;

/// 语句位置（**非强制**）整块展开的每 TU 节点预算：`0` = 不限（默认值，判决与历史一致）。
///
/// 表达式位置的预算（[`INLINE_EXPR_SPLICE_NODE_BUDGET`]）只压住 `({ … })` 绑定；
/// `function_inline` 的墙钟大头是**语句位置**的整块搬运（cost ≤ `INLINE_COST_LIMIT_STMT`
/// 与单点 ≤ `INLINE_COST_LIMIT_SINGLE_SITE` 两条通道）。这个预算给那条通道一个可测旋钮：
/// 按节点计费、按 TU 复位、只对非强制调用点扣。默认 0（不限）⇒ 产物零变化；
/// 用 `DCC_INLINE_BODY_TU_NODES=<n>` 打开才有产物差异。
const INLINE_BODY_SPLICE_NODE_BUDGET: usize = 0;

/// 单个 caller 的语句位置（**非强制**）展开预算（AST 节点数）。
///
/// 为什么按 caller 而不是只按 TU：内核 6 个 KPI TU 的 TU 级用量是 6.7 万…25.5 万节点
/// （`sched/fair` 最多），任何低于 25 万的 TU 级默认值都会改变内核产物；而
/// `sqlite3.c` 的膨胀集中在个别巨型 caller（`balance` 一个函数的 SSA 就有 5088 块），
/// 一个 20 万的 TU 预算都拦不住它。按 caller 计费可以取一个远低于内核峰值的阈值：
/// 单个内核函数远到不了这个量级，巨型 caller 则被截断。
///
/// 计费口径与 [`INLINE_BODY_SPLICE_NODE_BUDGET`] 相同，只对非强制、语句位置的
/// 整块展开扣；`DCC_INLINE_CALLER_NODES=<n>` 覆盖（`0` = 不限，回到历史行为）。
const INLINE_CALLER_SPLICE_NODE_BUDGET: usize = 20_000;

/// 巨型 TU 的语句位置展开默认总预算（判定见 [`INLINE_GIANT_FUNC_NODES`]）。
///
/// 为什么按「单个函数的体量」而不是 TU 总量判定：内核 6 个 KPI TU 的语句位置用量是
/// 6.7 万…25.5 万节点、AST 总量 17 万…34 万，`sqlite3.c` 的 AST 总量（33.4 万）与它们
/// 重叠，函数个数（2610）甚至比内核（5856…9314）更少 —— 任何按 TU 规模的判据都会误伤
/// 内核。真正的区别是单函数体量：内核最大 1119…1871 节点，`sqlite3.c` 最大 17050
/// （`balance`）。inline 的墙钟随**总搬运节点数**线性增长（实测约 0.37 ms/节点），
/// 只在「含巨型函数」的 TU 上启用 6 万节点的总预算，可以保住内核产物逐字节不变，
/// 又把 `sqlite3.c -O2` 从 257 s 压到约 48 s。
const INLINE_GIANT_TU_BODY_NODES: usize = 60_000;

/// 「巨型函数」的 AST 节点门槛：内核最大 1871，SQLite 最大 17050，取 4000 分界。
const INLINE_GIANT_FUNC_NODES: usize = 4_000;

fn caller_splice_budget() -> usize {
    static ON: OnceLock<usize> = OnceLock::new();
    *ON.get_or_init(|| {
        env_usize("DCC_INLINE_CALLER_NODES").unwrap_or(INLINE_CALLER_SPLICE_NODE_BUDGET)
    })
}

std::thread_local! {
    /// 当前 TU 还剩多少节点可花（见 [`INLINE_EXPR_SPLICE_NODE_BUDGET`]）。
    /// TU 内的优化是单线程的（driver 的 `thread::scope` 按文件分工），所以
    /// thread-local 就是「按 TU」；入口 [`optimize_with_full_target`] 负责复位。
    static EXPR_SPLICE_NODES_LEFT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(INLINE_EXPR_SPLICE_NODE_BUDGET) };
    /// 语句位置展开的余额（见 [`INLINE_BODY_SPLICE_NODE_BUDGET`]）；`0` = 不限。
    static BODY_SPLICE_NODES_LEFT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(INLINE_BODY_SPLICE_NODE_BUDGET) };
    /// 本 TU 的语句位置展开总预算（`DCC_INLINE_TRACE` 的 `INLINE|` 行用它算实际用量）。
    static BODY_SPLICE_NODES_TOTAL: std::cell::Cell<usize> =
        const { std::cell::Cell::new(INLINE_BODY_SPLICE_NODE_BUDGET) };
    /// 当前 caller 的语句位置展开余额（见 [`INLINE_CALLER_SPLICE_NODE_BUDGET`]）。
    /// 每个 caller 进入遍历前复位；`0` = 不限。
    static CALLER_SPLICE_NODES_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 当前 caller 的预算总量（`DCC_INLINE_TRACE` 打印实际用量）。
    static CALLER_SPLICE_NODES_TOTAL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 本 TU 里单个 caller 的最大语句位置展开用量（`DCC_INLINE_TRACE` 的读数）。
    static CALLER_SPLICE_MAX_USED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 正处在「巨型 caller 臂体单 return/简单体补扫」中：该趟的表达式位置
    /// BodySplice 不占全 TU 表达式预算（只限 `simple_body_only` 表体量）。
    static ARM_EXPR_PASS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 本 TU 是否启用「巨型 caller 臂体小函数补扫」：只在同时含巨型函数与
    /// 大量函数的 amalgamation TU（如 sqlite3.c）启用；普通 TU/夹具保持旧的
    /// walk_arms 闸门语义逐字节不变。
    static ARM_SMALL_PASS_TU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn arm_small_pass_enabled() -> bool {
    ARM_SMALL_PASS_TU.with(|c| c.get())
}

/// 当前 TU 是否是巨型 amalgamation TU（含巨型函数、函数多且 AST 总量大）。
/// IPA 特化用它决定是否禁止把特化克隆再内联：巨型 TU 里克隆内联会把下游
/// SSA/AST 流水放大数倍，小 TU 仍允许克隆内联以折掉常量分支。
pub(crate) fn giant_amalgamation_tu() -> bool {
    ARM_SMALL_PASS_TU.with(|c| c.get())
}

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
}

/// 复位本 TU 的表达式位置/语句位置展开预算。
///
/// 两个 `DCC_*` 覆盖只在**复位时**读一次环境变量（每 TU 一次，不在判决热路径上）。
/// 极小 callee 不占 TU 语句展开预算：gcc 的 `-O2` 对 accessor 级小函数会无条件
/// 内联，即使 TU 预算已用完。默认 0（旧行为）；用 `DCC_INLINE_SMALL_FREE=<n>` 标定。
fn inline_small_free_limit() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    // Default 0: exempting small callees from the statement-splice budget once
    // it is exhausted let the giant SQLite TU grow enough AST to add several
    // seconds across every downstream optimization pass.  Keep the opt-in knob
    // for targeted measurements, but do not bypass the budget by default.
    *N.get_or_init(|| env_usize("DCC_INLINE_SMALL_FREE").unwrap_or(0))
}

fn inline_single_free_limit() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| env_usize("DCC_INLINE_SINGLE_FREE").unwrap_or(360))
}

fn inline_arm_names() -> &'static Vec<String> {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        std::env::var("DCC_INLINE_ARM_NAMES")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn inline_arm_small_limit() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    // 30 keeps the arm-body helper pass focused on the cheapest simple bodies;
    // the wider 120 limit was measured to grow the SQLite AST and slow all
    // later passes without changing correctness.
    *N.get_or_init(|| env_usize("DCC_INLINE_ARM_SMALL").unwrap_or(30))
}

fn inline_arm_expr_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("DCC_INLINE_ARM_EXPR") {
        Ok(v) => v != "0",
        Err(_) => true,
    })
}

fn reset_expr_splice_budget(module: &Module) {
    let n_funcs = module
        .source()
        .decls
        .iter()
        .filter(|d| matches!(d, Decl::Func(f) if f.body.is_some()))
        .count();
    let mut total_nodes = 0usize;
    let mut max_nodes = 0usize;
    for d in &module.source().decls {
        if let Decl::Func(f) = d {
            if let Some(b) = &f.body {
                let n = b.items.iter().map(item_node_count).sum::<usize>();
                total_nodes += n;
                max_nodes = max_nodes.max(n);
            }
        }
    }
    if inline_trace_enabled() {
        eprintln!(
            "INLINE| decl_funcs={n_funcs} total_nodes={total_nodes} max_func_nodes={max_nodes}"
        );
    }
    let giant_tu = max_nodes > INLINE_GIANT_FUNC_NODES;
    ARM_SMALL_PASS_TU.with(|c| {
        c.set(giant_tu && n_funcs >= 500 && total_nodes >= 100_000);
    });
    let expr = env_usize("DCC_INLINE_TU_NODES").unwrap_or(if giant_tu {
        INLINE_GIANT_TU_EXPR_NODES
    } else {
        INLINE_EXPR_SPLICE_NODE_BUDGET
    });
    // TU 级语句预算：显式 env 优先；否则只有巨型 TU 才启用（见
    // [`INLINE_GIANT_TU_BODY_NODES`]），普通 TU 保持「不限」⇒ 内核产物逐字节不变。
    let body = match env_usize("DCC_INLINE_BODY_TU_NODES") {
        Some(n) => n,
        None => {
            if giant_tu {
                INLINE_GIANT_TU_BODY_NODES
            } else {
                INLINE_BODY_SPLICE_NODE_BUDGET
            }
        },
    };
    EXPR_SPLICE_NODES_LEFT.with(|c| c.set(expr));
    BODY_SPLICE_NODES_LEFT.with(|c| c.set(body));
    BODY_SPLICE_NODES_TOTAL.with(|c| c.set(body));
    CALLER_SPLICE_NODES_LEFT.with(|c| c.set(0));
    CALLER_SPLICE_NODES_TOTAL.with(|c| c.set(0));
    CALLER_SPLICE_MAX_USED.with(|c| c.set(0));
}

/// 从预算里扣 `nodes` 个节点；余额不足返回 `false`（不扣）。
fn charge_expr_splice(nodes: usize) -> bool {
    EXPR_SPLICE_NODES_LEFT.with(|c| {
        let left = c.get();
        if left < nodes {
            false
        } else {
            c.set(left - nodes);
            true
        }
    })
}

/// 同 [`charge_expr_splice`]，但针对语句位置通道；余额 `0` 表示不限（默认）。
fn charge_body_splice(nodes: usize) -> bool {
    // caller 级预算先扣：巨型 caller 的整块搬运在源头截断，避免它把 AST 撑大后
    // 再进 SSA（`sqlite3.c:balance` 的 5088 块就是这么来的）。
    let caller_ok = CALLER_SPLICE_NODES_LEFT.with(|c| {
        let left = c.get();
        if left == 0 {
            true
        } else if left < nodes {
            false
        } else {
            c.set(left - nodes);
            true
        }
    });
    if !caller_ok {
        return false;
    }
    BODY_SPLICE_NODES_LEFT.with(|c| {
        let left = c.get();
        if left == 0 {
            return true;
        }
        if left < nodes {
            false
        } else {
            c.set(left - nodes);
            true
        }
    })
}

/// 表达式位置**非强制**整块展开（`({ … })` 绑定）的单个体上限：与逐表达式替换
/// 同值（[`INLINE_COST_LIMIT_EXPR`]，120）。
///
/// 单个体的尺寸靠这一档，**副本数**靠 [`INLINE_EXPR_SPLICE_NODE_BUDGET`] 的单元增长
/// 预算兜底：两者必须一起看——cost_limit 单独管不住「小体 × 海量站点」，实测
/// `sched/fair` 在只限 120 不限预算时 `.text` 从 607557B 涨到 726109B（+19.5%），
/// 其中 `update_tg_cfs_*`（cost 305/724）与 `propagate_entity_load_avg`（cost 66）
/// 在 20 多个 caller 里各多出 2 份体。大体的展开仍由 forced（4000）与语句位置
/// （[`INLINE_COST_LIMIT_STMT`]）两条原有通道负责。
const INLINE_COST_LIMIT_EXPR_SPLICE: usize = INLINE_COST_LIMIT_EXPR;

/// 内联请求的**求值位置**。它只影响两件事：档位/深度门槛，以及「让位给逐表达式替换」
/// 这条顺序约束（`Stmt`/`LoopCond` 的调用点才可能被单 `return` 体接管）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InlinePos {
    /// 语句位置（表达式语句 / 尾 `return` / `if` 条件 / `for` 的 init 与 body 递归）。
    Stmt,
    /// 表达式位置（实参、算子、三元支、`return f(x) * 2` …），展开结果包成语句表达式。
    Expr,
    /// 循环条件（`while`/`do`/`for` 的条件表达式）。
    LoopCond,
    /// 值被丢弃的位置（`for` 的 step、逗号左侧、`void` 调用）。
    Discarded,
    /// 初始化器 / 初始化列表里的表达式。
    Init,
    /// `asm goto` 操作数里的表达式。
    AsmGotoOperand,
}

/// 调用点**目的地**的形状：决定展开要不要一个结果临时量。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DestShape {
    /// 调用点本身就是一个值（表达式位置）或尾 `return`。
    Value,
    /// 结果要落到某个左值 / 条件 / 复合赋值上，必须有结果临时量。
    NeedsRv,
    /// 值被丢弃。
    Discarded,
}

/// 展开**机制**。两个机制的准入集合不同（不是保守程度不同，而是「搬什么」不同）：
/// `ExprSubst` 只搬返回表达式，所以「体能不能整体搬」这类判据与它无关；
/// `BodySplice` 把整个体搬进调用方，`asm` 点名/嵌套/老式定义/大局部/臂体预算都适用。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InlineMech {
    /// 逐表达式替换（单 `return 表达式;` 体）。
    ExprSubst,
    /// 整块展开（语句 / 语句表达式 / 块）。
    BodySplice,
}

/// 一次内联请求。[`inline_decision`] 是它的**唯一**消费者。
///
/// 字段分三类：调用点事实（position/dest/depth/args…）、被调方事实（callee/cost/…）、
/// 以及调用方事实（caller_flatten/caller_is_hot/level/walk_arms）。准入判据不再写在
/// 各入口里 —— 入口只负责把这三类事实填对，然后照判决执行机制。
pub(crate) struct InlineRequest<'a> {
    pub position: InlinePos,
    pub mech: InlineMech,
    pub callee: &'a FuncDecl,
    /// 本 TU 的内联表：`named_by_asm` 与递归闭包两条判据要它（惰性，不预先算）。
    pub funcs: &'a InlineTable,
    pub caller_flatten: bool,
    pub caller_is_hot: bool,
    pub level: u8,
    /// 该 callee 在本 TU 里的直接调用点数（单点放宽、多点卡成本都要它）。
    pub call_sites: usize,
    /// 实参个数（与 `callee.params.len()` 分开传：变参转发路径要多出来的那些）。
    pub args_len: usize,
    /// 实参本身（成本模型按「体 + 实参副本」量；只有 `COST` 判据走到时才量）。
    pub args: &'a [Expr],
    pub args_have_side_effects: bool,
    /// 调用点是否接受「实参有副作用」：形参先存临时量时求值次数不变。
    pub allow_effectful_args: bool,
    /// 丢弃位置允许**非强制** callee 进通用展开（逗号左侧那一格）。
    pub allow_unforced: bool,
    pub walk_arms: bool,
    pub fenv_access: bool,
    pub dest: DestShape,
    /// 预算好的成本（`cost_known=false` 时由 [`inline_decision`] 在 `COST` 判据处量）。
    pub cost: u32,
    pub cost_known: bool,
    pub depth: u32,
    /// 调用点是 `return f(...)`：语句展开那条臂的「结尾 return 可省」判据要用。
    pub in_return: bool,
    /// 变参 `__builtin_va_arg_pack()` 转发/包长度是否允许（逐表达式替换与复杂体整体搬移）。
    pub variadic_pack_ok: bool,
    /// 「单 `return` 体让位给逐表达式替换」的规则（顺序约束，见 [`YieldRule`]）。
    pub yield_rule: YieldRule,
    /// 表达式位置是否允许普通 `static inline`（`DCC_INLINE_EXPR_STATIC`）。
    pub expr_static_allowed: bool,
    /// 本次请求要过哪几条判据（见 [`gates`]）。判据本体只有一份，
    /// 入口只声明「我用哪几条」—— 这样「E 不量成本」「A 不看体能否搬」这些
    /// 历史差别是**显式**的，而不是散在四个函数体里的隐式差别。
    pub gates: GateMask,
    /// 被调方的事实（`FuncFacts`）。`function_inline` 跑在事实集物化之前，
    /// 所以今天恒为 `None`；有值时只做交叉校验与 trace 归因，不参与判决。
    pub facts: Option<&'a crate::facts::FuncFacts>,
}

/// 单 `return` 体「让位」给逐表达式替换的规则。
///
/// 这是**顺序约束**而不是保守程度：`({ … })` 绑定会把一条本来可以逐表达式替换的
/// 调用点改成「临时量 + 标签 + goto」，而 -O0 产物与反汇编快照认的是前者。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum YieldRule {
    /// 不让位（逐表达式替换自己的通道）。
    Never,
    /// 体恰好是一条 `return;` / `return expr;` 就让位（语句展开通道）。
    AnyReturn,
    /// 体是一条不带标签跳转的 `return expr;` 就让位（表达式位置包 `({…})`）。
    ReturnExprJumpFree,
    /// `always_inline` 且体是一条 `return expr;` 就让位（整块展开通用路）。
    AlwaysInlineReturnExpr,
}

/// 判据集合的位掩码。每个内联入口显式选一个（[`gates`] 模块里的常量），
/// 新增入口必须表态，不能默默继承别处的判据。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct GateMask(pub u32);

impl GateMask {
    const NONE: GateMask = GateMask(0);
    const fn with(self, other: GateMask) -> GateMask {
        GateMask(self.0 | other.0)
    }
    fn has(self, other: GateMask) -> bool {
        self.0 & other.0 == other.0
    }
}

/// 各条判据的位与按入口组合好的集合。
///
/// 一条判据一个位；「同一条判据在不同入口上口径不同」的地方用**修饰位**表达
/// （`LEVEL_STRICT`/`LEVEL_ALWAYS_ONLY`、`DEPTH_HARD`/`DEPTH_ALWAYS_ONLY`），
/// 而不是在入口里再写一遍 if。
mod gates {
    use super::GateMask;

    pub(super) const NOT_LISTED: GateMask = GateMask(1 << 0);
    pub(super) const RETURNS_TWICE: GateMask = GateMask(1 << 1);
    /// GCC 语义的 noinline：`noinline` 且**不是** `always_inline`（后者优先）。
    pub(super) const NOINLINE: GateMask = GateMask(1 << 2);
    /// 任何 `noinline` 都拒（整块展开两入口的历史口径，不做 always_inline 豁免）。
    pub(super) const NOINLINE_STRICT: GateMask = GateMask(1 << 3);
    /// 档位闸门：`level < 2` 拒；默认强制内联豁免。
    pub(super) const LEVEL: GateMask = GateMask(1 << 4);
    /// 修饰：`level < 2` 一律拒（无豁免）。
    pub(super) const LEVEL_STRICT: GateMask = GateMask(1 << 5);
    /// 修饰：只豁免 `always_inline`（`flatten` 不豁免）。
    pub(super) const LEVEL_ALWAYS_ONLY: GateMask = GateMask(1 << 6);
    /// 深度闸门；默认强制内联完全不限（逐表达式替换的历史口径）。
    pub(super) const DEPTH: GateMask = GateMask(1 << 7);
    /// 修饰：固定 24 层，不看 forced。
    pub(super) const DEPTH_HARD: GateMask = GateMask(1 << 8);
    /// 修饰：`always_inline` 24 层、其余 8 层。
    pub(super) const DEPTH_ALWAYS_ONLY: GateMask = GateMask(1 << 9);
    pub(super) const VARIADIC_ARITY: GateMask = GateMask(1 << 10);
    /// 逐表达式替换的机制形状：只搬一条返回表达式。
    pub(super) const EXPR_BODY: GateMask = GateMask(1 << 11);
    /// 返回表达式里的**直接**递归（逐表达式替换只查这一种）。
    pub(super) const EXPR_RECURSION: GateMask = GateMask(1 << 12);
    /// 返回表达式里带标签/跳转（只搬表达式会留下悬空引用）。
    pub(super) const EXPR_JUMPS: GateMask = GateMask(1 << 13);
    /// 只接 `always_inline`/`flatten`。
    pub(super) const FORCED_ONLY: GateMask = GateMask(1 << 14);
    /// 语句展开的体形：`[声明]* [表达式语句|无标签 asm]* [return?]`。
    pub(super) const SIMPLE_SHAPE: GateMask = GateMask(1 << 15);
    pub(super) const LINKAGE: GateMask = GateMask(1 << 16);
    pub(super) const PARAM_SHAPE: GateMask = GateMask(1 << 17);
    pub(super) const SPLICABLE: GateMask = GateMask(1 << 18);
    pub(super) const RECURSION: GateMask = GateMask(1 << 19);
    pub(super) const COST: GateMask = GateMask(1 << 20);
    pub(super) const LARGE_FRAME: GateMask = GateMask(1 << 21);
    pub(super) const ARM_BUDGET: GateMask = GateMask(1 << 22);
    /// 需要结果临时量的形状不接返 void。
    pub(super) const NEEDS_RV_VOID: GateMask = GateMask(1 << 23);
    /// 值位置不接返 void（无条件）。
    pub(super) const REQUIRE_RET_VALUE: GateMask = GateMask(1 << 24);
    /// 逐表达式替换非 hot 档只接 `static`（forced/hot 豁免）。
    pub(super) const EXPR_STATIC_ONLY: GateMask = GateMask(1 << 25);
    /// 逐表达式替换的实参副作用（forced/hot 豁免）。
    pub(super) const EXPR_EFFECTFUL_ARGS: GateMask = GateMask(1 << 26);
    /// 整块展开：只在 `dest == NeedsRv` 时看实参副作用。
    pub(super) const EFFECTFUL_ARGS_RV: GateMask = GateMask(1 << 27);
    /// 整块展开：无条件看实参副作用。
    pub(super) const EFFECTFUL_ARGS: GateMask = GateMask(1 << 28);
    /// `DCC_INLINE_WALK` 闸门：关着时通用路不接 `always_inline`。
    pub(super) const WALK_GATE: GateMask = GateMask(1 << 29);
    /// 丢弃位置：只接 void，且要求 forced 或调用点明说 `allow_unforced`。
    pub(super) const VOID_DISCARD: GateMask = GateMask(1 << 30);
    /// 开关：表达式位置是否允许普通 `static inline`。
    pub(super) const EXPR_STATIC_OPEN: GateMask = GateMask(1 << 31);

    const ATTR: GateMask = GateMask::NONE
        .with(NOT_LISTED)
        .with(RETURNS_TWICE)
        .with(NOINLINE_STRICT);

    /// `try_inline_call`（逐表达式替换）。历史上它就不看「体能否整体搬」、
    /// 不做递归闭包搜索（只查返回表达式里的直接递归），也不量大局部对象 ——
    /// 因为它只搬返回表达式，那几条判据的对象根本不会被搬进调用方。
    pub(crate) const EXPR_SUBST: GateMask = GateMask::NONE
        .with(NOT_LISTED)
        .with(RETURNS_TWICE)
        .with(NOINLINE)
        .with(VARIADIC_ARITY)
        .with(LEVEL)
        .with(DEPTH)
        .with(EXPR_BODY)
        .with(EXPR_RECURSION)
        .with(EXPR_JUMPS)
        .with(COST)
        .with(EXPR_STATIC_ONLY)
        .with(EXPR_EFFECTFUL_ARGS);

    /// `try_stmt_inline_call`（强制内联的简单体语句展开）：只有属性与深度/元数，
    /// 不量成本、不看体形状（它自己的结构检查就是形状判据）。
    pub(crate) const STMT_SIMPLE: GateMask = GateMask::NONE
        .with(NOT_LISTED)
        .with(RETURNS_TWICE)
        .with(VARIADIC_ARITY)
        .with(DEPTH_HARD)
        .with(FORCED_ONLY)
        .with(SIMPLE_SHAPE);

    /// `try_static_inline_general`（整块展开的通用路）。
    pub(crate) const BODY_SPLICE: GateMask = ATTR
        .with(LEVEL_ALWAYS_ONLY)
        .with(DEPTH_ALWAYS_ONLY)
        .with(VARIADIC_ARITY)
        .with(WALK_GATE)
        .with(LINKAGE)
        .with(PARAM_SHAPE)
        .with(SPLICABLE)
        .with(RECURSION)
        .with(COST)
        .with(LARGE_FRAME)
        .with(NEEDS_RV_VOID)
        .with(EFFECTFUL_ARGS_RV);

    /// `inline_forced_call_as_stmt_expr`（表达式位置包成 `({ … })`）。它另外自己
    /// 过一条臂体展开预算，历史上也没有成本/大局部两档 —— 那两档由借道的
    /// `try_static_inline_general` 接手。
    pub(crate) const STMT_EXPR: GateMask = ATTR
        .with(LEVEL)
        .with(DEPTH_HARD)
        .with(VARIADIC_ARITY)
        .with(LINKAGE)
        .with(PARAM_SHAPE)
        .with(SPLICABLE)
        .with(RECURSION)
        .with(REQUIRE_RET_VALUE)
        .with(EFFECTFUL_ARGS)
        .with(ARM_BUDGET)
        // 非强制调用点在这里只做一件事：被拒（留给成本模型）——
        // 除非 `DCC_INLINE_EXPR_STATIC` 打开。
        .with(EXPR_STATIC_OPEN);

    /// 打开后 `STMT_EXPR` 的集合：多两条「只能由非强制调用点触发」的判据
    /// —— 档位（普通 `static inline` 要 `-O2` 起）、表达式档成本上限（120）
    /// 与「只接 static」。
    /// 强制内联仍然不被这几条看到（`LEVEL` 对 forced 豁免、`cost_limit` 对 forced
    /// 走 4000、`EXPR_STATIC_ONLY` 对 forced 豁免），所以打开它不改变
    /// `always_inline` 的既有判决。
    pub(crate) const STMT_EXPR_OPEN: GateMask = STMT_EXPR.with(COST).with(EXPR_STATIC_ONLY);

    /// `inline_discarded_call_expr`：只判「返 void」「档位/深度」，其余交给借道的
    /// 通用臂（它会再走一遍 [`super::inline_decision`]）。
    pub(crate) const DISCARDED: GateMask = LEVEL_STRICT.with(DEPTH_HARD).with(VOID_DISCARD);
}

/// 判决：`Accept` 带出成本与限额（`DCC_INLINE_TRACE` 的归因行要用），
/// `Reject` 带出**唯一**的拒绝理由（静态串或需要拼数字的串）。
pub(crate) enum InlineVerdict {
    Accept {
        cost: usize,
        limit: usize,
        forced: bool,
        depth_limit: u32,
    },
    Reject(&'static str),
    RejectWhy(String),
}

impl InlineVerdict {
    fn reject_reason(&self) -> &str {
        match self {
            InlineVerdict::Reject(r) => r,
            InlineVerdict::RejectWhy(r) => r.as_str(),
            InlineVerdict::Accept { .. } => "accept",
        }
    }
}

/// PGO 热度阈值开关：`DCC_PGO=0` 关闭 profile 驱动的内联/展开放宽（风险兜底）。
fn pgo_hot_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_PGO").as_deref() != Ok("0"))
}

/// profile-guided 内联放宽判据（与 `PgoIntegrationContext::should_inline` 对齐）：
/// hot callee 优先内联；hot caller 只放宽 non-cold callee，cold callee 不借道。
fn pgo_hot_inline(req: &InlineRequest<'_>) -> bool {
    pgo_hot_enabled()
        && req.level >= 2
        && (req.callee.is_hot || (req.caller_is_hot && !req.callee.is_cold))
}

/// 成本上限的**单一来源**：五套上限 + 单调用点放宽全在这里决定。
///
/// 取值顺序就是 gcc 的优先关系：程序员明说（`always_inline`/`flatten`）> 调用点上下文
/// （单点/hot）> 档位。`ExprSubst` 的强制内联返回 `usize::MAX`：逐表达式替换只搬返回
/// 表达式、不复制体，历史上就不量成本（改成 4000 会把一批 `__always_inline` 的
/// 单表达式体从「已展开」改成「留副本」，那是产物变更而不是成本收紧）。
pub(crate) fn cost_limit(req: &InlineRequest<'_>) -> usize {
    let forced = req.callee.is_always_inline || req.caller_flatten;
    let hot = pgo_hot_inline(req);
    match req.mech {
        InlineMech::ExprSubst => {
            if forced {
                usize::MAX
            } else if hot {
                // hot 是放宽而不是收紧：保留普通表达式档的上限，不能掉回 40。
                INLINE_COST_LIMIT_EXPR.max(INLINE_COST_LIMIT_HOT)
            } else {
                INLINE_COST_LIMIT_EXPR
            }
        },
        InlineMech::BodySplice => {
            // 表达式位置（`({ … })` 绑定）与逐表达式替换同一档：都是「把一个值算出来」；
            // 非强制调用点另受 尺寸护栏的两层约束，强制内联仍走 always 档
            // （它的上限保护 I-cache，不是准入）。
            //
            // 尺寸护栏（两层）：单个体看 [`INLINE_COST_LIMIT_EXPR_SPLICE`]（120），
            // 副本数看 [`INLINE_EXPR_SPLICE_NODE_BUDGET`]（本 TU 1200 节点）。两层缺一
            // 不可：只限单体时，`sched/fair` 从 607557B 涨到 726109B（+19.5%）；
            // 只限总数时，一个 cost 400 的大体也能把预算一口吃光。预算在
            // `inline_decision` 的最后一道扣（被拒的调用点不计费）。
            if req.position == InlinePos::Expr {
                if forced {
                    INLINE_COST_LIMIT_ALWAYS
                } else {
                    INLINE_COST_LIMIT_EXPR_SPLICE
                }
            } else if req.call_sites <= 1 {
                // 单点放宽优先于强制档：单点不复制代码，`always_inline` 也吃这条
                // （历史上 `stmt_splice_cost_ok` 就是这个优先级，改动它会变产物）。
                // `-O1` 的非强制调用点例外：单点的大体照样放大调用者，只放到
                // [`INLINE_COST_LIMIT_SINGLE_SITE_O1`]。`always_inline`/`flatten`
                // 是程序员硬要求，仍然不设限。
                if forced || req.level >= 2 {
                    INLINE_COST_LIMIT_SINGLE_SITE
                } else {
                    INLINE_COST_LIMIT_SINGLE_SITE_O1
                }
            } else if forced {
                INLINE_COST_LIMIT_ALWAYS
            } else if hot {
                INLINE_COST_LIMIT_HOT_STMT
            } else if req.level >= 2 {
                INLINE_COST_LIMIT_STMT
            } else {
                INLINE_COST_LIMIT_STMT_O1
            }
        },
    }
}

/// 语句展开通道能搬的体形（[`simple_stmt_body_ok`] 去掉「尾部 return 是否可省」
/// 这一条**调用点相关**的判据之后的部分）。
///
/// 体形本身只取决于 callee 体，可以在建表时一次算好；`in_return` 是调用点事实，
/// 判决时再和它组合，见 [`CalleeFacts::simple_shape_ok`]。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SimpleBodyShape {
    /// 体里有控制流/特殊存储/非尾 return，任何调用点都拒。
    #[default]
    NotOk,
    /// 项合法，但没有结尾 `return`。
    NoTailReturn,
    /// 项合法且以 `return` 结尾。
    TailReturn,
}

/// 语句展开通道的体形判据（纯借用扫描，不建任何节点）：
/// `[VarDecl（无 static/extern/tls/cleanup/register/alias/asm_label/VLA）]*
///  [表达式语句 | 无标签 asm goto]*  [return?]`。
///
/// 判据本体放在这里供 [`inline_decision`] 使用；入口随后按同一形状**搬运**，
/// 但不再自带一份「什么形状能搬」的 if。
fn simple_stmt_body_ok(body: &Block, in_return: bool, ret_is_void: bool) -> bool {
    match simple_stmt_body_shape(body) {
        SimpleBodyShape::TailReturn => true,
        // 结尾 return 可省：只有「调用点是表达式语句」且 callee 返 void 时。
        SimpleBodyShape::NoTailReturn => !in_return && ret_is_void,
        SimpleBodyShape::NotOk => false,
    }
}

fn simple_stmt_body_shape(body: &Block) -> SimpleBodyShape {
    if body.items.is_empty() {
        return SimpleBodyShape::NotOk;
    }
    let n = body.items.len();
    let mut saw_ret = false;
    for (i, item) in body.items.iter().enumerate() {
        if saw_ret {
            return SimpleBodyShape::NotOk;
        }
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.is_static
                    || v.is_extern
                    || v.is_thread_local
                    || v.cleanup_fn.is_some()
                    || v.register_name.is_some()
                    || v.alias_name.is_some()
                    || v.asm_label.is_some()
                    || type_has_vla_dim(&v.ty)
                {
                    return SimpleBodyShape::NotOk;
                }
            },
            BlockItem::Decl(Decl::Typedef { .. })
            | BlockItem::Decl(Decl::StructDef(_))
            | BlockItem::Decl(Decl::UnionDef(_))
            | BlockItem::Decl(Decl::EnumDef(_)) => {},
            BlockItem::Stmt(Stmt::Expr { .. }) => {},
            BlockItem::Stmt(Stmt::AsmGoto { data, .. }) => {
                if !data.goto_labels.is_empty() {
                    return SimpleBodyShape::NotOk;
                }
            },
            BlockItem::Stmt(Stmt::Return { .. }) if i + 1 == n => saw_ret = true,
            _ => return SimpleBodyShape::NotOk,
        }
    }
    if saw_ret {
        SimpleBodyShape::TailReturn
    } else {
        SimpleBodyShape::NoTailReturn
    }
}

/// 内联准入的**唯一**判决点。
///
/// 入口只填事实（调用点/被调方/调用方三类），判据一条都不写在入口里：
/// 哪些判据生效由 [`GateMask`] 的命名组合常量声明。成本上限只由 [`cost_limit`]
/// 决定；成本本身只在 `COST` 判据真的走到时才量（历史顺序是「先形状后成本」，
/// 提前量一遍会让被形状拒掉的 callee 白付一次全树量尺）。
fn body_has_undefined_direct_call(body: &Block, funcs: &InlineTable) -> bool {
    let mut names = std::collections::HashSet::new();
    collect_callees_block(body, &mut names);
    names
        .iter()
        .any(|name| !name.starts_with("__builtin_") && funcs.get(name).is_none())
}

/// Count call expressions in a body (recursively through nested statements).
/// Used as an O3 code-growth guard: splicing a call-heavy cold/error helper
/// such as `print_usage` into several call sites bloats the caller and pushes
/// hot loops out of I-cache without buying runtime.
fn body_call_count(body: &Block) -> usize {
    let mut n = 0usize;
    for item in &body.items {
        if let BlockItem::Stmt(s) = item {
            walk_stmt_ref(s, &mut |e| {
                if matches!(e, Expr::Call { .. }) {
                    n += 1;
                }
            });
        }
    }
    n
}

pub(crate) fn inline_decision(req: &InlineRequest<'_>) -> InlineVerdict {
    use gates::*;
    let f = req.callee;
    let g = req.gates;
    let name = f.name.name.as_str();
    let forced = f.is_always_inline || req.caller_flatten;
    // 这两个是调用方事实，判据本体用不到（执行机制与 trace 才会用）；读一下让
    // dead_code 不会把它们当成没人用的接口面。
    let _ = (req.walk_arms, req.fenv_access, req.facts.is_some());

    if g.has(NOT_LISTED) && inline_not_listed(name) {
        return InlineVerdict::Reject("DCC_INLINE_NOT 点名否决");
    }
    // returns_twice（setjmp 族/vfork/getcontext）：内联会把「二次返回」点复制进
    // 调用方，连 always_inline 也拒（与 GCC 一致）。
    if g.has(RETURNS_TWICE) && f.returns_twice {
        return InlineVerdict::Reject("returns_twice");
    }
    if g.has(NOINLINE) && f.is_noinline && !f.is_always_inline {
        return InlineVerdict::Reject("noinline attribute");
    }
    if g.has(NOINLINE_STRICT) && f.is_noinline {
        return InlineVerdict::Reject("noinline attribute");
    }
    // 变参：只有 `__builtin_va_arg_pack()` 转发这一种形状能进逐表达式替换。
    let mut pack_ok = false;
    if g.has(VARIADIC_ARITY) {
        pack_ok = f.is_variadic && req.variadic_pack_ok && forced && req.args_len >= f.params.len();
        if f.is_variadic && !pack_ok {
            return InlineVerdict::Reject("variadic");
        }
        // pack 转发形状（pack_ok）**必须**多带实参：多出来的那些就是
        // `__builtin_va_arg_pack ()` 的展开内容，由
        // [`try_inline_variadic_pack`] 原地 splicing 进被转发的调用。
        // 对它做等参检查等于把唯一的准入形状拒掉（va-arg-pack-1 的
        // `bar(1, v5)` 是两个实参对一个形参）。
        if !pack_ok && req.args_len != f.params.len() {
            return InlineVerdict::Reject("arity mismatch");
        }
    }
    if g.has(FORCED_ONLY) && !forced {
        return InlineVerdict::Reject("只接 __always_inline/flatten");
    }
    // 修饰位自带底座：`LEVEL_ALWAYS_ONLY`/`LEVEL_STRICT` 出现即表示这条判据生效。
    // 让组合常量只写修饰位（读起来是「这一档的口径」）而不是「底座 + 修饰」两笔，
    // 少写一笔就会静默关掉整条判据 —— 这一版先踩过 `BODY_SPLICE` 漏写 `LEVEL`，
    // -O0 上把普通 `static` 语句体也展开了。
    let level_gate = g.has(LEVEL) || g.has(LEVEL_STRICT) || g.has(LEVEL_ALWAYS_ONLY);
    let depth_gate = g.has(DEPTH) || g.has(DEPTH_HARD) || g.has(DEPTH_ALWAYS_ONLY);
    if level_gate {
        let exempt = if g.has(LEVEL_STRICT) {
            false
        } else if g.has(LEVEL_ALWAYS_ONLY) {
            // 显式写了 `inline`（含 `static inline` / `extern inline`）的函数从 -O1
            // 起就允许整体展开：GCC 的 -O1 也内联这类小体，且几个用例的正确性
            // 直接押在它上面：
            //   - bcp-1.c 的 `inline int bad3(int x){return __builtin_constant_p(x);}`
            //     被 `bad3(1)` 调用，只有先展开把形参实体化成常量，谓词才答 1；
            //   - 990208-1.c 的 `static __inline__ doit` 取自身标号地址，不展开时
            //     所有调用点共用同一个标号地址（`&&label` 全等）。
            // 成本/尺寸护栏（COST / 单点 / 表达式位置预算）照旧生效。
            f.is_always_inline || (req.level >= 1 && f.is_inline)
        } else {
            forced
        };
        if req.level < 2 && !exempt {
            return InlineVerdict::RejectWhy(format!("level {} < 2", req.level));
        }
    }
    let depth_limit = if depth_gate {
        if g.has(DEPTH_HARD) {
            INLINE_MAX_DEPTH_FORCED
        } else if g.has(DEPTH_ALWAYS_ONLY) {
            if f.is_always_inline {
                INLINE_MAX_DEPTH_FORCED
            } else {
                INLINE_MAX_DEPTH
            }
        } else if forced {
            u32::MAX
        } else {
            INLINE_MAX_DEPTH
        }
    } else {
        u32::MAX
    };
    if depth_gate && req.depth >= depth_limit {
        return InlineVerdict::RejectWhy(format!("depth {} >= {depth_limit}", req.depth));
    }
    let body = f.body.as_ref();
    // 顺序约束：单 `return` 体先让给逐表达式替换（反过来会改 -O0 产物与反汇编快照）。
    if req.yield_rule != YieldRule::Never {
        if let Some(b) = body {
            if let [BlockItem::Stmt(Stmt::Return { val: Some(ret), .. })] = b.items.as_slice() {
                let steps_aside = match req.yield_rule {
                    YieldRule::AnyReturn | YieldRule::ReturnExprJumpFree => !expr_jumps_out(ret),
                    YieldRule::AlwaysInlineReturnExpr => f.is_always_inline,
                    YieldRule::Never => false,
                };
                if steps_aside {
                    return InlineVerdict::Reject("让位给逐表达式替换（单 return 体）");
                }
            } else if req.yield_rule == YieldRule::AnyReturn
                && matches!(b.items.as_slice(), [BlockItem::Stmt(Stmt::Return { .. })])
            {
                // `return;`（无值）也算：语句展开不该抢它。
                return InlineVerdict::Reject("让位给逐表达式替换（单 return 体）");
            }
        }
    }
    // 逐表达式替换的机制形状：只搬一条返回表达式。
    if g.has(EXPR_BODY) {
        let Some(b) = body else {
            return InlineVerdict::Reject("无函数体");
        };
        // va_arg_pack 转发的体会多一种合法的 `if (c) return a; return b;`
        // （见 [`inline_body_return_expr`]），所以先把它的返回值表达式取出来；
        // 其余形状依然只认单 `return`。
        let pack_ret = if forced && pack_ok {
            inline_body_return_expr(b)
        } else {
            None
        };
        let ret: &Expr = if let Some(e) = pack_ret.as_ref() {
            e
        } else if forced {
            match b.items.as_slice() {
                [BlockItem::Stmt(Stmt::Return { val: Some(e), .. })] => e,
                _ => return InlineVerdict::Reject("forced 非单 return 表达式体"),
            }
        } else {
            match extract_inline_return(b) {
                Some(e) => e,
                None => return InlineVerdict::Reject("无单 return 表达式体"),
            }
        };
        if g.has(EXPR_RECURSION) && expr_calls_name(ret, name) {
            return InlineVerdict::Reject("返回表达式里直接递归");
        }
        if g.has(EXPR_JUMPS) && expr_jumps_out(ret) {
            return InlineVerdict::Reject("表达式体里带标签/跳转（不可只搬表达式）");
        }
    }
    if g.has(WALK_GATE) && f.is_always_inline && !inline_walk_enabled() {
        return InlineVerdict::Reject("DCC_INLINE_WALK 闸门关着");
    }
    if g.has(LINKAGE) {
        // 非 static 定义若只有一个调用点且带编译期常量实参，可以做 IPA-CP 式的
        // 体复制：原定义照常发射，外部调用者语义不变（ssa-ccp-12 的 `foo(3)`）。
        // 不带常量实参的单调用点（snapshot 里的 `ret1()` 等）维持原样。
        let has_const_arg = req
            .args
            .iter()
            .any(|a| matches!(a, Expr::Int { .. } | Expr::Char { .. }));
        // 仅当复制进去后有机会把未定义符号的调用折掉时才放行：GCC 的 IPA-CP
        // 正是用这种单调用点常量实参消去 `link_error()`。不产生这类机会的
        // 单调用点非 static 函数保持出线代码，避免改动无关反汇编快照。
        // 顺序短路：`static`/`inline` 定义不需要这一次全树扫描（原来无条件先算）。
        // Stage C aggressive inlining: at -O3 any function definition in this
        // TU may be inlined at direct call sites.  The original definition is
        // still emitted, so external callers and address-taken uses remain
        // valid; only the selected call sites are expanded.
        // Keep expression-position inlining static-only: non-static bodies
        // spliced into `if`/operators expose statement-expression corner cases
        // outside the proven inline paths.  Statement/tail-return direct calls
        // are safe and cover the common aggressive case.
        let body_loop_free = body.is_some_and(|b| !crate::ssa::structure::body_has_loop(b));
        let aggressive_o3 = req.level >= 3
            && !giant_amalgamation_tu()
            && req.position == InlinePos::Stmt
            && !f.is_static
            && body_loop_free
            && body.is_some_and(|b| req.funcs.body_cost(&f.name.name, b) <= 60)
            && crate::ipa::aggressive_inline_body_ok(f);
        // -O2 small leaf helper: allow a single-call-site non-static function
        // only when it is small and loop-free, so inlining cannot create the
        // huge live ranges / register spills seen when loop bodies are spliced
        // into large callers (e.g. turing-machine O3).
        // -O2 small loop helper: a tiny single-purpose walker (e.g. the
        // turing-machine search_card) benefits from inlining at its hot call
        // site.  Keep loop-free non-static bodies out of this exception: they
        // are already handled by AST passes, and inlining them early can lose
        // attribute/constant-propagation order (attr-nonnull/static-zero).
        static SMALL_LOOP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let allow_small_loop = *SMALL_LOOP
            .get_or_init(|| std::env::var("DCC_INLINE_SMALL_LOOP").as_deref() != Ok("0"));
        let small_o2 = req.level >= 2
            && !giant_amalgamation_tu()
            && req.position == InlinePos::Stmt
            && !f.is_static
            && req.call_sites <= 4
            && allow_small_loop
            && body.is_some_and(|b| {
                crate::ssa::structure::body_has_loop(b)
                    && req.funcs.body_cost(&f.name.name, b) <= 30
                    && crate::ipa::aggressive_inline_body_ok(f)
            });
        let linkable = f.is_static
            || is_inline_only_def(f)
            || aggressive_o3
            || small_o2
            || (req.call_sites == 1
                && has_const_arg
                && body.is_some_and(|b| body_has_undefined_direct_call(b, req.funcs)));
        if !linkable
            || f.is_nested
            || f.is_old_style
            || f.alias_name.is_some()
            || req.funcs.named_by_asm(name)
        {
            return InlineVerdict::Reject(
                "linkage/shape（非 static 定义/嵌套/老式/别名/被 asm 点名）",
            );
        }
    }
    if g.has(PARAM_SHAPE)
        && f.params
            .iter()
            .any(|p| p.name.is_none() || p.vla_dim.is_some() || type_has_vla_dim(&p.ty))
    {
        return InlineVerdict::Reject("形参无名或带 VLA");
    }
    if g.has(SIMPLE_SHAPE) {
        let Some(b) = body else {
            return InlineVerdict::Reject("无函数体");
        };
        if !req
            .funcs
            .simple_shape_ok(name, b, req.in_return, matches!(f.ret_ty, Type::Void))
        {
            return InlineVerdict::Reject("体形不合语句展开（控制流/特殊存储/非尾 return）");
        }
    }
    if g.has(SPLICABLE) {
        let Some(b) = body else {
            return InlineVerdict::Reject("无函数体");
        };
        // 体能否整体搬移是 callee 的静态事实，建表时一次算好（`allow_va_arg_pack`
        // 是唯一的调用点开关，判决时补回）。
        if !req.funcs.splicable(name, b, req.variadic_pack_ok) {
            return InlineVerdict::Reject("体不可整体搬移");
        }
        // VLA 体在任何位置都可以展开。语句位置搬出来的是一个 `Stmt::Block`，
        // 它的出口在 codegen 里会发 `emit_vla_restore`；表达式位置包成 `({…})`，
        // 那条臂现在自己存/取进入时的 `%rsp`（`emit/expr/dispatch.rs` 的 StmtExpr 臂），
        // 出口归还的正是本表达式内部 `gen_vla_alloc` 的动态区，而且不会连外侧活着的
        // VLA 一起扔掉。两条路都不再泄漏动态栈，所以不再按位置分叉。
    }
    if g.has(RECURSION) && req.funcs.reaches_itself(name) {
        return InlineVerdict::Reject("递归调用闭包");
    }
    if g.has(LARGE_FRAME) && !f.is_always_inline {
        if let Some(b) = body {
            let bytes = req.funcs.max_local_bytes(name, b);
            if bytes > INLINE_LARGE_LOCAL_BYTES {
                return InlineVerdict::RejectWhy(format!(
                    "大局部对象 {bytes} B > {INLINE_LARGE_LOCAL_BYTES} B（栈帧闸门）"
                ));
            }
        }
    }
    let cost = if req.cost_known {
        req.cost as usize
    } else {
        // 体成本按 callee memo（体是只读快照），实参成本仍每次算——与
        // `estimate_inline_cost(f, b, req.args)` 逐位等价。
        body.map_or(0, |b| {
            let arg_cost: usize = req.args.iter().map(expr_node_count).sum();
            req.funcs
                .body_cost(&f.name.name, b)
                .saturating_add(arg_cost)
        })
    };
    let limit = cost_limit(req);
    if g.has(COST) && cost > limit {
        return InlineVerdict::RejectWhy(format!(
            "cost {cost} > {limit}（{} 个调用点）",
            req.call_sites
        ));
    }
    if g.has(COST)
        && !forced
        && body.is_some_and(|b| body_call_count(b) > 6)
        && req.position != InlinePos::Expr
    {
        return InlineVerdict::Reject("call-heavy body at statement position");
    }
    if g.has(NEEDS_RV_VOID) && req.dest == DestShape::NeedsRv && matches!(f.ret_ty, Type::Void) {
        return InlineVerdict::Reject("需要结果临时量却返 void");
    }
    if g.has(REQUIRE_RET_VALUE) && matches!(f.ret_ty, Type::Void) {
        return InlineVerdict::Reject("值位置却返 void");
    }
    // 逐表达式替换：只搬返回表达式、实参按形参出现次数克隆 ⇒ 有副作用就变求值次数。
    // forced/hot 档历史上不看这条（既有行为，改动它会变产物）。
    let relaxed = forced || pgo_hot_inline(req);
    if g.has(EXPR_STATIC_ONLY) && !relaxed && !f.is_static {
        return InlineVerdict::Reject("表达式替换非 hot 档只接 static");
    }
    if g.has(EXPR_EFFECTFUL_ARGS)
        && !relaxed
        && !req.allow_effectful_args
        && req.args_have_side_effects
    {
        return InlineVerdict::Reject("实参有副作用（会被逐表达式克隆多次）");
    }
    // 整块展开：形参先存临时量，只有「需要结果临时量」的形状才在意副作用。
    let effectful_applies =
        g.has(EFFECTFUL_ARGS) || (g.has(EFFECTFUL_ARGS_RV) && req.dest == DestShape::NeedsRv);
    if effectful_applies && !req.allow_effectful_args && req.args_have_side_effects {
        return InlineVerdict::Reject("实参有副作用");
    }
    if g.has(ARM_BUDGET) {
        if let Some(b) = body {
            if !req.funcs.arm_budget_ok(name, b) {
                return InlineVerdict::Reject("超出臂体展开预算");
            }
        }
    }
    if g.has(VOID_DISCARD) && !(matches!(f.ret_ty, Type::Void) && (forced || req.allow_unforced)) {
        return InlineVerdict::Reject("丢弃位置只接 void 的强制内联");
    }
    if g.has(EXPR_STATIC_OPEN) && !forced && !req.expr_static_allowed {
        return InlineVerdict::Reject(
            "表达式位置普通 static inline 未开（DCC_INLINE_EXPR_STATIC=0）",
        );
    }
    // 尺寸护栏的最后一道：表达式位置的非强制整块展开从本 TU 的节点预算里扣。
    // 必须放在所有拒绝判据之后 —— 否则「被拒的调用点」也会消耗预算，开关关着的
    // TU 就会白白少掉额度。
    if !forced
        && matches!(req.mech, InlineMech::BodySplice)
        && req.position == InlinePos::Expr
        && !(ARM_EXPR_PASS.with(|c| c.get()) && cost <= inline_arm_small_limit())
        && !charge_expr_splice(cost.max(1))
    {
        return InlineVerdict::Reject("表达式位置展开预算用完（尺寸护栏）");
    }
    // 语句位置（非强制）同样受本 TU 的节点预算约束；默认余额 0 = 不限，
    // 只有 `DCC_INLINE_BODY_TU_NODES=<n>` 打开时才可能走到拒绝。
    if !forced
        && matches!(req.mech, InlineMech::BodySplice)
        && req.position != InlinePos::Expr
        && cost > inline_small_free_limit()
        && !(ARM_EXPR_PASS.with(|c| c.get()) && cost <= inline_arm_small_limit())
        && !(req.call_sites == 1 && cost <= inline_single_free_limit())
        && !charge_body_splice(cost.max(1))
    {
        return InlineVerdict::Reject("语句位置展开预算用完（DCC_INLINE_BODY_TU_NODES）");
    }
    InlineVerdict::Accept {
        cost,
        limit,
        forced,
        depth_limit,
    }
}

/// Count AST nodes in an expression (recursive).
fn expr_node_count(e: &Expr) -> usize {
    match e {
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::SizeofExpr { .. }
        | Expr::AlignofTy { .. }
        | Expr::AlignofExpr { .. }
        | Expr::Offsetof { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::VaArgPack { .. }
        | Expr::LabelAddr { .. } => 1,
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => 1 + expr_node_count(e),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. }
        | Expr::Comma { l, r, .. } => 1 + expr_node_count(l) + expr_node_count(r),
        Expr::Cond {
            cond, then_, else_, ..
        } => 1 + expr_node_count(cond) + expr_node_count(then_) + expr_node_count(else_),
        Expr::Call { callee, args, .. } => {
            1 + expr_node_count(callee) + args.iter().map(expr_node_count).sum::<usize>()
        },
        Expr::Member { expr, .. } => 1 + expr_node_count(expr),
        Expr::VaArg { ap, .. } => 1 + expr_node_count(ap),
        Expr::StmtExpr { block, .. } => 1 + block.items.iter().map(item_node_count).sum::<usize>(),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            1 + inits.iter().map(init_node_count).sum::<usize>()
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            1 + outputs
                .iter()
                .chain(inputs.iter())
                .map(expr_node_count)
                .sum::<usize>()
        },
    }
}

pub(crate) fn item_node_count(item: &BlockItem) -> usize {
    match item {
        BlockItem::Stmt(s) => stmt_node_count(s),
        BlockItem::Decl(Decl::Var(v)) => 1 + v.init.as_ref().map_or(0, expr_node_count),
        BlockItem::Decl(Decl::Func(f)) => {
            1 + f
                .body
                .as_ref()
                .map_or(0, |b| b.items.iter().map(item_node_count).sum::<usize>())
        },
        // 类型定义与 `asm` 块不含可展开的调用点（`GlobalAsm` 的文本里可能的调用今天
        // 就不在内联器视野里），按叶子计 1。列全而不是 `_ => 1`：`Decl` 新加变体时必须
        // 在这里显式表态（与 `src/ast_dispatch.rs` 的 walker 同一条纪律）。
        BlockItem::Decl(Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_)) => 1,
        BlockItem::Decl(Decl::Typedef { .. } | Decl::GlobalAsm { .. }) => 1,
    }
}
