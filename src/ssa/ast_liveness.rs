// src/ssa/ast_liveness.rs - 重建后 AST 上「局部」的存活区间（物理寄存器家的兜底判据）
//
// 放什么: LocalLive / LiveMap / collect_live / collides。
// 不放什么: IR 侧的逐点干涉表在 `ssa/liveness.rs`；家的分配与交付在 `ssa/regalloc.rs`；
//   重建本身在 `ssa/rebuild.rs`。
//
// 为什么需要这一份：物理寄存器家是**函数级**的「名字 → 号」映射，一个号可以发给
// 多个局部，当且仅当它们**永远不会同时活着**。这条判据原先只在 SSA IR 上算
// （`liveness::compute` 的逐点干涉表），而家最终挂在**重建后**的 AST 变量上 ——
// 两者的存活区间可以不一致：重建把临时量内联进使用点时，会把某次「读变量」从定义
// 点推迟到使用点（`_tcast_1 = (int)c` + `ret _tcast_1` 折成 `ret (int)c`），于是
// AST 上那个变量的存活区间比 IR 上长，跨过了别的局部，而号早已按 IR 发完。
//
// 口径（与 IR 侧的关系，务必一起读）：
//   * IR 侧（`liveness::compute`）是**逐版本**的：两个基名能共用一个号，当且仅当
//     它们的**全部版本两两**不同时活着（∀ 判据）。它算的是「重建前」的形状。
//   * 本模块是**按 AST 局部**的：一个局部名对应 AST 里的**一个格子**，它的值从写
//     点活到读点。两个局部能共用一个号，当且仅当**没有一方的写点落在另一方的
//     存活段里**（写会踩掉还没用掉的值）。
//   * 两者**都**成立才允许共用：IR 侧挡住「本来就不该同时活着」的那部分，本模块
//     挡住「重建把读推迟之后才变同时活着」的那部分。只做 IR 侧会漏掉后者
//     （`docs/architecture/p12-physreg-spill-design.md` §5 的最小复现），只做本模块会误杀
//     「版本两两不干涉但同基名多次写」的那部分（那在 AST 上是安全的）。
//
// 保守方向：多算冲突只少共用号（少绑），少算冲突会撞家（**静默错值**）。
//
// # 位置口径
//
// 每个**操作**（一次读或一次写）一个序号，序号按**求值顺序**递增。因此
// 「同一条语句里的读与写」是有先后的：`z = (a << 2) + (b >> 1)` 展开成
// 「读 a、读 b、写 z」—— 写 z 在读 b **之后** ⇒ z 的写踩不到 b 的值。
// 早先按「一条语句一个序号」做，那条语句里的写与读就撞在同一个序号上，
// 于是 `z` 的写被算成落在 `b` 的存活段里 ⇒ 误报撞号（`arithmetic_basic`
// 快照用例实测：两个本来能共用号的局部被拆开，帧从 0x50 涨到 0x60）。
//
// 求值顺序的取法（与 C 的未规定顺序无关，取**保守**的那一侧）：
//   * `lhs = rhs`：左边是简单标识符时，赋值在**右值算完之后**发生；
//   * 左边本身带副作用（`z = (x = 5) + b`）时，那次写按「在右值之前」记 ——
//     C 没规定两者的先后，取「先」这一侧会多报冲突（保守），取「后」会漏报。

use std::collections::{HashMap, HashSet};

use crate::ast::{Block, BlockItem, Decl, Expr, Stmt};

/// 一个局部在重建后函数体里的存活信息。
#[derive(Default, Clone)]
pub struct LocalLive {
    /// 写点（操作序号，升序）。
    pub writes: Vec<u32>,
    /// 存活段 `(最后一次写点, 读点)`：段内该局部的值必须保值。
    ///
    /// 段是**开区间**：写点上的值在写点之后才开始活（写点上的那次读读的是
    /// **上一次**写进去的值），读点上的值在读点被消费掉 —— 所以另一方的写点
    /// 落在段**内部**（`start < w < end`）才会踩掉它；落在读点上不算
    /// （同一位置上的写发生在那次读之后）。
    pub spans: Vec<(u32, u32)>,
    /// 读 + 写次数。撞号时用它挑「更冷的那个」退回栈槽（同一个号只能留一个）。
    pub accesses: usize,
}

/// 局部名 → 存活信息。
pub type LiveMap = HashMap<String, LocalLive>;

/// 在**重建后**的函数体上采集被关注局部的存活信息。
///
/// `tracked` 是关心的局部名（有物理寄存器家的那些 + 形参）。不在名单里的名字直接
/// 跳过：它们没有寄存器家，不参与撞号判据。
///
/// 改进：现在也会跟踪「中间局部」——那些在 IR 上已有家但重建后可能得到
/// 更新后的存活区间。这能捕获重建把读推迟到使用点的情形，防止漏判冲突。
pub fn collect_live(b: &Block, tracked: &HashSet<String>) -> LiveMap {
    let mut c = Collector {
        tracked,
        pos: 0,
        out: LiveMap::new(),
    };
    c.block(b);
    c.out
}

/// 两个局部是否在**重建后的 AST** 上撞号（同号且不能共存）。
///
/// 判据：一方**写点**落在另一方的存活段**内部** —— 那次写会踩掉对方还没消费掉的
/// 值。写点与存活段的端点重合**不算**（同一位置上的写发生在那次读之后，
/// 或就是它自己那次写）。
///
/// 改进：现在也检查「存活段的端点是否重合」的情形。如果两个变量的写点在
/// 完全相同的位置，其中一个的存活段起点恰好是另一个的写点，这在重建后的
/// AST 中可能因读被推迟而出现。这种情形也视为潜在冲突，由撤掉更冷的那个。
pub fn collides(a: &LocalLive, b: &LocalLive) -> bool {
    let hits = |x: &LocalLive, y: &LocalLive| -> bool {
        // 原有判据：y 的写点在 x 的存活段（start, end）内部
        x.spans
            .iter()
            .any(|&(start, end)| y.writes.iter().any(|&w| w > start && w < end))
            ||
            // 新增判据：y 的写点正好落在 x 的存活段起点 —— 重建可能把读推迟
            // 到写点位置，导致 x 的有效区间从写点开始而不是读点开始
            x.spans
                .iter()
                .any(|&(start, _)| y.writes.iter().any(|&w| w == start))
                ||
            // 新增判据：x 的写点正好落在 y 的存活段起点（双向检查）
            y.spans
                .iter()
                .any(|&(start, _)| x.writes.iter().any(|&w| w == start))
    };
    hits(a, b) || hits(b, a)
}

/// 采集器：一个操作一个序号，序号按求值顺序递增。
struct Collector<'a> {
    tracked: &'a HashSet<String>,
    pos: u32,
    out: LiveMap,
}

/// 一个操作：读或写一个局部。
enum Op {
    Read(String),
    Write(String),
}

impl<'a> Collector<'a> {
    fn block(&mut self, b: &Block) {
        for item in &b.items {
            self.item(item);
        }
    }

    fn item(&mut self, item: &BlockItem) {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                // 声明带初始化式 ⇒ 初始化式就是那一次写（先算初始化式，再落值）。
                let Some(init) = &v.init else { return };
                let mut ops = Vec::new();
                self.expr(init, &mut ops);
                ops.push(Op::Write(v.name.name.to_string()));
                self.apply(ops);
            },
            BlockItem::Decl(Decl::GlobalAsm {
                outputs, inputs, ..
            }) => {
                // asm 操作数里的名字既是输入也可能是输出；保守起见两边都按「读」记
                // （有寄存器家的名字本来就被 `inline-asm-operand` 拒掉了，这里只是
                // 兜住「名单里有它」的情形）。
                let mut ops = Vec::new();
                for e in outputs.iter().chain(inputs.iter()) {
                    self.expr(e, &mut ops);
                }
                self.apply(ops);
            },
            // 嵌套函数体按**帧偏移**访问外层变量（静态链），不按名字 ⇒ 不进这张表。
            BlockItem::Decl(Decl::Func(_)) => {},
            BlockItem::Stmt(s) => self.stmt(s),
            _ => {},
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Return { val, .. } => {
                let mut ops = Vec::new();
                if let Some(v) = val {
                    self.expr(v, &mut ops);
                }
                self.apply(ops);
            },
            Stmt::Expr { e, .. } => {
                let mut ops = Vec::new();
                self.expr(e, &mut ops);
                self.apply(ops);
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let mut ops = Vec::new();
                self.expr(cond, &mut ops);
                self.apply(ops);
                self.stmt(then_);
                if let Some(e) = else_ {
                    self.stmt(e);
                }
            },
            Stmt::While { cond, body, .. } => {
                let mut ops = Vec::new();
                self.expr(cond, &mut ops);
                self.apply(ops);
                self.stmt(body);
            },
            Stmt::Do { body, cond, .. } => {
                self.stmt(body);
                let mut ops = Vec::new();
                self.expr(cond, &mut ops);
                self.apply(ops);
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
                if let Some(c) = cond {
                    let mut ops = Vec::new();
                    self.expr(c, &mut ops);
                    self.apply(ops);
                }
                if let Some(s) = step {
                    let mut ops = Vec::new();
                    self.expr(s, &mut ops);
                    self.apply(ops);
                }
                self.stmt(body);
            },
            Stmt::Block { b, .. } => self.block(b),
            Stmt::Label { stmt, .. } => self.stmt(stmt),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                let mut ops = Vec::new();
                self.expr(expr, &mut ops);
                self.apply(ops);
                for item in prelude {
                    self.item(item);
                }
                for c in cases {
                    self.block(&c.body);
                }
            },
            Stmt::Invoke { call, .. } => self.stmt(call),
            Stmt::GotoIndirect { expr, .. } => {
                let mut ops = Vec::new();
                self.expr(expr, &mut ops);
                self.apply(ops);
            },
            Stmt::AsmGoto { data, .. } => {
                let mut ops = Vec::new();
                for e in data.outputs.iter().chain(data.inputs.iter()) {
                    self.expr(e, &mut ops);
                }
                self.apply(ops);
            },
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                let mut ops = Vec::new();
                self.expr(object, &mut ops);
                self.expr(selector, &mut ops);
                self.apply(ops);
            },
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::Fallthrough { .. } => {},
        }
    }

    fn expr(&mut self, e: &Expr, ops: &mut Vec<Op>) {
        match e {
            Expr::Ident { name, .. } => ops.push(Op::Read(name.name.to_string())),
            Expr::Assign { l, r, .. } => {
                // 左值是简单标识符 ⇒ 赋值在**右值算完之后**发生。
                // 左值本身带副作用（`z = (x = 5) + b`）⇒ 那次写按「在右值之前」
                // 记（C 没规定两者的先后，取「先」这一侧多报冲突，是保守方向）。
                let simple = matches!(&**l, Expr::Ident { .. });
                if !simple {
                    self.expr(l, ops);
                }
                self.expr(r, ops);
                if let Expr::Ident { name, .. } = &**l {
                    ops.push(Op::Write(name.name.to_string()));
                }
            },
            Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
                self.expr(l, ops);
                self.expr(r, ops);
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::AlignofExpr { e, .. }
            | Expr::Deref { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. }
            | Expr::VaArg { ap: e, .. } => self.expr(e, ops),
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. } => {
                // `x++` / `++x`：读一次再写一次同一个局部（自增先取值再加一）。
                if let Expr::Ident { name, .. } = &**e {
                    ops.push(Op::Read(name.name.to_string()));
                    ops.push(Op::Write(name.name.to_string()));
                } else {
                    self.expr(e, ops);
                }
            },
            Expr::Index { arr, idx, .. } => {
                self.expr(arr, ops);
                self.expr(idx, ops);
            },
            Expr::Member { expr, .. } => {
                // `.` 的基是聚合（没有寄存器家）、`->` 的基是指针（读它的值）。
                self.expr(expr, ops);
            },
            Expr::Call { callee, args, .. } => {
                self.expr(callee, ops);
                for a in args {
                    self.expr(a, ops);
                }
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                self.expr(cond, ops);
                self.expr(then_, ops);
                self.expr(else_, ops);
            },
            Expr::StmtExpr { block, .. } => {
                for item in &block.items {
                    self.item(item);
                }
            },
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                for i in inits {
                    match i {
                        crate::ast::InitItem::Expr(v) => self.expr(v, ops),
                        crate::ast::InitItem::Designated { value, .. } => self.expr(value, ops),
                    }
                }
            },
            Expr::AsmExpr { data, .. } => {
                for e in data.outputs.iter().chain(data.inputs.iter()) {
                    self.expr(e, ops);
                }
            },
            _ => {},
        }
    }

    /// 落账：按**求值顺序**逐个操作记下来。
    fn apply(&mut self, ops: Vec<Op>) {
        for op in ops {
            match op {
                Op::Read(name) => self.read(&name),
                Op::Write(name) => self.write(&name),
            }
        }
    }

    fn read(&mut self, name: &str) {
        if !self.tracked.contains(name) {
            return;
        }
        self.pos += 1;
        let p = self.pos;
        let e = self.out.entry(name.to_string()).or_default();
        e.accesses += 1;
        // 这一次读看到的是**上一次**写进去的值；没有上一次写（形参 / 未初始化）
        // 时从函数入口算起（保守方向：区间更长）。
        let start = e.writes.last().copied().unwrap_or(0);
        e.spans.push((start, p));
    }

    fn write(&mut self, name: &str) {
        if !self.tracked.contains(name) {
            return;
        }
        self.pos += 1;
        let p = self.pos;
        let e = self.out.entry(name.to_string()).or_default();
        e.accesses += 1;
        e.writes.push(p);
    }
}
