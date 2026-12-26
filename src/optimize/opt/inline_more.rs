fn subst_cand_reads_items(
    items: &mut [BlockItem],
    cands: &mut HashMap<String, Cand>,
    dirty: &mut std::collections::HashSet<String>,
) {
    // 本块新压入的候选名，离开本块时弹出：代回只在声明所在的作用域内成立。
    // 不这么做就会漏掉「内层同名局部遮蔽外层对象」与「声明之前的读属于另一个
    // 对象（同名的全局）」两种情形 —— 它们都会拿到错值而不是报错。
    let mut pushed: Vec<String> = Vec::new();
    for it in items {
        match it {
            BlockItem::Stmt(s) => subst_cand_reads_stmt(s, cands, dirty),
            BlockItem::Decl(Decl::Var(v)) => {
                // 声明本身先处理（初值在声明之后才有效），再看初值里嵌的 asm。
                // 候选值多接一条「链」：初值本身不是常量，但整体就是一个已知候选的读。
                // 内联嵌套两层以上必然是这个形状：`__inl$_nr = __inl$_bit`，而
                // `__inl$_bit = <caller 的常量实参>`。不接链的话，第二层内联出来的
                // `"i" (1 << (nr & 7))` 永远等不到常量（实测 `kernel/ptrace.o` 的 `wait_on_bit`：
                // `include/linux/wait_bit.h:72` 是 `if (!test_bit_acquire(bit, word)) return 0;`，
                // 而 `bit` 在 caller 里就是个字面量，却因为多了一层临时量而报 E0311）。
                // 只能接「初值恰好是一个 Ident 读」：别的形状里混着候选名不叫常量初值。
                // 存储期/属性那一串排除项与 [`const_foldable_init`] 同口径（`static` 局部
                // 可被别的调用改， TLS 同理），所以这里不能绕过它们。
                let chain_ok = !v.is_static
                    && !v.is_extern
                    && !v.is_thread_local
                    && v.cleanup_fn.is_none()
                    && v.register_name.is_none()
                    && v.asm_label.is_none();
                // 深链：把初值里对**已有候选**的读代回，再判它能不能常量折叠。
                //
                // 内联两层以上时，形参临时量的初值往往不是裸常量，而是「拿上一层
                // 形参临时量去索引全局表」：内核 `arch_static_branch()` 被
                // `static_branch_unlikely(&perf_swevent_enabled[PERF_COUNT_SW_CPU_MIGRATIONS])`
                // 展开成两层，第二层的 `__inlN$_key = &perf_swevent_enabled[__inlM$_swevt];`
                // 里索引还是临时量名。旧口径只接「初值恰好是一个 Ident 读」这一种链，
                // 于是 `asm goto(... "i"(key) ...)` 的立即数约束永远等不到常量：
                // `kernel/sched/core.i`、`mm/memory.i`、`net/core/dev.i` 的 `-O0` 档整批
                // 报 `E0311: impossible constraint in 'asm'`（三档一直 SKIP 的直接原因）。
                //
                // **只在副本上代回，绝不写回 AST**：就地改写声明初值的形状会让后面按
                // 「`int tem = *p;`」记事实的 `forward_memory_values` 失配 —— 实测
                // `tests/fixtures/c/mem_forward.c` 的 alias test3 漏折，链接期
                // `undefined reference to 'link_error'`。代回后的值仍写进候选表，asm 操作数
                // 与分支条件读到的就是它。
                let init = const_foldable_init(v).or_else(|| {
                    if !chain_ok {
                        return None;
                    }
                    let mut probe = v.init.clone()?;
                    // 只对地址常量形状（`&…` / `(T *)&…`）做深链：`"i"(key)` 是唯一需求方。
                    // 其余形状仍走老口径（初值整体就是一个候选的读），不额外放开改写。
                    if matches!(probe, Expr::AddrOf { .. } | Expr::Cast { .. }) {
                        subst_cand_reads_expr(&mut probe, cands, dirty);
                        if const_foldable_value(v, &probe) {
                            return Some(probe);
                        }
                    }
                    match probe {
                        Expr::Ident { name: n, .. } if !dirty.contains(n.name.as_str()) => {
                            cands.get(n.name.as_str()).map(|c| c.init.clone())
                        },
                        _ => None,
                    }
                });
                if let Some(init) = init {
                    let name = v.name.name.to_string();
                    if cands.contains_key(name.as_str()) {
                        // 遮蔽：两个不同对象共用一个名字，按名字替换分不开 ⇒ 失败关闭。
                        cands.remove(name.as_str());
                        dirty.insert(name.to_string());
                    } else if !dirty.contains(name.as_str()) {
                        // 声明带 `const` 的对象不会因为「取过地址」变成可变量，
                        // 判据见 [`Cand::is_const`]。
                        let is_const = v.quals.is_const();
                        cands.insert(name.to_string(), Cand { init, is_const });
                        pushed.push(name.to_string());
                    }
                }
                if let Some(e) = &mut v.init {
                    // 初值里整棵就是 `({ … })` 时（`int ret = ({ …; });`，内联助手常见），
                    // 同样把块交给收集器跑一遍：理由与 [`subst_cand_reads_stmt`] 的表达式
                    // 语句臂一致 —— 块内自己声明的临时量必须在这里被收进来。
                    if let Expr::StmtExpr { block, .. } = e {
                        subst_cand_reads_items(&mut block.items, cands, dirty);
                    }
                    subst_asm_immediate_ops_in_expr(e, cands, dirty);
                    let mut w = std::collections::HashSet::new();
                    collect_cand_writes_expr(e, cands, &mut w);
                    dirty.extend(w);
                }
            },
            _ => {},
        }
    }
    for n in pushed {
        cands.remove(&n);
    }
}

/// 刚被强制内联搬进 caller 的那一串项里，趁早把「条件已是编译期值」的分支剪掉。
///
/// 两步缺一不可，而且必须在递归展开剩下的调用点**之前**做完：
///  1. 形参临时量代回 caller 实参（`subst_cand_reads_items`，与 `fold_asm_immediate_consts`
///     同一判据）：内核一大族 `__always_inline` 助手的体是
///     `return __builtin_constant_p(形参) ? 带 "i" 操作数的写法 : 运行时写法;`
///     （`arch/x86/include/asm/bitops.h:239` 的 `arch_test_bit_acquire`），临时量不代回就
///     折不动那个条件。
///  2. 折掉已定条件的分支。`fold_branches_stmt` 只看 `If`/`While`/`For`/`Block`，不看
///     `Return`/`Expr` 里的三元，所以这里先把这两类的表达式过一遍 `fold_expr`。
/// 不这么做就会看到实测结果：`kernel/sched/wait_bit.o` 的
/// `do { … } while (test_bit_acquire(…) && !ret)` 报
/// `E0311: ... (expression: (1 << (__inl$_nr & 7)), in function __wait_on_bit)` ——
/// 那条根本不会执行的分支被递归展开后带进了 `Stmt::Label`，之后的剪枝因为
/// 「goto 可跳入死分支标签」拒绝工作，死分支里的 `"i"(形参)` 就被当成活代码编了。
fn prune_spliced_items(items: &mut Vec<BlockItem>) {
    let mut cands: HashMap<String, Cand> = HashMap::new();
    let mut dirty = std::collections::HashSet::new();
    subst_cand_reads_items(items, &mut cands, &mut dirty);
    // 代回之后，形参临时量可能已经没人读了；但它的**初始化**还留着，而初值常常是
    // `&some_extern.key` 这样一个外部符号的地址 —— 语句照发，`.text` 里就留下一条指向
    // 外部数据的 `R_X86_64_PC32`。在 `vmlinux` 里这条重定位无害，vDSO 是 `ld -shared`，
    // 直接死在 `relocation against '__tracepoint_write_msr' in read-only section '.text'
    // can not be used when making a shared object`（实测 `vclock_gettime.o`；gcc 那边
    // 这次读早被常量传播消掉，对象里没有这条重定位）。
    drop_dead_inline_temps(items);
    // 与 `fold_constant_branches` 同一口径：死分支折叠要问「臂里的标号在臂外还有没有人跳」，
    // 否则 `asm goto` 的落点会随 `if (0)` 一起被删（`signal_64.c` 的 E1103）。
    // 逐项问 `goto_facts_of_item` 而不克隆整段 items 成临时 `Block`：本函数在每个内联
    // 展开处都跑一次，深拷一整段子树会把开销做成 O(n²)。
    let live_refs: std::collections::HashSet<String> = items
        .iter()
        .flat_map(|it| crate::ast_dispatch::goto_facts_of_item(it).0)
        .collect();
    // 这里的折叠发生在一个 spliced 块的局部：外层 `fold_constant_branches` 之后还会
    // 同一口径再扫一遍整棵树，所以这份 changed 只作丢弃用（不参与的dce 驱动）。
    let mut folded_changed = false;
    for it in items.iter_mut() {
        if let BlockItem::Stmt(s) = it {
            match s {
                Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
                    fold_expr_mut(e, false);
                },
                _ => fold_branches_stmt(s, false, &live_refs, &mut folded_changed),
            }
        }
    }
    fold_branches_block(items, false, &live_refs, &mut folded_changed);
}

/// 删掉「内联器造的、已经没人读的临时量」声明。
///
/// 判据全保守，任一条不满足就保留：
///   * 名字必须是内联器的命名（`__inl<数字>_…`）；
///   * 普通局部（非 static/extern/TLS/register 变量/有别名/带 asm 标签/带 VLA 维）；
///   * **必须有初值**且初值无副作用（没初值的声明本来也不发码）；
///   * 名字在整段 items 里再没出现过 —— [`item_mentions_name`] 已覆盖 asm 输入/输出
///     操作数、语句表达式、复合字面量与初始化器，所以「`"r"(临时量)` 还活着」这类
///     形状不会被误删。
///
/// 逐项循环直到没得删：删掉一项后，它的初值里可能又少了一个引用者。
fn drop_dead_inline_temps(items: &mut Vec<BlockItem>) {
    loop {
        let mut victim: Option<usize> = None;
        for (i, it) in items.iter().enumerate() {
            let BlockItem::Decl(Decl::Var(v)) = it else {
                continue;
            };
            if !v.name.name.starts_with("__inl")
                || v.is_static
                || v.is_extern
                || v.is_thread_local
                || v.register_name.is_some()
                || v.alias_name.is_some()
                || v.asm_label.is_some()
                || type_has_vla_dim(&v.ty)
            {
                continue;
            }
            let Some(init) = &v.init else { continue };
            if crate::semantics::expr_has_side_effects(init) {
                continue;
            }
            let name = v.name.name.to_string();
            let used = items
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && item_mentions_name(other, &|n| *n == *name));
            if !used {
                victim = Some(i);
                break;
            }
        }
        match victim {
            Some(i) => {
                items.remove(i);
            },
            None => break,
        }
    }
}

/// 把「此刻必然是常量」的变量读代进 asm 的只立即数操作数。
///
/// 为什么必须有这一步：`"i"`/`"I"`/`%c[...]` 这类约束在 GCC 里是链接期常量，而两处
/// 形状都拿不到它：
///   * 函数体内联把实参先存进 `__inlN$_x` 临时量（形参可写，不能直接代入），
///     内核 `alternative_msr_write`/`_static_cpu_has`/`arch_static_branch` 的
///     `[feature] "i" (bit)` 于是落在寄存器上，`.altinstructions`/`__jump_table` 条目
///     里就留下指向寄存器名的野重定位（objtool 报 `can't find orig instruction`）；
///   * caller 自己的「写一次的常量局部」，如 `__WARN_bug_entry` 的
///     `int __flags = ...; [fl] "i" (__flags)`。
/// GCC 靠内联后的常量传播把那次「存进临时量/局部再读回」消掉；dcc 的折叠走不到
/// asm 操作数，所以在这里按位置做等价代回。候选必须是常量初值（见
/// [`const_foldable_init`]），被写过就标脏（只有写之前的读享受代回，与 GCC 的
/// 逐点常量同口径）。
///
/// 必须跑在 `function_inline` **之后**、`resync`/codegen 之前；跑在任何 -O 档都算的
/// 位置上（`-O0` 下 `always_inline` 依然会被展开，那些临时量一样需要常量）。
fn fold_asm_immediate_consts(module: &mut Module) {
    let prog = module.source_mut();
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                let mut cands: HashMap<String, Cand> = HashMap::new();
                let mut dirty = std::collections::HashSet::new();
                // 形参不进候选表：它们的值是运行时的。内联产生的形参临时量是普通的
                // `VarDecl`（初值 = caller 实参），走下面那条按作用域压栈的路。
                subst_cand_reads_items(&mut body.items, &mut cands, &mut dirty);
            }
        }
    }
}

/// 调用点值被丢弃时改写 `return`：`return e;` → `{ e; goto end; }`，`return;` → `goto end;`。
/// 递归进所有控制流子树（callee 的 `return` 可以在任意嵌套层级上）。
fn rewrite_returns_discarded(s: &mut Stmt, end_label: &str, span: &Span) {
    match s {
        Stmt::Return { val, .. } => {
            let val = val.take();
            let goto = Stmt::Goto {
                target: Ident {
                    name: end_label.to_string().into(),
                    span: span.clone(),
                },
                span: span.clone(),
            };
            *s = match val {
                Some(e) => Stmt::Block {
                    b: Block {
                        items: vec![
                            BlockItem::Stmt(Stmt::Expr {
                                e,
                                span: span.clone(),
                            }),
                            BlockItem::Stmt(goto),
                        ],
                        span: span.clone(),
                    },
                    span: span.clone(),
                },
                None => goto,
            };
        },
        Stmt::If { then_, else_, .. } => {
            rewrite_returns_discarded(then_, end_label, span);
            if let Some(e) = else_ {
                rewrite_returns_discarded(e, end_label, span);
            }
        },
        Stmt::While { body, .. } => rewrite_returns_discarded(body, end_label, span),
        Stmt::Do { body, .. } => rewrite_returns_discarded(body, end_label, span),
        Stmt::Block { b, .. } => {
            for it in &mut b.items {
                if let BlockItem::Stmt(st) = it {
                    rewrite_returns_discarded(st, end_label, span);
                }
            }
        },
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                rewrite_returns_discarded(i, end_label, span);
            }
            rewrite_returns_discarded(body, end_label, span);
        },
        Stmt::Label { stmt, .. } => rewrite_returns_discarded(stmt, end_label, span),
        Stmt::Switch { cases, prelude, .. } => {
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    rewrite_returns_discarded(st, end_label, span);
                }
            }
            for c in cases {
                for bit in &mut c.body.items {
                    if let BlockItem::Stmt(st) = bit {
                        rewrite_returns_discarded(st, end_label, span);
                    }
                }
            }
        },
        _ => {},
    }
}

/// 内联改名的作用域栈。
///
/// 为什么必须是栈而不是一张表：见 [`inline_rename_items`] 的头注。
struct InlineScope {
    entries: Vec<(String, String)>,
}

impl InlineScope {
    /// 从形参映射起手（形参临时量在展开块的开头声明，对整个 callee 体可见）。
    fn from_map(map: &HashMap<String, String>) -> Self {
        Self {
            entries: map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    fn lookup(&self, name: &str) -> Option<String> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    fn mark(&self) -> usize {
        self.entries.len()
    }

    fn rollback(&mut self, m: usize) {
        self.entries.truncate(m);
    }
}

/// 把 callee 体里的局部声明与引用**一次**改成展开后的唯一名字（带作用域栈）。
///
/// 旧实现是两步走：先把所有层级的声明收进一张 `map`（`rename_decl_names_in_item`），
/// 再用它整棵改引用（`rename_idents_in_items`）。那张表没有作用域概念 —— 内层
/// `{ int x = 5; }` 会把形参 `x` 的表项盖掉，于是同一函数体里**外层**后续的 `x` 也变成
/// 内层那个名字。实测夹具：
///     static __always_inline int shadow(int x) { int r = ({ int x = 5; x + 1; }); return r + x; }
/// 旧实现得 11（`r=6` + 读到内层的 5），gcc 是 13。以前这条只在「嵌套块遮蔽形参」时偶发，
/// 本轮把 `({ … })` 放进了内联准入，它会变成常态，所以必须换成带作用域的单趟改写。
///
/// 唯一性用 `seq`（一次展开内只增）而不是作用域深度：同名局部在不同块里合法，
/// 唯一化后就算作用域判错也不会互串（宁可多一个槽，不要静默错值）。
fn inline_rename_items(items: &mut [BlockItem], uid: u32, seq: &mut u32, scope: &mut InlineScope) {
    for it in items {
        match it {
            // 块作用域的裸 `extern` 声明**不改名**：它命名的就是那个外部符号本身，而
            // `__compiletime_assert_N` 这一类「故意没有定义」的诊断函数更是名字即契约
            // （改了之后链接期的 `undefined reference to __inl0_l__compiletime_assert_N`
            // 完全对不上源码里的 `BUILD_BUG_ON` 位置）。不改名同时意味着调用点也不用改。
            BlockItem::Decl(Decl::Var(v)) if v.is_extern && v.init.is_none() => {},
            BlockItem::Decl(Decl::Var(v)) => {
                *seq += 1;
                let new = format!("__inl{}_l{}_{}", uid, v.name.name, *seq);
                scope.entries.push((v.name.name.to_string(), new.clone()));
                v.name.name = new.into();
                // 初始化式在**新名字入栈之后**改：C 里 `int x = x;` 的初始化式看到的
                // 就是新声明的 `x`（未初始化），与旧实现同口径。
                if let Some(e) = &mut v.init {
                    inline_rename_expr(e, uid, seq, scope);
                }
                // VLA 维度住在**类型**里（`int v[n]` 的 `n`），不是 init，也不在
                // 语句树上；与体里其它名字同批改名（见 [`rename_vla_dims_ty`]）。
                if type_has_vla_dim(&v.ty) {
                    rename_vla_dims_ty(&mut v.ty, uid, seq, scope);
                }
            },
            // 无体函数声明搬进来只为引一个外部名字，名字本身不能改。
            BlockItem::Decl(Decl::Func(_)) => {},
            BlockItem::Stmt(s) => inline_rename_stmt(s, uid, seq, scope),
            _ => {},
        }
    }
}

fn inline_rename_stmt(s: &mut Stmt, uid: u32, seq: &mut u32, scope: &mut InlineScope) {
    match s {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            inline_rename_expr(e, uid, seq, scope)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            inline_rename_expr(cond, uid, seq, scope);
            inline_rename_stmt(then_, uid, seq, scope);
            if let Some(el) = else_ {
                inline_rename_stmt(el, uid, seq, scope);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            inline_rename_expr(cond, uid, seq, scope);
            inline_rename_stmt(body, uid, seq, scope);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            // `for (int i = …; …)` 的 `i` 只在 for 自己的作用域里有效。
            let m = scope.mark();
            if let Some(i) = init {
                // `init` 在 parser 里一律是 `Stmt::Block{…}`（实测 `for (int i = 0;…)` 形状）。
                // **不能**走 Block 臂：那一支会自己压栈、改完再回滚，于是 `i` 的新名字出了
                // init 就失效 —— 条件与步进仍读外层同名变量（实测 tile_strip_order_break：
                // `for (int i…; i < 6; i++)` 的条件恒假，循环体一次不跑）。
                match &mut **i {
                    Stmt::Block { b, .. } => inline_rename_items(&mut b.items, uid, seq, scope),
                    other => inline_rename_stmt(other, uid, seq, scope),
                }
            }
            if let Some(c) = cond {
                inline_rename_expr(c, uid, seq, scope);
            }
            if let Some(st) = step {
                inline_rename_expr(st, uid, seq, scope);
            }
            inline_rename_stmt(body, uid, seq, scope);
            scope.rollback(m);
        },
        Stmt::Block { b, .. } => {
            let m = scope.mark();
            inline_rename_items(&mut b.items, uid, seq, scope);
            scope.rollback(m);
        },
        // `switch` 的 `prelude` 与所有 `case` 体属**同一个**作用域，不压栈。
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            inline_rename_expr(expr, uid, seq, scope);
            inline_rename_items(prelude, uid, seq, scope);
            for c in cases.iter_mut() {
                if let Some(v) = &mut c.val {
                    inline_rename_expr(v, uid, seq, scope);
                }
                inline_rename_items(&mut c.body.items, uid, seq, scope);
            }
        },
        // 标签名不在这里改（`prefix_labels_in_stmt` 负责）；只走它包着的语句。
        //
        // 但 parser 里 `out: long v = …;` 的形状是 `Label{stmt: Block{items:[Decl]}}`
        // —— 那个 Block 是「标签后紧跟声明」的语法包装，按 C 语义这条声明属于
        // **外层块**（后面的 `return v;` 仍看得到它）。若按普通块回滚作用域，后续
        // 引用取不到改名，于是声明写新名字的槽、读取落回旧名字的槽（实测
        // `tests/fixtures/opt/planned_frame_slots.c` 的 `labeled_decl` 在表达式位置
        // 内联后读未初始化的槽）。所以「整块只有声明」时按外层作用域改、不回滚；
        // 真正的带标签复合语句（含语句）仍按块回滚。
        Stmt::Label { stmt, .. } => {
            if let Stmt::Block { b, .. } = stmt.as_mut() {
                if b.items.iter().all(|it| matches!(it, BlockItem::Decl(_))) {
                    inline_rename_items(&mut b.items, uid, seq, scope);
                    return;
                }
            }
            inline_rename_stmt(stmt, uid, seq, scope)
        },
        // asm 语句的操作数是普通 C 表达式，形参改名后必须跟着改，否则读到 caller 的同名变量。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &mut **data;
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                inline_rename_expr(e, uid, seq, scope);
            }
        },
        Stmt::Invoke { call, .. } => inline_rename_stmt(call, uid, seq, scope),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            inline_rename_expr(object, uid, seq, scope);
            inline_rename_expr(selector, uid, seq, scope);
        },
        _ => {},
    }
}

fn inline_rename_expr(e: &mut Expr, uid: u32, seq: &mut u32, scope: &mut InlineScope) {
    match e {
        Expr::Ident { name, .. } => {
            if let Some(new) = scope.lookup(&name.name) {
                name.name = new.into();
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            inline_rename_expr(l, uid, seq, scope);
            inline_rename_expr(r, uid, seq, scope);
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => inline_rename_expr(x, uid, seq, scope),
        Expr::Index { arr, idx, .. } => {
            inline_rename_expr(arr, uid, seq, scope);
            inline_rename_expr(idx, uid, seq, scope);
        },
        Expr::Call { callee, args, .. } => {
            inline_rename_expr(callee, uid, seq, scope);
            for a in args {
                inline_rename_expr(a, uid, seq, scope);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            inline_rename_expr(cond, uid, seq, scope);
            inline_rename_expr(then_, uid, seq, scope);
            inline_rename_expr(else_, uid, seq, scope);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &mut **data;
            for o in inputs.iter_mut().chain(outputs.iter_mut()) {
                inline_rename_expr(o, uid, seq, scope);
            }
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for i in indices.iter_mut() {
                inline_rename_expr(i, uid, seq, scope);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => inline_rename_expr(x, uid, seq, scope),
                    InitItem::Designated { value, .. } => {
                        inline_rename_expr(value, uid, seq, scope)
                    },
                }
            }
        },
        // 语句表达式自成一个块作用域：它就压在栈上，出去时弹出。
        Expr::StmtExpr { block, .. } => {
            let m = scope.mark();
            inline_rename_items(&mut block.items, uid, seq, scope);
            scope.rollback(m);
        },
        // 字面量/sizeof/alignof/`&&label`：不含可重命名的对象名。
        _ => {},
    }
}

/// 展开后的 callee 返回值要送去哪里。早期只接了前两种，于是
/// `rc = fillInCell(...)`（btree 四个热函数）与 `L->ci = ci = prepCallInfo(...)`
/// （Lua 的 prepCallInfo，在 fib(32) 里占 6.8%）**从未进入过任何内联决策点**：
/// 形状匹配不上就直接 `return false`，连 `DCC_INLINE_TRACE` 的 REJECT 行都不打，
/// 只看日志的人会以为剩下的只有成本问题。
#[derive(Clone)]
enum Dest {
    /// 值被丢弃：`f(...);`
    Discard,
    /// 尾位置：`return f(...);`（callee 的 `return` 就是本层的 `return`）
    ReturnValue,
    /// 单层赋值：`x = f(...);`
    Assign(Expr),
    /// 链式赋值：`y = x = f(...);`（先写内层左值再写外层，两者得到同一个值）
    AssignChain { inner: Expr, outer: Expr },
    /// 整个条件就是调用：`if (f(...)) … else …`（cond 换成结果临时量）
    Cond { then_: Stmt, else_: Option<Stmt> },
    /// 复合赋值 `x op= f(...)` 的脱糖形态（`x = f(...) op x` 或 `x = x op f(...)`）。
    ///
    /// 展开只动一处：把那一侧的 **Call 换成结果临时量的读**，另一侧的左值读表达式
    /// 原样搬回来。所以读-改-写的次序与未展开时逐字相同 —— 上一版注释说「要重讲次序」，
    /// 其实不需要：这里不是重新决定次序，而是同一棵树上少一个调用。
    CompoundAssign {
        target: Expr,
        op: BinOp,
        /// 调用在 Binop 的哪一侧。parser 对**可交换整型**运算会把两侧对调（让 RHS 先求值，
        /// 与 gcc 一致），所以两种顺序都得认。
        call_on_left: bool,
        /// 与 `target` 结构相等的那一侧（原样搬回，不动它）
        lvalue_read: Expr,
        /// 内层 Binop 与外层 Assign 各自的类型（窄类型的 `binop_ty` 是 `int`，不能重算）
        binop_ty: Type,
        assign_ty: Type,
    },
}

/// 把一条语句认成「可展开的调用点」，返回 (callee 名, 实参, 结果去向)。
///
/// 只认整条语句就是那个形状的情形；嵌在更大表达式里的（`a = f() + g()`、
/// `c ? f() : g()`）仍不接 —— 那需要语句表达式包装，把整棵式子拖进临时量会多出
/// 「求值次数/次序」的账。两条已经接进来但要看 `DCC_INLINE_SHAPE`：`x op= f(...)`
/// （见 `Dest::CompoundAssign`，它只替换子表达式，不改次序）与声明初值（在
/// `inline_calls_in_block` 那侧处：它把 `T x = f(...)` 当 `x = f(...)` 展，先留个空声明）。
fn call_site_shape(s: &Stmt, level: u8) -> Option<(String, Vec<Expr>, Dest)> {
    let call_of = |e: &Expr| -> Option<(String, Vec<Expr>)> {
        match e {
            Expr::Call {
                callee,
                args,
                span: _,
                ty: _,
            } => match callee.as_ref() {
                // 只接直接调用（`Expr::Ident`  callee）：函数指针调用的 callee 本身可能是
                // 一个要求值的表达式，搬进临时量会改变求值次数。
                Expr::Ident { name, .. } => Some((name.name.to_string(), args.clone())),
                _ => None,
            },
            _ => None,
        }
    };
    // 普通赋值在本 AST 里就是 `Assign{op: BinOp::Add}`（复合赋值早已被 parser 脱糖成
    // `r` 里的一棵 Binop），所以「r 恰好是一个 Call」这一条判据就把 `x op= f()` 天然排除
    // 了——不需要另开一份「读-改-写次序」的讨论。
    let plain_assign = |e: &Expr| -> Option<(Box<Expr>, Box<Expr>)> {
        match e {
            Expr::Assign {
                op: BinOp::Add,
                l,
                r,
                ..
            } => Some((l.clone(), r.clone())),
            _ => None,
        }
    };
    match s {
        // 一条表达式语句：可能是「值被丢弃的调用」，也可能是「赋值」。两个形状要在
        // 同一个臂里分（写两个 `Stmt::Expr` 臂会让后面那个永远不可达）。
        Stmt::Expr { e, .. } => {
            if let Some((n, a)) = call_of(e) {
                return Some((n, a, Dest::Discard));
            }
            // `x = f(...)`。
            let (l, r) = plain_assign(e)?;
            if let Some((n, a)) = call_of(&r) {
                return Some((n, a, Dest::Assign(*l)));
            }
            // `y = x = f(...)`（Lua 的 prepCallInfo 就是这一形）。
            if let Some((inner_l, inner_r)) = plain_assign(&r) {
                if let Some((n, a)) = call_of(&inner_r) {
                    return Some((
                        n,
                        a,
                        Dest::AssignChain {
                            inner: *inner_l,
                            outer: *l,
                        },
                    ));
                }
            }
            // `x op= f(...)`：parser 把它脱糖成 `Assign{Add, target, Binop{op, …, …}}`，
            // 其中一侧就是那个调用、另一侧与 target 结构相等。两种侧序都要认（可交换
            // 整型运算被 parser 对调过）。上一行不能再用 `plain_assign(&r)?` 的 `?` 提前退出：
            // 这一形的 `r` 是一棵 Binop，不是 Assign，那会在判据之前就 bail。
            // 闸门关着时不接这一形（回到原样：调用仍是调用）。
            if inline_shape_enabled(level) {
                if let Expr::Binop {
                    op,
                    l: bl,
                    r: br,
                    ty: binop_ty,
                    ..
                } = r.as_ref()
                {
                    // 恰一侧是 Call（另一侧必是那个左值读）；两侧都是 Call 时不是 `op=` 的脱糖。
                    let (n, a, call_on_left, lvalue_read) = match (call_of(bl), call_of(br)) {
                        (Some((n, a)), None) => (n, a, true, br.as_ref().clone()),
                        (None, Some((n, a))) => (n, a, false, bl.as_ref().clone()),
                        _ => return None,
                    };
                    // 「另一侧与 target 结构相等」是这条判据的全部：不相等就不是 `op=`。
                    if crate::semantics::exprs_structurally_equal(&lvalue_read, l.as_ref()) {
                        let assign_ty = l.ty();
                        return Some((
                            n,
                            a,
                            Dest::CompoundAssign {
                                target: *l,
                                op: *op,
                                call_on_left,
                                lvalue_read,
                                binop_ty: binop_ty.clone(),
                                assign_ty,
                            },
                        ));
                    }
                }
            }
            None
        },
        Stmt::Return { val: Some(v), .. } => call_of(v).map(|(n, a)| (n, a, Dest::ReturnValue)),
        // `if (f(...)) …`：条件整体就是一个调用，因此把求值提到 `if` 之前不改变
        // 任何可观察顺序（短路组合里嵌的调用不属于这一条，那里 cond 不是 Call）。
        Stmt::If {
            cond,
            then_,
            else_,
            span,
        } => {
            // `if (!f(...)) A else B` 与 `if (f(...)) B else A` 语义逐字相同（f 的求值
            // 已经由展开机器提到 if 之前），所以取反形状不需要在 AST 上再造一个 `!`，
            // 直接把两个分支对调即可。
            //
            // 为什么必须接这一形：`drivers/char/tpm/tpm-chip.c` 的
            //     if (!tpm_is_hwrng_enabled(chip)) return 0;
            // 其中 `tpm_is_hwrng_enabled()` 的体以
            // `if (!IS_ENABLED(CONFIG_HW_RANDOM_TPM)) return false;` 开头；该配置项未
            // 定义时整条条件是常量假。不展开这个调用点，dcc 就看不到 callee 恒返 0 的
            // 事实，`return 0;` 之后那段 `hwrng_register()` 照发 ⇒ 链接期未定义引用
            // （该符号只在 CONFIG_HW_RANDOM=m 的模块里）。gcc 在 -O2 展开后把死尾段删净。
            if let Expr::Unary {
                op: UnOp::Not, e, ..
            } = cond
            {
                if let Some((n, a)) = call_of(e) {
                    let empty_then = Stmt::Block {
                        b: Block {
                            items: vec![],
                            span: span.clone(),
                        },
                        span: span.clone(),
                    };
                    let swapped_then = else_.as_ref().map(|x| (**x).clone()).unwrap_or(empty_then);
                    return Some((
                        n,
                        a,
                        Dest::Cond {
                            then_: swapped_then,
                            else_: Some((**then_).clone()),
                        },
                    ));
                }
            }
            let (n, a) = call_of(cond)?;
            Some((
                n,
                a,
                Dest::Cond {
                    then_: (**then_).clone(),
                    else_: else_.as_ref().map(|e| (**e).clone()),
                },
            ))
        },
        _ => None,
    }
}

/// callee 的 `return` 改写。`rv = Some(name)` 时先把值存进那个临时量再跳出；
/// `None` 就是旧的「值丢弃」形态（只求值不存）。
///
/// 返回值：**本次递归是否真的改写掉至少一条 `Stmt::Return`**。调用方用它决定要不要
/// 发那条「展开块出口」标签：只有真有人 `goto` 它，标签才有意义。
/// 这件事必须在本函数（唯一的 `goto` 生产者）里报出去，而不是在下游再加一次「扫一遍
/// 有没有人引用这个标签」的判定 —— 后者就是本仓库反复付过学费的「同一个规则两份实现」。
/// 为什么少发一条死标签要紧：`ssa/structure.rs::stmt_has_unstructured_flow` 把
/// `Stmt::Label` 一律算作非结构化，而 `run_ssa_passes` 对非结构化函数只走
/// analysis-only 分支（不回写 AST）⇒ 一条**没人引用**的合成标签会把整个函数踢出
/// SCCP/重建通道，连带它的常量 `switch` 永远折不掉。实测：拼接一个体内无 `return`
/// `static inline __always_inline` 助手（内核那族 `switch (size)` 尺寸检查宏）后，
/// callee 形参的临时量作为选择子就再也回代不成常量，产物里留下对「故意不定义」
/// 陷阱函数的重定位，最终 `ld vmlinux` 报 `undefined reference to '__cmpxchg_wrong_size'`。
fn rewrite_returns_to_dest(
    s: &mut Stmt,
    end_label: &str,
    rv: Option<&str>,
    rv_ty: Option<&Type>,
    span: &Span,
) -> bool {
    match s {
        Stmt::Return { val, .. } => {
            let val = val.take();
            let goto = Stmt::Goto {
                target: Ident {
                    name: end_label.to_string().into(),
                    span: span.clone(),
                },
                span: span.clone(),
            };
            let step: Option<Stmt> = match (val, rv) {
                (Some(e), Some(name)) => {
                    // 左值类型必须是**结果槽的声明类型**（callee 的 `f.ret_ty`），不是返回
                    // 表达式的类型：`char *scan(...) { … return scratch; }` 里 `scratch`
                    // 是 `char[16]`，照抄 `e.ty()` 会把这次写入变成一次 16 字节**聚合拷贝**，
                    // `__inl$rv` 里躺的是数组内容而不是它的地址（实测 `wrap(v)` 返回
                    // `0x…656c70`，即 "plain-te" 的字节）。右值保持原类型：数组→指针的
                    // 退化与整数提升由既有的赋值路径补上（`p = arr;` 本来就走这条路）。
                    let ety = e.ty();
                    let lty = rv_ty.cloned().unwrap_or_else(|| ety.clone());
                    Some(Stmt::Expr {
                        e: Expr::Assign {
                            op: BinOp::Add,
                            l: Box::new(Expr::Ident {
                                name: Ident {
                                    name: name.to_string().into(),
                                    span: span.clone(),
                                },
                                span: span.clone(),
                                ty: lty.clone(),
                            }),
                            r: Box::new(e),
                            span: span.clone(),
                            ty: lty,
                        },
                        span: span.clone(),
                    })
                },
                (Some(e), None) => Some(Stmt::Expr {
                    e,
                    span: span.clone(),
                }),
                (None, _) => None,
            };
            let mut items: Vec<BlockItem> =
                step.into_iter().map(BlockItem::Stmt).collect::<Vec<_>>();
            items.push(BlockItem::Stmt(goto));
            *s = Stmt::Block {
                b: Block {
                    items,
                    span: span.clone(),
                },
                span: span.clone(),
            };
            true
        },
        Stmt::If { then_, else_, .. } => {
            let mut rewrote = rewrite_returns_to_dest(then_, end_label, rv, rv_ty, span);
            if let Some(e) = else_ {
                rewrote |= rewrite_returns_to_dest(e, end_label, rv, rv_ty, span);
            }
            rewrote
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            rewrite_returns_to_dest(body, end_label, rv, rv_ty, span)
        },
        Stmt::Block { b, .. } => {
            let mut rewrote = false;
            for it in b.items.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    rewrote |= rewrite_returns_to_dest(st, end_label, rv, rv_ty, span);
                }
            }
            rewrote
        },
        Stmt::Switch { cases, prelude, .. } => {
            // prelude 也是 callee 体的一部分（`switch (x) { return 5; case 1: … }` 里那个
            // return 虽然今天不可达，但同一文件里另四个遍历器都走 prelude）—— 不递归进去
            // 就会把 callee 的 `return` 原样带进 caller，变成 caller 的 return。
            let mut rewrote = false;
            for it in prelude.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    rewrote |= rewrite_returns_to_dest(st, end_label, rv, rv_ty, span);
                }
            }
            for c in cases.iter_mut() {
                for it in c.body.items.iter_mut() {
                    if let BlockItem::Stmt(st) = it {
                        rewrote |= rewrite_returns_to_dest(st, end_label, rv, rv_ty, span);
                    }
                }
            }
            rewrote
        },
        Stmt::Label { stmt, .. } => rewrite_returns_to_dest(stmt, end_label, rv, rv_ty, span),
        _ => false,
    }
}

/// 左值根：沿 `Member`/`Index`/`Cast` 往下找到那个对象名（`s.f`、`a[i]`、`(T)x` 的根
/// 分别是 `s`/`a`/`x`）。**不穿过 `Deref`**：`*p = 1` 写的是 p 指向的对象，不是 p。
fn expr_lvalue_root_name(x: &Expr) -> Option<&str> {
    let mut cur = x;
    loop {
        match cur {
            Expr::Ident { name, .. } => return Some(name.name.as_str()),
            Expr::Member { expr, .. }
            | Expr::Index { arr: expr, .. }
            | Expr::Cast { e: expr, .. } => cur = expr,
            _ => return None,
        }
    }
}

/// 操作数约束是否**取对象的地址**：内存形式（`m`/`o`/`V`）就是地址，`g`/`X` 允许汇编
/// 挑内存形式。修饰前缀（`=`/`+`/`&`/`%`/匹配数字）只说明「怎么写」，不影响这个判断。
fn asm_constraint_takes_address(c: &str) -> bool {
    c.chars()
        .any(|ch| matches!(ch, 'm' | 'o' | 'V' | 'g' | 'X'))
}

/// 体内 `asm`/`asm goto` 会**写**或**取地址**的名字（左值根）。
///
/// 为什么值得单独扫：「形参直绑实参名」要求形参在体内只读不取址；而 `asm`
/// 输出操作数（`"=r"(p)` / `"+m"(p)`）写的就是形参对象本身，直绑之后写穿到调用者的
/// 变量 —— `mm/memblock.c::__free_pages_memory` 里 `__ffs(start)` 就是这么把页游标
/// 改成 0 的（`tzcnt %rcx,%rax` 的结果落回 `start` 的槽，每轮都在释放同一页，boot
/// 停在 `mem auto-init` 之后），见。
///
/// `asm goto` 的操作数挂在 `Stmt` 上，`walk_block_ref` 交出来的只是操作数内部的表达
/// 式，`"哪个操作数、什么约束"` 这层信息已经丢了 —— 所以借 [`scan_block`] 那份穷举
/// 语句递归（连语句表达式里的块一起走）一次收全，而不是再写一份同样的遍历。
pub(crate) fn asm_written_roots_of(body: &Block) -> Vec<String> {
    let mut acc = InlineScan::default();
    scan_block(body, &mut acc);
    acc.asm_written_roots
}

/// `asm` 操作数里哪些名字会被写/取址（见 [`InlineScan::asm_written_roots`]）：
/// 输出操作数恒写；输入操作数只在约束允许内存形式时才算取址。
fn note_asm_operand_roots(
    outputs: &[Expr],
    inputs: &[Expr],
    input_constraints: &[String],
    acc: &mut InlineScan,
) {
    for x in outputs {
        if let Some(n) = expr_lvalue_root_name(x) {
            acc.asm_written_roots.push(n.to_string());
        }
    }
    for (i, x) in inputs.iter().enumerate() {
        if input_constraints
            .get(i)
            .is_some_and(|c| asm_constraint_takes_address(c))
        {
            if let Some(n) = expr_lvalue_root_name(x) {
                acc.asm_written_roots.push(n.to_string());
            }
        }
    }
}

/// 形参 `pname` 在 `body` 里是否**被写、被取地址、被自增自减**。
///
/// 判据只看这四类节点（父节点本身也在 `walk_block_ref` 的遍历里，所以不需要上
/// 下文）：`Assign { l }` 与 `Inc/Dec { e }` 的**左值根**是形参，或 `AddrOf { e }`
/// 根是形参。左值根沿 `Member`/`Index`/`Cast` 往下找（`s.f = 1`、`a[i] = 1` 都
/// 算写形参副本），但**不穿过 `Deref`**：`*p = 1` 写的是 p 指向的对象，不是 p。
///
/// 为什么保守到连「写成员」都算：直绑之后形参就是实参本身，写副本与写实参的
/// 可见性不同（实参变化会被 caller 看到），那是语义变更而不是优化。
///
/// `asm` 操作数不在这条遍历里（`Stmt::AsmGoto` 的操作数挂在语句节点上，见
/// [`asm_written_roots_of`]）：调用方要把两份结果一起看。
fn param_written_or_addressed(body: &Block, pname: &str) -> bool {
    let mut hit = false;
    let root_is_param = |x: &Expr| expr_lvalue_root_name(x) == Some(pname);
    walk_block_ref(body, &mut |e| {
        if hit {
            return;
        }
        match e {
            Expr::Assign { l, .. } => {
                if root_is_param(l) {
                    hit = true;
                }
            },
            Expr::AddrOf { e: x, .. }
            | Expr::PreInc { e: x, .. }
            | Expr::PreDec { e: x, .. }
            | Expr::PostInc { e: x, .. }
            | Expr::PostDec { e: x, .. }
                if root_is_param(x) =>
            {
                hit = true;
            },
            _ => {},
        }
    });
    hit
}

fn block_contains_variadic_pack(body: &Block) -> bool {
    let mut found = false;
    walk_block_ref(body, &mut |e| {
        found |= matches!(e, Expr::VaArgPack { .. }) || is_va_arg_pack_len_call(e);
    });
    found
}

/// -O2 起对**小 `static` 函数**做函数体级内联（允许控制流）。
///
/// 为什么单独一条臂而不是改 `always_inline` 那条：那条的准入是「程序员明说」，
/// 本条是「成本模型推断」，两者错了的代价完全不同（前者是用户表达错了，后者是
/// 编译器猜错了），判据不能合在一起改。
///
/// 补漏接住了原来漏掉的调用点形状（见 `call_site_shape`）：除了「值被丢弃的
/// 表达式语句」与「尾位置 `return f(...)`」，现在还能展开 `x = f(...)`、
/// `y = x = f(...)` 与 `if (f(...))`；后三类需要一个结果临时量，它的声明与「出口标签
/// 之后才写目的地」的次序就是本函数下半部分的内容。仍然不接：嵌在更大表达式里的
/// 调用（需要语句表达式包装）、`x op= f(...)`（callee 可能改掉 `x`，读-改-写次序要
/// 重讲）、实参里带调用的点，以及返回 void 却被赋值的情形。
fn try_static_inline_general(
    s: &mut Stmt,
    funcs: &InlineTable,
    level: u8,
    caller_is_hot: bool,
    depth: u32,
    allow_effectful_args: bool,
) -> bool {
    let (callee_name, args, dest) = match call_site_shape(s, level) {
        Some(x) => x,
        None => return false,
    };
    let f = match funcs.get(&callee_name) {
        Some(f) => f,
        None => return false,
    };
    // 需要结果的形状要先声明一个结果临时量；callee 返回 void 时这形状本身就不合法。
    let needs_rv = matches!(
        dest,
        Dest::Assign(_)
            | Dest::AssignChain { .. }
            | Dest::Cond { .. }
            | Dest::CompoundAssign { .. }
    );
    let variadic_pack = f.is_variadic && f.body.as_ref().is_some_and(block_contains_variadic_pack);
    if variadic_pack
        && args
            .iter()
            .any(|a| expr_contains_va_arg_pack(a) || expr_contains_va_arg_pack_len(a))
    {
        trace_inline_decision(&callee_name, "REJECT", "unresolved va_arg_pack in body splice");
        return false;
    }
    // 准入全部在 `inline_decision`（`gates::BODY_SPLICE`）。注意 `caller_flatten`
    // 本入口历史上**不看**（只有 `f.is_always_inline` 能免档位/深度/大帧），
    // 所以这里传 `false`；传真的反而会改 -O0 第二轮 flatten 的判决。
    let req = InlineRequest {
        position: InlinePos::Stmt,
        mech: InlineMech::BodySplice,
        callee: f,
        funcs,
        caller_flatten: false,
        caller_is_hot,
        level,
        call_sites: funcs.call_sites(&callee_name),
        args_len: args.len(),
        args: &args,
        args_have_side_effects: args.iter().any(crate::semantics::expr_has_side_effects),
        allow_effectful_args,
        allow_unforced: false,
        walk_arms: true,
        fenv_access: false,
        dest: if needs_rv {
            DestShape::NeedsRv
        } else if matches!(dest, Dest::Discard) {
            DestShape::Discarded
        } else {
            DestShape::Value
        },
        cost: 0,
        cost_known: false,
        depth,
        in_return: matches!(s, Stmt::Return { .. }),
        variadic_pack_ok: variadic_pack,
        // 顺序约束：单 `return` 体让位给逐表达式替换**只在**
        // 「整条表达式语句」与「尾位置 return」两种调用点成立 —— 那时逐表达式替换
        // 产出更贴源码的形状，而整块展开会多出标签与 `goto`。
        //
        // 其它位置（尤其是 `if (f(x))` 的 `Dest::Cond`、赋值右侧、实参位置）历史上
        // **不让位**：那些位置逐表达式替换要么接不到、要么会把实参按形参出现次数克隆，
        // 整块展开是唯一能把 `__always_inline` 的形参只求值一次的机制。把让位做成
        // 无条件的「单 return 就让」会让这 55 处（`fs/open.i` 实测）从 body-splice
        // 翻成 expr-subst，产物随之改变 ——的逐字节 A/B 认的是原来那一支。
        yield_rule: if matches!(s, Stmt::Expr { .. } | Stmt::Return { .. }) {
            YieldRule::AlwaysInlineReturnExpr
        } else {
            YieldRule::Never
        },
        expr_static_allowed: false,
        gates: gates::BODY_SPLICE,
        facts: None,
    };
    let cost = match inline_decision(&req) {
        InlineVerdict::Accept { cost, .. } => cost,
        verdict => {
            trace_inline_decision(&callee_name, "REJECT", verdict.reject_reason());
            return false;
        },
    };
    let rspan: Span = match s {
        Stmt::Expr { span, .. } | Stmt::Return { span, .. } | Stmt::If { span, .. } => span.clone(),
        _ => return false,
    };
    // 判决已保证体存在且可整体搬移（`SPLICABLE`）。
    let body = match f.body.as_ref() {
        Some(b) => b,
        None => return false,
    };

    let uid = STMT_INLINE_UID.fetch_add(1, Ordering::Relaxed);
    let label_prefix = format!("__inl{}__l", uid);
    let end_label = format!("__inl{}__end", uid);
    let mut map: HashMap<String, String> = HashMap::new();
    let mut bind: Vec<BlockItem> = Vec::new();
    // 展开体里**一次都没出现过**的形参名：绑定语句就是纯死存储，但它的初值表达式
    // 会把「取地址」这类无副作用、却带重定位的实参留在产物里。内核里最典型的一例是
    // `set_dma_ops(dev, &dma_dummy_ops)`（include/linux/dma-map-ops.h）：CONFIG_DMA_OPS=n
    // 时那个 inline 的体是空的，gcc 连实参求值一起删；dcc 却留下 `lea dma_dummy_ops`
    // ⇒ drivers/acpi/scan.o 多一条 undefined reference（kernel/dma/dummy.c 根本没编进来）。
    // 有副作用的实参照旧绑定：调用/自增/赋值都得求值，那是 C 的语义。
    let mut used_names: HashSet<String> = HashSet::new();
    walk_block_ref(body, &mut |e| {
        if let Expr::Ident { name, .. } = e {
            used_names.insert(name.name.to_string());
        }
    });
    // 形参 → 临时量。不用「把实参表达式直接代入引用处」是因为参数可写（形参是
    // 局部变量），代入会改变求值次数与写入目标；先存后改与 callee 语义逐字一致。
    //
    // **实参表达式属于 caller 作用域，绝不能跟着改名**：否则 `f_luaopen(L)` 里
    // `stack_init(L)` 的实参 `L` 会被改成 `__inlN$_L`（那是刚要新建的形参临时量本身）。
    // 旧代码里 `bind` 与 callee 自己的声明混在同一个 `items` 里一起改名，同一个坑。
    //
    // `asm` 会写/取址的名字一次收全，给下面每个形参的直绑判据共用
    // （[`asm_written_roots_of`]）。
    let asm_written = asm_written_roots_of(body);
    for (p, a) in f.params.iter().zip(args.iter()) {
        let pname = match p.name.as_ref() {
            Some(id) => id.name,
            None => return false,
        };
        if !used_names.contains(pname.as_str()) && !crate::semantics::expr_has_side_effects(a) {
            continue;
        }
        // 实参就是**同类型的一个左值**、且形参在体内只读不取址时，把形参
        // 直接绑到实参名上，不建 `__inlN$_p` 临时量。
        //
        // 为什么值得（这是 `var_bytes` 膨胀的主源之一）：临时量是一个真正的
        // `Decl::Var`，`pre_register_vars` 会给它留一个 8B 槽 —— 即使它后来拿到了
        // 寄存器家（`ssa::regalloc::deliver`），_ 槽依旧占着帧。`__schedule` 实测
        // var=776 B（97 槽，帧 992 B）里绝大多数是 `__inlN$_rq` / `__inlN$_rf`
        // 这一类只读形参绑定，而 gcc 对同一函数是 96 B。16 KB 内核栈上，25 层
        // early-boot 链因此打穿 guard page。
        //
        // 三个前提都是必要的：实参无副作用（已经由上面那句保证）、**类型相同**
        // （否则直绑会跳过形参处那次隐式转换，`f(long)` 传 `int` 就是错值）、
        // 形参只读不取址（否则形参副本语义与实参别名不同；`asm` 输出操作数与内存
        // 约束的输入同样算写/取址，见 [`asm_written_roots_of`]）。
        //
        // 还有一条防环：实参名不得是**另一个形参名**（`f(b, a)` 直绑成
        // `{a: b, b: a}` 就是一个互换环，一次遍历改名会把两个名字对调回去）。
        // 同名（`rq_lock(rq, &rf)` 里 `rq -> rq`）不是环，放行。
        if let Expr::Ident { name: an, .. } = a {
            let cycle = an.name != pname
                && f.params
                    .iter()
                    .any(|q| q.name.as_ref().is_some_and(|n| n.name == an.name));
            // 函数名作实参时它的类型是 `Func(..)`，形参是 `Ptr(Func(..))`：
            // 两者数值上是同一个地址（C11 6.3.2.1p4 的函数指示符转换），
            // 直绑不会跳过任何有语义的转换 —— 且这是**唯一**能让内联体里
            // `cmp(key, pivot)` 变成 `patch_cmp(key, pivot)` 的入口。
            //
            // 为什么必须做：`__inline_bsearch(..., patch_cmp)` 内联后，旧路径建
            // `__inlN$_cmp = patch_cmp` 局部变量，体内的调用仍是**间接调用**；
            // 内核 `smp_text_poke_int3_handler` 因此经函数指针调 `patch_cmp`。
            // ftrace 启动时 patch_cmp 的入口被写成 int3，handler 一调它就再次
            // 进 `exc_int3 → handler → …`，自递归打穿 16KB 栈（实测 PID 1 栈溢出）。
            // 直绑后调用点变成直接调用，`always_inline` 的 `patch_cmp` 随之展开。
            // 只对**强制内联**的实参做直绑：普通 `static inline`（如
            // `rb_sched_core_cmp`）直绑后会在展开体里留下一条真实调用，而
            // `drop_unused_static_inline_defs` 可能已按「只被取过址」把定义删掉
            // ⇒ 链接期 undefined reference（实测 `kernel/sched/core.o`）。
            // `__always_inline` 的实参随后一定被展开，不会留下悬空引用。
            let fn_designator_to_ptr = matches!(a.ty(), Type::Func(..))
                && matches!(&p.ty, Type::Ptr(q) if q.base == a.ty())
                && funcs.get(&an.name).is_some_and(|fd| fd.is_always_inline);
            if (a.ty() == p.ty || fn_designator_to_ptr)
                && !cycle
                && !param_written_or_addressed(body, &pname)
                && !asm_written.iter().any(|n| **n == *pname)
            {
                map.insert(pname.to_string(), an.name.to_string());
                continue;
            }
        }
        let tmp = format!("__inl{}$_{}", uid, pname);
        map.insert(pname.to_string(), tmp.clone());
        bind.push(BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
            p.ty.clone(),
            tmp,
            Some(a.clone()),
            &p.span,
        )))));
    }
    let mut pack_values: Vec<Expr> = Vec::new();
    if variadic_pack {
        for (i, a) in args.iter().skip(f.params.len()).enumerate() {
            let tmp = format!("__inl{uid}$_va{i}");
            let ty = a.ty();
            bind.push(BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
                ty.clone(),
                tmp.clone(),
                Some(a.clone()),
                &rspan,
            )))));
            pack_values.push(Expr::Ident {
                name: Ident {
                    name: tmp.into(),
                    span: rspan.clone(),
                },
                span: rspan.clone(),
                ty,
            });
        }
    }
    // callee 自己的声明与语句整体搬进来（这些才在 callee 作用域里，需要改名）。
    let mut moved: Vec<BlockItem> = body.items.clone();
    // 结果临时量：只在需要把 callee 的返回值送去某地时才建。名字带 uid 且进 `map`，
    // 所以 callee 体内不可能有一个同名局部被误改（形参/局部都已按 map 改名）。
    let rv_name = if needs_rv {
        format!("__inl{}$rv", uid)
    } else {
        String::new()
    };
    if needs_rv {
        bind.push(BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
            f.ret_ty.clone(),
            rv_name.clone(),
            None,
            &rspan,
        )))));
    }
    if !matches!(dest, Dest::ReturnValue) {
        // 值要么丢弃、要么存进结果临时量；两种都要把 `return` 改成「先做完这一步
        // 再跳到展开块出口」。
        let rv: Option<&str> = if needs_rv { Some(rv_name.as_str()) } else { None };
        let mut rewritten: Vec<BlockItem> = Vec::new();
        // 只有真改写掉过 `return`（= 真有人 `goto` 出口）才需要发那条出口标签。
        // 多发一条无人引用的 `Stmt::Label` 看着无害，实际上会让整个 callee 函数在
        // `run_ssa_passes` 里被归为「非结构化」而走 analysis-only 分支（不回写 AST），
        // 连带它的常量 switch / 死分支进不了 SCCP —— 详见 [`rewrite_returns_to_dest`] 的头注。
        let mut has_exit_goto = false;
        for it in moved.drain(..) {
            match it {
                BlockItem::Stmt(mut st) => {
                    has_exit_goto |=
                        rewrite_returns_to_dest(&mut st, &end_label, rv, Some(&f.ret_ty), &rspan);
                    rewritten.push(BlockItem::Stmt(st));
                },
                other => rewritten.push(other),
            }
        }
        moved = rewritten;
        if has_exit_goto {
            moved.push(BlockItem::Stmt(Stmt::Label {
                name: Ident {
                    name: end_label.clone().into(),
                    span: rspan.clone(),
                },
                stmt: Box::new(Stmt::Block {
                    b: Block {
                        items: vec![],
                        span: rspan.clone(),
                    },
                    span: rspan.clone(),
                }),
                span: rspan.clone(),
            }));
        }
    }
    prefix_labels_in_items(&mut moved, &label_prefix);
    // 声明与引用**一次**改完，带作用域栈：旧的两步走（先收表、再整棵改引用）在没有作用域
    // 概念时会把「内层同名局部」的表项盖到外层引用上，详见 [`inline_rename_items`]。
    {
        let mut seq = 0u32;
        let mut scope = InlineScope::from_map(&map);
        inline_rename_items(&mut moved, uid, &mut seq, &mut scope);
    }
    if variadic_pack {
        let mut ctx = SubstCtx {
            shadows: Vec::new(),
            in_addr: false,
            in_asm_write: false,
            needs_slot: false,
        };
        subst_params_block_items(&mut moved, &[], &pack_values, &mut ctx);
        let mut unresolved = false;
        for item in &moved {
            match item {
                BlockItem::Stmt(s) => walk_stmt_ref(s, &mut |e| {
                    unresolved |= matches!(e, Expr::VaArgPack { .. }) || is_va_arg_pack_len_call(e);
                }),
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some(e) = &v.init {
                        walk_expr_ref(e, &mut |e| {
                            unresolved |=
                                matches!(e, Expr::VaArgPack { .. }) || is_va_arg_pack_len_call(e);
                        });
                    }
                },
                _ => {},
            }
        }
        if unresolved {
            trace_inline_decision(&callee_name, "REJECT", "unresolved variadic pack after splice");
            return false;
        }
    }
    // asm 只立即数操作数的实参代回统一由 `fold_asm_immediate_consts` 在本轮内联全部
    // 做完后跑一遍（形参临时量就是这里生成的 `VarDecl`），不开两处口径。
    let mut items: Vec<BlockItem> = bind;
    items.extend(moved);
    // 目的地语句在出口标签**之后**：它们必须走所有路径都执行一次，而 callee 体内的
    // `goto`（展开时已加前缀）不能被它们跳过。
    // 结果临时量的**唯一个性**：它的声明类型就是 `f.ret_ty`（上面 `plain_var_decl` 用的就是
    // 它），所以读它必须按 `f.ret_ty` 读。以前 `Dest::Cond` 硬贴 `Type::Int`、`Dest::Assign`
    // 贴左值的类型，于是
    //   * `static double dsel(long);` + `if (dsel(k))` 在 -O2 按 32 位整数判真，而槽里躺的是
    //     `1.0` 的位模式（低 32 位为 0）⇒ 真被判成假（实测 gcc/dcc -O0 都返 1，-O2 返 2）；
    //   * `int i; i = dsel(k);` 按 `int` 读 ⇒ 发射层那次 `cvttsd2si` 根本没地方发生，
    //     double 的位模式被当 int 存（实测 -O2 得 0，-O0 与 gcc 得 3）。
    let rv_ty = f.ret_ty.clone();
    let ident_of = |name: String, ty: Type| Expr::Ident {
        name: Ident {
            name: name.into(),
            span: rspan.clone(),
        },
        span: rspan.clone(),
        ty,
    };
    let rv_expr = || ident_of(rv_name.clone(), rv_ty.clone());
    // 把「已算好的值」写进一个左值：目的地按左值类型隐式转换。未展开前那是
    // `l = f(...)`，赋值臂会自己补那次转换；现在右值是一个带自己类型的名字，
    // 而本 pass 跑在语义分析之后没人再补，所以上面的转换必须留在 AST 上
    // （类型相同时不包，免得多一层无意义的节点）。
    let assign_from = |l: Expr, src: Expr| -> Expr {
        let lty = l.ty();
        let sty = src.ty();
        let r = if lty == sty {
            Box::new(src)
        } else {
            Box::new(Expr::Cast {
                ty: lty.clone(),
                e: Box::new(src),
                span: rspan.clone(),
            })
        };
        Expr::Assign {
            op: BinOp::Add,
            l: Box::new(l),
            r,
            span: rspan.clone(),
            ty: lty,
        }
    };
    let assign_rv = |l: Expr| -> Expr { assign_from(l, rv_expr()) };
    match dest {
        Dest::Assign(l) => {
            items.push(BlockItem::Stmt(Stmt::Expr {
                e: assign_rv(l),
                span: rspan.clone(),
            }));
        },
        Dest::AssignChain { inner, outer } => {
            // C 语义：`y = x = f()` 里内层先写，而**外层拿到的是内层转换后的值**：
            // `double y; int x; y = x = f();` 且 `f()` 返 3.5 时 `x` 是 3、`y` 也是 3.0
            // 而不是 3.5。所以两边同型（Lua 的 `L->ci = ci = prepCallInfo(...)`：三个
            // 类型同一个指针）时直读结果临时量就行；不同型时必须先落一个内层类型的
            // 中间量，外层从它读。不能「重读一次内层左值」：`a[i++] = f()` 那种下标
            // 带副作用，读两次就是推进两次。
            let ity = inner.ty();
            if ity == rv_ty {
                items.push(BlockItem::Stmt(Stmt::Expr {
                    e: assign_rv(inner),
                    span: rspan.clone(),
                }));
                items.push(BlockItem::Stmt(Stmt::Expr {
                    e: assign_rv(outer),
                    span: rspan.clone(),
                }));
            } else {
                let mid_name = format!("__inl{}$rv2", uid);
                items.push(BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
                    ity.clone(),
                    mid_name.clone(),
                    None,
                    &rspan,
                )))));
                items.push(BlockItem::Stmt(Stmt::Expr {
                    e: assign_from(ident_of(mid_name.clone(), ity.clone()), rv_expr()),
                    span: rspan.clone(),
                }));
                let mid = || ident_of(mid_name.clone(), ity.clone());
                items.push(BlockItem::Stmt(Stmt::Expr {
                    e: assign_from(inner, mid()),
                    span: rspan.clone(),
                }));
                items.push(BlockItem::Stmt(Stmt::Expr {
                    e: assign_from(outer, mid()),
                    span: rspan.clone(),
                }));
            }
        },
        Dest::Cond { then_, else_ } => {
            items.push(BlockItem::Stmt(Stmt::If {
                cond: rv_expr(),
                then_: Box::new(then_),
                else_: else_.map(Box::new),
                span: rspan.clone(),
            }));
        },
        Dest::CompoundAssign {
            target,
            op,
            call_on_left,
            lvalue_read,
            binop_ty,
            assign_ty,
        } => {
            // 只把那一侧的 Call 换成结果临时量的读；左值读与两层的类型都由匹配时抄回来，
            // 所以这棵子树与未展开时除「少一个调用」外逐字相同。
            let mk_binop = |l: Expr, r: Expr| Expr::Binop {
                op,
                l: Box::new(l),
                r: Box::new(r),
                span: rspan.clone(),
                ty: binop_ty.clone(),
            };
            let rhs = if call_on_left {
                mk_binop(rv_expr(), lvalue_read)
            } else {
                mk_binop(lvalue_read, rv_expr())
            };
            items.push(BlockItem::Stmt(Stmt::Expr {
                e: Expr::Assign {
                    op: BinOp::Add,
                    l: Box::new(target),
                    r: Box::new(rhs),
                    span: rspan.clone(),
                    ty: assign_ty,
                },
                span: rspan.clone(),
            }));
        },
        // `return f(...);` 且 callee 返回 **void**：callee 的体里没有 `return`（走完体
        // 就是返回），上面那条「不改写 callee 的 return」对它无对象 —— 整条调用点的
        // `return` 只能在这里补。丢掉它，`if (x) return f();` 就变成 `if (x) { f(); }`，
        // 接着执行后面的语句。
        //
        // 实测（kbuild22 的 `--boot`）：`lib/maple_tree.c::mas_topiary_replace` 的
        // `if (mte_is_leaf(old_enode)) return mas_free(mas, old_enode);`（`mas_free` 是
        // `static inline void`）被编成「释放旧叶之后落入第二循环」，于是拿已死的旧根叶
        // 进 `mas_find_child`：叶的 `ma_data_end` 返回 15 ⇒ 读 `slots[15]`（leaf 的 meta
        // 区，恒 NULL）⇒ `mte_parent(NULL)` 解引用地址 0，early_irq_init 期间 panic。
        // 非 void 的 callee 不走这里：它的每条路径都自带 `return`（落空是 UB），
        // 那些 `return` 原样搬过来就是本层的 `return`。
        Dest::ReturnValue => {
            if matches!(rv_ty, Type::Void) {
                items.push(BlockItem::Stmt(Stmt::Return {
                    val: None,
                    span: rspan.clone(),
                }));
            }
        },
        Dest::Discard => {},
    }
    // 搬进来的体先做一次「形参临时量 → caller 实参」的代回，再折掉条件已是编译期值的分支。
    // 必须在递归展开之前做完（理由见 `prune_spliced_items`）。
    {
        prune_spliced_items(&mut items);
    }
    *s = Stmt::Block {
        b: Block {
            items,
            span: rspan.clone(),
        },
        span: rspan.clone(),
    };
    // 热路径：成功展开有 2 万级次，`format!` 只在 trace 打开时才付。
    if inline_trace_enabled() {
        trace_inline_decision(
            &callee_name,
            "INLINE",
            &format!("static body inline (cost {}, depth {})", cost, depth),
        );
    }
    note_inline_expanded();
    true
}

fn try_stmt_inline_call(
    s: &mut Stmt,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    depth: u32,
    walk_arms: bool,
) -> bool {
    // 提取调用点 (return f(...) 或表达式语句 f(...))
    let (callee_name, args, in_return) = match s {
        Stmt::Expr {
            e: Expr::Call { callee, args, .. },
            ..
        } => match callee.as_ref() {
            Expr::Ident { name, .. } => (name.name, args.clone(), false),
            _ => return false,
        },
        Stmt::Return {
            val: Some(Expr::Call { callee, args, .. }),
            ..
        } => match callee.as_ref() {
            Expr::Ident { name, .. } => (name.name, args.clone(), true),
            _ => return false,
        },
        _ => return false,
    };
    // 报障名单/返回两次/变参/深度/体形全部在 `inline_decision` 里（`gates::STMT_SIMPLE`）。
    let f = match funcs.get(&callee_name) {
        Some(f) => f,
        None => return false,
    };
    let req = InlineRequest {
        position: InlinePos::Stmt,
        mech: InlineMech::BodySplice,
        callee: f,
        funcs,
        caller_flatten,
        caller_is_hot,
        level,
        call_sites: funcs.call_sites(&callee_name),
        args_len: args.len(),
        args: &args,
        args_have_side_effects: args.iter().any(crate::semantics::expr_has_side_effects),
        allow_effectful_args: true,
        allow_unforced: false,
        walk_arms,
        fenv_access: false,
        dest: DestShape::Discarded,
        cost: 0,
        cost_known: true,
        depth,
        in_return,
        variadic_pack_ok: false,
        yield_rule: YieldRule::AnyReturn,
        expr_static_allowed: false,
        gates: gates::STMT_SIMPLE,
        facts: None,
    };
    match inline_decision(&req) {
        InlineVerdict::Accept { .. } => {},
        verdict => {
            trace_inline_decision(&callee_name, "REJECT", verdict.reject_reason());
            return false;
        },
    }
    let body = match f.body.as_ref() {
        Some(b) => b,
        None => return false,
    };
    // 结构检查: 只支持 [VarDecl]* [ExprStmt]* [Return?] 形式的函数体.
    // 控制流 (if/loop/goto/嵌套块/switch) 与特殊存储类别 (static/extern/
    // tls/register/cleanup/VLA) 保留普通调用, 避免错误重写.
    let mut decls: Vec<VarDecl> = Vec::new();
    let mut mid: Vec<Stmt> = Vec::new();
    let mut ret_val: Option<Option<Expr>> = None;
    for (i, item) in body.items.iter().enumerate() {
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
                    return false;
                }
                decls.push((**v).clone());
            },
            // 类型定义无运行时副作用, 保留在展开块中
            BlockItem::Decl(Decl::Typedef { .. })
            | BlockItem::Decl(Decl::StructDef(_))
            | BlockItem::Decl(Decl::UnionDef(_))
            | BlockItem::Decl(Decl::EnumDef(_)) => {},
            BlockItem::Stmt(st @ Stmt::Expr { .. }) => mid.push(st.clone()),
            // 不带 goto 标签的内联汇编语句：它就是一条完整、无控制流的语句，展开
            // 只是原样搬进 caller 的块里（操作数改名由 `rename_idents_in_stmt` 负责）。
            // 不接它就没有内联：内核 `__always_inline` 的 `alternative_msr_write`（
            // arch/x86/include/asm/nospec-branch.h）与 `_static_cpu_has`（cpufeature.h）
            // 体就是「asm 语句 + return」，它们的 `[feature] "i" (bit)` 只在内联后才能
            // 退化成立即数；不内联时只能拿到寄存器，`.4byte %c[feature]` 就变成
            // 一条指向寄存器名的重定位。
            // `asm goto` 不接：它的控制流目标在 callee 的作用域里，搬进 caller 需要
            // 一起搬标签，超出「只接直线性体」的不变式。
            BlockItem::Stmt(st @ Stmt::AsmGoto { data, .. }) => {
                if !data.goto_labels.is_empty() {
                    return false;
                }
                mid.push(st.clone());
            },
            BlockItem::Stmt(Stmt::Return { val, .. }) if i + 1 == body.items.len() => {
                ret_val = Some(val.clone());
            },
            // 非 return 结尾/中间 return/其他语句形态: 不展开
            _ => return false,
        }
    }
    // 结尾 return 可省：无返回值（`void`）的 `__always_inline` 内核分派在今天的写法
    // 就是「只有 asm 语句」的体（`arch/x86/include/asm/nospec-branch.h` 的
    // `alternative_msr_write`）。旧规则在这里直接 `return false`，于是不内联，它那个
    // `[feature] "i" (feature)` 只能拿到寄存器，`.4byte %c[feature]` 就变成一条指向
    // 寄存器名的野重定位。只有「调用点是表达式语句」时才能省 return（结果被丢），
    // `return f(...)` 的调用点仍然要求 callee 自己给出返回值。
    let ret_val = match ret_val {
        Some(v) => v,
        None => {
            // `Type::Void` 就是无返回值的判据（`ast::Type` 没提供 `is_void`）。
            if in_return || !matches!(f.ret_ty, crate::ast::Type::Void) {
                trace_inline_decision(&callee_name, "REJECT", "stmt-inline: no trailing return");
                return false;
            }
            None
        },
    };
    let rspan = match s {
        Stmt::Return { span, .. } | Stmt::Expr { span, .. } => span.clone(),
        _ => unreachable!(),
    }
    .clone();

    // 名字重映射: 形参与局部变量 → 展开临时名 (前缀 + uid, 避免与
    // 调用方同名变量及多次展开互相冲突)
    let uid = STMT_INLINE_UID.fetch_add(1, Ordering::Relaxed);
    let mut map: HashMap<String, String> = HashMap::new();
    // `bind` 与 `items` 必须分开：前者是「把 caller 的实参存进形参临时量」，表达式属于
    // **caller 作用域**，不能跟着 callee 的名字重映射走；后者才是 callee 自己的声明与语句。
    // 旧写法把两者塞进同一个 `items` 再整体改名（实参会被改成刚建的形参名），而且
    // `mid`（callee 的中间语句）是在改名**之后**才 push 的，等于从来没被改过名——
    // 两个错正好叠在一起，只在「caller 有同名变量」时露出来。
    let mut bind: Vec<BlockItem> = Vec::new();
    let mut items: Vec<BlockItem> = Vec::new();
    for (p, a) in f.params.iter().zip(args.iter()) {
        let pname = match p.name.as_ref() {
            Some(id) => &id.name,
            None => return false,
        };
        let tmp = format!("__inl{}_${}", uid, pname);
        map.insert(pname.to_string(), tmp.clone());
        bind.push(BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
            p.ty.clone(),
            tmp,
            Some(a.clone()),
            &p.name
                .as_ref()
                .map(|i| i.span.clone())
                .unwrap_or_else(|| rspan.clone()),
        )))));
    }
    for mut v in decls {
        let new = format!("__inl{}_l{}", uid, v.name.name);
        map.insert(v.name.name.to_string(), new.clone());
        v.name.name = new.into();
        items.push(BlockItem::Decl(Decl::Var(Box::new(v))));
    }
    for st in mid {
        items.push(BlockItem::Stmt(st));
    }
    // 展开块内的 callee 名字重命名（声明初始化器与中间语句一起）
    rename_idents_in_items(&mut items, &map);
    // 返回语句 (ret_val 的表达式已随 items 之前的 rename 处理? 不:
    // ret_val 尚未插入 items, 单独重命名)
    match ret_val {
        Some(e) => {
            let mut e = e;
            rename_idents_in_expr(&mut e, &map);
            items.push(BlockItem::Stmt(if in_return {
                Stmt::Return {
                    val: Some(e),
                    span: rspan.clone(),
                }
            } else {
                Stmt::Expr {
                    e,
                    span: rspan.clone(),
                }
            }));
        },
        None => {
            if in_return {
                items.push(BlockItem::Stmt(Stmt::Return {
                    val: None,
                    span: rspan.clone(),
                }));
            }
            // void 返回且调用点是表达式语句: 无需返回语句
        },
    }
    trace_inline_decision(&callee_name, "INLINE", "always_inline (statement expansion)");
    // 形参绑定必须排在最前（callee 的声明/语句会读它们），而它们又不参与改名，
    // 所以只能到最后一步才拼回去。
    items.splice(0..0, bind);
    // 与通用那条臂同一手法的趁早剪枝：形参临时量先代回 caller 实参，再折掉条件已是
    // 编译期值的分支，然后才让递归去展开剩下的调用点（理由见 `try_static_inline_general`
    // 里那段注释：晚一步就只能面对一个带 `Stmt::Label`、再也剪不动的死块）。
    {
        prune_spliced_items(&mut items);
    }
    *s = Stmt::Block {
        b: Block {
            items,
            span: rspan.clone(),
        },
        span: rspan,
    };
    // 展开块内仍可能有嵌套调用 (如 callee 调用另一个 always_inline)，**按 caller 的
    // 档位继续**代 —— 这里以前写死传 `0`，后果是展开块里那层递归只能用「语句位置的
    // 强制内联」一条通路：`inline_forced_call_as_stmt_expr` 的准入是 `level >= 2`（它要
    // 造语句表达式），于是嵌在条件/比较/实参里的 `__always_inline` 调用留在原地，
    // 逼编译器另发一份外带副本 ⇒ 副本里 `switch (形参) { default: BUILD_BUG(); }` 的
    // 全部引用都在（实测 `mm/memory.o`：`copy_p4d_range` 展开到第 7 层时
    // `__folio_rmap_sanity_checks` 的调用停在 level=0 这道闸上，产物里留 2 条
    // `__compiletime_assert_466/467`，而 gcc 侧这两个名字连定义都不存在）。
    if let Stmt::Block { b, .. } = s {
        // 预算沿用外层 caller 的判决，不能在这里重算：展开块只包含 callee 的体（它必然比
        // 原 caller 小），每次展开都重新拿一份预算等于给超上限的 caller 开了一个绕过口。
        // 今天这条路径只接平坦体（结构检查在上面），臂体走不到，但下一步放宽平坦限制时
        // 它就会成立，所以现在就把不变式钉住。
        inline_calls_in_block(
            b,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            false,
            depth + 1,
            walk_arms,
        );
    }
    note_inline_expanded();
    true
}

fn expr_calls_name(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Call { callee, args, .. } => {
            let direct = matches!(callee.as_ref(), Expr::Ident { name: n, .. } if n.name == name);
            direct || args.iter().any(|a| expr_calls_name(a, name))
        },
        Expr::Binop { l, r, .. } => expr_calls_name(l, name) || expr_calls_name(r, name),
        Expr::Unary { e, .. } => expr_calls_name(e, name),
        Expr::Cast { e, .. } => expr_calls_name(e, name),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_calls_name(cond, name)
                || expr_calls_name(then_, name)
                || expr_calls_name(else_, name)
        },
        Expr::Comma { l, r, .. } => expr_calls_name(l, name) || expr_calls_name(r, name),
        _ => false,
    }
}

/// 形参替换的一次性上下文。除遮蔽栈外还带一对「**当前是否在 `&` 下面**」的状态，
/// 因为「形参被取址」是表达式内联的**准入判据**，而不是事后能补的东西：
/// 体里的 `&p` 如果把 `p` 直接换成调用者的表达式，`&p` 就变成了「调用者那个对象的地
/// 址」—— 被调方通过它写回时就直接改到了调用者的变量。
/// 现场（`scripts/kconfig/preprocess.c`，-O2 才发）：`expand_string_with_args(const char *in)
/// { return __expand_string(&in, ...); }` 被表达式内联进 `variable_expand` 后，第一个实参
/// 变成 `AddrOf{ Member{ v, field: "value" } }`，`__expand_string` 里那句 `*str = p`
/// 于是把 `v->value` 改写成了循环结束指针（+10），后面 `variable_all_del()` 去 free 它就是
/// `free(): invalid pointer`（内核侧症状：`make syncconfig` 崩 + 刷 315 条 Kconfig 错）。
/// 语句级内联没这个问题：它本来就把每个形参存进一份额外的局部（`__inlN$_p`）。
struct SubstCtx {
    /// 块作用域遮蔽栈（内层同名声明不得被当成形参换掉）。
    shadows: Vec<Vec<String>>,
    /// 正在 `&` 的操作数子树里。
    in_addr: bool,
    /// 正在 `asm` 操作数的位置：输出操作数（`"=r"(p)`/`"+m"(p)`）会被汇编**写**，
    /// 内存约束的输入（`m`/`g`/`o`/`V`/`X`）取的是形参地址 —— 与 `in_addr` 同一类
    /// 问题：换成实参表达式后，被调方写回的就是调用者的对象。
    in_asm_write: bool,
    /// 已发现「被取址的位置上出现了形参」⇒ 调用方必须放弃这次内联。
    needs_slot: bool,
}

/// 形参绑定替换 (内联展开的核心)。`pack_args` 非空时, 表达式里出现的
/// `Expr::VaArgPack` 展开为这串实参 (原地 splicing 进所在 Call 的实参表)
/// —— `__builtin_va_arg_pack ()` 的内联语义, 见 `try_inline_variadic_pack`。
/// 返回 `true` = 体里有形参被取址，表达式内联给不了它独立槽位，调用方**不得**采用结果。
fn substitute_params(expr: Expr, params: &[(String, Expr)], pack_args: &[Expr]) -> (Expr, bool) {
    let mut e = expr;
    let mut ctx = SubstCtx {
        shadows: Vec::new(),
        in_addr: false,
        in_asm_write: false,
        needs_slot: false,
    };
    subst_params_mut(&mut e, params, pack_args, &mut ctx);
    (e, ctx.needs_slot)
}

/// `substitute_params` 的本体：**穷举到每一条含子表达式的臂**。
///
/// 旧实现只下探 Ident/Binop/Unary/Cast/Cond/Comma/Call，其余一律 `other => other`，
/// 于是「形参出现在 member 链上」时它原地留了原名。实证（`fs/splice.o` 构建失败）：
///
/// ```c
/// static inline bool pipe_buf_get(struct pipe_inode_info *pipe, struct pipe_buffer *buf)
/// { return buf->ops->get(pipe, buf); }
/// ```
///
/// 体是 `Call{ callee: Member{ Member{ Ident(buf), ops }, get }, args: [pipe, buf] }`。
/// `Call` 臂存在、`Member` 臂不存在 ⇒ callee 侧那个 `buf` 原样搬进 caller；实参侧
/// `(pipe, buf)` 反倒替换了，所以只有 member 链上那一个漏。展开后 `do_splice`/`do_tee`
/// 体里凭空多出一个从未声明过的 `buf`：`plan_late_slot_budget` 当然也没给过它槽，
/// 发射期 `var_offset` 撞 E1134 + E1133（帧规划是构建期硬判据，整个 TU 编译失败）。
///
/// 形参的替换面必须与「表达式能写在哪」同宽：member/下标/取址/解引用/前后缀自增/
/// `sizeof`/复合字面量/asm 操作数/`offsetof` 数组下标/`va_arg` —— 少一条臂就是一个
/// 能在 caller 里活下来的幽灵名字。
///
/// `shadows` 是块作用域栈（现在挂在 [`SubstCtx`] 上）：内层同名声明遮蔽形参时**必须停下**，否则会把内层对象
/// 读成调用点的实参。语句表达式 `({ … })` 与每个块各自压一层。
fn subst_params_mut(
    e: &mut Expr,
    params: &[(String, Expr)],
    pack_args: &[Expr],
    ctx: &mut SubstCtx,
) {
    if is_va_arg_pack_len_call(e)
        && !pack_args
            .iter()
            .any(|a| matches!(a, Expr::VaArgPack { .. }))
    {
        let span = match e {
            Expr::Call { span, .. } => span.clone(),
            _ => unreachable!(),
        };
        *e = Expr::Int {
            v: pack_args.len() as i128,
            span,
            ty: Type::Int,
        };
        return;
    }
    if let Expr::Ident { name, .. } = e {
        let nm = name.name.to_string();
        if !ctx.shadows.iter().any(|s| s.contains(&nm)) {
            if let Some((_, arg)) = params.iter().find(|(n, _)| **n == *nm) {
                if ctx.in_addr || ctx.in_asm_write {
                    // `&形参` 与 `asm` 会写/取址的操作数 —— 换成实参表达式会把「被调方的
                    // 局部」变成「调用者对象的地址」，被调方写回就是越界改人。
                    // 见 [`SubstCtx`]。
                    ctx.needs_slot = true;
                }
                *e = arg.clone();
            }
        }
        return;
    }
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_params_mut(l, params, pack_args, ctx);
            subst_params_mut(r, params, pack_args, ctx);
        },
        // `&` 的操作数整棵都在取址语境里：进去前改标记、出来还原（见 [`SubstCtx`]）。
        Expr::AddrOf { e: x, .. } => {
            let outer = ctx.in_addr;
            ctx.in_addr = true;
            subst_params_mut(x, params, pack_args, ctx);
            ctx.in_addr = outer;
        },
        // `&*p` 就是 `p` 的值：解引用的基址是指针值，不是形参槽本身。
        // 与箭头成员同理（`Member` 臂里已按 `is_arrow` 处理）。
        Expr::Deref { e: x, .. } => {
            let outer = ctx.in_addr;
            ctx.in_addr = false;
            subst_params_mut(x, params, pack_args, ctx);
            ctx.in_addr = outer;
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::VaArg { ap: x, .. } => subst_params_mut(x, params, pack_args, ctx),
        // `sizeof`/`_Alignof` 的操作数是**类型语境**，不求值：形参在那个位置读的是
        // 自己**衰减后的类型**（`int a[3]` 形参是 `int *`），换成调用点的实参表达式就是
        // 换了类型。实测（`tests/fixtures/c/decl_param_decay.c`，-O2 bad=11）：
        //   内联后 `sizeof(a)` 变成 `sizeof(m[0])`（int[4]）⇒ 16 而 gcc 是 8，
        //   bp1/bp2/bp4 三族全错。这两形保持原样（旧实现本来就如此），换来的代价是
        //   「未折叠的 sizeof(形参)」会在展开体里留个名字 —— 但 sizeof 在语义分析阶段
        //   就是常量，发射期不会读到它。
        Expr::SizeofExpr { .. } | Expr::AlignofExpr { .. } => {},
        Expr::Member {
            expr: x, is_arrow, ..
        } => {
            // `&p->f` 的箭头基址是**指针值**：`&` 作用在成员上，算出来的是
            // `p + offsetof(f)`，并不取形参 `p` 自身那个**槽**的地址。把 `p`
            // 换成调用点的实参表达式后，指向仍是同一对象 —— 与 `__expand_string(&in)`
            // 那种「取形参槽地址交给被调方写回」不是一回事。
            //
            // 旧实现一律按「取址语境」下探，于是 `__always_inline` 的
            // `arch_atomic_read()`（体是 `*(volatile const int *)&v->counter`）
            // 在每个 TU 都被判成「形参被取址」而拒绝表达式内联，剩下一份**外联副本**。
            // 内核里这种副本有数百份，ftrace 启动时给每个函数入口打 int3；而
            // `smp_text_poke_int3_handler` 又会调 `atomic_read` ⇒ 命中副本入口的
            // int3 ⇒ 处理器自递归，16KB 栈瞬间见底（PID 1 栈溢出即此）。
            //
            // 点访问 (`&s.f`) 的基址是对象本身，仍可能是形参对象的子对象，保持保守。
            if *is_arrow {
                let outer = ctx.in_addr;
                ctx.in_addr = false;
                subst_params_mut(x, params, pack_args, ctx);
                ctx.in_addr = outer;
            } else {
                subst_params_mut(x, params, pack_args, ctx);
            }
        },
        Expr::Index { arr, idx, .. } => {
            subst_params_mut(arr, params, pack_args, ctx);
            // **下标不是被取址的对象**：`&arr[i]` 里 `i` 只贡献那个值，替换成实参
            // 与 `&arr[3]` 是同一件事，被调方拿到的仍是 `arr` 里某元素的地址。
            // 漏了这条，`in_addr` 一路带进下标，`static_key_false(&perf_swevent_enabled[swevt])`
            // 这种体就被判成「形参被取址」而拒绝表达式内联，`__always_inline` 于是留一份
            // 外联副本 —— 副本里 `swevt` 是运行期形参，`"i"(&arr[swevt])` 编不出来：
            // 实测 `kernel/sched/core.c` 报
            // `E0311 ... (expression: __inl9098$_key, in function __perf_sw_enabled)`，
            // 而最小复现（三层 always_inline + 一层 static inline）同样只在这一处拒。
            let outer = ctx.in_addr;
            ctx.in_addr = false;
            subst_params_mut(idx, params, pack_args, ctx);
            ctx.in_addr = outer;
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            subst_params_mut(cond, params, pack_args, ctx);
            subst_params_mut(then_, params, pack_args, ctx);
            subst_params_mut(else_, params, pack_args, ctx);
        },
        Expr::Call { callee, args, .. } => {
            subst_params_mut(callee, params, pack_args, ctx);
            // `f(a, __builtin_va_arg_pack())` → `f(a, pack0, pack1, ...)`:
            // pack 占一个实参位, 展开成调用方多余实参的**整串**。空包删掉这一项。
            if args.iter().any(|a| matches!(a, Expr::VaArgPack { .. })) {
                let mut out: Vec<Expr> = Vec::with_capacity(args.len() + pack_args.len());
                for mut a in std::mem::take(args) {
                    match a {
                        Expr::VaArgPack { .. } => out.extend(pack_args.iter().cloned()),
                        _ => {
                            subst_params_mut(&mut a, params, pack_args, ctx);
                            out.push(a);
                        },
                    }
                }
                *args = out;
            } else {
                for a in args.iter_mut() {
                    subst_params_mut(a, params, pack_args, ctx);
                }
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => subst_params_mut(x, params, pack_args, ctx),
                    InitItem::Designated { value, .. } => {
                        subst_params_mut(value, params, pack_args, ctx)
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs,
                outputs,
                input_constraints,
                ..
            } = &mut **data;
            // 操作数位置：输出操作数恒写；输入操作数只有允许内存形式时才算取址。
            // 两种都要让形参保留一份独立副本（[`SubstCtx::in_asm_write`]）。
            let outer = ctx.in_asm_write;
            for x in outputs.iter_mut() {
                ctx.in_asm_write = true;
                subst_params_mut(x, params, pack_args, ctx);
            }
            for (i, x) in inputs.iter_mut().enumerate() {
                ctx.in_asm_write = outer
                    || input_constraints
                        .get(i)
                        .is_some_and(|c| asm_constraint_takes_address(c));
                subst_params_mut(x, params, pack_args, ctx);
            }
            ctx.in_asm_write = outer;
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for x in indices.iter_mut() {
                subst_params_mut(x, params, pack_args, ctx);
            }
        },
        // 语句表达式自成一个块作用域：块内声明遮蔽形参，出去时弹栈。
        Expr::StmtExpr { block, .. } => {
            let mut names: Vec<String> = Vec::new();
            collect_block_decl_names(&block.items, &mut names);
            ctx.shadows.push(names);
            subst_params_block_items(&mut block.items, params, pack_args, ctx);
            ctx.shadows.pop();
        },
        // 字面量 / `sizeof(type)` / `alignof(type)` / `&&label` / `va_arg_pack`：
        // 不含可替换的对象名。穷举到这里，新增变体会在本函数编不过。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
        Expr::Ident { .. } => {},
    }
}

/// 本层块作用域的声明名（不含嵌套块：那些块自己压栈，见 `subst_params_stmt`）。
fn collect_block_decl_names(items: &[BlockItem], out: &mut Vec<String>) {
    for it in items {
        if let BlockItem::Decl(Decl::Var(v)) = it {
            out.push(v.name.name.to_string());
        }
    }
}

fn subst_params_block_items(
    items: &mut [BlockItem],
    params: &[(String, Expr)],
    pack_args: &[Expr],
    ctx: &mut SubstCtx,
) {
    for it in items.iter_mut() {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    subst_params_mut(e, params, pack_args, ctx);
                }
            },
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(s) => subst_params_stmt(s, params, pack_args, ctx),
        }
    }
}

fn subst_params_stmt(
    s: &mut Stmt,
    params: &[(String, Expr)],
    pack_args: &[Expr],
    ctx: &mut SubstCtx,
) {
    match s {
        Stmt::Expr { e, .. } => subst_params_mut(e, params, pack_args, ctx),
        Stmt::Return { val: Some(e), .. } => subst_params_mut(e, params, pack_args, ctx),
        Stmt::Return { val: None, .. } => {},
        Stmt::If {
            cond, then_, else_, ..
        } => {
            subst_params_mut(cond, params, pack_args, ctx);
            subst_params_stmt(then_, params, pack_args, ctx);
            if let Some(el) = else_ {
                subst_params_stmt(el, params, pack_args, ctx);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            subst_params_mut(cond, params, pack_args, ctx);
            subst_params_stmt(body, params, pack_args, ctx);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                subst_params_stmt(i, params, pack_args, ctx);
            }
            if let Some(c) = cond {
                subst_params_mut(c, params, pack_args, ctx);
            }
            if let Some(st) = step {
                subst_params_mut(st, params, pack_args, ctx);
            }
            subst_params_stmt(body, params, pack_args, ctx);
        },
        // 块自己的作用域：块内顶层声明遮蔽形参，出去时弹栈。
        Stmt::Block { b, .. } => {
            let mut names: Vec<String> = Vec::new();
            collect_block_decl_names(&b.items, &mut names);
            ctx.shadows.push(names);
            subst_params_block_items(&mut b.items, params, pack_args, ctx);
            ctx.shadows.pop();
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            subst_params_mut(expr, params, pack_args, ctx);
            // `switch` 体是一整个块作用域：prelude 与各 case 体的顶层声明都算本层。
            let mut names: Vec<String> = Vec::new();
            collect_block_decl_names(prelude, &mut names);
            for c in cases.iter() {
                collect_block_decl_names(&c.body.items, &mut names);
            }
            ctx.shadows.push(names);
            subst_params_block_items(prelude, params, pack_args, ctx);
            for c in cases.iter_mut() {
                if let Some(v) = &mut c.val {
                    subst_params_mut(v, params, pack_args, ctx);
                }
                if let Some(v) = &mut c.range_end {
                    subst_params_mut(v, params, pack_args, ctx);
                }
                subst_params_block_items(&mut c.body.items, params, pack_args, ctx);
            }
            ctx.shadows.pop();
        },
        Stmt::Label { stmt, .. } => subst_params_stmt(stmt, params, pack_args, ctx),
        Stmt::GotoIndirect { expr, .. } => subst_params_mut(expr, params, pack_args, ctx),
        // `break`/`continue`/`goto`/`fallthrough`/`asm goto`/EH 落地垫：单 return 体的
        // 内联通道本来就不接这些形状（`expr_jumps_out` 挡着），这里保持原样。
        _ => {},
    }
}

/// 内联决策: 判断函数 `name` 是否可被内联, 并返回替换后的表达式.
///
/// 决策规则 (按优先级):
///   1. `noinline` 且非 `always_inline`: 拒绝 (noinline 被尊重)
///   2. `always_inline` 与 `noinline` 同时存在: `always_inline` 优先 (GCC 兼容)
///   3. `always_inline` / `flatten`: 无条件接受 (不受尺寸/深度限制)
///   4. O0 级别: 拒绝所有非强制内联
///   5. 深度超限: 拒绝
///   6. 直接递归: 拒绝 (callee 名与函数名相同)
///   7. Profile-guided (hot caller, O2+): 放宽阈值 (cost ≤ 40, 不要求 static)
///   8. O3 启发式: static + 零参 + cost ≤ INLINE_COST_THRESHOLD (20)
///   9. 其他: 拒绝
///
/// 当 DCC_INLINE_TRACE=1 时, 每个决策均输出到 stderr.
fn try_inline_call(
    name: &str,
    args: &[Expr],
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    depth: u32,
) -> Option<Expr> {
    let f = funcs.get(name)?;
    let body = f.body.as_ref()?;
    // 判据全部在 `inline_decision` 里（见 `gates::EXPR_SUBST`）；本入口只填事实。
    // 强制内联的上限是 `usize::MAX`，历史上也不量成本 —— 每个 always_inline 调用点
    // 都量一遍是纯浪费，所以 `cost_known=false` 交给判决在需要时再量。
    let req = InlineRequest {
        position: InlinePos::Expr,
        mech: InlineMech::ExprSubst,
        callee: f,
        funcs,
        caller_flatten,
        caller_is_hot,
        level,
        call_sites: funcs.call_sites(name),
        args_len: args.len(),
        args,
        args_have_side_effects: args.iter().any(crate::semantics::expr_has_side_effects),
        allow_effectful_args: false,
        allow_unforced: false,
        walk_arms: true,
        fenv_access: false,
        dest: DestShape::Value,
        cost: 0,
        cost_known: false,
        depth,
        in_return: false,
        variadic_pack_ok: true,
        yield_rule: YieldRule::Never,
        expr_static_allowed: false,
        gates: gates::EXPR_SUBST,
        facts: None,
    };
    match inline_decision(&req) {
        InlineVerdict::Accept { .. } => {},
        verdict => {
            trace_inline_decision(name, "REJECT", verdict.reject_reason());
            return None;
        },
    }
    // 变参 + `__builtin_va_arg_pack ()`：判决已确认只有这一种变参形状能进来。
    if f.is_variadic {
        return try_inline_variadic_pack(f, args, name);
    }
    let ret = extract_inline_return(body)?;
    if inline_trace_enabled() {
        trace_inline_decision(
            name,
            "INLINE",
            &format!("expression substitution, cost={}", if req.cost_known { req.cost } else { 0 }),
        );
    }
    substitute_call(f, ret, args, name)
}

/// 形参 ← 实参绑定：每个实参先按**形参声明类型**做一次隐式转换 (C11 6.5.2.2p7)，
/// 再交给 [`substitute_params`] 做名字替换。
///
/// 少了这次转换，实参类型会「泄漏」给形参：
/// ```c
/// static inline struct request *blk_mq_rq_from_pdu(void *pdu)
/// { return pdu - sizeof(struct request); }
/// static inline struct request *scsi_cmd_to_rq(struct scsi_cmnd *cmd)
/// { return blk_mq_rq_from_pdu(cmd); }
/// ```
/// 内联后 `pdu - 0xf8` 里的 `pdu` 拿到的是实参的 `struct scsi_cmnd *`，
/// 指针算术按 `sizeof(struct scsi_cmnd)=0x128` 缩放 ⇒ `cmd - 0x11ec0`（gcc 是
/// `cmd - 0xf8`）。`__ata_scsi_queuecmd` 由此读到垃圾 `rq->tag`，`__ata_qc_from_tag()`
/// 返回 NULL，随后 `qc->tag = qc->hw_tag = tag` 写 0x5c 触发内核 boot Oops。
///
/// 语句级内联 (`try_stmt_inline_call`) 建的是带 `p.ty` 的临时量，天然没有这个问题；
/// 只有「把返回表达式整体搬进调用方」的表单级内联需要在这里补转换。
fn bind_inline_params(f: &FuncDecl, args: &[Expr]) -> Vec<(String, Expr)> {
    f.params
        .iter()
        .zip(args.iter())
        .filter_map(|(p, a)| {
            let id = p.name.as_ref()?;
            Some((id.name.to_string(), cast_to_declared_ty(a.clone(), &p.ty, p.span.clone())))
        })
        .collect()
}

/// 实参 → 形参声明类型 / 返回表达式 → 函数声明返回类型的隐式转换 (C11 6.5.2.2p7、
/// 6.8.6.4p3)；类型已相同则原样返回（不给每个内联点都套 cast）。
fn cast_to_declared_ty(a: Expr, ty: &Type, span: Span) -> Expr {
    if crate::ast::type_equal(&a.ty(), ty) {
        return a;
    }
    // 不能写 cast 的类型（聚合/向量/`Type::Func`/未解析的 `Named`）原样返回：
    // 聚合按值传递时类型本就相容，`Type::Func` 只会作为函数指示符实参出现，
    // 其形参类型是 `Ptr(Func(..))`，走指针分支。
    let writable = matches!(
        ty,
        Type::Ptr(_)
            | Type::Bool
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
            | Type::Float
            | Type::Double
            | Type::LongDouble
            | Type::Float128
            | Type::Fract
            | Type::Accum
            | Type::Enum(..)
    );
    if !writable {
        return a;
    }
    Expr::Cast {
        ty: ty.clone(),
        e: Box::new(a),
        span,
    }
}

/// 形参名在 `ret` 里被引用的次数（按名字统计，不区分内层同名遮蔽：多算只会让
/// 下面那条「带标号实参不得被克隆」的判据更保守，不会放过真正的重复）。
fn count_ident_refs(ret: &Expr, name: &str) -> usize {
    let mut n = 0usize;
    walk_expr_ref(ret, &mut |x| {
        if let Expr::Ident { name: id, .. } = x {
            if id.name == name {
                n += 1;
            }
        }
    });
    n
}

/// 参数替换: 将函数体返回表达式中的形参替换为实参.
/// 返回 `None` = 这个体不能只搬表达式（有形参被取址，见 [`SubstCtx`]）。
fn substitute_call(f: &FuncDecl, ret: &Expr, args: &[Expr], name: &str) -> Option<Expr> {
    let bindings = bind_inline_params(f, args);
    if bindings.len() != f.params.len() {
        return Some(ret.clone());
    }
    // 实参里带标号（GCC 语句表达式 `({ … })` 里可能坐着内联器自造的出口标号
    // `__inlN__end`）时，逐表达式替换**会按形参出现次数克隆实参**。同一份标号被
    // 复制到多处后，汇编里只剩一个定义，各副本里的 `goto` 全都落到那一处 —— 落点
    // 可能正好在另一份副本的 `sub rsp` 出参暂存区之后，跳过去就永远少一次
    // `add rsp`。
    //
    // 实测 `mm/vmalloc.c` 的 `fatal_signal_pending(get_current())`：`get_current()`
    // 先被展开成带 `__inl27911__end` 的语句表达式，再作为实参在 `task_sigpending(p)
    // && __fatal_signal_pending(p)` 里出现两次 ⇒ 两份同名标号；`&&` 的短路那一跳落进
    // 第二份的 `sub $16` 之后，`add $16` 无配对，rsp 永久高 0x10，随后
    // `split_page` 的返回地址写进 `pages` 形参槽 ⇒ 空指针写 0x8（QEMU PVH 引导崩在
    // `vm_area_alloc_pages`）。
    //
    // 只在**出现不止一次**时拒绝：单次出现只搬一份，标号仍然唯一。多拒的代价不是
    // 性能而是栈：always_inline 会退到语句展开（多一组临时槽），16KB 内核栈的余量
    // 经不起把整棵调用链的帧都抬高。拒掉之后 always_inline 仍有出路：会转去
    // `inline_forced_call_as_stmt_expr`（语句级通用臂），实参先存进形参临时量，只求值
    // 一次、标号也不复制；非强制内联则保留真调用，同样是对的。
    for (pname, a) in &bindings {
        if expr_has_any_label(a) && count_ident_refs(ret, pname) > 1 {
            trace_inline_decision(
                name,
                "REJECT",
                "实参里带标号的语句表达式被多处引用（逐表达式替换会复制标号）",
            );
            return None;
        }
    }
    let (e, needs_slot) = substitute_params(ret.clone(), &bindings, &[]);
    if needs_slot {
        trace_inline_decision(name, "REJECT", "形参被取址 (&p)，表达式内联给不了独立槽位");
        return None;
    }
    // 返回表达式也要回到**声明返回类型**：C11 6.8.6.4p3。只搬表达式时类型会跟着
    // 实参走，实测 `static inline struct request *scsi_cmd_to_rq(struct scsi_cmnd *cmd)
    // { return blk_mq_rq_from_pdu(cmd); }` 内联后整个调用点成了 `void *`，于是
    // `scsi_cmd_to_rq(cmd)->tag` 的成员偏移解析不到，按 0 发射 —— 把 `struct request`
    // 头 4 字节（`list_head.next` 低半）当成 tag，`__ata_scsi_queuecmd` 又写 0x5c。
    Some(cast_to_declared_ty(e, &f.ret_ty, f.span.clone()))
}

/// 变参 + `__builtin_va_arg_pack ()` / `__builtin_va_arg_pack_len ()` 的强制内联。
///
/// 放行条件 (全部满足才展开, 否则返回 None 保留普通调用):
///   1. 被调方是变参函数且带 `always_inline` (或调用方 flatten);
///   2. 实参数 ≥ 形参数 (多出的就是要转发的变参);
///   3. 函数体形状是 `[Return(v)]` 或
///      `[If{c, then: Return(a), else: None}, Return(b)]`
///      (后者等价 `return c ? a : b;`, GCC 的 va_arg_pack 转发函数正是它);
///   4. 返回值表达式里确实出现 `Expr::VaArgPack` 或包长度调用 —— 否则多余实参会被
///      静默丢弃, 必须拒绝。
///
/// 展开: 形参 ← 前 n 个实参; `VaArgPack` ← 剩余实参列表 (原地 splicing 进
/// 所在 Call 的实参表), `va_arg_pack_len` ← 剩余实参个数。
fn try_inline_variadic_pack(f: &FuncDecl, args: &[Expr], name: &str) -> Option<Expr> {
    let body = f.body.as_ref()?;
    let ret = inline_body_return_expr(body)?;
    let has_pack = expr_contains_va_arg_pack(&ret);
    if !has_pack && !expr_contains_va_arg_pack_len(&ret) {
        trace_inline_decision(name, "REJECT", "variadic body without va_arg_pack");
        return None;
    }
    if expr_calls_name(&ret, name) {
        trace_inline_decision(name, "REJECT", "forced variadic but direct recursion");
        return None;
    }
    // 同 [`substitute_call`]：实参里的语句表达式可能带内联器自造标号，逐表达式替换
    // 会按出现次数克隆它，复制出来的同名标号让 `goto` 落错副本。只在出现多次时拒绝。
    let bindings = bind_inline_params(f, args);
    if bindings.len() != f.params.len() {
        return None; // 无形名实参 (如 `void f(int, ...)`): 无法绑定
    }
    for (pname, a) in &bindings {
        if expr_has_any_label(a) && count_ident_refs(&ret, pname) > 1 {
            trace_inline_decision(
                name,
                "REJECT",
                "实参里带标号的语句表达式被多处引用（逐表达式替换会复制标号）",
            );
            return None;
        }
    }
    let pack_args = &args[f.params.len()..];
    if is_va_arg_pack_len_call(&ret) {
        if pack_args
            .iter()
            .any(|a| matches!(a, Expr::VaArgPack { .. }))
        {
            // 内层转发尚未展开：占位包的实际长度要等外层调用点才知道。
            trace_inline_decision(name, "REJECT", "va_arg_pack_len with unresolved pack");
            return None;
        }
        let mut e = Expr::Int {
            v: pack_args.len() as i128,
            span: f.span.clone(),
            ty: Type::Int,
        };
        // 包长度虽是编译期常量，调用点的实参仍必须求值。嵌套转发时先保留常量，
        // 等外层 pack 展开成实际实参后再由那一轮补齐求值。
        if !args.iter().any(|a| matches!(a, Expr::VaArgPack { .. })) {
            for a in args.iter().rev() {
                e = Expr::Comma {
                    l: Box::new(a.clone()),
                    r: Box::new(e),
                    span: f.span.clone(),
                    ty: Type::Int,
                };
            }
        }
        trace_inline_decision(name, "INLINE", "always_inline variadic + va_arg_pack_len");
        return Some(cast_to_declared_ty(e, &f.ret_ty, f.span.clone()));
    }
    let (e, needs_slot) = substitute_params(ret, &bindings, pack_args);
    if needs_slot {
        trace_inline_decision(name, "REJECT", "形参被取址 (&p)，表达式内联给不了独立槽位");
        return None;
    }
    if expr_contains_va_arg_pack(&e) {
        trace_inline_decision(name, "REJECT", "va_arg_pack outside forwarded call");
        return None;
    }
    trace_inline_decision(name, "INLINE", "always_inline variadic + va_arg_pack");
    Some(cast_to_declared_ty(e, &f.ret_ty, f.span.clone()))
}

/// 取 always_inline 函数体的返回值表达式。除单 `Return` 外, 还认
/// `[If{c, then: Return(a), else: None}, Return(b)]` (≡ `return c ? a : b;`)
/// —— 变参 va_arg_pack 转发函数的典型形状 (va-arg-pack-1 的 bar)。
fn inline_body_return_expr(body: &Block) -> Option<Expr> {
    if let [BlockItem::Stmt(Stmt::Return { val: Some(ret), .. })] = body.items.as_slice() {
        return Some(ret.clone());
    }
    if let [BlockItem::Stmt(Stmt::If {
        cond,
        then_,
        else_: None,
        span,
    }), BlockItem::Stmt(Stmt::Return {
        val: Some(ret2), ..
    })] = body.items.as_slice()
    {
        let then_ret = match then_.as_ref() {
            Stmt::Return { val: Some(v), .. } => v.clone(),
            Stmt::Block { b, .. } => match b.items.as_slice() {
                [BlockItem::Stmt(Stmt::Return { val: Some(v), .. })] => v.clone(),
                _ => return None,
            },
            _ => return None,
        };
        return Some(Expr::Cond {
            cond: Box::new(cond.clone()),
            then_: Box::new(then_ret),
            else_: Box::new(ret2.clone()),
            span: span.clone(),
            ty: ret2.ty(),
        });
    }
    None
}

/// 表达式里是否出现 `__builtin_va_arg_pack_len ()` (递归扫描, 含 Call 实参表)。
fn expr_contains_va_arg_pack_len(e: &Expr) -> bool {
    let mut found = false;
    walk_expr_ref(e, &mut |x| {
        found |= is_va_arg_pack_len_call(x);
    });
    found
}

fn is_va_arg_pack_len_call(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Call {
            callee,
            args,
            ..
        } if matches!(callee.as_ref(), Expr::Ident { name, .. } if name.name == "__builtin_va_arg_pack_len")
            && args.is_empty()
    )
}

/// 表达式里是否出现 `__builtin_va_arg_pack ()` (递归扫描, 含 Call 实参表)。
fn expr_contains_va_arg_pack(e: &Expr) -> bool {
    let mut found = false;
    walk_expr_ref(e, &mut |x| {
        found |= matches!(x, Expr::VaArgPack { .. });
    });
    found
}

/// 表达式位置上的一个调用点能不能就地展开：先试「单 return 体」逐表达式替换，
/// 不行再试「强制内联 + 语句表达式包装」。两条的准入与原来逐字相同，拆成函数
/// 只是为了让 [`inline_expr`] 能在「实参下探」**前后各跑一次**（见那边注释）。
#[allow(clippy::too_many_arguments)]
fn try_inline_call_at_expr_pos(
    callee: &Expr,
    args: &[Expr],
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    call_ty: &Type,
    call_span: &Span,
    allow_effectful_args: bool,
) -> Option<Expr> {
    let name = direct_function_designator_name(callee)?;
    if let Some(inlined) =
        try_inline_call(&name, args, funcs, level, caller_flatten, caller_is_hot, depth)
    {
        note_inline_expanded();
        // 内联后继续递归内联替换结果中的嵌套调用
        return Some(inline_expr(
            inlined,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth + 1,
        ));
    }
    // 表达式级替换不接这一形（体不是「一条 `return 表达式;`」），而
    // `always_inline` 是语义要求而不是优化建议：GCC 无条件展开，调用点
    // 嵌在 `?:`/`&&`/实参里也一样。这里在调用**原本的求值位置**展开。
    let expanded = inline_forced_call_as_stmt_expr(
        &name,
        args,
        funcs,
        level,
        caller_flatten,
        caller_is_hot,
        fenv_access,
        depth,
        call_ty.clone(),
        call_span.clone(),
        allow_effectful_args,
    );
    if expanded.is_some() {
        note_inline_expanded();
    }
    expanded
}

fn inline_expr(
    e: Expr,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
) -> Expr {
    let e = match e {
        Expr::Call {
            callee,
            args,
            span,
            ty,
        } => {
            if let Some(expanded) = try_inline_call_at_expr_pos(
                &callee,
                &args,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                &ty,
                &span,
                false,
            ) {
                return expanded;
            }
            // 重试那一轮能不能放宽「实参有副作用」这条否决，只看下探前实参里有没有
            // 「必须展开」的调用点：有就是自己刚把那个调用展开成语句表达式了（副作用
            // 就是那次展开），与「实参里原有一个不可内联的函数调用」不是一回事。
            let args_have_forced = args
                .iter()
                .any(|a| expr_has_forced_inline_call(a, funcs, caller_flatten));
            // 下探前的副作用快照。重试的条件不是「实参里有没有 forced 调用」，而是
            // 「实参里有副作用」：`inline_forced_call_as_stmt_expr` 借道语句级通用臂，
            // 形参临时量只对实参求值一次且固定从左到右（见 `try_static_inline_general`
            // `allow_effectful_args` 注释），与直接调用的求值次数逐字相同，所以实参
            // 里原本就有的普通调用（如 `se_runnable(se)`）不应再否决展开。内核
            // `if (___update_load_sum(now, &se->avg, !!se->on_rq, se_runnable(se), …))`
            // 正是这一形状：`se_runnable` 是普通 static inline（体含 if，表达式位置
            // 不展开），于是外层 `__always_inline` 被“实参有副作用”永久否决，每处
            // 留一份外带副本 + 真调用（实测调度链多一层帧，16K 内核栈在
            // kernel_init 期撞底）。非强制 callee 仍由 `inline_forced_call_as_stmt_expr`
            // 内部的 `forced` 闸门拦着，本重试不会把普通 static 迁进表达式位置。
            let args_dirty_before = args.iter().any(crate::semantics::expr_has_side_effects);
            let callee_boxed = Box::new(inline_expr(
                *callee,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            ));
            let args: Vec<Expr> = args
                .into_iter()
                .map(|a| {
                    inline_expr(a, funcs, level, caller_flatten, caller_is_hot, fenv_access, depth)
                })
                .collect();
            // 实参下探完再试一次外层：`f(g(...))` 里 `g` 的展开把实参换成了语句表达式，
            // 而 `inline_forced_call_as_stmt_expr` 的「实参有副作用就不展开」在第一轮上
            // 正是否决这条的判据（它防的是「实参里嵌着一个要递归多一层同步的可内联调用」）。
            // 那一层递归已经在下面走完了，剩下的就是一棵已展开的树，外层可以安心搬进
            // 形参临时量。展开顺序因此是由内向外，与 GCC 对 `__always_inline` 的做法一致。
            let args_dirty_after = args.iter().any(crate::semantics::expr_has_side_effects);
            if args_have_forced || args_dirty_before || args_dirty_after {
                if let Some(expanded) = try_inline_call_at_expr_pos(
                    &callee_boxed,
                    &args,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                    &ty,
                    &span,
                    true,
                ) {
                    return expanded;
                }
            }
            Expr::Call {
                callee: callee_boxed,
                args,
                span,
                ty,
            }
        },
        Expr::Binop { op, l, r, span, ty } => Expr::Binop {
            op,
            l: Box::new(inline_expr(
                *l,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            r: Box::new(inline_expr(
                *r,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            span,
            ty,
        },
        Expr::Unary { op, e, span, ty } => Expr::Unary {
            op,
            e: Box::new(inline_expr(
                *e,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            span,
            ty,
        },
        Expr::Cond {
            cond,
            then_,
            else_,
            span,
            ty,
        } => Expr::Cond {
            cond: Box::new(inline_expr(
                *cond,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            then_: Box::new(inline_expr(
                *then_,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            else_: Box::new(inline_expr(
                *else_,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            span,
            ty,
        },
        // 「只包一层子表达式」的节点也要下探。`Expr::Cast` 这批以前落进下面的
        // `other => other`，于是嵌在转型里的 `__always_inline` 调用永远不会被展开：
        // 而内核恰好处处是这个写法（`arch/x86/include/asm/asm.h` 的
        // `return (unsigned long)rip_rel_ptr(&v)`、`(typeof(x))f(...)`、
        // `if ((long)static_key_false(&k))`）。不展开的代价不是「少一个优化」而是
        // **产物错**：callee 另发一份独立副本，它自己的 `"i" (形参)` 只能拿到寄存器
        // （实测报 `impossible constraint in 'asm'` 于 `arch/x86/include/asm/asm.h:121`）。
        //
        // 但 `SizeofExpr`/`AlignofExpr`/`Offsetof` **不下探**：C 里它们的操作数根本不
        // 求值，把带 asm 的体展开进去等于凭空多一次副作用（与 `discarded_value_needs_code`
        // 把它们归为常量同一理由）。
        Expr::Cast { ty, e: inner, span } => Expr::Cast {
            ty,
            e: Box::new(inline_expr(
                *inner,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            span,
        },
        Expr::AddrOf { e: inner, ty, span } => Expr::AddrOf {
            e: Box::new(inline_expr(
                *inner,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        Expr::Deref { e: inner, ty, span } => Expr::Deref {
            e: Box::new(inline_expr(
                *inner,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        Expr::Real { e: inner, ty, span } => Expr::Real {
            e: Box::new(inline_expr(
                *inner,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        Expr::Imag { e: inner, ty, span } => Expr::Imag {
            e: Box::new(inline_expr(
                *inner,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        Expr::Index { arr, idx, ty, span } => Expr::Index {
            arr: Box::new(inline_expr(
                *arr,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            idx: Box::new(inline_expr(
                *idx,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        // 【offsetof 的下标】`offsetof(struct blob, arr[i][ilog2(m)])` 里的下标是**运行时**
        // 表达式（AST 为此专门留了 `indices`），不递进去 ⇒ 那里的 `__always_inline` 调用
        // 永远轮不到展开。现场（实测 `drivers/gpu/drm/i915/gt/uc/intel_guc_ads.o` 的
        // `intel_guc_engine_usage_record_map`）：`ilog2(engine->logical_mask)` 选出的
        // `__ilog2_u32`（`include/linux/log2.h:20` 的 `static __always_inline`）留在产物里
        // 成了外部引用，而 gcc 全内联、一个引用都不发。
        Expr::Offsetof { ty, data, span } => {
            let crate::ast::OffsetofPayload {
                member,
                indices,
                result_ty,
                ..
            } = &*data;
            Expr::Offsetof {
                ty,
                data: Box::new(crate::ast::OffsetofPayload {
                    member: member.clone(),
                    indices: indices
                        .iter()
                        .map(|ix| {
                            Box::new(inline_expr(
                                (**ix).clone(),
                                funcs,
                                level,
                                caller_flatten,
                                caller_is_hot,
                                fenv_access,
                                depth,
                            ))
                        })
                        .collect(),
                    result_ty: result_ty.clone(),
                }),
                span,
            }
        },
        Expr::Member {
            expr: base,
            field,
            ty,
            is_arrow,
            span,
        } => Expr::Member {
            expr: Box::new(inline_expr(
                *base,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            field,
            ty,
            is_arrow,
            span,
        },
        Expr::Assign { op, l, r, ty, span } => Expr::Assign {
            op,
            l: Box::new(inline_expr(
                *l,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            r: Box::new(inline_expr(
                *r,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )),
            ty,
            span,
        },
        Expr::Comma { l, r, ty, span } => {
            let l =
                inline_expr(*l, funcs, level, caller_flatten, caller_is_hot, fenv_access, depth);
            // 【逗号左侧的调用：值被丢弃】`(f(...), expr)` 里 `f` 的返回值没人要，
            // 而它偏偏落在「值位置」—— `inline_expr` 只为值位置准备了「接住返回值」
            // 两条通道，展开一个 void 的 static 小函数就更不在话下。不展开的代价
            // 不是少一个优化，是**多一份 out-of-line 副本**，而副本里的形参是运行时值：
            // `include/linux/io_uring_types.h` 的
            //     #define io_kiocb_to_cmd(req, cmd_type) (\
            //         io_kiocb_cmd_sz_check(sizeof(cmd_type)), ((cmd_type *)&(req)->cmd))
            // 让 21 个 io_uring TU 全部留下一条 `__compiletime_assert_NNN`
            // （`static inline void io_kiocb_cmd_sz_check(size_t cmd_sz) { BUILD_BUG_ON(...) }`
            // 单独发一份时 `cmd_sz > sizeof()` 永远折不掉）；gcc 那一侧整块消失。
            let l = match inline_discarded_call_expr(
                &l,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                false,
                true,
            ) {
                Some(expanded) => expanded,
                None => l,
            };
            Expr::Comma {
                l: Box::new(l),
                r: Box::new(inline_expr(
                    *r,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                )),
                ty,
                span,
            }
        },
        // 语句表达式 `({...})` 的块体里同样有调用点：内核的 `WARN*()`、`__get_user_x()`
        // 这一族宏把求值包在 `({...})` 里，于是 `__always_inline` 调用点（典型是
        // `cpu_feature_enabled(...)`）就藏在里面。以前这一支落进下面的 `other => other`，
        // 里面没有任何调用点进过内联决策 —— 残留调用点逼编译器另发一份 callee 副本，
        // 而带 `"i"(形参)` 的副本编不出来（实测 `arch/x86/kernel/fpu/xstate.o` 报 E0311）。
        // 块体走与函数体**同一套** items 分派，不开第二份规则；预算按子块自己的体量算
        // （与 `BlockItem::Decl(Decl::Func)` 那条嵌函数同口径）。
        Expr::StmtExpr { block, span, ty } => {
            let mut block = block;
            let walk_sub = inline_walk_enabled() && arms_walkable(&block);
            inline_calls_in_items(
                &mut block.items,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth + 1,
                walk_sub,
            );
            Expr::StmtExpr { block, span, ty }
        },
        // 初始化列表/复合字面量里的调用点。内核大量写法是「结构体初始化器里就调用」：
        // `struct desc_ptr d = { .address = (unsigned long)rip_rel_ptr(table) }`
        // （`arch/x86/boot/startup/gdt_idt.c`）。以前这两支落在 `other => other`，
        // 于是 `__always_inline` 调用点留在初始化器里 —— 调用点没展开，编译器就得为
        // 它另发一份副本，而带 `"i"(形参)` 的副本编不出来。
        Expr::InitList { inits, span, ty } => Expr::InitList {
            inits: inits
                .into_iter()
                .map(|it| {
                    inline_expr_in_init_item(
                        it,
                        funcs,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        depth,
                    )
                })
                .collect(),
            span,
            ty,
        },
        Expr::CompoundLit { ty, inits, span } => Expr::CompoundLit {
            ty,
            inits: inits
                .into_iter()
                .map(|it| {
                    inline_expr_in_init_item(
                        it,
                        funcs,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        depth,
                    )
                })
                .collect(),
            span,
        },
        // asm 操作数是**完整 C 表达式**，与 `Expr::StmtExpr` 同一层：以前这一支落进
        // `other => other`，`__asm__("…" : "=r"(r) : "r"(ai(x)))` 里的
        // `__always_inline` 调用点没人展开 ⇒ 产物里留一份 callee 外带定义 + 调用
        // 重定位（矩阵「asm 操作数 × always_inline」判据直接红）。输出操作数是
        // 左值，同样可能在下标/成员里带调用；两边都走同一条 [`inline_expr`]。
        //
        // 闸门与 同一把：表达式位置普通 `static inline` 的开关。关着时本臂原样
        // 返回 ——的逐字节对照必须与旧二进制完全一致，不能靠「这里本来
        // 就没有该展开的调用」这种偶然事实。
        Expr::AsmExpr { data, span, ty } if inline_expr_static_enabled() => {
            let crate::ast::AsmPayload {
                asm_str,
                outputs,
                output_names,
                output_constraints,
                inputs,
                input_names,
                input_constraints,
                clobbers,
                volatile,
            } = *data;
            let walk = |v: Vec<Expr>| -> Vec<Expr> {
                v.into_iter()
                    .map(|x| {
                        inline_expr(
                            x,
                            funcs,
                            level,
                            caller_flatten,
                            caller_is_hot,
                            fenv_access,
                            depth,
                        )
                    })
                    .collect()
            };
            Expr::AsmExpr {
                data: Box::new(crate::ast::AsmPayload {
                    asm_str,
                    outputs: walk(outputs),
                    output_names,
                    output_constraints,
                    inputs: walk(inputs),
                    input_names,
                    input_constraints,
                    clobbers,
                    volatile,
                }),
                span,
                ty,
            }
        },
        other => other,
    };
    fold_expr(e, fenv_access)
}

/// 初始化项里的表达式走同一条 [`inline_expr`]；指定初始化器的下标不展开
/// （`[f()] = x` 不是合法 C：C11 6.7.9 要求下标是常量表达式）。
fn inline_expr_in_init_item(
    it: InitItem,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
) -> InitItem {
    match it {
        InitItem::Expr(e) => InitItem::Expr(inline_expr(
            e,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth,
        )),
        InitItem::Designated { designator, value } => InitItem::Designated {
            designator,
            value: inline_expr(
                value,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            ),
        },
    }
}

trait StmtSpan {
    fn span(&self) -> &Span;
}

impl StmtSpan for Stmt {
    fn span(&self) -> &Span {
        match self {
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
        }
    }
}

// ---------------------------------------------------------------------------
// 内联器「装饰性跳板」的拆除
// ---------------------------------------------------------------------------
//
// `function_inline` 把被内联体的 `return E;` 改写成 `… = E; goto L; L:`（`L` 是
// 内联自造的出口标号）。这一对在语义上就是「继续往下走」，但它让一个纯直线的
// 函数体看起来「提到 goto/标号」，而 `forward_memory_values` 对这类函数**整函数
// 跳过**（它的位置轴只走直线，不走控制流）。
//
// 实测 `execute/pure-1.c`：`static int rd(int a){ return a + 1; }` 一被内联进
// `main`，`i[0] = 0; r = rd(1); if (i[0]) …` 的数组元素转发就整函数失效，
// -O2/-O3 留下 `link_error0..7` 的未定义引用（-O1 不内联所以是绿的）。
//
// 判据三重，缺一不可：
//   ① 标号名是内联自造的（`is_inliner_label`）；
//   ② 该 `goto` 的**下一条**项就是这个标号；
//   ③ 全函数对该标号的引用只有这一条（`goto_edges` 的计数为 1）。
// 满足时这条边就是「落到紧接着的那条语句」，删掉不改变任何可达路径。

fn tramp_items(items: &mut Vec<BlockItem>, edges: &HashMap<String, usize>) -> bool {
    let mut changed = false;
    for it in items.iter_mut() {
        match it {
            BlockItem::Stmt(s) => changed |= tramp_stmt(s, edges),
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = f.body.as_mut() {
                    changed |= tramp_items(&mut b.items, edges);
                }
            },
            _ => {},
        }
    }
    if items.len() < 2 {
        return changed;
    }
    let old = std::mem::take(items);
    let mut out: Vec<BlockItem> = Vec::with_capacity(old.len());
    let mut it = old.into_iter().peekable();
    while let Some(mut cur) = it.next() {
        let mut label_item: Option<BlockItem> = None;
        // `cur` 的**末尾**（沿块序列一路走到底）是不是跳到下一个标号的 `goto`。
        // 内联器把 `return E;` 写成 `{ …; goto L }` 再加一个兄弟标号 `L:`，
        // 所以尾跳板常常坐在**上一层块的末尾**，而不是与标号同层的相邻项。
        let tail = match &cur {
            BlockItem::Stmt(s) => tail_goto_target(s).map(str::to_string),
            _ => None,
        };
        if let Some(t) = tail {
            if is_inliner_label(&t) && edges.get(&t).copied() == Some(1) {
                let hit = matches!(
                    it.peek(),
                    Some(BlockItem::Stmt(Stmt::Label { name, .. })) if name.name.as_str() == t
                );
                if hit {
                    if let BlockItem::Stmt(s) = &mut cur {
                        strip_tail_goto(s);
                    }
                    if let Some(BlockItem::Stmt(Stmt::Label { stmt, .. })) = it.next() {
                        label_item = Some(BlockItem::Stmt(*stmt));
                        changed = true;
                    }
                }
            }
        }
        out.push(cur);
        if let Some(l) = label_item {
            out.push(l);
        }
    }
    *items = out;
    changed
}

/// 该语句**无条件执行到末尾**时的 `goto` 目标：只沿块序列往下走，不进分支/循环。
fn tail_goto_target(s: &Stmt) -> Option<&str> {
    match s {
        Stmt::Goto { target, .. } => Some(target.as_str()),
        Stmt::Block { b, .. } => match b.items.last()? {
            BlockItem::Stmt(last) => tail_goto_target(last),
            _ => None,
        },
        _ => None,
    }
}

/// 把 [`tail_goto_target`] 找到的那条尾 `goto` 换成空语句（结构保持原样）。
fn strip_tail_goto(s: &mut Stmt) {
    match s {
        Stmt::Goto { target, .. } => {
            let span = target.span.clone();
            *s = Stmt::Block {
                b: Block {
                    items: Vec::new(),
                    span: span.clone(),
                },
                span,
            };
        },
        Stmt::Block { b, .. } => {
            if let Some(BlockItem::Stmt(last)) = b.items.last_mut() {
                strip_tail_goto(last);
            }
        },
        _ => {},
    }
}

fn tramp_stmt(s: &mut Stmt, edges: &HashMap<String, usize>) -> bool {
    match s {
        Stmt::Block { b, .. } => tramp_items(&mut b.items, edges),
        Stmt::If { then_, else_, .. } => {
            let a = tramp_stmt(then_, edges);
            let b = else_.as_mut().is_some_and(|e| tramp_stmt(e, edges));
            a || b
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            tramp_stmt(body, edges)
        },
        Stmt::Label { stmt, .. } => tramp_stmt(stmt, edges),
        // switch 的臂体**不拆**：内联器在臂尾留下 `goto L; L:`，那个标号同时是
        // `lower_switch_stmt` 判「臂自带退出语义」的依据；拆掉后尾语句变成
        // `break`，整个 switch 会被摊成 if-chain，丢掉跳表分派
        // (o2_inlines_call_sites_behind_switch_and_jump_table_labels 钉的路径)。
        // 臂里的标号也让 `forward_memory_values` 整函数跳过，与拆跳板前一致。
        Stmt::Switch { .. } => false,
        Stmt::Invoke { call, .. } => tramp_stmt(call, edges),
        _ => false,
    }
}

fn drop_inliner_trampolines(module: &mut Module) -> bool {
    let mut changed = false;
    for decl in &mut module.source_mut().decls {
        let Decl::Func(f) = decl else {
            continue;
        };
        let Some(body) = &mut f.body else {
            continue;
        };
        let facts = crate::ast_dispatch::collect(body);
        if facts.goto_edges.is_empty() {
            continue;
        }
        let mut edges: HashMap<String, usize> = HashMap::new();
        for n in &facts.goto_edges {
            *edges.entry(n.clone()).or_insert(0) += 1;
        }
        changed |= tramp_items(&mut body.items, &edges);
    }
    changed
}

// ---------------------------------------------------------------------------
// `fabs` 非负事实的条件折叠（-O1 起；-O2/-O3 另有 SSA VRP 一臂）
// ---------------------------------------------------------------------------
//
// `__builtin_fabs(x)` 的结果只可能是 `+0.0`、正数或 NaN，因此
//     fabs(x) <  c   (c <= 0)          fabs(x) <= c   (c < 0)
// 以及交换后的 `c > fabs(x)` / `c >= fabs(x)` 恒假（NaN 参与的有序比较也恒假）。
// 这正是 `gcc.c-torture/execute/20020720-1.c` 的判据：
//     p = fabs(x); q = 0.0; if (p < q) link_error();
// 要求 -O 下整条 `if` 消失。`link_error` 在 `#ifndef __OPTIMIZE__` 之外没有定义，
// 折不掉就是链接期 undefined reference。
//
// 为什么 -O1 还要单独一趟：SSA 管线的入口 `level < 2` 直接返回（见
// `ssa::passes::run_with_opts_inner`），而 -O1 同样必须折掉这条比较。
// -O2/-O3 的 SSA VRP 按定义指令认 `fabs`
// （`ssa::passes::vrp_fabs_nonneg_cmp`），AST 这一趟在两档下是冗余但无害的。
//
// 判据刻意做得**又窄又直**：直线代码上只跟踪
//   * `p = __builtin_fabs(…)`（f32/f64 标量、非 volatile、全函数没被取过地址）⇒
//     `p` 非负；
//   * `q = <浮点字面量>` ⇒ `q` 是那个确切常量。
// 任何调用 / asm / 间接跳转 / 对候选名的其它写 / 取地址 / 进入分支或循环，都会
// 让相应事实作废（循环与分支汇合点按最保守口径整表清空）。只在**确定**恒假时
// 把比较换成常量 0，判不了就原样留着。

/// 直线代码上关于浮点标量的两类事实。
#[derive(Clone, Copy, PartialEq)]
enum FloatFact {
    /// `fabs(…)` 的结果：`+0.0`、正数，或 NaN。
    NonNeg,
    /// 直线赋值得到的确切常量。
    Const(f64),
}

struct FloatFacts {
    map: HashMap<String, FloatFact>,
    /// 全函数取过地址的名字：永不登记（调用可能经指针改写）。
    escaped: HashSet<String>,
}

impl FloatFacts {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            escaped: HashSet::new(),
        }
    }

    fn clear(&mut self) {
        self.map.clear();
    }

    fn forget(&mut self, name: &str) {
        self.map.remove(name);
    }

    /// 该名字此刻登记的事实（只认 f32/f64 标量表达式）。
    fn fact_of(&self, e: &Expr) -> Option<FloatFact> {
        let Expr::Ident { name, ty, .. } = e else {
            return None;
        };
        if !matches!(ty, Type::Float | Type::Double) {
            return None;
        }
        self.map.get(name.name.as_str()).copied()
    }

    /// `name: ty` 能否承载事实（标量、非 volatile、没被取过地址）。
    fn can_bind(&self, name: &Ident, ty: &Type) -> bool {
        matches!(ty, Type::Float | Type::Double)
            && !crate::ast::type_has_volatile(ty)
            && !self.escaped.contains(name.name.as_str())
    }

    /// 按右端形状登记事实；`None` = 没有可登记的事实。
    fn bind_from(&mut self, name: &Ident, ty: &Type, rhs: &Expr) {
        self.forget(name.name.as_str());
        if !self.can_bind(name, ty) {
            return;
        }
        let fact = if fabs_like_call(rhs) {
            FloatFact::NonNeg
        } else if let Some(c) = float_literal_value(rhs) {
            FloatFact::Const(c)
        } else {
            return;
        };
        self.map.insert(name.name.to_string(), fact);
    }
}

/// 直接调用 `__builtin_fabs`/`__builtin_fabsf`（f32/f64；long double 版不在内）。
fn fabs_like_call(e: &Expr) -> bool {
    let Expr::Call { callee, .. } = e else {
        return false;
    };
    matches!(
        &**callee,
        Expr::Ident { name, .. }
            if matches!(name.name.as_str(), "__builtin_fabs" | "__builtin_fabsf")
    )
}

/// 编译期浮点字面值（含整型字面量到浮点的转换、取负/取正）。
fn float_literal_value(e: &Expr) -> Option<f64> {
    match e {
        Expr::Float {
            c,
            ty: Type::Float | Type::Double,
            ..
        } => Some(c.as_f64()),
        Expr::Int { v, .. } | Expr::Char { v, .. } => Some(*v as f64),
        Expr::Unary {
            op: UnOp::Neg, e, ..
        } => Some(-float_literal_value(e)?),
        Expr::Unary {
            op: UnOp::Plus, e, ..
        } => float_literal_value(e),
        // 只认**转成**浮点的那一类：`(int)1.5` 不是浮点常量。
        Expr::Cast { ty, e, .. } if matches!(ty, Type::Float | Type::Double) => {
            let v = float_literal_value(e)?;
            Some(if matches!(ty, Type::Float) { v as f32 as f64 } else { v })
        },
        _ => None,
    }
}

/// 比较里常量一侧的取值：先查直线常量事实，再退到字面量。
fn const_operand_value(e: &Expr, facts: &FloatFacts) -> Option<f64> {
    if let Some(FloatFact::Const(v)) = facts.fact_of(e) {
        return Some(v);
    }
    float_literal_value(e)
}

/// 某比较是否因「一侧是已知非负值、另一侧是不为正的常量」而恒假。
fn nonneg_cmp_false(op: BinOp, l: &Expr, r: &Expr, facts: &FloatFacts) -> bool {
    let (value, constant) = match op {
        BinOp::Lt | BinOp::Le => (l, r),
        BinOp::Gt | BinOp::Ge => (r, l),
        _ => return false,
    };
    if facts.fact_of(value) != Some(FloatFact::NonNeg) {
        return false;
    }
    let Some(cv) = const_operand_value(constant, facts) else {
        return false;
    };
    match op {
        // `fabs < c` / `c > fabs`：c <= 0（含 -0.0）恒假。
        BinOp::Lt | BinOp::Gt => cv <= 0.0,
        // `fabs <= c` / `c >= fabs`：c 严格为负才恒假（`<= ±0.0` 在 x 为 ±0 时真）。
        BinOp::Le | BinOp::Ge => cv < 0.0,
        _ => false,
    }
}

fn nonneg_fold_expr(e: &mut Expr, facts: &FloatFacts) -> bool {
    let mut changed = match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            nonneg_fold_expr(l, facts) | nonneg_fold_expr(r, facts)
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => nonneg_fold_expr(e, facts),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            nonneg_fold_expr(cond, facts)
                | nonneg_fold_expr(then_, facts)
                | nonneg_fold_expr(else_, facts)
        },
        Expr::Call { callee, args, .. } => {
            let mut c = nonneg_fold_expr(callee, facts);
            for a in args {
                c |= nonneg_fold_expr(a, facts);
            }
            c
        },
        Expr::Index { arr, idx, .. } => nonneg_fold_expr(arr, facts) | nonneg_fold_expr(idx, facts),
        Expr::Member { expr, .. } => nonneg_fold_expr(expr, facts),
        _ => false,
    };
    let folded_span = match &*e {
        Expr::Binop { op, l, r, span, .. } if nonneg_cmp_false(*op, l, r, facts) => {
            Some(span.clone())
        },
        _ => None,
    };
    if let Some(span) = folded_span {
        *e = Expr::Int {
            v: 0,
            span,
            ty: Type::Int,
        };
        changed = true;
    }
    changed
}

/// 表达式里是否有「可能改写内存」的调用（`__builtin_fabs*` 是纯函数，单独放行）。
fn expr_has_impure_call(e: &Expr) -> bool {
    match e {
        Expr::Call { callee, args, .. } => {
            let pure = matches!(
                &**callee,
                Expr::Ident { name, .. } if name.name.as_str().starts_with("__builtin_fabs")
            );
            !pure || args.iter().any(expr_has_impure_call)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_has_impure_call(l) || expr_has_impure_call(r)
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => expr_has_impure_call(e),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_impure_call(cond) || expr_has_impure_call(then_) || expr_has_impure_call(else_)
        },
        Expr::Index { arr, idx, .. } => expr_has_impure_call(arr) || expr_has_impure_call(idx),
        Expr::Member { expr, .. } => expr_has_impure_call(expr),
        // 语句表达式 / asm 一律按「可能改写内存」处理（保守）。
        Expr::StmtExpr { .. } | Expr::AsmExpr { .. } => true,
        _ => false,
    }
}

/// 收集全函数「取过地址」的名字（`&name`）。出现一次就永不登记事实。
fn collect_addr_taken_block(b: &Block, out: &mut HashSet<String>) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => collect_addr_taken_stmt(s, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    collect_addr_taken_expr(init, out);
                }
            },
            BlockItem::Decl(_) => {},
        }
    }
}

fn collect_addr_taken_stmt(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Expr { e, .. } => collect_addr_taken_expr(e, out),
        Stmt::GotoIndirect { expr, .. } => collect_addr_taken_expr(expr, out),
        Stmt::Return { val: Some(e), .. } => collect_addr_taken_expr(e, out),
        Stmt::Return { val: None, .. } => {},
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_addr_taken_expr(cond, out);
            collect_addr_taken_stmt(then_, out);
            if let Some(e) = else_ {
                collect_addr_taken_stmt(e, out);
            }
        },
        Stmt::While { cond, body, .. } => {
            collect_addr_taken_expr(cond, out);
            collect_addr_taken_stmt(body, out);
        },
        Stmt::Do { body, cond, .. } => {
            collect_addr_taken_stmt(body, out);
            collect_addr_taken_expr(cond, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_addr_taken_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_addr_taken_expr(c, out);
            }
            if let Some(st) = step {
                collect_addr_taken_expr(st, out);
            }
            collect_addr_taken_stmt(body, out);
        },
        Stmt::Block { b, .. } => collect_addr_taken_block(b, out),
        Stmt::Label { stmt, .. } => collect_addr_taken_stmt(stmt, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_addr_taken_expr(expr, out);
            for it in prelude {
                match it {
                    BlockItem::Stmt(s) => collect_addr_taken_stmt(s, out),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(init) = &v.init {
                            collect_addr_taken_expr(init, out);
                        }
                    },
                    BlockItem::Decl(_) => {},
                }
            }
            for c in cases {
                collect_addr_taken_block(&c.body, out);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            for e in data.outputs.iter().chain(data.inputs.iter()) {
                collect_addr_taken_expr(e, out);
            }
        },
        Stmt::Invoke { call, .. } => collect_addr_taken_stmt(call, out),
        _ => {},
    }
}

fn collect_addr_taken_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::AddrOf { e, .. } => {
            if let Expr::Ident { name, .. } = &**e {
                out.insert(name.name.to_string());
            }
            collect_addr_taken_expr(e, out);
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_addr_taken_expr(l, out);
            collect_addr_taken_expr(r, out);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => collect_addr_taken_expr(e, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_addr_taken_expr(cond, out);
            collect_addr_taken_expr(then_, out);
            collect_addr_taken_expr(else_, out);
        },
        Expr::Call { callee, args, .. } => {
            collect_addr_taken_expr(callee, out);
            for a in args {
                collect_addr_taken_expr(a, out);
            }
        },
        Expr::Index { arr, idx, .. } => {
            collect_addr_taken_expr(arr, out);
            collect_addr_taken_expr(idx, out);
        },
        Expr::Member { expr, .. } => collect_addr_taken_expr(expr, out),
        Expr::StmtExpr { block, .. } => collect_addr_taken_block(block, out),
        Expr::AsmExpr { data, .. } => {
            for e in data.outputs.iter().chain(data.inputs.iter()) {
                collect_addr_taken_expr(e, out);
            }
        },
        _ => {},
    }
}

fn nonneg_walk_block(items: &mut [BlockItem], facts: &mut FloatFacts) -> bool {
    let mut changed = false;
    for it in items {
        match it {
            BlockItem::Stmt(s) => changed |= nonneg_walk_stmt(s, facts),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    changed |= nonneg_fold_expr(init, facts);
                    facts.bind_from(&v.name, &v.ty, init);
                    if expr_has_impure_call(init) {
                        facts.clear();
                    }
                } else {
                    facts.forget(v.name.name.as_str());
                }
            },
            BlockItem::Decl(_) => facts.clear(),
        }
    }
    changed
}

fn nonneg_walk_stmt(s: &mut Stmt, facts: &mut FloatFacts) -> bool {
    match s {
        Stmt::Expr { e, .. } => {
            let changed = nonneg_fold_expr(e, facts);
            // 事实的失效/登记只看这条语句**写完**之后的状态：赋值右端里的调用
            // 会先把表清空，再由左端决定是否重新登记。
            match &*e {
                Expr::Assign { l, r, .. } => {
                    if expr_has_impure_call(r) {
                        facts.clear();
                    }
                    match &**l {
                        Expr::Ident { name, ty, .. } => facts.bind_from(name, ty, r),
                        // 成员/下标写：可能经指针写别的对象，按最保守口径整表清空。
                        _ => facts.clear(),
                    }
                },
                Expr::PostInc { e, .. }
                | Expr::PostDec { e, .. }
                | Expr::PreInc { e, .. }
                | Expr::PreDec { e, .. } => {
                    if expr_has_impure_call(e) {
                        facts.clear();
                    }
                    if let Expr::Ident { name, .. } = &**e {
                        facts.forget(name.name.as_str());
                    } else {
                        facts.clear();
                    }
                },
                _ => {
                    if expr_has_impure_call(e) {
                        facts.clear();
                    }
                },
            }
            changed
        },
        Stmt::Return { val, .. } => match val {
            Some(e) => nonneg_fold_expr(e, facts),
            None => false,
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut changed = nonneg_fold_expr(cond, facts);
            // 两支各自从进入 `if` 时的事实出发（may 分析），汇合后一律清空。
            let entry = facts.map.clone();
            let escaped = facts.escaped.clone();
            let mut t = FloatFacts {
                map: entry.clone(),
                escaped: escaped.clone(),
            };
            changed |= nonneg_walk_stmt(then_, &mut t);
            if let Some(e) = else_ {
                let mut f = FloatFacts {
                    map: entry,
                    escaped,
                };
                changed |= nonneg_walk_stmt(e, &mut f);
            }
            facts.clear();
            changed
        },
        Stmt::While { cond, body, .. } => {
            let mut changed = nonneg_fold_expr(cond, facts);
            let mut inner = FloatFacts {
                map: HashMap::new(),
                escaped: facts.escaped.clone(),
            };
            changed |= nonneg_walk_stmt(body, &mut inner);
            facts.clear();
            changed
        },
        Stmt::Do { body, cond, .. } => {
            let mut inner = FloatFacts {
                map: HashMap::new(),
                escaped: facts.escaped.clone(),
            };
            let mut changed = nonneg_walk_stmt(body, &mut inner);
            changed |= nonneg_fold_expr(cond, &inner);
            facts.clear();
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
            if let Some(i) = init {
                changed |= nonneg_walk_stmt(i, facts);
            }
            if let Some(c) = cond {
                changed |= nonneg_fold_expr(c, facts);
            }
            if let Some(st) = step {
                changed |= nonneg_fold_expr(st, facts);
            }
            let mut inner = FloatFacts {
                map: HashMap::new(),
                escaped: facts.escaped.clone(),
            };
            changed |= nonneg_walk_stmt(body, &mut inner);
            facts.clear();
            changed
        },
        Stmt::Block { b, .. } => nonneg_walk_block(&mut b.items, facts),
        Stmt::Label { stmt, .. } => {
            // 标号是 goto 的落点：从这里进来时的值不可知。
            facts.clear();
            nonneg_walk_stmt(stmt, facts)
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            let mut changed = nonneg_fold_expr(expr, facts);
            for it in prelude.iter_mut() {
                match it {
                    BlockItem::Stmt(s) => changed |= nonneg_walk_stmt(s, facts),
                    BlockItem::Decl(_) => facts.clear(),
                }
            }
            for c in cases.iter_mut() {
                if let Some(v) = &mut c.val {
                    changed |= nonneg_fold_expr(v, facts);
                }
                if let Some(v) = &mut c.range_end {
                    changed |= nonneg_fold_expr(v, facts);
                }
                let mut inner = FloatFacts {
                    map: HashMap::new(),
                    escaped: facts.escaped.clone(),
                };
                changed |= nonneg_walk_block(&mut c.body.items, &mut inner);
            }
            facts.clear();
            changed
        },
        Stmt::Invoke { call, .. } => nonneg_walk_stmt(call, facts),
        _ => {
            facts.clear();
            false
        },
    }
}

/// 对整模块做「`fabs` 非负」条件折叠；`true` = 有比较被折成 0。
fn fold_fabs_nonneg_compares(module: &mut Module) -> bool {
    let mut changed = false;
    for decl in &mut module.source_mut().decls {
        let Decl::Func(f) = decl else {
            continue;
        };
        let Some(body) = f.body.as_mut() else {
            continue;
        };
        let mut facts = FloatFacts::new();
        collect_addr_taken_block(body, &mut facts.escaped);
        changed |= nonneg_walk_block(&mut body.items, &mut facts);
    }
    changed
}
