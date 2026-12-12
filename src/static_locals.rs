// src/static_locals.rs - 静态局部变量分析 pass
//
// 独立于后端代码生成的分析阶段: 扫描 Program 中所有函数体,
// 收集 static local 变量信息, 输出结构化的 StaticLocalMap.
// 后端消费此结果进行代码生成, 不再自行扫描 AST.

use crate::ast::QualifierFlags;
use crate::ast::*;
#[allow(unused_imports)]
use crate::ast::{Block, BlockItem, Decl, InitItem, Stmt};
use std::collections::HashMap;

/// 单个 static local 的完整信息 (分析 pass 输出).
///
/// `needs_runtime_init` 字段由后端在注册阶段 (register_static_global)
/// 根据实际初始化结果回填, 分析 pass 本身不做编译期求值判断.
#[derive(Debug, Clone)]
pub struct StaticLocalInfo {
    /// 源码名称 (仅用于诊断和 rename map 查找)
    pub source_name: String,
    /// 唯一 mangled 名 (链接用, 格式: .Lsl<N>.<func>.<name>)
    pub mangled_name: String,
    /// 变量类型
    pub ty: Type,
    /// 初始化式 (AST 节点, 后端用于生成初始化代码)
    pub init: Option<Expr>,
    /// 对齐要求
    pub alignment: usize,
    /// 大小 (字节)
    pub size: usize,
    /// 所属函数名
    pub owner_func: String,
    /// 声明处**标识符**的源码行列 (`v.name.span`)。
    ///
    /// 存在理由: 同一个函数里可以有多份同名 static (分处不同的块作用域),
    /// 而每份的 mangled 名不同。按源码名查表只能猜「哪一份」, 按声明位置
    /// 才能唯一确定 —— 后端在声明点用 `resolve_at` 把名字绑到这一份上。
    /// 用 `name.span` 而不是 `v.span`: 后者是整条声明的起点,
    /// `static int a, b;` 的两个声明符会重位。
    pub span_line: u32,
    pub span_col: u32,
    /// 全局源码序序号 (由 `analyze_static_locals` 的 counter 分配, 跨函数唯一递增)。
    /// 存在理由: `StaticLocalMap` 内部全是 `HashMap`，必须有一个与哈希迭代序无关的
    /// 全序键才能保证产物可复现 (见 `iter_all`)。
    pub order: u32,
    /// 是否需要运行时初始化 (由后端注册阶段回填)
    pub needs_runtime_init: bool,
    /// `D824`：这一枚块作用域 `static` 有没有 `_Thread_local` 那枚说明符。
    /// 从前整仓没有这一格（`src/ir.rs` 的 static local 账把 `is_tls` 写死 `false`）⇒
    /// 块作用域 TLS 落 `.data`/`OBJECT`，全线程共用一枚（实测三枚线程打 `1 3 2`，gcc 打 `1 1 1`）。
    pub is_thread_local: bool,
    /// 🔴 `D742` 的第二位读者要的那枚旗：块作用域 `static` 自己带不带 `const`。
    /// 名册判「这名字能不能取值」时必须读到它，否则实测豁免面当场多拒 ——
    /// `void f(void){ static const int k = 1; static int h = k; }` gcc `rc=0` 落产物。
    pub quals: QualifierFlags,
}

/// 所有 static local 的分析结果.
///
/// 提供按函数名、按 mangled 名、按源码名的多种查找方式,
/// 替代后端原先的 registered_static_locals / static_local_rename_map 等分散字段.
#[derive(Debug, Clone, Default)]
pub struct StaticLocalMap {
    /// 按函数名索引: func_name -> [StaticLocalInfo]
    pub by_function: HashMap<crate::symbol::Sym, Vec<StaticLocalInfo>>,
    /// 快速查找: mangled_name -> StaticLocalInfo
    pub by_mangled: HashMap<crate::symbol::Sym, StaticLocalInfo>,
    /// 源码名 -> mangled 名 (每函数一个条目, 有序, 后注册的优先)
    rename_map: HashMap<crate::symbol::Sym, Vec<(String, String)>>,
    /// 需要运行时初始化的 static local: func_name -> [source_name]
    /// 由后端注册阶段回填.
    runtime_init: HashMap<crate::symbol::Sym, Vec<String>>,
}

impl StaticLocalMap {
    /// 在 rename_map 里查源码名对应的 mangled 名 (从后向前, 内层作用域优先).
    ///
    /// 把查找逻辑收敛成只借用 `rename_map` 一个字段的辅助函数: 这样调用方
    /// 可以在持有返回借用的同时可变借用 `by_mangled` 等其它字段 (不相交
    /// 字段), 无需先把键复制一份 String.
    fn lookup_mangled<'m>(
        rename_map: &'m HashMap<crate::symbol::Sym, Vec<(String, String)>>,
        func_name: &str,
        source_name: &str,
    ) -> Option<&'m str> {
        rename_map.get(func_name).and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|(src, _)| src == source_name)
                .map(|(_, mangled)| mangled.as_str())
        })
    }

    /// 查询变量的 mangled 名 (从后向前扫描, 内层作用域优先).
    /// 如果 name 不是 static local, 返回 None.
    ///
    /// **位置无关**: 同名多份时返回「最后声明」的那一份。这只适合
    /// 「本函数里该名字唯一」或「函数级预分析」的场合; 有位置信息的
    /// 发射点请用 [`Self::resolve_at`]。
    pub fn resolve(&self, func_name: &str, source_name: &str) -> Option<&str> {
        Self::lookup_mangled(&self.rename_map, func_name, source_name)
    }

    /// 按**声明位置**查 static local: 源码名 + 标识符的行列。
    ///
    /// 这是唯一能区分「同一函数里多个同名 static」的查法。
    /// 按**声明位置**定位这一次 static 声明 —— 但位置只能缩小候选，**名字必须同时相等**。
    ///
    /// 为什么必须比名字：展开器（`opt.rs::function_inline`）复制函数体时保留原 `Span`，
    /// 而合成标识符（`ssa/structure.rs` 给 switch 跳表造的 `__swt_n*` 用的是该 switch 的
    /// span）会在同一个函数里出现「不同名、同位置」的两份声明。只按位置查会把后一份
    /// 绑到前一份的 mangled 名上 ⇒ 第二个 switch 拿第一张表的基址派发 ⇒ 跳进错的臂体
    /// （实测：一个 `while(1)` 永不退出；SQLite 里就是 `sqlite3VdbeDelete` 倒着走 `Op`
    /// 数组的那个循环，`-O2`/`-O3` 的 `walfault.test` 因此跑不完）。
    /// 名字与位置都相等才是「这一次声明」；同名同位置的多份是今天的歧义形状（与修前一致，
    /// 取首份），本函数不假装能分辨它 —— 那种情形由 `count_by_name` 在另一侧把关。
    pub fn resolve_at(
        &self,
        func_name: &str,
        source_name: &str,
        line: u32,
        col: u32,
    ) -> Option<&StaticLocalInfo> {
        self.by_function.get(func_name).and_then(|v| {
            v.iter()
                .find(|i| i.source_name == source_name && i.span_line == line && i.span_col == col)
        })
    }

    /// 本函数里该源码名有几份 static 声明。
    pub fn count_by_name(&self, func_name: &str, source_name: &str) -> usize {
        self.func_static_locals(func_name)
            .iter()
            .filter(|i| i.source_name == source_name)
            .count()
    }

    /// 判断某源码名在某函数中是否是 static local.
    pub fn is_static_local(&self, func_name: &str, source_name: &str) -> bool {
        self.resolve(func_name, source_name).is_some()
    }

    /// 判断某 static local 是否需要运行时初始化.
    pub fn needs_runtime_init(&self, func_name: &str, source_name: &str) -> bool {
        self.runtime_init
            .get(func_name)
            .is_some_and(|names| names.iter().any(|n| n == source_name))
    }

    /// SSA 非结构化通道 linear rebuild 会重写 label 名；把重建后体里同名 static local
    /// 的初始化式换进来，后端预注册才能拿到 `&&label.*` 并重定位到真实 label。
    pub fn replace_static_init_from_body(&mut self, func_name: &str, body: &Block) {
        fn visit(items: &[BlockItem], map: &mut StaticLocalMap, func_name: &str) {
            for item in items {
                match item {
                    BlockItem::Decl(Decl::Var(v)) if v.is_static => {
                        let Some(old) = map
                            .rename_map
                            .get(func_name)
                            .and_then(|entries| {
                                entries
                                    .iter()
                                    .rev()
                                    .find(|(src, _)| src == v.name.name.as_str())
                            })
                            .and_then(|(_, mangled)| map.by_mangled.get_mut(mangled.as_str()))
                        else {
                            continue;
                        };
                        old.init = v.init.clone();
                    },
                    BlockItem::Stmt(s) => visit_stmt(s, map, func_name),
                    _ => {},
                }
            }
        }
        fn visit_stmt(s: &Stmt, map: &mut StaticLocalMap, func_name: &str) {
            match s {
                Stmt::Block { b, .. } => visit(&b.items, map, func_name),
                Stmt::Label { stmt, .. } => visit_stmt(stmt, map, func_name),
                Stmt::If { then_, else_, .. } => {
                    visit_stmt(then_, map, func_name);
                    if let Some(e) = else_ {
                        visit_stmt(e, map, func_name);
                    }
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                    visit_stmt(body, map, func_name)
                },
                Stmt::Switch { cases, prelude, .. } => {
                    visit(prelude, map, func_name);
                    for c in cases {
                        visit(&c.body.items, map, func_name);
                    }
                },
                Stmt::Expr {
                    e: Expr::StmtExpr { block, .. },
                    ..
                } => {
                    visit(&block.items, map, func_name);
                },
                _ => {},
            }
        }
        visit(&body.items, self, func_name);
    }

    /// 获取某函数的所有 static local 信息.
    pub fn func_static_locals(&self, func_name: &str) -> &[StaticLocalInfo] {
        self.by_function
            .get(func_name)
            .map_or(&[], |v| v.as_slice())
    }

    /// 标记某 static local 需要运行时初始化 (由后端注册阶段调用).
    pub fn mark_runtime_init(&mut self, func_name: &str, source_name: &str) {
        // 更新 StaticLocalInfo: `lookup_mangled` 只借用 rename_map, 与下面对
        // by_mangled 的可变借用不相交, 故直接拿 &str 当键, 不必 to_string().
        // (非 static local 时查不到 mangled 名, 自然跳过回填.)
        if let Some(mangled) = Self::lookup_mangled(&self.rename_map, func_name, source_name) {
            if let Some(info) = self.by_mangled.get_mut(mangled) {
                info.needs_runtime_init = true;
            }
        }
        // 更新 runtime_init 索引
        self.runtime_init
            .entry(crate::symbol::Sym::intern(func_name))
            .or_default()
            .push(source_name.to_string());
    }

    /// 迭代所有 static local (跨函数).
    ///
    /// **必须排序**: `by_function` 是 `HashMap`，`values()` 的迭代序逐进程随机
    /// (SipHash 密钥每进程重随)，而本函数的输出序直接决定：
    ///   1. static local 在 `.data` / `.bss` / `.rodata` 内的布局偏移
    ///      (x86_64 经 `pre_register_static_locals`，其余 arch 经 `ir.rs` 的 globals 降低)
    ///   2. `.symtab` / `.strtab` 条目序
    ///
    /// —— 不排序则同一输入两次编译产出不同字节，不可复现构建。
    /// 按 `order`(源码出现序) 排，而不是按名字字典序，是为了与 mangled 名前缀
    /// `.Lsl<N>` 的语义一致、便于比对与调试。
    pub fn iter_all(&self) -> impl Iterator<Item = &StaticLocalInfo> {
        let mut all: Vec<&StaticLocalInfo> =
            self.by_function.values().flat_map(|v| v.iter()).collect();
        all.sort_by_key(|i| i.order);
        all.into_iter()
    }
}

/// 分析 pass 入口: 扫描 Program 中所有函数, 收集 static local 信息.
///
/// 遍历顺序与后端 compile_exec/compile_rel 处理全局变量的顺序一致:
/// 先处理文件级全局变量 (由后端完成), 再调用此函数分析函数内 static local.
/// 分析结果传递给后端, 后端据此预注册 static local 到 data/bss 段.
pub fn analyze_static_locals(prog: &Program) -> StaticLocalMap {
    let mut map = StaticLocalMap::default();
    let mut counter: u32 = 0;

    for decl in &prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &f.body {
                collect_from_block(&mut map, &f.name.name, &body.items, &mut counter);
            }
        }
    }
    map
}

/// 把当前 AST 里 static local 的初始化式同步进已建好的表。
///
/// SSA 非结构化通道重建会重写 label 名（`L0` → `label.L0`），而
/// `analyze_static_locals` 在优化前跑，表里的 `&&label` 仍是旧名：数据节
/// 的重定位于是落到不存在的 `.Ll_<func>_.L0`。这里按源码名把重建后的
/// 初始化式换回去；函数体没变时逐字相同，产物零变化。
pub fn refresh_static_inits(map: &mut StaticLocalMap, prog: &Program) {
    fn body_has_rebuilt_label(items: &[BlockItem]) -> bool {
        fn expr_has(e: &Expr) -> bool {
            match e {
                Expr::LabelAddr { label, .. } => label.name.starts_with("label."),
                Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                    inits.iter().any(|i| match i {
                        InitItem::Expr(e) => expr_has(e),
                        InitItem::Designated { value, .. } => expr_has(value),
                    })
                },
                _ => false,
            }
        }
        items.iter().any(|i| match i {
            BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(expr_has),
            BlockItem::Stmt(Stmt::Block { b, .. }) => body_has_rebuilt_label(&b.items),
            BlockItem::Stmt(Stmt::Label { stmt, .. }) => {
                if let Stmt::Block { b, .. } = stmt.as_ref() {
                    body_has_rebuilt_label(&b.items)
                } else {
                    false
                }
            },
            _ => false,
        })
    }

    for decl in &prog.decls {
        if let Decl::Func(f) = decl {
            if let Some(body) = &f.body {
                // 只有 NUA 重建重写过 label 的函数才需要刷新初始化式；其余函数
                // 原封不动地复制一遍会改动 data 段布局（实测 sqlite3.o 关臂不等价）。
                if body_has_rebuilt_label(&body.items) {
                    map.replace_static_init_from_body(&f.name.name, body);
                }
            }
        }
    }
}

/// 递归扫描块中的声明和语句, 收集 static local.
fn collect_from_block(
    map: &mut StaticLocalMap,
    func_name: &str,
    items: &[BlockItem],
    counter: &mut u32,
) {
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.is_static {
                    // 命名形：`.Lsl<N>_<func>_<name>`（全下划线，点号一律换成
                    // `_`）。旧形是 `.Lsl<N>.<func>.<name>`，后果不是可读性而是
                    // **objtool 误判**：elf.c:577 把任何名字含 `.cold` 的符号当成
                    // 冷子函数，再用 `.cold` 前缀找父函数；`coldboot_seq` 里的
                    // `static ... _entry` 于是变成 `.Lsl0.coldboot_seq._entry`，
                    // objtool 去找 `.Lsl0` 这个函数，报
                    //   `.Lsl0.coldboot_seq._entry(): can't find parent function`
                    // （drivers/staging/greybus/arche-apb-ctrl.c，实测 --orc 阶段失败）。
                    // `<N>` 全 TU 递增，唯一性不依赖分隔符。
                    let clean = |s: &str| s.replace('.', "_");
                    let mangled =
                        format!(".Lsl{}_{}_{}", *counter, clean(func_name), clean(&v.name.name));
                    let order = *counter;
                    *counter += 1;
                    let sz = v.ty.size().max(1);
                    let align = v.alignment.unwrap_or(v.ty.align()).max(1);
                    // needs_runtime_init 由后端注册阶段根据实际初始化结果回填,
                    // 分析 pass 保守设为 false (假设可以静态初始化).
                    let info = StaticLocalInfo {
                        source_name: v.name.name.to_string(),
                        mangled_name: mangled.clone(),
                        ty: v.ty.clone(),
                        init: v.init.clone(),
                        alignment: align,
                        size: sz,
                        owner_func: func_name.to_string(),
                        span_line: v.name.span.line,
                        span_col: v.name.span.col,
                        order,
                        needs_runtime_init: false,
                        is_thread_local: v.is_thread_local,
                        quals: v.quals,
                    };
                    map.by_function
                        .entry(crate::symbol::Sym::intern(func_name))
                        .or_default()
                        .push(info.clone());
                    map.by_mangled
                        .insert(crate::symbol::Sym::intern(&mangled), info);
                    map.rename_map
                        .entry(crate::symbol::Sym::intern(func_name))
                        .or_default()
                        .push((v.name.name.to_string(), mangled));
                }
                // 初始化式里也可能藏语句表达式 (`static int x = ({ … });`),
                // 静态与非静态都要下探 —— 后者里声明的 static 同样是本函数的
                // static local。
                if let Some(init) = &v.init {
                    collect_from_expr(map, func_name, init, counter);
                }
            },
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(s) => collect_from_stmt(map, func_name, s, counter),
        }
    }
}

/// 扫描表达式里出现的语句表达式, 把其中的块当作普通块继续收集。
///
/// 为什么必须走这一层: `PATTERNS()` 那类宏（内核 `scripts/mod/modpost.c`）把
/// `static const char *const patterns[] = {__VA_ARGS__, NULL}` 放在 `({ … })` 里,
/// 靠 `match()` 逐项比对到哨兵为止。分析 pass 若只走语句树, 这些 `static` 就
/// 登记不上, 发射端把它们当自动变量处理（`Expr::StmtExpr` 分支的
/// `is_static_local` 判断因此恒假）⇒ 数组内容串味、`-O2` 下越界读崩溃
/// （实测: dcc 编出的 `scripts/mod/modpost` 在 `fnmatch()` 里读 `0xffffffffffffffff`）。
fn collect_from_expr(map: &mut StaticLocalMap, func_name: &str, e: &Expr, counter: &mut u32) {
    // 先收项列表再递归: 回调期间不能再可变借用 map。
    let mut nested: Vec<&[BlockItem]> = Vec::new();
    crate::opt::visit_expr_stmtexprs(e, &mut |items| nested.push(items));
    for items in nested {
        collect_from_block(map, func_name, items, counter);
    }
}

/// 递归扫描语句, 收集 static local.
fn collect_from_stmt(map: &mut StaticLocalMap, func_name: &str, s: &Stmt, counter: &mut u32) {
    match s {
        Stmt::Return { val: Some(e), .. } => collect_from_expr(map, func_name, e, counter),
        Stmt::Return { val: None, .. } => {},
        Stmt::Expr { e, .. } => collect_from_expr(map, func_name, e, counter),
        Stmt::Block { b, .. } => collect_from_block(map, func_name, &b.items, counter),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_from_expr(map, func_name, cond, counter);
            collect_from_stmt(map, func_name, then_, counter);
            if let Some(e) = else_ {
                collect_from_stmt(map, func_name, e, counter);
            }
        },
        Stmt::While { cond, body, .. } => {
            collect_from_expr(map, func_name, cond, counter);
            collect_from_stmt(map, func_name, body, counter);
        },
        Stmt::Do { body, cond, .. } => {
            collect_from_stmt(map, func_name, body, counter);
            collect_from_expr(map, func_name, cond, counter);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(init_stmt) = init {
                collect_from_stmt(map, func_name, init_stmt, counter);
            }
            if let Some(e) = cond {
                collect_from_expr(map, func_name, e, counter);
            }
            if let Some(e) = step {
                collect_from_expr(map, func_name, e, counter);
            }
            collect_from_stmt(map, func_name, body, counter);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_from_expr(map, func_name, expr, counter);
            collect_from_block(map, func_name, prelude, counter);
            for case in cases {
                collect_from_block(map, func_name, &case.body.items, counter);
            }
        },
        Stmt::Label { stmt, .. } => collect_from_stmt(map, func_name, stmt, counter),
        Stmt::GotoIndirect { expr, .. } => collect_from_expr(map, func_name, expr, counter),
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                collect_from_expr(map, func_name, e, counter);
            }
        },
        Stmt::Invoke { call, .. } => collect_from_stmt(map, func_name, call, counter),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_from_expr(map, func_name, object, counter);
            collect_from_expr(map, func_name, selector, counter);
        },
        _ => {},
    }
}
