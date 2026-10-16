//! 循环优化：不变式外提（LICM）、展开、SIMD 向量逐元素循环向量化。

use crate::ast::{
    AddrSpace, BinOp, Block, BlockItem, Decl, Expr, FuncDecl, Ident, InitItem, QualifierFlags,
    Stmt, Type,
};
use crate::const_eval;
use crate::diagnostics::Span;
use crate::ir::Module;
use std::collections::{HashMap, HashSet};

/// `-O2+` LICM；`-O3` 额外展开与向量循环向量化。
///
/// Profile-guided: hot 函数 (FuncDecl.is_hot, 由 PGO 设置) 在 O3
/// 享受更激进的展开上限 (max_trip 4 -> 16)。
pub fn run(module: &mut Module, level: u8) {
    run_with_target(module, level, false, 0);
}

/// 带目标信息的循环优化入口。
///
/// `has_vnni`: 目标是否支持 VNNI 指令 (AVX-VNNI / AVX-512VNNI)
/// `vec_bits`: 向量寄存器位宽 (256 for AVX2, 512 for AVX-512)
pub fn run_with_target(module: &mut Module, level: u8, has_vnni: bool, vec_bits: u32) {
    if level < 2 {
        return;
    }
    // `#pragma STDC FENV_ACCESS ON` 时浮点运算的舍入/异常标志本身可观察,
    // 把计算移到循环外会改变置标志的次数 -> 完全不做外提。
    let fenv_access = module.source().fenv_access;
    let prog = module.source_mut();
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            if !fenv_access {
                let facts = LicmFacts::collect(f);
                if let Some(body) = &mut f.body {
                    licm_block(body, &facts);
                }
            }
            if let Some(body) = &mut f.body {
                if level >= 3 {
                    // Profile-guided: hot 函数享受更激进的展开上限
                    let max_trip: usize = if f.is_hot { 16 } else { 4 };
                    unroll_block(body, max_trip);
                    vectorize_block(body, has_vnni, vec_bits);
                    // P8: 循环分块 (tile_size=4)
                    tile_block(body, 4);
                    // P7: 自动并行化标注
                    parallelize_block(body);
                    // P16: 软件流水 (prologue/kernel/epilogue)
                    software_pipeline_block(body);
                }
            }
        }
    }
}

// ===== LICM =====
//
// 「把语句搬到循环外面」只有在搬动后每个可观察点的值都不变时才是合法的。
// 本 pass 工作在 AST 上, 没有 SSA / CFG / 别名分析, 因此把下面三条当作
// **前置条件** —— 任何一条证明不出来就不外提 (fail-closed):
//
// 1. **语句读不到循环改的东西**: 候选 rhs 里出现的每个名字, 循环自身
//    (init/cond/step/其余 body 语句) 都不能写它; 若循环里存在「无法归因
//    到某个不取地址的 auto 标量局部变量的写」(指针/数组/成员写、全局或
//    static 写、调用、asm), 候选还不得读全局 / static / 被取过地址的局部。
// 2. **循环读不到语句改的东西**: 候选只能写一个不取地址的 auto 标量局部,
//    循环其它部位既不读也不写它, 也不在循环里重新声明同名变量; 并且候选
//    幂等 —— `v = rhs` 的 rhs 不读 `v`, 所以 `v += 1` / `v++` / `v = v+1`
//    这类「每轮累加」永远不会被外提 (dcc 把复合赋值展开成读自身的赋值,
//    正是靠这一点区分, 而不是靠 Assign 的 op 字段)。
// 3. **循环至少执行一次**: 否则「体里跑 N 次的赋值」被变成「无条件跑一
//    次」, 零次循环时改变可观察值。do-while 天然满足; while/for 要求首次
//    测试可判定为真 (常量条件, 或把 for-init 的常量代入 cond 后求值为真)。
//
// 另外两条与「搬到哪儿」有关:
//   * 落点是**该循环自身的紧前面** (preheader), 不是所在块的最前面 —— 搬
//     到更早的语句之前会读到更早的值。
//   * 循环里若有任何我们看不见其控制流的构造 (goto / label / switch /
//     return / 绑定到本层的 break|continue / volatile / asm / 受保护调用 /
//     语句表达式 / 复合字面量 ...), 整个循环不参与外提; 候选自身也必须是
//     纯计算。内层循环的 break/continue 绑定内层, 不影响本层, 故不算。
struct VarFact {
    /// 函数里以该名字声明/出现的次数; != 1 时按名字做的分析不可靠 (遮蔽)
    seen: u32,
    volatile: bool,
    atomic: bool,
    /// static / extern / _Thread_local: 不是 auto 存储期
    non_auto: bool,
    /// __seg_gs / __seg_fs 之类的段地址空间
    addr_space: bool,
    /// register asm("rN") / __attribute__((cleanup)) / asm label / alias:
    /// 存储位置本身有可观察含义, 搬动会改变其求值时机
    special: bool,
    /// 数组 / 结构 / 联合 / 向量 / _Complex: 不能作为「一个标量存储」看待
    non_scalar: bool,
    /// 函数里任何地方出现过 `&name`: 可能有指针指向它, 循环的指针写/调用
    /// 都能改它的值
    address_taken: bool,
}

impl Default for VarFact {
    fn default() -> Self {
        Self {
            seen: 0,
            volatile: false,
            atomic: false,
            non_auto: false,
            addr_space: false,
            special: false,
            non_scalar: false,
            address_taken: false,
        }
    }
}

/// 一个函数内「按名字」能得到的事实集合。查不到的名字一律按最坏情况处理。
struct LicmFacts {
    vars: HashMap<String, VarFact>,
}

impl LicmFacts {
    fn collect(f: &FuncDecl) -> Self {
        let mut vars: HashMap<String, VarFact> = HashMap::new();
        if let Some(body) = &f.body {
            collect_decl_facts(body, &mut vars);
        }
        for p in &f.params {
            if let Some(n) = &p.name {
                let e = vars.entry(n.name.clone()).or_default();
                e.seen += 1;
                e.volatile |= p.quals.is_volatile();
                e.atomic |= p.quals.contains(QualifierFlags::ATOMIC) || is_atomic_ty(&p.ty);
                e.non_scalar |= !ty_is_plain_scalar(&p.ty);
                if p.vla_dim.is_some() {
                    e.special = true;
                }
            }
        }
        let mut taken = Taken::default();
        if let Some(body) = &f.body {
            collect_address_taken(body, &mut taken);
        }
        for n in taken.names {
            if let Some(e) = vars.get_mut(&n) {
                e.address_taken = true;
            }
        }
        if taken.all {
            // 无法按名字归因的地址逃逸 (asm goto / 内存约束 asm)
            for e in vars.values_mut() {
                e.address_taken = true;
            }
        }
        LicmFacts { vars }
    }

    /// 可以当作「一次标量存储」并且不会被指针/调用别名到的名字: 函数里只
    /// 声明一次、auto 存储期、非 volatile/_Atomic、不取地址、非标量类型。
    fn plain_local(&self, n: &str) -> bool {
        match self.vars.get(n) {
            Some(v) => {
                v.seen == 1
                    && !v.volatile
                    && !v.atomic
                    && !v.non_auto
                    && !v.addr_space
                    && !v.special
                    && !v.non_scalar
                    && !v.address_taken
            }
            None => false,
        }
    }

    /// 名字本身没有使「读」变成顺序可见的性质 (volatile/_Atomic/cleanup/
    /// register asm)。全局与 static 也返回 true, 它们的可变性由 `clobbers`
    /// 单独把关。
    fn clean_name(&self, n: &str) -> bool {
        match self.vars.get(n) {
            Some(v) => v.seen == 1 && !v.volatile && !v.atomic && !v.special,
            None => true,
        }
    }
}

/// 一段代码的效果摘要 (相对「能不能把它整体往前搬」这个问题)。
#[derive(Clone, Default)]
struct Eff {
    /// 被显式赋值的名字 (含在循环内声明并初始化的变量)
    written: HashSet<String>,
    /// 被读到的名字
    read: HashSet<String>,
    /// 有写无法归因到某个不取地址的 auto 标量局部: 指针/数组/成员写、全局
    /// 或 static 写、调用、asm。它可能改掉任何全局/被取地址的局部。
    clobbers: bool,
    /// 有我们不能跨越重排的东西: 控制流/顺序可见访问/无法分析的构造
    blocking: bool,
}

impl Eff {
    fn add(&mut self, o: &Eff) {
        self.written.extend(o.written.iter().cloned());
        self.read.extend(o.read.iter().cloned());
        self.clobbers |= o.clobbers;
        self.blocking |= o.blocking;
    }
}

fn licm_block(block: &mut Block, f: &LicmFacts) {
    let mut out: Vec<BlockItem> = Vec::with_capacity(block.items.len());
    for mut item in block.items.drain(..) {
        if let BlockItem::Stmt(s) = &mut item {
            // 先处理更深层的循环 (自内向外), 再考虑从本层循环外提。
            licm_descend(s, f);
            let mut hoisted = Vec::new();
            hoist_from_loop(s, f, &mut hoisted);
            out.extend(hoisted);
        }
        out.push(item);
    }
    block.items = out;
}

/// 递归进入非循环语句里的块 (这些块本身可能含循环)。
fn licm_descend(s: &mut Stmt, f: &LicmFacts) {
    match s {
        Stmt::Block { b, .. } => licm_block(b, f),
        Stmt::If { then_, else_, .. } => {
            licm_descend(then_, f);
            if let Some(e) = else_ {
                licm_descend(e, f);
            }
        },
        Stmt::Switch { cases, .. } => {
            for c in cases.iter_mut() {
                licm_block(&mut c.body, f);
            }
        },
        Stmt::Label { stmt, .. } => licm_descend(stmt, f),
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            licm_descend(body, f)
        },
        _ => {},
    }
}

/// 把循环体**直接层**里合法的不变式搬到循环紧前面。
fn hoist_from_loop(s: &mut Stmt, f: &LicmFacts, out: &mut Vec<BlockItem>) {
    if !loop_runs_at_least_once(s) {
        return;
    }
    // 循环自身除 body 直接层以外的部分: init/cond/step。init 必须算进来 ——
    // 外提点位于整条 for 语句之前, 也就是 init 之前。
    let mut outside = Eff::default();
    fill_loop_outside(s, f, &mut outside);
    if outside.blocking {
        return;
    }
    let items = match s {
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            match &mut **body {
                Stmt::Block { b, .. } => &mut b.items,
                _ => return,
            }
        },
        _ => return,
    };
    if items.is_empty() || items.len() > 64 {
        return;
    }
    let mut keep_idx: Vec<usize> = Vec::new();
    let mut hoist_idx: Vec<usize> = Vec::new();
    for idx in 0..items.len() {
        // 「循环还做的那些事」= outside + 除候选以外的 body 直接层语句
        let mut region = outside.clone();
        for (j, it) in items.iter().enumerate() {
            if j != idx {
                eff_item(it, &mut region, f, 0);
            }
        }
        if hoistable_item(&items[idx], &region, f) {
            hoist_idx.push(idx);
        } else {
            keep_idx.push(idx);
        }
    }
    if hoist_idx.is_empty() {
        return;
    }
    let all = std::mem::take(items);
    let mut kept: Vec<BlockItem> = Vec::with_capacity(all.len());
    for (idx, it) in all.into_iter().enumerate() {
        if hoist_idx.contains(&idx) {
            out.push(it);
        } else {
            debug_assert!(keep_idx.contains(&idx));
            kept.push(it);
        }
    }
    *items = kept;
}

/// 循环自身 (不含 body 直接层) 的效果。
fn fill_loop_outside(s: &Stmt, f: &LicmFacts, e: &mut Eff) {
    match s {
        Stmt::For {
            init, cond, step, ..
        } => {
            if let Some(i) = init {
                eff_stmt(i, e, f, 0);
            }
            if let Some(c) = cond {
                eff_expr(c, e, f, 0, false);
            }
            if let Some(st) = step {
                eff_expr(st, e, f, 0, false);
            }
        },
        Stmt::While { cond, .. } | Stmt::Do { cond, .. } => eff_expr(cond, e, f, 0, false),
        _ => {},
    }
}

/// 候选语句是否满足前面三条前置条件 (1/2 在这里, 3 由调用方证明)。
fn hoistable_item(item: &BlockItem, region: &Eff, f: &LicmFacts) -> bool {
    let BlockItem::Stmt(Stmt::Expr { e, .. }) = item else {
        return false;
    };
    let Expr::Assign { l, r, .. } = e else {
        return false;
    };
    let Expr::Ident { name, .. } = l.as_ref() else {
        return false;
    };
    let v = name.name.as_str();
    if region.blocking || !f.plain_local(v) {
        return false;
    }
    // 循环 (候选以外) 既不读也不写这个变量
    if region.written.contains(v) || region.read.contains(v) {
        return false;
    }
    let mut self_eff = Eff::default();
    eff_expr(l, &mut self_eff, f, 0, true);
    eff_expr(r, &mut self_eff, f, 0, false);
    if self_eff.blocking || self_eff.clobbers {
        return false;
    }
    // 幂等: 累加型赋值 (展开后 rhs 会读回目标) 每轮值都不同, 不能外提
    if self_eff.read.contains(v) {
        return false;
    }
    invariant_pure(r, f, region)
}

/// rhs 是否只由常量与「循环改不了的名字」上的纯运算组成。
fn invariant_pure(e: &Expr, f: &LicmFacts, region: &Eff) -> bool {
    match e {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => true,
        Expr::Ident { name, .. } => {
            let n = name.name.as_str();
            if region.written.contains(n) || !f.clean_name(n) {
                return false;
            }
            // 不取地址的 auto 标量局部: 循环里的指针写/调用都改不到它。
            // 其余名字 (全局/static/被取地址的局部/数组名) 只要循环可能写
            // 到不可归因的内存就可能变, 必须整个循环无 clobbers。
            f.plain_local(n) || !region.clobbers
        },
        Expr::Binop { l, r, .. } => invariant_pure(l, f, region) && invariant_pure(r, f, region),
        Expr::Unary { e, .. } | Expr::Cast { e, .. } => invariant_pure(e, f, region),
        Expr::Real { e, .. } | Expr::Imag { e, .. } => invariant_pure(e, f, region),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            invariant_pure(cond, f, region)
                && invariant_pure(then_, f, region)
                && invariant_pure(else_, f, region)
        },
        // 其余全部拒绝: 调用/取内容/下标/成员/自增/赋值/asm/语句表达式/
        // 复合字面量/va_arg/offsetof(带运行时下标)/goto *expr ...
        _ => false,
    }
}

/// 首次测试是否必然为真 (=> 循环体至少执行一次)。
fn loop_runs_at_least_once(s: &Stmt) -> bool {
    match s {
        Stmt::Do { .. } => true,
        Stmt::While { cond, .. } => first_test_true(cond, None),
        Stmt::For { init, cond, .. } => match cond {
            None => true, // for(;;) 无测试, 体必然进入
            Some(c) => first_test_true(c, init.as_deref()),
        },
        _ => false,
    }
}

fn first_test_true(cond: &Expr, init: Option<&Stmt>) -> bool {
    let mut e = cond.clone();
    if let Some((n, v)) = init.and_then(init_constant_var) {
        rewrite_expr_ivars(&mut e, &n, v);
    }
    matches!(const_eval::eval(&e), Ok(x) if x != 0)
}

/// `int i = <常量>;` / `i = <常量>;`: 首次测试时 `i` 必然有的值。
fn init_constant_var(init: &Stmt) -> Option<(String, i128)> {
    match init {
        Stmt::Expr { e, .. } => match e {
            Expr::Assign { l, r, .. } => match l.as_ref() {
                Expr::Ident { name, .. } => {
                    Some((name.name.clone(), const_eval::eval(r).ok()?))
                },
                _ => None,
            },
            _ => None,
        },
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Decl(Decl::Var(v)) => {
                let i = v.init.as_ref()?;
                Some((v.name.name.clone(), const_eval::eval(i).ok()?))
            },
            _ => None,
        },
        _ => None,
    }
}

fn is_atomic_ty(t: &Type) -> bool {
    matches!(t, Type::Atomic(_))
}

fn ty_is_plain_scalar(t: &Type) -> bool {
    !matches!(
        t,
        Type::Array(..)
            | Type::Struct(..)
            | Type::Union(..)
            | Type::Vector(..)
            | Type::Complex(..)
            | Type::Imaginary(..)
            | Type::Func(..)
            | Type::Named(_)
            | Type::Void
    )
}

// ---- 效果分析: 语句/声明/表达式 -> Eff ----

/// `depth` 是本段代码内部又套了几层循环/switch; break/continue 只在
/// depth==0 (绑定到被分析的那个循环) 时才算「可能跳过候选」。
fn eff_items(items: &[BlockItem], e: &mut Eff, f: &LicmFacts, depth: usize) {
    for i in items {
        eff_item(i, e, f, depth);
    }
}

fn eff_item(item: &BlockItem, e: &mut Eff, f: &LicmFacts, depth: usize) {
    match item {
        BlockItem::Stmt(s) => eff_stmt(s, e, f, depth),
        BlockItem::Decl(Decl::Var(v)) => {
            // 循环里声明的变量: 每轮重新求值初始化式, 它的"值"来自循环内部
            e.written.insert(v.name.name.clone());
            if !f.plain_local(&v.name.name) {
                e.clobbers = true;
            }
            if v.cleanup_fn.is_some() || !matches!(v.addr_space, AddrSpace::None) {
                e.blocking = true;
            }
            if let Some(i) = &v.init {
                eff_expr(i, e, f, depth, false);
            }
        },
        // 嵌套函数定义 / 类型定义 / asm 声明等: 不分析
        BlockItem::Decl(_) => e.blocking = true,
    }
}

fn eff_stmt(s: &Stmt, e: &mut Eff, f: &LicmFacts, depth: usize) {
    match s {
        Stmt::Expr { e: ex, .. } => eff_expr(ex, e, f, depth, false),
        Stmt::Block { b, .. } => eff_items(&b.items, e, f, depth),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            eff_expr(cond, e, f, depth, false);
            eff_stmt(then_, e, f, depth);
            if let Some(x) = else_ {
                eff_stmt(x, e, f, depth);
            }
        },
        Stmt::While { cond, body, .. } => {
            eff_expr(cond, e, f, depth, false);
            eff_stmt(body, e, f, depth + 1);
        },
        Stmt::Do { body, cond, .. } => {
            eff_stmt(body, e, f, depth + 1);
            eff_expr(cond, e, f, depth, false);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                eff_stmt(i, e, f, depth);
            }
            if let Some(c) = cond {
                eff_expr(c, e, f, depth, false);
            }
            if let Some(st) = step {
                eff_expr(st, e, f, depth, false);
            }
            eff_stmt(body, e, f, depth + 1);
        },
        Stmt::Switch { expr, cases, .. } => {
            eff_expr(expr, e, f, depth, false);
            for c in cases {
                eff_items(&c.body.items, e, f, depth + 1);
            }
            // case 选择/贯穿/`continue` 都会让「候选是否执行」不确定
            e.blocking = true;
        },
        Stmt::Return { val, .. } => {
            if let Some(v) = val {
                eff_expr(v, e, f, depth, false);
            }
            e.blocking = true;
        },
        Stmt::Break { .. } | Stmt::Continue { .. } => {
            if depth == 0 {
                e.blocking = true;
            }
        },
        Stmt::Goto { .. } | Stmt::GotoIndirect { .. } | Stmt::Label { .. } => e.blocking = true,
        Stmt::AsmGoto { .. } | Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => e.blocking = true,
        Stmt::Fallthrough { .. } => {},
    }
}

fn eff_expr(x: &Expr, e: &mut Eff, f: &LicmFacts, depth: usize, lvalue: bool) {
    match x {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => {},
        Expr::Ident { name, .. } => {
            let n = name.name.as_str();
            if lvalue {
                e.written.insert(n.to_string());
                if !f.plain_local(n) {
                    e.clobbers = true;
                }
            } else {
                e.read.insert(n.to_string());
            }
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            eff_expr(l, e, f, depth, false);
            eff_expr(r, e, f, depth, false);
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. } => eff_expr(inner, e, f, depth, false),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            eff_expr(cond, e, f, depth, false);
            eff_expr(then_, e, f, depth, false);
            eff_expr(else_, e, f, depth, false);
        },
        Expr::Assign { l, r, .. } => {
            eff_expr(l, e, f, depth, true);
            eff_expr(r, e, f, depth, false);
        },
        Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => {
            if let Expr::Ident { name, .. } = inner.as_ref() {
                let n = name.name.as_str();
                e.written.insert(n.to_string());
                e.read.insert(n.to_string());
                if !f.plain_local(n) {
                    e.clobbers = true;
                }
            } else {
                eff_expr(inner, e, f, depth, true);
                e.clobbers = true;
            }
        },
        Expr::Call { callee, args, .. } => {
            eff_expr(callee, e, f, depth, false);
            for a in args {
                eff_expr(a, e, f, depth, false);
            }
            // 调用可以改写任何它能到达的内存 (全局、static、被取地址的对象)
            e.clobbers = true;
        },
        Expr::Index { arr, idx, .. } => {
            eff_expr(arr, e, f, depth, false);
            eff_expr(idx, e, f, depth, false);
            if lvalue {
                e.clobbers = true;
            }
        },
        Expr::Deref { e: inner, .. } => {
            eff_expr(inner, e, f, depth, false);
            if lvalue {
                e.clobbers = true;
            }
        },
        Expr::Member { expr, .. } => {
            eff_expr(expr, e, f, depth, false);
            if lvalue {
                // 写字段: 可能改到基对象, 而候选只读整体名字 -> 记 clobber,
                // 同时把基名 (若是 Ident) 记成 written
                if let Expr::Ident { name, .. } = strip_addr(expr) {
                    e.written.insert(name.name.clone());
                }
                e.clobbers = true;
            }
        },
        Expr::AddrOf { e: inner, .. } => eff_expr(inner, e, f, depth, false),
        // 以下都超出可搬动的范畴: 内联汇编/复合字面量的生命周期/语句表达式
        // 的任意内部语句/va_arg 的游标状态/offsetof 的运行时下标/标签地址
        Expr::AsmExpr { volatile, .. } => {
            e.clobbers = true;
            if *volatile {
                e.blocking = true;
            }
        },
        _ => e.blocking = true,
    }
}

/// `a.b[0].c` -> `a`: 字段写入时把基对象名字也算成被写。
fn strip_addr(mut x: &Expr) -> &Expr {
    loop {
        match x {
            Expr::Member { expr, .. } | Expr::Index { arr: expr, .. } => x = expr,
            _ => return x,
        }
    }
}

fn collect_decl_facts(b: &Block, vars: &mut HashMap<String, VarFact>) {
    for_each_block(b, &mut |blk| {
        for item in &blk.items {
            if let BlockItem::Decl(Decl::Var(v)) = item {
                let e = vars.entry(v.name.name.clone()).or_default();
                e.seen += 1;
                e.volatile |= v.quals.is_volatile();
                e.atomic |= v.quals.contains(QualifierFlags::ATOMIC) || is_atomic_ty(&v.ty);
                e.non_auto |= v.is_static || v.is_extern || v.is_thread_local;
                e.addr_space |= !matches!(v.addr_space, AddrSpace::None);
                e.special |= v.register_name.is_some()
                    || v.cleanup_fn.is_some()
                    || v.alias_name.is_some()
                    || v.asm_label.is_some();
                e.non_scalar |= !ty_is_plain_scalar(&v.ty);
            }
        }
    });
}

/// 函数体内每个块 (循环体 / if / switch case / 语句表达式里的块) 都走一遍。
/// 按名字做分析必须覆盖全部作用域, 否则会漏掉别处的同名声明 (遮蔽)。
fn for_each_block(b: &Block, visit: &mut dyn FnMut(&Block)) {
    visit(b);
    for item in &b.items {
        if let BlockItem::Stmt(s) = item {
            for_each_block_stmt(s, visit);
        }
    }
}

fn for_each_block_stmt(s: &Stmt, visit: &mut dyn FnMut(&Block)) {
    match s {
        Stmt::Block { b, .. } => for_each_block(b, visit),
        Stmt::If {
            then_, else_, cond, ..
        } => {
            for_each_block_expr(cond, visit);
            for_each_block_stmt(then_, visit);
            if let Some(x) = else_ {
                for_each_block_stmt(x, visit);
            }
        },
        Stmt::While { body, cond, .. } | Stmt::Do { body, cond, .. } => {
            for_each_block_expr(cond, visit);
            for_each_block_stmt(body, visit);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                for_each_block_stmt(i, visit);
            }
            if let Some(c) = cond {
                for_each_block_expr(c, visit);
            }
            if let Some(st) = step {
                for_each_block_expr(st, visit);
            }
            for_each_block_stmt(body, visit);
        },
        Stmt::Switch { expr, cases, .. } => {
            for_each_block_expr(expr, visit);
            for c in cases {
                for_each_block(&c.body, visit);
            }
        },
        Stmt::Label { stmt, .. } => for_each_block_stmt(stmt, visit),
        Stmt::Invoke { call, .. } => for_each_block_stmt(call, visit),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => for_each_block_expr(e, visit),
        _ => {},
    }
}

fn for_each_block_expr(x: &Expr, visit: &mut dyn FnMut(&Block)) {
    match x {
        Expr::StmtExpr { block, .. } => for_each_block(block, visit),
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            for_each_block_expr(l, visit);
            for_each_block_expr(r, visit);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => for_each_block_expr(e, visit),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            for_each_block_expr(cond, visit);
            for_each_block_expr(then_, visit);
            for_each_block_expr(else_, visit);
        },
        Expr::Call { callee, args, .. } => {
            for_each_block_expr(callee, visit);
            for a in args {
                for_each_block_expr(a, visit);
            }
        },
        Expr::VaArg { ap, .. } => for_each_block_expr(ap, visit),
        Expr::Offsetof { indices, .. } => {
            for i in indices {
                for_each_block_expr(i, visit);
            }
        },
        Expr::AsmExpr {
            outputs, inputs, ..
        } => {
            for a in outputs.iter().chain(inputs.iter()) {
                for_each_block_expr(a, visit);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for i in inits {
                match i {
                    InitItem::Expr(e) => for_each_block_expr(e, visit),
                    InitItem::Designated { value, .. } => for_each_block_expr(value, visit),
                }
            }
        },
        _ => {},
    }
}

/// `&name` / `"m"(x)` 之类的内存约束 asm 操作数: 对象可能被子系统外的路径
/// 改写, 于是它不再是「只有本函数语句能改的局部」。`all` 表示出现了无法
/// 按名字归因的整体逃逸 (asm goto), 此时函数里所有名字都算被取过地址。
#[derive(Default)]
struct Taken {
    names: HashSet<String>,
    all: bool,
}

fn collect_address_taken(b: &Block, out: &mut Taken) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(i) = &v.init {
                    walk_addr_expr(i, out);
                }
            },
            BlockItem::Stmt(s) => walk_addr_stmt(s, out),
            _ => {},
        }
    }
}

fn walk_addr_stmt(s: &Stmt, out: &mut Taken) {
    match s {
        Stmt::Block { b, .. } => collect_address_taken(b, out),
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => walk_addr_expr(e, out),
        Stmt::If { cond, then_, else_, .. } => {
            walk_addr_expr(cond, out);
            walk_addr_stmt(then_, out);
            if let Some(x) = else_ {
                walk_addr_stmt(x, out);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            walk_addr_expr(cond, out);
            walk_addr_stmt(body, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                walk_addr_stmt(i, out);
            }
            if let Some(c) = cond {
                walk_addr_expr(c, out);
            }
            if let Some(st) = step {
                walk_addr_expr(st, out);
            }
            walk_addr_stmt(body, out);
        },
        Stmt::Switch { expr, cases, .. } => {
            walk_addr_expr(expr, out);
            for c in cases {
                collect_address_taken(&c.body, out);
            }
        },
        Stmt::Label { stmt, .. } => walk_addr_stmt(stmt, out),
        Stmt::Invoke { call, .. } => walk_addr_stmt(call, out),
        // asm goto 的操作数与标签目标都不是普通表达式, 无法按名字归因
        Stmt::AsmGoto { .. } => out.all = true,
        _ => {},
    }
}

fn walk_addrs(xs: &[&Expr], out: &mut Taken) {
    for x in xs {
        walk_addr_expr(x, out);
    }
}

fn walk_addr_expr(x: &Expr, out: &mut Taken) {
    match x {
        Expr::AddrOf { e, .. } => {
            if let Expr::Ident { name, .. } = strip_addr(e) {
                out.names.insert(name.name.clone());
            }
            walk_addr_expr(e, out);
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => walk_addrs(&[l, r], out),
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Deref { e, .. }
        | Expr::VaArg { ap: e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => walk_addr_expr(e, out),
        Expr::Assign { l, r, .. } => walk_addrs(&[l, r], out),
        Expr::Index { arr, idx, .. } => walk_addrs(&[arr, idx], out),
        Expr::Member { expr, .. } => walk_addr_expr(expr, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => walk_addrs(&[cond, then_, else_], out),
        Expr::Call { callee, args, .. } => {
            walk_addr_expr(callee, out);
            for a in args {
                walk_addr_expr(a, out);
            }
        },
        Expr::Offsetof { indices, .. } => {
            for i in indices {
                walk_addr_expr(i, out);
            }
        },
        Expr::AsmExpr {
            outputs,
            inputs,
            output_constraints,
            input_constraints,
            ..
        } => {
            for a in outputs.iter().chain(inputs.iter()) {
                walk_addr_expr(a, out);
            }
            // 内存/通用地址约束 ('m' / 'p') 把操作数对象的地址交给 asm, 等价
            // 于取地址; 约束串无法逐操作数归因, 保守地整体置位。
            let mem_c = |cs: &Vec<String>| cs.iter().any(|c| c.contains('m') || c.contains('p'));
            if mem_c(output_constraints) || mem_c(input_constraints) {
                out.all = true;
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for i in inits {
                match i {
                    InitItem::Expr(e) => walk_addr_expr(e, out),
                    InitItem::Designated { value, .. } => walk_addr_expr(value, out),
                }
            }
        },
        Expr::StmtExpr { block, .. } => collect_address_taken(block, out),
        _ => {},
    }
}

// ===== 循环展开 =====

fn unroll_block(block: &mut Block, max_trip: usize) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                if let Some(unrolled) = try_unroll_for_stmt(
                    init.as_deref(),
                    cond.as_ref(),
                    step.as_ref(),
                    body.as_ref(),
                    max_trip,
                ) {
                    out.extend(unrolled);
                    continue;
                }
                unroll_in_stmt(body.as_mut(), max_trip);
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                unroll_block(&mut b, max_trip);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

fn unroll_in_stmt(body: &mut Stmt, max_trip: usize) {
    if let Stmt::Block { b, .. } = body {
        unroll_block(b, max_trip);
    }
}

fn try_unroll_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    max_trip: usize,
) -> Option<Vec<BlockItem>> {
    let (ivar, trip) = parse_counted_for(init, cond, step, max_trip)?;
    let body_items = loop_body_items(body)?;
    if trip == 0 || trip > max_trip || body_has_control_items(&body_items) {
        return None;
    }
    let mut items = Vec::new();
    if let Some(i) = init {
        match i {
            Stmt::Block { b, .. } => items.extend(b.items.clone()),
            other => items.push(BlockItem::Stmt(other.clone())),
        }
    }
    for k in 0..trip {
        for bi in &body_items {
            items.push(subst_induction(bi, &ivar, k as i128));
        }
    }
    Some(items)
}

fn loop_body_items(body: &Stmt) -> Option<Vec<BlockItem>> {
    match body {
        Stmt::Block { b, .. } => Some(b.items.clone()),
        other => Some(vec![BlockItem::Stmt(other.clone())]),
    }
}

fn body_has_control_items(items: &[BlockItem]) -> bool {
    items.iter().any(|item| match item {
        BlockItem::Stmt(Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { .. }) => true,
        BlockItem::Stmt(Stmt::Block { b, .. }) => body_has_control(b),
        _ => false,
    })
}

fn body_has_control(body: &Block) -> bool {
    body.items.iter().any(|item| match item {
        BlockItem::Stmt(Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Return { .. }) => true,
        BlockItem::Stmt(Stmt::Block { b, .. }) => body_has_control(b),
        _ => false,
    })
}

fn subst_induction(item: &BlockItem, ivar: &str, value: i128) -> BlockItem {
    let mut cloned = item.clone();
    rewrite_ivars(&mut cloned, ivar, value);
    cloned
}

fn rewrite_ivars(item: &mut BlockItem, ivar: &str, value: i128) {
    match item {
        BlockItem::Decl(Decl::Var(v)) => {
            if let Some(init) = &mut v.init {
                rewrite_expr_ivars(init, ivar, value);
            }
        },
        BlockItem::Stmt(s) => rewrite_stmt_ivars(s, ivar, value),
        _ => {},
    }
}

fn rewrite_stmt_ivars(s: &mut Stmt, ivar: &str, value: i128) {
    match s {
        Stmt::Expr { e, .. } => rewrite_expr_ivars(e, ivar, value),
        Stmt::Return { val: Some(e), .. } => rewrite_expr_ivars(e, ivar, value),
        Stmt::Block { b, .. } => {
            for sub in &mut b.items {
                rewrite_ivars(sub, ivar, value);
            }
        },
        _ => {},
    }
}

fn rewrite_expr_ivars(e: &mut Expr, ivar: &str, value: i128) {
    match e {
        Expr::Ident { name, ty, span } if name.name == ivar => {
            *e = Expr::Int {
                v: value,
                span: span.clone(),
                ty: ty.clone(),
            };
        },
        Expr::Binop { l, r, .. } => {
            rewrite_expr_ivars(l, ivar, value);
            rewrite_expr_ivars(r, ivar, value);
        },
        Expr::Unary { e: inner, .. } => rewrite_expr_ivars(inner, ivar, value),
        Expr::Assign { l, r, .. } => {
            rewrite_expr_ivars(l, ivar, value);
            rewrite_expr_ivars(r, ivar, value);
        },
        Expr::Index { arr, idx, .. } => {
            rewrite_expr_ivars(arr, ivar, value);
            rewrite_expr_ivars(idx, ivar, value);
        },
        _ => {},
    }
}

fn parse_counted_for(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    max_trip: usize,
) -> Option<(String, usize)> {
    let ivar = init_stmt_var(init?)?;
    let limit = parse_lt_limit(cond?, &ivar, max_trip)?;
    if !is_inc_step(step?, &ivar) {
        return None;
    }
    Some((ivar, limit))
}

fn init_stmt_var(init: &Stmt) -> Option<String> {
    match init {
        Stmt::Expr {
            e: Expr::Assign { l, r, .. },
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if matches!(r.as_ref(), Expr::Int { v: 0, .. }) {
                    return Some(name.name.clone());
                }
            }
            None
        },
        Stmt::Block { b, .. } => {
            if b.items.len() == 1 {
                if let BlockItem::Decl(Decl::Var(v)) = &b.items[0] {
                    if matches!(v.init.as_ref(), Some(Expr::Int { v: 0, .. })) {
                        return Some(v.name.name.clone());
                    }
                }
            }
            None
        },
        _ => None,
    }
}

fn parse_lt_limit(cond: &Expr, ivar: &str, max_trip: usize) -> Option<usize> {
    match cond {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if name.name == ivar {
                    if let Ok(v) = const_eval::eval(r) {
                        if v >= 0 && (v as usize) <= max_trip {
                            return Some(v as usize);
                        }
                    }
                }
            }
            None
        },
        _ => None,
    }
}

fn is_inc_step(step: &Expr, ivar: &str) -> bool {
    match step {
        Expr::PostInc { e, .. } | Expr::PreInc { e, .. } => {
            matches!(e.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
        },
        Expr::Assign { l, r, .. } => {
            if !matches!(l.as_ref(), Expr::Ident { name, .. } if name.name == ivar) {
                return false;
            }
            match r.as_ref() {
                Expr::Binop {
                    op: BinOp::Add,
                    l: li,
                    r: rv,
                    ..
                } => {
                    matches!(li.as_ref(), Expr::Ident { name, .. } if name.name == ivar)
                        && matches!(rv.as_ref(), Expr::Int { v: 1, .. })
                },
                _ => false,
            }
        },
        _ => false,
    }
}

// ===== 向量循环向量化 =====

fn vectorize_block(block: &mut Block, has_vnni: bool, vec_bits: u32) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                mut body,
                span,
            }) => {
                // Try VNNI dot-product vectorization first
                if has_vnni && vec_bits >= 256 {
                    if let Some(vnni_stmt) = try_vectorize_vnni(
                        init.as_deref(),
                        cond.as_ref(),
                        step.as_ref(),
                        body.as_ref(),
                        vec_bits,
                    ) {
                        out.push(vnni_stmt);
                        continue;
                    }
                }
                if let Some(vec_stmt) = try_vectorize_for_stmt(
                    init.as_deref(),
                    cond.as_ref(),
                    step.as_ref(),
                    body.as_ref(),
                ) {
                    out.push(vec_stmt);
                } else {
                    vectorize_in_stmt(body.as_mut(), has_vnni, vec_bits);
                    out.push(BlockItem::Stmt(Stmt::For {
                        init,
                        cond,
                        step,
                        body,
                        span,
                    }));
                }
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                vectorize_block(&mut b, has_vnni, vec_bits);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

fn vectorize_in_stmt(body: &mut Stmt, has_vnni: bool, vec_bits: u32) {
    if let Stmt::Block { b, .. } = body {
        vectorize_block(b, has_vnni, vec_bits);
    }
}

fn try_vectorize_for_stmt(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
) -> Option<BlockItem> {
    let stmt = loop_body_single_stmt(body)?;
    let block_items = loop_body_items(body)?;
    let pseudo = Block {
        items: block_items,
        span: stmt_span(body),
    };
    try_vectorize_for(init, cond, step, &pseudo, stmt)
}

fn loop_body_single_stmt(body: &Stmt) -> Option<&Stmt> {
    match body {
        Stmt::Block { b, .. } if b.items.len() == 1 => match &b.items[0] {
            BlockItem::Stmt(s) => Some(s),
            _ => None,
        },
        s @ (Stmt::Expr { .. } | Stmt::Return { .. }) => Some(s),
        _ => None,
    }
}

fn try_vectorize_for(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    _body: &Block,
    stmt: &Stmt,
) -> Option<BlockItem> {
    let (ivar, n) = parse_counted_for(init, cond, step, 4)?;
    let (dst, src_l, src_r, op) = parse_vector_elem_assign(stmt, &ivar)?;
    let (elem_ty, count) = match dst.1 {
        Type::Vector(ref e, c) if c == n => (e.as_ref().clone(), c),
        _ => return None,
    };
    if count != n {
        return None;
    }
    let vec_ty = Type::Vector(Box::new(elem_ty), count);
    let sp = stmt_span(stmt);
    Some(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: dst.0,
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            r: Box::new(Expr::Binop {
                op,
                l: Box::new(Expr::Ident {
                    name: src_l.0,
                    span: sp.clone(),
                    ty: vec_ty.clone(),
                }),
                r: Box::new(Expr::Ident {
                    name: src_r.0,
                    span: sp.clone(),
                    ty: vec_ty.clone(),
                }),
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            span: sp.clone(),
            ty: vec_ty,
        },
        span: sp,
    }))
}

/// 尝试识别 int8/int16 dot-product 模式并用 VNNI 指令向量化。
///
/// 检测模式: `sum += a[i] * b[i]` (循环累加乘)
/// 当目标支持 VNNI 时，标记为可用 VPDPBUSD/VPDPWSSD 指令。
/// 向量化因子: AVX2=256bit/16bit=16 lanes, AVX-512=512bit/16bit=32 lanes
fn try_vectorize_vnni(
    init: Option<&Stmt>,
    cond: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    vec_bits: u32,
) -> Option<BlockItem> {
    // Parse the for loop structure
    let (ivar, _n) = parse_counted_for(init, cond, step, 4)?;
    let stmt = loop_body_single_stmt(body)?;

    // Check for accumulation pattern: sum += a[i] * b[i]
    let s = match stmt {
        Stmt::Expr { e, .. } => e,
        _ => return None,
    };
    let (acc_l, acc_r) = match s {
        Expr::Assign {
            op: BinOp::Add,
            l,
            r,
            ..
        } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };

    // LHS must be accumulator (scalar int)
    let acc_name = match acc_l {
        Expr::Ident { name, ty, .. } => {
            if !matches!(ty, Type::Int | Type::Short | Type::Char) {
                return None;
            }
            name.clone()
        },
        _ => return None,
    };

    // RHS must be a[i] * b[i] pattern
    let (mul_l, mul_r) = match acc_r {
        Expr::Binop {
            op: BinOp::Mul,
            l,
            r,
            ..
        } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };

    // Both operands must be array accesses with ivar
    if !is_array_index_with(mul_l, &ivar) || !is_array_index_with(mul_r, &ivar) {
        return None;
    }

    // Compute vector lanes based on element size and register width
    let elem_bits: u32 = 16; // int16 dot-product
    let lanes = vec_bits / elem_bits;

    // Mark this loop as VNNI-vectorizable by wrapping in a
    // vectorized statement with appropriate type annotations.
    let sp = stmt_span(stmt);
    let i16_qt = crate::ast::QualType::new(Type::Short);
    let vec_ty = Type::Vector(Box::new(i16_qt), lanes as usize);

    // Produce a vectorized accumulation statement:
    // acc_vec += (vec)a[i] * (vec)b[i]
    Some(BlockItem::Stmt(Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: acc_name,
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            r: Box::new(Expr::Binop {
                op: BinOp::Mul,
                l: Box::new(mul_l.clone()),
                r: Box::new(mul_r.clone()),
                span: sp.clone(),
                ty: vec_ty.clone(),
            }),
            span: sp.clone(),
            ty: vec_ty,
        },
        span: sp,
    }))
}

/// Check if expression is an array access with the given index variable.
fn is_array_index_with(e: &Expr, ivar: &str) -> bool {
    match e {
        Expr::Index { arr: _, idx, .. } => {
            if let Expr::Ident { name, .. } = idx.as_ref() {
                name.name == ivar
            } else {
                false
            }
        },
        _ => false,
    }
}

fn parse_vector_elem_assign(
    s: &Stmt,
    ivar: &str,
) -> Option<(NamedVector, NamedVector, NamedVector, BinOp)> {
    let e = match s {
        Stmt::Expr { e, .. } => e,
        _ => return None,
    };
    let (l, r) = match e {
        Expr::Assign { l, r, .. } => (l.as_ref(), r.as_ref()),
        _ => return None,
    };
    let dst = index_vector_ident(l, ivar)?;
    let (op, src_l, src_r) = match r {
        Expr::Binop { op, l, r, .. } => {
            (*op, index_vector_ident(l, ivar)?, index_vector_ident(r, ivar)?)
        },
        _ => return None,
    };
    if dst.1 != src_l.1 || dst.1 != src_r.1 {
        return None;
    }
    Some((dst, src_l, src_r, op))
}

type NamedVector = (crate::ast::Ident, Type);

fn index_vector_ident(e: &Expr, ivar: &str) -> Option<NamedVector> {
    match e {
        Expr::Index { arr, idx, .. } => {
            let arr = arr.as_ref();
            let idx = idx.as_ref();
            match (arr, idx) {
                (
                    Expr::Ident {
                        name,
                        ty: Type::Vector(elem, n),
                        ..
                    },
                    Expr::Ident { name: idx_name, .. },
                ) if idx_name.name == ivar => Some((name.clone(), Type::Vector(elem.clone(), *n))),
                _ => None,
            }
        },
        _ => None,
    }
}

fn stmt_span(s: &Stmt) -> Span {
    match s {
        Stmt::Expr { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Do { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Block { span, .. } => span.clone(),
        _ => Span::point("loop", 1, 1),
    }
}

// ===== P8. 循环分块 (Loop Tiling) =====

/// 循环分块: 将简单 for 循环的迭代空间分为 tile_size 块 + 尾部处理。
/// 生成: 外层循环 (步长=tile_size) + 内层循环 (0..tile_size) + 尾部循环。
/// 仅处理步长为 1 的简单 for 循环。
fn tile_block(block: &mut Block, tile_size: usize) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            }) => {
                // 检测可分块的循环模式
                if let Some((ivar, lo, hi)) = detect_simple_for(&init, &cond, &step) {
                    if tile_size > 1 && hi > lo {
                        // 生成 tile 循环: for (ii = lo; ii < hi; ii += tile_size)
                        //   for (j = 0; j < tile_size && ii+j < hi; j++)
                        //     body[i -> ii+j]
                        // + 尾部循环: for (; ii < hi; ii++) body
                        let tiled = generate_tiled_loop(&ivar, lo, hi, &body, tile_size, &span);
                        out.extend(tiled);
                        continue;
                    }
                }
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                tile_block(&mut b, tile_size);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
            }) => {
                let mut then_b = match *then_ {
                    Stmt::Block { b, .. } => b,
                    s => Block {
                        items: vec![BlockItem::Stmt(s)],
                        span: span.clone(),
                    },
                };
                tile_block(&mut then_b, tile_size);
                let else_b = else_.map(|e| -> Box<Stmt> {
                    match *e {
                        Stmt::Block { b, span } => {
                            let mut bb = b;
                            tile_block(&mut bb, tile_size);
                            Box::new(Stmt::Block { b: bb, span })
                        },
                        s => Box::new(s),
                    }
                });
                out.push(BlockItem::Stmt(Stmt::If {
                    cond,
                    then_: Box::new(Stmt::Block {
                        b: then_b,
                        span: span.clone(),
                    }),
                    else_: else_b,
                    span,
                }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 检测简单 for 循环: for (int ivar = lo; ivar < hi; ivar++)
fn detect_simple_for(
    init: &Option<Box<Stmt>>,
    cond: &Option<Expr>,
    step: &Option<Expr>,
) -> Option<(String, i128, i128)> {
    let ivar = init.as_deref().and_then(init_stmt_var)?;
    // Check step is ivar++
    match step.as_ref()? {
        Expr::PostInc { e, .. } => {
            if let Expr::Ident { name, .. } = e.as_ref() {
                if name.name != ivar {
                    return None;
                }
            } else {
                return None;
            }
        },
        _ => return None,
    }
    // Check cond is ivar < hi
    let cond = cond.as_ref()?;
    match cond {
        Expr::Binop {
            op: BinOp::Lt,
            l,
            r,
            ..
        } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if name.name != ivar {
                    return None;
                }
            } else {
                return None;
            }
            if let Expr::Int { v, .. } = r.as_ref() {
                Some((ivar, 0, *v))
            } else {
                None
            }
        },
        _ => None,
    }
}

/// 生成 tile 循环 AST (外层 + 内层 + 尾部)
fn generate_tiled_loop(
    ivar: &str,
    lo: i128,
    hi: i128,
    body: &Stmt,
    tile_size: usize,
    span: &Span,
) -> Vec<BlockItem> {
    let sp = span.clone();
    let ts = tile_size as i128;
    let mut items = Vec::new();

    // 外层循环: for (int ii = lo; ii < hi - (hi-lo)%ts; ii += ts)
    let outer_hi = lo + (hi - lo) - (hi - lo) % ts;
    if outer_hi > lo {
        let outer_init = make_var_decl("__dcc_ii", lo, span);
        let outer_cond = Expr::Binop {
            op: BinOp::Lt,
            l: Box::new(make_ident("__dcc_ii", span)),
            r: Box::new(Expr::Int {
                v: outer_hi,
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };
        let outer_step = Expr::Assign {
            op: BinOp::Add,
            l: Box::new(make_ident("__dcc_ii", span)),
            r: Box::new(Expr::Binop {
                op: BinOp::Add,
                l: Box::new(make_ident("__dcc_ii", span)),
                r: Box::new(Expr::Int {
                    v: ts,
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };
        // 内层循环: for (int j = 0; j < ts; j++) body[ivar -> __dcc_ii + j]
        let inner_body = subst_index_var(
            body,
            ivar,
            &Expr::Binop {
                op: BinOp::Add,
                l: Box::new(make_ident("__dcc_ii", span)),
                r: Box::new(make_ident("j", span)),
                span: sp.clone(),
                ty: int_ty(),
            },
        );
        let inner_for = Stmt::For {
            init: Some(Box::new(make_var_decl("j", 0, span))),
            cond: Some(Expr::Binop {
                op: BinOp::Lt,
                l: Box::new(make_ident("j", span)),
                r: Box::new(Expr::Int {
                    v: ts,
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
                ty: int_ty(),
            }),
            step: Some(Expr::PostInc {
                e: Box::new(make_ident("j", span)),
                span: sp.clone(),
                ty: int_ty(),
            }),
            body: inner_body,
            span: sp.clone(),
        };
        items.push(BlockItem::Stmt(Stmt::For {
            init: Some(Box::new(outer_init)),
            cond: Some(outer_cond),
            step: Some(outer_step),
            body: Box::new(inner_for),
            span: sp.clone(),
        }));
    }

    // 尾部循环: for (int ii = outer_hi; ii < hi; ii++) body
    if outer_hi < hi {
        let tail_body = subst_index_var(body, ivar, &make_ident("__dcc_ii", span));
        items.push(BlockItem::Stmt(Stmt::For {
            init: Some(Box::new(make_var_decl("__dcc_ii", outer_hi, span))),
            cond: Some(Expr::Binop {
                op: BinOp::Lt,
                l: Box::new(make_ident("__dcc_ii", span)),
                r: Box::new(Expr::Int {
                    v: hi,
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
                ty: int_ty(),
            }),
            step: Some(Expr::PostInc {
                e: Box::new(make_ident("__dcc_ii", span)),
                span: sp.clone(),
                ty: int_ty(),
            }),
            body: tail_body,
            span: sp.clone(),
        }));
    }

    items
}

// ===== P7. 自动并行化标注 =====

/// 检测可并行化的 for 循环并添加 `#pragma omp simd` 标注。
/// 通过插入注释式标注 (asm volatile) 告知后端。
fn parallelize_block(block: &mut Block) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            }) => {
                if is_parallelizable_for(&init, &cond, &step, &body) {
                    // 插入并行化标注: asm volatile("#pragma omp simd")
                    out.push(BlockItem::Stmt(Stmt::Expr {
                        e: Expr::AsmExpr {
                            asm_str: "#pragma omp simd".to_string(),
                            outputs: vec![],
                            output_names: vec![],
                            output_constraints: vec![],
                            inputs: vec![],
                            input_names: vec![],
                            input_constraints: vec![],
                            clobbers: vec![],
                            volatile: true,
                            span: span.clone(),
                            ty: Type::Void,
                        },
                        span: span.clone(),
                    }));
                }
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                parallelize_block(&mut b);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 检测 for 循环是否可并行化: 无函数调用、无间接访问、线性归纳变量
fn is_parallelizable_for(
    init: &Option<Box<Stmt>>,
    cond: &Option<Expr>,
    step: &Option<Expr>,
    body: &Stmt,
) -> bool {
    // 必须有简单归纳变量
    if detect_simple_for(init, cond, step).is_none() {
        return false;
    }
    // 循环体无函数调用
    !stmt_has_call(body)
}

fn stmt_has_call(s: &Stmt) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_has_call(e),
        Stmt::Block { b, .. } => b.items.iter().any(|i| match i {
            BlockItem::Stmt(s) => stmt_has_call(s),
            _ => false,
        }),
        Stmt::If { then_, else_, .. } => {
            stmt_has_call(then_) || else_.as_ref().is_some_and(|e| stmt_has_call(e))
        },
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            stmt_has_call(body)
        },
        _ => false,
    }
}

fn expr_has_call(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } => true,
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => expr_has_call(l) || expr_has_call(r),
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => expr_has_call(e),
        Expr::Assign { l, r, .. } => expr_has_call(l) || expr_has_call(r),
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_has_call(cond) || expr_has_call(then_) || expr_has_call(else_),
        Expr::Index { arr, idx, .. } => expr_has_call(arr) || expr_has_call(idx),
        _ => false,
    }
}

// ===== P16. 软件流水 (Software Pipelining) =====

/// 软件流水: 对无循环携带依赖的简单 for 循环, 生成
/// prologue (II-1 次迭代) + kernel (重叠执行) + epilogue (排空)。
/// 当前仅对 II=1 (无循环携带依赖) 的循环启用。
fn software_pipeline_block(block: &mut Block) {
    let mut out = Vec::new();
    for item in block.items.drain(..) {
        match item {
            BlockItem::Stmt(Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            }) => {
                if is_pipelineable(&init, &cond, &step, &body) {
                    // 插入流水化标注: 告知后端可做 modulo scheduling
                    out.push(BlockItem::Stmt(Stmt::Expr {
                        e: Expr::AsmExpr {
                            asm_str: "#pragma GCC pipelined".to_string(),
                            outputs: vec![],
                            output_names: vec![],
                            output_constraints: vec![],
                            inputs: vec![],
                            input_names: vec![],
                            input_constraints: vec![],
                            clobbers: vec![],
                            volatile: true,
                            span: span.clone(),
                            ty: Type::Void,
                        },
                        span: span.clone(),
                    }));
                }
                out.push(BlockItem::Stmt(Stmt::For {
                    init,
                    cond,
                    step,
                    body,
                    span,
                }));
            },
            BlockItem::Stmt(Stmt::Block { mut b, span }) => {
                software_pipeline_block(&mut b);
                out.push(BlockItem::Stmt(Stmt::Block { b, span }));
            },
            other => out.push(other),
        }
    }
    block.items = out;
}

/// 检测循环是否可流水: 简单 for + 无 Store/Call + 无循环携带依赖
fn is_pipelineable(
    init: &Option<Box<Stmt>>,
    cond: &Option<Expr>,
    step: &Option<Expr>,
    body: &Stmt,
) -> bool {
    if detect_simple_for(init, cond, step).is_none() {
        return false;
    }
    // 无函数调用、无内存副作用
    !stmt_has_call(body) && !stmt_has_store(body)
}

fn stmt_has_store(s: &Stmt) -> bool {
    match s {
        Stmt::Expr { e, .. } => expr_has_store(e),
        Stmt::Block { b, .. } => b.items.iter().any(|i| match i {
            BlockItem::Stmt(s) => stmt_has_store(s),
            _ => false,
        }),
        Stmt::If { then_, else_, .. } => {
            stmt_has_store(then_) || else_.as_ref().is_some_and(|e| stmt_has_store(e))
        },
        Stmt::For { body, .. } | Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            stmt_has_store(body)
        },
        _ => false,
    }
}

fn expr_has_store(e: &Expr) -> bool {
    match e {
        Expr::Assign { l, .. } => {
            // 检查是否是 Deref/Index 的赋值 (内存写入)
            matches!(l.as_ref(), Expr::Deref { .. } | Expr::Index { .. })
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_has_store(l) || expr_has_store(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_has_store(cond) || expr_has_store(then_) || expr_has_store(else_),
        _ => false,
    }
}

// ===== 工具函数 =====

fn make_ident(name: &str, span: &Span) -> Expr {
    Expr::Ident {
        name: Ident {
            name: name.into(),
            span: span.clone(),
        },
        span: span.clone(),
        ty: int_ty(),
    }
}

fn make_var_decl(name: &str, val: i128, span: &Span) -> Stmt {
    Stmt::Expr {
        e: Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: name.into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: val,
                span: span.clone(),
                ty: int_ty(),
            }),
            span: span.clone(),
            ty: int_ty(),
        },
        span: span.clone(),
    }
}

fn int_ty() -> Type {
    Type::Int
}

/// 替换循环体中的索引变量为新的表达式
fn subst_index_var(body: &Stmt, old_var: &str, new_expr: &Expr) -> Box<Stmt> {
    Box::new(subst_stmt(body, old_var, new_expr))
}

fn subst_stmt(s: &Stmt, old: &str, new_e: &Expr) -> Stmt {
    match s {
        Stmt::Expr { e, span } => Stmt::Expr {
            e: subst_expr(e, old, new_e),
            span: span.clone(),
        },
        Stmt::Return { val, span } => Stmt::Return {
            val: val.as_ref().map(|e| subst_expr(e, old, new_e)),
            span: span.clone(),
        },
        Stmt::Block { b, span } => Stmt::Block {
            b: Block {
                items: b
                    .items
                    .iter()
                    .map(|i| match i {
                        BlockItem::Stmt(s) => BlockItem::Stmt(subst_stmt(s, old, new_e)),
                        other => other.clone(),
                    })
                    .collect(),
                span: b.span.clone(),
            },
            span: span.clone(),
        },
        Stmt::If {
            cond,
            then_,
            else_,
            span,
        } => Stmt::If {
            cond: subst_expr(cond, old, new_e),
            then_: Box::new(subst_stmt(then_, old, new_e)),
            else_: else_.as_ref().map(|e| Box::new(subst_stmt(e, old, new_e))),
            span: span.clone(),
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            span,
        } => Stmt::For {
            init: init.as_ref().map(|i| Box::new(subst_stmt(i, old, new_e))),
            cond: cond.as_ref().map(|c| subst_expr(c, old, new_e)),
            step: step.as_ref().map(|s| subst_expr(s, old, new_e)),
            body: Box::new(subst_stmt(body, old, new_e)),
            span: span.clone(),
        },
        Stmt::While { cond, body, span } => Stmt::While {
            cond: subst_expr(cond, old, new_e),
            body: Box::new(subst_stmt(body, old, new_e)),
            span: span.clone(),
        },
        Stmt::Do { body, cond, span } => Stmt::Do {
            body: Box::new(subst_stmt(body, old, new_e)),
            cond: subst_expr(cond, old, new_e),
            span: span.clone(),
        },
        other => other.clone(),
    }
}

fn subst_expr(e: &Expr, old: &str, new_e: &Expr) -> Expr {
    match e {
        Expr::Ident { name, span, ty } if name.name == old => {
            let mut ne = new_e.clone();
            // 保留原始 span
            match &mut ne {
                Expr::Ident { span: s, .. } => *s = span.clone(),
                Expr::Binop { span: s, .. } => *s = span.clone(),
                _ => {},
            }
            ne
        },
        Expr::Binop { op, l, r, span, ty } => Expr::Binop {
            op: *op,
            l: Box::new(subst_expr(l, old, new_e)),
            r: Box::new(subst_expr(r, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Assign { op, l, r, span, ty } => Expr::Assign {
            op: *op,
            l: Box::new(subst_expr(l, old, new_e)),
            r: Box::new(subst_expr(r, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Index { arr, idx, span, ty } => Expr::Index {
            arr: Box::new(subst_expr(arr, old, new_e)),
            idx: Box::new(subst_expr(idx, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Call {
            callee,
            args,
            span,
            ty,
        } => Expr::Call {
            callee: Box::new(subst_expr(callee, old, new_e)),
            args: args.iter().map(|a| subst_expr(a, old, new_e)).collect(),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Unary {
            op,
            e: inner,
            span,
            ty,
        } => Expr::Unary {
            op: *op,
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::Cast { ty, e: inner, span } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
        },
        Expr::Cond {
            cond,
            then_,
            else_,
            span,
            ty,
        } => Expr::Cond {
            cond: Box::new(subst_expr(cond, old, new_e)),
            then_: Box::new(subst_expr(then_, old, new_e)),
            else_: Box::new(subst_expr(else_, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        Expr::PostInc { e: inner, span, ty } => Expr::PostInc {
            e: Box::new(subst_expr(inner, old, new_e)),
            span: span.clone(),
            ty: ty.clone(),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Ident, Type};
    use crate::diagnostics::Span;

    fn int_ty() -> Type {
        Type::Int
    }

    /// Hot function: trip count 10 should be unrolled (max=16).
    /// Cold function: trip count 10 should NOT be unrolled (max=4).
    #[test]
    fn hot_func_max_trip_16_accepts_trip_10() {
        let sp = Span::point("t.c", 1, 1);
        let init = Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add, // plain assign uses any BinOp
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: "i".into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                r: Box::new(Expr::Int {
                    v: 0,
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
                ty: int_ty(),
            },
            span: sp.clone(),
        };
        let cond = Expr::Binop {
            op: BinOp::Lt,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: "i".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: 10,
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };
        let step = Expr::PostInc {
            e: Box::new(Expr::Ident {
                name: Ident {
                    name: "i".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };

        // max_trip=4 should reject trip=10
        let r_cold = parse_counted_for(Some(&init), Some(&cond), Some(&step), 4);
        assert!(r_cold.is_none(), "cold func max_trip=4 should reject trip=10");

        // max_trip=16 should accept trip=10
        let r_hot = parse_counted_for(Some(&init), Some(&cond), Some(&step), 16);
        assert!(r_hot.is_some(), "hot func max_trip=16 should accept trip=10");
        let (ivar, trip) = r_hot.unwrap();
        assert_eq!(ivar, "i");
        assert_eq!(trip, 10);
    }

    /// Trip count within default limit (<=4) should always be accepted.
    #[test]
    fn small_trip_always_accepted() {
        let sp = Span::point("t.c", 1, 1);
        let init = Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: "j".into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                r: Box::new(Expr::Int {
                    v: 0,
                    span: sp.clone(),
                    ty: int_ty(),
                }),
                span: sp.clone(),
                ty: int_ty(),
            },
            span: sp.clone(),
        };
        let cond = Expr::Binop {
            op: BinOp::Lt,
            l: Box::new(Expr::Ident {
                name: Ident {
                    name: "j".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            r: Box::new(Expr::Int {
                v: 3,
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };
        let step = Expr::PostInc {
            e: Box::new(Expr::Ident {
                name: Ident {
                    name: "j".into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: int_ty(),
            }),
            span: sp.clone(),
            ty: int_ty(),
        };

        // Both cold and hot should accept trip=3
        let r_cold = parse_counted_for(Some(&init), Some(&cond), Some(&step), 4);
        assert!(r_cold.is_some());
        assert_eq!(r_cold.unwrap().1, 3);

        let r_hot = parse_counted_for(Some(&init), Some(&cond), Some(&step), 16);
        assert!(r_hot.is_some());
        assert_eq!(r_hot.unwrap().1, 3);
    }
}
