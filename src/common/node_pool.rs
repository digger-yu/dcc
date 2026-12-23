// src/node_pool.rs - Typed AST node arena
//
// 解析阶段大量创建小节点, 默认 Box/Vec/String 分配开销大.
// 把每种 AST 节点按 variant 类型分桶放在连续向量中, 减少分配次数并改善缓存局部性.
//
// 这是 ADDITIVE 基础设施 - 不改变现有 Expr / Stmt / Decl / Program 类型.

use crate::ast::{Decl, Expr, ExprId, Stmt};
use crate::slab::StableSlab;

/// `ExprId` 的位布局：高 6 位是 variant 桶号（当前 0..34，留到 63），
/// 低 26 位是桶内线性下标（最多 67,108,863 个节点/桶）。
/// 这样单个 `u32` 就能定位 `NodePool` 里的节点，不必再引入第二套 arena。
const POOL_BITS: u32 = 6;
const NODE_MASK: u32 = (1 << (32 - POOL_BITS)) - 1;
const MAX_BUCKETS: u32 = (1 << POOL_BITS) - 1;

#[inline]
fn pack(pool_id: u32, node_id: u32) -> ExprId {
    assert!(pool_id <= MAX_BUCKETS, "ExprId 桶号溢出");
    assert!(node_id <= NODE_MASK, "ExprId 节点号溢出");
    ExprId((pool_id << (32 - POOL_BITS)) | node_id)
}

#[inline]
fn unpack(id: ExprId) -> (u32, u32) {
    (id.0 >> (32 - POOL_BITS), id.0 & NODE_MASK)
}

/// 表达式节点 handle: pool_id 指向 variant 桶, node_id 指向桶内位置.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PooledExpr {
    pub pool_id: u32,
    pub node_id: u32,
}

/// 语句节点 handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PooledStmt {
    pub pool_id: u32,
    pub node_id: u32,
}

/// 声明节点 handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PooledDecl {
    pub pool_id: u32,
    pub node_id: u32,
}

/// 按 Expr variant 类型分桶的内部表达.
///
/// P5 准入条件 1：桶必须是**页式只追加 slab**，不能用 `Vec<Vec<T>>` ——
/// 后者扩容会搬移元素，令已经发出去的引用 / `Arc<FuncDecl>` 里的句柄失效。
type ExprBuckets = Vec<StableSlab<Expr>>;
type StmtBuckets = Vec<StableSlab<Stmt>>;
type DeclBuckets = Vec<StableSlab<Decl>>;

/// 通用 AST 节点 arena. 每种节点类型 (Expr / Stmt / Decl) 按 variant 分桶存储.
///
/// 按 variant 分桶是为了让同桶节点大小相近、cache 局部性更好；桶内部改用
/// `StableSlab`（`docs/design/alloc-arena-interning-plan.md` §3.2 的页式 `Vec<Box<[T; 256]>>` 协议）保证：
///
/// - 节点地址在 arena 存活期间**永不改变**，优化期可 `get_*_mut` 原地写；
/// - 句柄是裸 `u32`，无 lifetime，可跨 pass 传递；
/// - arena 必须被 `Program` **owned**，句柄不得存进跨 arena 存活的容器
///   （全局表、`Arc<FuncDecl>` 字段、序列化输出）。目前本 arena 是 ADDITIVE
///   基础设施，尚未接入 `Program`，因此不存在跨 arena 句柄。
///
/// 只读共享（并行发射）需要 `&NodePool: Sync`；`StableSlab` 在 `T: Sync`
/// 时自动 `Sync`，不再需要手写 `unsafe impl`。
#[derive(Debug, Default, Clone)]
pub struct NodePool {
    exprs: ExprBuckets,
    stmts: StmtBuckets,
    decls: DeclBuckets,
}

impl NodePool {
    /// 创建空 arena. 保留 `cap` 参数仅为 API 一致 (未来可预分配桶容量).
    /// 当前实现按需懒建桶, 行为上等价于空 arena.
    pub fn with_capacity(cap: usize) -> Self {
        let _ = cap;
        Self::default()
    }

    /// 分配一个表达式, 返回 handle.
    pub fn alloc_expr(&mut self, e: Expr) -> PooledExpr {
        let pool_id = bucket_id(&e);
        while self.exprs.len() <= pool_id as usize {
            self.exprs.push(StableSlab::default());
        }
        let node_id = self.exprs[pool_id as usize].alloc(e);
        PooledExpr { pool_id, node_id }
    }

    /// 分配一个语句, 返回 handle.
    pub fn alloc_stmt(&mut self, s: Stmt) -> PooledStmt {
        let pool_id = stmt_bucket_id(&s);
        while self.stmts.len() <= pool_id as usize {
            self.stmts.push(StableSlab::default());
        }
        let node_id = self.stmts[pool_id as usize].alloc(s);
        PooledStmt { pool_id, node_id }
    }

    /// 分配一个声明, 返回 handle.
    pub fn alloc_decl(&mut self, d: Decl) -> PooledDecl {
        let pool_id = decl_bucket_id(&d);
        while self.decls.len() <= pool_id as usize {
            self.decls.push(StableSlab::default());
        }
        let node_id = self.decls[pool_id as usize].alloc(d);
        PooledDecl { pool_id, node_id }
    }

    /// 分配表达式并直接返回打包后的 `ExprId`（5-a 用的句柄）。
    pub fn alloc_expr_id(&mut self, e: Expr) -> ExprId {
        let pool_id = bucket_id(&e);
        let node_id = self.alloc_expr(e);
        pack(pool_id, node_id.node_id)
    }

    /// 通过 `ExprId` 取不可变引用。
    pub fn get_expr_by_id(&self, id: ExprId) -> &Expr {
        let (pool_id, node_id) = unpack(id);
        self.exprs[pool_id as usize]
            .get(node_id)
            .expect("ExprId: slab 句柄越界")
    }

    /// 通过 `ExprId` 原地取可变引用（优化 pass 用）。
    pub fn get_expr_by_id_mut(&mut self, id: ExprId) -> &mut Expr {
        let (pool_id, node_id) = unpack(id);
        self.exprs[pool_id as usize]
            .get_mut(node_id)
            .expect("ExprId: slab 句柄越界")
    }

    /// 通过 handle 取回表达式的不可变引用.
    /// 若 handle 越界则 panic, 与标准容器越界行为一致.
    pub fn get_expr(&self, h: PooledExpr) -> &Expr {
        self.exprs[h.pool_id as usize]
            .get(h.node_id)
            .expect("PooledExpr: slab 句柄越界")
    }

    /// 原地取表达式的可变引用（优化 pass 需要）。
    pub fn get_expr_mut(&mut self, h: PooledExpr) -> &mut Expr {
        self.exprs[h.pool_id as usize]
            .get_mut(h.node_id)
            .expect("PooledExpr: slab 句柄越界")
    }

    /// 通过 handle 取回语句的不可变引用.
    pub fn get_stmt(&self, h: PooledStmt) -> &Stmt {
        self.stmts[h.pool_id as usize]
            .get(h.node_id)
            .expect("PooledStmt: slab 句柄越界")
    }

    /// 原地取语句的可变引用。
    pub fn get_stmt_mut(&mut self, h: PooledStmt) -> &mut Stmt {
        self.stmts[h.pool_id as usize]
            .get_mut(h.node_id)
            .expect("PooledStmt: slab 句柄越界")
    }

    /// 通过 handle 取回声明的不可变引用.
    pub fn get_decl(&self, h: PooledDecl) -> &Decl {
        self.decls[h.pool_id as usize]
            .get(h.node_id)
            .expect("PooledDecl: slab 句柄越界")
    }

    /// 原地取声明的可变引用。
    pub fn get_decl_mut(&mut self, h: PooledDecl) -> &mut Decl {
        self.decls[h.pool_id as usize]
            .get_mut(h.node_id)
            .expect("PooledDecl: slab 句柄越界")
    }

    /// 返回当前已分配的表达式总数 (跨所有 variant 桶).
    pub fn expr_count(&self) -> usize {
        self.exprs.iter().map(|b| b.len()).sum()
    }

    /// 已分配的 slab 页数（诊断用，验证页式协议确实生效）。
    pub fn page_count(&self) -> usize {
        let exprs: usize = self.exprs.iter().map(|b| b.page_count()).sum();
        let stmts: usize = self.stmts.iter().map(|b| b.page_count()).sum();
        let decls: usize = self.decls.iter().map(|b| b.page_count()).sum();
        exprs + stmts + decls
    }

    /// 返回当前已分配的语句总数.
    pub fn stmt_count(&self) -> usize {
        self.stmts.iter().map(|b| b.len()).sum()
    }

    /// 返回当前已分配的声明总数.
    pub fn decl_count(&self) -> usize {
        self.decls.iter().map(|b| b.len()).sum()
    }
}

// 内部: variant -> bucket id 映射
// 用手工编号 (而非 std::mem::discriminant) 是为了:
//   1. 不依赖运行时内存地址 (PIE/ASLR 下稳定)
//   2. 桶 id 在序列化/日志中可读
//   3. 未来若 discriminant 顺序变化, 这里可独立调整而不影响 handle 兼容性 (handle 由
//      (pool_id, node_id) 组成, 同一进程内可任意重排).

#[allow(unreachable_patterns)]
fn bucket_id(e: &Expr) -> u32 {
    match e {
        Expr::Int { .. } => 0,
        Expr::Float { .. } => 1,
        Expr::ComplexLit { .. } | Expr::ComplexIntLit { .. } => 2,
        Expr::Real { .. } => 3,
        Expr::Imag { .. } => 4,
        Expr::String { .. } => 5,
        Expr::Char { .. } => 6,
        Expr::Ident { .. } => 7,
        Expr::Binop { .. } => 8,
        Expr::Unary { .. } => 9,
        Expr::Call { .. } => 10,
        Expr::Assign { .. } => 11,
        Expr::Cond { .. } => 12,
        Expr::Cast { .. } => 13,
        Expr::SizeofTy { .. } => 14,
        Expr::SizeofExpr { .. } => 15,
        Expr::Index { .. } => 16,
        Expr::Member { .. } => 17,
        Expr::AddrOf { .. } => 18,
        Expr::Deref { .. } => 19,
        Expr::PostInc { .. } => 20,
        Expr::PostDec { .. } => 21,
        Expr::PreInc { .. } => 22,
        Expr::PreDec { .. } => 23,
        Expr::CompoundLit { .. } => 24,
        Expr::InitList { .. } => 25,
        Expr::AlignofTy { .. } => 26,
        Expr::AlignofExpr { .. } => 27,
        Expr::StmtExpr { .. } => 28,
        Expr::Comma { .. } => 29,
        Expr::AsmExpr { .. } => 30,
        Expr::LabelAddr { .. } => 31,
        Expr::VaArg { .. } => 32,
        Expr::Offsetof { .. } => 33,
        _ => 34, // 兜底: 未来新增 variant 也能工作 (落到公共桶)
    }
}

#[allow(unreachable_patterns)]
fn stmt_bucket_id(s: &Stmt) -> u32 {
    match s {
        Stmt::Return { .. } => 0,
        Stmt::Expr { .. } => 1,
        Stmt::If { .. } => 2,
        Stmt::While { .. } => 3,
        Stmt::Do { .. } => 4,
        Stmt::For { .. } => 5,
        Stmt::Block { .. } => 6,
        Stmt::Break { .. } => 7,
        Stmt::Continue { .. } => 8,
        Stmt::Goto { .. } => 9,
        Stmt::GotoIndirect { .. } => 10,
        Stmt::Label { .. } => 11,
        Stmt::Switch { .. } => 12,
        Stmt::AsmGoto { .. } => 13,
        Stmt::Fallthrough { .. } => 14,
        _ => 15, // 兜底
    }
}

#[allow(unreachable_patterns)]
fn decl_bucket_id(d: &Decl) -> u32 {
    match d {
        Decl::Var(_) => 0,
        Decl::Func(_) => 1,
        Decl::StructDef(_) => 2,
        Decl::UnionDef(_) => 3,
        Decl::EnumDef(_) => 4,
        Decl::Typedef { .. } => 5,
        Decl::GlobalAsm { .. } => 6,
        _ => 7, // 兜底
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Decl, Expr, Ident, Stmt, Type, VarDecl};
    use crate::diagnostics::Span;
    use std::sync::Arc;

    fn dummy_span() -> Span {
        Span::point("test", 0, 0)
    }

    fn make_int_expr(v: i64) -> Expr {
        Expr::Int {
            v: v as i128,
            span: dummy_span(),
            ty: Type::Int,
        }
    }

    fn make_return_stmt() -> Stmt {
        Stmt::Return {
            val: Some(make_int_expr(0)),
            span: dummy_span(),
        }
    }

    #[test]
    fn default_is_empty() {
        let pool = NodePool::default();
        assert_eq!(pool.expr_count(), 0);
        assert_eq!(pool.stmt_count(), 0);
        assert_eq!(pool.decl_count(), 0);
    }

    #[test]
    fn with_capacity_is_empty() {
        let pool = NodePool::with_capacity(16);
        assert_eq!(pool.expr_count(), 0);
        assert_eq!(pool.stmt_count(), 0);
        assert_eq!(pool.decl_count(), 0);
    }

    #[test]
    fn alloc_expr_then_get_returns_same() {
        let mut pool = NodePool::default();
        let e = make_int_expr(42);
        let h = pool.alloc_expr(e.clone());
        let got = pool.get_expr(h);
        // Expr 不实现 PartialEq, 用字段访问验证.
        match (got, &e) {
            (Expr::Int { v: a, .. }, Expr::Int { v: b, .. }) => assert_eq!(a, b),
            _ => panic!("expected Int variant"),
        }
    }

    #[test]
    fn alloc_many_exprs_works() {
        let mut pool = NodePool::default();
        let mut handles = Vec::new();
        for i in 0..1000 {
            handles.push(pool.alloc_expr(make_int_expr(i as i64)));
        }
        assert_eq!(pool.expr_count(), 1000);
        for (i, h) in handles.iter().enumerate() {
            if let Expr::Int { v, .. } = pool.get_expr(*h) {
                assert_eq!(*v, i as i128);
            } else {
                panic!("expected Int variant");
            }
        }
    }

    #[test]
    fn expr_count_reflects_allocations() {
        let mut pool = NodePool::default();
        assert_eq!(pool.expr_count(), 0);
        pool.alloc_expr(make_int_expr(1));
        assert_eq!(pool.expr_count(), 1);
        pool.alloc_expr(make_int_expr(2));
        assert_eq!(pool.expr_count(), 2);
    }

    #[test]
    fn stmt_alloc_and_get() {
        let mut pool = NodePool::default();
        let s = make_return_stmt();
        let h = pool.alloc_stmt(s.clone());
        let got = pool.get_stmt(h);
        // Stmt 不实现 PartialEq, 用字段访问验证.
        match (got, &s) {
            (Stmt::Return { val: a, .. }, Stmt::Return { val: b, .. }) => {
                assert!(a.is_some());
                assert!(b.is_some());
            },
            _ => panic!("expected Return variant"),
        }
        assert_eq!(pool.stmt_count(), 1);
    }

    #[test]
    fn decl_alloc_and_get() {
        let mut pool = NodePool::default();
        let d = Decl::Var(Box::new(VarDecl {
            ty: Type::Int,
            name: Ident {
                name: "x".to_string().into(),
                span: dummy_span(),
            },
            init: None,
            span: dummy_span(),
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
            no_sanitize: Vec::new(),
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: crate::ast::QualifierFlags::default(),
            addr_space: crate::ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }));
        let h = pool.alloc_decl(d.clone());
        let got = pool.get_decl(h);
        // Decl 不实现 PartialEq, 用字段访问验证.
        match (got, &d) {
            (Decl::Var(a), Decl::Var(b)) => {
                assert_eq!(a.name.name, b.name.name);
                assert!(matches!(a.ty, Type::Int));
            },
            _ => panic!("expected Var variant"),
        }
        assert_eq!(pool.decl_count(), 1);
    }

    #[test]
    fn send_sync_bounds() {
        fn assert_send<T: Send>() {}
        fn assert_sync<T: Sync>() {}
        assert_send::<NodePool>();
        assert_sync::<NodePool>();
    }

    #[test]
    fn handles_survive_slab_page_growth() {
        let mut pool = NodePool::default();
        let h = pool.alloc_expr(make_int_expr(7));
        let addr = pool.get_expr(h) as *const Expr as usize;
        // 跨过一整页（256 个同 variant 节点）再取，地址必须不变。
        for i in 0..crate::slab::DEFAULT_PAGE_SIZE + 8 {
            pool.alloc_expr(make_int_expr(i as i64));
        }
        assert!(pool.page_count() >= 2, "必须真的分配了新页");
        assert_eq!(pool.get_expr(h) as *const Expr as usize, addr);
        match pool.get_expr(h) {
            Expr::Int { v, .. } => assert_eq!(*v, 7),
            _ => panic!("expected Int variant"),
        }
    }

    #[test]
    fn get_expr_mut_writes_in_place() {
        let mut pool = NodePool::default();
        let h = pool.alloc_expr(make_int_expr(1));
        let addr = pool.get_expr(h) as *const Expr as usize;
        if let Expr::Int { v, .. } = pool.get_expr_mut(h) {
            *v = 42;
        }
        assert_eq!(pool.get_expr(h) as *const Expr as usize, addr);
        match pool.get_expr(h) {
            Expr::Int { v, .. } => assert_eq!(*v, 42),
            _ => panic!("expected Int variant"),
        }
    }

    #[test]
    fn arc_func_decl_coexists_with_arena_growth() {
        // `docs/design/alloc-arena-interning-plan.md` §3.2 点名的冲突场景：`Arc<FuncDecl>` 被内联表长期持有，
        // 同时 arena 继续追加节点。若桶扩容会搬移，pool 侧的地址就会变。
        let (prog, diags) = crate::parser::parse(b"int f(void){ return 1; }", "t.c");
        assert!(diags.is_empty(), "测试输入不应产生诊断");
        let fd = prog
            .decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) => Some((**f).clone()),
                _ => None,
            })
            .expect("应解析出一个函数");

        let shared = Arc::new(fd.clone());
        let mut pool = NodePool::default();
        let h = pool.alloc_decl(Decl::Func(Box::new(fd)));
        let addr = pool.get_decl(h) as *const Decl as usize;

        for _ in 0..crate::slab::DEFAULT_PAGE_SIZE + 8 {
            pool.alloc_decl(Decl::Func(Box::new((*shared).clone())));
        }
        assert_eq!(pool.get_decl(h) as *const Decl as usize, addr);
        assert_eq!(shared.name.name, "f");
        assert!(matches!(pool.get_decl(h), Decl::Func(_)));
    }

    #[test]
    fn expr_id_roundtrips_across_variant_buckets() {
        let mut pool = NodePool::default();
        // Int 落在 0 号桶，Return 语句不在 expr 桶里；这里混三种表达式变体。
        let a = pool.alloc_expr_id(make_int_expr(1));
        let b = pool.alloc_expr_id(Expr::Ident {
            name: Ident {
                name: "x".into(),
                span: dummy_span(),
            },
            span: dummy_span(),
            ty: Type::Int,
        });
        let c = pool.alloc_expr_id(Expr::Unary {
            op: crate::ast::UnOp::Neg,
            e: Box::new(make_int_expr(2)),
            span: dummy_span(),
            ty: Type::Int,
        });
        assert_ne!(a, b);
        assert_ne!(b, c);
        match pool.get_expr_by_id(a) {
            Expr::Int { v, .. } => assert_eq!(*v, 1),
            _ => panic!("expected Int"),
        }
        match pool.get_expr_by_id(b) {
            Expr::Ident { name, .. } => assert_eq!(name.name, "x"),
            _ => panic!("expected Ident"),
        }
        if let Expr::Unary { e, .. } = pool.get_expr_by_id_mut(c) {
            if let Expr::Int { v, .. } = &mut **e {
                *v = 7;
            }
        }
        match pool.get_expr_by_id(c) {
            Expr::Unary { e, .. } => match &**e {
                Expr::Int { v, .. } => assert_eq!(*v, 7),
                _ => panic!("expected Int"),
            },
            _ => panic!("expected Unary"),
        }
    }

    #[test]
    fn handles_hold_no_lifetime_and_pool_is_owned() {
        // 生命周期约定（`docs/design/alloc-arena-interning-plan.md` §3.2）的编译期钉子：
        //   * 句柄是 Copy 的裸 u32 组合，不携带 &arena；
        //   * arena 可由函数按值返回并交给 Program owned。
        fn make_owned_arena() -> NodePool {
            let mut p = NodePool::default();
            let _ = p.alloc_expr(make_int_expr(1));
            p
        }
        let arena = make_owned_arena();
        assert_eq!(arena.expr_count(), 1);

        // 句柄无 lifetime：可以跨函数边界按值传出后仍可用。
        fn pass_handle(h: PooledExpr) -> PooledExpr {
            h
        }
        let mut arena = arena;
        let h = pass_handle(PooledExpr {
            pool_id: 0,
            node_id: 0,
        });
        match arena.get_expr_mut(h) {
            Expr::Int { v, .. } => assert_eq!(*v, 1),
            _ => panic!("expected Int variant"),
        }

        fn assert_copy<T: Copy>() {}
        assert_copy::<PooledExpr>();
        assert_copy::<PooledStmt>();
        assert_copy::<PooledDecl>();
    }
}
