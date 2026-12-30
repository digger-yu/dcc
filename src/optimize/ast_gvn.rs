//! src/ast_gvn.rs - AST 风格的局部优化：拷贝传播、GVN/CSE、虚拟寄存器合并。
//!
//! 本模块在 **AST** 上工作（GVN on the AST），与 `crate::ssa::passes::gvn`（在 SSA IR 上做
//! 值编号的那一套）是两套互不相干的实现：这里必须处理「名字后来被改写」的 kill 问题，
//! 那里因为 SSA 名不可变才能安全地跳块复用。
//! 名字里曾有 `ssa_` 前缀，属误导 —— 本模块从不碰 SSA IR —— 已于目录化时去掉。
//!
//! 与 x86_64 栈槽后端配合：消除冗余纯表达式，
//! 合并等价的局部临时变量（类比 register coalescing）。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::{BinOp, Block, BlockItem, Decl, Expr, Program, Stmt, Type};
use crate::ir::Module;

/// `-O1+`：函数级 GVN + 拷贝传播 + 临时变量合并。
/// 在 -O1 下仅对没有 static locals 的函数运行，避免粗略的作废判据。
pub fn run(module: &mut Module, level: u8) {
    if level < 1 {
        return;
    }
    // FENV_ACCESS ON: 浮点运算依赖运行时舍入模式/异常标志, 不能跨表达式 CSE.
    let fenv_access = module.source().fenv_access;
    let prog = module.source_mut();
    gvn_program(prog, fenv_access);
}

fn gvn_program(prog: &mut Program, fenv_access: bool) {
    // 文件作用域 volatile 对象：读它们的表达式不得被 CSE/拷贝传播掉。
    // 先按不可变借用收一遍，再进下面的可变借用循环（否则撞 borrowck）。
    // 用 `Rc` 只读共享：每函数一份 `clone()` 会把整表复制一遍（`open.i -O2` 实测
    // 该项约占 6% TU），`FnScope::of` 里插入函数局部 volatile 名时再走 `make_mut`
    // 的写时复制（绝大多数函数没有局部 volatile，不会真的复制）。
    let volatile_globals: Rc<HashSet<crate::symbol::Sym>> = Rc::new(
        prog.decls
            .iter()
            .filter_map(|d| match d {
                Decl::Var(v) if v.quals.is_volatile() => Some(v.name.name),
                _ => None,
            })
            .collect(),
    );
    // 文件作用域对象的声明类型（判断赋值是否带隐式转换要用）。
    let global_types: Rc<HashMap<crate::symbol::Sym, Type>> = Rc::new(
        prog.decls
            .iter()
            .filter_map(|d| match d {
                Decl::Var(v) => Some((v.name.name, v.ty.clone())),
                _ => None,
            })
            .collect(),
    );
    for decl in &mut prog.decls {
        if let Decl::Func(f) = decl {
            // Skip GVN for functions with static locals: coalesce_block
            // may alias pointer variables to array-typed variables, and
            // copy propagation can confuse static-local values with their
            // addresses (both share the same Ident key).
            if func_has_static_local(f) {
                continue;
            }
            // 函数级名字事实先算一次再下传: 「这个名字后来有没有被改」只看当前块判不出。
            // 必须在 `&mut f.body` 之前算 —— 两者同时借同一对象会撞borrowck。
            let scope = FnScope::of(f, &volatile_globals, Rc::clone(&global_types));
            if let Some(body) = &mut f.body {
                gvn_block(body, fenv_access, &scope);
            }
        }
    }
}

fn func_has_static_local(f: &crate::ast::FuncDecl) -> bool {
    f.body.as_ref().is_some_and(block_has_static_local)
}

fn block_has_static_local(b: &crate::ast::Block) -> bool {
    b.items.iter().any(|item| match item {
        crate::ast::BlockItem::Decl(crate::ast::Decl::Var(v)) => v.is_static,
        crate::ast::BlockItem::Stmt(s) => stmt_has_static_local(s),
        _ => false,
    })
}

fn stmt_has_static_local(s: &crate::ast::Stmt) -> bool {
    use crate::ast::Stmt;
    match s {
        Stmt::Block { b, .. } => block_has_static_local(b),
        Stmt::If { then_, else_, .. } => {
            stmt_has_static_local(then_) || else_.as_ref().is_some_and(|e| stmt_has_static_local(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_has_static_local(body),
        Stmt::For { body, .. } => stmt_has_static_local(body),
        _ => false,
    }
}

/// 块内值跟踪状态 (可用表达式表 + 拷贝表)。
///
/// 本类型存在的理由是一串静默误编译的同一根因: 旧实现把「表达式值编号 → 已算出它的
/// 变量」当成一张**只增不减**的表, 既不记录某个名字后来被改写, 也不区分「常量」与
/// 「装在变量里的常量」。于是
///
/// ```c
/// int acc = 0;
/// int s = 0;      // 值编号 `i:0` 命中先落表的 acc
/// ```
///
/// 被改写成 `int s = acc;` —— 只要 `acc` 后续被改写, `s` 就拿到错值。实测 `-O2` 下
/// `while (n > 0) { s += acc; acc = acc + n; n--; }` 的结果由 1/5/14 变成 2/6/12。
///
/// AST 层只有**平名字** (没有 SSA 版本), 所以作废判据只能按「读过的名字有没有被写」
/// 来做; 凡是用名字表达不出来的写 (经指针/数组元素/成员的写、调用、内联汇编) 一律
/// 整表作废 —— 粗, 但是这里唯一诚实的判据, 精确版本属于有 use-def 链的 SSA 层 GVN。
#[derive(Clone, Default)]
struct ValTrack {
    /// 表达式键 → (已算出它的变量名, 该表达式读到的名字集)。
    avail: HashMap<String, (crate::symbol::Sym, HashSet<crate::symbol::Sym>)>,
    /// 变量名 → 它被初始化/赋值时的来源名 (拷贝传播)。
    copies: HashMap<crate::symbol::Sym, crate::symbol::Sym>,
}

impl ValTrack {
    /// `written` 里的名字被改写 ⇒ 凡「读到过它」的条目与指向它的拷贝立刻作废;
    /// 以它为目标的那条也作废 (它现在的值已经不是当时那个表达式了)。
    fn kill_names(&mut self, written: &HashSet<crate::symbol::Sym>) {
        if written.is_empty() {
            return;
        }
        self.avail
            .retain(|_, (target, deps)| !written.contains(target) && deps.is_disjoint(written));
        self.copies
            .retain(|tgt, src| !written.contains(tgt) && !written.contains(src));
    }

    /// 名字表达不了的写: 整表作废 (见类型注释)。
    fn kill_all(&mut self) {
        self.avail.clear();
        self.copies.clear();
    }
}

/// 一个表达式里出现的**全部**变量名 (作为值编号的依赖集)。
fn names_in(e: &Expr, out: &mut HashSet<crate::symbol::Sym>) {
    match e {
        Expr::Ident { name, .. } => {
            out.insert(name.name.to_string().into());
        },
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            names_in(l, out);
            names_in(r, out);
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::AddrOf { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. }
        | Expr::AlignofExpr { e: inner, .. }
        | Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => names_in(inner, out),
        Expr::Member { expr: base, .. } => names_in(base, out),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            names_in(cond, out);
            names_in(then_, out);
            names_in(else_, out);
        },
        Expr::Call { callee, args, .. } => {
            names_in(callee, out);
            for a in args {
                names_in(a, out);
            }
        },
        // 其余形态 (字面量、sizeof 类型、offsetof、初始化列表……) 要么不读变量,
        // 要么已由 `is_opaque_expr` 挡在表外, 这里无需再拆。
        _ => {},
    }
}

/// 表达式是否含「读写集合用名字表达不出来」的构造。
fn is_opaque_expr(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } | Expr::AsmExpr { .. } | Expr::VaArg { .. } | Expr::StmtExpr { .. } => {
            true
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            is_opaque_expr(l) || is_opaque_expr(r)
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => is_opaque_expr(inner),
        Expr::Cond {
            cond, then_, else_, ..
        } => is_opaque_expr(cond) || is_opaque_expr(then_) || is_opaque_expr(else_),
        _ => false,
    }
}

/// 写入的**根对象名**: `a = …` / `a[i] = …` / `s.x = …` / `++a` 都算写了 `a`。
///
/// 旧实现只认 `Assign { l: Expr::Ident }`, 于是 `a[i] = 0;` 不把 `a` 记为已写,
/// `int b = a[0];` 之后合并就会把 `b` 与 `a` 当成同一个不变的名字。
fn written_root(e: &Expr, out: &mut HashSet<crate::symbol::Sym>) {
    // 与 `collect_expr_writes` 回答的是同一个问题（「这棵表达式改了哪些根对象」),
    // 写两份必然漂移, 故此处只转发。
    collect_expr_writes(e, out);
}

/// 沿 `Index` / `Member` / `Deref` 链找到根对象名; 链上出现 `Deref`/`->` 记为间接写。
fn written_root_chain(e: &Expr, out: &mut HashSet<crate::symbol::Sym>) {
    match e {
        Expr::Ident { name, .. } => {
            out.insert(name.name.to_string().into());
        },
        Expr::Index { arr, idx, .. } => {
            written_root_chain(arr, out);
            if is_opaque_expr(idx) {
                out.insert(String::new().into());
            }
        },
        Expr::Member {
            expr: base,
            is_arrow,
            ..
        } => {
            if *is_arrow {
                out.insert(String::new().into());
            } else {
                written_root_chain(base, out);
            }
        },
        // `*p = x`: 被写对象没有可记的名字。
        Expr::Deref { .. } => {
            out.insert(String::new().into());
        },
        _ => {
            out.insert(String::new().into());
        },
    }
}

/// `out` 中是否出现了「间接写」哨兵 (空串, 见 `written_root_chain`)。
fn has_indirect(out: &HashSet<crate::symbol::Sym>) -> bool {
    out.contains("")
}

/// 函数级名字事实。合并 (coalesce) 的成立条件是「源变量在此后再没被改过」,
/// 而这个判断需要全函数的声明 / 参数 / 取址信息, 只看当前块拿不到。
struct FnScope {
    /// 本函数自己拥有的对象名 (参数 + 任何嵌套块的局部声明)。
    /// **只有它们才能当合并来源**: 文件作用域对象可能被被调者/别的 TU 改写,
    /// 把 `int old = g;` 合并成 `old`→`g` 会让 `old` 变成一个活的别名。
    locals: HashSet<crate::symbol::Sym>,
    /// 被取址的对象名 与 数组类型局部名: 它们可经指针/衰减指针被改写,
    /// 「没有直接赋值」并不等于「不会被改」。
    escaped: HashSet<crate::symbol::Sym>,
    /// **全函数范围**被写过的名字 (含循环 step / cond 里的 `i++`、复合赋值、
    /// 成员/元素写与间接写哨兵)。coalesce 会删掉目标名的声明，所以目标名在
    /// 本块之外还有任何一次写就不能合并 —— 只看当前块的 `assigned` 不够：
    /// `for (int i = ti; i < 5; i++)` 的声明在一个只包含该声明的子块
    /// (for-init) 里，而写 `i` 的 `i++` 属于**外层** `Stmt::For` 节点，
    /// 块内视角完全看不到。当时实测：声明被删后循环读一个从未赋值的 `i`，
    /// `for(int ti=0;ti<5;ti=ti+4){for(int i=ti;i<5;i++)s=s+i;}` 在 -O2 得 9 而应 14。
    assigned: HashSet<crate::symbol::Sym>,
    /// 本函数拥有的每个名字（**参数 + 所有嵌套块的局部声明**）的声明类型。
    ///
    /// 为什么需要它：coalesce 只能在「两边类型完全相同」时把一个名字换成另一个。
    /// 旧实现只从**当前块的声明**里查类型，而参数根本不在其中 —— 查不到就干脆不比，
    /// 于是 `int __seg_gs *lp = p;`（p 是 `int *`）被合并成 `lp`→`p`，pointee 的
    /// `__seg_gs` 连同 `%gs:` 前缀一起消失（实测 -O2 发成普通地址读写）。
    /// 差别的不是“少一次优化”：那是发往错误内存的一次读写。
    types: HashMap<crate::symbol::Sym, Type>,
    /// 本函数可见的 **volatile 对象名**（文件作用域 + 参数 + 局部）。
    ///
    /// 读这些名字的表达式不得参与 GVN/CSE 与拷贝传播：volatile 语义要求每次读
    /// 都真的访存。注意不能用 `type_has_volatile(&e.ty())` 判断 —— C 的左值转换
    /// 会剥掉顶层限定符，`volatile long long s64;` 的读取表达式 `s64` 其 `ty()`
    /// 就是无修饰的 `LongLong`（volatile 存在 `VarDecl.quals` 里），那个判据恒假。
    ///
    /// `Rc` 共享文件作用域那一份, 加参数/局部 volatile 名时 `make_mut` 写时复制。
    volatile: Rc<HashSet<crate::symbol::Sym>>,
    /// 文件作用域对象的声明类型。赋值目标的声明类型可能不在这函数的
    /// `types` 里（那是参数 + 局部），但判断「赋值是否带隐式转换」需要它。
    /// `Rc` 只读共享, 避免每函数整表复制。
    global_types: Rc<HashMap<crate::symbol::Sym, Type>>,
}

impl FnScope {
    fn of(
        f: &crate::ast::FuncDecl,
        volatile_globals: &Rc<HashSet<crate::symbol::Sym>>,
        global_types: Rc<HashMap<crate::symbol::Sym, Type>>,
    ) -> Self {
        let mut s = FnScope {
            locals: HashSet::new(),
            escaped: HashSet::new(),
            assigned: HashSet::new(),
            types: HashMap::new(),
            volatile: Rc::clone(volatile_globals),
            global_types,
        };
        for p in &f.params {
            if let Some(n) = &p.name {
                s.locals.insert(n.name.to_string().into());
                s.types.insert(n.name.to_string().into(), p.ty.clone());
                if p.quals.is_volatile() {
                    Rc::make_mut(&mut s.volatile).insert(n.name.to_string().into());
                }
            }
        }
        if let Some(body) = &f.body {
            collect_scope(body, &mut s);
            // 【形参的地址逃逸】`collect_scope` 只在 `Decl` 那一支问 `is_addr_taken`，
            // 形参不在那里 —— 于是「`&p` 交给被调者写」的形参从未进 `escaped`。
            // 实测 torture `980701-1.c`：
            //     unsigned char *saveptr = ptr;
            //     if (ns_name_skip(&ptr, eom) == -1) return -1;
            //     return (ptr - saveptr);            /* 该是负数，不是 0 */
            // `coalesce_block` 把 `saveptr` 合并成 `ptr` 的活别名（判据里「没被取址」
            // 那一项对形参恒真），`ptr - saveptr` 于是编成 `ptr - ptr = 0`，函数返回 0，
            // 调用方误判成「没跳」。形参与 `Decl` 同一条判据：本函数体内出现过 `&p`
            // 就按已逃逸处理（宁可少一次 coalesce，不能把被调者写回的值丢掉）。
            for p in &f.params {
                if let Some(n) = &p.name {
                    if is_addr_taken(&n.name, body) {
                        s.escaped.insert(n.name.to_string().into());
                    }
                }
            }
        }
        s
    }
}

fn collect_scope(b: &Block, s: &mut FnScope) {
    for item in &b.items {
        // 全函数写入集合: 与本块的内联 `assigned` 分开收集, 因为它要覆盖外层节点
        // (for-step / while-cond / switch 体) 里的写。
        collect_assignments(item, &mut s.assigned, &mut HashMap::new());
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                s.locals.insert(v.name.name.to_string().into());
                s.types.insert(v.name.name.to_string().into(), v.ty.clone());
                if v.quals.is_volatile() {
                    Rc::make_mut(&mut s.volatile).insert(v.name.name.to_string().into());
                }
                // 数组名在表达式里等价于 `&a[0]`, 元素可经该指针被写。
                if matches!(v.ty, Type::Array(_, _)) || is_addr_taken(&v.name.name, b) {
                    s.escaped.insert(v.name.name.to_string().into());
                }
            },
            BlockItem::Stmt(st) => collect_scope_stmt(st, s),
            _ => {},
        }
    }
}

fn collect_scope_stmt(st: &Stmt, s: &mut FnScope) {
    match st {
        Stmt::Block { b, .. } => collect_scope(b, s),
        Stmt::If {
            then_, else_, cond, ..
        } => {
            collect_scope_stmt(then_, s);
            if let Some(e) = else_ {
                collect_scope_stmt(e, s);
            }
            let _ = cond;
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => collect_scope_stmt(body, s),
        Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                collect_scope_stmt(i, s);
            }
            collect_scope_stmt(body, s);
        },
        Stmt::Label { stmt, .. } => collect_scope_stmt(stmt, s),
        Stmt::Switch { cases, prelude, .. } => {
            // `prelude`（第一个 `case` 之前的那些语句/声明）也是本函数的事实：漏了它，
            // GVN 会把「prelude 里被写过的名字」当成没被写过（错值那一族）。
            //
            // prelude 里的声明无法用「所在块」判是否被取址（它不属于任何 `Block`），
            // 这里一律按**已逃逸**处理：多保守只会少优化，少保守会出错值。而
            // 「switch prelude 里放一个声明」本身在 C 里就是死代码（跳表不执行它），
            // 少那一点优化机会没有代价。
            for item in prelude {
                collect_assignments(item, &mut s.assigned, &mut HashMap::new());
                match item {
                    BlockItem::Decl(Decl::Var(v)) => {
                        s.locals.insert(v.name.name.to_string().into());
                        s.types.insert(v.name.name.to_string().into(), v.ty.clone());
                        if v.quals.is_volatile() {
                            Rc::make_mut(&mut s.volatile).insert(v.name.name.to_string().into());
                        }
                        s.escaped.insert(v.name.name.to_string().into());
                    },
                    BlockItem::Stmt(st) => collect_scope_stmt(st, s),
                    BlockItem::Decl(_) => {},
                }
            }
            for c in cases {
                collect_scope(&c.body, s);
            }
        },
        _ => {},
    }
}

/// 名字在本块 (含嵌套块) 内是否被 `&name` 取过址。
fn is_addr_taken(name: &str, b: &Block) -> bool {
    let mut found = false;
    walk_addr_of(b, &mut |root: &str| {
        if root == name {
            found = true;
        }
    });
    found
}

/// 一个块（典型就是一份函数体）内**地址被取走**的对象根名集合。
///
/// 这是「该对象必须留在内存里」这一事实的唯一判据，目前有两个消费者：
///   * GVN 用它决定变量是否参与合并（`is_addr_taken` 的批量版）；
///   * 后端用它决定 `register asm` 绑定能不能生效 —— GCC 对地址外溢的寄存器
///     变量本来就是「放弃绑定、留在内存」，绑定生效才会造成静默旧值。
///
/// 必须走本入口而不是自己爬 AST：逸出判据一旦有两套，其中一套漏报就是错值。
pub fn addr_escaped_names(b: &Block) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    walk_addr_of(b, &mut |root: &str| {
        out.insert(root.to_string());
    });
    out
}

/// SSA-builder escape set: same as [`addr_escaped_names`] but ignores the
/// non-escaping `*(T *)&x` scalar alias pattern that SSA lowering rewrites to
/// direct variable accesses.  Legacy AST emission and GVN keep the conservative
/// set because they may still see the raw `AddrOf` expression.
pub fn ssa_addr_escaped_names(b: &Block) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    walk_addr_of_mode(
        b,
        &mut |root: &str| {
            out.insert(root.to_string());
        },
        true,
    );
    out
}

/// 单个表达式里的取址根名集合 —— 给「表达式不经语句遍历」的消费者用。
///
/// 目前唯一的消费者是 SSA 构建：`InstKind::PreservedDecl` 冻结的声明初始化式
/// （`InitList`/复合字面量）**从不 lower**，因此它的 `&x` 不会出现在探针 IR 的
/// `AddrOf` 指令里。实测 torture `pr115033.c`：`int resultIsStatic = 1;`
/// `func t = {&resultIsStatic};` 之后经 `ff(&t.F)` 间接写它，而 SSA 因为漏掉
/// `&resultIsStatic` 的逸出，把初值 1 常量化、把条件折叠成恒真直接 `ud2`。
///
/// 仍然复用 [`walk_expr_addr_of`] 这一份穷举遍历，不另写一套判据。
pub(crate) fn expr_addr_escaped_names(e: &Expr) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    walk_expr_addr_of(e, &mut |root: &str| {
        out.insert(root.to_string());
    });
    out
}

/// 遍历块内所有 `Expr::AddrOf` 的根对象名。
pub(crate) fn walk_addr_of(b: &Block, on_root: &mut dyn FnMut(&str)) {
    walk_addr_of_mode(b, on_root, false);
}

fn walk_addr_of_mode(b: &Block, on_root: &mut dyn FnMut(&str), precise: bool) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    walk_expr_addr_of_mode(init, on_root, precise);
                }
            },
            // 嵌套函数体必须递归进来：`{ int acc; auto void f(void){ g(&acc); } }`
            // 里的 `&acc` 是对**外层函数那个对象**的逸出。以前这条递归缺失，
            // 于是只有后端那份手写递归的版本看得到它，GVN 看不见 —— 同一个
            // 逸出判据两套实现，弱的那一套决定产物。
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(body) = &f.body {
                    walk_addr_of_mode(body, on_root, precise);
                }
            },
            // 块级 asm 也可以是内存约束操作数（把对象地址交出去）。
            BlockItem::Decl(Decl::GlobalAsm {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            }) => {
                walk_asm_operands_addr_of_mode(outputs, output_constraints, on_root, precise);
                walk_asm_operands_addr_of_mode(inputs, input_constraints, on_root, precise);
            },
            // 类型定义不携带地址逸出
            BlockItem::Decl(
                Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_) | Decl::Typedef { .. },
            ) => {},
            BlockItem::Stmt(st) => walk_stmt_addr_of_mode(st, on_root, precise),
        }
    }
}

fn walk_stmt_addr_of_mode(st: &Stmt, on_root: &mut dyn FnMut(&str), precise: bool) {
    match st {
        Stmt::Block { b, .. } => walk_addr_of_mode(b, on_root, precise),
        Stmt::Expr { e, .. } => walk_expr_addr_of_mode(e, on_root, precise),
        Stmt::Return { val, .. } => {
            if let Some(v) = val {
                walk_expr_addr_of_mode(v, on_root, precise);
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            walk_expr_addr_of_mode(cond, on_root, precise);
            walk_stmt_addr_of_mode(then_, on_root, precise);
            if let Some(el) = else_ {
                walk_stmt_addr_of_mode(el, on_root, precise);
            }
        },
        Stmt::While { cond, body, .. } => {
            walk_expr_addr_of_mode(cond, on_root, precise);
            walk_stmt_addr_of_mode(body, on_root, precise);
        },
        Stmt::Do { body, cond, .. } => {
            walk_stmt_addr_of_mode(body, on_root, precise);
            walk_expr_addr_of_mode(cond, on_root, precise);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                walk_stmt_addr_of_mode(i, on_root, precise);
            }
            if let Some(c) = cond {
                walk_expr_addr_of_mode(c, on_root, precise);
            }
            if let Some(sp) = step {
                walk_expr_addr_of_mode(sp, on_root, precise);
            }
            walk_stmt_addr_of_mode(body, on_root, precise);
        },
        Stmt::Switch { expr, cases, .. } => {
            walk_expr_addr_of_mode(expr, on_root, precise);
            for c in cases {
                walk_addr_of_mode(&c.body, on_root, precise);
            }
        },
        Stmt::Label { stmt, .. } => walk_stmt_addr_of_mode(stmt, on_root, precise),
        // `&&label` 跳板只涉及标号，不涉及对象地址。
        Stmt::Goto { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. } => {},
        Stmt::GotoIndirect { expr, .. } => walk_expr_addr_of_mode(expr, on_root, precise),
        // asm goto 的操作数与普通 asm 同一处理（内存约束 = 把对象地址交出去）。
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            } = &**data;
            walk_asm_operands_addr_of_mode(outputs, output_constraints, on_root, precise);
            walk_asm_operands_addr_of_mode(inputs, input_constraints, on_root, precise);
        },
        Stmt::Invoke { call, .. } => walk_stmt_addr_of_mode(call, on_root, precise),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            walk_expr_addr_of_mode(object, on_root, precise);
            walk_expr_addr_of_mode(selector, on_root, precise);
        },
    }
}

/// 把一组 asm 操作数与其约束串配对遍历：内存约束的操作数根对象算「地址已被取走」。
fn walk_asm_operands_addr_of_mode(
    ops: &[Expr],
    constraints: &[String],
    on_root: &mut dyn FnMut(&str),
    precise: bool,
) {
    for (i, o) in ops.iter().enumerate() {
        if constraints
            .get(i)
            .map(|c| constraint_is_memory(c))
            .unwrap_or(false)
        {
            if let Some(root) = ident_root_name(o) {
                on_root(&root);
            }
        }
        // 操作数本身仍要递归：`"r"(&x)` 里已经有真正的 AddrOf。
        walk_expr_addr_of_mode(o, on_root, precise);
    }
}

/// 该约束是否要求内存操作数（而不是寄存器）。保守判定：只要出现内存类约束字母。
fn constraint_is_memory(c: &str) -> bool {
    c.chars()
        .any(|ch| matches!(ch, 'm' | 'Q' | 'g' | 's' | 'O' | 'v'))
}

fn walk_expr_addr_of(e: &Expr, on_root: &mut dyn FnMut(&str)) {
    walk_expr_addr_of_mode(e, on_root, false);
}

fn walk_expr_addr_of_mode(e: &Expr, on_root: &mut dyn FnMut(&str), precise: bool) {
    match e {
        Expr::AddrOf { e: inner, .. } => {
            if let Some(root) = ident_root_name(inner) {
                on_root(&root);
            }
            walk_expr_addr_of_mode(inner, on_root, precise);
        },
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            walk_expr_addr_of_mode(l, on_root, precise);
            walk_expr_addr_of_mode(r, on_root, precise);
        },
        Expr::Deref { e: inner, ty, .. } => {
            if !(precise && crate::semantics::scalar_alias_deref(inner, ty).is_some()) {
                walk_expr_addr_of_mode(inner, on_root, precise);
            }
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. }
        | Expr::AlignofExpr { e: inner, .. }
        | Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => walk_expr_addr_of_mode(inner, on_root, precise),
        Expr::Member { expr: base, .. } => walk_expr_addr_of_mode(base, on_root, precise),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            walk_expr_addr_of_mode(cond, on_root, precise);
            walk_expr_addr_of_mode(then_, on_root, precise);
            walk_expr_addr_of_mode(else_, on_root, precise);
        },
        Expr::Call { callee, args, .. } => {
            walk_expr_addr_of_mode(callee, on_root, precise);
            for a in args {
                walk_expr_addr_of_mode(a, on_root, precise);
            }
        },
        // 以下四个变体以前全部落在 `_ => {}` 里，也就是**静默不递归**。它们不是
        // 罕见形态：`({ int *p = &x; })` 里的 `&x` 被漏报，GVN 就会把 `x` 当成
        // 「没被取过址」而参与合并；同一个判据将来也要管住寄存器绑定。
        // 这里不留 `_`：以后新增 `Expr` 变体会直接编不过，而不是静默漏报。
        Expr::StmtExpr { block, .. } => walk_addr_of_mode(block, on_root, precise),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    crate::ast::InitItem::Expr(e) => walk_expr_addr_of_mode(e, on_root, precise),
                    crate::ast::InitItem::Designated { value, .. } => {
                        walk_expr_addr_of_mode(value, on_root, precise)
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs,
                output_constraints,
                inputs,
                input_constraints,
                ..
            } = &**data;
            walk_asm_operands_addr_of_mode(outputs, output_constraints, on_root, precise);
            walk_asm_operands_addr_of_mode(inputs, input_constraints, on_root, precise);
        },
        // `va_arg(ap, T)` 会原地修改 va_list 对象，它的地址必然对外可见。
        Expr::VaArg { ap, .. } => {
            if let Some(root) = ident_root_name(ap) {
                on_root(&root);
            }
            walk_expr_addr_of_mode(ap, on_root, precise);
        },
        Expr::VaArgPack { .. } => {},
        // 叶子：没有子表达式（`LabelAddr` 是 `&&label`，只涉及标号）。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Offsetof { .. }
        | Expr::LabelAddr { .. } => {},
    }
}

/// 表达式链上的根 Ident 名 (`a[i].x` → `a`); 链上出现 `Deref`/`->` 则无具名根。
fn ident_root_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident { name, .. } => Some(name.name.to_string()),
        // `&p[i]` through a pointer variable addresses the pointee; it does
        // not make the pointer variable itself escape.  Array elements still
        // have the array object as root (arrays are always memory-backed).
        Expr::Index { arr, .. } => {
            if matches!(arr.ty(), Type::Ptr(_)) {
                None
            } else {
                ident_root_name(arr)
            }
        },
        Expr::Member {
            expr: base,
            is_arrow,
            ..
        } if !is_arrow => ident_root_name(base),
        Expr::Cast { e: inner, .. } => ident_root_name(inner),
        _ => None,
    }
}

/// 报障用：`DCC_GVN_LOOPTRACE=1` 时把「旧实现会静默改错」的那类循环头打到 stderr。
///
/// 判据：循环条件**读到**的名字 `t` 在外表里有一条拷贝 `t = s`（或一条可用表达式
/// `t = E`，`E` 的依赖集），而 `t` 或 `s`（各自的依赖）在本轮循环体/step 里被写。
/// 那正是 `lib/raid6/mktables` 死循环的形态：`copies[b] = a` 被搬进 `while (b)`。
/// 只写 stderr，不参与任何判据、不进产物字节。
fn trace_loop_guard(cond: &Expr, body_writes: &HashSet<crate::symbol::Sym>, tr: &ValTrack) {
    if body_writes.is_empty() || std::env::var_os("DCC_GVN_LOOPTRACE").is_none() {
        return;
    }
    let mut cond_names = HashSet::new();
    names_in(cond, &mut cond_names);
    let mut hits: Vec<String> = Vec::new();
    for (t, s) in &tr.copies {
        if cond_names.contains(t) && (body_writes.contains(t) || body_writes.contains(s)) {
            hits.push(format!("copy {t}={s}"));
        }
    }
    for (key, (t, deps)) in &tr.avail {
        if cond_names.contains(t)
            && deps
                .iter()
                .any(|d| body_writes.contains(d) || body_writes.contains(t))
        {
            hits.push(format!("avail {t}:{key}"));
        }
    }
    if !hits.is_empty() {
        eprintln!("GVN-LOOPTRACE {}", hits.join(" | "));
    }
}

fn gvn_block(block: &mut Block, fenv_access: bool, scope: &FnScope) {
    gvn_block_impl(block, fenv_access, scope, true);
}

/// `coalesce` = 是否允许在本块上跑 [`coalesce_block`]。
///
/// 只有 **for-init 的合成块** 传 `false`：C99 6.8.5.3 规定 for-init 里声明的名字
/// 作用域覆盖 cond/step/body，但 AST 把声明包在一个只含声明的 `Stmt::Block` 里。
/// `coalesce_block` 的改写与删声明都**只覆盖它拿到的那个块**：在这个合成块上跑，
/// `for (int x = v; ...)` 的 `x` 会被「合并到一个稳定拷贝源」并删掉声明，而
/// cond/step/body 里的 `x` 仍是原名字 —— SSA 构建看不到声明，把 `x` 当成文件作用域
/// 符号（`SymAddr("x")`），init 的 store 也随之消失：`-O2` 下
/// `static int a2(int v){int out=-1;for(int x=v;out<0;)out=x;return out;}` 返回
/// `x` 的地址而非 12（死循环 / 垃圾值），`-O0`/`-O1` 正常。
fn gvn_block_impl(block: &mut Block, fenv_access: bool, scope: &FnScope, coalesce: bool) {
    let mut tr = ValTrack::default();
    for item in &mut block.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                // 声明本身就是一次写入: 先把旧同名条目作废 (嵌套块里的同名重声明),
                // 再考虑把初值入表。
                tr.kill_names(&[v.name.name].into_iter().collect());
                if let Some(init) = &mut v.init {
                    let name = v.name.name.to_string();
                    propagate_copies_expr(init, &tr.copies);
                    // 声明初值是一次「拷贝 + 可能的 [conv]」：只有两边表示相同时，
                    // `name` 才真的装着被编号的那个值（见 `copy_holds_numbered_value`）。
                    let holds = copy_holds_numbered_value(&v.ty, &init.ty());
                    let opaque = is_opaque_expr(init);
                    let mut deps = HashSet::new();
                    names_in(init, &mut deps);
                    // volatile 对象的读既不能复用先前求值, 也不能登记为可用副本:
                    // 每次读都必须真的访存。（`Expr::ty()` 已剥掉顶层限定符,
                    // 所以只能按名字查 `scope.volatile`。）
                    let touches_volatile = deps.iter().any(|n| scope.volatile.contains(n));
                    // 初值赋给变量时若发生隐式转换（`float fs = s64;`、`long b = x+y;`）,
                    // 变量里装的已不是初值表达式的值, 不能拿它代表那个表达式 ——
                    // 否则后面 `double ds = s64;` 会被换成 `ds = fs`, 拿 float 槽
                    // 当 long long 读, 得到垃圾。本地 `holds` 与上一条 `no_conversion`
                    // 是同一问题的两套口径（表示标签 vs 结构相等），取交集最保守。
                    let no_conversion = v.ty == init.ty();
                    if !touches_volatile {
                        if let Some(key) = gvn_key_string(init, fenv_access) {
                            if let Some((prev, _)) = tr.avail.get(&key) {
                                *init = ident_expr(prev, init.ty());
                                // 隐式转换后 `name` 里装的是另一个值，不能把它登记成
                                // 被编号表达式的住址（`short s = g0;` 那一族）。
                                if holds {
                                    tr.copies.insert(name.to_string().into(), *prev);
                                }
                            } else if holds
                                && no_conversion
                                && !opaque
                                && !deps.contains(name.as_str())
                                && !key_is_bare_constant(&key)
                            {
                                // `x = x + 1` 形态不得入表: 平名字下「旧 x + 1」与「新 x」
                                // 无法区分, 入表就等于给后面一条错误的替换。
                                tr.avail.insert(key, (name.to_string().into(), deps));
                            }
                        }
                    }
                    if opaque {
                        tr.kill_all();
                    }
                }
            },
            BlockItem::Stmt(s) => gvn_stmt(s, &mut tr, fenv_access, scope),
            _ => {},
        }
    }
    if coalesce {
        coalesce_block(block, scope);
    }
}

/// 语句内所有可外推的拷贝来源替换 + 值编号替换, 同时维持 `ValTrack` 的作废。
fn gvn_stmt(s: &mut Stmt, tr: &mut ValTrack, fenv_access: bool, scope: &FnScope) {
    match s {
        Stmt::Return { val: Some(e), .. } => {
            propagate_copies_expr(e, &tr.copies);
            if is_opaque_expr(e) {
                tr.kill_all();
            }
        },
        Stmt::Expr { e, .. } => {
            if let Expr::Assign { l, r, .. } = e {
                let mut deps = HashSet::new();
                names_in(r, &mut deps);
                propagate_copies_expr(r, &tr.copies);
                if let Expr::Ident { name, .. } = &**l {
                    let target = name.name;
                    // 与声明那一臂同一条判据：`s = g0;`（`s` 是 `short`）写进 `s` 的是
                    // 截断后的值，不能把 `s` 登记成「`g0` 那个值现在住在 `s`」。
                    let holds = copy_holds_numbered_value(&l.ty(), &r.ty());
                    // 调用/汇编/语句表达式, 或右值里出现过间接写 ⇒ 名字表不可信。
                    let mut rhs_writes = HashSet::new();
                    collect_expr_writes(r, &mut rhs_writes);
                    let opaque = is_opaque_expr(r) || has_indirect(&rhs_writes);
                    // 同上: 读到 volatile 对象的赋值不得被 CSE/拷贝传播替换。
                    let touches_volatile = deps.iter().any(|n| scope.volatile.contains(n));
                    // 赋值同样可能带隐式转换（`fs = s64;`），变量的值不等于右值表达式的值。
                    // 声明类型查不到（例如匿名/未登记的名字）时保守地不登记。
                    let no_conversion = scope
                        .types
                        .get(target.as_str())
                        .or_else(|| scope.global_types.get(target.as_str()))
                        .is_some_and(|t| *t == r.ty());
                    if !touches_volatile {
                        if let Some(key) = gvn_key_string(r, fenv_access) {
                            if let Some((prev, _)) = tr.avail.get(&key) {
                                **r = ident_expr(prev, r.ty());
                                // 隐式转换后目标变量装的不是被编号的那个值。
                                if holds {
                                    tr.copies.insert(target.to_string().into(), *prev);
                                }
                            } else if holds
                                && no_conversion
                                && !opaque
                                && !deps.contains(target.as_str())
                                && !key_is_bare_constant(&key)
                            {
                                tr.avail
                                    .insert(key, (target.to_string().into(), deps.clone()));
                            }
                        }
                    }
                    // 写入目标后, 任何读过它的条目立刻作废 (顺序: 先入表再杀目标旧值,
                    // 本条自己的新条目依赖集不含 target, 上面已经拦过)。
                    tr.kill_names(&[crate::symbol::Sym::intern(&target)].into_iter().collect());
                    if opaque {
                        tr.kill_all();
                    }
                } else {
                    // `*p = x` / `a[i] = x` / `s.x = y`: 被写对象名字不可知。
                    propagate_copies_expr(e, &tr.copies);
                    tr.kill_all();
                }
            } else {
                propagate_copies_expr(e, &tr.copies);
                let mut written = HashSet::new();
                written_root(e, &mut written);
                if has_indirect(&written) || is_opaque_expr(e) {
                    tr.kill_all();
                } else {
                    tr.kill_names(&written);
                }
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            propagate_copies_expr(cond, &tr.copies);
            let mut cond_writes = HashSet::new();
            written_root(cond, &mut cond_writes);
            if has_indirect(&cond_writes) || is_opaque_expr(cond) {
                tr.kill_all();
            } else {
                tr.kill_names(&cond_writes);
            }
            // 分支里可能改写任何名字: 分支内用副本跑, 结果不外泄, 汇合点整表作废。
            let mut sub = tr.clone();
            gvn_stmt(then_, &mut sub, fenv_access, scope);
            if let Some(el) = else_ {
                let mut sub2 = tr.clone();
                gvn_stmt(el, &mut sub2, fenv_access, scope);
            }
            tr.kill_all();
        },
        Stmt::Block { b, .. } => {
            gvn_block(b, fenv_access, scope);
            // 块内的声明与写入对外可见 (外层同名对象可被改写), 表必须作废。
            tr.kill_all();
        },
        Stmt::While { cond, body, .. } => {
            // 循环条件**每轮都会重求值**，而回边上跑过的正是循环体：体里写过的名字，
            // 它「等于另一个名字」这个事实到第二轮就不成立了。所以必须先按体里的写
            // 把表作废，再改写 cond —— 顺序反了就是静默错值。
            //
            // 现场（`lib/raid6/mktables` 空转 15 小时）：`gfpow()` 里 `gfmul(a, a)`
            // 内联后两个形参从同一个实参拷贝而来 ⇒ `copies[b] = a`；旧实现把它带进
            // `while (b)` 改写成 `while (a)`，而体里 `a` 与 `b` 各自被改写，第二轮起
            // 两者不再相等 ⇒ `b` 归零后条件仍读非零的 `a`，死循环。
            let body_writes = stmt_written_names(body);
            trace_loop_guard(cond, &body_writes, tr);
            if has_indirect(&body_writes) {
                tr.kill_all();
            } else {
                tr.kill_names(&body_writes);
            }
            propagate_copies_expr(cond, &tr.copies);
            let mut cw = HashSet::new();
            written_root(cond, &mut cw);
            if has_indirect(&cw) || is_opaque_expr(cond) {
                tr.kill_all();
            } else {
                tr.kill_names(&cw);
            }
            let mut sub = ValTrack::default();
            gvn_stmt(body, &mut sub, fenv_access, scope);
            tr.kill_all();
        },
        Stmt::Do { body, cond, .. } => {
            let mut sub = ValTrack::default();
            gvn_stmt(body, &mut sub, fenv_access, scope);
            tr.kill_all();
            propagate_copies_expr(cond, &tr.copies);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                // for-init 的声明作用于 cond/step/body，但 AST 把它们包在一个只含
                // 声明的合成块里。`coalesce_block` 只能改写/删除该块内的名字，在
                // 这个块上合并会「删了声明、留下 cond/step/body 里的旧名」——SSA
                // 构建于是把该名当文件作用域符号（见 `gvn_block_impl` 的说明）。
                match &mut **i {
                    Stmt::Block { b, .. } => {
                        gvn_block_impl(b, fenv_access, scope, false);
                        // 与 `Stmt::Block` 臂同一处置：块内的声明与写入对外层可见，
                        // 外层「可用表达式/拷贝」表必须作废。
                        tr.kill_all();
                    },
                    other => gvn_stmt(other, tr, fenv_access, scope),
                }
            }
            // 与 `Stmt::While` 同理：cond 与 step 每轮重求值，体和 step 里的写
            // 先作废，之后才允许把拷贝传播进这两个位置。
            let mut body_writes = stmt_written_names(body);
            if let Some(st) = step {
                collect_expr_writes(st, &mut body_writes);
            }
            if let Some(c) = cond {
                trace_loop_guard(c, &body_writes, tr);
            }
            if has_indirect(&body_writes) {
                tr.kill_all();
            } else {
                tr.kill_names(&body_writes);
            }
            if let Some(c) = cond {
                propagate_copies_expr(c, &tr.copies);
            }
            if let Some(st) = step {
                propagate_copies_expr(st, &tr.copies);
            }
            // 循环体每轮重求值, 携带值使外层表不可信: 体内用全新状态跑。
            let mut sub = ValTrack::default();
            gvn_stmt(body, &mut sub, fenv_access, scope);
            tr.kill_all();
        },
        // 没有专门建模的语句形态（switch / goto / 标签 / asm goto / C++ invoke …）
        // 既可能改写任何名字，也可能改变控制流。以前这里是 `{}`（表原样留着），
        // 于是 switch 之前的「可用表达式/拷贝」被搬到 switch 之后继续用 —— 和
        // 上面那个死循环同一族静默错值。这里一律整表作废：只是少做一些 CSE，
        // 不会改变语义。
        _ => tr.kill_all(),
    }
}

/// 一条语句里被改写的**根对象名**集合（`""` = 名字表达不出来的写）。
///
/// 给循环头的作废判据用：`While`/`For` 的条件是每轮重求值的，体里写过的名字
/// 在第二轮上已经不等于循环开始时的那个值。
fn stmt_written_names(s: &Stmt) -> HashSet<crate::symbol::Sym> {
    let mut w = HashSet::new();
    let mut decl_counts = HashMap::new();
    collect_assignments_stmt(s, &mut w, &mut decl_counts);
    w
}

/// 合并「仅拷贝另一局部变量」且后来没被改过的冗余 decl（虚拟寄存器 coalesce）。
///
/// 成立条件比旧实现写的「不在 assigned 里」严得多, 因为旧 `assigned` 只认
/// `Assign { l: Expr::Ident }` 一种形态, 于是漏了三条改写路径:
///   * `a[i] = x;` / `s.f = x;` 不把根对象 `a`/`s` 记为已写;
///   * `int *p = &acc;` 之后的 `*p = 5;` 改的是 `acc`, 而 `acc` 从未进过 `assigned`;
///   * 来源名可以是**文件作用域对象**, 被调者随时能改它。
/// 三者都会把 `int old = acc;` 合并成 `old`→`acc` 的**活别名** (后续改 `acc` 时 `old`
/// 跟着变), 即与源语义不符的静默错值。本版的判据: 双方都必须是本函数拥有的局部/参数、
/// 都没有被直接赋值 (按根对象名计、含间接写哨兵)、都没有被取址且不是数组。
fn coalesce_block(block: &mut Block, scope: &FnScope) {
    let mut alias: HashMap<crate::symbol::Sym, crate::symbol::Sym> = HashMap::new();
    let mut assigned: HashSet<crate::symbol::Sym> = HashSet::new();
    let mut decl_counts: HashMap<String, u32> = HashMap::new();
    for item in &block.items {
        collect_assignments(item, &mut assigned, &mut decl_counts);
    }
    // 类型比对用的表在 `scope.types`（参数 + 全函数嵌套声明）。旧实现只收本块的
    // Decl，参数查不到就整段跳过比对 —— 那是下面「类型未知 ⇒ 不合并」这条规则
    // 要堵的洞（见 `FnScope::types` 的注释）。
    // 间接写 (`*p = x` / `p->f = x`) 改的是哪个名字 AST 层判不了, 只能把所有被取址
    // 与数组类型的局部一律视为已写。
    let opaque_write = assigned.contains("") || scope.assigned.contains("");
    let stable_copy_source = |n: &str, is_dst: bool| -> bool {
        if !scope.locals.contains(n) || scope.escaped.contains(n) {
            return false;
        }
        if assigned.contains(n) {
            return false;
        }
        // 全函数视角: 目标名在本块之外 (外层循环 step/cond、兄弟块、switch 体)
        // 还被写过 ⇒ 它不是一次性拷贝; 而 dst 的声明会被删, 删错就是悬空局部。
        if scope.assigned.contains(n) {
            return false;
        }
        if opaque_write {
            return false;
        }
        // 目标名在本块被重声明过 ⇒ 它不是「一次性拷贝」。
        !is_dst || decl_counts.get(n).copied().unwrap_or(0) <= 1
    };
    for item in &block.items {
        if let BlockItem::Decl(Decl::Var(v)) = item {
            if let Some(Expr::Ident { name, .. }) = &v.init {
                let dst = v.name.name.as_str();
                let src = name.name.as_str();
                if dst == src {
                    continue;
                }
                if stable_copy_source(dst, true) && stable_copy_source(src, false) {
                    // Don't alias pointer to array/struct/union: array-to-pointer
                    // decay computes address at each use site, but aliasing would
                    // make codegen treat the array name as a pre-computed pointer,
                    // skipping the LEA instruction.
                    // 别名只在**类型完全相同**时成立。旧判据用的是 `mem::discriminant`,
                    // 那只比枚举变体：`int __seg_gs *` 与 `int *` 都是 `Type::Ptr(..)`，
                    // 于是把带段的拷贝目标换成不带段的源名字 —— **pointee 的 QualType
                    // （`__seg_gs` / `const` / `volatile`）跟着消失**。实测后果不是“少一次
                    // 优化”而是错值：-O2 下 `int __seg_gs *lp = p; return *lp;` 发成普通
                    // 地址读写（-O0/-O1 正常），在用户态是 GS base 为 0 所以看不出来，
                    // 在内核 per-cpu 场景就是往错误的内存读写。
                    let src_ty = scope.types.get(src);
                    let dst_ty = scope.types.get(dst);
                    let (Some(s), Some(d)) = (src_ty, dst_ty) else {
                        // 类型未知 ⇒ 不合并。宁可少一次优化，也不能拿“看不到类型”
                        // 当“类型相同”。
                        continue;
                    };
                    if s != d {
                        continue;
                    }
                    alias.insert(crate::symbol::Sym::intern(dst), crate::symbol::Sym::intern(src));
                }
            }
        }
    }
    if alias.is_empty() {
        return;
    }
    // 别名必须一次走到底。每一段单独都过了 `stable_copy_source`，但删声明时是**整张
    // 表一起删**：`b → a → g0` 里若 `b` 只改写一层，它就落在一个声明已被删掉的 `a` 上 ——
    // 名字留在原地而声明没了，后端只能读一个从未写入的栈槽（-O2 实测
    // `int g0 = 70000; int a = g0; int b = a;` 打印 `b = 32768`）。
    // `gvn_block` 的副本表还会把「同一个实参喂给两个形参」的第二份直接折到第一份的
    // 临时名上，于是这里拿到 `__inl$dt -> __inl$vt -> target`；只改一层同样会留下悬空
    // 临时名（`aux(l, t, 255, t, o)` 内联后 `o[1]` 取到垃圾，lua `luaK_patchlist`
    // 因此把 `dtarget` 传成野指针，`fixjump` 报 "control structure too long"）。
    // 判据两侧都要走：类型比对是逐段做的，而 `s != d` 用的是同一个相等关系，
    // 所以链末端与链首的类型必然相同，不必再比一次。
    // 用 `seen` 记走过的节点：自引用和更长的环都无法压平，整条放弃，
    // 交给下面的 retain 保留它的声明。
    let mut closed: HashMap<crate::symbol::Sym, crate::symbol::Sym> =
        HashMap::with_capacity(alias.len());
    for dst in alias.keys() {
        let mut cur = dst;
        let mut seen: HashSet<crate::symbol::Sym> = HashSet::new();
        let mut reached_end = true;
        while let Some(src) = alias.get(cur) {
            if !seen.insert(*cur) {
                reached_end = false; // 成环 ⇒ 整条放弃
                break;
            }
            cur = src;
        }
        if reached_end && cur != dst {
            closed.insert(*dst, *cur);
        }
    }
    let alias = closed;
    if alias.is_empty() {
        return;
    }
    // 原子性: 先在副本上改写, 一旦遇到本重写器覆盖不到的形态就整批丢弃。
    // 「半途改名 + 删声明」就是本函数过去的失效形态: 名字留在原地而它的声明被删,
    // 后端只能把它当外部符号 (`h(3,4)` 编成 `call h` → `undefined reference to 'h'`)。
    // 先在同一访问器上「只判定」（commit=false），通过后再提交（commit=true），
    // 不再 `block.clone()` 一整棵试写。`DCC_GVN_TRIAL_CLONE=1` 保留旧路径。
    if std::env::var_os("DCC_GVN_TRIAL_CLONE").is_some() {
        let mut trial = block.clone();
        if !rewrite_block_aliases(&mut trial, &alias, true) {
            return;
        }
        *block = trial;
    } else {
        if !rewrite_block_aliases(block, &alias, false) {
            return;
        }
        let committed = rewrite_block_aliases(block, &alias, true);
        debug_assert!(committed, "commit pass must agree with the dry-run pass");
    }
    block.items.retain(
        |item| !matches!(item, BlockItem::Decl(Decl::Var(v)) if alias.contains_key(v.name.name.as_str())),
    );
}

/// 在块上应用别名改写; 返回 `false` = 遇到覆盖不到的形态。
/// `commit=false` 时只判定、不改写，供 [`coalesce_block`] 先做整批原子性检查。
fn rewrite_block_aliases(
    b: &mut Block,
    alias: &HashMap<crate::symbol::Sym, crate::symbol::Sym>,
    commit: bool,
) -> bool {
    b.items
        .iter_mut()
        .all(|item| rewrite_item_aliases(item, alias, commit))
}

fn rewrite_item_aliases(
    item: &mut BlockItem,
    alias: &HashMap<crate::symbol::Sym, crate::symbol::Sym>,
    commit: bool,
) -> bool {
    match item {
        BlockItem::Decl(Decl::Var(v)) => v
            .init
            .as_mut()
            .is_none_or(|init| rewrite_expr_aliases(init, alias, commit)),
        BlockItem::Stmt(s) => rewrite_stmt_aliases(s, alias, commit),
        // 嵌套函数定义有自己的作用域, 其体内可能出现被合并的名字 ⇒ 保守放弃。
        BlockItem::Decl(_) => false,
    }
}

fn collect_assignments(
    item: &BlockItem,
    assigned: &mut HashSet<crate::symbol::Sym>,
    decl_counts: &mut HashMap<String, u32>,
) {
    match item {
        BlockItem::Decl(Decl::Var(v)) => {
            *decl_counts.entry(v.name.name.to_string()).or_insert(0) += 1;
            if let Some(init) = &v.init {
                collect_expr_writes(init, assigned);
            }
        },
        BlockItem::Stmt(s) => collect_assignments_stmt(s, assigned, decl_counts),
        _ => {},
    }
}

/// 表达式树里所有「写」的根对象名; 间接写记为空串哨兵。
fn collect_expr_writes(e: &Expr, assigned: &mut HashSet<crate::symbol::Sym>) {
    match e {
        Expr::Assign { l, r, .. } => {
            written_root_chain(l, assigned);
            collect_expr_writes(r, assigned);
        },
        Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => {
            written_root_chain(inner, assigned);
            collect_expr_writes(inner, assigned);
        },
        Expr::Binop { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_expr_writes(l, assigned);
            collect_expr_writes(r, assigned);
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::AddrOf { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. }
        | Expr::AlignofExpr { e: inner, .. } => collect_expr_writes(inner, assigned),
        Expr::Member { expr: base, .. } => collect_expr_writes(base, assigned),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_expr_writes(cond, assigned);
            collect_expr_writes(then_, assigned);
            collect_expr_writes(else_, assigned);
        },
        Expr::Call { callee, args, .. } => {
            collect_expr_writes(callee, assigned);
            for a in args {
                collect_expr_writes(a, assigned);
            }
        },
        _ => {},
    }
}

fn collect_assignments_stmt(
    s: &Stmt,
    assigned: &mut HashSet<crate::symbol::Sym>,
    decl_counts: &mut HashMap<String, u32>,
) {
    match s {
        Stmt::Expr { e, .. } => collect_expr_writes(e, assigned),
        Stmt::Return { val: Some(e), .. } => collect_expr_writes(e, assigned),
        Stmt::Block { b, .. } => {
            for sub in &b.items {
                collect_assignments(sub, assigned, decl_counts);
            }
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_expr_writes(cond, assigned);
            collect_assignments_stmt(then_, assigned, decl_counts);
            if let Some(e) = else_ {
                collect_assignments_stmt(e, assigned, decl_counts);
            }
        },
        Stmt::While { cond, body, .. } => {
            collect_expr_writes(cond, assigned);
            collect_assignments_stmt(body, assigned, decl_counts);
        },
        Stmt::Do { body, cond, .. } => {
            collect_assignments_stmt(body, assigned, decl_counts);
            collect_expr_writes(cond, assigned);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_assignments_stmt(i, assigned, decl_counts);
            }
            if let Some(c) = cond {
                collect_expr_writes(c, assigned);
            }
            if let Some(st) = step {
                collect_expr_writes(st, assigned);
            }
            collect_assignments_stmt(body, assigned, decl_counts);
        },
        Stmt::Label { stmt, .. } => collect_assignments_stmt(stmt, assigned, decl_counts),
        Stmt::Switch { expr, cases, .. } => {
            collect_expr_writes(expr, assigned);
            for c in cases {
                for sub in &c.body.items {
                    collect_assignments(sub, assigned, decl_counts);
                }
            }
        },
        _ => {},
    }
}

/// 语句层的别名改写。返回 `false` = 该形态本重写器覆盖不到, 调用方必须丢弃整批改写。
///
/// 为什么必须把「覆盖不到」显式上报而不是 `_ => {}` 静默跳过: 跳过一个含变量引用的
/// 子树, 等于让那个名字继续用旧名, 而它的声明已被本次合并删掉 —— 未声明的名字在
/// 后端只能按外部符号处理。旧实现完全没有 `Expr::Call` 分支, 于是
/// `int (*h)(int,int) = add;` 被合并后 `h(3,4)` 里的 `h` 没改名 → `undefined reference
/// to 'h'` (带同名全局符号时则静默错跳)。
fn rewrite_stmt_aliases(
    s: &mut Stmt,
    alias: &HashMap<crate::symbol::Sym, crate::symbol::Sym>,
    commit: bool,
) -> bool {
    match s {
        Stmt::Expr { e, .. } => rewrite_expr_aliases(e, alias, commit),
        Stmt::Return { val, .. } => val
            .as_mut()
            .is_none_or(|e| rewrite_expr_aliases(e, alias, commit)),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            rewrite_expr_aliases(cond, alias, commit)
                && rewrite_stmt_aliases(then_, alias, commit)
                && else_
                    .as_mut()
                    .is_none_or(|e| rewrite_stmt_aliases(e, alias, commit))
        },
        Stmt::Block { b, .. } => rewrite_block_aliases(b, alias, commit),
        Stmt::While { cond, body, .. } => {
            rewrite_expr_aliases(cond, alias, commit) && rewrite_stmt_aliases(body, alias, commit)
        },
        Stmt::Do { body, cond, .. } => {
            rewrite_stmt_aliases(body, alias, commit) && rewrite_expr_aliases(cond, alias, commit)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_mut()
                .is_none_or(|i| rewrite_stmt_aliases(i, alias, commit))
                && cond
                    .as_mut()
                    .is_none_or(|c| rewrite_expr_aliases(c, alias, commit))
                && step
                    .as_mut()
                    .is_none_or(|st| rewrite_expr_aliases(st, alias, commit))
                && rewrite_stmt_aliases(body, alias, commit)
        },
        // 标签名与变量名不在同一命名空间, 只递归其内嵌语句。
        Stmt::Label { stmt, .. } => rewrite_stmt_aliases(stmt, alias, commit),
        Stmt::Switch { expr, cases, .. } => {
            rewrite_expr_aliases(expr, alias, commit)
                && cases.iter_mut().all(|c| {
                    c.val
                        .as_mut()
                        .is_none_or(|v| rewrite_expr_aliases(v, alias, commit))
                        && c.range_end
                            .as_mut()
                            .is_none_or(|v| rewrite_expr_aliases(v, alias, commit))
                        && rewrite_block_aliases(&mut c.body, alias, commit)
                })
        },
        Stmt::GotoIndirect { expr, .. } => rewrite_expr_aliases(expr, alias, commit),
        // 不含变量引用的控制流形态。
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. }
        | Stmt::Goto { .. } => true,
        // asm 的操作数按字符串约定、EH 交接与落地垫的名字语义特殊 ⇒ 不改写。
        Stmt::AsmGoto { .. } | Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => false,
    }
}

fn rewrite_expr_aliases(
    e: &mut Expr,
    alias: &HashMap<crate::symbol::Sym, crate::symbol::Sym>,
    commit: bool,
) -> bool {
    match e {
        Expr::Ident { name, .. } => {
            if let Some(target) = alias.get(name.name.as_str()) {
                if commit {
                    name.name = *target;
                }
            }
            true
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            rewrite_expr_aliases(l, alias, commit) && rewrite_expr_aliases(r, alias, commit)
        },
        Expr::Unary { e: inner, .. }
        | Expr::Cast { e: inner, .. }
        | Expr::Real { e: inner, .. }
        | Expr::Imag { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::AddrOf { e: inner, .. }
        | Expr::SizeofExpr { e: inner, .. }
        | Expr::AlignofExpr { e: inner, .. }
        | Expr::PostInc { e: inner, .. }
        | Expr::PostDec { e: inner, .. }
        | Expr::PreInc { e: inner, .. }
        | Expr::PreDec { e: inner, .. } => rewrite_expr_aliases(inner, alias, commit),
        Expr::Member { expr: base, .. } => rewrite_expr_aliases(base, alias, commit),
        Expr::Index { arr, idx, .. } => {
            rewrite_expr_aliases(arr, alias, commit) && rewrite_expr_aliases(idx, alias, commit)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            rewrite_expr_aliases(cond, alias, commit)
                && rewrite_expr_aliases(then_, alias, commit)
                && rewrite_expr_aliases(else_, alias, commit)
        },
        // 关键补漏: 经函数指针变量的调用 —— 被调者与每个实参都可能是被合并的名字。
        Expr::Call { callee, args, .. } => {
            rewrite_expr_aliases(callee, alias, commit)
                && args
                    .iter_mut()
                    .all(|a| rewrite_expr_aliases(a, alias, commit))
        },
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            indices
                .iter_mut()
                .all(|i| rewrite_expr_aliases(i, alias, commit))
        },
        // 字面量形态不引用变量。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => true,
        // 其余形态 (asm 表达式 / 复合字面量与指定初始化 / 语句表达式 / 变参 /
        // 标签地址 / 将来新增的形态) 一律当覆盖不到 ⇒ 整批改写作废。
        _ => false,
    }
}

fn propagate_copies_expr(e: &mut Expr, copies: &HashMap<crate::symbol::Sym, crate::symbol::Sym>) {
    match e {
        Expr::Ident { name, .. } => {
            if let Some(src) = copies.get(name.name.as_str()) {
                name.name = *src;
            }
        },
        Expr::Binop { l, r, .. } => {
            propagate_copies_expr(l, copies);
            propagate_copies_expr(r, copies);
        },
        Expr::Unary { e: inner, .. } => propagate_copies_expr(inner, copies),
        Expr::Assign { l, r, .. } => {
            propagate_copies_expr(l, copies);
            propagate_copies_expr(r, copies);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            propagate_copies_expr(cond, copies);
            propagate_copies_expr(then_, copies);
            propagate_copies_expr(else_, copies);
        },
        Expr::Cast { e: inner, .. } => propagate_copies_expr(inner, copies),
        Expr::Index { arr, idx, .. } => {
            propagate_copies_expr(arr, copies);
            propagate_copies_expr(idx, copies);
        },
        _ => {},
    }
}

/// 「这个值现在住在这个变量里」什么时候为真。
///
/// 键的类型来自**被编号的那个表达式**（源值的表示），而被登记进 `avail`/`copies` 的那个是
/// **目的变量**。一次赋值在两者之间做过 [conv]（`short s = g0;`、`_Complex float cf = cd;`、
/// `_Bool b = i;`）时，变量里装的是转换后的**另一个值**：字节宽度、精度、连 0/1 都可能不同。
/// 把目的变量当成源值的住址，后面同键的读就会按源的类型去读那个窄槽 ——
/// 实测 `int g0 = 70000; short s = g0; int c = g0;` 在 `-O2` 得 `c = 4464`，`_Complex`
/// 那一族则是按 16 字节去读一对 `float`（`8.00000` / `-nan`）。
/// SSA 层同一条判据见 `crate::ssa::passes::ValueNumber`。
fn copy_holds_numbered_value(dst_ty: &Type, numbered_ty: &Type) -> bool {
    type_tag(dst_ty) == type_tag(numbered_ty)
}

/// 值编号的键。**必须携带结果类型**: 旧键只记运算与操作数, 于是
/// `long b = x + y;` 与 `int a = x + y;` 得到同一个键, `b` 被替换成 `a` 后按 `int`
/// 记账, 高于 32 位的结果直接截断。类型串由 `Type::identity_tag` 给出（确定、有界）,
/// 不引入新的哈希轴。
fn gvn_key_string(e: &Expr, fenv_access: bool) -> Option<String> {
    // Volatile expressions must not be CSE'd
    if crate::ast::type_has_volatile(&e.ty()) {
        return None;
    }
    let inner = gvn_key_inner(e, fenv_access)?;
    Some(format!("{}#{}", inner, type_tag(&e.ty())?))
}

/// 类型标签: 只需「同类型同标签、不同类型不同标签」。
///
/// 这里走 `Type::identity_tag` 而不是派生 `Debug`：`Debug` 会把聚合类型的字段树整棵
/// 展开，而内核里 `struct page` 这类类型是一张共享 DAG，展开后每层翻倍 —— 实测单个
/// 类型串申请 3.4 GB，`format!` 当场分配失败（表现为整个 TU 被 OOM 杀掉）。
/// 身份串给不出时（匿名聚合过大/成环）返回 `None`，本次值编号作废。
fn type_tag(ty: &Type) -> Option<String> {
    ty.identity_tag()
}

/// 纯常量键 (`i:<值>`) 不能作为「已算出它的变量」入表: 常量本身已经是
/// 最廉价的形式, 把它换成一个装在变量里的常量既无收益, 又多一条依赖内存生命期的
/// 正确性负担 (`int acc = 0; int s = 0;` 被改写成 `int s = acc;`)。运算内部的常量仍
/// 照常参与编号 (`x + 1` 这类复合键可以入表)。
fn key_is_bare_constant(key: &str) -> bool {
    key.starts_with("i:")
}

fn gvn_key_inner(e: &Expr, fenv_access: bool) -> Option<String> {
    match e {
        Expr::Int { v, .. } => Some(format!("i:{v}")),
        Expr::Ident { name, .. } => Some(format!("v:{}", name.name)),
        // FENV_ACCESS ON 时浮点运算不得 CSE (舍入模式/异常标志可能因环境
        // 修改而不同); 整数纯运算仍可参与值编号.
        Expr::Binop { op, l, r, ty, .. }
            if is_gvn_pure_op(*op)
                && (!fenv_access
                    || !matches!(ty, Type::Float | Type::Double | Type::LongDouble)) =>
        {
            Some(format!(
                "b:{op:?}:{}:{}",
                gvn_key_string(l, fenv_access)?,
                gvn_key_string(r, fenv_access)?
            ))
        },
        Expr::Unary { op, e: inner, .. } => {
            Some(format!("u:{op:?}:{}", gvn_key_string(inner, fenv_access)?))
        },
        _ => None,
    }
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

fn ident_expr(name: &str, ty: Type) -> Expr {
    use crate::diagnostics::Span;
    Expr::Ident {
        name: crate::ast::Ident {
            name: name.to_string().into(),
            span: Span::point("gvn", 1, 1),
        },
        span: Span::point("gvn", 1, 1),
        ty,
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
            arena: crate::node_pool::NodePool::default(),
            decls: vec![Decl::Func(Box::new(FuncDecl {
                ret_ty: int_ty(),
                name: Ident {
                    name: "f".into(),
                    span: sp.clone(),
                },
                params: vec![],
                body: Some(Block {
                    items: vec![
                        BlockItem::Decl(Decl::Var(Box::new(crate::ast::VarDecl {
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
                            home: None,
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
                        }))),
                        BlockItem::Decl(Decl::Var(Box::new(crate::ast::VarDecl {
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
                            home: None,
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
                        }))),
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
                nonnull_params: Vec::new(),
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
            }))],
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

    /// D346：别名表必须**一次走到链头**，而不是只解一层。
    ///
    /// `g0 ← 常量`、`aa ← g0`、`bb ← aa` 三段各自都过了闸门，而删声明是整张表一起删。
    /// 只解一层时 `bb` 的每个使用点被改写成 `aa` —— 同一趟改写不会再把 `aa` 换成 `g0`，
    /// 而 `aa` 的声明正在这一趟里被删掉：名字留在原地而声明没了，后端只能读一个从未
    /// 写入的栈槽（实测 -O2 下 `int g0 = 70000; int aa = g0; int bb = aa;` 打印
    /// `bb = 32768`，`printf` 的那个参数读的是 `-0x68(%r13)`）。
    #[test]
    fn coalesce_rewrites_alias_chain_to_its_end() {
        let (prog, _d) = crate::parser::parse(
            b"int f(void){ int g0 = 70000; int aa = g0; int bb = aa; return bb + aa + g0; }",
            "t.c",
        );
        let (mut module, _) = ir::lower(prog).expect("lower");
        run(&mut module, 2);
        let body = match &module.source().decls[0] {
            Decl::Func(f) => f.body.as_ref().unwrap(),
            _ => panic!("func"),
        };
        let decls: Vec<&str> = body
            .items
            .iter()
            .filter_map(|it| match it {
                BlockItem::Decl(Decl::Var(v)) => Some(v.name.name.as_str()),
                _ => None,
            })
            .collect();
        let text = format!("{:?}", body);
        assert_eq!(decls, vec!["g0"], "两段冗余拷贝应一起消掉：{text}");
        assert!(
            !text.contains("\"aa\"") && !text.contains("\"bb\""),
            "别名链只解一层就会把使用点留在一个已被删除的名字上：{text}"
        );
    }

    /// 取一段源码里某个函数的「地址逸出」集。
    fn escapes(src: &str, fname: &str) -> Vec<String> {
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        for decl in prog.decls.iter() {
            if let Decl::Func(f) = decl {
                if f.name.name == fname {
                    let b = f.body.as_ref().expect("body");
                    let mut v: Vec<String> = addr_escaped_names(b).into_iter().collect();
                    v.sort();
                    return v;
                }
            }
        }
        panic!("找不到函数 {fname}");
    }

    /// 逸出收集必须覆盖每一种可以携带 `&x` 的表达式形态。
    ///
    /// 语句表达式、复合字面量/初始化列表、内联汇编操作数、va_arg 这几个变体以前
    /// 全部落在 walker 的 `_ => {}` 里**静默不递归**：GVN 因此把被取址的变量当成
    /// 可合并，后端也因此给它留下 `register asm` 绑定（两者都是静默错值）。
    /// 反向对照（不取址时必须为空）同样必要：否则「一律认为逸出」也能让上面全绿。
    #[test]
    fn addr_escaped_names_covers_every_escape_shape() {
        assert_eq!(escapes("int f(void){ int x; return (int)(long)&x; }\n", "f"), ["x"]);
        assert_eq!(
            escapes("int f(void){ int a[4]; return (int)(long)&a[1]; }\n", "f"),
            ["a"],
            "下标的根对象才是逸出的那个"
        );
        assert_eq!(
            escapes("struct S{int g;};\nint f(void){ struct S s; return (int)(long)&s.g; }\n", "f"),
            ["s"]
        );
        assert_eq!(
            escapes("int f(void){ int x; ({ int *p = &x; *p; }); return 0; }\n", "f"),
            ["x"],
            "语句表达式里的 &x 不得漏报"
        );
        assert_eq!(
            escapes("int f(int v){ int x; __asm__ volatile(\"\" : : \"m\"(x)); return v; }\n", "f"),
            ["x"],
            "asm 内存约束操作数 = 把对象地址交出去"
        );
        assert_eq!(
            escapes(
                "int f(void){ int x; int *q = (int *[]){ &x }[0]; return (int)(long)q; }\n",
                "f"
            ),
            ["x"],
            "复合字面量的初始化式里也得递归"
        );
        // N8：嵌套函数体里的 `&acc` 也是对外层对象的逸出。后端以前为了这件事自己手写
        // 一份递归，于是同一个事实有两套判据，而弱的那一套决定产物（GVN 看不见就把 `acc`
        // 当可合并的临时值）。现在递归住在判据本身里，后端只递一次入口 —— 这一行就是
        // 那次「删副本不留缺口」的替换证明。（用 `*(&acc) = 1` 而不是 `use(&acc)`：
        // 前者不需要额外声明，不会被「隐式声明」的语义错误抢在断言之前。）
        assert_eq!(
            escapes(
                "int outer(void){ int acc = 0; auto void f(void){ *(&acc) = 1; } f(); return acc; }\n",
                "outer"
            ),
            ["acc"],
            "嵌套函数体里的 &acc 不得漏报"
        );
        // 反向对照：没有任何逸出时集合必须为空。
        assert!(
            escapes("int f(void){ int x = 1; return x + 1; }\n", "f").is_empty(),
            "不取址时不得报逸出"
        );
    }
}
