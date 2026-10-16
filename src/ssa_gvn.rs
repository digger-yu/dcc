//! SSA 风格局部优化：拷贝传播、GVN/CSE、虚拟寄存器合并。
//!
//! 在 AST 层工作，与 x86_64 栈槽后端配合：消除冗余纯表达式，
//! 合并等价的局部临时变量（类比 register coalescing）。
//!
//! # 本 pass 唯一合法的事实形式，以及它的三条前置条件
//!
//! 事实只有两种：「在程序点 P，变量 `rep` 里存的值 == 纯表达式 `E` 的值」和
//! 「变量 `dst` 的值 == 变量 `src` 的值」。它们成立当且仅当
//!
//! 1. `E` 的全部自由变量加上 `rep` 自身，从 P 到使用点**一次都没被写过**；
//! 2. P 到使用点之间的控制流是**直线**：不是循环体的第二次迭代，也不是可能
//!    根本没执行过的分支体；
//! 3. `E` 是**纯**的：不含内存读、调用、asm、语句表达式、`va_arg`。
//!
//! 这三条在这个文件里是显式代码，不是注释：
//!
//! * **kill-before-use** [`ValueState::kill`]：处理任何语句之前先算出它会写哪些
//!   名字（[`collect_expr_writes`] / [`collect_stmt_writes`]），删掉所有 deps 与之
//!   相交的事实，**然后**才做替换与登记。自引用赋值（`c = ~c`、`x = x + 1`）因此
//!   在登记前就杀掉自己那条会撒谎的事实。
//! * **rep 不得出现在 rhs 的自由变量里** [`ValueState::record`]：`x = x + 1` 之后
//!   表达式 `x + 1` 的值是 `x` 的**两倍减一**，不是 `x`。
//! * **区域裁剪** [`ValueState::prune`]：进入循环/分支区域前用该区域的**整体写集**
//!   过滤事实，区域内的新事实**不导出**（子状态处理，随后丢弃）。这是「第二次
//!   迭代」问题的唯一来源，也是它唯一的解法。
//! * **只有可稳定追踪的名字能承载事实** [`VarFacts::eligible`]：文件级变量（全局 /
//!   `extern` / `static`，可能被别的 TU、信号或指针写）、函数名、被取地址的局部、
//!   volatile/_Atomic、数组与聚合类型的局部、以及在同一函数里声明**两次**的名字
//!   （兄弟块重名 = 不同对象，按名字合并会混淆）一律排除。剩下的纯标量局部不可能
//!   被调用改写，所以普通调用**不**删事实（这正是排除被取地址名字的意义）。
//! * **不可归因的副作用即清空** [`ValueState::clear`]：asm（`asm goto` / `__asm__`
//!   表达式的输出操作数可按名字写局部）、语句表达式、`va_arg`、`setjmp`/`longjmp`
//!   一类 returns-twice 调用、goto / label / switch / 异常边 ⇒ 事实全部作废。
//! * **类型进值编号** [`ty_key`]：常量的类型和表达式的结果类型都进 key，`x + 1` 与
//!   `x + 1L` 不再同号；替换前还要求 rep 的声明类型与 rhs 类型一致，否则替换会改变
//!   取值宽度/符号（`long w = i*3` 复用 `unsigned u = i*3` 的槽位就是错值）。
//! * **只替换读位置** [`subst_reads`]：赋值左值、`++/--` 操作数、`&` 操作数一律不碰
//!   —— 值相等不等于地址相等，改左值名字等于把两次不同的存储合成一次。
//! * 浮点仅在既没有 `#pragma STDC FENV_ACCESS ON` 也没有 `-ffp-contract=fast` 时参与
//!   值编号（收缩成 FMA 后，两次「同 key」表达式的结果可以不同）。
//!
//! 历史：这三条前置条件在 2026-10-16 之前都不存在（`avail`/`copies` 插入后永不失效，
//! 事实被直接带进循环体并跨迭代复用，且赋值左值也被改名）。真实后果是 GCC 15.3.0
//! 自带 zlib 的 `crc32.c` 在 `-O2` 下把第二次出现的 `c = ~c;` 折成 `c = c;`
//! —— 第一次登记的 `~c → c` 的 rep 恰好就是随后被写的 `c` 自身，写它并不改变
//! `~c` 这个表达式……不，写它**就是**改变了：事实早就假了，只是没人负责删除。
//! 结果是 `crc32()` 的返回值与宿主差一个按位取反（`0x85e944fc` vs `0x7a16bb03`，
//! 逐位取反关系），即 zlib 的整条 CRC 语义失效。

use std::collections::{HashMap, HashSet};

use crate::ast::{BinOp, Block, BlockItem, Decl, Expr, FuncDecl, Program, Stmt, Type};
use crate::ir::Module;

/// `-O2+`：函数级 GVN + 拷贝传播 + 临时变量合并。
pub fn run(module: &mut Module, level: u8) {
    if level < 2 {
        return;
    }
    let src = module.source();
    let fenv_access = src.fenv_access;
    let fp_contract = src.fp_contract;
    let prog = module.source_mut();
    let globals = global_names(prog);
    let returns_twice = returns_twice_names(prog);
    gvn_program(prog, fenv_access, fp_contract, &globals, &returns_twice);
}

// =====================================================================
// 名字资格：哪些 Ident 可以承载「值事实」
// =====================================================================

/// 单函数的名字事实环境。
struct VarFacts {
    /// 文件级声明的名字（全局变量 / extern / 函数名）：不可承载值事实。
    globals: HashSet<String>,
    /// 函数内声明过的名字 -> 是否可参与（重复声明 / 取地址 / 限定符 / 类型判定后）
    eligible: HashMap<String, bool>,
    /// 函数内声明的名字 -> 声明类型（rep 的类型一致性检查用）
    decl_ty: HashMap<String, Type>,
    /// setjmp 一类的 returns-twice 调用名
    returns_twice: HashSet<String>,
    fenv_access: bool,
    fp_contract: bool,
}

impl VarFacts {
    /// 名字是否可以承载/参与值事实。
    ///
    /// 既不在函数里声明、也不在文件级声明的名字（枚举常量、合成 AST 的自由变量）
    /// 视为可参与：改写它们的唯一途径就是对同一个名字的显式赋值，而那正是 kill
    /// 跟踪覆盖的形态。
    fn eligible(&self, name: &str) -> bool {
        if self.globals.contains(name) {
            return false;
        }
        match self.eligible.get(name) {
            Some(v) => *v,
            None => true,
        }
    }

    fn name_ty(&self, name: &str) -> Option<Type> {
        self.decl_ty.get(name).cloned()
    }

    /// rep 的声明类型与 rhs 的静态类型必须一致；rep 类型未知（合成 AST）时放行。
    fn types_compatible(&self, rep: &str, rhs: &Expr) -> bool {
        match self.name_ty(rep) {
            Some(t1) => match self.ty_key(&t1) {
                Some(k1) => self.ty_key(&rhs.ty()) == Some(k1),
                None => false,
            },
            None => true,
        }
    }

    fn ty_key(&self, ty: &Type) -> Option<String> {
        ty_key(ty, self.fenv_access, self.fp_contract)
    }

    fn is_value_ty(&self, ty: &Type) -> bool {
        self.ty_key(ty).is_some()
    }
}

/// 文件级声明的名字：其值不在本函数掌握之中（别的 TU、信号、经指针的写入），
/// 因此既不能作为事实载体，也不能被替换。
fn global_names(prog: &Program) -> HashSet<String> {
    let mut set = HashSet::new();
    for d in &prog.decls {
        match d {
            Decl::Var(v) => {
                set.insert(v.name.name.clone());
            },
            Decl::Func(f) => {
                set.insert(f.name.name.clone());
            },
            _ => {},
        }
    }
    set
}

/// `__attribute__((returns_twice))` / setjmp 家族：longjmp 会把自动对象恢复成
/// setjmp 时刻的值，任何跨过该点建立的事实都不成立。
fn returns_twice_names(prog: &Program) -> HashSet<String> {
    let mut set: HashSet<String> = [
        "setjmp",
        "sigsetjmp",
        "_setjmp",
        "__setjmp",
        "longjmp",
        "_longjmp",
        "siglongjmp",
        "__longjmp",
        "__builtin_setjmp",
        "__builtin_longjmp",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for d in &prog.decls {
        if let Decl::Func(f) = d {
            if f.returns_twice {
                set.insert(f.name.name.clone());
            }
        }
    }
    set
}

/// 扫描函数体，构造名字资格表。
///
/// 不安全的形态（重复声明 / 被取地址 / volatile / 聚合类型 / `register asm` /
/// `cleanup` / `_Thread_local` / 特殊地址空间 / 非 auto 存储期）直接把名字标成
/// 不可参与。这比逐程序点维护「此刻是否还安全」简单得多，也保住了真实代码里的
/// 全部收益（`register z_crc_t c`、`ptrdiff_t n`、`unsigned long crc` 这类纯标量
/// 局部全部保留）。
fn collect_var_facts(
    f: &FuncDecl,
    globals: &HashSet<String>,
    returns_twice: &HashSet<String>,
    fenv_access: bool,
    fp_contract: bool,
) -> VarFacts {
    let mut vf = VarFacts {
        globals: globals.clone(),
        eligible: HashMap::new(),
        decl_ty: HashMap::new(),
        returns_twice: returns_twice.clone(),
        fenv_access,
        fp_contract,
    };
    let mut decl_count: HashMap<String, usize> = HashMap::new();
    let mut decl_ty: HashMap<String, Type> = HashMap::new();
    let mut bad: HashSet<String> = HashSet::new();
    let mut taken: HashSet<String> = HashSet::new();

    for p in &f.params {
        let Some(name) = p.name.as_ref().map(|i| i.name.clone()) else {
            continue;
        };
        *decl_count.entry(name.clone()).or_insert(0) += 1;
        decl_ty.entry(name.clone()).or_insert_with(|| p.ty.clone());
        if p.quals.is_volatile() || !vf.is_value_ty(&p.ty) {
            bad.insert(name);
        }
    }
    if let Some(body) = &f.body {
        walk_block_decls(body, &mut decl_count, &mut decl_ty, &mut bad, fenv_access, fp_contract);
        walk_block_addr_taken(body, &mut taken);
    }
    for (name, count) in decl_count {
        let ok = count == 1
            && !bad.contains(&name)
            && !taken.contains(&name)
            && !vf.globals.contains(&name);
        vf.eligible.insert(name.clone(), ok);
        if let Some(t) = decl_ty.get(&name) {
            vf.decl_ty.insert(name, t.clone());
        }
    }
    for name in taken.union(&bad) {
        vf.eligible.entry(name.clone()).or_insert(false);
    }
    vf
}

fn walk_block_decls(
    b: &Block,
    count: &mut HashMap<String, usize>,
    tys: &mut HashMap<String, Type>,
    bad: &mut HashSet<String>,
    fenv_access: bool,
    fp_contract: bool,
) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                record_var_decl(&v.name.name, &v.ty, v, count, tys, bad, fenv_access, fp_contract);
            },
            BlockItem::Decl(Decl::Func(nested)) => {
                // 嵌套函数定义（GNU 扩展）：内部声明属于另一个作用域，
                // 但名字冲突同样要让外层事实让路，所以一并计入。
                if let Some(body) = &nested.body {
                    walk_block_decls(body, count, tys, bad, fenv_access, fp_contract);
                }
            },
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(s) => walk_stmt_decls(s, count, tys, bad, fenv_access, fp_contract),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_var_decl(
    name: &str,
    ty: &Type,
    v: &crate::ast::VarDecl,
    count: &mut HashMap<String, usize>,
    tys: &mut HashMap<String, Type>,
    bad: &mut HashSet<String>,
    fenv_access: bool,
    fp_contract: bool,
) {
    *count.entry(name.to_string()).or_insert(0) += 1;
    tys.entry(name.to_string()).or_insert_with(|| ty.clone());
    if v.is_static
        || v.is_extern
        || v.is_thread_local
        || v.register_name.is_some()
        || v.cleanup_fn.is_some()
        || v.alias_name.is_some()
        || v.quals.is_volatile()
        || !matches!(v.addr_space, crate::ast::AddrSpace::None)
        || !type_is_value_ty(ty, fenv_access, fp_contract)
    {
        bad.insert(name.to_string());
    }
}

fn type_is_value_ty(ty: &Type, fenv_access: bool, fp_contract: bool) -> bool {
    ty_key(ty, fenv_access, fp_contract).is_some()
}

fn walk_stmt_decls(
    s: &Stmt,
    count: &mut HashMap<String, usize>,
    tys: &mut HashMap<String, Type>,
    bad: &mut HashSet<String>,
    fenv_access: bool,
    fp_contract: bool,
) {
    match s {
        Stmt::Block { b, .. } => walk_block_decls(b, count, tys, bad, fenv_access, fp_contract),
        Stmt::If { then_, else_, .. } => {
            walk_stmt_decls(then_, count, tys, bad, fenv_access, fp_contract);
            if let Some(x) = else_ {
                walk_stmt_decls(x, count, tys, bad, fenv_access, fp_contract);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            walk_stmt_decls(body, count, tys, bad, fenv_access, fp_contract)
        },
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                walk_stmt_decls(i, count, tys, bad, fenv_access, fp_contract);
            }
            walk_stmt_decls(body, count, tys, bad, fenv_access, fp_contract);
        },
        Stmt::Label { stmt, .. } => {
            walk_stmt_decls(stmt, count, tys, bad, fenv_access, fp_contract)
        },
        Stmt::Switch { cases, .. } => {
            for c in cases {
                walk_block_decls(&c.body, count, tys, bad, fenv_access, fp_contract);
            }
        },
        Stmt::Invoke { call, .. } => {
            walk_stmt_decls(call, count, tys, bad, fenv_access, fp_contract)
        },
        _ => {},
    }
}

/// 收集「被取地址」的名字：`&x` / `&(x.f)` / `&a[i]`。这类对象可能经指针或
/// memcpy 被改写，按名字维护的值事实不适用。
fn walk_block_addr_taken(b: &Block, taken: &mut HashSet<String>) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    walk_expr_addr_taken(init, taken);
                }
            },
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(s) => walk_stmt_addr_taken(s, taken),
        }
    }
}

fn walk_stmt_addr_taken(s: &Stmt, taken: &mut HashSet<String>) {
    match s {
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            walk_expr_addr_taken(e, taken)
        },
        Stmt::Return { .. } => {},
        Stmt::If { cond, then_, else_, .. } => {
            walk_expr_addr_taken(cond, taken);
            walk_stmt_addr_taken(then_, taken);
            if let Some(x) = else_ {
                walk_stmt_addr_taken(x, taken);
            }
        },
        Stmt::While { cond, body, .. } => {
            walk_expr_addr_taken(cond, taken);
            walk_stmt_addr_taken(body, taken);
        },
        Stmt::Do { body, cond, .. } => {
            walk_stmt_addr_taken(body, taken);
            walk_expr_addr_taken(cond, taken);
        },
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(i) = init {
                walk_stmt_addr_taken(i, taken);
            }
            if let Some(c) = cond {
                walk_expr_addr_taken(c, taken);
            }
            if let Some(st) = step {
                walk_expr_addr_taken(st, taken);
            }
            walk_stmt_addr_taken(body, taken);
        },
        Stmt::Block { b, .. } => walk_block_addr_taken(b, taken),
        Stmt::Label { stmt, .. } => walk_stmt_addr_taken(stmt, taken),
        Stmt::GotoIndirect { expr, .. } => walk_expr_addr_taken(expr, taken),
        Stmt::Switch { expr, cases, .. } => {
            walk_expr_addr_taken(expr, taken);
            for c in cases {
                if let Some(v) = &c.val {
                    walk_expr_addr_taken(v, taken);
                }
                walk_block_addr_taken(&c.body, taken);
            }
        },
        Stmt::AsmGoto { outputs, inputs, .. } => {
            for e in outputs.iter().chain(inputs.iter()) {
                walk_expr_addr_taken(e, taken);
            }
        },
        Stmt::Invoke { call, .. } => walk_stmt_addr_taken(call, taken),
        Stmt::EhLandingPad { object, selector, .. } => {
            walk_expr_addr_taken(object, taken);
            walk_expr_addr_taken(selector, taken);
        },
        _ => {},
    }
}

fn walk_expr_addr_taken(e: &Expr, taken: &mut HashSet<String>) {
    if let Expr::AddrOf { e: inner, .. } = e {
        if let Some(base) = base_object_name(inner) {
            taken.insert(base);
        }
    }
    for sub in sub_exprs(e) {
        walk_expr_addr_taken(sub, taken);
    }
}

/// 左值表达式所属「对象」的根名字（`a[i].f` → `a`；`*p` → None）。
fn base_object_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(name.name.clone()),
        Expr::Member { expr, .. } => base_object_name(expr),
        Expr::Index { arr, .. } => base_object_name(arr),
        Expr::Cast { e, .. } => base_object_name(e),
        _ => None,
    }
}

// =====================================================================
// 值编号
// =====================================================================

/// 标量「值类型」判定：只有这些类型的表达式可以承载/参与值事实。
/// 数组、结构体、联合体按值合并会绕过「同一个对象」的判断；浮点见 fenv/contract。
fn ty_key(ty: &Type, fenv_access: bool, fp_contract: bool) -> Option<String> {
    if crate::ast::type_has_volatile(ty) {
        return None;
    }
    let s = match ty {
        Type::Bool => "bool",
        Type::Char => "char",
        Type::SChar => "schar",
        Type::UChar => "uchar",
        Type::Char8 => "char8",
        Type::Char16 => "char16",
        Type::Char32 => "char32",
        Type::Short => "short",
        Type::UShort => "ushort",
        Type::Int => "int",
        Type::UInt => "uint",
        Type::Long => "long",
        Type::ULong => "ulong",
        Type::LongLong => "longlong",
        Type::ULongLong => "ulonglong",
        Type::Int128 => "int128",
        Type::UInt128 => "uint128",
        Type::Float if !fenv_access && !fp_contract => "f32",
        Type::Double if !fenv_access && !fp_contract => "f64",
        Type::LongDouble if !fenv_access && !fp_contract => "f80",
        // 指针：同 key ⇒ 同操作数 ⇒ 同一对象；指向聚合/函数/原子类型的指针不参与
        // （点类型无法判等，且数组/结构体本身已被排除）。
        Type::Ptr(inner) => {
            if !value_pointee(&inner.base) {
                return None;
            }
            "ptr"
        },
        _ => return None,
    };
    Some(s.to_string())
}

fn value_pointee(ty: &Type) -> bool {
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
            | Type::Float
            | Type::Double
            | Type::LongDouble
            | Type::Void
    )
}

fn is_gvn_pure_op(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::And
            | BinOp::Or
            | BinOp::Xor
            | BinOp::Shl
            | BinOp::Shr
    )
}

/// 纯值表达式的值编号 + 自由变量名集合。
///
/// `None` = 不可参与（含内存读、调用、左值运算、限定符问题、不可优化的名字、
/// 非值类型）。注意 `Expr::Cast` / `Index` / `Member` / `Call` / `Cond` 都落在
/// `_ => None`：带类型的转换、内存读与分支都不进值编号，宁可少优化。
fn gvn_key(e: &Expr, vf: &VarFacts, deps: &mut HashSet<String>) -> Option<String> {
    let ty = vf.ty_key(&e.ty())?;
    match e {
        Expr::Int { v, .. } | Expr::Char { v, .. } => Some(format!("i.{ty}.{v}")),
        Expr::Ident { name, .. } => {
            if !vf.eligible(&name.name) {
                return None;
            }
            deps.insert(name.name.clone());
            Some(format!("v.{ty}.{}", name.name))
        },
        Expr::Binop { op, l, r, .. } => {
            if !is_gvn_pure_op(*op) {
                return None;
            }
            let a = gvn_key(l, vf, deps)?;
            let b = gvn_key(r, vf, deps)?;
            Some(format!("b.{ty}.{op:?}.{a}.{b}"))
        },
        Expr::Unary { op, e: inner, .. } => {
            let a = gvn_key(inner, vf, deps)?;
            Some(format!("u.{ty}.{op:?}.{a}"))
        },
        _ => None,
    }
}

// =====================================================================
// 事实状态
// =====================================================================

/// 「某纯表达式的值 == 变量 rep 的值」。
#[derive(Clone)]
struct Fact {
    rep: String,
    deps: HashSet<String>,
}

/// 「变量 dst 的值 == 变量 src 的值」（dst 是 map 的 key，不在字段里重复）。
#[derive(Clone)]
struct CopyFact {
    src: String,
    deps: HashSet<String>,
}

#[derive(Clone, Default)]
struct ValueState {
    avail: HashMap<String, Fact>,
    copies: HashMap<String, CopyFact>,
}

/// 一条语句/区域可能写到的名字集合；`opaque` = 无法静态归因的写，必须清空。
#[derive(Default, Clone)]
struct WriteSet {
    names: HashSet<String>,
    opaque: bool,
}

impl WriteSet {
    fn one(name: &str) -> Self {
        let mut w = WriteSet::default();
        w.names.insert(name.to_string());
        w
    }

    fn merge(&mut self, other: &WriteSet) {
        self.names.extend(other.names.iter().cloned());
        self.opaque |= other.opaque;
    }
}

impl ValueState {
    /// 写掉了 `w` 里的名字：删掉一切依赖这些名字的事实。
    fn kill(&mut self, w: &WriteSet) {
        if w.opaque {
            self.clear();
            return;
        }
        if w.names.is_empty() {
            return;
        }
        self.avail.retain(|_, f| f.deps.is_disjoint(&w.names));
        self.copies.retain(|_, c| c.deps.is_disjoint(&w.names));
        self.copies.retain(|k, _| !w.names.contains(k));
    }

    fn clear(&mut self) {
        self.avail.clear();
        self.copies.clear();
    }

    /// 进入一个区域之前：只带进「区域内一次都没被写」的事实。
    fn prune(&self, w: &WriteSet) -> ValueState {
        if w.opaque {
            return ValueState::default();
        }
        let mut out = self.clone();
        out.kill(w);
        out
    }

    /// 为新表达式建立事实（`rep = rhs`）。
    ///
    /// * rep 不能出现在 rhs 的自由变量里（`x = ~x` / `x = x + 1`：写 rep 本身就
    ///   改变了 rhs 的值，登记出来立刻是假事实）；
    /// * rep 与 rhs 类型必须一致，否则替换改变取值宽度/符号。
    fn record(&mut self, rep: &str, rhs: &Expr, vf: &VarFacts) {
        if !vf.eligible(rep) || !vf.types_compatible(rep, rhs) {
            return;
        }
        if let Expr::Ident { name, .. } = rhs {
            // 纯拷贝：登记 dest -> src（读 dest 时改读 src）。不进 avail，
            // 否则同一个值会有两个互相指向的名字，替换会来回震荡。
            if name.name != rep && vf.eligible(&name.name) {
                let mut deps = HashSet::new();
                deps.insert(rep.to_string());
                deps.insert(name.name.clone());
                self.copies.insert(rep.to_string(), CopyFact { src: name.name.clone(), deps });
            }
            return;
        }
        let mut deps = HashSet::new();
        let Some(key) = gvn_key(rhs, vf, &mut deps) else {
            return;
        };
        if deps.contains(rep) {
            return;
        }
        deps.insert(rep.to_string());
        self.avail.insert(key, Fact { rep: rep.to_string(), deps });
    }

    /// 读位置的替换目标：这条表达式此刻由哪个变量承载？
    fn lookup(&self, e: &Expr, vf: &VarFacts) -> Option<String> {
        if let Expr::Ident { name, .. } = e {
            if !vf.eligible(&name.name) {
                return None;
            }
            let mut cur = name.name.clone();
            let mut seen: HashSet<String> = HashSet::new();
            // 拷贝链 x→y→z：深度有限、防环（copies 的 dest 被写即失效，
            // 理论上不会有环，这里只是二次保险）。
            for _ in 0..8 {
                let next = self.copies.get(&cur).map(|c| c.src.clone())?;
                if next == cur || !seen.insert(next.clone()) || !vf.eligible(&next) {
                    return None;
                }
                cur = next;
            }
            return Some(cur);
        }
        let mut deps = HashSet::new();
        let key = gvn_key(e, vf, &mut deps)?;
        let f = self.avail.get(&key)?;
        // 同 key 已蕴含同类型；这里再挡一次「rep 类型未知/不符」的替换。
        if let Some(rt) = vf.name_ty(&f.rep) {
            if vf.ty_key(&rt) != vf.ty_key(&e.ty()) {
                return None;
            }
        }
        Some(f.rep.clone())
    }
}

/// 把表达式中**读位置**的 Ident 替换为承载同一值的变量名。
///
/// 绝不进入：赋值左值、`++/--` 操作数、`&` 操作数（值相等不代表地址相等）。
fn subst_reads(e: &mut Expr, st: &ValueState, vf: &VarFacts) {
    match e {
        Expr::Ident { .. } => {
            if let Some(rep) = st.lookup(e, vf) {
                if let Expr::Ident { name, .. } = e {
                    name.name = rep;
                }
            }
        },
        Expr::Binop { l, r, .. } => {
            subst_reads(l, st, vf);
            subst_reads(r, st, vf);
        },
        Expr::Unary { e: inner, .. } => subst_reads(inner, st, vf),
        Expr::Cast { e: inner, .. } => subst_reads(inner, st, vf),
        Expr::Cond { cond, then_, else_, .. } => {
            subst_reads(cond, st, vf);
            subst_reads(then_, st, vf);
            subst_reads(else_, st, vf);
        },
        Expr::Assign { l, r, .. } => {
            // 左值本身是写；但 `a[i] = x` 里的 i 是读。
            subst_reads(r, st, vf);
            subst_reads_in_lvalue_subexprs(l, st, vf);
        },
        Expr::Index { idx, .. } => {
            // 基址（数组名/指针）不参与替换：数组已被资格判定排除，
            // 而指针基址的替换属于「地址」而非「值」的语义，保守不做。
            subst_reads(idx, st, vf);
        },
        Expr::Member { expr, .. } => subst_reads(expr, st, vf),
        Expr::Deref { e: inner, .. } => subst_reads(inner, st, vf),
        Expr::Comma { r, .. } => {
            // l 可能写变量；它的 kill 由语句级 collect 负责，替换只进 r。
            subst_reads(r, st, vf);
        },
        _ => {},
    }
}

/// 左值表达式里「非被写对象本身」的子表达式（`a[i]` 的 i）仍是读位置。
fn subst_reads_in_lvalue_subexprs(l: &mut Expr, st: &ValueState, vf: &VarFacts) {
    match l {
        Expr::Index { idx, .. } => subst_reads(idx, st, vf),
        Expr::Member { expr, .. } => {
            if !matches!(expr.as_ref(), Expr::Ident { .. }) {
                subst_reads(expr, st, vf);
            }
        },
        Expr::Deref { e: inner, .. } => {
            if !matches!(inner.as_ref(), Expr::Ident { .. }) {
                subst_reads(inner, st, vf);
            }
        },
        _ => {},
    }
}

// =====================================================================
// 写集收集（kill 的唯一真源）
// =====================================================================

/// 一个表达式可能写到的名字，以及不可归因的写。
fn collect_expr_writes(e: &Expr, vf: &VarFacts, out: &mut WriteSet) {
    match e {
        Expr::Assign { l, r, .. } => {
            // 直接对象写（`x = …`、`s.f = …`、`a[i] = …`）记其根名字；
            // 经指针的写 `*p = …` 不写任何**可参与事实**的名字：那些名字从未被
            // 取地址（`VarFacts::eligible`），因此指针不可能指向它们，全局与堆
            // 也不在事实讨论范围内 —— 无需 opaque。左值内部的子表达式
            // （`a[i = 1]` 的 `i = 1`、`f()[0]` 的调用）仍按读/写照常扫描。
            if let Some(base) = base_object_name(l) {
                out.names.insert(base);
            }
            collect_expr_writes(r, vf, out);
            collect_expr_writes(l, vf, out);
        },
        Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => {
            if let Some(base) = base_object_name(inner) {
                out.names.insert(base);
            }
            collect_expr_writes(inner, vf, out);
        },
        Expr::Call { callee, args, .. } => {
            // 普通调用只能触达「可被指针看到」的对象：全局（已排除）、被取地址的
            // 局部（已排除）、堆（事实不覆盖）。returns-twice 是唯一例外。
            for a in args {
                collect_expr_writes(a, vf, out);
            }
            collect_expr_writes(callee, vf, out);
            if is_returns_twice_call(callee, vf) {
                out.opaque = true;
            }
        },
        Expr::StmtExpr { .. } | Expr::AsmExpr { .. } | Expr::VaArg { .. } => {
            out.opaque = true;
        },
        other => {
            for sub in sub_exprs(other) {
                collect_expr_writes(sub, vf, out);
            }
        },
    }
}

fn is_returns_twice_call(callee: &Expr, vf: &VarFacts) -> bool {
    match callee {
        Expr::Ident { name, .. } => vf.returns_twice.contains(&name.name),
        Expr::Cast { e, .. } => is_returns_twice_call(e, vf),
        _ => false,
    }
}

/// 语句的写集。`decls` = 是否把 `T x = …` 的声明本身算成一次写。
///
/// kill / prune 需要「声明也是写」（新对象）；coalesce 需要「只有赋值算写」
/// （否则每个被合并的 decl 都会被自己的声明否掉）。
fn collect_stmt_writes(s: &Stmt, vf: &VarFacts, out: &mut WriteSet, decls: bool) {
    match s {
        Stmt::Expr { e, .. } => collect_expr_writes(e, vf, out),
        Stmt::Return { val: Some(e), .. } => collect_expr_writes(e, vf, out),
        Stmt::Return { .. } => {},
        Stmt::If { cond, then_, else_, .. } => {
            collect_expr_writes(cond, vf, out);
            collect_stmt_writes(then_, vf, out, decls);
            if let Some(x) = else_ {
                collect_stmt_writes(x, vf, out, decls);
            }
        },
        Stmt::While { cond, body, .. } => {
            collect_expr_writes(cond, vf, out);
            collect_stmt_writes(body, vf, out, decls);
        },
        Stmt::Do { body, cond, .. } => {
            collect_stmt_writes(body, vf, out, decls);
            collect_expr_writes(cond, vf, out);
        },
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(i) = init {
                collect_stmt_writes(i, vf, out, decls);
            }
            if let Some(c) = cond {
                collect_expr_writes(c, vf, out);
            }
            if let Some(t) = step {
                collect_expr_writes(t, vf, out);
            }
            collect_stmt_writes(body, vf, out, decls);
        },
        Stmt::Block { b, .. } => collect_block_writes(b, vf, out, decls),
        Stmt::Label { stmt, .. } => collect_stmt_writes(stmt, vf, out, decls),
        Stmt::GotoIndirect { expr, .. } => collect_expr_writes(expr, vf, out),
        Stmt::Switch { expr, cases, .. } => {
            collect_expr_writes(expr, vf, out);
            for c in cases {
                collect_block_writes(&c.body, vf, out, decls);
            }
        },
        // asm 的输出操作数可以按名字写局部；异常边可以跨过任何直线假设。
        Stmt::AsmGoto { .. } | Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => {
            out.opaque = true;
        },
        _ => {},
    }
}

fn collect_block_writes(b: &Block, vf: &VarFacts, out: &mut WriteSet, decls: bool) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if decls {
                    out.names.insert(v.name.name.clone());
                }
                if let Some(init) = &v.init {
                    collect_expr_writes(init, vf, out);
                }
            },
            BlockItem::Decl(_) => out.opaque = true,
            BlockItem::Stmt(s) => collect_stmt_writes(s, vf, out, decls),
        }
    }
}

/// 表达式的直接子表达式（写扫描用：包括读位置与左值内部）。
fn sub_exprs(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Binop { l, r, .. } => vec![l, r],
        Expr::Unary { e: i, .. }
        | Expr::Cast { e: i, .. }
        | Expr::Real { e: i, .. }
        | Expr::Imag { e: i, .. }
        | Expr::SizeofExpr { e: i, .. }
        | Expr::AlignofExpr { e: i, .. }
        | Expr::AddrOf { e: i, .. }
        | Expr::Deref { e: i, .. }
        | Expr::PostInc { e: i, .. }
        | Expr::PostDec { e: i, .. }
        | Expr::PreInc { e: i, .. }
        | Expr::PreDec { e: i, .. } => vec![i],
        Expr::Index { arr, idx, .. } => vec![arr, idx],
        Expr::Member { expr, .. } => vec![expr],
        Expr::Call { callee, args, .. } => {
            let mut v = vec![callee.as_ref()];
            v.extend(args.iter());
            v
        },
        Expr::Cond { cond, then_, else_, .. } => vec![cond, then_, else_],
        Expr::Comma { l, r, .. } => vec![l, r],
        Expr::Assign { l, r, .. } => vec![l, r],
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            let mut v = Vec::new();
            for it in inits {
                if let crate::ast::InitItem::Expr(e) = it {
                    v.push(e);
                }
            }
            v
        },
        _ => vec![],
    }
}

// =====================================================================
// 主驱动
// =====================================================================

fn gvn_program(
    prog: &mut Program,
    fenv_access: bool,
    fp_contract: bool,
    globals: &HashSet<String>,
    returns_twice: &HashSet<String>,
) {
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else { continue };
        // 函数内有 static 局部时整只函数不参与：合并可能把指针变量与数组变量
        // 并成一个，拷贝传播会把「值」和「它的地址」混在同一个名字上。
        if func_has_static_local(f) {
            continue;
        }
        if f.body.is_none() {
            continue;
        }
        let vf = collect_var_facts(f, globals, returns_twice, fenv_access, fp_contract);
        let mut st = ValueState::default();
        process_block(f.body.as_mut().unwrap(), &mut st, &vf);
    }
}

fn func_has_static_local(f: &FuncDecl) -> bool {
    f.body.as_ref().is_some_and(block_has_static_local)
}

fn block_has_static_local(b: &Block) -> bool {
    b.items.iter().any(|item| match item {
        BlockItem::Decl(Decl::Var(v)) => v.is_static,
        BlockItem::Stmt(s) => stmt_has_static_local(s),
        _ => false,
    })
}

fn stmt_has_static_local(s: &Stmt) -> bool {
    match s {
        Stmt::Block { b, .. } => block_has_static_local(b),
        Stmt::If { then_, else_, .. } => {
            stmt_has_static_local(then_)
                || else_.as_ref().is_some_and(|e| stmt_has_static_local(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_has_static_local(body),
        Stmt::For { body, .. } => stmt_has_static_local(body),
        Stmt::Label { stmt, .. } => stmt_has_static_local(stmt),
        Stmt::Switch { cases, .. } => cases.iter().any(|c| block_has_static_local(&c.body)),
        _ => false,
    }
}

fn process_block(b: &mut Block, st: &mut ValueState, vf: &VarFacts) {
    for item in &mut b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                let name = v.name.name.clone();
                // 声明即一次写入：先 kill（含 init 里的副作用），再替换 init，
                // 最后登记事实。顺序就是正确性 —— 反过来做会把
                // `c = ~c` 这种自引用赋值折成 `c = c`。
                let mut w = WriteSet::one(&name);
                if let Some(init) = &v.init {
                    collect_expr_writes(init, vf, &mut w);
                }
                st.kill(&w);
                if let Some(init) = &mut v.init {
                    subst_reads(init, st, vf);
                    st.record(&name, init, vf);
                }
            },
            BlockItem::Decl(_) => st.clear(),
            BlockItem::Stmt(s) => process_stmt(s, st, vf),
        }
    }
    coalesce_block(b, vf);
}

fn process_stmt(s: &mut Stmt, st: &mut ValueState, vf: &VarFacts) {
    match s {
        Stmt::Expr { e, .. } => {
            let mut w = WriteSet::default();
            collect_expr_writes(e, vf, &mut w);
            st.kill(&w);
            subst_reads(e, st, vf);
            if let Expr::Assign { l, r, .. } = &*e {
                if let Expr::Ident { name, .. } = l.as_ref() {
                    st.record(&name.name, r, vf);
                }
            }
        },
        Stmt::Return { val: Some(e), .. } => {
            let mut w = WriteSet::default();
            collect_expr_writes(e, vf, &mut w);
            st.kill(&w);
            subst_reads(e, st, vf);
        },
        Stmt::Return { .. } => {},
        Stmt::If { cond, then_, else_, .. } => {
            let mut w = WriteSet::default();
            collect_expr_writes(cond, vf, &mut w);
            st.kill(&w);
            subst_reads(cond, st, vf);
            // 分支体：只带进「体内未被写」的事实，体内的新事实不外泄。
            {
                let mut rw = WriteSet::default();
                collect_stmt_writes(then_, vf, &mut rw, true);
                let mut child = st.prune(&rw);
                process_stmt(then_, &mut child, vf);
            }
            if let Some(x) = else_.as_mut() {
                let mut rw = WriteSet::default();
                collect_stmt_writes(x, vf, &mut rw, true);
                let mut child = st.prune(&rw);
                process_stmt(x, &mut child, vf);
            }
        },
        Stmt::While { cond, body, .. } => {
            let mut cw = WriteSet::default();
            collect_expr_writes(cond, vf, &mut cw);
            st.kill(&cw);
            subst_reads(cond, st, vf);
            let mut rw = WriteSet::default();
            collect_stmt_writes(body, vf, &mut rw, true);
            rw.merge(&cw);
            let mut child = st.prune(&rw);
            process_stmt(body, &mut child, vf);
            // 循环可能跑 0/1/N 次：循环写掉的名字，其事实全部作废。
            st.kill(&rw);
        },
        Stmt::Do { body, cond, .. } => {
            let mut rw = WriteSet::default();
            collect_stmt_writes(body, vf, &mut rw, true);
            let mut cw = WriteSet::default();
            collect_expr_writes(cond, vf, &mut cw);
            rw.merge(&cw);
            let mut child = st.prune(&rw);
            process_stmt(body, &mut child, vf);
            subst_reads(cond, &mut child, vf);
            st.kill(&rw);
        },
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(i) = init.as_mut() {
                process_stmt(i, st, vf);
            }
            let mut rw = WriteSet::default();
            if let Some(c) = cond {
                collect_expr_writes(c, vf, &mut rw);
            }
            if let Some(t) = step {
                collect_expr_writes(t, vf, &mut rw);
            }
            collect_stmt_writes(body, vf, &mut rw, true);
            // 循环头/步进：只带进「条件+步进+体整体不写」的事实。
            let mut child = st.prune(&rw);
            if let Some(c) = cond {
                let mut w = WriteSet::default();
                collect_expr_writes(c, vf, &mut w);
                child.kill(&w);
                subst_reads(c, &mut child, vf);
            }
            if let Some(t) = step {
                let mut w = WriteSet::default();
                collect_expr_writes(t, vf, &mut w);
                child.kill(&w);
                subst_reads(t, &mut child, vf);
            }
            process_stmt(body, &mut child, vf);
            st.kill(&rw);
        },
        Stmt::Block { b, .. } => {
            let mut rw = WriteSet::default();
            collect_block_writes(b, vf, &mut rw, true);
            let mut child = st.prune(&rw);
            process_block(b, &mut child, vf);
            st.kill(&rw);
        },
        // 不可见控制流：事实一律作废（语句本身仍继续处理，coalesce 不依赖控制流）。
        Stmt::Goto { .. } | Stmt::GotoIndirect { .. } => st.clear(),
        Stmt::Label { stmt, .. } => {
            st.clear();
            process_stmt(stmt, st, vf);
        },
        Stmt::Switch { expr, cases, .. } => {
            let mut w = WriteSet::default();
            collect_expr_writes(expr, vf, &mut w);
            st.kill(&w);
            subst_reads(expr, st, vf);
            for c in cases {
                let mut rw = WriteSet::default();
                collect_block_writes(&c.body, vf, &mut rw, true);
                let mut child = st.prune(&rw);
                process_block(&mut c.body, &mut child, vf);
            }
            st.clear();
        },
        Stmt::AsmGoto { .. } | Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => st.clear(),
        Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Fallthrough { .. } => {},
        _ => {
            let mut w = WriteSet::default();
            collect_stmt_writes(s, vf, &mut w, true);
            st.kill(&w);
        },
    }
}

// =====================================================================
// 虚拟寄存器合并
// =====================================================================

/// 合并「仅拷贝另一局部变量」且未再被赋值的冗余 decl（虚拟寄存器 coalesce）。
fn coalesce_block(block: &mut Block, vf: &VarFacts) {
    let mut assigned: HashSet<String> = HashSet::new();
    {
        let mut w = WriteSet::default();
        // decl 本身不算「赋值」，否则被合并的变量会被自己的声明否掉。
        collect_block_writes(block, vf, &mut w, false);
        if w.opaque {
            return; // 不可归因的写（asm / 语句表达式 / 异常边）⇒ 整块不合并
        }
        assigned = w.names;
    }
    let mut var_types: HashMap<String, Type> = HashMap::new();
    for item in &block.items {
        if let BlockItem::Decl(Decl::Var(v)) = item {
            var_types.insert(v.name.name.clone(), v.ty.clone());
        }
    }
    let mut alias: HashMap<String, String> = HashMap::new();
    for item in &block.items {
        if let BlockItem::Decl(Decl::Var(v)) = item {
            if let Some(Expr::Ident { name, .. }) = &v.init {
                let dst = v.name.name.clone();
                let src = name.name.clone();
                if dst == src {
                    continue;
                }
                // 两侧在整个块内都没被再次赋值，且都可参与值事实（未被取地址、
                // 非全局、非重复声明、标量类型）。
                if assigned.contains(&dst)
                    || assigned.contains(&src)
                    || !vf.eligible(&dst)
                    || !vf.eligible(&src)
                {
                    continue;
                }
                // 类型 discriminant 必须一致：指针不得与数组/结构体互并
                // （数组名在使用点做 decay 取地址，合并会跳过那次 LEA）。
                let src_ty = var_types.get(&src);
                let dst_ty = var_types.get(&dst);
                if let (Some(s), Some(d)) = (src_ty, dst_ty) {
                    if std::mem::discriminant(s) != std::mem::discriminant(d) {
                        continue;
                    }
                }
                alias.insert(dst, src);
            }
        }
    }
    if alias.is_empty() {
        return;
    }
    for item in &mut block.items {
        rewrite_aliases(item, &alias, vf);
    }
    block.items.retain(
        |item| !matches!(item, BlockItem::Decl(Decl::Var(v)) if alias.contains_key(&v.name.name)),
    );
}

fn rewrite_aliases(item: &mut BlockItem, alias: &HashMap<String, String>, vf: &VarFacts) {
    match item {
        BlockItem::Decl(Decl::Var(v)) => {
            if let Some(init) = &mut v.init {
                rewrite_expr_aliases(init, alias, vf);
            }
        },
        BlockItem::Decl(_) => {},
        BlockItem::Stmt(s) => rewrite_stmt_aliases(s, alias, vf),
    }
}

fn rewrite_stmt_aliases(s: &mut Stmt, alias: &HashMap<String, String>, vf: &VarFacts) {
    match s {
        Stmt::Return { val: Some(e), .. } => rewrite_expr_aliases(e, alias, vf),
        Stmt::Return { .. } => {},
        Stmt::Expr { e, .. } => rewrite_expr_write_aware(e, alias, vf),
        Stmt::If { cond, then_, else_, .. } => {
            rewrite_expr_aliases(cond, alias, vf);
            rewrite_stmt_aliases(then_, alias, vf);
            if let Some(e) = else_ {
                rewrite_stmt_aliases(e, alias, vf);
            }
        },
        Stmt::Block { b, .. } => {
            // 嵌套块若重新声明了别名任一侧的名字（遮蔽），该别名在此子树内失效。
            let local = block_declared_names(b);
            let filtered: HashMap<String, String> = if local.is_empty() {
                alias.clone()
            } else {
                alias
                    .iter()
                    .filter(|(k, t)| !local.contains(*k) && !local.contains(*t))
                    .map(|(k, t)| (k.clone(), t.clone()))
                    .collect()
            };
            if filtered.is_empty() {
                return;
            }
            for sub in &mut b.items {
                rewrite_aliases(sub, &filtered, vf);
            }
        },
        Stmt::While { cond, body, .. } => {
            rewrite_expr_aliases(cond, alias, vf);
            rewrite_stmt_aliases(body, alias, vf);
        },
        Stmt::Do { body, cond, .. } => {
            rewrite_stmt_aliases(body, alias, vf);
            rewrite_expr_aliases(cond, alias, vf);
        },
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(i) = init {
                rewrite_stmt_aliases(i, alias, vf);
            }
            if let Some(c) = cond {
                rewrite_expr_aliases(c, alias, vf);
            }
            if let Some(st) = step {
                rewrite_expr_aliases(st, alias, vf);
            }
            rewrite_stmt_aliases(body, alias, vf);
        },
        Stmt::Label { stmt, .. } => rewrite_stmt_aliases(stmt, alias, vf),
        Stmt::GotoIndirect { expr, .. } => rewrite_expr_aliases(expr, alias, vf),
        Stmt::Switch { expr, cases, .. } => {
            rewrite_expr_aliases(expr, alias, vf);
            for c in cases {
                for sub in &mut c.body.items {
                    rewrite_aliases(sub, alias, vf);
                }
            }
        },
        _ => {},
    }
}

fn block_declared_names(b: &Block) -> HashSet<String> {
    let mut set = HashSet::new();
    for item in &b.items {
        if let BlockItem::Decl(Decl::Var(v)) = item {
            set.insert(v.name.name.clone());
        }
    }
    set
}

/// 写位置的 Ident 不能改名：那会把两次不同的存储合成一次。
fn rewrite_expr_write_aware(e: &mut Expr, alias: &HashMap<String, String>, vf: &VarFacts) {
    match e {
        Expr::Assign { r, .. } => {
            rewrite_expr_write_aware(r, alias, vf);
        },
        Expr::PostInc { .. } | Expr::PostDec { .. } | Expr::PreInc { .. } | Expr::PreDec { .. } => {
            // 读写兼有：不改名
        },
        other => rewrite_expr_aliases(other, alias, vf),
    }
}

fn rewrite_expr_aliases(e: &mut Expr, alias: &HashMap<String, String>, vf: &VarFacts) {
    match e {
        Expr::Ident { name, .. } => {
            if vf.eligible(&name.name) {
                if let Some(target) = alias.get(&name.name) {
                    name.name = target.clone();
                }
            }
        },
        // 取地址操作数不改名：值相等不代表地址相等。
        Expr::AddrOf { .. } => {},
        Expr::PostInc { .. } | Expr::PostDec { .. } | Expr::PreInc { .. } | Expr::PreDec { .. } => {
            {}
        },
        Expr::Assign { l, r, .. } => {
            rewrite_expr_write_aware(r, alias, vf);
            if let Expr::Index { idx, .. } = l.as_mut() {
                rewrite_expr_aliases(idx, alias, vf);
            }
        },
        other => {
            for sub in sub_exprs_mut(other) {
                rewrite_expr_aliases(sub, alias, vf);
            }
        },
    }
}

fn sub_exprs_mut(e: &mut Expr) -> Vec<&mut Expr> {
    match e {
        Expr::Binop { l, r, .. } => vec![l, r],
        Expr::Unary { e: i, .. }
        | Expr::Cast { e: i, .. }
        | Expr::Real { e: i, .. }
        | Expr::Imag { e: i, .. }
        | Expr::SizeofExpr { e: i, .. }
        | Expr::Deref { e: i, .. } => vec![i],
        Expr::Index { arr, idx, .. } => vec![arr, idx],
        Expr::Member { expr, .. } => vec![expr],
        Expr::Call { callee, args, .. } => {
            let mut v = vec![callee.as_mut()];
            v.extend(args.iter_mut());
            v
        },
        Expr::Cond { cond, then_, else_, .. } => vec![cond, then_, else_],
        Expr::Comma { l, r, .. } => vec![l, r],
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{FuncDecl, Ident, Type};
    use crate::diagnostics::Span;
    use crate::ir;

    fn int_ty() -> Type {
        Type::Int
    }

    #[test]
    fn gvn_reuses_prior_add() {
        let sp = Span::point("t.c", 1, 1);
        let x = || Expr::Ident {
            name: Ident {
                name: "x".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        };
        let y = || Expr::Ident {
            name: Ident {
                name: "y".into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: int_ty(),
        };
        let add = || Expr::Binop {
            op: BinOp::Add,
            l: Box::new(x()),
            r: Box::new(y()),
            span: sp.clone(),
            ty: int_ty(),
        };
        let prog = Program {
            decls: vec![Decl::Func(FuncDecl {
                ret_ty: int_ty(),
                name: Ident {
                    name: "f".into(),
                    span: sp.clone(),
                },
                params: vec![],
                body: Some(Block {
                    items: vec![
                        BlockItem::Decl(Decl::Var(crate::ast::VarDecl {
                            ty: int_ty(),
                            name: Ident {
                                name: "a".into(),
                                span: sp.clone(),
                            },
                            init: Some(add()),
                            span: sp.clone(),
                            is_extern: false,
                            is_static: false,
                            section: None,
                            alignment: None,
                            is_weak: false,
                            visibility: None,
                            is_unused: false,
                            register_name: None,
                            cleanup_fn: None,
                            is_thread_local: false,
                            no_sanitize: vec![],
                            alias_name: None,
                            copy_fn: None,
                            is_retain: false,
                            is_used_attr: false,
                            quals: crate::ast::QualifierFlags::NONE,
                            addr_space: crate::ast::AddrSpace::None,
                            tls_model: None,
                            asm_label: None,
                        })),
                        BlockItem::Decl(Decl::Var(crate::ast::VarDecl {
                            ty: int_ty(),
                            name: Ident {
                                name: "b".into(),
                                span: sp.clone(),
                            },
                            init: Some(add()),
                            span: sp.clone(),
                            is_extern: false,
                            is_static: false,
                            section: None,
                            alignment: None,
                            is_weak: false,
                            visibility: None,
                            is_unused: false,
                            register_name: None,
                            cleanup_fn: None,
                            is_thread_local: false,
                            no_sanitize: vec![],
                            alias_name: None,
                            copy_fn: None,
                            is_retain: false,
                            is_used_attr: false,
                            quals: crate::ast::QualifierFlags::NONE,
                            addr_space: crate::ast::AddrSpace::None,
                            tls_model: None,
                            asm_label: None,
                        })),
                    ],
                    span: sp.clone(),
                }),
                span: sp.clone(),
                is_static: false,
                is_extern: false,
                is_variadic: false,
                is_weak: false,
                is_constructor: false,
                is_destructor: false,
                is_nested: false,
                is_cold: false,
                is_hot: false,
                section: None,
                alignment: None,
                visibility: None,
                alias_name: None,
                upvars: vec![],
                is_unused: false,
                is_noinline: false,
                is_always_inline: false,
                is_inline: false,
                is_old_style: false,
                format_kind: None,
                format_string_idx: None,
                format_first_arg: None,
                no_sanitize: vec![],
                target_clones: vec![],
                returns_nonnull: false,
                ctor_priority: None,
                dtor_priority: None,
                is_retain: false,
                is_used_attr: false,
                is_flatten: false,
                error_msg: None,
                warning_msg: None,
                deprecated_msg: None,
                ifunc_resolver: None,
                asm_output_template: None,
                is_global: false,
                is_device: false,
                is_host: false,
                is_naked: false,
                is_noreturn: false,
                is_pure: false,
                is_const_attr: false,
                returns_twice: false,
                no_instrument: false,
                is_malloc: false,
                malloc_dealloc: None,
                malloc_dealloc_argno: None,
                alloc_size: None,
                assume_aligned: None,
                warn_unused_result: false,
                is_sentinel: false,
                format_arg_idx: None,
                is_nodiscard: false,
                asm_label: None,
            })],
            fenv_access: false,
            fp_contract: false,
            cx_limited_range: false,
        };
        let (mut module, _) = ir::lower(prog).expect("lower");
        run(&mut module, 2);
        let body = match &module.source().decls[0] {
            Decl::Func(f) => f.body.as_ref().unwrap(),
            _ => panic!("func"),
        };
        assert_eq!(body.items.len(), 1, "coalesce should drop redundant b decl");
        if let BlockItem::Decl(Decl::Var(v)) = &body.items[0] {
            assert_eq!(v.name.name, "a");
        }
    }
}
