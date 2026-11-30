//! Itanium C++ ABI 名字修饰 ( 扩展).
//!
//! 实现 Itanium C++ ABI 5.1 中 必需的子集:
//!   - 类名 / 限定名 / 嵌套名
//!   - 构造 (C1/C2/C3) / 析构 (D0/D1/D2)
//!   - 运算符重载 (operator+/-/*/.../()/<</>>/==/...)
//!   - 模板 (留作模板参数后缀)
//!   - vtable / typeinfo (_ZTV / _ZTI)
//!
//! 修饰格式 (简化):
//!   _ZN<name>E                   -- 嵌套名
//!   _ZN<len><class>E<name>E      -- 限定名
//!   _ZN<len><class>E<name>...    -- 成员函数 (含参数)
//!   C1 / C2 / C3                 -- 构造
//!   D0 / D1 / D2                 -- 析构
//!   _ZTV<name>                   -- vtable
//!   _ZTI<name>                   -- typeinfo
//!
//! 例子:
//!   Foo::bar()                 -> _ZN3Foo3barEv
//!   Foo::Foo(int)              -> _ZN3FooC1Ei
//!   Foo::~Foo()                -> _ZN3FooD1Ev
//!   Foo::operator+(int)        -> _ZN3FooaddEi (简化为 add/sub/mul/..)
//!   vtable for Foo             -> _ZTV3Foo
//!   typeinfo for Foo           -> _ZTI3Foo

use std::rc::Rc;

use crate::tokens::TokKind;

/// 指针 / 引用**所指类型**的顶层 cv 限定 ([dcl.type.cv])。
///
/// 为什么挂在 `Pointer`/`Reference` 节点上而不是叶子节点上: 「所指类型整体是不是
/// cv 限定的」正是重载身份与链接名要区分的那一位, 而更深一层的 cv 由更深一层
/// 的节点自己带 —— `const S *` = `Pointer{to_cv: CONST, S}`;
/// `const S **` = `Pointer{NONE, Pointer{CONST, S}}`（所指是「指向 const S 的指针」,
/// 它本身不限定）; `S * const *` = `Pointer{CONST, Pointer{NONE, S}}`（所指是
/// 「const 限定的 `S *`」）—— 三者在 Itanium 编码里分别是 `PKS_` / `PPKS_` /
/// `PKPS_`, 互相可区分也正靠这一位。
///
/// **刻意不表示的东西**: 声明子自身的顶层 cv（`S * const p` 里那个 `const` 限定
/// 的是 `p` 而不是所指）。它对形参按 [dcl.fct]/5 一律忽略, 对变量则今天已经由
/// 声明节点上的 `is_const` 布尔带着走, 进类型只会把 `f(S * const)` 与 `f(S *)`
/// 错当成两个函数（标准规定是同一个）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CvBits {
    /// 所指类型带 `const`
    pub is_const: bool,
    /// 所指类型带 `volatile`
    pub is_volatile: bool,
}

impl CvBits {
    /// 无限定 —— 写代码时用它, 而不是 `CvBits::default()`, 让「这里刻意不看 cv」可读。
    pub const NONE: Self = Self {
        is_const: false,
        is_volatile: false,
    };
    /// `const`
    pub const CONST: Self = Self {
        is_const: true,
        is_volatile: false,
    };
    /// `volatile`
    pub const VOLATILE: Self = Self {
        is_const: false,
        is_volatile: true,
    };

    /// 是不是「无限定」, 用于「只有带限定才改变行为」的门控。
    pub fn is_none(self) -> bool {
        !self.is_const && !self.is_volatile
    }

    /// D276: 类型**身份键** (`type_key` / 实例名) 里的 cv 标记, 唯一一份书写。
    ///
    /// 无限定时返回**空串**, 所以这条改动只给带 cv 的实参产生新键, 既有 key 与实例名
    /// 逐字不变 —— 这是 D87 把 `to_cv` 加进类型模型后**欠下的最后一格**: 字段有了,
    /// 身份编码里却没人读它 (`type_key` 当时写的是 `Pointer { to: t, .. }`), 于是
    /// `const S *` / `S *` / `volatile S *` 在特化身份上塔成同一个键。实测
    /// `/tmp/d275/p3.cpp` (只特化 `tr<int *>`, 问 `tr<volatile int *>::v`) 给 2,
    /// g++ 给 1 —— 为某个特化写的实现被静默套到另一个类型上。
    /// 顺序固定 (`c` 在前 `v` 在后), 不随字段遍历漂移。
    pub fn key_tag(self) -> &'static str {
        match (self.is_const, self.is_volatile) {
            (false, false) => "",
            (true, false) => "c_",
            (false, true) => "v_",
            (true, true) => "cv_",
        }
    }

    /// 把两个来源的 cv 合并（声明符的 `const` 与类型说明符的 `const` 可同时出现）。
    pub fn union_with(self, other: Self) -> Self {
        Self {
            is_const: self.is_const || other.is_const,
            is_volatile: self.is_volatile || other.is_volatile,
        }
    }

    /// `self` 是否**至少**带上 `other` 的全部限定（`self ⊇ other`）。
    ///
    /// 重载决议里这是 [conv.qual] 的合法方向：形参可以比实参更限定
    /// （`S*` 实参 -> `const S*` 形参），反过来则是去掉 cv，不是合法的隐式转换。
    pub fn covers(self, other: Self) -> bool {
        (!other.is_const || self.is_const) && (!other.is_volatile || self.is_volatile)
    }

    /// Itanium 风格的短码后缀: `const` -> `K`, `volatile` -> `V`, 无限定 -> 空串。
    /// 链接名与重载身份都必须经这里取码, 不允许各自另拼一套 (D87 的根因之一就是
    /// 「选择」与「命名」各自读同一个缺失的位)。
    pub fn sig_suffix(self) -> &'static str {
        match (self.is_const, self.is_volatile) {
            (false, false) => "",
            (true, false) => "K",
            (false, true) => "V",
            (true, true) => "KV",
        }
    }
}

/// 数组边界的**未求值形态** ([`MangleType::ArrayDyn`] 的负载)。
///
/// 两条出路对应两条标准规则, 必须能在类型层区分开:
/// - [`ArrayBound::Dep`]: [temp.dep.constexpr] —— 下标是**非类型模板形参名**
///   (`T items[N];` 的 `N`), 模板定义处确实没有定长值, 单态化时由
///   `substitute_type` 代入实参折回定长 `Array`; 未实例化的模板定义体里残留本形态
///   是合法的 (它不会被发射), 按不完整数组处理。
/// - [`ArrayBound::Deferred`]: [dcl.array]/5 —— 声明符里**写了**一个显式边界,
///   它必须是转换后的整型常量表达式。parser 单趟扫描求不出 (值只存在于符号表里:
///   类的 `static const`/`constexpr` 成员、类模板特化的成员), 于是把**边界表达式
///   本身**留到语义阶段, 由 `Sema::convert_type` 走 D196 的唯一折叠入口
///   [`crate::cpp::sema::Sema::fold_int_const_qual`] 求值; 仍证不出 = 硬诊断,
///   **绝不**降级成无边界数组 (那正是本项目红线禁止的静默错值)。
#[derive(Debug, Clone)]
pub enum ArrayBound {
    /// 依赖边界: 非类型模板形参名。
    Dep(Rc<str>),
    /// 显式边界, parser 折不动, 留住表达式待 sema 求值。
    Deferred(Rc<DeferredArrayBound>),
    /// 省略/未知边界 `[]` (不完整数组长度, 如 `extern T arr[];`)。不折叠, sema/native
    /// 当作未知长度数组处理。
    Unknown,
}

/// 一个**待 sema 求值**的显式数组边界。
#[derive(Debug)]
pub struct DeferredArrayBound {
    /// 边界的**源码原文** (由 parser 从 `[` 与 `]` 之间精确切出)。
    /// 诊断文案与类型键的注入性都靠它: 两个不同的边界不会塌成同一个 key。
    pub text: String,
    /// parser 在其自身作用域 / 模板注册表下解析出的边界表达式。
    /// 求值只走 sema 的既有权威, 这里不再复制任何折叠规则。
    pub expr: crate::cpp::parser::CppExpr,
}

/// 边界负载的**源码原文** (诊断 / 类型键)。
impl ArrayBound {
    pub fn text(&self) -> &str {
        match self {
            Self::Dep(name) => name,
            Self::Deferred(b) => &b.text,
            Self::Unknown => "",
        }
    }

    /// 依赖边界 (非类型模板形参名) 的名字; 非依赖边界返回 `None`。
    pub fn dep_name(&self) -> Option<&str> {
        match self {
            Self::Dep(name) => Some(name),
            Self::Deferred(_) => None,
            Self::Unknown => None,
        }
    }

    /// 待 sema 求值的显式边界; 依赖边界返回 `None`。
    pub fn deferred(&self) -> Option<&DeferredArrayBound> {
        match self {
            Self::Dep(_) => None,
            Self::Deferred(b) => Some(b),
            Self::Unknown => None,
        }
    }

    /// **类型键 / 链接名片段**用的边界标识 —— 与 [`Self::text`] 不同, 本函数带
    /// 判别式, 因此 `T items[N]` 的依赖边界 `Dep("N")` 与写了 `N` 的显式边界
    /// `Deferred("N")` 不会塌成同一个实例化 key (两者语义完全不同: 前者要等实参,
    /// 后者当场就得是常量)。
    ///
    /// `Dep` 的输出**与本轮改动前逐字节相同** (就是那个名字), 所以既有实例名 /
    /// 偏特化 pattern 匹配一概不受影响; 只有新出现的 `Deferred` 形态加了前缀。
    /// 非字母数字一律换成 `_` (返回值要能进 C 标识符), 而 `text` 本身是源码原文,
    /// 不同边界的原文不同 —— 归一化后仍由原文承担注入性。
    pub fn key(&self) -> String {
        match self {
            Self::Dep(name) => name.to_string(),
            Self::Deferred(b) => {
                let mut s = String::from("deferred_");
                for c in b.text.chars() {
                    s.push(if c.is_ascii_alphanumeric() { c } else { '_' });
                }
                s
            },
            Self::Unknown => "unknown".to_string(),
        }
    }
}

/// `PartialEq`/`Eq` **按边界原文 `text` 比** (这是类型键需要的注入性):
/// 两个 `Rc` 克隆指向同一边界时文本相同, 不同边界的源码文本不同, 而
/// `Dep`/`Deferred` 的判别式也参与比较 (形参名 `N` 与写了 `N` 的显式边界不互认)。
/// 比较 `text` 而不是 `expr` 是因为 `CppExpr` 没有结构相等 (派生它等于再写一份
/// 折叠器的形状表), 而文本已经足以唯一标识一个边界。
impl PartialEq for ArrayBound {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dep(a), Self::Dep(b)) => a == b,
            (Self::Deferred(a), Self::Deferred(b)) => a.text == b.text,
            _ => false,
        }
    }
}
impl Eq for ArrayBound {}

impl PartialEq for DeferredArrayBound {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}
impl Eq for DeferredArrayBound {}

/// 一个**待 sema 求值**的 `decltype` 操作数 ([expr.decltype])。
///
/// 形状与 [`DeferredArrayBound`] 同族, 理由也同族: parser 单趟给不出这个类型 ——
/// 它只存在于符号表里 (变量的声明类型、成员的声明类型、函数的返回类型),
/// 于是留住**操作数表达式本身**, 由 `Sema::convert_type` 按 [expr.decltype]/3-6
/// 折成真实类型。求值只走 sema 的既有权威, 这里不复制任何推导规则。
///
/// 为什么负载必须是**表达式**而不是一个已经算好的类型: [expr.decltype]/3-4 的
/// 规则按**表达式种类**分岔 (id-expression / 成员访问取声明类型, 其余按值类别
/// 加引用), 这些信息在类型层无法表达。
#[derive(Debug)]
pub struct DeferredDecltype {
    /// 括号内的**源码原文** (诊断文案 + 类型键注入性, 同 [`DeferredArrayBound::text`])。
    pub text: String,
    /// parser 解析出的操作数表达式。
    pub expr: crate::cpp::parser::CppExpr,
    /// D317: 操作数**所表示的类型**, 由预折一趟 (`native::prefold_decltype_arguments`)
    /// 在操作数的**声明点作用域**里折出来, 记在这里。
    ///
    /// WHY 记在节点上而不是由每个消费方各算一遍: `MangleType::DecltypeOf(Rc<..>)`
    /// 的 `Rc` 在整棵 AST 的克隆之间**共享同一个分配**, 于是「实参参与身份判定的那
    /// 一次」与「sema 拿同一份实参去查实例类」读到的必然是同一个答案 —— 两侧不可能
    /// 算出两个键。反过来, 任何一个「只在查的一侧折」的写法都会把**错值**缺陷换成
    /// **查不到实例**缺陷 (D170 红线: 同一个特化两枚实体)。
    ///
    /// WHY 只在**早于**任何身份计算的那一趟里写: 注册表带着全体声明的特化实参
    /// (`full_specs` / `partials`) 先于它们自己的声明被折叠, 中途写就会让同一个节点
    /// 在第一次折叠时是 `decltype_x`、之后是 `int` —— 又一个两枚实体。折不出的一律
    /// **保持未折** (诚实的不匹配), 绝不猜。
    ///
    /// 内部可变 (`RefCell`) 而不是一个 `pub` 字段: 记录点在 `&` 走查里, 而写入必须
    /// 对全 AST 的共享节点生效; 只写一次、之后只读, 不存在覆盖与竞争。
    resolved: std::cell::RefCell<Option<MangleType>>,
}

impl DeferredDecltype {
    /// 建一个尚未折出的 decltype 操作数 (D317: 折出的类型后到, 只能由 `record_denoted` 写入)。
    pub fn new(text: String, expr: crate::cpp::parser::CppExpr) -> Self {
        Self {
            text,
            expr,
            resolved: std::cell::RefCell::new(None),
        }
    }

    /// D317: 记下操作数所表示的类型。**已有记录时不覆盖** (first-writer-wins):
    /// 同一个节点在 AST 里只被书写一次, 两次记录意味着两条规则在抢同一个事实,
    /// 保留第一条才可能从实例名上看出是谁先写的。
    pub fn record_denoted(&self, ty: MangleType) {
        let mut slot = self.resolved.borrow_mut();
        if slot.is_none() {
            *slot = Some(ty);
        }
    }

    /// D317: 已折出的类型; `None` = 本站折不出, 调用方必须按「未折」如实保留。
    pub fn denoted(&self) -> Option<MangleType> {
        self.resolved.borrow().clone()
    }

    /// 是否已有记录 (预折一趟的幂等判据)。
    pub fn has_denotation(&self) -> bool {
        self.resolved.borrow().is_some()
    }

    /// [expr.decltype]/1 第一颗子弹: 操作数是一枚**未加括号**的 id-expression 或
    /// 类成员访问时, decltype 取该实体**声明**的类型 (不按值类别补引用)。
    ///
    /// 这一信息必须在解析期钉死: 括号在 parse 阶段被剥掉, `decltype(x)` 与
    /// `decltype((x))` 落到同一个 `CppExpr::Ident`, 只有源码原文 (`text`) 能区分二者。
    /// 于是 `decltype((x))` 的 `text` 以 `(` 开头 ⇒ 不是「未加括号实体」⇒ 走 /1 的值类别
    /// 一支 (左值补 `T&`); `decltype(x)` 的 `text` 是 `x` ⇒ 取声明类型 `int`。
    ///
    /// 注意 `*p` / `a[i]` / `a[i][j]` 这类**左值但非** id-expression/类成员访问
    /// 的表达式不在此列 —— 它们恒走值类别一支, 即使未加括号也补 `T&`
    /// ([`crate::cpp::sema::Sema::decl_type_of_expr`] 按源表达式形状判左值)。
    pub fn is_unparenthesized_entity(&self) -> bool {
        // 加过括号的一律不是「未加括号实体」。
        if self.text.starts_with('(') {
            return false;
        }
        matches!(
            &self.expr,
            crate::cpp::parser::CppExpr::Ident(_)
                | crate::cpp::parser::CppExpr::This
                | crate::cpp::parser::CppExpr::ThisMember(_)
                | crate::cpp::parser::CppExpr::QualifiedAccess(..)
                | crate::cpp::parser::CppExpr::Member(..)
                | crate::cpp::parser::CppExpr::PtrMember(..)
                | crate::cpp::parser::CppExpr::MemberTemplate { .. }
                | crate::cpp::parser::CppExpr::TplStaticAccess { .. }
                | crate::cpp::parser::CppExpr::MemberStar(..)
                | crate::cpp::parser::CppExpr::PtrMemberStar(..)
        )
    }
}

/// 按操作数原文比 —— 同 [`DeferredArrayBound`] 的理由: `CppExpr` 没有结构相等,
/// 而原文足以唯一标识一个 decltype 操作数。
impl PartialEq for DeferredDecltype {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}
impl Eq for DeferredDecltype {}

/// 类型编码 (内置类型 + 类引用).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MangleType {
    Void,
    Bool,
    Char,
    Schar,
    Uchar,
    Short,
    Ushort,
    Int,
    Uint,
    Long,
    Ulong,
    LongLong,
    UlongLong,
    /// GCC 扩展 `__int128` / `unsigned __int128`（16 字节，对齐 16）。
    ///
    /// 系统头与 GCC 自身源码里大量出现 (`__uint128_t`、`va_arg(ap, __int128)`
    /// 等)。此前 native 管线的类型词表不认它, 于是被当成**类名**报
    /// `unknown class type: __int128`。Itanium 编码是 `o` / `v`。
    Int128,
    UInt128,
    /// C++ 的 `wchar_t` ([basic.fundamental]/3: 它是有独立类型的**内建**类型,
    /// 与 int/long 不同 —— 重载可以按它区分)。Itanium 编码是 `w`,
    /// x86-64 SysV 下大小/对齐同 `int`(4)。
    ///
    /// 此前 C++ 前端完全没有它: `__cplusplus` 一旦正确定义 (D12), 系统头里的
    /// `wchar_t` 声明就报 `unknown class type: wchar_t`, 成为 libcpp 的新一格阻塞。
    Wchar,
    /// C++11 的 `char16_t`（[basic.fundamental]/3，Itanium 编码 `Ds`）。
    ///
    /// 与 `unsigned short` 在 ABI 宽度上相同，但不是同一类型：重载、模板实参与
    /// 类型标识必须区分。D66 登记前 C++ 前端把这两个词当普通类名。
    Char16,
    /// C++11 的 `char32_t`（[basic.fundamental]/3，Itanium 编码 `Di`）。
    Char32,
    /// GCC 扩展 `_Complex T`（glibc `bits/floatn.h` 的
    /// `typedef _Complex float __cfloat128` 被 `features.h` 拉进**每一个**包含
    /// 系统头的 TU，此前不认识它会让整条 typedef 降级成 opaque declaration，
    /// 于是 libcpp 的 16 个 TU 全部编不过）。
    ///
    /// Itanium 编码是 `C` + 内型（`_Complex float` → `Cf`，
    /// `_Complex long double` → `Ce`），大小/对齐由内型决定（2 个分量）。
    Complex(Box<MangleType>),
    /// D487: `std::nullptr_t`（[basic.fundamental]/10）。Itanium 编码 `Dn`。
    ///
    /// 它必须是独立类型：`nullptr` 交进指针是 [conv.ptr]/1 的标准转换，交进整型 /
    /// 浮点 / `bool` 一律**没有**转换 —— 折成 `int` 时前两半都量不到。
    NullPtr,
    Float,
    Double,
    LongDouble,
    /// 指针。`to_cv` = 所指类型的顶层 cv (D87: 旧形状不带它,
    /// 于是 `const S *` 与 `S *` 在类型层是同一个值)。
    Pointer {
        to_cv: CvBits,
        to: Box<MangleType>,
    },
    /// 左值引用 `T&`（`to_cv` 同 [`Self::Pointer`]）
    Reference {
        to_cv: CvBits,
        to: Box<MangleType>,
    },
    /// 右值引用 `T&&` —— **必须**是独立的一个种类, 不是 `Reference` 的一个 flag。
    ///
    /// 此前 `MangleType` 里根本没有 `T&&` 这个值: parser 把 `TokKind::Amp` 与
    /// `TokKind::AndAnd` 走**同一支** (parser.rs:11172), 于是 `f(int&)` 与 `f(int&&)`
    /// 得到同一个链接名。实测最小复现 (`/tmp/lam/ov.cpp`) 的 `nm` 给出**两枚同地址**
    /// 的 `f_Ri` 加一枚 `f_RKi`, 链接期报 `multiple definition of 'f_Ri'`; 而 g++ 的
    /// 真值是 `_Z1fRi` / `_Z1fRKi` / `_Z1fOi` 三枚不同的符号。
    /// 后果不是「链接不过」这么客气: 符号合并后**调用点会跳到另一枚实现**上,
    /// 那是静默绑错函数。
    ///
    /// WHY 新变体而不是给 `Reference` 加 `is_rvalue: bool`: 加字段只会有人**记得**
    /// 改那几个构造点, 而 `match` 站点全部静默通过; 新变体让编译器把每一处穷尽
    /// 匹配都点名出来 —— 本站要的就是这份穷尽性 (与 D310 的 `DecltypeOf` 同法)。
    /// Itanium 编码: 左值引用 `R`, 右值引用 `O`。
    RvalueReference {
        to_cv: CvBits,
        to: Box<MangleType>,
    },
    /// 对象自身的**顶层 cv** `const T` / `volatile T` ([basic.type.qualifier]/1)。
    ///
    /// D317: 让「顶层 cv」第一次成为**类型身份**的一部分。此前 parser 刻意把对象自身
    /// 的 cv 留在 [`crate::cpp::parser::InitDeclarator::top_cv`] 与各声明的
    /// `is_const`/`is_volatile` 侧位里 (D383/D535/D534 的口径), 类型本身不含它 ——
    /// 对重载/布局没问题, 但对 `decltype` 是致命的: `const int c; decltype(c)` 是
    /// `const int`, 与 `int` 是两个类型 ([temp.arg.type]/4), 折成 `int` 会让
    /// `is_same<int, decltype(c)>` 选中的是 `<T,T>` 偏特化 —— 实测 configure C++14
    /// 门禁 `11__test_type_deduction` 的 `== false` 断言当场打红 (静默错值的方向)。
    ///
    /// 这里的**适用面**只有「操作数所表示的那个类型」这一类位置 (decltype 折出的
    /// 答案、以及按该答案书写的对象类型)。函数类型的形参表按 [dcl.fct]/5 忽略顶层
    /// cv, 所以实例化键/链接名里出现它时必须先剥掉 (见
    /// [`crate::cpp::template::type_key`] 的 `Function` 臂与 `strip_fn_param_top_cv`)。
    ///
    /// WHY 不与 `Pointer { to_cv }` 合并成一个通用 `Cv { cv, to }`: 两者语义正交 ——
    /// 那是**所指**的 cv, 是类型身份的一部分却不出现在拼写上 (`const S *` 的类型是
    /// 「指向 const S 的指针」); 这一位是**对象自身**的 cv, 书上写在哪里就属于哪一层。
    /// 合成一个节点会让 `const S *` 与 `S * const` 在模型里无法区分。
    Qualified {
        cv: CvBits,
        to: Box<MangleType>,
    },
    /// 定长数组 `T[N]`（元素类型 + 元素个数）。
    /// 用于局部/全局数组声明的语义化，native 后端据此分配栈/静态存储。
    Array(Box<MangleType>, usize),
    /// 边界表达式**尚未求值**的数组 `T[BOUND]`：元素类型 + [`ArrayBound`] 负载。
    ///
    /// 负载原本只是一个 `String`(边界名字), 于是两种语义完全不同的东西在类型层
    /// 塌成了同一个值 ([temp.dep.constexpr] 的依赖边界 vs [dcl.array]/5 要求当场
    /// 可求的显式边界), sema 只能统一按「不完整数组」编过去 —— 实测
    /// `struct S { static const int K = 4; }; int h[S::K];` 被静默编成 4 字节对象
    /// (g++ 是 16)。现在负载留住**边界表达式本身**, 见 [`ArrayBound`]。
    ArrayDyn(Box<MangleType>, ArrayBound),
    /// 函数类型 `R(Args...)`。**典型出现在 `Pointer(...)` 里**（C++ 中
    /// 除声明/定义外没处能按值放一个函数对象），用法是
    /// `Pointer(Box::new(MangleType::Function{..}))` 表示 `R(*)(Args...)`。
    /// D105: 函数类型 typedef（`typedef R name(params);` 及括号形 `typedef R (name)(params);`）
    /// 的目标本身即裸 `Function`（typedef 名只是别名、不是对象），经它取指针才得
    /// `Pointer(Function)`；故所有类型替换/回绑遍历都须带 `Function` 递归臂（ret+params）。
    ///
    /// 为什么需要它（而不是把 `T (*f)(U)` 近似成 `Pointer(T)`）：
    /// native sema 的重载决议要把实参类型和形参类型逐字段比等。标准库的
    /// manipulator 重载（`istream& operator>>(istream& (*)(istream&))`、
    /// `ostream& operator<<(ostream& (*)(ostream&))`）的形参是**函数指针**，
    /// 丢了 `(U)` 部分后类型永远不相等，候选全部不可行，`is >> std::ws`
    /// 会退化成**内建 `>>`**（对流对象做 `shr`），得到垃圾 `this` → 运行期段错。
    Function {
        ret: Box<MangleType>,
        params: Vec<MangleType>,
    },
    Class(String),
    Ellipsis,
    /// `auto` 占位 - 由 lower 阶段基于 init 表达式推导真实类型
    Auto,
    /// `decltype(auto)` 占位 - 规则同 C++14: 用 decltype(expr) 推导,
    /// 保留引用与 cv 限定. 由 lower 阶段完成.
    DecltypeAuto,
    /// `decltype(expr)` —— 括号里写的是**表达式**, 其类型要到 sema 才知道。
    ///
    /// 此前 parser 的 [`crate::cpp::parser`] 类型路径把这一律折成
    /// `MangleType::Int` (源码注释自称「简化」), 于是 `struct S{…}; decltype(s) x;`
    /// 把 `x` **静默声明成 int** —— 尺寸、对齐、成员访问全错, 而编译一声不响。
    /// 与 [`ArrayBound::Deferred`] 修掉的「静默排小」同族, 因此修法是同一族形状:
    /// 留住操作数, 由 `Sema::convert_type` 按 [expr.decltype]/3-6 折成真实类型。
    /// 折不出 = 硬诊断, 绝不退回某个能编过的内建类型。
    DecltypeOf(Rc<DeferredDecltype>),
    /// 成员指针**类型** `C::*P` ([dcl.mptr]/3)。
    ///
    /// 为什么必须是**独立**的类型节点, 而不是 `Pointer(pointee)` 的近似:
    /// GCC `gcc/iterator-utils.h:174` 的
    /// `template<typename T, T *(T::*Next) () const> class list_iterator`
    /// 把成员指针当**非类型模板形参的类型**, 实参 `&insn_info::next_any_insn`
    /// 要按成员身份参与实例化键; 近似成普通指针会让两个不同的成员塌成同一个
    /// 实例, 并让 `M<>E` 链接名与 Itanium 完全对不上。
    /// 大小也是**实测**分岔的 (g++ x86-64): 数据成员指针 8, 成员函数指针 16
    /// (虚/非虚都是 16 —— 泛型表示 = delta + (地址 | vcall offset)),
    /// 与普通指针的 8 不可互换。
    ///
    /// * `class` —— nested-name-specifier 那一侧的**所指类** ([dcl.mptr]/1)。
    /// * `pointee` —— 数据成员写它的类型; 成员函数写 `Function { ret, params }`
    ///   (与 [`Self::Pointer`] 包住函数类型的口径同源)。
    /// * `fn_cv` —— 参数表**左侧**的 cv-qualifier-seq ([class.mfct]/1,
    ///   `int (C::*)() const` 的 `const`)。它限定的是隐式对象参数, 不是所指类型,
    ///   因此不能塞进 `Function` 里; 数据成员恒为 `CvBits::default()`。
    MemberPointer {
        class: Box<MangleType>,
        pointee: Box<MangleType>,
        fn_cv: CvBits,
    },
    /// 成员指针**常量** `&C::m` —— [temp.arg.nontype]/1 里「指向成员的地址常量」
    /// 那一类非类型实参。
    ///
    /// 身份 = (所指类, 成员名, 成员签名, 函数 cv)。`pointee` 允许 `None`:
    /// 书写 `&B::nxt` 时解析期**还没有**签名信息 (要查 `B` 的成员表), 由
    /// `TemplateRegistry::resolve_member_ptr` 在实例化时补全。补不齐就编码成
    /// 可见的毒标记 (与 [`Self::Auto`] 同一约定) —— 绝不静默编出一个「半个名字」
    /// 的符号, 那是本项目的红线。
    MemberPtrConst {
        class: Box<MangleType>,
        member: String,
        pointee: Option<Box<MangleType>>,
        fn_cv: CvBits,
    },
    /// 模板实例化: `T<U1, U2, ...>` 解析为 `Template { name: "T", args: [...] }`.
    /// Itanium 编码: `N<name_len><name>I<arg1><arg2>...E` (与 St6vectorIiSaIiEE 形式一致).
    Template {
        name: String,
        args: Vec<MangleType>,
    },
    /// 限定类型 id (`[typename] A<B>::[template] C<D>::…::m`) —— **一条链**, 不是三元组。
    ///
    /// D212: 这个节点原先是扁平的三槽模型 (`name` + `member` + `member_args`), 于是
    /// 「两个 template-id 段」的写法根本无处安放: GCC `gcc/poly-int.h:461-463` 的
    /// `(typename poly_coeff_traits<C>::template init_cast<Cs>::type (cs))...` 与
    /// `gcc/wide-int.h` 的 `wi::int_traits<…>::precision_type` 一系都是 **≥3 段**的
    /// 限定类型 id, 而 [basic.types]/[time.spec.nontype] 的 qualified-type-id 语法本身
    /// 是**递归**的 (`nested-name-specifier type-name`), 没有深度上界。
    ///
    /// 现在的模型与文法同形: `name`/`args` 是**头段** (它同时是实例化键 —— 注册表按
    /// `(模板名, 实参表)` 缓存实例, 见 `TemplateRegistry::key_for`, 所以头段必须单列),
    /// `tail` 是其后的**全部**限定链接, 由外到内, 每个链接自己可以带实参表
    /// (`init_cast<Cs>` 带, `type` 不带)。`tail.len() >= 1` 是构造不变量: 只有一段
    /// 的写法不是成员访问, 那是 `Template` / `Class`。
    ///
    /// 成员必须是实例类里的 typedef / 成员别名模板 / 嵌套类 / 成员类模板;
    /// 解析一律走 `TemplateRegistry::resolve_type_chain` 这**一座**真源
    /// (逐链接下钻已实例化的类体), 不存在第二份展开算法。
    TplMember {
        name: String,
        args: Vec<MangleType>,
        tail: Vec<TplSegment>,
    },
    /// 非类型模板实参 (`conditional<false, T, F>` 的 `false`,
    /// `arr<int, 16>` 的 `16`). 编译期常量，不作为 C 类型出现;
    /// 参与实例 key / 偏特化匹配。Itanium 编码 `Li<val>E`.
    NonType(i64),
    /// 可变参数模板的参数包展开 (C++11 variadic templates).
    /// 表示一组类型的 pack，用于 `std::tuple<int, double, char>` 等.
    /// Itanium 编码时作为多个连续参数处理.
    VariadicPack(Vec<MangleType>),
    /// 模板模板参数 - 指向被传递的模板定义
    /// 用于 `template<typename T, template<typename> class Container> Adapter<T, Container>`
    /// 中的 `Container` 形参，实际传入时绑定到 `std::vector` 等模板符号
    TemplateParam(SymbolId),
    /// [temp.dep.constexpr]: 模板**实参位置**的依赖常量表达式。
    ///
    /// `enable_if<!is_pointer<T>::value, int>` 的首实参含模板形参, 解析期求不出值;
    /// 旧实现直接报 Err, 整条声明被顶层容错降级成 Opaque。现在把子式按结构保留
    /// (`op` + 递归 `operands`, 叶子是 `NonType` / `Class(形参名)` / `TplMember`),
    /// 单态化把形参代入为具体实参后由 `TemplateRegistry::fold_args` 折成 `NonType`。
    /// 只能是**类型**的表达式 (如取地址、函数调用) 不进这里 —— 那不是合法的
    /// 非类型实参, 保留解析期硬错。
    NtExpr(NtOp, Vec<MangleType>),
}

/// D212: 限定类型 id 链上的**一个链接** —— `[template] name [<args>]`。
///
/// `args` 为空表示这一链接不是 template-id, 只是一个普通成员名 ([temp.names]/1);
/// 非空时它是成员别名模板 / 成员类模板 (`init_cast<Cs>`)。链的语义 (取哪一层作用域、
/// 何时要求实参表) 由 `TemplateRegistry::resolve_type_chain` 逐链接解释, 本结构只负责
/// **把书写形式无损地留住** —— 深度没有上界, 这正是 D212 要闭合的那一位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TplSegment {
    pub name: String,
    pub args: Vec<MangleType>,
}

impl TplSegment {
    /// 普通成员链接 (`::type` / `::inner`)
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            args: Vec::new(),
        }
    }

    /// template-id 链接 (`::init_cast<Cs>`)
    pub fn with_args(name: impl Into<String>, args: Vec<MangleType>) -> Self {
        Self {
            name: name.into(),
            args,
        }
    }
}

/// [`MangleType::NtExpr`] 的运算符。枚举而不是文本: 两个实例是否同一表达式
/// 取决于**运算语义** (`a<b` 与 `a< b` 是同一个), 文本比较会把它们当成两个。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NtOp {
    /// `!x`
    LNot,
    /// `~x`
    Not,
    /// `-x` (一元负)
    Neg,
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a * b`
    Mul,
    /// `a / b`
    Div,
    /// `a % b`
    Mod,
    /// `a << b`
    Shl,
    /// `a >> b`
    Shr,
    /// `a < b`
    Lt,
    /// `a <= b`
    Le,
    /// `a > b`
    Gt,
    /// `a >= b`
    Ge,
    /// `a == b`
    Eq,
    /// `a != b`
    Ne,
    /// `a && b`
    Land,
    /// `a || b`
    Lor,
    /// `a & b`
    BitAnd,
    /// `a | b`
    BitOr,
    /// `a ^ b`
    BitXor,
    /// `cond ? a : b` (三个操作数)
    Cond,
    /// `sizeof(T)` (操作数是类型)
    Sizeof,
    /// `sizeof...(Pack)` ([sizeof.pack]): **包里的元素个数**, 与 `sizeof(T)`
    /// (类型的字节数) 语义完全不同, 因此必须是**不同的运算符** —— 复用
    /// [`Self::Sizeof`] 会把「两个 int 的包」折成「类型 Cs 的大小」, 那是一个
    /// 静态可求值却**错**的值 (GCC `gcc/poly-int.h:449` 的
    /// `poly_int_fullness<sizeof... (Cs) >= N>::type` 正是靠这个数选构造器)。
    /// 操作数是**包名** (叶子), 单态化把形参代入为
    /// [`MangleType::VariadicPack`] 后才能求值, 见 `cpp_const_eval::eval_nt_expr`。
    SizeofPack,
    /// `__is_standard_layout(T)`: 操作数是类型, 求值需要注册表里的类布局事实。
    IsStandardLayout,
}

/// 模板模板参数符号 ID - 引用一个模板名称
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolId(pub String);

impl NtOp {
    /// 运算符的稳定短名 (参与实例 key / C 标识符片段 / 符号唯一性编码)
    pub fn key(self) -> &'static str {
        match self {
            NtOp::LNot => "lnot",
            NtOp::Not => "not",
            NtOp::Neg => "neg",
            NtOp::Add => "add",
            NtOp::Sub => "sub",
            NtOp::Mul => "mul",
            NtOp::Div => "div",
            NtOp::Mod => "mod",
            NtOp::Shl => "shl",
            NtOp::Shr => "shr",
            NtOp::Lt => "lt",
            NtOp::Le => "le",
            NtOp::Gt => "gt",
            NtOp::Ge => "ge",
            NtOp::Eq => "eq",
            NtOp::Ne => "ne",
            NtOp::Land => "land",
            NtOp::Lor => "lor",
            NtOp::BitAnd => "band",
            NtOp::BitOr => "bor",
            NtOp::BitXor => "bxor",
            NtOp::Cond => "cond",
            NtOp::Sizeof => "sizeoff",
            NtOp::SizeofPack => "sizeofpack",
            NtOp::IsStandardLayout => "is_standard_layout",
        }
    }

    /// 该运算符期望的操作数个数 (`Cond` 三个, `Sizeof` 一个, 二元两个, 一元一个)
    pub fn arity(self) -> usize {
        match self {
            NtOp::Cond => 3,
            NtOp::LNot
            | NtOp::Not
            | NtOp::Neg
            | NtOp::Sizeof
            | NtOp::SizeofPack
            | NtOp::IsStandardLayout => 1,
            _ => 2,
        }
    }
}

impl MangleType {
    /// D65/D66 [lex.string]/1 + [dcl.init.string]/1: 这一枚类型作为**数组元素**时
    /// 对应的字符串执行编码; 非字符类型返回 `None`。
    ///
    /// 字面量前缀与元素类型**必须同源**。旧形状是「元素宽 1 就接, 其余不接但也不报」,
    /// 于是 `char16_t s[] = u"ab"` 静默编成 3 个字节、`wchar_t s[] = u8"ab"` 一类错配
    /// 一律通过 (g++ 两侧都是硬错)。判据只认类型身份, 不拿宽度当代理 ——
    /// `int` 与 `char32_t` 同宽却是不同种字符。
    pub fn str_encoding(&self) -> Option<crate::cpp::const_text::StrEncoding> {
        use crate::cpp::const_text::StrEncoding as E;
        match self {
            Self::Char | Self::Schar | Self::Uchar => Some(E::Narrow),
            Self::Wchar => Some(E::Wide),
            Self::Char16 => Some(E::Char16),
            Self::Char32 => Some(E::Char32),
            _ => None,
        }
    }

    /// 套一层**顶层 cv** ([`Self::Qualified`])。D317 的唯一构造入口。
    ///
    /// 三条归一规则:
    /// * 无限定 ⇒ 原样返回 (既有类型逐字不变, 键/实例名一个字节都不动);
    /// * 引用 ⇒ 原样返回: 引用自身没有 cv ([dcl.ref]/1), `const T&` 的 const 已经
    ///   在引用节点的 `to_cv` 上, 再套一层会把「所指 cv」与「对象 cv」混成两层;
    /// * 已是 `Qualified` ⇒ 合并 cv 只留一层 ([basic.type.qualifier]/1 的幂等 +
    ///   `const volatile` 叠加)。
    #[allow(clippy::boxed_local)]
    pub fn qualified(cv: CvBits, to: Box<MangleType>) -> Self {
        if cv.is_none() {
            return *to;
        }
        match *to {
            r @ (Self::Reference { .. } | Self::RvalueReference { .. }) => r,
            Self::Qualified { cv: inner, to } => Self::qualified(cv.union_with(inner), to),
            other => Self::Qualified {
                cv,
                to: Box::new(other),
            },
        }
    }

    /// 剥掉顶层 cv: `(去掉 Qualified 的形状, 那一层的 cv)`。非限定类型返回自身与
    /// [`CvBits::NONE`]。消费方 = 「按对象自身 cv 决定行为、但类型身份按剥后算」的
    /// 那些位置 (函数形参的实例化键、`decltype` 折出的对象类型)。
    pub fn peel_top_cv(&self) -> (&MangleType, CvBits) {
        match self {
            Self::Qualified { cv, to } => (to, *cv),
            other => (other, CvBits::NONE),
        }
    }

    /// 「指向一枚操作数」的那一层 ([expr.unary.op]/1 + [dcl.ptr]): 操作数**自身**的
    /// 顶层 cv 跟着走, 而指针把所指 cv 记在 `to_cv` 那一格 —— `const int` 的地址是
    /// `const int*`。D317 之后操作数类型可能带 [`Self::Qualified`], 直接用
    /// [`Self::ptr`] 会把这一位留在错误的层上 (身份就变成「指向 `const int` 这个
    /// 类型对象的指针」, 于是 `is_same<const int*, decltype(&c)>` 判假)。
    pub fn ptr_to_operand(to: MangleType) -> Self {
        // [expr.type]/1: 一枚**引用表达式**在参与任何运算之前先调成所指类型 ——
        // 引用不是对象, 所以 `&o`（`o : const P&`）是 `const P *`, 不是 `P & *`。
        // 类型记账里留着引用层时, 模板实参推导会把它当成一枚独立实参类型
        // (`Pointer(Reference(const LM))`), 于是 `make_unique<T> (&lm)` 报
        // `invalid conversion from 'LM & *' to 'LM *'`（GCC
        // `diagnostic-format-sarif.cc:3851` 的 `&line_maps`）。
        let to = to.operand_type_of_ref();
        let (base, cv) = to.peel_top_cv();
        Self::ptr_cv(cv, Box::new(base.clone()))
    }

    /// 「引用一枚操作数类型」的那一层, 与 [`Self::ptr_to_operand`] 同一条理由
    /// ([dcl.ref]/1 引用自身没有 cv, 那一格只在 `to_cv` 上)。
    pub fn lref_to_operand(to: MangleType) -> Self {
        // [dcl.ref]/6 的折叠: `T& &` 就是 `T&`。不剥的话 `&r`（`r : T&`）
        // 会在记账里叠出 `T& &`, 引用层数直接进了实例化键。
        let to = to.operand_type_of_ref();
        let (base, cv) = to.peel_top_cv();
        Self::lref_cv(cv, Box::new(base.clone()))
    }

    /// [expr.type]/1: 引用表达式的类型是**所指类型**。剥掉最外层引用, 并把它的
    /// `to_cv` 转成对象的顶层 cv（`const P &` → `const P`）。
    ///
    /// 返回 owned: 两类引用节点都把所指类型持有在 `Box` 里, 而 cv 合并后的形状
    /// 无法借出（`qualified` 可能新造一层 [`Self::Qualified`]）。非引用原样克隆。
    pub fn operand_type_of_ref(&self) -> MangleType {
        match self {
            Self::Reference { to_cv, to } | Self::RvalueReference { to_cv, to } => {
                Self::qualified(*to_cv, to.clone())
            },
            other => other.clone(),
        }
    }

    /// [dcl.fct]/5: 形参表里**对象自身的顶层 cv 不参与函数类型身份** ——
    /// `void f(const int)` 与 `void f(int)` 是同一个函数, 链接名也相同。
    /// 实例化键 (`type_key`)、Itanium 编码、重载签名三处共用这一枚剥法。
    pub fn strip_fn_param_top_cv(&self) -> &MangleType {
        match self {
            Self::Qualified { to, .. } => to,
            other => other,
        }
    }

    /// 指向**无限定**类型的指针: `T *`。保留旧构造形状, 使既有的
    /// 「手头有个 `Box<MangleType>` 就包一层」的写法不必各自决定 cv。
    pub fn ptr(to: Box<MangleType>) -> Self {
        Self::Pointer {
            to_cv: CvBits::NONE,
            to,
        }
    }

    /// 指向 **cv 限定**类型的指针: `const T *` / `volatile T *`。只有声明符解析
    /// 这一处会用到它 (D87), 其余构造点一律走 [`Self::ptr`]。
    pub fn ptr_cv(to_cv: CvBits, to: Box<MangleType>) -> Self {
        Self::Pointer { to_cv, to }
    }

    /// 引用到**无限定**类型: `T &`。
    pub fn lref(to: Box<MangleType>) -> Self {
        Self::lref_cv(CvBits::NONE, to)
    }

    /// 引用到 **cv 限定**类型: `const T &` / `volatile T &`。
    ///
    /// D311: 走 [`Self::collapsed_ref`] —— 套上去的那一层可能落在**已经是引用**的
    /// 类型上 (typedef `X = int&` 的 `X&`、模板实参 `A<int&>` 的 `T&`、声明符
    /// `int& &&`), [dcl.ref]/9 要求当场坍缩, 不许留下两层引用。
    pub fn lref_cv(to_cv: CvBits, to: Box<MangleType>) -> Self {
        Self::collapsed_ref(to_cv, to, false)
    }

    /// 右值引用到**无限定**类型: `T &&`。
    pub fn rref(to: Box<MangleType>) -> Self {
        Self::rref_cv(CvBits::NONE, to)
    }

    /// 右值引用到 **cv 限定**类型: `const T &&`。`to_cv` 与 [`Self::lref_cv`] 同义
    /// (限定的是**被引用的对象**, 不是引用自身)。
    pub fn rref_cv(to_cv: CvBits, to: Box<MangleType>) -> Self {
        Self::collapsed_ref(to_cv, to, true)
    }

    /// [dcl.ref]/9 引用坍缩的**唯一**入口: 把一层新写的引用 (`is_rvalue` = 源码里
    /// 是 `&&` 而非 `&`) 套到 `to` 上。
    ///
    /// 四格真值表 (T 是任意非引用类型):
    /// * `T& &`   → `T&`
    /// * `T& &&`  → `T&`
    /// * `T&& &`  → `T&`
    /// * `T&& &&` → `T&&`   ← 只有这一格保住右值
    ///
    /// 即「`&` 恒坍成左值引用; `&&` 只在被套层本身也是右值引用时才是右值引用」。
    /// 坍缩后保留**已有那一层**的 `to_cv`: `const int& &&` 折回 `const int&` 而不是
    /// `int&` (那一位的 const 限定的是被引用的 `int`, 与 D87 的口径一致)。
    ///
    /// 为什么放在构造入口而不是各调用点自己判: 会产生嵌套引用的三条路
    /// (声明符层级 [`crate::cpp::parser::InitDeclarator::full_ty`]、类型 id
    /// [`crate::cpp::parser`] 的 `&`/`&&` 尾巴、模板代入 `substitute_type` 家族)
    /// 都只在此处构造引用节点, 各写一份必漂移 —— 与 D87「所指 cv 只有一个落点」
    /// 同一条理由。
    fn collapsed_ref(to_cv: CvBits, to: Box<MangleType>, is_rvalue: bool) -> Self {
        let collapsed = match &*to {
            Self::Reference { to_cv: c, to: i } => {
                // `T& &` 与 `T& &&` 都得 `T&`
                Some(Self::Reference {
                    to_cv: *c,
                    to: i.clone(),
                })
            },
            Self::RvalueReference { to_cv: c, to: i } => Some(if is_rvalue {
                // `T&& &&` → `T&&`
                Self::RvalueReference {
                    to_cv: *c,
                    to: i.clone(),
                }
            } else {
                // `T&& &` → `T&`
                Self::Reference {
                    to_cv: *c,
                    to: i.clone(),
                }
            }),
            _ => None,
        };
        collapsed.unwrap_or(if is_rvalue {
            Self::RvalueReference { to_cv, to }
        } else {
            Self::Reference { to_cv, to }
        })
    }

    /// D212: 构造限定类型 id 链。**唯一**的 `TplMember` 构造入口 —— 由它保证
    /// `tail` 非空这条构造不变量 (只有一段的名字不是成员访问, 那是 `Template`/`Class`)。
    pub fn tpl_chain(
        name: impl Into<String>,
        args: Vec<MangleType>,
        tail: Vec<TplSegment>,
    ) -> Self {
        debug_assert!(!tail.is_empty(), "TplMember 的链尾至少有一个链接");
        Self::TplMember {
            name: name.into(),
            args,
            tail,
        }
    }

    /// D212: 两段形态 `name<args>::link` 的简写 (既有构造点的主流形状)。
    pub fn tpl_member(name: impl Into<String>, args: Vec<MangleType>, link: TplSegment) -> Self {
        Self::tpl_chain(name, args, vec![link])
    }

    /// D212: 把已有链的最后一段之后再接一段 (解析器逐链接延长链时用)。
    pub fn tpl_push(self, link: TplSegment) -> Self {
        match self {
            Self::TplMember {
                name,
                args,
                mut tail,
            } => {
                tail.push(link);
                Self::TplMember { name, args, tail }
            },
            other => other,
        }
    }

    /// D212: 以 `Option` 形态一次取出整条链 (头名 / 头实参表 / 全部后续链接)。
    /// 所有需要「看链上任何一段」的消费者都从这里取, 避免各写一份解构。
    pub fn as_tpl_chain(&self) -> Option<(&String, &Vec<MangleType>, &[TplSegment])> {
        match self {
            Self::TplMember { name, args, tail } => Some((name, args, tail.as_slice())),
            _ => None,
        }
    }

    /// D212: 链尾链接 (最内层的那个名字), 即旧模型的 `member`。空链 (不该存在, 由
    /// [`Self::tpl_chain`] 的断言挡住) 返回 `None`。
    pub fn tpl_link(&self) -> Option<&TplSegment> {
        self.as_tpl_chain().and_then(|(_, _, tail)| tail.last())
    }

    /// D212: 链上**所有**实参表 (头段 + 每个链接) 的按书写序拼接。
    /// 依赖性判定 / 名字 key / 折叠都必须按这个口径走, 否则「第 3 段以后」的实参
    /// 会像 D212 之前那样在类型层隐身 —— 那是静默错值的形状。
    pub fn tpl_all_args(&self) -> Option<Vec<&MangleType>> {
        let (_, args, tail) = self.as_tpl_chain()?;
        let mut out: Vec<&MangleType> = args.iter().collect();
        for s in tail {
            out.extend(s.args.iter());
        }
        Some(out)
    }

    /// 写出 Itanium 类型编码 (不含 <len> 前缀)
    pub fn encode(&self, out: &mut String) {
        match self {
            Self::Void => out.push('v'),
            Self::Bool => out.push('b'),
            Self::Char => out.push('c'),
            Self::Schar => out.push('a'),
            Self::Uchar => out.push('h'),
            Self::Short => out.push('s'),
            Self::Ushort => out.push('t'),
            Self::Int => out.push('i'),
            Self::Uint => out.push('j'),
            Self::Long => out.push('l'),
            Self::Ulong => out.push('m'),
            Self::LongLong => out.push('x'),
            Self::UlongLong => out.push('y'),
            // Itanium ABI: `__int128` 是 `n`, `unsigned __int128` 是 `o`
            // (g++ 15.3 实测; 旧实现写的 o/v 把 unsigned 编成了 void 的码)。
            Self::Int128 => out.push('n'),
            Self::UInt128 => out.push('o'),
            Self::Wchar => out.push('w'),
            Self::Char16 => out.push_str("Ds"),
            Self::Char32 => out.push_str("Di"),
            // Itanium: `std::nullptr_t` = `Dn` (g++ 15.3 实测 `f(std::nullptr_t)` →
            // `_Z1fDn`)。D487: 独立编码, 不能借 `v` (void) 或 `i` (int)。
            Self::NullPtr => out.push_str("Dn"),
            Self::Float => out.push('f'),
            Self::Double => out.push('d'),
            Self::LongDouble => out.push('e'),
            // Itanium 扩展: `_Complex T` = `C` + 内型 (`_Complex float` → `Cf`)
            Self::Complex(t) => {
                out.push('C');
                t.encode(out);
            },
            // D317: 顶层 cv 在 Itanium 里是 `K` (const) / `V` (volatile) /
            // `r` (restrict) 前缀, 且**只出现在类型身份需要它的位置** (模板实参、
            // 指针所指、成员指针所指); 形参表的顶层 cv 由调用方先按
            // [`Self::strip_fn_param_top_cv`] 剥掉。
            Self::Qualified { cv, to } => {
                out.push_str(cv.sig_suffix());
                to.encode(out);
            },
            Self::Pointer { to_cv, to } => {
                out.push('P');
                // Itanium 把所指类型的 cv 紧接在 `P` 之后: `const S *` = `PKS_`。
                // 这一位过去在编码里根本不存在, 于是「只差所指 const」的两个重载
                // 修饰出同一个名字 (D87 症状二)。
                out.push_str(to_cv.sig_suffix());
                to.encode(out);
            },
            Self::Reference { to_cv, to } => {
                out.push('R');
                out.push_str(to_cv.sig_suffix());
                to.encode(out);
            },
            // D311: Itanium 的右值引用码是 `O` (`R` 专属于左值引用)。把 `T&&` 编成
            // `R` 就是本次缺陷的**症状**: `f(int&)` 与 `f(int&&)` 得到同一枚链接名,
            // 两个不同函数发成一枚符号, 轻则 `multiple definition`, 重则调用点静默
            // 绑到另一枚实现上。见 [`Self::RvalueReference`] 的文档。
            Self::RvalueReference { to_cv, to } => {
                out.push('O');
                out.push_str(to_cv.sig_suffix());
                to.encode(out);
            },
            // Itanium: A<n>_<element>
            Self::Array(t, n) => {
                out.push('A');
                out.push_str(&n.to_string());
                out.push('_');
                t.encode(out);
            },
            // 依赖边界数组只在未实例化的模板定义体里残留; 实例化后已折回定长
            // `Array`。若真的走到链接名编码, 按不完整数组 (`A0_`) 编码占位。
            Self::ArrayDyn(t, _) => {
                out.push('A');
                out.push_str("0_");
                t.encode(out);
            },
            // Itanium: 函数类型 = `F <d-type> E <p-type>* E`，所以指针指向
            // 函数 (`Pointer(Function)`) 自然编出 `PF...E...E`，与 GCC 对
            // `R(*)(Args)` 的编码一致。
            Self::Function { ret, params } => {
                out.push('F');
                ret.encode(out);
                out.push('E');
                for p in params {
                    // [dcl.fct]/5: 形参对象的顶层 cv 不是函数类型身份的一部分。
                    p.strip_fn_param_top_cv().encode(out);
                }
                out.push('E');
            },
            // [dcl.mptr] 成员指针类型。实测 g++ (x86-64, -std=c++14):
            //   `int A::*`               -> `M1AiE`
            //   `int (A::*)()`           -> `M1AFivE`
            //   `int (A::*)() const`     -> `M1AKFivE`   <- cv 码在 `F` **之前**
            //   `int (A::*)() volatile`  -> `M1AVFivE`
            // 即 `M` <object type> [<cv>] `F` <d-type> E <p-type>* E `E`。
            Self::MemberPointer {
                class,
                pointee,
                fn_cv,
            } => {
                out.push('M');
                class.encode(out);
                match &**pointee {
                    Self::Function { ret, params } => {
                        out.push_str(fn_cv.sig_suffix());
                        out.push('F');
                        ret.encode(out);
                        out.push('E');
                        for p in params {
                            p.strip_fn_param_top_cv().encode(out);
                        }
                        out.push('E');
                    },
                    other => other.encode(out),
                }
                out.push('E');
            },
            // 成员指针**实参** `&C::m`。实测 g++:
            //   `&B::d` (数据)   -> `XadL_ZNS1_1dEE`
            //   `&B::nxt` (const 成员函数) -> `XadL_ZNKS1_3nxtEvE`
            // 即 `Xad` `L` `_Z` `N` [<cv>] <class> <member> [<params>] `E` `E` `E`。
            // 本项目一贯不做 `S_` 压缩 (见 [`Self::Class`] 臂), 类名逐字拼出 ——
            // 要的是**符号唯一性**, 不是与 g++ 逐字节相同。
            Self::MemberPtrConst {
                class,
                member,
                pointee,
                fn_cv,
            } => {
                out.push_str("XadL_ZN");
                out.push_str(fn_cv.sig_suffix());
                class.encode(out);
                out.push_str(&format!("{}{}", member.len(), member));
                match pointee.as_deref() {
                    Some(Self::Function { params, .. }) => {
                        for p in params {
                            p.encode(out);
                        }
                    },
                    // 数据成员: 路径里只有名字, 没有实参表。
                    Some(_) => {},
                    // 签名没解析出来 —— 编码到这里说明某条实例化路径绕过了
                    // `resolve_member_ptr`。留可见毒标记, 让链接期失败而非
                    // 静默产出「少一段」的错符号 (与 Auto 臂同一约定)。
                    None => out.push_str("__member_ptr_unresolved__"),
                }
                out.push_str("EEE");
            },
            Self::Class(n) => {
                out.push_str(&format!("{}N{}E", n.len(), n));
            },
            Self::Ellipsis => out.push('z'),
            // G11: TemplateParam - encode as class-like reference
            Self::TemplateParam(sym) => {
                out.push_str(&format!("{}N{}E", sym.0.len(), sym.0));
            },
            // Auto / DecltypeAuto 由 lower 阶段解析, 不进入 mangle.
            // 显式抛错: 若某条路径未完成 auto 推导, 编译时报错而非输出错符号.
            Self::Auto => out.push_str("__auto_unresolved__"),
            Self::DecltypeAuto => out.push_str("__decltype_auto_unresolved__"),
            // D310: 走到这里说明某条路径绕过了 `Sema::convert_type`。带**操作数原文**
            // 的毒名让两个不同的 decltype 不会塌成同一个链接符号, 且错在链接期可见,
            // 而不是悄悄产出一个能编过的对象。
            Self::DecltypeOf(d) => {
                out.push_str("__decltype_of_");
                for c in d.text.chars() {
                    out.push(if c.is_ascii_alphanumeric() { c } else { '_' });
                }
                out.push_str("_unresolved__");
            },
            // 模板实例化: N<name_len><name>I<arg1>...<argN>E
            // 与 St6vectorIiSaIiEE 一致
            Self::Template { name, args } => {
                out.push_str(&format!("N{}{}I", name.len(), name));
                for a in args {
                    a.encode(out);
                }
                out.push('E');
            },
            Self::TplMember { name, args, tail } => {
                // 头段: `<len><name>` 前缀 `N`, 带实参时是 template-id (`I..E`)。
                out.push_str(&format!("N{}{}", name.len(), name));
                if !args.is_empty() {
                    out.push('I');
                    for a in args {
                        a.encode(out);
                    }
                    out.push('E');
                }
                // D212: 其余链接**逐段**同形编码 —— 旧的三槽模型只能编码
                // 「头 + 末段」, 中间段 (`traits<int>::init_cast<long>::type` 的
                // `init_cast<long>`) 在名字里根本不存在, 于是两个不同深度的链可以
                // 修饰出同一个符号。文法仍是 [mangle.type] 的
                // `<nested-name> ::= N <each: <unqualified-name> [<template-args>]> > E`。
                // 实参表紧贴**它自己的名字**之后书写, 与头段同一口径。
                for s in tail {
                    out.push_str(&format!("{}{}", s.name.len(), s.name));
                    if !s.args.is_empty() {
                        out.push('I');
                        for a in &s.args {
                            a.encode(out);
                        }
                        out.push('E');
                    }
                }
            },
            // 非类型实参编码成整数字面量 (Li1E / LiN3E),
            // 与 GCC `int_const` 形式的 Itanium 编码一致.
            Self::NonType(v) => {
                if *v < 0 {
                    out.push_str(&format!("LiN{}E", -*v));
                } else {
                    out.push_str(&format!("Li{}E", v));
                }
            },
            // 参数包展开 - 依次编码包内的每个类型
            Self::VariadicPack(packed) => {
                for ty in packed {
                    ty.encode(out);
                }
            },
            // [temp.dep.constexpr]: 依赖非类型子式。真正的 Itanium 编码把折叠后的
            // 常量写成 `Li<值>E`; 未折叠时只能按结构编码, 目的是**符号唯一性**
            // (同一表达式两个实例必须拿到同一个名字, 不同表达式必须不同)。
            Self::NtExpr(op, operands) => {
                out.push_str(&format!("2{}", op.key()));
                for a in operands {
                    a.encode(out);
                }
            },
        }
    }

    /// 推断类型是否"待解析" (auto / decltype(auto) 在 lower 阶段解析)
    pub fn is_unresolved(&self) -> bool {
        match self {
            Self::Auto | Self::DecltypeAuto => true,
            // TemplateParam already bound to concrete template
            Self::TemplateParam(_) => false,
            // 参数包中的子类型也需要检查
            Self::VariadicPack(packed) => packed.iter().any(|t| t.is_unresolved()),
            _ => false,
        }
    }

    /// **单一标量真源**: 这条类型能不能被「一条 mov 整体存取」。
    ///
    /// 本站之前它在 [`crate::cpp::coroutine_lower::is_scalar_ty`] 里是私有的,
    /// 于是任何第二个消费者都只剩两种坏选择: 再抄一份 `matches!` 列表 (两份表必然
    /// 漂移, 而漂移在这里给出的是**不同的判定**而不是不同的报错), 或者放弃判定。
    /// D329 需要同一个问题的那个答案 —— 「类内 brace 初值 `[]` / `[e]` 能不能折成
    /// 标量初值」—— 因此把它提到类型自己身上, `coroutine_lower` 改为调用本函数,
    /// 两侧共用一张表 (本仓对「哪个名字是不是类型」「这段 `<>` 是不是实参表」都是
    /// 同一条纪律, 见 [`crate::cpp::template::type_mentions_name`] 与 parser 的
    /// `skip_template_args_at` 的先例)。
    ///
    /// 覆盖面**故意**保持原样 (窄), 不借提升之机放宽:
    ///   * 引用 (`Reference`/`RvalueReference`) 不在表上 —— 协程帧里它是「指向别处」
    ///     而不是「存着的值」, 绑定语义不是一条 mov 能表达的;
    ///   * `LongDouble` / `Int128` / `Wchar` / 枚举 / `MemberPointer` 不在表上 ——
    ///     16 字节或需要换算, 一条 mov 装不下。
    /// 对 D329 而言「表比语言的标量窄」是**安全方向**: 折不了的那一形继续响亮地
    /// 失败 ([class.mem] 的 NSDMI 与 [dcl.init.list] 的列表初始化都还在), 而不是
    /// 被冒充成标量得到一个错的值。反过来若放宽成语言标量, 动的是协程帧的排版,
    /// 那需要另一场实测 (g++ 对拍的偏移表), 不属于本站。
    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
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
                | MangleType::Float
                | MangleType::Double
                | MangleType::Pointer { .. }
        )
    }
}

/// 限定名片段 (按从外到内顺序)
#[derive(Debug, Clone)]
pub struct NestedName {
    pub parts: Vec<String>,
}

impl NestedName {
    pub fn from_dotted(parts: Vec<String>) -> Self {
        Self { parts }
    }

    /// 编码成 _ZN<part1_len><part1>...<partN_len><partN>E
    pub fn encode(&self, out: &mut String) {
        out.push_str("_ZN");
        for p in &self.parts {
            out.push_str(&format!("{}{}", p.len(), p));
        }
        out.push('E');
    }

    /// 编码成 _ZN<part1_len><part1>...<partN_len><partN> (不带尾 E)
    /// 用于 ctor/dtor 场景, 因为它们自带 C1/D1 后缀
    pub fn encode_no_trailing_e(&self, out: &mut String) {
        out.push_str("_ZN");
        for p in &self.parts {
            out.push_str(&format!("{}{}", p.len(), p));
        }
    }
}

/// 成员函数修饰 (完整名, 含参数与返回)
/// 格式: _ZN<name>E<bare-function-type>
/// bare-function-type = 形参类型列表 (空参时为 v)
pub fn mangle_member_function(
    name: &NestedName,
    params: &[MangleType],
    _ret: &MangleType,
) -> String {
    let mut out = String::new();
    name.encode(&mut out);
    if params.is_empty() {
        out.push('v');
    } else {
        for p in params {
            p.encode(&mut out);
        }
    }
    out
}

/// 构造函数修饰
/// ctor_kind: 1=base ctor, 2=base ctor with args, 3=allocating
/// 格式: _ZN<name>C1E<bare-function-type>
/// 注: C1 是 <unqualified-name> 的一部分, 后面要跟 E 闭合 nested-name
pub fn mangle_ctor(name: &NestedName, params: &[MangleType], ctor_kind: u8) -> String {
    let mut out = String::new();
    name.encode_no_trailing_e(&mut out);
    out.push('C');
    out.push((b'0' + ctor_kind) as char);
    out.push('E'); // 闭合 nested-name
    if params.is_empty() {
        out.push('v');
    } else {
        for p in params {
            p.encode(&mut out);
        }
    }
    out
}

/// 析构函数修饰
/// dtor_kind: 1=base dtor, 2=deleting dtor
/// 格式: _ZN<name>D1E<bare-function-type>
pub fn mangle_dtor(name: &NestedName, dtor_kind: u8) -> String {
    let mut out = String::new();
    name.encode_no_trailing_e(&mut out);
    out.push('D');
    out.push((b'0' + dtor_kind) as char);
    out.push('E'); // 闭合 nested-name
    out.push('v');
    out
}

/// 全局函数 (无类作用域) 修饰: `_Z <length-name> <bare-function-type>`
///
/// 注释修正 (D5 的一部分): 旧注释写「全局函数尾 E」是**错的** —— 尾 `E` 只属于
/// `<nested-name>` (`_ZN...E<type>`)，非限定名的 `<unqualified-name>` 没有 `E`。
/// 真值: `int foo(int,int)` → `_Z3fooii`（见 `mangle_tests`），`int foo()` → `_Z3foov`。
pub fn mangle_global_function(name: &str, params: &[MangleType]) -> String {
    let mut out = String::new();
    out.push_str("_Z");
    out.push_str(&format!("{}{}", name.len(), name));
    if params.is_empty() {
        out.push('v');
    } else {
        for p in params {
            p.encode(&mut out);
        }
    }
    out
}

/// 全局变量 (命名空间作用域, 无类作用域) 修饰: _Z<name>
///
/// Itanium ABI 里变量不参与重载, 因此 <unqualified-name> 之后不跟类型编码
/// (只有静态数据成员才追加 <d-name> 之外的类型)。用它做模块导出
/// 变量的发射符号名, 与同名全局函数 / 类成员区分。
pub fn mangle_global_variable(name: &str) -> String {
    format!("_Z{}{}", name.len(), name)
}

/// 运算符 (二元 / 一元 / 转型 / 函数调用)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operator {
    // 二元算术
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    // 二元位运算
    Shl,
    Shr,
    And,
    Or,
    Xor,
    // 比较
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    // 逻辑
    LAnd,
    LOr,
    // 赋值
    Assign,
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
    // 自增自减
    Inc,
    Dec,
    // 复合下标 / 调用 / 成员
    Index,
    Call,
    Arrow,
    ArrowStar,
    // 一元
    Plus,
    Minus,
    Not,
    LNot,
    Deref,
    AddrOf,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    /// 转型 ([class.conv.fct]/1): `operator conversion-type-id`。
    ///
    /// D332: 第二个字段是 conversion-type-id 的**顶层 cv**。它不是类型身份的一部
    /// 分 ([dcl.fct]/5 把返回类型的顶层 cv 一律去掉, 所以 [`CvBits`] 的文档才说
    /// 「刻意不表示」), 但 [mangle.conv] 的**算符名** `cv <type>` 里它**保留** ——
    /// 实测 g++: `operator const int()` → `cvKi`、`operator int* const()` →
    /// `cvKPi`, 而 `operator int()` / `operator int*()` 是 `cvi` / `cvPi`。
    /// 剥掉这一位就等于让两枚书写不同的转型函数修饰出同一个名字。
    CastTo(MangleType, CvBits),
    // 特殊
    Comma,
    // 分配 / 释放运算符 (类成员 operator new/delete)
    New,
    Delete,
    NewArr,
    DeleteArr,
}

impl Operator {
    /// 编码成 Itanium operator-name (简单形式: 用字符串代替)
    pub fn encode_name(&self) -> &'static str {
        match self {
            Self::Add => "pl",
            Self::Sub => "mi",
            Self::Mul => "ml",
            Self::Div => "dv",
            Self::Mod => "rm",
            Self::Shl => "ls",
            Self::Shr => "rs",
            Self::And => "an",
            Self::Or => "or",
            Self::Xor => "eo",
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Lt => "lt",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
            Self::LAnd => "aa",
            Self::LOr => "oo",
            Self::Assign => "aS",
            Self::AddAssign => "pL",
            Self::SubAssign => "mI",
            Self::MulAssign => "mL",
            Self::DivAssign => "dV",
            Self::ModAssign => "rM",
            Self::ShlAssign => "lS",
            Self::ShrAssign => "rS",
            Self::AndAssign => "aN",
            Self::OrAssign => "oR",
            Self::XorAssign => "eO",
            Self::Inc | Self::PreInc | Self::PostInc => "pp",
            Self::Dec | Self::PreDec | Self::PostDec => "mm",
            Self::Index => "ix",
            Self::Call => "cl",
            Self::Arrow => "pt",
            Self::ArrowStar => "pm",
            Self::Plus => "ps",
            Self::Minus => "ng",
            Self::Not => "co",
            Self::LNot => "nt",
            Self::Deref => "de",
            Self::AddrOf => "ad",
            Self::Comma => "cm",
            Self::CastTo(..) => "cv",
            // M26.1: Itanium ABI operator new/delete 编码
            Self::New => "nw",
            Self::Delete => "dl",
            Self::NewArr => "na",
            Self::DeleteArr => "da",
        }
    }

    /// 运算符在**成员身份 / 链接名**里的完整形态 (`operator` 关键字之后的那一段)。
    ///
    /// D332: 短码 [`Self::encode_name`] 对转型函数只有 `cv`, 于是同一个类里的
    /// `operator int` 与 `operator machine_mode`、`operator const int` 与
    /// `operator int` 全部登记成**同一个符号名** (实测两枚同名弱符号落在同一地址,
    /// 取到哪一个由链接顺序决定 ⇒ 静默错值)。[mangle.conv] 的写法是
    /// `cv <type>`, 顶层 cv 码 `K`/`V` 在类型编码**之前** (实测 g++:
    /// `operator const int()` → `cvKi`, `operator int* const()` → `cvKPi`)。
    ///
    /// 身份侧 (sema 的 `sym_name`、`member_access_key`、`mangle_operator_*`) 一律
    /// 经这里取, 不允许各自再拼一份 —— 两处公式分叉的症状是「声明点登记成功、
    /// 调用点查不到」。
    pub fn identity_suffix(&self) -> String {
        match self {
            Self::CastTo(t, cv) => {
                let mut out = String::from("cv");
                out.push_str(cv.sig_suffix());
                t.encode(&mut out);
                out
            },
            other => other.encode_name().to_string(),
        }
    }

    /// 把 + - * / ++ -- 等原始运算符字面量映射到 Operator
    pub fn from_token(s: &str) -> Option<Self> {
        Some(match s {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "%" => Self::Mod,
            "<<" => Self::Shl,
            ">>" => Self::Shr,
            "&" => Self::And,
            "|" => Self::Or,
            "^" => Self::Xor,
            "==" => Self::Eq,
            "!=" => Self::Ne,
            "<" => Self::Lt,
            "<=" => Self::Le,
            ">" => Self::Gt,
            ">=" => Self::Ge,
            "&&" => Self::LAnd,
            "||" => Self::LOr,
            "=" => Self::Assign,
            "+=" => Self::AddAssign,
            "-=" => Self::SubAssign,
            "*=" => Self::MulAssign,
            "/=" => Self::DivAssign,
            "%=" => Self::ModAssign,
            "<<=" => Self::ShlAssign,
            ">>=" => Self::ShrAssign,
            "&=" => Self::AndAssign,
            "|=" => Self::OrAssign,
            "^=" => Self::XorAssign,
            "++" => Self::Inc,
            "--" => Self::Dec,
            // 一元 `!` / `~` (字面量组合路径, 与 from_tok_kind 保持一致)
            "!" => Self::LNot,
            "~" => Self::Not,
            "()" => Self::Call,
            "[]" => Self::Index,
            "->" => Self::Arrow,
            "->*" => Self::ArrowStar,
            "," => Self::Comma,
            _ => return None,
        })
    }
}

/// 把 lexer 输出的 TokKind 直接映射到 Operator (stdlib).
/// lexer 会把 `+=` 合并成 `PlusEq` 等, 因此按字符字面量匹配不可靠.
/// 这里按 TokKind 一对一映射, 避免重复消费.
pub fn from_tok_kind(kind: &TokKind) -> Option<Operator> {
    use Operator as Op;
    Some(match kind {
        TokKind::Plus => Op::Add,
        TokKind::Minus => Op::Sub,
        TokKind::Star => Op::Mul,
        TokKind::Slash => Op::Div,
        TokKind::Percent => Op::Mod,
        TokKind::Shl => Op::Shl,
        TokKind::Shr => Op::Shr,
        TokKind::Amp => Op::And,
        TokKind::Pipe => Op::Or,
        TokKind::Caret => Op::Xor,
        TokKind::EqEq => Op::Eq,
        TokKind::Ne => Op::Ne,
        TokKind::Lt => Op::Lt,
        TokKind::Le => Op::Le,
        TokKind::Gt => Op::Gt,
        TokKind::Ge => Op::Ge,
        TokKind::AndAnd => Op::LAnd,
        TokKind::OrOr => Op::LOr,
        TokKind::Assign => Op::Assign,
        TokKind::PlusEq => Op::AddAssign,
        TokKind::MinusEq => Op::SubAssign,
        TokKind::StarEq => Op::MulAssign,
        TokKind::SlashEq => Op::DivAssign,
        TokKind::PercentEq => Op::ModAssign,
        TokKind::ShlEq => Op::ShlAssign,
        TokKind::ShrEq => Op::ShrAssign,
        TokKind::AmpEq => Op::AndAssign,
        TokKind::PipeEq => Op::OrAssign,
        TokKind::CaretEq => Op::XorAssign,
        TokKind::LParen => Op::Call,
        TokKind::LBracket => Op::Index,
        TokKind::Arrow => Op::Arrow,
        TokKind::Comma => Op::Comma,
        // 自增/自减与一元 `~` / `!`: lexer 会把它们合成单 token
        // (PlusPlus/MinusMinus/Tilde/Not), 之前缺映射导致
        // `C& operator++() { ... }` 在 parse_operator_name 里失败,
        // 进而整条成员声明 (含其后的数据成员) 退化成 Opaque.
        TokKind::PlusPlus => Op::Inc,
        TokKind::MinusMinus => Op::Dec,
        TokKind::Tilde => Op::Not,
        TokKind::Not => Op::LNot,
        TokKind::DotStar => Op::ArrowStar,
        _ => return None,
    })
}

/// 运算符重载函数修饰 (成员或非成员)
/// 格式: _ZN<class> op<args>E   或   _Z op<args>E
pub fn mangle_operator_member(class: &str, op: Operator, params: &[MangleType]) -> String {
    let n = NestedName::from_dotted(vec![class.to_string(), op.identity_suffix()]);
    let mut out = String::new();
    n.encode(&mut out);
    if params.is_empty() {
        out.push('v');
    } else {
        for p in params {
            p.encode(&mut out);
        }
    }
    out
}

pub fn mangle_operator_global(op: Operator, params: &[MangleType]) -> String {
    let mut out = String::new();
    out.push_str("_Z");
    out.push_str(&op.identity_suffix());
    if params.is_empty() {
        out.push('v');
    } else {
        for p in params {
            p.encode(&mut out);
        }
    }
    out
}

/// vtable 符号: _ZTV<name>
pub fn mangle_vtable(name: &str) -> String {
    format!("_ZTV{}", encode_type_name(name))
}

/// typeinfo 符号: _ZTI<name>
pub fn mangle_typeinfo(name: &str) -> String {
    format!("_ZTI{}", encode_type_name(name))
}

/// 把源语言类型名编码成 Itanium `<unqualified-name>` / `<nested-name>`。
///
/// * `Foo` -> `3Foo`
/// * `Outer::Inner` -> `N5Outer5InnerE`
///
/// 模板实例名 (`__dcc_template_...`) 等非标准名按字面长度前缀处理，
/// 只保证符号唯一且合法，不与 libstdc++ 交换 RTTI。
pub fn encode_type_name(name: &str) -> String {
    let parts: Vec<&str> = name.split("::").collect();
    if parts.len() <= 1 {
        let seg = parts.first().copied().unwrap_or("");
        return format!("{}{}", seg.len(), seg);
    }
    let mut out = String::from("N");
    for p in parts {
        out.push_str(&format!("{}{}", p.len(), p));
    }
    out.push('E');
    out
}

/// operator new(size_t) Itanium 名字: _Znwm
pub fn mangle_op_new() -> &'static str {
    "_Znwm"
}
/// operator new[](size_t) Itanium 名字: _Znam
pub fn mangle_op_new_array() -> &'static str {
    "_Znam"
}
/// operator delete(void*) Itanium 名字: _ZdlPv
pub fn mangle_op_delete() -> &'static str {
    "_ZdlPv"
}
/// operator delete[](void*) Itanium 名字: _ZdaPv
pub fn mangle_op_delete_array() -> &'static str {
    "_ZdaPv"
}

/// 虚表项的类型信息符号: _ZTT<name> (抛掷类型表, gcc 用)
pub fn mangle_ttt(name: &str) -> String {
    format!("_ZTT{}{}", name.len(), name)
}

/// 模板实例化: 在 nested name 末尾追加类型参数
/// 例: std::vector<int>   ->   St6vectorIiSaIiEE (简化)
pub fn mangle_template_args(prefix: &str, args: &[MangleType]) -> String {
    let mut out = String::new();
    out.push_str("_Z");
    out.push_str(&format!("{}{}", prefix.len(), prefix));
    for a in args {
        a.encode(&mut out);
    }
    out.push('E');
    out
}

/// D1102: 把类型树里的**基类名**换成**书写限定链**给出的形态。
///
/// 背景: D1091 的「末段口径」 (D612) 让 `canvas::size_t` 这类**限定写的类成员
/// typedef** 在 AST 里只剩裸名 `size_t` ⇒ 属主不可逆地丢了 ⇒ sema / native 只能
/// 拿裸名做**非限定**查找 ⇒ 命中全局 `size_t` (`unsigned long`)。
///
/// 本函数是**平行通道**的消费端: `qual_path` 是 parser 记下的**书写限定链**
/// (`DeclSpec::qual_path`), 它**不改** AST 里 `MangleType` 的拼写 (D612 一字不动),
/// 只在**解析类型**的那一刻把**基类名**换成限定形态, 让下游走**限定链**那条
/// 唯一真源 (`sema::resolve_nested_type_name` / `native` 的成员别名表)。
///
/// 判据:
/// * 只换**基类名** (类型树里最内层那个 `Class`), 指针 / 引用 / 数组 / cv 层
///   逐层透传 —— 那些是**声明符**的层级, 不携带名字 ([dcl.name]/[dcl.aoffset])。
/// * `qual_path` 必须是**真限定名** (含 `::`) 才换; 裸名 (`None`) ⇒ 原样返回。
/// * `Template` / `TplMember` 原样返回 —— template-id 的名字**本来就**带整段
///   限定链 (D292 的类型真源), 不缺属主。
pub fn qualify_base_class_name(ty: &MangleType, qual_path: Option<&str>) -> MangleType {
    let Some(q) = qual_path else {
        return ty.clone();
    };
    if !q.contains("::") {
        return ty.clone();
    }
    match ty {
        MangleType::Class(_) => MangleType::Class(q.to_string()),
        MangleType::Pointer { to_cv, to } => MangleType::Pointer {
            to_cv: *to_cv,
            to: Box::new(qualify_base_class_name(to, Some(q))),
        },
        MangleType::Reference { to_cv, to } => MangleType::Reference {
            to_cv: *to_cv,
            to: Box::new(qualify_base_class_name(to, Some(q))),
        },
        MangleType::RvalueReference { to_cv, to } => MangleType::RvalueReference {
            to_cv: *to_cv,
            to: Box::new(qualify_base_class_name(to, Some(q))),
        },
        MangleType::Qualified { cv, to } => MangleType::Qualified {
            cv: *cv,
            to: Box::new(qualify_base_class_name(to, Some(q))),
        },
        MangleType::Array(elem, n) => {
            MangleType::Array(Box::new(qualify_base_class_name(elem, Some(q))), *n)
        },
        MangleType::ArrayDyn(elem, b) => {
            MangleType::ArrayDyn(Box::new(qualify_base_class_name(elem, Some(q))), b.clone())
        },
        _ => ty.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t_mangle_void_void() {
        // 空参函数 = 编码为 `v` (void arg, no trailing E)
        let n = NestedName::from_dotted(vec!["Foo".into(), "bar".into()]);
        let m = mangle_member_function(&n, &[], &MangleType::Void);
        assert_eq!(m, "_ZN3Foo3barEv");
    }
    #[test]
    fn mangle_foo_bar_int() {
        let n = NestedName::from_dotted(vec!["Foo".into(), "bar".into()]);
        assert_eq!(
            mangle_member_function(&n, &[MangleType::Int], &MangleType::Void),
            "_ZN3Foo3barEi"
        );
    }
    #[test]
    fn t_mangle_ctor() {
        let n = NestedName::from_dotted(vec!["Foo".into()]);
        assert_eq!(mangle_ctor(&n, &[MangleType::Int], 1), "_ZN3FooC1Ei");
    }
    #[test]
    fn t_mangle_dtor() {
        let n = NestedName::from_dotted(vec!["Foo".into()]);
        assert_eq!(mangle_dtor(&n, 1), "_ZN3FooD1Ev");
    }
    #[test]
    fn mangle_pointer_type() {
        let n = NestedName::from_dotted(vec!["Foo".into(), "bar".into()]);
        assert_eq!(
            mangle_member_function(
                &n,
                &[MangleType::ptr(Box::new(MangleType::Int))],
                &MangleType::Void
            ),
            "_ZN3Foo3barEPi"
        );
    }
    // operator new / new[] / delete / delete[] Itanium
    // 名称常量, lower 阶段以前硬编码 "_Znwm" / "_Znam" 等
    // 字符串, 现统一走 mangle.rs 命名常量以避免 typo.
    /// D215: 成员指针类型与实参的编码。
    ///
    /// 本套件的期望值是 **g++ 实测符号的结构** (`nm` on `g++ -c`):
    ///   `int A::*` → `M1AiE`、`int (A::*)() const` → `M1AKFivE`、
    ///   `&A::f` 实参 → `XadL_ZNKS1_3nxtEvE` 一系的 `XadL_Z…EE` 外壳。
    /// 与 g++ 逐字不同的地方全部来自**本文件既有**的两条约定, 不是成员指针新加的:
    ///   * [`Self::Class`] 臂写 `<len>N<name>E` (g++ 写 `N<name>E`);
    ///   * [`Self::Function`] 臂写 `F<ret>E<params>E` (g++ 写 `F<ret><params>E`)。
    /// 成员指针复用这两个臂, 因此偏差按同一比例传导 —— 符号在本编译器内**唯一**
    /// 且**可辨**, 这正是 dcc 目前的链接边界。收窄到与 g++ 逐字节相同是独立一档
    /// (要同时改 Class/Function 两臂 + 全量重编), 不在这里单点偏离。
    #[test]
    fn member_pointer_encoding_matches_gcc() {
        let mut out = String::new();
        MangleType::MemberPointer {
            class: Box::new(MangleType::Class("A".into())),
            pointee: Box::new(MangleType::Int),
            fn_cv: CvBits::default(),
        }
        .encode(&mut out);
        assert_eq!(out, "M1NAEiE", "数据成员指针: M <class> <pointee> E (g++ 同结构 M1AiE)");

        let mut out = String::new();
        MangleType::MemberPointer {
            class: Box::new(MangleType::Class("A".into())),
            pointee: Box::new(MangleType::Function {
                ret: Box::new(MangleType::Int),
                params: Vec::new(),
            }),
            fn_cv: CvBits {
                is_const: true,
                is_volatile: false,
            },
        }
        .encode(&mut out);
        assert_eq!(
            out, "M1NAEKFiEEE",
            "成员函数指针: cv 码必须紧贴 `F` **之前** (g++ 实测 M1AKFivE 的 K 位置)"
        );

        // 实参 `&A::f`: Xad + L _Z N <cv> <class> <member> <params> E + E(L) + E(Xad)
        let mut out = String::new();
        MangleType::MemberPtrConst {
            class: Box::new(MangleType::Class("A".into())),
            member: "f".into(),
            pointee: Some(Box::new(MangleType::Function {
                ret: Box::new(MangleType::Int),
                params: Vec::new(),
            })),
            fn_cv: CvBits {
                is_const: true,
                is_volatile: false,
            },
        }
        .encode(&mut out);
        assert_eq!(
            out, "XadL_ZNK1NAE1fEEE",
            "成员指针实参外壳必须是 `XadL_Z<N><cv><class><member><params>EE` (g++ 实测 XadL_ZNKS1_3nxtEvE)"
        );

        // 签名未解析不许编出「少一段」的名字 —— 必须是可见的毒标记。
        let mut out = String::new();
        MangleType::MemberPtrConst {
            class: Box::new(MangleType::Class("A".into())),
            member: "f".into(),
            pointee: None,
            fn_cv: CvBits::default(),
        }
        .encode(&mut out);
        assert!(
            out.contains("__member_ptr_unresolved__"),
            "未解析的成员指针实参必须留毒标记, 实得: {out}"
        );
    }

    /// D215: 实例化键的可辨性 —— 成员指针三段 (所指类 / 所指签名 / 函数 cv)
    /// 任一段不同都必须得到不同 key, 否则两个不同类型会共享同一个单态化实体
    /// (布局与符号都会错)。
    #[test]
    fn member_pointer_type_key_is_injective() {
        use crate::cpp::template::type_key;
        let mp = |class: &str, ret: MangleType, cv: (bool, bool)| MangleType::MemberPointer {
            class: Box::new(MangleType::Class(class.into())),
            pointee: Box::new(MangleType::Function {
                ret: Box::new(ret),
                params: Vec::new(),
            }),
            fn_cv: CvBits {
                is_const: cv.0,
                is_volatile: cv.1,
            },
        };
        let plain = mp("A", MangleType::Int, (false, false));
        let keys = [
            type_key(&plain),
            type_key(&mp("A", MangleType::Int, (true, false))),
            type_key(&mp("B", MangleType::Int, (false, false))),
            type_key(&mp("A", MangleType::Long, (false, false))),
        ];
        for i in 0..keys.len() {
            for j in i + 1..keys.len() {
                assert_ne!(keys[i], keys[j], "成员指针 key 碰撞: {:?}", keys[i]);
            }
        }
        // 实参身份: 同类的两个不同成员必须不同 key (`&A::f` vs `&A::g`)
        let mc = |member: &str| MangleType::MemberPtrConst {
            class: Box::new(MangleType::Class("A".into())),
            member: member.into(),
            pointee: None,
            fn_cv: CvBits::default(),
        };
        assert_ne!(type_key(&mc("f")), type_key(&mc("g")));
    }
    #[test]
    fn mangle_op_new_constants() {
        assert_eq!(mangle_op_new(), "_Znwm");
        assert_eq!(mangle_op_new_array(), "_Znam");
        assert_eq!(mangle_op_delete(), "_ZdlPv");
        assert_eq!(mangle_op_delete_array(), "_ZdaPv");
    }
    #[test]
    fn mangle_reference_type() {
        let n = NestedName::from_dotted(vec!["Foo".into(), "bar".into()]);
        assert_eq!(
            mangle_member_function(
                &n,
                &[MangleType::lref(Box::new(MangleType::Int))],
                &MangleType::Void
            ),
            "_ZN3Foo3barERi"
        );
    }
    #[test]
    fn mangle_global() {
        assert_eq!(mangle_global_function("foo", &[MangleType::Int, MangleType::Int]), "_Z3fooii");
    }

    /// D311: `T&` 与 `T&&` 的链接名编码必须是**两个不同的码** (Itanium: `R` / `O`)。
    /// 症状是 `f(int&)` 与 `f(int&&)` 修饰出同一个名字 —— 两个不同函数发成一枚符号,
    /// 轻则 `multiple definition`, 重则调用点静默跳进另一枚实现。
    #[test]
    fn d311_rvalue_reference_encodes_as_o_not_r() {
        let lref = MangleType::lref(Box::new(MangleType::Int));
        let rref = MangleType::rref(Box::new(MangleType::Int));
        let mut a = String::new();
        lref.encode(&mut a);
        let mut b = String::new();
        rref.encode(&mut b);
        assert_eq!(a, "Ri", "左值引用仍是 R");
        assert_eq!(b, "Oi", "右值引用是 Itanium 的 O");
        assert_ne!(a, b, "本站的缺陷本体: 两者不得同码");
        // 所指 cv 一位都不能丢 (与 D87 同口径): `const int&` = RKi、`const int&&` = OKi。
        let mut c = String::new();
        MangleType::lref_cv(CvBits::CONST, Box::new(MangleType::Int)).encode(&mut c);
        let mut d = String::new();
        MangleType::rref_cv(CvBits::CONST, Box::new(MangleType::Int)).encode(&mut d);
        assert_eq!(c, "RKi");
        assert_eq!(d, "OKi");
        // 三参重载表: g++ 真值 `_Z1fRi` / `_Z1fRKi` / `_Z1fOi` 必须两两不同名。
        let name = |p: MangleType| mangle_global_function("f", &[p]);
        let three = [
            name(MangleType::lref(Box::new(MangleType::Int))),
            name(MangleType::lref_cv(CvBits::CONST, Box::new(MangleType::Int))),
            name(MangleType::rref(Box::new(MangleType::Int))),
        ];
        assert_eq!(three, ["_Z1fRi", "_Z1fRKi", "_Z1fOi"]);
        assert_eq!(
            three.len(),
            three.iter().collect::<std::collections::HashSet<_>>().len(),
            "三枚重载必须给出三枚不同的链接名"
        );
    }

    /// D311 [dcl.ref]/9: 引用坍缩的四格真值表。`&` 恒得左值引用, 只有 `&& &&` 保住右值。
    #[test]
    fn d311_reference_collapsing_table() {
        let i = || Box::new(MangleType::Int);
        let lr = MangleType::lref(i());
        let rr = MangleType::rref(i());
        // `T& &` → `T&`
        assert_eq!(MangleType::lref(Box::new(lr.clone())), lr);
        // `T&& &` → `T&`
        assert_eq!(MangleType::lref(Box::new(rr.clone())), lr);
        // `T& &&` → `T&`
        assert_eq!(MangleType::rref(Box::new(lr.clone())), lr);
        // `T&& &&` → `T&&` (唯一保住右值的一格)
        assert_eq!(MangleType::rref(Box::new(rr.clone())), rr);
        // 非引用才是真的套一层
        assert_eq!(MangleType::rref(i()), rr);
        // 坍缩丢的是**新写的这一层**, 不是已有层的所指 cv:
        // `const int& &&` → `const int&` 而不是 `int&` (D87 那一位要留住)。
        let clr = MangleType::lref_cv(CvBits::CONST, i());
        assert_eq!(MangleType::rref(Box::new(clr.clone())), clr);
        assert_eq!(MangleType::lref(Box::new(clr.clone())), clr);
        // 三层 (`T&& && &`): 逐层折叠后仍是 `T&`。
        assert_eq!(
            MangleType::lref(Box::new(MangleType::rref(Box::new(MangleType::rref(i()))))),
            lr
        );
    }

    // M18.1: 模板实例化 T<U> 编码 — 与 St6vectorIiSaIiEE 一致
    #[test]
    fn encode_template_int() {
        let t = MangleType::Template {
            name: "vector".to_string(),
            args: vec![MangleType::Int],
        };
        let mut s = String::new();
        t.encode(&mut s);
        assert_eq!(s, "N6vectorIiE");
    }

    #[test]
    fn encode_template_multi_args() {
        let t = MangleType::Template {
            name: "map".to_string(),
            args: vec![MangleType::Class("string".to_string()), MangleType::Int],
        };
        let mut s = String::new();
        t.encode(&mut s);
        // MangleType::Class 自身编码为 N<len><name>E, 形参里再嵌套 N<...>E
        assert_eq!(s, "N3mapI6NstringEiE");
    }

    #[test]
    fn encode_template_pointer_arg() {
        let t = MangleType::Template {
            name: "X".to_string(),
            args: vec![MangleType::ptr(Box::new(MangleType::Int))],
        };
        let mut s = String::new();
        t.encode(&mut s);
        assert_eq!(s, "N1XIPiE");
    }

    #[test]
    fn encode_nested_template() {
        // vector<pair<int, int>>
        let t = MangleType::Template {
            name: "vector".to_string(),
            args: vec![MangleType::Template {
                name: "pair".to_string(),
                args: vec![MangleType::Int, MangleType::Int],
            }],
        };
        let mut s = String::new();
        t.encode(&mut s);
        // pair<int,int> 编码为 N4pairIiiE (两 int 直接拼接)
        // vector<pair<int,int>> 编码为 N6vectorIN4pairIiiEE
        assert_eq!(s, "N6vectorIN4pairIiiEE");
    }

    /// 回归 (cpp98_iterator_traits 兼查出的前端缺陷): lexer 会把 `++` / `--` /
    /// `!` / `~` / `.*` 合成单 token, 而 `from_tok_kind` 缺这些映射时
    /// `parse_operator_name` 直接失败 -> 类成员循环把整条声明连同其后的数据
    /// 成员一起降级成 Opaque (`int* p_;` 就此消失, sizeof(类) 少 8 字节,
    /// 成员函数体里报 "undeclared identifier: p_").
    #[test]
    fn from_tok_kind_covers_multi_char_and_unary_ops() {
        assert_eq!(from_tok_kind(&TokKind::PlusPlus), Some(Operator::Inc));
        assert_eq!(from_tok_kind(&TokKind::MinusMinus), Some(Operator::Dec));
        assert_eq!(from_tok_kind(&TokKind::Tilde), Some(Operator::Not));
        assert_eq!(from_tok_kind(&TokKind::Not), Some(Operator::LNot));
        assert_eq!(from_tok_kind(&TokKind::DotStar), Some(Operator::ArrowStar));
        // 命中的运算符必须落入正确的 Itanium 编码槽
        assert_eq!(Operator::Inc.encode_name(), "pp");
        assert_eq!(Operator::Dec.encode_name(), "mm");
        assert_eq!(Operator::Not.encode_name(), "co");
        assert_eq!(Operator::LNot.encode_name(), "nt");
        assert_eq!(Operator::ArrowStar.encode_name(), "pm");
    }

    /// 字符拼接路径 (单 token 未被 lexer 合并时) 也要认 `!` / `~`.
    #[test]
    fn operator_from_token_unary_spellings() {
        assert_eq!(Operator::from_token("++"), Some(Operator::Inc));
        assert_eq!(Operator::from_token("--"), Some(Operator::Dec));
        assert_eq!(Operator::from_token("!"), Some(Operator::LNot));
        assert_eq!(Operator::from_token("~"), Some(Operator::Not));
        assert_eq!(mangle_operator_global(Operator::Inc, &[]), "_Zppv");
    }
}
