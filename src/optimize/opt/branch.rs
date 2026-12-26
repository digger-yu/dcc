fn fold_branches_stmt(
    s: &mut Stmt,
    fenv_access: bool,
    live_refs: &std::collections::HashSet<String>,
    changed: &mut bool,
) {
    match s {
        Stmt::If {
            cond, then_, else_, ..
        } => {
            fold_expr_mut(cond, fenv_access);
            // `if (({ switch (size) {…} x; }))` 这类「条件里坐语句表达式」的形状也要下探：
            // 内核 `__cmpxchg`/`__xchg` 宏的 `({...})` 常出现在 `while (!cmpxchg(...))`、
            // `if (cmpxchg(...) == old)` 的条件位上，不下探那里的 switch 就折不掉。
            fold_branches_in_expr(cond, fenv_access, live_refs, changed);
            // 两个分支走「递归 + 就地塌缩」（理由见 [`collapse_const_if_operand`]）。
            fold_branches_operand(then_, fenv_access, live_refs, changed);
            if let Some(e) = else_ {
                fold_branches_operand(e, fenv_access, live_refs, changed);
            }
        },
        Stmt::While { cond, body, span } => {
            fold_expr_mut(cond, fenv_access);
            fold_branches_in_expr(cond, fenv_access, live_refs, changed);
            if let Ok(v) = const_eval::eval(cond) {
                if v == 0
                    && !branch_drop_loses_live_label(body, live_refs)
                    && !expr_has_unresolved_constp(cond)
                {
                    // 循环体删了，但条件的那次求值还在：`while ((x = 0));`
                    // 必须在折完后仍然写一次 x（与 `fold_if` 同一做法）。
                    // 纯内建常量调用除外（无可观察副作用，删了才能消掉符号引用）。
                    let mut items = Vec::new();
                    if crate::semantics::discarded_value_needs_code(cond)
                        && !crate::semantics::dropping_value_is_safe(cond)
                    {
                        items.push(BlockItem::Stmt(Stmt::Expr {
                            e: cond.clone(),
                            span: span.clone(),
                        }));
                    }
                    *s = Stmt::Block {
                        b: Block {
                            items,
                            span: span.clone(),
                        },
                        span: span.clone(),
                    };
                    *changed = true;
                    return;
                }
            }
            fold_branches_stmt(body, fenv_access, live_refs, changed);
        },
        Stmt::Block { b, .. } => fold_branches_block(&mut b.items, fenv_access, live_refs, changed),
        Stmt::For {
            init,
            cond,
            step,
            body,
            span,
        } => {
            if let Some(c) = cond {
                fold_expr_mut(c, fenv_access);
                fold_branches_in_expr(c, fenv_access, live_refs, changed);
                if let Ok(v) = const_eval::eval(c) {
                    if v == 0
                        && !branch_drop_loses_live_label(body, live_refs)
                        && !expr_has_unresolved_constp(c)
                    {
                        // 同 `while`：init 之后、循环之前还有一次条件求值。
                        let mut items: Vec<BlockItem> = Vec::new();
                        if let Some(i) = init.take() {
                            items.push(BlockItem::Stmt(Stmt::Expr {
                                e: stmt_to_void_expr(*i),
                                span: span.clone(),
                            }));
                        }
                        if crate::semantics::discarded_value_needs_code(c)
                            && !crate::semantics::dropping_value_is_safe(c)
                        {
                            items.push(BlockItem::Stmt(Stmt::Expr {
                                e: (**c).clone(),
                                span: span.clone(),
                            }));
                        }
                        *s = Stmt::Block {
                            b: Block {
                                items,
                                span: span.clone(),
                            },
                            span: span.clone(),
                        };
                        *changed = true;
                        return;
                    }
                }
            }
            if let Some(i) = init {
                fold_branches_stmt(i, fenv_access, live_refs, changed);
            }
            if let Some(st) = step {
                fold_expr_mut(st, fenv_access);
                fold_branches_in_expr(st, fenv_access, live_refs, changed);
            }
            fold_branches_stmt(body, fenv_access, live_refs, changed);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            span,
        } => {
            // 这一臂以前整个落在 `_ => {}` 里：switch 里面的死分支从来没被折过。
            // 先无条件递归（prelude + 每个臂体），再试「常量选择子」这一招。
            //
            // 为什么常量 switch 必须折：内核那一族「编译期尺寸检查」宏长这样
            //   switch (sizeof(*(ptr))) { case 1: …; break; … default: __cmpxchg_wrong_size(); }
            // （`__compiletime_error`，指望编译器自己把错的尺寸在编译期拦下）。gcc 折完
            // 后**根本不会**引用那些故意不存在的陷阱函数；不折就把它们全发成未定义引用，
            // 最终链接直接失败 —— 实测本轮 `vmlinux` 链接就卡在这：
            // `__xadd_wrong_size` 269 处、`__bad_size_call_parameter` 261 处、
            // `__cmpxchg_wrong_size` 242 处、`__xchg_wrong_size` 53 处、`__get_user_bad`/`__put_user_bad` 各 ~50 处。
            for item in prelude.iter_mut() {
                if let BlockItem::Stmt(ss) = item {
                    fold_branches_stmt(ss, fenv_access, live_refs, changed);
                }
            }
            for c in cases.iter_mut() {
                fold_branches_block(&mut c.body.items, fenv_access, live_refs, changed);
            }
            fold_expr_mut(expr, fenv_access);
            // 选择子本身也可能坐着 `({...})`：内核里 `switch (atomic_cmpxchg_returning(...))`
            // 这类写法内联后就是 `switch ((enum …)({ … switch (sizeof(*p)) { … } … }))`，
            // 里面那层常量 switch 只有下探到这里才会被折；缺失时它的
            // `default: __cmpxchg_wrong_size();` 会作为真引用留到链接期（实测
            // `drivers/usb/gadget/function/f_fs.o` 的 ffs_ep0_read/ffs_ep0_write）。
            fold_branches_in_expr(expr, fenv_access, live_refs, changed);
            // 选择子里挂着未解析的 `__builtin_constant_p` 时不折（同上：此刻只能答 0，
            // 按那个 0 选臂会把「本该保留的臂」当成死臂处理）。
            if expr_has_unresolved_constp(expr) {
                return;
            }
            let Ok(sel) = const_eval::eval(expr) else {
                // 临时诊断（环内变量名不污染行为）：为什么这一跳没折
                if std::env::var_os("DCC_FOLD_TRACE").is_some() {
                    eprintln!(
                        "FOLDSWITCH bail=selector-not-const sel={}",
                        expr_fold_trace_shape(expr)
                    );
                }
                return;
            };
            // 命中点：先找值相等的 case（含 GNU `low ... high` 区间形），其次 default
            let mut hit: Option<usize> = None;
            let mut dflt: Option<usize> = None;
            for (i, c) in cases.iter().enumerate() {
                let Some(v) = c.val.as_ref() else {
                    if dflt.is_none() {
                        dflt = Some(i);
                    }
                    continue;
                };
                let Ok(lo) = const_eval::eval(v) else {
                    continue;
                };
                let matched = match c.range_end.as_ref() {
                    Some(re) => match const_eval::eval(re) {
                        Ok(hi) => sel >= lo && sel <= hi,
                        Err(_) => false,
                    },
                    None => sel == lo,
                };
                if matched {
                    hit = Some(i);
                    break;
                }
            }
            let take = hit.or(dflt);
            // 拼好的保留臂体（`None` = 没命中也没 default，或 take 为 None）
            let mut folded_cases: Option<Vec<BlockItem>> = None;
            // 保留范不是「只有命中那一臂」：C 的 fall-through 会从命中的臂一路跑进后面的臂。
            // 所以从命中臂开始**往下拼接**臂体，直到遇到第一个顶层 `break`（那条 break 自身
            // 也删掉，它跳的 switch 已经不存在）；在此之后的臂与命中点之前的臂一起当作死代码。
            // 只看顶层 item 是对的：嵌套 switch/循环里的 `break` 属于它们自己。
            // 两个保守退路：① 拼接链走到最后一条臂仍没碰到 `break` ⇒ 控制流会从 switch 尾部
            // 落空，后面的臂不能删，直接不折；② 被丢的臂里有标签 ⇒ 本函数里可能有 `goto`
            // 跳进去（与 `fold_branches_block` 对死分支里 `Stmt::Label` 同一条拦网）。
            if let Some(i) = take {
                // 从命中臂开始往下拼接到第一个顶层 `break`，同时记下区间尾 `kept_end`。
                //
                // 必须再看一层「臂体整体是个带花括号的块」的形状：内核这一族宏写的就是
                // `case 8: { volatile u64 *__ptr = …; asm(…); break; }` —— `break` 在块里而不是
                // 臂的顶层。只认顶层 `break` 会把这条臂当成「落空」而接着往下拼到
                // `default: __cmpxchg_wrong_size();`，把本来不会发码的陷阱调用**拼活了**
                // （实测：这么改完 printk_ringbuffer.o 的陷阱重定位从 9 涨到 15）。
                // 正确做法：遇到「块以 break 收尾」就把块里的项拆出来、去掉那条 break
                // （switch 已经不存在，break 留在树里反而会绑到外层循环上去），然后停。
                let mut kept: Vec<BlockItem> = Vec::new();
                let mut kept_end = i;
                let mut stopped = false;
                'arms: for (k, c) in cases[i..].iter().enumerate() {
                    kept_end = i + k;
                    for it in &c.body.items {
                        match it {
                            BlockItem::Stmt(Stmt::Break { .. }) => {
                                stopped = true;
                                break 'arms;
                            },
                            BlockItem::Stmt(Stmt::Block { b, .. }) => {
                                // 臂体整体是个块时，要看的不是「块里有没有 break」，而是
                                // **块的收尾是不是终止语句**：块尾是 `break` 就拆掉它再停，
                                // 块尾是 `return`/`goto`/`continue` 同样不会再落到下一臂，
                                // 只是那句终止语句本身要留下。
                                //
                                // 只认 `break` 的旧版把 `case 2: { return; }` 当成「落空」
                                // ⇒ 拼到最后一条臂仍 `!stopped` ⇒ 整体不折。带花括号的臂是
                                // 内联产物（`return;` 已经改写成 `goto end;`，外面套着 callee
                                // 块），于是 `switch (__inlN$_target)` 这种**选择子已是常量**
                                // switch 折不掉，`case ss_done: __scoped_seqlock_invalid_target();`
                                // 留在产物里（实测 `kernel/sched/build_policy.o`）。
                                let tail = b.items.last();
                                let tail_break =
                                    matches!(tail, Some(BlockItem::Stmt(Stmt::Break { .. })));
                                let tail_term = matches!(
                                    tail,
                                    Some(BlockItem::Stmt(
                                        Stmt::Break { .. }
                                            | Stmt::Return { .. }
                                            | Stmt::Goto { .. }
                                            | Stmt::Continue { .. }
                                    ))
                                );
                                if tail_term {
                                    let n = b.items.len();
                                    for inner in &b.items[..n - 1] {
                                        kept.push(inner.clone());
                                    }
                                    // `break` 跳的那条 switch 已经不存在，留着会绑到外层循环上。
                                    if !tail_break {
                                        kept.push(b.items[n - 1].clone());
                                    }
                                    stopped = true;
                                    break 'arms;
                                }
                                kept.push(it.clone());
                            },
                            other => {
                                kept.push(other.clone());
                                // `return`/`goto` 也是终止（控制流不会再落到下一臂）
                                if matches!(
                                    other,
                                    BlockItem::Stmt(
                                        Stmt::Return { .. }
                                            | Stmt::Goto { .. }
                                            | Stmt::Continue { .. }
                                    )
                                ) {
                                    stopped = true;
                                    break 'arms;
                                }
                            },
                        }
                    }
                }
                if !stopped {
                    // 一路落空到 switch 尾：后面的臂删不得，整体不折。
                    return;
                }
                // 保留区间 [i..=kept_end] 之外的臂都是死代码；它们中间只要有标签，
                // 本函数里可能有 `goto` 跳进来 ⇒ 不折（保留区间里的标签随臂体一起留下，
                // `goto` 仍能命中，平安）。
                //
                // 判据走 `branch_drop_loses_live_label`（「分支外还有人引用」），
                // **不能**用名字前缀分：内联器改名的**源**标号也是 `__inl<N>__l…`
                // （`__inl1__lL`），与自造的出口标号同形。实测
                // `switch (1) { case 1: goto L; …; L: return 3; … }` 被内联后
                // （`L` 改名成 `__inl1__lL`，`goto` 也在同一臂外），按名字前缀
                // 判会把含标签的臂当死代码删掉，留下一条指向不存在定义的 `jmp`
                // —— 编译期 E1102（`tests/fixtures/opt/inline_void_switch_trap.c` 的
                // `labeled()` 就是这个形状）。
                let arm_has_label = |idx: usize| {
                    cases[idx].body.items.iter().any(|it| match it {
                        BlockItem::Stmt(ss) => branch_drop_loses_live_label(ss, live_refs),
                        BlockItem::Decl(Decl::Func(f)) => {
                            f.body.as_ref().map(block_has_label).unwrap_or(false)
                        },
                        _ => false,
                    })
                };
                if (0..cases.len()).any(|j| (j < i || j > kept_end) && arm_has_label(j)) {
                    if std::env::var_os("DCC_FOLD_TRACE").is_some() {
                        eprintln!("FOLDSWITCH bail=label-in-dropped-arm sel={sel}");
                    }
                    return;
                }
                // 把拼好的臂体暂存下来，下面统一接到 out 里。
                folded_cases = Some(kept);
            }
            // 选择子一定求值（C 语义），它的副作用全部以一条表达式语句保留；
            // 没有命中也没有 default 时，switch 的全部效果就只剩这一条求值。
            let mut out: Vec<BlockItem> = std::mem::take(prelude);
            out.push(BlockItem::Stmt(Stmt::Expr {
                e: expr.clone(),
                span: span.clone(),
            }));
            if let Some(kept) = folded_cases {
                out.extend(kept);
                // 补落网：上面只摘掉了「臂顶层」与「块尾」的 break，**嵌在 if/裸块里**
                // break 还留在树里。`switch` 一旦删掉，这些 break 就会绑到外层
                // 循环上（C 的 break 只认最近的循环/switch，switch 没了就轮到循环）。
                // 内核实测形状（include/linux/rmap.h `__folio_try_dup_anon_rmap` 的
                // `case PGTABLE_LEVEL_PTE`）：`if (!folio_test_large(folio)) { …;
                // atomic_inc(&folio->_mapcount); break; }` —— 这个 switch 被内联进
                // `copy_pte_range` 的 `do { … } while` 后，break 变成「跳出整个页表
                // 拷贝循环」：`mm/memory.o` 里 5 处 `lock incl (%rbx)`（_mapcount）
                // 后面直接 `jmp` 到循环出口的 `_raw_spin_unlock`，跳过 rmap 记账与
                // `__copy_present_ptes`，fork 出来的子进程页表没建立。
                // 改成跳到块尾的合成标号：语义与原来的「跳出 switch」逐字相同。
                let exit = Ident {
                    name: format!(
                        "__inl{}__swend",
                        STMT_INLINE_UID.fetch_add(1, Ordering::Relaxed)
                    )
                    .into(),
                    span: span.clone(),
                };
                let mut nested_break = false;
                for it in out.iter_mut() {
                    if let BlockItem::Stmt(st) = it {
                        nested_break |= rewrite_breaks_to(st, &exit);
                    }
                }
                if nested_break {
                    out.push(BlockItem::Stmt(Stmt::Label {
                        name: exit,
                        stmt: Box::new(Stmt::Block {
                            b: Block {
                                items: vec![],
                                span: span.clone(),
                            },
                            span: span.clone(),
                        }),
                        span: span.clone(),
                    }));
                }
            }
            *s = Stmt::Block {
                b: Block {
                    items: out,
                    span: span.clone(),
                },
                span: span.clone(),
            };
            *changed = true;
        },
        // `do { … } while (cond)` 的臂体以前根本没人递归：内核里 `lockdep_assert()`、
        // `ctx_lock_assert()` 这一族宏都是 `do { … } while (0)` 包的块，里面的死分支
        // （`if (lockdep_is_held(l) != …)` 一类）因此从来没被折过 ⇒ 引到了
        // `!CONFIG_PROVE_LOCKING` 下**根本没定义**的 `extern int lockdep_is_held()`
        // （实测链接报 96 处，来自 `fs/file.o`、`kernel/workqueue.o`、`kernel/sched/fair.o` 等）。
        // do-while 的体一定执行一次，所以只做下探 + 折条件，不改整条语句的结构。
        //
        // 但条件被折成**常量 0** 时必须把整条循环拍平成块：`do { X } while (0)` 就等价于
        // 「X 执行一次」，不拍平就要为它发一条恒不成立的回边（x86-64 上是
        // `mov $0,%eax; test %eax,%eax; jne <自身>` 三条指令 + 一条 CFG 回边）。
        // 内核里这个形状是**每个宏包装的默认形态**（`WRITE_ONCE`、`KUNIT_*` 断言、
        // `lockdep_assert`、`might_sleep` …），一个函数几十上百条；实测
        // `lib/tests/overflow_kunit.o` 的 `same_type_test` 单函数残留上千条回边，
        // 既是代码膨胀的主项，也是 objtool 处理 CFG 时爆栈（8MB 栈 SIGSEGV）的素材。
        // gcc 在 tree 层就把 `do{}while(0)` 拍平了，产物里一条回边都不留。
        //
        // 拍平的两个细节：①体里的 `break`/`continue` 原本跳的是这条 do 循环，循环没了
        // 就得改写成跳到块尾的合成标号（[`rewrite_breaks_to`] 的递归边界正好适用：
        // 不跨嵌套循环/switch）；②合成标号用 `__inl<N>__…` 前缀，让 [`is_inliner_label`]
        // 把它认成自造标号（死代码截除/标号拦网对它的口径与内联出口标号一致）。
        Stmt::Do { body, cond, span } => {
            fold_expr_mut(cond, fenv_access);
            fold_branches_in_expr(cond, fenv_access, live_refs, changed);
            fold_branches_stmt(body, fenv_access, live_refs, changed);
            if !matches!(const_eval::eval(cond), Ok(0)) || expr_has_unresolved_constp(cond) {
                return;
            }
            let exit = Ident {
                name: format!("__inl{}__doend", STMT_INLINE_UID.fetch_add(1, Ordering::Relaxed))
                    .into(),
                span: span.clone(),
            };
            let empty = Stmt::Block {
                b: Block {
                    items: Vec::new(),
                    span: span.clone(),
                },
                span: span.clone(),
            };
            let taken = std::mem::replace(&mut **body, empty);
            let mut items = match taken {
                Stmt::Block { b, .. } => b.items,
                other => vec![BlockItem::Stmt(other)],
            };
            let mut moved = false;
            for it in items.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    moved |= rewrite_breaks_to(st, &exit);
                    moved |= rewrite_continues_to(st, &exit);
                }
            }
            if moved {
                items.push(BlockItem::Stmt(Stmt::Label {
                    name: exit,
                    stmt: Box::new(Stmt::Block {
                        b: Block {
                            items: Vec::new(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                    }),
                    span: span.clone(),
                }));
            }
            *s = Stmt::Block {
                b: Block {
                    items,
                    span: span.clone(),
                },
                span: span.clone(),
            };
            *changed = true;
        },
        // `return ({ … })`：语句表达式当返回值时，里面的 switch / 死分支同样必须被看到。
        // 内核这一族宏恰好就是这个形状：
        //   `return ({ __typeof__(…) __ret; switch (sizeof(*(&v->counter))) { case 1: …; break;
        //    … default: __cmpxchg_wrong_size(); } __ret; });`
        // 缺这一臂时整条链根本没人下探，折叠判据写得再对也轮不到它跑——实测残留的陷阱
        // 引用全从这里来：`mm/slab_common.o` 3 处、`kernel/printk/printk_ringbuffer.o` 9 处、
        // `kernel/sched/core.o` 6 处，且 `DCC_FOLD_TRACE` 对它们一条 bail 都不打（因为压根没到）。
        Stmt::Return { val: Some(e), .. } => {
            fold_branches_in_expr(e, fenv_access, live_refs, changed)
        },
        // `Stmt::Label { stmt }` 把「标签」和「它带的这一条语句」绑成一个节点：不下探的话，
        // 被标签包住的整子树（强制内联拼接后的 `({...})` 里常见这种形状）永远进不了折叠。
        Stmt::Label { stmt, .. } => fold_branches_stmt(stmt, fenv_access, live_refs, changed),
        Stmt::Expr { e, .. } => {
            // 还必须进这一臂，否则上面的 `Stmt::Switch` 形同不存在：内核那一族尺寸检查宏
            // 展开后是 `({ switch (sizeof(*(p))) { … default: __xadd_wrong_size(); } … })`
            // （`arch/x86/include/asm/rmw*.h`、`include/linux/atomic/*`），switch 坐在
            // **语句表达式**里而不是语句里 ⇒ 整批「故意不存在」的陷阱函数被发成
            // 未定义引用（实测 `tty_ldsem.o` 13 条真引用，全树 900+ 条）。
            fold_branches_in_expr(e, fenv_access, live_refs, changed);
        },
        _ => {},
    }
}

/// 把**属于被常量 switch 折叠掉的那条 switch** 的 `break` 改写成 `goto label`。
///
/// 递归边界只有「if / 裸块 / 带标号语句」：循环与嵌套 `switch` 有自己的 break
/// 归宿，跨过去改写就是另一个语义错误。语句表达式里的 break 与
/// [`rewrite_returns_to_dest`] 同一条口径（不下探），当前形状用不到。
fn rewrite_breaks_to(s: &mut Stmt, label: &Ident) -> bool {
    match s {
        Stmt::Break { span } => {
            *s = Stmt::Goto {
                target: label.clone(),
                span: span.clone(),
            };
            true
        },
        Stmt::If { then_, else_, .. } => {
            let mut hit = rewrite_breaks_to(then_, label);
            if let Some(e) = else_ {
                hit |= rewrite_breaks_to(e, label);
            }
            hit
        },
        Stmt::Block { b, .. } => {
            let mut hit = false;
            for it in b.items.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    hit |= rewrite_breaks_to(st, label);
                }
            }
            hit
        },
        Stmt::Label { stmt, .. } => rewrite_breaks_to(stmt, label),
        _ => false,
    }
}

/// 与 [`rewrite_breaks_to`] 同一条递归边界，把 `continue` 改写成 `goto`。
///
/// 只服务「`do{…}while(0)` 拍平」：循环没了之后残留的 `continue` 会让 codegen 报
/// 「不在循环里」，而它的原语义（跳到条件求值处，条件恒 0 ⇒ 退出这条假循环）与
/// 「`goto` 块尾标号」逐字相同。
fn rewrite_continues_to(s: &mut Stmt, label: &Ident) -> bool {
    match s {
        Stmt::Continue { span } => {
            *s = Stmt::Goto {
                target: label.clone(),
                span: span.clone(),
            };
            true
        },
        Stmt::If { then_, else_, .. } => {
            let mut hit = rewrite_continues_to(then_, label);
            if let Some(e) = else_ {
                hit |= rewrite_continues_to(e, label);
            }
            hit
        },
        Stmt::Block { b, .. } => {
            let mut hit = false;
            for it in b.items.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    hit |= rewrite_continues_to(st, label);
                }
            }
            hit
        },
        Stmt::Label { stmt, .. } => rewrite_continues_to(stmt, label),
        _ => false,
    }
}

fn items_clear_for_stmt(s: &mut Stmt) {
    let span = s.span().clone();
    *s = Stmt::Block {
        b: Block {
            items: vec![],
            span: span.clone(),
        },
        span,
    };
}

fn stmt_to_void_expr(s: Stmt) -> Expr {
    match s {
        Stmt::Expr { e, .. } => e,
        Stmt::Block { .. } => Expr::Int {
            v: 0,
            span: Span::point("", 0, 0),
            ty: crate::ast::Type::Int,
        },
        _ => Expr::Int {
            v: 0,
            span: Span::point("", 0, 0),
            ty: crate::ast::Type::Int,
        },
    }
}

/// -O2: return 后不可达语句删除。
/// 返回值 = 是否删掉了不可达语句（`pass_probe::probe_fn` 的 bool 口径）。
fn eliminate_unreachable(module: &mut Module) -> bool {
    let prog = module.source_mut();
    let mut changed = false;
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &mut f.body {
                changed |= dce_block(&mut body.items);
            }
        }
    }
    changed
}

fn dce_block(items: &mut Vec<BlockItem>) -> bool {
    // 位置式扫（不是 `retain`）：`goto` 要不要算终止得**向后看**尾段有没有标号。
    let mut keep = vec![true; items.len()];
    let mut stopped = false;
    for i in 0..items.len() {
        if stopped {
            // `Stmt::Label { stmt }` 只把紧随标签的**一条语句**纳入自己，
            // 标签之后到下一个 Label/terminator 之间的顶层 item（典型形态是
            // `out: <body>; return s;` 里的 `return s;`）仍然是「跳到 out 之后
            // 可达」的路径。旧实现只保 Label 本身、把中间的 Return 全清掉 ⇒
            // `goto out` 从 `out:` 直落进下一个标签、再从函数尾 fall-off，
            // `%eax` 只剩最后一条对 `s` 的写，实测 `out:` 少 3 变成少 3+5。
            // 正确的语义是：Label 是跳入入口，遇到它就把 stopped 复位；此后
            // item 保留到本 block 末尾或下一个顶层终止语句（再触发 stopped）。
            if matches!(items[i], BlockItem::Stmt(Stmt::Label { .. })) {
                stopped = false;
            } else {
                keep[i] = false;
            }
            continue;
        }
        match &items[i] {
            BlockItem::Stmt(Stmt::Return { .. }) => stopped = true,
            // `goto`/`break`/`continue` 后面同一层级的语句同样不可达（只有标号能被跳进），
            // 复位规则与 return 同。
            //
            // 为什么必须补这条（实测 `arch/x86/mm/ioremap.o` 那 7 行）：内联会把被调方的
            // `return;` 改写成 `goto __inl<N>__l__inl<N>__end;`，于是「`if (!IS_ENABLED(CONFIG_EFI))`
            // return;` 守住的整段 EFI 代码」在**调用方**里只剩一条 `goto`，尾段照样被发射
            // （`/tmp/kwefi/t.c` 五秒夹具：dcc 留 3 条 `efi_mem_type`/`efi_mem_attributes`
            // 重定位、gcc 0 条）。只认 `Return` 的实现对这一整族形状完全无效。
            BlockItem::Stmt(Stmt::Goto { .. }) => {
                // 前向 `goto` 可能跳进**后面某个嵌套块**里的标号（`goto out; { …; out: … }`），
                // 那种形状下删尾段会把跳转目标一起删掉。尾段一旦含这类标号就整段不动；
                // 顶层标号由上面的复位规则保留（它正是内联退出标号的常见落点）。
                // 内联器自造标号不算「外部可跳入」（见 [`is_inliner_label`]）。
                if !tail_blocks_truncation(&items[i + 1..]) {
                    stopped = true;
                }
            },
            BlockItem::Stmt(Stmt::Break { .. }) | BlockItem::Stmt(Stmt::Continue { .. }) => {
                if !tail_blocks_truncation(&items[i + 1..]) {
                    stopped = true;
                }
            },
            // 【块尾就是 return】`if (1) { … return X; }` 折开之后常常留下一个
            // **以 return 收尾的裸块**，块里再套同样的形状。只认顶层 `Return` 的实现
            // 对这条完全无效：`lib/vsprintf.c` 的 `pointer()` 里 `case 'A'` 折完是
            // `Expr; Block{ Block{ Return(error_string…) } }; Return(rust_fmt_argument)`，
            // 第三条不可达却照样发引用 ⇒ 链接期 `rust_fmt_argument` 未定义。
            // `goto` 型落点不在这里认（它的目标可能在后面，靠 `Label` 复位那条兜）；
            // 尾段含**非内联自造**标号时同样整段不动，理由与上面 `goto` 那条一致。
            BlockItem::Stmt(s)
                if stmt_never_falls_through(s) && !tail_blocks_truncation(&items[i + 1..]) =>
            {
                stopped = true;
            },
            _ => {},
        }
    }
    let mut changed = keep.iter().any(|k| !k);
    if changed {
        let mut idx = 0;
        items.retain(|_| {
            let k = keep[idx];
            idx += 1;
            k
        });
    }
    for item in items.iter_mut() {
        if let BlockItem::Stmt(s) = item {
            changed |= dce_stmt(s);
        }
    }
    changed
}

fn dce_stmt(s: &mut Stmt) -> bool {
    match s {
        Stmt::If { then_, else_, .. } => {
            let mut changed = dce_block_in_stmt(then_);
            if let Some(e) = else_ {
                changed |= dce_block_in_stmt(e);
            }
            changed
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            dce_block_in_stmt(body)
        },
        Stmt::Block { b, .. } => dce_block(&mut b.items),
        // 【漏了 switch】臂体也是块，同一条「块尾 return」规则能删的东西一模一样。
        // 只认 If/循环/裸块时，`lib/vsprintf.c` 的 `pointer()` 里 `case 'A'` 那一串
        // 就永远扫不到（现场：`rust_fmt_argument` 链接期未定义）。
        Stmt::Switch { cases, prelude, .. } => {
            let mut changed = dce_block(prelude);
            for c in cases.iter_mut() {
                changed |= dce_block(&mut c.body.items);
            }
            changed
        },
        // 标签只是透传：`lbl: { …; return X; }` 的尾巴同样不落地。
        Stmt::Label { stmt, .. } => dce_block_in_stmt(stmt),
        // 带 `return` 的体被搬进**表达式位置**时，内层的 `return X;` 被改写成
        // `goto end;`，于是「死尾段」坐在 `({…})` 里而不是函数体顶层，上面这些臂
        // 一条都碰不到它。现场 `c/is_enabled_false_negated_helper.c`：内层 helper 折成
        // 常量后，死支里对只有声明没有定义的 `trap_hwrng_register` 的调用仍留在产物里
        // （`nm -u` 一条幽灵未定义引用，内核里就是链接期 `undefined reference to
        // 'hwrng_register'`）。
        // 只挂在开关上：`=0` 时回到旧行为，A/B 才有参照面。
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. }
            if inline_expr_static_enabled() =>
        {
            dce_in_expr(e)
        },
        _ => false,
    }
}

/// `eliminate_unreachable` 的表达式侧入口：下探到**语句表达式**，其余形状只为找到
/// 藏在实参/操作数/初值里的 `({…})`（与 [`fold_branches_in_expr`] 同一覆盖面）。
///
/// 只动「同一层里 `goto`/`return` 之后的死项」，语义与函数体顶层那次 `dce_block`
/// 完全一致（标号复位、尾段含非自造标号时不动），不新增第二套规则。
fn dce_in_expr(e: &mut Expr) -> bool {
    match e {
        // 块体走与函数体完全同一条路径。
        Expr::StmtExpr { block, .. } => dce_block(&mut block.items),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            let mut c = dce_in_expr(l);
            c |= dce_in_expr(r);
            c
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let mut c = dce_in_expr(cond);
            c |= dce_in_expr(then_);
            c | dce_in_expr(else_)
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
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => dce_in_expr(x),
        Expr::Call { callee, args, .. } => {
            let mut c = dce_in_expr(callee);
            for a in args {
                c |= dce_in_expr(a);
            }
            c
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            let mut c = false;
            for it in inits {
                match it {
                    crate::ast::InitItem::Expr(x) => c |= dce_in_expr(x),
                    crate::ast::InitItem::Designated { value, .. } => c |= dce_in_expr(value),
                }
            }
            c
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            let mut c = false;
            for o in outputs {
                c |= dce_in_expr(o);
            }
            for i in inputs {
                c |= dce_in_expr(i);
            }
            c
        },
        _ => false,
    }
}

fn dce_block_in_stmt(s: &mut Stmt) -> bool {
    if let Stmt::Block { b, .. } = s {
        dce_block(&mut b.items)
    } else {
        dce_stmt(s)
    }
}

/// 「这条语句执行完一定落到 return」——只认 `return`、两臂都如此的 `if`、尾项如此的
/// 裸块/带标号语句，以及 `goto`/`goto *`（跳转语句自己当然不会落到下一条；它的落点
/// 会不会被删由 [`tail_blocks_truncation`] 那一侧把关）。`break`/`continue` 不认：它们
/// 本来就由 `dce_block` 的专门那条处理，这里再收一遍只多风险不多收益。
fn stmt_never_falls_through(s: &Stmt) -> bool {
    match s {
        Stmt::Return { .. } | Stmt::Goto { .. } | Stmt::GotoIndirect { .. } => true,
        Stmt::Block { b, .. } => match b.items.last() {
            Some(BlockItem::Stmt(last)) => stmt_never_falls_through(last),
            _ => false,
        },
        Stmt::Label { stmt, .. } => stmt_never_falls_through(stmt),
        Stmt::If {
            then_,
            else_: Some(e),
            ..
        } => stmt_never_falls_through(then_) && stmt_never_falls_through(e),
        _ => false,
    }
}

/// 编译器自己生成的标号：内联器的 `__inl<N>__end`、`__inl<N>__l__inl<N>__end`
/// 这类出口标号、被它按 `__inl<N>__l` 前缀改名的源标签与 `asm goto` 落点
/// （`__inl<N>__lt_yes` / `__inl<N>__lout` …），以及常量 switch 折叠给残留
/// `break` 发的块尾标号 `__inl<N>__swend`（见 [`rewrite_breaks_to`]）。
/// 三者共用同一命名空间，源码写不出 `__inl<数字>__` 开头的标识符。
///
/// 为什么在截断判据里要把它们豁免掉：这类名字只有**同一次展开内部**的 `goto` / `asm goto`
/// 会引用，外部源码写不出来。「尾段里有没有可能被外部跳进来的落点」这个问题的
/// 正确答案因此不是「有没有标号」，而是「有没有非内联自造标号」—— 按前者判会把
/// 每一条带 `cpu_feature_enabled()`（`asm goto`）的内联尾巴都锁住，实测
/// `arch/x86/kernel/fpu/signal.c` 的 `convert_to_fxsr` 就是这样留下来的。
/// 同一条例外也适用于死分支折叠（[`stmt_has_label`]）：`gdt_idt.c` 的 `rip_rel_ptr(vc_no_ghcb)`
/// 坐在 `if (0)` 里，内联留下的出口标号把拦网触发 ⇒ `vc_no_ghcb` 留成未定义引用。
fn is_inliner_label(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("__inl") else {
        return false;
    };
    match rest.split_once("__") {
        Some((uid, tail)) => {
            !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()) && !tail.is_empty()
        },
        None => false,
    }
}

/// 终止语句之后的这段里，是否坐着「可能被外部 `goto` 跳进来」的落点。
///
/// 与 [`item_has_any_label`] 的区别只在一点：内联器自造标号不算（理由见
/// [`is_inliner_label`]）。本层（`tail` 里顶层）的 `Stmt::Label` 自身不算 —— 它正是
/// [`dce_block`] 复位规则要保留的入口，只看它包着的那条语句里还有没有别的标号。
fn tail_blocks_truncation(tail: &[BlockItem]) -> bool {
    tail.iter().any(|it| {
        let names = match it {
            BlockItem::Stmt(Stmt::Label { stmt, .. }) => {
                crate::ast_dispatch::label_defs_of_stmt(stmt)
            },
            _ => crate::ast_dispatch::label_defs_of_item(it),
        };
        names.iter().any(|n| !is_inliner_label(n))
    })
}

/// 内联入口: 收集模块内所有函数定义, 然后逐函数内联.
///
/// `level` 控制内联激进程度：
///   - O0: 仅 `always_inline` / `flatten`
///   - O1-O2: 同 O0, 但 hot caller (profile-guided) 享受放宽阈值
///   - O3: 额外启发式小型 static 零参函数 (cost ≤ 20 AST nodes)
/// 「体只有 `return <编译期常量>;`」的 `static` 桩：把对它的调用直接换成那个常量。
///
/// 现场理由（实测 `mm/shmem.o` 里 5 条 `__compiletime_assert_NNN` 的源头）：THP 关掉时
/// `mm/shmem.c:1917` 是 `static unsigned long shmem_suitable_orders(...) { return 0; }`，
/// 而调用点是
///     suitable_orders = shmem_suitable_orders(…);
///     while (suitable_orders) { …里面是 HPAGE_PMD_* 的 BUILD_BUG() 陷阱… }
/// 循环条件就是那个常量 0 ⇒ gcc -O2 把整个循环体当死代码删掉。dcc 的 `function_inline`
/// 只展开 `__always_inline`/预算内的候选，这种普通 `static` 桩不展开，于是循环活着、
/// 陷阱引用留下 ⇒ **链接不过**（不是「少一个优化」）。
///
/// 为什么这条本身零风险：返回值与形参无关且是编译期常量；`static` 保证别的 TU 调不进来
/// （不拆定义，只换调用）。唯一要照顾的是**实参自己的求值**：不在白名单里的实参一律
/// 保留（逗号左侧），白名单只放结构上不可能有副作用的形状，与
/// [`discarded_statement_is_dead`] 同一个口径。
///
/// **指针常量也算**（只认整型时错过一整族）：`include/linux/bio-integrity.h:88` 在
/// `CONFIG_BLK_DEV_INTEGRITY` 关闭时是
///     static inline struct bio_integrity_payload *bio_integrity(struct bio *bio) { return NULL; }
/// 而调用点是 `if (bio_integrity(bio)) fs_bio_integrity_free(bio);`，那个被守住的函数在全树
/// 没有定义。实测（`/tmp/kwred/bip_stub.c` 五秒夹具）：gcc -O2 不留引用，旧实现留 1 条
/// ⇒ 全树 `fs_bio_integrity_*` 18 行与 `blk_crypto_*` 14 行未定义引用全部仍在。
/// 同时带一条反向对照：桩返非 NULL 时引用**必须留着**，所以下面不能只看函数名一推了之。
///
/// 【同 TU 内「空体 void 函数」的调用就地吸收】
///
/// 为什么这是链接必经的一步而不是「少一个优化」（`arch/x86/kernel/alternative.c:2439`）：
/// ```c
/// /* 声明与调用点都是无条件的（alternative.h:89 / alternative.c:2439）：*/
/// extern s32 __ibt_endbr_seal[], __ibt_endbr_seal_end[];
/// apply_seal_endbr(__ibt_endbr_seal, __ibt_endbr_seal_end);
/// /* 而 !CONFIG_X86_KERNEL_IBT 时被选中的定义体是（alternative.c:1191）：*/
/// void __init_or_module apply_seal_endbr(s32 *start, s32 *end) { }
/// ```
/// 那对外部数组在 `CONFIG_X86_KERNEL_IBT=n` 下**链接脚本里没有**
/// （`arch/x86/kernel/vmlinux.lds.S:277` 把 `.ibt_endbr_seal` 整个节包在
/// `#ifdef CONFIG_X86_KERNEL_IBT` 里），所以只要调用还在，最终链接就报
/// `undefined reference to '__ibt_endbr_seal'`。gcc/clang 靠「同 TU 空体函数被就地吸收
/// ⇒ 实参成死值 ⇒ 连地址都不算」把它消掉；只做 `static` 常量桩代回的
/// [`fold_const_return_calls`] 看不见这一族（它不是 static，也没有返回值）。
///
/// 不吸收的情形（每一条都可能改变可见语义，宁可留着）：
///   * `weak` 与非 `static` 的 `inline`（本代码库把后者发成 weak 符号）——
///     链接期可能被别的 TU 的强定义顶掉，那就不是空体了；
///   * 有 `alias_name` / 是 `constructor`/`destructor` / 嵌套函数；
///   * 返回类型不是 `void`（有返回值的调用可能被用作条件，替身不是它自己的值）；
///   * 任何一个实参有可观察副作用（[`crate::semantics::discarded_value_needs_code`]
///     答「需要代码」），此时整个调用原样保留。
fn fold_empty_void_calls(module: &mut Module) {
    let prog = module.source_mut();
    let mut empty: std::collections::HashSet<String> = std::collections::HashSet::new();
    for d in prog.decls.iter() {
        let Decl::Func(f) = d else { continue };
        if f.is_weak
            || f.is_inline
            || f.is_nested
            || f.is_constructor
            || f.is_destructor
            || f.alias_name.is_some()
        {
            continue;
        }
        if !matches!(f.ret_ty, Type::Void) {
            continue;
        }
        let Some(b) = &f.body else { continue };
        if b.items.is_empty() {
            empty.insert(f.name.name.to_string());
        }
    }
    if empty.is_empty() {
        return;
    }
    for d in prog.decls.iter_mut() {
        let Decl::Func(f) = d else { continue };
        let Some(body) = &mut f.body else { continue };
        fold_empty_void_block(body, &empty);
    }
}

fn fold_empty_void_block(b: &mut Block, empty: &std::collections::HashSet<String>) {
    for it in &mut b.items {
        match it {
            BlockItem::Stmt(s) => fold_empty_void_stmt(s, empty),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    fold_empty_void_expr(init, empty);
                }
            },
            BlockItem::Decl(_) => {},
        }
    }
}

fn fold_empty_void_stmt(s: &mut Stmt, empty: &std::collections::HashSet<String>) {
    match s {
        Stmt::Expr { e, .. } => {
            if let Some(ph) = empty_void_call_placeholder(e, empty) {
                *e = ph;
            }
        },
        Stmt::Block { b, .. } => fold_empty_void_block(b, empty),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            fold_empty_void_expr(cond, empty);
            fold_empty_void_stmt(then_, empty);
            if let Some(el) = else_ {
                fold_empty_void_stmt(el, empty);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            // `While`/`Do` 的选择子是必有的 `Expr`（`For` 的才是 `Option`，下面单独一臂）。
            fold_empty_void_expr(cond, empty);
            fold_empty_void_stmt(body, empty);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(st) = init {
                fold_empty_void_stmt(st, empty);
            }
            if let Some(c) = cond {
                fold_empty_void_expr(c, empty);
            }
            if let Some(sp) = step {
                fold_empty_void_expr(sp, empty);
            }
            fold_empty_void_stmt(body, empty);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            fold_empty_void_expr(expr, empty);
            fold_empty_void_items(prelude, empty);
            for c in cases {
                fold_empty_void_block(&mut c.body, empty);
            }
        },
        Stmt::Label { stmt, .. } => fold_empty_void_stmt(stmt, empty),
        _ => {},
    }
}

fn fold_empty_void_items(items: &mut Vec<BlockItem>, empty: &std::collections::HashSet<String>) {
    for it in items {
        match it {
            BlockItem::Stmt(s) => fold_empty_void_stmt(s, empty),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    fold_empty_void_expr(init, empty);
                }
            },
            BlockItem::Decl(_) => {},
        }
    }
}

/// 表达式位置只往语句表达式里递：条件/选择子位置上的空体 void 调用不能拿 0 替
/// （那会改判据），递不进去就原样留着。
fn fold_empty_void_expr(e: &mut Expr, empty: &std::collections::HashSet<String>) {
    if let Expr::StmtExpr { block, .. } = e {
        fold_empty_void_block(block, empty);
    }
}

/// 整条表达式恰好是「对本 TU 空体 void 函数的调用」时返回它的替身（空语句的既有
/// 表示：值为 0 的 int 字面量），否则 None。
fn empty_void_call_placeholder(
    e: &Expr,
    empty: &std::collections::HashSet<String>,
) -> Option<Expr> {
    let Expr::Call {
        callee, args, span, ..
    } = e
    else {
        return None;
    };
    let Expr::Ident { name, .. } = callee.as_ref() else {
        return None;
    };
    if !empty.contains(name.name.as_str()) {
        return None;
    }
    for a in args {
        // 实参必须全是纯读：内核那一处传的止是 `extern s32 __ibt_endbr_seal[]` 这种
        // 数组名（地址常量），计算本身无副作用 ⇒ 连地址都不必留。
        if crate::semantics::discarded_value_needs_code(a) {
            return None;
        }
    }
    Some(Expr::Int {
        v: 0,
        span: span.clone(),
        ty: Type::Int,
    })
}

/// 调度位置：在 `function_inline` **之前**跑一次（另在内联后再跑一次兜底）。理由见
/// [`optimize_with_full_target`] 里那段实测：晚于内联时，`static inline` 桩的调用点已被
/// 换成读 `__inl0$rv` 嵌块临时量，这条 pass 就完全无从下手。
fn fold_const_return_calls(module: &mut Module) {
    let prog = module.source_mut();
    let mut consts: HashMap<String, Expr> = HashMap::new();
    // 【形参被提及、但返回值仍是编译期常量】的桩：返回表达式搬不过去（它引用了调用点
    // 没有的名字），可「值」本身在编译期就定死了。这一族以前被下面的 `mentions_local`
    // 整条挡掉，代价不是「少一个优化」而是**链接期未定义引用**：
    //
    //   `static inline bool is_rd_overutilized(struct rd *rd)
    //        { return !sched_energy_enabled() || READ_ONCE(rd->overutilized); }`
    //
    // `CONFIG_ENERGY_MODEL` 关时 `sched_energy_enabled()` 是 `return false` 桩 ⇒ `||`
    // 左侧恒真 ⇒ 返回值恒 1（C 语义里右操作数根本不求值，`const_eval` 的 `||` 也是短路
    // 所以它答得出 1）。代不回去的后果：`select_task_rq_fair` 里
    // `if (!is_rd_overutilized(this_rq()->rd))` 判不死 ⇒ `find_energy_efficient_cpu` →
    // `compute_energy` 一直有引用 ⇒ 链接期 `undefined reference to
    // 'sugov_effective_cpu_perf'`（它只有 `CONFIG_CPU_FREQ_GOV_SCHEDUTIL` 下才有定义）。
    //
    // 替体只放**整数值**：地址值（`return &a[3];`）搬过去就是「别的东西」，那一族仍由
    // 下面的 `mentions_local` 挡住（见 `index_ptr_base_double_index.c`）。
    let mut const_vals: HashMap<String, (i128, crate::ast::Type)> = HashMap::new();
    for d in prog.decls.iter() {
        let Decl::Func(f) = d else { continue };
        // 只认内部链接；返回类型限于整型/布尔/指针（结构体返回不是常量表达式，
        // `eval_full` 也判不出来，这里只是先把口径说窄）。
        if !f.is_static || f.is_extern || !is_scalar_result_for_stub(&f.ret_ty) {
            continue;
        }
        let Some(body) = &f.body else { continue };
        // 体不一定是「只有一条 return」：内核风格的桩几乎都带一行 `(void)bio;` 消
        // 未用形参警告（实测 `bio_has_integrity(struct biod *bio) { (void)bio;
        // return ((void *)0); }`）。前置语句只放行「`(void)<纯读>;`」—— 求值无可观察
        // 效果，整条跳过；带调用/赋值/volatile 的一律不算桩。
        let Some((last, front)) = body.items.split_last() else {
            continue;
        };
        if !front
            .iter()
            .all(|it| matches!(it, BlockItem::Stmt(s) if stmt_is_void_discard(s)))
        {
            continue;
        }
        let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = last else {
            continue;
        };
        // 用「返回表达式本身」做替体，不自己造节点：`return NULL;` 在 parser 里已经
        // 带了目标指针类型，自己拼 `Expr::Int` 反而会把类型弄窄。
        let foldable = matches!(
            const_eval::eval_full(e, false),
            Ok(crate::const_eval::ConstValue::Int(_))
                | Ok(crate::const_eval::ConstValue::Addr { .. })
        );
        // **替体不得引用被调方的形参/局部**：代回是「按文本搬表达式」，调用点根本
        // 没有那些名字（`static void *p_of(int **a) { return &a[3]; }` 的 `&a[3]` 搬到
        // 调用点就变成了别的东西）。实测代价：`tests/fixtures/opt/index_ptr_base_double_index.c`
        // `ckpt_of()` 被这么折掉后 -O1 运行即段错误（`eval_full` 对 `&a[3]` 会给出
        // `Addr{sym:"a",off:12}`，但它不是常量）。
        let mut local_names: std::collections::HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|i| i.name.to_string()))
            .collect();
        let mut decls: HashMap<String, usize> = HashMap::new();
        count_var_decls(&body.items, &mut decls);
        local_names.extend(decls.into_keys());
        let mentions_local = expr_mentions_name(e, &|n| local_names.contains(n));
        if foldable && !mentions_local {
            // `_Bool` 返回类型：调用点看到的是**转换后**的值（C11 6.3.1.2p1 的
            // `value != 0`），不是 `return` 表达式的原样。把 `return 512;` 搬过去
            // 会让调用点拿到 512，`!f()` 于是被折成假（-O1 起 `main` 直接
            // `mov $1, %eax`，gcc 为 rc=0）。替体换成归一化后的整数常量。
            if matches!(&f.ret_ty, crate::ast::Type::Bool) {
                if let Ok(crate::const_eval::ConstValue::Int(v)) = const_eval::eval_full(e, false) {
                    consts.insert(
                        f.name.name.to_string(),
                        Expr::Int {
                            v: if v != 0 { 1 } else { 0 },
                            span: crate::diagnostics::Span::point("", 0, 0),
                            ty: crate::ast::Type::Bool,
                        },
                    );
                    continue;
                }
            }
            consts.insert(f.name.name.to_string(), e.clone());
            continue;
        }
        // 值语境里「常量」的口径比 `eval_full` 严：它不仅要求整式可求值，还要求整式
        // **不带可观察效果**（`eval_full` 对赋值是宽松的，`(*p = 5) != 0` 会被算成 1）。
        // `const_eval_through_comma` 正是折叠层削逗号左侧 / 吸收 `&&`/`||` 用的同一条
        // 判据，方向必须一致，不能各定一套。
        // 允许「短路掉的那一侧」整段不参与求值（见 [`const_value_short_circuit`]）：
        // `READ_ONCE` 那种「类型带 volatile、但永远轮不到执行」的右操作数正是这一族。
        if mentions_local && is_int_scalar_ty(&f.ret_ty) {
            if let Some(v) = const_value_short_circuit(e) {
                // `_Bool` 返回类型：值语境里只有 0/1（C11 6.3.1.2p1），
                // 替体不能带 `return 512;` 的原始整数（同上面 consts 那一支）。
                let v = if matches!(&f.ret_ty, crate::ast::Type::Bool) && v != 0 {
                    1
                } else {
                    v
                };
                const_vals.insert(f.name.name.to_string(), (v, f.ret_ty.clone()));
            }
        }
    }
    if consts.is_empty() && const_vals.is_empty() {
        return;
    }
    for d in prog.decls.iter_mut() {
        if let Decl::Func(f) = d {
            if let Some(body) = &mut f.body {
                subst_const_calls_block(body, &consts, &const_vals);
            }
        }
    }
}

/// 这条实参是不是「结构上确定没有可观察效果」的纯读（白名单，不是「问
/// `expr_has_side_effects`」——那个谓词默认臂 `_ => false` 把 `StmtExpr`/内置函数也算成
/// 无副作用，拿它当「可以丢」的依据就是静默删掉一次求值）。
fn arg_is_trivial_pure(e: &Expr) -> bool {
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    matches!(
        e,
        Expr::Int { .. }
            | Expr::Char { .. }
            | Expr::Float { .. }
            | Expr::String { .. }
            | Expr::SizeofTy { .. }
            | Expr::AlignofTy { .. }
            | Expr::Ident { .. }
    )
}

fn is_int_scalar_ty(ty: &crate::ast::Type) -> bool {
    matches!(
        ty,
        crate::ast::Type::Bool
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

/// 常量桩允许的返回类型：整型/布尔/指针。指针那一条是实测驱动的（见
/// `fold_const_return_calls` 里的 `bio_integrity()` 例子）。
fn is_scalar_result_for_stub(ty: &crate::ast::Type) -> bool {
    is_int_scalar_ty(ty) || matches!(ty, crate::ast::Type::Ptr(_))
}

/// `(void)x;` 这种只为消未用警告的表达式语句：把操作数丢掉，求值无可观察效果。
/// 只认**纯读**操作数（复用 `arg_is_trivial_pure` 的白名单，它排除了 volatile），
/// 带调用/赋值/自增/内存写的都不算 —— 那些丢掉就会改语义。
fn stmt_is_void_discard(s: &Stmt) -> bool {
    let Stmt::Expr { e, .. } = s else {
        return false;
    };
    let Expr::Cast { ty, e: inner, .. } = e else {
        return false;
    };
    matches!(ty, crate::ast::Type::Void) && arg_is_trivial_pure(inner)
}

/// 常量桩替体的两张表：`exprs` 是「返回表达式可原样搬」的，`vals` 是「形参被提及、
/// 只能代值」的（见 `fold_const_return_calls` 的头注）。两张表只在这里成对流转，
/// 分开成两个独立参数会在某个递归点漏掉一个——那种错是静默的（少折一条）。
type ConstStubExprs = HashMap<String, Expr>;
type ConstStubVals = HashMap<String, (i128, crate::ast::Type)>;

fn subst_const_calls_block(b: &mut Block, consts: &ConstStubExprs, const_vals: &ConstStubVals) {
    for it in b.items.iter_mut() {
        match it {
            BlockItem::Stmt(s) => subst_const_calls_stmt(s, consts, const_vals),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    subst_const_calls_expr(e, consts, const_vals);
                }
            },
            // 嵌套函数（GNU C）的体不在调用方的语句树里，不递进去就没人换它里的调用。
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &mut f.body {
                    subst_const_calls_block(body, consts, const_vals);
                }
            },
            BlockItem::Decl(_) => {},
        }
    }
}

fn subst_const_calls_stmt(s: &mut Stmt, consts: &ConstStubExprs, const_vals: &ConstStubVals) {
    match s {
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            subst_const_calls_expr(e, consts, const_vals)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            subst_const_calls_expr(cond, consts, const_vals);
            subst_const_calls_stmt(then_, consts, const_vals);
            if let Some(el) = else_ {
                subst_const_calls_stmt(el, consts, const_vals);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            subst_const_calls_expr(cond, consts, const_vals);
            subst_const_calls_stmt(body, consts, const_vals);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                subst_const_calls_stmt(i, consts, const_vals);
            }
            if let Some(c) = cond {
                subst_const_calls_expr(c, consts, const_vals);
            }
            if let Some(st) = step {
                subst_const_calls_expr(st, consts, const_vals);
            }
            subst_const_calls_stmt(body, consts, const_vals);
        },
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            subst_const_calls_expr(expr, consts, const_vals);
            for it in prelude.iter_mut() {
                if let BlockItem::Stmt(st) = it {
                    subst_const_calls_stmt(st, consts, const_vals);
                }
            }
            for c in cases.iter_mut() {
                subst_const_calls_block(&mut c.body, consts, const_vals);
            }
        },
        Stmt::Block { b, .. } => subst_const_calls_block(b, consts, const_vals),
        Stmt::Label { stmt, .. } => subst_const_calls_stmt(stmt, consts, const_vals),
        Stmt::GotoIndirect { expr, .. } => subst_const_calls_expr(expr, consts, const_vals),
        _ => {},
    }
}

/// 臂表与 `fold_branches_in_expr` 保持同一份形状：两个 walker 覆盖不一致，就会出现
/// 「同一个构造一条路径看得到、另一条看不到」这种最难查的不对称（本轮已付过几次学费）。
fn subst_const_calls_expr(e: &mut Expr, consts: &ConstStubExprs, const_vals: &ConstStubVals) {
    // 【代值】形参在返回表达式里被提及的桩（`is_rd_overutilized` 一族）：表达式搬不过去，
    // 但返回值在编译期已定死。需要发代码的实参按原顺序留成逗号左侧（求值顺序与一次真
    // 调用一致），其余的丢掉——判据是 `discarded_value_needs_code`，与折叠层削逗号左侧
    // 同一条。丢不掉的（带赋值/自增/调用/volatile 读）就留着：那时条件判不成常量，
    // 只是「没折成」，语义仍然正确。
    if let Expr::Call {
        callee,
        args,
        span,
        ty,
    } = e
    {
        if let Expr::Ident { name, .. } = callee.as_ref() {
            if let Some((v, rty)) = const_vals.get(name.name.as_str()) {
                let mut out = Expr::Int {
                    v: *v,
                    span: span.clone(),
                    ty: rty.clone(),
                };
                // 与下面代表达式那条同一条理由：替体的类型可能与调用点不同。
                if out.ty() != *ty {
                    out = Expr::Cast {
                        ty: ty.clone(),
                        e: Box::new(out),
                        span: span.clone(),
                    };
                }
                for k in args
                    .iter()
                    .filter(|a| crate::semantics::discarded_value_needs_code(a))
                    .rev()
                {
                    out = Expr::Comma {
                        l: Box::new(k.clone()),
                        r: Box::new(out),
                        span: span.clone(),
                        ty: ty.clone(),
                    };
                }
                *e = out;
                return;
            }
        }
    }
    match e {
        Expr::Call {
            callee,
            args,
            span,
            ty,
        } => {
            subst_const_calls_expr(callee, consts, const_vals);
            for a in args.iter_mut() {
                subst_const_calls_expr(a, consts, const_vals);
            }
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if let Some(value) = consts.get(name.name.as_str()) {
                    let kept: Vec<Expr> = args
                        .iter()
                        .filter(|a| !arg_is_trivial_pure(a))
                        .cloned()
                        .collect();
                    let mut out = value.clone();
                    // 替体自己的类型可能与调用点不同（如桩返 `void *`、调用点要 `long`）：
                    // 套一层到原调用结果类型的转型，保持四周表达式的类型不变。
                    if out.ty() != *ty {
                        out = Expr::Cast {
                            ty: ty.clone(),
                            e: Box::new(out),
                            span: span.clone(),
                        };
                    }
                    for k in kept.into_iter().rev() {
                        out = Expr::Comma {
                            l: Box::new(k),
                            r: Box::new(out),
                            span: span.clone(),
                            ty: ty.clone(),
                        };
                    }
                    *e = out;
                }
            }
        },
        Expr::Assign { l, r, .. } | Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_const_calls_expr(l, consts, const_vals);
            subst_const_calls_expr(r, consts, const_vals);
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => subst_const_calls_expr(x, consts, const_vals),
        Expr::Index { arr, idx, .. } => {
            subst_const_calls_expr(arr, consts, const_vals);
            subst_const_calls_expr(idx, consts, const_vals);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            subst_const_calls_expr(cond, consts, const_vals);
            subst_const_calls_expr(then_, consts, const_vals);
            subst_const_calls_expr(else_, consts, const_vals);
        },
        Expr::VaArg { ap, .. } => subst_const_calls_expr(ap, consts, const_vals),
        Expr::StmtExpr { block, .. } => subst_const_calls_block(block, consts, const_vals),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    crate::ast::InitItem::Expr(x) => subst_const_calls_expr(x, consts, const_vals),
                    crate::ast::InitItem::Designated { value, .. } => {
                        subst_const_calls_expr(value, consts, const_vals)
                    },
                }
            }
        },
        _ => {},
    }
}

/// 把「可见值恒为一个整常量」的局部代回**条件与 switch 选择子**位置。
///
/// 现场理由（第二半，实测 `full27` 的 253 行里 A1 占 124）：`mm/shmem.c` 里
///     unsigned long suitable_orders = 0;
///     …
///     suitable_orders = shmem_suitable_orders(…);   /* 常量桩，已折成 0 */
///     while (suitable_orders) { …HPAGE_PMD_* 的 BUILD_BUG() 陷阱… }
/// 桩折成常量后还差这一步：常量的**落点是一个局部**，循环条件读的是变量而不是调用，
/// `fold_branches_stmt` 的 `const_eval::eval(cond)` 看不到 0 ⇒ 死循环删不掉。
///
/// 入选项（全满足才代回，且只代回条件/选择子这两类位置）：
///   1. 整型标量；非 `static`/`extern`/TLS/`cleanup`/`register`/带 asm 标号；非 volatile；
///   2. 声明在**函数体顶层**，且本函数里这个名字只声明一次（不遮蔽、不是形参）；
///   3. 初值就是一个整字面量 C；
///   4. 从不被取址、没出现在任何 asm 操作数里、没有 `++`/`--` 目标；
///   5. 每一次 `x = R` 的 R 都折成**同一个** C（shmem 的形状正是「声明时 0 + 赋常量桩返回值 0」）。
/// 这四条一起让「任何时刻读 x 都得到 C」成立，代回是等值改写，与读点在第几层块无关。
/// 那版条件位置代回被打回 10 条用例，缺的正是 4 与 5（并且它顺手动了 asm 代回时机）。
fn propagate_const_locals_in_conditions(module: &mut Module) {
    propagate_const_locals_in_program(module.source_mut());
}

// cprop 的块/项访问计数（仅 `DCC_CPROP_COUNT=1` 时打印）。一个块在 `subst_cprop_block`
// 里会被重复访问「轮数」次，而每轮又递归到全部嵌套块 —— 计数就是放大倍数的直接证据。
static CPROP_BLOCK_VISITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CPROP_ITEMS_VISITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`propagate_const_locals_in_conditions`] 的 `Program` 版：给 **sanitizer 插桩之前**
/// 那次提前调用用（那里只有 AST，还没构造 `Module`）。
///
/// 为什么插桩前非要先跑一次：KCOV 的 `-fsanitize-coverage=trace-cmp` 是 AST 层插桩，
/// 它看到 `__left == __right` 时取 `is_const_operand` 判断两侧是不是编译期常量 ——
/// 而 KUnit 的 `__left`/`__right` 此刻还是 Ident。不先代回，这对常量就被包成
/// `({ int __dcc_cmp_a = __left; …; call; __dcc_cmp_a == __dcc_cmp_b; })`，
/// 常量比较从此活到运行期（GCC 的 `sancov_pass` 排在优化之后，从不为常量比较发回调）。
/// 实测 `lib/tests/overflow_kunit.o` 的 `same_type_test` 因它长到 1.6 MB。
pub(crate) fn propagate_const_locals_in_program(prog: &mut crate::ast::Program) {
    let trace = std::env::var_os("DCC_CPROP_TRACE").is_some();
    CPROP_BLOCK_VISITS.store(0, std::sync::atomic::Ordering::Relaxed);
    CPROP_ITEMS_VISITS.store(0, std::sync::atomic::Ordering::Relaxed);
    let t_pass = std::time::Instant::now();
    let fn_count = std::sync::atomic::AtomicUsize::new(0);
    crate::optimize::par::par_for_decls(&mut prog.decls, |decl| {
        let Decl::Func(f) = decl else { return };
        // 形参名先离开 `f.body` 的可变借用拿出来（两者同时借同一个对象会撞 borrowck），
        // 并且只拿名字：后面的候选判据只问「这个名字是不是形参」。
        let param_names: std::collections::HashSet<String> = f
            .params
            .iter()
            .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
            .collect();
        let Some(body) = &mut f.body else { return };
        // 本 pass 不改控制流，只在条件/选择子里做等值替换；要定位哪个函数被改过，
        // 开 `DCC_OPT_SKIP=propagate_const_locals_in_conditions` 对比产物就够了。
        let fname = f.name.name.to_string();
        let t_fn = std::time::Instant::now();
        fn_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ch = propagate_one_func(body, &param_names);
        if trace {
            eprintln!("[cprop] fn={fname} dt={}ms changed={ch}", t_fn.elapsed().as_millis());
        }
    });
    if std::env::var_os("DCC_CPROP_COUNT").is_some() {
        eprintln!(
            "[cprop-count] fns={} blocks={} items={} dt={}ms",
            fn_count.load(std::sync::atomic::Ordering::Relaxed),
            CPROP_BLOCK_VISITS.load(std::sync::atomic::Ordering::Relaxed),
            CPROP_ITEMS_VISITS.load(std::sync::atomic::Ordering::Relaxed),
            t_pass.elapsed().as_millis()
        );
    }
}

fn propagate_function_pointer_locals(module: &mut Module) -> bool {
    let mut any = false;
    for decl in &mut module.source_mut().decls {
        let Decl::Func(f) = decl else { continue };
        let Some(body) = &mut f.body else { continue };
        if block_mentions_goto_or_label(&body.items) {
            continue;
        }
        let mut decl_counts = HashMap::new();
        count_var_decls(&body.items, &mut decl_counts);
        let mut writes = HashMap::new();
        let mut addr_taken = std::collections::HashSet::new();
        let mut asm_mentioned = std::collections::HashSet::new();
        let mut incdec = std::collections::HashSet::new();
        scan_copy_facts_items(
            &body.items,
            &mut writes,
            &mut addr_taken,
            &mut asm_mentioned,
            &mut incdec,
        );
        let mut cands: HashMap<String, Expr> = HashMap::new();
        for it in &body.items {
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
                || !matches!(&v.ty, Type::Ptr(q) if matches!(&q.base, Type::Func(..)))
                || decl_counts.get(v.name.name.as_str()).copied().unwrap_or(0) != 1
                || addr_taken.contains(v.name.name.as_str())
                || asm_mentioned.contains(v.name.name.as_str())
                || incdec.contains(v.name.name.as_str())
                || writes
                    .get(v.name.name.as_str())
                    .is_some_and(|w| !w.is_empty())
            {
                continue;
            }
            let Some(init) = &v.init else { continue };
            if !matches!(
                init,
                Expr::Ident {
                    ty: Type::Func(..),
                    ..
                }
            ) {
                continue;
            }
            cands.insert(
                v.name.name.to_string(),
                Expr::Cast {
                    ty: v.ty.clone(),
                    e: Box::new(init.clone()),
                    span: v.span.clone(),
                },
            );
        }
        if cands.is_empty() {
            continue;
        }
        let empty = HashMap::new();
        let clean = std::collections::HashSet::new();
        any |= subst_cprop_items(&mut body.items, &cands, &empty, &empty, &clean);
    }
    any
}

/// 单赋值的局部复制传播。
///
/// `int b; … b = a;` 之后读 `b` 与读 `a` 等值（b 全函数唯一写、a 在函数内
/// 不可写）。代回后 `a == b` 变成 `a == a`，`ast_cmp_fold` 判恒等、死分支里的
/// `link_error` 随之消失（tree-ssa/pr20913 的整条链就靠这一步接上）。
/// 只在 `propagate_const_stores_forward` 的不动点里跑：第一轮删掉死分支后，
/// 另一个局部才露出「唯一写」（pr20913 的 x 在 `else` 里还有一次写）。
fn propagate_copy_locals(module: &mut Module) -> bool {
    let mut any = false;
    for decl in &mut module.source_mut().decls {
        let Decl::Func(f) = decl else { continue };
        let params: Vec<(String, crate::ast::Type, Span, bool)> = f
            .params
            .iter()
            .filter_map(|p| {
                p.name.as_ref().map(|id| {
                    (id.name.to_string(), p.ty.clone(), p.span.clone(), p.quals.is_volatile())
                })
            })
            .collect();
        let Some(body) = &mut f.body else { continue };
        let param_names: std::collections::HashSet<String> =
            params.iter().map(|(n, _, _, _)| n.clone()).collect();
        any |= propagate_copy_locals_in_block(body, &param_names, &params);
    }
    any
}

fn propagate_copy_locals_in_block(
    body: &mut Block,
    param_names: &std::collections::HashSet<String>,
    params: &[(String, crate::ast::Type, Span, bool)],
) -> bool {
    // `goto` 可以跳过赋值、让读点看到旧值：整函数放弃。
    if block_mentions_goto_or_label(&body.items) {
        return false;
    }
    let mut decl_counts: HashMap<String, usize> = HashMap::new();
    count_var_decls(&body.items, &mut decl_counts);
    let mut writes: HashMap<String, Vec<Expr>> = HashMap::new();
    let mut addr_taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut asm_mentioned: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut incdec: std::collections::HashSet<String> = std::collections::HashSet::new();
    scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    // 稳定名字：形参或本函数局部，且本函数内没有写、没取址、不进 asm。
    // 全局变量不在两张名单里：一次调用就可能改它，不能当「读点值不变」。
    // 还要全函数无歧义：与形参同名的局部声明会让按名分析把两者混成一条，
    // 且把 `b` 代成 `t` 的读点落进遮蔽块时会绑到另一个 `t`。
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
                && !addr_taken.contains(*n)
                && !asm_mentioned.contains(*n)
                && !incdec.contains(*n)
                && writes.get(*n).is_none_or(|w| w.is_empty())
        })
        .cloned()
        .collect();
    let mut cands: HashMap<String, Expr> = HashMap::new();
    for it in &body.items {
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
            || decl_counts.get(v.name.name.as_str()).copied().unwrap_or(0) != 1
            || param_names.contains(v.name.name.as_str())
            || addr_taken.contains(v.name.name.as_str())
            || asm_mentioned.contains(v.name.name.as_str())
            || incdec.contains(v.name.name.as_str())
        {
            continue;
        }
        let name = v.name.name.to_string();
        let w = writes
            .get(name.as_str())
            .map(|w| w.as_slice())
            .unwrap_or(&[]);
        let rhs = match (&v.init, w) {
            // 声明初始化的写在声明处顺序执行，作用域从声明开始 ⇒ 所有读都在写后。
            (Some(init), []) => init.clone(),
            // 无初始化的唯一写必须位于函数体顶层且写前无读，否则读点可能看到
            // 未初始化值（`int v; if (c) v = 1; use(v);`）。
            (None, [only]) if top_write_before_reads(&body.items, &name) => only.clone(),
            _ => continue,
        };
        if !copy_rhs_ok(&rhs, &stable, &name) {
            continue;
        }
        // 对象里躺的是**按声明类型转换后**的值（`char c; int a; c = a;` 读 c 得窄化后的
        // 值），读点替成原表达式时要补一层到声明类型的转型。
        let mut val = rhs;
        if val.ty() != v.ty {
            val = Expr::Cast {
                ty: v.ty.clone(),
                e: Box::new(val),
                span: v.span.clone(),
            };
        }
        cands.insert(name.to_string(), val);
    }
    // 形参被唯一赋值（pr20913 的 `b = a;`）也是一次复制：写点必须是函数体首条语句，
    // 它之前的声明初值不读这个名字 —— 这样每个读点都落在写之后。同名局部声明
    // （遮蔽）会让按名收集的写/读分不清是两个对象，直接放弃。
    for (name, ty, span, is_volatile) in params {
        if !is_int_scalar_for_cprop(ty)
            || *is_volatile
            || crate::ast::type_has_volatile(ty)
            || decl_counts.get(name).copied().unwrap_or(0) != 0
            || addr_taken.contains(name)
            || asm_mentioned.contains(name)
            || incdec.contains(name)
        {
            continue;
        }
        let w = writes.get(name).map(|w| w.as_slice()).unwrap_or(&[]);
        let [only] = w else { continue };
        if !top_write_before_reads(&body.items, name) || !copy_rhs_ok(only, &stable, name) {
            continue;
        }
        let mut val = only.clone();
        if val.ty() != *ty {
            val = Expr::Cast {
                ty: ty.clone(),
                e: Box::new(val),
                span: span.clone(),
            };
        }
        cands.insert(name.clone(), val);
    }
    if cands.is_empty() {
        return false;
    }
    let clean: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 同一张表要同时传给两个参数：形参候选（`b = a`）不在声明列表里，只能靠
    // `visible` 的初始作用域；局部候选（`x`）在声明处理时只从 `here`/`cands` 取，
    // 走 `visible` 会被那句 `scope.remove` 打掉。
    subst_cprop_block(&mut body.items, &cands, &cands, &clean)
}

/// 候选的「写点支配所有读点」判据：唯一写必须是函数体顶层直接项，且写点
/// 之前没有读这个名字。写点埋在条件/循环里时无法证明每个读点看到的是写后
/// 的值，直接放弃。
fn top_write_before_reads(items: &[BlockItem], name: &str) -> bool {
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    if expr_reads_name(init, name) {
                        return false;
                    }
                }
            },
            BlockItem::Stmt(Stmt::Expr {
                e: Expr::Assign { l, .. },
                ..
            }) if matches!(l.as_ref(), Expr::Ident { name: n, .. } if n.name == name) => {
                return true;
            },
            BlockItem::Stmt(s) => {
                let mut idents = std::collections::HashSet::new();
                collect_stmt_idents(s, &mut idents);
                if idents.contains(name) {
                    return false;
                }
            },
            _ => {},
        }
    }
    false
}

/// 表达式里有没有对 `name` 的读（保守：`sizeof` 里的名字也算）。
fn expr_reads_name(e: &Expr, name: &str) -> bool {
    let mut idents = std::collections::HashSet::new();
    collect_expr_idents(e, &mut idents);
    idents.contains(name)
}

/// 复制候选的右值判据：只含整数常量、稳定变量与纯运算，读它永远等值且无副作用。
fn copy_rhs_ok(e: &Expr, stable: &std::collections::HashSet<String>, self_name: &str) -> bool {
    match e {
        Expr::Int { .. } | Expr::Char { .. } => true,
        Expr::Ident { name, .. } => {
            name.name != self_name
                && stable.contains(name.name.as_str())
                && !crate::ast::type_has_volatile(&e.ty())
                && is_int_scalar_for_cprop(&e.ty())
        },
        Expr::Unary { e: x, .. } => copy_rhs_ok(x, stable, self_name),
        Expr::Cast { ty, e: x, .. } => {
            is_int_scalar_for_cprop(ty) && copy_rhs_ok(x, stable, self_name)
        },
        Expr::Binop { l, r, .. } => {
            copy_rhs_ok(l, stable, self_name) && copy_rhs_ok(r, stable, self_name)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            copy_rhs_ok(cond, stable, self_name)
                && copy_rhs_ok(then_, stable, self_name)
                && copy_rhs_ok(else_, stable, self_name)
        },
        // 不求值，也不读内存。
        Expr::SizeofExpr { .. } | Expr::AlignofExpr { .. } => true,
        _ => false,
    }
}

// ---- 直线内存转发：store → load ----

/// 一次存储建立的**记忆化事实值**：只收「读它永远等值」的两形态。
///
/// `Lit` 里的常量已经按左值类型做过 C 整数转换（`char` 字段存 300 后读到的是
/// 44），代回时按左值类型物化，四周的提升/截断与一次真实读完全一致。
#[derive(Clone, PartialEq)]
enum MemVal {
    Lit(i128, crate::ast::Type),
    Float(crate::ast::FloatConst, crate::ast::Type),
    Stable(String, crate::ast::Type),
}

struct FwdCtx {
    stable: std::collections::HashSet<String>,
    decl_counts: HashMap<String, usize>,
    param_names: std::collections::HashSet<String>,
    /// 标量类型丢限定符，volatile 只能从声明面收：本地/形参/全局一网打尽。
    volatile_names: std::collections::HashSet<String>,
    addr_taken: std::collections::HashSet<String>,
    asm_mentioned: std::collections::HashSet<String>,
    automatic_names: std::collections::HashSet<String>,
    pointer_targets: HashMap<String, std::collections::HashSet<String>>,
    fresh_pointers: std::collections::HashSet<String>,
    call_exposed: std::collections::HashSet<String>,
    opaque_call: bool,
    /// 本 TU 的「非 distinct 符号」基线集合。整个 pass 内不变，用 `Rc` 共享；
    /// 调用点判据是 `基线 ∪ 本函数增量`（见 `nondistinct_extra`）。
    nondistinct_symbols: std::rc::Rc<std::collections::HashSet<String>>,
    /// 本函数新登记的 asm 提及 / static 别名（通常为空）。旧写法把基线整体
    /// `clone()` 进每个函数：`fair.i -O1` 实测 1647 次 clone 共 215 ms（占该 pass 57%）。
    nondistinct_extra: std::collections::HashSet<String>,
    strict_aliasing: bool,
    var_types: HashMap<String, Type>,
}

/// 成员访问的 (是否联合体, 是否位域, 是否 volatile)；类型解析不出来就 None
/// （按「形状未知」处理：不记事实、不代读）。
fn member_info(base: &Expr, is_arrow: bool, name: &str) -> Option<(bool, bool, bool)> {
    let bt = base.ty();
    let agg = if is_arrow {
        match bt {
            crate::ast::Type::Ptr(q) => q.base.clone(),
            _ => return None,
        }
    } else {
        bt
    };
    let (is_union, fields) = match &agg {
        crate::ast::Type::Struct(_, f, ..) => (false, f),
        crate::ast::Type::Union(_, f, ..) => (true, f),
        _ => return None,
    };
    let f = fields.iter().find(|f| f.name == name)?;
    Some((
        is_union,
        f.bit_width.is_some(),
        f.quals.is_volatile() || crate::ast::type_has_volatile(&f.ty),
    ))
}

/// `e` 作为左值访问时会不会触到 volatile：沿基对象与指针链看限定符。
fn lval_volatile(e: &Expr, ctx: &FwdCtx) -> bool {
    match e {
        Expr::Ident { name, .. } => ctx.volatile_names.contains(name.name.as_str()),
        Expr::Deref { e: p, .. } => crate::ast::type_has_volatile(&p.ty()) || lval_volatile(p, ctx),
        Expr::Index { arr, .. } => {
            crate::ast::type_has_volatile(&arr.ty()) || lval_volatile(arr, ctx)
        },
        Expr::Member {
            expr,
            field,
            is_arrow,
            ..
        } => {
            let member_vol = member_info(expr, *is_arrow, &field.name).is_some_and(|(_, _, v)| v);
            member_vol || crate::ast::type_has_volatile(&expr.ty()) || lval_volatile(expr, ctx)
        },
        _ => false,
    }
}

/// 左值键：`#x` / `#x.f` / `*#p` / `#a[3]`。同形即同址；下标不是编译期常量、
/// 或形状不认识（`*(p+1)`、`f()->a`、位域、成员类型解析不了）就返回 None ——
/// 那次存储按「位置未知」处理。联合体成员用 `|` 分隔（见 [`mem_keys_disjoint`]）。
fn mem_lval_key(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(format!("#{}", name.name)),
        Expr::Member {
            expr,
            field,
            is_arrow,
            ..
        } => {
            // 位域读出来是按宽度截断的，`mv_convert` 只管类型转换：不记。
            let (is_union, bitfield, _) = member_info(expr, *is_arrow, &field.name)?;
            if bitfield {
                return None;
            }
            let base = mem_lval_key(expr)?;
            let base = if *is_arrow { format!("*{base}") } else { base };
            let sep = if is_union { '|' } else { '.' };
            Some(format!("{base}{sep}{}", field.name))
        },
        Expr::Deref { e, .. } => Some(format!("*{}", mem_lval_key(e)?)),
        Expr::Index { arr, idx, .. } => {
            // 常量下标照旧；符号下标只允许简单标识符，并以 `$name` 与数字下标区分。
            // 这使直线循环体里 `f[i] = 1; if (f[i] != 1)` 的同迭代转发成立
            // （ssa-dce-7）；下标变量被写时 `mem_invalidate_lval` 会清掉含 `$name` 的键。
            let i = match const_eval::eval(idx) {
                Ok(v) => v.to_string(),
                Err(_) => match idx.as_ref() {
                    Expr::Ident { name, .. } => format!("${}", name.name),
                    _ => return None,
                },
            };
            let base = mem_lval_key(arr)?;
            if arr.ty().is_ptr() {
                Some(format!("*{base}[{i}]"))
            } else {
                Some(format!("{base}[{i}]"))
            }
        },
        _ => None,
    }
}

fn mem_lval_span(e: &Expr) -> Span {
    match e {
        Expr::Ident { span, .. }
        | Expr::Member { span, .. }
        | Expr::Deref { span, .. }
        | Expr::Index { span, .. } => span.clone(),
        _ => Span::point("", 0, 0),
    }
}

fn mem_direct_key_root(key: &str) -> Option<&str> {
    let body = key.strip_prefix('#')?;
    let end = body.find(['.', '[', '|']).unwrap_or(body.len());
    Some(&body[..end])
}

fn mem_direct_lval_root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Ident { name, .. } => Some(&name.name),
        Expr::Index { arr, .. } if !arr.ty().is_ptr() => mem_direct_lval_root(arr),
        Expr::Member {
            expr,
            is_arrow: false,
            ..
        } => mem_direct_lval_root(expr),
        _ => None,
    }
}

/// 两个键是否**一定不重叠**：同一基对象上在非联合成员处分叉（`#s.a` vs
/// `#s.b`）。一方是另一方的前缀（`#s` vs `#s.a`）、分叉点落在联合体那一层、
/// 或基对象不同时按可能重叠处理；不同直接对象的证明在 [`mem_update_facts`]。
fn mem_keys_disjoint(a: &str, b: &str) -> bool {
    fn split(k: &str) -> (&str, Vec<&str>) {
        let mut it = k.split('.');
        let base = it.next().unwrap_or("");
        (base, it.collect())
    }
    let (ba, fa) = split(a);
    let (bb, fb) = split(b);
    if ba != bb || fa.is_empty() || fb.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < fa.len() && i < fb.len() && fa[i] == fb[i] {
        i += 1;
    }
    if i == fa.len() || i == fb.len() {
        return false;
    }
    !fa[i].contains('|') && !fb[i].contains('|')
}

fn mem_direct_roots_disjoint(a: &str, b: &str, ctx: &FwdCtx) -> bool {
    let (Some(ra), Some(rb)) = (mem_direct_key_root(a), mem_direct_key_root(b)) else {
        return false;
    };
    if ra == rb {
        return false;
    }
    let a_auto = ctx.automatic_names.contains(ra) || ctx.param_names.contains(ra);
    let b_auto = ctx.automatic_names.contains(rb) || ctx.param_names.contains(rb);
    match (a_auto, b_auto) {
        (true, true) => !ctx.asm_mentioned.contains(ra) && !ctx.asm_mentioned.contains(rb),
        (true, false) => !ctx.asm_mentioned.contains(ra),
        (false, true) => !ctx.asm_mentioned.contains(rb),
        (false, false) => {
            !ctx.nondistinct_symbols.contains(ra)
                && !ctx.nondistinct_extra.contains(ra)
                && !ctx.nondistinct_symbols.contains(rb)
                && !ctx.nondistinct_extra.contains(rb)
        },
    }
}

fn mem_indirect_key_root(key: &str) -> Option<&str> {
    let body = key.strip_prefix('*')?.strip_prefix('#')?;
    let end = body.find(['.', '[', '|']).unwrap_or(body.len());
    Some(&body[..end])
}

fn mem_contains_may_alias(ty: &Type, depth: u8) -> bool {
    if depth > 16 || ty.is_may_alias() {
        return true;
    }
    match ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => fields
            .iter()
            .any(|f| mem_contains_may_alias(&f.ty, depth + 1)),
        Type::Array(elem, _) => mem_contains_may_alias(&elem.base, depth + 1),
        _ => false,
    }
}

/// 普通记录指针与标量的访问使用不同别名集；字符和 may_alias 记录必须继续保守处理。
fn mem_strict_alias_disjoint(a: &str, b: &str, ctx: &FwdCtx) -> bool {
    if !ctx.strict_aliasing {
        return false;
    }
    let (direct_key, indirect_key) =
        if mem_direct_key_root(a).is_some() && mem_indirect_key_root(b).is_some() {
            (a, b)
        } else if mem_direct_key_root(b).is_some() && mem_indirect_key_root(a).is_some() {
            (b, a)
        } else {
            return false;
        };
    let (Some(direct_root), Some(indirect_root)) =
        (mem_direct_key_root(direct_key), mem_indirect_key_root(indirect_key))
    else {
        return false;
    };
    let Some(direct_ty) = ctx.var_types.get(direct_root) else {
        return false;
    };
    if !is_int_scalar_for_cprop(direct_ty)
        || matches!(direct_ty, Type::Char | Type::SChar | Type::UChar)
    {
        return false;
    }
    let Some(Type::Ptr(pointee)) = ctx.var_types.get(indirect_root) else {
        return false;
    };
    matches!(&pointee.base, Type::Struct(..) | Type::Union(..))
        && !mem_contains_may_alias(&pointee.base, 0)
}

/// 值表达式能不能当事实值：整常量（按左值类型转换）、浮点常量或全函数不改变的整型标量名。
fn mem_value_of(e: &Expr, lty: &crate::ast::Type, ctx: &FwdCtx) -> Option<MemVal> {
    if crate::ast::type_has_volatile(lty) {
        return None;
    }
    let float_ty = matches!(lty, Type::Float | Type::Double | Type::LongDouble | Type::Float128);
    if !float_ty && !is_int_scalar_for_cprop(lty) {
        return None;
    }
    match e {
        Expr::Int { v, .. } | Expr::Char { v, .. } if float_ty => {
            Some(MemVal::Float(crate::ast::FloatConst::from_int(lty, *v), lty.clone()))
        },
        Expr::Float { c, .. } if float_ty => Some(MemVal::Float(c.coerce_to(lty), lty.clone())),
        Expr::Int { v, .. } | Expr::Char { v, .. } => {
            Some(MemVal::Lit(mv_convert(*v, lty), lty.clone()))
        },
        Expr::Ident { name, ty, .. } => (ctx.stable.contains(name.name.as_str())
            && !ctx.volatile_names.contains(name.name.as_str())
            && crate::ast::type_equal(ty, lty))
        .then(|| MemVal::Stable(name.name.to_string(), lty.clone())),
        // 调用方已经把已知读代换成常量后，右值可能变成 `21 + 21` 这类纯算术。
        // 不在这一层折掉就会把刚证出的成员事实清成 unknown（ssa-ccp-12）。
        _ if !float_ty => const_eval::eval(e)
            .ok()
            .map(|v| MemVal::Lit(mv_convert(v, lty), lty.clone())),
        _ => None,
    }
}

fn mem_val_expr(v: &MemVal, span: &Span) -> Expr {
    match v {
        MemVal::Lit(c, ty) => Expr::Int {
            v: *c,
            span: span.clone(),
            ty: ty.clone(),
        },
        MemVal::Float(c, ty) => Expr::Float {
            c: *c,
            span: span.clone(),
            ty: ty.clone(),
        },
        MemVal::Stable(name, ty) => Expr::Ident {
            name: crate::ast::Ident {
                name: name.clone().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: ty.clone(),
        },
    }
}

/// 记下「键 `k` 现在是 `nv`」，并丢掉所有可能被这次存储改到的旧事实。
/// 可能重叠的两个键只有在**存的是同一个值**时才能保留：`*p = 1; *q = 1;`
/// 之后读 `*p` 仍是 1（ssa-fre-61 test1）。联合体成员不享受这条：两个成员在
/// 字节上的偏移/宽度可以不同，等值不代表同字节。
fn mem_update_facts(
    facts: &mut HashMap<String, MemVal>,
    k: &str,
    nv: Option<MemVal>,
    ctx: &FwdCtx,
) {
    let dead: Vec<String> = facts
        .iter()
        .filter(|(key, val)| key.as_str() != k && !mem_keep_on_store(key, val, k, &nv, ctx))
        .map(|(key, _)| key.clone())
        .collect();
    for d in dead {
        facts.remove(&d);
    }
    match nv {
        Some(v) => {
            facts.insert(k.to_string(), v);
        },
        None => {
            facts.remove(k);
        },
    }
}

fn mem_fresh_allocation_disjoint(old_key: &str, new_key: &str, ctx: &FwdCtx) -> bool {
    // 新分配对象不会覆盖调用前仍有效的形参对象。
    let (Some(old_pointer), Some(new_pointer)) =
        (mem_indirect_key_root(old_key), mem_indirect_key_root(new_key))
    else {
        return false;
    };
    old_pointer != new_pointer
        && ctx.param_names.contains(old_pointer)
        && ctx.stable.contains(old_pointer)
        && ctx.fresh_pointers.contains(new_pointer)
}

fn mem_fresh_fresh_disjoint(a: &str, b: &str, ctx: &FwdCtx) -> bool {
    let (Some(old_pointer), Some(new_pointer)) =
        (mem_indirect_key_root(a), mem_indirect_key_root(b))
    else {
        return false;
    };
    old_pointer != new_pointer
        && ctx.fresh_pointers.contains(old_pointer)
        && ctx.fresh_pointers.contains(new_pointer)
}

fn mem_automatic_param_disjoint(a: &str, b: &str, ctx: &FwdCtx) -> bool {
    let (direct_key, indirect_key) =
        if mem_direct_key_root(a).is_some() && mem_indirect_key_root(b).is_some() {
            (a, b)
        } else if mem_direct_key_root(b).is_some() && mem_indirect_key_root(a).is_some() {
            (b, a)
        } else {
            return false;
        };
    let (Some(local), Some(param)) =
        (mem_direct_key_root(direct_key), mem_indirect_key_root(indirect_key))
    else {
        return false;
    };
    // 入参指针不可能指向本次调用才创建的自动对象；形参变量本身被改写或取址时不推断。
    ctx.automatic_names.contains(local)
        && !ctx.asm_mentioned.contains(local)
        && ctx.param_names.contains(param)
        && ctx.stable.contains(param)
}

fn mem_keep_on_store(
    old_key: &str,
    old_val: &MemVal,
    new_key: &str,
    nv: &Option<MemVal>,
    ctx: &FwdCtx,
) -> bool {
    if mem_direct_roots_disjoint(old_key, new_key, ctx)
        || mem_keys_disjoint(old_key, new_key)
        || mem_strict_alias_disjoint(old_key, new_key, ctx)
        || mem_automatic_param_disjoint(old_key, new_key, ctx)
        || mem_fresh_allocation_disjoint(old_key, new_key, ctx)
        || mem_fresh_fresh_disjoint(old_key, new_key, ctx)
    {
        return true;
    }
    matches!(nv, Some(v) if v == old_val) && !old_key.contains('|') && !new_key.contains('|')
}

/// 表达式里有没有**不透明副作用**：调用、asm、嵌套赋值/自增、语句表达式、
/// va_arg。有就把它之前建立的事实整表作废（读发生在副作用之前，代换仍然有效）。
fn expr_side_effects(e: &Expr) -> bool {
    match e {
        Expr::Call { .. }
        | Expr::AsmExpr { .. }
        | Expr::Assign { .. }
        | Expr::StmtExpr { .. }
        | Expr::VaArg { .. }
        | Expr::PreInc { .. }
        | Expr::PreDec { .. }
        | Expr::PostInc { .. }
        | Expr::PostDec { .. } => true,
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => expr_side_effects(l) || expr_side_effects(r),
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_side_effects(cond) || expr_side_effects(then_) || expr_side_effects(else_),
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => expr_side_effects(x),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => expr_side_effects(x),
                InitItem::Designated { value, .. } => expr_side_effects(value),
            })
        },
        _ => false,
    }
}

/// 读位置代换：命中事实的左值读整棵换成事实值；其余逐层下探。
fn mem_subst_reads(e: &mut Expr, facts: &HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    if let Some(k) = mem_lval_key(e) {
        if let Some(v) = facts.get(&k) {
            if !lval_volatile(e, ctx) {
                *e = mem_val_expr(v, &mem_lval_span(e));
                return true;
            }
        }
    }
    match e {
        // `&lval` 的操作数是左值指示符，不是读：只替换其中基指针/下标的读。
        Expr::AddrOf { e: x, .. } => mem_subst_designator(x, facts, ctx),
        Expr::Assign { l, r, .. } => {
            let ch = mem_subst_designator(l, facts, ctx);
            ch | mem_subst_reads(r, facts, ctx)
        },
        Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => mem_subst_designator(x, facts, ctx),
        // 内联汇编的操作数要原样保留（约束语法）；语句块里的语句走语句 walker 才能
        // 跟踪存储，这里不代 —— 调用方按「有副作用」清表。
        Expr::AsmExpr { .. } | Expr::StmtExpr { .. } => false,
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            let ch = mem_subst_reads(l, facts, ctx);
            ch | mem_subst_reads(r, facts, ctx)
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::VaArg { ap: x, .. } => mem_subst_reads(x, facts, ctx),
        Expr::Member { expr: x, .. } => mem_subst_reads(x, facts, ctx),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let ch = mem_subst_reads(cond, facts, ctx);
            ch | mem_subst_reads(then_, facts, ctx) | mem_subst_reads(else_, facts, ctx)
        },
        Expr::Call { callee, args, .. } => {
            // `__builtin_constant_p` 是**语法查询**：实参被代成常量就换了一个答案
            // （答案由 ipa_modref 按语法与证明决定：源码局部的常量初值 -O0 答 0、
            // -O1 起答 1，代回后一律答 1）。
            if matches!(
                callee.as_ref(),
                Expr::Ident { name, .. } if name.name == "__builtin_constant_p"
            ) {
                return false;
            }
            let mut ch = mem_subst_reads(callee, facts, ctx);
            for a in args {
                ch |= mem_subst_reads(a, facts, ctx);
            }
            ch
        },
        Expr::Index { arr, idx, .. } => {
            let ch = mem_subst_reads(arr, facts, ctx);
            ch | mem_subst_reads(idx, facts, ctx)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            let mut ch = false;
            for it in inits {
                match it {
                    InitItem::Expr(x) => ch |= mem_subst_reads(x, facts, ctx),
                    InitItem::Designated { value, .. } => ch |= mem_subst_reads(value, facts, ctx),
                }
            }
            ch
        },
        _ => false,
    }
}

/// 左值指示符位置：对象本身不代（写目标不是读），只替换基指针/下标的读。
fn mem_subst_designator(e: &mut Expr, facts: &HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    match e {
        Expr::Ident { .. } => false,
        Expr::Member { expr, .. } => mem_subst_designator(expr, facts, ctx),
        Expr::Deref { e: x, .. } => mem_subst_reads(x, facts, ctx),
        Expr::Index { arr, idx, .. } => {
            let ch = mem_subst_reads(arr, facts, ctx);
            ch | mem_subst_reads(idx, facts, ctx)
        },
        _ => false,
    }
}

fn mem_join(a: &HashMap<String, MemVal>, b: &HashMap<String, MemVal>) -> HashMap<String, MemVal> {
    a.iter()
        .filter(|(k, v)| b.get(k.as_str()) == Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn type_has_pointer(ty: &Type, depth: u8) -> bool {
    if depth > 16 {
        return true;
    }
    match ty {
        Type::Ptr(_) => true,
        Type::Array(elem, _) => type_has_pointer(&elem.base, depth + 1),
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => fields
            .iter()
            .any(|field| type_has_pointer(&field.ty, depth + 1)),
        Type::Complex(elem)
        | Type::Imaginary(elem)
        | Type::Atomic(elem)
        | Type::Vector(elem, _) => type_has_pointer(&elem.base, depth + 1),
        _ => false,
    }
}

fn is_fresh_allocation_value(e: &Expr, allocation_functions: &HashSet<String>) -> bool {
    let mut e = e;
    while let Expr::Cast { e: inner, .. } = e {
        e = inner;
    }
    let Expr::Call { callee, .. } = e else {
        return false;
    };
    let Expr::Ident { name, .. } = callee.as_ref() else {
        return false;
    };
    // 内建 malloc 在 AST 里的 callee 仍是隐式 Int 标识符；显式声明的 malloc
    // 则是 Func。两者都收，但不能把同名局部函数指针变量误当分配函数。
    let ty_ok = matches!(callee.ty(), Type::Func(..))
        || (matches!(callee.ty(), Type::Int) && name.name.starts_with("__builtin_"));
    allocation_functions.contains(name.name.as_str()) && ty_ok
}

fn pointer_value_targets(
    e: &Expr,
    targets: &HashMap<String, HashSet<String>>,
    seen: &mut HashSet<String>,
) -> Option<HashSet<String>> {
    match e {
        Expr::AddrOf { e: inner, .. } => match inner.as_ref() {
            Expr::Ident { name, .. } if !type_has_pointer(&inner.ty(), 0) => {
                Some(HashSet::from([name.name.to_string()]))
            },
            _ => None,
        },
        Expr::Cast { ty, e, .. } => {
            if ty.is_ptr() && (!e.ty().is_ptr() || !crate::ast::type_equal(ty, &e.ty())) {
                None
            } else {
                pointer_value_targets(e, targets, seen)
            }
        },
        Expr::Cond { then_, else_, .. } => {
            let mut out = pointer_value_targets(then_, targets, seen)?;
            out.extend(pointer_value_targets(else_, targets, seen)?);
            Some(out)
        },
        Expr::Ident { name, ty, .. } if ty.is_ptr() && seen.insert(name.name.to_string()) => {
            targets.get(name.name.as_str()).cloned()
        },
        Expr::Int { v: 0, .. } if e.ty().is_ptr() => Some(HashSet::new()),
        Expr::String { .. } => Some(HashSet::new()),
        _ => None,
    }
}

/// 只跟踪能唯一归到直接对象的局部指针；声明初值、成员地址、指针算术和取址
/// 都保持未知。集合是函数内所有赋值的并集，宁可多失效，不可漏掉可能的基对象。
fn known_pointer_targets(
    writes: &HashMap<String, Vec<Expr>>,
    addr_taken: &HashSet<String>,
    asm_mentioned: &HashSet<String>,
    incdec: &HashSet<String>,
) -> HashMap<String, HashSet<String>> {
    let mut targets: HashMap<String, HashSet<String>> = HashMap::new();
    loop {
        let mut changed = false;
        for (name, values) in writes {
            if addr_taken.contains(name) || asm_mentioned.contains(name) || incdec.contains(name) {
                continue;
            }
            let mut union = HashSet::new();
            let mut known = true;
            for value in values {
                let Some(found) = pointer_value_targets(value, &targets, &mut HashSet::new())
                else {
                    known = false;
                    break;
                };
                union.extend(found);
            }
            if known {
                let was_present = targets.contains_key(name);
                let slot = targets.entry(name.clone()).or_default();
                let old_len = slot.len();
                slot.extend(union);
                // Inserting a previously unknown pointer with an empty target
                // set still changes the fact table: later writes that copy from
                // this pointer only become resolvable on the next iteration.
                changed |= !was_present || slot.len() != old_len;
            }
        }
        if !changed {
            break;
        }
    }
    targets
}

fn call_arg_targets(
    e: &Expr,
    targets: &HashMap<String, HashSet<String>>,
) -> Option<HashSet<String>> {
    match e {
        Expr::AddrOf { e: inner, .. } => match inner.as_ref() {
            Expr::Ident { name, .. } if !type_has_pointer(&inner.ty(), 0) => {
                Some(HashSet::from([name.name.to_string()]))
            },
            _ => None,
        },
        Expr::Ident { name, ty, .. } => {
            if ty.is_ptr() {
                targets.get(name.name.as_str()).cloned()
            } else if let Type::Array(elem, _) = ty {
                if type_has_pointer(&elem.base, 0) {
                    None
                } else {
                    Some(HashSet::from([name.name.to_string()]))
                }
            } else if type_has_pointer(ty, 0) || matches!(ty, Type::Func(..)) {
                None
            } else {
                Some(HashSet::new())
            }
        },
        Expr::Cast { ty, e, .. } => {
            if ty.is_ptr() && !e.ty().is_ptr() {
                match e.as_ref() {
                    Expr::Int { v: 0, .. } => Some(HashSet::new()),
                    _ => None,
                }
            } else {
                call_arg_targets(e, targets)
            }
        },
        Expr::Unary { e, .. } | Expr::Real { e, .. } | Expr::Imag { e, .. } => {
            call_arg_targets(e, targets)
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            let mut out = call_arg_targets(l, targets)?;
            out.extend(call_arg_targets(r, targets)?);
            Some(out)
        },
        Expr::Cond { then_, else_, .. } => {
            let mut out = call_arg_targets(then_, targets)?;
            out.extend(call_arg_targets(else_, targets)?);
            Some(out)
        },
        Expr::Int { v, .. } if e.ty().is_ptr() => (*v == 0).then_some(HashSet::new()),
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::SizeofExpr { .. }
        | Expr::AlignofExpr { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => Some(HashSet::new()),
        _ => None,
    }
}

fn analyze_call_exposure(
    body: &Block,
    automatic_names: &HashSet<String>,
    targets: &HashMap<String, HashSet<String>>,
) -> (HashSet<String>, bool) {
    let mut exposed = HashSet::new();
    let mut opaque = false;
    walk_block_ref(body, &mut |e| match e {
        Expr::Call { args, .. } => {
            for arg in args {
                if let Some(roots) = call_arg_targets(arg, targets) {
                    exposed.extend(roots);
                } else {
                    opaque = true;
                }
            }
        },
        Expr::AsmExpr { .. } => opaque = true,
        Expr::Assign { l, r, .. } => {
            let scalar_pointer_target = match l.as_ref() {
                Expr::Ident { name, .. } if l.ty().is_ptr() => {
                    automatic_names.contains(name.name.as_str())
                },
                _ => false,
            };
            if !scalar_pointer_target && (r.ty().is_ptr() || type_has_pointer(&r.ty(), 0)) {
                opaque = true;
            }
        },
        _ => {},
    });
    (exposed, opaque)
}

fn mem_indirect_pointer(e: &Expr) -> Option<(String, String)> {
    match e {
        Expr::Ident { name, .. } => Some((name.name.to_string(), String::new())),
        Expr::Deref { e, .. } => mem_indirect_pointer(e),
        Expr::Member {
            expr,
            field,
            is_arrow,
            ..
        } => {
            let (base, mut suffix) = mem_indirect_pointer(expr)?;
            let (is_union, bitfield, _) = member_info(expr, *is_arrow, &field.name)?;
            if bitfield {
                return None;
            }
            suffix.push(if is_union { '|' } else { '.' });
            suffix.push_str(&field.name);
            Some((base, suffix))
        },
        Expr::Index { arr, idx, .. } => {
            let index = const_eval::eval(idx).ok()?;
            let (base, mut suffix) = mem_indirect_pointer(arr)?;
            suffix.push('[');
            suffix.push_str(&index.to_string());
            suffix.push(']');
            Some((base, suffix))
        },
        _ => None,
    }
}

fn mem_invalidate_call(facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) {
    if ctx.opaque_call {
        facts.clear();
        return;
    }
    let dead: Vec<String> = facts
        .keys()
        .filter(|key| match mem_direct_key_root(key) {
            Some(root) => {
                !(ctx.automatic_names.contains(root) || ctx.param_names.contains(root))
                    || ctx.call_exposed.contains(root)
            },
            None => true,
        })
        .cloned()
        .collect();
    for key in dead {
        facts.remove(&key);
    }
}

fn mem_invalidate_lval(e: &Expr, facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) {
    // 符号下标键（`*#p[$i]`）的根是 `#i`，普通 mem_update_facts 只按直接根匹配，
    // 因此下标变量被写时必须显式清掉所有引用它的下标事实。
    if let Expr::Ident { name, .. } = e {
        let marker = format!("${}", name.name);
        facts.retain(|k, _| !k.contains(&marker));
    }
    if mem_direct_lval_root(e).is_some() {
        match mem_lval_key(e) {
            Some(key) => mem_update_facts(facts, &key, None, ctx),
            None => facts.clear(),
        }
        return;
    }
    let Some((pointer, suffix)) = mem_indirect_pointer(e) else {
        facts.clear();
        return;
    };
    let Some(targets) = ctx.pointer_targets.get(&pointer) else {
        facts.clear();
        return;
    };
    for root in targets {
        mem_update_facts(facts, &format!("#{root}{suffix}"), None, ctx);
    }
}

fn invalidate_designator_effects(
    designator: &crate::ast::Designator,
    facts: &mut HashMap<String, MemVal>,
    ctx: &FwdCtx,
) {
    match designator {
        crate::ast::Designator::Index(e) => invalidate_expr_effects(e, facts, ctx),
        crate::ast::Designator::Field(_) => {},
        crate::ast::Designator::Range(first, last) => {
            invalidate_expr_effects(first, facts, ctx);
            invalidate_expr_effects(last, facts, ctx);
        },
        crate::ast::Designator::Chain(parts) => {
            for part in parts {
                invalidate_designator_effects(part, facts, ctx);
            }
        },
    }
}

fn invalidate_expr_effects(e: &Expr, facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) {
    match e {
        Expr::Assign { l, r, .. } => {
            invalidate_expr_effects(l, facts, ctx);
            invalidate_expr_effects(r, facts, ctx);
            mem_invalidate_lval(l, facts, ctx);
        },
        Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => {
            invalidate_expr_effects(e, facts, ctx);
            mem_invalidate_lval(e, facts, ctx);
        },
        Expr::Call { callee, args, .. } => {
            invalidate_expr_effects(callee, facts, ctx);
            for arg in args {
                invalidate_expr_effects(arg, facts, ctx);
            }
            mem_invalidate_call(facts, ctx);
        },
        Expr::AsmExpr { .. } | Expr::StmtExpr { .. } | Expr::VaArg { .. } => facts.clear(),
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            invalidate_expr_effects(l, facts, ctx);
            invalidate_expr_effects(r, facts, ctx);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            invalidate_expr_effects(cond, facts, ctx);
            invalidate_expr_effects(then_, facts, ctx);
            invalidate_expr_effects(else_, facts, ctx);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Member { expr: e, .. } => invalidate_expr_effects(e, facts, ctx),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for init in inits {
                match init {
                    InitItem::Expr(e) => invalidate_expr_effects(e, facts, ctx),
                    InitItem::Designated {
                        designator, value, ..
                    } => {
                        invalidate_designator_effects(designator, facts, ctx);
                        invalidate_expr_effects(value, facts, ctx);
                    },
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for index in indices {
                invalidate_expr_effects(index, facts, ctx);
            }
        },
        _ => {},
    }
}

fn fwd_items(items: &mut [BlockItem], facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    let mut changed = false;
    for it in items {
        changed |= fwd_item(it, facts, ctx);
    }
    changed
}

fn fwd_item(it: &mut BlockItem, facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    match it {
        BlockItem::Decl(Decl::Var(v)) => {
            let Some(init) = &mut v.init else {
                return false;
            };
            // 表达式里有调用/赋值/自增时，它们可能写穿事实里的对象，且与同一
            // 表达式里其它读的先后顺序不可见：整条表达式不代、表作废
            // （specex 夹具：`getvarint(&v) != 1 || v != 5` 的右操作数读到调用
            // 写之前的值）。
            if expr_side_effects(init) {
                invalidate_expr_effects(init, facts, ctx);
                return false;
            }
            let ch = mem_subst_reads(init, facts, ctx);
            let local_ok = !v.is_static
                && !v.is_extern
                && !v.is_thread_local
                && v.cleanup_fn.is_none()
                && v.register_name.is_none()
                && v.asm_label.is_none()
                && is_int_scalar_for_cprop(&v.ty)
                && !crate::ast::type_has_volatile(&v.ty)
                && !v.quals.is_volatile()
                && ctx
                    .decl_counts
                    .get(v.name.name.as_str())
                    .copied()
                    .unwrap_or(0)
                    == 1
                && !ctx.param_names.contains(v.name.name.as_str())
                && ctx.stable.contains(v.name.name.as_str());
            if local_ok {
                // `T x = *p;` ⇒ 记下 `*p == x`：x 全函数不被写，以后读 *p 就是读 x。
                if let Some(lk) = mem_lval_key(init) {
                    if crate::ast::type_equal(&init.ty(), &v.ty) {
                        facts.insert(lk, MemVal::Stable(v.name.name.to_string(), v.ty.clone()));
                    }
                }
                // 新对象刚落地，`#x` 的值就是初值。
                if let Some(nv) = mem_value_of(init, &v.ty, ctx) {
                    facts.insert(format!("#{}", v.name.name), nv);
                }
            }
            ch
        },
        BlockItem::Stmt(s) => fwd_stmt(s, facts, ctx),
        _ => false,
    }
}

fn definite_counted_loop_store(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    ctx: &FwdCtx,
) -> Option<(String, MemVal)> {
    let Stmt::Expr {
        e: Expr::Assign { l, r, .. },
        ..
    } = init?
    else {
        return None;
    };
    let Expr::Ident { name, ty, .. } = l.as_ref() else {
        return None;
    };
    if !matches!(r.as_ref(), Expr::Int { v: 0, .. })
        || !matches!(
            ty,
            Type::Int | Type::UInt | Type::Long | Type::ULong | Type::LongLong | Type::ULongLong
        )
        || ctx.volatile_names.contains(name.name.as_str())
        || ctx.addr_taken.contains(name.name.as_str())
        || ctx.asm_mentioned.contains(name.name.as_str())
    {
        return None;
    }
    let ivar = name.name;
    let Expr::Binop {
        op: BinOp::Lt,
        l: cond_l,
        r: cond_r,
        ..
    } = cond?
    else {
        return None;
    };
    if !matches!(cond_l.as_ref(), Expr::Ident { name, .. } if name.name == ivar) {
        return None;
    }
    let bound = const_eval::eval(cond_r).ok()?;
    let bits = ty.size().checked_mul(8)?;
    if bits == 0 || bits >= 127 {
        return None;
    }
    let limit = 1i128.checked_shl(bits as u32)?;
    let unsigned = matches!(ty, Type::UInt | Type::ULong | Type::ULongLong);
    let fits = if unsigned { bound < limit } else { bound < limit / 2 };
    if bound <= 0 || !fits {
        return None;
    }
    let increments = match step? {
        Expr::PostInc { e, .. } | Expr::PreInc { e, .. } => {
            matches!(e.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
        },
        Expr::Assign { l, r, .. } => match (l.as_ref(), r.as_ref()) {
            (
                Expr::Ident { name, .. },
                Expr::Binop {
                    op: BinOp::Add,
                    l: lhs,
                    r: rhs,
                    ..
                },
            ) => {
                name.name == ivar
                    && matches!(lhs.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
                    && matches!(rhs.as_ref(), Expr::Int { v: 1, .. })
            },
            _ => false,
        },
        _ => false,
    };
    if !increments {
        return None;
    }
    let Stmt::Expr {
        e: Expr::Assign { l, r, .. },
        ..
    } = body
    else {
        return None;
    };
    if expr_side_effects(l) || expr_side_effects(r) || lval_volatile(l, ctx) {
        return None;
    }
    let Expr::Member {
        expr,
        field,
        is_arrow,
        ..
    } = l.as_ref()
    else {
        return None;
    };
    let (is_union, bitfield, _) = member_info(expr, *is_arrow, &field.name)?;
    let Expr::Ident {
        name: base_name, ..
    } = expr.as_ref()
    else {
        return None;
    };
    if is_union || bitfield || !ctx.stable.contains(base_name.name.as_str()) {
        return None;
    }
    let key = mem_lval_key(l)?;
    let value = mem_value_of(r, &l.ty(), ctx)?;
    if !matches!(value, MemVal::Lit(..)) {
        return None;
    }
    Some((key, value))
}

fn simple_loop_index(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
) -> Option<String> {
    let Stmt::Expr {
        e: Expr::Assign { l, r, .. },
        ..
    } = init?
    else {
        return None;
    };
    let Expr::Ident { name, .. } = l.as_ref() else {
        return None;
    };
    if !matches!(r.as_ref(), Expr::Int { .. }) {
        return None;
    }
    let ivar = name.name;
    let cond_name = match cond? {
        Expr::Binop { l, .. } => match l.as_ref() {
            Expr::Ident { name, .. } => name.name,
            _ => return None,
        },
        _ => return None,
    };
    if cond_name != ivar {
        return None;
    }
    match step? {
        Expr::PostInc { e, .. } | Expr::PreInc { e, .. } => {
            matches!(e.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
        },
        Expr::Assign { l, r, .. } => {
            matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
                && matches!(r.as_ref(), Expr::Binop { op: BinOp::Add, l, r, .. }
                    if matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
                        && matches!(r.as_ref(), Expr::Int { v: 1, .. }))
        },
        _ => false,
    }
    .then_some(ivar.to_string())
}

fn stmt_writes_name(s: &Stmt, name: &str) -> bool {
    let mut writes = HashMap::new();
    let mut addr = HashSet::new();
    let mut asm_names = HashSet::new();
    let mut incdec = HashSet::new();
    scan_copy_facts_stmt(s, &mut writes, &mut addr, &mut asm_names, &mut incdec);
    writes.get(name).is_some_and(|v| !v.is_empty()) || incdec.contains(name)
}

fn fwd_stmt(s: &mut Stmt, facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    match s {
        Stmt::Expr { e, .. } => fwd_expr_stmt(e, facts, ctx),
        Stmt::Return { val: Some(e), .. } => {
            if expr_side_effects(e) {
                invalidate_expr_effects(e, facts, ctx);
                return false;
            }
            mem_subst_reads(e, facts, ctx)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut ch = if expr_side_effects(cond) {
                invalidate_expr_effects(cond, facts, ctx);
                false
            } else {
                mem_subst_reads(cond, facts, ctx)
            };
            let mut then_facts = facts.clone();
            let mut else_facts = facts.clone();
            ch |= fwd_stmt(then_, &mut then_facts, ctx);
            if let Some(el) = else_ {
                ch |= fwd_stmt(el, &mut else_facts, ctx);
            }
            // 条件已折成常量时只用走了的那条边的状态（死边的调用不吓跑事实）；
            // 否则两条边都可能到达汇合点，只留两边**同值**的事实。
            *facts = match const_eval::eval(cond) {
                Ok(v) if v != 0 => then_facts,
                Ok(_) => else_facts,
                Err(_) => mem_join(&then_facts, &else_facts),
            };
            ch
        },
        Stmt::Block { b, .. } => fwd_items(&mut b.items, facts, ctx),
        Stmt::Switch { expr, .. } => {
            if expr_side_effects(expr) {
                invalidate_expr_effects(expr, facts, ctx);
                return false;
            }
            let ch = mem_subst_reads(expr, facts, ctx);
            facts.clear();
            ch
        },
        // 只对「简单计数变量 + 体内不写该变量」的 for 做体內直线转发：
        // 同一迭代里 store→load 必然成立，回边前恢复入口事实即可。其它循环
        // 仍保守清空，避免跨迭代把旧值代进新的一次迭代。
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let ipacp = simple_loop_index(init.as_deref(), cond.as_deref(), step.as_deref())
                .filter(|name| !stmt_writes_name(body.as_ref(), name));
            let post = definite_counted_loop_store(
                init.as_deref(),
                cond.as_deref(),
                step.as_deref(),
                body.as_ref(),
                ctx,
            );
            if let Some(ivar) = ipacp {
                let _ = ivar;
                // 体內转发只用「本次迭代体內先写入」的事实，不能带入口事实：
                // 入口值在第二次迭代已经变了，代进去会误编译（pr21332/pr23115）。
                // 循环出口同样不能恢复入口事实：体里写过的变量已不是入口值。
                facts.clear();
                let ch = fwd_stmt(body, facts, ctx);
                facts.clear();
                if let Some((key, value)) = post {
                    mem_update_facts(facts, &key, Some(value), ctx);
                }
                return ch;
            }
            if let Some((key, value)) = post {
                facts.clear();
                mem_update_facts(facts, &key, Some(value), ctx);
            } else {
                facts.clear();
            }
            false
        },
        // 循环体会重复执行、还可能回写：条件与体一律不代，进出都把表清空。
        Stmt::While { .. } | Stmt::Do { .. } => {
            facts.clear();
            false
        },
        _ => false,
    }
}

fn fwd_expr_stmt(e: &mut Expr, facts: &mut HashMap<String, MemVal>, ctx: &FwdCtx) -> bool {
    let Expr::Assign { l, r, .. } = e else {
        if expr_side_effects(e) {
            invalidate_expr_effects(e, facts, ctx);
            return false;
        }
        return mem_subst_reads(e, facts, ctx);
    };
    let l_effects = expr_side_effects(l);
    let r_effects = expr_side_effects(r);
    if l_effects || r_effects {
        if l_effects {
            invalidate_expr_effects(l, facts, ctx);
        }
        if r_effects {
            invalidate_expr_effects(r, facts, ctx);
        }
        mem_invalidate_lval(l, facts, ctx);
        return false;
    }
    let mut ch = mem_subst_designator(l, facts, ctx);
    ch |= mem_subst_reads(r, facts, ctx);
    if lval_volatile(l, ctx) {
        mem_invalidate_lval(l, facts, ctx);
        return ch;
    }
    match mem_lval_key(l) {
        Some(k) => {
            let nv = mem_value_of(r, &l.ty(), ctx);
            mem_update_facts(facts, &k, nv, ctx);
        },
        None => mem_invalidate_lval(l, facts, ctx),
    }
    ch
}

/// 未初始化静态整型的零事实：只接受全模块无写入且地址未逃逸的符号。
fn static_zero_scalar_values(prog: &Program) -> HashMap<String, Type> {
    let mut values = HashMap::new();
    for decl in &prog.decls {
        if let Decl::Var(v) = decl {
            if let Some(ty) = static_zero_scalar_type(v) {
                values.entry(v.name.name.to_string()).or_insert(ty);
            }
        }
    }
    if values.is_empty() {
        return values;
    }
    let candidates: HashSet<String> = values.keys().cloned().collect();
    let mut rejected = HashSet::new();
    let mut reject_all = false;
    for decl in &prog.decls {
        match decl {
            Decl::Var(v) => {
                for target in [
                    v.alias_name.as_deref(),
                    v.copy_fn.as_deref(),
                    v.asm_label.as_deref(),
                ]
                .into_iter()
                .flatten()
                {
                    if candidates.contains(target) {
                        rejected.insert(target.to_string());
                    }
                }
                if candidates.contains(v.name.name.as_str()) {
                    let same_zero_decl = static_zero_scalar_type(v)
                        .as_ref()
                        .is_some_and(|ty| values.get(v.name.name.as_str()) == Some(ty));
                    if !same_zero_decl {
                        rejected.insert(v.name.name.to_string());
                    }
                }
                if v.init
                    .as_ref()
                    .is_some_and(|init| expr_mentions_name(init, &|name| candidates.contains(name)))
                {
                    reject_all = true;
                }
            },
            Decl::Func(f) => {
                for target in [f.alias_name.as_deref(), f.asm_label.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    if candidates.contains(target) {
                        rejected.insert(target.to_string());
                    }
                }
                let mut signature_types = HashSet::new();
                if type_has_runtime_array(&f.ret_ty, &mut signature_types)
                    || f.params.iter().any(|param| {
                        param.vla_dim.is_some()
                            || type_has_runtime_array(&param.ty, &mut signature_types)
                    })
                {
                    reject_all = true;
                }
                let Some(body) = &f.body else { continue };
                let dispatch = crate::ast_dispatch::collect(body);
                if dispatch.any_asm || dispatch.any_nested_func {
                    reject_all = true;
                    continue;
                }
                for param in &f.params {
                    if let Some(name) = &param.name {
                        if candidates.contains(name.name.as_str()) {
                            rejected.insert(name.name.to_string());
                        }
                    }
                }
                let mut decl_counts = HashMap::new();
                count_var_decls(&body.items, &mut decl_counts);
                let local_names: HashSet<String> = decl_counts.keys().cloned().collect();
                let mut addr_sensitive = false;
                walk_block_ref(body, &mut |e| {
                    if let Expr::AddrOf { e: base, .. } = e {
                        addr_sensitive |=
                            addr_base_name(base).is_some_and(|name| candidates.contains(name));
                    }
                });
                let mut scan = StaticZeroScan {
                    candidates: &candidates,
                    local_names: &local_names,
                    addr_sensitive,
                    rejected: HashSet::new(),
                    reject_all: false,
                    seen_records: HashSet::new(),
                };
                scan.block(&body.items);
                rejected.extend(scan.rejected);
                reject_all |= scan.reject_all;
            },
            Decl::GlobalAsm { .. } => reject_all = true,
            _ => {},
        }
    }
    if reject_all {
        return HashMap::new();
    }
    values.retain(|name, _| !rejected.contains(name.as_str()));
    values
}

fn static_zero_scalar_type(v: &VarDecl) -> Option<Type> {
    if !v.is_static
        || v.is_extern
        || v.is_weak
        || v.is_thread_local
        || v.init.is_some()
        || v.cleanup_fn.is_some()
        || v.register_name.is_some()
        || v.asm_label.is_some()
        || v.alias_name.is_some()
        || v.copy_fn.is_some()
        || v.section.is_some()
        || v.addr_space.is_segment()
        || v.quals.is_volatile()
        || crate::ast::type_has_volatile(&v.ty)
        || !is_int_scalar_for_cprop(&v.ty)
    {
        return None;
    }
    Some(v.ty.clone())
}

fn static_zero_expr_has_addr(e: &Expr, candidates: &HashSet<String>) -> bool {
    let mut found = false;
    walk_expr_ref(e, &mut |node| {
        if let Expr::AddrOf { e: base, .. } = node {
            found |= addr_base_name(base).is_some_and(|name| candidates.contains(name));
        }
    });
    found
}

fn static_zero_expr_mentions_local(e: &Expr, local_names: &HashSet<String>) -> bool {
    expr_mentions_name(e, &|name| local_names.contains(name))
}

fn type_has_runtime_array(ty: &Type, seen: &mut HashSet<*const crate::ast::Field>) -> bool {
    match ty {
        Type::Array(_, ArraySize::Var(_)) => true,
        Type::Array(elem, ArraySize::Const(_))
        | Type::Ptr(elem)
        | Type::Complex(elem)
        | Type::Imaginary(elem)
        | Type::Atomic(elem)
        | Type::Vector(elem, _) => type_has_runtime_array(&elem.base, seen),
        Type::Func(ret, params) => {
            type_has_runtime_array(&ret.base, seen)
                || params
                    .iter()
                    .any(|param| type_has_runtime_array(&param.base, seen))
        },
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            seen.insert(fields.as_slice().as_ptr())
                && fields
                    .iter()
                    .any(|field| type_has_runtime_array(&field.ty, seen))
        },
        _ => false,
    }
}

struct StaticZeroScan<'a> {
    candidates: &'a HashSet<String>,
    local_names: &'a HashSet<String>,
    addr_sensitive: bool,
    rejected: HashSet<String>,
    reject_all: bool,
    seen_records: HashSet<*const crate::ast::Field>,
}

impl StaticZeroScan<'_> {
    fn block(&mut self, items: &[BlockItem]) {
        for item in items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    for target in [v.asm_label.as_deref(), v.alias_name.as_deref()]
                        .into_iter()
                        .flatten()
                    {
                        if self.candidates.contains(target) {
                            self.rejected.insert(target.to_string());
                        }
                    }
                    if self.candidates.contains(v.name.name.as_str()) {
                        self.rejected.insert(v.name.name.to_string());
                    }
                    self.reject_runtime_type(&v.ty);
                    if self.addr_sensitive
                        && (v.is_static
                            || v.is_extern
                            || v.is_thread_local
                            || v.cleanup_fn.is_some()
                            || v.asm_label.is_some()
                            || v.alias_name.is_some())
                    {
                        self.reject_all = true;
                    }
                    if let Some(init) = &v.init {
                        self.expr(init);
                    }
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    self.reject_all = true;
                    self.reject_runtime_type(&f.ret_ty);
                    for param in &f.params {
                        self.reject_runtime_type(&param.ty);
                    }
                },
                BlockItem::Decl(Decl::Typedef { ty, .. }) => self.reject_runtime_type(ty),
                BlockItem::Decl(Decl::StructDef(sd) | Decl::UnionDef(sd)) => {
                    for field in &sd.fields {
                        self.reject_runtime_type(&field.ty);
                    }
                },
                BlockItem::Stmt(stmt) => self.stmt(stmt),
                _ => {},
            }
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Return { val: Some(e), .. } => {
                if self.addr_sensitive && self.value_escapes(e) {
                    self.reject_all = true;
                }
                self.expr(e);
            },
            Stmt::Return { val: None, .. } => {},
            Stmt::Expr { e, .. } => self.expr(e),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                self.expr(cond);
                self.stmt(then_);
                if let Some(else_) = else_ {
                    self.stmt(else_);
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
                if let Some(init) = init {
                    self.stmt(init);
                }
                if let Some(cond) = cond {
                    self.expr(cond);
                }
                if let Some(step) = step {
                    self.expr(step);
                }
                self.stmt(body);
            },
            Stmt::Block { b, .. } => self.block(&b.items),
            Stmt::GotoIndirect { expr, .. } => self.expr(expr),
            Stmt::Label { stmt, .. } => self.stmt(stmt),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                self.expr(expr);
                self.block(prelude);
                for case in cases {
                    if let Some(val) = &case.val {
                        self.expr(val);
                    }
                    if let Some(range_end) = &case.range_end {
                        self.expr(range_end);
                    }
                    self.block(&case.body.items);
                }
            },
            Stmt::AsmGoto { .. } => self.reject_all = true,
            Stmt::Invoke { call, .. } => self.stmt(call),
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                self.expr(object);
                self.expr(selector);
            },
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::Fallthrough { .. } => {},
        }
    }

    fn reject_runtime_type(&mut self, ty: &Type) {
        // VLA 维度可含语句表达式，无法在类型遍历里安全模拟其求值顺序。
        if type_has_runtime_array(ty, &mut self.seen_records) {
            self.reject_all = true;
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Cast { ty, .. }
            | Expr::SizeofTy { ty, .. }
            | Expr::AlignofTy { ty, .. }
            | Expr::VaArg { ty, .. }
            | Expr::VaArgPack { ty, .. }
            | Expr::Offsetof { ty, .. }
            | Expr::StmtExpr { ty, .. }
            | Expr::CompoundLit { ty, .. }
            | Expr::InitList { ty, .. } => self.reject_runtime_type(ty),
            _ => {},
        }
        match expr {
            Expr::Assign { l, r, .. } => {
                self.expr(l);
                self.expr(r);
                if let Expr::Ident { name, .. } = l.as_ref() {
                    if self.candidates.contains(name.name.as_str()) {
                        self.rejected.insert(name.name.to_string());
                    }
                    if self.addr_sensitive
                        && !self.local_names.contains(name.name.as_str())
                        && (static_zero_expr_has_addr(r, self.candidates)
                            || static_zero_expr_mentions_local(r, self.local_names))
                    {
                        self.reject_all = true;
                    }
                } else {
                    self.reject_all = true;
                }
            },
            Expr::PreInc { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::PostDec { e, .. } => {
                self.expr(e);
                if let Expr::Ident { name, .. } = e.as_ref() {
                    if self.candidates.contains(name.name.as_str()) {
                        self.rejected.insert(name.name.to_string());
                    }
                } else {
                    self.reject_all = true;
                }
            },
            Expr::Call { callee, args, .. } => {
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
                if self.addr_sensitive
                    && (self.value_escapes(callee)
                        || args.iter().any(|arg| self.value_escapes(arg)))
                {
                    self.reject_all = true;
                }
            },
            Expr::AsmExpr { .. } => self.reject_all = true,
            Expr::StmtExpr { block, .. } => self.block(&block.items),
            Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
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
            Expr::Index { arr, idx, .. } => {
                self.expr(arr);
                self.expr(idx);
            },
            Expr::AddrOf { e, .. } => {
                if addr_base_name(e).is_some_and(|name| self.candidates.contains(name)) {
                    self.addr_sensitive = true;
                }
                self.expr(e);
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::Deref { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::AlignofExpr { e, .. }
            | Expr::Member { expr: e, .. }
            | Expr::VaArg { ap: e, .. } => self.expr(e),
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => self.expr(e),
                        InitItem::Designated { designator, value } => {
                            self.designator(designator);
                            self.expr(value);
                        },
                    }
                }
            },
            Expr::Offsetof { data, .. } => {
                let crate::ast::OffsetofPayload { indices, .. } = &**data;
                for index in indices {
                    self.expr(index);
                }
            },
            Expr::Int { .. }
            | Expr::Char { .. }
            | Expr::Float { .. }
            | Expr::ComplexLit { .. }
            | Expr::ComplexIntLit { .. }
            | Expr::String { .. }
            | Expr::Ident { .. }
            | Expr::SizeofTy { .. }
            | Expr::AlignofTy { .. }
            | Expr::LabelAddr { .. }
            | Expr::VaArgPack { .. } => {},
        }
    }

    fn designator(&mut self, designator: &crate::ast::Designator) {
        match designator {
            crate::ast::Designator::Index(e) => self.expr(e),
            crate::ast::Designator::Range(first, last) => {
                self.expr(first);
                self.expr(last);
            },
            crate::ast::Designator::Chain(parts) => {
                for part in parts {
                    self.designator(part);
                }
            },
            crate::ast::Designator::Field(_) => {},
        }
    }

    fn value_escapes(&self, expr: &Expr) -> bool {
        static_zero_expr_has_addr(expr, self.candidates)
            || static_zero_expr_mentions_local(expr, self.local_names)
    }
}

// ---- 前置扫描融合前的 debug-only 等价 harness ----
//
// 这里不碰生产路径：八趟扫描仍按原顺序、原短路条件执行，写进 `FwdCtx` 的仍是原来的
// 容器。下面的收集器只在 debug 构建里多跑一遍，把同一函数体的八项原始事实一次性收齐，
// 再与分离扫描的结果逐字段断言。字段按「先原始事实、后派生事实」固定顺序比较，失败时
// 函数名加字段名会直接打印。release 构建整块不编译，零成本。
#[cfg(debug_assertions)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct FwdSeparateFacts {
    rt_hit: bool,
    goto_hit: bool,
    cleanup_fns: HashSet<String>,
    decl_counts: HashMap<String, usize>,
    param_names: HashSet<String>,
    var_types: HashMap<String, Type>,
    volatile_names: HashSet<String>,
    automatic_names: HashSet<String>,
    static_symbols: HashSet<String>,
    asm_mentioned: HashSet<String>,
    nondistinct_extra: HashSet<String>,
    writes: HashMap<String, Vec<String>>,
    addr_taken: HashSet<String>,
    incdec: HashSet<String>,
    pointer_targets: HashMap<String, HashSet<String>>,
    call_exposed: HashSet<String>,
    opaque_call: bool,
    opaque_call_after_nested: bool,
    any_nested_func: bool,
}

#[cfg(debug_assertions)]
#[derive(Debug)]
struct FwdCombinedFacts {
    rt_hit: bool,
    goto_hit: bool,
    cleanup_fns: HashSet<String>,
    decl_counts: HashMap<String, usize>,
    param_names: HashSet<String>,
    var_types: HashMap<String, Type>,
    volatile_names: HashSet<String>,
    automatic_names: HashSet<String>,
    static_symbols: HashSet<String>,
    asm_mentioned: HashSet<String>,
    nondistinct_extra: HashSet<String>,
    writes: HashMap<String, Vec<Expr>>,
    addr_taken: HashSet<String>,
    incdec: HashSet<String>,
    pointer_targets: HashMap<String, HashSet<String>>,
    call_exposed: HashSet<String>,
    opaque_call: bool,
    opaque_call_after_nested: bool,
    any_nested_func: bool,
}

#[cfg(debug_assertions)]
impl FwdCombinedFacts {
    fn separate_view(&self) -> FwdSeparateFacts {
        FwdSeparateFacts {
            rt_hit: self.rt_hit,
            goto_hit: self.goto_hit,
            cleanup_fns: self.cleanup_fns.clone(),
            decl_counts: self.decl_counts.clone(),
            param_names: self.param_names.clone(),
            var_types: self.var_types.clone(),
            volatile_names: self.volatile_names.clone(),
            automatic_names: self.automatic_names.clone(),
            static_symbols: self.static_symbols.clone(),
            asm_mentioned: self.asm_mentioned.clone(),
            nondistinct_extra: self.nondistinct_extra.clone(),
            writes: fwd_writes_view(&self.writes),
            addr_taken: self.addr_taken.clone(),
            incdec: self.incdec.clone(),
            pointer_targets: self.pointer_targets.clone(),
            call_exposed: self.call_exposed.clone(),
            opaque_call: self.opaque_call,
            opaque_call_after_nested: self.opaque_call_after_nested,
            any_nested_func: self.any_nested_func,
        }
    }
}

#[cfg(debug_assertions)]
fn fwd_writes_view(writes: &HashMap<String, Vec<Expr>>) -> HashMap<String, Vec<String>> {
    writes
        .iter()
        .map(|(name, values)| (name.clone(), values.iter().map(|e| format!("{e:?}")).collect()))
        .collect()
}

/// `var_types` 是「名字 → 类型」表，按**类型文本**比较而不是 `Type::PartialEq`。
///
/// 为什么：`Type::PartialEq` 走 `type_equal`，对 VLA 维度里的 `Ident` 按 4 字节符号
/// 句柄比较（`Sym` 直接整数比）。同一个名字在 AST 里可能有两个不同句柄的节点
/// （内联复制出来的临时量就是），它们 Debug 文本逐字相同、语义也相同，但
/// `PartialEq` 判不等。对这张表而言语义口径就是「这个名字的类型形状」，因此用
/// 类型文本比较（聚合按 `Type` 的 Debug 摘要：名字 + 布局）。
#[cfg(debug_assertions)]
fn fwd_var_types_view(var_types: &HashMap<String, Type>) -> HashMap<String, String> {
    var_types
        .iter()
        .map(|(name, ty)| (name.clone(), format!("{ty:?}")))
        .collect()
}

#[cfg(debug_assertions)]
fn assert_fwd_map_equivalent<K, V>(
    func: &str,
    field: &str,
    separate: &HashMap<K, V>,
    combined: &HashMap<K, V>,
) where
    K: Ord + std::hash::Hash + std::fmt::Debug,
    V: PartialEq + std::fmt::Debug,
{
    let mut keys: Vec<&K> = separate.keys().chain(combined.keys()).collect();
    keys.sort();
    for key in keys {
        match (separate.get(key), combined.get(key)) {
            (Some(a), Some(b)) if a == b => {},
            (a, b) => panic!("{func}: {field}[{key:?}] 不等：separate={a:?} combined={b:?}"),
        }
    }
}

#[cfg(debug_assertions)]
fn assert_fwd_scan_equivalent(
    func: &str,
    separate: &FwdSeparateFacts,
    combined: &FwdSeparateFacts,
) {
    assert_eq!(separate.rt_hit, combined.rt_hit, "{func}: rt_hit");
    assert_eq!(separate.goto_hit, combined.goto_hit, "{func}: goto_hit");
    assert_eq!(separate.cleanup_fns, combined.cleanup_fns, "{func}: cleanup_fns");
    assert_fwd_map_equivalent(func, "decl_counts", &separate.decl_counts, &combined.decl_counts);
    assert_eq!(separate.param_names, combined.param_names, "{func}: param_names");
    assert_fwd_map_equivalent(
        func,
        "var_types",
        &fwd_var_types_view(&separate.var_types),
        &fwd_var_types_view(&combined.var_types),
    );
    assert_eq!(separate.volatile_names, combined.volatile_names, "{func}: volatile_names");
    assert_eq!(separate.automatic_names, combined.automatic_names, "{func}: automatic_names");
    assert_eq!(separate.static_symbols, combined.static_symbols, "{func}: static_symbols");
    assert_eq!(separate.asm_mentioned, combined.asm_mentioned, "{func}: asm_mentioned");
    assert_eq!(
        separate.nondistinct_extra, combined.nondistinct_extra,
        "{func}: nondistinct_extra"
    );
    assert_eq!(separate.writes, combined.writes, "{func}: writes");
    assert_eq!(separate.addr_taken, combined.addr_taken, "{func}: addr_taken");
    assert_eq!(separate.incdec, combined.incdec, "{func}: incdec");
    assert_eq!(separate.pointer_targets, combined.pointer_targets, "{func}: pointer_targets");
    assert_eq!(separate.call_exposed, combined.call_exposed, "{func}: call_exposed");
    assert_eq!(separate.opaque_call, combined.opaque_call, "{func}: opaque_call");
    assert_eq!(
        separate.opaque_call_after_nested, combined.opaque_call_after_nested,
        "{func}: opaque_call_after_nested"
    );
    assert_eq!(separate.any_nested_func, combined.any_nested_func, "{func}: any_nested_func");
}

/// 八趟扫描各自的下降范围并不完全相同（如 `rt` 不进嵌套函数、`volatile`
/// 不进 `Invoke`），所以这个 mask 让一次结构递归只把某个表达式交给真正会看它的扫描。
#[cfg(debug_assertions)]
#[derive(Clone, Copy)]
struct FwdScanMask {
    rt: bool,
    goto: bool,
    decl: bool,
    storage: bool,
    volatile: bool,
    copy: bool,
    cleanup: bool,
}

#[cfg(debug_assertions)]
impl FwdScanMask {
    const ALL: Self = Self {
        rt: true,
        goto: true,
        decl: true,
        storage: true,
        volatile: true,
        copy: true,
        cleanup: true,
    };

    fn no_rt(self) -> Self {
        Self { rt: false, ..self }
    }

    fn no_goto(self) -> Self {
        Self {
            goto: false,
            ..self
        }
    }

    fn expr(self) -> Self {
        self.no_goto()
    }
}

#[cfg(debug_assertions)]
struct FwdCombinedState<'a> {
    rt_names: &'a HashSet<String>,
    rt_hit: bool,
    goto_hit: bool,
    cleanup_fns: HashSet<String>,
    decl_counts: HashMap<String, usize>,
    var_types: HashMap<String, Type>,
    volatile_names: HashSet<String>,
    automatic_names: HashSet<String>,
    static_symbols: HashSet<String>,
    asm_mentioned: HashSet<String>,
    nondistinct_extra: HashSet<String>,
    writes: HashMap<String, Vec<Expr>>,
    addr_taken: HashSet<String>,
    incdec: HashSet<String>,
    any_nested_func: bool,
    nested_scope: bool,
}

#[cfg(debug_assertions)]
fn collect_fwd_combined_facts(
    params: &[crate::ast::Param],
    body: &Block,
    rt_names: &HashSet<String>,
    global_names: &HashSet<String>,
    global_asm: bool,
    initial_var_types: &HashMap<String, Type>,
    initial_volatile: &HashSet<String>,
) -> FwdCombinedFacts {
    let mut st = FwdCombinedState {
        rt_names,
        rt_hit: false,
        goto_hit: false,
        cleanup_fns: HashSet::new(),
        decl_counts: HashMap::new(),
        var_types: initial_var_types.clone(),
        volatile_names: initial_volatile.clone(),
        automatic_names: HashSet::new(),
        static_symbols: HashSet::new(),
        asm_mentioned: HashSet::new(),
        nondistinct_extra: HashSet::new(),
        writes: HashMap::new(),
        addr_taken: HashSet::new(),
        incdec: HashSet::new(),
        any_nested_func: false,
        nested_scope: false,
    };
    let param_names: HashSet<String> = params
        .iter()
        .filter_map(|p| p.name.as_ref().map(|id| id.name.to_string()))
        .collect();
    for p in params {
        if let Some(id) = &p.name {
            st.var_types.insert(id.name.to_string(), p.ty.clone());
            if p.quals.is_volatile() || crate::ast::type_has_volatile(&p.ty) {
                st.volatile_names.insert(id.name.to_string());
            }
        }
    }
    fwd_combined_items(&body.items, &mut st, FwdScanMask::ALL, false);
    if global_asm {
        st.nondistinct_extra
            .extend(st.static_symbols.iter().cloned());
    }
    // 派生事实与生产路径调同一组函数：原始事实各自独立，派生口径不许出现第二份。
    let pointer_targets =
        known_pointer_targets(&st.writes, &st.addr_taken, &st.asm_mentioned, &st.incdec);
    let (call_exposed, opaque_call) =
        analyze_call_exposure(body, &st.automatic_names, &pointer_targets);
    let opaque_call_after_nested = opaque_call || st.any_nested_func;
    let _ = global_names;
    FwdCombinedFacts {
        rt_hit: st.rt_hit,
        goto_hit: st.goto_hit,
        cleanup_fns: st.cleanup_fns,
        decl_counts: st.decl_counts,
        param_names,
        var_types: st.var_types,
        volatile_names: st.volatile_names,
        automatic_names: st.automatic_names,
        static_symbols: st.static_symbols,
        asm_mentioned: st.asm_mentioned,
        nondistinct_extra: st.nondistinct_extra,
        writes: st.writes,
        addr_taken: st.addr_taken,
        incdec: st.incdec,
        pointer_targets,
        call_exposed,
        opaque_call,
        opaque_call_after_nested,
        any_nested_func: st.any_nested_func,
    }
}

#[cfg(debug_assertions)]
fn fwd_combined_items(
    list: &[BlockItem],
    st: &mut FwdCombinedState<'_>,
    mask: FwdScanMask,
    nested: bool,
) {
    for item in list {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if mask.decl {
                    *st.decl_counts.entry(v.name.name.to_string()).or_insert(0) += 1;
                }
                if mask.cleanup {
                    if let Some(cf) = &v.cleanup_fn {
                        st.cleanup_fns.insert(cf.clone());
                    }
                }
                if mask.volatile && (v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty))
                {
                    st.volatile_names.insert(v.name.name.to_string());
                }
                if mask.storage {
                    st.var_types.insert(v.name.name.to_string(), v.ty.clone());
                    let has_static_storage = v.is_static || v.is_extern || v.is_thread_local;
                    if has_static_storage {
                        st.static_symbols.insert(v.name.name.to_string());
                    } else {
                        st.automatic_names.insert(v.name.name.to_string());
                    }
                    if v.alias_name.is_some()
                        || v.copy_fn.is_some()
                        || v.asm_label.is_some()
                        || v.register_name.is_some()
                    {
                        st.asm_mentioned.insert(v.name.name.to_string());
                        if has_static_storage {
                            st.nondistinct_extra.insert(v.name.name.to_string());
                            for target in [
                                v.alias_name.as_deref(),
                                v.copy_fn.as_deref(),
                                v.asm_label.as_deref(),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                st.nondistinct_extra.insert(target.to_string());
                            }
                        }
                    }
                }
                if let Some(init) = &v.init {
                    fwd_combined_expr(init, st, mask, nested);
                }
            },
            BlockItem::Decl(Decl::Func(inner)) => {
                if !nested {
                    st.any_nested_func = true;
                }
                if let Some(body) = &inner.body {
                    fwd_combined_items(&body.items, st, mask.no_rt(), true);
                }
            },
            BlockItem::Stmt(s) => fwd_combined_stmt(s, st, mask, nested),
            _ => {},
        }
    }
}
