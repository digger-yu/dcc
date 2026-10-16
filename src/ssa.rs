// src/ssa.rs - 轻量 SSA IR (M16 优化 pass 基础设施)
//
// 设计原则 (suckless):
//   - 只覆盖结构化控制流 (if/while/for/do-while/return)。含 goto/label/asm-goto
//     /switch(Switch 多 case 简化为 if-chains)/longjmp 的函数降级回 AST pass。
//   - 单一文件: BB / CFG / SSA 值 / phi / dominator 都在这里。
//   - 零外部依赖,仅 std。
//   - IR 形态: 每个变量按 SSA 版本号命名 (base_N); phi 节点在 merge BB 顶端。

use std::collections::{HashMap, HashSet};

use crate::ast::{BinOp, Block, BlockItem, Case, Decl, Expr, FuncDecl, QualType, Stmt, Type, UnOp};
use crate::diagnostics::Span;

/// SSA 变量名: `"x_3"` 表示 `x` 的第 4 个版本 (下标从 0 起)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsaVar {
    pub base: String,
    pub version: u32,
    pub ty: Type,
    pub span: Span,
}

impl SsaVar {
    pub fn name(&self) -> String {
        if self.version == 0 {
            self.base.clone()
        } else {
            format!("{}_{}", self.base, self.version)
        }
    }
}

/// SSA 指令的右侧操作数: SSA 变量 / 常量 / 表达式结果
#[derive(Debug, Clone)]
pub enum Operand {
    Var(SsaVar),
    Int(i128),
    Float(crate::ast::FloatConst, Type),
    /// 字符串字面量 (在 rodata 中以 FNV-1a label 表示)
    Str(Vec<u8>),
    /// 全局符号地址 (用符号名占位)
    SymAddr(String, Type),
    /// 函数地址
    FnAddr(String, Type),
    /// 无值 (void)
    Void,
    /// 调用返回
    Call(String),
    /// 复合运算 (Phi 之类)
    Phi(Vec<(SsaVar, String)>),
}

#[derive(Debug, Clone)]
// 指令按值存放在 IR 节点里, 装箱会让每条热路径的模式匹配多一次解引用。
#[allow(clippy::large_enum_variant)]
pub enum InstKind {
    /// `dest = op(l, r)` 二元
    Bin { op: BinOp, l: Operand, r: Operand },
    /// `dest = op(e)` 一元
    Un { op: UnOp, e: Operand },
    /// `dest = (ty)e` 类型转换
    Cast { ty: Type, e: Operand },
    /// `dest = &base` 取址
    AddrOf { base: String },
    /// `dest = *e` 解引用
    Load {
        e: Operand,
        ty: Type,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
    },
    /// `*e = src` 存储
    Store {
        e: Operand,
        src: Operand,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
    },
    /// `dest = arr[idx]` —— 读取元素。
    ///
    /// `ty` 是**元素类型**（不是 `arr` 的类型）：下标的字节步长与载入宽度都由
    /// 它决定。 SSA→AST 重建时必须把它原样带回 `Expr::Index{ty}`，否则 C 后端
    /// 会按默认的 `Type::Int`（步长 4 / 4 字节载入）发射，`char buf[4]` 的
    /// `buf[2]` 就会读越界到相邻栈槽。与 `InstKind::Load{ty}` 同一约定。
    IndexLoad {
        arr: Operand,
        idx: Operand,
        ty: Type,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
    },
    /// `arr[idx] = src` —— 写入元素，`ty` 同样是元素类型（决定步长与存宽）。
    IndexStore {
        arr: Operand,
        idx: Operand,
        src: Operand,
        ty: Type,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
    },
    /// `dest = call(callee, args)`
    Call {
        callee: Operand,
        args: Vec<Operand>,
        ret_ty: Type,
    },
    /// `dest = obj.field`
    MemberLoad {
        obj: Operand,
        /// 基址表达式的类型 (用于 SSA→AST 重建时保留正确的结构体类型)
        obj_ty: Type,
        field: String,
        ty: Type,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
        /// obj 已经是指向结构体的指针 (如 C++ 的 this): 重建为
        /// `obj->field`, 保留 obj 的指针类型, 不再额外解引用。
        is_arrow: bool,
    },
    /// `obj.field = src`
    MemberStore {
        obj: Operand,
        /// 基址表达式的类型
        obj_ty: Type,
        field: String,
        src: Operand,
        /// 被写字段的类型: SSA→AST 重建 `Expr::Member{ty}` 的**唯一真源**。
        /// 缺失时重建只能给 `Void`, 后端便认不出「聚合字段按值整体拷贝」
        /// 形态, 退回恒 8/16 字节的标量物化 —— 多 quad 聚合值漏第二字
        /// (协程 awaiter 帧槽 >8B 失效) 即此根因。
        ty: Type,
        /// volatile 访问: 不可被 DCE/DSE 消除或重排序
        is_volatile: bool,
        /// obj 已经是指向结构体的指针 (如 C++ 的 this): 重建为
        /// `obj->field`, 保留 obj 的指针类型, 不再额外解引用。
        is_arrow: bool,
    },
    /// `dest = cond ? t : f`
    Select {
        cond: Operand,
        then_: Operand,
        else_: Operand,
    },
    /// `dest = __builtin_va_arg(ap, ty)` —— 变参取参 (缺陷 B3)。
    ///
    /// SSA→AST 重建为 [`Expr::VaArg`]，之后由 **C 侧既有的 va_arg ABI 实现**消费
    /// (`ir.rs` 的 `ExprKind::VaArg` → 各后端 `emit/expr/va_arg*.rs` 等)。C++
    /// native 管线绝不重写 SysV 取参逻辑: 寄存器保存区/溢出区两条轴的字节来源
    /// 与值表示必须只有一套真源，否则必然漂移。
    VaArg {
        ap: Operand,
        /// 要读取的类型 (决定载入宽度与所在的寄存器类)
        ty: Type,
    },
    /// GNU inline asm。输入使用 SSA operand，便于调度器保留数据依赖；
    /// 输出保留为 AST lvalue，SSA→AST 重建后交给后端处理。
    InlineAsm {
        asm_str: String,
        outputs: Vec<Expr>,
        output_names: Vec<Option<String>>,
        output_constraints: Vec<String>,
        output_vars: Vec<SsaVar>,
        inputs: Vec<Operand>,
        input_names: Vec<Option<String>>,
        input_constraints: Vec<String>,
        clobbers: Vec<String>,
        /// asm volatile: 阻止优化器删除/移动
        volatile: bool,
        ty: Type,
    },
    /// 保留原始变量声明 (含初始化式)。用于 SSA 无法表示的初始化式
    /// (如复合字面量 `{1, 2, 3, 4}`)。重建时直接输出原始 Decl::Var。
    PreservedDecl { var: crate::ast::VarDecl },
    /// C++ 零成本异常: **受保护调用** (与普通 `Call` 同样的调用序列, 额外带上
    /// 「本调用指令的地址区间由 landing pad 接管」的异常边)。
    ///
    /// 异常边故意**不进 CFG** (`succs` 只含正常后继): unwinder 是按 PC 落在哪个
    /// 区间里直接跳到落地垫地址, 正常执行流永远不会从这次调用跳到 `unwind`。
    /// 把它当成普通控制流边会让 SSA→AST 的结构化重建在正常路径上多生成一个
    /// 跳转 (错值) 或把落地垫内联进 then 分支 (丢代码)。落地垫块因此由
    /// `Function::eh_unwind_blocks` 单独登记, 在主体重建之后平铺发射。
    Invoke {
        callee: Operand,
        args: Vec<Operand>,
        ret_ty: Type,
        /// 落地垫块名 (只由 unwinder 进入)。
        ///
        /// `None` = 「受保护但本帧不接管」(LSDA 里 `landing_pad = 0`, `action = 0`)。
        /// 这不是可有可无的优化: **只要函数有 LSDA, 展开途中落在本函数内却没有
        /// call-site 区间覆盖的 PC 就会被 libstdc++ 当成「清理代码里二次抛出」而
        /// `std::terminate`**。`_Unwind_Resume` / `__cxa_rethrow` 正是靠这个区间把
        /// 「异常继续向外传播」显式声明出来 (与 g++ 产物里 `.LEHBn/.LEHEn` 包住
        /// `call _Unwind_Resume` 的写法逐字节同构)。
        unwind: Option<String>,
        /// 本调用点的 LSDA action 链
        actions: Vec<crate::ast::EhAction>,
    },
    /// C++ 零成本异常: 落地垫序言。必须是其所在块的**第一条**指令。
    /// `dest` 是接收异常对象指针 (`%rax`) 的变量, `selector` 接收 type
    /// selector (`%rdx`, 0 = 纯 cleanup)。两个值只在交接后的头几条指令内有效。
    EhLandingPad { selector: SsaVar },
}

#[derive(Debug, Clone)]
pub struct Inst {
    pub dest: Option<SsaVar>, // None 表示 store / 无值
    pub kind: InstKind,
    pub span: Span,
}

/// 终结符: BB 末尾的跳转/分支/返回
#[derive(Debug, Clone)]
pub enum Terminator {
    /// `return val`
    Ret { val: Option<Operand> },
    /// 无条件跳到 BB
    Jump(String),
    /// `if cond goto t else f`
    Branch { cond: Operand, t: String, f: String },
    /// 跳转表: switch(idx) { case values[0] -> targets[0], ..., default -> default }
    /// 用于密集 case 值的 switch 语句优化
    SwitchTable {
        idx: Operand,
        values: Vec<i128>,
        targets: Vec<String>,
        default: String,
    },
    /// 不可达
    Unreachable,
}

#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub name: String,
    pub phis: Vec<Phi>,
    pub insts: Vec<Inst>,
    pub term: Terminator,
    /// 立即前驱 (CFG 反向边, 在 SSA 构造时填充)
    pub preds: Vec<String>,
    /// 立即后继 (CFG 正向边, 由 terminator 决定)
    pub succs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Phi {
    pub dest: SsaVar,
    pub incoming: Vec<(SsaVar, String)>, // (src var, predecessor BB name)
}

/// 保序去重的名字集合。
///
/// 为什么不用 `HashSet<String>`: `rebuild_block` 会按本集合的**迭代序**为局部
/// 变量生成 AST 声明, 而后端 (`pre_register_vars`) 又按 AST 声明序分配栈槽。
/// `std::collections::HashSet` 的迭代序由进程随机哈希种子决定, 于是同一份源码
/// 每次编译都会得到不同的栈槽偏移 (`lea -72(%r13)` ↔ `lea -80(%r13)`), 这是
/// `-O2` 产物字节不可复现的根因。本类型保持**首次插入序** (= 源码声明序),
/// 同时提供 O(1) 的 `contains`。
#[derive(Default)]
pub struct OrderedNameSet {
    names: Vec<String>,
    seen: HashSet<String>,
}

impl std::fmt::Debug for OrderedNameSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.names.iter()).finish()
    }
}

impl Clone for OrderedNameSet {
    fn clone(&self) -> Self {
        Self {
            names: self.names.clone(),
            seen: self.seen.clone(),
        }
    }
}

impl OrderedNameSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// 首次插入返回 true 并保持插入序; 重复插入只返回 false, 不改变顺序。
    pub fn insert(&mut self, name: String) -> bool {
        if self.seen.insert(name.clone()) {
            self.names.push(name);
            true
        } else {
            false
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.seen.contains(name)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, String> {
        self.names.iter()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub params: Vec<SsaVar>,
    pub ret_ty: Type,
    pub entry: String,
    pub blocks: HashMap<String, BasicBlock>,
    /// 顺序遍历的 BB 列表
    pub block_order: Vec<String>,
    /// 全局符号表: 全局变量名 -> SSA 变量 (version=0)
    pub globals: HashMap<String, SsaVar>,
    /// 函数是否被标注为 cold
    pub is_cold: bool,
    /// 函数是否被标注为 hot
    pub is_hot: bool,
    /// 函数是否不返回
    pub is_noreturn: bool,
    pub span: Span,
    /// 原始 AST 中声明的局部变量名 (用于 rebuild_block 避免重复声明)
    /// 必须是保序集合: 迭代序直接决定重建 AST 的声明序, 进而决定栈槽布局。
    pub original_locals: OrderedNameSet,
    /// 原始局部变量的类型 (用于 rebuild_block 保留正确的类型信息)
    pub local_types: HashMap<String, Type>,
    /// 原始局部变量的类型限定符 (volatile/const/restrict),
    /// 用于 SSA→AST 重建时保留 volatile 语义,防止优化器错误移除读写
    pub local_quals: HashMap<String, crate::ast::QualifierFlags>,
    /// 函数参数的类型限定符 (volatile/const/restrict),
    /// 用于别名分析利用 restrict 不别名保证
    pub param_quals: HashMap<String, crate::ast::QualifierFlags>,
    /// C++ 零成本异常: 只由 unwinder 进入的落地垫块 (按 lowering 顺序)。
    ///
    /// 它们不在从 entry 可达的正常 CFG 里, `rebuild_block` 的结构化重建走不到;
    /// 因此主体重建完成后由 `rebuild_eh_blocks` 以
    /// `Label + 平铺语句 + Goto` 的形式补发射。必须是**保序 Vec** 而不是集合:
    /// 发射序直接决定落地垫在 .text 中的位置, 进而决定产物字节可复现性。
    pub eh_unwind_blocks: Vec<String>,
    /// C++ 零成本异常: 被落地垫区 `goto` 回的正常规块名。
    /// 这些块在结构体重建时必须额外包一层 `Stmt::Label`, 否则异常路径
    /// 「继续执行 try 语句之后的代码」无法表达。
    pub eh_reentry_labels: Vec<String>,
    /// `goto` 标签块名 (C++ 原生后端 lowering 登记, 保序去重)。
    ///
    /// WHY 必须显式登记而不是靠块名前缀猜: 结构化重建只有 `break`/`continue`
    /// 两种跳出手段, 而 `goto L` 的目标 `L` 一般**不是**循环的结构出口后继 ——
    /// 把跳出边塌成 `break` 会落到错误的块 (实测 libcpp `pch.cc`: `goto bail`
    /// 落到 `return acc`, 返回 19 而非 `-acc+100`)。登记过的块因此
    /// ① 发射时强制贴 `Stmt::Label` (见 [`Function::is_forced_label`])、
    /// ② 循环体内的进入边发 `Stmt::Goto` 而不是 `Stmt::Break`、
    /// ③ 主重建走不到时在函数体末尾补发射 (见 `rebuild_goto_label_blocks`),
    ///    保证任何 `goto` 都有落点, 不留悬空标签。
    pub goto_labels: Vec<String>,
}

impl Function {
    pub fn new(name: String, ret_ty: Type, span: Span) -> Self {
        let mut s = Self {
            name,
            params: Vec::new(),
            ret_ty,
            entry: "entry".to_string(),
            blocks: HashMap::new(),
            block_order: vec!["entry".to_string()],
            globals: HashMap::new(),
            is_cold: false,
            is_hot: false,
            is_noreturn: false,
            span,
            original_locals: OrderedNameSet::new(),
            local_types: HashMap::new(),
            local_quals: HashMap::new(),
            param_quals: HashMap::new(),
            eh_unwind_blocks: Vec::new(),
            eh_reentry_labels: Vec::new(),
            goto_labels: Vec::new(),
        };
        s.add_block("entry".to_string());
        s
    }

    /// 登记一个 `goto` 标签块 (保序去重)。
    pub fn register_goto_label(&mut self, name: &str) {
        if !self.goto_labels.iter().any(|n| n == name) {
            self.goto_labels.push(name.to_string());
        }
    }

    /// 该块在结构化重建时是否必须贴出 `Stmt::Label`。
    ///
    /// 两类: 零成本 EH 落地垫 `goto` 回的正常规块, 与用户 `goto` 的标签块。
    /// 两者的发射机制完全同构 (标签挂在空块上, 重复进入发 `goto`), 所以共用
    /// 一条判定与一份 `visited` 命名空间键。
    pub fn is_forced_label(&self, name: &str) -> bool {
        self.eh_reentry_labels.iter().any(|n| n == name)
            || self.goto_labels.iter().any(|n| n == name)
    }

    /// 该块是否是**用户** `goto` 的标签块 (区别于 EH 回入点)。
    pub fn is_goto_label(&self, name: &str) -> bool {
        self.goto_labels.iter().any(|n| n == name)
    }

    pub fn add_block(&mut self, name: String) -> String {
        if !self.blocks.contains_key(&name) {
            self.blocks.insert(
                name.clone(),
                BasicBlock {
                    name: name.clone(),
                    phis: Vec::new(),
                    insts: Vec::new(),
                    term: Terminator::Unreachable,
                    preds: Vec::new(),
                    succs: Vec::new(),
                },
            );
            if !self.block_order.contains(&name) {
                self.block_order.push(name.clone());
            }
        }
        name
    }

    pub fn unique_bb(&mut self, prefix: &str) -> String {
        if !self.blocks.contains_key(prefix) {
            return self.add_block(prefix.to_string());
        }
        for i in 0..10000 {
            let n = format!("{}.{}", prefix, i);
            if !self.blocks.contains_key(&n) {
                return self.add_block(n);
            }
        }
        self.add_block(format!("{}.x", prefix))
    }
}

// ============================================================
// Dominator tree
// ============================================================

/// 计算 BB 的 dominator set (经典迭代算法)。
/// Derive successor block names from a BB's terminator.
/// `bb.succs` can become stale after SSA passes mutate terminators
/// without updating it, so every analysis that needs successors must
/// derive them from the Terminator directly.
fn term_succs(term: &Terminator) -> Vec<&str> {
    match term {
        Terminator::Jump(t) => vec![t.as_str()],
        Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
        Terminator::SwitchTable {
            targets, default, ..
        } => {
            let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
            if !s.contains(&default.as_str()) {
                s.push(default.as_str());
            }
            s
        },
        _ => vec![],
    }
}

/// Derive predecessor block names from all BB terminators.
/// Same rationale as `term_succs`: `bb.preds` can become stale.
fn collect_all_preds(func: &Function) -> HashMap<String, Vec<String>> {
    let mut preds: HashMap<String, Vec<String>> = HashMap::new();
    for (from_name, bb) in &func.blocks {
        for t in term_succs(&bb.term) {
            preds
                .entry(t.to_string())
                .or_default()
                .push(from_name.clone());
        }
    }
    preds
}

pub fn compute_dominators(func: &Function) -> HashMap<String, HashSet<String>> {
    let mut doms: HashMap<String, HashSet<String>> = HashMap::new();
    if !func.blocks.contains_key(&func.entry) {
        return doms;
    }
    // Derive preds from terminators to avoid stale bb.preds
    let derived_preds = collect_all_preds(func);
    // reverse postorder (now correctly derived from terminators)
    let rpo = reverse_postorder(func);
    let all: HashSet<String> = func.blocks.keys().cloned().collect();
    for b in func.blocks.keys() {
        doms.insert(b.clone(), all.clone());
    }
    doms.insert(func.entry.clone(), {
        let mut s = HashSet::new();
        s.insert(func.entry.clone());
        s
    });
    let mut changed = true;
    while changed {
        changed = false;
        for b in &rpo {
            if *b == func.entry {
                continue;
            }
            let preds = match derived_preds.get(b) {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            // intersect of preds
            let mut new: HashSet<String> = all.clone();
            for p in preds {
                if let Some(s) = doms.get(p) {
                    new = new.intersection(s).cloned().collect();
                }
            }
            new.insert(b.clone());
            if doms.get(b) != Some(&new) {
                doms.insert(b.clone(), new);
                changed = true;
            }
        }
    }
    // 不可达块 (CFG 有断边 / 前端漏连) 不在 rpo 里, 因而永远保留上面的 ⊤ 初值
    // = 「被所有块支配」。这会让它每条出边都被 `is_back_edge` 判成回边, 后端
    // SSA→AST 重建于是凭空造出 `while(1) {}` (运行期死循环)。支配关系只对从
    // entry 可达的块有定义: 定点迭代结束后把不可达块收敛成「只支配自己」。
    // 必须在定点循环**之后**做: 循环里 ⊤ 是交集的中性元素, 提前收紧会削掉
    // 可达块真实的支配集。
    let rpo_set: HashSet<&str> = rpo.iter().map(|s| s.as_str()).collect();
    for b in func.blocks.keys() {
        if !rpo_set.contains(b.as_str()) {
            let mut s = HashSet::new();
            s.insert(b.clone());
            doms.insert(b.clone(), s);
        }
    }
    doms
}

fn reverse_postorder(func: &Function) -> Vec<String> {
    let mut order = Vec::new();
    let mut visited = HashSet::new();
    dfs_rpo(&func.entry, func, &mut visited, &mut order);
    order.reverse();
    order
}

fn dfs_rpo(bb: &str, func: &Function, visited: &mut HashSet<String>, order: &mut Vec<String>) {
    if !visited.insert(bb.to_string()) {
        return;
    }
    let succs = term_succs(&func.blocks[bb].term);
    for s in succs {
        dfs_rpo(s, func, visited, order);
    }
    order.push(bb.to_string());
}

// ============================================================
// 入口: 检测函数是否能用 SSA 化 (结构化控制流)
// ============================================================

/// 探测 `FuncDecl::body` 是否含 goto/label/computed-goto/asm-goto/switch。
/// 任何含这些的函数都降级到 AST pass。
pub fn is_structured(body: &Block) -> bool {
    for item in &body.items {
        if !is_structured_item(item) {
            return false;
        }
    }
    true
}

fn is_structured_item(item: &BlockItem) -> bool {
    match item {
        BlockItem::Stmt(s) => is_structured_stmt(s),
        BlockItem::Decl(d) => match d {
            Decl::Func(f) => f.body.as_ref().is_none_or(is_structured),
            _ => true,
        },
    }
}

fn is_structured_stmt(s: &Stmt) -> bool {
    match s {
        // Goto, labels, computed goto, asm-goto, and switch still use
        // AST-level passes because SSA -> AST rebuild cannot preserve these
        // control-flow forms reliably yet.
        Stmt::Goto { .. }
        | Stmt::GotoIndirect { .. }
        | Stmt::Label { .. }
        | Stmt::AsmGoto { .. }
        | Stmt::Switch { .. } => false,
        Stmt::If { then_, else_, .. } => {
            is_structured_stmt(then_) && else_.as_ref().is_none_or(|e| is_structured_stmt(e))
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => is_structured_stmt(body),
        Stmt::For { body, .. } => is_structured_stmt(body),
        Stmt::Block { b, .. } => is_structured(b),
        _ => true,
    }
}

// ============================================================
// AST -> SSA 转换器
// ============================================================

struct Builder {
    func: Function,
    /// 当前 BB 名称
    cur: String,
    /// 变量名 -> 当前 SSA 版本 (per scope, 简化: 整个函数共享)
    versions: HashMap<String, u32>,
    /// 变量名 -> SSA 变量 (当前可见版本)
    current: HashMap<String, SsaVar>,
    /// 待处理的 break/continue 目标 BB
    break_stack: Vec<String>,
    continue_stack: Vec<String>,
    /// 中间临时变量名计数器
    tmp_count: u32,
    /// P0-4 Phase 2: label 名称 -> BB 名称映射
    label_bbs: HashMap<String, String>,
    /// P0-4 Phase 2: 待解析的 goto (源 BB, 目标 label 名)
    pending_gotos: Vec<(String, String)>,
    /// P0-4 Phase 2: 每个 label BB 入口处的变量版本快照 (label -> current 副本)
    label_var_snapshots: HashMap<String, HashMap<String, SsaVar>>,
    ///  lowering 遇到过无法用 SSA 表达的节点 (复合字面量 / 语句表达式 /
    /// `&&label` / _Complex 取部 ...)。这些位置的 `Operand::Void` 不是「一个
    /// void 值」, 而是「我们把表达式丢了」; 带着它重建 AST 会得到未初始化的
    /// 局部变量。置位后整个函数退回 AST 路径, 而不是产出半成品 IR。
    unsupported: bool,
}

impl Builder {
    fn new(func: Function) -> Self {
        let cur = func.entry.clone();
        let mut b = Builder {
            func,
            cur,
            versions: HashMap::new(),
            current: HashMap::new(),
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            tmp_count: 0,
            label_bbs: HashMap::new(),
            pending_gotos: Vec::new(),
            label_var_snapshots: HashMap::new(),
            unsupported: false,
        };
        b.func.blocks.get_mut(&b.cur).unwrap().term = Terminator::Unreachable;
        b
    }

    fn fresh(&mut self, base: &str, ty: Type, span: &Span) -> SsaVar {
        self.tmp_count += 1;
        SsaVar {
            base: format!("_t{}_{}", base, self.tmp_count),
            version: 0,
            ty,
            span: span.clone(),
        }
    }

    fn next_version(&mut self, base: &str) -> u32 {
        let v = self.versions.get(base).copied().unwrap_or(0);
        self.versions.insert(base.to_string(), v + 1);
        v + 1
    }

    fn lookup(&self, name: &str) -> Option<SsaVar> {
        self.current.get(name).cloned()
    }

    fn define(&mut self, var: SsaVar) {
        self.current.insert(var.base.clone(), var);
    }

    /// 添加指令到当前 BB
    fn emit(&mut self, inst: Inst) {
        let cur = self.cur.clone();
        if let Some(bb) = self.func.blocks.get_mut(&cur) {
            bb.insts.push(inst);
        }
    }

    fn set_term(&mut self, t: Terminator) {
        let cur = self.cur.clone();
        if let Some(bb) = self.func.blocks.get_mut(&cur) {
            bb.term = t;
        }
    }

    fn split_cur(&mut self, prefix: &str) -> String {
        let old = self.cur.clone();
        let new = self.func.unique_bb(prefix);
        if let Some(old_bb) = self.func.blocks.get_mut(&old) {
            old_bb.succs.push(new.clone());
        }
        if let Some(new_bb) = self.func.blocks.get_mut(&new) {
            new_bb.preds.push(old.clone());
        }
        self.cur = new.clone();
        new
    }

    /// 在 BB 末尾追加 phi (调用方负责在合适的 merge BB 上调用)
    #[allow(dead_code)]
    fn add_phi(&mut self, dest: SsaVar, incoming: Vec<(SsaVar, String)>) {
        let cur = self.cur.clone();
        if let Some(bb) = self.func.blocks.get_mut(&cur) {
            bb.phis.push(Phi { dest, incoming });
        }
    }

    /// 处理一个 AST expression, 返回对应的 SSA operand
    fn lower_expr(&mut self, e: &Expr) -> Operand {
        self.lower_expr_inner(e, None)
    }

    /// 处理表达式并将结果写入目标 SSA 变量 (避免创建不必要的临时变量)
    fn lower_expr_into(&mut self, e: &Expr, target: SsaVar) -> Operand {
        let op = self.lower_expr_inner(e, Some(target.clone()));
        // 「声明即初始化」要求 target 一定有一条定义指令。lower_expr_inner 里
        // 凡是把常量当纯操作数返回的分支 (String / Char / sizeof / alignof /
        // offsetof) 都只返回了值本身, 没有落进 target —— 少一条定义就等于少
        // 一次存储, 之后读到的是未初始化栈槽 (真实误编译: `const char *p =
        // "abc"` 打印空串/崩溃)。这里统一补齐, 用的是与其它常量分支同一个
        // materialize 惯用式 (`src + 0`), 因此不引入新的指令形状。
        if !self.has_def(&target) {
            if matches!(op, Operand::Void) {
                // 表达式整体被丢了 (复合字面量/语句表达式/...), 补不出正确
                // 的值: 让本函数退回 AST 路径。
                self.unsupported = true;
                return op;
            }
            self.emit(Inst {
                dest: Some(target.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Add,
                    l: op.clone(),
                    r: Operand::Int(0),
                },
                span: target.span.clone(),
            });
            self.define(target.clone());
            return Operand::Var(target);
        }
        op
    }

    /// 当前 BB 里是否已有指令定义 `v`。
    fn has_def(&self, v: &SsaVar) -> bool {
        let cur = self.cur.clone();
        match self.func.blocks.get(&cur) {
            Some(bb) => bb.insts.iter().any(|i| {
                matches!(&i.dest, Some(d) if d.base == v.base && d.version == v.version)
            }),
            None => false,
        }
    }

    fn lower_expr_inner(&mut self, e: &Expr, target: Option<SsaVar>) -> Operand {
        match e {
            Expr::Int { v, .. } => {
                if let Some(t) = target {
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: Operand::Int(*v),
                            r: Operand::Int(0),
                        },
                        span: t.span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                Operand::Int(*v)
            },
            Expr::Float { c, ty, .. } => {
                if let Some(t) = target {
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: Operand::Float(*c, ty.clone()),
                            r: Operand::Float(crate::ast::FloatConst::zero(ty), ty.clone()),
                        },
                        span: t.span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                Operand::Float(*c, ty.clone())
            },
            Expr::String { data, .. } => Operand::Str(data.clone()),
            Expr::Char { v, .. } => Operand::Int(*v),
            Expr::Ident { name, span, ty } => {
                if let Some(v) = self.lookup(&name.name) {
                    // volatile 局部变量: 必须从内存加载, 不能复用 SSA 值
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    if is_volatile {
                        // 标量类型 volatile 局部变量: 从栈内存加载, 不走 SSA 版本
                        // 复合类型 (数组/结构体/联合体) 直接返回 SSA 变量:
                        // 它们的子访问 (IndexLoad/MemberLoad) 已带 is_volatile 标志
                        match ty {
                            Type::Array(_, _)
                            | Type::Struct(_, _, _, _)
                            | Type::Union(_, _, _, _) => {
                                return Operand::Var(v);
                            },
                            _ => {},
                        }
                        let addr = self.fresh(
                            "vaddr",
                            Type::Ptr(Box::new(QualType::new(ty.clone()))),
                            span,
                        );
                        self.emit(Inst {
                            dest: Some(addr.clone()),
                            kind: InstKind::AddrOf {
                                base: name.name.clone(),
                            },
                            span: span.clone(),
                        });
                        self.define(addr.clone());
                        let dest = target.unwrap_or_else(|| self.fresh("vload", ty.clone(), span));
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::Load {
                                e: Operand::Var(addr),
                                ty: ty.clone(),
                                is_volatile: true,
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        return Operand::Var(dest);
                    }
                    return Operand::Var(v);
                }
                // 全局符号：**必须带上这个标识符自己的静态类型**。
                //
                // SSA→AST 重建把 `SymAddr` 原样还原成 `Expr::Ident{ty}`
                // (见 `operand_to_expr`)，C 后端再由这个 `ty` 决定发射形态：
                // 数组/函数类型 ⇒ 取符号地址 (C 的 decay)，标量 ⇒ 载入符号的值。
                // 以前这里查不到 `func.globals`（该表在 C 路径里从未被填充）就退回
                // 占位 `Ptr(Void)`，等于把每一个全局都谎报成「一个指针变量」：
                // `itbl[level]` 于是被发射成「把 itbl 的头 8 字节当基址、再加 level*4」，
                // 真实后果是 deflate.c 的 `lm_init` 读 `configuration_table[s->level]`
                // 直接 SIGSEGV，inflate.c 给 Z_VERSION_ERROR、trees.c 进死循环
                // —— 全是同一条「全局静态类型在进 SSA 时被丢掉」的路径。
                if let Some(g) = self.func.globals.get(&name.name) {
                    return Operand::SymAddr(name.name.clone(), g.ty.clone());
                }
                Operand::SymAddr(name.name.clone(), ty.clone())
            },
            Expr::Binop { op, l, r, span, ty } => {
                let lo = self.lower_expr(l);
                let ro = self.lower_expr(r);
                let dest = target.unwrap_or_else(|| self.fresh("bin", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Bin {
                        op: *op,
                        l: lo,
                        r: ro,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Unary {
                op,
                e: inner,
                span,
                ty,
            } => {
                let o = self.lower_expr(inner);
                let dest = target.unwrap_or_else(|| self.fresh("un", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Un { op: *op, e: o },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Assign {
                op: _,
                l,
                r,
                span,
                ty,
            } => {
                // 对简单标识符赋值: 直接将 rhs 写入目标变量,
                // 避免 lower_lvalue 产生多余的 copy 指令导致 SSA 重复定义。
                // 注: 复合赋值 (+= 等) 已在 parser 中展开为 a = a op rhs。
                if let Expr::Ident {
                    name, ty: var_ty, ..
                } = l.as_ref()
                {
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    if is_volatile {
                        // 标量类型 volatile 局部变量: 强制走 Store 路径, 不直接 SSA define
                        // 复合类型 (数组/结构体/联合体) 走正常 SSA 路径:
                        // 它们的子访问 (IndexStore/MemberStore) 已带 is_volatile 标志
                        let is_scalar = !matches!(
                            var_ty,
                            Type::Array(_, _) | Type::Struct(_, _, _, _) | Type::Union(_, _, _, _)
                        );
                        if is_scalar {
                            let ro = self.lower_expr(r);
                            let addr = self.fresh(
                                "vaddr",
                                Type::Ptr(Box::new(QualType::new(var_ty.clone()))),
                                span,
                            );
                            self.emit(Inst {
                                dest: Some(addr.clone()),
                                kind: InstKind::AddrOf {
                                    base: name.name.clone(),
                                },
                                span: span.clone(),
                            });
                            self.define(addr.clone());
                            self.emit(Inst {
                                dest: None,
                                kind: InstKind::Store {
                                    e: Operand::Var(addr),
                                    src: ro,
                                    is_volatile: true,
                                },
                                span: span.clone(),
                            });
                            // 仍然创建一个新版本供后续引用
                            let nv = SsaVar {
                                base: name.name.clone(),
                                version: self.next_version(&name.name),
                                ty: var_ty.clone(),
                                span: span.clone(),
                            };
                            self.define(nv.clone());
                            return Operand::Var(nv);
                        }
                    }
                    let new_v = SsaVar {
                        base: name.name.clone(),
                        version: self.next_version(&name.name),
                        ty: var_ty.clone(),
                        span: span.clone(),
                    };
                    self.lower_expr_into(r, new_v.clone());
                    self.define(new_v.clone());
                    return Operand::Var(new_v);
                }
                let ro = self.lower_expr(r);
                if let Some(dest_var) = lower_lvalue(l, &BinOp::Add, ro.clone(), span, ty, self) {
                    return Operand::Var(dest_var);
                }
                ro
            },
            Expr::Cast { ty, e: inner, span } => {
                let o = self.lower_expr(inner);
                let dest = target.unwrap_or_else(|| self.fresh("cast", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Cast {
                        ty: ty.clone(),
                        e: o,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Cond {
                cond,
                then_,
                else_,
                span,
                ty,
            } => {
                let co = self.lower_expr(cond);
                let t = self.lower_expr(then_);
                let f = self.lower_expr(else_);
                let dest = self.fresh("sel", ty.clone(), span);
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Select {
                        cond: co,
                        then_: t,
                        else_: f,
                    },
                    span: span.clone(),
                });
                Operand::Var(dest)
            },
            Expr::Comma { l: _, r, span, ty } => {
                // 丢弃 lhs (在 SSA 化中已通过指令序列完成)
                let _ = span;
                let o = self.lower_expr(r);
                let _ = ty;
                o
            },
            Expr::Call {
                callee,
                args,
                span,
                ty,
            } => {
                let callee_o = self.lower_expr(callee);
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a)).collect();
                let ret_ty = ty.clone();
                let dest = if matches!(ret_ty, Type::Void) {
                    None
                } else {
                    Some(target.unwrap_or_else(|| self.fresh("call", ret_ty.clone(), span)))
                };
                self.emit(Inst {
                    dest: dest.clone(),
                    kind: InstKind::Call {
                        callee: callee_o,
                        args: arg_ops,
                        ret_ty: ret_ty.clone(),
                    },
                    span: span.clone(),
                });
                if let Some(ref d) = dest {
                    self.define(d.clone());
                }
                match dest {
                    Some(v) => Operand::Var(v),
                    None => Operand::Void,
                }
            },
            Expr::Index { arr, idx, span, ty } => {
                let a = self.lower_expr(arr);
                let i = self.lower_expr(idx);
                let dest = target.unwrap_or_else(|| self.fresh("idx", ty.clone(), span));
                // 数组元素访问的 volatile: 取 arr 类型 (Array(Ptr(QT))) 中 QT 的 volatile.
                let is_volatile =
                    matches!(&arr.ty(), Type::Array(elem_qt, _) if elem_qt.is_volatile());
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::IndexLoad {
                        arr: a,
                        idx: i,
                        ty: ty.clone(),
                        is_volatile,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Member {
                expr,
                field,
                span,
                ty,
                is_arrow,
            } => {
                let obj_ty = expr.ty();
                let obj = self.lower_expr(expr);
                let dest = target.unwrap_or_else(|| self.fresh("mem", ty.clone(), span));
                // 结构体字段访问: 若对象本身带 volatile, 则访问沿用.
                let obj_is_volatile = match (&obj_ty, expr.as_ref()) {
                    (Type::Ptr(qt), _) if *is_arrow => qt.is_volatile(),
                    (_, Expr::Ident { name, .. }) if !*is_arrow => self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false),
                    _ => false,
                };
                if *is_arrow {
                    // *obj.field: 先解引用指针, 再访问成员
                    let deref_ty = match &obj_ty {
                        Type::Ptr(inner) => inner.base.clone(),
                        other => other.clone(),
                    };
                    let inner =
                        self.fresh("deref", Type::Ptr(Box::new(QualType::new(ty.clone()))), span);
                    self.emit(Inst {
                        dest: Some(inner.clone()),
                        kind: InstKind::Load {
                            e: obj,
                            ty: ty.clone(),
                            is_volatile: obj_is_volatile,
                        },
                        span: span.clone(),
                    });
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::MemberLoad {
                            obj: Operand::Var(inner),
                            obj_ty: deref_ty,
                            field: field.name.clone(),
                            ty: ty.clone(),
                            is_volatile: obj_is_volatile,
                            is_arrow: false,
                        },
                        span: span.clone(),
                    });
                } else {
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::MemberLoad {
                            obj,
                            obj_ty: obj_ty.clone(),
                            field: field.name.clone(),
                            ty: ty.clone(),
                            is_volatile: obj_is_volatile,
                            is_arrow: false,
                        },
                        span: span.clone(),
                    });
                }
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Deref { e, span, ty } => {
                let o = self.lower_expr(e);
                let dest = target.unwrap_or_else(|| self.fresh("deref", ty.clone(), span));
                // volatile 检测: `e` 的类型若是 Ptr(QT) 且 QT.quals 含 volatile.
                let is_volatile = match &e.ty() {
                    Type::Ptr(qt) => qt.is_volatile(),
                    _ => false,
                };
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Load {
                        e: o,
                        ty: ty.clone(),
                        is_volatile,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::AddrOf { e, span, ty: _ } => {
                if let Expr::Ident { name, .. } = e.as_ref() {
                    let dest = target.unwrap_or_else(|| {
                        self.fresh("addr", Type::Ptr(Box::new(QualType::new(Type::Void))), span)
                    });
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::AddrOf {
                            base: name.name.clone(),
                        },
                        span: span.clone(),
                    });
                    self.define(dest.clone());
                    return Operand::Var(dest);
                }
                Operand::Void
            },
            Expr::PostInc {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PreInc {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PostDec {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PreDec {
                e: operand,
                span,
                ty: _,
            } => {
                // 注意: 这里必须对外层表达式 `e` 取 inc/dec 属性。原实现写成了
                // `matches!(&**e, ...)` 而 `e` 已被模式绑定为操作数 (通常是
                // Expr::Ident), 于是 is_inc 恒为 false —— `x++` 实际被降级成
                // `x--`。修复: 把操作数改绑到 `operand`, 让 `e` 重新指向外层节点。
                let is_inc = matches!(e, Expr::PostInc { .. } | Expr::PreInc { .. });
                // 前自增/前自减表达式的值是"自增后的新值", 后自增/后自减才是旧值。
                // 原实现对四种形式一律返回旧值, `int b = ++x;` 得到的是自增前的值。
                let is_pre = matches!(e, Expr::PreInc { .. } | Expr::PreDec { .. });
                let one = if is_inc { 1i128 } else { -1i128 };
                if let Expr::Ident { name, ty, .. } = operand.as_ref() {
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    // volatile 局部变量: 从内存 Load 当前值, 不走 SSA 版本
                    let (cur_op, addr_op) = if is_volatile {
                        let addr = self.fresh(
                            "vaddr",
                            Type::Ptr(Box::new(QualType::new(ty.clone()))),
                            span,
                        );
                        self.emit(Inst {
                            dest: Some(addr.clone()),
                            kind: InstKind::AddrOf {
                                base: name.name.clone(),
                            },
                            span: span.clone(),
                        });
                        self.define(addr.clone());
                        let load_dest = self.fresh("vload", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(load_dest.clone()),
                            kind: InstKind::Load {
                                e: Operand::Var(addr.clone()),
                                ty: ty.clone(),
                                is_volatile: true,
                            },
                            span: span.clone(),
                        });
                        (Operand::Var(load_dest), Some(Operand::Var(addr)))
                    } else {
                        let cur_v = self.lookup(&name.name).unwrap_or_else(|| SsaVar {
                            base: name.name.clone(),
                            version: 0,
                            ty: ty.clone(),
                            span: span.clone(),
                        });
                        (Operand::Var(cur_v), None)
                    };
                    let one_op = Operand::Int(one);
                    let new_dest = self.fresh("upd", ty.clone(), span);
                    self.emit(Inst {
                        dest: Some(new_dest.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: cur_op.clone(),
                            r: one_op,
                        },
                        span: span.clone(),
                    });
                    // store back (volatile path only)
                    if let Some(addr) = addr_op.clone() {
                        self.emit(Inst {
                            dest: None,
                            kind: InstKind::Store {
                                e: addr,
                                src: Operand::Var(new_dest.clone()),
                                is_volatile,
                            },
                            span: span.clone(),
                        });
                    }
                    let nv = SsaVar {
                        base: name.name.clone(),
                        version: self.next_version(&name.name),
                        ty: ty.clone(),
                        span: span.clone(),
                    };
                    // Non-volatile path: bind nv to new_dest via a copy
                    // (Bin + 0).  Without this, nv is defined but never
                    // assigned, so subsequent reads of the variable would
                    // reference an undefined SSA value.
                    if !is_volatile {
                        self.emit(Inst {
                            dest: Some(nv.clone()),
                            kind: InstKind::Bin {
                                op: BinOp::Add,
                                l: Operand::Var(new_dest.clone()),
                                r: Operand::Int(0),
                            },
                            span: span.clone(),
                        });
                    }
                    self.define(nv.clone());
                    // 表达式结果值:
                    //  - post 形式: 旧值 cur_op
                    //  - pre 形式:  新值 —— volatile 变量必须重新从内存 Load
                    //               (新值刚 Store 进去), 非 volatile 直接用 nv
                    let new_val_op = if is_pre {
                        if let Some(addr) = addr_op.clone() {
                            let rel = self.fresh("vreload", ty.clone(), span);
                            self.emit(Inst {
                                dest: Some(rel.clone()),
                                kind: InstKind::Load {
                                    e: addr,
                                    ty: ty.clone(),
                                    is_volatile: true,
                                },
                                span: span.clone(),
                            });
                            Operand::Var(rel)
                        } else {
                            Operand::Var(nv)
                        }
                    } else {
                        cur_op
                    };
                    // 有 target 时 (`int v = x++;`) 结果必须写进 target:
                    // Assign 分支依赖 lower_expr_into 重置 target, 否则该变量
                    // 只有 define 而没有赋值, 优化后会读到未定义值。
                    let v = target
                        .clone()
                        .unwrap_or_else(|| self.fresh("post", ty.clone(), span));
                    self.emit(Inst {
                        dest: Some(v.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: new_val_op,
                            r: Operand::Int(0),
                        },
                        span: span.clone(),
                    });
                    self.define(v.clone());
                    return Operand::Var(v);
                }
                Operand::Int(one)
            },
            Expr::SizeofTy { ty, .. } => Operand::Int(ty.size() as i128),
            Expr::SizeofExpr { e, .. } => match e.as_ref() {
                // 字符串字面量: C 中为 char[N] 数组 (含 NUL), 返回实际字节数
                Expr::String { data, .. } => Operand::Int(data.len() as i128),
                _ => Operand::Int(e.ty().size() as i128),
            },
            Expr::AlignofTy { ty, .. } => Operand::Int(ty.align() as i128),
            Expr::AlignofExpr { e, .. } => Operand::Int(e.ty().align() as i128),
            Expr::Offsetof { ty, member, .. } => {
                Operand::Int(crate::const_eval::eval_offsetof(ty, member) as i128)
            },
            Expr::AsmExpr {
                asm_str,
                outputs,
                output_names,
                output_constraints,
                inputs,
                input_names,
                input_constraints,
                clobbers,
                volatile,
                span,
                ty,
            } => {
                let mut input_ops: Vec<Operand> =
                    inputs.iter().map(|e| self.lower_expr(e)).collect();
                let mut output_vars = Vec::new();
                for (idx, out) in outputs.iter().enumerate() {
                    if output_constraints.get(idx).is_some_and(|c| c.contains('+')) {
                        input_ops.push(self.lower_expr(out));
                    }
                    if let Expr::Ident { name, ty, .. } = out {
                        let v = SsaVar {
                            base: name.name.clone(),
                            version: self.next_version(&name.name),
                            ty: ty.clone(),
                            span: span.clone(),
                        };
                        self.define(v.clone());
                        output_vars.push(v);
                    }
                }
                let dest = if matches!(ty, Type::Void) {
                    None
                } else {
                    Some(target.unwrap_or_else(|| self.fresh("asm", ty.clone(), span)))
                };
                self.emit(Inst {
                    dest: dest.clone(),
                    kind: InstKind::InlineAsm {
                        asm_str: asm_str.clone(),
                        outputs: outputs.clone(),
                        output_names: output_names.clone(),
                        output_constraints: output_constraints.clone(),
                        output_vars,
                        inputs: input_ops,
                        input_names: input_names.clone(),
                        input_constraints: input_constraints.clone(),
                        clobbers: clobbers.clone(),
                        volatile: *volatile,
                        ty: ty.clone(),
                    },
                    span: span.clone(),
                });
                if let Some(d) = dest {
                    self.define(d.clone());
                    Operand::Var(d)
                } else {
                    Operand::Void
                }
            },
            Expr::VaArg { ap, ty, span } => {
                // B3: 变参取参必须是真实 SSA 节点。落到下面的兜底会被降级成
                // `Operand::Void`, 于是 `x = __builtin_va_arg(ap, T)` 静默读到一个
                // 空操作数 (整个函数体的取参全部消失却不报错)。
                let ap_op = self.lower_expr(ap);
                let dest = target.unwrap_or_else(|| self.fresh("vaarg", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::VaArg {
                        ap: ap_op,
                        ty: ty.clone(),
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            // 复合字面量 / 语句表达式 / `&&label` / _Complex 取部等在此没有
            // SSA 表示。返回 Void 只是「这里没有值」, 但调用方可能正等着把
            // 值写进 target —— 那会变成静默丢初始化。置位 unsupported, 由
            // build_from_func 让整个函数退回 AST 路径。
            _ => {
                self.unsupported = true;
                Operand::Void
            },
        }
    }

    fn lower_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Expr { e, .. } => {
                let _ = self.lower_expr(e);
            },
            Stmt::Return { val, span: _ } => {
                let v = val.as_ref().map(|e| self.lower_expr(e));
                self.set_term(Terminator::Ret { val: v });
                // 返回后所有后续代码在 unreachable BB
                let dead = self.func.unique_bb(&format!("{}.dead", self.cur));
                let _ = dead;
            },
            Stmt::If {
                cond,
                then_,
                else_,
                span: _,
            } => {
                let cond_o = self.lower_expr(cond);
                let then_bb = self.func.unique_bb("if.then");
                let else_bb = self.func.unique_bb("if.else");
                let merge_bb = self.func.unique_bb("if.end");
                self.set_term(Terminator::Branch {
                    cond: cond_o,
                    t: then_bb.clone(),
                    f: else_bb.clone(),
                });
                if let Some(tbb) = self.func.blocks.get_mut(&then_bb) {
                    tbb.preds.push(self.cur.clone());
                    tbb.preds.dedup();
                }
                if let Some(ebb) = self.func.blocks.get_mut(&else_bb) {
                    ebb.preds.push(self.cur.clone());
                    ebb.preds.dedup();
                }
                self.cur = then_bb;
                self.lower_stmt(then_);
                let then_cur = self.cur.clone();
                if let Some(b) = self.func.blocks.get_mut(&then_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(merge_bb.clone());
                        b.succs.push(merge_bb.clone());
                    }
                }
                self.cur = else_bb;
                if let Some(e) = else_ {
                    self.lower_stmt(e);
                }
                let else_cur = self.cur.clone();
                if let Some(b) = self.func.blocks.get_mut(&else_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(merge_bb.clone());
                        b.succs.push(merge_bb.clone());
                    }
                }
                if let Some(mbb) = self.func.blocks.get_mut(&merge_bb) {
                    mbb.preds.push(then_cur);
                    mbb.preds.push(else_cur);
                    mbb.preds.dedup();
                }
                self.cur = merge_bb;
            },
            Stmt::While {
                cond,
                body,
                span: _,
            } => {
                let cond_bb = self.func.unique_bb("while.cond");
                let body_bb = self.func.unique_bb("while.body");
                let end_bb = self.func.unique_bb("while.end");
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(self.cur.clone());
                }
                self.cur = cond_bb.clone();
                let cond_o = self.lower_expr(cond);
                self.set_term(Terminator::Branch {
                    cond: cond_o,
                    t: body_bb.clone(),
                    f: end_bb.clone(),
                });
                if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                    bb.preds.push(self.cur.clone());
                }
                if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                    eb.preds.push(self.cur.clone());
                }
                self.cur = body_bb.clone();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(cond_bb.clone());
                self.lower_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                let body_cur = self.cur.clone();
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(body_cur);
                    cb.preds.dedup();
                }
                self.cur = end_bb;
            },
            Stmt::Do {
                body,
                cond,
                span: _,
            } => {
                let body_bb = self.func.unique_bb("do.body");
                let cond_bb = self.func.unique_bb("do.cond");
                let end_bb = self.func.unique_bb("do.end");
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(body_bb.clone());
                        b.succs.push(body_bb.clone());
                    }
                }
                if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                    bb.preds.push(self.cur.clone());
                }
                self.cur = body_bb.clone();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(cond_bb.clone());
                self.lower_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                let body_cur = self.cur.clone();
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(body_cur);
                }
                self.cur = cond_bb.clone();
                let cond_o = self.lower_expr(cond);
                self.set_term(Terminator::Branch {
                    cond: cond_o,
                    t: body_bb.clone(),
                    f: end_bb.clone(),
                });
                if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                    bb.preds.push(self.cur.clone());
                }
                if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                    eb.preds.push(self.cur.clone());
                }
                self.cur = end_bb;
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                span: _,
            } => {
                if let Some(i) = init {
                    self.lower_stmt(i);
                }
                let cond_bb = self.func.unique_bb("for.cond");
                let body_bb = self.func.unique_bb("for.body");
                let step_bb = self.func.unique_bb("for.step");
                let end_bb = self.func.unique_bb("for.end");
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(self.cur.clone());
                }
                self.cur = cond_bb.clone();
                let cond_o = cond
                    .as_ref()
                    .map(|c| self.lower_expr(c))
                    .unwrap_or(Operand::Int(1));
                self.set_term(Terminator::Branch {
                    cond: cond_o,
                    t: body_bb.clone(),
                    f: end_bb.clone(),
                });
                if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                    bb.preds.push(self.cur.clone());
                }
                if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                    eb.preds.push(self.cur.clone());
                }
                self.cur = body_bb.clone();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(step_bb.clone());
                self.lower_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                let body_cur = self.cur.clone();
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(step_bb.clone());
                        b.succs.push(step_bb.clone());
                    }
                }
                if let Some(sb) = self.func.blocks.get_mut(&step_bb) {
                    sb.preds.push(body_cur);
                }
                self.cur = step_bb.clone();
                if let Some(st) = step {
                    let _ = self.lower_expr(st);
                }
                // Re-evaluate condition with updated variables after body.
                // This ensures the branch uses current SSA versions,
                // not the stale versions from the initial cond_bb.
                let fresh_cond = cond
                    .as_ref()
                    .map(|c| self.lower_expr(c))
                    .unwrap_or(Operand::Int(1));
                self.set_term(Terminator::Branch {
                    cond: fresh_cond,
                    t: body_bb.clone(),
                    f: end_bb.clone(),
                });
                if let Some(b) = self.func.blocks.get_mut(&body_bb) {
                    if !b.preds.contains(&self.cur.clone()) {
                        b.preds.push(self.cur.clone());
                    }
                }
                if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                    if !eb.preds.contains(&self.cur.clone()) {
                        eb.preds.push(self.cur.clone());
                    }
                }
                // Override old cond_bb terminator: jump to body
                // (its instructions provide defs needed by body).
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.term = Terminator::Jump(body_bb.clone());
                    if !cb.succs.contains(&body_bb) {
                        cb.succs.push(body_bb.clone());
                    }
                }
                self.cur = end_bb;
            },
            Stmt::Block { b, .. } => {
                self.lower_block(b);
            },
            Stmt::Break { .. } => {
                if let Some(t) = self.break_stack.last().cloned() {
                    self.set_term(Terminator::Jump(t.clone()));
                    if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                        b.succs.push(t);
                    }
                    let dead = self.func.unique_bb(&format!("{}.dead", self.cur));
                    self.cur = dead;
                }
            },
            Stmt::Continue { .. } => {
                if let Some(t) = self.continue_stack.last().cloned() {
                    self.set_term(Terminator::Jump(t.clone()));
                    if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                        b.succs.push(t);
                    }
                    let dead = self.func.unique_bb(&format!("{}.dead", self.cur));
                    self.cur = dead;
                }
            },
            // P0-4 Phase 2: goto/label 支持
            Stmt::Label { name, stmt, .. } => {
                let label_name = name.name.clone();
                // 创建 label BB (如果尚未创建)
                let label_bb = self
                    .label_bbs
                    .entry(label_name.clone())
                    .or_insert_with(|| self.func.unique_bb(&format!("label.{}", label_name)))
                    .clone();
                // 保存当前变量版本快照 (用于 phi 插入)
                self.label_var_snapshots
                    .insert(label_name, self.current.clone());
                // 从当前 BB 跳转到 label BB
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(label_bb.clone());
                        b.succs.push(label_bb.clone());
                    }
                }
                if let Some(lbb) = self.func.blocks.get_mut(&label_bb) {
                    lbb.preds.push(self.cur.clone());
                    lbb.preds.dedup();
                }
                self.cur = label_bb;
                // 继续处理 label 后面的语句
                self.lower_stmt(stmt);
            },
            Stmt::Goto { target, .. } => {
                let label_name = target.name.clone();
                // 确保目标 label BB 存在
                let target_bb = self
                    .label_bbs
                    .entry(label_name.clone())
                    .or_insert_with(|| self.func.unique_bb(&format!("label.{}", label_name)))
                    .clone();
                // 记录待解析的 goto
                self.pending_gotos.push((self.cur.clone(), label_name));
                // 设置跳转
                self.set_term(Terminator::Jump(target_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(target_bb.clone());
                }
                if let Some(tbb) = self.func.blocks.get_mut(&target_bb) {
                    tbb.preds.push(self.cur.clone());
                    tbb.preds.dedup();
                }
                // goto 后的代码在 unreachable BB
                let dead = self.func.unique_bb(&format!("{}.dead", self.cur));
                self.cur = dead;
            },
            Stmt::GotoIndirect { expr, .. } => {
                // computed goto: 保守处理，跳转到所有已知 label BB
                let _ = self.lower_expr(expr);
                // 保守: 添加边到所有已知 label BB
                for target_bb in self.label_bbs.values() {
                    if let Some(tbb) = self.func.blocks.get_mut(target_bb) {
                        tbb.preds.push(self.cur.clone());
                        tbb.preds.dedup();
                    }
                    if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                        b.succs.push(target_bb.clone());
                    }
                }
                self.set_term(Terminator::Unreachable);
                let dead = self.func.unique_bb(&format!("{}.dead", self.cur));
                self.cur = dead;
            },
            Stmt::Switch { expr, cases, span } => {
                // 密集 case 值走 SwitchTable 终结符
                self.lower_switch(expr, cases, span);
            },
            _ => {}, // 其他: 已通过 is_structured 过滤
        }
    }

    /// 处理 switch 语句: 密集 case 值生成 SwitchTable 终结符
    fn lower_switch(&mut self, expr: &Expr, cases: &[Case], _span: &crate::diagnostics::Span) {
        // 分离普通 case 和 default
        let mut normal_cases: Vec<&Case> = Vec::new();
        let mut default_case: Option<&Case> = None;
        for c in cases {
            if c.val.is_none() {
                default_case = Some(c);
            } else {
                normal_cases.push(c);
            }
        }
        if normal_cases.is_empty() {
            // 只有 default 或空 switch: 直接跳 default 或 exit
            let exit_bb = self.func.unique_bb("sw.exit");
            if let Some(def) = default_case {
                self.set_term(Terminator::Jump(exit_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(exit_bb.clone());
                }
                self.cur = exit_bb;
                self.lower_block(&def.body);
            } else {
                self.set_term(Terminator::Jump(exit_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(exit_bb.clone());
                }
                self.cur = exit_bb;
            }
            return;
        }
        let idx = self.lower_expr(expr);
        // 创建 default BB
        let default_bb = self.func.unique_bb("sw.default");
        let exit_bb = self.func.unique_bb("sw.exit");
        // 收集 case 值和目标 BB
        let mut values: Vec<i128> = Vec::new();
        let mut targets: Vec<String> = Vec::new();
        for c in &normal_cases {
            let val = c.val.as_ref().unwrap();
            let iv = match val {
                Expr::Int { v, .. } => *v,
                _ => 0,
            };
            values.push(iv);
            let case_bb = self.func.unique_bb(&format!("sw.case.{}", iv));
            targets.push(case_bb);
        }
        // 设置 SwitchTable 终结符
        let mut all_succs: Vec<String> = targets.clone();
        all_succs.push(default_bb.clone());
        self.set_term(Terminator::SwitchTable {
            idx,
            values: values.clone(),
            targets: targets.clone(),
            default: default_bb.clone(),
        });
        if let Some(b) = self.func.blocks.get_mut(&self.cur) {
            b.succs = all_succs;
        }
        // 设置 break 栈以便 case 内的 break 能跳出 switch
        self.break_stack.push(exit_bb.clone());
        // 生成每个 case BB
        for (i, case_bb_name) in targets.iter().enumerate() {
            self.cur = case_bb_name.clone();
            if let Some(bb) = self.func.blocks.get_mut(case_bb_name) {
                bb.preds.push(self.cur.clone());
            }
            self.lower_block(&normal_cases[i].body);
            // case 末尾跳到 exit (如果没有 break/return)
            let cur = self.cur.clone();
            if let Some(b) = self.func.blocks.get_mut(&cur) {
                if matches!(b.term, Terminator::Unreachable) {
                    b.term = Terminator::Jump(exit_bb.clone());
                    b.succs.push(exit_bb.clone());
                }
            }
        }
        // 生成 default BB
        self.cur = default_bb.clone();
        if let Some(bb) = self.func.blocks.get_mut(&default_bb) {
            bb.preds.push(self.cur.clone());
        }
        if let Some(def) = default_case {
            self.lower_block(&def.body);
        }
        let cur = self.cur.clone();
        if let Some(b) = self.func.blocks.get_mut(&cur) {
            if matches!(b.term, Terminator::Unreachable) {
                b.term = Terminator::Jump(exit_bb.clone());
                b.succs.push(exit_bb.clone());
            }
        }
        self.break_stack.pop();
        self.cur = exit_bb;
    }

    fn lower_block(&mut self, b: &Block) {
        for item in &b.items {
            match item {
                BlockItem::Stmt(s) => self.lower_stmt(s),
                BlockItem::Decl(Decl::Var(v)) => {
                    // extern 声明引用全局符号, 不创建 SSA 局部变量
                    if v.is_extern {
                        continue;
                    }
                    // 检查初始化式是否包含 SSA 无法表示的模式 (复合字面量/初始化列表)
                    let has_complex_init = v.init.as_ref().is_some_and(|init| {
                        matches!(init, Expr::CompoundLit { .. } | Expr::InitList { .. })
                    });
                    if has_complex_init {
                        // 保留原始声明,不做 SSA 化
                        self.emit(Inst {
                            dest: None,
                            kind: InstKind::PreservedDecl { var: v.clone() },
                            span: v.span.clone(),
                        });
                        // 仍然定义变量以便后续使用
                        let v_0 = SsaVar {
                            base: v.name.name.clone(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        self.define(v_0);
                    } else if let Some(init) = &v.init {
                        let v_0 = SsaVar {
                            base: v.name.name.clone(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        // Lower init expr directly into the declared variable
                        // to avoid creating unnecessary SSA temporaries.
                        self.lower_expr_into(init, v_0.clone());
                        self.define(v_0);
                    } else {
                        let v_0 = SsaVar {
                            base: v.name.name.clone(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        self.define(v_0);
                    }
                },
                _ => {},
            }
        }
    }
}

fn lower_lvalue(
    l: &Expr,
    _op: &BinOp,
    src: Operand,
    span: &Span,
    ty: &Type,
    b: &mut Builder,
) -> Option<SsaVar> {
    if let Expr::Ident {
        name, ty: var_ty, ..
    } = l
    {
        let v = SsaVar {
            base: name.name.clone(),
            version: b.next_version(&name.name),
            ty: var_ty.clone(),
            span: span.clone(),
        };
        // Emit a copy instruction so rebuild_block connects the
        // computed value to the SSA variable name.
        // Use lower_expr_into if src is a simple operand to avoid
        // creating extra temporaries.
        let v_clone = v.clone();
        match &src {
            Operand::Var(_src_var) => {
                // Source is already a variable - emit direct copy
                b.emit(Inst {
                    dest: Some(v_clone.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: src.clone(),
                        r: Operand::Int(0),
                    },
                    span: span.clone(),
                });
            },
            _ => {
                // Source is a constant - emit as immediate assignment
                b.emit(Inst {
                    dest: Some(v_clone.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: src.clone(),
                        r: Operand::Int(0),
                    },
                    span: span.clone(),
                });
            },
        }
        b.define(v.clone());
        return Some(v);
    }
    if let Expr::Deref { e: inner, .. } = l {
        let addr = b.lower_expr(inner);
        let store_volatile = match inner.ty() {
            Type::Ptr(qt) => qt.is_volatile(),
            _ => false,
        };
        b.emit(Inst {
            dest: None,
            kind: InstKind::Store {
                e: addr,
                src,
                is_volatile: store_volatile,
            },
            span: span.clone(),
        });
        let dest = b.fresh("store", ty.clone(), span);
        return Some(dest);
    }
    if let Expr::Index { arr, idx, ty, .. } = l {
        let a = b.lower_expr(arr);
        let i = b.lower_expr(idx);
        let store_volatile = match arr.ty() {
            Type::Array(elem_qt, _) => elem_qt.is_volatile(),
            _ => false,
        };
        b.emit(Inst {
            dest: None,
            kind: InstKind::IndexStore {
                arr: a,
                idx: i,
                src,
                ty: ty.clone(),
                is_volatile: store_volatile,
            },
            span: span.clone(),
        });
        let dest = b.fresh("idxstore", ty.clone(), span);
        return Some(dest);
    }
    if let Expr::Member {
        expr,
        field,
        is_arrow,
        ..
    } = l
    {
        let obj_ty = expr.ty();
        let obj = b.lower_expr(expr);
        let member_volatile = match (&obj_ty, expr.as_ref()) {
            (Type::Ptr(qt), _) if *is_arrow => qt.is_volatile(),
            (_, Expr::Ident { name, .. }) if !*is_arrow => b
                .func
                .local_quals
                .get(name.name.as_str())
                .map(|q| q.is_volatile())
                .unwrap_or(false),
            _ => false,
        };
        if *is_arrow {
            let deref_ty = match &obj_ty {
                Type::Ptr(inner) => inner.base.clone(),
                other => other.clone(),
            };
            let inner = b.fresh("deref", Type::Ptr(Box::new(QualType::new(ty.clone()))), span);
            b.emit(Inst {
                dest: Some(inner.clone()),
                kind: InstKind::Load {
                    e: obj,
                    ty: ty.clone(),
                    is_volatile: member_volatile,
                },
                span: span.clone(),
            });
            b.emit(Inst {
                dest: None,
                kind: InstKind::MemberStore {
                    obj: Operand::Var(inner),
                    obj_ty: deref_ty,
                    field: field.name.clone(),
                    src,
                    ty: ty.clone(),
                    is_volatile: member_volatile,
                    is_arrow: false,
                },
                span: span.clone(),
            });
        } else {
            b.emit(Inst {
                dest: None,
                kind: InstKind::MemberStore {
                    obj,
                    obj_ty: obj_ty.clone(),
                    field: field.name.clone(),
                    src,
                    ty: ty.clone(),
                    is_volatile: member_volatile,
                    is_arrow: false,
                },
                span: span.clone(),
            });
        }
        let dest = b.fresh("memstore", ty.clone(), span);
        return Some(dest);
    }
    None
}

/// 递归收集 block 中所有 Decl::Var 的变量名
fn collect_local_decls(
    items: &[BlockItem],
    out: &mut OrderedNameSet,
    types: &mut HashMap<String, Type>,
    quals: &mut HashMap<String, crate::ast::QualifierFlags>,
) {
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                // extern 声明引用全局符号, 不作为局部变量收集
                if !v.is_extern {
                    out.insert(v.name.name.clone());
                    types.insert(v.name.name.clone(), v.ty.clone());
                    quals.insert(v.name.name.clone(), v.quals);
                }
            },
            BlockItem::Stmt(s) => collect_local_decls_stmt(s, out, types, quals),
            _ => {},
        }
    }
}

fn collect_local_decls_stmt(
    s: &Stmt,
    out: &mut OrderedNameSet,
    types: &mut HashMap<String, Type>,
    quals: &mut HashMap<String, crate::ast::QualifierFlags>,
) {
    match s {
        Stmt::Block { b, .. } => collect_local_decls(&b.items, out, types, quals),
        Stmt::If { then_, else_, .. } => {
            collect_local_decls_stmt(then_, out, types, quals);
            if let Some(e) = else_ {
                collect_local_decls_stmt(e, out, types, quals);
            }
        },
        Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Do { body, .. } => {
            collect_local_decls_stmt(body, out, types, quals);
        },
        Stmt::Switch { cases, .. } => {
            for c in cases {
                collect_local_decls(&c.body.items, out, types, quals);
            }
        },
        Stmt::Label { stmt, .. } => {
            collect_local_decls_stmt(stmt, out, types, quals);
        },
        _ => {},
    }
}

/// Insert phi nodes at loop headers for variables modified in loop bodies.
///
/// When the SSA builder processes loops (while/for/do), it creates a CFG
/// with back edges. Variables modified in the loop body get new SSA versions,
/// but without phi nodes at the loop header, SSA optimization passes cannot
/// correctly reason about loop-carried values.
///
/// This pass:
/// 1. Identifies back edges (latch → header) using dominator analysis
/// 2. For each loop header, collects variables defined in the loop body
/// 3. Inserts phi nodes merging the pre-loop and post-body versions
pub fn insert_loop_phis(func: &mut Function) {
    // Compute dominator tree for correct back-edge detection.
    // A back edge is an edge A→B where B dominates A.
    let doms = compute_dominators(func);
    let mut back_edges: Vec<(String, String)> = Vec::new(); // (latch, header)
                                                            // 必须用 `ordered_block_names` 而非 `&func.blocks`: back_edges 的处理顺序
                                                            // 决定同一 header 上 phi 的排列序, 而 phi 序会经 rebuild 影响产物字节。
    for bb_name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&bb_name) else {
            continue;
        };
        let successors = match &bb.term {
            Terminator::Jump(t) => vec![t.clone()],
            Terminator::Branch { t, f, .. } => vec![t.clone(), f.clone()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s = targets.clone();
                if !s.contains(default) {
                    s.push(default.clone());
                }
                s
            },
            _ => vec![],
        };
        let from_doms = match doms.get(&bb_name) {
            Some(d) => d,
            None => continue,
        };
        for succ in successors {
            // Back edge: target dominates source
            if from_doms.contains(&succ) {
                back_edges.push((bb_name.clone(), succ));
            }
        }
    }
    if back_edges.is_empty() {
        return;
    }
    // For each back edge (latch → header), find variables defined in the
    // loop body and insert phi nodes at the header.
    for (latch, header) in &back_edges {
        // Collect loop body blocks: all blocks that can reach the latch
        // without going through the header (simplified: blocks dominated
        // by the header that can reach the latch).
        let loop_bbs = find_loop_body(func, header, latch);
        // Collect variables defined (assigned) in the loop body
        let mut body_defs: HashMap<String, SsaVar> = HashMap::new();
        for bb_name in &loop_bbs {
            if let Some(bb) = func.blocks.get(bb_name) {
                for inst in &bb.insts {
                    if let Some(d) = &inst.dest {
                        body_defs.insert(d.base.clone(), d.clone());
                    }
                }
            }
        }
        // For each variable defined in the loop body, check if it has
        // different versions at the header entry and latch exit.
        // If so, insert a phi node at the header.
        let header_bb = match func.blocks.get(header) {
            Some(b) => b,
            None => continue,
        };
        // Find the version of each variable used at the header
        let mut header_uses: HashMap<String, SsaVar> = HashMap::new();
        for inst in &header_bb.insts {
            collect_var_uses_inst(&inst.kind, &mut header_uses);
        }
        if let Terminator::Branch { cond, .. } = &header_bb.term {
            collect_var_uses_op(cond, &mut header_uses);
        }
        // Insert phi for each variable that is both used at the header
        // and redefined in the loop body
        let mut new_phis: Vec<Phi> = Vec::new();
        // body_defs 是 HashMap, 直接迭代会把随机序写进 bb.phis; 按名字排序保证可复现。
        let mut body_def_names: Vec<&String> = body_defs.keys().collect();
        body_def_names.sort();
        for base in body_def_names {
            let body_var = &body_defs[base];
            if let Some(header_var) = header_uses.get(base) {
                if header_var.name() != body_var.name() {
                    // Different versions: need a phi node
                    let phi_dest = SsaVar {
                        base: base.clone(),
                        version: body_var.version + 1,
                        ty: body_var.ty.clone(),
                        span: body_var.span.clone(),
                    };
                    new_phis.push(Phi {
                        dest: phi_dest,
                        incoming: vec![
                            (header_var.clone(), "__entry".to_string()),
                            (body_var.clone(), latch.clone()),
                        ],
                    });
                }
            }
        }
        if let Some(bb) = func.blocks.get_mut(header) {
            bb.phis.extend(new_phis);
        }
    }
}

/// P0-4 Phase 2: 在 label BB 入口插入 phi 节点.
///
/// 当 goto 跳转到 label 时，变量版本可能与 label 正常入口不同.
/// 为每个被 goto 跨越的变量插入 phi 节点合并不同版本.
fn insert_label_phis(
    func: &mut Function,
    label_bbs: &HashMap<String, String>,
    _label_var_snapshots: &HashMap<String, HashMap<String, SsaVar>>,
) {
    if label_bbs.is_empty() {
        return;
    }
    // 对每个 label BB，检查是否有多个前驱且前驱的变量版本不同
    // 先把待处理 BB 按名字排序: 不同 label 彼此独立, 但显式定序可防未来改成
    // 全局副作用型逻辑时重新引入 HashMap 迭代序泄漏。
    let mut label_bbs_sorted: Vec<&String> = label_bbs.values().collect();
    label_bbs_sorted.sort();
    for bb_name in label_bbs_sorted {
        let bb = match func.blocks.get(bb_name) {
            Some(b) => b,
            None => continue,
        };
        if bb.preds.len() <= 1 {
            continue; // 只有一个前驱，不需要 phi
        }
        // 收集每个前驱 BB 最后定义的变量版本
        let mut pred_vars: Vec<(String, HashMap<String, SsaVar>)> = Vec::new();
        for pred_name in &bb.preds {
            let pred_bb = match func.blocks.get(pred_name) {
                Some(b) => b,
                None => continue,
            };
            let mut vars: HashMap<String, SsaVar> = HashMap::new();
            for inst in &pred_bb.insts {
                if let Some(d) = &inst.dest {
                    vars.insert(d.base.clone(), d.clone());
                }
            }
            pred_vars.push((pred_name.clone(), vars));
        }
        if pred_vars.len() < 2 {
            continue;
        }
        // 找出在所有前驱中都有定义但版本不同的变量
        let first_vars = &pred_vars[0].1;
        let mut needs_phi: Vec<String> = Vec::new();
        // first_vars 是 HashMap, 必须先排序再收集, 否则 needs_phi 的序 (→ phi 在
        // BB 内的排列序) 会随进程随机种子变化。
        let mut var_names: Vec<&String> = first_vars.keys().collect();
        var_names.sort();
        for base in var_names {
            let var = &first_vars[base];
            let mut all_same = true;
            for (_, other_vars) in &pred_vars[1..] {
                if let Some(other_var) = other_vars.get(base) {
                    if other_var.name() != var.name() {
                        all_same = false;
                        break;
                    }
                }
            }
            if !all_same {
                needs_phi.push(base.clone());
            }
        }
        // 为需要 phi 的变量插入 phi 节点
        if !needs_phi.is_empty() {
            let bb = match func.blocks.get_mut(bb_name) {
                Some(b) => b,
                None => continue,
            };
            for base in &needs_phi {
                // 找到最高版本号 + 1 作为 phi 目标版本
                let max_version = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .map(|v| v.version)
                    .max()
                    .unwrap_or(0);
                let ty = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .next()
                    .map(|v| v.ty.clone())
                    .unwrap_or(Type::Int);
                let span = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .next()
                    .map(|v| v.span.clone())
                    .unwrap_or_else(|| func.span.clone());
                let phi_dest = SsaVar {
                    base: base.clone(),
                    version: max_version + 1,
                    ty,
                    span,
                };
                let incoming: Vec<(SsaVar, String)> = pred_vars
                    .iter()
                    .filter_map(|(pred_name, vars)| {
                        vars.get(base).map(|v| (v.clone(), pred_name.clone()))
                    })
                    .collect();
                if incoming.len() >= 2 {
                    bb.phis.push(Phi {
                        dest: phi_dest,
                        incoming,
                    });
                }
            }
        }
    }
}

/// Find the body blocks of a natural loop (header, latch).
/// Loop body = {header} ∪ {blocks that can reach latch without going through header}
///
/// 返回值按名字排序: 调用方会用它决定 phi 插入序, 直接 `HashSet::into_iter()`
/// 会把进程随机哈希序泄到下游。
fn find_loop_body(func: &Function, header: &str, latch: &str) -> Vec<String> {
    find_loop_body_multi(func, header, std::slice::from_ref(&latch.to_string()))
}

/// 多 latch 版本的自然循环体收集。
///
/// 多个 latch (如 `if (c) continue;` 的 latch 与尾部回边共存) 必须全部参与
/// 反向 DFS: 只从单个 latch 出发会漏掉其它 latch 所在的分支区域, SSA→AST
/// 重建时那部分会被误判为“循环外后继”而发成 `break` (continue 语义丢失,
/// 循环提前终止)。
fn find_loop_body_multi(func: &Function, header: &str, latches: &[String]) -> Vec<String> {
    let mut body: HashSet<String> = HashSet::new();
    body.insert(header.to_string());
    // Reverse DFS from every latch, not going through header
    let mut stack: Vec<String> = latches
        .iter()
        .filter(|l| l.as_str() != header)
        .cloned()
        .collect();
    while let Some(bb) = stack.pop() {
        if !body.insert(bb.clone()) {
            continue;
        }
        if let Some(bb_data) = func.blocks.get(&bb) {
            for pred in &bb_data.preds {
                if pred != header && !body.contains(pred) {
                    stack.push(pred.clone());
                }
            }
        }
    }
    let mut v: Vec<String> = body.into_iter().collect();
    v.sort();
    v
}

/// Collect SSA variables used by an instruction, keyed by base name.
fn collect_var_uses_inst(kind: &InstKind, out: &mut HashMap<String, SsaVar>) {
    match kind {
        InstKind::Bin { l, r, .. } => {
            collect_var_uses_op(l, out);
            collect_var_uses_op(r, out);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } | InstKind::Load { e, .. } => {
            collect_var_uses_op(e, out);
        },
        InstKind::Store { e, src, .. } => {
            collect_var_uses_op(e, out);
            collect_var_uses_op(src, out);
        },
        InstKind::IndexLoad { arr, idx, .. } | InstKind::IndexStore { arr, idx, .. } => {
            collect_var_uses_op(arr, out);
            collect_var_uses_op(idx, out);
        },
        InstKind::Call { callee, args, .. } => {
            collect_var_uses_op(callee, out);
            for a in args {
                collect_var_uses_op(a, out);
            }
        },
        // C++ 零成本 EH: 受保护调用的操作数与普通调用同构处理 (落地垫不引用
        // 任何正常路径的 SSA 值, 它自己就是一个新块的开始)。
        InstKind::Invoke { callee, args, .. } => {
            collect_var_uses_op(callee, out);
            for a in args {
                collect_var_uses_op(a, out);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberStore { obj, .. } => {
            collect_var_uses_op(obj, out);
        },
        InstKind::Select { cond, then_, else_ } => {
            collect_var_uses_op(cond, out);
            collect_var_uses_op(then_, out);
            collect_var_uses_op(else_, out);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                collect_var_uses_op(input, out);
            }
        },
        _ => {},
    }
}

fn collect_var_uses_op(o: &Operand, out: &mut HashMap<String, SsaVar>) {
    if let Operand::Var(v) = o {
        out.entry(v.base.clone())
            .and_modify(|existing| {
                if v.version > existing.version {
                    *existing = v.clone();
                }
            })
            .or_insert_with(|| v.clone());
    }
}

// ============================================================
// Switch -> If-chain 降级 pass
// ============================================================

/// 将函数体中的 switch 语句转换为 if-else 链.
/// 密集 case 值的 switch 保留原样, 由 SSA Builder 生成 SwitchTable 终结符.
/// 这样含 switch 的函数也能进入 SSA 化路径.
pub fn lower_switches_in_func(f: &mut FuncDecl) -> bool {
    if let Some(body) = &mut f.body {
        lower_switches_in_block(body)
    } else {
        false
    }
}

/// 递归扫描 block，将所有 switch 语句替换为 if-else 链.
fn lower_switches_in_block(block: &mut Block) -> bool {
    let mut modified = false;
    let mut new_items = Vec::with_capacity(block.items.len());
    for mut item in block.items.drain(..) {
        match &mut item {
            BlockItem::Stmt(s) => {
                if let Some(new_stmt) = lower_switch_stmt(s) {
                    *s = new_stmt;
                    modified = true;
                }
                // 递归处理嵌套 block
                lower_switches_in_stmt(s);
            },
            BlockItem::Decl(d) => {
                if let Decl::Func(f) = d {
                    if let Some(body) = &mut f.body {
                        if lower_switches_in_block(body) {
                            modified = true;
                        }
                    }
                }
            },
        }
        new_items.push(item);
    }
    block.items = new_items;
    modified
}

/// 递归处理语句中的嵌套 block.
fn lower_switches_in_stmt(s: &mut Stmt) {
    match s {
        Stmt::If { then_, else_, .. } => {
            lower_switches_in_stmt(then_);
            if let Some(e) = else_ {
                lower_switches_in_stmt(e);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            lower_switches_in_stmt(body);
        },
        Stmt::For { body, .. } => {
            lower_switches_in_stmt(body);
        },
        Stmt::Block { b, .. } => {
            lower_switches_in_block(b);
        },
        Stmt::Label { stmt, .. } => {
            lower_switches_in_stmt(stmt);
        },
        _ => {},
    }
}

/// 将单个 switch 语句转换为 if-else 链.
/// 密集 case 值的 switch 不转换 (返回 None), 留给 SSA Builder 生成 SwitchTable.
fn lower_switch_stmt(s: &Stmt) -> Option<Stmt> {
    let Stmt::Switch {
        expr,
        cases,
        span: _,
    } = s
    else {
        return None;
    };
    if cases.is_empty() {
        return None;
    }
    // 密集 case 值也转换为 if-else 链 (SSA SwitchTable 重建仍有问题)
    // if is_dense_switch(cases) { return None; }

    // 分离 default case 和普通 case
    let mut normal_cases: Vec<&Case> = Vec::new();
    let mut default_case: Option<&Case> = None;
    for c in cases {
        if c.val.is_none() {
            default_case = Some(c);
        } else {
            normal_cases.push(c);
        }
    }

    // 从后向前构建 if-else 链
    // 最后是 default (如果有)
    let mut current_else: Option<Box<Stmt>> = default_case.map(|def| {
        Box::new(Stmt::Block {
            b: def.body.clone(),
            span: def.span.clone(),
        })
    });

    // 从后向前遍历普通 case，构建嵌套 if-else
    for case in normal_cases.iter().rev() {
        let case_val = case.val.as_ref().unwrap();
        // 构建条件: expr == case_val
        let cond = Expr::Binop {
            op: BinOp::EqEq,
            l: Box::new(expr.clone()),
            r: Box::new(case_val.clone()),
            span: case.span.clone(),
            ty: expr_ty(expr),
        };
        let then_stmt = Box::new(Stmt::Block {
            b: case.body.clone(),
            span: case.span.clone(),
        });
        let if_stmt = Stmt::If {
            cond,
            then_: then_stmt,
            else_: current_else.take(),
            span: case.span.clone(),
        };
        current_else = Some(Box::new(if_stmt));
    }

    // 最外层的 if 语句就是结果
    current_else.map(|s| *s)
}

/// 判断 switch 的 case 值是否密集 (适合跳转表优化).
/// 密集条件: max - min < 4 * count
fn is_dense_switch(cases: &[Case]) -> bool {
    let mut vals: Vec<i128> = Vec::new();
    for c in cases {
        if let Some(Expr::Int { v, .. }) = &c.val {
            vals.push(*v);
        }
    }
    if vals.len() < 2 {
        return false;
    }
    let min_val = *vals.iter().min().unwrap();
    let max_val = *vals.iter().max().unwrap();
    (max_val - min_val) < 4 * vals.len() as i128
}

/// 获取表达式的类型 (简化版).
fn expr_ty(e: &Expr) -> Type {
    match e {
        Expr::Int { ty, .. } => ty.clone(),
        Expr::Float { ty, .. } => ty.clone(),
        Expr::String { ty, .. } => ty.clone(),
        Expr::Char { ty, .. } => ty.clone(),
        Expr::Ident { ty, .. } => ty.clone(),
        Expr::Binop { ty, .. } => ty.clone(),
        Expr::Unary { ty, .. } => ty.clone(),
        Expr::Call { ty, .. } => ty.clone(),
        Expr::Assign { ty, .. } => ty.clone(),
        Expr::Cond { ty, .. } => ty.clone(),
        Expr::Cast { ty, .. } => ty.clone(),
        Expr::SizeofTy { ty, .. } => ty.clone(),
        Expr::SizeofExpr { .. } => Type::ULong,
        Expr::Index { ty, .. } => ty.clone(),
        Expr::Member { ty, .. } => ty.clone(),
        Expr::AddrOf { ty, .. } => ty.clone(),
        Expr::Deref { ty, .. } => ty.clone(),
        Expr::CompoundLit { ty, .. } => ty.clone(),
        Expr::InitList { ty, .. } => ty.clone(),
        Expr::StmtExpr { ty, .. } => ty.clone(),
        Expr::Comma { ty, .. } => ty.clone(),
        Expr::ComplexLit { ty, .. } | Expr::ComplexIntLit { ty, .. } => ty.clone(),
        Expr::Real { ty, .. } => ty.clone(),
        Expr::Imag { ty, .. } => ty.clone(),
        Expr::VaArg { ty, .. } => ty.clone(),
        Expr::Offsetof { result_ty, .. } => result_ty.clone(),
        Expr::AlignofTy { .. } => Type::ULong,
        Expr::AlignofExpr { .. } => Type::ULong,
        Expr::PostInc { ty, .. }
        | Expr::PostDec { ty, .. }
        | Expr::PreInc { ty, .. }
        | Expr::PreDec { ty, .. } => ty.clone(),
        Expr::AsmExpr { ty, .. } => ty.clone(),
        Expr::LabelAddr { ty, .. } => ty.clone(),
        _ => Type::Int,
    }
}

pub fn build_from_func(f: &FuncDecl) -> Option<Function> {
    let body = f.body.as_ref()?;
    if !is_structured(body) {
        return None;
    }
    let mut func = Function::new(f.name.name.clone(), f.ret_ty.clone(), f.span.clone());
    func.is_cold = f.is_cold;
    func.is_hot = f.is_hot;
    func.is_noreturn = f.is_noreturn;
    // Collect original local variable names, types, and qualifiers for rebuild_block
    collect_local_decls(
        &body.items,
        &mut func.original_locals,
        &mut func.local_types,
        &mut func.local_quals,
    );
    let mut builder = Builder::new(func);
    for p in &f.params {
        if let Some(n) = &p.name {
            let v = SsaVar {
                base: n.name.clone(),
                version: 0,
                ty: p.ty.clone(),
                span: p.span.clone(),
            };
            builder.func.params.push(v.clone());
            // Store parameter qualifiers for alias analysis (restrict)
            builder.func.param_quals.insert(n.name.clone(), p.quals);
            builder.define(v);
        }
    }
    builder.lower_block(body);
    // 只要 lowering 里出现过无法表达的节点, 这份 SSA 就已经缺了某条定义或某
    // 个值; 重建出的 AST 会读未初始化栈槽。退回 AST 路径 (不做本函数 SSA
    // 优化) 才是正确处置 —— 宁可少优化, 不能少语义。
    if builder.unsupported {
        return None;
    }
    // 若最终 BB 没有 terminator, 加 Ret void
    let cur = builder.cur.clone();
    if let Some(b) = builder.func.blocks.get_mut(&cur) {
        if matches!(b.term, Terminator::Unreachable) {
            b.term = Terminator::Ret { val: None };
        }
    }
    let mut func = builder.func;
    // Insert phi nodes at loop headers for variables modified in loop bodies.
    // This enables SSA optimization passes to correctly analyze loop-carried
    // dependencies (induction variables, strength reduction, etc.).
    insert_loop_phis(&mut func);
    // P0-4 Phase 2: Insert phi nodes at label BBs for goto targets
    insert_label_phis(&mut func, &builder.label_bbs, &builder.label_var_snapshots);
    Some(func)
}

// ============================================================
// SSA -> AST 重建器
// ============================================================

/// 返回确定性的 BB 遍历序: 先按 `block_order` (创建序), 再补上 `blocks`
/// 里未出现在 `block_order` 的 key (按名字排序)。
///
/// 为什么需要: `blocks: HashMap<String, BasicBlock>` 的 `values()`/`keys()`
/// 迭代序由进程随机种子决定。任何“递增编号”或“首个胜出”型逻辑（如 alias set id、
/// 变量类型/声明序）一旦建立在它之上, 就会泄漏到产物字节里。同时保留
/// `block_order` 未能覆盖的块, 以免新增块静默丢失。
pub fn ordered_block_names(func: &Function) -> Vec<String> {
    let mut emitted: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(func.blocks.len());
    for n in &func.block_order {
        if func.blocks.contains_key(n) && emitted.insert(n.clone()) {
            out.push(n.clone());
        }
    }
    let mut rest: Vec<&String> = func
        .blocks
        .keys()
        .filter(|k| !emitted.contains(k.as_str()))
        .collect();
    rest.sort();
    out.extend(rest.into_iter().cloned());
    out
}

/// 把 SSA Function 重建为 AST Block (codegen 仍走 AST 路径)。
///
/// 策略:
///   1. 只声明原始局部变量 (来自 func.original_locals), 不声明 SSA 临时变量。
///   2. 单次使用的 SSA 临时变量在其使用处内联展开, 避免多余栈槽。
///   3. phi 节点在 merge BB 用对原变量赋值处理。
pub fn rebuild_block(func: &Function) -> Block {
    let mut items: Vec<BlockItem> = Vec::new();
    let entry = func.entry.clone();
    let mut visited: HashSet<String> = HashSet::new();
    let mut env: HashMap<String, SsaVar> = HashMap::new();

    // 1. 只声明原始局部变量 (不声明 SSA 临时变量)
    let param_names: HashSet<String> = func.params.iter().map(|p| p.base.clone()).collect();
    // 收集已通过 PreservedDecl 保留原始声明的变量名
    let preserved_vars: HashSet<String> = func
        .blocks
        .values()
        .flat_map(|bb| bb.insts.iter())
        .filter_map(|inst| match &inst.kind {
            InstKind::PreservedDecl { var } => Some(var.name.name.clone()),
            _ => None,
        })
        .collect();

    // 收集所有 SSA 定义中的基础变量名及其类型
    // 用于为不在 original_locals 中但有多次赋值的变量生成声明
    //
    // 必须按 `ordered_block_names` (创建序) 而不是 `blocks.values()` (HashMap 随机序)
    // 遍历: 同一 base 的多个 SSA 版本可能携带不同 `ty`, `or_insert_with` 的
    // "首个胜出" 规则会因遍历序而选到不同类型; 而且这里得到的名字序会被下面
    // 直接拼进 `decl_names`, 决定局部变量声明序 → 决定栈槽偏移。
    let mut all_def_types: HashMap<String, Type> = HashMap::new();
    let mut all_def_order = OrderedNameSet::new();
    for bb_name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&bb_name) else {
            continue;
        };
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                if all_def_order.insert(d.base.clone()) {
                    all_def_types.insert(d.base.clone(), d.ty.clone());
                }
            }
        }
        for phi in &bb.phis {
            if all_def_order.insert(phi.dest.base.clone()) {
                all_def_types.insert(phi.dest.base.clone(), phi.dest.ty.clone());
            }
        }
    }

    // phi 的 dest 永远不会由指令赋值: rebuild_bb 只把它映射到 env 里的某个
    // 已有 SSA 值。若在这里把它当成局部变量声明, codegen 会为它分配栈槽但
    // 没有任何写入, 读取时拿到未初始化值 —— `int z = a && b;` 之类经
    // lower_logical_and 生成 phi 的表达式会静默出错。因此 phi dest 一律不声明。
    let phi_dest_names: HashSet<String> = func
        .blocks
        .values()
        .flat_map(|bb| bb.phis.iter())
        .map(|p| phi_name(&p.dest))
        .collect();

    let mut decl_names: Vec<String> = func.original_locals.iter().cloned().collect();
    // 追加: 非 _ 开头、非参数、非 original_locals、非 preserved 的变量
    // 这些是 lower_ir 生成的非临时变量（如 fresh_var 生成的非临时名），
    // 需要声明否则 codegen 会按隐式 int 处理导致类型错误
    // 注意: 这里遵循 `all_def_order`(首次定义序) 而非 HashMap 随机序。
    for name in all_def_order.iter() {
        if phi_dest_names.contains(name) {
            continue;
        }
        if name.starts_with('_') {
            continue;
        }
        if param_names.contains(name) {
            continue;
        }
        if func.original_locals.contains(name) {
            continue;
        }
        if preserved_vars.contains(name) {
            continue;
        }
        decl_names.push(name.clone());
    }

    for name in &decl_names {
        if param_names.contains(name) {
            continue;
        }
        // 已通过 PreservedDecl 保留原始声明, 跳过自动声明
        if preserved_vars.contains(name) {
            continue;
        }
        // Use the stored type from local_types if available, otherwise try to infer from instructions
        let ty = func.local_types.get(name).cloned().unwrap_or_else(|| {
            all_def_types.get(name).cloned().unwrap_or_else(|| {
                func.blocks
                    .values()
                    .flat_map(|bb| bb.insts.iter())
                    .find_map(|inst| {
                        inst.dest
                            .as_ref()
                            .filter(|d| &d.base == name)
                            .map(|d| d.ty.clone())
                    })
                    .unwrap_or(Type::Int)
            })
        });
        // 保留原始类型限定符 (volatile/const/restrict),
        // 防止 volatile 变量的读写被优化器错误移除
        let quals = func
            .local_quals
            .get(name)
            .copied()
            .unwrap_or(crate::ast::QualifierFlags::NONE);
        items.push(BlockItem::Decl(Decl::Var(crate::ast::VarDecl {
            ty,
            name: crate::ast::Ident {
                name: name.clone(),
                span: func.span.clone(),
            },
            init: None,
            span: func.span.clone(),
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
            quals,
            addr_space: crate::ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        })));
    }

    // 2. 构建内联替换映射: 单次使用的 SSA 临时变量在使用处内联
    let mut subst: HashMap<String, Option<Expr>> = HashMap::new();

    // 收集所有被用作操作数的 SSA 变量
    let mut used_ssa: HashSet<String> = HashSet::new();
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            collect_op_uses(&inst.kind, &mut used_ssa);
        }
        match &bb.term {
            Terminator::Ret { val: Some(o) } => collect_op_uses_op(o, &mut used_ssa),
            Terminator::Branch { cond, .. } => collect_op_uses_op(cond, &mut used_ssa),
            Terminator::SwitchTable { idx, .. } => collect_op_uses_op(idx, &mut used_ssa),
            _ => {},
        }
    }

    // 对每个 SSA 定义: 如果是临时变量且只被使用一次, 标记为内联
    for bb_name in &func.block_order {
        if let Some(bb) = func.blocks.get(bb_name) {
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    let ssa_name = d.name();
                    // 「合成临时值」的判定必须覆盖生产端的**全部**命名方案:
                    // `_xxx` (历史上 lower_ir 的临时名) 与 `dcc_t<序号>_xxx`
                    // (lower_ir::fresh_syn, 为保证 base 全局唯一 / 类型不被同
                    // base 的不同 SSA 版本坍缩而采用). 漏掉后者不是「少内联一次」,
                    // 而是**静默错值**: `rebuild_cycle` 在能提出循环条件时会整体
                    // 丢弃节点头块的普通指令 (那里只有 `cond_expr.is_none()` 才
                    // emit), 前提是条件操作数已被本表 (subst) 内联成表达式; 判定
                    // 失效后 `while (i < 3)` 的这次比较连同写入一起消失, 只剩
                    // `Stmt::While{cond: Ident "dcc_t1__tmp"}` 读一个从未赋值的
                    // 局部 (0), 循环体一次都不执行.
                    // D46: `_` 前缀**不能单独**说明这是编译器临时量 —— obstack 这类
                    // 系统头里 `__o` / `__len` / `__value` 都是用户局部, 它们同样落在
                    // original_locals 里。少了这道守卫, 单次使用的赋值会被从定义点抽走
                    // 并在合并点重算 (静默错值 / 循环不终止), 与下面那一半同判据。
                    let is_temp = (d.base.starts_with('_')
                        && !func.original_locals.contains(&d.base))
                        || (is_lower_ir_temp_base(&d.base)
                            && !func.original_locals.contains(&d.base));
                    let use_count = used_ssa.get(&ssa_name).map_or(0, |_| {
                        let mut count = 0;
                        for b in func.blocks.values() {
                            for i in &b.insts {
                                count += op_count_in_kind(&i.kind, &ssa_name);
                            }
                            match &b.term {
                                Terminator::Ret { val: Some(o) } => {
                                    count += op_count_in_op(o, &ssa_name);
                                },
                                Terminator::Branch { cond, .. } => {
                                    count += op_count_in_op(cond, &ssa_name);
                                },
                                Terminator::SwitchTable { idx, .. } => {
                                    count += op_count_in_op(idx, &ssa_name);
                                },
                                _ => {},
                            }
                        }
                        count
                    });
                    // 有副作用的临时结果 (如返回值被丢弃的 Call) 在
                    // use_count==0 时不允许内联: 表达式存入 subst 后没有任何
                    // 使用点消费, 重建时会被跳过, 副作用随之丢失.
                    let side_effect_unused = use_count == 0 && inst_has_side_effect(&inst.kind);
                    // C++ 零成本 EH: 受保护调用与落地垫序言**永不内联**。
                    // 内联等于把定义点丢掉、在使用处重算: 前者会让 LSDA 里登记
                    // 的地址区间指向一条不存在的调用指令 (异常找不到帧), 后者会
                    // 让落地垫序言不再是一条独立语句 (rax/rdx 被覆盖)。
                    let is_eh_pinned = matches!(
                        inst.kind,
                        InstKind::Invoke { .. } | InstKind::EhLandingPad { .. }
                    );
                    let inlineable =
                        is_temp && use_count <= 1 && !side_effect_unused && !is_eh_pinned;
                    if inlineable {
                        let resolved = inst_to_expr_resolved(
                            &inst.kind,
                            &subst,
                            &inst.span,
                            func,
                            inst.dest.as_ref().map(|v| &v.ty),
                        );
                        subst.insert(ssa_name, Some(resolved));
                    } else {
                        subst.insert(ssa_name, None);
                    }
                }
            }
        }
    }

    let doms = compute_dominators(func);
    let mut cx = RebuildCtx {
        func,
        doms: &doms,
        subst: &subst,
        visited: &mut visited,
        env: &mut env,
    };
    rebuild_bb(&entry, &mut cx, &mut items, None, None);
    // C++ 零成本异常: 落地垫区不属于正常 CFG (只由 unwinder 按地址区间进入),
    // 上面的结构化重建从 entry 出发走不到它们。在函数体末尾以
    // `Label + 平铺语句 + Goto` 的形式补发射。
    rebuild_eh_blocks(func, &mut cx, &mut items);
    // `goto` 标签块同样可能不在 entry 可达的结构化路径上 (标签体接在
    // `<bb>.dead` 之后), 这里补发射, 保证不留悬空 `goto`。
    rebuild_goto_label_blocks(func, &mut cx, &mut items);
    Block {
        items,
        span: func.span.clone(),
    }
}

/// 主重建从 `entry` 走不到的 `goto` 标签块, 在函数体末尾补发射。
///
/// 与 `rebuild_eh_blocks` 的回入点兜底同构, WHY 必须有: 标签定义在
/// `return`/`goto` 之后时 (GCC 的 `… goto error; return 0; error: {…}` 收尾形态),
/// lowering 把标签体接在一个**无人跳转**的 `<bb>.dead` 块后面
/// (见 `lower_ir.rs::revive_after_terminator`); 结构化重建只沿可达边走, 标签块
/// 因此不会进入产物, 而 `Stmt::Goto` 已经指向它 —— 悬空标签在汇编期就是
/// `unknown label`, 在带标签重定位的实现里更是静默错位。
///
/// 判据用 `label#<块名>` 这个「已贴过标签」键而不是块名本身: 标签只要在**任何**
/// 一条路径上贴出来过, `goto` 就有了落点, 不需要再补一份没有标签的重复主体。
fn rebuild_goto_label_blocks(
    func: &Function,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
) {
    if func.goto_labels.is_empty() {
        return;
    }
    let missing: Vec<String> = func
        .goto_labels
        .iter()
        .filter(|name| {
            func.blocks.contains_key(*name) && !cx.visited.contains(&format!("label#{}", name))
        })
        .cloned()
        .collect();
    for name in missing {
        rebuild_bb(&name, cx, out, None, None);
    }
}

/// 把一条 SSA 指令翻译成 AST 语句并追加到 `out`。
///
/// `rebuild_bb` (结构化重建) 与 `rebuild_eh_blocks` (落地垫平铺发射) 共用同一份
/// 翻译规则: 否则受保护调用与落地垫序言在两条路径上的语义会漂移 —— 实测只
/// 在其中一处特殊处理, `Stmt::Invoke` 的包装会时有时无, LSDA 登记的地址区间
/// 因此指向不存在的调用指令 (抛异常时找不到帧)。
fn push_inst_stmt(inst: &Inst, bb_name: &str, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    let func = cx.func;
    let subst = cx.subst;
    // C++ 零成本异常: 落地垫序言必须是一条**专用语句** (后端要在标签后的第一
    // 条指令把 %rax/%rdx 溢出到槽位), 不能退化成一次赋值表达式。
    if let InstKind::EhLandingPad { selector } = &inst.kind {
        let Some(obj) = inst.dest.as_ref() else {
            return;
        };
        let sel = selector;
        cx.env.insert(obj.name(), obj.clone());
        cx.env.insert(sel.name(), sel.clone());
        let mk_ident = |v: &SsaVar| Expr::Ident {
            name: crate::ast::Ident {
                name: v.base.clone(),
                span: v.span.clone(),
            },
            span: v.span.clone(),
            ty: v.ty.clone(),
        };
        out.push(BlockItem::Stmt(Stmt::EhLandingPad {
            label: crate::ast::Ident {
                name: bb_name.to_string(),
                span: func.span.clone(),
            },
            object: Box::new(mk_ident(obj)),
            selector: Box::new(mk_ident(sel)),
            span: func.span.clone(),
        }));
        return;
    }
    // 受保护调用: 先按普通调用生成一条语句, 再用 `Stmt::Invoke` 把那条语句整体
    // 包起来 —— 后端以被包装语句的地址区间作为 LSDA call-site 区间。
    let eh_wrap: Option<(Option<String>, Vec<crate::ast::EhAction>)> = match &inst.kind {
        InstKind::Invoke {
            unwind, actions, ..
        } => Some((unwind.clone(), actions.clone())),
        _ => None,
    };
    if let Some(d) = &inst.dest {
        cx.env.insert(d.name(), d.clone());
        let ssa_name = d.name();
        if let Some(Some(_)) = subst.get(&ssa_name) {
            return;
        }
        let rhs = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, Some(&d.ty));
        let assign = Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: d.base.clone(),
                    span: d.span.clone(),
                },
                span: d.span.clone(),
                ty: d.ty.clone(),
            }),
            r: Box::new(rhs),
            span: inst.span.clone(),
            ty: d.ty.clone(),
        };
        out.push(BlockItem::Stmt(Stmt::Expr {
            e: assign,
            span: inst.span.clone(),
        }));
    } else {
        let e = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, None);
        out.push(BlockItem::Stmt(Stmt::Expr {
            e,
            span: inst.span.clone(),
        }));
    }
    if let Some((lp, actions)) = eh_wrap {
        // 上面必定刚追入了一条语句; 取回它并包装。若拿不到 (不是语句形态)
        // 则保持原样推回, 不牺牲已有代码。
        let Some(BlockItem::Stmt(call)) = out.pop() else {
            return;
        };
        out.push(BlockItem::Stmt(Stmt::Invoke {
            call: Box::new(call),
            landing_pad: lp.map(|name| crate::ast::Ident {
                name,
                span: func.span.clone(),
            }),
            actions,
            span: func.span.clone(),
        }));
    }
}

/// 在函数体末尾平铺发射落地垫区。
///
/// 发射顺序 = `eh_unwind_blocks` 的登记序 (由 lowering 保证确定), 因为该顺序
/// 直接决定落地垫在 `.text` 中的位置与 LSDA call-site 表里的 landing pad 偏移,
/// 必须是产物可复现的单一真源。区内**不**做结构化循环/条件恢复: 每条边都用
/// 显式 `goto`, 因此一个块只会发射一次, 且跳转目标可以是任意块
/// (其他落地垫块, 或带 `eh_reentry_labels` 标签的正常规块)。
fn rebuild_eh_blocks(func: &Function, cx: &mut RebuildCtx<'_>, out: &mut Vec<BlockItem>) {
    if func.eh_unwind_blocks.is_empty() {
        return;
    }
    // 兜底: 仍有回入点没被发射过就不能留悬空 `goto`。
    //
    // 正常情况下的 try 汇合块一定在入口可达的条带上 (lowering 把 `current_bb`
    // 切到它继续下探)。但整块 try 处于死代码 (如 `if (0) { try{...}catch{...} }`)
    // 时, 结构化重建从 entry 走不到它, 而落地垫区仍会发 catch 体里的
    // `goto try_end` —— 链接期就是 undefined reference。这里按平铺模式补发射
    // 未贴标签的回入点 (`rebuild_bb` 自己负责贴标签, 并已访问的后继直接为空),
    // 而不是只报错: 死代码不该让编译失败。
    let missing: Vec<String> = func
        .eh_reentry_labels
        .iter()
        .filter(|name| {
            func.blocks.contains_key(*name) && !cx.visited.contains(&format!("label#{}", name))
        })
        .cloned()
        .collect();
    for name in missing {
        rebuild_bb(&name, cx, out, None, None);
    }
    for name in &func.eh_unwind_blocks {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        let bb = bb.clone();
        // 同一个落地垫块可能被多个调用点共享, 只发射一次。
        if !cx.visited.insert(name.clone()) {
            continue;
        }
        let mut items: Vec<BlockItem> = Vec::new();
        for phi in &bb.phis {
            if let Some((src, _)) = phi.incoming.first() {
                cx.env.insert(phi_name(&phi.dest), src.clone());
            }
        }
        for inst in &bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            if let InstKind::PreservedDecl { var } = &inst.kind {
                items.push(BlockItem::Decl(Decl::Var(var.clone())));
                continue;
            }
            push_inst_stmt(inst, name, cx, &mut items);
        }
        match &bb.term {
            Terminator::Ret { val } => {
                let e = val
                    .as_ref()
                    .map(|o| resolve_operand(o, cx.env, cx.subst, func));
                items.push(BlockItem::Stmt(Stmt::Return {
                    val: e,
                    span: func.span.clone(),
                }));
            },
            Terminator::Jump(t) => items.push(BlockItem::Stmt(Stmt::Goto {
                target: crate::ast::Ident {
                    name: t.clone(),
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            })),
            Terminator::Branch { cond, t, f } => {
                let cond_e = resolve_operand(cond, cx.env, cx.subst, func);
                let mk_goto = |n: &str| Stmt::Goto {
                    target: crate::ast::Ident {
                        name: n.to_string(),
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                };
                items.push(BlockItem::Stmt(Stmt::If {
                    cond: cond_e,
                    then_: Box::new(mk_goto(t)),
                    else_: Some(Box::new(mk_goto(f))),
                    span: func.span.clone(),
                }));
            },
            // 落地垫区内的 `Unreachable` = 正常永远走不到 (如 `_Unwind_Resume`
            // 后的填充); 不发任何跳转, 自然落入下一段。
            // `SwitchTable` 不出现在落地垫区 (分派只按 selector 比较)。
            Terminator::Unreachable | Terminator::SwitchTable { .. } => {},
        }
        out.push(BlockItem::Stmt(Stmt::Label {
            name: crate::ast::Ident {
                name: name.clone(),
                span: func.span.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items,
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            }),
            span: func.span.clone(),
        }));
    }
}

fn phi_name(v: &SsaVar) -> String {
    v.name()
}

/// 识别 lower_ir `fresh_syn` 产出的合成临时值 base 名: `dcc_t<序号>_<后缀>`.
///
/// 这些名字由编译器生成、全局唯一、从不与用户局部变量重名 (`fresh_syn` 会跳过
/// 重名候选), 因此可以和 `_` 前缀名一样参与「单次使用即内联」的重建: 内联后进
/// 循环条件的表达式会在每次迭代重算, 语义正确.
fn is_lower_ir_temp_base(base: &str) -> bool {
    let rest = match base.strip_prefix("dcc_t") {
        Some(r) => r,
        None => return false,
    };
    match rest.find('_') {
        Some(idx) => {
            let digits = &rest[..idx];
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        },
        None => false,
    }
}

/// 判断某条 SSA 指令是否为优化 pass 插入的 hint/metadata (不对应真实计算).
/// 这些指令以 Store 到 `__dcc_` 前缀符号的形式存在, 例如:
///   - register_allocation: `__dcc_regalloc_done`
///   - auto_parallelization: `__dcc_parallel_hint`
///   - pgo: `__dcc_hot_hint` / `__dcc_cold_hint`
///
/// 在 SSA→AST 重建时必须丢弃, 否则会生成对不存在全局变量的访问.
/// 但 section 标记 (`__dcc_section_hot` / `__dcc_section_cold`) 除外:
/// 它们需要被保留为符号引用, 供 codegen 把热/冷函数放入不同 section.
fn is_pass_hint_inst(kind: &InstKind) -> bool {
    if let InstKind::Store {
        e: Operand::SymAddr(name, _),
        ..
    } = kind
    {
        name.starts_with("__dcc_") && !name.starts_with("__dcc_section_")
    } else {
        false
    }
}

/// 指令是否带有不可消除的副作用 (Call / Store / volatile InlineAsm 等)。
/// SSA→AST 重建时, 即使其结果未被使用也不能整条丢弃。
fn inst_has_side_effect(kind: &InstKind) -> bool {
    match kind {
        InstKind::Call { .. }
        | InstKind::Invoke { .. }
        | InstKind::EhLandingPad { .. }
        | InstKind::Store { .. }
        | InstKind::IndexStore { .. }
        | InstKind::MemberStore { .. } => true,
        // volatile asm 始终保留；非 volatile asm 带输出也保留
        InstKind::InlineAsm {
            volatile, outputs, ..
        } => *volatile || !outputs.is_empty(),
        _ => false,
    }
}

/// 循环体重建时判断「自然循环之外、但只能整体返回」的块。
///
/// `find_loop_body` 只收集能沿前驱走到 latch 的块 (自然循环定义), 因此**循环体内
/// 直接 `return`** 的块 (terminator 是 `Ret`, 没有任何后继) 不在 body_set 里。
/// 旧实现在这种目标上一律发 `Stmt::Break`, 于是
/// `while (n > 0) { if (n == 3) return 42; n = n - 1; } return 0;`
/// 被重建成 `if (n==3) break;` —— **返回值 42 静默消失**, 函数返回循环之后的值
/// (C++ 后端经 `rebuild_block` 走这条路, C 前端直接建 AST 故不受影响)。
///
/// 只有当该块 ① 无 phi、② 仅有单一前驱 (即它不是多条路径的汇聚出口, 不存在
/// 需要按路径合并的值) 时, 才可以原地展开成 `Stmt::Return`; 其余情形仍按
/// `break` 处理, 保持循环出口汇聚块 (带 phi 的 `while_end`) 的既有正确行为。
fn is_loop_exit_pure_return(target: &str, func: &Function) -> bool {
    let Some(bb) = func.blocks.get(target) else {
        return false;
    };
    if !matches!(bb.term, Terminator::Ret { .. }) {
        return false;
    }
    if !bb.phis.is_empty() {
        return false;
    }
    let mut uniq: HashSet<&str> = HashSet::new();
    for p in &bb.preds {
        uniq.insert(p.as_str());
    }
    uniq.len() == 1
}

/// 循环体外目标块能不能就地展开成「本块语句 + 逐出循环」。
///
/// 背景: `rebuild_cycle` 按**路径**重建循环体, 目标是「不在循环体内」的分支目标
/// 会直接射成 `break`。当该目标块自己带语句时 (实测
/// `for (...) { if (i == 1) { printf("X"); break; } printf("L"); }`), 那些语句随
/// 目标块一起被丢弃 —— dcc 只打 `L`, g++ 打 `LX`。判据:
///   * 本块没有自己的语句 → 与 `break` 完全等价, 不展开 (避免无意义的重复)。
///   * header 的直接出口不展开: 那是循环的**正常后继**, 由循环之后的续体发射一次;
///     展开会让它的语句在 break 路径与落出路径上各跑一遍 (双份执行)。
///   * 任何 latch (含非回边后继的循环体块) 的后继也不展开: do-while / 带尾判的
///     循环里「正常落出」不经过 header, 落出块同样由循环之后的续体发射一次。
///   * 前驱必须全在循环内 (含 header): 否则循环外的路径也会进入本块, 同样双份执行。
///
/// 展开后本块的 terminator (跳出循环的 Jump) 会自然递归成 `break`, 因此不会把循环
/// 出口块的内容带进来。
fn should_inline_loop_exit_target(
    target: &str,
    func: &Function,
    header: &str,
    body: &HashSet<String>,
) -> bool {
    let Some(bb) = func.blocks.get(target) else {
        return false;
    };
    if bb.insts.iter().all(|i| is_pass_hint_inst(&i.kind)) {
        return false;
    }
    if let Some(h) = func.blocks.get(header) {
        if h.succs.iter().any(|s| s == target && !body.contains(s)) {
            return false;
        }
    }
    // do-while 这类「条件在尾部」的循环: 正常落出由 latch 的非回边后继完成,
    // 那个落出块同样属于循环之后的续体, 内联会双份执行。
    for (name, b) in func.blocks.iter() {
        if name == header || !body.contains(name) {
            continue;
        }
        if !b.succs.iter().any(|s| s == header) {
            continue;
        }
        if b.succs.iter().any(|s| s == target) {
            return false;
        }
    }
    bb.preds
        .iter()
        .all(|p| p.as_str() == header || body.contains(p.as_str()))
}

/// SSA→AST 结构化重建 (`rebuild_bb` / `rebuild_cycle`) 的共享上下文。
///
/// 把一路沿递归透传的 5 个参数 (`func` / `doms` / `subst` / `visited` /
/// `env`) 聚成一个结构体, 让两条重建入口的签名不再超长。其中前三个是
/// 只读视角, 后两个是随重建推进的可变状态。
///
/// 分支 / `switch` 的每条路径需要各自独立的 `env` 副本, 因此在
/// 递归调用处就地派生子上下文 (`RebuildCtx { env: &mut path_env, .. }`),
/// 语义与原先逐参数克隆传递完全一致。`subst` 自重建入口起只读
/// (`resolve_operand` / `inst_to_expr_resolved` 均为 `&` 签名, 字段类型
/// `&'a HashMap` 杜绝任何路径改写它), 路径间直接共享同一引用 ——
/// 曾经的逐路径 `subst.clone()` 在深嵌套 Branch 下按路径指数复制整张
/// 内联表达式表 (libcpp `macro.cc` SSA→AST 重建实测热点, D97 配套)。
struct RebuildCtx<'a> {
    /// 正在重建的 SSA 函数: 块表 / block_order / span 等只读信息
    func: &'a Function,
    /// 支配树 (块名 → 支配它的块名集合): 回边与循环识别用, 只读
    doms: &'a HashMap<String, HashSet<String>>,
    /// SSA 变量名 → 可内联表达式 (`None` = 已定义但不可内联), 只读
    subst: &'a HashMap<String, Option<Expr>>,
    /// 已整体发射过的块; 仅直线条带区 (`loop_ctx.is_none()`) 生效
    visited: &'a mut HashSet<String>,
    /// SSA 变量名 → 当前活跃的 SSA 版本, 随 phi / 指令赋值推进
    env: &'a mut HashMap<String, SsaVar>,
}

/// 循环体内一条**离开**循环体集合的边该如何结构化表达。
///
/// 目标块是用户 `goto` 的标签时必须发非结构化的 `goto`: `break` 的落点是本循环的
/// 结构出口后继, 与标签块通常不是同一个块 (实测 libcpp `pch.cc` 的
/// `while(..){ .. goto bail; } return acc; bail: return -acc+100;` —— 发 `break`
/// 让 `goto bail` 落到 `return acc`, 返回 19 而非 81)。其余情况保持原有 `break`
/// 语义, 零行为变化。
fn loop_exit_edge_stmt(func: &Function, target: &str) -> Stmt {
    if func.is_goto_label(target) {
        return Stmt::Goto {
            target: crate::ast::Ident {
                name: target.to_string(),
                span: func.span.clone(),
            },
            span: func.span.clone(),
        };
    }
    Stmt::Break {
        span: func.span.clone(),
    }
}

/// 「只出不回」的循环内块是否必须就地展开, 而不是塌成 `break`。
///
/// 循环体里承载 `goto L` 的那个块到不了任何回边, 因而不属于自然环
/// (`find_loop_body_multi` 的定义), 于是进入它的边被当成「离开循环」。但 `break`
/// 的落点是循环的**结构出口后继**, 与 `L` 通常不是同一个块 —— 实测 libcpp
/// `pch.cc` 的 `cpp_valid_state`: `goto bail` 变成 `break` 后落到 `return acc`,
/// 返回 19 而不是 `-acc+100`, 且 `bail:` 的整块语句体从产物里消失。
///
/// 只对「终态指向用户 goto 标签」的块放宽 (其余循环跳出边一字不改), 所以影响面
/// 限于本来就已经错的形状; 就地展开后由 `rebuild_bb` 自己在标签边上发
/// `Stmt::Goto` (见 [`loop_exit_edge_stmt`]), 多级嵌套时逐层命中同一判据。
fn exit_block_jumps_to_goto_label(func: &Function, bb: &str) -> bool {
    let term = match func.blocks.get(bb) {
        Some(b) => &b.term,
        None => return false,
    };
    match term {
        Terminator::Jump(t) => func.is_goto_label(t),
        Terminator::Branch { t, f, .. } => func.is_goto_label(t) || func.is_goto_label(f),
        _ => false,
    }
}

fn rebuild_bb(
    bb_name: &str,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
    loop_ctx: Option<(&str, &HashSet<String>)>,
    // 直线条带区里的**汇聚点**: 走到它就立即返回, 由调用方 (产生分支的那个
    // `Terminator::Branch`) 在 If **之后**发射一次。仅在 `loop_ctx.is_none()`
    // 时有意义 (循环体内两条路径本来各自以 continue/break 结束)。
    stop_at: Option<&str>,
) {
    // 从上下文取出只读视角: 都是 Copy 的共享引用, 取出后与 `cx` 的可变借用
    // 互不冲突 (就地派生子上下文时仍可继续使用)。
    let func = cx.func;
    let doms = cx.doms;
    let subst = cx.subst;
    // In loop-internal mode, we rebuild blocks per-path so that join points
    // (e.g. for_inc reached from both branches of an if) are not skipped.
    // Each *straight-line* path in a structured loop ends with continue or
    // break; a nested loop header reached inside the body is a cycle entry
    // whose back edge would otherwise be followed as a normal edge and
    // recurse forever (header -> body -> latch -> header -> ...). That case
    // is converged by the `is_cycle_entry` branch below (nested
    // `rebuild_cycle`), which is also why the check must run in loop-internal
    // mode, not only at top level.
    if loop_ctx.is_none() {
        // 根因修复: 以前这里直接把汇聚块内联进**第一条**被重建的路径
        // (`Jump(join)` 递归下去) 并用共享的 `visited` 把它标记成已处理,
        // 于是另一条路径重建时它返回空 (`else_: None`), If **之后**的所有
        // 语句只会在条件为真时执行 —— 静默错值/跳初始化后的全部代码.
        // 典型现场: `if (__cxa_guard_acquire(g)) { init; release; } 后续代码`
        // 使函数局部 static 只在首次调用时执行函数体 (其余调用直接返回),
        // `if (c) {...} ...` 同理 (C 路径不受影响, 它不走这个重建)。
        if let Some(s) = stop_at {
            if bb_name == s {
                return;
            }
        }
        if !cx.visited.insert(bb_name.to_string()) {
            return;
        }
    }
    let bb = match func.blocks.get(bb_name) {
        Some(b) => b,
        None => return,
    };
    // In loop-internal mode, reaching the loop header means continue.
    if let Some((lh, _)) = loop_ctx {
        if bb_name == lh {
            out.push(BlockItem::Stmt(Stmt::Continue {
                span: func.span.clone(),
            }));
            return;
        }
        // D97 配套: 循环体内也做汇聚点收敛。以前只有直线条带区 (`loop_ctx.is_none()`)
        // 认 `stop_at`, 循环体把两条分支各自「走到底」再重复展开下游 —— 于是一个
        // 循环体里 K 个顺序菱形 (`if` / `&&` / `||` 短路) 产生 2^K 条路径, 每条
        // 重新展开同一份下游汇聚链: 输出**值正确** (逐条与 g++ 对拍一致) 但
        // 中间工作量与产物 AST 规模按菱形数**指数增长** (实测 libcpp `macro.cc`
        // `stringify_arg` 81 块循环体 → RSS 冲 4GB OOM)。这里把与直线条带区同构的
        // `stop_at` 提前返回引进循环内模式: 两条分支在最近的汇聚块处各自返回,
        // 汇聚块由 `Branch` 处理器在 `If` **之后**发射一次 —— 把指数收敛回线性。
        // 必须在上面的「循环头→continue」之后: `stop_at` 恰为循环头时 continue 优先。
        if let Some(s) = stop_at {
            if bb_name == s {
                return;
            }
        }
    }
    // Detect if this block is a cycle entry (target of a back edge).
    // If so, emit a while loop to represent the cyclic CFG.
    //
    // 这一检查在循环体内同样必须做: 到达当前循环 header 的路径在上面的
    // `bb_name == lh` 分支已经变成 `continue` 提前返回, 所以循环内模式走到
    // 这里的块若仍是回边目标, 它必然是**嵌套内层循环**的 header。以前只在
    // `loop_ctx.is_none()` 时识别环, 内层回边 (latch -> inner header) 被当作
    // 普通边继续递归展开, `header -> body -> latch -> header -> ...` 无限互
    // 递归 —— C++ 后端任意两层 for/while 嵌套都栈溢出 (根因修复)。
    // C++ 零成本 EH: 落地垫 / catch 区用 `goto` 回入正常规块, 这些块因此必须留下标签。
    // 用户 `goto` 的标签块 (`Function::goto_labels`) 走同一套机制: 结构化重建只有
    // `break`/`continue` 两种跳出手段, 没有标签就无处安放 `goto`。
    //
    // 标签挂在**空块**上: 后端发射 `label:` 后紧跟空块不产生任何指令, 所以正常
    // 执行流照常落到本块的第一条语句, `goto label` 也恰好落到同一位置 —— 两者
    // 共用同一个入口点, 不需要把整个块的内容包进一层嵌套 (那会改变块内变量的
    // 作用域)。
    //
    // 重复标签 = 汇编器错误, 所以单独用一个带命名空间前缀的 `visited` key 记录
    // 「已贴过标签」, 而不是只处理直线条带区:
    //   * 直线条带区本来就由上面的 `visited` 保证每个块只展开一次, 于是这里也只会
    //     贴一次标签。
    //   * 循环体内 (`loop_ctx.is_some()`) 由 `rebuild_cycle` 按**路径**分别重建 ——
    //     这是为了让循环里的汇聚点不被某条路径吃掉, 代价是同一个汇聚块会被展开多次。
    //     以前只在这种模式下不贴标签, 于是「循环体内的 try 正常走完」的回入点成为
    //     悬空 `goto` (链接期 undefined reference)。现在按第一次贴标签并就地展开,
    //     后续路径改成 `goto label`: 两条路径本就是同一个汇聚块, 落到同一份后续代码
    //     正是它们应有的语义。
    //
    // 本检查必须在 `is_cycle_entry` 之前: 回入点恰好是循环头 (如 `while (true)` 里
    // 最后一句是 try) 时, 标签仍要发在循环之前, `goto` 才能正确重入循环。
    if func.is_forced_label(bb_name) {
        let label_key = format!("label#{}", bb_name);
        if cx.visited.insert(label_key) {
            out.push(BlockItem::Stmt(Stmt::Label {
                name: crate::ast::Ident {
                    name: bb_name.to_string(),
                    span: func.span.clone(),
                },
                stmt: Box::new(Stmt::Block {
                    b: Block {
                        items: Vec::new(),
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                span: func.span.clone(),
            }));
        } else if loop_ctx.is_some() {
            out.push(BlockItem::Stmt(Stmt::Goto {
                target: crate::ast::Ident {
                    name: bb_name.to_string(),
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            }));
            return;
        }
    }
    if is_cycle_entry(bb_name, func, doms) {
        rebuild_cycle(bb_name, cx, out, stop_at, loop_ctx);
        return;
    }
    let bb = bb.clone();
    // 0. phi 处理: 将前驱的 SSA 值映射到 phi dest 的基础名
    for phi in &bb.phis {
        for (src, pred) in &phi.incoming {
            if pred == bb_name || cx.env.contains_key(&phi_name(&phi.dest)) {
                cx.env.insert(phi_name(&phi.dest), src.clone());
            }
        }
        if let Some((src, _)) = bb.phis.first().and_then(|p| p.incoming.first()) {
            cx.env.insert(phi_name(&phi.dest), src.clone());
        }
    }
    // 1. 翻译指令为 AST 赋值语句
    for inst in &bb.insts {
        // 跳过 SSA pass 插入的 hint/metadata 指令
        if is_pass_hint_inst(&inst.kind) {
            continue;
        }
        // PreservedDecl: 直接输出原始变量声明
        if let InstKind::PreservedDecl { var } = &inst.kind {
            out.push(BlockItem::Decl(Decl::Var(var.clone())));
            continue;
        }
        push_inst_stmt(inst, bb_name, cx, out);
    }
    // 2. 翻译 terminator -> AST 后, 继续后继
    match &bb.term {
        Terminator::Ret { val } => {
            let e = val
                .as_ref()
                .map(|o| resolve_operand(o, cx.env, subst, func));
            out.push(BlockItem::Stmt(Stmt::Return {
                val: e,
                span: func.span.clone(),
            }));
        },
        Terminator::Jump(t) => {
            if let Some((lh, body_set)) = loop_ctx {
                if t == lh {
                    out.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                } else if body_set.contains(t) {
                    rebuild_bb(t, cx, out, loop_ctx, stop_at);
                } else if is_loop_exit_pure_return(t, func)
                    || should_inline_loop_exit_target(t, func, lh, body_set)
                    || exit_block_jumps_to_goto_label(func, t)
                {
                    // 循环体内的 `return` 块 (见 `is_loop_exit_pure_return` 注释),
                    // 或「先做事再跳出循环」的 break 路径块 (见
                    // `should_inline_loop_exit_target` 注释): 展开成对应语句, 不能只发
                    // `break` / `return` 把本块的代码丢掉。
                    rebuild_bb(t, cx, out, loop_ctx, stop_at);
                } else {
                    out.push(BlockItem::Stmt(loop_exit_edge_stmt(func, t)));
                }
            } else {
                rebuild_bb(t, cx, out, loop_ctx, stop_at);
            }
        },
        Terminator::Branch { cond, t, f } => {
            // 两条路径的**公共汇聚点** (沿「唯一前驱 + 无条件跳转」链向前走的
            // 第一个多入边块)。发现后: 两条路径都走到它即返回, If 之后把它作为
            // 续体发射一次 —— 否则它会被内联进第一条路径, 另一条路径直接跳过
            // (见函数开头 `stop_at` 处的根因说明)。
            //
            // 只在直线条带区做: 循环体内由 rebuild_cycle 自己处理收敛。
            // D97 配套: 循环体内**也**计算汇聚点, 但只接受「落在循环头或本循环
            // 体内」的汇聚点 (把新行为锁在循环内部, 任何跨到循环体外/出口的
            // 分支仍走原来的 `None` 路径 —— 零回归面)。配合函数内新的循环内
            // `stop_at` 提前返回, 两条臂在最近的体内汇聚块各自返回, 汇聚块在
            // `If` 之后只发一次 —— 把 K 个顺序菱形的指数重展开收敛回线性。
            let join = match loop_ctx {
                None => branch_join(bb_name, t, f, func),
                Some((lh, body_set)) => branch_join(bb_name, t, f, func)
                    .filter(|j| j.as_str() == lh || body_set.contains(j.as_str())),
            };
            let path_stop = join.as_deref().or(stop_at);
            let cond_e = resolve_operand(cond, cx.env, subst, func);
            let mut then_items: Vec<BlockItem> = Vec::new();
            let mut then_env = cx.env.clone();
            match loop_ctx {
                Some((lh, _)) if t == lh => {
                    then_items.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                },
                Some((lh, body_set)) if !body_set.contains(t) => {
                    if is_loop_exit_pure_return(t, func)
                        || should_inline_loop_exit_target(t, func, lh, body_set)
                        || exit_block_jumps_to_goto_label(func, t)
                    {
                        rebuild_bb(
                            t,
                            &mut RebuildCtx {
                                func,
                                doms,
                                subst,
                                visited: &mut *cx.visited,
                                env: &mut then_env,
                            },
                            &mut then_items,
                            loop_ctx,
                            path_stop,
                        );
                    } else {
                        then_items.push(BlockItem::Stmt(loop_exit_edge_stmt(func, t)));
                    }
                },
                _ => {
                    rebuild_bb(
                        t,
                        &mut RebuildCtx {
                            func,
                            doms,
                            subst,
                            visited: &mut *cx.visited,
                            env: &mut then_env,
                        },
                        &mut then_items,
                        loop_ctx,
                        path_stop,
                    );
                },
            }
            let mut else_items: Vec<BlockItem> = Vec::new();
            let mut else_env = cx.env.clone();
            match loop_ctx {
                Some((lh, _)) if f == lh => {
                    else_items.push(BlockItem::Stmt(Stmt::Continue {
                        span: func.span.clone(),
                    }));
                },
                Some((lh, body_set)) if !body_set.contains(f) => {
                    if is_loop_exit_pure_return(f, func)
                        || should_inline_loop_exit_target(f, func, lh, body_set)
                        || exit_block_jumps_to_goto_label(func, f)
                    {
                        rebuild_bb(
                            f,
                            &mut RebuildCtx {
                                func,
                                doms,
                                subst,
                                visited: &mut *cx.visited,
                                env: &mut else_env,
                            },
                            &mut else_items,
                            loop_ctx,
                            path_stop,
                        );
                    } else {
                        else_items.push(BlockItem::Stmt(loop_exit_edge_stmt(func, f)));
                    }
                },
                _ => {
                    rebuild_bb(
                        f,
                        &mut RebuildCtx {
                            func,
                            doms,
                            subst,
                            visited: &mut *cx.visited,
                            env: &mut else_env,
                        },
                        &mut else_items,
                        loop_ctx,
                        path_stop,
                    );
                },
            }
            out.push(BlockItem::Stmt(Stmt::If {
                cond: cond_e,
                then_: Box::new(Stmt::Block {
                    b: Block {
                        items: then_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                }),
                else_: if else_items.is_empty() {
                    None
                } else {
                    Some(Box::new(Stmt::Block {
                        b: Block {
                            items: else_items,
                            span: func.span.clone(),
                        },
                        span: func.span.clone(),
                    }))
                },
                span: func.span.clone(),
            }));
            // 汇聚点作为 If **之后**的续体发射 (只发一次: `stop_at` 已经阻止任何
            // 一条路径把它内联进去)。若它就是外层区域的停止点, 则交给外层发射。
            if let Some(j) = join {
                // 循环内: 汇聚点恰为循环头时不重发。两条臂到达循环头时已经
                // 各自发过一次 `continue` (入口的「循环头→continue」优先于本处的
                // `stop_at` 返回), 再发一次就多一个不可达的 `continue`。
                let j_is_header = matches!(loop_ctx, Some((lh, _)) if lh == j.as_str());
                if !j_is_header && Some(j.as_str()) != stop_at {
                    rebuild_bb(&j, cx, out, loop_ctx, stop_at);
                }
            }
        },
        Terminator::Unreachable => {},
        Terminator::SwitchTable {
            idx,
            values,
            targets,
            default,
        } => {
            let idx_e = resolve_operand(idx, cx.env, subst, func);
            let mut cases = Vec::new();
            // Each case branch rebuilds its path independently with its own
            // visited set, so that shared downstream blocks (e.g. switch_end)
            // are processed for each case rather than skipped on subsequent
            // cases due to the first case marking them visited.
            for (v, target) in values.iter().zip(targets.iter()) {
                let mut target_items: Vec<BlockItem> = Vec::new();
                let mut target_env = cx.env.clone();
                let mut case_visited = cx.visited.clone();
                // `None`: 每条 case 自带 visited 副本, 链上的多入边块在各条
                // case 路径里各自展开 (与旧行为一致), 因此不走 `stop_at` 机制。
                rebuild_bb(
                    target,
                    &mut RebuildCtx {
                        func,
                        doms,
                        subst,
                        visited: &mut case_visited,
                        env: &mut target_env,
                    },
                    &mut target_items,
                    loop_ctx,
                    None,
                );
                cases.push(Case {
                    val: Some(Expr::Int {
                        v: *v,
                        span: func.span.clone(),
                        ty: Type::Int,
                    }),
                    range_end: None,
                    body: Block {
                        items: target_items,
                        span: func.span.clone(),
                    },
                    span: func.span.clone(),
                });
            }
            // default case
            let mut def_items: Vec<BlockItem> = Vec::new();
            let mut def_env = cx.env.clone();
            let mut def_visited = cx.visited.clone();
            rebuild_bb(
                default,
                &mut RebuildCtx {
                    func,
                    doms,
                    subst,
                    visited: &mut def_visited,
                    env: &mut def_env,
                },
                &mut def_items,
                loop_ctx,
                None,
            );
            cases.push(Case {
                val: None,
                range_end: None,
                body: Block {
                    items: def_items,
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            });
            out.push(BlockItem::Stmt(Stmt::Switch {
                expr: idx_e,
                cases,
                span: func.span.clone(),
            }));
        },
    }
}

/// Check if a block is the target of a back edge (cycle entry).
fn is_cycle_entry(bb_name: &str, func: &Function, doms: &HashMap<String, HashSet<String>>) -> bool {
    for (name, bb) in &func.blocks {
        if !is_back_edge(name, bb_name, doms) {
            continue;
        }
        let succs = match &bb.term {
            Terminator::Jump(t) => vec![t.as_str()],
            Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
                if !s.contains(&default.as_str()) {
                    s.push(default.as_str());
                }
                s
            },
            _ => vec![],
        };
        if succs.contains(&bb_name) {
            return true;
        }
    }
    false
}

/// 把「必须先于条件求值执行的指令表达式」按顺序接成逗号表达式前缀 (D88b)。
///
/// `fold_cond_prefix([a, b], c)` = `(a, (b, c))`: 逐个求值 `a`/`b` 并丢弃其值,
/// 整个表达式的值与类型就是 `c` 的 —— 与「按序发射语句后取条件」逐字等价。
/// 抽成纯函数是因为「前缀顺序 + 值归属」这两条都只有逐值比对才发现错。
fn fold_cond_prefix(prefix: Vec<Expr>, cond: Expr, span: &Span) -> Expr {
    let cond_ty = cond.ty();
    let mut acc = cond;
    for e in prefix.into_iter().rev() {
        acc = Expr::Comma {
            l: Box::new(e),
            r: Box::new(acc),
            span: span.clone(),
            ty: cond_ty.clone(),
        };
    }
    acc
}

/// Emit a while loop for a cyclic CFG region.
///
/// Strategy:
/// 1. Find the latch block (source of the back edge to header).
/// 2. Collect loop body blocks via reverse DFS from latch (not going through header).
/// 3. Header instructions are NOT emitted outside the loop; the loop condition
///    is resolved via `resolve_operand` which inlines temporary variables. 只能
///    内联掉的指令才会这么消失; 物化下来的定义另折成条件前缀 (D88b,
///    见 `fold_cond_prefix`)。
/// 4. Body blocks are emitted in order; back edges become `continue`, exits become `break`.
///
/// `outer_ctx` 是调用方所处的**外层**循环上下文 (`loop_ctx`, 顶层为 `None`):
/// 重建嵌套循环时, 循环出口的续体必须回到外层上下文 (外层循环体里的
/// 后继块仍要按外层循环展开, 落到外层 header 时发 `continue`), 而不是
/// 当作顶层直线条带。
fn rebuild_cycle(
    header: &str,
    cx: &mut RebuildCtx<'_>,
    out: &mut Vec<BlockItem>,
    stop_at: Option<&str>,
    outer_ctx: Option<(&str, &HashSet<String>)>,
) {
    // 同 `rebuild_bb`: 只读视角取出为局部, 与下面的可变上下文互不借用。
    let func = cx.func;
    let doms = cx.doms;
    let subst = cx.subst;
    let header_bb = match func.blocks.get(header) {
        Some(b) => b,
        None => return,
    };
    // Mark header as visited so we don't re-enter it via rebuild_bb
    cx.visited.insert(header.to_string());

    // Find all back edges that target the header (latch -> header).
    let mut latches: Vec<String> = Vec::new();
    for (name, bb) in &func.blocks {
        if name == header {
            continue;
        }
        if !is_back_edge(name, header, doms) {
            continue;
        }
        let succs: Vec<&str> = match &bb.term {
            Terminator::Jump(t) => vec![t.as_str()],
            Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
                if !s.contains(&default.as_str()) {
                    s.push(default.as_str());
                }
                s
            },
            _ => vec![],
        };
        if succs.contains(&header) {
            latches.push(name.clone());
        }
    }
    if latches.is_empty() {
        // No back edge found — should not happen for a cycle entry.
        // Fall back to rebuilding the header as a normal block.
        return;
    }
    // Collect loop body blocks via reverse DFS from **all** latches (excluding
    // header). 单 latch 会漏掉 continue 类 latch 所在的分支区域 (见
    // `find_loop_body_multi` 注释)。
    let body_bbs_set: HashSet<String> = find_loop_body_multi(func, header, &latches)
        .into_iter()
        .filter(|b| b != header)
        .collect();

    // Handle header phi nodes: map phi dest to the entry (first incoming) version.
    // In the AST representation, there is only one variable per base name,
    // so SSA phi semantics are captured by mutable variable assignments in the body.
    for phi in &header_bb.phis {
        if let Some((entry_src, _)) = phi.incoming.first() {
            cx.env.insert(phi_name(&phi.dest), entry_src.clone());
        }
    }

    // Determine loop condition from header's branch terminator.
    // For a while-loop, the header is the condition block and we extract
    // the condition expression.  For a do-while (header is a body block
    // whose terminator is a Jump), the condition lives inside the loop
    // body and is expressed as `if (!cond) break;`.
    //
    // `header_is_internal_if`: 头块的 Branch 两条出边**都留在循环体内**且都不是回边
    // —— 那它是源码里的 `if`, 不是循环条件。do-while (体块当头块) 与 `while(1){...}`
    // 都是这个形状。此前只靠 `cond_expr = None` 表达「这不是循环条件」, 但下面的
    // body_entries 仍把 t 与 f **顺序直线发射**, 于是 `if/else` 结构整个消失:
    // else 链被排在体内的出口判定之后成为死代码, 条件值被完全丢弃
    // (`&&` 的左操作数也一并丢)。这是静默错值, 不是报错。
    let header_is_internal_if = match &header_bb.term {
        Terminator::Branch { t, f, .. } => {
            body_bbs_set.contains(t)
                && body_bbs_set.contains(f)
                && !is_back_edge(header, t, doms)
                && !is_back_edge(header, f, doms)
        },
        _ => false,
    };
    let cond_expr: Option<Expr> = match &header_bb.term {
        Terminator::Branch { cond, t, f } => {
            let t_in_body = body_bbs_set.contains(t);
            let f_in_body = body_bbs_set.contains(f);
            let t_back = is_back_edge(header, t, doms);
            let f_back = is_back_edge(header, f, doms);
            let t_continues = t_in_body || t_back;
            let f_continues = f_in_body || f_back;
            if t_continues && !f_continues {
                Some(resolve_operand(cond, cx.env, subst, func))
            } else if f_continues && !t_continues {
                // Negate condition
                let cond_e = resolve_operand(cond, cx.env, subst, func);
                Some(Expr::Unary {
                    op: crate::ast::UnOp::Not,
                    e: Box::new(cond_e),
                    span: func.span.clone(),
                    ty: Type::Int,
                })
            } else {
                None
            }
        },
        _ => None, // infinite loop or non-branch header (e.g. do-while)
    };

    // D88b: 提取出循环条件时, 节点头块的普通指令会被整体丢弃 (见下面
    // `if cond_expr.is_none()`)。那个丢弃只对「已全部折进条件表达式」的头块成立:
    // 凡是**物化的定义** (多次使用因而未被内联的临时量、用户局部变量的新版本) 或
    // 只有副作用的指令 (Store / 丢弃返回值的 Call), 丢弃就是代码丢失。实测 C++ 侧
    //   `while (j++ < 3) {...}`  -> 自增消失 (挂死) / 旧值未赋值 (读到垃圾指针 -> 段错误)
    //   `while ((i = i + 1) < 3) {...}` -> 赋值消失 (挂死)
    // 而同一源码的 C 管线正常 —— 差别只在 C++ 前端把带副作用的条件求值整个放在
    // 头块。这里把头块的物化指令按原顺序折成**逗号表达式前缀**接在条件之前:
    //   `while (dcc_t_cap = j, j = dcc_t_cap + 1, dcc_t_cap < 3)`
    // 这与「每次迭代先按序执行头块指令、再判条件」逐字等价; `continue` 在 C 里回到
    // 条件求值, 因而也会重跑前缀 —— 正是自增/赋值在 `continue` 下应有的行为。
    // 无法折叠的形状 (如 `PreservedDecl`: 声明不是一次求值) 保持既有行为, 不改动
    // 其它任何发射路径。
    let cond_expr = match cond_expr {
        Some(cond) => {
            let mut prefix: Vec<Expr> = Vec::new();
            let mut foldable = true;
            for inst in &header_bb.insts {
                if is_pass_hint_inst(&inst.kind) {
                    continue;
                }
                if matches!(inst.kind, InstKind::PreservedDecl { .. }) {
                    foldable = false;
                    break;
                }
                if let Some(e) = inst_to_stmt_expr(inst, subst, func) {
                    prefix.push(e);
                }
            }
            if foldable && !prefix.is_empty() {
                Some(fold_cond_prefix(prefix, cond, &func.span))
            } else {
                Some(cond)
            }
        },
        None => None,
    };

    // Determine loop body entry block(s) and exit blocks from header terminator.
    // For while-loop: header is cond block, body entry = the successor that's
    // inside the loop, exit = the successor outside the loop.
    // For do-while/infinite: header is a body block, we start recursing from it.
    let mut body_entries: Vec<String> = Vec::new();
    let mut exit_blocks: Vec<String> = Vec::new();
    let mut seen_exit: HashSet<String> = HashSet::new();
    match &header_bb.term {
        Terminator::Branch { t, f, .. } => {
            let t_in_body = body_bbs_set.contains(t);
            let f_in_body = body_bbs_set.contains(f);
            let t_back = is_back_edge(header, t, doms);
            let f_back = is_back_edge(header, f, doms);
            if header_is_internal_if {
                // 两条链由下面 `body_entries` 循环之后的 `Stmt::If` 重建负责,
                // 这里不能再把它们当成「并列的循环入口」直线铺开。
            } else {
                if t_in_body && !t_back {
                    body_entries.push(t.clone());
                }
                if f_in_body && !f_back {
                    body_entries.push(f.clone());
                }
            }
            if !t_in_body && !t_back && seen_exit.insert(t.clone()) {
                exit_blocks.push(t.clone());
            }
            if !f_in_body && !f_back && seen_exit.insert(f.clone()) {
                exit_blocks.push(f.clone());
            }
        },
        Terminator::Jump(t) => {
            if body_bbs_set.contains(t) && !is_back_edge(header, t, doms) {
                body_entries.push(t.clone());
            } else if !is_back_edge(header, t, doms) {
                exit_blocks.push(t.clone());
            }
        },
        Terminator::SwitchTable {
            targets, default, ..
        } => {
            for t in targets {
                if body_bbs_set.contains(t) && !is_back_edge(header, t, doms) {
                    body_entries.push(t.clone());
                } else if !is_back_edge(header, t, doms) && seen_exit.insert(t.clone()) {
                    exit_blocks.push(t.clone());
                }
            }
            if body_bbs_set.contains(default) && !is_back_edge(header, default, doms) {
                body_entries.push(default.clone());
            } else if !is_back_edge(header, default, doms) && seen_exit.insert(default.clone()) {
                exit_blocks.push(default.clone());
            }
        },
        _ => {},
    }
    // Also scan all body blocks for exit successors (for break, etc.)
    for bb_name in body_bbs_set.iter() {
        let bb = match func.blocks.get(bb_name) {
            Some(b) => b,
            None => continue,
        };
        let succs: Vec<&str> = match &bb.term {
            Terminator::Jump(t) => vec![t.as_str()],
            Terminator::Branch { t, f, .. } => vec![t.as_str(), f.as_str()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s: Vec<&str> = targets.iter().map(|t| t.as_str()).collect();
                if !s.contains(&default.as_str()) {
                    s.push(default.as_str());
                }
                s
            },
            _ => vec![],
        };
        for s in succs {
            if s == header {
                continue;
            }
            if body_bbs_set.contains(s) {
                continue;
            }
            if is_back_edge(bb_name, s, doms) {
                continue;
            }
            if seen_exit.insert(s.to_string()) {
                exit_blocks.push(s.to_string());
            }
        }
    }
    let exit_succ = exit_blocks.into_iter().next();

    // Emit loop body using rebuild_bb in loop-internal mode.
    // Start with the header instructions if the header is a body block
    // (do-while, infinite loop). Then recurse from each body entry block;
    // rebuild_bb handles all control flow recursively, converting jumps to
    // the loop header into `continue` and jumps out of the loop into `break`.
    let mut body_items: Vec<BlockItem> = Vec::new();
    if cond_expr.is_none() {
        for inst in &header_bb.insts {
            if is_pass_hint_inst(&inst.kind) {
                continue;
            }
            emit_rebuild_inst(inst, &mut body_items, cx.env, subst, func);
        }
    }
    if header_is_internal_if {
        // 头块的 Branch 是源码里的 `if`: 分别重建两条链, 再合成一个带 then/else 的
        // `Stmt::If` 接在头块指令之后。每条链都用头块之后的 env/subst **副本**起步,
        // 否则一条路径上的变量定义会漏进另一条 (SSA→AST 的 env 是路径敏感的)。
        if let Terminator::Branch { cond, t, f } = &header_bb.term {
            let cond_e = resolve_operand(cond, cx.env, subst, func);
            let mk_block = |items: Vec<BlockItem>| Stmt::Block {
                b: Block {
                    items,
                    span: func.span.clone(),
                },
                span: func.span.clone(),
            };
            let mut arms: Vec<Vec<BlockItem>> = Vec::new();
            for bb in [t, f] {
                let mut path_items: Vec<BlockItem> = Vec::new();
                let mut path_env = cx.env.clone();
                rebuild_bb(
                    bb,
                    &mut RebuildCtx {
                        func,
                        doms,
                        subst,
                        visited: &mut *cx.visited,
                        env: &mut path_env,
                    },
                    &mut path_items,
                    Some((header, &body_bbs_set)),
                    stop_at,
                );
                arms.push(path_items);
            }
            let mut arms_it = arms.into_iter();
            let then_items = arms_it.next().unwrap_or_default();
            let else_items = arms_it.next().unwrap_or_default();
            body_items.push(BlockItem::Stmt(Stmt::If {
                cond: cond_e,
                then_: Box::new(mk_block(then_items)),
                else_: Some(Box::new(mk_block(else_items))),
                span: func.span.clone(),
            }));
        }
    }
    for entry in &body_entries {
        let mut entry_env = cx.env.clone();
        rebuild_bb(
            entry,
            &mut RebuildCtx {
                func,
                doms,
                subst,
                visited: &mut *cx.visited,
                env: &mut entry_env,
            },
            &mut body_items,
            Some((header, &body_bbs_set)),
            stop_at,
        );
    }
    // Emit the while loop
    let cond = cond_expr.unwrap_or(Expr::Int {
        v: 1,
        span: func.span.clone(),
        ty: Type::Int,
    });
    out.push(BlockItem::Stmt(Stmt::While {
        cond,
        body: Box::new(Stmt::Block {
            b: Block {
                items: body_items,
                span: func.span.clone(),
            },
            span: func.span.clone(),
        }),
        span: func.span.clone(),
    }));
    // Continue from exit block (回到外层循环上下文, 顶层调用时 outer_ctx 为 None)
    if let Some(exit) = exit_succ {
        rebuild_bb(&exit, cx, out, outer_ctx, stop_at);
    }
}

/// 计算每个块的前驱个数 (含回边; 同一终结符重复的目标只计一次)。
fn predecessor_counts(func: &Function) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for bb in func.blocks.values() {
        let mut succs: Vec<&str> = Vec::new();
        match &bb.term {
            Terminator::Jump(t) => succs.push(t.as_str()),
            Terminator::Branch { t, f, .. } => {
                succs.push(t.as_str());
                succs.push(f.as_str());
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for tg in targets {
                    succs.push(tg.as_str());
                }
                succs.push(default.as_str());
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
        let mut uniq: HashSet<&str> = HashSet::new();
        for s in succs {
            if uniq.insert(s) {
                *counts.entry(s.to_string()).or_insert(0) += 1;
            }
        }
    }
    counts
}

/// 从 `start` 沿「唯一前驱 + 无条件跳转」链向前走, 返回第一个多条入边的块。
///
/// 链上没有汇聚点 (碰到 return / 二分支 / 缺失块) 或回到已访问块时返回 `None`。
fn walk_to_join(
    start: &str,
    func: &Function,
    preds: &HashMap<String, usize>,
    seen: &mut HashSet<String>,
) -> Option<String> {
    let mut cur = start.to_string();
    loop {
        if !seen.insert(cur.clone()) {
            return None;
        }
        if preds.get(&cur).copied().unwrap_or(0) > 1 {
            return Some(cur);
        }
        let bb = func.blocks.get(&cur)?;
        match &bb.term {
            Terminator::Jump(s) => cur = s.clone(),
            _ => return None,
        }
    }
}

/// 二路分支的公共汇聚块: 先走「唯一前驱 + 无条件跳转」快路径, 不行再取
/// 分支块的**直接后支配者** (见 [`compute_ipdoms`])。
///
/// `from` 是发出这个 `Terminator::Branch` 的块名。
fn branch_join(from: &str, t: &str, f: &str, func: &Function) -> Option<String> {
    if t == f {
        return Some(t.to_string());
    }
    let preds = predecessor_counts(func);
    let jt = walk_to_join(t, func, &preds, &mut HashSet::new());
    let jf = walk_to_join(f, func, &preds, &mut HashSet::new());
    if let (Some(a), Some(b)) = (&jt, &jf) {
        if a == b {
            return Some(a.clone());
        }
    }
    // 快路径判不出凝聚点 (典型: 某一条路径自己又是一个分支 —— 嵌套三元
    // `a ? b : c ? d : e`, 或三元分支里的 `&&`/`||` 短路链), 用后支配者这个
    // 正确判据。它比启发式宽, 因此必须同时要求凝聚点不是分支块自己。
    let ipdom = compute_ipdoms(func);
    let j = ipdom.get(from)?;
    if j == from {
        return None;
    }
    Some(j.clone())
}

/// 反向 CFG 的直接后支配者 (`ipdom[b] = j`: 从 `b` 走到函数出口的**全部**路径
/// 都必经过的、离 `b` 最近的那个块)。
///
/// 为什么需要它: 旧的 `branch_join` 只沿「唯一前驱 + 无条件跳转」链前进, 碰到
/// 二分支就放弃。于是「分支的某一条路径本身又是一个分支」时凝聚点被判为不存在,
/// `rebuild_bb` 就把凝聚块内联进**第一条**展开的路径并用共享的 `visited` 把它标成
/// 已处理 —— 另一条路径重建时它返回空, `If` 之后的所有语句只在条件为真时执行。
/// 实测: `x = a > 10 ? 1 : (a > 3 && a < 9);` 编译后整个主函数在赋值之后就提前
/// 返回, 后面的 `printf` 一句也不执行 (静默丢代码, 不是编不过)。
///
/// 算法: Cooper–Harvey–Kennedy 不动点迭代在反向 CFG (以虚拟出口为根) 上求支配树,
/// 即原 CFG 的后支配树。`Unreachable` / 不可达出口的块不进入结果。
fn compute_ipdoms(func: &Function) -> HashMap<String, String> {
    /// 虚拟出口: 所有 `return` 块的共同后继。
    const EXIT: &str = "\u{1}[postdom-exit]";
    // 1. 正向后继 (`Ret` 额外指向虚拟出口)
    let mut succs: HashMap<&str, Vec<&str>> = HashMap::new();
    for (name, bb) in &func.blocks {
        let mut v: Vec<&str> = term_succs(&bb.term);
        if matches!(bb.term, Terminator::Ret { .. }) {
            v.push(EXIT);
        }
        succs.insert(name.as_str(), v);
    }
    // 2. 反向边
    let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
    rev.entry(EXIT).or_default();
    for (from, ss) in &succs {
        for s in ss {
            rev.entry(s).or_default().push(from);
        }
    }
    // 3. 反向 CFG 的逆后序 (RPO) 与编号
    let mut post: Vec<&str> = Vec::new();
    let mut visited: HashSet<&str> = HashSet::new();
    visited.insert(EXIT);
    let mut stack: Vec<(&str, usize)> = vec![(EXIT, 0)];
    loop {
        let Some(&(n, idx)) = stack.last() else { break };
        let children: &[&str] = match rev.get(n) {
            Some(v) => v.as_slice(),
            None => &[],
        };
        if idx < children.len() {
            let c = children[idx];
            // 只能在子列表不再被借用时才拿可变引用
            let need_push = visited.insert(c);
            if let Some(top) = stack.last_mut() {
                top.1 += 1;
            }
            if need_push {
                stack.push((c, 0));
            }
        } else {
            post.push(n);
            stack.pop();
        }
    }
    post.reverse();
    let num: HashMap<&str, usize> = post
        .iter()
        .copied()
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();
    // 4. 不动点迭代 (Cooper–Harvey–Kennedy)
    //
    // 注意两张表用途不同:**遍历序**用反向图的邻接 (`rev`, 即从出口能走到谁),
    // 而求 `n` 的直接后支配者要看的是反向图的**前驱** = 正向 CFG 的**后继**
    // (`succs[n]`) —— 混用 `rev` 会把所有块的 idom 算成空。
    let mut idom: HashMap<&str, &str> = HashMap::new();
    idom.insert(EXIT, EXIT);
    let mut changed = true;
    while changed {
        changed = false;
        for n in post.iter().skip(1) {
            let forward_succs: &[&str] = match succs.get(n) {
                Some(v) => v.as_slice(),
                None => &[],
            };
            let mut cand: Option<&str> = None;
            for p in forward_succs {
                if !idom.contains_key(p) {
                    continue;
                }
                cand = Some(match cand {
                    None => *p,
                    Some(x) => intersect_post_dom(x, *p, &idom, &num),
                });
            }
            if let Some(d) = cand {
                if idom.get(n) != Some(&d) {
                    idom.insert(n, d);
                    changed = true;
                }
            }
        }
    }
    // 5. 去掉虚拟出口与自己, 只留真实块名的后支配关系
    let mut out: HashMap<String, String> = HashMap::new();
    for (n, d) in idom {
        if n == EXIT || d == EXIT || n == d {
            continue;
        }
        out.insert(n.to_string(), d.to_string());
    }
    out
}

/// 在 RPO 编号上取两个候选后支配者的最近公共祖先。
fn intersect_post_dom<'a>(
    mut a: &'a str,
    mut b: &'a str,
    idom: &HashMap<&'a str, &'a str>,
    num: &HashMap<&'a str, usize>,
) -> &'a str {
    while a != b {
        while num[a] < num[b] {
            b = idom[b];
        }
        while num[b] < num[a] {
            a = idom[a];
        }
    }
    a
}

/// Check if edge from→to is a back edge (to dominates from).
fn is_back_edge(from: &str, to: &str, doms: &HashMap<String, HashSet<String>>) -> bool {
    doms.get(from).map(|d| d.contains(to)).unwrap_or(false)
}

/// Emit a single SSA instruction as an AST statement during rebuild.
fn emit_rebuild_inst(
    inst: &Inst,
    out: &mut Vec<BlockItem>,
    env: &mut HashMap<String, SsaVar>,
    subst: &HashMap<String, Option<Expr>>,
    func: &Function,
) {
    // PreservedDecl: 直接输出原始变量声明 (跳过 SSA 化)
    if let InstKind::PreservedDecl { var } = &inst.kind {
        out.push(BlockItem::Decl(Decl::Var(var.clone())));
        return;
    }
    if let Some(d) = &inst.dest {
        env.insert(d.name(), d.clone());
    }
    if let Some(e) = inst_to_stmt_expr(inst, subst, func) {
        out.push(BlockItem::Stmt(Stmt::Expr {
            e,
            span: inst.span.clone(),
        }));
    }
}

/// 把一条 SSA 指令重建为「作为表达式语句发射」所需的 `Expr`。
///
/// 返回 `None` = 这条指令不该发表达式: 有 dest 且该 dest 已被登记为内联
/// (`subst[..] == Some(Some(_))`), 它的值已经作为表达式折进使用点, 再发一次
/// 就是**重复求值** (副作用重复)。
///
/// `emit_rebuild_inst` 与 `rebuild_cycle` 的「循环条件前缀折叠」共用这一份构造
/// (D88b), 避免同一语义两处各写一份而漂开。
fn inst_to_stmt_expr(
    inst: &Inst,
    subst: &HashMap<String, Option<Expr>>,
    func: &Function,
) -> Option<Expr> {
    if let Some(d) = &inst.dest {
        let ssa_name = d.name();
        if matches!(subst.get(&ssa_name), Some(Some(_))) {
            return None;
        }
        let rhs = inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, Some(&d.ty));
        Some(Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: d.base.clone(),
                    span: d.span.clone(),
                },
                span: d.span.clone(),
                ty: d.ty.clone(),
            }),
            r: Box::new(rhs),
            span: inst.span.clone(),
            ty: d.ty.clone(),
        })
    } else {
        Some(inst_to_expr_resolved(&inst.kind, subst, &inst.span, func, None))
    }
}

/// 解析操作数: 先查 subst 内联映射, 再回退到基础名。
fn resolve_operand(
    o: &Operand,
    env: &HashMap<String, SsaVar>,
    subst: &HashMap<String, Option<Expr>>,
    func: &Function,
) -> Expr {
    match o {
        Operand::Var(v) => {
            let ssa_name = v.name();
            if let Some(Some(expr)) = subst.get(&ssa_name) {
                return expr.clone();
            }
            // 非内联: 使用基础变量名
            if let Some(found) = env.get(&ssa_name) {
                Expr::Ident {
                    name: crate::ast::Ident {
                        name: found.base.clone(),
                        span: v.span.clone(),
                    },
                    span: v.span.clone(),
                    ty: v.ty.clone(),
                }
            } else {
                Expr::Ident {
                    name: crate::ast::Ident {
                        name: v.base.clone(),
                        span: v.span.clone(),
                    },
                    span: v.span.clone(),
                    ty: v.ty.clone(),
                }
            }
        },
        _ => operand_to_expr(o, env, func),
    }
}

/// 整数常量的 AST 类型: 与 C++ 字面量类型推导共用 [`crate::cpp::const_text::int_literal_rank_bits`]
/// 这一份真源 (秩 32 → `Int`, 秩 64 → 64 位整型)。
pub fn int_const_ty(v: i128) -> Type {
    match crate::cpp::const_text::int_literal_rank_bits(v) {
        32 => Type::Int,
        _ => Type::LongLong,
    }
}

/// SSA 重建时修正基址表达式的类型。
/// 当 SSA 变量的类型与原始结构体类型不一致时 (如变量被简化为 int),
/// 用原始类型覆盖, 确保后续 IR lowering 能正确解析成员访问。
fn set_expr_ty_if_compatible(expr: &mut Expr, desired_ty: &Type) {
    // 只对 Ident / Deref 等叶子节点修正类型; 复杂表达式保留其计算类型
    match expr {
        Expr::Ident { ty, .. } => {
            *ty = desired_ty.clone();
        },
        Expr::Deref { ty, .. } => {
            *ty = desired_ty.clone();
        },
        _ => {},
    }
}

/// 从两个操作数推导 BinOp 的结果类型
fn infer_binop_type(op: &BinOp, l: &Expr, r: &Expr) -> Type {
    let lt = l.ty();
    let rt = r.ty();
    // 指针算术: `ptr ± int` 的结果仍是该指针类型 (C11 6.5.6)。
    // 必须在这里保留, 否则下游 x86_64 codegen 会按 `Type::Int`(4 字节)
    // 对加法结果做 movslq 截断, 把 64 位地址的高 32 位丢掉
    // (栈地址 0x7ffd_XXXX_XXXX 被截成 0xFFFFFFFF_xxxx, 直接段错误)。
    if matches!(op, BinOp::Add | BinOp::Sub) {
        let is_ptr = |t: &Type| matches!(t, Type::Ptr(_) | Type::Array(_, _));
        let is_int_like = |t: &Type| t.is_int();
        if is_ptr(&lt) && is_int_like(&rt) {
            return lt;
        }
        if is_ptr(&rt) && is_int_like(&lt) {
            return rt;
        }
    }
    // 向量操作: 结果类型与向量操作数相同 (比较也返回向量, 全 1/0 每元素)
    if matches!(&lt, Type::Vector(_, _)) {
        return lt.clone();
    }
    if matches!(&rt, Type::Vector(_, _)) {
        return rt.clone();
    }
    if matches!(
        op,
        BinOp::EqEq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::AndAnd
            | BinOp::OrOr
    ) && !matches!(&lt, Type::Vector(_, _))
        && !matches!(&rt, Type::Vector(_, _))
    {
        // [expr.rel] / [expr.eq] / C11 6.5.13: **关系、相等、逻辑运算符的结果类型是
        // `int`**, 与操作数是不是浮点无关。必须排在浮点分支之前:
        // C 前端 (`src/parser.rs::parse_binary`) 就是先判关系再算算术类型, 后端
        // 则从**两个操作数自己的类型**选出 `ucomisd` / x87 比较。重建时若把
        // 比较节点标成浮点, 消费端 (赋值 / 存栈槽) 会认为需要一次浮点→整数转换,
        // 于是 `int r = (d < 0.4);` 在 `ucomisd/setb/movzbq` 之后又多一条
        // `cvttsd2si %xmm0,%eax`, 把已算好的 0/1 用残留的浮操作数盖掉
        // (实测 dcc r=0 / g++ r=1; `d < 0.4` 直接作变量用时得到 2)。
        // 向量比较是 GNU 扩展的例外: 结果逐元素为全 1/全 0, 类型同操作数。
        return Type::Int;
    }
    if matches!(&lt, Type::Float | Type::Double | Type::LongDouble)
        || matches!(&rt, Type::Float | Type::Double | Type::LongDouble)
    {
        if matches!(&lt, Type::LongDouble) || matches!(&rt, Type::LongDouble) {
            Type::LongDouble
        } else if matches!(&lt, Type::Double) || matches!(&rt, Type::Double) {
            Type::Double
        } else if matches!(&lt, Type::Float) || matches!(&rt, Type::Float) {
            Type::Float
        } else {
            Type::Double
        }
    } else if lt.is_int() && rt.is_int() {
        // 整数运算。旧实现在这里无条件返回 `Type::Int`, 把 64 位整数运算
        // 降格成 32 位记账: SSA→AST 重建后, 把该结果存回 `long` 对象时插入的
        // `Cast{long}` 被当作 sext(i32→i64) 而非原值搬运, 高 32 位静默截掉
        // (`long fp = 103060990L; fp = fp*100 - 10;` 得 1716164398)。
        // C++ 前端整条链都走这条重建路径, 故同一段代码 .c 正常、.cpp 错。
        // 现在与 C 前端共用 [`Type::usual_arith_type`] 单一真源。
        if matches!(
            op,
            BinOp::EqEq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::AndAnd
                | BinOp::OrOr
        ) {
            // C11 6.5.13/6.5.14: 关系与逻辑运算符结果为 `int`。
            Type::Int
        } else if matches!(op, BinOp::Shl | BinOp::Shr) {
            // C11 6.5.7: 移位结果类型 = 左操作数整数提升后的类型
            // (右操作数仅是移位计数, 不参与通常算术转换)。
            lt.int_promotion()
        } else {
            lt.usual_arith_type(&rt)
        }
    } else {
        // 指针差、`_Complex`/`_Imaginary`、枚举等非纯整数情形沿用旧口径
        // (调用方或下游 codegen 自己处理结果表示)。
        Type::Int
    }
}

/// 从操作数推导一元运算的结果类型 (与 [`infer_binop_type`] 同一职责、同一调用点集合)。
///
/// 旧实现在两处重建点 (`inst_to_expr` 与条件折叠路径的 `resolve_operand`) 一律硬写
/// `Type::Int`, 于是 `double b; b = -b;` 的一元结果被标成整数: 后端浮点取负分支已经
/// 用 `xorpd` 把正确值算在 `%xmm0`, 消费端 (存回 double 槽 / 作实参 / 参与二元运算)
/// 却按「整数结果」再补一次 `cvtsi2sd %eax,%xmm0`, 用无关整数寄存器的内容把已算好的
/// 浮点值盖掉 —— 实测得到 0.0 / -2147483648.0 / 21.0 等不定的错值且不报任何诊断
/// (D52)。C 前端不走这条重建, 所以同样的 C 代码一直正确。
///
/// 只有**保持操作数值域**的一元运算才能继承操作数类型:
/// - `UnOp::Not` (逻辑非) 的结果按 C11 6.5.13 / [expr.unary.op] 是 `int` 0/1, 标成
///   浮点会反向多插一次 cvtsd2si —— 与 [`infer_binop_type`] 里「关系运算必须保持
///   `Int`」是同一条教训的两个方向;
/// - `UnOp::BitNot` 在浮点上无定义 (前端已拒), 保持 `Int`;
///   (注: 把 `Not` 保持 `Int` 并不能让 `!浮点` 变对 —— 那另有缺陷 D53, 发生在共用
///   emit 层的判零指令选了整数 lane, 与本函数只决定「结果类型标注」的职责无关。)
/// - `LongDouble` / `_Complex` 的一元结果走「rax 交付地址」的 x87/复数约定, 与浮点
///   值通道不同; 但 LD 与 [`infer_binop_type`] 已有约定一致 (二元 LD 结果早就是
///   `LongDouble`), 实测取负一并转对, 故纳入; `_Complex` 保持不动 (前端对
///   `__real__` 是干净拒绝, 不产生静默错值)。
///
/// 为什么不用现成的 `dest_ty` 入参 (即 `dest` 变器在 SSA 里的类型): `lower_ir` 的
/// dest 类型取自 HIR 的 `result_ty`, 而 sema 对非 `Deref` 的一元运算一律
/// `_ => operand_ty` —— 于是 `!d` 的 dest 类型是 **double**。按它标会让逻辑非的
/// 结果被消费端当浮点处理 (反向多插一次 cvtsd2si), 正好把本函数要防的缺陷镜像到
/// 另一个运算上。因此这里与 [`infer_binop_type`] 一样从**操作数类型**重推并按语义
/// 修正 (`addr_of_ty` 用 dest_ty 是因为 `&base` 的指针类型只存在于 dest 侧)。
fn infer_unary_result_type(op: &UnOp, inner: &Expr) -> Type {
    let it = inner.ty();
    // 向量取负/按位取反逐元素进行, 结果类型同操作数。
    if matches!(&it, Type::Vector(_, _)) {
        return it;
    }
    if matches!(op, UnOp::Neg) && matches!(it, Type::Float | Type::Double | Type::LongDouble) {
        return it;
    }
    Type::Int
}

/// `InstKind::Store` 重建 LHS `Expr::Deref` 时的 **pointee 类型** (store 宽度真源)。
///
/// SSA 的 `Store` 不携带「被写对象类型」字段, 旧实现一律重建为
/// `Expr::Deref { ty: Type::Void }`; 后端按 `lvalue.ty().size()` 选 store 指令,
/// `Void` 回退 8 字节 ⇒ 恒发 `mov %rax,(%rcx)`。对窄对象就是越界写: 实测 C++
/// 析构里 `int` 全局 `g_b = g_b + 1` 会把紧邻的 `g_d` 高 4 字节清零
/// (Itanium 对象模型下 `delete p` 的基类析构计数被抹掉)。
///
/// 宽度从**地址操作数自身的类型**还原: `lower_ir` 侧所有 `Store` 的地址
/// 都是 `Ptr(对象类型)` —— 静态存储 (`AddrOf`/`lower_sym_addr`)、引用槽、
/// `*p = v`、vptr 槽。**D126**: 聚合 (`Struct`/`Union`) pointee **原样保留** ——
/// 后端据 `Deref{ty: 聚合}` 选 store 宽度, 不再一律退到 8 字节。旧实现把它们
/// 一律降 `Void` →后端回退固定 8 字节, 于是 C++ 解引用赋值的 `*dp = *sp` 对 >8
/// 静默欠拷 (libcpp 的 `charset/directives/files/macro` 经此拷贝 16/80 字节聚合)。
/// `void` 仍 `Void` (本就无宽度), `Array` pointee 仍 `Void` (数组不可
/// 按地址整体赋值, 维持旧行为)。
///
/// **精确边界 (勿夸大)**: 本站只保证「尺寸 ∈ {1,2,4,8} 逐字节精确」与「尺寸 >8 走
/// 整体拷贝全宽」两档; 尺寸 ∉ {1,2,4,8} 且 ≤8 的奇数字节聚合 (如 packed 的 3/5/6/7
/// 字节) 仍受后端 `dispatch.rs` 的 `is_deref_aggregate` 阈值 (`size() > 8`) + 标量
/// store 阶梯 (`_ => 8 字节`) 限制 ⇒ **仍越界写**, 且这条阶梯 C 路径同样命中、先于本站。
/// 那是不同发射体 (codegen 层) 的独立根因, 另登记 **§0.3 D136**, 不在本站闭合。
///
/// **调用面**: 本函数同时被 C 的 SSA 优化管线 (`opt.rs`, `-O2` 才触发) 与 C++ native
/// 重建 (`native.rs`) 共用 —— 爆炸半径不止 C++, 下一站改此口径前先量两语言。静态
/// 聚合的**按值赋值**在 `lower_static_storage_store` 更早就 `Unsupported` (到不了这里),
/// 但**块作用域 static 聚合的动态初始化** Store (guard 发射点, 地址即 `Ptr(聚合)`) 会
/// 走到这里, 本站顺带把它从恒 8 字节升成按真实尺寸发射。
fn store_pointee_ty(addr: &Expr) -> Type {
    match addr.ty() {
        Type::Ptr(inner) => match inner.base {
            Type::Void => Type::Void,
            // D126: 聚合保型 → 后端按真实尺寸选 store (>8 全宽整体拷贝、1/2/4/8 精确;
            // 3/5/6/7 奇尺寸仍受后端恒 8 字节阶梯限制 = §0.3 D136, 非本站闭合)。
            s @ (Type::Struct(..) | Type::Union(..)) => s,
            Type::Array(_, _) => Type::Void,
            t => t,
        },
        _ => Type::Void,
    }
}

/// `InstKind::AddrOf` 重建 `&base` 的指针类型。
///
/// 旧实现恒写 `Ptr(void)`, 丢掉了「`base` 到底是什么类型」这一件信息:
/// 下游 `*(&sym) = v` (静态存储 / volatile 局部 / 引用槽的回写全部长这样)
/// 只能看到一个 `Ptr(void)` 地址, store 宽度因此回退到 8 字节 —— 对 `int`
/// 对象就是越界写邻位。指真类型就在指令自己的 `dest` 上 (`lower_ir` /
/// `build_from_func` 都以 `Ptr(对象类型)` 声明), 原样带回去即可。
fn addr_of_ty(dest_ty: Option<&Type>) -> Type {
    match dest_ty {
        Some(t @ Type::Ptr(_)) => t.clone(),
        _ => Type::Ptr(Box::new(QualType::new(Type::Void))),
    }
}

/// 将 SSA 指令转换为 AST 表达式, 同时应用内联替换。
/// `inst_span` 是原始 SSA 指令的 span, 用于保留源码位置信息。
/// `dest_ty` 是该指令 `dest` 变器的 SSA 类型 —— `AddrOf` 重建 `&base` 时
/// 它是指针指向类型的**唯一真源** (下面 `AddrOf` 分支有详细理由)。
fn inst_to_expr_resolved(
    kind: &InstKind,
    subst: &HashMap<String, Option<Expr>>,
    inst_span: &Span,
    func: &Function,
    dest_ty: Option<&Type>,
) -> Expr {
    let sp = inst_span.clone();
    let fake_env: HashMap<String, SsaVar> = HashMap::new();
    match kind {
        InstKind::Bin { op, l, r } => {
            let l_expr = resolve_operand(l, &fake_env, subst, func);
            let r_expr = resolve_operand(r, &fake_env, subst, func);
            let binop_ty = infer_binop_type(op, &l_expr, &r_expr);
            Expr::Binop {
                op: *op,
                l: Box::new(l_expr),
                r: Box::new(r_expr),
                span: sp.clone(),
                ty: binop_ty,
            }
        },
        InstKind::Un { op, e } => {
            let inner = resolve_operand(e, &fake_env, subst, func);
            // 结果类型真源见 [`infer_unary_result_type`] (D52: 旧实现硬写 `Type::Int`)。
            let ty = infer_unary_result_type(op, &inner);
            Expr::Unary {
                op: *op,
                e: Box::new(inner),
                span: sp.clone(),
                ty,
            }
        },
        InstKind::Cast { ty, e } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(resolve_operand(e, &fake_env, subst, func)),
            span: sp.clone(),
        },
        // B3: 变参取参原样重建为 `Expr::VaArg`, 交给 C 侧既有 ABI 实现。
        InstKind::VaArg { ap, ty } => Expr::VaArg {
            ap: Box::new(resolve_operand(ap, &fake_env, subst, func)),
            ty: ty.clone(),
            span: sp.clone(),
        },
        InstKind::AddrOf { base } => Expr::AddrOf {
            e: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: base.clone(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: Type::Void,
            }),
            span: sp.clone(),
            ty: addr_of_ty(dest_ty),
        },
        InstKind::Load { e, ty, .. } => Expr::Deref {
            e: Box::new(resolve_operand(e, &fake_env, subst, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::Store { e, src, .. } => {
            let addr = resolve_operand(e, &fake_env, subst, func);
            let dty = store_pointee_ty(&addr);
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Deref {
                    e: Box::new(addr),
                    span: sp.clone(),
                    ty: dty,
                }),
                r: Box::new(resolve_operand(src, &fake_env, subst, func)),
                span: sp.clone(),
                ty: Type::Void,
            }
        },
        InstKind::IndexLoad { arr, idx, ty, .. } => Expr::Index {
            arr: Box::new(resolve_operand(arr, &fake_env, subst, func)),
            idx: Box::new(resolve_operand(idx, &fake_env, subst, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::IndexStore {
            arr, idx, src, ty, ..
        } => Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Index {
                arr: Box::new(resolve_operand(arr, &fake_env, subst, func)),
                idx: Box::new(resolve_operand(idx, &fake_env, subst, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            r: Box::new(resolve_operand(src, &fake_env, subst, func)),
            span: sp.clone(),
            ty: Type::Void,
        },
        InstKind::Call {
            callee,
            args,
            ret_ty,
        } => Expr::Call {
            callee: Box::new(resolve_operand(callee, &fake_env, subst, func)),
            args: args
                .iter()
                .map(|a| resolve_operand(a, &fake_env, subst, func))
                .collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        // C++ 零成本 EH: 受保护调用的**正常路径**与普通调用完全同形 (落地垫由
        // unwinder 按地址区间进入, 不是表达式的一部分)。`rebuild_bb` 会先把这条
        // 指令拦下来包成 `Stmt::Invoke`, 这里只负责调用表达式本身。
        InstKind::Invoke {
            callee,
            args,
            ret_ty,
            ..
        } => Expr::Call {
            callee: Box::new(resolve_operand(callee, &fake_env, subst, func)),
            args: args
                .iter()
                .map(|a| resolve_operand(a, &fake_env, subst, func))
                .collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        // 落地垫序言由 `rebuild_bb` 拦截成 `Stmt::EhLandingPad`, 不会走到这里;
        // 保留一个无副作用占位, 以免新增 InstKind 被误当成可内联的纯计算。
        InstKind::EhLandingPad { .. } => Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::MemberLoad {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = resolve_operand(obj, &fake_env, subst, func);
            if *is_arrow {
                // obj 本身就是结构体指针: 保留其指针类型, 重建为 ptr->field
            } else {
                // 重建时修正基址类型: SSA 变量可能丢失了原始结构体类型
                set_expr_ty_if_compatible(&mut base, obj_ty);
            }
            Expr::Member {
                expr: Box::new(base),
                field: crate::ast::Ident {
                    name: field.clone(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: ty.clone(),
                is_arrow: *is_arrow,
            }
        },
        InstKind::MemberStore {
            obj,
            obj_ty,
            field,
            src,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = resolve_operand(obj, &fake_env, subst, func);
            if *is_arrow {
                // obj 本身就是结构体指针: 保留其指针类型
            } else {
                set_expr_ty_if_compatible(&mut base, obj_ty);
            }
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                r: Box::new(resolve_operand(src, &fake_env, subst, func)),
                span: sp.clone(),
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型
                ty: ty.clone(),
            }
        },
        InstKind::Select { cond, then_, else_ } => Expr::Cond {
            cond: Box::new(resolve_operand(cond, &fake_env, subst, func)),
            then_: Box::new(resolve_operand(then_, &fake_env, subst, func)),
            else_: Box::new(resolve_operand(else_, &fake_env, subst, func)),
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::InlineAsm {
            asm_str,
            outputs,
            output_names,
            output_constraints,
            inputs,
            input_names,
            input_constraints,
            clobbers,
            volatile,
            ty,
            output_vars,
            ..
        } => {
            let resolved_outputs = outputs
                .iter()
                .enumerate()
                .map(|(idx, output)| {
                    output_vars
                        .get(idx)
                        .map(|v| Expr::Ident {
                            name: crate::ast::Ident {
                                name: v.base.clone(),
                                span: v.span.clone(),
                            },
                            span: v.span.clone(),
                            ty: v.ty.clone(),
                        })
                        .unwrap_or_else(|| output.clone())
                })
                .collect();
            Expr::AsmExpr {
                asm_str: asm_str.clone(),
                outputs: resolved_outputs,
                output_names: output_names.clone(),
                output_constraints: output_constraints.clone(),
                inputs: inputs
                    .iter()
                    .take(input_names.len())
                    .map(|o| resolve_operand(o, &fake_env, subst, func))
                    .collect(),
                input_names: input_names.clone(),
                input_constraints: input_constraints.clone(),
                clobbers: clobbers.clone(),
                volatile: *volatile,
                span: sp.clone(),
                ty: ty.clone(),
            }
        },
        InstKind::PreservedDecl { .. } => {
            // Handled before inst_to_expr_resolved is called
            Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: Type::Int,
            }
        },
    }
}

/// 收集 InstKind 中所有被引用的 SSA 变量名。
fn collect_op_uses(kind: &InstKind, out: &mut HashSet<String>) {
    match kind {
        InstKind::Bin { l, r, .. } => {
            collect_op_uses_op(l, out);
            collect_op_uses_op(r, out);
        },
        InstKind::Un { e, .. } => collect_op_uses_op(e, out),
        InstKind::Cast { e, .. } => collect_op_uses_op(e, out),
        InstKind::Load { e, .. } => collect_op_uses_op(e, out),
        InstKind::Store { e, src, .. } => {
            collect_op_uses_op(e, out);
            collect_op_uses_op(src, out);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            collect_op_uses_op(arr, out);
            collect_op_uses_op(idx, out);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            collect_op_uses_op(arr, out);
            collect_op_uses_op(idx, out);
            collect_op_uses_op(src, out);
        },
        InstKind::Call { callee, args, .. } => {
            collect_op_uses_op(callee, out);
            for a in args {
                collect_op_uses_op(a, out);
            }
        },
        // C++ 零成本 EH: 同 `collect_var_uses_op`。
        InstKind::Invoke { callee, args, .. } => {
            collect_op_uses_op(callee, out);
            for a in args {
                collect_op_uses_op(a, out);
            }
        },
        InstKind::MemberLoad { obj, .. } => collect_op_uses_op(obj, out),
        InstKind::MemberStore { obj, src, .. } => {
            collect_op_uses_op(obj, out);
            collect_op_uses_op(src, out);
        },
        InstKind::Select { cond, then_, else_ } => {
            collect_op_uses_op(cond, out);
            collect_op_uses_op(then_, out);
            collect_op_uses_op(else_, out);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                collect_op_uses_op(input, out);
            }
        },
        // B3: va_arg 会推进 ap 游标, ap 是真实操作数。漏登记会让使用链分析
        // 以为 ap 无人引用, 于是它的定义 (以及 va_start) 可被消除/重排。
        InstKind::VaArg { ap, .. } => collect_op_uses_op(ap, out),
        _ => {},
    }
}

fn collect_op_uses_op(o: &Operand, out: &mut HashSet<String>) {
    if let Operand::Var(v) = o {
        out.insert(v.name());
    }
}

/// 计算某个 SSA 变量在 InstKind 中被引用的次数。
fn op_count_in_kind(kind: &InstKind, name: &str) -> usize {
    let mut count = 0;
    match kind {
        InstKind::Bin { l, r, .. } => {
            count += op_count_in_op(l, name);
            count += op_count_in_op(r, name);
        },
        InstKind::Un { e, .. } => count += op_count_in_op(e, name),
        InstKind::Cast { e, .. } => count += op_count_in_op(e, name),
        InstKind::Load { e, .. } => count += op_count_in_op(e, name),
        InstKind::Store { e, src, .. } => {
            count += op_count_in_op(e, name);
            count += op_count_in_op(src, name);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            count += op_count_in_op(arr, name);
            count += op_count_in_op(idx, name);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            count += op_count_in_op(arr, name);
            count += op_count_in_op(idx, name);
            count += op_count_in_op(src, name);
        },
        InstKind::Call { callee, args, .. } => {
            count += op_count_in_op(callee, name);
            for a in args {
                count += op_count_in_op(a, name);
            }
        },
        // C++ 零成本 EH: 受保护调用的操作数必须计入使用次数。
        InstKind::Invoke { callee, args, .. } => {
            count += op_count_in_op(callee, name);
            for a in args {
                count += op_count_in_op(a, name);
            }
        },
        InstKind::MemberLoad { obj, .. } => count += op_count_in_op(obj, name),
        InstKind::MemberStore { obj, src, .. } => {
            count += op_count_in_op(obj, name);
            count += op_count_in_op(src, name);
        },
        InstKind::Select { cond, then_, else_ } => {
            count += op_count_in_op(cond, name);
            count += op_count_in_op(then_, name);
            count += op_count_in_op(else_, name);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                count += op_count_in_op(input, name);
            }
        },
        // B3: 与 collect_op_uses 同一判据 —— va_arg 确实引用了 ap。
        InstKind::VaArg { ap, .. } => count += op_count_in_op(ap, name),
        _ => {},
    }
    count
}

fn op_count_in_op(o: &Operand, name: &str) -> usize {
    if let Operand::Var(v) = o {
        if v.name() == name {
            return 1;
        }
    }
    0
}

fn operand_to_expr(o: &Operand, env: &HashMap<String, SsaVar>, _func: &Function) -> Expr {
    match o {
        Operand::Var(v) => {
            if let Some(found) = env.get(&v.name()) {
                Expr::Ident {
                    name: crate::ast::Ident {
                        name: found.base.clone(),
                        span: v.span.clone(),
                    },
                    span: v.span.clone(),
                    ty: v.ty.clone(),
                }
            } else {
                Expr::Ident {
                    name: crate::ast::Ident {
                        name: v.base.clone(),
                        span: v.span.clone(),
                    },
                    span: v.span.clone(),
                    ty: v.ty.clone(),
                }
            }
        },
        Operand::Int(v) => Expr::Int {
            v: *v,
            span: Span::point("ssa", 0, 0),
            // 整数常量在 SSA 里是**无类型**的 (`Operand::Int(i128)`), 重建时必须
            // 还原它的类型 —— 旧实现硬写 `Type::Int`, 于是
            // ① 立即数按 32 位物化, `10306098990L / 100L` 的高位被截成 1716164398;
            // ② `infer_binop_type` 从操作数类型推常见算术转换, 整个运算也跟着降格
            //    成 32 位记账 (与下面 `infer_binop_type` 的根因说明同一轴)。
            // 类型取「能表示该值的最小秩」(= C++ [lex.icon] 无符号后缀十进制字面量
            // 的量级规则): 32 位可表示时仍是 `Int`, 现有代码路径零变化; 只有原本就
            // 被截断的宽常量才升秩。
            ty: int_const_ty(*v),
        },
        Operand::Float(c, ty) => Expr::Float {
            c: *c,
            span: Span::point("ssa", 0, 0),
            ty: ty.clone(),
        },
        Operand::Str(d) => Expr::String {
            data: d.clone(),
            span: Span::point("ssa", 0, 0),
            ty: Type::Array(
                Box::new(QualType::new(Type::Char)),
                crate::ast::ArraySize::Const(d.len()),
            ),
        },
        Operand::SymAddr(n, ty) => Expr::Ident {
            name: crate::ast::Ident {
                name: n.clone(),
                span: Span::point("ssa", 0, 0),
            },
            span: Span::point("ssa", 0, 0),
            ty: ty.clone(),
        },
        Operand::FnAddr(n, ty) => Expr::Ident {
            name: crate::ast::Ident {
                name: n.clone(),
                span: Span::point("ssa", 0, 0),
            },
            span: Span::point("ssa", 0, 0),
            ty: Type::Ptr(Box::new(QualType::new(ty.clone()))),
        },
        Operand::Void => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Void,
        },
        Operand::Call(_) => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Int,
        },
        Operand::Phi(_) => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Int,
        },
    }
}

/// 将 SSA 指令的 kind 转换为 AST 表达式 (右侧值)。
fn inst_to_expr(kind: &InstKind, env: &HashMap<String, SsaVar>, func: &Function) -> Expr {
    let sp = Span::point("ssa", 0, 0);
    match kind {
        InstKind::Bin { op, l, r } => {
            let l_expr = operand_to_expr(l, env, func);
            let r_expr = operand_to_expr(r, env, func);
            let binop_ty = infer_binop_type(op, &l_expr, &r_expr);
            Expr::Binop {
                op: *op,
                l: Box::new(l_expr),
                r: Box::new(r_expr),
                span: sp.clone(),
                ty: binop_ty,
            }
        },
        InstKind::Un { op, e } => {
            // 与上面 `InstKind::Bin` 用 `infer_binop_type` 同一约定 (D52)。
            let inner = operand_to_expr(e, env, func);
            let ty = infer_unary_result_type(op, &inner);
            Expr::Unary {
                op: *op,
                e: Box::new(inner),
                span: sp.clone(),
                ty,
            }
        },
        InstKind::Cast { ty, e } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(operand_to_expr(e, env, func)),
            span: sp.clone(),
        },
        // B3: 变参取参原样重建为 `Expr::VaArg`, 交给 C 侧既有 ABI 实现。
        InstKind::VaArg { ap, ty } => Expr::VaArg {
            ap: Box::new(operand_to_expr(ap, env, func)),
            ty: ty.clone(),
            span: sp.clone(),
        },
        InstKind::AddrOf { base } => Expr::AddrOf {
            e: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: base.clone(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: Type::Void,
            }),
            span: sp.clone(),
            ty: addr_of_ty(None),
        },
        InstKind::Load { e, ty, .. } => Expr::Deref {
            e: Box::new(operand_to_expr(e, env, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::Store { e, src, .. } => {
            let addr = operand_to_expr(e, env, func);
            let dty = store_pointee_ty(&addr);
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Deref {
                    e: Box::new(addr),
                    span: sp.clone(),
                    ty: dty,
                }),
                r: Box::new(operand_to_expr(src, env, func)),
                span: sp.clone(),
                ty: Type::Void,
            }
        },
        InstKind::IndexLoad { arr, idx, ty, .. } => Expr::Index {
            arr: Box::new(operand_to_expr(arr, env, func)),
            idx: Box::new(operand_to_expr(idx, env, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::IndexStore {
            arr, idx, src, ty, ..
        } => Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Index {
                arr: Box::new(operand_to_expr(arr, env, func)),
                idx: Box::new(operand_to_expr(idx, env, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            r: Box::new(operand_to_expr(src, env, func)),
            span: sp.clone(),
            ty: Type::Void,
        },
        InstKind::Call {
            callee,
            args,
            ret_ty,
        } => Expr::Call {
            callee: Box::new(operand_to_expr(callee, env, func)),
            args: args.iter().map(|a| operand_to_expr(a, env, func)).collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        // C++ 零成本 EH: 同 `inst_to_expr_resolved`, 受保护调用的正常路径就是
        // 一次普通调用; 落地垫序言由 `rebuild_bb` 拦截, 此处仅占位。
        InstKind::Invoke {
            callee,
            args,
            ret_ty,
            ..
        } => Expr::Call {
            callee: Box::new(operand_to_expr(callee, env, func)),
            args: args.iter().map(|a| operand_to_expr(a, env, func)).collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        InstKind::EhLandingPad { .. } => Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::MemberLoad {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = operand_to_expr(obj, env, func);
            if *is_arrow {
                // obj 本身就是结构体指针: 保留其指针类型, 重建为 ptr->field
            } else {
                set_expr_ty_if_compatible(&mut base, obj_ty);
            }
            Expr::Member {
                expr: Box::new(base),
                field: crate::ast::Ident {
                    name: field.clone(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: ty.clone(),
                is_arrow: *is_arrow,
            }
        },
        InstKind::MemberStore {
            obj,
            obj_ty,
            field,
            src,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = operand_to_expr(obj, env, func);
            if *is_arrow {
                // obj 本身就是结构体指针: 保留其指针类型
            } else {
                set_expr_ty_if_compatible(&mut base, obj_ty);
            }
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                r: Box::new(operand_to_expr(src, env, func)),
                span: sp.clone(),
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型
                ty: ty.clone(),
            }
        },
        InstKind::Select { cond, then_, else_ } => Expr::Cond {
            cond: Box::new(operand_to_expr(cond, env, func)),
            then_: Box::new(operand_to_expr(then_, env, func)),
            else_: Box::new(operand_to_expr(else_, env, func)),
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::InlineAsm {
            asm_str,
            outputs,
            output_names,
            output_constraints,
            inputs,
            input_names,
            input_constraints,
            clobbers,
            volatile,
            ty,
            ..
        } => Expr::AsmExpr {
            asm_str: asm_str.clone(),
            outputs: outputs.clone(),
            output_names: output_names.clone(),
            output_constraints: output_constraints.clone(),
            inputs: inputs
                .iter()
                .take(input_names.len())
                .map(|a| operand_to_expr(a, env, func))
                .collect(),
            input_names: input_names.clone(),
            input_constraints: input_constraints.clone(),
            clobbers: clobbers.clone(),
            volatile: *volatile,
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::PreservedDecl { .. } => {
            // Handled separately in rebuild; should not reach here
            Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: Type::Int,
            }
        },
    }
}

// ============================================================
// Pass 工具: 打印 (调试用)
// ============================================================

pub fn dump_function(func: &Function) -> String {
    let mut s = String::new();
    s.push_str(&format!("fn {}: {{\n", func.name));
    for b in &func.block_order {
        if let Some(bb) = func.blocks.get(b) {
            s.push_str(&format!("  {}: preds={:?} succs={:?}\n", bb.name, bb.preds, bb.succs));
            for phi in &bb.phis {
                s.push_str(&format!("    phi {} <- {:?}\n", phi.dest.name(), phi.incoming));
            }
            for inst in &bb.insts {
                let dst = inst
                    .dest
                    .as_ref()
                    .map(|d| d.name())
                    .unwrap_or_else(|| "_".to_string());
                s.push_str(&format!("    {} = {:?}\n", dst, inst.kind));
            }
            s.push_str(&format!("    term: {:?}\n", bb.term));
        }
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Span;

    /// 手搭一个「二路分支的其中一条路径本身又是二路分支」的 CFG —— 嵌套三元
    /// (`a ? b : c ? d : e`)、三元分支里的 `&&`/`||`、以及语句级
    /// `if (x) {...} else { if (y) {...} }` 降级后都是这个形状。
    ///
    /// ```text
    /// entry: if c1 -> A, B
    /// A:     goto M
    /// B:     if c2 -> B1, B2      <- 汇聚点不在「唯一前驱+无条件跳转」链上
    /// B1:    goto M2
    /// B2:    goto M2
    /// M2:    goto M
    /// M:     goto E
    /// E:     return
    /// ```
    fn nested_branch_cfg() -> Function {
        let span = Span::point("t.c", 1, 1);
        let mut f = Function::new("f".into(), Type::Int, span);
        for b in ["A", "B", "B1", "B2", "M", "M2", "E"] {
            f.add_block(b.to_string());
        }
        let c = Operand::Int(1);
        f.blocks.get_mut("entry").unwrap().term = Terminator::Branch {
            cond: c.clone(),
            t: "A".into(),
            f: "B".into(),
        };
        f.blocks.get_mut("A").unwrap().term = Terminator::Jump("M".into());
        f.blocks.get_mut("B").unwrap().term = Terminator::Branch {
            cond: c,
            t: "B1".into(),
            f: "B2".into(),
        };
        f.blocks.get_mut("B1").unwrap().term = Terminator::Jump("M2".into());
        f.blocks.get_mut("B2").unwrap().term = Terminator::Jump("M2".into());
        f.blocks.get_mut("M2").unwrap().term = Terminator::Jump("M".into());
        f.blocks.get_mut("M").unwrap().term = Terminator::Jump("E".into());
        f.blocks.get_mut("E").unwrap().term = Terminator::Ret {
            val: Some(Operand::Int(0)),
        };
        f
    }

    /// 后支配者必须把嵌套分支的凝聚点判对: `entry` 的凝聚点是 `M` (而不是内层
    /// 的 `M2`), `B` 的是 `M2`。`branch_join` 的旧启发式从 `B` 出发直接放弃
    /// (它是个二分支), 因此 `entry` 这一层只能靠后支配者兜底 —— 判错或直接
    /// 判空都会让 `M` 被内联进一条路径, `If` 之后的代码在另一条路径上丢失。
    #[test]
    fn ipdom_and_branch_join_find_nested_joins() {
        let f = nested_branch_cfg();
        let ip = compute_ipdoms(&f);
        assert_eq!(ip.get("entry").map(|s| s.as_str()), Some("M"), "entry 的后支配者应为 M");
        assert_eq!(ip.get("B").map(|s| s.as_str()), Some("M2"), "B 的后支配者应为 M2");
        assert_eq!(branch_join("entry", "A", "B", &f).as_deref(), Some("M"));
        assert_eq!(branch_join("B", "B1", "B2", &f).as_deref(), Some("M2"));
    }

    #[test]
    fn simple_function_builds_ssa() {
        let span = Span::point("t.c", 1, 1);
        let f = FuncDecl {
            ret_ty: Type::Int,
            name: crate::ast::Ident {
                name: "f".into(),
                span: span.clone(),
            },
            params: vec![],
            body: Some(Block {
                items: vec![
                    BlockItem::Decl(Decl::Var(crate::ast::VarDecl {
                        ty: Type::Int,
                        name: crate::ast::Ident {
                            name: "x".into(),
                            span: span.clone(),
                        },
                        init: Some(Expr::Int {
                            v: 1,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        span: span.clone(),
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
                    BlockItem::Stmt(Stmt::Return {
                        val: Some(Expr::Ident {
                            name: crate::ast::Ident {
                                name: "x".into(),
                                span: span.clone(),
                            },
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        span: span.clone(),
                    }),
                ],
                span: span.clone(),
            }),
            span: span.clone(),
            is_extern: false,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            is_cold: false,
            is_hot: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_variadic: false,
            is_constructor: false,
            is_destructor: false,
            alias_name: None,
            is_nested: false,
            upvars: vec![],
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
        };
        let func = build_from_func(&f).expect("structured");
        assert!(func.blocks.contains_key("entry"));
        assert_eq!(func.params.len(), 0);
    }

    #[test]
    fn if_else_structured() {
        let span = Span::point("t.c", 1, 1);
        let f = FuncDecl {
            ret_ty: Type::Int,
            name: crate::ast::Ident {
                name: "f".into(),
                span: span.clone(),
            },
            params: vec![],
            body: Some(Block {
                items: vec![BlockItem::Stmt(Stmt::If {
                    cond: Expr::Int {
                        v: 1,
                        span: span.clone(),
                        ty: Type::Int,
                    },
                    then_: Box::new(Stmt::Return {
                        val: Some(Expr::Int {
                            v: 1,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        span: span.clone(),
                    }),
                    else_: Some(Box::new(Stmt::Return {
                        val: Some(Expr::Int {
                            v: 0,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        span: span.clone(),
                    })),
                    span: span.clone(),
                })],
                span: span.clone(),
            }),
            span: span.clone(),
            is_extern: false,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            is_cold: false,
            is_hot: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_variadic: false,
            is_constructor: false,
            is_destructor: false,
            alias_name: None,
            is_nested: false,
            upvars: vec![],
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
        };
        let func = build_from_func(&f).expect("structured");
        assert!(func.blocks.contains_key("if.then"));
        assert!(func.blocks.contains_key("if.else"));
        assert!(func.blocks.contains_key("if.end"));
    }

    #[test]
    fn goto_bails_out() {
        let span = Span::point("t.c", 1, 1);
        let f = FuncDecl {
            ret_ty: Type::Int,
            name: crate::ast::Ident {
                name: "f".into(),
                span: span.clone(),
            },
            params: vec![],
            body: Some(Block {
                items: vec![BlockItem::Stmt(Stmt::Goto {
                    target: crate::ast::Ident {
                        name: "L".into(),
                        span: span.clone(),
                    },
                    span: span.clone(),
                })],
                span: span.clone(),
            }),
            span: span.clone(),
            is_extern: false,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            is_cold: false,
            is_hot: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_variadic: false,
            is_constructor: false,
            is_destructor: false,
            alias_name: None,
            is_nested: false,
            upvars: vec![],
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
        };
        assert!(build_from_func(&f).is_none());
    }

    /// SSA→AST 重建的「单次使用即内联」命名契约。
    ///
    /// 这条规则直接决定循环条件/短路结果能不能正确工作:
    /// 内联意味着值不在每次读时重算, 所以**只有**编译器合成、全局唯一、
    /// 从不被用户代码引用的 base 才能享受它。`lower_ir::fresh_logical_base`
    /// 产的短路结果变量 (`dcc_land<N>` / `dcc_lor<N>`) 故意**不**符合本形状:
    /// 它们在 merge 块被读一次, 但必须在两条分支里各写一次, 一旦被内联进
    /// 使用点就会丢掉赋值 (历史缺陷: `a==2 || a==3` 恒为假)。
    #[test]
    fn lower_ir_temp_base_recognizes_only_fresh_syn_names() {
        // `fresh_syn` 形状: `dcc_t<序号>_<后缀>`
        assert!(is_lower_ir_temp_base("dcc_t1_field"));
        assert!(is_lower_ir_temp_base("dcc_t42_sym_addr"));
        assert!(is_lower_ir_temp_base("dcc_t7_call_result"));
        // 序号位必须是纯数字, 且必须带 `_后缀` 分隔符:
        assert!(!is_lower_ir_temp_base("dcc_ttmp"));
        assert!(!is_lower_ir_temp_base("dcc_t1"));
        assert!(!is_lower_ir_temp_base("dcc_table_x"));
        // C 前端 (`lower.rs`) 的 `_t<N>_<base>` 是另一套命名, 不由本函数识别:
        assert!(!is_lower_ir_temp_base("_t3_add"));
        // 短路结果变量是**具名局部**, 必须走真实的声明+赋值路径:
        assert!(!is_lower_ir_temp_base("dcc_land1"));
        assert!(!is_lower_ir_temp_base("dcc_lor2"));
        // 用户/符号名一律不匹配:
        assert!(!is_lower_ir_temp_base(""));
        assert!(!is_lower_ir_temp_base("i"));
        assert!(!is_lower_ir_temp_base("__dcc_static_0"));
    }

    /// 回归 (D46): 名字以 `_` 开头的**用户局部**不得被当成「可内联合成临时量」。
    ///
    /// `rebuild_block` 把「只被使用一次的临时定义」从定义点抽走、内联进使用点,
    /// 判据原本有一支是 `base.starts_with('_')` 且**没有** `original_locals` 守卫。
    /// 于是本例这种菱形 CFG 里, `then` 分支对 `__len` 的赋值会被搬进 `merge` 的
    /// 读取点: 分支没走时那个值根本不存在 (静默错值), 控制变量被抽走时循环直接
    /// 不终止。端到端侧由夹具
    /// `tests/fixtures/cpp_abi_c_style_decls/underscore_named_local_not_inlined.cpp`
    /// 钉住, 这里钉住共用同一块代码的**结构不变量**。
    #[test]
    fn underscore_named_user_local_keeps_store_at_definition_point() {
        let span = Span::point("t.c", 1, 1);
        let mut f = Function::new("f".into(), Type::Int, span.clone());
        for b in ["then", "else_", "merge"] {
            f.add_block(b.to_string());
        }
        let len_v1 = SsaVar {
            base: "__len".to_string(),
            version: 1,
            ty: Type::Int,
            span: span.clone(),
        };
        // entry: 按条件分岔两条路径
        f.blocks.get_mut("entry").unwrap().term = Terminator::Branch {
            cond: Operand::Int(1),
            t: "then".into(),
            f: "else_".into(),
        };
        // then: `__len_1 = call()` —— 一个**有副作用**、不可搬到使用点的定义
        f.blocks.get_mut("then").unwrap().insts.push(Inst {
            dest: Some(len_v1.clone()),
            kind: InstKind::Call {
                callee: Operand::SymAddr("probe".to_string(), Type::Int),
                args: Vec::new(),
                ret_ty: Type::Int,
            },
            span: span.clone(),
        });
        f.blocks.get_mut("then").unwrap().term = Terminator::Jump("merge".into());
        f.blocks.get_mut("else_").unwrap().term = Terminator::Jump("merge".into());
        // merge: 全函数对 `__len_1` 的**唯一**一次读取
        f.blocks.get_mut("merge").unwrap().term = Terminator::Ret {
            val: Some(Operand::Var(len_v1)),
        };
        // 关键前提: `__len` 是原始局部 (lower_ir 就是这么登记的), 不是合成临时量。
        f.original_locals.insert("__len".to_string());
        f.local_types.insert("__len".to_string(), Type::Int);

        let block = rebuild_block(&f);

        /// 在子树里找「对 `__len` 的赋值」。
        fn assigns_len(s: &Stmt) -> bool {
            match s {
                Stmt::Expr { e, .. } => matches!(
                    e,
                    Expr::Assign { l, .. }
                        if matches!(&**l, Expr::Ident { name, .. } if name.name == "__len")
                ),
                Stmt::If { then_, else_, .. } => {
                    assigns_len(then_) || else_.as_ref().is_some_and(|b| assigns_len(b))
                },
                Stmt::Block { b, .. } => b.items.iter().any(|it| match it {
                    BlockItem::Stmt(s) => assigns_len(s),
                    BlockItem::Decl(_) => false,
                }),
                _ => false,
            }
        }

        let ifs: Vec<&Stmt> = block
            .items
            .iter()
            .filter_map(|it| match it {
                BlockItem::Stmt(s @ Stmt::If { .. }) => Some(s),
                _ => None,
            })
            .collect();
        assert!(!ifs.is_empty(), "菱形分支应重建为 If, got {:?}", block.items);
        assert!(
            ifs.iter().any(|s| assigns_len(s)),
            "对 `_` 开头用户局部的赋值必须留在定义它的分支里, got {:?}",
            block.items
        );
        // 反护栏: 读取点仍是一个变量读, 而不是被内联进来的调用。
        for it in &block.items {
            if let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = it {
                assert!(
                    !matches!(e, Expr::Call { .. }),
                    "定义表达式不得被内联到合并点的返回值上: {e:?}"
                );
            }
        }
    }

    // ===== D52: SSA→AST 重建的一元结果类型 (旧实现两处硬写 `Type::Int`) =====

    /// 只借 `.ty()` 通道的操作数载体: `infer_unary_result_type` 只看操作数类型,
    /// 所以用一个 `Expr::Ident` 承载任意目标类型即可, 不必凑合法语义的字面量。
    fn ident_of(ty: Type) -> Expr {
        Expr::Ident {
            name: crate::ast::Ident {
                name: "x".into(),
                span: Span::point("t.cpp", 1, 1),
            },
            span: Span::point("t.cpp", 1, 1),
            ty,
        }
    }

    /// 取负保持操作数值域: 浮点必须得到浮点类型。
    ///
    /// 一旦这里退回 `Type::Int`, 消费端 (存回 double 槽 / 作实参 / 参与二元运算)
    /// 就会在 `%xmm0` 已算好值的后面补一条 `cvtsi2sd %eax,%xmm0`, 用无关整数
    /// 寄存器的内容把结果盖掉 (D52, 实测夹具 12/18 行错值且不报诊断)。
    #[test]
    fn unary_neg_on_floats_keeps_operand_type() {
        for ty in [Type::Float, Type::Double, Type::LongDouble] {
            let want = ty.clone();
            assert_eq!(infer_unary_result_type(&UnOp::Neg, &ident_of(ty)), want);
        }
        // 整型与指针取负保持旧口径 (不由本函数改变)。
        assert_eq!(infer_unary_result_type(&UnOp::Neg, &ident_of(Type::Int)), Type::Int);
        let ptr = Type::Ptr(Box::new(QualType::new(Type::Int)));
        assert_eq!(infer_unary_result_type(&UnOp::Neg, &ident_of(ptr)), Type::Int);
        // 向量逐元素取负: 结果类型同操作数。
        let vec_ty = Type::Vector(Box::new(QualType::new(Type::Double)), 4);
        assert_eq!(infer_unary_result_type(&UnOp::Neg, &ident_of(vec_ty.clone())), vec_ty);
    }

    /// D126 单一真源护栏: `store_pointee_ty` 决定经地址 `Store` 重建出的
    /// `Expr::Deref{ty}` 的**点类型本体** —— 后端据它选 store 宽度。
    ///
    /// 旧实现把 `Struct`/`Union` pointee 一律降 `Void` → 后端回退固定 8 字节,
    /// 于是 C++ 解引用赋值 `*dp = *sp` 对 >8 静默欠拷 (libcpp 的
    /// charset/directives/files/macro 经此拷 16/80 字节聚合)。**错法不报错**,
    /// 端到端门禁会全绿而掩盖, 故必须由本纯函数单测钉住「保型 vs 降 Void」。
    /// **注**: 本函数只看类型**形态**、与具体字节尺寸无关 (尺寸属后端 dispatch 层),
    /// 故本单测只钉这一条路由判据; 尺寸维 (3/5/6/7 奇尺寸仍越界) 是 §0.3 D136 的牙。
    ///   • `Struct`/`Union` → 原样保留;
    ///   • `Array` → 仍 `Void` (数组不可按地址整体赋值, 维持旧行为);
    ///   • `void` → 仍 `Void`; 标量 → 原样; 非指针 addr → 兜底 `Void`。
    #[test]
    fn d126_store_pointee_ty_keeps_aggregate_drops_array_and_void() {
        let ptr = |t: Type| Expr::Ident {
            name: crate::ast::Ident {
                name: "p".into(),
                span: Span::point("t.cpp", 1, 1),
            },
            span: Span::point("t.cpp", 1, 1),
            ty: Type::Ptr(Box::new(QualType::new(t))),
        };
        // `store_pointee_ty` 对聚合只看 `Struct`/`Union` 形态 (第三元组是对齐、非尺寸),
        // 故下面两枚空字段 struct 只为钉住「任意 struct 都保型」这一条, 不代表字节宽度。
        let no_fields = std::sync::Arc::new(Vec::<crate::ast::Field>::new());
        let struct_a = Type::Struct("S_a".into(), no_fields.clone(), 4, false);
        assert_eq!(
            store_pointee_ty(&ptr(struct_a.clone())),
            struct_a,
            "struct pointee 必须原样保留 (旧实现降 Void)"
        );
        let struct_b = Type::Struct("S_b".into(), no_fields.clone(), 16, false);
        assert_eq!(
            store_pointee_ty(&ptr(struct_b.clone())),
            struct_b,
            "另一枚 struct 同样保型 (判据与实例无关)"
        );
        let uni = Type::Union("U".into(), no_fields, 8, false);
        assert_eq!(store_pointee_ty(&ptr(uni.clone())), uni, "union 同 struct 保型");
        // 数组 pointee 仍降 Void (不可按地址整体赋值)。
        let arr = Type::Array(Box::new(QualType::new(Type::Int)), crate::ast::ArraySize::Const(4));
        assert_eq!(store_pointee_ty(&ptr(arr)), Type::Void, "数组 pointee 不得保型");
        // void 仍 Void (本就无宽度)。
        assert_eq!(store_pointee_ty(&ptr(Type::Void)), Type::Void);
        // 标量原样 (非本次改动、护栏: 海量 `*p = v` 标量存储不受影响)。
        assert_eq!(store_pointee_ty(&ptr(Type::Int)), Type::Int);
        // 非指针 addr 兜底 Void。
        assert_eq!(store_pointee_ty(&ident_of(Type::Int)), Type::Void);
    }

    /// 反向护栏: 逻辑非与按位取反的结果不得继承浮点操作数类型。
    ///
    /// [expr.unary.op] / C11 6.5.13: `!d` 的结果是 `int` 0/1。把它标成浮点会
    /// 把本站防的缺陷镜像到另一个运算上 (消费端反向多插一次 cvtsd2si, 用
    /// 残留的整数寄存器内容盖掉已算好的 0/1) —— 与 [`infer_binop_type`] 里
    /// 「关系运算必须保持 `Int`」是同一条教训的两个方向。
    #[test]
    fn unary_logical_not_and_bitnot_on_float_stay_int() {
        let d = ident_of(Type::Double);
        assert_eq!(infer_unary_result_type(&UnOp::Not, &d), Type::Int);
        assert_eq!(infer_unary_result_type(&UnOp::BitNot, &d), Type::Int);
    }

    /// 钉住两个重建调用点本身 (`inst_to_expr` 与条件折叠路径共用同一推导)。
    /// 单测助手只能证明谓词, 本条证明谓词真的接进了重建。
    #[test]
    fn rebuild_unary_inst_keeps_float_result_type() {
        let env = HashMap::new();
        let f = Function::new("f".into(), Type::Int, Span::point("t.cpp", 1, 1));
        let neg = inst_to_expr(
            &InstKind::Un {
                op: UnOp::Neg,
                e: Operand::Float(crate::ast::FloatConst::F64(0.5), Type::Double),
            },
            &env,
            &f,
        );
        match neg {
            Expr::Unary { op, ty, .. } => {
                assert_eq!(op, UnOp::Neg);
                assert_eq!(
                    ty,
                    Type::Double,
                    "取负结果被标成 Int 会多插 cvtsi2sd 盖掉 %xmm0 里的值"
                );
            },
            other => panic!("expected Expr::Unary, got {other:?}"),
        }
        // 同一调用点的逻辑非必须保持 Int。
        let lnot = inst_to_expr(
            &InstKind::Un {
                op: UnOp::Not,
                e: Operand::Float(crate::ast::FloatConst::F64(0.0), Type::Double),
            },
            &env,
            &f,
        );
        if let Expr::Unary { ty, .. } = lnot {
            assert_eq!(ty, Type::Int, "逻辑非的结果类型必须是 int 0/1");
        } else {
            panic!("expected Expr::Unary, got {lnot:?}");
        }
    }

    // --- D88b: 循环条件的「指令前缀折叠」 (纯函数直测) ---

    fn d88_ident(name: &str, ty: Type, span: &Span) -> Expr {
        Expr::Ident {
            name: crate::ast::Ident {
                name: name.to_string(),
                span: span.clone(),
            },
            span: span.clone(),
            ty,
        }
    }

    /// 一个赋值表达式语句 (`base = <rhs>`), 与 `inst_to_stmt_expr` 对物化定义发射的形状一致。
    fn d88_assign(base: &str, span: &Span) -> Expr {
        Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(d88_ident(base, Type::Int, span)),
            r: Box::new(Expr::Int {
                v: 1,
                span: span.clone(),
                ty: Type::Int,
            }),
            span: span.clone(),
            ty: Type::Int,
        }
    }

    /// 取一个表达式的「叶子名」: 赋值取左侧, 标识符取自身, 其余给 `?`。
    fn d88_leaf(x: &Expr) -> String {
        match x {
            Expr::Assign { l, .. } => match l.as_ref() {
                Expr::Ident { name, .. } => name.name.clone(),
                _ => "?".to_string(),
            },
            Expr::Ident { name, .. } => name.name.clone(),
            _ => "?".to_string(),
        }
    }

    /// 把 `Expr::Comma` 的左链摊平成「求值顺序」的名字序列, 末项是条件的叶子。
    fn d88_comma_shape(e: &Expr) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = e;
        loop {
            match cur {
                Expr::Comma { l, r, .. } => {
                    out.push(d88_leaf(l));
                    cur = r;
                },
                other => {
                    out.push(d88_leaf(other));
                    break;
                },
            }
        }
        out
    }

    #[test]
    fn d88_fold_cond_prefix_keeps_prefix_order_and_condition_value() {
        let span = Span::point("t.cpp", 1, 1);
        let cond = d88_ident("cmp", Type::Bool, &span);
        let folded = fold_cond_prefix(
            vec![
                d88_assign("dcc_t1_incdec_cap", &span),
                d88_assign("j", &span),
            ],
            cond,
            &span,
        );
        // 前缀必须按指令序排在前面 (自增与比较谁先就是这条, 倒了就是静默错值),
        // 条件的叶子排在最后 (它就是整个逗号表达式的值)。
        assert_eq!(
            d88_comma_shape(&folded),
            vec![
                "dcc_t1_incdec_cap".to_string(),
                "j".to_string(),
                "cmp".to_string()
            ]
        );
        // 值归属: 整个表达式的类型是**条件**的类型 (Bool), 不是最后一个前缀赋值
        // 的类型 (Int) —— 弄错就是把循环条件当成另一个值。
        assert_eq!(folded.ty(), Type::Bool);
    }

    #[test]
    fn d88_fold_cond_prefix_without_prefix_is_the_condition_verbatim() {
        // 普通的 `while (i < 3)`: 头块指令全被内联, 前缀为空 -> 必须原样返回条件,
        // 不多包一层 Comma (那会改动既有发射形状)。
        let span = Span::point("t.cpp", 1, 1);
        let cond = d88_ident("cmp", Type::Bool, &span);
        let folded = fold_cond_prefix(vec![], cond, &span);
        assert!(matches!(folded, Expr::Ident { .. }), "空前缀不应产生 Comma: {folded:?}");
    }
}
