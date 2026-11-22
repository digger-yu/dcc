//! C++ HIR (High-level Intermediate Representation)
//!
//! 语义化 C++ 中间表示。
//! 与 parser AST 的区别:
//! - 所有名字已解析（指向具体 SymbolId，而非字符串）
//! - 类型已推导并标注
//! - 构造/析构是显式节点，不依赖隐式调用
//! - 成员访问、基类转换、虚函数调用有完整语义信息
//!
//! HIR 不直接输出 C 文本，而是由 lower_ir 降到 dcc typed IR。

use crate::cpp::sema::{ClassId, CxxType, SymbolId};
use std::collections::HashSet;

// === ID 类型 ===

/// HIR 节点通用 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirId(pub usize);

/// HIR 表达式 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirExprId(pub usize);

/// HIR 语句 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirStmtId(pub usize);

/// HIR 函数体 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HirBodyId(pub usize);

// === G14: Dependent Name Analysis Info ===

/// 依赖名称分析信息（用于模板实例化的两阶段查找）
#[derive(Debug, Clone, Default)]
pub struct DependentInfo {
    /// 依赖模板参数的名称集合（如 T::member 中的 member）
    pub dependent_names: HashSet<String>,
    /// 非依赖名称集合（可在定义点立即解析）
    pub non_dependent_names: HashSet<String>,
}

impl DependentInfo {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_dependent(&mut self, name: String) {
        self.dependent_names.insert(name);
    }

    pub fn add_non_dependent(&mut self, name: String) {
        self.non_dependent_names.insert(name);
    }

    pub fn is_dependent(&self, name: &str) -> bool {
        self.dependent_names.contains(name)
    }
}

// === 析构变体 ===

/// `delete p` 前的析构调用形态 (C++ [expr.delete]/3)。
///
/// 为何单独建模而不是复用 [`HirExprKind::Destroy`]: `Destroy` 拿的是「对象地址」
/// 表达式 id, 而 `delete` 的指针表达式必须**只求值一次** (析构与释放共用同一个
/// 值)。把析构信息挂在 Delete 上, 由 lowering 侧一次 lower 指针后依次发射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HirDeleteDtor {
    /// 非多态点型: 编译期直接调 `<class>_dtor_complete`。
    Direct { class: ClassId },
    /// 多态点型: 经该静态点型主 vtable 的**析构槽**虚派发, 以便
    /// `delete (Base*)derived` 销毁完整派生对象。`slot` 是 sema 登记值,
    /// 发射前由 `ClassAbi::vcall_slot` 以布局层为真源校正。
    VirtualDtor { class: ClassId, slot: usize },
}

/// 析构函数变体（Itanium ABI）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtorVariant {
    /// 完整对象析构 D1
    Complete,
    /// 基类析构 D2
    Base,
    /// 删除析构 D0 (operator delete 调用版本)
    Deleting,
}

// === this 调整 ===

/// this 指针的**静态**调整量 (多继承下基类子对象不在偏移 0)。
///
/// 只描述编译期可定的字节偏移。虚继承的 this relocation **不属于**本类型:
/// 虚基子对象的位置对每个最派生类都不同, 只能运行期从 vbtable 读, 因此 HIR
/// 用一个独立节点 [`HirExprKind::VBaseAdjust`] 表达「指针转换」, 而不是在
/// 调用点带一个 `vbase_index`。两者必须分家: 留在调用侧会变成
/// 「拿不到运行期偏移 -> 只能报错」的死路 (旧 Stage 5 就是这个缺口),
/// 而转换节点 + vtable 里的静态 thunk 已能完整覆盖 GCC 的全部行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThisAdjust {
    /// 非虚偏移字节数
    pub non_virtual: i64,
}

// === 被调用者 ===

/// 函数调用的被调用者
#[derive(Debug, Clone)]
pub enum HirCallee {
    /// 直接调用（自由函数或静态成员函数）
    Direct(SymbolId),
    /// 虚函数调用（通过 vtable）
    Virtual {
        method: SymbolId,
        /// vtable slot 索引
        slot: usize,
        /// this 调整
        this_adjust: ThisAdjust,
    },
    /// 函数指针调用
    Indirect(HirExprId),
    /// 构造函数调用
    Constructor {
        class: ClassId,
        variant: CtorVariant,
    },
    /// 析构函数调用
    Destructor {
        class: ClassId,
        variant: DtorVariant,
    },
}

/// 构造函数变体
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtorVariant {
    /// 完整对象构造 C1
    Complete,
    /// 基类子对象构造 C2
    Base,
    /// 分配构造 C3 (in-charge / 带 vptr 初始化)
    Allocating,
}

// === 表达式 ===

#[derive(Debug, Clone)]
pub struct HirExpr {
    pub id: HirExprId,
    pub kind: HirExprKind,
    pub ty: CxxType,
}

#[derive(Debug, Clone)]
pub enum HirExprKind {
    /// 局部变量 / 形参引用
    Local(SymbolId),
    /// 全局变量 / 命名空间变量
    Global(SymbolId),
    /// 成员访问（非静态）
    FieldAccess { object: HirExprId, field: SymbolId },
    /// 方法引用（对象.方法 或 对象->方法），保留对象上下文用于虚调用判定
    MethodRef { object: HirExprId, method: SymbolId },
    /// 基类转换（非虚）
    BaseCast {
        object: HirExprId,
        from: ClassId,
        to: ClassId,
    },
    /// 虚基类调整
    VBaseAdjust {
        object: HirExprId,
        from: ClassId,
        to: ClassId,
    },
    /// 函数调用
    Call {
        callee: HirCallee,
        args: Vec<HirExprId>,
    },
    /// 构造调用（placement new 风格，在指定地址构造）
    Construct {
        class: ClassId,
        place: HirExprId,
        args: Vec<HirExprId>,
        variant: CtorVariant,
        /// sema 选定具体调哪一个重载构造函数; None = 隐式默认构造。
        ///
        /// 必须由 sema 给出: 重载构造函数同名同类, 只有参数类型能区分。
        /// 让发射层自己猜（按类名拼符号）会把两个重载合并成同一个链接名。
        ctor: Option<SymbolId>,
    },
    /// `D434`/`D559` [dcl.init]/17.6 + [class.copy.elision]: 初始化子是**同一个类按值
    /// 返回**的那一枚对象（函数调用的结果，含具名返回值 NRVO）⇒ 结果对象就是被初始化
    /// 的那个对象：一条拷贝/移动构造都不发，被省掉的那一枚也不发析构。
    ///
    /// `place` 与 `Construct` 同一口径（目标对象的地址），`src` 是那一次调用本身。
    /// 这一格**不是**「少发一条构造调用」而是「目标存储由那次调用自己填满」，因此它
    /// 与 `Assign` 不同族 —— 赋值要跑拷贝赋值运算符，初始化什么都不跑。
    CopyElidedInit {
        class: ClassId,
        place: HirExprId,
        src: HirExprId,
    },
    /// 析构调用
    Destroy {
        class: ClassId,
        place: HirExprId,
        variant: DtorVariant,
    },
    /// 整型字面量
    IntLiteral(i128),
    /// 字符串字面量（已完成相邻字面量拼接、已去引号，**转义序列未解码**，
    /// 由 lowering 层按 C++ [lex.string] 解码后落 rodata）。
    ///
    /// D65/D66: `enc` 是 [lex.string]/1 的执行编码 (前缀), 它决定数组的**元素类型**
    /// 与落盘的**码元宽度**; `parts` 保留**逐段**正文而不是拼接后的一条文本 ——
    /// 转义必须按段解码 (`"\1" "2"` 是两枚单元 1 与 '2', 拼成文本再解就成一枚八进制
    /// `\12`)。旧的 `(String)` 形状把前缀丢了, 于是 `char16_t s[] = u"ab"` 按 1 字节
    /// 元素落盘 (实测编出 3 字节对象, g++ 是 6)。
    StringLiteral(crate::cpp::const_text::StrLexeme),
    /// 浮点字面量（字符串保留精度）
    FloatLiteral(String),
    /// 布尔字面量
    BoolLiteral(bool),
    /// 空指针
    NullPtr,
    /// this 指针
    This,
    /// 取址
    AddressOf(HirExprId),
    /// 解引用
    Dereference(HirExprId),
    /// 二元运算
    BinaryOp {
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
    },
    /// 一元运算
    UnaryOp { op: UnaryOp, operand: HirExprId },
    /// 下标访问 `array[index]`（数组或指针）
    Index { array: HirExprId, index: HirExprId },
    /// 赋值
    Assign { lhs: HirExprId, rhs: HirExprId },
    /// 复合赋值
    CompoundAssign {
        op: BinaryOp,
        lhs: HirExprId,
        rhs: HirExprId,
    },
    /// 条件表达式
    Conditional {
        cond: HirExprId,
        then_expr: HirExprId,
        else_expr: HirExprId,
    },
    /// 类型转换（static_cast / 隐式转换）
    Cast {
        expr: HirExprId,
        target: CxxType,
        kind: CastKind,
    },
    /// typeid 表达式
    TypeInfoRef(ClassId),
    /// `typeid(e)` 的**动态**路径: `e` 是多态类 (有虚函数) 的 glvalue。
    /// Itanium ABI 下从对象的 vptr 往前一个槽 (`vptr - 8`) 读取真实 typeinfo,
    /// 而不是静态类型的 `TypeInfoRef`。操作数是对象**左值**表达式。
    TypeInfoDyn(HirExprId),
    /// dynamic_cast
    DynamicCast {
        object: HirExprId,
        src: CxxType,
        dst: CxxType,
    },
    /// throw 表达式
    Throw {
        object: Option<HirExprId>,
        ty: CxxType,
    },
    /// new 表达式
    New {
        ty: CxxType,
        args: Vec<HirExprId>,
        placement: Option<Vec<HirExprId>>,
        is_array: bool,
        /// 点类型是类时 sema 选定的重载构造函数 (None = 隐式默认构造)
        ctor: Option<SymbolId>,
        /// `D625`: 初始化子是**同一个类按值返回**的那一枚对象 ⇒ 分配出来的存储由那次调用
        /// 自己填满，`ctor` 那一支整条不发（与 [`Self::CopyElidedInit`] 同一判据、同一份交付）。
        elided_src: Option<HirExprId>,
        /// `D400` [expr.new]/4 + [dcl.init.list]: 数组 `new T[n]{e1, e2, ...}` 的逐元素
        /// 列表初始化子。指向一枚 `InitList` 节点；`None` = 无 braced-init（逐元素
        /// 走默认/值初始化，仍由数组构造循环负责，见 `lower_new`）。
        init: Option<HirExprId>,
    },
    /// delete 表达式
    Delete {
        ptr: HirExprId,
        is_array: bool,
        /// C++ [expr.delete]/3: 点型需要析构时由 sema 记下的析构调用形态。
        /// `None` = 点型是标量 / 平凡可析构聚合, 只释放内存。
        dtor: Option<HirDeleteDtor>,
    },
    /// sizeof 表达式
    SizeOf(CxxType),
    /// `__builtin_offsetof(type, member)` / `offsetof(type, member)`：编译期成员偏移。
    ///
    /// `ty` 是结构/联合体类型, `member` 是直接字段名（libcpp 全为单层字段，
    /// 不支持嵌套 `.sub` / `[idx]` 设符）。降级在 lower_ir 用布局层
    /// `field_offset_in_class` 算字节偏移, 折成整型常量（与 SizeOf 同形）。
    OffsetOf(CxxType, String),
    /// B3: `__builtin_va_arg(ap, T)` —— 从 va_list 取下一个参数。
    ///
    /// `ty` 是**请求的类型**（结果类型就是它，与 ap 的类型无关），由 sema 从
    /// 源码类型实参 `convert_type` 得到。lower_ir 发 `InstKind::VaArg`，SSA→AST
    /// 重建为 `Expr::VaArg` 后复用 C 侧既有 SysV 取参实现。
    VaArg { ap: HirExprId, ty: CxxType },
    /// 逗号表达式
    Comma { lhs: HirExprId, rhs: HirExprId },
    /// 花括号初始化列表 `{a, b, c}`
    InitList {
        elems: Vec<HirExprId>,
        /// 可选的目标类型（TypedInitList 时设置）
        target_ty: Option<CxxType>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    LogicalAnd,
    LogicalOr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Comma,
    // 成员指针访问
    PtrMem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Minus,
    BitNot,
    LogicalNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    Deref,
    AddrOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastKind {
    /// 隐式转换
    Implicit,
    /// static_cast
    Static,
    /// const_cast
    Const,
    /// reinterpret_cast
    Reinterpret,
    /// dynamic_cast
    Dynamic,
}

// === 语句 ===

#[derive(Debug, Clone)]
pub struct HirStmt {
    pub id: HirStmtId,
    pub kind: HirStmtKind,
}

/// GNU 扩展 asm 语句里的一条操作数 (`CppStmt::Asm` 的语义形态)。
///
/// 约束字符串原样保留: 它的解释 (寄存器类 / 内存操作数 / `+` 读改写) 的唯一真源
/// 是 `codegen::shared::asm_constraints`，前端不复制一份判据。
#[derive(Debug, Clone)]
pub struct HirAsmOperand {
    pub name: Option<String>,
    pub constraint: String,
    pub expr: HirExprId,
}

#[derive(Debug, Clone)]
pub enum HirStmtKind {
    /// 空语句
    Null,
    /// 表达式语句
    Expr(HirExprId),
    /// GNU 扩展内联汇编语句。
    ///
    /// 语法与操作数由 parser 认 (`CppStmt::Asm`)，语义层只负责把每个操作数
    /// 表达式建成 HIR；SSA/后端落法复用 C 侧既有 asm 通道
    /// (`ssa::ir::InstKind::InlineAsm` → `ast::Expr::AsmExpr`)。
    Asm {
        asm_str: String,
        volatile: bool,
        outputs: Vec<HirAsmOperand>,
        inputs: Vec<HirAsmOperand>,
        clobbers: Vec<String>,
    },
    /// 复合语句（块）
    Compound(Vec<HirStmtId>),
    /// if 语句
    If {
        cond: HirExprId,
        then_body: HirStmtId,
        else_body: Option<HirStmtId>,
        /// `D647`: 条件那一枚全表达式的末要跑的销毁语句 —— 求值之后、分支之前。
        cond_exit: Vec<HirStmtId>,
    },
    /// while 循环
    While {
        cond: HirExprId,
        body: HirStmtId,
        /// `D649`: 同 `If::cond_exit`，而它**必须**在循环自身里面：块末帧每轮只发一条，
        /// 条件里的临时量却是每轮构造一次。
        cond_exit: Vec<HirStmtId>,
    },
    /// do-while 循环
    DoWhile {
        body: HirStmtId,
        cond: HirExprId,
        cond_exit: Vec<HirStmtId>,
    },
    /// for 循环
    For {
        init: Option<HirStmtId>,
        cond: Option<HirExprId>,
        inc: Option<HirExprId>,
        body: HirStmtId,
        cond_exit: Vec<HirStmtId>,
        /// `for` 的 step 是另一枚独立的全表达式，销毁点在自己那一轮末。
        inc_exit: Vec<HirStmtId>,
    },
    /// switch
    Switch {
        cond: HirExprId,
        body: HirStmtId,
        /// `D647`: 同 `If::cond_exit` —— 分发之前那一格。
        cond_exit: Vec<HirStmtId>,
    },
    /// case 标签
    Case { value: i128, body: HirStmtId },
    /// default 标签
    Default(HirStmtId),
    /// return
    Return(Option<HirExprId>),
    /// break
    Break,
    /// continue
    Continue,
    /// C++17 [[fallthrough]] / GCC __attribute__((fallthrough))
    Fallthrough,
    /// goto
    Goto(String),
    /// 标签
    Label(String, HirStmtId),
    /// 变量声明
    Decl {
        symbol: SymbolId,
        init: Option<HirExprId>,
    },
    /// 静态局部变量声明（带 guard 的线程安全初始化）
    StaticDecl {
        /// 静态变量符号（实际存储在全局数据区）
        symbol: SymbolId,
        /// guard 变量符号（i64 类型，用于 __cxa_guard_*）
        guard_symbol: SymbolId,
        /// 初始化表达式：只在对象**不需要构造**时使用（标量拷贝那一轴，
        /// 含 [conv.bool] 归一）。需要构造的对象一律走 `body`。
        init: Option<HirExprId>,
        /// guard 之下要依次执行的语句序列 (D402/D403)：需要构造的对象 —— 单个类对象是
        /// 一条 `Construct`，「元素需要构造的数组」是逐元素的那几条 —— 再加上
        /// 每个对象 / 每个元素各一枚 `__cxa_atexit` 析构登记 ([basic.life]/5)。
        /// 空 = 这条声明不需要运行期构造。
        body: Vec<HirStmtId>,
    },
    /// try/catch
    Try {
        body: HirStmtId,
        handlers: Vec<HirCatchHandler>,
    },
    /// 构造基类 / 成员（ctor initializer list 用）
    CtorInitMember {
        member: SymbolId,
        args: Vec<HirExprId>,
        /// 选定的成员类型构造函数 (None = 隐式默认构造)
        ctor: Option<SymbolId>,
    },
    /// 构造基类子对象; `base == 本类` 且 `ctor` 指向本类另一个构造时就是
    /// **委托构造** (GCC 实测委托到目标的 C1 完整对象变体)。
    CtorInitBase {
        base: ClassId,
        args: Vec<HirExprId>,
        /// 选定的基类/目标构造函数 (None = 隐式默认构造)
        ctor: Option<SymbolId>,
    },
    /// 设置 vptr 指向指定类的 vtable（构造/析构中更新虚表指针）
    SetVTablePtr {
        class: ClassId,
        place: HirExprId,
        /// 是否正在构造**最派生完整对象** (C1)。
        /// false = 基子对象构造 (C2): 不能写只属于完整对象的
        /// 虚基子对象 secondary vbptr (`VPtrLayout::complete_only`)。
        complete: bool,
    },
}

#[derive(Debug, Clone)]
pub struct HirCatchHandler {
    /// catch 参数类型; `is_catch_all == true` 时本字段无意义 (省略号捕获没有类型)。
    pub param_ty: CxxType,
    /// `catch (...)` 的**显式**标记。
    ///
    /// 不能用「`param_ty == Void`」来推断: 那会把类型系统里的 `void` 当成哨兵值,
    /// 于是 lowering 侧要给省略号 handler 发 LSDA 类型表项时只能靠猜。实测后果是
    /// `catch (...)` 被编成 `catch (void)` (`DW.ref._ZTIv`), 任何异常都不匹配,
    /// 直接 `std::terminate`。类型表规则 (已对照 g++ 产物): 省略号仍占一个**正**
    /// filter 索引, 但对应的 4 字节表项是常量 0。
    pub is_catch_all: bool,
    /// catch 参数符号（如果有名）
    pub param: Option<SymbolId>,
    /// catch 体
    pub body: HirStmtId,
}

// === 函数 / 翻译单元 ===

/// 函数定义
#[derive(Debug, Clone)]
pub struct HirFunction {
    pub symbol: SymbolId,
    pub body: HirBodyId,
    /// 参数符号列表（按顺序）
    pub params: Vec<SymbolId>,
    /// 返回类型
    pub ret_ty: CxxType,
}

/// 函数体（语句列表）
#[derive(Debug, Clone)]
pub struct HirBody {
    pub id: HirBodyId,
    pub stmts: Vec<HirStmtId>,
    /// 构造函数初始化列表（ctor 才有）
    pub ctor_initializers: Vec<HirStmtId>,
}

/// 翻译单元（整个源文件）
#[derive(Debug, Default, Clone)]
pub struct HirTranslationUnit {
    pub exprs: Vec<HirExpr>,
    pub stmts: Vec<HirStmt>,
    pub functions: Vec<HirFunction>,
    pub bodies: Vec<HirBody>,
    /// 顶层声明（函数、全局变量、类声明等）
    pub top_level: Vec<HirTopLevelDecl>,
    /// 命名空间作用域对象的动态初始化条目 (见 `HirGlobalInit`)。
    pub global_inits: Vec<HirGlobalInit>,
}

/// 命名空间作用域对象的**动态初始化** ([basic.start.dynamic])。
///
/// g++ 为每个需要运行期初始化的全局对象生成一个 `__cxx_global_var_init.N`
/// 函数并把它的地址放进 `.init_array`。dcc 走同一形态: sema 生成等价的
/// `HirFunction` 体 (构造 + 析构登记), native 发射端按这里的配对关系发
/// `.init_array` 条目。不做这一步的后果: `G globalsample;` 的构造函数
/// 根本不执行 (实测 dcc `global ctor=0` / g++ `1`)。
#[derive(Debug, Clone)]
pub struct HirGlobalInit {
    /// 负责本条初始化的函数 (同时也是 `hir.functions` 里的一条)。
    pub function: SymbolId,
    /// 被初始化的对象。
    pub object: SymbolId,
}

/// 函数定义的扩展版本（支持依赖名分析）
#[derive(Debug, Clone)]
pub struct HirFunctionExtended {
    pub symbol: SymbolId,
    pub body: HirBodyId,
    /// 参数符号列表（按顺序）
    pub params: Vec<SymbolId>,
    /// 返回类型
    pub ret_ty: CxxType,
    /// G14: 依赖名称信息
    pub dependent_info: DependentInfo,
}

/// 类定义的扩展版本（支持依赖名分析）
#[derive(Debug, Clone)]
pub struct HirClassExtended {
    pub symbol: SymbolId,
    /// 成员列表
    pub members: Vec<(SymbolId, CxxType)>,
    /// G14: 依赖名称信息
    pub dependent_info: DependentInfo,
}

/// 顶层声明种类
#[derive(Debug, Clone)]
pub enum HirTopLevelDecl {
    Function(SymbolId),
    Variable(SymbolId),
    Class(SymbolId),
    Enum(SymbolId),
    Namespace(SymbolId),
    TypeAlias(SymbolId),
    Template(SymbolId),
}

impl HirTranslationUnit {
    pub fn new() -> Self {
        Self::default()
    }
}
