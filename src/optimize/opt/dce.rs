#[cfg(debug_assertions)]
fn fwd_combined_stmt(s: &Stmt, st: &mut FwdCombinedState<'_>, mask: FwdScanMask, nested: bool) {
    match s {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            fwd_combined_expr(e, st, mask, nested)
        },
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => {},
        Stmt::If {
            cond, then_, else_, ..
        } => {
            fwd_combined_expr(cond, st, mask.expr(), nested);
            fwd_combined_stmt(then_, st, mask, nested);
            if let Some(else_) = else_ {
                fwd_combined_stmt(else_, st, mask, nested);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            fwd_combined_expr(cond, st, mask.expr(), nested);
            fwd_combined_stmt(body, st, mask, nested);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(init) = init {
                fwd_combined_stmt(init, st, mask.no_goto(), nested);
            }
            if let Some(cond) = cond {
                fwd_combined_expr(cond, st, mask.expr(), nested);
            }
            if let Some(step) = step {
                fwd_combined_expr(step, st, mask.expr(), nested);
            }
            fwd_combined_stmt(body, st, mask, nested);
        },
        Stmt::Block { b, .. } => fwd_combined_items(&b.items, st, mask, nested),
        Stmt::Goto { .. } => {
            if mask.goto {
                st.goto_hit = true;
            }
        },
        Stmt::GotoIndirect { expr, .. } => {
            if mask.goto {
                st.goto_hit = true;
            }
            let expr_mask = FwdScanMask {
                rt: false,
                storage: false,
                volatile: false,
                decl: false,
                ..mask.expr()
            };
            fwd_combined_expr(expr, st, expr_mask, nested);
        },
        Stmt::Label { stmt, .. } => {
            if mask.goto {
                st.goto_hit = true;
            }
            // `func_contains_rt_call` 没有 Label 臂：标号内的 returns_twice 调用它看不见。
            fwd_combined_stmt(stmt, st, mask.no_rt(), nested);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            fwd_combined_expr(expr, st, mask.expr(), nested);
            fwd_combined_items(prelude, st, mask, nested);
            for case in cases {
                fwd_combined_items(&case.body.items, st, mask, nested);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            if mask.goto {
                st.goto_hit = true;
            }
            let crate::ast::AsmGotoPayload {
                inputs, outputs, ..
            } = &**data;
            let expr_mask = FwdScanMask {
                rt: false,
                decl: false,
                volatile: false,
                ..mask.expr()
            };
            for e in inputs.iter().chain(outputs) {
                fwd_combined_expr(e, st, expr_mask, nested);
            }
        },
        Stmt::Invoke { call, .. } => {
            let expr_mask = FwdScanMask {
                decl: false,
                volatile: false,
                ..mask
            };
            fwd_combined_stmt(call, st, expr_mask, nested);
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            let expr_mask = FwdScanMask {
                decl: false,
                volatile: false,
                ..mask.expr()
            };
            fwd_combined_expr(object, st, expr_mask, nested);
            fwd_combined_expr(selector, st, expr_mask, nested);
        },
    }
}

#[cfg(debug_assertions)]
fn fwd_combined_expr(e: &Expr, st: &mut FwdCombinedState<'_>, mask: FwdScanMask, nested: bool) {
    // goto/标号在本 IR 里是**语句**变体，不存在“表达式里的 goto”。生产扫描
    // `block_mentions_goto_or_label` 也只沿语句树走，并且**不下降进语句表达式**：
    // C 语义下语句表达式里的 goto 只能在本语句表达式内跳转（不能跨出），因此不影响
    // 外层的直线位置轴，函数不必因此整函数放弃。
    // 所以一进表达式就关掉 goto 位：否则语句表达式里的 `goto`/标号会让融合收集器
    // 多报 `goto_hit`，与生产口径不一致（实测 35 个夹具在此分歧）。
    let mask = mask.no_goto();
    if mask.cleanup {
        if let Expr::StmtExpr { block, .. } = e {
            fwd_combined_cleanup_block(block, st);
        }
    }
    match e {
        Expr::Call { callee, args, .. } => {
            if mask.rt && callee_rt_name(callee).is_some_and(|name| st.rt_names.contains(&name)) {
                st.rt_hit = true;
            }
            // `expr_contains_rt_call` 只看 callee 的函数名，不下降进 callee 子树。
            fwd_combined_expr(callee, st, mask.no_rt(), nested);
            for arg in args {
                fwd_combined_expr(arg, st, mask, nested);
            }
        },
        Expr::Assign { l, r, .. } => {
            if mask.copy {
                if let Expr::Ident { name, .. } = l.as_ref() {
                    st.writes
                        .entry(name.name.to_string())
                        .or_default()
                        .push(r.as_ref().clone());
                }
            }
            fwd_combined_expr(l, st, mask, nested);
            fwd_combined_expr(r, st, mask, nested);
        },
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => {
            if mask.copy {
                if let Expr::Ident { name, .. } = x.as_ref() {
                    st.incdec.insert(name.name.to_string());
                }
            }
            fwd_combined_expr(x, st, mask, nested);
        },
        Expr::AddrOf { e: x, .. } => {
            if mask.copy {
                if let Some(name) = addr_base_name(x) {
                    st.addr_taken.insert(name.to_string());
                }
            }
            fwd_combined_expr(x, st, mask, nested);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for op in inputs.iter().chain(outputs.iter()) {
                if mask.copy {
                    collect_expr_idents(op, &mut st.asm_mentioned);
                }
                fwd_combined_expr(op, st, mask.no_rt(), nested);
            }
        },
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            fwd_combined_expr(l, st, mask, nested);
            fwd_combined_expr(r, st, mask, nested);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            fwd_combined_expr(cond, st, mask, nested);
            fwd_combined_expr(then_, st, mask, nested);
            fwd_combined_expr(else_, st, mask, nested);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. } => fwd_combined_expr(x, st, mask, nested),
        Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::VaArg { ap: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => fwd_combined_expr(x, st, mask.no_rt(), nested),
        Expr::StmtExpr { block, .. } => {
            fwd_combined_items(&block.items, st, mask, nested);
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            let index_mask = FwdScanMask {
                rt: false,
                volatile: false,
                ..mask
            };
            for idx in indices {
                fwd_combined_expr(idx, st, index_mask, nested);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for init in inits {
                match init {
                    InitItem::Expr(x) => fwd_combined_expr(x, st, mask, nested),
                    InitItem::Designated { designator, value } => {
                        let designator_mask = FwdScanMask {
                            rt: false,
                            volatile: false,
                            copy: false,
                            ..mask
                        };
                        fwd_combined_designator(designator, st, designator_mask, nested);
                        fwd_combined_expr(value, st, mask, nested);
                    },
                }
            }
        },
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

#[cfg(debug_assertions)]
fn fwd_combined_designator(
    d: &crate::ast::Designator,
    st: &mut FwdCombinedState<'_>,
    mask: FwdScanMask,
    nested: bool,
) {
    match d {
        crate::ast::Designator::Index(e) => fwd_combined_expr(e, st, mask, nested),
        crate::ast::Designator::Range(first, last) => {
            fwd_combined_expr(first, st, mask, nested);
            fwd_combined_expr(last, st, mask, nested);
        },
        crate::ast::Designator::Chain(parts) => {
            for part in parts {
                fwd_combined_designator(part, st, mask, nested);
            }
        },
        crate::ast::Designator::Field(_) => {},
    }
}

#[cfg(debug_assertions)]
fn fwd_combined_cleanup_block(b: &Block, st: &mut FwdCombinedState<'_>) {
    for item in &b.items {
        match item {
            BlockItem::Stmt(s) => fwd_combined_cleanup_stmt(s, st),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(cf) = &v.cleanup_fn {
                    st.cleanup_fns.insert(cf.clone());
                }
            },
            BlockItem::Decl(Decl::Func(inner)) => {
                if let Some(body) = &inner.body {
                    fwd_combined_cleanup_block(body, st);
                }
            },
            _ => {},
        }
    }
}

#[cfg(debug_assertions)]
fn fwd_combined_cleanup_stmt(s: &Stmt, st: &mut FwdCombinedState<'_>) {
    match s {
        Stmt::Block { b, .. } => fwd_combined_cleanup_block(b, st),
        Stmt::If { then_, else_, .. } => {
            fwd_combined_cleanup_stmt(then_, st);
            if let Some(e) = else_ {
                fwd_combined_cleanup_stmt(e, st);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => fwd_combined_cleanup_stmt(body, st),
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                fwd_combined_cleanup_stmt(i, st);
            }
            fwd_combined_cleanup_stmt(body, st);
        },
        Stmt::Label { stmt, .. } => fwd_combined_cleanup_stmt(stmt, st),
        Stmt::Invoke { call, .. } => fwd_combined_cleanup_stmt(call, st),
        Stmt::Switch { cases, prelude, .. } => {
            for it in prelude {
                match it {
                    BlockItem::Stmt(s) => fwd_combined_cleanup_stmt(s, st),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(cf) = &v.cleanup_fn {
                            st.cleanup_fns.insert(cf.clone());
                        }
                    },
                    _ => {},
                }
            }
            for case in cases {
                fwd_combined_cleanup_block(&case.body, st);
            }
        },
        _ => {},
    }
}

/// 直线内存转发（store → load）。
///
/// 现场理由：
///   * torture/pr2480：`ex1->a = 1; … if (ex1->a != 1)` —— 中间只隔了别的
///     成员的存储，基对象同一、成员地址互不重叠；
///   * ssa-fre-61 test1–3：`*p = 1; *q = 1; if (*p != 1)` —— p/q 可能别名，
///     但两边存的值相同，读 *p 拿到的仍是 1；`int tem = *p;` 再把 *p 记成 tem；
///   * 20040721-1：`if (i > 0) G = 3; else G = 3; if (G != 3)` —— 两条分支
///     写同一个常量，汇合点之后读 G 仍是 3。
///
/// 只在**直线**上成立：循环让事实在回边上失效，所以循环的条件与体一律不代、
/// 进出都清表；有 goto/标号的函数整个放弃（跳转可以绕过存储）。
fn forward_memory_values(module: &mut Module, strict_aliasing: bool) -> bool {
    // 子阶段计时：setup = 主循环之前的 TU 级准备（全局表、static 事实、别名集合）。
    let s_setup = crate::pass_probe::span("forward_memory_values#setup");
    let mut allocation_functions: HashSet<String> =
        ["malloc", "calloc", "__builtin_malloc", "__builtin_calloc"]
            .into_iter()
            .map(str::to_string)
            .collect();
    for decl in &module.source().decls {
        let Decl::Func(f) = decl else { continue };
        let names: Vec<String> = [
            Some(f.name.name.to_string()),
            f.alias_name.clone(),
            f.asm_label.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        if f.is_malloc {
            allocation_functions.extend(names);
        } else if f.body.is_some() || f.alias_name.is_some() || f.asm_label.is_some() {
            for name in names {
                allocation_functions.remove(&name);
            }
        }
    }
    let static_zero = static_zero_scalar_values(module.source());
    let rt_names: std::collections::HashSet<String> = KNOWN_RETURNS_TWICE
        .iter()
        .map(|name| (*name).to_string())
        .chain(module.source().decls.iter().filter_map(|decl| match decl {
            Decl::Func(f) if f.returns_twice => Some(f.name.name.to_string()),
            _ => None,
        }))
        .collect();
    // 文件级 `const int B = 42` 一类的初值在整个 TU 内不可改写，作为每个函数的
    // 起始事实；ssa-ccp-12 两次分支证出 a.a == 42 后仍需把它和 B 比较。
    //
    // 只收**整型标量**：事实值 `MemVal::Lit` 是整数位模式，`const_eval::eval`
    // 对浮点初值拿不到整数（返回 0），若照收不误，`static const double C = 0.542…`
    // 会被当成 0.0 代回读点（execute/cbrt.c 的 C/D/E/F/G 全被截成 0/1，cbrtl(27)
    // 算出 4.138 而不是 3）。
    //
    // 浮点常量单独走 `MemVal::Float`（它本来就带着 `FloatConst` 与声明类型，
    // 代回时生成 `Expr::Float`，不经过整数求值）。`execute/20030216-1.c` 的
    // `(int)one != 1`（`const double one = 1.0`）在 -O2 要求折掉，否则
    // `link_error` 活到链接期。
    let static_const_facts: Vec<(String, MemVal)> = module
        .source()
        .decls
        .iter()
        .filter_map(|decl| {
            let Decl::Var(v) = decl else { return None };
            if !v.quals.is_const() || v.is_extern || v.init.is_none() {
                return None;
            }
            let init = v.init.as_ref()?;
            let key = format!("#{}", v.name.name);
            if is_int_scalar_for_cprop(&v.ty) {
                let c = const_eval::eval(init).ok()?;
                return Some((key, MemVal::Lit(mv_convert(c, &v.ty), v.ty.clone())));
            }
            if matches!(&v.ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                let val = match init {
                    Expr::Float { c, .. } => c.coerce_to(&v.ty),
                    Expr::Int { v: n, .. } | Expr::Char { v: n, .. } => {
                        crate::ast::FloatConst::from_int(&v.ty, *n)
                    },
                    _ => return None,
                };
                return Some((key, MemVal::Float(val, v.ty.clone())));
            }
            None
        })
        .collect();
    let prog = module.source_mut();
    // 键是按名字建的：本地声明遮蔽全局时，同一个键会指到两个对象（块前读全局、
    // 块内读局部），所以先把模块级名字与 volatile 名字收出来。标量类型丢限定符，
    // volatile 只能从声明面收。
    let mut global_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut global_vol: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut global_types: HashMap<String, Type> = HashMap::new();
    let mut nondistinct_symbols = std::collections::HashSet::new();
    let mut global_asm = false;
    for decl in &prog.decls {
        match decl {
            Decl::Var(v) => {
                global_names.insert(v.name.name.to_string());
                global_types.insert(v.name.name.to_string(), v.ty.clone());
                if v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty) {
                    global_vol.insert(v.name.name.to_string());
                }
                if v.alias_name.is_some()
                    || v.copy_fn.is_some()
                    || v.asm_label.is_some()
                    || v.register_name.is_some()
                {
                    nondistinct_symbols.insert(v.name.name.to_string());
                    for target in [
                        v.alias_name.as_deref(),
                        v.copy_fn.as_deref(),
                        v.asm_label.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        nondistinct_symbols.insert(target.to_string());
                    }
                }
            },
            Decl::Func(f) => {
                for target in [f.alias_name.as_deref(), f.asm_label.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    nondistinct_symbols.insert(target.to_string());
                }
            },
            Decl::GlobalAsm { .. } => global_asm = true,
            _ => {},
        }
    }
    if global_asm {
        nondistinct_symbols.extend(global_names.iter().cloned());
    }
    // 每函数只**借走**共享的那两本（`mem::take` 是 O(1) 搬运），登记完再搬回来、摘掉本函数
    // 新加的名字。旧写法在每个函数体上 `global_types.clone()` —— 与
    // `implicit_builtins::rewrite` 同一形状的 O(函数数 × 全局数)：
    // `kernel/sched/fair.i -O1` 里这一格独占 4.67 s（`docs/design/alloc-arena-interning-plan.md` §8.12）。
    drop(s_setup);
    let mut shared_var_types = global_types.clone();
    let mut shared_volatile = global_vol.clone();
    // 基线集合整 TU 不变：一次 `Rc::new` 之后各函数只共享指针。
    let nondistinct_rc: std::rc::Rc<std::collections::HashSet<String>> =
        std::rc::Rc::new(nondistinct_symbols);
    let mut any = false;
    // `#func` = 整个每函数循环（含所有前置扫描）；`#fwd` 是其中真正改写的部分。
    let _s_func = crate::pass_probe::span("forward_memory_values#func");
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else { continue };
        let s_prep = crate::pass_probe::span("forward_memory_values#pf_params");
        let param_names: std::collections::HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
            .collect();
        // 逐趟子阶段计时（`DCC_PASS_STATS=1`）：八趟前置扫描各一行，
        // 用来决定「先融哪两趟」，而不是按代码顺序猜。
        let rt_hit = {
            let _s = crate::pass_probe::span("forward_memory_values#scan_rt");
            func_contains_rt_call(f, &rt_names)
        };
        if rt_hit {
            continue;
        }
        let Some(body) = &mut f.body else { continue };
        let goto_hit = {
            let _s = crate::pass_probe::span("forward_memory_values#scan_goto");
            block_mentions_goto_or_label(&body.items)
        };
        if goto_hit {
            continue;
        }
        let mut cleanup_fns = std::collections::HashSet::new();
        {
            let _s = crate::pass_probe::span("forward_memory_values#scan_cleanup");
            collect_cleanup_fn_names(body, &mut cleanup_fns);
        }
        if !cleanup_fns.is_empty() {
            continue;
        }
        let mut decl_counts: HashMap<String, usize> = HashMap::new();
        {
            let _s = crate::pass_probe::span("forward_memory_values#scan_decls");
            count_var_decls(&body.items, &mut decl_counts);
        }
        // 同名局部声明不止一处，或局部遮蔽了形参/全局：一个键两对象，整函数放弃。
        if decl_counts.values().any(|c| *c > 1)
            || decl_counts
                .keys()
                .any(|n| param_names.contains(n) || global_names.contains(n))
        {
            continue;
        }
        // debug-only 收集器需要函数改写前的两张共享表种子；release 里这行不存在。
        #[cfg(debug_assertions)]
        let fwd_scan_seed = (shared_var_types.clone(), shared_volatile.clone());
        let mut var_types = std::mem::take(&mut shared_var_types);
        let mut volatile_names = std::mem::take(&mut shared_volatile);
        for p in &f.params {
            if let Some(id) = &p.name {
                var_types.insert(id.name.to_string(), p.ty.clone());
                if p.quals.is_volatile() || crate::ast::type_has_volatile(&p.ty) {
                    volatile_names.insert(id.name.to_string());
                }
            }
        }
        // 本函数登记过的名字，用完逐个摘回去（数量 = 本函数局部名个数，与 TU 规模无关）。
        let local_names: Vec<String> = param_names
            .iter()
            .chain(decl_counts.keys())
            .cloned()
            .collect();
        drop(s_prep);
        let mut automatic_names = std::collections::HashSet::new();
        let mut static_symbols = std::collections::HashSet::new();
        let mut asm_mentioned: std::collections::HashSet<String> = std::collections::HashSet::new();
        // 只维护本函数的增量；基线集合共享（`nondistinct_rc`），不再每函数深拷。
        let mut function_nondistinct_extra: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        {
            let _s = crate::pass_probe::span("forward_memory_values#scan_storage");
            collect_fwd_local_storage(
                &body.items,
                &mut automatic_names,
                &mut asm_mentioned,
                &mut static_symbols,
                &mut function_nondistinct_extra,
                &mut var_types,
            );
        }
        if global_asm {
            #[cfg(debug_assertions)]
            function_nondistinct_extra.extend(static_symbols.iter().cloned());
            #[cfg(not(debug_assertions))]
            function_nondistinct_extra.extend(static_symbols);
        }
        {
            let _s = crate::pass_probe::span("forward_memory_values#scan_volatile");
            collect_fwd_volatile_locals(&body.items, &mut volatile_names);
        }
        let mut writes: HashMap<String, Vec<Expr>> = HashMap::new();
        let mut addr_taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut incdec: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let _s = crate::pass_probe::span("forward_memory_values#scan_copyfacts");
            scan_copy_facts_items(
                &body.items,
                &mut writes,
                &mut addr_taken,
                &mut asm_mentioned,
                &mut incdec,
            );
        }
        let pointer_targets = known_pointer_targets(&writes, &addr_taken, &asm_mentioned, &incdec);
        let (call_exposed, mut opaque_call) = {
            let _s = crate::pass_probe::span("forward_memory_values#scan_callx");
            analyze_call_exposure(body, &automatic_names, &pointer_targets)
        };
        let any_nested_func = {
            let _s = crate::pass_probe::span("forward_memory_values#scan_nested");
            crate::ast_dispatch::collect(body).any_nested_func
        };
        #[cfg(debug_assertions)]
        let opaque_call_before_nested = opaque_call;
        opaque_call |= any_nested_func;
        #[cfg(debug_assertions)]
        {
            // 生产路径已经走完八趟并过完所有 continue；这里只读比较一次，不写任何
            // 参与改写的容器。`writes` 里的 Expr 没有 PartialEq，转成等价的 Debug
            // 文本后逐字段比，保证第一个不相等的字段名能报出来。
            let separate = FwdSeparateFacts {
                rt_hit,
                goto_hit,
                cleanup_fns: cleanup_fns.clone(),
                decl_counts: decl_counts.clone(),
                param_names: param_names.clone(),
                var_types: var_types.clone(),
                volatile_names: volatile_names.clone(),
                automatic_names: automatic_names.clone(),
                static_symbols: static_symbols.clone(),
                asm_mentioned: asm_mentioned.clone(),
                nondistinct_extra: function_nondistinct_extra.clone(),
                writes: fwd_writes_view(&writes),
                addr_taken: addr_taken.clone(),
                incdec: incdec.clone(),
                pointer_targets: pointer_targets.clone(),
                call_exposed: call_exposed.clone(),
                opaque_call: opaque_call_before_nested,
                opaque_call_after_nested: opaque_call,
                any_nested_func,
            };
            let combined = collect_fwd_combined_facts(
                &f.params,
                body,
                &rt_names,
                &global_names,
                global_asm,
                &fwd_scan_seed.0,
                &fwd_scan_seed.1,
            );
            assert_fwd_scan_equivalent(f.name.name.as_ref(), &separate, &combined.separate_view());
        }
        let stable: std::collections::HashSet<String> = param_names
            .iter()
            .chain(decl_counts.keys())
            .filter(|n| {
                let decls = decl_counts.get(*n).copied().unwrap_or(0);
                let unambig = if param_names.contains(*n) {
                    decls == 0
                } else {
                    decls == 1
                };
                unambig
                    && (param_names.contains(*n) || automatic_names.contains(*n))
                    && !addr_taken.contains(*n)
                    && !asm_mentioned.contains(*n)
                    && !incdec.contains(*n)
                    && !volatile_names.contains(*n)
                    && writes.get(*n).is_none_or(|w| w.is_empty())
            })
            .cloned()
            .collect();
        let fresh_pointers = body
            .items
            .iter()
            .filter_map(|item| {
                let BlockItem::Decl(Decl::Var(v)) = item else {
                    return None;
                };
                let name = &v.name.name;
                (automatic_names.contains(name.as_str())
                    && v.init
                        .as_ref()
                        .is_some_and(|init| is_fresh_allocation_value(init, &allocation_functions))
                    && writes.get(name.as_str()).is_none_or(Vec::is_empty)
                    && var_types.get(name.as_str()).is_some_and(|ty| {
                        matches!(ty, Type::Ptr(_))
                            && pointer_origin_addr_space(ty) == Some(AddrSpace::None)
                    })
                    && !addr_taken.contains(name.as_str())
                    && !asm_mentioned.contains(name.as_str())
                    && !incdec.contains(name.as_str())
                    && !volatile_names.contains(name.as_str()))
                .then(|| name.to_string())
            })
            .collect();
        let ctx = FwdCtx {
            stable,
            decl_counts,
            param_names,
            volatile_names,
            addr_taken,
            asm_mentioned,
            automatic_names,
            pointer_targets,
            fresh_pointers,
            call_exposed,
            opaque_call,
            nondistinct_symbols: std::rc::Rc::clone(&nondistinct_rc),
            nondistinct_extra: function_nondistinct_extra,
            strict_aliasing,
            var_types,
        };
        let mut facts: HashMap<String, MemVal> = {
            let _s = crate::pass_probe::span("forward_memory_values#pf_facts_build");
            let mut m: HashMap<String, MemVal> = static_zero
                .iter()
                .map(|(name, ty)| (format!("#{name}"), MemVal::Lit(0, ty.clone())))
                .collect();
            m.extend(static_const_facts.iter().cloned());
            m
        };
        {
            let _s = crate::pass_probe::span("forward_memory_values#fwd");
            any |= fwd_items(&mut body.items, &mut facts, &ctx);
        }
        let FwdCtx {
            var_types,
            volatile_names,
            ..
        } = ctx;
        shared_var_types = var_types;
        shared_volatile = volatile_names;
        {
            let _s = crate::pass_probe::span("forward_memory_values#pf_unreg");
            for n in &local_names {
                if !global_types.contains_key(n) {
                    shared_var_types.remove(n);
                }
                if !global_vol.contains(n) {
                    shared_volatile.remove(n);
                }
            }
        }
    }
    any
}

#[derive(Clone, Copy)]
struct ReturnedPointerLoad {
    param: usize,
    n_params: usize,
}

type PointerOrigins = HashMap<String, String>;

fn pointer_origin_addr_space(ty: &Type) -> Option<AddrSpace> {
    match ty {
        Type::Ptr(q) | Type::Array(q, _) => Some(q.addr_space),
        _ => None,
    }
}

/// Tracks automatic-object addresses through pointer locals and exact `return *param` calls.
/// Calls stay in the AST; only comparisons whose operands are proven side-effect-free are folded.
fn fold_pointer_origin_comparisons(module: &mut Module) -> bool {
    let mut returned: HashMap<String, Option<ReturnedPointerLoad>> = HashMap::new();
    let mut global_names = HashSet::new();
    for decl in &module.source().decls {
        match decl {
            Decl::Var(v) => {
                global_names.insert(v.name.name.to_string());
            },
            Decl::Func(f) => {
                let summary = f
                    .body
                    .as_ref()
                    .and_then(|body| returned_pointer_load(f, body));
                let name = f.name.name.to_string();
                if returned.insert(name.to_string(), summary).is_some() {
                    returned.insert(name.to_string(), None);
                }
            },
            _ => {},
        }
    }
    let prog = module.source_mut();
    let mut changed = false;
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else { continue };
        let Some(body_ref) = f.body.as_ref() else {
            continue;
        };
        if crate::ast_dispatch::collect(body_ref).any_nested_func
            || block_mentions_goto_or_label(&body_ref.items)
        {
            continue;
        }
        let Some(automatic) =
            pointer_origin_automatic_objects(f, body_ref, &global_names, &returned)
        else {
            continue;
        };
        if automatic.is_empty() {
            continue;
        }
        let Some(body) = &mut f.body else { continue };
        let mut origins = PointerOrigins::new();
        changed |= pointer_origin_items(&mut body.items, &returned, &automatic, &mut origins);
    }
    changed
}

fn returned_pointer_load(f: &FuncDecl, body: &Block) -> Option<ReturnedPointerLoad> {
    if !matches!(f.ret_ty, Type::Ptr(_))
        || crate::ast::type_has_volatile(&f.ret_ty)
        || f.is_extern
        || f.is_weak
        || f.is_nested
        || f.is_variadic
        || f.is_old_style
        || f.is_naked
        || f.returns_twice
        || f.ifunc_resolver.is_some()
        || f.alias_name.is_some()
        || f.asm_label.is_some()
        || !f.target_clones.is_empty()
        || (f.is_inline && !f.is_static)
        || body.items.len() != 1
    {
        return None;
    }
    let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = &body.items[0] else {
        return None;
    };
    let mut returned = e;
    while let Expr::Cast { ty, e: inner, .. } = returned {
        if !matches!(ty, Type::Ptr(_))
            || pointer_origin_addr_space(ty) != pointer_origin_addr_space(&inner.ty())
        {
            return None;
        }
        returned = inner;
    }
    let Expr::Deref { e: inner, .. } = returned else {
        return None;
    };
    if pointer_origin_addr_space(&f.ret_ty) != pointer_origin_addr_space(&returned.ty()) {
        return None;
    }
    let mut inner = inner.as_ref();
    while let Expr::Cast { ty, e: cast, .. } = inner {
        if !matches!(ty, Type::Ptr(_))
            || pointer_origin_addr_space(ty) != pointer_origin_addr_space(&cast.ty())
        {
            return None;
        }
        inner = cast;
    }
    let Expr::Ident { name, .. } = inner else {
        return None;
    };
    let param = f.params.iter().position(|p| {
        p.name
            .as_ref()
            .is_some_and(|candidate| candidate.name == name.name)
    })?;
    if crate::ast::type_has_volatile(&f.params[param].ty)
        || pointer_origin_addr_space(&inner.ty()) != pointer_origin_addr_space(&f.params[param].ty)
    {
        return None;
    }
    Some(ReturnedPointerLoad {
        param,
        n_params: f.params.len(),
    })
}

fn pointer_origin_automatic_objects(
    f: &FuncDecl,
    body: &Block,
    global_names: &HashSet<String>,
    returned: &HashMap<String, Option<ReturnedPointerLoad>>,
) -> Option<HashSet<String>> {
    let mut param_names = HashSet::new();
    let mut automatic = HashSet::new();
    for p in &f.params {
        let Some(name) = &p.name else { continue };
        param_names.insert(name.name.to_string());
        if p.vla_dim.is_none()
            && p.ty.size() != 0
            && !p.quals.is_volatile()
            && !crate::ast::type_has_volatile(&p.ty)
            && !p.ty.has_vla()
        {
            automatic.insert(name.name.to_string());
        }
    }
    let mut counts = HashMap::new();
    count_var_decls(&body.items, &mut counts);
    if counts.values().any(|count| *count > 1)
        || counts.keys().any(|name| {
            param_names.contains(name) || global_names.contains(name) || returned.contains_key(name)
        })
        || param_names
            .iter()
            .any(|name| returned.contains_key(name.as_str()))
    {
        return None;
    }
    collect_pointer_origin_automatic_objects(&body.items, &mut automatic);
    Some(automatic)
}

fn collect_pointer_origin_automatic_objects(items: &[BlockItem], automatic: &mut HashSet<String>) {
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if !v.is_static
                    && !v.is_extern
                    && !v.is_thread_local
                    && v.ty.size() != 0
                    && !v.ty.has_vla()
                    && !v.quals.is_volatile()
                    && !crate::ast::type_has_volatile(&v.ty)
                    && v.cleanup_fn.is_none()
                    && v.register_name.is_none()
                    && v.asm_label.is_none()
                    && v.alias_name.is_none()
                    && v.copy_fn.is_none()
                    && v.section.is_none()
                    && !v.addr_space.is_segment()
                {
                    automatic.insert(v.name.name.to_string());
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &f.body {
                    collect_pointer_origin_automatic_objects(&body.items, automatic);
                }
            },
            BlockItem::Stmt(stmt) => collect_pointer_origin_automatic_stmt(stmt, automatic),
            _ => {},
        }
    }
}

fn collect_pointer_origin_automatic_stmt(stmt: &Stmt, automatic: &mut HashSet<String>) {
    match stmt {
        Stmt::Block { b, .. } => collect_pointer_origin_automatic_objects(&b.items, automatic),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_pointer_origin_automatic_expr(e, automatic)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_pointer_origin_automatic_expr(cond, automatic);
            collect_pointer_origin_automatic_stmt(then_, automatic);
            if let Some(else_) = else_ {
                collect_pointer_origin_automatic_stmt(else_, automatic);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            collect_pointer_origin_automatic_expr(cond, automatic);
            collect_pointer_origin_automatic_stmt(body, automatic);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(init) = init {
                collect_pointer_origin_automatic_stmt(init, automatic);
            }
            if let Some(cond) = cond {
                collect_pointer_origin_automatic_expr(cond, automatic);
            }
            if let Some(step) = step {
                collect_pointer_origin_automatic_expr(step, automatic);
            }
            collect_pointer_origin_automatic_stmt(body, automatic);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_pointer_origin_automatic_expr(expr, automatic);
            collect_pointer_origin_automatic_objects(prelude, automatic);
            for case in cases {
                collect_pointer_origin_automatic_objects(&case.body.items, automatic);
            }
        },
        Stmt::Label { stmt, .. } => collect_pointer_origin_automatic_stmt(stmt, automatic),
        _ => {},
    }
}

fn collect_pointer_origin_automatic_expr(e: &Expr, automatic: &mut HashSet<String>) {
    if let Expr::StmtExpr { block, .. } = e {
        collect_pointer_origin_automatic_objects(&block.items, automatic);
    }
}

fn pointer_origin_items(
    items: &mut [BlockItem],
    returned: &HashMap<String, Option<ReturnedPointerLoad>>,
    automatic: &HashSet<String>,
    origins: &mut PointerOrigins,
) -> bool {
    let mut changed = false;
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    if crate::semantics::dropping_value_is_safe(init) {
                        changed |= fold_pointer_origin_expr(init, origins, automatic);
                    }
                }
                let track = matches!(v.ty, Type::Ptr(_))
                    && pointer_origin_addr_space(&v.ty) == Some(AddrSpace::None)
                    && automatic.contains(v.name.name.as_str())
                    && !crate::ast::type_has_volatile(&v.ty);
                let origin = track
                    .then(|| {
                        v.init.as_ref().and_then(|init| {
                            pointer_origin_value(init, origins, returned, automatic)
                        })
                    })
                    .flatten();
                if v.init.as_ref().is_some_and(expr_side_effects) && origin.is_none() {
                    origins.clear();
                }
                if let Some(origin) = origin {
                    origins.insert(v.name.name.to_string(), origin);
                } else {
                    origins.remove(v.name.name.as_str());
                }
            },
            BlockItem::Stmt(stmt) => {
                changed |= pointer_origin_stmt(stmt, returned, automatic, origins)
            },
            _ => {},
        }
    }
    changed
}

fn pointer_origin_stmt(
    stmt: &mut Stmt,
    returned: &HashMap<String, Option<ReturnedPointerLoad>>,
    automatic: &HashSet<String>,
    origins: &mut PointerOrigins,
) -> bool {
    match stmt {
        Stmt::Expr { e, .. } => {
            let Expr::Assign { l, r, .. } = e else {
                if crate::semantics::dropping_value_is_safe(e) {
                    return fold_pointer_origin_expr(e, origins, automatic);
                }
                origins.clear();
                return false;
            };
            let Expr::Ident { name, ty, .. } = l.as_ref() else {
                origins.clear();
                return false;
            };
            if crate::semantics::dropping_value_is_safe(r) {
                let changed = fold_pointer_origin_expr(r, origins, automatic);
                let track = matches!(ty, Type::Ptr(_))
                    && pointer_origin_addr_space(ty) == Some(AddrSpace::None)
                    && automatic.contains(name.name.as_str())
                    && !crate::ast::type_has_volatile(ty);
                let origin = track
                    .then(|| pointer_origin_value(r, origins, returned, automatic))
                    .flatten();
                if let Some(origin) = origin {
                    origins.insert(name.name.to_string(), origin);
                } else {
                    origins.remove(name.name.as_str());
                }
                return changed;
            }
            let track = matches!(ty, Type::Ptr(_))
                && pointer_origin_addr_space(ty) == Some(AddrSpace::None)
                && automatic.contains(name.name.as_str())
                && !crate::ast::type_has_volatile(ty);
            let origin = track
                .then(|| pointer_origin_value(r, origins, returned, automatic))
                .flatten();
            if origin.is_none() {
                origins.clear();
            }
            if let Some(origin) = origin {
                origins.insert(name.name.to_string(), origin);
            } else {
                origins.remove(name.name.as_str());
            }
            false
        },
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                if crate::semantics::dropping_value_is_safe(e) {
                    return fold_pointer_origin_expr(e, origins, automatic);
                }
            }
            origins.clear();
            false
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut changed = false;
            if crate::semantics::dropping_value_is_safe(cond) {
                changed |= fold_pointer_origin_expr(cond, origins, automatic);
            }
            origins.clear();
            changed |= pointer_origin_stmt(then_, returned, automatic, &mut PointerOrigins::new());
            if let Some(else_) = else_ {
                changed |=
                    pointer_origin_stmt(else_, returned, automatic, &mut PointerOrigins::new());
            }
            changed
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            origins.clear();
            let mut changed = false;
            if crate::semantics::dropping_value_is_safe(cond) {
                changed |= fold_pointer_origin_expr(cond, origins, automatic);
            }
            changed | pointer_origin_stmt(body, returned, automatic, &mut PointerOrigins::new())
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut changed = false;
            if let Some(init) = init {
                changed |= pointer_origin_stmt(init, returned, automatic, origins);
            }
            origins.clear();
            if let Some(cond) = cond {
                if crate::semantics::dropping_value_is_safe(cond) {
                    changed |= fold_pointer_origin_expr(cond, origins, automatic);
                }
            }
            if let Some(step) = step {
                if crate::semantics::dropping_value_is_safe(step) {
                    changed |= fold_pointer_origin_expr(step, origins, automatic);
                }
            }
            changed | pointer_origin_stmt(body, returned, automatic, &mut PointerOrigins::new())
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            let mut changed = false;
            if crate::semantics::dropping_value_is_safe(expr) {
                changed |= fold_pointer_origin_expr(expr, origins, automatic);
            }
            origins.clear();
            let mut prelude_origins = PointerOrigins::new();
            changed |= pointer_origin_items(prelude, returned, automatic, &mut prelude_origins);
            for case in cases {
                changed |= pointer_origin_items(
                    &mut case.body.items,
                    returned,
                    automatic,
                    &mut prelude_origins.clone(),
                );
            }
            changed
        },
        Stmt::Block { b, .. } => {
            let changed = pointer_origin_items(&mut b.items, returned, automatic, origins);
            origins.clear();
            changed
        },
        Stmt::Label { stmt, .. } => {
            pointer_origin_stmt(stmt, returned, automatic, &mut PointerOrigins::new())
        },
        _ => {
            origins.clear();
            false
        },
    }
}

fn pointer_origin_value(
    e: &Expr,
    origins: &PointerOrigins,
    returned: &HashMap<String, Option<ReturnedPointerLoad>>,
    automatic: &HashSet<String>,
) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => origins.get(name.name.as_str()).cloned(),
        Expr::AddrOf { e: inner, .. } => match inner.as_ref() {
            Expr::Ident { name, .. } if automatic.contains(name.name.as_str()) => {
                Some(name.name.to_string())
            },
            Expr::Deref { e: pointer, .. } => {
                pointer_origin_value(pointer, origins, returned, automatic)
            },
            _ => None,
        },
        Expr::Cast { ty, e: inner, .. }
            if matches!(ty, Type::Ptr(_))
                && matches!(inner.ty(), Type::Ptr(_) | Type::Array(..))
                && pointer_origin_addr_space(ty) == pointer_origin_addr_space(&inner.ty()) =>
        {
            pointer_origin_value(inner, origins, returned, automatic)
        },
        Expr::Deref { e: inner, .. } => {
            let slot = pointer_origin_value(inner, origins, returned, automatic)?;
            origins.get(&slot).cloned()
        },
        Expr::Comma { l, r, .. } if crate::semantics::dropping_value_is_safe(l) => {
            pointer_origin_value(r, origins, returned, automatic)
        },
        Expr::Call { callee, args, .. } => {
            let Expr::Ident { name, .. } = callee.as_ref() else {
                return None;
            };
            let summary = returned.get(name.name.as_str())?.as_ref()?;
            if args.len() != summary.n_params
                || !args.iter().all(crate::semantics::dropping_value_is_safe)
            {
                return None;
            }
            let slot = pointer_origin_value(&args[summary.param], origins, returned, automatic)?;
            origins.get(&slot).cloned()
        },
        _ => None,
    }
}

fn fold_pointer_origin_expr(
    e: &mut Expr,
    origins: &PointerOrigins,
    automatic: &HashSet<String>,
) -> bool {
    if let Expr::Binop { op, l, r, ty, span } = e {
        if matches!(op, BinOp::EqEq | BinOp::Ne)
            && crate::semantics::dropping_value_is_safe(l)
            && crate::semantics::dropping_value_is_safe(r)
        {
            let left = pointer_origin_value(l, origins, &HashMap::new(), automatic);
            let right = pointer_origin_value(r, origins, &HashMap::new(), automatic);
            if let (Some(left), Some(right)) = (left, right) {
                let equal = left == right;
                let value = match op {
                    BinOp::EqEq => equal,
                    BinOp::Ne => !equal,
                    _ => unreachable!(),
                };
                let ty = ty.clone();
                let span = span.clone();
                *e = Expr::Int {
                    v: i128::from(value),
                    span,
                    ty,
                };
                return true;
            }
        }
    }
    match e {
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            let changed = fold_pointer_origin_expr(l, origins, automatic);
            changed | fold_pointer_origin_expr(r, origins, automatic)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let changed = fold_pointer_origin_expr(cond, origins, automatic);
            changed
                | fold_pointer_origin_expr(then_, origins, automatic)
                | fold_pointer_origin_expr(else_, origins, automatic)
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::AddrOf { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Member { expr: inner, .. } => fold_pointer_origin_expr(inner, origins, automatic),
        Expr::Index { arr, idx, .. } => {
            let changed = fold_pointer_origin_expr(arr, origins, automatic);
            changed | fold_pointer_origin_expr(idx, origins, automatic)
        },
        _ => false,
    }
}

fn collect_fwd_local_storage(
    list: &[BlockItem],
    automatic_names: &mut std::collections::HashSet<String>,
    asm_mentioned: &mut std::collections::HashSet<String>,
    static_symbols: &mut std::collections::HashSet<String>,
    nondistinct_symbols: &mut std::collections::HashSet<String>,
    var_types: &mut HashMap<String, Type>,
) {
    fn items(
        list: &[BlockItem],
        automatic_names: &mut std::collections::HashSet<String>,
        asm_mentioned: &mut std::collections::HashSet<String>,
        static_symbols: &mut std::collections::HashSet<String>,
        nondistinct_symbols: &mut std::collections::HashSet<String>,
        var_types: &mut HashMap<String, Type>,
    ) {
        for item in list {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    var_types.insert(v.name.name.to_string(), v.ty.clone());
                    let has_static_storage = v.is_static || v.is_extern || v.is_thread_local;
                    if has_static_storage {
                        static_symbols.insert(v.name.name.to_string());
                    } else {
                        automatic_names.insert(v.name.name.to_string());
                    }
                    if v.alias_name.is_some()
                        || v.copy_fn.is_some()
                        || v.asm_label.is_some()
                        || v.register_name.is_some()
                    {
                        asm_mentioned.insert(v.name.name.to_string());
                        if has_static_storage {
                            nondistinct_symbols.insert(v.name.name.to_string());
                            for target in [
                                v.alias_name.as_deref(),
                                v.copy_fn.as_deref(),
                                v.asm_label.as_deref(),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                nondistinct_symbols.insert(target.to_string());
                            }
                        }
                    }
                    if let Some(init) = &v.init {
                        expr(
                            init,
                            automatic_names,
                            asm_mentioned,
                            static_symbols,
                            nondistinct_symbols,
                            var_types,
                        );
                    }
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    if let Some(body) = &f.body {
                        items(
                            &body.items,
                            automatic_names,
                            asm_mentioned,
                            static_symbols,
                            nondistinct_symbols,
                            var_types,
                        );
                    }
                },
                BlockItem::Stmt(s) => stmt(
                    s,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                ),
                _ => {},
            }
        }
    }

    fn stmt(
        s: &Stmt,
        automatic_names: &mut std::collections::HashSet<String>,
        asm_mentioned: &mut std::collections::HashSet<String>,
        static_symbols: &mut std::collections::HashSet<String>,
        nondistinct_symbols: &mut std::collections::HashSet<String>,
        var_types: &mut HashMap<String, Type>,
    ) {
        match s {
            Stmt::Block { b, .. } => items(
                &b.items,
                automatic_names,
                asm_mentioned,
                static_symbols,
                nondistinct_symbols,
                var_types,
            ),
            Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => expr(
                e,
                automatic_names,
                asm_mentioned,
                static_symbols,
                nondistinct_symbols,
                var_types,
            ),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                expr(
                    cond,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
                stmt(
                    then_,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
                if let Some(else_) = else_ {
                    stmt(
                        else_,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
                expr(
                    cond,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
                stmt(
                    body,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(init) = init {
                    stmt(
                        init,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
                if let Some(step) = step {
                    expr(
                        step,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
                if let Some(cond) = cond {
                    expr(
                        cond,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
                stmt(
                    body,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
            },
            Stmt::Switch {
                expr: value,
                prelude,
                cases,
                ..
            } => {
                expr(
                    value,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
                items(
                    prelude,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
                for case in cases {
                    items(
                        &case.body.items,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
            },
            Stmt::Label { stmt: inner, .. } | Stmt::Invoke { call: inner, .. } => stmt(
                inner,
                automatic_names,
                asm_mentioned,
                static_symbols,
                nondistinct_symbols,
                var_types,
            ),
            Stmt::AsmGoto { data, .. } => {
                let crate::ast::AsmGotoPayload {
                    inputs, outputs, ..
                } = &**data;
                for e in inputs.iter().chain(outputs) {
                    expr(
                        e,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
            },
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                for e in [object, selector] {
                    expr(
                        e,
                        automatic_names,
                        asm_mentioned,
                        static_symbols,
                        nondistinct_symbols,
                        var_types,
                    );
                }
            },
            _ => {},
        }
    }

    fn expr(
        e: &Expr,
        automatic_names: &mut std::collections::HashSet<String>,
        asm_mentioned: &mut std::collections::HashSet<String>,
        static_symbols: &mut std::collections::HashSet<String>,
        nondistinct_symbols: &mut std::collections::HashSet<String>,
        var_types: &mut HashMap<String, Type>,
    ) {
        walk_expr_ref(e, &mut |node| {
            if let Expr::StmtExpr { block, .. } = node {
                items(
                    &block.items,
                    automatic_names,
                    asm_mentioned,
                    static_symbols,
                    nondistinct_symbols,
                    var_types,
                );
            }
        });
    }

    items(
        list,
        automatic_names,
        asm_mentioned,
        static_symbols,
        nondistinct_symbols,
        var_types,
    );
}

/// 收本地声明里的 volatile 名（含 `volatile int *p` 这种链上限定的）。
fn collect_fwd_volatile_locals(items: &[BlockItem], out: &mut std::collections::HashSet<String>) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty) {
                    out.insert(v.name.name.to_string());
                }
                if let Some(e) = &v.init {
                    collect_fwd_volatile_locals_expr(e, out);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &f.body {
                    collect_fwd_volatile_locals(&b.items, out);
                }
            },
            BlockItem::Stmt(s) => collect_fwd_volatile_locals_stmt(s, out),
            _ => {},
        }
    }
}

fn collect_fwd_volatile_locals_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Block { b, .. } => collect_fwd_volatile_locals(&b.items, out),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_fwd_volatile_locals_expr(e, out)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_fwd_volatile_locals_expr(cond, out);
            collect_fwd_volatile_locals_stmt(then_, out);
            if let Some(el) = else_ {
                collect_fwd_volatile_locals_stmt(el, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_fwd_volatile_locals_expr(cond, out);
            collect_fwd_volatile_locals_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_fwd_volatile_locals_stmt(i, out);
            }
            if let Some(c) = cond {
                collect_fwd_volatile_locals_expr(c, out);
            }
            if let Some(st) = step {
                collect_fwd_volatile_locals_expr(st, out);
            }
            collect_fwd_volatile_locals_stmt(body, out);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_fwd_volatile_locals_expr(expr, out);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_fwd_volatile_locals_stmt(st, out);
                }
            }
            for c in cases {
                collect_fwd_volatile_locals(&c.body.items, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_fwd_volatile_locals_stmt(stmt, out),
        _ => {},
    }
}

fn collect_fwd_volatile_locals_expr(e: &Expr, out: &mut std::collections::HashSet<String>) {
    match e {
        Expr::StmtExpr { block, .. } => collect_fwd_volatile_locals(&block.items, out),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_fwd_volatile_locals_expr(l, out);
            collect_fwd_volatile_locals_expr(r, out);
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
        | Expr::VaArg { ap: x, .. } => collect_fwd_volatile_locals_expr(x, out),
        Expr::Call { callee, args, .. } => {
            collect_fwd_volatile_locals_expr(callee, out);
            for a in args {
                collect_fwd_volatile_locals_expr(a, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_fwd_volatile_locals_expr(cond, out);
            collect_fwd_volatile_locals_expr(then_, out);
            collect_fwd_volatile_locals_expr(else_, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_fwd_volatile_locals_expr(arr, out);
            collect_fwd_volatile_locals_expr(idx, out);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for op in inputs.iter().chain(outputs.iter()) {
                collect_fwd_volatile_locals_expr(op, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => collect_fwd_volatile_locals_expr(x, out),
                    InitItem::Designated { value, .. } => {
                        collect_fwd_volatile_locals_expr(value, out)
                    },
                }
            }
        },
        _ => {},
    }
}

/// 函数体里出现 `goto`/标号/`asm goto` 就整函数放弃复制传播（跳转可以绕过
/// 唯一那次写）。`switch` 的 `case` 标号不算。
fn block_mentions_goto_or_label(list: &[BlockItem]) -> bool {
    fn stmt(s: &Stmt) -> bool {
        match s {
            Stmt::Goto { .. }
            | Stmt::GotoIndirect { .. }
            | Stmt::Label { .. }
            | Stmt::AsmGoto { .. } => true,
            Stmt::If { then_, else_, .. } => stmt(then_) || else_.as_ref().is_some_and(|e| stmt(e)),
            Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt(body),
            Stmt::For { body, .. } => stmt(body),
            Stmt::Block { b, .. } => items(&b.items),
            Stmt::Switch { prelude, cases, .. } => {
                items(prelude) || cases.iter().any(|c| items(&c.body.items))
            },
            _ => false,
        }
    }
    fn items(list: &[BlockItem]) -> bool {
        list.iter().any(|it| match it {
            BlockItem::Stmt(s) => stmt(s),
            BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().is_some_and(|b| items(&b.items)),
            _ => false,
        })
    }
    items(list)
}

/// 扫描函数体里的写事实：谁会改、谁被取址、谁进了 asm、谁被 ++/--。
pub(crate) fn scan_copy_facts_items(
    items: &[BlockItem],
    writes: &mut HashMap<String, Vec<Expr>>,
    addr_taken: &mut std::collections::HashSet<String>,
    asm_mentioned: &mut std::collections::HashSet<String>,
    incdec: &mut std::collections::HashSet<String>,
) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    scan_copy_facts_expr(e, writes, addr_taken, asm_mentioned, incdec);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &f.body {
                    scan_copy_facts_items(&b.items, writes, addr_taken, asm_mentioned, incdec);
                }
            },
            BlockItem::Stmt(s) => {
                scan_copy_facts_stmt(s, writes, addr_taken, asm_mentioned, incdec)
            },
            _ => {},
        }
    }
}

fn scan_copy_facts_stmt(
    s: &Stmt,
    writes: &mut HashMap<String, Vec<Expr>>,
    addr_taken: &mut std::collections::HashSet<String>,
    asm_mentioned: &mut std::collections::HashSet<String>,
    incdec: &mut std::collections::HashSet<String>,
) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            scan_copy_facts_expr(e, writes, addr_taken, asm_mentioned, incdec)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            scan_copy_facts_expr(cond, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_stmt(then_, writes, addr_taken, asm_mentioned, incdec);
            if let Some(el) = else_ {
                scan_copy_facts_stmt(el, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            scan_copy_facts_expr(cond, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_stmt(body, writes, addr_taken, asm_mentioned, incdec);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                scan_copy_facts_stmt(i, writes, addr_taken, asm_mentioned, incdec);
            }
            if let Some(c) = cond {
                scan_copy_facts_expr(c, writes, addr_taken, asm_mentioned, incdec);
            }
            if let Some(st) = step {
                scan_copy_facts_expr(st, writes, addr_taken, asm_mentioned, incdec);
            }
            scan_copy_facts_stmt(body, writes, addr_taken, asm_mentioned, incdec);
        },
        Stmt::Block { b, .. } => {
            scan_copy_facts_items(&b.items, writes, addr_taken, asm_mentioned, incdec)
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            scan_copy_facts_expr(expr, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_items(prelude, writes, addr_taken, asm_mentioned, incdec);
            for c in cases {
                scan_copy_facts_items(&c.body.items, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Stmt::GotoIndirect { expr, .. } => {
            scan_copy_facts_expr(expr, writes, addr_taken, asm_mentioned, incdec)
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                inputs, outputs, ..
            } = &**data;
            for e in inputs.iter().chain(outputs.iter()) {
                scan_copy_facts_expr(e, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Stmt::Label { stmt, .. } => {
            scan_copy_facts_stmt(stmt, writes, addr_taken, asm_mentioned, incdec)
        },
        Stmt::Invoke { call, .. } => {
            scan_copy_facts_stmt(call, writes, addr_taken, asm_mentioned, incdec)
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            scan_copy_facts_expr(object, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(selector, writes, addr_taken, asm_mentioned, incdec);
        },
        _ => {},
    }
}

fn scan_copy_facts_expr(
    e: &Expr,
    writes: &mut HashMap<String, Vec<Expr>>,
    addr_taken: &mut std::collections::HashSet<String>,
    asm_mentioned: &mut std::collections::HashSet<String>,
    incdec: &mut std::collections::HashSet<String>,
) {
    match e {
        // 简单赋值与已展开的复合赋值都落在 `Assign` 上；写目标只有裸 `Ident` 才算改这个变量
        // （`*p`/`s.f`/`a[i]` 改的是内存，不动名字本身）。
        Expr::Assign { l, r, .. } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                writes
                    .entry(name.name.to_string())
                    .or_default()
                    .push(r.as_ref().clone());
            }
            scan_copy_facts_expr(l, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(r, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => {
            if let Expr::Ident { name, .. } = x.as_ref() {
                incdec.insert(name.name.to_string());
            }
            scan_copy_facts_expr(x, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::AddrOf { e: x, .. } => {
            if let Some(name) = addr_base_name(x) {
                addr_taken.insert(name.to_string());
            }
            scan_copy_facts_expr(x, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for op in inputs.iter().chain(outputs.iter()) {
                collect_expr_idents(op, asm_mentioned);
                scan_copy_facts_expr(op, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            scan_copy_facts_expr(l, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(r, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => {
            scan_copy_facts_expr(x, writes, addr_taken, asm_mentioned, incdec)
        },
        Expr::Call { callee, args, .. } => {
            scan_copy_facts_expr(callee, writes, addr_taken, asm_mentioned, incdec);
            for a in args {
                scan_copy_facts_expr(a, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            scan_copy_facts_expr(cond, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(then_, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(else_, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::Index { arr, idx, .. } => {
            scan_copy_facts_expr(arr, writes, addr_taken, asm_mentioned, incdec);
            scan_copy_facts_expr(idx, writes, addr_taken, asm_mentioned, incdec);
        },
        Expr::StmtExpr { block, .. } => {
            scan_copy_facts_items(&block.items, writes, addr_taken, asm_mentioned, incdec)
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for idx in indices {
                scan_copy_facts_expr(idx, writes, addr_taken, asm_mentioned, incdec);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => {
                        scan_copy_facts_expr(x, writes, addr_taken, asm_mentioned, incdec)
                    },
                    InitItem::Designated { value, .. } => {
                        scan_copy_facts_expr(value, writes, addr_taken, asm_mentioned, incdec)
                    },
                }
            }
        },
        _ => {},
    }
}

/// `&e` 的基对象名：`&x`/`&x.f`/`&x[i]` 都算取到了 `x` 的地址。
fn addr_base_name(e: &Expr) -> Option<&str> {
    match e {
        Expr::Ident { name, .. } => Some(&name.name),
        Expr::Index { arr, .. } => addr_base_name(arr),
        Expr::Member {
            expr,
            is_arrow: false,
            ..
        } => addr_base_name(expr),
        _ => None,
    }
}

fn collect_expr_idents(e: &Expr, out: &mut std::collections::HashSet<String>) {
    match e {
        Expr::Ident { name, .. } => {
            out.insert(name.name.to_string());
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_expr_idents(l, out);
            collect_expr_idents(r, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => collect_expr_idents(x, out),
        Expr::Call { callee, args, .. } => {
            collect_expr_idents(callee, out);
            for a in args {
                collect_expr_idents(a, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_expr_idents(cond, out);
            collect_expr_idents(then_, out);
            collect_expr_idents(else_, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_expr_idents(arr, out);
            collect_expr_idents(idx, out);
        },
        Expr::StmtExpr { block, .. } => {
            for it in &block.items {
                if let BlockItem::Stmt(s) = it {
                    collect_stmt_idents(s, out);
                }
            }
        },
        _ => {},
    }
}

fn collect_stmt_idents(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => collect_expr_idents(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_expr_idents(cond, out);
            collect_stmt_idents(then_, out);
            if let Some(el) = else_ {
                collect_stmt_idents(el, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_expr_idents(cond, out);
            collect_stmt_idents(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_stmt_idents(i, out);
            }
            if let Some(c) = cond {
                collect_expr_idents(c, out);
            }
            if let Some(st) = step {
                collect_expr_idents(st, out);
            }
            collect_stmt_idents(body, out);
        },
        Stmt::Block { b, .. } => {
            for it in &b.items {
                if let BlockItem::Stmt(st) = it {
                    collect_stmt_idents(st, out);
                }
            }
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_expr_idents(expr, out);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_stmt_idents(st, out);
                }
            }
            for c in cases {
                for it in &c.body.items {
                    if let BlockItem::Stmt(st) = it {
                        collect_stmt_idents(st, out);
                    }
                }
            }
        },
        Stmt::Label { stmt, .. } => collect_stmt_idents(stmt, out),
        _ => {},
    }
}

fn propagate_one_func(body: &mut Block, param_names: &std::collections::HashSet<String>) -> bool {
    let trace = std::env::var_os("DCC_CPROP_TRACE").is_some();
    let t_all = std::time::Instant::now();
    // 只声明一次的名单（包含嵌套块里的声明，用来拒绝遮蔽）
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    count_var_decls(&body.items, &mut decl_counts);
    let mut t_mark = t_all.elapsed().as_millis();
    // 候选：初值是整字面量的局部。顶层与嵌套块都收 —— 内联展开后的形参临时量就坐在
    // 嵌套块里（`UInt __inl2439$_idx = 514;` 后面紧跟读它的 `if`），只认顶层的话
    // BUILD_BUG_ON 的条件永远折不动，`__compiletime_assert_N` 的调用就留在产物里。
    let mut cands: HashMap<String, Expr> = HashMap::new();
    collect_cprop_candidates(&body.items, &decl_counts, param_names, true, true, &mut cands);
    if trace {
        let mut names: Vec<&String> = cands.keys().collect();
        names.sort();
        eprintln!(
            "[cprop] decls={}ms cands={}ms rss={}KB 收到候选 {names:?}",
            t_mark,
            t_all.elapsed().as_millis() - t_mark,
            memdbg_rss_kb()
        );
        t_mark = t_all.elapsed().as_millis();
    }
    // 函数级候选为空**不等于**没活干：块内 `const` 局部走另一张表
    // （[`block_const_local_cands`]，KUnit 断言宏那一族同名重复声明根本进不了函数级
    // 候选表）。那张表不需危险集判据 —— `const` 对象语言层面就不可写。
    if !cands.is_empty() {
        let mut const_objs: std::collections::HashSet<String> = std::collections::HashSet::new();
        collect_const_decl_names(&body.items, &mut const_objs);
        let consts: HashMap<String, (i128, bool)> = cands
            .iter()
            .filter_map(|(n, e)| match e {
                // 第二元：这个对象的声明带 `const` —— 取地址不使它失效，判据见
                // [`collect_cprop_disq_expr`] 的取地址臂。
                Expr::Int { v, .. } => Some((n.clone(), (*v, const_objs.contains(n)))),
                _ => None,
            })
            .collect();
        // 筛掉候选的事实：取址、asm 操作数里的名字、++/-- 目标，以及「赋了不同的常量」
        let mut bad: std::collections::HashSet<String> = std::collections::HashSet::new();
        collect_cprop_disqualifiers(&body.items, &consts, &mut bad, false);
        cands.retain(|n, _| !bad.contains(n));
        if trace {
            let mut badv: Vec<&String> = bad.iter().collect();
            badv.sort();
            eprintln!(
                "[cprop] disq={}ms rss={}KB 被筛掉 {badv:?}",
                t_all.elapsed().as_millis() - t_mark,
                memdbg_rss_kb()
            );
            t_mark = t_all.elapsed().as_millis();
        }
    }
    let clean: std::collections::HashSet<String> = std::collections::HashSet::new();
    let visible: HashMap<String, Expr> = HashMap::new();
    let changed = subst_cprop_block(&mut body.items, &cands, &visible, &clean);
    if trace {
        eprintln!(
            "[cprop] subst={}ms changed={changed} rss={}KB",
            t_all.elapsed().as_millis() - t_mark,
            memdbg_rss_kb()
        );
    }
    changed
}

/// `DCC_FWD_TRACE=1` 的闸门：只读一次 env（本函数在每条存储上都会被叫，直接
/// `env::var_os` 就是上万次 getenv，会扰动与它无关的计时现场）。
fn fwd_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_FWD_TRACE").is_some())
}

/// 块内**向前**的常量代回：`x = 0;` 之后的读点（条件与 switch 选择子）代成 0。
///
/// 现场理由（实测）：SSA 管线对**非结构化**函数（有 goto/label）只走
/// analysis-only 通道 —— 不重建、不跑 SCCP —— 于是「常量先存进局部、后面拿它当条件读」
/// 这一整族在核内核码里一条都折不掉，而内核到处都是 `goto out;`。`mm/shmem.c` 的
/// `shmem_alloc_and_add_folio` 就是标本：
/// ```text
/// if (!IS_ENABLED(CONFIG_TRANSPARENT_HUGEPAGE)) orders = 0;   /* 预处理成 if (1) */
/// if (orders > 0) { … if (pages == HPAGE_PMD_NR) BUILD_BUG() … }   /* 死块，5 条陷阱 */
/// ```
/// 第一个 `if` 被 [`fold_constant_branches`] 拍平后剩一行 `orders = 0;`，而它后面那条
/// `if (orders > 0)` 在 AST 层没人会看（[`propagate_const_locals_in_conditions`] 只认
/// **声明初值**，形参和被后赋值的局部都不在候选里）⇒ 死块连同 `BUILD_BUG()` 的
/// 无条件调用留在产物里 ⇒ 链接期 `undefined reference to __compiletime_assert_528`。
///
/// 与 [`propagate_const_locals_in_conditions`] 的分工：那一条是「任何时刻读 x 都是 C」的
/// 全局不变式（初值来自声明）；这一条是**位置敏感**的同一个常量，判据沿两条轴：
///   * 名字轴（函数级，一次性）：整型标量局部/形参 + 整函数只声明一次 + 地址从不逃逸
///     （取址、asm 操作数、`++`/`--` 目标）—— 与 cprop 共用 `collect_cprop_disqualifiers`；
///   * 位置轴（逐条语句）：`x = C` 之后代回，直到 x 被写、或遇到**有 goto 指向**的标号。
/// 标号那条是关键：没人跳进来的标号只是顺序执行里的一行（内联自造出口标号、死块删完
/// 剩下的孤儿标号都属此列），挡住它会把覆盖面砍掉大半；反过来，有 goto 指向的标号必须
/// 清空表 —— 那条路径刚好绕过了 `x = C`。
fn propagate_const_stores_forward(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let changed = std::sync::atomic::AtomicBool::new(false);
    crate::optimize::par::par_for_decls(&mut prog.decls, |decl| {
        if let Decl::Func(f) = decl {
            if propagate_const_stores_forward_func(f) {
                changed.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    changed.load(std::sync::atomic::Ordering::Relaxed)
}
fn propagate_const_stores_forward_func(f: &mut crate::ast::FuncDecl) -> bool {
    let mut changed = false;
    // 形参名单与类型先取出来（`params` 与 `body` 同时可变借同一个 `f` 会撞 borrowck）
    let mut params: HashMap<String, crate::ast::Type> = HashMap::new();
    for p in &f.params {
        if let Some(n) = &p.name {
            params.insert(n.name.to_string(), p.ty.clone());
        }
    }
    let Some(body) = &mut f.body else {
        return false;
    };
    // 名字轴：收全函数（含嵌套块）里「整型标量 + 只声明一次」的局部。
    //
    // 为什么必须下探：内联产生的形参临时量（`bool __inl10338$rv = false;`）就声明在
    // for/if 的块里，只看函数体顶层会把它们全漏掉 —— `mm/vmstat.o` 的 2 条
    // `__compiletime_assert_483/485` 就是 `if (__inl10338$rv)` 判不出来：
    // `vmstat_item_print_in_thp()` 的 `return false;` 桩已经把值写进那个临时量，
    // 位置轴只沿顶层走则一次也代不回去。
    //
    // goto 跳过初始化这一层不靠名字轴防：位置轴每进入一层新表，只在**看到存储的那一刻**
    // 才把名字放进去（声明带初值也算存储），而 goto 目标标号会当场清表。
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    count_var_decls(&body.items, &mut decl_counts);
    let mut qual: HashMap<String, crate::ast::Type> = params.clone();
    collect_forward_candidates(&body.items, &decl_counts, &mut qual);
    qual.retain(|n, ty| !params.contains_key(n) || is_int_scalar_for_cprop(ty));
    // 地址逃逸/asm/自增自减这三类全局危害（与写值无关）⇒ 这个函数里整支作废。
    // `const` 对象的取地址不算危害（写 const 对象是未定义行为），所以这里要把
    // 哪些名字是 const 声明一并喂给判据。
    // 哪些候选名是 `const` 声明：①地址逃逸判据（写 const 对象是 UB，取地址不算脏）；
    // ②位置轴的 `vals` 要把它随常量值一起记下来（见 [`forward_items`] 的写入点）。
    let mut const_objs: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_const_decl_names(&body.items, &mut const_objs);
    let probe: HashMap<String, (i128, bool)> = qual
        .keys()
        .map(|n| (n.clone(), (0, const_objs.contains(n))))
        .collect();
    let mut hazard: std::collections::HashSet<String> = std::collections::HashSet::new();
    collect_cprop_disqualifiers(&body.items, &probe, &mut hazard, true);
    qual.retain(|n, _| !hazard.contains(n));
    // 排障用：本 pass 的失败几乎全是「候选名根本没进表」或「某一条存储没被认出」，
    // 而这两件事从产物上看不出来（现场：`folio_is_zone_device()` 两层内联链的
    // `__inl0$rv = 0` 折不掉，`mm/swap.o` 留下 `free_zone_device_folio` 引用）。
    // 只在显式开了开关时才打印，且不参与任何判据。
    if fwd_trace_on() {
        let mut ks: Vec<&String> = qual.keys().collect();
        ks.sort();
        let mut hz: Vec<&String> = hazard.iter().collect();
        hz.sort();
        eprintln!("FWD| fn={} qual={:?} hazard={:?}", f.name.name, ks, hz);
    }
    if qual.is_empty() {
        return false;
    }
    // 位置轴：有 goto 指向的标号（含 asm goto 跳出目标），外加**每个标号的进入边数**
    // （`goto_edges` 不聚重，与 `goto_targets` 出自同一个遍历）。
    let facts = crate::ast_dispatch::collect(body);
    let mut edges: HashMap<String, usize> = HashMap::new();
    for n in &facts.goto_edges {
        *edges.entry(n.clone()).or_insert(0) += 1;
    }
    let axis = FwdAxis {
        targets: facts.goto_targets.into_iter().collect(),
        edges,
        const_objs,
    };
    changed |= forward_items(&mut body.items, &qual, &axis);
    changed
}

// 条件位置的「多值常量」折叠

/// 局部变量在一整个函数里的**候选值集合**（每次存储都是整常量，或读另一个候选）。
///
/// 为什么需要它（现场 `drivers/net/ethernet/intel/ice/ice_common.o` 的 `U __bad_mask`）：
/// `ice_fill_tx_timer_and_fc_thresh()` 的两条分支各自把 `fc_thres_m` 设成一个常量
/// （`E830_…_M` / `E800_…_M`），汇合点之后的 `le16_encode_bits(val, fc_thres_m)` 展开出
/// `field_multiplier(field)` 的守卫
///     if ((field | (field - 1)) & ((field | (field - 1)) + 1)) __bad_mask();
/// gcc 的 jump threading 会把汇合点之后的尾块复制到两条边上，于是每个副本里 `field`
/// 是常量、守卫折成 0。dcc 不做尾部复制 ⇒ 守卫留在产物里；`__bad_mask` 全树只有
/// `__compiletime_error` 声明、没有定义 ⇒ modpost 报 undefined symbol。
///
/// 本 pass 不复制控制流，只回答「这个条件是不是其实恒为某个常量」：若局部 x 的**每一次**
/// 存储都是整常量（或另一个这样的局部；声明的初值也算一次存储），且 x 从未被取址 /
/// 进 asm 操作数 / 被 `++`/`--` / 被复合赋值 / 是形参或 static/extern/TLS/volatile，
/// 那么任何**有定义**的执行里读到的 x 都落在候选集合内（读在首次存储之前属于未定义
/// 行为，不受约束）。条件在**所有**候选取值下都折成同一个常量时，直接把条件代成该常量，
/// 随后 `fold_constant_branches` 删掉死支。
///
/// 与 cprop（`propagate_const_locals_in_conditions`）的分工：那一条要求「任何时刻读 x
/// 都是**同一个** C」，所以「两条分支各赋不同常量」直接出局；这一条要求的是「值的集合
/// 有限且条件对集合里每个成员都一样」。
struct MvFacts {
    /// 候选名 → 声明类型。
    types: HashMap<String, crate::ast::Type>,
    /// 候选名 → 全部存储的右值（声明初值 + 每条 `x = R`）。
    stores: HashMap<String, Vec<Expr>>,
    /// 出局的名字（取址 / asm / 自增自减 / 复合赋值 / 写穿成员）。
    bad: std::collections::HashSet<String>,
}

fn fold_multi_value_conditions(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let mut changed = false;
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else { continue };
        let param_names: std::collections::HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
            .collect();
        let Some(body) = &mut f.body else { continue };
        let mut decl_counts: HashMap<String, usize> = HashMap::new();
        count_var_decls(&body.items, &mut decl_counts);
        let mut types: HashMap<String, crate::ast::Type> = HashMap::new();
        collect_mv_candidates(&body.items, &decl_counts, &param_names, &mut types);
        if types.is_empty() {
            continue;
        }
        let mut facts = MvFacts {
            types,
            stores: HashMap::new(),
            bad: std::collections::HashSet::new(),
        };
        mv_scan_items(&body.items, &mut facts);
        if facts.bad.len() == facts.types.len() {
            continue;
        }
        let sets = mv_value_sets(&facts);
        if sets.is_empty() {
            continue;
        }
        changed |= mv_fold_items(&mut body.items, &sets);
    }
    changed
}

/// 候选：整型标量、本函数里只声明一次、不是形参、非 static/extern/TLS/volatile/
/// cleanup/register/asm 标号。理由与 cprop 的同名筛选一致：只声明一次排除遮蔽，
/// 存储期/限定符排除「别的代码也能改它」。
fn collect_mv_candidates(
    items: &[BlockItem],
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                let n = &v.name.name;
                if decl_counts.get(n.as_str()).copied().unwrap_or(0) == 1
                    && !param_names.contains(n.as_str())
                    && !v.is_static
                    && !v.is_extern
                    && !v.is_thread_local
                    && v.cleanup_fn.is_none()
                    && v.register_name.is_none()
                    && v.asm_label.is_none()
                    && !v.quals.is_volatile()
                    && !crate::ast::type_has_volatile(&v.ty)
                    && is_int_scalar_for_cprop(&v.ty)
                {
                    out.insert(n.to_string(), v.ty.clone());
                    // 初值是第一条存储；它里面可能嵌语句表达式块（内联临时量常在里面）。
                    if let Some(e) = &v.init {
                        collect_mv_candidates_expr(e, decl_counts, param_names, out);
                    }
                } else if let Some(e) = &v.init {
                    collect_mv_candidates_expr(e, decl_counts, param_names, out);
                }
            },
            BlockItem::Stmt(s) => collect_mv_candidates_stmt(s, decl_counts, param_names, out),
            _ => {},
        }
    }
}

fn collect_mv_candidates_stmt(
    s: &Stmt,
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    match s {
        Stmt::Block { b, .. } => collect_mv_candidates(&b.items, decl_counts, param_names, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_mv_candidates_expr(cond, decl_counts, param_names, out);
            collect_mv_candidates_stmt(then_, decl_counts, param_names, out);
            if let Some(el) = else_ {
                collect_mv_candidates_stmt(el, decl_counts, param_names, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_mv_candidates_expr(cond, decl_counts, param_names, out);
            collect_mv_candidates_stmt(body, decl_counts, param_names, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_mv_candidates_stmt(i, decl_counts, param_names, out);
            }
            if let Some(c) = cond {
                collect_mv_candidates_expr(c, decl_counts, param_names, out);
            }
            if let Some(st) = step {
                collect_mv_candidates_expr(st, decl_counts, param_names, out);
            }
            collect_mv_candidates_stmt(body, decl_counts, param_names, out);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            collect_mv_candidates_expr(expr, decl_counts, param_names, out);
            for it in prelude {
                match it {
                    BlockItem::Stmt(st) => {
                        collect_mv_candidates_stmt(st, decl_counts, param_names, out)
                    },
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(e) = &v.init {
                            collect_mv_candidates_expr(e, decl_counts, param_names, out);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                collect_mv_candidates(&c.body.items, decl_counts, param_names, out);
            }
        },
        Stmt::Label { stmt, .. } => collect_mv_candidates_stmt(stmt, decl_counts, param_names, out),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_mv_candidates_expr(e, decl_counts, param_names, out)
        },
        _ => {},
    }
}

fn collect_mv_candidates_expr(
    e: &Expr,
    decl_counts: &HashMap<String, usize>,
    param_names: &std::collections::HashSet<String>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    match e {
        Expr::StmtExpr { block, .. } => {
            collect_mv_candidates(&block.items, decl_counts, param_names, out)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_mv_candidates_expr(l, decl_counts, param_names, out);
            collect_mv_candidates_expr(r, decl_counts, param_names, out);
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
        | Expr::VaArg { ap: x, .. } => collect_mv_candidates_expr(x, decl_counts, param_names, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_mv_candidates_expr(cond, decl_counts, param_names, out);
            collect_mv_candidates_expr(then_, decl_counts, param_names, out);
            collect_mv_candidates_expr(else_, decl_counts, param_names, out);
        },
        Expr::Call { callee, args, .. } => {
            collect_mv_candidates_expr(callee, decl_counts, param_names, out);
            for a in args {
                collect_mv_candidates_expr(a, decl_counts, param_names, out);
            }
        },
        Expr::Index { arr, idx, .. } => {
            collect_mv_candidates_expr(arr, decl_counts, param_names, out);
            collect_mv_candidates_expr(idx, decl_counts, param_names, out);
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => {
                        collect_mv_candidates_expr(x, decl_counts, param_names, out)
                    },
                    InitItem::Designated { value, .. } => {
                        collect_mv_candidates_expr(value, decl_counts, param_names, out)
                    },
                }
            }
        },
        _ => {},
    }
}

/// 收集存储 + 记录全局危害（取址 / asm / 自增自减 / 复合赋值 / 写穿成员）。
fn mv_scan_items(items: &[BlockItem], f: &mut MvFacts) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    mv_scan_expr(e, f);
                }
                mv_record_store(&v.name.name, &v.init, f);
            },
            BlockItem::Stmt(s) => mv_scan_stmt(s, f),
            _ => {},
        }
    }
}

fn mv_scan_stmt(s: &Stmt, f: &mut MvFacts) {
    match s {
        Stmt::Block { b, .. } => mv_scan_items(&b.items, f),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            mv_scan_expr(cond, f);
            mv_scan_stmt(then_, f);
            if let Some(el) = else_ {
                mv_scan_stmt(el, f);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            mv_scan_expr(cond, f);
            mv_scan_stmt(body, f);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                mv_scan_stmt(i, f);
            }
            if let Some(c) = cond {
                mv_scan_expr(c, f);
            }
            if let Some(st) = step {
                mv_scan_expr(st, f);
            }
            mv_scan_stmt(body, f);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            mv_scan_expr(expr, f);
            for it in prelude {
                match it {
                    BlockItem::Stmt(st) => mv_scan_stmt(st, f),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(e) = &v.init {
                            mv_scan_expr(e, f);
                        }
                        mv_record_store(&v.name.name, &v.init, f);
                    },
                    _ => {},
                }
            }
            for c in cases {
                mv_scan_items(&c.body.items, f);
            }
        },
        Stmt::Label { stmt, .. } => mv_scan_stmt(stmt, f),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => mv_scan_expr(e, f),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for o in outputs.iter().chain(inputs.iter()) {
                mv_mark_all_idents(o, f);
            }
            for o in outputs.iter().chain(inputs.iter()) {
                mv_scan_expr(o, f);
            }
        },
        Stmt::GotoIndirect { expr, .. } => mv_scan_expr(expr, f),
        _ => {},
    }
}

fn mv_scan_expr(e: &Expr, f: &mut MvFacts) {
    match e {
        Expr::Assign { op, l, r, .. } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if matches!(op, BinOp::Add) {
                    mv_record_store(&name.name, &Some((**r).clone()), f);
                } else if f.types.contains_key(name.name.as_str()) {
                    f.bad.insert(name.name.to_string());
                }
            } else if let Some(root) = ident_root_name(l) {
                if f.types.contains_key(&root) {
                    f.bad.insert(root);
                }
            }
            mv_scan_expr(l, f);
            mv_scan_expr(r, f);
        },
        Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => {
            if let Some(n) = ident_root_name(x) {
                if f.types.contains_key(&n) {
                    f.bad.insert(n);
                }
            }
            mv_scan_expr(x, f);
        },
        Expr::AddrOf { e: x, .. } => {
            if let Some(n) = ident_root_name(x) {
                if f.types.contains_key(&n) {
                    f.bad.insert(n);
                }
            }
            mv_scan_expr(x, f);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for o in outputs.iter().chain(inputs.iter()) {
                mv_mark_all_idents(o, f);
            }
            for o in outputs.iter().chain(inputs.iter()) {
                mv_scan_expr(o, f);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            mv_scan_expr(l, f);
            mv_scan_expr(r, f);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::VaArg { ap: x, .. } => mv_scan_expr(x, f),
        Expr::Member { expr: x, .. } => mv_scan_expr(x, f),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            mv_scan_expr(cond, f);
            mv_scan_expr(then_, f);
            mv_scan_expr(else_, f);
        },
        Expr::Call { callee, args, .. } => {
            mv_scan_expr(callee, f);
            for a in args {
                mv_scan_expr(a, f);
            }
        },
        Expr::Index { arr, idx, .. } => {
            mv_scan_expr(arr, f);
            mv_scan_expr(idx, f);
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => mv_scan_expr(x, f),
                    InitItem::Designated { value, .. } => mv_scan_expr(value, f),
                }
            }
        },
        Expr::StmtExpr { block, .. } => mv_scan_items(&block.items, f),
        _ => {},
    }
}

fn mv_record_store(name: &str, init: &Option<Expr>, f: &mut MvFacts) {
    if !f.types.contains_key(name) {
        return;
    }
    // 没有初值的声明不是存储：值仍然只能来自后续的 `x = R`，那些由
    // `mv_scan_expr` 收。声明本身不产生候选值。
    if let Some(e) = init {
        f.stores
            .entry(name.to_string())
            .or_default()
            .push(e.clone());
    }
}

/// asm 操作数里出现的候选名一律出局（内存约束不发 `&`，取址计数看不见）。
fn mv_mark_all_idents(e: &Expr, f: &mut MvFacts) {
    match e {
        Expr::Ident { name, .. } => {
            if f.types.contains_key(name.name.as_str()) {
                f.bad.insert(name.name.to_string());
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            mv_mark_all_idents(l, f);
            mv_mark_all_idents(r, f);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::VaArg { ap: x, .. } => mv_mark_all_idents(x, f),
        Expr::Call { callee, args, .. } => {
            mv_mark_all_idents(callee, f);
            for a in args {
                mv_mark_all_idents(a, f);
            }
        },
        Expr::Index { arr, idx, .. } => {
            mv_mark_all_idents(arr, f);
            mv_mark_all_idents(idx, f);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            mv_mark_all_idents(cond, f);
            mv_mark_all_idents(then_, f);
            mv_mark_all_idents(else_, f);
        },
        _ => {},
    }
}

/// 按声明类型做一次 C 整数转换（复用 `const_eval` 的 `Cast` 语义，含 `_Bool` 的
/// `v != 0` 与有符号截断/符号扩展）。
fn mv_convert(v: i128, ty: &crate::ast::Type) -> i128 {
    let span = crate::diagnostics::Span::point("", 0, 0);
    let cast = Expr::Cast {
        ty: ty.clone(),
        e: Box::new(Expr::Int {
            v,
            span: span.clone(),
            ty: ty.clone(),
        }),
        span,
    };
    match const_eval::eval_full(&cast, false) {
        Ok(crate::const_eval::ConstValue::Int(x)) => x,
        _ => v,
    }
}

/// 不动点：候选名的值集合 = 每条存储的右值集合的并。
fn mv_value_sets(f: &MvFacts) -> HashMap<String, Vec<i128>> {
    let mut cur: HashMap<String, Vec<i128>> = HashMap::new();
    loop {
        let mut grew = false;
        for (name, ty) in &f.types {
            if f.bad.contains(name) || cur.contains_key(name) {
                continue;
            }
            let Some(stores) = f.stores.get(name) else {
                continue;
            };
            if stores.is_empty() {
                continue;
            }
            let mut vals: Vec<i128> = Vec::new();
            let mut ok = true;
            for st in stores {
                let Some(vs) = mv_eval_set(st, &cur) else {
                    ok = false;
                    break;
                };
                for v in vs {
                    let c = mv_convert(v, ty);
                    if !vals.contains(&c) {
                        vals.push(c);
                    }
                }
            }
            // 集合太大就放弃（组合枚举的代价是 |set|^名字数，这里先卡单个集合）。
            if ok && !vals.is_empty() && vals.len() <= 6 {
                cur.insert(name.clone(), vals);
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    cur
}

fn mv_eval_set(e: &Expr, cur: &HashMap<String, Vec<i128>>) -> Option<Vec<i128>> {
    if let Ok(crate::const_eval::ConstValue::Int(v)) = const_eval::eval_full(e, false) {
        return Some(vec![v]);
    }
    match e {
        // `(T)y`：先把 y 的候选值按 C 语义转到 T。
        Expr::Cast { ty, e: inner, .. } => {
            mv_eval_set(inner, cur).map(|vs| vs.into_iter().map(|v| mv_convert(v, ty)).collect())
        },
        Expr::Ident { name, .. } => cur.get(name.name.as_str()).cloned(),
        // `c ? A : B`：条件能折就选边，折不动就取两支的并 —— 两支都可能在运行期取值，
        // 并集是保守的。（`(u16)(b ? 0xffu : 0xff00u)` 这种内联出来的形参初值正是它。）
        Expr::Cond {
            cond, then_, else_, ..
        } => match const_eval::eval_full(cond, false) {
            Ok(crate::const_eval::ConstValue::Int(c)) => {
                mv_eval_set(if c != 0 { then_ } else { else_ }, cur)
            },
            _ => {
                let mut vals = mv_eval_set(then_, cur)?;
                for v in mv_eval_set(else_, cur)? {
                    if !vals.contains(&v) {
                        vals.push(v);
                    }
                }
                Some(vals)
            },
        },
        _ => None,
    }
}

/// 条件折成常量的两条上限：参与的名字数与取值组合数。超过就不折（宁可少折）。
const MV_MAX_NAMES: usize = 2;
const MV_MAX_COMBOS: usize = 36;

fn mv_fold_items(items: &mut [BlockItem], sets: &HashMap<String, Vec<i128>>) -> bool {
    let mut changed = false;
    for it in items {
        match it {
            BlockItem::Stmt(s) => changed |= mv_fold_stmt(s, sets),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    changed |= mv_fold_expr(e, sets);
                }
            },
            _ => {},
        }
    }
    changed
}

fn mv_fold_stmt(s: &mut Stmt, sets: &HashMap<String, Vec<i128>>) -> bool {
    let mut changed = false;
    match s {
        Stmt::Block { b, .. } => changed |= mv_fold_items(&mut b.items, sets),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            changed |= mv_try_fold_cond(cond, sets);
            changed |= mv_fold_stmt(then_, sets);
            if let Some(el) = else_ {
                changed |= mv_fold_stmt(el, sets);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            changed |= mv_try_fold_cond(cond, sets);
            changed |= mv_fold_stmt(body, sets);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                changed |= mv_fold_stmt(i, sets);
            }
            if let Some(c) = cond {
                changed |= mv_try_fold_cond(c, sets);
            }
            if let Some(st) = step {
                changed |= mv_fold_expr(st, sets);
            }
            changed |= mv_fold_stmt(body, sets);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            changed |= mv_fold_expr(expr, sets);
            for it in prelude {
                match it {
                    BlockItem::Stmt(st) => changed |= mv_fold_stmt(st, sets),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(e) = &mut v.init {
                            changed |= mv_fold_expr(e, sets);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                changed |= mv_fold_items(&mut c.body.items, sets);
            }
        },
        Stmt::Label { stmt, .. } => changed |= mv_fold_stmt(stmt, sets),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            changed |= mv_fold_expr(e, sets)
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload { inputs, .. } = &mut **data;
            for i in inputs {
                changed |= mv_fold_expr(i, sets);
            }
        },
        Stmt::GotoIndirect { expr, .. } => changed |= mv_fold_expr(expr, sets),
        _ => {},
    }
    changed
}

/// 只下探到语句表达式块：守卫在 `({ … })` 里的语句级 `if`，本 pass 折的就是它。
fn mv_fold_expr(e: &mut Expr, sets: &HashMap<String, Vec<i128>>) -> bool {
    match e {
        Expr::StmtExpr { block, .. } => mv_fold_items(&mut block.items, sets),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            mv_fold_expr(l, sets) | mv_fold_expr(r, sets)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::VaArg { ap: x, .. } => mv_fold_expr(x, sets),
        Expr::Cond {
            cond, then_, else_, ..
        } => mv_fold_expr(cond, sets) | mv_fold_expr(then_, sets) | mv_fold_expr(else_, sets),
        Expr::Call { callee, args, .. } => {
            let mut changed = mv_fold_expr(callee, sets);
            for a in args {
                changed |= mv_fold_expr(a, sets);
            }
            changed
        },
        Expr::Index { arr, idx, .. } => mv_fold_expr(arr, sets) | mv_fold_expr(idx, sets),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            let mut changed = false;
            for it in inits {
                match it {
                    InitItem::Expr(x) => changed |= mv_fold_expr(x, sets),
                    InitItem::Designated { value, .. } => changed |= mv_fold_expr(value, sets),
                }
            }
            changed
        },
        _ => false,
    }
}

/// 条件里凡出现候选名就枚举其取值组合；**全部**组合都折成同一个整常量才替换。
fn mv_try_fold_cond(cond: &mut Expr, sets: &HashMap<String, Vec<i128>>) -> bool {
    // `__builtin_constant_p` 是语法查询，答案不是「这个变量的值的性质」：条件里还挂着
    // 未解析的 constp 时不动（与 `fold_constant_branches` 同一口径）。
    if expr_has_unresolved_constp(cond) {
        return false;
    }
    let mut names: Vec<String> = Vec::new();
    mv_collect_mentioned(cond, sets, &mut names);
    names.sort();
    names.dedup();
    if names.is_empty() || names.len() > MV_MAX_NAMES {
        return false;
    }
    let mut combos = 1usize;
    for n in &names {
        combos = combos.saturating_mul(sets[n].len());
    }
    if combos == 0 || combos > MV_MAX_COMBOS {
        return false;
    }
    let mut agreed: Option<i128> = None;
    for c in 0..combos {
        let mut k = c;
        let mut env: HashMap<String, i128> = HashMap::new();
        for n in names.iter().rev() {
            let len = sets[n].len();
            env.insert(n.clone(), sets[n][k % len]);
            k /= len;
        }
        match const_eval::eval_with_locals(cond, &env, false) {
            Ok(v) => match agreed {
                None => agreed = Some(v),
                Some(prev) if prev == v => {},
                Some(_) => return false,
            },
            Err(_) => return false,
        }
    }
    let span = crate::diagnostics::Span::point("", 0, 0);
    let ty = cond.ty();
    *cond = Expr::Int {
        v: agreed.unwrap_or(0),
        span,
        ty,
    };
    true
}

fn mv_collect_mentioned(e: &Expr, sets: &HashMap<String, Vec<i128>>, out: &mut Vec<String>) {
    match e {
        Expr::Ident { name, .. } => {
            if sets.contains_key(name.name.as_str()) {
                out.push(name.name.to_string());
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            mv_collect_mentioned(l, sets, out);
            mv_collect_mentioned(r, sets, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::VaArg { ap: x, .. } => mv_collect_mentioned(x, sets, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            mv_collect_mentioned(cond, sets, out);
            mv_collect_mentioned(then_, sets, out);
            mv_collect_mentioned(else_, sets, out);
        },
        Expr::Call { callee, args, .. } => {
            mv_collect_mentioned(callee, sets, out);
            for a in args {
                mv_collect_mentioned(a, sets, out);
            }
        },
        Expr::Index { arr, idx, .. } => {
            mv_collect_mentioned(arr, sets, out);
            mv_collect_mentioned(idx, sets, out);
        },
        _ => {},
    }
}

/// 「位置轴」事实：哪些标号有 goto 跳入，以及每个标号有几条进入边。
///
/// 为什么合成一个类型而不是两个参数：整套 walker（`forward_items`/`forward_items_with`/
/// `forward_nested*`）只传这一件事，不会一个判据传了、另一个忘了传。
struct FwdAxis {
    /// 有 `goto` 指向的标号名（聚重后的集合）。
    targets: std::collections::HashSet<String>,
    /// 标号名 → 本函数内 `goto L` 的**条数**（不聚重）。
    edges: HashMap<String, usize>,
    /// 候选名里的 `const` 声明（集合外的名字一律按「非 const」）。
    ///
    /// 位置轴 `vals` 的写入点要把这一位随值一起记下，`AddrOf` 判据才分得清
    /// 「取 `const` 对象的地址」（不算脏）与「取普通局部地址」（值随时会变）。
    const_objs: std::collections::HashSet<String>,
}

impl FwdAxis {
    fn jumped(&self, name: &str) -> bool {
        self.targets.contains(name)
    }

    /// 「紧邻标号延续常量表」这条规则能不能用：只有**恰好一条**进入边时才能用。
    /// 两条以上时，另一条路带着不同的事实跳进来，沿紧邻那条递的值对它不成立。
    /// 现场：bison 骨架的 `yyreduce:` 同时被 `yybackup` 分支（`goto yyreduce;`）与
    /// `yydefault` 分支（紧邻的那条）跳入，两条路上 `yylen`/`yyn` 不同 —— 旧规则把
    /// `yylen = 0` 代进 reduce 里，`scripts/kconfig/parser.tab.c` 在 -O1 就被编坏，
    /// 症状是运行期 `input in flex scanner failed`（靠逐对象归属 + 逐 pass 二分定位）。
    fn sole_in_edge(&self, name: &str) -> bool {
        self.edges.get(name).copied().unwrap_or(0) == 1
    }
}

/// 同一层项列表的向前代回。只沿本层走：嵌套块里的读点由 `subst_cprop_stmt` 按可见表
/// 代回，而嵌套块里的**写**（可能不执行）不往外交 —— 方向是保守的。
fn forward_items(
    items: &mut [BlockItem],
    qual: &HashMap<String, crate::ast::Type>,
    targets: &FwdAxis,
) -> bool {
    let mut known: HashMap<String, Expr> = HashMap::new();
    let mut vals: HashMap<String, (i128, bool)> = HashMap::new();
    let mut gi: Option<String> = None;
    let mut lctx = LabelCtx::new();
    forward_items_with(items, qual, targets, &mut lctx, &mut known, &mut vals, &mut gi)
}

/// 标号入口判据的三项事实（见 [`forward_items_with`] 里「goto 目标」那一条）。
///
/// 序号一律用**全局单调序**（[`LabelCtx::enter`] 给每一层项列表铺一段），
/// 而不是各层自己的下标：裸块递归时 `known`/`vals` 是共享的，
/// 如果 `store_at` 记的是子列表下标，「外层第 5 项存的」「子块第 3 项存的」就没法比。
struct LabelCtx {
    /// 标号名 → 指向它的**最小**项序号（没人指向的名字不出现）。
    min_src: HashMap<String, usize>,
    /// 标号名 → 指向它的**最大**项序号。与 `min_src` 拼起来就能认出**回边**：
    /// `max_src[L] > L 自己的序号` ⇒ 有后面的 `goto` 跳回这个标号，标号之后的语句会被
    /// 重跑（bison 骨架的 `yynewstate:`/`yysetstate:` 就是这一形，现场见
    /// [`forward_items_with`] 里「回边」那段）。
    max_src: HashMap<String, usize>,
    /// 项序号 → 本子树里被**写过**的候选名（与值无关，只问「有没有人写过它」）。
    /// 回边判据要问「跳回来之前这个区间内有没有写过某名字」，而当时 `items` 已被
    /// 循环可变借用，所以在本层铺开时先把每格的写集合存下来。
    writes_at: HashMap<usize, std::collections::HashSet<String>>,
    /// 名字 → 最近一次「纯常量存储」发生在哪个项序号。
    store_at: HashMap<String, usize>,
    /// 名字 → **本表覆盖到的这些层里**亲眼见到的 `goto` 条数。
    ///
    /// `FwdAxis::edges` 是**整函数**的条数（用于 [`FwdAxis::sole_in_edge`]），而本表只沿
    /// 一条层链攒事实：`switch` 的每个 case 体都是从 [`forward_items`] 另起一张表，别的臂里
    /// `goto L` 在本层既数不到、也定不了位。两种条数不等就说明有本层看不见的进入边。
    local_edges: HashMap<String, usize>,
    /// 函数里出现过 `goto *expr` ⇒ 落入点点不出来，退回「标号一律清表」。
    indirect: bool,
    /// 下一个可用序号。
    next_seq: usize,
}

impl LabelCtx {
    fn new() -> Self {
        LabelCtx {
            min_src: HashMap::new(),
            max_src: HashMap::new(),
            writes_at: HashMap::new(),
            store_at: HashMap::new(),
            local_edges: HashMap::new(),
            indirect: false,
            next_seq: 0,
        }
    }

    /// 给本层项列表铺一段序号，并把层内的 goto 事实与写集合并进表；返回本层的起始序号。
    ///
    /// 每层都扫：内联造出来的 `goto end;` 与 `end:` 常常不在同一层（见
    /// [`forward_items_with`] 的「紧邻标签」那段），而内联函数体被包成了裸块，
    /// 只扫最外层的话子块里的跳转一个也看不到。
    fn enter(&mut self, items: &[BlockItem], qual: &HashMap<String, crate::ast::Type>) -> usize {
        // 名字全集拿 `qual`（本函数唯有的候选名）当种子：写集合只用来回答
        // 「候选名在区间内被动过没有」，候选集之外的人不值得记。
        let probe: HashMap<String, (i128, bool)> =
            qual.keys().map(|n| (n.clone(), (0, false))).collect();
        let base = self.next_seq;
        for (i, it) in items.iter().enumerate() {
            let (names, ind) = crate::ast_dispatch::goto_facts_of_item(it);
            self.indirect |= ind;
            let seq = base + i;
            // 本格的写集合（递归整棵子树，含标号包着的语句与语句表达式里的 `({...})`）。
            let mut ws: std::collections::HashSet<String> = std::collections::HashSet::new();
            match it {
                BlockItem::Stmt(s) => collect_cprop_disq_stmt(s, &probe, &mut ws, false),
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some(e) = &v.init {
                        collect_cprop_disq_expr(e, &probe, &mut ws, false);
                    }
                },
                _ => {},
            }
            if !ws.is_empty() {
                self.writes_at.insert(seq, ws);
            }
            for n in names {
                *self.local_edges.entry(n.clone()).or_insert(0) += 1;
                self.min_src
                    .entry(n.clone())
                    .and_modify(|v: &mut usize| {
                        if seq < *v {
                            *v = seq;
                        }
                    })
                    .or_insert(seq);
                self.max_src
                    .entry(n)
                    .and_modify(|v: &mut usize| {
                        if seq > *v {
                            *v = seq;
                        }
                    })
                    .or_insert(seq);
            }
        }
        self.next_seq = base + items.len() + 1;
        base
    }
}

/// [`forward_items`] 的本体：`known`/`vals` 由调用方持有，好让「紧邻标签」把同一张表
/// 继续用下去（见下面 `goto L; L:` 那一条）。
///
/// `goto_into` 也交给调用方持有，理由与表相同，但覆盖面更广一档：内联造出来的
/// `goto end;` 和 `end:` **不一定在同一层列表里**。实测 `mm/swap.c` 的
/// `folios_put_refs()`（两层 `static inline` 桩 `folio_is_zone_device` →
/// `memdesc_is_zone_device`）展开成
/// ```text
/// { Decl __inl0$rv;                       ← 外层裸块 L2
///   { { __inl0$rv = 0; goto end; }        ← 内层裸块 L3（表的写入发生在这里）
///     end: { if (__inl0$rv) … } } }       ← L2 的下一项
/// ```
/// 控制流从 L3 末尾**直落**进 `end:`（中间没有任何分支），所以常量必须能跟着走出裸块。
/// 只允许裸块（`Stmt::Block`）这么递：`if`/`while`/`for`/`switch` 的体末尾写 `goto` 时，
/// 该体也可能整条不走，递出来就会把「可能没执行」的当代已执行。fn 名一律按
/// `decl_counts==1` 筛过，裸块里新声明的局部不可能与块外同名，共享一张表不会串台。
fn forward_items_with(
    items: &mut [BlockItem],
    qual: &HashMap<String, crate::ast::Type>,
    targets: &FwdAxis,
    lctx: &mut LabelCtx,
    known: &mut HashMap<String, Expr>,
    vals: &mut HashMap<String, (i128, bool)>,
    goto_into: &mut Option<String>,
) -> bool {
    let clean: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut changed = false;
    let base = lctx.enter(items, qual);
    for (idx, it) in items.iter_mut().enumerate() {
        let i = base + idx;
        // 【goto 紧邻标签】`goto L; L: {…}` —— 跳到的就是下一条语句，等于空操作，
        // 所以 L **不是**一个新入口，表要延续进去。
        //
        // 这个形状是内联造的：`try_static_inline_general` 把 `return e;` 改写成
        // `rv = e; goto end;`，而 `end:` 标记的是**函数体剩余部分**，于是
        // `if (1) return false; return item == …;` 展开成
        //     rv = 0; goto end; end: { if (rv) …; … }
        // 不延续表，`rv = 0` 就进不了 `end:` 块 ⇒ `if (rv)` 折不成常量 ⇒ 死块里的
        // `BUILD_BUG()` 整片留下（实测 `mm/vmstat.o` 483/485、`:34000` 夹具）。
        if let BlockItem::Stmt(Stmt::Label { name, stmt, .. }) = it {
            // 递表只对「只有这一条进入边」的标号成立（见 [`FwdAxis::sole_in_edge`]）；
            // 多条进入边时不延续，但也不能当成「新入口」而清掉表 —— 那条路径上这些事实
            // 依旧成立，只是不能拿来替换标号之后的读点。
            if goto_into.as_deref() == Some(name.name.as_str()) && targets.sole_in_edge(&name.name)
            {
                if fwd_trace_on() {
                    eprintln!(
                        "FWD| adjacent label={} known={} edges={}",
                        name.name,
                        known.len(),
                        targets.edges.get(name.name.as_str()).copied().unwrap_or(0)
                    );
                }
                if let Stmt::Block { b, .. } = stmt.as_mut() {
                    changed |= forward_items_with(
                        &mut b.items,
                        qual,
                        targets,
                        lctx,
                        known,
                        vals,
                        goto_into,
                    );
                }
                *goto_into = None;
                continue;
            }
        }
        // 【goto 目标】有 goto 指向的标号 = 一个可以绕过前面存储的入口点。
        //
        // 但「一有入口就整表清掉」砍得太多：`arch/x86/kernel/fpu/signal.c` 的
        // `copy_fpstate_to_sigframe` 里 `retry:` 只有一个下游的 `goto retry`，从那里
        // 跳回来时 `ia32_fxstate = 0` 早已执行过；整表一清，
        // `if ((ia32_fxstate || !use_fxsr()) && !save_fsave_header(tsk, buf))` 就判不出死，
        // `W save_fsave_header`（内含 `convert_from_fxsr`）整支留在产物里，链接期
        // undefined reference。
        // 判据：只有当某条 goto 的源项序号**早于**该名字的存储项时，那条路径才真的
        // 跳过了存储；源在存储之后（向后回跳）或源就排在存储之后都保留表。
        // `goto *expr` 让落入点不可枚举，这时退回旧行为（[`LabelCtx::indirect`]）。
        if let BlockItem::Stmt(Stmt::Label { name, .. }) = it {
            if targets.jumped(&name.name) {
                // 【本层看不见的进入边】整函数边数多于本层可见数 ⇒ 另有路径跳进来，而那条
                // 路径上的位置本层比不出来（`min_src` 只是本层的最小值），它完全可能绕过了
                // `x = C`。实测 `switch (c) { case 1: isz = 2; goto U;
                // case 2: isz = 4; goto U; U: switch (isz) { … } }`：case 2 那一层只看得见
                // 自己那条排在 `isz = 4` **之后**的 `goto U`，于是判「没绕过存储」把
                // `isz` 代成 4 —— case 1 走进去就落进 case 4 的臂（-O1/-O2 错值，-O0 正常）。
                // 定位不到就整表清掉（与 `indirect` 同一口径：宁可少折，不可错值）。
                let seen = lctx
                    .local_edges
                    .get(name.name.as_str())
                    .copied()
                    .unwrap_or(0);
                let total = targets.edges.get(name.name.as_str()).copied().unwrap_or(0);
                if lctx.indirect || total > seen {
                    known.clear();
                    vals.clear();
                } else {
                    let src = lctx.min_src.get(name.name.as_str()).copied();
                    let skip: Vec<String> = known
                        .keys()
                        .filter(|n| match (src, lctx.store_at.get(*n)) {
                            (Some(s), Some(&at)) => s < at,
                            // 源/存储项定位不到就按旧口径清掉（宁可少折，不可错值）
                            _ => true,
                        })
                        .cloned()
                        .collect();
                    for n in skip {
                        known.remove(&n);
                        vals.remove(&n);
                    }
                    // 【回边】有 `goto L` 从**更后面**跳回本标号 ⇒ 标号之后的语句会被重跑。
                    // 代回器沿的是源码顺序轴，它看不到「跳回来再走一遍」这条路：
                    // bison 骨架里 `yy_state_fast_t yystate = 0;`（声明初值）→
                    // `yynewstate:`（被后面的 `goto yynewstate;` 回跳）→ 落到
                    // `if (yystate == YYFINAL) YYACCEPT;`。代成 `0 == 6` 就是把 accept
                    // 判掉，parser 跑过头撞上 EOF，症状是 flex 报
                    // `input in flex scanner failed`（实测 `scripts/kconfig/parser.tab.c`，
                    // -O1 起坏、-O0 正常；靠逐对象归属 + 逐 pass 二分 + 指令流对比定位）。
                    // 判据：跨度 (本标号, 最远回跳源] 内被写过的名字必须摘掉；没被写过的
                    // 名字照旧保留（`copy_fpstate_to_sigframe` 的 `ia32_fxstate` 就是那一形）。
                    if let Some(&mx) = lctx.max_src.get(name.name.as_str()) {
                        if mx > i {
                            let mut back: Vec<String> = Vec::new();
                            for j in (i + 1)..=mx {
                                if let Some(ws) = lctx.writes_at.get(&j) {
                                    for w in ws {
                                        if known.contains_key(w) {
                                            back.push(w.clone());
                                        }
                                    }
                                }
                            }
                            if !back.is_empty() && fwd_trace_on() {
                                eprintln!("FWD| back-edge {} mx={} kills={:?}", name.name, mx, {
                                    let mut v = back.clone();
                                    v.sort();
                                    v
                                });
                            }
                            for n in back {
                                known.remove(&n);
                                vals.remove(&n);
                            }
                        }
                    }
                }
            }
        }
        if !known.is_empty() {
            // 【顺序判据】本条语句**内部**写过谁，就必须在代回它之前从表里摘掉。
            //
            // 为什么：`subst_cprop_stmt` 是对整棵子树一次性代回，它看不到「写在其后」。
            // 两处会因此错值：
            //   * 循环体会二次进入 —— `iFirst = 0; while (iFirst < iLast-1) { … iFirst = iMid; }`
            //     把条件里的 `iFirst` 代成 0 就是死循环（实测挂死在集成用例
            //     `licm_does_not_hoist_over_loop_variant_subscript`）；
            //   * 分支里只有某条路写 —— `if (c) x = 5; else use(x);` 的 else 臂读的不是 0。
            // 摘掉只放弃**本条语句内部**的代回；它之后的读点由下面的 `moved` 重新判定
            // （那条仍是「写过就作废」，方向一致，不另升第二套规则）。
            let mut inner: std::collections::HashSet<String> = std::collections::HashSet::new();
            match it {
                BlockItem::Stmt(s) => collect_cprop_disq_stmt(s, vals, &mut inner, false),
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some(e) = &v.init {
                        collect_cprop_disq_expr(e, vals, &mut inner, false);
                    }
                },
                _ => {},
            }
            for n in &inner {
                known.remove(n);
                vals.remove(n);
            }
        }
        if !known.is_empty() {
            // 表同时当 `cands` 与 `visible`：代回器只从 `visible` 取代换值
            // （`subst_cprop_expr_scoped` 的 Ident 臂只查 `visible`），而 candidates
            // 那一路只在碰到声明项时才往 `visible` 里加 —— 本 pass 的表是沿位置攒出来的，
            // 没有声明项可碰，两个参数必须喂同一张表（实测：只喂 cands 时一个字都不代）。
            if fwd_trace_on() {
                let mut kk: Vec<&String> = known.keys().collect();
                kk.sort();
                let kind = match it {
                    BlockItem::Stmt(Stmt::Label { .. }) => "label",
                    BlockItem::Stmt(Stmt::If { .. }) => "if",
                    BlockItem::Stmt(Stmt::Goto { .. }) => "goto",
                    BlockItem::Stmt(Stmt::Expr { .. }) => "expr",
                    BlockItem::Stmt(_) => "stmt",
                    BlockItem::Decl(_) => "decl",
                };
                eprintln!("FWD| item#{} {} known={:?}", i, kind, kk);
            }
            match it {
                BlockItem::Stmt(s) => {
                    let did = subst_cprop_stmt(s, known, known, &clean);
                    if fwd_trace_on() && did {
                        eprintln!("FWD| subst ok known={:?}", known.keys().collect::<Vec<_>>());
                    }
                    changed |= did;
                },
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some(e) = &mut v.init {
                        changed |= subst_cprop_in_expr(e, known, known, &clean);
                    }
                },
                _ => {},
            }
        }
        // 本条动过谁（写值 + 逃逸 hazard 用同一张臂表，`hazards_only=false` 把「写」算进来）
        let mut moved: std::collections::HashSet<String> = std::collections::HashSet::new();
        if !vals.is_empty() {
            match it {
                BlockItem::Stmt(s) => collect_cprop_disq_stmt(s, vals, &mut moved, false),
                BlockItem::Decl(Decl::Var(v)) => {
                    if let Some(e) = &v.init {
                        collect_cprop_disq_expr(e, vals, &mut moved, false);
                    }
                },
                _ => {},
            }
            for n in &moved {
                known.remove(n);
                vals.remove(n);
            }
        }
        // 本条就是一条纯存储 `x = <常量>` ⇒ 记进表（供后面的读点代回）
        if let Some((name, c, ty, span)) = store_const_stmt(it) {
            if fwd_trace_on() {
                eprintln!(
                    "FWD| store name={} c={} in_qual={} moved={}",
                    name,
                    c,
                    qual.contains_key(&name),
                    moved.contains(&name)
                );
            }
            if qual.contains_key(&name) && !moved.contains(&name) {
                known.insert(name.clone(), Expr::Int { v: c, span, ty });
                vals.insert(name.clone(), (c, targets.const_objs.contains(&name)));
                lctx.store_at.insert(name, i);
            }
        }
        // 「声明即存储」：`bool __inlN$rv = false;` 与 `__inlN$rv = false;` 同义。
        // 内联把 `return false;` 桩写成临时量的初值，只认赋值语句会整族漏掉
        // （`mm/vmstat.o` 的 `vmstat_item_print_in_thp` 就走这条）。
        if let BlockItem::Decl(Decl::Var(v)) = it {
            if qual.contains_key(v.name.name.as_str()) && !moved.contains(v.name.name.as_str()) {
                if let Some(e) = &v.init {
                    // 与候选表同一个值口径（[`store_value_as`]）：存进对象的是
                    // `(T)init` 转换后的值。旧写法直接拿 `eval_full`，于是
                    // `long r1 = (*dp = 300);` 把 `r1` 记成 300，`return r1;` 被代成
                    // 300 而真值是 44（`ssa_assign_value` 的 narrow 实测）。
                    if let Some(c) = store_value_as(e, &v.ty, &v.span) {
                        known.insert(
                            v.name.name.to_string(),
                            Expr::Int {
                                v: c,
                                span: v.span.clone(),
                                ty: v.ty.clone(),
                            },
                        );
                        vals.insert(
                            v.name.name.to_string(),
                            (c, targets.const_objs.contains(v.name.name.as_str())),
                        );
                        lctx.store_at.insert(v.name.name.to_string(), i);
                    }
                }
            }
        }
        // 子块另起一张表（块级作用域）：块里的写不外传，块里的读沿本块自己的位置轴走。
        // 例外是**裸块**：它没有分支，控制流直落，所以共享本表并把块尾的 goto 递出来。
        let (nested_changed, nested_goto) = forward_nested(it, qual, targets, lctx, known, vals);
        changed |= nested_changed;
        // 只认紧邻的那一种：本项是 goto（或裸块走到块尾正好是 goto），下一项刚好就是这个标号。
        *goto_into = match it {
            BlockItem::Stmt(Stmt::Goto { target, .. }) => Some(target.name.to_string()),
            _ => nested_goto,
        };
    }
    changed
}

/// 把「整型标量、全函数只声明一次、不带存储类/volatile/cleanup」的局部收进候选表。
///
/// 与 [`collect_cprop_candidates`] 的分工：那个收的是「初值即常量」的全域候选，这里收的是
/// 「位置轴允许代回的名字白名单」——值仍然要等位置轴看到存储才认，所以这里不要求初值。
fn collect_forward_candidates(
    items: &[BlockItem],
    decl_counts: &HashMap<String, usize>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                // 初值必须**无条件**下探：内联把临时量声明全塞在「某个变量的初值就是
                // `({ … })`」里，而那个变量常常是指针/结构体（`is_int_scalar_for_cprop`
                // 不收）。以前两条筛选用 `continue` 提前退出，连带把初值里的整片
                // `__inlN$…` 一起看不见了：实测 `fs/xattr.o` 的 `simple_xattr_get`
                // 候选表只剩 `["ret", "size"]`，`__rhashtable_lookup()` 展开出的
                // `__inl10094$_freq` 全不在内 ⇒ `BUILD_BUG_ON(!__builtin_constant_p(freq))`
                // 永远判不成常量 ⇒ `fs/xattr.o`/`fs/pidfs.o` 各留 2 条
                // `__compiletime_assert_473/487`。「这个变量自己够不够格被代回」与
                // 「它初值里有没有候选」是两件事，必须分开。
                if let Some(e) = &v.init {
                    collect_forward_candidates_expr(e, decl_counts, out);
                }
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
                if decl_counts.get(v.name.name.as_str()).copied().unwrap_or(0) != 1 {
                    continue;
                }
                out.insert(v.name.name.to_string(), v.ty.clone());
            },
            BlockItem::Stmt(s) => collect_forward_candidates_stmt(s, decl_counts, out),
            _ => {},
        }
    }
}

fn collect_forward_candidates_stmt(
    s: &Stmt,
    decl_counts: &HashMap<String, usize>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    match s {
        Stmt::Block { b, .. } => collect_forward_candidates(&b.items, decl_counts, out),
        Stmt::Expr { e, .. } => collect_forward_candidates_expr(e, decl_counts, out),
        Stmt::Return { val: Some(e), .. } => collect_forward_candidates_expr(e, decl_counts, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_forward_candidates_expr(cond, decl_counts, out);
            collect_forward_candidates_stmt(then_, decl_counts, out);
            if let Some(e) = else_ {
                collect_forward_candidates_stmt(e, decl_counts, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_forward_candidates_expr(cond, decl_counts, out);
            collect_forward_candidates_stmt(body, decl_counts, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_forward_candidates_stmt(i, decl_counts, out);
            }
            if let Some(c) = cond {
                collect_forward_candidates_expr(c, decl_counts, out);
            }
            if let Some(st) = step {
                collect_forward_candidates_expr(st, decl_counts, out);
            }
            collect_forward_candidates_stmt(body, decl_counts, out);
        },
        Stmt::Label { stmt, .. } => collect_forward_candidates_stmt(stmt, decl_counts, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_forward_candidates_expr(expr, decl_counts, out);
            collect_forward_candidates(prelude, decl_counts, out);
            for c in cases {
                collect_forward_candidates(&c.body.items, decl_counts, out);
            }
        },
        _ => {},
    }
}

fn collect_forward_candidates_expr(
    e: &Expr,
    decl_counts: &HashMap<String, usize>,
    out: &mut HashMap<String, crate::ast::Type>,
) {
    match e {
        Expr::StmtExpr { block, .. } => collect_forward_candidates(&block.items, decl_counts, out),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_forward_candidates_expr(l, decl_counts, out);
            collect_forward_candidates_expr(r, decl_counts, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_forward_candidates_expr(cond, decl_counts, out);
            collect_forward_candidates_expr(then_, decl_counts, out);
            collect_forward_candidates_expr(else_, decl_counts, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => collect_forward_candidates_expr(x, decl_counts, out),
        Expr::Call { callee, args, .. } => {
            collect_forward_candidates_expr(callee, decl_counts, out);
            for a in args {
                collect_forward_candidates_expr(a, decl_counts, out);
            }
        },
        _ => {},
    }
}

/// 子块递归。两种方向，必须分开：
///   * **裸块 `Stmt::Block`**：没有分支，控制流直落 ⇒ 与父层**共享同一张表**，块尾的
///     `goto` 作为返回值递给父层（现场见 [`forward_items_with`] 的注释）；
///   * 其余形状（`if`/`while`/`for`/`do`/`switch`/`label`/语句表达式）：里面的写可能不执行
///     ⇒ 另起一张表，且不向父层递 goto。
fn forward_nested(
    it: &mut BlockItem,
    qual: &HashMap<String, crate::ast::Type>,
    targets: &FwdAxis,
    lctx: &mut LabelCtx,
    known: &mut HashMap<String, Expr>,
    vals: &mut HashMap<String, (i128, bool)>,
) -> (bool, Option<String>) {
    if let BlockItem::Stmt(Stmt::Block { b, .. }) = it {
        let mut gi: Option<String> = None;
        // 裸块共享 `known`/`vals` 与标号表 `lctx`：序号是全局单调的，跨层也成立。
        let c = forward_items_with(&mut b.items, qual, targets, lctx, known, vals, &mut gi);
        return (c, gi);
    }
    let c = match it {
        BlockItem::Stmt(s) => forward_nested_stmt(s, qual, targets),
        BlockItem::Decl(Decl::Var(v)) => match &mut v.init {
            Some(e) => forward_nested_expr(e, qual, targets),
            None => false,
        },
        _ => false,
    };
    (c, None)
}

fn forward_nested_stmt(
    s: &mut Stmt,
    qual: &HashMap<String, crate::ast::Type>,
    targets: &FwdAxis,
) -> bool {
    match s {
        Stmt::Block { b, .. } => forward_items(&mut b.items, qual, targets),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut c = forward_nested_expr(cond, qual, targets);
            c |= forward_nested_stmt(then_, qual, targets);
            if let Some(e) = else_ {
                c |= forward_nested_stmt(e, qual, targets);
            }
            c
        },
        Stmt::While { cond, body, .. } => {
            let mut c = forward_nested_expr(cond, qual, targets);
            c |= forward_nested_stmt(body, qual, targets);
            c
        },
        Stmt::Do { body, cond, .. } => {
            let mut c = forward_nested_stmt(body, qual, targets);
            c |= forward_nested_expr(cond, qual, targets);
            c
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut c = false;
            if let Some(i) = init {
                c |= forward_nested_stmt(i, qual, targets);
            }
            if let Some(e) = cond {
                c |= forward_nested_expr(e, qual, targets);
            }
            if let Some(e) = step {
                c |= forward_nested_expr(e, qual, targets);
            }
            c | forward_nested_stmt(body, qual, targets)
        },
        Stmt::Label { stmt, .. } => forward_nested_stmt(stmt, qual, targets),
        // 带 `return` 的体被搬进**表达式位置**后，`return a + ({…})` 里那块语句
        // 表达式成了 `__inlN$rv` 的唯一来源。不进这块：内层 `if (__inlN$rv)` 折不成常量，
        // 死支里对只有声明没有定义的外部符号的引用就整片留在产物里（现场
        // `drivers/char/tpm/tpm-chip.c` 形状：`hwrng_register` undefined reference；
        // 夹具 `c/is_enabled_false_negated_helper.c` 实测 gate=1 时仍带 `trap_hwrng_register`，
        // gate=0 时由本条上层的 `random_add` 函数体顶层那条路折掉）。
        // 与其它嵌套形状同一口径：另起一张表，里层的写不外传。
        // 只挂在 开关上：`=0` 时连这条下探也回到旧行为，A/B 才有参照面。
        Stmt::Expr { e, .. } if inline_expr_static_enabled() => {
            forward_nested_expr(e, qual, targets)
        },
        Stmt::Return { val: Some(e), .. } if inline_expr_static_enabled() => {
            forward_nested_expr(e, qual, targets)
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            let mut c = forward_nested_expr(expr, qual, targets);
            c |= forward_items(prelude, qual, targets);
            for case in cases {
                c |= forward_items(&mut case.body.items, qual, targets);
            }
            c
        },
        _ => false,
    }
}

fn forward_nested_expr(
    e: &mut Expr,
    qual: &HashMap<String, crate::ast::Type>,
    targets: &FwdAxis,
) -> bool {
    match e {
        Expr::StmtExpr { block, .. } => forward_items(&mut block.items, qual, targets),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            let mut c = forward_nested_expr(l, qual, targets);
            c |= forward_nested_expr(r, qual, targets);
            c
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let mut c = forward_nested_expr(cond, qual, targets);
            c |= forward_nested_expr(then_, qual, targets);
            c | forward_nested_expr(else_, qual, targets)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => forward_nested_expr(x, qual, targets),
        Expr::Call { callee, args, .. } => {
            let mut c = forward_nested_expr(callee, qual, targets);
            for a in args {
                c |= forward_nested_expr(a, qual, targets);
            }
            c
        },
        _ => false,
    }
}

/// 指针局部 → 它指向对象的键（`struct ss_tmp *p = &s;` ⇒ `pins["p"] = "#s"`）。
type Pins = HashMap<String, String>;

/// 左值规范化成一把键：`s.state` ⇒ `#s.state`；`p->state`（`p` 钉到 `&s`）同 ⇒ `#s.state`。
/// 认不出的一律 None（下标、函数返回的指针、取地址后再解引用……）：只有 None 之外的两侧
/// 能对上时，下面那条守卫排除才会生效。
fn lval_key(e: &Expr, pins: &Pins) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(
            pins.get(name.name.as_str())
                .cloned()
                .unwrap_or_else(|| format!("#{}", name.name)),
        ),
        Expr::Member { expr, field, .. } => {
            Some(format!("{}.{}", lval_key(expr, pins)?, field.name))
        },
        // `*p`（`p` 是钉住的指针）就是它指向的那个对象本身，不再加一层 `*`。
        Expr::Deref { e, .. } => {
            if let Expr::Ident { name, .. } = e.as_ref() {
                if let Some(k) = pins.get(name.name.as_str()) {
                    return Some(k.clone());
                }
            }
            Some(format!("*{}", lval_key(e, pins)?))
        },
        _ => None,
    }
}

/// 键的根对象（`#s.state` ⇒ `#s`）。
fn key_root(k: &str) -> &str {
    match k.find('.') {
        Some(i) => &k[..i],
        None => k,
    }
}

/// [`build_pins`] 的一遍扫描：候选、`&根` 的取地址次数、名字被写的次数、有无 asm。
#[derive(Default)]
struct PinScan {
    cands: Vec<(String, String)>,
    addr_count: HashMap<String, usize>,
    writes: HashMap<String, usize>,
    asm_seen: bool,
}
