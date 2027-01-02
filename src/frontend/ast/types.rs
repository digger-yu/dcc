// src/ast.rs - 抽象语法树
// AST = 程序的"结构骨架"。类型系统必须能表达 C 的全部类型。
// 节点种类尽量少;一个节点表示"一个语义概念"。

use crate::diagnostics::Span;
use crate::symbol::Sym;
use std::fmt::Write as _;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Ident {
    pub name: crate::symbol::Sym,
    pub span: Span,
}

impl Ident {
    /// 名字的 `&'static str` 视图（`Sym` 表只追加，所以拿得到 `'static`）。
    #[inline]
    pub fn as_str(&self) -> &'static str {
        self.name.as_str()
    }
}

/// 表达式节点句柄（P5 5-a）。裸 `u32`，无 lifetime，只对产生它的
/// `Program.arena` 有效；不得跨 Program 或跨 arena 持久化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ExprId(pub u32);

impl Program {
    /// 把表达式放进本 Program 的 arena，返回只对**本 Program** 有效的句柄。
    pub fn intern_expr(&mut self, e: Expr) -> ExprId {
        self.arena.alloc_expr_id(e)
    }

    /// 解析本 Program 的句柄；不得传入别的 Program 产生的 `ExprId`。
    pub fn expr(&self, id: ExprId) -> &Expr {
        self.arena.get_expr_by_id(id)
    }

    /// 原地解析本 Program 的句柄（优化 pass 用）。
    pub fn expr_mut(&mut self, id: ExprId) -> &mut Expr {
        self.arena.get_expr_by_id_mut(id)
    }
}

#[derive(Debug, Clone)]
pub struct Program {
    pub decls: Vec<Decl>,
    /// P5：节点 arena 归 Program owned，句柄是裸 `ExprId`/`PooledExpr`，
    /// 因此 arena 与 Program 同寿命，不存在跨 arena 句柄。
    /// 5-a 之前此字段为空，仅用于固化所有权约定。
    pub arena: crate::node_pool::NodePool,
    /// #pragma STDC FENV_ACCESS 状态: ON/DEFAULT 为 true.
    /// 供 codegen 对浮点操作插入 volatile 语义.
    pub fenv_access: bool,
    /// #pragma STDC FP_CONTRACT 状态: ON 为 true.
    /// true 时 codegen 可把 `a*b+c` 收缩为融合乘加.
    pub fp_contract: bool,
    /// #pragma STDC CX_LIMITED_RANGE 状态: ON 为 true.
    /// true 时 complex 除法使用有限范围公式.
    pub cx_limited_range: bool,
}

#[derive(Debug, Clone)]
pub enum Decl {
    /// P1a-1：`VarDecl` 是 `Decl` 的最大变体（704 B），Box 化后 `Decl` 704→224。
    Var(Box<VarDecl>),
    /// P1a-1：`VarDecl` 让位后 `FuncDecl`（696 B）接管，必须与刀 4 同批。
    Func(Box<FuncDecl>),
    StructDef(StructDef),
    UnionDef(StructDef),
    EnumDef(EnumDef),
    Typedef {
        name: Ident,
        ty: Type,
        span: Span,
    },
    GlobalAsm {
        asm_str: String,
        outputs: Vec<Expr>,
        output_names: Vec<Option<String>>,
        output_constraints: Vec<String>,
        inputs: Vec<Expr>,
        input_names: Vec<Option<String>>,
        input_constraints: Vec<String>,
        clobbers: Vec<String>,
        span: Span,
    },
}

#[derive(Debug, Clone)]
pub struct VarDecl {
    pub ty: Type,
    pub name: Ident,
    pub init: Option<Expr>,
    pub span: Span,
    pub is_extern: bool,
    pub is_static: bool,
    // Linux 内核属性
    pub section: Option<String>,
    pub alignment: Option<usize>,
    pub is_weak: bool,
    pub visibility: Option<String>,
    pub is_unused: bool,
    pub register_name: Option<String>, // register asm("rN")
    /// 这个声明的**家**，由 IR 侧的位置表折叠而来（`ssa::regalloc::apply_bindings`
    /// 是唯一写入点）。后端读到它就**照办**，不再自己分配。
    ///
    /// 与上面 `register_name` 的分工不是「两套真源」：`register_name` 是用户写的
    /// **文本名**（与 `section`/`alignment` 同类的声明属性，目标中立），而 `home` 是
    /// **分配结果**（已按通道解释好的号）。两者在 `Codegen` 的入口由同一个解析器
    /// 汇成一张家表（优先级：用户指定 > 自动分配，与今天的 `apply_bindings` 一致）。
    /// 因为 `Location` 是 `Copy`，本字段不打破 `VarDecl: Clone`。
    pub home: Option<crate::location::Location>,
    pub cleanup_fn: Option<String>, // __attribute__((cleanup(fn)))
    pub is_thread_local: bool,      // _Thread_local / __thread
    /// __attribute__((no_sanitize("address"|"undefined"|"thread"|"kernel-address")))
    pub no_sanitize: Vec<String>,
    /// __attribute__((alias("target"))): 变量符号别名
    pub alias_name: Option<String>,
    /// __attribute__((copy("fn"))): 函数符号别名
    pub copy_fn: Option<String>,
    /// __attribute__((retain)): 标记节 SHF_GNU_RETAIN
    pub is_retain: bool,
    /// __attribute__((used)): 防止 gc-sections 移除
    pub is_used_attr: bool,
    /// ISO C 限定符 (const/volatile/restrict) 附着在该变量声明上.
    /// 用于优化 pass 检测 volatile 变量，防止其读写被消除.
    pub quals: QualifierFlags,
    /// 地址空间 (x86 段寄存器: __seg_gs / __seg_fs).
    /// 用于 per-cpu 变量访问: 变量本身位于特定段地址空间.
    pub addr_space: AddrSpace,
    /// __attribute__((tls_model("model")))
    /// TLS 访问模型: "global-dynamic", "local-dynamic",
    /// "initial-exec", "local-exec"
    pub tls_model: Option<String>,
    /// __asm__("label"): GNU asm 标签, 覆盖 ELF 符号名
    pub asm_label: Option<String>,
}

/// C 存储类别 (storage-class specifier).
/// 将分散的 is_static / is_extern / is_thread_local bool 统一为语义明确的枚举.
/// 文件级变量没有显式 static 关键字时也具有静态存储期.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageClass {
    /// 普通局部变量 (auto)
    Auto,
    /// 静态存储期: 文件级 static 或函数内 static
    Static,
    /// extern 声明
    Extern,
    /// register 提示
    Register,
    /// _Thread_local / __thread
    ThreadLocal,
}

impl VarDecl {
    /// 根据声明上下文和 bool 标志计算存储类别.
    /// `is_local`: 是否在函数/块内部声明 (局部上下文).
    pub fn storage_class(&self, is_local: bool) -> StorageClass {
        if self.is_thread_local {
            return StorageClass::ThreadLocal;
        }
        if self.is_extern {
            return StorageClass::Extern;
        }
        if self.is_static {
            return StorageClass::Static;
        }
        if is_local {
            StorageClass::Auto
        } else {
            // 文件级变量即使没有 static 关键字也具有静态存储期
            StorageClass::Static
        }
    }
}

#[derive(Debug, Clone)]
pub struct FuncDecl {
    pub ret_ty: Type,
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Option<Block>,
    pub span: Span,
    pub is_extern: bool,
    pub is_static: bool,
    // Linux 内核属性
    pub section: Option<String>,
    pub alignment: Option<usize>,
    pub is_weak: bool,
    pub visibility: Option<String>,
    pub is_unused: bool,
    pub is_cold: bool,
    pub is_hot: bool,
    pub is_noinline: bool,
    pub is_always_inline: bool,
    /// C `inline` 关键字 (GNU89 语义): 非 static inline 函数发射为 weak 符号
    /// 避免多个编译单元包含同一头文件时产生多重定义
    pub is_inline: bool,
    pub is_variadic: bool,
    // constructor/destructor/alias
    pub is_constructor: bool,
    pub is_destructor: bool,
    pub alias_name: Option<String>,
    // 嵌套函数静态链
    pub is_nested: bool,             // 是否是嵌套函数
    pub upvars: Vec<(String, i64)>,  // 从外层捕获的变量: (name, offset_in_parent_frame)
    pub is_old_style: bool,          // K&R 风格定义
    pub format_kind: Option<String>, // __attribute__((format(printf, ...)))
    pub format_string_idx: Option<u32>,
    pub format_first_arg: Option<u32>,
    /// __attribute__((no_sanitize("address"|"undefined"|"thread"|"kernel-address")))
    pub no_sanitize: Vec<String>,
    /// __attribute__((target_clones("default,avx2,...", "sse4.2,default")))
    /// 收集所有目标版本 (忽略实际变体生成, 仅用于兼容)
    pub target_clones: Vec<String>,
    /// __attribute__((returns_nonnull))
    pub returns_nonnull: bool,
    /// __attribute__((nonnull)) 展开后的零基形参下标。
    pub nonnull_params: Vec<usize>,
    /// __attribute__((constructor(N))) / __attribute__((destructor(N)))
    pub ctor_priority: Option<u16>,
    pub dtor_priority: Option<u16>,
    /// __attribute__((retain)): 标记节 SHF_GNU_RETAIN，gc-sections 保留
    pub is_retain: bool,
    /// __attribute__((used)): 标记 USED，防止 gc-sections 移除
    pub is_used_attr: bool,
    /// __attribute__((flatten)): 所有调用视为 always_inline
    pub is_flatten: bool,
    /// __attribute__((error("msg"))): 调用时发射编译错误
    pub error_msg: Option<String>,
    /// __attribute__((warning("msg"))): 调用时发射编译警告
    pub warning_msg: Option<String>,
    /// __attribute__((deprecated("msg"))): 调用时发射弃用警告
    pub deprecated_msg: Option<String>,
    /// __attribute__((ifunc("resolver"))): 生成 STT_GNU_IFUNC
    pub ifunc_resolver: Option<String>,
    /// __attribute__((asm_output("template"))): GCC15 提案, 指定返回值 asm 输出模板
    pub asm_output_template: Option<String>,
    /// CUDA/HIP: __global__ 函数 (device entry, host 侧可调用)
    pub is_global: bool,
    /// CUDA/HIP: __device__ 函数 (仅 device 侧可见)
    pub is_device: bool,
    /// CUDA/HIP: __host__ 函数 (仅 host 侧可见)
    pub is_host: bool,
    /// __attribute__((naked)): 不生成 prologue/epilogue，函数体完全由内联汇编组成
    pub is_naked: bool,
    /// __attribute__((noreturn)) / C11 _Noreturn: 函数不会正常返回
    /// 编译器应在函数末尾插入 trap 指令（ud2 / brk / 等价指令）防止
    /// 执行流落入后续代码；优化器可利用此信息进行死代码消除。
    pub is_noreturn: bool,
    /// __attribute__((pure)): 函数无副作用, 结果仅依赖参数和/或全局变量
    /// 优化器可消除无副作用的重复调用 (CSE)
    pub is_pure: bool,
    /// __attribute__((const)): 函数结果仅依赖参数, 不读全局内存
    /// 比 pure 更强的约束: 优化器可折叠相同参数的多次调用
    pub is_const_attr: bool,
    /// __attribute__((returns_twice)): 函数可能多次返回 (如 setjmp)
    /// 阻止优化器对调用点做单次返回假设
    pub returns_twice: bool,
    /// __attribute__((no_instrument_function)): 禁止 profiling/fuzzer 插桩
    pub no_instrument: bool,
    /// __attribute__((malloc)): 返回指针不别名已有内存
    pub is_malloc: bool,
    /// __attribute__((malloc (dealloc_fn, argno))): GCC11+ 释放函数提示
    pub malloc_dealloc: Option<String>,
    pub malloc_dealloc_argno: Option<u32>,
    /// __attribute__((alloc_size(N[,M]))): 分配大小参数索引
    pub alloc_size: Option<(u32, Option<u32>)>,
    /// __attribute__((assume_aligned(N))): 返回指针对齐至少 N 字节
    pub assume_aligned: Option<usize>,
    /// __attribute__((warn_unused_result)): 返回值不应被忽略
    pub warn_unused_result: bool,
    /// __attribute__((sentinel)): 可变参函数需 NULL 结尾
    pub is_sentinel: bool,
    /// __attribute__((format_arg(N))): 第 N 个参数是格式字符串
    pub format_arg_idx: Option<u32>,
    /// C23 [[nodiscard]]: 函数返回值不应被忽略
    /// 当该函数的调用结果作为语句被丢弃时, 编译器应发射警告
    pub is_nodiscard: bool,
    /// __asm__("label"): GNU asm 标签, 覆盖 ELF 符号名
    pub asm_label: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub ty: Type,
    pub name: Option<Ident>,
    pub span: Span,
    /// 🔴 `D1027`：这枚形参写下的**函数类型参数表**是空括号 `()`（未原型化）。
    /// C11 6.7.6.3p15：`()` 不规定参数 ⇒ `int bar(int (*)(), …)` 的第一枚形参与
    /// `int (*)(struct s)` 一类**同返回值**的原型函数指针相容（GCC 实测 rc=0；
    /// torture compile/nested-1.c、execute/20001017-2.c/980617-1.c）。
    /// `Type::Func` 的空参数表分不出 `()` 与 `(void)`，扁平枚举没有第三位可带 ⇒
    /// 只能在**形参这一位**把写下的形状记成旗（`parse_params` 归途的
    /// `d896_params_unspecified` 在类型成形那一位仍然在手）；读取面按
    /// 「被调名子 → 枚位」的账（`d1027_decl_unproto`）在实参座放开。
    pub unproto_params: bool,
    /// ISO C 限定符 (const/volatile/restrict) 附着在该参数上
    pub quals: QualifierFlags,
    /// 数组参数退化时丢弃的最外层 VLA 维度表达式。
    /// C11 6.9.1p10: 形参声明中的可变长维度在每次调用入口求值
    /// (副作用生效), 如 `int f(int i, int a[i++])` 的 i++。
    /// 多维时仅最外层被丢弃 (内层维度保留在 Ptr(Array(...)) 中)。
    pub vla_dim: Option<Box<Expr>>,
    /// 形参的「家」：与 [`VarDecl::home`] 同源同含义，只是形参不是 `VarDecl`。
    ///
    /// 为什么需要一个平行字段：解释器类函数（`luaV_execute(lua_State *L, CallInfo *ci)`）
    /// 每步要读的热值往往就是那两个形参，而候选表以 `Function::original_locals` 为「局部」
    /// 真源（`ssa/build.rs` 写明完整集是 `original_locals ∪ params`），只看前者时形参连候选
    /// 都不是，序言只能把入站寄存器存进栈槽、此后每次读都是一次访存。
    ///
    /// 由 `ssa::regalloc::deliver` 在 `DCC_HOME_PARAMS=1` 时写入（第一版只发 callee-saved
    /// POOL 号，与 SysV 入站号 `rdi,rsi,rdx,rcx,r8,r9` 不相交，所以序言里「先存 callee-saved
    /// 再搬形参」不会互相踩）；后端读它把形参直接落在号上，`home_for`/`mov_to_stack` 那套
    /// 现有机制自动跟着走，不需要为形参再造一套寻址。
    pub home: Option<crate::location::Location>,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub items: Vec<BlockItem>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum BlockItem {
    Stmt(Stmt),
    Decl(Decl),
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Stmt {
    Return {
        val: Option<Expr>,
        span: Span,
    },
    Expr {
        e: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_: Box<Stmt>,
        else_: Option<Box<Stmt>>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
        span: Span,
    },
    Do {
        body: Box<Stmt>,
        cond: Expr,
        span: Span,
    },
    For {
        init: Option<Box<Stmt>>,
        /// P1a-1：`Option<Expr>` 无 niche 优化，等于一个完整 `Expr`；本变体 624 B
        /// 的两个 288 B 来源。Box 后 `Stmt` 依赖 `Expr` 的尺寸（P1a-2 后才到 256）。
        cond: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
        body: Box<Stmt>,
        span: Span,
    },
    Block {
        b: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Goto {
        target: Ident,
        span: Span,
    },
    GotoIndirect {
        expr: Box<Expr>,
        span: Span,
    }, // goto *expr
    Label {
        name: Ident,
        stmt: Box<Stmt>,
        span: Span,
    },
    Switch {
        expr: Expr,
        cases: Vec<Case>,
        /// 出现在第一个 `case`/`default` 之前的普通声明/语句（含 goto 标签）。
        /// C 允许 `switch (x) { foo: case 1: ... }`，这些前驱语句必须被真实发射
        /// （标签才能被 `goto foo;` 解析到）。以前 parse_cases 把它们按 token 吞掉，
        /// 导致标签从未发射 ⇒ E1102。
        prelude: Vec<BlockItem>,
        span: Span,
    },
    AsmGoto {
        /// 载荷收进 `Box`（P1b 刀 7）：9 个字段合计 217 B，是 `Stmt` 尺寸的唯一来源。
        data: Box<AsmGotoPayload>,
        span: Span,
    },
    /// C23 `[[fallthrough]]` / GCC `__attribute__((fallthrough))` 语句,
    /// 显式标记 switch case 有意贯穿.
    Fallthrough {
        span: Span,
    },
    /// C++ 零成本异常 (zero-cost EH) 的**受保护调用** (LLVM `invoke` 的等价物)。
    ///
    /// `call` 是一次可能抛出异常的调用 (参数求值与调用序列完全复用普通
    /// `Stmt::Expr(Expr::Call{..})` 的生成); `landing_pad` 是 unwinder 在
    /// 「本调用点抛出并需要交接给当前帧」时**直接跳转**进来的标签; `actions`
    /// 是本调用点在 LSDA call-site 表里的 action 链。
    ///
    /// 为什么必须把「哪一次调用受保护」建模成语句而不是 CFG 的一条边: 表驱动
    /// 展开以 **PC 地址区间** 为键 —— unwinder 只看抛出时的 PC 落在哪个区间,
    /// 因此「区间 = 一条调用指令」就是清理级别的唯一真源。每个调用点有独立的
    /// 区间, 落地垫才能只析构**该点仍然存活**的对象 (少则泄漏, 多则二次析构)。
    Invoke {
        call: Box<Stmt>,
        /// 落地垫标签; `None` = LSDA 里 `landing_pad = 0` 且 `action = 0` 的区间
        /// (受保护但本帧不接管, `_Unwind_Resume` / `__cxa_rethrow` 用)。
        landing_pad: Option<Ident>,
        actions: Vec<EhAction>,
        span: Span,
    },
    /// C++ 零成本异常的**落地垫序言**: `label:` + 把 unwinder 交接的寄存器存入
    /// 两个局部槽。
    ///
    /// x86-64 C++ ABI 规定 personality 返回 `_URC_HANDLER_FOUND` 后, 控制被直接
    /// 交到 landing pad, 此时 `%rax` = 异常对象指针, `%rdx` = type selector
    /// (LSDA 类型表索引, 0 = 纯 cleanup)。这两个值只在落地垫的前几条指令内有效
    /// (后续语句可能覆盖 rax/rdx), 所以后端必须在**标签后的第一条指令**把它们
    /// 溢出到槽位; 之后的分派 (按 selector 比较) / 清理 / `__cxa_begin_catch`
    /// 全是普通 AST 语句。
    EhLandingPad {
        label: Ident,
        object: Box<Expr>,
        selector: Box<Expr>,
        span: Span,
    },
}

/// 受保护调用的 LSDA action 链条目 (按处理顺序排列, 首条即链入口)。
///
/// 与 libstdc++ `__gxx_personality_v0` 读取的 action record 一一对应:
/// 每条记录是 `(sleb128 filter, sleb128 next)`, `next` 是链上下一条记录的
/// **自相对偏移** (从 `next` 字段自身的位置起算, 0 = 链尾); call-site 表里的
/// `action` 是链首记录相对 action 表的 **1-based** 字节偏移 (0 = 无 action)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EhAction {
    /// filter 0: 栈对象析构清理。进入落地垫做完清理后把异常继续交给链上下一条
    /// (因此「先 cleanup 再候选 handler」是析构顺序的唯一真源)。
    Cleanup,
    /// filter > 0: 候选 handler。`type_index` 是本函数 LSDA 类型表 (1-based,
    /// 从表尾向前计数) 的索引; `typeinfo` 是该表项指向的 typeinfo 对象链接名,
    /// `None` = 空表项 (`catch (...)` 无条件捕获任意异常)。
    /// 命中时 personality 把 selector = `type_index` 交给落地垫。
    Catch {
        type_index: u32,
        typeinfo: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Case {
    pub val: Option<Expr>,
    /// GNU `case low ... high:` 的上界（仅当 val 为下界时有效）
    pub range_end: Option<Expr>,
    pub body: Block,
    pub span: Span,
}

/// 浮点字面量的编译期值。
///
/// 变体携带其**源码语义类型**的精确值：`1.0f` → [`FloatConst::F32`]，
/// `1.0` → [`FloatConst::F64`]，`1.0L` → [`FloatConst::LongDouble`]
/// （真 80-bit 位型，直接由十进制文本正确舍入得到，**不经 f64 中转**，
/// 从而消除 `0.1L` 被拓宽成 f64 值的末位精度差异）。
///
/// 消费方必须按变体显式匹配处理；不支持 x87 80-bit 的后端通过
/// [`FloatConst::as_f64`] 显式降级，降级点因此全部可见、可审计。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FloatConst {
    F32(f32),
    F64(f64),
    LongDouble(crate::float80::Bits),
    /// IEEE binary128（`__float128` / `_Float128`）的 16 字节位模式。
    /// 必须按位保存——binary128 的 113 位尾数 f64（53 位）装不下，经 f64 中转
    /// 会丢精度（见 `crate::float128`）。
    Float128([u8; 16]),
}

impl FloatConst {
    /// 以 f64 读取值。F32 先提升；LongDouble 经真 80-bit → f64
    /// 正确舍入（仅供非 x86 后端与常量折叠等显式降级场景使用）。
    /// Float128 经精确拓宽后再舍入到 f64（对“可精确 f64 表示”的子集完全精确）。
    pub fn as_f64(self) -> f64 {
        match self {
            FloatConst::F32(f) => f as f64,
            FloatConst::F64(f) => f,
            FloatConst::LongDouble(ref b) => crate::float80::to_f64(b),
            FloatConst::Float128(ref bits) => crate::float128::to_f64(bits),
        }
    }

    /// 是否为 long double（80-bit）字面量。
    pub fn is_long_double(self) -> bool {
        matches!(self, FloatConst::LongDouble(_))
    }

    /// 是否为 binary128 字面量。
    pub fn is_float128(self) -> bool {
        matches!(self, FloatConst::Float128(_))
    }

    /// 是否为各精度的（正或负）零。
    pub fn is_zero(self) -> bool {
        match self {
            FloatConst::F32(f) => f == 0.0,
            FloatConst::F64(f) => f == 0.0,
            FloatConst::LongDouble(ref b) => crate::float80::is_zero(b),
            FloatConst::Float128(ref b) => b[15] & 0x7f == 0 && b[..15].iter().all(|&x| x == 0),
        }
    }

    /// 符号翻转（保留各变体自身精度；用于一元 `-` 作用于字面量）。
    pub fn negate(self) -> FloatConst {
        match self {
            FloatConst::F32(f) => FloatConst::F32(-f),
            FloatConst::F64(f) => FloatConst::F64(-f),
            FloatConst::LongDouble(b) => FloatConst::LongDouble(crate::float80::negate(b)),
            FloatConst::Float128(mut bits) => {
                // 仅翻转最高符号位（位 127）。位数组是小端内存镜像，
                // 故符号位在 bits[15] 的最高位。
                bits[15] ^= 0x80;
                FloatConst::Float128(bits)
            },
        }
    }

    /// 指定浮点类型的正零常量。所有“分量缺失 / 纯虚数实部”等场景统一
    /// 经此构造，杜绝随手写 `F64(0.0)` 把 LongDouble 分量静默降级。
    pub fn zero(ty: &Type) -> FloatConst {
        match ty {
            Type::Float => FloatConst::F32(0.0),
            Type::LongDouble => FloatConst::LongDouble(crate::float80::from_f64(0.0)),
            Type::Float128 => FloatConst::Float128([0u8; 16]),
            _ => FloatConst::F64(0.0),
        }
    }

    /// 整型常量 → 指定目标浮点类型，全程精确 RNE。
    ///
    /// 旧路径是 `F64(i as f64)` / `from_f64(i as f64)`：对 `|i| >= 2^53`
    /// 整数会先丢精度再“拓宽”。统一走 float80 的整数转换入口；
    /// LongDouble 对 `|i| < 2^64` 完全精确。
    pub fn from_int(ty: &Type, i: i128) -> FloatConst {
        match ty {
            Type::Float => FloatConst::F32(crate::float80::i128_to_f32(i)),
            Type::LongDouble => FloatConst::LongDouble(crate::float80::from_i128(i)),
            Type::Float128 => FloatConst::Float128(crate::float128::from_int(i)),
            _ => FloatConst::F64(crate::float80::i128_to_f64(i)),
        }
    }

    /// 把常量转换到目标浮点类型（IEEE 舍入）。
    ///
    /// 跨精度转换必须**显式**做：binary128（113 位尾数）与 x87 80-bit
    /// （64 位）的对象表示完全不同，把 binary128 的 16 字节位型直接写进
    /// `long double` 槽会被读侧当 80-bit 解析成垃圾（`long double g = 1.0q;`
    /// 曾因此读回 0.0）。NaN 跨类型转换按 IEEE 规则 quieting（信令 NaN 变
    /// 安静 NaN）；**同类型**转换不走这里，故信令语义得以保留。
    pub fn coerce_to(self, ty: &Type) -> FloatConst {
        match ty {
            Type::Float => FloatConst::F32(match self {
                FloatConst::F32(f) => f,
                FloatConst::F64(f) => f as f32,
                FloatConst::LongDouble(b) => crate::float80::to_f64(&b) as f32,
                FloatConst::Float128(b) => crate::float128::to_f32(&b),
            }),
            Type::Double => FloatConst::F64(match self {
                FloatConst::F32(f) => f as f64,
                FloatConst::F64(f) => f,
                FloatConst::LongDouble(b) => crate::float80::to_f64(&b),
                FloatConst::Float128(b) => crate::float128::to_f64(&b),
            }),
            Type::LongDouble => FloatConst::LongDouble(match self {
                FloatConst::F32(f) => crate::float80::from_f64(f as f64),
                FloatConst::F64(f) => crate::float80::from_f64(f),
                FloatConst::LongDouble(b) => b,
                FloatConst::Float128(b) => crate::float128::to_f80(&b),
            }),
            Type::Float128 => FloatConst::Float128(match self {
                FloatConst::F32(f) => crate::float128::from_f64(f as f64),
                FloatConst::F64(f) => crate::float128::from_f64(f),
                FloatConst::LongDouble(b) => crate::float128::from_f80(&b),
                FloatConst::Float128(b) => b,
            }),
            _ => self,
        }
    }
}

/// `Expr::AsmExpr` 的载荷（P1a-2 刀 1）。
///
/// 提出来是为了让 `Expr` 枚举里只剩一个 `Box` 指针；字段语义与原来完全一致，
/// 访问点从 `asm_str` 改为 `data.asm_str`。
#[derive(Debug, Clone)]
pub struct AsmPayload {
    pub asm_str: String,
    pub outputs: Vec<Expr>,
    pub output_names: Vec<Option<String>>,
    pub output_constraints: Vec<String>,
    pub inputs: Vec<Expr>,
    pub input_names: Vec<Option<String>>,
    pub input_constraints: Vec<String>,
    pub clobbers: Vec<String>,
    /// asm volatile: 阻止优化器删除/移动该 asm 语句
    pub volatile: bool,
}

/// `Stmt::AsmGoto` 的载荷（P1b 刀 7）。
///
/// 与 [`AsmPayload`] 相比多一个 `goto_labels`：操作数语义与 `asm` 表达式完全一致
/// （同一套模板 / 约束 / 操作数编号），区别只在末尾多出跳转标签表。
#[derive(Debug, Clone)]
pub struct AsmGotoPayload {
    pub asm_str: String,
    pub outputs: Vec<Expr>,
    pub output_names: Vec<Option<String>>,
    pub output_constraints: Vec<String>,
    pub inputs: Vec<Expr>,
    pub input_names: Vec<Option<String>>,
    pub input_constraints: Vec<String>,
    pub clobbers: Vec<String>,
    pub goto_labels: Vec<Ident>,
    /// asm goto is always volatile (GCC semantics)
    pub volatile: bool,
}

/// `Expr::Offsetof` 的载荷（P1a-2 刀 2）。
#[derive(Debug, Clone)]
pub struct OffsetofPayload {
    pub member: String,
    /// 数组下标表达式 (按出现顺序), 用于运行时偏移计算
    pub indices: Vec<Box<Expr>>,
    pub result_ty: Type,
}

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum Expr {
    Int {
        v: i128,
        span: Span,
        ty: Type,
    },
    Float {
        c: FloatConst,
        span: Span,
        ty: Type,
    },
    /// _Complex 字面量: 4.0i / 3j / 1.0iF (实部 + 虚部; ty = _Complex T)
    ComplexLit {
        real: FloatConst,
        imag: FloatConst,
        span: Span,
        ty: Type,
    },
    /// 整型 _Complex 字面量: 3j / 1i (实部 + 虚部，精确 i128，不经浮点)
    ///
    /// 与 [`Expr::ComplexLit`] 分开：浮点域的 `FloatConst` 无法在
    /// `|i| >= 2^53` 时精确承载整数，旧路径 `F64(v as f64)` 会先丢
    /// 精度再由 codegen 转回整数。
    ComplexIntLit {
        real: i128,
        imag: i128,
        span: Span,
        ty: Type,
    },
    /// __real__ expr: 取 _Complex 表达式实部 (对标量返回自身)
    Real {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    /// __imag__ expr: 取 _Complex 表达式虚部 (对标量返回 0)
    Imag {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    String {
        data: Vec<u8>,
        span: Span,
        ty: Type,
    },
    Char {
        v: i128,
        span: Span,
        ty: Type,
    },
    Ident {
        name: Ident,
        span: Span,
        ty: Type,
    },
    Binop {
        op: BinOp,
        l: Box<Expr>,
        r: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Unary {
        op: UnOp,
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
        ty: Type,
    },
    Assign {
        op: BinOp,
        l: Box<Expr>,
        r: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Cond {
        cond: Box<Expr>,
        then_: Box<Expr>,
        else_: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Cast {
        ty: Type,
        e: Box<Expr>,
        span: Span,
    },
    SizeofTy {
        ty: Type,
        span: Span,
    },
    SizeofExpr {
        e: Box<Expr>,
        span: Span,
    },
    Index {
        arr: Box<Expr>,
        idx: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Member {
        expr: Box<Expr>,
        field: Ident,
        span: Span,
        ty: Type,
        is_arrow: bool,
    },
    AddrOf {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    Deref {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    PostInc {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    PostDec {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    PreInc {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    PreDec {
        e: Box<Expr>,
        span: Span,
        ty: Type,
    },
    CompoundLit {
        ty: Type,
        inits: Vec<InitItem>,
        span: Span,
    },
    /// 初始化列表: {1, 2, 3} 或 {.x = 1, .y = 2}
    InitList {
        inits: Vec<InitItem>,
        span: Span,
        ty: Type,
    },
    /// _Alignof(type)
    AlignofTy {
        ty: Type,
        span: Span,
    },
    /// _Alignof(expr)
    AlignofExpr {
        e: Box<Expr>,
        span: Span,
    },
    /// 语句表达式 ({...})
    StmtExpr {
        block: Box<Block>,
        span: Span,
        ty: Type,
    },
    /// 逗号运算符: (lhs, rhs) → 求值 lhs 丢弃, 返回 rhs
    Comma {
        l: Box<Expr>,
        r: Box<Expr>,
        span: Span,
        ty: Type,
    },
    /// 内联汇编 __asm__: 字符串列表, 结果类型
    AsmExpr {
        /// 大载荷收进 `Box`（P1a-2 刀 1）：其余 11 个字段合计 240 B，是 `Expr` 尺寸的唯一来源。
        data: Box<AsmPayload>,
        span: Span,
        ty: Type,
    },
    /// &&label: label 地址 (GNU 扩展)
    LabelAddr {
        label: Ident,
        span: Span,
        ty: Type,
    },
    /// __builtin_va_arg(ap, type): 可变参数读取
    VaArg {
        ap: Box<Expr>,
        ty: Type,
        span: Span,
    },
    /// __builtin_va_arg_pack(): 将当前函数所有变参原样转发给被调方
    VaArgPack {
        span: Span,
        ty: Type,
    },
    /// __builtin_offsetof(type, member)
    Offsetof {
        ty: Type,
        /// 载荷收进 `Box`（P1a-2 刀 2）：`member`(24)+`indices`(24)+`result_ty` 合计 80 B。
        data: Box<OffsetofPayload>,
        span: Span,
    },
}

/// 初始化项: 普通值 或 指定初始化器
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum InitItem {
    /// 普通初始化值
    Expr(Expr),
    /// 指定初始化器: .field = expr 或 [idx] = expr
    /// P1a-1：`Designator::Range(Expr, Expr)` 576 B 是 `InitItem` 864 B 的来源。
    Designated {
        designator: Box<Designator>,
        value: Expr,
    },
}

/// 填满一个该类型的对象需要多少个**标量**初始值 (C11 6.7.9 brace elision 的
/// 「每个元素吞多少标量」口径)。
///
/// 为什么需要: `struct S b[][1] = {3,0,3,4,...}` 里最外层元素类型是
/// `struct S[1]` (一个结构体的数组), 按 C11 6.7.9p14 花括号省略规则, 扁平
/// 标量要继续往**里层结构体**灌, 每 4 个标量填满一个元素 —— 不是 1 个标量
/// 就换行 (pr80622: 那样会把 68 个标量铺成 68 行, 每行只写首字段)。
/// 匿名位域不可初始化, 不计入; 联合只占 1 个标量槽。
pub fn init_scalar_capacity(ty: &Type) -> usize {
    match ty {
        Type::Array(elem, ArraySize::Const(n)) => (*n) * init_scalar_capacity(&elem.base),
        // VLA / 未知维度: 保守按 1 (调用方遇到 0/1 都不做分组)
        Type::Array(_, _) => 1,
        Type::Struct(_, fields, _, _, _) => fields
            .iter()
            .filter(|f| !(f.name.is_empty() && f.bit_width.is_some()))
            .map(|f| init_scalar_capacity(&f.ty))
            .sum::<usize>()
            .max(1),
        Type::Union(_, _, _, _, _) => 1,
        _ => 1,
    }
}

/// 由初始化列表推断最外层数组维度 (C11 6.7.9p22): 按「光标」模型数元素个数 ——
/// 花括号/字符串/指定项各自完结一个元素, 扁平标量按 `init_scalar_capacity`
/// 个一组填满一个元素。
///
/// 例: `struct S b[][1] = {68 个标量}` (每元素 4 标量) → 17;
/// `int a[][2] = {{1,2}, 3}` → 2 (前者 1 个元素, 后者开启新元素)。
pub fn count_init_elements(elem_ty: &Type, inits: &[InitItem]) -> usize {
    let sub = init_scalar_capacity(elem_ty);
    if sub <= 1 {
        // 元素是标量 (或容量未知): 一项一个元素
        // **但指定下标 [N] 项例外**: 它把光标推到 N+1, 长度至少 N+1
        // (C11 6.7.9p22 的「最大下标 + 1」口径)。`[(' ')-32] = 1`
        // 这类稀疏表 (内核 lib/vsprintf.c 的 spec_flag_array) 若按
        // 项数算长度, 后续越界元素全部读 0。
        let mut count = 0usize;
        for item in inits {
            if let InitItem::Designated { designator, .. } = item {
                if let Some(next) = designator_outer_next_index(designator) {
                    count = count.max(next);
                    continue;
                }
            }
            count += 1;
        }
        return count;
    }
    let mut count = 0usize;
    let mut cursor = 0usize; // 当前元素内已吞的标量数
                             // 字符串字面量只有在**整个元素就是字符数组**时才是自完结项 (一行一个);
                             // 否则它只填字符数组字段那一个叶槽, 按 1 个标量计 (与
                             // group_for_brace_elision 的分组口径一致)。
    let elem_is_char_array = match elem_ty {
        Type::Array(inner, _) => {
            matches!(inner.base, Type::Char | Type::SChar | Type::UChar | Type::Char8)
        },
        _ => false,
    };
    for item in inits {
        // 指定下标 [N] / [F ... L]: 光标先跳到该下标, 该元素计为一个。
        if let InitItem::Designated { designator, .. } = item {
            if let Some(next) = designator_outer_next_index(designator) {
                if cursor > 0 {
                    count += 1;
                    cursor = 0;
                }
                count = count.max(next);
                continue;
            }
        }
        // 自完结项: 显式花括号 / 指定初始化器 / (字符数组元素的) 字符串
        let self_contained = match item {
            InitItem::Designated { .. } => true,
            InitItem::Expr(Expr::String { .. }) if elem_is_char_array => true,
            InitItem::Expr(e) => matches!(e, Expr::InitList { .. } | Expr::CompoundLit { .. }),
        };
        if self_contained {
            if cursor > 0 {
                // 之前攒的扁平标量先完结一个元素
                count += 1;
                cursor = 0;
            }
            count += 1;
        } else {
            cursor += 1;
            if cursor >= sub {
                count += 1;
                cursor = 0;
            }
        }
    }
    if cursor > 0 {
        count += 1;
    }
    count
}

/// 指定符驱动的「外层下标下一个位置」: `[N]` → `N+1`, `[F ... L]` → `L+1`。
/// 只认**最外层**的首个 designator: `.field` (结构体成员) 不影响所在数组的长度,
/// `Chain([Index(n), .field])` 的 `n` 仍然算外层下标。
/// 常量表达式求值失败时返回 None (调用方退回「一项一个元素」口径)。
fn designator_outer_next_index(d: &Designator) -> Option<usize> {
    let bump = |e: &Expr| -> Option<usize> {
        let v = crate::const_eval::eval(e).ok()?;
        usize::try_from(v).ok().map(|n| n + 1)
    };
    match d {
        Designator::Index(e) => bump(e),
        Designator::Range(_, last) => bump(last),
        Designator::Chain(items) => match items.first() {
            Some(Designator::Index(e)) => bump(e),
            Some(Designator::Range(_, last)) => bump(last),
            _ => None,
        },
        Designator::Field(_) => None,
    }
}

/// 由初始化器补齐不完整数组维度（C11 6.7.9p22）。推导规则只有这一处：
/// 数组分支与括号声明符分支都必须走它，否则「谁的维度被补」取决于声明符长什么样。
///
/// 为什么需要单独成函数：这条推导原本内嵌在「数组声明符」分支里，而**经括号声明符**
/// 构造出来的数组走的是函数指针/指针分支，从来没人替它推导，维度就停在
/// `ArraySize::Const(0)`：对象尺寸算成 0，`sizeof(t)/sizeof(t[0])` 也得 0。SQLite 的
/// `static int (*const sqlite3BuiltinExtensions[])(sqlite3*) = {…}` 正是这个形状，
/// 长度为 0 意味着内置扩展一个都不注册，dcc 产物里 `sqlite_dbpage` 一类虚表不存在。
pub fn deduce_incomplete_array_dim(ty: Type, init: Option<&Expr>) -> Type {
    let Some(init) = init else { return ty };
    // C11 6.7.9p14：字符数组可以由字符串字面量初始化，而且**字面量可以带一层花括号**
    // （`static char s[] = { "ab" };`）。花括号版在 AST 里是 `InitList[String]`，如果
    // 按「一项一个元素」数，数组会被定成 1 字节：初始化器实际写 `len+1` 字节，把后面
    // 静态变量踩掉，`sizeof(s)` 也退化成 1。内核 `fs/coredump.c` 的
    // `static char core_modes[] = { "file\npipe" "\nsocket" };` 正是这个形状，
    // `sizeof(core_modes) - 1` 变成 0，sysctl 注册时报 `core_modes No maxlen`。
    // 宽字符串（`wchar_t` = int）同一规则，按元素宽度折算个数。
    if let (Type::Array(elem, ArraySize::Const(0)), Expr::InitList { inits, .. }) = (&ty, init) {
        if let [InitItem::Expr(Expr::String { data, .. })] = inits.as_slice() {
            if is_char_array_element(&elem.base) {
                let elem_sz = elem.size().max(1);
                let num_elems = data.len().div_ceil(elem_sz);
                return Type::Array(elem.clone(), ArraySize::Const(num_elems));
            }
        }
    }
    match (&ty, init) {
        (Type::Array(elem, ArraySize::Const(0)), Expr::InitList { inits, .. }) => {
            // 元素类型是聚合体时按 brace elision 数元素：扁平标量每
            // `init_scalar_capacity` 个填满一个元素（pr80622）。
            let count = count_init_elements(&elem.base, inits);
            Type::Array(elem.clone(), ArraySize::Const(count))
        },
        (Type::Array(elem, ArraySize::Const(0)), Expr::String { data, .. }) => {
            // 宽字符串 L"…" 的 data 是原始字节 (4 bytes/wchar_t)，数组大小应是元素个数。
            let elem_sz = elem.size().max(1);
            let num_elems = if elem_sz > 1 {
                data.len().div_ceil(elem_sz)
            } else {
                data.len()
            };
            Type::Array(elem.clone(), ArraySize::Const(num_elems))
        },
        _ => ty,
    }
}

/// 字符串字面量可以初始化「字符类型」的数组：`char` 家族与宽字符（`wchar_t` 在
/// Linux x86-64 上是 `int`，C11 6.7.9p15 也允许 `char16_t`/`char32_t`）。
/// 指针数组（`char *a[] = { "x" }`）不走这条规则，仍按「一项一个元素」数。
fn is_char_array_element(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
    )
}

/// sanitizer（ASan / KASAN）插桩会把 lvalue 包成 `Comma{ check, 真 lvalue }`：先跑
/// shadow 检查调用，再对里面的 lvalue 走 store。发射点在 `Expr::Assign` 臂开头就是逐层
/// 剥开再分派的。**任何按形状判断 lvalue 的代码都必须先过这一道**，否则同一个 LHS 在
/// 两边算出不同答案：帧规划期漏算一个晚分配槽就是 `E1133`（实测 `-fsanitize=address`
/// 编 SQLite 的 `sqlite3ExprListDup` / `sqlite3SrcListDup` 编不外）。
pub fn peel_instrumented_lvalue(e: &Expr) -> &Expr {
    let mut cur = e;
    while let Expr::Comma { r, .. } = cur {
        cur = r;
    }
    cur
}

/// 指定符
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Designator {
    /// .field
    Field(Ident),
    /// [index]
    Index(Expr),
    /// GNU 数组范围指定符: [first ... last] (GCC 扩展,
    /// 范围内所有元素赋同一值). Linux kernel nodemask_t 初始化使用.
    Range(Expr, Expr),
    /// 链式指定符 .a.b.c 或 [0].field[1]
    /// (ISO C99 6.7.8/19: 多个 designator 按顺序应用以定位子对象).
    /// Linux kernel `_ddebug` 初始化使用 `.key.dd_key_true = ...` (进入
    /// union 的具名字段再取 union 成员).
    Chain(Vec<Designator>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    Ne,
    AndAnd,
    OrOr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    Plus,
}

// 类型系统
// 数组大小: 编译期常量 或 运行时表达式 (VLA)
#[derive(Debug, Clone)]
pub enum ArraySize {
    Const(usize),
    Var(Box<Expr>), // 运行时表达式 (VLA)
}

impl PartialEq for ArraySize {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ArraySize::Const(a), ArraySize::Const(b)) => a == b,
            _ => false, // Var 不参与相等比较
        }
    }
}
impl Eq for ArraySize {}

/// C 类型限定符位标志 (const / volatile / restrict / _Atomic).
///
/// 仿照 Clang Qualifiers 模式: 一组无符号位标志, 通过按位或组合.
/// 由于 dcc 不引入 bitflags 外部依赖, 这里手写一组位运算 helper.
///
/// 编码 (u8):
///   bit 0 (Q_CONST)    = 0x01  const
///   bit 1 (Q_VOLATILE) = 0x02  volatile
///   bit 2 (Q_RESTRICT) = 0x04  restrict
///   bit 3 (Q_ATOMIC)   = 0x08  _Atomic (顶层; _Atomic(T) 走 Atomic 变体)
///   bit 4 (Q_NODEREF)  = 0x10  GCC __attribute__((nodederef)) 内部使用
///
/// Address-space 限定符 (__seg_gs / __seg_fs 等) 不进入此位标志,
/// 因为它们的取值空间大于 1 bit, 走 qualifier 解析阶段的独立字段.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct QualifierFlags(pub u8);
impl QualifierFlags {
    pub const NONE: Self = Self(0);
    pub const CONST: Self = Self(0x01);
    pub const VOLATILE: Self = Self(0x02);
    pub const RESTRICT: Self = Self(0x04);
    pub const ATOMIC: Self = Self(0x08);
    pub const NODEREF: Self = Self(0x10);

    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn is_const(self) -> bool {
        (self.0 & Self::CONST.0) != 0
    }

    #[inline]
    pub const fn is_volatile(self) -> bool {
        (self.0 & Self::VOLATILE.0) != 0
    }

    #[inline]
    pub const fn is_restrict(self) -> bool {
        (self.0 & Self::RESTRICT.0) != 0
    }

    #[inline]
    pub const fn is_atomic(self) -> bool {
        (self.0 & Self::ATOMIC.0) != 0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// 任意非 const 限定符 (volatile / restrict / atomic / nodederef).
    /// 用于 codegen 判断"是否需要把存储视为有副作用 (volatile) /
    /// 别名优化禁用 (restrict)".
    #[inline]
    pub const fn has_non_const(self) -> bool {
        (self.0 & !Self::CONST.0) != 0
    }

    /// 把所有非标准 C 限定符 (atomic / nodederef) 剔除,
    /// 保留 ISO C 11.2.6 规定的 const / volatile / restrict 三件套.
    /// BTF/DWARF 输出时使用标准化形式.
    #[inline]
    pub const fn iso_c(self) -> Self {
        Self(self.0 & (Self::CONST.0 | Self::VOLATILE.0 | Self::RESTRICT.0))
    }
}

impl std::ops::BitOr for QualifierFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for QualifierFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAnd for QualifierFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl std::fmt::Display for QualifierFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return Ok(());
        }
        if self.is_const() {
            write!(f, "const ")?;
        }
        if self.is_volatile() {
            write!(f, "volatile ")?;
        }
        if self.is_restrict() {
            write!(f, "restrict ")?;
        }
        if self.is_atomic() {
            write!(f, "_Atomic ")?;
        }
        if (self.0 & Self::NODEREF.0) != 0 {
            write!(f, "__nodederef__ ")?;
        }
        Ok(())
    }
}

/// QualType: Clang 风格的"带限定符类型"包装.
///
/// `base` 是原来的扁平 `Type` 枚举 (内部表示不变), `quals` 是该类型
/// 上附着的限定符 (const / volatile / restrict). 仿照 Clang `QualType`:
/// 只在 AST 节点边界 / 公共 API 上包装; 后端匹配仍对 `&qt.base` 进行,
/// 限定符在 codegen / BTF / DWARF 阶段按需读取.
///
/// 通过 `From<Type>` 隐式转换, 现有 `Type` 表达式可以零成本升级到
/// `QualType` (quals = QualifierFlags::NONE); 通过 `qt.base` 取回底层
/// `Type`. 旧的 `is_ptr()` / `is_int()` / `is_arith()` / `size()` /
/// `align()` / Display 等查询接口在 `QualType` 上转发, 业务代码无需
/// 关心当前拿到的是 `Type` 还是 `QualType`.
///
/// 优势:
///   * 限定符完整传播 — `const int *` 表现为 `Ptr(Box<QualType { base: Int, quals: const }>)`,
///     多级指针限定符自然落点.
///   * BTF 可输出限定符节点 (BTF_KIND_CONST/VOLATILE/RESTRICT), 调试信息
///     / vmlinux BTF 校验完整.
///   * 字段级 / 形参级 / 返回值级 const 正确传递, alias 分析可利用.
///
/// 设计选择 (2026-08-26):
///   * `Type` 枚举的内部 Box<Type> 在 Ptr/Array/Func 等变体中后续会
///     改为 Box<QualType>, 以便多级限定符传播; `Type` 本身的"内部结构"
///     (变体 / 字段) 不变.
///   * 不引入外部 `bitflags` 依赖, QualifierFlags 用手写 u8 wrapper 实现.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualType {
    /// 底层类型 (扁平枚举)
    pub base: Type,
    /// 限定符位标志
    pub quals: QualifierFlags,
    /// 地址空间 (x86 段寄存器: __seg_gs / __seg_fs)
    pub addr_space: AddrSpace,
}

impl QualType {
    /// 构造一个无限定符的 QualType (从 Type 直接包装)
    #[inline]
    pub fn new(base: Type) -> Self {
        Self {
            base,
            quals: QualifierFlags::NONE,
            addr_space: AddrSpace::None,
        }
    }

    /// 构造带限定符的 QualType
    #[inline]
    pub fn with_quals(base: Type, quals: QualifierFlags) -> Self {
        Self {
            base,
            quals,
            addr_space: AddrSpace::None,
        }
    }

    /// 构造带地址空间的 QualType
    #[inline]
    pub fn with_addr_space(base: Type, addr_space: AddrSpace) -> Self {
        Self {
            base,
            quals: QualifierFlags::NONE,
            addr_space,
        }
    }

    /// 设置地址空间, 返回新的 QualType
    #[inline]
    pub fn with_addr_space_set(mut self, addr_space: AddrSpace) -> Self {
        self.addr_space = addr_space;
        self
    }

    /// 替换底层类型, 保留限定符和地址空间
    #[inline]
    pub fn with_base(mut self, base: Type) -> Self {
        self.base = base;
        self
    }

    /// 替换限定符, 保留底层类型和地址空间
    #[inline]
    pub fn with_quals_set(mut self, quals: QualifierFlags) -> Self {
        self.quals = quals;
        self
    }

    /// 添加限定符 (按位或)
    #[inline]
    pub fn add_quals(mut self, q: QualifierFlags) -> Self {
        self.quals |= q;
        self
    }

    /// 是否无限定符且无地址空间
    #[inline]
    pub fn is_unqualified(&self) -> bool {
        self.quals.is_empty() && !self.addr_space.is_segment()
    }

    /// 是否带地址空间 (段寄存器限定)
    #[inline]
    pub fn has_addr_space(&self) -> bool {
        self.addr_space.is_segment()
    }

    /// 是否带 const
    #[inline]
    pub fn is_const(&self) -> bool {
        self.quals.is_const()
    }

    /// 是否带 volatile
    #[inline]
    pub fn is_volatile(&self) -> bool {
        self.quals.is_volatile()
    }

    /// 是否带 restrict
    #[inline]
    pub fn is_restrict(&self) -> bool {
        self.quals.is_restrict()
    }

    /// 底层类型是否指针 (限定符不参与)
    #[inline]
    pub fn is_ptr(&self) -> bool {
        self.base.is_ptr()
    }

    /// 底层类型是否整数 (限定符不参与)
    #[inline]
    pub fn is_int(&self) -> bool {
        self.base.is_int()
    }

    /// 底层类型是否算术 (限定符不参与)
    #[inline]
    pub fn is_arith(&self) -> bool {
        self.base.is_arith()
    }

    /// 底层类型大小 (限定符不改变存储大小)
    #[inline]
    pub fn size(&self) -> usize {
        self.base.size()
    }

    /// 底层类型对齐 (限定符不改变对齐)
    #[inline]
    pub fn align(&self) -> usize {
        self.base.align()
    }
}

impl Default for QualType {
    #[inline]
    fn default() -> Self {
        Self::new(Type::Int)
    }
}

impl From<Type> for QualType {
    #[inline]
    fn from(base: Type) -> Self {
        Self::new(base)
    }
}

impl From<&Type> for QualType {
    #[inline]
    fn from(base: &Type) -> Self {
        Self::new(base.clone())
    }
}

/// x86 段寄存器地址空间标识.
///
/// GCC 扩展 `__seg_gs` / `__seg_fs` 等限定符把指针关联到特定段寄存器.
/// Linux 内核用此实现 per-cpu 变量访问: `int __seg_gs *p` 解引用时
/// 生成 `mov (%gs:rax), eax` 而非普通 `mov (%rax), eax`.
///
/// dcc 当前仅实现 x86_64 的 GS/FS 段 (内核 per-cpu 访问所需).
/// 其他段 (CS/DS/ES/SS) 解析器接受但降级为 Generic (不生成段前缀).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AddrSpace {
    /// 默认地址空间 (无段前缀)
    #[default]
    None,
    /// x86_64 %gs 段前缀 (Linux 内核 per-cpu 基址)
    GS,
    /// x86_64 %fs 段前缀 (TLS 基址)
    FS,
    /// 其他段 (CS/DS/ES/SS) — 解析接受但不生成段前缀
    Generic,
}

impl AddrSpace {
    /// 从标识符文本解析地址空间
    pub fn from_ident(text: &str) -> Self {
        match text {
            "__seg_gs" => AddrSpace::GS,
            "__seg_fs" => AddrSpace::FS,
            "__seg_cs" | "__seg_ds" | "__seg_es" | "__seg_ss" => AddrSpace::Generic,
            _ => AddrSpace::None,
        }
    }

    /// 是否为有效段 (非 None)
    #[inline]
    pub fn is_segment(self) -> bool {
        !matches!(self, AddrSpace::None)
    }

    /// x86_64 段前缀字节 (GS=0x65, FS=0x64)
    pub fn prefix_byte(self) -> Option<u8> {
        match self {
            AddrSpace::GS => Some(0x65),
            AddrSpace::FS => Some(0x64),
            _ => None,
        }
    }
}
