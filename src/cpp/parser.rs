//! C++ 解析器 (M7 + M8).
//!
//! M7 范围: class 声明 / 成员函数 / 成员变量 / this / :: / 引用 /
//! 构造 / 析构.
//!
//! M8 扩展:
//!   - 命名空间: `namespace foo {}` / `using namespace bar` / `::name`
//!   - 运算符重载: `operator + (T const&)` / `operator () (T)` / `operator T*`
//!   - 继承: `class Derived : public Base {}` (单 / 多 / 虚)
//!   - 虚函数 + vtable 生成
//!   - RTTI: `typeid(e)` / `dynamic_cast<T*>(e)` + `_ZTI` 符号
//!   - 异常: `try {} catch (T& e) {}` / `throw e` (调用 __cxa_*)
//!   - Lambda: `[](T x) { return x; }` (降级为匿名 struct + operator())
//!   - 模板: `template<typename T> T id(T x) { return x; }` (textual sub)
//!   - constexpr: 简单常量表达式求值
//!
//! 解析结果用 CppDecl 枚举表示, 供 lower.rs 降级到 dcc C IR.

use crate::cpp::cpp_const_eval::{
    eval_cpp_const_full_with_calls, ConstexprContext, ConstexprFunction, CppStmt as ConstEvalStmt,
};
use crate::cpp::lexer::{CppKw, CppLexer, CppTok};
use crate::cpp::mangle::{ArrayBound, CvBits, MangleType, NestedName, Operator, TplSegment};
use crate::cpp::template_depth::MAX_TEMPLATE_DEPTH;
use crate::diagnostics::{Diagnostic, Span};
use crate::tokens::{Tok, TokKind};
use std::rc::Rc;
use std::sync::Arc;

/// 解析错误
#[derive(Debug, Clone)]
pub enum CppParseError {
    Unexpected(&'static str, String, Span),
    Unsupported(&'static str, Span),
    TooDeep(Span),
    /// 模板实例化嵌套深度超限 (见 template_depth.rs)
    TemplateDepthExceeded {
        depth: u32,
        max: u32,
        span: Span,
    },
}

impl CppParseError {
    /// 硬错误: 不参与"跳到一个分隔符后继续"的容错恢复.
    /// 模板/嵌套深度超限若被容错吞掉, 会把整棵超深类型降级成
    /// Opaque 原文 (长度随嵌套线性膨胀), 既丢失诊断码, 又拖慢后续阶段.
    pub fn is_fatal(&self) -> bool {
        matches!(self, CppParseError::TemplateDepthExceeded { .. } | CppParseError::TooDeep(_))
    }

    pub fn to_diag(&self, file: &str) -> Diagnostic {
        let mut span = self.span();
        span.file = Arc::from(file);
        match self {
            Self::Unexpected(want, got, _) => {
                Diagnostic::err("C0001", format!("expected {}, got '{}'", want, got), span)
            },
            Self::Unsupported(what, _) => {
                Diagnostic::err("C0002", format!("C++ feature not yet supported: {}", what), span)
                    .with_hint(
                        "M8 implements most C++ features; some advanced patterns may still fail",
                    )
            },
            Self::TooDeep(_) => Diagnostic::err("C0003", "nesting too deep", span),
            Self::TemplateDepthExceeded { depth, max, .. } => Diagnostic::err(
                "C0004",
                format!("template nesting depth {} exceeds limit {}", depth, max),
                span,
            )
            .with_hint("reduce template argument nesting (GCC equivalent: -ftemplate-depth)"),
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Self::Unexpected(_, _, s) | Self::Unsupported(_, s) | Self::TooDeep(s) => s.clone(),
            Self::TemplateDepthExceeded { span: s, .. } => s.clone(),
        }
    }
}

/// 继承基类描述
#[derive(Debug, Clone)]
pub struct BaseSpec {
    /// `public` / `private` / `protected` (M8 简化: 仅记录)
    pub access: Access,
    /// `virtual` 标记 (虚基类)
    pub is_virtual: bool,
    /// 基类名
    pub name: String,
    /// 模板实参 (如 `Base<int>` 中的 `int`)
    pub template_args: Option<Vec<crate::cpp::mangle::MangleType>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Public,
    Private,
    Protected,
}

/// 匿名位域的占位成员名 (`int : 3;` → `__bf_pad_<n>`)。
///
/// 语义层/布局层要据此区分「具名位域」与「padding」: 只有具名位域按其声明类型
/// 抬升记录对齐 (GCC `update_alignment_for_field` 里 `DECL_NAME (field) != 0`
/// 那一道门)。名字由 `anon_counter` 保证一个类里多次出现也不重名。
pub fn is_anon_bitpad_name(n: &str) -> bool {
    n.starts_with("__bf_pad_")
}

/// 位域声明符 `: 宽度` 的折叠结果 ([class.bit]/3: 宽度必须是整型常量表达式)。
///
/// 单独一个枚举而不是 `Option<u32>`, 是为了让「有 `: 宽度` 但折不出常量」这一
/// 状态在类型上就**无法**被下游误当成「没有位宽」或「位宽 0」:
/// 旧实现在这里只 `skip_bitfield_width` 把整段宽度丢掉, 于是位域按声明类型占满
/// 字节 —— 实测 `cpp_buffer.sysp` g++=105 / dcc=108、`def_pragma_macro` sizeof
/// g++=40 / dcc=48、`cpp_reader` sizeof g++=1712 / dcc=1736, 全部卡在同一个根因上。
/// 折不出来就必须由 sema 硬错中止 (见 `Sema::build_member_var`), 绝不静默错布局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitWidth {
    /// 折成常量 `n` 位 (`n` 可为 0: 匿名的 `int : 0;` 是「刷新存储单元」的合法写法)。
    Const(u32),
    /// 折不出常量。保留原文只为把诊断写清楚, 任何消费者都不得据此排版。
    NonConstant(String),
}

/// 类 / 结构体声明
#[derive(Debug, Clone)]
pub struct ClassDecl {
    pub name: String,
    /// `class` 或 `struct` (M8: 统一为 struct 在 C 中表达)
    pub is_struct: bool,
    /// M30.2: `union` 聚合 - lower 发射 union 关键字 (成员重叠语义).
    pub is_union: bool,
    /// 基类列表 (M8: 含普通 / 虚基)
    pub bases: Vec<BaseSpec>,
    pub members: Vec<CppDecl>,
    /// G22: 类体内每个成员的访问级别 `(成员名, access)`.
    /// 访问说明符 (`public:` / `private:` / `protected:`) 只影响其**后**面的
    /// 成员, 起点默认 `struct`/`union` = public, `class` = private.
    /// 表按声明顺序记录, 允许同名 (重载) 多项; 未记录 = 该成员访问级别未知,
    /// sema 按类的默认访问回退 (不臆造 private).
    pub member_access: Vec<(String, Access)>,
}

/// 从成员声明取出用于 `ClassDecl::member_access` 索引的键.
/// 构造函数用类名, 析构函数用 `~类名` (与 sema 侧登记的名字一致).
pub fn member_access_key(d: &CppDecl) -> Option<String> {
    match d {
        CppDecl::MemberVar { name, .. } => Some(name.clone()),
        CppDecl::MemberFn { name, .. } => Some(name.clone()),
        CppDecl::Ctor { class, .. } => Some(class.clone()),
        CppDecl::Dtor { class, .. } => Some(format!("~{}", class)),
        // D221: 转型函数的身份**含转换目标**: `operator int` 与
        // `operator machine_mode` 是两个不同的成员函数, 都取 `op.encode_name()`
        // (`CastTo` 的 Itanium 短码是 `cv`) 会让它们登记成同一个名字 ——
        // 同一个类里两个转型互相覆盖, 是静默错值那一类。
        CppDecl::OperatorFn { op, .. } => match op {
            crate::cpp::mangle::Operator::CastTo(t) => {
                Some(format!("operator{}", crate::cpp::template::mangle_type_to_text(t)))
            }
            other => Some(format!("operator{}", other.encode_name())),
        },
        CppDecl::Class(cd) => Some(cd.name.clone()),
        CppDecl::Typedef { name, .. } => Some(name.clone()),
        CppDecl::Using { path, .. } => path.last().cloned(),
        _ => None,
    }
}

/// 查一个成员在类体内的声明访问级别.
///
/// `member_access` 表只记录类体循环里真正碰到的访问说明符; 合成/重建的
/// `ClassDecl` (模板实例、模块接口) 表可能为空, 此时回退到语言默认
/// (`struct`/`union` -> public, `class` -> private), 而不是臆造 private ——
/// 历史实现把所有成员写死为 private, 导致 `struct` 的公开字段在外部访问时
/// 被误判为越权.
/// 同名 (重载) 多项时取最后一条 (后声明的可见性覆盖先声明的).
pub fn member_decl_access(cd: &ClassDecl, member: &CppDecl) -> Access {
    let default = if cd.is_struct { Access::Public } else { Access::Private };
    let key = match member_access_key(member) {
        Some(k) => k,
        None => return default,
    };
    cd.member_access
        .iter()
        .rev()
        .find(|(n, _)| *n == key)
        .map(|(_, a)| *a)
        .unwrap_or(default)
}

/// 模板参数 (M8 简化: 仅类型参数)
#[derive(Debug, Clone)]
pub struct TemplateParam {
    pub name: String,
    /// 默认实参 (M8: 简化, 解析但不强求)
    pub default: Option<MangleType>,
    /// M30.1: 非类型形参种类 (`template <typename T, bool B>` 的 B 为
    /// Some(Bool)). None = 类型形参. 种类仅用于解析/默认值求值,
    /// 实例化管道统一用 MangleType::NonType 表示值.
    pub non_type: Option<MangleType>,
    /// C++11 参数包 (typename... Args). 解析时容忍, lower 时忽略 `...`.
    pub is_pack: bool,
    /// G11: 是否为模板模板参数 (`template<typename> class C`)
    /// Some(n) = 接受 n 个类型形参的模板模板参数 (如 `vector` 接受 1 个)
    /// None = 普通类型参数
    pub template_params: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct TemplateArgs {
    /// 形参名 (T / U / ...) 列表
    pub params: Vec<TemplateParam>,
    /// D111: 函数模板**声明符形参表**中各形参的默认实参**表达式** (与模板头部形参无关)。
    /// `Some(e)` = 该形参带一个已成功解析的默认表达式; `None` = 无默认, 或有默认但
    /// 表达式未能解析 (保守视作无)。
    /// 供 `deduce_args` 判定「少给尾部实参是否合法」(仅当被省略的每个尾部形参都是
    /// `Some` 才放宽), 并由 native 调用点把缺省实参按此表补齐 —— 只有既知「有默认」
    /// 又能「拿到其值表达式」才可放宽, 否则宁可硬拒 (假阴性, 绝不静默错值)。长度与
    /// FreeFn.params 一致; 仅经 `parse_template_decl` 的自由函数模板路径填充, 其余注册
    /// 路径留空 (=> `len != params.len()` => deduce 不放宽, 维持旧行为)。
    pub fn_param_defaults: Vec<Option<CppExpr>>,
}

/// Catch 子句
#[derive(Debug, Clone)]
pub struct CatchClause {
    /// `T& e` 中的类型与名; None 表示 `catch (...)`
    pub ty: Option<MangleType>,
    pub name: Option<String>,
    pub body: CppBody,
}

/// Lambda 捕获列表
#[derive(Debug, Clone)]
pub enum Capture {
    /// `[this]`
    This,
    /// `[&]`
    ByRefAll,
    /// `[=]`
    ByValAll,
    /// `[x]`
    ByVal(String),
    /// `[&x]`
    ByRef(String),
    /// `[&x = expr]` (M8: 简化为 by-ref capture)
    Init(String, Box<CppExpr>),
}

#[derive(Debug, Clone)]
pub struct LambdaExpr {
    pub captures: Vec<Capture>,
    pub params: Vec<(String, MangleType)>,
    pub body: CppBody,
    /// 降级时分配的闭包类型名 (lower 阶段填充)
    pub closure_name: String,
}

/// 构造函数初始化列表 (ctor-initializer) 的一个条目。
///
/// `Class() : base(1, 2), member(x) {}` 里每个 `name(arg-list)` 都是一条。
/// 实参**必须**保留为列表而不是压成单个表达式:
/// - 空列表 `s()` 是「默认初始化」, 与「没有初始化条目」意义不同 (类类型成员
///   会走零参构造, 标量成员会值初始化为 0);
/// - 多实参 `B(1, 2)` 是基类/类成员的构造器重载选择依据, 早期把它折叠成
///   逗号表达式的最后一个值会丢掉实参个数, 选不到正确的重载。
#[derive(Debug, Clone)]
pub struct CppCtorInit {
    /// 基类名或非静态数据成员名 (未解析, 允许 `ns::Base` 形式的限定名)
    pub name: String,
    /// 圆括号/花括号内的实参列表; 空 = 默认初始化
    pub args: Vec<CppExpr>,
    /// 是否使用花括号形式 `name{...}` (列表初始化)
    pub braces: bool,
}

impl CppCtorInit {
    /// `name(args...)` 形式 (空 args 即默认初始化 `name()`)。
    pub fn direct(name: impl Into<String>, args: Vec<CppExpr>) -> Self {
        CppCtorInit {
            name: name.into(),
            args,
            braces: false,
        }
    }

    /// `name{args...}` 列表初始化形式。
    pub fn braced(name: impl Into<String>, args: Vec<CppExpr>) -> Self {
        CppCtorInit {
            name: name.into(),
            args,
            braces: true,
        }
    }
}

/// 解析后的顶层 / 类内声明
#[derive(Debug, Clone)]
pub enum CppDecl {
    /// 自由函数
    FreeFn {
        ret: MangleType,
        name: String,
        params: Vec<(String, MangleType)>,
        body: CppBody,
        /// M26.1: `noexcept` / `noexcept(expr)` 修饰 - 异常不外传
        is_noexcept: bool,
        /// M30.5: trailing return type `auto f() -> Ret`
        trailing_ret_type: Option<MangleType>,
        /// 链接性: 命名空间作用域的 `static` => **内部链接** ([basic.link]/3)。
        ///
        /// 与 [`Self::MemberFn`] 的 `is_static` **语义完全不同**, 不可混用:
        /// 那里的 `static` 是「静态成员函数」(无 `this`), 属类作用域存储,
        /// 与链接性无关, 成员函数照样是外部链接。这里只可能出现在**非成员**
        /// 声明上, 含义是「本 TU 私有」: 发射端必须给 STB_LOCAL, 它绝不能
        /// 成为跨 TU 的链接目标 (否则两个 TU 里的同名 static 会互相串)。
        is_static: bool,
        /// 链接性: `inline` 说明符 => **模糊链接** (vague linkage,
        /// [basic.link]/6 + [dcl.fct.spec]/4)。
        ///
        /// 允许多 TU 各发一份完全相同的定义, 链接器任选其一 => STB_WEAK。
        /// 显式写出的 `inline` 与「类体内定义的成员函数」的隐式 inline
        /// ([class.member.functions]/1: 类体内定义即视为 inline) 都记在这一位,
        /// 由 [class.member.functions] 补的隐式值在 sema 与显式声明合并时取并集。
        is_inline: bool,
    },
    /// M30.9: static_assert(constant-expr, "message")
    StaticAssert {
        condition: CppExpr,
        message: Option<String>,
    },
    /// 类外成员函数定义
    MemberFn {
        class: String,
        ret: MangleType,
        name: String,
        params: Vec<(String, MangleType)>,
        body: CppBody,
        /// 是否有 `virtual` 修饰
        is_virtual: bool,
        /// 是否有 `override` / `final` 修饰 (M17.0: 区分 `override` vs `final`)
        is_override: bool,
        /// M17.0: `final` 修饰 - vtable 项关闭, 阻止派生类覆盖
        is_final: bool,
        /// 是否 const 方法
        is_const: bool,
        /// M17.0: `noexcept` 修饰 - 异常不外传
        is_noexcept: bool,
        /// M17.0: `volatile` 成员函数 - 体内 this 访问走 volatile load/store
        is_volatile: bool,
        /// M17.0: `friend` 标记 - 不属于 this 类成员, 但有访问权限
        is_friend: bool,
        /// `static` 标记 - 类作用域成员函数, **没有 `this`**
        ///
        /// 静态性必须进入 AST: 它在 [class.static.data] 里决定调用形态
        /// (`S::f()` 不能递对象), 也与 cv 限定一样是重载决议的输入。以前
        /// 它在 parser 里被吐掉, sema/hir/lowering 全链都只能把 `S::f()`
        /// 当成要 `this` 的成员调用 (报 member function call missing this argument)。
        is_static: bool,
        /// 链接性: 成员函数是否具备**模糊链接** (vague linkage) => STB_WEAK。
        ///
        /// 两个来源 ([class.member.functions]/1 与 [dcl.fct.spec]/4):
        ///   * 类**体内**写的定义 (哪怕一个关键字都不写) 隐式就是 inline;
        ///   * 类体外定义 (`Ret C::f() { }`) 只在显式写 `inline` 时才是 inline。
        /// 判据由 parser 现场给出 (它知道这条声明来自类体还是类外), 因此下游
        /// 不必再从名字/前缀反推。注意 `static` 成员函数**不**改变链接性:
        /// 这一位与上面的 `is_static` 正交。
        is_inline: bool,
    },
    /// 构造函数 (类外)
    Ctor {
        class: String,
        params: Vec<(String, MangleType)>,
        /// 成员初始化列表 (每个条目携带完整实参列表, 见 `CppCtorInit`)
        inits: Vec<CppCtorInit>,
        body: CppBody,
        is_virtual: bool,
        /// M17.0: `explicit` 标记 - 阻止隐式转换
        is_explicit: bool,
        /// M17.0: `noexcept` 标记
        is_noexcept: bool,
        /// 链接性: 构造函数的模糊链接判据, 与 [`Self::MemberFn`] 的 `is_inline`
        /// 同法 (类体内定义隐式 inline / 类体外需显式 `inline`) => STB_WEAK。
        is_inline: bool,
    },
    /// 析构函数 (类外)
    Dtor {
        class: String,
        body: CppBody,
        is_virtual: bool,
        /// M17.0: `noexcept` 标记
        is_noexcept: bool,
        /// 链接性: 析构函数的模糊链接判据, 同 [`Self::Ctor`] 的 `is_inline`。
        is_inline: bool,
    },
    /// 成员变量
    MemberVar {
        ty: MangleType,
        name: String,
        /// M17.0: `mutable` 标记 - 即使在 const 方法中也可修改
        is_mutable: bool,
        /// `volatile` 标记 - 成员变量为 volatile 限定
        is_volatile: bool,
        /// `const` 标记 - 成员对象为 const 限定 (重载决议要看它)
        is_const: bool,
        /// `static` 标记 - 类作用域的**静态**数据成员 (不属于子对象布局)
        ///
        /// 它是 [class.static.data] 的声明, 不是字段: `struct integral_constant<T,v>
        /// { static const T value = v; }` 这类 traits 的 `value` 就靠它进入语义层。
        is_static: bool,
        /// 类内初值 (`static constexpr int N = 8;` 的 `8`)。非静态数据成员的类内
        /// 初值是**默认初值** (构造时用), 静态成员的则是常量定义。
        init: Option<CppExpr>,
        /// 位域宽度 ([class.bit]); `None` = 普通对象成员。详见 [`BitWidth`]。
        bit_width: Option<BitWidth>,
    },
    /// M30.2: 匿名聚合实例成员 `union { ... } temp;` / `struct {...} x;`
    /// (obstack temp/chunkfun/freefun, cpp_hash_table val) - 定义与
    /// 实例变量一体, lower 原样发射 C 匿名聚合 (字段重叠保留).
    AnonAggr {
        is_union: bool,
        members: Vec<CppDecl>,
        name: String,
    },
    /// 类 / 结构体声明
    Class(ClassDecl),
    /// 命名空间 (M8)
    Namespace {
        /// 命名空间名; None 表示匿名
        name: Option<String>,
        body: Vec<CppDecl>,
    },
    /// using 声明 / using namespace
    Using {
        /// 是否是 `using namespace X` (true) / `using X::Y` (false)
        is_namespace: bool,
        /// 限定路径
        path: Vec<String>,
    },
    /// C++20: `using enum Color;` - 将枚举值引入当前作用域
    /// 降级: C 枚举值已在同一作用域, 故为 no-op.
    UsingEnum { name: String },
    /// 运算符重载函数 (M8)
    OperatorFn {
        /// 限定名 (含 class 与 operator 名)
        class: Option<String>,
        op: crate::cpp::mangle::Operator,
        /// 一元 / 二元 / 转型 / 函数调用
        params: Vec<(String, MangleType)>,
        body: CppBody,
        ret: MangleType,
        /// 一元 / 转型才用: 形参列表为空
        is_unary: bool,
        /// 链接性: 命名空间作用域 `static operator==(...)` => 内部链接 (STB_LOCAL)。
        /// 与 [`CppDecl::FreeFn`] 的 `is_static` 同义 (非成员运算符就是自由函数);
        /// `class: Some(_)` (成员运算符) 时该位恒为 false —— 类体内的 `static`
        /// 是「静态成员」而非内部链接。
        is_static: bool,
        /// 链接性: 模糊链接 (显式 `inline`, 或成员运算符在类体内的隐式 inline)
        /// => STB_WEAK。同 [`CppDecl::FreeFn`] 的 `is_inline`。
        is_inline: bool,
    },
    /// 模板声明 (M8: 简化, 仅作语法占位 + 立即展开)
    /// requires: 模板头后的 `requires 约束` 文本 (M26: 实例化时求值过滤)
    /// is_export: `export template` 时为 true (M26: BMF 导出标记)
    Template {
        params: TemplateArgs,
        decl: Box<CppDecl>,
        requires: Option<String>,
        is_export: bool,
    },
    /// C++20 partial specialization (M10+):
    ///   `template <typename T> class Foo<T*> { ... }`
    ///   `template <typename T> void foo<T>(T) { ... }` 不被支持
    PartialSpec {
        params: TemplateArgs,
        /// 特化模式，字符串形式：`T*`, `int`, `std::vector<T>` 等
        pattern_text: String,
        decl: Box<CppDecl>,
    },
    /// G13: Full specialization (显式特化)
    /// `template<> class Foo<void> { ... }`
    /// `template<> struct Allocator<int> { typedef int value_type; };`
    /// 注意：<>() 为空表示全特化；有具体参数也是全特化
    /// 与偏特化的区别：无模板形参列表，直接指定具体类型
    FullSpec {
        /// 特化实参 (写在**名字之后**的 `<...>` 里), 如 `[void]` / `[int, double]`.
        /// `template<>` 的形参表对全特化恒为空, 不是实参来源.
        specific_args: Vec<MangleType>,
        /// D201: [temp.spec]/6 允许显式特化**先声明、后定义** ——
        /// `template<> class allocator<void>;` 只有声明、没有定义体 (替身头
        /// `bits/memoryfwd.h:66`, 每份拉 `<new>`/`<type_traits>` 的 C++ TU 都会
        /// 命中)。`false` = 只有声明, 它**不是一个实体**:
        ///   * 不得注册进 `TemplateRegistry::full_specs` —— 那里 `class.members`
        ///     恒空, `find_full_spec` 会把它当成真的特化体命中, 于是
        ///     `allocator<void>` 静默变成 1 字节的空类 (错值而非错码, 红线级);
        ///   * 也不产生任何符号, 所以后到的定义体照常只注册一枚 —— 「同一条
        ///     特化只有一个定义」([temp.spec]/6 + [basic.link]/6) 因此是**结构性**
        ///     成立的, 不需要额外的合并算法 (也不存在第二份真源)。
        /// 定义体在后、声明在后 (先定义后补一句声明) 两种书写序都走同一个标志。
        has_body: bool,
        /// 特化体本身就是一个完整的类声明:
        /// `name` 是被特化的主模板名, `bases` 是特化体**自己的**基类列表
        /// (全特化不从主模板继承基类, `template<> struct A<int> : B {}` 的
        /// 基类就是 `B`), `members`/`member_access` 原样保留全部成员种类
        /// (成员函数 / 变量 / typedef / enum / 嵌套类) —— 早前压成 CppBody
        /// 后只余 MemberVar 与 Typedef, `enum { value = 1 }` 这类 trait
        /// 惯用法整个丢失, 基类也凭空消失。
        /// `has_body == false` 时本字段只携带**被特化的主模板名**, 成员/基类恒空。
        class: ClassDecl,
    },
    /// `using Base::Base;` 继承构造函数 (M10+)
    InheritingCtor { class: String, base: String },
    /// C++20 concept 定义 (M9: 占位, 立即展开为 no-op)
    Concept {
        name: String,
        /// constraint expression 文本 (M10+ 解析为简单 constraint 树)
        body_text: String,
    },
    /// C++20 module 声明 (M9: 占位, 立即展开为 no-op)
    /// `module foo;` / `export module foo;` / `module;`
    /// M10+: 支持分区 `module foo:part1;`
    Module {
        name: Option<String>,
        partition: Option<String>,
        is_export: bool,
    },
    /// C++20 import 声明 (M9: 占位, 立即展开为 no-op)
    /// `import foo;` / `import <iostream>;` / `import "header.h";`
    Import { path: Vec<String> },
    /// M26.4: `module :private;` 私有片段 - 之后的声明不导出
    PrivateFragment,
    /// C++20 export 块声明 (M9: 占位, 立即展开为 no-op)
    ExportBlock(Vec<CppDecl>),
    /// M11: extern "C" { ... } 块 (M18: 透传原文到 lower 输出).
    ///
    /// D70: 块体在**主解析器**里解析一次, 结果一并携带:
    /// * `0` = 原文 (`lower` 后端整体 re-emit 为 extern "C" 块, 保留 C 链接语义);
    /// * `1` = 块体解析出的声明 (native/sema 直接消费, 不再另起子解析器重解析).
    ///
    /// 关键: 块体解析时把其中的编译期常量表 (`int_consts` / `global_obj_tys` /
    /// `constexpr_fns`) 回灌进主解析器, 使 `extern "C"` 头 (GCC 的 internal.h 整份
    /// 包在 `extern "C"` 里) 内的枚举量 / constexpr 对后续常量折叠可见 —— 否则
    /// `int a[spec_nodes::M_HWM]` 这类维度在解析期折不动, 整条声明降级 Opaque.
    RawExternC(String, Vec<CppDecl>),
    /// M30: 顶层全局变量声明 (`int g = 5;` / `Tpl<Args>::member g;`).
    /// 之前 Ident 起始的变量声明误入 parse_free_fn (要求 `(`), 失败后
    /// 整个文件降级 strip-keywords 模式; 现在显式解析并输出 C 全局变量.
    GlobalVar {
        ty: MangleType,
        name: String,
        init: Option<CppExpr>,
        /// `static` 修饰 (C 同义: 内部链接)
        is_static: bool,
        /// `volatile` 修饰
        is_volatile: bool,
        /// `const` 修饰 (重载决议 / 常量性)
        is_const: bool,
    },
    /// M30: typedef 声明。M30: 带目标类型与别名，使模板实例别名
    /// (`typedef Name<Args> alias`) 和模板类内 typedef
    /// (`typedef T type;`) 可被记录与实例化替换; lower 对普通
    /// typedef 仍不产生 C 输出 (类型由后续引用处展开).
    Typedef { target: MangleType, name: String },
    /// G9: inline namespace (for ABI versioning like __cxx11)
    InlineNamespace {
        name: Option<String>,
        body: Vec<CppDecl>,
    },
    /// G10: extern template (suppresses implicit instantiation)
    ExternTemplate(Box<CppDecl>),
    /// M18.0: 空占位声明 (enum / 修饰后无实际声明时使用)
    Empty,
    /// C++ enum declaration with scoped members and optional underlying type.
    Enum {
        name: String,
        scoped: bool,
        underlying: Option<String>,
        variants: Vec<(String, Option<String>)>,
    },
    /// 无法解析的声明，保留原始源文本，lower 时原样输出。
    /// parser 容错恢复时，将跳过区域的原文保存于此，
    /// 避免声明内容在降级过程中丢失。
    Opaque(String),
}

/// [`CppParser::attach_out_of_class_template_members`] 第一阶段摘下来的
/// 「类模板的类外定义」, 连同它在源码里的**书写归属**。
///
/// 分两阶段 (摘下 / 放进类体) 的原因: 类模板与它的类外定义可以分处两个同名
/// `namespace ns {}` 块 (GCC 头里很常见), 只有完整扫过整个声明序列之后才知道
/// 某条定义到底归不归得上。
struct PendingTemplateMember {
    /// 定义里书写的所属主模板名, 已剥掉实参表: `K` (短名) / `ns::K` (限定名)
    written: String,
    /// D113: 定义里书写的**实参表文本** (剥掉外层 `<>`, 未归一化): 对主模板类外
    /// 定义常为空 (`K<T>::f` 里 `T`), 对**偏特化**类外定义是特化 pattern
    /// (`vec<T, va_heap, vl_ptr>::pop` 里 `T, va_heap, vl_ptr`)。供归属时区分该定义
    /// 归主模板还是某个 pattern 相等的偏特化。
    written_args: String,
    /// 定义所在的作用域路径 (`""` = 全局, `ns`, `outer::inner`;
    /// 匿名命名空间记成 `<anon>`, 与具名作用域不互认)
    path: String,
    /// 声明本身 (恒为 `CppDecl::Template { decl: MemberFn|Ctor|Dtor }`)
    decl: CppDecl,
}

#[derive(Debug, Clone, Default)]
pub struct CppBody {
    pub stmts: Vec<CppStmt>,
    /// M30.2: true = 纯声明 (类内 `Ret m() const;` 无 body). lower 端据此
    /// 输出原型而非空 weak 定义 (空定义会与类外定义产生重复符号, 链接器
    /// 可能选空的那个, 静默吞掉正确实现).
    pub is_decl: bool,
}

/// 一条声明里被多个 init-declarator **共享**的 decl-specifier-seq.
///
/// 关键约束 ([dcl.name]/[dcl.aoffset]): 指针 / 引用 / 数组层级属于 **declarator**,
/// 不属于 decl-specifier —— `int *p, q;` 中 `q` 的类型是 `int`, 不是 `int*`。
/// 所以这里只保存剥掉所有 `*` / `&` / `[N]` 之后的**基础类型**加上存储期与 cv
/// 限定, 每个 declarator 各自携带自己的层级 (见 [`InitDeclarator::layers`])。
#[derive(Debug, Clone)]
pub struct DeclSpec {
    /// decl-specifier 的类型部分, **不含**任何 declarator 层级.
    pub ty: MangleType,
    /// `static` 存储期 (`static int a = 1, b = 2;`).
    pub is_static: bool,
    /// `volatile` 限定 (与 [`CppStmt::LocalVar::is_volatile`] 同一语义).
    pub is_volatile: bool,
    /// `const` 限定 (与 [`CppStmt::LocalVar::is_const`] 同一语义).
    ///
    /// 对象类型的顶层 cv 是**重载决议**的一部分 (`f()` 与 `f() const` 选哪个),
    /// 因此不能像以前那样在说明符循环里被直接吐掉。
    pub is_const: bool,
}

/// declarator 名前的 `*` / `&` 层级.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaratorLayer {
    /// `*` —— 指针。`to_cv` = 这一层**所指类型**的顶层 cv (D87)。
    Pointer { to_cv: CvBits },
    /// `&` —— 引用（`to_cv` 同 [`Self::Pointer`]）
    Reference { to_cv: CvBits },
}

impl DeclaratorLayer {
    /// 源码里**刚写下**的一个 `*`。
    ///
    /// 它不带所指 cv: `const S *p` 的那一位来自 decl-specifier, 由
    /// [`InitDeclarator::full_ty`] 从 `spec_cv` 落到最内层。声明子**自身**的
    /// const (`S * const p`) 也不属于这里 —— 那是那个指针对象的顶层 cv,
    /// 不是所指的 (变量这一位的丢失已单独登记为 D97)。
    fn bare_ptr() -> Self {
        Self::Pointer {
            to_cv: CvBits::NONE,
        }
    }

    /// 源码里**刚写下**的一个 `&` (同 [`Self::bare_ptr`] 的口径)。
    fn bare_ref() -> Self {
        Self::Reference {
            to_cv: CvBits::NONE,
        }
    }
}

/// 声明符名后 `[...]` 里的单个数组维度。
///
/// `Const(k)` = 当场能折出的定长 (含不完整数组的 `0` 哨兵);
/// `Sym(name)` = **依赖边界** —— 下标是一个非类型模板形参名 (`T items[N];` 的
/// `N`), parser 阶段无从求值, 留住名字到实例化时再代入;
/// `Deferred(b)` = **显式边界但 parser 折不动** —— 值只存在于符号表里 (类的
/// `static const` / 类模板特化的成员)。旧行为是把整个维度丢掉 (对象退化成标量,
/// 实测 `int h[S::K];` 编成 4 字节而不是 16), 现在留住**边界表达式本身**交给
/// sema 按 [dcl.array]/5 求值, 求不出即硬诊断。
#[derive(Debug, Clone)]
pub enum ArrayDim {
    Const(usize),
    Sym(String),
    Deferred(Rc<crate::cpp::mangle::DeferredArrayBound>),
}

/// `Const`/`Sym` 按值比, `Deferred` 按**边界原文**比 (与
/// [`crate::cpp::mangle::ArrayBound`] 同一口径): 原文是 parser 从 `[`..`]` 之间
/// 精确切出的, 不同边界不会塌成同一个值。
impl PartialEq for ArrayDim {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Const(a), Self::Const(b)) => a == b,
            (Self::Sym(a), Self::Sym(b)) => a == b,
            (Self::Deferred(a), Self::Deferred(b)) => a.text == b.text,
            _ => false,
        }
    }
}
impl Eq for ArrayDim {}

/// 同一条声明里的单个 init-declarator: `int a = 1, *b[2];` 里的 `a = 1` 与 `*b[2]`.
#[derive(Debug, Clone)]
pub struct InitDeclarator {
    /// 名前的 `*` / `&` 层级, 按源码书写顺序 (`int *&p` -> `[Pointer, Reference]`).
    pub layers: Vec<DeclaratorLayer>,
    /// 名后的数组维度, 按源码书写顺序 (`a[2][3]` -> `[2, 3]`).
    pub array_dims: Vec<ArrayDim>,
    /// D105: 名后的函数参数表 (`typedef Ret Name(params);` / `typedef Ret (Name)(params);`
    /// 这类**函数类型** declarator)。Some 时该 declarator 的完整类型是函数类型
    /// `Function { ret: 返回类型(base 叠加声明符级 `*`/`&` 层), params }`（见 `full_ty`，
    /// Function 套在 layers 之后）；普通变量/指针/数组 declarator 恒 None。函数**指针**
    /// declarator `Ret (*Name)(params)` 由上游直接拼成 `Pointer(Function)` 作基底, 不走这一位。
    pub fn_params: Option<Vec<MangleType>>,
    pub name: String,
    pub init: Option<CppExpr>,
    /// 位域宽度 (`int x : 3;` 的 `3`), 见 [`BitWidth`]。
    ///
    /// 属于**本 declarator**: `int a : 1, b : 2;` 是两个位宽各自的位域
    /// ([class.bit]/1 的 bitfield-declarator-list)。
    pub bit_width: Option<BitWidth>,
}

impl InitDeclarator {
    /// 该 declarator 的完整类型 = [`DeclSpec::ty`] 叠加自己的层级.
    ///
    /// 包装顺序与旧的单 declarator 路径逐字一致: 先按源码顺序套 `*` / `&`,
    /// 再把数组维度**从内向外**套 (源顺序 `[2][3]` => `Array(Array(T, 3), 2)`).
    pub fn full_ty(&self, spec: &DeclSpec) -> MangleType {
        let mut ty = spec.ty.clone();
        // D87: decl-specifier 的 cv 限定的是**基础类型**, 因此它要落到最内层那个
        // `*`/`&` 节点的 to_cv 上 —— `const S *p` 的所指是 `const S`, 不是 `S`
        // (`MangleType::Pointer { to_cv: CONST, S}`)。没有任何指针/引用层级时,
        // 这一位是对象自身的顶层 cv, 已由 `DeclSpec::is_const`/`is_volatile` 带着走,
        // 不进类型 (标准规定 `f(const S)` 与 `f(S)` 是同一个函数, [dcl.fct]/5)。
        let spec_cv = CvBits {
            is_const: spec.is_const,
            is_volatile: spec.is_volatile,
        };
        for (depth, layer) in self.layers.iter().enumerate() {
            // D87: 从已解析类型里剥出来的那一层自带所指 cv (`const int *p, q;` 的
            // `p` 那一层、`const int **pp` 的外层), 以它为准; 没有的那一层才继承
            // decl-specifier 的 cv (只有最内层那个才是被基础类型限定的)。
            let (layer_cv, is_ptr) = match layer {
                DeclaratorLayer::Pointer { to_cv } => (*to_cv, true),
                DeclaratorLayer::Reference { to_cv } => (*to_cv, false),
            };
            let to_cv = if layer_cv == CvBits::NONE && depth == 0 {
                spec_cv
            } else {
                layer_cv
            };
            ty = if is_ptr {
                MangleType::ptr_cv(to_cv, Box::new(ty))
            } else {
                MangleType::lref_cv(to_cv, Box::new(ty))
            };
        }
        // D105: 函数类型 declarator (`Ret Name(params)` / `Ret (Name)(params)` 的 typedef) 的
        // 目标是**函数类型** `Function { ret, params }`。按 [dcl.fct] 声明符从内往外读: 名先与
        // `(params)` 结合成函数, 其**返回类型** = 上面 base 叠加声明符级 `*`/`&` 后的结果 ——
        // 故 Function 必须套在 layers **之后**（如 `typedef int *fnret_t(int);` 是「返回 int*
        // 的函数」= `Function{ ret: Pointer(int) }`, 而非 `Pointer(Function{ ret: int })`）。
        // 于是 `Name*` 得 `Pointer(Function)`、经它间接调用按 [conv.func]/D40 正确建模。
        // fn_params 与 array_dims 无合法 C++ 语法可共存（函数不能返回数组）, 故 Function 套在
        // array_dims 之前; 非函数 declarator fn_params=None、此支为 no-op、行为完全不变。
        if let Some(params) = &self.fn_params {
            ty = MangleType::Function {
                ret: Box::new(ty),
                params: params.clone(),
            };
        }
        for n in self.array_dims.iter().rev() {
            ty = match n {
                ArrayDim::Const(k) => MangleType::Array(Box::new(ty), *k),
                // 依赖边界 (`T items[N];` 的 `N`): 留住数组性与形参名,
                // 实例化时由 `substitute_type` 折回定长 `Array`。
                ArrayDim::Sym(name) => {
                    MangleType::ArrayDyn(Box::new(ty), ArrayBound::Dep(name.as_str().into()))
                },
                // 显式边界、parser 折不动: 把边界表达式挂进类型, 由 sema 求值
                // (`Sema::convert_type` 的 `ArrayDyn` 臂 -> D196 的唯一折叠入口)。
                ArrayDim::Deferred(b) => {
                    MangleType::ArrayDyn(Box::new(ty), ArrayBound::Deferred(b.clone()))
                },
            };
        }
        ty
    }

    /// 展开成语义等价的单 declarator 语句 ([`CppStmt::LocalVar`] /
    /// [`CppStmt::StaticLocal`]) —— 下游「按变量逐个处理」的 pass 统一走这条归约,
    /// 不必各自复刻 `LocalVar` 的语义.
    pub fn to_stmt(&self, spec: &DeclSpec) -> CppStmt {
        let ty = self.full_ty(spec);
        if spec.is_static {
            CppStmt::StaticLocal {
                ty,
                name: self.name.clone(),
                init: self.init.clone(),
                is_volatile: spec.is_volatile,
                is_const: spec.is_const,
            }
        } else {
            CppStmt::LocalVar {
                ty,
                name: self.name.clone(),
                init: self.init.clone(),
                is_volatile: spec.is_volatile,
                is_const: spec.is_const,
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum CppStmt {
    Expr(CppExpr),
    Return(Option<CppExpr>),
    If {
        cond: CppExpr,
        then: Box<CppBody>,
        els: Option<Box<CppBody>>,
    },
    /// M17.0: `if constexpr (cond) { ... }` 编译期分支 - lower 时 const 求值并选分支
    IfConstexpr {
        cond: CppExpr,
        then: Box<CppBody>,
        els: Option<Box<CppBody>>,
    },
    While {
        cond: CppExpr,
        body: Box<CppBody>,
    },
    For {
        init: Option<Box<CppStmt>>,
        cond: Option<CppExpr>,
        step: Option<Box<CppStmt>>,
        body: Box<CppBody>,
    },
    /// C++11 range-based for ([stmt.rangefor]/1):
    /// `for ( for-range-declaration : range-expression ) statement`
    ///
    /// **为什么是独立变体, 而不是在 parser 里就地摊成 [`CppStmt::For`]**:
    /// 展开的每一步都要类型信息 —— `__range` 的存储形态 (左值绑引用 / 纯右值物化 /
    /// 数组的 `auto (&__range)[N]` 特例)、`begin`/`end` 的「成员优先」次序
    /// ([iterator.range]/1)、迭代器类型 —— 而 dcc 的 parser **没有任何局部变量类型表**:
    /// 全部 `auto` 推导都在 sema 的 `CppStmt::LocalVar` 臂里完成, `MangleType` 连推导
    /// 出来的引用类型都表达不了 (只有 `Auto` 叶子)。实测: `auto& r = x;` 在 sema 报
    /// `unsupported type: Auto`; `auto&& r = x;` 连声明都不算 (走表达式路径 →
    /// `undeclared identifier: auto`)。
    ///
    /// 所以 parser 只做**语法识别**, 展开交给 sema 的 `Sema::build_range_for`, 它产出的
    /// 仍是经典的 `Block{ __range 声明; For{...} }` —— 语义工作 (推导 / 成员查找 /
    /// 重载决议 / 转换) 全部由既有 sema 机制承担, 没有第二份迷你求值器。
    RangeFor {
        /// for-range-declaration: `LocalVar` / 单 declarator 的 `LocalVarList`,
        /// 初始化式恒为 `None`, 由 sema 填成 `= *__for_begin`。
        decl: Box<CppStmt>,
        /// range-expression ([stmt.rangefor]/1)。
        range_expr: Box<CppExpr>,
        body: Box<CppBody>,
        span: Span,
    },
    Block(CppBody),
    /// `this->member = expr` 或 `this->member(args)`
    ThisMember(String, Box<CppStmt>),
    /// M9: 局部变量声明 `T name;` / `T name = init;` / `auto name = init;`
    LocalVar {
        ty: MangleType,
        name: String,
        init: Option<CppExpr>,
        is_volatile: bool,
        /// `const` 限定 (重载决议用)
        is_const: bool,
    },
    /// M10+: 静态局部变量 `static T name = init;`
    /// 触发 `__cxa_guard_*` 调用 (C++ ABI 线程安全单次初始化)
    StaticLocal {
        ty: MangleType,
        name: String,
        init: Option<CppExpr>,
        is_volatile: bool,
        /// `const` 限定 (重载决议用)
        is_const: bool,
    },
    /// D216: **块作用域 `extern` 声明** —— `int f() { extern T arr[N]; return arr[0]; }`
    ///
    /// 文法上它和普通局部声明是同一条产生式 ([dcl.stor.spec]/1 的
    /// decl-specifier-seq 含 storage-class-specifier), 但**语义完全相反**:
    /// [basic.scope.pdecl] + [dcl.stor.spec]/6 规定它**不在块作用域引入实体** ——
    /// 名字指向外层 (命名空间作用域) 的同一对象; 既不分配栈槽, 也不构造/析构。
    ///
    /// 负载仍是同一套 declarator 机器产出的声明语句 (`LocalVar` / `StaticLocal`
    /// / `LocalVarList`, 多 declarator `extern int a, b;` 一并覆盖), 区别全部由
    /// sema 解释。这样「声明符怎么解析」只有一座真源, 而链接性这条语义有**自己**
    /// 的节点, 不会被塞进 `LocalVar` 的某个布尔位里被下游忽略。
    ///
    /// 触发源: GCC `build/gcc/insn-modes-inline.h:18` 的
    /// ```c
    /// inline poly_uint16 mode_size_inline (machine_mode mode) {
    ///   extern poly_uint16 mode_size[NUM_MACHINE_MODES];   // 函数体内
    ///   ...
    /// ```
    /// 该函数随 `machmode.h` 展开进**几乎每一个** cc1plus/generator TU; 此前本
    /// 形态在 `is_local_var_decl_start` 处判假 → 落进表达式路径 → 整条语句降级
    /// `OpaqueStmt(" poly_uint16 mode_size[NUM_MACHINE_MODES];\n  (")`, 是 25/34
    /// generator TU 的首错。
    ExternDecl(Box<CppStmt>),
    /// 同一条声明里的**多个** init-declarator: `int i = 0, j = 1;` /
    /// `int *p, q;` / `for (int i = 0, j = n; ...)`。
    ///
    /// 单个 declarator 的声明仍用 [`Self::LocalVar`] / [`Self::StaticLocal`] 表示,
    /// 本变体只承载 2 个以上的情形。
    ///
    /// 为什么必须是**一条**语句: C++ 语法里 `for` 的 init 只能是一个
    /// declaration-statement ([stmt.init]/[dcl.dcls]), 拆成 N 条 `LocalVar` 既生不出
    /// 合法的 `for (int i = 0, j = n; ...)`, 也丢掉了「这些变量共享同一组
    /// decl-specifier」这一事实。因此这里按 C++ 文法建模 (共享 [`DeclSpec`] +
    /// 各自带指针层级的 declarator 列表); 需要逐个变量处理的下游 pass 统一用
    /// [`Self::as_local_var_stmts`] 归约成单 declarator 语句。
    LocalVarList {
        spec: DeclSpec,
        declarators: Vec<InitDeclarator>,
    },
    /// `try { ... } catch (T& e) { ... }` (M8)
    Try {
        body: Box<CppBody>,
        catches: Vec<CatchClause>,
    },
    /// `throw expr;` (M8)
    Throw(Option<CppExpr>),
    /// `do stmt while (expr);`
    DoWhile {
        body: Box<CppBody>,
        cond: CppExpr,
    },
    /// `goto label;`
    Goto(String),
    /// `label: stmt` — 带标签的语句
    Labeled {
        label: String,
        stmt: Box<CppStmt>,
    },
    /// `break;` (M8)
    Break,
    /// `continue;` (M8)
    Continue,
    /// C++17 `[[fallthrough]];` / GCC `__attribute__((fallthrough));`
    /// 显式标记 switch case 有意贯穿.
    Fallthrough {
        span: Span,
    },
    /// `switch (expr) { case val: stmts... default: stmts... }`
    Switch {
        expr: CppExpr,
        /// Each arm: None = default, Some(expr) = case expr
        arms: Vec<(Option<CppExpr>, CppBody)>,
        /// 每个 arm 的 case/default 标签 span, 与 `arms` 一一对应.
        /// 用于 `-Wimplicit-fallthrough` 把 W0501 定位到 case 标签 (对齐 C 端).
        label_spans: Vec<Span>,
    },
    /// `co_await expr;` (C++20 协程, M9 占位)
    CoAwait(CppExpr),
    /// `co_yield expr;` (C++20 协程, M9 占位)
    CoYield(CppExpr),
    /// `co_return expr;` (C++20 协程，M9 占位)
    CoReturn(Option<CppExpr>),
    /// C++17 结构化绑定 `auto [a, b, c] = expr;`
    StructuredBinding {
        names: Vec<String>,
        ty: MangleType,
        init: CppExpr,
        is_volatile: bool,
    },
    /// 空声明 `;` 已被调用方过滤
    Decl(CppDecl),
    /// 无法解析的语句，保留原始源文本。
    /// parse_body 容错恢复时，将跳过区域的原文保存于此，
    /// 避免函数体内后续语句因单条错误全部丢失。
    OpaqueStmt(String),
}

#[derive(Debug, Clone)]
pub enum CppExpr {
    IntLit(i64),
    /// M26.1: 浮点字面量, 保留源文本 (含 0x/指数/后缀) 供 lower 透传.
    FloatLit(String),
    StrLit(String),
    Ident(String),
    This,
    /// this->member
    ThisMember(String),
    /// 限定名访问: ns1::ns2::name
    QualifiedAccess(Vec<String>, String),
    /// 成员访问: obj.member
    Member(Box<CppExpr>, String),
    /// `obj->member` 指针访问
    PtrMember(Box<CppExpr>, String),
    /// M10+: 成员函数指针 `&Class::method` (简化: 形参 self, 传 this)
    MemberPtr {
        class: String,
        name: String,
    },
    /// M26: 带显式模板实参的模板名 `foo<int>` / `Box<T>` (作为 callee 出现)
    /// lower 阶段按实参实例化模板函数并调用.
    TemplateIdent {
        name: String,
        args: Vec<MangleType>,
    },
    /// M29: 模板实例静态成员/枚举常量访问 `Tpl<Args>::member`.
    /// 类内 enum 常量降级为全局名, 引用处按短名输出; 访问前需触发实例化.
    TplStaticAccess {
        name: String,
        args: Vec<MangleType>,
        member: String,
    },
    /// M10+: 大括号初始化列表 `{1, 2, 3}` (initializer_list)
    InitList(Vec<CppExpr>),
    /// M10+: 类型化的大括号初始化列表 `T{1, 2, 3}` (initializer_list<T>)
    TypedInitList {
        ty: MangleType,
        elems: Vec<CppExpr>,
    },
    /// M17.0: `obj.*ptr_to_member` 真解引用 (指针到数据成员)
    /// 成员指针以 size_t 偏移表示; lower 阶段查表得到 offsetof(struct T, f)
    MemberStar(Box<CppExpr>, String),
    /// M17.0: `obj->*ptr_to_member` 真解引用 (obj 是指针, member 是偏移)
    PtrMemberStar(Box<CppExpr>, String),
    Call(Box<CppExpr>, Vec<CppExpr>),
    /// M17.0: `new T[n]` 数组分配
    NewArr {
        ty: String,
        count: Box<CppExpr>,
    },
    New(String, Vec<CppExpr>),
    /// M17.0: `new (ptr) T(args)` placement new
    PlacementNew {
        ptr: Box<CppExpr>,
        ty: String,
        args: Vec<CppExpr>,
    },
    Delete(Box<CppExpr>),
    /// M17.0: `delete[] p` 数组释放
    DeleteArr(Box<CppExpr>),
    /// M17.0: `noexcept(expr)` 编译期 bool
    Noexcept(Box<CppExpr>),
    BinOp(BinOpKind, Box<CppExpr>, Box<CppExpr>),
    UnaryOp(UnaryOpKind, Box<CppExpr>),
    Ref(Box<CppExpr>),
    AddrOf(Box<CppExpr>),
    Cast(MangleType, Box<CppExpr>),
    /// `sizeof(T)` 或 `sizeof expr` (M8: 仅作常量返回)
    Sizeof(SizeofArg),
    /// `typeid(e)` (M8) -> M17.0 真 RTTI
    Typeid(Box<CppExpr>),
    /// M17.0: `typeid(T)` 静态类型 RTTI (无运行时, 取静态 typeinfo)
    TypeidType(MangleType),
    /// `dynamic_cast<T*>(e)` (M8)
    DynamicCast {
        ty: MangleType,
        expr: Box<CppExpr>,
    },
    /// M18: C++23 多维下标 `obj[i, j, k]` -> `MultiIndex(obj, [i, j, k])`
    /// lower 阶段改写为 C 函数调用 `__dcc_multi_index_<n>(obj, ...)`
    MultiIndex(Box<CppExpr>, Vec<CppExpr>),
    /// `static_cast<T>(e)` (M8)
    StaticCast {
        ty: MangleType,
        expr: Box<CppExpr>,
    },
    /// `const_cast<T>(e)` (M8)
    ConstCast {
        ty: MangleType,
        expr: Box<CppExpr>,
    },
    /// `reinterpret_cast<T>(e)` (M8)
    ReinterpretCast {
        ty: MangleType,
        expr: Box<CppExpr>,
    },
    /// Lambda 表达式 (M8: 降级为闭包类型)
    Lambda(LambdaExpr),
    /// 运算符调用 (M8: 解析时合成, lower 时按运算符分派)
    OpCall {
        op: crate::cpp::mangle::Operator,
        /// 显式形参 (含左操作数); 一元/转型时只 1 个
        args: Vec<CppExpr>,
    },
    /// 三元 `cond ? a : b` (M8: 解析器支持, 留作降级)
    Ternary {
        cond: Box<CppExpr>,
        then: Box<CppExpr>,
        els: Box<CppExpr>,
    },
    /// 逗号 `(a, b)` (M8: 表达式级)
    Comma(Vec<CppExpr>),
    /// 字符串字面量拼接: `"a" "b"` -> "ab"
    StrConcat(Vec<String>),
    /// G12: 参数包展开 `args...` —— 出现在实参列表 / 初始化列表 / 基类实参
    /// 等**列表**语境, 由模板单态化 (`template::substitute_*`) 按推导出的包
    /// 大小摊平成 N 个元素. 孤立于列表之外 (如 `args... + 1`) 是非法 C++,
    /// 摊平阶段会硬报错, 不静默丢代码.
    PackExpansion(Box<CppExpr>),
    /// B3: `__builtin_va_arg(ap, T)` —— 第二个实参在语法上是**类型**。
    ///
    /// 为什么单列变体而不是留在 `Call(Vec<CppExpr>)` 里: 实参位置的 `int`
    /// 走 `parse_expr` 会在 `parse_primary` 直接 `Err`, 冒泡到 `parse_body`
    /// 的容错分支后**整条语句**降级成 `OpaqueStmt`, 于是任何包含
    /// `<stdarg.h>` 变参函数体的 TU 都编不出来 (libcpp 的硬门)。
    /// C 前端 `parse_postfix_suffix` 对同名内建做了同样的特判。
    VaArg {
        ap: Box<CppExpr>,
        ty: MangleType,
    },
    /// `__builtin_offsetof(type, member)` / `offsetof(type, member)` —— 第一个实参
    /// 在语法上是**类型**（与 `sizeof(T)` / `VaArg` 同理）。单列变体的理由与
    /// `VaArg` 一致: 实参位置的 `struct block` 走 `parse_expr` 会在 `parse_primary`
    /// 直接 `Err`，冒泡到语句容错后整条语句降级成 `OpaqueStmt`。`member` 仅存
    /// 字段名文本（libcpp 全为单层字段），偏移由 sema/lower 从类型 + 名字查。
    Offsetof {
        ty: MangleType,
        member: String,
    },
}

#[derive(Debug, Clone)]
pub enum SizeofArg {
    Type(MangleType),
    Expr(Box<CppExpr>),
    /// G12: `sizeof...(Pack)` —— 包中元素个数, 单态化时替成字面量.
    Pack(String),
}

impl CppExpr {
    /// G12: 借出所有**直接子表达式**, 供重写式遍历使用.
    ///
    /// 穷尽 match (无 `_` 兼底): 新增变体时编译失败会强制这里同步更新,
    /// 否则模板体里的依赖名字 / 包展开会被遍历静默漏过 —— 与禁止
    /// Opaque 静默降级同一理由.
    pub fn sub_exprs_mut(&mut self) -> Vec<&mut CppExpr> {
        match self {
            CppExpr::IntLit(_)
            | CppExpr::FloatLit(_)
            | CppExpr::StrLit(_)
            | CppExpr::Ident(_)
            | CppExpr::This
            | CppExpr::ThisMember(_)
            | CppExpr::QualifiedAccess(_, _)
            | CppExpr::MemberPtr { .. }
            | CppExpr::TemplateIdent { .. }
            | CppExpr::TplStaticAccess { .. }
            | CppExpr::StrConcat(_)
            | CppExpr::TypeidType(_)
            | CppExpr::Offsetof { .. }
            | CppExpr::Lambda(_) => Vec::new(),
            CppExpr::Member(o, _)
            | CppExpr::PtrMember(o, _)
            | CppExpr::MemberStar(o, _)
            | CppExpr::PtrMemberStar(o, _)
            | CppExpr::Delete(o)
            | CppExpr::DeleteArr(o)
            | CppExpr::Noexcept(o)
            | CppExpr::Ref(o)
            | CppExpr::AddrOf(o) => vec![o],
            CppExpr::NewArr { count, .. } => vec![count],
            CppExpr::BinOp(_, a, b) => vec![a, b],
            CppExpr::UnaryOp(_, a) => vec![a],
            CppExpr::Cast(_, a)
            | CppExpr::StaticCast { expr: a, .. }
            | CppExpr::ConstCast { expr: a, .. }
            | CppExpr::ReinterpretCast { expr: a, .. }
            | CppExpr::DynamicCast { expr: a, .. } => vec![a],
            CppExpr::Sizeof(arg) => match arg {
                SizeofArg::Expr(x) => vec![x],
                SizeofArg::Type(_) | SizeofArg::Pack(_) => Vec::new(),
            },
            CppExpr::VaArg { ap, .. } => vec![ap],
            CppExpr::Typeid(a) => vec![a],
            CppExpr::InitList(v) | CppExpr::Comma(v) => v.iter_mut().collect(),
            CppExpr::TypedInitList { elems, .. } => elems.iter_mut().collect(),
            CppExpr::OpCall { args, .. } => args.iter_mut().collect(),
            CppExpr::MultiIndex(o, idx) => {
                let mut v = vec![&mut **o];
                v.extend(idx.iter_mut());
                v
            },
            CppExpr::Call(f, as_) => {
                let mut v = vec![&mut **f];
                v.extend(as_.iter_mut());
                v
            },
            CppExpr::New(_, as_) => as_.iter_mut().collect(),
            CppExpr::PlacementNew { ptr, args, .. } => {
                let mut v = vec![&mut **ptr];
                v.extend(args.iter_mut());
                v
            },
            CppExpr::Ternary { cond, then, els } => vec![cond, then, els],
            CppExpr::PackExpansion(o) => vec![o],
        }
    }

    /// G12: 借出所有**允许参数包展开的列表语境** (实参列表 / 初始化列表 /
    /// 函数式转换实参). `T{a, args...}` / `f(a, args...)` 里的 `args...` 就
    /// 在这类位置被摊平成 N 个元素.
    pub fn pack_list_mut(&mut self) -> Vec<&mut Vec<CppExpr>> {
        match self {
            CppExpr::Call(_, as_) | CppExpr::New(_, as_) => vec![as_],
            CppExpr::InitList(v)
            | CppExpr::Comma(v)
            | CppExpr::MultiIndex(_, v)
            | CppExpr::OpCall { args: v, .. } => vec![v],
            CppExpr::TypedInitList { elems, .. } => vec![elems],
            CppExpr::PlacementNew { args, .. } => vec![args],
            _ => Vec::new(),
        }
    }
}

impl CppStmt {
    /// 归约关系: 把多 declarator 的一条声明 ([`Self::LocalVarList`]) 展开成语义
    /// 等价的单 declarator 语句序列 (每个元素都是 [`Self::LocalVar`] 或
    /// [`Self::StaticLocal`], 按声明顺序)。
    ///
    /// 下游那些「按变量逐个处理」的位置 (名字登记 / 类型采集 / 模板类型替换 /
    /// 帧变量提升 …) 统一用本函数拿到**每一个** declarator 的名字与类型, 而不是
    /// 只认第一个。非 `LocalVarList` 语句返回 `None`。
    pub fn as_local_var_stmts(&self) -> Option<Vec<CppStmt>> {
        match self {
            CppStmt::LocalVarList { spec, declarators } => Some(
                declarators
                    .iter()
                    .map(|d| d.to_stmt(spec))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        }
    }

    /// G12: 同 [`CppExpr::sub_exprs_mut`], 语句版.
    pub fn sub_exprs_mut(&mut self) -> Vec<&mut CppExpr> {
        match self {
            CppStmt::Expr(e)
            | CppStmt::Return(Some(e))
            | CppStmt::CoAwait(e)
            | CppStmt::CoYield(e)
            | CppStmt::Throw(Some(e)) => vec![e],
            CppStmt::Return(None) | CppStmt::Throw(None) | CppStmt::Goto(_) => Vec::new(),
            CppStmt::If { cond, .. } | CppStmt::IfConstexpr { cond, .. } => vec![cond],
            CppStmt::While { cond, .. } | CppStmt::DoWhile { cond, .. } => vec![cond],
            CppStmt::For { cond, .. } => cond.iter_mut().collect(),
            CppStmt::Break | CppStmt::Continue | CppStmt::Fallthrough { .. } => Vec::new(),
            CppStmt::Switch { expr, arms, .. } => {
                let mut v = vec![expr];
                for (_, body) in arms {
                    for s in &mut body.stmts {
                        v.extend(s.sub_exprs_mut());
                    }
                }
                v
            },
            CppStmt::CoReturn(e) => e.iter_mut().collect(),
            CppStmt::StructuredBinding { init, .. } => vec![init],
            CppStmt::LocalVar { init, .. } | CppStmt::StaticLocal { init, .. } => {
                init.iter_mut().collect()
            },
            CppStmt::LocalVarList { declarators, .. } => declarators
                .iter_mut()
                .flat_map(|d| d.init.iter_mut())
                .collect(),
            // D216: 负载是同一套声明符机器产的声明语句, 初始化式里的表达式
            // 必须照样被替换/展开 (包展开与模板类型替换都走这座真源)。
            CppStmt::ExternDecl(inner) => inner.sub_exprs_mut(),
            CppStmt::Try { .. } | CppStmt::Block(_) | CppStmt::Decl(_) => Vec::new(),
            // D203: range-for 的表达式只有 range-expression (for-range-declaration 在
            // parser 里恒无初始化式, 初值 `*__begin` 是 sema 展开时才造的), 循环体
            // 里的表达式由 [`Self::sub_bodies_mut`] 驱动的嵌套遍历负责。
            CppStmt::RangeFor { range_expr, .. } => vec![range_expr],
            CppStmt::ThisMember(_, inner) => inner.sub_exprs_mut(),
            CppStmt::Labeled { stmt, .. } => stmt.sub_exprs_mut(),
            CppStmt::OpaqueStmt(_) => Vec::new(),
        }
    }

    /// G12: 同 [`CppExpr::pack_list_mut`], 语句版 (语句本身不含列表, 递归到
    /// 子表达式里的列表由 [`Self::sub_exprs_mut`] 驱动).
    pub fn pack_list_mut(&mut self) -> Vec<&mut Vec<CppExpr>> {
        Vec::new()
    }

    /// G12: 借出所有**嵌套语句体** (含 try/catch 的处理器体).
    pub fn sub_bodies_mut(&mut self) -> Vec<&mut CppBody> {
        match self {
            CppStmt::If { then, els, .. } | CppStmt::IfConstexpr { then, els, .. } => {
                let mut v = vec![&mut **then];
                v.extend(els.iter_mut().map(|b| &mut **b));
                v
            },
            CppStmt::While { body, .. } | CppStmt::For { body, .. } => vec![body],
            // D203: range-for 的循环体必须参与模板体替换 (体内名字/包展开), 与经典
            // for 同一位置; for-range-declaration 与 range-expression 分别由
            // [`Self::sub_stmts_mut`] / [`Self::sub_exprs_mut`] 负责。
            CppStmt::RangeFor { body, .. } => vec![body],
            CppStmt::Block(body) => vec![body],
            CppStmt::DoWhile { body, .. } => vec![body],
            CppStmt::Try { body, catches } => {
                let mut v = vec![&mut **body];
                v.extend(catches.iter_mut().map(|c| &mut c.body));
                v
            },
            CppStmt::Switch { arms, .. } => arms.iter_mut().map(|(_, b)| b).collect(),
            CppStmt::ThisMember(_, inner) => inner.sub_bodies_mut(),
            CppStmt::Labeled { stmt, .. } => stmt.sub_bodies_mut(),
            _ => Vec::new(),
        }
    }

    /// G12: 借出子**语句** (`for` 的 init/step, 标签语句).
    pub fn sub_stmts_mut(&mut self) -> Vec<&mut CppStmt> {
        match self {
            CppStmt::For { init, step, .. } => {
                let mut v: Vec<&mut CppStmt> = Vec::new();
                if let Some(i) = init {
                    v.push(i);
                }
                if let Some(s) = step {
                    v.push(s);
                }
                v
            },
            CppStmt::Labeled { stmt, .. } => vec![stmt],
            CppStmt::ThisMember(_, inner) => vec![inner],
            // D203: for-range-declaration 是子语句 (体内 typedef 名/依赖类型要参与替换),
            // 与 `for` 的 init 同一待遇。
            CppStmt::RangeFor { decl, .. } => vec![decl],
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOpKind {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    EqEq,
    Lt,
    Assign,
    Shl,
    Shr,
    Gt,
    Le,
    Ge,
    Ne,
    And,
    Or,
    Xor,
    LAnd,
    LOr,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    ShlAssign,
    ShrAssign,
    AndAssign,
    OrAssign,
    XorAssign,
    /// 索引下标 `a[b]` (M8: 解析为 BinOp)
    Index,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOpKind {
    Neg,
    Not,
    Plus,
    LNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    Deref,
}

/// M17.0: skip_specifiers 返回三态 (override / final / noexcept)
/// `= 0` / `= delete` / `= default` 三种函数尾缀同样由 `skip_specifiers` 这个
/// **单一真源**消化并回传 (M30.6): 它们都意味着"无函数体的声明", ctor/dtor /
/// 成员函数 / 自由函数四条路径共用同一份判定, 不再各自实现。
#[derive(Debug, Clone, Copy, Default)]
pub struct SpecKinds {
    pub is_override: bool,
    pub is_final: bool,
    pub is_noexcept: bool,
    /// `= delete`: 显式删除的特殊成员函数
    pub is_deleted: bool,
    /// `= default`: 要求编译器合成默认实现
    pub is_defaulted: bool,
    /// `= 0`: 纯虚函数
    pub is_pure_virtual: bool,
}

/// M53: 别名模板表项: (形参名表, 形参默认值表, 目标类型).
/// 抽出类型别名是为了避免在字段上写嵌套过深的泛型
/// (`HashMap<String, (Vec<String>, Vec<Option<MangleType>>, MangleType)>`).
type AliasTemplate = (Vec<String>, Vec<Option<MangleType>>, MangleType);

/// C++ 解析器
pub struct CppParser<'a> {
    pub lex: CppLexer<'a>,
    pub peek: Option<CppTok>,
    pub file: Arc<str>,
    pub diags: Vec<Diagnostic>,
    /// -Wimplicit-fallthrough: switch case 隐式贯穿警告
    pub warn_implicit_fallthrough: bool,
    /// 解析期间记下的 lambda (M8: lower 时分配闭包类型名)
    pub lambdas: Vec<LambdaExpr>,
    /// 嵌套模板 `>>` 拆出的待闭合 `>` 计数 (M18.x, 见 parse_mangle_type_depth)
    deferred_gt: u32,
    /// M53: 正在解析**非类型模板实参里的常量表达式** ([temp.arg.nontype]) 的深度.
    /// > 0 时 `>` / `>>` 是模板实参列表的收尾而不是二元运算符: 否则
    /// > `parse_expr` 会把 `S<(2 + 5)> s;` 吃成 `(2 + 5) > s` 、把
    /// > `buffer<sizeof(int) * 2>` 的闭合 `>` 吞掉.
    nttp_angle_stop: u32,
    /// D16: 当前正在解析的模板的**非类型形参名** (含外层嵌套模板累计)。
    /// 只有在某个模板体内时非空, 用于把 `T items[N];` 里属于形参的依赖边界
    /// 编成 `ArrayDim::Sym`; 非模板上下文 (如同名类 static const 作边界) 保持旧的降级行为。
    cur_nttp_names: Vec<String>,
    /// D111: `parse_param_list` 每次返回时, 记录**本次**所解析形参表中各形参的
    /// 默认实参表达式 (`= expr`, `Some`= 已解析 / `None`= 无默认或解析失败)。
    /// 递归调用以「外层返回时最后写入」为准, 故外层调用方紧随其
    /// `parse_param_list()` 之后读取即得该层的默认表达式 (body 里嵌套的形参表
    /// 解析只更新本字段、不影响调用方先前捕获的 `decl_fn_param_defaults`)。
    param_default_exprs: Vec<Option<CppExpr>>,
    /// D111: 自由函数**声明符**形参表的默认表达式快照, 由 `parse_free_fn` 在解析完声明符
    /// 形参表 (body 之前) 捕获, 供 `parse_template_decl` 读入 `TemplateArgs.fn_param_defaults`,
    /// 最终供 `deduce_args` 判定「少给实参是否合法」+ native 调用点补齐。
    decl_fn_param_defaults: Vec<Option<CppExpr>>,
    /// M29: 模板实例 typedef 别名 `typedef Tpl<Args> Alias;`
    /// (Alias -> 模板名 + 实参). 表达式 `Alias::member` 展开为
    /// TplStaticAccess, 以触发实例化并引用带前缀的常量.
    pub typedef_alias: std::collections::HashMap<String, (String, Vec<MangleType>)>,
    /// M53: 别名模板 `template <params> using Name = Type;` ([temp.alias]).
    /// Name → (形参名表, 形参默认值, 目标类型). `<type_traits>` 里的
    /// `enable_if_t` / `conditional_t` / `remove_reference_t` 等 `*_t` 全由它展开.
    /// 展开在**类型解析点**完成 (见 [`CppParser::expand_alias_type`]), 下游
    /// (实例化工作表 / sema / 布局) 只看到真实类模板与其成员类型,
    /// 不需要知道别名存在过 —— 与手写 `typename enable_if<B,T>::type` 同形.
    alias_templates: std::collections::HashMap<String, AliasTemplate>,
    /// M30.4: 匿名聚合体计数器, 为每个匿名 union/struct 生成唯一名
    /// (`__anon_aggr_1`, `__anon_aggr_2`, ...) 避免同名导致构造函数/
    /// typeinfo/typedef 符号重复.
    anon_counter: u32,
    /// D43: 语句作用域「内联聚合/枚举定义 + 尾随实例声明符」里**定义本身**的
    /// 落脚点 (`enum {NOT_FLOAT = 0, AFTER_POINT, AFTER_EXPON} float_flag;`,
    /// libcpp `expr.cc:570`)。sema 只在顶层登记 Class/Enum, 而这种定义在语法上
    /// 属于一条语句, 于是解析点先把它存进本缓冲, 由 [`Self::parse_top_level`]
    /// 收尾时**前置**进声明列表 —— 与 D32 全局侧「先发类定义再接声明符」同一个
    /// 顺序要求: 类型身份必须先于引用它的变量被登记。
    ///
    /// 代价是**作用域被拉平到文件作用域** (C++ 里它是函数作用域类型)。因此
    /// 只有名字全新的定义才走这条路, 见 [`Self::parse_local_inline_aggr_def`]。
    stmt_hoisted_decls: Vec<CppDecl>,
    /// D43: 已经前置登记过的语句作用域类型名 (含匿名体自动分配的 `__anon_*`)。
    /// 同名第二次出现时不再登记, 让整条语句退回既有的 `OpaqueStmt` 干净拒绝:
    /// 定义被拉平后 owner/作用域信息已丢失, 按名取第一个会把硬错升级成「用了
    /// 另一个同名类型的值」的静默错值 —— 与 D31 `resolve_enum_symbol` 的唯一
    /// 候选守卫同一纪律。
    stmt_hoisted_names: std::collections::HashSet<String>,
    /// 原始源文本引用, 用于容错恢复时提取被跳过区域的原文.
    /// 与 lex.src 相同, 但 parser 级别直接访问更方便.
    src: &'a [u8],
    /// M31: 已知类型名集合 (class/struct/union/enum tag、typedef/using 别名、
    /// 模板类型参数、namespace 名). `typeid(T)` / `sizeof(T)` 括号内是 type-id
    /// 还是 expression 的消歧必须有这个信息: 语法上 `typeid(a)` 与 `typeid(T)`
    /// 无法区分, 只有"该标识符是否是一个已声明类型的名字"能决定
    /// ([expr.typeid] / [basic.type.ident] 的 type-id 优先规则).
    type_names: std::collections::HashSet<String>,
    /// `type_names` 是否已从源文本扫描填充 (惰性: 不含 typeid/sizeof 的 TU
    /// 不为该信息多跑一遍词法分析).
    type_names_seeded: bool,
    /// D97: 当前解析中的函数体内**已进入作用域的值名** (形参 + 已声明局部),
    /// 按由外到内分层。[basic.scope.hiding]/3: 变量与类型同名时, 从声明点起
    /// 该标识符普通查名得到的是值名而不是类型名; libcpp `macro.cc` 的
    /// `extern "C" { struct op; }` 前置声明注入类型名 `op`, 而
    /// `builtin_has_include (cpp_reader *pfile, cpp_hashnode *op, …)` 的形参遮蔽它,
    /// `(op)->ident` 因此是括号表达式而非转换到类型 `op`。`type_names` 是全 TU
    /// 扁平集 (无作用域), 若不做这层遮蔽, `is_known_type_name` 会把被形参
    /// 遮蔽的类型名继续报成类型, cast 消歧走错分支 → 整条语句降级 OpaqueStmt。
    value_name_scopes: Vec<std::collections::HashSet<String>>,
    /// D97: 函数定义站点在调用 `parse_body` 前留下自己的形参名, 由体入口
    /// 收割成遮蔽层 (赋值紧接 `parse_body` 调用, 无体声明路径不写,
    /// 故不会泄漏到后续无关的体)。
    pending_body_value_names: Vec<String>,
    /// 编译期整型常量表: 枚举量与 `const/constexpr T X = <字面量>;`.
    /// `MangleType::Array(ty, n)` 在 parser 就要拿到定长 `n: usize`, 而局部
    /// 数组声明 `int t[ANON_X];` / `int t[2 + 3];` 的维度不是字面量; 之前只
    /// 认 `CppExpr::IntLit`, 失败后整条声明降级为 OpaqueStmt (字段/语句丢失).
    /// 值冲突时存 `None` (歧义), 宁可折叠失败也不给错的长度.
    int_consts: Vec<(String, Option<i128>)>,
    /// M54: **constexpr 自由函数**表 (名字 → 可解释执行的函数体).
    ///
    /// 常量表达式里出现函数调用 (`char buf[square(12)];`) 时,
    /// [`CppParser::fold_int_const_expr`] 查这张表把调用折成字面量 ——
    /// 折叠发生在**解析点**, 因此下游 (sema / native / legacy Lower) 看到的
    /// 已经是整型字面量, 不需要各自复刻一张表.
    ///
    /// 只在函数体**完整转换成功**时才登记 ([`Self::to_constexpr_body_stmts`]
    /// 返回 `None` 就不登记): 宁可不折叠, 也绝不给出错的常量值.
    constexpr_fns: std::collections::HashMap<String, ConstexprFunction>,
    /// M54: **重载歧义**的 constexpr 函数名. 表只以名字为键, 而同一名字的两个
    /// 重载 (`constexpr int f(int)` / `constexpr int f(int, int)`) 无法共处一格;
    /// 一旦冲突就把名字放进本集合并从 [`Self::constexpr_fns`] 删掉,
    /// 之后该名的调用永不折叠 (而不是拿错签名去算)。
    constexpr_fn_ambiguous: std::collections::HashSet<String>,
    /// M54: 当前声明的 decl-specifier-seq 里**已剥掉但仍有语义**的说明符.
    /// `parse_decl_list` 过去把 `constexpr`/`consteval`/`constinit` 当成纯语法
    /// 噪声丢掉 ("剥离即遗忘"), 于是同一关键字承载的两条语义 —— 对象的
    /// 常量性 (可登记进 [`Self::int_consts`]) 与函数的可编译期求值性 (可登记进
    /// [`Self::constexpr_fns`]) —— 全部丢失. 现在由本字段把信息带到终端解析函数
    /// ( [`CppParser::parse_global_var_decl`] / [`CppParser::parse_free_fn`]),
    /// 由它们 `take()` 消费; 每条**新**声明入口处清零, 保证不会漏到下一条.
    pending_decl_spec: PendingDeclSpec,
    /// M54: 全局 / 命名空间作用域对象的**声明类型**表 (声明名 → 完整类型).
    ///
    /// `sizeof(全局数组)` 需要表达式类型信息, 而 [cpp_const_eval] 的公共求值器
    /// 只做 `sizeof(类型)` ([expr.sizeof] 的两种形式里 `sizeof(e)` 必须知道
    /// `e` 的类型)。本表让 [`Self::fold_int_const_expr`] 在解析点就能折出
    /// `sizeof(g)` / `sizeof(g[0])` / `sizeof(*g)`, 于是
    /// `static_assert(sizeof(g) == 40)` 是**真检查**而不是“求不出就放行”。
    /// 只登记声明名 (不带命名空间前缀): 同名多条声明类型不一致时按
    /// “歧义”从表里删掉 —— 宁可折不出, 也绝不拿别人的类型算尺寸。
    global_obj_tys: std::collections::HashMap<String, MangleType>,
    /// M54: 函数体嵌套深度 (>0 表示正在解析某个函数/lambda 体内的一条语句).
    /// 局部声明会**遮蔽**全局对象 (`void f(){ int g[3]; char b[sizeof(g)]; }`
    /// 里的 `g` 不是全局 `g`), 而本解析器没有作用域链, 故函数体内一律
    /// **不**使用 [`Self::global_obj_tys`] 折 sizeof 表达式形式。
    fn_body_depth: u32,
    /// D44: GCC 语句表达式 `({...})` 在解析点被拆成「块语句 + 末值表达式」,
    /// 块语句挂在这里等待由外层 [`Self::parse_body`] 排到使用它的那条语句之前
    /// (见 [`Self::parse_stmt_expr`])。非空 ⟺ 本 TU 至少出现过一次 `({...})`,
    /// 因此不存在语句表达式的程序里这里永远是空的。
    stmt_prelude: Vec<CppStmt>,
    /// D44: 语句表达式块内局部名的改名作用域栈。
    /// 每个 `({...})` 压一层; 块内声明的局部拿到带序号的唯一名,
    /// 块内引用点同步改名 —— 因为多个块的语句最终会拼进**同一个**外层作用域
    /// (`obstack_finish` 与 `obstack_room` 都声明 `__o1`)。
    /// 栈空时改名函数原样返回名字, 普通代码路径逐字不变。
    block_local_scopes: Vec<Vec<(String, String)>>,
    /// D44: [`Self::block_local_scopes`] 里唯一化名字的发号器。
    block_local_serial: u32,
    /// D203: **正在解析 for-range-declaration** 的深度 (>0 即处于
    /// `for ( 声明 : range )` 的声明段内)。
    ///
    /// 只为一条例外规则服务: 该位置上 `auto &&x` 的 `&&` 是**声明符层**
    /// (引用坍缩 [dcl.type.fc]/9 让它与 `auto &x` 得到同一个类型, 因为
    /// for-range-declaration 的初始化式恒为 glvalue `*__begin`)。
    /// 把 `&&` 全局当声明符层太危险 —— [`Self::is_type_specifier`] 对**任何**
    /// 非保留字 Ident 都放行, 于是 `flag && other;` 这类表达式语句会被读成
    /// 「类型 `flag` 的引用变量 `other`」。用本字段把例外关在语法位置上。
    for_range_decl_depth: u32,
}

/// M54: 一条声明里被提前剥掉、需交给终端解析函数消费的 decl-specifier.
#[derive(Debug, Clone, Copy, Default)]
pub struct PendingDeclSpec {
    /// `constexpr` / `consteval` / `constinit`
    pub constexpr: Option<ConstexprSpec>,
    /// `static` (内部链接) —— 只在 `constexpr` 已被剥掉的穿插情形下记录,
    /// 其余情形仍由终端自己的说明符循环处理 (不改变既有行为).
    pub is_static: bool,
    /// `const` —— 同上.
    pub is_const: bool,
}

/// M54: 一条全局变量声明的存储期 / cv / 常量性说明符集合.
///
/// 旧签名用四个位旗参数 (`is_static`, `is_volatile`, ...) 传递, 新增“常量性”
/// 需再加两个平行参数且很容易在某个调用点漏一个 —— 改为一个构造器参数。
#[derive(Debug, Clone, Copy, Default)]
pub struct GlobalVarQuals {
    /// `static` —— 内部链接.
    pub is_static: bool,
    /// `volatile` 限定.
    pub is_volatile: bool,
    /// `const` 限定.
    pub is_const: bool,
    /// `constexpr` / `consteval` / `constinit`.
    pub constexpr: Option<ConstexprSpec>,
}

/// declarator 名后 `[...]` 后缀的解析结果 ([`CppParser::parse_array_declarator_suffix`]).
#[derive(Debug, Clone, Default)]
pub struct ArraySuffix {
    /// 已折出的维度, **源顺序** (`a[2][3]` -> `[2, 3]`).
    pub dims: Vec<ArrayDim>,
    /// 最外层边界被省略 (`int a[][3] = ...` / `char s[] = "..."`), 需由
    /// 初始化式长度推出 ([dcl.array]/[dcl.init]).
    pub deduce_outer: bool,
    /// 存在**无法建模**的维度: 调用方保持旧的降级行为 (不套数组层)。
    /// [dcl.array]/5 之后这一位只代表「省略边界 `[]` 出现在非最外层」这一种
    /// 语法形态 —— 折不动的**显式**边界不再走这里 (旧行为是丢掉整个维度, 于是
    /// `int h[S::K];` 静默编成 4 字节对象), 而是编成 `ArrayDim::Deferred` 把边界
    /// 表达式交给 sema 求值或如实报错。
    pub unmodeled: bool,
}

/// M54: C++20 的三个"常量"说明符, 剥离语法时需要留住语义.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstexprSpec {
    /// `constexpr` —— 函数: 可编译期求值; 对象: 隐含 `const`.
    Constexpr,
    /// `consteval` —— 立即函数, 只能编译期求值 (同样可折叠).
    Consteval,
    /// `constinit` —— 只要求**静态初始化**, 对象本身可写 (不隐含 `const`).
    Constinit,
}

impl ConstexprSpec {
    /// 该说明符是否让被声明的**对象**成为常量 (可进整型常量池).
    /// `constinit` 不算: 它只约束初始化时机, 变量仍可被改写.
    fn implies_const_object(self) -> bool {
        matches!(self, Self::Constexpr | Self::Consteval)
    }
}

/// M52: 从 [`CppParser::parse_qualified_name`] 的结果里去掉表示**全局作用域**
/// 的空首段, 并剥掉末段 (它才是被访问的名字), 得到 `QualifiedAccess` 的 path.
///
/// `parse_qualified_name` 用 `parts[0] == ""` 标记 `::` 前缀 (名字/类型文本路径
/// 需要保留该信息), 但 `CppExpr::QualifiedAccess(path, name)` 的 path 存空段会让
/// sema 逐段查找时在第一段就报 `'` not found in qualified name` —— 典型入口是
/// `<cstdio>` 里 `namespace std { inline int printf(...) { return ::printf(...); } }`.
/// path 为空 = 全局作用域, 正是 sema 的语义.
fn qualified_path_without_global_marker(parts: &[String]) -> Vec<String> {
    if parts.is_empty() {
        return Vec::new();
    }
    let head = if parts[0].is_empty() { 1 } else { 0 };
    parts[head..parts.len() - 1].to_vec()
}

/// D213: 该 token 之后紧跟的 `template` 是否只能是**消歧关键字**。
///
/// [basic.qual.name]/3 与 [temp.names]/4 给出该关键字的全部三个宿主: 嵌套名说明符
/// `::` 之后, 以及依赖成员访问的 `.` / `->` 之后 ([member.access]/4 的
/// `x.template f<int>()` / `p->template f<int>()`)。
/// `TokKind::Dot` 只可能是成员访问: 词法器把 `...` 产成独立的 `Ellipsis`、
/// `.*` / `->*` 并入 `Star`, 浮点字面量里的 `.` 属于数字 token 内部, 均不在此列。
fn tok_opens_nested_name(t: &CppTok) -> bool {
    match t {
        CppTok::ColonColon(_) => true,
        CppTok::C(Tok {
            kind: TokKind::Dot | TokKind::Arrow,
            ..
        }) => true,
        _ => false,
    }
}

/// D213: [`CppParser::tok_from`] —— 解析器取 token 入口所在的 impl 块。
impl<'a> CppParser<'a> {
    /// D213: 解析器**唯一**的取 token 入口 (主流 + 全部前瞻克隆都走它)。
    ///
    /// 职责之一: 摘掉 [basic.qual.name]/3 的 `template` **消歧关键字**。该关键字不携带
    /// 任何语义 —— dcc 的限定名 IR (`MangleType::TplSegment { name, args }`) 本来就按
    /// 「段名 + 实参表」建模, 消歧关键字在其中没有对应物; 站内唯一的消费者
    /// [`Self::parse_tpl_member_tail_after_cc`] (19167) 正是这样处理它的, 原注释
    /// 「消歧关键字, 不改变解析结果」。
    ///
    /// 为什么在**取 token 边界**归一, 而不是逐点补臂: 同一条 [basic.qual.name] 文法
    /// 散落在几十个站点 ( `self.bump(); // ::` + `expect_ident()` 就有 17286/17314 两处,
    /// 外加 `qualified_chain_ends_with` / `parse_qualified_name` / 各前瞻分类器), 只有
    /// 一部分有 `CppKw::Template` 臂。逐点补会把「主 token 流」和「前瞻分类器」推向
    /// 不同的 token 序列 —— 它们今天是彼此独立的 lexer 克隆, 正是 D196/D209 事后不得不
    /// 回头修的口径分裂。实测后果: GCC `gcc/poly-int.h:466-472` 的
    /// `poly_coeff_traits<C>::template init_cast<Cs>::type` 在构造器 mem-init 里
    /// `expected identifier, got 'Kw(Template)'` → **整条** out-of-class 构造器定义降级成
    /// Opaque, 负载被报成外层模板头 `<unsigned int N, typename C>`, 一条消息吃掉 generator
    /// 25/26 与 gcc/c、gcc/cp 全部首错 (A/B 实测: 把 v17.cpp 里的 `template` 一词删掉
    /// 得到 v18.cpp, 同一二进制立刻零恢复通过)。
    ///
    /// 安全性 (可机械检查, 与 D54 / M54 同一形状): `template` 是**保留关键字**, 不可能
    /// 是名字。它在 C++ 里只有三种出现: 模板头 `template<...>`、显式特化头 `template<>`、
    /// 以及本条消歧记号; 前两种所在的文法位置 (decl-specifier-seq 之前 / 之内) 永不吃
    /// `::` / `.` / `->` 作前驱, 故「上一 token 是作用域或成员访问运算符」是消歧记号的
    /// **充分**判据。唯一的合法过食是 `::template X` (全局作用域前缀后直接跟消歧关键字),
    /// 它本身不是合法 C++, 摘与不摘都不会把合法程序解析成错值。
    ///
    /// 状态: 判据从 `prev` (本次取 token 之前的 `self.peek`) **就地导出**, 解析器结构体
    /// 里没有游标状态位。11 处回溯点 (`self.lex = saved_lex; self.peek = saved_peek;`)
    /// 都成对还原 lex 与 peek, 因此该导出方式对回溯天然一致 —— 若把状态塞进 lexer 或
    /// parser 字段, 每一处回溯都得跟着还原, 反而会新增一类漏还原的错。
    fn tok_from(lex: &mut CppLexer<'_>, prev: Option<&CppTok>) -> Option<CppTok> {
        let mut t = lex.next_tok()?;
        if matches!(t, CppTok::Kw(CppKw::Template, _)) && prev.is_some_and(|p| tok_opens_nested_name(p))
        {
            // 消歧关键字被摘掉后继续取下一个; 不把 `template` 本身当作新的 `prev`
            // (摘一次即止, `A::template template B` 是非法输入, 无需二次吸收)。
            t = lex.next_tok()?;
        }
        Some(t)
    }
}

impl<'a> CppParser<'a> {
    pub fn new(src: &'a [u8], file: &str) -> Self {
        let mut lex = CppLexer::new(src, file);
        // D213: 首 token 没有前驱, 故 `prev = None` (流的起点不可能是消歧关键字之后)。
        let peek = Self::tok_from(&mut lex, None);
        let mut p = Self {
            lex,
            peek,
            file: Arc::from(file),
            diags: vec![],
            warn_implicit_fallthrough: true,
            lambdas: vec![],
            deferred_gt: 0,
            nttp_angle_stop: 0,
            cur_nttp_names: Vec::new(),
            param_default_exprs: Vec::new(),
            decl_fn_param_defaults: Vec::new(),
            typedef_alias: std::collections::HashMap::new(),
            alias_templates: std::collections::HashMap::new(),
            anon_counter: 0,
            stmt_hoisted_decls: Vec::new(),
            stmt_hoisted_names: std::collections::HashSet::new(),
            src,
            type_names: std::collections::HashSet::new(),
            type_names_seeded: false,
            value_name_scopes: Vec::new(),
            pending_body_value_names: Vec::new(),
            int_consts: vec![],
            constexpr_fns: std::collections::HashMap::new(),
            constexpr_fn_ambiguous: std::collections::HashSet::new(),
            pending_decl_spec: PendingDeclSpec::default(),
            global_obj_tys: std::collections::HashMap::new(),
            fn_body_depth: 0,
            stmt_prelude: Vec::new(),
            block_local_scopes: Vec::new(),
            block_local_serial: 0,
            for_range_decl_depth: 0,
        };
        // M54: 构造时直接取的首 token 不过 `bump`, 补一次同样的指数接回.
        p.absorb_truncated_exponent();
        p
    }

    /// M54: 取走 TU 级 constexpr 函数表 (driver 交给下游折叠用).
    pub fn into_constexpr_fns(self) -> std::collections::HashMap<String, ConstexprFunction> {
        self.constexpr_fns
    }

    /// M54: 借用 constexpr 函数表 (求值器只读, 解析过程中折叠用同一张表).
    pub fn constexpr_fns(&self) -> &std::collections::HashMap<String, ConstexprFunction> {
        &self.constexpr_fns
    }

    /// 登记一个整型常量名 (重名且值不同 -> 标为歧义, 不再参与折叠).
    fn record_int_const(&mut self, name: &str, v: i128) {
        if name.is_empty() {
            return;
        }
        match self.int_consts.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => {
                if slot.1 != Some(v) {
                    slot.1 = None;
                }
            },
            None => self.int_consts.push((name.to_string(), Some(v))),
        }
    }

    /// 查一个名字是否在编译期常量表里有确定的值.
    fn int_const_value(&self, name: &str) -> Option<i128> {
        self.int_consts
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| *v)
    }

    /// 把声明符里的数组维度折叠成编译期常量.
    ///
    /// 支持常量子集的积层: 整数字面量 / 常量表里的标识符 (枚举量、
    /// `const int`) / `Enum::V` 限定名 / 一元 `+ - !` / `+ - * / % << >> & | ^`
    /// / `&& ||` / 三元 `?:` / 整形 cast。不在表里的名字一律折叠失败 (保守, 不猜值).
    ///
    /// M54: 新增 **constexpr 函数调用**分支 —— `char buf[square(12)];` 的维度、
    /// `constexpr int sq12 = square(12);` 的初值都靠它折叠。实参先各自走一遍
    /// 本函数 (因此嵌套调用 `square(square(3))` 自内向外化简), 再交给
    /// [`eval_cpp_const_full_with_calls`] 的函数体解释器求值.
    fn fold_int_const_expr(&self, e: &CppExpr) -> Option<i128> {
        match e {
            CppExpr::IntLit(v) => Some(*v as i128),
            CppExpr::Call(_, _) => self.fold_constexpr_call(e),
            CppExpr::Sizeof(arg) => self.fold_sizeof(arg),
            CppExpr::Ident(n) => self.int_const_value(n),
            CppExpr::QualifiedAccess(parts, last) => {
                let mut full = parts.join("::");
                full.push_str("::");
                full.push_str(last);
                self.int_const_value(&full)
                    .or_else(|| self.int_const_value(last))
            },
            CppExpr::Cast(_, inner)
            | CppExpr::StaticCast { expr: inner, .. }
            | CppExpr::ConstCast { expr: inner, .. }
            | CppExpr::ReinterpretCast { expr: inner, .. } => self.fold_int_const_expr(inner),
            CppExpr::UnaryOp(op, x) => {
                let v = self.fold_int_const_expr(x)?;
                match op {
                    UnaryOpKind::Neg => Some(v.checked_neg()?),
                    UnaryOpKind::Plus => Some(v),
                    UnaryOpKind::LNot => Some((v == 0) as i128),
                    UnaryOpKind::Not => Some(!v),
                    _ => None,
                }
            },
            CppExpr::BinOp(op, l, r) => {
                let a = self.fold_int_const_expr(l)?;
                let b = self.fold_int_const_expr(r)?;
                match op {
                    BinOpKind::Add => a.checked_add(b),
                    BinOpKind::Sub => a.checked_sub(b),
                    BinOpKind::Mul => a.checked_mul(b),
                    BinOpKind::Div if b != 0 => a.checked_div(b),
                    BinOpKind::Mod if b != 0 => a.checked_rem(b),
                    BinOpKind::And => Some(a & b),
                    BinOpKind::Or => Some(a | b),
                    BinOpKind::Xor => Some(a ^ b),
                    BinOpKind::Shl if (0..128).contains(&b) => Some(a << b),
                    BinOpKind::Shr if (0..128).contains(&b) => Some(a >> b),
                    BinOpKind::Lt => Some((a < b) as i128),
                    BinOpKind::Gt => Some((a > b) as i128),
                    BinOpKind::Le => Some((a <= b) as i128),
                    BinOpKind::Ge => Some((a >= b) as i128),
                    BinOpKind::EqEq => Some((a == b) as i128),
                    BinOpKind::Ne => Some((a != b) as i128),
                    // 逻辑与/或: 两侧都是无副作用的常量表达式, 短路只影响
                    // 求值顺序不影响结果, 故可先折两侧再按整值真值化。
                    BinOpKind::LAnd => Some(((a != 0) && (b != 0)) as i128),
                    BinOpKind::LOr => Some(((a != 0) || (b != 0)) as i128),
                    _ => None,
                }
            },
            CppExpr::Ternary { cond, then, els } => {
                let c = self.fold_int_const_expr(cond)?;
                self.fold_int_const_expr(if c != 0 { then } else { els })
            },
            _ => None,
        }
    }

    /// M54: 折叠 `sizeof(...)` 两种形式 ([expr.sizeof]).
    ///
    /// 尺寸**唯一真源**是 [`crate::cpp::cpp_const_eval`] 的公共求值器 (它已支持
    /// `sizeof(类型)` 的标量/指针/数组层); 本解析器不再另立一张宽度表, 只负责
    /// 把 `sizeof(表达式)` 的表达式**类型**从 [`Self::global_obj_tys`] 里查出来,
    /// 再转交回去。查不到、类型不完整、或处在可能被局部声明遮蔽的函数体里 ——
    /// 一律返回 `None` (不折叠), 绝不拿别人的类型算尺寸。
    fn fold_sizeof(&self, arg: &SizeofArg) -> Option<i128> {
        match arg {
            SizeofArg::Type(ty) => Self::sizeof_of_type(ty),
            // D62: 字符串字面量的 `sizeof` **与作用域无关** —— 它的类型 (`char[N]`)
            // 完全由字面量自身决定, 不存在被函数体内局部声明遮蔽的问题, 故在函数体
            // 里同样可折。N = 解码字节数 + 1 (`\0`), 与
            // [`Self::deduce_array_bound_from_init`] 共用同一份字节算账 (libcpp
            // dtable 的 `sizeof #name - 1` 卡在此形态: `#name` 是窄字面量, 元素宽 1)。
            SizeofArg::Expr(e) if matches!(&**e, CppExpr::StrLit(_) | CppExpr::StrConcat(_)) => {
                Self::deduce_array_bound_from_init(e).map(|n| n as i128)
            },
            SizeofArg::Expr(e) if self.fn_body_depth == 0 => {
                Self::sizeof_of_type(&self.sizeof_global_obj_type(e)?)
            },
            _ => None,
        }
    }

    /// M54: 一个**完整类型**的 `sizeof`; 不完整 (数组边界未知) 或求值器不认的
    /// 类型返回 `None`.
    fn sizeof_of_type(ty: &MangleType) -> Option<i128> {
        if !Self::array_bounds_known(ty) {
            return None;
        }
        crate::cpp::cpp_const_eval::eval_cpp_const(
            &CppExpr::Sizeof(SizeofArg::Type(ty.clone())),
            &std::collections::HashMap::new(),
        )
    }

    /// M54: 类型是否完整 ([basic.types]): 数组层必须有已知边界
    /// (`0` 是 parser 对**不完整数组** `extern char e[];` 的编码,
    /// 它的 `sizeof` 在标准里是非法的, 折成 `0` 比折不出更糟).
    ///
    /// D192: 这条判定同时是**链接期**初值折叠 (`native.rs` 的
    /// `StaticInitLayout::size_of_mangle`) 的完整性闸门 —— 那里只有 `abi_map`
    /// 而没有 `Sema`, 但「未定边界数组没有 sizeof」与 `Sema` 无关, 故复用本
    /// 函数而不是再写一份, 两个语境的接受面不会漂移。
    pub(crate) fn array_bounds_known(ty: &MangleType) -> bool {
        match ty {
            MangleType::Array(inner, n) => *n != 0 && Self::array_bounds_known(inner),
            // 依赖边界 (`T items[N]` 的实例化前形态): 尺寸未定, sizeof 不合法。
            MangleType::ArrayDyn(..) => false,
            _ => true,
        }
    }

    /// M54: `sizeof(表达式)` 里表达式的类型 —— 只覆盖**全局/命名空间作用域对象**
    /// 可直接查表得到的形态: 名字、限定名、下标、解引用。其余 (`a.b`、函数调用
    /// 结果、依赖模板参数的表达式) 一律 `None`.
    fn sizeof_global_obj_type(&self, e: &CppExpr) -> Option<MangleType> {
        match e {
            CppExpr::Ident(n) => self.global_obj_tys.get(n).cloned(),
            // 表以**短名**为键: `ns::a` 与另一命名空间的 `b::a` 类型不同时会因
            // 歧义被整体删掉 (见 [`Self::record_global_obj_ty`]), 故此处取末段安全.
            CppExpr::QualifiedAccess(_, last) => self.global_obj_tys.get(last).cloned(),
            CppExpr::BinOp(BinOpKind::Index, base, _) => {
                Self::sizeof_element_type(self.sizeof_global_obj_type(base)?)
            },
            CppExpr::MultiIndex(base, idxs) => {
                let mut ty = self.sizeof_global_obj_type(base)?;
                for _ in 0..idxs.len() {
                    ty = Self::sizeof_element_type(ty)?;
                }
                Some(ty)
            },
            CppExpr::UnaryOp(UnaryOpKind::Deref, x) => {
                Self::sizeof_element_type(self.sizeof_global_obj_type(x)?)
            },
            _ => None,
        }
    }

    /// M54: 下标 / 解引用剥掉一层数组 (指针) 或指针间接层, 得到元素类型.
    fn sizeof_element_type(ty: MangleType) -> Option<MangleType> {
        match ty {
            MangleType::Array(inner, _) | MangleType::Pointer { to: inner, .. } => Some(*inner),
            MangleType::ArrayDyn(inner, _) => Some(*inner),
            _ => None,
        }
    }

    /// D16: 名字是否为当前外层模板链上声明的**非类型形参**。
    /// 只有命中的依赖边界才编成 `ArrayDim::Sym`; 其他同名标识符 (类 static const、
    /// 变量长度数组的下标等) 保持旧的丢弃/降级行为, 不会退化成无法解析的 `ArrayDyn` 而崩溃。
    fn is_active_nttp(&self, name: &str) -> bool {
        self.cur_nttp_names.iter().any(|p| p == name)
    }

    /// M54: 登记一个全局 / 命名空间作用域对象的声明类型.
    ///
    /// 同名多条声明的规则与整型常量池一致 —— **一致就保留, 冲突就删除**:
    /// 删除后该名字的 `sizeof(表达式)` 永不折叠, 宁可退回警告也不给错尺寸。
    /// 例外是补齐: `extern char e[];` (边界未知, 记 `0`) 后跟定义
    /// `char e[4] = "abc";` 时, 数组元素层相同 => 用完整类型覆盖不完整类型。
    fn record_global_obj_ty(&mut self, name: &str, ty: &MangleType) {
        if name.is_empty() {
            return;
        }
        let old = self.global_obj_tys.get(name).cloned();
        match old {
            None => {
                self.global_obj_tys.insert(name.to_string(), ty.clone());
            },
            Some(old) if &old == ty => {},
            Some(old) => {
                let completes = matches!(
                    (&old, ty),
                    (MangleType::Array(oi, 0), MangleType::Array(ni, n)) if *n != 0 && oi == ni
                );
                if completes {
                    self.global_obj_tys.insert(name.to_string(), ty.clone());
                } else {
                    self.global_obj_tys.remove(name);
                }
            },
        }
    }

    /// M54: 折叠一个 constexpr 函数调用 (含实参里嵌套的调用).
    ///
    /// 保守策略: 被调名不在 [`CppParser::constexpr_fns`] 表里、实参个数不匹配、
    /// 解释器报错或循环/递归超限 —— 一律返回 `None` (折叠失败), 绝不给值.
    fn fold_constexpr_call(&self, e: &CppExpr) -> Option<i128> {
        let (callee, args) = match e {
            CppExpr::Call(callee, args) => (callee, args),
            _ => return None,
        };
        // 只有表里有的名字才值得继续: 避免把普通运行时函数调用当成候选.
        let callee_name = match callee.as_ref() {
            CppExpr::Ident(n) => n.clone(),
            CppExpr::TemplateIdent { name, .. } => name.clone(),
            CppExpr::QualifiedAccess(_, last) => last.clone(),
            _ => return None,
        };
        if !self.constexpr_fns.contains_key(&callee_name) {
            return None;
        }
        // 实参先递归折叠成字面量: 解释器只需处理 `f(144)` 这种已化简的形参,
        // 也让 `f(N + 1)` (N 是 const int) 能进入同一条路径.
        let mut folded_args: Vec<CppExpr> = Vec::with_capacity(args.len());
        for a in args {
            match self.fold_int_const_expr(a) {
                // 折出的 i128 必须能无损失地放进 `CppExpr::IntLit` (它存 i64):
                // 超范围就不折叠, 绝不默默截断出一个错值.
                Some(v) if i64::try_from(v).is_ok() => folded_args.push(CppExpr::IntLit(v as i64)),
                _ => return None,
            }
        }
        let call = CppExpr::Call(Box::new(CppExpr::Ident(callee_name)), folded_args);
        // 已知整型常量作为解释器的外部变量可见 (函数体里引用命名空间常量).
        let locals: std::collections::HashMap<String, i128> = self
            .int_consts
            .iter()
            .filter_map(|(n, v)| v.map(|v| (n.clone(), v)))
            .collect();
        let mut ctx = ConstexprContext::with_functions(true, &locals, &self.constexpr_fns);
        eval_cpp_const_full_with_calls(&call, &mut ctx)
    }

    /// M54: 递归把**初始化式**里可编译期求值的常量子树换成字面量.
    ///
    /// 全局对象的初值必须是静态可表示的量: native 后端只认字面量 / 字符串 /
    /// `&具名全局` / 大括号列表。一个 `Call` 混进列表 (例
    /// `int a[4] = {square(2), 1, 2, 3};`) 会让整个初值被判为不可静态表示 ——
    /// 旧行为是**静默丢初值** (对象落 .bss 读回 0)。本函数在唯一折叠真源
    /// (parser) 上先把可折叠的子树替成字面量: 除 constexpr 函数调用外还包括
    /// `-1` 这样的常量算术、`sizeof(g)`、以及枚举量 / `const int` 名字
    /// (均在其所属能力的 [`Self::fold_int_const_expr`] 范围内)。
    /// 折不动的 (运行时函数) 保持原样, 由后端显式报错而不是静默归零。
    ///
    /// **不做整体折叠**的根节点: 字面量自身、取址 / `new` 等链接期地址, 以及
    /// **带转换的表达式** —— [`Self::fold_int_const_expr`] 会剥掉 cast 只算内层
    /// 整型值, 拿它覆盖 `(double)(1 + 2)` 就把“结果类型是浮点”的信息抹掉了
    /// (后端会给浮点对象发一个整数位模式)。cast 仍向下递归, 只化简操作数。
    fn fold_static_init_constants(&self, e: &CppExpr) -> CppExpr {
        let rebuilt = self.fold_static_init_operands(e);
        if Self::init_node_folds_to_int_lit(&rebuilt) {
            if let Some(v) = self.fold_int_const_expr(&rebuilt) {
                if let Ok(iv) = i64::try_from(v) {
                    return CppExpr::IntLit(iv);
                }
            }
        }
        rebuilt
    }

    /// 该根节点形态是否允许被**整体**换成一个整型字面量.
    fn init_node_folds_to_int_lit(e: &CppExpr) -> bool {
        matches!(
            e,
            CppExpr::Call(..)
                | CppExpr::BinOp(..)
                | CppExpr::UnaryOp(..)
                | CppExpr::Sizeof(..)
                | CppExpr::Ident(..)
                | CppExpr::QualifiedAccess(..)
        )
    }

    /// 只对初始化式的**子节点**做折叠重建 (不碰根节点自身), 供
    /// [`Self::fold_static_init_constants`] 自底向上用。
    fn fold_static_init_operands(&self, e: &CppExpr) -> CppExpr {
        match e {
            CppExpr::Call(callee, args) => {
                let folded: Vec<CppExpr> = args
                    .iter()
                    .map(|a| self.fold_static_init_constants(a))
                    .collect();
                let cand = CppExpr::Call(callee.clone(), folded.clone());
                if let Some(name) = Self::constexpr_callee_name(&cand) {
                    if self.constexpr_fns.contains_key(&name) {
                        if let Some(v) = self.fold_constexpr_call(&cand) {
                            if let Ok(iv) = i64::try_from(v) {
                                return CppExpr::IntLit(iv);
                            }
                        }
                    }
                }
                CppExpr::Call(callee.clone(), folded)
            },
            CppExpr::BinOp(k, a, b) => CppExpr::BinOp(
                *k,
                Box::new(self.fold_static_init_constants(a)),
                Box::new(self.fold_static_init_constants(b)),
            ),
            CppExpr::UnaryOp(k, a) => {
                CppExpr::UnaryOp(*k, Box::new(self.fold_static_init_constants(a)))
            },
            CppExpr::InitList(v) => CppExpr::InitList(
                v.iter()
                    .map(|a| self.fold_static_init_constants(a))
                    .collect(),
            ),
            CppExpr::TypedInitList { ty, elems } => CppExpr::TypedInitList {
                ty: ty.clone(),
                elems: elems
                    .iter()
                    .map(|a| self.fold_static_init_constants(a))
                    .collect(),
            },
            CppExpr::Cast(t, a) => {
                CppExpr::Cast(t.clone(), Box::new(self.fold_static_init_constants(a)))
            },
            CppExpr::StaticCast { ty, expr } => CppExpr::StaticCast {
                ty: ty.clone(),
                expr: Box::new(self.fold_static_init_constants(expr)),
            },
            other => other.clone(),
        }
    }

    /// M54: 取 `Call` 节点的被调名 (裸名 / 限定名末段 / 模板名).
    fn constexpr_callee_name(e: &CppExpr) -> Option<String> {
        match e {
            CppExpr::Call(callee, _) => match callee.as_ref() {
                CppExpr::Ident(n) => Some(n.clone()),
                CppExpr::QualifiedAccess(_, last) => Some(last.clone()),
                CppExpr::TemplateIdent { name, .. } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// M54: 当前是否处于 `static_assert (...)` 声明起点.
    ///
    /// 词法器把 `static_assert` 当成**普通标识符** (它不是 CppKw), 所以只能在这里
    /// 按「声明起点」收下: 否则它会走 [`Self::parse_free_fn`] 并在 `(` 处失败,
    /// 被顶层容错降级成 [`CppDecl::Opaque`] —— sema 随即报
    /// "unsupported opaque declaration", 整份翻译单元退回 C 后端.
    fn at_static_assert_decl(&self) -> bool {
        matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) if text == "static_assert"
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        )
    }

    /// M54: 解析 `static_assert ( cond [, "msg"] ) ;` ([assert]).
    ///
    /// 条件在**本解析点**就用 [`Self::fold_int_const_expr`] 求值 —— 这条路径已带
    /// constexpr 函数调用折叠 (`static_assert(square(12) == 144);`), 也带整型
    /// 常量池 (`static_assert(N == 5);`)。折得出来就把条件**改写**成字面量存进
    /// AST, 下游 (sema / native / lower) 只需比较一个字面量, 不必各写一遍求值;
    /// 折不出来保持原文, 由 sema 再用自己的常量上下文尝试 (见
    /// `Sema::build_decl` 的 `CppDecl::StaticAssert` 分支) —— 求不出的一律**不判
    /// 通过也不误判失败**, 而是带警告跳过, 绝不静默接受一个可证伪的断言.
    fn parse_static_assert_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        self.bump(); // static_assert
        self.expect_c_tok(TokKind::LParen, "(")?;
        let condition = self.parse_expr()?;
        let mut message = None;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Comma,
                ..
            }))
        ) {
            self.bump();
            // 消息实参按 [assert] 是字符串字面量 (C++20 起可省略, 也允许
            // 用户自定义消息类型: 那不属于本函数建模范围, 只收字面量).
            //
            // D72: 走 `parse_expr` 复用 `parse_primary` 的**相邻字符串字面量拼接**
            // 真源 ([lex.string]/16), 使 `static_assert (c, "a" "b" "c")` 这种多段
            // 拼接的消息能正确解析 —— 此前只 `bump()` 单个 StringLit, 撞到第二段
            // 字符串时 `expect_c_tok(RParen)` 失败, 整条 static_assert 被顶层容错
            // 降级成 `CppDecl::Opaque` → sema `unsupported opaque declaration`
            // (libcpp `identifiers.cc:122` 首错)。拼好的形态按既有约定还原成
            // **带外层引号的单条消息** (单串时与改前逐字节一致, 零格式漂移);
            // 非字符串形态 (自定义消息类型 / 表达式) 保持干净拒绝, 绝不静默接受。
            let msg_expr = self.parse_expr()?;
            message = Some(match msg_expr {
                CppExpr::StrLit(s) => format!("\"{}\"", s),
                CppExpr::StrConcat(parts) => format!("\"{}\"", parts.concat()),
                other => {
                    let got = format!("{:?}", other);
                    return Err(CppParseError::Unexpected("string literal", got, self.span()));
                },
            });
        }
        self.expect_c_tok(TokKind::RParen, ")")?;
        self.expect_c_tok(TokKind::Semi, ";")?;
        let condition = match self.fold_int_const_expr(&condition) {
            // i128 -> i64 超范围: 保持原文, 让 sema 侧继续判断, 绝不截断.
            Some(v) if i64::try_from(v).is_ok() => CppExpr::IntLit(v as i64),
            _ => condition,
        };
        Ok(vec![CppDecl::StaticAssert { condition, message }])
    }

    /// 消耗一个指定的 C 词法 token (按 [`TokKind`] 精确匹配), 否则报
    /// [`CppParseError::Unexpected`]. `label` 只用于诊断文本.
    fn expect_c_tok(&mut self, kind: TokKind, label: &'static str) -> Result<(), CppParseError> {
        let matched = matches!(&self.peek, Some(CppTok::C(t)) if t.kind == kind);
        if matched {
            self.bump();
            Ok(())
        } else {
            let got = match &self.peek {
                Some(tok) => format!("{:?}", tok),
                None => "EOF".to_string(),
            };
            Err(CppParseError::Unexpected(label, got, self.span()))
        }
    }

    /// M54: 一条声明里已剥掉的说明符交给终端解析函数消费 (取后即清空,
    /// 避免泄到下一条声明)。
    fn take_pending_decl_spec(&mut self) -> PendingDeclSpec {
        std::mem::take(&mut self.pending_decl_spec)
    }

    /// M54: 当前 token 是否为 `constexpr` / `consteval` / `constinit` 之一.
    /// 词法器把 `consteval auto` 折叠成单独变体 [`CppKw::ConstevalAuto`],
    /// 它同样是 constexpr 函数说明符, 一并认下.
    fn at_constexpr_spec(&self) -> Option<ConstexprSpec> {
        match &self.peek {
            Some(CppTok::Kw(k, _)) => match k {
                CppKw::Constexpr => Some(ConstexprSpec::Constexpr),
                CppKw::Consteval | CppKw::ConstevalAuto => Some(ConstexprSpec::Consteval),
                CppKw::Constinit => Some(ConstexprSpec::Constinit),
                _ => None,
            },
            _ => None,
        }
    }

    /// M54: 该类型是否是可以安全交给整型常量折叠器的**整数标量**.
    ///
    /// constexpr 函数表只收录“整数进 / 整数出”的函数: 解释器的变量模型是
    /// `HashMap<String, i128>`, 浮点 / 指针 / 类类型在其里没有合法表示,
    /// 强行登记会把它们截成整数 (例如 `1.5` → `1`) —— 那正是
    /// “宁可不可折叠, 绝不给错值”要回避的情形.
    fn is_constexpr_int_scalar(ty: &MangleType) -> bool {
        matches!(
            ty,
            MangleType::Bool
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
        )
    }

    /// M54: 把一个 constexpr 自由函数的**函数体**转换成编译期解释器的语句序列.
    ///
    /// 两边的 `CppStmt` 是**不同的**枚举 ([`crate::cpp::cpp_const_eval`] 自己建模
    /// 了赋值 / `Adjust` / `Break` 等解释器需要的副作用), 本函数是唯一桥梁.
    /// 任何转换不了的语句 (try / goto / do-while / 结构化绑定 / 无法建模的副作用 …)
    /// 都返回 `None` —— 调用方因此**不登记**该函数, 折叠阶段会保守地拒绝求值,
    /// 而不是给一个错的常量.
    fn to_constexpr_function_body(&self, body: &CppBody) -> Option<Vec<ConstEvalStmt>> {
        // 无 return 的函数不是常量表达式 ([dcl.constexpr]); 解释器也会报错,
        // 但在这里提前拒登记能让“不可折叠”在**登记点**就是确定的.
        if !Self::stmt_seq_has_return(&body.stmts) {
            return None;
        }
        self.to_constexpr_body_stmts(body)
    }

    /// M54: 语句序列 → 解释器语句 (不做 return 检查: 嵌套块 / switch 分支
    /// 本身可以只 `break`, return 只需存在于**函数体顶层语句序列**的某处).
    fn to_constexpr_body_stmts(&self, body: &CppBody) -> Option<Vec<ConstEvalStmt>> {
        let mut out = Vec::with_capacity(body.stmts.len());
        for s in &body.stmts {
            out.extend(self.to_constexpr_stmts(s)?);
        }
        Some(out)
    }

    /// M54: 语句序列里是否至少有一条 `return` (含嵌套块/循环/switch 内).
    fn stmt_seq_has_return(stmts: &[CppStmt]) -> bool {
        stmts.iter().any(|s| match s {
            CppStmt::Return(_) => true,
            CppStmt::If { then, els, .. } | CppStmt::IfConstexpr { then, els, .. } => {
                Self::stmt_seq_has_return(&then.stmts)
                    || els
                        .as_ref()
                        .map(|b| Self::stmt_seq_has_return(&b.stmts))
                        .unwrap_or(false)
            },
            CppStmt::While { body, .. }
            | CppStmt::For { body, .. }
            | CppStmt::DoWhile { body, .. } => Self::stmt_seq_has_return(&body.stmts),
            CppStmt::Block(body) => Self::stmt_seq_has_return(&body.stmts),
            CppStmt::Switch { arms, .. } => arms
                .iter()
                .any(|(_, b)| Self::stmt_seq_has_return(&b.stmts)),
            _ => false,
        })
    }

    /// M54: 单条语句 → 解释器语句列表 (一条声明展开成多条 `Decl`).
    fn to_constexpr_stmts(&self, s: &CppStmt) -> Option<Vec<ConstEvalStmt>> {
        let boxed = |v: Vec<ConstEvalStmt>| -> Vec<Box<ConstEvalStmt>> {
            v.into_iter().map(Box::new).collect()
        };
        Some(match s {
            // 赋值类表达式语句必须翻译成解释器的**副作用**节点:
            // `CppExpr` 本身没有赋值语义, 当成 `Expr` 递下去会把写入丢掉,
            // 而循环/多语句函数恰恰靠它累积结果 (`sum = sum + a;`).
            CppStmt::Expr(e) => self.to_constexpr_expr_stmt(e)?,
            CppStmt::Return(e) => vec![ConstEvalStmt::Return(e.clone())],
            CppStmt::If { cond, then, els } => vec![ConstEvalStmt::If(
                Box::new(cond.clone()),
                boxed(self.to_constexpr_body_stmts(then)?),
                match els {
                    Some(b) => Some(boxed(self.to_constexpr_body_stmts(b)?)),
                    None => None,
                },
            )],
            // `if constexpr` 在常量上下文里等价于普通 if (条件本身会被折叠,
            // 未被选取的一支仍须能转换, 因为转换阶段不做判定).
            CppStmt::IfConstexpr { cond, then, els } => vec![ConstEvalStmt::If(
                Box::new(cond.clone()),
                boxed(self.to_constexpr_body_stmts(then)?),
                match els {
                    Some(b) => Some(boxed(self.to_constexpr_body_stmts(b)?)),
                    None => None,
                },
            )],
            CppStmt::While { cond, body } => vec![ConstEvalStmt::While(
                Some(cond.clone()),
                boxed(self.to_constexpr_body_stmts(body)?),
            )],
            // `do { body } while (cond)` 首轮**无条件**执行 body, 而解释器的 `While`
            // 先判条件。用 `While` 承载会改变累积结果 (例: `do { i = 5; } while
            // (false);` 的真值是 5, 当成 `while` 则是 0) —— 那是**给错的常量**,
            // 比不折叠更糟。故此处直接拒绝登记, 解释器侧的 do-while 支持
            // 不在本次范围 (见最终报告遗留项)。
            CppStmt::DoWhile { .. } => return None,
            CppStmt::For {
                init,
                cond,
                step,
                body,
            } => vec![ConstEvalStmt::For(
                match init {
                    Some(i) => Some(Box::new(self.to_constexpr_stmt_single(i)?)),
                    None => None,
                },
                cond.clone(),
                match step {
                    Some(st) => Some(Box::new(self.to_constexpr_stmt_single(st)?)),
                    None => None,
                },
                boxed(self.to_constexpr_body_stmts(body)?),
            )],
            CppStmt::Block(b) => vec![ConstEvalStmt::Block(boxed(
                self.to_constexpr_body_stmts(b)?,
            ))],
            CppStmt::Break => vec![ConstEvalStmt::Break],
            CppStmt::Continue => vec![ConstEvalStmt::Continue],
            CppStmt::Switch { expr, arms, .. } => vec![ConstEvalStmt::Switch(
                Some(expr.clone()),
                arms.iter()
                    .map(|(v, b)| Some((v.clone(), boxed(self.to_constexpr_body_stmts(b)?))))
                    .collect::<Option<Vec<_>>>()?,
            )],
            CppStmt::LocalVar {
                name,
                init,
                is_volatile,
                ..
            } => {
                if *is_volatile {
                    return None;
                }
                vec![ConstEvalStmt::Decl(name.clone(), init.clone())]
            },
            CppStmt::StaticLocal {
                name,
                init,
                is_volatile,
                ..
            } => {
                if *is_volatile {
                    return None;
                }
                vec![ConstEvalStmt::Decl(name.clone(), init.clone())]
            },
            CppStmt::LocalVarList {
                declarators, spec, ..
            } => {
                if spec.is_volatile {
                    return None;
                }
                declarators
                    .iter()
                    .map(|d| ConstEvalStmt::Decl(d.name.clone(), d.init.clone()))
                    .collect()
            },
            CppStmt::Decl(_) => return None,
            _ => return None,
        })
    }

    /// M54: 表达式语句 → 解释器语句 (赋值 / 增减 → 副作用节点, 其余原样).
    ///
    /// 只有**能完整建模副作用**的赋值形态才放行: 左值必须是具名变量,
    /// 否则 (`a[i] = x` / `p->m = x`) 返回 `None` 让整函数不登记 ——
    /// 解释器没有内存写入能力, 默默当成无副作用会给出错的常量.
    fn to_constexpr_expr_stmt(&self, e: &CppExpr) -> Option<Vec<ConstEvalStmt>> {
        if let CppExpr::BinOp(op, l, r) = e {
            if let CppExpr::Ident(name) = l.as_ref() {
                let combined = |kind: BinOpKind| ConstEvalStmt::Assign {
                    name: name.clone(),
                    value: CppExpr::BinOp(kind, Box::new(CppExpr::Ident(name.clone())), r.clone()),
                };
                return Some(vec![match op {
                    BinOpKind::Assign => ConstEvalStmt::Assign {
                        name: name.clone(),
                        value: r.as_ref().clone(),
                    },
                    BinOpKind::AddAssign => combined(BinOpKind::Add),
                    BinOpKind::SubAssign => combined(BinOpKind::Sub),
                    BinOpKind::MulAssign => combined(BinOpKind::Mul),
                    BinOpKind::DivAssign => combined(BinOpKind::Div),
                    BinOpKind::ModAssign => combined(BinOpKind::Mod),
                    BinOpKind::AndAssign => combined(BinOpKind::And),
                    BinOpKind::OrAssign => combined(BinOpKind::Or),
                    BinOpKind::XorAssign => combined(BinOpKind::Xor),
                    BinOpKind::ShlAssign => combined(BinOpKind::Shl),
                    BinOpKind::ShrAssign => combined(BinOpKind::Shr),
                    _ => return None,
                }]);
            }
            // 左值不是具名变量的赋值: 不登记该函数.
            if matches!(
                op,
                BinOpKind::Assign
                    | BinOpKind::AddAssign
                    | BinOpKind::SubAssign
                    | BinOpKind::MulAssign
                    | BinOpKind::DivAssign
                    | BinOpKind::ModAssign
                    | BinOpKind::AndAssign
                    | BinOpKind::OrAssign
                    | BinOpKind::XorAssign
                    | BinOpKind::ShlAssign
                    | BinOpKind::ShrAssign
            ) {
                return None;
            }
        }
        if let CppExpr::UnaryOp(op, inner) = e {
            if let CppExpr::Ident(name) = inner.as_ref() {
                return Some(vec![match op {
                    UnaryOpKind::PreInc | UnaryOpKind::PostInc => ConstEvalStmt::Adjust {
                        name: name.clone(),
                        delta: 1,
                    },
                    UnaryOpKind::PreDec | UnaryOpKind::PostDec => ConstEvalStmt::Adjust {
                        name: name.clone(),
                        delta: -1,
                    },
                    _ => ConstEvalStmt::Expr(e.clone()),
                }]);
            }
        }
        Some(vec![ConstEvalStmt::Expr(e.clone())])
    }

    /// M54: for/while 的 init / step 位置只需**一条**语句 (多声明不建模).
    fn to_constexpr_stmt_single(&self, s: &CppStmt) -> Option<ConstEvalStmt> {
        let mut v = self.to_constexpr_stmts(s)?;
        if v.len() != 1 {
            return None;
        }
        v.pop()
    }

    /// M54: 登记一个 **constexpr 自由函数**到编译期求值表.
    ///
    /// 登记门槛 (任一不合条件就**不登记**, 折叠时该调用只会得不到常量而退回
    /// 原有路径, 绝不会拿到错的值):
    /// 1. 说明符是 `constexpr` / `consteval` (`constinit` 只作用于对象);
    /// 2. 返回类型与形参类型都是整数标量 (见 [`Self::is_constexpr_int_scalar`]);
    /// 3. 每个形参都有名字 (无名形参 `f(int)` 无法在体内引用, 也不能按位绑定);
    /// 4. 函数体可完整转换成解释器语句 ([`Self::to_constexpr_function_body`]);
    /// 5. 同一名字没有已登记的**不同签名** (重载 -> 两边都拉黑)。
    fn register_constexpr_fn(
        &mut self,
        spec: Option<ConstexprSpec>,
        ret: &MangleType,
        name: &str,
        params: &[(String, MangleType)],
        body: &CppBody,
    ) {
        let is_consteval = match spec {
            Some(ConstexprSpec::Constexpr) => false,
            Some(ConstexprSpec::Consteval) => true,
            // `constinit` 不作用于函数; 无 constexpr 说明符的函数不得折叠.
            Some(ConstexprSpec::Constinit) | None => return,
        };
        if !Self::is_constexpr_int_scalar(ret) {
            return;
        }
        if params
            .iter()
            .any(|(n, t)| n.is_empty() || !Self::is_constexpr_int_scalar(t))
        {
            return;
        }
        if self.constexpr_fn_ambiguous.contains(name) {
            return;
        }
        let param_names: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
        if let Some(prev) = self.constexpr_fns.get(name) {
            if prev.params.len() != param_names.len() {
                // 同名不同参个数 = 重载: 表无法区分, 两者都废除.
                self.constexpr_fns.remove(name);
                self.constexpr_fn_ambiguous.insert(name.to_string());
                return;
            }
        }
        let Some(stmts) = self.to_constexpr_function_body(body) else {
            return;
        };
        self.constexpr_fns.insert(
            name.to_string(),
            ConstexprFunction {
                name: name.to_string(),
                params: param_names,
                return_type: format!("{:?}", ret),
                is_consteval,
                body: stmts,
            },
        );
    }

    /// M54: 把枚举量初值的 token 拼接文本折成编译期整数.
    ///
    /// 字面量走 [`Self::parse_int_literal_text`]; 不行则把文本**重新**语法分析
    /// 成表达式, 再交给 [`Self::fold_int_const_expr`] —— 这让
    /// `enum { E = square(3) };` (constexpr 函数调用) 与 `enum { F = OTHER };`
    /// (已登记常量引用) 都能拿到确定值。文本必须被**整体**消费 (末尾只能
    /// 剩 `;`), 否则视为未知; 折叠仍在 `self` 上进行, 因此常量池与函数表
    /// 与声明处完全一致 (子解析器不携带任何语义状态).
    fn fold_enum_init_text(&self, text: &str) -> Option<i128> {
        let mut sub = CppParser::new(text.as_bytes(), "<enum-init>");
        let e = sub.parse_expr().ok()?;
        if !matches!(
            sub.peek,
            None | Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            return None;
        }
        self.fold_int_const_expr(&e)
    }

    /// 把一个枚举量初始值的 token 拼接文本解析成整数.
    /// 支持 `42` / `0x1F` / `0b101` / 八进制 / `'0'` / 整型后缀 / 数字分隔符;
    /// 无法确定时返回 None (不猜).
    ///
    /// **规则不在这里复制** —— 整数字面量与字符字面量各走 [`const_text`] 的一份真源。
    /// 本函数历史上是第三份手写复制, 而且它的后缀剥除条件是「字母且非 x/X/b/B」,
    /// 于是 `0xBEEF` 会被剥成 `0xBEE` (值从 48879 变 3054), 而 `'\a'` / `'\101'` /
    /// `'\x41'` 这类转义因只认 6 种转义而直接失败 → 枚举量值被静默丢弃。
    fn parse_int_literal_text(s: &str) -> Option<i128> {
        let t = s.trim();
        if t.starts_with('\'') {
            return crate::cpp::const_text::char_literal_value(t);
        }
        crate::cpp::const_text::parse_integer_literal_text(t)
    }

    /// 登记一个已知类型名 (供 `typeid(T)` / `sizeof(T)` 消歧使用).
    /// 公开给 sema/template: 模板实例化新生成的类不在原始源文本里,
    /// 只有实例化点知道名字, 需主动登记后才能在其成员函数体内写 `typeid(T)`.
    pub fn register_type_name(&mut self, name: &str) {
        if !name.is_empty() {
            self.type_names.insert(name.to_string());
        }
    }

    /// D97: 函数定义站点在进入体前留下形参名, 由 [`Self::parse_body`] 入口收割
    /// 成一层值名遮蔽 ([basic.scope.hiding]/3, 见 `value_name_scopes` 字段注释)。
    /// 必须紧邻 `parse_body` 调用点赋值: 无体声明 (`= 0` / `= delete` / 纯虚)
    /// 路径不写, 留下的 pending 也就不会泄漏到后续无关的体。
    fn note_body_param_names(&mut self, params: &[(String, MangleType)]) {
        self.pending_body_value_names = params.iter().map(|(n, _)| n.clone()).collect();
    }

    /// 查询一个标识符是否是已知类型名 (会触发一次惰性扫描).
    pub fn is_known_type_name(&mut self, name: &str) -> bool {
        // 简单类型说明符永远是类型, 不需要等 `ensure_type_names` 收集。
        // 少了这一条, `sizeof(__int128)` 这类形态会被 `sizeof` 的 Type/Expr 消歧
        // 判成「括号里是一个非类型的裸标识符」, 于是按表达式解析后报未声明名字。
        if matches!(
            name,
            "void"
                | "bool"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "signed"
                | "unsigned"
                | "_Bool"
                | "__int128"
                | "__uint128_t"
                | "wchar_t"
        ) {
            return true;
        }
        self.ensure_type_names();
        // D97: 已作为值名进入当前作用域 (形参/局部) 的名字不再参与类型名判定,
        // 与 [basic.scope.hiding]/3 的普通查名一致 (见 `value_name_scopes` 字段注释)。
        if self.value_name_scopes.iter().any(|s| s.contains(name)) {
            return false;
        }
        self.type_names.contains(name)
    }

    /// M54: `sizeof ( ... )` 括号内是否是一个**限定名值** (`ns::a` / `ns::arr`).
    ///
    /// 形状必须恰好是 `Ident (:: Ident)* )` —— 末段后面紧跟 `)` 才参与消歧,
    /// 否则 (`ns::a[2]` / `ns::x + 1`) 交给后面的类型试解析 + 回滚路径。
    /// 判定按**末段**: `type_names` 集里存的是名字本身 (不带命名空间前缀),
    /// 所以 `namespace ns { struct T {}; }` 里的 `ns::T` 仍能按类型走.
    fn sizeof_paren_is_value_name(&mut self) -> bool {
        let mut i = 0usize;
        loop {
            let seg = match self.peek_token_at(i) {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => text.clone(),
                _ => return false,
            };
            i += 1;
            match self.peek_token_at(i) {
                Some(CppTok::ColonColon(_)) => i += 1,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                })) => {
                    // 括号前的那一段就是限定名的**末段**, 按它判是否类型
                    return !self.is_known_type_name(&seg);
                },
                _ => return false,
            }
        }
    }

    /// 惰性扫描整个源文本, 收集所有类型名. 只在真的需要消歧时才跑.
    fn ensure_type_names(&mut self) {
        if self.type_names_seeded {
            return;
        }
        self.type_names_seeded = true;
        let src = self.src;
        let mut lx = CppLexer::new(src, "");
        // `typedef ... NAME;` 的 NAME 是 `;` 前最后一个 Ident
        // (启发式: 多 declarator 时逗号前的名字由 `parse_typedef_decl` 从 AST 登记)
        let mut in_typedef = false;
        let mut typedef_last_ident: Option<String> = None;
        // 刚吃完 `class`/`struct`/`union`/`enum`/`typename`/`namespace` 关键字,
        // 下一个 Ident 即类型名/namespace 名
        let mut expect_tag_name = false;
        // `using NAME = ...;` 的 NAME 是 `=` 前最后一个 Ident
        let mut in_using = false;
        let mut using_last_ident: Option<String> = None;
        let mut tok = lx.next_tok();
        while let Some(t) = tok {
            match &t {
                CppTok::C(c) => {
                    if expect_tag_name {
                        expect_tag_name = false;
                        if c.kind == TokKind::Ident {
                            self.type_names.insert(c.text.to_string());
                        }
                    }
                    match c.kind {
                        TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum => {
                            expect_tag_name = true;
                        },
                        TokKind::Ident if in_using => {
                            using_last_ident = Some(c.text.to_string());
                        },
                        TokKind::Assign if in_using => {
                            if let Some(n) = using_last_ident.take() {
                                self.type_names.insert(n);
                            }
                            in_using = false;
                        },
                        TokKind::KwTypedef => {
                            in_typedef = true;
                            typedef_last_ident = None;
                        },
                        TokKind::Ident if in_typedef => {
                            typedef_last_ident = Some(c.text.to_string());
                        },
                        TokKind::Semi => {
                            in_using = false;
                            using_last_ident = None;
                            if in_typedef {
                                if let Some(n) = typedef_last_ident.take() {
                                    self.type_names.insert(n);
                                }
                                in_typedef = false;
                            }
                        },
                        _ => {},
                    }
                },
                CppTok::Kw(kw, _) => {
                    // `typename T` (模板参数 / 依赖类型) 与 `namespace N`
                    if matches!(kw, CppKw::Typename | CppKw::Namespace) {
                        expect_tag_name = true;
                    }
                    // `class X` (含 `enum class X`) 与 `template<class T>`
                    if matches!(kw, CppKw::Class) {
                        expect_tag_name = true;
                    }
                    // `using X = ...;` 的别名: `using` 后第一个 Ident, 紧跟 `=` 时登记
                    if matches!(kw, CppKw::Using) {
                        in_using = true;
                        using_last_ident = None;
                    }
                },
                _ => {},
            }
            tok = lx.next_tok();
        }
    }

    /// `typeid ( ... )` 括号内容就是 type-id 还是 expression 的判定.
    ///
    /// 旧启发式把**任意** Ident 当作类型名, 使 `typeid(a)` (a 是局部变量) 被
    /// 解析成 `TypeidType(Class("a"))`, 后面 sema 报 `unknown class type: a`.
    /// 两者词法同形, 语法上不可区分 ([basic.type.ident]: 能合法解析为
    /// type-id 的序列就是 type-id), 因此必须用已知类型名集合判定:
    ///  - 内置类型说明符 / `const` / `volatile` / `struct|union|enum` 等
    ///    只有类型位置能出现的 token → type-id;
    ///  - Ident 且该名字是已知类型 → 再看后续 token 是否构成类型 (`)` / `*` /
    ///    `&` / `::` / `<` / `[`), `typeid(f())` 这类名字后跟 `(` 的按 expression;
    ///  - 其它 (`*p` / `x.y` / 字面量 / 未知 Ident) → expression.
    fn typeid_arg_is_type_id(&mut self) -> bool {
        // 第一个 token 就是内置类型 / cv 限定 / 聚合关键字 → type-id
        let builtin_type_start = matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwVoid
                    | TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwInt128
                    | TokKind::KwUInt128
                    | TokKind::KwBool
                    | TokKind::KwAuto
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
                    | TokKind::KwConst
                    | TokKind::KwInt128
                    | TokKind::KwUInt128,
                ..
            }))
        );
        if builtin_type_start || self.at(CppKw::Decltype) || self.at(CppKw::Typename) {
            return true;
        }
        let name = match &self.peek {
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => text.to_string(),
            _ => return false,
        };
        if !self.is_known_type_name(&name) {
            return false;
        }
        // 已知类型名 + 后面的 token 不能把序列变成表达式 (`f(...)` / `a.b` / `a[i]`)
        matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::RParen | TokKind::Star | TokKind::Amp | TokKind::Lt,
                ..
            })) | Some(CppTok::ColonColon(_))
        )
    }

    /// 获取当前 lexer 的字节位置, 用于容错恢复时记录跳过区域起点.
    fn capture_start(&self) -> usize {
        self.lex.pos
    }

    /// 提取源文本 [start, end) 区间的原文, 用于 Opaque 声明.
    fn capture_src_text(&self, start: usize, end: usize) -> String {
        if start >= end || end > self.src.len() {
            return String::new();
        }
        std::str::from_utf8(&self.src[start..end])
            .unwrap_or("")
            .to_string()
    }

    fn bump(&mut self) -> Option<CppTok> {
        let cur = self.peek.take();
        // D213: 走唯一取 token 入口; 「前驱」就是刚被取走的 `cur`, 就地导出, 无新增状态。
        let prev = cur.as_ref();
        self.peek = Self::tok_from(&mut self.lex, prev);
        self.absorb_truncated_exponent();
        cur
    }

    /// M54: 把被词法器**截断的浮点指数**重新接回同一个字面量.
    ///
    /// `src/cpp/lexer.rs` 扫数字时只续接字母数字 / `.` / `'` / `p`, 指数符号
    /// `+`/`-` 处直接断词, 于是 `1.0e-05f` 被切成 `1.0e` `-` `05f` 三个 token.
    /// 后果不是报错而是**算错值**: 它变成减法表达式, 实测
    /// `float x = 1.0e-03f; (int)(x*1000)` 得 0 而不是 1, `<stdfloat>` 里
    /// `std::float16_min = 6.103515625e-05f` 一类常量全部丢符号.
    /// 词法器不在本次改动边界内, 故在解析器**唯一的取 token 入口**修复:
    /// 只接回真正不可能是别的形态的序列 —— **十进制**数字文本以 `e`/`E` 结尾
    /// (单独看它就是非法字面量, C++ 里没有任何合法解读), 其后紧跟 `+`/`-` 与
    /// 一个以数字开头的数字 token。`x = 1.0e-2;` 之外的 `a e-2`（标识符
    /// 相减）等形态完全不进入本分支。
    ///
    /// 「以 `e`/`E` 结尾」这条谓词**必须先看基数** (D59 的同族基数盲点):
    /// 十六进制里 `e`/`E` 是**数字** ([lex.icon]), 指数记号是 `p`/`P`
    /// ([lex.fcon]), 于是 `0x1e + 3` 会被接成单个 token `0x1e+3`, 再被
    /// `parse_int_text` 的 `unwrap_or(0)` 变成**静默的 0** (实测 g++ 33 /
    /// 修前 dcc 0; `0x1e - 3`、`0x1e + 0.5` 同形)。十六进制一侧一律不接回。
    fn absorb_truncated_exponent(&mut self) {
        // 1) 当前 token 必须是"以指数标记结尾"的**十进制**数字. 谓词走 const_text 真源.
        let head = match &self.peek {
            Some(CppTok::C(Tok {
                kind: TokKind::Number,
                text,
                span,
            })) if crate::cpp::const_text::is_truncated_exponent_text(text) => {
                (text.clone(), span.clone())
            },
            _ => return,
        };
        // 2) 其后必须是 `+` / `-`, 再后是一个以数字开头的数字 token.
        let sign = match self.peek_token_at(1) {
            Some(CppTok::C(Tok {
                kind: TokKind::Minus,
                ..
            })) => '-',
            Some(CppTok::C(Tok {
                kind: TokKind::Plus,
                ..
            })) => '+',
            _ => return,
        };
        let tail = match self.peek_token_at(2) {
            Some(CppTok::C(Tok {
                kind: TokKind::Number,
                text,
                ..
            })) if text.as_bytes().first().is_some_and(|c| c.is_ascii_digit()) => text,
            _ => return,
        };
        // 3) 真正吞掉这两个 token 并合并文本 (span 沿用字面量首段).
        self.bump();
        self.bump();
        let mut merged = head.0;
        merged.push(sign);
        merged.push_str(&tail);
        self.peek = Some(CppTok::C(Tok {
            kind: TokKind::Number,
            span: head.1,
            text: merged,
        }));
    }

    fn span(&self) -> Span {
        match &self.peek {
            Some(t) => t.span(),
            None => Span {
                file: self.file.clone(),
                line: 0,
                col: 0,
                len: 1,
            },
        }
    }

    fn at(&self, kw: CppKw) -> bool {
        matches!(&self.peek, Some(CppTok::Kw(k, _)) if *k == kw)
    }

    /// 前瞻 `self.peek` 之后的一个 token (不改变解析器状态).
    /// `self.peek` 已被 lex, 故从 `self.lex` 当前位置向前扫一个 token 即可.
    fn peek_after_peek(&self) -> Option<CppTok> {
        // D213: 与 `peek_token_at(1)` 共用同一取 token 入口, 保证前瞻与主流看到的
        // token 序列一致 (消歧关键字在一边被摘、另一边还在, 会让分类器与解析器
        // 对同一条文法得出相反结论)。
        self.peek_token_at(1)
    }

    /// class/struct 聚合关键字嗅探 (C++ 中 class 与 struct 等价;
    /// struct 可能来自 C lexer 的 KwStruct 或裸 Ident)
    fn at_aggr_kw(&self) -> bool {
        match &self.peek {
            Some(CppTok::Kw(CppKw::Class, _)) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct,
                ..
            })) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => text == "struct",
            _ => false,
        }
    }

    #[allow(dead_code)]
    fn at_c_kw(&self, _kind: TokKind) -> bool {
        matches!(&self.peek, Some(CppTok::C(Tok { .. })))
    }

    /// 当前 token 是否为指定 C token 种类.
    fn at_tok(&self, kind: TokKind) -> bool {
        matches!(&self.peek, Some(CppTok::C(Tok { kind: k, .. })) if *k == kind)
    }

    /// 当前 token 是否是 `[`.
    fn peek_is_lbracket(&self) -> bool {
        self.at_tok(TokKind::LBracket)
    }

    /// 期望指定 C token 并消耗; 不匹配时返回 Unexpected 错误.
    fn expect_tok(&mut self, kind: TokKind) -> Result<(), CppParseError> {
        if self.at_tok(kind) {
            self.bump();
            Ok(())
        } else {
            Err(CppParseError::Unexpected(
                "expected token",
                format!("{:?}", self.peek),
                self.span(),
            ))
        }
    }

    /// 取 token 的源文本 (C token 用 text; 关键字用关键字名).
    fn token_text(&self, t: &CppTok) -> String {
        match t {
            CppTok::C(Tok { text, .. }) => text.clone(),
            CppTok::Kw(kw, _) => kw.as_str().to_string(),
            CppTok::ColonColon(_) => "::".to_string(),
            CppTok::RawStringLit { text, .. } => format!("R\"{}\"", text),
        }
    }

    /// M30.2: 跳过 GNU 声明尾缀 `__attribute__ (( ... ))` / `__asm__ (
    /// ... )` (可连续多组; glibc 头的 noexcept/leaf/mode/asm 重命名等,
    /// 尾缀不参与语义, 仅需从 token 流移除).
    fn skip_gnu_suffixes(&mut self) {
        loop {
            let is_gnu = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => {
                    text == "__attribute__" || text == "__asm__" || text == "__asm" || text == "asm"
                },
                _ => false,
            };
            if !is_gnu {
                break;
            }
            self.bump();
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                let mut depth = 0i32;
                while let Some(t) = self.peek.clone() {
                    match t {
                        CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }) => {
                            depth += 1;
                            self.bump();
                        },
                        CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }) => {
                            self.bump();
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        },
                        _ => {
                            self.bump();
                        },
                    }
                }
            }
        }
    }

    /// 解析 C++17 `[[attr1, attr2, ...]]` 属性语句（以 `;` 结尾）.
    /// 若属性为 `fallthrough`，返回 `Some(CppStmt::Fallthrough)`；
    /// 其他属性消费 token 后返回 `None`（视为空语句）.
    /// 调用前需确认 peek 是 `[` 且下一个 token 也是 `[`.
    fn parse_std_attributes_stmt(&mut self) -> Result<Option<CppStmt>, CppParseError> {
        let start_span = self.span();
        // consume `[[`
        self.bump(); // [
        self.bump(); // [
        let mut attr_text = String::new();
        let mut depth = 2i32;
        while depth > 0 {
            let cur_is_lbracket = self.at_tok(TokKind::LBracket);
            let cur_is_rbracket = self.at_tok(TokKind::RBracket);
            if cur_is_lbracket {
                if let Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                })) = self.peek_token_at(1)
                {
                    depth += 2;
                    self.bump();
                    self.bump();
                    continue;
                }
            }
            if cur_is_rbracket {
                if let Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                })) = self.peek_token_at(1)
                {
                    depth -= 2;
                    if depth == 0 {
                        self.bump(); // ]
                        break;
                    }
                    self.bump();
                    self.bump();
                    continue;
                }
            }
            // 收集属性文本
            if let Some(CppTok::C(Tok { text, .. })) = &self.peek {
                if !attr_text.is_empty() || *text != "," {
                    attr_text.push_str(text);
                    attr_text.push(' ');
                }
            }
            self.bump();
        }
        // consume second `]`
        if self.at_tok(TokKind::RBracket) {
            self.bump();
        }
        // consume trailing `;`
        if self.at_tok(TokKind::Semi) {
            self.bump();
        }
        let attr_trimmed = attr_text.trim();
        if attr_trimmed == "fallthrough" {
            Ok(Some(CppStmt::Fallthrough { span: start_span }))
        } else {
            Ok(None)
        }
    }

    /// 当前 peek 是否是一个**可作为名字**的 token: 普通 `Ident`, 或 C++20
    /// 上下文关键字 `module` / `import` / `export` (非模块语法位置按标识符对待,
    /// 与 GCC 默认一致)。文本由 [`Self::expect_ident`] 回收。
    fn at_name_ident(&self) -> bool {
        match &self.peek {
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) => true,
            Some(CppTok::Kw(CppKw::Module | CppKw::Import | CppKw::Export, _)) => true,
            _ => false,
        }
    }

    /// D55: 表达式位置的 C++20 **上下文**关键字 → 其标识符文本。与声明级的
    /// [`Self::at_name_ident`] / [`Self::expect_ident`] (D19) 配对, 补上当年显式
    /// 留给表达式级的半边。
    ///
    /// 驱动它的真实形状: libcpp `files.cc` 的 `is_known_idempotent_file` /
    /// `has_unique_contents` 用 `bool import` 作形参名 (声明级已被 D19 放行),
    /// 然后在**表达式**里引用它: `if (import)`、`if (! import)`、
    /// `check_file_against_entries (pfile, file, import)`、
    /// `if ((import || f->once_only)`。词法器仍产 `CppTok::Kw(CppKw::Import)`
    /// (为保留模块语法), 而 `parse_primary` 只认 `TokKind::Ident`, 于是这些
    /// 操作数落到该函数末尾统一的 `Unsupported("expression")`, 整条语句降级
    /// `OpaqueStmt` —— 按 [module.keywords], `module`/`import` 只在模块语法
    /// 位置是关键字, 其余位置是合法标识符, GCC 默认 (非 `-fmodules-ts`) 就这么编。
    ///
    /// **刻意不含 `export`**: 它按 [lex.key] 是**保留**关键字而不是上下文关键字,
    /// g++ 实测拒绝它作名字 (`int fs (int export)` → “expected ‘,’ or ‘...’ before
    /// ‘export’”), 在这里接受它就等于把非法程序变成合法程序。D19 的
    /// `at_name_ident`/`expect_ident` 把三个一起放行是**一处过宽** (实测 libcpp
    /// 全树无一处用 `export` 作标识符, 故无解锁价值); 本谓词不跟随那个过宽,
    /// 也**不收窄**它们 —— 收窄会把已经能编过的代码变成报错, 违反“只把失败
    /// 变成功”的改动纪律。
    ///
    /// 安全性 (可机械检查, 与 D54 同一形状): `parse_primary` 里除
    /// This/True/False/Nullptr/New/Delete 外不识别任何 `CppKw`, 所以
    /// Module/Import 走到这里**今天必然失败**, 本分支只可能把失败变成成功;
    /// 而真正的模块语法 (`module M;` / `import :part;` / `export …`) 由
    /// `parse_decl` 在**语句/声明首 token** 处先行分岔, 不经过 `parse_primary`,
    /// 因此不受影响 (有单测钉住 `import foo;` 仍走模块导入声明路径)。
    fn contextual_kw_as_ident(&self) -> Option<&'static str> {
        match &self.peek {
            Some(CppTok::Kw(CppKw::Module, _)) => Some("module"),
            Some(CppTok::Kw(CppKw::Import, _)) => Some("import"),
            _ => None,
        }
    }

    fn expect_ident(&mut self) -> Result<String, CppParseError> {
        match self.bump() {
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => Ok(text),
            // C++20 上下文关键字 (contextual keywords): `module` / `import` /
            // `export` 只在模块语法位置是关键字, 其余位置 ([module.keywords] /
            // basic.key.word) 都是合法标识符 —— GCC 默认 (非 -fmodules-ts) 就把
            // 它们当普通标识符。libcpp `mkdeps.h` 的
            // `extern void deps_add_module_target (struct mkdeps *, const char
            // *module, ...)` 即用 `module` 作形参名。词法器仍把它们产成
            // `CppTok::Kw(...)` (保留模块语法), 故在**需要标识符**的此处按文本
            // 回收; 声明**首 token** 命中这三个关键字时仍先走顶层
            // `at(CppKw::Module/Import/Export)` 的模块语法分支 (见 parse_decl),
            // 两者不冲突。
            Some(CppTok::Kw(kw, span)) => {
                let text = match kw {
                    CppKw::Module => "module",
                    CppKw::Import => "import",
                    CppKw::Export => "export",
                    _ => {
                        let _ = span;
                        return Err(CppParseError::Unexpected(
                            "identifier",
                            format!("{:?}", CppTok::Kw(kw, span)),
                            self.span(),
                        ));
                    },
                };
                Ok(text.to_string())
            },
            Some(other) => {
                let got = format!("{:?}", other);
                Err(CppParseError::Unexpected("identifier", got, other.span()))
            },
            None => Err(CppParseError::Unexpected("identifier", "EOF".into(), self.span())),
        }
    }

    /// 期望一个 (可限定的) 名字: `Base` / `ns::Base` / `A::B::C`。
    ///
    /// ctor-initializer 的基类名允许带命名空间限定, 折叠成单个字符串后由
    /// sema 用最后一段与基类的简单名比对。
    fn expect_qualifiable_ident(&mut self) -> Result<String, CppParseError> {
        let mut name = self.expect_ident()?;
        while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            self.bump();
            name.push_str("::");
            name.push_str(&self.expect_ident()?);
        }
        Ok(name)
    }

    fn expect_kw(&mut self, kw: CppKw) -> Result<Span, CppParseError> {
        if self.at(kw) {
            let sp = self.peek.as_ref().unwrap().span();
            self.bump();
            Ok(sp)
        } else {
            let got = format!("{:?}", self.peek);
            Err(CppParseError::Unexpected(kw.as_str(), got, self.span()))
        }
    }

    fn parse_qualified_name(&mut self) -> Result<Vec<String>, CppParseError> {
        let mut parts = vec![];
        // 支持 `::name` (全局作用域) 与 `std::name` (命名空间) 等
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            self.bump();
            parts.push("".to_string());
        }
        let first = self.expect_ident()?;
        parts.push(first);
        while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            self.bump();
            parts.push(self.expect_ident()?);
        }
        Ok(parts)
    }

    /// M55: 返回类型位置的限定名解析 —— 与 [`Self::parse_qualified_name`] 的唯一
    /// 区别是**声明符边界规则**.
    ///
    /// `[decl-specifier-seq] <nested-name-specifier>? declarator` 在词法上都是
    /// `ident (:: ident)*`, 区分只能靠最后一段之后是什么:
    ///   * `A::B f(`   —— `A::B` 全属类型 (名字 `f` 后跟 `(`);
    ///   * `B::B(`     —— 无 decl-specifier, `B::` 是 nested-name-specifier, `B` 是
    ///     构造函数名; `B::~B(` 同理是析构.
    ///
    /// 旧实现在这里贪心吞掉整条链, 于是**类外构造/析构定义** (`B::B(int a) {}`) 在
    /// `expect_ident` 处撞上 `(` 失败, 整条声明被顶层容错降级成 Opaque ——
    /// 方法体连同初始化列表全部丢失.
    fn parse_qualified_type_name(&mut self) -> Result<Vec<String>, CppParseError> {
        let mut parts = vec![];
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            self.bump();
            parts.push(String::new());
        }
        parts.push(self.expect_ident()?);
        while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            if self.declaror_starts_after_coloncolon() {
                break;
            }
            self.bump();
            parts.push(self.expect_ident()?);
        }
        Ok(parts)
    }

    /// 当前 token 是 `::` 时, 判断其后是否为**声明符**起始: `:: ~ ident` (析构)
    /// 或 `:: ident (` (类外的构造函数 / 成员函数名).
    fn declaror_starts_after_coloncolon(&self) -> bool {
        if !matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            return false;
        }
        if matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::Tilde,
                ..
            }))
        ) {
            return true;
        }
        matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) && matches!(
            self.peek_token_at(2),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        )
    }

    /// 窥探 lexer 中第 n 个 token (n=0 表示当前 token, 1 表示下一个, ...)
    fn peek_token_at(&self, n: usize) -> Option<CppTok> {
        if n == 0 {
            return self.peek.clone();
        }
        let mut clone = self.lex.clone();
        let mut result = None;
        // D213: 前瞻克隆与主流走同一取 token 入口。链式前驱在循环里就地传递:
        // 第 0 轮的前驱是 `self.peek` (已被 lex 取出), 之后每轮的前驱是上一轮产出的
        // token —— 于是 `A::template B<C>::type` 在前瞻里与在 `bump` 里看到同一个形状。
        let mut prev = self.peek.clone();
        for _ in 0..n {
            result = Self::tok_from(&mut clone, prev.as_ref());
            if result.is_none() {
                return result;
            }
            prev = result.clone();
        }
        result
    }

    /// 一次性收集 lexer 剩余所有 token 到 Vec (O(n) 而非 O(n²)).
    /// 用于需要多次顺序扫描的场景 (如模板实参检测).
    fn collect_remaining_tokens(&self) -> Vec<CppTok> {
        let mut clone = self.lex.clone();
        let mut tokens = Vec::new();
        // D213: 同 `peek_token_at` —— 剩余 token 流也必须是归一后的那一份。
        let mut prev = self.peek.clone();
        while let Some(tok) = Self::tok_from(&mut clone, prev.as_ref()) {
            prev = Some(tok.clone());
            tokens.push(tok);
        }
        tokens
    }

    /// 模板实参列表的闭合 `>` **之后**那个 token 是否允许。
    ///
    /// [temp.names] 的消歧规则之一: 只有当 `>` 后面的 token 能合法地接在
    /// template-id 后面时, 那个 `<` 才是模板实参的开端。
    /// 实测两个必然不合法的后续:
    ///  - **字面量**: `Foo<int> 5;` / `g(a<1, b>2)` 在任何语法里都不是声明;
    ///  - **裸标识符**: 表达式里「值后面紧跟标识符」不合法, 所以
    ///    `if (a < b && c > d)` / `g(a<b, c>d)` 的 `>` 后面是变量名 ——
    ///    那是比较而不是模板实参。但在**类型位置** (`Foo<int> x;` /
    ///    `template-id` 后的被声明对象名) 标识符是合法的, 由
    ///    `allow_ident_follow` 区分。
    fn template_args_close_is_valid(
        tokens: &[CppTok],
        idx_after_gt: usize,
        allow_ident_follow: bool,
    ) -> bool {
        let Some(next) = tokens.get(idx_after_gt) else {
            // 输入在 `>` 处结束: 没有反例证据, 按模板实参处理
            return true;
        };
        match next {
            CppTok::RawStringLit { .. } => false,
            CppTok::C(Tok {
                kind:
                    TokKind::Number
                    | TokKind::FloatLit
                    | TokKind::StringLit
                    | TokKind::WideStringLit
                    | TokKind::Char16StringLit
                    | TokKind::Char32StringLit
                    | TokKind::CharLit
                    | TokKind::WideCharLit
                    | TokKind::Char16Lit
                    | TokKind::Char32Lit,
                ..
            }) => false,
            CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }) => allow_ident_follow,
            _ => true,
        }
    }

    /// `<` 在 ident 后是否像模板实参 `T<U>` 而非比较 `a < b`.
    /// 向前扫描:
    /// - 跨过嵌套 `<`/`>` (Shr=`>>` 视为两层 `>`)
    /// - 遇到 `;` / unmatched `)` / EOF 在 depth==1 仍未闭合 `>` → 比较
    /// - 遇到合法类型 token (ident / C 类型关键字 / `*` / `&` / `,` / `const`)
    ///   不直接判否; 只有破坏 C++ 表达式的 token 才判否
    ///
    /// `allow_ident_follow`: 调用点是否处于**类型位置** (那里 `Foo<int> x;` 的
    /// 后继标识符是被声明对象的姓名); 表达式位置必须传 `false`。
    fn looks_like_template_args_after_lt(&self, allow_ident_follow: bool) -> bool {
        // 一次性收集剩余 token, 避免 peek_token_at 的 O(n²) 复杂度
        let tokens = self.collect_remaining_tokens();
        let mut depth: i32 = 1;
        // M53: 括号内的 `<` `>` `;` `,` 不参与模板实参判定: `enable_if_t<sizeof(T) == 4, T>`
        // 这类带括号的非类型实参里, `sizeof(T)` 闭合的那个 `)` 不是语句结束.
        let mut paren: i32 = 0;
        let mut i = 0usize; // tokens[0] 对应 peek_token_at(1)
        loop {
            if i >= tokens.len() {
                return false;
            }
            match &tokens[i] {
                CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) => {
                    depth += 1;
                    // 嵌套深度超过限制: 提前判定为模板实参,
                    // 由 parse_mangle_type_depth 报深度错误 (防 O(n^2) 扫描挂起)
                    if depth > MAX_TEMPLATE_DEPTH as i32 {
                        return true;
                    }
                    i += 1;
                },
                CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                }) => {
                    depth -= 1;
                    if depth == 0 {
                        return Self::template_args_close_is_valid(
                            &tokens,
                            i + 1,
                            allow_ident_follow,
                        );
                    }
                    i += 1;
                },
                CppTok::C(Tok {
                    kind: TokKind::Shr, ..
                }) => {
                    // `>>` 当两层 `>`
                    depth -= 1;
                    if depth == 0 {
                        return Self::template_args_close_is_valid(
                            &tokens,
                            i + 1,
                            allow_ident_follow,
                        );
                    }
                    depth -= 1;
                    if depth == 0 {
                        return Self::template_args_close_is_valid(
                            &tokens,
                            i + 1,
                            allow_ident_follow,
                        );
                    }
                    i += 1;
                },
                // M53: 括号/方括号嵌套内的 token 一律不影响尖括号平衡判断
                CppTok::C(Tok {
                    kind: TokKind::LParen | TokKind::LBracket,
                    ..
                }) => {
                    paren += 1;
                    i += 1;
                },
                CppTok::C(Tok {
                    kind: TokKind::RParen | TokKind::RBracket,
                    ..
                }) if paren > 0 => {
                    paren -= 1;
                    i += 1;
                },
                // 仅在 depth==1 且不在括号内时遇到语句/表达式终结符才判否
                // 逗号在 depth==1 是模板实参分隔符, 合法
                CppTok::C(Tok {
                    kind: TokKind::Semi | TokKind::RParen | TokKind::LBrace | TokKind::RBrace,
                    ..
                }) if depth == 1 && paren == 0 => {
                    return false;
                },
                CppTok::C(Tok {
                    kind: TokKind::Assign | TokKind::Question | TokKind::Colon,
                    ..
                }) if depth == 1 && paren == 0 => {
                    // `a < b ? c : d` / `a < b = c` 是表达式
                    return false;
                },
                _ => {
                    i += 1;
                },
            }
        }
    }

    /// 顶层解析
    pub fn parse_top_level(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let mut decls = vec![];
        while self.peek.is_some() {
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            // 记录 parse_decl_list 前的位置, 失败时用于捕获 Opaque 原文
            let decl_start = self.capture_start();
            // D16 安全网: 每条顶层声明都从不完整的模板解析遗留中恢复 (一个模板体
            // 中途 `?` 报错时可能没来得及恢复), 确保泄露的形参名不会污染后续非模板类。
            self.cur_nttp_names.clear();
            match self.parse_decl_list() {
                Ok(v) => decls.extend(v),
                Err(e) => {
                    // Record error diagnostic for fallback detection
                    self.diags.push(e.to_diag(&self.file));
                    // 模板深度超限是"必须中止"的硬错误: 容错恢复会把整棵
                    // 超深类型吞成 Opaque 原文 (长度随嵌套线性膨胀), 既丢掉
                    // C0004 诊断, 又让后续阶段面对超长文本 (见 template_depth.rs).
                    if e.is_fatal() {
                        return Err(e);
                    }
                    // 容错: 跳过无法解析的顶层构造, 到下一个 ';' 或 '}'
                    // 使 C++ 前端能处理包含复杂系统头文件的 GCC 构建
                    self.skip_to_next_toplevel();
                    // 捕获跳过区域的原文, 保存为 Opaque 声明
                    let text = self.capture_src_text(decl_start, self.lex.pos);
                    // D210 工具: 降级成 Opaque 时, 真正的**原因**只存在于这里的 `e`,
                    // 而下游只会看到 Opaque 原文 —— 实测 GCC 树的 25 只 TU 全都报同一句
                    // `unsupported opaque declaration: <unsigned int N, typename C>`,
                    // 那只是**外层模板头**, 真正的失败点在被吞掉的正文里, 现有仪器看不见
                    // (台账任务 #23「lowering 遇第一个硬错即返回, 探针只能看见一堵墙」)。
                    // `DCC_PARSE_TRACE=1` 时按顺序输出 `文件:行 | 原因 | 原文`, 一条消息
                    // 就能把墙定位到具体构造, 不必再靠整文件二分。
                    if std::env::var("DCC_PARSE_TRACE").is_ok() {
                        let d = e.to_diag(&self.file);
                        let short: String = text
                            .chars()
                            .take(120)
                            .collect::<String>()
                            .replace('\n', "\\n");
                        eprintln!(
                            "[parse-recover {}:{}:{}] {} | {}",
                            d.span.file, d.span.line, d.span.col, d.msg, short
                        );
                    }
                    if !text.trim().is_empty() {
                        decls.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.check_implicit_fallthrough(&decls);
        // D11: 类模板的类外定义并回主模板类体 (语义归属, 见该函数注释)。
        self.attach_out_of_class_template_members(&mut decls);
        // M56: 普通类的类外 operator 定义并回所属类体 (原因见该函数注释)。
        self.attach_out_of_class_operator_members(&mut decls);
        // D43: 语句作用域内联定义的**定义侧**前置到顶层声明列表最前。sema 的多遍
        // 登记只扫顶层容器, 故它必须与引用它的函数体在**同一声明容器**里, 且
        // 登记先于体构建 —— 与 D32 全局侧「先发类定义再接声明符」、D45「前向占位
        // 遍不得跳过任何声明容器」是同一条顺序要求。
        let mut out = std::mem::take(&mut self.stmt_hoisted_decls);
        out.extend(decls);
        Ok(out)
    }

    /// M56: 把**类外定义的 operator-id 成员**并回所属类体。
    ///
    /// 与 [`Self::attach_out_of_class_template_members`] 的分工: 那一趟的判据是
    /// 「限定名里有 template-id」, 普通类 (`int geo::Point::operator[] (int i)`)
    /// 不满足, 于是这类定义留在顶层, 走 sema 的 `CppDecl::OperatorFn` 分支 ——
    /// 而那条分支查类只用**非限定**名字 (`Sema::build_decl` 里的
    /// `lookup_unqualified(class_name)`), 带 `::` 的限定名一律
    /// `operator class 'geo::Point' not found`。同名的普通成员函数走的是
    /// `build_out_of_line_member_fn` -> `resolve_class_path`, 能逐段走嵌套名 ——
    /// 两者对同一条文法的口径不一致, 而 sema.rs 本轮禁改, 故在 parser 侧把定义
    /// 搬进类体 (类体成员由 `build_class_member` 处理, 类上下文是现成的)。
    ///
    /// 只接管**限定名里还有 `::`** 的那批: 全局作用域的类 (`int S::operator[]`)
    /// sema 已经能解析, 搬动它只会改变既有行为。找不到归属时原样放回顶层声明序列
    /// (方案 §0.2 第 13 项禁止「静默缺口」)。
    fn attach_out_of_class_operator_members(&mut self, decls: &mut Vec<CppDecl>) {
        let mut pending: Vec<PendingTemplateMember> = Vec::new();
        Self::take_out_of_class_operators(decls, "", &mut pending);
        if pending.is_empty() {
            return;
        }
        Self::place_out_of_class_operators(decls, "", &mut pending);
        for p in pending.drain(..) {
            decls.push(p.decl);
        }
    }

    /// [`Self::attach_out_of_class_operator_members`] 第一阶段: 从**命名空间作用域**
    /// 摘下限定名带 `::` 的顶层 `OperatorFn` (类体内的 operator 定义是类内定义,
    /// 不在扫描范围 —— `scoped_body_of_mut` 只给出命名空间 / export 块的子体)。
    fn take_out_of_class_operators(
        decls: &mut Vec<CppDecl>,
        path: &str,
        out: &mut Vec<PendingTemplateMember>,
    ) {
        let mut consumed: Vec<usize> = Vec::new();
        for j in 0..decls.len() {
            let written = match &decls[j] {
                CppDecl::OperatorFn { class: Some(c), .. } if c.contains("::") => {
                    Self::strip_template_args_from_qualifier(c)
                },
                _ => continue,
            };
            out.push(PendingTemplateMember {
                written,
                written_args: String::new(),
                path: path.to_string(),
                decl: decls[j].clone(),
            });
            consumed.push(j);
        }
        for j in consumed.into_iter().rev() {
            decls.remove(j);
        }
        for d in decls.iter_mut() {
            if let Some((name, body)) = Self::scoped_body_of_mut(d) {
                let child = Self::join_path(path, name.unwrap_or("<anon>"));
                Self::take_out_of_class_operators(body, &child, out);
            }
        }
    }

    /// [`Self::attach_out_of_class_operator_members`] 第二阶段: 命中所属类则搬进类体。
    /// 归属匹配与类模板那一趟同一口径 (书写形态的限定名, 或「短名 + 同一命名空间」)。
    fn place_out_of_class_operators(
        decls: &mut Vec<CppDecl>,
        path: &str,
        pending: &mut Vec<PendingTemplateMember>,
    ) {
        for i in 0..decls.len() {
            let cname = match &decls[i] {
                CppDecl::Class(c) => c.name.clone(),
                _ => continue,
            };
            let qualified = Self::join_path(path, &cname);
            let hits: Vec<usize> = pending
                .iter()
                .enumerate()
                .filter(|(_, p)| p.written == qualified || (p.written == cname && p.path == path))
                .map(|(k, _)| k)
                .collect();
            for k in hits.into_iter().rev() {
                let p = pending.remove(k);
                // `class` 改写成类自己的名字 —— 与类内定义的注入名同一形态
                // (`inject_class_name`), 命名空间前缀由 lower 的 `qualify_name`
                // 在类所在的上下文里补上, 两侧才发同一个符号。
                let member = match p.decl {
                    CppDecl::OperatorFn {
                        op,
                        params,
                        body,
                        ret,
                        is_unary,
                        is_static: _,
                        is_inline,
                        ..
                    } => {
                        // 归回类成员后按「类体内定义」规则处理: 有体即隐式 inline。
                        let vague = inline_of_definition(&body, is_inline);
                        CppDecl::OperatorFn {
                            class: Some(cname.clone()),
                            op,
                            params,
                            body,
                            ret,
                            is_unary,
                            // 成员运算符没有内部链接这一位 (见 parse_operator_fn)。
                            is_static: false,
                            is_inline: vague,
                        }
                    },
                    other => {
                        pending.push(PendingTemplateMember {
                            written: qualified.clone(),
                            written_args: String::new(),
                            path: path.to_string(),
                            decl: other,
                        });
                        continue;
                    },
                };
                let CppDecl::Class(c) = &mut decls[i] else {
                    continue;
                };
                Self::place_member_in_class_body(c, member);
            }
        }
        for d in decls.iter_mut() {
            if let Some((name, body)) = Self::scoped_body_of_mut(d) {
                let child = Self::join_path(path, name.unwrap_or("<anon>"));
                Self::place_out_of_class_operators(body, &child, pending);
            }
        }
    }

    /// 限定名的**归属键**: 剥掉每一段的 template-id 实参表
    /// (`ns::K<T, N>` -> `ns::K`, `V<T>` -> `V`)。
    ///
    /// 与 [`Self::template_owner_qualifier`] 的区别: 那个函数只在「确实带实参表」时
    /// 才返回 Some (用来识别类模板的类外定义), 这里普通类也要能算出一个键。
    /// 实参表里的 `::` (`V<std::string>::f`) 不是段分隔, 所以按尖括号配平跳。
    fn strip_template_args_from_qualifier(class: &str) -> String {
        let mut out = String::with_capacity(class.len());
        let mut depth = 0i32;
        for ch in class.chars() {
            match ch {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ if depth == 0 => out.push(ch),
                _ => {},
            }
        }
        out
    }

    /// 把一条成员定义放进类体: operator 先**替换**类体内同一条 operator 的纯声明,
    /// 其余情况沿用 D11 的「重复定义保留第一份, 否则追加」。
    ///
    /// 为什么 operator 要替换而不是追加: `CppDecl::OperatorFn` 里没有 `is_const`
    /// 字段, sema 的运算符分支也不做 `find_class_member_symbol` 复用 (普通
    /// `MemberFn` 的类外定义会复用类内声明那条符号), 于是「类内声明 + 类外定义」
    /// 追加进去就是两条同符号方法。替换保持了重载对的个数 (const 与非 const
    /// 各占一个声明槽), 又把函数体真正带进类体。
    fn place_member_in_class_body(class: &mut ClassDecl, member: CppDecl) {
        if let CppDecl::OperatorFn {
            op, params, body, ..
        } = &member
        {
            if !body.is_decl {
                if let Some(idx) = class.members.iter().position(|m| {
                    matches!(
                        m,
                        CppDecl::OperatorFn {
                            op: o,
                            params: p,
                            body: b,
                            ..
                        } if o == op && p.len() == params.len() && b.is_decl
                    )
                }) {
                    // 位置也要保住: 虚槽编号按成员声明顺序分配
                    class.members[idx] = member;
                    return;
                }
            }
        }
        if class
            .members
            .iter()
            .any(|m| Self::same_member_def(m, &member))
        {
            return;
        }
        class.members.push(member);
    }

    /// D11 (语义归属): 把**类模板的类外定义**并回它所属主模板的类体。
    ///
    /// 为什么必须在 parser 里做: native 管线在进 sema 之前会用
    /// `filter_template_decls` 把**所有**顶层 `CppDecl::Template` 剔除 (模板本身
    /// 不是实体, 只有实例才是), 一个类模板在声明序列里只对应 `Template{Class}`
    /// 那一条 —— 于是留在原地的 `Template{Ctor}` / `Template{MemberFn}` 这类
    /// 「写在类外的成员定义」实例化时根本看不见, 生成的类只有一张空原型
    /// (实测 `template <class T> V<T>::V() { tag = 11; }` 之后 `V<int> v;` 读回
    /// 的是栈上垃圾)。GCC 的实现口径与此一致: 类外定义挂到所属类的
    /// `decl_chain`/`method_chain` 上, 随类一起单态化 ([temp.spec]/8)。
    ///
    /// 归属匹配按**书写形态** (与 `native.rs::template_entity_name` / 模板注册表
    /// 主键同一约定): 所属限定名的末段是 template-id (`V<T>` / `ns::K<T, N>`) 时,
    /// 剥掉实参表得到主模板名, 再与 `Template{Class}` 的「命名空间路径::类名」
    /// 比对 (同名 `namespace ns {}` 的**多个块**因此能互相看见 —— GCC 头里
    /// 类模板与它的类外定义常常分在两个块里)。命中就把定义搬进那个类体, 并把
    /// `class` 字段改写成类模板自己的名字 (`V`) —— 与类内定义的注入名同一形态,
    /// 实例化时由 `template.rs::substitute_decl` 的 `class_rename` 统一改成实例名。
    /// 找不到主模板 (跨 TU 引用、主模板只有前置声明、多级限定) 时**原样放回**:
    /// 它仍是已解析的声明, 不是 Opaque, 也不许静默丢失。
    ///
    /// 只处理「所属类就是主模板本身」的形态。多级限定 `A<T>::B::f` 的所属类是
    /// 类模板的**嵌套类**, 并回主模板类体会把成员挂到错误的类上, 而嵌套类自身的
    /// 实例化在下游另成一格缺口 (`unknown class type: __dcc_template_A_int::B`,
    /// 方案 D11 登记的剩余项) —— 这里不并回。
    fn attach_out_of_class_template_members(&mut self, decls: &mut Vec<CppDecl>) {
        let mut pending: Vec<PendingTemplateMember> = Vec::new();
        self.take_out_of_class_template_members(decls, "", &mut pending);
        if pending.is_empty() {
            return;
        }
        // D113: **偏特化优先**。先扫一趟, 把书写实参表 pattern 与某个偏特化
        // pattern 相等的类外定义并回**那个偏特化类体** (而非主模板)。C++ 语义:
        // `vec<T, va_heap, vl_ptr>::pop()` 是偏特化 `vec<T, va_heap, vl_ptr>` 的
        // 成员定义, 不属于主模板 `vec<T, A, L>`。不先分拨就会落到下面只认
        // `Template{Class}` (主模板) 的旧路径, 把偏特成员函数体挂错类。
        self.place_out_of_class_partial_template_members(decls, "", &mut pending);
        self.place_out_of_class_template_members(decls, "", &mut pending);
        // 没归属上的定义原样放回声明序列 (它们会被 `filter_template_decls` 当作
        // 普通模板声明剔除, 不影响代码生成, 但**不能凭空消失** —— 否则就成了
        // 方案 §0.2 第 13 项禁止的「静默缺口」)。
        for p in pending.drain(..) {
            decls.push(p.decl);
        }
    }

    /// D113: [`Self::attach_out_of_class_template_members`] 的偏特化优先分拨。
    /// 命中条件: 书写主模板名 (`K` / `ns::K`) 与本偏特化类同名同路径, 且书写
    /// 实参表归一化后**逐段等于**该偏特化的 pattern。命中即从 `pending` 取出,
    /// 把成员定义搬进偏特化类体 (沿用注入名改写与 `place_member_in_class_body`
    /// 去重/追加规则), 不再参与后续主模板分拨。
    fn place_out_of_class_partial_template_members(
        &mut self,
        decls: &mut [CppDecl],
        path: &str,
        pending: &mut Vec<PendingTemplateMember>,
    ) {
        for d in decls.iter_mut() {
            let (cname, qualified, pattern_norm) = match d {
                CppDecl::PartialSpec {
                    pattern_text, decl, ..
                } => match &**decl {
                    CppDecl::Class(c) => (
                        c.name.clone(),
                        Self::join_path(path, &c.name),
                        Self::normalize_pattern(pattern_text),
                    ),
                    _ => continue,
                },
                _ => continue,
            };
            let hits: Vec<usize> = pending
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    let owner_hit =
                        p.written == qualified || (p.written == cname && p.path == path);
                    owner_hit && Self::normalize_pattern(&p.written_args) == pattern_norm
                })
                .map(|(k, _)| k)
                .collect();
            for k in hits.into_iter().rev() {
                let mut p = pending.remove(k);
                let CppDecl::Template { decl: member, .. } = &mut p.decl else {
                    continue;
                };
                match &mut **member {
                    CppDecl::MemberFn { class, .. }
                    | CppDecl::Ctor { class, .. }
                    | CppDecl::Dtor { class, .. } => *class = cname.clone(),
                    CppDecl::OperatorFn { class, .. } => *class = Some(cname.clone()),
                    _ => {},
                }
                let member = std::mem::replace(&mut **member, CppDecl::Empty);
                let CppDecl::PartialSpec { decl, .. } = d else {
                    continue;
                };
                let CppDecl::Class(c) = &mut **decl else {
                    continue;
                };
                Self::place_member_in_class_body(c, member);
            }
        }
        for d in decls.iter_mut() {
            if let Some((name, body)) = Self::scoped_body_of_mut(d) {
                let child = Self::join_path(path, name.unwrap_or("<anon>"));
                self.place_out_of_class_partial_template_members(body, &child, pending);
            }
        }
    }

    /// [`Self::attach_out_of_class_template_members`] 的第一阶段: 从声明序列里
    /// **摘下**所有「限定名带 template-id」的成员定义, 连同其书写归属记下。
    fn take_out_of_class_template_members(
        &mut self,
        decls: &mut Vec<CppDecl>,
        path: &str,
        out: &mut Vec<PendingTemplateMember>,
    ) {
        let mut consumed: Vec<usize> = Vec::new();
        for j in 0..decls.len() {
            let CppDecl::Template { decl, .. } = &decls[j] else {
                continue;
            };
            // M56: `template <typename T, int N> T& V<T, N>::operator[] (int)` ——
            // operator-id 形态与普通成员函数同一归属规则, 只是声明符名换成算符名。
            let class = match &**decl {
                CppDecl::MemberFn { class, .. }
                | CppDecl::Ctor { class, .. }
                | CppDecl::Dtor { class, .. } => class.clone(),
                CppDecl::OperatorFn { class: Some(c), .. } => c.clone(),
                _ => continue,
            };
            if let Some(written) = Self::template_owner_qualifier(&class) {
                out.push(PendingTemplateMember {
                    written,
                    written_args: Self::template_owner_args(&class),
                    path: path.to_string(),
                    decl: decls[j].clone(),
                });
                consumed.push(j);
            }
        }
        for j in consumed.into_iter().rev() {
            decls.remove(j);
        }
        for d in decls.iter_mut() {
            if let Some((name, body)) = Self::scoped_body_of_mut(d) {
                let child = Self::join_path(path, name.unwrap_or("<anon>"));
                self.take_out_of_class_template_members(body, &child, out);
            }
        }
    }

    /// [`Self::attach_out_of_class_template_members`] 的第二阶段: 把摘下的定义放进
    /// 命中的主模板类体; 没命中的留在 `pending` 里由调用点放回。
    fn place_out_of_class_template_members(
        &mut self,
        decls: &mut Vec<CppDecl>,
        path: &str,
        pending: &mut Vec<PendingTemplateMember>,
    ) {
        for i in 0..decls.len() {
            let (cname, qualified) = match &decls[i] {
                CppDecl::Template { decl, .. } => match &**decl {
                    CppDecl::Class(c) => (c.name.clone(), Self::join_path(path, &c.name)),
                    _ => continue,
                },
                _ => continue,
            };
            // 命中判定只有两种写法: 定义写了**限定名** (`ns::K<T>::push`, 写在哪
            // 个作用域都算同一个类), 或写了**短名**且与类模板同处一个命名空间路径。
            // 除此之外一律不猜 (`a::K` 与 `b::K` 是两个类模板)。
            let hits: Vec<usize> = pending
                .iter()
                .enumerate()
                .filter(|(_, p)| p.written == qualified || (p.written == cname && p.path == path))
                .map(|(k, _)| k)
                .collect();
            for k in hits.into_iter().rev() {
                let mut p = pending.remove(k);
                let CppDecl::Template { decl: member, .. } = &mut p.decl else {
                    continue;
                };
                // 类内成员用**注入名** (与 parse_member_decl_with_class 同一约定)
                match &mut **member {
                    CppDecl::MemberFn { class, .. }
                    | CppDecl::Ctor { class, .. }
                    | CppDecl::Dtor { class, .. } => *class = cname.clone(),
                    CppDecl::OperatorFn { class, .. } => *class = Some(cname.clone()),
                    _ => {},
                }
                let member = std::mem::replace(&mut **member, CppDecl::Empty);
                let CppDecl::Template { decl, .. } = &mut decls[i] else {
                    continue;
                };
                let CppDecl::Class(c) = &mut **decl else {
                    continue;
                };
                Self::place_member_in_class_body(c, member);
            }
        }
        for d in decls.iter_mut() {
            if let Some((name, body)) = Self::scoped_body_of_mut(d) {
                let child = Self::join_path(path, name.unwrap_or("<anon>"));
                self.place_out_of_class_template_members(body, &child, pending);
            }
        }
    }

    /// 声明的**带作用域子体** (命名空间 / inline namespace / export 块)。
    /// 返回 `(名字, 子体)`; 匿名命名空间的名字是 `None`。
    fn scoped_body_of_mut(d: &mut CppDecl) -> Option<(Option<&str>, &mut Vec<CppDecl>)> {
        match d {
            CppDecl::Namespace { name, body } => Some((name.as_deref(), body)),
            CppDecl::InlineNamespace { name, body } => Some((name.as_deref(), body)),
            CppDecl::ExportBlock(body) => Some((None, body)),
            _ => None,
        }
    }

    /// 命名空间路径拼接 (`""` + `"ns"` = `"ns"`, `"ns"` + `"K"` = `"ns::K"`)。
    fn join_path(path: &str, name: &str) -> String {
        if path.is_empty() {
            name.to_string()
        } else {
            format!("{path}::{name}")
        }
    }

    /// 两条成员定义是否「同 kind + 同名 + 都带函数体」—— 用于类外定义的重复登记。
    fn same_member_def(a: &CppDecl, b: &CppDecl) -> bool {
        let key = |d: &CppDecl| -> Option<(u8, String, bool)> {
            match d {
                CppDecl::MemberFn { name, body, .. } => Some((0, name.clone(), !body.is_decl)),
                CppDecl::Ctor { body, .. } => Some((1, String::new(), !body.is_decl)),
                CppDecl::Dtor { body, .. } => Some((2, String::new(), !body.is_decl)),
                _ => None,
            }
        };
        match (key(a), key(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
    }

    /// 限定名 (`V<T>` / `ns::K<T, N>` / `V<std::string>`) 的末段是否是 template-id;
    /// 是则返回**剥掉实参表后的书写名** (`V` / `ns::K`), 供归属匹配。
    ///
    /// 实参表必须是这条限定名的**结尾** —— 其后还有 `::` 段就说明所属类是主模板
    /// 的嵌套类 (`A<T>::B`), 不属于本函数的归属范围 (见
    /// [`Self::attach_out_of_class_template_members`])。实参表内部出现的 `::`
    /// (`V<std::string>`) 不是段分隔, 所以要配平扫描而不是直接 `contains`。
    fn template_owner_qualifier(class: &str) -> Option<String> {
        let lt = class.find('<')?;
        let mut depth = 0i32;
        let mut end = class.len();
        for (offset, ch) in class[lt..].char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = lt + offset + 1;
                        break;
                    }
                },
                _ => {},
            }
        }
        if depth != 0 || !class[end..].trim().is_empty() {
            return None;
        }
        Some(class[..lt].to_string())
    }

    /// 限定名 (`vec<T, va_heap, vl_ptr>`) 里**最外层 `<>` 之间的实参表文本** (不含
    /// 首尾尖括号)。与 [`Self::template_owner_qualifier`] 同标准配平扫描; 名字不带
    /// template-id (普通主模板 / 非限定) 时返回空串。供 D113 区分归属。
    fn template_owner_args(class: &str) -> String {
        let lt = match class.find('<') {
            Some(i) => i,
            None => return String::new(),
        };
        let mut depth = 0i32;
        let mut end = class.len();
        for (offset, ch) in class[lt..].char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = lt + offset;
                        break;
                    }
                },
                _ => {},
            }
        }
        // `end` 指向收尾 `>` 之前; 取 `<`+1 .. end 即内层实参表文本。
        class[lt + 1..end].to_string()
    }

    /// D113: 把一个实参列表文本按**顶层逗号**切分、逐段 trim、重组为 `a,b,c`
    /// 形式, 用于比较书写实参表与偏特化 pattern 是否同一列表 (容忍 `>>`/空格/
    /// 逗号周围差异)。尖括号内的逗号 (`V<std::string, int>`) 不是段分隔, 按尖括号配平跳。
    fn normalize_pattern(s: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut depth = 0i32;
        for ch in s.chars() {
            match ch {
                '<' => {
                    depth += 1;
                    cur.push(ch);
                },
                '>' => {
                    depth = depth.saturating_sub(1);
                    cur.push(ch);
                },
                ',' if depth == 0 => {
                    parts.push(cur.trim().to_string());
                    cur = String::new();
                },
                _ => cur.push(ch),
            }
        }
        let last = cur.trim().to_string();
        if !last.is_empty() || s.trim().is_empty() {
            parts.push(last);
        }
        parts.retain(|p| !p.is_empty());
        parts.join(",")
    }

    /// 跳过 token 直到下一个顶层声明起点 (';' 或匹配所有括号后)
    fn skip_to_next_toplevel(&mut self) {
        let mut depth = 0i32;
        while let Some(tok) = &self.peek {
            match tok {
                CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }) if depth <= 0 => {
                    self.bump();
                    return;
                },
                CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) => {
                    depth += 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                }) => {
                    if depth > 0 {
                        depth -= 1;
                    }
                    self.bump();
                    if depth <= 0 {
                        return;
                    }
                },
                _ => {
                    self.bump();
                },
            }
        }
    }

    /// M30.2: `struct/union [Name]` 后是否是聚合定义/前向/继承形态
    /// (`{` / `:` / `;`)；`struct tm *gmtime(...)` 等类型使用形态返回
    /// false，交由函数/变量声明解析。
    fn aggr_looks_like_def(&self) -> bool {
        match self.peek_token_at(1) {
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace | TokKind::Colon | TokKind::Semi,
                ..
            })) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) => matches!(
                self.peek_token_at(2),
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace | TokKind::Colon | TokKind::Semi,
                    ..
                }))
            ),
            _ => false,
        }
    }

    /// D32: 当前位置是否是「内联聚合定义」开头 (首 token 为 `struct`/`union`
    /// 关键字 (KwStruct/KwUnion 或裸 Ident 文本) 且其后跟 `{`/`:`/`;`/`tag{`)。
    /// 用于在全局变量路径上拦截 `static struct {..} name[..] = {..};` 形态。
    fn at_inline_aggr_def(&self) -> bool {
        let is_kw = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct | TokKind::KwUnion,
                ..
            }))
        );
        let is_ident_aggr = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) if text == "struct" || text == "union"
        );
        (is_kw || is_ident_aggr) && self.aggr_looks_like_def()
    }

    /// M30.2: 跳过 token 直到**这一条**成员声明结束.
    /// 用于类/结构体成员解析失败时的容错恢复.
    ///
    /// D221: 结束边界是声明本身的终止符, 按 [class.mem]/1 的两种成员形态取先到者:
    /// **无体声明**止于 `;`, **带函数体的定义**止于闭合其最外层 `{…}` 的 `}`
    /// (之后可以跟一个 C++11 允许的空声明符 `;`, 一并消费)。旧实现只有前者一条,
    /// 于是任何**带函数体**的成员解析失败都会越过自己的 `}`, 把紧随其后的
    /// **下一条**成员声明一起吞掉: 一条降级变成两条, 后续诊断指向错误的成员
    /// (实测 `operator machine_mode () const {…}` 失败时连带丢掉下一个
    /// `static bool includes_p (…)` 的注册, 让根因定位绕了整圈)。
    fn skip_to_member_end(&mut self) {
        let mut depth = 0i32;
        // 是否在声明的最外层 (`depth == 0`) 打开过一个 `{…}` 体
        let mut body_opened_at_zero = false;
        while let Some(tok) = &self.peek {
            match tok {
                CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }) if depth <= 0 => {
                    self.bump();
                    return;
                },
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                }) if depth <= 0 => {
                    // 不消耗 `}`, 留给外层循环
                    return;
                },
                CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }) => {
                    if depth == 0 {
                        body_opened_at_zero = true;
                    }
                    depth += 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) => {
                    depth += 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                }) => {
                    if depth > 0 {
                        depth -= 1;
                    }
                    self.bump();
                    if depth == 0 && body_opened_at_zero {
                        // 成员自己的函数体/花括号初值表闭合 = 声明结束
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Semi,
                                ..
                            }))
                        ) {
                            self.bump();
                        }
                        return;
                    }
                },
                _ => {
                    self.bump();
                },
            }
        }
    }

    /// 跳过 token 直到语句边界 (`;` 或平衡括号后).
    /// 用于 parse_body 容错恢复: 单条语句解析失败时, 跳过该语句
    /// 继续解析后续语句, 保持花括号配对完整.
    /// 与 skip_to_member_end 类似但不消耗结尾 token,
    /// 且不跳过未平衡的 `}` (留给外层 parse_body 循环).
    fn skip_to_stmt_boundary(&mut self) {
        let mut depth = 0i32;
        while let Some(tok) = &self.peek {
            match tok {
                // 分号且不在嵌套内 → 语句结束, 消耗分号
                CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }) if depth <= 0 => {
                    self.bump();
                    return;
                },
                // 花括号闭合且不在嵌套内 → 留给外层循环
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                }) if depth <= 0 => {
                    return;
                },
                // 嵌套开始
                CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) => {
                    depth += 1;
                    self.bump();
                },
                // 嵌套结束
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                })
                | CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                }) => {
                    if depth > 0 {
                        depth -= 1;
                        self.bump();
                    } else {
                        // 未平衡的 `}` → 不消耗, 留给外层
                        return;
                    }
                },
                _ => {
                    self.bump();
                },
            }
        }
    }

    /// 解析**恰好一条**声明的入口 (调用点必须能容纳单个声明).
    ///
    /// 带 init-declarator 列表的声明 (`int a = 0, b = 1;`) 会展开成多个
    /// `CppDecl`, 这类形态在本入口会报错 —— 需要多声明的位置
    /// (顶层 / namespace 体 / export 块 / 类体) 请用 [`Self::parse_decl_list`]。
    ///
    /// 本入口目前只服务 `extern template <declaration>`: 变量/函数的显式实例化
    /// 按 [temp.explicit] 只能带一个 **decl-id**, 所以「一条声明多个
    /// init-declarator」在该位置本就是非法代码 (g++ 对
    /// `extern template int gv<int>, gv2<int>;` 同样报 "expected ';' before ','"),
    /// 这里报错不会拒掉任何合法代码。
    fn parse_decl(&mut self) -> Result<CppDecl, CppParseError> {
        let mut decls = self.parse_decl_list()?;
        if decls.len() == 1 {
            return Ok(decls.pop().expect("长度为 1 的列表弹出后必有余元素"));
        }
        Err(CppParseError::Unsupported(
            "multiple declarators in a single-declaration context",
            self.span(),
        ))
    }

    /// 解析一条声明 = decl-specifier-seq + init-declarator-list.
    ///
    /// 文法里只有**变量声明**这一形带头带 init-declarator 列表, 故列表长度 > 1
    /// 只可能发生在 `CppDecl::GlobalVar` (及类内成员变量) 分支: 一条声明
    /// `int a = 0, b = 1;` 按声明符展开成 N 个 `CppDecl`, 与 C 前端
    /// (`src/parser.rs::parse_decl` 返回 `Vec<Decl>`) 保持同一形状。
    /// 其余形态 (函数 / class / 模板 / namespace / using / module ...) 都是单元素。
    fn parse_decl_list(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // M54: 一条**新**声明从干净的说明符状态开始 —— 上一跳残留的
        // `constexpr` 不能泄到不相关的声明上 (否则一个标量会被当成常量池登记,
        // 给出错的数组维度 / 初值). 同一跳内的内部递归走
        // [`Self::parse_decl_list_carrying_spec`], 说明符因此得以保留.
        self.pending_decl_spec = PendingDeclSpec::default();
        // D68: 声明开头可先于 `static`/类型/函数名挂 GNU/C++ 属性
        // (`__attribute__((...)) static bool f(){...}` / `[[...]] class C{}`);
        // 先跳过属性前缀, 再走正常 decl-specifier 分流。详见
        // [`Self::skip_leading_attributes`]。
        self.skip_leading_attributes();
        self.parse_decl_list_carrying_spec()
    }

    /// M54: [`Self::parse_decl_list`] 的实现体 —— 不清除
    /// [`CppParser::pending_decl_spec`], 供需要回到**同一条**声明剩余
    /// decl-specifier (`constexpr` / `extern` 之后继续解析同一跳) 时使用.
    fn parse_decl_list_carrying_spec(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // typedef <type> <name>; (M11 stdlib: 解析为 no-op 占位)
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwTypedef,
                ..
            }))
        ) {
            return self.parse_typedef_decl();
        }
        // M54: `static_assert (...)` 必须先于「Ident 开头 => 函数」的分流收掉:
        // 它在词法层只是普通标识符, 落到 parse_free_fn 会失败并降级成 Opaque.
        if self.at_static_assert_decl() {
            return self.parse_static_assert_decl();
        }
        // 模板声明 (M8: 简化为占位)
        if self.at(CppKw::Template) {
            return self.parse_template_decl(false);
        }
        // 命名空间 (M8) —— 含 [namespace.rat] **inline namespace**
        // (`inline namespace N { }`, libstdc++ `c++config.h` 的
        // `inline namespace __cxx11 __attribute__((__abi_tag__("cxx11"))) { }`,
        // 随 libcpp `errors.ii` 展开进真实语料)。[`Self::parse_namespace_decl`] 本已
        // 消费前导 `inline`(见 :5457)并产出 `CppDecl::InlineNamespace`, 唯顶层分流此前
        // 只看 `peek == Namespace`, 使以 `inline` 开头的 inline-namespace 落进 decl-
        // specifier 路降级 `Opaque`。命名空间体成员循环同样走 [`Self::parse_decl_list`],
        // 故本处一改同时覆盖嵌套 `namespace std { inline namespace ... }`。
        // 只在 `inline` 紧跟 `namespace` 时才抢这条路: `inline` 作函数 decl-specifier
        // (`inline void f(){}`) 的行为逐字不变。
        if self.at(CppKw::Namespace)
            || (self.at(CppKw::Inline)
                && matches!(self.peek_token_at(1), Some(CppTok::Kw(CppKw::Namespace, _))))
        {
            return Ok(vec![self.parse_namespace_decl()?]);
        }
        // using 声明 (M8)
        if self.at(CppKw::Using) {
            return Ok(vec![self.parse_using_decl()?]);
        }
        // C++20 module / export module (M9: 占位)
        if self.at(CppKw::Module) {
            return Ok(vec![self.parse_module_decl()?]);
        }
        // C++20 import (M9: 占位)
        if self.at(CppKw::Import) {
            return Ok(vec![self.parse_import_decl()?]);
        }
        // C++20 export { ... } (M9: 占位)
        if self.at(CppKw::Export) {
            return self.parse_export_decl();
        }
        // M18.0: enum (含 scoped enum class) 定义/opaque 声明。
        // 仅当 enum 后紧跟 `{` / `;` / `:` (带底层类型) 时才是定义形态；
        // `enum E foo()` / `extern enum E foo()` 里的 enum 是 **elaborated
        // type specifier** ([dcl.type.elab]) 作为返回类型，必须落到下面的
        // `is_type_kw_or_spec` 分支 (那里 KwEnum 已在合法 type-start 集里)，
        // 否则 cpplib.h 的 `extern enum cpp_token_fld_kind cpp_token_val_index
        // (const cpp_token *tok);` 会被误当 enum 定义处理失败→降级 Opaque。
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            }))
        ) {
            let mut k = 1usize;
            let t = self.peek_token_at(k);
            if matches!(
                t,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwStruct,
                    ..
                }))
            ) || matches!(t, Some(CppTok::Kw(CppKw::Class, _)))
            {
                k += 1;
            }
            if matches!(
                self.peek_token_at(k),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                k += 1;
            }
            if matches!(
                self.peek_token_at(k),
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace | TokKind::Semi | TokKind::Colon,
                    ..
                }))
            ) {
                return Ok(vec![self.parse_enum_decl()?]);
            }
        }
        // C++20 concept (M9: 占位, 仅顶层)
        if self.at(CppKw::Concept) {
            return Ok(vec![self.parse_concept_decl()?]);
        }
        // extern "C" 链接规范 ([lex.phases]/[basic.link]: 块形态与单声明形态)
        if self.at_linkage_spec() {
            return self.parse_linkage_spec();
        }
        // M30.2: `extern` 链接性说明 + 普通声明 (`extern void f(...);`,
        // `extern T g;`) - 无 "C" 字面量时跳过 extern, 按普通声明解析.
        // G10: 特殊处理 `extern template ...;`
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwExtern,
                ..
            }))
        ) {
            self.bump(); // consume 'extern'
                         // Check for 'template'
            if matches!(self.peek_token_at(0), Some(CppTok::Kw(CppKw::Template, ..))) {
                return Ok(vec![self.parse_extern_template_decl()?]);
            } else {
                return self.parse_decl_list_carrying_spec();
            }
        }
        // C++20: `constinit` / `consteval` / `constexpr` 说明符
        // 语法上对后续解析是噪声 (跳过后按普通声明解析), 但它们携带两条
        // **必须留住**的语义: 对象 ⇒ 常量性 (可进整型常量池), 函数 ⇒
        // 可编译期求值 (可进 constexpr 函数表). 因此记到
        // [`CppParser::pending_constexpr_spec`] 再交给终端解析函数消费.
        for (kw, spec) in &[
            (CppKw::Constinit, ConstexprSpec::Constinit),
            (CppKw::Consteval, ConstexprSpec::Consteval),
            (CppKw::Constexpr, ConstexprSpec::Constexpr),
        ] {
            if self.at(*kw) {
                self.bump();
                self.pending_decl_spec.constexpr = Some(*spec);
                return self.parse_decl_list_carrying_spec();
            }
        }
        // M54: 说明符可以任意顺序交错 (`static constexpr int N = 5;` /
        // `constexpr static int M = 6;`)。已经进入 constexpr 剥离状态时,
        // 同一条声明里的 `static` / `const` 也得在本跳吃掉 (否则会撞上
        // 不认识它们的类型解析器), 并把存储期信息一并带到终端。
        if self.pending_decl_spec.constexpr.is_some() {
            let mut consumed = false;
            while self.pending_decl_spec.constexpr.is_some() {
                if self.at(CppKw::Static) {
                    self.pending_decl_spec.is_static = true;
                } else if self.at(CppKw::Const) {
                    self.pending_decl_spec.is_const = true;
                } else if self.at(CppKw::Volatile) {
                    // volatile 无语义影响 (下游按普通限定处理), 直接吐掉
                    self.bump();
                    consumed = true;
                    continue;
                } else {
                    break;
                }
                self.bump();
                consumed = true;
            }
            if consumed {
                return self.parse_decl_list_carrying_spec();
            }
        }
        // M30.2: `__extension__` GNU 前缀 - 无语义, 跳过后按普通声明
        // 解析 (`__extension__ typedef struct {...} lldiv_t;` 等).
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "__extension__" {
                self.bump();
                return self.parse_decl_list();
            }
        }
        // class / struct Name (M8: 可继承)
        // M30.2: `class Name *fn()` / `class Name var` 是 elaborated type
        // 说明符 (函数声明/变量声明), 不是类定义. 只有 `class Name {` /
        // `class Name :` / `class Name ;` 才是类定义/前向声明.
        if self.at(CppKw::Class) {
            let is_def = match self.peek_token_at(1) {
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace | TokKind::Colon | TokKind::Semi,
                    ..
                })) => true,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => matches!(
                    self.peek_token_at(2),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace | TokKind::Colon | TokKind::Semi,
                        ..
                    }))
                ),
                _ => false,
            };
            if is_def {
                return Ok(vec![self.parse_class_decl()?]);
            }
            // elaborated type: fall through 到 free fn / global var
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "struct" {
                if self.aggr_looks_like_def() {
                    return self.emit_top_aggr(false);
                }
                self.bump();
            }
        }
        // `struct` 作为 C 关键字直接出现 (dcc C lexer 把 struct 标为 KwStruct)
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct,
                ..
            }))
        ) && self.aggr_looks_like_def()
        {
            return self.emit_top_aggr(false);
        }
        // M30.2: 顶层 union 定义 (`union U { ... };`) - 复用聚合解析,
        // is_union 标记 lower 发射 union 关键字. 之前 KwUnion 只在类型
        // 关键字列表里走变量声明回退, 遇 `{` 直接 declaration form 错误.
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnion,
                ..
            }))
        ) && self.aggr_looks_like_def()
        {
            return self.emit_top_aggr(true);
        }
        // 运算符重载: Type operator op ( ... )
        if self.is_operator_fn_start() {
            return Ok(vec![self.parse_operator_fn()?]);
        }
        // D201-B: `decltype(auto) f(...) { ... }` —— 推导返回类型的函数。
        // 顶层分流的「函数 vs 变量」前瞻靠 `is_type_kw_or_spec` 进入, 那个 token
        // 集合不含 `CppKw::Decltype`, 故整条声明既不像函数也不像变量, 落到
        // `parse_global_var_decl` 失败后由顶层容错降级 `CppDecl::Opaque`, sema 硬报
        // `unsupported opaque declaration: (auto) g`。这里只在**确证是函数声明符**
        // 时抢一条路 (`at_decltype_auto_fn_start`), `decltype(auto) x = 5;` 的变量
        // 形态判据不成立、路径逐字不变, 仍由 parse_global_var_decl 处理。
        if self.at_decltype_auto_fn_start() {
            return self.parse_free_fn();
        }
        // M18.0: 顶层限定名返回类型的自由函数 `views::filter_view f()` /
        // `inline std::ranges::filter_view f()` / `::std::foo f()`.
        if self.is_qualified_return_fn() {
            return self.parse_free_fn();
        }
        // 顶层: 全局函数 (返回类型 + 名 + 形参)
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            ..
        })) = &self.peek
        {
            return self.parse_free_fn();
        }
        // M9: 顶层声明以类型关键字开头 (`void f()`, `int g(int)`)
        // M11 stdlib: 支持返回类型带指针/引用, 如 `char* strcpy(char* dst, ...)`
        // 同时支持 C++ 关键字 (CppTok::Kw) 与 C 关键字 (CppTok::C)
        let is_type_kw_or_spec = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwVoid
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwInt128
                    | TokKind::KwUInt128
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
                    | TokKind::KwConst
                    | TokKind::KwVolatile
                    | TokKind::KwStatic
                    | TokKind::KwInline
                    | TokKind::KwBool
                    | TokKind::KwAuto
                    | TokKind::KwAtomic
                    | TokKind::KwRestrict,
                ..
            }))
        ) || matches!(
            &self.peek,
            Some(CppTok::Kw(
                CppKw::Inline
                    | CppKw::Static
                    | CppKw::Const
                    | CppKw::Volatile
                    | CppKw::Class
                    // M55: `typename` 消歧义前缀开头的声明 (`typename enable_if<..>::type
                    // f(T)`) 与限定类型同形, 必须一起进入「函数 vs 变量」前瞻分流;
                    // 否则既不命中 Ident 分支也不命中类型关键字分支, 整条降级 Opaque.
                    | CppKw::Typename,
                _
            ))
        );
        if is_type_kw_or_spec {
            // 区分: 顶层是自由函数 vs 顶层是带类型的变量声明
            // 跳过类型后所有可能的指针/引用修饰, 找到 ident 名字, 然后看是不是 `(`.
            let mut j = 1;
            // 跳过 const/volatile
            while matches!(
                self.peek_token_at(j),
                Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _))
            ) {
                j += 1;
            }
            // 跳过额外的类型关键字 (例: `inline void*` 中的 void, `long long`,
            // `unsigned char` 等) 或 typedef 标识符 (例: `FILE*`, `size_t`)
            while let Some(tok) = self.peek_token_at(j) {
                // C++ 关键字: inline, static, const, volatile, class
                if let CppTok::Kw(k, _) = &tok {
                    if matches!(
                        k,
                        CppKw::Inline
                            | CppKw::Static
                            | CppKw::Const
                            | CppKw::Volatile
                            | CppKw::Typename
                            // D165: 前导存储说明符(`inline` / `static`)之后的
                            // `constexpr` / `constinit` / `consteval` 也必须被「函数 vs
                            // 变量」前瞻跳过, 否则前瞻停在 `constexpr`(非 Ident)上、
                            // name_pos 落错位置, 既不像函数(`(` 在其后二格)也不落函数
                            // 指针 → 误路由到 `parse_global_var_decl`, 函数声明符的 `(`
                            // 使 `finish_global_var` 失败 → 整条降级 `Opaque`(sema 硬报
                            // `unsupported opaque declaration`)。真实触发源 libstdc++
                            // `c++config.h`/`std_abs.h` 的 `inline constexpr double
                            // abs(double)`(errors.ii line 3336)。裸 `constexpr fn` 走
                            // :4179 的剥离循环(peek 恰为 Constexpr 才触发)、`extern
                            // constexpr fn` 走 :4159 extern 路, 都不经过本前瞻; 唯「先
                            // `inline`/`static` 后 `constexpr`」漏网。前瞻只 peek 不 bump,
                            // 交回 `parse_free_fn` 后由其自身说明符循环消费 `inline`/`static`
                            // ＋ `constexpr`(at_constexpr_spec)并留住语义, 故本站零新语义。
                            | CppKw::Constexpr
                            | CppKw::Constinit
                            | CppKw::Consteval
                    ) {
                        j += 1;
                        continue;
                    }
                    // M30.2: elaborated type `class Name` 在返回类型位置
                    // (`class mkdeps *cpp_get_deps(...)`).
                    if matches!(k, CppKw::Class) {
                        j += 1;
                        // 吞类名标识符
                        if matches!(
                            self.peek_token_at(j),
                            Some(CppTok::C(Tok {
                                kind: TokKind::Ident,
                                ..
                            }))
                        ) {
                            j += 1;
                        }
                        continue;
                    }
                }
                // C 关键字: void, int, char, ...
                if let CppTok::C(t) = &tok {
                    if matches!(
                        t.kind,
                        TokKind::KwVoid
                            | TokKind::KwInt
                            | TokKind::KwChar
                            | TokKind::KwShort
                            | TokKind::KwLong
                            | TokKind::KwFloat
                            | TokKind::KwDouble
                            | TokKind::KwSigned
                            | TokKind::KwUnsigned
                            | TokKind::KwInt128
                            | TokKind::KwUInt128
                            | TokKind::KwInline
                            | TokKind::KwBool
                    ) {
                        j += 1;
                        continue;
                    }
                    // M30.2: elaborated type `struct S` / `union U` / `enum E`
                    // 在返回类型位置 (如 `const struct line_map *fn(...)`).
                    // 吞关键字 + 后续标识符 (类型名).
                    if matches!(t.kind, TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum) {
                        j += 1;
                        // 吞可选的类型名标识符
                        if matches!(
                            self.peek_token_at(j),
                            Some(CppTok::C(Tok {
                                kind: TokKind::Ident,
                                ..
                            }))
                        ) {
                            j += 1;
                        }
                        continue;
                    }
                }
                // typedef / 用户类型 ident: 仅当后面紧跟 `*` / `&` / 另一个 ident
                // 或模板实参 `<...>` 时认为是类型 (例: `FILE*`, `size_t f`, `MyType&`, `Holder<int> f`).
                if let CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }) = &tok
                {
                    let next = self.peek_token_at(j + 1);
                    // D110: 当前 Ident 紧跟 `::` 说明它是 nested-name-specifier 的一段
                    // (限定类型前缀, 如 `typename ns::X::result_type f()` 的 `ns`/`X`,
                    // 或真实 `bit_not` 的 `typename wi::binary_traits<T,T>::result_type`
                    // 里的 `wi`), 绝非返回类型后的 declarator 名。跳过本段 Ident, 下一轮
                    // 循环由下面的 ColonColon 分支吞掉 `::`。缺此步时前瞻停在首段 `ns`,
                    // name_pos 落在 `ns` 上、其后是 `::` 非 `(`, 整条既不像函数也不像变量,
                    // 顶层容错降级 `CppDecl::Opaque` → sema 硬报 `unsupported opaque
                    // declaration` (generator top-1 `bit_not`, 24 枚)。`typename` 前缀使本条
                    // 目进入 is_type_kw_or_spec 分流, 而裸 `ns::Y f()` 走 is_qualified_return_fn
                    // 另一路径 (本就正常), 故此前只在 `typename` 限定返回类型上暴露。
                    if matches!(next, Some(CppTok::ColonColon(_))) {
                        // D110-Major (CodeReview): 本段 Ident 起头的限定链若其实是「类外 /
                        // 命名空间限定的静态数据成员定义」(`int Foo::bar = 0;` / `int ns::x = 5;`),
                        // 必须像 D11 template-id 分支那样**停在首段**、把 name_pos 留给首段供
                        // `is_qualified_fn` (looks_like_out_of_class_*) 认出后交回 parse_free_fn;
                        // 否则游标越过整条链落到末段名 `bar`/`x`, 两个 looks_like_out_of_class_*
                        // 都认不出、整条既不像函数也不落变量 → 反被降级 Opaque (把修法
                        // 要消除的症状同源反向引入)。`typename` 限定返回函数 (bit_not) 首段非
                        // 类外定义链、两个谓词均为 false, 故不误伤本站正向修复。
                        if self.looks_like_out_of_class_def(j)
                            || self.looks_like_out_of_class_var_def(j)
                        {
                            break;
                        }
                        j += 1;
                        continue;
                    }
                    if matches!(
                        next,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Star | TokKind::Amp,
                            ..
                        })) | Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) {
                        j += 1;
                        continue;
                    }
                    // M26: `Holder<int>` 模板类型 (跳过后再验证是函数名)
                    if matches!(
                        next,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Lt,
                            ..
                        }))
                    ) {
                        if let Some(after) = self.skip_template_args_at(j + 1) {
                            // D11: `int V<T>::cnt = 0;` —— template-id 之后还有 `::`,
                            // 而那条限定链的末尾是 `=` / `,` / `;` (不是 `(`), 说明
                            // `V<T>` 是**嵌套名说明符**而不是返回类型: 前瞻必须停在
                            // 首段, 否则 name_pos 会落到 `cnt` 上, 两个
                            // `looks_like_out_of_class_*` 都看不到那条链, 声明既不像
                            // 函数也不像变量, 整条降级成 Opaque。
                            // `A<int>::type x;` 这类「限定类型 + 变量名」的链尾是
                            // ident, 不满足这里的判据, 仍按类型跳过。
                            //
                            // D211: 同一条规则**以前只覆盖静态数据成员定义**那一种链尾
                            // (`=` / `,` / `;`), 漏了函数形态 —— 而类模板的**类外析构定义**
                            // `inline storage<N>::~storage ()` 正是函数形态: 游标越过
                            // `V<T>` 与 `::` 后撞上 `~`, 循环 break 时 name_pos 落在 `~` 上,
                            // 而 [`Self::qualified_chain_ends_with`] 要求 name_pos 是 Ident
                            // ⇒ `is_name_ident` 为假 ⇒ 两个分类器都看不到那条链 ⇒
                            // 「declaration form」⇒ 顶层容错把**整条析构定义**吞成 Opaque。
                            // [class.dtor]/1 + [dcl.fct.def.general]/1: 链接尾部的 `~Name`
                            // 只可能是声明符, 类型里不存在 `A::~B` 这种拼写, 所以停首段
                            // 是**无条件安全**的; 与上面 D110 (链首是裸 Ident 时已经这么判)
                            // 同一条谓词、同一个真源, 不新增第四条分流。
                            // 实测挡住 25/26 只 generator TU 与几乎全部 gcc/cp、gcc/c TU:
                            // GCC `gcc/wide-int.h:1573`
                            // `template <int N> inline widest_int_storage<N>::~widest_int_storage ()`。
                            if matches!(self.peek_token_at(after), Some(CppTok::ColonColon(_)))
                                && (self.looks_like_out_of_class_var_def(j)
                                    || self.looks_like_out_of_class_def(j))
                            {
                                break;
                            }
                            j = after;
                            continue;
                        }
                    }
                }
                // M55: nested-name-specifier 的 `::` 分隔符 —— 跳过它继续看后一段
                // (`typename A::B::type f()` / `A<int>::type f()` 等多段限定名);
                // 不跳则前瞻停在首段, 将类型误判为函数名。
                if matches!(tok, CppTok::ColonColon(_)) {
                    j += 1;
                    continue;
                }
                break;
            }
            // 跳过 * 和 &
            loop {
                while matches!(
                    self.peek_token_at(j),
                    Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _))
                ) {
                    j += 1;
                }
                if matches!(
                    self.peek_token_at(j),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star | TokKind::Amp,
                        ..
                    }))
                ) {
                    j += 1;
                } else {
                    break;
                }
            }
            let name_pos = j;
            let name_tok = self.peek_token_at(name_pos);
            let is_name_ident = matches!(
                name_tok,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            );
            // M30.2: 类外成员定义 `Ret Class::method(` / `Ret C::~C(` -
            // 名字段为 `Ident (:: [~] Ident)+ (` (析构中间带 ~)。
            // D11: 同一条文法链的**静态数据成员定义**形态 (`int V<T>::cnt = 0;`)
            // 链尾不是 `(` 而是 `=` / `,` / `;`, 也必须交回 parse_free_fn ——
            // 它先按限定链走到 `::`, 再由 out-of-class 收尾区分两者。
            let is_qualified_fn = is_name_ident
                && (self.looks_like_out_of_class_def(name_pos)
                    || self.looks_like_out_of_class_var_def(name_pos));
            let is_fn = (is_name_ident
                && matches!(
                    self.peek_token_at(name_pos + 1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ))
                || is_qualified_fn;
            if is_fn {
                return self.parse_free_fn();
            }
            // 函数指针 declarator `ret (*name)(params)` (全局): 返回类型后紧接
            // `(` 再接 `*` —— 与 `int f(int)` (Ident 再接 `(`) 互斥, 不会误伤
            // 函数声明。`is_name_ident` 此时为 false (declarator 名被括号包围)。
            let is_fnptr_global = !is_name_ident
                && matches!(
                    name_tok,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                )
                && matches!(
                    self.peek_token_at(name_pos + 1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                );
            if is_fnptr_global {
                return self.parse_global_fnptr_decl();
            }
            if self.is_operator_fn_start() {
                return Ok(vec![self.parse_operator_fn()?]);
            }
        }
        // M30: 类型关键字起始的全局变量声明 `int g = 5;` /
        // `static unsigned long h = 7;`. 之前直接 Unsupported → 整个
        // 文件降级 strip-keywords 模式; 现在显式解析 (失败仍报原错).
        {
            let saved_lex = self.lex.clone();
            let saved_peek = self.peek.clone();
            match self.parse_global_var_decl() {
                Ok(v) => return Ok(v),
                Err(_) => {
                    self.lex = saved_lex;
                    self.peek = saved_peek;
                },
            }
        }
        Err(CppParseError::Unsupported("declaration form", self.span()))
    }

    /// 扫描**已消费 `<` 之后**的 template-id 实参表, 返回其实参列表的**拼写文本**
    /// (未包含首尾尖括号, 已 trim)。调用点必须保证当前 token 是 `<`。
    ///
    /// 两条文法事实 (与原偏特化内联实现逐字一致, 只是被类外模板成员定义复用):
    ///   1. [temp.spec.partial]/1 的 pattern 是一个**实参列表**, 其中的实参
    ///      本身可以是嵌套 template-id (`has_value_type<T, void_t<typename
    ///      T::value_type>>`, 即 `void_t` 检测惯用法), 所以这里必须按尖括号
    ///      配平扫描。[temp.names]/4: C++11 起 template-id 收尾的 `>` 紧跟另一个
    ///      `>` 时**永不**按移位运算符切词, 故词法器发出来的单个 `>>`
    ///      (Shr) token 在此表示**两层** template-id 各自闭合。若只 `depth -= 1`,
    ///      内层闭合被吞掉, 扫描一路跑到文件尾, 整条声明冒泡到顶层容错降级成
    ///      `CppDecl::Opaque`, sema 随即硬报 `unsupported opaque declaration` ——
    ///      这就是 `tests/fixtures/cpp/enhanced_sfinae.cpp` 第 70-71 行
    ///      (`struct has_value_type<T, void_t<typename T::value_type>>`) 的真实卡点。
    ///   2. 括号内的 `>` 是普通运算符/嵌套实参, 不参与**本层** template-id
    ///      配平: [temp.res] 里 `(1 >> 2)` / `sizeof(int) == 4` 这类带括号
    ///      的非类型实参必须原样收进 pattern, 否则 `>>` 会提前收尾。
    ///      与 [`Self::looks_like_template_args_after_lt`] 的 `paren`
    ///      计数同一口径。
    ///   3. 其余 token 一律取其**拼写** (`tok_text`) 而不是 Debug 文本:
    ///      Debug 会把 `typename` 打成 `Kw(Typename, 123)` 这种带逗号的
    ///      串, 直接污染按 `split(',')` 约定使用的实参列表文本。
    fn scan_template_args_text_after_lt(&mut self) -> String {
        self.bump(); // <
        let mut pattern_text = String::new();
        let mut depth: i32 = 1;
        let mut paren: i32 = 0;
        while depth > 0 {
            let t = self.bump();
            let Some(t) = t else { break };
            // 本 token 贡献几个 `>` 闭合 (0 = 非闭合 token)
            let gt_closes = if paren > 0 {
                0
            } else {
                match &t {
                    CppTok::C(Tok { kind, .. }) => match kind {
                        TokKind::Gt => 1,
                        // `>>=` 的闭合数与 `>>` 相同 (尾部的 `=` 一并留在
                        // pattern 文本里, 见下面的 push_str)
                        TokKind::Shr | TokKind::ShrEq => 2,
                        TokKind::Ge => 1,
                        _ => 0,
                    },
                    _ => 0,
                }
            };
            if gt_closes > 0 {
                let after = depth - gt_closes;
                // 有几个 `>` 属于**内层** template-id (要留在 pattern 里),
                // 只有收尾本层实参列表的那一个不写: `A<B<T>>` 的 `>>` 里
                // 前一个 `>` 是 `B<...>` 的收尾, 后一个才是本层的。
                let inner_closes = if after <= 0 { gt_closes - 1 } else { gt_closes };
                for _ in 0..inner_closes {
                    pattern_text.push('>');
                }
                depth = if after < 0 { 0 } else { after };
            } else {
                // 括号深度: 圆/方/花括号内的尖括号是运算符, 不改本层配平
                if let CppTok::C(Tok { kind, .. }) = &t {
                    match kind {
                        TokKind::LParen | TokKind::LBracket | TokKind::LBrace => {
                            paren += 1;
                        },
                        TokKind::RParen | TokKind::RBracket | TokKind::RBrace => {
                            paren -= 1;
                        },
                        _ => {},
                    }
                }
                if let CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) = &t
                {
                    if paren <= 0 {
                        depth += 1;
                    }
                }
                pattern_text.push_str(&tok_text(&t));
            }
            if depth > 0 {
                pattern_text.push(' ');
            }
        }
        pattern_text.trim().to_string()
    }

    /// G10: Parse 'extern template <...>;'
    /// Suppresses implicit instantiation of template (explicit instantiation TU has it)
    /// D215: [dcl.mptr] 成员指针声明符。
    ///
    /// **入口状态**: decl-specifier 类型 `base` 已吃掉。**出口**: 返回
    /// `(声明符名, 完整类型)`; 词法不匹配成员指针文法时返回 `None`, 且本函数
    /// 保证词法状态**已回滚到入口**, 调用方可以原样回落既有解析臂。
    ///
    /// 文法 ([dcl.fct]/1 + [dcl.mptr]/1) 的两种形态:
    /// ```text
    ///   R ( C::* p ) ( A... ) cv      成员**函数**指针  (base = R)
    ///   R C::* p                      成员**数据**指针  (base = R)
    /// ```
    /// `C` 是 nested-name-specifier (`T` / `ns::S` / `a::b::S`)。
    ///
    /// 为什么 leading `*` 归 `base` 而不是外层指针: 在
    /// `T *(T::*Next) () const` 里第一个 `*` 属于**返回类型** ([dcl.fct]/1:
    /// `D ( * ) ( P )` 声明「返回 `D` 的函数」, 括号只把名字嵌进去),
    /// `parse_mangle_type` 已经把它吃成 `Pointer(T)` —— 进来的 `base` 正是 `T *`。
    ///
    /// 触发源是 GCC `gcc/iterator-utils.h:174`
    /// `template<typename T, T *(T::*Next) () const> class list_iterator`,
    /// 它是整条 `machmode.h` 依赖链的首错; 但本实现按**文法**走, 不是按那条写法特化。
    fn try_parse_member_ptr_declarator(
        &mut self,
        base: MangleType,
    ) -> Option<(String, MangleType)> {
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        let out = self.parse_member_ptr_declarator_inner(base);
        if out.is_none() {
            self.lex = saved_lex;
            self.peek = saved_peek;
        }
        out
    }

    fn parse_member_ptr_declarator_inner(
        &mut self,
        base: MangleType,
    ) -> Option<(String, MangleType)> {
        use crate::cpp::mangle::CvBits;
        // 括号形态: `R ( C::* p ) ( A... ) cv`
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            self.bump(); // '('
            // 括号内**必须**是 `<类> :: * <名>` —— 成员指针的 `*` 就写在 `::` 之后
            // ([dcl.mptr]/1: `int (X::*pmi)(int)`)。普通函数指针 `(*fp)()` 的括号内
            // 是 `*` 开头, `parse_member_ptr_class` 对此返回 None, 于是那条写法
            // 原样留给既有路径 (本函数不吃它)。
            let class_ty = self.parse_member_ptr_class()?;
            // `::*` —— 此刻 `::` 之后必须是 `*`, 否则这不是成员指针声明符
            if !matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                return None;
            }
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                return None;
            }
            self.bump();
            let name = self.expect_ident().ok()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return None;
            }
            self.bump(); // ')'
            // `()` 之后有参数表 => 成员**函数**; 没有 => 只是给成员数据指针加了层
            // 多余括号 ([dcl.mptr]/1 的 `R (C::*p)`)。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                let ps = self.parse_param_list().ok()?;
                let pointee = MangleType::Function {
                    ret: Box::new(base),
                    params: ps.into_iter().map(|(_, t)| t).collect(),
                };
                let fn_cv = self.parse_declarator_cv();
                return Some((
                    name,
                    MangleType::MemberPointer {
                        class: Box::new(class_ty),
                        pointee: Box::new(pointee),
                        fn_cv,
                    },
                ));
            }
            return Some((
                name,
                MangleType::MemberPointer {
                    class: Box::new(class_ty),
                    pointee: Box::new(base),
                    fn_cv: CvBits::default(),
                },
            ));
        }
        // 无括号形态: `R C::* p` (成员**数据**指针)。
        // 与普通 `<type> <name>` 形态的歧义只有一处, 而它可判: 那里的 `::`
        // 根本不存在, 所以「ident 链之后紧跟 `::` 且 `::` 后紧跟 `*`」是本形态
        // 唯一的识别点。
        let class_ty = self.parse_member_ptr_class()?;
        if !matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            return None;
        }
        self.bump();
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        ) {
            return None;
        }
        self.bump();
        let name = self.expect_ident().ok()?;
        Some((
            name,
            MangleType::MemberPointer {
                class: Box::new(class_ty),
                pointee: Box::new(base),
                fn_cv: CvBits::default(),
            },
        ))
    }

    /// D215: 成员指针声明符里的 nested-name-specifier (`T` / `ns::S`)。
    /// 与 [`Self::parse_qualified_name`] 的唯一差别是**必须在 `::*` 前停下**:
    /// 那里的 `::` 是「成员指针」标记的一节, 不是链的一节。
    fn parse_member_ptr_class(&mut self) -> Option<MangleType> {
        let mut parts: Vec<String> = Vec::new();
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        ) {
            return None;
        }
        parts.push(self.expect_ident().ok()?);
        while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            if matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                break; // 这是 `::*`
            }
            self.bump();
            parts.push(self.expect_ident().ok()?);
        }
        Some(MangleType::Class(parts.join("::")))
    }

    /// D215: 参数表**右侧**的 cv-qualifier-seq ([class.mfct]/1 ——
    /// `int (A::*)() const` 的 `const` 限定的是隐式对象参数, 不是返回类型,
    /// 所以它只能活在这里, 不能塞进 `Function`)。
    /// 引用限定 (`&` / `&&`) 与 `noexcept` 留在调用点之外: 本函数不吃它们,
    /// 于是那种写法照旧落回既有路径 (今天的硬错不变), 而不是被静默吞掉。
    fn parse_declarator_cv(&mut self) -> crate::cpp::mangle::CvBits {
        let mut cv = crate::cpp::mangle::CvBits::default();
        loop {
            // 本前端的 C++ 关键字是 `CppTok::Kw(CppKw::…)`, **不是** `TokKind::KwConst`
            // (后者属于 C 词法)。用错变体会「成功返回但不吃 token」, 于是 `const`
            // 原封不动留在流里, 参数表后立刻 `expected '>'` —— 症状比硬错更难查。
            if self.at(CppKw::Const) {
                cv.is_const = true;
                self.bump();
            } else if self.at(CppKw::Volatile) {
                cv.is_volatile = true;
                self.bump();
            } else {
                break;
            }
        }
        cv
    }

    fn parse_extern_template_decl(&mut self) -> Result<CppDecl, CppParseError> {
        // Expect 'template'
        self.expect_kw(CppKw::Template)?;

        // Parse the inner declaration (class/struct/function/etc.)
        let inner_decl = self.parse_decl()?;

        Ok(CppDecl::ExternTemplate(Box::new(inner_decl)))
    }

    /// 解析 `template <...> <decl>`; 内部声明带 init-declarator 列表时
    /// 按声明符展开成 N 个 `CppDecl::Template` (`template<class T> T a = 1, b = 2;`).
    fn parse_template_decl(&mut self, is_export: bool) -> Result<Vec<CppDecl>, CppParseError> {
        self.expect_kw(CppKw::Template)?;

        // G13: Check if this is a full specialization: `template<>` or `template<int>`
        // Key difference: no type parameters between <>
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("<", format!("{:?}", self.peek), self.span()));
        }

        let _saved_lex = self.lex.clone();
        let _saved_peek = self.peek.clone();

        self.bump(); // consume <

        // Look ahead to determine if this is full specialization or regular/partial
        let is_full_spec = self.lookahead_is_full_specialization();

        if is_full_spec {
            // 全特化: `template<> struct X<实参> { ... }`
            return Ok(vec![self.parse_full_specialization()?]);
        }

        // Regular partial/primary template with type parameters
        // M51: 这里原本再 bump 一次并注释为 "consume <" —— 但 `<` 在上面已经吃掉了,
        // 于是参数表的**第一个 token** 被无条件丢弃:
        //   * `template <int N>`   -> `int` 被吞, N 退成一个普通类型形参 (非类型信息丢失);
        //   * `template <typename... Args>` -> `typename` 被吞, `...` 落在形参名位置
        //     上解析失败 -> 整个声明降级成 Opaque (可变参数模板整个起火).
        let mut params = vec![];
        loop {
            // B5: **模板模板参数** `template <typename T, template <typename> class C>`。
            // 外层已经吃掉 `template` 与 `<`, 所以这里看到的 `template` 关键字只可能
            // 属于一个模板模板形参。少了这个分支, 整个 TTP 会走下面的普通路径并在
            // `expect_ident()` 上失败, 声明降级成 Opaque。
            // 内层形参只统计**个数**存进 `template_params` (真 Itanium 嵌套模板名
            // 展开由 mangle 层负责), 但语法必须完整消耗, 否则残留 token 会污染后续声明。
            if self.at(CppKw::Template) {
                self.bump();
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Lt,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        "<",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump(); // 内层 `<`
                let mut inner_arity = 0usize;
                loop {
                    let inner_kw = self.at(CppKw::Typename)
                        || self.at(CppKw::Class)
                        || matches!(&self.peek, Some(CppTok::C(Tok { kind: TokKind::Ident, text, .. })) if text == "class");
                    if inner_kw {
                        self.bump();
                    } else {
                        // 非类型内层形参 (`template <int N>` / `template <size_t... S>`)
                        let _ = self.parse_mangle_type()?;
                    }
                    inner_arity += 1;
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ellipsis,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) {
                        self.bump(); // 内层形参名 (可省略)
                    }
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Assign,
                            ..
                        }))
                    ) {
                        self.bump();
                        let _ = self.parse_mangle_type()?;
                    }
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Gt,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ">",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump(); // 内层 `>`
                             // 形参自身的 `class` / `typename` 关键字
                if self.at(CppKw::Class)
                    || self.at(CppKw::Typename)
                    || matches!(&self.peek, Some(CppTok::C(Tok { kind: TokKind::Ident, text, .. })) if text == "class")
                {
                    self.bump();
                }
                let name = self.expect_ident()?;
                let default = if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Assign,
                        ..
                    }))
                ) {
                    self.bump();
                    Some(self.parse_mangle_type()?)
                } else {
                    None
                };
                params.push(TemplateParam {
                    name,
                    default,
                    non_type: None,
                    is_pack: matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ellipsis,
                            ..
                        }))
                    ),
                    template_params: Some(inner_arity),
                });
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ellipsis,
                        ..
                    }))
                ) {
                    self.bump();
                }
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    continue;
                }
                break;
            }
            // class / typename Name (= default)?
            // M18.0: 接受 CppKw::Class (C++ 词法) 和 Ident "class" (C 词法)
            let has_kw = self.at(CppKw::Typename)
                || self.at(CppKw::Class)
                || matches!(&self.peek, Some(CppTok::C(Tok { kind: TokKind::Ident, text, .. })) if text == "class");
            if has_kw {
                self.bump();
            }
            // C++11 参数包: `typename... Args` / `class... Args`
            let is_pack = has_kw
                && matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ellipsis,
                        ..
                    }))
                );
            if is_pack {
                self.bump(); // consume `...`
            }
            // B5: **无名**参数包 `template <typename...>`
            // (`template <typename...> struct void_t_impl { using type = void; };`
            // 是 `void_t` SFINAE 惯用法的载体)。形参名缺省时后面既不是 `=` 也不是
            // 标识符, 而是直接 `>` 或 `,` —— 少了这一分支, 下面的 `expect_ident()`
            // 会对 `>` 直接 Err, 整条声明冒泡到顶层容错降级成
            // `CppDecl::Opaque`, sema 随即硬报 `unsupported opaque declaration`,
            // 整个 TU 退回 legacy 文本路径。
            if is_pack
                && (matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Gt | TokKind::Comma,
                        ..
                    }))
                ))
            {
                params.push(TemplateParam {
                    name: format!("_pack{}", params.len()),
                    default: None,
                    non_type: None,
                    is_pack: true,
                    template_params: None,
                });
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    continue;
                }
                break;
            }
            // D100: **无名类型形参** `template <typename>` / `template <class>`（GCC
            // `coretypes.h:64` 的 `template<typename> class opt_mode;`，被几乎整个
            // `gcc/` 包含）。[temp.param] 允许类型形参**只给关键字不给名字**——只关心
            // 形参「种类」的前置声明惯用法。`has_kw` 已消费 `typename`/`class`，其后
            // 既非标识符（有名）、非 `=`（默认）、非 `...`（包），而是直接 `>` 或 `,`——
            // 少了这一分支，下面 `expect_ident()` 会对 `>` 直接 Err，整条声明冒泡降级
            // 成 `CppDecl::Opaque`，sema 随即硬报 `unsupported opaque declaration`（曾
            // 阻塞 24/34 个 generator TU）。解法与无名参数包 (B5) 同构：合成占位名、
            // 语法完整消耗；该形参无名字、下游无从引用，前置声明为惰性占位。
            if has_kw
                && !is_pack
                && matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Gt | TokKind::Comma,
                        ..
                    }))
                )
            {
                params.push(TemplateParam {
                    name: format!("_unnamed{}", params.len()),
                    default: None,
                    non_type: None,
                    is_pack: false,
                    template_params: None,
                });
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    continue;
                }
                break;
            }
            // M18.x: `typename = enable_if_t<...>` 匿名默认形参 (SFINAE 惯用法),
            // 形参名缺省时生成内部占位名.
            if has_kw
                && matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Assign,
                        ..
                    }))
                )
            {
                self.bump();
                let anon = format!("_anon{}", params.len());
                let default = Some(self.parse_mangle_type()?);
                params.push(TemplateParam {
                    name: anon,
                    default,
                    non_type: None,
                    is_pack: false,
                    template_params: None,
                });
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    continue;
                }
                break;
            }
            // D172: **无名非类型形参** `template <bool>` / `template <int>`
            // ([temp.param]/1: NNTP 可只给类型不给名; D169 形四的
            // `template<bool> struct cond` 即此形, 无名**类型**形参已有 D100
            // 专臂)。下面的 M30.1 既有臂只认「类型 + 名」: 类型词解析成功后
            // 紧跟 `>`/`,` 会整体回滚, 再由 `expect_ident` 对 `>` 报 Err →
            // 整条模板声明降级 Opaque。旧词法里 `bool` 是 Ident("bool")、
            // `bool` 关键字化后此形才浮出 (同 D100 对无名类型形参的补法:
            // 合成占位名、语法完整消耗; 无名形参下游无从引用, 惰性占位)。
            // 零回归: 仅在「类型词后直接收尾」这一此前必败的形态上接手;
            // 有名形参 (`bool B` / `size_t N`) 的 peek 是 Ident、本块回滚后
            // 照旧落进既有臂, 逐字不变。
            // D206: 无名 NNTP 的**默认实参**形态 `<type> = <const-expr>` 补进同一臂。
            // 触发源是 GCC `gcc/poly-int.h:65`
            // `template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
            //  struct poly_coeff_traits;` —— 无名 + 带默认 + 只有前置声明, generator 层
            // 25/34 TU 的同一条首错 `unsupported opaque declaration: <typename T, …`。
            // 旧代码里本臂只认「类型后直接 `>`/`,`」, 类型后是 `=` 时整体回滚, 于是
            // 落进 M30.1 (要求类型后是标识符) → 再回滚 → `expect_ident()` 把**类型词
            // 本身**当成形参名吃掉: 类型是关键字 (`int`/`bool`) 或限定名 (`wi::…`,
            // 拿到名字后紧跟 `::` 无法收尾) 就整条 Err → Opaque; 类型是**裸标识符**
            // (`E = A`) 时反而"编得过" —— 但那是在把形参记成 `name="E"`、默认值按
            // **类型**解析, 是误parse, 默认值从此丢失 (见 D206 注释下的回归测试)。
            // 默认值一律走**有名 NNTP 同一真源** (字面量快路 + 依赖/限定常量式
            // `parse_nt_expr_template_arg`), 绝不伪造值; 无名形参的合成名与
            // D172/B5/D100 同族 (`_unnamedN`), 下游无从引用, 只占形参位。
            if !has_kw {
                let saved_lex = self.lex.clone();
                let saved_peek = self.peek.clone();
                if let Ok(ty) = self.parse_mangle_type() {
                    let pack = matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ellipsis,
                            ..
                        }))
                    );
                    if pack {
                        self.bump(); // 无名 pack `template<bool...>`
                    }
                    let at_end = matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Gt | TokKind::Comma,
                            ..
                        }))
                    );
                    // 无名 pack 的默认实参不是 C++14 的合法形 ([temp.param]/12),
                    // 故 `=` 只在非 pack 时接手, pack 形态照旧回滚给既有臂。
                    let at_default =
                        !pack && matches!(&self.peek, Some(CppTok::C(Tok {
                            kind: TokKind::Assign,
                            ..
                        })));
                    if at_end || at_default {
                        let default = if at_default {
                            self.bump(); // '='
                            if self.at_non_type_literal() && !self.at_const_expr_nttp_start() {
                                Some(self.parse_non_type_value()?)
                            } else {
                                Some(self.parse_nt_expr_template_arg()?)
                            }
                        } else {
                            None
                        };
                        params.push(TemplateParam {
                            name: format!("_unnamed{}", params.len()),
                            default,
                            non_type: Some(ty),
                            is_pack: pack,
                            template_params: None,
                        });
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Comma,
                                ..
                            }))
                        ) {
                            self.bump();
                            continue;
                        }
                        break;
                    }
                }
                self.lex = saved_lex;
                self.peek = saved_peek;
            }
            // M30.1: 非类型形参 (`template <typename T, bool B>` /
            // `<int N>` / `<unsigned long N>` / `<size_t N>`).
            // Step 2 (A) 扩展: 同时支持非类型参数 pack
            // (`template <typename T, T... Ints>` 与 `template <int... N>`),
            // 这是 libstdc++ `integer_sequence<T, Ints...>` 与 `make_index_sequence<N>`
            // 的实现地基 —— pair 的 piecewise ctor 签名依赖它。
            // 尝试 <类型> [...] <名> 形态; 失败回退原路径 (保留旧容忍度)。
            let mut non_type_pack = false;
            // D215: 成员指针形参 (`T *(T::*Next) () const`) —— 类型与声明符**一次**
            // 给出, 因为既有的「`non_type` 探测 + `expect_ident`」两段式在这里连 `(`
            // 那关都过不去 (类型后不是标识符), 于是整条模板声明降级 Opaque 并**污染
            // 后续声明**。必须排在 D172/D206 无名臂与 M30.1 有名臂**之后**、任何
            // `expect_ident` 之前: 它更特定, 且失败时自己回滚词法, 对既有形态零影响。
            if !has_kw {
                let saved_lex = self.lex.clone();
                let saved_peek = self.peek.clone();
                match self.parse_mangle_type() {
                    Ok(base) => {
                        if let Some((pname, pty)) = self.try_parse_member_ptr_declarator(base) {
                            // 默认值 (`= nullptr`) 复用有名 NNTP 的同一真源, 不另造。
                            let default = if matches!(
                                &self.peek,
                                Some(CppTok::C(Tok {
                                    kind: TokKind::Assign,
                                    ..
                                }))
                            ) {
                                self.bump();
                                Some(self.parse_nt_expr_template_arg()?)
                            } else {
                                None
                            };
                            params.push(TemplateParam {
                                name: pname,
                                default,
                                non_type: Some(pty),
                                is_pack: false,
                                template_params: None,
                            });
                            if matches!(
                                &self.peek,
                                Some(CppTok::C(Tok {
                                    kind: TokKind::Comma,
                                    ..
                                }))
                            ) {
                                self.bump();
                                continue;
                            }
                            break;
                        }
                        self.lex = saved_lex;
                        self.peek = saved_peek;
                    },
                    Err(_) => {
                        self.lex = saved_lex;
                        self.peek = saved_peek;
                    },
                }
            }
            let non_type = if has_kw {
                None
            } else {
                let saved_lex = self.lex.clone();
                let saved_peek = self.peek.clone();
                match self.parse_mangle_type() {
                    Ok(ty) => {
                        // 非类型 pack: `<type> ... <name>` —— 先吃 `...`。
                        let ellipsis = matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Ellipsis,
                                ..
                            }))
                        );
                        if ellipsis {
                            self.bump();
                        }
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Ident,
                                ..
                            }))
                        ) {
                            non_type_pack = ellipsis;
                            Some(ty)
                        } else {
                            self.lex = saved_lex;
                            self.peek = saved_peek;
                            None
                        }
                    },
                    _ => {
                        self.lex = saved_lex;
                        self.peek = saved_peek;
                        None
                    },
                }
            };
            let name = self.expect_ident()?;
            let default = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump();
                // M30.1: 非类型形参默认值是编译期字面量 (`= true` / `= 42`)
                if non_type.is_some() {
                    // D109: NTTP 默认值不限于字面量 —— [temp.arg.nontype] 允许依赖
                    // /限定常量表达式（`bool has_constant_size = Traits::has_constant_size`,
                    // GCC coretypes.h:179-181 bitmap_view 前置声明）。字面量走既有快路
                    // (true/false/[-]整数, D59 单一真源); 非字面量复用模板**实参**位置同款
                    // 真源 `parse_nt_expr_template_arg`（parse_expr + nttp_angle_stop 令 `>`
                    // 收尾; 可当场求值→NonType, 依赖式→按结构保留 NtExpr/TplMember 交单态化
                    // fold_args, 非合法常量式保持干净硬错）。绝不伪造字面量值（守零静默错值）。
                    // 判据与实参位置 `parse_template_arg` 同款合取: `&& !at_const_expr_nttp_start()`
                    // 把「以字面量开头但后面还有运算符」的常量式（`= 1 + 1` / `= 8 * 1024` /
                    // `= 1 << 3`）也送入真源, 而非让快路只吃掉首整数后残式降级 Opaque。
                    if self.at_non_type_literal() && !self.at_const_expr_nttp_start() {
                        Some(self.parse_non_type_value()?)
                    } else {
                        Some(self.parse_nt_expr_template_arg()?)
                    }
                } else {
                    Some(self.parse_mangle_type()?)
                }
            } else {
                None
            };
            params.push(TemplateParam {
                name,
                default,
                non_type: non_type.clone(),
                is_pack: is_pack || non_type_pack,
                // G11: Simple heuristic - class keyword without typename suggests template template param
                template_params: if has_kw && !is_pack && !non_type.is_some() {
                    Some(1)
                } else {
                    None
                },
            });
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
            } else {
                break;
            }
        }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Gt,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(">", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // M18.0: `template <T> requires Concept<T>` 后跟 `requires` 子句
        // M26: 约束文本保存到 CppDecl::Template, 实例化时求值过滤
        let requires = self.parse_requires_clause();
        // D16: 把本模板的非类型形参名压入 `cur_nttp_names` (累计外层嵌套), 供接下
        // 来解析的模板体 (偏特化内联体 或 `parse_decl_list`) 里的声明符识别依赖边界。
        let nttp_names: Vec<String> = params
            .iter()
            .filter(|p| p.non_type.is_some())
            .map(|p| p.name.clone())
            .collect();
        let saved_nttps = std::mem::take(&mut self.cur_nttp_names);
        {
            let mut active = saved_nttps.clone();
            active.extend(nttp_names);
            self.cur_nttp_names = active;
        }
        // M10+: 检测 partial specialization 模式
        // `class Foo<T*>` 或 `class Foo<int>` (区别于普通 `class Foo`)
        // class 与 struct 等价, 两者都要支持偏特化
        if self.at_aggr_kw() {
            // 窥探: class Name <   (偏特化候选)
            let saved_lex = self.lex.clone();
            let saved_peek = self.peek.clone();
            let is_struct = !self.at(CppKw::Class);
            self.bump(); // class/struct
            let _name = self.expect_ident()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                // 是 partial specialization
                // 收集 <...> 内的所有 token 文本为 pattern_text —— 尖括号配平的
                // 三条文法事实见 [`Self::scan_template_args_text_after_lt`]。
                let pattern_text = self.scan_template_args_text_after_lt();
                // 继续解析类体 (或函数模板特化)
                // 复用 parse_class_decl 流程
                let bases = self.parse_base_list()?;
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        "{",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                // D113: 偏特化类体成员循环必须与**普通类体循环**同等容错: 单个成员
                // 解析失败只降级**该成员**为 `Opaque`、`skip_to_member_end()` resync 后继续,
                // 绝不 `?` 上抛把**整个偏特化**丢弃。真实 `vec.h` 的 `vec<T, va_heap, vl_ptr>`
                // 偏特体内有 `friend` 声明 (`template <...> friend struct vec;` /
                // `friend struct va_heap;`), 是本前端暂不支持的成员形态; 旧实现在此 `?` 直接
                // 放弃整个偏特化, 于是 `pop_ret_type` 成员别名随类体一起消失, 下游按 `vec<char*>`
                // 取到空主模板 -> `unknown class type: ...::pop_ret_type`。friend 只影响访问
                // 控制、不影响布局/取值/链接, 降级为 Opaque (与普通类体同构) 不引入任何静默
                // 错值, 却保住了其余全部成员。
                self.bump(); // {
                let mut members = vec![];
                while let Some(t) = &self.peek {
                    if matches!(
                        t,
                        CppTok::C(Tok {
                            kind: TokKind::RBrace,
                            ..
                        })
                    ) {
                        break;
                    }
                    let member_start = self.capture_start();
                    match self.parse_member_decl_with_class(&_name) {
                        Ok(md) => members.extend(md),
                        Err(e) => {
                            // D113 红线守口 (与 parse_top_level L3235 / 命名空间体 L5505 同
                            // 口径): 模板深度超限 / 嵌套过深这类 `is_fatal()` 硬错误**绝不**参
                            // 与容错降级 —— 否则会把本应中止的超深类型吞成 Opaque 空壳、带着错
                            // 误的成员列表走到 codegen = 静默错布局。先复位 cur_nttp_names 快照
                            // 再硬拒上抛, 交由外层统一中止。
                            if e.is_fatal() {
                                self.cur_nttp_names = saved_nttps.clone();
                                return Err(e);
                            }
                            self.diags.push(e.to_diag(&self.file));
                            self.skip_to_member_end();
                            let text = self.capture_src_text(member_start, self.lex.pos);
                            if !text.trim().is_empty() {
                                members.push(CppDecl::Opaque(text));
                            }
                        },
                    }
                }
                self.bump(); // }
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                }
                self.cur_nttp_names = saved_nttps.clone();
                let decl = CppDecl::Class(ClassDecl {
                    name: _name,
                    is_struct,
                    is_union: false,
                    bases,
                    members,
                    // 偏特化声明体里没有访问说明符位置 (成员由 pattern 重建),
                    // 置空 -> sema 按 struct/class 默认访问回退
                    member_access: vec![],
                });
                self.cur_nttp_names = saved_nttps.clone();
                return Ok(vec![CppDecl::PartialSpec {
                    params: TemplateArgs {
                        params,
                        fn_param_defaults: Vec::new(),
                    },
                    pattern_text,
                    decl: Box::new(decl),
                }]);
            } else {
                // 不是 partial spec, 恢复 lex 状态
                self.lex = saved_lex;
                self.peek = saved_peek;
            }
        }
        // D111: 重置声明符形参默认位快照, 使其只反映本模板 parse_decl_list 内 parse_free_fn 的写入。
        self.decl_fn_param_defaults = Vec::new();
        let decls = match self.parse_decl_list() {
            Ok(d) => d,
            Err(e) => {
                self.cur_nttp_names = saved_nttps.clone();
                return Err(e);
            },
        };
        // M53: `template <...> using Name = Type;` = 别名模板 ([temp.alias]).
        // 登记后使用点在类型解析处就地展开成目标类型; AST 仍保留
        // `Template { Typedef }` 形状 (不向下游注册为类模板, 见 native::collect_templates)
        let mut out = Vec::with_capacity(decls.len());
        for decl in decls {
            self.register_alias_template(&params, &decl);
            out.push(CppDecl::Template {
                params: TemplateArgs {
                    params: params.clone(),
                    fn_param_defaults: std::mem::take(&mut self.decl_fn_param_defaults),
                },
                decl: Box::new(decl),
                requires: requires.clone(),
                is_export,
            });
        }
        self.cur_nttp_names = saved_nttps;
        Ok(out)
    }

    /// 跳过当前位置的一个 **attribute-specifier-seq** ([dcl.attr]/[attr.common]):
    /// C++11 `[[...]]`、GNU `__attribute__((...))`, 以及**未展开的属性宏**
    /// `IDENT(args)` (glibc++ 大量使用 `namespace std _GLIBCXX_VISIBILITY(default)`
    /// 与 `extern "C++" __attribute__((__noreturn__)) void f();` 形态; 真 GCC
    /// 把宏展开为 `__attribute__((...))`, 但预处理层不能保证一定展开, 因此一并
    /// 容忍 `IDENT(args)` 形态)。命名空间与 linkage-spec 两处都可能在关键字与
    /// 实际声明/块之间插入属性序列, 不容忍则整条声明被块局部容错降级成 Opaque。
    fn skip_attribute_specifier_seq(&mut self) {
        loop {
            let lb_pair = self.at_tok(TokKind::LBracket)
                && matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    }))
                );
            let ident_call = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) && matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            );
            if lb_pair {
                self.bump(); // [
                self.bump(); // [
                let mut depth = 2i32;
                while depth > 0 {
                    match &self.peek {
                        Some(CppTok::C(Tok { kind, .. })) => {
                            match kind {
                                TokKind::LBracket => depth += 1,
                                TokKind::RBracket => depth -= 1,
                                _ => {},
                            }
                            self.bump();
                        },
                        Some(_) => {
                            self.bump();
                        },
                        None => break,
                    }
                }
            } else if ident_call {
                self.bump(); // IDENT
                self.bump(); // (
                let mut depth = 1i32;
                while depth > 0 {
                    match &self.peek {
                        Some(CppTok::C(Tok { kind, .. })) => {
                            match kind {
                                TokKind::LParen | TokKind::LBracket | TokKind::LBrace => depth += 1,
                                TokKind::RParen | TokKind::RBracket | TokKind::RBrace => depth -= 1,
                                _ => {},
                            }
                            self.bump();
                        },
                        Some(_) => {
                            self.bump();
                        },
                        None => break,
                    }
                }
            } else {
                break;
            }
        }
    }

    /// D68: 消费一条**声明开头**的 attribute-specifier-seq ([dcl.attr]/[attr.common]):
    /// GNU `__attribute__((...))` 与 C++11 `[[...]]`, 可连续多组。
    ///
    /// 场景: GCC 惯把诊断/属性宏放在**整条声明最前** (先于 `static`/类型/函数名),
    /// 如 libcpp `errors.cc` 的
    /// ```text
    /// ATTRIBUTE_CPP_PPDIAG (5, 0)   // 展开为 __attribute__((__format__(__gcc_diag__,5,0))) __attribute__((__nonnull__(5)))
    /// static bool
    /// cpp_diagnostic_at (...) { ... }
    /// ```
    /// 函数体本身能正常解析, 但前导属性此前不落在 `parse_decl_list` / `parse_member_decl`
    /// 的任何分支, 会被顶层/成员级容错拆成 `__attribute__` / `((__format__ ...))` /
    /// `((__nonnull__ ...))` 等**碎片 Opaque**, sema 随即硬报 `unsupported opaque
    /// declaration` (libcpp `errors` TU 首错)。
    ///
    /// 保守门控 (**不同于** [`Self::skip_attribute_specifier_seq`] 的宽松 `IDENT(args)`
    /// 分支): 只吃「`[[`」或「`__attribute__`/`__attribute` 紧跟 `(`」这两种**真正的
    /// 属性形态**, 绝不吃任意 `IDENT(args)` 宏 —— 后者可能是**声明引入宏**
    /// (`DECLARE_X(...)`), 盲吃会把一整条声明静默丢弃。
    ///
    /// 零回归论证: 此前以 `__attribute__`/`[[` 开头的顶层/成员声明一律解析失败 →
    /// 降级 Opaque (硬阻塞); 本函数只把这一必然失败的形态变成「跳过属性、正常解析
    /// 其后声明」, 不动任何已成功的 decl-specifier 路径。属性元数据在 native 后端与
    /// 其它所有属性处理点一致地被丢弃 (不参与 codegen), 不产生静默错值。
    fn skip_leading_attributes(&mut self) {
        loop {
            let lb_pair = self.at_tok(TokKind::LBracket)
                && matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    }))
                );
            let gnu_attr = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) if text == "__attribute__" || text == "__attribute"
            ) && matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            );
            if !lb_pair && !gnu_attr {
                break;
            }
            if lb_pair {
                // `[[ ... ]]`: 吞两个 `[`, 按方括号配平吞到闭合 `]]`。
                self.bump(); // [
                self.bump(); // [
                let mut depth = 2i32;
                while depth > 0 {
                    match &self.peek {
                        Some(CppTok::C(Tok { kind, .. })) => {
                            match kind {
                                TokKind::LBracket => depth += 1,
                                TokKind::RBracket => depth -= 1,
                                _ => {},
                            }
                            self.bump();
                        },
                        Some(_) => {
                            self.bump();
                        },
                        None => break,
                    }
                }
            } else {
                // `__attribute__ ( ... )`: 吞 IDENT 与其后一对配平圆括号
                // (外层 `(` 加内层 `(` 一并计入深度)。
                self.bump(); // __attribute__
                self.bump(); // (
                let mut depth = 1i32;
                while depth > 0 {
                    match &self.peek {
                        Some(CppTok::C(Tok { kind, .. })) => {
                            match kind {
                                TokKind::LParen | TokKind::LBracket | TokKind::LBrace => depth += 1,
                                TokKind::RParen | TokKind::RBracket | TokKind::RBrace => depth -= 1,
                                _ => {},
                            }
                            self.bump();
                        },
                        Some(_) => {
                            self.bump();
                        },
                        None => break,
                    }
                }
            }
        }
    }

    /// 解析 namespace foo { ... } 或 namespace { ... }
    fn parse_namespace_decl(&mut self) -> Result<CppDecl, CppParseError> {
        // Check for 'inline' keyword
        let is_inline = self.at(CppKw::Inline);
        if is_inline {
            self.bump();
        }

        self.expect_kw(CppKw::Namespace)?;
        // 属性可出现在 `namespace` 与名字之间 (`namespace [[gnu::hidden]] X`)。
        self.skip_attribute_specifier_seq();
        let real_name: Option<String> = if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text != "{" {
                Some(self.expect_ident()?)
            } else {
                None
            }
        } else {
            None
        };
        // 属性也可出现在名字与 `{` 之间 (`namespace std _GLIBCXX_VISIBILITY(default) {`
        // / `namespace X [[attr]] {` / `namespace X __attribute__((...)) {`)。
        self.skip_attribute_specifier_seq();
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let mut body = vec![];
        // 逐成员解析 + 错误恢复 (与顶层 `parse_top_level` 以及类体
        // `parse_member_decl_with_class` 同构): 块内一个成员解析失败**不得**
        // 把整块降级成一个 Opaque, 否则真实 libstdc++ 头 (`namespace std { ... }`
        // 上百个成员) 只要有一处暂不支持的构造就会把整块吞掉, 首错永远停在块头
        // (如 `std {`) 而无法定位到具体成员 —— 这与 Step 1 (L) 「惰性成员体 /
        // 两阶段查找」的时序前提配套: 先把失败局部化, 后续每项能力的落地才能
        // 各自推进, 不存在"一个缺口把整块拖倒"这种缺口。
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            let member_start = self.capture_start();
            match self.parse_decl_list() {
                Ok(ds) => body.extend(ds),
                Err(e) => {
                    // 深度超限等硬错误不参与容错恢复 (见 parse_top_level 同类处理)
                    if e.is_fatal() {
                        return Err(e);
                    }
                    self.diags.push(e.to_diag(&self.file));
                    self.skip_to_member_end();
                    let text = self.capture_src_text(member_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        body.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.bump();

        if is_inline {
            Ok(CppDecl::InlineNamespace {
                name: real_name,
                body,
            })
        } else {
            Ok(CppDecl::Namespace {
                name: real_name,
                body,
            })
        }
    }

    /// 解析 using namespace std; 或 using std::cout; 或 using Base::Base;
    /// 或 using Name = Type; (C++11 类型别名)
    /// 或 using enum Color; (C++20)
    fn parse_using_decl(&mut self) -> Result<CppDecl, CppParseError> {
        self.expect_kw(CppKw::Using)?;
        // C++20: using enum Name;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            }))
        ) {
            self.bump(); // consume 'enum'
            let name = self.expect_ident()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppDecl::UsingEnum { name });
        }
        let is_namespace = if self.at(CppKw::Namespace) {
            self.bump();
            true
        } else {
            false
        };
        let path = self.parse_qualified_name()?;
        // C++11: using Name = Type; (类型别名声明)
        if !is_namespace
            && path.len() == 1
            && matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            )
        {
            self.bump(); // consume '='
            let target = self.parse_mangle_type()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            // Record in typedef_alias for template resolution
            self.typedef_alias
                .insert(path[0].clone(), (format!("{:?}", target), vec![]));
            return Ok(CppDecl::Typedef {
                target,
                name: path[0].clone(),
            });
        }
        // M10+: using Base::Base 形式 (继承构造)
        if path.len() == 2 && path[0] == path[1] {
            // `using Base::Base;` 继承构造
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppDecl::InheritingCtor {
                class: String::new(), // 占位, 实际由类外解析注入
                base: path[0].clone(),
            });
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppDecl::Using { is_namespace, path })
    }

    /// G13: Look ahead to determine if we have full specialization syntax
    /// Full specializations are:
    /// 1. `template<> identifier ...` (empty parens)
    /// 2. `template<specific_type> identifier ...` (explicit types like template<void>)
    ///
    /// Not full spec: `template<typename T> identifier<T*> ...` (partial with type params + pattern)
    /// G11: Look ahead to detect template template parameter pattern
    fn lookahead_is_template_template(&self) -> bool {
        // Check pattern: `< typename/class Name > class/typename Name`
        self.peek_token_at(0).is_some_and(|t0| {
            matches!(
                t0,
                CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                })
            ) && self.peek_token_at(1).is_some_and(|t1| {
                let is_type_kw = matches!(t1, CppTok::C(Tok {
                    kind: TokKind::Ident, text, ..
                }) if text == "typename" || text == "class")
                    || self.at(CppKw::Typename)
                    || self.at(CppKw::Class);
                is_type_kw
                    && self.peek_token_at(2).is_some_and(|t2| {
                        matches!(
                            t2,
                            CppTok::C(Tok {
                                kind: TokKind::Ident,
                                ..
                            })
                        ) && self.peek_token_at(3).is_some_and(|t3| {
                            matches!(
                                t3,
                                CppTok::C(Tok {
                                    kind: TokKind::Ellipsis | TokKind::Gt,
                                    ..
                                })
                            ) && self.peek_token_at(4).is_some_and(|t4| {
                                matches!(
                                    t4,
                                    CppTok::C(Tok {
                                        kind: TokKind::Gt,
                                        ..
                                    })
                                ) && self.peek_token_at(5).is_some_and(|t5| {
                                    (matches!(t5, CppTok::C(Tok {
                                    kind: TokKind::Ident, text, ..
                                }) if text == "class")
                                        || self.at(CppKw::Class)
                                        || self.at(CppKw::Typename))
                                })
                            })
                        })
                    })
            })
        })
    }

    fn lookahead_is_full_specialization(&self) -> bool {
        // M51: 类模板/函数模板全特化唯一合法书写是 `template <>` (空参数表).
        // 调用点已吃掉开尖括号, 所以 peek 直接是 `>` 就是空表.
        //
        // G13 原实现"扫到闭合 `>` 前没看见 typename/class 就算全特化", 于是
        // `template <int N> struct Buf { ... }` (非类型形参主模板) 也被吞进
        // 全特化分支: 主模板不进入注册表, `Buf<8>` 退成"未知类型".
        matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Gt,
                ..
            }))
        )
    }

    /// G13: 解析类模板的显式 (全) 特化体.
    ///
    /// 形态: `template <> struct X<具体实参> [: 基类列表] { 成员 }`.
    /// 调用方已消费 `template` 与 `<`, 而 `lookahead_is_full_specialization`
    /// 保证此处 `template` 的形参表恰为空 (`>`), 因此直接吃掉它.
    ///
    /// 特化实参来自**名字之后**的 `<...>`: `template<> struct is_integral<int>`
    /// 的实参是 `[int]`. 早先的实现从 `template<...>` 里取实参, 于是
    ///   * 实参恒为空 -> `find_full_spec` 的 `specific_args.len() != args.len()`
    ///     永不匹配, 全特化形同不存在;
    ///   * 只在 `Ident` token 上累加文本 -> `X<T*>` / `X<const char*>` 的
    ///     `*` `&` `const` 被静默丢弃;
    ///   * 顶层逗号处 `break` 且不消费逗号 -> `X<int, double>` 剩下的 token 吐回
    ///     主流, 整个声明解析错位降级成 Opaque.
    ///
    /// 现在统一走 `parse_template_args_text_list` (与 M51 偏特化收集同源).
    ///
    /// 特化体是一个**完整**的类声明: 基类子句必须解析 (全特化的基类不从主模板
    /// 继承), 成员按类体规则解析 (访问说明符 / 一条声明多声明符 / 失败降级
    /// Opaque), 全部成员种类原样保留.
    fn parse_full_specialization(&mut self) -> Result<CppDecl, CppParseError> {
        self.bump(); // `template<>` 的闭合 `>`
        let is_aggr = self.at_aggr_kw();
        // `class X` 体内默认 private, `struct X` 默认 public
        let is_class_kw = matches!(&self.peek, Some(CppTok::Kw(CppKw::Class, _)));
        if is_aggr {
            self.bump(); // struct / class
        }
        // D204 [temp.expl.spec]/4: 显式特化的**重声明**可以带 nested-name-specifier
        // —— `template<> struct ns::tr<ns::X> { … };` 是完全合法的写法 (g++ 接受),
        // 真源就是 GCC 自己的 `gcc/wide-int.h` 风格: 命名空间外重声明/定义别处声明过的
        // 特化。此前这里只 `expect_ident()`, 于是撞上 `::` 就整条声明冒泡成
        // `unsupported opaque declaration: <> struct ns::tr<ns::X> {`。
        //
        // 限定前缀**不进**注册键: 特化的身份是「被特化的那个类模板末段名 + 实参表」,
        // 使用点与类外定义也一律按末段名查注册表 (`sema::resolve_class_path` 走平前缀后
        // 交给 `resolve_template_id_class_symbol` 的正是末段名)。把 `ns::tr` 当成键会
        // 让同一个类得到两个实体名 —— 那是要不得的静默错值, 而不是这里要解决的问题。
        let mut primary_name = self.expect_ident()?;
        while matches!(&self.peek, Some(CppTok::ColonColon(_)))
            && matches!(
                &self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            )
        {
            self.bump(); // ::
            primary_name = self.expect_ident()?;
        }
        let specific_args = self.parse_template_args_text_list()?;
        // D201: [temp.expl.spec]/2 的 explicit-specialization 就是
        // `template < > declaration` —— 那条 declaration 完全可以只是**声明**
        // ([temp.spec]/6: 显式特化可以先声明、之后在别处定义)。真实触发源是
        // 替身头 `bits/memoryfwd.h:66` 的 `template<> class allocator<void>;`,
        // 任何包含 `<new>` / `<type_traits>` 的 GCC C++ TU 都会拉进来。旧实现
        // 在这里无条件要求 `{`, 于是声明形态在 `;` 上失败, 冒泡到顶层容错降级
        // `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration:
        // <> class allocator<void>;`, 整个 TU 退回 C 后端。
        // 判据只有「实参表之后直接是 `;`」这一种: 基类子句 (`template<> struct
        // A<int> : B;`) 按 [temp.expl.spec]/2 与定义体一起才合法, 落到下面的
        // `parse_base_list` + `{` 检查, 保持原有硬诊断, 不静默接受。
        //
        // 残留 (超出本次边界, 需动实例化层): 若某 TU **使用**了一条只有声明、
        // 始终没有定义的显式特化, g++ 报 `aggregate 'alloc<void> a' has
        // incomplete type and cannot be defined`, dcc 则回落到主模板实参
        // ([temp.spec] 里「特化已声明但未定义」这一不完整态目前只存在于
        // parser 的 `has_body = false` 标志里, 实例化侧没有对应的登记表)。
        // 该回落是**既有**机制 (未注册的特化一直走主模板), 本处不新增也不修复。
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump(); // ;
            return Ok(CppDecl::FullSpec {
                specific_args,
                has_body: false,
                class: ClassDecl {
                    name: primary_name,
                    is_struct: is_aggr && !is_class_kw,
                    is_union: false,
                    bases: Vec::new(),
                    members: Vec::new(),
                    member_access: Vec::new(),
                },
            });
        }
        let bases = self.parse_base_list()?;

        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump(); // {

        let mut cur_access = if is_aggr && !is_class_kw {
            Access::Public
        } else {
            Access::Private
        };
        let mut members: Vec<CppDecl> = vec![];
        let mut member_access: Vec<(String, Access)> = vec![];
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            if self.take_access_spec_or_skip(&mut cur_access) {
                continue;
            }
            let member_start = self.capture_start();
            match self.parse_member_decl_with_class(&primary_name) {
                Ok(ds) => {
                    for d in ds {
                        if let Some(key) = member_access_key(&d) {
                            member_access.push((key, cur_access));
                        }
                        members.push(d);
                    }
                },
                Err(e) => {
                    self.diags.push(e.to_diag(&self.file));
                    self.skip_to_member_end();
                    let text = self.capture_src_text(member_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        members.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.bump(); // }

        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }

        Ok(CppDecl::FullSpec {
            specific_args,
            has_body: true,
            class: ClassDecl {
                name: primary_name,
                is_struct: is_aggr && !is_class_kw,
                is_union: false,
                bases,
                members,
                member_access,
            },
        })
    }

    /// M51: 收集位于当前位置的 `<...>` (平衡尖括号, 顶层逗号分隔), 逐段解析成
    /// MangleType; 返回时 `...>` 已被消费. 不在 `<` 处则返回空表.
    ///
    /// 与 `parse_template_decl` 里偏特化的 pattern_text 收集不同, 这里必须走
    /// `tok_text` 而不是 `{:?}` 兜底: 关键字 (`const` / `char` / `unsigned` 等)
    /// 是真实文本的一部分, Debug 文本会把它变成不可解析的串 (如 `Kw(Const, ..)`),
    /// 全特化实参于是永远对不上调用点.
    fn parse_template_args_text_list(&mut self) -> Result<Vec<MangleType>, CppParseError> {
        // D170: 特化实参表必须与使用点走**同一真源** (`parse_template_arg` token 流版)。
        // 旧文本缓冲版经 `parse_mangle_type_from_str` 编码, 非基本类型词一律塌成
        // `Class(文本)`: `template<> struct cond<false>` 登记 `Class("false")`
        // (key="false"), 而使用点 `cond<false>` 经真源得 `NonType(0)` (key="n0")
        // ⇒ `find_full_spec` 的 type_key 精确比对永远差一档编码, 全特化形同
        // 不存在, `::type` 静默拿主模板目标 (错值而非错码, 红线级); int/指针形
        // 同样失真。改用真源后注册/使用两侧编码逐位一致。
        if !matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            return Ok(vec![]);
        }
        self.bump(); // `<`
                     // 空实参表 `X<>` (零参全特化):
        if matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Gt,
                ..
            }))
        ) {
            self.bump();
            return Ok(vec![]);
        }
        Ok(self.parse_template_args_until_gt(1)?.0)
    }

    /// Helper: parse MangleType from string representation (for full spec args)
    fn parse_mangle_type_from_str(&self, s: &str) -> Result<MangleType, CppParseError> {
        match s {
            "void" => Ok(MangleType::Void),
            "bool" => Ok(MangleType::Bool),
            "char" => Ok(MangleType::Char),
            "signed char" | "schar" => Ok(MangleType::Schar),
            "unsigned char" | "uchar" => Ok(MangleType::Uchar),
            "short" | "short int" => Ok(MangleType::Short),
            "unsigned short" | "unsigned short int" => Ok(MangleType::Ushort),
            "int" => Ok(MangleType::Int),
            "unsigned int" | "unsigned" => Ok(MangleType::Uint),
            "long" | "long int" => Ok(MangleType::Long),
            "unsigned long" | "unsigned long int" => Ok(MangleType::Ulong),
            "long long" | "long long int" => Ok(MangleType::LongLong),
            "unsigned long long" | "unsigned long long int" => Ok(MangleType::UlongLong),
            "float" => Ok(MangleType::Float),
            "double" => Ok(MangleType::Double),
            "long double" => Ok(MangleType::LongDouble),
            _ => {
                // Try parsing as template type like "std::allocator"
                if s.contains("::") || s.contains("<") {
                    // Simple heuristic: wrap in Template type
                    Ok(MangleType::Template {
                        name: s.replace("::", "_").replace("<", "").replace(">", ""),
                        args: vec![],
                    })
                } else {
                    // Regular class/type name
                    Ok(MangleType::Class(s.to_string()))
                }
            },
        }
    }

    /// 解析 `module foo;` / `module foo:part1;` / `module;` / `module :private;` / `export module foo;` (M9 占位)
    fn parse_module_decl(&mut self) -> Result<CppDecl, CppParseError> {
        let is_export = false; // 顶层 parse_decl 不带 export 前缀
        self.expect_kw(CppKw::Module)?;
        let mut name: Option<String> = None;
        let mut partition: Option<String> = None;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            // M26.4: `module :private;` - 私有片段 (之后声明不导出)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Colon,
                    ..
                }))
            ) {
                self.bump(); // 吃掉 ':'
                if self.at(CppKw::Private) {
                    self.bump();
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Semi,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                    return Ok(CppDecl::PrivateFragment);
                }
                // `module :part;` 无名分区声明 (标准中少见于主模块接口)
                partition = Some(self.expect_ident()?);
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                }
                return Ok(CppDecl::Module {
                    name,
                    partition,
                    is_export,
                });
            }
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) = &self.peek
            {
                if text == ":" {
                    // 跳过 : 之后的 partition 名 (M9 占位)
                    let _ = self.parse_qualified_name();
                } else {
                    name = Some(self.expect_ident()?);
                    // M10+: 检查是否有 : 分区符 (注意: 是 `:` 单冒号, 不是 `::`)
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Colon,
                            ..
                        }))
                    ) {
                        self.bump(); // 吃掉 :
                        partition = Some(self.expect_ident()?);
                    }
                }
            }
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppDecl::Module {
            name,
            partition,
            is_export,
        })
    }

    /// 解析 `import foo;` / `import <iostream>;` / `import "header.h";` / `import :part;` (M9 占位)
    fn parse_import_decl(&mut self) -> Result<CppDecl, CppParseError> {
        self.expect_kw(CppKw::Import)?;
        let path = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            }))
        ) {
            // M26.4: `import :part;` - 分区导入 (path 记作 ":part")
            self.bump(); // ':'
            vec![format!(":{}", self.expect_ident()?)]
        } else if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            self.bump();
            let mut parts = vec![];
            loop {
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Gt,
                        ..
                    }))
                ) {
                    break;
                }
                parts.push(text_of(&self.peek).to_string());
                self.bump();
            }
            self.bump(); // eat >
            vec![parts.join("")]
        } else if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                ..
            }))
        ) {
            let s = text_of(&self.peek).to_string();
            self.bump();
            vec![s]
        } else {
            self.parse_qualified_name()?
        };
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppDecl::Import { path })
    }

    /// 解析 `export { ... }` / `export module foo;` / `export template <...>` (M9 占位)
    /// 返回 `Vec<CppDecl>`: `export template` 本身可能展开成多个声明.
    fn parse_export_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        self.expect_kw(CppKw::Export)?;
        // M26: `export template <...>` - export 修饰模板声明, 标记 is_export=true
        if self.at(CppKw::Template) {
            return self.parse_template_decl(true);
        }
        // M53: 声明级 export (`export int f();` / `export class S {};` /
        // `export constexpr int g = 1;`). [module.global.frag] 里
        // `export decl` 与 `export { decl }` 语义等价, 而 dcc 内部"导出"
        // 这个事实的唯一载体是 `CppDecl::ExportBlock` (modules 收集侧 /
        // sema / native / lower 均已递归下钻), 故按单条声明的块编码.
        // 旧实现 `return self.parse_decl()` 把 export 标记直接丢弃, 于是
        // `exported_interface_names` 看不见它 —— "接口里 export 声明 +
        // 私有片段里定义"的实体被误判成真私有而降为内部链接, 导入端
        // 重放出一个指向 STB_LOCAL 定义的 undefined reference.
        // `export import m;` 是重导出而非"被导出的实体", 保持透传.
        if self.at(CppKw::Import) {
            return Ok(vec![self.parse_import_decl()?]);
        }
        if !self.at(CppKw::Module)
            && !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            )
        {
            let inner = self.parse_decl_list()?;
            return Ok(vec![CppDecl::ExportBlock(inner)]);
        }
        // export module foo; / export module foo:part1;
        if self.at(CppKw::Module) {
            self.bump();
            let mut name: Option<String> = None;
            let mut partition: Option<String> = None;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) = &self.peek
                {
                    if text == ":" {
                        let _ = self.parse_qualified_name();
                    } else {
                        name = Some(self.expect_ident()?);
                        // M10+: 支持 export module foo:part1;
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Colon,
                                ..
                            }))
                        ) {
                            self.bump();
                            partition = Some(self.expect_ident()?);
                        }
                    }
                }
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(vec![CppDecl::Module {
                name,
                partition,
                is_export: true,
            }]);
        }
        // export { decls }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let mut body = vec![];
        // 逐成员解析 + 错误恢复 (与顶层 `parse_top_level` 以及类体
        // `parse_member_decl_with_class` 同构): 块内一个成员解析失败**不得**
        // 把整块降级成一个 Opaque, 否则真实 libstdc++ 头 (`namespace std { ... }`
        // 上百个成员) 只要有一处暂不支持的构造就会把整块吞掉, 首错永远停在块头
        // (如 `std {`) 而无法定位到具体成员 —— 这与 Step 1 (L) 「惰性成员体 /
        // 两阶段查找」的时序前提配套: 先把失败局部化, 后续每项能力的落地才能
        // 各自推进, 不存在"一个缺口把整块拖倒"这种缺口。
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            let member_start = self.capture_start();
            match self.parse_decl_list() {
                Ok(ds) => body.extend(ds),
                Err(e) => {
                    // 深度超限等硬错误不参与容错恢复 (见 parse_top_level 同类处理)
                    if e.is_fatal() {
                        return Err(e);
                    }
                    self.diags.push(e.to_diag(&self.file));
                    self.skip_to_member_end();
                    let text = self.capture_src_text(member_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        body.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.bump();
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(vec![CppDecl::ExportBlock(body)])
    }

    /// 解析 `concept Name = ...;` (M9 占位)
    fn parse_concept_decl(&mut self) -> Result<CppDecl, CppParseError> {
        self.expect_kw(CppKw::Concept)?;
        let name = self.expect_ident()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("=", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // 简化: 把 = 之后到 **顶层** `;` 之前的 token 收为 body_text (不解析表达式).
        // M51: 必须按括号深度找收尾分号 —— `concept C = requires(T a) { a + a; };`
        // 的分号在 `{}` 里还有一个, 早退会把 `} ;` 剩给顶层解析器,
        // 变成 Opaque 并在 native 后端报 "unsupported opaque declaration: ;".
        let mut body_text = String::new();
        let mut depth = 0i32;
        while let Some(t) = &self.peek {
            let kind = match t {
                CppTok::C(Tok { kind, .. }) => Some(*kind),
                _ => None,
            };
            match kind {
                Some(TokKind::LParen | TokKind::LBracket | TokKind::LBrace) => depth += 1,
                Some(TokKind::RParen | TokKind::RBracket | TokKind::RBrace) => depth -= 1,
                Some(TokKind::Semi) if depth <= 0 => break,
                _ => {},
            }
            body_text.push_str(&tok_text(t));
            body_text.push(' ');
            self.bump();
        }
        // 括号未闭合 (或多出闭合) 就撞上 EOF/顶层分号: 不是合法概念定义,
        // 交给上层容错 (parse_top_level 会 skip 到下一个声明起点)
        if depth != 0 {
            return Err(CppParseError::Unexpected(
                "balanced constraint expression",
                format!("depth={depth}"),
                self.span(),
            ));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppDecl::Concept {
            name,
            body_text: body_text.trim().to_string(),
        })
    }

    /// 解析模板 `requires` 子句 (M26), 返回约束表达式文本 (未命中 None).
    ///
    /// 约束文本必须**完整**, 因为实例化阶段要把它交给
    /// `feature_degrade::evaluate_trait_condition` 求值 (concept 过滤 / SFINAE).
    /// 旧实现有两个缺陷:
    ///   1. 顶层 `>` 先 break 后 push, 丢掉 `Integral<T>` 的收尾 `>`
    ///      → 约束文本残缺成 `Integral <T`, 概念永远匹配不上;
    ///   2. 结束判定只看 `>`, 无法处理 `requires sizeof(T) <= 8 T f()`
    ///      这类不以 `>` 收尾的约束;
    ///   3. `(` `)` `,` `sizeof` 等非 ident token 被直接丢弃, 文本不可求值.
    ///
    /// 现按约束表达式的语法边界判定: 维护 `expect_operand` (下一 token 是否
    /// 处于操作数位置), 在所有括号/模板尖括号闭合 (depth == 0) 且遇到
    ///   - `;` `{` `}`
    ///   - 声明符关键字 (int / void / const / static / ...) —— sizeof / noexcept /
    ///     decltype / alignof / typeid 例外, 它们本身是约束表达式的一部分
    ///   - `Ident Ident` / `Ident *` / `Ident &` / `Ident (` (返回类型 + 声明符起点)
    ///
    /// 时结束, 此前 token 已全部按原文计入文本.
    /// `<>` 仅在"刚吃完一个 primary"时视作模板实参表, 否则按比较运算符处理;
    /// `>>` 按需拆成两个 `>` (回退词法器一个字符), 保证 `C<A<B>>` 文本闭合.
    fn parse_requires_clause(&mut self) -> Option<String> {
        if !self.at(CppKw::Requires) {
            return None;
        }
        self.bump();
        let mut text = String::new();
        // () [] {} 与模板尖括号的总深度
        let mut depth = 0i32;
        // 下一个 token 是否处于操作数位置 (表达式开头 / 刚吃完运算符)
        let mut expect_operand = true;
        while let Some(tok) = self.peek.clone() {
            if depth == 0 && self.is_requires_boundary(&tok, expect_operand) {
                break;
            }
            let kind = match &tok {
                CppTok::C(Tok { kind, .. }) => Some(*kind),
                _ => None,
            };
            match kind {
                // 模板实参表起点: 只有刚吃完一个 primary 时 `<` 才是尖括号
                Some(TokKind::Lt) if !expect_operand => {
                    depth += 1;
                    self.bump();
                    text.push('<');
                },
                // 尖括号闭合: 把 `>>` 拆成两个 `>` (回退一个字符重新 lex)
                Some(TokKind::Gt | TokKind::Shr) if depth > 0 => {
                    depth -= 1;
                    let is_shr = matches!(kind, Some(TokKind::Shr));
                    self.bump();
                    text.push('>');
                    expect_operand = false;
                    if is_shr {
                        self.unget_one_char(CppTok::C(Tok {
                            kind: TokKind::Gt,
                            span: tok.span(),
                            text: ">".to_string(),
                        }));
                    }
                },
                // 顶层 `>`: 比较运算符 (如 `requires sizeof(T) > 4`)
                Some(TokKind::Gt | TokKind::Shr) => {
                    self.bump();
                    text.push_str(&tok_text(&tok));
                    text.push(' ');
                    expect_operand = true;
                },
                Some(TokKind::LParen | TokKind::LBracket | TokKind::LBrace) => {
                    depth += 1;
                    self.bump();
                    text.push_str(&tok_text(&tok));
                    expect_operand = true;
                },
                Some(TokKind::RParen | TokKind::RBracket | TokKind::RBrace) => {
                    if depth > 0 {
                        depth -= 1;
                    }
                    self.bump();
                    text.push_str(&tok_text(&tok));
                    expect_operand = false;
                },
                _ => {
                    self.bump();
                    let s = tok_text(&tok);
                    let sep_needed = !(s.is_empty()
                        || s == "("
                        || s == "["
                        || s == "::"
                        || text.is_empty()
                        || text.ends_with(' ')
                        || text.ends_with('(')
                        || text.ends_with('[')
                        || text.ends_with(':'));
                    if sep_needed {
                        text.push(' ');
                    }
                    text.push_str(&s);
                    text.push(' ');
                    // 运算符/左值关键字后仍需操作数; 其余 (ident/字面量/`)`)
                    // 构成一个已完成的 primary.
                    expect_operand = matches!(
                        &tok,
                        CppTok::C(Tok {
                            kind: TokKind::AndAnd
                                | TokKind::OrOr
                                | TokKind::Not
                                | TokKind::Lt
                                | TokKind::Le
                                | TokKind::Ge
                                | TokKind::EqEq
                                | TokKind::Ne
                                | TokKind::Plus
                                | TokKind::Minus
                                | TokKind::Comma
                                | TokKind::Colon
                                | TokKind::Assign
                                | TokKind::Star
                                | TokKind::KwSizeof
                                | TokKind::KwAlignof
                                | TokKind::KwDecltype,
                            ..
                        }) | CppTok::Kw(CppKw::Noexcept, _)
                    );
                },
            }
        }
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    /// 回退一个字符: 把 `tok` 重新放回 `peek`, 词法器回退一格.
    /// 仅用于拆分 `>>` / `<<` 这类双字符 token (约束文本重建用).
    fn unget_one_char(&mut self, tok: CppTok) {
        if self.lex.pos > 0 {
            self.lex.pos -= 1;
            self.lex.col = self.lex.col.saturating_sub(1);
        }
        self.peek = Some(tok);
    }

    /// `requires` 约束表达式是否在此结束 (仅在顶层括号平衡时调用).
    fn is_requires_boundary(&self, tok: &CppTok, expect_operand: bool) -> bool {
        match tok {
            CppTok::C(Tok {
                kind: TokKind::Semi | TokKind::RBrace | TokKind::LBrace,
                ..
            }) => true,
            CppTok::C(Tok { kind, .. }) => {
                if is_decl_specifier_kind(*kind) {
                    return true;
                }
                // `T f(` / `T *p` / `T &r`: 约束已完整, 后面是声明的返回类型+名字
                if *kind == TokKind::Ident && !expect_operand {
                    return matches!(
                        self.peek_after_peek(),
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident | TokKind::Star | TokKind::Amp | TokKind::LParen,
                            ..
                        }))
                    );
                }
                false
            },
            CppTok::Kw(kw, _) => matches!(
                kw,
                CppKw::Class
                    | CppKw::Static
                    | CppKw::Const
                    | CppKw::Inline
                    | CppKw::Explicit
                    | CppKw::Mutable
                    | CppKw::Volatile
                    | CppKw::Friend
                    | CppKw::Using
                    | CppKw::Namespace
                    | CppKw::Template
                    | CppKw::Typename
                    | CppKw::Constexpr
                    | CppKw::Consteval
                    | CppKw::Constinit
                    | CppKw::Export
                    | CppKw::Virtual
                    | CppKw::Operator
                    | CppKw::New
                    | CppKw::Delete
                    | CppKw::Try
                    | CppKw::Catch
                    | CppKw::Throw
            ),
            CppTok::ColonColon(_) => false,
            CppTok::RawStringLit { .. } => false,
        }
    }

    fn parse_class_decl(&mut self) -> Result<CppDecl, CppParseError> {
        self.expect_kw(CppKw::Class)?;
        let name = self.expect_ident()?;
        // M30.2: 前置声明 `class X;` - no-op (Typedef 占位, lower 不输出;
        // 后续完整定义正常处理). GCC 头大量使用前向声明.
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppDecl::Typedef {
                target: MangleType::Class(name.clone()),
                name,
            });
        }
        let bases = self.parse_base_list()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let mut members = vec![];
        // G22: `class` 体内默认 private, 访问说明符只影响其后的成员
        let mut cur_access = Access::Private;
        let mut member_access: Vec<(String, Access)> = vec![];
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            if self.take_access_spec_or_skip(&mut cur_access) {
                continue;
            }
            // 记录成员解析前的位置, 失败时用于捕获 Opaque 原文
            let member_start = self.capture_start();
            match self.parse_member_decl_with_class(&name) {
                Ok(ds) => {
                    // 一条成员声明可能展开成多个成员 (`int a = 0, b = 1;`)
                    for d in ds {
                        if let Some(key) = member_access_key(&d) {
                            member_access.push((key, cur_access));
                        }
                        members.push(d);
                    }
                },
                Err(e) => {
                    // 深度超限等硬错误不参与容错恢复 (见 parse_top_level 同类处理)
                    if e.is_fatal() {
                        return Err(e);
                    }
                    // M30.2: 记录错误但继续解析, 跳过无法解析的成员到下一个
                    // `;` 或 `}` (与 parse_top_level 容错一致).
                    self.diags.push(e.to_diag(&self.file));
                    self.skip_to_member_end();
                    // 捕获跳过区域的原文, 保存为 Opaque 成员
                    let text = self.capture_src_text(member_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        members.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.bump();
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppDecl::Class(ClassDecl {
            name,
            is_struct: false,
            is_union: false,
            bases,
            members,
            member_access,
        }))
    }

    /// 解析 struct/union 聚合声明 (M30.2: is_union 区分 union 关键字)
    fn parse_aggr_decl(&mut self, is_union: bool) -> Result<CppDecl, CppParseError> {
        self.parse_aggr_decl_impl(is_union, true, None)
            .map(|(d, _, _)| d)
    }

    /// D32: 顶层 (全局/命名空间作用域) 聚合定义, 保留尾随实例声明符。
    ///
    /// `parse_aggr_decl` 只返回类定义, 把 `struct S { ... } s1;` 的 `s1`
    /// 丢弃 (第三返回值仅成员作用域路径消费)。这里补上全局路径: 具 tag
    /// 定义 + 尾随裸实例名时, 额外发一个类型为该聚合 tag 的 `GlobalVar`,
    /// 与类内成员位 (D20/D21) 同构。匿名 + 实例由 `parse_aggr_decl_impl`
    /// 直接返回 `AnonAggr` (sema 拆成合成类 + 变量), 无需在此重复登记。
    fn emit_top_aggr(&mut self, is_union: bool) -> Result<Vec<CppDecl>, CppParseError> {
        let (classdecl, tag, inst) = self.parse_aggr_decl_impl(is_union, true, None)?;
        let mut out = vec![classdecl];
        if let (Some(tagname), Some(inst_name)) = (tag, inst) {
            let kw = if is_union { "union" } else { "struct" };
            out.push(CppDecl::GlobalVar {
                ty: MangleType::Class(format!("{} {}", kw, tagname)),
                name: inst_name,
                init: None,
                is_static: false,
                is_volatile: false,
                is_const: false,
            });
        }
        Ok(out)
    }

    /// 聚合体定义的核心解析。返回 `(声明, 源码里的 tag 名)`。
    ///
    /// * `consume_inst` —— 是否在 `}` 之后吃掉紧跟的实例名 (`union {... } temp;`)。
    ///   `typedef struct {...} Name;` 里那个位置是 **typedef 名**而不是变量名, 必须
    ///   留给调用方按 init-declarator 列表解析。
    /// * `anon_fallback_name` —— 匿名定义 (`struct {...}`) 该用什么名字。C++ 给匿名
    ///   聚合体分配占位名, 而 typedef 场合下它的名字**就是** typedef 名
    ///   ([dcl.type.anon]/1), 由调用方预先扫出后递进来, 这样成员函数体里的类上下文
    ///   (`ctx_name`) 与最终类名一致。
    fn parse_aggr_decl_impl(
        &mut self,
        is_union: bool,
        consume_inst: bool,
        anon_fallback_name: Option<String>,
    ) -> Result<(CppDecl, Option<String>, Option<String>), CppParseError> {
        // 'struct'/'union' already peeked
        self.bump();
        // M30.2: tag 名可选 (`union { ... } temp;` 匿名定义实例成员)
        let name = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) {
            Some(self.expect_ident()?)
        } else {
            None
        };
        // M30.2: 前置声明 `struct X;` - 同 class, no-op 占位.
        if let Some(n) = &name {
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
                return Ok((
                    CppDecl::Typedef {
                        target: MangleType::Class(n.clone()),
                        name: n.clone(),
                    },
                    Some(n.clone()),
                    None,
                ));
            }
        }
        let bases = self.parse_base_list()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // M30.4: 匿名聚合体分配唯一名 (`__anon_aggr_1`, `__anon_aggr_2`, ...)
        // 避免多个匿名 union/struct 共享同名导致构造函数/typeinfo 重复定义.
        let anon_name = name.clone().unwrap_or_else(|| match anon_fallback_name {
            Some(given) => given,
            None => {
                self.anon_counter += 1;
                format!("__anon_aggr_{}", self.anon_counter)
            },
        });
        let ctx_name = anon_name.clone();
        let mut members = vec![];
        // G22: `struct`/`union` 体内默认 public
        let mut cur_access = Access::Public;
        let mut member_access: Vec<(String, Access)> = vec![];
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            if self.take_access_spec_or_skip(&mut cur_access) {
                continue;
            }
            // 记录成员解析前的位置, 失败时用于捕获 Opaque 原文
            let member_start = self.capture_start();
            match self.parse_member_decl_with_class(&ctx_name) {
                Ok(ds) => {
                    // 一条成员声明可能展开成多个成员 (`int a = 0, b = 1;`)
                    for d in ds {
                        if let Some(key) = member_access_key(&d) {
                            member_access.push((key, cur_access));
                        }
                        members.push(d);
                    }
                },
                Err(e) => {
                    self.diags.push(e.to_diag(&self.file));
                    self.skip_to_member_end();
                    // 捕获跳过区域的原文, 保存为 Opaque 成员
                    let text = self.capture_src_text(member_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        members.push(CppDecl::Opaque(text));
                    }
                },
            }
        }
        self.bump();
        // M30.2: 定义后实例名 (`union { ... } temp;` / `struct X {} x;`)
        let inst = if consume_inst
            && matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
            Some(self.expect_ident()?)
        } else {
            None
        };
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        match (name, inst) {
            // 匿名定义 + 实例: AnonAggr 一体发射 (实例名保留, 成员
            // 字段引用 `h->temp.i` 在 C 中合法).
            (None, Some(inst)) => Ok((
                CppDecl::AnonAggr {
                    is_union,
                    members,
                    name: inst,
                },
                None,
                None,
            )),
            // 带 tag 定义: 尾随实例声明符 (`struct X {...} v;`) 交给调用方
            // (成员位需要据此额外发一个成员变量), 顶层位则忽略 —— 第三返回值。
            (Some(n), inst_opt) => Ok((
                CppDecl::Class(ClassDecl {
                    name: n.clone(),
                    is_struct: true,
                    is_union,
                    bases,
                    members,
                    member_access,
                }),
                Some(n),
                inst_opt,
            )),
            // M30.4: 匿名纯定义: 使用唯一占位名 (避免同名构造函数冲突)
            (None, None) => Ok((
                CppDecl::Class(ClassDecl {
                    name: anon_name,
                    is_struct: true,
                    is_union,
                    bases,
                    members,
                    member_access,
                }),
                None,
                None,
            )),
        }
    }

    /// 带类上下文的成员解析: 用于类内 inline 成员函数
    /// 返回展开后的**全部**成员 (一条多声明符的成员变量声明 -> N 个成员).
    fn parse_member_decl_with_class(&mut self, class: &str) -> Result<Vec<CppDecl>, CppParseError> {
        let saved = self.peek.clone();
        let r = self.parse_member_decl()?;
        // 注入类名到 MemberFn / Ctor / Dtor / OperatorFn
        Ok(r.into_iter()
            .map(|d| inject_class_name(d, class, &saved))
            .collect())
    }

    /// G22: 类体循环里的访问说明符处理.
    /// 命中 `public:` / `private:` / `protected:` 时更新 `cur` 并返回 true
    /// (调用方应 `continue`); 其它情况不消耗 token 并返回 false.
    /// 缺 `:` 的畸形输入不会被当作访问说明符 (原样交给成员解析报错).
    fn take_access_spec_or_skip(&mut self, cur: &mut Access) -> bool {
        // 必须 `access-spec` 紧跟 `:` 才算访问说明符; 否则 (如 `public` 后接
        // 别的东西的畸形输入) 原样交给成员解析, 由 parse_member_decl 报错.
        if !matches!(&self.peek, Some(t) if t.is_access_spec()) {
            return false;
        }
        if !matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            }))
        ) {
            return false;
        }
        match &self.peek {
            Some(CppTok::Kw(CppKw::Public, _)) => *cur = Access::Public,
            Some(CppTok::Kw(CppKw::Protected, _)) => *cur = Access::Protected,
            Some(CppTok::Kw(CppKw::Private, _)) => *cur = Access::Private,
            _ => return false,
        }
        self.bump(); // 关键字
        self.bump(); // ':'
        true
    }

    /// 解析基类列表: `: public Base, private virtual B2`
    fn parse_base_list(&mut self) -> Result<Vec<BaseSpec>, CppParseError> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            }))
        ) {
            return Ok(vec![]);
        }
        self.bump();
        let mut bases = vec![];
        loop {
            let mut access = Access::Private; // struct default
            let mut is_virtual = false;
            // access spec
            if self.at(CppKw::Public) {
                self.bump();
                access = Access::Public;
            } else if self.at(CppKw::Private) {
                self.bump();
                access = Access::Private;
            } else if self.at(CppKw::Protected) {
                self.bump();
                access = Access::Protected;
            }
            // virtual keyword
            if self.at(CppKw::Virtual) {
                self.bump();
                is_virtual = true;
            }
            // 基类名允许限定名 (`: ns::Base`, `: A::B::C`) —— [class.derived]/2
            // 的 elaborated-type-specifier 本身就是限定-id。
            let name = self.expect_qualifiable_ident()?;
            // 解析模板实参: Base<T, U>
            let template_args = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(true)
            {
                self.bump(); // 吞 `<`
                             // D196: 同一份实参表闭合算法 (`parse_template_args_until_gt`)。
                             // 这是**类型位置**的副本, 同样漏了 `deferred_gt` 排空, 于是
                             // `Base<Inner<int>> b;` / `wi::int_traits<generic_wide_int<storage>>`
                             // 这类不加空格的嵌套实参表在类型上一样解析失败。
                let (targs, _split_close) = self.parse_template_args_until_gt(1)?;
                let _ = _split_close;
                Some(targs)
            } else {
                None
            };
            bases.push(BaseSpec {
                access,
                is_virtual,
                name,
                template_args,
            });
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
            } else {
                break;
            }
        }
        Ok(bases)
    }

    /// 解析类内**一条**成员声明, 返回它展开出的全部成员.
    ///
    /// 文法里只有成员变量声明这一条形带头带 init-declarator 列表
    /// (`int a = 0, b = 1;` 展成 N 个 `CppDecl::MemberVar`); 其余成员形态
    /// (函数 / ctor / dtor / typedef / 嵌套类 ...) 恒为单元素.
    fn parse_member_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // D68: 类内成员声明同样可以以属性开头 (`__attribute__((...)) int x;` /
        // `[[nodiscard]] int f();`), 先跳过属性前缀再分流。与顶层同一判据。
        self.skip_leading_attributes();
        if let Some(t) = &self.peek {
            if t.is_access_spec() {
                self.bump();
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Colon,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ":",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                return self.parse_member_decl();
            }
        }
        // M18.0: 类内允许 template 成员 (member template), 透传到 parse_template_decl
        if self.at(CppKw::Template) {
            return self.parse_template_decl(false);
        }
        // M54: 类内 `static_assert (...)` ([assert]): 与顶层同一份解析器,
        // 否则它在类体里也会被当成成员变量/成员函数起点而失败.
        if self.at_static_assert_decl() {
            return self.parse_static_assert_decl();
        }
        // 类内 enum 成员: `enum { v = 0 };` / `enum Name { ... };` /
        // `enum class E : T { ... };`. type_traits 等 trait 惯用法
        // (`struct X { enum { value = N }; }`) 依赖它; 之前此分支缺失,
        // enum 落入 parse_member_var 后 expect_ident 失败, 导致整个
        // 类/模板声明被顶层容错逻辑静默丢弃.
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            }))
        ) {
            // M30.2: 仅当 `enum [Name] {` 才是定义; `enum Name member`
            // (elaborated 类型成员, 可带位域) 落到成员变量解析.
            let defines = match self.peek_token_at(1) {
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })) => true,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => matches!(
                    self.peek_token_at(2),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace,
                        ..
                    }))
                ),
                _ => false,
            };
            if defines {
                return Ok(vec![self.parse_enum_decl()?]);
            }
            self.bump();
        }
        // M30.2: 类内 `struct/union/class [Tag] { ... };` 嵌套定义成员 -
        // defines 前瞻 (同 enum 模式); `struct IOB *_chain;` / `class line_maps
        // *line_table;` (elaborated 类型指针成员) 落成员变量解析.
        // `class` 在 C++ 词法里是 `CppTok::Kw(CppKw::Class)` (非 `TokKind`),
        // 不能进 `KwStruct|KwUnion` 的 TokKind match, 故用 `at(CppKw::Class)` 并入
        // 同一分支 —— 下游非-defines 派发 (fnptr / 成员函数 / 成员变量) 与关键字
        // 无关 (peek_token_at 索引一致), 且 `parse_mangle_type` 已把 `class Tag`
        // 与 `struct Tag` 同形编成带 tag key 的 `Class("class Tag")`。
        let at_class_kw = self.at(CppKw::Class);
        if at_class_kw
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwStruct | TokKind::KwUnion,
                    ..
                }))
            )
        {
            let defines = match self.peek_token_at(1) {
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })) => true,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => matches!(
                    self.peek_token_at(2),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace,
                        ..
                    }))
                ),
                _ => false,
            };
            if defines {
                // `class Tag { ... };` 嵌套定义走 parse_class_decl (默认私有访问);
                // `struct/union Tag { ... };` 走 parse_aggr_decl。
                if at_class_kw {
                    return Ok(vec![self.parse_class_decl()?]);
                }
                let is_u = matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwUnion,
                        ..
                    }))
                );
                // D20: `union Tag { ... } val;` / `struct Tag { ... } obj;` ——
                // **具 tag** 的内联定义后面还跟一个成员声明符。匿名定义
                // (`union { .. } temp;`) 由 `parse_aggr_decl` → AnonAggr 一体发射,
                // 但具 tag 时 `parse_aggr_decl` 只发类定义、丢弃尾随实例名 (D18
                // 遗留)。这里直取 `parse_aggr_decl_impl` 的第三返回值 (尾随实例名),
                // 据此额外发一个类型为该聚合 tag 的成员变量 —— libcpp
                // `cpp_token { union cpp_token_u {..} val; }` 的 `token->val.str.len`。
                if matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    }))
                ) {
                    let (classdecl, tag, inst) = self.parse_aggr_decl_impl(is_u, true, None)?;
                    let mut out = vec![classdecl];
                    if let (Some(tagname), Some(inst_name)) = (tag, inst) {
                        let kw = if is_u { "union" } else { "struct" };
                        out.push(CppDecl::MemberVar {
                            ty: MangleType::Class(format!("{} {}", kw, tagname)),
                            name: inst_name,
                            is_mutable: false,
                            is_volatile: false,
                            is_const: false,
                            is_static: false,
                            init: None,
                            bit_width: None,
                        });
                    }
                    return Ok(out);
                }
                return Ok(vec![self.parse_aggr_decl(is_u)?]);
            }
            // 非 defines: `struct/union Tag ...` 是 **elaborated-type-specifier**
            // 类型的成员声明。不能像以前那样直接 `self.bump()` 吃掉关键字 ——
            // 那会把 tag key 丢失, 下游 convert_type 只看到裸 `Class("Tag")`,
            // 无法区分「首次引入的不完整 tag」(B4: `struct __locale_data
            // *__locales[13];`) 与「未声明的名字」。保留关键字让 parse_mangle_type
            // 把它编码成 `Class("struct Tag")` (与全局/形参/局部位置一致), 再据
            // 类型后的 token 判定变量 / 成员函数 / 函数指针。
            let t2 = self.peek_token_at(2);
            let t3 = self.peek_token_at(3);
            let at_lparen = |t: &Option<CppTok>| {
                matches!(
                    t,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                )
            };
            let at_ident = |t: &Option<CppTok>| {
                matches!(
                    t,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    }))
                )
            };
            if at_lparen(&t2) {
                // `struct Tag (*fp)(...)` 函数指针成员
                return Ok(vec![self.parse_member_fnptr()?]);
            }
            if at_ident(&t2) && at_lparen(&t3) {
                // `struct Tag f(...)` 返回结构体的成员函数
                return Ok(vec![self.parse_member_fn_inline()?]);
            }
            // 其余 (`struct Tag *p;` / `struct Tag x;` / `struct Tag arr[N];`) 按成员变量
            return self.parse_member_var();
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Tilde,
                ..
            }))
        ) {
            return Ok(vec![self.parse_dtor()?]);
        }
        // 运算符重载
        if self.is_operator_fn_start() {
            return Ok(vec![self.parse_operator_fn()?]);
        }
        // M30: 类内 typedef 成员 (`typedef T type;`) — 解析并记录
        // 目标类型 (实例化时形参替换), 供 TplMember 引用展开;
        // 本身不产生 C 输出.
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwTypedef,
                ..
            }))
        ) {
            return self.parse_typedef_decl();
        }
        // 跳过 `typedef` 简单形式
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "typedef" {
                // 简单 typedef 跳过
                while let Some(t) = &self.peek {
                    if matches!(
                        t,
                        CppTok::C(Tok {
                            kind: TokKind::Semi,
                            ..
                        })
                    ) {
                        break;
                    }
                    self.bump();
                }
                self.bump();
                return self.parse_member_decl();
            }
        }
        // M17.0: `mutable` 是成员变量修饰, 跳过然后 parse_member_var
        if self.at(CppKw::Mutable) {
            self.bump();
            return self.parse_member_var();
        }
        // M30.2: `__extension__` GNU 前缀成员 - 跳过后按普通成员解析
        // (`__extension__ unsigned long long int __a;` rand48 组合).
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "__extension__" {
                self.bump();
                return self.parse_member_decl();
            }
        }
        // M17.0: `explicit` 是 ctor 修饰, 跳过然后 parse_ctor
        if self.at(CppKw::Explicit) {
            self.bump();
            return Ok(vec![self.parse_ctor()?]);
        }
        // M17.0: `friend` 是自由函数/类声明标记, 跳过然后递归
        if self.at(CppKw::Friend) {
            self.bump();
            return Ok(vec![self.parse_friend_decl()?]);
        }
        // M17.0: `using Base::Base;` 继承构造 - 类内合法
        if self.at(CppKw::Using) {
            return Ok(vec![self.parse_using_decl()?]);
        }
        // M17.0: `volatile` 单独出现时可能是 volatile 成员函数限定,
        // 但通常与 const 连用 (const volatile); 这里当 cv 限定跳过
        if self.at(CppKw::Volatile) {
            self.bump();
            return self.parse_member_decl();
        }
        // [class.static]/[class.static.data]: `static` 是声明说明符, 必须进入 AST。
        // 过去它在类体里被直接吐掉: `static int f()` 变成普通成员函数 (调用点被迫
        // 凑一个 `this`), `static const int N = 7` 则整条降级成 Opaque —— traits 的
        // `integral_constant::value` 因此根本不存在。这里先记下方位, 解析完剩下的
        // 声明后把静态性回到产物上 (成员函数 / 数据成员两条路径共用一个入口)。
        if self.at(CppKw::Static) {
            self.bump();
            let mut ds = self.parse_member_decl()?;
            for d in &mut ds {
                match d {
                    CppDecl::MemberFn { is_static, .. } | CppDecl::MemberVar { is_static, .. } => {
                        *is_static = true
                    },
                    _ => {},
                }
            }
            return Ok(ds);
        }
        // D-LINKAGE: 类体内的前导 `inline` 是**显式**模糊链接说明符, 必须回到
        // 产物上 (与下面 `static` 臂同一手法: 先记位, 解析完剩下的声明再写回)。
        // 类体内定义本来就隐式 inline (`inject_class_name` 的
        // [`inline_of_definition`]), 所以这一位对**定义**是冗余的; 它真正不可替代
        // 的地方是「声明 + 类外定义」的组合 (`struct S { inline int f(); };
        // inline int S::f(){}` —— [dcl.fct.spec]/4 里inline 属性跨声明合并),
        // 以及 pure-virtual / deleted 这类无体形态。
        if self.at(CppKw::Inline)
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwInline,
                    ..
                }))
            )
        {
            self.bump();
            let mut ds = self.parse_member_decl()?;
            for d in &mut ds {
                match d {
                    CppDecl::MemberFn { is_inline, .. }
                    | CppDecl::Ctor { is_inline, .. }
                    | CppDecl::Dtor { is_inline, .. }
                    | CppDecl::OperatorFn { is_inline, .. } => *is_inline = true,
                    // 类内 `friend` 声明走 FreeFn 形态: 友元函数的 inline 属性
                    // 同样由这一位给出 ([dcl.fct.spec]/4])。
                    CppDecl::FreeFn { is_inline, .. } => *is_inline = true,
                    _ => {},
                }
            }
            return Ok(ds);
        }
        // M17.0: `noexcept` / `override` / `final` / `constexpr` 单独出现
        // 是成员函数后置修饰, 跳过
        if self.at(CppKw::Noexcept)
            || self.at(CppKw::Override)
            || self.at(CppKw::Final)
            || self.at(CppKw::Constexpr)
            || self.at(CppKw::Consteval)
        {
            self.bump();
            return self.parse_member_decl();
        }
        // `virtual` -> 跳到下个非 virtual 修饰, 由 parse_member_fn_inline / parse_dtor 决定
        if self.at(CppKw::Virtual) {
            // 跳过后看是 ~ (dtor) 还是 type (fn)
            let next_is_tilde = if let Some(t2) = self.peek_token_at(1) {
                matches!(
                    t2,
                    CppTok::C(Tok {
                        kind: TokKind::Tilde,
                        ..
                    })
                )
            } else {
                false
            };
            if next_is_tilde {
                return Ok(vec![self.parse_dtor()?]);
            }
            return Ok(vec![self.parse_member_fn_inline()?]);
        }
        // M30.2: 通用函数指针成员检测 `RetType (*name)(params);`
        // 支持关键字返回类型 (`bool (*f)(...)`, `int (*f)(...)`,
        // `void (*f)(...)`) 和多 token 返回类型 (`const char *(*f)(...)`,
        // `cpp_hashnode *(*f)(...)`).  扫描 `(*` 模式, 在 `;` 前找到
        // 则判定为函数指针成员.
        //
        // 扫描必须限于**当前声明**: 之后成员的函数指针形参
        // (`O() {} int m(int (*f)(int)) { ... }`) 里的 `(*` 不能把前面的 ctor
        // 或普通成员函数劫持成函数指针成员, 否则整条声明连同其后所有成员
        // 一起降级成 Opaque. 另外只有声明的第一个 `(` 紧跟 `*` 才是
        // `Ret (*name)(...)` 形态.
        {
            let mut k = 0;
            loop {
                match self.peek_token_at(k) {
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                    | None => break,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace | TokKind::RBrace,
                        ..
                    })) => break,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    })) => {
                        if matches!(
                            self.peek_token_at(k + 1),
                            Some(CppTok::C(Tok {
                                kind: TokKind::Star,
                                ..
                            }))
                        ) {
                            return Ok(vec![self.parse_member_fnptr()?]);
                        }
                        break;
                    },
                    _ => {},
                }
                k += 1;
            }
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            ..
        })) = &self.peek
        {
            let second = self.peek_token_at(1);
            match second {
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                })) => {
                    // M30.2: `Ret (*name)(args);` 类内函数指针成员
                    // (cpp_hash_table::alloc_node 等) - ctor 形态是 `Name(`,
                    // fnptr 形态是 `Name (*`, 以 `(` 后是否 `*` 区分.
                    if matches!(
                        self.peek_token_at(2),
                        Some(CppTok::C(Tok {
                            kind: TokKind::Star,
                            ..
                        }))
                    ) {
                        return Ok(vec![self.parse_member_fnptr()?]);
                    }
                    return Ok(vec![self.parse_ctor()?]);
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => {
                    let third = self.peek_token_at(2);
                    match third {
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        })) => {
                            return Ok(vec![self.parse_member_fn_inline()?]);
                        },
                        _ => return self.parse_member_var(),
                    }
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                })) => {
                    // M11 stdlib: typedef 指针类型成员变量 `dccpp_ostream* p_;`
                    // M18.0: 但是 `Type* name(...)` 是函数声明, 要先看 peek[2..]
                    let third = self.peek_token_at(2);
                    if let Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    })) = third
                    {
                        let fourth = self.peek_token_at(3);
                        if matches!(
                            fourth,
                            Some(CppTok::C(Tok {
                                kind: TokKind::LParen,
                                ..
                            }))
                        ) {
                            return Ok(vec![self.parse_member_fn_inline()?]);
                        }
                    }
                    return self.parse_member_var();
                },
                Some(CppTok::Kw(_, _)) => {
                    // 第二 token 是关键字: 可能是 `class operator+` (operator fn)
                    if self.is_operator_fn_start() {
                        return Ok(vec![self.parse_operator_fn()?]);
                    }
                    return Err(CppParseError::Unsupported("class member", self.span()));
                },
                Some(CppTok::ColonColon(_)) => {
                    // M52: 限定名开头的成员声明 (`std::suspend_always m() { ... }`
                    // / `Inner::value_type v_;`) —— 详见 parse_member_decl_qualified.
                    return self.parse_member_decl_qualified();
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Amp, ..
                })) => {
                    // M11 stdlib: `T& operator=()` - 返回引用的 operator
                    // 必须确保 & 后面是 `operator` 关键字, 不是普通 ident
                    // (避免 `ostream& cout();` 这种自由函数被误判)
                    // M26.1: 引用成员 `T& m_;` 保留类型 T (不再丢失为占位)
                    let ty_text = if let Some(CppTok::C(Tok { text, .. })) = &self.peek {
                        text.clone()
                    } else {
                        String::new()
                    };
                    self.bump(); // 跳过 T
                    self.bump(); // 跳过 &
                    if matches!(&self.peek, Some(CppTok::Kw(CppKw::Operator, _))) {
                        return Ok(vec![self.parse_operator_fn()?]);
                    }
                    // M18.0: `T& m_;` 类内引用成员变量
                    if let Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) = &self.peek
                    {
                        // `T& m(args) ...` 是**返回引用的成员函数** (链式 `operator+=`
                        // / setter 的常见形态), 只有 `T& m;` / `T& m = ...` 才是
                        // 引用数据成员; 之前无条件当数据成员, 于是函数本体与
                        // 其后所有成员一起被降级成 Opaque (sema 报 member not found).
                        if matches!(
                            self.peek_token_at(1),
                            Some(CppTok::C(Tok {
                                kind: TokKind::LParen,
                                ..
                            }))
                        ) {
                            let ret = MangleType::lref(Box::new(MangleType::Class(ty_text)));
                            // 无显式 `inline` 前缀 (本分支从返回类型起手), 隐式那一半
                            // 由 `parse_member_fn_after_ret` 自己按「有函数体」补。
                            return Ok(vec![self.parse_member_fn_after_ret(ret, false, false)?]);
                        }
                        let name = text.clone();
                        self.bump();
                        // 默认初始化 0; lower 时引用降级为指针
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Semi,
                                ..
                            }))
                        ) {
                            self.bump();
                        }
                        return Ok(vec![CppDecl::MemberVar {
                            ty: MangleType::lref(Box::new(MangleType::Class(ty_text))),
                            name,
                            is_mutable: false,
                            is_volatile: false,
                            is_const: false,
                            is_static: false,
                            init: None,
                            bit_width: None,
                        }]);
                    }
                    return Err(CppParseError::Unsupported("T& member", self.span()));
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                })) => {
                    // `Template<Args> name;` / `Template<Args> name(...) {...}` ——
                    // **template-id 作成员类型**. 旧代码的 ident 起始分支只枚举了第二
                    // token 为 `(` / ident / `*` / `&` / 关键字 / `::` 五种形态, 独独漏了
                    // `<`, 于是整条声明落进下面的 `Err(Unsupported("class member"))`,
                    // 被顶层容错降级成 `CppDecl::Opaque`: sema 表现为
                    // `undeclared identifier: m_ranges` / `member 'x' not found`
                    // (libcpp `rich-location.h` 的 `semi_embedded_vec<...> m_ranges;`
                    // 正是 12/16 TU 的统一首错).
                    // `parse_member_decl_qualified` 用 `parse_mangle_type` 作单一语法真源
                    // 吞掉 `Template<Args>` 再据其**后续** token 判定 变量/成员函数/函数指针,
                    // 对 template-id 类型与限定名类型同样适用; 解析失败会整体回滚,
                    // 保持原有错误路径不变 (不新增任何静默降级).
                    return self.parse_member_decl_qualified();
                },
                _ => return Err(CppParseError::Unsupported("class member", self.span())),
            }
        }
        // M52: 前导 `::` 的限定名成员声明 (`::std::true_type is_ok() { ... }`)
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            return self.parse_member_decl_qualified();
        }
        // M9: 成员函数以类型关键字开头 (`int get() ...`, `void set(int) ...` 等)
        // M11 stdlib: 同样支持 C++ 关键字开头 (`const T& method()`) 与类型关键字 +
        // * + 名 (`const void* data()`)
        let is_type_kw_or_qual = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwVoid
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwInt128
                    | TokKind::KwUInt128
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
                    | TokKind::KwConst
                    | TokKind::KwVolatile
                    | TokKind::KwStatic
                    | TokKind::KwInline
                    | TokKind::KwBool
                    | TokKind::KwAuto
                    | TokKind::KwAtomic
                    | TokKind::KwRestrict,
                ..
            }))
        ) || matches!(
            &self.peek,
            Some(CppTok::Kw(CppKw::Const | CppKw::Volatile | CppKw::Static, _))
        );
        if is_type_kw_or_qual {
            // M11 stdlib: 如果是 `Type operator ...` 模式, 走 parse_operator_fn
            if self.is_operator_fn_start() {
                return Ok(vec![self.parse_operator_fn()?]);
            }
            // M18.0: 跳过 const/volatile/static 限定后再判定 fn/var
            // 否则 `static dccpp_time_point now()` 会被错判为 var.
            // 流程: 跳限定 -> 跳 typedef 类型 ident (后跟 ident/* /&)
            //      -> 跳 * 和 & -> 看 name_pos+1 是否是 `(`.
            let mut j = 1;
            // 跳过 const/volatile/static 限定
            while matches!(
                self.peek_token_at(j),
                Some(CppTok::Kw(CppKw::Const | CppKw::Volatile | CppKw::Static, _))
            ) {
                j += 1;
            }
            // 跳过额外的类型关键字 (例: `void*`, `long long`, `unsigned char` 等)
            // 或 typedef 标识符 (例: `FILE*`, `size_t f`, `MyType&`,
            // `dccpp_time_point now()`)
            while let Some(tok) = self.peek_token_at(j) {
                if let CppTok::Kw(k, _) = &tok {
                    if matches!(k, CppKw::Inline | CppKw::Static | CppKw::Const | CppKw::Volatile) {
                        j += 1;
                        continue;
                    }
                }
                if let CppTok::C(t) = &tok {
                    if matches!(
                        t.kind,
                        TokKind::KwVoid
                            | TokKind::KwInt
                            | TokKind::KwChar
                            | TokKind::KwShort
                            | TokKind::KwLong
                            | TokKind::KwFloat
                            | TokKind::KwDouble
                            | TokKind::KwSigned
                            | TokKind::KwUnsigned
                            | TokKind::KwInt128
                            | TokKind::KwUInt128
                            | TokKind::KwInline
                            | TokKind::KwBool
                    ) {
                        j += 1;
                        continue;
                    }
                }
                // typedef / 用户类型 ident: 仅当后面紧跟 `*` / `&` / 另一个 ident
                // 时才认为是类型, 单 ident 视为函数名
                if let CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }) = &tok
                {
                    let next = self.peek_token_at(j + 1);
                    if matches!(
                        next,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Star | TokKind::Amp,
                            ..
                        }))
                    ) | matches!(
                        next,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) {
                        j += 1;
                        continue;
                    }
                }
                break;
            }
            // 跳过 * 和 &
            loop {
                while matches!(
                    self.peek_token_at(j),
                    Some(CppTok::Kw(CppKw::Const | CppKw::Volatile | CppKw::Static, _))
                ) {
                    j += 1;
                }
                if matches!(
                    self.peek_token_at(j),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star | TokKind::Amp,
                        ..
                    }))
                ) {
                    j += 1;
                } else {
                    break;
                }
            }
            // 此时 token[j] 应是 ident 函数名
            let name_tok = self.peek_token_at(j);
            let is_fn = matches!(
                name_tok,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) && matches!(
                self.peek_token_at(j + 1),
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            );
            // M30.2: `Ret (*name)(args);` 函数指针成员 (类型词起始形态)
            let is_fnptr = matches!(
                name_tok,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) && matches!(
                self.peek_token_at(j + 1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            );
            if is_fn {
                return Ok(vec![self.parse_member_fn_inline()?]);
            }
            if is_fnptr {
                return Ok(vec![self.parse_member_fnptr()?]);
            }
            // 成员变量: 一条声明可能携多个 init-declarator
            return self.parse_member_var();
        }
        // D201-B: 类内 `decltype(auto) mf() { ... }` —— `is_type_kw_or_qual` 的
        // token 集合同样不含 `CppKw::Decltype`, 于是整条成员声明落到下面的
        // `Err(Unsupported("class member"))`, 被类体容错降级成成员位 `Opaque`
        // (**静默丢成员**), 调用点才报 `member 'mf' not found`。这里与顶层用
        // 同一条判据 (`at_decltype_auto_fn_start`), 交给 `parse_member_fn_inline`
        // —— 它的返回类型直接走 `parse_mangle_type`, 那里已有 `decltype(auto)`
        // → `MangleType::DecltypeAuto` 的唯一识别支, sema 的
        // `deduced_ret_mode` 再按 [dcl.type.auto.deduct]/3 反推, 全程不新增真源。
        if self.at_decltype_auto_fn_start() {
            return Ok(vec![self.parse_member_fn_inline()?]);
        }
        Err(CppParseError::Unsupported("class member", self.span()))
    }

    /// M52: 类内**限定名类型**成员声明的统一分发入口.
    ///
    /// 根因: `parse_member_decl` 的 ident 起始分支只枚举了第二 token 为
    /// `(` / ident / `*` / `&` / 关键字 五种形态, `Ident ::` (限定名) 直接落进
    /// `Err(Unsupported("class member"))` —— 顶层容错于是把**整条**成员声明降级
    /// 成 `CppDecl::Opaque` (sema 表现: "member 'm' not found"), 协程 stdlib 头
    /// 当时只能改写成全局 typedef 绕过.
    ///
    /// 修法: 用类型解析器自身 (`parse_mangle_type` 已支持 `a::b::c` / `<T>` /
    /// `*` / `&` / const 限定) 作为语法单一真源吞掉返回类型, 只据其**后续
    /// token** 判定函数 / 函数指针 / 变量, 然后回滚状态交由既有分发器从声明
    /// 起点重解 (结果确定, 代价可忽), 不新增任何静默降级分支.
    fn parse_member_decl_qualified(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        let saved_deferred_gt = self.deferred_gt;
        let saved_nttp_angle_stop = self.nttp_angle_stop;
        let rollback = |s: &mut Self| {
            s.lex = saved_lex.clone();
            s.peek = saved_peek.clone();
            s.deferred_gt = saved_deferred_gt;
            s.nttp_angle_stop = saved_nttp_angle_stop;
        };
        // 先窥探类型是否能被解析; 解不了则保留原有错误路径 (不新增降级).
        if self.parse_mangle_type().is_err() {
            rollback(self);
            return Err(CppParseError::Unsupported("class member", self.span()));
        }
        let tok1 = self.peek.clone();
        let is_operator = matches!(&tok1, Some(CppTok::Kw(CppKw::Operator, _)));
        let is_fn = (matches!(
            &tok1,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        )) || is_operator;
        let is_fnptr = matches!(
            &tok1,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        );
        rollback(self);
        if is_operator {
            return Ok(vec![self.parse_operator_fn()?]);
        }
        if is_fn {
            return Ok(vec![self.parse_member_fn_inline()?]);
        }
        if is_fnptr {
            return Ok(vec![self.parse_member_fnptr()?]);
        }
        // 变量分支: 一条声明可能带多个 init-declarator
        self.parse_member_var()
    }

    /// 判断当前位置是否是链接规范 `extern "C" ...` 的起始。
    ///
    /// 只看到 `extern` + 字符串字面量为止: 后面跟 `{` 是**块形态**
    /// (`extern "C" { ... }`), 否则是**单声明形态** (`extern "C" int f();`)。
    /// 两种形态必须一起识别, 否则单声明形态会在 `extern` 之后撞上字符串
    /// 字面量而解析失败, 整条声明被降级成 `CppDecl::Opaque` —— native 后端
    /// 随即报 "unsupported opaque declaration", 整个 TU 退回 legacy 路径。
    fn at_linkage_spec(&self) -> bool {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwExtern,
                ..
            }))
        ) {
            return false;
        }
        // 第二个 token 必须是字符串字面量 (链接规范名, 如 "C" / "C++")
        matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                ..
            }))
        )
    }

    /// 解析链接规范: `extern "C" linkage-body` 的两种形态。
    ///
    /// 块形态 ([link.spec]/3 的第二形式) 透传原文为 [`CppDecl::RawExternC`],
    /// 因为 C 头语法 (`struct xxx;` 等) 不一定被 dcc++ 完整支持;
    /// 单声明形态则剥掉 `extern "字符串"` 前缀后按同一条声明继续解析。
    fn parse_linkage_spec(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // 记下 `extern` 关键字前的位置, 块形态截取原文时直接拿整段
        let full_start = self.lex.pos - "extern".len();
        self.bump(); // consume 'extern'
                     // [link.spec]/2: 一个 linkage-specification 可以带多个链接字符串
                     // (`extern "C" "ISO"`), 逐个吃掉。
        loop {
            if let Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                ..
            })) = &self.peek
            {
                self.bump();
            } else {
                break;
            }
        }
        // [dcl.attr]: linkage-spec 与内部声明/块之间可以插入属性序列 ——
        // glibc++ 里大量出现 `extern "C++" __attribute__((__noreturn__,
        // __always_inline__)) inline void __terminate() noexcept { ... }`
        // (`<exception>`/`<bits/exception.h>`) 与 `extern "C" __attribute__
        // ((...))` 形态。不容忍则整条声明被块容错降级 Opaque, libcpp 卡住。
        self.skip_attribute_specifier_seq();
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            // 单声明形态: `extern "C" int f();` / `extern "C" void g() { ... }`
            return self.parse_decl_list_carrying_spec();
        }
        // 跳过 `extern "C" {` 部分。此刻 `self.peek` 就是 `{`, 而 lexer 已把
        // `{` 扫掉 —— 故 `self.lex.pos` 恰指向 `{` **之后**的字节, 即块体起点。
        // (必须在 bump 之前取: bump 后 peek 会预读到下一个 token, `lex.pos`
        // 变成那个 token 的末尾, 于是首个关键字 —— 如 `typedef` —— 被切掉。)
        let inner_start = self.lex.pos;
        self.bump();
        // D70: 吃掉 `{`。花括号深度匹配找终止 `}`。**边界必须在遇到终止 `}` 时、bump
        // 之前捕获**: `self.lex.pos` 恒等于当前 peek token 的**字节末尾**, 一旦
        // bump 就跳到下一个 token, 原文截取会多吞/少吞一个 token (旧缺陷: 块体
        // 起点少 `typedef` 一段、块体末尾把闭合 `}` 也吞进子解析输入)。
        let mut depth = 1i32;
        let mut inner_end = inner_start;
        let mut body_end = self.lex.pos;
        while let Some(t) = self.peek.clone() {
            match t {
                CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }) => {
                    self.bump();
                    depth += 1;
                },
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                }) => {
                    // self.lex.pos = 本 `}` 之后一个字节。
                    if depth == 1 {
                        inner_end = self.lex.pos.saturating_sub(1); // `}` 起始 (块体不含它)
                        body_end = self.lex.pos; // `}` 之后 (整段含它)
                        self.bump();
                        break;
                    }
                    self.bump();
                    depth -= 1;
                },
                _ => {
                    self.bump();
                },
            }
        }
        // 截取原文: 整段 `extern "C" { ... }` (body_end 已在终止 `}` 处定妥)
        // full_start 是 `extern` 关键字起始, body_end 是 `}` 之后
        let full_text = if full_start <= body_end && body_end <= self.lex.src.len() {
            String::from_utf8_lossy(&self.lex.src[full_start..body_end]).to_string()
        } else {
            String::new()
        };
        // D70: 块体在**主解析器**里解析一次 (用一个隔离的子解析器, 语义与旧
        // `sema` 中的一次性子解析等价), 得到真实声明并把其编译期常量表回灌进
        // `self`, 使 `extern "C"` 头里的枚举量 / constexpr 对后续折叠可见。
        // 解析失败 (仅致命错误) 时退化为空 decls + 不并入常量, 与原「整块忽略」
        // 行为一致; 原文仍完整保留给 `lower`, C 链接语义不受影响。
        let inner = if inner_start <= inner_end && inner_end <= self.lex.src.len() {
            String::from_utf8_lossy(&self.lex.src[inner_start..inner_end]).to_string()
        } else {
            String::new()
        };
        let decls = if inner.trim().is_empty() {
            vec![]
        } else {
            let mut sub = CppParser::new(inner.as_bytes(), "<extern-c>");
            // D70: 匿名聚合/枚举的唯一名计数器 (`__anon_aggr_N` / `__anon_enum_N`)
            // 必须**跨子解析器连续**。`anon_counter` 在每个新 `CppParser` 里从 0 起,
            // 若不让子解析器接续主解析器的计数, 则块内**无名**的匿名类型会拿到与
            // 主解析器 (以及其它每个从 0 重启的 extern "C" 块) **同号**的名字, sema
            // 按名字登记类时发生碰撞。前进: 子解析器继承主计数器; 后退: 把子解析器
            // 消耗后的计数回卷进主解析器 —— 保证含全部块在内一次翻译里匿名名全局唯一。
            sub.anon_counter = self.anon_counter;
            // D-GNU-INLINE-FIX: 子解析器必须继承主解析器已知的类型名，否则
            // `extern "C"` 内联函数体里用 `mp_limb_t` 这种外部 typedef 声明局部
            // 变量时，子解析器的 `ensure_type_names` 只扫块内文本，找不到外部
            // typedef，`mp_limb_t` 就被误解析为标识符表达式 → sema 报
            // "identifier 'mp_limb_t' is not a value"。
            //
            // 主解析器的 `type_names` 是**惰性**扫描 `self.src` (整个 TU 原文) 得到
            // 的，块外的 `typedef ... mp_limb_t;` 一定在其中。这里在创建子解析器前
            // 显式 `ensure_type_names()` 强制播种 (若已播种则 no-op)，再把集合并给
            // sub；sub 自己的 `ensure_type_names` 后续只会再补块内新 typedef，不会
            // 覆盖继承来的名字。幂等合并：仅播种与复制，不动任何现有逻辑。
            self.ensure_type_names();
            for name in &self.type_names {
                sub.type_names.insert(name.clone());
            }
            sub.type_names_seeded = true;
            match sub.parse_top_level() {
                Ok(decls) => {
                    self.anon_counter = sub.anon_counter;
                    self.absorb_fold_tables(&sub);
                    decls
                },
                // 子解析仅对**致命**错误返回 Err; 退化为空 decls + 不并入常量,
                // 与原「整块不透传内容」行为一致, 原文仍完整保留给 `lower`.
                Err(_) => vec![],
            }
        };
        Ok(vec![CppDecl::RawExternC(full_text, decls)])
    }

    /// D70: 把 `extern "C"` 块体子解析器攒下的编译期常量表并回主解析器。
    ///
    /// 只并入**折叠输入** (常量值 / 全局对象类型 / constexpr 函数) 与**已知类型名集**,
    /// 不动主解析器的类/符号注册表 —— 保证主解析器的声明输出与旧路径逐字一致 (块
    /// 仍是一条 `RawExternC`), 只额外让常量折叠与 `sizeof(T)` / `typeid(T)` 的类型↔
    /// 表达式消歧能看到块内的量/名。同名冲突走与顶层一致的保守规则 (值不同 -> 标为
    /// 歧义不折), 绝不猜值。
    fn absorb_fold_tables(&mut self, sub: &CppParser) {
        for (name, v) in &sub.int_consts {
            if let Some(v) = v {
                self.record_int_const(name, *v);
            }
        }
        for (name, ty) in &sub.global_obj_tys {
            self.record_global_obj_ty(name, ty);
        }
        for (name, f) in &sub.constexpr_fns {
            self.constexpr_fns
                .entry(name.clone())
                .or_insert_with(|| f.clone());
        }
        // D70: 块内 `typedef struct {...} mydiv_t;` 的类型名由子解析器的 AST 路径
        // (`parse_typedef_aggr_decl` -> `register_type_name`) 登记在**子解析器**里。
        // 若不并回主解析器的 `type_names`, 块外 `sizeof(mydiv_t)` / `typeid(mydiv_t)`
        // 的「括号里是类型还是表达式」消歧就会把 mydiv_t 误当普通标识符 → 下游
        // `build_expr(Ident)` 报 `identifier 'mydiv_t' is not a value` (顶层同名 typedef
        // 因直接登记进主解析器而正常)。并入子解析器已知的类型名 (集合并, 幂等)。
        for name in &sub.type_names {
            self.type_names.insert(name.clone());
        }
    }

    /// 解析 typedef <decl-specifier> <init-declarator 列表>; (M11 stdlib)
    ///
    /// typedef 的声明同样遵守「一条声明 = decl-specifier + init-declarator 列表」
    /// 的文法, 故按声明符展开成 N 个 [`CppDecl::Typedef`] 返回。
    fn parse_typedef_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // 跳过 `typedef`
        self.bump();
        // M30.2: `typedef __typeof__(expr) Name;` (glibc nullptr_t) -
        // depth 跳过 __typeof__ 的括号表达式, 与 decltype 同等处理.
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "__typeof__" || text == "__typeof" || text == "typeof" {
                self.bump();
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) {
                    let mut depth = 0i32;
                    while let Some(t) = self.peek.clone() {
                        match t {
                            CppTok::C(Tok {
                                kind: TokKind::LParen,
                                ..
                            }) => {
                                depth += 1;
                                self.bump();
                            },
                            CppTok::C(Tok {
                                kind: TokKind::RParen,
                                ..
                            }) => {
                                self.bump();
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            },
                            _ => {
                                self.bump();
                            },
                        }
                    }
                }
                // M30.2: __typeof__(expr) 即目标类型本身; 跳过后的下一
                // 个 ident 是 typedef 名 (glibc nullptr_t)。逗号之后还可以跟更多
                // declarator (`typedef __typeof__(x) A, *B;`) —— 同一条声明的
                // init-declarator 列表, 逐个展开成各自的别名。
                let typeof_spec = DeclSpec {
                    ty: MangleType::Int,
                    is_static: false,
                    is_volatile: false,
                    is_const: false,
                };
                let mut typeof_decls: Vec<CppDecl> = Vec::new();
                loop {
                    let layers = self.parse_declarator_ptr_layers()?;
                    let name = self.expect_ident()?;
                    // 类型名登记 (`sizeof(T)` / `typeid(T)` 消歧) 以 AST 为单一
                    // 真源: 逗号后的每个 declarator 名都是类型名。
                    self.register_type_name(&name);
                    let d = InitDeclarator {
                        layers,
                        array_dims: Vec::new(),
                        fn_params: None,
                        name,
                        init: None,
                        bit_width: None,
                    };
                    typeof_decls.push(CppDecl::Typedef {
                        target: d.full_ty(&typeof_spec),
                        name: d.name,
                    });
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                }
                return Ok(typeof_decls);
            }
        }
        // `typedef <struct|union|enum> [tag] { ... } Name;` 定义形态必须按**定义**
        // 处理 (见 [`Self::parse_typedef_aggr_decl`])。
        if self.at_aggr_definition() {
            return self.parse_typedef_aggr_decl();
        }
        // M30: 解析目标类型 (parse_mangle_type 覆盖 builtin/类名/
        // 模板实例/限定名/指针). 失败时回退 lex 状态并退化为旧跳过
        // 逻辑: 其余无法简单解析的 typedef 仍走 no-op 路径 (target 置 Int)。
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        let mut fp_name: Option<String> = None;
        // 函数指针别名的**完整**目标类型 `Pointer(Function{ret, params})`。
        let mut fp_fn_ty: Option<MangleType> = None;
        let target = match self.parse_mangle_type() {
            Ok(t) => {
                // M30.2: 函数指针 typedef `Ret (*name)(args);` - 返回类型
                // 解析成功后名字在括号内 (`void (*new_handler)()`).
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) && matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                ) {
                    self.bump(); // (
                    self.bump(); // *
                                 // `(*const cb)` / `(*volatile cb)`: `*` 与别名之间可夹
                                 // cv-qualifier, 与参数表路径同一消化方式.
                    loop {
                        if self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                            self.bump();
                            continue;
                        }
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Star | TokKind::KwConst | TokKind::KwVolatile,
                                ..
                            }))
                        ) {
                            self.bump();
                            continue;
                        }
                        break;
                    }
                    fp_name = Some(self.expect_ident()?);
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        self.bump(); // )
                    }
                    // 参数组 `(Args)` 必须**解析**成真实参数类型: 别名登记的
                    // 目标类型是 `Pointer(Function{ret, params})`, 只按深度吞掉
                    // `*` 与参数表会把别名塌成**返回类型** —— 于是每个用该别名的
                    // 声明 (变量/成员/形参) 都拿到 `Void`, `(*p->u.handler)(pfile)`
                    // 报 `dereference of non-pointer type [DIAG ty=Void]`
                    // (libcpp directives.cc:2053, 缺陷 D39).
                    // 参数表语法不认时回退 lex 状态并按深度跳过 (嵌套括号内的
                    // 逗号不影响), 绝不把一条原先吞得下的 typedef 升级成硬错.
                    // 例: `typedef int (*cb)(void*, void*);`
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    ) {
                        let saved_fp_lex = self.lex.clone();
                        let saved_fp_peek = self.peek.clone();
                        let fn_params = match self.parse_param_list() {
                            Ok(ps) => ps.into_iter().map(|(_, ty)| ty).collect(),
                            Err(_) => {
                                self.lex = saved_fp_lex;
                                self.peek = saved_fp_peek;
                                let mut depth = 0i32;
                                while let Some(t) = self.peek.clone() {
                                    match t {
                                        CppTok::C(Tok {
                                            kind: TokKind::LParen,
                                            ..
                                        }) => {
                                            depth += 1;
                                            self.bump();
                                        },
                                        CppTok::C(Tok {
                                            kind: TokKind::RParen,
                                            ..
                                        }) => {
                                            self.bump();
                                            depth -= 1;
                                            if depth == 0 {
                                                break;
                                            }
                                        },
                                        _ => {
                                            self.bump();
                                        },
                                    }
                                }
                                Vec::new()
                            },
                        };
                        fp_fn_ty = Some(MangleType::ptr(Box::new(MangleType::Function {
                            ret: Box::new(t.clone()),
                            params: fn_params,
                        })));
                    }
                }
                // M30.2: `typedef struct Tag { ... } Name;` - 带 tag 的
                // 定义形态 parse_mangle_type 消费 `struct Tag` 后返回 Ok,
                // typedef 真名在 brace 定义之后; depth 跳过成员体.
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBrace,
                        ..
                    }))
                ) {
                    let mut depth = 0i32;
                    while let Some(t) = self.peek.clone() {
                        match t {
                            CppTok::C(Tok {
                                kind: TokKind::LBrace,
                                ..
                            }) => {
                                depth += 1;
                                self.bump();
                            },
                            CppTok::C(Tok {
                                kind: TokKind::RBrace,
                                ..
                            }) => {
                                self.bump();
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            },
                            _ => {
                                self.bump();
                            },
                        }
                    }
                }
                t
            },
            Err(_) => {
                self.lex = saved_lex;
                self.peek = saved_peek;
                // M30.2: 回退路径统一 "定位 typedef 名". 形态覆盖:
                //   a. `struct/union/enum [Tag] { ... } Name;` (定义,
                //      glibc max_align_t / __fsid_t; body 内成员名会提前
                //      终止简单跳过, 必须先按定义形态处理)
                //   b. `decltype ( ... ) Name;` (C++11 nullptr_t)
                //   c. `Ret (* Name) (Args);` (函数指针, 名在括号内)
                //   d. 其余: 跳过类型关键字 / `*` / `&` / 括号 depth.
                // a: struct/union/enum 定义.
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum,
                        ..
                    }))
                ) {
                    self.bump();
                    // 可选 tag 名: 仅当下一个是 `{` 才吃掉.
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) && matches!(
                        self.peek_token_at(1),
                        Some(CppTok::C(Tok {
                            kind: TokKind::LBrace,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LBrace,
                            ..
                        }))
                    ) {
                        let mut depth = 0i32;
                        loop {
                            match &self.peek {
                                Some(CppTok::C(Tok {
                                    kind: TokKind::LBrace,
                                    ..
                                })) => {
                                    depth += 1;
                                    self.bump();
                                },
                                Some(CppTok::C(Tok {
                                    kind: TokKind::RBrace,
                                    ..
                                })) => {
                                    depth -= 1;
                                    self.bump();
                                    if depth == 0 {
                                        break;
                                    }
                                },
                                None => break,
                                _ => {
                                    self.bump();
                                },
                            }
                        }
                    }
                }
                // b: decltype ( ... ).
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) = &self.peek
                {
                    if text == "decltype"
                        && matches!(
                            self.peek_token_at(1),
                            Some(CppTok::C(Tok {
                                kind: TokKind::LParen,
                                ..
                            }))
                        )
                    {
                        self.bump();
                        let mut depth = 1i32;
                        while depth > 0 {
                            match self.bump() {
                                Some(CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                })) => depth += 1,
                                Some(CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                })) => depth -= 1,
                                None => break,
                                _ => {},
                            }
                        }
                    }
                }
                // c+d: 跳过类型关键字 / `*` / `&`; 括号 depth 跳过,
                // `(* Name)` 函数指针形态在括号内取名.
                loop {
                    match &self.peek {
                        Some(CppTok::C(Tok {
                            kind: TokKind::Star | TokKind::Amp,
                            ..
                        })) => {
                            self.bump();
                        },
                        Some(CppTok::C(Tok {
                            kind:
                                TokKind::KwChar
                                | TokKind::KwInt
                                | TokKind::KwShort
                                | TokKind::KwLong
                                | TokKind::KwFloat
                                | TokKind::KwDouble
                                | TokKind::KwVoid
                                | TokKind::KwBool
                                | TokKind::KwSigned
                                | TokKind::KwUnsigned
                                | TokKind::KwInt128
                                | TokKind::KwUInt128
                                | TokKind::KwStruct
                                | TokKind::KwUnion
                                | TokKind::KwEnum
                                | TokKind::KwConst
                                | TokKind::KwVolatile
                                | TokKind::KwStatic
                                | TokKind::KwAtomic
                                | TokKind::KwRestrict,
                            ..
                        })) => {
                            self.bump();
                        },
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        })) => {
                            // 前瞻 `(` cv* `*` cv* Ident → 函数指针.
                            let mut k = 1usize;
                            while matches!(
                                self.peek_token_at(k),
                                Some(CppTok::C(Tok {
                                    kind: TokKind::KwConst | TokKind::KwVolatile,
                                    ..
                                }))
                            ) {
                                k += 1;
                            }
                            if matches!(
                                self.peek_token_at(k),
                                Some(CppTok::C(Tok {
                                    kind: TokKind::Star,
                                    ..
                                }))
                            ) {
                                k += 1;
                                while matches!(
                                    self.peek_token_at(k),
                                    Some(CppTok::C(Tok {
                                        kind: TokKind::KwConst | TokKind::KwVolatile,
                                        ..
                                    }))
                                ) {
                                    k += 1;
                                }
                                if let Some(CppTok::C(Tok {
                                    kind: TokKind::Ident,
                                    text,
                                    ..
                                })) = self.peek_token_at(k)
                                {
                                    fp_name = Some(text);
                                }
                            }
                            // depth 跳过整组 `(...)`, 再 continue 处理尾随组.
                            self.bump();
                            let mut depth = 1i32;
                            while depth > 0 {
                                match self.bump() {
                                    Some(CppTok::C(Tok {
                                        kind: TokKind::LParen,
                                        ..
                                    })) => depth += 1,
                                    Some(CppTok::C(Tok {
                                        kind: TokKind::RParen,
                                        ..
                                    })) => depth -= 1,
                                    None => break,
                                    _ => {},
                                }
                            }
                            if fp_name.is_some() {
                                break;
                            }
                        },
                        _ => break,
                    }
                }
                // c 续: 函数指针的参数列表 `(...)` (可能多组).
                if fp_name.is_some() {
                    while matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    ) {
                        self.bump();
                        let mut depth = 1i32;
                        while depth > 0 {
                            match self.bump() {
                                Some(CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                })) => depth += 1,
                                Some(CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                })) => depth -= 1,
                                None => break,
                                _ => {},
                            }
                        }
                    }
                }
                MangleType::Int
            },
        };
        // 一条 typedef = decl-specifier (`typedef` + 类型) + **init-declarator
        // 列表** ([dcl.typedef] / [dcl.fct]): `typedef int A, *B, C[2];` 声明 3 个
        // 别名, 其中 `B` 是 `int*`、`C` 是 `int[2]` —— 指针 / 数组层级属于各自的
        // declarator, 不随逗号共享 (`A` 才是 `int`)。首个 declarator 名前的 `*`/`&`
        // 已被类型解析器折进 `target`, 先剥回来交给它自己。
        // 函数指针形态 (`Ret (*name)(args)`) 则已在括号内把 `Pointer(Function{..})`
        // 整个拼好 (见上 D39), 它是**完整的别名目标类型**而非 decl-specifier,
        // 因此不参与层级拆分, 也不再回落到返回类型; 只在括号那段没走成
        // (目标类型解析失败的回退路径) 时才沿用旧的范围: `target` 直接用作基底。
        let (base_ty, first_layers) = match fp_fn_ty {
            Some(fn_ty) => (fn_ty, Vec::new()),
            None if fp_name.is_some() => (target, Vec::new()),
            None => Self::split_declarator_layers(target),
        };
        let spec = DeclSpec {
            ty: base_ty,
            is_static: false,
            is_volatile: false,
            is_const: false,
        };
        let mut declarators: Vec<InitDeclarator> = Vec::new();
        let mut pending_layers = first_layers;
        loop {
            let mut layers = std::mem::take(&mut pending_layers);
            // 模板实例类型 `Name<Args> alias` 已由 parse_mangle_type 解析为
            // Template; 名字就是下一个 ident (函数指针形态则已在括号内取过)。
            let name = match fp_name.take() {
                Some(n) => n,
                None => {
                    // D103: 函数类型 typedef `typedef Ret (name) (params);`（GCC
                    // `gcc/gengtype.cc:1902` 的 `typedef outf_p (frul_actionrout_t)
                    // (input_file*, char**, char**);`）——声明符名被**冗余括号**包裹。
                    // [dcl.fct]/[dcl.meaning]: `( ptr-declarator )` 是合法 grouping，
                    // 括号内只有裸 Ident（无 `*`）时它就是 typedef 名本身。
                    // `(*name)` 函数指针形态已在上游设 `fp_name` 走 Some 支；
                    // `Ret name(params)` 函数签名 typedef（glibc cookie_read_function_t）
                    // peek 直接是 Ident。唯独 `( name )` 此前 `parse_declarator_ptr_layers`
                    // 不认 `(`、`expect_ident()` 撞 `(` 直接 Err → 整条 typedef 降级
                    // `OpaqueStmt` → sema 硬报 `unsupported opaque declaration`。
                    // 窄门控：只在**严格** `( Ident )`（peek=LParen、peek(1)=Ident、
                    // peek(2)=RParen）时剥括号取内层名；后续 `(params)` 由下游「函数
                    // 签名 typedef 占位」照常 depth 跳过。零回归：既有成功路径此位置要么
                    // 已被 `(*name)` 取走（Some 支）、要么是裸 Ident（peek≠LParen），本
                    // 分支必然不触发；此前命中 `( Ident )` 必 Err，只把失败解析变成功。
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    ) && matches!(
                        self.peek_token_at(1),
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) && matches!(
                        self.peek_token_at(2),
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        self.bump(); // (
                        let inner = self.expect_ident()?;
                        self.bump(); // )
                        inner
                    } else {
                        layers.extend(self.parse_declarator_ptr_layers()?);
                        self.expect_ident()?
                    }
                },
            };
            // 类型名登记 (`sizeof(T)` / `typeid(T)` 消歧) 以 AST 为单一真源:
            // 源文本惰性扫描那份只把 `;` 前**最后一个** Ident 当 typedef 名,
            // `typedef int C, *P;` 里的 `C` 会漏掉 —— 逗号前的每个 declarator
            // 名都得在这里登记。
            self.register_type_name(&name);
            // 数组 typedef `typedef int int2[2];` —— 名后的 `[N]` 属于本 declarator.
            let mut array_dims: Vec<ArrayDim> = Vec::new();
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                }))
            ) {
                // `[` 的右边界: peek 此刻就是 `[`, 而 `lex.pos` 总停在 peek 之后。
                let bound_start = self.lex.pos;
                self.bump(); // '['
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    self.bump(); // ']' —— 无边界数组, 不建模
                    continue;
                }
                let size_expr = self.parse_expr()?;
                // 边界的源码原文必须在消费 `]` 之前切出来 (见 `bound_src_text`)。
                let bound_text = self.bound_src_text(bound_start);
                // 与名后缀路径同一真源: 折得出 -> Const, 非类型模板形参名 -> Sym,
                // 其余 -> Deferred 把表达式交给 sema ([dcl.array]/5)。
                array_dims.push(self.array_dim_from_bound(bound_text, size_expr));
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    self.bump(); // ']'
                }
            }
            // D105: 函数类型 typedef `typedef Ret Name(Args);` / `typedef Ret (Name)(Args);`
            // (glibc cookie_read_function_t、GCC `gcc/gengtype.cc:1902` 的
            // `typedef outf_p (frul_actionrout_t) (input_file*, char**, char**);`)——名后
            // `(params)` 属于本 declarator 的**函数类型**，按 [dcl.fct] 建成
            // `Function { ret, params }`。旧 M30.2 把 `(params)` 整段 depth-skip 丢弃、只把
            // typedef 擦成返回类型基底，于是 `Name*` 退化成 `Pointer(返回类型)` 而非
            // `Pointer(Function)`，经它间接调用撞 lower_ir「indirect call target is not a
            // function pointer」（= D103 遗留的分阶段缺口）。这里改用单一真源
            // `parse_param_list` 真正解析形参表（并消费 `(...)`），返回类型基底 (spec.ty) 与
            // fn_params 由 `full_ty` 套成 `Function`。函数**指针** declarator
            // `Ret (*Name)(params)` 走上游 D39 支 (fp_fn_ty 已拼 Pointer(Function))、名后无
            // 裸 `(params)`，不进这一支，故不受影响。
            let mut fn_params: Option<Vec<MangleType>> = None;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                let save = self.clone_state_for_init();
                match self.parse_param_list() {
                    Ok(ps) => {
                        fn_params = Some(ps.into_iter().map(|(_, t)| t).collect());
                    },
                    // 构造性零回归兜底: 罕见形参形态若 parse_param_list 解析失败, 回退到旧
                    // 的 M30.2 depth-skip (把函数类型擦成返回类型占位), 绝不因此把此前能
                    // 接受的 typedef 变成 `unsupported opaque declaration`。实测真源函数
                    // 定义遍用同一 parse_param_list, 有效函数类型 typedef 不会走到此兜底。
                    Err(_) => {
                        self.restore_state_for_init(save);
                        fn_params = None;
                        let mut depth = 0i32;
                        while let Some(t) = self.peek.clone() {
                            match t {
                                CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                }) => {
                                    depth += 1;
                                    self.bump();
                                },
                                CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                }) => {
                                    self.bump();
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                },
                                _ => {
                                    self.bump();
                                },
                            }
                        }
                    },
                }
            }
            // M30.2: typedef 尾部 GNU 尾缀 (`typedef int register_t
            // __attribute__ ((__mode__ (__word__)));`)
            self.skip_gnu_suffixes();
            declarators.push(InitDeclarator {
                layers,
                array_dims,
                fn_params,
                name,
                init: None,
                bit_width: None,
            });
            // `,` 之后还有下一个 declarator
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            break;
        }
        // 跳过 `;`
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        // M30: typedef 仍不在 lower 阶段产生 C 输出; 目标类型随声明
        // 保留, 模板类内的 typedef 成员经 instantiate_decl 替换形参后
        // 由 TplMember 类型引用展开 (见 Lower::inst_typedefs).
        let mut out: Vec<CppDecl> = Vec::with_capacity(declarators.len());
        for d in &declarators {
            let ty = d.full_ty(&spec);
            // 记录别名映射, 表达式 `alias::member` 可展开为 TplStaticAccess
            // (触发实例化并引用带实例前缀的常量).
            if let MangleType::Template { name: tname, args } = &ty {
                self.typedef_alias
                    .insert(d.name.clone(), (tname.clone(), args.clone()));
            }
            out.push(CppDecl::Typedef {
                target: ty,
                name: d.name.clone(),
            });
        }
        Ok(out)
    }

    /// 当前位置是否是聚合体/枚举**定义** (`struct|union|enum [tag] { ...`)。
    /// 只有带 `{` 的才是定义; `struct X;` / `union U v;` 是前向声明或变量声明。
    fn at_aggr_definition(&self) -> bool {
        let tag_kw = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum,
                ..
            }))
        );
        if !tag_kw {
            return false;
        }
        match self.peek_token_at(1) {
            // `struct { ...` / `enum { ...`
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            })) => true,
            // `struct Tag { ...` / `enum class Tag { ...`
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) => matches!(
                self.peek_token_at(2),
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            ),
            _ => false,
        }
    }

    /// 只读扫描: 从当前位置 (`struct|union|enum ...`) 找到配对的 `}`, 返回其后
    /// 第一个标识符 (即 typedef 名), 然后回卷词法状态。
    ///
    /// 需要先知道这个名字, 是因为**匿名**聚合体的名字就是 typedef 名, 而成员解析
    /// 要拿它当类上下文 (`ctx_name`) —— 在成员之后才知道名字就晚了。
    fn scan_name_after_aggr_body(&mut self) -> Option<String> {
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        let mut out: Option<String> = None;
        // 走到 `{`
        loop {
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            ) {
                break;
            }
            if self.peek.is_none() {
                self.lex = saved_lex;
                self.peek = saved_peek;
                return None;
            }
            self.bump();
        }
        // 按深度吃到配对的 `}` (成员体内可能有嵌套 `{}`)
        let mut depth = 0i32;
        loop {
            match self.peek.clone() {
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })) => {
                    depth += 1;
                    self.bump();
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })) => {
                    depth -= 1;
                    self.bump();
                    if depth == 0 {
                        break;
                    }
                },
                Some(_) => {
                    self.bump();
                },
                None => break,
            }
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            out = Some(text.clone());
        }
        self.lex = saved_lex;
        self.peek = saved_peek;
        out
    }

    /// `typedef <struct|union|enum> [tag] { ... } Name [, Decl2...];`
    ///
    /// [dcl.typedef]/1 不 [dcl.type.anon]/1: 匿名聚合体的**名字由 typedef 赋予**。
    /// 此前这条写法走的是「跳过成员体 + 只记一个 `Typedef{target: Int}` 占位」的
    /// 退化路径, 后果是:
    ///  - `typedef struct { int __val[2]; } _G_fpos_t;` (glibc `<stdio.h>`) 的字段
    ///    整体丢失, 使用点报 `unknown class type: _G_fpos_t` —— GCC 15.3.0
    ///    `libcpp/*.cc` 全部 16 个翻译单元因此无一能走 native 后端;
    ///  - `typedef enum { A, B } Kind;` 的枚举量不再存在, 使用点报
    ///    `undeclared identifier: A`;
    ///  - `typedef struct Tag { ... } Name;` 连 `Tag` 自身都没登记, 报
    ///    `unknown class type: Tag`。
    /// 这些写法在 C/C++ 头文件里无处不在, 所以必须按定义建成真正的类/枚举声明,
    /// 再叠加 typedef 别名 (多个声明符逐个展开)。
    fn parse_typedef_aggr_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let is_union = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnion,
                ..
            }))
        );
        let is_enum = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            }))
        );
        let first_name = self.scan_name_after_aggr_body();
        let (aggr, tag) = if is_enum {
            let mut d = self.parse_enum_decl()?;
            // parse_enum_decl 对匿名枚举用占位名 `_anon`; typedef 场合下把它换成
            // 真正赋予的名字, 使 `Kind::A` 这种限定访问与类型名查找都能命中。
            let t = match &mut d {
                CppDecl::Enum { name, .. } => {
                    if name == "_anon" {
                        if let Some(n) = &first_name {
                            *name = n.clone();
                        }
                        None
                    } else {
                        Some(name.clone())
                    }
                },
                _ => None,
            };
            (d, t)
        } else {
            // 匿名时把 typedef 名作为类名注入 (`anon_fallback_name`), 带 tag 那么
            // `parse_aggr_decl_impl` 会用 tag, fallback 自然被忽略。
            let (a, t, _) = self.parse_aggr_decl_impl(is_union, false, first_name.clone())?;
            (a, t)
        };
        // 聚合体自身的类型: 有 tag 用 tag (别名指向 tag), 无 tag 用刚赋予的名字。
        let class_name = tag.or(first_name).unwrap_or_default();
        let spec = DeclSpec {
            ty: MangleType::Class(class_name.clone()),
            is_static: false,
            is_volatile: false,
            is_const: false,
        };
        let mut out = vec![aggr];
        // `} A, *B, C[4];` —— 同一条 typedef 的 init-declarator 列表, 逐个展开。
        loop {
            let layers = self.parse_declarator_ptr_layers()?;
            let name = self.expect_ident()?;
            self.register_type_name(&name);
            let d = InitDeclarator {
                layers,
                array_dims: Vec::new(),
                fn_params: None,
                name,
                init: None,
                bit_width: None,
            };
            out.push(CppDecl::Typedef {
                target: d.full_ty(&spec),
                name: d.name.clone(),
            });
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            break;
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(out)
    }

    /// Parse `enum [class] Name [: underlying] { ... };` and retain
    /// enumerator names and initializer token text for lowering.
    /// D108: also accepts the opaque-enum-declaration form `enum-key Name
    /// [: underlying] ;` ([dcl.enum]), which yields an `Enum` with an empty
    /// `variants` list (name [+ underlying] registered, no enumerator
    /// constants introduced). A plain `enum Name;` (unscoped, no underlying
    /// type) is ill-formed ([dcl.enum]/2) and stays a hard error.
    fn parse_enum_decl(&mut self) -> Result<CppDecl, CppParseError> {
        // 跳过 `enum`
        self.bump();
        // Consume `class` or `struct` for a scoped enum.
        let scoped = if self.at(CppKw::Class) || self.at_tok(TokKind::KwStruct) {
            self.bump();
            true
        } else {
            false
        };
        // Collect the enum name when present.
        let name = if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            text.clone()
        } else {
            "_anon".to_string()
        };
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            ..
        })) = &self.peek
        {
            self.bump();
        }
        let mut underlying = None;
        // Preserve the underlying type spelling up to the opening brace.
        if self.at_tok(TokKind::Colon) {
            self.bump();
            let mut parts = Vec::new();
            // D108: opaque-enum-declaration ([dcl.enum] `enum-key ... Name : Type ;`)
            // 没有枚举体, 底层类型文本以 `;` 收尾。旧循环只把 `{` 当终止符, 于是
            // `enum tree_index : unsigned;` (`coretypes.h:103`, GCC generator 24 TU
            // 墙的真凶) 会越过分号把**下一条声明**整段吞进底层类型文本 (直到撞上某个
            // `{`), 令 `namespace pp_markup { class element; }` 被当成枚举体解析、
            // `element` 误成枚举量, 类 tag 从此彻底丢失 —— 下游
            // `typedef pp_markup::element pp_element;` 只剩错误候选, 报
            // `unknown class type: pp_markup::element` (症状在 sema, 根因在此)。
            // 修正: 同时以 `;` 终止底层类型收集。
            while !self.at_tok(TokKind::LBrace) && !self.at_tok(TokKind::Semi) {
                if let Some(tok) = self.peek.clone() {
                    parts.push(self.token_text(&tok));
                    self.bump();
                } else {
                    break;
                }
            }
            // m-2: `enum X : ;` (冒号后底层类型为空即撞 `;`) 是非法 C++, 保持干净硬错、
            // 绝不静默接受成默认底层类型 (零静默错值红线)。
            if parts.is_empty() && self.at_tok(TokKind::Semi) {
                return Err(CppParseError::Unexpected(
                    "underlying type",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            underlying = Some(parts.join(" "));
        }
        // D108: opaque-enum-declaration (无枚举体、以 `;` 收尾) 统一在此收口 ([dcl.enum]),
        // 合法形态: scoped `enum class X;` (隐式底层 int) 与带底层类型 `enum X : T;`。
        // 旧实现只在带 `:` 的分支内 return, 遗漏无底层类型的 scoped 形态 —— `enum class
        // Color;` (C++11 合法、g++ 接受) 会落到下面「必须有 `{`」硬错、整条降级 Opaque、
        // 吞掉下一条声明 (实测 `.work_tmp/d108_cr/t_class_opaque.cpp`, 与 coretypes.h:103
        // `enum tree_index : unsigned;` 同根的另一半)。裸 `enum X;` (非 scoped 且无底层)
        // 是非法 C++ (g++ 报 "use of enum without previous declaration"), 保持干净硬错、
        // 绝不静默接受 (零静默错值红线)。
        if self.at_tok(TokKind::Semi) {
            if !scoped && underlying.is_none() {
                return Err(CppParseError::Unexpected(
                    "{",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            return Ok(CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants: Vec::new(),
            });
        }
        // 必须有 `{`
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump(); // {
                     // Parse the enumerator list: `name [= init-expr]`, comma separated,
                     // terminated by the matching `}`.  Initializer token text is kept so
                     // the lowerer can re-emit the constant expression verbatim.
        let mut variants: Vec<(String, Option<String>)> = Vec::new();
        let mut depth = 1i32;
        let mut cur_name: Option<String> = None;
        let mut cur_init: Option<Vec<String>> = None;
        while let Some(t) = self.peek.clone() {
            let open = matches!(
                &t,
                CppTok::C(Tok {
                    kind: TokKind::LParen | TokKind::LBracket | TokKind::LBrace,
                    ..
                })
            );
            let close = matches!(
                &t,
                CppTok::C(Tok {
                    kind: TokKind::RParen | TokKind::RBracket | TokKind::RBrace,
                    ..
                })
            );
            match &t {
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                }) if depth == 1 => {
                    // 枚举列表结束
                    self.bump();
                    break;
                },
                _ => {},
            }
            // 所有括号种类都计入 depth, 保证 init 表达式内的逗号不会切分 enumerator.
            if open {
                depth += 1;
            } else if close {
                depth -= 1;
            }
            match &t {
                CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }) if depth == 1 => {
                    if let Some(n) = cur_name.take() {
                        variants.push((n, cur_init.take().map(|v| v.join(" "))));
                    }
                    cur_init = None;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                }) if cur_name.is_none() && depth == 1 => {
                    cur_name = Some(text.clone());
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }) if cur_name.is_some() && depth == 1 => {
                    cur_init = Some(Vec::new());
                    self.bump();
                },
                _ => {
                    if let Some(init) = cur_init.as_mut() {
                        init.push(self.token_text(&t));
                    }
                    self.bump();
                },
            }
        }
        if let Some(n) = cur_name.take() {
            variants.push((n, cur_init.take().map(|v| v.join(" "))));
        }
        // 跳过 `;`
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        // 登记枚举量的编译期值, 供 `int t[MAX_KINDS];` 这类常量维度折叠.
        // 无显式初值时递增前一个; 显式初值不是字面量时先进入常量折叠通道
        // (`square(3)` / 已登记常量), 仍未知则进入未知状态,
        // 后续的无初值枚举量也不再登记 (不猜值).
        let mut next: Option<i128> = Some(0);
        for (vname, init) in variants.iter_mut() {
            let v = match init {
                Some(text) => match Self::parse_int_literal_text(text) {
                    Some(x) => Some(x),
                    None => self
                        .fold_enum_init_text(text)
                        // 把初值文本改写成折叠后的字面量: 下游 (sema / legacy
                        // Lower) 只认整数字面量, 不改写会让枚举量在**运行期**
                        // 也是错值.
                        .inspect(|x| {
                            *text = x.to_string();
                        }),
                },
                None => next,
            };
            match v {
                Some(x) => {
                    self.record_int_const(vname, x);
                    // `enum class Color { A }` 的限定名 `Color::A` 也记下
                    if !name.is_empty() {
                        self.record_int_const(&format!("{name}::{vname}"), x);
                    }
                    next = x.checked_add(1);
                },
                None => next = None,
            }
        }
        Ok(CppDecl::Enum {
            name,
            scoped,
            underlying,
            variants,
        })
    }

    /// 判断当前位置是否是 `Type operator ... (...)`
    /// 形式: `T operator+(...)`, `T operator()(...)`, `operator()(...)` (无返回类型)
    fn is_operator_fn_start(&self) -> bool {
        let mut j = 0;
        while matches!(
            self.peek_token_at(j),
            Some(CppTok::Kw(CppKw::Inline | CppKw::Static | CppKw::Virtual | CppKw::Explicit, _))
        ) {
            j += 1;
        }
        self.is_operator_fn_start_at(j)
    }

    fn is_operator_fn_start_at(&self, j: usize) -> bool {
        // 形式 A: ident operator...  (例: string operator+(...))
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            ..
        })) = self.peek_token_at(j)
        {
            if let Some(CppTok::Kw(CppKw::Operator, _)) = self.peek_token_at(j + 1) {
                return true;
            }
            // M18.0: `Class& operator...` / `Class* operator...` 也算
            if matches!(
                self.peek_token_at(j + 1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Amp | TokKind::Star,
                    ..
                }))
            ) {
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) = self.peek_token_at(j + 2)
                {
                    if let Some(CppTok::Kw(CppKw::Operator, _)) = self.peek_token_at(j + 3) {
                        return true;
                    }
                }
            }
        }
        // M26.1: 形式 B/C: 类型关键字开头, 中间可有 * / & / const / 类型 token,
        // 之后是 `operator`. 例: `int operator+`, `void* operator new`,
        // `const T& operator=`.
        if self.is_type_start_token(self.peek_token_at(j)) {
            let mut k = j + 1;
            for _ in 0..5 {
                match self.peek_token_at(k) {
                    Some(CppTok::Kw(CppKw::Operator, _)) => return true,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star | TokKind::Amp,
                        ..
                    })) => k += 1,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    })) => k += 1,
                    Some(CppTok::C(Tok { kind: ty, .. })) if is_c_type_kw(ty) => k += 1,
                    Some(CppTok::Kw(CppKw::Const | CppKw::Volatile | CppKw::Static, _)) => k += 1,
                    _ => break,
                }
            }
        }
        // M56: 形式 D —— **operator-id 成员**, `operator` 关键字之前可以有前缀
        // `T& V<T, N>::operator[] (int)` / `const T& semi_embedded_vec<T, N>::operator[] (int) const`
        // / `int geo::Point::operator<< (int)`.
        // 上面三条形式都要求 `operator` 之前的类型串里**不出现** `::` 或 `<...>`,
        // 而类模板的限定名恰好两者都有, 于是三条形式全部落空, 整条声明掉出
        // 分类器降级成 `CppDecl::Opaque` (实测 libcpp 12/16 TU 的统一首错)。
        //
        // D221: `p == j` (裸 `operator` 起手) 同样必须认领。转换函数的
        // operator-function-id **就是**这条 simple-declaration 的第一个 token ——
        // [class.conv.fct]/1 规定转型函数没有书写出来的返回类型, 转换目标是它
        // 的**算符名** (`operator machine_mode ()`), 而 `explicit operator bool ()`
        // 这一 C++11 智能布尔惯用法的前缀 `explicit` 已在 is_operator_fn_start
        // 里被跳过, 同样落到 `p == j`。旧实现在这里要求 `p > j`, 注释的理由是
        // 「裸 operator 开头的那条由 parse_member_decl 自己的显式分支分流」, 但
        // 该前提不成立: parse_member_decl 的三条 operator 调用点全部经由本判据,
        // 没有任何分支认领 `Kw(Operator)` 起始的成员声明, 于是整条落到
        // `Err(Unsupported("class member"))`, 类体容错再把它**和下一条成员**一起
        // 吞掉 (实测 GCC `machmode` 的 `operator machine_mode () const {…}` →
        // 紧随的 `static bool includes_p (…)` 未注册)。词法上能作为成员声明首个
        // token 的 `operator` 只有 operator-function-id 一种来源 ([over.oper]/1),
        // 认领它不与 ctor / 成员变量 / 函数指针分支争抢。
        matches!(self.operator_fn_kw_index(j), Some(p) if p >= j)
    }

    /// 是否类型起始 token (C 类型关键字 或 C++ const/volatile).
    fn is_type_start_token(&self, tok: Option<CppTok>) -> bool {
        match tok {
            Some(CppTok::C(Tok { kind, .. })) => is_c_type_kw(kind),
            Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _)) => true,
            _ => false,
        }
    }

    /// `tok[i]` 的 C token 种类 (非 `C` 形式返回 None)。
    fn c_kind_at(&self, i: usize) -> Option<TokKind> {
        match self.peek_token_at(i) {
            Some(CppTok::C(Tok { kind, .. })) => Some(kind),
            _ => None,
        }
    }

    /// `operator` 关键字起始的 **operator-function-id** 占多少个 token
    /// (含 `operator` 自己), 且其后必须紧跟 `(` (形参表的起始)。
    /// 不成立时 None —— 本函数**不消费**任何 token, 只做前瞻。
    ///
    /// [over.oper]/6 把算符名封闭成一个很小的集合: 标点算符、`()` / `[]` 两对
    /// 括号、`new` / `delete` (可带 `[]`)、转换函数的 `operator 类型名`。
    /// 词法器可能把 `<<` 发成一个 token (`Shl`) 也可能发成两个 `Lt`
    /// (`operator<` 与 `operator<<` 在切词层无法区分, 见 `parse_operator_name`
    /// 的 2-char 组合尝试), 所以这里按「连续的标点一律吞掉, 直到看见 `(`」的
    /// 宽松口径跳; 真正解析算符名、精确报错的是 [`Self::parse_operator_name`]。
    fn operator_id_len_at(&self, i: usize) -> Option<usize> {
        if !matches!(self.peek_token_at(i), Some(CppTok::Kw(CppKw::Operator, _))) {
            return None;
        }
        // `operator ( )` / `operator [ ]`: 括号对整体是算符名, 不是形参表
        if matches!(self.c_kind_at(i + 1), Some(TokKind::LParen))
            && matches!(self.c_kind_at(i + 2), Some(TokKind::RParen))
        {
            return self.operator_id_len_after(i, 3);
        }
        if matches!(self.c_kind_at(i + 1), Some(TokKind::LBracket))
            && matches!(self.c_kind_at(i + 2), Some(TokKind::RBracket))
        {
            return self.operator_id_len_after(i, 3);
        }
        // `operator new` / `operator delete` / `operator new[]` / `operator delete[]`
        if matches!(self.peek_token_at(i + 1), Some(CppTok::Kw(CppKw::New | CppKw::Delete, _))) {
            let mut n = 2;
            if matches!(self.c_kind_at(i + n), Some(TokKind::LBracket))
                && matches!(self.c_kind_at(i + n + 1), Some(TokKind::RBracket))
            {
                n += 2;
            }
            return self.operator_id_len_after(i, n);
        }
        // `operator "" _lit` (用户定义字面量, [over.literal]): 字符串字面量 +
        // 可选的后缀标识符 (后缀与字面量之间可以没有空格, 但一定是两个 token)
        if matches!(self.c_kind_at(i + 1), Some(TokKind::StringLit)) {
            let mut n = 2;
            if matches!(self.c_kind_at(i + n), Some(TokKind::Ident)) {
                n += 1;
            }
            return self.operator_id_len_after(i, n);
        }
        // 转换函数 `operator 类型名` (Ident 或一串 C 类型关键字)
        if matches!(self.c_kind_at(i + 1), Some(TokKind::Ident))
            || matches!(self.c_kind_at(i + 1), Some(k) if is_c_type_kw(k))
        {
            let mut n = 2;
            while n < 6 && matches!(self.c_kind_at(i + n), Some(k) if is_c_type_kw(k)) {
                n += 1;
            }
            return self.operator_id_len_after(i, n);
        }
        // 其余按标点算符处理: 吞掉连续的标点, 直到 `(`
        self.operator_id_len_after(i, 2)
    }

    /// [`Self::operator_id_len_at`] 的收尾: 从 `i + n` 起吞掉仍是标点的 token,
    /// 要求最终停在 `(` 上 (operator-function-id 之后只能是形参表)。
    fn operator_id_len_after(&self, i: usize, mut n: usize) -> Option<usize> {
        for _ in 0..3 {
            match self.c_kind_at(i + n) {
                Some(TokKind::LParen) => return Some(n),
                Some(k) if is_operator_punct(k) => n += 1,
                _ => return None,
            }
        }
        None
    }

    /// 从 `j` 起走「decl-specifier-seq + 嵌套名说明符」, 返回 `operator` 关键字
    /// 的下标; 走不到 (或后面不接合法 operator-id) 时 None。**不消费** token。
    ///
    /// 允许经过的 token 恰好是 [basic.lookup.qual]/1 里嵌套名说明符与
    /// [dcl.spec]/1 声明符说明符的并集: 名字段 (可带 template-id)、`::`、
    /// 类型关键字、`*` / `&`、cv/`typename` 说明符。撞上别的 (`(` `,` `;` `{`)
    /// 就说明这条声明与 operator 无关, 立即放弃。
    fn operator_fn_kw_index(&self, j: usize) -> Option<usize> {
        let mut k = j;
        for _ in 0..24 {
            match self.peek_token_at(k) {
                Some(CppTok::Kw(CppKw::Operator, _)) => {
                    return self.operator_id_len_at(k).map(|_| k)
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => k += 1,
                Some(CppTok::C(Tok { kind, .. })) if is_c_type_kw(kind) => k += 1,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star | TokKind::Amp,
                    ..
                })) => k += 1,
                Some(CppTok::Kw(
                    CppKw::Const | CppKw::Volatile | CppKw::Typename | CppKw::Class,
                    _,
                )) => k += 1,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                })) => match self.balanced_template_args_end(k) {
                    // 只读前瞻: 这里用 `balanced_template_args_end` 而不是
                    // `skip_template_args_at`, 后者要查类型名表 (`&mut self`),
                    // 而本函数必须保持 `&self` (`is_operator_fn_start` 的调用点
                    // 里有只读方法)。走不到 `operator` 就返回 None, 不会误认领。
                    Some(after) => k = after,
                    None => return None,
                },
                Some(CppTok::ColonColon(_)) => k += 1,
                _ => return None,
            }
        }
        None
    }

    /// `operator_fn_kw_index` 的反向一步: 从 `operator` 关键字位置 `p` 往回走
    /// 嵌套名说明符 `Seg (:: Seg)* ::` (Seg = `Ident [<实参表>]`), 返回**首段**
    /// 的下标; `p` 前面不是 `::` (即没有嵌套名) 时返回 `p` 本身。
    ///
    /// 为什么必须反着走: `[j, p)` 这段里「哪部分是返回类型、哪部分是嵌套名」在
    /// 前向是无法判定的 (`std::string operator+` 的两段都是类型, `T& V<T,N>::`
    /// 的后一段才是类名), 而 [basic.lookup.qual]/1 规定链尾的 `::` 左边**必须**
    /// 是一个名字段, 于是从 `operator` 往回吞段恰好把边界钉死。
    fn nested_name_chain_start(&self, p: usize) -> usize {
        let mut c = match p.checked_sub(1) {
            Some(i) if matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) => i,
            _ => return p,
        };
        loop {
            // 段末: 带实参表的 template-id 先整体跳回它的 `<`, 段名在 `<` 前一位。
            // [temp.names]/4: 相邻两层的闭合 `>` 会被合成一个 `>>` (Shr) token,
            // 所以 Shr 按「两层闭合」计 depth —— 与 `skip_template_args_at` 同一口径。
            let mut s = match c.checked_sub(1) {
                Some(i) => i,
                None => return c,
            };
            if matches!(self.c_kind_at(s), Some(TokKind::Gt | TokKind::Shr)) {
                let mut depth = 0i32;
                loop {
                    match self.c_kind_at(s) {
                        Some(TokKind::Gt) => depth += 1,
                        Some(TokKind::Shr) => depth += 2,
                        Some(TokKind::Lt) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        },
                        _ => return c,
                    }
                    match s.checked_sub(1) {
                        Some(i) => s = i,
                        None => return 0,
                    }
                }
                s = match s.checked_sub(1) {
                    Some(i) => i,
                    None => return 0,
                };
            }
            if !matches!(self.c_kind_at(s), Some(TokKind::Ident)) {
                // 段首不是名字 (`T& V<...>` 里的 `&` / `(` / 字面量 ...):
                // 这一段不属于嵌套名说明符, 链到此为止
                return c;
            }
            match s.checked_sub(1) {
                Some(i) if matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) => {
                    c = i;
                },
                _ => return s,
            }
        }
    }

    /// M56: 类外 operator 定义的 `operator` 之前是否还有一段**返回类型**。
    ///
    /// [`Self::nested_name_chain_start`] 认定的嵌套名首段不在位置 0 时, `[0, 链首)`
    /// 就是 decl-specifier-seq: `T& V<T, N>::operator[]` 的 `T&`、
    /// `const T& semi_embedded_vec<T, N>::operator[]` 的 `const T&`。
    /// 链首恰在 0 (`Class::operator+`, 形式 2) 时没有返回类型可解析。
    fn operator_decl_has_return_type(&self) -> bool {
        match self.operator_fn_kw_index(0) {
            Some(p) if p > 0 => self.nested_name_chain_start(p) > 0,
            _ => false,
        }
    }

    /// 从当前位置消费**嵌套名说明符** `Seg (:: Seg)*` (`Seg` = `Ident [<实参表>]`),
    /// 链尾的 `::` 之后就是 `operator`。返回收集到的段 (已带 `<...>` 原文),
    /// 空链返回 None (类内定义 / 全局运算符)。
    ///
    /// 段名并入实参表用 [`Self::attach_template_args_if_nested`]: 只有闭合 `>`
    /// 后紧跟 `::` 的 template-id 才属于嵌套名说明符 ([basic.lookup.qual]/1),
    /// `V<T>* operator+` 那种「实参表属于返回类型」的写法不会被吃掉。
    fn take_nested_name_specifier_segments(&mut self) -> Option<Vec<String>> {
        let mut parts: Vec<String> = Vec::new();
        loop {
            let seg = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => text.clone(),
                _ => break,
            };
            self.bump();
            parts.push(self.attach_template_args_if_nested(seg));
            if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                self.bump();
                continue;
            }
            break;
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts)
        }
    }

    /// 解析运算符重载函数
    fn parse_operator_fn(&mut self) -> Result<CppDecl, CppParseError> {
        // 跳过 inline/static 等说明符 (例: `inline string operator+`)
        //
        // D-LINKAGE: 这两个说明符都是链接性输入, 不再「剥离即遗忘」:
        //   * `inline` (含 GNU 拼写 `__inline` / `__inline__`) => 模糊链接 STB_WEAK;
        //   * `static` => 内部链接 STB_LOCAL, 但**只对非成员运算符成立** —— 类体内
        //     的 `static` 是「静态成员」(无 this), 与链接性无关, 因此下面在 `class`
        //     已知之后才判定 (`operator_is_static`)。
        let mut spec_inline = false;
        let mut spec_static = false;
        loop {
            let kw_inline = matches!(&self.peek, Some(CppTok::Kw(CppKw::Inline, _)))
                || matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwInline,
                        ..
                    }))
                )
                || match &self.peek {
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) => text == "__inline" || text == "__inline__",
                    _ => false,
                };
            let kw_static = matches!(&self.peek, Some(CppTok::Kw(CppKw::Static, _)))
                || matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwStatic,
                        ..
                    }))
                );
            let is_spec = matches!(
                &self.peek,
                Some(CppTok::Kw(
                    CppKw::Inline | CppKw::Static | CppKw::Virtual | CppKw::Explicit,
                    _
                ))
            ) || kw_static
                || kw_inline;
            if is_spec {
                spec_inline |= kw_inline;
                spec_static |= kw_static;
                self.bump();
            } else {
                break;
            }
        }
        // 形式 1: Type Class::operator+(...)  (类外定义)
        // 形式 2: Class::operator+(...)        (返回类型被略)
        // 形式 3: Type operator+(...)          (全局)
        // 形式 4: Class::operator()(...)        (类内 inline)
        // 形式 5: operator()(...)               (类内 inline, 无返回类型)
        // 形式 6: const Type operator()(...)    (M11 stdlib: 限定符 + 类型)
        // 形式 7: Class& operator/(...)         (M18: 类引用返回)
        // 形式 8: Class* operator()(...)        (M18: 类指针返回)
        let mut ret = MangleType::Void;
        // 判断是否需要解析返回类型
        // 1) Ident 后面是 `operator` (不是 `:: operator`)  -> 解析为返回类型
        // 2) Ident 后面是 `::` `operator`  -> 不解析 (Ident 是类名)
        // 3) Ident 后面是 `&` / `*` `operator`  -> 解析为返回类型 (M18)
        // 4) 关键字后面是 `operator`  -> 解析为返回类型
        let need_ret = match &self.peek {
            Some(CppTok::C(Tok {
                kind:
                    TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwVoid
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwInt128
                    | TokKind::KwUInt128
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
                    | TokKind::KwConst
                    | TokKind::KwVolatile
                    | TokKind::KwInline
                    | TokKind::KwBool
                    | TokKind::KwAuto
                    | TokKind::KwAtomic
                    | TokKind::KwRestrict,
                ..
            })) => true,
            // M30.2: Cpp lexer 的 Kw 形式限定符 (`const T& operator[]`)
            // 同样是返回类型起始; 之前仅认 C(Tok) 形式导致
            // "expected operator, got Const".
            Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _)) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) => {
                // ident 后面是 operator 关键字 (不是 `::`): ident 必为返回类型
                if let Some(CppTok::Kw(CppKw::Operator, _)) = self.peek_token_at(1) {
                    true
                }
                // M52: 限定名返回类型 + operator (`std::string operator+(...)`).
                // 形式 2 (`Class::operator+`, 返回类型被略) 的特征是 `::` 之后
                // **直接**是 operator; 只要 `::` 后面还有名字, 首段就是命名空间
                // 限定, 整串是返回类型, 必须解析 (否则 expect_kw(operator) 撞在
                // 类型末段上, 声明降级 Opaque).
                else if matches!(self.peek_token_at(1), Some(CppTok::ColonColon(_)))
                    && !matches!(self.peek_token_at(2), Some(CppTok::Kw(CppKw::Operator, _)))
                {
                    true
                }
                // ident 后面是 & / * 然后 ident 然后 operator: 返回类型
                else if matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Amp | TokKind::Star,
                        ..
                    }))
                ) {
                    matches!(
                        self.peek_token_at(2),
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    ) && matches!(self.peek_token_at(3), Some(CppTok::Kw(CppKw::Operator, _)))
                } else {
                    false
                }
            },
            _ => false,
        };
        // M56: 上面那棵树只看得见「类型串里不带 `::` / `<...>`」的返回类型, 类模板
        // 的类外 operator 定义 (`T& V<T, N>::operator[]`) 三条形式全落空, 于是
        // 返回类型被当成类名、`expect_kw(operator)` 撞在 `T` 上。这里按
        // 嵌套名说明符的**反向**边界补一次判定 (与 `is_operator_fn_start_at`
        // 的形式 D 同一套扫描, 两边不会判得不一致)。
        let need_ret = need_ret || self.operator_decl_has_return_type();
        if need_ret {
            ret = self.parse_mangle_type()?;
            // M18: 跳过返回类型后的 * / & (例: `Class& operator/=`)
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star | TokKind::Amp,
                    ..
                }))
            ) {
                self.bump();
                ret = MangleType::ptr(Box::new(ret));
            }
        }
        // M56: 类外定义的嵌套名说明符 `V<T, NUM_EMBEDDED>::` / `geo::Point::` ——
        // 旧实现只认单段不带实参表的 `Ident ::` (形式 1 的 `Class::operator+`),
        // 于是带 template-id 或多段限定的类外 operator 定义在 `expect_kw(operator)`
        // 上撞墙, 整条声明降级成 `CppDecl::Opaque`。
        // 返回类型已经解析过 (`need_ret`) 时这里剩下的就只有链; 没解析时 (形式 2
        // `Class::operator+`) 整条限定名都是链 —— 两种情况同一套走法。
        let class: Option<String> = self
            .take_nested_name_specifier_segments()
            .map(|p| p.join("::"));
        // D-LINKAGE: 只有**非成员**运算符的 `static` 才是内部链接 (见函数开头)。
        let operator_is_static = class.is_none() && spec_static;
        self.expect_kw(CppKw::Operator)?;
        let op = self.parse_operator_name()?;
        // D221: 转型函数**没有**书写出来的返回类型 —— 转换目标就是它的返回类型
        // ([class.conv.fct]/1)。上面 `ret` 的默认是 `Void`, 留着它等于把
        // `operator machine_mode` 登记成「返回 void」, 那是错码而不是缺特性。
        if let Operator::CastTo(t) = &op {
            ret = t.clone();
        }
        let params = self.parse_param_list()?;
        let is_unary = params.is_empty() || matches!(op, Operator::CastTo(_));
        let _is_const = self.skip_cv_qual();
        // D163: 运算符函数(尤其 `operator new` / `operator delete` 等分配函数)的
        // 声明符后置修饰——`__attribute__((...))` / `noexcept` / `[[...]]` /
        // `throw(...)`——与自由函数路径(`parse_free_fn`: skip_cv_qual → skip_gnu_suffixes
        // → skip_specifiers)共用同一真源。此前本路只 skip_cv_qual 就直接进 `= 0`
        // 判定, 尾随 `__attribute__` / `noexcept` 无人消费 → 撞上 `;` 检查失败、转试
        // `parse_body` → 整条降级 `CppDecl::Opaque`。使 libstdc++ `c++config.h` 的
        // `[[__nodiscard__]] void* operator new(std::size_t) __attribute__((...))` 与
        // `void operator delete(void*) noexcept;`（随 libcpp `errors.ii` line 1300 展开）挂。
        // 现接回 `skip_specifiers` 单一真源（其内部已吞 skip_gnu_suffixes / noexcept /
        // override/final / `[[...]]` / `throw(...)` / `= 0`/`delete`/`default`）。异常
        // 规格与属性不进 OperatorFn IR（与自由函数/属性既有取舍一致），只消费不回录。
        self.skip_specifiers();
        // M18.0 / M30.6: `= 0` / `= delete` / `= default` (deleted / pure virtual /
        // defaulted operator) —— 词法判定与其它三条函数路径共用同一入口。
        let mut tail = SpecKinds::default();
        if self.take_deleted_or_pure_specifier(&mut tail) {
            self.consume_decl_semicolon();
            return Ok(CppDecl::OperatorFn {
                class,
                op,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                ret,
                is_unary,
                // 纯声明 (无函数体): 只有显式说明符给链接性。
                is_static: operator_is_static,
                is_inline: spec_inline,
            });
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            // 仅声明, 无函数体
            self.bump();
            return Ok(CppDecl::OperatorFn {
                class,
                op,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                ret,
                is_unary,
                // 纯声明 (无函数体): 只有显式说明符给链接性。
                is_static: operator_is_static,
                is_inline: spec_inline,
            });
        }
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        Ok(CppDecl::OperatorFn {
            class,
            op,
            params,
            body,
            ret,
            is_unary,
            is_static: operator_is_static,
            // 有函数体: 类体内定义的隐式 inline 由 `inject_class_name` 补,
            // 这里只记显式 `inline` 那一半。
            is_inline: spec_inline,
        })
    }

    /// D221: `operator` 之后是否跟着一个 **conversion-type-id** ([over.oper]/1,
    /// [class.conv.fct]/1) —— 转型函数的判据。
    ///
    /// 只认「类型起始」这一类 token: 运算符记号 (`+` `<<` `()` `[]` …) 由
    /// [`Self::parse_operator_name`] 的既有词法表负责, `new` / `delete` 是
    /// `CppTok::Kw(CppKw::New|Delete)` 而不是类型, 都不从本判据走。
    /// 标识符一支**不要求**它已是已知类型名: 转型函数的目标类型可以是本 TU 里
    /// 稍后声明的类 (`operator later_class ()`) 也可以是模板形参 (`operator T ()`),
    /// 要求「已知」会把合法写法继续留在硬错里; 真不是类型时
    /// `parse_mangle_type` 自己会报错, 不存在静默通过。
    fn at_conversion_type_id_start(&self) -> bool {
        match &self.peek {
            Some(CppTok::ColonColon(_)) => true,
            Some(CppTok::C(Tok { kind, .. })) => matches!(
                kind,
                TokKind::Ident
                    | TokKind::KwInt
                    | TokKind::KwUnsigned
                    | TokKind::KwSigned
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwVoid
                    | TokKind::KwBool
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
            ),
            _ => false,
        }
    }

    /// 解析 operator 后的运算符名 (如 + - * / << >> < > == != () [] -> etc.)
    fn parse_operator_name(&mut self) -> Result<Operator, CppParseError> {
        // D221: [over.oper]/1 的**第二种** operator-function-id ——
        // `operator conversion-type-id` (`operator machine_mode () const`)。
        // 这里过去只认「运算符记号」那一支, 类型起始一路落到函数末尾的
        // `Err(Unsupported("operator name"))` → 整条声明降级 Opaque →
        // **类体里排在它后面的所有成员一起消失** (实测 GCC `machmode.h:446`
        // 的 `ALWAYS_INLINE CONSTEXPR operator machine_mode () const`,
        // 于是 `static bool includes_p (machine_mode)` 查不到, 是 D220 之后
        // 25/34 generator TU 的首错)。
        // 表示法 `Operator::CastTo(MangleType)` 在枚举里**早就有**
        // (`mangle.rs:982`, Itanium 编码 `cv`), 缺的只是解析器把它产出来。
        if self.at_conversion_type_id_start() {
            let ty = self.parse_mangle_type()?;
            return Ok(Operator::CastTo(ty));
        }
        // 优先解析多元 (>=2 char)
        let saved = self.peek.clone();
        let t1 = self.bump();
        if let Some(t1) = t1 {
            // 先看 t1 自己是否已经是组合 token (如 PlusEq, Shl, EqEq 等)
            // M11 stdlib: 直接按 TokKind 映射, 避免多字符组合错误.
            if let CppTok::C(tok) = &t1 {
                if let Some(op) = crate::cpp::mangle::from_tok_kind(&tok.kind) {
                    // M30.2: operator[] / operator() 的 `[`/`(` 在
                    // from_tok_kind 命中提前返回, 需补吃配对的 `]` / `)`. 之前
                    // parse_param_list 撞上 RBracket 报 "expected (".
                    if matches!(tok.kind, TokKind::LBracket | TokKind::LParen) {
                        self.bump();
                    }
                    return Ok(op);
                }
            }
            let s1 = match &t1 {
                CppTok::C(Tok {
                    kind: TokKind::Plus,
                    ..
                }) => "+",
                CppTok::C(Tok {
                    kind: TokKind::Minus,
                    ..
                }) => "-",
                CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }) => "*",
                CppTok::C(Tok {
                    kind: TokKind::Slash,
                    ..
                }) => "/",
                CppTok::C(Tok {
                    kind: TokKind::Percent,
                    ..
                }) => "%",
                CppTok::C(Tok {
                    kind: TokKind::Caret,
                    ..
                }) => "^",
                CppTok::C(Tok {
                    kind: TokKind::Amp, ..
                }) => "&",
                CppTok::C(Tok {
                    kind: TokKind::Pipe,
                    ..
                }) => "|",
                CppTok::C(Tok {
                    kind: TokKind::Tilde,
                    ..
                }) => "~",
                CppTok::C(Tok {
                    kind: TokKind::Not, ..
                }) => "!",
                CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                }) => "<",
                CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                }) => ">",
                CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }) => "=",
                CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }) => ",",
                CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }) => "()",
                CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                }) => "[]",
                _ => "",
            };
            // 尝试 2-char 组合 (只当 s1 是单字符时)
            if s1.len() == 1 {
                let two = format!("{}{}", s1, peek_two_str(&self.peek));
                if let Some(op) = Operator::from_token(&two) {
                    // 吃掉第二个字符 (s1 已 bump, 还要再 bump 第二个)
                    if two.len() == 2 {
                        self.bump();
                    }
                    return Ok(op);
                }
            }
            if let Some(op) = Operator::from_token(s1) {
                // M30.2: operator[] / operator() 的 `[`/`(` 已消费,
                // 补吃配对的 `]` / `)` (否则后续 parse_param_list 撞上
                // RBracket 报 "expected (").
                if s1 == "[]" || s1 == "()" {
                    self.bump();
                }
                return Ok(op);
            }
        }
        // M26.1: `operator new` / `operator delete` (含 `[]` 数组形式)
        // 注意: t1 已被上面的 if-let 部分移走, 这里回看保存的 peek.
        if matches!(&saved, Some(CppTok::Kw(CppKw::New, _))) {
            if self.peek_is_lbracket() {
                self.bump(); // [
                self.expect_tok(TokKind::RBracket)?;
                return Ok(Operator::NewArr);
            }
            return Ok(Operator::New);
        }
        if matches!(&saved, Some(CppTok::Kw(CppKw::Delete, _))) {
            if self.peek_is_lbracket() {
                self.bump(); // [
                self.expect_tok(TokKind::RBracket)?;
                return Ok(Operator::DeleteArr);
            }
            return Ok(Operator::Delete);
        }
        let _ = saved;
        Err(CppParseError::Unsupported("operator name", self.span()))
    }

    /// D104: 把函数**形参**的数组声明符按 [dcl.fct]/5 调整成指针 ——「array of T」
    /// 形参的类型调整为「pointer to T」。真实触发点是 `gcc/gengtype.cc:2081` 的
    /// `matching_file_name_substitute (const char *filnam, regmatch_t pmatch[10],
    /// const char *trs)` 在 :2105 `pmatch[dolnum].rm_so` 下标形参名。
    ///
    /// 旧实现（loop A/B）对名后的 `[...]` 只按 bracket depth 整段**跳过**、把形参
    /// 登记成**元素标量类型**（`regmatch_t`），于是 `pmatch[i]` 在 sema 落到「既非
    /// Array 亦非 Pointer」分支 → `subscripted value is not an array or pointer`
    /// （纯干净拒绝、无静默错值）。glibc `tmpnam(char __s[20])` 等同形。
    ///
    /// 只把**最外层**一维转成指针（多维 `T name[A][B]` → `T (*name)[B]`，[dcl.fct]/5
    /// 只调外层、内层维度留在 pointee），内层保留维折成 [`MangleType::Array`]。复用
    /// 声明符数组后缀的单真源 [`Self::parse_array_declarator_suffix`] 捕获各维并消费
    /// 干净（含所有降级路径），故调用方无需再跳过 `[...]`。
    ///
    /// 返回 `Some(调整后的指针类型)` 表示形参带可建模的数组后缀；`None` 表示
    /// **保持 `ty` 不变**，覆盖三种保守情形（构造性零回归）：
    ///   - 名后根本无 `[` （普通标量/指针/引用/函数指针形参，完全不变）；
    ///   - `unmodeled`（维度折不出正整数常量、VLA 等，此前也必然失败）；
    ///   - **保留维**（丢掉最外层后仍剩的维）含依赖边界 `Sym`（模板 NTTP，形参场景
    ///     无法当场定长）—— 维持旧标量登记，绝不拿「未验证的数组层」换静默错值。
    fn adjust_param_array_to_pointer(
        &mut self,
        base: &MangleType,
    ) -> Result<Option<MangleType>, CppParseError> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            return Ok(None);
        }
        let suffix = self.parse_array_declarator_suffix(false)?;
        if suffix.unmodeled {
            return Ok(None);
        }
        // 至少有一个数组括号才调整；`deduce_outer` 表示最外层是省略边界 `[]`。
        if !(suffix.deduce_outer || !suffix.dims.is_empty()) {
            return Ok(None);
        }
        // 丢掉最外层一维：省略边界 `[]` 即最外层，否则 dims[0] 是最外层（源序在前）。
        let keep: &[ArrayDim] = if suffix.deduce_outer {
            &suffix.dims[..]
        } else {
            &suffix.dims[1..]
        };
        let mut pointee = base.clone();
        // 保留维按源序（内层在后），从最内层往回套 Array。
        for dim in keep.iter().rev() {
            match dim {
                ArrayDim::Const(n) => pointee = MangleType::Array(Box::new(pointee), *n),
                // 保留维 (内层) 的边界要么是非类型模板形参名, 要么是 parser 折不动的
                // 显式边界 (`void f(int a[M][traits<X>::s])` 的内层)。两种都只能在 sema
                // 求值, 形参场景当场给不出定长 —— 维持旧的保守标量登记, 绝不拿
                // 「未验证的数组层」换静默错值。
                ArrayDim::Sym(_) | ArrayDim::Deferred(_) => return Ok(None),
            }
        }
        Ok(Some(MangleType::ptr(Box::new(pointee))))
    }

    fn parse_param_list(&mut self) -> Result<Vec<(String, MangleType)>, CppParseError> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let mut params = vec![];
        // D111: 与 `params` 同步维护的「本形参默认实参表达式」表 (解析成功=Some / 否则 None),
        // 供 deduce 判定少实参合法性 + native 调用点补齐。
        let mut defaults: Vec<Option<CppExpr>> = vec![];
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                })
            ) {
                break;
            }
            // D87: `const` **不能在这里被吞掉**。旧代码写着「跳过 const 限定 (例如
            // `T const&` 表达成 const T& )」并直接 `continue`, 于是形参类型里的所指
            // cv 在最源头就丢了 —— `U(const S*)` 与 `U(S*)` 变成同一个类型值 (选错支)
            // 又同一个链接名 (重复定义)。`parse_mangle_type` 自己认前置 cv (记进
            // pending 并由 `*`/`&` 取走), 这里不预剥才能让它生效; `T const&` 那一形
            // 由后置 cv 分支与 `&` 后缀分支负责。
            // M11 stdlib: variadic `...` (C 风格变参)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ellipsis,
                    ..
                }))
            ) {
                self.bump();
                // 类型层的真形是 `MangleType::Ellipsis` (而不是 `Void`): 「这一项是
                // `...`」是函数类型的**身份信息**, 退化成 `Void` 就等于把它丢掉 ——
                // 调用点因此无法知道该不该做 float→double 默认促升 (D67)。
                // 名字仍用 `...`: `build_func_decl` 等按名识别伪形参的一侧不变。
                params.push(("...".to_string(), MangleType::Ellipsis));
                defaults.push(None);
                break;
            }
            let mut ty = self.parse_mangle_type()?;
            // G12: 参数包形参 `Args... args` / `Types&&... ts` —— 类型后的
            // `...` 是**包声明** (不是 C 风格变参, 那个是独立的 `...` token,
            // 已由循环开头的分支处理). 记成 1 元素 `VariadicPack`, 单态化时
            // 按推导出的实参个数摊平成 N 个普通形参.
            let mut is_param_pack = false;
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::AndAnd,
                    ..
                }))
            ) {
                // `Args&&... args` 万能引用形参: `&&` 属于元素类型
                self.bump();
                ty = MangleType::lref(Box::new(ty));
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ellipsis,
                    ..
                }))
            ) {
                self.bump();
                is_param_pack = true;
            }
            // D104: 未命名数组形参 `char[20]` 按 [dcl.fct]/5 调整成 `char*`（消费
            // `[...]` 后缀并返回调整后类型；无数组后缀/无法建模时返回 None、ty 不变）。
            if let Some(adj) = self.adjust_param_array_to_pointer(&ty)? {
                ty = adj;
            }
            // 跳过 const 后缀限定
            if self.at(CppKw::Const) {
                self.bump();
            }
            // 跳过 & / && / * 后缀 (C++ 中可放在标识符前);
            // M30.2: `T&&` 右值引用同按引用处理 (移动语义降级).
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Amp | TokKind::AndAnd,
                    ..
                }))
            ) {
                self.bump();
                ty = MangleType::lref(Box::new(ty));
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                self.bump();
                ty = MangleType::ptr(Box::new(ty));
            }
            // M18.0: 函数指针形参 `int (*name)(args)` 解析为
            //   `Pointer(Function { ret: int, params: [args...] })`。
            //   形式: 紧跟 `(` `*` ident `)` 然后 `(` ... `)`。
            //
            //   内层形参表**必须递归解析** (同一个 `parse_param_list` 入口,
            //   所以嵌套函数指针形参 `void (*cb)(int (*)(int))` 也能展开)。
            //   之前只按括号 depth 把 `(args)` 当原文丢掉, 类型记成
            //   `Pointer(返回类型)`: legacy C 发射器本来就把这个形参近似成
            //   `T*` 以至看不出来, 但 native sema 的重载决议拿不到真实签名,
            //   `istream& operator>>(istream& (*)(istream&))` 永远比不中,
            //   `is >> std::ws` 因此退化成内建 `>>` (对流对象做 shr) → 运行期段错。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                // `(` `*` ident `)` `( ... )`
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                })) = self.peek_token_at(1)
                {
                    self.bump(); // (
                                 // `(*const cb)` / `(*volatile cb)`: `*` 与形参名之间可夹
                                 // cv-qualifier. 类内同形 `parse_member_fnptr` 早已用
                                 // `Star|KwConst|KwVolatile` 循环消化, 这里补齐参数表路径
                                 // (libcpp charset.cc `conversion_loop` 的 `int (*const one_conversion)(...)`).
                                 // 注: `const`/`volatile` 在 C++ lexer 下可能是 `CppTok::Kw(CppKw::*)`
                                 // 或 `CppTok::C(Tok{kind:Kw*})` 双形态 (参 parse_mangle_type 注释), 两者都跳.
                    loop {
                        if self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                            self.bump();
                            continue;
                        }
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Star | TokKind::KwConst | TokKind::KwVolatile,
                                ..
                            }))
                        ) {
                            self.bump();
                            continue;
                        }
                        break;
                    }
                    let name = self.expect_ident().unwrap_or_else(|_| "_".into());
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        self.bump(); // )
                    }
                    // 形参表: 递归同一个 parse_param_list (它自己消费左/右括号)
                    let mut fn_params: Vec<MangleType> = Vec::new();
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    ) {
                        fn_params = self
                            .parse_param_list()?
                            .into_iter()
                            .map(|(_, t)| t)
                            .collect();
                    }
                    params.push((
                        name,
                        MangleType::ptr(Box::new(MangleType::Function {
                            ret: Box::new(ty),
                            params: fn_params,
                        })),
                    ));
                    defaults.push(None);
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                    continue;
                }
            }
            let name = if self.at_name_ident() {
                Some(self.expect_ident()?)
            } else {
                None
            };
            // D104: 带名数组形参 `char __s[20]` (tmpnam_r) / `regmatch_t pmatch[10]`
            // 按 [dcl.fct]/5 调整成指针（消费名后 `[...]` 后缀；无数组后缀/无法建模时
            // 返回 None、ty 不变，维持旧行为）。
            if let Some(adj) = self.adjust_param_array_to_pointer(&ty)? {
                ty = adj;
            }
            // D27: 形参名后的 GNU attribute 尾缀 `__attribute__((__unused__))`
            // (libcpp charset.cc `convert_no_conversion(iconv_t cd ATTRIBUTE_UNUSED, ...)`),
            // 与 free-fn/global-var 声明符路径同一真源 `skip_gnu_suffixes`.
            self.skip_gnu_suffixes();
            params.push((
                name.unwrap_or_else(|| "_".into()),
                if is_param_pack {
                    MangleType::VariadicPack(vec![ty])
                } else {
                    ty
                },
            ));
            defaults.push(None);
            // M30.2 / D111: 默认实参 `= expr`。
            // 旧行为 (M30.2) 是 depth-skip 直接丢弃值 —— 那是 deduce 少实参无法安全放宽
            // 的根因 (调用点拿不到缺省值 -> 补进去就是静默错值)。D111 改为**尝试解析**
            // 该赋值表达式: 成功且是「安全叶子」(字面量 / 不引用本函数形参的 Ident) 才记
            // `Some`, 供 deduce 放宽少实参并由 native 调用点补齐; 解析失败或复杂默认
            // (调用/成员/括号/引用形参等) 一律退回 depth-skip 并记 `None` (= 保守不放宽
            // -> 硬拒, 属安全假阴性, 绝不产生静默错值)。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump(); // =
                             // 快照: parse_assignment 失败时回退 (词法 + 非词法状态一并还原,
                             // 循本仓库 parse_member_decl_qualified 同款回滚约定, 消除 deferred_gt
                             // 在投机解析里被 `>>` 拆分累加两次而未还原的残险)。
                let saved_lex = self.lex.clone();
                let saved_peek = self.peek.clone();
                let saved_deferred_gt = self.deferred_gt;
                let saved_nttp_angle_stop = self.nttp_angle_stop;
                let parsed = match self.parse_assignment() {
                    Ok(e) => Some(e),
                    Err(_) => {
                        self.lex = saved_lex;
                        self.peek = saved_peek;
                        self.deferred_gt = saved_deferred_gt;
                        self.nttp_angle_stop = saved_nttp_angle_stop;
                        None
                    },
                };
                // D111(B-2) 安全叶子判定 —— 默认表达式会被 native **原样 append 到调用点**、
                // 由调用方作用域求值, 故只有「与调用方作用域无关」的值才安全:
                //   (1) 字面量 (Int/Float/Str) 本就上下文无关;
                //   (2) 引用一个编译期整数常量 (枚举量 / `const int`) 的裸 Ident —— 在**声明
                //       作用域**经 `int_const_value` 当场折成 `IntLit(值)` 再携带, 从而免疫调用
                //       点同名遮蔽 (实测: 调用点若恰有同名局部 `int SIGNED=1`, 原样携带 Ident 会
                //       把默认解析成 1 -> 静默错值; 折成字面量则恒等于声明值)。
                // 引用本形参名 / 本模板非类型形参名 (`cur_nttp_names`) / `_`、非常量 Ident、
                // 以及调用/成员/括号等复杂式一律 None = 保守不放宽 -> 硬拒, 绝不产生静默错值。
                let consumed = parsed.is_some();
                let safe_default: Option<CppExpr> = match parsed {
                    Some(e @ (CppExpr::IntLit(_) | CppExpr::FloatLit(_) | CppExpr::StrLit(_))) => {
                        Some(e)
                    },
                    Some(CppExpr::Ident(n)) => {
                        let shadows_param = params.iter().any(|(pn, _)| pn == &n);
                        let shadows_tmpl = self.cur_nttp_names.iter().any(|p| p == &n);
                        if n == "_" || shadows_param || shadows_tmpl {
                            None
                        } else {
                            self.int_const_value(&n).map(|v| CppExpr::IntLit(v as i64))
                        }
                    },
                    _ => None,
                };
                match (consumed, safe_default) {
                    (_, Some(e)) => {
                        // parse_assignment 停在 `,` / `)` (均不消费), 循环尾的 Comma 分支照常处理。
                        if let Some(slot) = defaults.last_mut() {
                            *slot = Some(e);
                        }
                    },
                    (true, None) => {
                        // 已消费但判定不安全 (或折叠失败): 默认表达式已被 parse_assignment 吃掉、
                        // 无法再 skip; 记 None 即可 (deduce 不放宽)。self.peek 已停在 `,`/`)`, 无需再 skip。
                    },
                    (false, _) => {
                        // 回退: 用旧的 depth-skip 把 `= ...` 消费到 `,`/`)`, 记 None。
                        let mut depth = 0i32;
                        while let Some(tt) = &self.peek {
                            match tt {
                                CppTok::C(Tok {
                                    kind: TokKind::LParen | TokKind::LBrace,
                                    ..
                                }) => {
                                    depth += 1;
                                    self.bump();
                                },
                                CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                }) => {
                                    if depth == 0 {
                                        break;
                                    }
                                    depth -= 1;
                                    self.bump();
                                },
                                CppTok::C(Tok {
                                    kind: TokKind::RBrace,
                                    ..
                                }) => {
                                    depth -= 1;
                                    self.bump();
                                },
                                CppTok::C(Tok {
                                    kind: TokKind::Comma,
                                    ..
                                }) if depth == 0 => break,
                                _ => {
                                    self.bump();
                                },
                            }
                        }
                    },
                }
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
            }
        }
        self.bump();
        // D111: 将本次形参表的默认表达式快照到 parser 字段 (外层返回时最后写入为准),
        // 供紧随其 `parse_param_list()` 的声明符路径读取。
        self.param_default_exprs = defaults;
        Ok(params)
    }

    /// 解析成员变量 (支持 `int a, b, c;`)
    /// M17.0: 识别 `mutable int n;` 修饰, 标记 is_mutable=true.
    /// 解析类内成员变量声明: `<decl-specifier-seq> init-declarator-list ;`
    ///
    /// 按 init-declarator 列表展开成 N 个 `CppDecl::MemberVar` (`int a, b;` 两个
    /// 字段); 指针/引用/数组层级属于**各自的** declarator ([dcl.name]),
    /// `int *p, q;` 里 `q` 是 `int` 而不是 `int*`。
    fn parse_member_var(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let is_mutable = if self.at(CppKw::Mutable) {
            self.bump();
            true
        } else {
            false
        };
        // 检测 volatile / const 前缀限定符 (顺序可交错: `const volatile int x;`)
        let mut is_volatile = false;
        let mut is_const = false;
        loop {
            if self.at(CppKw::Volatile) {
                is_volatile = true;
            } else if self.at(CppKw::Const) {
                is_const = true;
            } else {
                break;
            }
            self.bump();
        }
        let ty = self.parse_mangle_type()?;
        // M30.2: 无名位域 `int :32;` (结构体 padding, glibc __fd_set) —— 它**参与
        // 布局** (占 N 位 padding), 所以必须作为成员进入符号表; 但匿名成员在同一个
        // 类里可以出现多次, 旧实现给它们同名 `_`, 于是 `ClassAbi::flatten_fields`
        // 的按名去重会把后来的 padding 整个丢掉 (后面的成员因此集体前移)。
        // 这里改用与 `__anon_aggr_N` / `__anon_enum_N` 同一个计数器生成唯一占位名:
        // 源语言里无法写出这个名字, 不会与真成员或布局层合成名撞车。
        let first_name = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            }))
        ) {
            self.anon_counter += 1;
            format!("__bf_pad_{}", self.anon_counter)
        } else {
            self.expect_ident()?
        };
        // 第一个 declarator 名前的 `*` / `&` 已被类型解析器折进 `ty`, 剥回来交给
        // 它自己 (指针层级不属于 decl-specifier, 见 split_declarator_layers).
        let (base_ty, first_layers) = Self::split_declarator_layers(ty);
        let spec = DeclSpec {
            ty: base_ty,
            is_static: false,
            is_volatile,
            is_const,
        };
        let mut declarators: Vec<InitDeclarator> = Vec::new();
        let mut head = Some((first_layers, first_name));
        loop {
            let (layers, name) = match head.take() {
                Some(h) => h,
                None => {
                    // 逗号之后的 declarator: 名前的 `*` / `&` 属于它自己
                    let layers = self.parse_declarator_ptr_layers()?;
                    (layers, self.expect_ident()?)
                },
            };
            // M52: 数组成员 `Key keys_[1024];` / `char _shortbuf[1];`.
            //
            // 之前这里只按 bracket depth 把下标**整段跳过** (注释说"数组成员退化为
            // 指针", 实际连指针都不是 —— 字段类型就是元素类型), 于是 `keys_[i]` 在
            // sema 的 `Index` 分支撞上
            // `_ => Err("subscripted value is not an array or pointer")`:
            // 任何以定长数组做存储的容器都不可用 (`<flat_map>` 的
            // flat_multimap/flat_set 的 `keys_[1024]`、`<array>` 的 `data_[N]`).
            // 现在把可求值的常量维度真正折进 `MangleType::Array`.
            //
            // 边界: 维度依赖模板非类型形参 (`T data_[N];` 里的 `N`) 或是不完整数组
            // (`int a[];`) 时, parser 阶段无从求值 —— 保持原有的跳过行为, 不新增
            // 错误 (那是"模板内依赖数组边界"这条独立空缺, 不该由本路径顺带改变).
            // 维度属于**本 declarator**: `int *a[2], b;` 里只有 `a` 是数组.
            let mut array_dims: Vec<ArrayDim> = Vec::new();
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                }))
            ) {
                // `[` 的右边界: peek 此刻就是 `[`, 而 `lex.pos` 总停在 peek 之后。
                let bound_start = self.lex.pos;
                self.bump(); // '['
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    self.bump(); // ']' —— 无边界数组, 不建模
                    continue;
                }
                let size_expr = self.parse_expr()?;
                // 边界的源码原文必须在消费 `]` 之前切出来 (见 `bound_src_text`)。
                let bound_text = self.bound_src_text(bound_start);
                // [dcl.array]/5 + [temp.dep.constexpr]: 与名后缀路径同一真源。
                // 旧代码在这里把折不动的整个维度**丢掉**, 成员退化成标量 `T`
                // (`T items[N];` 实例化后 `v.items[0]` 报"不可下标"; 实测
                // `struct X { int a[S::K]; };` 得到 `sizeof(X)==4`, g++ 是 16) ——
                // 依赖边界走 `Sym` 留名字, 其余走 `Deferred` 把表达式交给 sema。
                array_dims.push(self.array_dim_from_bound(bound_text, size_expr));
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    self.bump(); // ']'
                }
            }
            let mut declarator = InitDeclarator {
                layers,
                array_dims,
                fn_params: None,
                name,
                init: None,
                bit_width: None,
            };
            // M30.2: 位域 `int x : 3;` / `enum E e : 8;` / `int : 0;` —— **折出常量**
            // 存进 AST, 交给布局层 (旧实现只 `skip_bitfield_width` 把宽度丢掉, 于是
            // 每个位域按声明类型占满字节, 实测 `cpp_buffer.sysp` g++=105 / dcc=108)。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Colon,
                    ..
                }))
            ) {
                self.bump();
                declarator.bit_width = Some(self.parse_bitfield_width());
            }
            // NSDMI `= init`: 现在**存进 AST**而不是只消费掉 ——
            // `static constexpr bool value = true;` / `int x = 3;` 的初值是常量折叠
            // 与默认构造的输入。花括号 / 不可表达式形态仍只消费掉 (折不出常量时下游
            // 按无初值处理), 但不能因为它的存在而吞掉后面的声明符 —— 旧实现的
            // "跳到 `;`" 就把 `int a = f(x), b;` 里的 `b` 静默丢过。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump();
                let save = self.clone_state_for_init();
                match self.parse_expr() {
                    Ok(e)
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::Comma | TokKind::Semi,
                                ..
                            }))
                        ) =>
                    {
                        declarator.init = Some(e);
                    },
                    _ => {
                        self.restore_state_for_init(save);
                        self.skip_init_to_declarator_end();
                    },
                }
            }
            declarators.push(declarator);
            // `,` 之后还有下一个 init-declarator
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            break;
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(declarators
            .into_iter()
            .map(|d| CppDecl::MemberVar {
                ty: d.full_ty(&spec),
                name: d.name.clone(),
                is_mutable,
                is_volatile: spec.is_volatile,
                is_const: spec.is_const,
                is_static: spec.is_static,
                init: d.init,
                bit_width: d.bit_width,
            })
            .collect())
    }

    /// 解析并**折叠**位域宽度 (调用点已吃掉 `:`)。
    ///
    /// 见 [`BitWidth`]: 折不出常量时返回 `NonConstant(原文)` 由 sema 硬错, 这里
    /// **不**回退成 `Const(0)` 也不回退成「没有位域」—— 两者都会把一个已知错误的
    /// 位置伪装成排好版的布局, 而位域错位的后果是静默读邻居的位。
    ///
    /// 试解析失败时整段回退到旧的按括号深度跳到 `,` / `;` (词法位置一起复位),
    /// 保证宽度原文还能取到、后面的声明符不会被吞掉 (`int a : 1, b;` 的 `b`)。
    fn parse_bitfield_width(&mut self) -> BitWidth {
        let start = self.lex.pos;
        let save = self.clone_state_for_init();
        if let Ok(e) = self.parse_expr() {
            if let Some(v) = self.fold_int_const_expr(&e) {
                if v >= 0 {
                    if let Ok(w) = u32::try_from(v) {
                        return BitWidth::Const(w);
                    }
                }
            }
        }
        // 折不出: 回到 `:` 之后, 按原文区间取诊断文本并跳到声明符结尾。
        self.restore_state_for_init(save);
        self.skip_bitfield_width();
        // 词法机的 pos 是「已取出的 peek 之后」, 所以区间会带上收尾的 `,` / `;`。
        let text = self.capture_src_text(start, self.lex.pos);
        BitWidth::NonConstant(
            text.trim()
                .trim_end_matches(|c| c == ';' || c == ',')
                .trim()
                .to_string(),
        )
    }

    /// 类内初值解析的**状态快照**: 试解析失败时要能回到 `=` 之后继续按原文跳过。
    /// (词法机位置 + 当前 peek token; 不涉及符号表, 所以试解析本身无副作用)
    fn clone_state_for_init(&self) -> (usize, Option<CppTok>) {
        (self.lex.pos, self.peek.clone())
    }

    fn restore_state_for_init(&mut self, save: (usize, Option<CppTok>)) {
        self.lex.pos = save.0;
        self.peek = save.1;
    }

    /// 跳过位域宽度 `: expr` (停在顶层 `,` / `;` 前, 括号内的不生效).
    fn skip_bitfield_width(&mut self) {
        let mut depth = 0i32;
        while let Some(t) = &self.peek {
            match t {
                CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }) => {
                    depth += 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }) => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::Semi | TokKind::Comma,
                    ..
                }) if depth == 0 => break,
                _ => {
                    self.bump();
                },
            }
        }
    }

    /// 跳过初始化式直到**本声明符**结束 (顶层 `,` / `;` / `}`), 括号与花括号
    /// 内部的逗号不算 (`int a = Foo(1, 2), b;` 里的 `b` 仍是一个声明符).
    fn skip_init_to_declarator_end(&mut self) {
        let mut depth = 0i32;
        while let Some(t) = &self.peek {
            match t {
                CppTok::C(Tok {
                    kind: TokKind::LParen | TokKind::LBracket | TokKind::LBrace,
                    ..
                }) => {
                    // 只按真括号计深度: `<` 可能是关系运算符 (`int a = x < y, b;`),
                    // 不能当模板尖括号吞.
                    depth += 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::RParen | TokKind::RBracket | TokKind::RBrace,
                    ..
                }) => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    self.bump();
                },
                CppTok::C(Tok {
                    kind: TokKind::Semi | TokKind::Comma,
                    ..
                }) if depth == 0 => break,
                _ => {
                    self.bump();
                },
            }
        }
    }
    /// M30.2: 类内函数指针成员 `Ret (*name) (args);`
    /// (cpp_hash_table::alloc_node 等)。
    ///
    /// D42: 旧实现把这类成员**一律降级成 `void*`** (旧注释: 「dcc Cpp AST 无函数
    /// 指针类型, 降级为 void* 成员」), 该前提早已不成立 —— `MangleType::Function`
    /// 存在, 且 sema / lower_ir / 四个后端都吃 `Pointer(Function)` (全局变量
    /// `parse_global_fnptr_decl` / 形参 `parse_param_list` / 别名
    /// `parse_typedef_decl` / 局部括号声明符同一形状)。留在 `void*` 的代价:
    /// 成员访问点 `p->handler` 的类型是 `void*`, 间接调用拿不到形参表与返回类型
    /// —— `(*p->handler)(g)` 在 lower_ir 的窄门控下只能继续硬错。
    /// 先试精确解析; 不成立时**整段回退**旧实现 (lex/peek 一起恢复), 保住原有
    /// 容错覆盖面。legacy 文本侧无差异: `mangle_to_c` 对 `Function` 只发返回类型,
    /// `Pointer(Function{ret,..})` 与改动前的 `Pointer(Void)` 对 `void` 返回**逐字
    /// 一致**, 布局同为 8 字节。
    fn parse_member_fnptr(&mut self) -> Result<CppDecl, CppParseError> {
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        if let Some((name, ty)) = self.try_parse_member_fnptr_ty() {
            self.consume_fnptr_member_suffix();
            return Ok(CppDecl::MemberVar {
                ty,
                name,
                is_mutable: false,
                is_volatile: false,
                is_const: false,
                is_static: false,
                init: None,
                bit_width: None,
            });
        }
        self.lex = saved_lex;
        self.peek = saved_peek;
        // 入口: peek 从返回类型开始 (`Ret (*name)(...)` / `(*name)(...)`),
        // 调用方前瞻已确认 `( * name` 形态; 此处先吃掉返回类型词到 `(`.
        let mut guard = 0;
        while guard < 8 {
            match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
                | None => break,
                _ => {
                    self.bump();
                },
            }
            guard += 1;
        }
        self.bump(); // (
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Star | TokKind::KwConst | TokKind::KwVolatile,
                ..
            }))
        ) {
            self.bump();
        }
        let name = self.expect_ident()?;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            self.bump(); // )
        }
        // 参数列表 `(...)` (可能多组, 返回函数指针)
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            self.bump();
            let mut depth = 1i32;
            while depth > 0 {
                match self.bump() {
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    })) => depth += 1,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    })) => depth -= 1,
                    None => break,
                    _ => {},
                }
            }
        }
        // `noexcept` / `= 0` / `__attribute__` 后缀与结尾 `;` (与精确路径共用)
        self.consume_fnptr_member_suffix();
        Ok(CppDecl::MemberVar {
            ty: MangleType::ptr(Box::new(MangleType::Void)),
            name,
            is_mutable: false,
            is_volatile: false,
            is_const: false,
            is_static: false,
            init: None,
            bit_width: None,
        })
    }

    /// D42: 精确解析类内函数指针成员的**声明符部分** `Ret (*name)(params)`,
    /// 产出 (名字, `Pointer{ptr_layers}(Function{ret, params})`)。
    ///
    /// 返回 `None` = 形状不认识, 由调用方回退旧实现, 因此这里**不用 `?`**
    /// 上抛硬错。与 `try_parse_paren_fnptr_declarator` (局部语句侧) 同形:
    /// 括号**前**的 `*` 属于被指函数的返回类型 (`char *(*alloc)(size_t)` 的 ret
    /// 是 `char*`), 所以 `ret` 直接用 `parse_mangle_type` 的**未拆层**结果。
    fn try_parse_member_fnptr_ty(&mut self) -> Option<(String, MangleType)> {
        let ret = self.parse_mangle_type().ok()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return None;
        }
        self.bump(); // (
        let mut ptr_layers = 0usize;
        loop {
            if self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwConst | TokKind::KwVolatile,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                self.bump();
                ptr_layers += 1;
                continue;
            }
            break;
        }
        if ptr_layers == 0 {
            return None;
        }
        let name = self.expect_ident().ok()?;
        // 只支持名字后紧跟 `)`: 括号内嵌数组 (`(*alloc_node[3])(void)`) 留给旧路径。
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return None;
        }
        self.bump(); // )
        let params: Vec<MangleType> = match self.parse_param_list() {
            Ok(ps) => ps.into_iter().map(|(_, t)| t).collect(),
            Err(_) => return None,
        };
        // 参数表后再有一组 `(` (返回函数指针的成员) 不属本轮范围, 回退旧路径。
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return None;
        }
        let mut ty = MangleType::ptr(Box::new(MangleType::Function {
            ret: Box::new(ret),
            params,
        }));
        for _ in 1..ptr_layers {
            ty = MangleType::ptr(Box::new(ty));
        }
        Some((name, ty))
    }

    /// 函数指针成员声明符之后的可选后缀: `noexcept` / `= 0` / `__attribute__`
    /// 与结尾 `;`。D42 前后两条路径 (精确 / 降级 `void*`) 共用, 以免两种写法
    /// 在后缀容错上分叉。
    fn consume_fnptr_member_suffix(&mut self) {
        loop {
            if self.at(CppKw::Noexcept) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            // M30.2: `__attribute__ ((...))` 后缀 - 跳过整个属性
            // (gcc 回调函数指针成员大量使用 __format__/__nonnull__ 等).
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) = &self.peek
            {
                if text == "__attribute__" || text == "__attribute" {
                    self.bump();
                    // 跳过 ((...))
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    ) {
                        let mut depth = 0i32;
                        while let Some(t) = self.peek.clone() {
                            match t {
                                CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                }) => {
                                    depth += 1;
                                    self.bump();
                                },
                                CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                }) => {
                                    self.bump();
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                },
                                _ => {
                                    self.bump();
                                },
                            }
                        }
                    }
                    continue;
                }
            }
            break;
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
    }

    /// 名字段是否是**嵌套名说明符 + 形参表**: `Ident (:: [~] Ident [<模板实参>])* (`。
    ///
    /// M30.2 的原实现只看**一段**限定 (`Class::method(`), 于是
    /// `ns::Class::method(` / `ns::Class<T>::method(` / `A::B::~A(` 全部掉出分类器,
    /// 整条声明降级成 Opaque (实测 `int geo::Point::sum() const { ... }` 这类
    /// 命名空间内类的类外定义在 native 路径完全不可用)。
    /// 这里按 [basic.lookup.qual] 的嵌套名语法逐段走, 只多要求一件事:
    /// 最后紧跟 `(` (否则是 `ns::x = 5` 这类静态成员定义, 归变量分支)。
    fn looks_like_out_of_class_def(&mut self, name_pos: usize) -> bool {
        self.qualified_chain_ends_with(name_pos, TokKind::LParen)
    }

    /// D11: 类外**静态数据成员定义**形态 `int V<T>::cnt = 0;` /
    /// `V<T>::cnt;` —— 与函数形态是同一条限定链文法 ([basic.lookup.qual]/1),
    /// 只是链尾的声明符起始是 `=` / `,` / `;` 而不是 `(`。
    /// 早先的分类器只认 `(`, 于是这类声明掉进「全局变量」分支: 变量解析器只吃
    /// 一个裸名字, 撞上 `<` 就失败, 整条声明降级成 `CppDecl::Opaque`。
    fn looks_like_out_of_class_var_def(&mut self, name_pos: usize) -> bool {
        [TokKind::Assign, TokKind::Comma, TokKind::Semi]
            .iter()
            .any(|kind| self.qualified_chain_ends_with(name_pos, *kind))
    }

    /// 限定链 `Ident (<模板实参>)? (:: ([~] Ident) (<模板实参>)?)*` 之后是否紧跟
    /// `term` —— [`Self::looks_like_out_of_class_def`] 与其静态成员变体的共用实现。
    fn qualified_chain_ends_with(&mut self, name_pos: usize, term: TokKind) -> bool {
        let ident = |p: &mut Self, i: usize| {
            matches!(
                p.peek_token_at(i),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            )
        };
        if !ident(self, name_pos) {
            return false;
        }
        let mut k = name_pos + 1;
        // 首段同样可以带模板实参 (`int V<T>::cnt = 0;` 里的 `V<T>`) —— 下面的循环
        // 只处理 `::` 之后的段, 不加这一段就会在首段的 `<` 上判否。
        if matches!(
            self.peek_token_at(k),
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            match self.skip_template_args_at(k) {
                Some(after) => k = after,
                None => return false,
            }
        }
        loop {
            if !matches!(self.peek_token_at(k), Some(CppTok::ColonColon(_))) {
                return false;
            }
            k += 1;
            // 析构 `~Cls`
            if matches!(
                self.peek_token_at(k),
                Some(CppTok::C(Tok {
                    kind: TokKind::Tilde,
                    ..
                }))
            ) {
                k += 1;
            }
            // M56: 链尾段可以是 **operator-function-id** —— 类外定义的
            // `V<T, NUM_EMBEDDED>::operator[] (int)` 末段是 `Kw(Operator) [ ]`,
            // 不是 Ident。[over.oper]/1 规定 operator-id 只能作为声明符出现且其后
            // 只能是形参表, 所以这里只在 `term == LParen` (函数定义) 时承认它;
            // 静态数据成员定义那条链 (`=` / `,` / `;`) 末尾永不可能挂 operator-id。
            if term == TokKind::LParen && self.operator_id_len_at(k).is_some() {
                return true;
            }
            if !ident(self, k) {
                return false;
            }
            k += 1;
            // 模板实参 `Cls<...>` (类模板特化的类外定义)
            if matches!(
                self.peek_token_at(k),
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                match self.skip_template_args_at(k) {
                    Some(after) => k = after,
                    None => return false,
                }
            }
            if matches!(self.peek_token_at(k), Some(CppTok::C(Tok { kind, .. })) if kind == term) {
                return true;
            }
            if !matches!(self.peek_token_at(k), Some(CppTok::ColonColon(_))) {
                return false;
            }
        }
    }

    /// 当前位置是 template-id 的实参表 `<...>` **且闭合 `>` 之后紧跟 `::`** 时,
    /// 消费它并返回实参列表的书写形态文本; 否则一个 token 都不吃 (返回 None)。
    ///
    /// 按 [basic.lookup.qual]/1, 类外定义的限定名里只有「后面还有 `::`」的
    /// template-id 才是嵌套名说明符的一部分: `V<T>* f()` 的 `<T>` 属于返回类型,
    /// `f<int>(x)` 的 `<int>` 属于函数模板特化的实参表, 两者都不许吃掉。
    ///
    /// 实参用**文本**承载而不是 `Vec<MangleType>`, 与偏特化 `pattern_text` 的既有
    /// 约定一致: 限定形态要原样进 `CppDecl::{MemberFn,Ctor,Dtor}::class`, 下游按
    /// 「主模板名」把它匹配回类模板
    /// (见 [`Self::attach_out_of_class_template_members`]), 而类模板的类外定义写的
    /// 实参恒等于它自己的形参名, 保留拼写即可, 不需要类型结构。
    fn take_template_args_if_followed_by_scope(&mut self) -> Option<String> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            return None;
        }
        let after = self.skip_template_args_at(0)?;
        // `after < 2` 只可能是空实参表 `<>` —— 那不是类模板的限定名段
        if after < 2 || !matches!(self.peek_token_at(after), Some(CppTok::ColonColon(_))) {
            return None;
        }
        Some(self.scan_template_args_text_after_lt())
    }

    /// 见 [`Self::take_template_args_if_followed_by_scope`]: 命中的实参表并入段名。
    fn attach_template_args_if_nested(&mut self, seg: String) -> String {
        match self.take_template_args_if_followed_by_scope() {
            Some(args) => format!("{}<{}>", seg, args),
            None => seg,
        }
    }

    /// D11: 识别并消费「类模板的类外定义」的**整条限定名** (含声明符段):
    /// `[::] Seg (:: Seg)*`, 其中 Seg = `Ident [<实参>]` 或链尾的 `~Ident`;
    /// 要求**至少一段带实参表** (不带的一律交回既有路径 —— 它们的返回类型解析
    /// 已经工作正常, 不能在这里抢) 且链尾紧跟声明符起始 (`(` = 函数 / 构造 /
    /// 析构, `=` / `,` / `;` = 静态数据成员)。
    ///
    /// 不命中时**完全回滚** token 状态 (lex + peek), 所以对既有形态零影响。
    /// 这条入口必须存在的原因: 走 [`Self::parse_mangle_type`] 的话 `V<T>` 会被
    /// 当成**返回类型**吃掉 (`std::vector<int> f()` 正是它的本职), 剩下的
    /// `::V (...)` 成了无人认领的声明符 —— `expect_ident` 撞上 `(` 报错, 整条
    /// 声明冒泡到顶层容错降级成 `CppDecl::Opaque`, sema 硬报
    /// `unsupported opaque declaration` (libcpp 12/16 TU 的统一首错, 方案 D11)。
    fn take_out_of_class_template_member_qualifier(&mut self) -> Option<Vec<String>> {
        let saved_lex = self.lex.clone();
        let saved_peek = self.peek.clone();
        let walked = self.walk_qualified_name_chain();
        if walked.is_none() {
            self.lex = saved_lex;
            self.peek = saved_peek;
        }
        walked
    }

    /// [`Self::take_out_of_class_template_member_qualifier`] 的实现体。
    fn walk_qualified_name_chain(&mut self) -> Option<Vec<String>> {
        let mut parts: Vec<String> = Vec::new();
        let mut saw_template_id = false;
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            self.bump(); // 全局作用域限定 `::`
        }
        loop {
            // 析构段 `~Cls`: [class.dtor]/1 只允许出现在链尾
            let tilde = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Tilde,
                    ..
                }))
            ) {
                self.bump();
                true
            } else {
                false
            };
            let mut seg = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => text.clone(),
                _ => return None,
            };
            self.bump();
            if tilde {
                seg.insert(0, '~');
            }
            if let Some(args) = self.take_template_args_if_followed_by_scope() {
                seg = format!("{}<{}>", seg, args);
                saw_template_id = true;
            }
            parts.push(seg);
            if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                // `::~Cls::x` 不是合法的嵌套名说明符
                if tilde {
                    return None;
                }
                self.bump();
                continue;
            }
            // 链尾: 必须紧跟声明符起始, 且整条限定名里出现过 template-id
            let declaror_follows = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen | TokKind::Assign | TokKind::Comma | TokKind::Semi,
                    ..
                }))
            );
            if declaror_follows && saw_template_id {
                return Some(parts);
            }
            return None;
        }
    }

    /// M30.2: 类外成员函数 / 构造 / 析构定义
    ///   `Ret Class::method(params) [const] [noexcept] { ... }`
    ///   `Class::Class(params) [: init, ...] { ... }`
    ///   `Class::~Class(params) { ... }`
    ///   `template <class T> Ret V<T>::method(params)` (D11: 类模板的类外定义)
    /// 调用点: parse_free_fn 已消费返回类型与限定名首段, peek 为 `::`.
    /// GCC 主体 (libcpp/rich_location 等) 大量使用类外定义, 此前不识别
    /// 导致整文件降级 strip 管道 (尾部 const / this 改写全部丢失, 产出
    /// 非法 C). 限定链现在由 `looks_like_out_of_class_def` 分类, 支持
    /// `ns::Cls::method(` 多段嵌套名.
    fn parse_out_of_class_member(
        &mut self,
        first: String,
        ret: MangleType,
        is_inline: bool,
    ) -> Result<Vec<CppDecl>, CppParseError> {
        let mut parts = vec![first];
        // 收集完整限定链 `A::B::m` (嵌套命名空间 / 外层类)
        loop {
            if !matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                break;
            }
            self.bump();
            // 析构 `Class::~Class`: 链尾段, 打成 `~Cls` 交回 from_parts 统一收尾
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Tilde,
                    ..
                }))
            ) {
                self.bump();
                let nm = self.expect_ident()?;
                parts.push(format!("~{}", nm));
                break;
            }
            let seg = self.expect_ident()?;
            // D11: 段名本身可以是 template-id (`V<T>::V` / `W<T, N>::push` /
            // `A<T>::B::f`)。旧实现在这里撞上 `<` 就断链, 于是 `parse_param_list`
            // 拿到 `<T>::V (...)` 报错, 整条声明降级成 `CppDecl::Opaque`。
            parts.push(self.attach_template_args_if_nested(seg));
        }
        self.out_of_class_member_from_parts(parts, ret, is_inline)
    }

    /// 限定链 (`parts` 最后一段是声明符名) + 返回类型 => 类外定义声明。
    ///
    /// 拆出来供两条入口共用: [`Self::parse_out_of_class_member`] (返回类型已解析,
    /// 限定链从 `::` 起) 与 D11 的
    /// [`Self::take_out_of_class_template_member_qualifier`] (整条限定名都是声明符,
    /// 此时**没有** decl-specifier —— [class.ctor]/[class.dtor] 里只有构造/析构
    /// 函数名能不带返回类型, 所以 `ret` 只是占位, 那两个分支不读它)。
    fn out_of_class_member_from_parts(
        &mut self,
        parts: Vec<String>,
        ret: MangleType,
        is_inline: bool,
    ) -> Result<Vec<CppDecl>, CppParseError> {
        let mut parts = parts;
        let name = parts.pop().unwrap_or_default();
        let class = parts.join("::");
        // 析构 `A::B::~A()`: 类名 = 已收集的**整条**嵌套名说明符 (`A::B::~A` 的类
        // 是 `A::B`, [class.qual])。旧实现只 pop 最后一段, 于是命名空间里的类的
        // 类外析构丢掉前缀 (`geo::Point::~Point` 变成 `Point`), sema 报 unknown class。
        if name.starts_with('~') {
            let _params = self.parse_param_list()?;
            let _spec = self.skip_specifiers();
            let body = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
                CppBody {
                    stmts: vec![],
                    is_decl: true,
                }
            } else {
                self.parse_body()?
            };
            return Ok(vec![CppDecl::Dtor {
                class,
                body,
                is_virtual: false,
                // C++11 [except.spec]/3: destructors are implicitly noexcept
                is_noexcept: true,
                // D-LINKAGE: 类外定义只有显式 `inline` 才是模糊链接 (注入点在
                // `inject_class_name`, 那条才是类体内隐式 inline)。
                is_inline,
            }]);
        }
        // 构造 `Class::Class(params) [: inits] {...}` - 方法名与**最内层类名**相同
        // (`geo::Point::Point(int)` 的类是 `geo::Point`, 构造名是最后一段 `Point`)。
        // 旧实现拿整条限定链比较, 多段限定的类外构造因此被当成普通成员定义;
        // `parts` 的元素本身也可能已是多段限定名 (类型位就是类名的写法), 故取最后一段。
        // 类模板的限定名还要剥掉实参表: `V<T>::V` 的最内层类是 `V`。
        let innermost_class = parts
            .last()
            .map(|p| {
                let last = p.rsplit("::").next().unwrap_or(p);
                last.split('<').next().unwrap_or(last).to_string()
            })
            .unwrap_or_default();
        if !class.is_empty() && name == innermost_class {
            let params = self.parse_param_list()?;
            let spec = self.skip_specifiers();
            let inits = self.parse_ctor_init_list()?;
            let body = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
                CppBody {
                    stmts: vec![],
                    is_decl: true,
                }
            } else {
                self.note_body_param_names(&params);
                self.parse_body()?
            };
            return Ok(vec![CppDecl::Ctor {
                class,
                params,
                inits,
                body,
                is_virtual: false,
                is_explicit: false,
                is_noexcept: spec.is_noexcept,
                is_inline,
            }]);
        }
        // 限定链末尾不是 `(` => **静态数据成员定义** `int V<T>::cnt = 0;`
        // ([class.static.data]/3: 类外定义不得重复写 `static`)。声明符解析
        // (初值 / 数组维度 / `,` 列表) 与普通全局变量同源, 但名字保留**整条限定
        // 形态**: 它属于 `V` 的实例而不是新的全局符号, 下游要消费时必须能看出来。
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            let qualified = format!("{}::{}", class, name);
            return self.finish_global_var(ret, qualified, GlobalVarQuals::default());
        }
        // 普通成员函数
        let params = self.parse_param_list()?;
        let is_const = self.skip_cv_qual();
        let is_volatile = if self.at(CppKw::Volatile) {
            self.bump();
            true
        } else {
            false
        };
        let spec = self.skip_specifiers();
        let body = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            CppBody {
                stmts: vec![],
                is_decl: true,
            }
        } else {
            self.note_body_param_names(&params);
            self.parse_body()?
        };
        Ok(vec![CppDecl::MemberFn {
            class,
            ret,
            name,
            params,
            body,
            is_virtual: false,
            is_override: spec.is_override,
            is_const,
            is_final: spec.is_final,
            is_noexcept: spec.is_noexcept,
            is_volatile,
            is_friend: false,
            // 类内 `static` 由 parse_member_decl 统一回到产物上; 这里是类外定义,
            // [class.static]/2 本来就不允许重复写存储期说明符。
            is_static: false,
            // D-LINKAGE: 类外定义的模糊链接只来自显式 `inline` 说明符
            // (`inline int S::dm() { }`), 由调用方 (parse_free_fn 的说明符循环)
            // 传入。类体内定义的隐式 inline 在 `inject_class_name` 里补。
            is_inline,
        }])
    }

    /// 解析构造函数初始化列表 `: a(1), b{2}, Base(x, y)` (类内外定义共用)。
    ///
    /// 每个条目解析成完整的实参列表 (见 `CppCtorInit`); 无列表时返回空 vec。
    fn parse_ctor_init_list(&mut self) -> Result<Vec<CppCtorInit>, CppParseError> {
        let mut inits: Vec<CppCtorInit> = vec![];
        if !self.at_tok(TokKind::Colon) {
            return Ok(inits);
        }
        self.bump();
        loop {
            let member = self.expect_qualifiable_ident()?;
            let (args, braces) = if self.at_tok(TokKind::LParen) {
                (self.parse_delimited_expr_list(TokKind::RParen)?, false)
            } else if self.at_tok(TokKind::LBrace) {
                (self.parse_delimited_expr_list(TokKind::RBrace)?, true)
            } else {
                // 非法的裸名字 (`: x`) 按默认初始化处理: 顶层容错会把整条声明
                // 降级成 Opaque, 损失远大于在这里保留语义。
                (Vec::new(), false)
            };
            inits.push(CppCtorInit {
                name: member,
                args,
                braces,
            });
            if self.at_tok(TokKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        Ok(inits)
    }

    /// 解析 `(`…`)` / `{`…`}` 内的逗号分隔表达式列表 (允许尾随逗号)。
    fn parse_delimited_expr_list(&mut self, close: TokKind) -> Result<Vec<CppExpr>, CppParseError> {
        self.bump(); // 开括号
        let mut args: Vec<CppExpr> = Vec::new();
        loop {
            if self.at_tok(close) || self.at_tok(TokKind::Eof) {
                break;
            }
            args.push(self.parse_expr()?);
            if self.at_tok(TokKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        if !self.at_tok(close) {
            return Err(CppParseError::Unexpected(
                if close == TokKind::RParen { ")" } else { "}" },
                format!("{:?}", self.peek),
                self.span(),
            ));
        }
        self.bump();
        Ok(args)
    }

    fn parse_ctor(&mut self) -> Result<CppDecl, CppParseError> {
        // M17.0: 检测 `explicit` 修饰
        let is_explicit = if self.at(CppKw::Explicit) {
            self.bump();
            true
        } else {
            false
        };
        let class = self.expect_ident()?;
        let params = self.parse_param_list()?;
        let is_virtual = self.skip_cv_qual() || false;
        // M17.0: 可能有 `noexcept` / `final` (override 对 ctor 无意义)
        let mut spec = self.skip_specifiers();
        let is_noexcept = spec.is_noexcept;
        // 解析 ctor 初始化列表 `: re(r), im(i)` (M30.2: 逻辑抽出共用)
        let inits = self.parse_ctor_init_list()?;
        // C++11 `X(const X&) = delete;` / `X() = 0;` / `X() = default;` —— 删除、
        // 纯虚与默认化的构造函数都是**无函数体**的合法声明。之前此分支缺失:
        // 尾缀只被部分消费, 剩下的 `delete` 使下面的 `;` 前瞻不成立而落入
        // `parse_body()` 失败, 整条成员声明 (连同它后面的所有成员) 被顶层容错
        // 降级成 Opaque —— 实测 `<ranges>` 头里四个 view 类的拷贝构造/拷贝
        // 赋值全部静默消失。
        if spec.is_deleted
            || spec.is_defaulted
            || spec.is_pure_virtual
            || self.take_deleted_or_pure_specifier(&mut spec)
        {
            self.consume_decl_semicolon();
            return Ok(CppDecl::Ctor {
                class,
                params,
                inits,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                is_explicit,
                is_noexcept,
                // D-LINKAGE: 无函数体的类内声明不是定义, 隐式 inline 不成立;
                // 显式 `inline` 前缀由 `parse_member_decl` 的 inline 臂统一写回。
                is_inline: false,
            });
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppDecl::Ctor {
                class,
                params,
                inits,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                is_explicit,
                is_noexcept,
                // D-LINKAGE: 无函数体的类内声明不是定义, 隐式 inline 不成立;
                // 显式 `inline` 前缀由 `parse_member_decl` 的 inline 臂统一写回。
                is_inline: false,
            });
        }
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        // 类体内写出函数体 => 隐式 inline ([class.member.functions]/1);
        // `body` 随后被移走, 判据先取。
        let vague = !body.is_decl;
        Ok(CppDecl::Ctor {
            class,
            params,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline: vague,
        })
    }

    fn parse_dtor(&mut self) -> Result<CppDecl, CppParseError> {
        let is_virtual = if self.at(CppKw::Virtual) {
            self.bump();
            true
        } else {
            false
        };
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Tilde,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("~", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let class = self.expect_ident()?;
        let _params = self.parse_param_list()?;
        let mut spec = self.skip_specifiers();
        let _is_noexcept = spec.is_noexcept; // C++11: dtors always implicitly noexcept
                                             // 同 ctor: `virtual ~A() = 0;` / `~A() = delete;` 都是无体的合法声明
                                             // (纯虚析构是抽象基类的常规写法), 不能落进 parse_body 后降级成 Opaque。
        if spec.is_deleted
            || spec.is_defaulted
            || spec.is_pure_virtual
            || self.take_deleted_or_pure_specifier(&mut spec)
        {
            self.consume_decl_semicolon();
            return Ok(CppDecl::Dtor {
                class,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                // C++11 [except.spec]/3: destructors are implicitly noexcept
                is_noexcept: true,
                // D-LINKAGE: 无函数体 => 无隐式 inline (显式前缀由 inline 臂写回)。
                is_inline: false,
            });
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppDecl::Dtor {
                class,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                // C++11 [except.spec]/3: destructors are implicitly noexcept
                is_noexcept: true,
                // D-LINKAGE: 无函数体 => 无隐式 inline (显式前缀由 inline 臂写回)。
                is_inline: false,
            });
        }
        let body = self.parse_body()?;
        let vague = !body.is_decl;
        Ok(CppDecl::Dtor {
            class,
            body,
            is_virtual,
            // C++11 [except.spec]/3: destructors are implicitly noexcept
            is_noexcept: true,
            is_inline: vague,
        })
    }

    /// M53: [temp.arg.nontype] 模板实参位置的**常量表达式**起点.
    /// 只收不能是类型说明符开头的形态 (`sizeof`/`alignof`/`(`/`!`/`~`),
    /// 以及字面量后还跟着运算符的情况 (`buffer<1024 * 2>`).
    /// ident 开头 (`N + 1` / `sizeof(T)` 里的 T) 不揽: 那仍是依赖型
    /// 实例名 / 类型形参的位置.
    fn at_const_expr_nttp_start(&self) -> bool {
        let kind = match &self.peek {
            Some(CppTok::C(Tok { kind, .. })) => *kind,
            _ => return false,
        };
        if matches!(
            kind,
            TokKind::KwSizeof
                | TokKind::KwAlignof
                | TokKind::LParen
                | TokKind::Not
                | TokKind::Tilde
        ) {
            return true;
        }
        // 数字后紧跟的**闭合**符号 (`>` / `>>`) 必须排除在"常量表达式续读"
        // 之外: `S<7> s;` 里的 `>` 属于模板实参列表收尾, 若按二元运算符
        // 续读会解析出 `7 > s`, 整条局部声明被降级成 OpaqueStmt (回归)。
        if matches!(kind, TokKind::Number) {
            return matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Star
                        | TokKind::Plus
                        | TokKind::Minus
                        | TokKind::Slash
                        | TokKind::Percent
                        | TokKind::Lt
                        | TokKind::Le
                        | TokKind::Ge
                        | TokKind::EqEq
                        | TokKind::Ne
                        | TokKind::Shl
                        | TokKind::Amp
                        | TokKind::Pipe
                        | TokKind::Caret
                        | TokKind::AndAnd
                        | TokKind::OrOr
                        | TokKind::Question,
                    ..
                }))
            );
        }
        false
    }

    /// M30.1: 解析单个模板实参 (类型或非类型字面量).
    /// 实参位置的统一入口: true/false/整数/常量表达式走 NonType, 其余走类型解析.
    /// parse_mangle_type 内部循环 / 局部变量 qualified 分支 /
    /// 基类列表 / 函数显式实参共用.
    fn parse_template_arg(&mut self, depth: u32) -> Result<MangleType, CppParseError> {
        if (self.at(CppKw::True)
            || self.at(CppKw::False)
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Number | TokKind::Minus,
                    ..
                }))
            ))
            && !self.at_const_expr_nttp_start()
        {
            return self.parse_non_type_value();
        }
        // M53: [temp.arg.nontype] 非类型实参不限于字面量, 可以是常量表达式:
        // `enable_if_t<sizeof(int) == 4, int>` / `buffer<1024 * 2>` /
        // `enable_if<is_same<T,int>::value || is_same<T,long>::value, T>`.
        // 旧实现把这些一律送进类型分支: `sizeof` / `(` / `!` 不是类型起点而报错,
        // 以标识符开头的子式则在读完嵌套名后剩下 `||` 无法收尾 —— 两种都让整条
        // 声明被顶层容错降级成 `CppDecl::Opaque`.
        if self.at_const_expr_nttp_start() || self.at_nt_expr_arg() {
            return self.parse_nt_expr_template_arg();
        }
        // D172: 函数式 cast 形实参 `S<bool(1)>` / `S<bool(T::value)>` —— 首词是
        // 基本类型关键字且紧跟 `(`。此前两个谓词都不认 (无运算符可扫、类型词
        // 非表达式起点), 落进类型分支读完 `bool` 后撞 `(` 无法收尾 → 整条降级
        // Opaque。语料 errors.ii line 7874 `__and_fn` 形 `__enable_if_t<bool(_Bn::
        // value)>...` 正击此形。送进 `parse_nt_expr_template_arg` 后由 D60 cast
        // 真源产出 `Cast`, 当场可求则折 NonType、依赖子式走既有 NtExpr 保留链。
        // 零回归: 该形态在类型分支必败 (原为红), 本臂只把失败变成功;
        // 纯类型实参 `S<bool>` 的 `bool` 后跟 `>`/`,` 而非 `(`, 不落入。
        if self.at_func_cast_nttp_start() {
            return self.parse_nt_expr_template_arg();
        }
        let ty = self.parse_mangle_type_depth(depth)?;
        // G12: 模板实参位置包展开 `tuple<Types...>` —— 与形参表同一约定:
        // 1 元素 `VariadicPack` 表示"这是一个待摊平的包".
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ellipsis,
                ..
            }))
        ) {
            self.bump();
            return Ok(MangleType::VariadicPack(vec![ty]));
        }
        Ok(ty)
    }

    /// D172: 当前实参是否以**函数式 cast** 开头 ([expr.type.conv]: 基本类型
    /// 关键字紧跟 `(`)。只认单词基本类型说明符; 多词形 (`unsigned long(x)`)
    /// 与 g++ 一致保持拒绝 (落在类型分支失败, 与改前同形)。类名/typedef 的
    /// `T(x)` 是 Ident, 由调用处的 Ident 分流处理 (构造/调用消歧), 不经本谓词。
    fn at_func_cast_nttp_start(&self) -> bool {
        let kind = match &self.peek {
            Some(CppTok::C(Tok { kind, .. })) => *kind,
            _ => return false,
        };
        matches!(
            kind,
            TokKind::KwBool
                | TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwShort
                | TokKind::KwLong
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwSigned
                | TokKind::KwUnsigned
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        )
    }

    /// [temp.arg.nontype]: 按**常量表达式**读一个模板实参。
    ///
    /// 当场能求出值 -> `NonType`; 含模板形参 (依赖子式) -> 保留结构 (`NtExpr` /
    /// `TplMember`), 单态化代入实参后再折 (见 `TemplateRegistry::fold_args`);
    /// 两者都做不到 (不是常量表达式的形态, 如取地址 / 调用) -> 保持解析期硬错。
    fn parse_nt_expr_template_arg(&mut self) -> Result<MangleType, CppParseError> {
        self.nttp_angle_stop += 1;
        let expr = self.parse_expr();
        self.nttp_angle_stop -= 1;
        let expr = expr?;
        if let Some(v) =
            crate::cpp::cpp_const_eval::eval_cpp_const(&expr, &std::collections::HashMap::new())
        {
            return Ok(MangleType::NonType(v as i64));
        }
        if let Some(nt) = Self::nt_arg_from_expr(&expr) {
            return Ok(nt);
        }
        Err(CppParseError::Unexpected(
            "constant-expression template argument",
            format!("{:?}", expr),
            self.span(),
        ))
    }

    /// [temp.arg.nontype]/[temp.dep.constexpr]: 当前这个模板实参是不是一个
    /// **表达式**而不是类型。
    ///
    /// `enable_if<is_same<T,int>::value || is_same<T,long>::value, T>` 的首实参以
    /// 标识符开头, 词法上与类型一模一样: 旧实现把它送进类型分支, 读完
    /// `is_same<T,int>::value` 后剩下 `||` 无法收尾, 整条声明被顶层容错降级成
    /// Opaque。这里向后扫一遍实参 (跟踪嵌套括号/尖括号深度), 只在**顶层**遇到
    /// 不可能是类型一部分的运算符时判定为表达式。
    ///
    /// 故意不把 `*` / `&` 当作判据: 它们既可是乘/与运算, 也可是指针/引用类型
    /// 的一部分 (`T*`), 而后者在实参位置常见得多 —— 误判会把类型换成表达式。
    fn at_nt_expr_arg(&self) -> bool {
        // 扫描**单遍且有界**: `peek_token_at(k)` 每次都要 clone 词法机重走 k 步,
        // 按下标探会退化成 O(k²); 深层嵌套实参 (`Wrap<Wrap<..>>` 900 层) 因此能
        // 把一个合法编译拖到百秒级 (性能回归测试钉住了这条)。超过预算仍无结论
        // 时按类型处理 —— 那等于退回改动前的行为, 不会把类型误当表达式。
        const NT_ARG_LOOKAHEAD: usize = 64;
        let mut lex = self.lex.clone();
        let mut depth = 0i32;
        for _ in 0..NT_ARG_LOOKAHEAD {
            let Some(tok) = lex.next_tok() else {
                return false;
            };
            // 只有运算符/括号/逗号/分号参与判定: `::` (`CppTok::ColonColon`) 与
            // 关键字 (`CppTok::Kw`) 都是名字的一部分, 接着往下看。
            let CppTok::C(Tok { kind, .. }) = tok else {
                continue;
            };
            match kind {
                // 嵌套开: 里面的运算符属于内层语境 (`S<sizeof(int) == 4>` 的 `==`
                // 在尖括号里), 不能拿来判外层实参
                TokKind::Lt | TokKind::LParen | TokKind::LBrace | TokKind::LBracket => {
                    depth += 1;
                },
                // `>>` 是两层尖括号一起收尾 (词法上是一个 Shr token); 当作移位用
                //  (`x >> 2`) 时它出现在深度 0, 直接停止扫描 —— 保守地退回
                // 类型分支 (与改动前行为一致), 不会把类型误当表达式。
                TokKind::Gt | TokKind::Shr => {
                    if depth == 0 {
                        // 尖括号收尾: 实参列表到此为止
                        return false;
                    }
                    depth -= if matches!(kind, TokKind::Shr) { 2 } else { 1 };
                    if depth < 0 {
                        return false;
                    }
                },
                TokKind::RParen | TokKind::RBrace | TokKind::RBracket => {
                    depth -= 1;
                    if depth < 0 {
                        return false;
                    }
                },
                TokKind::Comma if depth == 0 => return false,
                TokKind::Semi if depth == 0 => return false,
                TokKind::OrOr
                | TokKind::AndAnd
                | TokKind::EqEq
                | TokKind::Ne
                | TokKind::Le
                | TokKind::Ge
                | TokKind::Plus
                | TokKind::Minus
                | TokKind::Slash
                | TokKind::Percent
                | TokKind::Caret
                | TokKind::Question
                    if depth == 0 =>
                {
                    return true;
                },
                _ => {},
            }
        }
        false
    }

    /// [temp.dep.constexpr]: 把模板**实参位置**的常量表达式转成可延迟求值的结构。
    ///
    /// 当场能求出值的已由 `cpp_const_eval::eval_cpp_const` 折成 `NonType`; 这里只收
    /// 含模板形参、必须留到单态化之后再求值的子式。**不是常量表达式**的形态
    /// (取地址 / 函数调用 / 赋值 / 下标) 返 None -> 保持原有的解析期硬错。
    fn nt_arg_from_expr(e: &CppExpr) -> Option<MangleType> {
        use crate::cpp::mangle::NtOp;
        let conv = |x: &CppExpr| Self::nt_arg_from_expr(x);
        match e {
            CppExpr::IntLit(v) => Some(MangleType::NonType(*v)),
            // 模板形参名在类型层的既有表示就是 `Class(形参名)` (单态化时替换),
            // 非常量形参 (`template <int N>` 的 `N`) 也一样依赖名字→值的回查。
            CppExpr::Ident(n) => Some(MangleType::Class(n.clone())),
            CppExpr::TplStaticAccess { name, args, member } => Some(MangleType::tpl_member(
                name.clone(),
                args.clone(),
                TplSegment::new(member.clone()),
            )),
            // `Cls::value` / `ns::Cls::value`: 非模板类作用域的限定名
            CppExpr::Member(obj, member) => match &**obj {
                CppExpr::Ident(cls) => Some(MangleType::tpl_member(
                    cls.clone(),
                    vec![],
                    TplSegment::new(member.clone()),
                )),
                other => {
                    let _ = other;
                    None
                },
            },
            CppExpr::QualifiedAccess(path, name) => Some(MangleType::tpl_member(
                path.join("::"),
                vec![],
                TplSegment::new(name.clone()),
            )),
            CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Type(t)) => {
                Some(MangleType::NtExpr(NtOp::Sizeof, vec![t.clone()]))
            },
            // D209: [sizeof.pack] `sizeof...(Cs)` 在**模板实参位置** (依赖常量子式)
            // 必须保住「这是包长度, 不是类型大小」这一事实: 专用运算符 `SizeofPack`,
            // 叶子留包名, 单态化把形参代入成 `VariadicPack` 后才由 `eval_nt_expr`
            // 求出元素个数。此前本函数没有 Pack 臂 → `None` → 解析期硬错 →
            // 顶层容错把**整条 out-of-class 构造器定义**降级成 Opaque, 于是 GCC
            // `poly-int.h:446-464` 四只构造器在 AST 里根本不存在, 而报错文本只剩
            // 外层模板头 `<unsigned int N, typename C>` (= generator 25/26 的那条)。
            CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Pack(n)) => {
                Some(MangleType::NtExpr(
                    NtOp::SizeofPack,
                    vec![MangleType::Class(n.clone())],
                ))
            },
            CppExpr::UnaryOp(op, inner) => {
                let nt = match op {
                    UnaryOpKind::LNot => NtOp::LNot,
                    UnaryOpKind::Not => NtOp::Not,
                    UnaryOpKind::Neg => NtOp::Neg,
                    UnaryOpKind::Plus => return conv(inner),
                    _ => return None,
                };
                Some(MangleType::NtExpr(nt, vec![conv(inner)?]))
            },
            CppExpr::BinOp(op, l, r) => {
                let nt = match op {
                    BinOpKind::Add => NtOp::Add,
                    BinOpKind::Sub => NtOp::Sub,
                    BinOpKind::Mul => NtOp::Mul,
                    BinOpKind::Div => NtOp::Div,
                    BinOpKind::Mod => NtOp::Mod,
                    BinOpKind::Shl => NtOp::Shl,
                    BinOpKind::Shr => NtOp::Shr,
                    BinOpKind::Lt => NtOp::Lt,
                    BinOpKind::Le => NtOp::Le,
                    BinOpKind::Gt => NtOp::Gt,
                    BinOpKind::Ge => NtOp::Ge,
                    BinOpKind::EqEq => NtOp::Eq,
                    BinOpKind::Ne => NtOp::Ne,
                    BinOpKind::LAnd => NtOp::Land,
                    BinOpKind::LOr => NtOp::Lor,
                    BinOpKind::And => NtOp::BitAnd,
                    BinOpKind::Or => NtOp::BitOr,
                    BinOpKind::Xor => NtOp::BitXor,
                    // 赋值 / 下标 / 逗号等不是常量表达式
                    _ => return None,
                };
                Some(MangleType::NtExpr(nt, vec![conv(l)?, conv(r)?]))
            },
            CppExpr::Ternary { cond, then, els } => {
                Some(MangleType::NtExpr(NtOp::Cond, vec![conv(cond)?, conv(then)?, conv(els)?]))
            },
            // 整型常量表达式里的转换保持数值 (`(int)x` / `static_cast<int>(x)`),
            // 而 `NonType` 不携带宽度/符号 -> 只透传操作数。
            CppExpr::Cast(_, inner) | CppExpr::StaticCast { expr: inner, .. } => conv(inner),
            _ => None,
        }
    }

    /// D109: 当前 token 是否是 [`Self::parse_non_type_value`] 能直接消费的非类型**字面量**
    /// 起点（true / false / 可选负号后的整数）。仅此形态走既有字面量快路; 其余（标识符 /
    /// 限定名 / sizeof / 括号式…）交依赖常量表达式真源 `parse_nt_expr_template_arg`。
    fn at_non_type_literal(&self) -> bool {
        if self.at(CppKw::True) || self.at(CppKw::False) {
            return true;
        }
        match &self.peek {
            Some(CppTok::C(Tok {
                kind: TokKind::Number,
                ..
            })) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::Minus,
                ..
            })) => matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Number,
                    ..
                }))
            ),
            _ => false,
        }
    }

    /// M30.1: 解析非类型模板实参 / 非类型形参默认值.
    /// 接受 true / false / 整数字面量 (含负号), 返回 MangleType::NonType.
    fn parse_non_type_value(&mut self) -> Result<MangleType, CppParseError> {
        if self.at(CppKw::True) {
            self.bump();
            return Ok(MangleType::NonType(1));
        }
        if self.at(CppKw::False) {
            self.bump();
            return Ok(MangleType::NonType(0));
        }
        let neg = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Minus,
                ..
            }))
        );
        if neg {
            self.bump();
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Number,
            text,
            ..
        })) = &self.peek
        {
            // 数字文本 -> 值走 [`crate::cpp::const_text`] 真源。旧实现先把文本
            // `take_while(hexdigit|x|X)` 截断再按 0x/十进制两支解析, 于是 `1'000`
            // 被截成 `1` (**静默错值**), `0b101` 与 `0o17` 则被拒。
            let raw = text.clone();
            let v: i64 = crate::cpp::const_text::parse_integer_literal_text(&raw)
                .map(|v| v as i64)
                .ok_or_else(|| {
                    CppParseError::Unexpected("non-type template argument", raw, self.span())
                })?;
            self.bump();
            return Ok(MangleType::NonType(if neg { -v } else { v }));
        }
        Err(CppParseError::Unexpected(
            "non-type template argument",
            format!("{:?}", self.peek),
            self.span(),
        ))
    }

    fn parse_mangle_type(&mut self) -> Result<MangleType, CppParseError> {
        self.parse_mangle_type_depth(0)
    }

    /// 带模板嵌套深度的 parse_mangle_type.
    /// depth 随递归递增; 超过 MAX_TEMPLATE_DEPTH 时报错,
    /// 避免超深嵌套模板 (T<T<...>>) 挂起解析器 (见 template_depth.rs).
    fn parse_mangle_type_depth(&mut self, depth: u32) -> Result<MangleType, CppParseError> {
        // 提前检查深度限制，避免在深度递归后才检测
        if depth > MAX_TEMPLATE_DEPTH {
            return Err(CppParseError::TemplateDepthExceeded {
                depth,
                max: MAX_TEMPLATE_DEPTH,
                span: self.span(),
            });
        }
        // M30.2: `__restrict` 仅是优化提示, 类型上等同无限制 (glibc
        // string.h 参数列表大量使用); 作为类型前缀/`*` 后缀跳过.
        // D87: `volatile` 前缀限定**不再是可跳过的提示** —— 它进 `lead_cv`,
        // 由下一个 `*`/`&` 取走成为所指类型的 cv (Kw/Volatile 与 C 形式双 token
        // 形态都要覆盖)。
        let mut lead_cv = CvBits::NONE;
        loop {
            match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::KwRestrict,
                    ..
                })) => {
                    self.bump();
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::KwVolatile,
                    ..
                }))
                | Some(CppTok::Kw(CppKw::Volatile, _)) => {
                    lead_cv = lead_cv.union_with(CvBits::VOLATILE);
                    self.bump();
                },
                _ => break,
            }
        }
        // M17.0: `decltype(expr)` 是类型, 需要整体解析
        // 形式: decltype ( expr )
        // 注: C++ lexer 把 decltype 映射为 CppTok::Kw(CppKw::Decltype),
        // 而非 CppTok::C(TokKind::KwDecltype).
        if self.at(CppKw::Decltype) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // decltype(auto) 占位: 推出 DecltypeAuto, 后续规则同 C++14
            if self.at(CppKw::Constexpr)
                || matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwAuto,
                        ..
                    }))
                )
            {
                self.bump();
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ")",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                let mut ty = MangleType::DecltypeAuto;
                while matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                ) {
                    self.bump();
                    ty = MangleType::ptr(Box::new(ty));
                }
                return Ok(ty);
            }
            // decltype(expr): 解析表达式, 但仅取其"形状"映射为 MangleType
            let _expr = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // 简化: 我们对 decltype(expr) 的 int 字面量 / Ident / 函数调用都映射为 Int.
            // 更精确的规则要求"未求值操作数"类型推导, 在 lower 阶段结合 const_eval 完成.
            // 此处保守返回 Int, 实际值由 lower 在声明点处理.
            let mut ty = MangleType::Int;
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                self.bump();
                ty = MangleType::ptr(Box::new(ty));
            }
            return Ok(ty);
        }
        // D87: 前置 `const`/`volatile` 不再「剥掉即遗忘」—— 它们与上面那段一起汇进
        // `lead_cv`, 再交给下面的 `pending`, 由下一个 `*`/`&` 取走成为**所指类型**的 cv;
        // 没有指针/引用层时它是声明子自身的顶层 cv, 按 [dcl.fct]/5 丢弃 (与旧行为一致)。
        while self.at(CppKw::Const) || self.at(CppKw::Volatile) {
            lead_cv = lead_cv.union_with(if self.at(CppKw::Const) {
                CvBits::CONST
            } else {
                CvBits::VOLATILE
            });
            self.bump();
        }
        // M30.1: `typename` dependent-type 前缀 (`typename T::type` /
        // `typename std::enable_if<B, T>::type`) 同样是限定符, 吞掉后
        // 按普通限定名解析.
        if self.at(CppKw::Typename) {
            self.bump();
        }
        // 接受普通 ident (含 'auto') 和 C 类型关键字 (int, void, char, ...)
        let name = match self.peek.clone() {
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => text,
            Some(CppTok::C(Tok {
                kind: TokKind::KwAuto,
                ..
            })) => "auto".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwVoid,
                ..
            })) => "void".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwBool,
                ..
            })) => "bool".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwChar,
                ..
            })) => "char".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwShort,
                ..
            })) => "short".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt,
                ..
            })) => "int".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwLong,
                ..
            })) => "long".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwFloat,
                ..
            })) => "float".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwDouble,
                ..
            })) => "double".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwSigned,
                ..
            })) => "signed".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnsigned,
                ..
            })) => "unsigned".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct,
                ..
            })) => "struct".to_string(),
            // M30.2: elaborated type specifier `class X` 参数/成员
            // (Cpp lexer 把 class 标为 Kw(Class), 非 C(Tok))
            Some(CppTok::Kw(CppKw::Class, _)) => "class".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnion,
                ..
            })) => "union".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            })) => "enum".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwAtomic,
                ..
            })) => "atomic".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt128,
                ..
            })) => "__int128".to_string(),
            Some(CppTok::C(Tok {
                kind: TokKind::KwUInt128,
                ..
            })) => "__uint128_t".to_string(),
            _ => {
                return Err(CppParseError::Unexpected(
                    "type",
                    format!("{:?}", self.peek),
                    self.span(),
                ))
            },
        };
        self.bump();
        // M26: 处理限定名 `std::vector` / `::std::vector` 等
        let mut full_name = name.clone();
        while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            // M55: `::` 后必须是 ident 才属于类型名的一部分; 否则 (如类外析构
            // 定义 `Plain::~Plain()` 中的 `::~`) 不能先吃掉 `::` 再断开 —— 那会把
            // 限定符踩成一半, 调用方看到的就不再接着 `::`, 整条定义降级 Opaque.
            if !matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                break;
            }
            self.bump(); // 吞 `::`
                         // 读取下一部分标识符
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) = &self.peek
            {
                full_name = format!("{}::{}", full_name, text);
                self.bump();
            } else {
                break;
            }
        }
        // enum/struct/union 后跟类型名标识符时, 消费标识符作为类型名的一部分
        // 例如 `enum location_resolution_kind` → "enum location_resolution_kind"
        // 而非仅 "enum" (否则后续标识符被误认为参数名/变量名)
        if matches!(name.as_str(), "enum" | "struct" | "union" | "class") {
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) = &self.peek
            {
                // Step 2 (A) 地基: `class` 与 `struct`/`union`/`enum` 一视同仁，
                // 把 tag key 存进 Class 名 (与下面 enum/struct/union 同形式)，
                // 下游 sema `convert_type` 才能靠 `elaborated_tag_kind()` 区分
                // 「首次引入 tag」(B4 按需登记为不完整类) 与「未声明名字」。
                // 旧注里 “C 输出无 class 关键字” 的 legacy 路径已下线 (native 为唯一后端),
                // 不再需要为它提前剥除 tag。
                full_name = format!("{} {}", full_name, text);
                self.bump();
                // 也支持限定名: enum ns::Kind
                while matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                    self.bump();
                    if let Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) = &self.peek
                    {
                        full_name = format!("{}::{}", full_name, text);
                        self.bump();
                    } else {
                        break;
                    }
                }
            } else if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            ) {
                // M30.2: 匿名 tag 定义 `struct { ... }` 在类型位置
                // (typedef struct {...} N;) 不是可命名类型, 之前被当
                // Class("struct") 返回 Ok 导致 typedef 取名撞上 `{`.
                // 返回 Err 让调用方 (parse_typedef_decl 回退) 跳过定义体.
                return Err(CppParseError::Unexpected(
                    "type name",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
        }
        // D87: 后置 cv 后缀 (`int const*` / `S const&`) 限定的也是**已建成的那个类型**,
        // 旧这里「跳过」把它丢了。记进 `lead_cv`, 由下面的 `*`/`&` 层取走; 没有那一层时
        // 它是声明子自身的顶层 cv, 仍在末尾被丢弃 (与旧行为一致)。
        while self.at(CppKw::Const) || self.at(CppKw::Volatile) {
            lead_cv = lead_cv.union_with(if self.at(CppKw::Const) {
                CvBits::CONST
            } else {
                CvBits::VOLATILE
            });
            self.bump();
        }
        // M30: 吞组合关键字类型并按 [dcl.type.simple] 归一。
        // 仅当首个类型词是内建基类型时才组合 (避免吞类名后的类型词)。
        let is_builtin_base = matches!(
            full_name.as_str(),
            "void"
                | "bool"
                | "char"
                | "short"
                | "int"
                | "long"
                | "float"
                | "double"
                | "signed"
                | "unsigned"
                // GCC 扩展的 128 位整型。漏掉它们时 `__int128` 不会进入归一,
                // 于是退化成 `Class("__int128")` → 报 `unknown class type: __int128`
                // (glibc `sys/types.h` 的 `__uint128_t` 与 libcpp 都用得到)。
                | "__int128"
                | "__uint128_t"
                | "wchar_t"
        );
        // 收集本次声明里出现的**全部**简单类型说明符词。多词基本类型的含义由
        // 「符号性 / 长度 / 基准类型」三个维度决定, 与词序无关, 所以这里保留
        // 多重集合而不是拼写串, 交给 `canonical_simple_type` 判定。
        // `full_name` 正好是这些词的空格拼接, 组合完成后拆回集合即可。
        if is_builtin_base {
            while let Some(CppTok::C(Tok { kind, .. })) = &self.peek {
                let word = match kind {
                    TokKind::KwLong => "long",
                    TokKind::KwShort => "short",
                    TokKind::KwChar => "char",
                    TokKind::KwInt => "int",
                    TokKind::KwSigned => "signed",
                    TokKind::KwUnsigned => "unsigned",
                    // M30.2: `long double` 组合 (strtold 等) - 缺失时
                    // double 被误认为下一个 ident 名.
                    TokKind::KwDouble => "double",
                    // `unsigned __int128` 的长度词出现在符号词之后
                    TokKind::KwInt128 => "__int128",
                    TokKind::KwUInt128 => "__uint128_t",
                    _ => break,
                };
                full_name.push(' ');
                full_name.push_str(word);
                self.bump();
            }
        }
        let spec_words: Vec<&str> = if is_builtin_base {
            full_name.split(' ').collect()
        } else {
            Vec::new()
        };
        // 先按简单类型说明符集合归一; 不是合法组合 (`auto` / 类名 / `struct X`
        // 等) 再退回原有的拼写表, 保持那些形态的既有行为不变。
        let mut ty = if name == "_Complex" {
            // GCC 扩展的复数前缀: 内型递归解析 (本身可以是多词基本类型, 如
            // `_Complex long double`)。`*` / `&` / `[]` 后缀仍由本函数后面的
            // 统一逻辑处理, 所以这里只替换「类型主体」。
            let inner = self.parse_mangle_type_depth(depth + 1)?;
            MangleType::Complex(Box::new(inner))
        } else {
            match canonical_simple_type(&spec_words) {
                Some(t) => t,
                None => match full_name.as_str() {
                    "auto" => MangleType::Auto,
                    other => MangleType::Class(other.to_string()),
                },
            }
        };
        // M18: `T<U1, U2, ...>` 模板实例化语法
        // 判别: ident/类名 后紧跟 `<` 且形参合法 (递归到匹配 `>`)
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) && self.looks_like_template_args_after_lt(true)
        {
            // 嵌套深度限制: 超限直接报错 (防解析器挂起 / 栈溢出)
            if depth + 1 > MAX_TEMPLATE_DEPTH {
                return Err(CppParseError::TemplateDepthExceeded {
                    depth: depth + 1,
                    max: MAX_TEMPLATE_DEPTH,
                    span: self.span(),
                });
            }
            self.bump(); // 吞 `<`
                         // D169: 实参表平衡扫描收口到 `parse_template_args_until_gt` 单一真源
                         // (此前此处与 `parse_template_id_tail` 各持一份同形循环)。
            let (args, split_close) = self.parse_template_args_until_gt(depth + 1)?;
            // M18: `T<U1, U2, ...>` 模板实例化语法 (升级为 Template 或带成员尾巴的 TplMember)
            let tpl_name = full_name.rsplit("::").next().unwrap_or(&name).to_string();
            // D196: `>>` 拆分时本层只吃了一半, 后面那个 `::` 属于外层模板 id
            // ([temp.names]/2) —— 不能在这里当成 `Tpl<Args>::member` 吃掉。
            ty = if matches!(&self.peek, Some(CppTok::ColonColon(_))) && !split_close {
                // M30/D169: 类型语境的 `Tpl<Args>:: [template] member [<MArgs>]`
                // (模板类内 typedef/成员别名模板, 如 std::underlying_type<E>::type /
                // __conditional<C>::template type<I, E>)。lower/真源阶段展开。
                self.parse_tpl_member_tail_after_cc(tpl_name, args, depth + 1)?
            } else {
                MangleType::Template {
                    name: tpl_name,
                    args,
                }
            };
            // M53: [temp.alias] 别名模板使用点就地展开:
            // `enable_if_t<B, T>` -> `typename enable_if<B, T>::type`.
            ty = self.expand_alias_type(ty);
        }
        // D87: cv 限定现在是**类型的一部分** (挂在 `Pointer`/`Reference` 的 `to_cv` 上),
        // 不再能在这一层被吞掉 —— 「只差首参所指 const」的重载对过去既是同一个类型值
        // (于是按声明顺序选错支), 又修饰出同一个链接名 (于是链接期重复定义),
        // 两条症状同根, 必须在这里一起闭合。
        //
        // pending 模型: 源码里的 cv 记号限定「它左边已经建成的那个类型」, 而这一位只有
        // 在该类型成为下一个 `*`/`&` 的**所指**时才落到类型身份上, 所以留给下一个
        // `*`/`&` 取走:
        //   `const S *`    -> 说明符的 const 先进 pending, `*` 取走
        //                    => `Pointer{CONST, S}` (Itanium `PKS_`)
        //   `S const *`    -> 后置 const 在循环里进 pending, 同上
        //   `S * const`    -> `*` 先建 `Pointer{NONE, S}`, const 进 pending 后没人取走
        //                    => 它是声明子自身的顶层 cv, 按 [dcl.fct]/5 丢弃,
        //                    于是 `f(S * const)` 与 `f(S *)` 仍是同一个函数
        //   `S * const *`  -> `Pointer{CONST, Pointer{NONE, S}}` (`PPKS_`), 与
        //                    `const S **` = `Pointer{NONE, Pointer{CONST, S}}` (`PKPS_`) 分家
        let mut pending = lead_cv;
        loop {
            // M30.2: `*` 之间可有 cv 限定 (`char * const p` 合法 C),
            // 之前 break 导致 expect_ident 撞上 Const.
            if self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                let cv = if self.at(CppKw::Const) {
                    CvBits::CONST
                } else {
                    CvBits::VOLATILE
                };
                self.bump();
                pending = pending.union_with(cv);
                continue;
            }
            // M30.2: `*` 后的 __restrict 同 cv 位置 (`char * __restrict p`)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwRestrict,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                self.bump();
                ty = MangleType::ptr_cv(pending, Box::new(ty));
                pending = CvBits::NONE;
                continue;
            }
            break;
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Amp,
                ..
            }))
        ) {
            self.bump();
            // `const T&` = 引用到一个 const 限定的 T: pending 正是这一位的所指 cv。
            ty = MangleType::lref_cv(pending, Box::new(ty));
            pending = CvBits::NONE;
        }
        // M52 根因修复: `const T` (无 `&`) 之前被包成 `Reference(T)`, 而紧跟的
        // 注释写的却是"简化: 按值传递, const 无影响" —— 代码与注释相反.
        // 后果是整个前端把 `const int* f()` 看成"指针的引用"
        // (`Reference(Pointer(Int))`), 于是 `f()[0]` 报
        // "subscripted value is not an array or pointer", `const T*` 作返回值 /
        // 形参全线走样 (std::string::c_str 一类能编译只因从不取下标).
        // 当时「cv 在 `MangleType` 里没有表示位」的前提已由 D87 消除: cv 现在落在
        // 上面 pending -> `to_cv` 这条唯一的路上。这里仍按注释本意**原样保留** ty:
        // 循环结束时还没被 `*`/`&` 取走的 pending 是声明子自身的顶层 cv, 按
        // [dcl.fct]/5 不参与函数身份, 也不影响整/浮/指针的表示与 ABI 判定。
        let _ = pending;
        Ok(ty)
    }

    fn parse_member_fn_inline(&mut self) -> Result<CppDecl, CppParseError> {
        let mut is_virtual = false;
        if self.at(CppKw::Virtual) {
            self.bump();
            is_virtual = true;
        }
        // M17.0: 显式检测 inline / static 修饰 (类内允许)
        //
        // D-LINKAGE: `static` 这一位在这里**仍然只是语法噪声** —— 类体内 `static`
        // 成员函数的「无 this」静态性由外层 `parse_member_decl` 的 static 臂统一
        // 回到产物上 (见那里对 `MemberFn::is_static` 的写回), 与链接性无关。
        // `inline` 则不同: 它是模糊链接的**显式**来源, 必须记下。类体内定义的
        // 成员函数本来就隐式 inline ([class.member.functions]/1), 那条规则在
        // `parse_member_fn_after_ret` 的发射点与这里取并集。
        let explicit_inline = self.at(CppKw::Inline)
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwInline,
                    ..
                }))
            );
        if explicit_inline || self.at(CppKw::Static) {
            self.bump();
        }
        let ret = self.parse_mangle_type()?;
        self.parse_member_fn_after_ret(ret, is_virtual, explicit_inline)
    }

    /// 返回类型已解析时续解成员函数 `name(params) suffix body`.
    /// 与 `parse_member_fn_inline` 共用后缀/函数体逻辑, 供 `T& name(...)`
    /// 这种 `parse_mangle_type` 不识别的返回类型复用 (单一真源).
    fn parse_member_fn_after_ret(
        &mut self,
        ret: MangleType,
        is_virtual: bool,
        explicit_inline: bool,
    ) -> Result<CppDecl, CppParseError> {
        // D-LINKAGE: 本函数**只**服务类体内的成员声明 (调用点全在
        // `parse_member_decl*`), 而 [class.member.functions]/1 规定类体内写出的
        // 定义隐式就是 inline。模糊链接因此是「显式 inline ⊔ 类体内有函数体」。
        let vague_inline = |body: &CppBody| explicit_inline || !body.is_decl;
        let name = self.expect_ident()?;
        let params = self.parse_param_list()?;
        let is_const = self.skip_cv_qual();
        // M17.0: volatile 成员函数 - 在 const 之后可加 volatile
        let is_volatile = if self.at(CppKw::Volatile) {
            self.bump();
            true
        } else {
            false
        };
        let mut spec = self.skip_specifiers();
        // M18.0 / M30.6: `= 0` / `= delete` / `= default` —— 占位无体声明。
        // `skip_specifiers` 已在单一真源处消化尾缀 (旧实现只吃 `=`、把 `delete`
        // 留在流里 → 整条声明被降级成 Opaque)。
        if spec.is_deleted
            || spec.is_defaulted
            || spec.is_pure_virtual
            || self.take_deleted_or_pure_specifier(&mut spec)
        {
            self.consume_decl_semicolon();
            return Ok(CppDecl::MemberFn {
                class: String::new(),
                ret,
                name,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                is_override: spec.is_override,
                is_const,
                is_final: spec.is_final,
                is_noexcept: spec.is_noexcept,
                is_volatile,
                is_friend: false,
                is_static: false,
                // 纯声明 (无函数体): 隐式 inline 不成立, 只有显式 `inline` 才模糊链接。
                is_inline: explicit_inline,
            });
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppDecl::MemberFn {
                class: String::new(),
                ret,
                name,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_virtual,
                is_override: spec.is_override,
                is_const,
                is_final: spec.is_final,
                is_noexcept: spec.is_noexcept,
                is_volatile,
                is_friend: false,
                is_static: false,
                // 纯声明 (无函数体): 隐式 inline 不成立, 只有显式 `inline` 才模糊链接。
                is_inline: explicit_inline,
            });
        }
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        // body 会被移进下面的结构体, 链接性判据必须先取。
        let vague = vague_inline(&body);
        Ok(CppDecl::MemberFn {
            class: String::new(),
            ret,
            name,
            params,
            body,
            is_virtual,
            is_override: spec.is_override,
            is_const,
            is_final: spec.is_final,
            is_noexcept: spec.is_noexcept,
            is_volatile,
            is_friend: false,
            is_static: false,
            // 类体内写出函数体 => 隐式 inline ([class.member.functions]/1)。
            is_inline: vague,
        })
    }

    /// M17.0: 解析 `friend` 声明
    /// 形式:
    ///   friend class Foo;       -> 接受 (无 mangle)
    ///   friend int peek(S&);    -> 自由函数声明 (无 this 形参, 不 mangle)
    ///   friend int peek(S&) {}  -> 自由函数定义 (无 this 形参, 不 mangle)
    fn parse_friend_decl(&mut self) -> Result<CppDecl, CppParseError> {
        // `friend class Foo;` 或 `friend class Foo<T>;` 简化: 接受, 跳过; 不生成任何代码
        // 注: `struct` 在 C++ lexer 中走 C 关键字分支, 不是 CppKw
        if self.at(CppKw::Class)
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwStruct,
                    ..
                }))
            )
        {
            self.bump();
            // 读取类名 (如有)
            let _ = self.expect_ident();
            // 解析模板实参: friend class Foo<T>
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(true)
            {
                self.bump(); // 吞 `<`
                             // 跳过模板实参 (不存储, friend 声明不影响 lower)
                let mut depth = 1;
                while depth > 0 {
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Lt,
                            ..
                        }))
                    ) {
                        depth += 1;
                        self.bump();
                    } else if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Gt,
                            ..
                        }))
                    ) {
                        depth -= 1;
                        self.bump();
                    } else if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Shr,
                            ..
                        }))
                    ) {
                        depth -= 2;
                        self.bump();
                    } else if self.peek.is_none() {
                        break;
                    } else {
                        self.bump();
                    }
                }
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            // 接受为 free fn 形式 (无 body, 不影响 lower)
            return Ok(CppDecl::FreeFn {
                ret: MangleType::Void,
                name: String::new(),
                params: vec![],
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_noexcept: false,
                trailing_ret_type: None,
                // D-LINKAGE: `friend class X;` 不是函数, 没有链接性可言。
                is_static: false,
                is_inline: false,
            });
        }
        // `friend <type> <name>(args) [const] [{...} | ;]`
        let ret = self.parse_mangle_type()?;
        let name = self.expect_ident()?;
        let params = self.parse_param_list()?;
        let _is_const = self.skip_cv_qual();
        let _is_volatile = if self.at(CppKw::Volatile) {
            self.bump();
            true
        } else {
            false
        };
        let spec = self.skip_specifiers();
        // M30.5: trailing return type 一般不在 friend 声明中使用，初始化为 None
        let trailing_ret_type: Option<MangleType> = None;
        // 函数体 或 ;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppDecl::FreeFn {
                ret,
                name,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_noexcept: spec.is_noexcept,
                trailing_ret_type,
                is_static: false,
                // 友元**声明**没有函数体, 不享受类体内定义的隐式 inline。
                is_inline: false,
            });
        }
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        // body 会被移进结构体, 先取「类体内定义 ⇒ 隐式 inline」这一位。
        let vague = !body.is_decl;
        Ok(CppDecl::FreeFn {
            ret,
            name,
            params,
            body,
            is_noexcept: spec.is_noexcept,
            trailing_ret_type,
            is_static: false,
            // D-LINKAGE: [class.friend]/2 + [class.member.functions]/1 —— 在类体
            // **内**写出函数体的友元函数按「成员说明符里的定义」处理, 隐式 inline。
            // g++ 实测 `friend int fr(S s){...}` 发成 `W`。友元不可能是内部链接
            // (它不属于该类, 也不是命名空间作用域的 static)。
            is_inline: vague,
        })
    }

    /// D201-B: 当前是否以 **`decltype(auto)` 推导返回类型**起始 ([dcl.spec.auto]/1,
    /// [dcl.type.declauto.deduct]/3)。词法器把 `decltype` 发成 C++ 关键字形式
    /// (`CppTok::Kw(CppKw::Decltype)`), `auto` 仍是 C 形式 (`TokKind::KwAuto`),
    /// 所以这四段必须按两种 token 形态逐字对上 —— 与 [`Self::parse_mangle_type`]
    /// 里 `decltype(auto)` 占位的识别口径**完全一致**, 不另立新判据。
    ///
    /// 本谓词只回答「说明符是不是 `decltype(auto)`」, 不判断后面是不是函数;
    /// 函数/变量的分流由 [`Self::at_decltype_auto_fn_start`] 的前瞻负责,
    /// 两处共用这一个说明符判据 (单一真源)。
    fn at_decltype_auto_spec(&self) -> bool {
        if !self.at(CppKw::Decltype) {
            return false;
        }
        if !matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return false;
        }
        // `auto` 只可能是 C 形式关键字 (CppKw 没有 Auto 变体)。
        if !matches!(
            self.peek_token_at(2),
            Some(CppTok::C(Tok {
                kind: TokKind::KwAuto,
                ..
            }))
        ) {
            return false;
        }
        matches!(
            self.peek_token_at(3),
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        )
    }

    /// D201-B: `decltype(auto)` 之后是**函数声明符**还是变量声明符.
    ///
    /// 顶层分流 (`parse_decl_list_carrying_spec`) 的「函数 vs 变量」前瞻靠
    /// `is_type_kw_or_spec` 进入, 而那个 token 集合里没有 `CppKw::Decltype`,
    /// 于是 `decltype(auto) g(int& x) { return x; }` 整条既不命中 Ident 支也不
    /// 命中类型关键字支, 掉进 `parse_global_var_decl` 失败 → 顶层容错降级
    /// `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration: (auto) g`
    /// (词法器已把 `decltype` 吃进 `peek`, 故原文从 `(` 起算)。
    ///
    /// 这里**只**放行 `decltype(auto)`: `decltype(expr)` 作返回类型需要真正的
    /// 「未求值操作数」类型推导, 而 `parse_mangle_type` 目前把它一律折成 `Int`
    /// ([dcl.type.declauto] 不成立, `decltype(x)` 的 `x` 是 `double` 就会算错)。
    /// 那条路继续保留原有的硬诊断, 不把可证伪的错值引进来。
    fn at_decltype_auto_fn_start(&self) -> bool {
        if !self.at_decltype_auto_spec() {
            return false;
        }
        // 声明符前的指针/引用修饰与 cv 限定 (`decltype(auto) *f()` /
        // `decltype(auto) const *f()`) 一并跳过, 与 D171 的 `auto` 支同形。
        let mut j = 4;
        loop {
            match self.peek_token_at(j) {
                Some(CppTok::C(Tok {
                    kind: TokKind::Star | TokKind::Amp | TokKind::KwConst | TokKind::KwVolatile,
                    ..
                }))
                | Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _)) => {
                    j += 1;
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) => {
                    j += 1;
                    // 限定名 `ns::Cls::f` / 析构 `Cls::~f`: 一路走到链尾段。
                    while matches!(self.peek_token_at(j), Some(CppTok::ColonColon(_))) {
                        j += 1;
                        if matches!(
                            self.peek_token_at(j),
                            Some(CppTok::C(Tok {
                                kind: TokKind::Tilde,
                                ..
                            }))
                        ) {
                            j += 1;
                        }
                        if matches!(
                            self.peek_token_at(j),
                            Some(CppTok::C(Tok {
                                kind: TokKind::Ident,
                                ..
                            }))
                        ) {
                            j += 1;
                        }
                    }
                    return matches!(
                        self.peek_token_at(j),
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        }))
                    );
                },
                _ => return false,
            }
        }
    }

    /// 解析顶层自由函数定义/声明, 或Ident 起始类型的全局变量声明.
    /// 变量分支可能是一条 init-declarator 列表 (`int a = 0, b = 1;`), 故返回
    /// `Vec<CppDecl>`; 函数分支永远是单个声明.
    fn parse_free_fn(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        // 跳过函数说明符 (inline, static, virtual, explicit, ...)
        // M30: 记录 static (Ident 起始的顶层变量声明需要内部链接信息)
        //
        // D-LINKAGE: `static` 与 `inline` 都是**函数**的链接性说明符, 不再只是
        // 变量分支的输入。二者语义正交且都必须是真源:
        //   * `static`   => 内部链接 ([basic.link]/3), 发射 STB_LOCAL;
        //   * `inline`   => 模糊链接 ([basic.link]/6, [dcl.fct.spec]/4), 发射 STB_WEAK。
        // 过去只有 `static` 被记下, 且只交给变量分支 (`GlobalVarQuals`), 函数分支
        // 直接丢弃 => 头文件里的 `static inline` 在每个 TU 都发一份强 `T` 符号,
        // 两个 TU 相加即 `multiple definition` (实测 libcpp 13 只 .o 里 66 个符号如此)。
        let mut is_static = false;
        let mut is_inline = false;
        let mut is_volatile = false;
        // D171: [dcl.spec.auto] `auto` 作**占位返回类型**的 decl-specifier (函数
        // 声明符形态 `auto f(int) -> R;` / `auto f(int);` / 推导定义形)。此前它
        // 与 static/inline 同列被「剥离即遗忘」, 于是声明符首段 `f` 反被
        // `parse_mangle_type` 当返回类型吞掉, `expect_ident` 撞 `(` 失败 → 整条
        // 降级 `CppDecl::Opaque` (sema 硬报 `unsupported opaque declaration`,
        // 语料 errors.ii line 7866 `__or_fn` 首错)。收下后返回类型编码成
        // `MangleType::Auto` 叶子 (尾部 `*`/`&` 修饰按层套回), 真实返回类型由
        // trailing_ret_type 或 sema 推导臂补足。
        let mut saw_auto = false;
        // D201-B: [dcl.spec.auto]/1 的另一个占位返回类型拼写 `decltype(auto)`。
        // 与 `saw_auto` 同一条声明符后缀 (`*`/`&` 逐层套回) 路径, 只有叶子不同,
        // 因此下面合成 `ret` 时二者共用同一个循环, 不分叉。
        let mut saw_decltype_auto = false;
        // M54: 本函数的 constexpr 说明符 (常量求值表的登记资格)
        let mut constexpr_spec: Option<ConstexprSpec> = None;
        loop {
            // M30.2: 说明符同认 C 形式关键字 (KwStatic/KwInline/KwAuto/
            // KwRegister) 与 GNU 宏 Ident `__inline` / `__extension__`
            // (glibc bits/byteswap.h `static __inline __uint16_t ...`).
            let is_spec = matches!(
                &self.peek,
                Some(CppTok::Kw(
                    CppKw::Inline | CppKw::Static | CppKw::Virtual | CppKw::Explicit,
                    _
                ))
            ) || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwStatic
                        | TokKind::KwInline
                        | TokKind::KwRegister
                        | TokKind::KwExtern,
                    ..
                }))
            ) || match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => text == "__inline" || text == "__inline__" || text == "__extension__",
                _ => false,
            };
            if is_spec {
                let is_c_static = matches!(&self.peek, Some(CppTok::Kw(CppKw::Static, _)))
                    || matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::KwStatic,
                            ..
                        }))
                    );
                // D-LINKAGE: `inline` 的四种拼写 (`inline` 的 C++ 关键字形式与 C
                // 关键字形式, 以及 GNU 宏 `__inline` / `__inline__`) 都是同一个
                // 说明符 —— glibc `bits/byteswap.h` 的 `static __inline __uint16_t
                // __bswap_16 (...)` 正是 `__inline` 拼写, 漏认它就等于漏掉整条
                // 模糊链接判据。`__extension__` **不是** inline, 不能并入。
                let is_c_inline = matches!(&self.peek, Some(CppTok::Kw(CppKw::Inline, _)))
                    || matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::KwInline,
                            ..
                        }))
                    )
                    || match &self.peek {
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            text,
                            ..
                        })) => text == "__inline" || text == "__inline__",
                        _ => false,
                    };
                if is_c_static {
                    is_static = true;
                }
                if is_c_inline {
                    is_inline = true;
                }
                self.bump();
            } else if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwAuto,
                    ..
                }))
            ) {
                // D171: `auto` 不是语法噪声, 是占位返回类型 (见函数开头注释)。
                // 只在此**函数声明符**路径记下标记; 变量路径 (`auto x = 5;`)
                // 由 `parse_global_var_decl` → `parse_mangle_type` 自行认 Auto。
                saw_auto = true;
                self.bump();
            } else if self.at_decltype_auto_spec() {
                // D201-B: `decltype(auto)` 与裸 `auto` 同为**占位返回类型**
                // ([dcl.spec.auto]/1), 区别只在推导规则: `auto` 按转换后的类型
                // 去掉引用, `decltype(auto)` 按 decltype 规则**保留引用性**
                // ([dcl.type.auto.deduct]/3)。这条区别 sema 已经有了
                // (`DeduceRet::DecltypeAuto` / `deduced_ret_mode`), 本处只需把
                // 四段 token 吃掉并把叶子编码成 `MangleType::DecltypeAuto`,
                // 由同一个 `deduce_ret` 机器消费 —— 不写第二条推导路径。
                self.bump(); // decltype
                self.bump(); // (
                self.bump(); // auto
                self.bump(); // )
                saw_decltype_auto = true;
            } else if self.at(CppKw::Volatile) {
                is_volatile = true;
                self.bump();
            } else if self.at(CppKw::Typename) {
                // M55: 返回类型位置的 `typename` ([dependent.name]/2 消歧义关键字)
                // 不改变类型本身. 不在这里吞掉, `typename enable_if<B,T>::type f(T)`
                // 会落到变量解析路径并失败 -> 顶层容错降级成 Opaque.
                self.bump();
            } else if let Some(cs) = self.at_constexpr_spec() {
                // M54: `constexpr` / `consteval` 不是语法噪声: 它决定本函数能否
                // 登记进编译期求值表. 旧代码在 `parse_decl_list` 入口就把它们
                // 吐掉 (“剥离即遗忘”), 于是 `constexpr int square(int x)` 根本
                // 不会被视为可折叠函数.
                constexpr_spec = Some(cs);
                self.bump();
            } else {
                // D214: [dcl.dcl]/1 —— attribute-specifier-seq **是** decl-specifier-seq
                // 的一部分。`inline __attribute__((always_inline))` 写在类外构造器定义的
                // 限定名之前时 (`gcc/machmode.h` 的 `opt_mode<T>::opt_mode`, GCC 头文件里
                // 这个模式出现数百次), 旧循环不认识属性就 `break`, 于是下面的 D11 分流
                // `take_out_of_class_template_member_qualifier` 第一眼看到的是
                // `__attribute__` 而不是 template-id, 整条 out-of-class 构造器定义降级成
                // `CppDecl::Opaque`, 负载只剩外层模板头 —— generator 24/26 + gcc/c、gcc/cp
                // 全部首错就是它。A/B 实测: 同一程序删掉这个 `__attribute__` 立刻通过
                // (`/tmp/t36.cpp` 失败 vs `/tmp/t37.cpp` 通过)。
                //
                // `skip_attribute_specifier_seq` 的判据是「IDENT 紧跟 LBRACE/LPAREN」,
                // 对**任意** `ident (args)` 都成立, 所以不能在这里无条件调用 ——
                // D68 的护栏 (`d68_non_attribute_ident_call_is_not_eaten`) 守的正是
                // 「非属性 IDENT(args) 不得被前缀跳过吞掉」(实测吞掉后一条本该
                // 硬错的声明被当成 FreeFn 静默接受)。这里只认**真正的属性关键字**
                // 与 C++11 `[[...]]`, 其余一律照旧 break。
                let attr_kw = match &self.peek {
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) => text == "__attribute__" || text == "__attribute",
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    })) => matches!(
                        self.peek_token_at(1),
                        Some(CppTok::C(Tok {
                            kind: TokKind::LBracket,
                            ..
                        }))
                    ),
                    _ => false,
                };
                if attr_kw {
                    self.skip_attribute_specifier_seq();
                    continue;
                }
                break;
            }
        }
        // M54: 合并 `parse_decl_list` 已提前剥掉的说明符 (`constexpr int f()`
        // 走的是那条跳; `static constexpr int g = 1;` 的 `static` 也存于此)。
        let pend = self.take_pending_decl_spec();
        is_static |= pend.is_static;
        if constexpr_spec.is_none() {
            constexpr_spec = pend.constexpr;
        }
        // D11: 类模板的类外定义 `template <class T> V<T>::V() {}` /
        // `template <class T> V<T>::~V() {}` —— 首段是 template-id 时整条限定名
        // 都是**声明符** (没有 decl-specifier), 必须赶在返回类型解析之前分流,
        // 否则 `V<T>` 会被当成返回类型吃掉, 剩下的 `::V (...)` 无人认领。
        // 不命中时该入口自带回滚, 对既有形态无影响。
        if let Some(parts) = self.take_out_of_class_template_member_qualifier() {
            // 无 decl-specifier 时只有构造/析构名合法 ([class.ctor]/[class.dtor]),
            // 那两个分支不读 ret; 这里递一个占位类型, 不新增变体也不谎报返回类型。
            // D11 形态 (`template <class T> V<T>::V() {}`) 整条限定名都是声明符,
            // 没有 decl-specifier 位置 => 不可能显式 `inline`; 隐式 inline 只在
            // **类体内**定义才成立, 类外定义按外部链接 (g++ 实测 `S::dm` = `T`)。
            return self.out_of_class_member_from_parts(parts, MangleType::Void, false);
        }
        // D-GNU-INLINE: `extern __inline__ __attribute__((__gnu_inline__))`
        // glibc/gmp.h 大量使用此模式；`__attribute__` 出现在 type-specifier 序列
        // 结束后、返回类型开始前。D68 的 `skip_leading_attributes` 只处理
        // 声明最前的属性，此处是第二个属性位置，需要单独消费。
        // 零回归论证：此处之前是 `extern`/`__inline__` 的说明符循环，循环
        // 结束后如果当前 token 是 `__attribute__`，以前会走 break → 返回类型
        // 解析失败 → Opaque；现在先消费属性再走正常路径。非属性 token 时
        // `skip_leading_attributes` 是 no-op，对既有路径无影响。
        self.skip_leading_attributes();
        // M18.0: 解析限定名返回类型 `views::filter_view` / `std::ranges::foo`
        // 形式: [::] ident (:: ident)*  后跟 ident 名字和 (...
        // 这里的变量是**类外定义**要用的嵌套名说明符 (整条限定链), 不是首段也不是
        // 末段: 只存末段会让 `ns::Cls::~Cls()` / `ns::Cls::Cls()` 丢掉 `ns::` 前缀。
        let mut qualified_class_prefix: Option<String> = None;
        let ret = if saw_auto || saw_decltype_auto {
            // D171: [dcl.spec.auto]/1 `auto` 是占位符, 声明符紧随其后, 没有
            // 显式类型词可解析 —— 编码成 `Auto` 叶子, 声明符前的 `*`/`&`
            // 修饰 (`auto *f()` / `auto &f()`) 按书写序逐层套回 (与
            // `parse_mangle_type` 的指针/引用折叠同形, sema D69 的
            // 「Pointer..(Auto 叶子)」识别臂直接复用)。
            //
            // D201-B: `decltype(auto)` 是**同一条文法**的另一种拼写, 因此共用上面
            // 这个折叠循环, 只有叶子不同 (`DecltypeAuto`)。sema
            // `deduced_ret_mode` 读同一个 `MangleType` 叶子选出
            // `DeduceRet::{Auto, DecltypeAuto}` ([dcl.type.auto.deduct]/2 vs /3,
            // 后者按 decltype 规则保留引用性), 所以这里不引入第二份推导真源。
            let mut ty = if saw_decltype_auto {
                MangleType::DecltypeAuto
            } else {
                MangleType::Auto
            };
            loop {
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                ) {
                    self.bump();
                    ty = MangleType::ptr(Box::new(ty));
                } else if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Amp,
                        ..
                    }))
                ) {
                    self.bump();
                    ty = MangleType::lref(Box::new(ty));
                } else {
                    break;
                }
            }
            ty
        } else if self.is_qualified_type_start() {
            let parts = self.parse_qualified_type_name()?;
            let last = parts.last().cloned().unwrap_or_default();
            qualified_class_prefix = Some(parts.join("::"));
            // M53: 限定名后紧跟 `<` 时那是 template-id (`std::enable_if_t<B, T> h()`
            // / `std::optional<int> f()`). 旧实现只把限定名折成 `Class(last)`,
            // 于是名字前的 `<` 撞上 expect_ident, 整条全局声明被顶层容错
            // 降级成 `CppDecl::Opaque` (sema: "unsupported opaque declaration").
            let mut ty = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(true)
            {
                self.parse_template_id_tail(last)?
            } else {
                MangleType::Class(last)
            };
            // M55/D212: template-id 之后的 `:: member [<args>] (:: member [<args>])*`
            // 全部属于**类型** (`enable_if<B,T>::type` / `traits<C>::init_cast<Ts>::type`),
            // 不可能是声明符名字。这一段现在由唯一真源 `parse_template_id_tail` →
            // `parse_tpl_member_tail_after_cc` 的**链式循环**吃掉 (见该函数文档):
            // 旧实现还在这里另写一份「Template → TplMember」的一次性拼接, 既与真源
            // 重复, 又只能接一段 —— 第二段 `::type` 留在流里撞上声明符边界,
            // 整条声明降级成 Opaque。留空 = 什么都不做, 剩下的 `::` 只可能是
            // D196 那种「属于外层模板 id 的 `::`」或类外成员定义的声明符前缀。
            // 跳过多 token 类型后缀
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwLong
                        | TokKind::KwShort
                        | TokKind::KwChar
                        | TokKind::KwInt
                        | TokKind::KwSigned
                        | TokKind::KwUnsigned,
                    ..
                }))
            ) {
                self.bump();
            }
            // * 或 & 修饰
            loop {
                if self.at(CppKw::Const) {
                    self.bump();
                }
                let is_ref = matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Amp,
                        ..
                    }))
                );
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star | TokKind::Amp,
                        ..
                    }))
                ) {
                    self.bump();
                    // 限定名开头的声明 (`const std::type_info& ti = ...`) 里 `&` 是
                    // **引用** 而不是指针: 之前 Star/Amp 共用 `Pointer` 包装, 符号
                    // 类型变成 `type_info*`。后果: 引用变量作 `T&` 形参的实参时按
                    // 「具名左值取地址」降级 —— 传的是存放指针的那个**栈槽** (双重
                    // 间接), 实测 `ti.before(ti)` 直接 SIGSEGV。`parse_mangle_type`
                    // 的同位置已区分 Star/Amp, 此处属漏改。
                    ty = if is_ref {
                        MangleType::lref(Box::new(ty))
                    } else {
                        MangleType::ptr(Box::new(ty))
                    };
                } else {
                    break;
                }
            }
            ty
        } else {
            self.parse_mangle_type()?
        };
        // D102: **属性夹在 decl-specifier-seq 与 declarator 之间**的函数/变量声明
        // (`gcc/genmodes.cc` 等最上游的 `void __attribute__ ((__unused__))
        // foo (void);` / libcpp `void __attribute__((__noreturn__)) fatal();` /
        // `extern void __attribute__ ((__format__ (__printf__, 1, 2))) pf(...)`).
        // GNU [attr.attr-common] 允许 attribute-specifier-seq 出现在声明符前缀位置;
        // 此前本跳只在**声明最前** (D68 `skip_leading_attributes`) 和**参数表之后**
        // (M30.2 `skip_gnu_suffixes`) 吞属性, 中间位无人认领 → `expect_ident`/`::`
        // 撞上 `__attribute__` → 整条声明降级 `OpaqueStmt` → sema 硬报
        // `unsupported opaque declaration`. 这里在返回类型与声明符边界消费属性.
        // 复用 D68 的**严格**门控 (只吃 `[[` 或 `__attribute__(`), 绝不吃任意
        // `IDENT(args)` 宏. 零回归: 既有成功路径此位置必是 `::`/Ident (非属性),
        // 该调用是 no-op; 属性在 native 后端一致丢弃, 不参与 codegen, 无静默错值.
        self.skip_leading_attributes();
        // M55: 限定类型链在**声明符边界**停住 (见 `parse_qualified_type_name`),
        // 此处剩下的就是 `:: name` —— 类外定义 (`B::B(int)` / `B::~B()`),
        // 交回 `parse_out_of_class_member` 统一绑定. 旧实现把整条链贪心吞成
        // 类型, 于是所有**类外构造/析构定义**在 expect_ident 处失败并降级成
        // Opaque (此前无任何夹具覆盖该写法).
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            // 类名首段: 限定类型链停住的那一段 (`B::B(` / `ns::Cls::~Cls(`);
            // 若走的是 `parse_mangle_type` (如 `Plain::~Plain(` —— `is_qualified_type_start`
            // 因 `::~` 不成立), 则刚解析出的「返回类型」就是类名本身——这里必须传
            // **整条**限定名: 只传最后一段会让 `ns::Cls::~Cls()` / `ns::Cls::Cls()`
            // 丢失命名空间前缀 (实测 sema 报 unknown class 'Point')。
            let first = match qualified_class_prefix {
                Some(f) => f,
                None => match &ret {
                    MangleType::Class(n) => n.clone(),
                    _ => String::new(),
                },
            };
            return self.parse_out_of_class_member(first, ret, is_inline);
        }
        let name = self.expect_ident()?;
        // M30.2: 名字后是 `::` → 类外成员定义 `Ret Class::method(...)` /
        // `Class::Class(...)` / `Class::~Class(...)`.
        // D11: 类名段可以是 template-id (`Ret V<T>::method(...)` /
        // `int V<T>::cnt = 0;`) —— 只有闭合 `>` 后紧跟 `::` 时才并入, 因此
        // `V<T> v;` / `V<T>* f()` 这类「template-id 是返回类型」的形态不受影响。
        let name = self.attach_template_args_if_nested(name);
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            return self.parse_out_of_class_member(name, ret, is_inline);
        }
        // M30: 名字后不是 `(` → 全局变量声明 (`Tpl<Args>::member g = 5;`
        // / `MyType g;`). 变量与函数共用 Ident 起始的声明入口, 变量
        // 尾部 (init / `;`) 由 finish_global_var 完成.
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return self.finish_global_var(
                ret,
                name,
                GlobalVarQuals {
                    is_static,
                    is_volatile,
                    is_const: pend.is_const,
                    constexpr: constexpr_spec,
                },
            );
        }
        let params = self.parse_param_list()?;
        // D111: 声明符形参表的默认位必须在解析 body 之前捕获 (body 里可能嵌套
        // `parse_param_list` 会覆写 `param_default_exprs`), 供 `parse_template_decl` 读入。
        self.decl_fn_param_defaults = std::mem::take(&mut self.param_default_exprs);
        // M30.5: trailing return type `auto f() -> Ret`
        let mut trailing_ret_type: Option<MangleType> = None;
        if matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Arrow,
                ..
            }))
        ) {
            self.bump(); // consume `->`
            let ret_ty = self.parse_mangle_type()?;
            trailing_ret_type = Some(ret_ty);
        }
        self.skip_cv_qual();
        // M30.2: GNU 尾缀 `__attribute__ ((__nothrow__ ...))` /
        // `__asm__ ("" "__isoc23_scanf")` (glibc 头大量使用).
        self.skip_gnu_suffixes();
        // M26.1: 自由函数 noexcept 修饰 (noexcept / noexcept(expr))
        let spec = self.skip_specifiers();
        // D-LINKAGE: [dcl.fct.spec]/4 + [dcl.constexpr]/1 —— `constexpr` /
        // `consteval` 函数**隐式 inline** (g++ 实测 `-std=gnu++14` 与 `-std=gnu++17`
        // 都把命名空间作用域的 `constexpr int cx(int)` 发成 `W`)。因此这一位
        // 也是模糊链接的来源, 不必用户再写 `inline`。
        if constexpr_spec.is_some() {
            is_inline = true;
        }
        // M18.0: 函数声明 (无 body) `int foo(...);` 接受为声明, 不强制 body
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(vec![CppDecl::FreeFn {
                ret,
                name,
                params,
                body: CppBody {
                    stmts: vec![],
                    is_decl: true,
                },
                is_noexcept: spec.is_noexcept,
                trailing_ret_type,
                is_static,
                is_inline,
            }]);
        }
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        // M54: constexpr 自由函数登记到编译期求值表 (转换失败即不登记).
        // `auto f() -> int` 的真实返回类型在 trailing 部分.
        self.register_constexpr_fn(
            constexpr_spec,
            trailing_ret_type.as_ref().unwrap_or(&ret),
            &name,
            &params,
            &body,
        );
        Ok(vec![CppDecl::FreeFn {
            ret,
            name,
            params,
            body,
            is_noexcept: spec.is_noexcept,
            trailing_ret_type,
            is_static,
            is_inline,
        }])
    }

    /// M30: 解析顶层全局变量声明 `<decl-specifier> init-declarator-list ;`
    /// 由 parse_free_fn (Ident 起始类型) 与 parse_decl_list (类型关键字起始)
    /// 共用. 按 init-declarator 列表展开成 N 个 `CppDecl::GlobalVar`.
    fn parse_global_var_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let mut quals = GlobalVarQuals::default();
        loop {
            if self.at(CppKw::Static) {
                quals.is_static = true;
                self.bump();
            } else if self.at(CppKw::Const) {
                quals.is_const = true;
                self.bump();
            } else if self.at(CppKw::Volatile) {
                quals.is_volatile = true;
                self.bump();
            } else if self.at(CppKw::Inline)
                || matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::KwInline,
                        ..
                    }))
                )
            {
                // D164: [dcl.inline]/`inline` 变量 (C++17 inline variable, 如
                // libstdc++ `c++config.h` 的
                // `inline constexpr size_t hardware_destructive_interference_size = 64;`,
                // 随 libcpp `errors.ii` line 1403 展开)。此前本循环只认
                // `static`/`const`/`volatile`/`constexpr`, 独漏 `inline`, 于是前导
                // `inline` 落到 `parse_mangle_type` 报失败 → 顶层容错降级
                // `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration`。
                // 与自由函数路径 [`Self::parse_free_fn`] 的说明符循环同法把 `inline`
                // 当声明符前缀说明符消费掉; `inline` 变量的链接性合并 (跨 TU 单一定义)
                // 不在 dcc 建模范围 (与 `inline` 函数不改变发射、属性/异常规格不进
                // codegen 的既有取舍一致), 故只消费不回录、按普通 `GlobalVar` 定义发射。
                self.bump();
            } else if let Some(cs) = self.at_constexpr_spec() {
                // M54: 本循环原本只认 static/const/volatile, `constexpr` 靠
                // `parse_decl_list` 吐掉后语义就丢了 —— 此处同态收下,
                // 使 `constexpr int N = 5;` 能与 `const int N = 5;` 同样
                // 进入整型常量池 (数组维度 / static_assert 都依赖它)。
                quals.constexpr = Some(cs);
                self.bump();
            } else {
                break;
            }
        }
        // M54: 合并 `parse_decl_list` 已提前剥掉的说明符
        let pend = self.take_pending_decl_spec();
        quals.is_static |= pend.is_static;
        quals.is_const |= pend.is_const;
        if quals.constexpr.is_none() {
            quals.constexpr = pend.constexpr;
        }
        // D32: 内联聚合定义 + 声明符 (`static struct {..} name[N] = {..};`,
        // libcpp directives.cc:1090 `embed_params`)。`parse_mangle_type` 只吃
        // elaborated `struct Tag`、无法消费 `{...}` 体内联定义, 于是整条降级
        // `unsupported opaque declaration`。这里在说明符之后、类型解析之前拦截:
        // 先用 `parse_aggr_decl_impl` (consume_inst=false, 留住后面的声明符) 解析并
        // 登记内联定义 (匿名/具名皆可), 取得类名, 再把后续声明符列表
        // (`name[N] = {..}`) 交给既有 `finish_global_var` —— 具名类类型的数组 +
        // brace 聚合并初值早已被静态初值路径支持, 唯缺「内联定义登记为类型」这一步。
        if self.at_inline_aggr_def() {
            let is_u = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwUnion,
                    ..
                }))
            ) || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) if text == "union"
            );
            let (def, _tag, _inst) = self.parse_aggr_decl_impl(is_u, false, None)?;
            let cls_name = match &def {
                CppDecl::Class(c) => c.name.clone(),
                // 理论不可达 (`_impl` 纯定义恒返 Class); 保守发类定义本身。
                _ => return Ok(vec![def]),
            };
            // 定义后紧跟声明符名字 → 作全局变量声明; 否则 (已消费 `;` 的纯定义)
            // 只发类定义。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                let name = self.expect_ident()?;
                // 先发内联类定义 (它必须先于引用它的变量被 sema 登记, 否则
                // `Class("__anon_aggr_N")` 报 unknown class type), 再接声明符列表。
                let mut out = vec![def];
                out.extend(self.finish_global_var(MangleType::Class(cls_name), name, quals)?);
                return Ok(out);
            }
            return Ok(vec![def]);
        }
        let mut ty = self.parse_mangle_type()?;
        // `&` 后缀兜底 (`*` 已由 parse_mangle_type 处理)
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Amp,
                ..
            }))
        ) {
            self.bump();
            ty = MangleType::lref(Box::new(ty));
        }
        let name = self.expect_ident()?;
        // M54: 全局变量名后的 `[...]` 不再“跳过”, 而是把维度套进类型
        // (`int g[10]` => `Array(Int, 10)`), 否则目标文件里只有元素大小的存储。
        self.finish_global_var(ty, name, quals)
    }

    /// 解析**全局/文件作用域的函数指针变量声明** `ret (*name)(params)` (可带
    /// `extern`/`static`/`const`/`volatile` 前缀与外层 `**` 指针层)。产出
    /// `CppDecl::GlobalVar`，类型形状 `Pointer(Function{ret,params})`，与
    /// [`parse_param_list`] 里形参函数指针尾巴同一实现; sema `convert_type` /
    /// `require_complete_type` 已支持该形状, 无需改动。
    ///
    /// 调用前 peek 必须停在声明起点 (首个限定符/返回类型)。这是修 libcpp
    /// 「全局函数指针声明被顶层容错静默降级成 Opaque → `unsupported opaque
    /// declaration: void (*obstack_alloc_failed_handler) (`」缺陷的入口: 之前
    /// 顶层分发只认「返回类型后接 Ident 再接 `(`」为函数、「接 Ident 再接 `;`」
    /// 为变量, 对「接 `(` 再接 `*`」的函数指针 declarator 两者都不落, 于是
    /// 落到 [`parse_global_var_decl`] 的 `expect_ident` 撞 `(` 失败 → Opaque。
    fn parse_global_fnptr_decl(&mut self) -> Result<Vec<CppDecl>, CppParseError> {
        let mut quals = GlobalVarQuals::default();
        loop {
            if self.at(CppKw::Static) {
                quals.is_static = true;
                self.bump();
            } else if self.at(CppKw::Const) {
                quals.is_const = true;
                self.bump();
            } else if self.at(CppKw::Volatile) {
                quals.is_volatile = true;
                self.bump();
            } else if let Some(cs) = self.at_constexpr_spec() {
                quals.constexpr = Some(cs);
                self.bump();
            } else {
                break;
            }
        }
        let pend = self.take_pending_decl_spec();
        quals.is_static |= pend.is_static;
        quals.is_const |= pend.is_const;
        if quals.constexpr.is_none() {
            quals.constexpr = pend.constexpr;
        }
        // 返回类型 (可能含 `*`/`const` 等已折进类型); 解析后 peek 应停在 `(`。
        let ret = self.parse_mangle_type()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump(); // (
                     // declarator 外层指针层: `(*h)` 一层, `(**pp)` 两层。
        let mut ptr_layers = 0usize;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        ) {
            self.bump();
            ptr_layers += 1;
        }
        let name = self.expect_ident()?;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            self.bump(); // )
        }
        // 被指向函数的参数表 (复用 parse_param_list, 它自己消费左右括号)。
        let mut fn_params: Vec<MangleType> = Vec::new();
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            fn_params = self
                .parse_param_list()?
                .into_iter()
                .map(|(_, t)| t)
                .collect();
        }
        // 组装 `Pointer(Function)`; declarator 至少一层指针, 外层 `**` 再叠加。
        let mut ty = MangleType::ptr(Box::new(MangleType::Function {
            ret: Box::new(ret),
            params: fn_params,
        }));
        for _ in 1..ptr_layers.max(1) {
            ty = MangleType::ptr(Box::new(ty));
        }
        // 可选简单初值 `= &fn` 与结尾 `;` (逗号 declarator 列表为后续项, libcpp
        // 首错形态均为单 declarator)。
        let init = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            self.bump();
            Some(self.parse_expr()?)
        } else {
            None
        };
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(vec![CppDecl::GlobalVar {
            ty,
            name,
            init,
            is_static: quals.is_static,
            is_volatile: quals.is_volatile,
            is_const: quals.is_const,
        }])
    }

    /// M30: 完成全局变量声明尾部: 名后的 `[...]` / `= init` 与逗号之后的
    /// 其余 declarator, 整条声明按 init-declarator 列表展开成 N 个
    /// `CppDecl::GlobalVar` (顶层声明容器本来就是 `Vec<CppDecl>`).
    ///
    /// 指针/引用层级属于 declarator 而不是 decl-specifier ([dcl.name]):
    /// `int *a, b;` 里 `b` 的类型是 `int`。因此先把第一个 declarator 名前的
    /// `*`/`&` (已被类型解析器折进 `ty`) 剥回来, 与逗号之后的 declarator 同等
    /// 对待, 每个声明符自己的层级叠加到共享基础类型上。
    fn finish_global_var(
        &mut self,
        ty: MangleType,
        name: String,
        quals: GlobalVarQuals,
    ) -> Result<Vec<CppDecl>, CppParseError> {
        let (base_ty, first_layers) = Self::split_declarator_layers(ty);
        let spec = DeclSpec {
            ty: base_ty,
            is_static: quals.is_static,
            is_volatile: quals.is_volatile,
            is_const: quals.is_const,
        };
        let mut declarators: Vec<InitDeclarator> = Vec::new();
        // 调用方已经吃掉了第一个 declarator 的名前层级与名字
        let mut head = Some((first_layers, name));
        loop {
            let (layers, name) = match head.take() {
                Some(h) => h,
                None => {
                    let layers = self.parse_declarator_ptr_layers()?;
                    (layers, self.expect_ident()?)
                },
            };
            let mut declarator = InitDeclarator {
                layers,
                array_dims: Vec::new(),
                fn_params: None,
                name,
                init: None,
                bit_width: None,
            };
            // M54: 维度必须套进类型 (与局部路径 `parse_init_declarator` 共用
            // 同一个后缀解析器): 旧实现调 `skip_array_suffix()` 把 `[10]`
            // 整个吞掉, 于是 `int g[10];` 在目标文件里只有 4 字节存储,
            // 并且 `g[3] = 7;` 因类型不是数组而在 sema 报“不可下标”。
            // 非严格模式: 碰上折不成的维度 (依赖运行时的变量长度数组等)
            // 保持旧的降级行为 (不套数组层), 不拿错维度骗下游。
            let suffix = self.parse_array_declarator_suffix(false)?;
            if !suffix.unmodeled {
                declarator.array_dims = suffix.dims;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump();
                declarator.init = Some(self.parse_expr()?);
            }
            // M54: 最外层边界省略 (`char s[] = "abc";`) 由初始化式长度推出
            // [dcl.init]: 字符串推 N+1 (含 `\0`), 列表推元素个数。
            if suffix.deduce_outer && !suffix.unmodeled {
                if let Some(init) = &declarator.init {
                    if let Some(n) = Self::deduce_array_bound_from_init(init) {
                        // 维度存**源顺序**, 省略的是最外层那个 => 插到索引 0
                        declarator.array_dims.insert(0, ArrayDim::Const(n));
                    } else {
                        // 有初值但数不出元素个数: 数组层必须**保留**,
                        // 边界当作未知 (0 = 不完整数组类型)。
                        declarator.array_dims.insert(0, ArrayDim::Const(0));
                    }
                } else {
                    // `extern char ea[];` —— 不完整数组声明, 由后续定义补齐。
                    // 早期实现直接去掉整个数组层, 于是名字在 sema 眼里是个
                    // 标量 `char`, `ea[1]` 报"subscripted value is not an array
                    // or pointer"。这里按 [basic.types] 保留数组层, 边界记 0。
                    declarator.array_dims.insert(0, ArrayDim::Const(0));
                }
            }
            declarators.push(declarator);
            // `,` 之后还有下一个 init-declarator (`int a = 0, *b, c;`)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            break;
        }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            // 名字后的 `(` 是函数 (由 parse_free_fn 上游分流), 这里只可能剩下
            // 不能建模的声明符形态: 保持旧降级行为 (报 Unsupported)
            return Err(CppParseError::Unsupported("global variable declarator", self.span()));
        }
        self.bump();
        // M54: 常量性对象登记整型常量池. 旧代码只认 `CppExpr::IntLit`,
        // 所以 `constexpr int sq12 = square(12);` 永远进不了池,
        // 依赖它的 `char buf[sq12];` 维度也就折不出来。
        // 现在走 [`Self::fold_int_const_expr`] (含 constexpr 函数调用),
        // 并把初值**改写**成折叠后的字面量 —— 静态初始化必须落在
        // 编译期可表示的值上 (C 后端不接受静态初始化里的函数调用)。
        let is_const_obj = quals.is_const
            || quals
                .constexpr
                .map(|c| c.implies_const_object())
                .unwrap_or(false);
        let mut out: Vec<CppDecl> = Vec::with_capacity(declarators.len());
        for d in declarators {
            let full_ty = d.full_ty(&spec);
            // M54: 登记声明类型, 供**后续**常量上下文里的 `sizeof(名字)` 折叠
            // (`static_assert(sizeof(g) == 40)` / `char b[sizeof(g)];`)。
            self.record_global_obj_ty(&d.name, &full_ty);
            let mut init = d.init;
            // 只有**整数标量**对象才参与整型常量折叠: 浮点/指针/类的初值
            // 形态不是 `IntLit` 能表达的, 强转会给错值.
            if Self::is_constexpr_int_scalar(&full_ty) {
                if let Some(e) = init.as_ref() {
                    if let Some(v) = self.fold_int_const_expr(e) {
                        // `CppExpr::IntLit` 存 i64: 超范围就不改写, 绝不默默截断.
                        if let Ok(iv) = i64::try_from(v) {
                            if is_const_obj {
                                self.record_int_const(&d.name, v);
                            }
                            init = Some(CppExpr::IntLit(iv));
                        }
                    }
                }
            }
            // M54: 上面只处理「整个初值是一个整数标量常量」; 数组/聚合初值里的
            // constexpr 调用与常量算术 (`int a[4] = {square(2), -1, 2, 3};`) 同样
            // 必须折成字面量, 否则后端判为不可静态表示.
            if let Some(e) = init.take() {
                init = Some(self.fold_static_init_constants(&e));
            }
            out.push(CppDecl::GlobalVar {
                ty: full_ty,
                name: d.name.clone(),
                init,
                is_static: spec.is_static,
                is_volatile: spec.is_volatile,
                is_const: spec.is_const,
            });
        }
        Ok(out)
    }

    /// M18.0: 探测当前位置是否是带限定返回类型的自由函数声明
    /// 形式: [inline|static]* [::] ident (:: ident)* ident '('
    ///   例如: `views::filter_view f()` / `inline std::foo bar()`
    ///   不要求 `*`/`&` 修饰 (那是 ident 后的事)
    fn is_qualified_return_fn(&self) -> bool {
        let mut i = 0;
        // 跳过说明符
        while matches!(
            self.peek_token_at(i),
            Some(CppTok::Kw(CppKw::Inline | CppKw::Static | CppKw::Virtual | CppKw::Explicit, _))
        ) {
            i += 1;
        }
        // 必须有 ident (返回类型第一段)
        let start = i;
        if matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
            i += 1;
        } else if !matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) {
            return false;
        }
        i += 1;
        // 必须有 :: ident 至少一段
        if !matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
            return false;
        }
        i += 1;
        if !matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) {
            return false;
        }
        i += 1;
        // 继续跳过更多 `:: ident`
        while matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
            i += 1;
            if !matches!(
                self.peek_token_at(i),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                return false;
            }
            i += 1;
        }
        // 跳过 * 和 &
        while matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Star | TokKind::Amp,
                ..
            }))
        ) {
            i += 1;
        }
        // 现在 i 必须指向 ident (函数名) + (下一 token)
        if !matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) {
            return false;
        }
        if !matches!(
            self.peek_token_at(i + 1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return false;
        }
        let _ = start;
        true
    }

    /// D44: 当前位置是否是 GCC 语句表达式 `({ statements })`
    /// ([gcc extcpp Statement Expressions]) 的**窄门控**。
    ///
    /// `(` 后紧跟 `{` 本身并不足以判定: C++ 里 `f({})` / `v({1, 2})` 是「以
    /// 花括号初始化列表作实参」, 同样是 `(` `{`。区分依据是 `{` 之后的第一个
    /// token: **只有声明符 / 语句关键字 (或已知类型名) 能开头**才是语句序列 ——
    /// 初始化列表的元素只能是表达式, 不可能以 `struct` / `int` / `if` 这类
    /// token 起始。落在门控外的一律走改动前的路径 (今天它们仍降级 `OpaqueStmt`),
    /// 因此本判据只会新增能力, 不会改写既有形态。
    ///
    /// 代价 (窄门控的必然结果): 以**裸表达式语句**开头的块
    /// (`f({ n = 1; n; })` —— `{` 后是裸标识符) 与初始化列表无法区分, 不进本
    /// 分支。GCC 靠完全回溯消除该歧义, 本解析器是预测式的; libcpp 的全部使用点
    /// (obstack / `hw.h` 宏展开) 都以 `struct` 声明开头, 不落入该限制。
    fn at_gnu_stmt_expr(&mut self) -> bool {
        if !matches!(
            self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) || !matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return false;
        }
        match self.peek_token_at(2) {
            Some(CppTok::C(Tok {
                kind: stmt_start_kw,
                text,
                ..
            })) => match stmt_start_kw {
                // 基本类型 / 说明符 / 聚合关键字 / 控制流语句关键字。
                // 刻意**不**收 `sizeof` / `new` / `throw` / `decltype` / 各 cast / `true` 等
                // 只能作表达式起始的关键字: 它们也可能出现在初始化列表首元素里。
                TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwShort
                | TokKind::KwLong
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwSigned
                | TokKind::KwUnsigned
                | TokKind::KwVoid
                | TokKind::KwBool
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwTypedef
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwRegister
                | TokKind::KwInline
                | TokKind::KwRestrict
                | TokKind::KwAuto
                | TokKind::KwAtomic
                | TokKind::KwIf
                | TokKind::KwElse
                | TokKind::KwWhile
                | TokKind::KwDo
                | TokKind::KwFor
                | TokKind::KwSwitch
                | TokKind::KwCase
                | TokKind::KwDefault
                | TokKind::KwBreak
                | TokKind::KwContinue
                | TokKind::KwReturn
                | TokKind::KwGoto => true,
                // `struct obstack *__o = ...` 之外的写法也可能是「已知类型名开头」
                // 的声明 (`({ cpp_reader *r = ...; })`); 裸标识符则不能认 —— 那与
                // `f({foo()})` 无法区分。
                TokKind::Ident => self.is_known_type_name(&text),
                _ => false,
            },
            // C++ 关键字 (`class` / `namespace` / `using` / `constexpr` / `try` ...) 同样可起头
            Some(CppTok::Kw(kw, _)) => matches!(
                kw,
                CppKw::Class
                    | CppKw::Namespace
                    | CppKw::Using
                    | CppKw::Constexpr
                    | CppKw::Consteval
                    | CppKw::Constinit
                    | CppKw::Mutable
                    | CppKw::Friend
                    | CppKw::Typename
                    | CppKw::Try
                    | CppKw::Catch
                    | CppKw::Template
            ),
            _ => false,
        }
    }

    /// D44: 解析 GCC 语句表达式 `({ statements })`，在**解析点**把它消解掉。
    ///
    /// 策略 —— 不引入新的 AST 变体、不碰 sema/lower/codegen：块体交给
    /// [`Self::parse_body`] 正常解析, 其中的语句压进 [`Self::stmt_prelude`],
    /// 由**外层** `parse_body` 排到使用这条语句的位置之前; 块尾的表达式语句
    /// 作为整个构造的值原样返回给使用点。于是下游只看到普通语句 + 普通表达式
    /// (与 D38 的 `if (T n = init)` 解析点 desugar 同一思路)。
    ///
    /// 嵌套 `({...})` 自然复合：内层在解析时把自己的语句压到**当时正在收集的那层**
    /// `parse_body` 的边界上, 于是内层语句落在外层块内、外层块再整体被提升。
    ///
    /// 已知局限（libcpp 当前全部使用点都不落入，故先不处理）:
    /// * 块语句被提到**整条外层语句**之前，因此写在循环/switch 条件里的语句
    ///   表达式会少掉每轮重复执行；
    /// * 块尾不是表达式语句 (值为 void) 时按 `IntLit(0)` 交回，使用点必须是丢弃
    ///   值的表达式语句。
    fn parse_stmt_expr(&mut self) -> Result<CppExpr, CppParseError> {
        self.bump(); // '('
                     // 块内局部名唯一化: 压一层改名作用域, 块解析结束后整层作废。
        self.block_local_scopes.push(Vec::new());
        let body = self.parse_body();
        self.block_local_scopes.pop();
        let mut body = body?;
        // `parse_body` 已吞掉闭合 `}`，这里只收尾上的 `)`
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(")", format!("{:?}", self.peek), self.span()));
        }
        self.bump(); // ')'
                     // 块尾表达式语句是值：从待拼接的语句里摘出，原样交给使用点 (只求值一次)。
        let value = match body.stmts.last() {
            Some(CppStmt::Expr(_)) => match body.stmts.pop() {
                Some(CppStmt::Expr(e)) => e,
                _ => unreachable!("刚刚确认末条是 Expr 语句"),
            },
            _ => CppExpr::IntLit(0),
        };
        self.stmt_prelude.append(&mut body.stmts);
        Ok(value)
    }

    /// D44: 在语句表达式块内声明一个局部时，分配唯一名并登记改名映射。
    /// 块外 ([`Self::block_local_scopes`] 空) 原样返回名字，行为逐字不变。
    ///
    /// 唯一名**刻意不以 `_` 开头**: obstack 的块局部统统写作 `__o` / `__len` /
    /// `__value`, 而 SSA 重建 ([`crate::ssa`] 的「合成临时值」判定) 把任何以 `_`
    /// 开头的 base 当作可内联的编译器临时量 —— 单次使用的赋值会被直接从定义点
    /// 抽走、在使用处重算, 于是「分支里赋值、合并点读取」的块局部会拿到根本没
    /// 执行的那条表达式的值 (静默错值, 见 D46)。改名后缀 `o_dccse1` 不落入该
    /// 判定, 语句表达式的正确性因此不依赖 D46 何时修复。
    fn bind_block_local(&mut self, name: &str) -> String {
        let Some(scope) = self.block_local_scopes.last_mut() else {
            return name.to_string();
        };
        self.block_local_serial += 1;
        // `__o` -> `o_dccse1`; 整名就是下划线时 (`_`) 退化成一个可读的词干。
        let stem = {
            let s = name.trim_start_matches('_');
            if s.is_empty() {
                "u"
            } else {
                s
            }
        };
        let fresh = format!("{}_dccse{}", stem, self.block_local_serial);
        scope.push((name.to_string(), fresh.clone()));
        fresh
    }

    /// D44: 表达式里的裸标识符按最内层块作用域的映射改名
    /// (同块内后声明遮蔽先声明，故从栈顶、层内从后往前找)。
    fn apply_block_rename(&self, name: &str) -> String {
        for scope in self.block_local_scopes.iter().rev() {
            for (from, to) in scope.iter().rev() {
                if from == name {
                    return to.clone();
                }
            }
        }
        name.to_string()
    }

    /// D44: 对一条局部声明语句里的名字做块内唯一化 ([`Self::bind_block_local`])。
    /// 只在语句表达式块内生效; 声明名在初值之后才登记, 与 C++ 的作域规则一致
    /// (`int x = x;` 里的右端 `x` 仍指外层)。
    fn bind_block_locals_in_stmt(&mut self, stmt: &mut CppStmt) {
        if self.block_local_scopes.is_empty() {
            return;
        }
        match stmt {
            CppStmt::LocalVar { name, .. } | CppStmt::StaticLocal { name, .. } => {
                let old = name.clone();
                *name = self.bind_block_local(&old);
            },
            CppStmt::LocalVarList { declarators, .. } => {
                for d in declarators.iter_mut() {
                    let old = d.name.clone();
                    d.name = self.bind_block_local(&old);
                }
            },
            _ => {},
        }
    }

    fn parse_body(&mut self) -> Result<CppBody, CppParseError> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // M54: 函数体内的声明会**遮蔽**全局对象, 而本阶段没有作用域链,
        // 故进入体后关掉 `sizeof(表达式)` 的全局查表 (见 `fold_sizeof`)。
        self.fn_body_depth += 1;
        // D97: 每个体一层值名遮蔽: 用函数定义站点留下的形参名播种 (take 即清空,
        // 非函数入口的块/try/语句表达式体拿到的是空层), 局部声明逐条追加。
        {
            let seeded: std::collections::HashSet<String> =
                self.pending_body_value_names.drain(..).collect();
            self.value_name_scopes.push(seeded);
        }
        let mut stmts = vec![];
        while let Some(t) = &self.peek {
            if matches!(
                t,
                CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })
            ) {
                break;
            }
            // 容错: 单条语句解析失败时, 保留原文并继续解析后续语句,
            // 而非让整个函数体因 `?` 传播而全部丢失.
            let stmt_start = self.capture_start();
            let pos_before = self.lex.pos;
            // D44: 本条语句里解析到的语句表达式块语句 (`({...})`) 必须排在
            // **本条语句之前**; 记下进入时的水位, 就能把它们精确划到本条名下。
            let prelude_mark = self.stmt_prelude.len();
            match self.parse_stmt() {
                Ok(s) => {
                    // D97: 声明之后的同名标识符普通查名得到值名, 从本条语句起遮蔽类型名。
                    if let Some(top) = self.value_name_scopes.last_mut() {
                        match &s {
                            CppStmt::LocalVar { name, .. } | CppStmt::StaticLocal { name, .. } => {
                                top.insert(name.clone());
                            },
                            CppStmt::LocalVarList { declarators, .. } => {
                                for d in declarators {
                                    top.insert(d.name.clone());
                                }
                            },
                            _ => {},
                        }
                    }
                    stmts.extend(self.stmt_prelude.drain(prelude_mark..));
                    stmts.push(s);
                },
                Err(e) => {
                    self.diags.push(e.to_diag(&self.file));
                    // 跳过到语句边界 (`;` 或平衡括号后), 保持花括号配对
                    self.skip_to_stmt_boundary();
                    // 确保前进: 若 skip_to_stmt_boundary 未消耗任何 token
                    // (例如 `)` 在 depth 0 时立即返回), 手动 bump 避免死循环.
                    if self.lex.pos == pos_before {
                        self.bump();
                    }
                    // 同样不能漏给下一条: 它们是自己已解析成功的块语句
                    stmts.extend(self.stmt_prelude.drain(prelude_mark..));
                    let text = self.capture_src_text(stmt_start, self.lex.pos);
                    if !text.trim().is_empty() {
                        stmts.push(CppStmt::OpaqueStmt(text));
                    }
                },
            }
        }
        self.bump();
        self.fn_body_depth -= 1;
        // D97: 本体结束, 弹出遮蔽层 (形参与局部都不再参与外层查名)。
        self.value_name_scopes.pop();
        Ok(CppBody {
            stmts,
            is_decl: false,
        })
    }

    /// 解析 body 或单个 stmt (用于 if/while 等的 body, 支持无 `{}` 的单语句)
    fn parse_body_or_stmt(&mut self) -> Result<CppBody, CppParseError> {
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            self.parse_body()
        } else {
            self.fn_body_depth += 1;
            // D44: 无 `{}` 的单语句 body (`if (x) y = ({...});`) 同样要接住
            // 块语句, 否则它们会漏给外层 body、跑到条件判断之前。
            let prelude_mark = self.stmt_prelude.len();
            let stmt = self.parse_stmt();
            self.fn_body_depth -= 1;
            let stmt = stmt?;
            let mut stmts = self.stmt_prelude.drain(prelude_mark..).collect::<Vec<_>>();
            stmts.push(stmt);
            Ok(CppBody {
                stmts,
                is_decl: false,
            })
        }
    }

    fn parse_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        // label: stmt — check for ident followed by colon before anything else
        if matches!(
            (&self.peek, self.peek_token_at(1)),
            (
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })),
                Some(CppTok::C(Tok {
                    kind: TokKind::Colon,
                    ..
                }))
            )
        ) {
            let label = self.expect_ident()?;
            self.bump(); // consume ':'
            let inner = self.parse_stmt()?;
            return Ok(CppStmt::Labeled {
                label,
                stmt: Box::new(inner),
            });
        }
        // D176-B: 语句位置的 `static_assert (...)` ([assert]/[dcl.fct]) —— C++ 文法里
        // 它是 simple-declaration 的一种, 因此**函数体内**同样合法。词法器把它当普通
        // 标识符 (非 CppKw), 不在此拦截就会走表达式路径 → sema
        // `undeclared identifier: static_assert` (configure C++14 门禁
        // `11__test_type_deduction` 首错)。复用顶层那份解析器 (折叠 + 消息拼接都一致),
        // 以 `CppStmt::Decl(CppDecl::StaticAssert)` 形态交给 sema 判定。
        if self.at_static_assert_decl() {
            let mut decls = self.parse_static_assert_decl()?;
            let decl = decls
                .pop()
                .ok_or_else(|| CppParseError::Unsupported("static_assert", self.span()))?;
            return Ok(CppStmt::Decl(decl));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
            return Ok(CppStmt::Block(CppBody {
                stmts: vec![],
                is_decl: false,
            }));
        }
        if self.at(CppKw::Try) {
            return self.parse_try_stmt();
        }
        if self.at(CppKw::Throw) {
            return self.parse_throw_stmt();
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwIf,
                ..
            }))
        ) {
            return self.parse_if_stmt();
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwWhile,
                ..
            }))
        ) {
            return self.parse_while_stmt();
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwFor,
                ..
            }))
        ) {
            return self.parse_for_stmt();
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwReturn,
                ..
            }))
        ) {
            self.bump();
            let val = if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                // `return a, 0;` 里的 `,` 是逗号运算符 ([expr.comma]),
                // 只用 parse_expr 会停在 `a` 后, 剩下的 ` 0;` 触发语句级
                // 容错降级成 OpaqueStmt (整条 return 连同其后的语句一起丢)。
                Some(self.parse_comma_expr()?)
            } else {
                None
            };
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::Return(val));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwBreak,
                ..
            }))
        ) {
            self.bump();
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::Break);
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwContinue,
                ..
            }))
        ) {
            self.bump();
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::Continue);
        }
        // do body while (expr);
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwDo,
                ..
            }))
        ) {
            self.bump(); // 'do'
            let body = self.parse_body_or_stmt()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwWhile,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "while",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump(); // 'while'
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump(); // '('
            let cond = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump(); // ')'
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::DoWhile {
                body: Box::new(body),
                cond,
            });
        }
        // goto label;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwGoto,
                ..
            }))
        ) {
            self.bump(); // 'goto'
            let label = self.expect_ident()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::Goto(label));
        }
        // switch (expr) { case val: stmts... default: stmts... }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwSwitch,
                ..
            }))
        ) {
            return self.parse_switch_stmt();
        }
        // C++20 协程 (M9: 占位, 直接走对应 C 表达式)
        if self.at(CppKw::CoAwait) {
            self.bump();
            let e = self.parse_expr()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::CoAwait(e));
        }
        if self.at(CppKw::CoYield) {
            self.bump();
            let e = self.parse_expr()?;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::CoYield(e));
        }
        if self.at(CppKw::CoReturn) {
            self.bump();
            let val = if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Semi,
                    ..
                }))
            ) {
                self.bump();
            }
            return Ok(CppStmt::CoReturn(val));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            let body = self.parse_body()?;
            return Ok(CppStmt::Block(body));
        }
        // M9: 局部变量声明 `Type name;` / `Type name = expr;` / `auto name = expr;`
        // 严格说应单独走 CppStmt::LocalVar, 这里降级为 Lower 阶段识别:
        // 暂作为 Expr 处理 (Lower 阶段根据 ty/=expr 重写)
        if self.is_local_var_decl_start() {
            // D216: 块作用域 `extern` 声明用同一套声明符机器解析, 但整条语句
            // 包进 [`CppStmt::ExternDecl`] —— 「不在块作用域引入实体」这一语义
            // 由 sema 解释, 不在这里复制一份 declarator 解析。
            let is_extern_decl = self.at_extern_storage();
            let stmt = self.parse_local_var_decl()?;
            return Ok(if is_extern_decl {
                CppStmt::ExternDecl(Box::new(stmt))
            } else {
                stmt
            });
        }
        let e = self.parse_comma_expr()?;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppStmt::Expr(e))
    }

    /// 解析逗号表达式列表 ([expr.comma]): `e1, e2, ...`
    ///
    /// 只用于「表达式语句」与 `for` 的 step 这两个位置 —— 那里的 `,` 一定是逗号
    /// 运算符。不能把它接进 `parse_expr`: 实参列表 / 模板实参 / 初始化列表里的
    /// `,` 是分隔符, `f(a, b)` 之后多吃 `, b` 会全线解析错乱。
    /// 只有一个操作数时直接返回它本身, 不包 `Comma`。
    fn parse_comma_expr(&mut self) -> Result<CppExpr, CppParseError> {
        let mut elems = vec![self.parse_expr()?];
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Comma,
                ..
            }))
        ) {
            self.bump();
            elems.push(self.parse_expr()?);
        }
        if elems.len() == 1 {
            Ok(elems.into_iter().next().expect("至少有一个操作数"))
        } else {
            Ok(CppExpr::Comma(elems))
        }
    }

    /// 三元中间操作数后面那个 `,`: 是逗号运算符, 还是外层 (实参表 / 模板实参 /
    /// 初始化列表) 的分隔符? 只看 `self.peek` 一个 token 分不出, 故向前扫:
    /// 在**同一括号层**里先见到 `:` → 三元在这里确实还没收尾, `,` 是运算符;
    /// 先见到 `;`, 或在本层就装上闭括号 / 右花括号 (说明已经走出这个表达式) → 是分隔符。
    /// 收不到尽头以外的信息, 默认返回 `false` —— 即保持原有行为（报错）而不是猜一个。
    ///
    /// 只在「中间操作数之后紧跟逗号」这个极少触发的位置调用, 所以整表扫描的开销可接:
    /// 良构代码里这条路只在 `gcc_assert` 这类展开式上走。
    fn ternary_middle_colon_ahead(&self) -> bool {
        let mut depth = 0usize;
        for tok in self.collect_remaining_tokens() {
            let kind = match tok {
                CppTok::C(Tok { kind, .. }) => kind,
                _ => continue,
            };
            match kind {
                TokKind::LParen | TokKind::LBracket | TokKind::LBrace => depth += 1,
                TokKind::RParen | TokKind::RBracket | TokKind::RBrace => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                },
                TokKind::Colon if depth == 0 => return true,
                TokKind::Semi if depth == 0 => return false,
                _ => {},
            }
        }
        false
    }

    fn parse_try_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        self.expect_kw(CppKw::Try)?;
        let body = self.parse_body()?;
        let mut catches = vec![];
        while self.at(CppKw::Catch) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // catch (...) 或 catch (T& e)
            let (ty, name) = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ellipsis,
                    ..
                }))
            ) {
                self.bump();
                (None, None)
            } else {
                let ty = self.parse_mangle_type()?;
                let name = if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) = &self.peek
                {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                (Some(ty), name)
            };
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let b = self.parse_body()?;
            catches.push(CatchClause { ty, name, body: b });
        }
        Ok(CppStmt::Try {
            body: Box::new(body),
            catches,
        })
    }

    fn parse_throw_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        self.expect_kw(CppKw::Throw)?;
        let val = if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        Ok(CppStmt::Throw(val))
    }

    fn parse_if_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        // if 已在 peek 中
        self.bump();
        // M17.0: `if constexpr (cond) { ... }` 编译期分支
        let is_constexpr = if self.at(CppKw::Constexpr) {
            self.bump();
            true
        } else {
            false
        };
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // D38: C++ [stmt.cond] 条件内 **init-declaration** —— `if (T name = init)` /
        // `while (T name = init)`。条件位置既可是一般表达式, 也可是一条单声明符的
        // 简单声明, 其值 = 所声明变量转 bool。折成等价形态: 先解析成局部变量声明
        // 语句, 条件取变量名 `Ident(name)`; 调用方再把「声明 + if/while」包进一个
        // Block, 使变量作用域恰覆盖 then/else 且不及其后 ([stmt.cond]/1)。
        let cond_decl = self.try_parse_condition_decl()?;
        let cond = match &cond_decl {
            Some((_, c)) => c.clone(),
            None => self.parse_expr()?,
        };
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(")", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let then = self.parse_body_or_stmt()?;
        let els = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwElse,
                ..
            }))
        ) {
            self.bump();
            Some(Box::new(self.parse_body_or_stmt()?))
        } else {
            None
        };
        let if_stmt = if is_constexpr {
            CppStmt::IfConstexpr {
                cond,
                then: Box::new(then),
                els,
            }
        } else {
            CppStmt::If {
                cond,
                then: Box::new(then),
                els,
            }
        };
        Ok(match cond_decl {
            Some((d, _)) => CppStmt::Block(CppBody {
                stmts: vec![d, if_stmt],
                is_decl: false,
            }),
            None => if_stmt,
        })
    }

    /// D38: 尝试把当前 `if`/`while` 圆括号内的条件按 **init-declaration** 解析。
    ///
    /// 命中条件（首词是类型说明符 → `is_local_var_decl_start`）时返回
    /// `Some((声明语句, 以变量名为条件的 `CppExpr::Ident`))`；非声明形态返回
    /// `None`（调用方按普通表达式解析）。结构化绑定等罕见形态不作为条件声明
    /// （回退 `None`，交表达式路径）。声明结尾 `;` 的吞吃受 `if peek==Semi` 保护，
    /// 条件位置无 `;`（只有 `)`），不会误吞右括号。
    fn try_parse_condition_decl(&mut self) -> Result<Option<(CppStmt, CppExpr)>, CppParseError> {
        if !self.is_local_var_decl_start() {
            return Ok(None);
        }
        let stmt = self.parse_local_var_decl()?;
        let name = match &stmt {
            CppStmt::LocalVar { name, .. } | CppStmt::StaticLocal { name, .. } => name.clone(),
            CppStmt::LocalVarList { declarators, .. } => match declarators.first() {
                Some(d) => d.name.clone(),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        Ok(Some((stmt, CppExpr::Ident(name))))
    }

    fn parse_while_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        self.bump();
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // D38 注释: while 条件内 init-declaration 未支持 —— desugar 到
        // `Block{decl; While}` 会让所声明变量只初始化一次, 而 [stmt.whole]/1
        // 要求每次迭代重新初始化, 该 desugar 语义错误 (如 `while (int z = n)
        // { n = 0; }` 会因 z 不随 n 更新而无限循环)。当前 L0 (libcpp top-1)
        // 只需 `if` 条件声明, 故 while 仍走普通表达式条件, 不冒险落地。
        let cond = self.parse_expr()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(")", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let body = self.parse_body_or_stmt()?;
        Ok(CppStmt::While {
            cond,
            body: Box::new(body),
        })
    }

    fn parse_for_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        let for_span = self.span();
        self.bump();
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // ==== D203: range-based for ([stmt.rangefor]/1) ====
        // 识别与 GCC 前端同法 (`cp_parser_for_init_statement` 之后 `cp_parser_await_colon`):
        // **先**按 for-range-declaration 的语法认声明, 再看紧随的 `:`。
        // 不能反过来「扫圆括号里的顶层冒号」—— `for (int i = a ? b : c; i < n; ++i)`
        // 的三元冒号也出现在第一个 `;` **之前**, 反向判会把这条经典 for 误认成
        // range-for (判据顺序即正确性)。
        //
        // D207: 冒号落空时**不报错** —— `for-init-statement` 与
        // `for-range-declaration` 共享同一个语法前缀 ([stmt.for]/1), 已经认下来的
        // 声明就是经典 for 的 init 语句, 直接接着走经典路径。此前这里 `Err` 出去,
        // 顶层容错把**每一条带声明初始化的经典 for** (`for (int i = 0; i < n; ++i)`)
        // 降级成 `OpaqueStmt`, 实测 generator 组件 8/34 → 5/34 就是这个回归。
        let mut pre_init: Option<CppStmt> = None;
        if self.is_for_range_declaration_start() {
            let decl = self.parse_for_init_or_range_declaration()?;
            let is_range_decl = match &decl {
                CppStmt::LocalVar { init: None, .. } => true,
                CppStmt::LocalVarList { declarators, .. } => declarators.len() == 1
                    && declarators.iter().all(|d| d.init.is_none()),
                _ => false,
            };
            if is_range_decl
                && matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Colon,
                        ..
                    }))
                )
            {
                self.bump(); // ':'
                let range_expr = self.parse_range_expression()?;
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ")",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump(); // ')'
                let body = self.parse_body_or_stmt()?;
                return Ok(CppStmt::RangeFor {
                    decl: Box::new(decl),
                    range_expr: Box::new(range_expr),
                    body: Box::new(body),
                    span: for_span,
                });
            }
            pre_init = Some(decl);
        }
        let init = match pre_init {
            Some(s) => {
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                }
                Some(Box::new(s))
            },
            None => {
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                    None
                } else {
                    let s = self.parse_stmt()?;
                    Some(Box::new(s))
                }
            },
        };
        let cond = if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        let step = if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            // step 可以是逗号表达式: `for (int i = 0, j = n; i < j; i++, j--)`
            Some(Box::new(CppStmt::Expr(self.parse_comma_expr()?)))
        } else {
            None
        };
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(")", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // for 的语句体同样允许无 `{}` 的单条语句 (与 if/while/do-while 一致,
        // [stmt.for]); 之前只收 `parse_body()` (强制 `{`), 于是
        // `for (int i = 0; i < n; ++i) s += i;` 整条语句被降级成 OpaqueStmt.
        let body = self.parse_body_or_stmt()?;
        Ok(CppStmt::For {
            init,
            cond,
            step,
            body: Box::new(body),
        })
    }

    /// D203: for-range-declaration ([stmt.rangefor]/1) —— 与局部变量声明**同一条文法**
    /// (复用 [`Self::parse_local_var_decl`] 这一单一真源, 于是 `*`/`&` 层级、模板实参、
    /// 限定名、数组声明符等都按既有规则解析), 差别只有两点:
    ///   * 结尾不是 `;` 而是 `:`, 所以声明本身**没有初始化式** —— 初值 `*__begin`
    ///     由 sema 在展开时填上 ([stmt.for]/1.4);
    ///   * 该位置上允许 `&&` 声明符层 (`auto &&x`, 见 [`Self::for_range_decl_depth`])。
    ///
    /// 文法上 ill-formed 的形态 (多 declarator `auto a, b :`、结构化绑定 `auto [k,v] :`)
    /// 一律**干净拒绝**, 不静默丢循环。
    /// D207: `for` 圆括号里的**第一条语句**按声明解析的入口 —— 与
    /// [`Self::parse_for_range_declaration`] 共用同一个 `for_range_decl_depth` 守卫,
    /// 但**不做** range 专用的形状校验: 调用方 (`parse_for_stmt`) 先看紧随的是不是
    /// `:`, 是就按 [stmt.rangefor]/1 走 range 路径, 不是就把这条声明当成经典 for 的
    /// for-init-statement ([stmt.for]/1)。形状不合 (带初始化式 / 多 declarator) 属于
    /// 后者, 不是错误。
    fn parse_for_init_or_range_declaration(&mut self) -> Result<CppStmt, CppParseError> {
        self.for_range_decl_depth += 1;
        let r = self.parse_local_var_decl();
        self.for_range_decl_depth -= 1;
        r
    }

    fn parse_for_range_declaration(&mut self) -> Result<CppStmt, CppParseError> {
        self.for_range_decl_depth += 1;
        let r = self.parse_local_var_decl();
        self.for_range_decl_depth -= 1;
        let stmt = r?;
        match &stmt {
            // for-range-declaration 按 [stmt.rangefor]/1 的
            // `decl-specifier-seq attribute-specifier-seq_opt declarator` 只能是
            // **单个** declarator, 且不能带初始化式 (初值由 sema 填 `*__begin`)。
            CppStmt::LocalVar { init: None, .. } => Ok(stmt),
            CppStmt::LocalVarList { declarators, .. } if declarators.len() == 1 => Ok(stmt),
            CppStmt::LocalVarList { declarators, .. } => Err(CppParseError::Unsupported(
                "range-for declaration with more than one declarator",
                self.span(),
            )),
            other => {
                let _ = other;
                Err(CppParseError::Unsupported(
                    "range-for declaration must be a single declarator without initializer",
                    self.span(),
                ))
            },
        }
    }

    /// D203: range-expression ([stmt.rangefor]/1)。
    ///
    /// 文法上这一位置除了普通表达式还允许**花括号初始化列表**
    /// (`for (int x : {1, 2, 3})`), 而 `parse_expr` 的 primary 不接受以 `{` 开头的
    /// 表达式, 所以这里先分流到 [`Self::parse_init_list`], 拿到与
    /// `T name{a, b}` 同一真源的 `CppExpr::InitList`。
    fn parse_range_expression(&mut self) -> Result<CppExpr, CppParseError> {
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return self.parse_init_list();
        }
        self.parse_expr()
    }

    /// Parse `switch (expr) { case val: stmts... default: stmts... }`
    /// case/default are label prefixes inside the brace body, not standalone stmts.
    fn parse_switch_stmt(&mut self) -> Result<CppStmt, CppParseError> {
        // bump past `switch`
        self.bump();
        // expect `(`
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("(", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let expr = self.parse_expr()?;
        // expect `)`
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(")", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // expect `{`
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("{", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // Parse body: collect case/default arms
        let mut arms: Vec<(Option<CppExpr>, CppBody)> = Vec::new();
        let mut label_spans: Vec<Span> = Vec::new();
        let mut cur_expr: Option<CppExpr> = None;
        let mut cur_stmts: Vec<CppStmt> = Vec::new();
        let mut cur_label: Span = self.span();
        while !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RBrace,
                ..
            }))
        ) {
            // Check for `case expr:`
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwCase,
                    ..
                }))
            ) {
                // Push previous arm if any
                if cur_expr.is_some() || !cur_stmts.is_empty() {
                    arms.push((
                        cur_expr.take(),
                        CppBody {
                            stmts: std::mem::take(&mut cur_stmts),
                            is_decl: false,
                        },
                    ));
                    label_spans.push(cur_label.clone());
                }
                cur_label = self.span(); // `case` 关键字位置
                self.bump(); // past `case`
                let case_expr = self.parse_expr()?;
                // expect `:`
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Colon,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ":",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                // M54: `case square(2):` / `case E:` 的标签按 [stmt.switch] 必须是
                // 整型常量表达式, 但 sema 的折叠器 (`eval_cpp_const`) 只认字面量
                // 运算树 —— 既不查枚举常量表也不接 constexpr 函数表。常量名与
                // constexpr 调用的**唯一真源**在 parser (`int_consts` +
                // `constexpr_fns`), 因此折叠在本解析点完成: 标签换成整型字面量,
                // 下游 (sema / native / legacy Lower) 拿到的就是常量。
                // 折不成 (依赖运行时变量等) 则保留原表达式, 由 sema 同样地报错。
                let case_expr = match self.fold_int_const_expr(&case_expr) {
                    Some(v) => match i64::try_from(v) {
                        Ok(x) => CppExpr::IntLit(x),
                        // IntLit 存 i64: 超出则不改写, 绝不默默截断。
                        Err(_) => case_expr,
                    },
                    None => case_expr,
                };
                cur_expr = Some(case_expr);
                continue;
            }
            // Check for `default:`
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwDefault,
                    ..
                }))
            ) {
                // Push previous arm if any
                if cur_expr.is_some() || !cur_stmts.is_empty() {
                    arms.push((
                        cur_expr.take(),
                        CppBody {
                            stmts: std::mem::take(&mut cur_stmts),
                            is_decl: false,
                        },
                    ));
                    label_spans.push(cur_label.clone());
                }
                cur_label = self.span(); // `default` 关键字位置
                self.bump(); // past `default`
                             // expect `:`
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Colon,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ":",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                cur_expr = None; // None = default arm
                continue;
            }
            // Check for `[[fallthrough]];` (C++17 standard attribute)
            if self.at_tok(TokKind::LBracket) {
                if let Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                })) = self.peek_token_at(1)
                {
                    if let Some(stmt) = self.parse_std_attributes_stmt()? {
                        cur_stmts.push(stmt);
                    }
                    continue;
                }
            }
            // Check for `__attribute__((fallthrough));` (GNU extension)
            let is_attr_fallthrough = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) if text == "__attribute__" || text == "__attribute"
            );
            if is_attr_fallthrough {
                let attr_span = self.span();
                self.bump(); // __attribute__
                             // expect `((`
                if self.at_tok(TokKind::LParen) {
                    self.bump();
                    if self.at_tok(TokKind::LParen) {
                        self.bump();
                        // collect attribute name
                        let mut attr_name = String::new();
                        while !self.at_tok(TokKind::RParen) {
                            if let Some(CppTok::C(Tok { text, .. })) = &self.peek {
                                attr_name.push_str(text);
                            }
                            self.bump();
                        }
                        // consume `))`
                        if self.at_tok(TokKind::RParen) {
                            self.bump();
                        }
                        if self.at_tok(TokKind::RParen) {
                            self.bump();
                        }
                        // consume `;`
                        if self.at_tok(TokKind::Semi) {
                            self.bump();
                        }
                        if attr_name.trim() == "fallthrough" {
                            cur_stmts.push(CppStmt::Fallthrough { span: attr_span });
                        }
                        continue;
                    }
                }
            }
            // Regular statement inside an arm
            cur_stmts.push(self.parse_stmt()?);
        }
        // Push last arm
        if cur_expr.is_some() || !cur_stmts.is_empty() {
            arms.push((
                cur_expr,
                CppBody {
                    stmts: cur_stmts,
                    is_decl: false,
                },
            ));
            label_spans.push(cur_label);
        }
        // bump past `}`
        self.bump();
        Ok(CppStmt::Switch {
            expr,
            arms,
            label_spans,
        })
    }

    // === fallthrough 诊断辅助函数 ===

    /// 从 case body 末尾向前查找最后一条"有效语句"（跳过空语句、空块）.
    /// 返回找到的语句的引用，空 body 返回 None.
    fn last_effective_stmt(body: &CppBody) -> Option<&CppStmt> {
        for stmt in body.stmts.iter().rev() {
            match stmt {
                // 空块跳过
                CppStmt::Block(b) if b.stmts.is_empty() => continue,
                // Block：递归进入找最后一条
                CppStmt::Block(b) => {
                    if let Some(s) = Self::last_effective_stmt(b) {
                        return Some(s);
                    }
                    continue;
                },
                _ => return Some(stmt),
            }
        }
        None
    }

    /// 判断 switch case 体最后一条语句是否会终止控制流 (break/return/continue/goto).
    fn stmt_terminates(s: &CppStmt) -> bool {
        match s {
            CppStmt::Break
            | CppStmt::Continue
            | CppStmt::Return(_)
            | CppStmt::Throw(_)
            | CppStmt::Goto(_)
            | CppStmt::Fallthrough { .. }
            | CppStmt::StructuredBinding { .. } => true,
            CppStmt::If { then, els, .. } => {
                let then_term = Self::last_effective_stmt(then).is_some_and(Self::stmt_terminates);
                let else_term = els.as_ref().is_some_and(|e| {
                    Self::last_effective_stmt(e).is_some_and(Self::stmt_terminates)
                });
                then_term && else_term
            },
            CppStmt::IfConstexpr { then, els, .. } => {
                let then_term = Self::last_effective_stmt(then).is_some_and(Self::stmt_terminates);
                let else_term = els.as_ref().is_some_and(|e| {
                    Self::last_effective_stmt(e).is_some_and(Self::stmt_terminates)
                });
                then_term && else_term
            },
            CppStmt::Block(b) => Self::last_effective_stmt(b).is_some_and(Self::stmt_terminates),
            CppStmt::Labeled { stmt, .. } => Self::stmt_terminates(stmt),
            CppStmt::Switch { .. } => true,
            CppStmt::While { .. }
            | CppStmt::DoWhile { .. }
            | CppStmt::For { .. }
            // D203: range-for 与经典 for 同判 —— 循环体可能一次都不执行
            // (空容器), 所以它**不**终止控制流。
            | CppStmt::RangeFor { .. }
            // D216: 一条声明语句不终止控制流 (`case 1: extern int x;` 会贯穿)。
            | CppStmt::ExternDecl(_)
            | CppStmt::CoAwait(_)
            | CppStmt::CoYield(_)
            | CppStmt::CoReturn(_) => false,
            CppStmt::Expr(_)
            | CppStmt::LocalVar { .. }
            | CppStmt::StaticLocal { .. }
            | CppStmt::LocalVarList { .. }
            | CppStmt::Decl(_)
            | CppStmt::ThisMember(_, _)
            | CppStmt::Try { .. }
            | CppStmt::OpaqueStmt(_) => false,
        }
    }

    /// 从 case body 中查找第一个 Fallthrough 语句的 span（用于 misplaced 警告定位）.
    fn find_fallthrough_span(body: &CppBody) -> Option<Span> {
        for stmt in &body.stmts {
            match stmt {
                CppStmt::Fallthrough { span } => return Some(span.clone()),
                CppStmt::Block(b) => {
                    if let Some(s) = Self::find_fallthrough_span(b) {
                        return Some(s);
                    }
                },
                _ => {},
            }
        }
        None
    }

    /// 递归扫描所有声明中的 switch 案例, 检查未标注的隐式贯穿.
    fn check_implicit_fallthrough(&mut self, decls: &[CppDecl]) {
        if !self.warn_implicit_fallthrough {
            return;
        }
        for d in decls {
            self.check_fallthrough_decl(d);
        }
    }

    fn check_fallthrough_decl(&mut self, d: &CppDecl) {
        match d {
            CppDecl::FreeFn { body, .. }
            | CppDecl::MemberFn { body, .. }
            | CppDecl::Ctor { body, .. }
            | CppDecl::Dtor { body, .. }
            | CppDecl::OperatorFn { body, .. } => {
                for stmt in &body.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
            },
            CppDecl::Class(cd) => {
                for m in &cd.members {
                    self.check_fallthrough_decl(m);
                }
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                // Regular and inline namespaces
                for x in body {
                    self.check_fallthrough_decl(x);
                }
            },
            CppDecl::ExternTemplate(_) => {
                // Extern templates: no fallthrough check needed (declaration only)
            },
            CppDecl::Template { decl, .. } => {
                self.check_fallthrough_decl(decl);
            },
            CppDecl::PartialSpec { decl, .. } => {
                self.check_fallthrough_decl(decl);
            },
            CppDecl::FullSpec { class, .. } => {
                for d in &class.members {
                    self.check_fallthrough_decl(d);
                }
            },
            CppDecl::ExportBlock(decls) => {
                for d in decls {
                    self.check_fallthrough_decl(d);
                }
            },
            CppDecl::AnonAggr { members, .. } => {
                for m in members {
                    self.check_fallthrough_decl(m);
                }
            },
            CppDecl::MemberVar { .. }
            | CppDecl::Using { .. }
            | CppDecl::UsingEnum { .. }
            | CppDecl::InheritingCtor { .. }
            | CppDecl::Concept { .. }
            | CppDecl::Module { .. }
            | CppDecl::Import { .. }
            | CppDecl::PrivateFragment
            | CppDecl::RawExternC(..)
            | CppDecl::GlobalVar { .. }
            | CppDecl::Typedef { .. }
            | CppDecl::Empty
            | CppDecl::Enum { .. }
            | CppDecl::Opaque(_)
            | CppDecl::StaticAssert { .. } => {},
        }
    }

    fn check_fallthrough_stmt(&mut self, s: &CppStmt) {
        match s {
            CppStmt::Switch {
                arms, label_spans, ..
            } => {
                let n = arms.len();
                for (i, (_expr, body)) in arms.iter().enumerate() {
                    // case 标签 span (与 arms 一一对应), 缺省时退化为 point(0,0)
                    let label_span = label_spans
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| Span::point(&self.file, 0, 0));
                    // 最后一个 case 之后即退出 switch, 不存在贯穿.
                    if i + 1 == n {
                        continue;
                    }
                    // 空 case 体是合法的 (允许 fallthrough 而无需标注).
                    if body.stmts.is_empty() {
                        continue;
                    }
                    // 找到 case 体最后一条有效语句.
                    let last = Self::last_effective_stmt(body);
                    match last {
                        // 最后一条有效语句是 fallthrough：合法标注
                        Some(CppStmt::Fallthrough { .. }) => {},
                        // 最后一条有效语句终止控制流：不会贯穿
                        Some(s) if Self::stmt_terminates(s) => {},
                        // 其他情况：未标注的隐式贯穿
                        _ => {
                            // 如果 body 中有 fallthrough 但不在最后，额外发 misplaced 警告
                            if let Some(mis_span) = Self::find_fallthrough_span(body) {
                                self.diags.push(Diagnostic::warn(
                                    "W0502",
                                    "fallthrough attribute is not at the end of a case label",
                                    mis_span,
                                ).with_hint("move `[[fallthrough]];` to the last statement before the next case label"));
                            }
                            // W0501: 隐式贯穿警告, 定位到 case 标签 (对齐 C 端)
                            let diag_span = label_span.clone();
                            self.diags.push(Diagnostic::warn(
                                "W0501",
                                "implicit fallthrough between switch cases (use [[fallthrough]] to mark intentional fallthrough)",
                                diag_span,
                            ).with_hint("add `[[fallthrough]];` at the end of the case body to silence this warning"));
                        },
                    }
                }
            },
            CppStmt::If { then, els, .. } => {
                for stmt in &then.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
                if let Some(e) = els {
                    for stmt in &e.stmts {
                        self.check_fallthrough_stmt(stmt);
                    }
                }
            },
            CppStmt::IfConstexpr { then, els, .. } => {
                for stmt in &then.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
                if let Some(e) = els {
                    for stmt in &e.stmts {
                        self.check_fallthrough_stmt(stmt);
                    }
                }
            },
            CppStmt::While { body, .. }
            | CppStmt::DoWhile { body, .. }
            | CppStmt::For { body, .. } => {
                for stmt in &body.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
            },
            // D203: range-for 体内同样要查隐式贯穿 (它展开成经典 for, 里的
            // switch 与循环体的嵌套关系和 `For` 完全一致)。
            CppStmt::RangeFor { body, .. } => {
                for stmt in &body.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
            },
            // D216: 块作用域 extern 声明里没有嵌套语句, 但它**不**终止控制流,
            // 所以 `case 1: extern int x; case 2:` 的贯穿由上面的
            // `stmt_terminates => false` 负责报告, 这里无需下降。
            CppStmt::ExternDecl(_) => {},
            CppStmt::Block(b) => {
                for stmt in &b.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
            },
            CppStmt::Labeled { stmt, .. } => {
                self.check_fallthrough_stmt(stmt);
            },
            CppStmt::Try { body, catches, .. } => {
                for stmt in &body.stmts {
                    self.check_fallthrough_stmt(stmt);
                }
                for c in catches {
                    for stmt in &c.body.stmts {
                        self.check_fallthrough_stmt(stmt);
                    }
                }
            },
            CppStmt::Return(_)
            | CppStmt::Break
            | CppStmt::Continue
            | CppStmt::Goto(_)
            | CppStmt::Throw(_)
            | CppStmt::Expr(_)
            | CppStmt::CoAwait(_)
            | CppStmt::CoYield(_)
            | CppStmt::CoReturn(_)
            | CppStmt::LocalVar { .. }
            | CppStmt::StaticLocal { .. }
            | CppStmt::LocalVarList { .. }
            | CppStmt::Decl(_)
            | CppStmt::ThisMember(_, _)
            | CppStmt::Fallthrough { .. }
            | CppStmt::OpaqueStmt(_)
            | CppStmt::StructuredBinding { .. }
            | CppStmt::IfConstexpr { .. } => {},
        }
    }

    /// 获取语句的 span（用于诊断定位）.
    fn stmt_span(s: &CppStmt) -> Option<Span> {
        match s {
            CppStmt::Fallthrough { span } => Some(span.clone()),
            _ => None,
        }
    }

    fn parse_expr(&mut self) -> Result<CppExpr, CppParseError> {
        // [expr]/[expr.cond]: 表达式的语法头是 assignment-expression, 而三元在
        // conditional-expression 这一层 —— `?:` 的优先级**高于**赋值。
        self.parse_assignment()
    }

    /// [expr.cond]: `logical-OR ? expression : conditional-expression`。
    ///
    /// 为什么必须单独一层: 早前 `parse_expr` 先做 `parse_assignment` 再看 `?`,
    /// 于是 `t = a > 3 ? 100 : 200` 被解析成 `(t = (a > 3)) ? 100 : 200`,
    /// `t` 拿到的是条件的布尔值 1 而不是 100/200 (实测与 g++ 不一致)。按标准
    /// 文法, 三元的**条件**是 logical-OR 表达式 (不含赋值), 赋值表达式的**右操作数**
    /// 是 conditional-expression —— 因此三元必须在赋值内层、在 `||` 外层。
    fn parse_conditional(&mut self) -> Result<CppExpr, CppParseError> {
        let cond = self.parse_or()?;
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Question,
                ..
            }))
        ) {
            return Ok(cond);
        }
        self.bump();
        // 中间操作数是完整的 expression ([expr.cond]), 即除赋值与三元嵌套外,
        // **还允许逗号运算符**: GCC 的 `gcc_assert(E)` 展开成
        // `((void)(!(E) ? fancy_abort (__FILE__, __LINE__, __FUNCTION__), 0 : 0))`,
        // 少这一层就使整条表达式语句停在 `,` 上报「预期 :」而退化成 OpaqueStmt。
        //
        // 不直接接 `parse_comma_expr`: 那里的 `,` 一定是运算符, 而三元写在实参 /
        // 模板实参 / 初始化列表里时, 若其实**没有**配对的 `:`, `,` 是外层分隔符
        // (见 parse_comma_expr 上的同款告诫)。故只在前向能找到同层配对 `:` 时才
        // 消费逗号。该守卫同时保证本改动只会把「本来就失败的解析」变成「解析成功」:
        // 未加此路前, 中间操作数之后停在 `,` 上必然走到下面的 Unexpected(":")。
        let mut then = self.parse_expr()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Comma,
                ..
            }))
        ) && self.ternary_middle_colon_ahead()
        {
            self.bump();
            let rhs = self.parse_expr()?;
            then = match then {
                CppExpr::Comma(mut v) => {
                    v.push(rhs);
                    CppExpr::Comma(v)
                },
                prev => CppExpr::Comma(vec![prev, rhs]),
            };
        }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Colon,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected(":", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // 末尾操作数是 conditional-expression (不含逗号运算符)
        let els = self.parse_conditional()?;
        Ok(CppExpr::Ternary {
            cond: Box::new(cond),
            then: Box::new(then),
            els: Box::new(els),
        })
    }

    fn parse_assignment(&mut self) -> Result<CppExpr, CppParseError> {
        // 左操作数同样是 conditional-expression: 它后面的 `?` 只能属于内层
        // (赋值左侧要求是 cast-expression, 带三元的左值本身不合法)。
        let l = self.parse_conditional()?;
        let asop = match &self.peek {
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            })) => Some(BinOpKind::Assign),
            Some(CppTok::C(Tok {
                kind: TokKind::PlusEq,
                ..
            })) => Some(BinOpKind::AddAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::MinusEq,
                ..
            })) => Some(BinOpKind::SubAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::StarEq,
                ..
            })) => Some(BinOpKind::MulAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::SlashEq,
                ..
            })) => Some(BinOpKind::DivAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::PercentEq,
                ..
            })) => Some(BinOpKind::ModAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::ShlEq,
                ..
            })) => Some(BinOpKind::ShlAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::ShrEq,
                ..
            })) => Some(BinOpKind::ShrAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::AmpEq,
                ..
            })) => Some(BinOpKind::AndAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::PipeEq,
                ..
            })) => Some(BinOpKind::OrAssign),
            Some(CppTok::C(Tok {
                kind: TokKind::CaretEq,
                ..
            })) => Some(BinOpKind::XorAssign),
            _ => None,
        };
        if let Some(op) = asop {
            self.bump();
            let r = self.parse_assignment()?;
            return Ok(CppExpr::BinOp(op, Box::new(l), Box::new(r)));
        }
        Ok(l)
    }

    fn parse_or(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_and()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::OrOr,
                ..
            }))
        ) {
            self.bump();
            let r = self.parse_and()?;
            l = CppExpr::BinOp(BinOpKind::LOr, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_and(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_bitor()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::AndAnd,
                ..
            }))
        ) {
            self.bump();
            let r = self.parse_bitor()?;
            l = CppExpr::BinOp(BinOpKind::LAnd, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_bitor(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_bitxor()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Pipe,
                ..
            }))
        ) {
            self.bump();
            let r = self.parse_bitxor()?;
            l = CppExpr::BinOp(BinOpKind::Or, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_bitxor(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_bitand()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Caret,
                ..
            }))
        ) {
            self.bump();
            let r = self.parse_bitand()?;
            l = CppExpr::BinOp(BinOpKind::Xor, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_bitand(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_equality()?;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Amp,
                ..
            }))
        ) {
            self.bump();
            let r = self.parse_equality()?;
            l = CppExpr::BinOp(BinOpKind::And, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_equality(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_relational()?;
        loop {
            let op = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::EqEq,
                    ..
                })) => BinOpKind::EqEq,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ne, ..
                })) => BinOpKind::Ne,
                _ => break,
            };
            self.bump();
            let r = self.parse_relational()?;
            l = CppExpr::BinOp(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_relational(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_shift()?;
        loop {
            let op = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                })) => BinOpKind::Lt,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                })) if self.nttp_angle_stop == 0 => BinOpKind::Gt,
                Some(CppTok::C(Tok {
                    kind: TokKind::Le, ..
                })) => BinOpKind::Le,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ge, ..
                })) => BinOpKind::Ge,
                _ => break,
            };
            self.bump();
            let r = self.parse_shift()?;
            l = CppExpr::BinOp(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_shift(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_additive()?;
        loop {
            let op = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Shl, ..
                })) => BinOpKind::Shl,
                Some(CppTok::C(Tok {
                    kind: TokKind::Shr, ..
                })) if self.nttp_angle_stop == 0 => BinOpKind::Shr,
                _ => break,
            };
            self.bump();
            let r = self.parse_additive()?;
            l = CppExpr::BinOp(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_additive(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_multiplicative()?;
        loop {
            let op = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Plus,
                    ..
                })) => BinOpKind::Add,
                Some(CppTok::C(Tok {
                    kind: TokKind::Minus,
                    ..
                })) => BinOpKind::Sub,
                _ => break,
            };
            self.bump();
            let r = self.parse_multiplicative()?;
            l = CppExpr::BinOp(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_multiplicative(&mut self) -> Result<CppExpr, CppParseError> {
        let mut l = self.parse_unary()?;
        loop {
            let op = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                })) => BinOpKind::Mul,
                Some(CppTok::C(Tok {
                    kind: TokKind::Slash,
                    ..
                })) => BinOpKind::Div,
                Some(CppTok::C(Tok {
                    kind: TokKind::Percent,
                    ..
                })) => BinOpKind::Mod,
                _ => break,
            };
            self.bump();
            let r = self.parse_unary()?;
            l = CppExpr::BinOp(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn parse_unary(&mut self) -> Result<CppExpr, CppParseError> {
        // D44: GNU `__extension__` 在**表达式**上下文里无语义 (`libcpp` 的 obstack /
        // `hw.h` 宏全写成 `__extension__ ({ ... })`), 跳过后继续解析一元表达式。
        // 此前只在声明/成员上下文识别这一拼写, 表达式里它会被当成未知标识符。
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek
        {
            if text == "__extension__" {
                self.bump();
                return self.parse_unary();
            }
        }
        // 前缀 ++ -- + - ! ~ * &
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::PlusPlus,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::PreInc, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::MinusMinus,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::PreDec, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Plus,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::Plus, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Minus,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::Neg, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Not,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::LNot, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Tilde,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::Not, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        ) {
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::UnaryOp(UnaryOpKind::Deref, Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Amp,
                ..
            }))
        ) {
            // M10+: 检查是否是 `&Class::method` (成员函数指针)
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) = self.peek_token_at(1)
            {
                // 看是否是 qualified name: &Foo::bar
                let mut clone = self.lex.clone();
                clone.next_tok(); // skip &
                let mut parts = vec![];
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) = clone.next_tok()
                {
                    parts.push(text);
                    if let Some(CppTok::ColonColon(_)) = clone.next_tok() {
                        if let Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            text,
                            ..
                        })) = clone.next_tok()
                        {
                            parts.push(text);
                            // &Foo::bar
                            self.bump(); // &
                            let class = self.expect_ident()?;
                            self.bump(); // ::
                            let name = self.expect_ident()?;
                            return Ok(CppExpr::MemberPtr { class, name });
                        }
                    }
                }
            }
            self.bump();
            let e = self.parse_unary()?;
            return Ok(CppExpr::AddrOf(Box::new(e)));
        }
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwSizeof,
                ..
            }))
        ) {
            self.bump();
            // G12: `sizeof...(Pack)` —— 参数包元素个数. 括号里既可能是模板
            // 形参名 (`sizeof...(Args)`) 也可能是包变量名 (`sizeof...(args)`),
            // 统一存成 `SizeofArg::Pack(name)`, 单态化时按包长度替成字面量;
            // 未实例化的模板体里保留该节点 (不参与求值, 不静默归 0).
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ellipsis,
                    ..
                }))
            ) {
                self.bump();
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        "(",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                let pack_name = self.expect_ident()?;
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ")",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                return Ok(CppExpr::Sizeof(SizeofArg::Pack(pack_name)));
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                self.bump();
                // M31: `sizeof(e)` 与 `sizeof(T)` 词法同形. 只有"括号里是一个
                // 非类型的裸标识符"时才按表达式解析 (保持未知类型名原有行为不变).
                // M54: 同一个启发式必须覆盖**限定名** (`sizeof(ns::a)`):
                // 旧写法只看一个裸 Ident, 于是 `ns::a` 落到类型路径被解析成
                // `Class("ns::a")` —— 命名空间里的变量/数组在 sizeof 里报
                // "unknown class type". 末段不是已知类型名即为值.
                let bare_expr = match &self.peek {
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) => Some(text.clone()),
                    _ => None,
                };
                let bare_expr = match bare_expr {
                    Some(name) => {
                        let followed_by_rparen = matches!(
                            self.peek_token_at(1),
                            Some(CppTok::C(Tok {
                                kind: TokKind::RParen,
                                ..
                            }))
                        );
                        (followed_by_rparen && !self.is_known_type_name(&name))
                            || self.sizeof_paren_is_value_name()
                    },
                    None => false,
                };
                if bare_expr {
                    // `sizeof(a)` / `sizeof x` 同一形态: 走表达式路径 (消耗收尾 `)`)
                    let e = self.parse_expr()?;
                    if !matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        return Err(CppParseError::Unexpected(
                            ")",
                            format!("{:?}", self.peek),
                            self.span(),
                        ));
                    }
                    self.bump();
                    return Ok(CppExpr::Sizeof(SizeofArg::Expr(Box::new(e))));
                }
                // M54: 先按**类型**试, 只有类型解析成功且**正好**吃到 `)` 才是
                // `sizeof(T)`; 否则回滚词法状态改按表达式解析。旧实现只留类型
                // 一条路, 于是 `sizeof(g[0])` / `sizeof(*g)` / `sizeof(ns::a)`
                // 这类下标/解引用/限定名实参直接报错, 整条语句被顶层容错降级成
                // `OpaqueStmt` (多维数组的逐维 sizeof 因此完全不可用)。
                let saved_lex = self.lex.clone();
                let saved_peek = self.peek.clone();
                let ty_try = self.parse_mangle_type();
                let ends_at_rparen = matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                );
                if let (Ok(ty), true) = (ty_try, ends_at_rparen) {
                    self.bump();
                    return Ok(CppExpr::Sizeof(SizeofArg::Type(ty)));
                }
                self.lex = saved_lex;
                self.peek = saved_peek;
                let e = self.parse_expr()?;
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ")",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                return Ok(CppExpr::Sizeof(SizeofArg::Expr(Box::new(e))));
            }
            let e = self.parse_unary()?;
            return Ok(CppExpr::Sizeof(SizeofArg::Expr(Box::new(e))));
        }
        if self.at(CppKw::Typeid) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // M17.0/M31: typeid(T) 静态类型 RTTI vs typeid(e) 表达式.
            // 见 typeid_arg_is_type_id: 必须查已知类型名集合, 不能把任意 Ident
            // 当类型名 (否则 `typeid(a)` 会被误判成 `typeid(class a)`).
            if self.typeid_arg_is_type_id() {
                let ty = self.parse_mangle_type()?;
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        ")",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                // typeid 的结果是 glvalue ([expr.type.id]/3), `typeid(T).name()`
                // 这类后置选择完全合法 —— 不能在此提前 return 而跳过后缀循环.
                return self.parse_postfix_tail(CppExpr::TypeidType(ty));
            }
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            return self.parse_postfix_tail(CppExpr::Typeid(Box::new(e)));
        }
        // M17.0: `noexcept(expr)` 一元操作符
        if self.at(CppKw::Noexcept) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            return Ok(CppExpr::Noexcept(Box::new(e)));
        }
        if self.at(CppKw::DynamicCast) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "<",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let ty = self.parse_mangle_type()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ">",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // D78: 具名转换在文法上是 cast-expression ([expr.static.cast]/[expr.const.cast])，
            // 即 postfix-expression 的一种，故其后必须能接 `->m` / `.m` / `[i]` / `(...)`。
            // 与 `typeid` 同族修法（见 `parse_postfix_tail` 的拆分理由）。
            return self.parse_postfix_tail(CppExpr::DynamicCast {
                ty,
                expr: Box::new(e),
            });
        }
        if self.at(CppKw::StaticCast) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "<",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let ty = self.parse_mangle_type()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ">",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // D78: 同 `dynamic_cast` —— 具名转换产物须继续走后缀循环。
            return self.parse_postfix_tail(CppExpr::StaticCast {
                ty,
                expr: Box::new(e),
            });
        }
        if self.at(CppKw::ConstCast) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "<",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let ty = self.parse_mangle_type()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ">",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // D78: 同 `dynamic_cast` —— 具名转换产物须继续走后缀循环。
            // 真实触发点：`libcpp/line-map.cc:722/738/762` 的
            // `const_cast <line_map_ordinary *> (map)->included_from = from;`
            return self.parse_postfix_tail(CppExpr::ConstCast {
                ty,
                expr: Box::new(e),
            });
        }
        if self.at(CppKw::ReinterpretCast) {
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "<",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let ty = self.parse_mangle_type()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ">",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "(",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let e = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // D78: 同 `dynamic_cast` —— 具名转换产物须继续走后缀循环。
            return self.parse_postfix_tail(CppExpr::ReinterpretCast {
                ty,
                expr: Box::new(e),
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<CppExpr, CppParseError> {
        let e = self.parse_primary()?;
        self.parse_postfix_tail(e)
    }

    /// `parse_postfix` 的后缀循环部分, 以 `e` 为起点拆出.
    ///
    /// 拆分理由: `typeid(...)` 在 `parse_unary` 里作为一个提前返回的
    /// 一元构造, 若不经过后缀循环就丢失了 `.name()` / `[0]` / `(...)` 等
    /// 后置运算能力。循环体本身行为不变。
    ///
    /// 同族的其它消费者: 四个具名转换 (`static_cast` / `dynamic_cast` /
    /// `const_cast` / `reinterpret_cast`) 也是 `parse_unary` 里提前返回的构造,
    /// 它们在文法上就是 cast-expression, 必须接同一个后缀循环 (D78)。
    /// 注: `sizeof` 不走这里——它产的是 unary-expression（[expr.sizeof]），
    /// 其后直接接 `->` / `[` 在 C++ 里本就不合法；`noexcept` 同理未接
    /// （结果是 bool，后缀对它无类型意义，且 L0 无真实需求）。
    fn parse_postfix_tail(&mut self, mut e: CppExpr) -> Result<CppExpr, CppParseError> {
        loop {
            // G12: 包展开后缀 `args...` (只能在实参 / 初始化列表等列表语境
            // 出现, 由单态化摊平; 出现在其它位置时展平阶段会硬报错).
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ellipsis,
                    ..
                }))
            ) {
                self.bump();
                e = CppExpr::PackExpansion(Box::new(e));
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                self.bump();
                // D34: `__builtin_offsetof(type, member)` / `offsetof(type, member)`
                // 的第一实参在语法上是**类型**（与 `__builtin_va_arg` 的第二实参同构，
                // 只是位置在前）。走 `parse_expr` 会把 `struct block` 当表达式在
                // `parse_primary` 直接 Err → 整条语句降级 `OpaqueStmt`。member 取单个
                // 字段名 Ident（libcpp 全为单层字段；若 member 非裸 Ident 则回退 Err，
                // 与现状同，不引入回归）。
                if matches!(&e, CppExpr::Ident(n) if n == "__builtin_offsetof" || n == "offsetof") {
                    let ty = self.parse_mangle_type()?;
                    if !matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        return Err(CppParseError::Unexpected(
                            ",",
                            format!("{:?}", self.peek),
                            self.span(),
                        ));
                    }
                    self.bump();
                    let member = match &self.peek {
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            text,
                            ..
                        })) => text.clone(),
                        _ => {
                            return Err(CppParseError::Unexpected(
                                "offsetof member",
                                format!("{:?}", self.peek),
                                self.span(),
                            ));
                        },
                    };
                    self.bump();
                    if !matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        return Err(CppParseError::Unexpected(
                            ")",
                            format!("{:?}", self.peek),
                            self.span(),
                        ));
                    }
                    self.bump();
                    e = CppExpr::Offsetof { ty, member };
                    continue;
                }
                // B3: `__builtin_va_arg(ap, T)` 的第二实参在语法上是**类型**，
                // 走 `parse_expr` 会在 `parse_primary` 直接 Err，冒泡到 `parse_body`
                // 容错分支后整条语句降级成 OpaqueStmt —— 任何含 `<stdarg.h>` 变参
                // 函数体的 TU 因此编不出来 (libcpp 的硬门)。与 C 前端
                // `parse_postfix_suffix` 的同名特判同构。
                if matches!(&e, CppExpr::Ident(n) if n == "__builtin_va_arg") {
                    let ap = self.parse_expr()?;
                    if !matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        return Err(CppParseError::Unexpected(
                            ",",
                            format!("{:?}", self.peek),
                            self.span(),
                        ));
                    }
                    self.bump();
                    let ty = self.parse_mangle_type()?;
                    if !matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        }))
                    ) {
                        return Err(CppParseError::Unexpected(
                            ")",
                            format!("{:?}", self.peek),
                            self.span(),
                        ));
                    }
                    self.bump();
                    e = CppExpr::VaArg {
                        ap: Box::new(ap),
                        ty,
                    };
                    continue;
                }
                let mut a = vec![];
                while !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    a.push(self.parse_expr()?);
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                }
                self.bump();
                e = CppExpr::Call(Box::new(e), a);
                continue;
            }
            // D199 [dcl.init.list]/3 + [expr.type.conv]: **表达式位置**的花括号初始化
            // `A{1,2}` / `Vec<int>{a}` / `return W<int>{7};`。它与 `A(1,2)` 是同一条
            // 语义 (聚合 → 逐成员初始化, 有构造 → 调构造), 只差写法; 此前 postfix 不认
            // `{`, 于是花括号被上层当成语句块吞掉、类型名自己被当值求 →
            // `identifier 'A' is not a value` (实测非模板 `struct A{int v;}; A g(){
            // return A{7};}` 与模板 `W<int>{7}` 同一条墙; GCC `wide-int.h` 里成片的
            // `T x = {...}` / `return {...}` 都走这条路)。
            //
            // 消歧只用既有真源 [`CppParser::is_known_type_name`]: 前缀**确实是个已知
            // 类型名**才接, 否则原样交给语句解析器去认块 —— 本站唯一的歧义点就是
            // 「表达式后面的 `{` 是初始化列表还是语句块」, 而 `if (x) {…}` /
            // `while (…)` / `switch (…)` 的 `{` 全都跟在 `)` 之后, 不经过这里。
            // `A a{7};` 这类**声明**的初始化由 declarator 解析自己处理 (那里前缀是
            // 变量名, 不是类型名), 因此也不会被本臂劫走。
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            ) {
                let braced_ty: Option<MangleType> = match &e {
                    CppExpr::Ident(n) => Some(n.clone()),
                    _ => None,
                }
                .and_then(|n| {
                    if self.is_known_type_name(&n) {
                        Some(MangleType::Class(n))
                    } else {
                        None
                    }
                })
                .or_else(|| match &e {
                    CppExpr::TemplateIdent { name, args } => Some(MangleType::Template {
                        name: name.clone(),
                        args: args.clone(),
                    }),
                    _ => None,
                });
                if let Some(ty) = braced_ty {
                    // 已经在 `{` 上, `parse_init_list` 自己吃花括号与尾随逗号。
                    let list = self.parse_init_list()?;
                    let elems = match list {
                        CppExpr::InitList(v) => v,
                        other => vec![other],
                    };
                    e = CppExpr::TypedInitList { ty, elems };
                    continue;
                }
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                }))
            ) {
                self.bump();
                // M18: 检测多维下标 `obj[i, j, k]`
                let mut indices = vec![self.parse_expr()?];
                while matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    indices.push(self.parse_expr()?);
                }
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        "]",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                if indices.len() == 1 {
                    e = CppExpr::BinOp(BinOpKind::Index, Box::new(e), Box::new(indices.remove(0)));
                } else {
                    e = CppExpr::MultiIndex(Box::new(e), indices);
                }
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Dot,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::DotStar,
                    ..
                }))
            ) {
                // M17.0: `.*` 成员指针访问 (区别于 `.` 成员访问)
                // P2.1: 接受 lexer 产生的 `DotStar` 单 token 以及
                // 手动合成的 `Dot` + `Star` (老路径).
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::DotStar,
                        ..
                    }))
                ) {
                    self.bump();
                    let m = self.expect_ident()?;
                    e = CppExpr::MemberStar(Box::new(e), m);
                } else {
                    self.bump();
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Star,
                            ..
                        }))
                    ) {
                        self.bump();
                        let m = self.expect_ident()?;
                        e = CppExpr::MemberStar(Box::new(e), m);
                    } else {
                        let m = self.expect_ident()?;
                        e = CppExpr::Member(Box::new(e), m);
                    }
                }
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Arrow,
                    ..
                }))
            ) {
                self.bump();
                // M17.0: `->*` 成员指针访问
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                ) {
                    self.bump();
                    let m = self.expect_ident()?;
                    e = CppExpr::PtrMemberStar(Box::new(e), m);
                } else {
                    let m = self.expect_ident()?;
                    e = CppExpr::PtrMember(Box::new(e), m);
                }
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::PlusPlus,
                    ..
                }))
            ) {
                self.bump();
                e = CppExpr::UnaryOp(UnaryOpKind::PostInc, Box::new(e));
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::MinusMinus,
                    ..
                }))
            ) {
                self.bump();
                e = CppExpr::UnaryOp(UnaryOpKind::PostDec, Box::new(e));
                continue;
            }
            break;
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<CppExpr, CppParseError> {
        // D55: 上下文关键字 `module` / `import` 在操作数位置按标识符回收
        // (理由、不含 `export` 的原因与安全性论证见 [`Self::contextual_kw_as_ident`])。
        if let Some(name) = self.contextual_kw_as_ident() {
            self.bump();
            return Ok(CppExpr::Ident(self.apply_block_rename(name)));
        }
        if self.at(CppKw::This) {
            self.bump();
            return Ok(CppExpr::This);
        }
        if self.at(CppKw::True) {
            self.bump();
            return Ok(CppExpr::IntLit(1));
        }
        if self.at(CppKw::False) {
            self.bump();
            return Ok(CppExpr::IntLit(0));
        }
        if self.at(CppKw::Nullptr) {
            self.bump();
            return Ok(CppExpr::IntLit(0));
        }
        if self.at(CppKw::New) {
            return self.parse_new();
        }
        if self.at(CppKw::Delete) {
            self.bump();
            // M17.0: `delete[] p` 数组释放
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBracket,
                    ..
                }))
            ) {
                self.bump();
                if !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }))
                ) {
                    return Err(CppParseError::Unexpected(
                        "]",
                        format!("{:?}", self.peek),
                        self.span(),
                    ));
                }
                self.bump();
                let p = self.parse_expr()?;
                return Ok(CppExpr::DeleteArr(Box::new(p)));
            }
            let p = self.parse_expr()?;
            return Ok(CppExpr::Delete(Box::new(p)));
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Number,
            text,
            ..
        })) = &self.peek
        {
            // M26.1: 区分浮点字面量与整数字面量; 整数支持 0x/0b/0o 前缀与
            // u/l/ll 等后缀 (之前 text.parse::<i64>() 只支持十进制, 其余全变 0).
            // 整/浮分类走 const_text 真源 (见 [`crate::cpp::const_text::is_floating_literal_text`])
            if crate::cpp::const_text::is_floating_literal_text(text) {
                let t = text.clone();
                self.bump();
                return Ok(CppExpr::FloatLit(t));
            }
            let lit_text = text.clone();
            // 真源解不出整数文本 = 分类/词法不一致, 必须**可见** (D61): 旧形状是
            // `parse_int_text(..)` 里 `unwrap_or(0)`, 把任何数字缺陷都伪装成一次成功编译。
            let Some(v) = parse_int_text(&lit_text) else {
                return Err(CppParseError::Unexpected(
                    "malformed integer literal",
                    lit_text,
                    self.span(),
                ));
            };
            self.bump();
            return Ok(int_literal_expr(&lit_text, v));
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::StringLit,
            text,
            ..
        })) = &self.peek
        {
            // 字符串字面量 (拼接支持)
            let mut parts = vec![strip_quotes(text)];
            self.bump();
            while let Some(CppTok::C(Tok {
                kind: TokKind::StringLit,
                text,
                ..
            })) = &self.peek
            {
                parts.push(strip_quotes(text));
                self.bump();
            }
            if parts.len() == 1 {
                return Ok(CppExpr::StrLit(parts.remove(0)));
            }
            return Ok(CppExpr::StrConcat(parts));
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::CharLit,
            text,
            ..
        })) = &self.peek
        {
            let s = strip_quotes(text);
            self.bump();
            // M26.1: 支持转义字符 (\n \t \\ \' \" \0 \xNN 等), 之前只取首个字符.
            let v = char_lit_value(&s);
            return Ok(CppExpr::IntLit(v));
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::LParen,
            ..
        })) = &self.peek
        {
            // M11 stdlib: 区分 C 风格转换 `(T)expr` 与括号表达式 `(expr)`.
            // 先保存 lexer 状态 + 当前 LParen token, 尝试解析类型, 如果类型后是 `)` 则认为是转换.
            // 否则回退为括号表达式.
            // 但: 若 `(` 后第一个 token 是 `!` / 字面量 / ident-with-following-EqEq 等
            // 表达式标志, 直接走括号表达式, 避免误把 `!(p == "/tmp")` 当成 cast.
            let lparen = self.peek.clone();
            let nxt = self.peek_token_at(1);
            // D44: GCC 语句表达式 `({ 语句序列 })`。必须放在 cast 检测**之前**:
            // `struct` 一类 token 会被 `parse_mangle_type` 认成类型, 旧行为是先
            // 当 cast 试一遍再回退, 而回退后 `parse_comma_expr` 撞 `{` 仍失败。
            // 窄门控保证 `f({})` / `v({1,2})` 这类初始化列表作实参不进本分支。
            if self.at_gnu_stmt_expr() {
                return self.parse_stmt_expr();
            }
            let starts_with_expr_token = matches!(
                nxt,
                Some(CppTok::C(Tok {
                    kind: TokKind::Not,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Number,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::StringLit,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::CharLit,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Minus,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Plus,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Tilde,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::Amp,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::PlusPlus,
                    ..
                })) | Some(CppTok::C(Tok {
                    kind: TokKind::MinusMinus,
                    ..
                })) | Some(CppTok::Kw(CppKw::This, _))
                    | Some(CppTok::Kw(CppKw::True, _))
                    | Some(CppTok::Kw(CppKw::False, _))
                    | Some(CppTok::Kw(CppKw::Nullptr, _))
            );
            // 消歧补充: `(` 后紧跟**裸标识符**且该名字不是已知类型名时, 这个
            // `( ident ... )` 只可能是括号表达式 —— C 风格转换 `(T)e` 要求括号里
            // 是 type-id。旧代码无条件 `parse_mangle_type`, 会把值名 (局部/形参/
            // 全局/成员变量, 如 `int y = (x);` 里的 `x`、libcpp rich-location.h 的
            // `4 * (m_alloc)`) 当成类型 `Class("x")`, 于是把整条语句解析成
            // 「cast 到未知类型且缺操作数」, 冒泡到语句级容错降级成 OpaqueStmt。
            // 与 `typeid` 的同形消歧 ([`Self::typeid_arg_is_type_id`]) 同构:
            // 裸 Ident 非已知类型名即判为表达式。内置说明符 / `const` / `struct X`
            // / 已知类型名 (含模板形参 `T`) 等首 token 不落入此分支, cast 检测不变。
            let value_ident_name: Option<String> = match &nxt {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) => Some(text.to_string()),
                _ => None,
            };
            let starts_with_value_ident = match &value_ident_name {
                Some(n) => !self.is_known_type_name(n),
                None => false,
            };
            let mut did_cast_detection = false;
            if !starts_with_expr_token && !starts_with_value_ident {
                did_cast_detection = true;
                let saved = self.lex.clone();
                self.bump();
                match self.parse_mangle_type() {
                    Ok(ty) => {
                        if matches!(
                            &self.peek,
                            Some(CppTok::C(Tok {
                                kind: TokKind::RParen,
                                ..
                            }))
                        ) {
                            // 确认是 C 风格转换
                            self.bump(); // 吞 `)`
                            let e = self.parse_unary()?;
                            return Ok(CppExpr::Cast(ty, Box::new(e)));
                        }
                        // 不是转换, 恢复 lexer 状态, 重新解析为括号表达式
                        self.lex = saved;
                        self.peek = lparen.clone();
                    },
                    Err(_) => {
                        // 解析类型失败, 恢复 lexer 状态
                        self.lex = saved;
                        self.peek = lparen.clone();
                    },
                }
            }
            // 普通括号表达式
            // 若已经做过 cast 检测, self.peek 已是 LParen, bump 一下吞掉它
            // 否则直接 bump 吞 LParen
            if !did_cast_detection {
                self.bump(); // 吞 `(`
            } else {
                // cast 检测恢复后 self.peek = LParen, 这里 bump 一下
                self.bump();
            }
            // [expr.comma]/1: 括号里的 `,` 是**逗号运算符**而不是分隔符
            // (括号自己就构成了一个序列点边界), 所以括号表达式必须按
            // comma-expression 解析: `x = (a, b);` / `n += (a < b, c > d);`
            // / `return (a, b) ? 1 : 0;` 都是合法 C++, 早前只走 `parse_expr`
            // 会让整个语句解析失败并降级成 OpaqueStmt。
            let e = self.parse_comma_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            return Ok(e);
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::LBrace,
            ..
        })) = &self.peek
        {
            // M10+: 大括号初始化列表 `{1, 2, 3}` (initializer_list)
            return self.parse_init_list();
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::LBracket,
            ..
        })) = &self.peek
        {
            // Lambda
            return self.parse_lambda();
        }
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &self.peek.clone()
        {
            // qualified name?
            if matches!(&self.peek_token_at(1), Some(CppTok::ColonColon(_))) {
                // M29: 模板实例 typedef 别名 `alias::member` -> TplStaticAccess
                if let Some(CppTok::C(Tok { text, .. })) = &self.peek {
                    if let Some((tname, targs)) = self.typedef_alias.get(text).cloned() {
                        self.bump(); // alias
                        self.bump(); // ::
                        let member = self.expect_ident()?;
                        return Ok(CppExpr::TplStaticAccess {
                            name: tname,
                            args: targs,
                            member,
                        });
                    }
                }
                let parts = self.parse_qualified_name()?;
                // M30.1: 限定名 + 模板实参 + `::member`
                // (`std::conditional<true, T, F>::type` /
                // `std::is_trivially_destructible<char>::value`).
                // 此前 qualified 分支直接返回 QualifiedAccess, `<` 落到
                // 比较运算符导致整个表达式解析失败.
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Lt,
                        ..
                    }))
                ) && self.looks_like_template_args_after_lt(false)
                {
                    let last = parts.last().cloned().unwrap_or_default();
                    self.bump(); // 吞 `<`
                    // D196: 实参表循环改用 D169 的单一真源
                    // [`Self::parse_template_args_until_gt`]。手写副本曾漏掉
                    // `deferred_gt` 的排空检查, 于是 `>>::` 一律解析失败 (见下)。
                    let (targs, split_close) = self.parse_template_args_until_gt(1)?;
                    // 限定模板实例名后跟 `::`: 静态成员 / 枚举常量访问,
                    // 与裸名分支 (TplStaticAccess) 同构
                    // D196: `>>` 拆分后本层只吃了半个 `>`, 那个 `::` 属于外层模板 id。
                    if matches!(&self.peek, Some(CppTok::ColonColon(_))) && !split_close {
                        self.bump(); // ::
                        let member = self.expect_ident()?;
                        return Ok(self.static_access_through_alias_target(last, targs, member));
                    }
                    // 无 `::` 尾缀的限定模板实例表达式: 回退为 TemplateIdent
                    return Ok(CppExpr::TemplateIdent {
                        name: last,
                        args: targs,
                    });
                }
                if let Some(last) = parts.last().cloned() {
                    let path = qualified_path_without_global_marker(&parts);
                    return Ok(CppExpr::QualifiedAccess(path, last));
                }
            }
            let name = text.clone();
            self.bump();
            // 模板实例化: Name<...> (须与比较 a < b 区分)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(false)
            {
                // M26: 解析并保存显式模板实参 (供 lower 阶段实例化模板函数)
                self.bump(); // 吞 `<`
                             // D196: 实参表闭合统一走 [`Self::parse_template_args_until_gt`]
                             // (D169 起它是单一真源)。此前这里留了一份**手写副本**, 它只认
                             // 眼前的 `>` / `>>`, 忘了先排空内层 `>>` 拆分时记下的
                             // `deferred_gt` —— 于是 `traits<holder<int>>::s` 这种**未加空格**
                             // 的常见写法 (词法上 `>>` 是一个 Shr token, 同时闭合两层) 在
                             // 内层吃掉 `>>` 之后, 外层看到的就是 `::` 而不是 `>`, 直接
                             // `Unexpected(">", ColonColon)`; 整条声明被上层降级成
                             // `OpaqueDecl`, 于是 `static const int v = ...` 的**初值在 AST
                             // 里根本不存在** (`init: None`) —— 症状看起来像「常量折不出」,
                             // 真身在文法层。GCC `wide-int.h:835` 恰好写成 `> >::` (带空格)
                             // 才躲过这一枪, libstdc++ / GCC 其余源码里 `>>::` 遍地都是。
                let (targs, split_close) = self.parse_template_args_until_gt(1)?;
                // 模板实例名后跟 `::`: 静态成员 / 枚举常量访问
                // (`S1<int,int>::v`). 保留实参以便 lower 触发实例化.
                // D196: 同上 —— `traits<box<T>>::s` 的 `::s` 归 `traits<...>` 这一层,
                // 归内层就会把它读成 `traits<box<T>::s>` (意义完全不同的表达式)。
                if matches!(&self.peek, Some(CppTok::ColonColon(_))) && !split_close {
                    self.bump(); // ::
                    let member = self.expect_ident()?;
                    return Ok(self.static_access_through_alias_target(name, targs, member));
                }
                return Ok(CppExpr::TemplateIdent { name, args: targs });
            }
            return Ok(CppExpr::Ident(self.apply_block_rename(&name)));
        }
        // M11 stdlib: `::name` 全局作用域访问
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            let parts = self.parse_qualified_name()?;
            if let Some(last) = parts.last().cloned() {
                let path = qualified_path_without_global_marker(&parts);
                return Ok(CppExpr::QualifiedAccess(path, last));
            }
        }
        // 把 `auto` 当作类型占位 (M8: 不做实际类型推断)
        if let Some(CppTok::C(Tok {
            kind: TokKind::KwAuto,
            ..
        })) = &self.peek
        {
            self.bump();
            return Ok(CppExpr::Ident("auto".into()));
        }
        // D209: [expr.type.conv] 的**限定类型名**函数式转换 / 临时量构造 ——
        // `typename poly_int_fullness<sizeof... (Cs) >= N>::type ()`、
        // `typename C::int_type (v)`、`typename T::value_type{}`。
        //
        // 文法事实: 表达式**开头**能出现的 `typename` 只有这一种用途 ——
        // 它后面必须是一个 type-id ([expr.type.conv]/1), 而 `typename` 本身
        // 在该语境里只是**限定符**, 不改变被限定名字的任何语义。因此这里的
        // 正确做法就是把限定符吃掉, 把剩下的 qualified-id 交回**同一个**
        // `parse_primary` 真源: 它本来就产出 `TplStaticAccess{name,args,member}`
        // (`A<B>::type`) 或 `QualifiedAccess`(`ns::T`), 于是
        //   `typename A<B>::type (x)`  与  `A<B>::type (x)`
        // 在 AST 上必然同形 —— 写不写 `typename` 不可能是两条语义路径。
        // 后续的 `(args)` / `{args}` 由调用方 `parse_postfix_tail` 的既有
        // 循环接走, 变成 `Call(callee, args)`, 与 `S(7)` 走的完全同一条
        // [expr.type.conv]/2 路径 (语义侧的落点见 sema `Call` 的
        // `TplStaticAccess` 臂)。
        //
        // 此前表达式语境没有任何 `typename` 分支: 该形态直落终端
        // `Unsupported("expression")` → 语句/声明级容错整条降级。因为降级
        // 单位是**整条 out-of-class 构造器定义**, GCC `gcc/poly-int.h:446-464`
        // 的四只构造器全部消失, 顶层容错把 Opaque 负载报成**外层模板头**
        // `<unsigned int N, typename C>` —— 这就是 generator 25/26 与
        // gcc/cp、gcc/c 的共同首错 `unsupported opaque declaration:
        // <unsigned int N, typename C>`, 一条文本吃掉了一整个前端特性。
        //
        // 门控 (绝不静默): `typename` 后面不是 ident / `::` 时 (如
        // `typename int`、`typename (x)`) 不是合法 type-id, 保持硬错。
        if self.at(CppKw::Typename) {
            self.bump(); // 吃掉限定符本身
            let names_type = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) || matches!(&self.peek, Some(CppTok::ColonColon(_)));
            if !names_type {
                let got = format!("{:?}", self.peek);
                return Err(CppParseError::Unexpected(
                    "typename 后的 type-id",
                    got,
                    self.span(),
                ));
            }
            return self.parse_primary();
        }
        // D60: 函数式类型转换记法 `T(expr)` / 临时量默认初始化 `T()`
        // ([expr.type.conv])。当**单个**简单类型说明符关键字紧跟 `(` 时,
        // 其标量语义与 C 风格 `(T)expr` **完全同义**, 故复用既有
        // `CppExpr::Cast` 单一真源 (与 LParen cast 分支同构), 不新增贯穿
        // sema/lower/codegen 的变体。
        //
        // 门控精确性 (与 g++ 逐形态实测对齐):
        //   * 只允许「单词类型关键字 + 紧跟左括号」进入本分支; 多词基本类型
        //     说明符 (`unsigned long(x)` / `long long(x)` / `signed char(x)`)
        //     因第二个类型词不是 `(` 而落空, 直落到终端 Err —— 与 g++
        //     "expected primary-expression before …" 的拒绝一致。
        //   * 已知类型名 / typedef / 类名 (`myint(x)` / `S(7)`) 是 Ident 而非
        //     关键字, 由上面的 Ident 分支走既有 Call/构造路径, 不受此处影响。
        //   * 普通函数调用 `f(x)` 的 `f` 同样非类型关键字, 绝不误判为转换。
        //   * `auto` 已在上一分支截获, 与此处不冲突。
        //
        // 零回归论证: 单词标量类型关键字在 parse_primary 里此前无任何分支,
        // 紧跟 `(` 时必落终端 `Unsupported("expression")`; 本分支只把这一
        // 必然失败的形态变成成功, 不动任何已成功的路径。
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwBool
                    | TokKind::KwVoid
                    | TokKind::KwInt128
                    | TokKind::KwUInt128,
                ..
            }))
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            // 复用 C 风格转换的类型解析真源, 拿到归一后的标量 MangleType。
            let ty = self.parse_mangle_type()?;
            // parse_mangle_type 消费关键字后 peek 停在 `(` (它不认 `(`)。
            self.bump(); // 吞 `(`
                         // 实参列表: 与 Call 的顶层逗号分割同构 (parse_expr 不含逗号运算符)。
                         // 标量函数式转换至多 1 个实参; `>=2` 是非法形态, 保持干净拒绝。
            let mut args: Vec<CppExpr> = Vec::new();
            while !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                args.push(self.parse_expr()?);
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                }
            }
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump(); // 吞 `)`
            return match args.len() {
                // `T()` 值初始化: 标量零初始化, 等价于 Cast(ty, 0)。
                0 => Ok(CppExpr::Cast(ty, Box::new(CppExpr::IntLit(0)))),
                // `T(expr)` 标量转换: 与 `(T)expr` 同义。
                1 => {
                    let arg = args.into_iter().next().unwrap();
                    Ok(CppExpr::Cast(ty, Box::new(arg)))
                },
                // 非法形态 (`int(x, y)` 等): 保持与现状一致的干净拒绝, 不误吞。
                _ => Err(CppParseError::Unsupported(
                    "functional cast with multiple operands",
                    self.span(),
                )),
            };
        }
        Err(CppParseError::Unsupported("expression", self.span()))
    }

    /// 解析 lambda: [captures](params){ body }
    fn parse_lambda(&mut self) -> Result<CppExpr, CppParseError> {
        // 已经在 [
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("[", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        let mut captures = vec![];
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RBracket,
                ..
            }))
        ) {
            // 默认捕获 [&] / [=]
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Amp,
                    ..
                }))
            ) {
                self.bump();
                captures.push(Capture::ByRefAll);
            } else if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            ) {
                self.bump();
                captures.push(Capture::ByValAll);
            } else {
                loop {
                    if self.at(CppKw::This) {
                        self.bump();
                        captures.push(Capture::This);
                    } else if let Some(CppTok::C(Tok {
                        kind: TokKind::Amp, ..
                    })) = &self.peek
                    {
                        self.bump();
                        let n = self.expect_ident()?;
                        captures.push(Capture::ByRef(n));
                    } else if let Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        text,
                        ..
                    })) = &self.peek.clone()
                    {
                        let n = text.clone();
                        self.bump();
                        captures.push(Capture::ByVal(n));
                    }
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
        }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RBracket,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("]", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        // 形参列表 (可选)
        let params = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            self.parse_param_list()?
        } else {
            vec![]
        };
        // const 等限定
        self.skip_cv_qual();
        // body
        self.note_body_param_names(&params);
        let body = self.parse_body()?;
        let closure_name = format!("__lambda_{}", self.lambdas.len());
        let lam = LambdaExpr {
            captures,
            params,
            body,
            closure_name: closure_name.clone(),
        };
        self.lambdas.push(lam);
        Ok(CppExpr::Lambda(LambdaExpr {
            captures: self.lambdas.last().unwrap().captures.clone(),
            params: self.lambdas.last().unwrap().params.clone(),
            body: self.lambdas.last().unwrap().body.clone(),
            closure_name,
        }))
    }

    /// new 表达式中类型名: Ident (class) 或 C 类型关键字 (int/float/...) 或 char
    fn parse_new_type(&mut self) -> Result<String, CppParseError> {
        match self.bump() {
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => Ok(text),
            Some(CppTok::C(Tok {
                kind: TokKind::KwInt,
                ..
            })) => Ok("int".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwChar,
                ..
            })) => Ok("char".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwLong,
                ..
            })) => Ok("long".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwShort,
                ..
            })) => Ok("short".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwFloat,
                ..
            })) => Ok("float".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwDouble,
                ..
            })) => Ok("double".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwVoid,
                ..
            })) => Ok("void".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwBool,
                ..
            })) => Ok("bool".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwSigned,
                ..
            })) => Ok("int".to_string()),
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnsigned,
                ..
            })) => Ok("unsigned".to_string()),
            Some(CppTok::Kw(CppKw::Typename, _)) => {
                // 简化: typename 后面直接接 ident
                self.expect_ident()
            },
            Some(other) => {
                let got = format!("{:?}", other);
                Err(CppParseError::Unexpected("type-name", got, other.span()))
            },
            None => Err(CppParseError::Unexpected("type-name", "EOF".into(), self.span())),
        }
    }

    /// 解析 new T(args) 或 new T[](args)
    fn parse_new(&mut self) -> Result<CppExpr, CppParseError> {
        self.bump(); // new
                     // M17.0: placement new - `new (ptr) T(args)`
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            self.bump();
            let ptr = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            let ty = self.parse_new_type()?;
            let args = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                self.bump();
                let mut a = vec![];
                while !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    a.push(self.parse_expr()?);
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                }
                self.bump();
                a
            } else {
                vec![]
            };
            return Ok(CppExpr::PlacementNew {
                ptr: Box::new(ptr),
                ty,
                args,
            });
        }
        // 标准 new T(args) / new T[n] - T 可能是 class 名 (Ident) 或内建类型 (int/float/...)
        let ty = self.parse_new_type()?;
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            self.bump();
            let count = if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                self.parse_expr()?
            } else {
                CppExpr::IntLit(0)
            };
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "]",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // 可选的 ctor 调用 `new T[n]()`
            let _args = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            ) {
                self.bump();
                let mut a = vec![];
                while !matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                ) {
                    a.push(self.parse_expr()?);
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::Comma,
                            ..
                        }))
                    ) {
                        self.bump();
                    }
                }
                self.bump();
                a
            } else {
                vec![]
            };
            return Ok(CppExpr::NewArr {
                ty,
                count: Box::new(count),
            });
        }
        // 标准 new T(args)
        let args = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            self.bump();
            let mut a = vec![];
            while !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                a.push(self.parse_expr()?);
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                }
            }
            self.bump();
            a
        } else {
            vec![]
        };
        Ok(CppExpr::New(ty, args))
    }

    /// 解析大括号初始化列表 `{1, 2, 3}` (M10+: initializer_list)
    fn parse_init_list(&mut self) -> Result<CppExpr, CppParseError> {
        // 已经在 {
        self.bump();
        let mut elems = vec![];
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RBrace,
                ..
            }))
        ) {
            loop {
                elems.push(self.parse_expr()?);
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    // 允许尾随逗号: {1, 2, 3,}
                    if matches!(
                        &self.peek,
                        Some(CppTok::C(Tok {
                            kind: TokKind::RBrace,
                            ..
                        }))
                    ) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RBrace,
                ..
            }))
        ) {
            return Err(CppParseError::Unexpected("}", format!("{:?}", self.peek), self.span()));
        }
        self.bump();
        Ok(CppExpr::InitList(elems))
    }

    /// 跳过 const / override / final / noexcept / 0
    fn skip_cv_qual(&mut self) -> bool {
        let mut is_const = false;
        loop {
            let is = match &self.peek {
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) if text == "const" => {
                    is_const = true;
                    true
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::KwConst,
                    ..
                })) => {
                    is_const = true;
                    true
                },
                Some(CppTok::Kw(CppKw::Const, _)) => {
                    is_const = true;
                    true
                },
                _ => false,
            };
            if is {
                self.bump();
            } else {
                break;
            }
        }
        is_const
    }

    /// 跳过 override / final / noexcept / = 0 / 纯虚
    /// M17.0: 区分 override / final / noexcept 三种状态, 改返回元组.
    fn skip_specifiers(&mut self) -> SpecKinds {
        let mut kinds = SpecKinds::default();
        loop {
            if self.at(CppKw::Override) {
                self.bump();
                kinds.is_override = true;
                continue;
            }
            if self.at(CppKw::Final) {
                self.bump();
                kinds.is_final = true;
                continue;
            }
            if self.at(CppKw::Noexcept) {
                self.bump();
                kinds.is_noexcept = true;
                // 处理 noexcept(expr) 形式: 消耗括号表达式
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) {
                    self.bump();
                    let mut depth = 1i32;
                    while depth > 0 {
                        if let Some(t) = self.bump() {
                            if matches!(
                                t,
                                CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                })
                            ) {
                                depth += 1;
                            } else if matches!(
                                t,
                                CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                })
                            ) {
                                depth -= 1;
                            }
                        } else {
                            break;
                        }
                    }
                }
                continue;
            }
            // [except.spec]: 旧式动态异常规格 `throw()` / `throw(T, U)`（C++98 起、
            // C++11 弃用、C++17 移除，但 libstdc++ 头仍在用，如 `c++config.h` 的
            // `new_handler set_new_handler(new_handler) throw();`，随 libcpp
            // `errors.ii` 展开进真实语料）。与 `noexcept` 同属声明符后置修饰，
            // 唯本单一真源把它一并吐掉，使 free fn / member fn / 局部函数声明都
            // 不被降级。dcc IR 不建模异常规格（与属性/`abi_tag` 不进 codegen 的
            // 既有取舍一致），故此处**只消费尾缀、不回录语义**。语句级再抛出
            // `throw expr;` 由语句解析器处理、不经本后置位，故安全。
            if self.at(CppKw::Throw) {
                self.bump();
                // `throw(...)` 括号里的类型清单: 按平衡括号吐掉, 不解析其内容
                // (与上面 `noexcept(expr)` 分支同构的 token 跳越)。
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) {
                    self.bump();
                    let mut depth = 1i32;
                    while depth > 0 {
                        if let Some(t) = self.bump() {
                            if matches!(
                                t,
                                CppTok::C(Tok {
                                    kind: TokKind::LParen,
                                    ..
                                })
                            ) {
                                depth += 1;
                            } else if matches!(
                                t,
                                CppTok::C(Tok {
                                    kind: TokKind::RParen,
                                    ..
                                })
                            ) {
                                depth -= 1;
                            }
                        } else {
                            break;
                        }
                    }
                }
                continue;
            }
            // `= 0` / `= delete` / `= default` 尾缀: 交单一真源入口消化
            if self.take_deleted_or_pure_specifier(&mut kinds) {
                continue;
            }
            // [dcl.fct]: 属性序列可以插在任何后置修饰之后、也之间 ——
            // glibc++ 大量写 `void terminate() noexcept __attribute__((__noreturn__));`
            // 与 `[[...]]` 后置形式; 本单一真源把尾缀属性一并循环消化,
            // 避免每个调用方 (free fn / member fn / ctor / dtor / 局部函数声明)
            // 各自记得补 skip_gnu_suffixes 导致不一致。
            let before = self.lex.pos;
            self.skip_gnu_suffixes();
            // C++11 `[[...]]` 后置形式 (不包含未展开宏 `IDENT(args)`，那
            // 会在当前函数尾缀位置与下一个声明的起点同形, 只在 namespace /
            // linkage-spec 前缀位置才安全)。
            if self.at_tok(TokKind::LBracket)
                && matches!(
                    self.peek_token_at(1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    }))
                )
            {
                self.bump(); // [
                self.bump(); // [
                let mut depth = 2i32;
                while depth > 0 {
                    match &self.peek {
                        Some(CppTok::C(Tok { kind, .. })) => {
                            match kind {
                                TokKind::LBracket => depth += 1,
                                TokKind::RBracket => depth -= 1,
                                _ => {},
                            }
                            self.bump();
                        },
                        Some(_) => {
                            self.bump();
                        },
                        None => break,
                    }
                }
            }
            if self.lex.pos != before {
                continue;
            }
            break;
        }
        kinds
    }

    /// 识别并消费函数声明尾缀 `= 0` (纯虚) / `= delete` (删除) /
    /// `= default` (默认化), 命中时把对应标记写进 `kinds`。
    ///
    /// 未命中时**不消耗任何 token** (先前瞻后 bump)。
    ///
    /// 旧实现只吃 `=`、把 `delete` / `default` 留在 token 流里, 于是
    /// `X(const X&) = delete;` 的结尾 token 撞上后面的 `parse_body()` 而失败,
    /// 整条成员声明 (连同它之后的所有成员) 被顶层容错降级成 `CppDecl::Opaque`
    /// —— 实测 `<ranges>` 头里四个 view 类的拷贝构造/拷贝赋值全部静默消失。
    fn take_deleted_or_pure_specifier(&mut self, kinds: &mut SpecKinds) -> bool {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            return false;
        }
        // `=` 后面那个 token 必须是 `0` / `delete` / `default`; 否则不是本形态
        // (例如变量初始化 `int arr[4] = {0};` 的那个 `=`)。
        let (pure, deleted, defaulted) = match self.peek_token_at(1) {
            Some(CppTok::C(Tok {
                kind: TokKind::Number,
                text,
                ..
            })) => (text == "0", false, false),
            Some(CppTok::C(Tok {
                kind: TokKind::KwDefault,
                ..
            })) => (false, false, true),
            Some(CppTok::Kw(CppKw::Delete, _)) => (false, true, false),
            // lexer 不把 delete/default 收成关键字时走 Ident 分支
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => (false, text == "delete", text == "default"),
            _ => return false,
        };
        if !(pure || deleted || defaulted) {
            return false;
        }
        self.bump(); // =
        self.bump(); // 0 / delete / default
        kinds.is_pure_virtual |= pure;
        kinds.is_deleted |= deleted;
        kinds.is_defaulted |= defaulted;
        true
    }

    /// 声明形态 (无函数体) 的收尾: 后面有 `;` 就吃掉。
    fn consume_decl_semicolon(&mut self) {
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
    }

    /// M9: 判断当前位置是否是局部变量声明
    /// 形式: `Type name;` / `Type name = init;` / `Type name(args);`
    /// 要求: 第一段是类型关键字 / auto / 用户自定义类型 ident (允许 const/volatile
    ///      限定, char/short/int/long 等类型说明符, * 与 & 修饰), 后面跟 ident
    ///      作为变量名, 再跟 `;` `=` 或 `(`.
    /// 用户自定义类型 ident 不能是 C/C++ 关键字或保留字 (避免与 `if (...)` 冲突).
    /// M10+: 支持 `static Type name = init;` 静态局部变量
    /// M11: 支持多 token 类型如 `const char* p = ...;` 与 `ostream& r = ...;`
    /// 同时识别 C++ 关键字 (CppTok::Kw: const, volatile, static) 和 C 关键字
    /// (CppTok::C: int, char, void 等).
    /// M26: 从 token 索引 i 起跳过 `ident<...>` 模板实参.
    /// 返回模板实参后的索引; 该处不是模板实参时返回 None.
    ///
    /// M53: 「`<` 是模板实参还是小于号」的判定**单一真源** = 已知类型名集合
    /// (`type_names`, 与 `typeid` / `sizeof` 的消歧共用一条渠道, [basic.type.ident]):
    /// `wrap<int> x{5};` 里 `wrap` 已在集合内 → 模板实参; 而 `a < b` 里的 `a`
    /// 只是变量. 名字**不**在集合内时不能反向判否 —— 类型名可能来自 `import`
    /// 的模块片段或未展开进 `self.src` 的头 (如 `std::coroutine_handle<P> h;`),
    /// 因此退回尖括号平衡扫描.
    fn skip_template_args_at(&mut self, i: usize) -> Option<usize> {
        if !matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Lt,
                ..
            }))
        ) {
            return Some(i);
        }
        let before_lt = i.checked_sub(1).and_then(|j| self.peek_token_at(j));
        let mut known_type = false;
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            text,
            ..
        })) = &before_lt
        {
            let name = text.clone();
            known_type = self.is_known_type_name(&name);
        }
        let end = self.balanced_template_args_end(i)?;
        if known_type {
            return Some(end);
        }
        // 未知名字 + 不平衡 → 是小于号; 未知名字 + 平衡但括号内不是
        // 「像类型的 token」也按表达式处理 (`a < b + c > d;` 不是声明).
        if self.template_args_content_is_type_like(i, end) {
            Some(end)
        } else {
            None
        }
    }

    /// `i`..`end` (不含) 之间的模板实参内容是否全由类型样 token 构成
    /// (标识符 / `::` / 内置类型关键字 / `*` `&` `,` / 字面量 / 嵌套括号).
    fn template_args_content_is_type_like(&self, i: usize, end: usize) -> bool {
        let mut j = i + 1;
        while j < end.saturating_sub(1) {
            match &self.peek_token_at(j) {
                Some(CppTok::C(Tok {
                    kind:
                        TokKind::Ident
                        | TokKind::Number
                        | TokKind::CharLit
                        | TokKind::Star
                        | TokKind::Amp
                        | TokKind::Comma
                        | TokKind::Lt
                        | TokKind::Gt
                        | TokKind::Shr,
                    ..
                }))
                | Some(CppTok::ColonColon(_)) => {},
                Some(CppTok::C(t))
                    if matches!(
                        t.kind,
                        TokKind::KwInt
                            | TokKind::KwChar
                            | TokKind::KwShort
                            | TokKind::KwLong
                            | TokKind::KwFloat
                            | TokKind::KwDouble
                            | TokKind::KwSigned
                            | TokKind::KwUnsigned
                            | TokKind::KwBool
                            | TokKind::KwVoid
                            // GCC 扩展 128 位整型: 这里漏掉会让整个「类型词序列」
                            // 判定 return false, 于是 `__int128 x = 1;` 连「是声明」
                            // 都不算, 整条语句降级成 OpaqueStmt。
                            | TokKind::KwInt128
                            | TokKind::KwUInt128
                            | TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwStruct
                            | TokKind::KwUnion
                            | TokKind::KwEnum
                    ) => {},
                Some(CppTok::Kw(CppKw::Const | CppKw::Volatile | CppKw::Typename, _)) => {},
                _ => return false,
            }
            j += 1;
        }
        true
    }

    /// 尖括号平衡扫描: `i` 处是 `<`, 返回闭合 `>` 之后的索引; 不平衡 → None.
    ///
    /// M53: 括号/方括号**嵌套内部**的 `)` / `;` 不是语句终结符: 非类型实参
    /// 可以是一个括起来的常量表达式 (`S<(2 + 5)> s;`), 那个 `)` 属于
    /// `(` 的配对. 与 [`CppParser::looks_like_template_args_after_lt`] 同一规则,
    /// 两处都是 [basic.type.ident] 的 `<` 消歧真源.
    fn balanced_template_args_end(&self, mut i: usize) -> Option<usize> {
        let mut depth: i32 = 1;
        let mut paren: i32 = 0;
        i += 1;
        loop {
            match self.peek_token_at(i) {
                None => return None,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt, ..
                })) if paren == 0 => {
                    depth += 1;
                    i += 1;
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt, ..
                })) if paren == 0 => {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        return Some(i);
                    }
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::Shr, ..
                })) if paren == 0 => {
                    // `>>` 视作两层 `>`
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        return Some(i);
                    }
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen | TokKind::LBracket,
                    ..
                })) => {
                    paren += 1;
                    i += 1;
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen | TokKind::RBracket,
                    ..
                })) if paren > 0 => {
                    paren -= 1;
                    i += 1;
                },
                // 语句/表达式终结符在未闭合时出现: 视为比较表达式
                Some(CppTok::C(Tok {
                    kind:
                        TokKind::Semi
                        | TokKind::RParen
                        | TokKind::LBrace
                        | TokKind::RBrace
                        | TokKind::Assign
                        | TokKind::Question
                        | TokKind::Colon,
                    ..
                })) if depth == 1 && paren == 0 => return None,
                _ => {
                    i += 1;
                },
            }
        }
    }

    /// 局部变量声明探测: `Type name;` / `Type name = expr;` / `Type name{...};` 等
    /// 语句位置的「这是一条局部变量声明吗」判据 ([dcl.dcls] 的 simple-declaration)。
    ///
    /// `colon_after_name` = D203: 名字后面允许 `:` —— 只在
    /// for-range-declaration 那个语法位置为真 (见
    /// [`Self::is_for_range_declaration_start`])。其余调用点传 `false`, 行为逐字不变。
    fn is_local_var_decl_start_impl(&mut self, colon_after_name: bool) -> bool {
        let mut i = 0;
        // 第一个类型说明符是否是内置类型关键字 (决定能否跟数组声明符)
        let mut first_is_builtin = false;
        // M53: 第一个类型说明符是否命中已知类型名集合 (决定能否跟花括号初始化符:
        // `Foo bar{1};` 只在 `Foo` 确为类型时才是声明, 否则是 `Foo{1}` 函数式转换)
        let mut first_is_known_type = false;
        let mut first_is_deduced = false;
        // 第一个类型说明符是否是 tag 关键字 (`struct`/`union`/`enum`)。tag 关键字开头
        // 的词法上**不可能**是表达式, 因此它与内置类型同样可以无歧义地
        // 允许数组声明符 / 花括号初始化符 (`struct S arr[3];` / `union U u{1};`)。
        let mut first_is_tag_spec = false;
        // 跳过 static
        let is_static = self.at(CppKw::Static);
        if is_static {
            i += 1;
        }
        // D216: `extern` 同样是 decl-specifier-seq 的一元 ([dcl.stor.spec]/1)。
        // 不跳过它, 下面的「类型 + 名」形状判断就从 `extern` 这个词开始, 于是
        // 块作用域的 `extern T a[N];` 被判成**不是声明** → 落进表达式路径 →
        // 整条语句连同其后一条一起降级 OpaqueStmt (insn-modes-inline.h:18 的
        // `mode_size_inline` 即此, 展开进几乎每一个 gcc TU)。
        if matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::KwExtern,
                ..
            }))
        ) {
            i += 1;
        }
        // C++20: `constexpr` / `constinit` / `consteval` 是声明说明符而非类型的一部分,
        // 与全局路径 parse_decl 的处理保持一致 (降级时剥离), 否则局部
        // `constexpr int x = 1;` 会被误判为非声明语句.
        while matches!(
            self.peek_token_at(i),
            Some(CppTok::Kw(CppKw::Constexpr | CppKw::Constinit | CppKw::Consteval, _))
        ) {
            i += 1;
        }
        // 跳过 const/volatile 限定符
        while self.is_qualifier_at(i) {
            i += 1;
        }
        // M18.0: 支持限定名 `std::duration` / `::foo` 作为类型.
        // 检测两种形式:
        //   1) `::ident[::ident]*`  (全局作用域开头)
        //   2) `ident::ident[::ident]*`  (命名空间)
        let starts_with_qualified_name =
            if matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
                true
            } else if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            })) = self.peek_token_at(i)
            {
                // ident :: 形式: 必须是 ident :: ident 才算
                matches!(self.peek_token_at(i + 1), Some(CppTok::ColonColon(_)))
                    && matches!(
                        self.peek_token_at(i + 2),
                        Some(CppTok::C(Tok {
                            kind: TokKind::Ident,
                            ..
                        }))
                    )
            } else {
                false
            };
        if starts_with_qualified_name {
            if matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
                i += 1;
            }
            // 跳过第一个 ident
            if !matches!(
                self.peek_token_at(i),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                return false;
            }
            i += 1;
            // 继续吞 ::ident
            while matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
                i += 1;
                if !matches!(
                    self.peek_token_at(i),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    }))
                ) {
                    return false;
                }
                i += 1;
            }
            // M26: 限定名后的模板实参 `std::vector<int>`:
            // 跳过 `<...>` 尖括号
            if let Some(after) = self.skip_template_args_at(i) {
                i = after;
            }
        } else {
            // 第一个类型说明符
            let first = self.peek_token_at(i);
            if !self.is_type_specifier(first.as_ref()) {
                return false;
            }
            // M53: 用户类型名 (`wrap<int> x{5};`) 要认出 `wrap` 是已知类型名,
            // 与 `typeid` / `sizeof` 共用 `type_names` 单一真源.
            if let Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) = first.as_ref()
            {
                let name = text.clone();
                first_is_known_type = self.is_known_type_name(&name);
            }
            // `auto` / `decltype(...)` 后的 `{` 也是初始化符 (`auto x{5};`)
            first_is_deduced = matches!(
                first,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwAuto,
                    ..
                }))
            ) || matches!(first, Some(CppTok::Kw(CppKw::Decltype, _)));
            // 内置类型关键字 (int/char/...) 开头的声明, 后面允许出现数组
            // 声明符 `[N]`. 用户类型 (Ident) 开头时不放行: `a[0] = x;`
            // 这种下标赋值语句与 `T a[N];` 在只看前几个 token 时无法区分,
            // 因此只对不可能与表达式混淆的内置类型开绿灯.
            first_is_builtin = matches!(
                first.as_ref(),
                Some(CppTok::C(Tok {
                    kind: TokKind::KwInt
                        | TokKind::KwChar
                        | TokKind::KwShort
                        | TokKind::KwLong
                        | TokKind::KwFloat
                        | TokKind::KwDouble
                        | TokKind::KwSigned
                        | TokKind::KwUnsigned
                        | TokKind::KwBool
                        | TokKind::KwVoid
                        // GCC 扩展的 128 位整型: 漏掉时 `__int128 x = 1;` 不会被
                        // 认成局部变量声明, 整条语句降级成 OpaqueStmt。
                        | TokKind::KwInt128
                        | TokKind::KwUInt128,
                    ..
                }))
            );
            i += 1;
            // [dcl.type.elab]: **elaborated type specifier** 是「tag 关键字 + 类型名」
            // 两个 token (`struct S x;` / `union U u;` / `enum E e;` /
            // `struct ::ns::T *p;`)。tag 关键字本身不是类型, 必须把紧跟的 tag 名
            // 一并计入类型部分, 否则 tag 名会被当成变量名, 真正的变量名 (`x`) 落在
            // 「名字后必须是 `;`/`=`/`(`」的检查上直接失败 —— 局部 `struct S x;`
            // 因此整条语句降级成 OpaqueStmt (C 代码编成 C++ 时极其常见:
            // `struct stat st;` / `union {…} u;` / `enum kind k;`)。
            // `class Tag *p;` 里的 `class` 是 CppKw::Class (非 TokKind), 与
            // struct/union/enum 同为 elaborated type specifier 的 tag 关键字,
            // 必须一并计入类型部分并吞掉后面的 tag 名 —— 否则 `class` 开头的
            // 局部声明整条降级成 OpaqueStmt (D17/D18 同源, 成员侧已修, 语句侧补齐)。
            if matches!(
                first.as_ref(),
                Some(CppTok::C(Tok {
                    kind: TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum,
                    ..
                }))
            ) || matches!(first.as_ref(), Some(CppTok::Kw(CppKw::Class, _)))
            {
                first_is_tag_spec = true;
                // `enum class X` / `enum struct X`: scoped enum 的 `class` 也是类型一部分
                // (首词为 CppKw::Class 时此处 peek 是 tag 名 Ident, 不会误吞)
                if matches!(self.peek_token_at(i), Some(CppTok::Kw(CppKw::Class, _))) {
                    i += 1;
                }
                if matches!(
                    self.peek_token_at(i),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    }))
                ) {
                    i += 1;
                }
            }
            // D43: tag 名后紧跟 `{` 是「内联定义 + 尾随实例」形态 (`enum {A,B} x;` /
            // `union {..} u;`)。花括号体必须整块跳过后才看得到尾随的实例名 —— 不跳
            // 则名字检查撞在 `{` 上, 判据回 false, 整条语句降级成 OpaqueStmt。
            if let Some(after_brace) = self.skip_braced_body_at(i) {
                i = after_brace;
            }
            // M26: 模板实例化类型 `Holder<int>` / `Holder<Holder<int>>`:
            // 类型名后紧跟 `<` 且尖括号平衡 → 跳过模板实参
            if let Some(after) = self.skip_template_args_at(i) {
                i = after;
            } else {
                // 不平衡: 是表达式 (如 `a < b`) 而非声明
                return false;
            }
            // M17.0: `decltype(expr)` 整体作为一个类型说明符
            // 需要跳过 `(` expr `)` (含 auto 占位 + 嵌套括号) 才能继续看下一段类型
            if matches!(first, Some(CppTok::Kw(CppKw::Decltype, _))) {
                // 必须是 (
                if !matches!(
                    self.peek_token_at(i),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                ) {
                    return false;
                }
                i += 1;
                // 跳过 expr, 平衡括号 (含嵌套)
                let mut depth: i32 = 1;
                while depth > 0 {
                    match self.peek_token_at(i) {
                        Some(CppTok::C(Tok {
                            kind: TokKind::LParen,
                            ..
                        })) => {
                            depth += 1;
                            i += 1;
                        },
                        Some(CppTok::C(Tok {
                            kind: TokKind::RParen,
                            ..
                        })) => {
                            depth -= 1;
                            i += 1;
                        },
                        None => return false,
                        _ => {
                            i += 1;
                        },
                    }
                }
            }
        }
        // M30: `Tpl<Args>::member` 类型 (模板类内 typedef 成员):
        // 模板实参后可拖 `::member`, 同样属于类型部分
        // (两个分支共享: qualified 与裸 Ident + 模板实参)
        while matches!(self.peek_token_at(i), Some(CppTok::ColonColon(_))) {
            if !matches!(
                self.peek_token_at(i + 1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                }))
            ) {
                break;
            }
            i += 2;
        }
        // 允许 multi-token 类型: long long, short int, unsigned char, signed int 等
        // 只要下一个 token 是另一个类型说明符 (char/short/long/int/float/double/signed/unsigned)
        // 或后置限定 (const/volatile) 或指针/引用, 就继续
        loop {
            if self.is_qualifier_at(i) {
                i += 1;
                continue;
            }
            if self.is_extra_type_spec_at(i) {
                i += 1;
                continue;
            }
            break;
        }
        // 「类型说明符来源明确」= 内置关键字 / tag / 已知类型名 / `auto`|`decltype` /
        // 限定名。原来只在末尾的 `,` 放行上用到它, D203 起 `&&` 声明符层的放行也用
        // 同一判据 —— 两处必须是**同一个**条件, 否则「看起来像声明」与「按声明解析」
        // 会分叉。变量在声明符层循环之前就已定妥 (五个 flag 都在类型段里设置)。
        let type_is_identifiable = first_is_builtin
            || first_is_tag_spec
            || first_is_known_type
            || first_is_deduced
            || starts_with_qualified_name;
        // * 或 & 修饰 (允许交错 const/volatile)
        loop {
            while self.is_qualifier_at(i) {
                i += 1;
            }
            if self.is_star_amp_at(i) {
                i += 1;
                continue;
            }
            // D203: for-range-declaration 位置的 `&&` (`auto &&x :` / `T &&v :`)。
            // 只在类型说明符来源明确时放行, 因为 [`Self::is_type_specifier`] 对任何
            // 非保留字 Ident 都放行 —— 不设这道闸的话 `flag && other;` 这类表达式
            // 语句会被误认成声明 (见 [`Self::for_range_decl_depth`] 的同一理由)。
            if type_is_identifiable
                && matches!(
                    self.peek_token_at(i),
                    Some(CppTok::C(Tok {
                        kind: TokKind::AndAnd,
                        ..
                    }))
                )
            {
                i += 1;
                continue;
            }
            break;
        }
        // 括号包裹的声明符 `T (*name)(params)` —— 名字落在括号**里面**, 上面那圈
        // 「类型后的 `*`/`&`」消化不到它, 于是第 i 个 token 是 `(` 而不是 Ident,
        // 判据回 false → 语句走表达式路径 → 整条局部声明降级成 OpaqueStmt。
        // (全局作用域同一形状由 `parse_global_fnptr_decl` 处理, 这里是语句侧补齐。)
        // 只放行能被 `try_parse_paren_fnptr_declarator` 完整解析的精确形状
        // `(` `*`+ 名字 `)` `(`; 不带参数表的括号指针 (`T (*p) = &x;`) 继续走
        // 原路径, 免得把今天还能当表达式处理的语句抢进来。
        if matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            let mut j = i + 1;
            let mut stars = 0usize;
            loop {
                if self.is_qualifier_at(j) {
                    j += 1;
                    continue;
                }
                if matches!(
                    self.peek_token_at(j),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star,
                        ..
                    }))
                ) {
                    j += 1;
                    stars += 1;
                    continue;
                }
                break;
            }
            return stars > 0
                && matches!(
                    self.peek_token_at(j),
                    Some(CppTok::C(Tok {
                        kind: TokKind::Ident,
                        ..
                    }))
                )
                && matches!(
                    self.peek_token_at(j + 1),
                    Some(CppTok::C(Tok {
                        kind: TokKind::RParen,
                        ..
                    }))
                )
                && matches!(
                    self.peek_token_at(j + 2),
                    Some(CppTok::C(Tok {
                        kind: TokKind::LParen,
                        ..
                    }))
                );
        }
        // 此时第 i 个 token 应是变量名 (ident)
        let name_tok = self.peek_token_at(i);
        if !matches!(
            name_tok,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                ..
            }))
        ) {
            return false;
        }
        // 第 i+1 个 token 必须是 `;` `=` `(` `{` 之一; 内置类型开头时还允许
        // `[` (数组声明 `int name[N];`, 由 parse_local_var_decl 处理).
        // M53: `{` (列表初始化 `T name{v};`) 只对「类型说明符来源明确」的声明
        // 放行 —— 内置关键字 / 已知类型名 / 限定名 / `auto`, 因为 `Foo{1,2};`
        // 这种函数式转换表达式与 `Foo f{1,2};` 只差一个名字 token.
        let after_name = self.peek_token_at(i + 1);
        let is_lparen_or_semi_or_assign = matches!(
            after_name,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            })) | Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            })) | Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        );
        if is_lparen_or_semi_or_assign {
            return true;
        }
        // D203: for-range-declaration 的收尾是 `:` 而不是 `;` ([stmt.rangefor]/1)。
        // 只有从 [`Self::is_for_range_declaration_start`] 进来才开这一位, 其余语句
        // 位置逐字保持旧行为 (`x : y;` 不会被认成声明)。
        if colon_after_name
            && matches!(
                after_name,
                Some(CppTok::C(Tok {
                    kind: TokKind::Colon,
                    ..
                }))
            )
        {
            return true;
        }
        // `,` (多 init-declarator 列表 `int a = 0, b = 1;`) 同样只对「类型说明符
        // 来源明确」的声明放行: `x, y;` 这种逗号表达式语句开头是普通 Ident,
        // 不能当成声明, 否则会把整条语句误吞掉.
        let allows_declarator_list = type_is_identifiable
            && matches!(
                after_name,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            );
        if allows_declarator_list {
            return true;
        }
        let allows_brace_init = type_is_identifiable
            && matches!(
                after_name,
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            );
        if allows_brace_init {
            return true;
        }
        first_is_builtin
            || (type_is_identifiable
                && matches!(
                    after_name,
                    Some(CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    }))
                ))
    }

    /// 语句位置的局部变量声明判据 (名字后必须是 `;` `=` `(` `{` `,` `[`)。
    /// D216: 当前 token 是否是 storage-class-specifier `extern`。
    /// 词法形态与文件作用域那条路径**同一个** `C(Tok { kind: KwExtern })`
    /// (见 `parse_decl` 一侧的匹配); `CppKw` 里**没有** `Extern` 变体, 所以
    /// 只有这一种写法要认 —— 写成 `Kw(CppKw::Extern)` 会静默永假, 而静默永假
    /// 正是本形态此前降级 OpaqueStmt 的同族错误。
    fn at_extern_storage(&self) -> bool {
        matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwExtern,
                ..
            }))
        )
    }

    fn is_local_var_decl_start(&mut self) -> bool {
        self.is_local_var_decl_start_impl(false)
    }

    /// D203: for-range-declaration 位置的同一判据, 额外允许名字后面是 `:`
    /// ([stmt.rangefor]/1 的 `decl-specifier-seq declarator :`)。
    fn is_for_range_declaration_start(&mut self) -> bool {
        self.is_local_var_decl_start_impl(true)
    }

    /// 列表初始化 (`T n{a, b}`) / 直接初始化 (`T n(a, b)`) 的初始化式表达式.
    /// 两者只在「能否声明函数」上不同, 初始化式的构造规则共用这一处:
    /// - 单实参: 类类型 → ctor 调用 `Call(Ident(T), [e])` (`Widget w(7)` /
    ///   `Widget w{7}`); 标量 / 引用 / 类模板 (`wrap<int> x{5}`) → 直接取该实参,
    ///   与既有 `()` 行为一致;
    /// - 多实参 / 空 `{}`: 保留 `InitList`, 由 lower 按成员序聚合展开 —— 类类型
    ///   多实参若也走 ctor 调用, 会依赖一个不一定存在的 `T_ctor_complete` 符号
    ///   (聚合体 `P p{1, 2};` 没有用户 ctor, 发射端不会生成构造函数).
    fn list_init_expr(&self, ty: &MangleType, elems: Vec<CppExpr>) -> Option<CppExpr> {
        match ty {
            MangleType::Class(cls) if elems.len() == 1 => {
                Some(CppExpr::Call(Box::new(CppExpr::Ident(cls.clone())), elems))
            },
            _ if elems.len() == 1 => Some(elems.into_iter().next().unwrap()),
            _ => Some(CppExpr::InitList(elems)),
        }
    }

    /// D205 [temp.alias]/4: **别名模板**写在 nested-name-specifier 位置
    /// (`K<int*>::v`, 其中 `template <class X> using K = tr<X>;`) —— 别名本身不是类,
    /// 访问的是它**展开后的目标类**的成员。
    ///
    /// 此前两个 `TplStaticAccess` 构造点只查 `typedef_alias` (M29 的
    /// `typedef Tpl<Args> Alias;`), 别名模板从那里落空后就把**别名自己**当模板名发给
    /// 注册表去实例化 (`instantiate_class("K", …)`) —— 注册表里没有名为 `K` 的类模板,
    /// 于是 `undeclared tpl static access: v` (实测 `template <typename X> using K =
    /// tr<X>; K<int*>::v` 与 `K<S<false,true>>::v`, g++ 全接受)。
    /// 展开走**类型解析点的同一真源** [`Self::expand_alias_type`] (含省略默认实参的
    /// 补齐与「别名套别名」), 本函数只把展开结果还原成「目标模板名 + 实参表」的访问
    /// 形态; 展开结果不是 template-id (别名指向非类模板, 或根本没登记为别名模板) 时
    /// **原样返回**既有形态, 由下游如实报错 —— 不引入第二种猜测, 也不把非法程序
    /// 变成静默错值。
    fn static_access_through_alias_target(
        &self,
        name: String,
        args: Vec<MangleType>,
        member: String,
    ) -> CppExpr {
        let plain = || CppExpr::TplStaticAccess {
            name: name.clone(),
            args: args.clone(),
            member: member.clone(),
        };
        if !self.alias_templates.contains_key(name.as_str()) {
            return plain();
        }
        match self.expand_alias_type(MangleType::Template {
            name: name.clone(),
            args: args.clone(),
        }) {
            MangleType::Template {
                name: target,
                args: targs,
            } if target != name => CppExpr::TplStaticAccess {
                name: target,
                args: targs,
                member,
            },
            _ => plain(),
        }
    }

    /// [temp.alias]: 若 `ty` 是**别名模板**的使用 (`enable_if_t<B, T>`),
    /// 把形参代入目标类型并返回; 目标是另一个别名时使用 (别名可以套别名),
    /// 循环别名 (`template <class T> using X = X<T>;`) 由深度上限兜住 ——
    /// 标准不允许, 但不能让它在编译器里死循环.
    fn expand_alias_type(&self, ty: MangleType) -> MangleType {
        let mut cur = ty;
        for _ in 0..16 {
            let next = match &cur {
                MangleType::Template { name, args } => {
                    match self.alias_templates.get(name.as_str()) {
                        Some((params, defaults, target)) => {
                            // 省略的尾部默认实参先补齐 (`enable_if_t<true>` 的 `T = void`)
                            let mut full: Vec<MangleType> = Vec::with_capacity(params.len());
                            for (k, p) in params.iter().enumerate() {
                                _ = p;
                                full.push(match args.get(k) {
                                    Some(a) => a.clone(),
                                    None => match &defaults.get(k) {
                                        Some(Some(d)) => d.clone(),
                                        _ => return cur.clone(),
                                    },
                                });
                            }
                            crate::cpp::template::substitute_type(
                                target,
                                params.as_slice(),
                                full.as_slice(),
                            )
                        },
                        None => break,
                    }
                },
                _ => break,
            };
            cur = next;
        }
        cur
    }

    /// 解析 `template <...> using Name = Type;` 的别名模板本体 (在
    /// `parse_template_decl` 里参数表已解析完, 这里只登记).
    fn register_alias_template(&mut self, params: &[TemplateParam], td: &CppDecl) {
        if let CppDecl::Typedef { name, target } = td {
            // D101: `template<...> struct X;` / `class X;` 的**类模板前置声明**在
            // parser 里被编码成自指占位 `Typedef { target: Class(X), name: X }`
            // (与 sema 判定前向声明用的是同一个唯一真值). 它不是别名模板
            // ([temp.alias]): 若误登记进 `alias_templates`, 使用点 `X<int>` 会被
            // `expand_alias_type` 就地代入目标 `Class(X)`, 把 `<int>` 实参整段抹掉、
            // 塌成裸基名 —— 于是 `X<int>` 与 `X<long>` 变成同一个类型 (静默错类型
            // 身份). 真正的别名模板 `using X = Y` 的目标名必与 `X` 不同, 故这条
            // 自指判据精确区分两者; 类模板的存在性改由注册表的
            // `fwd_class_templates` 记录 (见 native::collect_templates_from_decl).
            if matches!(target, MangleType::Class(t) if t == name) {
                return;
            }
            let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
            let defaults: Vec<Option<MangleType>> =
                params.iter().map(|p| p.default.clone()).collect();
            self.alias_templates
                .insert(name.clone(), (names, defaults, target.clone()));
        }
    }

    /// 第 i 个 token 是否是除第一个类型说明符之外的其他类型说明符
    /// 用于 multi-token 类型如 `unsigned char` / `long long` / `long int`
    fn is_extra_type_spec_at(&self, i: usize) -> bool {
        matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwInt
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned,
                ..
            }))
        )
    }

    /// 第 i 个 token 是否是 const/volatile/restrict 限定符
    fn is_qualifier_at(&self, i: usize) -> bool {
        matches!(self.peek_token_at(i), Some(CppTok::Kw(CppKw::Const | CppKw::Volatile, _)))
    }

    /// 第 i 个 token 是否是 long / short
    fn is_long_short_at(&self, i: usize) -> bool {
        matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::KwLong | TokKind::KwShort,
                ..
            }))
        )
    }

    /// 第 i 个 token 是否是 * 或 &
    fn is_star_amp_at(&self, i: usize) -> bool {
        matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::Star | TokKind::Amp,
                ..
            }))
        )
    }

    /// 第 i 个 token 是否是类型说明符 (int/char/.../auto/用户类型 ident)
    /// M17.0: 包含 CppKw::Decltype 用于 `decltype(expr)` 类型查询
    fn is_type_specifier(&self, t: Option<&CppTok>) -> bool {
        match t {
            Some(CppTok::C(Tok {
                kind:
                    TokKind::KwInt
                    | TokKind::KwChar
                    | TokKind::KwShort
                    | TokKind::KwLong
                    | TokKind::KwVoid
                    | TokKind::KwFloat
                    | TokKind::KwDouble
                    | TokKind::KwSigned
                    | TokKind::KwUnsigned
                    | TokKind::KwInt128
                    | TokKind::KwUInt128
                    | TokKind::KwStruct
                    | TokKind::KwUnion
                    | TokKind::KwEnum
                    | TokKind::KwInline
                    | TokKind::KwBool
                    | TokKind::KwAuto
                    | TokKind::KwAtomic
                    // GCC 扩展 128 位整型 (漏掉时 `f(__int128 x)` 这类形参声明
                    // 不被认成声明, 整条语句降级成 OpaqueStmt)
                    | TokKind::KwInt128
                    | TokKind::KwUInt128,
                ..
            })) => true,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) => !is_reserved_word(text),
            Some(CppTok::Kw(CppKw::Decltype, _)) => true,
            // elaborated type specifier `class Tag x;`: `class` 是 CppKw 而非
            // TokKind, 需显式放行, 与 struct/union/enum 同等对待 (见上 D17/D18)。
            Some(CppTok::Kw(CppKw::Class, _)) => true,
            _ => false,
        }
    }

    /// M18.0: 探测当前位置是否是限定类型名
    /// 即: `::ident`, `ident::ident`, `std::duration` 等形式
    fn is_qualified_type_start(&self) -> bool {
        if matches!(&self.peek, Some(CppTok::ColonColon(_))) {
            return true;
        }
        // ident :: ident 形式
        if let Some(CppTok::C(Tok {
            kind: TokKind::Ident,
            ..
        })) = &self.peek
        {
            if matches!(self.peek_token_at(1), Some(CppTok::ColonColon(_))) {
                // 进一步要求后面 (:: 后) 也是 ident
                if let Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) = self.peek_token_at(2)
                {
                    return true;
                }
            }
        }
        false
    }

    /// D169: `<` 已被吞掉; 读取逗号分隔的模板实参表直到匹配的 `>`。
    /// 处理 `>>` 拆分与 `deferred_gt` 内层记账 —— 主实参表与成员实参表
    /// (以及此前两份同形循环) 的单一真源。
    ///
    /// D196: 第二个返回值 = **本层的闭合是否来自 `>>` 拆分的前半个 `>`**
    /// (`split_close`)。调用点据此决定 `>` 之后那个 `::` 归谁:
    /// [temp.names]/2 把 `A<B<C>>::D` 里的 `>>` 读作两个 `>` —— 前一个闭合 `C`
    /// 那一层, 后一个闭合外层。所以紧跟 `>>` 的 `::member` 属于**外层**模板 id,
    /// 而不是刚被前半个 `>` 关上的那一个。不区分这一点,
    /// `traits<box<T>>::s` 就会被读成 `traits<box<T>::s>` (成员尾巴错挂到内层),
    /// 整个表达式意义走样。三种闭合方式与归属:
    /// - 吃到自己那个 `>` (`Gt`): `split_close=false` —— `::` 归本层 (`A<B>::C`);
    /// - 排空内层欠下的 `>` (`deferred_gt`): `false` —— `::` 归本层
    ///   (`f<A<B<C>>::D>` 的 `::D` 归 `A<B<C>>`);
    /// - 吃掉 `>>` 并欠外层一个 `>` (`Shr`): `true` —— `::` **不**归本层。
    fn parse_template_args_until_gt(
        &mut self,
        arg_depth: u32,
    ) -> Result<(Vec<MangleType>, bool), CppParseError> {
        let mut args = Vec::new();
        // 至少 1 个实参; 跨过嵌套 `<`/`>`
        loop {
            let arg = self.parse_template_arg(arg_depth)?;
            args.push(arg);
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            // 内层模板 `>>` 拆出的第二个 `>`: 闭合当前层
            // D196: 这是「本层用自己的那个 `>` 收的尾」(只是那个 `>` 是内层
            // 拆分出来欠着的), 所以后面那个 `::` 归本层。
            if self.deferred_gt > 0 {
                self.deferred_gt -= 1;
                return Ok((args, false));
            }
            // 期望 `>` 或 `>>` (嵌套模板)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Gt,
                    ..
                }))
            ) {
                self.bump();
                return Ok((args, false));
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Shr,
                    ..
                }))
            ) {
                // Shr = `>>`: 第一个 `>` 闭合当前层,
                // 第二个 `>` 记入 deferred_gt 由外层模板消费。
                // D196: 本层只用了半把 `>`, 后面紧跟的 `::` 属于**外层**模板 id
                // ([temp.names]/2), 故 `split_close = true` 上交给调用点。
                self.bump();
                self.deferred_gt += 1;
                return Ok((args, true));
            }
            return Err(CppParseError::Unexpected(">", format!("{:?}", self.peek), self.span()));
        }
    }

    /// D169/D212: 限定成员尾巴 `:: [template] member [<MemberArgs>]` 的**唯一**解析入口。
    /// 调用点保证当前 token 是 `::`。`template` 是 [temp.names] 的消歧关键字,
    /// 在类型位置不改变类型身份; 成员实参表出现在成员本身是成员模板时
    /// (如 libstdc++ `__conditional<C>::template type<I, E>` 成员别名模板)。
    ///
    /// D212: 这里**循环**吃链接, 因为 qualified-type-id 的语法是递归的
    /// ([basic.types]/[time.spec.nontype]: `nested-name-specifier type-name`,
    /// 而 `nested-name-specifier` 自己又是 `class-or-namespace-name :: nested-name-specifier?`
    /// 后面再挂 template-id 的形态)。旧实现只吃一段, 于是
    /// `traits<int>::init_cast<long>::type` (GCC `gcc/poly-int.h:461-463`) 与
    /// `traits<int>::inner::type` 剩下的 `::type` 一路撞上声明符边界, 整条声明被
    /// 顶层容错降级成 `CppDecl::Opaque` —— 报出来的还是**外层**模板头, 25 只 TU
    /// 因此共享一条无从诊断的消息。链本身见 [`MangleType::TplMember`]。
    ///
    /// 停止条件 (必须保守, 越过声明符边界就会抢走 `Ret Class::method(...)` 的名字):
    ///   - 当前 token 不是 `::` → 链到头;
    ///   - `::` 后既不是 ident 也不是 `template` (如 `:: ~`) → 不是类型链;
    ///   - `:: ident (` → 那是**类外成员定义**的声明符 (M55 的既有守卫), 停;
    ///   - 上一段的 `>` 是从 `>>` 拆出来的 (`split_close`) → 紧跟的 `::` 属于
    ///     **外层**模板 id ([temp.names]/2, D196), 不许在这里吃掉。
    fn parse_tpl_member_tail_after_cc(
        &mut self,
        name: String,
        args: Vec<MangleType>,
        depth: u32,
    ) -> Result<MangleType, CppParseError> {
        let mut chain = MangleType::tpl_chain(name, args, Vec::new());
        // 当前 `::` 是否可吃 (第一段由调用点保证可吃)
        let mut at_link = true;
        while at_link {
            at_link = false;
            if depth + 1 > MAX_TEMPLATE_DEPTH {
                return Err(CppParseError::TemplateDepthExceeded {
                    depth: depth + 1,
                    max: MAX_TEMPLATE_DEPTH,
                    span: self.span(),
                });
            }
            self.bump(); // 吞 `::`
            if self.at(CppKw::Template) {
                self.bump(); // [temp.names] 消歧关键字, 不改变解析结果
            }
            let member = self.expect_ident()?;
            let mut member_args = Vec::new();
            let mut split_close = false;
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(true)
            {
                self.bump(); // 吞 `<`
                let (ma, sc) = self.parse_template_args_until_gt(depth)?;
                member_args = ma;
                split_close = sc;
            }
            // 链尾不变量 (`tail` 非空) 由第一次迭代满足; 之后每次接一段。
            chain = chain.tpl_push(TplSegment::with_args(member, member_args));
            if split_close || !matches!(&self.peek, Some(CppTok::ColonColon(_))) {
                break;
            }
            // `::` 后必须是 `[template] ident`, 且不能是 `ident (` (声明符) —— 与
            // 调用点原有的 M55/D169 守卫同一判据, 只是现在链的每一段都过它。
            let next_is_name = matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    ..
                })) | Some(CppTok::Kw(CppKw::Template, _))
            );
            let next_is_declarator = matches!(
                self.peek_token_at(2),
                Some(CppTok::C(Tok {
                    kind: TokKind::LParen,
                    ..
                }))
            );
            if next_is_name && !next_is_declarator {
                at_link = true;
            }
        }
        Ok(chain)
    }

    /// M53: 类型名之后 `< Args > [:: member]` 尾巴的**唯一**解析入口。
    /// 调用点保证当前 token 是 `<` 且 `looks_like_template_args_after_lt()`
    /// 已判真 (`name` = 已消费的限定名最后一段)。
    /// 收敛 [basic.type.ident] 的 `<` 消歧与 [temp.alias] 别名模板展开:
    /// 此前 parse_mangle_type / parse_local_var_decl 各有一份手写平衡扫描,
    /// 全局声明位置 (parse_free_fn 的限定返回类型分支) 则完全没有 `<` 分支。
    fn parse_template_id_tail(&mut self, name: String) -> Result<MangleType, CppParseError> {
        self.bump(); // 吞 `<`
                     // D169: 实参表平衡扫描与主路径共用单一真源。
        let (args, split_close) = self.parse_template_args_until_gt(1)?;
        // D196: 同 `parse_mangle_type_depth` —— `>>` 拆分后的 `::` 归外层模板 id。
        let ty = if matches!(&self.peek, Some(CppTok::ColonColon(_))) && !split_close {
            // M30/D169: `Tpl<Args>:: [template] member [<MArgs>]` 拖尾 (模板类内
            // typedef / 成员别名模板)
            self.parse_tpl_member_tail_after_cc(name, args, 1)?
        } else {
            MangleType::Template { name, args }
        };
        // M53: [temp.alias] 别名模板使用点就地展开 (`std::enable_if_t<B, T>`
        // -> `typename enable_if<B, T>::type`)
        Ok(self.expand_alias_type(ty))
    }

    /// 把 decl-specifier 里被 `parse_mangle_type` 顺带折进来的 `*` / `&` 剥下来.
    ///
    /// C++ 文法上指针/引用属于 **declarator** ([dcl.ptr]/[dcl.ref]), 但
    /// `parse_mangle_type` 按「类型 + 紧跟的指针符」整体解析, 于是 `int *p, q;`
    /// 里第一个 declarator 的 `*` 已经进了 `ty` (`Pointer(Int)`), 而它并不能被同一条
    /// 声明里的其它 declarator 共享 (`q` 的类型是 `int`)。本函数把最外层的
    /// `Pointer` / `Reference` 逐层剥掉, 返回 `(基础类型, 源码书写顺序的层级)`,
    /// 让「共享的 decl-specifier」与「每个 declarator 自己的层级」各归其位。
    /// 遇到第一个非 `*`/`&` 层级即停止 (数组 `[N]` 写在名后, 由声明符解析处理)。
    fn split_declarator_layers(ty: MangleType) -> (MangleType, Vec<DeclaratorLayer>) {
        // 由外向内逐层剥离: `int *&p` 的 ty 是 Reference(Pointer(Int)),
        // 剥出来是 [Reference, Pointer]; 而 declarator 的层级按「从内向外应用」
        // 的源码顺序保存 ([Pointer, Reference]), 所以最后反转一次。
        let mut outer_to_inner: Vec<DeclaratorLayer> = Vec::new();
        let mut base = ty;
        loop {
            let peeled = match base {
                // D87: 剥层时那一层的所指 cv 必须跟着层一起走, 不能在
                // `const int *p, q;` / `typedef const int *CPI;` 这类多 declarator
                // (或 typedef) 的路上被丢掉 —— 丢了它 `CPI` 就与 `int *` 是同一个
                // 类型值, 与 D87 的选错支/同名两个症状同一个根。
                MangleType::Pointer { to_cv, to: inner } => {
                    (DeclaratorLayer::Pointer { to_cv }, *inner)
                },
                MangleType::Reference { to_cv, to: inner } => {
                    (DeclaratorLayer::Reference { to_cv }, *inner)
                },
                _ => break,
            };
            outer_to_inner.push(peeled.0);
            base = peeled.1;
        }
        outer_to_inner.reverse();
        (base, outer_to_inner)
    }

    /// M9: 解析局部变量声明
    ///
    /// 一条声明 = decl-specifier + **init-declarator 列表** ([dcl.dcls]):
    /// `int a = 0, *b, c[2];` 整体是**一条**语句 (见 [`CppStmt::LocalVarList`]),
    /// 单 declarator 的常见情形退化成 [`CppStmt::LocalVar`] / [`CppStmt::StaticLocal`]。
    /// D43: 从第 `i` 个 token 起跳过一整块**平衡**的 `{...}` (含嵌套)。第 `i` 个
    /// 不是 `{` 时返回 `None` (调用方按「没有内联定义体」继续), 花括号不平衡时
    /// 同样返回 `None` —— 宁可让这条语句走今天的路径, 也不吞掉一个未闭合的体。
    fn skip_braced_body_at(&mut self, i: usize) -> Option<usize> {
        if !matches!(
            self.peek_token_at(i),
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            return None;
        }
        let mut j = i + 1;
        let mut depth = 1i32;
        while depth > 0 {
            match self.peek_token_at(j) {
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                })) => {
                    depth += 1;
                    j += 1;
                },
                Some(CppTok::C(Tok {
                    kind: TokKind::RBrace,
                    ..
                })) => {
                    depth -= 1;
                    j += 1;
                },
                Some(_) => j += 1,
                None => return None,
            }
        }
        Some(j)
    }

    /// D43: 当前位置 (调用方已剥掉 `static`/`const`/`constexpr` 等说明符) 是否是
    /// 「**匿名**内联聚合定义 + 尾随实例声明符」的开头: tag 关键字**直接**跟 `{`。
    ///
    /// 只收匿名形态, 三条理由:
    ///  * 匿名体拿不到名字, 今天整条降级 `OpaqueStmt` (`expr.cc:570` /
    ///    `lex.cc:482`), 而拉平到文件作用域后它也无法被别处引用 —— 不会有
    ///    「本来应该遮蔽外层同名类型」的语义。
    ///  * **具名**形态本轮刻意不收: parser 的已知类型名集 `type_names` 是
    ///    [懒全文件种子扫描] 填的, 无法区分「定义自身的名字」与「别处已有同名
    ///    类型」, 所以下面那个名字守卫会把所有具名定义一并拒掉 (退回今天的干净
    ///    拒绝)。要放开需要「定义点出现次数统计」或真正的作
    ///    用域链, 另开缺口。
    ///  * 前向声明 (`struct S;`)、带基类列表 (`struct S : B {..}`) 与
    ///    `enum E : unsigned long {..}` 都不落在 `{` 直接后继上, 行为逐字不变。
    fn at_local_inline_aggr_def(&self) -> bool {
        let is_tag_kw = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum,
                ..
            }))
        ) || matches!(&self.peek, Some(CppTok::Kw(CppKw::Class, _)))
            || matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Ident,
                    text,
                    ..
                })) if matches!(text.as_str(), "struct" | "union" | "enum")
            );
        is_tag_kw
            && matches!(
                self.peek_token_at(1),
                Some(CppTok::C(Tok {
                    kind: TokKind::LBrace,
                    ..
                }))
            )
    }

    /// D43: 解析**语句作用域**内联定义的本体, 把登记所需的 [`CppDecl`] 存进
    /// [`Self::stmt_hoisted_decls`], 返回尾随声明符要用的类型。
    ///
    /// 三条守卫 (任一不满足即 `Err`; 失败上抛会被语句级容错接住, 整条退回今天的
    /// `OpaqueStmt` 干净拒绝 —— 绝不把硬错升级成静默错值):
    ///  1. 聚合体只能是**纯数据成员** (无基类 / 无方法 / 无嵌套类型): 定义被拉到
    ///     文件作用域后 complete-class context、vtable 与 ctor 的登记时机全变了,
    ///     那些形态不属本轮范围 (与 D20 对 Class hoist 判据的谨慎同一理由)。
    ///  2. 类型名与**每个枚举量名**都必须全新 (不撞已知类型名 / 编译期整型常量 /
    ///     已登记的全局对象名 / 本分支已前置过的名字): 作用域拉平后只剩按名查找,
    ///     同名两个定义会挑错一个 —— D31 `resolve_enum_symbol` 的唯一候选守卫
    ///     同一条纪律。
    ///  3. 匿名体发唯一名 `__anon_enum_N` / `__anon_aggr_N`: [`Self::parse_enum_decl`]
    ///     对匿名枚举给的占位名是固定的 `"_anon"`, 两个函数各写一个匿名枚举会
    ///     以同名登记成**同一个**类型 (静默错值); 聚合体侧已有
    ///     `__anon_aggr_N` 计数器, 两个家族共用一个 `anon_counter`。
    fn parse_local_inline_aggr_def(&mut self) -> Result<MangleType, CppParseError> {
        let span = self.span();
        // `parse_enum_decl` 末尾会对每个枚举量 `record_int_const`, 于是定义解析完
        // 后「名字已在常量表里」对**自己**恒真。本分支只关心**解析前**已存在的
        // 名字, 而 `int_consts` 是按登记顺序追加的 Vec → 记下水位, 只看前缀。
        let int_consts_mark = self.int_consts.len();
        let is_enum = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwEnum,
                ..
            }))
        ) || matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) if text == "enum"
        );
        let is_union = matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::KwUnion,
                ..
            }))
        ) || matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text,
                ..
            })) if text == "union"
        );
        let mut def = if is_enum {
            self.parse_enum_decl()?
        } else {
            // consume_inst=false: 定义后的实例声明符留给调用方的尾流。
            self.parse_aggr_decl_impl(is_union, false, None)?.0
        };
        // 收集本定义占用的一切名字 (类型名 + 枚举量名), 守卫 1/2/3 都看它。
        let mut names: Vec<String> = Vec::new();
        let ty_name = match &mut def {
            CppDecl::Enum { name, variants, .. } => {
                if name == "_anon" {
                    self.anon_counter += 1;
                    *name = format!("__anon_enum_{}", self.anon_counter);
                }
                names.push(name.clone());
                names.extend(variants.iter().map(|(v, _)| v.clone()));
                name.clone()
            },
            CppDecl::Class(cd) => {
                if !cd.bases.is_empty()
                    || !cd
                        .members
                        .iter()
                        .all(|m| matches!(m, CppDecl::MemberVar { .. }))
                {
                    return Err(CppParseError::Unexpected(
                        "data-only inline definition",
                        format!("class {} 的体内有非数据成员", cd.name),
                        span,
                    ));
                }
                if cd.name.is_empty() {
                    self.anon_counter += 1;
                    cd.name = format!("__anon_aggr_{}", self.anon_counter);
                }
                names.push(cd.name.clone());
                cd.name.clone()
            },
            other => {
                return Err(CppParseError::Unexpected(
                    "inline aggregate/enum definition",
                    format!("{other:?}"),
                    span,
                ));
            },
        };
        for n in &names {
            let clashes_const = self.int_consts[..int_consts_mark]
                .iter()
                .any(|(cn, _)| cn == n);
            let clashes_glob = self.global_obj_tys.contains_key(n.as_str());
            if self.is_known_type_name(n)
                || clashes_const
                || clashes_glob
                || self.stmt_hoisted_names.contains(n.as_str())
            {
                return Err(CppParseError::Unexpected(
                    "inline definition with a fresh name",
                    format!("名字 {n} 已被占用, 拉平作用域后会按名挑错定义"),
                    span,
                ));
            }
        }
        self.stmt_hoisted_names.extend(names);
        // 尾随声明符之后的使用点 (`Phase *p;`) 要靠类型名查找命中, 故只把**类型名**
        // 登记为已知类型名 (枚举量名不是类型, 登记它们会弄坏 typeid/sizeof 的消歧)。
        self.register_type_name(&ty_name);
        self.stmt_hoisted_decls.push(def);
        Ok(MangleType::Class(ty_name))
    }

    fn parse_local_var_decl(&mut self) -> Result<CppStmt, CppParseError> {
        // D216: 块作用域 storage-class-specifier `extern`。这里只**消费**它,
        // 由调用点把整条声明包成 [`CppStmt::ExternDecl`] (语义在 sema);
        // 声明符本身与普通局部声明**同一条文法**, 所以不另写一套解析。
        if self.at_extern_storage() {
            self.bump();
        }
        // M10+: 检测 static 关键字
        let is_static = self.at(CppKw::Static);
        if is_static {
            self.bump();
        }
        // C++20: constexpr/constinit/consteval 声明说明符 - 同 parse_decl 剥离
        let mut was_const = false;
        let mut is_const = false;
        while self.at(CppKw::Constexpr) || self.at(CppKw::Constinit) || self.at(CppKw::Consteval) {
            was_const = true;
            is_const = true;
            self.bump();
        }
        // M30.2: 先跳过 const/volatile 前缀，否则 `const bidi::context &x`
        // `const` 既进 `was_const` (整型常量折叠表) 也进 `is_const` (对象的顶层
        // cv 限定, 重载决议要看它: `const M c; c.f()` 必须选 `f() const`)。
        let mut is_volatile = false;
        while self.at(CppKw::Const) || self.at(CppKw::Volatile) {
            if self.at(CppKw::Volatile) {
                is_volatile = true;
            } else {
                was_const = true;
                is_const = true;
            }
            self.bump();
        }
        // M30.4: 结构化绑定 `auto [a, b] = expr;`
        // 检查：类型后紧跟 `[` 而不是标识符
        let ty = if self.at_local_inline_aggr_def() {
            // D43: 内联定义 + 尾随实例 (`enum {NOT_FLOAT = 0, …} float_flag;`,
            // libcpp `expr.cc:570`; `union { vc v; … } u;`, `lex.cc:482`)。
            // `parse_mangle_type` 只吃 elaborated `struct Tag`, 无法消费 `{...}` 体,
            // 于是整条语句降级 `unsupported statement kind: OpaqueStmt(" {NOT_FLOAT …")`。
            // 这里先把定义本体交给 [`Self::parse_local_inline_aggr_def`] (登记前置 +
            // 拿到类型名), 下面的声明符尾流 (多 declarator / 数组 / 初值) 与平时
            // 逐字同路 —— 与 D32 全局侧同一个入口先后的拆解。
            self.parse_local_inline_aggr_def()?
        } else if self.is_qualified_type_start() {
            // 解析限定名为 class 类型，存为 (last segment, qualified path)
            let parts = self.parse_qualified_name()?;
            let last = parts.last().cloned().unwrap_or_default();
            // 用 last segment 当 Class 名 (lower 时根据 namespace ctx 还原)
            let mut ty = if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Lt,
                    ..
                }))
            ) && self.looks_like_template_args_after_lt(true)
            {
                // M26: 限定名后的模板实参 `std::vector<int>` (M53: 与全局
                // 声明位置共用 parse_template_id_tail)
                self.parse_template_id_tail(last)?
            } else {
                MangleType::Class(last)
            };
            // 跳过 const/volatile 后缀
            if self.at(CppKw::Const) {
                self.bump();
            }
            // 跳过多 token 类型后缀 (例：long long)
            while matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwLong
                        | TokKind::KwShort
                        | TokKind::KwChar
                        | TokKind::KwInt
                        | TokKind::KwSigned
                        | TokKind::KwUnsigned,
                    ..
                }))
            ) {
                self.bump();
            }
            // * 或 & 修饰
            loop {
                if self.at(CppKw::Const) {
                    self.bump();
                }
                let is_ref = matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Amp,
                        ..
                    }))
                );
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Star | TokKind::Amp,
                        ..
                    }))
                ) {
                    self.bump();
                    // 限定名开头的声明 (`const std::type_info& ti = ...`) 里 `&` 是
                    // **引用** 而不是指针: 之前 Star/Amp 共用 `Pointer` 包装, 符号
                    // 类型变成 `type_info*`。后果: 引用变量作 `T&` 形参的实参时按
                    // 「具名左值取地址」降级 —— 传的是存放指针的那个**栈槽** (双重
                    // 间接), 实测 `ti.before(ti)` 直接 SIGSEGV。`parse_mangle_type`
                    // 的同位置已区分 Star/Amp, 此处属漏改。
                    ty = if is_ref {
                        MangleType::lref(Box::new(ty))
                    } else {
                        MangleType::ptr(Box::new(ty))
                    };
                } else {
                    break;
                }
            }
            ty
        } else {
            self.parse_mangle_type()?
        };

        // M30.4: 检测结构化绑定 - 下一个 token 是 `[` 而非 ident
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            return self.parse_structured_binding(&ty, is_static, is_volatile);
        }

        // 括号包裹的函数指针声明符 `T (*name)(params) = init;`。判据与
        // `is_local_var_decl_start` 的括号分支同一形状; 不匹配 (第二个 declarator
        // 是逗号列表 / 括号里嵌数组 / 参数表解析失败) 一律回退 lex 状态走下面
        // 的通用路径 —— 那些形态在改动前就是 `OpaqueStmt`, 行为逐字不变。
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) && matches!(
            self.peek_token_at(1),
            Some(CppTok::C(Tok {
                kind: TokKind::Star,
                ..
            }))
        ) {
            let saved_lex = self.lex.clone();
            let saved_peek = self.peek.clone();
            if let Some((name, fptr_ty, init)) = self.try_parse_paren_fnptr_declarator(&ty) {
                if matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Semi,
                        ..
                    }))
                ) {
                    self.bump();
                    let name = self.bind_block_local(&name);
                    return Ok(if is_static {
                        CppStmt::StaticLocal {
                            ty: fptr_ty,
                            name,
                            init,
                            is_volatile,
                            is_const,
                        }
                    } else {
                        CppStmt::LocalVar {
                            ty: fptr_ty,
                            name,
                            init,
                            is_volatile,
                            is_const,
                        }
                    });
                }
            }
            self.lex = saved_lex;
            self.peek = saved_peek;
        }

        // 普通变量声明：一条声明 = decl-specifier + init-declarator 列表.
        // 第一个 declarator 名前的 `*` / `&` 已经被类型解析器折进 `ty`, 先剥回来
        // 交给它自己 (指针层级不属于 decl-specifier, 见 split_declarator_layers).
        let (base_ty, first_layers) = Self::split_declarator_layers(ty);
        let spec = DeclSpec {
            ty: base_ty,
            is_static,
            is_volatile,
            is_const,
        };
        let mut declarators: Vec<InitDeclarator> = Vec::new();
        let mut pending_layers = first_layers;
        loop {
            let d =
                self.parse_init_declarator(&spec, std::mem::take(&mut pending_layers), was_const)?;
            declarators.push(d);
            // D159: 声明符 `()` / 名字之后的**尾随**异常规格与后置属性属声明符的
            // 一部分 —— `noexcept` / `noexcept(expr)` / `__attribute__((...))` /
            // `[[...]]`。局部(块作用域)路径此前不消费它们: libstdc++ `c++config.h`
            // 的 `void terminate() noexcept __attribute__((__noreturn__));`(随
            // libcpp `errors.ii` 展开进真实语料)在 declarator 退回后撞上尾流,
            // `;` 检查(见下)不匹配即不吞, 整条声明降级 `OpaqueStmt(noreturn/cold)`;
            // 局部变量 `int x __attribute__((__unused__));` 同形, `__unused__` 被
            // 当表达式读回报 `undeclared identifier`。顶层由 [`Self::skip_specifiers`]
            // 这一单一真源处理(其注释即点名本形态), 此处把局部接到同一真源,
            // 不新增第二份属性解析。零回归: 调用点在本 declarator 之后、`,`/`;` 之前,
            // 该词法位置只可能出现这些尾随修饰; 正常 `int a = 0, b;` / `int x;`
            // 尾流是 `,`/`;`/`{`/`[`,`skip_specifiers` 一律前瞻即退、不吞 token。
            self.skip_specifiers();
            // `,` 之后还有下一个 init-declarator (`int a = 0, *b, c[2];`)
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            break;
        }
        // 声明结尾的 `;` 统一在这里吞掉 (旧实现是每个 declarator 出口各自吞).
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }
        // 单 declarator 退化成旧变体, 让下游那批按单变量匹配的 pass 保持原样;
        // 2 个以上必须是**一条**语句 —— for-init 只能容纳单个
        // declaration-statement ([stmt.init]).
        if declarators.len() == 1 {
            let d = declarators
                .into_iter()
                .next()
                .expect("declarator 列表至少有一个元素");
            let mut stmt = d.to_stmt(&spec);
            self.bind_block_locals_in_stmt(&mut stmt);
            return Ok(stmt);
        }
        let mut stmt = CppStmt::LocalVarList { spec, declarators };
        self.bind_block_locals_in_stmt(&mut stmt);
        Ok(stmt)
    }

    /// 解析括号包裹的函数指针声明符 `(*name)(params)`, 再接可选的 `= init`。
    ///
    /// 产出 `Pointer{ptr_layers}(Function{ret, params})` —— 与
    /// `parse_global_fnptr_decl` (全局变量) / `parse_param_list` (形参) /
    /// `parse_typedef_decl` (别名) / `parse_member_fnptr` (类成员) 同一形状,
    /// sema `convert_type` / `require_complete_type` 已接受该形状, 无需改动。
    ///
    /// 返回 `None` = 形状不符。调用方会回退 lex 状态重走通用路径, 所以这里
    /// **不用 `?`** 把失败上抛 (上抛会变成硬错 → `OpaqueStmt`), 只在确证的
    /// 不匹配处回 `None`。`ret` 是已解析的**完整**返回类型 (`int *(*f)(void)` 的
    /// `Pointer(Int)`): 括号前的 `*` 属于 decl-specifier (被指函数的返回类型),
    /// 括号内的 `*` 才是「指向函数」那一层, 所以这里**不能**再用
    /// `split_declarator_layers` 剥过的基类型。
    fn try_parse_paren_fnptr_declarator(
        &mut self,
        ret: &MangleType,
    ) -> Option<(String, MangleType, Option<CppExpr>)> {
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return None;
        }
        self.bump(); // (
                     // 括号内的指针层: `(*f)` 一层, `(**pf)` 两层; `*` 与名字之间的 cv-qualifier
                     // (`int (*const f)(void)`) 与其余几条路径同样消化 (双 token 形态都要跳)。
        let mut ptr_layers = 0usize;
        loop {
            if self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwConst | TokKind::KwVolatile,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            ) {
                self.bump();
                ptr_layers += 1;
                continue;
            }
            break;
        }
        if ptr_layers == 0 {
            return None;
        }
        let name = self.expect_ident().ok()?;
        // 只支持名字后紧跟 `)`: `(*arr[3])(int)` 这种函数指针数组要在括号内解析
        // 数组后缀, 不属本轮范围。
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::RParen,
                ..
            }))
        ) {
            return None;
        }
        self.bump(); // )
                     // 被指函数的参数表: 缺它就不是函数指针声明符 (而是 `T (*p) = &x;` 这类
                     // 括号包裹的普通指针), 回退给通用路径。
        if !matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            return None;
        }
        let params: Vec<MangleType> = match self.parse_param_list() {
            Ok(ps) => ps.into_iter().map(|(_, t)| t).collect(),
            Err(_) => return None,
        };
        let mut ty = MangleType::ptr(Box::new(MangleType::Function {
            ret: Box::new(ret.clone()),
            params,
        }));
        for _ in 1..ptr_layers {
            ty = MangleType::ptr(Box::new(ty));
        }
        let init = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            self.bump();
            match self.parse_expr() {
                Ok(e) => Some(e),
                Err(_) => return None,
            }
        } else {
            None
        };
        Some((name, ty, init))
    }

    /// 解析 init-declarator 名前的 `*` / `&` 层级 (允许交错 cv / `__restrict`).
    ///
    /// 局部声明 / 全局声明 / 类成员三条路径共用: 指针与引用层级属于 **declarator**,
    /// 逗号之后的每个 declarator 都要各自解析这一段 (`int *p, q;` 的 `q` 是 `int`).
    fn parse_declarator_ptr_layers(&mut self) -> Result<Vec<DeclaratorLayer>, CppParseError> {
        let mut layers: Vec<DeclaratorLayer> = Vec::new();
        loop {
            while self.at(CppKw::Const) || self.at(CppKw::Volatile) {
                self.bump();
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::KwRestrict,
                    ..
                }))
            ) {
                self.bump();
            }
            let star = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Star,
                    ..
                }))
            );
            let amp = matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Amp,
                    ..
                }))
            );
            // D203: `auto &&x :` —— for-range-declaration 位置才承认 `&&` 是一层
            // **引用**声明符。引用坍缩 [dcl.type.fc]/9 (`T& &&` → `T&`) 让它与
            // `auto &x` 得到同一个类型, 而该位置的初始化式恒为 glvalue `*__begin`
            // ([stmt.for]/1.4), 所以左值引用就是正确答案; `MangleType` 没有右值
            // 引用位, 也不需要在这里发明一个。语句位置之外不认 `&&`, 是为了不把
            // `flag && other;` 这类表达式语句误吞成声明。
            let amp_amp = self.for_range_decl_depth > 0
                && matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::AndAnd,
                        ..
                    }))
                );
            if !star && !amp && !amp_amp {
                break;
            }
            self.bump();
            layers.push(if amp || amp_amp {
                DeclaratorLayer::bare_ref()
            } else {
                DeclaratorLayer::bare_ptr()
            });
        }
        Ok(layers)
    }

    /// 吞掉 declarator 名后的 `[...]` 数组下标 (按括号深度整体吞掉).
    ///
    /// 仅用于 [`Self::parse_array_declarator_suffix`] 的**非严格**分支: 某个维度
    /// 折不成常量时, 剩下的下标仍需消费以保证整条声明可继续解析
    /// (系统头里 `extern T arr[EXPR];` 不应当变成硬错误).
    fn skip_array_suffix(&mut self) {
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            self.bump();
            let mut depth = 1i32;
            while let Some(t) = self.peek.clone() {
                match t {
                    CppTok::C(Tok {
                        kind: TokKind::LBracket,
                        ..
                    }) => {
                        depth += 1;
                        self.bump();
                    },
                    CppTok::C(Tok {
                        kind: TokKind::RBracket,
                        ..
                    }) => {
                        self.bump();
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    },
                    _ => {
                        self.bump();
                    },
                }
            }
        }
    }

    /// 解析 declarator 名后的**一整串** `[...]` 数组后缀 —— 局部与全局声明的
    /// **单一真源** (旧的全局路径只有 `skip_array_suffix`, 把维度直接吐掉,
    /// 于是 `int g[10];` 的类型是 `int`, 目标文件里只有 4 字节存储).
    ///
    /// 返回的 `dims` 是**源顺序** (`a[2][3]` -> `[2, 3]`), 由
    /// [`InitDeclarator::full_ty`] 从内向外套成 `Array(Array(T, 3), 2)`.
    ///
    /// `strict = true` (局部路径既有行为): 维度折不出正常常量直接报错.
    /// `strict = false` (全局路径): 折不动时保持旧的降级语义 —— 吞掉剩余下标
    /// 并标记 `unmodeled`, 调用方不套数组层 (宁可退回标量也不能给出错的值).
    fn parse_array_declarator_suffix(
        &mut self,
        strict: bool,
    ) -> Result<ArraySuffix, CppParseError> {
        // D178: GNU attribute-specifier-seq 允许写在声明符后缀位的**任一侧** ——
        // `static const char rc[4][16] __attribute__((aligned(16))) = {…}`
        // (真源 `libcpp/lex.cc:279`) 与 `int v __attribute__((packed)) [4];`。
        // 此前只有自由函数路径 (parse_free_fn) 调 `skip_gnu_suffixes`, 变量声明的
        // 全局 (`finish_global_var`) 与局部/成员 (`parse_init_declarator`) 两条链
        // 都在后缀解析之后**直接**判 `=`, 撞上属性就整条降级 `CppDecl::Opaque`
        // (sema 硬报 `unsupported opaque declaration`)。修在唯一真源的入口/出口,
        // 三条声明符路径同时闭合, 不再各打各的补丁。
        self.skip_gnu_suffixes();
        let out = self.parse_array_declarator_suffix_dims(strict)?;
        self.skip_gnu_suffixes();
        Ok(out)
    }

    fn parse_array_declarator_suffix_dims(
        &mut self,
        strict: bool,
    ) -> Result<ArraySuffix, CppParseError> {
        let mut out = ArraySuffix::default();
        let mut outermost = true;
        while matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBracket,
                ..
            }))
        ) {
            // `[` 之后第一个字节的偏移: peek 此刻就是 `[`, 而 `self.lex.pos` 总是
            // 停在 peek 之后 —— 于是这里读到的正好是 `[` 的右边界, 见 `bound_src_text`。
            let bound_start = self.lex.pos;
            self.bump(); // '['
                         // 省略边界 `[]`: 只有**最外层** (声明符的第一个 `[`) 合法
                         // ([dcl.array]/[d.init.list]), 边界由初始化式长度推出.
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                self.bump(); // ']'
                if outermost {
                    out.deduce_outer = true;
                } else if strict {
                    return Err(CppParseError::Unsupported(
                        "only the outermost array bound may be omitted",
                        self.span(),
                    ));
                } else {
                    out.unmodeled = true;
                    self.skip_array_suffix();
                    return Ok(out);
                }
                outermost = false;
                continue;
            }
            let size_expr = self.parse_expr()?;
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    "]",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            // 边界的源码原文必须在**消费 `]` 之前**取 (取的是 `[`..`]` 之间)。
            let bound_text = self.bound_src_text(bound_start);
            self.bump(); // ']'
            // [dcl.array]/5 + [temp.dep.constexpr]: 维度建模的唯一真源。
            // 折不出正整数时, 严格 (局部) 路径过去对**依赖边界**直接报错, 这条
            // 既有口径保持不变; 其余折不动的形态一律 `Deferred` (留住表达式),
            // 不再像旧代码那样丢掉整个维度。
            let dep_bound = matches!(&size_expr, CppExpr::Ident(n) if self.is_active_nttp(n));
            if dep_bound && strict && self.fold_int_const_expr(&size_expr).is_none() {
                return Err(CppParseError::Unsupported(
                    "array size must be a positive integer constant expression",
                    self.span(),
                ));
            }
            out.dims.push(self.array_dim_from_bound(bound_text, size_expr));
            outermost = false;
        }
        Ok(out)
    }

    /// 声明符 `[...]` 里**一个数组维度**的建模结果 —— 三条 declarator 路径
    /// (名后缀 / 类成员 / typedef) 共用的唯一真源:
    ///   1. 当场能折出正整数 -> `ArrayDim::Const`;
    ///   2. 下标是非类型模板形参名 -> `ArrayDim::Sym` 依赖边界
    ///      ([temp.dep.constexpr], 单态化时由 `substitute_type` 代入实参);
    ///   3. 其余 (类的 `static const` 成员、类模板特化成员、VLA…) ->
    ///      `ArrayDim::Deferred`, 连同源码原文把**边界表达式本身**挂进类型,
    ///      由 `Sema::convert_type` 求值或如实报错 ([dcl.array]/5)。
    /// 第 3 条是本轮修复的本体: 旧代码在这里把整个维度丢掉, 数组退化成标量,
    /// 于是 `int h[S::K];` 静默得到 4 字节的对象而不是 16 字节。
    /// `bound_text` 是 `[`..`]` 之间的源码原文 (必须在消费 `]` 之前切出来)。
    fn array_dim_from_bound(&mut self, bound_text: String, size_expr: CppExpr) -> ArrayDim {
        if let Some(v) = self.fold_int_const_expr(&size_expr) {
            if v > 0 {
                return ArrayDim::Const(v as usize);
            }
        }
        if let CppExpr::Ident(name) = &size_expr {
            if self.is_active_nttp(name) {
                return ArrayDim::Sym(name.clone());
            }
        }
        // 原文是诊断文案与**类型键注入性**的载体, 不能为空: 取不到源码 (越界 /
        // 生成的 token 流) 时退回 AST 的结构化转写, 保证「两个不同的边界 -> 两个
        // 不同的 key」这条不会因为一个空串而失效。
        let text = if bound_text.is_empty() {
            format!("{size_expr:?}")
        } else {
            bound_text
        };
        ArrayDim::Deferred(Rc::new(crate::cpp::mangle::DeferredArrayBound {
            text,
            expr: size_expr,
        }))
    }

    /// `[` 之后 (`after_open_bracket`) 到当前 peek (必须是 `]`) 起点之间的**边界源码原文**。
    ///
    /// `self.lex.pos` 停在 peek 之后, 减去 peek 的词法长度就是 `]` 的起点。只用于
    /// 诊断文案与类型键的注入性 (不参与求值, 求值走 AST), 故任何偏差都不会让程序
    /// 得到错的值 —— 真取不到原文时退化为空串, 由 sema 那条硬诊断兜底。
    fn bound_src_text(&self, after_open_bracket: usize) -> String {
        let end = self.lex.pos.saturating_sub(self.span().len as usize);
        let raw = self.capture_src_text(after_open_bracket, end);
        let trimmed = raw.trim().trim_end_matches(']').trim_end();
        trimmed.to_string()
    }

    /// 由初始化式推出省略边界的数组长度 ([dcl.init]/[array.to.pointer]):
    /// `char s[] = "abc";` -> 4 (含结尾 `\0`), `int a[] = {1, 2};` -> 2。
    /// 推不出 (初值形态未建模) 时返回 `None`, 调用方按未建模降级。
    fn deduce_array_bound_from_init(init: &CppExpr) -> Option<usize> {
        match init {
            // 字符串字面量: `char s[] = "abc";` 的长度是字节数 + 1 (`\0`)。
            // `StrLit` 存的是**未解转义**的源文本 (引号已由词法层去掉,
            // 转义则要到 sema/rodata 落点才由 `decode_string_escapes` 解码),
            // 所以长度必须走解码后的字节数, 不能 `chars().count()`
            // (`"a\nb"` 文本 4 字符, 实际存 3 字节 + `\0` = 4)。
            CppExpr::StrLit(s) => Some(crate::cpp::const_text::decode_string_escapes(s).len() + 1),
            // 相邻字面量拼接 (`char t[] = "xy" "z";`) : 长度是各段解码后的
            // 字节数之和 + 1 (`\0`), 不是段数。
            CppExpr::StrConcat(parts) => Some(
                parts
                    .iter()
                    .map(|p| crate::cpp::const_text::decode_string_escapes(p).len())
                    .sum::<usize>()
                    + 1,
            ),
            CppExpr::InitList(v) | CppExpr::TypedInitList { elems: v, .. } => Some(v.len()),
            _ => None,
        }
    }

    /// D90: 局部**字符数组**由字符串字面量初始化 ([dcl.init.string]) 的形状判据。
    ///
    /// 判据为真的形态必须挂进 AST, 每一项都对应一条「超出就别接」的理由:
    ///   - 非 `static`: `static` 局部的存储不在栈帧上 (与 D23 同条理由)。实测把
    ///     `static char st[] = "static_str"` 也接上后读回 `127 0 0` (不接时是确定的
    ///     `0 0 0`, g++ 是 `115 99 0`) —— 两者都错, 本站不拿静默错值换静默垃圾;
    ///   - 初值是 `StrLit` / `StrConcat` (相邻字面量拼接后仍是一条字面量);
    ///   - 元素是 `char` / `signed char` / `unsigned char` (宽 1, 字节串可整块作初值)。
    ///     `wchar_t` 等宽元素数组要按元素切分, 本站没验证过它们 (C++ 词法层也没有
    ///     宽字面量前缀, `u8"x"` 会被拆成标识符 + 字面量);
    ///   - **没有** `*` / `&` 层级且**只有一维**: `char *p[] = "x"` 的下标层不是字符串
    ///     初值的目标, 多维 (`char s[2][3] = "ab"`) 是 brace elision 的另一族;
    ///   - 边界是已知正整数且**装得下**「解码字节数 + `\0`」。装不下 (`char l2[3] =
    ///     "hello"`) 本就不合法规则, 不拿它换一条没验证过的降级路径 —— 保持既有行为。
    ///     字节账与省略边界推导共用 [`Self::deduce_array_bound_from_init`] 这一份真源。
    fn array_string_init_fits(
        init: &CppExpr,
        is_static: bool,
        elem: &MangleType,
        layers: &[DeclaratorLayer],
        dims: &[ArrayDim],
    ) -> bool {
        if is_static
            || !matches!(init, CppExpr::StrLit(_) | CppExpr::StrConcat(_))
            || !matches!(elem, MangleType::Char | MangleType::Schar | MangleType::Uchar)
            || !layers.is_empty()
        {
            return false;
        }
        let [ArrayDim::Const(n)] = dims else {
            return false;
        };
        *n > 0 && Self::deduce_array_bound_from_init(init).is_some_and(|need| *n >= need)
    }

    /// 局部数组声明 `= …` 进 AST 的建模分派: 花括号列表 (D23) 与字符数组的
    /// 字符串字面量 (D90)。两者互斥 (列表不是字面量, 字面量不是列表), 顺序无关;
    /// 都不接的形态维持「仅消费不建模」的既有降级。
    fn model_local_array_init(
        init: CppExpr,
        is_static: bool,
        elem: &MangleType,
        layers: &[DeclaratorLayer],
        dims: &[ArrayDim],
    ) -> Option<CppExpr> {
        if Self::array_string_init_fits(&init, is_static, elem, layers, dims) {
            return Some(init);
        }
        Self::array_brace_init(init, is_static)
    }

    /// D23: 数组声明的 `= {…}` 初值只在**花括号列表**形态下建模进 AST。
    ///
    /// 只收 `CppExpr::InitList` (即 `T x[] = {…}` 的纯列表), **不收**
    /// `TypedInitList` (`T{…}`): 数组的带类型初始化列表在 C++ 本就不合法,
    /// 而本站的端到端矩阵只验证过纯列表形态 —— 收得比验证过的宽就等于拿
    /// 没验证过的形状去换既有行为。
    ///
    /// 字符串初值 (`char s[] = "abc"`) 曾与本函数同属「仅消费不建模」的一侧,
    /// D90 已把它按 [dcl.init.string] 接进 AST (见 [`Self::array_string_init_fits`]);
    /// 其它非列表形态 (`int a[2] = b;`) 本就不是合法的数组初值, 继续走旧路径 ——
    /// 宁可保留已登记的错值, 也不要把一种形状换成另一种没人验证过的形状。
    ///
    /// `static` 局部数组同样不接: 它的存储不在栈帧上 (降成带 `linkage_name`
    /// 的全局对象), 而就地物化发的是 `&局部名` + 标量 store, 写点和读点会分家
    /// (实测 `static int a[3] = {10,20,30};` 接上后读回 `-1923191992 32767 0`,
    /// 不接时是确定的 `0 0 0`)。两者都错, 但本站不拿静默错值换静默垃圾。
    fn array_brace_init(init: CppExpr, is_static: bool) -> Option<CppExpr> {
        if is_static {
            return None;
        }
        if matches!(&init, CppExpr::InitList(_)) {
            Some(init)
        } else {
            None
        }
    }

    /// 解析一条声明里的**单个** init-declarator: `[*&] name [[N]...] [init]`.
    ///
    /// `layers` 传入名前已经确定的 `*` / `&` 层级 —— 只有整条声明的第一个
    /// declarator 有 (从 decl-specifier 里剥出来的), 逗号之后的 declarator 传空
    /// 列表, 它们的指针/引用层级在本函数内按源码顺序解析。这正是 `int *p, q;`
    /// 中 `q` 类型为 `int` 的保证。结尾的 `;` 由调用方统一吞掉。
    fn parse_init_declarator(
        &mut self,
        spec: &DeclSpec,
        mut layers: Vec<DeclaratorLayer>,
        was_const: bool,
    ) -> Result<InitDeclarator, CppParseError> {
        // 名前的 `*` / `&` (允许交错 cv / __restrict). 第一个 declarator 的这一段
        // 已被类型解析器消化, 循环只会命中逗号之后的 declarator (`*q` / `&r`).
        layers.extend(self.parse_declarator_ptr_layers()?);
        let name = self.expect_ident()?;
        // 数组声明符后缀 `[[N]...]`: 统一走通用解析器 `parse_array_declarator_suffix`
        // (与全局路径 `parse_declarator_after_name` 同一真源), 正确处理
        // **省略最外层边界** `char s[] = "x"` / `int a[] = {1,2}` 以及多维
        // `int a[2][3]`。`strict = true` 保留局部路径旧有「折不出正整数常量即
        // 报错」的行为 (依赖边界/可变长数组仍拒绝), 只是新增对空 `[]` 的识别。
        let suffix = self.parse_array_declarator_suffix(true)?;
        let mut declarator = InitDeclarator {
            layers,
            array_dims: suffix.dims,
            fn_params: None,
            name,
            init: None,
            bit_width: None,
        };
        // 省略最外层边界 + 拷贝初始化: 由初始化式长度推出 [dcl.init] —— 字符串
        // 推「解码字节数 + 1」(含 `\0`), 列表推元素个数, 推不出记 0 (不完整数组)。
        // 列表初值要一并挂进 `declarator.init` (D23); 字符串等非列表形态仍只
        // 消费, 只补出数组层, 保证名字在 sema 眼里是数组、`s[0]` 可下标,
        // 不再整条降级 `OpaqueStmt`。
        if suffix.deduce_outer
            && matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            )
        {
            self.bump(); // '='
            let init_expr = self.parse_expr()?;
            let n = Self::deduce_array_bound_from_init(&init_expr).unwrap_or(0);
            declarator.array_dims.insert(0, ArrayDim::Const(n));
            declarator.init = Self::model_local_array_init(
                init_expr,
                spec.is_static,
                &spec.ty,
                &declarator.layers,
                &declarator.array_dims,
            );
            return Ok(declarator);
        }
        let is_array = !declarator.array_dims.is_empty();
        // 本 declarator 的完整类型 = 共享基础类型 + 自己的指针/数组层级.
        let ty = declarator.full_ty(spec);
        // 数组声明可以带初值 `int a[2] = {1, 2};` / `int a[2] = {};`
        if is_array
            && matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Assign,
                    ..
                }))
            )
        {
            self.bump();
            let init_expr = self.parse_expr()?;
            // D23: 定长数组的列表初值同样必须挂进 AST。此前这里只消费不建模,
            // 实测 `int a[3] = {10,20,30};` 在 AST 里就是 `init: None`(整个 InitList
            // 节点不存在), 读回的是未初始化栈槽 `32768 0 462878680`。
            // D90: 同一处的字符串初值 (`char b[6] = "abc"`) 同病, 一并接进 AST。
            declarator.init = Self::model_local_array_init(
                init_expr,
                spec.is_static,
                &spec.ty,
                &declarator.layers,
                &declarator.array_dims,
            );
            return Ok(declarator);
        }
        // 初始化式: `{...}` (列表) / `(args)` (直接) / `= expr` (拷贝) ([dcl.init]).
        // M53: 花括号初始化 `T name{a, b};` / `T name{};` 该形态过去只被
        // is_local_var_decl_start 认成表达式 (`(T) name < a , b ...`),
        // 现在按声明解析并构造初始化式.
        let init = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LBrace,
                ..
            }))
        ) {
            let elems = match self.parse_init_list()? {
                CppExpr::InitList(v) => v,
                other => vec![other],
            };
            self.list_init_expr(&ty, elems)
        } else if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::LParen,
                ..
            }))
        ) {
            // 简化: 支持 `int x();` / `int x(0);` / 类直接初始化 `Widget w(7)`
            self.bump();
            let mut args: Vec<CppExpr> = Vec::new();
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                args.push(self.parse_expr()?);
                while matches!(
                    &self.peek,
                    Some(CppTok::C(Tok {
                        kind: TokKind::Comma,
                        ..
                    }))
                ) {
                    self.bump();
                    args.push(self.parse_expr()?);
                }
            }
            if !matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RParen,
                    ..
                }))
            ) {
                return Err(CppParseError::Unexpected(
                    ")",
                    format!("{:?}", self.peek),
                    self.span(),
                ));
            }
            self.bump();
            // M26.4: 类类型直接初始化 `Widget w(7)` 包成 ctor 调用
            // Call(Ident("Widget"), [7]), 让 lower 走 ctor 路径而非普通赋值.
            match &ty {
                MangleType::Class(cls) if !args.is_empty() => {
                    Some(CppExpr::Call(Box::new(CppExpr::Ident(cls.clone())), args))
                },
                _ if args.len() == 1 => Some(args.into_iter().next().unwrap()),
                _ => None,
            }
        } else if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            self.bump();
            Some(self.parse_expr()?)
        } else {
            None
        };
        // `const int N = 42;` / `constexpr int N = 1 << 4;` 这类局部常量同样
        // 要进常量表, 否则下一行的 `int t[N];` 无法折叠. 多 declarator 时逐个登记.
        if was_const {
            if let Some(e) = &init {
                if let Some(v) = self.fold_int_const_expr(e) {
                    let n = declarator.name.clone();
                    self.record_int_const(&n, v);
                }
            }
        }
        declarator.init = init;
        Ok(declarator)
    }

    /// M30.4: 解析结构化绑定 `auto [a, b, c] = init;`
    fn parse_structured_binding(
        &mut self,
        ty: &MangleType,
        _is_static: bool,
        is_volatile: bool,
    ) -> Result<CppStmt, CppParseError> {
        self.bump(); // consume '['

        // 解析绑定的成员名列表：`a`, `a, b`, `a, b, c`
        let mut names = Vec::new();
        loop {
            // 跳过空白并允许空绑定 `_`
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                break;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump(); // skip leading comma
                continue;
            }
            // 支持忽略符 `_`
            let name = if matches!(&self.peek, Some(CppTok::C(Tok {
                kind: TokKind::Ident,
                text: ref t,
                ..
            })) if t == "_")
            {
                self.bump();
                "_".to_string()
            } else {
                self.expect_ident()?
            };
            names.push(name);
            // 检查是否还有更多成员
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::RBracket,
                    ..
                }))
            ) {
                break;
            }
            if matches!(
                &self.peek,
                Some(CppTok::C(Tok {
                    kind: TokKind::Comma,
                    ..
                }))
            ) {
                self.bump();
                continue;
            }
            return Err(CppParseError::Unexpected(
                "]",
                "expected comma or ]".to_string(),
                self.span(),
            ));
        }
        self.bump(); // consume ']'

        // 解析初始化表达式：`= init`
        let init_expr = if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Assign,
                ..
            }))
        ) {
            self.bump();
            Some(self.parse_expr()?)
        } else {
            return Err(CppParseError::Unexpected("=", "expected init".to_string(), self.span()));
        };

        // 期待分号
        if matches!(
            &self.peek,
            Some(CppTok::C(Tok {
                kind: TokKind::Semi,
                ..
            }))
        ) {
            self.bump();
        }

        Ok(CppStmt::StructuredBinding {
            names,
            ty: ty.clone(),
            init: init_expr.unwrap_or(CppExpr::IntLit(0)),
            is_volatile,
        })
    }
}

/// 给定声明 d, 注入类名 (用于类内 inline 函数)
/// 类体内成员定义的**隐式 inline** 判据 ([class.member.functions]/1):
/// 「有函数体」即成立, 与已有的显式 `inline` 取并集。
///
/// 写成独立函数是为了让四类成员 (MemberFn / Ctor / Dtor / OperatorFn) 共用同一
/// 个真源, 不会在某一支漏掉 —— 构造与析构尤其容易被忘 (`struct S { ~S(){} }`
/// 的 dtor 在每个包含该头的 TU 都发一份定义, 不 weak 就 multiple definition)。
fn inline_of_definition(body: &CppBody, explicit_inline: bool) -> bool {
    explicit_inline || !body.is_decl
}

/// 把类名注入成员声明, 并补上**类体内定义 ⇒ 隐式 inline**这一条链接性规则。
///
/// 本函数只被 `parse_member_decl_with_class` (类体成员循环) 调用, 因此「到这里
/// 的成员声明写在类体里」是一个**结构性事实**, 不需要再从名字/前缀反推:
/// [class.member.functions]/1 规定成员函数 (含构造/析构/静态成员函数) 在类
/// 体内写出函数体时隐式是 inline 的 => 模糊链接, 多 TU 各发一份同一定义,
/// 必须 STB_WEAK。类**体外**的定义 (`Ret C::f() { }`) 走的是
/// [`CppParser::out_of_class_member_from_parts`], 不经过本函数, 只有显式
/// `inline` 才是模糊链接 —— g++ 实测 `S::m` (类内) = `W`, `S::dm` (类外) = `T`。
fn inject_class_name(d: CppDecl, class: &str, _saved: &Option<CppTok>) -> CppDecl {
    match d {
        CppDecl::MemberFn {
            name,
            ret,
            params,
            body,
            is_virtual,
            is_override,
            is_const,
            is_final,
            is_noexcept,
            is_volatile,
            is_friend,
            is_static,
            is_inline,
            class: _,
        } => {
            // 已经是定义形式: 不再注入
            let vague = inline_of_definition(&body, is_inline);
            CppDecl::MemberFn {
                class: class.to_string(),
                ret,
                name,
                params,
                body,
                is_virtual,
                is_override,
                is_const,
                is_final,
                is_noexcept,
                is_volatile,
                is_friend,
                is_static,
                is_inline: vague,
            }
        },
        CppDecl::Ctor {
            class: _,
            params,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline,
        } => {
            let vague = inline_of_definition(&body, is_inline);
            CppDecl::Ctor {
                class: class.to_string(),
                params,
                inits,
                body,
                is_virtual,
                is_explicit,
                is_noexcept,
                is_inline: vague,
            }
        },
        CppDecl::Dtor {
            class: _,
            body,
            is_virtual,
            is_noexcept,
            is_inline,
        } => {
            let vague = inline_of_definition(&body, is_inline);
            CppDecl::Dtor {
                class: class.to_string(),
                body,
                is_virtual,
                is_noexcept,
                is_inline: vague,
            }
        },
        CppDecl::OperatorFn {
            class: _,
            op,
            params,
            body,
            ret,
            is_unary,
            is_static,
            is_inline,
        } => {
            let vague = inline_of_definition(&body, is_inline);
            CppDecl::OperatorFn {
                class: Some(class.to_string()),
                op,
                params,
                body,
                ret,
                is_unary,
                // 成员运算符: 内部链接这一位不适用 (类体内的 `static` 是「静态
                // 成员」, 与链接性无关), 因此恒为 false; 上一行解构出的 `is_static`
                // 在这一支被丢弃是有意为之, 非成员运算符的同名位在
                // `parse_operator_fn` 里已按 `class.is_none()` 判过。
                is_static: {
                    let _ = is_static;
                    false
                },
                is_inline: vague,
            }
        },
        other => other,
    }
}

/// 获取当前 token 的文本 (若存在)
fn text_of(t: &Option<CppTok>) -> &str {
    match t {
        Some(CppTok::C(Tok { text, .. })) => text,
        _ => "",
    }
}

/// token 的规范拼写 (含 C++ 关键字 / `::`), 用于从 token 流重建源码文本.
fn tok_text(t: &CppTok) -> String {
    match t {
        CppTok::C(Tok { text, kind, .. }) => {
            if text.is_empty() {
                // 少数 token (digraph 等) text 为空, 按 kind 回退到规范拼写
                match kind {
                    TokKind::LParen => "(",
                    TokKind::RParen => ")",
                    TokKind::LBrace => "{",
                    TokKind::RBrace => "}",
                    TokKind::LBracket => "[",
                    TokKind::RBracket => "]",
                    TokKind::Comma => ",",
                    TokKind::AndAnd => "&&",
                    TokKind::OrOr => "||",
                    _ => "",
                }
                .to_string()
            } else {
                text.clone()
            }
        },
        CppTok::Kw(kw, _) => kw.as_str().to_string(),
        CppTok::ColonColon(_) => "::".to_string(),
        CppTok::RawStringLit { text, .. } => text.clone(),
    }
}

/// 是否为"只能是声明符/类型说明符"的 C 关键字 —— 约束表达式里不会出现,
/// 因此顶层遇到它就意味着 requires 子句结束. 注意 sizeof / alignof /
/// decltype / noexcept / typeid 是约束表达式的合法组成部分, 不列入.
fn is_decl_specifier_kind(kind: TokKind) -> bool {
    matches!(
        kind,
        TokKind::KwInt
            | TokKind::KwChar
            | TokKind::KwShort
            | TokKind::KwLong
            | TokKind::KwVoid
            | TokKind::KwFloat
            | TokKind::KwDouble
            | TokKind::KwSigned
            | TokKind::KwUnsigned
            | TokKind::KwInt128
            | TokKind::KwUInt128
            | TokKind::KwBool
            | TokKind::KwAuto
            | TokKind::KwStruct
            | TokKind::KwUnion
            | TokKind::KwEnum
            | TokKind::KwTypedef
            | TokKind::KwConst
            | TokKind::KwStatic
            | TokKind::KwInline
            | TokKind::KwExtern
            | TokKind::KwRegister
            | TokKind::KwVolatile
            | TokKind::KwChar16
            | TokKind::KwChar32
            | TokKind::KwInt128
            | TokKind::KwUInt128
    )
}

fn is_reserved_word(s: &str) -> bool {
    matches!(
        s,
        "class"
            | "struct"
            | "enum"
            | "union"
            | "template"
            | "namespace"
            | "using"
            | "if"
            | "else"
            | "while"
            | "for"
            | "do"
            | "return"
            | "break"
            | "continue"
            | "try"
            | "catch"
            | "throw"
            | "const"
            | "static"
            | "extern"
            | "typedef"
            | "virtual"
            | "explicit"
            | "friend"
            | "inline"
            | "operator"
            | "sizeof"
            | "alignof"
            | "typeid"
            | "constexpr"
            | "consteval"
            | "constinit"
            | "noexcept"
            | "mutable"
            | "volatile"
            | "register"
            | "auto"
            | "decltype"
            | "switch"
            | "case"
            | "default"
    )
}

fn peek_two_str(t: &Option<CppTok>) -> &str {
    match t {
        Some(CppTok::C(Tok {
            kind: TokKind::Plus,
            ..
        })) => "+",
        Some(CppTok::C(Tok {
            kind: TokKind::Minus,
            ..
        })) => "-",
        Some(CppTok::C(Tok {
            kind: TokKind::Star,
            ..
        })) => "*",
        Some(CppTok::C(Tok {
            kind: TokKind::Slash,
            ..
        })) => "/",
        Some(CppTok::C(Tok {
            kind: TokKind::Percent,
            ..
        })) => "%",
        Some(CppTok::C(Tok {
            kind: TokKind::Caret,
            ..
        })) => "^",
        Some(CppTok::C(Tok {
            kind: TokKind::Amp, ..
        })) => "&",
        Some(CppTok::C(Tok {
            kind: TokKind::Pipe,
            ..
        })) => "|",
        Some(CppTok::C(Tok {
            kind: TokKind::Lt, ..
        })) => "<",
        Some(CppTok::C(Tok {
            kind: TokKind::Gt, ..
        })) => ">",
        Some(CppTok::C(Tok {
            kind: TokKind::Assign,
            ..
        })) => "=",
        _ => "",
    }
}

fn strip_quotes(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// M26.1: 是否 C 类型关键字 token.
fn is_c_type_kw(kind: TokKind) -> bool {
    matches!(
        kind,
        TokKind::KwInt
            | TokKind::KwChar
            | TokKind::KwShort
            | TokKind::KwLong
            | TokKind::KwVoid
            | TokKind::KwFloat
            | TokKind::KwDouble
            | TokKind::KwSigned
            | TokKind::KwUnsigned
            | TokKind::KwInt128
            | TokKind::KwUInt128
            | TokKind::KwStruct
            | TokKind::KwUnion
            | TokKind::KwEnum
            | TokKind::KwInline
            | TokKind::KwBool
            | TokKind::KwAuto
            | TokKind::KwAtomic
            | TokKind::KwInt128
            | TokKind::KwUInt128
            | TokKind::KwRestrict
            | TokKind::KwConst
            | TokKind::KwVolatile
            | TokKind::KwStatic
    )
}

/// [over.oper]/6 里可能作为 operator-function-id 一部分的**标点算符 token**。
/// 括号 (`LParen` / `LBracket`) 不在内: 它们在 `operator_id_len_at` 里按「成对」
/// 处理, 单独出现时 `LParen` 是形参表的起始而不是算符名的延续。
fn is_operator_punct(kind: TokKind) -> bool {
    matches!(
        kind,
        TokKind::Plus
            | TokKind::Minus
            | TokKind::Star
            | TokKind::Slash
            | TokKind::Percent
            | TokKind::Caret
            | TokKind::Amp
            | TokKind::Pipe
            | TokKind::Tilde
            | TokKind::Not
            | TokKind::Lt
            | TokKind::Gt
            | TokKind::Assign
            | TokKind::EqEq
            | TokKind::Ne
            | TokKind::Le
            | TokKind::Ge
            | TokKind::AndAnd
            | TokKind::OrOr
            | TokKind::Shl
            | TokKind::Shr
            | TokKind::PlusEq
            | TokKind::MinusEq
            | TokKind::StarEq
            | TokKind::SlashEq
            | TokKind::PercentEq
            | TokKind::AmpEq
            | TokKind::PipeEq
            | TokKind::CaretEq
            | TokKind::ShlEq
            | TokKind::ShrEq
            | TokKind::PlusPlus
            | TokKind::MinusMinus
            | TokKind::Arrow
            | TokKind::DotStar
            | TokKind::Comma
    )
}

/// [dcl.type.simple]/1: 把「简单类型说明符」的**多重集合**折成唯一的基本类型。
///
/// 多词基本类型的含义由三个维度决定 —— 符号性 (`signed`/`unsigned`)、
/// 长度 (`short` / `long`×N)、基准类型 (`char`/`int`/`float`/`double`/`void`) ——
/// 并且**与词序无关**: `signed short int`、`short int`、`int signed short` 是
/// 同一个类型。因此不能按拼写字符串枚举组合: 枚举必然漏 (实测漏了
/// `signed short int` / `signed long long int`, 未命中时类型名降级为
/// `MangleType::Class("signed short int")`, sema 报 `unknown class type`,
/// 整份含 `<stdio.h>` 的 TU 全部退回 legacy 文本降级路径 —— GCC 15.3.0
/// `libcpp/*.cc` 16 个翻译单元因此无一能通过 native 后端)。
///
/// 入参是本次声明中出现的全部简单类型说明符词 (按出现顺序, 允许重复的
/// `long`)。空集合、含非简单类型说明符的集合、以及标准里不合法的组合都返回
/// `None`, 由调用方按「不是基本类型」处理。
fn canonical_simple_type(words: &[&str]) -> Option<MangleType> {
    if words.is_empty() {
        return None;
    }
    let mut unsigned: Option<bool> = None;
    let (mut long, mut short, mut char_, mut int_) = (0u8, false, false, false);
    let (mut double_, mut float_, mut void_, mut bool_) = (false, false, false, false);
    let mut i128 = false;
    let mut wchar = false;
    for w in words {
        match *w {
            "signed" => {
                if unsigned == Some(true) {
                    return None;
                }
                unsigned = Some(false);
            },
            "unsigned" => {
                if unsigned == Some(false) {
                    return None;
                }
                unsigned = Some(true);
            },
            "long" => long += 1,
            "short" => short = true,
            "char" => char_ = true,
            "int" => int_ = true,
            "double" => double_ = true,
            "float" => float_ = true,
            "void" => void_ = true,
            "bool" | "_Bool" => bool_ = true,
            // C++ 的内建宽字符类型 (与 int 是**不同**类型, [basic.fundamental]/3)
            "wchar_t" => wchar = true,
            // GCC 扩展的 128 位整型: `__int128` 是独立的长度说明符, 可与
            // `unsigned` 组合但不与 signed/长度词组合。`__uint128_t` 是 glibc
            // 给的无符号别名 (sys/types.h 里大量出现)。
            "__int128" => i128 = true,
            "__uint128_t" => {
                if unsigned == Some(false) {
                    return None;
                }
                unsigned = Some(true);
                i128 = true;
            },
            // 不是简单类型说明符 (类名 / `auto` / tag 名等)
            _ => return None,
        }
    }
    // `void` / `bool` 只能单独出现
    if void_ || bool_ {
        return (words.len() == 1).then(|| if void_ { MangleType::Void } else { MangleType::Bool });
    }
    if wchar {
        if long != 0 || short || char_ || int_ || double_ || float_ || i128 {
            return None;
        }
        return Some(MangleType::Wchar);
    }
    // 128 位整型只允许 `__int128` / `unsigned __int128` 两种形态
    if i128 {
        if long != 0 || short || char_ || int_ || double_ || float_ {
            return None;
        }
        return Some(if unsigned == Some(true) {
            MangleType::UInt128
        } else {
            MangleType::Int128
        });
    }
    if float_ {
        // `float` 不与其他说明符组合 (`long float` 在 GNU C 里是警告, C++ 里非法)
        if long != 0 || double_ || short || char_ || int_ {
            return None;
        }
        return Some(MangleType::Float);
    }
    if double_ {
        // `int double` / `char double` 等不是合法组合
        if short || char_ || int_ || long > 1 {
            return None;
        }
        return Some(if long == 1 {
            MangleType::LongDouble
        } else {
            MangleType::Double
        });
    }
    // `char` 是三态的: 裸 `char` 是独立类型 (`MangleType::Char`), 与
    // `signed char` / `unsigned char` 在 [basic.types] 里是三个不同类型。
    // 其余整数类型的裸书写总是有符号的, 所以用 bool 即可。
    if char_ {
        // `char` 与长度/整型说明符不能组合
        if short || long != 0 || int_ {
            return None;
        }
        return Some(match unsigned {
            Some(true) => MangleType::Uchar,
            Some(false) => MangleType::Schar,
            None => MangleType::Char,
        });
    }
    let unsigned = unsigned == Some(true);
    if short {
        if long != 0 {
            return None;
        }
        return Some(if unsigned {
            MangleType::Ushort
        } else {
            MangleType::Short
        });
    }
    match long {
        0 => Some(if unsigned { MangleType::Uint } else { MangleType::Int }),
        1 => Some(if unsigned { MangleType::Ulong } else { MangleType::Long }),
        _ => Some(if unsigned {
            MangleType::UlongLong
        } else {
            MangleType::LongLong
        }),
    }
}

#[cfg(test)]
mod canonical_simple_type_tests {
    use super::*;

    fn t(words: &[&str]) -> Option<MangleType> {
        canonical_simple_type(words)
    }

    /// 词序无关: 同一个三个维度的集合, 无论怎么写都得同一类型。
    #[test]
    fn order_does_not_matter() {
        let expect = Some(MangleType::Short);
        for w in [
            &["short"][..],
            &["short", "int"][..],
            &["int", "short"][..],
            &["signed", "short", "int"][..],
            &["short", "int", "signed"][..],
            &["signed", "short"][..],
        ] {
            assert_eq!(t(w), expect, "组合 {:?}", w);
        }
    }

    /// 此前被拼写表漏掉、导致整个 GCC libcpp 退到 legacy 路径的写法。
    #[test]
    fn previously_missing_signed_combinations() {
        assert_eq!(t(&["signed", "short", "int"]), Some(MangleType::Short));
        assert_eq!(t(&["signed", "long", "int"]), Some(MangleType::Long));
        assert_eq!(t(&["signed", "long", "long", "int"]), Some(MangleType::LongLong));
        assert_eq!(t(&["unsigned", "long", "long"]), Some(MangleType::UlongLong));
    }

    /// GCC 扩展的 128 位整型必须归一成独立类型, 而不是退化成 `Class("__int128")`
    /// (退化时报的是 `unknown class type: __int128`, 会让 `sys/types.h` 的
    /// `__uint128_t` 与 `va_arg(ap, __int128)` 全部失败)。
    #[test]
    fn int128_words() {
        assert_eq!(t(&["__int128"]), Some(MangleType::Int128));
        assert_eq!(t(&["__uint128_t"]), Some(MangleType::UInt128));
        assert_eq!(t(&["unsigned", "__int128"]), Some(MangleType::UInt128));
        assert_eq!(t(&["__int128", "unsigned"]), Some(MangleType::UInt128));
        // 非法组合不静默降级
        assert_eq!(t(&["long", "__int128"]), None);
        // `signed __int128` 是 `__int128` 的同义写法 (GCC 接受)
        assert_eq!(t(&["signed", "__int128"]), Some(MangleType::Int128));
    }

    #[test]
    fn single_and_multi_word_builtins() {
        assert_eq!(t(&["void"]), Some(MangleType::Void));
        assert_eq!(t(&["bool"]), Some(MangleType::Bool));
        assert_eq!(t(&["char"]), Some(MangleType::Char));
        assert_eq!(t(&["signed", "char"]), Some(MangleType::Schar));
        assert_eq!(t(&["unsigned", "char"]), Some(MangleType::Uchar));
        assert_eq!(t(&["int"]), Some(MangleType::Int));
        assert_eq!(t(&["signed"]), Some(MangleType::Int));
        assert_eq!(t(&["unsigned"]), Some(MangleType::Uint));
        assert_eq!(t(&["long"]), Some(MangleType::Long));
        assert_eq!(t(&["long", "long"]), Some(MangleType::LongLong));
        assert_eq!(t(&["float"]), Some(MangleType::Float));
        assert_eq!(t(&["double"]), Some(MangleType::Double));
        assert_eq!(t(&["long", "double"]), Some(MangleType::LongDouble));
    }

    /// 非法组合与非简单类型说明符必须返回 None (交给调用方按类名处理)。
    #[test]
    fn rejects_illegal_and_non_builtin_sets() {
        assert_eq!(t(&[]), None);
        assert_eq!(t(&["auto"]), None);
        assert_eq!(t(&["MyClass"]), None);
        assert_eq!(t(&["signed", "unsigned"]), None);
        assert_eq!(t(&["void", "int"]), None);
        assert_eq!(t(&["long", "long", "double"]), None);
        assert_eq!(t(&["short", "long"]), None);
        assert_eq!(t(&["char", "int"]), None);
    }
}

/// M26.1: 字符字面量 (含转义) 的值。**转义表不在此复制** —— 见
/// [`crate::cpp::const_text::char_escape_body_value`]。旧实现在这里手写 11 个分支,
/// 八进制 `\101` 落到 `_ => 0` 而静默得 0 (g++ 是 65)。失败返回 0。
fn char_lit_value(s: &str) -> i64 {
    crate::cpp::const_text::char_escape_body_value(s)
}

/// M26.1: 数字字面量是否浮点 —— 已归一到 [`crate::cpp::const_text::is_floating_literal_text`]
/// 单一真源。本函数只保留给单测的旧名薄壳, **不要新增调用点**。
fn is_float_number(text: &str) -> bool {
    crate::cpp::const_text::is_floating_literal_text(text)
}

/// M26.1: 整数字面量文本 → `IntLit` 承载的值。
///
/// **解析规则不在此复制** —— 多基数 / C++14 `'` 分隔符 / u·l 后缀全部走
/// [`crate::cpp::const_text::parse_integer_literal_text`] 真源。旧实现在这里手写了一份
/// 四分支 `from_str_radix(..).unwrap_or(0)`，于是任何一份规则漏掉（早期是 `0b` 与
/// `'` 分隔符，后来是超 `i64` 的 hex）都**不报错只给 0**，把缺陷伪装成一次成功编译。
///
/// 超 `i64` 的文本按 [lex.icon] 推出来的字面量类型取**位模式**（与 [`int_literal_expr`]
/// 包上的 `Cast` 壳同一模型），而不是旧行为的静默 0。
fn parse_int_text(text: &str) -> Option<i64> {
    let v = crate::cpp::const_text::parse_integer_literal_text(text)?;
    // 推不出类型时按最宽档处理（不截断），与旧行为相比只会多对不会少对。
    let (bits, signed, _long_long) =
        crate::cpp::const_text::int_literal_type(text).unwrap_or((64, true, true));
    let masked = if bits >= 128 {
        v
    } else {
        ((v as u128) & ((1u128 << bits) - 1)) as i128
    };
    // 有符号档的高位置 1 时符号扩展，无符号档直接给正值（与 g++ 的字面量值一致）
    let widened = if signed && bits < 128 && (masked >> (bits - 1)) & 1 == 1 {
        masked | (!0i128 << bits)
    } else {
        masked
    };
    Some(widened as i64)
}

/// 把整数字面量文本变成 AST 节点, 并**保留 [lex.icon] 推出来的类型**。
///
/// `CppExpr::IntLit(i64)` 只带值 —— 后缀 (`1L`/`0xFFu`) 与基数在词法/语法边界
/// 就被剥掉了, 语义层因此永远只能把字面量当 `int`:
///   * `long sh = 1L << 40;` 在 32 位里移位得 0 (g++ 按 `long` 得 1099511627776);
///   * `0xFFFFFFFF * 2` 本该是 `unsigned int` 的 32 位绕回, 却按有符号算。
///
/// 类型真源在 [`crate::cpp::const_text::int_literal_type`]。推出来不是 `int` 时,
/// 用已有的 `Cast` 节点把类型交给语义层 —— 不改动 `IntLit` 的形状 (它有 ~30 处
/// 匹配点, 包括并行开发中的 sema/lower/coroutine_lower), 而 `Cast` 在所有常量
/// 语境里已经是透明的 (`fold_int_const_expr` / `cpp_const_eval::eval_cpp_const`
/// 都会直接递归内层), 所以 case 标签、数组维度、模板非类型实参等不会因它失配。
fn int_literal_expr(text: &str, v: i64) -> CppExpr {
    let lit = CppExpr::IntLit(v);
    let Some((bits, signed, long_long)) = crate::cpp::const_text::int_literal_type(text) else {
        return lit;
    };
    // 秩与符号性和默认 `int` 完全一致时不包壳, 保持原有 AST 形态
    if bits == 32 && signed {
        return lit;
    }
    let ty = match (bits, signed, long_long) {
        (32, false, _) => MangleType::Uint,
        (64, true, false) => MangleType::Long,
        (64, true, true) => MangleType::LongLong,
        (64, false, false) => MangleType::Ulong,
        _ => MangleType::UlongLong,
    };
    CppExpr::Cast(ty, Box::new(lit))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D193: 命名空间作用域 `struct` 里的位域宽度必须进 AST (含匿名 padding)。
    ///
    /// 旧实现在这里只 `skip_bitfield_width` 把宽度整段丢掉, 于是位域按声明类型占满
    /// 字节 —— 布局层拿不到位宽, `cpp_buffer.sysp` 就是 g++=105 / dcc=108。
    #[test]
    fn d193_bitfield_widths_reach_the_ast() {
        let src = b"struct T { unsigned int a : 1; unsigned int b : 3; int : 4; unsigned char s; };\n";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        let members = match &decls[0] {
            CppDecl::Class(c) => &c.members,
            other => panic!("预期一个 Class, got {other:?}"),
        };
        let got: Vec<(String, Option<BitWidth>)> = members
            .iter()
            .filter_map(|m| match m {
                CppDecl::MemberVar { name, bit_width, .. } => {
                    Some((name.clone(), bit_width.clone()))
                }
                _ => None,
            })
            .collect();
        let want: Vec<(&str, Option<u32>)> = vec![("a", Some(1)), ("b", Some(3)), ("s", None)];
        for (name, w) in want {
            let found = got
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("没有成员 {name}: {got:?}"));
            assert_eq!(
                found.1.as_ref().map(|b| match b {
                    BitWidth::Const(v) => *v,
                    BitWidth::NonConstant(t) => panic!("成员 {name} 的位宽没折成常量: {t}"),
                }),
                w,
                "成员 {name} 的位宽"
            );
        }
        // 匿名位域是 padding, 必须**在**成员表里占一格 (旧实现直接丢掉它,
        // 于是后面的成员集体前移)。
        assert!(
            got.iter()
                .any(|(n, w)| is_anon_bitpad_name(n) && w.as_ref() == Some(&BitWidth::Const(4))),
            "匿名 `int : 4;` 要作为 padding 成员登记: {got:?}"
        );
    }


    /// 核心正确性要求 ([dcl.name]): 指针 / 引用 / 数组层级属于 **declarator**,
    /// 不属于 decl-specifier —— `int *p, q, *r[2];` 里 `q` 的类型是 `int`,
    /// 只有 `p` 是指针、`r` 是数组。一条声明必须输出成**一个**
    /// `CppStmt::LocalVarList` (for-init 位置只容得下一个 declaration-statement).
    #[test]
    fn multi_init_declarator_owns_its_pointer_layers() {
        let src = b"int f() { int *p, q, *r[2]; return 0; }";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let body = match &decls[0] {
            CppDecl::FreeFn { body, .. } => body,
            other => panic!("预期自由函数, 实得 {:?}", other),
        };
        let (spec, declarators) = match &body.stmts[0] {
            CppStmt::LocalVarList { spec, declarators } => (spec, declarators),
            other => panic!("预期 LocalVarList, 实得 {:?}", other),
        };
        // 共享的 decl-specifier 只带剥掉所有层级后的基础类型.
        assert_eq!(spec.ty, MangleType::Int);
        assert_eq!(declarators.len(), 3);
        assert_eq!(
            declarators
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            vec!["p", "q", "r"]
        );
        assert_eq!(declarators[0].layers, vec![DeclaratorLayer::bare_ptr()]);
        assert!(declarators[1].layers.is_empty());
        assert_eq!(declarators[1].full_ty(spec), MangleType::Int);
        assert_eq!(declarators[0].full_ty(spec), MangleType::ptr(Box::new(MangleType::Int)));
        // `int *r[2]` = 2 个 int* 的数组
        assert_eq!(declarators[2].array_dims, vec![ArrayDim::Const(2)]);
        assert_eq!(
            declarators[2].full_ty(spec),
            MangleType::Array(Box::new(MangleType::ptr(Box::new(MangleType::Int))), 2)
        );
    }

    /// D87: 形参的**所指 cv** 必须在最源头就进类型。旧 `parse_param_list` 把前置
    /// `const` 直接吞掉 («跳过 const 限定»), `U(const S*)` 与 `U(S*)` 因此是同一个
    /// 类型值 —— 选错支与重名同一个根。表驱动直接拍解析器, 不依赖整条管线。
    #[test]
    fn d87_param_pointee_cv_is_recorded_at_parse_time() {
        // (源码, 外层所指 cv, 内层所指 cv 的期望; `None` = 形参只有一层)。
        let cases: &[(&str, CvBits, Option<CvBits>)] = &[
            ("struct S{}; void f(const S *s) {}", CvBits::CONST, None),
            ("struct S{}; void f(S *s) {}", CvBits::NONE, None),
            ("struct S{}; void f(S const *s) {}", CvBits::CONST, None),
            ("struct S{}; void f(volatile S *s) {}", CvBits::VOLATILE, None),
            // `S * const s`: 声明子自身的顶层 cv, 按 [dcl.fct]/5 不进类型。
            ("struct S{}; void f(S * const s) {}", CvBits::NONE, None),
            ("struct S{}; void f(const S &r) {}", CvBits::CONST, None),
            // 两层指针: `const S **` = 所指是「指向 const S 的指针」, 外层不限定
            // (Itanium `PKPS_`), 而 `S * const *` 的所指是 const 限定的 `S *`
            // (`PPKS_`) —— 两者可区分正靠这两位各归其层。
            ("struct S{}; void f(const S **pp) {}", CvBits::NONE, Some(CvBits::CONST)),
            ("struct S{}; void f(S * const *pp) {}", CvBits::CONST, Some(CvBits::NONE)),
            // libcpp 的真实形 (`line-map.h:889`): `static inline` / `extern` 前缀不能
            // 走另一条丢弃 cv 的路径。
            ("struct S{}; static inline void f(const S *s) {}", CvBits::CONST, None),
            ("struct S{}; extern void f(const S *s);", CvBits::CONST, None),
            // 夹具的真实形状 (`p1.cpp`): `inline` + 返回类型是类里的字段类型。
            (
                "struct S { unsigned used; }; inline unsigned g(const S *s) { return s->used; }",
                CvBits::CONST,
                None,
            ),
        ];
        for (src, want, want_inner) in cases {
            let mut p = CppParser::new(src.as_bytes(), "test.cpp");
            let decls = p
                .parse_top_level()
                .unwrap_or_else(|e| panic!("{src}: {e:?}"));
            let params = match decls.iter().find_map(|d| match d {
                CppDecl::FreeFn { params, .. } => Some(params.clone()),
                _ => None,
            }) {
                Some(x) => x,
                None => panic!("{src}: 没解析出 FreeFn"),
            };
            let mut ty = &params[0].1;
            for (depth, expect) in [Some(*want), *want_inner].into_iter().flatten().enumerate() {
                let (to_cv, to) = match ty {
                    MangleType::Pointer { to_cv, to } | MangleType::Reference { to_cv, to } => {
                        (*to_cv, &**to)
                    },
                    other => panic!("{src}: 第 {depth} 层不是指针/引用: {other:?}"),
                };
                assert_eq!(to_cv, expect, "{src}: 第 {depth} 层的所指 cv 不对");
                ty = to;
            }
            match ty {
                // 叶子必须是那个类名本身 —— cv 不得换来换去地把形状也改掉。
                MangleType::Class(n) => assert_eq!(n, "S", "{src}"),
                other => panic!("{src}: 剥完层级剩下的不是 S: {other:?}"),
            }
        }
    }

    /// D87: 剥层重建的那条路 (多 declarator / typedef) 同样不许丢所指 cv。
    ///
    /// `const S *gp, gq;` 里第一个 declarator 的 `*` 已被类型解析器折进 `ty`,
    /// `split_declarator_layers` 把它剥回 declarator 层级 —— 剥的时候丢那一层
    /// cv, `CPS` 与 `S *` 就是同一个类型值 (与选错支/同名两症状同根)。
    #[test]
    fn d87_peeled_declarator_layers_keep_pointee_cv() {
        let src = b"struct S{};\n\
                    const S *gp, gq;\n\
                    const S **gpp;\n\
                    S * const *gpk;\n\
                    typedef const S *CPS;\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let s = || Box::new(MangleType::Class("S".to_string()));
        let var = |name: &str| -> MangleType {
            decls
                .iter()
                .find_map(|d| match d {
                    CppDecl::GlobalVar { name: n, ty, .. } if n == name => Some(ty.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{name}: 没解析出 Globalvar"))
        };
        // `const S *gp`: 所指 const 跟着剥出来的那一层走。
        assert_eq!(var("gp"), MangleType::ptr_cv(CvBits::CONST, s()));
        // `gq` 不是指针 —— 剥层不得把第一个 declarator 的层级分给后面那些。
        assert_eq!(var("gq"), MangleType::Class("S".to_string()));
        // `const S **gpp` (Itanium `PKPS_`) 与 `S * const *gpk` (`PPKS_`) 分家。
        assert_eq!(
            var("gpp"),
            MangleType::ptr_cv(CvBits::NONE, Box::new(MangleType::ptr_cv(CvBits::CONST, s())))
        );
        assert_eq!(
            var("gpk"),
            MangleType::ptr_cv(CvBits::CONST, Box::new(MangleType::ptr_cv(CvBits::NONE, s())))
        );
        // typedef 走同一条剥层路: `CPS` 必须是「指向 const S 的指针」。
        let cps = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::Typedef { name, target } if name == "CPS" => Some(target.clone()),
                _ => None,
            })
            .expect("没解析出 Typedef CPS");
        assert_eq!(cps, MangleType::ptr_cv(CvBits::CONST, s()));
    }

    /// 全局路径: 一条声明按 declarator 展开成 N 个 `CppDecl::GlobalVar`,
    /// 每个自带完整类型 (不会共享第一个的 `*`).
    #[test]
    fn global_multi_init_declarator_expands_to_n_decls() {
        let src = b"int a = 0, *bp = 0, bv = 1;";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let vars: Vec<(String, MangleType)> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::GlobalVar { name, ty, .. } => Some((name.clone(), ty.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(vars.len(), 3, "实得 {:?}", decls);
        assert_eq!(vars[0], ("a".to_string(), MangleType::Int));
        assert_eq!(vars[1], ("bp".to_string(), MangleType::ptr(Box::new(MangleType::Int))));
        assert_eq!(vars[2], ("bv".to_string(), MangleType::Int));
    }

    /// 缺陷 D178: GNU 属性写在声明符**后缀位**（数组维之后、`=` 之前）时整条声明
    /// 被顶层容错降级 `CppDecl::Opaque`，sema 硬报 `unsupported opaque declaration`。
    /// 真源 `libcpp/lex.cc:279` `static const char repl_chars[4][16]
    /// __attribute__((aligned(16))) = {…}` —— libcpp 唯一剩余 TU 的首错。
    /// 修复后：属性被声明符后缀解析器（全局/局部/成员三条链的唯一真源）消费掉，
    /// 数组维仍按源顺序套进类型，初值照旧解析，绝不留 Opaque。
    #[test]
    fn d178_postfix_gnu_attribute_in_declarator_suffix_not_opaque() {
        let src = b"static const char rc[4][16] __attribute__((aligned(16))) =\n\
                    { { 1 }, { 2 }, { 3 }, { 4 } };\n\
                    int vp __attribute__((packed)) [4];\n\
                    extern char ea[] __attribute__((common));\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        assert!(
            !decls.iter().any(|d| matches!(d, CppDecl::Opaque { .. })),
            "仍有声明降级 Opaque: {:?}",
            decls
                .iter()
                .filter(|d| matches!(d, CppDecl::Opaque { .. }))
                .count()
        );
        let vars: Vec<(String, MangleType)> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::GlobalVar { name, ty, .. } => Some((name.clone(), ty.clone())),
                _ => None,
            })
            .collect();
        let rc_ty = MangleType::Array(
            Box::new(MangleType::Array(Box::new(MangleType::Char), 16)),
            4,
        );
        assert_eq!(
            vars.iter().find(|(n, _)| n == "rc").map(|(_, t)| t.clone()),
            Some(rc_ty),
            "`rc[4][16]` 的数组维必须保留, 实得 {:?}",
            vars
        );
        assert_eq!(
            vars.iter().find(|(n, _)| n == "vp").map(|(_, t)| t.clone()),
            Some(MangleType::Array(Box::new(MangleType::Int), 4)),
            "属性写在维前 (`vp __attribute__((packed)) [4]`) 同样要能套出数组层"
        );
    }

    /// 缺陷: 全局函数指针变量声明 `ret (*name)(params)` 之前被顶层容错静默
    /// 降级成 Opaque (libcpp 统一首错 `unsupported opaque declaration:
    /// void (*obstack_alloc_failed_handler) (`)。修复后必须解析成
    /// `CppDecl::GlobalVar{ ty: Pointer(Function{...}) }`, 且不得把普通函数
    /// 声明 `int f(int);` 误抢。
    #[test]
    fn global_fnptr_decl_parses_as_global_var_not_opaque() {
        let src = b"extern void (*h)(void);\n\
                    int (*cmp)(const void *, const void *);\n\
                    void (*h2)(int, char);\n\
                    int (**pp)(void);\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        // 护栏 1: 一条都不许是 Opaque。
        assert!(
            decls.iter().all(|d| !matches!(d, CppDecl::Opaque(_))),
            "全局函数指针被静默降级成 Opaque: {:?}",
            decls
        );
        // 护栏 2: 每条都是 GlobalVar 且类型为 Pointer(Function) (不能退化成 void*)。
        let tys: Vec<&MangleType> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::GlobalVar { ty, .. } => Some(ty),
                _ => None,
            })
            .collect();
        assert_eq!(tys.len(), 4, "实得 {:?}", decls);
        for ty in &tys {
            let MangleType::Pointer { to: inner, .. } = ty else {
                panic!("函数指针类型顶层应为 Pointer, 实得 {:?}", ty);
            };
            // 最内层必须是 Function (允许 `**pp` 多一层 Pointer)。
            let mut cur = inner.as_ref();
            while let MangleType::Pointer { to: n, .. } = cur {
                cur = n.as_ref();
            }
            assert!(
                matches!(cur, MangleType::Function { .. }),
                "函数指针所指类型必须是 Function, 实得 {:?}",
                cur
            );
        }
        // 反护栏: `int f(int);` 仍必须是 FreeFn, 不得被新分支抢走。
        let mut q = CppParser::new(b"int f(int);", "t.cpp");
        let d = q.parse_top_level().unwrap();
        assert!(matches!(&d[0], CppDecl::FreeFn { .. }), "误把函数声明当函数指针: {:?}", d);
    }

    /// 缺陷 D41: 与上面同族的**语句侧**形状 —— 函数体内的
    /// `ret (*name)(params)`。名字落在括号里面, 旧 `is_local_var_decl_start` 在
    /// 类型后只认「`*`/`&`* 然后 Ident」, 判据回 false → 整条局部声明走表达式
    /// 路径并降级成 OpaqueStmt (`unsupported statement kind: OpaqueStmt(
    /// " (*inline_cb)(int) = add10;\n    printf")`)。修后必须是
    /// `CppStmt::LocalVar{ ty: Pointer(Function{..}) }`, 且括号**前**的 `*` 要留在
    /// 被指函数的返回类型上 (`int *(*g)(int *)` 的 ret 是 `Pointer(Int)`);
    /// `*` 与名字之间的 cv-qualifier 也要消化 (与形参/成员/别名路径同形)。
    /// 反护栏: 不带参数表的括号指针 `int (*p) = &x;` 不属本轮范围, 不得被新
    /// 分支抢成一条类型错的声明。
    #[test]
    fn local_paren_fnptr_declarator_is_not_opaque() {
        let src = b"int add10(int v);\n\
                    int *pick(int *p);\n\
                    void ping();\n\
                    int probe() {\n\
                        int (*f)(int) = add10;\n\
                        int *(*g)(int *) = pick;\n\
                        void (*const v)(void);\n\
                        return 0;\n\
                    }";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let body = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::FreeFn { name, body, .. } if name == "probe" => Some(body),
                _ => None,
            })
            .expect("probe 要解析成 FreeFn");
        let got: Vec<(String, MangleType)> = body
            .stmts
            .iter()
            .filter_map(|s| match s {
                CppStmt::LocalVar { ty, name, .. } => Some((name.clone(), ty.clone())),
                _ => None,
            })
            .collect();
        let fnptr = |ret: MangleType, params: Vec<MangleType>| {
            MangleType::ptr(Box::new(MangleType::Function {
                ret: Box::new(ret),
                params,
            }))
        };
        assert_eq!(
            got,
            vec![
                ("f".to_string(), fnptr(MangleType::Int, vec![MangleType::Int])),
                (
                    "g".to_string(),
                    fnptr(
                        MangleType::ptr(Box::new(MangleType::Int)),
                        vec![MangleType::ptr(Box::new(MangleType::Int))]
                    )
                ),
                ("v".to_string(), fnptr(MangleType::Void, vec![MangleType::Void])),
            ],
            "局部括号函数指针声明符解析结果不符: {:?}",
            got
        );
        // 反护栏: 括号里没参数表的 `int (*p) = &x;` 不进新分支, 且后面的语句仍
        // 要存活 (不得因为抢了解释器而整个函数体被吞)。
        let mut q =
            CppParser::new(b"int probe2() {\n int x = 1;\n int (*p) = &x;\n return 0;\n}", "t.cpp");
        let d2 = q.parse_top_level().unwrap();
        let bad = d2.iter().find_map(|d| match d {
            CppDecl::FreeFn { name, body, .. } if name == "probe2" => Some(
                body.stmts
                    .iter()
                    .any(|s| matches!(s, CppStmt::LocalVar { name, .. } if name == "p")),
            ),
            _ => None,
        });
        assert!(!bad.unwrap_or(false), "括号指针被误抢成函数指针声明: {:?}", d2);
    }

    /// M54: 全局数组声明符的**维度必须折进类型** —— 旧实现把 `[...]` 整段
    /// `skip_array_suffix()` 吞掉, `int g[10];` 的类型退化成 `int`, 目标文件里
    /// 只分配 4 字节存储 (真实内存踩踏), 且 `g[3]=7;` 在 sema 报“不可下标”。
    /// 同时卡多维从内向外的套层与边界推导 ([dcl.init]/[dcl.array])。
    #[test]
    fn global_array_dims_fold_into_mangle_type() {
        let src = b"int g[10];\nchar s[] = \"abc\";\nint two[2][3];\nextern char ea[];\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let tys: Vec<MangleType> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::GlobalVar { ty, .. } => Some(ty.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(tys.len(), 4, "实得 {:?}", decls);
        assert_eq!(tys[0], MangleType::Array(Box::new(MangleType::Int), 10));
        // `char s[] = "abc"` 的边界由字符串长度推出 (含结尾 `\0` => 4)
        assert_eq!(tys[1], MangleType::Array(Box::new(MangleType::Char), 4));
        // 多维从内向外套: `int two[2][3]` => Array(Array(Int, 3), 2)
        assert_eq!(
            tys[2],
            MangleType::Array(Box::new(MangleType::Array(Box::new(MangleType::Int), 3)), 2)
        );
        // 不完整数组仍保留数组层, 边界记 0 (由定义处补齐, 不能退化成标量)
        assert_eq!(tys[3], MangleType::Array(Box::new(MangleType::Char), 0));
    }

    /// M54: constexpr 函数调用必须在**解析期**就折叠 —— `constexpr int sq12 =
    /// square(12);` 既要进整型常量池 (供后续数组维度/switch 标签/enum 用),
    /// 初值本身也要**回写成字面量** (静态初始化后端不接受函数调用)。
    #[test]
    fn constexpr_call_folds_into_bound_and_init() {
        let src = b"constexpr int square(int x) { return x * x; }\n\
                    constexpr int sq12 = square(12);\n\
                    char buf[sq12];\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        assert_eq!(p.int_const_value("sq12"), Some(144));
        let buf = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::GlobalVar { name, ty, .. } if name == "buf" => Some(ty.clone()),
                _ => None,
            })
            .expect("应有 buf 声明");
        assert_eq!(buf, MangleType::Array(Box::new(MangleType::Char), 144));
        // 初值已被改写成 `IntLit`, 不再是 `Call` 节点
        let sq_init = decls.iter().find_map(|d| match d {
            CppDecl::GlobalVar { name, init, .. } if name == "sq12" => init.clone(),
            _ => None,
        });
        assert!(
            matches!(sq_init, Some(CppExpr::IntLit(144))),
            "初值应折成字面量, 实得 {:?}",
            sq_init
        );
    }

    /// D62: 字符串字面量的 `sizeof` 必须在**解析期**折成常量, 且**与作用域无关**
    /// (libcpp `dtable` 的 `sizeof #name - 1` 卡在此形态)。`sizeof "x"` 是 `char[2]`
    /// 的尺寸 = 解码字节数 + 1 (终结符); 转义按字节数计, 不能 `chars().count()`。
    #[test]
    fn fold_sizeof_string_literal_is_scope_independent() {
        // 文件作用域: `sizeof "define" - 1` 整体折成字面量 6。
        let src = b"unsigned short a = sizeof \"define\" - 1;\n\
                    unsigned short b = sizeof \"ab\";\n\
                    unsigned short c = sizeof \"a\\nb\";\n\
                    unsigned short d = sizeof \"\";\n\
                    unsigned short e = sizeof \"xy\" \"z\";\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let init_of = |want: &str| {
            decls.iter().find_map(|d| match d {
                CppDecl::GlobalVar { name, init, .. } if name == want => init.clone(),
                _ => None,
            })
        };
        // a: sizeof "define"(8) - 1 = 6
        assert!(matches!(init_of("a"), Some(CppExpr::IntLit(6))), "sizeof \"define\"-1");
        // b: sizeof "ab" = 3 (2 字节 + 终结符)
        assert!(matches!(init_of("b"), Some(CppExpr::IntLit(3))), "sizeof \"ab\"");
        // c: "a\nb" 解码内容 'a' + '\n' + 'b' = 3 字节 + 终结符 = 4
        // (源文本 `a\nb` 是 4 个字符, 若拿 chars().count()+1 会错算成 5)。
        assert!(matches!(init_of("c"), Some(CppExpr::IntLit(4))), "sizeof \"a\\nb\"");
        // d: sizeof "" = 1 (仅终结符)
        assert!(matches!(init_of("d"), Some(CppExpr::IntLit(1))), "sizeof \"\"");
        // e: 相邻字面量拼接 "xy" "z" 解码 3 字节 + 终结符 = 4
        assert!(matches!(init_of("e"), Some(CppExpr::IntLit(4))), "sizeof 拼接");

        // 作用域无关: 直接把 `fold_sizeof` 摆在 fn_body_depth > 0 下调用 ——
        // 字符串类型由字面量自身决定, 无局部声明遮蔽歧义, 故函数体内同样折叠。
        let str_arg = SizeofArg::Expr(Box::new(CppExpr::StrLit("abc".to_string())));
        p.fn_body_depth = 0;
        assert_eq!(p.fold_sizeof(&str_arg), Some(4), "文件作用域 sizeof 字符串");
        p.fn_body_depth = 1;
        assert_eq!(p.fold_sizeof(&str_arg), Some(4), "函数体内 sizeof 字符串必须同样折叠");
        // 对照: 非字符串、需查全局类型表的 `sizeof(表达式)` 仍受作用域门控
        // (fn_body_depth > 0 时不折叠), 确保本次只放宽了字符串这一无歧义形态。
        let id_arg = SizeofArg::Expr(Box::new(CppExpr::Ident("some_global_arr".to_string())));
        assert_eq!(p.fold_sizeof(&id_arg), None, "函数体内非字符串 sizeof 表达式仍不折");
    }

    /// D72: 从解析出的顶层 decls 里取第一条 `StaticAssert` 的 (条件是否 IntLit, 消息)。
    fn first_static_assert(decls: &[CppDecl]) -> Option<(bool, Option<String>)> {
        decls.iter().find_map(|d| match d {
            CppDecl::StaticAssert { condition, message } => {
                Some((matches!(condition, CppExpr::IntLit(_)), message.clone()))
            },
            _ => None,
        })
    }

    #[test]
    fn d72_static_assert_concat_message_is_not_opaque() {
        // 单行多段相邻拼接: 此前只吃第一段, 撞第二段时 RParen 失败→整条降级 Opaque。
        let src = b"static_assert (1, \"platform \" \"4-byte\");";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let sa = first_static_assert(&decls).expect("拼接消息的 static_assert 不应降级 Opaque");
        assert!(sa.0, "条件 `1` 应折成 IntLit");
        // 各段 strip 后拼接、按既有约定重新包上外层引号。
        assert_eq!(sa.1.as_deref(), Some("\"platform 4-byte\""), "消息为拼接后的单串");
    }

    #[test]
    fn d72_static_assert_multiline_concat_message() {
        // 跨行多段拼接 (identifiers.cc:122 原形)。
        let src = b"static_assert (1 == 1,\n  \"a\"\n  \"b\"\n  \"c\");\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let sa = first_static_assert(&decls).expect("跨行拼接消息的 static_assert 不应降级 Opaque");
        assert_eq!(sa.1.as_deref(), Some("\"abc\""));
    }

    #[test]
    fn d72_static_assert_single_message_format_stable() {
        // 护栏: 单串消息修复后须与改前逐字节一致 (带外层引号), 零格式漂移。
        let src = b"static_assert (1, \"solo\");";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let sa = first_static_assert(&decls).expect("单串 static_assert 仍解析");
        assert_eq!(sa.1.as_deref(), Some("\"solo\""), "单串消息格式与改前一致");
    }

    #[test]
    fn d72_static_assert_nonstring_message_still_rejected() {
        // 反护栏: 消息走 parse_expr 不得把任意表达式当消息静默接受 —— 非字符串
        // 形态必须仍被拒 (不产生 StaticAssert decl)。
        let src = b"static_assert (1, foo);";
        let mut p = CppParser::new(src, "test.cpp");
        let has_sa = match p.parse_top_level() {
            Ok(decls) => decls
                .iter()
                .any(|d| matches!(d, CppDecl::StaticAssert { .. })),
            Err(_) => false,
        };
        assert!(!has_sa, "非字符串消息必须被拒, 不得静默接受为 StaticAssert");
    }

    /// M54: `&&` / `||` / 三元也必须参与常量折叠 —— 否则
    /// `static_assert(A && B)` 只会报“不可求值”警告而放行, 常量上下文里的
    /// 逻辑表达式形同未实现。
    #[test]
    fn fold_int_const_expr_handles_logic_and_ternary() {
        let src = b"enum { A = 1 && 2, B = 0 || 3, C = 1 ? 7 : 9, D = (2 > 1) && (3 > 4) };";
        let mut p = CppParser::new(src, "test.cpp");
        p.parse_top_level().unwrap();
        assert_eq!(p.int_const_value("A"), Some(1));
        assert_eq!(p.int_const_value("B"), Some(1));
        assert_eq!(p.int_const_value("C"), Some(7));
        assert_eq!(p.int_const_value("D"), Some(0));
    }

    /// M54: “转换失败即不登记”的两条边界 —— 同名不同参的重载两边一起拉黑,
    /// 体内有解释器无法建模的语句 (`do {} while ()`) 则整函数不登记。两者都
    /// 只能**不折叠** (退回运行期路径), 绝不拿近似值当常量。
    #[test]
    fn constexpr_fn_registration_refuses_ambiguous_and_unsupported() {
        let overloads = b"constexpr int f(int x) { return x + 1; }\n\
                          constexpr int f(int x, int y) { return x * y; }\n";
        let mut p = CppParser::new(overloads, "test.cpp");
        p.parse_top_level().unwrap();
        assert!(
            !p.constexpr_fns().contains_key("f"),
            "同名不同参的 constexpr 重载必须两边都废除"
        );

        let unsupported = b"constexpr int g(int x) { do { x = x + 1; } while (x < 10); return x; }";
        let mut p = CppParser::new(unsupported, "test.cpp");
        p.parse_top_level().unwrap();
        assert!(!p.constexpr_fns().contains_key("g"), "体内有不可转换语句时不得登记");

        // 正向对照: 可建模的循环/递归函数正常登记
        let ok = b"constexpr int tri(int n) { int s = 0; for (int i = 1; i <= n; i = i + 1) { s = s + i; } return s; }";
        let mut p = CppParser::new(ok, "test.cpp");
        p.parse_top_level().unwrap();
        assert!(p.constexpr_fns().contains_key("tri"));
    }

    /// 成员路径: `int m_a, *m_p, m_b;` 必须展开成 3 个字段 (旧实现只留
    /// 第一个名字, 剩下的静默丢失 -> 下游 "member not found").
    #[test]
    fn member_multi_init_declarator_expands_to_n_fields() {
        let src = b"struct S { int m_a, *m_p, m_b; };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let members = match decls
            .iter()
            .find(|d| matches!(d, CppDecl::Class(_)))
            .expect("应有类声明")
        {
            CppDecl::Class(c) => &c.members,
            other => panic!("预期 class, 实得 {:?}", other),
        };
        let fields: Vec<(String, MangleType)> = members
            .iter()
            .filter_map(|m| match m {
                CppDecl::MemberVar { name, ty, .. } => Some((name.clone(), ty.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(fields.len(), 3, "实得 {:?}", members);
        assert_eq!(fields[0], ("m_a".to_string(), MangleType::Int));
        assert_eq!(fields[1], ("m_p".to_string(), MangleType::ptr(Box::new(MangleType::Int))));
        assert_eq!(fields[2], ("m_b".to_string(), MangleType::Int));
    }

    /// typedef 也是「decl-specifier + init-declarator 列表」: `typedef int C, *P,
    /// Arr[4];` 必须展开成 3 个别名, 且各自持有自己的指针 / 数组层级
    /// (`C` 是 `int`, 不跟着第一个 declarator 变 `int*`)。
    #[test]
    fn typedef_multi_init_declarator_expands_to_n_aliases() {
        let src = b"typedef int C, *P, Arr[4];\nint main() { return 0; }";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let aliases: Vec<(String, MangleType)> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Typedef { name, target } => Some((name.clone(), target.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(aliases.len(), 3, "实得 {:?}", decls);
        assert_eq!(aliases[0], ("C".to_string(), MangleType::Int));
        assert_eq!(aliases[1], ("P".to_string(), MangleType::ptr(Box::new(MangleType::Int))));
        assert_eq!(
            aliases[2],
            ("Arr".to_string(), MangleType::Array(Box::new(MangleType::Int), 4))
        );
        // 类型名登记不依赖「`;` 前最后一个 Ident」那份启发式扫描:
        // 逗号之前的 `C` 也必须能被 `sizeof(C)` 认成类型.
        assert!(p.is_known_type_name("C"));
        assert!(p.is_known_type_name("P"));
        assert!(p.is_known_type_name("Arr"));
    }

    #[test]
    fn parse_class_with_ctor_and_dtor() {
        let src = b"class Foo { public: Foo(); ~Foo(); int bar(); };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Class(c) => {
                assert_eq!(c.name, "Foo");
                assert_eq!(c.members.len(), 3);
            },
            _ => panic!("expected class"),
        }
    }

    #[test]
    fn mangle_ctor_via_mangle_module() {
        let n = NestedName::from_dotted(vec!["Foo".into()]);
        let m = crate::cpp::mangle::mangle_ctor(&n, &[MangleType::Int], 1);
        assert_eq!(m, "_ZN3FooC1Ei");
    }

    #[test]
    fn parse_namespace() {
        let src = b"namespace std { class vector { public: int x; }; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Namespace { name, body } => {
                assert_eq!(name.as_deref(), Some("std"));
                assert_eq!(body.len(), 1);
            },
            _ => panic!("expected namespace, got {:?}", d[0]),
        }
    }

    /// 缺陷: glibc++ 头写 `namespace std _GLIBCXX_VISIBILITY(default) { ... }`,
    /// 名字与 `{` 之间夹了一个属性说明符 (展开后为 `__attribute__(...)`, 未展开
    /// 时为 `IDENT(args)`)。之前顶层分发不容忍 → 整条 namespace 降级 Opaque,
    /// native 硬错。修复后三种属性形态都必须解析成 Namespace 而非 Opaque。
    #[test]
    fn parse_namespace_with_attributes() {
        let cases = [
            b"namespace std __attribute__((__visibility__(\"default\"))) { struct A {}; }"
                .as_slice(),
            b"namespace [[gnu::hidden]] bar { struct B {}; }".as_slice(),
            b"namespace VISIBLE(default) { struct C {}; }".as_slice(),
        ];
        for src in cases {
            let mut p = CppParser::new(src, "test.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                matches!(&d[0], CppDecl::Namespace { .. }),
                "带属性的 namespace 不得降级 Opaque: {:?}",
                d[0]
            );
        }
    }

    /// D160: [namespace.rat] **inline namespace** 必须解析成
    /// `CppDecl::InlineNamespace` (而非降级 Opaque) —— libstdc++ `c++config.h` 的
    /// `inline namespace __cxx11 __attribute__((__abi_tag__("cxx11"))) { }` 随
    /// libcpp `errors.ii` 展开进真实语料。此前顶层分流只看 `peek == Namespace`,
    /// 以 `inline` 开头的声明落进 decl-specifier 路降级。修后顶层与嵌套
    /// (`namespace std { inline namespace ... }`) 都必须认下来。
    #[test]
    fn parse_inline_namespace() {
        let cases: &[(&[u8], &str)] = &[
            (b"inline namespace N { }", "顶层空体"),
            (b"inline namespace N __attribute__((__abi_tag__(\"cxx11\"))) { }", "尾随属性"),
            (b"inline namespace N { class X { public: int v; }; }", "带成员"),
        ];
        // 顶层直接以 `inline namespace` 开头的形态: d[0] 必是 InlineNamespace。
        // (嵌套形 `namespace std { inline namespace ... }` 的 d[0] 是外层 Namespace,
        //  不在此列, 由下方专门断言覆盖。)
        for (src, tag) in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                !matches!(&d[0], CppDecl::Opaque(_)),
                "inline namespace [{tag}] 不得降级 Opaque: {:?}",
                d[0]
            );
            assert!(
                matches!(&d[0], CppDecl::InlineNamespace { .. }),
                "inline namespace [{tag}] 应解析成 InlineNamespace: {:?}",
                d[0]
            );
        }
        // 嵌套形: 外层 std 是 Namespace, 其体内唯一成员是 InlineNamespace。
        let src = b"namespace std { inline namespace __cxx11 { struct S {}; } }";
        let mut p = CppParser::new(src, "t.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Namespace { body, .. } => {
                assert!(
                    matches!(&body[0], CppDecl::InlineNamespace { .. }),
                    "std 体内成员应是 InlineNamespace: {:?}",
                    body[0]
                );
            },
            other => panic!("外层应是 Namespace, got {other:?}"),
        }
    }

    /// Step 1 (L) 架构地基: 命名空间体里一个成员解析失败**不得**把整块
    /// 降级成一条 Opaque, 而应像顶层 [`parse_top_level`] 与类体
    /// [`parse_member_decl_with_class`] 同构地逐成员局部恢复。真实 libstdc++ 头
    /// 的 `namespace std { ... }` 上百个成员, 若整体吞成一个 Opaque, 首错永远
    /// 停在 `std {`, 无法定位到具体成员 —— 后续每项能力 (A~K) 的增量都失去
    /// 立足点。测试中 `class ;` 强制让一个成员失败, 好成员 `struct Good`
    /// 仍必须作为独立 `CppDecl::Class` 存在在命名空间体内。
    #[test]
    fn parse_namespace_body_recovers_per_member() {
        let src = b"namespace N { class ; struct Good { int g; }; } int afterNs() { return 0; }";
        let mut p = CppParser::new(src, "t.cpp");
        let d = p.parse_top_level().unwrap_or_default();
        // 关键不变量: 一个成员失败不得让整块 namespace 变成顶层的一条
        // Opaque; namespace 之后的顶层声明也必须被继续解析。两者同时验证了
        // Step 1 (L) 把失败局部化、后续每项能力能各自推进的架构前提。
        assert!(
            d.iter().any(|x| matches!(x, CppDecl::Namespace { .. })),
            "整块 namespace 被降级成顶层 Opaque, 逐成员恢复未生效: {:?}",
            d
        );
        assert!(
            d.iter().any(|x| matches!(x, CppDecl::FreeFn { .. })),
            "namespace 之后的顶层声明被拖没: {:?}",
            d
        );
    }

    /// 修复: linkage-spec 与内部声明/块之间可插入属性序列 ([dcl.attr]):
    /// glibc++ `<exception>` 大量写
    /// `extern "C++" __attribute__((__noreturn__, __always_inline__))
    ///  inline void __terminate() noexcept { ... }`。之前 `parse_linkage_spec`
    /// 只吃字符串字面量后直接要求 `{` 或落到 decl, 属性留在流里→整条降级 Opaque。
    /// 现在复用 [`skip_attribute_specifier_seq`] (与 namespace 同一真源),
    /// `[[...]]` / `__attribute__((...))` / 未展开属性宏 `IDENT(args)` 三种形态都容错。
    #[test]
    fn extern_linkage_spec_with_attributes() {
        let cases: &[&[u8]] = &[
            b"extern \"C++\" __attribute__((__noreturn__)) void f();",
            b"extern \"C\" __attribute__((__noreturn__, __always_inline__)) void g();",
            b"extern \"C++\" [[gnu::noreturn]] void h();",
            b"extern \"C\" __attribute__((__visibility__(\"default\"))) { void k(); }",
            b"extern \"C++\" VISIBLE_MACRO(args) inline void m() noexcept { }",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                !matches!(&d[0], CppDecl::Opaque(_)),
                "带属性的 linkage-spec 不得降级 Opaque: {:?}",
                d[0]
            );
        }
    }

    /// Step 2 (A) 首个增量: 非类型**参数 pack** (`typename T, T... Ints` 与
    /// `int... N`) 必须能解析。libstdc++ `integer_sequence<T, Ints...>` / `make_index_sequence<N>`
    /// 与 pair 的 piecewise ctor 签名 (`tuple<_Args1...>&`) 都依赖它 ——
    /// 修前 `--component=libcpp` 首错直接卡在 `<typename T, T... Ints>`。
    #[test]
    fn non_type_parameter_pack_parses() {
        let cases: &[&[u8]] = &[
            b"template<typename T, T... Ints> struct seq { };",
            b"template<int... N> struct iseq { };",
            b"template<typename T, int... N> struct mix { };",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                !matches!(&d[0], CppDecl::Opaque(_)),
                "非类型参数 pack 不得降级 Opaque: {:?}",
                d[0]
            );
        }
    }

    /// Step 8 (F) 地基: `skip_specifiers` 单一真源现在同时消化
    /// `noexcept` / `override` / `final` 与其后的 GNU 属性 / C++11 `[[...]]`。
    /// libcpp 卡点形态 `void terminate() noexcept __attribute__((__noreturn__));`
    /// 直接依赖。修前仅能吃 “属性在 noexcept 之前” 一种顺序。
    #[test]
    fn function_declarator_trailing_attributes_parses() {
        let cases: &[&[u8]] = &[
            b"void f() noexcept __attribute__((__noreturn__));",
            b"void g() noexcept [[gnu::noreturn]];",
            b"struct B { virtual void m() noexcept __attribute__((__pure__)); };",
            b"void h() override __attribute__((__always_inline__));",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "后置属性形态不得降级 Opaque: {:?}",
                d
            );
        }
    }

    /// D159: **局部(块作用域)声明**也要消费声明符 `()` / 名字之后的尾随
    /// `noexcept` 与后置属性, 与顶层 [`Self::skip_specifiers`] 单一真源对齐。
    /// 真实触发源: libstdc++ `c++config.h` 的
    /// `void terminate() noexcept __attribute__((__noreturn__));`(随 libcpp
    /// `errors.ii` 展开进真实语料), 修前整条降级 `OpaqueStmt(noreturn/cold)`;
    /// 局部变量 `int x __attribute__((__unused__));` 同形, 修前把 `__unused__`
    /// 当表达式读回。顶层三形早在
    /// [`function_declarator_trailing_attributes_parses`] 覆盖, 本测试守住局部这条路。
    #[test]
    fn local_declarator_trailing_noexcept_attributes_parses() {
        let cases: &[(&[u8], &str)] = &[
            (b"void w1() { void f() noexcept __attribute__((__noreturn__)); }", "w1"),
            (b"void w2() { void g() noexcept [[gnu::noreturn]]; }", "w2"),
            (b"void w3() { int x __attribute__((__unused__)); (void)x; }", "w3"),
        ];
        for (src, name) in cases {
            let stmts = fn_body_stmts(src, name);
            assert!(
                !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
                "局部声明尾随 noexcept/属性不得降级 OpaqueStmt [{name}]: {stmts:?}"
            );
            assert_no_error_diag(src);
        }
    }

    /// D162: 声明符 `()` 之后的**旧式动态异常规格** `throw()` / `throw(T)` 也要被
    /// 单一真源 [`Self::skip_specifiers`] 消费, 顶层与局部两条路都不降级。
    /// 真实触发源: libstdc++ `c++config.h` 的
    /// `new_handler set_new_handler(new_handler) throw();`(随 libcpp `errors.ii`
    /// line 1292 展开进真实语料), 修前整条降级 `Opaque`。dcc IR 不建模异常规格
    /// (与属性/`abi_tag` 不进 codegen 一致), 故只钉「不被降级」, 不校验语义回录。
    /// 语句级再抛出 `throw expr;` 由另一条路处理、不经本后置位(回归隔离)。
    #[test]
    fn declarator_trailing_throw_exception_spec_parses() {
        // 顶层自由函数声明: throw() / throw(T) 都不降级 Opaque。
        let top: &[&[u8]] = &[
            b"void t1f() throw();",
            b"void t4f() throw(int);",
            b"typedef void (*nh)(); nh t5set(nh) throw();",
        ];
        for src in top {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "顶层声明符尾随 throw() 不得降级 Opaque: {:?}",
                d
            );
        }
        // 块作用域(语句级)声明: 同一条尾流, 不得降级 OpaqueStmt。
        let local: &[(&[u8], &str)] = &[
            (b"void w1() { void f() throw(); }", "w1"),
            (b"void w2() { void g() throw(int); }", "w2"),
        ];
        for (src, name) in local {
            let stmts = fn_body_stmts(src, name);
            assert!(
                !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
                "局部声明符尾随 throw() 不得降级 OpaqueStmt [{name}]: {stmts:?}"
            );
            assert_no_error_diag(src);
        }
    }

    /// D163: 运算符函数(尤其分配函数 `operator new` / `operator delete`)声明符之后
    /// 的尾随修饰(`__attribute__(...)` / `noexcept` / `throw(...)` / 前缀 `[[...]]`)
    /// 必须与自由函数同经 `skip_specifiers` 单一真源消费, 不得整条降级 Opaque。
    /// 真实触发源: libstdc++ `c++config.h` 的
    /// `[[__nodiscard__]] void* operator new(std::size_t) __attribute__((...))` 与
    /// `void operator delete(void*) noexcept;`(errors.ii line 1300), 修前 `parse_operator_fn`
    /// 只 skip_cv_qual → 尾随属性/noexcept 撞上 `;` 检查失败转 parse_body → Opaque。
    /// 逐因子隔离坐实前缀 `[[...]]`/双下划线拼法是红鱼, 唯「operator new + 尾随修饰」为真凶。
    #[test]
    fn operator_fn_trailing_attributes_noexcept_parses() {
        let cases: &[&[u8]] = &[
            b"void* operator new(unsigned long) __attribute__((__malloc__));",
            b"void operator delete(void*) noexcept;",
            b"[[__nodiscard__]] void* operator new(unsigned long) __attribute__((__externally_visible__, __malloc__));",
            b"void* operator new[](unsigned long) throw();",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "运算符函数尾随属性/noexcept/throw 不得降级 Opaque: {:?}",
                d
            );
            assert!(
                d.iter().any(|x| matches!(x, CppDecl::OperatorFn { .. })),
                "应解析成 OperatorFn 而非其它: {:?}",
                d
            );
        }
    }

    /// D164: C++17 `inline` 变量(如 libstdc++ `c++config.h` 的
    /// `inline constexpr size_t hardware_destructive_interference_size = 64;`,
    /// 随 libcpp `errors.ii` line 1403 展开)的声明符前缀 `inline` 必须与
    /// `static`/`const`/`volatile`/`constexpr` 同经 [`Self::parse_global_var_decl`] 的
    /// 说明符循环消费。修前本循环独漏 `inline`, 前导 `inline` 落到 `parse_mangle_type`
    /// 失败 → 顶层容错降级 `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration`。
    /// 逐因子隔离坐实真凶唯「变量上的 `inline`」: `int x = 1;` / `constexpr int x = 1;`
    /// 修前即过, `inline int x = 1;` / `inline constexpr int x = 1;` 修前挂(两种
    /// `inline`/`constexpr` 次序都挂)。`inline` 的跨 TU 链接性合并不在 dcc 建模
    /// 范围(与 `inline` 函数不改变发射、属性/异常规格不进 codegen 的既有取舍一致),
    /// 故只钉「解析成 GlobalVar、不降级 Opaque」, 不校验语义回录。
    #[test]
    fn inline_variable_global_decl_parses() {
        let cases: &[&[u8]] = &[
            b"inline int x = 1;",
            b"inline constexpr int x = 1;",
            b"constexpr inline int x = 1;",
            b"typedef unsigned long size_t; inline constexpr size_t hdis = 64;",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "inline 变量不得降级 Opaque: {:?}",
                d
            );
            assert!(
                d.iter().any(|x| matches!(x, CppDecl::GlobalVar { .. })),
                "inline 变量应解析成 GlobalVar: {:?}",
                d
            );
        }
    }

    /// D165: 前导存储说明符(`inline` / `static`)之后的 `constexpr` 必须被顶层
    /// 「函数 vs 变量」前瞻跳过, 使 `inline constexpr double abs(double)` 这类
    /// 自由函数正确交 `parse_free_fn`(而 `constexpr` 语义仍由其留住)。修前瞻停在
    /// `constexpr`(非 Ident)上、name_pos 落错位 → 误路由 `parse_global_var_decl` →
    /// 函数声明符 `(` 使 `finish_global_var` 失败 → 整条降级 `Opaque`(libstdc++
    /// `std_abs.h` 的 `inline constexpr double abs(double)`, errors.ii line 3336)。
    /// 逐因子隔离坐实真凶是「先 `inline`/`static` 后 `constexpr` 落函数」：裸
    /// `constexpr double f(double)` 与 `inline double f(double)` 修前即过(走 :4179/
    /// :4159 另一路), 而 `inline constexpr`/`static constexpr` 落函数与 `inline
    /// constexpr` 只声明不定义同挂。`inline constexpr int x`(变量)仍应落 `GlobalVar`。
    #[test]
    fn inline_or_static_before_constexpr_fn_parses() {
        // 先 inline/static 后 constexpr 的自由函数: 不降级 Opaque, 产出 FreeFn。
        let fns: &[&[u8]] = &[
            b"inline constexpr double abs(double x) { return __builtin_fabs(x); }",
            b"inline constexpr int f(int x) { return x; }",
            b"static constexpr int f(int x) { return x; }",
            b"inline constexpr int decl(int x);",
        ];
        for src in fns {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "inline/static ＋ constexpr 函数不得降级 Opaque: {:?}",
                d
            );
            assert!(
                d.iter().any(|x| matches!(x, CppDecl::FreeFn { .. })),
                "应解析成 FreeFn: {:?}",
                d
            );
        }
        // 先 inline/static 后 constexpr 的变量: 仍应落 GlobalVar(D164 回归隔离)。
        let vars: &[&[u8]] = &[
            b"inline constexpr int x = 1;",
            b"static constexpr int x = 1;",
        ];
        for src in vars {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "inline/static ＋ constexpr 变量不得降级 Opaque: {:?}",
                d
            );
            assert!(
                d.iter().any(|x| matches!(x, CppDecl::GlobalVar { .. })),
                "应仍解析成 GlobalVar: {:?}",
                d
            );
        }
    }

    /// cpplib.h 写 `extern enum cpp_token_fld_kind cpp_token_val_index
    /// (const cpp_token *tok);` —— `enum <Tag>` 作返回类型。修前顶层分发
    /// 将 `enum ...` 无条件送到 parse_enum_decl → 遇到 `E foo()` 失败→
    /// 整条降级 Opaque。现在只有定义/opaque 声明形态 (`{`/`;`/`:`) 走定义分支，
    /// elaborated 用法落到 is_type_kw_or_spec 当类型开头处理。
    #[test]
    fn elaborated_enum_return_type_parses() {
        let cases: &[&[u8]] = &[
            b"enum E { A }; extern enum E foo();",
            b"enum E { A }; enum E foo() { return A; }",
            b"enum E { A }; struct S { enum E member; };",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "elaborated enum 类型不得降级 Opaque: {:?}",
                d
            );
        }
    }

    /// libcpp `internal.h:556` 写 `class mkdeps *deps;` 作类字段, 又写
    /// `extern class mkdeps *deps_init (void);` 作顶层函数返回类型。
    /// 修前 `parse_mangle_type` 专意剥除 `class` tag key (legacy C 输出旧
    /// 需求: 否则拼出 `struct class mkdeps`), 但 legacy 路径已下线且 tag
    /// key 丢失使 sema `elaborated_tag_kind()` 无法区分「首次引入 tag」(B4
    /// 按需登记为不完整类) 与「未声明名字」。现在 `class` 与 `struct`/
    /// `union`/`enum` 同形式保留 tag key，下面三种形态都不再报 `unknown class type: mkdeps`。
    #[test]
    fn elaborated_class_tag_preserved_end_to_end() {
        let cases: &[&[u8]] = &[
            b"class mkdeps *get(void);",
            b"extern class mkdeps *get(void);",
            b"void h(class mkdeps *d);",
            b"struct S { class mkdeps *deps; };",
        ];
        for src in cases {
            let mut p = CppParser::new(src, "t.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                d.iter().all(|x| !matches!(x, CppDecl::Opaque(_))),
                "elaborated class tag 形态不得降级 Opaque: {:?}",
                d
            );
        }
    }

    #[test]
    fn parse_inherit() {
        let src = b"class Base { public: int x; }; class Derived : public Base { public: int y; };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[1] {
            CppDecl::Class(c) => {
                assert_eq!(c.name, "Derived");
                assert_eq!(c.bases.len(), 1);
                assert_eq!(c.bases[0].name, "Base");
                assert_eq!(c.bases[0].access, Access::Public);
            },
            _ => panic!("expected class"),
        }
    }

    #[test]
    fn parse_try_catch_throw() {
        let src = b"void f() { try { throw 1; } catch (int x) { } }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        // 这里仅验证解析不报错
        assert!(d.len() == 1);
    }

    #[test]
    fn parse_template_decl() {
        let src = b"template <typename T> T id(T x) { return x; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(matches!(&d[0], CppDecl::Template { .. }));
    }

    /// Step 2 / B5: 偏特化实参列表里的**嵌套 template-id** 必须按尖括号配平扫描。
    ///
    /// 根因不是"某个名字没认", 而是 `>>` 的切词: 词法器把 `A<B<T>>>` 尾部发成
    /// `Shr` + `Gt`, 而按 [temp.names]/4 那个 `Shr` 是**两层** template-id 各自闭合。
    /// 旧实现 `depth -= 1` 少算一层, 扫描越过 `{};` 一路跑到文件尾, 整条声明冒泡到
    /// 顶层容错降级成 `CppDecl::Opaque`, native 后端硬报 `unsupported opaque
    /// declaration` —— `tests/fixtures/cpp/enhanced_sfinae.cpp` 第 70-71 行的
    /// `void_t` 检测惯用法就是这么卡住的。
    #[test]
    fn partial_spec_pattern_balances_nested_template_id() {
        let src = b"template <typename T, typename = void> struct has_value_type {};\n\
                    template <typename T> struct has_value_type<T, void_t<typename T::value_type>> : true_type {};\n\
                    int tail() { return 1; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "嵌套 template-id 的偏特化不得降级成 Opaque: {:?}",
            d.iter()
                .filter(|x| matches!(x, CppDecl::Opaque(_)))
                .map(|x| format!("{x:?}"))
                .collect::<Vec<_>>()
        );
        // 3 条顶层声明: 主模板 / 偏特化 / tail 函数 —— 少一条说明扫描吃过了头。
        assert_eq!(d.len(), 3, "偏特化后面的声明被吞掉了: {d:?}");
        let spec = d
            .iter()
            .find_map(|x| match x {
                CppDecl::PartialSpec { pattern_text, .. } => Some(pattern_text.clone()),
                _ => None,
            })
            .expect("偏特化应登记成 PartialSpec");
        // pattern 用**拼写**还原 (旧实现的 Debug 格式会把 `typename` 打成
        // `Kw(Typename, 12)` 这种带逗号的串, 破坏 split(',') 约定)。
        assert!(
            spec.contains("void_t") && spec.contains("typename") && !spec.contains("Kw("),
            "pattern 文本不对: {spec}"
        );
        // 尾部的 `>` 属于内层 template-id, 必须留在 pattern 里, 但不能把外层也提前闭合
        assert!(spec.contains('>'), "内层 template-id 的收尾丢了: {spec}");
        assert!(!spec.contains("true_type") && !spec.contains('{'), "扫描越过了实参列表: {spec}");
    }

    #[test]
    fn parse_lambda() {
        let src = b"void f() { auto g = [](int x) { return x; }; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(d.len() == 1);
        assert_eq!(p.lambdas.len(), 1);
    }

    #[test]
    fn parse_operator_overload() {
        let src = b"class Vec { public: Vec operator+(Vec const& other) { return *this; } };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(d.len() == 1);
    }

    #[test]
    fn parse_concept() {
        let src = b"template <typename T> concept Integral = sizeof(T) <= 8;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        // outer is Template wrapping Concept
        if let CppDecl::Template { decl, .. } = &d[0] {
            assert!(matches!(decl.as_ref(), CppDecl::Concept { .. }));
        } else {
            panic!("expected Template wrapping Concept");
        }
    }

    #[test]
    fn parse_concept_with_requires_expression_body() {
        // M51: 概念体里带 requires-expression 时, 真正的收尾分号在 `{}` 之外.
        // 旧实现撞到 `a + a;` 里那个分号就停, 残留 `} ;` 被降级成 Opaque 声明,
        // 概念没登记进注册表 (表现为 "unsupported opaque declaration: ;").
        let src = b"template <typename T> concept Addable = requires (T a) { a + a; };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert_eq!(d.len(), 1, "不应残留容错产生的额外声明: {d:?}");
        let CppDecl::Template { decl, .. } = &d[0] else {
            panic!("expected Template, got {:?}", d[0])
        };
        let CppDecl::Concept { name, body_text } = decl.as_ref() else {
            panic!("expected Concept, got {decl:?}")
        };
        assert_eq!(name, "Addable");
        assert!(body_text.starts_with("requires"), "{body_text}");
        assert!(body_text.contains('+'), "{body_text}");
        assert!(body_text.ends_with('}'), "约束体被截断: {body_text}");
    }

    #[test]
    fn parse_requires_clause_captured_in_full() {
        // M51: `requires` 子句必须完整捕获并交到 TemplateDecl.requires,
        // 否则实例化阶段无从求值约束 (concept 过滤直接失效).
        let src = b"template <typename T> requires Integral<T> T identity(T x) { return x; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        let CppDecl::Template { requires, decl, .. } = &d[0] else {
            panic!("expected Template, got {:?}", d[0])
        };
        let cond = requires.clone().expect("requires 子句必须被捕获");
        assert!(cond.contains("Integral"), "{cond}");
        assert!(cond.contains('<') && cond.contains('>'), "实参表丢失: {cond}");
        assert!(
            matches!(decl.as_ref(), CppDecl::FreeFn { .. }),
            "被约束的函数声明未保留: {decl:?}"
        );
    }

    #[test]
    fn deep_template_nesting_is_a_fatal_parse_error() {
        // M51: 超深嵌套必须是硬错误 (is_fatal), 不参与"跳到分隔符后继续"的
        // 容错恢复 —— 否则整棵超深类型会被降级成超长 Opaque 原文, 既丢了
        // C0004 诊断码, 又拖慢后续阶段 (表现为挂起).
        let depth = MAX_TEMPLATE_DEPTH as usize + 1;
        let mut src = String::new();
        src.push_str("int take(");
        src.push_str(&"Wrap<".repeat(depth));
        src.push_str("int");
        src.push_str(&">".repeat(depth));
        src.push_str("* p);");
        // 深度上限 900 意味着报错前递归链就有 901 帧, `cargo test` 默认的
        // 2MiB 线程栈不够 (真实的 dcc 二进制跑在 8MiB 主线程栈上),
        // 故显式给足栈空间复现真实运行条件.
        let err = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let mut p = CppParser::new(src.as_bytes(), "test.cpp");
                p.parse_top_level()
                    .expect_err("超 MAX_TEMPLATE_DEPTH 应报错")
            })
            .expect("spawn big-stack thread")
            .join()
            .expect("parser thread must not panic");
        assert!(
            matches!(err, CppParseError::TemplateDepthExceeded { .. }),
            "应报 TemplateDepthExceeded, 实际 {err:?}"
        );
        assert!(err.is_fatal(), "深度超限必须是硬错误: {err:?}");
    }

    #[test]
    fn parse_class_template_full_specialization() {
        // M51: `template <> struct X<int> { ... }` 是 `<stdfloat>` / `<print>` 等
        // 标准头的惯用法. 旧实现 (G13) 以为 `<>` 之后直接是名字, expect_ident()
        // 撞在 struct 关键字上报错 -> 整个 namespace std 降级成 Opaque,
        // native 后端只能硬拒 (一个未解析声明拖垮一整个头).
        //
        // 本用例同时钉住全特化建模的三个要点:
        //   * 特化实参来自名字之后的 `<int>` (不是 `template<>` 里);
        //   * 特化体自己的基类子句必须保留 (全特化不从主模板继承基类);
        //   * 成员种类必须原样保留 (成员函数 + `enum { value = 7 }` trait 惯用法).
        let src = b"template <typename T> struct formatter { int f(T v) const { return 0; } }; \
                    struct base_formatter { int pad; }; \
                    template <> struct formatter<int> : base_formatter { \
                        int f(int v) const { return 1; } \
                        enum { value = 7 }; \
                    };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert_eq!(d.len(), 3, "不应残留容错 Opaque: {:?}", d);
        assert!(matches!(&d[0], CppDecl::Template { .. }), "{:?}", d[0]);
        let CppDecl::FullSpec {
            specific_args,
            has_body,
            class,
        } = &d[2]
        else {
            panic!("expected FullSpec, got {:?}", d[2])
        };
        assert!(*has_body, "带定义体的全特化必须 has_body = true");
        assert_eq!(class.name, "formatter");
        // 实参写在名字之后, 必须被收集 (否则 find_full_spec 永不匹配)
        assert_eq!(specific_args.as_slice(), &[MangleType::Int], "{specific_args:?}");
        assert_eq!(class.bases.len(), 1, "特化体基类子句丢失: {:?}", class.bases);
        assert_eq!(class.bases[0].name, "base_formatter");
        assert_eq!(class.members.len(), 2, "特化体成员丢失: {:?}", class.members);
        assert!(matches!(&class.members[0], CppDecl::MemberFn { .. }), "{:?}", class.members[0]);
        assert!(matches!(&class.members[1], CppDecl::Enum { .. }), "{:?}", class.members[1]);
    }

    /// D201: [temp.spec]/6 —— 显式特化可以**只声明、不定义**。
    ///
    /// 根因 (真源在 `parse_full_specialization`): 全特化解析器无条件要求 `{`,
    /// 于是 `template<> class allocator<void>;` 在 `;` 处失败, 冒泡到
    /// `parse_top_level` 的容错分支, 整条降级成 `CppDecl::Opaque`, sema 硬报
    /// `unsupported opaque declaration: <> class allocator<void>;` —— 一个声明
    /// 拖垮整份 TU。真实触发源是替身头 `bits/memoryfwd.h:66`
    /// (`template<> class allocator<void>;`, 每一份包含 `<new>` / `<type_traits>`
    /// 的 GCC C++ TU 都会拉进来; 在 bisect 真实预处理过的 `gcc/genattr-common.cc`
    /// 时是首错)。
    #[test]
    fn d201_explicit_specialization_declaration_without_body_parses() {
        let src = b"template<typename T> class allocator; \
                    template<> class allocator<void>; \
                    int x;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "只有声明的显式特化不得降级 Opaque: {:?}",
            d.iter()
                .filter(|x| matches!(x, CppDecl::Opaque(_)))
                .map(|x| format!("{x:?}"))
                .collect::<Vec<_>>()
        );
        // 3 条顶层声明: 主模板前置声明 / 特化**声明** / `int x;`
        assert_eq!(d.len(), 3, "声明序列被吞或凭空多出一枚: {d:?}");
        let CppDecl::FullSpec {
            specific_args,
            has_body,
            class,
        } = &d[1]
        else {
            panic!("expected FullSpec, got {:?}", d[1])
        };
        assert!(!*has_body, "无定义体的特化必须标成 has_body = false");
        assert_eq!(class.name, "allocator", "被特化的主模板名必须留住");
        assert_eq!(
            specific_args.as_slice(),
            &[MangleType::Void],
            "特化实参仍来自名字之后的 <void>: {specific_args:?}"
        );
        // 声明形态**不携带任何类体信息**: 成员/基类恒空, 由 has_body 区分,
        // 而不是靠「members 为空」这种与真正的空类体不可区分的形态。
        assert!(class.members.is_empty() && class.bases.is_empty());
    }

    /// D201: 声明形态的判据必须是「实参表之后直接 `;`」。
    /// `template<> struct A<int> : B;` 在 [temp.expl.spec]/2 里不合法
    /// (explicit-specialization 就是一条 declaration, 基类子句只与定义体同现),
    /// 必须保持**原有硬诊断**而不是被新分支静默接受。
    #[test]
    fn d201_explicit_specialization_with_base_clause_but_no_body_stays_error() {
        let src = b"template<typename T> struct A; struct B; \
                    template<> struct A<int> : B;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "带基类子句却无定义体的特化必须仍然是**可名的**解析失败, 不得静默接受: {d:?}"
        );
    }

    /// D201: 「先定义、之后又补一句声明」是同一条规则的另一种书写序
    /// ([temp.spec]/6 + [basic.link]/6: 声明与定义合并为同一个实体)。
    /// 两条声明都必须解析成 FullSpec, 且**有定义体的只有那一条**。
    #[test]
    fn d201_explicit_specialization_declaration_after_definition_parses() {
        let src = b"template<typename T> struct A { long w; }; \
                    template<> struct A<void> { int w; }; \
                    template<> struct A<void>; \
                    int x;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "定义之后的特化声明不得降级 Opaque: {d:?}"
        );
        let specs: Vec<bool> = d
            .iter()
            .filter_map(|x| match x {
                CppDecl::FullSpec { has_body, class, .. } if class.name == "A" => Some(*has_body),
                _ => None,
            })
            .collect();
        assert_eq!(specs.len(), 2, "两条特化声明都要留住: {specs:?}");
        assert_eq!(
            specs.iter().filter(|b| **b).count(),
            1,
            "恰好一条携带定义体 (另一条只是声明), 否则就会发出第二枚实体: {specs:?}"
        );
    }

    /// D201-B: [dcl.spec.auto]/1 —— `decltype(auto)` 是**推导返回类型**的另一种
    /// 拼写, 与裸 `auto` 同一条文法。此前顶层「函数 vs 变量」前瞻的 token 集合
    /// (`is_type_kw_or_spec`) 不含 `CppKw::Decltype`, 于是
    /// `decltype(auto) g(int& x) { return x; }` 既不进 Ident 支也不进类型关键字支,
    /// 掉到 `parse_global_var_decl` 失败 → 顶层容错降级 Opaque, sema 硬报
    /// `unsupported opaque declaration: (auto) g` (词法器已把 `decltype` 收进
    /// `peek`, 故原文从 `(` 起算)。
    ///
    /// 本用例只钉**语法**: 返回类型必须编码成 `MangleType::DecltypeAuto` 叶子,
    /// 由 sema 既有的 `deduced_ret_mode` / `DeduceRet::DecltypeAuto` 消费
    /// ([dcl.type.auto.deduct]/3 保留引用性, 见 sema 的 d201b 用例)。
    /// 语义那一半 D176-C 已经实现, 这里刻意**不**再写第二条推导路径。
    #[test]
    fn d201b_decltype_auto_deduced_return_type_parses() {
        let src = b"int gl; decltype(auto) g(int& x) { return x; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "decltype(auto) 返回类型的函数定义不得降级 Opaque: {:?}",
            d
        );
        let CppDecl::FreeFn { ret, name, .. } = &d[1] else {
            panic!("expected FreeFn, got {:?}", d[1])
        };
        assert_eq!(name, "g");
        assert_eq!(
            *ret,
            MangleType::DecltypeAuto,
            "返回类型必须是 DecltypeAuto 叶子 (与 Auto 区分, 推导规则不同)"
        );
    }

    /// D201-B: 声明符前的 `*` / `&` 修饰按书写序逐层套回, 与 D171 的裸 `auto`
    /// 共用同一个折叠循环 (`parse_free_fn` 里 `saw_auto || saw_decltype_auto`)。
    /// sema 的 D69 「Pointer..(推导叶子)」识别臂因此对两种拼写同形可用。
    #[test]
    fn d201b_decltype_auto_with_pointer_and_reference_declarator() {
        let cases: &[(&[u8], MangleType)] = &[
            (
                b"int gl; decltype(auto) *p(int& x) { return &x; }",
                MangleType::ptr(Box::new(MangleType::DecltypeAuto)),
            ),
            (
                b"int gl; decltype(auto) &r(int& x) { return x; }",
                MangleType::lref(Box::new(MangleType::DecltypeAuto)),
            ),
        ];
        for (src, expect) in cases {
            let mut p = CppParser::new(*src, "test.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
                "带修饰的 decltype(auto) 声明不得降级 Opaque: {:?}",
                String::from_utf8_lossy(src)
            );
            let CppDecl::FreeFn { ret, .. } = &d[1] else {
                panic!("expected FreeFn, got {:?}", d[1])
            };
            assert_eq!(ret, expect, "指针/引用修饰没有套回叶子: {ret:?}");
        }
    }

    /// D201-B 零回归对照: `decltype(auto)` **不是**只有函数能用 —— 变量声明形态
    /// 的前瞻判据必须不成立, 路径逐字不变, 仍由 `parse_global_var_decl` 处理
    /// (修前 `decltype(auto) x = 5;` 就正常, 不能被本次分流抢走)。
    #[test]
    fn d201b_decltype_auto_variable_decl_still_routes_to_var() {
        let src = b"decltype(auto) x = 5; decltype(auto) y = x;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            d.iter().all(|x| matches!(x, CppDecl::GlobalVar { .. })),
            "变量形态必须仍是 GlobalVar (不得被函数分流抢走): {d:?}"
        );
        assert!(
            matches!(d[0], CppDecl::GlobalVar {
                ty: MangleType::DecltypeAuto,
                ..
            }),
            "变量类型必须编码成 DecltypeAuto: {:?}",
            d[0]
        );
    }

    /// D201-B: 类内 `decltype(auto) mf() { ... }`。类体分发的
    /// `is_type_kw_or_qual` 集合同样不含 `CppKw::Decltype`, 整条成员声明落到
    /// `Err(Unsupported("class member"))`, 被类体容错降级成**成员位** Opaque ——
    /// 那不会硬报错, 而是**静默丢掉这个成员**, 到调用点才报 `member 'mf' not
    /// found` (症状与根因隔了一个阶段, 比顶层那条更难查)。判据与顶层共用
    /// `at_decltype_auto_fn_start`, 返回类型走 `parse_mangle_type` 那条唯一识别支。
    #[test]
    fn d201b_in_class_decltype_auto_member_parses() {
        let src = b"int gl; struct S { decltype(auto) mf(int& x) { return x; } };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        let CppDecl::Class(c) = &d[1] else {
            panic!("expected Class, got {:?}", d[1])
        };
        assert!(
            !c.members.iter().any(|m| matches!(m, CppDecl::Opaque(_))),
            "类内 decltype(auto) 成员不得静默降级成成员位 Opaque: {:?}",
            c.members
        );
        let CppDecl::MemberFn { ret, name, .. } = &c.members[0] else {
            panic!("expected MemberFn, got {:?}", c.members[0])
        };
        assert_eq!(name, "mf");
        assert_eq!(*ret, MangleType::DecltypeAuto, "{ret:?}");
    }

    /// D206: 无名非类型形参 + 默认实参 (GCC `gcc/poly-int.h:65` 形状) —— 挡住
    /// generator 层 25/34 TU 的同一条首错 `unsupported opaque declaration:
    /// <typename T, wi::precision_type = wi::int_traits<T>::…`。
    /// 旧代码里无名 NNTP 只在「类型后直接 `>`/`,`」时被接手 (D172 臂), 类型后是 `=`
    /// 就整体回滚, 再被 `expect_ident()` 把**类型词本身**当形参名吃掉 —— 关键字类型
    /// (`int`) 或限定类型 (`wi::precision_type`) 于是整条 Err → Opaque。
    #[test]
    fn d206_unnamed_nttp_literal_default_forward_decl() {
        let src = b"template<typename T, int = 4> struct s;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "无名 NNTP 带默认实参不得降级成 Opaque: {:?}",
            d
        );
        let params = d206_find_template_params(&d, "s")
            .unwrap_or_else(|| panic!("D206AST {:?}", d));
        assert_eq!(params.params.len(), 2, "{:?}", params.params);
        let q = &params.params[1];
        assert_eq!(q.non_type, Some(MangleType::Int), "形参种类必须是 int: {q:?}");
        assert_eq!(q.default, Some(MangleType::NonType(4)), "默认值必须是 4: {q:?}");
        assert!(q.name.starts_with("_unnamed"), "无名形参必须用合成名: {q:?}");
    }

    /// D206: 真源形状 —— 形参类型是**命名空间限定的枚举**、默认值是**依赖的限定
    /// 模板静态成员** (`wi::int_traits<T>::precision_type`, [temp.param]/10-11)。
    /// 默认式当场折不出来是**正确**的 (它依赖 T), 但必须**留在 AST 里**交单态化
    /// 后代入 (`TemplateRegistry::default_at`), 绝不能再被丢弃。
    #[test]
    fn d206_unnamed_nttp_dependent_qualified_default_is_kept() {
        let src = b"namespace wi {
            enum precision_type { CONST_PRECISION, VAR_PRECISION };
            template <typename T> struct int_traits;
          }
          template<typename T, wi::precision_type = wi::int_traits<T>::precision_type>
          struct poly_coeff_traits;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "poly-int.h:65 形状不得降级成 Opaque: {:?}",
            d
        );
        let params = d206_find_template_params(&d, "poly_coeff_traits").expect("应有 Template 声明");
        assert_eq!(params.params.len(), 2, "{:?}", params.params);
        let q = &params.params[1];
        assert!(q.non_type.is_some(), "无名 NNTP 的种类必须被记录: {q:?}");
        assert!(q.default.is_some(), "依赖默认式必须留在 AST, 不许静默丢弃: {q:?}");
    }

    /// D206 回归护栏: 形参类型是**裸标识符** (枚举名) 时, 旧实现"编得过"是误parse ——
    /// 它把类型词当成形参名 (`name == "E"`), 默认值按**类型**解析后与实参比较, 于是
    /// 默认实参整条丢失。修后必须记成「无名 + 种类 E + 默认式」。
    #[test]
    fn d206_unnamed_nttp_enum_type_is_not_misparsed_as_parameter_name() {
        let src = b"enum E { EA, EB };
          template<typename T, E = EA> struct s { static const int v = 7; };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        let params = d206_find_template_params(&d, "s").expect("应有 Template 声明");
        let q = &params.params[1];
        assert_ne!(q.name, "E", "类型词 E 不得被当成形参名 (D206 前的误parse): {q:?}");
        assert!(q.non_type.is_some(), "E 是 NNTP 的**种类**: {q:?}");
        assert!(q.default.is_some(), "= EA 是默认实参: {q:?}");
    }

    /// D206 零回归: **有名** NNTP 带默认 (`unsigned int N = 4`) 走 M30.1 既有臂,
    /// 名字、种类、默认值三者逐字不变。
    #[test]
    fn d206_named_nttp_default_paths_unchanged() {
        let src = b"template<typename T, unsigned int N = 4> struct s;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        let params = d206_find_template_params(&d, "s").expect("应有 Template 声明");
        let q = &params.params[1];
        assert_eq!(q.name, "N");
        assert_eq!(q.non_type, Some(MangleType::Uint));
        assert_eq!(q.default, Some(MangleType::NonType(4)));
    }

    /// D206 零回归: 无名 NNTP **不带**默认 (D172 原形态) 与无名 pack 照旧。
    #[test]
    fn d206_unnamed_nttp_without_default_still_parses() {
        for src in [
            &b"template<typename T, int> struct s;"[..],
            &b"template<typename T, bool = true> struct s;"[..],
            &b"template<typename T, unsigned int... > struct s;"[..],
        ] {
            let mut p = CppParser::new(src, "test.cpp");
            let d = p.parse_top_level().unwrap();
            assert!(
                !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
                "{} 不得降级成 Opaque: {:?}",
                std::str::from_utf8(src).unwrap(),
                d
            );
        }
    }

    /// D206: 真 libstdc++ 的 B 族 (账本任务 #10 的原始证据) —— `<algorithm>` 的
    /// `template <typename _Tp, typename _Up, bool = sizeof(_Tp) == sizeof(_Up)>`。
    /// 默认式是**含 `==` 与 `sizeof` 的依赖常量表达式**, 词法上与「类型 + 名」毫无
    /// 区别, 旧实现因此在这条上落 Opaque (实测修前:
    /// `unsupported opaque declaration:  <typename _Tp, typename _Up, bool = sizeof(_Tp) ==`)。
    #[test]
    fn d206_libstdcxx_family_b_bool_sizeof_default_is_kept() {
        let src = b"template <typename _Tp, typename _Up, bool = sizeof(_Tp) == sizeof(_Up)>
          struct __is_memcmp_ordered_with { static const int v = 7; };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "libstdc++ B 族不得降级成 Opaque: {:?}",
            d
        );
        let params = d206_find_template_params(&d, "__is_memcmp_ordered_with")
            .unwrap_or_else(|| panic!("D206AST {:?}", d));
        assert_eq!(params.params.len(), 3, "{:?}", params.params);
        let q = &params.params[2];
        assert_eq!(q.non_type, Some(MangleType::Bool), "种类必须是 bool: {q:?}");
        assert!(q.default.is_some(), "sizeof==sizeof 的默认式必须留在 AST: {q:?}");
    }

    /// D206 测试助手: 递归 (含 namespace 体内) 找**被模板化的那个类名**对应的
    /// `CppDecl::Template` 形参表 (按名匹配, 否则会先撞上同作用域里的其它模板)。
    fn d206_find_template_params<'a>(decls: &'a [CppDecl], want: &str) -> Option<&'a TemplateArgs> {
        for d in decls {
            match d {
                CppDecl::Template { decl, params, .. } => {
                    let named = match &**decl {
                        CppDecl::Class(c) => c.name == want,
                        // 类模板的**前置声明**在 AST 里落成
                        // `Typedef { target: Class(name), name }` (既有表示, 与 D206
                        // 无关), 按名匹配时一并认下, 否则测试会漏找那条声明。
                        CppDecl::Typedef { name, .. } => name.as_str() == want,
                        _ => false,
                    };
                    if named {
                        return Some(params);
                    }
                },
                CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                    if let Some(p) = d206_find_template_params(body, want) {
                        return Some(p);
                    }
                },
                _ => {},
            }
        }
        None
    }

    #[test]
    fn parse_out_of_line_ctor_and_dtor_definitions() {
        // M55: 类外的构造/析构**定义** —— `B::B(int a) {}` / `B::~B() {}` /
        // `ns::Cls::Cls(int)`。这类写法没有 decl-specifier: `B::` 是
        // nested-name-specifier, 紧跟的 `B` 是声明符名字。旧实现把整条限定链
        // 贪心吞成返回类型, 于是在取名字处撞上 `(` 失败, 整条定义降级成 Opaque
        // (方法体与初始化列表全丢), 而旧夹具只写过**类内**定义, 从未覆盖该形式。
        let src = b"struct B { int x; B(int a); ~B(); }; \
                    B::B(int a) : x(a) {} \
                    B::~B() {} \
                    namespace ns { struct C { int v; C(int a); }; } \
                    ns::C::C(int a) : v(a) {}";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert_eq!(d.len(), 5, "应得到 5 条声明且无容错 Opaque: {:?}", d);
        assert!(matches!(&d[0], CppDecl::Class(_)));
        let CppDecl::Ctor {
            class, inits, body, ..
        } = &d[1]
        else {
            panic!("expected out-of-line Ctor, got {:?}", d[1])
        };
        assert_eq!(class, "B");
        assert_eq!(inits.len(), 1, "初始化列表丢失: {:?}", inits);
        assert_eq!(inits[0].name, "x");
        assert!(!body.is_decl, "构造体应为定义而非声明");
        let CppDecl::Dtor {
            class: dcls, body, ..
        } = &d[2]
        else {
            panic!("expected out-of-line Dtor, got {:?}", d[2])
        };
        assert_eq!(dcls, "B");
        assert!(!body.is_decl, "析构体应为定义而非声明");
        assert!(matches!(&d[3], CppDecl::Namespace { .. }));
        let CppDecl::Ctor {
            class: ccls, inits, ..
        } = &d[4]
        else {
            panic!("expected namespaced out-of-line Ctor, got {:?}", d[4])
        };
        assert_eq!(
            ccls, "ns::C",
            "类外定义的类名必须保留嵌套名说明符: 丢前缀会让 sema 解析不到类, 同名类也会撞在一起"
        );
        assert_eq!(inits.len(), 1);
    }

    #[test]
    fn parse_multi_segment_qualified_definitions() {
        // 多段限定名的类外定义: `ns::Cls::method()` / `ns::Cls::~Cls()` /
        // `a::b::Cls::method()`。旧实现的「函数 vs 变量」前瞻只认**一段**限定
        // (`Class::method(`), 多段限定名整条降级成 Opaque; 析构分支又只 pop 最后一段
        // 当类名, 丢掉命名空间前缀 (sema: unknown class 'Point')。
        let src = b"namespace geo { struct Point { int x; Point(); int sum() const; ~Point(); }; \
                    int total(const Point& p); } \
                    int geo::Point::sum() const { return x; } \
                    geo::Point::~Point() {} \
                    int geo::total(const geo::Point& p) { return p.x; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(
            !d.iter().any(|x| matches!(x, CppDecl::Opaque(_))),
            "不应有容错 Opaque: {:?}",
            d.iter()
                .filter_map(|x| match x {
                    CppDecl::Opaque(t) => Some(t.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
        let CppDecl::MemberFn {
            class, name, body, ..
        } = &d[1]
        else {
            panic!("expected namespaced out-of-line MemberFn, got {:?}", d[1])
        };
        assert_eq!(class, "geo::Point");
        assert_eq!(name, "sum");
        assert!(!body.is_decl);
        let CppDecl::Dtor { class: dcls, .. } = &d[2] else {
            panic!("expected namespaced out-of-line Dtor, got {:?}", d[2])
        };
        assert_eq!(dcls, "geo::Point", "命名空间里的类外析构必须保留限定前缀");
        // `int geo::total(...)` 的前缀是命名空间而非类: parser 只看词形, 发成
        // MemberFn{class:"geo"} 交由持有符号表的 sema 定夺 ([basic.def.outside])。
        let CppDecl::MemberFn {
            class: fcls,
            name: fname,
            ..
        } = &d[3]
        else {
            panic!("expected namespaced free-function definition, got {:?}", d[3])
        };
        assert_eq!(fcls, "geo");
        assert_eq!(fname, "total");
    }

    #[test]
    fn full_specialization_probe_keeps_primary_templates() {
        // M51: 只有 `template <>` (空参数表) 才是全特化. 旧实现"扫到闭合 > 前没看见
        // typename/class 就算全特化", 于是 `template <int N> struct Buf` (非类型
        // 形参主模板) 被吞进全特化分支, 主模板根本不进注册表.
        let src = b"template <int N> struct Buf { int cap() const { return N; } };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        let CppDecl::Template { params, decl, .. } = &d[0] else {
            panic!("expected 主模板 Template, got {:?}", d[0])
        };
        assert_eq!(params.params.len(), 1, "非类型形参丢失: {:?}", params);
        assert!(params.params[0].non_type.is_some(), "N 应记录为非类型形参");
        assert!(matches!(decl.as_ref(), CppDecl::Class { .. }), "{decl:?}");
    }

    #[test]
    fn parse_module() {
        let src = b"module foo;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(matches!(&d[0], CppDecl::Module { name: Some(_), .. }));
    }

    #[test]
    fn parse_export_module() {
        let src = b"export module foo;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(matches!(
            &d[0],
            CppDecl::Module {
                is_export: true,
                ..
            }
        ));
    }

    #[test]
    fn parse_import() {
        let src = b"import std;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(matches!(&d[0], CppDecl::Import { .. }));
    }

    #[test]
    fn parse_import_angle() {
        let src = b"import <iostream>;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        if let CppDecl::Import { path } = &d[0] {
            assert!(!path.is_empty());
        } else {
            panic!("expected Import");
        }
    }

    #[test]
    fn parse_coroutine_basic() {
        let src = b"void f() { co_await 1; co_yield 2; co_return 3; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert!(d.len() == 1);
    }

    // M26: enum 保留枚举名 + 枚举值 + 底层类型 + scoped 标记
    #[test]
    fn parse_enum_keeps_variants() {
        let src = b"enum Color { RED, GREEN = 5, BLUE };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants,
            } => {
                assert_eq!(name, "Color");
                assert!(!scoped);
                assert!(underlying.is_none());
                assert_eq!(
                    variants,
                    &vec![
                        ("RED".to_string(), None),
                        ("GREEN".to_string(), Some("5".to_string())),
                        ("BLUE".to_string(), None),
                    ]
                );
                if variants.is_empty() {
                    println!("DEBUG: variants is EMPTY!");
                } else {
                    println!("DEBUG: variants: {:?}", variants);
                }
            },
            other => panic!("expected Enum, got {:?}", other),
        }
    }

    #[test]
    fn parse_enum_scoped_with_underlying() {
        let src = b"enum class Scoped : unsigned char { A = 1, B = A + 2 };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants,
            } => {
                assert_eq!(name, "Scoped");
                assert!(scoped);
                assert_eq!(underlying.as_deref(), Some("unsigned char"));
                assert_eq!(variants.len(), 2);
                assert_eq!(variants[0], ("A".to_string(), Some("1".to_string())));
                // M54: 枚举量初值文本在 parser 就折成字面量 (与前值引用
                // `A + 2` 等价, 但下游 sema 文本求值器 / legacy C 发射只需
                // 认整数字面量, 不再重复一套求值规则).
                assert_eq!(variants[1], ("B".to_string(), Some("3".to_string())));
            },
            other => panic!("expected Enum, got {:?}", other),
        }
    }

    #[test]
    fn opaque_enum_forward_decl_stops_at_semicolon_and_keeps_following_decl() {
        // D108: `enum Name : underlying ;` 是 opaque-enum-declaration, 无枚举体。
        // 旧实现把底层类型收集循环的终止条件写成「只认 `{`」, 于是越过分号吞掉下一条
        // 声明 (直到撞上某个 `{`): GCC `coretypes.h:103` 的 `enum tree_index : unsigned;`
        // 把紧随的 `namespace pp_markup { class element; }` 吞成枚举体、`element`
        // 误成枚举量, 类 tag 彻底丢失 → 下游 `typedef pp_markup::element` 报
        // `unknown class type` (GCC generator 24 TU 墙)。本测锁死:
        // (a) opaque 枚举返回空枚举量 + 底层类型, (b) 后续声明被独立保留 (未被吞)。
        let src = b"enum tree_index : unsigned;\nnamespace pp_markup { class element; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        // 两条独立声明: 枚举 + 命名空间 (旧 bug 会把它们黏成一条枚举)。
        assert_eq!(d.len(), 2, "opaque enum 吞掉了后续声明: {:?}", d);
        match &d[0] {
            CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants,
            } => {
                assert_eq!(name, "tree_index");
                assert_eq!(underlying.as_deref(), Some("unsigned"));
                assert!(variants.is_empty(), "opaque 枚举不应有枚举量: {:?}", variants);
                assert!(!scoped);
            },
            other => panic!("expected Enum, got {:?}", other),
        }
        match &d[1] {
            CppDecl::Namespace { name, body } => {
                assert_eq!(name.as_deref(), Some("pp_markup"));
                // 命名空间体内必须是**一条 element 前向类声明** (编码为自指 Typedef,
                // target=Class("element")), 而非空、也非被当成枚量/枚举。
                assert_eq!(body.len(), 1, "pp_markup 体应恰有一条 element 前向声明: {:?}", body);
                match &body[0] {
                    CppDecl::Typedef { name, .. } => assert_eq!(name, "element"),
                    other => panic!("element 前向类声明被吞/变形: {:?}", other),
                }
            },
            other => panic!("expected Namespace, got {:?}", other),
        }
    }

    #[test]
    fn scoped_opaque_enum_without_underlying_does_not_swallow_next_decl() {
        // D108 (M-1, CodeReview 复审后上提收口): scoped opaque-enum-declaration
        // `enum class Color;` (无底层类型、隐式 int) 是 C++11 合法形态、g++ 接受。旧修法
        // 只在带 `:` 分支内 return, 遗漏它 → 落到「必须有 `{`」硬错并吞掉下一条声明。
        // 本测锁死: 三种 opaque 形态都不吞后续声明。
        let src = b"enum class Color;\nenum class Mode : unsigned char;\nstruct Later {};\n";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert_eq!(d.len(), 3, "opaque 枚举吞掉了后续声明: {:?}", d);
        // d[0]: `enum class Color;` → scoped, underlying=None, 无枚量。
        match &d[0] {
            CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants,
            } => {
                assert_eq!(name, "Color");
                assert!(scoped, "enum class 应为 scoped");
                assert!(underlying.is_none(), "无底层类型 opaque 枚举 underlying 应为 None");
                assert!(variants.is_empty());
            },
            other => panic!("expected scoped Enum, got {:?}", other),
        }
        // d[1]: `enum class Mode : unsigned char;` → scoped + 底层类型。
        match &d[1] {
            CppDecl::Enum {
                name,
                scoped,
                underlying,
                variants,
            } => {
                assert_eq!(name, "Mode");
                assert!(*scoped);
                assert!(underlying.as_deref().unwrap().contains("unsigned"));
                assert!(variants.is_empty());
            },
            other => panic!("expected Enum, got {:?}", other),
        }
        // d[2]: 后续声明存活 (未被任一 opaque 枚举吞掉)。
        assert!(matches!(&d[2], CppDecl::Class(_)), "第三条声明未存活: {:?}", d[2]);
    }

    #[test]
    fn parse_enum_anonymous() {
        let src = b"enum { ANON_X = 42 };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Enum { name, variants, .. } => {
                assert_eq!(name, "_anon");
                assert_eq!(variants, &vec![("ANON_X".to_string(), Some("42".to_string()))]);
            },
            other => panic!("expected Enum, got {:?}", other),
        }
    }

    #[test]
    fn parse_enum_initializer_with_parens_keeps_comma() {
        // 初始化表达式内的逗号不应切分 enumerator
        let src = b"enum E { A = f(1, 2), B = 3 };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Enum { variants, .. } => {
                assert_eq!(variants.len(), 2);
                assert_eq!(variants[0], ("A".to_string(), Some("f ( 1 , 2 )".to_string())));
                assert_eq!(variants[1], ("B".to_string(), Some("3".to_string())));
            },
            other => panic!("expected Enum, got {:?}", other),
        }
    }

    // M26.1: 数字 / 字符字面量解析 (hex/oct/bin/float/转义)
    /// 取整字面量的值, 必要时剥掉 [`int_literal_expr`] 为携带 [lex.icon] 类型而包的
    /// `Cast` 壳 (`42ULL` → `Cast(UlongLong, IntLit(42))`) —— 常量语境里 Cast 透明。
    fn int_lit_value(e: Option<&CppExpr>) -> Option<i64> {
        let mut cur = e?;
        loop {
            match cur {
                CppExpr::IntLit(v) => return Some(*v),
                CppExpr::Cast(_, inner) => cur = inner,
                _ => return None,
            }
        }
    }

    #[test]
    fn parse_number_literals_hex_oct_bin() {
        let src = b"int f() {
            int a = 0x41; int b = 0755; int c = 0b1010; int d = 42ULL;
            char n = '\\n'; char h = '\\x41'; double x = 1.5;
            return (int)(a + b + c + d + n + h + (int)x);
        }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        // 解析成功且字面量值正确
        match &d[0] {
            CppDecl::FreeFn { body, .. } => {
                // 简化验证: 找 IntLit 值
                let mut vals: Vec<i64> = vec![];
                let mut stmts: Vec<&CppStmt> = body.stmts.iter().collect();
                while let Some(s) = stmts.pop() {
                    match s {
                        CppStmt::LocalVar { init, .. } => {
                            if let Some(v) = int_lit_value(init.as_ref()) {
                                vals.push(v);
                            }
                        },
                        CppStmt::Return(e) => {
                            if let Some(v) = int_lit_value(e.as_ref()) {
                                vals.push(v);
                            }
                        },
                        _ => {},
                    }
                }
                assert!(vals.contains(&65), "hex 0x41: {:?}", vals);
                assert!(vals.contains(&493), "oct 0755: {:?}", vals);
                assert!(vals.contains(&10), "bin 0b1010: {:?}", vals);
                assert!(vals.contains(&42), "suffix 42ULL: {:?}", vals);
                assert!(vals.contains(&10), "\\n: {:?}", vals);
                assert!(vals.contains(&65), "\\x41: {:?}", vals);
            },
            other => panic!("expected FreeFn, got {:?}", other),
        }
    }

    #[test]
    fn parse_reference_member_keeps_type() {
        let src = b"class Holder { public: Widget& ref; };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        match &d[0] {
            CppDecl::Class(c) => match &c.members[0] {
                CppDecl::MemberVar { ty, name, .. } => {
                    assert_eq!(name, "ref");
                    assert!(matches!(
                        ty,
                        MangleType::Reference { to: inner, .. } if matches!(&**inner, MangleType::Class(n) if n == "Widget")
                    ));
                },
                other => panic!("expected MemberVar, got {:?}", other),
            },
            other => panic!("expected Class, got {:?}", other),
        }
    }

    #[test]
    fn parse_operator_new_delete_names() {
        let src = b"class A {
            public:
              void* operator new(unsigned long sz);
              void operator delete(void* p);
              int* operator new[](unsigned long sz);
              void operator delete[](void* p);
        };";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.as_ref().map(|v| v[0].clone()));
    }

    // M18.1: T<U1, U2, ...> 模板实参语法解析
    // 注: 模板类型出现在自由函数参数中, 类成员声明 parser 尚不支持.
    #[test]
    fn parse_template_arg_single() {
        let src = b"int f(vector<int> v) { return 0; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.err());
    }

    #[test]
    fn parse_template_arg_multi() {
        let src = b"int f(map<string, int> m) { return 0; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.err());
    }

    #[test]
    fn parse_template_arg_pointer() {
        let src = b"int f(vector<int*> v) { return 0; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.err());
    }

    #[test]
    fn lt_after_ident_is_template_not_compare() {
        // 表达式 `a < b` 不应被误判为模板实参
        // 这里是函数体内部的二元比较: 解析应不报"期望 >"错误
        let src = b"int f(int a, int b) { return a < b; }";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.err());
    }

    #[test]
    fn parse_qualified_template_type() {
        // M26: std::vector<int> 等限定名模板实参
        // 测试函数参数中的限定名模板类型
        let src = b"void f(std::vector<int> v) {}";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level();
        assert!(d.is_ok(), "parse failed: {:?}", d.err());
        let decls = d.unwrap();
        // 验证解析成功
        assert!(!decls.is_empty());
    }

    #[test]
    fn parse_using_type_alias() {
        // C++11: using Name = Type;
        let src = b"using int_alias = int;";
        let mut p = CppParser::new(src, "test.cpp");
        let d = p.parse_top_level().unwrap();
        assert_eq!(d.len(), 1);
        match &d[0] {
            CppDecl::Typedef { name, .. } => {
                assert_eq!(name, "int_alias");
            },
            _ => panic!("expected Typedef, got {:?}", d[0]),
        }
    }

    #[test]
    fn parse_top_level_produces_opaque_on_failure() {
        // 混合可解析/不可解析的顶层声明:
        // 不可解析的声明应产生 CppDecl::Opaque, 后续声明正常解析.
        let src = b"int good_fn() { return 0; }\n\
                     @@@ invalid tokens here ;;;\n\
                     int another_good_fn() { return 1; }";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        // 应有至少 3 个声明: good_fn, Opaque, another_good_fn
        assert!(
            decls.len() >= 3,
            "expected >= 3 decls, got {}: {:?}",
            decls.len(),
            decls
                .iter()
                .map(|d| match d {
                    CppDecl::Opaque(_) => "Opaque",
                    CppDecl::FreeFn { name, .. } => name.as_str(),
                    _ => "other",
                })
                .collect::<Vec<_>>()
        );
        // 第一个应为 FreeFn
        assert!(matches!(&decls[0], CppDecl::FreeFn { name, .. } if name == "good_fn"));
        // 中间应有 Opaque
        let has_opaque = decls.iter().any(|d| matches!(d, CppDecl::Opaque(_)));
        assert!(has_opaque, "expected at least one Opaque decl");
        // 最后一个应为 FreeFn
        assert!(
            matches!(decls.last(), Some(CppDecl::FreeFn { name, .. }) if name == "another_good_fn")
        );
    }

    /// D221 判据: 类体内**裸 `operator` 起手**的成员声明是 operator-function-id
    /// ([over.oper]/1); 转换函数没有书写出来的返回类型 ([class.conv.fct]/1),
    /// 转型目标即算符名, 必须登记成 `OperatorFn { op: CastTo(T) }` 而不是降级
    /// Opaque —— 后者会连带吞掉紧随其后的成员 (GCC `scalar_int_mode::includes_p`)。
    #[test]
    fn class_body_conversion_operator_is_an_operator_fn() {
        let src = b"enum machine_mode { VOIDmode, QImode, NUM };\n\
                    class scalar_int_mode {\n\
                    public:\n\
                      operator machine_mode () const { return VOIDmode; }\n\
                      static bool a (machine_mode);\n\
                      static bool b (machine_mode);\n\
                    };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let class = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::Class(c) if c.name == "scalar_int_mode" => Some(c),
                _ => None,
            })
            .expect("class scalar_int_mode");
        let kinds: Vec<&str> = class
            .members
            .iter()
            .map(|m| match m {
                CppDecl::OperatorFn { .. } => "OperatorFn",
                CppDecl::MemberFn { .. } => "MemberFn",
                CppDecl::Opaque(_) => "Opaque",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["OperatorFn", "MemberFn", "MemberFn"],
            "转换函数降级或连带丢成员: {:?}",
            class.members
        );
        assert!(
            matches!(&class.members[0], CppDecl::OperatorFn { op, ret, .. }
                      if matches!(op, Operator::CastTo(_)) && !matches!(ret, MangleType::Void)),
            "转型函数应带 CastTo 算符名与真实返回类型: {:?}",
            class.members[0]
        );
    }

    /// D221: `explicit operator bool ()` —— C++11 智能布尔惯用法。前导 `explicit`
    /// 被分类器跳过后同样落在「`operator` 是声明首 token」这一形态上, 与转换函数
    /// 同一个根因; libstdc++ 与 GCC 的 `unique_ptr` / `optional` 一类都靠它。
    #[test]
    fn class_body_explicit_conversion_operator_is_an_operator_fn() {
        let src = b"struct ptr {\n\
                      int v;\n\
                      explicit operator bool () const { return v != 0; }\n\
                      int after () { return 1; }\n\
                    };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let class = decls
            .iter()
            .find_map(|d| match d {
                CppDecl::Class(c) if c.name == "ptr" => Some(c),
                _ => None,
            })
            .expect("class ptr");
        assert!(
            !class.members.iter().any(|m| matches!(m, CppDecl::Opaque(_))),
            "explicit 转换函数被降级: {:?}",
            class.members
        );
        let ops = class
            .members
            .iter()
            .filter(|m| matches!(m, CppDecl::OperatorFn { .. }))
            .count();
        assert_eq!(ops, 1, "explicit operator bool 未登记为 OperatorFn");
    }

    /// D221 判据: 一条**带函数体**的成员声明解析失败时, 恢复边界是它自己的 `}`,
    /// 不得越过它去消费下一条声明 (`;` 是「无体声明」的终止符, 不是唯一的边界)。
    #[test]
    fn member_resync_stops_at_own_function_body() {
        let src = b"void f() { return 1; } static int b;";
        let mut p = CppParser::new(src, "test.cpp");
        p.skip_to_member_end();
        assert!(
            matches!(&p.peek, Some(CppTok::Kw(CppKw::Static, _))),
            "恢复越过了本条声明的 `}}`: {:?}",
            p.peek
        );
    }

    /// D221: 花括号初值表同样是最外层 `{…}`, 其后的 `;` 属于本条声明
    /// (`struct S { int a[] = {1,2}; ... }` 的形态)。
    #[test]
    fn member_resync_consumes_brace_init_terminator() {
        let src = b"int arr[] = { 1, 2 }; static int b;";
        let mut p = CppParser::new(src, "test.cpp");
        p.skip_to_member_end();
        assert!(
            matches!(&p.peek, Some(CppTok::Kw(CppKw::Static, _))),
            "花括号初值表后的 `;` 未被本条声明消费: {:?}",
            p.peek
        );
    }

    #[test]
    fn parse_body_resilient_preserves_subsequent_stmts() {
        // 函数体内含不可解析的语句时, 后续语句应保留而非整个函数体丢失.
        // parse_body 容错后应继续解析后续语句.
        let src = b"class Foo {\n\
        public:\n\
            int method() {\n\
                int x = 1;\n\
                return x;\n\
            }\n\
        };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        // 应解析出 class Foo
        assert!(!decls.is_empty());
        match &decls[0] {
            CppDecl::Class(c) => {
                assert_eq!(c.name, "Foo");
                // method 应有函数体
                let has_method = c
                    .members
                    .iter()
                    .any(|m| matches!(m, CppDecl::MemberFn { name, .. } if name == "method"));
                assert!(has_method, "expected method member fn");
            },
            _ => panic!("expected Class, got {:?}", decls[0]),
        }
        // parser 不应有错误 (这个源文件完全可解析)
        let errors = p
            .diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .count();
        assert_eq!(
            errors,
            0,
            "expected no parse errors, got {}: {:?}",
            errors,
            p.diags.iter().map(|d| &d.msg).collect::<Vec<_>>()
        );
    }

    /// 取出名为 `name` 的自由函数体语句列表 (D44 语句表达式测试共用)。
    fn fn_body_stmts(src: &[u8], name: &str) -> Vec<CppStmt> {
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().expect("顶层解析应成功");
        for d in &decls {
            if let CppDecl::FreeFn { name: n, body, .. } = d {
                if n == name {
                    return body.stmts.clone();
                }
            }
        }
        panic!("未找到函数 {name}");
    }

    /// 测试内的便捷断言: TU 里没有因解析失败而降级的语句。
    fn assert_no_error_diag(src: &[u8]) {
        let mut p = CppParser::new(src, "t.cpp");
        let _ = p.parse_top_level();
        let errs: Vec<&str> = p
            .diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .map(|d| d.msg.as_str())
            .collect();
        assert!(errs.is_empty(), "不应有解析错误: {errs:?}");
    }

    #[test]
    fn gnu_stmt_expr_hoists_block_before_use_site() {
        // D44: `int b = ({ int t = a + 1; t * 2; });` 在解析点被拆成
        // 「块声明语句在前 + 末值表达式作为初值」。
        let src = b"int f() { int a = 3; int b = ({ int t = a + 1; t * 2; }); return b; }";
        let stmts = fn_body_stmts(src, "f");
        // a / t(块声明) / b / return
        assert_eq!(stmts.len(), 4, "块语句应被拼到使用点之前: {stmts:?}");
        let hoisted = match &stmts[1] {
            CppStmt::LocalVar { name, .. } => name.clone(),
            other => panic!("第 2 条应是块内声明, got {other:?}"),
        };
        assert!(
            hoisted.starts_with("t_") && hoisted != "t",
            "块内局部应拿到唯一化名, got {hoisted}"
        );
        match &stmts[2] {
            CppStmt::LocalVar { name, init, .. } => {
                assert_eq!(name, "b");
                match init {
                    Some(CppExpr::BinOp(BinOpKind::Mul, l, r)) => {
                        // 引用点同步改名: `t * 2` 里的 `t` 已是块内唯一名
                        assert!(
                            matches!(&**l, CppExpr::Ident(n) if *n == hoisted),
                            "引用点应同步改名为 {hoisted}, got {l:?}"
                        );
                        assert!(matches!(&**r, CppExpr::IntLit(2)), "乘数应是 2, got {r:?}");
                    },
                    other => panic!("初值应是末值表达式 `t * 2`, got {other:?}"),
                }
            },
            other => panic!("第 3 条应是 b 的声明, got {other:?}"),
        }
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "不应有降级语句: {stmts:?}"
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn gnu_stmt_expr_renames_colliding_locals_across_blocks() {
        // D44: 两个 `({...})` 拼进同一作用域时, 同名块局部必须拿到不同名字
        // (`obstack_room` 与 `obstack_finish` 都声明 `__o1`)。
        let src =
            b"int f() { int x = ({ int v = 1; v; }); int y = ({ int v = 2; v; }); return x + y; }";
        let stmts = fn_body_stmts(src, "f");
        let hoisted: Vec<String> = stmts
            .iter()
            .filter_map(|s| match s {
                CppStmt::LocalVar { name, .. } if name.starts_with("v_") => Some(name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(hoisted.len(), 2, "两个块应各自提升一条声明: {stmts:?}");
        assert_ne!(hoisted[0], hoisted[1], "同名块局部必须区分: {hoisted:?}");
        assert_no_error_diag(src);
    }

    #[test]
    fn gnu_stmt_expr_fresh_names_do_not_start_with_underscore() {
        // D44/D46 边界: obstack 的块局部统统写作 `__o`, 而 SSA 重建把任何以 `_`
        // 开头的 base 当成「可内联的合成临时量」, 单次使用的赋值会被抽走到使用处
        // 重算 —— 块局部跨分支时就是静默错值。改名后的名字必须不落入该判定。
        let src = b"int f() { int x = ({ int __o = 1; __o; }); return x; }";
        let stmts = fn_body_stmts(src, "f");
        // 块声明(已改名, 前置) / x 的声明 / return
        assert_eq!(stmts.len(), 3, "块语句应被拼到使用点之前: {stmts:?}");
        let hoisted = match &stmts[0] {
            CppStmt::LocalVar { name, .. } => name.clone(),
            other => panic!("第 1 条应是块内声明, got {other:?}"),
        };
        assert!(
            !hoisted.starts_with('_') && hoisted.contains("_dccse"),
            "`__o` 的唯一化名不得以 `_` 开头, got {hoisted}"
        );
        match &stmts[1] {
            CppStmt::LocalVar { init, .. } => match init {
                Some(CppExpr::Ident(n)) => {
                    assert_eq!(n, &hoisted, "引用点应与声明同步改名")
                },
                other => panic!("末值应是指向块局部的标识符, got {other:?}"),
            },
            other => panic!("第 2 条应是 x 的声明, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn gnu_stmt_expr_splices_block_into_call_arg() {
        // D44: 块语句必须排在**整条使用点语句之前** —— 即使语句表达式出现在
        // 函数实参里, 也不能漏给下一条语句。
        let src = b"void g(int); int f() { g(({ int k = 1; k; })); return 0; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            matches!(&stmts[0], CppStmt::LocalVar { name, .. } if name.starts_with("k_")),
            "块声明应排在调用语句之前: {stmts:?}"
        );
        assert!(
            matches!(&stmts[1], CppStmt::Expr(CppExpr::Call(..))),
            "调用语句应跟在块语句之后: {stmts:?}"
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn gnu_stmt_expr_void_block_yields_discarded_value() {
        // D44: 块尾不是表达式语句 (值为 void) 时按 `0` 交回, 使用点必须是丢弃
        // 值的表达式语句 (`obstack_grow` 展开以 `(void) 0;` 收尾同一类形)。
        let src = b"int f() { int n = 0; ({ int k = 2; }); return n; }";
        let stmts = fn_body_stmts(src, "f");
        // n(外层声明) / LocalVar k(块声明, 已改名) / Expr(退化值 0) / Return
        assert_eq!(stmts.len(), 4, "void 块也应提升它的声明: {stmts:?}");
        assert!(
            matches!(&stmts[1], CppStmt::LocalVar { name, .. } if name.starts_with("k_")),
            "块内声明应被改名并前置: {stmts:?}"
        );
        assert!(
            matches!(&stmts[2], CppStmt::Expr(CppExpr::IntLit(0))),
            "void 块的退化值应是字面量 0 且只留在使用点: {stmts:?}"
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn brace_init_list_arg_is_not_a_stmt_expr() {
        // D44 窄门控: `h({})` / `h({1, 2})` 是「花括号初始化列表作实参」,
        // 不能被认成语句表达式 (`{` 后不是声明/语句起始 token)。
        let src =
            b"void h(int); void h2(int); int f() { h({}); int a[2] = {1, 2}; h2(a[0]); return 0; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "初始化列表作实参不应降级: {stmts:?}"
        );
        // 没有块语句被提升: 不行内不应出现名字带 `_dccse` 的局部
        assert!(
            !stmts
                .iter()
                .any(|s| matches!(s, CppStmt::LocalVar { name, .. } if name.contains("_dccse"))),
            "门控外不应触发改名: {stmts:?}"
        );
    }

    #[test]
    fn stmt_expr_gate_leaves_expression_initial_block_degraded() {
        // 窄门控的代价: `{` 后是裸标识符时与初始化列表无法区分, 不进语句表达式
        // 分支。本测试钉住「宁可干净降级, 也不给错的 AST」这一既有行为。
        let src = b"int f() { int n = 0; ({ n = 1; n; }); return n; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "门控外的块应保持既有的干净降级: {stmts:?}"
        );
    }

    // ===== M53 任务 3/4/6: 别名模板 template-id / 非类型实参 / 声明级 export =====

    /// 顶层声明里是否混进了容错降级的 Opaque (静默吞掉解析失败的信号).
    fn opaque_decls(decls: &[CppDecl]) -> Vec<String> {
        decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Opaque(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn qualified_alias_template_return_type_is_not_opaque() {
        // M53 任务 3 [temp.alias]: 限定名别名模板用在**全局函数返回类型**位置.
        // 旧实现 parse_free_fn 的限定名分支只把 `ns::type_of` 折成 Class(最后一段),
        // 名字前的 `<` 撞上 expect_ident -> 整条声明被顶层容错降级成 Opaque
        // (sema 侧表现为 "unsupported opaque declaration").
        let src = b"\
namespace ns {
    template <typename T> struct holder { typedef T type; };
    template <typename T> using type_of = typename holder<T>::type;
}
ns::type_of<int> h(int v) { return v; }";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        let fn_decl = decls
            .iter()
            .find(|d| matches!(d, CppDecl::FreeFn { name, .. } if name == "h"))
            .unwrap_or_else(|| panic!("`ns::type_of<int> h` 应解析成 FreeFn, got {:?}", decls));
        match fn_decl {
            CppDecl::FreeFn { ret, .. } => {
                // 展开了就不会残留 `Template{type_of, ..}` 形态 (别名使用点即真身)
                assert!(
                    !matches!(ret, MangleType::Template { name, .. } if name == "type_of"),
                    "限定名别名模板未展开: {:?}",
                    ret
                );
            },
            _ => unreachable!(),
        }
    }

    #[test]
    fn alias_template_expands_to_target_in_return_position() {
        // 目标类型就是形参本身的别名模板 (`using raw_t = T`): 展开后返回类型
        // 必须直接是实参 `int`, 不再带 template-id 外壳.
        let src = b"\
template <typename T> using raw_t = T;\nraw_t<int> one(int v) { return v; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        match &decls[decls.len() - 1] {
            CppDecl::FreeFn { name, ret, .. } => {
                assert_eq!(name, "one");
                assert!(matches!(ret, MangleType::Int), "别名应展开成 int, got {:?}", ret);
            },
            other => panic!("expected FreeFn, got {:?}", other),
        }
    }

    #[test]
    fn parenthesized_const_expr_nttp_is_a_value_not_opaque() {
        // M53 任务 3 [temp.arg.nontype]: 非类型实参可以是常量表达式,
        // 不限于字面量 (`S<(2 + 5)>`). 旧实现把它送进类型分支 -> 报错 -> Opaque.
        let src = b"\
template <int N> struct S { int n() const { return N; } };\n\
int f() { S<(2 + 5)> s; return s.n(); }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        assert_eq!(
            p.diags
                .iter()
                .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
                .count(),
            0,
            "不该有解析错误: {:?}",
            p.diags.iter().map(|d| &d.msg).collect::<Vec<_>>()
        );
        match &decls[1] {
            CppDecl::FreeFn { body, .. } => {
                assert!(
                    matches!(&body.stmts[0], CppStmt::LocalVar { name, .. } if name == "s"),
                    "`S<(2 + 5)> s;` 应是局部变量声明, got {:?}",
                    body.stmts[0]
                );
            },
            other => panic!("expected FreeFn, got {:?}", other),
        }
    }

    #[test]
    fn nttp_literal_closing_gt_is_not_a_comparison() {
        // 回归护栏: 数字实参后紧跟的 `>` 是模板实参列表收尾, 不能被当成
        // 二元比较 (`S<7> s;` 里 `7 > s`), 否则整条局部声明降级成 OpaqueStmt.
        let src = b"\
template <int N> struct S { int n() const { return N; } };\nint f() { S<7> s; return s.n(); }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        match &decls[1] {
            CppDecl::FreeFn { body, .. } => {
                assert!(
                    matches!(&body.stmts[0], CppStmt::LocalVar { ty, .. } if matches!(ty, MangleType::Template { name, args } if name == "S" && matches!(args.as_slice(), [MangleType::NonType(7)]))),
                    "`S<7> s;` 的类型应是 S<7>, got {:?}",
                    body.stmts[0]
                );
            },
            other => panic!("expected FreeFn, got {:?}", other),
        }
    }

    #[test]
    fn class_template_braced_init_is_local_var_decl() {
        // M53 任务 4: `wrap<int> x{5};` 在语句位置必须是"类型跟随的花括号初始化"
        // 局部变量声明, 而不是 `x < 5` 比较表达式.
        let src = b"\
template <typename T> struct wrap { T v; wrap(T x) : v(x) {} };\nint f() { wrap<int> x{5}; return x.v; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        match &decls[1] {
            CppDecl::FreeFn { body, .. } => match &body.stmts[0] {
                CppStmt::LocalVar { ty, name, init, .. } => {
                    assert_eq!(name, "x");
                    assert!(
                        matches!(ty, MangleType::Template { name, .. } if name == "wrap"),
                        "局部变量类型应是 wrap<int>, got {:?}",
                        ty
                    );
                    assert!(init.is_some(), "花括号初始化式不得丢失");
                },
                other => panic!("expected LocalVar, got {:?}", other),
            },
            other => panic!("expected FreeFn, got {:?}", other),
        }
    }

    #[test]
    fn single_declaration_export_becomes_export_block() {
        // M53 任务 6 [module.global.frag]: `export decl` 与 `export { decl }` 等价.
        // 旧实现把 `export` 关键字透传丢弃, 模块收集侧 (exported_interface_names)
        // 看不见导出标记 -> "接口里声明 + 私有片段里定义"被误降为内部链接.
        let src = b"\
export module m;\
export int f();\
export class S {};\
export int g = 1;\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        let exported: Vec<&CppDecl> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::ExportBlock(inner) => inner.first(),
                _ => None,
            })
            .collect();
        assert_eq!(exported.len(), 3, "三条单声明 export 都该包成 ExportBlock: {:?}", decls);
        assert!(matches!(exported[0], CppDecl::FreeFn { name, .. } if name == "f"));
        assert!(matches!(exported[1], CppDecl::Class(c) if c.name == "S"));
        assert!(matches!(exported[2], CppDecl::GlobalVar { name, .. } if name == "g"));
    }

    #[test]
    fn export_import_and_export_block_paths_keep_shape() {
        // 任务 6 共存护栏: `export import m;` 是重导出 (不是被导出的实体),
        // `export { ... }` 块与 `export template` 保持 D 已有路径的编码.
        let src = b"\
export module m;\
export import other;\
export { int e(); }\
export template <class T> struct B {};\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse ok");
        assert!(opaque_decls(&decls).is_empty(), "不得降级: {:?}", opaque_decls(&decls));
        assert!(
            decls
                .iter()
                .any(|d| matches!(d, CppDecl::Import { path } if path == &[String::from("other")])),
            "`export import` 应仍是 Import: {:?}",
            decls
        );
        assert!(
            decls.iter().any(|d| matches!(d, CppDecl::ExportBlock(inner) if matches!(inner.as_slice(), [CppDecl::FreeFn { name, .. }] if name == "e"))),
            "`export {{}}` 块路径不变: {:?}",
            decls
        );
        assert!(
            decls.iter().any(|d| matches!(
                d,
                CppDecl::Template {
                    is_export: true,
                    ..
                }
            )),
            "`export template` 的 is_export 不得回退: {:?}",
            decls
        );
    }

    /// D11 单测共用: 解析一段源码, 返回顶层声明序列。
    fn d11_parse(src: &str) -> Vec<CppDecl> {
        let mut p = CppParser::new(src.as_bytes(), "test.cpp");
        p.parse_top_level()
            .unwrap_or_else(|e| panic!("parse_top_level 失败: {:?}", e))
    }

    /// D11 单测共用: 取 `Template{Class(name)}` 的类体成员 (类外定义并回的落点)。
    fn d11_class_tpl_members<'a>(decls: &'a [CppDecl], name: &str) -> Vec<&'a CppDecl> {
        for d in decls {
            if let CppDecl::Template { decl, .. } = d {
                if let CppDecl::Class(c) = &**decl {
                    if c.name == name {
                        return c.members.iter().collect();
                    }
                }
            }
        }
        panic!("找不到类模板 {}", name);
    }

    /// D11 形态 1: 构造函数 `template <class T> V<T>::V() { ... }`。
    ///
    /// 判据不只是「没报错」: 定义必须**带函数体**并回主模板 `V` 的类体, 且顶层
    /// 不再留下第二条 `Template{Ctor}` (留在原地会被 `filter_template_decls` 剔除,
    /// 实例化出来的 `V<int>` 就只有空原型 —— 实测读到栈垃圾)。
    #[test]
    fn d11_out_of_class_template_ctor_merges_into_class_template_body() {
        let decls = d11_parse(
            "template <class T> struct V { T* p; V(); };\n\
             template <class T> V<T>::V() { p = 0; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        assert_eq!(decls.len(), 1, "类外定义应并回类体, 顶层只剩主模板: {:?}", decls);
        let members = d11_class_tpl_members(&decls, "V");
        let found: Vec<(String, bool)> = members
            .iter()
            .filter_map(|m| match m {
                CppDecl::Ctor { class, body, .. } => Some((class.clone(), body.is_decl)),
                _ => None,
            })
            .collect();
        // 类内声明 (is_decl) + 类外定义 (带体), 两个构造条目都在 `V` 的类体里
        assert_eq!(
            found,
            vec![("V".to_string(), true), ("V".to_string(), false)],
            "类外构造定义必须并回 V 的类体并带上函数体: {:?}",
            members
        );
    }

    /// D11 形态 2: 析构函数 `template <class T> V<T>::~V() { ... }`。
    #[test]
    fn d11_out_of_class_template_dtor_merges_into_class_template_body() {
        let decls = d11_parse(
            "template <class T> struct V { T* p; ~V(); };\n\
             template <class T> V<T>::~V() { p = 0; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        let members = d11_class_tpl_members(&decls, "V");
        assert!(
            members
                .iter()
                .any(|m| matches!(m, CppDecl::Dtor { class, body, .. }
                if class == "V" && !body.is_decl)),
            "析构定义必须并回 V 的类体: {:?}",
            members
        );
        assert!(
            !matches!(members.as_slice(), [m] if matches!(m, CppDecl::Dtor { body, .. } if body.is_decl)),
            "只留下类内声明说明类外那份丢了: {:?}",
            members
        );
    }

    /// D11 形态 3: 成员函数 `template <class T> int V<T>::f() const { ... }`
    /// —— 返回类型是显式 decl-specifier, 限定名里才出现 template-id。
    #[test]
    fn d11_out_of_class_template_member_fn_keeps_ret_and_const() {
        let decls = d11_parse(
            "template <class T> struct V { int f() const; };\n\
             template <class T> int V<T>::f() const { return 7; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        let members = d11_class_tpl_members(&decls, "V");
        let got: Vec<(String, bool, bool)> = members
            .iter()
            .filter_map(|m| match m {
                CppDecl::MemberFn {
                    class,
                    name,
                    is_const,
                    ..
                } => Some((
                    format!("{}::{}", class, name),
                    *is_const,
                    matches!(m, CppDecl::MemberFn { body, .. } if !body.is_decl),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("V::f".to_string(), true, false),
                ("V::f".to_string(), true, true)
            ],
            "类外 const 成员函数定义必须并回 V 的类体: {:?}",
            members
        );
        assert!(
            members.iter().any(|m| matches!(
                m,
                CppDecl::MemberFn { ret: MangleType::Int, name, .. } if name == "f"
            )),
            "返回类型 int 必须留在 MemberFn 上: {:?}",
            members
        );
    }

    /// D11 形态 4: 两个形参 (类型 + 非类型) 的限定名 `W<T, N>::…`
    /// (libcpp `semi_embedded_vec<T, NUM_EMBEDDED>` 就是这一形)。
    #[test]
    fn d11_out_of_class_template_def_with_nttp_qualifier() {
        let decls = d11_parse(
            "template <class T, int N> struct W { T x; W(); int sz() const; };\n\
             template <class T, int N> W<T, N>::W() { x = T(); }\n\
             template <class T, int N> int W<T, N>::sz() const { return N; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        assert_eq!(decls.len(), 1, "两条类外定义都该并回主模板: {:?}", decls);
        let members = d11_class_tpl_members(&decls, "W");
        assert!(
            members
                .iter()
                .any(|m| matches!(m, CppDecl::Ctor { class, body, .. }
                if class == "W" && !body.is_decl)),
            "`W<T, N>::W()` 必须并回 W 的类体: {:?}",
            members
        );
        assert!(
            members
                .iter()
                .any(|m| matches!(m, CppDecl::MemberFn { class, name, is_const, body, .. }
                if class == "W" && name == "sz" && *is_const && !body.is_decl)),
            "`int W<T, N>::sz() const` 必须并回 W 的类体: {:?}",
            members
        );
    }

    /// D11 形态 5: 静态数据成员定义 `template <class T> int V<T>::cnt = 0;`
    ///
    /// 它是**已解析**的声明 (旧实现整条降级成 Opaque), 名字保留限定形态
    /// `V<T>::cnt` 以说明它不属于新的全局符号。实例化侧还没有消费它的通路
    /// (方案 D11 剩余项), 所以这里断言的是「带限定名存活」而不是「被吃掉」。
    #[test]
    fn d11_out_of_class_template_static_data_member_keeps_qualified_name() {
        let decls = d11_parse(
            "template <class T> struct V { static int cnt; };\n\
             template <class T> int V<T>::cnt = 0;\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        let found: Vec<(String, MangleType, bool)> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Template { decl, .. } => match &**decl {
                    CppDecl::GlobalVar { name, ty, init, .. } => {
                        Some((name.clone(), ty.clone(), init.is_some()))
                    },
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            found,
            vec![("V<T>::cnt".to_string(), MangleType::Int, true)],
            "静态数据成员定义要带着限定名与初值存活: {:?}",
            decls
        );
    }

    /// D11 形态 6: 多级限定 `template <class T> void A<T>::B::f() {}`
    /// —— 所属类是类模板的**嵌套类**, 限定名必须整条留住 (`A<T>::B`), 既不能
    /// 断链, 也不能被错挂到主模板 `A` 自己的类体上。
    #[test]
    fn d11_out_of_class_template_multi_qualified_keeps_whole_chain() {
        let decls = d11_parse(
            "template <class T> struct A { struct B { void f(); }; int k; };\n\
             template <class T> void A<T>::B::f() { }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        // 留在顶层 (没有错挂进 A 的类体), 且限定名是完整的两级
        assert!(
            decls
                .iter()
                .any(|d| matches!(d, CppDecl::Template { decl, .. }
                if matches!(**decl, CppDecl::MemberFn { ref class, ref name, .. }
                    if class == "A<T>::B" && name == "f"))),
            "多级限定名必须整条保留: {:?}",
            decls
        );
        let members = d11_class_tpl_members(&decls, "A");
        assert!(
            !members
                .iter()
                .any(|m| matches!(m, CppDecl::MemberFn { name, .. } if name == "f")),
            "嵌套类的定义不得挂到主模板 A 的类体上: {:?}",
            members
        );
    }

    /// D11 形态 7 (反向护栏): 返回类型本身是 template-id 的自由函数
    /// `template <class T> V<T>* f() { ... }` —— 限定名里**没有** `::member`,
    /// 必须仍然是 FreeFn, 不许被类外定义的新入口抢走。
    #[test]
    fn d11_template_id_return_type_stays_free_fn() {
        let decls = d11_parse(
            "template <class T> struct V { T* p; };\n\
             template <class T> V<T>* make() { return 0; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        let fns: Vec<String> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Template { decl, .. } => match &**decl {
                    CppDecl::FreeFn { name, ret, .. } => {
                        Some(format!("{}:{}", name, matches!(ret, MangleType::Pointer { .. })))
                    },
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            fns,
            vec!["make:true".to_string()],
            "返回类型必须是 V<T>* 的自由函数: {:?}",
            decls
        );
    }

    /// D113 单测共用: 取顶层 `PartialSpec{Class(name)}` 的类体成员 (偏特化优先并回的落点)。
    fn d113_partial_members<'a>(decls: &'a [CppDecl], name: &str) -> Vec<&'a CppDecl> {
        for d in decls {
            if let CppDecl::PartialSpec { decl, .. } = d {
                if let CppDecl::Class(c) = &**decl {
                    if c.name == name {
                        return c.members.iter().collect();
                    }
                }
            }
        }
        panic!("找不到偏特化 {}", name);
    }

    /// D113 形态: 偏特化的**类外成员定义**必须并回**偏特化类体** (而非主模板)。
    ///
    /// `vec<T, va_heap, vl_ptr>::pop()` 的所属类是偏特化 `vec<T, va_heap, vl_ptr>`,
    /// 不是主模板 `vec<T, A, L>`。D11 的旧分拨只把 `Template{Class}` (主模板) 当并回
    /// 目标, 于是把偏特成员函数体挂到主模板类上 → 偏特实例只有 `pop` 声明无定义 →
    /// 链接 `undefined reference`。修法 (facet2): 归属前先按**书写实参表 pattern 是否
    /// 等于某偏特化 pattern** 把该定义分拨进对应 `PartialSpec` 类体。
    #[test]
    fn d113_out_of_class_partial_member_def_merges_into_partial_not_primary() {
        let decls = d11_parse(
            "enum allocation { va_heap = 0 };\n\
             struct vl_ptr;\n\
             template <class T, int A = va_heap, class L = vl_ptr> struct vec { T* arr; unsigned length; };\n\
             template <class T> struct vec<T, va_heap, vl_ptr> {\n\
                 using pop_ret_type = int;\n\
                 pop_ret_type pop();\n\
                 T* arr; unsigned length;\n\
             };\n\
             template <class T> typename vec<T, va_heap, vl_ptr>::pop_ret_type\n\
             vec<T, va_heap, vl_ptr>::pop() { return 0; }\n",
        );
        assert!(opaque_decls(&decls).is_empty(), "不得降级成 Opaque: {:?}", decls);
        // 偏特化类体: 成员别名 pop_ret_type + 类内 pop 声明 + 并回的 pop 定义 (带体)
        let partial = d113_partial_members(&decls, "vec");
        assert!(
            partial
                .iter()
                .any(|m| matches!(m, CppDecl::Typedef { name, .. } if name == "pop_ret_type")),
            "偏特化类体必须保留成员别名 pop_ret_type: {:?}",
            partial
        );
        assert!(
            partial.iter().any(|m| matches!(
                m,
                CppDecl::MemberFn { name, body, .. } if name == "pop" && !body.is_decl
            )),
            "类外 pop 定义 (带体) 必须并回偏特化类体: {:?}",
            partial
        );
        // 主模板类体: 绝不因类外偏特定义而获得带体的 pop (facet2 之前的错误落点)
        let primary = d11_class_tpl_members(&decls, "vec");
        assert!(
            !primary.iter().any(|m| matches!(
                m,
                CppDecl::MemberFn { name, body, .. } if name == "pop" && !body.is_decl
            )),
            "偏特化的类外定义绝不能并回主模板类体: {:?}",
            primary
        );
    }

    /// D113 facet3 真实根因: 偏特化**类体内含 `friend` 声明** (本前端暂不支持的成员形态)
    /// 时, 偏特化绝不能被整个丢弃。真实 GCC `vec.h` 的 `vec<T,va_heap,vl_ptr>` 偏特体内有
    /// `template<...> friend struct vec;` / `friend struct va_heap;`。旧实现偏特体成员循环用
    /// `?` 上抛单成员解析错误 → 从 friend 起整个 `PartialSpec` 被丢弃 → 成员别名 `pop_ret_type`
    /// 随类体消失 → 下游 `unknown class type: ...::pop_ret_type`。修法: 与普通类体同构地容错 ——
    /// 把不可解析成员降级成 `Opaque` 并 resync 继续, 保住偏特的其余全部成员 (含别名) 与登记。
    #[test]
    fn d113_partial_body_tolerates_unsupported_friend_keeps_alias() {
        let decls = d11_parse(
            "struct heap {}; struct vl_ptr {};\n\
             template <class T, class A = heap, class L = vl_ptr> struct vec { T* arr; };\n\
             template <class T> struct vec<T, heap, vl_ptr> {\n\
                 template <class, class, class> friend struct vec;\n\
                 friend struct heap;\n\
                 using pop_ret_type = T;\n\
                 pop_ret_type pop();\n\
                 T* arr; unsigned length;\n\
             };\n",
        );
        // 偏特必须仍被登记 (未被 friend 中断丢弃)
        let partial = d113_partial_members(&decls, "vec");
        // 依赖成员别名 pop_ret_type 必须存活 (facet3 的直接受害者)
        assert!(
            partial
                .iter()
                .any(|m| matches!(m, CppDecl::Typedef { name, .. } if name == "pop_ret_type")),
            "含 friend 的偏特化类体必须保留成员别名 pop_ret_type: {:?}",
            partial
        );
        // pop 声明也必须存活
        assert!(
            partial
                .iter()
                .any(|m| matches!(m, CppDecl::MemberFn { name, .. } if name == "pop")),
            "含 friend 的偏特化类体必须保留 pop 成员函数: {:?}",
            partial
        );
        // friend 成员被降级为 Opaque (而非整个类被丢), 数据成员 arr/length 也须在
        assert!(
            partial.iter().any(|m| matches!(m, CppDecl::Opaque(_))),
            "不支持的 friend 成员应降级为 Opaque 而非中断整偏特: {:?}",
            partial
        );
        assert!(
            partial
                .iter()
                .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "length")),
            "friend 之后的数据成员不得被吞掉: {:?}",
            partial
        );
    }

    #[test]
    fn parse_class_member_produces_opaque_on_failure() {
        // 类成员中含不可解析构造时，应产生 Opaque 成员，
        // 后续成员正常解析。
        let src = b"struct Bar {\n\
            int x;\n\
            @@@ invalid member ;\n\
            int y;\n\
        };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        assert!(!decls.is_empty());
        match &decls[0] {
            CppDecl::Class(c) => {
                assert_eq!(c.name, "Bar");
                // 应有 Opaque 成员
                let has_opaque = c.members.iter().any(|m| matches!(m, CppDecl::Opaque(_)));
                assert!(has_opaque, "expected Opaque member in struct Bar");
                // x 和 y 应正常解析
                let has_x = c
                    .members
                    .iter()
                    .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "x"));
                let has_y = c
                    .members
                    .iter()
                    .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "y"));
                assert!(has_x, "expected member x");
                assert!(has_y, "expected member y");
            },
            _ => panic!("expected Class, got {:?}", decls[0]),
        }
    }

    // ===== D43: 语句作用域的**匿名**内联定义 + 尾随实例声明符 =====

    /// 取出名为 `name` 的成员函数体语句 (D43: 验证 hoist 不限于自由函数体)。
    fn method_body_stmts(src: &[u8], class: &str, name: &str) -> Vec<CppStmt> {
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().expect("顶层解析应成功");
        for d in &decls {
            if let CppDecl::Class(c) = d {
                if c.name != class {
                    continue;
                }
                for m in &c.members {
                    if let CppDecl::MemberFn { name: n, body, .. } = m {
                        if n == name {
                            return body.stmts.clone();
                        }
                    }
                }
            }
        }
        panic!("未找到 {class}::{name}");
    }

    /// 顶层里被 D43 前置登记出来的语句作用域类型名。
    fn hoisted_anon_type_names(decls: &[CppDecl]) -> Vec<String> {
        decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Enum { name, .. } if name.starts_with("__anon_") => Some(name.clone()),
                CppDecl::Class(c) if c.name.starts_with("__anon_") => Some(c.name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn stmt_local_anon_enum_hoists_def_and_keeps_trailing_declarator() {
        // D43 的驱动形状 (libcpp `expr.cc:570`)。修复前整条语句被语句容错吞成
        // `unsupported statement kind: OpaqueStmt(" {NOT_FLOAT = …")`。
        let src = b"int f() {\n\
            enum {NOT_FLOAT = 0, AFTER_POINT, AFTER_EXPON} float_flag;\n\
            float_flag = AFTER_POINT;\n\
            return (int)float_flag;\n\
        }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        // 定义本体前置成顶层 Enum (sema 只在顶层登记类型), 且不再是占位名 "_anon"
        let enum_name = match &decls[0] {
            CppDecl::Enum { name, variants, .. } => {
                assert_eq!(
                    variants.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>(),
                    vec!["NOT_FLOAT", "AFTER_POINT", "AFTER_EXPON"]
                );
                name.clone()
            },
            other => panic!("首条应是前置的匿名 enum 定义, got {other:?}"),
        };
        assert!(enum_name.starts_with("__anon_enum_"), "匿名枚举必须拿唯一化名, got {enum_name}");
        // 尾随声明符仍归语句: 类型指向被前置的那个名字
        let body = match &decls[1] {
            CppDecl::FreeFn { name, body, .. } => {
                assert_eq!(name, "f");
                body
            },
            other => panic!("第二条应是 f, got {other:?}"),
        };
        match &body.stmts[0] {
            CppStmt::LocalVar { ty, name, .. } => {
                assert_eq!(ty, &MangleType::Class(enum_name));
                assert_eq!(name, "float_flag", "尾随实例声明符必须留在体内");
            },
            other => panic!("声明符行应保留成局部变量声明, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn stmt_local_anon_enum_multi_declarators_share_hoisted_type() {
        // 尾随声明符可以是一串 (`enum {…} a = LO, b = HI;`), 它们共用同一个前置
        // 登记的匿名类型; 多声明符必须合成**一条** LocalVarList。
        let src = b"int f() { enum {LO = 1, HI = 9} a = LO, b = HI; return a + b; }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        let enum_name = match &decls[0] {
            CppDecl::Enum { name, .. } => name.clone(),
            other => panic!("预期前置的匿名 enum 定义, got {other:?}"),
        };
        let body = match &decls[1] {
            CppDecl::FreeFn { body, .. } => body,
            other => panic!("第二条应是 f, got {other:?}"),
        };
        match &body.stmts[0] {
            CppStmt::LocalVarList { spec, declarators } => {
                assert_eq!(spec.ty, MangleType::Class(enum_name));
                assert_eq!(
                    declarators
                        .iter()
                        .map(|d| d.name.as_str())
                        .collect::<Vec<_>>(),
                    vec!["a", "b"]
                );
            },
            other => panic!("两个声明符应合成一条 LocalVarList, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn stmt_local_anon_union_hoists_layout_and_marks_is_union() {
        // libcpp `lex.cc:482`: 匿名 union + 尾随实例, 成员经 `u.xxx` 限定取用
        // (不需要把匿名成员注入外层作用域)。
        let src = b"int f() {\n\
            union { unsigned int int_no; long offset; } u;\n\
            u.offset = 0;\n\
            return (int)u.int_no;\n\
        }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        let aggr = match &decls[0] {
            CppDecl::Class(c) => c,
            other => panic!("预期前置的匿名 union 定义, got {other:?}"),
        };
        assert!(aggr.is_union, "union 关键字必须保留 (决定布局语义)");
        assert!(aggr.name.starts_with("__anon_aggr_"), "got {}", aggr.name);
        assert_eq!(
            aggr.members
                .iter()
                .filter(|m| matches!(m, CppDecl::MemberVar { .. }))
                .count(),
            2,
            "两个数据成员都要登记: {:?}",
            aggr.members
        );
        let body = match &decls[1] {
            CppDecl::FreeFn { body, .. } => body,
            other => panic!("第二条应是 f, got {other:?}"),
        };
        assert!(
            !body
                .stmts
                .iter()
                .any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "体内不应有降级语句: {:?}",
            body.stmts
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn stmt_local_inline_def_inside_method_body_is_hoisted() {
        // hoist 的落脚点始终是文件作用域, 所以嵌套体 (方法体) 同样收得到。
        let src = b"class Runner {\n\
            public:\n\
                int mode(int k) {\n\
                    enum {MODE_OFF, MODE_LOW} chosen;\n\
                    chosen = MODE_OFF;\n\
                    return (int)chosen + k;\n\
                }\n\
                int calls;\n\
        };";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        assert!(
            hoisted_anon_type_names(&decls)
                .iter()
                .any(|n| n.starts_with("__anon_enum_")),
            "方法体内的匿名枚举也要被前置登记: {:?}",
            hoisted_anon_type_names(&decls)
        );
        let stmts = method_body_stmts(src, "Runner", "mode");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "体内不应有降级语句: {stmts:?}"
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn stmt_local_inline_def_guard_rejects_repeated_enumerator_name() {
        // 作用域拉平的代价: 定义被 hoist 到文件作用域, 两个函数各写的 `A` 会撞名
        // (C++ 里它们本来分属不同函数作用域)。守卫必须让**第二条**退回干净拒绝,
        // 绝不能把撞名变成静默错值。
        let src = b"int f() { enum {A = 1} x; x = A; return (int)x; }\n\
                    int g() { enum {A = 2} y; y = A; return (int)y; }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        assert_eq!(
            decls
                .iter()
                .filter(|d| matches!(d, CppDecl::Enum { .. }))
                .count(),
            1,
            "撞名的第二份定义不得被登记: {:?}",
            hoisted_anon_type_names(&decls)
        );
        let second_rejected = decls.iter().any(|d| match d {
            CppDecl::FreeFn { name, body, .. } if name == "g" => body
                .stmts
                .iter()
                .any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            _ => false,
        });
        assert!(second_rejected, "g 里的那条语句必须维持 OpaqueStmt 干净拒绝");
        let msgs: Vec<&str> = p.diags.iter().map(|d| d.msg.as_str()).collect();
        assert!(
            msgs.iter().any(|m| m.contains("fresh name")),
            "守卫拒绝的诊断必须可见, got {msgs:?}"
        );
    }

    #[test]
    fn stmt_local_named_inline_def_stays_clean_reject() {
        // 本轮**只收匿名**形态: `type_names` 由全文件懒种子扫描填充, 判不出
        // 「定义自身的 tag 名」与「别处同名类型」, 放开具名形态有静默错值风险。
        let src = b"int f() {\n\
            enum Phase { PHASE_PREFIX = -2, PHASE_NONE = -1 } phase = PHASE_PREFIX;\n\
            return (int)phase;\n\
        }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "具名形态应仍被干净拒绝 (登记为独立缺口): {stmts:?}"
        );
    }

    #[test]
    fn stmt_local_inline_aggr_with_member_fn_stays_clean_reject() {
        // 守卫: 体里只能有纯数据成员。带成员函数/基类的内联定义拉平到文件作用域后
        // `this` 与名称解析都不成立, 必须退回干净拒绝。
        let src = b"int f() {\n\
            struct { int x; int get() { return x; } } s;\n\
            return 0;\n\
        }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().unwrap();
        assert!(
            !hoisted_anon_type_names(&decls)
                .iter()
                .any(|n| n.starts_with("__anon_aggr_")),
            "带成员函数的内联定义不得被前置: {:?}",
            hoisted_anon_type_names(&decls)
        );
    }

    // ===== D51: 省略整数部分的浮点字面量 (`.0001`) 在词法层被切成 `.` + 数字 =====

    #[test]
    fn do_while_cond_with_leading_dot_float_is_not_opaque() {
        // 逐字取自 libcpp `symtab.cc:353-368` 的 `approx_sqrt`。词法未把 `.0001`
        // 认成一个数字 token 时, `parse_primary` 认不下 `Dot` → 整条 do-while
        // 降级 OpaqueStmt (probe 里 `symtab` TU 的首错)。
        let src = b"double approx_sqrt(double x) {\n\
            double s, d;\n\
            if (x < 0) return 0;\n\
            if (x == 0) return 0;\n\
            s = x;\n\
            do { d = (s * s - x) / (2 * s); s -= d; } while (d > .0001);\n\
            return s;\n\
        }";
        let stmts = fn_body_stmts(src, "approx_sqrt");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "do-while 不应被降级: {stmts:?}"
        );
        let cond = match stmts.iter().find(|s| matches!(s, CppStmt::DoWhile { .. })) {
            Some(CppStmt::DoWhile { cond, .. }) => cond.clone(),
            other => panic!("应产成 DoWhile 语句, 实际: {other:?}"),
        };
        // 阈值必须作为**浮点**字面量留在条件里 (文本逐字 `.0001`)。若只修成
        // `Dot`+`Number` 的两个 token 而下游当整数 0 吃, 这条断言会当场红。
        match &cond {
            CppExpr::BinOp(BinOpKind::Gt, _, rhs) => match rhs.as_ref() {
                CppExpr::FloatLit(t) => assert_eq!(t, ".0001", "字面量文本被改写: {t}"),
                other => panic!("条件右操作数应是 FloatLit, 实际: {other:?}"),
            },
            other => panic!("条件应是 `d > .0001` 的比较, 实际: {other:?}"),
        }
    }

    #[test]
    fn leading_dot_float_stmt_does_not_swallow_following_stmts() {
        // 旧行为里最坑的一层: 一条 `double y = .5;` 失败后, 语句级容错
        // `skip_to_stmt_boundary` 会连着吃掉后面的 `if` (实测降级文本是
        // `" y = .5;\n  if`")。修后两条语句各自成形, 一条也不能少。
        let src = b"int f() { double y = .5; if (y > .25) return 0; return 1; }";
        let stmts = fn_body_stmts(src, "f");
        assert_eq!(stmts.len(), 3, "LocalVar / If / Return 三条都应在: {stmts:?}");
        assert!(matches!(&stmts[0], CppStmt::LocalVar { name, .. } if name == "y"));
        assert!(matches!(&stmts[1], CppStmt::If { .. }));
        assert!(matches!(&stmts[2], CppStmt::Return(_)));
        assert_no_error_diag(src);
    }

    /// D54: 取名为 `name` 的自由函数里局部变量 `var` 的初值。
    fn local_var_init(src: &[u8], name: &str, var: &str) -> Option<CppExpr> {
        for s in fn_body_stmts(src, name) {
            if let CppStmt::LocalVar { init, name: n, .. } = &s {
                if n == var {
                    return init.clone();
                }
            }
        }
        panic!("函数 {name} 里没有局部变量 {var}");
    }

    #[test]
    fn ternary_middle_operand_accepts_comma_operator() {
        // [expr.cond] 中间那个 `expression` 含逗号运算符 (libcpp `gcc_assert` 的形状)。
        let src = b"int g(); int f() { int c = 1; int v = c ? g(), 7 : 9; return v; }";
        match local_var_init(src, "f", "v") {
            Some(CppExpr::Ternary { then, els, cond }) => {
                assert!(
                    matches!(&*cond, CppExpr::Ident(n) if n == "c"),
                    "条件应是 `c`, got {cond:?}"
                );
                match &*then {
                    CppExpr::Comma(v) => {
                        assert_eq!(v.len(), 2, "then 支应是两段逗号序列, got {then:?}");
                        assert!(matches!(&v[0], CppExpr::Call(..)), "首段应是调用, got {:?}", v[0]);
                        assert!(matches!(&v[1], CppExpr::IntLit(7)), "末段应是 7, got {:?}", v[1]);
                    },
                    other => panic!("then 支应是 Comma, got {other:?}"),
                }
                assert!(matches!(&*els, CppExpr::IntLit(9)), "else 应是 9, got {els:?}");
            },
            other => panic!("初值应是三元, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn ternary_middle_comma_flattens_instead_of_nesting() {
        // 三段逗号必展平成**一个** Comma, 而不是 `Comma[Comma[a,b], c]` ——
        // `parse_comma_expr` 产的就是扁平形态, sema 侧依赖这个约定。
        let src = b"int g(); int f() { int c = 1; int v = c ? g(), g(), 41 : 42; return v; }";
        match local_var_init(src, "f", "v") {
            Some(CppExpr::Ternary { then, .. }) => match &*then {
                CppExpr::Comma(v) => {
                    assert_eq!(v.len(), 3, "应扁平展开为 3 段, got {then:?}");
                    assert!(v.iter().all(|e| !matches!(e, CppExpr::Comma(_))), "不应嵌套: {v:?}");
                },
                other => panic!("then 支应是 Comma, got {other:?}"),
            },
            other => panic!("初值应是三元, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn ternary_middle_comma_in_arg_list_is_one_argument() {
        // `h(a ? b, 5 : 7)` 按文法是**一个**实参 (then 支含逗号) —— 前瞻在走出
        // 括号之前就见到配对的 `:` , 所以该消费逗号。
        let src = b"int h(int); int f(int a, int b) { return h(a ? b, 5 : 7); }";
        let stmts = fn_body_stmts(src, "f");
        let call = match &stmts[0] {
            CppStmt::Return(Some(CppExpr::Call(_, args))) => args.clone(),
            other => panic!("应返 `h(...)` 调用, got {other:?}"),
        };
        assert_eq!(call.len(), 1, "三元含逗号仍是一个实参, got {call:?}");
        assert!(
            matches!(&call[0], CppExpr::Ternary { .. }),
            "实参应是完整三元, got {:?}",
            call[0]
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn ternary_middle_comma_guard_keeps_separators_and_rejects() {
        // 护栏的两面: (1) 初始化列表里 `{ c ? 1, 2 : 3, 4 }` —— then 支的 `,` 是运算符,
        // 而 else 之后的 `,` 是**元素**分隔符; 两者都误伤会让推出来的数组边界变化,
        // 所以直接断言 `Array(_, 2)`。(2) 缺 `:` 的 `h(a ? b, 1)` 仍必须报错 —— 不能
        // 把「干净拒收」改成「猜一个解析」而默默少一层。
        let src = b"int f() { int c = 1; int arr[] = { c ? 1, 2 : 3, 4 }; return arr[0]; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[1] {
            CppStmt::LocalVar { ty, name, .. } => {
                assert_eq!(name, "arr");
                assert!(
                    matches!(ty, MangleType::Array(_, 2)),
                    "两个元素的分隔符不能被吞 (边界应推为 2), got {ty:?}"
                );
            },
            other => panic!("第二条应是 arr 的声明, got {other:?}"),
        }
        assert_no_error_diag(src);

        // 缺 `:` 的实参表: 文法上非法, g++ 也拒 —— dcc 必须继续拒收而不是吞下逗号当合法式子。
        let bad = b"int h(int, int); int f(int a, int b) { return h(a ? b, 1); }";
        let mut p = CppParser::new(bad, "t.cpp");
        let _ = p.parse_top_level();
        let errs: Vec<&str> = p
            .diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .map(|d| d.msg.as_str())
            .collect();
        assert!(!errs.is_empty(), "缺 `:` 的三元必须仍报错 (护栏不得把分隔符当运算符)");
    }

    /// D55: 函数体里第一条非声明语句 (便于直接看降级与否 / 形状)。
    fn first_expr_stmt(src: &[u8], name: &str) -> CppExpr {
        for s in fn_body_stmts(src, name) {
            if let CppStmt::Expr(e) = s {
                return e;
            }
        }
        panic!("函数 {name} 里没有表达式语句 (很可能整条被降级了)");
    }

    #[test]
    fn contextual_import_in_if_condition_is_ident() {
        // libcpp files.cc:848 `if (import)` —— 形参名 (声明级已由 D19 放行)
        // 在表达式里被引用。旧行为: 整条 `if` 降级 OpaqueStmt(" (import)")。
        let src = b"int f(bool import) { int r = 0; if (import) r = 1; return r; }";
        let cond = fn_body_stmts(src, "f")
            .into_iter()
            .find_map(|s| match s {
                CppStmt::If { cond, .. } => Some(cond),
                _ => None,
            })
            .expect("`if (import)` 应成形为 If 语句");
        assert!(
            matches!(&cond, CppExpr::Ident(n) if n == "import"),
            "条件应是 Ident(\"import\"), got {cond:?}"
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn contextual_module_in_binary_operand_is_ident() {
        // D19 夹具注释里点名的那个遗留形状: `x = module + 1;`。
        let src = b"void f(int module) { int x = 0; x = module + 1; }";
        match first_expr_stmt(src, "f") {
            CppExpr::BinOp(BinOpKind::Assign, lhs, rhs) => {
                assert!(matches!(&*lhs, CppExpr::Ident(n) if n == "x"), "左值应是 x, got {lhs:?}");
                match &*rhs {
                    CppExpr::BinOp(BinOpKind::Add, l, _) => assert!(
                        matches!(&**l, CppExpr::Ident(n) if n == "module"),
                        "`module` 应是加法左操作数的 Ident, got {l:?}"
                    ),
                    other => panic!("右边应是加法, got {other:?}"),
                }
            },
            other => panic!("应是赋值表达式语句, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn contextual_import_as_last_argument_keeps_arity() {
        // files.cc:885 `check_file_against_entries (pfile, file, import)` ——
        // 上下文关键字作**最后一个实参**时不得吃掉分隔逗号或并入前一个实参。
        let src = b"int g(int, int, int); int f(int a, int import) { return g(a, 2, import); }";
        let call = fn_body_stmts(src, "f")
            .into_iter()
            .find_map(|s| match s {
                CppStmt::Return(Some(CppExpr::Call(_, args))) => Some(args),
                _ => None,
            })
            .expect("return 里应是调用");
        assert_eq!(call.len(), 3, "实参个数应仍是 3, got {call:?}");
        assert!(
            matches!(&call[2], CppExpr::Ident(n) if n == "import"),
            "第 3 个实参应是 Ident(\"import\"), got {:?}",
            call[2]
        );
        assert_no_error_diag(src);
    }

    #[test]
    fn contextual_import_assignment_at_stmt_start_is_not_opaque() {
        // 语句首 token 就是 `import` 的赋值 (libcpp `lex.cc:5201 import = true;`)。
        // 旧行为: 走模块导入声明路径后撞上 `=` → OpaqueStmt(" = true; }")。
        let src = b"void f(bool &import) { import = false; }";
        match first_expr_stmt(src, "f") {
            CppExpr::BinOp(BinOpKind::Assign, lhs, _) => {
                assert!(
                    matches!(&*lhs, CppExpr::Ident(n) if n == "import"),
                    "被写方应是 import, got {lhs:?}"
                );
            },
            other => panic!("应是赋值表达式语句, got {other:?}"),
        }
        assert_no_error_diag(src);
    }

    #[test]
    fn reserved_export_keyword_still_rejected_in_expression() {
        // `export` 按 [lex.key] 是**保留**关键字 (非上下文), g++ 实测也拒它作名字,
        // 故本站的分支刻意不含它: 表达式里用 `export` 必须仍报错。
        let src = b"int f(int export) { int x = 0; x = export; return x; }";
        let mut p = CppParser::new(src, "t.cpp");
        let _ = p.parse_top_level();
        let errs: Vec<&str> = p
            .diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .map(|d| d.msg.as_str())
            .collect();
        assert!(!errs.is_empty(), "`export` 作表达式操作数必须仍报错 (不得跟随 D19 的过宽)");
    }

    #[test]
    fn import_directive_still_takes_module_path() {
        // 真正的模块语法不能被 `parse_primary` 的新分支抢走:
        // `import foo;` 在**声明首 token** 处已由 parse_decl 分流给导入声明。
        let src = b"import foo;\nint f() { return 1; }";
        let mut p = CppParser::new(src, "t.cpp");
        let decls = p.parse_top_level().expect("顶层解析应成功");
        assert!(
            decls.iter().any(|d| matches!(d, CppDecl::Import { .. })),
            "`import foo;` 仍应是 CppDecl::Import, got {decls:?}"
        );
    }

    // ===== D23 (α) 半边: 局部数组的 brace 初值必须进 AST =====

    /// 缺陷: 数组声明带 `= {…}` 的分支之前是 `self.parse_expr()?;` **只消费不
    /// 建模**, 于是 `int a[3] = {10,20,30};` 在 AST 里是 `init: None` 且整个
    /// `InitList` 节点根本不存在 —— 后端连「有一个初始化式」都不知道, 实测读回
    /// 未初始化栈槽 `32768 0 462878680`。省略最外层边界的那条分支同病。
    #[test]
    fn local_array_brace_init_is_kept_in_ast() {
        let src = b"int f() { int a[3] = {10, 20, 30}; int b[] = {7, 8}; return a[0]; }";
        let stmts = fn_body_stmts(src, "f");
        let elems_of = |want: &str| -> Vec<CppExpr> {
            for s in &stmts {
                if let CppStmt::LocalVar { name, init, .. } = s {
                    if name == want {
                        match init {
                            Some(CppExpr::InitList(v)) => return v.clone(),
                            other => panic!("{want} 的初值应是 InitList, 实得 {other:?}"),
                        }
                    }
                }
            }
            panic!("未找到局部变量 {want}: {stmts:?}");
        };
        assert_eq!(elems_of("a").len(), 3, "定长数组的列表初值必须挂进 AST");
        assert_eq!(elems_of("b").len(), 2, "省略边界的数组同样要挂进 AST");
        // 边界仍由既有推导给出 (D24), 挂载初值不得改写它。
        for s in &stmts {
            if let CppStmt::LocalVar { name, ty, .. } = s {
                if name == "b" {
                    assert_eq!(
                        *ty,
                        MangleType::Array(Box::new(MangleType::Int), 2),
                        "deduced 边界不得被改动: {stmts:?}"
                    );
                }
            }
        }
    }

    /// 门控谓词本体 (表驱动)。每个断言都只有对应分支能改变结果, 因此一个
    /// 恒真 / 恒假的实现骗不过去: 列表要接、`static` 不接、带类型的列表
    /// (`T{…}`, 本站端到端矩阵没验证过它) 与字符串初值都不**由本函数**接。
    /// 字符串初值在 D90 改由兄弟门 [`CppParser::array_string_init_fits`] 接收,
    /// 本函数仍是「纯列表」那一半的唯一判定点, 因此这条断言照旧成立。
    #[test]
    fn array_brace_init_gate_is_exactly_pure_lists_non_static() {
        let list = CppExpr::InitList(vec![CppExpr::IntLit(1)]);
        let typed = CppExpr::TypedInitList {
            ty: MangleType::Int,
            elems: vec![CppExpr::IntLit(1)],
        };
        let str_lit = CppExpr::StrLit("abc".to_string());
        assert!(CppParser::array_brace_init(list.clone(), false).is_some());
        assert!(
            CppParser::array_brace_init(list, true).is_none(),
            "static 局部数组的存储不在栈帧上, 必须不接"
        );
        assert!(
            CppParser::array_brace_init(typed, false).is_none(),
            "带类型的列表未被本站验证过, 不得顺手收下"
        );
        assert!(
            CppParser::array_brace_init(str_lit, false).is_none(),
            "本门只收纯列表; 字符串初值由 D90 的兄弟门按 [dcl.init.string] 接收"
        );
    }

    /// D90 字符数组侧的表驱动门控。每一条负向断言都对应形状矩阵里一条
    /// 「刻意不接」的实测, 因此放宽任一项都会让本测试变红而不是悄悄放过。
    #[test]
    fn d90_array_string_init_fits_is_exactly_char_arrays() {
        let ch = MangleType::Char;
        let one = |n| vec![ArrayDim::Const(n)];
        let lit = CppExpr::StrLit("abc".to_string());
        // `"abc"` 需要 4 槽 (3 字节 + `\0`): 恰好装得下 / 装得宽些都要接。
        assert!(CppParser::array_string_init_fits(&lit, false, &ch, &[], &one(4)));
        assert!(CppParser::array_string_init_fits(&lit, false, &ch, &[], &one(9)));
        assert!(CppParser::array_string_init_fits(&lit, false, &MangleType::Uchar, &[], &one(4)));
        assert!(CppParser::array_string_init_fits(&lit, false, &MangleType::Schar, &[], &one(4)));
        // 相邻字面量拼接是一条字面量: `"ab" "c"` 同样要 4 槽。
        let concat = CppExpr::StrConcat(vec!["ab".to_string(), "c".to_string()]);
        assert!(CppParser::array_string_init_fits(&concat, false, &ch, &[], &one(4)));
        // 转义按**解码后**的字节数记账, 不是源文本字符数: `"a\nb"` 是 3 字节 + `\0`。
        let esc = CppExpr::StrLit("a\\nb".to_string());
        assert!(CppParser::array_string_init_fits(&esc, false, &ch, &[], &one(4)));
        assert!(
            !CppParser::array_string_init_fits(&esc, false, &ch, &[], &one(3)),
            "装不下就是不合法规则, 不得接"
        );
        // 每一项负向都钉住一条实测/语义理由。
        assert!(
            !CppParser::array_string_init_fits(&lit, true, &ch, &[], &one(4)),
            "static 局部的存储不在栈帧上 (实测接上后得 127 0 0), 必须不接"
        );
        assert!(
            !CppParser::array_string_init_fits(&lit, false, &ch, &[], &one(0)),
            "边界 0 不是数组"
        );
        let dims_sym = vec![ArrayDim::Sym("N".to_string())];
        assert!(
            !CppParser::array_string_init_fits(&lit, false, &ch, &[], &dims_sym),
            "parser 折不出边界时两侧不一致, 退回原路径"
        );
        assert!(
            !CppParser::array_string_init_fits(
                &lit,
                false,
                &ch,
                &[DeclaratorLayer::bare_ptr()],
                &one(4)
            ),
            "`char *p[] = \"abc\"` 的下标层不是字符串初值的目标"
        );
        let two_dims = vec![ArrayDim::Const(2), ArrayDim::Const(4)];
        assert!(
            !CppParser::array_string_init_fits(&lit, false, &ch, &[], &two_dims),
            "多维是 brace elision 的另一族"
        );
        assert!(
            !CppParser::array_string_init_fits(&lit, false, &MangleType::Int, &[], &one(4)),
            "非字符元素 (宽 != 1) 本站未验证"
        );
        assert!(
            !CppParser::array_string_init_fits(
                &CppExpr::InitList(vec![CppExpr::IntLit(1)]),
                false,
                &ch,
                &[],
                &one(4)
            ),
            "列表形态由 D23 的门接收, 不经本门"
        );
    }

    /// D90: 局部字符数组的字符串字面量初值在**解析层**的落点。
    ///
    /// 缺陷: `char l1[] = "hello"` 的初值过去被「仅消费不建模」丢掉 (与 D23 的列表
    /// 初值同病, 列表那一半已修), AST 里是 `init: None` → 后端连「有一个初始化式」
    /// 都不知道, 实测 16 形里 14 形读回未初始化栈垃圾 `-6 -42 13 127`
    /// (g++ `104 101 111 0`)。
    ///
    /// 断言自带命中计数: 只要有一条根本没走到 (例如整条语句被降级成
    /// `OpaqueStmt`, 或变体形态改了), 测试必须红而不是默默绿过去。
    #[test]
    fn d90_local_char_array_string_init_is_kept_in_ast() {
        let src = b"int f() { char a[] = \"abc\"; char b[6] = \"hello\"; char c[2] = \"hi\";\
                    static char d[] = \"st\"; int e[4] = \"abc\"; char g[8] = \"xy\" \"z\"; return 0; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "本件不得靠降级逃过检查: {stmts:?}"
        );
        let init_of = |want: &str| -> Option<CppExpr> {
            for s in &stmts {
                match s {
                    CppStmt::LocalVar { name, init, .. } if name == want => return init.clone(),
                    _ => {},
                }
            }
            panic!("未找到局部变量 {want}: {stmts:?}");
        };
        let mut hit = 0;
        // 接住的三种形态: 省略边界、定长恰好、相邻拼接。
        for (name, ty_want) in [
            ("a", MangleType::Array(Box::new(MangleType::Char), 4)),
            ("b", MangleType::Array(Box::new(MangleType::Char), 6)),
            ("g", MangleType::Array(Box::new(MangleType::Char), 8)),
        ] {
            assert!(
                matches!(init_of(name), Some(CppExpr::StrLit(_)) | Some(CppExpr::StrConcat(_))),
                "{name} 的字符串初值必须挂进 AST"
            );
            for s in &stmts {
                if let CppStmt::LocalVar { name: n, ty, .. } = s {
                    if n == name {
                        assert_eq!(*ty, ty_want, "{name} 的边界推导不得被改动: {s:?}");
                    }
                }
            }
            hit += 1;
        }
        // 刻意不接的两种形态: 行为逐字不变 (初值仍被丢弃)。
        // `c` 装不下 ("hi" 要 3 槽), `e` 元素不是字符。
        for name in ["c", "e"] {
            assert!(init_of(name).is_none(), "{name} 超出 D90 门控, 初值必须仍被丢弃");
            hit += 1;
        }
        let mut static_hit = false;
        for s in &stmts {
            if let CppStmt::StaticLocal { name, init, .. } = s {
                if name == "d" {
                    assert!(init.is_none(), "static 局部字符数组必须仍不接: {s:?}");
                    static_hit = true;
                }
            }
        }
        assert!(static_hit, "static 那条形根本没走到 (未产出 StaticLocal): {stmts:?}");
        assert_eq!(hit, 5, "六条形都要真的走到: {stmts:?}");
    }

    /// 两条护栏在**解析层**的落点 (D23 半边)。断言自带命中计数: 只要有一条根本没
    /// 走到 (例如整条语句被降级成 `OpaqueStmt`, 或变体形态改了), 测试必须红而不是
    /// 默默绿过去。
    ///
    /// 原名 `local_array_init_gates_keep_string_and_static_forms_untouched` 的「字符串
    /// 半边」已被 D90 推翻 (字符串初值现在要接), 故本件更名后只管 `static` 列表;
    /// 字符串那半边的正向断言移到
    /// [`d90_local_char_array_string_init_is_kept_in_ast`], 这里只保留
    /// 「D24 的边界推导不得因为挂载初值而漂」这条仍在效的护栏。
    #[test]
    fn local_array_init_gates_keep_static_lists_untouched() {
        let src = b"int f() { char s[] = \"abc\"; static int a[3] = {1, 2, 3}; return 0; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "本件不得靠降级逃过检查: {stmts:?}"
        );
        let mut hit = 0;
        for s in &stmts {
            match s {
                CppStmt::LocalVar { name, init, ty, .. } if name == "s" => {
                    // D90 之后字符串初值要挂进 AST (正向细节由 d90_ 单测钉住);
                    // 这里只钉「挂载不得改写 D24 推出来的边界 (3 字节 + `\0`)」。
                    assert!(init.is_some(), "`char s[] = \"abc\"` 的初值必须挂进 AST: {s:?}");
                    assert_eq!(
                        *ty,
                        MangleType::Array(Box::new(MangleType::Char), 4),
                        "字符串推边界的行为不得被改动: {s:?}"
                    );
                    hit += 1;
                },
                CppStmt::StaticLocal { name, init, .. } if name == "a" => {
                    assert!(init.is_none(), "static 局部数组的初值必须仍被丢弃: {s:?}");
                    hit += 1;
                },
                _ => {},
            }
        }
        assert_eq!(hit, 2, "两条护栏都要真的走到: {stmts:?}");
    }

    // ===== D59: 含 `e`/`E` 数字的十六进制**整数**字面量被误判成浮点 =====

    #[test]
    fn d59_hex_int_with_e_digit_is_int_lit() {
        // `0x004e` 里的 `e` 是十六进制数字 [lex.icon], 不是指数记号。旧 `is_float_number`
        // 只看 `contains('e')` → 判成 FloatLit → `"0x004e".parse::<f64>()` 失败,
        // 局部语境**静默得 0**（实测 `int a = 0x004e; return a;` dcc 给 0 / g++ 给 78）。
        let src = b"int f() { int a = 0x004e; return a; }";
        let stmts = fn_body_stmts(src, "f");
        let init = match &stmts[0] {
            CppStmt::LocalVar { name, init, .. } => {
                assert_eq!(name, "a", "变的是哪条局部声明: {stmts:?}");
                init.clone().expect("`int a = 0x004e;` 的初值不应被丢弃")
            },
            other => panic!("应产出 LocalVar, 实际: {other:?}"),
        };
        match init {
            // 78 在有符号 32 位内 → [lex.icon] 推定就是 `int`, 不该有 Cast 壳
            CppExpr::IntLit(v) => assert_eq!(v, 78, "0x004e 应是整数 78, 实际: {v}"),
            other => panic!("0x004e 应是 IntLit (被当浮点就是 D59 复发): {other:?}"),
        }
    }

    #[test]
    fn d59_hex_uppercase_e_keeps_unsigned_literal_type() {
        // 大写 `E` 同形。`0xDEADBEEF` 超出有符号 int → [lex.icon]/6 推定 `unsigned int`,
        // 由 `int_literal_expr` 包一层 `Cast(Uint, _)`。这层壳必须还在 —— 不然本改动
        // 只是把一种错值 (0.0) 换成另一种 (按有符号 32 位截断)。
        let src = b"int f() { unsigned a = 0xDEADBEEF; return a; }";
        let stmts = fn_body_stmts(src, "f");
        let init = match &stmts[0] {
            CppStmt::LocalVar { init, .. } => init.clone().expect("初值不应被丢弃"),
            other => panic!("应产出 LocalVar, 实际: {other:?}"),
        };
        match init {
            CppExpr::Cast(MangleType::Uint, inner) => match inner.as_ref() {
                CppExpr::IntLit(v) => assert_eq!(*v, 3_735_928_559, "值被截断: {v}"),
                other => panic!("Cast 内层应是 IntLit, 实际: {other:?}"),
            },
            other => panic!("0xDEADBEEF 应是 unsigned 包壳的整数字面量, 实际: {other:?}"),
        }
    }

    #[test]
    fn d59_hex_float_exponent_still_classified_as_float() {
        // 反向护栏: 十六进制浮点 [lex.fcon] 的指数记号是 `p`/`P`, 它**仍**得 FloatLit。
        // (它的取值仍是错的 —— `0x1p2` 应得 4.0, 现在得 0.0: native 侧浮点文本解析不认
        //  `0x` 前缀。本站不拿这个错值当已修, 也不把它变坏, 只登记为相邻缺陷。)
        let src = b"double f() { double d = 0x1p2; return d; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[0] {
            CppStmt::LocalVar {
                init: Some(CppExpr::FloatLit(t)),
                ..
            } => {
                assert_eq!(t, "0x1p2", "字面量文本被改写: {t}")
            },
            other => panic!("`0x1p2` 应仍被当浮点, 实际: {other:?}"),
        }
    }

    #[test]
    fn d59_is_float_number_radix_table() {
        // 逐字形对照表 —— 本缺陷的全部护栏都在「基数分流」这一句话里, 所以上下两侧
        // 都得钉住: 一侧漏形就把整数当浮点 (静默 0), 另一侧漏形就把浮点当整数。
        let ints = [
            "0",
            "42",
            "0755",
            "0x1e",
            "0x004e",
            "0xFFE",
            "0xdeadbeef",
            "0xDEADBEEF",
            "0xFFu",
            "0x1eUL",
            "0xFEul",
            "0XABCDEF",
            "1'000'000",
        ];
        for t in ints {
            assert!(!is_float_number(t), "`{t}` 是整数字面量, 却被判成浮点");
        }
        let floats = [
            "1e3", ".5", ".0001", "1.5f", "3.", "2.0E10", "0x1p2", "0x1.8p3", "0x1p-2",
        ];
        for t in floats {
            assert!(is_float_number(t), "`{t}` 是浮点字面量, 却被判成整数");
        }
        // 两条谓词各自非空且合计 22 项 —— 空表会让上面两个循环假全绿。
        assert!(ints.len() >= 10 && floats.len() >= 5);
    }

    #[test]
    fn d59_case_label_with_hex_e_digit_is_foldable() {
        // 真实形状 (libcpp 生成的 Unicode 表 / `charset.cc` 的 switch):
        //     case 0x004e: case 0x1ffe: ...
        // 误判成浮点后 `eval_cpp_const` 折不出常量 → 整条 switch 报
        // `case label must be an integer constant expression`（probe 里 `charset` TU
        // 的首错；单这一个 TU 就有 649 个这类 case 标签）。
        let src = b"int f(int ucn) {\n\
            switch (ucn) {\n\
              case 0x004e: return 1;\n\
              case 0x1ffe: return 2;\n\
              default: return 0;\n\
            }\n\
        }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            !stmts.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "switch 不应被降级: {stmts:?}"
        );
        let mut vals: Vec<i64> = Vec::new();
        for s in &stmts {
            if let CppStmt::Switch { arms, .. } = s {
                for (label, _body) in arms {
                    match label {
                        Some(CppExpr::IntLit(v)) => vals.push(*v),
                        Some(other) => panic!("case 标签应是整数字面量, 实际: {other:?}"),
                        None => {}, // default
                    }
                }
            }
        }
        assert_eq!(vals, vec![78_i64, 8190_i64], "两个 case 标签都应折成整数");
    }

    #[test]
    fn d59_hex_e_ending_literal_does_not_swallow_binary_plus() {
        // D59 的**第二处**基数盲点: `absorb_truncated_exponent` 用「以 e/E 结尾」
        // 当作被词法截断的指数, 而 `0x1e` 也以 `e` 结尾 —— 于是 `0x1e + 3` 被粘成
        // 一个 Number `0x1e+3`, 再经 `parse_int_text` 的 `unwrap_or(0)` **静默得 0**
        // (实测 g++ 33 / 修前 dcc 0)。它只在上一半修好后才暴露: 之前整个
        // 字面量就被当浮点了, 轮不到接回。形状与 `0x1e - 3` / `0x1e + 0.5` 同。
        let src = b"int f() { int p = 0x1e + 3; int q = 0x1e - 3; return p + q; }";
        let stmts = fn_body_stmts(src, "f");
        let inits: Vec<CppExpr> = stmts
            .iter()
            .filter_map(|s| match s {
                CppStmt::LocalVar { init, .. } => init.clone(),
                _ => None,
            })
            .collect();
        // 自检: 两条声明都得真的走到 (空列表会让下面的循环假全绿)。
        assert_eq!(inits.len(), 2, "应看到两条局部声明: {stmts:?}");
        for (e, want) in inits.iter().zip([30_i64, 30].iter()) {
            match e {
                CppExpr::BinOp(op, l, r) => {
                    let lv = match l.as_ref() {
                        CppExpr::IntLit(v) => *v,
                        other => panic!("左侧 `0x1e` 应是 IntLit, 实际: {other:?}"),
                    };
                    assert_eq!(lv, *want, "左侧 `0x1e` 的值被接回成 junk 后偷变成 0");
                    assert!(matches!(r.as_ref(), CppExpr::IntLit(3)), "右操作数: {r:?}");
                    assert!(
                        matches!(op, BinOpKind::Add | BinOpKind::Sub),
                        "应仍是二元算术, 实际: {op:?}"
                    );
                },
                other => panic!("`0x1e + 3` 应仍是二元运算, 实际: {other:?}"),
            }
        }
    }

    #[test]
    fn d59_decimal_truncated_exponent_is_still_absorbed() {
        // 反向护栏: 把十六进制一侧排除后, **十进制**侧的接回必须原封不动 ——
        // 词法确实把 `1.0e-03f` 切成 `1.0e` `-` `03f`, 不接回就会变成减法表达式,
        // 实测 `(int)(x*1000)` 得 0 而不是 1。本单测钉住合并后的**文本**。
        let src = b"float f() { float x = 1.0e-03f; return x; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[0] {
            CppStmt::LocalVar {
                init: Some(CppExpr::FloatLit(t)),
                ..
            } => assert_eq!(t, "1.0e-03f", "十进制截断指数未被接回: {t}"),
            other => panic!("应产出合并后的 FloatLit, 实际: {other:?}"),
        }
    }

    // ===== D60: 函数式类型转换记法 `T(expr)` / 临时量 `T()` ([expr.type.conv]) =====

    /// 单词标量类型说明符 + `(expr)` 必须 desugar 成与 C 风格 `(T)expr` 同形的
    /// `CppExpr::Cast` (单一真源), 内层就是那个实参。
    #[test]
    fn d60_functional_cast_scalar_produces_cast_node() {
        let src = b"int f() { int x = 5; int a = int(x); return a; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[1] {
            CppStmt::LocalVar {
                init: Some(CppExpr::Cast(ty, inner)),
                ..
            } => {
                assert_eq!(*ty, MangleType::Int);
                assert!(
                    matches!(&**inner, CppExpr::Ident(n) if n == "x"),
                    "内层应是实参 x: {inner:?}"
                );
            },
            other => panic!("int(x) 应产出 Cast(Int, Ident x), 实得 {other:?}"),
        }
        assert_no_error_diag(src);
    }

    /// `T()` 值初始化: 0 实参折叠成 `Cast(ty, IntLit(0))` (标量零初始化)。
    #[test]
    fn d60_functional_cast_value_init_is_zero() {
        let src = b"int f() { int a = int(); double d = double(); return a; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[0] {
            CppStmt::LocalVar {
                init: Some(CppExpr::Cast(ty, inner)),
                ..
            } => {
                assert_eq!(*ty, MangleType::Int);
                assert!(matches!(&**inner, CppExpr::IntLit(0)), "T() 应零初始化: {inner:?}");
            },
            other => panic!("int() 应产出 Cast(Int, IntLit 0), 实得 {other:?}"),
        }
        match &stmts[1] {
            CppStmt::LocalVar {
                init: Some(CppExpr::Cast(MangleType::Double, _)),
                ..
            } => {},
            other => panic!("double() 应产出 Cast(Double, ..), 实得 {other:?}"),
        }
        assert_no_error_diag(src);
    }

    /// 反护栏: 普通函数调用 `g(x)` 的 `g` 非类型关键字, 绝不误判为转换 (仍是 Call)。
    #[test]
    fn d60_fn_call_is_not_mistaken_for_cast() {
        let src = b"int g(int); int f() { int x = 5; int y = g(x); return y; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[1] {
            CppStmt::LocalVar {
                init: Some(CppExpr::Call(_, args)),
                ..
            } => assert_eq!(args.len(), 1, "g(x) 应是单实参调用"),
            other => panic!("g(x) 应保持 Call 形态, 实得 {other:?}"),
        }
        assert_no_error_diag(src);
    }

    /// 反护栏: 多词基本类型说明符 `unsigned long(x)` 不是合法函数式转换 (g++ 亦拒),
    /// 第二词不是 `(` → 门控落空 → 表达式解析失败、整条语句降级, 绝不静默产出错值。
    #[test]
    fn d60_multiword_specifier_is_not_a_functional_cast() {
        let src = b"int f() { int x = 5; int a = unsigned long(x); return a; }";
        let stmts = fn_body_stmts(src, "f");
        let has_cast = stmts.iter().any(|s| {
            matches!(
                s,
                CppStmt::LocalVar {
                    init: Some(CppExpr::Cast(..)),
                    ..
                }
            )
        });
        assert!(!has_cast, "unsigned long(x) 不得被误折成 Cast: {stmts:?}");
    }

    // ===== D68: 声明级 GNU/C++ 前导属性 ([dcl.attr]/[attr.common]) =====

    /// 顶层声明列表 (D68 前导属性测试共用): 前导属性是否被降级成碎片
    /// Opaque, 只能在**顶层声明序列**里区分, 而非函数体语句。
    fn top_decls(src: &[u8]) -> Vec<CppDecl> {
        let mut p = CppParser::new(src, "t.cpp");
        p.parse_top_level().expect("顶层解析应成功")
    }

    /// 单个 GNU `__attribute__((...))` 前于返回类型: 必须产出 FreeFn, 不残留
    /// 任何 Opaque (旧行为: 属性被拆成 `((__format__ ...))` 等顶层碎片 Opaque)。
    #[test]
    fn d68_leading_gnu_attr_before_fn_emits_freefn_not_opaque() {
        let src = b"__attribute__((__format__(__printf__, 2, 3)))\n\
                     int wrap(const char *s, ...) { return 1; }";
        let decls = top_decls(src);
        assert!(
            decls.iter().all(|d| !matches!(d, CppDecl::Opaque(_))),
            "前导属性不得被拆成 Opaque: {decls:?}"
        );
        assert!(
            matches!(&decls[0], CppDecl::FreeFn { name, .. } if name == "wrap"),
            "应产出 FreeFn wrap: {decls:?}"
        );
        assert_no_error_diag(src);
    }

    /// 两组连续 GNU 前导属性 + `static` (正是 libcpp errors.cc 里
    /// `ATTRIBUTE_CPP_PPDIAG(5,0)` 展开后的形态, 含嵌套圆括号 + 标识符实参)。
    #[test]
    fn d68_multiple_consecutive_attrs_before_static() {
        let src = b"__attribute__((__format__(__gcc_diag__, 5 , 0))) __attribute__((__nonnull__(5)))\n\
                     static bool diag(int a, int b, int c, int d, const char *f, ...) { return true; }";
        let decls = top_decls(src);
        assert!(
            decls.iter().all(|d| !matches!(d, CppDecl::Opaque(_))),
            "两组前导属性不得被拆成碎片 Opaque: {decls:?}"
        );
        assert!(
            matches!(&decls[0], CppDecl::FreeFn { name, .. } if name == "diag"),
            "应产出 FreeFn diag: {decls:?}"
        );
        assert_no_error_diag(src);
    }

    /// C++11 `[[...]]` 前导属性同样被跳过 (方括号配平)。
    #[test]
    fn d68_cxx11_bracket_attr_before_decl() {
        let src = b"[[maybe_unused]] int f() { return 0; }";
        let decls = top_decls(src);
        assert!(
            decls.iter().all(|d| !matches!(d, CppDecl::Opaque(_))),
            "[[...]] 前导属性不得被拆成 Opaque: {decls:?}"
        );
        assert!(
            matches!(&decls[0], CppDecl::FreeFn { name, .. } if name == "f"),
            "应产出 FreeFn f: {decls:?}"
        );
        assert_no_error_diag(src);
    }

    /// 类内成员声明的前导属性 (GNU + C++11) 不吞成员、不产 Opaque。
    #[test]
    fn d68_member_leading_attrs_present() {
        let src = b"struct S { __attribute__((__always_inline__)) int f() { return 1; } \
                     [[nodiscard]] int g() { return 2; } \
                     __attribute__((__aligned__(16))) long x; };";
        let decls = top_decls(src);
        let class = match &decls[0] {
            CppDecl::Class(c) => c,
            other => panic!("预期 Class, 实得 {other:?}"),
        };
        assert!(
            class
                .members
                .iter()
                .all(|m| !matches!(m, CppDecl::Opaque(_))),
            "成员前导属性不得被拆成 Opaque: {:?}",
            class.members
        );
        let names: Vec<&str> = class
            .members
            .iter()
            .filter_map(|m| match m {
                CppDecl::MemberFn { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert!(names.contains(&"f") && names.contains(&"g"), "成员 f/g 应存在: {names:?}");
        assert!(
            class
                .members
                .iter()
                .any(|m| matches!(m, CppDecl::MemberVar { name, .. } if name == "x")),
            "数据成员 x 应存在: {:?}",
            class.members
        );
        assert_no_error_diag(src);
    }

    /// 反护栏 (保守门控核心): 非属性的 `IDENT(args)` 不得被当前缀吃掉。
    /// `NOT_AN_ATTR(x)` 既不是 `__attribute__`/`__attribute` 也不是 `[[` →
    /// `skip_leading_attributes` 不碰它 → 它仍走既有容错, 留下一段 Opaque。若门控
    /// 错把它当属性吞了, 顶层只剩干净的 FreeFn f 且**无** Opaque —— 用「存在 Opaque」
    /// 区分两种行为。
    #[test]
    fn d68_non_attribute_ident_call_is_not_eaten() {
        let src = b"NOT_AN_ATTR(x) int f(){ return 0; }";
        let decls = top_decls(src);
        assert!(
            decls.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "非属性 IDENT(args) 不得被前缀跳过吞掉 (应仍留 Opaque): {decls:?}"
        );
    }

    // ===== D70: `extern "C" { ... }` 块体在主解析器里解析一次 =====

    /// 块体文本截取必须精确到 token 边界: `typedef struct { ... } mydiv_t;`
    /// 解析成真正的 `Typedef` (而非因 `typedef` 被切掉而退化为同名变量声明)。
    /// 旧缺陷: `inner_start` 在 bump 掉 `{` 之后才取 (=`lex.pos` 已是下一 token
    /// 末尾) → 吃掉 `typedef`; `inner_end` 在遇到 `}` 之后才取 → 多吃闭合 `}`。
    #[test]
    fn d70_extern_c_block_captures_typedef_not_variable() {
        let src = b"extern \"C\" {\n  typedef struct { long q; long r; } mydiv_t;\n}\n";
        let decls = top_decls(src);
        let block = match &decls[0] {
            CppDecl::RawExternC(_text, inner) => inner,
            other => panic!("预期 RawExternC, 实得 {other:?}"),
        };
        assert!(!block.is_empty(), "extern \"C\" 块体应解析出真实声明 (非空)");
        assert!(
            block
                .iter()
                .any(|d| matches!(d, CppDecl::Typedef { name, .. } if name == "mydiv_t")),
            "typedef struct{{...}} mydiv_t 应产出 Typedef(mydiv_t), 而非被当变量: {block:?}"
        );
        assert_no_error_diag(src);
    }

    /// 块内枚举量经 `absorb_fold_tables` 回灌主解析器 `int_consts`, 使后续
    /// 常量折叠可见 (GCC internal.h 整份包在 `extern \"C\"` 里的核心机制)。
    #[test]
    fn d70_extern_c_block_enum_const_absorbed_into_main_parser() {
        let src = b"extern \"C\" {\n  struct spec_nodes { enum { M_EXPORT, M_HWM }; };\n}\n";
        let mut p = CppParser::new(src, "t.cpp");
        p.parse_top_level().expect("顶层解析应成功");
        assert!(
            p.int_consts
                .iter()
                .any(|(n, v)| n == "M_HWM" && v == &Some(1)),
            "块内枚举量 M_HWM 应回灌主解析器常量表 (值 1): {:?}",
            p.int_consts
                .iter()
                .filter(|(n, _)| n == "M_HWM" || n == "M_EXPORT")
                .collect::<Vec<_>>()
        );
        assert_no_error_diag(src);
    }

    /// 反护栏 (核心症状): 用块内枚举量作**局部数组维度**必须折得动, 整条
    /// local var 不降级 OpaqueStmt (D70 首错 `int x[spec_nodes::M_HWM]` 的最小形)。
    #[test]
    fn d70_local_array_dim_folds_with_extern_c_block_enum() {
        let src = b"extern \"C\" {\n  enum { MM_A, MM_HWM };\n}\n\
                    int f() { int x[MM_HWM] = {0}; return x[0]; }";
        let body = fn_body_stmts(src, "f");
        assert!(
            body.iter()
                .any(|s| matches!(s, CppStmt::LocalVar { .. } | CppStmt::LocalVarList { .. })),
            "局部数组应折成 LocalVar, 不降级 Opaque: {body:?}"
        );
        assert!(
            !body.iter().any(|s| matches!(s, CppStmt::OpaqueStmt(_))),
            "块内枚举量必须对局部数组维度折叠可见 (D70): {body:?}"
        );
        assert_no_error_diag(src);
    }

    /// 匿名聚合唯一名计数器跨子解析器连续: 顶层匿名 union 占 `_1`, 其后
    /// `extern \"C\"` 块内函数体的匿名 union 必须接续到 `_2` (而非从 0 重启
    /// 撞上 `_1`), 保证一次翻译里 `__anon_aggr_N` 全局唯一。
    #[test]
    fn d70_anon_aggr_counter_continues_across_extern_c_block() {
        let src = b"int af(){ union { int x; } v; return v.x; }\n\
                    extern \"C\" { int bf(){ union { long y; } w; return (int)w.y; } }\n";
        let decls = top_decls(src);
        let mut anon: Vec<String> = Vec::new();
        for d in &decls {
            match d {
                CppDecl::Class(c) if c.name.starts_with("__anon_aggr_") => {
                    anon.push(c.name.clone())
                },
                CppDecl::RawExternC(_, inner) => {
                    for id in inner {
                        if let CppDecl::Class(c) = id {
                            if c.name.starts_with("__anon_aggr_") {
                                anon.push(c.name.clone());
                            }
                        }
                    }
                },
                _ => {},
            }
        }
        assert_eq!(
            anon,
            vec!["__anon_aggr_1".to_string(), "__anon_aggr_2".to_string()],
            "顶层与块内匿名聚合应按全局连续编号 _1/_2 (块内不得重启为 _1)"
        );
        assert_no_error_diag(src);
    }

    /// 块内 `typedef struct {...} mydiv_t;` 的类型名经 AST 路径登记在**子解析器**,
    /// 必须并回主解析器 `type_names`。否则块外 `sizeof(mydiv_t)` / `typeid(mydiv_t)`
    /// 的「括号里是类型还是表达式」消歧会把它误当普通标识符 (主解析器惰性全源
    /// 扫描对含 `;` 的匿名 struct 体会漏名——只收到内层 `q`/`r`, 收不到尾部的
    /// `mydiv_t`, 故不能依赖扫描兑底, 必须显式并回)。
    #[test]
    fn d70_extern_c_block_typename_absorbed_into_main_type_names() {
        let src = b"extern \"C\" { typedef struct { long q; long r; } mydiv_t; }\n";
        let mut p = CppParser::new(src, "t.cpp");
        p.parse_top_level().expect("顶层解析应成功");
        assert!(
            p.type_names.contains("mydiv_t"),
            "块内 typedef 名 mydiv_t 应并回主解析器 type_names: {:?}",
            p.type_names
        );
    }

    // ===== D78: 具名转换是 cast-expression，必须接同一条后缀循环（与 typeid 同族）=====

    /// `const_cast<S *>(m)->x = v;` —— libcpp `line-map.cc:722/738/762` 的真实形状。
    /// 旧行为：`parse_unary` 的具名转换分支提前 `return Ok(..)`，绕过
    /// `parse_postfix_tail`，使 `->x` 无处安放 → 整条语句降级 `OpaqueStmt`
    ///（`line-map` TU 当时的首错）。现在必须解析成
    /// `Assign(PtrMember(ConstCast{..}, "x"), Ident("v"))`。
    #[test]
    fn d78_named_cast_then_arrow_member_keeps_postfix_chain() {
        let src = b"struct S { int x; };\n\
                    int f(S *m, int v) { const_cast<S *>(m)->x = v; return m->x; }";
        let stmts = fn_body_stmts(src, "f");
        match &stmts[0] {
            CppStmt::Expr(CppExpr::BinOp(BinOpKind::Assign, lhs, rhs)) => {
                match lhs.as_ref() {
                    CppExpr::PtrMember(obj, name) => {
                        assert_eq!(name, "x", "成员名: {name}");
                        assert!(
                            matches!(obj.as_ref(), CppExpr::ConstCast { .. }),
                            "`->` 的基应是 ConstCast 本身, 实得: {obj:?}"
                        );
                    },
                    other => panic!("左侧应是 PtrMember(ConstCast, x), 实得: {other:?}"),
                }
                assert!(
                    matches!(&**rhs, CppExpr::Ident(n) if n == "v"),
                    "右侧应是 v, 实得: {rhs:?}"
                );
            },
            other => panic!("首条应是 const_cast(..)->x = v 的赋值, 实得: {other:?}"),
        }
        assert_no_error_diag(src);
    }

    /// 四个具名转换 × 三种后缀（`->m` / `.m` / `[i]`）必须全部接上同一条后缀循环：
    /// 它们在 `parse_unary` 里同形地提前 return，漏一个就留一处静默降级。
    #[test]
    fn d78_all_four_named_casts_accept_postfix_shapes() {
        let cases = [
            ("struct S{int x;}; int f(S *m){ return const_cast<S *>(m)->x; }", "const_cast->"),
            (
                "struct S{int x;}; int f(const S &r){ return const_cast<S &>(r).x; }",
                "const_cast.",
            ),
            (
                "struct S{int x;}; int f(S *m){ return static_cast<S *>(m)->x; }",
                "static_cast->",
            ),
            (
                "struct B{int x;}; struct D: B{}; int f(D *d){ return dynamic_cast<B *>(d)->x; }",
                "dynamic_cast->",
            ),
            (
                "struct B{int a[4];}; int f(B &b){ return reinterpret_cast<int *>(&b)[2]; }",
                "reinterpret_cast[]",
            ),
        ];
        for (src, label) in cases {
            let stmts = fn_body_stmts(src.as_bytes(), "f");
            let expr = match stmts.last().expect("应有 return 语句") {
                CppStmt::Return(Some(e)) => e,
                other => panic!("{label}: 末条应是 return, 实得 {other:?}"),
            };
            // 最外层必须是后缀运算（成员 / 下标），其基座是具名转换节点本身。
            let base = match expr {
                CppExpr::PtrMember(b, _) | CppExpr::Member(b, _) => b.as_ref(),
                CppExpr::BinOp(BinOpKind::Index, b, _) => b.as_ref(),
                other => panic!("{label}: 外层应是后缀运算, 实得 {other:?}"),
            };
            assert!(
                matches!(
                    base,
                    CppExpr::ConstCast { .. }
                        | CppExpr::StaticCast { .. }
                        | CppExpr::ReinterpretCast { .. }
                        | CppExpr::DynamicCast { .. }
                ),
                "{label}: 后缀的基应是具名转换节点, 实得 {base:?}"
            );
            assert_no_error_diag(src.as_bytes());
        }
    }

    /// 反向护栏：后缀循环只接在 **cast-expression** 上。`sizeof` 产的是
    /// unary-expression（[expr.sizeof]），`sizeof (S).x` 本来就不是合法 C++，
    /// 故 sizeof 分支**不**走 `parse_postfix_tail` —— 这条不变量必须钉住，
    /// 否则「把失败的解析变成功」会扩到文法不允许的位置上。
    #[test]
    fn d78_sizeof_result_does_not_take_postfix_chain() {
        let src = b"struct S { int x; };\nint f() { return sizeof (S).x; }";
        let stmts = fn_body_stmts(src, "f");
        assert!(
            matches!(stmts.last(), Some(CppStmt::OpaqueStmt(_))),
            "`sizeof (S).x` 不是合法 C++, 应继续降级而不是被静默接受: {:?}",
            stmts.last()
        );
    }
}

// ===== G14: Dependent Name Analysis (Two-Phase Lookup Support) =====

use std::collections::HashSet;

/// 检查一个标识符是否是模板参数
pub fn is_template_parameter(name: &str, params: &[TemplateParam]) -> bool {
    params.iter().any(|p| p.name == name)
}

/// 检查表达式是否依赖于模板参数
pub fn is_dependent_expression(expr: &CppExpr, params: &[TemplateParam]) -> bool {
    match expr {
        // 标识符如果是模板参数名，则是依赖的
        CppExpr::Ident(name) => is_template_parameter(name, params),
        // 成员访问 obj.member - 如果 obj 是依赖的，则整个表达式是依赖的
        CppExpr::Member(obj, _member) => is_dependent_expression(obj, params),
        CppExpr::PtrMember(obj, _member) => is_dependent_expression(obj, params),
        // 调用 - 检查callee
        CppExpr::Call(callee, args) => {
            is_dependent_expression(callee, params)
                || args.iter().any(|arg| is_dependent_expression(arg, params))
        },
        // 二元/一元运算 - 操作数检查
        CppExpr::BinOp(_op, lhs, rhs) => {
            is_dependent_expression(lhs, params) || is_dependent_expression(rhs, params)
        },
        CppExpr::UnaryOp(_op, operand) => is_dependent_expression(operand, params),
        // 其他表达式类型默认非依赖
        _ => false,
    }
}

/// 分析声明中的依赖名称
pub fn analyze_dependent_names_for_decl(
    decl: &CppDecl,
    params: &[TemplateParam],
) -> DependentAnalysisResult {
    let mut dependent = HashSet::new();
    let mut non_dependent = HashSet::new();

    fn collect_identifiers<'a>(expr: &'a CppExpr, ids: &mut Vec<&'a str>) {
        match expr {
            CppExpr::Ident(name) => ids.push(name),
            CppExpr::Member(obj, member) => {
                collect_identifiers(obj, ids);
                ids.push(member);
            },
            CppExpr::PtrMember(obj, member) => {
                collect_identifiers(obj, ids);
                ids.push(member);
            },
            CppExpr::Call(f, args) => {
                collect_identifiers(f, ids);
                for arg in args {
                    collect_identifiers(arg, ids);
                }
            },
            CppExpr::BinOp(_op, lhs, rhs) => {
                collect_identifiers(lhs, ids);
                collect_identifiers(rhs, ids);
            },
            CppExpr::UnaryOp(_op, operand) => {
                collect_identifiers(operand, ids);
            },
            _ => {},
        }
    }

    // 遍历声明中的所有表达式
    match decl {
        CppDecl::FreeFn {
            ret,
            params: fn_params,
            body,
            ..
        } => {
            // 返回类型
            collect_types(ret, &mut non_dependent); // 暂时都视为非依赖
                                                    // 参数类型
            for (_name, ty) in fn_params {
                collect_types(ty, &mut non_dependent);
            }
            // 函数体
            for stmt in &body.stmts {
                collect_from_stmt(stmt, params, &mut dependent, &mut non_dependent);
            }
        },
        CppDecl::MemberFn {
            ret,
            params: fn_params,
            body,
            class,
            ..
        } => {
            collect_types(ret, &mut non_dependent);
            for (_name, ty) in fn_params {
                collect_types(ty, &mut non_dependent);
            }
            // 类名也参与依赖检查
            let all_params = {
                let mut extended = params.to_vec();
                extended.push(TemplateParam {
                    name: class.clone(),
                    default: None,
                    non_type: None,
                    is_pack: false,
                    template_params: None,
                });
                extended
            };
            for stmt in &body.stmts {
                collect_from_stmt(stmt, &all_params, &mut dependent, &mut non_dependent);
            }
        },
        CppDecl::Class(c) => {
            // 基类
            for base in &c.bases {
                collect_types_from_spec(&base.name, &mut non_dependent);
            }
            // 成员
            for member in &c.members {
                match member {
                    CppDecl::MemberVar { ty, .. } => {
                        collect_types(ty, &mut non_dependent);
                    },
                    CppDecl::Typedef { target, .. } => {
                        collect_types(target, &mut non_dependent);
                    },
                    _ => {},
                }
            }
        },
        _ => {},
    }

    DependentAnalysisResult {
        dependent_names: dependent,
        non_dependent_names: non_dependent,
    }
}

/// 从语句中收集依赖信息
fn collect_from_stmt(
    stmt: &CppStmt,
    params: &[TemplateParam],
    dependent: &mut HashSet<String>,
    non_dependent: &mut HashSet<String>,
) {
    match stmt {
        CppStmt::Expr(expr) => {
            classify_expr(expr, params, dependent, non_dependent);
        },
        CppStmt::Return(Some(e)) => {
            classify_expr(e, params, dependent, non_dependent);
        },
        CppStmt::If { cond, then, els } => {
            classify_expr(cond, params, dependent, non_dependent);
            for s in &then.stmts {
                collect_from_stmt(s, params, dependent, non_dependent);
            }
            if let Some(else_body) = els {
                for s in &else_body.stmts {
                    collect_from_stmt(s, params, dependent, non_dependent);
                }
            }
        },
        CppStmt::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(_i) = init {
                // _i is Box<CppStmt>, recursively collect from this single statement
                // This is typically a variable declaration or empty
                // For now, skip collecting (it's usually simple)
            }
            if let Some(c) = cond {
                classify_expr(c, params, dependent, non_dependent);
            }
            if let Some(_s) = step {
                // _s is Box<CppStmt>, similarly just skip for now
            }
            for stmt in &body.stmts {
                collect_from_stmt(stmt, params, dependent, non_dependent);
            }
        },
        CppStmt::While { cond, body } => {
            classify_expr(cond, params, dependent, non_dependent);
            for stmt in &body.stmts {
                collect_from_stmt(stmt, params, dependent, non_dependent);
            }
        },
        CppStmt::LocalVar { ty, init, .. } => {
            collect_types(ty, non_dependent);
            if let Some(i) = init {
                classify_expr(i, params, dependent, non_dependent);
            }
        },
        CppStmt::StaticLocal { ty, init, .. } => {
            collect_types(ty, non_dependent);
            if let Some(i) = init {
                classify_expr(i, params, dependent, non_dependent);
            }
        },
        // 多 init-declarator: 共享 decl-specifier 与每个 declarator 的初始化式
        // 都要参与依赖名分类, 否则模板体里 `Pack... a = x, b = y;` 的类型/表达式
        // 会被漏判为非依赖。
        CppStmt::LocalVarList { spec, declarators } => {
            collect_types(&spec.ty, non_dependent);
            for d in declarators {
                if let Some(i) = &d.init {
                    classify_expr(i, params, dependent, non_dependent);
                }
            }
        },
        _ => {},
    }
}

/// 分类表达式：区分依赖和非依赖名称
fn classify_expr(
    expr: &CppExpr,
    params: &[TemplateParam],
    dependent: &mut HashSet<String>,
    non_dependent: &mut HashSet<String>,
) {
    match expr {
        CppExpr::Ident(name) => {
            if is_template_parameter(name, params) {
                dependent.insert(name.clone());
            } else {
                non_dependent.insert(name.clone());
            }
        },
        CppExpr::Member(obj, member) => {
            let obj_str = match obj.as_ref() {
                CppExpr::Ident(n) => n.clone(),
                _ => "expr".to_string(),
            };
            if is_dependent_expression(expr, params) {
                dependent.insert(format!("{}.{}", obj_str, member));
            } else {
                let obj_str = match obj.as_ref() {
                    CppExpr::Ident(n) => n.clone(),
                    _ => "expr".to_string(),
                };
                non_dependent.insert(format!("{}.{}", obj_str, member));
            }
        },
        CppExpr::PtrMember(obj, member) => {
            let obj_str = match obj.as_ref() {
                CppExpr::Ident(n) => n.clone(),
                _ => "expr".to_string(),
            };
            if is_dependent_expression(expr, params) {
                dependent.insert(format!("{}.{}", obj_str, member));
            } else {
                let obj_str = match obj.as_ref() {
                    CppExpr::Ident(n) => n.clone(),
                    _ => "expr".to_string(),
                };
                non_dependent.insert(format!("{}.{}", obj_str, member));
            }
        },
        _ => {
            // 递归处理子表达式 - 收集所有标识符
            let mut ids = Vec::new();
            collect_identifiers_for_classification(expr, &mut ids);
            for id in ids {
                if is_template_parameter(&id, params) {
                    dependent.insert(id);
                } else {
                    non_dependent.insert(id);
                }
            }
        },
    }
}

/// 收集表达式中的标识符用于分类（使用 String 以避免生命周期问题）
fn collect_identifiers_for_classification(expr: &CppExpr, ids: &mut Vec<String>) {
    match expr {
        CppExpr::Ident(name) => ids.push(name.clone()),
        CppExpr::Member(obj, member) => {
            collect_identifiers_for_classification(obj, ids);
            ids.push(member.clone());
        },
        CppExpr::PtrMember(obj, member) => {
            collect_identifiers_for_classification(obj, ids);
            ids.push(member.clone());
        },
        CppExpr::Call(f, args) => {
            collect_identifiers_for_classification(f, ids);
            for arg in args {
                collect_identifiers_for_classification(arg, ids);
            }
        },
        CppExpr::BinOp(_op, lhs, rhs) => {
            collect_identifiers_for_classification(lhs, ids);
            collect_identifiers_for_classification(rhs, ids);
        },
        CppExpr::UnaryOp(_op, operand) => {
            collect_identifiers_for_classification(operand, ids);
        },
        _ => {},
    }
}

/// 从类型中提取标识符
fn collect_types(ty: &MangleType, non_dependent: &mut HashSet<String>) {
    match ty {
        MangleType::Class(name) => {
            non_dependent.insert(name.clone());
        },
        MangleType::Pointer { to: inner, .. } | MangleType::Reference { to: inner, .. } => {
            collect_types(inner, non_dependent);
        },
        MangleType::Template { name, args } => {
            non_dependent.insert(name.clone());
            for arg in args {
                collect_types(arg, non_dependent);
            }
        },
        MangleType::TplMember { name, args, tail } => {
            // D212: 整条链拼成一个 `.` 分隔的名字 (旧的 `name.member` 两槽写法在
            // 三段链上会漏掉中间段), 链上每一段的实参表都递归收集。
            let mut dotted = name.clone();
            for l in tail {
                dotted.push('.');
                dotted.push_str(&l.name);
            }
            non_dependent.insert(dotted);
            for arg in args {
                collect_types(arg, non_dependent);
            }
            for l in tail {
                for arg in &l.args {
                    collect_types(arg, non_dependent);
                }
            }
        },
        _ => {},
    }
}

/// 从类型声明中提取标识符
fn collect_types_from_spec(spec: &str, non_dependent: &mut HashSet<String>) {
    // 简化：将完整类型声明作为非依赖标识符
    if !spec.is_empty() {
        non_dependent.insert(spec.to_string());
    }
}

/// 依赖分析结果
#[derive(Debug, Clone, Default)]
pub struct DependentAnalysisResult {
    pub dependent_names: HashSet<String>,
    pub non_dependent_names: HashSet<String>,
}
