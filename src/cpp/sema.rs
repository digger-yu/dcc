//! C++ 语义分析层 (Sema)
//!
//! 职责:
//! - 作用域 (scope) 管理: namespace / class / function / block
//! - 符号表 (symbol table): class / field / method / function / variable / typedef
//! - 名字查找 (name lookup): 作用域链、重载集、injected-class-name
//! - 类型检查: 函数调用、隐式转换、重载决议
//! - 访问控制: public / protected / private
//! - 生成 HIR: 把 parser AST 转化为语义化 HIR
//!
//! 当前阶段: 骨架 + 基础声明绑定。
//! 不输出 C 文本，所有输出走 HIR → lower_ir → typed IR。

use std::collections::{HashMap, HashSet};

use crate::cpp::{
    adl,
    hir::{
        BinaryOp, CastKind, CtorVariant, DtorVariant, HirBody, HirBodyId, HirCallee,
        HirCatchHandler, HirExpr, HirExprId, HirExprKind, HirFunction, HirId, HirStmt, HirStmtId,
        HirStmtKind, HirTopLevelDecl, HirTranslationUnit, UnaryOp,
    },
    mangle::{CvBits, MangleType},
    parser::*,
};

// === ID 类型 ===

/// typedef / using 别名链的展开深度上限。
///
/// 合法代码的别名链 (`typedef integral_constant<bool,true> true_type;` →
/// `typedef true_type my_flag;`) 只有几层; 这个上限纯粹是防御自引用别名成环,
/// 到限后按「展开不出」处理, 不把编译器带进递归。
const MAX_ALIAS_EXPANSION: u32 = 8;

/// 符号 ID（Symbol Table 索引）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SymbolId(pub usize);

/// 作用域 ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScopeId(pub usize);

/// 类 ID（Class Table 索引，同时也是 SymbolId 的别名）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ClassId(pub usize);

impl ClassId {
    pub fn as_symbol(self) -> SymbolId {
        SymbolId(self.0)
    }
}

impl From<SymbolId> for ClassId {
    fn from(s: SymbolId) -> Self {
        ClassId(s.0)
    }
}

// === 访问控制 ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    Public,
    Protected,
    #[default]
    Private,
}

// === 符号种类 ===

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CxxSymbolKind {
    Namespace,
    Class,
    Field,
    Method,
    Constructor,
    Destructor,
    Function,
    Variable,
    TypeAlias,
    Template,
    Concept,
    Enum,
    EnumConstant,
}

/// 符号的**链接性** ([basic.link]) —— 回答「这个名字以什么方式出现在链接视图里」。
///
/// 为什么必须是符号上的一等属性, 而不是发射端再从名字/前缀反推:
///   * 链接性是**语言规则**的结果 ([basic.link]/3、/6, [dcl.fct.spec]/4,
///     [class.member.functions]/1, [temp.inst]/1), 与「符号叫什么」正交。
///     `compute_linkage_name` 是**命名**真源, 它无法区分 `static inline f()`
///     (内部链接) 与 `inline f()` (模糊链接) —— 两者名字都一样拼。
///   * 反推的代价已经实测过: C++ 原生后端过去在 `native.rs` 里把 `is_static` /
///     `is_inline` 写死成 `false`, 于是头文件里的 `static inline` 在每个 TU 都
///     发一份强 `T` 符号, 两个 TU 相加即 `multiple definition` (libcpp 的 13 只
///     dcc 产物里 66 个符号如此, `ld -r obj/*.o` 直接失败)。
///   * 三个值与 ELF `st_bind` 是**一对一**的, 因此发射端不需要任何额外判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CxxLinkage {
    /// 外部链接、本 TU 唯一强定义 => `STB_GLOBAL` (`T`)。
    #[default]
    External,
    /// 模糊链接 (vague linkage) => `STB_WEAK` (`W`)。
    ///
    /// 来源: 显式 `inline` (含 `constexpr`/`consteval` 函数的隐式 inline,
    /// [dcl.fct.spec]/4)、**类体内**写出的成员/构造/析构/运算符定义
    /// ([class.member.functions]/1 的隐式 inline)、模板实例化 ([temp.inst]/1)。
    /// 语义是「允许多 TU 各发一份**相同**的定义, 链接器任选其一」。
    Vague,
    /// 内部链接 => `STB_LOCAL` (`t`)。
    ///
    /// 来源: namespace 作用域的 `static`、匿名命名空间内的名字
    /// ([basic.link]/3、/5)。它**绝不能**成为跨 TU 的链接目标: 把两个 TU 各自
    /// 的同名 internal 实体当成同一个, 就等于把 A 的调用接到 B 的实现上
    /// (静默错值, 比链接失败更坏)。因此「全都改成 weak」不是本问题的解。
    Internal,
}

impl CxxLinkage {
    /// 合并同一实体的多处声明 ([basic.link]/6 的「任一声明为 static 则整个名字
    /// 内部链接」+ [dcl.fct.spec]/4 的「任一声明为 inline 则该函数是 inline」)。
    ///
    /// 偏序 `Internal > Vague > External`: 声明与定义谁先谁后都不影响结果,
    /// 合并因此满足交换律/结合律/幂等, 与 sema 里「先声明后定义」「先定义后声明」
    /// 两种登记顺序给出同一个符号 (见 `build_function` 的 join 落点)。
    pub fn join(self, other: Self) -> Self {
        use CxxLinkage::*;
        match (self, other) {
            (Internal, _) | (_, Internal) => Internal,
            (Vague, _) | (_, Vague) => Vague,
            _ => External,
        }
    }

    /// 由 parser 的两个说明符位旗构造。
    ///
    /// `is_static` 必须是**命名空间作用域**的 `static` (内部链接); 成员函数那条
    /// `static` (静态成员, 无 `this`) 语义完全不同, 调用方不得传它 —— 见
    /// `parser::CppDecl::MemberFn` 的两个字段注释。
    pub fn from_decl(is_static: bool, is_inline: bool) -> Self {
        if is_static {
            CxxLinkage::Internal
        } else if is_inline {
            CxxLinkage::Vague
        } else {
            CxxLinkage::External
        }
    }

    pub fn is_internal(self) -> bool {
        self == CxxLinkage::Internal
    }

    pub fn is_vague(self) -> bool {
        self == CxxLinkage::Vague
    }
}

/// D176-C: [dcl.spec.auto] 的「推导返回类型」形态。
///
/// `auto f(...) { ... }` / `decltype(auto) f(...) { ... }` (无 `-> T` trailing) 的真
/// 实返回类型不在声明上, 而是**从函数体的 return 语句反推** ([dcl.fct.spec.auto]/3 +
/// [dcl.type.auto.deduct]/4)。这一位告诉 [`Sema::build_function`]: 符号先按占位
/// `Void` 登记, 体内构建完成后按 return 表达式的类型回填。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeduceRet {
    /// `auto` —— 按 [dcl.type.auto.deduct]/4 对 return 表达式做左值转换 + decay
    /// (剥引用、数组→指针、函数→指针), 得到**值类型**。
    Auto,
    /// `decltype(auto)` —— 按 [dcl.type.auto.deduct]/3 的 decltype 规则, **保留**
    /// 引用性 (`return x;` 中 x 声明为 `int&` ⇒ 返回 `int&`)。
    DecltypeAuto,
}

/// `build_function` / `build_constructor` 的符号登记属性: 把原来尾部的
/// `kind` / `access` / `owner` / `is_const` 四个标量参数打包成一个结构体,
/// 使单函数参数个数不超过 clippy::too_many_arguments 阈值 (7)。
/// 各字段语义与原逐参数传递完全一致, 不改变任何登记行为。
#[derive(Debug, Clone, Copy)]
struct FnSym {
    /// 符号种类 (Function / Method / Destructor / Constructor ...)
    kind: CxxSymbolKind,
    /// 登记进符号表时的访问级别
    access: Access,
    /// 属主符号 (成员函数为所属类); None = 全局
    owner: Option<SymbolId>,
    /// 是否 const 成员函数
    is_const: bool,
    /// 是否静态成员函数 (无 this 指针)
    is_static: bool,
    /// 复用已有符号而不是新建。
    ///
    /// 类外定义 (`int V::fv() { ... }`) 与类内声明 (`int fv();`) 是同一个
    /// 实体: 类内声明已经进了 `ClassInfo::methods`、已分配 vtable 槽、已在
    /// 布局层登记虚槽。再 `add_symbol` 会产生第二个同名同属主的方法符号,
    /// native 组装层把它再登记一次 -> 同一虚函数占两个 vtable 槽。
    existing: Option<SymbolId>,
    /// 本条声明给出的**链接性** (由 `CppDecl` 的存储期/inline 说明符算出)。
    /// `build_function` 把它与符号上已有的值 `join` ([basic.link]/6)。
    linkage: CxxLinkage,
}

impl FnSym {
    /// 全局自由函数: 无属主、非 const、外部链接
    fn free_fn(access: Access) -> Self {
        Self {
            kind: CxxSymbolKind::Function,
            access,
            owner: None,
            is_const: false,
            is_static: false,
            existing: None,
            linkage: CxxLinkage::External,
        }
    }

    /// 成员函数: 属主为所在类, const 限定由调用点给出, is_static 表示静态成员函数
    fn method(access: Access, owner: SymbolId, is_const: bool, is_static: bool) -> Self {
        Self {
            kind: CxxSymbolKind::Method,
            access,
            owner: Some(owner),
            is_const,
            is_static,
            existing: None,
            linkage: CxxLinkage::External,
        }
    }

    /// 本条声明的链接性 (`static` / `inline` / 模板实例 的产物)。
    ///
    /// 单独一个构造器方法, 是为了让所有 `FnSym::*` 入口保持原样 (它们都默认
    /// `External` = 改动前的行为), 只有真正读到了说明符的调用点才改写这一位。
    fn with_linkage(mut self, l: CxxLinkage) -> Self {
        self.linkage = l;
        self
    }

    /// 绑定到已有符号 (类外定义复用类内声明的符号)
    fn on_existing(mut self, sym: SymbolId) -> Self {
        self.existing = Some(sym);
        self
    }

    /// 自由函数绑定到已有符号: 类内 `friend f();` 声明与类外那份定义是同一个实体
    /// (友元不是成员, 声明登记在外层作用域, 见 `build_class_member` 的 FreeFn 分支)。
    fn free_fn_existing(access: Access, sym: SymbolId) -> Self {
        Self {
            kind: CxxSymbolKind::Function,
            access,
            owner: None,
            is_const: false,
            is_static: false,
            existing: Some(sym), linkage: CxxLinkage::External,
        }
    }

    /// 析构函数 (用户写的与合成的同一个入口)
    fn dtor(access: Access, owner: SymbolId) -> Self {
        Self {
            kind: CxxSymbolKind::Destructor,
            access,
            owner: Some(owner),
            is_const: false,
            is_static: false,
            existing: None, linkage: CxxLinkage::External,
        }
    }

    /// 复用已有析构符号的变体
    fn dtor_existing(access: Access, owner: SymbolId, sym: SymbolId) -> Self {
        Self {
            kind: CxxSymbolKind::Destructor,
            access,
            owner: Some(owner),
            is_const: false,
            is_static: false,
            existing: Some(sym), linkage: CxxLinkage::External,
        }
    }

    /// 构造函数 (build_constructor 固定按 Constructor 登记, 这里取同值保持一致)
    fn ctor(access: Access, owner: SymbolId) -> Self {
        Self {
            kind: CxxSymbolKind::Constructor,
            access,
            owner: Some(owner),
            is_const: false,
            is_static: false,
            existing: None, linkage: CxxLinkage::External,
        }
    }

    /// 构造函数变体 (build_constructor 专用): 与 ctor 同值
    fn ctor_existing(access: Access, owner: SymbolId, sym: SymbolId) -> Self {
        Self {
            kind: CxxSymbolKind::Constructor,
            access,
            owner: Some(owner),
            is_const: false,
            is_static: false,
            existing: Some(sym), linkage: CxxLinkage::External,
        }
    }
}

/// `build_out_of_line_member_fn` 尾部的两个限定标量: 与 [`FnSym`] 同一做法,
/// 把 `is_const` / `is_static` 打包成一个结构体, 使单函数参数个数不超过
/// clippy::too_many_arguments 阈值 (7)。字段语义与原逐参数传递完全一致,
/// 不改变任何登记行为。
#[derive(Debug, Clone, Copy)]
struct MemberFnQuals {
    /// 是否 const 成员函数
    is_const: bool,
    /// 是否静态成员函数 (无 this 指针)
    is_static: bool,
    /// `inline` 说明符 —— **链接性**。与上面的 `is_static` (静态成员, 无 `this`)
    /// 是正交的两件事, 不可混用 (见 `parser::CppDecl::MemberFn` 的字段注释)。
    is_inline: bool,
}

// === CxxType ===

/// C++ 类型。与 legacy lower 的 `MangleType` 不同，这里保留完整
/// C++ 语义（引用不退化指针、cv 限定符等），只在 ABI lowering 时决定。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CxxType {
    Void,
    Bool,
    /// 整型: bits 位数，signed 是否有符号
    Integer {
        bits: u16,
        signed: bool,
    },
    /// 浮点型: bits 位数 (32 = float, 64 = double)
    Float {
        bits: u16,
    },
    /// 指针。`to_cv` = 所指类型的顶层 cv。
    ///
    /// D87 为什么必须有这一位: 「仅靠首参所指 `const` 区分的重载对」在旧形状下是
    /// **同一个类型值**, 于是重载决议只能按声明顺序拿第一个 (选错支), 链接名也生成
    /// 同一个符号 (两份定义 `multiple definition`)。所指 cv 是类型身份的一部分
    /// ([conv.qual]/1 的 qualification conversion 以此为前提), 不是可选修饰。
    Pointer {
        to_cv: CvBits,
        to: Box<CxxType>,
    },
    /// 左值引用 T&（`to_cv` 同 [`Self::Pointer`]）
    LValueRef {
        to_cv: CvBits,
        to: Box<CxxType>,
    },
    /// 右值引用 T&&（`to_cv` 同 [`Self::Pointer`]）
    RValueRef {
        to_cv: CvBits,
        to: Box<CxxType>,
    },
    /// 数组 T[N] 或 T[]
    Array(Box<CxxType>, Option<usize>),
    /// 函数类型
    Function {
        ret: Box<CxxType>,
        params: Vec<CxxType>,
        /// cv 限定符（成员函数用）
        is_const: bool,
        is_volatile: bool,
        /// ref 限定符
        ref_qual: Option<RefQual>,
    },
    /// C 风格变参的 `...`（只作为 `Function.params` 的**最后一项**出现）。
    ///
    /// 它必须是独立变体而不是「一个 `Void` 形参」: 后者与真正的 `void` 形参
    /// 无法区分, 于是「这个函数是不是变参」这条**类型事实**在 `CxxType` 里根本
    /// 不存在 —— 依赖它的 float→double 默认促升 ([expr.call]/7) 就只能退化到
    /// 按函数名去查表, 而 native 管线连外部原型都不发, 名字表恒空 (D67)。
    /// parser 侧沿用名为 `...` 的伪形参, 到这里换成类型层的真形, 与
    /// [`crate::cpp::mangle::MangleType::Ellipsis`] (Itanium 码 `z`) 一一对映。
    Ellipsis,
    /// 类类型（指向 ClassTable）
    Class(ClassId),
    /// 枚举类型
    Enum(ClassId),
    /// C++ 内建 `wchar_t` ([basic.fundamental]/3)。
    ///
    /// 它必须是独立变体而不是 `Integer{bits:32, signed:true}`: 标准明确把它与
    /// int/long 列为**不同类型**, 用 int 表示会让 `f(int)` 与 `f(wchar_t)` 的
    /// 重载决议互相匹配 (静默选错候选), 而 x86-64 SysV 上它的 size/align 才恰好
    /// 与 int 相同。
    Wchar,
    /// GCC 扩展 `_Complex T`（两个 T 分量，大小/对齐由 T 决定）。    ///
    /// glibc `bits/floatn.h` 的 `typedef _Complex float __cfloat128` 会随
    /// `features.h` 进入每一个包含系统头的 TU，不建模它整条 typedef 就退化成
    /// opaque declaration（libcpp 的 16 个 TU 全部卡在这里）。
    Complex(Box<CxxType>),
    /// 成员指针 (e.g. int Foo::*)
    MemberPointer {
        class: ClassId,
        member: Box<CxxType>,
    },
    /// 依赖类型（模板实例化前不可压扁）
    Dependent(String),
    /// 类型别名（typedef / using）
    Alias(SymbolId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefQual {
    LValue,
    RValue,
}

/// 形参表末尾是不是 C 风格变参的 `...` ([dcl.fct]/1)。**单一判据**:
/// 调用点的默认促升、外部原型的发射、ABI 的寄存器溢出区都需要同一个答案,
/// 过去它们分别拿「名字等于 `...`」和「形参个数为 0」去猜 (D67)。
pub fn params_end_with_ellipsis(params: &[CxxType]) -> bool {
    matches!(params.last(), Some(CxxType::Ellipsis))
}

/// 固定形参的个数 (末尾的 `...` 不占形参位, 也不参与实参↔形参配对)。
pub fn fixed_param_count(params: &[CxxType]) -> usize {
    params.len() - usize::from(params_end_with_ellipsis(params))
}

impl CxxType {
    /// 指向**无限定**类型的指针 `T *`。保留旧构造的形状 (手头已有一个
    /// `Box<CxxType>` 就包一层), 使所有既有构造点不必各自决定 cv ——
    /// 会带限定的是声明符解析与类型转换那两处 (D87)。
    pub fn ptr(to: Box<CxxType>) -> Self {
        CxxType::Pointer {
            to_cv: CvBits::NONE,
            to,
        }
    }

    /// 指向 **cv 限定**类型的指针 `const T *` / `volatile T *`。
    pub fn ptr_cv(to_cv: CvBits, to: Box<CxxType>) -> Self {
        CxxType::Pointer { to_cv, to }
    }

    /// 引用到**无限定**类型 `T &`。
    pub fn lref(to: Box<CxxType>) -> Self {
        CxxType::LValueRef {
            to_cv: CvBits::NONE,
            to,
        }
    }

    /// 引用到 **cv 限定**类型 `const T &` / `volatile T &`。
    pub fn lref_cv(to_cv: CvBits, to: Box<CxxType>) -> Self {
        CxxType::LValueRef { to_cv, to }
    }

    /// 右值引用到**无限定**类型 `T &&`。
    pub fn rref(to: Box<CxxType>) -> Self {
        CxxType::RValueRef {
            to_cv: CvBits::NONE,
            to,
        }
    }

    /// 右值引用到 **cv 限定**类型。
    pub fn rref_cv(to_cv: CvBits, to: Box<CxxType>) -> Self {
        CxxType::RValueRef { to_cv, to }
    }

    /// 本节点指向的类型 (只对 Pointer / LValueRef / RValueRef 有意义)。
    /// 读取所指的 cv 一律走 [`CxxType::pointee_cv`], 不要求调用方先match 变体。
    pub fn pointee(&self) -> Option<&CxxType> {
        match self {
            CxxType::Pointer { to, .. }
            | CxxType::LValueRef { to, .. }
            | CxxType::RValueRef { to, .. } => Some(to),
            _ => None,
        }
    }

    /// 本节点所指的顶层 cv; 不是指针/引用时是「无限定」而不是 `None`,
    /// 让调用方可以无条件地拿这一位去做判定 (D87 的要价: 漏读不等于没得读)。
    pub fn pointee_cv(&self) -> CvBits {
        match self {
            CxxType::Pointer { to_cv, .. }
            | CxxType::LValueRef { to_cv, .. }
            | CxxType::RValueRef { to_cv, .. } => *to_cv,
            _ => CvBits::NONE,
        }
    }

    /// 是否是基本类型（非类、非枚举、非依赖）
    pub fn is_fundamental(&self) -> bool {
        matches!(
            self,
            CxxType::Void | CxxType::Bool | CxxType::Integer { .. } | CxxType::Float { .. }
        )
    }

    /// 这个类型是不是**变参函数**类型 (末尾有 `...`)。
    ///
    /// 指针/引用指向的函数类型也算 (递归看 inner), 因为 `int (*f)(const char*, ...)`
    /// 的间接调用同样要按 [expr.call]/7 促升实参。
    pub fn is_variadic_fn(&self) -> bool {
        match self {
            CxxType::Function { params, .. } => params_end_with_ellipsis(params),
            CxxType::Pointer { to: inner, .. }
            | CxxType::LValueRef { to: inner, .. }
            | CxxType::RValueRef { to: inner, .. }
            | CxxType::Array(inner, _) => inner.is_variadic_fn(),
            _ => false,
        }
    }

    /// [expr.arith.conv] + [conv.prom]: 通常算术转换 (usual arithmetic conversions)
    /// 的**复合类型** —— 二元算术/位运算应该按哪个类型记账。
    ///
    /// 为什么不能像旧实现那样直接拿「左操作数类型」当结果类型: sema 一旦把结果
    /// 类型标错, 下游会在赋值处插一个并不存在的隐式转换。实测
    /// `int r = (d < 0.4);` 旧实现把比较结果标成 `double`, 于是发射出
    /// `ucomisd / setb / movzbq` 算出正确的 0/1 之后, 又追加一条
    /// `cvttsd2si %xmm0,%eax` 拿浮操作数覆盖它 (dcc r=0 / g++ r=1)。
    ///
    /// 规则 (只覆盖内建标量; 任一侧不是标量时返回 `None`, 由调用方按原有
    /// 语义处理 —— 指针算术、重载运算符等各有各的类型规则):
    ///  - 两侧同浮: 取较宽者 (32 < 64 < 80);
    ///  - 一浮一整: 取该浮点类型;
    ///  - 两侧整: 宽度不等取较宽者 (保留其符号); 等宽时任一无符号则结果无符号。
    pub fn usual_arith_type(&self, other: &CxxType) -> Option<CxxType> {
        /// 标量属于哪个族: 整数族记 (宽度, 是否有符号), 浮点族记宽度。
        enum Fam {
            Int(u16, bool),
            Flt(u16),
        }
        let fam = |t: &CxxType| -> Option<Fam> {
            match t {
                // [conv.prom]: bool 先提升为 int
                CxxType::Bool => Some(Fam::Int(32, true)),
                CxxType::Integer { bits, signed } => Some(Fam::Int(*bits, *signed)),
                CxxType::Float { bits } => Some(Fam::Flt(*bits)),
                _ => None,
            }
        };
        let (a, b) = match (fam(self), fam(other)) {
            (Some(a), Some(b)) => (a, b),
            _ => return None,
        };
        Some(match (a, b) {
            // 两侧浮: 取较宽者 (float < double < long double)
            (Fam::Flt(x), Fam::Flt(y)) => CxxType::Float { bits: x.max(y) },
            // 一浮一整: 浮点族吸收整点族 ([expr.arith.conv]/1)
            (Fam::Flt(x), Fam::Int(..)) | (Fam::Int(..), Fam::Flt(x)) => CxxType::Float { bits: x },
            (Fam::Int(x, xs), Fam::Int(y, ys)) => {
                if x != y {
                    // 宽度不等: 取较宽者的秩与符号
                    let (bits, signed) = if x > y { (x, xs) } else { (y, ys) };
                    CxxType::Integer { bits, signed }
                } else {
                    // 等宽: 任一侧无符号则结果无符号
                    CxxType::Integer {
                        bits: x,
                        signed: xs && ys,
                    }
                }
            },
        })
    }

    /// 关系/相等/逻辑运算符的结果类型: `int` ([expr.rel] / [expr.eq] /
    /// [expr.log.and])。注意即使操作数是浮点, 结果仍然是 `int` 而不是浮点 ——
    /// 这是上面 `usual_arith_type` 要单独区分开的根因。
    fn relational_result_type() -> CxxType {
        CxxType::Integer {
            bits: 32,
            signed: true,
        }
    }

    /// 脱去引用（如果是引用类型，返回被引用类型；否则返回自身）
    pub fn remove_reference(&self) -> &CxxType {
        match self {
            CxxType::LValueRef { to: t, .. } | CxxType::RValueRef { to: t, .. } => t,
            _ => self,
        }
    }

    /// 脱去指针
    pub fn remove_pointer(&self) -> Option<&CxxType> {
        match self {
            CxxType::Pointer { to: t, .. } => Some(t),
            _ => None,
        }
    }

    /// 函数指针调用 (`fp(args)` / `(*fp)(args)`) 的返回类型。
    ///
    /// callee 表达式的类型按写法有几种等价形态: `Pointer(Function)` (直接拿
    /// 指针调)、`Function` (`(*fp)` 的函数指示符转换结果, [expr.unary.op]/4)、
    /// 以及它们的引用。这里统一剔到 `Function` 后取 `ret`; 剔不出函数类型时
    /// 返回 `Void` (与旧的默认行为一致)。
    ///
    /// 为什么需要它: 旧实现只在 callee 是 `Local` 时查 `Pointer(Function)`,
    /// 其余形态一律给 `Void` —— `(*fp)(args)` 的调用点被记成 void, 返回值在
    /// lower 阶段直接丢弃 (`int` 结果不进 `icall_result` 栈槽)。
    pub fn callee_return_type(&self) -> CxxType {
        let mut cur = self.remove_reference().clone();
        loop {
            let next = match cur {
                CxxType::Function { ret, .. } => return *ret,
                CxxType::Pointer { to: inner, .. } => *inner,
                _ => return CxxType::Void,
            };
            cur = next;
        }
    }

    /// 是否带 volatile 限定符。
    /// 对于指针/引用/数组类型，检查的是"被指向/被包含"的类型是否 volatile；
    /// 函数类型检查函数自身的 volatile 限定符（成员函数用）。
    /// 其他类型（基本类型、类、枚举等）当前不直接携带 cv 限定符，返回 false。
    pub fn is_volatile(&self) -> bool {
        match self {
            CxxType::Pointer { to: inner, .. }
            | CxxType::LValueRef { to: inner, .. }
            | CxxType::RValueRef { to: inner, .. }
            | CxxType::Complex(inner)
            | CxxType::Array(inner, _) => inner.is_volatile(),
            CxxType::Function { is_volatile, .. } => *is_volatile,
            CxxType::MemberPointer { member, .. } => member.is_volatile(),
            CxxType::Void
            | CxxType::Bool
            | CxxType::Wchar
            | CxxType::Integer { .. }
            | CxxType::Float { .. }
            | CxxType::Class(_)
            | CxxType::Enum(_)
            | CxxType::Dependent(_)
            | CxxType::Alias(_)
            | CxxType::Ellipsis => false,
        }
    }

    /// 脱去一层指针或引用，返回被指向/被引用的类型。
    /// 返回 `None` 表示不是指针也不是引用。
    pub fn pointee_type(&self) -> Option<&CxxType> {
        match self {
            CxxType::Pointer { to: inner, .. }
            | CxxType::LValueRef { to: inner, .. }
            | CxxType::RValueRef { to: inner, .. } => Some(inner),
            _ => None,
        }
    }

    /// 数组或指针的元素类型。
    /// 对于 `T[N]`、`T[]`、`T*` 返回 `T`；其他类型返回 None。
    pub fn element_type(&self) -> Option<&CxxType> {
        match self {
            CxxType::Array(inner, _) | CxxType::Pointer { to: inner, .. } => Some(inner),
            _ => None,
        }
    }
}

// === 基类信息 ===

/// 基类描述（非虚继承）
#[derive(Debug, Clone)]
pub struct BaseClass {
    pub class: ClassId,
    pub access: Access,
    pub is_virtual: bool,
}

// === 虚方法信息 ===

/// 虚方法的 vtable 信息
#[derive(Debug, Clone)]
pub struct VirtualMethodInfo {
    /// 虚方法的符号 ID
    pub symbol: SymbolId,
    /// vtable slot 索引
    pub slot: usize,
    /// 如果是重写的，被重写的基类方法符号 ID
    pub overrides: Option<SymbolId>,
}

// === 构造函数种类 ===

/// 构造函数种类（Stage 4: copy/move ctor 最小匹配）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CtorKind {
    /// 普通构造函数
    #[default]
    Normal,
    /// 拷贝构造函数（参数为 const T& 或 T&）
    Copy,
    /// 移动构造函数（参数为 T&&）
    Move,
    /// 委托构造函数
    Delegating,
}

// === 类信息 ===

/// ctor-initializer 条目名 → 比对用的简单名。
///
/// parser 允许 `: ns::Base(1)` 形式的限定名, 而 sema 侧基类/成员都按简单名
/// 索引, 因此取最后一个 `::` 之后的段。
fn ctor_init_key(name: &str) -> &str {
    match name.rsplit("::").next() {
        Some(seg) if !seg.is_empty() => seg,
        _ => name,
    }
}

/// `return` 的表达式是否「无副作用且不从类对象内存里取值」。
///
/// 用于判定能否把自动存储期对象的析构排在返回之前 (见 `Sema::build_stmt` 的
/// `CppStmt::Return` 分支)。判定保守: 认不准就归为「有副作用」—— 宁可不提前
/// 析构, 也不能把返回值的来源内存放到析构之后才读。
fn expr_is_side_effect_free(exprs: &[HirExpr], id: Option<HirExprId>) -> bool {
    use crate::cpp::hir::HirExprKind as K;
    let Some(id) = id else {
        // `return;` 没有表达式, 不存在取值顺序问题。
        return true;
    };
    let Some(e) = exprs.get(id.0) else {
        return false;
    };
    let sub = |i: HirExprId| expr_is_side_effect_free(exprs, Some(i));
    match &e.kind {
        K::IntLiteral(_) | K::BoolLiteral(_) | K::FloatLiteral(_) | K::StringLiteral(_) => true,
        K::NullPtr => true,
        // 取一个**非类类型**变量/全局只是一个标量槽, 不受析构影响; 类类型则不同,
        // 析构后读到的是被析构函数改写过的内容 (vptr / 已释放成员)。
        K::Local(_) | K::Global(_) => !matches!(e.ty, CxxType::Class(_)),
        // `&x` / `&g` 只是地址, 不读对象内容。
        K::AddressOf(inner) => {
            matches!(exprs.get(inner.0).map(|x| &x.kind), Some(K::Local(_)) | Some(K::Global(_)))
        },
        K::BinaryOp { lhs, rhs, .. } => sub(*lhs) && sub(*rhs),
        K::UnaryOp { op, operand } => {
            !matches!(op, crate::cpp::hir::UnaryOp::Deref) && sub(*operand)
        },
        K::Cast { expr, .. } => sub(*expr),
        K::Conditional {
            cond,
            then_expr,
            else_expr,
        } => sub(*cond) && sub(*then_expr) && sub(*else_expr),
        _ => false,
    }
}

/// 类的补充信息（继承、成员顺序等）
#[derive(Debug, Clone, Default)]
pub struct ClassInfo {
    /// 直接基类列表（按声明顺序）
    pub bases: Vec<BaseClass>,
    /// 方法列表（按声明顺序，包含构造/析构）
    pub methods: Vec<SymbolId>,
    /// 构造函数列表（按声明顺序）
    pub constructors: Vec<SymbolId>,
    /// 析构函数符号（如果有）
    pub destructor: Option<SymbolId>,
    /// using 声明引入的基类成员: 名字 -> [(声明处的访问级别, 基类符号 ID)]
    ///
    /// 必须连**访问级别**一起存: [using.normal]/4 里 using 声明在引入它的类中
    /// 生成一个同名的新名字, 其可访问性由书写处的访问说明符决定, 与基类里原始
    /// 的 `protected`/`private` 无关 ([class.access.base]/1 的「访问路径」)。
    /// 只留符号 id 就只能拿基类的说明符当最终答案, 于是
    /// `struct D : B { using B::p; };`（D 是 struct, 默认 public）这类合法再导出
    /// 会被误判成越权。
    pub using_decls: HashMap<String, Vec<(Access, SymbolId)>>,
    /// 虚方法列表（含从基类继承并重写的），按 slot 顺序
    pub virtual_methods: Vec<VirtualMethodInfo>,
    /// 是否为抽象类（含有纯虚函数）
    pub is_abstract: bool,
    /// 源码写的是 `union` 还是 `struct`/`class` ([class.union])。
    ///
    /// 必须从**声明**上记下来并传给布局层: union 的字段全部重叠在偏移 0,
    /// 与 struct 的顺序布局不同。之前这个信息在 native 路径完全丢失, 于是
    /// `sizeof(union)` 按各字段累加算大, 且写一个成员会踩到另一个成员的位置。
    pub is_union: bool,
    /// 类是否已被**完整定义** (有类体)。
    ///
    /// [basic.types] 允许「指向不完整类型的指针/引用」, 但 `sizeof` / 按值对象
    /// 定义 / 成员访问 / 按值形参与返回 / 继承基类 / `new` / `delete` / `typeid`
    /// / `dynamic_cast` 等都要求**完整类型**。前向声明 (`struct X;`) 与由
    /// elaborated-type-specifier (`struct X *p;` 中首次引入的 `X`) 按需登记的
    /// 类都是不完整的 (false), 直到其类体被处理才置真 (complete-class context:
    /// 在进入类成员处理时点置真, 使类内联成员函数体能合法访问自身成员)。
    ///
    /// 注意: **不能**用 `class_scope(cid).is_some()` 反推完整性 —— `pop_scope`
    /// 不把作用域从 `scopes` 里移除, 前向声明路径 (`register_class` 后立刻
    /// `pop_scope`) 留下的作用域仍在表里, 会让前向声明被误判为完整。因此完整性
    /// 只有这一个显式真源字段。
    pub is_complete: bool,
    /// [class.friend]: 在本类体内以 `friend` 声明登记的**友元函数**符号。
    ///
    /// 友元不是成员 ([class.friend]/1), 但被授予访问本类 private/protected 的权利,
    /// 所以访问检查要把「当前正在构建的函数」和这张表对上 (包括在类体外给出的那份
    /// 友元定义 —— 那时词法上下文里已经没有本类了, 只有符号 id 能建立联系)。
    ///
    /// `friend class X;` 的**类名**进不了 AST: `parser::parse_friend_decl` 把
    /// `friend class ...` 整条降级成一个空名的 `CppDecl::FreeFn` 标记, 名字被丢弃,
    /// 因此友元类无法在这里登记 (前端语法层的既有缺口, 不是访问检查的判定问题)。
    pub friend_fns: Vec<SymbolId>,
    /// D302 [class.dtor]/4-5: 这个类里**写出来的**析构函数是哪一种。
    ///
    /// 为什么不能拿 [`ClassInfo::destructor`] 反推: 隐式析构的合成路径
    /// (`sema.rs` 的「隐式析构」那一段) 同样会把 `destructor` 填上, 于是
    /// `destructor.is_some()` 说的是「有一个析构实体」, 而不是「用户声明过析构」。
    /// 平凡析构的判据要的恰好是后者。
    ///
    /// 取「多条登记里最严的那一个」: 类体内 `~C ();` 与类外 `C::~C () {…}` 是同一个
    /// 实体的两条登记, 后者是 user-provided, 不能被前者盖回。
    pub dtor_written: WrittenDtor,
    /// D302: 声明里写了 `virtual` 的析构函数。
    ///
    /// GCC 的 `__has_trivial_destructor` 说的不是标准里的 `is_trivially_destructible`,
    /// 而是「销毁这个对象要不要做任何事」: 虚析构要写 vptr、要走 D1/D2 两个体, 所以
    /// `virtual ~C () = default;` 也答 0 (实测 `struct VD { virtual ~VD () = default; }`
    /// g++ 给 0), 而**只有虚成员函数、析构非虚**的类答 1 (实测 `struct P { virtual int f
    /// () { return 1; } }` g++ 给 1)。所以这里要的是「析构本身虚不虚」, 不是
    /// 「这个类要不要 vptr」(见 [`Self::class_dtor_is_trivial`] 里那条注释)。
    pub dtor_is_virtual: bool,
}

/// D302: 类里**源码写出来的**析构函数的种类 ([class.dtor]/4)。
///
/// 顺序有意义 (`Ord` 用于「取最严」): `NotWritten < Defaulted < UserProvided`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum WrittenDtor {
    /// 源码里没写析构 (合成的隐式析构不算写出来)。
    #[default]
    NotWritten,
    /// 第一次声明处写成 `~C () = default;` —— **不是** user-provided, 因此本身
    /// 不破坏平凡性 (`gcc/vec.h:1548` 的 `~vec () = default;` 全靠这一位)。
    Defaulted,
    /// 用户给了定义, 或声明了但没给 `= default` (`~C ();`) —— 析构不平凡。
    /// GCC 对 `struct C { ~C (); };` 的 `__has_trivial_destructor(C)` 就答 0。
    UserProvided,
}

// === 符号 ===

#[derive(Debug, Clone)]
pub struct CxxSymbol {
    pub id: SymbolId,
    pub name: String,
    pub kind: CxxSymbolKind,
    pub ty: CxxType,
    /// 所属类/命名空间等
    pub owner: Option<SymbolId>,
    pub access: Access,
    /// mangled linkage name（如果已确定）
    pub linkage_name: Option<String>,
    /// 所在作用域
    pub scope: ScopeId,
    /// 是否为 volatile 限定（volatile 局部/全局变量、volatile 参数）
    pub is_volatile: bool,
    /// 是否为 const 限定（const 局部/全局/成员对象）
    ///
    /// 对象的顶层 cv 是重载决议的输入: `const M c; c.f()` 必须绑到 `f() const`,
    /// 非 const 对象优先绑 `f()`。与 `is_volatile` 同一承载方式 (符号级标记),
    /// 不额外引入一套会与各消费点漂移的类型副本。
    pub is_const: bool,
    /// 是否为静态成员函数 (`static` 成员, 无 `this` 指针)。
    ///
    /// 静态成员函数的符号 `kind` 仍是 `Method` (它确实属于某个类), 但调用它
    /// **不应**隐式补 `this`。以前这个「静态」信息在 `build_function` 里被丢弃,
    /// 于是限定调用 `C::static_fn()` 命中「Method 符号 + 当前在类内 → 当作
    /// `this->C::static_fn()`」的隐式 this 分派, 对一个不属于当前类的成员做
    /// base-adjust 而报 `member does not belong to this class hierarchy`
    /// (libcpp `line-map.cc` 的 `source_range::from_location`)。作为符号级真源
    /// 与 `is_const`/`is_volatile` 同处登记, 供调用点直接查询。
    pub is_static: bool,
    /// 链接性 ([basic.link]): 决定发射端给这个符号哪种 `st_bind`。
    ///
    /// 只有**函数**与**有 linkage_name 的对象**这一位才有意义; 默认 `External`
    /// (未知即按最保守的「本 TU 唯一强定义」处理 —— 那正是改动前的行为, 所以
    /// 未被本模型覆盖的实体不会因为引入这个字段而改变产物)。
    ///
    /// WHY 放在符号上: 定义与声明必须**合并**成同一个链接性 ([basic.link]/6),
    /// 而声明与定义在 sema 里是两个不同的 `CppDecl` 到达点 (类内声明 + 类外定义、
    /// 头文件原型 + .cc 定义)。把位旗放符号上, 合并只需要一次 `join`; 放 AST 上
    /// 则每个消费点都得自己找「另一条声明」。
    pub linkage: CxxLinkage,
}

// === 作用域 ===

/// 作用域类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// 全局 / translation unit
    Global,
    /// 命名空间
    Namespace,
    /// 类
    Class,
    /// 函数
    Function,
    /// 块 (compound statement)
    Block,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub id: ScopeId,
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    /// 关联的符号（类作用域对应类符号，函数作用域对应函数符号）
    pub owner_symbol: Option<SymbolId>,
    /// 名字 → 符号 ID 列表（overload set）
    pub symbols: HashMap<String, Vec<SymbolId>>,
    /// 命名空间作用域的名字 (`Namespace` kind 专用)。
    ///
    /// 前向注册遍 (`register_classes_deep`) 只**推进一个作用域**而不创建
    /// namespace 符号 (避免与第二遍重复登记同一命名空间), 但作用域链仍必须
    /// 携带名字, 否则该遍登记的类无法推出限定名。见 `qualified_class_name`。
    pub ns_name: Option<String>,
}

impl Scope {
    fn new(id: ScopeId, kind: ScopeKind, parent: Option<ScopeId>) -> Self {
        Self {
            id,
            kind,
            parent,
            owner_symbol: None,
            symbols: HashMap::new(),
            ns_name: None,
        }
    }

    /// 添加符号到此作用域
    fn add_symbol(&mut self, name: String, sym: SymbolId) {
        self.symbols.entry(name).or_default().push(sym);
    }

    /// 在本作用域内查找名字（返回 overload set）
    fn lookup_local(&self, name: &str) -> Option<&[SymbolId]> {
        self.symbols.get(name).map(|v| v.as_slice())
    }
}

// === Sema 上下文 ===

/// 自动存储期析构的**作用域帧** (C++ [basic.stc.auto] + [stmt.return]/[stmt.jump])。
///
/// 为什么需要帧栈而不是「块末统一生成」: `return` / `break` / `continue` 都会
/// 提前离开作用域, 那时只有**已构造**的对象需要析构 —— 块末列表在构造点上还是
/// 空的, 拿不到。实测旧实现把 Destroy 一律接在语句表末尾, 于是
/// `int f() { A a; return 0; }` 一个析构也不跑 (对象从未被销毁)。
#[derive(Debug, Clone)]
pub enum DtorFrame {
    /// 块作用域: 本块内**已构造**的类类型局部量 (按声明序)。
    ///
    /// 存的是 (变量, 类) 而不是生成好的 Destroy 语句 id: 同一批析构会被**多条出口
    /// 路径**消费 (块末、`return`、`break` / `continue`), 复用同一个语句 id 会让
    /// lower_ir 的块/跳转记账错乱 (实测 `break` 路径把 then 分支的其余语句一起吞掉),
    /// 所以每个消费点各自生成一份语句。
    Block(Vec<(SymbolId, ClassId)>),
    /// 循环体边界: `break` / `continue` 只析构到最近一个边界为止
    LoopBoundary,
}

/// D196: 一条**本轮折不出**的类内静态常量初值, 等依赖类登记后再折一次。
///
/// 存在的理由: 初值可以引用另一个类的编译期常量, 而那个类可能**更晚**才在声明流
/// 里出现 (D195 的惰性实例化 [temp.inst]/2 正是让这个窗口变宽的规则)。当场折不出
/// 不等于永远折不出; 但也不能猜一个值 —— 于是把「形状对、依赖暂缺」的初值留一张
/// 表, 在 `build_hir_from_decls` 末尾做一轮**有界**重折 (见
/// [`Sema::finish_pending_static_const_folds`])。
struct PendingStaticConst {
    /// 待登记的静态数据成员符号 (折中后写进 `static_const_values` 的键)。
    field_sym: SymbolId,
    /// 它的包围类 (重折时按此类**当时**的作用域重建求值环境)。
    class_sym: SymbolId,
    /// 原始初值表达式 (未改写; 每轮重折都在自己的克隆上做替换)。
    init: CppExpr,
}

/// D200: 常量折叠用的按需布局快照 —— `(符号表长度, 布局表)`。
///
/// 版本键是符号表长度: 类的布局只依赖它自己那棵在类体结束时已完整的子树
/// ([class.mem] + [expr.sizeof]), 所以「前缀表」算出的 `ClassId` 尺寸与 native
/// 那张全表算出的是同一个数。表本身由 [`crate::cpp::native::build_class_abis`]
/// 产出 —— 全仓只有这一处喂入, 折叠与发射不可能漂移。
type LayoutProbeAbis = HashMap<ClassId, crate::cpp::abi_layout::ClassAbi>;
type LayoutProbeSnapshot = (usize, std::rc::Rc<LayoutProbeAbis>);

/// 语义分析器。
/// 持有 symbol table、scope stack、class table。
pub struct Sema {
    /// 所有符号（按 id 索引）
    symbols: Vec<CxxSymbol>,
    /// 所有作用域
    scopes: Vec<Scope>,
    /// 当前作用域栈顶
    current_scope: ScopeId,
    /// 全局作用域
    global_scope: ScopeId,
    /// 类附加信息（按 ClassId 索引，与 symbols 中的 Class 一一对应）
    class_infos: Vec<ClassInfo>,
    /// 输出的 HIR
    hir: HirTranslationUnit,
    /// 当前所在的类（用于 this 指针上下文）
    current_class: Option<ClassId>,
    /// 当前正在构建**函数体**的函数符号 ([class.friend] 访问检查用)。
    ///
    /// 友元函数不是成员, 它的 `current_class` 是「声明处/定义处的词法上下文」而不是
    /// 授予它访问权的那个类: 类内内联定义的友元体、以及在类外命名空间作用域给出的
    /// 那份定义, 都必须靠这个符号 id 去属主类的 `friend_fns` 表里认亲, 否则合法的
    /// 友元访问会被误判成越权。
    current_fn_sym: Option<SymbolId>,
    /// 类内 `friend` **只声明未定义**时登记下来的友元符号 (按函数名)。
    ///
    /// 类外那份定义 (`int peek(const A& a) { ... }`) 必须复用同一个符号: 新建符号
    /// 既会多出一份同名定义, 更会让访问检查认不出它是 A 的友元 (友元关系记在符号 id
    /// 上), 于是合法访问被判越权。
    pending_friend_defs: HashMap<String, Vec<SymbolId>>,
    /// 当前正在构建的函数是否为 `const` 成员函数（体内 `this` 是 const 对象）
    current_fn_is_const: bool,
    /// 静态局部变量命名计数器（生成唯一 linkage name）
    static_local_counter: usize,
    /// D203: range-based for 展开里合成变量 (`__for_range` / `__for_begin` /
    /// `__for_end`) 的编号发号器。
    ///
    /// 名字**必须每个循环唯一**: 嵌套 range-for 若共用 `__for_range`, 内层的声明会
    /// 遮蔽外层, 而外层的条件/增量语句在外层 for 作用域里查名 —— 遮蔽本身合法,
    /// 但一旦某个作用域被复用 (模板体重入、lambda 提升) 就会拿错迭代器。
    /// 唯一编号把「靠作用域区分」这个隐式依赖彻底拿掉; 前缀仍用 `__for_` 词干,
    /// 让调试器里读得出这是标准给 `__range`/`__begin`/`__end` 起的那三个名字。
    range_for_counter: usize,
    /// 当前函数内由 `T(args...)` 匿名临时量登记的栈上槽位符号
    /// (在 build_function 结束时统一发射为函数体最前面的 Decl 语句)
    func_temps: Vec<SymbolId>,
    /// 临时量命名计数器 (整个 TU 内保证名字唯一)
    temp_counter: usize,
    /// 枚举常量的编译期值 (按 SymbolId 索引)。
    /// 单一真源: `enum` 登记时求值一次, 表达式侧据此折叠为 `IntLiteral`。
    enum_constant_values: HashMap<SymbolId, i128>,
    /// 类内 **static const / constexpr 数据成员**的编译期值 (按 SymbolId 索引)。
    ///
    /// [class.static.data] 与 [dcl.constexpr]: 带类内初值的整型/布尔 `static const`
    /// 成员是一个编译期常量, 不占子对象存储, 也不能当某个对象的字段读。
    /// traits 惯用法 (`integral_constant<T, v>::value` / `is_base_of<...>::value`)
    /// 把 `value` 写在这里, 并且绝大多数实例沿继承链取它 —— 不登记这张表,
    /// `is_pointer<int*>::value` 在表达式里就只能报「identifier is not a value」。
    static_const_values: HashMap<SymbolId, i128>,
    /// D196: 初值引用了**尚未登记**的别类的编译期常量、因此本轮折不出的静态成员。
    ///
    /// 只收「形状是限定常量访问、但取值权威那边还没有那个类」的条目 (见
    /// [`Sema::fold_int_const_qual`] 返回的第二位), 其余折不出的初值不占这张表
    /// —— 它们重折一万遍也不会变。收敛见
    /// [`Sema::finish_pending_static_const_folds`]。
    pending_static_const_folds: Vec<PendingStaticConst>,
    /// D200: 常量折叠 (`sizeof(类)` / `offsetof(类, 字段)`) 用的**按需布局快照**,
    /// `(符号表长度, 布局表)`。
    ///
    /// WHY 放在 sema 而不是「折叠时算不出来就报错」: `cpp_const_eval` 的 sizeof 表
    /// 对 class 只能返回 `None`, 而真实代码的数组边界里就有 class
    /// (`ARRAY_SIZE(defs)`、glibc 的 `sizeof (__fd_mask)` 族); D197 之后折不出是硬
    /// 诊断, 于是这条缺口挡住了 `gcc/gengenrtl.cc`。快照由 native 的**同一个**
    /// 喂入函数 [`crate::cpp::native::build_class_abis`] 算出, 所以「常量里的尺寸」
    /// 与「发射时的布局」不可能各算一份而漂移。
    ///
    /// 用 `RefCell` 而非 `&mut`: 折叠入口一律是 `&self` (它要读符号表), 而这张表
    /// 是纯粹的**可重算缓存** —— 版本键是符号表长度, 丢弃它永远不会改变程序语义。
    layout_probe: std::cell::RefCell<Option<LayoutProbeSnapshot>>,
    /// D176-C: 本条 `build_function` 调用是否需要**从函数体反推返回类型**
    /// ([dcl.spec.auto])。由声明臂在紧挨调用处设置, `build_function` 入口 `take()`
    /// 消费 —— 每次调用必然消费, 因此不会串到下一个函数。
    deduce_ret: Option<DeduceRet>,
    /// D176-C: 写了推导返回类型 (`auto f()` / `decltype(auto) f()`) 但**本 TU 内没有
    /// 定义**的那些函数 (只有原型)。返回类型无法从声明推出, 调用点因此拿不到真实
    /// 类型 —— TU 收尾时**硬错误** ([dcl.spec.auto]/10 要求定义可达), 绝不带着
    /// 占位 `Void` 继续发射 (那是静默错值)。
    deduced_ret_undefined: Vec<(SymbolId, String)>,
    /// [class.bit]: 位域成员的位宽与具名性 (按字段 SymbolId 索引)。
    ///
    /// 匿名位域 (`int : 3;`) 同样登记 —— 它是 padding, 没有可读的名字, 但**参与
    /// 布局**, 而且按 GCC `update_alignment_for_field` 不抬升记录对齐, 所以「匿名」
    /// 这个事实必须一起存下来, 不能只存位宽。
    /// 布局层 (`abi_layout::set_class_field_bits`) 只吃这张表: 位域位置的算法
    /// 全仓只有一份 (`crate::bitfield_layout`), 语义层在这里把 AST 的裁决做完。
    bitfield_widths: HashMap<SymbolId, crate::cpp::abi_layout::BitFieldMeta>,
    /// D256: 每个字段声明的 `alignas` 要求 ([dcl.attr.alignment]), 按 SymbolId 索引。
    ///
    /// 与 `bitfield_widths` 同一分工: 语义层在这里把 AST 的裁决做完 (把类型实参换算
    /// 成 `CxxType`), 布局层只从 `declared_aligns_of` 这一入口取表并按 max 抬升对齐。
    declared_aligns: HashMap<SymbolId, Vec<crate::cpp::abi_layout::AlignReq>>,
    /// M54: 全局 / 命名空间作用域变量的**静态初始化表达式** (按 SymbolId 索引)。
    ///
    /// HIR 的 `HirTopLevelDecl::Variable` 只携带 SymbolId, 而链接名由
    /// `compute_linkage_name` 决定 (命名空间变量是 `ns_a`), 因此发射端
    /// (native.rs) 无法从 AST 反推“哪个名字对应哪个初值”。旧代码在此处直接
    /// `let _ = init_id;` 丢弃初始化式, 后果是**静默错值**: `int ga = 7;` 落在
    /// .bss, 运行读到 0。现在按符号留住 (parser 已把 constexpr 调用等
    /// 常量表达式折成字面量, 本表存的即是可直接发射的静态初值)。
    global_var_inits: HashMap<SymbolId, CppExpr>,
    /// M26.1 (native): TU 级异常规范收集结果 - `noexcept(expr)` 谓词单一真源。
    /// `noexcept_pos`: 声明为 noexcept 的函数键 (自由函数 `name`, 成员 `Class::name`,
    /// 构造 `Class::ctor`, 析构 `Class::dtor`)。
    noexcept_pos: HashSet<String>,
    /// `noexcept_neg`: 至少一处声明为 potentially-throwing 的函数键。
    /// 同名 (重载/声明-定义冲突) 同时出现在 pos/neg 时按保守规则可抛。
    noexcept_neg: HashSet<String>,
    /// 有用户声明构造/析构的类 (决定隐式特殊成员函数是否需要推导)。
    has_user_ctor: HashSet<String>,
    has_user_dtor: HashSet<String>,
    /// 在**类外**给出定义 (而非仅声明) 的构造/析构所属类简名
    /// (`Foo::Foo() {}` / `Foo::~Foo() {}`)。TU 级前置扫描登记。
    ///
    /// 为什么需要单独记: `class_needs_construction` / `class_needs_destruction`
    /// 以「该类的 ctor/dtor 符号已进 `hir.functions`」判「有实体可调」, 而这个
    /// 事实只在类外定义**被构建之后**才成立。于是
    /// `int main(){ Foo f; }  Foo::Foo(){}` 这种「使用点在前、定义在后」的合法
    /// 顺序会静默不发构造调用 (读未初始化对象)。与 `has_user_ctor` 同一手法:
    /// 把 TU 级信息提到前置 pass 里, 让判定不再依赖声明顺序。
    out_of_class_ctor_defs: HashSet<String>,
    out_of_class_dtor_defs: HashSet<String>,
    /// 原始类声明表 (按类名): 隐式/=default 特殊成员函数 noexcept 推导的传递性输入。
    class_decls_by_name: HashMap<String, ClassDecl>,
    /// 自动存储期析构的作用域帧栈 (见 [`DtorFrame`])
    dtor_frames: Vec<DtorFrame>,
    // ===== Stage 8: 模板迁入 sema =====
    /// 模板注册表 (语义镜像, 与 `cpp::native` 的 `TemplateRegistry` 共享同一份数据)
    pub(crate) templates: crate::cpp::template::TemplateRegistry,
    /// 模板定义锚点 (模板名 -> 声明锚点, 即前缀存活声明数)。
    /// 实例化结果按此插回, 保持 C++ 的"定义先于使用"顺序。
    pub(crate) template_anchor: std::collections::HashMap<String, usize>,
    /// 模板形参替换上下文: 当前实例化阶段的形参名表 (用于 `is_template_param_context` 判定)。
    /// 形参名为空表示不在任何模板形参替换上下文里 (即默认的"正常取值"路径)。
    pub(crate) current_template_params: Vec<String>,
    /// D179: 模板**定义**上下文的形参名栈 (嵌套模板累加, 一层一项)。
    ///
    /// 与 `current_template_params` 分开: 那个是「实例化时代入实参的替换上下文」,
    /// 这个是「正在处理的这层模板声明了自己的哪些名字」。基类位置上的
    /// `: public storage` ([temp.dep.type]/9 的依赖基类) 只在**定义期**需要被判成
    /// 依赖名, 那时并没有实参可代。
    pub(crate) template_def_params: Vec<Vec<String>>,
    /// 实例化工作集 (实例化名 -> 实参列表), 由 `instantiation_worklist` 收集并由
    /// `instantiate_class` / `instantiate_fn` 消费。
    pub(crate) instantiation_worklist_items: Vec<(String, Vec<crate::cpp::mangle::MangleType>)>,
    /// 已 odr-used 的符号集合 ([temp.inst] 触发隐式实例化的依据)。
    ///
    /// D303: 登记点是 [`Sema::add_expr`] —— 每一条 HIR 节点都要经过它, 所以「本 TU
    /// 真正引用了哪个函数符号」在这唯一一个漏斗里就能问出来, 不需要在每个调用
    /// 构造点各补一句。合成实例成员体的按需构建读这张表 (见
    /// [`Sema::deferred_instance_members`])。
    pub(crate) odr_used: std::collections::HashSet<SymbolId>,
    /// 实例化缓存命中 / 未命中计数 (供单元测试与 verbose summary)。
    pub(crate) cache_hit_count: u32,
    pub(crate) cache_miss_count: u32,
    /// D74: [temp.inst]/4 惰性成员体——native Step 0 把类模板单态化成**顶层合成实例
    /// 类** (名 `__dcc_template_<flat>_<argkeys>`), 其发射锚点取**模板定义点**、排在
    /// 包围类之前; 而其实参的嵌套类型 (libcpp `mkdeps::velt`) 要等包围类处理完才
    /// 标记完整 → 若在锚点处内联构建 `~vec{ delete[] ary; }` 这类需实参完整的体,
    /// 会误报 `invalid use of incomplete type 'velt'`。故把这些**成员函数体**从锚点
    /// 剥出、延到全部顶层声明处理完 (所有类型均已完整) 后统一构建: 布局/签名/符号
    /// 仍在锚点登记 (满足包围类按值字段的布局前置 C1), 体在末尾补上 (满足实参完整
    /// 后置 C2)。存储 `(class_id, 复用符号, 成员声明, 访问级)`; drain 时仅需重设 `current_class`
    /// ——体内成员名/`this` 按 `current_class` 查 (见 `lookup_unqualified` 类链回退)。
    /// 与预声明遍复用同一符号 (各臂的 `find_class_member_symbol` + `FnSym::*_existing`),
    /// 符号身份与发射记账不变, 仅构建时机后移。
    ///
    /// D303: 这一池子同时是 [temp.inst]/8 的**按需**构建池 —— 建到末尾不等于全建,
    /// 只有「本 TU 用得着定义」的那些体会被构建 (判据见
    /// [`Sema::instance_member_body_required`])。存 `SymbolId` 正是为了这个判定:
    /// 符号即「这次延后属于哪一个成员」的唯一身份。
    deferred_instance_members: Vec<(ClassId, SymbolId, CppDecl, Access)>,
    /// D74: 被延迟了**函数体**的构造/析构符号集。`class_needs_construction` /
    /// `class_needs_destruction` / `delete_dtor_for` 以「ctor/dtor 体已在 `hir.functions`」
    /// 判「有实体可调」; 延迟后这些体尚未进表, 会让**稍后内联构建的包围类**误判
    /// 「无需构造/析构」而静默漏发调用 (与 `out_of_class_ctor_defs`/`out_of_class_dtor_defs`
    /// 同一动机: 把「实体存在」与「体是否已构建」解耦, 判定不再依赖声明/构建顺序)。
    deferred_member_syms: HashSet<SymbolId>,
    /// D74: pass-3 构建成员时的延迟模式开关。为 true 时 `build_class_member` 的
    /// 函数样成员各臂只登记符号、把带体的成员收进 `deferred_instance_members`,
    /// 不就地构建体。仅对合成实例类 (名以 `__dcc_template_` 起) 的 pass 3 置位。
    defer_pending_bodies: bool,
}

/// D79: 一元 `*` (以及 sema 把 `->` 脱糖成的 `Member(Deref(..))`, 两者同经此路)
/// 的**基数分类**。
///
/// 引用不是对象, 而是它所绑定对象的别名, 所以内建间接运算要**穿过引用层**作用到
/// 引用持有的指针上 ([expr.unary.op]/1): `H *const &r; *r;` 与 `*p;` 同义。此前
/// 类型谓词只看一层, `LValueRef(Pointer(..))` 落到非指针臂 → 合法 C++ 被报
/// `dereference of non-pointer type` (libcpp 首处命中 `line-map.cc:2246`:
/// `new fixit_hint (*other.m_fixit_hints[i])`, `operator[]` 返回 `T * const &`)。
///
/// 只剥**一层**: [dcl.ref]/9 的引用折叠已保证 HIR 里不会出现两层引用 (实测
/// `int *&b = a;` 的 `b` 记为 `LValueRef(Pointer(Int))`), 一层就够; 剥到底反而会把
/// 「类型记账不诚实」的形状 (§0.3 D81/D82) 悄悄改变间接次数 —— 那是静默错值。
#[derive(Debug, PartialEq, Eq)]
enum DerefBase {
    /// 基数是 `Pointer(T)`: 间接运算的结果类型是 `T`。
    Pointer(CxxType),
    /// 基数是 `Array(T, _)`: 先衰减成指针, 元素类型是 `T`; 调用点必须按 `Index(0)`
    /// 发射而不是把数组本体当指针解引用。
    Array(CxxType),
    /// 既非指针也非数组: 调用点保持原有诊断。
    NotDereferenceable,
}

/// 见 `DerefBase`。抽成纯函数是因为这张表决定了**间接次数**, 补多/补少都不报错
/// (只有与 g++ 逐值比对才发现), 所以它必须能脱离整条管线单测。
fn classify_deref_base(operand_ty: &CxxType) -> DerefBase {
    match operand_ty.remove_reference() {
        CxxType::Pointer { to: t, .. } => DerefBase::Pointer((**t).clone()),
        CxxType::Array(inner, _) => DerefBase::Array((**inner).clone()),
        _ => DerefBase::NotDereferenceable,
    }
}

/// D87: 形参 `p` 接住实参 `a` 所需的转换等级, 由两者差别的**性质**决定。
///
/// `derive(Ord)` 的声明顺序即优先级: `Exact` < `Qualify` < `Inexact`。
/// 三个决议点 (`resolve_ctor_symbol` / `refine_method_overload` /
/// `pick_best_candidate`) 共用这一张表, 不允许各自再拼一套谓词。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ParamArgRank {
    /// 同一个类型。
    Exact,
    /// 只差「加 cv」—— [conv.qual] 的标准隐式转换 (`S*` 实参 -> `const S*` 形参)。
    ///
    /// 单独成档而不是并进 `Exact`: 过去类型里没有所指 cv, 这一档**看起来**就是精确
    /// 匹配, 于是「只差首参所指 const」的重载对按声明顺序拿到第一个候选 —— 两支函数体
    /// 不同时直接给错值 (静默)。现在它排在精确匹配之后, 精确那一支先走。
    Qualify,
    /// 其它任何差别 (含「去掉 cv」与完全不同的类型)。
    ///
    /// 为什么不把「去掉 cv」判成不可行: 本后端今天对所有非精确匹配一律走「同元数取
    /// 第一个」的宽容回退, 把这一档划成不可行会让已经在编的 TU 变成失败 —— D87 的红线
    /// 是不把干净拒绝升级成静默错值, 但也不把成功升级成失败。它仍然**不再**算精确匹配,
    /// 于是差 cv 的那一支不会再把真正精确的兄弟挤掉。
    Inexact,
}

/// D87: `p` 与 `a` 结构完全相同, 且 `p` 只是把各层指针/引用的所指 cv **加了上去**。
///
/// 只在 `Pointer`/`LValueRef`/`RValueRef` 这三层递归 (cv 只挂在这三种节点上),
/// 叶子与非指针节点要求逐字相等 —— 认不出的差别宁可不认这一档, 也不许它冒充
/// 「只差 cv」。
///
/// [conv.qual] 的加法不是逐层独立的: 一旦某一层**没有**加 cv, 更深的那些层也不许加
/// —— 于是 `S** -> S* const*` 合法 (最外层所指的那个指针自身变 const), 而
/// `S** -> const S**` 非法 (g++ 直接报 invalid conversion, 夹具
/// `.work_tmp/d87/qconv1.cpp` / `qconv2.cpp` 逐字核过)。
fn cv_only_added(p: &CxxType, a: &CxxType) -> bool {
    cv_only_added_at(p, a, false)
}

/// `stopped` = 外面已经有某层没加 cv, 更深的不许再加。
fn cv_only_added_at(p: &CxxType, a: &CxxType, stopped: bool) -> bool {
    let (pc, pt, ac, at) = match (p, a) {
        (CxxType::Pointer { to_cv: pc, to: pt }, CxxType::Pointer { to_cv: ac, to: at })
        | (CxxType::LValueRef { to_cv: pc, to: pt }, CxxType::LValueRef { to_cv: ac, to: at })
        | (CxxType::RValueRef { to_cv: pc, to: pt }, CxxType::RValueRef { to_cv: ac, to: at }) => {
            (*pc, &**pt, *ac, &**at)
        },
        _ => return p == a,
    };
    // 只认「加」, 不认「减」: 剥 cv 在今天的管线里仍走同元数回退。
    if !pc.covers(ac) {
        return false;
    }
    let adds = pc != ac;
    if stopped && adds {
        return false;
    }
    cv_only_added_at(pt, at, stopped || !adds)
}

/// 见 [`cv_only_added`] / [`ParamArgRank`]: 同样是抽出来直测的纯决策函数。
///
/// `a_is_lvalue` = 实参的值类别（glvalue 为 `true`、prvalue/xvalue 为 `false`）。
/// 引用绑定是 [over.ics.rank] 的 identity 转换，但**必须是正确方向的引用**：
/// 左值实参只能被 `T&`/`const T&` 以 identity 接住，右值实参只能被 `T&&`/`const T&`
/// 接住 —— 值类别不进类型层，故必须由调用点显式带入（D131）。
fn rank_param_arg(p: &CxxType, a: &CxxType, a_is_lvalue: bool) -> ParamArgRank {
    if p == a {
        ParamArgRank::Exact
    } else if a_is_lvalue && ref_binds_identity(p, a, /*want_lref=*/ true) {
        // D131: 类/对象**左值**实参绑到同类型左值引用形参 `T&` / `const T&` 是
        // identity 转换 (ExactMatch)。过去这格掉到 `Inexact`，于是「拷贝构造
        // `T(const T&)`」对类左值实参既不 Exact 也不 Qualify，与一个**根本没有
        // 标准转换路径**的标量候选 (如 `CopyProbe(int)`) 同为 Inexact，被调用点的
        // 「同元数取第一个」回退按声明顺序抢先 -> 静默调了错函数。
        ParamArgRank::Exact
    } else if !a_is_lvalue && ref_binds_identity(p, a, /*want_lref=*/ false) {
        // D131: **右值**实参绑到 `T&&` 也是 identity。这一臂与上一臂互斥，保证移动
        // 构造 (`T(&&)`) 对右值仍拿到 Exact、不会被新变 Exact 的拷贝构造 (`const T&`，
        // 只在左值臂 fire) 抢先 —— 否则会把 `LabelText(LabelText&&)` 挤成浅拷贝，
        // 析构时 double-free (实测 `deferred_member_lookup` SIGSEGV)。
        ParamArgRank::Exact
    } else if cv_only_added(p, a) {
        ParamArgRank::Qualify
    } else {
        ParamArgRank::Inexact
    }
}

/// 引用形参 `p` 对**非引用**对象实参 `a` 是否为 identity 绑定 —— 去掉引用层的
/// cv 后所指类型与被绑实参类型相同 (`**to == a`)。`want_lref` 选左值引用
/// (`T&`/`const T&`) 还是右值引用 (`T&&`)；两者只认自己的引用形态，绝不互易。
fn ref_binds_identity(p: &CxxType, a: &CxxType, want_lref: bool) -> bool {
    let to = match (p, want_lref) {
        (CxxType::LValueRef { to, .. }, true) | (CxxType::RValueRef { to, .. }, false) => to,
        _ => return false,
    };
    !matches!(a, CxxType::LValueRef { .. } | CxxType::RValueRef { .. }) && **to == *a
}

/// 一个候选对整条实参序列的等级 = 各参数里**最差**的一档; 元数不同直接 `Inexact`
/// (元数回退仍由调用点最后一档负责, 与今天一致)。
fn rank_candidate_params(
    params: &[CxxType],
    arg_tys: &[CxxType],
    arg_is_lvalue: &[bool],
) -> ParamArgRank {
    if params.len() != arg_tys.len() || arg_is_lvalue.len() != arg_tys.len() {
        return ParamArgRank::Inexact;
    }
    params
        .iter()
        .zip(arg_tys.iter().zip(arg_is_lvalue.iter()))
        .map(|(p, (a, &lval))| rank_param_arg(p, a, lval))
        .max()
        .unwrap_or(ParamArgRank::Exact)
}

/// D87: 按一个指针/引用值的类型判定它所指的对象是否 const。
///
/// 它是「所指 cv」进类型层之后才能问的问题, 也是 [`cv_only_added`] 之外唯一
/// 需要读 `to_cv` 的消费点 (成员重载的 `this` 限定)。挂在第二消费边上而不是
/// 各调用点自己拼: `p->f()` / `(*p).f()` / `pp->f()` 都走这一个谓词。
///
/// 所指仍是指针/引用时返回 `false`: 那位 `to_cv` 属于那个**指针对象自身**
/// (`S * const *pp` 的 `*pp` 是个 const 指针而不是 const 类对象), 不是成员调用的
/// 隐式对象; 再下一层解引用会带着自己的类型重进本谓词, 由那一层的 `to_cv` 定夺。
fn denoted_object_is_const(ty: &CxxType) -> bool {
    let (to_cv, to) = match ty {
        CxxType::Pointer { to_cv, to }
        | CxxType::LValueRef { to_cv, to }
        | CxxType::RValueRef { to_cv, to } => (*to_cv, to),
        _ => return false,
    };
    !matches!(
        &**to,
        CxxType::Pointer { .. } | CxxType::LValueRef { .. } | CxxType::RValueRef { .. }
    ) && to_cv.is_const
}

/// D270 [expr.prim.id.qual]/2 + [class.static.data]/1: 一个**限定名** `C::m`
/// (C 可以是普通类、也可以是一个 template-id `Tpl<Args>` 实例化的那个类) 指着
/// 类作用域里唯一实体时的三种结局。
///
/// 为什么不是 `Option`: 「查不到」与「查到了但它根本不能这么用」是两件不同的事。
/// 前者调用方要原样落回自己既有的诊断 (绝不猜一个身份); 后者是**程序本身**非法 ——
/// g++ 在 `gcc/cp/call.cc:12191` 发 `cannot call member function %qD without
/// object`, dcc 也必须硬错, 而不是降级成「找不到」继续往上翻作用域链。
#[derive(Debug, Clone)]
enum ClassScopeMember {
    /// 唯一候选且是**静态**成员: 给出那个符号和它的类型 (无 `this`)。
    Static(SymbolId, CxxType),
    /// 唯一候选, 但它是**非静态**成员 —— 限定名合法地指着它, 只是没有对象就不能用。
    NonStatic(SymbolId),
    /// 此刻给不出可信答案: 类作用域里没有这个名字、同名候选不止一个 (重载集)、
    /// 或候选不是值实体 (嵌套类型名 / 模板名)。调用方必须落回原有路径。
    Unknown,
}

impl Sema {
    /// 创建新的语义分析器，包含一个全局作用域。
    pub fn new() -> Self {
        let mut scopes = Vec::new();
        let global = Scope::new(ScopeId(0), ScopeKind::Global, None);
        scopes.push(global);
        let global_scope = ScopeId(0);
        let mut result = Self {
            symbols: Vec::new(),
            scopes,
            current_scope: global_scope,
            global_scope,
            class_infos: Vec::new(),
            hir: HirTranslationUnit::new(),
            current_class: None,
            current_fn_sym: None,
            pending_friend_defs: HashMap::new(),
            current_fn_is_const: false,
            static_local_counter: 0,
            range_for_counter: 0,
            func_temps: Vec::new(),
            temp_counter: 0,
            enum_constant_values: HashMap::new(),
            static_const_values: HashMap::new(),
            pending_static_const_folds: Vec::new(),
            layout_probe: std::cell::RefCell::new(None),
            deduce_ret: None,
            deduced_ret_undefined: Vec::new(),
            bitfield_widths: HashMap::new(),
            declared_aligns: HashMap::new(),
            global_var_inits: HashMap::new(),
            noexcept_pos: HashSet::new(),
            noexcept_neg: HashSet::new(),
            has_user_ctor: HashSet::new(),
            has_user_dtor: HashSet::new(),
            out_of_class_ctor_defs: HashSet::new(),
            out_of_class_dtor_defs: HashSet::new(),
            class_decls_by_name: HashMap::new(),
            dtor_frames: Vec::new(),
            // Stage 8: 模板迁入 sema
            templates: crate::cpp::template::TemplateRegistry::default(),
            template_anchor: HashMap::new(),
            current_template_params: Vec::new(),
            template_def_params: Vec::new(),
            instantiation_worklist_items: Vec::new(),
            odr_used: HashSet::new(),
            cache_hit_count: 0,
            cache_miss_count: 0,
            deferred_instance_members: Vec::new(),
            deferred_member_syms: HashSet::new(),
            defer_pending_bodies: false,
        };

        // 注册 C++ runtime symbols（如 dccpp_dur_free, __dcc_eh_throw 等）
        // 这些符号由运行时提供实现，需要作为 extern 函数注册
        use crate::cpp::runtime::CxxRuntimeSymbol;

        // 显式切换到 global scope 再注册 symbols
        let old_scope = result.current_scope;
        result.current_scope = result.global_scope;

        for sym in &[
            CxxRuntimeSymbol::ChronoDurFree,
            CxxRuntimeSymbol::ChronoTpFree,
            CxxRuntimeSymbol::ChronoSysClockNow,
            CxxRuntimeSymbol::ChronoSteadyClockNow,
            CxxRuntimeSymbol::ChronoHrClockNow,
        ] {
            let name = sym.name().to_string();
            // 创建一个简化的函数类型：ret=void*, params=[] (真实参数将在后续推导)
            let fn_ty = CxxType::Function {
                ret: Box::new(CxxType::ptr(Box::new(CxxType::Integer {
                    bits: 8,
                    signed: false,
                }))),
                params: vec![],
                is_const: false,
                is_volatile: false,
                ref_qual: None,
            };
            // let's just add it without logging for now
            result.add_symbol(name.clone(), CxxSymbolKind::Function, fn_ty, Access::Public);
        }

        // 恢复之前的 scope
        result.current_scope = old_scope;

        result
    }

    // --- scope 管理 ---

    pub fn global_scope(&self) -> ScopeId {
        self.global_scope
    }

    pub fn current_scope(&self) -> ScopeId {
        self.current_scope
    }

    /// 推入新作用域并设为当前
    pub fn push_scope(&mut self, kind: ScopeKind) -> ScopeId {
        let id = ScopeId(self.scopes.len());
        let scope = Scope::new(id, kind, Some(self.current_scope));
        self.scopes.push(scope);
        self.current_scope = id;
        id
    }

    /// 推进一个**带名字**的命名空间作用域。
    ///
    /// 与 `push_scope(ScopeKind::Namespace)` 的区别只在于把名字先记在作用域上,
    /// 供后续限定名推导使用; 传 `None` (匿名命名空间) 时行为完全相同。
    pub fn push_namespace_scope(&mut self, name: Option<&str>) -> ScopeId {
        let id = self.push_scope(ScopeKind::Namespace);
        if let Some(s) = self.scopes.get_mut(id.0) {
            s.ns_name = name.map(|n| n.to_string());
        }
        id
    }

    /// Find a namespace scope by its name path (e.g., "std" or "std::pmr")
    ///
    /// 以前是个恒返回 None 的 TODO 桩, 于是所有 ADL 候选收集实际上为空:
    /// 只靠 ADL 找到的名字 (`width(p)` 这类) 直接报 `undeclared identifier`。
    /// 现在按限定名路径段的同一口径逐段解析 ([namespace.memdef]/1): 名字命中
    /// `Namespace` 符号后取它自己的 `scope` 作为下一段的查找作用域。
    fn find_namespace_scope(&self, ns_path: &str) -> Option<ScopeId> {
        let mut scope = self.global_scope;
        for part in ns_path.split("::") {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let next = self
                .lookup_qualified(scope, part)
                .into_iter()
                .find_map(|s| {
                    self.get_symbol(s).and_then(|sym| match sym.kind {
                        CxxSymbolKind::Namespace => Some(sym.scope),
                        _ => None,
                    })
                })?;
            scope = next;
        }
        Some(scope)
    }

    /// 进入 (或**重开**) 一个命名空间作用域。
    ///
    /// [namespace.def]/2: 同名命名空间的多次定义是同一实体的再次打开, 必须复用
    /// 已登记的命名空间符号和它的作用域。否则每个 `namespace std { ... }`
    /// (来自 `<cstdio>` / `<typeinfo>` / ...) 都会造一个新符号与新作用域, 而
    /// 限定名解析只会用到第一个符号的作用域 —— 实测 `std::type_info` 因此
    /// 永远查不到, `typeid` 结果类型悄悄退化成 `void*`, `typeid(x).name()`
    /// 一整个类别的写法都不可降级。
    ///
    /// 返回 `(作用域, 是否为重开)`: 重开时调用方结束须恢复 `current_scope`,
    /// 而不是 `pop_scope` (作用域没进栈)。
    fn enter_namespace(&mut self, name: Option<&str>) -> (ScopeId, bool) {
        if let Some(ns_name) = name {
            let existing = self
                .lookup_qualified(self.current_scope, ns_name)
                .into_iter()
                .find(|&s| {
                    matches!(self.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Namespace))
                });
            if let Some(sym) = existing {
                let scope = self
                    .get_symbol(sym)
                    .map(|s| s.scope)
                    .unwrap_or(self.current_scope);
                self.current_scope = scope;
                return (scope, true);
            }
            let ns_sym = self.add_symbol(
                ns_name.to_string(),
                CxxSymbolKind::Namespace,
                CxxType::Void,
                Access::Public,
            );
            let ns_scope = self.push_namespace_scope(Some(ns_name));
            if let Some(sc) = self.scopes.get_mut(ns_scope.0) {
                sc.owner_symbol = Some(ns_sym);
            }
            if let Some(sy) = self.symbols.get_mut(ns_sym.0) {
                sy.scope = ns_scope;
            }
            return (ns_scope, false);
        }
        (self.push_namespace_scope(None), false)
    }

    /// 弹出作用域（返回父作用域）
    pub fn pop_scope(&mut self) -> Option<ScopeId> {
        let current = &self.scopes[self.current_scope.0];
        let parent = current.parent;
        if let Some(p) = parent {
            self.current_scope = p;
        }
        parent
    }

    // --- symbol 管理 ---

    /// 计算 namespace 内符号的 linkage name（`ns1_ns2_name` 形式）。
    /// 类成员跳过（由 lower_ir 专门处理 mangling）。
    ///
    /// 【函数作用域的名字没有 linkage】(C++ [basic.link]: 块作用域且未声明
    /// `static` 的名字无 linkage, 不可被其它作用域引用)。形参 / 局部变量 /
    /// 匿名临时量都登记在 Function/Block 作用域里, 必须不拿前缀链接名:
    /// lower_ir 以「`linkage_name` 是 Some」为【静态存储对象】的唯一判据
    /// (`HirExprKind::Local` 分支), 一旦给形参/局部发了前缀名, `src` 会被
    /// 降级成 `*(&std_views_src)` —— 读一个从未写入的槽, <ranges> 夹具里
    /// `filter_view(dccpp_view* src, int (*pred)(int))` 的形参就成了垃圾
    /// 指针, 传进 `dccpp_view_filter_int` 即 SIGSEGV。
    /// 函数局部 `static` 变量在 `CppStmt::StaticLocal` 里显式登记为全局作用域
    /// 并赋 `__dcc_static_<n>` 链接名, 不依赖本函数。
    /// [basic.link]/5: **匿名命名空间**内的名字有内部链接。
    ///
    /// 沿当前作用域链上溯, 命中任一 `Namespace` 且 `ns_name == None` 即为匿名
    /// (`Scope::ns_name` 只在 [`Sema::push_namespace_scope`] 里写, 而它的全部调用点
    /// 中只有匿名命名空间传 `None`, 所以 `None` 是可靠判据)。
    ///
    /// 局限 (**登记, 不假装做完**): 判据看的是**当前作用域链**, 所以「匿名命名空间
    /// 里的类的类外定义」(`namespace { struct S { int f(); }; }  int S::f() {}`)
    /// 拿不到内部链接 —— 到定义那一跳当前作用域已回到全局。补全它需要由类符号的
    /// 作用域反查 (而不是从现在的作用域推), 属独立一步; 实测 libcpp / gcc 语料里
    /// `namespace {` 的出现次数为 0, 且这一位的缺失后果是「多一份强符号」而不是
    /// 错值, 故此处按现状并留注释。
    fn unnamed_namespace_linkage(&self) -> CxxLinkage {
        let mut scope = Some(self.current_scope);
        while let Some(sid) = scope {
            let sc = &self.scopes[sid.0];
            if sc.kind == ScopeKind::Namespace && sc.ns_name.is_none() {
                return CxxLinkage::Internal;
            }
            scope = sc.parent;
        }
        CxxLinkage::External
    }

    fn compute_linkage_name(&self, name: &str, kind: CxxSymbolKind) -> Option<String> {
        if matches!(
            kind,
            CxxSymbolKind::Field
                | CxxSymbolKind::Method
                | CxxSymbolKind::Constructor
                | CxxSymbolKind::Destructor
        ) {
            return None;
        }
        // 从当前作用域向上收集 namespace 前缀
        let mut ns_parts: Vec<String> = Vec::new();
        let mut scope = Some(self.current_scope);
        while let Some(sid) = scope {
            let s = &self.scopes[sid.0];
            // 函数/块作用域内声明的名字: 无 linkage。
            if matches!(s.kind, ScopeKind::Function | ScopeKind::Block) {
                return None;
            }
            if s.kind == ScopeKind::Namespace {
                if let Some(owner) = s.owner_symbol {
                    if let Some(sym) = self.symbols.get(owner.0) {
                        if !sym.name.is_empty() {
                            ns_parts.push(sym.name.clone());
                        }
                    }
                }
            }
            scope = s.parent;
        }
        ns_parts.reverse();
        if ns_parts.is_empty() {
            // 文件作用域 (全局) 变量: 链接名就是其本身的名字 (Itanium 下
            // 具命名空间的全局对象不做 mangling)。此前返回 None 会让
            // lower_ir 把 `HirExprKind::Local/Global(变量)` 当成自动栈槽:
            // 写只留在 SSA 重绑定里 (静默丢失持久性), 读直接报
            // "local variable not found" —— 构造/析构期虚派发夹具这类
            // 用文件作用域探针变量的夹具无法编译。
            if kind == CxxSymbolKind::Variable
                && self.scopes.get(self.current_scope.0).map(|s| s.kind) == Some(ScopeKind::Global)
            {
                return Some(name.to_string());
            }
            None
        } else {
            Some(ns_parts.join("_") + "_" + name)
        }
    }

    /// 创建新符号并加入当前作用域
    pub fn add_symbol(
        &mut self,
        name: String,
        kind: CxxSymbolKind,
        ty: CxxType,
        access: Access,
    ) -> SymbolId {
        let id = SymbolId(self.symbols.len());
        let scope = self.current_scope;
        let linkage_name = self.compute_linkage_name(&name, kind);
        let sym = CxxSymbol {
            id,
            name: name.clone(),
            kind,
            ty,
            owner: None,
            access,
            linkage_name,
            scope,
            is_volatile: false,
            is_const: false,
            is_static: false,
            // 新建符号一律从 `External` 起步: 链接性是同一条声明/定义的
            // **合并**结果, 只有 build_function 那一个落点 (它按 [basic.link]/6
            // 做 join), 在这里预置会把「还没有任何声明说过 static」当成已经说过。
            linkage: CxxLinkage::External,
        };
        self.symbols.push(sym);
        self.scopes[scope.0].add_symbol(name, id);
        id
    }

    /// 获取符号引用
    pub fn get_symbol(&self, id: SymbolId) -> Option<&CxxSymbol> {
        self.symbols.get(id.0)
    }

    /// 获取符号的可变引用
    pub fn get_symbol_mut(&mut self, id: SymbolId) -> Option<&mut CxxSymbol> {
        self.symbols.get_mut(id.0)
    }

    /// 设置符号的 owner（用于成员函数、字段等）
    pub fn set_owner(&mut self, sym: SymbolId, owner: SymbolId) {
        if let Some(s) = self.symbols.get_mut(sym.0) {
            s.owner = Some(owner);
        }
    }

    /// 设置符号的 owner（别名，测试/调用方命名习惯）
    pub fn set_symbol_owner(&mut self, sym: SymbolId, owner: SymbolId) {
        self.set_owner(sym, owner);
    }

    /// 获取整个符号表（按 id 索引）
    pub fn symbols(&self) -> &[CxxSymbol] {
        &self.symbols
    }

    /// M54: 全局变量的静态初始化表达式表 (供 native 发射端取用)。
    pub fn global_var_inits(&self) -> &HashMap<SymbolId, CppExpr> {
        &self.global_var_inits
    }

    /// M54: 判定本条全局变量声明是否是当前作用域里已有变量的**重声明**。
    ///
    /// [basic.def]/[dcl.array]: `extern char ea[];` 与 `char ea[3] = {...};`
    /// 是同一个对象的声明与定义。旧实现给每条声明各建一个 SymbolId, 名字
    /// 查找取**先声明**的那个 —— 先声明若是不完整数组 (边界记 0),
    /// `ea[1]` 就报"subscripted value is not an array or pointer", 且静态
    /// 对象发射按 0 长度分配存储。这里复用已有符号, 并回传是否需要用
    /// 本条的完整类型去**补齐**它。
    ///
    /// 只在两种形态下复用: 类型完全相同, 或已有类型是不完整数组而本条给出
    /// 真实边界。其他情形 (类型冲突 = 程序本身 ill-formed, GCC 报
    /// conflicting declaration; 本条反而更不完整) 保持旧行为: 另建符号。
    fn global_var_redeclaration(&self, name: &str, ty: &CxxType) -> Option<(SymbolId, bool)> {
        let syms = self.scopes[self.current_scope.0].lookup_local(name)?;
        for &sid in syms {
            let existing = &self.symbols[sid.0];
            if !matches!(existing.kind, CxxSymbolKind::Variable) {
                continue;
            }
            let same = existing.ty == *ty;
            let completes = match (&existing.ty, ty) {
                (CxxType::Array(old_inner, None), CxxType::Array(new_inner, Some(n))) => {
                    *n > 0 && **old_inner == **new_inner
                },
                _ => false,
            };
            if same {
                return Some((sid, false));
            }
            if completes {
                return Some((sid, true));
            }
        }
        None
    }

    // --- name lookup ---

    /// 非限定名字查找: 从当前作用域向上查找
    pub fn lookup_unqualified(&self, name: &str) -> Vec<SymbolId> {
        let mut scope = Some(self.current_scope);
        while let Some(sid) = scope {
            let s = &self.scopes[sid.0];
            if let Some(syms) = s.lookup_local(name) {
                return syms.to_vec();
            }
            scope = s.parent;
        }
        // [basic.lookup.unqual]/1 叠加 [class.member.lookup]/1: 成员函数体 (及
        // 类内初始值等 complete-class context) 里的非限定名字, 词法链找不到时还
        // 必须在**当前类及其全部基类 (含虚基、沿链逐层)** 中查找 —— 语义上等价
        // 于隐式 `this->name`。上面的作用域链已经跳过类作用域本身 (本类成员
        // 在那里命中), 故本回退真正补上的是**基类链**那一段。
        // 实测缺口: `class Der : public Mid { int call_it() { return prot(); } }`,
        // `prot` 属于基类 `Base` → 旧行为直接报 `undeclared identifier: prot`。
        let class_id = match self.current_class {
            Some(c) => c,
            None => return Vec::new(),
        };
        let (syms, _ambiguous) = self.lookup_in_class(class_id, name);
        syms
    }

    /// 限定名字查找: 在指定类/命名空间作用域内查找
    pub fn lookup_qualified(&self, scope_id: ScopeId, name: &str) -> Vec<SymbolId> {
        let s = &self.scopes[scope_id.0];
        s.lookup_local(name).map(|v| v.to_vec()).unwrap_or_default()
    }

    /// 名字能否作为限定名的路径段 (即持有自己作用域的 namespace / class / enum)。
    fn is_scope_owning_name(&self, sym: SymbolId) -> bool {
        matches!(
            self.get_symbol(sym).map(|s| s.kind),
            Some(CxxSymbolKind::Namespace) | Some(CxxSymbolKind::Class) | Some(CxxSymbolKind::Enum)
        )
    }

    /// 解析限定名**单个路径段**的候选符号。
    ///
    /// 首段 (`first == true`) 按 [basic.lookup.qual] 从当前作用域向外做普通
    /// 非限定查找 (只接受 namespace / class / enum 这类持有作用域的名字),
    /// 向外无结果时回落到全局作用域; 后续段只在已解析作用域 `scope` 内查找。
    fn lookup_qualifier_segment(&self, scope: ScopeId, part: &str, first: bool) -> Vec<SymbolId> {
        if !first {
            return self.lookup_qualified(scope, part);
        }
        let outward: Vec<SymbolId> = self
            .lookup_unqualified(part)
            .into_iter()
            .filter(|&s| self.is_scope_owning_name(s))
            .collect();
        if outward.is_empty() {
            self.lookup_qualified(scope, part)
        } else {
            outward
        }
    }

    /// `path::name` 是否指向一个类。用于 `ns::T(args...)` 形式的临时量构造。
    fn resolve_qualified_class_symbol(&self, path: &[String], name: &str) -> Option<SymbolId> {
        let mut scope = self.global_scope();
        for (idx, part) in path.iter().enumerate() {
            let syms = self.lookup_qualifier_segment(scope, part, idx == 0);
            let mut next = None;
            for &s in &syms {
                if let Some(sym) = self.get_symbol(s) {
                    if matches!(sym.kind, CxxSymbolKind::Class | CxxSymbolKind::Namespace) {
                        next = Some(sym.scope);
                        break;
                    }
                }
            }
            scope = next?;
        }
        self.lookup_qualified(scope, name)
            .into_iter()
            .find(|&s| matches!(self.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Class)))
    }

    /// GCC `-fbuiltin` 语义: 普通名字查找彻底失败时, 把常用 C 库函数
    /// (`memcpy` / `memset` / `strlen` / `malloc` ...) 作为隐式内置声明登记进
    /// **全局作用域** 并返回该符号。
    ///
    /// 单一真源是 [`crate::cpp::builtins::BUILTIN_LIBC_FUNCS`]; 本函数只负责
    /// "查表 + 登记", 不含任何按夹具/按调用点的特判。
    ///
    /// 惰性登记 (而非在 `Sema::new()` 里预注入) 的原因:
    ///   1. 显式声明 (如 `<cstring>` 的 `extern "C"` 原型) 永远优先命中, 不会
    ///      出现两套同名符号争抢 overload set 首位;
    ///   2. 不移动既有符号的 SymbolId / ClassId (二者共用同一索引空间)。
    pub fn declare_builtin_if_known(&mut self, name: &str) -> Option<SymbolId> {
        let bf = crate::cpp::builtins::lookup(name)?;
        // 已经存在同名全局符号 (显式声明在后/前) -> 直接复用, 不重复登记
        let existing = self.lookup_qualified(self.global_scope, name);
        if let Some(&sym) = existing.first() {
            return Some(sym);
        }
        let ty = crate::cpp::builtins::cxx_signature(bf);
        // 内置函数一律挂在全局作用域 + C 链接 (不被当前 namespace 前缀污染)
        let saved = std::mem::replace(&mut self.current_scope, self.global_scope);
        let sym = self.add_symbol(name.to_string(), CxxSymbolKind::Function, ty, Access::Public);
        self.current_scope = saved;
        Some(sym)
    }

    /// 枚举常量的编译期值 (若已登记)。测试与诊断用。
    pub fn enum_constant_value(&self, sym: SymbolId) -> Option<i128> {
        self.enum_constant_values.get(&sym).copied()
    }

    /// 一个名字是否**按类名**解析出来 (限定常量访问的左侧)。
    ///
    /// 取值一律走 [`Self::lookup_unqualified`] 的作用域链, 只在候选里挑 `Class`
    ///  kinds: 这是限定常量访问唯一的类名入口, `Cls::m` / `box<int>::v` /
    /// 成员初值里的 `traits<T>::s` 三处都问同一个问题, 不该各写一份查法。
    fn class_symbol_named(&self, name: &str) -> Option<SymbolId> {
        let direct = self
            .lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(self.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Class)));
        if direct.is_some() {
            return direct;
        }
        // D202 [basic.lookup.qual]/1 + [dcl.typedef]/1: typedef 名一旦指向类, 它就是
        // **同一个类的另一个名字**, 因此可以合法地作限定符前缀
        // (`typedef generic_wide_int <wide_int_storage> wide_int;` 之后的
        // `wide_int::create (precision)`, GCC `wide-int.h:1292`)。
        // 名字→类型只用既有唯一真源 [`Self::resolve_type_symbol_by_name`] (它已负责
        // 展开 TypeAlias 链), 这里不另写一份别名展开, 只问「展开后是不是类」。
        match Self::resolve_type_symbol_by_name(&self.symbols, name)? {
            CxxType::Class(id) => Some(id.as_symbol()),
            _ => None,
        }
    }

    /// D202 [class.static]/2: 限定符是**类**、成员是 **static** 成员时, `Cls::m` 是
    /// 限定名而不是对象成员访问 —— 不生成 `this`, 直接给出那个符号本身。
    ///
    /// 为什么必须在 `Member` 臂上也做: 模板单态化把 `wide_int::create` 的限定符改名成
    /// 实例类名之后, 形状从 `QualifiedAccess` 变成 `Member(Ident(实例名), "create")`,
    /// 而这条臂原先只会 `build_expr(Ident(类名))` ⇒ `identifier '...' is not a value`
    /// (实测 24 只 generator TU 与 23 只 gcc/cp TU 的共同首错就是这个使用点, 函数
    /// `from`)。发射节点与 `QualifiedAccess` 臂对同一事实的选择**逐字一致**
    /// (`HirExprKind::Global`), 于是「写类名」与「写实例名/别名」不可能各走一套语义。
    ///
    /// D270: 「在类作用域里挑那一个静态成员」这一步整块搬进
    /// [`Self::static_member_of_class_scope`], 本函数只负责把**左侧表达式**折成类符号
    /// —— template-id 那一形 (`Tpl<Args>::m`, 左侧压根不是可求值的表达式) 用同一个
    /// 选择函数, 两种书写不可能再各选一个符号。判据逐字不变 (`len != 1` / 非静态 /
    /// 非值实体都回 `None`), 因此 `Member` 臂的既有行为一字未动。
    fn static_member_via_class_qualifier(
        &self,
        obj: &CppExpr,
        name: &str,
    ) -> Option<(SymbolId, CxxType)> {
        let cls = self.class_symbol_of_qualifier(obj)?;
        match self.static_member_of_class_scope(cls, name) {
            ClassScopeMember::Static(sym, ty) => Some((sym, ty)),
            // 其余三形在这里**维持原样返回 None**: `Member` 臂的下一条路径要靠
            // `build_expr(obj)` 给出「左侧不是一个值」的既有诊断, 而非静态成员的
            // 硬错由 `TplStaticAccess` 臂那一侧统一发 (那里左侧是 template-id,
            // 不可能被误当成对象表达式)。
            _ => None,
        }
    }

    /// D270: 类作用域里「**这个限定名指着的那个静态成员**」的唯一选择真源。
    ///
    /// 名字查找只走 [`Self::lookup_in_class`] 这一座桥 ([class.member.lookup]/2:
    /// 先在类自身, 再沿基类链; 多条基类路径给出不同实体时它是 `ambiguous`), 因此
    /// 「写类名 `C::m`」「写实例名 `__dcc_template_C_int::m`」「写 template-id
    /// `C<int>::m`」三种书写必然选中同一个符号 —— 这正是 D202/D204 反复要求的单源性:
    /// 过去只有前两种写法认得 (它们都落在 `Member` 臂上), 第三种写法到了
    /// `TplStaticAccess` 臂只能问 `lookup_unqualified`, 而类作用域的成员**不可能**
    /// 出现在非限定作用域链上, 于是 `gcc/is-a.h:213` 的 `is_a_helper<T *>::test (p)`
    /// (以及 `:208` 的 `::cast`) 整族静态成员调用一律报
    /// `undeclared tpl static access: test`。
    ///
    /// `Unknown` 的三种情形**都不许猜**:
    ///   * 重载集 (`syms.len() > 1`): 本函数站在**被调表达式**的位置上, 手上没有实参
    ///     类型, 做不了 [over.match.funcs] 的重载决议; 而下游 `Call` 臂的
    ///     [`Self::refine_free_function_overload`] 只认 `kind == Function`, 对 Method
    ///     符号原样返回 —— 在那里挑第一个候选就是静默绑错实现 (两支函数体不同 ⇒ 静默
    ///     错值)。落回调用方原有路径, 让程序如实失败。
    ///   * 候选是类型名 (嵌套类 / typedef): 那是 [expr.type.conv] 的另一条语义
    ///     (`native.rs` 的 `called_type_member_name` 已就地处理), 不是值。
    ///   * `lookup_in_class` 报歧义 (菱形/多基类同名): 交回调用方, 由其给出既有诊断。
    fn static_member_of_class_scope(&self, cls: SymbolId, name: &str) -> ClassScopeMember {
        let (syms, ambiguous) = self.lookup_in_class(ClassId::from(cls), name);
        if std::env::var("DCC_SEMA_TRACE").is_ok() {
            // `Unknown` 有四条互不相干的原因 (类里没这个名字 / 重载集 / 歧义基类链 /
            // 候选是类型名), 修法各不相同 —— 不分清就只能整文件二分。
            eprintln!(
                "[sema-trace] CLSSCOPE cls={} name={} amb={} cands=[{}]",
                self.get_symbol(cls).map(|s| s.name.clone()).unwrap_or_default(),
                name,
                ambiguous,
                syms.iter()
                    .filter_map(|s| self
                        .get_symbol(*s)
                        .map(|i| format!("{}:{:?}:st={}", i.name, i.kind, i.is_static)))
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        if ambiguous || syms.len() != 1 {
            return ClassScopeMember::Unknown;
        }
        let m = syms[0];
        let Some(s) = self.get_symbol(m) else {
            return ClassScopeMember::Unknown;
        };
        // 值实体只有这三类 ([class.mem]/1 的两个声明空间: 类型名不在此列)。
        let is_value_entity = matches!(
            s.kind,
            CxxSymbolKind::Method | CxxSymbolKind::Variable | CxxSymbolKind::Field
        );
        if !is_value_entity {
            return ClassScopeMember::Unknown;
        }
        if !s.is_static {
            return ClassScopeMember::NonStatic(m);
        }
        ClassScopeMember::Static(m, s.ty.clone())
    }

    /// D270 [expr.prim.id.qual]/2: 非静态成员**不能**被限定名当值使用 —— 诊断口径与
    /// g++ 一致 (`gcc/cp/call.cc:12191`: `cannot call member function %qD without
    /// object`); [class.mfct.non-static]/2 明写非静态成员函数「没有对象不得被调用」。
    /// 这是**程序本身**的错误, 绝不落回「找不到」再去搜别的作用域 (那里可能真的
    /// 搜到一个同名无关实体, 那就是静默绑错)。
    fn non_static_member_via_tpl_qualifier(
        &self,
        name: &str,
        member: &str,
        sym: SymbolId,
    ) -> String {
        let kind_word = match self.get_symbol(sym).map(|s| s.kind) {
            Some(CxxSymbolKind::Method) => "member function",
            Some(CxxSymbolKind::Field) | Some(CxxSymbolKind::Variable) => "non-static data member",
            _ => "member",
        };
        format!(
            "cannot use {} '{}::{}' without an object: the qualified-id names a \
             non-static member of the template instantiation",
            kind_word, name, member
        )
    }

    /// D286 [over.match.funcs]/1 + [class.member.lookup]/1: 被调表达式**解析失败**那一支
    /// 里, 认「限定名指着类作用域里一个静态成员函数的重载集」这一形, 用已经建好的实参
    /// 节点做一次真正的可行性决议。
    ///
    /// 为什么必须站在「实参已建好」的位置上: 被调表达式本身看不到实参类型, D270 因此在
    /// 那一格明写「不许猜」。真源形状确实要这一位: `gcc/rtl.h:963` 与 `:971` 给同一枚
    /// `is_a_helper <rtx_jump_table_data *>::test` 提供了 `test (rtx)` 与
    /// `test (rtx_insn *)` 两条类外特化, 任选其一就是静默调错实现。
    ///
    /// 判据全部复用既有真源 (`lookup_in_class` 求候选、`pick_best_candidate` 做决议,
    /// 与 ADL 那一支同一个决议器)。选不出 (0 枚可行 / 平局) 返回 None, 由调用方原样报出
    /// 既有诊断 —— 不新增「猜一个」的路径, 也绝不重复建实参节点 (双份临时量析构)。
    fn static_member_overload_from_args(
        &mut self,
        callee: &CppExpr,
        hir_args: &[HirExprId],
    ) -> Option<HirExprId> {
        let (cls, member) = match callee {
            CppExpr::Member(obj, m) | CppExpr::PtrMember(obj, m) => {
                (self.class_symbol_of_qualifier(obj)?, m.clone())
            },
            CppExpr::TplStaticAccess {
                name,
                args,
                member,
            } => {
                let cls = *self.template_instance_class_symbols(name, args).first()?;
                (cls, member.clone())
            },
            _ => return None,
        };
        let (syms, ambiguous) = self.lookup_in_class(ClassId::from(cls), &member);
        if ambiguous || syms.len() < 2 {
            return None;
        }
        // 只放行「静态成员函数重载集」。单候选那一形归 D270 的
        // `static_member_of_class_scope`; 非静态成员与静态数据成员仍由它各自的
        // 如实诊断/落回路径负责, 这里不替它们开门 (那两条各自的红线见其注释)。
        let cands: Vec<SymbolId> = syms
            .into_iter()
            .filter(|s| {
                self.get_symbol(*s)
                    .map(|i| matches!(i.kind, CxxSymbolKind::Method) && i.is_static)
                    .unwrap_or(false)
            })
            .collect();
        if cands.len() < 2 {
            return None;
        }
        let arg_tys = self.arg_type_list(hir_args);
        let arg_lv = self.arg_is_lvalue_list(hir_args);
        let chosen = self.pick_best_candidate(&cands, &arg_tys, &arg_lv)?;
        let ty = self.get_symbol(chosen)?.ty.clone();
        // 静态成员函数无 `this` ([class.static.mdecl]/1) ⇒ `Global(sym)`, 与 D270 同一形状。
        Some(self.add_expr(HirExprKind::Global(chosen), ty))
    }

    /// 一个符号是否是**编译期整数常量**: 枚举量或类内 static const/constexpr 成员。
    ///
    /// 两者走同一张「常量表」口径: 限定名 `Cls::value`、基类链上溯、裸名三者
    /// 必须读到同一个数, 不能各自实现一份取值逻辑。
    fn class_const_value(&self, sym: SymbolId) -> Option<i128> {
        self.enum_constant_values
            .get(&sym)
            .copied()
            .or_else(|| self.static_const_values.get(&sym).copied())
    }

    /// 类作用域里**已知**的编译期常量 (枚举量 + 已登记的静态常量成员), 用作
    /// 后续成员初值的求值环境 ([class.mem]: 类内初值看得见同类先前声明的常量,
    /// 如 `static const int N = 7; static const int M = N * 2;`)。
    fn class_scope_const_env(&self, scope: ScopeId) -> HashMap<String, i128> {
        let mut env = HashMap::new();
        let s = &self.scopes[scope.0];
        for (name, syms) in &s.symbols {
            for &sym in syms {
                if let Some(v) = self.class_const_value(sym) {
                    env.insert(name.clone(), v);
                    break;
                }
            }
        }
        env
    }

    /// template-id (`Box<int>` / `wi::int_traits<generic_wide_int<storage>>`) 指向的
    /// **实例类符号候选表** (按优先级、去重)。
    ///
    /// 「模板名 + 实参表 → 那个类」在 sema 里只此一处: 登记名走唯一真源
    /// [`TemplateRegistry::instance_class_name`] (归一限定名、折叠依赖子式、补默认
    /// 实参、再查实例缓存), 作用域解析走既有的 [`Self::resolve_qualified_class_symbol`]
    /// / [`Self::class_symbol_named`] 三件套。[temp.arg.class] 里「函数式构造」
    /// (`Box<int>(3, 4)`) 与「静态成员访问」(`is_pointer<int*>::value`) 问的是
    /// 同一个事实, 因此两者都只问这里, 不再各算一遍名字。
    ///
    /// 之所以是「候选表」而不是单个符号: 缓存未命中时公式名
    /// ([`crate::cpp::template::instantiated_class_name`]) 仍可能对应一份已登记的
    /// 实例类 (D196 记的就是这两条名字来源不一致导致的落空), 查常量的调用方要能
    /// 逐个试; 而取「哪一个类」的调用方用首个。
    ///
    /// **只查不造**: 表空 = 此刻还没有实例 ([temp.inst]/2 的惰性), 调用方必须如实
    /// 报错, 绝不退化成主模板或「猜一个」。
    fn template_instance_class_symbols(
        &self,
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
    ) -> Vec<SymbolId> {
        self.template_instance_class_symbols_at(&[], name, args)
    }

    /// [`Self::template_instance_class_symbols`] 的「**已走平作用域**」版。
    ///
    /// `ns_prefix` 是调用方在到达这个 template-id 之前已经解析出来的
    /// nested-name-specifier 段 (`ns::tr<X>::m` 的 `ns`、`a::b::T<…>::m` 的 `a::b`)。
    /// [basic.lookup.qual]/1 要求后续段只在**已解析的作用域内**找, 而单态化产物正落在
    /// 那条特化声明所在的作用域里 (`merge_instantiated` 的 D172 下沉), 所以这一层必须
    /// 参与搜索 —— 只按裸名 `tr` 去查时它自带的前缀是空的, 于是类符号查不到,
    /// 类外定义报 `unknown class`。
    ///
    /// 搜索顺序 = 名字自带前缀 → 已走平作用域 → 非限定 → 全局, 四条路径产出的都是
    /// **同一个实例缓存里的同一个登记名** (名字仍由 `instance_class_name` 给),
    /// 因此这里放宽的是「在哪儿找」, 不是「找哪个类」。
    fn template_instance_class_symbols_at(
        &self,
        ns_prefix: &[String],
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
    ) -> Vec<SymbolId> {
        let mut insts: Vec<String> = Vec::new();
        if let Some(actual) = self.templates.instance_class_name(name, args) {
            insts.push(actual);
        }
        let formula = crate::cpp::template::instantiated_class_name(name, args);
        if !insts.contains(&formula) {
            insts.push(formula);
        }
        let prefix: Vec<String> = match name.rfind("::") {
            Some(pos) => name[..pos].split("::").map(|s| s.to_string()).collect(),
            None => Vec::new(),
        };
        let mut out: Vec<SymbolId> = Vec::new();
        for inst in &insts {
            let mut found = self.resolve_qualified_class_symbol(&prefix, inst);
            if found.is_none() && !ns_prefix.is_empty() && ns_prefix != prefix {
                found = self.resolve_qualified_class_symbol(ns_prefix, inst);
            }
            let found = found
                .or_else(|| self.class_symbol_named(inst))
                .or_else(|| self.class_symbol_named_at_global(inst));
            if let Some(cls) = found {
                if !out.contains(&cls) {
                    out.push(cls);
                }
            }
        }
        out
    }

    /// 模板实例的静态成员常量 (`is_pointer<int*>::value`) 求值。
    ///
    /// [temp.arg.nontype] + [class.member.lookup]: 类型特征的 `value` 几乎都是
    /// **继承**来的 (`struct is_pointer<T*> : true_type {}`), 所以本类找不到时
    /// 必须沿基类链向上找。
    ///
    /// 名字与作用域的定位见 [`Self::template_instance_class_symbols`] (D196: 唯一
    /// 真源是 `TemplateRegistry::instance_class_name`, 站点是 `gcc/wide-int.h:835`
    /// 的 `wi::int_traits <generic_wide_int <storage>>::is_sign_extended`,
    /// generator 24 只 TU)。
    fn tpl_instance_constant_value(
        &self,
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
        member: &str,
    ) -> Option<i128> {
        for class_sym in self.template_instance_class_symbols(name, args) {
            if let Some(v) = self.class_constant_member(class_sym, member, 0) {
                return Some(v);
            }
        }
        None
    }

    /// 按**全局作用域**查一个类名。这是 [`Self::tpl_instance_constant_value`]
    /// 的最后一道回退: 单态化产物多数落在全局, 但带命名空间前缀的模板其实例
    /// 落在**那个命名空间**里 (见 `InstPoint`), 所以它不能是唯一的一道。
    fn class_symbol_named_at_global(&self, name: &str) -> Option<SymbolId> {
        self.lookup_qualified(self.global_scope(), name)
            .into_iter()
            .find(|&s| matches!(self.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Class)))
    }

    /// 限定名访问 (`Cls::m` / `Ns::Cls::m` / `Outer::Inner::m` / 单态化后的
    /// `Cls<args>::m`) 若是编译期整数常量, 给出统一的 HIR 字面量形态。
    ///
    /// D196: 旧签名是 `(cls_name: &str, member: &str)`, 只能问单段类名, 于是
    /// `wi::int_traits<...>::is_sign_extended` 这种**带命名空间前缀**的限定常量
    /// 在臂外白白落空。现在接收整个左侧表达式, 类名解析统一走
    /// [`Self::class_symbol_of_qualifier`], 取值统一走
    /// [`Self::class_constant_member`] (含基类链) —— 没有第二条查值路径。
    fn qualified_class_constant_expr(&mut self, obj: &CppExpr, member: &str) -> Option<HirExprId> {
        let class_sym = self.class_symbol_of_qualifier(obj)?;
        let value = self.class_constant_member(class_sym, member, 0)?;
        Some(self.const_int_expr(value))
    }

    // ------------------------------------------------------------------
    // D196: 限定类常量 → 编译期整数 (常量折叠的「够得着符号表」那一半)
    // ------------------------------------------------------------------

    /// 把限定名链 (`Ident` / `A::B` / `ns::Cls`) 走平成**不含末段成员名**的段序列。
    ///
    /// 只认「纯名字链」: 一旦出现调用、下标、解引用等真实表达式, 就不是
    /// [basic.lookup.qual] 意义上的限定名, 返回 `None` 交回普通成员访问路径。
    fn qual_name_chain(e: &CppExpr) -> Option<Vec<String>> {
        match e {
            CppExpr::Ident(n) => Some(vec![n.clone()]),
            CppExpr::QualifiedAccess(path, last) => {
                let mut v = path.clone();
                v.push(last.clone());
                Some(v)
            },
            CppExpr::Member(o, m) | CppExpr::PtrMember(o, m) => {
                let mut v = Self::qual_name_chain(o)?;
                v.push(m.clone());
                Some(v)
            },
            _ => None,
        }
    }

    /// 节点是否**形如**一次限定类常量访问 (`Cls::m` / `Ns::Cls::m` / `Cls<args>::m`)。
    ///
    /// 只看形状, 不看能不能取到值 —— 调用方用它区分「这不是类常量」(不推迟) 与
    /// 「这是类常量但依赖的类还不存在」(值得再折一遍), 见
    /// [`Self::pending_static_const_folds`]。
    fn is_qual_const_shape(e: &CppExpr) -> bool {
        matches!(
            e,
            CppExpr::TplStaticAccess { .. } | CppExpr::QualifiedAccess(..)
        ) || matches!(e, CppExpr::Member(o, _) | CppExpr::PtrMember(o, _) if Self::qual_name_chain(o).is_some())
    }

    /// 限定名**左侧**指向的类符号 ([basic.lookup.qual])。
    ///
    /// 单段名走 [`Self::class_symbol_named`]; 多段名 (`ns::Cls`、嵌套 `Outer::Inner`)
    /// 走既有的逐段解析器 [`Self::resolve_qualified_class_symbol`] —— 它已处理
    /// 「首段向外查找 + 后续段限定查找」, 本函数不再写第二套查找规则。
    fn qual_chain_class_symbol(&self, path: &[String]) -> Option<SymbolId> {
        let (cls, prefix) = path.split_last()?;
        if prefix.is_empty() {
            self.class_symbol_named(cls)
        } else {
            self.resolve_qualified_class_symbol(prefix, cls)
        }
    }

    /// 限定名访问的**左侧表达式** (`Cls::m` 里的 `Cls` / `ns::Cls`) 指向的类符号。
    ///
    /// 这是「表达式形状 → 类」的唯一一座桥: `fold_qual_const_node` 与 `build_expr`
    /// 的 `Member` 臂都问它, 于是一处放宽 (`Ns::Cls::m`) 到处生效。
    fn class_symbol_of_qualifier(&self, obj: &CppExpr) -> Option<SymbolId> {
        let path = Self::qual_name_chain(obj)?;
        self.qual_chain_class_symbol(&path)
    }

    /// 一个**限定常量访问节点**的编译期整数值; 取值真源只有两个:
    /// [`Self::tpl_instance_constant_value`] (模板实例, 按 `instantiated_class_name`
    /// 定位) 与 [`Self::class_constant_member`] (含基类链上溯)。
    ///
    /// 覆盖三种语法形态, 它们是同一条规则在不同阶段的写法:
    /// - `CppExpr::TplStaticAccess` —— 单态化**之前**的 `Cls<args>::m`;
    /// - `Member(Ident(instance_name), m)` —— 单态化**之后**的同一访问
    ///   (`replace_template_types_in_expr` 把前者改名成后者);
    /// - `QualifiedAccess(path, m)` / 链式 `Member` —— 普通 `Ns::Cls::m`。
    fn fold_qual_const_node(&self, e: &CppExpr) -> Option<i128> {
        match e {
            CppExpr::TplStaticAccess {
                name,
                args,
                member,
            } => self.tpl_instance_constant_value(name, args, member),
            CppExpr::QualifiedAccess(path, member) => {
                let cls = self.qual_chain_class_symbol(path)?;
                self.class_constant_member(cls, member, 0)
            },
            CppExpr::Member(obj, member) | CppExpr::PtrMember(obj, member) => {
                let cls = self.class_symbol_of_qualifier(obj)?;
                self.class_constant_member(cls, member, 0)
            },
            _ => None,
        }
    }

    /// **带限定类常量能力**的整数常量折叠入口。
    ///
    /// 两步, 各归各的单一真源:
    /// 1. [`cpp_const_eval::prefold_qualified_consts`] 把树里够得着的限定常量访问
    ///    换成 `IntLit` 叶子 (取值走 [`Self::fold_qual_const_node`]);
    /// 2. [`cpp_const_eval::eval_cpp_const`] 照常做算术 —— 它本来就认字面量,
    ///    因此运算符语义仍然只有一份实现。
    ///
    /// 返回 `(值, 是否有「形状对但暂时证不出」的限定常量引用)`。第二位为 `true`
    /// 意味着依赖的类此刻还不存在 (惰性实例化 [temp.inst]/2 的正常后果), 调用方
    /// 可以推迟重折; 为 `false` 则说明这里压根没有类常量引用, 重折也不会变。
    ///
    /// 证不出时返回 `None` 而**不是** `Some(0)`: 与本模块「不猜值」的红线一致。
    fn fold_int_const_qual(
        &self,
        e: &CppExpr,
        env: &HashMap<String, i128>,
    ) -> (Option<i128>, bool) {
        let missing = std::cell::Cell::new(false);
        let mut rewritten = e.clone();
        crate::cpp::cpp_const_eval::prefold_qualified_consts(&mut rewritten, &|node| {
            match self.fold_const_subnode(node) {
                Some(v) => Some(v),
                None => {
                    if Self::is_qual_const_shape(node) {
                        missing.set(true);
                    }
                    None
                },
            }
        });
        let v = crate::cpp::cpp_const_eval::eval_cpp_const(&rewritten, env);
        (v, missing.get())
    }

    /// D200: 常量折叠的 `sizeof(类型)` 能力面 ([expr.sizeof])。
    ///
    /// WHY: `cpp_const_eval` 的 sizeof 表只认内建类型名, 于是真实代码里三类写法一律
    /// 折不出 —— typedef 名 (`sizeof (__fd_mask)`, glibc `bits/types/struct_fd_set.h`
    /// 的 `1024 / (8 * (int) sizeof (__fd_mask))` ⇒ GCC 每个 TU 都吃到)、类名
    /// (`sizeof (struct rtx_definition)`)、以及它们组成的数组。D197 把「显式边界折
    /// 不出」改成**硬诊断**之后, 这些缺口从静默错尺寸变成成片编不过, 必须补。
    ///
    /// 分工 (数字一律来自既有真源, 这里不立第二份宽度表):
    /// - **结构** (标量宽度 / 指针 / 数组 `元素 × 边界`) 仍只有
    ///   [`cpp_const_eval::sizeof_mangle_type_with`] 一处, 与 parse 期、链接期同表;
    /// - 落到 `other => complete` 的叶子交给**名字→类型**:
    ///   [`Self::resolve_type_symbol_by_name`] (Class / TypeAlias / Enum 的唯一真源,
    ///   代码里的 `sizeof` 与 D192 链接期初值用的也是它);
    /// - **尺寸**交给 [`crate::cpp::lower_ir::IrLowerer::size_of_cxx_type`] —— 运行期
    ///   `HirExprKind::SizeOf`、栈槽分配、链接期初值折叠共用的同一条算式;
    /// - 类尺寸来自 [`crate::cpp::native::build_class_abis`] 的**按需快照**
    ///   ([`Self::layout_probe_map`]), 与发射端是同一张布局表。
    ///
    /// 折不出仍返回 `None` (形状闸门见 [`size_queryable_shape`], 外加
    /// 「正在定义的包围类」这一条), 由调用方如实报错, 绝不猜。
    fn fold_sizeof_type(&self, ty: &crate::cpp::mangle::MangleType) -> Option<i128> {
        crate::cpp::cpp_const_eval::sizeof_mangle_type_with(ty, &mut |sub| {
            let name = match sub {
                crate::cpp::mangle::MangleType::Class(n) => n,
                _ => return None,
            };
            let bare = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name.as_str());
            let cxx = Self::resolve_type_symbol_by_name(&self.symbols, bare)?;
            self.size_of_cxx_with_layout(&cxx)
        })
    }

    /// `sizeof(表达式)` 的变量与下标形态 ([expr.sizeof]/1: 实参是表达式时取其**类型**)。
    ///
    /// 存在的理由很具体: GCC 的 `ARRAY_SIZE(defs)` = `sizeof (defs) / sizeof ((defs)[0])`
    /// (`gcc/gengenrtl.cc:40`) 是数组边界里最常见的一种写法。名字查找走唯一入口
    /// [`Self::lookup_unqualified`], 类型直接取符号的 `.ty` —— 不在这里重新推导任何
    /// 数组维度; 由初值推出的边界若没落到类型上 (`Array(_, None)`), 形状闸门会挡下,
    /// 不猜长度。
    ///
    /// 下标形态 `a[i]` 取的是**元素类型**, 与 `&a[i]` 的成员寻址同一个事实。一维下标在
    /// parser 里是 `BinOp(BinOpKind::Index, base, i)` (`src/cpp/parser.rs` 后缀循环:
    /// `indices.len() == 1` 那一支), 只有 C++23 的 `a[i, j]` 才是 `MultiIndex` (M18);
    /// 两支都在这里收, 多维 (剥一层不够) 一律不折。
    fn fold_sizeof_expr(&self, e: &CppExpr) -> Option<i128> {
        let (name, elem_of) = match e {
            CppExpr::Ident(n) => (n.as_str(), false),
            CppExpr::BinOp(BinOpKind::Index, base, _) => match &**base {
                CppExpr::Ident(n) => (n.as_str(), true),
                _ => return None,
            },
            CppExpr::MultiIndex(base, idxs) if idxs.len() == 1 => match &**base {
                CppExpr::Ident(n) => (n.as_str(), true),
                _ => return None,
            },
            _ => return None,
        };
        for id in self.lookup_unqualified(name) {
            let Some(sym) = self.get_symbol(id) else { continue };
            if !matches!(sym.kind, CxxSymbolKind::Variable | CxxSymbolKind::Field) {
                continue;
            }
            let ty = if elem_of {
                match &sym.ty {
                    CxxType::Array(inner, _) | CxxType::Pointer { to: inner, .. } => {
                        (**inner).clone()
                    },
                    _ => return None,
                }
            } else {
                sym.ty.clone()
            };
            return self.size_of_cxx_with_layout(&ty);
        }
        None
    }

    /// `__builtin_offsetof(T, f)` 的编译期形态 ([cmacro]/4)。
    ///
    /// 与 D192 链接期初值折叠同一个口径: 偏移只问
    /// [`crate::cpp::lower_ir::IrLowerer::offset_of_class_member`] —— 那正是 `&o.f`
    /// 的成员寻址用的那张展平字段表, 于是「常量里写的偏移」与「代码里读的偏移」
    /// 不可能各算一份而漂移。
    fn fold_offsetof(&self, ty: &crate::cpp::mangle::MangleType, member: &str) -> Option<i128> {
        let name = match ty {
            crate::cpp::mangle::MangleType::Class(n) => n,
            _ => return None,
        };
        let bare = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name.as_str());
        let cxx = Self::resolve_type_symbol_by_name(&self.symbols, bare)?;
        self.require_complete_type(&cxx).ok()?;
        let lowerer = self.layout_lowerer(&cxx)?;
        lowerer
            .offset_of_class_member(&cxx, member)
            .ok()
            .map(i128::from)
    }

    /// 折叠入口的**节点级**分派: 一次遍历同时喂两类「需要符号表/布局才够得着」的子式。
    ///
    /// - 限定类常量 → [`Self::fold_qual_const_node`] (取值权威在符号表);
    /// - `sizeof` / `offsetof` → 上面两个尺寸入口。
    ///
    /// 三者都不在这里做算术 —— 算术只有 [`cpp_const_eval::eval_cpp_const`] 一份。
    fn fold_const_subnode(&self, e: &CppExpr) -> Option<i128> {
        match e {
            CppExpr::Sizeof(arg) => match arg {
                crate::cpp::parser::SizeofArg::Type(t) => self.fold_sizeof_type(t),
                crate::cpp::parser::SizeofArg::Expr(x) => self.fold_sizeof_expr(x),
                // `sizeof...(pack)` 由模板层替成字面量 ([expr.unpack.pack])。
                crate::cpp::parser::SizeofArg::Pack(_) => None,
            },
            CppExpr::Offsetof { ty, member } => self.fold_offsetof(ty, member),
            _ => self.fold_qual_const_node(e),
        }
    }

    /// D200: 按需取**当前符号表的布局快照** (带缓存)。
    ///
    /// 版本键用 `symbols.len()`: 一个类的布局只依赖它自己那棵「类体结束时已完整」的
    /// 子树 ([class.mem] + [expr.sizeof] 要求完整类型), 所以拿**符号表前缀**算出的
    /// 某个 `ClassId` 的尺寸, 与 native 最终那张全表算出的是同一个数; 反过来符号表
    /// 一变长就重建, 不会拿「还没登记的类」当尺寸。
    ///
    /// 建不出来 (布局本身报错) 就当作折不出来, **不用半张表猜**。
    fn layout_probe_map(&self) -> Option<std::rc::Rc<LayoutProbeAbis>> {
        let n = self.symbols.len();
        if let Some((cached, map)) = self.layout_probe.borrow().as_ref() {
            if *cached == n {
                return Some(std::rc::Rc::clone(map));
            }
        }
        let (bases, vbases) = crate::cpp::native::collect_class_bases(self, &self.symbols);
        let abi_map = crate::cpp::native::build_class_abis(self, &self.symbols, &bases, &vbases)
            .ok()?;
        let rc = std::rc::Rc::new(abi_map);
        *self.layout_probe.borrow_mut() = Some((n, std::rc::Rc::clone(&rc)));
        Some(rc)
    }

    /// 只注册「被查类型可达」的类 ABI 的 lowerer —— 尺寸/偏移的取值入口。
    ///
    /// 可达集合小, 于是一次折叠不必克隆整张布局表 (大 TU 里那是几百个 `ClassAbi`)。
    fn layout_lowerer(&self, ty: &CxxType) -> Option<crate::cpp::lower_ir::IrLowerer<'_>> {
        let abis = self.layout_probe_map()?;
        let mut lowerer = crate::cpp::lower_ir::IrLowerer::new(&self.hir, &self.symbols);
        let mut want = Vec::new();
        let mut seen = HashSet::new();
        reachable_class_ids(ty, &mut want, &mut seen);
        for cid in want {
            lowerer.register_abi(cid, abis.get(&cid)?.clone());
        }
        Some(lowerer)
    }

    /// D200: **布局感知**的 `sizeof` —— 数字来自 [`IrLowerer::size_of_cxx_type`]。
    ///
    /// 三道闸门, 每一道都对应一个「宁可不折也不猜」的理由:
    /// 1. [`Self::require_complete_type`] —— [expr.sizeof] 要求完整类型;
    /// 2. 正在定义中的**包围类** (`struct S { int a[sizeof(S)]; }`) —— 标准里 ill-formed,
    ///    而 sema 为了类体内成员函数体合法, 把包围类的 `is_complete` 提前置真了,
    ///    于是完整性检查在这里靠不住, 必须显式挡; 此刻它的布局也确实还没成形。
    /// 3. [`size_queryable_shape`] —— 未定边界数组在 IR 降级里退化成指针 (8 字节)。
    fn size_of_cxx_with_layout(&self, ty: &CxxType) -> Option<i128> {
        self.require_complete_type(ty).ok()?;
        if let CxxType::Class(id) = ty {
            if self.current_class == Some(*id) {
                return None;
            }
        }
        if !size_queryable_shape(ty) {
            return None;
        }
        let lowerer = self.layout_lowerer(ty)?;
        lowerer.size_of_cxx_type(ty).ok().map(i128::from)
    }

    /// [`Self::fold_int_const_qual`] 的「只要值」口径。
    ///
    /// 用于**当场就要答案**的语境 (`case` 标签 / `static_assert` / `if constexpr`):
    /// 这些位置没有「等依赖类登记后再折」的第二遍可走, 折不出就由调用方如实报错。
    fn fold_int_const(&self, e: &CppExpr, env: &HashMap<String, i128>) -> Option<i128> {
        self.fold_int_const_qual(e, env).0
    }

    /// D196: 把 `pending_static_const_folds` 收敛到不动点, **有界**且确定性。
    ///
    /// 为什么必须有这一遍: 一条类内静态初值可以引用另一个类的编译期常量, 而那个
    /// 类在声明流里可能更晚才登记 (GCC `gcc/wide-int.h:835` 的
    /// `is_sign_extended = wi::int_traits<generic_wide_int<storage>>::is_sign_extended`
    /// 就是这个形状; D195 把不要求完整类型的位置改成惰性实例化之后, 这个窗口变宽)。
    /// 当场折不出**不能**当成 0 或「未知但先编过去」—— 那正是本项目禁止的静默错值。
    ///
    /// # 终止性证明
    /// 每一轮把当时表里的条目全部重折一遍:
    /// - 折中的条目写出值并**出表** (`keep` 不收它);
    /// - 表里已不再有未解依赖的条目 (第二位 `false`) 也**出表** (重折不会变);
    /// - 只有「仍有未解依赖」的条目留下。
    /// 于是本轮要么让表严格变短 (`progress == true`), 要么不变而立即 `break`。
    /// 表的初长有限 (每条静态成员初值最多进表一次), 故轮数上界是 `初长 + 1`,
    /// 与依赖链长度无关的隐式不动点迭代。
    ///
    /// 自指形态 (`static const int v = traits<box<T>>::s;` 中 `box<T>` 就是正在
    /// 实例化的那个类) 走的正是这条出路: 依赖自己的那条永远折不出, 于是
    /// 第一次零进展即停, 不会来回改写, 也不会栈式递归 (取值权威
    /// `class_constant_member` 自身有 `depth > 32` 的基类链上限)。
    ///
    /// 最终折不出的条目**不登记任何值**, 其后果是使用点如实报错。
    fn finish_pending_static_const_folds(&mut self) {
        while !self.pending_static_const_folds.is_empty() {
            let entries = std::mem::take(&mut self.pending_static_const_folds);
            let mut progress = false;
            let mut keep = Vec::new();
            for p in entries {
                let scope = self.get_symbol(p.class_sym).map(|s| s.scope);
                let Some(scope) = scope else {
                    // 包围类符号已不在 (不应发生): 不猜值, 直接丢弃该条目。
                    continue;
                };
                // 环境**按当下**重建: 同类里更晚登记的常量此刻也应看得见
                // ([class.mem] 的 complete-class context)。
                let env = self.class_scope_const_env(scope);
                let (v, missing_dep) = self.fold_int_const_qual(&p.init, &env);
                if let Some(v) = v {
                    self.static_const_values.insert(p.field_sym, v);
                    progress = true;
                } else if missing_dep {
                    keep.push(p);
                }
            }
            self.pending_static_const_folds = keep;
            if !progress {
                break;
            }
        }
    }

    /// 编译期整数值在 HIR 里的统⼀形态。
    ///
    /// 类作作常量 (枚举量 / static const 成员) 从未分配存储, 必须以字面量落地,
    /// 不能退化成 `Global`/`Local` 引用 (否则 lower_ir 会读到未初始化栈槽)。
    /// 限定名 `Cls::value`、基类链上溯、成员体里裸名三条路径共用本函数, 保证
    /// 同一个常量在何处折叠都得同⼀个类型与同⼀个值。
    fn const_int_expr(&mut self, value: i128) -> HirExprId {
        self.add_expr(
            HirExprKind::IntLiteral(value),
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
        )
    }

    /// 在类符号 (含全部基类) 的作用域里找一个编译期整数常量成员。
    ///
    /// `is_template_param_context=true` 时若 `member` 名字出现在当前模板形参表里
    /// (例如 traits 体里写 `is_pointer<T>::value`, 上下文里 `T` 是形参) 则推迟求值
    /// 返回 `None`, 让上游保留为 `NtExpr` 形态等待代入实参后再折; 否则按基类链
    /// 正常取值。默认 `false` 与原行为完全一致。
    fn class_constant_member(&self, class_sym: SymbolId, member: &str, depth: u32) -> Option<i128> {
        self.class_constant_member_with_ctx(class_sym, member, depth, false)
    }

    /// 与 `class_constant_member` 同语义, 多出 `is_template_param_context` 入参。
    ///
    /// Stage 8.2: 依赖成员访问 (`is_pointer<T>::value` 在 traits 体里) 在替换上下文
    /// 不应立即求值, 否则 traits 会读到未替换的形参而返回错误值。
    fn class_constant_member_with_ctx(
        &self,
        class_sym: SymbolId,
        member: &str,
        depth: u32,
        is_template_param_context: bool,
    ) -> Option<i128> {
        // 基类链长度上限: 成环的类信息 (不应发生, 但布局层依赖它) 不能让求值死循环。
        if depth > 32 {
            return None;
        }
        // 替换上下文里, 若 `member` 在当前模板形参表中则推迟求值
        if is_template_param_context && self.current_template_params.iter().any(|p| p == member) {
            return None;
        }
        let scope = self.get_symbol(class_sym)?.scope;
        if let Some(v) = self
            .lookup_qualified(scope, member)
            .into_iter()
            .find_map(|s| self.class_const_value(s))
        {
            return Some(v);
        }
        let info = self.get_class_info(ClassId::from(class_sym))?;
        for base in &info.bases {
            if let Some(v) = self.class_constant_member_with_ctx(
                base.class.as_symbol(),
                member,
                depth + 1,
                is_template_param_context,
            ) {
                return Some(v);
            }
        }
        None
    }

    /// 枚举常量出现在表达式里就是一个编译期整数: 折叠成 `IntLiteral`。
    ///
    /// 历史实现产出 `HirExprKind::Global(sym)`, 而枚举常量从未分配存储,
    /// lower_ir 在 linkage_name 为空时回落到 `self.locals` 栈槽 → 读未初始化
    /// 栈内存 (表现为 `GREEN != 5` 之类的比较随机成立/失败)。
    fn enum_constant_expr_kind(&self, sym: SymbolId) -> HirExprKind {
        match self.enum_constant_values.get(&sym) {
            Some(&v) => HirExprKind::IntLiteral(v),
            None => HirExprKind::Global(sym),
        }
    }

    /// 解析 `enum` 的底层类型文本 (`enum class S : unsigned char` 的 `unsigned char`)。
    /// 无显式底层类型 (或文本不是整数类型) 时按 Itanium ABI 取 `int`。
    fn enum_underlying_type(&mut self, underlying: &Option<String>) -> CxxType {
        let default = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let text = match underlying {
            Some(t) => t,
            None => return default,
        };
        let ty = match self.type_name_to_cxx_type(text) {
            Ok(t) => t,
            Err(_) => return default,
        };
        match ty {
            CxxType::Integer { .. } | CxxType::Bool => ty,
            _ => default,
        }
    }

    /// 登记一个 `enum`: 顶层 enum 与类内 enum **共用**本实现 (原先两处手写重复,
    /// 且都把算出来的常量值丢弃了)。
    ///
    /// 做三件事:
    /// 1. 逐个求值枚举常量初始化器 (支持 `B = A + 2` / `1 << 3` / `'A'` 等文本常量
    ///    表达式, 求值走 [`crate::cpp::const_text`] 单一真源);
    /// 2. 把值记进 [`Sema::enum_constant_values`], 表达式侧折叠为整数字面量;
    /// 3. 枚举类型名的符号携带底层整数类型, 使 `sizeof(Scoped)` 等属性正确。
    ///
    /// 初始化器无法求值时 (依赖运行期/未登记的名字) 保持历史宽松行为: 打印诊断
    /// 并按隐式值 (前一个 + 1) 登记, 不把本来能编译的代码变成硬错误。
    fn register_enum(
        &mut self,
        name: &str,
        underlying: &Option<String>,
        variants: &[(String, Option<String>)],
        access: Access,
    ) -> Result<(), String> {
        let underlying_ty = self.enum_underlying_type(underlying);
        // 先叠加 TU 内已登记的枚举常量 (允许跨 enum 引用), 再由本枚举逐条覆盖
        let mut known: HashMap<String, i128> = self
            .enum_constant_values
            .iter()
            .filter_map(|(&sym, &v)| self.get_symbol(sym).map(|s| (s.name.clone(), v)))
            .collect();
        let mut next_val: i128 = 0;
        for (var_name, init_text) in variants {
            let value = match init_text {
                Some(text) => match crate::cpp::const_text::eval_integer_const_text(text, &known) {
                    Some(v) => v,
                    None => {
                        eprintln!(
                            "[enum] initializer of '{}' is not an integer constant expression: {}",
                            var_name, text
                        );
                        next_val
                    },
                },
                None => next_val,
            };
            let sym = self.add_symbol(
                var_name.clone(),
                CxxSymbolKind::EnumConstant,
                underlying_ty.clone(),
                access,
            );
            self.enum_constant_values.insert(sym, value);
            known.insert(var_name.clone(), value);
            next_val = value.wrapping_add(1);
        }
        if !name.is_empty() {
            // D117: 枚举类型名可能已被 `register_enums_deep` 前向登记成 Enum 符号
            // (实例类按模板锚点排到枚举声明之前时, 其字段/默认实参的 `mem_alloc_origin`
            // 类型需在完整登记前就能解析)。此处**复用**已有的同名 Enum 符号并补写底层
            // 整数类型, 而不是再 add_symbol 一枚 —— 否则同名出现两枚 Enum 符号,
            // `resolve_enum_symbol` 的全局回退要求唯一候选 (len==1), 枚数一多即判歧义
            // 返回 None, 反把刚修好的类型解析重新退回 `unknown class type`。
            // **必须只在当前作用域查** (`lookup_qualified(current_scope, ..)`) 而非非限定
            // 外走 (`lookup_unqualified` 沿作用域链向外 + 基类回退): 否则类内/命名空间内
            // 的同名 `enum E` 会命中**外层**那枚 `E`、把内层枚举的底层整数写进外层符号
            // (例如把 `enum E : unsigned char` 的 1 字节 unsigned 覆成类内 `enum E` 的
            // 4 字节 signed int = 静默错值), 且内层枚举在自己作用域一个符号都不登记。
            // 真正需要复用的只是**同一作用域里前向遍刚登记的那枚**; 与类路径
            // `find_forward_class_symbol` 按**同限定名**匹配 (而非向外走) 的判据同构。
            let existing = self
                .lookup_qualified(self.current_scope, name)
                .into_iter()
                .find(|&sym| {
                    matches!(self.get_symbol(sym).map(|s| s.kind), Some(CxxSymbolKind::Enum))
                });
            match existing {
                Some(sym) => {
                    if let Some(s) = self.get_symbol_mut(sym) {
                        s.ty = underlying_ty.clone();
                    }
                },
                None => {
                    self.add_symbol(name.to_string(), CxxSymbolKind::Enum, underlying_ty, access);
                },
            }
        }
        Ok(())
    }

    /// 在 `qual` (class / namespace 限定名) 的作用域里解析嵌套类型名 `member`。
    ///
    /// 支持嵌套 typedef (`struct W { typedef int type; }` 的 `W::type`) 与
    /// 模板实例化产生的嵌套 typedef (`iterator_traits<int*>::value_type`),
    /// 也支持嵌套类 (`Outer::Inner`)。`qual` 允许含 `::`, 此时额外用最后一段
    /// 回查 (parser 常把限定类名降为短名)。
    fn resolve_nested_type_name(&self, qual: &str, member: &str) -> Option<CxxType> {
        let tail = qual.rsplit("::").next().unwrap_or(qual);
        let mut candidates = vec![qual];
        if tail != qual {
            candidates.push(tail);
        }
        for q in candidates {
            // 同名 Class 符号可能同时存在多个 (第一遍的前向声明壳 + 第二遍的
            // 完整注册), 而壳上的 `CxxSymbol::scope` 是过期值: 只有
            // `class_scope()` (按 owner_symbol 扫作用域) 才能拿到真正的类作用域.
            let mut owners: Vec<SymbolId> = self
                .symbols
                .iter()
                .filter(|s| s.name == q && matches!(s.kind, CxxSymbolKind::Class))
                .map(|s| s.id)
                .collect();
            if owners.is_empty() {
                owners = self
                    .lookup_unqualified(q)
                    .into_iter()
                    .filter(|&id| {
                        matches!(self.get_symbol(id).map(|s| s.kind), Some(CxxSymbolKind::Class))
                    })
                    .collect();
            }
            for owner in owners {
                let scope = match self.class_scope(ClassId::from(owner)) {
                    Some(s) => s,
                    None => continue,
                };
                let found = self.lookup_qualified(scope, member);
                for &s in &found {
                    if let Some(sym) = self.get_symbol(s) {
                        match sym.kind {
                            CxxSymbolKind::TypeAlias | CxxSymbolKind::Enum => {
                                if !matches!(sym.ty, CxxType::Void) {
                                    return Some(sym.ty.clone());
                                }
                            },
                            CxxSymbolKind::Class => {
                                return Some(CxxType::Class(ClassId::from(sym.id)))
                            },
                            _ => {},
                        }
                    }
                }
            }
        }
        None
    }

    /// 在类作用域内查找名字（含基类递归查找）
    /// 返回找到的所有符号（overload set）。
    /// 若多继承中不同基类有同名成员但无派生类遮蔽，标记歧义（返回空 + ambiguous）。
    /// 返回值: (找到的符号列表, 是否歧义)
    pub fn lookup_in_class(&self, class_id: ClassId, name: &str) -> (Vec<SymbolId>, bool) {
        let class_scope = match self.class_scope(class_id) {
            Some(s) => s,
            None => return (Vec::new(), false),
        };

        // 1. 先查本类自身
        let local = self.lookup_qualified(class_scope, name);
        if !local.is_empty() {
            return (local, false);
        }

        // 2. 查 using 声明引入的成员
        if let Some(info) = self.get_class_info(class_id) {
            if let Some(using_syms) = info.using_decls.get(name) {
                if !using_syms.is_empty() {
                    return (using_syms.iter().map(|&(_, s)| s).collect(), false);
                }
            }
        }

        // 3. 递归查基类
        let info = match self.get_class_info(class_id) {
            Some(i) => i,
            None => return (Vec::new(), false),
        };

        let mut all_results: Vec<SymbolId> = Vec::new();
        let mut found_from_different_bases = false;
        let mut first_base_with_results: Option<ClassId> = None;

        for base in &info.bases {
            let (base_results, base_ambiguous) = self.lookup_in_class(base.class, name);
            if base_ambiguous {
                return (Vec::new(), true);
            }
            if !base_results.is_empty() {
                if all_results.is_empty() {
                    all_results = base_results;
                    first_base_with_results = Some(base.class);
                } else {
                    // 菱形虚继承: 多条路径可能解析到**同一个**共享虚基子对象
                    // 里的**同一份**声明 ([class.member.lookup]/4 的
                    // 结果子对象唯一), 那不是歧义。
                    if base_results.iter().all(|s| all_results.contains(s)) {
                        continue;
                    }
                    // 检查是否来自同一个基类子对象（非虚继承场景下，不同基类就是歧义）
                    // 简化：只要两个不同基类都有同名成员，就标记歧义
                    if Some(base.class) != first_base_with_results {
                        found_from_different_bases = true;
                    }
                    // 合并 overload set（如果都是函数的话）
                    // 简化：都收集起来，但标记歧义
                    for sym in &base_results {
                        if !all_results.contains(sym) {
                            all_results.push(*sym);
                        }
                    }
                }
            }
        }

        if found_from_different_bases {
            (Vec::new(), true)
        } else {
            (all_results, false)
        }
    }

    /// 判断一个类是否是另一个类的基类（非虚继承链）
    pub fn is_base_of(&self, base: ClassId, derived: ClassId) -> bool {
        if base == derived {
            return true;
        }
        let info = match self.get_class_info(derived) {
            Some(i) => i,
            None => return false,
        };
        for b in &info.bases {
            if self.is_base_of(base, b.class) {
                return true;
            }
        }
        false
    }

    /// 收集 `class_id` 的**全部**虚基类（包含间接虚基），顺序与
    /// `abi_layout::ItaniumAbiCalculator::collect_all_virtual_bases` 一致：
    /// 先按声明顺序取直接虚基并递归下钻，再走非虚基链。
    ///
    /// 两边必须同序: 布局层的 `virtual_bases[i].vbase_index` 就是该序序号,
    /// vbtable 里 vbase offset 槽的位置也由此决定。
    pub fn all_virtual_bases_of(&self, class_id: ClassId) -> Vec<ClassId> {
        let mut result = Vec::new();
        let mut seen: Vec<ClassId> = Vec::new();
        self.collect_vbases_rec(class_id, &mut result, &mut seen);
        result
    }

    fn collect_vbases_rec(
        &self,
        class_id: ClassId,
        result: &mut Vec<ClassId>,
        seen: &mut Vec<ClassId>,
    ) {
        let info = match self.get_class_info(class_id) {
            Some(i) => i.clone(),
            None => return,
        };
        for b in info.bases.iter().filter(|b| b.is_virtual) {
            if !seen.contains(&b.class) {
                seen.push(b.class);
                result.push(b.class);
            }
            self.collect_vbases_rec(b.class, result, seen);
        }
        for b in info.bases.iter().filter(|b| !b.is_virtual) {
            self.collect_vbases_rec(b.class, result, seen);
        }
    }

    /// `base` 是否是 `derived` 的（直接或间接）虚基类。
    pub fn is_virtual_base_of(&self, base: ClassId, derived: ClassId) -> bool {
        self.all_virtual_bases_of(derived).contains(&base)
    }

    /// G22: 成员访问检查 ([class.access]).
    ///
    /// 合法条件:
    /// - `public` 成员: 任何上下文;
    /// - `private` 成员: 上下文类 == 属主类 (同类对象互访合法), 或上下文类**嵌套在**
    ///   属主类内 ([class.access]/2: 嵌套类是外层类的成员, 与任何其它成员有同样的
    ///   访问权; 反方向不成立, 外层类对嵌套类的成员没有特权);
    /// - `protected` 成员: 上述两者之一, 或上下文类是属主类的派生类;
    /// - 友元 ([class.friend]/1): 当前正在构建的函数是属主类登记的友元;
    /// - **访问路径**上的 using 声明 ([class.access.base]/1 + [using.normal]/4):
    ///   `via` (对象表达式的类, 未知时取当前类) 或其任一基类里那条 using 声明把
    ///   该名字重新按声明处的访问说明符引入, 判定要看这条声明而不是基类原始说明符。
    ///
    /// 无类上下文 (自由函数 / 全局作用域) 时只有 `public`、友元与上面那条 public
    /// 再导出合法.
    ///
    /// 历史实现只 `eprintln!` 记录访问级别不阻断, 且 sema 把所有成员写死为
    /// private, 导致 `struct` 公开字段在外部访问时也报 "is Private
    /// (context: class None)"; 现在 access 来自 parser 的 member_access 表,
    /// 检查也真正参与判定.
    ///
    /// `via` 是「名字在哪个类里被查到」(对象表达式的静态类型, 已去掉指针/引用):
    /// 访问路径的唯一来源。传 `None` 表示调用点拿不到对象类型 (保守地只看词法上下文)。
    fn check_member_access(
        &self,
        member: SymbolId,
        name: &str,
        via: Option<ClassId>,
    ) -> Result<(), String> {
        let (access, owner) = match self.get_symbol(member) {
            Some(s) => (s.access, s.owner),
            None => return Ok(()),
        };
        if access == Access::Public {
            return Ok(());
        }
        let owner = match owner {
            // 无属主的符号 (非成员) 不做访问检查
            None => return Ok(()),
            Some(o) => ClassId::from(o),
        };
        let denied = || {
            let owner_name = self
                .get_symbol(owner.as_symbol())
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "<unknown>".to_string());
            let word = match access {
                Access::Private => "private",
                Access::Protected => "protected",
                Access::Public => "public",
            };
            format!("'{}' is a {} member of '{}', inaccessible here", name, word, owner_name)
        };
        // [class.friend]: 友元有访问权但**不是**成员。它与属主类的联系只能靠符号 id
        // 建立 —— 在「类外给出的那份友元定义」里, 词法上下文 (`current_class`) 根本不是
        // 属主类, 只看词法上下文就会把合法访问判成越权。
        if self.current_fn_is_friend_of(owner, access) {
            return Ok(());
        }
        // 访问路径上的 using 声明可以把「基类的 protected/private」换成自己声明处的
        // 说明符 (最常见的是再导出成 public), 因此必须在拒绝之前判一次。
        if self.using_path_grants(via, owner, access, name, member) {
            return Ok(());
        }
        match self.current_class {
            None => Err(denied()),
            Some(ctx) => {
                if ctx == owner {
                    return Ok(());
                }
                // 嵌套类读外层类的 private ([class.access]/2: 嵌套类是外层类的成员,
                // 与任何其它成员有同样的访问权)。**反方向不成立**: [class.access]/2
                // 的注明确说外层类对嵌套类的成员没有任何特殊访问权, 实测 g++ 也拒绝
                // `Outer` 读 `Outer::Inner` 的 private, 所以这里只走 ctx -> owner 单向。
                if self.is_nested_within(ctx, owner) {
                    return Ok(());
                }
                if access == Access::Protected && self.is_base_of(owner, ctx) {
                    return Ok(());
                }
                Err(denied())
            },
        }
    }

    /// 访问路径 (`via` 及其所有基类) 上是否存在一条 using 声明, 它引入了 `member`
    /// 且其声明处的访问级别对**当前上下文**可见。
    ///
    /// 两个方向的守卫都不能少:
    /// - using 声明自身必须在其所在类里合法 ([access.subo]/1: 再导出不能越过成员
    ///   在基类里的原始可见性, `class D : B { using B::priv_; };` 对 B 的 private
    ///   本身就是错的), 否则「登记过 using」会变成绕过 private 的后门;
    /// - 授予的级别还要对当前上下文可见 (public 才对外放行, protected 仍要求
    ///   上下文是该类或其派生类, private 仍要求上下文就是该类)。
    fn using_path_grants(
        &self,
        via: Option<ClassId>,
        owner: ClassId,
        member_access: Access,
        name: &str,
        member: SymbolId,
    ) -> bool {
        // `via` 缺省时按词法上下文起算: 成员函数体里的**非限定**名字同样要走
        // 「本类 -> 基类」这条访问路径, 本类里的 using 声明一样能改变可访问性。
        let start = match via.or(self.current_class) {
            Some(c) => c,
            None => return false,
        };
        let ctx = self.current_class;
        let mut stack = vec![start];
        let mut seen: Vec<ClassId> = Vec::new();
        while let Some(c) = stack.pop() {
            if seen.contains(&c) {
                continue;
            }
            seen.push(c);
            if let Some(info) = self.get_class_info(c) {
                if let Some(entries) = info.using_decls.get(name) {
                    for &(declared, sym) in entries {
                        if sym != member {
                            continue;
                        }
                        // using 声明必须能在 c 里合法引入这个基类成员
                        if !self.access_visible_within(member_access, owner, c) {
                            continue;
                        }
                        if self.access_visible_from(declared, c, ctx) {
                            return true;
                        }
                    }
                }
                for b in &info.bases {
                    stack.push(b.class);
                }
            }
        }
        false
    }

    /// `access` 级的 `owner` 成员在**类上下文 `c` 内部**是否可见
    /// (不含友元判定, 供 using 声明的合法性自检使用, 避免与 `check_member_access`
    /// 相互递归)。
    fn access_visible_within(&self, access: Access, owner: ClassId, c: ClassId) -> bool {
        match access {
            Access::Public => true,
            Access::Protected => {
                c == owner || self.is_base_of(owner, c) || self.is_nested_within(c, owner)
            },
            Access::Private => c == owner || self.is_nested_within(c, owner),
        }
    }

    /// `access` 级、属主为 `c` 的名字在上下文 `ctx` (None = 无类上下文) 是否可见。
    fn access_visible_from(&self, access: Access, c: ClassId, ctx: Option<ClassId>) -> bool {
        match access {
            Access::Public => true,
            Access::Protected | Access::Private => match ctx {
                None => self.current_fn_is_friend_of(c, access),
                Some(x) => {
                    self.access_visible_within(access, c, x)
                        || self.current_fn_is_friend_of(c, access)
                },
            },
        }
    }

    /// 当前正在构建的函数对 `owner` 的 `access` 级成员是否有友元访问权
    /// ([class.friend]/1 + [class.access.base]/5)。
    fn current_fn_is_friend_of(&self, owner: ClassId, access: Access) -> bool {
        let Some(f) = self.current_fn_sym else {
            return false;
        };
        let grantors = self.friend_grantors_of(f);
        // 直接友元: 属主类自己就把访问权授予了这个函数
        if grantors.iter().any(|&g| g == owner) {
            return true;
        }
        // 派生类的友元经派生对象访问**继承来的 protected** 同样合法
        // ([class.access.base]/5 的「inside of C ... for a friend of D」形态; 实测
        // g++ 接受 `struct D : B { friend int f(const D&); };` 里 `f` 读 B 的
        // protected, 而对 B 的 private 则拒绝 —— 所以这条只对 protected 开放)。
        access == Access::Protected && grantors.iter().any(|&g| self.is_base_of(owner, g))
    }

    /// 把访问权授予了 `f` 的那些类 ([class.friend])。
    ///
    /// 友元关系记在「属主类 -> 友元符号」这张表上 (`ClassInfo::friend_fns`), 而判定
    /// 要的是反方向 (这个函数被哪些类授过权)。这里做线性反查: 只有同类 / 嵌套 /
    /// 派生 protected 几条合法路径都没命中时才会走到, 且一个类体里的 friend 数量
    /// 极少, 不值得为此再维护一份会与各消费点漂移的反向表。
    fn friend_grantors_of(&self, f: SymbolId) -> Vec<ClassId> {
        self.class_infos
            .iter()
            .enumerate()
            .filter(|(_, info)| info.friend_fns.contains(&f))
            .map(|(i, _)| ClassId(i))
            .collect()
    }

    /// `inner` 是否嵌套在 `outer` 内 (直接或间接) ([class.access]/2)。
    ///
    /// 嵌套链的唯一真源是**类符号的 `owner`**: 只有类体内定义的类才会把它指向外层类
    /// (见 `build_class_member` 的 `CppDecl::Class` 分支), 顶层类的 owner 为空。
    /// 因此这里只沿 `kind == Class` 的 owner 走, 碰到别的 owner (命名空间等) 立即终止,
    /// 避免把命名空间符号误折算成 `ClassId`。
    fn is_nested_within(&self, inner: ClassId, outer: ClassId) -> bool {
        let mut owner = self.get_symbol(inner.as_symbol()).and_then(|s| s.owner);
        while let Some(o) = owner {
            let next = match self.get_symbol(o) {
                Some(s) if matches!(s.kind, CxxSymbolKind::Class) => s.owner,
                _ => return false,
            };
            if ClassId::from(o) == outer {
                return true;
            }
            owner = next;
        }
        false
    }

    /// 取出（并从待定义表里移除）与这条**类外自由函数定义**同实体的友元符号。
    ///
    /// 匹配口径: 同名 + 形参类型逐项相同。友元的访问权记在符号 id 上
    /// (`ClassInfo::friend_fns`), 所以「类内声明 + 类外定义」必须是同一个符号,
    /// 否则那份定义会被当成普通自由函数而拒掉它对 private 的合法访问。
    fn take_pending_friend_def(
        &mut self,
        name: &str,
        param_tys: &[(String, CxxType)],
    ) -> Option<SymbolId> {
        let bucket = self.pending_friend_defs.get(name).cloned()?;
        let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
        let idx = bucket.iter().position(|&sym| match self.get_symbol(sym) {
            Some(s) => matches!(&s.ty, CxxType::Function { params, .. }
                if params.len() == plain.len()
                    && params.iter().zip(&plain).all(|(a, b)| a == b)),
            None => false,
        })?;
        let sym = bucket[idx];
        if let Some(b) = self.pending_friend_defs.get_mut(name) {
            b.retain(|&s| s != sym);
        }
        Some(sym)
    }

    /// 找到包含指定成员的直接基类
    fn find_member_base_class(&self, member: SymbolId, from_class: ClassId) -> Option<ClassId> {
        // 先检查成员是否属于当前类本身
        if let Some(s) = self.get_symbol(member) {
            if let Some(owner) = s.owner {
                let owner_class = ClassId::from(owner);
                if owner_class == from_class {
                    return Some(from_class);
                }
                // 检查 owner 是否是 from_class 的基类
                if self.is_base_of(owner_class, from_class) {
                    return Some(owner_class);
                }
            }
        }
        None
    }

    /// 如果成员属于基类子对象，对指针做 BaseCast 调整
    fn adjust_pointer_to_member_base(
        &mut self,
        ptr_expr: HirExprId,
        member: SymbolId,
        from_class: ClassId,
    ) -> Result<HirExprId, String> {
        let member_base = self.find_member_base_class(member, from_class).ok_or_else(|| {
            // 这条诊断此前只有一句话, 不带任何名字: 一个 3 万行的 TU 里「哪个成员、
            // 从哪个类、成员登记在哪个类名下」三者全看不见, 只能整文件二分。
            // 尤其 owner 那一栏是本站的判据 —— 「查不到」有两种完全不同的成因
            // (成员根本没有登记 owner / 登记在了另一棵继承树上), 修法不同。
            let (mname, mowner) = match self.get_symbol(member) {
                Some(s) => (
                    s.name.clone(),
                    s.owner
                        .map(|o| self.qualified_class_name(ClassId::from(o)))
                        .unwrap_or_else(|| "<无 owner>".to_string()),
                ),
                None => ("<已消失的符号>".to_string(), "<无 owner>".to_string()),
            };
            format!(
                "member does not belong to this class hierarchy: '{}' \
                 (访问类型 '{}', 成员登记于 '{}', 使用点 {})",
                mname,
                self.qualified_class_name(from_class),
                mowner,
                self.completion_context()
            )
        })?;

        if member_base == from_class {
            return Ok(ptr_expr);
        }

        // 生成派类类指针 -> 基类指针的 this-adjust:
        // - 目标是**虚基类** → 偏移存在 vbtable 里 (运行期值), 发 VBaseAdjust;
        // - 否则是普通非虚偏移, 发 BaseCast。
        let ptr_ty = self.hir.exprs[ptr_expr.0].ty.clone();
        let is_vbase = self.is_virtual_base_of(member_base, from_class);
        let base_ptr_ty = match &ptr_ty {
            CxxType::Pointer { .. } => CxxType::ptr(Box::new(CxxType::Class(member_base))),
            _ => return Err("expected pointer type for base cast".into()),
        };
        let kind = if is_vbase {
            HirExprKind::VBaseAdjust {
                object: ptr_expr,
                from: from_class,
                to: member_base,
            }
        } else {
            HirExprKind::BaseCast {
                object: ptr_expr,
                from: from_class,
                to: member_base,
            }
        };
        Ok(self.add_expr(kind, base_ptr_ty))
    }

    /// 判定并生成「派类类指针 -> 其基类指针」的隐式/显式上转型。
    ///
    /// 语义需求: 虚继承下 `(Base*)&final_obj` 必须指向尾部的共享子对象，
    /// 而不是对象头部。该偏移对每个最派生类不同，存在 vbtable 里，
    /// 所以只能发成运行期 `VBaseAdjust`；非虚基偏移是编译期常量，发 `BaseCast`。
    /// 不是上转型（不相关类、下转型、非类指针）时返回 `Ok(None)`。
    fn class_pointer_upcast(
        &mut self,
        src: HirExprId,
        target: &CxxType,
    ) -> Result<Option<HirExprId>, String> {
        let src_ty = self.hir.exprs[src.0].ty.clone();
        let (from_cls, to_cls) = match (&src_ty, target) {
            (CxxType::Pointer { to: a, .. }, CxxType::Pointer { to: b, .. }) => {
                match (a.as_ref(), b.as_ref()) {
                    (CxxType::Class(f), CxxType::Class(t)) if f != t => (*f, *t),
                    _ => return Ok(None),
                }
            },
            _ => return Ok(None),
        };
        if !(self.is_base_of(to_cls, from_cls) || self.is_virtual_base_of(to_cls, from_cls)) {
            return Ok(None);
        }
        let is_vbase = self.is_virtual_base_of(to_cls, from_cls);
        let kind = if is_vbase {
            HirExprKind::VBaseAdjust {
                object: src,
                from: from_cls,
                to: to_cls,
            }
        } else {
            HirExprKind::BaseCast {
                object: src,
                from: from_cls,
                to: to_cls,
            }
        };
        Ok(Some(self.add_expr(kind, target.clone())))
    }

    /// 隐式转换单一入口: 把表达式 `src` 接到目标类型 `target`。
    ///
    /// 为何必须有一个收敛点: C++ 的「派类指针 → 基类指针」在**所有**初始化
    /// / 实参绑定 / 赋值 / 转型语境里都会出现, 而多继承下基类子对象不在
    /// 偏移 0 —— 把它当成普通位转会让后续虚调用从错误的子对象取 vptr,
    /// 字段访问也读错偏移 (实测 `C : A, B` 里 `B* p = &c; p->fb()` 读到
    /// `A::a`, gcc 220 / dcc 110)。所有语境共用本函数, 布局只查一次。
    ///
    /// 当前只处理**类指针上转型** (非虚 → `BaseCast`, 虚基 → `VBaseAdjust`),
    /// 其余类型原样返回 (标量转换由后端按类型宽度处理)。
    fn coerce_to(&mut self, src: HirExprId, target: &CxxType) -> Result<HirExprId, String> {
        if let Some(adj) = self.class_pointer_upcast(src, target)? {
            return Ok(adj);
        }
        Ok(src)
    }

    /// 按被调函数类型转换实参列表。
    ///
    /// `is_member_call` = true 时 `hir_args[0]` 已是 `this`, 因此形参从
    /// 实参下标 1 开始对应 `params[0]`。模板/重载解析失败的调用不经过
    /// 本函数 (其形参类型未知)。
    fn coerce_args_to_signature(
        &mut self,
        hir_args: Vec<HirExprId>,
        fn_ty: &CxxType,
        is_member_call: bool,
    ) -> Result<Vec<HirExprId>, String> {
        let params: Vec<CxxType> = match fn_ty {
            CxxType::Function { params, .. } => params.clone(),
            _ => return Ok(hir_args),
        };
        let offset = if is_member_call { 1 } else { 0 };
        let mut out = Vec::with_capacity(hir_args.len());
        for (i, arg) in hir_args.into_iter().enumerate() {
            if i < offset {
                out.push(arg);
                continue;
            }
            match params.get(i - offset) {
                Some(pt) => {
                    let target = pt.clone();
                    out.push(self.coerce_to(arg, &target)?);
                },
                None => out.push(arg),
            }
        }
        Ok(out)
    }

    /// 类指针转型 (`(Base*)p` / `static_cast<Base*>(p)` / `const_cast`):
    /// 上转型必须走 ABI this-adjust, 其余保持位转。
    fn build_class_pointer_cast(
        &mut self,
        expr_id: HirExprId,
        target: &CxxType,
        kind: CastKind,
    ) -> Result<HirExprId, String> {
        if let Some(adj) = self.class_pointer_upcast(expr_id, target)? {
            return Ok(adj);
        }
        Ok(self.add_expr(
            HirExprKind::Cast {
                expr: expr_id,
                target: target.clone(),
                kind,
            },
            target.clone(),
        ))
    }

    // --- class 操作 ---

    /// 检查两个函数类型的签名是否匹配（用于 override 检查）
    /// 比较参数类型列表和 const 性（返回类型协变暂不检查）
    fn signatures_match(fn_a: &CxxType, fn_b: &CxxType) -> bool {
        match (fn_a, fn_b) {
            (
                CxxType::Function {
                    params: params_a,
                    is_const: const_a,
                    ..
                },
                CxxType::Function {
                    params: params_b,
                    is_const: const_b,
                    ..
                },
            ) => {
                if const_a != const_b {
                    return false;
                }
                if params_a.len() != params_b.len() {
                    return false;
                }
                params_a.iter().zip(params_b.iter()).all(|(a, b)| a == b)
            },
            _ => false,
        }
    }

    /// 在类中查找指定名字的虚方法（遍历 virtual_methods）
    fn find_virtual_method_by_name(
        &self,
        class_id: ClassId,
        name: &str,
    ) -> Option<&VirtualMethodInfo> {
        let info = self.get_class_info(class_id)?;
        for vm in &info.virtual_methods {
            if let Some(s) = self.get_symbol(vm.symbol) {
                if s.name == name {
                    return Some(vm);
                }
            }
        }
        None
    }

    /// 递归查找基类中与指定签名匹配的虚方法
    /// 返回 (基类虚方法信息, 基类 ID)
    fn find_overridden_base_method(
        &self,
        class_id: ClassId,
        name: &str,
        fn_ty: &CxxType,
    ) -> Option<(SymbolId, usize)> {
        let info = self.get_class_info(class_id)?;
        for base in &info.bases {
            // 先查基类自身
            if let Some(bm) = self.find_virtual_method_by_name(base.class, name) {
                if let Some(base_fn_ty) = self.get_symbol(bm.symbol).map(|s| s.ty.clone()) {
                    if Self::signatures_match(fn_ty, &base_fn_ty) {
                        return Some((bm.symbol, bm.slot));
                    }
                }
            }
            // 递归查基类的基类
            if let Some((sym, slot)) = self.find_overridden_base_method(base.class, name, fn_ty) {
                return Some((sym, slot));
            }
        }
        None
    }

    /// 递归查找基类中的虚析构函数
    /// 返回 (基类虚析构符号 ID, vtable slot)
    fn find_virtual_base_dtor(&self, class_id: ClassId) -> Option<(SymbolId, usize)> {
        let info = self.get_class_info(class_id)?;
        for base in &info.bases {
            // 检查基类自身的虚方法中是否有析构函数
            if let Some(base_info) = self.get_class_info(base.class) {
                for vm in &base_info.virtual_methods {
                    if let Some(s) = self.get_symbol(vm.symbol) {
                        if matches!(s.kind, CxxSymbolKind::Destructor) {
                            return Some((vm.symbol, vm.slot));
                        }
                    }
                }
            }
            // 递归查基类的基类
            if let Some(result) = self.find_virtual_base_dtor(base.class) {
                return Some(result);
            }
        }
        None
    }

    /// 把本类析构登记进 `virtual_methods` (Itanium: 一个对象只有一个析构,
    /// 派生类析构**重写**基类虚析构的那一条槽, 不换槽)。
    ///
    /// 用户写的 `~D()` 与 sema 合成的隐式析构走同一入口。早期只有用户路径登记,
    /// 于是 `class D : B {}` (B 有虚析构) 的隐式析构不进入 `virtual_methods` →
    /// 布局层认为 `D` 没重写析构槽 → `_ZTV1D` 里留下 `B_dtor_complete` →
    /// `delete (B*)d` 只销毁基类部分。
    ///
    /// `base_virtual_dtor` = `find_virtual_base_dtor` 的结果; `None` 表示本类析构
    /// 是链上第一条虚析构 (新开一个槽)。
    fn register_virtual_dtor_slot(
        &mut self,
        class_id: ClassId,
        dtor_sym: SymbolId,
        base_virtual_dtor: Option<(SymbolId, usize)>,
    ) {
        // 分配 vtable slot
        let slot = match base_virtual_dtor {
            Some((_, base_slot)) => base_slot,
            None => self
                .get_class_info(class_id)
                .map(|info| info.virtual_methods.len())
                .unwrap_or(0),
        };
        // 与 Method 路径同理: 按**被重写的基析构符号**定位既有条目,
        // 不用槽号做键 (多继承下不同基链的槽号会撞号)。
        let overridden_base = base_virtual_dtor.map(|(s, _)| s);
        let same_slot = self.get_class_info(class_id).and_then(|info| {
            info.virtual_methods.iter().position(|vm| {
                vm.symbol == dtor_sym
                    || matches!((overridden_base, vm.overrides), (Some(b), Some(v)) if b == v)
            })
        });
        let info = match self.get_class_info_mut(class_id) {
            Some(i) => i,
            None => return,
        };
        if let Some(idx) = same_slot {
            let vm = &mut info.virtual_methods[idx];
            vm.symbol = dtor_sym;
            vm.slot = slot;
            vm.overrides = overridden_base;
        } else {
            info.virtual_methods.push(VirtualMethodInfo {
                symbol: dtor_sym,
                slot,
                overrides: overridden_base,
            });
        }
    }

    /// 检查一个方法是否是虚方法，返回其 vtable slot
    pub fn get_virtual_slot(&self, method: SymbolId) -> Option<usize> {
        let sym = self.get_symbol(method)?;
        let owner = sym.owner?;
        let class_id = ClassId::from(owner);
        let info = self.get_class_info(class_id)?;
        for vm in &info.virtual_methods {
            if vm.symbol == method {
                return Some(vm.slot);
            }
        }
        None
    }

    /// 注册一个类，返回 ClassId 和类作用域
    /// bases: 基类列表（名字字符串 + 访问控制 + 是否虚继承）
    pub fn register_class(
        &mut self,
        name: String,
        access: Access,
        bases: &[BaseClass],
    ) -> (ClassId, ScopeId) {
        // 复用前向登记遍的同名占位类符号。否则同一个类会有两个 ClassId:
        // 函数签名在类体之前构建, 绑到了没有成员、没有类作用域的占位 id,
        // 函数体里 `x.a` 就报 `member 'a' not found` (实测于 `int f(ns::P& x)`)。
        let class_sym = match self.find_forward_class_symbol(&name) {
            Some(existing) => {
                // 占位符只在第一遍的 (匿名) 命名空间作用域里, 这里补登记到
                // 当前作用域, 使后续非限定名查找能命中同一个符号。
                if let Some(sc) = self.scopes.get_mut(self.current_scope.0) {
                    if !sc
                        .symbols
                        .get(&name)
                        .map(|v| v.contains(&existing))
                        .unwrap_or(false)
                    {
                        sc.add_symbol(name.clone(), existing);
                    }
                }
                existing
            },
            None => self.add_symbol(name.clone(), CxxSymbolKind::Class, CxxType::Void, access),
        };
        let class_scope = self.push_scope(ScopeKind::Class);
        // 设置 owner
        if let Some(s) = self.scopes.get_mut(class_scope.0) {
            s.owner_symbol = Some(class_sym);
        }
        // 更新符号的类型为 Class
        if let Some(sym) = self.symbols.get_mut(class_sym.0) {
            sym.ty = CxxType::Class(ClassId(class_sym.0));
            sym.scope = class_scope;
        }
        // 确保 class_infos 长度足够
        let class_id = ClassId(class_sym.0);
        while self.class_infos.len() <= class_id.0 {
            self.class_infos.push(ClassInfo::default());
        }
        // 保存基类信息
        self.class_infos[class_id.0].bases = bases.to_vec();
        (class_id, class_scope)
    }

    /// 获取类的附加信息
    pub fn get_class_info(&self, class: ClassId) -> Option<&ClassInfo> {
        self.class_infos.get(class.0)
    }

    /// [class.bit]: 该字段符号若是位域, 给出它的位宽与具名性 (否则 None)。
    /// 布局层只从这一个入口取位域信息。
    pub fn bitfield_of(&self, sym: SymbolId) -> Option<crate::cpp::abi_layout::BitFieldMeta> {
        self.bitfield_widths.get(&sym).copied()
    }

    /// D256: 本字段声明的 `alignas` 要求列表 (无声明 = 空表)。
    /// 布局层只从这一个入口取这张表。
    pub fn declared_aligns_of(&self, sym: SymbolId) -> Vec<crate::cpp::abi_layout::AlignReq> {
        self.declared_aligns.get(&sym).cloned().unwrap_or_default()
    }

    /// 从 `start` 作用域沿父链逐级向上, 收集 Namespace / Class 作用域的名字
    /// (由内向外)。`skip_owner` 用于跳过「自己就是这个作用域的 owner」的
    /// 符号 (类符号自身的类作用域)。匿名命名空间与函数/块作用域不计入。
    fn scope_chain_names(&self, start: ScopeId, skip_owner: Option<SymbolId>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = start;
        let mut depth = 0usize;
        while depth < 64 {
            depth += 1;
            let (parent, kind, owner, ns_name) = match self.scopes.get(cur.0) {
                Some(sc) => (sc.parent, sc.kind, sc.owner_symbol, sc.ns_name.clone()),
                None => break,
            };
            let name = match kind {
                // 命名空间: 优先用作用域自带的 `ns_name` (前向注册遍不建
                // namespace 符号, 只有这个名字), 再退回 owner 符号名。
                ScopeKind::Namespace => ns_name.or_else(|| {
                    owner
                        .and_then(|o| self.symbols.get(o.0))
                        .map(|s| s.name.clone())
                }),
                ScopeKind::Class => match owner {
                    Some(oid) if Some(oid) != skip_owner => {
                        self.symbols.get(oid.0).map(|s| s.name.clone())
                    },
                    _ => None,
                },
                _ => None,
            };
            if let Some(n) = name {
                if !n.is_empty() {
                    out.push(n);
                }
            }
            match parent {
                Some(p) => cur = p,
                None => break,
            }
        }
        out
    }

    /// 当前作用域下名字 `name` 的限定名 (`ns::Outer::Inner`)。
    fn qualified_name_in_current_scope(&self, name: &str) -> String {
        let mut parts = self.scope_chain_names(self.current_scope, None);
        parts.reverse();
        parts.push(name.to_string());
        parts.join("::")
    }

    /// 类的**限定源语言名** (`ns::Outer::Inner`), Itanium `_ZTV` / `_ZTI` /
    /// `_ZTS` 符号 mangle 的唯一名字来源.
    ///
    /// 之前直接把符号表的 `sym.name` (不含嵌套前缀) 交给布局层 mangle,
    /// 于是 `ns::Widget` 的 vtable/typeinfo 发成了 `_ZTV6Widget` —— 与全局作
    /// 用域同名类 `Widget` 直接冲突, 也无法与 g++ 产出的
    /// `_ZTIN2ns6WidgetE` 匹配 (同一 TU 内自洽, 跨 TU / 与 libstdc++ 互操作即
    /// 错). 布局层本身已支持限定名 (见
    /// `rtti_symbols_are_derived_from_real_class_name_not_id`), 这里负责编
    /// 出限定名.
    pub fn qualified_class_name(&self, class: ClassId) -> String {
        let sym_id = class.as_symbol();
        let (own, scope) = match self.symbols.get(sym_id.0) {
            Some(s) => (s.name.clone(), s.scope),
            None => return String::new(),
        };
        let mut parts = self.scope_chain_names(scope, Some(sym_id));
        parts.reverse();
        parts.push(own);
        parts.join("::")
    }

    /// 查找与当前作用域下 `name` 的**限定名**完全一致、且尚未推入类作用域的
    /// 占位 Class 符号 (由 `register_classes_deep` 第一遍登记)。
    fn find_forward_class_symbol(&self, name: &str) -> Option<SymbolId> {
        let qualified = self.qualified_name_in_current_scope(name);
        for s in &self.symbols {
            if !matches!(s.kind, CxxSymbolKind::Class) || s.name != name {
                continue;
            }
            let cid = ClassId::from(s.id);
            // 已有类作用域 = 完整定义过, 不能重复占用同一个符号
            if self.class_scope(cid).is_some() {
                continue;
            }
            if self.qualified_class_name(cid) == qualified {
                return Some(s.id);
            }
        }
        None
    }

    /// 获取类的附加信息（可变）
    pub fn get_class_info_mut(&mut self, class: ClassId) -> Option<&mut ClassInfo> {
        self.class_infos.get_mut(class.0)
    }

    /// 获取类作用域（通过类符号 ID）
    pub fn class_scope(&self, class: ClassId) -> Option<ScopeId> {
        // 类符号关联的作用域就是类作用域
        // 我们约定：类符号的 scope 字段指向包围它的作用域，而类自己的作用域
        // 是紧跟其后创建的。这里简化：遍历 scopes 找 owner == class_sym 的。
        let class_sym = class.as_symbol();
        for s in &self.scopes {
            if s.owner_symbol == Some(class_sym) {
                return Some(s.id);
            }
        }
        None
    }

    /// 类是否已**完整定义** (有类体)。这是完整性的唯一真源 (见
    /// [`ClassInfo::is_complete`] 注释: 不能用 `class_scope().is_some()` 反推)。
    pub fn is_class_complete(&self, class: ClassId) -> bool {
        self.class_infos
            .get(class.0)
            .map(|c| c.is_complete)
            .unwrap_or(false)
    }

    /// 不完整类型的可读诊断名 (`'struct Foo'` / `'Foo'`)。
    fn incomplete_type_name(&self, class: ClassId) -> String {
        self.symbols
            .get(class.0)
            .map(|s| s.name.clone())
            .unwrap_or_default()
    }

    /// 同名类符号的 `[名#id 完整=yes/no …]` 清单 (仅诊断用, 见 `parse_base_specs`)。
    /// 只列**能当成类**的同名符号, 顺序与 `resolve_base_class` 的命中顺序一致, 第一个
    /// 就是本次实际选中的那枚。
    fn same_named_class_report(&self, name: &str) -> String {
        let list = self.lookup_unqualified(name);
        let items: Vec<String> = list
            .iter()
            .filter_map(|&sym| self.class_of_symbol(sym, 0))
            .map(|id| format!("{}#{} complete={}", name, id.0, self.is_class_complete(id)))
            .collect();
        if items.is_empty() {
            String::new()
        } else {
            format!(" [同名类符号 {} 枚: {}]", items.len(), items.join(", "))
        }
    }

    /// 沿作用域链打印包围上下文 (`fn::name <- class::name <- ns`), 仅诊断用。
    fn completion_context(&self) -> String {
        let mut out = Vec::new();
        let mut cur = self.current_scope;
        for _ in 0..24 {
            let Some(sc) = self.scopes.get(cur.0) else {
                break;
            };
            let owner = sc
                .owner_symbol
                .and_then(|s| self.symbols.get(s.0))
                .map(|s| s.name.clone())
                .unwrap_or_default();
            let ns = sc.ns_name.clone().unwrap_or_default();
            let seg = match sc.kind {
                ScopeKind::Global => "global".to_string(),
                ScopeKind::Namespace => format!("ns({ns})"),
                ScopeKind::Class => format!("class({owner})"),
                ScopeKind::Function => format!("fn({owner})"),
                ScopeKind::Block => format!("block({})", owner),
            };
            out.push(seg);
            let Some(p) = sc.parent else { break };
            if p == cur {
                break;
            }
            cur = p;
        }
        out.reverse();
        out.join(" :: ")
    }

    /// 要求 `ty` (及其数组元素类型递归) 在当前点是**完整类型**。
    ///
    /// 指针 / 引用 (`Pointer` / `LValueRef` / `RValueRef`) 永远不需要所指类型
    /// 完整 ([basic.types]), 故不递归进入; 只有出现在按值语境 (对象定义 /
    /// sizeof / 成员访问 / 按值形参返回 / 继承 / new / delete / typeid /
    /// dynamic_cast) 的 `Class` 才要求完整。
    ///
    /// 诊断定位 (`DCC_INCOMPLETE_DEBUG=1`): 这条错误本身**没有源位置**, 因为
    /// `require_complete_type` 只知道类型、不知道是谁在要求完整。而 GCC 那一墙
    /// (24/26 个 TU 同一个 `__dcc_template_*` 不完整) 缺的恰恰是「哪个使用点、
    /// 在哪个函数/类里」—— 收集端 (`native.rs::collect_template_refs_from_*`) 没有
    /// 把这个实例送进实例化工作表的那个点。这里沿作用域链打出包围上下文, 一次
    /// 编译就能定位到具体的函数/类, 不必靠二分源码猜。
    fn require_complete_type(&self, ty: &CxxType) -> Result<(), String> {
        match ty {
            CxxType::Class(c) => {
                if self.is_class_complete(*c) {
                    Ok(())
                } else {
                    let name = self.incomplete_type_name(*c);
                    if std::env::var_os("DCC_INCOMPLETE_DEBUG").is_some() {
                        eprintln!("[dcc-incomplete] '{name}' <- {}", self.completion_context());
                    }
                    Err(format!("invalid use of incomplete type '{name}'"))
                }
            },
            // 数组的**元素**必须完整 (T[N] 要能求出尺寸)。指针元素天然完整。
            CxxType::Array(inner, _) => self.require_complete_type(inner),
            _ => Ok(()),
        }
    }

    /// 最近的**包围命名空间 / 全局作用域**: 从 `self.current_scope` 沿父链上
    /// 溯, 跳过 Class / Function / Block 作用域。
    ///
    /// [basic.scope.class]: 类成员声明里由 elaborated-type-specifier 引入的新
    /// tag 属于包围它的命名空间, 不是类作用域 (否则会变成包围类的一个成员名
    /// 槽位, 且后续 `class X` 完整定义从作用域链里找不到同一个符号 → ClassId
    /// 分裂)。
    fn nearest_enclosing_namespace_scope(&self) -> ScopeId {
        let mut cur = self.current_scope;
        for _ in 0..64 {
            let Some(sc) = self.scopes.get(cur.0) else {
                break;
            };
            match sc.kind {
                ScopeKind::Class | ScopeKind::Function | ScopeKind::Block => match sc.parent {
                    Some(p) => cur = p,
                    None => break,
                },
                _ => break,
            }
        }
        cur
    }

    /// 按需把一个**从未声明过**的 tag 名登记成不完整 (前向) 类符号，返回其
    /// [`ClassId`]。这是 [dcl.type.elab] 「elaborated-type-specifier 首次引入
    /// tag」的 native 建模 (GCC/glibc 头里大量 `struct X *p;` / `struct X
    /// arr[N];` 形态走这条路)。与 `register_classes_deep` 的前向登记同构:
    /// 只建 Class 符号 + pad class_infos, **不 push 类作用域** (is_complete 保持
    /// false)。后续真正的完整定义经 `build_decl::Class` 的 existing 分支复用同
    /// 一个 ClassId。
    fn register_forward_class(&mut self, name: &str) -> Result<ClassId, String> {
        // 切到最近的命名空间/全局作用域登记 (见 nearest_enclosing_namespace_scope)。
        let target = self.nearest_enclosing_namespace_scope();
        let saved = self.current_scope;
        self.current_scope = target;
        // 去重: 已有同名限定且未完整定义的 Class 占位符 → 复用。
        let existing = self.find_forward_class_symbol(name);
        let class_sym = match existing {
            Some(sym) => sym,
            None => {
                // add_symbol 无条件写入 self.current_scope (= target)。
                let sym = self.add_symbol(
                    name.to_string(),
                    CxxSymbolKind::Class,
                    CxxType::Void,
                    Access::Public,
                );
                if let Some(s) = self.symbols.get_mut(sym.0) {
                    s.ty = CxxType::Class(ClassId(sym.0));
                }
                sym
            },
        };
        let class_id = ClassId(class_sym.0);
        while self.class_infos.len() <= class_id.0 {
            self.class_infos.push(ClassInfo::default());
        }
        // is_complete 保持 false (ClassInfo::default)。
        self.current_scope = saved;
        Ok(class_id)
    }

    // --- HIR 构建 ---

    /// 获取构建好的 HIR
    pub fn hir(&self) -> &HirTranslationUnit {
        &self.hir
    }

    /// 消费 Sema，返回 HIR
    pub fn into_hir(self) -> HirTranslationUnit {
        self.hir
    }

    /// 获取符号向量（用于测试和外部使用）
    pub fn take_symbols(&mut self) -> Vec<CxxSymbol> {
        std::mem::take(&mut self.symbols)
    }

    /// M54: 把浮点字面量文本剥成数值部分 (去精度后缀)。
    ///
    /// 词法器将 `0.5f` / `2.5l` 的后缀留在同一个数字 token 里, 而下游按
    /// `text.parse::<f64>()` / `float80::from_decimal(text)` 取值: 带后缀的文本
    /// **解析失败 → 静默变 0.0** (实测 `float x = 0.5f; if (x < 1.0f)` 恒为假,
    /// 而同一份代码的 C 路径正确)。
    ///
    /// 后缀**不能丢**的是它携带的类型: [lex.fcon] 的 `f`/`l` 分别表示
    /// `float` / `long double`, 由 [`crate::cpp::const_text::float_literal_bits`]
    /// 在类型标注处用掉 (与 [`crate::cpp::const_text::int_literal_type`] 同一手法:
    /// 文本→类型单一真源在 const_text, 不在调用点各自解析)。
    fn float_literal_value_text(text: &str) -> String {
        crate::cpp::const_text::float_literal_digits(text)
    }

    // --- HIR 构建辅助 ---

    fn add_expr(&mut self, kind: HirExprKind, ty: CxxType) -> HirExprId {
        // D303 [temp.inst]/8: 「使用」是隐式成员体实例化的唯一触发器。每条 HIR 节点
        // 都经这座漏斗, 因此引用到哪个函数符号只需在此登记一处 (而不是在十几个
        // 调用构造点各补一句, 那种写法必然漏掉后加的形)。
        if let Some(sym) = self.odr_used_sym_of(&kind) {
            self.odr_used.insert(sym);
        }
        let id = HirExprId(self.hir.exprs.len());
        self.hir.exprs.push(HirExpr { id, kind, ty });
        id
    }

    /// D303: 一条 HIR 节点里有没有「被用到的函数符号」。三类:
    ///   * `Call` 的 `Direct` / `Virtual` 目标 —— 实打实的调用;
    ///   * `MethodRef` —— 成员名作为值出现 (取函数指针、绑 `->*`)；
    ///   * `Global` 且符号是函数样 —— 函数名 decay 成指针 (初值表、实参都算使用)。
    ///
    /// 构造/析构**不在这里**: 它们走 `HirCallee::{Constructor,Destructor}` 与
    /// `Construct`/`Destroy`, 只带 `ClassId` 不带符号 (隐式构造/析构由对象生命周期
    /// 驱动)。因此实例的 ctor/dtor 体一律构建, 见 [`Sema::instance_member_body_required`]。
    fn odr_used_sym_of(&self, kind: &HirExprKind) -> Option<SymbolId> {
        match kind {
            HirExprKind::Call { callee, .. } => match callee {
                HirCallee::Direct(sym) | HirCallee::Virtual { method: sym, .. } => Some(*sym),
                _ => None,
            },
            HirExprKind::MethodRef { method, .. } => Some(*method),
            HirExprKind::Global(sym) => match self.get_symbol(*sym) {
                Some(s)
                    if matches!(
                        s.kind,
                        CxxSymbolKind::Function | CxxSymbolKind::Method
                    ) =>
                {
                    Some(*sym)
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn add_stmt(&mut self, kind: HirStmtKind) -> HirStmtId {
        let id = HirStmtId(self.hir.stmts.len());
        self.hir.stmts.push(HirStmt { id, kind });
        id
    }

    fn add_body(&mut self, stmts: Vec<HirStmtId>) -> HirBodyId {
        let id = HirBodyId(self.hir.bodies.len());
        self.hir.bodies.push(HirBody {
            id,
            stmts,
            ctor_initializers: Vec::new(),
        });
        id
    }

    /// 将不带限定的名字解析为类符号 (用于 `T(args...)` 函数式构造与模板类型 id).
    /// 先走作用域链; 未命中时回退到全符号表扫描 —— stub 头里定义在
    /// `namespace std` 内的类不在当前函数的作用域链上.
    /// 回退时只取已完整注册的类 (拥有自己的 class scope):
    /// 第一遍 register_classes_deep 只为前向声明建符号, 不 push scope,
    /// 按名字会优先命中那个空壳.
    fn resolve_class_symbol(&self, name: &str) -> Option<SymbolId> {
        if let Some(sym) = self
            .lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(self.get_symbol(s).map(|sym| sym.kind), Some(CxxSymbolKind::Class)))
        {
            return Some(sym);
        }
        let candidates: Vec<SymbolId> = self
            .symbols
            .iter()
            .filter(|s| s.name == name && matches!(s.kind, CxxSymbolKind::Class))
            .map(|s| s.id)
            .collect();
        candidates
            .iter()
            .find(|&&id| self.class_scope(ClassId::from(id)).is_some())
            .or_else(|| candidates.first())
            .copied()
    }

    /// D31: **嵌套 enum 的类型身份回退**, 与 `resolve_class_symbol` 同构。
    ///
    /// parser 会把类型位置的限定名 `T::ut` 剥成短名 `ut` (与 `std::X` 同一约定),
    /// 于是类外使用点拿着裸名在**全局作用域**找 —— 而 `register_enum` 把枚举符号
    /// 登记在**类作用域**里。Class 符号早已有一条全局按名兜底 (正因如此 `T::Inner`
    /// 在类外能用、`T::ut` 不能), 这里给 Enum 补上同一条。
    ///
    /// **仅当全局候选唯一时才接受**：名字被剥成短名后 owner 信息已丢失, 而两个类
    /// 各写一个 `enum E` 在 C++ 里是**两个不同类型** —— 若按名取第一个, 会把今天的
    /// 硬错变成「选中另一个类的同名枚举」的**静默错值** (枚举器集合与底层值都不同)。
    /// 歧义时返回 None, 维持原有干净拒绝。
    fn resolve_enum_symbol(&self, name: &str) -> Option<SymbolId> {
        // 先沿当前作用域链——这是正常的名字查找, 不需要唯一性守卫。
        if let Some(sym) = self
            .lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(self.get_symbol(s).map(|sym| sym.kind), Some(CxxSymbolKind::Enum)))
        {
            return Some(sym);
        }
        // 再全局按名扫, 且只在唯一候选时放行。
        let candidates: Vec<SymbolId> = self
            .symbols
            .iter()
            .filter(|s| s.name == name && matches!(s.kind, CxxSymbolKind::Enum))
            .map(|s| s.id)
            .collect();
        if candidates.len() == 1 {
            candidates.first().copied()
        } else {
            None
        }
    }

    /// 枚举符号的底层整数类型 (无显式底层类型时按 int, 与 C++ 一致).
    fn enum_underlying_ty(s: &CxxSymbol) -> CxxType {
        match s.ty {
            CxxType::Integer { .. } | CxxType::Bool => s.ty.clone(),
            _ => CxxType::Integer {
                bits: 32,
                signed: true,
            },
        }
    }

    /// 按「剥到末段名」的方式解析一个限定类型名.
    ///
    /// dcc 把 namespace 扁平化: `namespace std { struct input_iterator_tag {}; }`
    /// 登记的符号名是 `input_iterator_tag`。但 `sizeof(std::X)` / 模板实参 /
    /// `typename Iter::value_type` 这类位置的 parser 会原样保留 `std::X`,
    /// 于是名字查找会落空。这里从最短的尾段开始逐级回查 Class / TypeAlias /
    /// Enum 符号, 作为限定名解析失败时的统一兜底 (单一真源, 不区分调用点)。
    fn resolve_qualified_type_by_tail(&self, name: &str) -> Option<CxxType> {
        if !name.contains("::") {
            return None;
        }
        Self::resolve_type_symbol_by_name(&self.symbols, name)
    }

    /// 符号表里的**类型名 → `CxxType`** 唯一真源 (Class / TypeAlias / Enum)。
    ///
    /// WHY 是自由形式的关联函数而不是 `&self` 方法: `Sema` 在 native 管线里被
    /// `into_hir()` **消费掉**, 而链接期的 `sizeof(class)` / `offsetof(class, f)`
    /// 折叠发生在其后 (`build_program` 拿到 `abi_map` 时) —— 那一步同样只需要
    /// 符号表, 不需要作用域链。把这条规则从方法里抽出来, 两个阶段共用**同一份**
    /// 名字解析; 各写一份的话,「代码里读的类」与「初值里算尺寸的类」可能是同名
    /// 的两个不同类型 (静默错值)。语义与 `resolve_qualified_type_by_tail` 逐字
    /// 一致, 只是也接受简单名。
    pub fn resolve_type_symbol_by_name(
        symbols: &[CxxSymbol],
        name: &str,
    ) -> Option<CxxType> {
        // `Enum::enumerator` (如 `sizeof(Scoped::A)`): 枚举量不是类型, 但它在
        // sizeof 的类型位置合法且结果等于底层类型 (GCC 同义), 因此按限定符
        // 对应的枚举类型返回.
        if let Some(pos) = name.rfind("::") {
            let qual = name[..pos].rsplit("::").next().unwrap_or(&name[..pos]);
            for s in symbols.iter().filter(|s| s.name == qual) {
                if matches!(s.kind, CxxSymbolKind::Enum) {
                    return Some(Self::enum_underlying_ty(s));
                }
            }
        }
        let short = name.rsplit("::").next()?;
        for s in symbols.iter().filter(|s| s.name == short) {
            match s.kind {
                CxxSymbolKind::Class => return Some(CxxType::Class(ClassId::from(s.id))),
                CxxSymbolKind::TypeAlias => {
                    if !matches!(s.ty, CxxType::Void) {
                        return Some(s.ty.clone());
                    }
                },
                CxxSymbolKind::Enum => return Some(Self::enum_underlying_ty(s)),
                _ => {},
            }
        }
        None
    }

    /// [expr.type.conv] 的**唯一**语义出口: 当一个调用的被调名解析出来是**类型**时,
    ///   * 类类型 (含 typedef / 别名指向的类) → [`Self::build_class_temporary`],
    ///     即与源码直接写 `S(args)` **完全同一条**构造路径 (实参→构造器的选择、
    ///     函数级临时槽的发射都在那里, 没有第二份实现);
    ///   * 标量类型 → D60 既有的 `HirExprKind::Cast`, 零实参是值初始化 (`T()` → 0);
    ///   * 标量 + 多于一个实参 → 非法程序, 如实报错 (绝不静默取第一个)。
    ///
    /// 为什么必须只有一个函数: 同一件事此前在 `Call` 臂里写了**两遍**的判据
    /// (裸名 `Ident` 一遍), 于是限定写法 `outer::l (v)` (`l` 是 `outer` 的 typedef
    /// 成员, GCC `wide-int.h` / `poly-int.h` 的 `wi::precision_type (…)` 同款) 没有
    /// 第二条, 只能报 `'l' is a type, not a value` (D212 的 G3)。名字消解由调用点
    /// 负责 (那里才知道书写形态), **类型 → 值**这一步只此一份。
    fn functional_cast_or_temporary(
        &mut self,
        ty: CxxType,
        args: &[CppExpr],
        display: &str,
    ) -> Result<HirExprId, String> {
        // 别名/typedef 指向**类**时 (`typedef generic_wide_int<wide_int_storage>
        // wide_int;`, GCC `wide-int.h:343`), `wide_int (val, bound)` 是函数式
        // **临时量构造**而不是标量 cast。
        if let CxxType::Class(class_id) = ty {
            return self.build_class_temporary(class_id.as_symbol(), args);
        }
        match args {
            [] => {
                // value-init 标量 → 0
                Ok(self.add_expr(HirExprKind::IntLiteral(0), ty))
            },
            [a] => {
                let e = self.build_expr(a)?;
                Ok(self.add_expr(
                    HirExprKind::Cast {
                        expr: e,
                        target: ty.clone(),
                        kind: crate::cpp::hir::CastKind::Static,
                    },
                    ty,
                ))
            },
            _ => Err(format!(
                "functional cast '{}' expects 0 or 1 argument",
                display
            )),
        }
    }

    /// 构造类临时对象 `T(args...)`:
    /// 为函数级临时量槽调用构造器, 并以逗号表达式将
    /// 临时量本身作为结果值 (与 `T t(args); t` 的局部构造形式同构).
    fn build_class_temporary(
        &mut self,
        class_sym: SymbolId,
        args: &[CppExpr],
    ) -> Result<HirExprId, String> {
        let class_ty = CxxType::Class(ClassId::from(class_sym));
        let tmp_name = format!("__dcc_tmp{}", self.temp_counter);
        self.temp_counter += 1;
        let tmp =
            self.add_symbol(tmp_name, CxxSymbolKind::Variable, class_ty.clone(), Access::Private);
        self.func_temps.push(tmp);
        let mut hir_args = Vec::new();
        for a in args {
            hir_args.push(self.build_expr(a)?);
        }
        let object = self.add_expr(HirExprKind::Local(tmp), class_ty.clone());
        let place =
            self.add_expr(HirExprKind::AddressOf(object), CxxType::ptr(Box::new(class_ty.clone())));
        let construct = self.add_expr(
            HirExprKind::Construct {
                class: ClassId::from(class_sym),
                place,
                ctor: self.resolve_ctor_symbol(ClassId::from(class_sym), &hir_args),
                args: hir_args,
                variant: crate::cpp::hir::CtorVariant::Complete,
            },
            CxxType::Void,
        );
        let value = self.add_expr(HirExprKind::Local(tmp), class_ty.clone());
        Ok(self.add_expr(
            HirExprKind::Comma {
                lhs: construct,
                rhs: value,
            },
            class_ty,
        ))
    }

    /// D69: 若 `ty` 是「由 k 层 `Pointer` 包裹、叶子为 `Auto`/`DecltypeAuto`」的
    /// auto declarator 类型, 返回指针层数 `Some(k)` (k >= 1)。裸 `Auto` (k=0) 由
    /// `LocalVar` 的专用臂处理, 本谓词对它返回 `None`; 叶子非 Auto、或含指针以外的
    /// 修饰 (Reference/Array/Function…) 也返回 `None`。
    /// D216: 块作用域 `extern` 声明与外层实体的**类型一致性**判据 ([basic.link]/4)。
    ///
    /// 数组只比**元素类型**, 不比边界: `CxxType::Array(elem, Option<usize>)` 的
    /// 边界本就是 `None`-可知的 ([dcl.array]/2 允许 `extern int a[];` 之后再给
    /// 边界), 而文件作用域与块作用域两条书写路径对 `NUM_MACHINE_MODES` 这类
    /// 依赖边界的折叠时点也不同 —— 比边界只会造出假诊断, 不是实体身份的一部分。
    ///
    /// 这不是「放松检查」: 元素类型 (含 `Class` 身份、指针层、函数签名) 全都要
    /// 相等, 而那才是 redeclare 一个**别的**对象会碰到的那位。
    fn extern_entity_ty_matches(entity: &CxxType, written: &CxxType) -> bool {
        match (entity, written) {
            (CxxType::Array(a, _), CxxType::Array(b, _)) => {
                Self::extern_entity_ty_matches(a, b)
            },
            _ => entity == written,
        }
    }

    /// [basic.name]/1: 同一个名字在符号表里可以**并存**一个类型实体与一个值实体
    /// (`enum mode_class {…}` 与 `extern const unsigned char mode_class[N]`)。
    /// 本函数是**值上下文**的选择器: 在候选里取第一个真正能当值用的实体
    /// (对象 / 函数 / 成员函数 / 枚举量 / 字段); 一个都没有时返回 `None`,
    /// 由调用点保留「第一个候选」让 `is not a value` 那条点名类别的硬错照旧触发。
    ///
    /// 为什么必须有它而不是 `syms[0]`: 登记表顺序是实现细节, 把它当名字解析规则
    /// 会让「先写类型后写同名对象」与「先写同名对象后写类型」得到两种不同结果 ——
    /// 而 C++ 对这两种书写都给同一个答案。
    fn select_value_symbol(&self, syms: &[SymbolId]) -> Option<SymbolId> {
        syms.iter().copied().find(|sid| {
            matches!(
                self.get_symbol(*sid).map(|s| s.kind),
                Some(
                    CxxSymbolKind::Variable
                        | CxxSymbolKind::Function
                        | CxxSymbolKind::Method
                        | CxxSymbolKind::EnumConstant
                        | CxxSymbolKind::Field
                )
            )
        })
    }

    fn auto_leaf_ptr_depth(ty: &MangleType) -> Option<usize> {
        let mut depth = 0usize;
        let mut cur = ty;
        loop {
            match cur {
                MangleType::Auto | MangleType::DecltypeAuto => {
                    return if depth > 0 { Some(depth) } else { None };
                },
                MangleType::Pointer { to: inner, .. } => {
                    depth += 1;
                    cur = inner;
                },
                _ => return None,
            }
        }
    }

    /// D69: [dcl.type.auto.deduct] 对 `auto *..*` (k 层) 与 init 类型 `U` 的推导 ——
    /// 先对 `U` 做数组→指针 decay, 要求 decay 后至少有 k 层连续指针; 命中则变量类型
    /// = decay(`U`) (剥 k 层得 T、再把同样的 k 层套回 T 恰等于 decay(`U`)), 层数不足
    /// (非指针初值配 `auto *`) 返回 `None`, 由调用点**干净拒绝**, 绝不静默给错类型。
    fn auto_deduce_ptr_ty(u: &CxxType, k: usize) -> Option<CxxType> {
        let du = match u {
            CxxType::Array(elem, _) => CxxType::ptr(elem.clone()),
            other => other.clone(),
        };
        let mut layers = 0usize;
        let mut cur = du.clone();
        while let CxxType::Pointer { to: inner, .. } = cur {
            layers += 1;
            cur = *inner;
        }
        if layers >= k {
            Some(du)
        } else {
            None
        }
    }

    /// D204: [`Self::auto_leaf_ptr_depth`] 的引用对偶 —— `auto &` / `const auto &` /
    /// `auto &&` 的 Auto 叶子位于 k 层引用**之下** ([dcl.type.auto.deduct]/4:
    /// P = `T&` 时先从 A 推 T, 引用层再套回 T)。
    fn auto_leaf_ref_depth(ty: &MangleType) -> Option<usize> {
        let mut depth = 0usize;
        let mut cur = ty;
        loop {
            match cur {
                MangleType::Auto | MangleType::DecltypeAuto => {
                    return if depth > 0 { Some(depth) } else { None };
                },
                MangleType::Reference { to: inner, .. } => {
                    depth += 1;
                    cur = inner;
                },
                _ => return None,
            }
        }
    }

    /// 紧贴 Auto 叶子那一层引用的 `to_cv` —— `const auto &` 的 `const` 限定的是
    /// **被绑定的对象**, 不是引用本身 ([dcl.init.ref]/5), 而「能否用 prvalue 初始化」
    /// 判的正是它。链上没有引用 (非引用声明符) 时给 `NONE`。
    fn auto_leaf_ref_to_cv(ty: &MangleType) -> CvBits {
        let mut cur = ty;
        let mut last = CvBits::NONE;
        loop {
            match cur {
                MangleType::Auto | MangleType::DecltypeAuto => return last,
                MangleType::Reference { to_cv, to } => {
                    last = *to_cv;
                    cur = to;
                },
                _ => return CvBits::NONE,
            }
        }
    }

    /// D204: [dcl.type.auto.deduct]/4 + [dcl.type.fc]/9 —— 把推导出的被绑对象类型
    /// `referred` 填回声明符的 Auto 叶子。引用坍缩使结果恒为**单层左值引用**
    /// (`T& &&` -> `T&`), cv 位取自声明符紧贴叶子那一层。
    fn auto_deduce_ref_ty(ty: &MangleType, referred: CxxType) -> Option<CxxType> {
        Self::auto_leaf_ref_depth(ty)?;
        let cv = Self::auto_leaf_ref_to_cv(ty);
        Some(CxxType::lref_cv(cv, Box::new(referred)))
    }

    /// 诊断用类型名。**只**进错误文本, 不参与任何语义判定; 表达不了的形状退回
    /// `Debug`, 宁可难看也不给一个可能误导的名字。
    fn type_display(&self, ty: &CxxType) -> String {
        match ty {
            CxxType::Void => "void".to_string(),
            CxxType::Bool => "bool".to_string(),
            CxxType::Integer { bits, signed } => format!(
                "{}{}",
                if *signed { "" } else { "unsigned " },
                match bits {
                    8 => "char",
                    16 => "short",
                    32 => "int",
                    64 => "long long",
                    n => return format!("{}int{}", if *signed { "" } else { "unsigned " }, n),
                }
            ),
            CxxType::Float { .. } => "float".to_string(),
            CxxType::Pointer { to, .. } => format!("{} *", self.type_display(to)),
            CxxType::LValueRef { to, .. } => format!("{} &", self.type_display(to)),
            CxxType::RValueRef { to, .. } => format!("{} &&", self.type_display(to)),
            CxxType::Array(elem, Some(n)) => format!("{}[{}]", self.type_display(elem), n),
            CxxType::Array(elem, None) => format!("{}[]", self.type_display(elem)),
            other => format!("{:?}", other),
        }
    }

    /// D204: [stmt.for]/1.4-1.5 —— range-based for 的展开。
    ///
    /// 产出的仍是经典形态
    /// ```text
    /// { auto&& __range = range-expression;
    ///   auto&& __begin = begin-expr; auto&& __end = end-expr;
    ///   for ( ; __begin != __end ; ++__begin ) { range-declaration = *__begin; statement } }
    /// ```
    /// 每一步都**委托回既有机制**: `__range`/`__begin`/`__end` 声明成
    /// `MangleType::DecltypeAuto` 走 [`Self`] 的 `CppStmt::LocalVar` 臂 (左值绑引用 /
    /// prvalue 物化 / 数组按 [dcl.array] 保持数组型), 循环变量的初值 `*__begin` 也只有
    /// 在那里才有类型; 重载决议、隐式转换、析构帧全部复用同一条流水线, 不存在第二份
    /// 迷你求值器。
    ///
    /// 与标准文本的唯一偏离: 标准把 `range-declaration` 放在**结束测试之前**
    /// (`if (!(__begin != __end)) break;`), 于是一次正常结束的循环会用 `*__begin`
    /// 多构造并多析构一个**丢弃**的对象, 其中最后一次 `__begin == __end`, 即**解引用
    /// end 迭代器**。本实现把结束测试提到前面: 对每个良好定义的程序可观察行为相同
    /// (被丢弃的对象没有可观察副作用), 而解引用 end 在 GCC 自己的容器上是真实的越界读。
    fn build_range_for(
        &mut self,
        decl: &CppStmt,
        range_expr: &CppExpr,
        body: &CppBody,
    ) -> Result<HirStmtId, String> {
        // for-range-declaration: 单 declarator 的 LocalVar, 或 LocalVarList 里恰好
        // 一个 declarator (`for (int x : c)` / `for (auto &x : c)`)。
        let single = match decl {
            CppStmt::LocalVar { .. } => Some(decl.clone()),
            other => other
                .as_local_var_stmts()
                .filter(|v| v.len() == 1)
                .map(|v| v[0].clone()),
        };
        let loop_stmt = single.ok_or_else(|| {
            "range-based for: for-range-declaration must be a single simple-declaration".to_string()
        })?;
        let (loop_ty, loop_name, loop_vol, loop_const) = match &loop_stmt {
            CppStmt::LocalVar {
                ty,
                name,
                is_volatile,
                is_const,
                ..
            } => (ty.clone(), name.clone(), *is_volatile, *is_const),
            _ => return Err("range-based for: for-range-declaration is not a variable".into()),
        };

        let seq = self.temp_counter;
        self.temp_counter += 3;
        let range_name = format!("__dcc_rf_range_{}", seq);
        let begin_name = format!("__dcc_rf_begin_{}", seq);
        let end_name = format!("__dcc_rf_end_{}", seq);

        // range-for 自身的声明作用域 + 析构帧 (`__range`/`__begin`/`__end` 在循环
        // 结束后逆序析构, 与经典 `for` 的 init 作用域同一约定)。
        self.push_scope(ScopeKind::Block);
        self.dtor_frames.push(DtorFrame::LoopBoundary);
        self.dtor_frames.push(DtorFrame::Block(Vec::new()));

        let out: Result<Vec<HirStmtId>, String> = (|| -> Result<Vec<HirStmtId>, String> {
            // 1) `auto&& __range = range-expression;` —— range-expression 只求值一次。
            //    展开出来的每一条声明都必须**留在同一个 Compound 里**, 否则后面的
            //    `*__begin` / `++__begin` 引用到一个从未发出的局部量 (lower 期
            //    `local variable not found`)。
            let range_decl = self.build_stmt(&CppStmt::LocalVar {
                ty: MangleType::DecltypeAuto,
                name: range_name.clone(),
                init: Some(range_expr.clone()),
                is_volatile: false,
                is_const: false,
            })?;
            let mut head = vec![range_decl];
            let range_ty = self
                .lookup_unqualified(&range_name)
                .into_iter()
                .filter_map(|s| self.get_symbol(s).map(|x| x.ty.clone()))
                .next()
                .ok_or_else(|| format!("range-based for: `__range` ({}) 未登记", range_name))?;

            // 2) begin/end 表达式。[stmt.for]/1 的三条来源:
            //    * 数组 (含 `auto (&__range)[N]`) -> 首元素 / 一过尾, 不查 `begin`;
            //    * 其余一律**成员优先** ([iterator.range]/1), 成员不存在才退回自由
            //      函数 `begin(__range)` / `end(__range)` (ADL 的替身: dcc 的非限定查找)。
            let mut bound = &range_ty;
            while let CxxType::LValueRef { to, .. } | CxxType::RValueRef { to, .. } = bound {
                bound = to;
            }
            let (begin_expr, end_expr) = match bound {
                CxxType::Array(_, Some(_)) => {
                    // [stmt.for]/1.2 的数组情形**尚未**正确落地:
                    //   * `&__range[0]` 形态 → `multi-index on non-array/pointer`
                    //     (`__range` 是 `T (&)[N]`, 下标落在引用上);
                    //   * `__range + 0` / `__range + N` 形态能编过, 但产出的循环**不终止**
                    //     (实测 `/tmp/rf3.cpp` 挂死: `__begin`/`__end` 的加法落到了
                    //     `T (*)[N]` 而非 `T *`, 步进量与比较对象都不是元素指针)。
                    // 宁可在**这里**干净拒绝, 也不发一个会静默死循环的程序 —— 台账红线
                    // 「守零静默错值」。见 task #24。
                    return Err(
                        "range-based for over a C array: begin/end lowering not implemented (task #24)"
                            .to_string(),
                    );
                },
                other => {
                    let cls = match other {
                        CxxType::Class(cid) => Some(*cid),
                        _ => None,
                    };
                    let has_member = |name: &str| match cls {
                        Some(cid) => !self.lookup_in_class(cid, name).0.is_empty(),
                        None => false,
                    };
                    let pick = |name: &str| -> CppExpr {
                        if has_member(name) {
                            CppExpr::Call(
                                Box::new(CppExpr::Member(
                                    Box::new(CppExpr::Ident(range_name.clone())),
                                    name.to_string(),
                                )),
                                Vec::new(),
                            )
                        } else {
                            CppExpr::Call(
                                Box::new(CppExpr::Ident(name.to_string())),
                                vec![CppExpr::Ident(range_name.clone())],
                            )
                        }
                    };
                    (pick("begin"), pick("end"))
                },
            };

            // 3) `auto&& __begin = begin-expr; auto&& __end = end-expr;`
            for (name, init) in [(&begin_name, begin_expr), (&end_name, end_expr)] {
                head.push(self.build_stmt(&CppStmt::LocalVar {
                    ty: MangleType::DecltypeAuto,
                    name: name.clone(),
                    init: Some(init),
                    is_volatile: false,
                    is_const: false,
                })?);
            }

            // 4) `range-declaration = *__begin;` 作为体内第一条语句 —— 循环变量的
            //    书写类型 (`auto` / `auto&` / `const auto&` / 显式 `T`) 原样交给
            //    LocalVar 臂推导。
            let mut stmts = Vec::with_capacity(body.stmts.len() + 1);
            stmts.push(CppStmt::LocalVar {
                ty: loop_ty,
                name: loop_name,
                init: Some(CppExpr::UnaryOp(
                    UnaryOpKind::Deref,
                    Box::new(CppExpr::Ident(begin_name.clone())),
                )),
                is_volatile: loop_vol,
                is_const: loop_const,
            });
            stmts.extend(body.stmts.iter().cloned());
            let inner = CppBody {
                stmts,
                is_decl: body.is_decl,
            };
            self.push_scope(ScopeKind::Block);
            let body_stmts = self.build_body(&inner)?;
            self.pop_scope();
            let body_stmt = self.add_stmt(HirStmtKind::Compound(body_stmts));

            // 5) `for ( ; __begin != __end ; ++__begin )`
            let cond = self.build_expr(&CppExpr::BinOp(
                BinOpKind::Ne,
                Box::new(CppExpr::Ident(begin_name.clone())),
                Box::new(CppExpr::Ident(end_name.clone())),
            ))?;
            let inc = self.build_expr(&CppExpr::UnaryOp(
                UnaryOpKind::PreInc,
                Box::new(CppExpr::Ident(begin_name)),
            ))?;
            head.push(self.add_stmt(HirStmtKind::For {
                init: None,
                cond: Some(cond),
                inc: Some(inc),
                body: body_stmt,
            }));
            Ok(head)
        })();

        match out {
            Ok(mut stmts) => {
                // 成功路径: 帧由 take_frame_exit_compound 自己弹走, 只剩 LoopBoundary。
                let exit = self.take_frame_exit_compound();
                self.dtor_frames.pop();
                self.pop_scope();
                if let Some(e) = exit {
                    stmts.push(e);
                }
                Ok(self.add_stmt(HirStmtKind::Compound(stmts)))
            },
            Err(e) => {
                self.dtor_frames.pop();
                self.dtor_frames.pop();
                self.pop_scope();
                Err(e)
            },
        }
    }

    // --- MangleType -> CxxType ---

    fn convert_type(&mut self, mt: &MangleType) -> Result<CxxType, String> {
        match mt {
            MangleType::Void => Ok(CxxType::Void),
            MangleType::Ellipsis => Ok(CxxType::Ellipsis),
            MangleType::Bool => Ok(CxxType::Bool),
            MangleType::Char => Ok(CxxType::Integer {
                bits: 8,
                signed: true,
            }),
            MangleType::Schar => Ok(CxxType::Integer {
                bits: 8,
                signed: true,
            }),
            MangleType::Uchar => Ok(CxxType::Integer {
                bits: 8,
                signed: false,
            }),
            MangleType::Short => Ok(CxxType::Integer {
                bits: 16,
                signed: true,
            }),
            MangleType::Ushort => Ok(CxxType::Integer {
                bits: 16,
                signed: false,
            }),
            MangleType::Int => Ok(CxxType::Integer {
                bits: 32,
                signed: true,
            }),
            MangleType::Uint => Ok(CxxType::Integer {
                bits: 32,
                signed: false,
            }),
            MangleType::Long => Ok(CxxType::Integer {
                bits: 64,
                signed: true,
            }),
            MangleType::Ulong => Ok(CxxType::Integer {
                bits: 64,
                signed: false,
            }),
            MangleType::LongLong => Ok(CxxType::Integer {
                bits: 64,
                signed: true,
            }),
            MangleType::UlongLong => Ok(CxxType::Integer {
                bits: 64,
                signed: false,
            }),
            MangleType::Int128 => Ok(CxxType::Integer {
                bits: 128,
                signed: true,
            }),
            MangleType::UInt128 => Ok(CxxType::Integer {
                bits: 128,
                signed: false,
            }),
            MangleType::Float => Ok(CxxType::Float { bits: 32 }),
            MangleType::Double => Ok(CxxType::Float { bits: 64 }),
            MangleType::LongDouble => Ok(CxxType::Float { bits: 80 }),
            MangleType::Complex(inner) => Ok(CxxType::Complex(Box::new(self.convert_type(inner)?))),
            MangleType::Wchar => Ok(CxxType::Wchar),
            MangleType::Pointer { to_cv, to: t } => {
                let inner = self.convert_type(t)?;
                // D87: 所指 cv 必须跟着过这条 MangleType -> CxxType 的桥, 否则前端
                // 在重载决议之前就把这一位又丢掉。
                Ok(CxxType::ptr_cv(*to_cv, Box::new(inner)))
            },
            MangleType::Reference { to_cv, to: t } => {
                let inner = self.convert_type(t)?;
                Ok(CxxType::lref_cv(*to_cv, Box::new(inner)))
            },
            MangleType::Array(t, n) => {
                let inner = self.convert_type(t)?;
                // M54: `n == 0` 是 parser 对**不完整数组类型**的编码
                // (`extern char ea[];` / `T a[];` 无初值), [basic.types] 里
                // 它没有大小 (零长度数组在标准 C++ 中也非法), 故对应到
                // `Array(_, None) = 边界未知`, 而不是“长度为 0 的数组”。
                Ok(match *n {
                    0 => CxxType::Array(Box::new(inner), None),
                    k => CxxType::Array(Box::new(inner), Some(k)),
                })
            },
            // 边界**尚未求值**的数组。负载是 [`crate::cpp::mangle::ArrayBound`] 而不是
            // 一个名字, 因为这里原本有两件不同的事被塌成了一件 (旧代码
            // `(t, _) => Array(_, None)`):
            //   - `ArrayBound::Dep` [temp.dep.constexpr]: 下标是非类型模板形参名,
            //     模板定义处确实没有定长值。只有在**未实例化的模板定义体**里才会残留
            //     (实例化时 `substitute_type` 已代回定长 `Array`), 按不完整数组处理,
            //     与旧的降级行为一致。
            //   - `ArrayBound::Deferred` [dcl.array]/5: 声明符里**写了**显式边界, 它
            //     就必须是转换后的整型常量表达式。值只存在于符号表里 (类的
            //     `static const`/`constexpr` 成员、类模板特化的成员), parser 单趟折不动。
            //     旧行为是把它当同一个「未知边界」放过去, 于是
            //     `struct S { static const int K = 4; }; int h[S::K];` 被**静默**编成
            //     4 字节对象 (g++ 是 16) —— 正是本项目红线禁止的静默错值。
            //     现在走 D196 的**唯一**折叠入口 [`Sema::fold_int_const`] 求值
            //     (限定类常量 -> `class_constant_member` / `tpl_instance_constant_value`,
            //     算术 -> `cpp_const_eval`, 没有第二份查值路径), 求不出就**硬诊断**并
            //     点名边界原文。
            MangleType::ArrayDyn(t, bound) => {
                let inner = self.convert_type(t)?;
                let Some(deferred) = bound.deferred() else {
                    return Ok(CxxType::Array(Box::new(inner), None));
                };
                // 环境: 类成员声明符里的裸名边界 (`struct X { static const int N; int a[N]; }`)
                // 要在**包围类的作用域**里找 ([class.mem] 的 complete-class context),
                // 与 D196 的静态初值折叠共用同一个 env 权威 `class_scope_const_env`;
                // 命名空间作用域没有这层环境, 空 env = 只认字面量与限定类常量。
                let env = match self.current_class {
                    Some(cid) => self
                        .get_symbol(cid.as_symbol())
                        .map(|s| self.class_scope_const_env(s.scope))
                        .unwrap_or_default(),
                    None => HashMap::new(),
                };
                let text = if deferred.text.is_empty() {
                    "<unknown>"
                } else {
                    deferred.text.as_str()
                };
                match self.fold_int_const(&deferred.expr, &env) {
                    Some(v) if v >= 0 => usize::try_from(v)
                        .map(|k| CxxType::Array(Box::new(inner), Some(k)))
                        .map_err(|_| {
                            format!("array bound '{}' is too large to be an array size", text)
                        }),
                    // [dcl.array]/5 要求正整数, 但 **0 是 GCC 的 zero-length array
                    // 扩展** (`-std=gnu++*` 下合法, https://gcc.gnu.org/onlinedocs/gcc/Zero-Length.html),
                    // 而 glibc 头里就有它: `unsigned char f_handle[0];` 由
                    // `gcc/libcpp/system.h` 拉进**每一个** GCC TU。实测 g++ 真值
                    // `struct { int i; unsigned char z[0]; }` = 4、`struct { unsigned
                    // char z[0]; }` = 0 —— 与 `Array(_, Some(0))` 的布局算式逐字一致,
                    // 所以这里按真值接受, 而不是按 ISO 的措辞拒收 (本项目的验收
                    // 口径一直是「与 g++ 逐条一致」, 不是「与 ISO 一致」)。
                    // 负的显式边界仍然非法, 如实报错。
                    Some(_) => Err(format!(
                        "array bound '{}' must be a non-negative integer constant expression",
                        text
                    )),
                    // 证不出值: 与「静默按未知边界排版」相比, 硬诊断是唯一不撒谎的出路。
                    None => Err(format!(
                        "array bound '{}' is not an integer constant expression",
                        text
                    )),
                }
            },
            // 函数类型 (来自 `T (*f)(U)` 这类声明符的完整解析)。
            // cv / ref 限定只在成员函数签名上有意义, 自立的函数类型均无。
            MangleType::Function { ret, params } => {
                let r = self.convert_type(ret)?;
                let mut ps = Vec::with_capacity(params.len());
                for p in params {
                    ps.push(self.convert_type(p)?);
                }
                Ok(CxxType::Function {
                    ret: Box::new(r),
                    params: ps,
                    is_const: false,
                    is_volatile: false,
                    ref_qual: None,
                })
            },
            MangleType::Template { name, args } => {
                // 模板类型 id: native 流水线 Step 0 已将已知类模板实例化并替换成
                // MangleType::Class. 仍为 Template 的是 stub 头里手写的实例结构体
                // (如 <expected> 为 std::expected<int,int> 提供 expected_int_int),
                // 按实例化名 / 去前缀名依次回查类符号.
                let inst = crate::cpp::template::instantiated_class_name(name, args);
                // D203: 注册表里的登记名是**补齐省略默认实参之后**的实参表算出来的
                // (`rs<false>` 登记的其实是 `rs<false,true>`), 就地按调用点实参重算
                // 公式名会少一段而查不到那个类。注册表名优先, 公式名保留作兜底
                // (D196 记的两条名字来源不一致)。
                let reg_inst = self.templates.instance_class_name(name, args);
                // D203: 三种书写都按**归一后的实参表**算 (`normalize_template_id`):
                // 省略默认实参的使用点与完整书写的登记名必须是同一个类实体。
                let norm_args = self.templates.normalize_template_id(name, args);
                let bare = {
                    let mut s = name.replace("::", "_");
                    for a in crate::cpp::template::merge_expanded_args(&norm_args) {
                        s.push('_');
                        s.push_str(&crate::cpp::template::type_key(&a));
                    }
                    s
                };
                for cand in [
                    reg_inst.as_deref().unwrap_or(""),
                    inst.as_str(),
                    bare.as_str(),
                    name.as_str(),
                ] {
                    if cand.is_empty() {
                        continue;
                    }
                    if let Some(sym) = self.resolve_class_symbol(cand) {
                        return Ok(CxxType::Class(ClassId::from(sym)));
                    }
                }
                // D101: `opt_mode<scalar_mode>` 这类**已知前置声明类模板**的特化,
                // 即使从不定义也是合法的不完整类型 (typedef 到它、取其指针/引用都
                // OK). 按实例化名登记成不完整类: 不同实参 -> 不同
                // `instantiated_class_name` -> 不同 ClassId, 从而保住 specialization 身份
                // (绝不塌成裸基名 `opt_mode`); 而对不完整类型取 sizeof / 按值定义
                // 仍由既有完整性检查硬拒. 两道守卫堵两类静默错值: 元数合法
                // (`arity_ok`) 堵 `mode<int,long>` 这类写错个数的非法程序被静默接受
                // (M-1); 无跨命名空间歧义 (`unambiguous`) 堵 `a::X<int>` 与 `b::X<int>`
                // 塔成同一 ClassId 的静默错类型身份 (M-2). 任一不满足均维持下方硬错
                // (宁干净拒绝也不静默错值).
                let fwd_ok = self
                    .templates
                    .fwd_class_templates
                    .get(name.as_str())
                    .is_some_and(|fwd| fwd.unambiguous() && fwd.arity_ok(args.len()));
                if fwd_ok {
                    let cid = self.register_forward_class(&inst)?;
                    return Ok(CxxType::Class(cid));
                }
                // D195: 类模板**已定义**、但这个特化还没走到要求完整性的点
                // ([temp.inst]/2: 只有 sizeof / 定义对象 / 基类子句 / 按值形参…
                // 才隐式实例化)。收集阶段据此不再在 `typedef generic_wide_int
                // <wide_int_storage> wide_int;` 这种别名行上实例化它
                // (`gcc/wide-int.h:336` 只前向声明、`:1125` 才定义), 于是这里
                // 必须把它当**不完整类类型**登记, 而不是报 unknown class type。
                // 元数仍要合法 (与 D101 同一纪律: 不放过 `mode<int,long>` 这类
                // 非法程序的静默错值); 之后真正要求完整性的使用点会实例化出
                // 同名类体, 经 `build_decl::Class` 按名复用这个 ClassId 并转完整。
                if let Some(td) = self.templates.find(name.as_str()) {
                    let arity_ok = args.len() <= td.param_names.len()
                        && args.len()
                            + td.defaults
                                .iter()
                                .skip(args.len())
                                .filter(|d| d.is_some())
                                .count()
                            == td.param_names.len();
                    if arity_ok && matches!(td.decl, CppDecl::Class(_)) {
                        let cid = self.register_forward_class(&inst)?;
                        return Ok(CxxType::Class(cid));
                    }
                }
                Err(format!("unknown class type: {}", inst))
            },
            MangleType::Class(name) => {
                // M52: **elaborated type specifier** (`struct _IO_FILE` /
                // `union SemUnion` / `enum Kind`) —— parser 为了兼容 legacy C
                // 输出 (`lower.rs` 靠这个前缀重新拼出合法的 C 声明符), 把关键字
                // 一起塑进了类名. 但 C++ 语义上这个类型就叫 `_IO_FILE`:
                // `<cstdio>` 的 `typedef struct _IO_FILE FILE;` 前向声明以
                // `Class("_IO_FILE")` 登记, 使用点却是 `Class("struct _IO_FILE")`
                // → 查不中 → "unknown class type" 整块 `extern "C"` 接品失效.
                // 这里在名字解析入口剩掉 tag 关键字 (C++ 标识符不可能含空格,
                // 不会误伤普通类名).
                if let Some(tag) = elaborated_tag_name(name) {
                    // [dcl.type.elab] / [basic.types]: 指向不完整类型的指针/
                    // 引用/数组元素合法。若这个 tag **从未声明** (GCC/glibc 头
                    // 里大量 `struct X *p;` 形态, 例如 `struct __locale_data
                    // *__locales[13];`), 则按 elaborated-type-specifier 「首次
                    // 引入 tag」的语义按需登记一个不完整类符号, 而不是报
                    // unknown class type。enum key 不能引入新枚举 ([dcl.type.elab]/3)
                    // → 裸名解析失败时仍按原错误返回。后续真正的完整定义会经
                    // `build_decl::Class` 复用同一个 ClassId。
                    match self.convert_type(&MangleType::Class(tag.to_string())) {
                        Ok(ty) => return Ok(ty),
                        Err(e) => {
                            if matches!(
                                elaborated_tag_kind(name),
                                Some("struct") | Some("union") | Some("class")
                            ) {
                                let cid = self.register_forward_class(tag)?;
                                return Ok(CxxType::Class(cid));
                            }
                            return Err(e);
                        },
                    }
                }
                // 嵌套类型名: parser 可能把 `A::B` 整体保留为一个 Class 名
                // (模板实例化后的 `__dcc_template_iterator_traits_p_int::value_type`),
                // 先尝试在限定作用域里解析嵌套 typedef / 嵌套类。
                // 命中的别名目标本身可能又是一个限定名 (`typename Iter::value_type`
                // 在实例里链到 `MyIt::value_type`), 而实例类体先于依赖类型被 sema
                // 登记时只能存成 `Dependent` 别名 —— 这里链式展开, 最多 8 跳防环。
                let mut qname = name.clone();
                for _hop in 0..8 {
                    let Some(pos) = qname.rfind("::") else {
                        break;
                    };
                    match self.resolve_nested_type_name(&qname[..pos], &qname[pos + 2..]) {
                        Some(CxxType::Dependent(inner)) => {
                            if inner == qname {
                                break;
                            }
                            qname = inner;
                        },
                        Some(ty) => return Ok(ty),
                        None => break,
                    }
                }
                let name = &qname;
                // 从当前作用域向上查找类名
                let syms = self.lookup_unqualified(name);
                for &sym in &syms {
                    if let Some(s) = self.get_symbol(sym) {
                        if matches!(s.kind, CxxSymbolKind::Class) {
                            return Ok(CxxType::Class(ClassId::from(sym)));
                        }
                        // typedef/using 别名: 取其 ty 直接展开
                        if matches!(s.kind, CxxSymbolKind::TypeAlias) {
                            return Ok(s.ty.clone());
                        }
                        // enum 类型: 用登记时算出的底层整数类型 (无则 int)
                        if matches!(s.kind, CxxSymbolKind::Enum) {
                            let ty = match s.ty {
                                CxxType::Integer { .. } | CxxType::Bool => s.ty.clone(),
                                _ => CxxType::Integer {
                                    bits: 32,
                                    signed: true,
                                },
                            };
                            return Ok(ty);
                        }
                    }
                }
                // 扩展浮点内建类型名 (`_Float32`/`_Float64`/`_Float32x`/...):
                // glibc 头里以 typedef 使用点出现, 真 GCC 把它们当内建关键字
                // 类型, dcc 需自己认识, 否则报 unknown class type (缺陷链上
                // libcpp 卡在 `unknown class type: _Float32`)。
                if let Some(bits) = extended_float_bits(name.as_str()) {
                    return Ok(CxxType::Float { bits });
                }
                // 内置类型别名 (size_t, uintptr_t 等)
                match name.as_str() {
                    "size_t" | "unsigned int" | "unsigned" => {
                        return Ok(CxxType::Integer {
                            bits: 32,
                            signed: false,
                        });
                    },
                    "ssize_t" | "int" => {
                        return Ok(CxxType::Integer {
                            bits: 32,
                            signed: true,
                        });
                    },
                    "long" => {
                        return Ok(CxxType::Integer {
                            bits: 64,
                            signed: true,
                        });
                    },
                    "unsigned long" | "unsigned long long" => {
                        return Ok(CxxType::Integer {
                            bits: 64,
                            signed: false,
                        });
                    },
                    "uintptr_t" | "void*" => {
                        return Ok(CxxType::ptr(Box::new(CxxType::Void)));
                    },
                    _ => {},
                }
                // parser 将 `std::X` 类型名降为短名 X, 因此定义在 namespace 内的类
                // 不在当前作用域链上: 回退到全符号表查找已完整注册的类.
                if let Some(sym) = self.resolve_class_symbol(name) {
                    return Ok(CxxType::Class(ClassId::from(sym)));
                }
                // D31: 嵌套 enum 名的同类回退 (仅全局候选唯一时放行)。
                if let Some(sym) = self.resolve_enum_symbol(name) {
                    if let Some(s) = self.get_symbol(sym) {
                        return Ok(Self::enum_underlying_ty(s));
                    }
                }
                // M52: 同理, **namespace 作用域里的 typedef/using 别名**
                // (`namespace std { typedef float float32_t; }` 见 <stdfloat>)
                // 也不在使用点的词法作用域链上 —— 之前只有类名有全局回退,
                // 别名没有, 于是 `<stdfloat>` 的 `std::float32_t` 报
                // "unknown class type" 并把整条 `namespace std` 的使用拖垮.
                // 别名目标自身可能仍是限定名 (存成 Dependent 链), 逐跳展开.
                {
                    let mut alias = name.to_string();
                    for _hop in 0..8 {
                        let Some(ty) = self
                            .symbols
                            .iter()
                            .find(|s| s.name == alias && matches!(s.kind, CxxSymbolKind::TypeAlias))
                            .map(|s| s.ty.clone())
                        else {
                            break;
                        };
                        match ty {
                            CxxType::Dependent(inner) => {
                                if inner == alias {
                                    break;
                                }
                                alias = inner;
                            },
                            other => return Ok(other),
                        }
                    }
                }
                // 限定类型名在 `sizeof(std::X)` / 模板实参 / 依赖嵌套名等位置会
                // **保留** 完整的 `N::S` 文本 (普通变量声明路径才被剥成短名),
                // 而 dcc 的类/枚举/别名符号按 namespace 扁平化后只登记末段.
                // 这里逐段剥掉限定前缀再查一次, 使限定名与非限定名在类型位置等价.
                if let Some(ty) = self.resolve_qualified_type_by_tail(name) {
                    return Ok(ty);
                }
                Err(format!("unknown class type: {}", name))
            },
            // D212: **限定类型 id 链** (`[typename] A<B>::[template] C<D>::…::m`)。
            // 这类依赖类型名在 AST 里的规范形态就是一条 `TplMember` 链, 它的含义是
            // 「沿已实例化的类体逐链接取类型」, 而不是某个叫 `inst::m` 的类。
            // 解析真源只有一座 —— [`TemplateRegistry::resolve_type_chain`] ——
            // native 展开器 (`replace_template_type`) 与这里问的是**同一个**问题,
            // 因此「实例还没建」与「链上根本没有这个名字」在两条路上得到同一个答案。
            // 取到目标后**回到本函数**继续转换: 目标自身可能又是限定名 / 模板引用
            // (链式别名), 由同一个臂再走一次。
            MangleType::TplMember { name, args, tail } => {
                // D203 同一口径: 头段实参表先归一 (折叠依赖常量子式 + 补齐省略的
                // 默认实参), 归一后的 key 才与实例化时登记的实体一致。
                let norm = self.templates.normalize_template_id(name, args);
                if let Some(target) = self.templates.resolve_type_chain(name, &norm, tail) {
                    return self.convert_type(&target);
                }
                // 折不动 = 这条链在本 TU 的注册表里解释不出来。如实点名**整条链**
                // (旧写法没有这一臂, 症状是 `unsupported type: TplMember {…}` 这种
                // 结构体 dump; 更坏的是更早的站点会把链猜成 `Class("实例::成员")`,
                // 于是一个从未存在的类名被当作类型继续走)。
                Err(format!(
                    "cannot resolve qualified type-id '{}'",
                    crate::cpp::template::mangle_type_to_text(mt)
                ))
            },
            other => Err(format!("unsupported type: {:?}", other)),
        }
    }

    fn access_from_parser(acc: crate::cpp::parser::Access) -> Access {
        match acc {
            crate::cpp::parser::Access::Public => Access::Public,
            crate::cpp::parser::Access::Private => Access::Private,
            crate::cpp::parser::Access::Protected => Access::Protected,
        }
    }

    /// 从类型名字符串解析 CxxType（用于 new/delete 表达式，类型名尚未实例化为 MangleType）
    fn type_name_to_cxx_type(&mut self, name: &str) -> Result<CxxType, String> {
        let t = name.trim();
        match t {
            "void" => return Ok(CxxType::Void),
            "bool" => return Ok(CxxType::Bool),
            "char" => {
                return Ok(CxxType::Integer {
                    bits: 8,
                    signed: true,
                })
            },
            "signed char" => {
                return Ok(CxxType::Integer {
                    bits: 8,
                    signed: true,
                })
            },
            "unsigned char" => {
                return Ok(CxxType::Integer {
                    bits: 8,
                    signed: false,
                })
            },
            "short" | "short int" | "signed short" => {
                return Ok(CxxType::Integer {
                    bits: 16,
                    signed: true,
                })
            },
            "unsigned short" | "unsigned short int" => {
                return Ok(CxxType::Integer {
                    bits: 16,
                    signed: false,
                })
            },
            "int" | "signed" | "signed int" => {
                return Ok(CxxType::Integer {
                    bits: 32,
                    signed: true,
                })
            },
            "unsigned" | "unsigned int" => {
                return Ok(CxxType::Integer {
                    bits: 32,
                    signed: false,
                })
            },
            "long" | "long int" | "signed long" => {
                return Ok(CxxType::Integer {
                    bits: 64,
                    signed: true,
                })
            },
            "unsigned long" | "unsigned long int" => {
                return Ok(CxxType::Integer {
                    bits: 64,
                    signed: false,
                })
            },
            "long long" | "long long int" | "signed long long" => {
                return Ok(CxxType::Integer {
                    bits: 64,
                    signed: true,
                })
            },
            "unsigned long long" | "unsigned long long int" => {
                return Ok(CxxType::Integer {
                    bits: 64,
                    signed: false,
                })
            },
            "float" => return Ok(CxxType::Float { bits: 32 }),
            "double" => return Ok(CxxType::Float { bits: 64 }),
            "long double" => return Ok(CxxType::Float { bits: 80 }),
            // 扩展浮点内建类型名: 与 convert_type 同一真源 (`extended_float_bits`)。
            n if extended_float_bits(n).is_some() => {
                return Ok(CxxType::Float {
                    bits: extended_float_bits(n).unwrap(),
                })
            },
            _ => {},
        }
        // 指针形式: `int*`, `Foo*` 等
        if let Some(inner) = t.strip_suffix('*').map(|s| s.trim()) {
            let inner_ty = self.type_name_to_cxx_type(inner)?;
            return Ok(CxxType::ptr(Box::new(inner_ty)));
        }
        // 类名查找
        let syms = self.lookup_unqualified(t);
        for &sym in &syms {
            if let Some(s) = self.get_symbol(sym) {
                if matches!(s.kind, CxxSymbolKind::Class) {
                    return Ok(CxxType::Class(ClassId::from(sym)));
                }
            }
        }
        // D134: typedef 别名（`TypeAlias` 符号）解析到其**具体**底层类型。此前具名分支
        // 只认 Class，整型 typedef 别名（`typedef unsigned char u8;`）落 Err →
        // `enum X : u8` 的底层整数经 `enum_underlying_type` 退化成默认 signed int（实测
        // `sizeof(E)`=4、真值=1 = **静默错值**）。`TypeAlias` 的 `.ty` 由 pass2 `convert_type`
        // 折叠成具体宽度（单一真源），这里直接复用即可；与枚举底层的两遍消费同向
        // （前向遍枚举别名未就绪时先落默认，pass2 `register_enum` 复用同名 Enum 符号时
        // 把 `.ty` 覆写成这里的正确底层，消费发生在 lowering 之前，故最终宽度确定）。
        for &sym in &syms {
            if let Some(s) = self.get_symbol(sym) {
                if matches!(s.kind, CxxSymbolKind::TypeAlias) {
                    return Ok(s.ty.clone());
                }
            }
        }
        Err(format!("unknown type name: {}", name))
    }

    /// D179: 压入/弹出一层模板声明的形参名 (定义上下文)。
    pub fn push_template_def_params(&mut self, params: &[crate::cpp::parser::TemplateParam]) {
        self.template_def_params.push(
            params.iter().map(|p| p.name.clone()).collect(),
        );
    }

    pub fn pop_template_def_params(&mut self) {
        self.template_def_params.pop();
    }

    /// 基类名是否是当前模板定义上下文的**形参** (依赖基类, [temp.dep.type]/9)。
    ///
    /// 只比最后一段 (`template <class T> struct A : T` 与 `: T::inner` 都取 `T`
    /// 起步), 且要求名字**没有**命中一个真实的类 —— 类模板的实例化名同样可能
    /// 与形参同名, 那种情况按既有解析走 (解析成功就不会到这里)。
    fn is_dependent_base_name(&self, name: &str) -> bool {
        let last = name.split("::").last().unwrap_or(name);
        self.template_def_params
            .iter()
            .any(|layer| layer.iter().any(|p| p == last))
    }

    /// 解析基类列表为 BaseClass 向量。
    ///
    /// D238 诊断: 报错必须同时给出**是哪个派生类**的基类子句。只说「某个类不完整」时,
    /// 排查只能靠整文件二分 (实测 `base class '__dcc_template_vec_p_char_va_heap_vl_ptr'
    /// is incomplete` 就是这样: 手写夹具 inc1/inc3 全绿, 说明触发条件在真实语料里,
    /// 而真实语料里看不出是谁在派生它)。
    fn parse_base_specs(
        &self,
        derived: &str,
        base_specs: &[BaseSpec],
    ) -> Result<Vec<BaseClass>, String> {
        let mut base_classes = Vec::new();
        for base_spec in base_specs {
            // D179: 依赖基类在定义期没有可解析的类 —— 真正的基类由实例化时把
            // 实参代入 `BaseSpec::name` 得到 (见 template.rs `substitute_class_consts`)。
            // 这里跳过而不是报错, 否则模板定义本身不可编译, 实例化也永远到不了。
            if base_spec.template_args.is_none() && self.is_dependent_base_name(&base_spec.name) {
                continue;
            }
            // D238 的教训对「查无此名」这条分支同样成立: 只报基类名, 排查就要从
            // 「谁派生了它」倒推 (实测 `base class '__dcc_template_int_traits_wide_int_storage'
            // not found` 有 24 个 TU, 而两个同名实例在发射序里都存在, 光看基类名
            // 根本定不了位)。
            let bc = self
                .resolve_base_class(&base_spec.name)
                .map_err(|e| format!("{} (派生类 '{}')", e, derived))?;
            // 基类必须是完整类型 ([class.derived]/1): 指向基类的偏移、子对象
            // 布局都依赖基类定义。前向声明 (只有符号没有类体) 不能当基类。
            if !self.is_class_complete(bc) {
                return Err(format!(
                    "base class '{}' is incomplete (派生类 '{}'){}",
                    self.incomplete_type_name(bc),
                    derived,
                    // D243 诊断: 同一个类名有几个 ClassId、各自完整与否。
                    // `base class '…' is incomplete` 有两种成因: (a) 那条类确实还没
                    // 登记完整 (发射顺序问题), (b) 名字命中了一枚**早先登记的占位
                    // 符号**, 而完整的那枚在另一个 id 上 (重复登记) —— 两者的修法完全
                    // 相反, 只看类名分不开 (实测手写夹具 av1.cpp 复现不出来, 只能靠
                    // 真语料里这一列)。
                    self.same_named_class_report(&base_spec.name)
                ));
            }
            base_classes.push(BaseClass {
                class: bc,
                access: Self::access_from_parser(base_spec.access),
                is_virtual: base_spec.is_virtual,
            });
        }
        Ok(base_classes)
    }

    /// 基类名 → 类。
    ///
    /// 简单名走普通非限定查找; 带 `::` 的限定名 (`ns::Base` / `A::B::C`) 按
    /// 命名空间路径逐段解析。两者都必须命中一个**类**, 否则报「基类找不到」
    /// 而不是悄悄丢掉整条继承关系。
    ///
    /// 命中不要求符号本身就是 `Class`: [dcl.type.elg] 规定 typedef-name 可以当
    /// class-name 用, 所以 `typedef integral_constant<bool, true> true_type;` 之后
    /// `struct is_pointer<T*> : true_type {}` 是合法写法 —— 必须把别名展开到它指向的
    /// 类, 否则 traits 的整条继承链在原生后端里都是「基类找不到」。
    fn resolve_base_class(&self, name: &str) -> Result<ClassId, String> {
        if name.contains("::") {
            let segs: Vec<&str> = name.split("::").collect();
            let last = segs[segs.len() - 1];
            let path: Vec<String> = segs[..segs.len() - 1]
                .iter()
                .map(|s| s.to_string())
                .collect();
            if let Some(sym) = self.resolve_qualified_class_symbol(&path, last) {
                if let Some(id) = self.class_of_symbol(sym, 0) {
                    return Ok(id);
                }
            }
            return Err(format!("base class '{name}' not found"));
        }
        let base_syms = self.lookup_unqualified(name);
        for &sym in &base_syms {
            if let Some(id) = self.class_of_symbol(sym, 0) {
                return Ok(id);
            }
        }
        // D268 (2): 类模板**实例**的全局按名兜底, 与类型位置早已有的
        // `resolve_class_symbol` 同构, 只是基类子句这一路一直没接上。
        //
        // 成因 (实测 `/tmp/d268/a5.cpp`, 真源 `gcc/wide-int.h:1744`): native Step 0
        // 把「使用点在命名空间体内」的实例**下沉**进那个命名空间 (`merge_instantiated`,
        // D243 为了让 `T items[N];` 这类按值成员拿到完整性)。于是显式特化
        // `wi::int_traits<int>` 的实例类落在 `namespace wi { … }` 体内, 而在**全局**
        // 实例化的派生类 (`template <typename T> struct uses_qualified : public
        // wi::int_traits<T> {}`) 的基类子句里写的是展平后的实例名 `__dcc_template_…`
        // —— 一个不带 `::` 的名字。`lookup_unqualified` 沿使用点的词法链向外走
        // ([basic.lookup.unqual]/1) 永远走不进 `namespace wi`, 因此在 D268 之前
        // 只有两种结局: 命名空间内自派的特化链 (a1.cpp) 侥幸通过, 一旦派生实例落在
        // 命名空间外就 `base class '…' not found` (a2/a5/c2 三份夹具同一形态)。
        //
        // 为什么这里可以按名兜底而**不会**合并两个不同的类: 实例类名是
        // `instantiated_class_name(声明规范名, 实参)` 的产物, 命名空间链已经编码进
        // 名字本身 (`__dcc_template_wi_int_traits_int`), 不同命名空间的同名模板得到
        // 不同名字。守卫仍保留「候选必须唯一」: `a::T<int>` 与 `b::T<int>` 若因任何
        // 原因撞出两枚同名类符号, 那是重复登记的缺陷, 静默挑第一枚会把今天的硬错
        // 变成明天的静默错布局 —— 宁可继续报 `not found` (D238 的同名候选清单由
        // `parse_base_specs` 那条 `same_named_class_report` 负责), 也不猜。
        if let Some(id) = self.resolve_unique_class_by_name(name) {
            return Ok(id);
        }
        Err(format!("base class '{name}' not found"))
    }

    /// D268 (2): 全局按名找类, **仅当命中唯一**时返回。
    ///
    /// 与 `resolve_class_symbol` 的差别只在歧义处理: 后者取第一枚 (类型位置的既有
    /// 口径, 改动它会牵动所有已通过的 TU), 这里要求唯一, 多枚时交由调用方报
    /// 「基类找不到」—— 保持硬错, 不猜。
    ///
    /// 「唯一」按**完整定义**计数: `register_classes_deep` 会先给每个类名登记一枚
    /// 前向壳、随后才补完整体 (D243 的 `[同名类符号 N 枚]` 就是这种现场), 只数符号
    /// 枚数会把「一壳一体」误判成歧义。判据: 完整候选恰一枚 → 用它; 一枚完整都没有
    /// 且全部候选恰一枚 → 用它 (让调用方的 `is_class_complete` 去报 `incomplete`,
    /// 语义不变); 其余一律 None (歧义)。
    fn resolve_unique_class_by_name(&self, name: &str) -> Option<ClassId> {
        let cands: Vec<ClassId> = self
            .symbols
            .iter()
            .filter(|s| s.name == name && matches!(s.kind, CxxSymbolKind::Class))
            .map(|s| ClassId(s.id.0))
            .collect();
        let complete: Vec<ClassId> = cands
            .iter()
            .copied()
            .filter(|id| self.is_class_complete(*id))
            .collect();
        if complete.len() == 1 {
            return complete.into_iter().next();
        }
        if complete.is_empty() && cands.len() == 1 {
            return cands.into_iter().next();
        }
        None
    }

    /// 符号 → 类 id。类符号直接命中；别名符号沿 alias 链展开
    /// (`typedef integral_constant<bool, true> true_type;` 把 `true_type` 存成
    /// `TypeAlias` 符号, 它指向的才是基类), 深度上限只为防御自引用别名成环。
    fn class_of_symbol(&self, sym: SymbolId, depth: u32) -> Option<ClassId> {
        if depth > MAX_ALIAS_EXPANSION {
            return None;
        }
        let s = self.get_symbol(sym)?;
        match &s.ty {
            CxxType::Class(id) => Some(*id),
            // typedef/using 别名: 展开到目标符号
            CxxType::Alias(target) => self.class_of_symbol(*target, depth + 1),
            // 目标类型当时还是依赖名 (`template <class> using …` 展开后写的类名):
            // 按名字再走一次基类解析。
            CxxType::Dependent(n) => self.resolve_base_class(n).ok(),
            _ => {
                if matches!(s.kind, CxxSymbolKind::Class) {
                    Some(ClassId::from(sym))
                } else {
                    None
                }
            },
        }
    }

    /// 更新已有类的基类信息
    fn update_class_bases(&mut self, class_id: ClassId, bases: &[BaseClass]) {
        while self.class_infos.len() <= class_id.0 {
            self.class_infos.push(ClassInfo::default());
        }
        self.class_infos[class_id.0].bases = bases.to_vec();
    }

    // --- 运算符重载分发 (infix) ---

    /// 把 `BinOpKind` 映射到 Itanium 运算符编码名 (`operatorls` / `operatorix` …).
    /// `None` = 不可重载的中缀运算 (`&&` / `||` 有特殊语义, 不走重载).
    fn overload_op_name(op: BinOpKind) -> Option<&'static str> {
        use crate::cpp::mangle::Operator as O;
        let o = match op {
            BinOpKind::Add => O::Add,
            BinOpKind::Sub => O::Sub,
            BinOpKind::Mul => O::Mul,
            BinOpKind::Div => O::Div,
            BinOpKind::Mod => O::Mod,
            BinOpKind::EqEq => O::Eq,
            BinOpKind::Ne => O::Ne,
            BinOpKind::Lt => O::Lt,
            BinOpKind::Le => O::Le,
            BinOpKind::Gt => O::Gt,
            BinOpKind::Ge => O::Ge,
            BinOpKind::Shl => O::Shl,
            BinOpKind::Shr => O::Shr,
            BinOpKind::And => O::And,
            BinOpKind::Or => O::Or,
            BinOpKind::Xor => O::Xor,
            BinOpKind::Index => O::Index,
            BinOpKind::AddAssign => O::AddAssign,
            BinOpKind::SubAssign => O::SubAssign,
            BinOpKind::MulAssign => O::MulAssign,
            BinOpKind::DivAssign => O::DivAssign,
            BinOpKind::ModAssign => O::ModAssign,
            BinOpKind::ShlAssign => O::ShlAssign,
            BinOpKind::ShrAssign => O::ShrAssign,
            BinOpKind::AndAssign => O::AndAssign,
            BinOpKind::OrAssign => O::OrAssign,
            BinOpKind::XorAssign => O::XorAssign,
            // `=` 由 Assign 分支自己处理; `&&` / `||` 不可重载
            BinOpKind::Assign | BinOpKind::LAnd | BinOpKind::LOr => return None,
        };
        Some(o.encode_name())
    }

    /// 隐式转换等级 (重载决议用, 越小越好); `None` = 不可隐式转换.
    /// 本模型不携带 const 限定, 因此只区分: 同类型(0, 由调用方判) /
    /// 数组退化(1) / 整型·浮点提升转换(1) / 指针→void*、整型→浮点(2).
    fn op_conv_rank(from: &CxxType, to: &CxxType) -> Option<u32> {
        match (from, to) {
            (CxxType::Integer { .. }, CxxType::Integer { .. })
            | (CxxType::Bool, CxxType::Integer { .. })
            | (CxxType::Integer { .. }, CxxType::Bool)
            | (CxxType::Bool, CxxType::Bool) => Some(1),
            (CxxType::Float { .. }, CxxType::Float { .. }) => Some(1),
            (CxxType::Integer { .. } | CxxType::Bool, CxxType::Float { .. })
            | (CxxType::Float { .. }, CxxType::Integer { .. } | CxxType::Bool) => Some(2),
            // 任意对象指针可转 void*
            (CxxType::Pointer { .. }, CxxType::Pointer { to: t, .. }) => match t.as_ref() {
                CxxType::Void => Some(2),
                _ => None,
            },
            _ => None,
        }
    }

    /// [conv.func] 函数到指针的**标准转换**（lvalue-to-rvalue 转换一类）:
    /// 处于函数类型的左值实参（`std::ws`、`is_even` 这样的函数名）在需要指针
    /// 上下文中自动变成 `Pointer(同一 Function)`，重载匹配里按**精确匹配**
    /// (rank 0) 参与，与 GCC/Clang 一致。
    ///
    /// 这不是装饰性规则：`is >> std::ws` 的形参是
    /// `istream& (*)(istream&)`，而 `std::ws` 的符号类型是 `CxxType::Function`。
    /// 少了这一步重载决议找不到可行候选，`try_binary_operator_overload` 会返回
    /// `None`，sema 退到**内建 `>>`**，于是流对象被当成整数做 `shr`，`this`
    /// 成了垃圾指针（运行期 SIGSEGV）。与 lower_ir 侧的 [conv.func] 同一真源。
    fn conv_func_rank(from: &CxxType, to: &CxxType) -> Option<u32> {
        match (from, to) {
            (f @ CxxType::Function { .. }, CxxType::Pointer { to: t, .. }) => {
                if t.as_ref() == f {
                    Some(0)
                } else {
                    None
                }
            },
            _ => None,
        }
    }

    /// 实参类型 → 形参类型的匹配等级; `None` = 该候选不可行.
    fn op_arg_rank(arg: &CxxType, param: &CxxType) -> Option<u32> {
        // 引用实参按被引用类型参与匹配; 引用形参绑同类型左值即精确匹配.
        let a = arg.remove_reference();
        if a == param {
            return Some(0);
        }
        if let CxxType::LValueRef { to: p, .. } | CxxType::RValueRef { to: p, .. } = param {
            return if a == p.as_ref() {
                Some(0)
            } else {
                Self::op_conv_rank(a, p)
            };
        }
        // 函数名实参 → 函数指针形参 ([conv.func])
        if let Some(r) = Self::conv_func_rank(a, param) {
            return Some(r);
        }
        // 数组实参退化成指针 (`os << "abc"` 的 `char[N]` → `const char*`)
        if let (CxxType::Array(elem, _), CxxType::Pointer { to: p, .. }) = (a, param) {
            if elem.as_ref() == p.as_ref() {
                return Some(1);
            }
        }
        Self::op_conv_rank(a, param)
    }

    /// 从 `CxxType::Function` 取形参类型表 (非函数类型 → None).
    fn fn_param_tys(ty: &CxxType) -> Option<&Vec<CxxType>> {
        match ty {
            CxxType::Function { params, .. } => Some(params),
            _ => None,
        }
    }

    /// D293 [over.load]/1 + [conv.qual]/1: 候选函数 `this` 的 const 位。
    ///
    /// 成员运算符的候选筛以前不看这一位 (两枚同名 `operator[]` 里按声明序随便取
    /// 一枚), 于是 const 对象会绑到非 const 那一枚 —— 实测
    /// `/tmp/d293/d3.cpp` 得 3 而 g++ 得 7 (静默错值, 红线)。判据单向:
    /// **不许丢 const** (`!fn_is_const && obj_is_const` ⇒ 该候选不可行),
    /// 而非 const 对象调 const 版始终可行, 只是两枚都可行时要选 cv 相符的那枚
    /// ([over.match.best]/2)。
    fn fn_this_is_const(ty: &CxxType) -> Option<bool> {
        match ty {
            CxxType::Function { is_const, .. } => Some(*is_const),
            _ => None,
        }
    }

    /// 中缀运算符的重载分发: `a op b` → `a.operatorop(b)` (成员) 或
    /// `operatorop(a, b)` (自由函数).
    ///
    /// 返回 `Ok(None)` = 两侧都不是类类型, 或没有任何可行候选 —— 调用方
    /// 回退到内建运算 (保持既有行为). 这是 native 路径上 `<<` / `>>` / `[]`
    /// 等运算符能被标准库 (iostream / iterator / functional) 使用的入口.
    fn try_binary_operator_overload(
        &mut self,
        op: BinOpKind,
        lhs_id: HirExprId,
        rhs_id: HirExprId,
    ) -> Result<Option<HirExprId>, String> {
        let sym_name = match Self::overload_op_name(op) {
            Some(n) => format!("operator{}", n),
            None => return Ok(None),
        };
        let lhs_ty = self.hir.exprs[lhs_id.0].ty.clone();
        let rhs_ty = self.hir.exprs[rhs_id.0].ty.clone();
        let obj_ty = lhs_ty.remove_reference().clone();
        let lhs_is_class = matches!(obj_ty, CxxType::Class(_) | CxxType::Enum(_));
        let rhs_is_class =
            matches!(rhs_ty.remove_reference(), CxxType::Class(_) | CxxType::Enum(_));
        if !lhs_is_class && !rhs_is_class {
            return Ok(None);
        }

        // 1) 成员运算符: lhs 类里的 `operatorop`, 形参数 = 1 (rhs)
        let mut best: Option<(u32, usize, SymbolId)> = None;
        if lhs_is_class {
            let class_id = match &obj_ty {
                CxxType::Class(id) | CxxType::Enum(id) => *id,
                _ => unreachable!(),
            };
            // D293: 隐式对象实参就是 lhs ([over.match.oper]/3.2), 它的 cv 决定哪些
            // 成员候选可行。`best` 的序改成 `(等级, cv 是否相符)` 的字典序:
            // 等级仍是主判据, cv 只在等级打平时决定取舍 ([over.match.best]/2)。
            let obj_is_const = self.expr_is_const_object(lhs_id);
            let (cands, _ambiguous) = self.lookup_in_class(class_id, &sym_name);
            for (idx, &sym) in cands.iter().enumerate() {
                let ty = match self.get_symbol(sym) {
                    Some(s) => s.ty.clone(),
                    None => continue,
                };
                let params = match Self::fn_param_tys(&ty) {
                    Some(p) => p.clone(),
                    None => continue,
                };
                let fn_is_const = match Self::fn_this_is_const(&ty) {
                    Some(c) => c,
                    None => continue,
                };
                if !fn_is_const && obj_is_const {
                    continue;
                }
                if params.len() != 1 {
                    continue;
                }
                if let Some(rank) = Self::op_arg_rank(&rhs_ty, &params[0]) {
                    // 同分时取**声明序靠前**的候选 (与 GCC 的
                    // “不可区分则歧义”相比, 这里保守选第一个, 避免把
                    // 既有能编过的代码变成硬错误).
                    let eff = rank * 2 + u32::from(fn_is_const != obj_is_const);
                    if best.is_none() || best.as_ref().unwrap().0 > eff {
                        best = Some((eff, idx, sym));
                    }
                }
            }
        }
        if let Some((_, _, sym)) = best {
            // `build_operator_call` 的成员形式契约: args[0] 必须是 lhs (它会被
            // 收作 this 并 `skip(1)`), 因此这里和自由函数形式传同一份实参表.
            // 之前只传 `vec![rhs_id]`, 唯一的右操作数被 skip 掉, `a == b` 在
            // 链接期少一个实参 —— 表现为运行期读越界栈槽 (SIGSEGV).
            return Ok(Some(self.build_operator_call(sym, lhs_id, vec![lhs_id, rhs_id])?));
        }

        // 2) 自由函数运算符: `operatorop(a, b)`, 形参数 = 2
        let cands = self.lookup_unqualified(&sym_name);
        let mut best_fn: Option<(u32, SymbolId)> = None;
        for &sym in &cands {
            let ty = match self.get_symbol(sym) {
                Some(s) => s.ty.clone(),
                None => continue,
            };
            let params = match Self::fn_param_tys(&ty) {
                Some(p) => p.clone(),
                None => continue,
            };
            if params.len() != 2 {
                continue;
            }
            let (r1, r2) = match (
                Self::op_arg_rank(&lhs_ty, &params[0]),
                Self::op_arg_rank(&rhs_ty, &params[1]),
            ) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            };
            let rank = r1.max(r2).saturating_add(r1.min(r2));
            if best_fn.is_none() || best_fn.as_ref().unwrap().0 > rank {
                best_fn = Some((rank, sym));
            }
        }
        if let Some((_, sym)) = best_fn {
            return Ok(Some(self.build_operator_call(sym, lhs_id, vec![lhs_id, rhs_id])?));
        }
        Ok(None)
    }

    /// 一元运算符的重载分发: `op a` → `a.operator op()` (成员) 或
    /// `operator op(a)` (自由函数).
    ///
    /// 与 `try_binary_operator_overload` 完全同一契约: 返回 `Ok(None)` = 操作数
    /// 不是类/枚举类型, 或没有任何可行候选 —— 调用方回退到内建运算。
    ///
    /// 这是 native 路径上**迭代器解引用 `*it` / 前进 `++it`** 能用的入口:
    /// 之前只做了中缀分发, `<iterator>` 风格的 `int operator*() const` 在调用点
    /// `*it` 会被当成内建解引用, 直接报 `dereference of non-pointer type`。
    ///
    /// 后缀 `it++` / `it--` 按 [over.inc] 多带一个 `int` 哨兵形参, 与前置重载区分。
    fn try_unary_operator_overload(
        &mut self,
        op: &UnaryOpKind,
        operand_id: HirExprId,
    ) -> Result<Option<HirExprId>, String> {
        use crate::cpp::mangle::Operator as O;
        // 注册侧 (`build_class_member` / `CppDecl::OperatorFn`) 用
        // `format!("operator{}", op.encode_name())` 作符号名, 这里必须同一真源。
        let (enc, postfix) = match op {
            // 一元 `*` 与二元 `*` 共用 Itanium `ml` 槽
            UnaryOpKind::Deref => (O::Mul.encode_name(), false),
            UnaryOpKind::Neg => (O::Sub.encode_name(), false),
            UnaryOpKind::Plus => (O::Add.encode_name(), false),
            UnaryOpKind::Not => (O::Not.encode_name(), false),
            UnaryOpKind::LNot => (O::LNot.encode_name(), false),
            UnaryOpKind::PreInc => (O::Inc.encode_name(), false),
            UnaryOpKind::PostInc => (O::Inc.encode_name(), true),
            UnaryOpKind::PreDec => (O::Dec.encode_name(), false),
            UnaryOpKind::PostDec => (O::Dec.encode_name(), true),
        };
        let sym_name = format!("operator{enc}");
        let operand_ty = self.hir.exprs[operand_id.0].ty.clone();
        let obj_ty = operand_ty.remove_reference().clone();
        let class_id = match &obj_ty {
            CxxType::Class(id) | CxxType::Enum(id) => *id,
            _ => return Ok(None),
        };
        // 成员形式形参数: 前置 0, 后缀 1 (`int` 哨兵); 自由函数各 +1。
        let member_arity: usize = usize::from(postfix);
        let free_arity = member_arity + 1;
        // D293: 与二元支同一判据 —— 不许丢 const, 两枚都可行时选 cv 相符的那枚。
        // 原先这里直接取**第一个** arity 相符的候选, 所以 const 版与非 const 版的
        // 取舍完全由声明序决定。
        let obj_is_const = self.expr_is_const_object(operand_id);
        let (cands, _ambiguous) = self.lookup_in_class(class_id, &sym_name);
        let mut cv_ok: Option<SymbolId> = None;
        for &sym in cands.iter() {
            let ty = match self.get_symbol(sym) {
                Some(s) => s.ty.clone(),
                None => continue,
            };
            let params = match Self::fn_param_tys(&ty) {
                Some(p) => p.clone(),
                None => continue,
            };
            let fn_is_const = match Self::fn_this_is_const(&ty) {
                Some(c) => c,
                None => continue,
            };
            if !fn_is_const && obj_is_const {
                continue;
            }
            if params.len() != member_arity {
                continue;
            }
            if fn_is_const == obj_is_const {
                cv_ok = Some(sym);
                break;
            }
            if cv_ok.is_none() {
                cv_ok = Some(sym);
            }
        }
        if let Some(sym) = cv_ok {
            let args = self.unary_operator_args(operand_id, postfix);
            return Ok(Some(self.build_operator_call(sym, operand_id, args)?));
        }
        // 自由函数形式
        let cands = self.lookup_unqualified(&sym_name);
        for &sym in &cands {
            let ty = match self.get_symbol(sym) {
                Some(s) => s.ty.clone(),
                None => continue,
            };
            let params = match Self::fn_param_tys(&ty) {
                Some(p) => p.clone(),
                None => continue,
            };
            if params.len() != free_arity {
                continue;
            }
            if Self::op_arg_rank(&operand_ty, &params[0]).is_none() {
                continue;
            }
            let args = self.unary_operator_args(operand_id, postfix);
            return Ok(Some(self.build_operator_call(sym, operand_id, args)?));
        }
        Ok(None)
    }

    /// 一元重载的实参表: 操作数本身 (+ 后缀 `++` / `--` 的 `int` 哨兵)。
    fn unary_operator_args(&mut self, operand_id: HirExprId, postfix: bool) -> Vec<HirExprId> {
        let mut args = vec![operand_id];
        if postfix {
            args.push(self.add_expr(
                HirExprKind::IntLiteral(0),
                CxxType::Integer {
                    bits: 32,
                    signed: true,
                },
            ));
        }
        args
    }

    /// 组装载荷运算符调用: 成员形式把 lhs 作 this, 自由形式把两个实参都传入.
    fn build_operator_call(
        &mut self,
        sym: SymbolId,
        lhs_id: HirExprId,
        args: Vec<HirExprId>,
    ) -> Result<HirExprId, String> {
        let sym_info = self
            .get_symbol(sym)
            .ok_or_else(|| "operator symbol not found".to_string())?;
        let is_member = matches!(sym_info.kind, CxxSymbolKind::Method);
        let sym_ty = sym_info.ty.clone();
        let ret_ty = match &sym_ty {
            CxxType::Function { ret, .. } => *ret.clone(),
            _ => CxxType::Void,
        };
        let mut hir_args = Vec::with_capacity(args.len() + 1);
        if is_member {
            let obj_ty = self.hir.exprs[lhs_id.0].ty.clone();
            let this_expr = match &obj_ty {
                CxxType::Class(_) | CxxType::Enum(_) => {
                    self.add_expr(HirExprKind::AddressOf(lhs_id), CxxType::ptr(Box::new(obj_ty)))
                },
                CxxType::LValueRef { to: inner, .. } | CxxType::RValueRef { to: inner, .. }
                    if matches!(**inner, CxxType::Class(_) | CxxType::Enum(_)) =>
                {
                    self.add_expr(
                        HirExprKind::AddressOf(lhs_id),
                        CxxType::ptr(Box::new((**inner).clone())),
                    )
                },
                _ => lhs_id,
            };
            hir_args.push(this_expr);
            // 成员运算符的 this 就是 lhs, 调用实参只剩后面的部分
            hir_args.extend(args.into_iter().skip(1));
        } else {
            hir_args.extend(args);
        }
        // 重载决议完成后形参类型已知: 实参按签名做隐式转换 (类指针上转型等)。
        let hir_args = if matches!(sym_ty, CxxType::Function { .. }) {
            self.coerce_args_to_signature(hir_args, &sym_ty, is_member)?
        } else {
            hir_args
        };
        let slot = self.get_virtual_slot(sym);
        let callee = match slot {
            Some(slot) => HirCallee::Virtual {
                method: sym,
                slot,
                this_adjust: Default::default(),
            },
            None => HirCallee::Direct(sym),
        };
        Ok(self.add_expr(
            HirExprKind::Call {
                callee,
                args: hir_args,
            },
            ret_ty,
        ))
    }

    // --- 表达式构建 ---

    fn build_expr(&mut self, expr: &CppExpr) -> Result<HirExprId, String> {
        match expr {
            CppExpr::IntLit(n) => Ok(self.add_expr(
                HirExprKind::IntLiteral(*n as i128),
                // 字面量的类型 = [lex.icon] 的量级规则 (单一真源
                // `const_text::int_literal_rank_bits`)。硬写 `bits: 32` 会把
                // `10306098990L / 100L` 这类宽常量整条运算链降格成 32 位。
                CxxType::Integer {
                    bits: crate::cpp::const_text::int_literal_rank_bits(*n as i128),
                    signed: true,
                },
            )),
            CppExpr::FloatLit(s) => Ok(self.add_expr(
                HirExprKind::FloatLiteral(Self::float_literal_value_text(s)),
                // [lex.fcon]: 后缀决定字面量类型 (`1.0f` 是 float, `1.0L` 是
                // long double)。硬写 bits: 64 会把整条运算链降格成 double
                // (实测 `long double a = 1.0L/3.0L` 只有 53 位精度)。
                CxxType::Float {
                    bits: crate::cpp::const_text::float_literal_bits(s),
                },
            )),
            CppExpr::StrLit(s) => {
                // 字符串字面量: 类型是 `char[N]`, 在值上下文里立即退化为
                // `char*` ([array-to-pointer])。转义序列在 lowering 层解码后
                // 落 rodata (`const_text::decode_string_escapes`)。
                Ok(self.add_expr(
                    HirExprKind::StringLiteral(s.clone()),
                    CxxType::ptr(Box::new(CxxType::Integer {
                        bits: 8,
                        signed: true,
                    })),
                ))
            },
            CppExpr::Noexcept(e) => {
                // noexcept(expr): [except.spec] 编译期 bool 谓词, 由参与求值的实体的
                // 异常规范决定 (用户函数只看说明符; 隐式/=default 特殊成员函数对其
                // 成员/基类传递推导)。操作数是 unevaluated-context, 不 build 进 HIR。
                let holds = self.noexcept_predicate_holds(e);
                Ok(self.add_expr(HirExprKind::BoolLiteral(holds), CxxType::Bool))
            },
            CppExpr::MemberStar(obj, field_name) => {
                // obj.*ptr_to_member: 指针到数据成员的真解引用
                // 简化：直接取字段
                let obj_id = self.build_expr(obj)?;
                let obj_ty = self.hir.exprs[obj_id.0].ty.clone();
                let (class_id, _is_pointer) = match obj_ty {
                    CxxType::Class(id) => (id, false),
                    CxxType::Pointer { to: ref t, .. } => match t.as_ref() {
                        CxxType::Class(id) => (*id, true),
                        _ => return Err("member star access on non-class".into()),
                    },
                    _ => return Err("member star access on non-class".into()),
                };
                let (syms, ambiguous) = self.lookup_in_class(class_id, field_name);
                if ambiguous {
                    return Err(format!("ambiguous member '{}'", field_name));
                }
                if syms.is_empty() {
                    return Err(format!("member '{}' not found", field_name));
                }
                let field_sym = syms[0];
                let field_ty = self
                    .get_symbol(field_sym)
                    .map(|s| s.ty.clone())
                    .unwrap_or(CxxType::Void);
                Ok(self.add_expr(
                    HirExprKind::FieldAccess {
                        object: obj_id,
                        field: field_sym,
                    },
                    field_ty,
                ))
            },
            CppExpr::PtrMemberStar(ptr_expr, field_name) => {
                // obj->*ptr_to_member: 指针对象的成员指针解引用
                let deref = CppExpr::UnaryOp(UnaryOpKind::Deref, ptr_expr.clone());
                let deref_id = self.build_expr(&deref)?;
                let deref_ty = self.hir.exprs[deref_id.0].ty.clone();
                let class_id = match deref_ty {
                    CxxType::Class(id) => id,
                    _ => return Err("ptr member star deref on non-class pointer".into()),
                };
                let (syms, ambiguous) = self.lookup_in_class(class_id, field_name);
                if ambiguous {
                    return Err(format!("ambiguous member '{}'", field_name));
                }
                if syms.is_empty() {
                    return Err(format!("member '{}' not found", field_name));
                }
                let field_sym = syms[0];
                let field_ty = self
                    .get_symbol(field_sym)
                    .map(|s| s.ty.clone())
                    .unwrap_or(CxxType::Void);
                Ok(self.add_expr(
                    HirExprKind::FieldAccess {
                        object: deref_id,
                        field: field_sym,
                    },
                    field_ty,
                ))
            },
            CppExpr::MultiIndex(obj, indices) => {
                // obj[i, j, k] - C++23 多维下标
                // 简化实现：只取最后一个下标（实际语义需要 runtime helper）
                let obj_id = self.build_expr(obj)?;
                let mut hir_idx = Vec::new();
                for idx in indices {
                    hir_idx.push(self.build_expr(idx)?);
                }
                // 简化：最后一个下标做真正的 index，前面的全部丢弃
                let last_idx = hir_idx.pop().unwrap();
                let obj_ty = self.hir.exprs[obj_id.0].ty.clone();
                let elem_ty = match &obj_ty {
                    CxxType::Array(inner, _) => *inner.clone(),
                    CxxType::Pointer { to: inner, .. } => *inner.clone(),
                    _ => return Err("multi-index on non-array/pointer".into()),
                };
                Ok(self.add_expr(
                    HirExprKind::Index {
                        array: obj_id,
                        index: last_idx,
                    },
                    elem_ty,
                ))
            },
            CppExpr::MemberPtr { .. } => {
                // &Class::method / &Class::field - 成员指针
                // 简化：返回 size_t 偏移占位
                Ok(self.add_expr(
                    HirExprKind::IntLiteral(0),
                    CxxType::Integer {
                        bits: 64,
                        signed: false,
                    },
                ))
            },
            CppExpr::TemplateIdent { name, args } => {
                // foo<int> - 带显式模板实参的模板名
                // 在 native 路径中，模板实例已在 native.rs 阶段展开，这里直接按普通 Ident 处理
                let _ = args;
                match self.lookup_unqualified(name) {
                    syms if !syms.is_empty() => {
                        let sym = syms[0];
                        let sym_info = self
                            .get_symbol(sym)
                            .ok_or_else(|| "symbol not found".to_string())?;
                        let kind = sym_info.kind;
                        let ty = sym_info.ty.clone();
                        let expr_kind = match kind {
                            CxxSymbolKind::Function => HirExprKind::Global(sym),
                            CxxSymbolKind::Method => HirExprKind::Global(sym),
                            _ => return Err(format!("template ident '{}' is not a value", name)),
                        };
                        Ok(self.add_expr(expr_kind, ty))
                    },
                    _ => Err(format!("undeclared template identifier: {}", name)),
                }
            },
            CppExpr::TplStaticAccess { name, args, member } => {
                // Tpl<Args>::member - 模板实例的静态成员/枚举常量
                //
                // 以前这里 `let _ = args;` 然后把 `member` 当普通非限定名查, 于是类型
                // 特征的常量 (`is_pointer<int*>::value`) 一律报 `undeclared tpl static
                // access: value`; 而模板实参位置依赖同一个常量
                // (`enable_if<is_pointer<T>::value, int>::type`) 也就永远折不出值,
                // 偏特化选不中。现在按实例化后的类符号沿继承链取常量。
                if let Some(v) = self.tpl_instance_constant_value(name, args, member) {
                    return Ok(self.add_expr(
                        HirExprKind::IntLiteral(v),
                        CxxType::Integer {
                            bits: 32,
                            signed: true,
                        },
                    ));
                }
                // D270 [expr.prim.id.qual]/1 + [class.member.lookup]/1: `Tpl<Args>` 是
                // **nested-name-specifier**, 末段名字只在它指的那个实例类作用域 (含基类链)
                // 里查找。下面这条 `lookup_unqualified(member)` 问的却是「当前作用域链上的
                // 非限定名」([basic.lookup.unqual]/1 的作用域链根本不含那个类), 于是类作用域
                // 里的成员函数**永远查不到** —— 常量 (`::value`) 因为上面那条折叠路径恰好
                // 按实例类符号取值才活下来, 静态成员函数没有整数可折, 只能撞上
                // `undeclared tpl static access: <member>`。
                // 实测首错面 (`docs/gcc_build_progress.md` D269 普查): `gcc/is-a.h:213` 的
                // `is_a_helper<T *>::test (p)` 与 `:208` 的 `is_a_helper<T *>::cast (...)`,
                // 定义侧在 `gcc/gimple.h:968` 起 20+ 处 `is_a_helper <gassign *>::test`;
                // 同一族还有 `gcc/wide-int.h:325` 的
                // `wi::int_traits <WI_BINARY_RESULT (T1, T2)>::get_binary_result (X, Y)`。
                //
                // 现在把「在类作用域里挑那个静态成员」交给唯一的选择真源
                // [`Self::static_member_of_class_scope`], 它与单态化**之后**那形写法
                // (`Member(Ident(实例名), m)` → `static_member_via_class_qualifier`) 用的是
                // 同一个函数、同一套判据, 因此两种书写不可能选中不同符号。
                //
                // 静态成员函数无 `this` ([class.static.mdecl]/1), 所以发
                // `HirExprKind::Global(sym)` 而**不是** `MethodRef`: `Call` 臂看到 Method
                // 符号会先问 `is_static` (`is_static_callee`), 静态那支按无 this 的
                // `HirCallee::Direct` 发射, `lower_ir::lower_call` 的
                // `!(kind is Method.. && !sym.is_static)` 判据与之同口径 (见
                // `CxxSymbol::is_static` 的注释: 错位一个 `this` 就是实参错位 → 静默错值)。
                // 访问检查也与 `Member` 臂同一口径 ([class.access.base]/1)。
                let tsc = self.template_instance_class_symbols(name, args);
                if std::env::var("DCC_SEMA_TRACE").is_ok() {
                    eprintln!(
                        "[sema-trace] TPLSTATIC head={} n_args={} member={} classes={}",
                        name,
                        args.len(),
                        member,
                        tsc.iter()
                            .filter_map(|c| self.get_symbol(*c).map(|s| s.name.clone()))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                }
                for cls in tsc {
                    let picked = self.static_member_of_class_scope(cls, member);
                    if std::env::var("DCC_SEMA_TRACE").is_ok() {
                        // 「类作用域里那个静态成员为什么没选中」有四种完全不同的原因
                        // (实例类符号为空 / 该类里没有这个名字 / 重载集 / 不是 static),
                        // 只看最终那条 `is not a value` 一律分不出来。
                        eprintln!(
                            "[sema-trace] TPLSTATIC cls={} member={} -> {:?}",
                            self.get_symbol(cls).map(|s| s.name.clone()).unwrap_or_default(),
                            member,
                            picked
                        );
                    }
                    match picked {
                        // 本站的覆盖面是**静态成员函数**。静态**数据**成员不放过去走:
                        // 类外定义 `int box_t<int*>::counter = 5;` 那份存储在 dcc 里根本
                        // 没有实体 —— 连非模板同形 `plain::counter` 也报 `'counter' is not
                        // a value` (`/tmp/d270/d2c.cpp` 实测), 于是这里发一个 `Global(sym)`
                        // 就是把读操作接到没分配的槽上: 实测 `box_t<int*>::counter == 5`
                        // 打 3 而 g++ 打 7 (`/tmp/d270/d2b.cpp`), 正是本项目红线「静默错值」。
                        // 因此数据成员原样落回下面的既有路径, 保持**如实失败**;
                        // 存储那一半是另一站的事 ([basic.static.def]/2 + [temp.static]/1)。
                        ClassScopeMember::Static(sym, ty)
                            if matches!(
                                self.get_symbol(sym).map(|s| s.kind),
                                Some(CxxSymbolKind::Method)
                            ) =>
                        {
                            self.check_member_access(sym, member, Some(ClassId::from(cls)))?;
                            return Ok(self.add_expr(HirExprKind::Global(sym), ty));
                        },
                        // 静态数据成员 (`Static` 但不是 Method): 见上一条注释, 继续往下落。
                        ClassScopeMember::Static(..) => {},
                        // 非静态成员被限定名当值用: 如实硬错 (g++ `call.cc:12191`)。
                        // 绝不落回下面的非限定查找 —— 那里若搜到一个同名无关实体就是静默绑错。
                        ClassScopeMember::NonStatic(sym) => {
                            return Err(
                                self.non_static_member_via_tpl_qualifier(name, member, sym)
                            );
                        },
                        // `Unknown` = 重载集 / 候选是类型名 / 这个候选类里压根没有它。
                        // 前两种**不能**在这里猜一个候选 (被调表达式位置拿不到实参类型,
                        // 而 `refine_free_function_overload` 对 Method 符号原样返回, 于是
                        // 「取第一个」= 静默调错函数); 第三种正是既有路径负责的形状。
                        // 因此原样落回下面的折叠/非限定查找, 诊断与本改动前逐字一致 ——
                        // 「宁可失败, 也不给错值」。
                        ClassScopeMember::Unknown => {},
                    }
                }
                match self.lookup_unqualified(member) {
                    syms if !syms.is_empty() => {
                        let sym = syms[0];
                        let sym_info = self
                            .get_symbol(sym)
                            .ok_or_else(|| "symbol not found".to_string())?;
                        let kind = sym_info.kind;
                        let ty = sym_info.ty.clone();
                        let expr_kind = match kind {
                            CxxSymbolKind::Variable => HirExprKind::Global(sym),
                            CxxSymbolKind::Function => HirExprKind::Global(sym),
                            _ => {
                                return Err(format!(
                                    "tpl static access '{}::{}' is not a value",
                                    name, member
                                ))
                            },
                        };
                        Ok(self.add_expr(expr_kind, ty))
                    },
                    _ => Err(format!("undeclared tpl static access: {}", member)),
                }
            },
            CppExpr::VaArg { ap, ty } => {
                // B3: `__builtin_va_arg(ap, T)` 的结果类型**就是**请求的 T ——
                // ap 只是游标, 它的类型不参与结果类型 ([cva.arg])。
                let ap_id = self.build_expr(ap)?;
                let cxx_ty = self.convert_type(ty)?;
                // 取参必须知道字节的载入宽度, 因此 T 必须是完整类型;
                // 不完整类型在此硬错, 不降级成 0 尺寸默默通过。
                self.require_complete_type(&cxx_ty)?;
                Ok(self.add_expr(
                    HirExprKind::VaArg {
                        ap: ap_id,
                        ty: cxx_ty.clone(),
                    },
                    cxx_ty,
                ))
            },
            CppExpr::Sizeof(arg) => match arg {
                crate::cpp::parser::SizeofArg::Pack(_) => {
                    // sizeof...(pack) 由 template 层单态化时替成字面量, 不应到达 native sema
                    Err("sizeof...(pack) not resolved before native sema".into())
                },
                crate::cpp::parser::SizeofArg::Type(t) => {
                    let cxx_ty = self.convert_type(t)?;
                    // sizeof 要求完整类型 ([expr.sizeof]/1): 指向不完整类
                    // 的指针 sizeof 合法 (是 `Pointer`), 不完整类本身则硬错。
                    self.require_complete_type(&cxx_ty)?;
                    Ok(self.add_expr(
                        HirExprKind::SizeOf(cxx_ty),
                        CxxType::Integer {
                            bits: 64,
                            signed: false,
                        },
                    ))
                },
                crate::cpp::parser::SizeofArg::Expr(e) => {
                    let expr_id = self.build_expr(e)?;
                    let ty = self.hir.exprs[expr_id.0].ty.clone();
                    self.require_complete_type(&ty)?;
                    Ok(self.add_expr(
                        HirExprKind::SizeOf(ty),
                        CxxType::Integer {
                            bits: 64,
                            signed: false,
                        },
                    ))
                },
            },
            // D34: `__builtin_offsetof(type, member)` —— 结果类型是 size_t（与 sizeof
            // 同形）; 偏移在 lower_ir 用布局层 `field_offset_in_class` 算。要求完整
            // 类型（不完整类无法定位字段偏移）。
            CppExpr::TypeTrait { k, ty } => {
                // D302: 谓词的实参是**类型**, 求值是编译期常量 ([meta.unary.trait]/1)。
                let cxx_ty = self.convert_type(ty)?;
                let v = self.trait_value(*k, &cxx_ty)?;
                Ok(self.add_expr(
                    HirExprKind::IntLiteral(if v { 1 } else { 0 }),
                    CxxType::Bool,
                ))
            },
            CppExpr::Offsetof { ty, member } => {
                let cxx_ty = self.convert_type(ty)?;
                self.require_complete_type(&cxx_ty)?;
                Ok(self.add_expr(
                    HirExprKind::OffsetOf(cxx_ty, member.clone()),
                    CxxType::Integer {
                        bits: 64,
                        signed: false,
                    },
                ))
            },
            CppExpr::StaticCast { ty, expr } => {
                let target = self.convert_type(ty)?;
                let expr_id = self.build_expr(expr)?;
                Ok(self.add_expr(
                    HirExprKind::Cast {
                        expr: expr_id,
                        target: target.clone(),
                        kind: CastKind::Static,
                    },
                    target,
                ))
            },
            CppExpr::ConstCast { ty, expr } => {
                let target = self.convert_type(ty)?;
                let expr_id = self.build_expr(expr)?;
                Ok(self.add_expr(
                    HirExprKind::Cast {
                        expr: expr_id,
                        target: target.clone(),
                        kind: CastKind::Const,
                    },
                    target,
                ))
            },
            CppExpr::ReinterpretCast { ty, expr } => {
                let target = self.convert_type(ty)?;
                let expr_id = self.build_expr(expr)?;
                Ok(self.add_expr(
                    HirExprKind::Cast {
                        expr: expr_id,
                        target: target.clone(),
                        kind: CastKind::Reinterpret,
                    },
                    target,
                ))
            },
            CppExpr::Lambda(_) => {
                // Lambda 在 native 路径中已被简化处理
                Ok(self.add_expr(HirExprKind::NullPtr, CxxType::ptr(Box::new(CxxType::Void))))
            },
            CppExpr::StrConcat(parts) => {
                // 相邻字符串字面量拼接 ([lex.string] p16): 拼接后才是一条字面量。
                let combined: String = parts.iter().map(|s| s.as_str()).collect();
                Ok(self.add_expr(
                    HirExprKind::StringLiteral(combined),
                    CxxType::ptr(Box::new(CxxType::Integer {
                        bits: 8,
                        signed: true,
                    })),
                ))
            },
            CppExpr::This => {
                let class_id = self
                    .current_class
                    .ok_or_else(|| "this used outside member function".to_string())?;
                let ty = CxxType::ptr(Box::new(CxxType::Class(class_id)));
                Ok(self.add_expr(HirExprKind::This, ty))
            },
            CppExpr::ThisMember(name) => {
                let this_id = self.build_expr(&CppExpr::This)?;
                let this_ty = self.hir.exprs[this_id.0].ty.clone();
                let pointee = this_ty
                    .remove_pointer()
                    .ok_or_else(|| "this is not a pointer".to_string())?;
                let class_id = match pointee {
                    CxxType::Class(id) => *id,
                    _ => return Err("this is not a class pointer".into()),
                };
                let (syms, ambiguous) = self.lookup_in_class(class_id, name);
                if ambiguous {
                    return Err(format!("ambiguous member '{}'", name));
                }
                if syms.is_empty() {
                    return Err(format!("member '{}' not found", name));
                }
                let field_sym = syms[0];

                // G22: 访问检查 (ThisMember: 上下文与访问路径都是当前类)
                self.check_member_access(field_sym, name, Some(class_id))?;

                let field_ty = self
                    .get_symbol(field_sym)
                    .map(|s| s.ty.clone())
                    .unwrap_or(CxxType::Void);

                // 如果成员属于基类，需要做 base cast
                let object_expr =
                    self.adjust_pointer_to_member_base(this_id, field_sym, class_id)?;

                // 区分字段与方法
                let is_method = matches!(
                    self.get_symbol(field_sym).map(|s| s.kind),
                    Some(CxxSymbolKind::Method)
                );
                if is_method {
                    Ok(self.add_expr(
                        HirExprKind::MethodRef {
                            object: object_expr,
                            method: field_sym,
                        },
                        field_ty,
                    ))
                } else {
                    let expr_id = self.add_expr(
                        HirExprKind::FieldAccess {
                            object: object_expr,
                            field: field_sym,
                        },
                        field_ty,
                    );
                    Ok(expr_id)
                }
            },
            CppExpr::Ident(name) => {
                // GCC/C99 函数名内在常量 `__func__` / `__FUNCTION__` /
                // `__PRETTY_FUNCTION__`: 折叠为**所在函数名**的字符串字面量。
                // libcpp `system.h` 的 `abort()`/`gcc_assert` 宏全树以
                // `fancy_abort (__FILE__, __LINE__, __FUNCTION__)` 形式使用它们,
                // native 路径此前无对应处理 -> `undeclared identifier: __FUNCTION__`。
                // (GCC 语义: `__func__`/`__FUNCTION__` 是裸函数名, `__PRETTY_FUNCTION__`
                //  是完整签名; L0 仅需其解析为 `const char*`, 精确内容不影响编译判定。
                //  与 C 前端 `src/parser.rs` 对同一组内在常量的折叠同一真源。)
                if name == "__func__" || name == "__FUNCTION__" || name == "__PRETTY_FUNCTION__" {
                    let fname = self
                        .current_fn_sym
                        .and_then(|s| self.get_symbol(s).map(|sym| sym.name.clone()))
                        .unwrap_or_default();
                    return Ok(self.add_expr(
                        HirExprKind::StringLiteral(fname),
                        CxxType::ptr(Box::new(CxxType::Integer {
                            bits: 8,
                            signed: true,
                        })),
                    ));
                }
                let mut syms = self.lookup_unqualified(name);
                if syms.is_empty() {
                    // C++ 没有 C89 的隐式函数声明; 按 GCC -fbuiltin 语义把常用
                    // libc 内存/字符串函数作为内置符号补登记。
                    if let Some(sym) = self.declare_builtin_if_known(name) {
                        syms.push(sym);
                    }
                }
                if syms.is_empty() {
                    // 与下面 `is not a value` 同一口径: 诊断必须说得出**在哪一处**没找到
                    // 这个名字。真实头文件里一个 `maybe_ne` 可能出现在几十个点, 只给
                    // 「未声明」就等于让人整文件二分 (本站实测就是拿这条墙起步的)。
                    let site = self
                        .current_fn_sym
                        .and_then(|s| self.get_symbol(s).map(|x| x.name.clone()))
                        .or_else(|| {
                            self.current_class
                                .and_then(|c| self.get_symbol(c.as_symbol()))
                                .map(|x| x.name.clone())
                        })
                        .unwrap_or_else(|| "<global>".to_string());
                    return Err(format!(
                        "undeclared identifier: {} (使用点: {})",
                        name, site
                    ));
                }
                // [basic.name]/1 + [basic.lookup.unqual]: 同一个标识符可以**同时**
                // 表示一个类型和一个对象 —— GCC `machmode.h:97 + 104` 正是
                // ```cpp
                // enum mode_class { MODE_CLASSES, MAX_MODE_CLASS };
                // extern const unsigned char mode_class[NUM_MACHINE_MODES];
                // #define GET_MODE_CLASS(MODE) ((enum mode_class) mode_class[MODE])
                // ```
                // `syms[0]` 拿的是「先登记的那一个」, 于是**类型名把同名对象遮住了**,
                // 值上下文报 `identifier 'mode_class' is not a value (类别 enum)` ——
                // 实测这是 25/34 generator TU 在 D216 之后的首错, 而 `GET_MODE_CLASS`
                // 系宏与 `includes_p` 一类的 inline 函数展开进几乎每一个 cc1plus TU。
                // 规则本身分 namespaces: **值上下文**要挑可当值用的实体 (对象/函数/
                // 枚举量/字段), 类型上下文才挑类型名 (走 `convert_type` 那一侧, 不经这里)。
                // 一个可值用的实体都没有时**保留原样** (`syms[0]`), 让下面那条
                // 点名类别的诊断照旧生效 —— 类型名被当值用仍是硬错, 不许静默通过。
                let sym = self.select_value_symbol(&syms).unwrap_or(syms[0]);
                let sym_info = self
                    .get_symbol(sym)
                    .ok_or_else(|| "symbol not found".to_string())?;
                let kind = sym_info.kind;
                let ty = sym_info.ty.clone();
                // [class.static.data]: 类内带初值的整型/布尔 `static const` /
                // `constexpr` 成员是编译期常量, 从未分配存储 —— 成员函数体里的
                // **非限定裸名** `K` 与限定名 `C::K` 同源, 都必须折成字面量, 不能
                // 走下面 `Field -> this->field` 分支去读不存在的存储 (否则读到栈
                // 垃圾)。与 4875 行的限定访问路径共用 `class_const_value`。
                if matches!(kind, CxxSymbolKind::Field | CxxSymbolKind::Variable) {
                    if let Some(v) = self.class_const_value(sym) {
                        return Ok(self.const_int_expr(v));
                    }
                }
                let expr_kind = match kind {
                    CxxSymbolKind::Variable => HirExprKind::Local(sym),
                    CxxSymbolKind::EnumConstant => self.enum_constant_expr_kind(sym),
                    CxxSymbolKind::Field => {
                        // 成员函数体内裸字段名等价于 this->field
                        let this_id = self.build_expr(&CppExpr::This)?;
                        let this_class = self
                            .current_class
                            .ok_or_else(|| "field used outside member function".to_string())?;
                        // 字段若属于基类, 经 this-adjust 对齐到基类子对象
                        let object_expr =
                            self.adjust_pointer_to_member_base(this_id, sym, this_class)?;
                        HirExprKind::FieldAccess {
                            object: object_expr,
                            field: sym,
                        }
                    },
                    CxxSymbolKind::Function => HirExprKind::Global(sym),
                    CxxSymbolKind::Method => HirExprKind::Global(sym),
                    // 诊断必须**说清是哪一处**用到的这个名字: 真实头文件里同一个类名
                    // 可能在几十个点出现, 只给 "is not a value" 等于让人去猜 (实测调查
                    // `wide-int.h` 的这条墙时, 因为没有位置信息只能整文件二分)。
                    // 带上符号的**类别** (类型名被当值用 = 声明位没认出它是 typedef)
                    // 与包围它的函数/类, 一条消息就能定位。
                    _ => {
                        let kind_name = match kind {
                            CxxSymbolKind::Class => "class",
                            CxxSymbolKind::TypeAlias => "typedef",
                            CxxSymbolKind::Enum => "enum",
                            CxxSymbolKind::Namespace => "namespace",
                            other => {
                                let _ = other;
                                "other"
                            },
                        };
                        let site = self
                            .current_fn_sym
                            .and_then(|s| self.get_symbol(s).map(|x| x.name.clone()))
                            .or_else(|| {
                                self.current_class
                                    .and_then(|c| self.get_symbol(c.as_symbol()))
                                    .map(|x| x.name.clone())
                            })
                            .unwrap_or_else(|| "<global>".to_string());
                        return Err(format!(
                            "identifier '{}' is not a value (它登记的类别是 {}; 使用点: {})",
                            name, kind_name, site
                        ));
                    },
                };
                Ok(self.add_expr(expr_kind, ty))
            },
            CppExpr::Member(obj, name) => {
                // [basic.lookup.qual]: `Cls::m` 是**限定名**, 不是对某个对象的成员访问。
                // 模板单态化把 `is_pointer<int*>::value` 的类名换成实例名后, 这里收到的
                // 就是 `Member(Ident("__dcc_template_is_pointer_p_int"), "value")`;
                // 以前照普通成员访问去构造左值, 于是报 `identifier ... is not a value`。
                // D196: 左侧不再限定为单段 `Ident` —— 带命名空间前缀的
                // `wi::int_traits<...>::is_sign_extended` (GCC `wide-int.h:835`) 与
                // 嵌套类 `Outer::Inner::value` 走同一座桥 (取值真源仍是
                // `class_constant_member`, 含基类链)。够不着限定常量时原样落回
                // 下面的普通成员访问 (`class_symbol_of_qualifier` 对非名字链返回
                // `None`, 因此不需要额外的形状守卫)。
                if let Some(expr) = self.qualified_class_constant_expr(obj, name) {
                    return Ok(expr);
                }
                // D202 [class.static]/2: 限定符是类 (经实例名或 typedef 别名到达都算),
                // 成员是 static 成员 ⇒ 这是限定名访问, 不是对象成员访问 —— 必须在
                // `build_expr(obj)` 之前判掉, 否则类名会被当值求左值。
                if let Some((sym, ty)) = self.static_member_via_class_qualifier(obj, name) {
                    let cls = self
                        .class_symbol_of_qualifier(obj)
                        .ok_or_else(|| "class qualifier disappeared".to_string())?;
                    self.check_member_access(sym, name, Some(ClassId::from(cls)))?;
                    return Ok(self.add_expr(HirExprKind::Global(sym), ty));
                }
                let obj_id = self.build_expr(obj)?;
                let obj_ty = self.hir.exprs[obj_id.0].ty.clone();
                // 先对引用类型做隐式解引用: LValueRef(T) → T, RValueRef(T) → T
                let deref_obj_ty = match obj_ty.clone() {
                    CxxType::LValueRef { to: inner, .. } | CxxType::RValueRef { to: inner, .. } => {
                        *inner
                    },
                    other => other,
                };
                let (class_id, is_pointer) = match &deref_obj_ty {
                    CxxType::Class(id) => (*id, false),
                    CxxType::Pointer { to: t, .. } => match t.as_ref() {
                        CxxType::Class(id) => (*id, true),
                        // Pointer(LValueRef(Class)) — 再解一次
                        CxxType::LValueRef { to: inner, .. }
                        | CxxType::RValueRef { to: inner, .. } => match inner.as_ref() {
                            CxxType::Class(id) => (*id, true),
                            _ => return Err("member access on non-class pointer".into()),
                        },
                        _ => return Err("member access on non-class pointer".into()),
                    },
                    _ => {
                        // 这条硬错原本只说「不是类」, 看不出被访问的对象推导成了什么类型、
                        // 要的是哪个成员、在哪个函数里 —— 而这三件正是下一步唯一的线索
                        // (D199 给 `build_decl` 装打点、D292 给下标装 `index-miss` 同一课)。
                        return Err(format!(
                            "member access on non-class type: 对象是 {}, 要求成员 '{}' (使用点: {})",
                            format!("{:?}", deref_obj_ty),
                            name,
                            self.current_fn_sym
                                .and_then(|sy| self.get_symbol(sy).map(|x| x.name.clone()))
                                .unwrap_or_else(|| "<global>".to_string())
                        ));
                    }
                };
                // 成员访问要求对象类型完整 ([class.member.access]/2):
                // `Incomplete *p; p->x;` 不能默默退化成「无成员」的
                // `member 'x' not found`, 必须报不完整类型错误。
                self.require_complete_type(&CxxType::Class(class_id))?;
                let (syms, ambiguous) = self.lookup_in_class(class_id, name);
                if ambiguous {
                    return Err(format!("ambiguous member '{}'", name));
                }
                if syms.is_empty() {
                    return Err(format!("member '{}' not found", name));
                }
                let field_sym = syms[0];

                // G22: 访问检查 (`class_id` 是对象表达式的静态类类型 = 访问路径的起点)
                self.check_member_access(field_sym, name, Some(class_id))?;

                let field_ty = self
                    .get_symbol(field_sym)
                    .map(|s| s.ty.clone())
                    .unwrap_or(CxxType::Void);
                // 区分字段与方法
                let is_method = matches!(
                    self.get_symbol(field_sym).map(|s| s.kind),
                    Some(CxxSymbolKind::Method)
                );
                // D199 [expr.ref]/4 + [class.static]/2: `E1.name` 里 `name` 是**静态**
                // 成员时, 这条访问的结果就是那个静态实体本身 —— 对象表达式只求值取
                // 副作用, **没有子对象字段可读**。此前这里无条件落 `FieldAccess`, 而
                // static 成员在布局层没有字段槽位, 于是 `ir.rs` 的 W1009
                // (`unknown aggregate member`) 只能**静默读出栈上的垃圾**: 实测
                // `struct A { static constexpr int value = 3; };  A a; a.value` 打
                // `-512893464` (g++ 打 `3`), `template<int N> struct answer { static
                // constexpr int value = N; };  answer<1> a; a.value` 同样打垃圾。
                // 静默错值是本项目红线, 这一条与限定形式 `Cls::name`
                // (上面 `static_member_via_class_qualifier`) 必须是同一口径, 因此
                // 判据与出口都复用那里的同一对真源: 能折成编译期常量就折, 否则发
                // 静态实体的 `Global` 引用。
                if !is_method {
                    let is_static_member = self
                        .get_symbol(field_sym)
                        .map(|s| s.is_static)
                        .unwrap_or(false);
                    if is_static_member {
                        if let Some(v) = self.class_const_value(field_sym) {
                            return Ok(self.const_int_expr(v));
                        }
                        return Ok(self.add_expr(HirExprKind::Global(field_sym), field_ty.clone()));
                    }
                }
                if is_method {
                    // 方法访问：用 MethodRef 保留对象上下文，供 Call 判定是否虚调用
                    let object_expr = if is_pointer {
                        self.adjust_pointer_to_member_base(obj_id, field_sym, class_id)?
                    } else {
                        // 对象调用 obj.method()：取地址后作为 this
                        self.add_expr(
                            HirExprKind::AddressOf(obj_id),
                            CxxType::ptr(Box::new(obj_ty)),
                        )
                    };
                    Ok(self.add_expr(
                        HirExprKind::MethodRef {
                            object: object_expr,
                            method: field_sym,
                        },
                        field_ty,
                    ))
                } else {
                    // 如果成员属于基类，需要做 base cast
                    let object_expr = if is_pointer {
                        self.adjust_pointer_to_member_base(obj_id, field_sym, class_id)?
                    } else {
                        obj_id
                    };
                    Ok(self.add_expr(
                        HirExprKind::FieldAccess {
                            object: object_expr,
                            field: field_sym,
                        },
                        field_ty,
                    ))
                }
            },
            CppExpr::PtrMember(obj, name) => {
                // obj->member 等价于 (*obj).member
                let deref = CppExpr::UnaryOp(UnaryOpKind::Deref, obj.clone());
                let deref_expr = CppExpr::Member(Box::new(deref), name.clone());
                self.build_expr(&deref_expr)
            },
            CppExpr::Call(callee, args) => {
                // 函数式构造 `T(args...)`: callee 解析为类名时走临时量构造路径
                if let CppExpr::Ident(name) = callee.as_ref() {
                    if let Some(class_sym) = self.resolve_class_symbol(name) {
                        return self.build_class_temporary(class_sym, args);
                    }
                    // [expr.type.conv]/2: 函数式 cast 到 typedef / alias 的非类别型
                    // (`uint64_t` / `int` / ...), 与 `(T)x` 等价。之前 callee 走
                    // `build_expr(Ident(T))` 报 `identifier 'T' is not a value`,
                    // libcpp 的 `location_t LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES
                    // = location_t(1342177280)<<31;` 卡在这。仅对已知类型名生效
                    // (未知裸名 convert_type 仍 Err, 不干扰下方重载解析)。
                    if let Ok(ty) = self.convert_type(&MangleType::Class(name.clone())) {
                        // D212: 「callee 是个类型」之后的全部语义收进唯一出口
                        // [`Self::functional_cast_or_temporary`] —— 限定形 (`outer::l(v)`)
                        // 与裸名形 (`l(v)`) 因此必然落在同一条路径上。
                        return self.functional_cast_or_temporary(ty, args, name);
                    }
                }
                // `ns::T(args...)` / `Outer::Inner(args...)`: 限定形式的临时量构造
                if let CppExpr::QualifiedAccess(path, name) = callee.as_ref() {
                    if let Some(class_sym) = self.resolve_qualified_class_symbol(path, name) {
                        return self.build_class_temporary(class_sym, args);
                    }
                    // D212 (G3): 限定名的**类型成员**同样是 [expr.type.conv]/2 的
                    // 函数式转换 / 临时量构造: `struct outer { typedef long l; };`
                    // 里的 `outer::l (v)` 此前一路走到 `build_expr(QualifiedAccess)`,
                    // 只得到 `'l' is a type, not a value` —— 因为这条规则过去**只**写在
                    // 上面的裸名分支里。这里问的是同一个真源
                    // [`Self::resolve_nested_type_name`] (与 `convert_type` 的
                    // `Class(限定名)` 臂同一个「类作用域里的类型名」判据), 拿到类型后
                    // 交回同一个出口, 于是裸名与限定名两形不可能各得一套语义。
                    if !path.is_empty() {
                        if let Some(ty) =
                            self.resolve_nested_type_name(path.join("::").as_str(), name)
                        {
                            let joined = format!("{}::{}", path.join("::"), name);
                            return self.functional_cast_or_temporary(ty, args, &joined);
                        }
                    }
                }
                // `Box<int>(3, 4)`: [expr.type.conv]/2 的 **template-id** 形式函数式
                // 构造。`TemplateIdent` 臂把实参表整个丢掉、只按短名找值
                // (`let _ = args`), 于是它匹配到同名的函数模板候选, lower 再单态化出
                // `__dcc_tplfn_Box_0_int` —— 一个定义侧从来不会发出的符号
                // (`tests/fixtures/cpp_abi_template/d202_qualified_static_member.cpp`
                // 的 `Box<int>(3, 4)`)。这里先问「这个 template-id 是不是一个类」,
                // 走 [`Self::template_instance_class_symbols`] 这座唯一的桥; 与
                // `boxed(3, 4)` (指向同一实例的别名) 因此必然落在同一个构造器上。
                if let CppExpr::TemplateIdent {
                    name: tpl_name,
                    args: tpl_args,
                } = callee.as_ref()
                {
                    if let Some(class_sym) = self
                        .template_instance_class_symbols(tpl_name, tpl_args)
                        .into_iter()
                        .next()
                    {
                        return self.build_class_temporary(class_sym, args);
                    }
                }
                // 被调名解析失败时先试纯 ADL: 非限定名在普通作用域查找里不存在,
                // 但可能存在于实参类型所属命名空间 ([basic.lookup.argdep])。
                // 做成「普通解析失败后的回落」而不是前置判断: 保留普通解析里的
                // 全部 fallback (builtins / 后声明名字 / modules 注入), 且无候选时
                // 原样报出原本的诊断, 不会把「本来能编」的 TU 弄成失败。
                // 实参先建好再分叉: 关联命名空间由实参**类型**确定, 而 sema 里
                // 类型只有建过节点才有; 重复建会双份登记临时量析构, 不能接受。
                let callee_attempt = self.build_expr(callee);
                let mut hir_args = Vec::new();
                for arg in args {
                    hir_args.push(self.build_expr(arg)?);
                }
                let callee_id = match callee_attempt {
                    Ok(id) => id,
                    Err(e) => {
                        // D286: 实参此刻已经建好 —— 这正是 D270 在被调表达式位置上
                        // 缺的那块信息。类作用域的静态成员**重载集**在这里做真正的
                        // 可行性决议 (判据与不猜的理由见该函数)。选中就用它当被调节点,
                        // 选不出仍走下面的 ADL 回落并原样报出 `e`。
                        if let Some(id) = self.static_member_overload_from_args(callee, &hir_args)
                        {
                            id
                        } else {
                            return match self.adl_call_from_built_args(callee, hir_args) {
                                Some(res) => res,
                                None => Err(e),
                            };
                        }
                    },
                };
                let callee_ty = self.hir.exprs[callee_id.0].ty.clone();
                // 直接调用的实参按被调函数类型做隐式转换 (`f(&derived)` 里
                // `Derived* -> Base*` 必须调到基子对象)。
                if matches!(callee_ty, CxxType::Function { .. }) {
                    hir_args = self.coerce_args_to_signature(hir_args, &callee_ty, false)?;
                }

                // Try ADL if callee is an identifier
                let adl_candidates = if let CppExpr::Ident(name) = callee.as_ref() {
                    // Extract argument types and perform ADL lookup
                    let arg_types: Vec<&CxxType> =
                        hir_args.iter().map(|id| &self.hir.exprs[id.0].ty).collect();

                    // Collect namespaces from argument types
                    let mut all_namespaces = Vec::new();
                    for arg_ty in &arg_types {
                        all_namespaces.extend(self.adl_namespaces_for_type(arg_ty));
                    }

                    // Deduplicate namespaces
                    all_namespaces.sort();
                    all_namespaces.dedup();

                    // For now, try current scope + parent scopes for ADL
                    // TODO: Full namespace traversal when ClassTable integration complete
                    if !all_namespaces.is_empty() {
                        // Perform lookup in each collected namespace
                        let mut candidates = Vec::new();
                        for ns in &all_namespaces {
                            // Try to resolve namespace path and look up symbol
                            if let Some(ns_scope) = self.find_namespace_scope(ns) {
                                let results = self.lookup_qualified(ns_scope, name);
                                for sym in results {
                                    if let Some(s) = self.get_symbol(sym) {
                                        if matches!(
                                            s.kind,
                                            CxxSymbolKind::Function | CxxSymbolKind::Method
                                        ) {
                                            candidates.push(sym);
                                        }
                                    }
                                }
                            }
                        }
                        if !candidates.is_empty() {
                            Some(candidates)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                // If ADL found candidates, use them instead of regular resolution
                let (hir_callee, ret_ty) = if let Some(adl_syms) = adl_candidates {
                    // ADL 候选集也要做重载选定: 以前直接拿第一个, 同一名字有多个
                    // 重载时 (常见的 `operator+` / `begin`/`end` 兄弟) 会调错实现。
                    let adl_arg_tys = self.arg_type_list(&hir_args);
                    let adl_arg_is_lvalue = self.arg_is_lvalue_list(&hir_args);
                    let best_match = self
                        .pick_best_candidate(&adl_syms, &adl_arg_tys, &adl_arg_is_lvalue)
                        .unwrap_or(adl_syms[0]);
                    if let Some(sym_info) = self.get_symbol(best_match) {
                        let ret = match &sym_info.ty {
                            CxxType::Function { ret, .. } => *ret.clone(),
                            _ => CxxType::Void,
                        };
                        (HirCallee::Direct(best_match), ret)
                    } else {
                        (HirCallee::Direct(best_match), CxxType::Void)
                    }
                } else {
                    // Fallback to normal call resolution
                    // 先 clone callee kind, 避免分支内再借 self 时冲突
                    let callee_kind = self.hir.exprs[callee_id.0].kind.clone();
                    match &callee_kind {
                        HirExprKind::Global(sym) => {
                            let mut ret = match &callee_ty {
                                CxxType::Function { ret, .. } => *ret.clone(),
                                _ => CxxType::Void,
                            };
                            // 成员函数体内裸名字调用本类 (含基类) 方法等价于
                            // `this->m()`: 隐式补 this 实参, 虚函数走 vtable 派发.
                            // (lookup_unqualified 沿作用域链会命中类作用域的
                            //  Method 符号, 此前直接按 Direct 发射导致 lower_ir
                            //  报 "member function call missing this argument".)
                            // 静态成员函数虽 `kind==Method` 但无 `this`, 不能
                            // 隐式补 this (否则对不属于当前类的成员做 base-adjust
                            // 会误报 `member does not belong to this class hierarchy`)。
                            let is_static_callee =
                                self.get_symbol(*sym).is_some_and(|s| s.is_static);
                            let is_member_call = matches!(
                                self.get_symbol(*sym).map(|s| s.kind),
                                Some(CxxSymbolKind::Method)
                            ) && !is_static_callee
                                && self.current_class.is_some();
                            if is_member_call {
                                // 隐式 this 支的「裸名 → 他类成员」是本站的病灶:
                                // 名字被展平成 `operatoreq` 之后, 普通作用域查找可能
                                // 命中**另一个类**的同名运算符, 而下游只看「成员属于
                                // 这棵树吗」, 报出来的是一句没有名字的
                                // `member does not belong to this class hierarchy`。
                                // 这里把「哪个书写名、选中了哪枚符号、它登记在哪个类、
                                // 当前类是谁」一次打全。
                                if std::env::var_os("DCC_SEMA_TRACE").is_some() {
                                    let written = match callee.as_ref() {
                                        CppExpr::Ident(n) => n.clone(),
                                        other => format!("<{other:?}>"),
                                    };
                                    let (sname, sowner) = self
                                        .get_symbol(*sym)
                                        .map(|s| {
                                            (
                                                s.name.clone(),
                                                s.owner
                                                    .map(|o| {
                                                        self.qualified_class_name(ClassId::from(o))
                                                    })
                                                    .unwrap_or_else(|| "<无 owner>".to_string()),
                                            )
                                        })
                                        .unwrap_or_default();
                                    eprintln!(
                                        "[sema-trace] implicit-this written={written} sym={sname} \
                                         owner={sowner} cur_class={}",
                                        self.current_class
                                            .map(|c| self.qualified_class_name(c))
                                            .unwrap_or_else(|| "<无>".to_string())
                                    );
                                }
                                // [class.member.lookup]/1 + [expr.ref]: 隐式 this
                                // 必须是**成员所属子对象**的指针, 不是最派生对象首
                                // 地址。`lookup_in_class` 沿基类链命中的方法属于基类,
                                // 其函数体按基类布局访问 `this->field`, 故:
                                //   - 非虚基 → BaseCast (编译期常量偏移)
                                //   - 虚基   → VBaseAdjust (vbtable 运行期偏移)
                                // 缺这一步时实测: `C : A, B` 里裸调 `b1()` 把 B::y
                                // 读成 A::x (dcc 47 / g++ 43), 虚基 `vf()` 读到 0。
                                // 本类自有方法时 member_base == current_class,
                                // `adjust_pointer_to_member_base` 原样返回, 无额外开销。
                                let this_class =
                                    self.current_class.expect("is_member_call 已保证在类内");
                                let this_raw = self.build_expr(&CppExpr::This)?;
                                let this_expr =
                                    self.adjust_pointer_to_member_base(this_raw, *sym, this_class)?;
                                // 与 `obj.f()` 同一套重载选定: 裸调 `f()` 命中的只是
                                // 重载集的第一个候选, 这里按实参类型 + `this` 的 cv
                                // 重新选定 (`const` 成员函数体内裸调必须选 `f() const`)。
                                let arg_tys: Vec<CxxType> = hir_args
                                    .iter()
                                    .filter_map(|id| self.hir.exprs.get(id.0).map(|e| e.ty.clone()))
                                    .collect();
                                let arg_is_lvalue = self.arg_is_lvalue_list(&hir_args);
                                let method_sym = self.refine_method_overload(
                                    *sym,
                                    &arg_tys,
                                    &arg_is_lvalue,
                                    this_expr,
                                );
                                if method_sym != *sym {
                                    ret = match self.get_symbol(method_sym).map(|x| &x.ty) {
                                        Some(CxxType::Function { ret, .. }) => *ret.clone(),
                                        _ => ret,
                                    };
                                }
                                let virtual_slot = self.get_virtual_slot(method_sym);
                                let callee = match virtual_slot {
                                    Some(slot) => HirCallee::Virtual {
                                        method: method_sym,
                                        slot,
                                        this_adjust: Default::default(),
                                    },
                                    None => HirCallee::Direct(method_sym),
                                };
                                let mut full_args = Vec::with_capacity(hir_args.len() + 1);
                                full_args.push(this_expr);
                                full_args.extend(hir_args);
                                hir_args = full_args;
                                (callee, ret)
                            } else {
                                // 自由函数: 名字 lookup 拿到的只是重载集的第一个
                                // 候选, 按实参类型重选 (`f(1.0)` 必须选 `f(double)`)。
                                let arg_tys = self.arg_type_list(&hir_args);
                                let arg_is_lvalue = self.arg_is_lvalue_list(&hir_args);
                                let picked = self.refine_free_function_overload(
                                    *sym,
                                    &arg_tys,
                                    &arg_is_lvalue,
                                );
                                let ret_ty = if picked != *sym {
                                    match self.get_symbol(picked).map(|x| &x.ty) {
                                        Some(CxxType::Function { ret: r, .. }) => (**r).clone(),
                                        _ => ret,
                                    }
                                } else {
                                    ret
                                };
                                (HirCallee::Direct(picked), ret_ty)
                            }
                        },
                        HirExprKind::MethodRef { object, method } => {
                            let ret = match &callee_ty {
                                CxxType::Function { ret, .. } => *ret.clone(),
                                _ => CxxType::Void,
                            };
                            let object_expr = *object;
                            // 重载选定: 成员访问只能按名字拿第一个候选, 此处
                            // 实参已建好, 按参数类型序列在同名重载集里重选。
                            let arg_tys: Vec<CxxType> = hir_args
                                .iter()
                                .filter_map(|id| self.hir.exprs.get(id.0).map(|e| e.ty.clone()))
                                .collect();
                            let arg_is_lvalue = self.arg_is_lvalue_list(&hir_args);
                            let method_sym = self.refine_method_overload(
                                *method,
                                &arg_tys,
                                &arg_is_lvalue,
                                object_expr,
                            );
                            // 重载换了候选后返回类型也可能不同
                            let ret = match self.get_symbol(method_sym).map(|s| &s.ty) {
                                Some(CxxType::Function { ret, .. }) => *ret.clone(),
                                _ => ret,
                            };
                            let virtual_slot = self.get_virtual_slot(method_sym);
                            let callee = if let Some(slot) = virtual_slot {
                                HirCallee::Virtual {
                                    method: method_sym,
                                    slot,
                                    this_adjust: Default::default(),
                                }
                            } else {
                                HirCallee::Direct(method_sym)
                            };
                            let object_ty = self.hir.exprs[object_expr.0].ty.clone();
                            let object_for_this = match &object_ty {
                                CxxType::Class(_) => self.add_expr(
                                    HirExprKind::AddressOf(object_expr),
                                    CxxType::ptr(Box::new(object_ty)),
                                ),
                                CxxType::LValueRef { to: inner, .. }
                                | CxxType::RValueRef { to: inner, .. } => match inner.as_ref() {
                                    CxxType::Class(_) => self.add_expr(
                                        HirExprKind::AddressOf(object_expr),
                                        CxxType::ptr(inner.clone()),
                                    ),
                                    _ => object_expr,
                                },
                                _ => object_expr,
                            };
                            let mut full_args = Vec::with_capacity(hir_args.len() + 1);
                            full_args.push(object_for_this);
                            full_args.extend(hir_args);
                            hir_args = full_args;
                            (callee, ret)
                        },
                        // 函数指针调用: `Local` 的 `fp(args)` 与其余任意 callee
                        // 形态的 `(*fp)(args)` 走同一判据 —— 返回类型从 callee 的
                        // 函数类型取 (旧这里 catch-all 直接给 `Void`, `int (*fp)(void)`
                        // 的调用点因此丢失返回值)。
                        _ => {
                            let ret = callee_ty.callee_return_type();
                            (HirCallee::Indirect(callee_id), ret)
                        },
                    }
                };
                let call_id = self.add_expr(
                    HirExprKind::Call {
                        callee: hir_callee,
                        args: hir_args,
                    },
                    ret_ty,
                );
                Ok(call_id)
            },
            CppExpr::BinOp(op, lhs, rhs) => {
                use BinOpKind::*;
                let lhs_id = self.build_expr(lhs)?;
                let rhs_id = self.build_expr(rhs)?;
                let lhs_ty = self.hir.exprs[lhs_id.0].ty.clone();
                let rhs_ty = self.hir.exprs[rhs_id.0].ty.clone();
                // 运算符重载优先于内建运算: 只要有一侧是类/枚举类型, 先找
                // `operator<op>` 候选; 没找到则回退到内建语义.
                if matches!(
                    op,
                    Add | Sub
                        | Mul
                        | Div
                        | Mod
                        | EqEq
                        | Ne
                        | Lt
                        | Le
                        | Gt
                        | Ge
                        | Shl
                        | Shr
                        | And
                        | Or
                        | Xor
                        | Index
                        | AddAssign
                        | SubAssign
                        | MulAssign
                        | DivAssign
                        | ModAssign
                        | ShlAssign
                        | ShrAssign
                        | AndAssign
                        | OrAssign
                        | XorAssign
                ) {
                    if let Some(call) = self.try_binary_operator_overload(*op, lhs_id, rhs_id)? {
                        return Ok(call);
                    }
                }
                match op {
                    Assign => Ok(self.add_expr(
                        HirExprKind::Assign {
                            lhs: lhs_id,
                            rhs: rhs_id,
                        },
                        lhs_ty,
                    )),
                    AddAssign | SubAssign | MulAssign | DivAssign | ModAssign | ShlAssign
                    | ShrAssign | AndAssign | OrAssign | XorAssign => {
                        let bin_op = match op {
                            AddAssign => BinaryOp::Add,
                            SubAssign => BinaryOp::Sub,
                            MulAssign => BinaryOp::Mul,
                            DivAssign => BinaryOp::Div,
                            ModAssign => BinaryOp::Rem,
                            ShlAssign => BinaryOp::Shl,
                            ShrAssign => BinaryOp::Shr,
                            AndAssign => BinaryOp::BitAnd,
                            OrAssign => BinaryOp::BitOr,
                            XorAssign => BinaryOp::BitXor,
                            _ => unreachable!(),
                        };
                        Ok(self.add_expr(
                            HirExprKind::CompoundAssign {
                                op: bin_op,
                                lhs: lhs_id,
                                rhs: rhs_id,
                            },
                            lhs_ty,
                        ))
                    },
                    Index => {
                        // a[b]: 数组 / 指针下标访问。结果类型 = 元素类型。
                        // 保留独立的 Index 节点 (而不是降级成 *(a+b))，
                        // 这样 lower_ir 能精确生成 IndexLoad/IndexStore 并
                        // 带上元素的 volatile 属性。
                        // D96: 一元 `*` / `->` 早已按 [expr.unary.op]/1 剥一层引用
                        // (`classify_deref_base`), 下标同理: `H *const &r; r[i];` 与
                        // `p[i]` 同义。曾经不剥是因为下标基数的「值」在降级里被当成
                        // 「左值地址」(§0.3 D80, 纯 C `int **pp; (*pp)[i];` 即命中) ——
                        // D80 修完后该前提消失, 本站放开类型侧, 并在 `lower_ir` 侧用
                        // 与 D79 `deref_base_pointer_value` 同一张 `deref_base_form`
                        // 窄门控守住取值: 只 `Local` (具名 / 形参引用) 与 `Call`
                        // (返回引用的调用) 已坐实给指针**值**; `Global` / 引用数据成员
                        // 仍 `Unclassified` → 干净拒绝, 绝不把旧的拒绝换成静默错值。
                        // 只剥一层 ([dcl.ref]/9 引用折叠保证 HIR 无两层引用, 与
                        // `classify_deref_base` 同口径)。
                        let elem_ty = match lhs_ty.remove_reference() {
                            CxxType::Array(inner, _) => *inner.clone(),
                            CxxType::Pointer { to: inner, .. } => *inner.clone(),
                            _ => return Err("subscripted value is not an array or pointer".into()),
                        };
                        Ok(self.add_expr(
                            HirExprKind::Index {
                                array: lhs_id,
                                index: rhs_id,
                            },
                            elem_ty,
                        ))
                    },
                    _ => {
                        let bin_op = match op {
                            Add => BinaryOp::Add,
                            Sub => BinaryOp::Sub,
                            Mul => BinaryOp::Mul,
                            Div => BinaryOp::Div,
                            Mod => BinaryOp::Rem,
                            EqEq => BinaryOp::Eq,
                            Ne => BinaryOp::Ne,
                            Lt => BinaryOp::Lt,
                            Le => BinaryOp::Le,
                            Gt => BinaryOp::Gt,
                            Ge => BinaryOp::Ge,
                            And => BinaryOp::BitAnd,
                            Or => BinaryOp::BitOr,
                            Xor => BinaryOp::BitXor,
                            Shl => BinaryOp::Shl,
                            Shr => BinaryOp::Shr,
                            LAnd => BinaryOp::LogicalAnd,
                            LOr => BinaryOp::LogicalOr,
                            _ => return Err("unsupported binary operator".into()),
                        };
                        // 结果类型按标准算, 不能拿「左操作数类型」凑: 见
                        // [`CxxType::usual_arith_type`] 的记录 (旧写法把
                        // `d < 0.4` 标成 double, 赋值处多插一条 double→int 转换,
                        // 把已算好的 0/1 盖掉)。
                        let result_ty = match bin_op {
                            // [expr.rel] / [expr.eq] / [expr.log.and]: 结果是 `int`
                            BinaryOp::Eq
                            | BinaryOp::Ne
                            | BinaryOp::Lt
                            | BinaryOp::Le
                            | BinaryOp::Gt
                            | BinaryOp::Ge
                            | BinaryOp::LogicalAnd
                            | BinaryOp::LogicalOr => CxxType::relational_result_type(),
                            // [expr.shift]: 结果 = 左操作数提升后的类型
                            BinaryOp::Shl | BinaryOp::Shr => lhs_ty.clone(),
                            // [expr.arith.conv]: 通常算术转换的复合类型。
                            // `None` = 至少一侧不是内建标量 (指针算术、枚举等),
                            // 保持原有口径以左操作数记账。
                            // D79: 「原有口径」在基数是引用时会把结果记成
                            // `LValueRef(Pointer(..))` —— 而 [expr.add] 的结果是
                            // **prvalue 指针**，永远不会是引用。实测
                            // `int *const &r; *(r + i)` 里 `r + i` 被记成引用，
                            // 下层的「按引用类型补一次间接读」就会多 load 一层而
                            // 段错误 —— 剔掉这一层，让类型记账与值类别一致。
                            _ => match lhs_ty.usual_arith_type(&rhs_ty) {
                                Some(ty) => ty,
                                None => {
                                    let base = lhs_ty.remove_reference();
                                    if matches!(base, CxxType::Pointer { .. } | CxxType::Array(..))
                                    {
                                        base.clone()
                                    } else {
                                        lhs_ty.clone()
                                    }
                                },
                            },
                        };
                        Ok(self.add_expr(
                            HirExprKind::BinaryOp {
                                op: bin_op,
                                lhs: lhs_id,
                                rhs: rhs_id,
                            },
                            result_ty,
                        ))
                    },
                }
            },
            CppExpr::UnaryOp(op, operand) => {
                let operand_id = self.build_expr(operand)?;
                // 类类型的一元运算符必须先走重载分发, 否则 `*it` 会被当成
                // 内建解引用 (见 try_unary_operator_overload)。
                if let Some(call) = self.try_unary_operator_overload(op, operand_id)? {
                    return Ok(call);
                }
                let operand_ty = self.hir.exprs[operand_id.0].ty.clone();
                let unary_op = match op {
                    UnaryOpKind::Neg => UnaryOp::Minus,
                    UnaryOpKind::Not => UnaryOp::BitNot,
                    UnaryOpKind::Plus => UnaryOp::Plus,
                    UnaryOpKind::LNot => UnaryOp::LogicalNot,
                    UnaryOpKind::PreInc => UnaryOp::PreInc,
                    UnaryOpKind::PreDec => UnaryOp::PreDec,
                    UnaryOpKind::PostInc => UnaryOp::PostInc,
                    UnaryOpKind::PostDec => UnaryOp::PostDec,
                    UnaryOpKind::Deref => UnaryOp::Deref,
                };
                let result_ty = match op {
                    // D79: 剥引用层后分类基数, 规则单一真源在 `classify_deref_base`;
                    // 只剥**类型**, 不另发第二个 `Deref` 节点。
                    UnaryOpKind::Deref => match classify_deref_base(&operand_ty) {
                        DerefBase::Pointer(t) => t,
                        // [expr.unary.op]: 数组操作数先衰减成指针, 所以 `*g` 等价
                        // `g[0]`。直接当作指针解引用会报 "dereference of
                        // non-pointer type" (`sizeof(*g)` / `int x = *g;` 同死),
                        // 这里按同构的 Index 节点发射, 下标路径已能处理
                        // 全局数组基址。
                        DerefBase::Array(elem) => {
                            let idx = self.add_expr(
                                HirExprKind::IntLiteral(0),
                                CxxType::Integer {
                                    bits: 32,
                                    signed: true,
                                },
                            );
                            return Ok(self.add_expr(
                                HirExprKind::Index {
                                    array: operand_id,
                                    index: idx,
                                },
                                elem,
                            ));
                        },
                        DerefBase::NotDereferenceable => {
                            // 诊断文本逐字不变 (docs 里的首错链、probe 对照器都靠它)。
                            let diag = format!(
                                "dereference of non-pointer type [DIAG ty={:?} operand={:?} fn={:?}]",
                                operand_ty, &**operand, self.current_fn_sym
                            );
                            return Err(diag);
                        },
                    },
                    _ => operand_ty,
                };
                Ok(self.add_expr(
                    HirExprKind::UnaryOp {
                        op: unary_op,
                        operand: operand_id,
                    },
                    result_ty,
                ))
            },
            CppExpr::AddrOf(operand) => {
                let operand_id = self.build_expr(operand)?;
                let operand_ty = self.hir.exprs[operand_id.0].ty.clone();
                // `&a[i]` 等价于 `a + i` (两边各求值一次, 副作用顺序不变)。
                // 保留成 AddressOf(Index) 时降级层没有这种节点形态的地址支持
                // (`address of complex expression`), 而下标算术 `g+3-g` 早已
                // 按元素宽度正确折成字节偏移 —— 在 HIR 构造点就改写成加法,
                // 让取元素地址与指针减法共用同一条已验证的路径。
                // 只匹配**内建** Index: 重载 `operator[]` 走 Call 分支, 它的
                // 结果本来就是引用, AddressOf 在 ABI 层是恒等。
                if let HirExprKind::Index { array, index } = self.hir.exprs[operand_id.0].kind {
                    let array_ty = self.hir.exprs[array.0].ty.clone();
                    let ptr_ty = match &array_ty {
                        CxxType::Array(inner, _) => CxxType::ptr(Box::new((**inner).clone())),
                        _ => array_ty.clone(),
                    };
                    return Ok(self.add_expr(
                        HirExprKind::BinaryOp {
                            op: BinaryOp::Add,
                            lhs: array,
                            rhs: index,
                        },
                        ptr_ty,
                    ));
                }
                Ok(self.add_expr(
                    HirExprKind::AddressOf(operand_id),
                    CxxType::ptr(Box::new(operand_ty)),
                ))
            },
            CppExpr::Ref(operand) => {
                // 引用表达式 - 简化为 AddressOf
                let operand_id = self.build_expr(operand)?;
                let operand_ty = self.hir.exprs[operand_id.0].ty.clone();
                Ok(self.add_expr(
                    HirExprKind::AddressOf(operand_id),
                    CxxType::ptr(Box::new(operand_ty)),
                ))
            },
            CppExpr::Cast(ty, expr) => {
                let target = self.convert_type(ty)?;
                let expr_id = self.build_expr(expr)?;
                // 类指针上转型 (Derived* -> Base*): 必须按 ABI 做 this-adjust。
                // 非虚基走固定偏移 (BaseCast), 虚基的偏移存在 vbtable 里
                // (运期值), 必须走 VBaseAdjust。不能当成普通位转。
                if let Some(adj) = self.class_pointer_upcast(expr_id, &target)? {
                    return Ok(adj);
                }
                Ok(self.add_expr(
                    HirExprKind::Cast {
                        expr: expr_id,
                        target: target.clone(),
                        kind: CastKind::Static,
                    },
                    target,
                ))
            },
            CppExpr::TypeidType(ty) => {
                // typeid(T): 静态类型的 type_info 引用
                let cxx_ty = self.convert_type(ty)?;
                // typeid(T) 要求 T 完整 ([typeinfo]/4)。
                self.require_complete_type(&cxx_ty)?;
                match cxx_ty {
                    CxxType::Class(class_id) => {
                        let ti_ty = self.typeid_result_type();
                        Ok(self.add_expr(HirExprKind::TypeInfoRef(class_id), ti_ty))
                    },
                    _ => Err("typeid of non-class type not yet supported".to_string()),
                }
            },
            CppExpr::Typeid(expr) => {
                // typeid(expr): 表达式静态类型对应的 type_info;
                // 若静态类型是**多态类** (有虚函数) 的 glvalue, 则按 Itanium ABI
                // 走动态路径 (从对象 vptr 的 typeinfo slot 读), 否则用静态类 RTTI。
                let expr_id = self.build_expr(expr)?;
                let expr_ty = self.hir.exprs[expr_id.0].ty.clone();
                let type_info_ptr = self.typeid_result_type();
                match expr_ty {
                    CxxType::Class(class_id) => {
                        if self.base_has_virtual(class_id) {
                            Ok(self.add_expr(HirExprKind::TypeInfoDyn(expr_id), type_info_ptr))
                        } else {
                            Ok(self.add_expr(HirExprKind::TypeInfoRef(class_id), type_info_ptr))
                        }
                    },
                    CxxType::Pointer { to: inner, .. } => match inner.as_ref() {
                        CxxType::Class(class_id) => {
                            Ok(self.add_expr(HirExprKind::TypeInfoRef(*class_id), type_info_ptr))
                        },
                        _ => Err("typeid of non-class pointer type not yet supported".to_string()),
                    },
                    CxxType::LValueRef { to: inner, .. } | CxxType::RValueRef { to: inner, .. } => {
                        match inner.as_ref() {
                            CxxType::Class(class_id) => {
                                if self.base_has_virtual(*class_id) {
                                    Ok(self
                                        .add_expr(HirExprKind::TypeInfoDyn(expr_id), type_info_ptr))
                                } else {
                                    Ok(self.add_expr(
                                        HirExprKind::TypeInfoRef(*class_id),
                                        type_info_ptr,
                                    ))
                                }
                            },
                            _ => {
                                Err("typeid of non-class reference type not yet supported"
                                    .to_string())
                            },
                        }
                    },
                    _ => Err("typeid of non-class type not yet supported".to_string()),
                }
            },
            CppExpr::DynamicCast { ty, expr } => {
                // dynamic_cast<T>(expr)
                let dst_ty = self.convert_type(ty)?;
                // dynamic_cast 目标类型 (无论指针还是引用形态) 必须完整
                // ([expr.dynamic.cast]): 需要目标类的 typeinfo 参与运行期比对。
                match &dst_ty {
                    CxxType::Pointer { to: inner, .. }
                    | CxxType::LValueRef { to: inner, .. }
                    | CxxType::RValueRef { to: inner, .. } => {
                        self.require_complete_type(inner)?;
                    },
                    other => self.require_complete_type(other)?,
                }
                let expr_id = self.build_expr(expr)?;
                let src_ty = self.hir.exprs[expr_id.0].ty.clone();
                Ok(self.add_expr(
                    HirExprKind::DynamicCast {
                        object: expr_id,
                        src: src_ty,
                        dst: dst_ty.clone(),
                    },
                    dst_ty,
                ))
            },
            CppExpr::Ternary { cond, then, els } => {
                // 三元表达式: cond ? then : els
                // C++ 公共类型规则简化为: 两分支类型相同则用之,
                // 否则取 then 分支类型 (覆盖基础整数/指针字面量场景)
                let cond_id = self.build_expr(cond)?;
                let then_id = self.build_expr(then)?;
                let else_id = self.build_expr(els)?;
                let then_ty = self.hir.exprs[then_id.0].ty.clone();
                // 两支结果相同: 类型不等时也保守取 then 分支类型 (else 侧的
                // 公共类型推导尚未实现), 故不再引入 else_ty 比较。
                let ty = then_ty;
                Ok(self.add_expr(
                    HirExprKind::Conditional {
                        cond: cond_id,
                        then_expr: then_id,
                        else_expr: else_id,
                    },
                    ty,
                ))
            },
            CppExpr::Comma(elems) => {
                // 逗号表达式: 依次求值，返回最后一个
                if elems.is_empty() {
                    return Err("empty comma expression".into());
                }
                let mut last_id = self.build_expr(&elems[0])?;
                for e in &elems[1..] {
                    let rhs_id = self.build_expr(e)?;
                    let rhs_ty = self.hir.exprs[rhs_id.0].ty.clone();
                    last_id = self.add_expr(
                        HirExprKind::Comma {
                            lhs: last_id,
                            rhs: rhs_id,
                        },
                        rhs_ty,
                    );
                }
                Ok(last_id)
            },
            CppExpr::New(ty_str, args) => {
                let ty = self.type_name_to_cxx_type(ty_str)?;
                // new 需要完整类型才能求尺寸与调构 ([expr.new]/4)。
                self.require_complete_type(&ty)?;
                let mut hir_args = Vec::new();
                for a in args {
                    hir_args.push(self.build_expr(a)?);
                }
                let ctor = self.resolve_ctor_for_type(&ty, &hir_args);
                let ret_ty = CxxType::ptr(Box::new(ty.clone()));
                Ok(self.add_expr(
                    HirExprKind::New {
                        ty,
                        args: hir_args,
                        placement: None,
                        is_array: false,
                        ctor,
                    },
                    ret_ty,
                ))
            },
            CppExpr::NewArr { ty, count } => {
                let elem_ty = self.type_name_to_cxx_type(ty)?;
                self.require_complete_type(&elem_ty)?;
                let count_id = self.build_expr(count)?;
                let ret_ty = CxxType::ptr(Box::new(elem_ty.clone()));
                Ok(self.add_expr(
                    HirExprKind::New {
                        ty: elem_ty,
                        args: vec![count_id],
                        placement: None,
                        is_array: true,
                        ctor: None,
                    },
                    ret_ty,
                ))
            },
            CppExpr::PlacementNew { ptr, ty, args } => {
                let elem_ty = self.type_name_to_cxx_type(ty)?;
                self.require_complete_type(&elem_ty)?;
                let ptr_id = self.build_expr(ptr)?;
                let mut hir_args = Vec::new();
                for a in args {
                    hir_args.push(self.build_expr(a)?);
                }
                let ctor = self.resolve_ctor_for_type(&elem_ty, &hir_args);
                let ret_ty = CxxType::ptr(Box::new(elem_ty.clone()));
                Ok(self.add_expr(
                    HirExprKind::New {
                        ty: elem_ty,
                        args: hir_args,
                        placement: Some(vec![ptr_id]),
                        is_array: false,
                        ctor,
                    },
                    ret_ty,
                ))
            },
            CppExpr::Delete(ptr) => {
                let ptr_id = self.build_expr(ptr)?;
                // delete 指向不完整类型的指针是 UB/非法规 ([expr.delete]/4
                // 要求对象类型完整以正确调构)。指针的所指类必须完整。
                if let CxxType::Pointer { to: inner, .. } = &self.hir.exprs[ptr_id.0].ty {
                    if let CxxType::Class(c) = inner.as_ref() {
                        self.require_complete_type(&CxxType::Class(*c))?;
                    }
                }
                let dtor = self.delete_dtor_for(ptr_id);
                Ok(self.add_expr(
                    HirExprKind::Delete {
                        ptr: ptr_id,
                        is_array: false,
                        dtor,
                    },
                    CxxType::Void,
                ))
            },
            CppExpr::DeleteArr(ptr) => {
                let ptr_id = self.build_expr(ptr)?;
                // delete[] 同样要求所指元素类型完整。
                if let CxxType::Pointer { to: inner, .. } = &self.hir.exprs[ptr_id.0].ty {
                    if let CxxType::Class(c) = inner.as_ref() {
                        self.require_complete_type(&CxxType::Class(*c))?;
                    }
                }
                // `delete[]` 要先按逆序逐元素析构 (并读数组 cookie), 未实现;
                // 这里传 `None` 保持旧的「只释放内存」行为。
                Ok(self.add_expr(
                    HirExprKind::Delete {
                        ptr: ptr_id,
                        is_array: true,
                        dtor: None,
                    },
                    CxxType::Void,
                ))
            },
            // D257 [expr.pseudo]: 伪析构调用 `dst->~T ()` / `x.~T ()`
            // (GCC `gcc/vec.h:209` 的 `vec_destruct`, 实测 generator 23/34 TU 榜首)。
            // 与 `delete` 的分界是本质的: 这里**没有释放存储**, 而且对象类型是标量时
            // 连析构都不做 —— 只保证操作数被求职一次 ([expr.pseudo]/5)。
            CppExpr::PseudoDtor { obj, ty, is_arrow } => {
                let obj_id = self.build_expr(obj)?;
                let obj_ty = self.hir.exprs[obj_id.0].ty.clone();
                // 对象类型与 `.`/`->` 成员访问同一判据 ([expr.ref]/4: `->` 先解一层指针)。
                let target = match &obj_ty {
                    CxxType::Pointer { to, .. } if *is_arrow => (**to).clone(),
                    _ => obj_ty.clone(),
                };
                // `~` 之后写的 type-id 必须就是对象的类型 ([expr.pseudo]/1 要求两者相符);
                // 折不出类型的 (写错的名字) 与指针成员形式 `~X::f()` 一律硬错, 不许降级。
                let want = self.convert_type(ty)?;
                let class = match (&want, &target) {
                    (CxxType::Class(a), CxxType::Class(b)) if a == b => *b,
                    (CxxType::Class(_), _) | (_, CxxType::Class(_)) => {
                        return Err(format!(
                            "pseudo-destructor call: named type {:?} does not match object type {:?}",
                            want, target
                        ));
                    },
                    // 标量/枚举对象: 什么都不销毁, 只留操作数的求职。
                    _ => return Ok(obj_id),
                };
                self.require_complete_type(&target)?;
                if !self.class_needs_destruction(class) {
                    // 平凡可析构的类对象: 没有要调的析构函数, 同上只求值。
                    return Ok(obj_id);
                }
                // `.` 形态要的是子对象地址。构造一条 `&obj` 交给**同一条** AddrOf 路径
                // (它已把 `&a[i]` 这类形态改写成指针算术, 直接建 `AddressOf(Index)` 会撞
                // `address of complex expression`); `->` 形态的操作数本身就是地址。
                let place = if *is_arrow {
                    obj_id
                } else {
                    let addr = CppExpr::AddrOf(obj.clone());
                    self.build_expr(&addr)?
                };
                // 显式析构调用是**非虚**的 ([expr.pseudo]/1 调的是所写类型的析构),
                // 所以取 Complete 变体的直接调用, 不借 `delete` 的 vtable 派发。
                Ok(self.add_expr(
                    HirExprKind::Destroy {
                        class,
                        place,
                        variant: crate::cpp::hir::DtorVariant::Complete,
                    },
                    CxxType::Void,
                ))
            },
            CppExpr::InitList(elems) => {
                let mut hir_elems = Vec::new();
                for e in elems {
                    hir_elems.push(self.build_expr(e)?);
                }
                // 简化：用第一个元素的类型作为列表类型（实际应做公共类型推导）
                let target_ty = if let Some(first) = hir_elems.first() {
                    self.hir.exprs[first.0].ty.clone()
                } else {
                    CxxType::Void
                };
                Ok(self.add_expr(
                    HirExprKind::InitList {
                        elems: hir_elems,
                        target_ty: None,
                    },
                    target_ty,
                ))
            },
            CppExpr::TypedInitList { ty, elems } => {
                let target_ty = self.convert_type(ty)?;
                // D199 [expr.type.conv] + [dcl.init.list]/3: `T{a, b}` 出现在**表达式
                // 位置**时与 `T(a, b)` 是同一条语义 —— 构造一个临时对象, 差别只在写法。
                // 因此类别目标一律交回 `build_class_temporary` (函数级临时槽 +
                // `Construct`), 「聚合就逐成员写、有构造就调构造」这套判据只此一份
                // 实现; 实测非模板 `A g(){ return A{7}; }` 与模板 `W<int>{7}` 此前都
                // 只能报 `identifier '...' is not a value`。
                // 非类别目标 (数组 / 标量的带类型列表) 保持下面既有的 InitList 路径。
                if let CxxType::Class(class_id) = target_ty {
                    return self.build_class_temporary(class_id.as_symbol(), elems);
                }
                let mut hir_elems = Vec::new();
                for e in elems {
                    hir_elems.push(self.build_expr(e)?);
                }
                Ok(self.add_expr(
                    HirExprKind::InitList {
                        elems: hir_elems,
                        target_ty: Some(target_ty.clone()),
                    },
                    target_ty,
                ))
            },
            CppExpr::QualifiedAccess(path, name) => {
                // 限定名访问: ns1::ns2::name / Enum::member
                // 首段向外查找, 后续段在已解析作用域内查找
                let mut scope = self.global_scope();
                // D220: 路径最后解析到的**类** (不是它的 scope, 是 ClassId 本身),
                // 因为基类链查询的入口是 ClassId。见下面的 [class.member.lookup] 臂。
                let mut final_class: Option<ClassId> = None;
                for (idx, part) in path.iter().enumerate() {
                    // [basic.lookup.qual] 首段向外查找, 后续段限定在已解析作用域内
                    let syms = self.lookup_qualifier_segment(scope, part, idx == 0);
                    if syms.is_empty() {
                        if std::env::var("DCC_SEMA_TRACE").is_ok() {
                            // 诊断: 这条硬错只给出末段名, 看不出整条限定链与它是在
                            // **哪一个**被构建的声明里失败的 (依赖名未代入 vs 作用域
                            // 真的没有这个名字, 两种修法完全不同)。
                            eprintln!(
                                "[sema-trace] QUALFAIL path=[{}] name={} idx={} in={}",
                                path.join("::"),
                                name,
                                idx,
                                self.current_fn_sym
                                    .and_then(|s| self.get_symbol(s).map(|x| x.name.clone()))
                                    .unwrap_or_else(|| "<global>".to_string())
                            );
                        }
                        return Err(format!("'{}' not found in qualified name", part));
                    }
                    // 找 namespace/class/enum 作为路径段
                    let mut found_scope = None;
                    let mut is_enum = false;
                    for &s in &syms {
                        if let Some(sym) = self.get_symbol(s) {
                            match sym.kind {
                                CxxSymbolKind::Class | CxxSymbolKind::Namespace => {
                                    found_scope = Some(sym.scope);
                                    // D220: 只有**类**才有基类链; 命名空间没有成员继承可言。
                                    if matches!(sym.kind, CxxSymbolKind::Class) {
                                        final_class = Some(ClassId(s.0));
                                    }
                                    break;
                                },
                                // D202 [dcl.typedef]/1 + [basic.lookup.qual]/1: typedef
                                // 名指向类时是**那个类的另一个名字**, 可以作限定符前缀
                                // (`typedef S wide; wide::create(p);`)。作用域取被指向
                                // 的**类符号**的 scope —— 别名符号自己的 scope 是声明处的
                                // 命名空间, 用它会把 `create` 查到隔壁去。
                                CxxSymbolKind::TypeAlias => {
                                    if let CxxType::Class(id) = sym.ty.clone() {
                                        if let Some(c) = self.get_symbol(id.as_symbol()) {
                                            found_scope = Some(c.scope);
                                            // D220: 别名作限定符时基类链属于**被指向的类**。
                                            final_class = Some(id);
                                            break;
                                        }
                                    }
                                },
                                CxxSymbolKind::Enum => {
                                    // enum 成员注册在枚举类型的当前 scope (不是 enum 自己的 scope)
                                    is_enum = true;
                                    break;
                                },
                                _ => {},
                            }
                        }
                    }
                    if is_enum {
                        // scope 保持不变, 继续在当前作用域查枚举常量
                    } else if let Some(s) = found_scope {
                        scope = s;
                    } else {
                        return Err(format!("'{}' is not a class or namespace", part));
                    }
                }
                // 在最终作用域中查找目标名称
                let mut syms = self.lookup_qualified(scope, name);
                if syms.is_empty() && path.is_empty() {
                    // `::memcpy` 等全局内置函数: 与裸名同样的 -fbuiltin 补登记
                    if let Some(sym) = self.declare_builtin_if_known(name) {
                        syms.push(sym);
                    }
                }
                // D220 [class.member.lookup]/1-2: 限定静态成员访问必须沿**基类链**继续找。
                // `lookup_qualified(scope, name)` 只查该类**自己**的成员表, 于是
                // ```cpp
                // struct base { static bool includes_p (int); };
                // struct pod : base { };
                // template<typename T> bool is_a (int m) { return T::includes_p (m); }
                // ```
                // 以 `T = pod` 实例化后报 `'includes_p' not found in qualified name`
                // (实测 /tmp/t55.cpp, g++ 正常; GCC `machmode.h` 的
                // `scalar_int_mode : pod_mode<…>` 一系全靠继承拿 `includes_p`,
                // 这是 D219 之后 25/34 generator TU 的首错)。
                // 查找算法**复用**既有唯一真源 [`Self::lookup_in_class`] —— 它已经实现
                // 「先本类, 再全部基类 (含虚基、逐层)」, 与非限定成员名同一套规则;
                // 不在这里再写一份 BFS/歧义判定, 否则两条链会随时间漂移。
                if syms.is_empty() {
                    if let Some(cid) = final_class {
                        let (inherited, _ambiguous) = self.lookup_in_class(cid, name);
                        syms = inherited;
                    }
                }
                if syms.is_empty() {
                    // 诊断必须带上**整条限定路径**与解析到的类: 只给成员名时, 排查
                    // 只能靠整文件二分 (实测 generator 的 `includes_p` 就是这样)。
                    let resolved_class = final_class
                        .and_then(|cid| self.get_symbol(cid.as_symbol()))
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "<not a class>".to_string());
                    return Err(format!(
                        "'{}' not found in qualified name (完整路径 {}{}, 限定符解析为类别名 '{}')",
                        name,
                        path.join("::"),
                        if path.is_empty() { "" } else { "::" },
                        resolved_class
                    ));
                }
                let sym = syms[0];
                let sym_info = self
                    .get_symbol(sym)
                    .ok_or_else(|| "symbol not found".to_string())?;
                let kind = sym_info.kind;
                let ty = sym_info.ty.clone();
                // [class.static.data] / [dcl.constexpr]: 类内带初值的整型/布尔
                // `static const` / `constexpr` 成员是编译期常量, 从未分配存储 ——
                // 限定访问 `C::K` (以及非限定成员体里的裸名) 必须折成字面量, 不能
                // 退化成 `Global`/`Field` 引用 (否则 lower_ir 读到不存在的存储)。
                // GCC libcpp `rich-location.h` 的
                // `semi_embedded_vec<location_range, STATICALLY_ALLOCATED_RANGES>`
                // 即以类内 `static const int` 作非类型模板实参。
                if matches!(kind, CxxSymbolKind::Field | CxxSymbolKind::Variable) {
                    if let Some(v) = self.class_const_value(sym) {
                        return Ok(self.const_int_expr(v));
                    }
                }
                let expr_kind = match kind {
                    CxxSymbolKind::Variable => HirExprKind::Global(sym),
                    CxxSymbolKind::EnumConstant => self.enum_constant_expr_kind(sym),
                    CxxSymbolKind::Function => HirExprKind::Global(sym),
                    CxxSymbolKind::Method => HirExprKind::Global(sym),
                    CxxSymbolKind::Class | CxxSymbolKind::Enum | CxxSymbolKind::TypeAlias => {
                        return Err(format!("'{}' is a type, not a value", name))
                    },
                    _ => return Err(format!("'{}' is not a value", name)),
                };
                Ok(self.add_expr(expr_kind, ty))
            },
            CppExpr::OpCall { op, args } => {
                // 运算符调用: 按运算符名查找重载函数，转为普通调用
                let op_name = op.encode_name();
                let syms = self.lookup_unqualified(&format!("operator{}", op_name));
                if syms.is_empty() {
                    return Err(format!("no match for operator '{}'", op_name));
                }
                let sym = syms[0];
                let sym_info = self
                    .get_symbol(sym)
                    .ok_or_else(|| "operator symbol not found".to_string())?;
                let fn_ty = sym_info.ty.clone();
                let ret_ty = match &fn_ty {
                    CxxType::Function { ret, .. } => *ret.clone(),
                    _ => CxxType::Void,
                };
                let is_member = matches!(sym_info.kind, CxxSymbolKind::Method);
                let mut hir_args = Vec::new();
                for a in args {
                    hir_args.push(self.build_expr(a)?);
                }
                // 成员运算符：第一个参数是对象，需要作为 this 传递
                if is_member && !hir_args.is_empty() {
                    let object = hir_args.remove(0);
                    let object_ty = self.hir.exprs[object.0].ty.clone();
                    let object_for_this = match &object_ty {
                        CxxType::Class(_) => self.add_expr(
                            HirExprKind::AddressOf(object),
                            CxxType::ptr(Box::new(object_ty)),
                        ),
                        CxxType::LValueRef { to: inner, .. }
                        | CxxType::RValueRef { to: inner, .. } => match inner.as_ref() {
                            CxxType::Class(_) => self.add_expr(
                                HirExprKind::AddressOf(object),
                                CxxType::ptr(inner.clone()),
                            ),
                            _ => object,
                        },
                        _ => object,
                    };
                    let mut full_args = Vec::with_capacity(hir_args.len() + 1);
                    full_args.push(object_for_this);
                    full_args.extend(hir_args);
                    hir_args = full_args;
                }
                // 重载决议后的实参隐式转换 (与 `build_operator_call` 同源)。
                if matches!(fn_ty, CxxType::Function { .. }) {
                    hir_args = self.coerce_args_to_signature(hir_args, &fn_ty, is_member)?;
                }
                Ok(self.add_expr(
                    HirExprKind::Call {
                        callee: HirCallee::Direct(sym),
                        args: hir_args,
                    },
                    ret_ty,
                ))
            },
            other => {
                Err(format!("unsupported expression kind: {:?}", std::mem::discriminant(other)))
            },
        }
    }

    // --- 语句构建 ---

    fn build_stmt(&mut self, stmt: &CppStmt) -> Result<HirStmtId, String> {
        match stmt {
            CppStmt::Expr(e) => {
                let expr_id = self.build_expr(e)?;
                Ok(self.add_stmt(HirStmtKind::Expr(expr_id)))
            },
            CppStmt::Return(e) => {
                let expr_id = match e {
                    Some(e) => Some(self.build_expr(e)?),
                    None => None,
                };
                // [stmt.return]/3 + [basic.stc.auto]: 返回表达式的求值**先于**本函数内
                // 自动存储期对象的析构, 而两者都发生在控制转移之前。旧实现只在块末
                // 追加 Destroy, 函数体的 `return` 在其之前 —— 实测
                // `int f(){ A a; return 0; }` 一个析构也不跑。
                // 限制: 只有当返回表达式**无副作用**时, 才把析构排在返回之前。
                // lower_ir 对 `Return(expr)` 的求值点排在同一块内后续语句之后, 于是
                // `return p->area();` 这类「返回值来自对局部对象的虚调用」如果先析构,
                // 读到的就是被析构函数改写过的 vptr (实测 m5/v1 返回基类实现)。
                // 物化到返回槽并不能绕开这一点 (init 表达式同样被推迟), 因此在
                // 求值顺序修好之前, 有副作用的返回表达式保持原顺序 (析构落在
                // 返回之后的死代码里), 不引入「返回值算错」这种更严重的回归。
                let exits = if expr_is_side_effect_free(&self.hir.exprs, expr_id) {
                    self.pending_scope_exit_locals(false)
                } else {
                    Vec::new()
                };
                let ret = self.add_stmt(HirStmtKind::Return(expr_id));
                Ok(match exits {
                    // 表达式无副作用 且不从类对象取值 ⇒ 先析构后取值与 C++ 等价。
                    ref locals if !locals.is_empty() => {
                        let mut stmts = self.build_dtor_stmts(locals);
                        stmts.push(ret);
                        self.add_stmt(HirStmtKind::Compound(stmts))
                    },
                    _ => ret,
                })
            },
            CppStmt::If { cond, then, els } => {
                let cond_id = self.build_expr(cond)?;
                let then_stmts = self.build_body(then)?;
                let then_stmt = self.add_stmt(HirStmtKind::Compound(then_stmts));
                let else_body = match els {
                    Some(e) => {
                        let e_stmts = self.build_body(e)?;
                        Some(self.add_stmt(HirStmtKind::Compound(e_stmts)))
                    },
                    None => None,
                };
                Ok(self.add_stmt(HirStmtKind::If {
                    cond: cond_id,
                    then_body: then_stmt,
                    else_body,
                }))
            },
            CppStmt::IfConstexpr { cond, then, els } => {
                // M17.0: `if constexpr` 真正的分支省略
                // 先尝试在编译期求值条件，如果成功：
                //   - true (非零): 只 build then 分支
                //   - false (零): 只 build else 分支
                // 如果失败：回退到运行时 if（两个分支都要 build）
                // D196: 走 `fold_int_const_qual` (先折限定类常量再做算术), 于是
                // `if constexpr (Cls<args>::value)` / `if constexpr (ns::Cls::flag)`
                // 与成员初值同一条路; 折不出仍回退运行时 if (原行为不变)。
                let chosen_branch = self.fold_int_const_qual(cond, &HashMap::new()).0;

                match chosen_branch {
                    Some(v) if v != 0 => {
                        // 条件为 true（非零），只编译 then 分支
                        let then_stmts = self.build_body(then)?;
                        Ok(self.add_stmt(HirStmtKind::Compound(then_stmts)))
                    },
                    Some(0) => {
                        // 条件为 false，只编译 else 分支
                        match els {
                            Some(e) => {
                                let e_stmts = self.build_body(e)?;
                                Ok(self.add_stmt(HirStmtKind::Compound(e_stmts)))
                            },
                            None => Ok(self.add_stmt(HirStmtKind::Compound(vec![]))),
                        }
                    },
                    None => {
                        // 无法确定，回退到运行时 if
                        let cond_id = self.build_expr(cond)?;
                        let then_stmts = self.build_body(then)?;
                        let then_stmt = self.add_stmt(HirStmtKind::Compound(then_stmts));
                        let else_body = match els {
                            Some(e) => {
                                let e_stmts = self.build_body(e)?;
                                Some(self.add_stmt(HirStmtKind::Compound(e_stmts)))
                            },
                            None => None,
                        };
                        Ok(self.add_stmt(HirStmtKind::If {
                            cond: cond_id,
                            then_body: then_stmt,
                            else_body,
                        }))
                    },
                    _ => {
                        // 无法确定，回退到运行时 if
                        let cond_id = self.build_expr(cond)?;
                        let then_stmts = self.build_body(then)?;
                        let then_stmt = self.add_stmt(HirStmtKind::Compound(then_stmts));
                        let else_body = match els {
                            Some(e) => {
                                let e_stmts = self.build_body(e)?;
                                Some(self.add_stmt(HirStmtKind::Compound(e_stmts)))
                            },
                            None => None,
                        };
                        Ok(self.add_stmt(HirStmtKind::If {
                            cond: cond_id,
                            then_body: then_stmt,
                            else_body,
                        }))
                    },
                }
            },
            CppStmt::While { cond, body } => {
                let cond_id = self.build_expr(cond)?;
                // 循环边界标记: 体内 `break` / `continue` 只析构到此处为止
                self.dtor_frames.push(DtorFrame::LoopBoundary);
                let body_stmts = self.build_body(body)?;
                self.dtor_frames.pop();
                let body_stmt = self.add_stmt(HirStmtKind::Compound(body_stmts));
                Ok(self.add_stmt(HirStmtKind::While {
                    cond: cond_id,
                    body: body_stmt,
                }))
            },
            CppStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                // 进入 for 作用域
                self.push_scope(ScopeKind::Block);
                self.dtor_frames.push(DtorFrame::LoopBoundary);
                self.dtor_frames.push(DtorFrame::Block(Vec::new()));
                let init_stmt = match init {
                    Some(s) => Some(self.build_stmt(s)?),
                    None => None,
                };
                // for 初始化作用域里声明的类类型局部量: 登记到 for 自己的帧
                // (循环结束后逆序析构)
                if init_stmt.is_some() {
                    let new_locals = self.class_typed_locals_in_current_scope();
                    for (sym, class) in new_locals {
                        if self.automatic_destructor_needed(class) {
                            if let Some(DtorFrame::Block(frame)) = self.dtor_frames.last_mut() {
                                frame.push((sym, class));
                            }
                        }
                    }
                }
                let cond_expr = match cond {
                    Some(c) => Some(self.build_expr(c)?),
                    None => None,
                };
                let inc_expr = match step {
                    Some(s) => {
                        // step 是 CppStmt，把它转换为表达式（若是表达式语句）
                        match s.as_ref() {
                            CppStmt::Expr(e) => Some(self.build_expr(e)?),
                            _ => return Err("for step must be an expression".into()),
                        }
                    },
                    None => None,
                };
                let body_stmts = self.build_body(body)?;
                let body_stmt = self.add_stmt(HirStmtKind::Compound(body_stmts));
                let for_stmt = self.add_stmt(HirStmtKind::For {
                    init: init_stmt,
                    cond: cond_expr,
                    inc: inc_expr,
                    body: body_stmt,
                });
                // for 初始化作用域内的类类型局部量在循环结束后析构
                let init_exit = self.take_frame_exit_compound();
                self.dtor_frames.pop(); // LoopBoundary
                self.pop_scope();
                Ok(match init_exit {
                    Some(exit) => self.add_stmt(HirStmtKind::Compound(vec![for_stmt, exit])),
                    None => for_stmt,
                })
            },
            CppStmt::Block(body) => {
                let body_stmts = self.build_body(body)?;
                Ok(self.add_stmt(HirStmtKind::Compound(body_stmts)))
            },
            // D203: range-based for —— 展开成 `Block{ __range 声明; For{...} }`
            // ([stmt.for]/1.4-1.5), 见 [`Self::build_range_for`]。
            CppStmt::RangeFor {
                decl,
                range_expr,
                body,
                ..
            } => self.build_range_for(decl, range_expr, body),
            CppStmt::LocalVar {
                ty,
                name,
                init,
                is_volatile,
                is_const,
            } => {
                // 计算变量类型 + (可选的) 已预先 build 的 init expr
                // Auto/DecltypeAuto: 优先检测 ctor call 模式, 否则从 init 推导
                let mut materialized_decl: Option<HirStmtId> = None;
                let (var_ty, prebuilt_init): (CxxType, Option<HirExprId>) = match ty {
                    MangleType::Auto => {
                        let init_expr = init
                            .as_ref()
                            .ok_or_else(|| "auto variable must have an initializer".to_string())?;
                        // ctor call: `Cls(5)` / `ns::Cls(5)` / `Widget(7)`
                        if let Some((cid, _)) = self.ctor_call_of_init(init_expr) {
                            // 用被构造的类作变量类型, 留待下面 ctor 块就地构造
                            (CxxType::Class(cid), None)
                        } else {
                            // 普通 auto 推导: build init expr 拿类型
                            let init_id = self.build_expr(init_expr)?;
                            let init_ty = self.hir.exprs[init_id.0].ty.clone();
                            (init_ty, Some(init_id))
                        }
                    },
                    // D203: `decltype(auto)` 走 [dcl.type.auto.deduct]/3 的
                    // `T = decltype(init-expr)` —— 与 `auto` 的 decay 规则**相反**:
                    // decltype 保留引用性与值类别。
                    //   * init 是 prvalue (含返回值的函数调用) -> `U`   (就地物化对象)
                    //   * init 是 glvalue                       -> `U&`  (绑原对象, 不复制)
                    //   * init 是数组左值 `U[N]`                 -> `U(&)[N]`
                    // 这三条正是 [stmt.for]/1 为 range-based for 规定的
                    // `auto&& __range = range-expression;` (含它点名的数组特例) 的等价
                    // 形态, 所以 range-for 展开把 `__range` 声明成 `decltype(auto)`
                    // 而不是另造一份推导 (单一真源)。
                    // 此前本臂与 `auto` 合并, `decltype(auto) x = v;` (v 是左值) 会
                    // 悄悄复制 v —— 左值一侧的引用性丢了。
                    MangleType::DecltypeAuto => {
                        let init_expr = init
                            .as_ref()
                            .ok_or_else(|| "decltype(auto) variable must have an initializer".to_string())?;
                        if let Some((cid, _)) = self.ctor_call_of_init(init_expr) {
                            (CxxType::Class(cid), None)
                        } else {
                            let init_id = self.build_expr(init_expr)?;
                            let init_ty = self.hir.exprs[init_id.0].ty.clone();
                            let var_ty = if self.hir_id_is_lvalue(init_id) {
                                match init_ty {
                                    // 返回引用的函数: decltype 已经是 `U&`, 原样保留
                                    r @ (CxxType::LValueRef { .. } | CxxType::RValueRef { .. }) => r,
                                    other => CxxType::lref(Box::new(other)),
                                }
                            } else {
                                init_ty
                            };
                            (var_ty, Some(init_id))
                        }
                    },
                    // D69: `auto *p = init;` / `auto **pp = init;` —— parser 把带指针
                    // declarator 的 auto 编码成 `Pointer(..Pointer(Auto)..)`, Auto 是**叶子**。
                    // 上面那臂只 match 顶层裸 Auto, 于是这类形态落到 `convert_type`, 递归进
                    // 指针内层撞上 Auto 叶子 → `unsupported type: Auto` (libcpp `init.cc`
                    // 首错)。改由本臂接管: 按 [dcl.type.auto.deduct] 从 init decay 推导,
                    // 指针层数不足则干净拒绝 (见 [`Self::auto_deduce_ptr_ty`])。
                    _ if Self::auto_leaf_ptr_depth(ty).is_some() => {
                        let depth = Self::auto_leaf_ptr_depth(ty).unwrap();
                        let init_expr = init
                            .as_ref()
                            .ok_or_else(|| "auto variable must have an initializer".to_string())?;
                        let init_id = self.build_expr(init_expr)?;
                        let u = self.hir.exprs[init_id.0].ty.clone();
                        let var_ty = Self::auto_deduce_ptr_ty(&u, depth).ok_or_else(|| {
                            format!(
                                "unsupported auto: {} pointer declarator(s) but initializer is not a compatible pointer",
                                depth
                            )
                        })?;
                        (var_ty, Some(init_id))
                    },
                    // D203: `auto& x = init;` / `const auto& x = init;` —— Auto 叶子在
                    // **引用层之下** ([dcl.type.auto.deduct]/4: P = `T&`, 从 A 推 T,
                    // 再按 [dcl.init.ref]/5 绑定)。此前这类声明落到下面的
                    // `convert_type`, 递归进引用内层撞上 Auto 叶子 →
                    // `unsupported type: Auto` (实测 `auto& r = x;`), 于是 range-based
                    // for 的主力写法 `for (auto &x : c)` / `for (const auto &x : c)`
                    // 无路可走 —— 循环变量的初值 `*__begin` 只有 sema 才有类型。
                    // 绑定规则:
                    //   * init 是 glvalue            -> 直接绑 (存被引对象的地址)
                    //   * init 是 prvalue 且引用 const -> 物化临时量再绑
                    //                                  ([class.temporary]/5: 生命周期
                    //                                   延长到该引用所在作用域)
                    //   * init 是 prvalue 且引用非 const -> 干净拒绝 (ill-formed)
                    _ if Self::auto_leaf_ref_depth(ty).is_some() => {
                        let init_expr = init
                            .as_ref()
                            .ok_or_else(|| "auto variable must have an initializer".to_string())?;
                        let init_id = self.build_expr(init_expr)?;
                        let a = self.hir.exprs[init_id.0].ty.clone();
                        // 被绑定对象的类型: 引用先剥一层 ([dcl.init.ref]/5 的
                        // 「A 所指类型」; 参考坍缩 [dcl.type.fc]/9 已由剥层给出)。
                        let (referred, init_is_ref) = match a {
                            CxxType::LValueRef { to, .. } | CxxType::RValueRef { to, .. } => {
                                (*to, true)
                            },
                            other => (other, false),
                        };
                        // glvalue 判据: 表达式本身是引用 (返回引用的调用) 或按
                        // [basic.lval] 是左值。两者都不成立即 prvalue。
                        let binds_lvalue = init_is_ref || self.hir_id_is_lvalue(init_id);
                        let bind_id = if binds_lvalue {
                            init_id
                        } else {
                            let to_cv = Self::auto_leaf_ref_to_cv(ty);
                            if !to_cv.is_const {
                                return Err(format!(
                                    "cannot bind non-const lvalue reference to a prvalue of type '{}' ([dcl.init.ref]/5)",
                                    self.type_display(&referred)
                                ));
                            }
                            // const 引用绑 prvalue: 先物化临时量 (本块的普通局部量,
                            // 于是析构/出口路径都走既有的帧机制), 再把引用绑到它。
                            let tmp_name = format!("__dcc_ref_tmp{}", self.temp_counter);
                            self.temp_counter += 1;
                            let tmp = self.add_symbol(
                                tmp_name,
                                CxxSymbolKind::Variable,
                                referred.clone(),
                                Access::Private,
                            );
                            let tmp_decl = self.add_stmt(HirStmtKind::Decl {
                                symbol: tmp,
                                init: Some(init_id),
                            });
                            materialized_decl = Some(tmp_decl);
                            let tmp_ty = self
                                .get_symbol(tmp)
                                .map(|s| s.ty.clone())
                                .unwrap_or_else(|| referred.clone());
                            self.add_expr(HirExprKind::Local(tmp), tmp_ty)
                        };
                        let var_ty =
                            Self::auto_deduce_ref_ty(ty, referred).ok_or_else(|| {
                                "internal: auto reference declarator disappeared".to_string()
                            })?;
                        (var_ty, Some(bind_id))
                    },
                    _ => (self.convert_type(ty)?, None),
                };
                // 定义一个该类型的对象要求完整类型 ([basic.types]/4);
                // 数组元素类型同样要求完整 (`Incomplete arr[4];`)。
                self.require_complete_type(&var_ty)?;
                let sym = self.add_symbol(
                    name.clone(),
                    CxxSymbolKind::Variable,
                    var_ty.clone(),
                    Access::Private,
                );
                if *is_volatile || *is_const {
                    if let Some(s) = self.symbols.get_mut(sym.0) {
                        s.is_volatile |= *is_volatile;
                        s.is_const |= *is_const;
                    }
                }
                // 无显式 init 的类类型局部变量: `Class c;` 仍必须调用默认构造器
                // (写 vptr/vbptr + 初始化子对象), 否则运行期拿到未初始化内存。
                // 不需要构造的聚合类 (无虚函数/无 ctor/无类成员) 保持原样。
                if init.is_none() {
                    if let CxxType::Class(class_id) = &var_ty {
                        if self.class_needs_construction(*class_id) {
                            let local_expr = self.add_expr(HirExprKind::Local(sym), var_ty.clone());
                            let place_expr = self.add_expr(
                                HirExprKind::AddressOf(local_expr),
                                CxxType::ptr(Box::new(var_ty.clone())),
                            );
                            let construct_expr = self.add_expr(
                                HirExprKind::Construct {
                                    class: *class_id,
                                    place: place_expr,
                                    ctor: self.resolve_ctor_symbol(*class_id, &[]),
                                    args: Vec::new(),
                                    variant: crate::cpp::hir::CtorVariant::Complete,
                                },
                                CxxType::Void,
                            );
                            let decl_stmt = self.add_stmt(HirStmtKind::Decl {
                                symbol: sym,
                                init: None,
                            });
                            let construct_stmt = self.add_stmt(HirStmtKind::Expr(construct_expr));
                            return Ok(self
                                .add_stmt(HirStmtKind::Compound(vec![decl_stmt, construct_stmt])));
                        }
                    }
                }
                // 检测类类型的构造函数调用: `Cls c(5)` / `ns::Cls c(5)` /
                // `Wrap w(42)` / `auto w = Widget(7)` —— 必须**就地**构造到目标对象,
                // 不能先造临时量再赋值 (见 `ctor_call_of_init`)。
                if let Some(init_expr) = init {
                    if let CxxType::Class(class_id) = &var_ty {
                        let ctor_args: Option<&[CppExpr]> = match self.ctor_call_of_init(init_expr)
                        {
                            // 被调名解析到变量自己的类 → 直接初始化
                            Some((c, a)) if c == *class_id => Some(a),
                            // 名查找落空 (如另一个命名空间里的类) 时按文法判定
                            _ => self.direct_init_ctor_args(*class_id, init_expr),
                        };
                        if let Some(args) = ctor_args {
                            let local_expr = self.add_expr(HirExprKind::Local(sym), var_ty.clone());
                            let place_expr = self.add_expr(
                                HirExprKind::AddressOf(local_expr),
                                CxxType::ptr(Box::new(var_ty.clone())),
                            );
                            let mut hir_args = Vec::new();
                            for arg in args {
                                hir_args.push(self.build_expr(arg)?);
                            }
                            let construct_expr = self.add_expr(
                                HirExprKind::Construct {
                                    class: *class_id,
                                    place: place_expr,
                                    ctor: self.resolve_ctor_symbol(*class_id, &hir_args),
                                    args: hir_args,
                                    variant: crate::cpp::hir::CtorVariant::Complete,
                                },
                                CxxType::Void,
                            );
                            let decl_stmt = self.add_stmt(HirStmtKind::Decl {
                                symbol: sym,
                                init: None,
                            });
                            let construct_stmt = self.add_stmt(HirStmtKind::Expr(construct_expr));
                            return Ok(self
                                .add_stmt(HirStmtKind::Compound(vec![decl_stmt, construct_stmt])));
                        }
                    }
                }
                let init_id = if let Some(pre_id) = prebuilt_init {
                    Some(pre_id)
                } else {
                    match init {
                        Some(e) => {
                            let raw = self.build_expr(e)?;
                            // 声明初始化是一个隐式转换语境: `B* p = &c;` 必须
                            // 把 `C*` 上转到 `B` 子对象, 否则后续从错误子对象取
                            // vptr / 读字段。
                            let ty_for_conv = var_ty.clone();
                            Some(self.coerce_to(raw, &ty_for_conv)?)
                        },
                        None => None,
                    }
                };
                let decl_stmt = self.add_stmt(HirStmtKind::Decl {
                    symbol: sym,
                    init: init_id,
                });
                // D203: const 引用绑 prvalue 时, 本条语句是「临时量声明 + 引用声明」
                // 两条 (顺序即构造顺序, 于是块末的逆序析构先销毁引用所在的槽、再销毁
                // 临时量 —— 引用本身不占析构)。包成 Compound 而不是 Block:
                // lower_ir 里 Compound 就地降级、**不开新作用域**, 因此既能当 for-init
                // ([stmt.init]), 也让这两个名字继续属于本块作用域。
                Ok(match materialized_decl {
                    Some(tmp_decl) => self.add_stmt(HirStmtKind::Compound(vec![tmp_decl, decl_stmt])),
                    None => decl_stmt,
                })
            },
            CppStmt::ExternDecl(inner) => {
                // D216: 块作用域 `extern` 声明。语义 ([dcl.stor.spec]/6 +
                // [basic.scope.pdecl] + [basic.link]/4) 与普通局部声明**相反**:
                // 它不在块作用域引入实体, 名字指向命名空间作用域的同一对象,
                // 因此既没有栈槽、没有构造、也没有析构 —— 本臂一条 HIR 声明语句
                // 也不产出。
                //
                // 为什么不能像 `StaticLocal` 那样「建个全局符号再改名」: 那样
                // `extern T a;` 会变成**定义** (静态存储期 + 可能的 guard),
                // 而这里的对象归另一个 TU 所有。
                //
                // 触发源: `build/gcc/insn-modes-inline.h:18` 在函数体内重声明
                // `extern poly_uint16 mode_size[NUM_MACHINE_MODES];`, 该 inline
                // 函数经 `machmode.h` 展开进几乎每一个 gcc TU。
                //
                // 声明符可能有多个 (`extern int a, b;`), 用与 `LocalVarList`
                // 同一真源的归约关系 [`CppStmt::as_local_var_stmts`] 逐个处理。
                let items: Vec<(String, MangleType, bool)> = match inner.as_ref() {
                    CppStmt::LocalVarList { .. } => inner
                        .as_local_var_stmts()
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|s| match s {
                            CppStmt::LocalVar {
                                ty, name, init, ..
                            }
                            | CppStmt::StaticLocal {
                                ty, name, init, ..
                            } => Some((name, ty, init.is_some())),
                            _ => None,
                        })
                        .collect(),
                    CppStmt::LocalVar {
                        ty, name, init, ..
                    }
                    | CppStmt::StaticLocal {
                        ty, name, init, ..
                    } => vec![(name.clone(), ty.clone(), init.is_some())],
                    other => {
                        return Err(format!(
                            "block-scope extern: unsupported declaration form {other:?}"
                        ))
                    },
                };
                for (name, mty, has_init) in &items {
                    // `extern int x = 5;` 在块作用域里是**定义** ([dcl.stor.spec]/6),
                    // 需要走全局定义路径。这里不假装成功: 宁可在名字上硬错, 也不
                    // 静默丢掉初始化式 (那会产出一个未定义符号 + 错值)。
                    if *has_init {
                        return Err(format!(
                            "block-scope extern declaration of '{name}' has an initializer ([dcl.stor.spec]/6 defines the entity; not modeled)"
                        ));
                    }
                    let want = self.convert_type(mty)?;
                    let found = self.lookup_unqualified(name);
                    if found.is_empty() {
                        // [basic.scope.pdecl]: 外层还没有这个实体, 由**本条声明**
                        // 在命名空间作用域声明它 (声明, 不是定义: 无 init 的全局
                        // Variable 符号即 extern 对象)。
                        let saved_scope = self.current_scope;
                        self.current_scope = self.global_scope;
                        self.add_symbol(
                            name.clone(),
                            CxxSymbolKind::Variable,
                            want,
                            Access::Public,
                        );
                        self.current_scope = saved_scope;
                        continue;
                    }
                    // [basic.link]/4: 同一实体的再次声明必须同类型。数组的**边界**
                    // 在这里不参与比较 —— 块作用域与文件作用域两条书写路径对
                    // 依赖边界 (`NUM_MACHINE_MODES` 这类) 的折叠时点不同, 比它只会
                    // 造出假诊断; 元素/函数类型才是实体的身份。
                    let same = found.iter().any(|sid| {
                        self.get_symbol(*sid)
                            .map(|sym| Self::extern_entity_ty_matches(&sym.ty, &want))
                            .unwrap_or(false)
                    });
                    if !same {
                        let got = found
                            .first()
                            .and_then(|sid| self.get_symbol(*sid))
                            .map(|sym| sym.ty.clone())
                            .unwrap_or(CxxType::Void);
                        return Err(format!(
                            "block-scope extern declaration of '{name}' redeclares an entity of a different type: outer is '{}', here '{}'",
                            self.type_display(&got),
                            self.type_display(&want)
                        ));
                    }
                }
                // 没有任何块作用域实体要建 —— 空 Compound 就是「本条语句不产出代码」
                // (lower_ir 里就地依次降级, 不开新作用域)。
                Ok(self.add_stmt(HirStmtKind::Compound(Vec::new())))
            },
            CppStmt::Typedef { names } => {
                // D260 [dcl.typedef]/1,3: 块作用域 typedef 名**只引入类型别名**, 不引入
                // 对象 —— 没有栈槽、没有构造/析构, 与 `extern` 声明同一条「本条语句不
                // 产出代码」的出口。别名登记在**当前块作用域** ([basic.scope.block]:
                // 离开块后 `mem_pair_t` 不再是类型名), 消费端与命名空间作用域的别名
                // 完全同一路 (`convert_type` 的具名分支命中 `TypeAlias` 即展开)。
                //
                // 目标类型当场换算: 换不出来就是硬错, 不登记一个「日后再说」的别名 ——
                // 别名一旦进表, 后续每个使用点都会安静地拿到一个错类型。
                for (name, mt) in names {
                    let target_ty = self.convert_type(mt)?;
                    match self.existing_type_alias_in_scope(name) {
                        Some(sym) => {
                            if let Some(s) = self.get_symbol_mut(sym) {
                                s.ty = target_ty;
                            }
                        },
                        None => {
                            self.add_symbol(
                                name.clone(),
                                CxxSymbolKind::TypeAlias,
                                target_ty,
                                Access::Public,
                            );
                        },
                    }
                }
                Ok(self.add_stmt(HirStmtKind::Compound(Vec::new())))
            },
            CppStmt::LocalVarList { .. } => {
                // 一条声明里的多个 init-declarator (`int a = 0, *p, q[2];`):
                // 先用单一真源的归约关系 [`CppStmt::as_local_var_stmts`] 按声明顺序
                // 展开成 N 个「单 declarator」语句 —— 每个 declarator 的类型是共享
                // decl-specifier **叠加它自己的** `*`/`&`/`[N]` 层级, 所以
                // `int *p, q;` 里 `q` 仍是标量 `int` —— 再各自走与单变量完全相同的
                // 建符号 / 构造 / guard 路径, 保证两个分支不会随时间漂移。
                //
                // 展开结果必须打包回**一个** HIR 语句: `for` 的 init 位置只能容纳单个
                // declaration-statement ([stmt.init]), 而 `HirStmtKind::Compound` 在
                // lower_ir 里就是「就地依次降级」的单条语句 (不开新的词法块),
                // 因此既能当 for-init, 也让变量的作用域仍属于外层块。
                let expanded = stmt
                    .as_local_var_stmts()
                    .expect("LocalVarList 必能归约成单 declarator 语句");
                let mut inner = Vec::with_capacity(expanded.len());
                for sub in &expanded {
                    inner.push(self.build_stmt(sub)?);
                }
                Ok(self.add_stmt(HirStmtKind::Compound(inner)))
            },
            CppStmt::StaticLocal {
                ty,
                name,
                init,
                is_const,
                ..
            } => {
                // 静态局部变量: 符号注册到全局作用域, 生成带 guard 的线程安全初始化
                let var_ty = self.convert_type(ty)?;
                // 静态局部也是对象定义, 要求完整类型。
                self.require_complete_type(&var_ty)?;
                let init_id = match init {
                    Some(e) => Some(self.build_expr(e)?),
                    None => None,
                };
                let counter = self.static_local_counter;
                self.static_local_counter += 1;
                let var_link = format!("__dcc_static_{}", counter);
                let guard_link = format!("__dcc_static_guard_{}", counter);

                // 在全局作用域创建 symbol (linkage 用 var_link)
                let saved_scope = self.current_scope;
                self.current_scope = self.global_scope;
                let var_sym = self.add_symbol(
                    var_link.clone(),
                    CxxSymbolKind::Variable,
                    var_ty,
                    Access::Private,
                );
                let guard_sym = self.add_symbol(
                    guard_link.clone(),
                    CxxSymbolKind::Variable,
                    CxxType::Integer {
                        bits: 64,
                        signed: true,
                    },
                    Access::Private,
                );
                self.current_scope = saved_scope;
                self.mark_object_const(var_sym, *is_const);

                // 设置 linkage name (symbol.name 就是 link name)
                if let Some(s) = self.symbols.get_mut(var_sym.0) {
                    s.linkage_name = Some(var_link.clone());
                }
                if let Some(s) = self.symbols.get_mut(guard_sym.0) {
                    s.linkage_name = Some(guard_link.clone());
                }

                // 关键: 在当前函数体 scope 用原始名 `name` 注册同一个 symbol,
                // 使得函数内 `n` 能被 lookup 到
                let cur_scope = &mut self.scopes[saved_scope.0];
                cur_scope.add_symbol(name.clone(), var_sym);

                // 注册为顶层全局变量
                self.hir.top_level.push(HirTopLevelDecl::Variable(var_sym));
                self.hir
                    .top_level
                    .push(HirTopLevelDecl::Variable(guard_sym));
                Ok(self.add_stmt(HirStmtKind::StaticDecl {
                    symbol: var_sym,
                    guard_symbol: guard_sym,
                    init: init_id,
                }))
            },
            CppStmt::CoAwait(_e) => {
                // 协程语句应在 AST 预转换阶段被转换为状态机形式, 此处不应再出现
                Err("co_await not supported in this context".into())
            },
            CppStmt::CoYield(_e) => {
                // 协程语句应在 AST 预转换阶段被转换为状态机形式, 此处不应再出现
                Err("co_yield not supported in this context".into())
            },
            CppStmt::CoReturn(_e) => {
                // 协程语句应在 AST 预转换阶段被转换为状态机形式, 此处不应再出现
                Err("co_return not supported in this context".into())
            },
            CppStmt::ThisMember(_name, _stmt) => {
                // this->member = ... 或 this->member(...) 可以在表达式层处理
                // 这里直接处理语句内部的 member
                Err("ThisMember statement: delegate to expr builder".into())
            },
            // [stmt.jump]/2: break / continue 离开作用域时同样先析构内层局部量
            // (只到最近一个循环边界为止)。
            CppStmt::Break => Ok(self.add_stmt(HirStmtKind::Break)),
            CppStmt::Continue => Ok(self.add_stmt(HirStmtKind::Continue)),
            CppStmt::Throw(expr) => {
                let obj_id = match expr {
                    Some(e) => Some(self.build_expr(e)?),
                    None => None,
                };
                // throw 表达式的类型：有对象时是对象类型，rethrow 时为 void
                let throw_ty = match &obj_id {
                    Some(id) => self.hir.exprs[id.0].ty.clone(),
                    None => CxxType::Void,
                };
                let throw_expr = self.add_expr(
                    HirExprKind::Throw {
                        object: obj_id,
                        ty: throw_ty.clone(),
                    },
                    throw_ty,
                );
                Ok(self.add_stmt(HirStmtKind::Expr(throw_expr)))
            },
            CppStmt::Try { body, catches } => {
                let body_stmts = self.build_body(body)?;
                let body_stmt = self.add_stmt(HirStmtKind::Compound(body_stmts));
                let mut handlers = Vec::new();
                for catch in catches {
                    // 进入 catch 作用域
                    self.push_scope(ScopeKind::Block);
                    // `catch (...)`: 没有类型, 用显式标记而不是拿 Void 当哨兵。
                    let is_catch_all = catch.ty.is_none();
                    let param_ty = match &catch.ty {
                        Some(t) => self.convert_type(t)?,
                        None => CxxType::Void,
                    };
                    let param_sym = match &catch.name {
                        Some(name) => {
                            let sym = self.add_symbol(
                                name.clone(),
                                CxxSymbolKind::Variable,
                                param_ty.clone(),
                                Access::Private,
                            );
                            Some(sym)
                        },
                        None => None,
                    };
                    let catch_body_stmts = self.build_body(&catch.body)?;
                    let catch_body_stmt = self.add_stmt(HirStmtKind::Compound(catch_body_stmts));
                    self.pop_scope();
                    handlers.push(HirCatchHandler {
                        param_ty,
                        is_catch_all,
                        param: param_sym,
                        body: catch_body_stmt,
                    });
                }
                Ok(self.add_stmt(HirStmtKind::Try {
                    body: body_stmt,
                    handlers,
                }))
            },
            CppStmt::DoWhile { body, cond } => {
                // do-while: 先构建 body, 再构建条件表达式 (条件在 body
                // 作用域内可见: `do { int i = 0; } while (i < 3);`)
                self.dtor_frames.push(DtorFrame::LoopBoundary);
                let body_stmts = self.build_body(body)?;
                self.dtor_frames.pop();
                let body_stmt = self.add_stmt(HirStmtKind::Compound(body_stmts));
                let cond_id = self.build_expr(cond)?;
                Ok(self.add_stmt(HirStmtKind::DoWhile {
                    body: body_stmt,
                    cond: cond_id,
                }))
            },
            CppStmt::Goto(label) => Ok(self.add_stmt(HirStmtKind::Goto(label.clone()))),
            CppStmt::Labeled { label, stmt } => {
                // `label: stmt` — 标签只影响控制流, 语句本身照常构建
                let inner = self.build_stmt(stmt)?;
                Ok(self.add_stmt(HirStmtKind::Label(label.clone(), inner)))
            },
            CppStmt::Fallthrough { .. } => {
                // [[fallthrough]]; 只是给诊断用的标记, 语义上是空操作
                Ok(self.add_stmt(HirStmtKind::Fallthrough))
            },
            CppStmt::Switch { expr, arms, .. } => {
                let cond_id = self.build_expr(expr)?;
                // switch body 是一个独立作用域 (`switch (x) { case 1: int y; }`)
                self.push_scope(ScopeKind::Block);
                // `break` 离开 switch 时先析构 case 体与 switch 作用域的局部量,
                // 再停在这里 (不逐层往外析构)。
                self.dtor_frames.push(DtorFrame::LoopBoundary);
                self.dtor_frames.push(DtorFrame::Block(Vec::new()));
                let mut body_stmts = Vec::new();
                for (case_expr, case_body) in arms {
                    let stmts = self.build_body(case_body)?;
                    let body_stmt = self.add_stmt(HirStmtKind::Compound(stmts));
                    match case_expr {
                        Some(ce) => {
                            // case 标签必须是编译期整型常量
                            // D196: `case Cls<args>::value:` / `case ns::Cls::m:` 也是
                            // 整型常量表达式 ([expr.const]/6 的限定常量访问); 走同一个
                            // 折叠入口, 折不出仍硬错 (不猜 0, 不静默合并分支)。
                            let value = self
                                .fold_int_const(ce, &HashMap::new())
                                .ok_or_else(|| {
                                    "case label must be an integer constant expression"
                                        .to_string()
                                })?;
                            body_stmts.push(self.add_stmt(HirStmtKind::Case {
                                value,
                                body: body_stmt,
                            }));
                        },
                        None => {
                            body_stmts.push(self.add_stmt(HirStmtKind::Default(body_stmt)));
                        },
                    }
                }
                let body = self.add_stmt(HirStmtKind::Compound(body_stmts));
                let switch_exit = self.take_frame_exit_compound();
                self.dtor_frames.pop(); // LoopBoundary
                self.pop_scope();
                let switch_stmt = self.add_stmt(HirStmtKind::Switch {
                    cond: cond_id,
                    body,
                });
                Ok(match switch_exit {
                    Some(exit) => self.add_stmt(HirStmtKind::Compound(vec![switch_stmt, exit])),
                    None => switch_stmt,
                })
            },
            // D176-B: 语句位置的 `static_assert` (函数体内) 与顶层同一份判定,
            // 不产生任何运行期代码 ([assert]/2)。
            CppStmt::Decl(CppDecl::StaticAssert { condition, message }) => {
                self.check_static_assert(condition, message)?;
                Ok(self.add_stmt(HirStmtKind::Compound(vec![])))
            },
            // D261 [class]/1 + [dcl.dcls]/1: `struct U { … };` 这样 init-declarator-list
            // 为空的声明语句**只引入类型名**, 不引入对象 —— 定义本体由 parser 前置到
            // 顶层声明容器 (`stmt_hoisted_decls`, 与 D43 同一条登记顺序要求), 语义在
            // 那里完成。本条语句自身在 HIR 里没有产物, 与 `static_assert` / 块作用域
            // `extern` 共用「空 Compound = 不产出代码」这一出口。
            CppStmt::Decl(CppDecl::Empty) => Ok(self.add_stmt(HirStmtKind::Compound(vec![]))),
            // D264 [local.classes] + [temp.inst]: 块作用域的**类/枚举定义**只可能来自
            // 模板体 (parser 不再把模板体里的定义拉平到 TU 作用域)。走到这里 = 那个体
            // 被当作普通函数构建了, 也就是实例化路径还没有按实参重造这个局部类。
            // 必须点名: 它的成员 (`char data[sizeof (T)];`) 与 `alignas (T)` 都依赖实参,
            // 按主模板的拼写登记成一个 TU 类就是把尺寸排版错而不吭声。
            CppStmt::Decl(d) => {
                let intro = match d {
                    CppDecl::Class(c) => Some(format!("class '{}'", c.name)),
                    CppDecl::Enum { name, .. } => Some(format!("enum '{name}'")),
                    _ => None,
                };
                let at = self
                    .current_fn_sym
                    .and_then(|sy| self.get_symbol(sy).map(|x| x.name.clone()))
                    .unwrap_or_else(|| "<global>".to_string());
                match intro {
                    Some(s) => Err(format!(
                        "a block-scope definition ({s}) reached statement building: it belongs to \
                         each instantiation of its template body and is not re-created there yet \
                         (使用点: {at})"
                    )),
                    None => Err("nested declaration statement not yet supported".into()),
                }
            },
            // 带上原文: OpaqueStmt 是 parser 容错降级得到的占位语句,
            // 只报枚举判别值 (Discriminant(24)) 无法定位被丢掉的到底是哪条语句。
            other => Err(format!("unsupported statement kind: {other:?}")),
        }
    }

    /// M54 / D176-B: `static_assert` 是纯编译期断言: 不产生符号、不占存储, 只需
    /// 给出**真假**。顶层 (`CppDecl::StaticAssert`) 与函数体语句
    /// (`CppStmt::Decl(StaticAssert)`) 共用这一份判定 —— 以前只有顶层那条路走得到,
    /// 体内 `static_assert` 被当普通标识符查 → `undeclared identifier: static_assert`。
    ///
    /// parser 已用带 constexpr 函数调用折叠的求值器把条件折成 `IntLit`
    /// (`static_assert(square(12) == 144)`); 这里再用自己的常量上下文兜一次
    /// (`static_assert(1 == sizeof(long))` 之类纯字面量比较)。
    /// 可证为假 => 硬错误; 求不出 => 警告跳过, 既不静默判通过也不误判失败。
    fn check_static_assert(
        &mut self,
        condition: &CppExpr,
        message: &Option<String>,
    ) -> Result<(), String> {
        let truth = match condition {
            CppExpr::IntLit(v) => Some(*v != 0),
            // D196: `static_assert(Cls<args>::value, "...")` 的条件里那个
            // 限定常量要有值 —— 走同一个折叠入口。折不出仍是 `None`
            // (下面的分支照旧「警告跳过」, 既不静默判通过也不误判失败)。
            _ => self.fold_int_const(condition, &HashMap::new()).map(|v| v != 0),
        };
        match truth {
            Some(true) => Ok(()),
            Some(false) => Err(format!(
                "static assertion failed: {}",
                message
                    .clone()
                    .unwrap_or_else(|| "<no message>".to_string())
            )),
            None => {
                eprintln!(
                    "dcc: warning: static_assert condition is not evaluatable at compile time, \
                     the assertion was not checked: {}",
                    message.clone().unwrap_or_else(|| "<no message>".to_string())
                );
                Ok(())
            },
        }
    }

    /// 识别「以构造函数命名的调用」形式的初始化表达式 (`Cls c(5)` /
    /// `ns::Cls c(5)` / `auto c = Widget(7)`), 返回 (被构造的类, 实参)。
    ///
    /// 单一真源: 类类型局部量的**就地构造** (direct initialization) 与 `auto`
    /// 推导必须用同一判据。早前只识别 `Ident` 形态, 限定名 `ns::Cls c(5)` 于是
    /// 走普通表达式求值: 先构造进一个 `__dcc_tmp` 临时量, 再把目标量“初始化”——
    /// 目标对象自己一个 Destroy, 临时量又一个 Destroy, 同一对象被析构两次。
    fn ctor_call_of_init<'a>(&self, init: &'a CppExpr) -> Option<(ClassId, &'a [CppExpr])> {
        let (callee, args) = match init {
            CppExpr::Call(callee, args) => (callee.as_ref(), args.as_slice()),
            _ => return None,
        };
        let class = match callee {
            CppExpr::Ident(n) => self
                .lookup_unqualified(n)
                .into_iter()
                .find(|&s| {
                    matches!(self.get_symbol(s).map(|sym| sym.kind), Some(CxxSymbolKind::Class))
                })
                .map(ClassId::from),
            CppExpr::QualifiedAccess(path, last) => {
                let mut full: Vec<String> = path.clone();
                full.push(last.clone());
                self.resolve_class_path(&full.join("::"))
            },
            _ => None,
        }?;
        Some((class, args))
    }

    /// 文法层的「直接初始化」判定 ([dcl.init]/3): 变量类型为类 `T` 且初始化式写作
    /// `T(args)` 形态 (parser 把 paren-declarator 包成以类型名命名的 Call) 时,
    /// 构造必须发生在变量自己的存储上。
    ///
    /// 与 [`Self::ctor_call_of_init`] 的区分: 这里**不做名字查找** —— 类声明在非
    /// 可见作用域 (如另一个命名空间里的 `Cls`) 时查找会落空, 而 `ns::Cls c(5);`
    /// 按文法仍然是直接初始化。保留名字比较是为了不把 copy-init 的
    /// `T x = make_t(3);` (工厂函数) 误判成构造调用。
    fn direct_init_ctor_args<'a>(
        &self,
        class_id: ClassId,
        init: &'a CppExpr,
    ) -> Option<&'a [CppExpr]> {
        let (callee, args) = match init {
            CppExpr::Call(callee, args) => (callee.as_ref(), args.as_slice()),
            _ => return None,
        };
        let name = match callee {
            CppExpr::Ident(n) => n.clone(),
            CppExpr::QualifiedAccess(path, last) => {
                let mut full: Vec<String> = path.clone();
                full.push(last.clone());
                full.join("::")
            },
            _ => return None,
        };
        let own = self.get_symbol(class_id.as_symbol())?.name.clone();
        let tail = name.rsplit("::").next().unwrap_or(&name);
        if tail == own {
            Some(args)
        } else {
            None
        }
    }

    fn build_body(&mut self, body: &CppBody) -> Result<Vec<HirStmtId>, String> {
        self.push_scope(ScopeKind::Block);
        self.dtor_frames.push(DtorFrame::Block(Vec::new()));
        let mut stmts = Vec::new();
        for stmt in &body.stmts {
            // `break` / `continue` 离开作用域 ([stmt.jump]/2): 把当前仍存活的局部量
            // 的析构**平铺**在跳转之前。不能包成嵌套 Compound —— lower_if 的 then
            // 分支里再套一层 Compound 时跳转边会落在错误的块上, 实测
            // `if (i == 1) { note('B'); break; }` 把 then 分支里的全部语句变成死代码。
            if matches!(stmt, CppStmt::Break | CppStmt::Continue) {
                let locals = self.pending_scope_exit_locals(true);
                let dtors = self.build_dtor_stmts(&locals);
                stmts.extend(dtors);
            }
            // 自动存储期析构 (C++ [basic.stc.auto]): 每条语句构建完后把**本条新声明的**
            // 需真实析构的类类型局部量的 Destroy 语句登记到当前帧。登记点必须在
            // 声明处而不是块末: `return` / `break` 提前离开时只能拿到「已构造」的那批。
            let before: HashSet<usize> = self
                .class_typed_locals_in_current_scope()
                .into_iter()
                .map(|(s, _)| s.0)
                .collect();
            let sid = self.build_stmt(stmt)?;
            stmts.push(sid);
            for (sym, class) in self.class_typed_locals_in_current_scope() {
                if before.contains(&sym.0) {
                    continue;
                }
                if self.automatic_destructor_needed(class) {
                    if let Some(DtorFrame::Block(frame)) = self.dtor_frames.last_mut() {
                        frame.push((sym, class));
                    }
                }
            }
        }
        // 块末 (正常 control-flow 达到作用域末尾): 按构造逆序执行本帧登记的析构。
        let frame = self.dtor_frames.pop();
        if let Some(DtorFrame::Block(mut list)) = frame {
            list.reverse();
            stmts.extend(self.build_dtor_stmts(&list));
        }
        self.pop_scope();
        Ok(stmts)
    }

    /// 当前作用域内已登记的类类型局部量 (变量符号 + 类)。
    fn class_typed_locals_in_current_scope(&self) -> Vec<(SymbolId, ClassId)> {
        let mut out = Vec::new();
        if let Some(scope) = self.scopes.get(self.current_scope.0) {
            for syms in scope.symbols.values() {
                for &sid in syms {
                    if let Some(sym) = self.symbols.get(sid.0) {
                        if matches!(sym.kind, CxxSymbolKind::Variable) {
                            if let CxxType::Class(cid) = &sym.ty {
                                out.push((sid, *cid));
                            }
                        }
                    }
                }
            }
        }
        out.sort_by_key(|(s, _)| s.0);
        out
    }

    /// 该类是否需要为自动存储期局部量发射析构调用。
    ///
    /// 不需要 (也不要凭空引入链接需求) 的两种情形:
    ///   * `class_needs_destruction` 不成立 (聚合 / 平凡可析构);
    ///   * 含虚基的类尚未合成可 lower 的 D1 (见 `class_has_virtual_base`),
    ///     发射会引用不存在的 `<class>_dtor_complete`。
    fn automatic_destructor_needed(&self, class: ClassId) -> bool {
        if !self.class_needs_destruction(class) {
            return false;
        }
        !self.class_has_virtual_base(class, &mut Vec::new())
    }

    /// 按给定顺序为一批局部量生成 `Destroy(Complete)` 语句。
    ///
    /// 顺序由调用方负责排好 (C++ [basic.stc.auto] 要求「构造逆序」: 单帧就地
    /// `reverse`, 多帧逐帧取逆序后拼接)。每次调用都重新生成语句与表达式节点:
    /// 同一批析构会被多条出口路径消费, 复用语句 id 会让 lower_ir 的块记账错乱。
    fn build_dtor_stmts(&mut self, locals: &[(SymbolId, ClassId)]) -> Vec<HirStmtId> {
        let mut out = Vec::with_capacity(locals.len());
        for &(sym, class) in locals.iter() {
            let var_ty = CxxType::Class(class);
            let local_expr = self.add_expr(HirExprKind::Local(sym), var_ty.clone());
            let place =
                self.add_expr(HirExprKind::AddressOf(local_expr), CxxType::ptr(Box::new(var_ty)));
            let destroy = self.add_expr(
                HirExprKind::Destroy {
                    class,
                    place,
                    variant: crate::cpp::hir::DtorVariant::Complete,
                },
                CxxType::Void,
            );
            out.push(self.add_stmt(HirStmtKind::Expr(destroy)));
        }
        out
    }

    /// 把「离开作用域」应执行的析构语句包成一个 Compound。
    ///
    /// `stop_at_loop_boundary` = true 用于 `break` / `continue`: 只析构到最近的循环
    /// 边界 (循环自身的初始化作用域在边界之外, 继续时仍存活); false 用于 `return`:
    /// 逐层往外析构直到函数体。各帧内部按构造逆序, 帧间按「内层先」。
    fn build_scope_exit_compound(&mut self, stop_at_loop_boundary: bool) -> Option<HirStmtId> {
        let locals = self.pending_scope_exit_locals(stop_at_loop_boundary);
        if locals.is_empty() {
            return None;
        }
        let stmts = self.build_dtor_stmts(&locals);
        Some(self.add_stmt(HirStmtKind::Compound(stmts)))
    }

    /// 收集「离开作用域」时仍存活、需要析构的局部量 (内层优先)。
    fn pending_scope_exit_locals(&self, stop_at_loop_boundary: bool) -> Vec<(SymbolId, ClassId)> {
        let mut out: Vec<(SymbolId, ClassId)> = Vec::new();
        for frame in self.dtor_frames.iter().rev() {
            match frame {
                DtorFrame::LoopBoundary => {
                    if stop_at_loop_boundary {
                        break;
                    }
                },
                DtorFrame::Block(list) => {
                    for item in list.iter().rev() {
                        out.push(*item);
                    }
                },
            }
        }
        out
    }

    /// 弹出栈顶帧并生成它的析构 Compound (用于 `for` / `switch` 的初始化作用域收尾)。
    fn take_frame_exit_compound(&mut self) -> Option<HirStmtId> {
        let frame = self.dtor_frames.pop()?;
        let mut list = match frame {
            DtorFrame::Block(list) => list,
            DtorFrame::LoopBoundary => return None,
        };
        if list.is_empty() {
            return None;
        }
        list.reverse();
        let stmts = self.build_dtor_stmts(&list);
        Some(self.add_stmt(HirStmtKind::Compound(stmts)))
    }

    // --- 函数构建 ---

    /// `new T(...)` / placement new 的构造选定: 只对类类型有意义。
    fn resolve_ctor_for_type(&self, ty: &CxxType, args: &[HirExprId]) -> Option<SymbolId> {
        match ty {
            CxxType::Class(c) => self.resolve_ctor_symbol(*c, args),
            _ => None,
        }
    }

    /// 为一个构造调用选定具体的重载构造函数符号。
    ///
    /// 为何必须在 sema 做: 重载构造同名同类, 只有「参数类型序列」能区分;
    /// 而链接名就是身份的一部分 (`overload_signature`)。发射层拿不到重载
    /// 集, 只能按类名拼符号 —— 两个重载会合并成一个定义 (实测
    /// `S s; S t(2);` 打出 `491541736 2` 而不是 `1 2`)。
    ///
    /// 匹配口径: 先按形参类型完全相等, 退而按参数个数相同 (允许隐式转换的
    /// 调用)。都找不到时返回 None = 走隐式默认构造 (零参数, 名字无后缀)。
    fn resolve_ctor_symbol(&self, class_id: ClassId, args: &[HirExprId]) -> Option<SymbolId> {
        let info = self.get_class_info(class_id)?;
        let arg_tys: Vec<CxxType> = args
            .iter()
            .filter_map(|&a| self.hir.exprs.get(a.0).map(|e| e.ty.clone()))
            .collect();
        let arg_is_lvalue: Vec<bool> = args
            .iter()
            .filter_map(|&a| self.hir.exprs.get(a.0).map(|e| self.hir_expr_is_lvalue(e)))
            .collect();
        if arg_tys.len() != args.len() {
            // 有实参类型查不到: 候选集不可信, 退回隐式默认构造语义
            return None;
        }
        let ctors = info.constructors.clone();
        // 1. 严格匹配: 参数个数 + 逐个类型相等
        for &ctor in &ctors {
            let sym = self.get_symbol(ctor)?;
            if let CxxType::Function { params, .. } = &sym.ty {
                if rank_candidate_params(params, &arg_tys, &arg_is_lvalue) == ParamArgRank::Exact {
                    return Some(ctor);
                }
            }
        }
        // 1b. D87: 只差「加 cv」的构造 (`S*` 实参配 `const S*` 形参) —— 这一档过去混在
        // 严格匹配里, 现在排在精确之后、同元数回退之前。
        for &ctor in &ctors {
            let sym = self.get_symbol(ctor)?;
            if let CxxType::Function { params, .. } = &sym.ty {
                if rank_candidate_params(params, &arg_tys, &arg_is_lvalue) == ParamArgRank::Qualify
                {
                    return Some(ctor);
                }
            }
        }
        // 2. 宽容匹配: 参数个数相同 (存在隐式转换 / 引用退化)
        ctors
            .into_iter()
            .find(|&ctor| match self.get_symbol(ctor).map(|s| &s.ty) {
                Some(CxxType::Function { params, .. }) => params.len() == arg_tys.len(),
                _ => false,
            })
    }

    /// 成员调用选定具体重载。
    ///
    /// 成员访问 (`obj.f` / `this->f`) 只能按名字拿到重载集的**第一个**候选;
    /// 到调用点才拿到实参, 这里按「参数类型序列 + const 限定」在同一名字的
    /// 重载集里重新选定。选不出时保留原候选 (单重载类的正常情况)。
    ///
    /// 不做这一步的后果: 所有 `m.f(10)` / `m.f(1,2)` / `c.f()` 都绑到第一个
    /// `f`, 返回值全一样 (实测 method_overloads 夹具 5 个调用全部打出 1)。
    fn refine_method_overload(
        &self,
        callee: SymbolId,
        arg_tys: &[CxxType],
        arg_is_lvalue: &[bool],
        object: HirExprId,
    ) -> SymbolId {
        let Some(sym) = self.get_symbol(callee) else {
            return callee;
        };
        if !matches!(sym.kind, CxxSymbolKind::Method) {
            return callee;
        }
        let name = sym.name.clone();
        let Some(owner) = sym.owner else {
            return callee;
        };
        let class_id = ClassId::from(owner);
        let (syms, _ambiguous) = self.lookup_in_class(class_id, &name);
        if syms.len() <= 1 {
            return callee;
        }
        // 1. 类型逐个完全相等 (优先匹配 const 限定与非 const 限定)
        for &s in &syms {
            if let Some(CxxType::Function {
                params, is_const, ..
            }) = self.get_symbol(s).map(|x| &x.ty)
            {
                if *is_const == self.expr_is_const_object(object)
                    && rank_candidate_params(params, arg_tys, arg_is_lvalue) == ParamArgRank::Exact
                {
                    return s;
                }
            }
        }
        // 1b. D87: 只差「加 cv」 (实参 `S*` 配形参 `const S*`)。与自由函数同一口径。
        for &s in &syms {
            if let Some(CxxType::Function {
                params, is_const, ..
            }) = self.get_symbol(s).map(|x| &x.ty)
            {
                if *is_const == self.expr_is_const_object(object)
                    && rank_candidate_params(params, arg_tys, arg_is_lvalue)
                        == ParamArgRank::Qualify
                {
                    return s;
                }
            }
        }
        // 2. 参数个数相同 (存在隐式转换)
        for &s in &syms {
            if let Some(CxxType::Function { params, .. }) = self.get_symbol(s).map(|x| &x.ty) {
                if params.len() == arg_tys.len() {
                    return s;
                }
            }
        }
        callee
    }

    /// 在候选集里按实参类型序列挑一个被调函数。
    ///
    /// 与 `refine_method_overload` 同一口径: 先取「参数个数相同且逐类型完全相等」
    /// (精确匹配), 再退到「参数个数相同」(存在隐式转换), 都不中则保留第一个候选
    /// (与既有行为一致, 不让原本可编的 TU 因选不出而失败)。之所以能靠完全相等
    /// 就定下大多数重载: 本后端的隐式转换在 `coerce_args_to_signature` 里才插入,
    /// 实参类型进入决议时仍是写出来的那个类型。
    fn pick_best_candidate(
        &self,
        syms: &[SymbolId],
        arg_tys: &[CxxType],
        arg_is_lvalue: &[bool],
    ) -> Option<SymbolId> {
        if syms.is_empty() {
            return None;
        }
        if syms.len() == 1 {
            return Some(syms[0]);
        }
        for &s in syms {
            if let Some(CxxType::Function {
                params,
                is_volatile,
                ..
            }) = self.get_symbol(s).map(|x| &x.ty)
            {
                let _ = is_volatile;
                if rank_candidate_params(params, arg_tys, arg_is_lvalue) == ParamArgRank::Exact {
                    return Some(s);
                }
            }
        }
        // D87: 只差「加 cv」的一档排在精确之后、同元数回退之前。两个症状同根:
        // 没有这一位时 `U(const S*)` 与 `U(S*)` 是同一个类型值, 于是按声明顺序选
        // 错支 (两支函数体不同值就是静默错值)。
        for &s in syms {
            if let Some(CxxType::Function { params, .. }) = self.get_symbol(s).map(|x| &x.ty) {
                if rank_candidate_params(params, arg_tys, arg_is_lvalue) == ParamArgRank::Qualify {
                    return Some(s);
                }
            }
        }
        for &s in syms {
            if let Some(CxxType::Function { params, .. }) = self.get_symbol(s).map(|x| &x.ty) {
                if params.len() == arg_tys.len() {
                    return Some(s);
                }
            }
        }
        Some(syms[0])
    }

    /// 自由函数的重载选定: 名字查找只能拿到重载集的**第一个**候选, 这里按实参
    /// 类型在同作用域同名候选里重选。
    ///
    /// 为什么必须有: 不做这一步时 `f(1.0)` 会调进 `f(int)` (浮点→整数转换被
    /// 当成可用匹配), 轻则算错值, 重则把 `double` 返回值当指针解引用。候选取
    /// 「被调符号自己的声明作用域」而不是「当前作用域向外」: 调用点可能是限定名
    /// (`ns::f(1.0)`), 此时重载兄弟只存在于 `ns` 的作用域里。
    fn refine_free_function_overload(
        &self,
        callee: SymbolId,
        arg_tys: &[CxxType],
        arg_is_lvalue: &[bool],
    ) -> SymbolId {
        let Some(sym) = self.get_symbol(callee) else {
            return callee;
        };
        if !matches!(sym.kind, CxxSymbolKind::Function) {
            return callee;
        }
        let name = sym.name.clone();
        let scope = sym.scope;
        let mut syms: Vec<SymbolId> = self
            .lookup_qualified(scope, &name)
            .into_iter()
            .filter(|&s| {
                matches!(self.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Function))
            })
            .collect();
        if syms.is_empty() {
            return callee;
        }
        if !syms.contains(&callee) {
            syms.push(callee);
        }
        self.pick_best_candidate(&syms, arg_tys, arg_is_lvalue)
            .unwrap_or(callee)
    }

    /// 实参类型序列 (取不到的项直接跳过, 与 `refine_method_overload` 同一处理)。
    fn arg_type_list(&self, args: &[HirExprId]) -> Vec<CxxType> {
        args.iter()
            .filter_map(|id| self.hir.exprs.get(id.0).map(|e| e.ty.clone()))
            .collect()
    }

    /// 实参值类别序列 (与 `arg_type_list` 同一 `filter_map` 条件, 下标对齐)。
    /// D131: 重载决议要区分左值/右值实参才能正确排 `T&` vs `T&&`，而值类别不进
    /// 类型层, 故在此从 HirExpr 形态现取。
    fn arg_is_lvalue_list(&self, args: &[HirExprId]) -> Vec<bool> {
        args.iter()
            .filter_map(|id| self.hir.exprs.get(id.0).map(|e| self.hir_expr_is_lvalue(e)))
            .collect()
    }

    /// 保守的 glvalue 判定: 具名对象 (局部/全局/形参)、字段访问、下标、解引用、
    /// 基类调整、方法引用、逗号取其右、条件取两支均为 glvalue 时才当 glvalue ——
    /// 这些都是「指着一个已存在对象」的形态。其余 (调用返回、`new`、字面量、取址、
    /// 构造、转换等) 一律 prvalue。拿不准时回 `false`（走旧行为, 宁保守勿冒险）。
    fn hir_expr_is_lvalue(&self, e: &crate::cpp::hir::HirExpr) -> bool {
        use crate::cpp::hir::HirExprKind as K;
        match &e.kind {
            K::Local(_) | K::Global(_) | K::FieldAccess { .. } | K::MethodRef { .. } => true,
            K::BaseCast { .. } | K::VBaseAdjust { .. } => true,
            K::Dereference(_) | K::Index { .. } => true,
            K::Comma { rhs, .. } => self.hir_id_is_lvalue(*rhs),
            K::Conditional {
                then_expr,
                else_expr,
                ..
            } => self.hir_id_is_lvalue(*then_expr) && self.hir_id_is_lvalue(*else_expr),
            _ => false,
        }
    }

    /// `hir_expr_is_lvalue` 的 id 入口 (查不到表达式时保守当 rvalue)。
    fn hir_id_is_lvalue(&self, id: crate::cpp::hir::HirExprId) -> bool {
        self.hir
            .exprs
            .get(id.0)
            .map(|e| self.hir_expr_is_lvalue(e))
            .unwrap_or(false)
    }

    /// 实参类型的**关联命名空间** ([basic.lookup.argdep]/2)。
    ///
    /// 类类型必须在这里解: `adl::extract_class_namespace` 只拿到 `ClassId` 而无
    /// 符号表, 一直返回空 (因此以前只靠 ADL 的名字全部报 `undeclared identifier`)。
    /// 本方法沿类符号所在作用域向上收集 `ns_name`: [basic.lookup.argdep]/2 把
    /// 关联命名空间定义为「类的最终 enclosing namespace」及其外层命名空间, 逐级
    /// 收集恰好对应这条规则 (内层在前)。
    fn adl_namespaces_for_type(&self, ty: &CxxType) -> Vec<String> {
        let CxxType::Class(class_id) = ty else {
            return crate::cpp::adl::collect_adl_namespaces_for_type(ty);
        };
        let Some(sym) = self.get_symbol(class_id.as_symbol()) else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        let mut scope = Some(sym.scope);
        while let Some(sid) = scope {
            let s = match self.scopes.get(sid.0) {
                Some(s) => s,
                None => break,
            };
            if let Some(name) = &s.ns_name {
                if !name.is_empty() && !out.contains(name) {
                    out.push(name.clone());
                }
            }
            scope = s.parent;
        }
        out
    }

    /// 纯 ADL 调用的入口: 只对「名字形态的被调物」尝试, 其余一律返回 `None`
    /// (交给调用点原本的报错路径)。实参已经建好, 这里不重复建。
    fn adl_call_from_built_args(
        &mut self,
        callee: &CppExpr,
        hir_args: Vec<HirExprId>,
    ) -> Option<Result<HirExprId, String>> {
        let CppExpr::Ident(name) = callee else {
            return None;
        };
        let mut namespaces: Vec<String> = Vec::new();
        for id in &hir_args {
            let ty = self.hir.exprs.get(id.0).map(|e| e.ty.clone())?;
            namespaces.extend(self.adl_namespaces_for_type(&ty));
        }
        namespaces.sort();
        namespaces.dedup();
        if namespaces.is_empty() {
            return None;
        }
        let mut candidates: Vec<SymbolId> = Vec::new();
        for ns in &namespaces {
            let Some(ns_scope) = self.find_namespace_scope(ns) else {
                continue;
            };
            for sym in self.lookup_qualified(ns_scope, name) {
                if !matches!(self.get_symbol(sym).map(|s| s.kind), Some(CxxSymbolKind::Function))
                    || candidates.contains(&sym)
                {
                    continue;
                }
                candidates.push(sym);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        Some(self.build_adl_call_with(name, hir_args, candidates))
    }

    /// 纯 ADL 调用 ([basic.lookup.argdep]): 被调名来自实参类型所属命名空间。
    ///
    /// 候选选定与限定调用走同一口径 (`pick_best_candidate`): 只拿第一个候选时,
    /// 同名的多个重载会按声明顺序误选。
    fn build_adl_call_with(
        &mut self,
        name: &str,
        hir_args: Vec<HirExprId>,
        candidates: Vec<SymbolId>,
    ) -> Result<HirExprId, String> {
        let arg_tys = self.arg_type_list(&hir_args);
        let arg_is_lvalue = self.arg_is_lvalue_list(&hir_args);
        let Some(best) = self.pick_best_candidate(&candidates, &arg_tys, &arg_is_lvalue) else {
            return Err(format!("undeclared identifier: {name}"));
        };
        let callee_ty = self
            .get_symbol(best)
            .map(|s| s.ty.clone())
            .unwrap_or(CxxType::Void);
        let ret_ty = match &callee_ty {
            CxxType::Function { ret, .. } => (**ret).clone(),
            _ => CxxType::Void,
        };
        // 直接调用的实参按被调函数签名做隐式转换 (与限定调用同一条规则)。
        let hir_args = if matches!(callee_ty, CxxType::Function { .. }) {
            self.coerce_args_to_signature(hir_args, &callee_ty, false)?
        } else {
            hir_args
        };
        Ok(self.add_expr(
            HirExprKind::Call {
                callee: HirCallee::Direct(best),
                args: hir_args,
            },
            ret_ty,
        ))
    }

    /// 把声明处的顶层 `const` 记到对象符号上。
    ///
    /// 对象的 cv 限定是重载决议的输入, 与已有的 `is_volatile` 同一承载方式
    /// (符号级标记), 避免再维护一份会与各消费点漂移的类型副本。
    fn mark_object_const(&mut self, sym: SymbolId, is_const: bool) {
        if is_const {
            if let Some(s) = self.symbols.get_mut(sym.0) {
                s.is_const = true;
            }
        }
    }

    /// 解引用表达式 `*p` 所得对象的 cv。
    ///
    /// `*this` 是一条独立的口径: `this` 的所指 cv 恒等于所在成员函数的 cv。
    /// 其余指针/引用走 [`denoted_object_is_const`] —— D87 之前所指 cv 从未进入
    /// 类型层 (`const M *p` 与 `M *const p` 都降成 `Pointer(Class(M))`), 所以
    /// `p->f()` 只能一律按非 const 选候选; 现在两者在类型里已分家, 指针自身的
    /// const (`M *const p`) 仍不会被算到所指对象头上。
    fn dereferent_is_const_object(&self, inner: HirExprId) -> bool {
        match self.hir.exprs.get(inner.0).map(|e| &e.kind) {
            Some(HirExprKind::This) => self.current_fn_is_const,
            _ => self
                .hir
                .exprs
                .get(inner.0)
                .map(|e| denoted_object_is_const(&e.ty))
                .unwrap_or(false),
        }
    }

    /// 重载集里 const 限定候选的选定辅助: 隐式对象实参是否为 const 对象。
    ///
    /// 覆盖 `const M c; c.f()` (Local/Global 符号的顶层 cv)、const 成员函数体内
    /// 的 `this->f()` / 裸调 `f()`、沿 `a.b.f()` 链传递的 const 性, 以及 D87 补上的
    /// `p->f()` / `pr->f()` —— 后两者走 [`denoted_object_is_const`], 按指针/引用类型
    /// 那一层的 `to_cv` 定夺。D298 补 `r.f()` (`r` 是 `const M &` 变量或形参): 隐式对象
    /// 实参是**所指对象**, 引用本身不带 cv 位。
    fn expr_is_const_object(&self, object: HirExprId) -> bool {
        let Some(expr) = self.hir.exprs.get(object.0) else {
            return false;
        };
        match &expr.kind {
            HirExprKind::Local(sym) | HirExprKind::Global(sym) => {
                let Some(sym) = self.get_symbol(*sym) else {
                    return false;
                };
                if sym.is_const {
                    return true;
                }
                // D298 [dcl.ref]/1: **引用不是对象, 它是所指对象的另一个名字** —— 所以
                // `const M &r; r.f()` 的隐式对象实参是那个 const `M`。符号 `r` 自己不带
                // const 位 (引用的顶层 cv 被 [dcl.ref]/1 忽略, 存的是「所指是不是 const」),
                // 过去这一支只看 `is_const` ⇒ 引用形参的 const 对象被当成非 const 交给
                // 重载决议 ⇒ 选中非 const 版 (实测 `fits (b.u.coeffs[1])` 里 `b : const box &`
                // 拿到 `val_res`, 与 native 通道按 cv 折出的 `ref_res` 分叉 ⇒ 调用点把
                // 一个类型的对象塞进另一个类型的引用形参)。
                // 只补**引用**: `p->f()` 那条已经有 `Dereference` 支按所指 cv 定夺,
                // 指针变量本身不是所指对象, 这里把它算成 const 会越过那一层。
                matches!(
                    sym.ty,
                    CxxType::LValueRef { .. } | CxxType::RValueRef { .. }
                ) && denoted_object_is_const(&sym.ty)
            },
            HirExprKind::FieldAccess { object, .. } | HirExprKind::MethodRef { object, .. } => {
                self.expr_is_const_object(*object)
            },
            // `c.f()` 的隐式对象实参是 `&c`: 取地址不改变所指对象的 cv。
            HirExprKind::AddressOf(inner) => self.expr_is_const_object(*inner),
            HirExprKind::Dereference(inner)
            | HirExprKind::UnaryOp {
                op: crate::cpp::hir::UnaryOp::Deref,
                operand: inner,
            } => self.dereferent_is_const_object(*inner),
            HirExprKind::UnaryOp {
                op: crate::cpp::hir::UnaryOp::AddrOf,
                operand: inner,
            } => self.expr_is_const_object(*inner),
            // 子对象调整 (基类转换 / 虚基 vbtable 读取) 同样保持 cv。
            HirExprKind::BaseCast { object, .. } | HirExprKind::VBaseAdjust { object, .. } => {
                self.expr_is_const_object(*object)
            },
            HirExprKind::Cast { expr, kind, .. } => {
                // `const_cast` 明确可以剥掉 const, 其余转换保持对象 cv。
                !matches!(kind, crate::cpp::hir::CastKind::Const)
                    && self.expr_is_const_object(*expr)
            },
            HirExprKind::This => self.current_fn_is_const,
            HirExprKind::Comma { rhs, .. } => self.expr_is_const_object(*rhs),
            _ => false,
        }
    }

    /// 类外定义的方法体与类内声明是同一个实体: 复用已登记的符号。
    ///
    /// 匹配键 = kind + 名字 + 形参类型序列 + const 限定。只看名字会把重载集
    /// `f(int)` / `f(double)` 顶掉; 完全不看签名则多态层无从区分。
    /// 找不到时返回 None (类内没写过原型就定义: 当作新成员登记)。
    fn find_class_member_symbol(
        &self,
        class_id: ClassId,
        name: &str,
        kind: CxxSymbolKind,
        param_tys: &[CxxType],
        is_const: bool,
    ) -> Option<SymbolId> {
        let info = self.get_class_info(class_id)?;
        let candidates: Vec<SymbolId> = match kind {
            CxxSymbolKind::Constructor => info.constructors.clone(),
            CxxSymbolKind::Destructor => info.destructor.into_iter().collect(),
            _ => info.methods.clone(),
        };
        candidates.into_iter().find(|&sym| {
            let Some(s) = self.get_symbol(sym) else {
                return false;
            };
            if s.kind != kind || s.name != name {
                return false;
            }
            match &s.ty {
                CxxType::Function {
                    params,
                    is_const: c,
                    ..
                } => {
                    c == &is_const
                        && params.len() == param_tys.len()
                        && params.iter().zip(param_tys).all(|(a, b)| a == b)
                },
                _ => false,
            }
        })
    }

    /// 把类外定义的形参表降级为 `CxxType` 序列。
    fn out_of_line_param_types(
        &mut self,
        params: &[(String, crate::cpp::mangle::MangleType)],
    ) -> Result<Vec<(String, CxxType)>, String> {
        let mut out = Vec::with_capacity(params.len());
        for (pname, pty) in params {
            out.push((pname.clone(), self.convert_type(pty)?));
        }
        Ok(out)
    }


    /// D273: 类外定义的限定前缀 `Tpl<实参>::m` 若指向**已实例化**的特化, 且 `m` 在该实例
    /// 类体里是**成员模板**, 给出那枚实例类; 任一环不成立一律 `None` (由调用方如实硬错),
    /// 不退到主模板, 也不凭空登记第二个实体。
    ///
    /// 判据取自实例类的 **AST 成员表**: sema 不给成员模板建符号 (本文件
    /// `CppDecl::Template { .. } => Ok(())` 那条臂, 台账 #44), 所以问的是「`m` 在这类里
    /// 是不是模板」, 而不是「`m` 有没有符号」—— 后者在成员模板上恒为假, 拿它当判据就等于
    /// 什么也没查。
    ///
    /// 成员模板在 dcc 的 AST 里是 `CppDecl::Template { decl: CppDecl::FreeFn { is_static,
    /// .. } }` (**不是** `MemberFn`) —— 实测 `DCC_D196_DEBUG` 对 `gcc/is-a.h` 的
    /// `template <typename U> static inline bool test (U *p);` 打出的正是
    /// `Template { decl: FreeFn { name: "test", is_static: true, .. } }`, 而单态化后的
    /// `__dcc_template_is_a_helper_p_der_s members=Discriminant(12)` 就是这一条。
    /// 上一版按 `MemberFn` 匹配, 因此整道闸一次都没命中 (f1/e1/genattr 首错不变, 套件与
    /// 基线逐字相同) —— 这条判据的形状必须以实测为准, 不能按名字猜。
    fn out_of_line_member_template_class(
        &self,
        class: &str,
        member: &str,
    ) -> Option<ClassId> {
        let parts = crate::cpp::template::split_qualified_depth0(class);
        let last = *parts.last()?;
        let (base, args_text) = crate::cpp::template::split_template_id_segment(last);
        let args_text = args_text?;
        let args = self.templates.written_spec_args(base, args_text)?;
        if args.is_empty() {
            return None;
        }
        let walked: Vec<String> = parts[..parts.len() - 1]
            .iter()
            .map(|s| s.trim().to_string())
            .collect();
        let cls = *self
            .template_instance_class_symbols_at(&walked, base, &args)
            .first()?;
        let sym_name = self.get_symbol(cls)?.name.clone();
        let body = self.templates.inst_cache.values().find_map(|d| match d {
            CppDecl::Class(c) if c.name == sym_name => Some(c),
            _ => None,
        })?;
        body.members
            .iter()
            .any(|m| matches!(m, CppDecl::Template { decl, .. }
                if matches!(&**decl, CppDecl::FreeFn { name, .. } if *name == member)))
            .then_some(ClassId::from(cls))
    }

    /// D281 [class.static.mdecl]/1: 成员函数的**静态性只写在类内声明上** —— 类外定义
    /// 不得重复 `static`。 normally 那条静态性由类内声明建的 Method 符号带着, 类外定义
    /// 经 [`Self::build_function`] 的 `is_static |= …` 单调吸收合并。成员模板是唯一的
    /// 例外: sema 不给 `CppDecl::Template` 成员建符号 (本文件那条臂, 台账 #44), 类外
    /// 定义只能新建实体, 于是静态性在「声明那一行」丢失 —— 实测 `/tmp/d280/r1.cpp`
    /// (`gcc/is-a.h:196` 声明 + `gcc/rtl.h:476` 类外定义) 把
    /// `static bool test (U *p)` 建成**非静态**成员, 限定名调用如实报
    /// `cannot use member function 'is_a_helper::test' without an object`。
    /// 静态性的真源就是 AST 里那条类内声明, 这里按 (实例类, 成员名) 问它一次。
    fn member_template_decl_is_static(&self, class_id: ClassId, member: &str) -> bool {
        let Some(sym_name) = self
            .get_symbol(class_id.as_symbol())
            .map(|s| s.name.clone())
        else {
            return false;
        };
        let Some(body) = self.templates.inst_cache.values().find_map(|d| match d {
            CppDecl::Class(c) if c.name == sym_name => Some(c),
            _ => None,
        }) else {
            return false;
        };
        body.members.iter().any(|m| {
            matches!(m, CppDecl::Template { decl, .. }
                if matches!(&**decl,
                    CppDecl::FreeFn { name, is_static, .. } | CppDecl::MemberFn { name, is_static, .. }
                    if *name == member && *is_static))
        })
    }

    /// 类外定义 `int V::fv() { ... }`。
    fn build_out_of_line_member_fn(
        &mut self,
        class: &str,
        name: &str,
        ret: &crate::cpp::mangle::MangleType,
        params: &[(String, crate::cpp::mangle::MangleType)],
        body: &CppBody,
        quals: MemberFnQuals,
    ) -> Result<(), String> {
        // D273 [basic.def.outside]/2 + [temp.expl.spec]/1: 「为某个类模板特化定义一个
        // **成员模板**」与「定义一个非模板成员」是两条规则 —— 只有后者必须写 `template<>`
        // (D204 钉住的 `tr<int>::f` / `wi::traits<int>::get` 都是**非模板**静态成员,
        // g++ 对它们报 `specializing member ... requires 'template<>' syntax`)。前者是
        // 合法书写: `gcc/is-a.h:196` 声明 `template <typename U> static inline bool test
        // (U *p);`, `gcc/rtl.h:476` 与 `gcc/gimple.h:964` 起成十处给具体特化在类外定义它。
        // 定义成员要求该特化此刻已定义, 也就是 D269 的 `native::outside_class_prefix_ref`
        // 按这条前缀建出来的那枚实例, 所以这里不是放宽 D204 的归属守卫去猜主模板, 而是按
        // 语言规则放行另一类声明 (判据见 `out_of_line_member_template_class`)。
        let class_id = match self
            .resolve_class_path(class)
            .or_else(|| self.out_of_line_member_template_class(class, name))
        {
            Some(id) => id,
            // [basic.def.outside]/1 + [namespace.memdef]/2: 限定前缀也可能是
            // **命名空间** (`int geo::total(const Point& p) { ... }`)。parser 只有词形,
            // 无法区分 `Ns::` 与 `Class::`, 一律发成 `MemberFn`; 持有符号表的 sema 才能
            // 定夺。以前这里直接 `unknown class` 报错, 于是「命名空间里声明 + 类外定义」
            // 的自由函数在 native 路径上完全进不去。
            None => {
                if let Some(ns_scope) = self.find_namespace_scope(class) {
                    return self.build_out_of_line_ns_free_fn(ns_scope, name, ret, params, body);
                }
                return Err(format!("out-of-line member '{}': unknown class '{}'", name, class));
            },
        };
        // D176-C: 与顶层 FreeFn 臂同法 —— 纯 `Auto`/`decltype(auto)` 按
        // [dcl.spec.auto] 从函数体反推返回类型。注: `CppDecl::MemberFn` 没有
        // trailing 返回类型位 (D171 只给了 FreeFn), 故这里只看 `ret`。
        let deduce = Self::deduced_ret_mode(ret);
        let ret_ty = if deduce.is_some() {
            CxxType::Void
        } else {
            self.convert_type(ret)?
        };
        let param_tys = self.out_of_line_param_types(params)?;
        let owner = class_id.as_symbol();
        let existing = self.find_class_member_symbol(
            class_id,
            name,
            CxxSymbolKind::Method,
            &param_tys.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(),
            quals.is_const,
        );
        if std::env::var("DCC_SEMA_TRACE").is_ok() {
            // 类外成员定义的实体只有两条来源: 类内已声明 (复用符号) 或这里新建。
            // 「新建」那一支会不会进 `lookup_in_class` 读的那张类作用域表, 决定了
            // 限定名调用 (`Cls<args>::m`) 能否看见它 —— 不打印就分不清「没建」与
            // 「建在别的作用域」。
            eprintln!(
                "[sema-trace] OOLMEMBER class={} name={} existing={} in_class_scope={:?}",
                class,
                name,
                existing.is_some(),
                self.lookup_in_class(class_id, name).0
            );
        }
        // D-LINKAGE: 类外成员定义 (`Ret C::f() { }`) 的模糊链接只来自显式 `inline`
        // —— 类体外定义不享受 [class.member.functions]/1 的隐式 inline。g++ 实测:
        // 类内定义的 `S::m` = `W`, 类外定义的 `S::dm` = `T`。
        let props = FnSym::method(
            Access::Public,
            owner,
            quals.is_const,
            // D281: 类外定义不许写 `static`, 静态性只能来自类内声明; 成员模板那条声明
            // 在 sema 没有符号, 于是这一位要从 AST 问 (判据见同名函数)。
            quals.is_static || self.member_template_decl_is_static(class_id, name),
        )
        .with_linkage(CxxLinkage::from_decl(false, quals.is_inline));
        let props = match existing {
            Some(sym) => props.on_existing(sym),
            None => props,
        };
        // 体内成员名/`this` 的查找需要类上下文
        let saved_class = self.current_class;
        self.current_class = Some(class_id);
        // D281 [class.member.lookup]/1: 成员名字属于**宿主类作用域**。类外定义第一次
        // 引入这个成员时 (类内没有可复用的声明 —— 成员模板正是这一形: sema 不给
        // `CppDecl::Template` 成员建符号, 台账 #44), 新符号留在原地 = 文件作用域,
        // 两个后果都实测成立:
        //   * `lookup_in_class` 看不见它, 于是限定名调用 `Cls<args>::test (p)` 只能
        //     报 `tpl static access '…::test' is not a value` (`/tmp/d280/r1.cpp`,
        //     真源 `gcc/is-a.h:196` 声明 + `gcc/rtl.h:476` 起成十处类外定义);
        //   * 它反倒出现在**非限定**作用域链上 (同一处落回 `lookup_unqualified` 就
        //     捞到了这个 Method) —— 那是 g++ 拒绝的裸调用形状。
        // 换作用域只改变「符号登记在哪」和体内非限定查找的起点 ([basic.lookup.classref]
        // 本就先看类作用域); Method 的链接名与此无关
        // (`compute_linkage_name` 对 Method 直接返回 None)。
        let saved_scope = self.current_scope;
        if existing.is_none() {
            if let Some(cs) = self.class_scope(class_id) {
                self.current_scope = cs;
            }
        }
        // D176-C: 标记紧贴调用放下 (build_function 入口即消费)。
        self.deduce_ret = deduce;
        let method_sym = self.build_function(name, ret_ty, &param_tys, body, props)?;
        self.current_scope = saved_scope;
        self.current_class = saved_class;
        // 只有类内未声明过的新成员才进 methods: 已声明的那条已在列表里,
        // 再推一次会让布局层把同一个虚函数登记成两条虚槽。
        if existing.is_none() {
            if let Some(info) = self.get_class_info_mut(class_id) {
                info.methods.push(method_sym);
            }
        }
        Ok(())
    }

    /// 自由函数声明与定义是同一实体的匹配键: 名字 + 形参类型序列。
    ///
    /// 与 [`Self::find_class_member_symbol`] 同一口径 (那里额外比 const 限定, 成员函数
    /// 才有): 只看名字会把重载集 `f(int)` / `f(double)` 顶掉。
    fn find_scope_fn_symbol(
        &self,
        scope: ScopeId,
        name: &str,
        param_tys: &[CxxType],
    ) -> Option<SymbolId> {
        self.lookup_qualified(scope, name).into_iter().find(|&sym| {
            let Some(s) = self.get_symbol(sym) else {
                return false;
            };
            if s.kind != CxxSymbolKind::Function || s.name != name {
                return false;
            }
            match &s.ty {
                CxxType::Function { params, .. } => {
                    params.len() == param_tys.len()
                        && params.iter().zip(param_tys).all(|(a, b)| a == b)
                },
                _ => false,
            }
        })
    }

    /// 命名空间作用域自由函数的类外定义 `int ns::f(...) { ... }`。
    ///
    /// 必须复用命名空间里那条声明的符号 ([basic.def.outside]: 声明与定义是同一实体);
    /// 另建符号会让同一链接名出现两份定义 (链接期 multiple definition)。
    fn build_out_of_line_ns_free_fn(
        &mut self,
        ns_scope: ScopeId,
        name: &str,
        ret: &crate::cpp::mangle::MangleType,
        params: &[(String, crate::cpp::mangle::MangleType)],
        body: &CppBody,
    ) -> Result<(), String> {
        // D176-C: 与顶层 FreeFn 臂同法 (纯推导形从函数体反推)。
        let deduce = Self::deduced_ret_mode(ret);
        let ret_ty = if deduce.is_some() {
            CxxType::Void
        } else {
            self.convert_type(ret)?
        };
        let param_tys = self.out_of_line_param_types(params)?;
        let param_views: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
        let existing = self.find_scope_fn_symbol(ns_scope, name, &param_views);
        let outer = self.current_scope;
        self.current_scope = ns_scope;
        // D-LINKAGE: 定义在 `ns::` 里的自由函数, 链接性按**该命名空间**判:
        // 匿名命名空间 => 内部链接 ([basic.link]/5)。类外定义按 [class.mem]/1
        // 不得重复写 `static`/`inline`, 所以这里不再读本条声明的位旗 —— 命名空间
        // 里那条声明已经把它 join 进同一个符号了。
        let linkage = self.unnamed_namespace_linkage();
        let props = FnSym::free_fn(Access::Public);
        let props = match existing {
            Some(sym) => props.on_existing(sym),
            None => props,
        }
        .with_linkage(linkage);
        // D176-C: 标记紧贴调用放下 (build_function 入口即消费)。
        self.deduce_ret = deduce;
        let built = self.build_function(name, ret_ty, &param_tys, body, props);
        self.current_scope = outer;
        let fn_sym = built?;
        self.hir.top_level.push(HirTopLevelDecl::Function(fn_sym));
        Ok(())
    }

    /// 类外定义 `V::V(int) : x(1) { ... }`。
    /// 为命名空间作用域的类对象生成动态初始化函数。
    ///
    /// 形态与 g++ 一致: 一个无参函数, 体里先构造对象 (C1 完整对象变体),
    /// 再用 `__cxa_atexit` 登记它的析构 (D1); 函数地址由 native 发射端放进
    /// `.init_array`, 运行期在 `main` 之前被 libc 调用。
    fn register_global_dynamic_init(
        &mut self,
        object: SymbolId,
        class_id: ClassId,
    ) -> Result<(), String> {
        let needs_ctor = self.class_needs_construction(class_id);
        let needs_dtor = self.class_needs_destruction(class_id);
        if !needs_ctor && !needs_dtor {
            return Ok(());
        }
        let obj_link = self
            .get_symbol(object)
            .map(|s| s.linkage_name.clone().unwrap_or_else(|| s.name.clone()))
            .unwrap_or_default();
        let fn_link = format!("__dcc_global_init_{obj_link}");
        let fn_sym = {
            let fn_ty = CxxType::Function {
                ret: Box::new(CxxType::Void),
                params: Vec::new(),
                is_const: false,
                is_volatile: false,
                ref_qual: None,
            };
            let sym =
                self.add_symbol(fn_link.clone(), CxxSymbolKind::Function, fn_ty, Access::Private);
            if let Some(s) = self.symbols.get_mut(sym.0) {
                s.linkage_name = Some(fn_link);
                // D175: 这个初始化函数**没有链接** —— 它是本 TU 合成的产物, 名字
                // 也不该被别的 TU 看到 ([basic.link]/6: 没有链接的名字不可跨 TU
                // 引用)。g++ 实测同一份代码发的是 `t _GLOBAL__sub_I_gs`(局部)。
                // 发成强 `T` 时, 两个 TU 各有同名 `__dcc_global_init_<obj>` 就是
                // `multiple definition`, 而对象本身是内部链接时更是**静默错值**。
                s.linkage = CxxLinkage::Internal;
            }
            sym
        };
        let mut stmts: Vec<HirStmtId> = Vec::new();
        if needs_ctor {
            let ctor = self.resolve_ctor_symbol(class_id, &[]);
            let obj_ref = self.add_expr(HirExprKind::Global(object), CxxType::Class(class_id));
            let place = self.add_expr(
                HirExprKind::AddressOf(obj_ref),
                CxxType::ptr(Box::new(CxxType::Class(class_id))),
            );
            let built = self.add_expr(
                HirExprKind::Construct {
                    class: class_id,
                    place,
                    args: Vec::new(),
                    variant: crate::cpp::hir::CtorVariant::Complete,
                    ctor,
                },
                CxxType::Class(class_id),
            );
            stmts.push(self.add_stmt(HirStmtKind::Expr(built)));
        }
        if needs_dtor {
            let dtor = self.class_dtor_symbol(class_id);
            if let Some(dtor) = dtor {
                let atexit = self.runtime_function_symbol(
                    "__cxa_atexit",
                    CxxType::Integer {
                        bits: 32,
                        signed: true,
                    },
                    vec![
                        CxxType::ptr(Box::new(CxxType::Void)),
                        CxxType::ptr(Box::new(CxxType::Void)),
                        CxxType::ptr(Box::new(CxxType::Void)),
                    ],
                );
                let dtor_ref = self.add_expr(
                    HirExprKind::Global(dtor),
                    self.get_symbol(dtor)
                        .map(|s| s.ty.clone())
                        .unwrap_or(CxxType::Void),
                );
                let dtor_arg = self.add_expr(
                    HirExprKind::AddressOf(dtor_ref),
                    CxxType::ptr(Box::new(CxxType::Void)),
                );
                let obj_ref = self.add_expr(HirExprKind::Global(object), CxxType::Class(class_id));
                let obj_arg = self.add_expr(
                    HirExprKind::AddressOf(obj_ref),
                    CxxType::ptr(Box::new(CxxType::Void)),
                );
                let null_handle =
                    self.add_expr(HirExprKind::NullPtr, CxxType::ptr(Box::new(CxxType::Void)));
                let call = self.add_expr(
                    HirExprKind::Call {
                        callee: HirCallee::Direct(atexit),
                        args: vec![dtor_arg, obj_arg, null_handle],
                    },
                    CxxType::Integer {
                        bits: 32,
                        signed: true,
                    },
                );
                stmts.push(self.add_stmt(HirStmtKind::Expr(call)));
            }
        }
        let body = self.add_body(stmts);
        self.hir.functions.push(HirFunction {
            symbol: fn_sym,
            body,
            params: Vec::new(),
            ret_ty: CxxType::Void,
        });
        self.hir.global_inits.push(crate::cpp::hir::HirGlobalInit {
            function: fn_sym,
            object,
        });
        Ok(())
    }

    /// 声明一个 C++ runtime 外部函数符号 (`__cxa_atexit` 等)。
    ///
    /// 只有原型、没有函数体 (`body.is_decl` 语义), 因此不会被发射成本 TU 的
    /// 定义; 链接名固定为源符号名, 链接期解析到 libc/libstdc++ 的实现。
    fn runtime_function_symbol(
        &mut self,
        name: &str,
        ret: CxxType,
        params: Vec<CxxType>,
    ) -> SymbolId {
        if let Some(existing) = self
            .symbols
            .iter()
            .find(|s| s.kind == CxxSymbolKind::Function && s.linkage_name.as_deref() == Some(name))
        {
            return existing.id;
        }
        let ty = CxxType::Function {
            ret: Box::new(ret),
            params,
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        let sym = self.add_symbol(name.to_string(), CxxSymbolKind::Function, ty, Access::Public);
        if let Some(s) = self.symbols.get_mut(sym.0) {
            s.linkage_name = Some(name.to_string());
        }
        sym
    }

    /// 类的析构函数符号: 用户写的或隐式合成的 (`synthesize_implicit_dtor` 已
    /// 把它填回 `ClassInfo.destructor`)。
    fn class_dtor_symbol(&self, class_id: ClassId) -> Option<SymbolId> {
        self.get_class_info(class_id).and_then(|i| i.destructor)
    }

    fn build_out_of_line_ctor(
        &mut self,
        class: &str,
        params: &[(String, crate::cpp::mangle::MangleType)],
        inits: &[crate::cpp::parser::CppCtorInit],
        body: &CppBody,
        is_inline: bool,
    ) -> Result<(), String> {
        let class_id = self
            .resolve_class_path(class)
            .ok_or_else(|| format!("out-of-line constructor: unknown class '{}'", class))?;
        let param_tys = self.out_of_line_param_types(params)?;
        let owner = class_id.as_symbol();
        let ctor_name = self
            .get_symbol(owner)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| class.to_string());
        let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
        let existing = self.find_class_member_symbol(
            class_id,
            &ctor_name,
            CxxSymbolKind::Constructor,
            &plain,
            false,
        );
        let props = match existing {
            Some(sym) => FnSym::ctor_existing(Access::Public, owner, sym),
            None => FnSym::ctor(Access::Public, owner),
        }
        // D175: 类**体外**的构造定义只有显式 `inline` 才是模糊链接
        // ([dcl.fct.spec]/4); 类体内定义走 `build_class_member` 的 Ctor 臂,
        // 那条由 parser 的 `inject_class_name` 已经把隐式 inline 打上了。
        .with_linkage(CxxLinkage::from_decl(false, is_inline));
        let saved_class = self.current_class;
        self.current_class = Some(class_id);
        let ctor_sym =
            self.build_constructor(&ctor_name, &param_tys, inits, body, props, class_id)?;
        self.current_class = saved_class;
        if existing.is_none() {
            if let Some(info) = self.get_class_info_mut(class_id) {
                info.constructors.push(ctor_sym);
            }
        }
        Ok(())
    }

    /// 类外定义 `V::~V() { ... }`。
    ///
    /// `is_inline` = 本条声明写了 `inline` ([dcl.fct.spec]/4)。类**体外**的析构
    /// 定义没有隐式 inline (那条是 [class.member.functions]/1 的类体内规则),
    /// 所以只有显式 `inline` 才给模糊链接。
    fn build_out_of_line_dtor(
        &mut self,
        class: &str,
        body: &CppBody,
        is_inline: bool,
    ) -> Result<(), String> {
        let class_id = self
            .resolve_class_path(class)
            .ok_or_else(|| format!("out-of-line destructor: unknown class '{}'", class))?;
        let owner = class_id.as_symbol();
        let dtor_name = self
            .get_symbol(owner)
            .map(|s| format!("~{}", s.name))
            .ok_or_else(|| format!("out-of-line destructor: unknown class '{}'", class))?;
        let existing = self.find_class_member_symbol(
            class_id,
            &dtor_name,
            CxxSymbolKind::Destructor,
            &[],
            false,
        );
        let props = match existing {
            Some(sym) => FnSym::dtor_existing(Access::Public, owner, sym),
            None => FnSym::dtor(Access::Public, owner),
        }
        .with_linkage(CxxLinkage::from_decl(false, is_inline));
        let saved_class = self.current_class;
        self.current_class = Some(class_id);
        let dtor_sym = self.build_function(&dtor_name, CxxType::Void, &[], body, props)?;
        self.current_class = saved_class;
        if existing.is_none() {
            if let Some(info) = self.get_class_info_mut(class_id) {
                info.methods.push(dtor_sym);
                info.destructor = Some(dtor_sym);
            }
        }
        // D302: 走到这一支说明类外给出了析构**定义**, 即 user-provided
        // ([class.dtor]/4)。类外写 `= default` 也不是「第一次声明」, 同样不平凡 ——
        // 因此这里不需要看声明上的 default 位。
        if let Some(info) = self.get_class_info_mut(class_id) {
            info.dtor_written = info.dtor_written.max(WrittenDtor::UserProvided);
        }
        // 类外定义才是析构**实体**: 类内只写了原型时, 下面两件收尾动作在
        // 类内路径里因 `body.is_decl` 被跳过, 必须在定义处补上 (与类内定义
        // 路径同一不变式, 见 CppDecl::Dtor 分支):
        //   * 入口写自己类的 vptr —— 缺失时析构体内的虚调用会派发到最派生类;
        //   * D2 基子对象变体 `<class>_dtor_base` —— 缺失时派生类析构收尾
        //     链接期 undefined。
        if !body.is_decl {
            let is_virtual_dtor = self
                .get_class_info(class_id)
                .map(|info| {
                    info.destructor == Some(dtor_sym)
                        && info.virtual_methods.iter().any(|v| v.symbol == dtor_sym)
                })
                .unwrap_or(false);
            if is_virtual_dtor {
                let dtor_body_id = self.hir.functions.last().unwrap().body;
                // `this` 的构建需要当前类上下文 (与类内定义路径同一前提), 故这里
                // 临时把 current_class 指回本类。
                self.current_class = Some(class_id);
                let this_expr = self.build_expr(&CppExpr::This)?;
                self.current_class = saved_class;
                let set_self_vptr = self.add_stmt(HirStmtKind::SetVTablePtr {
                    class: class_id,
                    place: this_expr,
                    complete: false,
                });
                let body_data = &mut self.hir.bodies[dtor_body_id.0];
                body_data.stmts.insert(0, set_self_vptr);
            }
            self.emit_dtor_base_variant(class_id, dtor_sym);
        }
        Ok(())
    }

    /// [basic.link]/6: 同一作用域里同名且**同签名**的两条声明指同一个实体。
    /// 在本作用域 (`scope`) 找已登记的等价函数符号, 找到就复用, 让后到的那条声明
    /// 的链接性经由 `join` 吸收进同一个符号。
    ///
    /// 只认 namespace 作用域的 `Function`: `Method`/`Ctor`/`Dtor` 的类外定义走
    /// `FnSym::existing` 那条路 (由类符号表给出), 而 `owner` 非空的符号属于某个类,
    /// 按名跨类合并会把两个不同类的同名方法并成一个 —— 那是比重复符号更糟的错。
    fn find_fn_redeclaration(&self, name: &str, fn_ty: &CxxType, kind: CxxSymbolKind) -> Option<SymbolId> {
        if kind != CxxSymbolKind::Function {
            return None;
        }
        self.symbols.iter().find(|s| {
            s.kind == CxxSymbolKind::Function
                && s.owner.is_none()
                && s.scope == self.current_scope
                && s.name == name
                && s.ty == *fn_ty
        }).map(|s| s.id)
    }

    /// D176-C: 声明的返回类型词形是否是「推导返回类型」([dcl.spec.auto]/1)。
    /// `Some(mode)` ⇒ 调用方按占位 `Void` 登记并放下标记; `None` ⇒ 普通类型。
    fn deduced_ret_mode(ret_src: &MangleType) -> Option<DeduceRet> {
        match ret_src {
            MangleType::Auto => Some(DeduceRet::Auto),
            MangleType::DecltypeAuto => Some(DeduceRet::DecltypeAuto),
            _ => None,
        }
    }

    /// D176-C: 收集一个已构建函数体里**本层** `return` 语句所返回表达式的类型。
    ///
    /// 只走本体的语句树; 嵌套函数 (lambda / 局部类成员) 的返回在 HIR 里是**另一条
    /// `HirFunction`**, 不混进本体的语句序列, 因此这里不会被内层 return 污染。
    fn collect_return_operand_types(
        &self,
        stmts: &[HirStmtId],
        out: &mut Vec<(CxxType, bool)>,
    ) {
        for sid in stmts {
            let Some(st) = self.hir.stmts.get(sid.0) else {
                continue;
            };
            match &st.kind {
                HirStmtKind::Return(e) => {
                    let ty = match e {
                        Some(id) => self.hir.exprs[id.0].ty.clone(),
                        None => CxxType::Void,
                    };
                    out.push((ty, e.is_none()));
                },
                HirStmtKind::Compound(inner) => self.collect_return_operand_types(inner, out),
                HirStmtKind::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    self.collect_stmt_returns(then_body, out);
                    if let Some(b) = else_body {
                        self.collect_stmt_returns(b, out);
                    }
                },
                HirStmtKind::While { body, .. }
                | HirStmtKind::DoWhile { body, .. }
                | HirStmtKind::Switch { body, .. }
                | HirStmtKind::Case { body, .. }
                | HirStmtKind::Default(body)
                | HirStmtKind::Label(_, body) => self.collect_stmt_returns(body, out),
                HirStmtKind::For {
                    init, body, cond, inc
                } => {
                    if let Some(i) = init {
                        self.collect_stmt_returns(i, out);
                    }
                    self.collect_stmt_returns(body, out);
                    for c in cond.iter().chain(inc.iter()) {
                        if let Some(st) = self.hir.exprs.get(c.0) {
                            self.collect_expr_returns(st, out);
                        }
                    }
                },
                HirStmtKind::Try { body, handlers } => {
                    self.collect_stmt_returns(body, out);
                    for h in handlers {
                        self.collect_stmt_returns(&h.body, out);
                    }
                },
                other => {
                    // 其余语句 (表达式/声明等) 若其子表达式里嵌了 lambda 之类的
                    // 独立 HIR 函数也不在此递归; 只查本层 return。
                    let _ = other;
                },
            }
        }
    }

    /// 递归进一条语句 (id 指向的节点) 收集 return 类型。
    fn collect_stmt_returns(&self, id: &HirStmtId, out: &mut Vec<(CxxType, bool)>) {
        let Some(st) = self.hir.stmts.get(id.0) else {
            return;
        };
        if let HirStmtKind::Compound(inner) = &st.kind {
            self.collect_return_operand_types(inner, out);
            return;
        }
        self.collect_return_operand_types(std::slice::from_ref(id), out);
    }

    /// 表达式子树里不含本层 return (return 是语句), 此函数仅为将来扩展保留。
    fn collect_expr_returns(&self, _st: &HirExpr, _out: &mut Vec<(CxxType, bool)>) {}

    /// D176-C: 按 [dcl.type.auto.deduct] 从 return 表达式类型集合推出返回类型。
    ///
    /// * `Auto` ([dcl.type.auto.deduct]/4): 对每个表达式做「左值转换 + decay」——
    ///   剥掉引用、数组→指针、函数→指针, 得到**值类型**;
    /// * `DecltypeAuto` ([dcl.type.auto.deduct]/3): 用 decltype 规则, 引用性**保留**
    ///   (`int& x; return x;` ⇒ `int&`)。
    ///
    /// 全部 return 必须推出同一个类型 ([dcl.spec.auto]/10), 否则干净拒绝。
    fn deduce_ret_from_body(
        &self,
        body: HirBodyId,
        mode: DeduceRet,
        name: &str,
    ) -> Result<CxxType, String> {
        let mut raw = Vec::new();
        let body_stmts = self
            .hir
            .bodies
            .iter()
            .find(|b| b.id == body)
            .map(|b| b.stmts.clone())
            .unwrap_or_default();
        self.collect_return_operand_types(&body_stmts, &mut raw);
        if raw.is_empty() {
            return Err(format!(
                "cannot deduce return type of '{}': function has no return statement",
                name
            ));
        }
        let mut deduced: Option<CxxType> = None;
        for (ty, bare) in raw {
            if bare {
                return Err(format!(
                    "cannot deduce return type of '{}': a return statement has no value",
                    name
                ));
            }
            let cand = match mode {
                DeduceRet::Auto => Self::deduced_decay(&ty),
                DeduceRet::DecltypeAuto => ty.clone(),
            };
            match &deduced {
                None => deduced = Some(cand),
                Some(prev) if *prev == cand => {},
                Some(prev) => {
                    return Err(format!(
                        "unable to deduce return type of '{}': return statements deduce different types ({:?} vs {:?})",
                        name, prev, cand
                    ));
                },
            }
        }
        deduced.ok_or_else(|| {
            format!("cannot deduce return type of '{}': no return statement", name)
        })
    }

    /// D176-C: [conv.lval] + [array.decay]/[func.decay] —— `auto` 返回类型推导
    /// 对 return 表达式类型做的转换: 剥顶层引用, 数组与函数类型转指针。
    fn deduced_decay(t: &CxxType) -> CxxType {
        let base = match t {
            CxxType::LValueRef { to, .. } | CxxType::RValueRef { to, .. } => (**to).clone(),
            other => other.clone(),
        };
        match base {
            CxxType::Array(elem, _) => CxxType::ptr(Box::new(*elem)),
            f @ CxxType::Function { .. } => CxxType::ptr(Box::new(f)),
            other => other,
        }
    }

    fn build_function(
        &mut self,
        name: &str,
        ret_ty: CxxType,
        params: &[(String, CxxType)],
        body: &CppBody,
        props: FnSym,
    ) -> Result<SymbolId, String> {
        // D176-C: 声明臂在紧挨调用处放下的「返回类型要从函数体反推」标记, 每次调用
        // 都在入口消费掉 (哪怕随后走 is_decl 早退), 因此绝不会串到下一个函数。
        let deduce = self.deduce_ret.take();
        // 把打包的符号属性还原成同名局部量, 以下正文与原逐参数传递一致
        let FnSym {
            kind,
            access,
            owner,
            is_const,
            is_static,
            existing,
            linkage,
        } = props;
        // 构建函数类型
        let fn_ty = CxxType::Function {
            ret: Box::new(ret_ty.clone()),
            params: params.iter().map(|(_, t)| t.clone()).collect(),
            is_const,
            is_volatile: false,
            ref_qual: None,
        };
        // 类外定义复用类内声明的符号 (见 `FnSym::existing`): 同一个实体只能
        // 有一个方法符号, 否则布局层会把它登记成两条虚槽。
        // D175: namespace 作用域的「原型 + 定义」同样是**一个实体** (两条声明到达
        // 两次本函数, 但没有谁给 `existing`) —— 旧写法在这里直接 `add_symbol`,
        // 于是 `inline int f(); int f() { return 1; }` 落下两个同名函数符号, 各带
        // 各的链接性 ([Vague, External])。后果不是「只是表不好看」: 发射端按符号表
        // 逐符号发定义 ⇒ 同一 TU 内重复定义, 而 `join` 的单调吸收永远作用不到
        // 第二条声明上 (链接性最强的那条声明被留在另一个符号里)。
        let fn_sym = match existing {
            Some(sym) => sym,
            None => self
                .find_fn_redeclaration(name, &fn_ty, kind)
                .unwrap_or_else(|| self.add_symbol(name.to_string(), kind, fn_ty, access)),
        };
        if let Some(own) = owner {
            self.set_owner(fn_sym, own);
        }
        // 静态成员函数无 `this`: 把 `is_static` 落到符号上, 供调用点区分
        // 「Method 但不应隐式补 this」(见 `CxxSymbol::is_static`)。声明与
        // 类外定义复用同一符号, 但 **C++ 规定类外定义不得重复 `static`**
        // ([class.static.data]/1 类推, [class.mem]/1), 故类外定义那条 CppDecl 的
        // `is_static` 为 `false`。静态性是单调属性 (一个成员函数要么一直静态、
        // 要么从不), 绝不可能在类内声明为静态、类外定义又变非静态, 所以这里用
        // OR 吸收: 类内声明已登记 `true` 时, 类外定义的 `false` 不得降级覆盖,
        // 否则「调用点(已按无 this 发射) 与定义(被塞回 this 形参)」错位 → 实参
        // 错位段错误 (实测 `Ledger::total_of` 声明在类内、定义在类外的静态函数)。
        if let Some(s) = self.get_symbol_mut(fn_sym) {
            s.is_static |= is_static;
            // D-LINKAGE: 链接性同样**单调吸收**, 与上面 `is_static` 同一个理由:
            // 「类内声明 + 类外定义」「头文件原型 + 实现里的定义」会各自到达一次
            // `build_function` 并复用同一个符号, 必须合并成一个链接性, 后到的那条
            // 不得把先到的更强链接性降级覆盖 ([basic.link]/6)。`join` 的偏序是
            // Internal > Vague > External, 因此合并与到达顺序无关 —— 这正是
            // 「声明与定义必须一致」在本项目里的实现点。
            s.linkage = s.linkage.join(linkage);
        }

        // 按值形参要求完整类型 ([dcl.fct]/6): **只有定义**才要求 —— 函数体要拷贝/
        // 销毁这个形参对象, 必须能求尺寸; 纯声明 (只有原型) 不要求。
        // 实测 g++ 15.3 两条分界完全一致:
        //   `struct I; void h(I a);`   => 接受 (不检查)
        //   `struct I; void h(I a) {}` => 错误 "‘a’ has incomplete type"
        // 模板特化同理 ([temp.inst]/2): `void h(bad<1> a);` 不实例化 `bad<1>`。
        //
        // D199: 这一位与收集端 `src/cpp/native.rs` 的 `fn_needs` 是**同一条规则的两端**
        // —— 收集端按「声明 vs 定义」决定是否把特化送进实例化工作表, 这里按同一个
        // 判据 (`body.is_decl`) 决定是否要求完整。任一端单独收紧都会造出错位:
        // 只收紧这里 = 纯声明的按值特化形参被误报 (旧行为, g++ 合法的代码被 dcc 拒);
        // 只收紧收集端 = 定义没实例化却被这里要求完整 → `invalid use of incomplete
        // type '__dcc_template_*'` (就是 D184/D199 那一墙)。
        if !body.is_decl {
            for (_, pty) in params {
                self.require_complete_type(pty)?;
            }
        }

        // 纯声明 (只有原型, 没有函数体): 只登记符号, 不进入 HIR 函数表.
        // 若仍登记, 后端会为它发射一个空定义 -> 与真正提供实体的那个 TU
        // (跨 TU / 跨模块 import, 或 libc 等外部实现) 发生 multiple definition.
        if body.is_decl {
            // D176-C: 推导返回类型的**纯声明**在本 TU 内没有可反推的函数体 —— 先记下,
            // TU 收尾时硬错误 ([dcl.spec.auto]/10: 使用点之前必须能看到定义)。
            if deduce.is_some() {
                self.deduced_ret_undefined.push((fn_sym, name.to_string()));
            }
            return Ok(fn_sym);
        }

        // 保存外部 class 上下文
        let saved_class = self.current_class;
        // `this` 的 const 性只在函数体构建期间有效 (lambda 嵌套时逐层保存)
        let saved_fn_const = self.current_fn_is_const;
        self.current_fn_is_const = is_const;

        // 推入函数作用域
        self.push_scope(ScopeKind::Function);
        // 设置 owner 符号
        if let Some(scope) = self.scopes.get_mut(self.current_scope.0) {
            scope.owner_symbol = Some(fn_sym);
        }

        // 处理 this 指针（成员函数）
        if matches!(kind, CxxSymbolKind::Method) {
            if let Some(class_id) = saved_class {
                let this_ty = CxxType::ptr(Box::new(CxxType::Class(class_id)));
                let this_sym = self.add_symbol(
                    "this".into(),
                    CxxSymbolKind::Variable,
                    this_ty,
                    Access::Private,
                );
                // `this` 的类型是 `T* const`(所指 cv = 所在成员函数的 cv):
                // const 成员函数里 `this->f()` 必须选 `f() const`。裸 `f()` 走
                // `HirExprKind::This` 分支, 两者共同覆盖。
                self.mark_object_const(this_sym, is_const);
            }
        }

        // 注册形参
        let mut param_syms = Vec::new();
        for (pname, pty) in params {
            let pid = self.add_symbol(
                pname.clone(),
                CxxSymbolKind::Variable,
                pty.clone(),
                Access::Private,
            );
            param_syms.push(pid);
        }
        // 按值返回类型: 纯声明允许不完整返回类型, 只有函数有定义时才要求完整。
        if !body.is_decl {
            self.require_complete_type(&ret_ty)?;
        }

        // 构建函数体
        // 函数体内新登记的临时量槽需先声明再进入原语句 (构造仍在各使用点)
        let saved_temps = std::mem::take(&mut self.func_temps);
        // 友元认亲用: 体内的一切成员访问都要知道「当前是哪个函数」
        let saved_fn_sym = self.current_fn_sym;
        self.current_fn_sym = Some(fn_sym);
        let body_id = if !body.is_decl {
            let body_stmts = self.build_body(body)?;
            let temps = std::mem::take(&mut self.func_temps);
            let mut stmts = Vec::with_capacity(temps.len() + body_stmts.len());
            for sym in temps {
                stmts.push(self.add_stmt(HirStmtKind::Decl {
                    symbol: sym,
                    init: None,
                }));
            }
            stmts.extend(body_stmts);
            self.add_body(stmts)
        } else {
            // 纯声明，空 body
            self.add_body(Vec::new())
        };
        // 嵌套函数 (lambda 等) 的临时量登记在外层函数上, 恢复外层列表
        self.func_temps = saved_temps;

        // D176-C: [dcl.spec.auto]/3 + [dcl.type.auto.deduct] —— 函数体已构建完毕,
        // 现在可以从 `return` 表达式的类型反推真实返回类型: 回填符号签名 (调用点与
        // `decltype(f(x))` 都读这一位) 与本条 HIR 函数的 `ret_ty` (发射端按它做返回
        // 转换)。推不出 / 各 return 类型不一致 / 混了裸 `return;` ⇒ **硬错误**,
        // 绝不带着占位 `Void` 发射 (那是静默错值)。
        let ret_ty = match deduce {
            Some(mode) => {
                let deduced = self.deduce_ret_from_body(body_id, mode, name)?;
                self.require_complete_type(&deduced)?;
                if let Some(s) = self.get_symbol_mut(fn_sym) {
                    s.ty = CxxType::Function {
                        ret: Box::new(deduced.clone()),
                        params: params.iter().map(|(_, t)| t.clone()).collect(),
                        is_const,
                        is_volatile: false,
                        ref_qual: None,
                    };
                }
                // 定义到手, 销掉「只有原型」时记下的待办 ([dcl.spec.auto]/10 已满足)。
                self.deduced_ret_undefined.retain(|(s, _)| *s != fn_sym);
                deduced
            },
            None => ret_ty,
        };

        self.pop_scope();

        // 恢复 class 上下文
        self.current_fn_sym = saved_fn_sym;
        self.current_fn_is_const = saved_fn_const;
        self.current_class = saved_class;

        // 注册到 HIR
        self.hir.functions.push(HirFunction {
            symbol: fn_sym,
            body: body_id,
            params: param_syms,
            ret_ty,
        });

        Ok(fn_sym)
    }

    // --- 构造函数构建 ---

    /// 构建构造函数 (C1 + C2 两个变体).
    ///
    /// 构造函数在 C++ 里没有返回类型; Itanium ABI 下它在 RAX 返回 `this`,
    /// 且调用方不得依赖该返回值. 因此 HIR 层的 `ret_ty` 必须是 `Void` ——
    /// 若记成 `CxxType::Class`, x86_64 codegen 会按 SysV MEMORY 类给它加
    /// 隐藏 sret 首参数, 把 `this` 挤到 RSI, 从而读错对象地址.
    /// (析构函数一直就是按 `Void` 建模的, 两者应保持一致。)
    fn build_constructor(
        &mut self,
        name: &str,
        params: &[(String, CxxType)],
        inits: &[crate::cpp::parser::CppCtorInit],
        body: &CppBody,
        props: FnSym,
        class_id: ClassId,
    ) -> Result<SymbolId, String> {
        // 构造函数固定按 `CxxSymbolKind::Constructor` 登记, `is_const` 不适用,
        // 故只取打包的访问级、属主、链接性三项, 以下正文与原逐参数传递一致
        let FnSym {
            access,
            owner,
            existing,
            linkage,
            ..
        } = props;
        // 构建函数类型
        let ret_ty = CxxType::Void;
        let fn_ty = CxxType::Function {
            ret: Box::new(ret_ty.clone()),
            params: params.iter().map(|(_, t)| t.clone()).collect(),
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        let fn_sym = match existing {
            Some(sym) => sym,
            None => {
                self.add_symbol(name.to_string(), CxxSymbolKind::Constructor, fn_ty.clone(), access)
            },
        };
        if let Some(own) = owner {
            self.set_owner(fn_sym, own);
        }
        // D175: 构造符号的链接性合并 —— 与 [`build_function`] 同一条 [basic.link]/6
        // (`join`, 偏序 Internal > Vague > External, 因此与「类内声明在前 / 类外
        // 定义在前」的到达顺序无关)。
        //
        // WHY 必须在这里显式做一次: `build_constructor` **不走** `build_function`
        // (它自己 `add_symbol` 并自己 push `HirFunction`, 因为要同时产出 C1/C2
        // 两个变体), 于是 `FnSym::linkage` 在这一条路上被整个丢掉, 结果类体内
        // 定义的构造函数一律按默认 `External` 发成强 `T` —— 实测
        // `class W { W(){…} };` 两份 TU 相链即 `multiple definition of
        // W_ctor_complete`, 而 g++ 对同一份代码发的是 `W _ZN1WC1Ev`。
        if let Some(s) = self.get_symbol_mut(fn_sym) {
            s.linkage = s.linkage.join(linkage);
        }
        // C1 合并后的链接性: 下面 C2 变体是**同一个实体**的另一个入口, 必须同值。
        let c1_linkage = self
            .get_symbol(fn_sym)
            .map(|s| s.linkage)
            .unwrap_or(CxxLinkage::External);

        // 纯声明的构造函数 (类内只写原型): 只登记符号, 不发射定义,
        // 实体由类外定义或别的 TU (模块导出侧) 提供.
        if body.is_decl {
            return Ok(fn_sym);
        }

        // 保存外部 class 上下文
        let saved_class = self.current_class;

        // 推入函数作用域
        self.push_scope(ScopeKind::Function);
        if let Some(scope) = self.scopes.get_mut(self.current_scope.0) {
            scope.owner_symbol = Some(fn_sym);
        }

        // 注册 this 指针
        let this_ty = CxxType::ptr(Box::new(CxxType::Class(class_id)));
        let _this_sym =
            self.add_symbol("this".into(), CxxSymbolKind::Variable, this_ty, Access::Private);

        // 注册形参
        let mut param_syms = Vec::new();
        for (pname, pty) in params {
            let pid = self.add_symbol(
                pname.clone(),
                CxxSymbolKind::Variable,
                pty.clone(),
                Access::Private,
            );
            param_syms.push(pid);
        }

        // 处理初始化列表: Itanium 下同一个构造函数有 C1/C2 两个变体,
        // 先分别构建两者的初始化列表, 再构建用户体 (共用一份语句 id)。
        // 临时量槽 (func_temps) 统一前置到两个变体的 body 里。
        let saved_temps = std::mem::take(&mut self.func_temps);
        // 友元认亲用: 构造/析构体内也可能访问别类的 private (友元构造)
        let saved_fn_sym = self.current_fn_sym;
        self.current_fn_sym = Some(fn_sym);
        let (c1_inits, c2_inits, body_stmts) = if !body.is_decl {
            let c1 = self.build_ctor_initializers(inits, class_id, CtorVariant::Complete)?;
            let c2 = self.build_ctor_initializers(inits, class_id, CtorVariant::Base)?;
            let stmts = self.build_body(body)?;
            (c1, c2, stmts)
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let temps = std::mem::take(&mut self.func_temps);
        self.current_fn_sym = saved_fn_sym;
        self.func_temps = saved_temps;
        let mut decl_stmts = Vec::with_capacity(temps.len());
        for sym in temps {
            decl_stmts.push(self.add_stmt(HirStmtKind::Decl {
                symbol: sym,
                init: None,
            }));
        }
        let mut tail = decl_stmts;
        tail.extend(body_stmts);
        let tail = tail;

        let (body_id, c2_body_id) = if body.is_decl {
            (self.add_body(Vec::new()), HirBodyId(usize::MAX))
        } else {
            // C1: 含虚基类构造 + complete 对象的 vptr 写入
            let c1_id = HirBodyId(self.hir.bodies.len());
            self.hir.bodies.push(HirBody {
                id: c1_id,
                stmts: tail.clone(),
                ctor_initializers: c1_inits,
            });
            // C2: 基子对象变体 (不构虚基, 不写 complete_only vbptr)
            let c2_id = HirBodyId(self.hir.bodies.len());
            self.hir.bodies.push(HirBody {
                id: c2_id,
                stmts: tail,
                ctor_initializers: c2_inits,
            });
            (c1_id, c2_id)
        };

        self.pop_scope();
        self.current_class = saved_class;

        self.hir.functions.push(HirFunction {
            symbol: fn_sym,
            body: body_id,
            params: param_syms.clone(),
            ret_ty: ret_ty.clone(),
        });

        // === 基子对象构造变体 (C2) ===
        //
        // Itanium: 任何类子对象 (非虚基 / 虚基) 都由包含它的构造函数用 C2
        // 变体构造; C2 不构造自己的虚基类 (由最派生对象的 C1 统一构造一次)。
        // 没有虚基类的类 C1/C2 等价, 但仍需发射 C2 —— 否则基类构造调用
        // `lower_ctor_init_base` 引用的 `<class>_ctor_base` 会是未知符号。
        if !body.is_decl {
            // C2 变体的名字必须跟 C1 一样带上重载后缀: 两个重载构造函数
            // (`S()` / `S(int)`) 如果都叫 `<class>_ctor_base`, 链接器会把
            // 两个定义合并成一个, 另一个静默消失。
            let param_tys: Vec<CxxType> = params.iter().map(|(_, t)| t.clone()).collect();
            let base_link = format!(
                "{}{}",
                crate::cpp::lower_ir::ctor_variant_name(
                    &self.class_link_name(class_id),
                    CtorVariant::Base,
                ),
                crate::cpp::lower_ir::overload_signature(&self.symbols, &param_tys, false)
            );
            let c2_sym = self.add_symbol(
                base_link.clone(),
                CxxSymbolKind::Constructor,
                fn_ty.clone(),
                access,
            );
            if let Some(own) = owner {
                self.set_owner(c2_sym, own);
            }
            if let Some(s) = self.symbols.get_mut(c2_sym.0) {
                s.linkage_name = Some(base_link);
                // D175: C2 与 C1 是同一个构造实体的两个入口, 链接性必须一致
                // (g++ 实测 `_ZN1WC2Ev` 与 `_ZN1WC1Ev` 同为 `W`)。合成变体走的是
                // `add_symbol` 而不是 `build_function`, 不在这里带上就把默认
                // `External` 发成强符号。
                s.linkage = c1_linkage;
            }
            self.hir.functions.push(HirFunction {
                symbol: c2_sym,
                body: c2_body_id,
                params: param_syms,
                ret_ty,
            });
        }

        Ok(fn_sym)
    }

    /// 合成隐式默认构造函数。
    ///
    /// 触发条件: 类内未声明任何 ctor, 但其对象仍需真实初始化。具体包括:
    /// - 需要写 vptr/vbptr (多态类、或有虚基类的类);
    /// - 有需要构造的基类子对象 (基类有用户 ctor、或基类自身需要构造);
    /// - 有需要构造的类类型字段。
    ///
    /// 必须真正发射定义 (而非只登记符号): 默认构造的局部对象、以及作为
    /// 基类子对象被调的 `<Class>_ctor_base` 都要能链接到实体。调用
    /// `build_constructor` 会同时产出 C1/C2 两个变体。
    ///
    /// 前提: 当前作用域仍是该类作用域 (`current_class == Some(class_id)`),
    /// 否则合成的 ctor 体内 `this`/成员名查找会落在错误的作用域链上。
    fn synthesize_implicit_default_ctor(&mut self, class_id: ClassId) {
        // 已有用户声明的构造函数 → 不合成 (即使只写了原型: 实体由类外定义提供)
        let has_user_ctor = self
            .get_class_info(class_id)
            .map(|i| !i.constructors.is_empty())
            .unwrap_or(false);
        if has_user_ctor {
            return;
        }
        if !self.class_needs_construction(class_id) {
            return;
        }
        let owner = class_id.as_symbol();
        let link = self.class_link_name(class_id);
        if link.is_empty() {
            return;
        }
        let empty_body = crate::cpp::parser::CppBody {
            stmts: Vec::new(),
            is_decl: false,
        };
        match self.build_constructor(
            &link,
            &[],
            &[],
            &empty_body,
            // D-LINKAGE: 隐式默认构造是**编译器合成**的成员定义, 每个用到该类的
            // TU 都会各生成一份 => 模糊链接 (g++ 实测 `_ZN1SC1Ev` = `W`)。
            FnSym::ctor(Access::Public, owner).with_linkage(CxxLinkage::Vague),
            class_id,
        ) {
            Ok(ctor_sym) => {
                if let Some(info) = self.get_class_info_mut(class_id) {
                    info.constructors.push(ctor_sym);
                }
            },
            Err(e) => {
                eprintln!("[sema] 合成隐式默认构造失败 {}: {}", link, e);
            },
        }
    }

    /// 该类的对象是否需要真实析构 (存在需要运行的析构逻辑)。
    ///
    /// 与 `class_needs_construction` 对偶, 用于门控隐式析构合成 / 自动存储
    /// 期末析构调用: 对无需析构的聚合类 (无虚函数 / 无用户析构 / 成员与基
    /// 类均平凡可析构) 不发射任何析构调用, 避免给大量已有夹具凭空引入
    /// `<Class>_dtor_*` 链接需求。
    /// 类内非静态数据成员符号, 按声明顺序 (SymbolId 单调分配)。
    ///
    /// 类成员枚举的**单一真源**: 构造初始化序列、隐式构造/析构的
    /// 「是否需要生成」判据、以及布局层的字段名顺序都从这里取, 不再各自
    /// 在 `ClassInfo` 上维护一份会漂移的副本。
    pub fn class_field_symbols(&self, class_id: ClassId) -> Vec<SymbolId> {
        let scope = match self.class_scope(class_id) {
            Some(sc) => sc,
            None => return Vec::new(),
        };
        let mut fields: Vec<SymbolId> = self.scopes[scope.0]
            .symbols
            .values()
            .flatten()
            .copied()
            .filter(|&sid| {
                self.get_symbol(sid)
                    .map(|s| matches!(s.kind, CxxSymbolKind::Field))
                    .unwrap_or(false)
            })
            .collect();
        fields.sort_by_key(|s| s.0);
        fields
    }

    pub fn class_needs_destruction(&self, class_id: ClassId) -> bool {
        self.class_needs_destruction_rec(class_id, &mut Vec::new())
    }

    /// D74: 「该 ctor/dtor/method 符号是否已有可调实体」——与体构建时机解耦。
    /// 体可能因合成模板实例惰性成员体 (见 `deferred_instance_members`) 尚未进
    /// `hir.functions`, 但已登记在 `deferred_member_syms` 表示稍后 drain 会补上。
    /// 所有「以 `hir.functions` 是否含该符号判实体」的门控都应走此函数。
    ///
    /// D303: drain 改成按需后, 「在池子里」不再自动等于「会补上」—— 被判定为未使用
    /// 的成员体会从 `deferred_member_syms` 里**移出**, 使本函数对它们如实回答 false。
    /// 三个现存调用点 (`class_needs_destruction_rec` / 隐式析构 / `class_needs_construction`)
    /// 问的都是 ctor/dtor, 而这两类体一律构建, 因此语义不变。
    fn member_body_exists(&self, sym: SymbolId) -> bool {
        self.deferred_member_syms.contains(&sym)
            || self.hir.functions.iter().any(|f| f.symbol == sym)
    }

    /// D303 [temp.inst]/8: 延后到第三遍的合成实例成员体, 这个 TU 到底需不需要它的
    /// **定义**。三类「需要」:
    ///   * ctor / dtor —— 隐式构造与析构由对象生命周期驱动, HIR 里只带 `ClassId`
    ///     (`HirCallee::{Constructor,Destructor}`、`Construct`/`Destroy`), 没有符号
    ///     引用可查, 因此一律构建;
    ///   * 虚函数 —— vtable 槽需要定义 ([class.virtual]/9 的 key function 规则),
    ///     槽位是布局层记账 (`info.virtual_methods`), 同样不经 [`Sema::add_expr`];
    ///   * 本 TU 的 HIR 引用过这个符号 —— 调用、方法引用、函数名 decay 成指针,
    ///     全部记在 [`Sema::odr_used`] 里。
    /// 其余成员的体从未被使用: 标准既不要求实例化其定义, 也**允许它对这组实参不成
    /// 立** —— 这正是 `gcc/poly-int.h` 的 `force_uhwi` 对 `C = HOST_WIDE_INT` 的情形。
    fn instance_member_body_required(&self, class_id: ClassId, sym: SymbolId, decl: &CppDecl) -> bool {
        if matches!(decl, CppDecl::Ctor { .. } | CppDecl::Dtor { .. }) {
            return true;
        }
        if self.odr_used.contains(&sym) {
            return true;
        }
        self.get_class_info(class_id)
            .is_some_and(|info| info.virtual_methods.iter().any(|v| v.symbol == sym))
    }

    fn class_needs_destruction_rec(&self, class_id: ClassId, seen: &mut Vec<ClassId>) -> bool {
        if seen.contains(&class_id) {
            return false;
        }
        seen.push(class_id);
        // 多态类 (自身或基类有虚函数, 或有虚基) 需要写 vptr -> 需析构。
        if self.class_needs_vptr(class_id) {
            return true;
        }
        let info = match self.get_class_info(class_id) {
            Some(i) => i.clone(),
            None => return false,
        };
        // 用户声明了析构函数 (已登记 HIR 实体) -> 需调用。
        if let Some(dt) = info.destructor {
            if self.member_body_exists(dt) {
                return true;
            }
        }
        // 同上: 析构体写在类外 (`Foo::~Foo(){}`) 且尚未构建到时也算有实体。
        if self
            .out_of_class_dtor_defs
            .contains(&self.class_simple_name(class_id))
        {
            return true;
        }
        for base in &info.bases {
            if self.class_needs_destruction_rec(base.class, seen) {
                return true;
            }
        }
        for field in self.class_field_symbols(class_id) {
            if let Some(CxxType::Class(c)) = self.get_symbol(field).map(|s| &s.ty) {
                if self.class_needs_destruction_rec(*c, seen) {
                    return true;
                }
            }
        }
        false
    }

    /// D302 [class.dtor]/16-18: 类型 `ty` 的析构函数是否**平凡**。
    ///
    /// 与 [`Self::class_needs_destruction`] 是两个问题, 刻意不合并: 那一条问的是
    /// 「本 TU 里要不要为这个类发一次析构调用」, 判据里带着「体是否已登记」这类
    /// **发射时机**信息; 本条问的是类型的语法性质 —— 平凡与否只取决于有没有
    /// user-provided 析构、有没有虚函数/虚基类、直接基类与非静态成员的析构是否
    /// 平凡, 与本 TU 写了多少定义无关。拿发射判据回答谓词, 在「声明在头文件、
    /// 定义在另一个 TU」的类型上必然给错值。
    fn trait_dtor_is_trivial(&self, ty: &CxxType, seen: &mut Vec<ClassId>) -> Result<bool, String> {
        match ty {
            CxxType::Class(cid) => self.class_dtor_is_trivial(*cid, seen),
            // 数组的析构 = 逐元素的析构 ([basic.life]/1 的数组对象生命周期)。
            CxxType::Array(inner, _) => self.trait_dtor_is_trivial(inner, seen),
            // 指针与引用是标量 ([basic.types]/1): 它们**平凡可析构**, 且不递归进所指
            // 对象 —— `T *` 平凡, 即使 `T` 有不平凡析构 (对象的生命周期与指针无关)。
            _ => Ok(true),
        }
    }

    /// [`Self::trait_dtor_is_trivial`] 的类那一层。`seen` 只防同一趟里重复展开
    /// 同一个已判定为平凡的类 (两个字段同类型), 不参与判据本身。
    fn class_dtor_is_trivial(
        &self,
        class_id: ClassId,
        seen: &mut Vec<ClassId>,
    ) -> Result<bool, String> {
        let name = self.class_simple_name(class_id);
        let info = self
            .get_class_info(class_id)
            .cloned()
            .ok_or_else(|| format!("type trait: unknown class '{}'", name))?;
        if !info.is_complete {
            // [meta.unary.trait]/1 要求完整类型; GCC 在同一位置硬错
            // (`invalid use of incomplete type`), 这里也硬错, 不猜平凡与否。
            return Err(format!(
                "type trait requires a complete type: '{}' is incomplete",
                name
            ));
        }
        if seen.contains(&class_id) {
            return Ok(true);
        }
        seen.push(class_id);
        // (1) user-provided 析构 ([class.dtor]/17)。`Defaulted` 那一档**不**在这一条里
        // —— 第一次声明处 `= default` 不是 user-provided, 平凡与否继续看 (2)(3)(4)。
        if matches!(info.dtor_written, WrittenDtor::UserProvided) {
            return Ok(false);
        }
        // (2) **析构本身**是虚的 ⇒ 销毁对象要做事 (写 vptr + D1/D2 两个体)。
        // 刻意不看 `class_needs_vptr`: 那一条把「有虚成员函数」「有虚基类」也算进去了,
        // 而 g++ 对这两形都答 1 (实测 `struct P { virtual int f (); }` = 1,
        // `struct Der : virtual VB { int z; }` = 1) —— 拿它当判据会多答一批 0。
        if info.dtor_is_virtual {
            return Ok(false);
        }
        // (3) 直接基类 (含虚基: 虚基的析构要不要做事, 由那一层自己回答)。
        for base in &info.bases {
            if !self.class_dtor_is_trivial(base.class, seen)? {
                return Ok(false);
            }
        }
        // (4) 非静态数据成员。字段表只有 [`Self::class_field_symbols`] 这一条真源
        // (与构造初始化序列、布局字段顺序同一张表)。
        for f in self.class_field_symbols(class_id) {
            let Some(t) = self.get_symbol(f).map(|s| s.ty.clone()) else {
                continue;
            };
            if !self.trait_dtor_is_trivial(&t, seen)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// D302: 类型谓词的求值。
    ///
    /// 这个 match 是**穷尽**的: 往 [`crate::cpp::parser::TraitKind`] 加一个名字而没有
    /// 在这里给语义, 编译就过不去 —— 比在运行时落一个默认常量安全得多 (猜错的方向是
    /// 「该注册终结器的类型没注册」, 那是会静默改变程序行为的错值)。
    fn trait_value(
        &self,
        k: crate::cpp::parser::TraitKind,
        ty: &CxxType,
    ) -> Result<bool, String> {
        match k {
            crate::cpp::parser::TraitKind::HasTrivialDestructor => {
                self.trait_dtor_is_trivial(ty, &mut Vec::new())
            }
        }
    }

    /// `delete p` 前的析构调用形态 (C++ [expr.delete]/3: “若所删对象类型需要
    /// 析构, 则先执行析构再释放存储”)。
    ///
    /// 判定与自动存储期析构同一套 (见 `build_body` 的帧登记):
    /// 点型是类 + `class_needs_destruction` + 本类确有已登记的 D1 体 +
    /// 不含虚基类 (虚基场景未合成可 lower 的 D1, 见 `class_has_virtual_base`)。
    /// 任一条件不满足返回 `None` = 维持旧的「只调 operator delete」行为,
    /// 不凭空引入 `<Class>_dtor_complete` 的链接需求。
    ///
    /// 多态点型 (本类析构在 `virtual_methods` 里) 必须走 **vtable 虚派发**,
    /// 否则 `delete (Base*)derived` 只会销毁基类部分。
    fn delete_dtor_for(&self, ptr_id: HirExprId) -> Option<crate::cpp::hir::HirDeleteDtor> {
        let class = match &self.hir.exprs.get(ptr_id.0)?.ty {
            CxxType::Pointer { to: inner, .. } => match inner.as_ref() {
                CxxType::Class(cid) => *cid,
                _ => return None,
            },
            _ => return None,
        };
        self.dtor_for_class(class)
    }

    /// D257: 上面那段「该类的析构怎么调」的判据, 抽出来给 `delete` 与伪析构调用
    /// (`p->~T()`, [expr.pseudo]) 共用 —— 两者的析构形态完全一致, 区别只在 `delete`
    /// 之后还要释放存储。
    fn dtor_for_class(&self, class: ClassId) -> Option<crate::cpp::hir::HirDeleteDtor> {
        use crate::cpp::hir::HirDeleteDtor;

        if !self.class_needs_destruction(class) {
            return None;
        }
        if self.class_has_virtual_base(class, &mut Vec::new()) {
            return None;
        }
        let info = self.get_class_info(class)?;
        let dtor_sym = info.destructor?;
        // D1 体必须真的存在 (否则发射侧会引用不存在的 `<class>_dtor_complete`)。
        if !self.member_body_exists(dtor_sym) {
            return None;
        }
        match info.virtual_methods.iter().find(|vm| vm.symbol == dtor_sym) {
            Some(vm) => Some(HirDeleteDtor::VirtualDtor {
                class,
                slot: vm.slot,
            }),
            None => Some(HirDeleteDtor::Direct { class }),
        }
    }

    /// 该类是否 (直接或间接经由非虚基) 携带虚基类子对象。
    ///
    /// lower_ir 的析构收尾 (dtor epilogue) 目前无法降级虚基类析构
    /// (`Unsupported("virtual base destructor")`), 因此对这类**用户未声明析构**
    /// 的多态 / 含虚基类, 不合成隐式析构, 以免凭空给已有虚继承夹具引入
    /// 无法 lower 的 D1/D2 体。这是已文档化的 lower_ir 虚基析构缺口, 与非虚
    /// 继承的正常析构域互不影响。
    fn class_has_virtual_base(&self, class_id: ClassId, seen: &mut Vec<ClassId>) -> bool {
        if seen.contains(&class_id) {
            return false;
        }
        seen.push(class_id);
        let info = match self.get_class_info(class_id) {
            Some(i) => i.clone(),
            None => return false,
        };
        for base in &info.bases {
            if base.is_virtual {
                return true;
            }
            if self.class_has_virtual_base(base.class, seen) {
                return true;
            }
        }
        false
    }

    /// 为已生成的析构函数 (D1) 追加一个基子对象变体 (D2 / `<class>_dtor_base`),
    /// 与 D1 共享同一 body。必须在 D1 的 HirFunction 已 push 后调用。
    fn emit_dtor_base_variant(&mut self, class_id: ClassId, dtor_sym: SymbolId) {
        let base_link = crate::cpp::lower_ir::dtor_variant_name(
            &self.class_link_name(class_id),
            crate::cpp::hir::DtorVariant::Base,
        );
        // 已有同名变体 (重复定义防护) 则跳过。
        if self.hir.functions.iter().any(|f| {
            f.symbol != dtor_sym
                && self
                    .symbols
                    .get(f.symbol.0)
                    .map(|s| s.linkage_name.as_deref())
                    == Some(Some(base_link.as_str()))
        }) {
            return;
        }
        let (body_id, params, ret_ty) =
            match self.hir.functions.iter().find(|f| f.symbol == dtor_sym) {
                Some(f) => (f.body, f.params.clone(), f.ret_ty.clone()),
                None => return,
            };
        let owner = class_id.as_symbol();
        let fn_ty = CxxType::Function {
            ret: Box::new(CxxType::Void),
            params: Vec::new(),
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        let d2_sym =
            self.add_symbol(base_link.clone(), CxxSymbolKind::Destructor, fn_ty, Access::Public);
        self.set_owner(d2_sym, owner);
        // D175: D2 (`<class>_dtor_base`) 与 D1 是同一个析构实体的两个入口, 链接性
        // 必须一致 —— 与构造函数 C1/C2 同一道理 (g++ 实测 `_ZN1WD1Ev` / `_ZN1WD2Ev`
        // 同为 `W`)。D1 的合并结果由 `build_function` 落在符号上, 这里直接继承。
        let d1_linkage = self
            .get_symbol(dtor_sym)
            .map(|s| s.linkage)
            .unwrap_or(CxxLinkage::External);
        if let Some(s) = self.symbols.get_mut(d2_sym.0) {
            s.linkage_name = Some(base_link);
            s.linkage = d1_linkage;
        }
        self.hir.functions.push(HirFunction {
            symbol: d2_sym,
            body: body_id,
            params,
            ret_ty,
        });
    }

    /// 合成隐式析构函数 (C++11 [class.dtor]): 类内未写析构但对象仍需析构
    /// (多态类要回写 vptr、或基类 / 类成员需要析构) 时, 必须发射 D1 + D2。
    /// 空体 + 入口写自己类 vptr (与非虚析构链一致)。
    fn synthesize_implicit_dtor(&mut self, class_id: ClassId) {
        let has_user_dtor = self
            .get_class_info(class_id)
            .map(|i| i.destructor.is_some())
            .unwrap_or(false);
        if has_user_dtor {
            return;
        }
        if !self.class_needs_destruction(class_id) {
            return;
        }
        // 携带虚基类的隐式析构无法被 lower_ir 降级 (见 `class_has_virtual_base`), 跳过。
        if self.class_has_virtual_base(class_id, &mut Vec::new()) {
            return;
        }
        let owner = class_id.as_symbol();
        let link = self.class_link_name(class_id);
        if link.is_empty() {
            return;
        }
        let class_name = format!("~{}", link);
        let empty_body = crate::cpp::parser::CppBody {
            stmts: Vec::new(),
            is_decl: false,
        };
        let saved_class = self.current_class;
        self.current_class = Some(class_id);
        match self.build_function(
            &class_name,
            CxxType::Void,
            &[],
            &empty_body,
            // D-LINKAGE: 同隐式默认构造 —— 合成的隐式析构在每个 TU 各一份, 模糊链接。
            FnSym::dtor(Access::Public, owner).with_linkage(CxxLinkage::Vague),
        ) {
            Ok(dtor_sym) => {
                if let Some(info) = self.get_class_info_mut(class_id) {
                    info.destructor = Some(dtor_sym);
                }
                // 入口写自己类的 vptr (与用户析构同一约定)。
                let body_id = self.hir.functions.last().unwrap().body;
                let this_expr = match self.build_expr(&CppExpr::This) {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!("[sema] 隐式析构 vptr 写入失败 {}: {}", link, e);
                        self.current_class = saved_class;
                        return;
                    },
                };
                // 隐式析构也占虚槽: `class D : B {}` 且 B 有虚析构时, D 的隐式析构
                // 就是那条槽的重写 (否则 `_ZTV1D` 留着 `B_dtor_complete`,
                // `delete (B*)d` 不销毁派生部分)。
                if let Some(base_dtor) = self.find_virtual_base_dtor(class_id) {
                    self.register_virtual_dtor_slot(class_id, dtor_sym, Some(base_dtor));
                }
                let set_self_vptr = self.add_stmt(HirStmtKind::SetVTablePtr {
                    class: class_id,
                    place: this_expr,
                    complete: false,
                });
                let dtor_body = &mut self.hir.bodies[body_id.0];
                dtor_body.stmts.insert(0, set_self_vptr);
                // D2 基子对象变体。
                self.emit_dtor_base_variant(class_id, dtor_sym);
            },
            Err(e) => {
                eprintln!("[sema] 合成隐式析构失败 {}: {}", link, e);
            },
        }
        self.current_class = saved_class;
    }

    /// 构建构造函数初始化列表
    /// 按照 C++ 标准的构造顺序：基类按声明顺序 → 成员按声明顺序 → 构造函数体
    /// 每个基类构造完成后更新 vptr 指向该基类的 vtable，全部完成后指向最派生类的 vtable。
    ///
    /// `variant` 区分 Itanium 的两个构造变体:
    /// - `Complete` (C1): 负责构造本对象的**全部** (含间接) 虚基子对象;
    ///   末尾写入完整对象的全部 vptr (含虚基子对象的 secondary vbptr)。
    /// - `Base` (C2): 作为基类子对象被构造, **不碰**虚基类 (由最派生
    ///   构造器统一构造一次), 也不写 `complete_only` 的 vbptr。
    fn build_ctor_initializers(
        &mut self,
        inits: &[crate::cpp::parser::CppCtorInit],
        class_id: ClassId,
        variant: crate::cpp::hir::CtorVariant,
    ) -> Result<Vec<HirStmtId>, String> {
        // 收集初始化器: 匹配名 (限定名取最后一段) -> 完整实参列表条目
        let mut init_map: HashMap<String, &crate::cpp::parser::CppCtorInit> = HashMap::new();
        for entry in inits {
            init_map.insert(ctor_init_key(&entry.name).to_string(), entry);
        }

        let mut result: Vec<HirStmtId> = Vec::new();

        // 1. 检查是否是委托构造（初始化列表第一项是类名自己）
        let class_name = self
            .get_symbol(class_id.as_symbol())
            .map(|s| s.name.clone())
            .unwrap_or_default();

        if let Some(deleg_init) = init_map.get(&class_name) {
            // 委托构造：直接调用同类的另一个构造函数 (实参列表已由 parser 完整保留)
            let args = self.build_init_args(&deleg_init.args)?;
            let stmt = self.add_stmt(HirStmtKind::CtorInitBase {
                base: class_id, // 委托到自己
                ctor: self.resolve_ctor_symbol(class_id, &args),
                args,
            });
            result.push(stmt);
            return Ok(result);
        }

        // 注: vptr/vbptr 写入不由这里的解析期 class info 门控 (见函数末尾说明),
        //     是否需要 vptr 是 abi_layout 在完整类定义上算出的布局事实。

        // 1.5 虚基子对象: 只有完整对象构造器 (C1) 负责, 且按依赖顺序
        // (被其它虚基类依赖的先构造) 每个共享子对象只构一次。
        if matches!(variant, crate::cpp::hir::CtorVariant::Complete) {
            let order = self.vbase_ctor_order(class_id);
            for vb in order {
                if !self.class_needs_construction(vb) {
                    continue;
                }
                let vb_name = self
                    .get_symbol(vb.as_symbol())
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let args = match init_map.get(&vb_name) {
                    Some(e) => self.build_init_args(&e.args)?,
                    None => Vec::new(),
                };
                result.push(self.add_stmt(HirStmtKind::CtorInitBase {
                    base: vb,
                    ctor: self.resolve_ctor_symbol(vb, &args),
                    args,
                }));
            }
        }

        // 2. 基类初始化（按基类声明顺序）
        let info = self.get_class_info(class_id).cloned();
        if let Some(info) = info {
            for base in &info.bases {
                if base.is_virtual {
                    continue; // 虚基类不在此阶段处理
                }
                let base_name = self
                    .get_symbol(base.class.as_symbol())
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                if let Some(init_entry) = init_map.get(&base_name) {
                    let args = self.build_init_args(&init_entry.args)?;
                    result.push(self.add_stmt(HirStmtKind::CtorInitBase {
                        base: base.class,
                        ctor: self.resolve_ctor_symbol(base.class, &args),
                        args,
                    }));
                } else {
                    // 无显式初始化：默认构造（空参）
                    result.push(self.add_stmt(HirStmtKind::CtorInitBase {
                        base: base.class,
                        ctor: self.resolve_ctor_symbol(base.class, &[]),
                        args: Vec::new(),
                    }));
                }
                // 基类构造完成后，更新 vptr 指向该基类的 vtable。
                // 无条件发射: "该类到底有没有 vtable/vptr" 是**布局**问题,
                // 由 abi_layout 在 Sema 解析完整份类定义之后统一决定;
                // lower_ir 查 `ClassAbi::vptrs`, 空则自然成为 no-op。
                // (若在解析期用 class info 里的虚函数表来门控, 会漏写:
                //  构造函数体出现在 `virtual void f()` **之前**时, 此刻
                //  `virtual_methods` 还是空的。)
                let this_expr = self.build_expr(&CppExpr::This)?;
                result.push(self.add_stmt(HirStmtKind::SetVTablePtr {
                    class: base.class,
                    place: this_expr,
                    complete: false,
                }));
            }
        }

        // 3. 非静态数据成员初始化（按声明顺序）
        // ... (existing member init code)
        // 先收集所有字段及其声明顺序
        let class_scope = self
            .class_scope(class_id)
            .ok_or_else(|| "class scope not found for ctor init".to_string())?;
        let scope = &self.scopes[class_scope.0];
        let mut fields_in_order: Vec<(String, SymbolId)> = Vec::new();
        let mut all_field_syms: Vec<SymbolId> = Vec::new();
        for sym_ids in scope.symbols.values() {
            for &sid in sym_ids {
                if let Some(s) = self.get_symbol(sid) {
                    if matches!(s.kind, CxxSymbolKind::Field) {
                        all_field_syms.push(sid);
                    }
                }
            }
        }
        all_field_syms.sort_by_key(|s| s.0);
        for sid in &all_field_syms {
            if let Some(s) = self.get_symbol(*sid) {
                fields_in_order.push((s.name.clone(), *sid));
            }
        }

        for (field_name, field_sym) in &fields_in_order {
            let field_ty = self.get_symbol(*field_sym).map(|s| s.ty.clone());
            // 成员类型是类时, 要选定它的哪个重载构造 (标量成员无构造)
            let member_class = match &field_ty {
                Some(CxxType::Class(c)) => Some(*c),
                _ => None,
            };
            let args: Vec<HirExprId> = match init_map.get(field_name) {
                Some(entry) if member_class.is_some() => self.build_init_args(&entry.args)?,
                Some(entry) => {
                    // 标量成员: 圆括号/花括号里必须恰好一个初始化器;
                    // `a()` (空列表) 是值初始化 → 0。
                    match entry.args.as_slice() {
                        [] => vec![self.add_expr(
                            HirExprKind::IntLiteral(0),
                            // 值初始化的零必须带**成员自己的类型**, 否则 `double a;`
                            // 的 `a()` 会按 int 语义写 4 字节。
                            field_ty.clone().unwrap_or(CxxType::Integer {
                                bits: 32,
                                signed: true,
                            }),
                        )],
                        [one] => vec![self.build_expr(one)?],
                        many => {
                            return Err(format!(
                                "scalar member `{}` initialized with {} values (list                                  initialization of scalars is not supported)",
                                field_name,
                                many.len()
                            ))
                        },
                    }
                },
                None => {
                    // 未出现在初始化列表里的类类型成员仍需**默认构造**
                    // (C++11 [class.base.init]/8: 隐式成员初始化器)。
                    match member_class {
                        Some(c) if self.class_needs_construction(c) => Vec::new(),
                        _ => continue,
                    }
                },
            };
            let ctor = member_class.and_then(|c| self.resolve_ctor_symbol(c, &args));
            result.push(self.add_stmt(HirStmtKind::CtorInitMember {
                member: *field_sym,
                ctor,
                args,
            }));
        }

        // 4. 所有基类和成员构造完成后，设置 vptr 指向当前（最派生）类的 vtable
        //
        // 这里**不能**用解析期的 `needs_vptr` 门控: 构造函数定义通常写在类内
        // 虚函数之前, 此刻 `info.virtual_methods` 尚未登记, 会误判成"不需要
        // vptr" 而不写 vptr, 于是对象头是 0, 任何虚派发 / typeid(e) 动态路径
        // 都段错误。是否需要 vptr 由 abi_layout (布局唯一真源) 在完整类定义上
        // 算出, lower_ir 查询 `ClassAbi::vptrs`: 无 vptr 的类发射为空。
        let this_expr = self.build_expr(&CppExpr::This)?;
        result.push(self.add_stmt(HirStmtKind::SetVTablePtr {
            class: class_id,
            place: this_expr,
            complete: matches!(variant, crate::cpp::hir::CtorVariant::Complete),
        }));

        Ok(result)
    }

    /// 递归检查基类链中是否有虚函数
    fn base_has_virtual(&self, class_id: ClassId) -> bool {
        if let Some(info) = self.get_class_info(class_id) {
            if !info.virtual_methods.is_empty() {
                return true;
            }
            for base in &info.bases {
                if self.base_has_virtual(base.class) {
                    return true;
                }
            }
        }
        false
    }

    /// `typeid` 表达式的结果类型。
    ///
    /// 标准语义 ([expr.type.id]/3) 是 `const std::type_info&`。本 TU 里
    /// `std::type_info` 可见 (即 `#include <typeinfo>`) 时按标准返回引用, 夹具
    /// 就能直接 `typeid(x).name()` / `.before()`, 与 g++ 同源可对照。
    ///
    /// `<typeinfo>` 未被包含时回退成 M17 的降级形态 `void*` (不透明 typeinfo
    /// 对象地址, 只做地址相等比较): 早期夹具全靠 `typeid(A) == typeid(B)`,
    /// 引用形态会让它们需要真正的 `operator==`, 属于不必要的破坏。
    fn typeid_result_type(&self) -> CxxType {
        match self.resolve_qualified_class_symbol(&["std".to_string()], "type_info") {
            Some(sym) => CxxType::lref(Box::new(CxxType::Class(ClassId(sym.0)))),
            None => CxxType::ptr(Box::new(CxxType::Void)),
        }
    }

    /// 类的链接名前缀 (命名空间下为 `ns_Class`, 否则为 `Class`)。
    ///
    /// 必须与 `lower_ir::symbol_link_name` 对 Class 符号的取值一致:
    /// ctor/dtor/method 的符号名与 abi_layout 里 `_ZTV{mangled}` 都以此为基础。
    pub fn class_link_name(&self, class_id: ClassId) -> String {
        let sym = match self.get_symbol(class_id.as_symbol()) {
            Some(s) => s,
            None => return String::new(),
        };
        sym.linkage_name.clone().unwrap_or_else(|| sym.name.clone())
    }

    /// 类的**简单**名 (不带 `ns_` 链接前缀、不带 `::` 路径): 与 parser 给的
    /// `class` 前缀最后一段、以及类内 ctor/dtor 的符号名同一口径。
    pub fn class_simple_name(&self, class_id: ClassId) -> String {
        self.get_symbol(class_id.as_symbol())
            .map(|s| s.name.clone())
            .unwrap_or_default()
    }

    /// `ns::Outer::Inner` -> `Inner` (空段过滤后取最后一段)。
    fn path_last_segment(path: &str) -> &str {
        path.split("::")
            .filter(|p| !p.trim().is_empty())
            .last()
            .unwrap_or("")
            .trim()
    }

    /// 解析类路径 `Foo` / `ns::Foo` / `Outer::Inner` / `ns::Tpl<Args>` 到 ClassId。
    ///
    /// 与 [`Self::resolve_qualified_class_symbol`] 同一逐段走法 ([basic.lookup.qual]:
    /// 首段从当前作用域向外找, 后续段只在已解析作用域内找), 区别只在
    /// 输入是一个已拼好的 `::` 路径串 (parser 对类外成员定义就是这样给的),
    /// 而且**最后一段**必须命中 Class。命名空间内/嵌套类的类外定义需要它。
    ///
    /// D204: 分段只在**深度 0** 的 `::` 上进行 ([`split_qualified_depth0`]), 带实参表
    /// 的段 (`wi::int_traits<wi::hwi_with_prec>`, 真源 `gcc/wide-int.h:2061-2079`) 不是
    /// 普通类符号 —— 它的身份由**注册表**给, 见 [`Self::resolve_template_id_class_symbol`]。
    /// 旧的朴素 `split("::")` 会砍穿实参表, 于是没有任何一段命中类符号, 整条限定名
    /// 报 `unknown class` (报错文本里的 `wi :: hwi_with_prec` 就是被切开的那一段)。
    fn resolve_class_path(&self, path: &str) -> Option<ClassId> {
        let parts = crate::cpp::template::split_qualified_depth0(path);
        if parts.is_empty() {
            return None;
        }
        let mut scope = self.global_scope();
        // D204: 已经**走平**的那些段 ([basic.lookup.qual]/1 的 nested-name-specifier)。
        // 走到 template-id 段时必须把它交给注册表查询, 否则 `ns::tr<ns::X>` 里的 `tr`
        // 是被当成全局裸名去查的 —— 实例类落在 `ns` 内时就永远查不到 (见
        // [`Self::resolve_template_id_class_symbol`])。
        let mut walked: Vec<String> = Vec::new();
        let mut result = None;
        for (idx, part) in parts.iter().enumerate() {
            // 本段候选: template-id 段问注册表 (身份 = 已登记的显式特化), 普通段沿用
            // 既有的逐段作用域查找。两者都只给出 Class / Namespace 符号, 走法一致。
            let (base, tpl_args) = crate::cpp::template::split_template_id_segment(part);
            let syms: Vec<SymbolId> = match tpl_args {
                Some(args_text) => self
                    .resolve_template_id_class_symbol(&walked, base, args_text)
                    .map(|s| vec![s])
                    .unwrap_or_default(),
                None => self.lookup_qualifier_segment(scope, part, idx == 0),
            };
            let mut next = None;
            let mut class_sym = None;
            for &s in &syms {
                if let Some(sym) = self.get_symbol(s) {
                    match sym.kind {
                        CxxSymbolKind::Class => {
                            class_sym = Some(s);
                            next = Some(sym.scope);
                            break;
                        },
                        CxxSymbolKind::Namespace => {
                            next = Some(sym.scope);
                        },
                        _ => {},
                    }
                }
            }
            scope = next?;
            // 本段已经落到一个 Class / Namespace 作用域上, 计入「已走平」的前缀。
            walked.push(match tpl_args {
                Some(_) => base.to_string(),
                None => part.trim().to_string(),
            });
            if idx + 1 == parts.len() {
                result = class_sym.map(ClassId::from);
            }
        }
        result
    }

    /// template-id 限定段 (`int_traits<wi::hwi_with_prec>`) 指向的那个**类符号**。
    ///
    /// 这是 [basic.def.outside]/1 的类外成员定义唯一需要问的问题, 而答案有三个来源,
    /// 各自都只有一处真源:
    ///   * **实参表**: 书写文本经 [`TemplateRegistry::written_spec_args`] 解析并用
    ///     `normalize_template_id` 补齐省略的默认实参 (#16/D203 同一真源) 且把裸名
    ///     类型实参归一到唯一的限定名 (D204), 因此 `A<int>` 与 `A<int, int>` (尾参带
    ///     默认)、类内写的 `tr<X>` 与类外写的 `ns::tr<ns::X>` 都是同一个特化、同一个类;
    ///   * **归属**: [`TemplateRegistry::explicit_spec_class_name`] 只认**已登记的显式
    ///     特化** ([temp.expl.spec]/1), 主模板的隐式实例化不算 —— 那条守卫让
    ///     `wi::traits<int>::get` (从未声明特化) 保持硬错, 与 g++ 一致;
    ///   * **作用域**: `walked` 是调用方已经走平的 nested-name-specifier
    ///     ([basic.lookup.qual]/1: 首段向外找, 后续段只在已解析作用域**内**找)。
    ///     单态化产物落在声明它的那条特化所在的命名空间里 (`merge_instantiated` 的
    ///     D172 下沉), 因此不带上这一层就查不到那个类符号。
    ///   * **名字→符号**: 复用既有唯一的桥 [`Self::template_instance_class_symbols_at`]
    ///     (登记名优先、公式名兜底、含作用域限定与全局兜底), 于是类外定义与使用点
    ///     `wi::int_traits<wi::hwi_with_prec>::get_precision (h)` 必然落在同一个 ClassId。
    ///
    /// **只查不造**: 该特化尚未生成实体时返回 `None`, 由调用方如实报错。类外定义不是
    /// 实例化触发点 ([temp.inst]/2), 凭空造一个前向类会让「同一个类两个实体」成为可能。
    /// (实体本身的生成点是**特化声明**, 由 `native.rs` 的收集趟在那里驱动实例化 —— 见
    /// `collect_template_refs_from_decl` 的 `FullSpec` 臂。)
    fn resolve_template_id_class_symbol(
        &self,
        walked: &[String],
        base: &str,
        args_text: &str,
    ) -> Option<SymbolId> {
        let args = self
            .templates
            .written_spec_args(base, args_text)
            .filter(|a| !a.is_empty())?;
        // 归属守卫 (只认显式特化) —— 与下面查符号用的是同一个注册表, 不会漂移。
        self.templates.explicit_spec_class_name(base, args_text)?;
        // 名字候选: 末段裸名 (使用点与注册表都按它走, `canonical_name` 负责补前缀)、
        // 它的规范名, 再叠上「已走平作用域 + 末段名」这一形 (`ns::tr`) —— 同一个注册表
        // 事实的几种书写, 顺序不产生第二个实体 (命中即返回, 且都过同一张实例缓存)。
        let mut names: Vec<String> = Vec::new();
        for n in [base.to_string(), self.templates.canonical_name(base)] {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        if !walked.is_empty() {
            let joined = format!("{}::{}", walked.join("::"), base);
            for n in [joined.clone(), self.templates.canonical_name(&joined)] {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        for name in &names {
            if let Some(sym) = self
                .template_instance_class_symbols_at(walked, name, &args)
                .into_iter()
                .next()
            {
                return Some(sym);
            }
        }
        None
    }

    /// 该类的对象头部是否需要 vptr (含 vbptr)。
    ///
    /// 两种来源: 自己或基类链上有虚函数 → 需要 vptr; 有虚基类 → 需要
    /// vbptr (Itanium 下两者共用同一 address point 槽位)。二者任一成立
    /// 构造函数就必须写入 vptr, 否则运行期虚派发/this-adjust 拿到的是 0。
    pub fn class_needs_vptr(&self, class_id: ClassId) -> bool {
        self.base_has_virtual(class_id) || !self.all_virtual_bases_of(class_id).is_empty()
    }

    /// 该类的对象是否需要真实构造 (存在可用的构造函数实体)。
    ///
    /// 用于门控 `CtorInitBase`: 对不需要任何初始化的基类/虚基类发射构造
    /// 调用会引用不存在的 `<Class>_ctor_base` 符号 (链接期 undefined),
    /// 反之需要设置 vptr/vbptr 或初始化子对象的类必须被调用。
    pub fn class_needs_construction(&self, class_id: ClassId) -> bool {
        self.class_needs_construction_rec(class_id, &mut Vec::new())
    }

    fn class_needs_construction_rec(&self, class_id: ClassId, seen: &mut Vec<ClassId>) -> bool {
        if seen.contains(&class_id) {
            return false;
        }
        seen.push(class_id);
        if self.class_needs_vptr(class_id) {
            return true;
        }
        let info = match self.get_class_info(class_id) {
            Some(i) => i.clone(),
            None => return false,
        };
        // 用户提供了构造函数体 (登记进 HIR 函数表) → 需要调用它
        for ctor in &info.constructors {
            if self.member_body_exists(*ctor) {
                return true;
            }
        }
        // 体在**类外**给出且尚未构建到 (`Foo::Foo(){}` 写在使用点之后):
        // 实体存在, 只是 `hir.functions` 要等那条声明被处理。前置扫描已记下。
        if self
            .out_of_class_ctor_defs
            .contains(&self.class_simple_name(class_id))
        {
            return true;
        }
        // 基类子对象需要构造 → 本类构造必须转发
        for base in &info.bases {
            if self.class_needs_construction_rec(base.class, seen) {
                return true;
            }
        }
        // 类类型字段需要构造 → 同上
        for field in self.class_field_symbols(class_id) {
            if let Some(CxxType::Class(c)) = self.get_symbol(field).map(|s| &s.ty) {
                if self.class_needs_construction_rec(*c, seen) {
                    return true;
                }
            }
        }
        false
    }

    /// 虚基子对象的构造顺序 (最派生构造器 C1 使用)。
    ///
    /// Itanium 规则: 若虚基 X 自身 (传递地) 以虚基 Y 为基, 则 Y 必须先于 X
    /// 构造 —— 因为 X 的 C2 不碰虚基, 共享子对象只能由更深层的先建好。
    /// 以「被多少个其它虚基依赖」为主键降序、声明序为次键排序, 与 g++ 对
    /// `Final`(菱形) 的实测顺序 Base → Mid1 → Mid2 一致。
    pub fn vbase_ctor_order(&self, class_id: ClassId) -> Vec<ClassId> {
        let all = self.all_virtual_bases_of(class_id);
        let mut order = all.clone();
        order.sort_by_key(|v| {
            std::cmp::Reverse(
                all.iter()
                    .filter(|w| *w != v && self.is_virtual_base_of(*v, **w))
                    .count(),
            )
        });
        order
    }

    /// 判断构造函数的种类（copy / move / normal / delegating）。
    ///
    /// Stage 4: 最小匹配规则:
    /// - Copy ctor: 第一个参数是 `const T&` 或 `T&`（T 是类自身）
    /// - Move ctor: 第一个参数是 `T&&`（T 是类自身）
    /// - Delegating: 初始化列表第一项是类名自己（委托到同类的其他构造函数）
    /// - Normal: 其他情况
    pub fn classify_ctor(
        &self,
        class_id: ClassId,
        params: &[(String, CxxType)],
        inits: &[crate::cpp::parser::CppCtorInit],
    ) -> CtorKind {
        // 先检查是否是委托构造
        let class_name = self
            .get_symbol(class_id.as_symbol())
            .map(|s| s.name.clone())
            .unwrap_or_default();
        if inits.iter().any(|e| ctor_init_key(&e.name) == class_name) {
            return CtorKind::Delegating;
        }

        // 检查第一个参数是否是对自身类的引用
        if let Some((_, first_ty)) = params.first() {
            match first_ty {
                CxxType::LValueRef { to: inner, .. } => {
                    // T& 或 const T& -> copy ctor
                    if let CxxType::Class(cid) = inner.as_ref() {
                        if *cid == class_id {
                            return CtorKind::Copy;
                        }
                    }
                },
                CxxType::RValueRef { to: inner, .. } => {
                    // T&& -> move ctor
                    if let CxxType::Class(cid) = inner.as_ref() {
                        if *cid == class_id {
                            return CtorKind::Move;
                        }
                    }
                },
                _ => {},
            }
        }

        CtorKind::Normal
    }

    /// 把 ctor-initializer 的实参列表降级成 HIR 表达式序列。
    fn build_init_args(&mut self, args: &[CppExpr]) -> Result<Vec<HirExprId>, String> {
        let mut hir_args = Vec::with_capacity(args.len());
        for arg in args {
            hir_args.push(self.build_expr(arg)?);
        }
        Ok(hir_args)
    }

    // --- 声明构建 ---

    fn build_decl(&mut self, decl: &CppDecl) -> Result<(), String> {
        match decl {
            CppDecl::FreeFn {
                ret,
                name,
                params,
                body,
                trailing_ret_type,
                is_static,
                is_inline,
                ..
            } => {
                // 计算返回类型: D171 [dcl.fct]/[dcl.spec.auto] trailing 返回类型
                // (`auto f(int) -> R;`) 的**真实类型在 `->` 右侧**, ret 只是占位
                // `Auto`; 无 trailing 的纯 `Auto`/`decltype(auto)` 是**推导返回类型**
                // ([dcl.spec.auto]), 先按占位登记、函数体构建完再从 return 反推
                // (见 [`Sema::deduce_ret_from_body`])。
                let ret_src = trailing_ret_type.as_ref().unwrap_or(ret);
                let deduce = Self::deduced_ret_mode(ret_src);
                let ret_ty = if deduce.is_some() {
                    CxxType::Void
                } else {
                    self.convert_type(ret_src)?
                };
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    let ct = self.convert_type(pty)?;
                    param_tys.push((pname.clone(), ct));
                }
                // 类内 `friend f();` 的类外定义: 复用友元声明登记的那个符号, 否则
                // 定义体拿不到友元身份 (访问检查按符号 id 认友元), 合法访问会被拒。
                let existing = self.take_pending_friend_def(name, &param_tys);
                // D-LINKAGE: 自由函数的链接性 = 本条声明的 `static` / `inline`
                // 与「匿名命名空间 floor」的合并; 内部链接优先于模糊链接由
                // `CxxLinkage::join` 保证 ([basic.link]/6: 一条 TU 里任一声明写
                // `static`, 整个名字就是内部链接, 哪怕别处写成 `inline`)。
                let linkage = CxxLinkage::from_decl(*is_static, *is_inline)
                    .join(self.unnamed_namespace_linkage());
                let props = match existing {
                    Some(sym) => FnSym::free_fn_existing(Access::Public, sym),
                    None => FnSym::free_fn(Access::Public),
                }
                .with_linkage(linkage);
                // D176-C: 标记必须紧贴调用放下 —— build_function 入口即 `take()` 消费。
                self.deduce_ret = deduce;
                let fn_sym = self.build_function(name, ret_ty, &param_tys, body, props)?;
                self.hir.top_level.push(HirTopLevelDecl::Function(fn_sym));
                Ok(())
            },
            CppDecl::Class(class_decl) => {
                // struct / class 一律 public: 顶层 class 也是 public
                // (成员的精确访问级由 parser 的 member_access 表定, 见
                // `member_access_of`)
                let access = Access::Public;

                // 查找第一遍已注册的类（或新建，如果没有）
                let class_id = self
                    .lookup_unqualified(&class_decl.name)
                    .into_iter()
                    .find_map(|sym| {
                        let s = self.get_symbol(sym)?;
                        if matches!(s.kind, CxxSymbolKind::Class) {
                            Some(ClassId::from(sym))
                        } else {
                            None
                        }
                    });

                let (class_id, _class_scope) = match class_id {
                    Some(existing_id) => {
                        // 第一遍已注册，现在 push scope 并更新基类
                        let class_scope = self.push_scope(ScopeKind::Class);
                        if let Some(s) = self.scopes.get_mut(class_scope.0) {
                            s.owner_symbol = Some(existing_id.as_symbol());
                        }
                        // 更新符号的 scope 字段
                        if let Some(sym) = self.symbols.get_mut(existing_id.0) {
                            sym.scope = class_scope;
                        }
                        // 解析并更新基类
                        let base_classes = self.parse_base_specs(&class_decl.name, &class_decl.bases)?;
                        self.update_class_bases(existing_id, &base_classes);
                        (existing_id, class_scope)
                    },
                    None => {
                        // 未注册过，完整注册
                        let base_classes = self.parse_base_specs(&class_decl.name, &class_decl.bases)?;
                        self.register_class(class_decl.name.clone(), access, &base_classes)
                    },
                };

                // [class.union]: 把 `union` 标记带到类信息里, 供布局层选择
                // 重叠字段。`register_class` 可能复用第一遍的占位 class_infos,
                // 所以两条分支都要写。
                while self.class_infos.len() <= class_id.0 {
                    self.class_infos.push(ClassInfo::default());
                }
                self.class_infos[class_id.0].is_union = class_decl.is_union;
                // D261 [dcl.attr.alignment]/2: 记录级 `alignas` 已经解析进
                // `ClassDecl.align` (`struct alignas (T) U { … }`), 但布局层还没有
                // 消费它的位置 (#51: 要接进 `ClassAbi.align`, 它决定 `sizeof` 与同类
                // 对象之间的间隔)。这里**响错**, 绝不默默退回自然对齐 —— 那是一条
                // 静默错布局, 会一路带到链接期之后。
                if !class_decl.align.is_empty() {
                    return Err(format!(
                        "record-level alignas on '{}' is parsed but not yet modeled in layout",
                        class_decl.name
                    ));
                }

                // 进入类作用域处理成员
                let old_class = self.current_class;
                self.current_class = Some(class_id);
                // complete-class context: `build_decl::Class` 只由**定义**
                // (`struct X { ... }`) 触发 (前向声明是 `CppDecl::Typedef`),
                // 所以进入成员处理时即可把该类标为完整。这让类内联成员函
                // 数体 (`int f(){ return this->x; }`) 能合法访问自身成员 / 对自身
                // 取 sizeof。真正的字段布局仍由 abi_layout 按字段独立计算。
                while self.class_infos.len() <= class_id.0 {
                    self.class_infos.push(ClassInfo::default());
                }
                self.class_infos[class_id.0].is_complete = true;
                // 「这枚类在哪一刻变完整」是 `base class '…' is incomplete` 唯一缺的
                // 一环证据: 发射序能说明实例**应当**落在哪里, 但真正决定成败的是
                // sema 处理到它的那一步。`DCC_TPL_NAMES` 子串过滤, 免得整份 TU 刷屏。
                if let Ok(filter) = std::env::var("DCC_TPL_NAMES") {
                    let nm = self.incomplete_type_name(class_id);
                    if filter.split(',').any(|f| !f.is_empty() && nm.contains(f)) {
                        eprintln!("[sema] complete {} (#{})", nm, class_id.0);
                    }
                }

                // 处理成员 (complete-class context 三遍, 见 `build_class_members`)
                self.build_class_members(class_decl, class_id)?;

                // 虚基子对象具名字段: 布局层为每个（包含间接）虚基子对象
                // 供了一个 `__vb_<Name>` 句柄字段 (偏移 = 共享子对象在对象内的
                // 静态偏移), 以使「共享子对象的地址」在源码/IR 里可表达。
                // 这里在符号表里注册同名的 Field 符号, 使 `o.__vb_Base` 能过
                // 名字查找与访问检查; 偏移则由布局层 (abi_layout) 统一给出。
                let vbs = self.all_virtual_bases_of(class_id);
                for vb in vbs {
                    let vb_name = self
                        .get_symbol(vb.as_symbol())
                        .map(|s| s.name.clone())
                        .unwrap_or_default();
                    let handle = crate::cpp::abi_layout::vbase_subobject_field_name(&vb_name);
                    let already = self
                        .class_scope(class_id)
                        .map(|sc| !self.lookup_qualified(sc, &handle).is_empty())
                        .unwrap_or(true);
                    if already {
                        continue;
                    }
                    let sym = self.add_symbol(
                        handle,
                        CxxSymbolKind::Field,
                        CxxType::Class(vb),
                        Access::Public,
                    );
                    self.set_owner(sym, class_id.as_symbol());
                }

                // 隐式默认构造函数 (C++11 [class.default.ctor]):
                // 类内没写任何 ctor 但对象仍需初始化 (要写 vptr/vbptr、要转发
                // 基类子对象或类成员的构造) 时, 必须合成 `Class()` 并发射定义,
                // 否则 `Dog d;` 这类默认构造的局部对象 vptr 为 0, 运期
                // typeid / 虚派发会读空指针。
                self.synthesize_implicit_default_ctor(class_id);

                // 隐式析构函数 (C++11 [class.dtor]): 类内未写析构但对象仍需
                // 析构 (多态类要回写 vptr / 基类或类成员需析构) 时, 必须
                // 发射 D1 (`<class>_dtor_complete`) + D2 (`<class>_dtor_base`),
                // 否则派生类析构收尾按 `<base>_dtor_base` 调用时会链接期
                // undefined (如 Base←Mid←Leaf 链中无用户析构的 Mid)。
                self.synthesize_implicit_dtor(class_id);

                // 回到类的父作用域
                // register_class push 了一个 scope，需要 pop
                self.pop_scope();
                self.current_class = old_class;

                self.hir
                    .top_level
                    .push(HirTopLevelDecl::Class(class_id.as_symbol()));
                Ok(())
            },
            CppDecl::GlobalVar {
                ty,
                name,
                init,
                is_const,
                ..
            } => {
                // D176-A: 命名空间作用域的 `auto` / `auto *..*` 声明符按
                // [dcl.type.auto.deduct] 从初值推导, 与局部变量 (`LocalVar`) 同一套
                // 判据 —— 此前直接 `convert_type(ty)`, 撞上 `MangleType::Auto` 叶子就
                // 报 `unsupported type: Auto` (configure C++14 门禁的
                // `constexpr auto ivii = 0b101010;`)。推不出的一律**干净拒绝**,
                // 绝不给一个能编但值错的对象类型。
                let mut init_built = false;
                let var_ty = match ty {
                    MangleType::Auto | MangleType::DecltypeAuto => {
                        let init_expr = init.as_ref().ok_or_else(|| {
                            "auto variable must have an initializer".to_string()
                        })?;
                        if let Some((cid, _)) = self.ctor_call_of_init(init_expr) {
                            CxxType::Class(cid)
                        } else {
                            let init_id = self.build_expr(init_expr)?;
                            init_built = true;
                            self.hir.exprs[init_id.0].ty.clone()
                        }
                    },
                    _ if Self::auto_leaf_ptr_depth(ty).is_some() => {
                        let depth = Self::auto_leaf_ptr_depth(ty).unwrap();
                        let init_expr = init.as_ref().ok_or_else(|| {
                            "auto variable must have an initializer".to_string()
                        })?;
                        let init_id = self.build_expr(init_expr)?;
                        init_built = true;
                        let u = self.hir.exprs[init_id.0].ty.clone();
                        Self::auto_deduce_ptr_ty(&u, depth).ok_or_else(|| {
                            format!(
                                "unsupported auto: {} pointer declarator(s) but initializer is not a compatible pointer",
                                depth
                            )
                        })?
                    },
                    _ => self.convert_type(ty)?,
                };
                // 全局对象定义要求完整类型 (含数组元素)。
                self.require_complete_type(&var_ty)?;
                // M54: 重声明 (extern 声明 + 定义) 复用同一符号, 不完整数组
                // 由定义处的真实边界补齐; 详见 `global_var_redeclaration`。
                let redecl = self.global_var_redeclaration(name, &var_ty);
                let is_class_object = matches!(&var_ty, CxxType::Class(_));
                let sym = match redecl {
                    Some((sid, completes)) => {
                        if completes {
                            self.symbols[sid.0].ty = var_ty.clone();
                        }
                        sid
                    },
                    None => self.add_symbol(
                        name.clone(),
                        CxxSymbolKind::Variable,
                        var_ty.clone(),
                        Access::Public,
                    ),
                };
                self.mark_object_const(sym, *is_const);
                // 命名空间作用域的类对象要**运行期初始化** (构造 + 析构登记),
                // 与 g++ 的 `__cxx_global_var_init` + `.init_array` 同构。
                if is_class_object {
                    let cid = match &var_ty {
                        CxxType::Class(c) => *c,
                        _ => unreachable!("is_class_object 已保证"),
                    };
                    self.register_global_dynamic_init(sym, cid)?;
                }
                self.hir.top_level.push(HirTopLevelDecl::Variable(sym));
                // M54: 初值必须留住 —— 它是全局对象静态存储内容的唯一来源。
                // `build_expr` 保留原有语义 (参与重载决议/诊断), 但表达式本身
                // 按原始 AST 存下, 由 native 发射端折叠成静态初始化器。
                if let Some(e) = init {
                    // auto 推导已经 build 过一次初值 (拿类型), 不再重复。
                    if !init_built {
                        self.build_expr(e)?;
                    }
                    self.global_var_inits.insert(sym, e.clone());
                }
                Ok(())
            },
            CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                // 命名空间: 注册 (或重开) namespace 符号 + 作用域, 递归处理成员。
                // D160: `inline namespace`([namespace.rat]) 与 `CppDecl::Namespace` 同路
                // 登记并递归其 body —— 此前这里只匹配 `Namespace`, inline-namespace 落到
                // 末尾 catch-all 报 `unsupported top-level declaration: Discriminant(24)`
                // (libstdc++ `c++config.h` 的 `inline namespace __cxx11 {...}` 随 libcpp
                // `errors.ii` 展开进真实语料)。内联命名空间成员的「提升到包围作用域」
                // 是更深的语义特征, 本站先按普通命名空间登记 (与属性/abi_tag 不进 codegen
                // 的既有取舍一致), 提升留作后继。
                let outer = self.current_scope;
                let (_, reopened) = self.enter_namespace(name.as_deref());
                for d in body {
                    self.build_decl(d)?;
                }
                if reopened {
                    self.current_scope = outer;
                } else {
                    self.pop_scope();
                }
                Ok(())
            },
            CppDecl::OperatorFn {
                class,
                op,
                params,
                body,
                ret,
                is_unary,
                is_static,
                is_inline,
                is_const,
            } => {
                // 运算符重载函数: 全局或类外成员运算符, 符号名 operator<encode>
                // D-LINKAGE: 非成员运算符按自由函数判 (可 `static` 可 `inline`);
                // 成员运算符的 `is_static` 在 parser 里已恒为 false (类体内 `static`
                // 是「静态成员」, 与链接性无关)。
                let op_linkage = if class.is_some() {
                    CxxLinkage::from_decl(false, *is_inline)
                } else {
                    CxxLinkage::from_decl(*is_static, *is_inline)
                        .join(self.unnamed_namespace_linkage())
                };
                let ret_ty = self.convert_type(ret)?;
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    let ct = self.convert_type(pty)?;
                    param_tys.push((pname.clone(), ct));
                }
                let sym_name = format!("operator{}", op.encode_name());
                if let Some(class_name) = class {
                    // 类外成员运算符定义: 查找类, 以 Method 注册
                    let class_syms = self.lookup_unqualified(class_name);
                    let class_id = class_syms
                        .iter()
                        .find_map(|&s| {
                            let sym = self.get_symbol(s)?;
                            if matches!(sym.kind, CxxSymbolKind::Class) {
                                Some(ClassId::from(s))
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| format!("operator class '{}' not found", class_name))?;
                    let owner = class_id.as_symbol();
                    let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
                    // D290 [basic.def.outside]/1 + [class.member.lookup]/1: 类外成员
                    // 运算符与类内声明是**同一个实体** —— 先前既不找回那条声明, 也不换
                    // 作用域, 于是定义处的符号留在文件作用域:
                    //   * 同一实体两条符号 (类内声明 + 类外定义), 布局层登记成两条虚槽;
                    //   * 运算符的展平名 (`operator==` -> `operatoreq`) 全 TU 共用一个,
                    //     落到文件作用域就等于**每个类**的同名运算符互相可见 —— 实测
                    //     `gcc/rtl.h:2160` 的 `subreg_shape::operator!=` 体里
                    //     `!operator == (other)` 绑到先登记的 `double_int::operator==`
                    //     (`[sema-trace] implicit-this written=operatoreq
                    //       owner=double_int cur_class=subreg_shape`), 下游 base-adjust
                    //     只能报 `member does not belong to this class hierarchy`
                    //     (generator 18/34 TU 榜首)。绑对类型时这就是静默错调。
                    // 处置与 `build_out_of_line_member_fn` (D281) 逐字同法: 能复用就复用,
                    // 新建的那枚登记进**宿主类作用域**。Method 的链接名与此无关
                    // (`compute_linkage_name` 对 Method 返回 None), 符号身份不变。
                    let existing = self.find_class_member_symbol(
                        class_id,
                        &sym_name,
                        CxxSymbolKind::Method,
                        &plain,
                        *is_const,
                    );
                    let props = match existing {
                        Some(sym) => FnSym::method(Access::Public, owner, *is_const, false)
                            .on_existing(sym)
                            .with_linkage(op_linkage),
                        None => FnSym::method(Access::Public, owner, *is_const, false)
                            .with_linkage(op_linkage),
                    };
                    let saved_scope = self.current_scope;
                    if existing.is_none() {
                        if let Some(cs) = self.class_scope(class_id) {
                            self.current_scope = cs;
                        }
                    }
                    let saved_class = self.current_class;
                    self.current_class = Some(class_id);
                    let method_sym =
                        self.build_function(&sym_name, ret_ty, &param_tys, body, props)?;
                    self.current_class = saved_class;
                    self.current_scope = saved_scope;
                    // 只有类内未声明过的新成员才进 methods: 已声明的那条已在列表里,
                    // 再推一次会让布局层把同一个运算符登记成两条虚槽。
                    if existing.is_none() {
                        if let Some(info) = self.get_class_info_mut(class_id) {
                            info.methods.push(method_sym);
                        }
                    }
                    Ok(())
                } else {
                    // 全局运算符函数
                    let fn_sym = self.build_function(
                        &sym_name,
                        ret_ty,
                        &param_tys,
                        body,
                        FnSym::free_fn(Access::Public).with_linkage(op_linkage),
                    )?;
                    self.hir.top_level.push(HirTopLevelDecl::Function(fn_sym));
                    let _ = is_unary;
                    Ok(())
                }
            },
            CppDecl::ExportBlock(inner) => {
                // export { ... }: 内部声明正常处理
                for d in inner {
                    self.build_decl(d)?;
                }
                Ok(())
            },
            CppDecl::RawExternC(_text, decls) => {
                // D70: `extern "C" { ... }` 块体已在主解析器里解析一次 (见
                // `CppParser::parse_linkage_spec`), 块内声明随本条 `RawExternC`
                // 一并携带, 其编译期常量也已回灌进主解析器. native 路径直接
                // 逐条消费携带的声明即可, 不再另起子解析器重解析 (单一真源).
                for d in decls {
                    self.build_decl(d)?;
                }
                Ok(())
            },
            CppDecl::Template { params, decl, .. } => {
                // 模板声明通常已在 native.rs 被过滤, 此处递归处理内部声明。
                // D179: 进入模板体前把**本层形参名**压栈 —— 基类位置写的
                // `: public storage` 在定义期是依赖名 ([temp.dep.type]/9), 按普通
                // 类名解析就会报 「base class 'storage' not found」, 而这条错误
                // 挡住 generator 层 24/26 与 gcc/cp 37/41 只 TU (真源
                // `gcc/wide-int.h:775`)。
                self.push_template_def_params(&params.params);
                let r = self.build_decl(decl);
                self.pop_template_def_params();
                r
            },
            CppDecl::PartialSpec { decl, .. } => self.build_decl(decl),
            CppDecl::FullSpec { .. } => {
                // M51: 全特化 (`template <> struct X<int> { ... }`, `<stdfloat>` /
                // `<print>` 惯用法) 不是独立实体: 它的成员属于被特化的那个类,
                // 由 native.rs 的 TemplateRegistry (`register_full` ->
                // `instantiate_class`) 在实例化时展开. 在这里递归内部成员会把
                // 成员函数/成员变量当成顶层声明 (sema 只能报
                // "top-level member declaration not supported").
                Ok(())
            },
            CppDecl::AnonAggr {
                is_union,
                members,
                name,
            } => {
                // [dcl.type.anon]/1: 匿名聚合体 (`union { int i; char b[4]; } punned;`)
                // 没有 tag, 包围它的声明引入一个**唯一类类型**并以 `name` 命名该
                // 对象。早前这里与模块/概念归为同一个 no-op 分支, 后果是类型与变量
                // 两部分全部丢失: 引用 `punned.i` 报 `undeclared identifier: punned`,
                // 整个 TU 退回 legacy 文本降级。这里按标准语义拆成「合成一个具名
                // 类 + 声明该类变量」两条普通声明, 复用全部现有布局/发射机制。
                let class_name = format!("__dcc_anon_aggr_{}", name);
                let class = crate::cpp::parser::ClassDecl {
                    name: class_name.clone(),
                    align: Vec::new(),
                    // parser 对 struct/union 都置 is_struct, 由 is_union 区分
                    // 联合语义 (与 `parse_aggr_decl_impl` 同一约定)。
                    is_struct: true,
                    is_union: *is_union,
                    bases: Vec::new(),
                    members: members.clone(),
                    member_access: Vec::new(),
                };
                self.build_decl(&CppDecl::Class(class))?;
                self.build_decl(&CppDecl::GlobalVar {
                    ty: crate::cpp::mangle::MangleType::Class(class_name),
                    name: name.clone(),
                    init: None,
                    is_static: false,
                    is_volatile: false,
                    is_const: false,
                })
            },
            CppDecl::Concept { .. }
            | CppDecl::Module { .. }
            | CppDecl::Import { .. }
            | CppDecl::PrivateFragment
            | CppDecl::Using { .. }
            | CppDecl::UsingEnum { .. }
            | CppDecl::InheritingCtor { .. }
            | CppDecl::Empty => {
                // no-op: 模块/概念/继承构造/using 声明等在 native 路径不产生实体
                Ok(())
            },
            CppDecl::Opaque(text) => {
                // 无法解析的声明不能静默进入 HIR, 必须报错让上层降级
                Err(format!("unsupported opaque declaration: {}", text))
            },
            CppDecl::Typedef { target, name } => {
                // parser 把 `struct X;` / `class X;` 前置声明编码为
                // Typedef { target: Class(X), name: X } (legacy 路径不输出),
                // 但 native 路径需要 X 作为类符号存在: 这里注册为前向声明类.
                if let MangleType::Class(tname) = target {
                    if tname == name && self.lookup_unqualified(name).is_empty() {
                        let (_class_id, _class_scope) =
                            self.register_class(name.clone(), Access::Public, &[]);
                        // register_class push 了 class scope, 前向声明无成员需 pop
                        self.pop_scope();
                        return Ok(());
                    }
                }
                // typedef/using 别名: 注册 TypeAlias 符号, 方便 convert_type 展开。
                // D99: 前向登记遍可能已登记同名别名, 命中则更新其 ty (第二遍转换
                // 更完整), 不重复 push 符号, 保持每别名一枚。
                let target_ty = self.convert_type(target)?;
                match self.existing_type_alias_in_scope(name) {
                    Some(sym) => {
                        if let Some(s) = self.get_symbol_mut(sym) {
                            s.ty = target_ty;
                        }
                    },
                    None => {
                        self.add_symbol(
                            name.clone(),
                            CxxSymbolKind::TypeAlias,
                            target_ty,
                            Access::Public,
                        );
                    },
                }
                Ok(())
            },
            CppDecl::Enum {
                name,
                scoped: _,
                underlying,
                variants,
            } => {
                // 顶层 enum: 登记枚举常量 (含编译期值) + 枚举类型名
                self.register_enum(name, underlying, variants, Access::Public)
            },
            // M54: `static_assert` 是纯编译期断言: 不产生符号、不占存储, 只需
            // 给出**真假**. parser 已用带 constexpr 函数调用折叠的求值器把条件折成
            // `IntLit` (`static_assert(square(12) == 144)`); 这里再用自己的常量
            // 上下文兜一次 (`static_assert(1 == sizeof(long))` 之类纯字面量比较)。
            // 可证为假 => 硬错误; 求不出 => 警告跳过, 既不静默判通过也不误判失败。
            CppDecl::StaticAssert { condition, message } => {
                self.check_static_assert(condition, message)
            },
            // 类外成员定义 (`int V::fv() { ... }` / `V::V() { ... }` /
            // `~V() { ... }`)。真实 C++ 代码绝大多数方法体都写在类外,
            // 拒绝它们等于原生后端只能编译内联定义的类。
            CppDecl::MemberFn {
                class,
                ret,
                name,
                params,
                body,
                is_const,
                is_static,
                is_inline,
                ..
            } => self.build_out_of_line_member_fn(
                class,
                name,
                ret,
                params,
                body,
                MemberFnQuals {
                    is_const: *is_const,
                    is_static: *is_static,
                    is_inline: *is_inline,
                },
            ),
            CppDecl::Ctor {
                class,
                params,
                inits,
                body,
                is_inline,
                ..
            } => self.build_out_of_line_ctor(class, params, inits, body, *is_inline),
            CppDecl::Dtor {
                class,
                body,
                is_inline,
                ..
            } => self.build_out_of_line_dtor(class, body, *is_inline),
            CppDecl::MemberVar { .. } => {
                Err("top-level member variable declaration not supported".into())
            },
            _ => Err(format!(
                "unsupported top-level declaration: {:?}",
                std::mem::discriminant(decl)
            )),
        }
    }

    /// G22: 成员声明的访问级别 (parser 类体循环记录的 `member_access` 转换).
    fn member_access_of(
        &self,
        class_decl: &crate::cpp::parser::ClassDecl,
        member: &CppDecl,
    ) -> Access {
        Self::access_from_parser(crate::cpp::parser::member_decl_access(class_decl, member))
    }

    /// 把一条成员函数声明克隆成「只有原型、没有函数体」的同形声明。
    ///
    /// 预声明遍用它把符号登记进类作用域 (`ClassInfo` 方法表 / 虚槽同一套记账),
    /// 而所有依赖函数体的动作 (体构建、析构入口 vptr 预置、C2/D2 变体发射) 都被
    /// 下游的 `body.is_decl` 早退跳过, 原样留给正式遍。
    ///
    /// 纯原型 (`int f();`) 同样要过这一遍: 类里**只声明不定义**的成员函数若排在
    /// 某个函数体之后, 该体一样查不到它 (实测 `second_virtual()` 的体里调
    /// 排在它后面的 `virtual int later_virtual();` 声明 →
    /// `undeclared identifier: later_virtual`)。不是成员函数时返回 `None`。
    fn decl_only_member(member: &CppDecl) -> Option<CppDecl> {
        let mut decl = member.clone();
        match &mut decl {
            CppDecl::MemberFn { body, .. }
            | CppDecl::Ctor { body, .. }
            | CppDecl::Dtor { body, .. }
            | CppDecl::OperatorFn { body, .. } => {
                *body = CppBody {
                    stmts: Vec::new(),
                    is_decl: true,
                };
            },
            _ => return None,
        }
        Some(decl)
    }

    /// 递归收集一个成员类型里**以任意深度出现**的类型名（剥掉 elaborated tag
    /// 关键字）。与 D20 第 0 遍那份只看**顶层** `MangleType::Class` 的收集不同,
    /// 本函数下钻指针/引用/数组/模板实参, 因为它的消费者（嵌套 enum 前置登记）
    /// 不要求完整类型: `ut *p;` / `vec<ut> v;` 里的 `ut` 只需要**名字身份**。
    fn collect_type_names_shallow_first(ty: &MangleType, out: &mut Vec<String>) {
        let mut push = |n: &str| {
            let bare = elaborated_tag_name(n).unwrap_or(n).to_string();
            if !out.contains(&bare) {
                out.push(bare);
            }
        };
        match ty {
            MangleType::Class(n) => push(n),
            MangleType::Pointer { to: inner, .. } | MangleType::Reference { to: inner, .. } => {
                Self::collect_type_names_shallow_first(inner, out)
            },
            // D197: `ArrayDyn` 的**边界**不参与本收集 —— 消费者要的是「这个成员的类型
            // 里出现过的类型名」(嵌套 enum 前置登记, 只要名字身份)。边界是**值**表达式
            // (`ArrayBound::Deferred`), 它引用的类由 `Sema::convert_type` 的折叠路径
            // 按符号表查 (查不到 = 硬诊断), 不需要这里前置登记; 少一条登记只会让
            // 使用点如实报错, 不会给出错的值, 故维持只下钻元素类型。
            MangleType::Array(inner, _) | MangleType::ArrayDyn(inner, _) => {
                Self::collect_type_names_shallow_first(inner, out)
            },
            MangleType::Complex(inner) => Self::collect_type_names_shallow_first(inner, out),
            MangleType::Template { name, args } => {
                push(name);
                for a in args {
                    Self::collect_type_names_shallow_first(a, out);
                }
            },
            MangleType::TplMember { name, args, tail } => {
                push(name);
                for a in args {
                    Self::collect_type_names_shallow_first(a, out);
                }
                // D212: 链上每一段的实参表里的名字同样是收集对象; 链接名本身
                // (`init_cast` / `type`) 不是类型名, 不进收集表。
                for l in tail {
                    for a in &l.args {
                        Self::collect_type_names_shallow_first(a, out);
                    }
                }
            },
            MangleType::Function { ret, params } => {
                Self::collect_type_names_shallow_first(ret, out);
                for p in params {
                    Self::collect_type_names_shallow_first(p, out);
                }
            },
            MangleType::VariadicPack(items) => {
                for i in items {
                    Self::collect_type_names_shallow_first(i, out);
                }
            },
            MangleType::NtExpr(_, operands) => {
                for o in operands {
                    Self::collect_type_names_shallow_first(o, out);
                }
            },
            // 其余变体（内建类型 / Auto / NonType / TemplateParam / Ellipsis …）
            // 不含可引用的类或枚举名。
            _ => {},
        }
    }

    /// D234: 一个非静态数据成员的**按值存储**要求哪些嵌套类先完整。
    ///
    /// 指针/引用的所指不必完整 ([basic.types]/4), 但数组元素就是存储本身
    /// ([dcl.array]/2: 数组类型只有元素类型完整时才完整), 所以要**穿过数组层**继续
    /// 找。第 0 遍 (`byval_refd`) 过去只看顶层 `Class(n)`, 于是
    /// ```cpp
    /// struct outer { struct nested { int a; } size[4]; };
    /// ```
    /// (GCC `gcc/optabs-tree.h` 的 `stringop_algs::size`) 的 `nested` 没被前置构建,
    /// 第 1 遍 `require_complete_type` 报 `invalid use of incomplete type 'nested'`。
    fn collect_byval_class_names(ty: &MangleType, out: &mut Vec<String>) {
        match ty {
            MangleType::Class(n) => {
                out.push(elaborated_tag_name(n).unwrap_or(n.as_str()).to_string())
            },
            MangleType::Array(t, _) | MangleType::ArrayDyn(t, _) => {
                Self::collect_byval_class_names(t, out)
            },
            _ => {},
        }
    }

    /// 按 **complete-class context** 处理一个类体的全部成员。
    ///
    /// C++ 语义要求类体的所有成员对整个类体可见: [class.mem]/6 把成员函数体、
    /// 默认成员初值等列为完整上下文, [basic.lookup.unqual]/1 + [class.member.lookup]
    /// 让成员函数体里的非限定名在**整个类及其基类**中查找 (等价于隐式 `this->name`)。
    /// 因此「先用后声明」合法。早先实现按声明顺序「登记一个成员就立刻构建它的体」,
    /// 先声明的函数体看不到后声明的成员:
    ///   * `void use_later() { release(); }` → `undeclared identifier: release`;
    ///   * `other.release()` → `member 'release' not found`
    ///     (GCC libcpp `include/label-text.h:46` 的移动构造正是第二种形状)。
    ///
    /// 三遍分工:
    /// 1. 数据成员全部先登记 (函数体与构造初值要能引用后声明的字段);
    /// 2. 成员函数**只登记声明** —— 符号进类作用域、进 `ClassInfo` 方法表、按需
    ///    分配虚槽, 不构建体;
    /// 3. 正式遍构建体并处理其余成员, 函数成员复用第 2 遍登记好的符号
    ///    (各分支里的 `find_class_member_symbol` + `FnSym::*_existing`)。
    ///
    /// 第 2 遍是 **best-effort**: 任何失败都忽略 (例如返回类型是类体后面才出现的
    /// 嵌套类), 此时正式遍按原路径自己登记符号, 行为与修改前一致。
    fn build_class_members(
        &mut self,
        class_decl: &ClassDecl,
        class_id: ClassId,
    ) -> Result<(), String> {
        // 成员表按值取出: 登记代码要 `&mut self`, 不能同时借用 self 里的东西。
        let members: Vec<CppDecl> = class_decl.members.clone();
        // 0. D20: 仅把「被本类某个非静态数据成员**按值引用**的具 tag 嵌套类」提前
        //    构建, 使其在第 1 遍 `require_complete_type` 前就标记完整 (C++ 声明序
        //    `union Tag { ... } val;` 先定义 `Tag` 再声明成员 `val`)。未被按值引用的
        //    嵌套类仍留在第 3 遍构建, 以保持其**方法体在外层字段注册之后**编译的
        //    complete-class context (否则 `access_legitimate_privates` 里嵌套方法
        //    `return o.opiv_;` 会因外层字段 `opiv_` 尚未登记而报 `member not found`)。
        let mut byval_refd: Vec<String> = Vec::new();
        for member in &members {
            if let CppDecl::MemberVar { ty, is_static, .. } = member {
                if *is_static {
                    continue;
                }
                Self::collect_byval_class_names(ty, &mut byval_refd);
            }
        }
        // 0b. D31: **嵌套 enum 的类型身份前置登记**。上面第 0 遍只为被按值直接
        //     引用的嵌套**类**开前置, 而 `CppDecl::Enum` 的 `register_enum` 原本排在
        //     第 3 遍 —— 于是类内 `enum ut {..}; ut m;` 在第 1 遍 convert_type 时
        //     查不到 `ut`, 报 `unknown class type: ut`（libcpp `macro.cc` 的
        //     `class vaopt_state { enum update_type {..}; update_type m_update; }`）。
        //     enum 没有类体/方法体, 提前登记不触碰 complete-class context, 因此
        //     不需要 Class 那套「被按值引用」窄判据: 只要本类任何非静态数据成员的
        //     类型里**以任意深度**出现这个枚举名就登记（覆盖 `ut m;` 与 `ut *p;`）。
        let mut enum_refd: Vec<String> = Vec::new();
        for member in &members {
            if let CppDecl::MemberVar { ty, is_static, .. } = member {
                if *is_static {
                    continue;
                }
                Self::collect_type_names_shallow_first(ty, &mut enum_refd);
            }
        }
        let mut hoisted: Vec<String> = Vec::new();
        let mut hoisted_enums: Vec<String> = Vec::new();
        for member in &members {
            if let CppDecl::Class(inner) = member {
                if byval_refd.iter().any(|r| *r == inner.name) && !hoisted.contains(&inner.name) {
                    let acc = self.member_access_of(class_decl, member);
                    self.build_class_member(member, class_id, acc)?;
                    hoisted.push(inner.name.clone());
                }
            }
            if let CppDecl::Enum { name, .. } = member {
                if !name.is_empty() && enum_refd.contains(name) && !hoisted_enums.contains(name) {
                    let acc = self.member_access_of(class_decl, member);
                    self.build_class_member(member, class_id, acc)?;
                    hoisted_enums.push(name.clone());
                }
            }
        }
        // 0c. D112: **成员 typedef 的引用前置登记**。上面第 1 遍用 `convert_type` 解析
        //     数据成员类型, 而成员 typedef (`using iterator = T*;` / `using value_type = T;`)
        //     原本要到第 3 遍才登记成 `TypeAlias` 符号 —— 于是 `iterator m_base;` 在第 1 遍
        //     查不到 `iterator`, 报 `unknown class type: iterator` (GCC `vec.h:2424`
        //     `array_slice<T>::iterator m_base;`, 及一切「用本类成员别名声明非静态数据成员」
        //     形状)。成员 typedef 没有函数体/初值, 提前登记不触碰 complete-class context,
        //     因此沿用第 0/0b 遍的窄判据: 只要本类某个非静态数据成员的类型里以任意深度
        //     出现该别名名就登记; 别名链 (`using b = a; b m;`) 里被登记别名的目标又引用
        //     本类另一成员别名时, 按声明序迭代到不动点。登记为 best-effort (`is_ok` 才收):
        //     目标此刻解析不出 (如依赖第 3 遍才完整的嵌套类) 就跳过, 仍由第 3 遍原路登记,
        //     与修改前行为一致 (`existing_type_alias_in_scope` 命中只更新、不重复 push)。
        let mut td_needed: Vec<String> = Vec::new();
        for member in &members {
            if let CppDecl::MemberVar { ty, is_static, .. } = member {
                if *is_static {
                    continue;
                }
                Self::collect_type_names_shallow_first(ty, &mut td_needed);
            }
        }
        let mut hoisted_tds: Vec<String> = Vec::new();
        loop {
            let before = hoisted_tds.len();
            for member in &members {
                let CppDecl::Typedef { target, name } = member else {
                    continue;
                };
                if hoisted_tds.contains(name) || !td_needed.contains(name) {
                    continue;
                }
                // 前置声明占位 (`struct X;` 编码为 `Typedef{target:Class(X), name:X}`) 留给
                // 第 3 遍按类符号处理, 不在本遍当别名登记。
                if let MangleType::Class(tn) = target {
                    if elaborated_tag_name(tn).unwrap_or(tn.as_str()) == name.as_str() {
                        continue;
                    }
                }
                let acc = self.member_access_of(class_decl, member);
                if self.build_class_member(member, class_id, acc).is_ok() {
                    hoisted_tds.push(name.clone());
                    // 目标里若又引用本类另一成员别名, 并入 needed 以覆盖别名链。
                    Self::collect_type_names_shallow_first(target, &mut td_needed);
                }
            }
            if hoisted_tds.len() == before {
                break;
            }
        }
        // 1. 数据成员先全部登记 (仍按声明顺序 → 字段布局不变)。
        //    D20: 匿名聚合体成员 (`struct {..} out;`) 也归本遍——它本质就是一个
        //    数据成员, 按声明序登记才能保持 `out` 在其声明位置的字段布局。
        for member in &members {
            if matches!(member, CppDecl::MemberVar { .. } | CppDecl::AnonAggr { .. }) {
                let acc = self.member_access_of(class_decl, member);
                self.build_class_member(member, class_id, acc)?;
            }
        }
        // 2. 成员函数预声明 (只登记, 不建体)。
        for member in &members {
            let Some(decl_only) = Self::decl_only_member(member) else {
                continue;
            };
            let acc = self.member_access_of(class_decl, member);
            let _ = self.build_class_member(&decl_only, class_id, acc);
        }
        // 3. 正式遍: 构建函数体 + 其余成员 (含未被第 0 遍提前构建的嵌套类定义)。
        //    D74: 合成模板实例类 (名以 `__dcc_template_` 起) 的成员函数体需其
        //    实参类型完整, 而实参嵌套类型要等包围类处理才完整 (包围类排在实例
        //    之后) → 本遍开延迟模式: 各函数样成员臂只登记符号、把带体的成员
        //    收进 `deferred_instance_members`, 体延到 `build_hir_from_decls` 末尾
        //    drain。非实例类不受影响 (`defer_pending_bodies` 保持 false)。
        let synth_instance = class_decl.name.starts_with("__dcc_template_");
        let prev_defer = self.defer_pending_bodies;
        if synth_instance {
            self.defer_pending_bodies = true;
        }
        for member in &members {
            if matches!(member, CppDecl::MemberVar { .. } | CppDecl::AnonAggr { .. }) {
                continue;
            }
            if let CppDecl::Class(inner) = member {
                if hoisted.iter().any(|h| *h == inner.name) {
                    continue;
                }
            }
            // 已在第 0b 遍登记过的嵌套 enum 不得重复走: register_enum 会为每个
            // 枚举器 add_symbol, 跑两遍会落下两条同名 EnumConstant 符号。
            if let CppDecl::Enum { name, .. } = member {
                if hoisted_enums.contains(name) {
                    continue;
                }
            }
            let acc = self.member_access_of(class_decl, member);
            self.build_class_member(member, class_id, acc)?;
        }
        self.defer_pending_bodies = prev_defer;
        Ok(())
    }

    fn build_class_member(
        &mut self,
        member: &CppDecl,
        class_id: ClassId,
        access: Access,
    ) -> Result<(), String> {
        let _ = class_id;
        match member {
            CppDecl::OperatorFn {
                class: _,
                op,
                params,
                body,
                ret,
                is_unary: _,
                is_static: _,
                is_inline,
                is_const,
            } => {
                // 类内运算符重载: 以 Method 注册, 符号名 operator<encode>
                let ret_ty = self.convert_type(ret)?;
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    let ct = self.convert_type(pty)?;
                    param_tys.push((pname.clone(), ct));
                }
                let owner = self.current_class.unwrap().as_symbol();
                let class_id = self.current_class.unwrap();
                let sym_name = format!("operator{}", op.encode_name());
                // complete-class context: 预声明遍已登记本运算符的符号, 必须复用
                // (同一实体两条符号会让布局层把它登记成两条 vtable 槽)。
                // D293 [over.load]/1: 复用判据必须含 `this` 的 cv —— const 版与非
                // const 版是两枚不同的方法, 按旧判据 (写死 false) 找第二枚时会命中
                // 第一枚并把它的 cv 一起覆盖掉。
                let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
                let existing = self.find_class_member_symbol(
                    class_id,
                    &sym_name,
                    CxxSymbolKind::Method,
                    &plain,
                    *is_const,
                );
                // D74: 合成实例的运算符体延后构建 (符号已在预声明遍登记, 复用不重复
                // 登记; 运算符线外路径不复用 existing, 故不剥其体以免重复登记)。
                if self.defer_pending_bodies && !body.is_decl {
                    if let Some(sym) = existing {
                        self.deferred_member_syms.insert(sym);
                        self.deferred_instance_members
                            .push((class_id, sym, member.clone(), access));
                        return Ok(());
                    }
                }
                // D-LINKAGE: 类体内成员运算符的 `is_inline` 已由 parser 按
                // 「显式 inline ⊔ 类体内有定义」算好 (inject_class_name)。
                // D293: 第三参是 `this` 的 const 位 (进 `CxxType::Function::is_const`,
                // 调用点按它筛候选) —— 写死 false 就是把 const 版运算符与非 const 版
                // 塌成同一枚 (`/tmp/d293/d3.cpp` 的静默错值)。
                let props = FnSym::method(access, owner, *is_const, false)
                    .with_linkage(CxxLinkage::from_decl(false, *is_inline));
                let method_sym = self.build_function(
                    &sym_name,
                    ret_ty,
                    &param_tys,
                    body,
                    match existing {
                        Some(sym) => props.on_existing(sym),
                        None => props,
                    },
                )?;
                if existing.is_none() {
                    if let Some(info) = self.get_class_info_mut(class_id) {
                        info.methods.push(method_sym);
                    }
                }
                Ok(())
            },
            CppDecl::MemberVar {
                ty,
                name,
                is_const,
                is_static,
                init,
                bit_width,
                align,
                ..
            } => {
                // D176-A/C: 类内 `static constexpr auto value = ...;` 的成员类型按
                // [dcl.type.auto.deduct] 从初值反推 ([class.static.data]/3 是唯一允许
                // 类内带初值的成员形态; 非静态成员写 `auto` 本身 ill-formed ⇒ 干净拒绝)。
                let field_ty = match ty {
                    MangleType::Auto | MangleType::DecltypeAuto => {
                        if !*is_static {
                            return Err(
                                "only static data members may have a deduced (auto) type"
                                    .to_string(),
                            );
                        }
                        let e = init.as_ref().ok_or_else(|| {
                            "auto member must have an initializer".to_string()
                        })?;
                        let id = self.build_expr(e)?;
                        let u = self.hir.exprs[id.0].ty.clone();
                        match ty {
                            MangleType::Auto => Self::deduced_decay(&u),
                            _ => u,
                        }
                    },
                    _ => self.convert_type(ty)?,
                };
                // 非静态数据成员占据对象存储, 要求完整类型 (指针/引用字段
                // 天然放行); 静态成员是另一 TU 的定义, 允许不完整。
                //
                // D199 的口径: 这条硬错只带类型名, 而合成实例里「字段类型名」与
                // 「嵌套类成员名」**应当**是同一个平名 (`__dcc_template_<…>_entry`) ——
                // 两者不一致时 (实例的嵌套类改了名、字段还留着源短名) 只报类型名就
                // 分不出是「改名不足」还是「登记顺序在后」。把所属类 + 字段 + 原始
                // `MangleType` 一起点名, 一处错误就能自证是哪一半没跟上。
                if !*is_static {
                    if let Err(e) = self.require_complete_type(&field_ty) {
                        let owner = self
                            .get_symbol(class_id.as_symbol())
                            .map(|s| s.name.clone())
                            .unwrap_or_default();
                        return Err(format!(
                            "{e} (字段 '{}' of {} 的声明类型 {:?})",
                            name, owner, ty
                        ));
                    }
                }
                let field_sym =
                    self.add_symbol(name.clone(), CxxSymbolKind::Field, field_ty, access);
                let owner = self.current_class.unwrap().as_symbol();
                self.set_owner(field_sym, owner);
                self.mark_object_const(field_sym, *is_const);
                // D199: 静态性是**布局输入** ([class.mem]/7: 子对象只含非静态数据
                // 成员), 不登记这一位, 布局层就会把 `static const bool` 排成一个字段。
                // 与静态成员函数共用 `CxxSymbol::is_static` (同一条事实的同一处承载)。
                if *is_static {
                    if let Some(s) = self.get_symbol_mut(field_sym) {
                        s.is_static = true;
                    }
                }
                // [class.bit]/3: 位宽必须是整型常量表达式。折不出来就**硬错**:
                // 退化成「没有位宽」会把这个成员按整个容器排版, 退化成 0 位会把它
                // 当成刷新单元 —— 两种都把一个已知的错误位置伪装成排好版的布局,
                // 而位域错位的后果是读邻居的位且每一步都说 OK。
                if let Some(w) = bit_width {
                    match w {
                        crate::cpp::parser::BitWidth::Const(bits) => {
                            self.bitfield_widths.insert(
                                field_sym,
                                crate::cpp::abi_layout::BitFieldMeta {
                                    width: *bits,
                                    named: !crate::cpp::parser::is_anon_bitpad_name(name),
                                },
                            );
                        },
                        crate::cpp::parser::BitWidth::NonConstant(text) => {
                            return Err(format!(
                                "bit-field '{}' width is not an integer constant expression: `{}`",
                                name, text
                            ));
                        },
                    }
                }
                // D256 [dcl.attr.alignment]/3: 把 `alignas` 的要求按字段存进表, 由布局层
                // 与类型自然对齐取 max。类型实参在这里换算成 `CxxType` —— 走到语义层的
                // 只会是**实例化后**的类体 (`alignas (T)` 早被代入成具体类型), 换算不动
                // 就是真错, 不能默默退回自然对齐 (那是静默错布局)。
                if !align.is_empty() {
                    let mut reqs = Vec::with_capacity(align.len());
                    for a in align {
                        match a {
                            crate::cpp::parser::AlignSpec::Bytes(n) => {
                                reqs.push(crate::cpp::abi_layout::AlignReq::Bytes(*n));
                            },
                            crate::cpp::parser::AlignSpec::Type(mt) => {
                                match self.convert_type(mt) {
                                    Ok(t) => reqs.push(crate::cpp::abi_layout::AlignReq::Type(t)),
                                    Err(e) => {
                                        // [temp.dep.constexpr]: 形参名在对**主模板**定义做语义
                                        // 时折不出类型 (`alignas (T)` 的 `T`), 这是合法的依赖
                                        // 形态 —— 要求由代入实参后的**实例类**承载 (实测对拍:
                                        // `box<double>` 的 `f` 偏移 8、`box<char>` 偏移 4, 与
                                        // g++ 逐字节相同)。只有「名字既不是模板形参、又不是类型」
                                        // 才是真错, 不许蒙过去。
                                        let class_name = self
                                            .current_class
                                            .and_then(|c| {
                                                self.get_symbol(c.as_symbol()).map(|s| s.name.clone())
                                            })
                                            .unwrap_or_default();
                                        let dependent = matches!(
                                            mt,
                                            MangleType::Class(n)
                                                if self.current_template_params.iter().any(|p| p == n)
                                                    || self.templates.templates.iter().any(|t| {
                                                        t.name == class_name
                                                            && t.param_names.iter().any(|p| p == n)
                                                    })
                                        );
                                        if !dependent {
                                            if std::env::var("DCC_ALIGNAS_DEBUG").is_ok() {
                                                eprintln!(
                                                    "[alignas] member={} mt={:?} params={:?}",
                                                    name, mt, self.current_template_params
                                                );
                                            }
                                            return Err(format!(
                                                "alignas argument of member '{name}' is not a complete type: {e}"
                                            ));
                                        }
                                    },
                                }
                            },
                        }
                    }
                    self.declared_aligns.insert(field_sym, reqs);
                }
                // [class.static.data]: 类内带初值的 `static const` / `constexpr` 成员是
                // **编译期常量** (不占子对象存储)。traits 的 `value` 就写在这里
                // (`integral_constant<T, v>` 的 `static const T value = v;`), 不登记这张表
                // 则 `Cls::value` 与成员体里裸写 `value` 只能报 "identifier is not a value"。
                // 初值可以引用同类先前声明的常量, 所以求值环境取整个类作用域的常量表;
                // 求不出值就什么都不登记 (不猜)。
                //
                // D196: 初值同样可以引用**别的一个类**的编译期常量 ——
                // `static const bool is_sign_extended =
                //     wi::int_traits<generic_wide_int<storage>>::is_sign_extended;`
                // (GCC `gcc/wide-int.h:835-838`)。这类限定常量访问的取值权威在符号表里,
                // 而 [`cpp_const_eval::eval_cpp_const`] 手上只有名字→整数的环境表,
                // 所以走 [`Self::fold_int_const_qual`]: 先把够得着的限定常量折成字面量
                // 叶子, 再让同一个求值器做算术。依赖类此刻还没登记时 (惰性实例化
                // [temp.inst]/2) 进 `pending_static_const_folds`, 由末尾的有界重折收敛。
                if *is_static {
                    if let Some(expr) = init {
                        let class_scope = self.get_symbol(owner).map(|s| s.scope);
                        if let Some(class_scope) = class_scope {
                            let env = self.class_scope_const_env(class_scope);
                            let (v, missing_dep) = self.fold_int_const_qual(expr, &env);
                            if std::env::var("DCC_D196_DEBUG").is_ok() {
                                eprintln!(
                                    "[d196] class={} field={} init={:?} => {:?} missing={}",
                                    self.get_symbol(owner).map(|s| s.name.clone()).unwrap_or_default(),
                                    name,
                                    expr,
                                    v,
                                    missing_dep
                                );
                            }
                            if let Some(v) = v {
                                self.static_const_values.insert(field_sym, v);
                            } else if missing_dep {
                                self.pending_static_const_folds.push(PendingStaticConst {
                                    field_sym,
                                    class_sym: owner,
                                    init: expr.clone(),
                                });
                            }
                        }
                    }
                }
                Ok(())
            },
            CppDecl::MemberFn {
                ret,
                name,
                params,
                body,
                is_const,
                is_virtual,
                is_override,
                is_static,
                is_inline,
                ..
            } => {
                // D176-C: 类内 `auto mf() { ... }` / `decltype(auto) mf() {...}` 与
                // 顶层 FreeFn 同法按 [dcl.spec.auto] 从函数体反推返回类型
                // (`MemberFn` 无 trailing 位, 与 D171 的覆盖面一致)。
                let deduce = Self::deduced_ret_mode(ret);
                let ret_ty = if deduce.is_some() {
                    CxxType::Void
                } else {
                    self.convert_type(ret)?
                };
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    let ct = self.convert_type(pty)?;
                    param_tys.push((pname.clone(), ct));
                }
                let owner = self.current_class.unwrap().as_symbol();
                let class_id = self.current_class.unwrap();
                // complete-class context: 预声明遍已登记本方法的符号, 必须复用
                // (同一实体两条符号会让布局层把它登记成两条 vtable 槽)。
                let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
                let existing = self.find_class_member_symbol(
                    class_id,
                    name,
                    CxxSymbolKind::Method,
                    &plain,
                    *is_const,
                );
                // D74: 合成实例的成员函数体延后构建 (见 `deferred_instance_members`)。
                if self.defer_pending_bodies && !body.is_decl {
                    if let Some(sym) = existing {
                        self.deferred_member_syms.insert(sym);
                        self.deferred_instance_members
                            .push((class_id, sym, member.clone(), access));
                        return Ok(());
                    }
                }
                // D-LINKAGE: 类体内声明/定义的成员函数, `is_inline` 同样由 parser
                // 给出 (隐式 inline 规则见 `inject_class_name`)。
                let props = FnSym::method(access, owner, *is_const, *is_static)
                    .with_linkage(CxxLinkage::from_decl(false, *is_inline));
                // D176-C: 标记紧贴调用放下 (build_function 入口即消费)。
                self.deduce_ret = deduce;
                let method_sym = self.build_function(
                    name,
                    ret_ty,
                    &param_tys,
                    body,
                    match existing {
                        Some(sym) => props.on_existing(sym),
                        None => props,
                    },
                )?;

                // 添加到类的方法列表 (预声明遍已登记过则不重复 push)
                if existing.is_none() {
                    if let Some(info) = self.get_class_info_mut(class_id) {
                        info.methods.push(method_sym);
                    }
                }

                // 虚函数处理
                let method_ty = self
                    .get_symbol(method_sym)
                    .map(|s| s.ty.clone())
                    .unwrap_or(CxxType::Void);

                // 查找基类中是否有同名同签名的虚函数
                let base_override = self.find_overridden_base_method(class_id, name, &method_ty);

                let is_virtual_method = *is_virtual || *is_override || base_override.is_some();

                if is_virtual_method {
                    // override 检查
                    if *is_override && base_override.is_none() {
                        return Err(format!(
                            "'{}' marked override but does not override a base class virtual method",
                            name
                        ));
                    }

                    // 分配 vtable slot
                    let slot = if let Some((_base_sym, base_slot)) = base_override {
                        // 重写基类虚函数，保持同一 slot
                        base_slot
                    } else {
                        // 新的虚函数，分配新 slot
                        let info = self
                            .get_class_info(class_id)
                            .ok_or("class info not found")?;
                        info.virtual_methods.len()
                    };

                    // 本类 `virtual_methods` 里代表「同一条虚槽」的既有条目识别。
                    //
                    // 早期用 `vm.slot == slot` 作匹配键: 多继承下两条独立基链的
                    // 槽号可以恰好相同 (实测 `Leaf : Mid, Other` 里 `id` 继承
                    // `Mid` 的槽 1、`oid` 继承 `Other` 的槽 1), 于是后登记的
                    // override 会把前一条整条挤掉, `Leaf::id` 从 virtual_methods
                    // 消失 → 布局层认为它不是虚函数 → vtable 里留下 `Mid_id`,
                    // 虚派发绑到基类实现 (dynamic_cast 夹具实测失败点)。
                    // 改为按**被重写的基方法符号** (重写) 或**方法名**
                    // (类内声明 + 类外定义重复登记的同一新虚函数) 定位。
                    let overridden_base = base_override.map(|(s, _)| s);
                    let new_virtual_name = if overridden_base.is_none() {
                        self.get_symbol(method_sym).map(|s| s.name.clone())
                    } else {
                        None
                    };
                    let same_slot = self
                        .get_class_info(class_id)
                        .map(|info| {
                            info.virtual_methods.iter().position(|vm| {
                                if vm.symbol == method_sym {
                                    return true;
                                }
                                match (overridden_base, vm.overrides, &new_virtual_name) {
                                    (Some(base_sym), Some(existing_sym), _) => {
                                        base_sym == existing_sym
                                    },
                                    (None, None, Some(name)) => {
                                        !name.is_empty()
                                            && self
                                                .symbols
                                                .get(vm.symbol.0)
                                                .map(|s| &s.name == name)
                                                .unwrap_or(false)
                                    },
                                    _ => false,
                                }
                            })
                        })
                        .unwrap_or(None);

                    let info = self
                        .get_class_info_mut(class_id)
                        .ok_or("class info not found")?;

                    if let Some(idx) = same_slot {
                        let vm = &mut info.virtual_methods[idx];
                        vm.symbol = method_sym;
                        vm.slot = slot;
                        vm.overrides = overridden_base;
                    } else {
                        info.virtual_methods.push(VirtualMethodInfo {
                            symbol: method_sym,
                            slot,
                            overrides: overridden_base,
                        });
                    }
                }

                Ok(())
            },
            CppDecl::Ctor {
                params,
                body,
                inits,
                is_inline,
                ..
            } => {
                // 构造函数
                let class_id = self.current_class.unwrap();
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    let ct = self.convert_type(pty)?;
                    param_tys.push((pname.clone(), ct));
                }
                let owner = class_id.as_symbol();
                let ctor_name = self
                    .get_symbol(owner)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                // complete-class context: 预声明遍已登记本构造的符号, 必须复用
                // (C1/C2 变体与虚槽记账都以「一个实体一个符号」为前提)。
                let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
                let existing = self.find_class_member_symbol(
                    class_id,
                    &ctor_name,
                    CxxSymbolKind::Constructor,
                    &plain,
                    false,
                );
                // D74: 合成实例的构造函数体延后构建。构造符号已在预声明遍登记并
                // 进 `info.constructors`, 标记进 `deferred_member_syms` 使包围类的
                // `class_needs_construction` 不因体未进表而误判「无需构造」。
                if self.defer_pending_bodies && !body.is_decl {
                    if let Some(sym) = existing {
                        self.deferred_member_syms.insert(sym);
                        self.deferred_instance_members
                            .push((class_id, sym, member.clone(), access));
                        return Ok(());
                    }
                }
                // D175: 类**体内**的构造定义 = [class.member.functions]/1 的隐式
                // inline (parser 的 `inject_class_name` 已把这一位打上), 因此多
                // TU 各带一份时必须 `STB_WEAK`。
                let ctor_sym = self.build_constructor(
                    &ctor_name,
                    &param_tys,
                    inits,
                    body,
                    match existing {
                        Some(sym) => FnSym::ctor_existing(access, owner, sym),
                        None => FnSym::ctor(access, owner),
                    }
                    .with_linkage(CxxLinkage::from_decl(false, *is_inline)),
                    class_id,
                )?;

                // 记录到 ClassInfo 的 constructors 列表 (预声明遍已登记过则跳过)
                if existing.is_none() {
                    if let Some(info) = self.get_class_info_mut(class_id) {
                        info.constructors.push(ctor_sym);
                    }
                }
                Ok(())
            },
            CppDecl::Dtor {
                body,
                is_virtual,
                is_inline,
                is_defaulted,
                ..
            } => {
                let class_id = self.current_class.unwrap();
                let owner = class_id.as_symbol();
                let class_name = self
                    .get_symbol(owner)
                    .map(|s| format!("~{}", s.name))
                    .unwrap_or_else(|| "~dtor".into());

                // 基类虚析构识别: **不能**按名字找 (`~D` 与基类的 `~B` 名字不同,
                // 同一个虚槽却对不上), 沿基类链按符号 kind 找析构函数。
                // 识别不到时本类析构不会进入 virtual_methods → 布局层认为它
                // 不是虚函数 → `_ZTV<D>` 的析构槽留着基类实现 → `delete (B*)d`
                // 不销毁派生部分 (实测 g_dtor 未自加)。
                let base_virtual_dtor = self.find_virtual_base_dtor(class_id);

                let is_virtual_dtor = *is_virtual || base_virtual_dtor.is_some();

                // complete-class context: 预声明遍已登记本析构的符号, 必须复用
                let existing = self.find_class_member_symbol(
                    class_id,
                    &class_name,
                    CxxSymbolKind::Destructor,
                    &[],
                    false,
                );
                // D74: 合成实例的析构函数体延后构建。`info.destructor` 已在预声明
                // 遍无条件置号, 标记进 `deferred_member_syms` 使包围类的
                // `class_needs_destruction` 不因体未进表而静默漏发析构调用。
                if self.defer_pending_bodies && !body.is_decl {
                    if let Some(sym) = existing {
                        self.deferred_member_syms.insert(sym);
                        self.deferred_instance_members
                            .push((class_id, sym, member.clone(), access));
                        return Ok(());
                    }
                }
                // `~X () = default;` 的**定义**由编译器提供 ([dcl.fct.def.default]/1 +
                // [class.dtor]/5): 这里把它兑现成一份空体, 于是「虚析构入口写自己 vptr」
                // 与 D2 变体发射都走与用户析构同一条路, 而成员/基类的销毁由
                // `lower_ir.rs::lower_dtor_epilogue` 按 `dtor_order` 补 —— 不在这里手写。
                // 不兑现的后果不是「表里少一个符号」而是链接期断链: `is_decl` 时
                // `build_function` 只登记符号、不进 HIR 函数表 (见那里的注释: 进了就会与
                // 真正提供实体的 TU 重复定义), 可引用它的两处照发 —— 虚析构的 vtable D1
                // 槽、含需析构成员/基类的销毁调用 —— 实测 `undefined reference to
                // 'VirtualDefaulted_dtor_complete'`
                // (tests/fixtures/cpp_abi_template/type_trait_has_trivial_destructor.cpp)
                // 与 `struct H { WithDtor w; ~H () = default; };`。
                // `body_src_is_decl` 记的是**源码形态** (兑现之前), 供下面 `dtor_written`
                // 判 Defaulted / UserProvided —— 那个判据只看用户写了什么, 与编译器有没有
                // 补体无关, 否则第二遍登记会把 `~C () = default;` 升成 UserProvided,
                // `__has_trivial_destructor` 就答错 (本类内声明与类外定义是同一实体两条登记)。
                let body_src_is_decl = body.is_decl;
                // `member_body_exists` 一位防重复: 类的 complete-class context 会被走多遍,
                // 第一遍已补过体时再补就是同符号两份定义 (实测链接期
                // `multiple definition of 'Defaulted_dtor_complete'`)。
                let defaulted_without_body = *is_defaulted
                    && body_src_is_decl
                    && !existing.is_some_and(|s| self.member_body_exists(s));
                let implicit_body =
                    crate::cpp::parser::CppBody { stmts: Vec::new(), is_decl: false };
                let body = if defaulted_without_body { &implicit_body } else { body };
                // D175: 类体内定义的析构 = 隐式 inline => 模糊链接 (与上面 Ctor 臂
                // 同一条 [class.member.functions]/1)。
                let dtor_sym = self.build_function(
                    &class_name,
                    CxxType::Void,
                    &[],
                    body,
                    match existing {
                        Some(sym) => FnSym::dtor_existing(access, owner, sym),
                        None => FnSym::dtor(access, owner),
                    }
                    .with_linkage(CxxLinkage::from_decl(false, *is_inline)),
                )?;

                // 记录到 ClassInfo
                if let Some(info) = self.get_class_info_mut(class_id) {
                    info.destructor = Some(dtor_sym);
                    // D302 [class.dtor]/4: 只有「第一次声明处 `= default` 且没有体」才是
                    // Defaulted; 给了体、或声明成 `~C ();` 都落进 UserProvided。取 max
                    // 而不是覆盖: 类内声明与类外定义是同一实体的两条登记。
                    let written = if *is_defaulted && body_src_is_decl {
                        WrittenDtor::Defaulted
                    } else {
                        WrittenDtor::UserProvided
                    };
                    info.dtor_written = info.dtor_written.max(written);
                    // D302: 虚性只能写在类内的成员声明上 ([class.virtual]/1 的
                    // 「在类内声明为 virtual」), 类外定义那条不带这一位, 所以这一处就是
                    // 唯一真源。
                    info.dtor_is_virtual |= *is_virtual;
                }

                if is_virtual_dtor {
                    self.register_virtual_dtor_slot(class_id, dtor_sym, base_virtual_dtor);

                    // Itanium 析构语义: 进入 C 的析构函数时, 先把 vptr 置为
                    // **C 自己的** vtable, 这样 C 体内直接/间接的虚调用绑定到 C
                    // (而非最派生类)。各基类的 D2 在**自己**入口处重复此动作,
                    // 因此这里不需要在体末尾预置基类 vptr。
                    if !body.is_decl {
                        let dtor_body_id = self.hir.functions.last().unwrap().body;
                        let this_expr = self.build_expr(&CppExpr::This)?;
                        let set_self_vptr = self.add_stmt(HirStmtKind::SetVTablePtr {
                            class: class_id,
                            place: this_expr,
                            complete: false,
                        });
                        let body_data = &mut self.hir.bodies[dtor_body_id.0];
                        body_data.stmts.insert(0, set_self_vptr);
                    }
                }

                // 发射基子对象析构变体 (D2 / `<class>_dtor_base`):
                // 派生类析构收尾会按 `<base>_dtor_base` 调用基类析构, 若只有
                // D1 (`_dtor_complete`) 则链接期报 undefined。无虚基时 D1/D2
                // 体一致 (各自入口写自己类的 vptr), 故共享同一 body。
                if !body.is_decl {
                    self.emit_dtor_base_variant(class_id, dtor_sym);
                }

                Ok(())
            },
            CppDecl::Using { is_namespace, path } => {
                if *is_namespace {
                    return Err("using namespace not supported in class scope".into());
                }
                // using Base::method;  - 引入基类成员到派生类作用域
                if path.len() < 2 {
                    return Err("using declaration must have qualified name".into());
                }
                let member_name = path.last().unwrap().clone();
                let base_name = path[path.len() - 2].clone();
                // 查找基类
                let current_cls = self
                    .current_class
                    .ok_or_else(|| "using declaration only valid in class scope".to_string())?;
                let info = self
                    .get_class_info(current_cls)
                    .ok_or_else(|| "class info not found".to_string())?;
                // 找到对应的基类
                let mut base_class = None;
                for b in &info.bases {
                    if let Some(bsym) = self.get_symbol(b.class.as_symbol()) {
                        if bsym.name == base_name {
                            base_class = Some(b.class);
                            break;
                        }
                    }
                }
                let base_class = base_class.ok_or_else(|| {
                    format!("base class '{}' not found for using declaration", base_name)
                })?;
                // 在基类中查找成员
                let (base_syms, ambiguous) = self.lookup_in_class(base_class, &member_name);
                if ambiguous {
                    return Err(format!("ambiguous member '{}' in base class", member_name));
                }
                if base_syms.is_empty() {
                    return Err(format!(
                        "no member '{}' found in base class '{}'",
                        member_name, base_name
                    ));
                }
                // 记录到 class info 的 using_decls (带上声明处的访问级别, 见
                // `ClassInfo::using_decls` 注释: 访问检查要走「访问路径」而不是
                // 停在基类原始说明符上)
                let info_mut = self
                    .get_class_info_mut(current_cls)
                    .ok_or_else(|| "class info not found".to_string())?;
                info_mut
                    .using_decls
                    .entry(member_name)
                    .or_default()
                    .extend(base_syms.into_iter().map(|s| (access, s)));
                Ok(())
            },
            CppDecl::AnonAggr {
                is_union,
                members,
                name,
            } => {
                // D21: 匿名聚合体作**类内成员** `struct { ... } out;` / `union {..} u;`
                // ([dcl.type.anon]): 无 tag, 包围它的声明引入一个**唯一类类型**
                // 并以 `name` 命名该对象。与顶层 `build_decl` 的 AnonAggr 同构 (合成
                // 唯一具名类 + 一个该类对象), 但两条子声明都走 class 作用域: 前者
                // 登记嵌套类并标完整, 后者把 `out` 登记为本类字段。早先这里
                // 归入 no-op 分支, `out` 成员从不存在 → `member 'out' not found`。
                let class_name = format!("__dcc_anon_aggr_{}", name);
                let class = crate::cpp::parser::ClassDecl {
                    name: class_name.clone(),
                    align: Vec::new(),
                    // parser 对 struct/union 都置 is_struct, 由 is_union 区分联合语义。
                    is_struct: true,
                    is_union: *is_union,
                    bases: Vec::new(),
                    members: members.clone(),
                    member_access: Vec::new(),
                };
                self.build_class_member(&CppDecl::Class(class), class_id, access)?;
                self.build_class_member(
                    &CppDecl::MemberVar {
                        ty: MangleType::Class(class_name),
                        name: name.clone(),
                        is_mutable: false,
                        is_volatile: false,
                        is_const: false,
                        is_static: false,
                        init: None,
                        bit_width: None,
                        align: Vec::new(),
                    },
                    class_id,
                    access,
                )
            },
            CppDecl::Class(inner) => {
                // 嵌套类: 符号本身的访问级别 = 声明处的 `access` (来自 parser
                // 的 member_access 表; 未记录时按 `struct`/`class` 默认回退),
                // 历史上写死成 is_struct 判定, 使 `class` 里 `public:` 嵌套类
                // 被误当成 private.

                // 解析基类
                let mut base_classes = Vec::new();
                for base_spec in &inner.bases {
                    let base_syms = self.lookup_unqualified(&base_spec.name);
                    let mut base_class_id = None;
                    for &sym in &base_syms {
                        if let Some(s) = self.get_symbol(sym) {
                            if matches!(s.kind, CxxSymbolKind::Class) {
                                base_class_id = Some(ClassId::from(sym));
                                break;
                            }
                        }
                    }
                    if let Some(bc) = base_class_id {
                        base_classes.push(BaseClass {
                            class: bc,
                            access: Self::access_from_parser(base_spec.access),
                            is_virtual: base_spec.is_virtual,
                        });
                    }
                }

                let outer_class = self.current_class;
                let (inner_id, _inner_scope) =
                    self.register_class(inner.name.clone(), access, &base_classes);
                let owner = outer_class.unwrap().as_symbol();
                self.set_owner(inner_id.as_symbol(), owner);

                self.current_class = Some(inner_id);
                // 嵌套类定义同样在成员处理前标记为完整 (complete-class context)。
                while self.class_infos.len() <= inner_id.0 {
                    self.class_infos.push(ClassInfo::default());
                }
                self.class_infos[inner_id.0].is_complete = true;
                // [class.union] 的 `union` 标记必须**在类内定义这一臂也写一次** ——
                // 顶层 `build_decl::Class` 写了 (那里的注释解释了为什么两条分支都要
                // 写), 这里以前漏写, 于是类体内写的 union 全部按 struct 排:
                //   * 具名嵌套 union (`struct T { union U {..}; };`) 的字段不再重叠;
                //   * 匿名 union 成员 `struct s { union { double d; long l; } u; };`
                //     实测 dcc sizeof(s)=24 / g++=16, libcpp `cpp_token`
                //     (`union cpp_token_u {..} val;`) 与 `dummy` 都是这个形状 ——
                //     读 `val.str.len` 会踩到邻居子对象。
                // `register_class` 复用第一遍的占位 ClassInfo, 默认 false, 故必须显式覆盖。
                self.class_infos[inner_id.0].is_union = inner.is_union;
                // 嵌套类体同样是完整上下文: 与顶层类共用一套三遍登记顺序。
                self.build_class_members(inner, inner_id)?;
                self.pop_scope(); // pop 嵌套类作用域
                self.current_class = outer_class;
                Ok(())
            },
            CppDecl::Enum {
                name,
                scoped: _,
                underlying,
                variants,
            } => {
                // 类内 enum: 与顶层 enum 共用同一登记实现
                self.register_enum(name, underlying, variants, access)
            },
            // 类体内的 `friend` 声明。parser 把类体里的一切 friend 都降级成一条
            // `CppDecl::FreeFn` (见 `parser::parse_friend_decl`): 友元函数保留名字与
            // 原型, 而 `friend class X;` 只剩一个**空名**标记 —— 类名被 parser 丢弃,
            // 所以友元类在这里无从登记 (语法层缺口, 不是访问检查的判定问题)。
            CppDecl::FreeFn {
                ret,
                name,
                params,
                body,
                trailing_ret_type,
                is_static,
                is_inline,
                ..
            } => {
                if name.is_empty() {
                    return Ok(());
                }
                // D171: 与顶层 FreeFn 臂同法 —— trailing 优先; 纯 `Auto` /
                // `decltype(auto)` 走 [dcl.spec.auto] 的返回类型推导 (D176-C)。
                let ret_src = trailing_ret_type.as_ref().unwrap_or(ret);
                let deduce = Self::deduced_ret_mode(ret_src);
                let ret_ty = if deduce.is_some() {
                    CxxType::Void
                } else {
                    self.convert_type(ret_src)?
                };
                let mut param_tys = Vec::new();
                for (pname, pty) in params {
                    param_tys.push((pname.clone(), self.convert_type(pty)?));
                }
                let plain: Vec<CxxType> = param_tys.iter().map(|(_, t)| t.clone()).collect();
                // [class.friend]/1: 友元**不是**成员。符号登记在类的外层作用域
                // (命名空间 / 全局), 否则它会作为类成员参与名字查找; 链接名同样由
                // 该作用域推出 (`compute_linkage_name` 沿 current_scope 上溯), 所以
                // `add_symbol` 本身也要在外层作用域里做。
                let class_scope = self.current_scope;
                let outer_scope = self.scopes[class_scope.0].parent.unwrap_or(class_scope);
                // 同一实体只留一个符号: 外层作用域里已有的同名同参自由函数 (先声明
                // 后 friend, 或模板实例重复登记) 直接复用。
                let existing = self
                    .lookup_qualified(outer_scope, name)
                    .into_iter()
                    .find(|&s| {
                        let Some(sym) = self.get_symbol(s) else {
                            return false;
                        };
                        if sym.kind != CxxSymbolKind::Function || sym.name != *name {
                            return false;
                        }
                        matches!(&sym.ty, CxxType::Function { params, .. }
                            if params.len() == plain.len()
                                && params.iter().zip(&plain).all(|(a, b)| a == b))
                    });
                let fn_sym = match existing {
                    Some(sym) => sym,
                    None => {
                        let fn_ty = CxxType::Function {
                            ret: Box::new(ret_ty.clone()),
                            params: plain.clone(),
                            is_const: false,
                            is_volatile: false,
                            ref_qual: None,
                        };
                        self.current_scope = outer_scope;
                        let sym = self.add_symbol(
                            name.clone(),
                            CxxSymbolKind::Function,
                            fn_ty,
                            Access::Public,
                        );
                        self.current_scope = class_scope;
                        sym
                    },
                };
                // 纯声明的友元: 记下符号, 让类外那份定义复用同一个实体
                if body.is_decl {
                    self.pending_friend_defs
                        .entry(name.clone())
                        .or_default()
                        .push(fn_sym);
                }
                // 函数体的词法链仍走**类作用域**: [class.friend]/2 把友元声明的名字算作
                // 类的成员, 因此类内内联定义的友元体能非限定地使用类内的嵌套类型/静态成员。
                // D-LINKAGE: 类体内**定义**的友元函数隐式 inline ([class.friend]/2
                // 把它算作成员说明符里的定义), 该位由 parser 现场给出; 友元不可能是
                // 内部链接 (它不是 namespace 作用域的 static), 故 is_static 不参与。
                // D176-C: 标记紧贴调用放下 (build_function 入口即消费)。
                self.deduce_ret = deduce;
                self.build_function(
                    name,
                    ret_ty,
                    &param_tys,
                    body,
                    FnSym::free_fn_existing(Access::Public, fn_sym)
                        .with_linkage(CxxLinkage::from_decl(*is_static, *is_inline)),
                )?;
                if let Some(info) = self.get_class_info_mut(class_id) {
                    if !info.friend_fns.contains(&fn_sym) {
                        info.friend_fns.push(fn_sym);
                    }
                }
                Ok(())
            },
            CppDecl::Typedef { target, name } => {
                // 类内嵌套 typedef (含模板实例里的 `typedef T type;`):
                // 登记到**类作用域**的 TypeAlias, 使 `W::type` /
                // `iterator_traits<int*>::value_type` 这类嵌套类型名可被解析
                // (历史实现直接丢弃, 导致所有依赖嵌套 typedef 的 stdlib _traits_
                // 头与用户代码都退化)。
                // 依赖类型此刻可能解析不了, 保持宽松跳过, 不变成硬错误。
                //
                // D233 [dcl.typedef]/1: 「自指前向声明」`typedef struct X X;` 之所以
                // 什么也不声明, 判据是**作用域同一性** —— 目标名在本类作用域里就是
                // 本类自己 (injected-class-name)。旧判据只比拼写 (「目标不带 `::` 且
                // 与别名同名」), 于是把
                // ```cpp
                // class scalar_mode {
                //   typedef mode_traits<scalar_mode>::from_int from_int;
                // };
                // ```
                // (GCC `gcc/machmode.h:486`) 一并误杀: 实例展开器把那条限定类型 id
                // 链解成嵌套 enum 的键 `Class("from_int")` (D212/D232 的登记约定),
                // 于是「目标 == 别名」在拼写上成立 —— 可它住在
                // `mode_traits<scalar_mode>` 的作用域里, 是货真价实的成员别名。
                // 丢掉它, 引用点 `scalar_mode::from_int (v)` 的函数式转换就在类作用域
                // 里找不到成员 (实测 generator 19/26 TU 的首错)。
                let owner_name = self
                    .get_symbol(class_id.as_symbol())
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let self_forward_decl = matches!(target,
                    MangleType::Class(t)
                        if !t.contains("::")
                            && t == name
                            && elaborated_tag_name(t).unwrap_or(t.as_str())
                                == owner_name.as_str());
                if !self_forward_decl {
                    if let Ok(ty) = self.convert_type(target) {
                        self.add_symbol(name.clone(), CxxSymbolKind::TypeAlias, ty, access);
                    } else if let MangleType::Class(t) = target {
                        // 依赖嵌套名 (`typename Iter::value_type` -> `MyIt::value_type`) 在
                        // 定义点还未登记时, 先把**限定名本身**存成 Dependent 别名,
                        // 等引用点 (全部类成员已登记完) 再链式解析。不这样做则
                        // 实例类体的 typedef 会默默丢失, `X<Dep>::value_type` 永远解不出。
                        if t.contains("::") {
                            self.add_symbol(
                                name.clone(),
                                CxxSymbolKind::TypeAlias,
                                CxxType::Dependent(t.clone()),
                                access,
                            );
                        }
                    }
                }
                Ok(())
            },
            // 类内 using/enum-import/concept/module/import/空声明等: 跳过
            CppDecl::UsingEnum { .. }
            | CppDecl::InheritingCtor { .. }
            | CppDecl::Concept { .. }
            | CppDecl::Module { .. }
            | CppDecl::Import { .. }
            | CppDecl::PrivateFragment
            | CppDecl::RawExternC(..)
            | CppDecl::Empty
            | CppDecl::Opaque(_) => Ok(()),
            // 类内模板/部分特化: 跳过 (native 路径模板已展开)
            CppDecl::Template { .. } => Ok(()),
            CppDecl::PartialSpec { .. } => Ok(()),
            _ => Err(format!("unsupported class member: {:?}", std::mem::discriminant(member))),
        }
    }

    // --- 入口方法 ---

    /// 第一遍注册：递归扫描顶层声明，为所有类（含 namespace 内）注册前向符号。
    /// D117: 前向登记**具名枚举类型** (镜像 `register_classes_deep` 对 tag / D99
    /// `register_aliases_deep` 对别名的处理)。真实形状: GCC `mem-stats-traits.h` 的
    /// `enum mem_alloc_origin {...}` 被 native Step 0 按**最外层模板依赖锚点**
    /// (如 `std::pair` / `tree`, 来自 `system.h` 很靠前) 合成的 `hash_table<...>`
    /// 实例类字段 / 构造函数默认实参引用, 而该实例类在 `all_decls` 里排到枚
    /// 举声明之前 → 第二遍 `build_decl` 处理实例类时 `convert_type("mem_alloc_origin")`
    /// 查不到枚举 → `unknown class type` 中止整遍 (实测 `genconditions.cc`: 枚举排在
    /// 顶层声明 #4042, 引用它的实例类排在 #130)。这与 D73/D99 同族。
    ///
    /// 与类不同: 枚举类型在类型位置只等价于它的**底层整数类型** (`convert_type`
    /// 命中 Enum 即返回底层 int), 故前向只需登记 `Enum` 符号 + 底层类型, **不**
    /// 碰枚举常量 (常量值在函数体降级阶段才用, 仍由第二遍 `register_enum` 逐条
    /// 登记, 不会重复)。本遍**不**递归进类体 (嵌套枚举登记另有 D73/D101 族),
    /// 只覆盖顶层 / namespace / `extern "C"` 作块作用域的具名枚举, 与 `mem_alloc_origin`
    /// 现场对齐且避免引入新的同名双符号。
    fn register_enums_deep(&mut self, decls: &[CppDecl]) {
        for decl in decls {
            match decl {
                CppDecl::Enum {
                    name, underlying, ..
                } => {
                    if name.is_empty() {
                        continue;
                    }
                    // 幂等: **当前作用域**已有同名 Enum 则跳过 (连调多遍收敛)。同样
                    // 不得向外走: 否则全局已有 `enum E` 时, ns 内的 `enum E` 会被误判
                    // 「已登记」而跳过自己的前向登记 (根因形状 ns 消费者仍解不出)。
                    if self
                        .lookup_qualified(self.current_scope, name)
                        .into_iter()
                        .any(|sym| {
                            matches!(
                                self.get_symbol(sym).map(|s| s.kind),
                                Some(CxxSymbolKind::Enum)
                            )
                        })
                    {
                        continue;
                    }
                    let ty = self.enum_underlying_type(underlying);
                    self.add_symbol(name.to_string(), CxxSymbolKind::Enum, ty, Access::Public);
                },
                CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                    // 镜像 register_classes_deep 的命名空间处理: 走**带名字**作用域,
                    // 使登记符号拿到 `ns::` 前缀且第二遍 enter_namespace 重开同一实体时
                    // 能按名复用。D160: inline namespace 与 Namespace 同路递归。
                    let outer = self.current_scope;
                    let (_, reopened) = self.enter_namespace(name.as_deref());
                    self.register_enums_deep(body);
                    if reopened {
                        self.current_scope = outer;
                    } else {
                        self.pop_scope();
                    }
                },
                CppDecl::ExportBlock(inner) => self.register_enums_deep(inner),
                CppDecl::RawExternC(_text, inner) => self.register_enums_deep(inner),
                _ => {},
            }
        }
    }

    fn register_classes_deep(&mut self, decls: &[CppDecl]) {
        for decl in decls {
            match decl {
                CppDecl::Class(c) => {
                    // 前向注册只登记类符号本身, 一律 public: 顶层 class 也是 public
                    let access = Access::Public;
                    // 只添加 class 符号到当前作用域
                    let class_sym = self.add_symbol(
                        c.name.clone(),
                        CxxSymbolKind::Class,
                        CxxType::Void,
                        access,
                    );
                    let class_id = ClassId(class_sym.0);
                    // 更新类型
                    if let Some(sym) = self.symbols.get_mut(class_sym.0) {
                        sym.ty = CxxType::Class(class_id);
                    }
                    // 确保 class_infos 长度足够
                    while self.class_infos.len() <= class_id.0 {
                        self.class_infos.push(ClassInfo::default());
                    }
                    // D73: 前向注册遍此前只对 **namespace** 递归登记其嵌套 tag
                    // (`n::X` 在使用点不必等完整定义即可解析), 却漏了类体。于是
                    // 「类内嵌类型作模板实参」时: native Step 0 产出的合成实例类
                    // 按**模板定义锚点**排在包围类之前, 其字段类型 `Owner::Nested`
                    // 要等包围类第二遍 (`build_class_members`) 才登记, 此时在全局
                    // 回退查找里查不到 → 报 `unknown class type: Owner::Nested`
                    // (libcpp `mkdeps.cc` 的 `class mkdeps { struct velt; vec<velt>
                    // vpath; }`)。这里镜像 namespace 处理递归登记类体里的嵌套 tag。
                    //
                    // 关键: 递归时**不能**把嵌套类型登记进包围类的可见作用域链,
                    // 否则裸名 (如实例字段 `velt`) 会在普通查找里命中这枚尚未
                    // 构建的前向壳, 把「已成功编译」的按值嵌套类用法退化成
                    // `invalid use of incomplete type` (实测 cpp_abi 夹具
                    // `access_legitimate_privates.cpp` 的 `Inner2` 因此翻红)。解法:
                    // 推进一个**仅携带类名、不设 owner_symbol** 的前向作用域 ——
                    // `scope_chain_names` 靠 `Namespace` 的 `ns_name` 拼出限定名
                    // `Owner::Nested` (供 `qualified_class_name` / 第二遍
                    // `find_forward_class_symbol` 精确复用同一符号), 而
                    // `class_scope(Owner)` 只认 `owner_symbol`, 该作用域不满足 →
                    // 包围类在第二遍前仍无 class_scope, 占位复用逻辑不受扰动。
                    let outer = self.current_scope;
                    self.push_namespace_scope(Some(c.name.as_str()));
                    self.register_classes_deep(&c.members);
                    self.current_scope = outer;
                },
                CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                    // 前向注册也要走**带名字**的命名空间作用域, 否则该遍
                    // 登记的类拿不到 `ns::` 前缀, ABI 符号会 mangle 成
                    // 不限定的 `_ZTI1W` (与第二遍的 `_ZTIN2ns1WE` 分裂)。
                    // 与正式遍共用 `enter_namespace`, 两遍看到的是同一个
                    // 命名空间实体 (重开语义)。
                    let outer = self.current_scope;
                    let (_, reopened) = self.enter_namespace(name.as_deref());
                    self.register_classes_deep(body);
                    if reopened {
                        self.current_scope = outer;
                    } else {
                        self.pop_scope();
                    }
                },
                CppDecl::ExportBlock(inner) => self.register_classes_deep(inner),
                // D45/D70: 前向占位遍也要走进 `extern "C" { ... }` 块。块内的 tag
                // 定义若不在这一遍登记, 第二遍 `register_class` 就找不到可复用
                // 的占位符号 (`find_forward_class_symbol` 一见已有类作用域就跳过),
                // 于是「前向声明 + 后续完整定义」分裂成两个 ClassId: 带成员的那个
                // 没人绑, 函数签名绑到没有成员的空壳 -> `member 'm' not found`。
                // 系统头里 obstack 正是这个形状 (`extern "C" { struct obstack; }`
                // 来自 glibc, 完整定义来自 GCC 自己的 include/obstack.h)。
                // D70: 块体已在主解析器解析并随声明携带, 这里直接递归登记,
                // 不再剥壳子解析 (单一真源, 也去掉了旧的「按 tag 关键字筛」性能护栏).
                CppDecl::RawExternC(_text, inner) => self.register_classes_deep(inner),
                _ => {},
            }
        }
    }

    /// D99: 别名目标是否为「convert 无副作用且不进 mangle 宽度歧义的指针 / 引用别名」。
    /// **只**接受顶层是 Pointer / Reference、所指为类 / void / 标量的别名
    /// (`tree = union tree_node *`、`rtvec`、`const_tree` 等)。
    ///
    /// 刻意排除**裸标量目标**的顶层整型别名 (`typedef unsigned int hashval_t;` / `size_t` 族):
    /// D133 曾尝试把裸内建标量也纳入前向白名单, 声称「同一 `convert_type` 对同一关键字得
    /// 同一具体 `Integer`、不存在前向 / 第二遍宽度分歧」——该论据**已被实测证否**:
    /// `register_aliases_deep` 一旦前向登记 `std::size_t`(目标 `unsigned long`), 全局 `extern
    /// "C"` 块里 `::fread`/`::fwrite` 的 `size_t` 形参在引用 mangle 路径上退化回内置默认
    /// 宽度 `unsigned int`, 产出 `fread_Pvjj`(应 `fread_Pvmm`), 正是 D99 红线 (4 枚交叉夹具
    /// 链接回归)。裸标量目标的前向 / 第二遍解析次序**并非**逐位相同, 故维持第二遍原路径。
    /// 仍排除: `Template` / `TplMember` / 顶层 `Function` / `Pointer{Function}` / `ArrayDyn`
    /// ——转换会触发模板实例化或依赖求值。
    fn alias_target_is_forwardable(mt: &MangleType) -> bool {
        match mt {
            MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
                matches!(
                    to.as_ref(),
                    MangleType::Class(_)
                        | MangleType::Void
                        | MangleType::Bool
                        | MangleType::Char
                        | MangleType::Schar
                        | MangleType::Uchar
                        | MangleType::Short
                        | MangleType::Ushort
                        | MangleType::Int
                        | MangleType::Uint
                        | MangleType::Long
                        | MangleType::Ulong
                        | MangleType::LongLong
                        | MangleType::UlongLong
                        | MangleType::Float
                        | MangleType::Double
                        | MangleType::LongDouble
                )
            },
            _ => false,
        }
    }

    /// D99: 当前 (含父) 作用域链上是否已有名为 `name` 的 TypeAlias 符号。
    fn existing_type_alias_in_scope(&self, name: &str) -> Option<SymbolId> {
        self.lookup_unqualified(name).into_iter().find(|&sym| {
            self.get_symbol(sym)
                .map_or(false, |s| matches!(s.kind, CxxSymbolKind::TypeAlias))
        })
    }

    /// D99: 前向登记顶层 / 命名空间作用域的 **typedef 指针/引用别名**, 使 native Step 0
    /// 按**模板定义锚点**合成、可能早于别名声明就落地的实例类字段 `Class(别名名)`
    /// 在第二遍 `convert_type` 时能经全局回退命中别名, 不再报 `unknown class type: tree`。
    ///
    /// 真实形状 (GCC `gcc/coretypes.h`): `typedef std::pair<tree, tree> tree_pair;`
    /// (:384) —— `std::pair` 来自被 `system.h` 先拉入的 `<utility>`, 其合成实例类
    /// 排在 `tree` 别名声明 (`:97`) 之前, 于是第二遍处理该实例字段时 `tree` 别名符号
    /// 尚不存在。这与 D73「实例类按模板锚点排在包围类之前、字段 `Owner::Nested`
    /// 查不到」是同一族, 解法同构: 前向登记、第二遍复用。
    ///
    /// 刻意**不**前向登记 `struct X;` 这类前置 tag: tag 的完整性由 `register_classes_deep`
    /// /第二遍 `build_decl` 负责; 若在别名遍里抢登记, 会把 `typedef enum {..} Kind;`
    /// 也按名 `Class(Kind)` 误登记成**不完备类**, 盖掉随后真正的 enum 定义 (实测翻红
    /// cpp_abi 夹具 `typedef_enum_constants.cpp`)。别名目标所需 tag 已由类登记遍就绪。
    ///
    /// 安全护栏: 只登记 [`Self::alias_target_is_forwardable`] 认可的简单指针/引用别名
    /// (转换无实例化副作用、不进 mangle 宽度选择); 顶层整数别名 (`size_t` 族) 与
    /// 复杂别名 (模板 / 函数指针 typedef 等) 一律维持第二遍原路径。命中同名则跳过
    /// —— 幂等, 故 `build_hir_from_decls` 连调两遍可收敛「别名指向靠后登记类别名」。
    fn register_aliases_deep(&mut self, decls: &[CppDecl]) {
        for decl in decls {
            match decl {
                CppDecl::Typedef { target, name } => {
                    // 简单指针 / 引用别名: 前向登记 TypeAlias (见上方护栏说明)。
                    if !Self::alias_target_is_forwardable(target) {
                        continue;
                    }
                    if self.existing_type_alias_in_scope(name).is_some() {
                        continue;
                    }
                    if let Ok(ty) = self.convert_type(target) {
                        self.add_symbol(name.clone(), CxxSymbolKind::TypeAlias, ty, Access::Public);
                    }
                },
                CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                    let outer = self.current_scope;
                    let (_ns, reopened) = self.enter_namespace(name.as_deref());
                    self.register_aliases_deep(body);
                    if reopened {
                        self.current_scope = outer;
                    } else {
                        self.pop_scope();
                    }
                },
                CppDecl::ExportBlock(inner) => self.register_aliases_deep(inner),
                CppDecl::RawExternC(_text, inner) => self.register_aliases_deep(inner),
                _ => {},
            }
        }
    }

    // === M26.1 (native): `noexcept(expr)` 谓词 — [except.spec] 单一真源 ===

    /// 登记一处函数声明/定义的异常规范。
    /// `pos` = 该声明声明 noexcept; `neg` = 该声明 potentially-throwing。
    /// 同一键的多处声明/重载取保守交集: 只要出现过非 noexcept 声明即可抛。
    /// 符合 [except.spec]: `noexcept(f(e))` 只由被调函数的异常规范决定,
    /// 与其函数体无关 (用户写的函数无说明符即 potentially-throwing,
    /// 即使体内永不 throw; g++ 同义)。
    fn register_noexcept_spec(&mut self, key: String, is_noexcept: bool) {
        if is_noexcept {
            if !self.noexcept_neg.contains(&key) {
                self.noexcept_pos.insert(key);
            }
        } else {
            self.noexcept_neg.insert(key.clone());
            self.noexcept_pos.remove(&key);
        }
    }

    /// 扫描全 TU 收集异常规范与类声明表 (noexcept 谓词前置 pass)。
    /// 递归进入 namespace / 类体 / 模板声明 / export 块。
    fn collect_noexcept_specs(&mut self, decls: &[CppDecl]) {
        for d in decls {
            self.collect_noexcept_decl(d, "");
        }
    }

    fn collect_noexcept_decl(&mut self, d: &CppDecl, ns: &str) {
        match d {
            CppDecl::FreeFn {
                name, is_noexcept, ..
            } => {
                let key = if ns.is_empty() {
                    name.clone()
                } else {
                    format!("{}::{}", ns, name)
                };
                self.register_noexcept_spec(key.clone(), *is_noexcept);
                // `using namespace ns;` 后无限定调用: 短名键一并登记
                if key != *name {
                    self.register_noexcept_spec(name.clone(), *is_noexcept);
                }
            },
            // 类外成员函数定义: 与类内声明同一命名空间键 `Class::name`
            CppDecl::MemberFn {
                class,
                name,
                is_noexcept,
                ..
            } => {
                self.register_noexcept_spec(format!("{}::{}", class, name), *is_noexcept);
            },
            CppDecl::Ctor {
                class, is_noexcept, ..
            } => {
                self.has_user_ctor.insert(class.clone());
                self.register_noexcept_spec(format!("{}::ctor", class), *is_noexcept);
            },
            CppDecl::Dtor {
                class, is_noexcept, ..
            } => {
                self.has_user_dtor.insert(class.clone());
                self.register_noexcept_spec(format!("{}::dtor", class), *is_noexcept);
            },
            CppDecl::Class(cd) => {
                self.class_decls_by_name
                    .entry(cd.name.clone())
                    .or_insert_with(|| cd.clone());
                for m in &cd.members {
                    match m {
                        CppDecl::MemberFn {
                            name, is_noexcept, ..
                        } => {
                            self.register_noexcept_spec(
                                format!("{}::{}", cd.name, name),
                                *is_noexcept,
                            );
                        },
                        CppDecl::Ctor { is_noexcept, .. } => {
                            self.has_user_ctor.insert(cd.name.clone());
                            self.register_noexcept_spec(format!("{}::ctor", cd.name), *is_noexcept);
                        },
                        CppDecl::Dtor { is_noexcept, .. } => {
                            self.has_user_dtor.insert(cd.name.clone());
                            self.register_noexcept_spec(format!("{}::dtor", cd.name), *is_noexcept);
                        },
                        CppDecl::Class(_)
                        | CppDecl::Namespace { .. }
                        | CppDecl::InlineNamespace { .. }
                        | CppDecl::Template { .. } => {
                            // 嵌套类/模板: 按其自身短名登记 (与类名解析路径一致)
                            self.collect_noexcept_decl(m, ns);
                        },
                        _ => {},
                    }
                }
            },
            CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
                let inner = match name {
                    Some(n) if ns.is_empty() => n.clone(),
                    Some(n) => format!("{}::{}", ns, n),
                    None => ns.to_string(),
                };
                for md in body {
                    self.collect_noexcept_decl(md, &inner);
                }
            },
            CppDecl::Template { decl, .. } => self.collect_noexcept_decl(decl, ns),
            CppDecl::ExportBlock(inner) => {
                for id in inner {
                    self.collect_noexcept_decl(id, ns);
                }
            },
            _ => {},
        }
    }

    /// 键对应的函数是否由异常规范保证不抛。
    fn spec_guarantees_noexcept(&self, key: &str) -> bool {
        self.noexcept_pos.contains(key) && !self.noexcept_neg.contains(key)
    }

    /// `noexcept(expr)` 谓词的值: true = 表达式保证不抛。
    fn noexcept_predicate_holds(&self, e: &CppExpr) -> bool {
        !self.ast_expr_can_throw(e, &mut Vec::new())
    }

    /// 表达式求值是否 potentially-throwing ([except.spec])。
    /// 普通用户函数只看异常规范; 隐式定义的默认构造/析构按成员与基类
    /// **传递推导** (这是标准真正要求分析“体内调用了什么”的情形),
    /// `guard` 防止推导链成环。未知调用目标保守判为可抛。
    fn ast_expr_can_throw(&self, e: &CppExpr, guard: &mut Vec<String>) -> bool {
        match e {
            // 不产生副作用的求值 / 内建运算操作数: 无可抛实体
            CppExpr::IntLit(_)
            | CppExpr::FloatLit(_)
            | CppExpr::StrLit(_)
            | CppExpr::StrConcat(_)
            | CppExpr::Ident(_)
            | CppExpr::This
            | CppExpr::ThisMember(_)
            | CppExpr::Sizeof(_)
            | CppExpr::TypeidType(_)
            | CppExpr::MemberPtr { .. }
            | CppExpr::TemplateIdent { .. }
            | CppExpr::TplStaticAccess { .. }
            | CppExpr::Lambda(_)
            | CppExpr::QualifiedAccess(..) => false,
            // noexcept 谓词本身永不抛
            CppExpr::Noexcept(_) => false,
            // 分配总可能 bad_alloc
            CppExpr::New(..) | CppExpr::NewArr { .. } => true,
            CppExpr::PlacementNew { ptr, ty, args } => {
                self.ast_expr_can_throw(ptr, guard)
                    || args.iter().any(|a| self.ast_expr_can_throw(a, guard))
                    || self.class_ctor_can_throw(ty, guard)
            },
            // delete 调析构: 由析构异常规范决定 (operator delete 本身 noexcept)
            CppExpr::Delete(o) | CppExpr::DeleteArr(o) => {
                self.ast_expr_can_throw(o, guard)
                    || self
                        .ast_expr_class_name(o)
                        .map(|c| self.class_dtor_can_throw(&c, guard))
                        .unwrap_or(false)
            },
            // 字段读取本身不抛, 但接收者子表达式可能被求值
            CppExpr::Member(o, _)
            | CppExpr::PtrMember(o, _)
            | CppExpr::MemberStar(o, _)
            | CppExpr::PtrMemberStar(o, _) => self.ast_expr_can_throw(o, guard),
            CppExpr::MultiIndex(o, idxs) => {
                // 重载 operator[] 的规范 parser 未保留: 类对象保守可抛
                self.ast_expr_class_name(o).is_some()
                    || self.ast_expr_can_throw(o, guard)
                    || idxs.iter().any(|i| self.ast_expr_can_throw(i, guard))
            },
            // 内建一元/二元运算不抛 (重载运算符走 OpCall), 但操作数可能含调用
            CppExpr::UnaryOp(_, x) | CppExpr::Ref(x) | CppExpr::AddrOf(x) => {
                self.ast_expr_can_throw(x, guard)
            },
            CppExpr::BinOp(_, l, r) => {
                self.ast_expr_can_throw(l, guard) || self.ast_expr_can_throw(r, guard)
            },
            CppExpr::Ternary { cond, then, els } => {
                self.ast_expr_can_throw(cond, guard)
                    || self.ast_expr_can_throw(then, guard)
                    || self.ast_expr_can_throw(els, guard)
            },
            CppExpr::Comma(es) | CppExpr::InitList(es) => {
                es.iter().any(|x| self.ast_expr_can_throw(x, guard))
            },
            CppExpr::TypedInitList { ty, elems } => {
                elems.iter().any(|x| self.ast_expr_can_throw(x, guard))
                    || match ty {
                        // T{..} 选构造: 用户声明构造按规范, 聚合初始化不抛
                        MangleType::Class(name) => {
                            self.has_user_ctor.contains(name.as_str())
                                && !self.spec_guarantees_noexcept(&format!("{}::ctor", name))
                        },
                        _ => false,
                    }
            },
            CppExpr::Cast(ty, x) => {
                self.ast_expr_can_throw(x, guard)
                    || match ty {
                        // 类类型转换 = 用户定义转换函数 (转换构造)
                        MangleType::Class(name) => self.class_ctor_can_throw(name, guard),
                        _ => false,
                    }
            },
            CppExpr::StaticCast { expr, .. }
            | CppExpr::ConstCast { expr, .. }
            | CppExpr::ReinterpretCast { expr, .. } => self.ast_expr_can_throw(expr, guard),
            CppExpr::DynamicCast { ty, expr } => {
                // 向引用类型 cast 失败抛 bad_cast; 指针形式不抛
                matches!(ty, MangleType::Reference { .. }) || self.ast_expr_can_throw(expr, guard)
            },
            CppExpr::Typeid(x) => {
                // 仅对多态类型解引用取 RTTI 才可能抛 bad_typeid
                let poly_deref = matches!(&**x, CppExpr::UnaryOp(UnaryOpKind::Deref, inner)
                    if self
                        .ast_expr_class_name(inner)
                        .map(|c| self.class_is_polymorphic(&c))
                        .unwrap_or(false));
                poly_deref || self.ast_expr_can_throw(x, guard)
            },
            // 重载运算符: 对应 operator 函数的规范未保留, 保守可抛
            CppExpr::OpCall { .. } => true,
            // pack 展开: 递归到展开体 (单态化后等价于普通表达式序列)
            CppExpr::PackExpansion(x) => self.ast_expr_can_throw(x, guard),
            CppExpr::Call(f, args) => {
                args.iter().any(|a| self.ast_expr_can_throw(a, guard))
                    || self.ast_call_target_can_throw(f, guard)
            },
            // 未来新增变体: 标准默认 potentially-throwing, 保守可抛
            _ => true,
        }
    }

    /// 调用目标的异常规范判定。
    fn ast_call_target_can_throw(&self, f: &CppExpr, guard: &mut Vec<String>) -> bool {
        match f {
            CppExpr::Ident(name) => {
                // 类名: 函数式构造 `Foo(...)`
                if self.resolve_class_symbol(name).is_some() {
                    return self.class_ctor_can_throw(name, guard);
                }
                // 成员函数体内无限定名: 即 this->m()
                if let Some(cc) = self.current_class {
                    let cname = self.symbols[cc.0].name.clone();
                    let (syms, _amb) = self.lookup_in_class(cc, name);
                    let is_method = syms.iter().any(|&s| {
                        matches!(
                            self.get_symbol(s).map(|x| x.kind),
                            Some(CxxSymbolKind::Method)
                                | Some(CxxSymbolKind::Constructor)
                                | Some(CxxSymbolKind::Destructor)
                        )
                    });
                    if is_method {
                        return !self.spec_guarantees_noexcept(&format!("{}::{}", cname, name));
                    }
                }
                if name.starts_with("operator") || name.starts_with('~') {
                    return true;
                }
                !self.spec_guarantees_noexcept(name)
            },
            CppExpr::Member(obj, m) | CppExpr::PtrMember(obj, m) => {
                // 接收者子表达式自身可能被求值 (getW().safe()), 其异常规范也参与
                self.ast_expr_can_throw(obj, guard)
                    || match self.ast_expr_class_name(obj) {
                        Some(c) => !self.spec_guarantees_noexcept(&format!("{}::{}", c, m)),
                        None => true,
                    }
            },
            CppExpr::ThisMember(m) => match self.current_class {
                Some(cc) => {
                    let cname = self.symbols[cc.0].name.clone();
                    !self.spec_guarantees_noexcept(&format!("{}::{}", cname, m))
                },
                None => true,
            },
            CppExpr::QualifiedAccess(path, name) => {
                let joined = path.iter().fold(String::new(), |acc, p| {
                    if acc.is_empty() {
                        p.clone()
                    } else {
                        format!("{}::{}", acc, p)
                    }
                });
                let joined = if joined.is_empty() {
                    name.clone()
                } else {
                    format!("{}::{}", joined, name)
                };
                if self.resolve_class_symbol(&joined).is_some() {
                    return self.class_ctor_can_throw(&joined, guard);
                }
                !self.spec_guarantees_noexcept(&joined)
            },
            // 函数指针调用 / 模板实例调用等: 规范未知, 保守可抛
            _ => true,
        }
    }

    /// 隐式推导链上的成环保护: 已在 guard 栈中则视为不抛 (自递归类型无法
    /// 在构造中完成自身成员构造, 标准意义上亦不递归)。
    fn guard_cycle(guard: &[String], class: &str) -> bool {
        guard.iter().any(|g| g == class)
    }

    /// 类默认构造是否可抛: 用户声明构造按异常规范; 隐式默认构造对成员
    /// 默认构造传递推导 ([class.default.ctor])。
    fn class_ctor_can_throw(&self, class: &str, guard: &mut Vec<String>) -> bool {
        if self.resolve_class_symbol(class).is_none() {
            // 非注册类 (内置类型/未知): 无用户构造可调 → 不抛
            return false;
        }
        if self.has_user_ctor.contains(class) {
            return !self.spec_guarantees_noexcept(&format!("{}::ctor", class));
        }
        if Self::guard_cycle(guard, class) {
            return false;
        }
        guard.push(class.to_string());
        let r = self
            .class_decls_by_name
            .get(class)
            .map(|cd| {
                cd.members.iter().any(|m| match m {
                    CppDecl::MemberVar { ty, .. } => self.mangle_ctor_can_throw(ty, guard),
                    _ => false,
                })
            })
            .unwrap_or(false);
        guard.pop();
        r
    }

    /// 类析构是否可抛: C++17 析构隐式 `noexcept(true)`, 仅当用户显式声明
    /// `noexcept(false)` 或成员/基类析构可抛时才 potentially-throwing。
    fn class_dtor_can_throw(&self, class: &str, guard: &mut Vec<String>) -> bool {
        if self.resolve_class_symbol(class).is_none() {
            return false;
        }
        if self.has_user_dtor.contains(class) {
            return !self.spec_guarantees_noexcept(&format!("{}::dtor", class));
        }
        if Self::guard_cycle(guard, class) {
            return false;
        }
        guard.push(class.to_string());
        let r = self
            .class_decls_by_name
            .get(class)
            .map(|cd| {
                cd.members.iter().any(|m| match m {
                    CppDecl::MemberVar { ty, .. } => self.mangle_dtor_can_throw(ty, guard),
                    _ => false,
                }) || cd
                    .bases
                    .iter()
                    .any(|b| self.class_dtor_can_throw(&b.name, guard))
            })
            .unwrap_or(false);
        guard.pop();
        r
    }

    fn mangle_ctor_can_throw(&self, ty: &MangleType, guard: &mut Vec<String>) -> bool {
        match ty {
            MangleType::Class(name) => self.class_ctor_can_throw(name, guard),
            MangleType::Array(el, _) => self.mangle_ctor_can_throw(el, guard),
            MangleType::ArrayDyn(el, _) => self.mangle_ctor_can_throw(el, guard),
            _ => false,
        }
    }

    fn mangle_dtor_can_throw(&self, ty: &MangleType, guard: &mut Vec<String>) -> bool {
        match ty {
            MangleType::Class(name) => self.class_dtor_can_throw(name, guard),
            MangleType::Array(el, _) => self.mangle_dtor_can_throw(el, guard),
            MangleType::ArrayDyn(el, _) => self.mangle_dtor_can_throw(el, guard),
            _ => false,
        }
    }

    /// 类的静态名 (含指针/引用/数组剥壳) 推导; 无法从符号表推得时 None。
    fn class_name_of_type(&self, ty: &CxxType) -> Option<String> {
        match ty {
            CxxType::Class(id) => self.get_symbol(id.as_symbol()).map(|s| s.name.clone()),
            CxxType::LValueRef { to: t, .. }
            | CxxType::RValueRef { to: t, .. }
            | CxxType::Pointer { to: t, .. } => self.class_name_of_type(t),
            CxxType::Array(t, _) => self.class_name_of_type(t),
            _ => None,
        }
    }

    /// 表达式接收者的类名 (用于 `w.m()` / `p->m()` 的 `Class::m` 键)。
    fn ast_expr_class_name(&self, e: &CppExpr) -> Option<String> {
        match e {
            CppExpr::This => self
                .current_class
                .and_then(|c| self.get_symbol(c.as_symbol()).map(|s| s.name.clone())),
            CppExpr::Ident(name) => self.lookup_unqualified(name).into_iter().find_map(|s| {
                self.get_symbol(s)
                    .and_then(|sym| self.class_name_of_type(&sym.ty))
            }),
            CppExpr::Member(obj, field) | CppExpr::PtrMember(obj, field) => {
                let cname = self.ast_expr_class_name(obj)?;
                let cid = ClassId::from(self.resolve_class_symbol(&cname)?);
                let (syms, _amb) = self.lookup_in_class(cid, field);
                syms.into_iter().find_map(|s| {
                    self.get_symbol(s)
                        .and_then(|sym| self.class_name_of_type(&sym.ty))
                })
            },
            CppExpr::Ref(x) | CppExpr::Cast(_, x) => self.ast_expr_class_name(x),
            _ => None,
        }
    }

    /// 类是否多态 (有虚函数) - typeid 解引用抛 bad_typeid 判定用。
    fn class_is_polymorphic(&self, name: &str) -> bool {
        self.resolve_class_symbol(name)
            .map(|s| {
                self.class_infos
                    .get(s.0)
                    .map(|ci| !ci.virtual_methods.is_empty())
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    // D70: `extern "C" { ... }` 块体现由主解析器解析并随声明携带, sema
    // 不再需要剥壳子解析 (旧的 `extern_c_block_inner` 已删除).

    // ===== Stage 8.1: 模板声明进入 SymbolTable =====

    /// 注册一个 `template <...> ...` 声明进 sema (薄封装到 `TemplateRegistry`)。
    ///
    /// Stage 8.1: 让 `register_template_decl` 作为 sema 的入口, 把 `params` /
    /// `requires` / 内部 `decl` 一并登记; 同时把锚点写入 `template_anchor`。
    pub fn register_template_decl(
        &mut self,
        ns_prefix: &str,
        params: &[crate::cpp::parser::TemplateParam],
        requires: Option<&str>,
        decl: std::sync::Arc<CppDecl>,
    ) -> Result<(), String> {
        let targs = crate::cpp::parser::TemplateArgs {
            params: params.to_vec(),
            // D111: 本 sema 侧登记路径 (类外成员模板/module 重建) 不追踪声明符默认表达式,
            // 置空 = 无默认; `fn_param_defaults.len() != fn_params.len()` -> deduce 的
            // 少实参保守 gate 不放宽, 维持旧硬拒行为 (不会静默错值)。
            fn_param_defaults: Vec::new(),
        };
        self.templates.register_with_prefix(
            ns_prefix,
            &targs,
            &requires.map(str::to_string),
            &decl,
        );
        if let CppDecl::Class(ref c) = &*decl {
            self.template_anchor
                .insert(c.name.clone(), self.templates.anchors.len());
        }
        Ok(())
    }

    /// 注册一个 `template <...> partial-spec` 偏特化进 sema。
    ///
    /// 一致性校验: 偏特化的形参表与主模板形参表必须 arity / `is_pack` 一致。
    pub fn register_partial_specialization(
        &mut self,
        name: &str,
        param_names: &[String],
        pattern_text: String,
        decl: std::sync::Arc<CppDecl>,
    ) -> Result<(), String> {
        // 一致性校验: 与主模板形参表 arity / is_pack 比对
        let main_arity = self
            .templates
            .templates
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.param_names.len())
            .unwrap_or(param_names.len());
        if main_arity != param_names.len() {
            return Err(format!(
                "partial specialization arity mismatch: main={} partial={}",
                main_arity,
                param_names.len()
            ));
        }
        self.templates
            .register_partial(name.to_string(), param_names, pattern_text, &decl);
        Ok(())
    }

    /// 注册一个 `concept Name = body_text` 进 sema。
    pub fn register_concept(
        &mut self,
        name: &str,
        params: Vec<String>,
        body_text: String,
    ) -> Result<(), String> {
        self.templates
            .concepts
            .insert(name.to_string(), body_text.clone());
        self.templates
            .concept_params
            .insert(name.to_string(), params);
        Ok(())
    }

    /// 概念查询入口。
    pub fn lookup_concept(&self, name: &str) -> Option<(&str, &[String])> {
        let body = self.templates.concepts.get(name)?;
        let params = self
            .templates
            .concept_params
            .get(name)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        Some((body.as_str(), params))
    }

    // ===== Stage 8.2: 依赖类型与依赖表达式 =====

    /// 递归判断 `MangleType` 是否含模板形参 ([temp.dep])。
    ///
    /// 返回 true 的形态: `Template{name, args=[..., Dependent, ...]}` /
    /// `TplMember{name, args=[T, ...], member=...}` /
    /// `NtExpr{op, operands=[..., Dependent, ...]}` / `VariadicPack([..., Dependent, ...])`。
    /// 非依赖 (`Int` / `Pointer(Int)` / `Class("Foo")`) 返回 false。
    pub fn is_dependent_type(ty: &crate::cpp::mangle::MangleType) -> bool {
        use crate::cpp::mangle::MangleType as Mt;
        match ty {
            Mt::Template { args, .. } => args.iter().any(Self::is_dependent_type),
            // D169/D212: 链上**每一段**的实参表都参与依赖性
            // (`traits<T>::init_cast<U>::type` 的依赖性同时来自 T 与 U)。
            // 单一口径 `tpl_all_args`, 不再各写一份「头 + 末段」的拼接。
            Mt::TplMember { .. } => ty
                .tpl_all_args()
                .into_iter()
                .flatten()
                .any(Self::is_dependent_type),
            Mt::NtExpr(_, operands) => operands.iter().any(Self::is_dependent_type),
            Mt::VariadicPack(items) => items.iter().any(Self::is_dependent_type),
            Mt::Pointer { to: t, .. } | Mt::Reference { to: t, .. } | Mt::Array(t, _) => {
                Self::is_dependent_type(t)
            },
            _ => false,
        }
    }

    /// 把当前上下文标记为"模板形参替换上下文",`name` 为当前模板形参名表。
    /// 在 `instantiate_class` / `instantiate_fn` 内临时推入, 离开时弹出。
    pub fn push_template_param_ctx(&mut self, params: Vec<String>) {
        self.current_template_params = params;
    }

    pub fn pop_template_param_ctx(&mut self) {
        self.current_template_params.clear();
    }

    /// 在替换上下文里求 traits 的常量成员 (`is_pointer<T>::value` 推迟求值)。
    pub fn class_constant_member_in_tpl_ctx(
        &self,
        class_sym: SymbolId,
        member: &str,
    ) -> Option<i128> {
        self.class_constant_member_with_ctx(class_sym, member, 0, true)
    }

    // ===== Stage 8.3: 函数模板实参推导 =====

    /// 函数模板实参推导入口 ([temp.deduct])。
    ///
    /// 委托给 `TemplateRegistry::deduce_args`, 但用 `Sema::candidates_named`
    /// (由 `templates` 字段承载) 作为候选集。失败返回 `None`。
    pub fn deduce_function_template_args(
        &self,
        name: &str,
        arg_tys: &[CxxType],
    ) -> Option<Vec<Vec<crate::cpp::mangle::MangleType>>> {
        let arg_mts: Vec<crate::cpp::mangle::MangleType> = arg_tys
            .iter()
            .map(crate::cpp::template::cxx_type_to_mangle)
            .collect();
        if arg_mts.len() != arg_tys.len() {
            return None;
        }
        let mut deduced: Vec<Vec<crate::cpp::mangle::MangleType>> = Vec::new();
        for td in &self.templates.templates {
            if td.name != name {
                continue;
            }
            if let Some(args) = self.templates.deduce_args(td, &arg_mts) {
                deduced.push(args);
            }
        }
        if deduced.is_empty() {
            None
        } else {
            Some(deduced)
        }
    }

    /// 解析一个 `f<T>(x)` / `f(x)` 调用: 推导 + 重载决议。
    ///
    /// 返回 (选中的函数符号 id, 推导出的实参列表)。
    pub fn resolve_overload_for_template_call(
        &self,
        name: &str,
        arg_tys: &[CxxType],
    ) -> Option<(SymbolId, Vec<crate::cpp::mangle::MangleType>)> {
        let arg_mts: Vec<crate::cpp::mangle::MangleType> = arg_tys
            .iter()
            .map(crate::cpp::template::cxx_type_to_mangle)
            .collect();
        if arg_mts.len() != arg_tys.len() {
            return None;
        }
        for t in &self.templates.templates {
            if t.name != name {
                continue;
            }
            if let Some(args) = self.templates.deduce_args(t, &arg_mts) {
                // 在 symbol table 中查找该模板实例对应的函数符号
                if let Some(sym) = self.lookup_unqualified(name).first().copied() {
                    return Some((sym, args));
                }
            }
        }
        None
    }

    // ===== Stage 8.4: 类模板显式/隐式实例化 =====

    /// 收集 HIR 中的模板使用点 (含 ctor-initializer / global var init / expression)。
    ///
    /// Stage 8.4: 由 sema 驱动而不是由 `collect_templates_from_decl` 旁路扫描。
    pub fn instantiation_worklist(&self) -> Vec<(String, Vec<crate::cpp::mangle::MangleType>)> {
        self.instantiation_worklist_items.clone()
    }

    /// 把一个使用点推入实例化工作集 (从 `collect_use_sites_in_decl` 调用)。
    pub fn mark_instantiation_use_site(
        &mut self,
        name: String,
        args: Vec<crate::cpp::mangle::MangleType>,
    ) {
        if self
            .instantiation_worklist_items
            .iter()
            .any(|(n, a)| n == &name && a == &args)
        {
            return;
        }
        self.instantiation_worklist_items.push((name, args));
    }

    /// 标记符号为 odr-used ([temp.inst] 触发隐式实例化的依据)。
    pub fn mark_odr_used(&mut self, sym: SymbolId) {
        self.odr_used.insert(sym);
    }

    /// 类模板实例化入口 (带缓存)。先查 `inst_cache` 再走 `TemplateRegistry::instantiate_class`。
    pub fn instantiate_class(
        &mut self,
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
    ) -> Option<crate::cpp::mangle::MangleType> {
        let key = crate::cpp::template::type_key_for_template(name, args);
        if self.templates.inst_cache.contains_key(&key) {
            self.cache_hit_count += 1;
            return Some(crate::cpp::mangle::MangleType::Class(
                crate::cpp::template::instantiated_class_name(name, args),
            ));
        }
        self.cache_miss_count += 1;
        let pushed = self.current_template_params.clone();
        if let Some(td) = self
            .templates
            .templates
            .iter()
            .find(|t| t.name == name)
            .cloned()
        {
            self.current_template_params = td.param_names.clone();
        }
        let result = self.templates.instantiate_class(name, args);
        self.current_template_params = pushed;
        result.map(|_| {
            crate::cpp::mangle::MangleType::Class(crate::cpp::template::instantiated_class_name(
                name, args,
            ))
        })
    }

    /// 函数模板实例化入口 (带缓存)。
    pub fn instantiate_fn(
        &mut self,
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
    ) -> Option<crate::cpp::mangle::MangleType> {
        let key = format!("fn:{}", crate::cpp::template::type_key_for_template(name, args));
        if self.templates.inst_cache.contains_key(&key) {
            self.cache_hit_count += 1;
            return Some(crate::cpp::mangle::MangleType::Class(
                crate::cpp::template::instantiated_fn_name(name, args),
            ));
        }
        self.cache_miss_count += 1;
        let result = self.templates.instantiate_fn(name, args);
        result.map(|_| {
            crate::cpp::mangle::MangleType::Class(crate::cpp::template::instantiated_fn_name(
                name, args,
            ))
        })
    }

    // ===== Stage 8.5: 实例化缓存命中/未命中统计 =====

    /// 缓存命中率 (0.0 - 1.0), 供 verbose summary 输出。
    pub fn cache_hit_ratio(&self) -> f64 {
        let total = self.cache_hit_count + self.cache_miss_count;
        if total == 0 {
            0.0
        } else {
            self.cache_hit_count as f64 / total as f64
        }
    }

    // ===== Stage 8.6: 偏特化匹配与排序 =====

    /// 偏特化排序入口 ([temp.spec.partial.order])。
    ///
    /// 返回 (偏特化符号 id, 偏特化形参表, 绑定后的实参)。失败返回 None。
    pub fn pick_partial(
        &self,
        name: &str,
        args: &[crate::cpp::mangle::MangleType],
    ) -> Option<(String, Vec<String>, Vec<crate::cpp::mangle::MangleType>)> {
        // 先查全特化
        if let Some(spec) = self.templates.find_full_spec(name, args) {
            return Some((spec.class.name.clone(), vec![], args.to_vec()));
        }
        // 再走偏特化排序
        let mut best: Option<(usize, String, Vec<String>, Vec<crate::cpp::mangle::MangleType>)> =
            None;
        for entry in &self.templates.partials {
            if entry.name != name {
                continue;
            }
            let specificity = crate::cpp::template::score_partial_pattern(&entry.pattern_text);
            if best.as_ref().is_none_or(|b| specificity > b.0) {
                best = Some((
                    specificity,
                    entry.name.clone(),
                    entry.param_names.clone(),
                    args.to_vec(),
                ));
            }
        }
        best.map(|(_, n, p, a)| (n, p, a))
    }

    // ===== Stage 8.7: requires / concept 求值 =====

    /// 在推导期求一个 `requires` 子句 (含概念展开)。
    ///
    /// 委托给 `TemplateRegistry::evaluate_constraint`。`Some(false)` 表示
    /// 约束失败, 应从候选集移出; `None` 表示子句无法求值 (依赖形参),
    /// 留给实例化期再判。
    pub fn evaluate_constraint(
        &self,
        cond: &str,
        params: &[String],
        args: &[crate::cpp::mangle::MangleType],
    ) -> Option<bool> {
        let mut ctx = crate::cpp::feature_degrade::SfinaeCtx::new();
        for (name, ty) in params.iter().zip(args.iter()) {
            // 将 MangleType 序列化为可读字符串供 constraint 文本内引用
            let ty_str = crate::cpp::template::mangle_type_to_text(ty);
            ctx.bind(name.clone(), ty_str);
        }
        self.templates.evaluate_constraint(cond, &ctx)
    }

    // ===== Stage 10.2: capability detector 二次校验 =====

    /// 对 `detect_features` 的结果做二次校验: 所有 `EndToEnd` 特性必须至少有
    /// 一个最小 fixture 通过。Stage 8 完成后, 默认返回 Ok; 后续可挂额外
    /// 校验收紧。
    ///
    /// 当前实际校验范围:
    ///
    /// - `FunctionTemplate` / `ClassTemplate` / `PartialSpecialization` /
    ///   `Concept` 走模板管线: 若 `self.templates.templates` 为空, 也没有任何
    ///   `register_*` 调用历史, 一律视作"detector 误判"返回拒绝。
    /// - `DependentTemplateArg` (Stage 8 修过的 `NtExpr` / `TplMember` 路径):
    ///   必须至少有 `evaluate_constraint` / `class_constant_member_in_tpl_ctx`
    ///   之一可达, 否则走 legacy 兜底 (`Parsed` 档)。
    pub fn can_serve_features(
        &self,
        features: &std::collections::HashSet<crate::cpp::feature_matrix::CppFeature>,
    ) -> Result<(), Vec<crate::cpp::feature_matrix::CppFeature>> {
        use crate::cpp::feature_matrix::CppFeature;
        let mut denied: Vec<CppFeature> = Vec::new();
        let any_template_feature = features.contains(&CppFeature::FunctionTemplate)
            || features.contains(&CppFeature::ClassTemplate)
            || features.contains(&CppFeature::PartialSpecialization)
            || features.contains(&CppFeature::Concept);
        if any_template_feature && self.templates.templates.is_empty() {
            // detector 说有模板实体, 但 sema 没收到任何 `register_template_decl`
            // 调用 -> 视为双源漂移, 让 driver 强制回落 legacy
            for f in [
                CppFeature::FunctionTemplate,
                CppFeature::ClassTemplate,
                CppFeature::PartialSpecialization,
                CppFeature::Concept,
            ] {
                if features.contains(&f) {
                    denied.push(f);
                }
            }
        }
        // DependentTemplateArg: 解析路径必须经 Sema 暴露的 12 个入口之一
        // (`evaluate_constraint` / `is_dependent_type` / `instantiate_*` /
        // `deduce_function_template_args`)。当前 `evaluate_constraint` 与
        // `is_dependent_type` 都已实现, 默认放行; 但若 `cache_hit_count`
        // 与 `cache_miss_count` 均为 0 且 self.templates.templates 非空
        // (即 Sema 持有模板元信息但完全没走过实例化), 标记为降级。
        if features.contains(&CppFeature::DependentTemplateArg) {
            let any_inst_seen = self.cache_hit_count > 0 || self.cache_miss_count > 0;
            if !self.templates.templates.is_empty() && !any_inst_seen {
                denied.push(CppFeature::DependentTemplateArg);
            }
        }
        if denied.is_empty() {
            Ok(())
        } else {
            Err(denied)
        }
    }

    /// 将 parser 的 AST 声明列表转换为 HIR。
    pub fn build_hir_from_decls(&mut self, decls: &[CppDecl]) -> Result<(), String> {
        // M26.1 (native): 先全 TU 收集异常规范与类声明表, 作为 noexcept(expr)
        // 谓词的单一真源 (类内声明与类外定义都参与)。
        self.collect_noexcept_specs(decls);

        // 第一遍：注册所有类名（前向声明），只添加符号，不 push scope
        self.register_classes_deep(decls);

        // D117: 前向登记具名枚举类型 (与上面类前向遍同构), 使按模板锚点合成、
        // 排到枚举声明之前的实例类字段/默认实参在第二遍 `convert_type` 能解析。
        // 排在别名遍**之前**: 枚举底层整数不依赖别名表 (无环), 而「指向枚举的指针/
        // 引用 typedef」 (`typedef mem_alloc_origin *p;`) 的别名目标 convert_type 需要
        // 枚举止步先就绪, 否则该别名的 forwardable 登记会静默落空。
        self.register_enums_deep(decls);

        // D99: 前向登记顶层 / 命名空间 typedef 指针/引用别名, 使按模板定义锚点
        // 合成、早于别名声明落地的实例类字段能解析 `Class(别名)`。连调两遍收敛
        // 「别名指向靠后登记的类别名」(第一遍经类登记遍就绪 tag、第二遍完成别名)。
        self.register_aliases_deep(decls);
        self.register_aliases_deep(decls);

        // 第二遍：完整构建
        //
        // D199 诊断仪器 (`DCC_SEMA_TRACE` 环境变量门控, 默认零行为影响):
        // `require_complete_type` / `is not a value` 这类硬错误只带类型名, 不带
        // **触发它的那条声明** —— 在 `gcc/wide-int.h` 这种几百条同形 inline 定义的
        // 头部里定位一堵墙只能整文件二分 (本文件里 `identifier ... is not a value`
        // 那段注释记的就是这次教训)。逐条顶层声明打点后, 错误前的最后一行就是触发点。
        let trace = std::env::var("DCC_SEMA_TRACE").is_ok();
        for decl in decls {
            if trace {
                eprintln!("[sema-trace] {}", top_decl_trace_label(decl));
            }
            self.build_decl(decl)?;
        }

        // D196 (第二遍半): 重折「依赖类当时还不存在」的类内静态常量初值。必须在
        // 全部顶层声明 (含单态化产物) 都登记完之后跑, 否则依赖类还没出现; 也必须
        // 在第三遍构建成员函数体**之前**跑, 因为体内 `Cls::m` 的折叠要读这张表。
        self.finish_pending_static_const_folds();

        // D74 (第三遍) + D303 [temp.inst]/8: 构建此前为合成模板实例类延迟的成员函数
        // 体——但**只建这个 TU 用得到定义的那些**。此时全部顶层声明已处理、所有类型
        // (含嵌套实参如 `mkdeps::velt`) 均已完整, 体内 `delete[] ary` / 按值赋值等对
        // 实参完整性的要求才成立。体构建复用预声明遍登记的符号 (各臂
        // `find_class_member_symbol` + `FnSym::*_existing`), 符号身份与发射记账不变;
        // 体内成员名/`this` 靠重设 `current_class` 解析 (与类外成员定义同构), 无需
        // 重建词法类作用域。
        //
        // 为什么「全都建」是错的 (而不是 merely 慢): 隐式实例化一个类模板特化只实例化
        // 其成员的**声明**, 成员函数的**定义**要到被使用时才实例化 ([temp.inst]/8),
        // 而对一组实参从未被使用的成员体完全可以对这组实参不合法 —— 程序依然合法
        // ([temp.res]/8 的「no diagnostic required」)。GCC 就靠这条规则写 `poly-int.h`:
        //   template<unsigned N, typename C> poly_int<N,uhwi> poly_int<N,C>::force_uhwi()
        //   { … r.coeffs[i] = this->coeffs[i].to_uhwi (); … }
        // `C = HOST_WIDE_INT` (即 `poly_int64`, 每个 `gen*.c` 都会实例化到) 时
        // `coeffs[i]` 是 `long`, 没有 `to_uhwi` —— g++ 从不为它生成这个体, 因为没人调用。
        // 原先无条件 drain 整池, 于是 14 只 generator TU 全撞在
        // `member access on non-class type` 上。
        //
        // 「用得到定义」的判据见 [`Sema::instance_member_body_required`]。需要**迭代到
        // 不动点**: 建一个体会往 HIR 里追加新的符号引用, 从而把池子里别的成员变成
        // 「用得到」。
        let mut pool = std::mem::take(&mut self.deferred_instance_members);
        loop {
            let mut built = 0usize;
            let mut rest = Vec::with_capacity(pool.len());
            for (class_id, sym, member, acc) in std::mem::take(&mut pool) {
                if !self.instance_member_body_required(class_id, sym, &member) {
                    rest.push((class_id, sym, member, acc));
                    continue;
                }
                // 体即将进 `hir.functions`: 从「稍后补上」的记号里移出, 使
                // `member_body_exists` 改由真实体回答。
                self.deferred_member_syms.remove(&sym);
                // D199 同一仪器: drain 的错误发生在**全部顶层声明打点之后**, 只带成员名
                // 不带「哪一枚实例的哪个体」就没法定位 (本站的块作用域类墙正是这样)。
                if trace {
                    let cls = self
                        .get_symbol(class_id.as_symbol())
                        .map(|s| s.name.clone())
                        .unwrap_or_default();
                    let m = self.get_symbol(sym).map(|s| s.name.clone()).unwrap_or_default();
                    eprintln!("[sema-trace] lazy-build {}::{}", cls, m);
                }

                let saved_class = self.current_class;
                self.current_class = Some(class_id);
                self.build_class_member(&member, class_id, acc)?;
                self.current_class = saved_class;
                built += 1;
            }
            pool = rest;
            if built == 0 {
                break;
            }
        }
        // 剩下的成员体这个 TU 从未用到 ⇒ 标准不要求实例化其定义 ([temp.inst]/8)。
        // 把它们留在池子里 (而不是丢掉): 「声明已登记、定义未实例化」是这个类此刻
        // 的真实状态, 布局与重载查找照旧看得见这些成员, 只有体不在 `hir.functions`。
        // 同时把它们的符号从「稍后补上」的记号里撤掉, 让 `member_body_exists` 如实
        // 回答 false —— 留在表里就是宣称有一个永远不会到来的定义。
        for (_, sym, _, _) in &pool {
            self.deferred_member_syms.remove(sym);
        }
        self.deferred_instance_members = pool;

        // D176-C: [dcl.spec.auto]/10 —— 写了推导返回类型 (`auto f()` /
        // `decltype(auto) f()`) 却在本 TU 内始终没有定义, 调用点就永远拿不到真实
        // 返回类型。符号上留着的是占位 `Void`, 带着它继续发射 = 静默错值, 因此
        // TU 收尾时**硬错误** (首条即可, 消息保留 D171 形四依赖的前缀)。
        if let Some((_, name)) = self.deduced_ret_undefined.first() {
            return Err(format!(
                "deduced function return type: cannot deduce the return type of '{}' (no definition in this translation unit)",
                name
            ));
        }
        Ok(())
    }
}

impl Default for Sema {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D193: 位域宽度必须落到 `bitfield_widths`, 否则布局层拿不到, 位域就按整个容器
    /// 排版 (实测 `cpp_buffer.sysp` g++=105 / dcc=108 的真身)。匿名位域要连
    /// 「不具名」一起存: 它不抬升记录对齐 (GCC `update_alignment_for_field`)。
    #[test]
    fn d193_sema_records_bitfield_widths() {
        let src = b"struct T { unsigned int a : 1; unsigned int b : 3; int : 4; unsigned char s; };\n";
        let mut p = crate::cpp::parser::CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        let mut sema = Sema::new();
        let r = sema.build_hir_from_decls(&decls);
        let rows: Vec<(String, Option<crate::cpp::abi_layout::BitFieldMeta>)> = sema
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.kind, CxxSymbolKind::Field))
            .map(|(i, s)| {
                (
                    s.name.clone(),
                    sema.bitfield_of(crate::cpp::sema::SymbolId(i)),
                )
            })
            .collect();
        r.unwrap_or_else(|e| panic!("build_hir 失败: {e}"));
        let want: Vec<(&str, Option<(u32, bool)>)> = vec![
            ("a", Some((1, true))),
            ("b", Some((3, true))),
            ("__bf_pad_1", Some((4, false))),
            ("s", None),
        ];
        for (name, w) in want {
            let found = rows
                .iter()
                .find(|(n, _)| *n == name)
                .unwrap_or_else(|| panic!("没有字段符号 {name}: {rows:?}"));
            assert_eq!(
                found.1.map(|m| (m.width, m.named)),
                w,
                "字段 {name} 的位域元信息"
            );
        }
    }


    // --- D175: 链接性三档模型 ([basic.link] => ELF `st_bind`) ---

    /// 跑 parser → sema 一遍, 返回本 TU 里**所有函数符号**的 (名字, 链接性)。
    ///
    /// 只收函数 kinds (`Function`/`Method`/`Constructor`/`Destructor`): 同名变量、
    /// 类、别名不参与链接性判断, 收进来只会把断言稀释成「碰巧命中一个非函数符号」。
    fn d175_fn_linkages(src: &str) -> Vec<(String, CxxLinkage)> {
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("hir build");
        sema.symbols()
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    CxxSymbolKind::Function
                        | CxxSymbolKind::Method
                        | CxxSymbolKind::Constructor
                        | CxxSymbolKind::Destructor
                )
            })
            .map(|s| (s.name.clone(), s.linkage))
            .collect()
    }

    /// 取 `name` 的链接性。
    ///
    /// 额外的「同名字符串必须给同一个答案」断言不是冗余: 声明与定义在 sema 里是
    /// **两个到达点** (类内声明 + 类外定义 / 头文件原型 + 实现里的定义), 两处各自
    /// `join` 之后必须收敛成一个值。若哪天 `join` 被换成「后到的覆盖先到的」,
    /// 这里会先翻红, 而不是等到链接期出现「同一函数在某些 TU 是 `T`、某些是 `W`」。
    fn d175_linkage_of(src: &str, name: &str) -> CxxLinkage {
        let all = d175_fn_linkages(src);
        let hits: Vec<_> = all
            .iter()
            .filter(|(n, _)| n == name)
            .cloned()
            .collect();
        assert!(
            !hits.is_empty(),
            "`{name}` 没有登记任何函数符号 (全表 {all:?}); 说明这条声明没有走到 \
             `build_function`/`build_constructor`, 链接性模型对它根本不生效"
        );
        let first = hits[0].1;
        for (n, l) in &hits {
            assert_eq!(
                *l, first,
                "同名函数符号 `{n}` 的链接性没收敛成一个值: {hits:?}"
            );
        }
        first
    }

    /// namespace 作用域的 `static` 函数必须是**内部**链接。
    ///
    /// 缺陷: `CppDecl::FreeFn` 的 `is_static` 走到 `native.rs` 就被丢掉, 符号一律
    /// 按默认 `External` 发强 `T`, 于是头文件里的 `static` helper 在每个 TU 各发
    /// 一份 —— 两只 TU 相链即 `multiple definition` (`scripts/dcc_link_gate.sh` G1
    /// 的原始失败形态)。
    /// 修法: `build_decl` 的 FreeFn 臂按 `CxxLinkage::from_decl(is_static, is_inline)`
    /// 算出链接性, 由 `build_function` 与符号上的旧值 `join` ([basic.link]/6)。
    /// 牙: 把 `from_decl(*is_static, ..)` 写回 `from_decl(false, ..)` 本断言即翻红。
    #[test]
    fn d175_static_free_function_is_internal() {
        assert_eq!(
            d175_linkage_of("static int helper(int x) { return x + 1; }", "helper"),
            CxxLinkage::Internal,
            "namespace 作用域的 `static` = 内部链接 ([basic.link]/3)"
        );
        // 对照臂同样重要: 「为了链得上全都发 weak」会把外部链接的函数也拖下水,
        // 那等于把 A 的调用接到 B 的实现上 (静默错值)。不写 `static` 必须仍是
        // `External` => 强 `T`。
        assert_eq!(
            d175_linkage_of("int not_static(int x) { return x + 1; }", "not_static"),
            CxxLinkage::External
        );
    }

    /// 显式 `inline` => 模糊链接; `static inline` => 仍然是内部链接。
    ///
    /// 牙点: 两者在链接名层**完全同形** (`compute_linkage_name` 只看命名空间前缀),
    /// 所以「`static inline` 退成 `Vague`」是不可能从名字反推出来的判据 —— 只有
    /// 声明层把两位说明符分开登记才不会弄错。
    #[test]
    fn d175_inline_is_vague_but_static_inline_stays_internal() {
        assert_eq!(
            d175_linkage_of("inline int vague(int y) { return y * 2; }", "vague"),
            CxxLinkage::Vague,
            "显式 `inline` = 模糊链接 ([dcl.fct.spec]/4)"
        );
        assert_eq!(
            d175_linkage_of(
                "static inline int both(int x) { return x + 1; }",
                "both"
            ),
            CxxLinkage::Internal,
            "`static inline` 里内部链接优先 ([basic.link]/6: 任一声明写 `static`, \
             整个名字就是内部链接, 哪怕别处写成 `inline`)"
        );
    }

    /// 类体内写出的成员定义**隐式** inline => 模糊链接; 类体外的定义不是。
    ///
    /// 缺陷: 成员函数的链接性过去只能靠发射端「是不是成员」猜 (`is_weak: is_member`),
    /// 于是类体外定义的成员 (g++ 发 `T`) 被错误地发成 weak; 反过来构造/析构的
    /// C1/C2 变体走 `build_constructor`/`emit_dtor_base_variant` 的 `add_symbol`
    /// 捷径, 压根没读链接性, 类体内定义的构造在两个 TU 各发一份强符号。
    /// 修法: `parser::inject_class_name` 给类体内定义打 `is_inline`
    /// ([class.member.functions]/1), sema 各登记点 (含 C1/C2/D1/D2 变体) 一律
    /// 把它并进符号。
    /// 牙: 撤 `inject_class_name` 的 `inline_of_definition` => `m` 变 `External`;
    /// 撤 `build_constructor` 的 join => `W`/`W_ctor_base` 变 `External`。
    #[test]
    fn d175_in_class_definition_is_implicitly_vague() {
        let src = "\
struct S {
  int m() { return 1; }      // 类体内定义 => 隐式 inline
  int dm();
};
int S::dm() { return 2; }    // 类体外定义 => 没有隐式 inline
struct W { int v; W() { v = 1; } };
";
        assert_eq!(
            d175_linkage_of(src, "m"),
            CxxLinkage::Vague,
            "类体内写出的成员定义隐式 inline ([class.member.functions]/1)"
        );
        assert_eq!(
            d175_linkage_of(src, "dm"),
            CxxLinkage::External,
            "类体外定义的成员只有显式 `inline` 才是模糊链接 —— g++ 实测类内 `W::m` \
             是 `W`, 类外 `S::dm` 是 `T`"
        );
        // 构造函数 (C1) 与它的基子对象变体 (C2) 是同一个实体的两个入口, 必须同值。
        assert_eq!(
            d175_linkage_of(src, "W"),
            CxxLinkage::Vague,
            "类体内定义的构造函数 = 隐式 inline"
        );
        assert_eq!(
            d175_linkage_of(src, "W_ctor_base"),
            CxxLinkage::Vague,
            "C2 变体必须由 `build_constructor` 把 C1 的链接性带过去 (它走 `add_symbol` \
             捷径, 不经 `build_function` 的 join)"
        );
    }

    /// `constexpr` / `consteval` 函数**隐式 inline** => 模糊链接 ([dcl.constexpr]/1)。
    #[test]
    fn d175_constexpr_function_is_implicitly_vague() {
        assert_eq!(
            d175_linkage_of("constexpr int cx(int x) { return x; }", "cx"),
            CxxLinkage::Vague,
            "`constexpr` 函数隐式 inline —— g++ 对命名空间作用域的 `constexpr int \
             cx(int)` 发的是 `W`"
        );
        assert_eq!(
            d175_linkage_of("consteval int ce(int x) { return x; }", "ce"),
            CxxLinkage::Vague,
            "`consteval` 同理"
        );
    }

    /// [basic.link]/6 的合并必须与到达顺序无关: 声明在前 / 定义在前同一个答案。
    #[test]
    fn d175_redeclaration_merges_linkage_in_both_orders() {
        // 顺序 A: `inline` 声明在前, 定义 (不写 inline) 在后。
        assert_eq!(
            d175_linkage_of("inline int f();\nint f() { return 1; }", "f"),
            CxxLinkage::Vague
        );
        // 顺序 B: 声明不写 inline, 定义写 —— 同一个实体, 同一个答案。
        assert_eq!(
            d175_linkage_of("int g();\ninline int g() { return 1; }", "g"),
            CxxLinkage::Vague
        );
        // 内部链接同样单调: 先 `static` 声明后普通定义, 不许把名字升回外部链接。
        assert_eq!(
            d175_linkage_of("static int h();\nint h() { return 1; }", "h"),
            CxxLinkage::Internal,
            "升级 internal -> external 是 [basic.link]/6 明令禁止的"
        );
        // 纯代数牙: `join` 必须是交换 + 幂等 + 吸收 (Internal > Vague > External),
        // 这样「先声明后定义」与「先定义后声明」在实现层就不可能给出不同结果。
        for a in [
            CxxLinkage::External,
            CxxLinkage::Vague,
            CxxLinkage::Internal,
        ] {
            for b in [
                CxxLinkage::External,
                CxxLinkage::Vague,
                CxxLinkage::Internal,
            ] {
                assert_eq!(a.join(b), b.join(a), "join 不满足交换律: {a:?} {b:?}");
                assert_eq!(a.join(a), a, "join 不满足幂等: {a:?}");
                if a == CxxLinkage::Internal || b == CxxLinkage::Internal {
                    assert_eq!(a.join(b), CxxLinkage::Internal, "Internal 必须吸收");
                }
            }
        }
    }

    /// [basic.link]/5: 匿名命名空间里的名字是内部链接。
    #[test]
    fn d175_anonymous_namespace_member_is_internal() {
        assert_eq!(
            d175_linkage_of("namespace { int anon_fn() { return 1; } }", "anon_fn"),
            CxxLinkage::Internal,
            "匿名命名空间 = 内部链接, 由 `unnamed_namespace_linkage` 提供, \
             与声明自带的 `static`/`inline` 取 join"
        );
    }

    /// `extern "C"` 块里的声明同样要走链接性判据 (libcpp/glibc 头大量使用)。
    #[test]
    fn d175_extern_c_block_inline_is_vague() {
        assert_eq!(
            d175_linkage_of(
                "extern \"C\" { inline int ec_vague(int x) { return x; } }",
                "ec_vague"
            ),
            CxxLinkage::Vague
        );
        assert_eq!(
            d175_linkage_of(
                "extern \"C\" { static int ec_internal(int x) { return x; } }",
                "ec_internal"
            ),
            CxxLinkage::Internal
        );
    }

    // --- D87: 所指 cv 进类型后的决策表 (纯函数直测) ---

    fn d87_cls() -> CxxType {
        CxxType::Class(ClassId(1))
    }

    /// 只差所指 const 的实参/形参对必须是 `Qualify`, 不是 `Exact` —— 过去两者
    /// 在类型里根本没有区别, 重载只按声明顺序选。
    #[test]
    fn d87_rank_param_arg_separates_exact_from_qualify() {
        let s = d87_cls();
        let nonconst_p = CxxType::ptr(Box::new(s.clone()));
        let const_p = CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone()));
        // 同一个类型 = Exact。
        assert_eq!(rank_param_arg(&nonconst_p, &nonconst_p, false), ParamArgRank::Exact);
        assert_eq!(rank_param_arg(&const_p, &const_p, false), ParamArgRank::Exact);
        // 形参多一层 const = 标准隐式转换 ([conv.qual]), 单独成档。
        assert_eq!(rank_param_arg(&const_p, &nonconst_p, false), ParamArgRank::Qualify);
        // 反方向 (形参丢 const) 不在这一档里 —— 它仍是旧那个宽容回退。
        assert_eq!(rank_param_arg(&nonconst_p, &const_p, false), ParamArgRank::Inexact);
        // 叶子不同的两个指针不得冒充「只差 cv」。
        let i = CxxType::Integer {
            bits: 32,
            signed: false,
        };
        let ci = CxxType::ptr_cv(CvBits::CONST, Box::new(i));
        assert_eq!(rank_param_arg(&ci, &const_p, false), ParamArgRank::Inexact);
    }

    /// 逐层都得判, 而且 [conv.qual] 的加法是「从外往里连片」的: 某层没加, 更深
    /// 的不许再加。两侧期望值都拿 g++ 对过 (`qconv1.cpp` / `qconv2.cpp`)。
    #[test]
    fn d87_cv_only_added_walks_each_pointer_layer() {
        let s = d87_cls();
        let pp = CxxType::ptr(Box::new(CxxType::ptr(Box::new(s.clone())))); // S**
                                                                            // `S** -> S* const*`: 加在最外层所指的那个指针上 —— g++ 合法。
        assert!(cv_only_added(
            &CxxType::ptr_cv(CvBits::CONST, Box::new(CxxType::ptr(Box::new(s.clone())))),
            &pp
        ));
        // `S** -> const S**`: 只往第 2 层加, 外层没加 —— g++ 报 invalid conversion。
        assert!(!cv_only_added(
            &CxxType::ptr(Box::new(CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone())))),
            &pp
        ));
        // 连片往上加两层 (`S** -> const S* const*`) 合法。
        assert!(cv_only_added(
            &CxxType::ptr_cv(
                CvBits::CONST,
                Box::new(CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone())))
            ),
            &pp
        ));
        // 内层本来就 const, 只往外层加 —— 合法且不退已有 const。
        assert!(cv_only_added(
            &CxxType::ptr_cv(
                CvBits::CONST,
                Box::new(CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone())))
            ),
            &CxxType::ptr(Box::new(CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone()))))
        ));
        // 反方向 = 剥 cv, 不是这一档。
        assert!(!cv_only_added(
            &CxxType::ptr(Box::new(s.clone())),
            &CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone()))
        ));
        // 叶子必须逐字相等: 指针对不同的类不能冒充只差 cv。
        assert!(!cv_only_added(
            &CxxType::ptr_cv(CvBits::CONST, Box::new(d87_cls())),
            &CxxType::ptr(Box::new(CxxType::Class(ClassId(2))))
        ));
        // 引用层同样参与 (只差所引对象的 const)。
        assert!(cv_only_added(
            &CxxType::lref_cv(CvBits::CONST, Box::new(s.clone())),
            &CxxType::lref(Box::new(s.clone()))
        ));
    }

    /// 整条形参序列的等级 = 最差那一档; 元数不同不走本表 (元数回退由调用点管)。
    #[test]
    fn d87_rank_candidate_params_takes_the_worst_param_and_arity() {
        let s = d87_cls();
        let const_p = CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone()));
        let plain_p = CxxType::ptr(Box::new(s.clone()));
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        assert_eq!(
            rank_candidate_params(
                &[plain_p.clone(), const_p.clone()],
                &[plain_p.clone(), plain_p.clone()],
                &[false, false]
            ),
            ParamArgRank::Qualify
        );
        // 任一元不是 Exact/Qualify 就把整条拖到 Inexact。
        assert_eq!(
            rank_candidate_params(
                &[const_p.clone(), plain_p.clone()],
                &[plain_p.clone(), i.clone()],
                &[false, false]
            ),
            ParamArgRank::Inexact
        );
        assert_eq!(
            rank_candidate_params(&[plain_p.clone()], &[i.clone()], &[false]),
            ParamArgRank::Inexact
        );
        assert_eq!(rank_candidate_params(&[plain_p.clone()], &[], &[]), ParamArgRank::Inexact);
        assert_eq!(
            rank_candidate_params(
                &[plain_p.clone(), const_p.clone()],
                &[plain_p.clone(), const_p.clone()],
                &[false, false]
            ),
            ParamArgRank::Exact
        );
    }

    // --- D131: 值类别进重载决议后的双象限 (纯函数直测) ---

    /// 类**左值**实参绑同类型左值引用形参 (`T(const T&)` 拷贝) 是 identity = Exact;
    /// 这正是修复前掉进 `Inexact`、被同元数标量候选按声明顺序抢先的那一格。
    /// 但**右值**实参不许走这一格 (要留给移动, 否则浅拷贝 double-free)。
    #[test]
    fn d131_lvalue_arg_binds_lref_param_as_exact_only_for_lvalue() {
        let obj = d87_cls();
        let const_lref = CxxType::lref_cv(CvBits::CONST, Box::new(obj.clone())); // const T&
        let lref = CxxType::lref(Box::new(obj.clone())); // T&
                                                         // 左值实参: `const T&` 与 `T&` 都是 identity (Exact)。
        assert_eq!(rank_param_arg(&const_lref, &obj, true), ParamArgRank::Exact);
        assert_eq!(rank_param_arg(&lref, &obj, true), ParamArgRank::Exact);
        // 右值实参: 左值引用形参不接 (退到 Inexact), 把机会让给右值引用臂。
        assert_eq!(rank_param_arg(&const_lref, &obj, false), ParamArgRank::Inexact);
        assert_eq!(rank_param_arg(&lref, &obj, false), ParamArgRank::Inexact);
    }

    /// 类**右值**实参绑 `T&&` (移动) 是 identity = Exact; 左值实参绝不能绑 `T&&`。
    /// 这一臂与上一臂互斥, 保证「右值 → 移动」仍赢「右值 → 拷贝」(拷贝只在左值臂 fire)。
    #[test]
    fn d131_rvalue_arg_binds_rref_param_as_exact_only_for_rvalue() {
        let obj = d87_cls();
        let rref = CxxType::rref(Box::new(obj.clone())); // T&&
        assert_eq!(rank_param_arg(&rref, &obj, false), ParamArgRank::Exact);
        assert_eq!(rank_param_arg(&rref, &obj, true), ParamArgRank::Inexact);
    }

    /// 整条候选序列: 对类**右值**实参, 拷贝 (`const T&`) 与移动 (`T&&`) 都在集合里时,
    /// 两者各自单测虽都能拿 Exact, 但拷贝那格要求 `a_is_lvalue=true` —— 右值下拷贝拿
    /// `Inexact`、移动拿 `Exact`, 于是移动胜出 (修复前的朴素单臂修法会翻转这一结论)。
    /// 标量候选 (`int`) 对类实参恒 `Inexact`, 不参与抢先。
    #[test]
    fn d131_copy_vs_move_vs_scalar_ranks_by_value_category() {
        let obj = d87_cls();
        let scalar = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let copy_p = CxxType::lref_cv(CvBits::CONST, Box::new(obj.clone()));
        let move_p = CxxType::rref(Box::new(obj.clone()));
        let i_p = scalar.clone();
        // 单实参: 左值 -> 拷贝 Exact、移动 Inexact、标量 Inexact。
        assert_eq!(
            rank_candidate_params(&[copy_p.clone()], &[obj.clone()], &[true]),
            ParamArgRank::Exact
        );
        assert_eq!(
            rank_candidate_params(&[move_p.clone()], &[obj.clone()], &[true]),
            ParamArgRank::Inexact
        );
        assert_eq!(
            rank_candidate_params(&[i_p.clone()], &[obj.clone()], &[true]),
            ParamArgRank::Inexact
        );
        // 单实参: 右值 -> 移动 Exact、拷贝 Inexact (互斥保证移动仍胜拷贝)。
        assert_eq!(
            rank_candidate_params(&[move_p.clone()], &[obj.clone()], &[false]),
            ParamArgRank::Exact
        );
        assert_eq!(
            rank_candidate_params(&[copy_p.clone()], &[obj.clone()], &[false]),
            ParamArgRank::Inexact
        );
    }

    /// `ref_binds_identity` 只认自己那一维引用形态, 且拒绝把引用实参再当对象实参。
    #[test]
    fn d131_ref_binds_identity_is_flavor_strict_and_rejects_ref_args() {
        let obj = d87_cls();
        let const_lref = CxxType::lref_cv(CvBits::CONST, Box::new(obj.clone()));
        let rref = CxxType::rref(Box::new(obj.clone()));
        // 左值引用形参只吃 want_lref=true, 右值引用只吃 want_lref=false。
        assert!(ref_binds_identity(&const_lref, &obj, true));
        assert!(!ref_binds_identity(&const_lref, &obj, false));
        assert!(ref_binds_identity(&rref, &obj, false));
        assert!(!ref_binds_identity(&rref, &obj, true));
        // 所指类型不同 (T vs U) 不是 identity。
        let other = CxxType::Class(ClassId(2));
        assert!(!ref_binds_identity(&const_lref, &other, true));
        // 实参本身是引用 (不该发生, 防御) -> 拒绝。
        assert!(!ref_binds_identity(&const_lref, &const_lref, true));
    }

    /// 第二消费边: `p->f()` 的 `this` const 性来自指针类型那一层的 `to_cv`,
    /// 而不是指针自身的 const。
    #[test]
    fn d87_denoted_object_is_const_reads_the_pointee_layer_only() {
        let s = d87_cls();
        assert!(denoted_object_is_const(&CxxType::ptr_cv(CvBits::CONST, Box::new(s.clone()))));
        assert!(!denoted_object_is_const(&CxxType::ptr(Box::new(s.clone()))));
        // 引用同理: `const S &` 所指是 const 对象。
        assert!(denoted_object_is_const(&CxxType::lref_cv(CvBits::CONST, Box::new(s.clone()))));
        // `S * const` (指针自身 const) 的所指仍是非 const 对象 —— 这一例就是
        // `q->f()` 必须选非 const 那一支的类型依据。
        let plain_p = CxxType::ptr(Box::new(s.clone()));
        assert!(!denoted_object_is_const(&CxxType::ptr_cv(CvBits::CONST, Box::new(plain_p))));
        // 两层指针: 那一层所指还是个指针 → 不能把它的 const 算到类对象头上。
        assert!(!denoted_object_is_const(&CxxType::ptr_cv(
            CvBits::CONST,
            Box::new(CxxType::ptr(Box::new(s.clone())))
        )));
        // 非指针/引用类型不是本谓词的责任。
        assert!(!denoted_object_is_const(&s));
    }

    // --- D69: 带指针 declarator 的 `auto` 类型推导 (纯函数直测) ---

    #[test]
    fn d69_auto_leaf_ptr_depth_counts_pointer_wrapper() {
        // `auto *p` → Pointer(Auto) 被本臂接管, k=1
        assert_eq!(
            Sema::auto_leaf_ptr_depth(&MangleType::ptr(Box::new(MangleType::Auto))),
            Some(1)
        );
        // `auto **pp` → Pointer(Pointer(Auto)), k=2
        assert_eq!(
            Sema::auto_leaf_ptr_depth(&MangleType::ptr(Box::new(MangleType::ptr(Box::new(
                MangleType::Auto
            ))))),
            Some(2)
        );
        // DecltypeAuto 叶子同样计数
        assert_eq!(
            Sema::auto_leaf_ptr_depth(&MangleType::ptr(Box::new(MangleType::DecltypeAuto))),
            Some(1)
        );
    }

    #[test]
    fn d69_auto_leaf_ptr_depth_leaves_bare_and_non_pointer_alone() {
        // 裸 Auto 由 LocalVar 专用臂处理, 谓词返回 None (不重复接管)
        assert_eq!(Sema::auto_leaf_ptr_depth(&MangleType::Auto), None);
        // 叶子不是 Auto → None (交给 convert_type, 维持既有正确路径)
        assert_eq!(Sema::auto_leaf_ptr_depth(&MangleType::ptr(Box::new(MangleType::Int))), None);
        // 引用修饰 (面积实测 0) 不由本臂接管 → None, 行为不劣化
        assert_eq!(Sema::auto_leaf_ptr_depth(&MangleType::lref(Box::new(MangleType::Auto))), None);
    }

    #[test]
    fn d69_auto_deduce_ptr_ty_decays_array_and_checks_layers() {
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let ip = CxxType::ptr(Box::new(i.clone()));
        // 指针初值配 `auto *`: decay 后即变量类型
        assert_eq!(Sema::auto_deduce_ptr_ty(&ip, 1), Some(ip.clone()));
        // 数组初值 decay 成元素指针: `auto *p = arr[4]` → int*
        let arr = CxxType::Array(Box::new(i.clone()), Some(4));
        assert_eq!(Sema::auto_deduce_ptr_ty(&arr, 1), Some(ip.clone()));
        // 多指针: `auto **q` 配 int**
        let ipp = CxxType::ptr(Box::new(ip.clone()));
        assert_eq!(Sema::auto_deduce_ptr_ty(&ipp, 2), Some(ipp.clone()));
    }

    #[test]
    fn d69_auto_deduce_ptr_ty_rejects_insufficient_pointer_layers() {
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        // 反护栏: 非指针初值配 `auto *` → None (调用点干净拒绝, 绝不静默给错类型)
        assert_eq!(Sema::auto_deduce_ptr_ty(&i, 1), None);
        let ip = CxxType::ptr(Box::new(i.clone()));
        // 只 1 层指针却配 `auto **` → None
        assert_eq!(Sema::auto_deduce_ptr_ty(&ip, 2), None);
    }

    // --- D73: 类内嵌 tag 的前向注册 (register_classes_deep 镜像 namespace 递归类体) ---

    #[test]
    fn d73_register_classes_deep_forward_registers_nested_class() {
        // 复现 libcpp `mkdeps.cc` 的形状: `class mkdeps { struct velt {...}; }`。
        // 此前前向注册遍只对 **namespace** 递归登记嵌套 tag, 漏了类体, 于是
        // native Step 0 产出、按模板锚点排在包围类之前的合成实例类字段
        // `velt` / `mkdeps::velt` 查不到 → `unknown class type`。
        let mut sema = Sema::new();
        let nested = CppDecl::Class(ClassDecl {
            name: "velt".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: Vec::new(),
            members: Vec::new(),
            member_access: Vec::new(),
        });
        let outer = CppDecl::Class(ClassDecl {
            name: "mkdeps".to_string(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            bases: Vec::new(),
            members: vec![nested],
            member_access: Vec::new(),
        });
        sema.register_classes_deep(std::slice::from_ref(&outer));

        // (1) 嵌套 tag 的短名符号应在前向遍就被登记 (撤销递归时本断言翻红)。
        let velt = sema
            .symbols()
            .iter()
            .find(|s| s.name == "velt" && matches!(s.kind, CxxSymbolKind::Class))
            .expect("类内嵌 tag 应在前向遍登记");
        let velt_id = velt.id;

        // (2) 限定名应正确推出 `mkdeps::velt` —— 第二遍 `find_forward_class_symbol`
        //     据此精确复用同一占位符号, 且不同 owner 的同名嵌套类型不会混淆。
        assert_eq!(sema.qualified_class_name(ClassId(velt_id.0)), "mkdeps::velt");

        // (3) 反护栏: 前向遍**不得**给包围类 push class_scope。否则第二遍占位
        //     复用被扰动, 且裸名会在普通查找里命中未构建的前向壳, 把按值嵌套类
        //     用法从「已能编译」退化成 `invalid use of incomplete type` (实测
        //     cpp_abi 夹具 `access_legitimate_privates` 的 `Inner2` 因此翻红)。
        let mkdeps_id = sema
            .symbols()
            .iter()
            .find(|s| s.name == "mkdeps" && matches!(s.kind, CxxSymbolKind::Class))
            .expect("包围类应被前向登记")
            .id;
        assert!(
            sema.class_scope(ClassId(mkdeps_id.0)).is_none(),
            "前向遍不应给包围类建 class_scope"
        );

        // (4) 反护栏: 嵌套 tag 不得泄漏进包围类**之外**的可见作用域链 —— 全局
        //     普通查找不应命中这枚前向壳 (限定名解析的按尾段兜底另走 self.symbols
        //     扫描, 与此无关)。
        let leaked = sema
            .lookup_unqualified("velt")
            .into_iter()
            .any(|id| id.0 == velt_id.0);
        assert!(!leaked, "内嵌 tag 不应在全局普通查找里命中");
    }

    // --- D117: 顶层具名枚举类型的前向注册 (register_enums_deep 镜像 register_classes_deep) ---

    #[test]
    fn d117_register_enums_deep_forward_registers_enum_type_only() {
        // 复现 GCC `mem-stats-traits.h` 的 `enum mem_alloc_origin {...}`: 它被 native
        // Step 0 按模板锚点合成的实例类字段引用, 实例类在 all_decls 里排到枚举声明
        // 之前, 第二遍 `build_decl` 处理实例类时 `convert_type` 需要枚举类型已登记。
        let mut sema = Sema::new();
        let e = CppDecl::Enum {
            name: "mem_alloc_origin".to_string(),
            scoped: false,
            underlying: None,
            variants: vec![("GGC_ORIGIN".to_string(), None)],
        };
        sema.register_enums_deep(std::slice::from_ref(&e));

        // (1) 枚举**类型**符号应在前向遍就被登记, 且带正确的底层整数类型 (默认 int)。
        let sym = sema
            .symbols()
            .iter()
            .find(|s| s.name == "mem_alloc_origin" && matches!(s.kind, CxxSymbolKind::Enum))
            .expect("具名枚举类型应在前向遍登记");
        assert!(matches!(
            sym.ty,
            CxxType::Integer {
                bits: 32,
                signed: true
            }
        ));

        // (2) 反护栏: 前向遍**不得**登记枚举常量 —— 常量值仍由第二遍 `register_enum`
        //     逐条登记, 前向抢登记会造成重复常量符号。
        assert!(!sema.symbols().iter().any(|s| s.name == "GGC_ORIGIN"), "前向遍不应登记枚举常量");

        // (3) 幂等: 再跑一遍不得新增同名 Enum 符号 (否则 `resolve_enum_symbol` 全局
        //     回退见多枚候选判歧义, 反把类型解析退回 unknown class type)。
        sema.register_enums_deep(std::slice::from_ref(&e));
        assert_eq!(
            sema.symbols()
                .iter()
                .filter(|s| s.name == "mem_alloc_origin" && matches!(s.kind, CxxSymbolKind::Enum))
                .count(),
            1,
            "前向登记应幂等"
        );
    }

    #[test]
    fn d117_register_enum_reuses_forward_symbol_no_duplicate() {
        // 端到端复用牙: `build_hir_from_decls` 内部先跑 `register_enums_deep` (前向 1 枚
        // Enum 符号), 再由 pass2 `build_decl::Enum` 调 `register_enum` —— 后者必须**复用**
        // 同名符号而非再 add 一枚。撤销 `register_enum` 的复用臂, 本断言即翻成 2。
        let mut sema = Sema::new();
        let e = CppDecl::Enum {
            name: "Kind".to_string(),
            scoped: false,
            underlying: None,
            variants: vec![("A".to_string(), None), ("B".to_string(), None)],
        };
        sema.build_hir_from_decls(std::slice::from_ref(&e))
            .expect("hir build");
        assert_eq!(
            sema.symbols()
                .iter()
                .filter(|s| s.name == "Kind" && matches!(s.kind, CxxSymbolKind::Enum))
                .count(),
            1,
            "枚举类型符号应被复用, 不得重复登记"
        );
        // 枚举常量仍逐条登记。
        assert!(sema
            .symbols()
            .iter()
            .any(|s| s.name == "A" && matches!(s.kind, CxxSymbolKind::EnumConstant)));
    }

    #[test]
    fn d117_same_named_enum_in_inner_scope_does_not_corrupt_outer() {
        // Blocker 复现 (f9 CodeReview): 顶层 `enum E : unsigned char` 与类内 `enum E`
        // 同名是合法遮蔽。若 `register_enum` 的复用臂走**非限定外走**
        // (`lookup_unqualified` 沿作用域链向外 + 基类回退), 处理类内 `E` 时会命中
        // **外层** `E`、把类内隐式 int 的底层写进外层符号 (`unsigned char` 8 位 →
        // `int` 32 位 = 静默错值), 且内层 `E` 在自己作用域一个符号都不登记。
        // 修法 = 复用只在 `current_scope` 查。撤该臂 (换回 lookup_unqualified) 本断言即翻红。
        let src = "\
enum E : unsigned char { GA };
struct S { enum E { SA } e; };
struct U { E m; };
";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("hir build");

        // 两枚同名 Enum 各在自己的作用域: 外层 unsigned char(8,false) + 类内 int(32,true)。
        let enums: Vec<_> = sema
            .symbols()
            .iter()
            .filter(|s| s.name == "E" && matches!(s.kind, CxxSymbolKind::Enum))
            .collect();
        assert_eq!(enums.len(), 2, "外层与类内同名 enum 应各自登记, 不得合并/不得向外覆写");
        assert!(
            enums.iter().any(|s| matches!(
                s.ty,
                CxxType::Integer {
                    bits: 8,
                    signed: false
                }
            )),
            "顶层 `enum E : unsigned char` 的底层宽度不得被类内同名枚举改写"
        );
        assert!(
            enums.iter().any(|s| matches!(
                s.ty,
                CxxType::Integer {
                    bits: 32,
                    signed: true
                }
            )),
            "类内 `enum E` 默认 int 应登记在自己的类作用域"
        );
        // 消费点 `struct U { E m; }` 用的是**外层** E → 8 位 unsigned (布局代理)。
        let m = sema
            .symbols()
            .iter()
            .find(|s| s.name == "m")
            .expect("field m");
        assert!(
            matches!(
                m.ty,
                CxxType::Integer {
                    bits: 8,
                    signed: false
                }
            ),
            "U::m 应按外层 E 的 unsigned char 布局, 不得被类内同名枚举污染成 int"
        );
    }

    // --- D99 红线护栏: 整型 typedef 别名不得前向登记 (裸标量宽度歧义) ---

    #[test]
    fn d99_bare_scalar_typedef_alias_is_not_forwardable() {
        // D133 曾试图把裸内建标量目标 (hashval_t = unsigned int) 纳入前向白名单,
        // 实测证否: 前向登记 `std::size_t`(unsigned long) 会让全局 `extern "C"` `::fread`
        // 的 `size_t` 形参在引用 mangle 路径退化回内置默认 `unsigned int`, 产出
        // `fread_Pvjj`(应 `fread_Pvmm`), 破坏 D99 红线 (4 枚交叉夹具链接回归)。
        // 故裸标量目标**必须**维持第二遍, 不得进 `alias_target_is_forwardable`。
        for bare in [
            MangleType::Uint,
            MangleType::Ulong,
            MangleType::Int,
            MangleType::LongLong,
            MangleType::Uchar,
            MangleType::Bool,
            MangleType::Double,
        ] {
            assert!(
                !Sema::alias_target_is_forwardable(&bare),
                "裸内建标量目标不得前向登记 (D99 宽度歧义护栏)"
            );
        }
        // 未展开宏名 / 依赖名 `Class(_)` 同样排除 (`typedef __SIZE_TYPE__ size_t;` 族)。
        assert!(!Sema::alias_target_is_forwardable(&MangleType::Class(
            "__SIZE_TYPE__".to_string()
        )));
    }

    #[test]
    fn d99_int_typedef_alias_is_not_forward_registered() {
        // 直调前向遍 `register_aliases_deep`: 整型 typedef **不得**在 pass2 之前被登记
        // (维持第二遍原路径, 规避 `size_t` 宽度抢绑的 D99 回归)。若误恢复裸标量白名单支,
        // 本断言翻红 = 重新引入 D99 回归。
        let src = "\
typedef unsigned int hashval_t;
typedef unsigned long wide_t;
";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.register_aliases_deep(&decls);
        for name in ["hashval_t", "wide_t"] {
            assert!(
                sema.symbols()
                    .iter()
                    .find(|s| s.name == name && matches!(s.kind, CxxSymbolKind::TypeAlias))
                    .is_none(),
                "整型 typedef 不得被前向遍登记 (D99 护栏: 维持第二遍)"
            );
        }
    }

    // --- D134: enum 底层整型 typedef 别名解析到具体宽度 (静默错值修复) ---

    #[test]
    fn d134_enum_underlying_int_typedef_alias_resolves_concrete_width() {
        // 根因: `type_name_to_cxx_type` 具名分支过去只认 Class, 整型 typedef 别名
        // (`typedef unsigned char u8;`) 落 Err → `enum_underlying_type` 退化默认 signed
        // int(4) —— sizeof / 字段布局静默算错 (红线)。跑完整 pass2 (typedef 别名 +
        // enum 按声明顺序都在 build_decl 登记), 断言各 Enum 符号携带**具体**底层宽度。
        // 撤销 type_name_to_cxx_type 的 TypeAlias 解析臂 → 全部退回 Integer{32,signed}
        // → 本断言精确翻红。
        let src = "\
typedef unsigned char  u8;
typedef signed short   i16;
typedef unsigned long  u64;
enum EA : u8  { A0, A1 };
enum EB : i16 { B0, B1 };
enum EC : u64 { C0, C1 };
";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("build");
        let want: [(&str, u16, bool); 3] = [("EA", 8, false), ("EB", 16, true), ("EC", 64, false)];
        for (name, bits, signed) in want {
            let e = sema
                .symbols()
                .iter()
                .find(|s| s.name == name && matches!(s.kind, CxxSymbolKind::Enum))
                .unwrap_or_else(|| panic!("{name} 应登记为 Enum 符号"));
            match e.ty {
                CxxType::Integer {
                    bits: actual_bits,
                    signed: actual_signed,
                } => assert_eq!(
                    (actual_bits, actual_signed),
                    (bits, signed),
                    "{name} 底层应为 (bits={bits}, signed={signed}), 实得 ({actual_bits},{actual_signed})"
                ),
                ref other => panic!("{name} 底层应为 Integer, 实得 {other:?}"),
            }
        }
    }

    // --- D79: 一元 `*` / `->` 的基数穿过引用 (纯谓词直测) ---

    #[test]
    fn d79_classify_deref_base_passes_through_one_reference_layer() {
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let ip = CxxType::ptr(Box::new(i.clone()));
        // libcpp `line-map.cc:2246` 的真实形状: `operator[]` 返回 `T * const &`,
        // 外层再对它一元 `*` —— 剥一层引用后按指针归类, 结果是 `T`。
        assert_eq!(
            classify_deref_base(&CxxType::lref(Box::new(ip.clone()))),
            DerefBase::Pointer(i.clone())
        );
        // 右值引用同经此臂 (`*std::move(rp)`)
        assert_eq!(
            classify_deref_base(&CxxType::rref(Box::new(ip.clone()))),
            DerefBase::Pointer(i.clone())
        );
        // 引用到数组: 剥一层后仍走衰减臂 (`H (*rp)[4]` 上的 `*rp` 等价 `(*rp)[0]`)
        assert_eq!(
            classify_deref_base(&CxxType::lref(Box::new(CxxType::Array(
                Box::new(i.clone()),
                Some(4)
            )))),
            DerefBase::Array(i.clone())
        );
    }

    #[test]
    fn d79_classify_deref_base_leaves_plain_bases_untouched() {
        // 本站只允许把「被拒」变「放行」: 普通指针 / 数组的既有分类必须逐字不变。
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let ip = CxxType::ptr(Box::new(i.clone()));
        assert_eq!(classify_deref_base(&ip), DerefBase::Pointer(i.clone()));
        assert_eq!(
            classify_deref_base(&CxxType::Array(Box::new(i.clone()), Some(4))),
            DerefBase::Array(i.clone())
        );
        // 二级指针只剥一层, 结果仍是 `H *` (对应夹具的 `**rp` 需两次间接)
        let ipp = CxxType::ptr(Box::new(ip.clone()));
        assert_eq!(classify_deref_base(&ipp), DerefBase::Pointer(ip));
    }

    #[test]
    fn d79_classify_deref_base_rejects_non_pointer_referents() {
        // 反护栏: 引用到**类**不是指针, `H &hr; *hr;` 仍是非法 C++, 不得被
        // 「剥一层」顺手放行 —— 放行会发射一次整个类大小的载入, 是静默错值。
        let h = CxxType::Class(ClassId(7));
        assert_eq!(
            classify_deref_base(&CxxType::lref(Box::new(h.clone()))),
            DerefBase::NotDereferenceable
        );
        // 标量引用同理 (`int &r; *r;`)
        assert_eq!(
            classify_deref_base(&CxxType::lref(Box::new(CxxType::Integer {
                bits: 32,
                signed: true
            }))),
            DerefBase::NotDereferenceable
        );
        // 本体既不是指针也不是数组
        assert_eq!(classify_deref_base(&h), DerefBase::NotDereferenceable);
    }

    #[test]
    fn d79_classify_deref_base_strips_exactly_one_layer() {
        // [dcl.ref]/9 的引用折叠保证 HIR 里不会出现两层引用, 所以谓词只剥一层。
        // 这条把规则钉死: 若哪天类型记账不诚实 (§0.3 D82 的 `int *&b = a;`) 产出了
        // 双层引用, 必须落到干净拒绝, 而不是「剥到底」悄悄改变间接次数。
        let i = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let ip = CxxType::ptr(Box::new(i.clone()));
        assert_eq!(
            classify_deref_base(&CxxType::lref(Box::new(CxxType::lref(Box::new(ip))))),
            DerefBase::NotDereferenceable
        );
    }

    #[test]
    fn sema_starts_with_global_scope() {
        let sema = Sema::new();
        assert_eq!(sema.current_scope(), sema.global_scope());
    }

    #[test]
    fn overload_set_lookup_returns_all_candidates() {
        // Section 7.1: overload resolution - 同名重载函数构成 overload set,
        // lookup 必须返回全部候选，供调用点按实参挑选。
        let mut sema = Sema::new();
        let fn_ty = |n: usize| CxxType::Function {
            ret: Box::new(CxxType::Void),
            params: vec![
                CxxType::Integer {
                    bits: 32,
                    signed: true,
                };
                n
            ],
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        let f0 = sema.add_symbol("f".into(), CxxSymbolKind::Function, fn_ty(0), Access::Public);
        let f1 = sema.add_symbol("f".into(), CxxSymbolKind::Function, fn_ty(1), Access::Public);
        let f2 = sema.add_symbol("f".into(), CxxSymbolKind::Function, fn_ty(2), Access::Public);
        let set = sema.lookup_unqualified("f");
        // overload set 包含 3 个候选，且按声明顺序排列
        assert_eq!(set.len(), 3);
        assert_eq!(set, vec![f0, f1, f2]);
        // 候选函数签名参数个数可区分 (arity 匹配的依据)
        let arities: Vec<usize> = set
            .iter()
            .map(|&id| match sema.get_symbol(id).unwrap().ty.clone() {
                CxxType::Function { params, .. } => params.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(arities, vec![0, 1, 2]);
    }

    // === D67: C 风格变参在类型层的真形 ===

    /// 按名字取函数符号的 `CxxType` (找不到直接 panic, 免得测试静默空跑)。
    fn fn_ty_named(sema: &Sema, name: &str) -> CxxType {
        sema.lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(sema.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Function)))
            .and_then(|id| sema.get_symbol(id).map(|s| s.ty.clone()))
            .unwrap_or_else(|| panic!("函数 '{}' 未登记为 Function 符号", name))
    }

    /// 从源文本把 `...` 追到 `CxxType::Ellipsis`: 它必须是一个**类型事实**,
    /// 否则调用点只能按函数名查表 (native 管线连外部原型都不发, 名字表恒空)。
    #[test]
    fn c_style_ellipsis_reaches_the_type_layer() {
        let sema = build_sema_from_src(
            "extern \"C\" int vf(const char *fmt, ...);\n\
             extern \"C\" int zero();\n\
             extern \"C\" int one(float f);\n",
        );
        let params_of = |ty: &CxxType| match ty {
            CxxType::Function { params, .. } => params.clone(),
            other => panic!("期望函数类型, 实得 {:?}", other),
        };

        // `vf`: 真形是「1 个固定形参 + `...`」
        let vf = fn_ty_named(&sema, "vf");
        let p = params_of(&vf);
        assert!(
            params_end_with_ellipsis(&p),
            "`const char*, ...` 的 `...` 必须在类型层可见, 实得 {:?}",
            p
        );
        assert_eq!(fixed_param_count(&p), 1, "`...` 不占形参位");
        assert!(vf.is_variadic_fn());

        // `zero()`: 旧写法 `is_variadic = params.is_empty()` 会把**不是**变参的它
        // 判成变参 (float 实参被错误促升)。现在按真形判, 反向也要钉住。
        let zero = fn_ty_named(&sema, "zero");
        let p = params_of(&zero);
        assert_eq!(fixed_param_count(&p), 0, "零形参原型的固定形参数是 0");
        assert!(!params_end_with_ellipsis(&p), "零形参 != 变参");
        assert!(!zero.is_variadic_fn());

        // `one(float)`: 有形参、非变参 —— 旧写法的另一个判反方向。
        let one = fn_ty_named(&sema, "one");
        assert!(!one.is_variadic_fn(), "单形参非变参函数不得被判成变参");
        assert_eq!(fixed_param_count(&params_of(&one)), 1);
    }

    /// `...` 的判据形状: 只认**末尾**、`Void` 不等于 `Ellipsis`、指针/引用穿透。
    #[test]
    fn variadic_predicate_shapes() {
        let f = |params: Vec<CxxType>| CxxType::Function {
            ret: Box::new(CxxType::Void),
            params,
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        let i32ty = || CxxType::Integer {
            bits: 32,
            signed: true,
        };

        // 末尾 `...`
        let tail = f(vec![i32ty(), CxxType::Ellipsis]);
        assert!(tail.is_variadic_fn());
        assert_eq!(fixed_param_count(&[i32ty(), CxxType::Ellipsis]), 1);
        // 只有 `...` (无固定形参) 也是变参, 且固定数 = 0
        assert!(f(vec![CxxType::Ellipsis]).is_variadic_fn());
        assert_eq!(fixed_param_count(&[CxxType::Ellipsis]), 0);
        // 中间的 `...` 不是变参标记 (规范里不可能出现, 但判据必须只看末尾)
        let mid = f(vec![i32ty(), CxxType::Ellipsis, i32ty()]);
        assert!(!mid.is_variadic_fn());
        // 旧的伪形参编码是「末尾一个 `Void`」: 它现在**不得**再被当成变参,
        // 否则 `void f(void)` 之类原型会白吃一次促升。
        let void_tail = f(vec![i32ty(), CxxType::Void]);
        assert!(!void_tail.is_variadic_fn(), "`Void` 形参不等于 `...`");
        assert_eq!(fixed_param_count(&[i32ty(), CxxType::Void]), 2);
        // 指针指向变参函数也算 (函数指针调用走同一条促升判据)
        assert!(CxxType::ptr(Box::new(tail.clone())).is_variadic_fn());
        assert!(CxxType::lref(Box::new(tail.clone())).is_variadic_fn());
        assert!(CxxType::rref(Box::new(tail)).is_variadic_fn());
        // 非函数类型一律不是变参
        assert!(!CxxType::Void.is_variadic_fn());
        assert!(!CxxType::Ellipsis.is_variadic_fn());
        assert!(!i32ty().is_variadic_fn());
    }

    // ===== G16: SFINAE Integration Tests =====

    #[test]
    fn test_sfinae_filter_helpers() {
        // Import and verify SFINAE filtering helpers work correctly
        use crate::cpp::feature_degrade::{is_sfinae_failure, SfinaeError};

        // Test that EnableIfFalse marks candidate as non-viable
        assert!(is_sfinae_failure(&SfinaeError::EnableIfFalse));

        // Test MissingTypeMember for ::type not existing
        assert!(is_sfinae_failure(&SfinaeError::MissingTypeMember));

        // Test SubstitutionFailed for failed type substitution
        assert!(is_sfinae_failure(&SfinaeError::SubstitutionFailed));

        // Regular errors should NOT be filtered as SFINAE failures
        assert!(!is_sfinae_failure(&SfinaeError::UnboundParam("x".to_string())));
        assert!(!is_sfinae_failure(&SfinaeError::TypeError("bad".to_string())));
        assert!(!is_sfinae_failure(&SfinaeError::Disabled("x".to_string())));
    }

    #[test]
    fn test_overload_resolution_with_sfinae_context() {
        // Test that we can create and manage SfinaeCtx for overload resolution
        use crate::cpp::feature_degrade::SfinaeCtx;

        let mut ctx = SfinaeCtx::new();
        ctx.bind("T".to_string(), "int".to_string());
        ctx.bind("U".to_string(), "char".to_string());

        assert_eq!(ctx.lookup("T"), Some("int".to_string()));
        assert_eq!(ctx.lookup("U"), Some("char".to_string()));
        assert_eq!(ctx.lookup("V"), None); // Unbound parameter
    }

    #[test]
    fn add_and_lookup_global_symbol() {
        let mut sema = Sema::new();
        let id = sema.add_symbol(
            "foo".into(),
            CxxSymbolKind::Function,
            CxxType::Function {
                ret: Box::new(CxxType::Void),
                params: vec![],
                is_const: false,
                is_volatile: false,
                ref_qual: None,
            },
            Access::Public,
        );
        let found = sema.lookup_unqualified("foo");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], id);
    }

    #[test]
    fn nested_scope_lookup() {
        let mut sema = Sema::new();
        sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Variable,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.push_scope(ScopeKind::Block);
        sema.add_symbol(
            "y".into(),
            CxxSymbolKind::Variable,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        // 内层能找到外层的 x
        assert_eq!(sema.lookup_unqualified("x").len(), 1);
        // 内层能找到 y
        assert_eq!(sema.lookup_unqualified("y").len(), 1);
        sema.pop_scope();
        // 外层找不到 y
        assert!(sema.lookup_unqualified("y").is_empty());
        // 外层还能找到 x
        assert_eq!(sema.lookup_unqualified("x").len(), 1);
    }

    #[test]
    fn register_class_creates_scope() {
        let mut sema = Sema::new();
        let (class_id, class_scope) = sema.register_class("Foo".into(), Access::Public, &[]);
        // 在类作用域添加成员
        let prev = sema.current_scope();
        sema.push_scope(ScopeKind::Class); // 模拟进入类体
        let _field = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Private,
        );
        sema.pop_scope();
        let _ = (class_id, class_scope, prev);
    }

    #[test]
    fn cxx_type_remove_reference() {
        let t = CxxType::lref(Box::new(CxxType::Integer {
            bits: 32,
            signed: true,
        }));
        assert!(matches!(
            t.remove_reference(),
            CxxType::Integer {
                bits: 32,
                signed: true
            }
        ));
        let t2 = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        assert_eq!(t2.remove_reference(), &t2);
    }

    #[test]
    fn build_hir_free_function() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Int,
            name: "add".into(),
            params: vec![("a".into(), MangleType::Int), ("b".into(), MangleType::Int)],
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::BinOp(
                    BinOpKind::Add,
                    Box::new(CppExpr::Ident("a".into())),
                    Box::new(CppExpr::Ident("b".into())),
                )))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
        }];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();
        assert_eq!(hir.top_level.len(), 1);
        assert_eq!(hir.functions.len(), 1);
        assert_eq!(hir.functions[0].params.len(), 2);
        assert_eq!(hir.bodies.len(), 1); // 函数体
    }

    #[test]
    fn build_hir_class_with_method() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Counter".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                CppDecl::MemberVar {
                    ty: MangleType::Int,
                    name: "value".into(),
                    align: Vec::new(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                    },
                CppDecl::MemberFn {
                    is_inline: false,
                    class: "Counter".into(),
                    ret: MangleType::Int,
                    name: "get".into(),
                    params: vec![],
                    body: CppBody {
                        stmts: vec![CppStmt::Return(Some(CppExpr::ThisMember("value".into())))],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_override: false,
                    is_final: false,
                    is_const: true,
                    is_noexcept: false,
                    is_volatile: false,
                    is_friend: false,
                    is_static: false,
                },
            ],
        })];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();

        // 顶层有一个类
        assert_eq!(hir.top_level.len(), 1);
        assert!(matches!(hir.top_level[0], HirTopLevelDecl::Class(_)));

        // 有一个方法函数
        assert_eq!(hir.functions.len(), 1);
        assert_eq!(hir.functions[0].params.len(), 0);
        assert_eq!(
            hir.functions[0].ret_ty,
            CxxType::Integer {
                bits: 32,
                signed: true
            }
        );
    }

    #[test]
    fn build_hir_constructor_and_destructor() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Foo".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Foo".into(),
                    params: vec![("v".into(), MangleType::Int)],
                    inits: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
                CppDecl::Dtor {
                    is_inline: false,
                    class: "Foo".into(),
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_defaulted: false,
                    is_noexcept: false,
                },
            ],
        })];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();
        // 构造 + 析构: 按 Itanium 每个非平凡构造/析构都发射两变体 ——
        // ctor 发射 C1(完整对象)+C2(基子对象), dtor 发射 D1(完整对象)+D2(基子对象)
        // (g++ 对独立带析构类同样产出 _ZN3FooD1Ev + _ZN3FooD2Ev, 已 nm 核实)。
        // 故 HIR 函数实体 = 2 (ctor 变体) + 2 (dtor 变体) = 4。
        assert_eq!(hir.functions.len(), 4);
    }

    // --- D74: 合成模板实例类的惰性成员函数体 (见 `deferred_instance_members`) ---

    /// 构造一个合成实例类 (名以 `__dcc_template_` 起), 其成员 `make` 按值返回
    /// 一个在**其之后**才定义的类类型 `velt`。按值返回类型要求 `velt` 完整
    /// (在 `build_function` 对**非纯声明**体才查), 而 `velt` 只在其自身 `build_decl`
    /// 里被标记完整。若体在实例锚点内联构建 → 查不完整 → 报错 (修复前形状);
    /// 体延到全部顶层声明后的 drain 构建 → `velt` 已完整 → 通过 (修复后)。
    ///
    /// D303: `used` 决定本 TU 有没有**调用** `make`。[temp.inst]/8 把「实例化一个
    /// 类」与「实例化它的成员定义」分成两件事, 只有被使用的体才需要构建, 所以
    /// D74 的「延到末尾再建」只对 `used = true` 有意义 —— `used = false` 时体根本
    /// 不建 (见 `d303_unused_instance_member_body_is_not_instantiated`)。
    fn d74_synthetic_instance_returning_later_class(used: bool) -> Vec<CppDecl> {
        let inst = CppDecl::Class(ClassDecl {
            name: "__dcc_template_vec_velt".into(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![CppDecl::MemberFn {
                is_inline: false,
                class: "__dcc_template_vec_velt".into(),
                ret: MangleType::Class("velt".into()),
                name: "make".into(),
                params: vec![],
                body: CppBody {
                    stmts: vec![],
                    is_decl: false,
                },
                is_virtual: false,
                is_override: false,
                is_final: false,
                is_const: false,
                is_noexcept: false,
                is_volatile: false,
                is_friend: false,
                is_static: false,
            }],
        });
        // `velt` 定义排在实例之后 —— 体延迟遍构建时它才已完整。
        let arg = CppDecl::Class(ClassDecl {
            name: "velt".into(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![CppDecl::MemberVar {
                ty: MangleType::Int,
                name: "n".into(),
                align: Vec::new(),
                is_mutable: false,
                is_volatile: false,
                is_const: false,
                is_static: false,
                init: None,
                bit_width: None,
            }],
        });
        let mut decls = vec![inst, arg];
        if used {
            // 本 TU 里对 `make` 的一次真实调用 = [temp.inst]/8 说的那个「使用」。
            decls.push(CppDecl::GlobalVar {
                ty: MangleType::Class("__dcc_template_vec_velt".into()),
                name: "vv".into(),
                init: None,
                is_static: false,
                is_volatile: false,
                is_const: false,
            });
            decls.push(CppDecl::FreeFn {
                is_inline: false,
                is_static: false,
                ret: MangleType::Class("velt".into()),
                name: "drive".into(),
                params: vec![],
                body: CppBody {
                    stmts: vec![CppStmt::Return(Some(CppExpr::Call(
                        Box::new(CppExpr::Member(
                            Box::new(CppExpr::Ident("vv".into())),
                            "make".into(),
                        )),
                        vec![],
                    )))],
                    is_decl: false,
                },
                is_noexcept: false,
                trailing_ret_type: None,
            });
        }
        decls
    }

    /// 正例: **被使用**的合成实例成员体在 drain 遍构建 —— 返回的按值类类型在体
    /// 构建时已完整, 不再报 `invalid use of incomplete type`; 池子随之清空、体进 HIR。
    #[test]
    fn d74_synthetic_instance_member_body_deferred_then_drained() {
        let mut sema = Sema::new();
        let decls = d74_synthetic_instance_returning_later_class(true);
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "惰性成员体应让延迟构建等到实参完整, 却报错: {:?}", result.err());
        // 用到了 ⇒ 建了 ⇒ 池子清空。
        assert!(sema.deferred_instance_members.is_empty(), "被使用的延迟成员体必须建完");
        // 建完后符号离开 pending 集: 「稍后补上」的记号不能留下, 否则
        // `member_body_exists` 会对同一个实体回答两次。
        assert!(
            sema.deferred_member_syms.is_empty(),
            "已构建的体不该再占据 deferred_member_syms"
        );
        // 体最终进 HIR: `make` 的返回类型是类 `velt`。
        let hir = sema.into_hir();
        assert!(
            hir.functions
                .iter()
                .any(|f| matches!(&f.ret_ty, CxxType::Class(_))),
            "延迟构建的成员体应以正确的按值返回类型进入 hir.functions"
        );
    }

    /// D303 [temp.inst]/8 的牙: **没被使用**的实例成员体不构建, 但类照旧完整、
    /// 成员符号照旧在册。
    ///
    /// 这条与正例只差「TU 里有没有那句调用」。修复前两者同形 (体一律构建), 所以
    /// 必须两半都在: 少建会让真正被调用的体缺失 (链接期谜案), 多建则会去分析对
    /// 这组实参根本不合法的体 —— `gcc/poly-int.h:681` 的
    /// `this->coeffs[i].to_uhwi ()` 对 `C = HOST_WIDE_INT` 正是后者 (14 只
    /// generator TU 的墙)。这里用「返回类型要求 `velt` 完整、而 `velt` 定义排在
    /// 实例之后」当那个「不该被碰的体」的替身。
    #[test]
    fn d303_unused_instance_member_body_is_not_instantiated() {
        let mut sema = Sema::new();
        let decls = d74_synthetic_instance_returning_later_class(false);
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "未使用的成员体不该被实例化, 却报错: {:?}", result.err());
        // 体没建 ⇒ 它留在池子里 (= 「声明在册、定义未实例化」的真实状态)。
        assert_eq!(
            sema.deferred_instance_members.len(),
            1,
            "未使用的实例成员体应留在池子里, 而不是被建掉或丢弃"
        );
        // 且不再宣称「稍后补上」。
        assert!(
            sema.deferred_member_syms.is_empty(),
            "永不构建的体必须从 deferred_member_syms 撤号, 否则 member_body_exists 在撒谎"
        );
        // 成员**声明**照旧在册 (隐式实例化类会实例化成员声明, [temp.inst]/8)。
        assert!(
            sema.symbols
                .iter()
                .any(|s| s.name == "make" && matches!(s.kind, CxxSymbolKind::Method)),
            "不建体不等于不登记成员声明"
        );
        // 没有任何以类为返回类型的函数实体 —— 只有真被调用时才会出现。
        let hir = sema.into_hir();
        assert!(
            !hir.functions
                .iter()
                .any(|f| matches!(&f.ret_ty, CxxType::Class(_))),
            "未被使用的成员体不得进入 hir.functions"
        );
    }

    /// 反护栏 (爆炸半径界定): 非合成实例类 (名不以 `__dcc_template_` 起) 的成员体
    /// 一律按原路径**内联**构建, 不得进入延迟队列/延迟符号集 —— 保证 D74 的改动
    /// 严格限于合成实例, 不扰动 8 绿 TU + 3000+ 测试共用的通用单遍路径。
    #[test]
    fn d74_non_template_class_bodies_are_not_deferred() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Plain".into(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![CppDecl::MemberFn {
                is_inline: false,
                class: "Plain".into(),
                ret: MangleType::Int,
                name: "get".into(),
                params: vec![],
                body: CppBody {
                    stmts: vec![],
                    is_decl: false,
                },
                is_virtual: false,
                is_override: false,
                is_final: false,
                is_const: true,
                is_noexcept: false,
                is_volatile: false,
                is_friend: false,
                is_static: false,
            }],
        })];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        assert!(sema.deferred_instance_members.is_empty(), "普通类成员体不得被误延迟");
        assert!(
            sema.deferred_member_syms.is_empty(),
            "普通类不应向 deferred_member_syms 写入任何符号"
        );
        // 普通类体仍按原路径内联进 HIR。
        let hir = sema.into_hir();
        assert_eq!(
            hir.functions.iter().filter(|f| f.params.is_empty()).count(),
            1,
            "get() 应内联构建且仅一份"
        );
    }

    #[test]
    fn build_hir_reference_type_preserved() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::lref(Box::new(MangleType::Int)),
            name: "identity".into(),
            params: vec![("x".into(), MangleType::lref(Box::new(MangleType::Int)))],
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(CppExpr::Ident("x".into())))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
        }];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();
        let func = &hir.functions[0];
        // 返回类型是引用（保留引用语义，不降级为指针）
        assert!(matches!(func.ret_ty, CxxType::LValueRef { .. }));
    }

    #[test]
    fn build_hir_unsupported_decl_returns_err() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Opaque("???".into())];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_err());
    }

    #[test]
    fn build_hir_if_while_for_stmts() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Int,
            name: "sum".into(),
            params: vec![("n".into(), MangleType::Int)],
            body: CppBody {
                stmts: vec![
                    CppStmt::LocalVar {
                        ty: MangleType::Int,
                        name: "s".into(),
                        init: Some(CppExpr::IntLit(0)),
                        is_volatile: false,
                        is_const: false,
                    },
                    CppStmt::For {
                        init: Some(Box::new(CppStmt::Expr(CppExpr::BinOp(
                            BinOpKind::Assign,
                            Box::new(CppExpr::Ident("i".into())),
                            Box::new(CppExpr::IntLit(0)),
                        )))),
                        cond: Some(CppExpr::BinOp(
                            BinOpKind::Lt,
                            Box::new(CppExpr::Ident("i".into())),
                            Box::new(CppExpr::Ident("n".into())),
                        )),
                        step: Some(Box::new(CppStmt::Expr(CppExpr::UnaryOp(
                            UnaryOpKind::PostInc,
                            Box::new(CppExpr::Ident("i".into())),
                        )))),
                        body: Box::new(CppBody {
                            stmts: vec![CppStmt::If {
                                cond: CppExpr::BinOp(
                                    BinOpKind::Gt,
                                    Box::new(CppExpr::Ident("i".into())),
                                    Box::new(CppExpr::IntLit(5)),
                                ),
                                then: Box::new(CppBody {
                                    stmts: vec![CppStmt::Break],
                                    is_decl: false,
                                }),
                                els: None,
                            }],
                            is_decl: false,
                        }),
                    },
                    CppStmt::Return(Some(CppExpr::Ident("s".into()))),
                ],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
        }];
        let result = sema.build_hir_from_decls(&decls);
        // 注意：`i` 在 for init 中未声明为 LocalVar，而是直接赋值，会找不到 `i`
        // 这是预期的，因为 parser 里 for init 可以是声明也可以是表达式
        // 这里我们只验证流程是否走通（预期失败在 for init 中找不到 i）
        let _ = result;
    }

    // === Stage 4: 非虚继承测试 ===

    #[test]
    fn single_inheritance_register_bases() {
        let mut sema = Sema::new();
        let (base_id, _) = sema.register_class("Base".into(), Access::Public, &[]);
        sema.pop_scope();

        let bases = vec![BaseClass {
            class: base_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (derived_id, _) = sema.register_class("Derived".into(), Access::Public, &bases);
        sema.pop_scope();

        // 检查 Derived 的基类信息
        let info = sema.get_class_info(derived_id).unwrap();
        assert_eq!(info.bases.len(), 1);
        assert_eq!(info.bases[0].class, base_id);
        assert_eq!(info.bases[0].access, Access::Public);
        assert!(!info.bases[0].is_virtual);

        // is_base_of
        assert!(sema.is_base_of(base_id, derived_id));
        assert!(sema.is_base_of(derived_id, derived_id));
        assert!(!sema.is_base_of(derived_id, base_id));
    }

    #[test]
    fn lookup_in_base_class_single_inheritance() {
        let mut sema = Sema::new();

        // 注册 Base 类，加一个成员 x
        let (base_id, _base_scope) = sema.register_class("Base".into(), Access::Public, &[]);
        let base_field = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(base_field, base_id.as_symbol());
        sema.pop_scope();

        // 注册 Derived 类继承 Base
        let bases = vec![BaseClass {
            class: base_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (derived_id, _derived_scope) =
            sema.register_class("Derived".into(), Access::Public, &bases);
        sema.pop_scope();

        // 在 Derived 中查找 x，应该能找到 Base 的 x
        let (found, ambiguous) = sema.lookup_in_class(derived_id, "x");
        assert!(!ambiguous);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], base_field);
    }

    #[test]
    fn derived_hides_base_member() {
        let mut sema = Sema::new();

        // Base 有成员 x
        let (base_id, _) = sema.register_class("Base".into(), Access::Public, &[]);
        let base_x = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(base_x, base_id.as_symbol());
        sema.pop_scope();

        // Derived 也有同名成员 x，应该遮蔽 Base::x
        let bases = vec![BaseClass {
            class: base_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (derived_id, _) = sema.register_class("Derived".into(), Access::Public, &bases);
        let derived_x = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 64,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(derived_x, derived_id.as_symbol());
        sema.pop_scope();

        let (found, ambiguous) = sema.lookup_in_class(derived_id, "x");
        assert!(!ambiguous);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], derived_x);
    }

    #[test]
    fn multiple_inheritance_ambiguous_member() {
        let mut sema = Sema::new();

        // BaseA 有 x
        let (base_a, _) = sema.register_class("BaseA".into(), Access::Public, &[]);
        let xa = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(xa, base_a.as_symbol());
        sema.pop_scope();

        // BaseB 有 x
        let (base_b, _) = sema.register_class("BaseB".into(), Access::Public, &[]);
        let xb = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(xb, base_b.as_symbol());
        sema.pop_scope();

        // Derived 继承 BaseA 和 BaseB
        let bases = vec![
            BaseClass {
                class: base_a,
                access: Access::Public,
                is_virtual: false,
            },
            BaseClass {
                class: base_b,
                access: Access::Public,
                is_virtual: false,
            },
        ];
        let (derived_id, _) = sema.register_class("Derived".into(), Access::Public, &bases);
        sema.pop_scope();

        // x 应该歧义
        let (found, ambiguous) = sema.lookup_in_class(derived_id, "x");
        assert!(ambiguous);
        assert!(found.is_empty());

        // 但是 y 找不到（不是歧义，是不存在）
        let (found_y, amb_y) = sema.lookup_in_class(derived_id, "y");
        assert!(!amb_y);
        assert!(found_y.is_empty());
    }

    #[test]
    fn multiple_inheritance_unique_member() {
        let mut sema = Sema::new();

        // BaseA 有 x
        let (base_a, _) = sema.register_class("BaseA".into(), Access::Public, &[]);
        let xa = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(xa, base_a.as_symbol());
        sema.pop_scope();

        // BaseB 有 y
        let (base_b, _) = sema.register_class("BaseB".into(), Access::Public, &[]);
        let yb = sema.add_symbol(
            "y".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(yb, base_b.as_symbol());
        sema.pop_scope();

        // Derived 继承 BaseA 和 BaseB
        let bases = vec![
            BaseClass {
                class: base_a,
                access: Access::Public,
                is_virtual: false,
            },
            BaseClass {
                class: base_b,
                access: Access::Public,
                is_virtual: false,
            },
        ];
        let (derived_id, _) = sema.register_class("Derived".into(), Access::Public, &bases);
        sema.pop_scope();

        // x 唯一来自 BaseA
        let (found_x, amb_x) = sema.lookup_in_class(derived_id, "x");
        assert!(!amb_x);
        assert_eq!(found_x.len(), 1);
        assert_eq!(found_x[0], xa);

        // y 唯一来自 BaseB
        let (found_y, amb_y) = sema.lookup_in_class(derived_id, "y");
        assert!(!amb_y);
        assert_eq!(found_y.len(), 1);
        assert_eq!(found_y[0], yb);
    }

    #[test]
    fn ctor_init_list_base_and_member() {
        let mut sema = Sema::new();
        let decls = vec![
            CppDecl::Class(ClassDecl {
                name: "Base".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![],
                members: vec![
                    CppDecl::MemberVar {
                        ty: MangleType::Int,
                        name: "b".into(),
                        align: Vec::new(),
                        is_mutable: false,
                        is_volatile: false,
                        is_const: false,
                        is_static: false,
                        init: None,
                        bit_width: None,
                        },
                    CppDecl::Ctor {
                        is_inline: false,
                        class: "Base".into(),
                        params: vec![("v".into(), MangleType::Int)],
                        inits: vec![],
                        body: CppBody {
                            stmts: vec![],
                            is_decl: false,
                        },
                        is_virtual: false,
                        is_explicit: false,
                        is_noexcept: false,
                    },
                ],
            }),
            CppDecl::Class(ClassDecl {
                name: "Derived".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![BaseSpec {
                    access: crate::cpp::parser::Access::Public,
                    is_virtual: false,
                    name: "Base".into(),
                    template_args: None,
                }],
                members: vec![
                    CppDecl::MemberVar {
                        ty: MangleType::Int,
                        name: "d".into(),
                        is_mutable: false,
                        is_volatile: false,
                        is_const: false,
                        is_static: false,
                        init: None,
                        bit_width: None,
                        align: Vec::new(),
                        },
                    CppDecl::Ctor {
                        is_inline: false,
                        class: "Derived".into(),
                        params: vec![("v".into(), MangleType::Int)],
                        inits: vec![
                            CppCtorInit::direct("Base", vec![CppExpr::Ident("v".into())]),
                            CppCtorInit::direct("d", vec![CppExpr::IntLit(42)]),
                        ],
                        body: CppBody {
                            stmts: vec![],
                            is_decl: false,
                        },
                        is_virtual: false,
                        is_explicit: false,
                        is_noexcept: false,
                    },
                ],
            }),
        ];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();

        // Derived 的构造函数应该有 ctor_initializers
        // 构造函数数量：Base 1 个 + Derived 1 个 = 2 个
        assert!(hir.functions.len() >= 2);

        // 找到 Derived 的构造函数（最后一个函数）
        let derived_ctor_body = hir.functions.last().unwrap().body;
        let body = &hir.bodies[derived_ctor_body.0];
        let inits = &body.ctor_initializers;
        // 基类 Base + 成员 d = 至少 2 个初始化
        //
        // vptr 写入语句 (`SetVTablePtr`) 现在由 sema **无条件**发射 (是否需要
        // vptr 是 abi_layout 在完整类定义上算出的布局事实, 解析期判定不可靠),
        // 它会混在初始化序列里; 故断言只看真正的子对象/成员初始化语句。
        let real_inits: Vec<_> = inits
            .iter()
            .filter(|sid| {
                matches!(
                    hir.stmts[sid.0].kind,
                    HirStmtKind::CtorInitBase { .. } | HirStmtKind::CtorInitMember { .. }
                )
            })
            .collect();
        assert!(real_inits.len() >= 2);

        // 第一个应该是基类初始化（Base）
        assert!(matches!(hir.stmts[real_inits[0].0].kind, HirStmtKind::CtorInitBase { .. }));

        // 第二个应该是成员 d
        assert!(matches!(hir.stmts[real_inits[1].0].kind, HirStmtKind::CtorInitMember { .. }));
    }

    #[test]
    fn ctor_delegating_constructor() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Foo".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                CppDecl::MemberVar {
                    ty: MangleType::Int,
                    name: "x".into(),
                    align: Vec::new(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                    },
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Foo".into(),
                    params: vec![("a".into(), MangleType::Int), ("b".into(), MangleType::Int)],
                    inits: vec![CppCtorInit::direct("x", vec![CppExpr::IntLit(0)])],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Foo".into(),
                    params: vec![("a".into(), MangleType::Int)],
                    inits: vec![CppCtorInit::direct(
                        "Foo",
                        vec![CppExpr::Ident("a".into()), CppExpr::IntLit(0)],
                    )],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
            ],
        })];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();

        // 2 个构造函数 × (C1 完整对象 + C2 基子对象) = 4 个函数实体
        assert_eq!(hir.functions.len(), 4);

        // 第二个构造函数是委托构造 (functions[2] = 它的 C1 变体)
        let delegating_body = hir.functions[2].body;
        let body = &hir.bodies[delegating_body.0];
        let inits = &body.ctor_initializers;
        // 委托构造只有一项（委托到自己）
        assert_eq!(inits.len(), 1);
        assert!(matches!(hir.stmts[inits[0].0].kind, HirStmtKind::CtorInitBase { .. }));
    }

    #[test]
    fn classify_ctor_normal() {
        let mut sema = Sema::new();
        let (class_id, _) = sema.register_class("Foo".into(), Access::Public, &[]);
        sema.pop_scope();

        let params = vec![(
            "a".into(),
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
        )];
        let inits: Vec<CppCtorInit> = vec![];
        let kind = sema.classify_ctor(class_id, &params, &inits);
        assert_eq!(kind, CtorKind::Normal);
    }

    #[test]
    fn classify_ctor_copy_by_ref() {
        let mut sema = Sema::new();
        let (class_id, _) = sema.register_class("Foo".into(), Access::Public, &[]);
        sema.pop_scope();

        // Foo(const Foo&) 或 Foo(Foo&) -> copy ctor
        let params = vec![("other".into(), CxxType::lref(Box::new(CxxType::Class(class_id))))];
        let inits: Vec<CppCtorInit> = vec![];
        let kind = sema.classify_ctor(class_id, &params, &inits);
        assert_eq!(kind, CtorKind::Copy);
    }

    #[test]
    fn classify_ctor_move() {
        let mut sema = Sema::new();
        let (class_id, _) = sema.register_class("Foo".into(), Access::Public, &[]);
        sema.pop_scope();

        // Foo(Foo&&) -> move ctor
        let params = vec![("other".into(), CxxType::rref(Box::new(CxxType::Class(class_id))))];
        let inits: Vec<CppCtorInit> = vec![];
        let kind = sema.classify_ctor(class_id, &params, &inits);
        assert_eq!(kind, CtorKind::Move);
    }

    #[test]
    fn classify_ctor_delegating() {
        let mut sema = Sema::new();
        let (class_id, _) = sema.register_class("Foo".into(), Access::Public, &[]);
        sema.pop_scope();

        let params = vec![(
            "a".into(),
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
        )];
        // 初始化列表含类名自己 -> delegating
        let inits = vec![CppCtorInit::direct("Foo", vec![CppExpr::IntLit(0)])];
        let kind = sema.classify_ctor(class_id, &params, &inits);
        assert_eq!(kind, CtorKind::Delegating);
    }

    #[test]
    fn class_info_records_constructors_and_dtor() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Foo".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Foo".into(),
                    params: vec![],
                    inits: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Foo".into(),
                    params: vec![("v".into(), MangleType::Int)],
                    inits: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
                CppDecl::Dtor {
                    is_inline: false,
                    class: "Foo".into(),
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_noexcept: false,
                    is_defaulted: false,
                },
            ],
        })];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());

        // 找到 Foo 类的 ClassInfo
        let class_sym = sema.lookup_unqualified("Foo");
        assert_eq!(class_sym.len(), 1);
        let class_id = ClassId::from(class_sym[0]);
        let info = sema.get_class_info(class_id).unwrap();

        // 2 个构造函数
        assert_eq!(info.constructors.len(), 2);
        // 有析构函数
        assert!(info.destructor.is_some());
    }

    #[test]
    fn using_declaration_brings_base_member() {
        let mut sema = Sema::new();

        // Base 有方法 foo
        let (base_id, _) = sema.register_class("Base".into(), Access::Public, &[]);
        let base_foo = sema.add_symbol(
            "foo".into(),
            CxxSymbolKind::Method,
            CxxType::Function {
                ret: Box::new(CxxType::Void),
                params: vec![],
                is_const: false,
                is_volatile: false,
                ref_qual: None,
            },
            Access::Public,
        );
        sema.set_owner(base_foo, base_id.as_symbol());
        sema.pop_scope();

        // Derived 有 using Base::foo;
        let bases = vec![BaseClass {
            class: base_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (derived_id, _derived_scope) =
            sema.register_class("Derived".into(), Access::Public, &bases);

        // 模拟 using Base::foo (声明处按 public 再导出)
        {
            let info = sema.get_class_info_mut(derived_id).unwrap();
            info.using_decls
                .entry("foo".into())
                .or_default()
                .push((Access::Public, base_foo));
        }
        sema.pop_scope();

        // 在 Derived 中查找 foo，应该通过 using 找到 Base::foo
        let (found, ambiguous) = sema.lookup_in_class(derived_id, "foo");
        assert!(!ambiguous);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], base_foo);
    }

    #[test]
    fn base_cast_for_inherited_member() {
        let mut sema = Sema::new();
        let decls = vec![
            CppDecl::Class(ClassDecl {
                name: "Base".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![("b".into(), crate::cpp::parser::Access::Public)],
                bases: vec![],
                members: vec![CppDecl::MemberVar {
                    ty: MangleType::Int,
                    name: "b".into(),
                    align: Vec::new(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                }],
            }),
            CppDecl::Class(ClassDecl {
                name: "Derived".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![("get_b".into(), crate::cpp::parser::Access::Public)],
                bases: vec![BaseSpec {
                    access: crate::cpp::parser::Access::Public,
                    is_virtual: false,
                    name: "Base".into(),
                    template_args: None,
                }],
                members: vec![CppDecl::MemberFn {
                    is_inline: false,
                    class: "Derived".into(),
                    ret: MangleType::Int,
                    name: "get_b".into(),
                    params: vec![],
                    body: CppBody {
                        stmts: vec![CppStmt::Return(Some(CppExpr::ThisMember("b".into())))],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_override: false,
                    is_final: false,
                    is_const: true,
                    is_noexcept: false,
                    is_volatile: false,
                    is_friend: false,
                    is_static: false,
                }],
            }),
        ];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        let hir = sema.into_hir();

        // 检查 Derived::get_b 的返回表达式中是否有 BaseCast
        // 找到 get_b 函数体（唯一一个函数）
        assert_eq!(hir.functions.len(), 1);
        let func = &hir.functions[0];
        let body = &hir.bodies[func.body.0];
        // return 语句
        let return_stmt = &hir.stmts[body.stmts[0].0];
        match &return_stmt.kind {
            HirStmtKind::Return(Some(expr_id)) => {
                let expr = &hir.exprs[expr_id.0];
                // 返回值是 FieldAccess，其 object 应该经过 BaseCast
                match &expr.kind {
                    HirExprKind::FieldAccess { object, .. } => {
                        let obj_expr = &hir.exprs[object.0];
                        assert!(
                            matches!(obj_expr.kind, HirExprKind::BaseCast { .. }),
                            "expected BaseCast for inherited member, got {:?}",
                            std::mem::discriminant(&obj_expr.kind)
                        );
                    },
                    _ => panic!("expected FieldAccess"),
                }
            },
            _ => panic!("expected Return"),
        }
    }

    #[test]
    fn build_hir_class_with_bases() {
        let mut sema = Sema::new();
        let decls = vec![
            CppDecl::Class(ClassDecl {
                name: "Base".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![],
                members: vec![CppDecl::MemberVar {
                    ty: MangleType::Int,
                    name: "x".into(),
                    align: Vec::new(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                }],
            }),
            CppDecl::Class(ClassDecl {
                name: "Derived".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![BaseSpec {
                    access: crate::cpp::parser::Access::Public,
                    is_virtual: false,
                    name: "Base".into(),
                    template_args: None,
                }],
                members: vec![CppDecl::MemberVar {
                    ty: MangleType::Int,
                    name: "y".into(),
                    is_mutable: false,
                    is_volatile: false,
                    is_const: false,
                    is_static: false,
                    init: None,
                    bit_width: None,
                    align: Vec::new(),
                }],
            }),
        ];
        let result = sema.build_hir_from_decls(&decls);
        assert!(result.is_ok(), "build error: {:?}", result.err());
        assert_eq!(sema.hir().top_level.len(), 2);
    }

    #[test]
    fn three_level_inheritance_lookup() {
        let mut sema = Sema::new();

        // Grandparent 有 x
        let (gp_id, _) = sema.register_class("Grandparent".into(), Access::Public, &[]);
        let gp_x = sema.add_symbol(
            "x".into(),
            CxxSymbolKind::Field,
            CxxType::Integer {
                bits: 32,
                signed: true,
            },
            Access::Public,
        );
        sema.set_owner(gp_x, gp_id.as_symbol());
        sema.pop_scope();

        // Parent 继承 Grandparent
        let bases_p = vec![BaseClass {
            class: gp_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (parent_id, _) = sema.register_class("Parent".into(), Access::Public, &bases_p);
        sema.pop_scope();

        // Child 继承 Parent
        let bases_c = vec![BaseClass {
            class: parent_id,
            access: Access::Public,
            is_virtual: false,
        }];
        let (child_id, _) = sema.register_class("Child".into(), Access::Public, &bases_c);
        sema.pop_scope();

        // Child 中查找 x，应该找到 Grandparent::x
        let (found, ambiguous) = sema.lookup_in_class(child_id, "x");
        assert!(!ambiguous);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0], gp_x);
        assert!(sema.is_base_of(gp_id, child_id));
    }

    /// 走 parser 的真实入口把源码翻成 CppDecl, 再交给 sema.
    fn hir_of_src(src: &str) -> Result<(), String> {
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).map(|_| ())
    }

    /// D220 ([class.member.lookup]/1-2): **限定**静态成员访问必须沿基类链继续找。
    ///
    /// 形状取「无模板」的最小式 (`pod::includes_p(3)`), 因为本条缺陷就在**限定名解析**
    /// 这一层 —— 实测 A/B: `target/release/dcc` (只到 D219) 在同一份源码上报
    /// `'includes_p' not found in qualified name`, 加上本修复后通过。
    /// 语料里的真实触发源是 GCC `machmode.h:375` 的 `T::includes_p (m)`:
    /// `scalar_int_mode : pod_mode<…>` 一系**只从基类**拿到 `includes_p`
    /// (那是 D219 之后 25/34 generator TU 的首错)。
    ///
    /// 观察 (不在本档内修): 同一份带模板的源码在 `hir_of_src` (纯 sema 路线) 上仍报
    /// `'T' not found in qualified name`, 而 driver 路线正确 —— 说明**函数模板实参表
    /// 在两条路线上代入的节点集不同**; 那是 [temp.dep.type] 的第二个落点, 不是基类链
    /// 这一条。记入进度文档, 不在测试里掩盖它。
    #[test]
    fn qualified_static_member_resolves_through_base_chain() {
        let src = "struct base { static bool includes_p (int m) { return m == 3; } };\n\
                   struct pod : base { };\n\
                   int f () { return pod::includes_p (3) ? 1 : 0; }";
        if let Err(e) = hir_of_src(src) {
            panic!("限定静态成员必须沿基类链找到 ([class.member.lookup]): {e}");
        }
    }

    /// D220 反向护栏 (红线): 基类链里**也没有**这个成员时仍必须硬错 ——
    /// 新增的回退不许把「查无此成员」静默成 0/空表达式。
    #[test]
    fn qualified_static_member_absent_everywhere_is_still_rejected() {
        let src = "struct base { };\nstruct pod : base { };\nint f () { return pod::no_such (); }";
        let err = hir_of_src(src).expect_err("基类链里也没有成员时必须报错");
        assert!(err.contains("not found in qualified name"), "实得: {err}");
    }

    /// D217 ([basic.name]/1): 同一个标识符可以同时是一个**类型名**和一个**对象名**。
    /// 触发源是 GCC `machmode.h:97 + 104`
    /// ```cpp
    /// enum mode_class { MODE_CLASSES, MAX_MODE_CLASS };
    /// extern const unsigned char mode_class[NUM_MACHINE_MODES];
    /// #define GET_MODE_CLASS(MODE) ((enum mode_class) mode_class[MODE])
    /// ```
    /// 值解析过去取 `syms[0]` —— 即「先登记的那一个」, 于是类型名把同名对象遮住,
    /// 报 `identifier 'mode_class' is not a value (类别 enum)`; 那是 D216 之后
    /// 25/34 generator TU 的首错。正向判据是**取到值**, 而不只是编得过。
    #[test]
    fn type_name_and_object_name_of_same_identifier_both_resolve() {
        let src = "enum mode_class { MODE_CLASSES, MAX_MODE_CLASS };\n\
                   const unsigned char mode_class[4] = { 1, 2, 7, 4 };\n\
                   int f (int m) { return (int) ((enum mode_class) mode_class[m]); }";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p
            .parse_top_level()
            .expect("类型名与同名对象并存必须 parse 成功 ([basic.name]/1)");
        let mut sema = Sema::new();
        let _hir = sema
            .build_hir_from_decls(&decls)
            .expect("类型名与同名对象并存必须编过");
        // 两个实体都必须在表里: 类型名 (Enum) 与对象 (Variable) 同名并存。
        let kinds: Vec<CxxSymbolKind> = sema
            .symbols
            .iter()
            .filter(|s| s.name == "mode_class")
            .map(|s| s.kind)
            .collect();
        assert!(
            kinds.contains(&CxxSymbolKind::Enum) && kinds.contains(&CxxSymbolKind::Variable),
            "同名类型与对象应并存, 实得: {kinds:?}"
        );
    }

    /// D217 反向护栏 (红线): 名字**只**是类型时, 值上下文仍必须硬错 ——
    /// 选择器不许把类型名当值放过 (那才是真正危险的静默)。
    #[test]
    fn pure_type_name_used_as_value_is_still_rejected() {
        let src = "enum only_a_type { A, B };\nint f (int m) { return (int) only_a_type[m]; }";
        let err = hir_of_src(src).expect_err("纯类型名当值用必须报错");
        assert!(err.contains("is not a value"), "实得: {err}");
    }

    /// D216 正向: **块作用域 `extern` 声明**不在块作用域引入实体。
    ///
    /// 触发源是 GCC `build/gcc/insn-modes-inline.h:18` —— 函数体内
    /// `extern poly_uint16 mode_size[NUM_MACHINE_MODES];`, 该 inline 函数经
    /// `machmode.h` 展开进几乎每一个 cc1plus / generator TU; 修复前整条语句在
    /// `is_local_var_decl_start` 判假、落进表达式路径, 连同**下一条**语句一起
    /// 降级 `OpaqueStmt`, 是 25/34 generator TU 的首错 ( cleared 于二进制
    /// be30f8f8, 实测排行从 `mode_size` 换成下一条墙)。
    ///
    /// 判据不止「编得过」: [dcl.stor.spec]/6 说它指向外层同一对象, 所以函数体里
    /// **一条声明语句都不许产出** —— 产出了就是给一个属于别的 TU 的对象在栈上
    /// 分配存储 (那种代码编得过、运行期错)。
    #[test]
    fn block_scope_extern_decl_does_not_introduce_entity() {
        let src = "int g = 5;\n\
                   int arr[4] = { 1, 2, 3, 4 };\n\
                   int poke () { extern int g; g = 7; extern int arr[4]; return arr[2] + g; }";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p
            .parse_top_level()
            .expect("块作用域 extern 声明必须 parse 成功 ([dcl.stor.spec]/1)");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls)
            .expect("块作用域 extern 声明必须编过");
        // [dcl.stor.spec]/6 的可检验形式: 全符号表里 `g` 与 `arr` **各只有一个实体**。
        // 若本实现把块作用域的再声明当局部声明, 就会出现第二个同名符号 (外加一个
        // 栈槽), 而那是「编得过、运行期错」的形状。
        for name in ["g", "arr"] {
            let n = sema.symbols.iter().filter(|s| s.name == name).count();
            assert_eq!(n, 1, "'{name}' 必须只有一个实体, 实得 {n} 个 (块作用域 extern 不得引入新实体)");
        }
        let n_decl = sema
            .hir
            .stmts
            .iter()
            .filter(|s| matches!(s.kind, HirStmtKind::Decl { .. }))
            .count();
        assert_eq!(n_decl, 0, "函数体里的两条 extern 不得产出声明语句");
    }

    /// D216 反向护栏 (红线一): 再次声明必须**同类型** ([basic.link]/4)。
    /// 旧路径根本不建模这条语句 (整条降级 Opaque), 所以这不是放宽既有检查,
    /// 而是新能力必须自带的硬错 —— 否则「换个类型再声明」会被静默当成同实体。
    #[test]
    fn block_scope_extern_with_different_type_is_rejected() {
        let src = "long g;\nint f () { extern int g; return (int) g; }";
        let err = hir_of_src(src).expect_err("块作用域 extern 换类型必须报错");
        assert!(
            err.contains("redeclares an entity of a different type"),
            "实得: {err}"
        );
    }

    /// D216 反向护栏 (红线二): `extern int x = 5;` 在块作用域是**定义**。
    /// 本实现不走全局定义路径, 必须在名字上硬错, 绝不静默丢掉初始化式 ——
    /// 那是「编得过、语义错」的那一类。
    #[test]
    fn block_scope_extern_with_initializer_is_not_silently_dropped() {
        let src = "int f () { extern int x = 5; return x; }";
        let err = hir_of_src(src).expect_err("块作用域 extern 定义必须硬错, 不许静默降级");
        assert!(err.contains("has an initializer"), "实得: {err}");
    }

    /// 回归 (semantic_enum_type_traits_runtime / cpp98_iterator_traits):
    /// `sizeof(N::S)` 和 `sizeof(E::enumerator)` 这类位点 parser 会原样保留
    /// 限定名, 而 dcc 把 namespace 扁平化后只登记末段符号名, 于是之前一律报
    /// "unknown class type: N::S"。现在限定名按末段回查类型符号,
    /// 枚举量则按其限定符的枚举底层类型解析。
    #[test]
    fn qualified_type_names_in_sizeof_resolve() {
        let src = "namespace n { struct S { int x; }; typedef int alias_t; }\n\
                   enum class E : unsigned char { A = 1 };\n\
                   enum Plain { P0 };\n\
                   int f() { return sizeof(n::S) + sizeof(n::alias_t)\
                             + sizeof(E::A) + sizeof(Plain::P0); }";
        if let Err(e) = hir_of_src(src) {
            panic!("qualified sizeof 应该可解析: {e}");
        }
    }

    /// 末段回查只能是**兜底**: 不存在的限定类型仍必须报错,
    /// 否则本用例会静默吞下真正的名字查找缺陷。
    #[test]
    fn unknown_qualified_type_still_errors() {
        let src = "int f() { return sizeof(nope::Missing); }";
        assert!(hir_of_src(src).is_err(), "不存在的限定类型不得被兜底误接受");
    }

    /// 缺陷 B4: 从未声明的 tag 只经指针 / 引用 / 指针数组 / typedef 到不完整
    /// 指针出现 (GCC/glibc 头里 `struct __locale_data *__locales[13];` 形态),
    /// native 后端必须按需登记为不完整类并接受, 而不是报 `unknown class type`。
    #[test]
    fn incomplete_tag_pointer_is_accepted() {
        let src = "struct locale_like {\n\
                    struct never_declared *locales[13];\n\
                    int n;\n};\n\
                   typedef struct opaque_tag *opaque_handle;\n\
                   int consume(struct never_declared2 *l);\n\
                   opaque_handle h;\n\
                   int f() { struct locale_like loc; loc.n = 1; return loc.n; }";
        if let Err(e) = hir_of_src(src) {
            panic!("指向不完整 tag 的指针/数组/typedef 应被接受: {e}");
        }
    }

    /// 先以指针出现、随后给出完整定义时, 使用点必须落在同一个 ClassId 上;
    /// 否则成员访问会报 `member not found` (符号分裂)。这是对「按需登记与
    /// 真正定义复用」这条路径的直接回归护栏。
    #[test]
    fn incomplete_tag_later_definition_reuses_class_id() {
        let src = "struct late *lp;\n\
                   struct late { int v; };\n\
                   int f() { return lp->v; }";
        if let Err(e) = hir_of_src(src) {
            panic!("先用后定义必须复用同一类符号 (lp->v 应可解析): {e}");
        }
    }

    /// 回归 (D45, libcpp probe 的 directives/init/files/symtab 同一堵墙):
    /// `extern "C" { ... }` 块里的 tag **完整定义**也必须与前向声明复用同一个
    /// ClassId。前向占位遍 (`register_classes_deep`) 早前跳过 `RawExternC` 原文,
    /// 于是块内的定义只能新建符号, 引用点绑到没有成员的空壳 ->
    /// `member 'chunk' not found`。三种位置组合各自钉住。
    #[test]
    fn extern_c_block_tag_definition_reuses_forward_class_id() {
        let src = "extern \"C\" { struct oa; }\n\
                   extern \"C\" { struct oa { int m; }; }\n\
                   int f(struct oa *p) { return p->m; }\n\
                   extern \"C\" { struct ob; struct ob { int m; }; }\n\
                   int g(struct ob *p) { return p->m; }\n\
                   struct oc;\n\
                   extern \"C\" { struct oc { int m; }; }\n\
                   int h(struct oc *p) { return p->m; }";
        if let Err(e) = hir_of_src(src) {
            panic!("extern \"C\" 块内的定义必须复用前向类符号 (p->m 应可解析): {e}");
        }
    }

    /// 反向护栏: 「按需登记为不完整」绝不等于「一切未知都放行」。对只有
    /// 前向声明 (未完整定义) 的类型取 `sizeof` 必须硬错 ([expr.sizeof]),
    /// 而不是像修复前那样静默算出 size=1。
    #[test]
    fn sizeof_incomplete_type_is_rejected() {
        let src = "struct Fwd;\nunsigned long f() { return sizeof(struct Fwd); }";
        let err = hir_of_src(src).expect_err("对不完整类型取 sizeof 必须报错");
        assert!(err.contains("incomplete"), "诊断应是不完整类型错误, 实得: {err}");
    }

    /// 成员访问同理: `Incomplete *p; p->x;` 不能默默退化成 `member 'x' not
    /// found`, 必须报不完整类型错误。
    #[test]
    fn member_access_on_incomplete_type_is_rejected() {
        let src = "struct Fwd;\nint f(struct Fwd *p) { return p->x; }";
        let err = hir_of_src(src).expect_err("对不完整类型成员访问必须报错");
        assert!(err.contains("incomplete"), "诊断应是不完整类型错误, 实得: {err}");
    }

    /// 定义一个不完整类型的对象 (全局/局部) 必须硬错 ([basic.types]/4)。
    #[test]
    fn object_definition_of_incomplete_type_is_rejected() {
        let g =
            hir_of_src("struct Fwd;\nstruct Fwd g;").expect_err("不完整类型全局对象定义必须报错");
        assert!(g.contains("incomplete"), "诊断应是不完整类型错误, 实得: {g}");
        let l = hir_of_src("struct Fwd;\nvoid f() { struct Fwd v; }")
            .expect_err("不完整类型局部对象定义必须报错");
        assert!(l.contains("incomplete"), "诊断应是不完整类型错误, 实得: {l}");
    }

    /// `enum` key 不能按需引入新枚举 ([dcl.type.elab]/3): 未知 `enum X` 指针
    /// 仍必须报错, 不能像 struct/union/class 那样兜底登记。
    #[test]
    fn enum_key_does_not_introduce_new_tag() {
        let src = "struct S { enum never_seen *p; };";
        assert!(hir_of_src(src).is_err(), "enum key 不得按需引入新枚举, 未知应报错");
    }

    /// 回归 (D31, libcpp `macro.cc` 的 `class vaopt_state`): 嵌套 enum 的**类型
    /// 身份**必须在数据成员类型转换之前就已登记。`build_class_members` 原先把
    /// `CppDecl::Enum` 排在第 3 遍, 而成员类型在第 1 遍就 `convert_type`, 于是
    /// 类内 `enum ut {..}; ut m;` 报 `unknown class type: ut`。按值 / 指针 /
    /// 数组 / typedef / ctor 初始列表五种位置各自钉住 —— 指针形不要求完整类型,
    /// 但同样需要名字身份, 是这条判断的敏感边界。
    #[test]
    fn nested_enum_type_is_registered_before_member_vars() {
        let src = "class S {\n\
                    public:\n\
                        enum ut { ERROR, DROP, INCLUDE };\n\
                        S() : m(ERROR), p(nullptr) { hist[0] = DROP; }\n\
                        ut m;\n\
                        ut *p;\n\
                        ut hist[3];\n\
                        typedef ut alias_t;\n\
                        alias_t f() { return INCLUDE; }\n\
                        int n(ut k) { return (int)k; }\n\
                   };";
        if let Err(e) = hir_of_src(src) {
            panic!("嵌套 enum 名必须可作数据成员/typedef/参数类型: {e}");
        }
    }

    /// D31 的后半机制: parser 会把类型位置的限定名 `T::ut` 剥成短名 `ut`
    /// (与 `std::X` 同一约定), 而枚举符号登记在**类作用域**里。Class 早有一条
    /// 全局按名兜底 (正因如此 `T::Inner` 类外能用、`T::ut` 不能), 这里补上同一条。
    ///
    /// 本例同时钉住「前置登记与第 3 遍不得重复」: 若同一个枚举被登记两次,
    /// 全局按名回扫就会出现两条同名 Enum 符号, 唯一候选守卫会把下面
    /// `A::E x` 的用法重新变成硬错 —— 即这个正向用例本身就是防重复的探针。
    #[test]
    fn out_of_class_nested_enum_name_resolves_when_globally_unique() {
        let src = "struct A { enum E { A0, A1 }; E m; A() : m(A1) {} };\n\
                   struct B { enum K { B0, B1, B2 }; K m; B() : m(B2) {} };\n\
                   A::E g(A &a) { return a.m; }\n\
                   int f() { A a; A::E x = g(a); return (int)x + (int)sizeof(A::E)\
                             + (int)sizeof(B::K); }";
        if let Err(e) = hir_of_src(src) {
            panic!("类外限定枚举名 (唯一候选) 必须可解析: {e}");
        }
    }

    /// 反向护栏: 名字被剥成短名后 owner 信息已丢失, 而两个类各写一个 `enum E`
    /// 在 C++ 里是**两个不同类型** (枚举器集合与取值域都不同)。按名取第一个会把
    /// 今天的硬错变成静默错值, 因此**仅全局候选唯一时才放行**, 歧义时必须维持
    /// 干净拒绝。g++ 接受这段代码, 所以它不能做成 g++ 交叉验证夹具, 只能在这里钉。
    #[test]
    fn ambiguous_nested_enum_name_is_not_silently_picked() {
        let src = "struct A { enum E { A0, A1 }; E m; A() : m(A1) {} };\n\
                   struct B { enum E { B0, B1, B2 }; E m; B() : m(B2) {} };\n\
                   int f() { A::E x = A::A1; return (int)x + (int)B::B2; }";
        let err = hir_of_src(src).expect_err("同名嵌套枚举的剥限定候选必须保持硬错");
        assert!(err.contains("unknown class type: E"), "实得: {err}");
    }

    /// 按值形参 / 按值返回要求完整类型, 但**判据是「声明 vs 定义」** ([dcl.fct]/6),
    /// 与收集端 `native.rs::fn_needs` 是同一规则的两端。
    ///
    /// g++ 15.3 实测 (本轮逐条复核, 2026-10-16):
    ///   `struct Fwd; void f(struct Fwd v);`      => 接受 (无定义 ⇒ 不要求)
    ///   `struct Fwd; void f(struct Fwd v) { }`   => error: 'v' has incomplete type
    ///   `struct Fwd; struct Fwd g();`            => 接受
    ///   `struct Fwd; struct Fwd g() { return g(); }` => error: invalid use of incomplete type
    /// 旧断言把「纯声明的按值不完整形参」也当成错误, 依据是一句未经复核的注释
    /// (「g++ 对声明也报」), 实测不成立 —— 它与 [temp.inst]/2 的延迟实例化直接冲突
    /// (`void h(bad<1> a);` 在 g++ 里既不报错也不实例化), 故按 g++ 真值改写。
    #[test]
    fn by_value_param_and_return_require_complete_type_only_when_defined() {
        // 纯声明: 形参与返回类型都不要求完整 (g++ 接受)。
        hir_of_src("struct Fwd;\nvoid f(struct Fwd v);")
            .expect("纯声明的按值不完整形参必须放行 (g++ 接受)");
        hir_of_src("struct Fwd;\nstruct Fwd g();")
            .expect("纯声明的按值不完整返回必须放行 (g++ 接受)");
        // 指针形参天然放行。
        hir_of_src("struct Fwd;\nvoid f(struct Fwd *v);").expect("不完整类型指针形参应放行");
        // 定义: 形参要求完整。
        let param = hir_of_src("struct Fwd;\nvoid f(struct Fwd v) { }")
            .expect_err("不完整类型按值形参定义必须报错");
        assert!(param.contains("incomplete"), "实得: {param}");
        // 指针形参天然放行 (下面不得报错)。
        hir_of_src("struct Fwd;\nvoid f(struct Fwd *v);").expect("不完整类型指针形参应放行");
        // 按值返回: 仅当函数有定义时要求完整 (纯声明允许)。
        let ret = hir_of_src("struct Fwd;\nstruct Fwd g() { return g(); }")
            .expect_err("不完整类型按值返回定义必须报错");
        assert!(ret.contains("incomplete"), "实得: {ret}");
    }

    /// D199 (机制 #2): **体内成员访问是一个完整性使用点**, 且当被访问对象是**引用**
    /// 时, 它是该特化在整个 TU 里唯一的使用点。
    ///
    /// `gcc/wide-int.h:1442` 的 `fixed_wide_int_storage<N>::from (const wide_int_ref &x)`
    /// 体里 `x.len` 就是这个形状: `wide_int_ref` 只出现在别名目标、引用形参、函数指针
    /// 签名这三种 `Need::Deferred` 位置上 ([basic.types]/4 + [temp.inst]/2), 于是收集端
    /// 若不把成员访问算作使用点, `generic_wide_int<wide_int_ref_storage<false>>` 永远
    /// 不进实例化工作表, sema 只能在 `x.len` 处报一条**没有源位置**的
    /// `invalid use of incomplete type '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'`
    /// —— 实测这正是 generator 24/26 与 `gcc/cp` 整组的首错。
    /// 修复点: `src/cpp/native.rs` 的 `CppExpr::Member | CppExpr::PtrMember` 臂与
    /// `RefSink` 的词法作用域栈。
    #[test]
    fn member_access_on_reference_param_drives_instantiation() {
        let src = "typedef long HWI;\n\
                   struct storage_ref { const HWI *val; unsigned len; unsigned precision; \
                                        storage_ref (const HWI *v, unsigned l, unsigned p) \
                                          : val(v), len(l), precision(p) {} };\n\
                   template <typename S> class gw;\n\
                   template <bool SE, bool HDP = true> class rs;\n\
                   template <int N> class fws;\n\
                   typedef gw<rs<false> > wref;\n\
                   template <typename S> class gw : public S { public: gw () : S (0,0,64) {} };\n\
                   template <bool SE, bool HDP> class rs : public storage_ref \
                     { public: rs () : storage_ref (0,0,64) {} };\n\
                   template <int N> class fws { public: static int from (const wref &, int); };\n\
                   template <int N> int fws<N>::from (const wref &x, int k) \
                     { return (int) x.len + (int) x.precision + k + N; }\n\
                   typedef int (*ref_fn) (const wref &, int);\n\
                   ref_fn pick ();\n\
                   ref_fn pick () { return &fws<64>::from; }";
        if let Err(e) = hir_of_src(src) {
            panic!("引用形参的成员访问必须驱动隐式实例化: {e}");
        }
    }

    /// 反向护栏 (红线): 上面那条使用点**只准增加实例化候选, 不准放宽任何完整性检查**。
    /// 非模板的不完整类型走引用 + 成员访问, g++ 依旧报错, dcc 也必须报。
    #[test]
    fn member_access_on_reference_to_incomplete_nontemplate_still_rejected() {
        let src = "struct Fwd;\nint f (const Fwd &x) { return x.a; }";
        let err = hir_of_src(src).expect_err("不完整非模板类型的成员访问必须报错");
        assert!(err.contains("incomplete"), "实得: {err}");
    }

    /// D256 [dcl.attr.alignment]: `alignas` 是**关键字兼 decl-specifier**, 不是类型名。
    /// C++ 词法表里原本没有这个词, 于是它被 `is_type_specifier` 当成「随便一个不是
    /// 保留字的类型名」, 整条成员声明降级成 `CppDecl::Opaque` —— 字段**无声消失**,
    /// 引用点只剩一句 `member 'm_vecpfx' not found` (GCC `gcc/vec.h:655`
    /// `alignas (T) alignas (vec_prefix) vec_prefix m_vecpfx;`, 实测 generator 23/34 TU
    /// 榜首)。这条测试钉住「带 alignas 的成员必须进成员表」, 依赖形参 `alignas (T)`
    /// 要能在实例化后代入 (`box<double>` 的 `T`)。
    ///
    /// 布局侧 (声明对齐与自然对齐取 max) 的真实对拍用 `dcc` + `g++` 双跑量 sizeof 与
    /// 字段偏移: `alignas (16)` / `alignas (pfx)` / `alignas (long double)` /
    /// 模板里 `alignas (T)` 四组, 两边逐字节相同 (`one 32 16 24 / two 32 4 16 24 /
    /// boxD 24 8 16 / boxC 16 4 12`)。
    #[test]
    fn alignas_decl_specifier_keeps_the_member() {
        let src = "struct pfx { unsigned a; unsigned b; };\n\
                   template<typename T> struct box {\n\
                     char c; alignas (T) pfx f; char d;\n\
                     unsigned use () const { return f.a + d; }\n\
                   };\n\
                   unsigned probe (box<double> *b) { return b->use (); }";
        native_hir_of_src(src).expect("alignas 声明的成员必须进入成员表");
        // 常量形态同样不许掉字段。
        native_hir_of_src("struct pfx { unsigned a; };\n\
                    struct s { char c; alignas (16) pfx f; unsigned use () { return f.a; } };\n\
                    unsigned probe (s *x) { return x->use (); }")
            .expect("alignas (常量) 声明的成员必须进入成员表");
        // 反向护栏: 名字既不是模板形参也不是类型 ⇒ 必须**报错**, 不许按自然对齐静默排版。
        let err = native_hir_of_src(
            "struct pfx { unsigned a; };\nstruct s { alignas (Nosuch) pfx f; unsigned use () { return f.a; } };\nunsigned probe (s *x) { return x->use (); }",
        )
        .expect_err("alignas 的实参不是类型时必须硬错");
        assert!(err.contains("alignas"), "实得: {err}");
    }

    /// D257 [expr.pseudo]: 伪析构调用 `dst->~T ()`。GCC `gcc/vec.h:209` 的
    /// `vec_destruct` 全树都在用, 而前端此前**完全没有**这个文法形态: `~` 撞上
    /// `expect_ident`, 整条语句降级成 OpaqueStmt ⇒ 模板体作废 ⇒ 调用点只剩
    /// `undeclared identifier: vec_destruct` (实测 D256 之后 generator 榜首)。
    ///
    /// 钉三件事: 依赖形态可实例化、标量对象**不销毁只求职** ([expr.pseudo]/5)、
    /// 所写类型与对象类型不符必须硬错 (不许静默按「没有析构」处理)。
    #[test]
    fn pseudo_destructor_call_lowers_for_class_and_scalar() {
        native_hir_of_src(
            "int destroyed = 0;\n\
             struct counter { ~counter (); };\n\
             template<typename T> inline void destruct (T *dst, unsigned nn)\n\
             { for ( ; nn; ++dst, --nn) dst->~T (); }\n\
             int probe (counter *b) { destruct (b, 3u); return destroyed; }",
        )
        .expect("依赖类型的伪析构调用必须能实例化");
        native_hir_of_src(
            "struct C { ~C (); };\n\
             int both_forms (C *p, unsigned n)\n\
             { p->~C (); p[0].~C (); return n; }",
        )
        .expect("`->` 与 `.` 两形都要支持");
        native_hir_of_src("int scalars (int *p, unsigned n)\n\
                           { for ( ; n; ++p, --n) p->~int (); return *p; }")
            .expect("标量伪析构调用必须通过 (不销毁)");
        let err = native_hir_of_src("struct C { ~C (); };\nint bad (int *p) { p->~C (); return 0; }")
            .expect_err("伪析构类型与对象类型不符必须硬错");
        assert!(err.contains("pseudo-destructor"), "实得: {err}");
    }

    /// 不完整类型的**数组对象** (元素需完整) 必须报错。
    #[test]
    fn array_of_incomplete_type_rejected() {
        let src = "struct Fwd;\nvoid f() { struct Fwd arr[4]; }";
        let err = hir_of_src(src).expect_err("不完整类型数组定义必须报错");
        assert!(err.contains("incomplete"), "实得: {err}");
        // 指针数组天然放行 (即 __locales[13] 的合法形态)。
        hir_of_src("struct Fwd;\nvoid f() { struct Fwd *arr[13]; }")
            .expect("不完整类型指针数组应放行");
    }

    /// 继承一个**不完整基类**必须报错 ([class.derived]/1)。
    #[test]
    fn derive_from_incomplete_base_rejected() {
        let src = "struct Base;\nstruct Derived : Base { int x; };";
        let err = hir_of_src(src).expect_err("不完整基类必须报错");
        assert!(err.contains("incomplete") || err.contains("base"), "实得: {err}");
    }

    /// 类内成员函数体里的裸字段名 (定义在方法之后的 `private` 字段) 必须
    /// 能解析 —— 这是 iterator_traits 夹具的真实形态 (CountIt::p_).
    #[test]
    fn in_class_member_function_sees_later_declared_field() {
        let src = "class It {\n\
                    public:\n\
                        explicit It(int* p) : p_(p) {}\n\
                        int operator*() const { return *p_; }\n\
                        It& operator++() { ++p_; return *this; }\n\
                    private:\n\
                        int* p_;\n\
                    };\n\
                    int use(It it) { return *it; }";
        if let Err(e) = hir_of_src(src) {
            panic!("后置字段 p_ 应该对成员函数体可见: {e}");
        }
    }

    /// 一元运算符重载必须分发到 `operator*` / `operator++` / `operator!` 函数,
    /// 而不是被当成内建运算 —— 这是 native 路径上 `<iterator>` 风格用户迭代器
    /// 能用起来的前提。断言看的是**实际被调用的符号名** (不是"没报错"),
    /// 否则"表达式被静默丢掉"也能假通过。
    #[test]
    fn unary_operator_overload_calls_operator_functions() {
        let src = "class It {\n\
                   public:\n\
                       int* p_;\n\
                       int operator*() const { return *p_; }\n\
                       It& operator++() { ++p_; return *this; }\n\
                       bool operator!() const { return p_ == 0; }\n\
                   };\n\
                   int walk(It it) { int s = *it; ++it; if (!it) ++s; return s; }";
        let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls)
            .expect("一元运算符重载不得当成内建解引用");
        let mut called: Vec<String> = Vec::new();
        for e in sema.hir().exprs.iter() {
            if let HirExprKind::Call { callee, .. } = &e.kind {
                let sym = match callee {
                    HirCallee::Direct(s) => *s,
                    _ => continue,
                };
                if let Some(info) = sema.get_symbol(sym) {
                    called.push(info.name.clone());
                }
            }
        }
        // Itanium 编码: `operator*` -> ml, `operator++` -> pp, `operator!` -> nt
        for want in ["operatorml", "operatorpp", "operatornt"] {
            assert!(called.iter().any(|n| n == want), "调用点没分发到 {want}: {called:?}");
        }
        // 内建解引用不得残留在类类型上 (那正是修复前的硬错误路径)
        for e in sema.hir().exprs.iter() {
            if let HirExprKind::UnaryOp {
                op: UnaryOp::Deref,
                operand,
            } = &e.kind
            {
                let ty = &sema.hir().exprs[operand.0].ty;
                assert!(!matches!(ty, CxxType::Class(_)), "类类型上残留了内建解引用");
            }
        }
    }

    /// G22 访问控制回归 (`typeid_rtti` 夹具当时的报错
    /// `Access check: 'age' is Private (context: class None)`):
    /// 自由函数/无类上下文下访问 **public** 字段必须合法, 而访问 private
    /// 字段必须被拒 —— 两个方向都断言, 否则"根本不检查"也能貌似通过。
    #[test]
    fn access_check_allows_public_and_denies_private_from_free_fn() {
        let ok = "struct Animal { int age; };\nint take(Animal a) { return a.age; }";
        if let Err(e) = hir_of_src(ok) {
            panic!("public 字段的外部访问必须合法, 不得报 private: {e}");
        }
        let denied =
            "struct Cat {\nprivate:\n    int secret;\n};\nint peek(Cat c) { return c.secret; }";
        match hir_of_src(denied) {
            Err(e) => assert!(
                e.contains("private member"),
                "private 字段必须因访问控制被拒, 实际错误: {e}"
            ),
            Ok(()) => panic!("private 字段不得对自由函数可见"),
        }
    }

    /// using 声明改变可访问性 ([class.access.base]/1 + [using.normal]/4), 判据双向。
    /// 修前实测: `struct D : B { public: using B::p; };  int f(D& d){return d.p;}`
    /// 报 `'p' is a protected member of 'B', inaccessible here` —— 访问检查停在
    /// **基类的原始说明符**上, 没看访问路径 (对象静态类型 D 及其基类) 上那条把名字
    /// 再导出成 public 的 using 声明。g++ 对同一份代码零报错。
    #[test]
    fn access_using_decl_reexport_follows_access_path() {
        let base = "struct B {\nprotected:\n    int p;\n    B() : p(1) {}\n};\n\
                    struct D : public B {
public:
    using B::p;
};
";
        // 无类上下文 (自由函数) 经 public 再导出访问
        let free_fn = format!("{base}int f(D& d) {{ return d.p; }}");
        if let Err(e) = hir_of_src(&free_fn) {
            panic!("public 再导出的基类成员对自由函数必须合法, 实得: {e}");
        }
        // 无关类的成员函数上下文同样合法
        let in_class = format!("{base}struct U {{ int g(D& d) {{ return d.p; }} }};");
        if let Err(e) = hir_of_src(&in_class) {
            panic!("public 再导出的基类成员对无关类成员必须合法, 实得: {e}");
        }
        // 指针形态走同一条访问路径
        let via_ptr = format!("{base}int f(D* d) {{ return d->p; }}");
        if let Err(e) = hir_of_src(&via_ptr) {
            panic!("public 再导出的基类成员经指针必须合法, 实得: {e}");
        }
    }

    /// 再导出的级别仍然约束外部上下文: `protected: using B::p;` 只对 D 的派生类
    /// 开放, 自由函数读它必须被拒 (否则「登记过 using」就成了绕过 protected 的后门)。
    #[test]
    fn access_protected_using_decl_still_gates_outsider() {
        let src = "struct B {\nprotected:\n    int p;\n    B() : p(1) {}\n};\n\
                   struct D : public B {
protected:
    using B::p;
};
\
                   struct E : public D { int g(E& e) { return e.p; } };\n";
        if let Err(e) = hir_of_src(src) {
            panic!("派生类读 protected 再导出必须合法, 实得: {e}");
        }
        let denied = "struct B {\nprotected:\n    int p;\n    B() : p(1) {}\n};\n\
                      struct D : public B {
protected:
    using B::p;
};
\
                      int f(D& d) { return d.p; }";
        match hir_of_src(denied) {
            Err(e) => assert!(
                e.contains("protected member"),
                "protected 再导出对外部上下文仍应被拒, 实得: {e}"
            ),
            Ok(()) => panic!("protected 再导出不得对自由函数可见"),
        }
    }

    /// using 声明不能把基类的 private 洗成 public ([access.subo]/1: 再导出不得越过
    /// 成员在基类里的原始可见性; g++ 对这条 using 声明本身就报错)。
    #[test]
    fn access_using_decl_cannot_wash_out_base_private() {
        let denied = "struct B {\nprivate:\n    int q;\npublic:\n    B() : q(1) {}\n};\n\
                      struct D : public B {
public:
    using B::q;
};
\
                      int f(D& d) { return d.q; }";
        match hir_of_src(denied) {
            Err(e) => assert!(
                e.contains("private member") || e.contains("private"),
                "基类 private 不得被 using 再导出绕过, 实得: {e}"
            ),
            Ok(()) => panic!("using B::q (q 是 B 的 private) 必须被拒"),
        }
    }

    /// 构造函数体写在 `virtual` 成员函数**之前**时的 vptr 回归
    /// (`tests/fixtures/cpp/typeid_rtti.cpp` 的 `PolyAnimal() {}` 就在
    /// `virtual void speak() {}` 前面)。解析期该类 info 里的虚函数表还是空的,
    /// 若用 `class_needs_vptr` 门控 vptr 写入, 用户构造函数一条
    /// `SetVTablePtr` 都不会发 → 运行期 vptr=0, 虚派发与 typeid 动态路径直接崩。
    /// "有没有 vptr" 是**布局**事实 (abi_layout 唯一真源), 故 sema 必须无条件发射。
    #[test]
    fn ctor_declared_before_virtual_member_still_emits_vptr_write() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Poly".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                // 关键: ctor 在 virtual 成员函数**之前**声明
                CppDecl::Ctor {
                    is_inline: false,
                    class: "Poly".into(),
                    params: vec![],
                    inits: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: false,
                    is_explicit: false,
                    is_noexcept: false,
                },
                CppDecl::MemberFn {
                    is_inline: false,
                    class: "Poly".into(),
                    ret: MangleType::Void,
                    name: "speak".into(),
                    params: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: true,
                    is_override: false,
                    is_final: false,
                    is_const: false,
                    is_noexcept: false,
                    is_volatile: false,
                    is_friend: false,
                    is_static: false,
                },
            ],
        })];
        sema.build_hir_from_decls(&decls).expect("build error");
        let hir = sema.into_hir();
        // 只看构造函数的初始化序列 (隐式析构等不干扰)
        let mut sets: Vec<bool> = Vec::new();
        for body in &hir.bodies {
            for sid in &body.ctor_initializers {
                if let HirStmtKind::SetVTablePtr { complete, .. } = hir.stmts[sid.0].kind {
                    sets.push(complete);
                }
            }
        }
        assert_eq!(sets.len(), 2, "多态类的 C1/C2 两个构造变体各必须写一次 vptr: {sets:?}");
        assert!(sets.contains(&true), "C1(完整对象) 必须写 vptr");
        assert!(sets.contains(&false), "C2(基子对象) 必须写 vptr");
    }

    /// 任务 3 回归: 用户析构函数体**入口**必须先发射一条 `SetVTablePtr` (绑定
    /// 当前类自己的 vtable, complete=false), 这样析构体内的虚调用才按 Itanium
    /// 绑定到当前正被析构的类而非最派生类。`tests/fixtures/cpp/
    /// ctor_dtor_virtual_dispatch.cpp` 的析构期断言依赖此不变式。
    #[test]
    fn dtor_body_entry_binds_current_class_vptr() {
        let mut sema = Sema::new();
        let decls = vec![CppDecl::Class(ClassDecl {
            name: "Poly".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![
                CppDecl::MemberFn {
                    is_inline: false,
                    class: "Poly".into(),
                    ret: MangleType::Void,
                    name: "speak".into(),
                    params: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: true,
                    is_override: false,
                    is_final: false,
                    is_const: false,
                    is_noexcept: false,
                    is_volatile: false,
                    is_friend: false,
                    is_static: false,
                },
                CppDecl::Dtor {
                    is_inline: false,
                    class: "Poly".into(),
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: true,
                    is_defaulted: false,
                    is_noexcept: false,
                },
            ],
        })];
        sema.build_hir_from_decls(&decls).expect("build error");
        // 先在 Sema 仍持有符号表时挑出全部析构函数符号 (kind == Destructor,
        // 含 D1 complete 与 D2 base 变体), 再 into_hir 检查各自 body 首语句。
        let dtor_syms: Vec<SymbolId> = sema
            .hir
            .functions
            .iter()
            .filter(|f| {
                matches!(sema.get_symbol(f.symbol).map(|s| s.kind), Some(CxxSymbolKind::Destructor))
            })
            .map(|f| f.symbol)
            .collect();
        assert!(!dtor_syms.is_empty(), "用户虚析构应登记为 Destructor 符号");
        let hir = sema.into_hir();
        let mut found_entry_vptr = 0;
        for sym in &dtor_syms {
            let Some(f) = hir.functions.iter().find(|f| f.symbol == *sym) else {
                continue;
            };
            let body = &hir.bodies[f.body.0];
            if let Some(first) = body.stmts.first() {
                if let HirStmtKind::SetVTablePtr { complete, .. } = hir.stmts[first.0].kind {
                    assert!(
                        !complete,
                        "析构体入口的 vptr 绑定必须是 complete=false (当前类 vtable), \
                         否则析构期虚调用会绑到最派生类"
                    );
                    found_entry_vptr += 1;
                }
            }
        }
        assert_eq!(
            found_entry_vptr,
            dtor_syms.len(),
            "每个析构变体 (D1/D2) 体入口都必须先写一条 SetVTablePtr"
        );
    }

    /// 任务 3 回归: 携带虚基类的类不合成隐式析构 (lower_ir 无法降级虚基析构),
    /// 从而不影响既有虚继承夹具的 lowering。
    #[test]
    fn virtual_base_class_gets_no_implicit_dtor() {
        let mut sema = Sema::new();
        let decls = vec![
            CppDecl::Class(ClassDecl {
                name: "VB".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![],
                members: vec![CppDecl::MemberFn {
                    is_inline: false,
                    class: "VB".into(),
                    ret: MangleType::Void,
                    name: "f".into(),
                    params: vec![],
                    body: CppBody {
                        stmts: vec![],
                        is_decl: false,
                    },
                    is_virtual: true,
                    is_override: false,
                    is_final: false,
                    is_const: false,
                    is_noexcept: false,
                    is_volatile: false,
                    is_friend: false,
                    is_static: false,
                }],
            }),
            CppDecl::Class(ClassDecl {
                name: "VD".into(),
                align: Vec::new(),
                is_struct: false,
                is_union: false,
                member_access: vec![],
                bases: vec![BaseSpec {
                    access: crate::cpp::parser::Access::Public,
                    is_virtual: true,
                    name: "VB".into(),
                    template_args: None,
                }],
                members: vec![],
            }),
        ];
        // 只要不 panic / 不因隐式析构引入无法 lower 的虚基析构体即通过 (与既有
        // 虚继承 lowering 测试同源)。
        sema.build_hir_from_decls(&decls).expect("build error");
        // VD 自身携带虚基 -> class_has_virtual_base 必须为真。
        let vd_sym = (0..sema.symbols.len())
            .filter_map(|i| sema.symbols.get(i).cloned())
            .find(|s| s.kind == CxxSymbolKind::Class && s.name == "VD")
            .map(|s| s.id)
            .expect("VD 类符号应已登记");
        assert!(
            sema.class_has_virtual_base(ClassId(vd_sym.0), &mut Vec::new()),
            "虚继承派生类应被识别为携带虚基"
        );
        // VD 无用户析构, 又携带虚基 -> 不应为 **VD** 合成任何析构函数实体
        // (虚基类 VB 自身多态, 它自己的隐式析构不受本门控影响, 仍应合成)。
        let vd_dtor = (0..sema.symbols.len())
            .filter_map(|i| sema.symbols.get(i).cloned())
            .any(|s| {
                s.kind == CxxSymbolKind::Destructor
                    && s.owner == Some(vd_sym)
                    && sema.hir.functions.iter().any(|f| f.symbol == s.id)
            });
        assert!(
            !vd_dtor,
            "携带虚基且用户未声明析构的类不应合成隐式析构 (lower_ir 无法降级虚基析构)"
        );
        let vb_polymorphic_dtor = (0..sema.symbols.len())
            .filter_map(|i| sema.symbols.get(i).cloned())
            .any(|s| s.kind == CxxSymbolKind::Destructor && s.name.starts_with("~VB"));
        assert!(
            vb_polymorphic_dtor,
            "虚基类 VB 自身多态, 其隐式析构仍应被合成 (门控只影响携带虚基的派生类)"
        );
        // 整个 TU 仍可正常建 HIR (不因隐式析构引入无法 lower 的虚基析构体)。
        let _hir = sema.into_hir();
    }

    /// Stage 7 RTTI: `typeid(e)` 按 e 的静态类型分流 —— 多态类 glvalue 走
    /// `TypeInfoDyn` (运行期从 vptr 前一槽读真实 typeinfo), 非多态类对象与
    /// `typeid(T)` 走 `TypeInfoRef` (静态 typeinfo 符号地址)。
    #[test]
    fn typeid_splits_dynamic_and_static_typeinfo() {
        let mut sema = Sema::new();
        let poly = CppDecl::Class(ClassDecl {
            name: "Poly".into(),
            align: Vec::new(),
            is_struct: false,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![CppDecl::MemberFn {
                is_inline: false,
                class: "Poly".into(),
                ret: MangleType::Void,
                name: "f".into(),
                params: vec![],
                body: CppBody {
                    stmts: vec![],
                    is_decl: false,
                },
                is_virtual: true,
                is_override: false,
                is_final: false,
                is_const: false,
                is_noexcept: false,
                is_volatile: false,
                is_friend: false,
                is_static: false,
            }],
        });
        let plain = CppDecl::Class(ClassDecl {
            name: "Plain".into(),
            align: Vec::new(),
            is_struct: true,
            is_union: false,
            member_access: vec![],
            bases: vec![],
            members: vec![CppDecl::MemberVar {
                ty: MangleType::Int,
                name: "x".into(),
                align: Vec::new(),
                is_mutable: false,
                is_volatile: false,
                is_const: false,
                is_static: false,
                init: None,
                bit_width: None,
            }],
        });
        let fn_of = |name: &str, param: Option<(&str, MangleType)>, e: CppExpr| CppDecl::FreeFn {
            is_inline: false,
            is_static: false,
            ret: MangleType::Int,
            name: name.into(),
            params: param.into_iter().map(|(n, t)| (n.into(), t)).collect(),
            body: CppBody {
                stmts: vec![CppStmt::Return(Some(e))],
                is_decl: false,
            },
            is_noexcept: false,
            trailing_ret_type: None,
        };
        let decls = vec![
            poly,
            plain,
            // typeid(p): 多态类的引用 → 动态路径
            fn_of(
                "dyn_ty",
                Some(("p", MangleType::lref(Box::new(MangleType::Class("Poly".into()))))),
                CppExpr::Typeid(Box::new(CppExpr::Ident("p".into()))),
            ),
            // typeid(o): 非多态类对象 → 静态路径
            fn_of(
                "static_ty",
                Some(("o", MangleType::Class("Plain".into()))),
                CppExpr::Typeid(Box::new(CppExpr::Ident("o".into()))),
            ),
            // typeid(T): 总是静态路径 (即使 T 是多态类)
            fn_of("type_ty", None, CppExpr::TypeidType(MangleType::Class("Poly".into()))),
        ];
        sema.build_hir_from_decls(&decls).expect("build error");
        let hir = sema.into_hir();
        let mut dyn_cnt = 0;
        let mut ref_cnt = 0;
        for e in &hir.exprs {
            match e.kind {
                HirExprKind::TypeInfoDyn(_) => dyn_cnt += 1,
                HirExprKind::TypeInfoRef(_) => ref_cnt += 1,
                _ => {},
            }
        }
        assert_eq!(dyn_cnt, 1, "只有多态 glvalue 的 typeid 走动态路径");
        assert_eq!(ref_cnt, 2, "非多态对象与 typeid(T) 走静态 typeinfo 符号");
    }

    /// [conv.func] 必须参与重载候选排名: 函数名实能绑函数指针形参。
    ///
    /// 少了它 `is >> std::ws` (`istream& operator>>(istream& (*)(istream&))`)
    /// 全部候选不可行, `try_binary_operator_overload` 返回 `None`, sema 退到
    /// **内建 `>>`** —— 拿流对象指针去做 `shr`, `this` 成垃圾 → 运行期段错。
    #[test]
    fn conv_func_lets_a_function_name_bind_a_function_pointer_param() {
        let istream = CxxType::lref(Box::new(CxxType::Class(ClassId(7))));
        let fn_ty = CxxType::Function {
            ret: Box::new(istream.clone()),
            params: vec![istream.clone()],
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        // 形参: `istream& (*)(istream&)`
        let param = CxxType::ptr(Box::new(fn_ty.clone()));
        assert_eq!(
            Sema::op_arg_rank(&fn_ty, &param),
            Some(0),
            "[conv.func] 在标准转换序列里是精确匹配等级"
        );
        // 签名不同 (形参数不一样) 不能靠 [conv.func] 硬凑
        let other = CxxType::Function {
            ret: Box::new(istream.clone()),
            params: vec![],
            is_const: false,
            is_volatile: false,
            ref_qual: None,
        };
        assert_eq!(Sema::op_arg_rank(&other, &param), None, "签名不等价的函数不可行");
        // 函数名也不能绑到"指向普通对象"的指针形参
        assert_eq!(
            Sema::op_arg_rank(
                &fn_ty,
                &CxxType::ptr(Box::new(CxxType::Integer {
                    bits: 8,
                    signed: true
                }))
            ),
            None,
            "[conv.func] 只造函数指针, 不能当 void*/char* 用"
        );
        // 反过来: 真正的函数指针实参仍走同类型精确匹配 (未被新分支搞坏)
        assert_eq!(Sema::op_arg_rank(&param, &param), Some(0));
    }

    /// [basic.link]: 函数/块作用域里声明的名字（形参、局部量）没有 linkage,
    /// 不得领 namespace 前缀链接名 —— lower_ir 以「linkage_name 是 Some」为
    /// 静态存储对象的唯一判据, 错了就会去读一个从未写入的槽。
    #[test]
    fn function_and_block_scope_names_have_no_linkage_name() {
        let mut sema = Sema::new();
        let i32ty = CxxType::Integer {
            bits: 32,
            signed: true,
        };
        let ns =
            sema.add_symbol("std".into(), CxxSymbolKind::Namespace, CxxType::Void, Access::Public);
        let ns_scope = sema.push_scope(ScopeKind::Namespace);
        sema.scopes[ns_scope.0].owner_symbol = Some(ns);
        // namespace 作用域的函数: 前缀链接名照旧
        let f =
            sema.add_symbol("ws".into(), CxxSymbolKind::Function, CxxType::Void, Access::Public);
        assert_eq!(
            sema.get_symbol(f).unwrap().linkage_name.as_deref(),
            Some("std_ws"),
            "namespace 作用域成员仍拿前缀链接名"
        );
        // 进入函数作用域后登记的形参: 无 linkage
        sema.push_scope(ScopeKind::Function);
        let p =
            sema.add_symbol("is".into(), CxxSymbolKind::Variable, i32ty.clone(), Access::Public);
        assert_eq!(
            sema.get_symbol(p).unwrap().linkage_name,
            None,
            "形参不得拿 namespace 前缀名 (否则被当成函数局部 static)"
        );
        // 块作用域里的局部量同样
        sema.push_scope(ScopeKind::Block);
        let v = sema.add_symbol("tmp".into(), CxxSymbolKind::Variable, i32ty, Access::Public);
        assert_eq!(sema.get_symbol(v).unwrap().linkage_name, None, "块作用域局部量不得拿前缀名");
        // 回到 namespace 作用域后仍正常拿前缀名 (不是整个表而失效)
        sema.pop_scope();
        sema.pop_scope();
        let g = sema.add_symbol("x".into(), CxxSymbolKind::Variable, CxxType::Void, Access::Public);
        assert_eq!(sema.get_symbol(g).unwrap().linkage_name.as_deref(), Some("std_x"));
    }

    // === M26.1 (native): noexcept(expr) 谓词单元测试 ===

    /// 辅助: 解析 C++ 源 → 建 HIR (含 noexcept 异常规范预扫描)。
    fn build_sema_from_src(src: &str) -> Sema {
        let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("build ok");
        sema
    }

    /// 按名字取已登记的类 id (测试用; 找不到直接 panic 并给出类名)。
    fn class_id_named(sema: &Sema, name: &str) -> ClassId {
        sema.lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(sema.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Class)))
            .map(ClassId::from)
            .unwrap_or_else(|| panic!("类 '{}' 未登记", name))
    }

    fn call(target: CppExpr, args: Vec<CppExpr>) -> CppExpr {
        CppExpr::Call(Box::new(target), args)
    }

    /// D201-B: 按名字取**自由函数**符号并返回它登记到的返回类型。
    ///
    /// 只用来做断言, 不参与任何语义判定 —— 推导的真源仍是
    /// [`Sema::deduce_ret_from_body`] / [`Sema::deduced_ret_mode`]。
    fn deduced_ret_of(sema: &Sema, name: &str) -> CxxType {
        let sym = sema
            .lookup_unqualified(name)
            .into_iter()
            .find(|&s| matches!(sema.get_symbol(s).map(|x| x.kind), Some(CxxSymbolKind::Function)))
            .unwrap_or_else(|| panic!("自由函数 '{name}' 未登记"));
        match &sema.get_symbol(sym).expect("符号必在表内").ty {
            CxxType::Function { ret, .. } => (**ret).clone(),
            other => panic!("'{name}' 登记的不是函数类型: {other:?}"),
        }
    }

    /// D201-B: [dcl.type.auto.deduct]/2 vs /3 —— 同一个函数体, `auto` 与
    /// `decltype(auto)` 推出的返回类型**必须不同**:
    ///   * `auto` 按「转换后的类型」推导, 引用性被抹掉 → `int`;
    ///   * `decltype(auto)` 按 decltype 规则推导, `return x;` 的 `x` 是具名左值
    ///     → `int&` (引用**保留**)。
    ///
    /// 语义层 (D176-C) 早已实现 (`DeduceRet::{Auto, DecltypeAuto}`), 本用例守的是
    /// **parser 把 `decltype(auto)` 声明符喂进同一台机器**这条线: 修前它根本到不了
    /// sema (顶层容错降级 `CppDecl::Opaque`, 硬报 `unsupported opaque declaration:
    /// (auto) g`)。若将来 parser 退化成把 `decltype(auto)` 折成 `Auto`, 本用例即刻翻牙。
    #[test]
    fn d201b_decltype_auto_keeps_reference_where_auto_decays() {
        let auto_sema = build_sema_from_src("int gl;\nauto f(int& x) { return x; }\n");
        let da_sema = build_sema_from_src("int gl;\ndecltype(auto) g(int& x) { return x; }\n");
        assert_eq!(
            deduced_ret_of(&auto_sema, "f"),
            CxxType::Integer {
                bits: 32,
                signed: true
            },
            "auto 必须 decay 掉引用 ([dcl.type.auto.deduct]/2)"
        );
        let got = deduced_ret_of(&da_sema, "g");
        match &got {
            CxxType::LValueRef { to, .. } => assert_eq!(
                (**to).clone(),
                CxxType::Integer {
                    bits: 32,
                    signed: true
                },
                "decltype(auto) 必须是 int&, 不是别的: {got:?}"
            ),
            other => panic!("decltype(auto) 必须保留引用性 ([dcl.type.auto.deduct]/3), 实得 {other:?}"),
        }
    }

    /// D201-B 对照: 表达式是**纯右值**时两种拼写推出同一个类型 ——
    /// `return 1;` 不是具名左值, decltype 规则也给 `int`。这条防止「为了保留引用
    /// 而把所有 decltype(auto) 都硬编成引用」这种反向错法。
    #[test]
    fn d201b_decltype_auto_on_prvalue_return_matches_auto() {
        let sema = build_sema_from_src("decltype(auto) j() { return 1; }\nauto k() { return 1; }");
        let r = deduced_ret_of(&sema, "j");
        assert_eq!(
            r,
            CxxType::Integer {
                bits: 32,
                signed: true
            },
            "prvalue 的 decltype(auto) 必须与 auto 同为 int: {r:?}"
        );
        assert_eq!(r, deduced_ret_of(&sema, "k"));
    }

    /// D201-B: 指针返回 (`decltype(auto) p() { return &global; }`) 既不是引用也不
    /// 是 prvalue-to-decay 的情形, 两种拼写同得 `int*` —— 钉住「DecltypeAuto 叶子
    /// 走的是同一条 deduce 机器, 不是一条新支」。
    #[test]
    fn d201b_decltype_auto_deduces_pointer_return() {
        let sema =
            build_sema_from_src("int global;\ndecltype(auto) p() { return &global; }\n");
        let got = deduced_ret_of(&sema, "p");
        assert!(
            matches!(got, CxxType::Pointer { .. }),
            "应推出指针类型, 实得 {got:?}"
        );
    }

    /// D201-B: 类内 `decltype(auto) mf(int& x)` —— 顶层那条 `is_type_kw_or_qual`
    /// 集合同样不含 `CppKw::Decltype`, 修前整条成员声明被**类体**容错降级成成员位
    /// Opaque (不硬报错, 而是静默丢成员), 到调用点才报 `member 'mf' not found`。
    /// 症状与根因隔了一个阶段, 故单独一条用例守住「成员确实被登记」。
    #[test]
    fn d201b_in_class_decltype_auto_member_is_registered_and_keeps_reference() {
        let sema =
            build_sema_from_src("int gl;\nstruct S { decltype(auto) mf(int& x) { return x; } };\n");
        let class = class_id_named(&sema, "S");
        let syms = sema.lookup_in_class(class, "mf");
        assert_eq!(
            syms.0.len(),
            1,
            "成员函数必须登记 (静默丢成员是修前的表现): {:?}",
            syms.0
        );
        let m = sema.get_symbol(syms.0[0]).expect("符号必在表内");
        let CxxType::Function { ret, .. } = &m.ty else {
            panic!("mf 登记的不是函数类型: {:?}", m.ty)
        };
        assert!(
            matches!(&**ret, CxxType::LValueRef { .. }),
            "类内 decltype(auto) 同样要保留引用性: {ret:?}"
        );
    }

    /// D201: [temp.spec]/6 —— 显式特化的**声明** (`template<> class A<void>;`)
    /// 只声明实体、**不定义**, 因此不得在符号表里产生任何类实体; 真正定义它的那条
    /// 声明照常登记。替身头 `bits/memoryfwd.h:66` 每份 C++ TU 都会拉进来。
    /// 修前这里是硬报 `unsupported opaque declaration: <> class allocator<void>;`,
    /// 一条声明拖垮整份 TU。
    #[test]
    fn d201_full_spec_declaration_defines_no_entity_in_sema() {
        let decl_then_def = "template<typename T> struct alloc { long w; };\n\
                             template<> struct alloc<void>;\n\
                             template<> struct alloc<void> { int w; };\n\
                             alloc<void> a;\n";
        let only_def = "template<typename T> struct alloc { long w; };\n\
                        template<> struct alloc<void> { int w; };\n\
                        alloc<void> a;\n";
        // 两条源码都必须走得通 (修前第一条直接 Err)。
        let s1 = build_sema_from_src(decl_then_def);
        let s2 = build_sema_from_src(only_def);
        // 「只有一个实体」的可执行判据: 变量 `a` 的类型在两边完全一致。
        let var_ty = |sema: &Sema| -> CxxType {
            let sym = sema
                .lookup_unqualified("a")
                .into_iter()
                .next()
                .expect("`a` 必须已登记");
            sema.get_symbol(sym).expect("符号必在表内").ty.clone()
        };
        assert_eq!(
            var_ty(&s1),
            var_ty(&s2),
            "先声明后定义必须与只有定义**同一个类型**, 不多出第二枚实体"
        );
    }

    /// D201: 声明形态的**后置**书写序 (`定义; 声明;`) 同样不得多出一枚实体。
    #[test]
    fn d201_full_spec_declaration_after_definition_defines_no_entity() {
        let def_then_decl = "template<typename T> struct alloc { long w; };\n\
                             template<> struct alloc<void> { int w; };\n\
                             template<> struct alloc<void>;\n\
                             alloc<void> a;\n";
        let s = build_sema_from_src(def_then_decl);
        assert_eq!(
            s.lookup_unqualified("a").len(),
            1,
            "后补的声明不得让 `a` 变成两枚候选"
        );
    }

    /// D201: 一条**从未被使用**的显式特化声明必须原样通过 ([temp.spec]/6:
    /// 声明本身合法, 定义可以在别的头/TU 里)。真实触发源正是这个形状:
    /// 替身头 `bits/memoryfwd.h:66` 只声明 `allocator<void>`, 定义体在
    /// `<memory>` 一侧, 而只包含 `<new>`/`<type_traits>` 的 TU 从不拉它。
    #[test]
    fn d201_undeclared_use_free_full_spec_declaration_is_accepted() {
        if let Err(e) = hir_of_src(
            "template<typename T> struct alloc { long w; };\n\
             template<> struct alloc<void>;\n",
        ) {
            panic!("只有声明、没有任何使用的特化必须通过 (修前: {e})");
        }
    }

    #[test]
    fn noexcept_predicate_follows_exception_spec_not_body() {
        // g++ 真值: 谓词只由异常规范决定 —— 无说明符函数即使体内永不
        // 构造 throw 也 potentially-throwing; 声明 noexcept 的函数即使体内
        // 真 throw 也判不抛 (运行时 terminate, 谓词不变)。
        let src = r#"
int unsafe_fn(int x) { return x; }
int risky_fn(int x) { throw 1; return x; }
int safe_fn(int x) noexcept { return x; }
struct Widget {
    Widget() {}
    int safe() noexcept { return 1; }
    int risky();
};
Widget gw;
struct Pod {
    int x;
};
struct Holder {
    Widget w;
};
"#;
        let sema = build_sema_from_src(src);
        // 自由函数: 按异常规范
        assert!(sema.noexcept_predicate_holds(&call(
            CppExpr::Ident("safe_fn".into()),
            vec![CppExpr::IntLit(1)],
        )));
        assert!(!sema.noexcept_predicate_holds(&call(
            CppExpr::Ident("unsafe_fn".into()),
            vec![CppExpr::IntLit(1)],
        )));
        // 传递性边界: risky_fn 体内真 throw 与 unsafe_fn 同构, 谓词结果必须相同
        assert!(!sema.noexcept_predicate_holds(&call(
            CppExpr::Ident("risky_fn".into()),
            vec![CppExpr::IntLit(1)],
        )));
        // 成员调用: 经接收者类名解析到 `Class::m` 键
        assert!(sema.noexcept_predicate_holds(&call(
            CppExpr::Member(Box::new(CppExpr::Ident("gw".into())), "safe".into()),
            vec![],
        )));
        assert!(!sema.noexcept_predicate_holds(&call(
            CppExpr::Member(Box::new(CppExpr::Ident("gw".into())), "risky".into()),
            vec![],
        )));
        // 隐式默认构造 (POD) 不抛; 用户 `Widget() {}` 无说明符 → 可抛
        assert!(sema.noexcept_predicate_holds(&call(CppExpr::Ident("Pod".into()), vec![],)));
        assert!(!sema.noexcept_predicate_holds(&call(CppExpr::Ident("Widget".into()), vec![],)));
        // 隐式 ctor 对成员传递推导: Holder 的 Widget 成员 ctor 可抛 → Holder() 可抛
        assert!(!sema.noexcept_predicate_holds(&call(CppExpr::Ident("Holder".into()), vec![],)));
        // new 总可能 bad_alloc; 字面量/内建运算/cast 不抛
        assert!(!sema.noexcept_predicate_holds(&CppExpr::New("int".into(), vec![])));
        assert!(sema.noexcept_predicate_holds(&CppExpr::IntLit(1)));
        assert!(sema.noexcept_predicate_holds(&CppExpr::Cast(
            MangleType::Int,
            Box::new(CppExpr::FloatLit("1.5".into())),
        )));
    }

    #[test]
    fn noexcept_predicate_rejects_polymorphic_typeid_deref() {
        // g++: typeid(*p) 对多态类型可抛 bad_typeid; typeid(静态类型) 不抛
        let src = r#"
struct Poly {
    virtual int f() { return 1; }
};
struct Plain {
    int x;
};
Poly* pp;
Plain* qp;
"#;
        let sema = build_sema_from_src(src);
        assert!(!sema.noexcept_predicate_holds(&CppExpr::Typeid(Box::new(CppExpr::UnaryOp(
            UnaryOpKind::Deref,
            Box::new(CppExpr::Ident("pp".into()))
        ),))));
        assert!(sema.noexcept_predicate_holds(&CppExpr::Typeid(Box::new(CppExpr::UnaryOp(
            UnaryOpKind::Deref,
            Box::new(CppExpr::Ident("qp".into()))
        ),))));
        assert!(
            sema.noexcept_predicate_holds(&CppExpr::TypeidType(MangleType::Class("Poly".into()),))
        );
    }

    // ===== Stage 7 对象模型: 多继承下的虚函数登记 =====

    /// 类名 -> ClassId (测试里按名取类, 不依赖符号登记顺序)。
    fn class_id_of(sema: &Sema, name: &str) -> ClassId {
        ClassId::from(
            sema.lookup_unqualified(name)
                .into_iter()
                .find(|&id| {
                    matches!(sema.get_symbol(id).map(|s| s.kind), Some(CxxSymbolKind::Class))
                })
                .unwrap_or_else(|| panic!("类 {} 未登记", name)),
        )
    }

    /// 本类 `virtual_methods` 里的方法名 (按登记顺序)。
    fn virtual_method_names(sema: &Sema, class: &str) -> Vec<String> {
        let cid = class_id_of(sema, class);
        sema.get_class_info(cid)
            .map(|info| {
                info.virtual_methods
                    .iter()
                    .map(|vm| {
                        sema.get_symbol(vm.symbol)
                            .map(|s| s.name.clone())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 本类 `virtual_methods` 里每条记录被重写的基方法名。
    fn overridden_base_names(sema: &Sema, class: &str) -> Vec<Option<String>> {
        let cid = class_id_of(sema, class);
        sema.get_class_info(cid)
            .map(|info| {
                info.virtual_methods
                    .iter()
                    .map(|vm| {
                        vm.overrides
                            .and_then(|b| sema.get_symbol(b).map(|s| s.name.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    const MI_RTTI_SRC: &str = r#"
struct Base { virtual ~Base() {} virtual int id() { return 1; } };
struct Other { virtual ~Other() {} virtual int oid() { return 100; } };
struct Mid : Base { int id() override { return 2; } };
struct Leaf : Mid, Other { int id() override { return 3; } int oid() override { return 200; } };
"#;

    #[test]
    fn multi_inheritance_overrides_keep_their_own_entries() {
        // 回归 (dynamic_cast 运行期互操作): `Leaf : Mid, Other` 中 `id` 继承
        // `Mid` 链的槽号 1, `oid` 继承 `Other` 链的槽号 1 —— 旧代码用
        // `vm.slot == slot` 做既有条目匹配, 后登记的 `oid` 把 `id` 整条顶掉,
        // `Leaf::id` 因此不是虚函数, vtable 里留下基类实现。
        let sema = build_sema_from_src(MI_RTTI_SRC);
        let names = virtual_method_names(&sema, "Leaf");
        assert_eq!(
            names,
            vec!["id".to_string(), "oid".to_string(), "~Leaf".to_string()],
            "多继承下两条基链的 override 必须各自成条 (按登记序); 末条是 sema \
             为 `Leaf` 合成的隐式虚析构 —— `Base`/`Other` 都有虚析构, `Leaf` 必须\
             重写那条槽, 否则 `_ZTV4Leaf` 的析构槽留着基类实现 (`delete (Base*)l`\
             只销毁基类半截)"
        );
        assert_eq!(
            overridden_base_names(&sema, "Leaf"),
            vec![
                Some("id".to_string()),
                Some("oid".to_string()),
                // 隐式析构指回主基类链 (`Mid`) 上那条被重写的虚析构
                Some("~Mid".to_string()),
            ],
            "每条记录必须指回自己那条基链的被重写方法"
        );
        // 单继承链上的重写仍保持基类槽号 (重写不换槽)
        let mid = class_id_of(&sema, "Mid");
        let leaf = class_id_of(&sema, "Leaf");
        let mid_slot = sema
            .get_class_info(mid)
            .unwrap()
            .virtual_methods
            .iter()
            .find(|vm| {
                sema.get_symbol(vm.symbol)
                    .map(|s| s.name == "id")
                    .unwrap_or(false)
            })
            .unwrap()
            .slot;
        let leaf_id_slot = sema
            .get_class_info(leaf)
            .unwrap()
            .virtual_methods
            .iter()
            .find(|vm| {
                sema.get_symbol(vm.symbol)
                    .map(|s| s.name == "id")
                    .unwrap_or(false)
            })
            .unwrap()
            .slot;
        assert_eq!(leaf_id_slot, mid_slot, "重写不得改变基链上的槽号");
    }

    #[test]
    fn multi_inheritance_virtual_dtor_keeps_own_entry() {
        // 析构登记路径与 Method 路径同构: 同样不得用槽号做匹配键。
        let src = r#"
struct A { virtual ~A() {} virtual int f() { return 1; } };
struct B { virtual ~B() {} virtual int g() { return 2; } };
struct C : A, B { ~C() override {} int f() override { return 3; } int g() override { return 4; } };
"#;
        let sema = build_sema_from_src(src);
        let names = virtual_method_names(&sema, "C");
        assert_eq!(
            names,
            vec!["~C".to_string(), "f".to_string(), "g".to_string()],
            "虚析构 + 两条基链的 override 都得各自登记"
        );
    }

    /// `delete p` 的四种点型场景 (多态基类指针 / 多态派生类指针 / 非多态但有
    /// 用户析构 / 无需析构的聚合) 加一个 `delete[]`。
    const DELETE_DTOR_SRC: &str = r#"
struct Base { virtual ~Base() {} virtual int id() { return 1; } };
struct Derived : Base { ~Derived() override {} };
struct Plain { int v; ~Plain() {} };
struct NoDtor { int v; };
int main() {
    Base* pb = 0;
    delete pb;
    Derived* pd = 0;
    delete pd;
    Plain* pp = 0;
    delete pp;
    NoDtor* pn = 0;
    delete pn;
    Base* arr = 0;
    delete[] arr;
    return 0;
}
"#;

    /// 本类虚析构所占的槽号 (未登记时 `None`)。
    fn virtual_dtor_slot(sema: &Sema, class: &str) -> Option<usize> {
        let cid = class_id_of(sema, class);
        let info = sema.get_class_info(cid)?;
        let dtor = info.destructor?;
        info.virtual_methods
            .iter()
            .find(|vm| vm.symbol == dtor)
            .map(|vm| vm.slot)
    }

    #[test]
    fn delete_picks_the_dtor_call_required_by_pointee_type() {
        // C++ [expr.delete]/3: 点型是多态类 → 必须走 vtable 的虚析构槽;
        // 非多态但有析构 → 直调本类 complete 析构; 平凡类/标量 → `None`。
        // 早期 sema 完全不算这件事, `lower_delete` 只发 `operator delete`,
        // 于是 `delete pb` 根本不跑析构 (实测计数全局始终为 0)。
        let sema = build_sema_from_src(DELETE_DTOR_SRC);
        let dels: Vec<crate::cpp::hir::HirExprKind> = sema
            .hir
            .exprs
            .iter()
            .filter(|e| matches!(e.kind, crate::cpp::hir::HirExprKind::Delete { .. }))
            .map(|e| e.kind.clone())
            .collect();
        assert_eq!(dels.len(), 5, "夹具里应有 5 个 delete 表达式");
        let info_of = |i: usize| match &dels[i] {
            crate::cpp::hir::HirExprKind::Delete { dtor, is_array, .. } => (*dtor, *is_array),
            _ => unreachable!(),
        };

        let base = class_id_of(&sema, "Base");
        let derived = class_id_of(&sema, "Derived");
        let plain = class_id_of(&sema, "Plain");
        // 重写不换槽: Derived 的虚析构与 Base 共用同一条槽。
        let dtor_slot = virtual_dtor_slot(&sema, "Base");
        assert_eq!(dtor_slot, virtual_dtor_slot(&sema, "Derived"));
        let dtor_slot = dtor_slot.expect("Base 的虚析构必须登记进 virtual_methods");

        assert_eq!(
            info_of(0).0,
            Some(crate::cpp::hir::HirDeleteDtor::VirtualDtor {
                class: base,
                slot: dtor_slot,
            }),
            "delete (Base*)pd 必须按点型多态属性走 vtable 虚析构槽"
        );
        assert_eq!(
            info_of(1).0,
            Some(crate::cpp::hir::HirDeleteDtor::VirtualDtor {
                class: derived,
                slot: dtor_slot,
            }),
            "delete pd 同样虚派发 (动态类型即点型, 行为等价于直调)"
        );
        assert_eq!(
            info_of(2).0,
            Some(crate::cpp::hir::HirDeleteDtor::Direct { class: plain }),
            "非多态但有用户析构的类: 直调 complete 析构"
        );
        assert_eq!(info_of(3).0, None, "无需析构的聚合只释放内存 (不得凭空引入 undefined symbol)");
        let (arr_dtor, is_arr) = info_of(4);
        assert!(is_arr, "delete[] 必须记录数组形态");
        assert_eq!(arr_dtor, None, "数组逐元素逆序析构 + cookie 尚未实现, 此处显式不记析构目标");
    }

    /// 非限定继承成员使用的几种形态: 本类方法、虚基类方法、中间基类方法、
    /// MI 主/次基类方法、基类字段。
    const UNQUAL_BASE_LOOKUP_SRC: &str = r#"
struct VB { int v; virtual int vf() { return 1; } int gv() { return 2; } };
struct Mid : virtual VB { int mf() { return 3; } };
struct Fin : Mid { int use_vf() { return vf(); } int use_mf() { return mf(); } int read_v() { return v; } int own() { return 4; } int use_own() { return own(); } };
struct A { int x; virtual int a1() { return 5; } int ga() { return 6; } };
struct B { int y; virtual int b1() { return 7; } int gb() { return 8; } };
struct C : A, B { int call_a1() { return a1(); } int call_b1() { return b1(); } int call_ga() { return ga(); } int call_gb() { return gb(); } int read_y() { return y; } };
"#;

    /// 类 id → 类名。
    fn class_name(sema: &Sema, cid: ClassId) -> String {
        sema.get_symbol(cid.as_symbol())
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "?".to_string())
    }

    /// 把一个表达式渲染成简短形状串, 供断言 `this` 实参的子对象调整。
    fn expr_shape(sema: &Sema, id: crate::cpp::hir::HirExprId) -> String {
        use crate::cpp::hir::HirExprKind as K;
        match &sema.hir.exprs[id.0].kind {
            K::This => "this".to_string(),
            K::BaseCast { from, to, .. } => {
                format!("BaseCast({}->{})", class_name(sema, *from), class_name(sema, *to))
            },
            K::VBaseAdjust { from, to, .. } => {
                format!("VBaseAdjust({}->{})", class_name(sema, *from), class_name(sema, *to))
            },
            K::AddressOf(e) => format!("AddressOf({})", expr_shape(sema, *e)),
            _ => "<other>".to_string(),
        }
    }

    /// 收集成员调用点: (方法名, 是否虚派发, 首个实参即 this 的形状)。
    fn member_call_this_shapes(sema: &Sema) -> Vec<(String, bool, String)> {
        use crate::cpp::hir::{HirCallee, HirExprKind};
        let mut out = Vec::new();
        for e in &sema.hir.exprs {
            let (callee, args) = match &e.kind {
                HirExprKind::Call { callee, args } => (callee, args),
                _ => continue,
            };
            let (name, is_virtual) = match callee {
                HirCallee::Direct(sym) => (
                    sema.get_symbol(*sym)
                        .map(|s| s.name.clone())
                        .unwrap_or_default(),
                    false,
                ),
                HirCallee::Virtual { method, .. } => (
                    sema.get_symbol(*method)
                        .map(|s| s.name.clone())
                        .unwrap_or_default(),
                    true,
                ),
                _ => continue,
            };
            let shape = args
                .first()
                .map(|id| expr_shape(sema, *id))
                .unwrap_or_else(|| "<no-this>".to_string());
            out.push((name, is_virtual, shape));
        }
        out
    }

    /// 收集字段访问点: (字段名, 对象表达式形状)。
    fn field_object_shapes(sema: &Sema) -> Vec<(String, String)> {
        use crate::cpp::hir::HirExprKind;
        let mut out = Vec::new();
        for e in &sema.hir.exprs {
            if let HirExprKind::FieldAccess { object, field } = &e.kind {
                let name = sema
                    .get_symbol(*field)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                out.push((name, expr_shape(sema, *object)));
            }
        }
        out
    }

    #[test]
    fn unqualified_inherited_members_bind_this_to_the_member_subobject() {
        // 任务 4: 派生类成员内 `return prot();` 一类非限定名字必须沿基类链
        // (含虚基) 解析。此前 sema 的 `lookup_unqualified` 只走词法作用域链,
        // 基类成员全部报 `undeclared identifier`。
        //
        // 名字解析只是半个问题: [class.member.lookup]/1 之后隐式 `this` 必须
        // 转换到**成员所属子对象**, 否则 MI 次基类 / 虚基类的方法体按自己的
        // 布局读 `this->field` 会读到别的子对象 (实测 `C : A, B` 里裸调 `b1()`
        // 把 B::y 读成 A::x, dcc 47 / g++ 43; 虚基 `vf()` 读到 0)。
        let sema = build_sema_from_src(UNQUAL_BASE_LOOKUP_SRC);
        let shapes = member_call_this_shapes(&sema);
        let get = |name: &str| -> (bool, String) {
            let hit: Vec<_> = shapes.iter().filter(|(n, _, _)| n == name).collect();
            assert_eq!(hit.len(), 1, "调用点 {} 应恰好一个, 实际 {:?}", name, shapes);
            (hit[0].1, hit[0].2.clone())
        };

        // 1) 虚基方法: 虚派发 + this 经 vbtable 运行期调整
        assert_eq!(
            get("vf"),
            (true, "VBaseAdjust(Fin->VB)".to_string()),
            "虚基虚函数: 槽号照本类链, this 必须是虚基子对象"
        );
        // 2) 中间基类非虚方法: 直调 + BaseCast 到 Mid 子对象
        assert_eq!(
            get("mf"),
            (false, "BaseCast(Fin->Mid)".to_string()),
            "非虚基类方法必须直调, this 折到该基类子对象"
        );
        // 3) MI 次基类的虚/非虚方法
        assert_eq!(get("b1"), (true, "BaseCast(C->B)".to_string()));
        assert_eq!(get("gb"), (false, "BaseCast(C->B)".to_string()));
        // 4) 主基类 (偏移 0) 同样显式成 BaseCast, 与 g++ 同构且不影响正确性
        assert_eq!(get("a1"), (true, "BaseCast(C->A)".to_string()));
        assert_eq!(get("ga"), (false, "BaseCast(C->A)".to_string()));
        // 5) 本类自有方法: 不得凭空插入任何子对象转换
        assert_eq!(get("own"), (false, "this".to_string()));

        // 6) 基类字段的非限定读写也走同一调整链
        let fields = field_object_shapes(&sema);
        assert!(
            fields
                .iter()
                .any(|(n, s)| n == "y" && s == "BaseCast(C->B)"),
            "C::read_y 里的 `y` 必须折到 B 子对象, 实际 {:?}",
            fields
        );
        assert!(
            fields
                .iter()
                .any(|(n, s)| n == "v" && s == "VBaseAdjust(Fin->VB)"),
            "Fin::read_v 里的虚基字段 `v` 必须走 vbtable, 实际 {:?}",
            fields
        );
    }

    #[test]
    fn d77_static_member_functions_are_declared_and_called_without_this() {
        // 静态成员函数 (`static` 成员) 虽 `kind==Method` 却**没有 `this`**: 必须
        // 按自由函数那样登记 (符号 `is_static=true`) 并调用 (不隐式补 this)。
        // 此前调用分派只看「被调是 Method 且当前在类内」就当隐式 `this->m()`
        // 补 this 并对成员做 base-adjust, 于是在**无关类的成员函数体内**限定
        // 调用**他类的静态成员函数** (libcpp `line-map.cc` 的真实形状:
        // `line_maps::get_range_from_pos` 里 `source_range::from_location`) 会
        // 报 `member does not belong to this class hierarchy`; 本类裸调本类
        // 静态函数则被塞进多余的 this (潜在静默错值)。
        let src = r#"
struct source_range {
    int m_start;
    int m_finish;
    static source_range from_location(int loc) {
        source_range r; r.m_start = loc; r.m_finish = loc + 1; return r;
    }
};
class line_maps {
public:
    int base;
    int get_field() { return base; }                          // 实例成员 (反护栏)
    void g_field() {}
    source_range probe(int loc) {
        source_range r = source_range::from_location(loc);    // 他类限定静态调用
        base = 1;                                             // this->base 正常
        g_field();                                            // 本类实例方法 (this)
        return r;
    }
};
"#;
        let sema = build_sema_from_src(src);

        // 1) 符号级真源: 静态成员函数 is_static=true, 实例成员函数 is_static=false。
        let is_static_named = |name: &str| -> bool {
            sema.symbols
                .iter()
                .find(|s| s.name == name && matches!(s.kind, CxxSymbolKind::Method))
                .map(|s| s.is_static)
                .unwrap_or_else(|| panic!("方法 '{}' 未登记为 Method", name))
        };
        assert!(is_static_named("from_location"), "静态成员函数须 is_static=true");
        assert!(!is_static_named("get_field"), "实例成员函数须 is_static=false");
        assert!(!is_static_named("g_field"), "实例成员函数须 is_static=false");

        // 2) 调用级: 静态调用的首个实参绝不能是 `this` (须是真形参 `loc`);
        //    实例调用的首个实参必须是 `this` (反护栏: 修静态没弄坏实例绑定)。
        let shapes = member_call_this_shapes(&sema);
        let first_arg_shape = |name: &str| -> String {
            let hit: Vec<_> = shapes.iter().filter(|(n, _, _)| n == name).collect();
            assert_eq!(hit.len(), 1, "调用点 {} 应恰好一个, 实际 {:?}", name, shapes);
            hit[0].2.clone()
        };
        assert_ne!(
            first_arg_shape("from_location"),
            "this",
            "静态成员函数调用不得隐式补 this (首个实参须是真形参)"
        );
        assert_eq!(first_arg_shape("g_field"), "this", "实例成员函数调用仍须绑定 this (反护栏)");
    }

    #[test]
    fn d77_out_of_class_static_definition_does_not_clear_is_static() {
        // 静态成员函数「类内声明 + 类外定义」: C++ 规定类外定义**不得重复
        // `static`** ([class.mem]/1), 那条 CppDecl 的 is_static 为 false。
        // 若 `build_function` 把符号的 is_static 直接赋值 (而非 OR 吸收),
        // 类外定义会把类内声明登记的 true 降级为 false → 调用点(已按无
        // this 发射)与定义(被塞回 this 形参)错位。对**取对象引用并解引用**
        // 的静态函数 (libcpp `Ledger::total_of` 同形), 错位会直接段错误。
        let src = r#"
class Ledger {
public:
    int open_;
    // 类内声明为静态 (is_static=true), 类外定义不重复 static。
    static int total_of(const Ledger& a, const Ledger& b);
    int call_total_of(const Ledger& b) { return total_of(*this, b); }
};
int Ledger::total_of(const Ledger& a, const Ledger& b) { return a.open_ + b.open_; }
"#;
        let sema = build_sema_from_src(src);
        // 1) 符号级: 类外定义处理完后, total_of 仍须 is_static=true (OR 吸收)。
        let total_static = sema
            .symbols
            .iter()
            .find(|s| s.name == "total_of" && matches!(s.kind, CxxSymbolKind::Method))
            .map(|s| s.is_static)
            .unwrap_or_else(|| panic!("方法 'total_of' 未登记为 Method"));
        assert!(total_static, "类外定义不得把静态成员函数的 is_static 降级为 false");
        // 2) 调用级: 本类成员体内裸调该静态函数仍不得隐式补 this。
        let shapes = member_call_this_shapes(&sema);
        let hit: Vec<_> = shapes.iter().filter(|(n, _, _)| n == "total_of").collect();
        assert_eq!(hit.len(), 1, "total_of 调用点应恰好一个, 实际 {:?}", shapes);
        assert_ne!(hit[0].2, "this", "类外定义的静态函数调用仍不得隐式补 this (错位护栏)");
    }

    #[test]
    fn unqualified_lookup_still_rejects_names_absent_from_the_base_chain() {
        // 基类链回退不得把拼错的名字静默吞掉: 整条链 (含虚基) 都没有时
        // 仍必须按 [basic.lookup.unqual] 报 undeclared。
        let src = r#"
struct VB { int v; virtual int vf() { return 1; } };
struct Mid : virtual VB { int mf() { return 3; } };
struct Fin : Mid { int use_missing() { return nowhere_to_find(); } };
"#;
        let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        let mut sema = Sema::new();
        let err = sema
            .build_hir_from_decls(&decls)
            .expect_err("基类链上不存在的名字必须报错");
        assert!(err.contains("undeclared identifier: nowhere_to_find"), "实际诊断: {}", err);
    }

    /// [class.mem]/6 + [basic.lookup.unqual]/1: 类体是**完整上下文**, 成员函数体
    /// 里可以引用类里任何成员, 与声明顺序无关。早前实现「登记一个成员就立刻构建
    /// 它的函数体」, 于是先声明的体看不到后声明的成员, 两个出口都报硬错。
    const COMPLETE_CLASS_CONTEXT_SRC: &str = r#"
class LT {
public:
    LT() : f(nullptr), own(false) {}
    // 移动构造形状 (libcpp label-text.h:46): 显式对象 + 后声明 + private
    LT(LT&& other) : f(other.f), own(other.own) { other.release(); }
    // 隐式 this 的非限定调用, 目标都排在调用者之后
    int use_later() { release(); return take_it(); }
    // 类外定义的成员: 类内只有原型, 且原型排在调用者之后
    int via_decl_only() { return own_tail(); }
    // 显式对象调用 private 成员函数 + private 数据成员 (两者都在类尾部)
    void give_away(LT& o) { o.release(); o.f = nullptr; }
    ~LT() { release(); }
private:
    int take_it() { return counted(); }
    int counted() { return 42; }
    int own_tail();
    void release() { f = nullptr; own = false; }
    char* f;
    bool own;
};
int LT::own_tail() { return 7; }
struct B { int bp; B() : bp(1) {} int call_tail() { return tail() * 2; } int tail() { return 5; } };
struct D : B { int use_bases_tail() { return tail() + dtail(); } int dtail() { return 3; } };
struct Outer { struct Inner { int iv; Inner() : iv(1) {} int later() { return tail2() + iv; } int tail2() { return 9; } }; };
"#;

    #[test]
    fn class_body_is_a_complete_context_for_later_declared_members() {
        let sema = build_sema_from_src(COMPLETE_CLASS_CONTEXT_SRC);

        // 预声明遍必须只留**一个**方法符号 (重复符号会让布局层把同一虚函数
        // 登记成两条 vtable 槽), 且后向调用真的绑到了那条声明的符号。
        let lt = class_id_named(&sema, "LT");
        let info = sema.get_class_info(lt).expect("LT class info");
        let before = info.methods.len();
        let mut uniq: Vec<SymbolId> = info.methods.clone();
        uniq.sort_by_key(|s| s.0);
        uniq.dedup();
        assert_eq!(uniq.len(), before, "LT 的方法表出现重复符号");
        // `release` 是类尾部的 private 成员, 三处「先用后声明」都必须解析到它
        let release = *sema
            .lookup_in_class(lt, "release")
            .0
            .first()
            .expect("release 已登记");
        assert_eq!(
            info.methods.iter().filter(|&&s| s == release).count(),
            1,
            "release 在方法表里必须只有一条"
        );
        // 基类与嵌套类的完整上下文同样成立
        let d = class_id_named(&sema, "D");
        assert_eq!(sema.lookup_in_class(d, "dtail").0.len(), 1, "D::dtail 必须登记且只有一条");
        // 嵌套类登记在**外层类作用域**里, 所以要先从 Outer 的成员表拿到它
        let outer = class_id_named(&sema, "Outer");
        let inner = ClassId::from(
            *sema
                .lookup_in_class(outer, "Inner")
                .0
                .first()
                .expect("嵌套类 Inner 已登记"),
        );
        assert_eq!(
            sema.lookup_in_class(inner, "tail2").0.len(),
            1,
            "嵌套类 Inner::tail2 必须登记且只有一条"
        );
    }

    #[test]
    fn complete_class_context_still_rejects_absent_members() {
        // 预声明遍不得把「类里根本没有的成员」静默放行: 三个出口都要继续硬错。
        for (src, expected) in [
            (
                "struct Q { int f() { return absent_method(); } };",
                "undeclared identifier: absent_method",
            ),
            ("struct Q { int f() { Q o; return o.absent_field; } };", "not found"),
            (
                "struct Q { int f() { return absent_field; } };",
                "undeclared identifier: absent_field",
            ),
        ] {
            let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
            let decls = p.parse_top_level().expect("parse ok");
            let mut sema = Sema::new();
            let err = sema
                .build_hir_from_decls(&decls)
                .expect_err("不存在的成员必须报错");
            assert!(err.contains(expected), "实际诊断: {}", err);
        }
    }

    // ===== Stage 8.6 / 8.7 / 10.5: 模板与约束测试 =====

    #[test]
    fn test_instantiate_class() {
        // 注册一个类模板, 然后测试实例化
        let mut sema = Sema::new();
        // 测试实例化: 传入 int 作为模板参数 (注意: 需要先注册模板, 此处暂不完整测试注册流程, 仅验证 API 存在且调用不 panic)
        let ty_int = MangleType::Int;
        // 调用实例化, 对于未注册的模板, 应返回 None 而不是 panic
        let result = sema.instantiate_class("NonExistent", &[ty_int]);
        assert!(result.is_none(), "未注册的模板应返回 None");
        // API 存在性验证通过
    }

    #[test]
    fn test_pick_partial_exists() {
        // 简化: 验证 pick_partial 方法存在且不 panic 于空模板集合
        // pick_partial 只读符号表/模板注册表, 无需 mutable 绑定
        let sema = Sema::new();
        // 调用 pick_partial 对不存在的模板名
        let result = sema.pick_partial("NonExistent", &[MangleType::Int]);
        // 应返回 None, 而非 panic
        assert!(result.is_none());
    }

    #[test]
    fn test_evaluate_constraint_basic() {
        // 简化: 验证 evaluate_constraint 方法存在且不 panic
        // evaluate_constraint 只读模板注册表, 无需 mutable 绑定
        let sema = Sema::new();
        // 调用 evaluate_constraint 使用简单文本
        let result = sema.evaluate_constraint("true", &[], &[]);
        // 空约束应返回 Some(true)
        assert_eq!(result, Some(true));
    }

    // ===== D204: 类外成员定义的限定名带 template-id (gcc/wide-int.h:2061-2081) =====

    #[test]
    fn zz_d204_bisect2() {
        let decl_only_use = "namespace wi {\n\
            template <typename T> struct int_traits;\n\
            class hwi_with_prec { public: unsigned int precision; };\n\
            template <> struct int_traits <wi::hwi_with_prec> {\n\
              static unsigned int get_precision (const wi::hwi_with_prec &);\n\
            };\n\
        }\n\
        int main() { wi::hwi_with_prec h; h.precision = 42;\n\
            return wi::int_traits<wi::hwi_with_prec>::get_precision(h) - 42; }\n";
        let run = |tag: &str, src: &str| {
            let r = crate::cpp::native::lower_decls_native(&{
                let mut p = crate::cpp::parser::CppParser::new(src.as_bytes(), "d.cpp");
                p.parse_top_level().unwrap()
            });
            match r {
                Ok(o) => eprintln!("{}: Ok {:?}", tag, o.prog.decls.iter().filter_map(|d| match d { crate::ast::Decl::Func(f) => Some(f.name.name.clone()), _ => None }).collect::<Vec<_>>()),
                Err(e) => eprintln!("{}: Err {}", tag, e),
            }
        };
        run("D spec-declares-only + use", decl_only_use);
        run("E plain class decl + out-of-line def + use", "namespace wi {\n\
            class C { public: static int f(const int &x); int p; };\n\
        }\n\
        inline int wi::C::f(const int &x) { return x; }\n\
        int main() { int v = 42; return wi::C::f(v) - 42; }\n");
        run("F plain class inline-static-member use", "namespace wi {\n\
            class C { public: static int f(const int &x) { return x; } int p; };\n\
        }\n\
        int main() { int v = 42; return wi::C::f(v) - 42; }\n");
    }

    #[test]
    fn zz_d204_bisect() {
        let def_only = "namespace wi {\n\
            template <typename T> struct int_traits;\n\
            class hwi_with_prec { public: unsigned int precision; };\n\
            template <> struct int_traits <wi::hwi_with_prec> {\n\
              static unsigned int get_precision (const wi::hwi_with_prec &);\n\
            };\n\
        }\n\
        inline unsigned int\n\
        wi::int_traits <wi::hwi_with_prec>::get_precision (const wi::hwi_with_prec &x)\n\
        { return x.precision; }\n";
        eprintln!("A def-only: {:?}", crate::cpp::native::lower_decls_native(
            &{let mut p = crate::cpp::parser::CppParser::new(def_only.as_bytes(), "a.cpp"); p.parse_top_level().unwrap()})
            .map(|o| o.prog.decls.iter().filter_map(|d| match d { crate::ast::Decl::Func(f) => Some(f.name.name.clone()), _ => None }).collect::<Vec<_>>()));
        let with_use = format!("{}\nint main() {{ wi::hwi_with_prec h; h.precision = 42;\n return wi::int_traits<wi::hwi_with_prec>::get_precision(h) - 42; }}\n", def_only);
        eprintln!("B def+use: {:?}", crate::cpp::native::lower_decls_native(
            &{let mut p = crate::cpp::parser::CppParser::new(with_use.as_bytes(), "b.cpp"); p.parse_top_level().unwrap()})
            .map(|o| o.prog.decls.iter().filter_map(|d| match d { crate::ast::Decl::Func(f) => Some(f.name.name.clone()), _ => None }).collect::<Vec<_>>()));
        let use_only = "namespace wi {\n\
            template <typename T> struct int_traits;\n\
            class hwi_with_prec { public: unsigned int precision; };\n\
            template <> struct int_traits <wi::hwi_with_prec> {\n\
              static unsigned int get_precision (const wi::hwi_with_prec &x) { return x.precision; }\n\
            };\n\
        }\n\
        int main() { wi::hwi_with_prec h; h.precision = 42;\n\
            return wi::int_traits<wi::hwi_with_prec>::get_precision(h) - 42; }\n";
        eprintln!("C inline+use: {:?}", crate::cpp::native::lower_decls_native(
            &{let mut p = crate::cpp::parser::CppParser::new(use_only.as_bytes(), "c.cpp"); p.parse_top_level().unwrap()})
            .map(|o| o.prog.decls.iter().filter_map(|d| match d { crate::ast::Decl::Func(f) => Some(f.name.name.clone()), _ => None }).collect::<Vec<_>>()));
    }

    /// D204 夹具入口: 走**真实编译入口** (parser → `native::lower_decls_native` → sema)。
    ///
    /// 本模块既有的 `hir_of_src` 只跑裸 `Sema::new() + build_hir_from_decls`, 不经 Step 0
    /// 的模板登记/实例化, 因此连「特化体内就地定义成员 + 使用点」这种**本来就绿**的形状
    /// 都会报 `undeclared tpl static access` (实测)。凡依赖模板注册表的用例必须走本入口
    /// —— 与 `native.rs` 单测里的 `native_hir_of_src` 是同一个入口, 只是这里就地取,
    /// 免得测试跨模块互相牵。
    fn native_hir_of_src(src: &str) -> Result<(), String> {
        native_fn_names_of_src(src).map(|_| ())
    }

    /// 同 [`native_hir_of_src`], 但返回产物里的**全部函数符号名**: 「类外定义与使用点
    /// 落在同一个类实体上」这种判据只看成功/失败是分不出来的 (定义可能被挂到另一个
    /// 实体上照样绿), 必须看符号名。
    fn native_fn_names_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = crate::cpp::native::lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        Ok(out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                crate::ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect())
    }

    /// 真源形状的逐字夹具: 显式特化里**只声明**的静态成员, 定义写在**命名空间之外**
    /// 的限定名 `wi::int_traits<wi::hwi_with_prec>::get_precision` 上, 且**不带**
    /// `template<>` 头 —— 省略它是**正确**的 C++ (已显式特化类的成员之定义本身不是
    /// 特化声明, [temp.expl.spec] 的 `template<>` 头只用于「声明一条特化」)。
    /// g++ -std=c++14 实测接受 (0), dcc 此前在 sema 报
    /// `unknown class 'wi::int_traits<wi :: hwi_with_prec>'` —— 消息里那个
    /// `wi :: hwi_with_prec` 正是被朴素 `split("::")` 砍开的实参表。
    /// 实测影响面: generator 26/26 条失败与 gcc/cp 前 12/12 条失败的同一条首错
    /// (几乎每份 GCC C++ TU 都经 `tree.h`/`coretypes.h` 拉进 `wide-int.h`)。
    const XS2_OUT_OF_LINE_SPEC_MEMBER: &'static str = "\
        namespace wi {\n\
          template <typename T> struct int_traits;\n\
          class hwi_with_prec { public: unsigned int precision; };\n\
          template <> struct int_traits <wi::hwi_with_prec> {\n\
            static unsigned int get_precision (const wi::hwi_with_prec &);\n\
            static const bool is_sign_extended = true;\n\
          };\n\
        }\n\
        inline unsigned int\n\
        wi::int_traits <wi::hwi_with_prec>::get_precision (const wi::hwi_with_prec &x)\n\
        { return x.precision; }\n\
        int main() { wi::hwi_with_prec h; h.precision = 42;\n\
                     return wi::int_traits<wi::hwi_with_prec>::get_precision(h) - 42; }\n";

    #[test]
    fn d204_out_of_line_member_of_explicit_specialization_is_accepted() {
        native_hir_of_src(XS2_OUT_OF_LINE_SPEC_MEMBER)
            .expect("显式特化的类外成员定义必须接受 (g++ -std=c++14 实测接受)");
    }

    /// 同一程序但成员在特化体内**就地定义** —— 这条**本来就是绿的**, 它证明特化登记与
    /// `Ns::Tpl<Arg>::member` 的**使用**都没坏, 缺口只在类外定义那一条路径上;
    /// 因此它必须继续为绿 (也堵住「把特化匹配重写一遍」的错方向)。
    /// 更强的一层: 类外定义 (xs2) 与就地定义 (xs3) 必须发出**同一个**成员符号 ——
    /// 两种书写是同一个实体, 符号名不一致就是「两个类实体」的现形。
    #[test]
    fn d204_inline_member_of_explicit_specialization_stays_green() {
        let inline_src = "\
            namespace wi {\n\
              template <typename T> struct int_traits;\n\
              class hwi_with_prec { public: unsigned int precision; };\n\
              template <> struct int_traits <wi::hwi_with_prec> {\n\
                static unsigned int get_precision (const wi::hwi_with_prec &x) { return x.precision; }\n\
              };\n\
            }\n\
            int main() { wi::hwi_with_prec h; h.precision = 42;\n\
                         return wi::int_traits<wi::hwi_with_prec>::get_precision(h) - 42; }\n";
        let inline_names =
            native_fn_names_of_src(inline_src).expect("特化体内就地定义成员必须继续为绿");
        let outline_names = native_fn_names_of_src(XS2_OUT_OF_LINE_SPEC_MEMBER)
            .expect("同形状的类外定义也必须接受");
        // 两侧都必须有一个「属于那个特化实例」的 get_precision 定义
        for (tag, names) in [("inline", &inline_names), ("out-of-line", &outline_names)] {
            assert!(
                names.iter().any(|n| n.contains("get_precision")),
                "{tag} 侧没有发出 get_precision 定义: {names:?}"
            );
        }
        // 实例类名的那一段必须相同 (两侧都指向同一个类实体) —— 取双方共有的实例前缀。
        let inst_of = |names: &[String]| -> String {
            names
                .iter()
                .find(|n| n.contains("get_precision"))
                .and_then(|n| n.split("get_precision").next().map(|s| s.to_string()))
                .unwrap_or_default()
        };
        let a = inst_of(&inline_names);
        let b = inst_of(&outline_names);
        assert_eq!(
            a, b,
            "就地定义与类外定义必须落在同一个实例类上 (前缀 {a:?} vs {b:?})"
        );
    }

    /// 反向护栏 (红线, g++ 同样拒绝): 限定名指向**主模板**的隐式实例化、而该特化
    /// 从未声明时, 类外定义是非法程序 (`specializing member 'wi::traits<int>::get'
    /// requires 'template<>' syntax`)。把这种限定符**宽松**解析 (退到主模板 / 猜一个
    /// 实例) 会既接受非法程序、又发一个 g++ 不存在的符号 —— 静默错值里最坏的一类。
    /// 这条是「不许用放宽换绿度」的唯一真闸。
    #[test]
    fn d204_out_of_line_member_of_undeclared_specialization_stays_error() {
        let src = "\
            namespace wi {\n\
              template <typename T> struct traits { static unsigned int get(const T &x); };\n\
            }\n\
            inline unsigned int wi::traits<int>::get(const int &x) { return (unsigned int)x; }\n\
            int main(){ int v = 7; return (int)wi::traits<int>::get(v) - 7; }\n";
        let err = native_hir_of_src(src).expect_err("未声明特化的主模板成员类外定义必须保持硬错");
        assert!(
            err.contains("out-of-line member 'get'") && err.contains("unknown class"),
            "实得: {err}"
        );
    }

    /// 身份判据是**补齐默认之后**的实参表 ([temp.arg]/9 + [temp.type]/1): 省略尾默认
    /// 的 `A<char>` 与写全的 `A<char, int>` 必须落到**同一个 ClassId** —— 否则同一个类
    /// 有两个实体, 类外定义挂在一份上、使用点调另一份 (轻则 undefined symbol,
    /// 重则两份布局各算一遍的静默错值)。g++ -std=c++14 两种书写都接受 (实测)。
    #[test]
    fn d204_elided_and_written_default_args_resolve_to_same_class_id() {
        let base = "\
            namespace n {\n\
              template <class T, class U = int> struct A { static unsigned int get(const T &x); };\n\
              template <> struct A<char> { static unsigned int get(const char &x); };\n\
            }\n\
            int main () { char c = 'a'; return (int) n::A<char>::get (c) - 97; }\n";
        // 注册表侧: 两种书写得到同一份归一实参表 (ClassId 的唯一输入)。
        let decls = {
            let mut p = CppParser::new(base.as_bytes(), "unit.cpp");
            p.parse_top_level().expect("parse ok")
        };
        let reg = crate::cpp::native::collect_templates(&decls);
        // 身份判据是 `type_key` (实例类名与 `find_full_spec` 的比对都以它为准),
        // 而不是 `MangleType` 的**变体形状**: 默认实参 `int` 从形参表里取出来是
        // `Int`, 书写实参 `int` 经 `parse_pattern_arg` 是 `Concrete("int")` → `Class("int")`,
        // 两者 `type_key` 同为 `"int"` —— 要求变体也相等会把「同源但不同形」误判成缺陷。
        let key_of = |v: &[crate::cpp::mangle::MangleType]| -> Vec<String> {
            v.iter().map(crate::cpp::template::type_key).collect()
        };
        let elided = reg
            .written_spec_args("n::A", "char")
            .expect("省略默认实参的书写必须能解析");
        let written = reg
            .written_spec_args("n::A", "char, int")
            .expect("写全默认实参的书写必须能解析");
        assert_eq!(
            key_of(&elided),
            key_of(&written),
            "[temp.type]/1: `A<char>` 与 `A<char,int>` 必须是同一个特化的同一份实参表"
        );
        assert_eq!(
            reg.explicit_spec_class_name("n::A", "char"),
            reg.explicit_spec_class_name("n::A", "char, int"),
            "两种书写必须给出同一个实例类名 (ClassId 的唯一输入)"
        );
        assert!(
            reg.explicit_spec_class_name("n::A", "char").is_some(),
            "已声明的特化必须解析得出 (None = 类外定义会被硬拒)"
        );
        assert_eq!(
            crate::cpp::template::instantiated_class_name("n::A", &elided),
            crate::cpp::template::instantiated_class_name("n::A", &written),
            "同一份实参表必须给出同一个实例类名"
        );
        // 编译入口侧: 两种书写的类外定义都被接受, 且发出同一个实例类上的符号。
        for (spell, src) in [
            ("A<char>", format!("{base}\ninline unsigned int n::A<char>::get(const char &x) {{ return (unsigned int)x; }}\n")),
            ("A<char, int>", format!("{base}\ninline unsigned int n::A<char, int>::get(const char &x) {{ return (unsigned int)x; }}\n")),
        ] {
            let names = native_fn_names_of_src(&src)
                .unwrap_or_else(|e| panic!("{spell} 书写的类外定义必须被接受, 实得: {e}"));
            assert!(
                names.iter().any(|n| n.contains("get")),
                "{spell} 侧没有发出 get 定义: {names:?}"
            );
        }
    }

    /// 反向护栏 #3 ([basic.def.outside]/1 + [namespace.memdef]/2): 限定前缀也可能只是
    /// **命名空间**, 此时那条声明是自由函数的类外定义 (`int geo::total(const Point& p)`)。
    /// 深度 0 分段只改变「带实参表的段」的走法, 普通段与这条回落必须原样工作。
    #[test]
    fn d204_namespace_free_function_out_of_line_definition_still_works() {
        let src = "\
            namespace geo {\n\
              struct Point { int x, y; };\n\
              int total(const Point &p);\n\
            }\n\
            int geo::total(const Point &p) { return p.x + p.y; }\n\
            int main () { geo::Point q {2, 3}; return geo::total(q) - 5; }\n";
        hir_of_src(src).expect("命名空间自由函数的类外定义必须继续走回落分支");
    }

    /// 限定名的**中间段**也可以带实参表 (`A<T>` 的嵌套类 `B` 的类外定义) —— 分段与
    /// 身份判定都要逐段做, 不能只对最后一段生效。
    #[test]
    fn d204_depth0_split_does_not_cut_through_argument_list() {
        // 朴素 split("::") 在这一形上会砍出 `int_traits<wi` / `hwi_with_prec>`;
        // 深度 0 分段必须给出 `wi` + `int_traits<wi::hwi_with_prec>` 两段。
        let parts = crate::cpp::template::split_qualified_depth0(
            "wi::int_traits<wi::hwi_with_prec>",
        );
        assert_eq!(parts, vec!["wi", "int_traits<wi::hwi_with_prec>"]);
        let (base, args) = crate::cpp::template::split_template_id_segment(&parts[1]);
        assert_eq!(base, "int_traits");
        assert_eq!(args, Some("wi::hwi_with_prec"));
    }

    // ===== D204 续: 限定 template-id 相对**已走平作用域**解析 =====
    //
    // 上面那批测试是前一站落地的「深度 0 分段 + 书写实参表身份」。本站把同一堵墙的
    // 剩下三段补齐, 每一段都是**机理级**缺陷而不是 wide-int 特例:
    //   1. 特化声明本身必须驱动它的类实体 (`native.rs` 收集趟的 `FullSpec` 臂) ——
    //      否则「类内只声明、定义写在类外」这一形要等**别处**有个使用点才编得过去;
    //   2. 类型实参的身份是那个类, 不是它的书写方式 (`fold_arg` 的裸名归一) ——
    //      否则类内写 `tr<X>`、类外写 `ns::tr<ns::X>` 会得到两个实体名;
    //   3. 走平的 nested-name-specifier 必须参与实例类符号的搜索
    //      (`resolve_template_id_class_symbol` / `template_instance_class_symbols_at`)。

    /// (1) **只有类外定义、全 TU 没有任何使用点**的显式特化成员 —— 真源
    /// `gcc/wide-int.h:427` (主模板只有前置声明) + `:2061` (特化只声明成员) +
    /// `:2079` (类外定义)。此前 dcc 必须先看见某个 `wi::int_traits<…>::get_precision (x)`
    /// **调用**才会单态化出那个类, 于是 25/34 generator + 38/41 gcc/cp + 11/11 gcc/c
    /// 的首错都是 `out-of-line member 'get_precision': unknown class '…'`。
    /// g++ 两个形态都接受 (实测); 这条必须为绿, 且不依赖任何使用点。
    #[test]
    fn d204_specialization_declaration_alone_materializes_its_class() {
        let src = "\
            namespace wi {\n\
              template <typename T> struct int_traits;\n\
              class hwi_with_prec { public: unsigned int precision; };\n\
              template <> struct int_traits <wi::hwi_with_prec> {\n\
                static unsigned int get_precision (const wi::hwi_with_prec &);\n\
              };\n\
            }\n\
            inline unsigned int\n\
            wi::int_traits <wi::hwi_with_prec>::get_precision (const wi::hwi_with_prec &x)\n\
            { return x.precision; }\n\
            int main () { return 0; }\n";
        let names = native_fn_names_of_src(src)
            .expect("没有任何使用点时, 特化的类外成员定义也必须被接受 (g++ 实测接受)");
        assert!(
            names.iter().any(|n| n.contains("get_precision")),
            "类外定义必须发出 get_precision 那个函数: {names:?}"
        );
    }

    /// (2) 裸名与限定名两种书写的**类型实参**必须是同一个实体。
    /// 站点: 特化在 `namespace ns` **内**声明成 `tr<X>`, 类外定义与使用点在 ns 外
    /// 只能写 `ns::tr<ns::X>` (逐字复现 t20c)。修前不是报错就是更坏的「两个类」——
    /// 这里同时钉住注册表侧 (`fold_args` 归一) 与编译侧 (符号名一致)。
    #[test]
    fn d204_bare_and_qualified_type_argument_are_the_same_entity() {
        let base = "\
            namespace ns { struct X { int p; };\n\
              template <typename T> struct tr;\n\
              template <> struct tr<X> { static int f(const X &c); };\n\
            }\n\
            int ns::tr<ns::X>::f(const ns::X &c) { return c.p; }\n\
            int main () { ns::X x {7}; return ns::tr<ns::X>::f (x); }\n";
        // 注册表侧: 两种书写折出同一个 `type_key` (实例类名与特化匹配都以它为准)。
        let decls = {
            let mut p = CppParser::new(base.as_bytes(), "unit.cpp");
            p.parse_top_level().expect("parse ok")
        };
        let reg = crate::cpp::native::collect_templates(&decls);
        let bare = reg.fold_args(&[crate::cpp::mangle::MangleType::Class("X".to_string())]);
        let qual =
            reg.fold_args(&[crate::cpp::mangle::MangleType::Class("ns::X".to_string())]);
        assert_eq!(
            crate::cpp::template::type_key(&bare[0]),
            crate::cpp::template::type_key(&qual[0]),
            "[temp.type]/1: 类内写的 `X` 与类外写的 `ns::X` 是同一个类型实参"
        );
        // 编译侧: 类外定义 (书写用限定名) 与就地定义 (不产生限定名) 必须落在
        // 同一个实例类前缀上 —— 前缀不同 = 同一个类两个实体。
        let outline =
            native_fn_names_of_src(base).expect("t20c 形 (类内裸名实参 + 类外限定名) 必须接受");
        let inline_src = "\
            namespace ns { struct X { int p; };\n\
              template <typename T> struct tr;\n\
              template <> struct tr<X> { static int f(const X &c) { return c.p; } };\n\
            }\n\
            int main () { ns::X x {7}; return ns::tr<ns::X>::f (x); }\n";
        let inline_names = native_fn_names_of_src(inline_src).expect("同形状就地定义必须为绿");
        // D268 之后实例类前缀带**声明命名空间** (`__dcc_template_ns_tr_…`), 因为
        // 身份是「声明命名空间链 + 模板名 + 规范实参」而不是使用点书写 (见
        // `TemplateRegistry::canonical_name`)。本用例的判据从来不是那个字面前缀,
        // 而是「两种书写落在同一枚实例类上」, 所以这里按 `_tr_` 定位实例段,
        // 另用一条断言把「前缀必须带声明命名空间 ns」这条新契约钉住。
        let prefix_of = |names: &[String]| -> String {
            names
                .iter()
                .find(|n| n.contains("__dcc_template_") && n.contains("_tr_"))
                .and_then(|n| n.split("__f").next().map(|s| s.to_string()))
                .unwrap_or_default()
        };
        let (a, b) = (prefix_of(&outline), prefix_of(&inline_names));
        assert!(
            !a.is_empty() && a == b,
            "类外定义与就地定义必须是同一个实例类 (前缀 {a:?} vs {b:?})"
        );
        assert!(
            a.contains("__dcc_template_ns_tr_"),
            "D268: 实例名必须以**声明命名空间** (`ns`) 打头, 而不是使用点书写形态; 实得 {a:?}"
        );
    }

    /// (2b) 归一**不许猜**: 裸名跨命名空间歧义时原样保留, 模板形参名 (依赖名) 永不
    /// 归一 —— 否则「把两个不相关的类合并成一个」会静默错值, 比硬错更坏。
    #[test]
    fn d204_type_argument_canonicalization_never_guesses() {
        // 歧义形状: 同一个裸名 `X` 在两个命名空间里是两个类, 且没有任何形参叫 X。
        let src = "\
            namespace a { struct X { int p; }; }\n\
            namespace b { struct X { int q; }; }\n\
            namespace only { struct Sole { int v; }; }\n\
            int main () { return 0; }\n";
        let decls = {
            let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
            p.parse_top_level().expect("parse ok")
        };
        let reg = crate::cpp::native::collect_templates(&decls);
        // 两个 `X` 各自在一个命名空间里 => 歧义, 不动。
        assert_eq!(reg.canonical_type_arg_name("X"), None, "跨命名空间歧义不得归一");
        // 唯一前缀 => 归一。
        assert_eq!(
            reg.canonical_type_arg_name("Sole").as_deref(),
            Some("only::Sole"),
            "唯一对应一个命名空间类型时必须归一 (否则同类两个实体)"
        );
        // 形参名是依赖名 ([temp.dep.type]), 即使存在同名命名空间类也不得钉死。
        let src2 = "\
            namespace only { struct Same { int v; }; }\n\
            template <typename Same> struct uses { static int f(const Same &x); };\n\
            int main () { return 0; }\n";
        let decls2 = {
            let mut p = CppParser::new(src2.as_bytes(), "unit.cpp");
            p.parse_top_level().expect("parse ok")
        };
        let reg2 = crate::cpp::native::collect_templates(&decls2);
        assert_eq!(
            reg2.canonical_type_arg_name("Same"),
            None,
            "模板形参名是依赖名, 不得被归一成 only::Same"
        );
    }

    /// (3) 限定静态成员访问 (`tr<int>::f(v)`) 与**逐段走平的作用域**: 真值口径是
    /// 「编译 + 发射那个成员符号」, 不是「少一条错误」。t20a / t20b / t20h / t20i
    /// (两层命名空间) 四个形都必须绿。
    #[test]
    fn d204_qualified_static_access_through_template_id_resolves() {
        let cases = [
            // t20a: 全局主模板 + 特化, 类外定义 + 限定静态调用
            "\
                template <typename T> struct tr;\n\
                template <> struct tr<int> { static int f(const int &c); };\n\
                int tr<int>::f(const int &c) { return c; }\n\
                int main () { int v = 7; return tr<int>::f (v); }\n",
            // t20b: 实参是别的命名空间里的类
            "\
                namespace ns { struct X { int p; }; }\n\
                template <typename T> struct tr;\n\
                template <> struct tr<ns::X> { static int f(const ns::X &c); };\n\
                int tr<ns::X>::f(const ns::X &c) { return c.p; }\n\
                int main () { ns::X x {7}; return tr<ns::X>::f (x); }\n",
            // t20h: 定义写成 `inline` 且紧贴类外限定名
            "\
                namespace ns { struct X { int p; };\n\
                  template <typename T> struct tr;\n\
                  template <> struct tr<X> { static int f(const X &c); }; }\n\
                inline int ns::tr<ns::X>::f(const ns::X &c) { return c.p; }\n\
                int main () { ns::X x {7}; return ns::tr<ns::X>::f (x); }\n",
            // t20i: 两层命名空间 (`a::b::tr<a::b::X>::f`) —— 走平的作用域是两段
            "\
                namespace a { namespace b { struct X { int p; };\n\
                  template <typename T> struct tr;\n\
                  template <> struct tr<X> { static int f(const X &c); }; } }\n\
                int a::b::tr<a::b::X>::f(const a::b::X &c) { return c.p; }\n\
                int main () { a::b::X x {7}; return a::b::tr<a::b::X>::f (x); }\n",
        ];
        for (i, src) in cases.iter().enumerate() {
            let names = native_fn_names_of_src(src)
                .unwrap_or_else(|e| panic!("形状 #{i} 必须编译通过, 实得: {e}"));
            assert!(
                names.iter().any(|n| n.contains("f")),
                "形状 #{i} 没有发出静态成员 f 的实体: {names:?}"
            );
        }
    }

    /// D270 夹具: 抽出产物里**每一条调用的被调目标名** (`Expr::Call { callee: Ident }`)。
    ///
    /// 为什么不能只看发射符号表: 本夹具里两个实例的 `id` **都有定义**, 于是
    /// 「程序里有 `__dcc_template_box_t_p_int_id_Pi` 这个实体」对「调用点其实绑到了
    /// 另一个实例」同样成立 —— 判据必须落在调用点接的是哪个符号上。走 Debug 文本
    /// 而不是再养一份 AST 遍历器: `ast::Expr` 有四十多个变体, 这里要的只是
    /// `Call.callee` 一处, 多一个遍历器就多一份会与 ast 漂移的副本。
    fn native_call_callees_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = crate::cpp::native::lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        let text = format!("{:?}", out.prog)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        const MARKER: &str = "Call { callee: Ident { name: Ident { name: \"";
        let mut callees: Vec<String> = Vec::new();
        let mut rest = text.as_str();
        while let Some(pos) = rest.find(MARKER) {
            let tail = &rest[pos + MARKER.len()..];
            let Some(end) = tail.find('"') else { break };
            callees.push(tail[..end].to_string());
            rest = &tail[end..];
        }
        Ok(callees)
    }

    /// D270 [expr.prim.id.qual]/1 + [class.static.mdecl]/1: `Tpl<Args>::static_fn (…)`
    /// 是一条**限定名**, 末段名字只在 `Tpl<Args>` 指的那个实例类作用域里查找。旧代码
    /// 在这里折不出整数常量之后就落回 `lookup_unqualified(member)` —— 非限定作用域链
    /// ([basic.lookup.unqual]/1) **不包含**那个类的作用域, 于是类里的成员函数永远查不到,
    /// 只能报 `undeclared tpl static access: <member>`。实测首错面 (`gcc/is-a.h:213` 的
    /// `is_a_helper<T *>::test (p)`、`:208` 的 `is_a_helper<T *>::cast (...)`, 定义侧在
    /// `gcc/gimple.h:968` 起 20+ 处 `is_a_helper <gassign *>::test`; 同族还有
    /// `gcc/wide-int.h:325` 的 `wi::int_traits <WI_BINARY_RESULT (T1, T2)>::get_binary_result`)
    /// —— D269 普查里 #57 之后的第二个榜首就是它。
    ///
    /// 夹具里两处形状都是**必需**的, 少一处本臂根本走不到:
    ///   * 使用点写在 `?:` 的条件位上 —— `native.rs` 的 `replace_template_types_in_expr`
    ///     不下钻 `Ternary`, 这个 `TplStaticAccess` 因此不会被改名成
    ///     `Member(Ident(实例名), m)` 而原样落到 sema 这条臂上。(改写后那一形早就由
    ///     `static_member_via_class_qualifier` 认得; 两条书写现在共用
    ///     `static_member_of_class_scope` 这同一个选择真源, 所以不可能各选一个符号。)
    ///   * 同时实例化 `box_t<int*>` 与 `box_t<char*>` 且两支都有定义 ⇒ 必须查**调用点**
    ///     的符号名才能证明「解析到了写出来那个实例」。
    #[test]
    fn d270_static_member_fn_through_template_id_binds_instance_symbol() {
        let src = "\
            template <typename T> struct box_t { static int id (T *p); };\n\
            template <> struct box_t<int *> { static int id (int *p); };\n\
            template <> struct box_t<char *> { static int id (char *p); };\n\
            inline int box_t<int *>::id (int *p) { return *p; }\n\
            inline int box_t<char *>::id (char *p) { return 3; }\n\
            int use (int *p) { return box_t<int *>::id (p) == 4 ? 7 : 3; }\n\
            int main () { int x = 4; return use (&x); }\n";
        // (1) 调用点绑的是 `box_t<int*>` 那个实例的静态成员符号。
        let callees = native_call_callees_of_src(src)
            .expect("`Tpl<Args>::静态成员函数` 必须解析到实例类作用域里的那个符号");
        assert!(
            callees
                .iter()
                .any(|n| n == "__dcc_template_box_t_p_int_id_Pi"),
            "调用点没有接到 int* 实例的静态成员 (被调目标表 = {callees:?}); \
             这条 Call 必须**发射**出来, 不是折成字面量"
        );
        // (2) 也没有静默绑到另一个实例 —— 两支都有定义, 只有调用点能分辨。
        assert!(
            !callees.iter().any(|n| n.contains("_p_char_")),
            "调用点绑到了 char* 实例的那一支 (被调目标表 = {callees:?}) —— 静默错实例"
        );
        // (3) 定义侧发出的确实是实例类的成员实体 (与调用点同一个符号名)。
        let names = native_fn_names_of_src(src).expect("同一程序必须整体降低成功");
        assert!(
            names
                .iter()
                .any(|n| n == "__dcc_template_box_t_p_int_id_Pi"),
            "没有发出实例类静态成员的实体: {names:?}"
        );
    }

    /// D281 [class.static.mdecl]/1 + [class.member.lookup]/1: 「为某个特化在**类外**
    /// 定义一个成员模板」这一形, 静态性与成员归属都只写在类内声明上, 而 sema 不给成员
    /// 模板建符号 (台账 #44) —— 于是类外定义新建的那枚实体必须
    ///   (a) 登记在**宿主类作用域**里: 留在文件作用域时 `lookup_in_class` 查不到它,
    ///       限定名 `Tpl<Args>::m` 只能报 `is not a value`, 同时这个名字反倒漏进
    ///       **非限定**作用域链 (g++ 拒的裸调用形态);
    ///   (b) 从 AST 里那条类内声明继承 `static`: 否则被当成要 `this` 的成员调用,
    ///       实参错位 = 静默错值 (红线)。
    /// 复现 `/tmp/d280/r1.cpp` / `r2.cpp` (真源 `gcc/is-a.h:196` 声明 +
    /// `gcc/rtl.h:476` 类外定义), 两枚都取过 g++ 同值 (7)。
    #[test]
    fn d281_out_of_line_member_template_definition_binds_as_static_class_member() {
        let src = "\
            struct base_t { int code; };\n\
            typedef base_t * btx;\n\
            struct der_t { int x; };\n\
            template <typename T> struct help_t\n\
              { template <typename U> static int probe (U *p, int q); };\n\
            template <> template <> int help_t<der_t *>::probe (btx p, int q)\n\
              { return p->code * 10 + q; }\n\
            template <typename T, typename U> int call (U *p, int q)\n\
              { return help_t<T>::probe (p, q); }\n\
            int main () { base_t x; x.code = 3; return call<der_t *> (&x, 4) == 34 ? 7 : 3; }\n";
        let names = native_fn_names_of_src(src)
            .expect("D281: 类外成员模板定义 + 经限定名调用, 整个程序必须降低成功");
        let defs: Vec<&String> = names
            .iter()
            .filter(|n| n.contains("help_t") && n.contains("probe"))
            .collect();
        assert_eq!(
            defs.len(),
            1,
            "类外定义必须发出**恰好一枚**宿主类成员实体, 实得: {names:?}"
        );
        let callees = native_call_callees_of_src(src)
            .expect("D281: `help_t<der_t *>::probe` 必须解析到类作用域里那个实体");
        assert!(
            callees.iter().any(|c| c == defs[0]),
            "调用点与定义必须是**同一个**符号 (定义 {defs:?}, 被调目标 {callees:?})"
        );
    }

    /// D290 [basic.def.outside]/1 + [class.member.lookup]/1: 类外**成员运算符**定义
    /// 既是「同一个实体的另一行书写」(必须复用类内声明的符号), 又必须落在**宿主类
    /// 作用域**里。修前两条都不成立: 定义新建符号、且留在文件作用域 —— 而运算符名被
    /// 展平成 `operator==` -> `operatoreq` 是全 TU 共用一个标识符, 于是任何类体内
    /// `operator == (other)` 这种非限定书写都可能绑到**别一个类**的运算符。实测
    /// `gcc/rtl.h:2160` 的 `subreg_shape::operator!=` 绑到 `double_int::operator==`
    /// (`[sema-trace] implicit-this written=operatoreq owner=double_int
    ///   cur_class=subreg_shape`), 下游 base-adjust 报
    /// `member does not belong to this class hierarchy` (generator 18/34 TU 榜首);
    /// 形参类型恰好兼容时它不报错而是**静默调错实现** —— 那才是这条的真代价。
    /// 复现 `/tmp/d290/a4.cpp` (7 = g++)。
    #[test]
    fn d290_out_of_line_member_operator_is_one_entity_in_the_class_scope() {
        let src = "\
            class double_int { public: int hi, lo; bool operator== (const double_int &o) const; };\n\
            inline bool double_int::operator== (const double_int &o) const { return hi == o.hi && lo == o.lo; }\n\
            class subreg_shape { public: int m; bool operator== (const subreg_shape &) const; bool operator!= (const subreg_shape &) const; };\n\
            inline bool subreg_shape::operator== (const subreg_shape &o) const { return m == o.m; }\n\
            inline bool subreg_shape::operator!= (const subreg_shape &o) const { return !operator == (o); }\n\
            int main () { subreg_shape x, y; x.m = 1; y.m = 2; return x != y ? 7 : 3; }\n";
        let names = native_fn_names_of_src(src)
            .expect("D290: 类外成员运算符定义 + 体内非限定 `operator ==` 调用必须降低成功");
        let eqs: Vec<&String> = names.iter().filter(|n| n.contains("operatoreq")).collect();
        assert_eq!(
            eqs.len(),
            2,
            "两个类各一枚 `operator==` 实体, 类外定义不得再发第二枚: {names:?}"
        );
        let sub_eq = eqs
            .iter()
            .find(|n| n.contains("subreg"))
            .copied()
            .expect("`subreg_shape::operator==` 必须发出");
        let di_eq = eqs
            .iter()
            .find(|n| n.contains("double_int"))
            .copied()
            .expect("`double_int::operator==` 必须发出");
        assert_ne!(sub_eq, di_eq, "两类不得塌成同一枚实体: {eqs:?}");
        let callees = native_call_callees_of_src(src)
            .expect("D290: `!operator == (o)` 必须解析到一个运算符实体");
        assert!(
            callees.iter().any(|c| c == sub_eq),
            "体内非限定 `operator ==` 必须绑到**本类**那枚 (定义 {sub_eq:?}, 被调目标 {callees:?})"
        );
        assert!(
            !callees.iter().any(|c| c == di_eq),
            "`double_int::operator==` 与本调用点无关, 绑上它就是静默错调 ({callees:?})"
        );
    }

    /// D293 [over.load]/1 + [conv.qual]/1 + [over.match.best]/2: 成员运算符的 `this`
    /// cv 是**函数身份的一部分**, 类符号表与调用点都必须带著它。
    ///
    /// 修前两处都没有这一位: parser 把 `operator[] (…) const` 的 cv 吞在
    /// `let _is_const = self.skip_cv_qual();` 里, `CppDecl::OperatorFn` 没有该字段,
    /// 注册侧写死 `FnSym::method(…, false, false)`, 调用点按声明序取第一枚 arity
    /// 相符的候选。于是同一类里的 const/非 const 两版塌成一枚:
    /// `/tmp/d293/d3.cpp` (`operator[]` 与 `operator[] const` 返回不同值) 的产物是
    /// **两个同名同地址的符号** (`nm`: `W ints_operatorix_j` × 2), 第二枚的函数体
    /// 被整条丢掉, 运行值 dcc=3 而 g++=7 —— 「两枚塌成一枚 + 静默错值」双红线。
    /// 反向 (`/tmp/d293/d5.cpp`: const 对象只有非 const 版可绑) 原先**照收**,
    /// g++ 则硬错 `passing 'const ints' as 'this' argument discards qualifiers`;
    /// 现在落回内建判据报 `subscripted value is not an array or pointer` (如实拒,
    /// 措辞精度是残留)。
    #[test]
    fn d293_const_and_non_const_member_operators_are_two_entities() {
        let src = "\
            struct ints { long vals[2]; long operator[] (unsigned int i) { return vals[i]; }\n\
              long operator[] (unsigned int i) const { return vals[i] + 100; } };\n\
            int main () { ints s; s.vals[0] = 5; const ints c = s;\n\
              return (c[0u] == 105 && s[0u] == 5) ? 7 : 3; }\n";
        let names = native_fn_names_of_src(src)
            .expect("D293: const 与非 const 两版成员运算符并存的程序必须降低成功");
        let ix: Vec<&String> = names.iter().filter(|n| n.contains("operatorix")).collect();
        assert_eq!(
            ix.len(),
            2,
            "一个类里的 `operator[]` 两版必须各发一枚实体 (修前塌成一枚), 实得: {names:?}"
        );
        assert_ne!(ix[0], ix[1], "两枚实体的符号名必须可区分: {ix:?}");
        let callees = native_call_callees_of_src(src)
            .expect("D293: 两处下标都必须解析到成员运算符实体");
        for def in ix.iter() {
            assert!(
                callees.iter().any(|c| c == *def),
                "`{def}` 必须有一个调用点绑到它 (被调目标 {callees:?}) —— 少了就是有一版被塌掉/体被丢"
            );
        }
    }

    /// D293 的另一半: 类外定义的 cv 也要跟着走 —— 声明与定义是**同一枚**实体
    /// (D290 的复用判据现在含 cv), 且 const 版的类外定义不得顶掉非 const 版的声明
    /// (`place_member_in_class_body` 修前比对里没有 cv 这一项)。
    /// 复现 `/tmp/d293/d8.cpp` (7 = g++)。
    #[test]
    fn d293_out_of_line_definitions_of_both_cv_versions_stay_two_entities() {
        let src = "\
            struct ints { long vals[2]; long operator[] (unsigned int i);\n\
              long operator[] (unsigned int i) const; };\n\
            long ints::operator[] (unsigned int i) { return vals[i]; }\n\
            long ints::operator[] (unsigned int i) const { return vals[i] + 100; }\n\
            int main () { ints s; s.vals[0] = 5; const ints c = s;\n\
              return (c[0u] == 105 && s[0u] == 5) ? 7 : 3; }\n";
        let names = native_fn_names_of_src(src)
            .expect("D293: 两版类外成员运算符定义必须降低成功");
        let ix: Vec<&String> = names.iter().filter(|n| n.contains("operatorix")).collect();
        assert_eq!(
            ix.len(),
            2,
            "类外定义不得把两版再分裂成四枚、也不得并成一枚, 实得: {names:?}"
        );
    }

    /// D270 的另一半 (反向, **必须继续失败**): 同一个位置写的是**非静态**成员。
    /// 限定名确实指着它, 但没有对象就用不了 ([expr.prim.id.qual]/2 +
    /// [class.mfct.non-static]/2), g++ 在 `gcc/cp/call.cc:12191` 发
    /// `cannot call member function %qD without object`。dcc 必须如实硬错, 不许:
    ///   * 落回非限定查找去凑一个同名实体 (那里真可能搜到无关函数 ⇒ 静默绑错), 也不许
    ///   * 给一个没有对象的调用补 `this` (形参表错位 ⇒ 静默错值, 见 `CxxSymbol::is_static`)。
    #[test]
    fn d270_non_static_member_through_template_id_stays_error() {
        let src = "\
            template <typename T> struct box_t { int test (T *p); };\n\
            template <> struct box_t<int *> { int test (int *p); };\n\
            inline int box_t<int *>::test (int *p) { return *p; }\n\
            int main () { int x = 1; return box_t<int *>::test (&x) ? 7 : 3; }\n";
        let err = native_fn_names_of_src(src)
            .expect_err("非静态成员经 `Tpl<Args>::m` 无对象调用必须失败 (g++ 同样拒绝)");
        assert!(
            err.contains("without an object"),
            "没有按 g++ `call.cc:12191` 的口径报出「无对象调用非静态成员」, 实得: {err}"
        );
    }

    /// D270 的红线守卫 #2: 本站**只**放开静态成员函数, 静态成员**数据**不放行。
    /// 类外那份定义 (`int box_t<int *>::counter = 5;`) 在 dcc 里至今没有存储实体
    /// —— 连非模板同形 `struct plain { static int counter; }; int plain::counter = 5;`
    /// 也报 `'counter' is not a value` (实测 `/tmp/d270/d2c.cpp`)。若本臂照
    /// `static_member_of_class_scope` 的 `Static` 一形直接发 `Global(sym)`, 读到的就是
    /// 没分配的槽: 实测 `box_t<int *>::counter == 5` 打 **3** 而 g++ 打 **7**
    /// (`/tmp/d270/d2b.cpp`) —— 静默错值, 比原先的「如实失败」更坏。
    /// 因此数据成员必须继续落回既有路径失败; 补上存储 ([basic.static.def]/2 +
    /// [temp.static]/1) 是另一站的事, 那一站要同时放开这条臂与 `d2c` 的非模板同形。
    #[test]
    fn d270_static_data_member_through_template_id_still_refuses_without_storage() {
        let src = "\
            template <typename T> struct box_t { static int counter; };\n\
            template <> struct box_t<int *> { static int counter; };\n\
            int box_t<int *>::counter = 5;\n\
            int main () { return box_t<int *>::counter == 5 ? 7 : 3; }\n";
        let err = native_fn_names_of_src(src)
            .expect_err("静态数据成员在类外定义还没有存储实体, 这里必须失败而不是读垃圾");
        assert!(
            err.contains("counter"),
            "失败点应当仍落在这个成员上, 实得: {err}"
        );
    }

    /// D270 的红线守卫 #1 的**兑现** (D286): 类作用域里同名候选不止一个 (重载集) 时
    /// 过去**绝不挑一个** —— 被调表达式位置拿不到实参类型, 而 `refine_free_function_overload`
    /// 对 Method 符号原样返回, 于是「取第一个候选」= 静默调错函数。当时钉的是「如实失败」。
    ///
    /// D286 把这一格接到它该在的位置: `Call` 臂里实参**已经建好**, 类作用域候选 +
    /// `pick_best_candidate` (与 ADL 那一支同一个决议器) 做真正的 [over.match.funcs]/1
    /// 决议; 决议不出来 (0 枚可行 / 平局) 仍原样报既有诊断, 不新增猜一条路径。
    /// 因此本用例断言的是**两个调用点各绑各的符号** —— 只断言「编得过」不足以区分
    /// 「决议正确」与「固定取第一条」。
    #[test]
    fn d286_overloaded_static_member_through_template_id_resolves_by_arguments() {
        let src = "\
            template <typename T> struct tr;\n\
            template <> struct tr<int *> { static int f (int *p); static int f (int v); };\n\
            inline int tr<int *>::f (int *p) { return *p; }\n\
            inline int tr<int *>::f (int v) { return v + 100; }\n\
            int main () { int x = 4; return (tr<int *>::f (&x) == 4\n\
                && tr<int *>::f (5) == 105) ? 7 : 3; }\n";
        let names = native_fn_names_of_src(src)
            .expect("D286: 重载集按实参类型决议后, 这条合法调用必须编得动 (g++ 同值 7)");
        let callees = native_call_callees_of_src(src)
            .expect("D286: 两个调用点都要接到类作用域里的那两枚实体");
        let f_cands: Vec<&String> = callees.iter().filter(|c| c.contains("_f_")).collect();
        assert!(
            f_cands.len() >= 2,
            "两个调用点应当各自绑到一枚候选, 实得: {callees:?} (产物 {names:?})"
        );
        assert!(
            f_cands.windows(2).all(|w| w[0] != w[1]),
            "两枚候选必须是**不同**的符号, 实得: {f_cands:?}"
        );
    }

    /// (4) 特化的**重声明可以带 nested-name-specifier** ([temp.expl.spec]/4):
    /// `template<> struct ns::tr<ns::X> { … };` 写在 ns 外是合法 C++ (g++ 接受),
    /// 此前连解析都过不去 (`unsupported opaque declaration: <> struct ns::tr<…> {`)。
    /// 限定前缀取用而不进注册键 —— 身份仍是末段名 + 实参表。
    #[test]
    fn d204_specialization_redeclared_with_qualified_head_is_parsed() {
        let src = "\
            namespace ns { struct X { int p; };\n\
              template <typename T> struct tr; }\n\
            template <> struct ns::tr<ns::X> { static int f(const ns::X &c); };\n\
            int ns::tr<ns::X>::f(const ns::X &c) { return c.p; }\n\
            int main () { ns::X x {7}; return ns::tr<ns::X>::f (x); }\n";
        let decls = {
            let mut p = CppParser::new(src.as_bytes(), "unit.cpp");
            p.parse_top_level().expect("限定类头的特化必须解析")
        };
        // 类头的前缀不进注册键: 特化体带回来的类名是末段裸名 `tr`。
        let spec = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::FullSpec { class, .. } => Some(class.name.clone()),
                _ => None,
            })
            .expect("必须解析出 FullSpec");
        assert_eq!(spec, "tr", "特化体登记的类名必须是末段裸名, 不得是 `ns::tr`");
        let names = native_fn_names_of_src(src)
            .expect("限定类头重声明的特化, 其类外定义与使用点都必须接受");
        assert!(
            names.iter().any(|n| n.contains("f")),
            "没有发出 f 的实体: {names:?}"
        );
    }

    /// 反向护栏 #4 (与 `d204_out_of_line_member_of_undeclared_specialization_stays_error`
    /// 同一判据的全局形, g++ 报 `specializing member 'tr<int>::f' requires 'template<>'
    /// syntax`): 「宽松解析限定符换绿度」在这条上必须仍然硬错。
    #[test]
    fn d204_global_primary_template_member_definition_stays_error() {
        let src = "\
            template <typename T> struct tr { static int f(const T &c); };\n\
            int tr<int>::f(const int &c) { return c; }\n\
            int main () { int v = 7; return tr<int>::f (v); }\n";
        let err = native_hir_of_src(src).expect_err("未声明特化的主模板成员类外定义必须硬错");
        assert!(
            err.contains("out-of-line member 'f'") && err.contains("unknown class"),
            "实得: {err}"
        );
    }
}

// ===== G14: Dependent Name Resolution Helper Types =====

/// Context for dependent name resolution during template instantiation
#[derive(Debug, Clone, Default)]
pub struct InstantiationContext {
    /// Template parameter names -> actual type bindings
    pub param_bindings: Vec<(String, MangleType)>,
}

impl InstantiationContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind(&mut self, param_name: String, actual_type: MangleType) {
        self.param_bindings.push((param_name, actual_type));
    }

    /// Look up a member of a dependent type (e.g., T::member where T is bound)
    pub fn lookup_dependent_member(&self, type_param: &str, member: &str) -> Option<CxxType> {
        // Find the binding for this template parameter
        for (param_name, actual_type) in &self.param_bindings {
            if param_name == type_param {
                // Check if actual type has the requested member
                return match actual_type {
                    MangleType::Template { name, args: _args } => {
                        // For std::vector<int>, we might have nested types like 'iterator'
                        // This would be resolved via typedefs/typedef-like mechanisms
                        // For now, return dependent type marker
                        Some(CxxType::Dependent(format!("{}.{}", name, member)))
                    },
                    _ => None,
                };
            }
        }
        None
    }
}

/// 后缀带精度形式的扩展浮点内建类型名 (ISO/IEC TS 18661 / GCC
/// `-mavx` 下的 `__float128` 族)。这些名字在 glibc 头里以
/// `typedef _Float32 float_t;` / `typedef _Float32x double_t;` 等形态出现: 当
/// 宿主编译器报 `__GNUC__ >= 13` 时, `typedef float _Float32;` 那类兵定义
/// 被 `__GNUC_PREREQ` 守卫跳过 (因为真 GCC 把它们当内建关键字类型), 只留下
/// **使用点** —— 于是 dcc 必须自己认识这些类型名, 否则报 unknown class type。
///
/// 宽度取自 x86_64 glibc `<bits/floatn-common.h>` 的格式等价关系: `_Float32`=float,
/// `_Float64`/`_Float32x`=double, `_Float64x`=long double。`_Float128`/`_Float128x`
/// 在 x86_64 是软件 128 位类型, 而后端无 128 位浮点运算支持, 按 long double 建模
/// (与 GCC 在缺少 `__float128` 时一致, 只能保证尺寸/布局不报错)。
pub fn extended_float_bits(name: &str) -> Option<u16> {
    Some(match name {
        "_Float16" => 16,
        "_Float32" => 32,
        "_Float64" | "_Float32x" => 64,
        "_Float64x" => 80,
        // `__float128` (glibc `<bits/floatn.h>` 用它与 `_Complex float` 组出
        // `__cfloat128`) 与 `_Float128` 同一档: 后端没有 128 位浮点运算, 按
        // long double 建模只能保证尺寸/布局 (16 字节) 与名字不报错。
        "__float128" => 80,
        "_Float128" | "_Float128x" => 80,
        "_Decimal32" | "_Decimal64" | "_Decimal128" => return None, // 十进制浮点不支持
        _ => return None,
    })
}

/// M52: 若一个 `MangleType::Class` 名字带 **elaborated type specifier** 前缀
/// (`struct X` / `union U` / `enum E` / `class C`), 返回它真正 denotate 的
/// tag 名; 否则返回 `None`.
///
/// 前缀形式只可能来自 parser 对 C 风格 elaborated 类型的保守编码
/// (`parse_mangle_type_depth` 把关键字与 tag 一起存成名字, legacy C 输出需要
/// 它), C++ 标识符里不可能出现空格, 因此该判定无误报.
pub fn elaborated_tag_name(name: &str) -> Option<&str> {
    for kw in ["struct ", "union ", "enum ", "class "] {
        if let Some(rest) = name.strip_prefix(kw) {
            let rest = rest.trim();
            if !rest.is_empty() && rest != name {
                return Some(rest);
            }
        }
    }
    None
}

/// D200: `sizeof` 折叠**允许去问布局层要答案**的类型形状闸门。
///
/// 这里只回答「这个类型的尺寸问得着问不着」, **不回答「它有多大」** —— 数字一律由
/// [`crate::cpp::lower_ir::IrLowerer::size_of_cxx_type`] 给出, 于是常量折叠与代码
/// 发射是同一条算式, 不存在第二份宽度表。
///
/// 拒绝的三类, 每一类都是「折进去就是静默错值」:
/// - `Array(_, None)`: 不完整数组在 IR 降级里退化成**指针** (8 字节)。
/// - `Function`: 函数类型没有对象尺寸 ([basic.types]), 布局层给 0 是内部约定,
///   不能让一个 0 冒充常量。
/// - `Dependent` / `Alias`: 本阶段没有可靠展开路径, 不猜。
///
/// `Class` **不在拒绝之列** —— 它是这一轮要解决的问题, 尺寸由按需布局快照给出
/// (完整性由 [`Sema::require_complete_type`] 把关)。
fn size_queryable_shape(ty: &CxxType) -> bool {
    match ty {
        CxxType::Void | CxxType::Ellipsis | CxxType::Function { .. } => false,
        CxxType::Dependent(_) | CxxType::Alias(_) => false,
        CxxType::Array(_, None) => false,
        CxxType::Bool
        | CxxType::Integer { .. }
        | CxxType::Float { .. }
        | CxxType::Wchar
        | CxxType::Enum(_)
        | CxxType::Class(_)
        | CxxType::Pointer { .. }
        | CxxType::LValueRef { .. }
        | CxxType::RValueRef { .. }
        | CxxType::MemberPointer { .. } => true,
        CxxType::Complex(inner) | CxxType::Array(inner, Some(_)) => size_queryable_shape(inner),
    }
}

/// 一个类型在**布局层**够得着的类集合 (含指针/引用所指, 因为 `lower_type` 会走进去)。
///
/// 只为「按需注册」服务: 布局快照有几百个类, 而一次 `sizeof` 只碰得到其中几个,
/// 逐个克隆会把一次折叠变成 O(全 TU)。这是遍历, 不是布局数学 —— 尺寸仍只由
/// `IrLowerer::size_of_cxx_type` 给。
fn reachable_class_ids(ty: &CxxType, out: &mut Vec<ClassId>, seen: &mut HashSet<ClassId>) {
    match ty {
        CxxType::Class(id) => {
            if seen.insert(*id) {
                out.push(*id);
            }
        },
        CxxType::Array(inner, _)
        | CxxType::Complex(inner)
        | CxxType::Pointer { to: inner, .. }
        | CxxType::LValueRef { to: inner, .. }
        | CxxType::RValueRef { to: inner, .. } => reachable_class_ids(inner, out, seen),
        _ => {},
    }
}

/// elaborated-type-specifier 的 tag 关键字种类。与 [`elaborated_tag_name`]
/// 配对: 后者只给出裸 tag 名, 丢掉了是哪个关键字; 而「能否按需引入一个新
/// tag」恰恰取决于关键字: [dcl.type.elab]/3 不允许 `enum X` 形式引入
/// 新枚举 (opaque-enum-declaration 必须显式带底层类型), 而
/// `struct`/`union`/`class` 允许。无 key 的纯名字 (`Foo`) 不是 elaborated
/// specifier, 未知时应继续报 unknown class type。
pub fn elaborated_tag_kind(name: &str) -> Option<&'static str> {
    for kw in ["struct", "union", "enum", "class"] {
        if let Some(rest) = name.strip_prefix(kw) {
            let rest = rest.trim_start();
            if !rest.is_empty() && rest != name {
                return Some(kw);
            }
        }
    }
    None
}

/// [`Sema::build_hir_from_decls`] 的 `DCC_SEMA_TRACE` 打点标签: 顶层声明的
/// 「类别 + 名字」一行摘要。刻意**不**递归进类体 / 命名空间体 (那会把一份
/// 头部打成上万个字符的一行), 只看是哪一条顶层声明在错误之前被构建。
fn top_decl_trace_label(d: &crate::cpp::parser::CppDecl) -> String {
    use crate::cpp::parser::CppDecl as D;
    match d {
        D::Class(c) => format!("Class({})", c.name),
        D::FreeFn { name, .. } => format!("FreeFn({})", name),
        D::MemberFn { class, name, .. } => format!("MemberFn({}::{})", class, name),
        D::Ctor { class, .. } => format!("Ctor({})", class),
        D::Dtor { class, .. } => format!("Dtor({})", class),
        D::OperatorFn { class, op, .. } => format!("OpFn({:?})", class.as_deref().map(|c| (c, format!("{:?}", op)))),
        D::GlobalVar { name, .. } => format!("GlobalVar({})", name),
        D::Typedef { name, .. } => format!("Typedef({})", name),
        D::Template { decl, .. } => format!("Template<{}>", top_decl_trace_label(decl)),
        D::Namespace { name, body } => {
            format!("Namespace({:?})[{} decls]", name, body.len())
        },
        D::InlineNamespace { name, body } => {
            format!("InlineNamespace({:?})[{} decls]", name, body.len())
        },
        D::RawExternC(l, inner) => format!("ExternC({})[{} decls]", l, inner.len()),
        D::ExportBlock(inner) => format!("Export[{} decls]", inner.len()),
        D::FullSpec { .. } => "FullSpec".to_string(),
        D::PartialSpec { .. } => "PartialSpec".to_string(),
        other => format!("{:?}", std::mem::discriminant(other)),
    }
}
