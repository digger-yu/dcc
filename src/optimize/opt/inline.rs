/// 语句体的节点数。**必须穷尽且递归到所有子节点**：它同时是成本模型的输入与
/// 「臂体展开预算」（[`arm_budget_ok_for`]）的量尺。评审实测过教训：以前这里带一个
/// `_ => 1`，于是 `Stmt::Label`（Lua 的 `vmcase(l)` 展开就是一个标签）、`GotoIndirect`、
/// `Invoke`、`EhLandingPad`、`AsmGoto` 全部被当成 1 个节点，`luaV_execute` 量出来只有
/// ~250 节点（真实上万）⇒ 预算在标签形语料上完全失效（fail-open）。
fn stmt_node_count(s: &Stmt) -> usize {
    match s {
        Stmt::Return { val, .. } => 1 + val.as_ref().map_or(0, expr_node_count),
        Stmt::Expr { e, .. } => 1 + expr_node_count(e),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            1 + expr_node_count(cond)
                + stmt_node_count(then_)
                + else_.as_ref().map_or(0, |e| stmt_node_count(e))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            1 + expr_node_count(cond) + stmt_node_count(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            1 + init.as_ref().map_or(0, |s| stmt_node_count(s))
                + cond.as_deref().map_or(0, expr_node_count)
                + step.as_deref().map_or(0, expr_node_count)
                + stmt_node_count(body)
        },
        Stmt::Block { b, .. } => 1 + b.items.iter().map(item_node_count).sum::<usize>(),
        // `prelude` 也是体的一部分：`switch (x) { int y = f(); case 0: ... }` 里那段不在
        // `cases` 下，漏计它等于给预算开一个绕过口。
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            1 + expr_node_count(expr)
                + prelude.iter().map(item_node_count).sum::<usize>()
                + cases
                    .iter()
                    .map(|c| {
                        // `case` 的值与 GNU 区间上界也算节点（与 `ast_dispatch.rs::walk_case`
                        // 同一口径）：它们必须是常量表达式，不计不会让预算错开，但会让
                        // 「穷尽且递归」这句自述与实际不符。
                        1 + c.val.as_ref().map_or(0, expr_node_count)
                            + c.range_end.as_ref().map_or(0, expr_node_count)
                            + c.body.items.iter().map(item_node_count).sum::<usize>()
                    })
                    .sum::<usize>()
        },
        // 标签把整段体括在 `stmt` 里（Lua 的 `vmcase` 就是这个形状），必须递归；以前
        // 它只计 1，预算对标签形完全失效。
        Stmt::Label { stmt, .. } => 1 + stmt_node_count(stmt),
        Stmt::GotoIndirect { expr, .. } => 1 + expr_node_count(expr),
        Stmt::Invoke { call, .. } => 1 + stmt_node_count(call),
        Stmt::EhLandingPad {
            object, selector, ..
        } => 1 + expr_node_count(object) + expr_node_count(selector),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            1 + outputs
                .iter()
                .chain(inputs.iter())
                .map(expr_node_count)
                .sum::<usize>()
        },
        Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => 1,
    }
}

fn init_node_count(init: &crate::ast::InitItem) -> usize {
    match init {
        crate::ast::InitItem::Expr(e) => expr_node_count(e),
        crate::ast::InitItem::Designated { value, .. } => expr_node_count(value),
    }
}

/// 投机内联的「大局部对象」闸门：callee 体里**最大的单个局部对象**超过这个字节数
/// 就不内联。
///
/// 这个数是 gcc 的 `--param large-stack-frame=256` 默认值；gcc 在
/// `can_inline_edge_p` 里对**所有**投机内联用它（与调用点个数无关），因为它防的
/// 是栈帧，不是代码体积。
///
/// 为什么必须补这一条：`init/main.c::initcall_blacklisted` 里有一个
/// `char fn_name[KSYM_SYMBOL_LEN]`（本配置 672 B），dcc 把它投机内联进
/// `do_one_initcall` ⇒ 后者的帧从 gcc 的 80 B 变成 1 792 B。16 KB 内核栈上，
/// early-boot 那条 25 层 initcall 链（`kernel_init` → `do_one_initcall` →
/// `net_dev_init` → … → `_raw_spin_trylock`，首段帧合计 11 088 B）因此打穿 guard page。
///
/// 判据只看**单个对象**而不是「所有局部之和」：数组与聚合一定要一块连续帧内存，
/// 而标量可以拿到寄存器家（`ssa::regalloc::deliver`），把它们加进去会把一批本来就
/// 很小的函数误判成大帧。漏判的方向是「仍然内联」= 今天的行为，不会引入新错值。
const INLINE_LARGE_LOCAL_BYTES: usize = 256;

/// 一个局部声明会占多少字节帧（向上圆整到 8）。`static`/`extern` 不占本帧。
fn local_decl_frame_bytes(v: &VarDecl) -> usize {
    if v.is_static || v.is_extern {
        return 0;
    }
    let n = v.ty.size().max(8);
    (n + 7) & !7
}

/// 一个项列表里**最大的单个局部对象**字节数（不递归进嵌套函数：它有自己的帧）。
fn max_local_object_bytes(items: &[BlockItem]) -> usize {
    let mut m = 0usize;
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => m = m.max(local_decl_frame_bytes(v)),
            BlockItem::Stmt(s) => m = m.max(stmt_max_local_object_bytes(s)),
            // 嵌套函数的局部住在它自己的帧里，与本次内联无关。
            BlockItem::Decl(_) => {},
        }
    }
    m
}

/// 语句子树里最大的单个局部对象字节数。穷举写（与 [`stmt_node_count`] 同一条纪律）：
/// 新增 `Stmt` 变体时这里必须表态，否则大数组可以沿新语法漏过闸门。
/// 表达式里只有语句表达式 `({ ... })` 能带声明，其余不递归（那里不会有大数组）。
fn stmt_max_local_object_bytes(s: &Stmt) -> usize {
    match s {
        Stmt::Return { .. }
        | Stmt::Expr { .. }
        | Stmt::GotoIndirect { .. }
        | Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => 0,
        Stmt::If { then_, else_, .. } => stmt_max_local_object_bytes(then_)
            .max(else_.as_ref().map_or(0, |e| stmt_max_local_object_bytes(e))),
        Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_max_local_object_bytes(body),
        Stmt::For { init, body, .. } => init
            .as_ref()
            .map_or(0, |s| stmt_max_local_object_bytes(s))
            .max(stmt_max_local_object_bytes(body)),
        Stmt::Block { b, .. } => max_local_object_bytes(&b.items),
        Stmt::Switch { cases, prelude, .. } => {
            let mut m = max_local_object_bytes(prelude);
            for c in cases {
                m = m.max(max_local_object_bytes(&c.body.items));
            }
            m
        },
        Stmt::Label { stmt, .. } => stmt_max_local_object_bytes(stmt),
        Stmt::Invoke { call, .. } => stmt_max_local_object_bytes(call),
        Stmt::EhLandingPad { .. } | Stmt::AsmGoto { .. } => 0,
    }
}

/// 一次遍历同时拿「AST 节点数」与「最大单个局部对象字节数」。
///
/// 这两个量尺原本各有一份完整递归（[`item_node_count`] 与 [`max_local_object_bytes`]），
/// 建表时却看的是同一棵树。这里按 `item_node_count` 的形状合成一趟：
/// 节点计数逐位照抄（成本模型与臂体预算都认它），局部对象字节只在声明处取
/// （与 `max_local_object_bytes` 同口径：不递归进表达式、不递归进嵌套函数）。
fn measure_items(items: &[BlockItem]) -> (usize, usize) {
    let mut nodes = 0usize;
    let mut max_bytes = 0usize;
    for it in items {
        let (n, b) = measure_item(it);
        nodes = nodes.saturating_add(n);
        max_bytes = max_bytes.max(b);
    }
    (nodes, max_bytes)
}

fn measure_item(item: &BlockItem) -> (usize, usize) {
    match item {
        BlockItem::Stmt(s) => measure_stmt(s),
        BlockItem::Decl(Decl::Var(v)) => {
            (1 + v.init.as_ref().map_or(0, expr_node_count), local_decl_frame_bytes(v))
        },
        BlockItem::Decl(Decl::Func(f)) => (
            1 + f.body.as_ref().map_or(0, |b| measure_items(&b.items).0),
            // 嵌套函数的局部住在它自己的帧里，与本次内联无关。
            0,
        ),
        BlockItem::Decl(Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_)) => (1, 0),
        BlockItem::Decl(Decl::Typedef { .. } | Decl::GlobalAsm { .. }) => (1, 0),
    }
}

fn measure_stmt(s: &Stmt) -> (usize, usize) {
    match s {
        Stmt::Return { val, .. } => (1 + val.as_ref().map_or(0, expr_node_count), 0),
        Stmt::Expr { e, .. } => (1 + expr_node_count(e), 0),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let (tn, tb) = measure_stmt(then_);
            let (en, eb) = else_.as_ref().map_or((0, 0), |e| measure_stmt(e));
            (1 + expr_node_count(cond) + tn + en, tb.max(eb))
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            let (bn, bb) = measure_stmt(body);
            (1 + expr_node_count(cond) + bn, bb)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let (in_n, in_b) = init.as_ref().map_or((0, 0), |s| measure_stmt(s));
            let (bn, bb) = measure_stmt(body);
            (
                1 + in_n
                    + cond.as_deref().map_or(0, expr_node_count)
                    + step.as_deref().map_or(0, expr_node_count)
                    + bn,
                in_b.max(bb),
            )
        },
        Stmt::Block { b, .. } => {
            let (n, m) = measure_items(&b.items);
            (1 + n, m)
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            let (pn, pm) = measure_items(prelude);
            let mut cn = 0usize;
            let mut cm = 0usize;
            for c in cases {
                let (bn, bm) = measure_items(&c.body.items);
                cn += 1
                    + c.val.as_ref().map_or(0, expr_node_count)
                    + c.range_end.as_ref().map_or(0, expr_node_count)
                    + bn;
                cm = cm.max(bm);
            }
            (1 + expr_node_count(expr) + pn + cn, pm.max(cm))
        },
        Stmt::Label { stmt, .. } => {
            let (n, m) = measure_stmt(stmt);
            (1 + n, m)
        },
        Stmt::GotoIndirect { expr, .. } => (1 + expr_node_count(expr), 0),
        Stmt::Invoke { call, .. } => {
            let (n, m) = measure_stmt(call);
            (1 + n, m)
        },
        Stmt::EhLandingPad {
            object, selector, ..
        } => (1 + expr_node_count(object) + expr_node_count(selector), 0),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            (
                1 + outputs
                    .iter()
                    .chain(inputs.iter())
                    .map(expr_node_count)
                    .sum::<usize>(),
                0,
            )
        },
        Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => (1, 0),
    }
}

/// Estimate the cost of inlining function `f` called with `args`.
///
/// Returns a frequency-weighted cost: lower is better; values above
/// `INLINE_COST_LIMIT_STMT` indicate the inlining would likely increase
/// code size.  The cost model is now primarily frequency-based (``is_hot`` /
/// ``is_cold``), not AST node count, so that hot functions are more aggressively
/// inlined and cold functions are discouraged from inlining.  A minimal size
/// proxy (item count) is retained as a secondary factor, with a base cost
/// that preserves the budget fallback mechanism for typical small funcs.
fn estimate_inline_cost(f: &FuncDecl, body: &Block, args: &[Expr]) -> usize {
    // Minimal size proxy: number of block items (statements/declarations) as a
    // stand-in for «AST node count».  This keeps the cost model cheap and
    // decouples it from recursive AST walking.  Base cost of 100 preserves
    // budget-fallback behavior while allowing frequency adjustments to shift
    // the effective threshold (hot: ~50, cold: ~500).
    let body_size: usize = body.items.len();
    let arg_count: usize = args.len();

    // Start from 100 as base cost, add size proxies.
    // This ensures small functions typically stay under the BodySplice limit
    // (120) but larger functions can exceed it, triggering budget fallback.
    // Frequency adjustments then move the effective threshold: hot (~50),
    // cold (~500), baseline (~100).
    let mut total_cost: usize = 100usize.saturating_add(body_size).saturating_add(arg_count);

    // Frequency-based adjustment (primary factor, replaces AST-node-count-only model):
    //   • is_hot  →  halve the cost (hot functions are worth inlining more aggressively)
    //   • is_cold →  multiply by 5  (cold functions should not be inlined)
    //   • otherwise →  no change (preserves backward compatibility for existing tests)
    if f.is_hot {
        total_cost = total_cost.saturating_div(2.max(1));
    } else if f.is_cold {
        total_cost = total_cost.saturating_mul(5);
    }

    total_cost
}

fn inline_calls_in_block(
    body: &mut Block,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    walk_arms: bool,
) {
    inline_calls_in_items(
        &mut body.items,
        funcs,
        level,
        caller_flatten,
        caller_is_hot,
        fenv_access,
        depth,
        walk_arms,
    );
}

/// 一个「项列表」层面的内联遍历。拆出来是为了让 `switch` 的 `prelude` 与块体走**同一套**
/// 分派：评审实测到 prelude 自己重写了一份 match（只认 `Stmt` 与嵌套 `Decl::Func`），
/// 于是 `switch (x) { int y = f(); case 0: … }` 里那个初值调用点不会被处理，而同一个形状
/// 在普通块里会（那一支受 `DCC_INLINE_SHAPE` 管，今天不可见，但两份规则已经开始漂）。
fn inline_calls_in_items(
    items: &mut Vec<BlockItem>,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    walk_arms: bool,
) {
    // 「声明初值」展开后的语句暂存在这里（下标, 待插入项），逆序插回：边遍历边
    // Vec::insert 与 iter_mut() 不能共存。
    let mut expanded_inits: Vec<(usize, BlockItem)> = Vec::new();
    for (i, item) in items.iter_mut().enumerate() {
        match item {
            BlockItem::Stmt(s) => inline_calls_in_stmt(
                s,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            ),
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &mut f.body {
                    // 嵌在词法里的函数是一个**独立的 caller**：预算按它自己的体量算（沿外层
                    // caller 的判决会连坐一个只有十几个节点的嵌套函数，反过来也会让超上限的
                    // 外层替它「预先批准」）。
                    inline_calls_in_block(
                        b,
                        funcs,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        depth,
                        arms_walkable(b),
                    );
                }
            },
            BlockItem::Decl(Decl::Var(v)) => {
                // 第 4 类形状：`T x = f(...)` 的声明初值，受
                // DCC_INLINE_SHAPE 管。展开机器只认语句形状，所以把它等价改写成
                // 「原位置留一个无初值声明 + 紧跟一条 x = f(...)」再交给同一条通道：
                // 变量还在自己的作域与位置上（生命周期、同名遮蔽、帧槽登记都不变），
                // 变的那一条赋值与 `x = f(...)` 逐字同路。不能把展开块包进嵌套块作用域
                // —— 那会把声明关进子里层，后面的使用点成了未解析名字，而本 pass 跑在
                // 语义分析之后：codegen 会把它懒注册成另一个栈槽（静默错值那一族）。
                //
                // 闸门只管「成本模型这条路」，不管 `__always_inline`：后者的兜底在下面
                // 那条 `inline_expr` 上（形状更宽，初值/初始化列表/嵌套位置都覆盖）。
                if (inline_shape_enabled(level) || (level >= 1 && caller_is_hot)) && level >= 1 {
                    // 只动自动存储期的普通局部：static/extern/TLS 的初值是**加载期**的事实
                    // （搬进作用域内的语句就变成每次执行），带 VLA/清理函数/寄存器绑定/
                    // 别名/asm label 的声明也不是「存个值」那么简单。
                    let plain_local = !v.is_static
                        && !v.is_extern
                        && !v.is_thread_local
                        && v.cleanup_fn.is_none()
                        && v.register_name.is_none()
                        && v.alias_name.is_none()
                        && v.asm_label.is_none()
                        && !type_has_vla_dim(&v.ty);
                    if plain_local && matches!(v.init, Some(Expr::Call { .. })) {
                        let init = v.init.take().expect("上面判过 Some");
                        let mut synth = Stmt::Expr {
                            e: Expr::Assign {
                                op: BinOp::Add,
                                l: Box::new(Expr::Ident {
                                    name: v.name.clone(),
                                    span: v.span.clone(),
                                    ty: v.ty.clone(),
                                }),
                                r: Box::new(init.clone()),
                                span: v.span.clone(),
                                ty: v.ty.clone(),
                            },
                            span: v.span.clone(),
                        };
                        // 走完整的语句通道（专属两条与通用成本路都可能在这条语句上接住），
                        // 所以「有没有展开」要问遍历本身。用本线程的展开计数判定，
                        // 不再把语句 `Debug` 成字符串前后比对（`Type` 的 `Debug` 会把
                        // 共享类型 DAG 整表打印，内核 TU 上是百 MB 级）。
                        let before = inline_expand_epoch();
                        inline_calls_in_stmt(
                            &mut synth,
                            funcs,
                            level,
                            caller_flatten,
                            caller_is_hot,
                            fenv_access,
                            depth,
                            walk_arms,
                        );
                        if inline_expand_epoch() == before {
                            // 什么也没接住：初值原样放回去，这一条与改动前逐字节相同。
                            v.init = Some(init);
                        } else {
                            expanded_inits.push((i + 1, BlockItem::Stmt(synth)));
                        }
                    }
                }
                // `__always_inline` 兜底（与上面的闸门无关）：初值里还留着这种调用点就在
                // **原位**展开。不走上面那条「改成赋值语句」的重写（那条受性能闸门管），
                // 而是把初值表达式交给 `inline_expr`——它对「体不是单 return」的强制内联
                // 调用会在原位生成 `({ ...; __rv; })`，在初始化器/初始化列表里都是合法
                // 表达式，于是 `struct S x = { .f = rip_rel_ptr(&g) }` 这种内核写法也能展开。
                if let Some(init) = v.init.take() {
                    if expr_has_forced_inline_call(&init, funcs, caller_flatten)
                        || expr_has_discarded_comma_call(&init, funcs)
                    {
                        v.init = Some(inline_expr(
                            init,
                            funcs,
                            level,
                            caller_flatten,
                            caller_is_hot,
                            fenv_access,
                            depth,
                        ));
                    } else {
                        v.init = Some(init);
                    }
                }
            },
            // 类型定义与 `asm` 声明里没有可展开的调用点（`GlobalAsm` 的文本本来就不在
            // 内联器视野里）。列全而不是 `_ => {}`：`Decl` 新加变体时必须在这里显式表态
            // （与上面的 [`item_node_count`]、`src/ast_dispatch.rs` 同一条纪律）。
            BlockItem::Decl(Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_)) => {},
            BlockItem::Decl(Decl::Typedef { .. } | Decl::GlobalAsm { .. }) => {},
        }
    }
    // 逆序插回：先插靠后的，前面那些待插下标才不会被撑位。
    for (at, it) in expanded_inits.into_iter().rev() {
        items.insert(at, it);
    }
}

/// 循环条件里的强制内联闸门（`DCC_INLINE_LOOP_COND`，默认**开**）。理由见
/// [`inline_calls_in_stmt`] 的 `Stmt::While`/`Stmt::Do` 两条臂注释。
fn inline_loop_cond_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_gate("DCC_INLINE_LOOP_COND", true))
}

/// 表达式位置普通 `static inline` 的闸门（`DCC_INLINE_EXPR_STATIC`）。
///
/// 关侧保留 之前的行为（表达式位置只接 `always_inline`/`flatten`），
/// 是 R5 的唯一回退开关。阶段默认**关**（产物逐字节不变）；
/// 五个夹具全绿后这里翻成默认**开**：表达式位置现在也接受普通
/// `static inline`，判据一律走 `inline_decision` 的 `InlinePos::Expr` 一组
/// （level>=2、cost<=`cost_limit(Expr)`、实参可绑定、体可整体搬移、非递归、
/// volatile 局部允许搬、`&p->field`/函数指示符保留）。
///
/// 翻默认的理由：不翻就等于「表达式位置的普通 static inline 永不展开」，
/// 而源码里绝大多数小函数既没写 `always_inline` 也没被 `flatten` 覆盖，
/// 于是帧/代码尺寸在真实内核代码上取不到收益。回退用
/// `DCC_INLINE_EXPR_STATIC=0`。
///
/// 可见性给到 `pub(crate)`：两条 **codegen 产物面**（`({…})` 出口归还动态栈、
/// 条件期的 sret 槽在分支落定后回收）也挂在这同一个开关上。它们不是优化器的决策，
/// 而是只有「新的展开形状」才会走到的发射路径；关掉开关时连这两条也回到旧行为，
/// 逐字节 A/B 才有一个真正的“翻开关前”的参照面。
pub(crate) fn inline_expr_static_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_gate("DCC_INLINE_EXPR_STATIC", true))
}

/// 布尔闸门共用的一个解析（三个 `DCC_INLINE_*` 闸门都走它）。
///
/// 为什么不能只认那四个词、其余一律当「关」：`DCC_INLINE_WALK=TRUE` 会静默变成关侧，
/// 而关侧正是配对 A/B 的**基准臂** —— 一个拼错的大小写就能把「开」的样本混进「关」的
/// 里去定结论。现在：明确的是/否都认，认不了就**警一行 + 按该闸门的默认值**（警不进产物，
/// 不坏可复现：同一 env 同一产物）。
fn parse_gate(name: &str, default: bool) -> bool {
    let raw = match std::env::var(name) {
        Ok(v) => v,
        Err(_) => return default,
    };
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        "" => default,
        other => {
            eprintln!(
                "dcc: 警告: {name}={other} 不是 1/0/true/false/on/off，已按默认值 {default} 处理"
            );
            default
        },
    }
}

/// 内联「调用点形状」这一族的归因闸门（`DCC_INLINE_SHAPE`）。
/// 它只管新接的两类：`x op= f(...)`（脱糖形态）与**声明初值** `int x = f(...)`。
/// 已实测过的三类（`x = f()` / `y = x = f()` / `if (f())`）不在它名下 —— 那三类的默认值
/// 已经由 15 轮配测定为开（median(r)=0.9514，SQLite 边际 −4.9%），把它们一起关掉
/// 会把那个已经记账的结论抹掉。与 `blockopt::level()` 同一纪律：`OnceLock` 只读一次 env。
///
/// **默认关**（实测，与另外三条同处置）：机制与判据都在，但配对量出来是
/// 负的 —— Lua `fib(32)` `median(r)=1.0188`（CI [0.9987,1.0351]，4/15 轮更快），
/// SQLite 20 万行负载 `median(r)=1.0135`（CI [0.9965,1.0240]）；而 SQLite 那个与开臂
/// **同一二进制**的 dup 臂自己报 1.0212 ⇒ 两个同二进制臂方向一致地慢，这不是位置效应。
/// 代价的另一面是体量：Lua 二进制 +53KB（1.14MB→1.19MB）、sqlite3.o +346KB（7.69MB→8.03MB）。
/// 结构原因也说得清：这两类的展开比 `x = f()` 多一个「结果临时量 + 再存回」的固定开销，
/// 而 `estimate_inline_cost` 只看 callee 体与实参，看不到这份 per-site 开销 —— 把它计入
/// 成本模型（或按调用点数量限制这两类）才能重开。注意这与 `DCC_INLINE_WALK` 的展开预算
/// **不是同一条待办**：预算已经做完并把 WALK 翻成默认开，而这两类的回退与 caller 体量无关
/// （体量代价只有 +53KB/+346KB，远碰不到预算那一档的内存墙）。
///
/// Phase-5 复评：P0 去掉赋值结果回读、32 位自搬移与冗余扩展后每站点固定开销下降；
/// 仍只在 **PGO hot caller** 上默认放行声明初值形状（cold/普通 -O2 保持旧默认，
/// 避免重新引入 1.4–1.9% 的实测回退），-O3 维持原行为；`DCC_INLINE_SHAPE=1` 仍可
/// 强制打开。`inline_shape_enabled` 的显式 override 仍优先。
fn inline_shape_enabled(level: u8) -> bool {
    static OVERRIDE: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let ov = *OVERRIDE.get_or_init(|| match std::env::var("DCC_INLINE_SHAPE") {
        Ok(_) => Some(parse_gate("DCC_INLINE_SHAPE", false)),
        Err(_) => None,
    });
    // Default remains off below -O3 (the measured negative perf tradeoff);
    // -O3 enables the declaration-init / compound-assign shapes as part of
    // aggressive inlining.  An explicit DCC_INLINE_SHAPE=0/1 still wins.
    // Giant amalgamation TUs keep the -O2 shape: O3 buys no runtime gain there
    // and expands compile time through aggressive/arm inlining.
    ov.unwrap_or(level >= 3 && !giant_amalgamation_tu())
}

/// 表达式里是否还留着「必须展开」的调用点：callee 是 `__always_inline`，或 caller 自己
/// 带 `flatten` 属性（那种 caller 的每个调用点都必须展开）。
///
/// 为什么要单独判它，而不是直接拿 [`inline_shape_enabled`] 当条件：那个闸门的默认关是
/// **性能**结论（声明初值/脱糖赋值两类展开使得 Lua `fib(32)` 慢 1.9%、SQLite 慢 1.4%），
/// 而 `__always_inline` 是**语义**要求。不展开的代价不是「多一次调用」而是「编译器还得
/// 另发一份独立副本」，而内核里带 `"i"(形参)` 的 always_inline 函数（`asm/asm.h` 的
/// `rip_rel_ptr`、`cpufeature.h` 的 `_static_cpu_has`）副本本身根本编不出来——实测报
/// `impossible constraint in 'asm' ... (expression: p)`（`arch/x86/boot/startup/gdt_idt.c`）。
/// 表达式里是否存在「逗号左侧的 static 调用」——值被丢弃、可按语句展开。
///
/// 只看形状不看成本：是否真的展开由 [`try_static_inline_general`] 的成本模型决定。
/// 这条谓词的用途只有一个：声明初值路径平时**不**走 [`inline_expr`]（那条只给
/// `__always_inline` 兜底），而 `T x = (chk(...), expr);` 这种内核宏产物就卡在这条
/// 谓词上（现场见 [`inline_expr`] 的 `Expr::Comma` 臂）。
fn expr_has_discarded_comma_call(e: &Expr, funcs: &InlineTable) -> bool {
    let mut found = false;
    walk_expr_ref(e, &mut |x| {
        if found {
            return;
        }
        if let Expr::Comma { l, .. } = x {
            if let Expr::Call { callee, .. } = l.as_ref() {
                if let Expr::Ident { name, .. } = callee.as_ref() {
                    if funcs
                        .get(&name.name)
                        .is_some_and(|f| f.is_static && !f.is_noinline)
                    {
                        found = true;
                    }
                }
            }
        }
    });
    found
}

fn expr_has_forced_inline_call(e: &Expr, funcs: &InlineTable, caller_flatten: bool) -> bool {
    let sub = |x: &Expr| expr_has_forced_inline_call(x, funcs, caller_flatten);
    match e {
        Expr::Call { callee, args, .. } => {
            let forced = caller_flatten
                || match callee.as_ref() {
                    Expr::Ident { name, .. } => {
                        funcs.get(&name.name).is_some_and(|f| f.is_always_inline)
                    },
                    _ => false,
                };
            forced || sub(callee) || args.iter().any(sub)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            sub(l) || sub(r)
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => sub(x),
        Expr::Cond {
            cond, then_, else_, ..
        } => sub(cond) || sub(then_) || sub(else_),
        Expr::Index { arr, idx, .. } => sub(arr) || sub(idx),
        Expr::Member { expr, .. } => sub(expr),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => sub(x),
                InitItem::Designated { value, designator } => {
                    let idx_hit = match &**designator {
                        crate::ast::Designator::Index(x) => sub(x),
                        _ => false,
                    };
                    idx_hit || sub(value)
                },
            })
        },
        Expr::StmtExpr { block, .. } => block.items.iter().any(|it| match it {
            BlockItem::Stmt(s) => stmt_has_forced_inline_call(s, funcs, caller_flatten),
            BlockItem::Decl(Decl::Var(v)) => v
                .init
                .as_ref()
                .is_some_and(|x| expr_has_forced_inline_call(x, funcs, caller_flatten)),
            BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().is_some_and(|b| {
                b.items.iter().any(|it| match it {
                    BlockItem::Stmt(s) => stmt_has_forced_inline_call(s, funcs, caller_flatten),
                    BlockItem::Decl(Decl::Var(v)) => v
                        .init
                        .as_ref()
                        .is_some_and(|x| expr_has_forced_inline_call(x, funcs, caller_flatten)),
                    _ => false,
                })
            }),
            _ => false,
        }),
        Expr::VaArg { ap, .. } => sub(ap),
        Expr::Offsetof { data, .. } => data.indices.iter().any(|x| sub(x)),
        _ => false,
    }
}

/// [`expr_has_forced_inline_call`] 的语句版：只用来在 `StmtExpr` 体里下探。
fn stmt_has_forced_inline_call(s: &Stmt, funcs: &InlineTable, caller_flatten: bool) -> bool {
    let sub_e = |x: &Expr| expr_has_forced_inline_call(x, funcs, caller_flatten);
    let sub_s = |x: &Stmt| stmt_has_forced_inline_call(x, funcs, caller_flatten);
    match s {
        Stmt::Expr { e, .. } => sub_e(e),
        Stmt::Return { val, .. } => val.as_ref().is_some_and(sub_e),
        Stmt::Block { b, .. } => b.items.iter().any(|it| match it {
            BlockItem::Stmt(x) => sub_s(x),
            BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(sub_e),
            _ => false,
        }),
        Stmt::If {
            cond, then_, else_, ..
        } => sub_e(cond) || sub_s(then_) || else_.as_ref().is_some_and(|x| sub_s(x)),
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => sub_e(cond) || sub_s(body),
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().is_some_and(|x| sub_s(x))
                || cond.as_deref().is_some_and(sub_e)
                || step.as_deref().is_some_and(sub_e)
                || sub_s(body)
        },
        _ => false,
    }
}

/// 内联覆盖面补漏的归因闸门。它管的两件事：
///   * 遍历下探 `Stmt::Label` / `Stmt::Switch` 臂体 / `Stmt::GotoIndirect`（受
///     [`arms_walkable`] 的「体量上限 或 线程化派发形状」约束，这是它能默认开的唯一原因）；
///   * `always_inline` 带控制流时在通用路上被接住。
///
/// **默认开**，由 15 轮同轮配对定下来（数字在，四臂格阵）：
///
/// * 最终默认（只开体量通道，上限 800 节点）：Lua `fib(32)` **`median(r)=0.9462`**
///   （CI [0.9385,0.9639]，15/15 轮更快，基准臂 p50 292.6ms ⇒ 默认档 p50 278.3ms）；
///   同一轮 dup 臂（与基准同一二进制）自己报 0.9959 ⇒ 那 5% 远在仪器地板外；
///   SQLite `median(r)=0.9988`（CI [0.9698,1.0043]）而 dup 臂自己 0.9817 ⇒ **中性**。
/// * 再叠上「线程形 caller 不管多大都走」那一通道：Lua 反而略差（0.9529）且 `luaV_execute`
///   多 460 条 ⇒ 那条单独做成 `DCC_INLINE_WALK_THREADED`，**默认关**。
/// * 不设预算（旧记）：`-O2` 编 `sqlite3.c` 峰值 RSS 6.77~6.83GB 被 OOM 杀死（基线 5.71~6.39GB）。
///
/// 这个闸门让产物**变大**（臂体展开就是把体复制进调用点：默认档上
/// sqlite3.o +459KB），而静态条数在本仓从来不能单独证明收益（案底：删 135 条
/// `jmp` 反而慢 3.8%）。与 `blockopt::level()`/`jumptable_enabled()` 同一条纪律：
/// `OnceLock` 只读一次 env。
fn inline_walk_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_gate("DCC_INLINE_WALK", true))
}

/// 报障用的**按名字否决**名单：`DCC_INLINE_NOT=releasePage,foo` 里点名的 callee 在任何
/// 一条内联通道都不展开（等价于给它临时挂上 `noinline`）。
///
/// 为什么需要它：`-O2` 有一条成本模型驱动的通用体内联通道，验一个假设要重编一次全量；
/// 而 trace 只报 callee 不报 caller，「哪一次展开把代码弄错」从日志里看不出。有了名字
/// 名单就能按**半区**二拍：否决一批 → 重编一次 → 症状消失就说明 culprit 在这半里。
/// 与 `DCC_OPT_SKIP`/`DCC_SSA_OFF` 同一纪律：只在报障时设置，不参与任何判据，不进产物。
fn inline_not_listed(name: &str) -> bool {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        std::env::var("DCC_INLINE_NOT")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    })
    .iter()
    .any(|n| n == name)
}

/// 「臂体展开」预算的默认节点上限（caller 体的 AST 节点数）。`usize::MAX` = 不设预算。
///
/// 定值靠格阵扫描（四臂格阵）：上限只影响「哪些 caller 能走进臂体」，而预算量尺本身
/// 必须是完整的 AST 节点数（见 [`stmt_node_count`] 的教训注：标签形只计 1 时预算对 Lua
/// 完全失效，那一档扫出来的「中性」不是预算的功劳）。
const INLINE_ARM_BODY_NODES_DEFAULT: usize = 800;

/// caller 体的 AST 节点数（预算的量尺）。饱和加法：预算只需要「有没有超上限」这一个比特，
/// 巨大的 TU 里让计数器顶到 `usize::MAX` 也不会变出一个「不超」的假象。
fn arm_body_nodes(body: &Block) -> usize {
    let mut nodes = 0usize;
    for it in &body.items {
        nodes = nodes.saturating_add(item_node_count(it));
    }
    nodes
}

/// 本函数的臂体展开预算（第一块）：caller 体不超过 `INLINE_ARM_BODY_NODES`
/// 个 AST 节点才走进 `Label`/`Switch` 臂体。
///
/// 为什么按 caller 体量而不是按展开次数：实测 WALK 全开时 `-O2` 编 `sqlite3.c` 的峰值 RSS
/// 从 6.39GB 推到 6.77GB 并被 OOM 杀死（本机 7GB），而 `lvm.c` 只多 86MB —— 代价集中在
/// 「巨大的函数 × 几十个臂各复制一份体」那一族。先按 caller 体量挡掉那一族，小函数臂体的
/// 收益才留得下来。
///
/// 注意它**只**管「走进臂体」这一件事：顶层调用点的展开从来不受预算约束（那是补漏之前的
/// 行为），所以不要把这一条读成「按 caller 体量限制展开」。
///
/// 上限只读一次 env（`DCC_INLINE_WALK_MAX`）：与 `blockopt::level()`/`jumptable_enabled()`
/// 同一条纪律，发射途中换规则会造出没人能复现的产物。解析失败不默默回到默认值：那会让
/// 门限扫描得到「预算不影响这一族」的假阴性，所以下一行警到 stderr（不进产物，不影响可复现）。
fn arm_budget_ok_for(body: &Block) -> bool {
    let limit = arm_budget_limit();
    if limit == usize::MAX {
        return true;
    }
    arm_body_nodes(body) <= limit
}

/// 本函数的控制流是不是**线程化派发**（threaded code）：体内有 `goto *表[..]` 站点。
///
/// 事实直接从 [`crate::ast_dispatch::collect`] 取（发射端决定「跳表基址能不能常驻
/// `%rbp`」用的是同一个判据，两边不得各自写一份）。
fn has_threaded_dispatch(body: &Block) -> bool {
    crate::ast_dispatch::collect(body)
        .tables
        .iter()
        .any(|(_, sites)| *sites > 0)
}

/// 线程形通道的开关（`DCC_INLINE_WALK_THREADED`）。**默认关**，理由是实测而非新形状看起来该赚：
/// 四臂同轮配对（Lua `fib(32)`，25 轮，基准=两通道全关）——
/// 只开体量通道（上限 300）`median(r)=0.9604`（CI [0.9464,0.9731]，22/25）、上限 800 **0.9704**
/// （CI [0.9437,0.9832]，22/25），而只开线程形通道 `0.9974`（不可判，与 dup 地板同带）。
/// ⇒ 那笔收益全在体量通道里，线程形那一半（`luaV_execute` 自己 +460 条）**买不到时间**，
/// 反而多付 I-cache 与编译内存 ⇒ 按 只留机制与判据，默认关。
/// 与同族闸门同一纪律：`OnceLock` 只读一次 env。
fn threaded_channel_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_gate("DCC_INLINE_WALK_THREADED", false))
}

/// 「能不能走进 `Label`/`Switch` 臂体」的总准入。
///
/// 两个通道，满一即过（各自可关）：
///   * 体量：caller ≤ `DCC_INLINE_WALK_MAX` 节点（[`arm_budget_ok_for`]）—— 小函数里臂体的
///     展开总量天然有限；
///   * 形状：函数是线程化派发（[`has_threaded_dispatch`]）—— 不管多大都走
///     （[`threaded_channel_enabled`]）。
///
/// 为什么要两个通道而不是只按体量（本轮实测）：Lua 的那笔收益**恰好住在最大的那个 caller
/// 附近** —— `luaV_execute` 是 18713 个节点，而 SQLite 的 `sqlite3VdbeExec` 是 16847 个，
/// 两者只差 10%，**没有任何一个体量阈值能既放进前者又拦下后者**（上一轮扫出的 MAX=800 能
/// 分开它们，靠的是 `stmt_node_count` 把 `Stmt::Label` 只计成 1 这个 bug，不是预算本身）。
/// 形状能分开它们（`luaV_execute` 有 80 个 `goto *disptab[..]` 站点，SQLite 在内联时点上
/// 一个也没有：它的稠密 `switch` 要到 `run_ssa_passes` 里的 `lower_switches_in_func` 才
/// 改写成线程形，而 `function_inline` 跑在它前面），但**分开它们不划算**：四臂配实测到
/// 只开线程通道对运行时没有可证效应（[`threaded_channel_enabled`] 里那四个数），所以它
/// 默认关，只留机制与本文件的判据。
///
/// 机制上为什么该这样分：线程化派发里每个 handler 尾部都是一条**间接跳转边**，把调用点展开
/// 在 handler 体内能把「跳完就碰到的那个 call」直接消掉；普通 `switch` 的 case 体之间是
/// 汇聚到同一个 join 的直跳，展开只是把体复制进去换 I-cache。
///
/// 适用边界（不得读成「线程形 unlimited」）：本版只在两个载体上量过 —— `lvm.c`（开线程通道
/// 后峰值 RSS +86MB，产物 +460 条）与 `sqlite3.c`。一个巨大的线程形 TU 仍需要重新量内存，
/// 那条列在。
fn arms_walkable(body: &Block) -> bool {
    arm_budget_ok_for(body) || (threaded_channel_enabled() && has_threaded_dispatch(body))
}

/// 预算上限（env `DCC_INLINE_WALK_MAX`，只读一次）。拆成单独一个函数是为了让
/// `DCC_INLINE_TRACE` 能打出「哪个 caller 被哪条线挡住」（函数名在调用点才有）。
fn arm_budget_limit() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| match std::env::var("DCC_INLINE_WALK_MAX") {
        Ok(v) => match v.trim().parse::<usize>() {
            Ok(n) => n,
            Err(_) => {
                eprintln!(
                    "dcc: 警告: DCC_INLINE_WALK_MAX={v:?} 不是非负整数，已改用默认值 {}",
                    INLINE_ARM_BODY_NODES_DEFAULT
                );
                INLINE_ARM_BODY_NODES_DEFAULT
            },
        },
        Err(_) => INLINE_ARM_BODY_NODES_DEFAULT,
    })
}

/// 「这次投机内联被成本模型否掉」的两个互不相同的理由。
///
/// 分开表达是为了让 `DCC_INLINE_TRACE` 的日志说人话：一个量的是**代码体积**
/// （节点数），另一个量的是**栈帧**（字节）。两者在 gcc 里也是两个独立的闸门
/// （`max-inline-insns-*` 与 `--param large-stack-frame`）。
enum InlineCostReject {
    /// 体量超阈值（`estimate_inline_cost` 的量与 [`cost_limit`] 的限额）
    Cost {
        cost: usize,
        limit: usize,
        sites: usize,
    },
    /// 大局部对象闸门（[`INLINE_LARGE_LOCAL_BYTES`]）
    LargeFrame { bytes: usize, sites: usize },
}

/// 把嵌在表达式里的 `__always_inline`/`flatten` 调用在**原本求值位置**展开成语句表达式。
///
/// 为什么需要它（而不是「多一个优化」）：内核 `arch/x86/include/asm/cpufeature.h` 的
/// `static_cpu_has(bit)` 展开后是
/// `(__builtin_constant_p(...) && REQUIRED_MASK_BIT_SET(...)) ? 1 : _static_cpu_has(bit)`，
/// 三元条件折成常量之前（以及 `if (cpu_feature_enabled(X) && other)` 这种 `&&` 里），
/// 调用点都不在 `call_site_shape` 已接的四形（表达式语句/赋值/尾位置/整条条件）里。
/// 不展开就不是「少内联」而是**产物错**：`_static_cpu_has` 自己那份副本的
/// `[feature] "i" (bit)` 只能拿到寄存器，`.altinstr_aux`/`.altinstructions` 里就留下
/// 一条指向寄存器名的野重定位（以前 objtool 报的 `special: can't find orig instruction`
/// 与 `vmlinux.o` 里 98 条 `→ rax` 就是它）。
///
/// 不另开一份展开机器：把这条调用暂时摆成一个临时的 `rv = callee(实参);` 语句交给
/// `try_static_inline_general`（形参绑定、标签改名、`return` 改写、出口标签那一整套
/// 都在它里），然后把它生成的块搬进 `({ ...; rv; })`。于是展开发生在调用原本的
/// 求值位置（而不是提到语句开头），短路/三元里「不该跑的那一支」不会被跑。
///
/// 档位：只接「程序员明说必须内联」的 callee（`always_inline`/`flatten`）；普通
/// `static inline` 的放宽已在 2026-11-02 试过并退回（证据与待修形状写在函数体里）。
fn inline_forced_call_as_stmt_expr(
    callee: &str,
    args: &[Expr],
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    call_ty: Type,
    span: Span,
    allow_effectful_args: bool,
) -> Option<Expr> {
    // 与语句位置那条臂同口径：-O2 起才走通用展开机器。
    // 深度用强制内联自己的线（本函数只接强制内联的 callee，见下面的
    // `is_always_inline || caller_flatten` 判据）：内核准入链本身就有 7 层，
    // 共用 8 层会把最后一层留在外面（外带副本 ⇒ 陷阱引用）。
    let f = funcs.get(callee)?;
    let body = match f.body.as_ref() {
        Some(b) => b,
        None => {
            trace_inline_decision(callee, "REJECT", "expr-inline: 无函数体");
            return None;
        },
    };
    // 准入全部在 `inline_decision`（`gates::STMT_EXPR`）。这一形把语句位置
    // 展开机器借到表达式位置，所以它的判据集是「语句展开 + 臂体预算 + 值位置」。
    // `YieldRule::ReturnExprJumpFree` 就是那句顺序约束：单 `return` 且能逐表达式
    // 替换的体不在这里抢；但返回表达式里已带出口标号（上一轮内联造的）时，
    // `try_inline_call` 也搬不动，这里必须接（见下）。
    let req = InlineRequest {
        position: InlinePos::Expr,
        mech: InlineMech::BodySplice,
        callee: f,
        funcs,
        caller_flatten,
        caller_is_hot,
        level,
        call_sites: funcs.call_sites(callee),
        args_len: args.len(),
        args,
        args_have_side_effects: args.iter().any(crate::semantics::expr_has_side_effects),
        allow_effectful_args,
        allow_unforced: false,
        walk_arms: false,
        fenv_access,
        dest: DestShape::Value,
        cost: 0,
        cost_known: false,
        depth,
        in_return: false,
        variadic_pack_ok: false,
        yield_rule: YieldRule::ReturnExprJumpFree,
        expr_static_allowed: inline_expr_static_enabled(),
        gates: if inline_expr_static_enabled() {
            gates::STMT_EXPR_OPEN
        } else {
            gates::STMT_EXPR
        },
        facts: None,
    };
    match inline_decision(&req) {
        InlineVerdict::Accept { .. } => {},
        verdict => {
            trace_inline_decision(callee, "REJECT", verdict.reject_reason());
            return None;
        },
    }

    // 借道一条语句形状的调用点：`__inlexpN$rv = callee(实参);`
    let uid = STMT_INLINE_UID.fetch_add(1, Ordering::Relaxed);
    let rv_name = format!("__inlexp{}$rv", uid);
    let ret_ty = f.ret_ty.clone();
    let callee_expr = Expr::Ident {
        name: Ident {
            name: callee.to_string().into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: Type::Void,
    };
    let mut s = Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: rv_name.clone().into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: ret_ty.clone(),
            }),
            r: Box::new(Expr::Call {
                callee: Box::new(callee_expr),
                args: args.to_vec(),
                span: span.clone(),
                ty: ret_ty.clone(),
            }),
            span: span.clone(),
            ty: ret_ty.clone(),
        },
        span: span.clone(),
    };
    // 先声明结果临时量（与展开块同地），展开机器只往它写入。
    let mut items: Vec<BlockItem> = vec![BlockItem::Decl(Decl::Var(Box::new(plain_var_decl(
        ret_ty.clone(),
        rv_name.clone(),
        None,
        &span,
    ))))];
    if !try_static_inline_general(&mut s, funcs, level, caller_is_hot, depth, allow_effectful_args)
    {
        trace_inline_decision(callee, "REJECT", "expr-inline: 借道语句被通用臂拒了");
        return None;
    }
    let expanded = match s {
        Stmt::Block { b, .. } => b.items,
        _ => {
            trace_inline_decision(callee, "REJECT", "expr-inline: 展开结果不是块");
            return None;
        },
    };
    items.extend(expanded);
    // 展开体内可能还有嵌在表达式里的强制内联调用：同一个机制递归进去（深度 +1 兜底）。
    let walk_arms = arms_walkable(body);
    inline_calls_in_items(
        &mut items,
        funcs,
        level,
        caller_flatten,
        caller_is_hot,
        fenv_access,
        depth + 1,
        walk_arms,
    );
    // `({ ...; __rv; })`：语句表达式的值就是最后一个表达式。
    items.push(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Ident {
            name: Ident {
                name: rv_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: ret_ty.clone(),
        },
        span: span.clone(),
    }));
    Some(Expr::StmtExpr {
        block: Box::new(Block {
            items,
            span: span.clone(),
        }),
        span,
        ty: call_ty,
    })
}

/// 「值被丢弃」的表达式位置上，对返回 **void** 的强制内联 callee 做展开。
///
/// 现场：`scoped_seqlock_read()` 把 `__scoped_seqlock_next(&_s, lock, ss_lock_irqsave)`
/// 摆在 `for (…; _s.state != ss_done; <这里>)` 的 step 上。step 的值没人读，但
/// [`inline_expr`] 只有「值位置」一条通道：`void` 的 callee 在那里被一律拒绝（先要
/// 声明结果临时量接住返回值）⇒ 调用点留在原地 ⇒ 必须另发一份 out-of-line 副本 ⇒
/// 副本里 `case ss_done: __scoped_seqlock_bug();` 的 canary 保住了一条对**故意不定义**
/// 符号的重定位 ⇒ `ld vmlinux` 报 `undefined reference to '__scoped_seqlock_bug'`
/// （实测 `kernel/sched/build_policy.o` 两条：bug 与 invalid_target）。
///
/// 借道语句级通用臂：`Dest::Discard` 本来就不需要结果临时量（见 [`Dest`]），展开结果
/// 包成 `({ … })` 就能回到 step 位置 —— 语义上与一条表达式语句逐字等价（求值后丢弃），
/// 包出来的 `StmtExpr` 标 `void`。
fn inline_discarded_call_expr(
    e: &Expr,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    walk_arms: bool,
    allow_unforced: bool,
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
    let f = funcs.get(&name.name)?;
    // 丢弃位置的准入在 `inline_decision`（`gates::DISCARDED`）：只判档位/深度/
    // 「void 且 forced 或调用点明说」；成本与体形由借道的 `try_static_inline_general`
    // 再判一次（它会重新走 `BODY_SPLICE`）。
    let req = InlineRequest {
        position: InlinePos::Discarded,
        mech: InlineMech::BodySplice,
        callee: f,
        funcs,
        caller_flatten,
        caller_is_hot,
        level,
        call_sites: funcs.call_sites(&name.name),
        args_len: args.len(),
        args,
        args_have_side_effects: args.iter().any(crate::semantics::expr_has_side_effects),
        allow_effectful_args: false,
        allow_unforced,
        walk_arms,
        fenv_access,
        dest: DestShape::Discarded,
        cost: 0,
        cost_known: true,
        depth,
        in_return: false,
        variadic_pack_ok: false,
        yield_rule: YieldRule::Never,
        expr_static_allowed: false,
        gates: gates::DISCARDED,
        facts: None,
    };
    match inline_decision(&req) {
        InlineVerdict::Accept { .. } => {},
        verdict => {
            trace_inline_decision(&name.name, "REJECT", verdict.reject_reason());
            return None;
        },
    }
    let mut s = Stmt::Expr {
        e: e.clone(),
        span: span.clone(),
    };
    if !try_static_inline_general(&mut s, funcs, level, caller_is_hot, depth, false) {
        return None;
    }
    let Stmt::Block { b, .. } = s else {
        return None;
    };
    let mut items = b.items;
    // 展开体内可能还有嵌在表达式里的强制内联调用：同一个机制递归进去（深度 +1 兜底）。
    inline_calls_in_items(
        &mut items,
        funcs,
        level,
        caller_flatten,
        caller_is_hot,
        fenv_access,
        depth + 1,
        walk_arms,
    );
    trace_inline_decision(
        &name.name,
        "INLINE",
        "discarded-position void call (block wrapped as stmt-expr)",
    );
    Some(Expr::StmtExpr {
        block: Box::new(Block {
            items,
            span: span.clone(),
        }),
        span: span.clone(),
        ty: Type::Void,
    })
}

fn inline_calls_in_stmt(
    s: &mut Stmt,
    funcs: &InlineTable,
    level: u8,
    caller_flatten: bool,
    caller_is_hot: bool,
    fenv_access: bool,
    depth: u32,
    walk_arms: bool,
) {
    // always_inline / flatten 且函数体含局部声明: 语句级展开.
    // 成功后调用点已被替换为展开后的块, 无需再做表达式级内联.
    if try_stmt_inline_call(s, funcs, level, caller_flatten, caller_is_hot, depth, walk_arms) {
        return;
    }
    // -O2 起的小 `static` 函数体（带控制流）成本模型内联。展开后立刻
    // 递归走进新块（实参里可能还有可调用的直接调用），深度 +1 兜底。
    if try_static_inline_general(s, funcs, level, caller_is_hot, depth, false) {
        inline_calls_in_stmt(
            s,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth + 1,
            walk_arms,
        );
        return;
    }
    match s {
        Stmt::Return { val: Some(e), .. } => {
            *e = inline_expr(
                e.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
        },
        Stmt::Expr { e, .. } => {
            *e = inline_expr(
                e.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            )
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            *cond = inline_expr(
                cond.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
            inline_calls_in_stmt(
                then_,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            );
            if let Some(e) = else_ {
                inline_calls_in_stmt(
                    e,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                    walk_arms,
                );
            }
        },
        Stmt::Block { b, .. } => inline_calls_in_block(
            b,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth,
            walk_arms,
        ),
        // 循环条件与 `for` 的条件/步进同口径：以前这两支只往下走 body，条件里的
        // `__always_inline` 调用点一字未动。残留的调用点逼编译器另发一份 callee 副本，
        // 而带 `"i"(形参)` 的副本（`cpufeature.h` 的 `_static_cpu_has`）根本编不出来 ——
        // 实测 `arch/x86/kernel/fpu/xstate.o`、`arch/x86/events/core.o` 报 E0311。
        // `for (; f(); )` 一直是好的，因为 For 支有这条 cond；这里补的就差 `while`/`do`。
        //
        // 闸门 `DCC_INLINE_LOOP_COND`（默认**开**）留着是给配对 A/B 与回归时逐形退回用的：
        // 这一臂接进来时曾把本来能编的 `kernel/sched/build_utility.o` 顶坏（`do { … } while
        // (test_bit_acquire(…) && !ret)` 里 `__builtin_constant_p(形参)` 的三元两条分支都被
        // 展开，死分支带进 `Stmt::Label` 后再也剪不动）。当时用这一臂退回保住了全树，
        // 事后定案：真正的根因是**那个三元条件本身没被折**（见 `fold_expr` 的 `Expr::Cond`
        // 臂与 `prune_spliced_items`），不是循环条件不该下探；两边都修完之后
        // `wait_bit.o`、`ptrace.o` 在开着这一臂时实测 `rc=0`。
        Stmt::While { cond, body, .. } if inline_loop_cond_enabled() => {
            *cond = inline_expr(
                cond.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
            inline_calls_in_stmt(
                body,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            );
        },
        Stmt::Do { body, cond, .. } if inline_loop_cond_enabled() => {
            *cond = inline_expr(
                cond.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
            inline_calls_in_stmt(
                body,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            );
        },
        // 闸门关着时回到之前的形状：只往下走 body，条件不动（与改前逐字一致）。
        Stmt::While { body, .. } | Stmt::Do { body, .. } => inline_calls_in_stmt(
            body,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth,
            walk_arms,
        ),
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(c) = cond {
                **c = inline_expr(
                    (**c).clone(),
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                );
            }
            if let Some(st) = step {
                // step 的值被丢弃（gcc 的语义与表达式语句同），所以 void 的强制内联
                // callee 在这一格上必须照样展开 —— 见 [`inline_discarded_call_expr`]。
                **st = match inline_discarded_call_expr(
                    &*st,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                    walk_arms,
                    false,
                ) {
                    Some(expanded) => expanded,
                    None => inline_expr(
                        (**st).clone(),
                        funcs,
                        level,
                        caller_flatten,
                        caller_is_hot,
                        fenv_access,
                        depth,
                    ),
                };
            }
            if let Some(i) = init {
                inline_calls_in_stmt(
                    i,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                    walk_arms,
                );
            }
            inline_calls_in_stmt(
                body,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            );
        },
        // 补漏：臂体里的调用点要能进内联决策。两种臂体：
        //   * 源码级 computed goto（Lua）：`vmcase(l)` 展开就是 `L_OP_x: {…}`，臂体挂在
        //     `Stmt::Label` 下面（这种函数能把跳表基址常驻 `%rbp`）；
        //   * 普通 `Stmt::Switch`（sqlite3VdbeExec 那 185 个 case 体）。
        // 时序上要记住：稠密 switch 改写成「界检 + `goto *表[idx]` + 一串标签」的
        // `lower_switches_in_func` 在 `run_ssa_passes` 里，而 `function_inline` 跑在它**前面**
        // ⇒ 内联时点上 VdbeExec 还是 `Stmt::Switch`（走下面那条臂），Label 臂接的是 Lua 那种
        // 源码级标签。两条以前都落进 `_ => {}`，所以除了最上面那一条分派，整个 VdbeExec
        // 没有任何调用点进过内联决策。
        Stmt::Label { stmt, .. } if inline_walk_enabled() && walk_arms => inline_calls_in_stmt(
            stmt,
            funcs,
            level,
            caller_flatten,
            caller_is_hot,
            fenv_access,
            depth,
            walk_arms,
        ),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } if inline_walk_enabled() && walk_arms => {
            *expr = inline_expr(
                expr.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
            // `case` 的值必须是常量表达式，不对它做内联。prelude **与块体走同一套分派**
            // （`inline_calls_in_items`）：这里以前自己写了一份 match（只认 `Stmt` 与嵌套
            // `Decl::Func`），于是 `switch (x) { int y = f(); case 0: … }` 的初值调用点
            // 被默默跳过，而同样的形状在普通块里会被处理 —— 两份规则开始漂。
            inline_calls_in_items(
                prelude,
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
                walk_arms,
            );
            for c in cases.iter_mut() {
                inline_calls_in_block(
                    &mut c.body,
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                    walk_arms,
                );
            }
        },
        // `goto *expr` 的下标/基址里可能藏着调用（`goto *tab[f()]`）。只处理表达式，
        // 不在这一条上做任何结构改写。
        Stmt::GotoIndirect { expr, .. } if inline_walk_enabled() && walk_arms => {
            **expr = inline_expr(
                *expr.clone(),
                funcs,
                level,
                caller_flatten,
                caller_is_hot,
                fenv_access,
                depth,
            );
        },
        // 臂体/间接跳转按预算闸门整块跳过时记一笔：`function_inline` 的强制内联兜底
        // 第二趟只可能在这些子树里找到首趟漏掉的 `__always_inline` 调用点。没有它们
        // 就不必再整棵体重走一遍。闸门没开（`inline_walk_enabled() == false`）时连兜底
        // 那趟都不会跑，不必记。
        Stmt::Label { .. } | Stmt::Switch { .. } | Stmt::GotoIndirect { .. }
            if !walk_arms && inline_walk_enabled() =>
        {
            note_inline_walk_skipped();
        },
        // `asm goto` 的操作数是**完整 C 表达式**，与 `Stmt::AsmGoto` 的准入扫描
        // （`note_asm_operand_roots`）看的是同一批节点，但以前没有一条展开臂：
        // `asm goto("…" : : "r"(ai(x)) : : lab)` 里的 `__always_inline` 调用留在
        // 产物里。矩阵把「asm goto 操作数」列为位置维度，这里与 `Stmt::Expr`
        // 同口径下探。闸门与 同一把，关着时逐字回到旧行为。
        Stmt::AsmGoto { data, .. } if inline_expr_static_enabled() => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &mut **data;
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                *e = inline_expr(
                    e.clone(),
                    funcs,
                    level,
                    caller_flatten,
                    caller_is_hot,
                    fenv_access,
                    depth,
                );
            }
        },
        _ => {},
    }
}

fn extract_inline_return(body: &Block) -> Option<&Expr> {
    match body.items.as_slice() {
        [BlockItem::Stmt(Stmt::Return { val: Some(e), .. })] => Some(e),
        items if !items.is_empty() => {
            if let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = items.last()? {
                // 表达式级内联只能保留返回表达式; 前置项必须是无运行时
                // 副作用的类型定义. 变量声明 (尤其带初始化器) 会被丢弃,
                // 导致返回表达式引用未定义变量或丢失副作用.
                let only_types = items[..items.len() - 1].iter().all(|it| {
                    matches!(
                        it,
                        BlockItem::Decl(Decl::Typedef { .. })
                            | BlockItem::Decl(Decl::StructDef(_))
                            | BlockItem::Decl(Decl::UnionDef(_))
                            | BlockItem::Decl(Decl::EnumDef(_))
                    )
                });
                if only_types {
                    Some(e)
                } else {
                    None
                }
            } else {
                None
            }
        },
        _ => None,
    }
}

/// 语句级 forced 内联的全局唯一计数器 (每次展开生成不同的临时名)
static STMT_INLINE_UID: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// 本线程「真正发生了一次内联展开」的计数。
    ///
    /// 用途：`T x = f(...)` → `T x; x = f(...);` 那条重写要先知道「这次调用到底有没有
    /// 展开」才能决定是否改写。旧实现用 `format!("{:?}", synth)` 前后比对，而 `Type`
    /// 的 `Debug` 会顺着共享类型 DAG 把整张字段表打进字符串（内核 TU 上是百 MB 级）。
    /// 这里改成一个只在本线程内单调递增的计数：展开点（`try_inline_call_at_expr_pos` /
    /// `try_static_inline_general` / `try_stmt_inline_call`）各 +1，可判定性不变。
    ///
    /// 必须是 **thread_local**：`-j` 并行编译时多个 TU 同时跑 `function_inline`，
    /// 全局原子计数会让别的线程的展开污染本线程的比较，把「没展开」误判成「展开了」。
    static INLINE_EXPAND_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn inline_expand_epoch() -> u64 {
    INLINE_EXPAND_EPOCH.with(|c| c.get())
}

fn note_inline_expanded() {
    INLINE_EXPAND_EPOCH.with(|c| c.set(c.get().wrapping_add(1)));
}

thread_local! {
    /// 本 caller 的首趟遍历里，是否遇到过「因 `walk_arms=false` 而被整块跳过」的
    /// `Label`/`Switch`/`GotoIndirect`。`function_inline` 的强制内联兜底第二趟只对
    /// 这些子树有意义；没有它们时第二趟是纯空转（实测 `fair.i` 35 趟 / 19 ms）。
    ///
    /// 同样必须 thread_local：`-j` 并行时每个 TU 各跑一份，共享布尔会互相污染。
    static INLINE_WALK_SKIPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn reset_inline_walk_skipped() {
    INLINE_WALK_SKIPPED.with(|c| c.set(false));
}

fn note_inline_walk_skipped() {
    INLINE_WALK_SKIPPED.with(|c| c.set(true));
}

fn inline_walk_skipped() -> bool {
    INLINE_WALK_SKIPPED.with(|c| c.get())
}

/// ty 是否含运行时长度数组维度 (VLA). VLA 声明的初始化/分配在
/// 内联展开后无法简单跨语句重写, 遇到即拒绝展开.
fn type_has_vla_dim(t: &crate::ast::Type) -> bool {
    // 共享类型 DAG 与自引用结构体会让朴素递归指数级发散：内核 TU 里
    // `struct a { struct b *next; }`、深嵌套 union 都层层共享同一份字段表，
    // 路径数随深度翻倍。`net/sctp/sm_statefuns.c` 实测卡死在
    // `InlineTable::build -> count_direct_call_sites -> scan_items` 的这次遍历上
    // （CPU 100%、RSS 恒定、栈深有界）。判据本身是「可达性」：某份字段表
    // 查过一次就够，第二次进来不添新信息，重复路径直接剪掉。
    let mut seen: Vec<*const Vec<crate::ast::Field>> = Vec::new();
    type_has_vla_dim_in(t, &mut seen)
}

fn type_has_vla_dim_in(
    t: &crate::ast::Type,
    seen: &mut Vec<*const Vec<crate::ast::Field>>,
) -> bool {
    match t {
        // `ArraySize::Var` 只是「维度写成一个表达式」，开表达式并不等于变长数组：
        // `unsigned char buf[PAGE_SIZE]`、`int tab[MAX_NR]` 都走这一臂，能常量折叠
        // 就是定长。把定长误判成 VLA 的代价是体被判「不可整体搬移」——宿主工具链里
        // sanitizer 注入的 `unsigned int guards[16]` 正是这一臂（见 sanitizer.rs 的
        // `guard_array_decl`），曾经把 `__always_inline` 助手的内联全灭。
        //
        // **元素类型必须递归**：`struct S { char d[n]; }; struct S A[2];` 的外层
        // 维度是常量 2，但元素里的 VLA 字段让整个对象仍是变长的（静态 size() 会把
        // `char d[n]` 退化成 8）。旧写法在 `Const` 臂直接 `=> false`，于是这种数组
        // 被当定长搬进 caller —— 内联后 `sizeof(struct S)` 被 SSA 折成「只剩位域
        // 容器」的 4，实测 -O2 的 `loop-interchange-15` 简化版输出 `sizeof=4`
        // （正确 8/12），同一文件的 `A[j][i].b` 读写偏移也跟着错。
        crate::ast::Type::Array(elem, sz) => match sz {
            ArraySize::Var(e) => !dim_is_const_foldable(e) || type_has_vla_dim_in(&elem.base, seen),
            // 元素侧用 `has_vla()` 预筛：普通数组（`int tab[100]`）的元素没有
            // Var 维度时立即返回，不做深递归（内核 TU 的声明数以千计）。
            _ => elem.base.has_vla() && type_has_vla_dim_in(&elem.base, seen),
        },
        crate::ast::Type::Ptr(p) => type_has_vla_dim_in(&p.base, seen),
        // 类型递归判据（第 2 条）：`typeof` 解析出来的具体类型可能把
        // 运行时维度藏在**其它复合类型内层**（函数返回类型/参数表、向量、复数、_Atomic），
        // 旧写法只看 Array/Ptr/Struct/Union，这类声明被当定长搬进 caller 后维度表达式
        // 指向 callee 里已不存在的名字。四支都递归，不增加任何新量尺。
        crate::ast::Type::Func(ret, params) => {
            type_has_vla_dim_in(&ret.base, seen)
                || params.iter().any(|p| type_has_vla_dim_in(&p.base, seen))
        },
        crate::ast::Type::Vector(elem, _)
        | crate::ast::Type::Complex(elem)
        | crate::ast::Type::Imaginary(elem)
        | crate::ast::Type::Atomic(elem) => type_has_vla_dim_in(&elem.base, seen),
        crate::ast::Type::Struct(_, fields, _, _, _)
        | crate::ast::Type::Union(_, fields, _, _, _) => {
            // `Arc::as_ptr` 就是「这份字段表」的身份：同一定义在所有引用点共享同一
            // Arc，指针相同即已查过。命中环或共享路径时返回 false 不丢信息 ——
            // 环里若真有 VLA，沿环第一次出现的那个节点已经把其余字段走完并返回 true。
            let key: *const Vec<crate::ast::Field> = std::sync::Arc::as_ptr(fields);
            if seen.contains(&key) {
                return false;
            }
            seen.push(key);
            fields.iter().any(|f| type_has_vla_dim_in(&f.ty, seen))
        },
        _ => false,
    }
}

/// VLA **局部声明**能否随体搬进调用方（只在语句位置，见 `inline_decision`）。
///
/// 以前一律拒（`type_has_vla_dim` 命中就置 `blocked`）。代价是 GCC 会全内联的
/// `always_inline` VLA 体在 dcc 里永远留一份 out-of-line 副本（矩阵的
/// 「体形 × VLA」判据因此红）。放开的条件只有两条，都是可搬运性的硬前提：
///   1. VLA 维度只住在 `Array` 链上（`int v[n]`、`int a[2][n]`）。`Struct`/`Union`
///      字段表是 `Arc<Vec<Field>>`，就地改维度会波及所有共享该类型的对象，
///      所以这类仍拒（仍然失败关闭）。
///   2. 维度表达式里的名字能被 [`rename_vla_dims_ty`] 与体里其它局部/形参
///      同批改名。指针里的维度（`int (*p)[n]`）不可搬：形参/局部指针的步长槽
///      是发射期动态分配的，跨帧后没有主人。
fn vla_local_splice_ok(ty: &Type) -> bool {
    match ty {
        Type::Array(elem, _) => vla_local_splice_ok(&elem.base),
        Type::Ptr(_) => false,
        _ => !type_has_vla_dim(ty),
    }
}

/// VLA 声明的维度表达式属于 decl 的**类型**（`Type::Array(_, ArraySize::Var(e))`），
/// 不在语句树上。内联整块搬移时 `inline_rename_items` 只改声明名与初值，维度里的
/// 形参/局部名会漏改 ⇒ 展开块引用 caller 里不存在（或同名不同物）的名字。
/// 只走 `Array` 链：与 [`vla_local_splice_ok`] 同一道门槛。
fn rename_vla_dims_ty(ty: &mut Type, uid: u32, seq: &mut u32, scope: &mut InlineScope) {
    if let Type::Array(elem, sz) = ty {
        if let ArraySize::Var(e) = sz {
            inline_rename_expr(e, uid, seq, scope);
        }
        rename_vla_dims_ty(&mut elem.base, uid, seq, scope);
    }
}

/// 数组维度能不能在编译期算出来（`const_eval::eval` 的整型口径）。
fn dim_is_const_foldable(e: &crate::ast::Expr) -> bool {
    crate::const_eval::eval(e).is_ok()
}

/// 将表达式中的标识符按 map 重命名 (callee 局部/形参 → 展开临时名).
/// 只重命名 callee body 内的名字; 实参表达式不参与重命名.
fn rename_idents_in_expr(e: &mut Expr, map: &HashMap<String, String>) {
    match e {
        Expr::Ident { name, .. } => {
            if let Some(new) = map.get(name.name.as_str()) {
                name.name = new.clone().into();
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } => {
            rename_idents_in_expr(l, map);
            rename_idents_in_expr(r, map);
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
        | Expr::PreDec { e: x, .. } => rename_idents_in_expr(x, map),
        Expr::Call { callee, args, .. } => {
            rename_idents_in_expr(callee, map);
            for a in args {
                rename_idents_in_expr(a, map);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            rename_idents_in_expr(cond, map);
            rename_idents_in_expr(then_, map);
            rename_idents_in_expr(else_, map);
        },
        Expr::Index { arr, idx, .. } => {
            rename_idents_in_expr(arr, map);
            rename_idents_in_expr(idx, map);
        },
        Expr::Member { expr, .. } => rename_idents_in_expr(expr, map),
        Expr::Comma { l, r, .. } => {
            rename_idents_in_expr(l, map);
            rename_idents_in_expr(r, map);
        },
        Expr::VaArg { ap, .. } => rename_idents_in_expr(ap, map),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for i in indices {
                rename_idents_in_expr(i, map);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => rename_idents_in_expr(x, map),
                    InitItem::Designated { value, designator } => {
                        if let crate::ast::Designator::Index(idx) = designator.as_mut() {
                            rename_idents_in_expr(idx, map);
                        }
                        rename_idents_in_expr(value, map);
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            for o in outputs {
                rename_idents_in_expr(o, map);
            }
            for i in inputs {
                rename_idents_in_expr(i, map);
            }
        },
        Expr::StmtExpr { block, .. } => {
            rename_idents_in_items(&mut block.items, map);
        },
        // 字面量/sizeof/alignof/&&label: 不含可重命名的运行时标识符
        _ => {},
    }
}

fn rename_idents_in_stmt(s: &mut Stmt, map: &HashMap<String, String>) {
    match s {
        Stmt::Return { val: Some(e), .. } => rename_idents_in_expr(e, map),
        Stmt::Expr { e, .. } => rename_idents_in_expr(e, map),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            rename_idents_in_expr(cond, map);
            rename_idents_in_stmt(then_, map);
            if let Some(el) = else_ {
                rename_idents_in_stmt(el, map);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            rename_idents_in_expr(cond, map);
            rename_idents_in_stmt(body, map);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                rename_idents_in_stmt(i, map);
            }
            if let Some(c) = cond {
                rename_idents_in_expr(c, map);
            }
            if let Some(st) = step {
                rename_idents_in_expr(st, map);
            }
            rename_idents_in_stmt(body, map);
        },
        Stmt::Block { b, .. } => rename_idents_in_items(&mut b.items, map),
        // 内联汇编语句的操作数表达式必须跟着改名：`asm` 的输入/输出都是普通 C 表达式，
        // callee 形参被重命名成 `__inlN_...` 后，操作数还读旧名字就会读到 caller 的
        // 同名变量（或一个不存在的名字）。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &mut **data;
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rename_idents_in_expr(e, map);
            }
        },
        // 标签语句与 switch 必须跟着改名：函数体内联会把带控制流的
        // body 整体搬进 caller，漏一个分支就是「callee 的 `L` 读到 caller 的 `L`」
        // （实测 Lua `ldo.c` 内联后直接段错误）。以前的调用者（always_inline 那条臂）
        // 只接直线性 body，这两臂从未被走到。
        Stmt::Label { stmt, .. } => rename_idents_in_stmt(stmt, map),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            rename_idents_in_expr(expr, map);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    rename_idents_in_stmt(st, map);
                }
            }
            for c in cases {
                if let Some(v) = &mut c.val {
                    rename_idents_in_expr(v, map);
                }
                rename_idents_in_items(&mut c.body.items, map);
            }
        },
        // C++ 零成本异常: 强制内联的改名必须看到受保护调用内部的语句与落地垫槽位,
        // 否则被内联函数里的同名变量会与该区域内的调用者变量混淆。
        Stmt::Invoke { call, .. } => rename_idents_in_stmt(call, map),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            rename_idents_in_expr(object, map);
            rename_idents_in_expr(selector, map);
        },
        _ => {},
    }
}

fn rename_idents_in_items(items: &mut Vec<BlockItem>, map: &HashMap<String, String>) {
    for it in items {
        match it {
            BlockItem::Stmt(s) => rename_idents_in_stmt(s, map),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &mut v.init {
                    rename_idents_in_expr(init, map);
                }
            },
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = &mut f.body {
                    rename_idents_in_items(&mut b.items, map);
                }
            },
            _ => {},
        }
    }
}

/// 构造一个空的局部变量声明 (所有属性字段为默认值)
pub(crate) fn plain_var_decl(
    ty: crate::ast::Type,
    name: String,
    init: Option<Expr>,
    span: &Span,
) -> VarDecl {
    VarDecl {
        ty,
        name: Ident {
            name: name.into(),
            span: span.clone(),
        },
        init,
        span: span.clone(),
        is_extern: false,
        is_static: false,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: vec![],
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: QualifierFlags::NONE,
        addr_space: AddrSpace::None,
        tls_model: None,
        asm_label: None,
    }
}

/// 每个 callee 的**静态判决事实**：只取决于该函数体与 TU 调用图，在 `InlineTable`
/// 建表时一次算好。逐站点判决因此退化成表查询，不再把同一个 callee 体重扫 2–4 遍。
///
/// 字段与判据一一对应：`body_nodes` → `COST`；`max_local_bytes` → `LARGE_FRAME`；
/// `arm_ok` → `ARM_BUDGET`；`splice_*` → `SPLICABLE`；`simple_shape` → `SIMPLE_SHAPE`。
/// `reaches_self` 不在这里：它取决于**哪张视图**（`forced_only()` 只有 `always_inline`
/// 节点），由 [`InlineTable::reaches`] 单独存放。
#[derive(Clone, Default)]
struct CalleeFacts {
    /// `estimate_inline_cost` 的体部分（= `arm_body_nodes`，两者同尺）。
    body_nodes: usize,
    /// 体里最大的单个局部对象字节数（`LARGE_FRAME` 栈帧闸门）。
    max_local_bytes: usize,
    /// `arm_budget_ok_for(body)`：caller/callee 体量是否在臂体预算内。
    arm_ok: bool,
    /// 体内依次出现的直接调用名（SCC 的边，`forced_only` 视图复用它，不再重扫体）。
    calls: Vec<String>,
    /// 体里有没有「不可整体搬移」的形状（**不含** `__builtin_va_arg_pack`，
    /// 那一位由 `splice_needs_pack` 表达，因为它是调用点相关的开关）。
    splice_blocked: bool,
    splice_needs_pack: bool,
    /// 体里的直接调用名都不在「搬过去就换主人」的黑名单里。
    splice_calls_ok: bool,
    simple_shape: SimpleBodyShape,
}

impl CalleeFacts {
    /// 体能否整体搬进调用方：与 `splicable_scan_ok` 在 `allow_va_arg_pack` 下逐位等价。
    fn splicable(&self, allow_va_arg_pack: bool) -> bool {
        !self.splice_blocked
            && self.splice_calls_ok
            && (allow_va_arg_pack || !self.splice_needs_pack)
    }

    /// 语句展开体形：`in_return` 是调用点事实，与体形在这里组合。
    fn simple_shape_ok(&self, in_return: bool, ret_is_void: bool) -> bool {
        match self.simple_shape {
            SimpleBodyShape::TailReturn => true,
            SimpleBodyShape::NoTailReturn => !in_return && ret_is_void,
            SimpleBodyShape::NotOk => false,
        }
    }
}

/// 内联 pass 的只读上下文：本 TU 的函数表 + 每个函数名作为**直接调用 callee** 出现的次数
/// + 每个 callee 的静态判决事实。
///
/// 为什么打成一张表而不是再加一个参数：`funcs` 已经穿过整条递归（十几个调用点），
/// 多一个参数就是十几处要同步改的地方，漏一处就是一个静默的阈值错位；把「调用点数」
/// 与静态事实放进同一张表里随 `funcs` 一起流，单点内联判据与函数表永远同步。
#[derive(Clone)]
pub(crate) struct InlineTable {
    /// 名字 -> 原始函数体快照。`Arc` 让 `forced_only()` 视图只复制指针。
    funcs: HashMap<String, std::sync::Arc<FuncDecl>>,
    sites: HashMap<String, usize>,
    /// 出现在任一内联汇编文本里的标识符。被 asm 文本点名的 `static` 函数**不能**被展开掉：
    /// 展开后 C 侧再无引用，定义会被丢掉，而 asm 文本里那句 `call leaf` 还在——链接期
    /// 直接 `undefined reference`（实测夹具 `tests/fixtures/opt/asm_text_static_func_symbol.c`）。
    /// asm 文本不参与符号引用分析，所以这里只能按「文本里出现过这个名字」保守处理。
    asm_names: std::collections::HashSet<String>,
    /// 名字 -> 建表时算好的静态判决事实（体是只读快照，pass 内不变）。
    /// `Arc` 让 `forced_only()` 视图只复制指针（事实本身与视图无关）。
    facts: HashMap<String, std::sync::Arc<CalleeFacts>>,
    /// 名字 -> `calls_graph_reaches(name, name)`。**与视图相关**：`forced_only()`
    /// 的调用图只含 `always_inline` 节点，答案可能与全表不同。
    reaches: HashMap<String, bool>,
}

impl InlineTable {
    /// 字段的**唯一**组装点：结构体以后再加判据时，不会像刚才那样在某个调用点
    /// 漏掉一个字段（漏掉的后果是「该内联的不内联」或反之，都是静默的）。
    fn build(funcs: HashMap<String, std::sync::Arc<FuncDecl>>, prog: &Program) -> Self {
        let asm_names = collect_asm_names(prog);
        let (sites, facts) = compute_callee_facts(&funcs);
        let reaches = compute_self_reach(&facts);
        InlineTable {
            funcs,
            sites,
            asm_names,
            facts,
            reaches,
        }
    }

    /// 从原始模块构建内联表：全 TU 的事实/调用点扫描只做一次，函数体快照
    /// 只克隆真正作为直接调用目标出现的函数。未调用的函数体不需要进入
    /// `funcs` 表，旧实现的全表深克隆是 `function_inline#snapshot` 的主要成本。
    fn build_from_program(prog: &Program) -> Self {
        let asm_names = collect_asm_names(prog);
        let (sites, facts) = {
            let _s = crate::pass_probe::span("function_inline#table");
            compute_callee_facts_program(prog)
        };
        let reaches = compute_self_reach(&facts);
        let funcs = {
            let _s = crate::pass_probe::span("function_inline#snapshot");
            let mut funcs: HashMap<String, std::sync::Arc<FuncDecl>> = HashMap::new();
            for d in &prog.decls {
                if let Decl::Func(f) = d {
                    if f.body.is_some() && sites.contains_key(f.name.name.as_str()) {
                        funcs.insert(f.name.name.to_string(), std::sync::Arc::new((**f).clone()));
                    }
                }
            }
            funcs
        };
        InlineTable {
            funcs,
            sites,
            asm_names,
            facts,
            reaches,
        }
    }

    /// Build a table containing only `is_always_inline` callees while keeping
    /// full-program call-site counts.  Used by the level-0 forced-inline pass.
    fn build_forced_from_program(prog: &Program) -> Self {
        let asm_names = collect_asm_names(prog);
        let (sites, mut facts) = {
            let _s = crate::pass_probe::span("function_inline#table");
            compute_callee_facts_iter_filtered(
                prog.decls.iter().filter_map(|d| match d {
                    Decl::Func(f) if f.body.is_some() => Some((f.name.name.as_str(), f.as_ref())),
                    _ => None,
                }),
                Some(true),
            )
        };
        facts.retain(|name, _| sites.contains_key(name));
        let reaches = compute_self_reach(&facts);
        let funcs = {
            let _s = crate::pass_probe::span("function_inline#snapshot");
            let mut funcs: HashMap<String, std::sync::Arc<FuncDecl>> = HashMap::new();
            for d in &prog.decls {
                if let Decl::Func(f) = d {
                    if f.body.is_some()
                        && f.is_always_inline
                        && sites.contains_key(f.name.name.as_str())
                    {
                        funcs.insert(f.name.name.to_string(), std::sync::Arc::new((**f).clone()));
                    }
                }
            }
            funcs
        };
        InlineTable {
            funcs,
            sites,
            asm_names,
            facts,
            reaches,
        }
    }

    fn get(&self, name: &str) -> Option<&FuncDecl> {
        self.funcs.get(name).map(|f| f.as_ref())
    }

    /// 该函数名在本 TU 里被直接调用的次数（0 表示没有调用点，例如只在初始化列表里出现）。
    fn call_sites(&self, name: &str) -> usize {
        self.sites.get(name).copied().unwrap_or(0)
    }

    fn named_by_asm(&self, name: &str) -> bool {
        self.asm_names.contains(name)
    }

    /// `estimate_inline_cost` 的**体部分**。命中建表时的缓存；表外名字（测试构造的
    /// 单元素表等）回落到逐次重算，判据与旧实现逐位等价。
    fn body_cost(&self, name: &str, b: &Block) -> usize {
        match self.facts.get(name) {
            Some(f) => f.body_nodes,
            None => b.items.iter().map(item_node_count).sum(),
        }
    }

    /// `calls_graph_reaches(name, name)`（「递归调用闭包」判据）。
    ///
    /// 建表时用一次 SCC 把**所有** callee 的答案算好（线性），判决退化成查表；
    /// 表外名字仍走原来的 BFS。
    fn reaches_itself(&self, name: &str) -> bool {
        match self.reaches.get(name) {
            Some(v) => *v,
            None => calls_graph_reaches(self, name, name),
        }
    }

    /// `splicable_scan_ok` 的表查询版（表外名字回落到原扫描）。
    fn splicable(&self, name: &str, body: &Block, allow_va_arg_pack: bool) -> bool {
        match self.facts.get(name) {
            Some(f) => f.splicable(allow_va_arg_pack),
            None => {
                let mut scan = InlineScan {
                    allow_va_arg_pack,
                    ..InlineScan::default()
                };
                scan_block(body, &mut scan);
                splicable_scan_ok(&scan)
            },
        }
    }

    /// `simple_stmt_body_ok` 的表查询版。
    fn simple_shape_ok(
        &self,
        name: &str,
        body: &Block,
        in_return: bool,
        ret_is_void: bool,
    ) -> bool {
        match self.facts.get(name) {
            Some(f) => f.simple_shape_ok(in_return, ret_is_void),
            None => simple_stmt_body_ok(body, in_return, ret_is_void),
        }
    }

    /// `max_local_object_bytes(&body.items)` 的表查询版。
    fn max_local_bytes(&self, name: &str, body: &Block) -> usize {
        match self.facts.get(name) {
            Some(f) => f.max_local_bytes,
            None => max_local_object_bytes(&body.items),
        }
    }

    /// `arm_budget_ok_for(body)` 的表查询版。
    fn arm_budget_ok(&self, name: &str, body: &Block) -> bool {
        match self.facts.get(name) {
            Some(f) => f.arm_ok,
            None => arm_budget_ok_for(body),
        }
    }

    /// 只留「强制内联」函数的表：`is_always_inline` 的那些。
    ///
    /// 用途是「语义兜底遍历」：`__always_inline` 是语义要求，`walk_arms` 那类预算闸门
    /// 只该管成本模型（「顺便多展开几个小函数」），管不了语义。闸门一关就整块跳过的话，
    /// 臂体里的强制内联调用点会残留，DCE 因此保留 callee 的定义，而定义体里的
    /// `"i"(形参)` 根本编不出来（实测 `arch/x86/events/intel/core.c`）。
    /// 表里没有其它函数，成本模型那几条臂（成本、调用点数、闸门档位）自然全部落空，
    /// 所以补上这一趟不必再写一份「只许强制内联」的判据。
    /// 只筛 `Arc`，不再整表深拷函数体。
    /// 只留「单 return 表达式」体的函数：给巨型 caller 被 `walk_arms` 预算跳过时的
    /// 臂体补漏遍历。这类函数走逐表达式替换（ExprSubst），不会生成 StmtExpr 块，
    /// 因此不引入控制流/临时量布局变化；重复拷贝体量由表达式成本上限约束。
    fn single_return_only(&self) -> InlineTable {
        let allow = inline_arm_names();
        let small_limit = inline_arm_small_limit();
        let is_single_return = |k: &str, f: &std::sync::Arc<FuncDecl>| {
            if allow.iter().any(|n| n == k) {
                return true;
            }
            let Some(b) = f.body.as_ref() else {
                return false;
            };
            if matches!(b.items.as_slice(), [BlockItem::Stmt(Stmt::Return { val: Some(_), .. })]) {
                return true;
            }
            if small_limit > 0
                && self
                    .facts
                    .get(k)
                    .is_some_and(|facts| facts.body_nodes <= small_limit)
            {
                return simple_stmt_body_ok(b, true, false);
            }
            false
        };
        let funcs: HashMap<String, std::sync::Arc<FuncDecl>> = self
            .funcs
            .iter()
            .filter(|(k, f)| is_single_return(k, f))
            .map(|(k, f)| (k.clone(), f.clone()))
            .collect();
        let facts: HashMap<String, std::sync::Arc<CalleeFacts>> = funcs
            .keys()
            .filter_map(|k| self.facts.get(k).map(|f| (k.clone(), f.clone())))
            .collect();
        let reaches = compute_self_reach(&facts);
        InlineTable {
            funcs,
            sites: self.sites.clone(),
            asm_names: self.asm_names.clone(),
            facts,
            reaches,
        }
    }

    fn forced_only(&self) -> InlineTable {
        let funcs: HashMap<String, std::sync::Arc<FuncDecl>> = self
            .funcs
            .iter()
            .filter(|(_, f)| f.is_always_inline)
            .map(|(k, f)| (k.clone(), f.clone()))
            .collect();
        // 静态事实与视图无关（只看体），`Arc` 直接共享，不重扫 always_inline 体。
        // 唯一与视图相关的是 `reaches_self`：调用图只剩这个子集，用**已有的**调用边
        // 重新跑一次 SCC（边在 `CalleeFacts::calls` 里，不需要再扫一遍体）。
        // 调用点数沿用全表（旧 `forced_only` 就是 clone `sites`），否则单点放宽会变。
        let facts: HashMap<String, std::sync::Arc<CalleeFacts>> = funcs
            .keys()
            .filter_map(|k| self.facts.get(k).map(|f| (k.clone(), f.clone())))
            .collect();
        let reaches = compute_self_reach(&facts);
        InlineTable {
            funcs,
            sites: self.sites.clone(),
            asm_names: self.asm_names.clone(),
            facts,
            reaches,
        }
    }
}

/// 建表：一次扫描拿到「体里调了谁 / 能否整体搬 / 有没有 va_arg_pack」，再补上
/// 节点数、最大局部对象、体形与臂体预算。`reaches_self` 由 [`compute_self_reach`]
/// 用同一批调用边跑一次 SCC。
///
/// 这与旧的 `count_direct_call_sites` 走的是**同一次** `scan_block`，只是把原本
/// 每个候选调用点重复做的几趟遍历并到了这一趟里。
fn compute_callee_facts(
    funcs: &HashMap<String, std::sync::Arc<FuncDecl>>,
) -> (HashMap<String, usize>, HashMap<String, std::sync::Arc<CalleeFacts>>) {
    compute_callee_facts_iter(funcs.iter().map(|(name, f)| (name.as_str(), f.as_ref())))
}

fn compute_callee_facts_program(
    prog: &Program,
) -> (HashMap<String, usize>, HashMap<String, std::sync::Arc<CalleeFacts>>) {
    compute_callee_facts_iter(prog.decls.iter().filter_map(|d| match d {
        Decl::Func(f) if f.body.is_some() => Some((f.name.name.as_str(), f.as_ref())),
        _ => None,
    }))
}

fn compute_callee_facts_iter<'a>(
    funcs: impl Iterator<Item = (&'a str, &'a FuncDecl)>,
) -> (HashMap<String, usize>, HashMap<String, std::sync::Arc<CalleeFacts>>) {
    compute_callee_facts_iter_filtered(funcs, None)
}

fn compute_callee_facts_iter_filtered<'a>(
    funcs: impl Iterator<Item = (&'a str, &'a FuncDecl)>,
    only_forced: Option<bool>,
) -> (HashMap<String, usize>, HashMap<String, std::sync::Arc<CalleeFacts>>) {
    let arm_limit = arm_budget_limit();
    let mut sites: HashMap<String, usize> = HashMap::new();
    let mut facts: HashMap<String, std::sync::Arc<CalleeFacts>> = HashMap::new();
    for (name, f) in funcs {
        let Some(b) = f.body.as_ref() else { continue };
        let mut scan = InlineScan {
            allow_va_arg_pack: true,
            ..InlineScan::default()
        };
        scan_block(b, &mut scan);
        for c in &scan.calls {
            *sites.entry(c.clone()).or_insert(0) += 1;
        }
        if only_forced == Some(true) && !f.is_always_inline {
            continue;
        }
        let mut splice_calls_ok = true;
        for c in &scan.calls {
            let n = c.as_str();
            if INLINE_SPLICE_BLOCKING_BUILTINS.contains(&n) || KNOWN_RETURNS_TWICE.contains(&n) {
                if inline_block_trace_on() {
                    eprintln!("BLOCK-call| {n}");
                }
                splice_calls_ok = false;
            }
        }
        let (body_nodes, max_local_bytes) = measure_items(&b.items);
        // 两套量尺的一致性由 debug 构建守住：融合版本必须与原两份递归逐位相同。
        debug_assert_eq!(
            (body_nodes, max_local_bytes),
            (
                b.items.iter().map(item_node_count).sum::<usize>(),
                max_local_object_bytes(&b.items)
            ),
            "measure_items 与 item_node_count/max_local_object_bytes 不一致: {name}"
        );
        facts.insert(
            name.to_string(),
            std::sync::Arc::new(CalleeFacts {
                body_nodes,
                max_local_bytes,
                arm_ok: arm_limit == usize::MAX || body_nodes <= arm_limit,
                calls: scan.calls,
                splice_blocked: scan.blocked,
                splice_needs_pack: scan.needs_va_arg_pack,
                splice_calls_ok,
                simple_shape: simple_stmt_body_shape(b),
            }),
        );
    }
    (sites, facts)
}

/// 对调用图求「每个节点能否回到自己」：等价于
/// `calls_graph_reaches(name, name)`，但用一次 Kosaraju SCC 线性算完，
/// 而不是对每个 callee 各跑一遍 BFS。
///
/// 判据：节点在同一 SCC 的自环里（SCC 大小 > 1）或自己有直接自调用边。
/// 边只保留 `facts` 里存在的名字——与 BFS 里 `funcs.get` 落空即剪枝同义。
/// 传入哪张事实表就按哪张表构图，所以 `forced_only()` 视图传子集即可。
fn compute_self_reach(
    facts: &HashMap<String, std::sync::Arc<CalleeFacts>>,
) -> HashMap<String, bool> {
    let names: Vec<&String> = facts.keys().collect();
    let idx: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let n = names.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut radj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut self_edge = vec![false; n];
    for (i, name) in names.iter().enumerate() {
        if let Some(f) = facts.get(*name) {
            for c in &f.calls {
                if let Some(&j) = idx.get(c.as_str()) {
                    if j == i {
                        self_edge[i] = true;
                    }
                    adj[i].push(j);
                    radj[j].push(i);
                }
            }
        }
    }
    // 第一趟：迭代 DFS 取完成序。
    let mut visited = vec![false; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);
    for s in 0..n {
        if visited[s] {
            continue;
        }
        visited[s] = true;
        let mut stack: Vec<(usize, usize)> = vec![(s, 0)];
        while let Some((v, pi)) = stack.pop() {
            if pi < adj[v].len() {
                stack.push((v, pi + 1));
                let w = adj[v][pi];
                if !visited[w] {
                    visited[w] = true;
                    stack.push((w, 0));
                }
            } else {
                order.push(v);
            }
        }
    }
    // 第二趟：按完成序逆序在反图上扩散，给每个节点定 SCC。
    let mut comp = vec![usize::MAX; n];
    let mut comp_size: Vec<usize> = Vec::new();
    for &s in order.iter().rev() {
        if comp[s] != usize::MAX {
            continue;
        }
        let cid = comp_size.len();
        let mut size = 0usize;
        let mut stack = vec![s];
        comp[s] = cid;
        while let Some(v) = stack.pop() {
            size += 1;
            for &w in &radj[v] {
                if comp[w] == usize::MAX {
                    comp[w] = cid;
                    stack.push(w);
                }
            }
        }
        comp_size.push(size);
    }
    names
        .iter()
        .enumerate()
        .map(|(i, name)| ((*name).clone(), comp_size[comp[i]] > 1 || self_edge[i]))
        .collect()
}

/// 抓出所有内联汇编文本里的标识符（只要 `call foo` / `jmp bar` 写得下，名字就算被引用）。
fn collect_asm_names(prog: &Program) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                if let Some(b) = &f.body {
                    asm_names_in_block(b, &mut out);
                }
            },
            // 文件级 `asm(...)` 里的符号引用同样是「有人用」的证据（内核用这一族写
            // `.pushsection` 的跳表/注解，里面直接点名本 TU 的 static 函数）。
            // 不扫它，下面的跨函数 DCE 会把只在文件级 asm 里被引用的函数删掉。
            Decl::GlobalAsm { asm_str, .. } => push_asm_idents(asm_str, &mut out),
            _ => {},
        }
    }
    out
}

/// asm 文本里「不是符号引用」的位置有两类：助记符位（含它前面的指令前缀）与注释。
///
/// 助记符必须跳过，因为指令名与特殊寄存器函数的 **C 函数名同形**：
/// `arch/x86/include/asm/special_insns.h` 里就有 `wrmsr`/`rdpmc`/`clflush`/
/// `clflushopt`/`clwb`/`cpuid`/`inb`/`outb`/`insb`… 这一整族 `static inline`，
/// 而 asm 模板里写着同名指令。把它们当根等于「全 TU 的 static 函数都得留」，
/// 跨函数 DCE 在这类 TU 上完全失效。
///
/// 实测：`arch/x86/entry/vdso/vdso64/vclock_gettime.o` 因此留下 80 份外带副本
/// （`.text` 19 KB，gcc 同类对象只有 1.7 KB），其中 `wrmsr` 副本里那条
/// `if (tracepoint_enabled(write_msr))` 把 `do_trace_write_msr` 与
/// `__tracepoint_write_msr` 变成真外部引用 —— vDSO 是 `ld -shared`，直接死在
/// `undefined reference`。
///
/// 只跳「每行第一个标识符」还不够，`ALTERNATIVE()` 展开的模板里助记符前面还有东西：
/// * 指令前缀：`"rep insb"`、`"771:\n\tds wrmsr\n"`（`rep`/`ds` 先占掉首位）；
/// * 注释：`"1: # ALT: oldinstr\n…"`，`#` 之后整句都不是代码。
/// 这两条漏掉时，上述 80 份副本只降到 54 份，`wrmsr`/`insb`/`clflush` 仍在。
fn push_asm_idents(text: &str, out: &mut std::collections::HashSet<String>) {
    /// x86 里出现在助记符**前面**、自己不是符号的词。
    const PREFIXES: &[&str] = &[
        "rep", "repe", "repz", "repne", "repnz", "lock", "ds", "es", "ss", "cs", "fs", "gs",
        "data16", "data32", "addr16", "addr32", "rex", "rex.w", "rex64", "bnd", "notrack",
        "xacquire", "xrelease",
    ];
    for raw in text.split(['\n', ';']) {
        // `#` 之后是注释：`ALTERNATIVE()` 的 `# ALT: oldinstr` 整句都是注释，不截掉就会把
        // `oldinstr` 这类词当成符号。
        let line = match raw.find('#') {
            Some(p) => &raw[..p],
            None => raw,
        };
        let bytes = line.as_bytes();
        let mut i = 0usize;
        // 还在找这一句的助记符（或标号定义）。
        let mut need_mnemonic = true;
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c.is_ascii_alphabetic() || c == '_' || c == '.' {
                // 被 `%`/`$`/`[`/数字粘住的不是独立名字：`%rax`、`$0`、`[err]`、`1b`。
                // `1b` 特别要紧 —— `_ASM_EXTABLE_*` 全是这种局部标号引用。
                let glued = i > 0 && {
                    let p = bytes[i - 1] as char;
                    p.is_ascii_alphanumeric() || p == '_' || p == '%' || p == '$' || p == '['
                };
                let start = i;
                // `.pushsection` 这类伪指令以点开头：点本身属于名字，但要把它连同后面的
                // 字母一起吃掉。
                i += 1;
                while i < bytes.len() {
                    let d = bytes[i] as char;
                    if d.is_ascii_alphanumeric() || d == '_' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let word = &line[start..i];
                if glued {
                    continue;
                }
                // 标号定义（`774:`、`.Lfoo:`）后面还得读真助记符，不结束「找助记符」状态。
                let mut j = i;
                while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
                    j += 1;
                }
                let is_label = j < bytes.len() && bytes[j] == b':';
                if need_mnemonic {
                    // 标号定义与前缀都不算助记符，继续往后找；真助记符自己也不收。
                    if is_label {
                        continue;
                    }
                    let bare = word.trim_start_matches('.').to_ascii_lowercase();
                    if PREFIXES.contains(&bare.as_str()) {
                        continue;
                    }
                    need_mnemonic = false;
                    continue;
                }
                out.insert(word.trim_start_matches('.').to_string());
            } else {
                i += 1;
            }
        }
    }
}

fn asm_names_in_block(b: &Block, out: &mut std::collections::HashSet<String>) {
    for item in &b.items {
        asm_names_in_item(item, out);
    }
}

fn asm_names_in_item(item: &BlockItem, out: &mut std::collections::HashSet<String>) {
    match item {
        BlockItem::Stmt(s) => asm_names_in_stmt(s, out),
        BlockItem::Decl(Decl::Func(f)) => {
            if let Some(bb) = &f.body {
                asm_names_in_block(bb, out);
            }
        },
        _ => {},
    }
}

fn asm_names_in_stmt(s: &Stmt, out: &mut std::collections::HashSet<String>) {
    match s {
        Stmt::AsmGoto { data, .. } => push_asm_idents(&data.asm_str, out),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => asm_names_in_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            asm_names_in_expr(cond, out);
            asm_names_in_stmt(then_, out);
            if let Some(x) = else_ {
                asm_names_in_stmt(x, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            asm_names_in_expr(cond, out);
            asm_names_in_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                asm_names_in_stmt(i, out);
            }
            if let Some(c) = cond {
                asm_names_in_expr(c, out);
            }
            if let Some(st) = step {
                asm_names_in_expr(st, out);
            }
            asm_names_in_stmt(body, out);
        },
        Stmt::Block { b, .. } => asm_names_in_block(b, out),
        Stmt::Label { stmt, .. } => asm_names_in_stmt(stmt, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            asm_names_in_expr(expr, out);
            for it in prelude {
                asm_names_in_item(it, out);
            }
            for c in cases {
                asm_names_in_block(&c.body, out);
            }
        },
        _ => {},
    }
}

fn asm_names_in_expr(e: &Expr, out: &mut std::collections::HashSet<String>) {
    if let Expr::AsmExpr { data, .. } = e {
        let crate::ast::AsmPayload {
            asm_str,
            outputs,
            inputs,
            ..
        } = &**data;
        push_asm_idents(asm_str, out);
        for x in outputs.iter().chain(inputs.iter()) {
            asm_names_in_expr(x, out);
        }
    }
}

/// 一次遍历同时拿到两件事：体里调了谁（递归/环判定用），以及有没有「根本不能搬」
/// 形状。拿不准的变体一律**失败关闭**（`blocked = true`）：宁可少一个优化，
/// 也不要让今后新加的 AST 变体默认被当作「可以内联」。子节点走法照
/// `rename_idents_in_expr` 那套，不另开一份「谁是子表达式」的定义。
#[derive(Default)]
struct InlineScan {
    calls: Vec<String>,
    blocked: bool,
    allow_va_arg_pack: bool,
    /// 体里是否出现过 `__builtin_va_arg_pack()`（不论当前是否放行）。
    /// 预计算按 `allow_va_arg_pack = true` 只扫一次，判决时再用这个位把
    /// 「该站点是否允许 pack」补回去，见 [`CalleeFacts::splicable`]。
    needs_va_arg_pack: bool,
    /// `asm` 输出操作数（以及被内存约束取址的输入操作数）的左值根名。「形参
    /// 直绑实参名」判据用，见 [`asm_written_roots_of`]。
    asm_written_roots: Vec<String>,
}

impl InlineScan {
    fn note_blocked(&mut self) {
        self.blocked = true;
    }
}

fn scan_items(items: &[BlockItem], acc: &mut InlineScan) {
    for item in items {
        match item {
            BlockItem::Stmt(s) => scan_stmt(s, acc),
            // 嵌套函数定义：闭包链绑在外层帧上，搬不动。
            //
            // **但「只有声明、没有体」的函数声明可以搬**：它只是引一个外部名字，与上面的
            // 裸 `extern` 变量声明同理。内核 `BUILD_BUG_ON` 的那条诊断函数正好是这个形状：
            // `extern void __compiletime_assert_N(void) __error__(…);` 在 AST 里是
            // `Decl::Func{ body: None }`（实测 `DCC_DUMP_PASS` 在 `fix_to_virt` 上读出的
            // 就是这一条），以前它把整族体判成不可搬移。
            BlockItem::Decl(Decl::Func(f)) if f.body.is_none() => {},
            BlockItem::Decl(Decl::Func(_)) => {
                acc.note_blocked();
            },
            BlockItem::Decl(Decl::Var(v)) => {
                // **块作用域的裸 `extern` 声明可以搬**：它只做一件事——把外部名字引进块
                // 作用域，没有存储、没有初值，搬进 caller 的同层块语义不变。
                //
                // 为什么必须放过它：内核 `include/linux/build_bug.h` 的
                // `__compiletime_assert()` 展开成
                //   `do { extern void __compiletime_assert_N(void) __error__(…);
                //         if (!(cond)) __compiletime_assert_N(); } while (0);`
                // 这条 `extern` 以前把整族体判成「不可搬移」⇒ expr-inline 拒绝 ⇒ dcc 为
                // `fix_to_virt()` 之类带 BUILD_BUG_ON 的 `static inline` 发一份外联副本，
                // 副本里那条**运行时**分支带着永远没有定义的 `__compiletime_assert_N`
                // ⇒ 全树 40 个 TU 的 `undefined reference`（实测 `apic_flat_64.o` 的
                // `fix_to_virt`：gcc 三条调用点全内联、连符号都不过产物）。
                // 展开后形参临时量是常量 ⇒ 那条 `if (!(cond))` 会被
                // [`fold_constant_branches`] 折掉，声明与调用一起消失。
                let plain_extern_decl = v.is_extern && v.init.is_none();
                // VLA 局部（`int v[n];`）不再一律当「不可搬」。两个前提（见
                // [`vla_local_splice_ok`]）：维度只住在 Array 链上、维度表达式随体改名。
                // 闸门关着时回到旧口径（一律拒），逐字节对照靠这一句保持。
                let vla_ok = inline_expr_static_enabled() && vla_local_splice_ok(&v.ty);
                if !plain_extern_decl
                    && (v.is_static
                        || v.is_extern
                        || v.is_thread_local
                        || v.cleanup_fn.is_some()
                        || v.register_name.is_some()
                        || v.alias_name.is_some()
                        || v.asm_label.is_some()
                        || (type_has_vla_dim(&v.ty) && !vla_ok))
                {
                    note_blocked_node("var", || format!("{v:?}"), acc);
                }
                if let Some(e) = &v.init {
                    scan_expr(e, acc);
                }
            },
            // 类型声明无运行时语义，留在展开块里不影响正确性（callee 局部可能用它）。
            BlockItem::Decl(Decl::Typedef { .. })
            | BlockItem::Decl(Decl::StructDef(_))
            | BlockItem::Decl(Decl::UnionDef(_))
            | BlockItem::Decl(Decl::EnumDef(_)) => {},
            _ => note_blocked_node("item", || format!("{item:?}"), acc),
        }
    }
}

fn scan_block(b: &Block, acc: &mut InlineScan) {
    scan_items(&b.items, acc);
}

/// 排障用：`DCC_INLINE_BLOCK_TRACE=1` 打出「把 callee 体判成不可搬移」的那个节点。
/// 没有它只能看到「体不可整体搬移」这一句，而那一句背后有十几个分叉（nested asm、
/// 复合字面量、语句表达式里往外跳 …），逐个猜形状会绕很久。
///
/// `dbg` 必须**惰性**：`Decl::Var` / `BlockItem` 的 `Debug` 会顺着 `QualType` 展开
/// `Arc<Vec<Field>>` / `Box<QualType>` 这层共享类型 DAG，单个内核 TU 上每次展开都是
/// 百 MB 级（`net/unix/af_unix.o` 实测爬满 6.7 GB 被 OOM 杀，`-O0` 同样复现）。
/// 这里按值收 `String` 就等于「不管开不开诊断都先做一遍展开」，而 `scan_items` 是
/// 递归下探的（一个 TU 上千帧），叠起来是平方级。
fn inline_block_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_INLINE_BLOCK_TRACE").is_some())
}

fn note_blocked_node(tag: &str, dbg: impl FnOnce() -> String, acc: &mut InlineScan) {
    if inline_block_trace_on() {
        let mut d = dbg().replace('\n', " ");
        d.truncate(d.char_indices().nth(180).map(|(i, _)| i).unwrap_or(d.len()));
        eprintln!("BLOCK-{tag}| {d}");
    }
    acc.note_blocked();
}

fn scan_stmt(s: &Stmt, acc: &mut InlineScan) {
    match s {
        // computed goto：标签地址进了 callee 就与 caller 的标签集混在一起，不能搬。
        Stmt::GotoIndirect { .. } => acc.note_blocked(),
        // `asm goto` **可以**搬：它的跳转目标是函数局部的 C 标签，`prefix_labels_in_stmt`
        // 会给标签定义、`goto` 与模板里的 `%l[name]`/`%c[name]` 文本一起改名（一次展开一份
        // 前缀，与 caller 的同名标签不相撞）。原来把它和 computed goto 一并拒绝，代价是
        // 内核 `arch_static_branch`（`arch/x86/include/asm/jump_label.h`）那种「asm goto +
        // 标签 + 两个 return」的 `__always_inline` 体永远不内联：它的 `"i" (key)` 只在
        // 内联后才退化成 `&全局变量` 这种链接期常量，不内联就落成寄存器，模板里的
        // `.long %c0 + %c1 - .` 变成指向寄存器名的野重定位（`__jump_table`/`.altinstructions`
        // 条目整片坏掉，要到 objtool 才暴露）。操作数仍是普通 C 表达式，照常扫调用。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                inputs,
                input_constraints,
                ..
            } = &**data;
            note_asm_operand_roots(outputs, inputs, input_constraints, acc);
            for e in outputs.iter().chain(inputs.iter()) {
                scan_expr(e, acc);
            }
        },
        Stmt::Expr { e, .. } => scan_expr(e, acc),
        Stmt::Return { val: Some(e), .. } => scan_expr(e, acc),
        Stmt::Return { val: None, .. }
        | Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. } => {},
        Stmt::If {
            cond, then_, else_, ..
        } => {
            scan_expr(cond, acc);
            scan_stmt(then_, acc);
            if let Some(e) = else_ {
                scan_stmt(e, acc);
            }
        },
        Stmt::While { cond, body, .. } => {
            scan_expr(cond, acc);
            scan_stmt(body, acc);
        },
        Stmt::Do { cond, body, .. } => {
            scan_expr(cond, acc);
            scan_stmt(body, acc);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                scan_stmt(i, acc);
            }
            if let Some(c) = cond {
                scan_expr(c, acc);
            }
            if let Some(st) = step {
                scan_expr(st, acc);
            }
            scan_stmt(body, acc);
        },
        Stmt::Block { b, .. } => scan_block(b, acc),
        Stmt::Label { stmt, .. } => scan_stmt(stmt, acc),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            scan_expr(expr, acc);
            scan_items(prelude, acc);
            for c in cases {
                if let Some(v) = &c.val {
                    scan_expr(v, acc);
                }
                scan_block(&c.body, acc);
            }
        },
        _ => note_blocked_node("stmt", || format!("{s:?}"), acc),
    }
}

fn scan_expr(e: &Expr, acc: &mut InlineScan) {
    match e {
        // 语句表达式**可以**搬：它自成一个块作用域，`rename_idents_in_expr` /
        // `rename_decl_names_in_expr` 都已经下探到块里，里面的局部声明改名与引用改名是
        // 一致的；`break`/`continue` 只能绑它自己的循环（C 不允许跨语句表达式跳进），
        // 搬过去语义不变。
        //
        // 为什么这条必须开：内核 `VM_WARN_ON*`/`BUILD_BUG_ON` 展开的 `({ … })` 几乎全在
        // `__always_inline` 的体里，拒掉它等于把这批体全部拒掉 —— 实测 `mm/memory.o`
        // 因此留下 362 个 `static inline` 外联副本（gcc 是 0 个），副本里的
        // `switch (形参) { … default: BUILD_BUG(); }` 折不掉，把 `__compiletime_assert_NNN`
        // 引用带进了产物。
        //
        // 两类「往外指」的东西仍拒，见 [`stmt_expr_jumps_out`]。
        Expr::StmtExpr { block, .. } => {
            if stmt_expr_jumps_out(&block.items) {
                acc.note_blocked();
            } else {
                scan_block(block, acc);
            }
        },
        // `&&label` **可以**搬：标签定义随函数体一起复制，`prefix_labels_in_expr`
        // 会把引用改成新副本的标签名（execute/990208-1.c 靠这条内联）。
        // `VaArg` 仍拒：变参保存区在调用方的帧里。
        Expr::LabelAddr { .. } => {},
        Expr::VaArg { .. } => acc.note_blocked(),
        Expr::VaArgPack { .. } => {
            acc.needs_va_arg_pack = true;
            if !acc.allow_va_arg_pack {
                acc.note_blocked();
            }
        },
        // 表达式位置的 `asm`（`x = asm(...)` 与把 asm 写成语句时 parser 给的形态）
        // **可以搬**：它与不带 goto 标签的 `Stmt::AsmGoto` 是同一个东西，操作数都是普通
        // C 表达式（改名由 `rename_idents_in_expr` 的 AsmExpr 臂负责），不引用本函数的标签。
        // 以前它与上面几类一并拒掉，代价是内核 `arch/x86/include/asm/asm.h` 的
        // `rip_rel_ptr`（体就是「`asm("leaq %c1(%%rip), %0" : "=r"(p) : "i"(p)); return p;`」）
        // 永远不内联：它的 `"i" (p)` 只有展开后才是 `&全局变量` 这种链接期常量，不展开就
        // 只能拿到寄存器，`%c1` 被换成空串 ⇒ 编出语义错且不报错的 `leaq (%rip), %rax`。
        // 仍不接 `asm goto` 标签引用：那条由 `Stmt::AsmGoto` 自己那一臂管，标签改名在那里做。
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs,
                inputs,
                input_constraints,
                ..
            } = &**data;
            note_asm_operand_roots(outputs, inputs, input_constraints, acc);
            for e in outputs.iter().chain(inputs.iter()) {
                scan_expr(e, acc);
            }
        },
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                // `__builtin_return_address(0)`（内核 `_RET_IP_`）**不阻止**整体搬移：
                // GCC 把带 `_RET_IP_` 的 `static inline` 体内联后，该内建取的就是
                // 外层函数的返回地址 —— 与这里搬移后的发射结果一致，也正是 lockdep
                // 想要的「近似调用点」。拒掉它的代价是内核里一大批 lockdep 注解包装
                // （典型 `seqcount_lockdep_reader_access`）都留一份外联副本，每层白付
                // 0x110 帧；16KB 内核栈的分配器→lockdep→unwind 链上这足以打穿 guard。
                // 只放行常量 0：`__builtin_return_address(1)`/frame_address 仍然拒。
                let retaddr0 = name.name == "__builtin_return_address"
                    && matches!(args.first(), Some(Expr::Int { v: 0, .. }));
                if !retaddr0 {
                    acc.calls.push(name.name.to_string());
                }
            } else {
                // 函数指针与被计算的 callee：本身也要扫（里面可能有调用）。
                scan_expr(callee, acc);
            }
            for a in args {
                scan_expr(a, acc);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            scan_expr(l, acc);
            scan_expr(r, acc);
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
        | Expr::AlignofExpr { e: x, .. } => scan_expr(x, acc),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            scan_expr(cond, acc);
            scan_expr(then_, acc);
            scan_expr(else_, acc);
        },
        Expr::Index { arr, idx, .. } => {
            scan_expr(arr, acc);
            scan_expr(idx, acc);
        },
        Expr::Member { expr, .. } => scan_expr(expr, acc),
        // 设计化初始化器/复合字面量：**可以**搬。
        //
        // 两条配套改写器（[`rename_idents_in_expr`] 与 [`inline_rename_expr`]）都已经
        // 下探到 `inits`，且只改初始化值、不改 designator 里的字段名；块作用域的复合
        // 字面量有自动存储期，搬进 caller 的块里只是把寿命延长到 caller 的块尾（C 允许，
        // 求值点不变）。
        //
        // 以前这一族整体拒绝（「失败关闭」），代价是内核「复合字面量造值」宏
        // （`(pte_t){ .pte = val }`、`((pgprot_t){ … })`、`(struct desc_ptr){…}`）把整族
        // `static inline` 体钉成不可搬移 ⇒ 只能留外带副本 ⇒ 副本里 `switch (形参)` 的
        // `default: BUILD_BUG()` 折不掉 ⇒ 陷阱函数引用。实测 `mm/memory.o` 一次回放的
        // 拒绝名单里，`DCC_INLINE_BLOCK_TRACE` 记到 625 次是 `(pte_t){.pte=…}`、
        // 142 次是 `(pmd_t){…}`、96 次是 `(pud_t){…}`，合计一千多条。
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => scan_expr(x, acc),
                    InitItem::Designated { value, designator } => {
                        if let crate::ast::Designator::Index(idx) = &**designator {
                            scan_expr(idx, acc);
                        }
                        scan_expr(value, acc);
                    },
                }
            }
        },
        // `offsetof(T, a[i])` 的下标表达式在编译期不参与求值，但可能有副作用，
        // 而 designator 里的表达式也不影响「调了谁」的结论，扫一下不算漏。
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for i in indices {
                scan_expr(i, acc);
            }
        },
        // 叶子：字面量/名字/`sizeof(T)`/`_Alignof(T)`。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => {},
        _ => note_blocked_node("expr", || format!("{e:?}"), acc),
    }
}

/// `({ … })` 里有没有「指向语句表达式外面」的东西：`return` 与标签/`goto`。
///
/// 内联的两件配套改写工具都不下探语句表达式：`rewrite_returns_to_dest`（把 callee 的
/// `return` 改成「写目的地 + goto 出口」）与 `prefix_labels_in_stmt`（给标签加 `__inlN__l`
/// 前缀避免与调用方同名）：
///  * 漏掉前者 ⇒ 语句表达式里的 `return` 会从**调用方**返回（值还写错位置）；
///  * 漏掉后者 ⇒ 同一个 body 内联两次时两份标签相撞，或与调用方同名标签相撞。
/// 这两类在语料里不是主力（内核宏体里几乎只有声明＋`if`＋表达式），拒掉不损失覆盖面。
fn stmt_expr_jumps_out(items: &[BlockItem]) -> bool {
    items.iter().any(|it| match it {
        BlockItem::Stmt(s) => stmt_jumps_out(s),
        BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().map(expr_jumps_out).unwrap_or(false),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .map(|b| stmt_expr_jumps_out(&b.items))
            .unwrap_or(false),
        _ => false,
    })
}

fn stmt_jumps_out(s: &Stmt) -> bool {
    match s {
        Stmt::Return { .. }
        | Stmt::Label { .. }
        | Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. } => true,
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_jumps_out(cond)
                || stmt_jumps_out(then_)
                || else_.as_ref().map(|e| stmt_jumps_out(e)).unwrap_or(false)
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            expr_jumps_out(cond) || stmt_jumps_out(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().map(|i| stmt_jumps_out(i)).unwrap_or(false)
                || cond.as_deref().map(expr_jumps_out).unwrap_or(false)
                || step.as_deref().map(expr_jumps_out).unwrap_or(false)
                || stmt_jumps_out(body)
        },
        Stmt::Block { b, .. } => stmt_expr_jumps_out(&b.items),
        Stmt::Switch {
            expr,
            prelude,
            cases,
            ..
        } => {
            expr_jumps_out(expr)
                || stmt_expr_jumps_out(prelude)
                || cases.iter().any(|c| stmt_expr_jumps_out(&c.body.items))
        },
        _ => false,
    }
}

/// 表达式子树里有没有语句表达式，且那颗语句表达式往外指。
fn expr_jumps_out(e: &Expr) -> bool {
    let mut hit = false;
    visit_expr_stmtexprs(e, &mut |items| {
        if stmt_expr_jumps_out(items) {
            hit = true;
        }
    });
    hit
}

/// 遍历表达式里所有语句表达式的项列表（只读版，内联准入用）。
///
/// `pub(crate)` 是给 `ipa_modref::proven_const_locals` 用的：那份候选表必须把
/// `({ int ux = …; … })` 里的声明一并收进来，否则 `min()/max()` 的
/// `__careful_cmp_once` 里那两个 `auto` 局部永远进不了表（见该处注释）。
pub(crate) fn visit_expr_stmtexprs<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a [BlockItem])) {
    match e {
        Expr::StmtExpr { block, .. } => f(&block.items),
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            visit_expr_stmtexprs(l, f);
            visit_expr_stmtexprs(r, f);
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
        | Expr::VaArg { ap: x, .. } => visit_expr_stmtexprs(x, f),
        Expr::Index { arr, idx, .. } => {
            visit_expr_stmtexprs(arr, f);
            visit_expr_stmtexprs(idx, f);
        },
        Expr::Call { callee, args, .. } => {
            visit_expr_stmtexprs(callee, f);
            for a in args {
                visit_expr_stmtexprs(a, f);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            visit_expr_stmtexprs(cond, f);
            visit_expr_stmtexprs(then_, f);
            visit_expr_stmtexprs(else_, f);
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            for o in inputs.iter().chain(outputs.iter()) {
                visit_expr_stmtexprs(o, f);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => visit_expr_stmtexprs(x, f),
                    InitItem::Designated { value, .. } => visit_expr_stmtexprs(value, f),
                }
            }
        },
        _ => {},
    }
}

/// 收集一个函数体里出现的**直接调用**名字（用于递归/环判定）。
fn collect_direct_calls(body: &Block) -> Vec<String> {
    let mut acc = InlineScan::default();
    scan_block(body, &mut acc);
    acc.calls
}

/// `funcs[from]` 的调用闭包能否回到 `target`（间接递归也算）。
fn calls_graph_reaches(funcs: &InlineTable, from: &str, target: &str) -> bool {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut work: Vec<String> = vec![from.to_string()];
    while let Some(name) = work.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let f = match funcs.get(&name) {
            Some(f) => f,
            None => continue,
        };
        let body = match &f.body {
            Some(b) => b,
            None => continue,
        };
        for callee in collect_direct_calls(body) {
            if callee == target {
                return true;
            }
            if !seen.contains(&callee) {
                work.push(callee);
            }
        }
    }
    false
}

/// 可以被**整体搬进调用方**的函数体判据：控制流可以，但不能出现任何
/// 「跨帧/跨指令流」形状。每一条都是硬拒绝，不做「看起来安全就试一下」：
///   * `goto *ptr`：computed goto 的跳转目标可以来自任意帧，不能搬
///     （`Expr::LabelAddr` 不在此列：`&&label` 只引用本函数体的标签，
///     `prefix_labels_in_expr` 会随复制一起改名）；
///   * `Expr::StmtExpr`：语句表达式里可以藏 `return`，那个 `return` 属于 callee，
///     改写器不递进表达式 → 会变成从 caller 里 return；
///   * `Expr::VaArg` / `VaArgPack` / `AsmExpr` / 任何 `__builtin_*` 调用：变参寄存器
///     保存区、`__builtin_return_address` 这类都隐含「帧就在脚下」；
///   * 嵌套函数定义、`static`/`_Thread_local`/`extern`/cleanup/register/asm 标签变量：
///     存储期或帧布局不搬得动；
///   * VLA 局部：默认拒；起 `int v[n]` 这类**维度只在 Array 链上**的局部
///     在**语句位置**可以搬（块出口发 `emit_vla_restore`），见 [`vla_local_splice_ok`]；
///   * 调用 KNOWN_RETURNS_TWICE 名字族（setjmp 那些）：callee 内部有二次返回点，
///     展开后汇合点会跳到 caller 里。
/// 「体能不能整体搬进调用方」的判据本体（已拿到的扫描结果版）：
/// `inline_decision` 与调用它的地方共用同一份扫描，不再为了 VLA 位重扫一遍。
fn splicable_scan_ok(acc: &InlineScan) -> bool {
    if acc.blocked {
        return false;
    }
    for name in &acc.calls {
        let n = name.as_str();
        if INLINE_SPLICE_BLOCKING_BUILTINS.contains(&n) || KNOWN_RETURNS_TWICE.contains(&n) {
            if inline_block_trace_on() {
                eprintln!("BLOCK-call| {n}");
            }
            return false;
        }
    }
    true
}

/// 搬移后**换了主人**的内建：它们读的是「本函数」的帧/入参状态，整体搬进调用方就指向
/// 了别的帧。
///
/// 以前这里是 `name.starts_with("__builtin")`，一条土法全部拒。代价在真实语料上很直接：
/// 内核每一个带 `likely()/unlikely()`（`__builtin_expect`）的 `static inline` 体都因此变成
/// “不可整体搬移” ⇒ 只能留外带副本（实测 `mm/rmap.o` 的 `__folio_add_rmap`：体里只有
/// 一个 `unlikely()`，就被钉成外带副本，副本里 `switch (level)` 的 `default: BUILD_BUG()`
/// 折不掉，最终变成 `__compiletime_assert_*` 的未定义引用）。
///
/// 留在这张表里的都是硬事实，不是估计：变参保存区（`__builtin_va_*`/`__builtin_next_arg`）、
/// 返回地址与帧地址（`__builtin_return_address`/`frame_address`/`dwarf_cfa`）、二次返回
/// （`setjmp`/`longjmp`）、`__builtin_apply*`。其余内建在展开后语义不变甚至更好：
/// `__builtin_expect` 只是个提示，`__builtin_constant_p`/`__builtin_object_size` 正是
/// “内联之后才能算出来”的那一族，扔掉它们等于抹掉 gcc 的整个常量折叠收益。
const INLINE_SPLICE_BLOCKING_BUILTINS: &[&str] = &[
    "__builtin_va_start",
    "__builtin_c23_va_start",
    "__builtin_va_end",
    "__builtin_va_copy",
    "__builtin_va_arg",
    "__builtin_next_arg",
    "__builtin_return_address",
    "__builtin_frame_address",
    "__builtin_extract_return_addr",
    "__builtin_dwarf_cfa",
    "__builtin_setjmp",
    "__builtin_longjmp",
    "__builtin_apply",
    "__builtin_apply_args",
    "__builtin_eh_return",
    "__builtin_return",
];

/// 把 callee 体里的标签与 `goto` 目标统一改名（一次展开一份，避免与 caller 同名的
/// 标签相撞；C 的标签作用域在函数内，所以不重命名会直接编译成错的跳转）。
fn prefix_labels_in_stmt(s: &mut Stmt, prefix: &str) {
    match s {
        Stmt::Label { name, stmt, .. } => {
            name.name = format!("{}{}", prefix, name.name).into();
            prefix_labels_in_stmt(stmt, prefix);
        },
        Stmt::Goto { target, .. } => {
            target.name = format!("{}{}", prefix, target.name).into();
        },
        Stmt::Expr { e, .. } => prefix_labels_in_expr(e, prefix),
        Stmt::Return { val: Some(e), .. } => prefix_labels_in_expr(e, prefix),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            prefix_labels_in_expr(cond, prefix);
            prefix_labels_in_stmt(then_, prefix);
            if let Some(e) = else_ {
                prefix_labels_in_stmt(e, prefix);
            }
        },
        Stmt::While { cond, body, .. } => {
            prefix_labels_in_expr(cond, prefix);
            prefix_labels_in_stmt(body, prefix);
        },
        Stmt::Do { cond, body, .. } => {
            prefix_labels_in_expr(cond, prefix);
            prefix_labels_in_stmt(body, prefix);
        },
        Stmt::Block { b, .. } => prefix_labels_in_items(&mut b.items, prefix),
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                prefix_labels_in_stmt(i, prefix);
            }
            if let Some(e) = cond {
                prefix_labels_in_expr(e, prefix);
            }
            if let Some(e) = step {
                prefix_labels_in_expr(e, prefix);
            }
            prefix_labels_in_stmt(body, prefix);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            prefix_labels_in_expr(expr, prefix);
            prefix_labels_in_items(prelude, prefix);
            for c in cases {
                prefix_labels_in_items(&mut c.body.items, prefix);
            }
        },
        // `asm goto` 的标签引用有两个身份：AST 里的 `goto_labels`（codegen 据此解析
        // `%l[...]`）和模板字符串里的字面 `%l[name]`/`%c[name]`。只改前者会让 codegen 的
        // 替换按新名去找旧名文本，模板里剩下没人认领的 `%l[l_yes]` —— 展开出来的
        // 汇编直接引用一个不存在的标签。文本匹配带完整 `]` 收尾，不会误伤同名前缀
        // （`l_yes` 与 `l_yes_all` 各自只匹配自己那一种写法）。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                asm_str,
                goto_labels,
                ..
            } = &mut **data;
            for label in goto_labels.iter_mut() {
                let old = label.name.to_string();
                label.name = format!("{}{}", prefix, old).into();
                *asm_str = asm_str
                    .replace(&format!("%l[{}]", old), &format!("%l[{}]", label.name))
                    .replace(&format!("%c[{}]", old), &format!("%c[{}]", label.name));
            }
        },
        _ => {},
    }
}

/// 把 callee 体里的 `Stmt::Block` 展开一遍标签（`prefix_labels_in_stmt` 对 Block 的
/// 专用分支）。块内变量声明的初始化器同样可能含 `&&label`（`void *p = &&here;`），
/// 一并改名。
fn prefix_labels_in_items(items: &mut Vec<BlockItem>, prefix: &str) {
    for it in items {
        match it {
            BlockItem::Stmt(st) => prefix_labels_in_stmt(st, prefix),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &mut v.init {
                    prefix_labels_in_expr(e, prefix);
                }
            },
            _ => {},
        }
    }
}

/// 表达式里的 `&&label` 引用改名。
///
/// 以前 `Expr::LabelAddr` 被当成「标签就在本函数里」而整条拒绝内联；代价是
/// execute/990208-1.c 这类「`static inline` 体里取自身标号地址」的函数永远留外带
/// 副本，两份副本共用同一个标签地址，`ptr1 == ptr2` 成立后 abort。整体搬移加改名
/// 是可行的：标签定义随函数体一起复制，改名后的 `&&here` 指向的正是新副本的落点。
/// 每条内联各得一个新标签，身份与「每个实例有自己的标签」的语义一致。
fn prefix_labels_in_expr(e: &mut Expr, prefix: &str) {
    match e {
        Expr::LabelAddr { label, .. } => {
            label.name = format!("{}{}", prefix, label.name).into();
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            prefix_labels_in_expr(l, prefix);
            prefix_labels_in_expr(r, prefix);
        },
        Expr::Index { arr, idx, .. } => {
            prefix_labels_in_expr(arr, prefix);
            prefix_labels_in_expr(idx, prefix);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            prefix_labels_in_expr(cond, prefix);
            prefix_labels_in_expr(then_, prefix);
            prefix_labels_in_expr(else_, prefix);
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
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::VaArg { ap: x, .. } => prefix_labels_in_expr(x, prefix),
        Expr::Call { callee, args, .. } => {
            prefix_labels_in_expr(callee, prefix);
            for a in args {
                prefix_labels_in_expr(a, prefix);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            for x in outputs.iter_mut().chain(inputs.iter_mut()) {
                prefix_labels_in_expr(x, prefix);
            }
        },
        Expr::StmtExpr { block, .. } => prefix_labels_in_items(&mut block.items, prefix),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => prefix_labels_in_expr(x, prefix),
                    InitItem::Designated { value, .. } => prefix_labels_in_expr(value, prefix),
                }
            }
        },
        Expr::Offsetof { data, .. } => {
            for x in &mut data.indices {
                prefix_labels_in_expr(x, prefix);
            }
        },
        _ => {},
    }
}

// asm「只能接立即数」操作数的常量代回（内联形参临时量与写一次的常量局部同一机制）

/// 「只写一次的常量局部」候选：代回读取点用的常量初值 + 声明是否 `const` 修饰。
///
/// `is_const` 只参与一条判据 —— [`collect_cand_writes_expr`] 的取地址臂。对一个
/// **`const` 对象**取地址不等于它会被改：按 C11 6.7.3p6，写 const 对象是未定义行为，
/// gcc 的常量传播同样以这条为前提。旧口径把「取过地址」一律当脏，于是 KUnit 的
/// `KUNIT_EXPECT_EQ`（`const typeof(left) __left = (left);`，失败臂里还有 `&__left`）
/// 每个断言都只剩运行时比较：`lib/tests/overflow_kunit.c` 的 `same_type_test` 因此
/// 长到 1.6 MB / 2.7 万次条件跳转，objtool 的 `validate_branch` 深递归按 800 B/层
/// 把 8 MB 栈耗尽（`SIGSEGV: objtool stack overflow!`）。
struct Cand {
    /// 常量初值表达式（代回读取点时抄它）。
    init: Expr,
    /// 声明类型带 `const`：取地址不会让它的值变成未知。
    is_const: bool,
}

/// 一条 `VarDecl` 的初值能不能作为代回值。
///
/// 判据是「这个初值是编译期常量」（`const_eval::eval_full` 能算出来），而不是
/// 「它无副作用」：无副作用的表达式仍可能读到一个会变的量（`int t = g;` 里的 `g` 在
/// 两次读之间可能被人改），代过去就不是原来的值。常量初值不依赖任何可变状态，
/// 搬到哪里都是同一个值。带特殊存储期/属性的声明不接（`static` 局部可被别的调用改）。
fn const_foldable_init(v: &VarDecl) -> Option<Expr> {
    let e = v.init.as_ref()?;
    const_foldable_value(v, e).then(|| e.clone())
}

/// [`const_foldable_init`] 的判据本体，对**任意**表达式 `e` 求值（用于在初值的
/// 副本上代回候选读之后再判一次，见 `subst_cand_reads_items` 的「深链」一节）。
fn const_foldable_value(v: &VarDecl, e: &Expr) -> bool {
    if v.is_static
        || v.is_extern
        || v.is_thread_local
        || v.cleanup_fn.is_some()
        || v.register_name.is_some()
        || v.asm_label.is_some()
        // **`volatile` 局部永远不是候选**：每一次读都是一次可观察的副作用（C11 6.7.3p6），
        // 把它代回成常量等于把那次访问删掉。以前这条不在排除名单里，只在「asm 立即数
        // 操作数」那一小范围内危害有限（那里的语义本来就是「非要编译期常量」）；分支条件
        // 一旦也做普通读代回，`volatile int t=1; if(!t)` 就会被错折成不可达。
        || crate::ast::type_has_volatile(&v.ty)
    {
        return false;
    }
    matches!(
        const_eval::eval_full(e, false),
        Ok(crate::const_eval::ConstValue::Int(_))
            | Ok(crate::const_eval::ConstValue::Addr { .. })
            | Ok(crate::const_eval::ConstValue::Str { .. })
            | Ok(crate::const_eval::ConstValue::Bytes { .. })
    )
}

/// 表达式 `e` 的**根**是否就是一个名字（`p = ...`、`++p`、`&p` 这类整体写/取址）。
///
/// 只认根：`p->x = ...`、`p[0] = ...`、`*p = ...` 改的是 `p` 指向的内存，`p` 这个
/// 指针值本身没变，读 `p` 仍然可以代回实参。
fn ident_root_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        _ => None,
    }
}

/// 收集一棵表达式子树里被写入或被取地址的候选名（写入 = 值不再等于实参）。
///
/// 与 [`rename_idents_in_expr`] 走同一批变体臂：漏一条只是少一次代回（失败关闭），
/// 不会把已经脏了的候选代回去。
fn collect_cand_writes_expr(
    e: &Expr,
    cands: &HashMap<String, Cand>,
    out: &mut std::collections::HashSet<String>,
) {
    let mark = |x: &Expr, out: &mut std::collections::HashSet<String>| {
        if let Some(n) = ident_root_name(x) {
            if cands.contains_key(&n) {
                out.insert(n);
            }
        }
    };
    match e {
        Expr::Assign { l, r, .. } => {
            mark(l, out);
            collect_cand_writes_expr(l, cands, out);
            collect_cand_writes_expr(r, cands, out);
        },
        Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. } => {
            mark(x, out);
            collect_cand_writes_expr(x, cands, out);
        },
        // `&p`：地址逃出去了，被调方可以透过它改 `p` 本身 ⇒ 这个候选之后不可代回。
        // `&p->x` / `&p[i]` 的根不是 `p`，只是从 `p` 算出的地址，不动 `p` 的值。
        //
        // 例外是 `const` 候选（[`Cand::is_const`]）：写 const 对象是未定义行为，
        // 「取过地址」并不等于「值会变」，代回仍然成立。这条漏掉时 KUnit 的
        // `KUNIT_EXPECT_EQ` 全部挡在表外（失败臂里有 `&__left`），见 [`Cand`]。
        Expr::AddrOf { e: x, .. } => {
            if let Some(n) = ident_root_name(x) {
                if !cands.get(&n).is_some_and(|c| c.is_const) {
                    out.insert(n);
                }
            }
            collect_cand_writes_expr(x, cands, out);
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_cand_writes_expr(l, cands, out);
            collect_cand_writes_expr(r, cands, out);
        },
        Expr::Call { callee, args, .. } => {
            collect_cand_writes_expr(callee, cands, out);
            for a in args {
                collect_cand_writes_expr(a, cands, out);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_cand_writes_expr(cond, cands, out);
            collect_cand_writes_expr(then_, cands, out);
            collect_cand_writes_expr(else_, cands, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_cand_writes_expr(arr, cands, out);
            collect_cand_writes_expr(idx, cands, out);
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => collect_cand_writes_expr(x, cands, out),
        Expr::Member { expr, .. } => collect_cand_writes_expr(expr, cands, out),
        Expr::VaArg { ap, .. } => collect_cand_writes_expr(ap, cands, out),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for i in indices {
                collect_cand_writes_expr(i, cands, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => collect_cand_writes_expr(x, cands, out),
                    InitItem::Designated { value, designator } => {
                        if let crate::ast::Designator::Index(idx) = &**designator {
                            collect_cand_writes_expr(idx, cands, out);
                        }
                        collect_cand_writes_expr(value, cands, out);
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs,
                output_constraints,
                inputs,
                ..
            } = &**data;
            // 表达式位置的 asm 同样要回写输出操作数（与语句版同口径）。
            for (o, c) in outputs.iter().zip(output_constraints.iter()) {
                if !c.is_empty() {
                    mark(o, out);
                }
                collect_cand_writes_expr(o, cands, out);
            }
            for i in inputs {
                collect_cand_writes_expr(i, cands, out);
            }
        },
        Expr::StmtExpr { block, .. } => collect_cand_writes_items(&block.items, cands, out),
        // 叶子：字面量与名字读。
        _ => {},
    }
}

fn collect_cand_writes_items(
    items: &[BlockItem],
    cands: &HashMap<String, Cand>,
    out: &mut std::collections::HashSet<String>,
) {
    for it in items {
        match it {
            BlockItem::Stmt(s) => collect_cand_writes_stmt(s, cands, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(e) = &v.init {
                    collect_cand_writes_expr(e, cands, out);
                }
            },
            _ => {},
        }
    }
}

fn collect_cand_writes_stmt(
    s: &Stmt,
    cands: &HashMap<String, Cand>,
    out: &mut std::collections::HashSet<String>,
) {
    match s {
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                inputs,
                output_constraints,
                ..
            } = &**data;
            // asm 的输出操作数一律是写（`=`/`+`/匹配约束都要回写）。
            for (o, c) in outputs.iter().zip(output_constraints.iter()) {
                if !c.is_empty() {
                    if let Some(n) = ident_root_name(o) {
                        if cands.contains_key(&n) {
                            out.insert(n);
                        }
                    }
                }
                collect_cand_writes_expr(o, cands, out);
            }
            for i in inputs {
                collect_cand_writes_expr(i, cands, out);
            }
        },
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            collect_cand_writes_expr(e, cands, out)
        },
        Stmt::Return { val: None, .. }
        | Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => {},
        Stmt::If { then_, else_, .. } => {
            collect_cand_writes_stmt(then_, cands, out);
            if let Some(e) = else_ {
                collect_cand_writes_stmt(e, cands, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            collect_cand_writes_expr(cond, cands, out);
            collect_cand_writes_stmt(body, cands, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_cand_writes_stmt(i, cands, out);
            }
            if let Some(c) = cond {
                collect_cand_writes_expr(c, cands, out);
            }
            if let Some(st) = step {
                collect_cand_writes_expr(st, cands, out);
            }
            collect_cand_writes_stmt(body, cands, out);
        },
        Stmt::Block { b, .. } => collect_cand_writes_items(&b.items, cands, out),
        Stmt::Label { stmt, .. } => collect_cand_writes_stmt(stmt, cands, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_cand_writes_expr(expr, cands, out);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    collect_cand_writes_stmt(st, cands, out);
                }
            }
            for c in cases {
                collect_cand_writes_items(&c.body.items, cands, out);
            }
        },
        Stmt::Invoke { call, .. } => collect_cand_writes_stmt(call, cands, out),
        Stmt::GotoIndirect { .. } => {},
        _ => {},
    }
}

/// 代回器要的两张表长得不一样：asm 立即数那条路带 `is_const`（[`Cand`]），
/// cprop 那条路只有「名字 → 常量表达式」。给它们一个共同的**只读**视图，
/// 免得把同一棵遍历写两遍（既不想重复代码，也不想为了统一类型去克隆整张表）。
trait CandInit {
    fn cand_init(&self, name: &str) -> Option<&Expr>;
}

impl CandInit for HashMap<String, Cand> {
    fn cand_init(&self, name: &str) -> Option<&Expr> {
        self.get(name).map(|c| &c.init)
    }
}

impl CandInit for HashMap<String, Expr> {
    fn cand_init(&self, name: &str) -> Option<&Expr> {
        self.get(name)
    }
}

/// 把一棵表达式子树里「读候选临时量」的 `Ident` 换成 caller 的实参。
///
/// 只动还没被标脏的候选；实参属 caller 作用域，替换后不再参与 callee 改名。
fn subst_cand_reads_expr<C: CandInit>(
    e: &mut Expr,
    cands: &C,
    dirty: &std::collections::HashSet<String>,
) {
    subst_cand_reads_expr_impl(e, cands, dirty, true)
}

/// `value_read` 只描述**当前这个节点**是不是一个「读」：
///
///   * `Expr::Ident` 是唯一真正使用它的臂 —— 只有读位置的读才换成常量；
///   * 赋值左值、`++`/`--` 目标、`&x` 的取址对象是**写/取址位置**，各臂显式传 `false`；
///   * 其余复合节点的子表达式一律回到读位置（`a[i] = …` 里 `i` 照样是读）。
///
/// 以前这里把「是否读位置」按值一路下传，于是从写位置（根传 `false`）进入的整棵子树
/// 里**所有** Ident 都不代回：`&a[i]` 的 `i`、`a[i] = …` 的 `i` 都被一起关掉。内核上它的
/// 表现是「内联临时量的常量初值链断在第一层」——
/// `arch_static_branch(key, branch)` 展开成 `__inlN$_key = &perf_swevent_enabled[__inl$_swevt];`
/// 时索引临时量代不进去，`"i"(key)` 就只能落寄存器，`-O0` 整批 TU 报
/// `E0311: impossible constraint in 'asm'`（`kernel/sched/core.i` /
/// `mm/memory.i` / `net/core/dev.i` 三档 SKIP 的直接原因）。
fn subst_cand_reads_expr_impl<C: CandInit>(
    e: &mut Expr,
    cands: &C,
    dirty: &std::collections::HashSet<String>,
    value_read: bool,
) {
    match e {
        Expr::Ident { name, .. } => {
            if value_read {
                if let (Some(init), false) =
                    (cands.cand_init(&name.name), dirty.contains(name.name.as_str()))
                {
                    *e = init.clone();
                }
            }
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_cand_reads_expr_impl(l, cands, dirty, true);
            subst_cand_reads_expr_impl(r, cands, dirty, true);
        },
        // 赋值：左值是写，不是读；右值是读。
        Expr::Assign { l, r, .. } => {
            subst_cand_reads_expr_impl(l, cands, dirty, false);
            subst_cand_reads_expr_impl(r, cands, dirty, true);
        },
        // `&x` 的 `x` 是取址对象：把 `x` 换成它的常量值会得到 `&3` 这种不成形的 AST，
        // 所以这一臂传 `false`。子表达式里的下标/指针仍是读（`&a[i]` 的 `i` 要代）。
        Expr::AddrOf { e: x, .. } => subst_cand_reads_expr_impl(x, cands, dirty, false),
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => subst_cand_reads_expr_impl(x, cands, dirty, true),
        Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. } => subst_cand_reads_expr_impl(x, cands, dirty, false),
        Expr::Call { callee, args, .. } => {
            subst_cand_reads_expr_impl(callee, cands, dirty, true);
            // 同 [`subst_cprop_expr_scoped`]：`__builtin_constant_p` 的操作数不求值。
            if !is_syntactic_query_callee(callee) {
                for a in args {
                    subst_cand_reads_expr_impl(a, cands, dirty, true);
                }
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            subst_cand_reads_expr_impl(cond, cands, dirty, true);
            subst_cand_reads_expr_impl(then_, cands, dirty, true);
            subst_cand_reads_expr_impl(else_, cands, dirty, true);
        },
        Expr::Index { arr, idx, .. } => {
            subst_cand_reads_expr_impl(arr, cands, dirty, true);
            subst_cand_reads_expr_impl(idx, cands, dirty, true);
        },
        // `p->m` 的 `p` 是指针值读；`s.m` 的 `s` 是聚合对象，永远不是标量候选
        // （候选初值必须能 `const_eval` 成整数/地址/字符串），所以只对 arrow 下探。
        Expr::Member { expr, is_arrow, .. } => {
            subst_cand_reads_expr_impl(expr, cands, dirty, *is_arrow)
        },
        // 注意：语句表达式的**块**需要「收集 + 代回」两步，而本函数的候选表是只读的
        // （调用方里有一条作用域版本传 `&`）。所以下探放在有 `&mut` 的那一层：
        // [`subst_cand_reads_stmt`] 的表达式语句臂与 [`subst_cand_reads_items`] 的声明初值。
        _ => {},
    }
}

/// 走一棵 **C 表达式**，只在 `Expr::AsmExpr`（表达式位置的内联汇编）的
/// 「只能接立即数」输入操作数上做代回。
///
/// 普通 C 读**不代回**：那是等值改写，但会把产物从「读临时量」变成「读实参」，
/// 与之前的产物无谓漂移；只有非要常量不可的操作数才有必要。
fn subst_asm_immediate_ops_in_expr(
    e: &mut Expr,
    cands: &mut HashMap<String, Cand>,
    dirty: &mut std::collections::HashSet<String>,
) {
    match e {
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs,
                input_constraints,
                outputs,
                ..
            } = &mut **data;
            for (op, c) in inputs.iter_mut().zip(input_constraints.iter()) {
                if crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c) {
                    subst_cand_reads_expr(op, cands, dirty);
                }
            }
            // 操作数子树里可能嵌着普通表达式（甚另一条 asm），继续下探
            for op in inputs.iter_mut().chain(outputs.iter_mut()) {
                subst_asm_immediate_ops_in_expr(op, cands, dirty);
            }
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            subst_asm_immediate_ops_in_expr(l, cands, dirty);
            subst_asm_immediate_ops_in_expr(r, cands, dirty);
        },
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. } => subst_asm_immediate_ops_in_expr(x, cands, dirty),
        Expr::Call { callee, args, .. } => {
            subst_asm_immediate_ops_in_expr(callee, cands, dirty);
            for a in args {
                subst_asm_immediate_ops_in_expr(a, cands, dirty);
            }
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            subst_asm_immediate_ops_in_expr(cond, cands, dirty);
            subst_asm_immediate_ops_in_expr(then_, cands, dirty);
            subst_asm_immediate_ops_in_expr(else_, cands, dirty);
        },
        Expr::Index { arr, idx, .. } => {
            subst_asm_immediate_ops_in_expr(arr, cands, dirty);
            subst_asm_immediate_ops_in_expr(idx, cands, dirty);
        },
        Expr::Member { expr, .. } => subst_asm_immediate_ops_in_expr(expr, cands, dirty),
        // 语句表达式：内核 `__WARN_bug_entry(...)` 就是 `({ struct bug_entry *bug; asm ...; bug; })`，
        // 那条 asm 与它的常量局部（`int __flags = ...`）都在这个块里；不进来就根本不会
        // 访问到这条 asm，`[fl] "i" (__flags)` 于是始终落在寄存器上。按项走一遍还能让
        // 块内的声明正常压栈/弹栈（作用域与外层一致）。
        Expr::StmtExpr { block, .. } => subst_cand_reads_items(&mut block.items, cands, dirty),
        // 初始化器里的 asm（内联展开后的 `({ ... })` 落在 `{ .f = ... }` 里，内核
        // `arch/x86/boot/startup/gdt_idt.c` 的 `struct desc_ptr d = { .address = ... }`
        // 就是这个形状）：不下探就永远看不到那条 asm，形参临时量也就没有代回。
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => subst_asm_immediate_ops_in_expr(x, cands, dirty),
                    InitItem::Designated { value, .. } => {
                        subst_asm_immediate_ops_in_expr(value, cands, dirty)
                    },
                }
            }
        },
        Expr::VaArg { ap, .. } => subst_asm_immediate_ops_in_expr(ap, cands, dirty),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for idx in indices {
                subst_asm_immediate_ops_in_expr(idx, cands, dirty);
            }
        },
        _ => {},
    }
}

/// 按语句顺序走一遍搬进来的 callee 体：在「非要常量不可」的 asm 输入操作数上代回
/// 实参，并把本条语句的写标脏。
///
/// asm 输出的写只影响**之后**的语句，所以同一条语句里「`"=r"(p)` 写 + `"i"(p)` 读」
/// 形状（内核 `rip_rel_ptr`）仍能代回：输入操作数在 asm 执行前求值，此刻 `p` 还没
/// 被写过。输出操作数**不代回**：`"=r"(p)` 要写的是 callee 的形参（按值传递，写完就丢），
/// 代回实参会把值写进 caller 的变量，语义直接变。
fn subst_cand_reads_stmt(
    s: &mut Stmt,
    cands: &mut HashMap<String, Cand>,
    dirty: &mut std::collections::HashSet<String>,
) {
    match s {
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            } = &mut **data;
            for (op, c) in inputs.iter_mut().zip(input_constraints.iter()) {
                if crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c) {
                    subst_cand_reads_expr(op, cands, dirty);
                }
            }
            // 本条语句的写：asm 输出操作数（非空约束即回写）+ 操作数子树里的 C 写。
            let mut w = std::collections::HashSet::new();
            for (o, c) in outputs.iter().zip(output_constraints.iter()) {
                if !c.is_empty() {
                    if let Some(n) = ident_root_name(o) {
                        if cands.contains_key(&n) {
                            w.insert(n);
                        }
                    }
                }
                collect_cand_writes_expr(o, cands, &mut w);
            }
            for i in inputs.iter() {
                collect_cand_writes_expr(i, cands, &mut w);
            }
            dirty.extend(w);
        },
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
            // 【语句表达式作为整条语句】强制内联把 callee 体拼成 `({ … })` 后，形参
            // 实体化出来的临时量（`unsigned long __inlN$_usec = 50;`）就坐在这个**块**里。
            // 不进这一层，块里的 `if (usec >= DELAY_CONST_MAX)` 选择子永远是 Ident ⇒ 折不成
            // 常量 ⇒ 死支里那个「只有声明、没有定义」的陷阱调用留在产物里（实测
            // `drivers/usb/host/pci-quirks.o` 的 `__bad_udelay`，以及 bitfield 一族的
            // `__field_overflow`/`__bad_mask`）。
            // 块的候选用同一个收集器跑：`subst_cand_reads_items` 自己会 push/pop 作用域，
            // 块内新候选不溢出到块外，块外的候选在块内仍然可见（C 的作用域就是这样的）。
            if let Expr::StmtExpr { block, .. } = e {
                subst_cand_reads_items(&mut block.items, cands, dirty);
            }
            subst_asm_immediate_ops_in_expr(e, cands, dirty);
            let mut w = std::collections::HashSet::new();
            collect_cand_writes_expr(e, cands, &mut w);
            dirty.extend(w);
            // 常量重赋值：`v = <常量>` 之后 v 的「当前值」是 RHS，而不是「从此作废」。
            // 收集器不区分 RHS 是不是常量，所以在这里把这一种写重新抬回来：
            // 内核 `__flags` 一类写法有「先声明再赋常量」的形状，只作废会让这些点
            // 重新落回寄存器（GCC 会跟着传播那个常量）。
            if let Expr::Assign {
                op: BinOp::Add,
                l,
                r,
                ..
            } = &*e
            {
                if let Some(n) = ident_root_name(l) {
                    if cands.contains_key(&n) && const_eval::eval_full(r, false).is_ok() {
                        dirty.remove(&n);
                        let is_const = cands.get(&n).is_some_and(|c| c.is_const);
                        cands.insert(
                            n,
                            Cand {
                                init: (**r).clone(),
                                is_const,
                            },
                        );
                    }
                }
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut w = std::collections::HashSet::new();
            collect_cand_writes_expr(cond, cands, &mut w);
            dirty.extend(w);
            subst_asm_immediate_ops_in_expr(cond, cands, dirty);
            // 两支各拿一份状态，汇合点取并集：任一支写过该候选，之后都不能再代回。
            let mut d_then = dirty.clone();
            subst_cand_reads_stmt(then_, cands, &mut d_then);
            let mut d_else = dirty.clone();
            if let Some(el) = else_ {
                subst_cand_reads_stmt(el, cands, &mut d_else);
            }
            dirty.extend(d_then);
            dirty.extend(d_else);
        },
        // 循环体可能跑多趟，switch 各臂还可能贯穿：先一把收集整棵子树里的写，
        // 下探之前就把这些候选判脏，否则「第二趟读到被改过的值却代回成实参」。
        Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
            let mut w = std::collections::HashSet::new();
            collect_cand_writes_expr(cond, cands, &mut w);
            collect_cand_writes_stmt(body, cands, &mut w);
            dirty.extend(w);
            subst_asm_immediate_ops_in_expr(cond, cands, dirty);
            subst_cand_reads_stmt(body, cands, dirty);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut w = std::collections::HashSet::new();
            if let Some(i) = init {
                collect_cand_writes_stmt(i, cands, &mut w);
            }
            if let Some(c) = cond {
                collect_cand_writes_expr(c, cands, &mut w);
            }
            if let Some(st) = step {
                collect_cand_writes_expr(st, cands, &mut w);
            }
            collect_cand_writes_stmt(body, cands, &mut w);
            dirty.extend(w);
            if let Some(i) = init {
                subst_cand_reads_stmt(i, cands, dirty);
            }
            if let Some(c) = cond {
                subst_asm_immediate_ops_in_expr(c, cands, dirty);
            }
            if let Some(st) = step {
                subst_asm_immediate_ops_in_expr(st, cands, dirty);
            }
            subst_cand_reads_stmt(body, cands, dirty);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            let mut w = std::collections::HashSet::new();
            collect_cand_writes_expr(expr, cands, &mut w);
            for it in prelude.iter() {
                if let BlockItem::Stmt(st) = it {
                    collect_cand_writes_stmt(st, cands, &mut w);
                }
            }
            for c in cases.iter() {
                collect_cand_writes_items(&c.body.items, cands, &mut w);
            }
            dirty.extend(w);
            subst_asm_immediate_ops_in_expr(expr, cands, dirty);
            for it in prelude {
                if let BlockItem::Stmt(st) = it {
                    subst_cand_reads_stmt(st, cands, dirty);
                }
            }
            for c in cases {
                for bit in &mut c.body.items {
                    if let BlockItem::Stmt(st) = bit {
                        subst_cand_reads_stmt(st, cands, dirty);
                    }
                }
            }
        },
        Stmt::Block { b, .. } => subst_cand_reads_items(&mut b.items, cands, dirty),
        Stmt::Label { stmt, .. } => subst_cand_reads_stmt(stmt, cands, dirty),
        Stmt::Invoke { call, .. } => subst_cand_reads_stmt(call, cands, dirty),
        _ => {},
    }
}
