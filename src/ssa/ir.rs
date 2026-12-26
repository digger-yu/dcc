// src/ssa/ir.rs - SSA IR 的数据形态与其属性判据
//
// 放什么: SsaVar / Operand / InstKind / Inst / Terminator / BasicBlock / Phi /
//   OrderedNameSet / Function (含各 impl), 以及 collect_uses_* / collect_var_uses_* /
//   kind_operands / kind_operand_ssa_vars / inst_reads_memory / inst_unremovable /
//   inst_clobbers_memory / inst_written_bases / rename_* (IR 级引用改写基础设施)。
// 不放什么: 任何 CFG 遍历、任何 AST 侧降级、任何重建 —— 那些在 cfg.rs /
//   structure.rs / rebuild.rs / expr_rebuild.rs。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use crate::ast::{BinOp, Expr, Type, UnOp};
use crate::common::fast_hash::{FastSet, FastStrBuildHasher, FastStrMap};
use crate::diagnostics::Span;

use crate::ssa::rebuild::inst_has_side_effect;

/// SSA 变量名: `"x.3"` 表示 `x` 的第 4 个版本 (下标从 0 起)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsaVar {
    pub base: String,
    pub version: u32,
    pub ty: Type,
    pub span: Span,
}

impl SsaVar {
    /// SSA 名的稳定形式: `"x.3"` 表示 `x` 的第 4 个版本。
    ///
    /// 分隔符不能用 `_`: 那会让「用户变量的版本名」与「编译器合成临时值的 base」
    /// 撞同一个字符串 —— `int _tbin;` 的第二个版本 `_tbin_2` 与 `fresh("bin")`
    /// 产生的临时值 base `_tbin_2` 完全同名字, 两个不相关的 SSA 名互相覆盖,
    /// 实测 `int _tbin=3; for(i<4){s+=_tbin*i; _tbin=_tbin+1;}` 在 -O2 得 18 (应 39)。
    /// C/C++ 标识符不可能含 `.`, 所以用它作分隔符后这类碰撞在结构上消失。
    /// (重建时回到 AST 的一律是 `base`, 所以该名字只在 IR 内部存在; 仅两处按前缀
    /// 判断的 `__dcc_asm_` / `__dcc_` 仍以 `base` 开头, 不受后缀影响。)
    pub fn name(&self) -> String {
        if self.version == 0 {
            self.base.clone()
        } else {
            format!("{}.{}", self.base, self.version)
        }
    }

    /// 比较 `self.name()` 与已构造好的 SSA 名，避免为了比较分配字符串。
    pub fn name_eq(&self, name: &str) -> bool {
        if self.version == 0 {
            self.base == name
        } else {
            name.strip_prefix(self.base.as_str())
                .and_then(|rest| rest.strip_prefix('.'))
                .and_then(|num| num.parse::<u32>().ok())
                == Some(self.version)
        }
    }
}

/// SSA 指令的右侧操作数: SSA 变量 / 常量 / 表达式结果
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Var(SsaVar),
    Int(i128),
    /// 🔴 `D963`：常量传播把一枚**带类型的**变量替成常量时，那一枚变量的 SSA 类型必须一起带走。
    /// 从前这里只有无类型的 `Int(i128)` ⇒ 重建端只能按「能表示该值的最小秩」猜（`int_const_ty`），
    /// 猜出来**永远是带符号** ⇒ `unsigned long u = (unsigned long)(char)-1; u > 1000UL` 在 `-O2`
    /// 被当带符号比（`2^64-1` 物化成 `-1`）⇒ 静默错值（宿主 1／本站 0，`-O0` 两侧都对）。
    /// 无类型那一臂原样留着：字面量、`sizeof`/`_Alignof` 那些位置本来就是按量级定的
    /// （🟢 `D960` 的宽度格 ⇒ 一字不动）。
    IntTy(i128, Type),
    Float(crate::ast::FloatConst, Type),
    /// 字符串字面量 (在 rodata 中以 FNV-1a label 表示)。
    ///
    /// D65/D66: `elem` 是字面量的**元素类型** ([lex.string]/1 的前缀决定它)。
    /// 早前这里只有一份字节数组, SSA→AST 重建便一律按 `char[data.len()]` 补类型 ——
    /// `u"ab"` 因此被当成 6 个 `char`, `u"ab"[1]` 读出第 2 个**字节** (0) 而 g++ 是
    /// 第 2 个 `char16_t` (98)。字节内容本来就是按编码宽度落盘的, 缺的只是这一位类型。
    Str(Vec<u8>, Type),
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
    /// `dest = &obj.field` —— 子对象**地址**。
    ///
    /// 为什么需要单独一条：`InstKind::AddrOf { base }` 只能取**具名对象**的基址，
    /// 而 `&p->fld` / `&(q.fld)` 要的是「对象地址 + 字段偏移」。缺这条指令时 IR 只能
    /// 把子对象当**值**读（`MemberLoad`），于是数组类型的字段（`struct { int data[]; }`
    /// 柔性数组、`int data[0]` 的零长数组、VLA 成员）拿不到基址而是拿到字段的
    /// **内容** —— 实测 -O2 读出栈垃圾而 -O0 对（静默误编译）。按本项目既有政策，
    /// 表达不了的形状会让整函数退 SSA；这条指令就是那个真修。
    ///
    /// 字段偏移**不在 SSA 层算**：与 `MemberLoad` 同一约定，只记 `obj`/`obj_ty`/`field`/
    /// `is_arrow`，重建时原样装回 `Expr::AddrOf { e: Expr::Member { .. } }`，由 codegen
    /// 现有的 `&var / &struct.field / &ptr->field` 地址形态发成 `lea`（单一真源，不在
    /// 这里复制一份布局计算）。
    ///
    /// `ty` 是**字段类型**（不是地址类型）；`dest` 的类型由调用处取 `Ptr(ty)`。
    MemberAddr {
        obj: Operand,
        /// 基址**操作数自身**的类型（箭头是 `Ptr(类)`，不是它指的类），与
        /// [`Self::MemberLoad`] 的 `obj_ty` 同义 —— 定义与后果只写在那一处。
        obj_ty: Type,
        field: String,
        ty: Type,
        /// `obj` 已是指向结构体的指针：重建为 `&obj->field`，不再额外解引用。
        is_arrow: bool,
    },
    /// `dest = &arr[idx]` —— 下标表达式的**左值地址**（基址 + 下标*步长，不载入）。
    ///
    /// 与 `MemberAddr` 同一条缺口、同一个解法：`InstKind::AddrOf { base }` 只能取具名
    /// 对象的基址，而 `&a[i]` 要「基址 + 下标*步长」。缺它时降级只能 `unsupported`，
    /// 后果不是错值而是**整个函数不进 SSA**（产物正确但丢了全部优化）—— 实测
    /// `int *p = &x[2];` 就在 `build_from_func` 阶段被拒。
    ///
    /// 偏移与步长都不在 SSA 层算：重建时装回 `Expr::AddrOf{Expr::Index{..}}`，交给
    /// codegen 的 `AddrOf` 分支（它本来就有 `Expr::Index` 与 `Expr::Deref` 两个子形态，
    /// 所以下标取址在 AST 路径上一直是对的）。单一真源，不在这复制一份布局算术。
    ///
    /// 一般的「左值地址」形态：`&m[i][j]`（乃至任意维 `&m[i][j][k]…`）逐层发
    /// `IndexAddr`，每一层的 `arr` 是内一层的地址。内层基址本身是「计算出来的数组行」
    /// （内层下标的结果类型仍是数组）时，降级用 `lower_lvalue_base_addr` 递归再发一条
    /// `IndexAddr`：那一层的 `ty` 取内层下标的**结果类型**（即行数组类型），行步长由
    /// codegen 用 `sizeof(row)` 算。地址类临时值不得被内联进取址操作数（见
    /// `plan_inlined_temps` 的 addr-slot 守卫），重建 AST 始终是 `&<rowvar>[j]` 而非嵌套
    /// 取址。
    ///
    /// `ty` 是**元素类型**（决定步长，与 `IndexLoad`/`IndexStore` 同一约定；中间层可以
    /// 是数组类型 = 行）；`arr` 是基址操作数（数组对象的地址、指针值，或内层 `IndexAddr`）。
    IndexAddr {
        arr: Operand,
        idx: Operand,
        ty: Type,
    },
    /// `dest = obj.field`
    MemberLoad {
        obj: Operand,
        /// 基址**操作数自身**的类型：点访问是类/数组类型，箭头 (`is_arrow`) 是
        /// `Ptr(类)` —— 不是它指的类。重建端把它写回基址 `Ident`/`Deref` 的 ty
        /// （判据见 `src/ssa/expr_rebuild.rs::set_expr_ty_if_compatible`），语义层的
        /// 箭头臂凭「这个类型是指针」决定要**load 出指针值**；交回类类型就会退化成
        /// 「取存放指针的那个槽的地址」，`p->v[i]` 的读写全落在指针变量自己的帧位上。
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
        /// 基址**操作数自身**的类型（箭头是 `Ptr(类)`），与 [`Self::MemberLoad`] 的
        /// `obj_ty` 同义 —— 定义与后果只写在那一处。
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
    /// C/C++ 变参取参 `__builtin_va_arg(ap, T)` —— **必须**是真实 SSA 节点。
    ///
    /// SSA→AST 重建为 [`crate::ast::Expr::VaArg`]，之后由 **C 侧既有的 va_arg ABI
    /// 实现**消费（各后端 `emit/expr/va_arg*.rs`）。C++ native 管线绝不重写 SysV
    /// 取参逻辑：寄存器保存区/溢出区两条轴的字节来源与值表示必须只有一套真源，
    /// 否则必然漂移。
    ///
    /// 落到降级兜底会被变成空操作数，于是 `x = __builtin_va_arg(ap, T)` 静默读到
    /// 一个从未赋值的槽 —— 整个函数体的取参全部消失却不报任何诊断。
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
        /// 与 `outputs` **逐位对齐**的输出写侧变量：只有操作数本身是 `Expr::Ident`
        /// （写侧能在 IR 里建成一次 def）时才是 `Some`，其余形态（`"+m"(*v)`、
        /// `"=r"(a[i])`、不可见的 `"=@ccz"(c)` …）是 `None` 占位。
        ///
        /// 为什么必须是 `Option` 而不是只 push 有 def 的项：重建侧按 `idx` 把版本名
        /// 代回 `outputs[idx]`，压缩过的列表会让第 i 个 def 落到第 j 个操作数上
        /// （`"+m"(*v)` 被换成 `"=@ccz"` 的 `c`，`lock cmpxchgl` 于是拿条件码
        /// 变量的帧槽当目标，写错地址 + 读回垃圾条件码，且全程无诊断）。
        output_vars: Vec<Option<SsaVar>>,
        inputs: Vec<Operand>,
        input_names: Vec<Option<String>>,
        input_constraints: Vec<String>,
        clobbers: Vec<String>,
        /// asm goto labels in declaration order (SSA label names).
        goto_labels: Vec<String>,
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
    /// `goto *expr` (computed goto): 间接跳转，但目标集合是**已知**的 ——
    /// `targets` 就是函数里全部 label BB。为什么不写成 `Unreachable` + 手工
    /// 塞 `succs`：后继集合是活性/支配/支配边界的输入，`term_succs` 只认终结符，
    /// 手塞的缓存会在下一次 `refresh_cfg` 被抹掉，而「没有后继」会让每个 label
    /// 入值被当成「来自入口」—— 分析结论会静默偏保守或偏乐观。
    /// 与 `SwitchTable` 的区别：不能按值域静态挑选单边。运行期目标表达式
    /// 仍是真操作数：DCE/常量折叠/活性/位置表必须看得见它，非结构化通道
    /// 重建时也要把它原样发回 `goto *expr`。
    Dispatch {
        target: Operand,
        targets: Vec<String>,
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

/// Zero-allocation map keyed by `(SsaVar::base, SsaVar::version)`.
///
/// The SSA→AST rebuild path looks up `env`/`subst` for nearly every operand.
/// `HashMap<String, _>` would require constructing `format!("{base}.{version}")`
/// on every lookup via `SsaVar::name()`; indexing by base (borrowed `&str`) plus
/// a small per-base version vector avoids that allocation while preserving the
/// versioned SSA semantics.
#[derive(Debug)]
pub struct SsaMap<V> {
    names: Vec<String>,
    index: FastStrMap<u32>,
    slots: Vec<Vec<Option<V>>>,
    undo: Vec<(u32, u32, Option<V>)>,
    scope_depth: u32,
}
impl<V> Default for SsaMap<V> {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            index: FastStrMap::default(),
            slots: Vec::new(),
            undo: Vec::new(),
            scope_depth: 0,
        }
    }
}
impl<V> Clone for SsaMap<V>
where
    V: Clone,
{
    fn clone(&self) -> Self {
        Self {
            names: self.names.clone(),
            index: self.index.clone(),
            slots: self.slots.clone(),
            undo: Vec::new(),
            scope_depth: 0,
        }
    }
}
impl<V> SsaMap<V> {
    pub(crate) fn new() -> Self {
        Self::default()
    }
    pub(crate) fn with_capacity(n: usize) -> Self {
        Self {
            names: Vec::with_capacity(n),
            index: HashMap::with_capacity_and_hasher(n, FastStrBuildHasher),
            slots: Vec::with_capacity(n),
            undo: Vec::new(),
            scope_depth: 0,
        }
    }
    /// Begin a rollback scope; insertions while any scope is active are logged.
    pub(crate) fn scope_enter(&mut self) -> usize {
        self.scope_depth += 1;
        self.undo.len()
    }
    /// Roll back all inserts after `mark` and leave the scope.
    pub(crate) fn scope_leave(&mut self, mark: usize) {
        while self.undo.len() > mark {
            let (bi, version, old) = self.undo.pop().expect("undo nonempty");
            match old {
                Some(v) => {
                    let _ = self.insert_at(bi, version, v);
                },
                None => self.clear_at(bi, version),
            }
        }
        self.scope_depth = self.scope_depth.saturating_sub(1);
    }
    fn ensure_base(&mut self, base: &str) -> u32 {
        if let Some(&i) = self.index.get(base) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.push(base.to_owned());
        self.index.insert(base.to_owned(), i);
        self.slots.push(Vec::new());
        i
    }
    pub(crate) fn base_index(&mut self, base: &str) -> u32 {
        self.ensure_base(base)
    }
    pub(crate) fn get_at(&self, base_idx: u32, version: u32) -> Option<&V> {
        self.slots
            .get(base_idx as usize)?
            .get(version as usize)?
            .as_ref()
    }
    pub(crate) fn insert_at(&mut self, base_idx: u32, version: u32, val: V) -> Option<V> {
        let vec = self.slots.get_mut(base_idx as usize)?;
        let idx = version as usize;
        if idx >= vec.len() {
            vec.resize_with(idx + 1, || None);
        }
        vec[idx].replace(val)
    }
    pub(crate) fn clear_at(&mut self, base_idx: u32, version: u32) {
        if let Some(vec) = self.slots.get_mut(base_idx as usize) {
            if let Some(slot) = vec.get_mut(version as usize) {
                *slot = None;
            }
        }
    }
    pub(crate) fn clear(&mut self) {
        self.names.clear();
        self.index.clear();
        self.slots.clear();
    }
    pub(crate) fn get(&self, v: &SsaVar) -> Option<&V> {
        let bi = *self.index.get(v.base.as_str())?;
        self.get_at(bi, v.version)
    }
    pub(crate) fn get_mut_or_insert_with(&mut self, v: &SsaVar, f: impl FnOnce() -> V) -> &mut V {
        let bi = self.ensure_base(v.base.as_str()) as usize;
        let vec = &mut self.slots[bi];
        let idx = v.version as usize;
        if idx >= vec.len() {
            vec.resize_with(idx + 1, || None);
        }
        vec[idx].get_or_insert_with(f)
    }
    pub(crate) fn contains_key(&self, v: &SsaVar) -> bool {
        self.get(v).is_some()
    }
    pub(crate) fn insert(&mut self, v: &SsaVar, val: V) {
        let bi = self.ensure_base(v.base.as_str());
        let vec = &mut self.slots[bi as usize];
        let idx = v.version as usize;
        if idx >= vec.len() {
            vec.resize_with(idx + 1, || None);
        }
        let old = vec[idx].replace(val);
        if self.scope_depth > 0 {
            self.undo.push((bi, v.version, old));
        }
    }
    pub(crate) fn get_name(&self, name: &str) -> Option<&V> {
        let (base, version) = parse_ssa_name(name);
        let bi = *self.index.get(base)?;
        self.get_at(bi, version)
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.slots
            .iter()
            .flat_map(|slots| slots.iter().filter_map(|o| o.as_ref()))
    }
    pub(crate) fn len(&self) -> usize {
        self.values().count()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.values().next().is_none()
    }
}
fn parse_ssa_name(name: &str) -> (&str, u32) {
    match name.rsplit_once('.') {
        Some((base, v)) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
            (base, v.parse::<u32>().unwrap_or(0))
        },
        _ => (name, 0),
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

/// 短路/三元在 SSA CFG 中的显式区域记录。
///
/// 由 `Builder::lower_short_circuit_cfg` / `lower_cond_cfg` 在造块时登记：
/// 结构化重建不再靠 `branch_join` 猜路径收敛，而是按这份区域账本把
/// `pre -> {rhs, join}` / `pre -> {then, else, join}` diamond 折叠成结构化
/// 条件赋值，并在循环头把条件区域作为 `while (1)` 循环体前缀发射。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CondRegionKind {
    AndAnd,
    OrOr,
    Cond,
}

#[derive(Clone, Debug)]
pub struct CondRegion {
    pub kind: CondRegionKind,
    /// 发出条件分支的块（区域入口）。
    pub pre: String,
    /// `&&`/`||` 的右操作数入口；`?:` 的 then 臂入口。
    pub rhs_or_then: String,
    /// `?:` 的 else 臂入口；`&&`/`||` 为 `None`。
    pub else_entry: Option<String>,
    /// 区域汇合块（含结果 phi）。
    pub join: String,
}

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<SsaVar>,
    pub ret_ty: Type,
    pub entry: String,
    pub blocks: FastStrMap<BasicBlock>,
    /// 顺序遍历的 BB 列表
    pub block_order: Vec<String>,
    /// `unique_bb` 的 next-index cache per prefix, so repeatedly creating
    /// `if.then` / `if.then.0` / ... blocks does not rescan from zero.
    bb_unique_next: FastStrMap<u32>,
    /// 全局符号表: 全局变量名 -> SSA 变量 (version=0)
    pub globals: FastStrMap<SsaVar>,
    /// 函数是否被标注为 cold
    pub is_cold: bool,
    /// 函数是否被标注为 hot
    pub is_hot: bool,
    /// 函数是否不返回
    pub is_noreturn: bool,
    /// TU 级 `#pragma STDC FENV_ACCESS ON`: 浮点运算的结果依赖运行时舍入模式与
    /// 异常标志, 值编号类 pass (GVN) 因此**完全不得**对浮点运算做复用/消除。
    ///
    /// 为什么必须带在 `Function` 上而不是 pipeline 参数里: 它是 SSA 层多个 pass 都要
    /// 读的**事实**而非开关; 事实随 IR 走才能避免「调用方忘了传」这一类错配 ——
    /// 传错的后果是静默误编译, 不是编译失败。
    pub fenv_access: bool,
    pub span: Span,
    /// 原始 AST 中声明的局部变量名 (用于 rebuild_block 避免重复声明)
    /// 必须是保序集合: 迭代序直接决定重建 AST 的声明序, 进而决定栈槽布局。
    pub original_locals: OrderedNameSet,
    /// 原始局部变量的类型 (用于 rebuild_block 保留正确的类型信息)
    pub local_types: FastStrMap<Type>,
    /// 原始局部变量的类型限定符 (volatile/const/restrict),
    /// 用于 SSA→AST 重建时保留 volatile 语义,防止优化器错误移除读写
    pub local_quals: FastStrMap<crate::ast::QualifierFlags>,
    /// 函数参数的类型限定符 (volatile/const/restrict),
    /// 用于别名分析利用 restrict 不别名保证
    pub param_quals: FastStrMap<crate::ast::QualifierFlags>,
    /// 原始局部变量里**用户显式指定了寄存器**的名字：变量名 -> `register asm("...")`
    /// 文本名（只由 `lower::collect_local_decls` 在构建期填写）。
    ///
    /// 为什么不进 SSA 的一切理由在这里：显式寄存器家不是「分配结果」而是用户写死的
    /// ABI 约定，而 SSA 重建声明时把 `register_name` 清空（家只由 `apply_bindings`
    /// 写，它只给 GP 池号 rbx/r12/r14/r15 补家）。于是任何非池号的绑定在 SSA 化的
    /// 函数里静默蒸发 —— 内核 `do_get_user_call` 的 `__val_gu asm("dx")` 就因此被
    /// 换成 RCX 的残值，`get_user_arg_ptr` 给每个 argv 项返回 ERR_PTR(-EFAULT)
    /// （实测：execve 全量 EFAULT）。判据是「函数里出现过这种声明就不进 SSA」，
    /// 本表即该判据的载体，门禁在 `build::build_ssa`。
    pub local_register_names: FastStrMap<String>,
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
    /// 用户 `goto` 的标签块名（保序去重，登记走 [`Function::register_goto_label`]）。
    ///
    /// 结构化重建会把 `goto`/标签压成 while/break 树，于是「标签块」这个事实丢失：
    /// ① 发射时必须强制贴出 `Stmt::Label`（见 [`Function::is_forced_label`]）、
    /// ② 循环体内的进入边发 `Stmt::Goto` 而不是 `Stmt::Break`、
    /// ③ 主重建走不到时在函数体末尾补发射（见 `rebuild_goto_label_blocks`），
    ///    保证任何 `goto` 都有落点，不留悬空标签。
    pub goto_labels: Vec<String>,
    /// 重建时必须走**线性 CFG 直译**（每块一个 `Stmt::Label` + `goto`），而不是结构化
    /// `while`/`if` 树。
    ///
    /// 与 `needs_flat_rebuild`（块数超限 / 共享续体循环）同一条退路，只是触发条件不同：
    /// 由 `opt::run_ssa_passes` 给「AST 侧因 goto/标签被归为非结构化、但 CFG 可约」
    /// 的函数置位。这类 CFG 的块与边由 `goto` 拼成，结构化重建要靠
    /// `goto_labels`/`is_forced_label` 把标签块压回 while/if 树 —— 那条路径对
    /// 「标签块同时是汇合点、且前驱里有一条 `return` 边」的形状会丢块体
    /// （实测 `sqlite3Malloc` 的 `sqlite3_mutex_leave` 整个消失 ⇒ 死锁）。
    /// 直译没有这个表达问题：块序、标签、内边拷贝全是逐块机械展开。
    pub force_flat: bool,
    /// 短路/三元 CFG 区域账本（结构化重建按它折叠，退化为普通 CFG 时块名匹配失败可忽略）。
    pub cond_regions: Vec<CondRegion>,
    /// 该函数是否由「短路/三元条件 CFG 重试」构建（用于重建后尺寸/收益门控）。
    pub cond_retry: bool,
    /// SSA 值的**家**。数据形态与改写入口在 `ssa/location.rs`。
    ///
    /// 为什么放在 `Function` 而不是 `ast::Ident`：编号是后端事实、`Ident` 只能表达
    /// 「叫什么」表达不了「在哪住」，而挂在 IR 上才能谈活性/干涉，并让「复制函数的 pass」
    /// 被编译器点名（`LocMap` 故意不实现 `Clone`/`Default`）。
    ///
    /// 本字段由 `regalloc` 填写、重建时翻译成后端的绑定表；初版它只存
    /// 与不读（产物逐字节不变就是这一步的判据）。
    pub value_loc: crate::ssa::location::LocMap,
    /// 版本分裂表（同基名的版本拿到不同家时，它们必须成为
    /// 各自的 AST 局部）。由 `regalloc::assign` 算一次；重建与交付都读它，
    /// 所以「哪个版本叫什么」只有一份答案。今天总是空（⇒ 产物不变）。
    pub local_splits: crate::ssa::location::Splits,
    /// 整型字面量在**原始 AST** 里的类型：值 -> 类型（歧义则记 `None`）。
    ///
    /// 为什么需要这张表：`Operand::Int(i128)` 是**无类型**的，而重建回 AST 时必须给
    /// `Expr::Int` 造一个类型。「按值的量级猜类型」把 `0xffffffffUL`（`unsigned long`）
    /// 猜成 `long long` ⇒ 字面量的**无符号性**就在这一步丢失，串上公共类型判定后无符号
    /// 比较拿到有符号条件码（实测 `if (u > 0xffffffffUL)` 在 -O2 得 0，应 1）。后缀是只有
    /// 前端知道的事实，因此在 lowering 时就把它记下来，重建优先读它。
    ///
    /// 为什么用「值」而不是「变量」做键：常量在本 IR 里就是以值存在的，同一个值在同一
    /// 函数内被写成不同类型时无法分辨归属 ⇒ 标成 `None`（歧义）回落到量级阶梯，即
    /// 今天的行为 —— 命中不了时不会比今天更坏。
    ///
    /// **但「按值」本身就盖不住最常见的一类歧义**：`1` 既是 `int` 也是 `unsigned`，
    /// 于是 `int x=-1; unsigned y=1; x>y` 被 SCCP 折成两个 `Operand::Int` 后，重建只能
    /// 把 `1` 认成 `int` ⇒ 公共类型 `int` ⇒ 有符号条件码。那类形状由下面
    /// [`Function::bin_operand_tys`]（按指令槽位记账）兜住，本表退为「无指令归属的常量」
    /// 第二档。
    pub const_int_tys: HashMap<i128, Option<Type>>,
    /// **整型** Binop 两个操作数在原始 AST 里的类型：`dest` 名 -> `(l.ty(), r.ty())`。
    ///
    /// 为什么需要按键到**指令**而不是按值：`Operand::Int` 无类型，而 SCCP/拷贝传播会把
    /// **带类型的** `Operand::Var`（`y.1: UInt`）换成**无类型的** `Operand::Int(1)`，
    /// `Expr::Cast{u64, 字面量}` 也会在下降时被折叠成裸 `Operand::Int` —— 字面量的
    /// 无符号性与**宽度**就在这一步被销毁。被销毁的事实只有构建器知道，所以在
    /// `Expr::Binop` 下降时按本指令的 `dest` 名记一笔；重建回 AST 时用它给「裸
    /// `Expr::Int` 操作数」补类型，于是运算的符号性与宽度重新由**真类型**推出，
    /// 而不是从量级猜。
    ///
    /// 两族实测受害者（同一件事的两个面）：
    ///  * 符号性：`int x=-1; unsigned y=1; return x>y;` 在 -O2 得 0（应 1）。
    ///  * **宽度**：`q = (r * (u64)0x28f5c29) >> 32;`（内核 `lib/vsprintf.c`
    ///    `put_dec_full8`）里那份 `(u64)` 被折叠后，乘法只剩 32 位口径，
    ///    发射序成了 `imul; mov %eax,%eax; shr $32` —— 先截低位再右移 32 恒得 0，
    ///    拼出来的十进制数下标越界，PVH 启动在 `put_dec_full8+0x8a` 以 #DF 收场。
    ///
    /// 只在两个操作数的 AST 类型**都是整数**时记账（指针算术的 `1` 不该被刷成指针型），
    /// 且只在操作数重建为**裸整常量**时生效 —— 其余形状原本就带着类型，不该被改写。
    pub bin_operand_tys: FastStrMap<crate::common::fast_hash::FastMap<u32, (Type, Type)>>,
    /// 调用实参在**原始 AST** 里的类型：`dest` 名 -> 各实参类型（只在阶梯会猜错时记）。
    ///
    /// 与 [`Function::bin_operand_tys`] 同源同因：`Operand::Int` 不带类型，重建回 AST
    /// 只能按量级阶梯猜。按**实参类型**决定语义的内建（`__builtin_clzll` 的宽度、
    /// `__builtin_clzg` 的宽窄 …）问的正是 `args[i].ty()`，猜错就换个口径算：
    /// 内核 `mm/sparse.c` 的 `roundup_pow_of_two(4)` → `fls64(3)` →
    /// `64 - __builtin_clzll(3ULL)` 在 -O2 拿到 1<<34（应 4），usemap 申请 1 TB 失败，
    /// 随后 `sparse_init_subsection_map` 在 `ms->usage == NULL` 上取 `->map` —— PVH 启动
    /// 在 `__bitmap_set+0x183` 以 #GP 收场。
    ///
    /// 只记**重建会改写类型**的那些槽位：裸 `Expr::Int` 且其 AST 类型 ≠ `int_const_ty(值)`，
    /// 以及整型 `Expr::Cast`（SCCP 的 `inst_constant` 会把 `Cast` 直接折成无类型的
    /// `Operand::Int`，窄化目标类型因此销毁 —— `(unsigned char)0` 重建后成了 `int`，
    /// `__builtin_*_overflow_p` 的第三参数据此把 uchar 目标算成 4 字节）；
    /// 其余情况重建得到的就是真类型，多存一份只会让这张表在改名/克隆后变成噪音。
    pub call_arg_tys: SsaMap<Vec<Type>>,
    /// 旁路分析缓存：支配树 / 后支配 / RPO / 前驱。
    ///
    /// 不参与语义，也不进产物字节。失效协议见 `ssa/analysis.rs`：改写 CFG 的
    /// pass 显式 `invalidate_analysis`，兜底是每次读取比对 `cfg_fingerprint`。
    /// `RefCell` 让只读的 `&Function` 也能命中缓存（不需要把分析函数改成 `&mut`）。
    pub(crate) analysis: RefCell<crate::ssa::analysis::AnalysisCache>,
}

impl Function {
    pub fn new(name: String, ret_ty: Type, span: Span) -> Self {
        let mut s = Self {
            name,
            params: Vec::new(),
            ret_ty,
            entry: "entry".to_string(),
            blocks: FastStrMap::default(),
            block_order: Vec::new(),
            bb_unique_next: FastStrMap::default(),
            globals: Default::default(),
            is_cold: false,
            is_hot: false,
            is_noreturn: false,
            fenv_access: false,
            span,
            original_locals: OrderedNameSet::new(),
            local_types: Default::default(),
            local_quals: Default::default(),
            param_quals: Default::default(),
            local_register_names: Default::default(),
            eh_unwind_blocks: Vec::new(),
            eh_reentry_labels: Vec::new(),
            goto_labels: Vec::new(),
            force_flat: false,
            cond_regions: Vec::new(),
            cond_retry: false,
            value_loc: crate::ssa::location::LocMap::empty(),
            local_splits: crate::ssa::location::Splits::default(),
            const_int_tys: Default::default(),
            bin_operand_tys: Default::default(),
            call_arg_tys: SsaMap::new(),
            analysis: RefCell::new(crate::ssa::analysis::AnalysisCache::default()),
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

    /// 显式整函数复制 —— 「让编译器点名」的落点。
    ///
    /// `Function` 不再 `derive(Clone)`（因 `value_loc: LocMap` 故意不可复制），于是
    /// **新增一个字段会同时打破本函数与每一个整函数克隆点**，逼写代码的人回答
    /// 「这个字段在克隆→验证→提交的模式里该怎么走」。若靠 derive，新字段会被静默
    /// 带走 —— 而位置表恰恰不能静默：SSA 改名/删块/重编号之后，挂在死名字上的家
    /// 会让新名字默默落到默认值上（实测风险见第 8 条）。
    ///
    /// 字段逐条深拷贝，副本与原件完全独立：`pipelining::apply_plan` 靠的正是
    /// 「在副本上落地、验证失败则原件一字不动」这一语义。
    pub fn fork(&self) -> Self {
        Self {
            name: self.name.clone(),
            params: self.params.clone(),
            ret_ty: self.ret_ty.clone(),
            entry: self.entry.clone(),
            blocks: self.blocks.clone(),
            block_order: self.block_order.clone(),
            bb_unique_next: self.bb_unique_next.clone(),
            globals: self.globals.clone(),
            is_cold: self.is_cold,
            is_hot: self.is_hot,
            is_noreturn: self.is_noreturn,
            fenv_access: self.fenv_access,
            span: self.span.clone(),
            original_locals: self.original_locals.clone(),
            local_types: self.local_types.clone(),
            local_quals: self.local_quals.clone(),
            param_quals: self.param_quals.clone(),
            local_register_names: self.local_register_names.clone(),
            eh_unwind_blocks: self.eh_unwind_blocks.clone(),
            eh_reentry_labels: self.eh_reentry_labels.clone(),
            goto_labels: self.goto_labels.clone(),
            force_flat: self.force_flat,
            cond_regions: self.cond_regions.clone(),
            cond_retry: self.cond_retry,
            // 位置表也必须跟着带走，但只能走显式 `fork()`：名字就是「我知道我在
            // 把位置表一起带走」的声明，而不是 derive 的默认行为。
            value_loc: self.value_loc.fork(),
            local_splits: self.local_splits.clone(),
            const_int_tys: self.const_int_tys.clone(),
            bin_operand_tys: self.bin_operand_tys.clone(),
            call_arg_tys: self.call_arg_tys.clone(),
            // 缓存随副本重算而不是复制：副本通常已改过 CFG（pipelining 的
            // 「落地→验证→提交」模式），带着旧指纹的缓存比空缓存更危险。
            analysis: RefCell::new(crate::ssa::analysis::AnalysisCache::default()),
        }
    }

    /// 记一笔整型 Binop 两个操作数在 AST 里的原始类型（仅 SSA 构建器调用；记账条件见字段注释）。
    pub fn note_bin_operand_tys(&mut self, dest: String, l: &Type, r: &Type) {
        let (base, version) = match dest.rsplit_once('.') {
            Some((b, v)) => match v.parse::<u32>() {
                Ok(n) => (b.to_string(), n),
                Err(_) => (dest, 0),
            },
            None => (dest, 0),
        };
        self.bin_operand_tys
            .entry(base)
            .or_default()
            .insert(version, (l.clone(), r.clone()));
    }

    /// 直接按 SSA 变量记一笔，避免 `dest.name()` 的字符串分配。
    pub fn note_bin_operand_tys_var(&mut self, dest: &SsaVar, l: &Type, r: &Type) {
        self.bin_operand_tys
            .entry(dest.base.clone())
            .or_default()
            .insert(dest.version, (l.clone(), r.clone()));
    }

    /// 取回该指令两个操作数在 AST 里的类型；没记过（操作数非整数、或指令由 pass 克隆而出
    /// 新 `dest`）则 `None` ⇒ 重建保持今天的「读字面量表 / 量级阶梯」行为。
    pub fn bin_operand_ty(&self, dest: &str) -> Option<(Type, Type)> {
        let (base, version) = match dest.rsplit_once('.') {
            Some((b, v)) => match v.parse::<u32>() {
                Ok(n) => (b, n),
                Err(_) => (dest, 0),
            },
            None => (dest, 0),
        };
        self.bin_operand_tys
            .get(base)
            .and_then(|m| m.get(&version))
            .cloned()
    }

    /// 按 SSA 变量查询，零分配。
    pub fn bin_operand_ty_var(&self, dest: &SsaVar) -> Option<(Type, Type)> {
        self.bin_operand_tys
            .get(dest.base.as_str())
            .and_then(|m| m.get(&dest.version))
            .cloned()
    }

    /// 记一笔调用实参在 AST 里的类型（仅 SSA 构建器调用；记账条件见字段注释）。
    pub fn note_call_arg_tys(&mut self, dest: &SsaVar, tys: &[Type]) {
        self.call_arg_tys.insert(dest, tys.to_vec());
    }

    /// 取回该调用各实参在 AST 里的类型；没记过则 `None` ⇒ 重建保持阶梯行为。
    pub fn call_arg_ty(&self, dest: &str) -> Option<&[Type]> {
        self.call_arg_tys.get_name(dest).map(|v| v.as_slice())
    }
    /// 按 SSA 变量查询调用实参类型，零分配。
    pub fn call_arg_ty_var(&self, dest: &SsaVar) -> Option<&[Type]> {
        self.call_arg_tys.get(dest).map(|v| v.as_slice())
    }

    /// 记录一个整型字面量的**原始**类型；同值异型 ⇒ 标为歧义（`None`），不据此推类型。
    ///
    /// 指针转换字面量（如 `(void*)0` / `SQLITE_STATIC`）不是整型字面量：若把它的
    /// `Ptr` 类型记进按**值**索引的这张表，同函数里 `i = 1` 隐式产生的 `Int(0)`
    /// 会被误判成指针，进而把 `Add(1, 0)` 降成指针缩放 `base + 8`。只接受真整型。
    pub fn note_const_int_ty(&mut self, v: i128, ty: &Type) {
        if !ty.is_int() {
            return;
        }
        use std::collections::hash_map::Entry;
        match self.const_int_tys.entry(v) {
            Entry::Vacant(e) => {
                e.insert(Some(ty.clone()));
            },
            Entry::Occupied(mut e) => {
                if e.get().as_ref() != Some(ty) {
                    e.insert(None);
                }
            },
        }
    }

    /// 该整型常量是否有**无歧义**的原始字面量类型。
    pub fn const_int_ty(&self, v: i128) -> Option<Type> {
        self.const_int_tys
            .get(&v)
            .cloned()
            .flatten()
            .filter(|ty| ty.is_int())
    }

    pub fn add_block(&mut self, name: String) -> String {
        if let std::collections::hash_map::Entry::Vacant(e) = self.blocks.entry(name.clone()) {
            e.insert(BasicBlock {
                name: name.clone(),
                phis: Vec::new(),
                insts: Vec::new(),
                term: Terminator::Unreachable,
                preds: Vec::new(),
                succs: Vec::new(),
            });
            self.block_order.push(name.clone());
        }
        name
    }

    pub fn unique_bb(&mut self, prefix: &str) -> String {
        if !self.blocks.contains_key(prefix) {
            let s = self.add_block(prefix.to_string());
            self.bb_unique_next.insert(prefix.to_string(), 0);
            return s;
        }
        let mut i = self.bb_unique_next.get(prefix).copied().unwrap_or(0);
        while i < 10000 {
            let n = format!("{}.{}", prefix, i);
            i += 1;
            if !self.blocks.contains_key(&n) {
                self.bb_unique_next.insert(prefix.to_string(), i);
                return self.add_block(n);
            }
        }
        self.add_block(format!("{}.x", prefix))
    }
}

thread_local! {
    static SSA_NAME_SCRATCH: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Borrow `v`'s canonical `base[.version]` name as a temporary string without
/// allocating on every operand rewrite lookup.
pub(crate) fn with_ssa_name<R>(v: &SsaVar, f: impl FnOnce(&str) -> R) -> R {
    if v.version == 0 {
        return f(v.base.as_str());
    }
    SSA_NAME_SCRATCH.with(|buf| {
        let mut buf = buf.borrow_mut();
        buf.clear();
        use std::fmt::Write;
        let _ = write!(buf, "{}.{}", v.base, v.version);
        f(buf.as_str())
    })
}

/// 把一处 SSA 引用改写到另一个 SSA 变量 (IR 级基础设施, phi 插入与优化 pass 共用)。
///
/// 为什么住在 `ssa::ir` 而不是各 pass 里各写一份: 这份枚举必须对 `InstKind` **穷举**,
/// 漏掉一个操作数位置就等于留下一个指向已被删除定义的悬空引用 —— 两处各写一份必然漂移。
/// `map` 以「旧 SSA 名 → 新 SSA 变量」为键, 只对完全相同的版本生效。
pub(crate) fn rename_var_ssa(v: &mut SsaVar, map: &FastStrMap<SsaVar>) {
    let replacement = with_ssa_name(v, |name| map.get(name).cloned());
    if let Some(n) = replacement {
        *v = n;
    }
}

pub(crate) fn rename_operand(o: &mut Operand, map: &FastStrMap<SsaVar>) {
    if let Operand::Var(v) = o {
        rename_var_ssa(v, map);
    }
}

pub(crate) fn map_operand_var_mut(o: &mut Operand, f: &mut dyn FnMut(&mut SsaVar)) {
    if let Operand::Var(v) = o {
        f(v);
    }
}

pub(crate) fn map_kind_vars_mut(k: &mut InstKind, f: &mut dyn FnMut(&mut SsaVar)) {
    match k {
        InstKind::VaArg { ap, .. } => map_operand_var_mut(ap, f),
        InstKind::Bin { l, r, .. } => {
            map_operand_var_mut(l, f);
            map_operand_var_mut(r, f);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => map_operand_var_mut(e, f),
        InstKind::AddrOf { .. } => {},
        InstKind::Load { e, .. } => map_operand_var_mut(e, f),
        InstKind::Store { e, src, .. } => {
            map_operand_var_mut(e, f);
            map_operand_var_mut(src, f);
        },
        InstKind::IndexLoad { arr, idx, .. } | InstKind::IndexAddr { arr, idx, .. } => {
            map_operand_var_mut(arr, f);
            map_operand_var_mut(idx, f);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            map_operand_var_mut(arr, f);
            map_operand_var_mut(idx, f);
            map_operand_var_mut(src, f);
        },
        InstKind::Call { callee, args, .. } | InstKind::Invoke { callee, args, .. } => {
            map_operand_var_mut(callee, f);
            for a in args {
                map_operand_var_mut(a, f);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => {
            map_operand_var_mut(obj, f)
        },
        InstKind::MemberStore { obj, src, .. } => {
            map_operand_var_mut(obj, f);
            map_operand_var_mut(src, f);
        },
        InstKind::Select {
            cond, then_, else_, ..
        } => {
            map_operand_var_mut(cond, f);
            map_operand_var_mut(then_, f);
            map_operand_var_mut(else_, f);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for i in inputs {
                map_operand_var_mut(i, f);
            }
        },
        InstKind::PreservedDecl { .. } => {},
        InstKind::EhLandingPad { selector } => f(selector),
    }
}

pub(crate) fn map_term_vars_mut(t: &mut Terminator, f: &mut dyn FnMut(&mut SsaVar)) {
    match t {
        Terminator::Ret { val: Some(v) } => map_operand_var_mut(v, f),
        Terminator::Ret { val: None } | Terminator::Unreachable | Terminator::Jump(_) => {},
        Terminator::Branch { cond, .. } => map_operand_var_mut(cond, f),
        Terminator::SwitchTable { idx, .. } => map_operand_var_mut(idx, f),
        Terminator::Dispatch { target, .. } => map_operand_var_mut(target, f),
    }
}

/// 穷举: 新增 `InstKind` 形态时本函数编译失败, 强制同步。
pub(crate) fn rename_kind_uses(k: &mut InstKind, map: &FastStrMap<SsaVar>) {
    match k {
        InstKind::VaArg { ap, .. } => rename_operand(ap, map),
        InstKind::Bin { l, r, .. } => {
            rename_operand(l, map);
            rename_operand(r, map);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } => rename_operand(e, map),
        InstKind::AddrOf { .. } => {},
        InstKind::Load { e, .. } => rename_operand(e, map),
        InstKind::Store { e, src, .. } => {
            rename_operand(e, map);
            rename_operand(src, map);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            rename_operand(arr, map);
            rename_operand(idx, map);
        },
        InstKind::IndexAddr { arr, idx, .. } => {
            rename_operand(arr, map);
            rename_operand(idx, map);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            rename_operand(arr, map);
            rename_operand(idx, map);
            rename_operand(src, map);
        },
        InstKind::Call { callee, args, .. } => {
            rename_operand(callee, map);
            for a in args {
                rename_operand(a, map);
            }
        },
        InstKind::Invoke { callee, args, .. } => {
            rename_operand(callee, map);
            for a in args {
                rename_operand(a, map);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => {
            rename_operand(obj, map)
        },
        InstKind::MemberStore { obj, src, .. } => {
            rename_operand(obj, map);
            rename_operand(src, map);
        },
        InstKind::Select {
            cond, then_, else_, ..
        } => {
            rename_operand(cond, map);
            rename_operand(then_, map);
            rename_operand(else_, map);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for i in inputs {
                rename_operand(i, map);
            }
        },
        InstKind::PreservedDecl { .. } => {},
        InstKind::EhLandingPad { selector } => rename_var_ssa(selector, map),
    }
}

pub(crate) fn rename_term_uses(t: &mut Terminator, map: &FastStrMap<SsaVar>) {
    match t {
        Terminator::Ret { val: Some(v) } => rename_operand(v, map),
        Terminator::Ret { val: None } => {},
        Terminator::Branch { cond, .. } => rename_operand(cond, map),
        Terminator::SwitchTable { idx, .. } => rename_operand(idx, map),
        Terminator::Dispatch { target, .. } => rename_operand(target, map),
        Terminator::Jump(..) | Terminator::Unreachable => {},
    }
}

/// 在指定块集合内应用一批 SSA 引用改写 (phi 插入后的重命名专用)。
///
/// 两条刻意的限制:
///   * 不改 `inst.dest` / `phi.dest` —— 映射的键本身就是一个定义的名字 (循环携带变量
///     进循环前的 `s_1`), 改定义会造出自引用名字。
///   * phi 入边只改「来自循环体内前驱」的那一行。来自 preheader 的那一行代的是
///     「进入循环时的值」, 它本身就是被本映射改写的对象 —— 跟着改就得到
///     `phi s_2 <- [(s_2, preheader), (s_1, latch)]` 这种自己依赖自己的垃圾 phi。
///     (标准 SSA 重命名是按前驱边做的, 这里用「入边前驱是否在体内」等价地做。)
pub(crate) fn rename_uses_in(
    func: &mut Function,
    blocks: &FastSet<String>,
    map: &FastStrMap<SsaVar>,
) {
    if map.is_empty() {
        return;
    }
    for bb in func.blocks.values_mut() {
        let in_scope = blocks.contains(&bb.name);
        if in_scope {
            for inst in &mut bb.insts {
                rename_kind_uses(&mut inst.kind, map);
            }
            rename_term_uses(&mut bb.term, map);
        }
        // Phi incoming values are uses on the predecessor edge: the
        // predecessor's end point decides whether the rename applies, even
        // when the phi's destination block is outside the dominated scope.
        for phi in &mut bb.phis {
            for (v, pred) in &mut phi.incoming {
                if blocks.contains(pred) {
                    rename_var_ssa(v, map);
                }
            }
        }
    }
}

/// 一条指令读到的全部 SSA 名 (含 asm 输入与成员/下标基址)。
pub(super) fn collect_uses_kind(k: &InstKind) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let push = |o: &Operand, v: &mut Vec<String>| {
        v.extend(collect_uses_operand(o));
    };
    match k {
        InstKind::VaArg { ap, .. } => push(ap, &mut v),
        InstKind::Bin { l, r, .. } => {
            push(l, &mut v);
            push(r, &mut v);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } | InstKind::Load { e, .. } => {
            push(e, &mut v)
        },
        InstKind::Store { e, src, .. } => {
            push(e, &mut v);
            push(src, &mut v);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            push(arr, &mut v);
            push(idx, &mut v);
        },
        InstKind::IndexAddr { arr, idx, .. } => {
            push(arr, &mut v);
            push(idx, &mut v);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            push(arr, &mut v);
            push(idx, &mut v);
            push(src, &mut v);
        },
        InstKind::Call { callee, args, .. } | InstKind::Invoke { callee, args, .. } => {
            push(callee, &mut v);
            for a in args {
                push(a, &mut v);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => push(obj, &mut v),
        InstKind::MemberStore { obj, src, .. } => {
            push(obj, &mut v);
            push(src, &mut v);
        },
        InstKind::Select {
            cond, then_, else_, ..
        } => {
            push(cond, &mut v);
            push(then_, &mut v);
            push(else_, &mut v);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for i in inputs {
                push(i, &mut v);
            }
        },
        InstKind::AddrOf { .. } | InstKind::PreservedDecl { .. } => {},
        InstKind::EhLandingPad { .. } => {},
    }
    v
}

pub(super) fn collect_uses_operand(o: &Operand) -> Vec<String> {
    match o {
        Operand::Var(v) => vec![v.name()],
        Operand::Phi(pairs) => pairs.iter().map(|(v, _)| v.name()).collect(),
        _ => Vec::new(),
    }
}

/// Collect SSA variables used by an instruction, keyed by base name.
fn collect_var_uses_inst(kind: &InstKind, out: &mut FastStrMap<SsaVar>) {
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
        InstKind::MemberLoad { obj, .. }
        | InstKind::MemberAddr { obj, .. }
        | InstKind::MemberStore { obj, .. } => {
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

fn collect_var_uses_op(o: &Operand, out: &mut FastStrMap<SsaVar>) {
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

/// 零分配遍历一条指令的操作数（`kind_operands` 的借用回调版本，供热路径扫描用）。
pub(crate) fn for_each_inst_operand<'a>(kind: &'a InstKind, mut f: impl FnMut(&'a Operand)) {
    match kind {
        InstKind::VaArg { ap, .. } => f(ap),
        InstKind::Bin { l, r, .. } => {
            f(l);
            f(r);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } | InstKind::Load { e, .. } => f(e),
        InstKind::Store { e, src, .. } | InstKind::MemberStore { obj: e, src, .. } => {
            f(e);
            f(src);
        },
        InstKind::IndexLoad { arr, idx, .. } | InstKind::IndexAddr { arr, idx, .. } => {
            f(arr);
            f(idx);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            f(arr);
            f(idx);
            f(src);
        },
        InstKind::Call { callee, args, .. } | InstKind::Invoke { callee, args, .. } => {
            f(callee);
            for a in args {
                f(a);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => f(obj),
        InstKind::Select {
            cond, then_, else_, ..
        } => {
            f(cond);
            f(then_);
            f(else_);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                f(input);
            }
        },
        InstKind::AddrOf { .. }
        | InstKind::PreservedDecl { .. }
        | InstKind::EhLandingPad { .. } => {},
    }
}

/// 一条指令的**全部操作数** (含 Store 的 src、Call 的参数), 按 IR 结构穷举。
pub(crate) fn for_each_operand(kind: &InstKind, mut f: impl FnMut(&Operand)) {
    match kind {
        InstKind::VaArg { ap, .. } => f(ap),
        InstKind::Bin { l, r, .. } => {
            f(l);
            f(r);
        },
        InstKind::Un { e, .. } | InstKind::Cast { e, .. } | InstKind::Load { e, .. } => f(e),
        InstKind::Store { e, src, .. } | InstKind::MemberStore { obj: e, src, .. } => {
            f(e);
            f(src);
        },
        InstKind::IndexLoad { arr, idx, .. } | InstKind::IndexAddr { arr, idx, .. } => {
            f(arr);
            f(idx);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            f(arr);
            f(idx);
            f(src);
        },
        InstKind::Call { callee, args, .. } | InstKind::Invoke { callee, args, .. } => {
            f(callee);
            for a in args {
                f(a);
            }
        },
        InstKind::MemberLoad { obj, .. } | InstKind::MemberAddr { obj, .. } => f(obj),
        InstKind::Select { cond, then_, else_ } => {
            f(cond);
            f(then_);
            f(else_);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                f(input);
            }
        },
        InstKind::AddrOf { .. }
        | InstKind::PreservedDecl { .. }
        | InstKind::EhLandingPad { .. } => {},
    }
}

pub(crate) fn for_each_operand_var(kind: &InstKind, mut f: impl FnMut(&SsaVar)) {
    for_each_operand(kind, |o| {
        if let Operand::Var(v) = o {
            f(v);
        }
    });
}

pub(crate) fn kind_operand_ssa_vars(kind: &InstKind) -> Vec<SsaVar> {
    let mut out = Vec::new();
    for_each_operand_var(kind, |v| out.push(v.clone()));
    out
}

/// 终结符里被**读**的 SSA 变量（与 `kind_operand_ssa_vars` 同一事实的终结符侧）。
///
/// 为什么提到这里而不是留在消费点：终结符的操作数形状本文件已经知道一遍
/// （`rename_term_uses`），而活性/位置表又各自需要「哪些名字在终结符里出现」。
/// 多一份知道 = 多一处会漏变体的地方（`Ret{val}`/`Branch{cond}`/`SwitchTable{idx}`
/// 漏一个就是静默丢活，而不是编不过）。
pub(crate) fn term_operand_ssa_vars(t: &Terminator) -> Vec<SsaVar> {
    let mut out = Vec::new();
    let mut take = |o: &Operand| match o {
        Operand::Var(v) => out.push(v.clone()),
        Operand::Phi(pairs) => {
            for (v, _) in pairs {
                out.push(v.clone());
            }
        },
        _ => {},
    };
    match t {
        Terminator::Ret { val: Some(o) } => take(o),
        Terminator::Ret { val: None } | Terminator::Jump(_) | Terminator::Unreachable => {},
        Terminator::Branch { cond, .. } => take(cond),
        Terminator::SwitchTable { idx, .. } => take(idx),
        Terminator::Dispatch { target, .. } => take(target),
    }
    out
}

/// 该指令是否**读内存** (解引用读 / 读全局对象内容)。内联它等于把这次读**推迟**
/// 到使用点重放, 因此使用点之前若有任何写内存/调用, 语义就会漂移。
pub(super) fn inst_reads_memory(kind: &InstKind) -> bool {
    if matches!(
        kind,
        InstKind::Load { .. } | InstKind::IndexLoad { .. } | InstKind::MemberLoad { .. }
    ) {
        return true;
    }
    let mut reads = false;
    for_each_operand(kind, |o| {
        if matches!(o, Operand::SymAddr(..)) {
            reads = true;
        }
    });
    reads
}

/// 该指令是否**不能被整条丢弃**: 带副作用, 或是对 volatile 对象的访问
/// (volatile 读本身就是可观测行为, 与结果有没有人用无关)。
pub(super) fn inst_unremovable(kind: &InstKind) -> bool {
    if inst_has_side_effect(kind) {
        return true;
    }
    matches!(
        kind,
        InstKind::Load {
            is_volatile: true,
            ..
        } | InstKind::IndexLoad {
            is_volatile: true,
            ..
        } | InstKind::MemberLoad {
            is_volatile: true,
            ..
        } | InstKind::Store {
            is_volatile: true,
            ..
        } | InstKind::IndexStore {
            is_volatile: true,
            ..
        } | InstKind::MemberStore {
            is_volatile: true,
            ..
        }
    )
}

/// 该指令是否改写内存 (含 volatile 读 —— 它会与相邻的 volatile 访问**定序**),
/// 以及是否是一条带初始化式的声明。用于「两次内存操作之间不得被拉开」。
pub(super) fn inst_clobbers_memory(kind: &InstKind) -> bool {
    if inst_has_side_effect(kind) || matches!(kind, InstKind::PreservedDecl { .. }) {
        return true;
    }
    match kind {
        // 写内存的指令 (含非 volatile 的普通 Store/IndexStore/MemberStore): 它们会改掉
        // 某个被 Load 读过的对象, 因此把一次「读内存」内联 / 推迟到这些写之后, 读到的是
        // 写后的值而非 SSA 定义点的值 —— 必须算 clobber。漏掉普通 Store 曾让重建把
        // `p = *q; *q = v; use(p)` 里的 `p` 内联成使用点重载 `*q`, 拿到 `v` (Lua
        // `luaD_anchorobj` 的 `L->top.p++` 即此形状, -O2 启动期 "table index is nil")。
        InstKind::Store { .. } | InstKind::IndexStore { .. } | InstKind::MemberStore { .. } => true,
        // volatile 读会与相邻的 volatile 访问定序, 同样算 clobber。
        InstKind::Load { is_volatile, .. }
        | InstKind::IndexLoad { is_volatile, .. }
        | InstKind::MemberLoad { is_volatile, .. } => *is_volatile,
        _ => false,
    }
}

/// 基名**塌缩**后该指令写到了哪些具名对象。
///
/// 重建后 `n_1`/`n_2` 都叫 `n`, 所以「写到基名 X」等价于「X 的值在此处变了」。
/// 除了 SSA `dest`, 还要覆盖经由 `AddrOf` 落到具名对象上的写 (volatile 局部、
/// 数组元素、结构体字段 —— 它们没有 SSA dest, 却确实改了那个对象)。
pub(super) fn for_each_written_base(
    kind: &InstKind,
    dest: Option<&SsaVar>,
    addr_base: &SsaMap<String>,
    mut f: impl FnMut(&str),
) {
    if let Some(d) = dest {
        f(&d.base);
    }
    let base_operand = match kind {
        InstKind::Store { e, .. } => Some(e),
        InstKind::IndexStore { arr, .. } => Some(arr),
        InstKind::MemberStore { obj, .. } => Some(obj),
        _ => None,
    };
    if let Some(Operand::Var(s)) = base_operand {
        if let Some(b) = addr_base.get(s) {
            f(b);
        }
    }
}
