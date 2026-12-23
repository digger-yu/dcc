//! 内置符号表 —— 全仓**唯一**一张「编译器内置符号是什么」的表 (消除 D2/D3/D4)。
//!
//! # 为什么合一
//!
//! 同一批编译器内建知识原先有三套真源:
//! - `builtin_decls_prelude::BUILTIN_FUNC_DECLS`: 名字 + **原型源文本**;
//! - `builtins::BUILTIN_LIBC_FUNCS`: 结构化 `BuiltinTy` 签名 (OnDemand 注入);
//! - C 前端 `src/parser.rs` / `src/preproc.rs` 的内联分支 (`call_result_type` 的巨型
//!   match、`is_known_builtin` 的巨型 `matches!`、`__builtin_va_list` 就地展开)。
//!
//! 三者没有交叉校验, 于是长期漂移 (D2/D3)。本模块把**签名**收成结构化数据,
//! 文本只作为可读视图: [`render_prelude`] 从表渲染 C++ 原型,
//! [`c_call_result_type`] 供 C 前端查返回类型, [`is_gcc_builtin_name`] 供 `__has_builtin`。
//!
//! # 拆分判据 (不是「类型 vs 函数」)
//!
//! 1. **是否携带 ABI 契约** (`abi_contract`): 字段名/偏移必须与 C 前端、typed IR 和
//!    三个后端的 `gen_va_start` 逐字节同步 —— 这类条目的形状住在
//!    [`crate::cpp::va_list_abi_contract`], 不在本表里写死字面量。
//! 2. **注入策略** ([`Injection`]): eager 前导会改变每个 TU 的符号 id 与栈槽账
//!    (D4), lazy/OnDemand 只在名字查找失败时出现, C 前端记账与 parser 特判则根本不
//!    进 C++ 管线。四个分区因此在数据上可区分, 不再靠「写在哪个文件里」隐含。
#![allow(dead_code)]

use crate::ast::TyBox;
use crate::cpp::mangle::CvBits;
use crate::cpp::sema::{CxxType, IntKind};

/// 内置符号的**类别**。拆分判据不是「类型 vs 函数」, 但 `kind` 仍是
/// 结构校验的锚点 —— `Type` 条目只允许 `TypeAlias`/`AbiStruct` 签名,
/// `Func` 条目只允许 `Func`/`RetOnly` 签名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinKind {
    Type,
    Func,
}

/// 注入策略 (消除 D4: 原先只由「符号写在哪个文件」隐含表达)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Injection {
    /// eager: 前导无条件拼进**每一个** native TU。会改变符号 id 分配与栈槽账,
    /// 因此新增/删除一个 eager 条目是全局影响 (见 `builtin_decls_prelude::decls`)。
    Eager,
    /// on-demand: 普通名字查找彻底失败时才登记进全局作用域
    /// (`Sema::declare_builtin_if_known`), 不移动既有 SymbolId。
    OnDemand,
    /// C 前端的表达式**返回类型记账** (`src/parser.rs::call_result_type`):
    /// 只回答「这个内建调用的结果宽度是什么」, 不进入 C++ 管线。
    CAccounting,
    /// 由前端 parser 特判处理 (实参里有**类型**, 普通原型表达不了), 不注入名字表。
    ParserSpecial,
}

/// 目标架构。`targets` 记录「该条目的知识在哪些后端成立」; 与 `abi_contract` 合用时
/// 由 [`crate::cpp::va_list_abi_contract`] 给出 per-arch 形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    AArch64,
    RiscV64,
}

/// 全部三个已实现后端。
pub const ALL_ARCHS: &[Arch] = &[Arch::X86_64, Arch::AArch64, Arch::RiscV64];
/// 目前只有 x86_64 后端按名字拦截的符号 (变参内建族)。
pub const X86_64_ONLY: &[Arch] = &[Arch::X86_64];

/// 内置签名里用到的类型 —— 原 `builtins::BuiltinTy`, Step 6 起住在这里,
/// 因为它同时服务于 C++ 原型渲染与 C 前端的返回类型记账。
///
/// 所指 `const` 必须建模: `D87` 起 `Pointer { to_cv }` 是类型身份的一部分, `D488`
/// 的指针互转判据按 `to_cv` 定夺「只许加 cv、不许剥 cv」。原型里把 `const char *`
/// 写成 `char *` 会把标准库里的合法调用（`strlen (const char *)` / `strdup (const
/// char *)`）问成剥 cv 而**假拒** —— `deferred_member_lookup` 一列语料实测照出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinTy {
    Void,
    Bool,
    Char,
    SChar,
    UChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    LongLong,
    ULongLong,
    Float,
    Double,
    /// x86 80 位 `long double` (C++ 侧 `CxxType::Float{bits:80}`, C 侧 `Type::LongDouble`)
    LongDouble,
    /// `void *`
    VoidPtr,
    /// `const void *`
    ConstVoidPtr,
    /// `char *`
    CharPtr,
    /// `const char *`
    ConstCharPtr,
    /// `signed char *`
    SCharPtr,
    /// `const signed char *`
    ConstSCharPtr,
    /// `wchar_t *`
    WCharPtr,
    /// `const wchar_t *`
    ConstWCharPtr,
    /// GCC 内建 `va_list` (单元素数组 typedef, 形状来自 ABI 契约模块)
    VaList,
}

use BuiltinTy::*;

impl BuiltinTy {
    /// 降到 Sema 的 C++ 类型表示。
    pub fn to_cxx(self) -> CxxType {
        match self {
            Void => CxxType::Void,
            Bool => CxxType::Bool,
            // D64: 类型身份按源拼写落位 —— LP64 下 long 与 long long 表示相同,
            // 但仍是两个不同类型; 折成同一个值会让重载对撞名。
            Char => CxxType::integer(IntKind::Char),
            SChar => CxxType::integer(IntKind::SChar),
            UChar => CxxType::integer(IntKind::UChar),
            Short => CxxType::integer(IntKind::Short),
            UShort => CxxType::integer(IntKind::UShort),
            Int => CxxType::integer(IntKind::Int),
            UInt => CxxType::integer(IntKind::UInt),
            Long => CxxType::integer(IntKind::Long),
            LongLong => CxxType::integer(IntKind::LongLong),
            ULong => CxxType::integer(IntKind::ULong),
            ULongLong => CxxType::integer(IntKind::ULongLong),
            Float => CxxType::Float { bits: 32 },
            Double => CxxType::Float { bits: 64 },
            LongDouble => CxxType::Float { bits: 80 },
            VoidPtr => CxxType::ptr(Box::new(CxxType::Void)),
            // `const T *` 用 `ptr_cv` 落 `to_cv`：这是 `D488` 那一条判据唯一读的位。
            ConstVoidPtr => CxxType::ptr_cv(CvBits::CONST, Box::new(CxxType::Void)),
            CharPtr => CxxType::ptr(Box::new(CxxType::integer(IntKind::Char))),
            ConstCharPtr => {
                CxxType::ptr_cv(CvBits::CONST, Box::new(CxxType::integer(IntKind::Char)))
            },
            SCharPtr => CxxType::ptr(Box::new(CxxType::integer(IntKind::SChar))),
            ConstSCharPtr => {
                CxxType::ptr_cv(CvBits::CONST, Box::new(CxxType::integer(IntKind::SChar)))
            },
            // C++ 侧 wchar_t 有自己的类型身份 ([basic.fundamental]/3)
            WCharPtr => CxxType::ptr(Box::new(CxxType::Wchar)),
            ConstWCharPtr => CxxType::ptr_cv(CvBits::CONST, Box::new(CxxType::Wchar)),
            // va_list 作形参时数组退化成语义等价的指针; 它只出现在 Eager 分区
            // (走 C++ 解析器), 不走本函数, 这里给出退化后的等价表示。
            VaList => CxxType::ptr(Box::new(CxxType::Void)),
        }
    }

    /// 降到 C 前端 (`src/ast.rs`) 的类型表示。`VaList` 在 C 侧由 parser 的
    /// `__builtin_va_list` 分支单独展开, 故返回 `None`。
    pub fn to_c(self) -> Option<crate::ast::Type> {
        use crate::ast::Type as T;
        let t = match self {
            Void => T::Void,
            Bool => T::Bool,
            Char => T::Char,
            SChar => T::SChar,
            UChar => T::UChar,
            Short => T::Short,
            UShort => T::UShort,
            Int => T::Int,
            UInt => T::UInt,
            Long => T::Long,
            ULong => T::ULong,
            LongLong => T::LongLong,
            ULongLong => T::ULongLong,
            Float => T::Float,
            Double => T::Double,
            LongDouble => T::LongDouble,
            VoidPtr | ConstVoidPtr => T::Ptr(TyBox::new(T::Void.into())),
            CharPtr | ConstCharPtr => T::Ptr(TyBox::new(T::Char.into())),
            SCharPtr | ConstSCharPtr => T::Ptr(TyBox::new(T::SChar.into())),
            // C 侧 wchar_t 是 int (见 src/parser.rs 的 wchar_t 处理)
            WCharPtr | ConstWCharPtr => T::Ptr(TyBox::new(T::Int.into())),
            VaList => return None,
        };
        Some(t)
    }

    /// C 源码里的拼写 (供 [`crate::cpp::builtin_decls_prelude::prelude_source`] 渲染)。
    pub fn c_text(self) -> &'static str {
        match self {
            Void => "void",
            Bool => "bool",
            Char => "char",
            SChar => "signed char",
            UChar => "unsigned char",
            Short => "short",
            UShort => "unsigned short",
            Int => "int",
            UInt => "unsigned int",
            Long => "long",
            ULong => "unsigned long",
            LongLong => "long long",
            ULongLong => "unsigned long long",
            Float => "float",
            Double => "double",
            LongDouble => "long double",
            VoidPtr => "void *",
            ConstVoidPtr => "const void *",
            CharPtr => "char *",
            ConstCharPtr => "const char *",
            SCharPtr => "signed char *",
            ConstSCharPtr => "const signed char *",
            WCharPtr => "wchar_t *",
            ConstWCharPtr => "const wchar_t *",
            VaList => crate::cpp::va_list_abi_contract::VA_LIST_TYPE_NAME,
        }
    }
}

/// 结构化签名 —— 「内置签名」在本仓的唯一表达形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinSignature {
    /// 函数: 返回类型 + 参数类型列表 + 是否变参。
    Func {
        ret: BuiltinTy,
        params: &'static [BuiltinTy],
        variadic: bool,
    },
    /// 函数: 只有返回类型是知识 (C 前端的宽度记账), 参数未建模。
    RetOnly { ret: BuiltinTy },
    /// 类型: `typedef <target> <name>[<n>]` (`array_len` 为 None 则是纯别名)。
    TypeAlias {
        target: &'static str,
        array_len: Option<usize>,
    },
    /// 类型: 携带 ABI 契约的结构体, 字段名/偏移/大小的**唯一**定义处是
    /// [`crate::cpp::va_list_abi_contract`]。
    AbiStruct,
}

/// 一条内置符号。
#[derive(Debug, Clone, Copy)]
pub struct BuiltinSymbol {
    /// 符号名 (函数 = C 链接名, 类型 = typedef/结构体名)
    pub name: &'static str,
    pub kind: BuiltinKind,
    pub signature: BuiltinSignature,
    pub injection: Injection,
    /// 该条目的知识在哪些目标成立
    pub targets: &'static [Arch],
    /// 是否携带 ABI 契约 (必须与 C 前端 / typed IR / 后端逐字节同步)。
    /// `true` 的条目必须在 `va_list_abi_contract::SHAPES` 里有形状记录,
    /// 由 [`abi_contract_entries_have_shapes`] 断言, 不许静默漏。
    pub abi_contract: bool,
    /// C 前端 `call_result_type` 的答案; `None` = C 前端不为该名字特殊处理
    /// (走被调表达式自身的类型)。与 `signature` 的返回类型不一致时必须在
    /// [`C_RESULT_DIVERGENCES`] 里登记理由。
    pub c_result: Option<BuiltinTy>,
    /// `D3`: 该名字在**编译期**可折叠成常量时，折叠的是哪一种运算。
    /// `None` = 不可折叠。宽度不在这里 —— 由 [`BuiltinTy::const_fold_bits`] 从
    /// `signature` 的第一个参数读出，所以「名字 + 元数 + 宽度」全在本表一处。
    pub fold: Option<BuiltinFold>,
}

/// `D3`: 编译期可折叠的内置运算，唯一承载处是 [`BuiltinSymbol::fold`]。
/// C 侧常量求值 (`src/const_eval.rs::eval_intrinsic`) 按这一枚种类做算术，
/// 不再自己列名字表 —— 第三套「哪些 `__builtin_` 能折、参数多宽」的知识就此并入本表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BuiltinFold {
    /// 前导零个数 (`__builtin_clz` / `clzl` / `clzll`)
    Clz,
    /// 尾随零个数 (`__builtin_ctz` / `ctzl` / `ctzll`)
    Ctz,
    /// 最低置位位的 1-based 下标 (`__builtin_ffs` / `ffsl` / `ffsll`)
    Ffs,
    /// 字节序翻转 (`__builtin_bswap16` / `bswap32` / `bswap64`)
    Bswap,
    /// 符号重复位数 (`__builtin_clrsb` / `clrsbl` / `clrsbll`)
    Clrsb,
    /// 置位奇偶 (`__builtin_parity` / `parityl` / `parityll`)
    Parity,
    /// 置位个数 (`__builtin_popcount` / `popcountl` / `popcountll`)
    Popcount,
    /// 绝对值 (`__builtin_abs` / `labs` / `llabs`)
    Abs,
}

/// 结构化函数签名的一次取值 (供 `builtins.rs` 的兼容视图使用)。
#[derive(Debug, Clone, Copy)]
pub struct BuiltinFunc {
    /// C 链接名 (同时作为 Sema 全局符号名)
    pub name: &'static str,
    /// 返回类型
    pub ret: BuiltinTy,
    /// 形参类型列表
    pub params: &'static [BuiltinTy],
    /// 是否变参。必须随视图携带: 否则从表到 `CxxType` 的一跳会把「这个内建
    /// 函数是变参的」这条知识丢掉, 而变参身份决定调用点的默认参数促升 (D67)。
    pub variadic: bool,
}

// ---- 行构造器: 让表保持一行一条的紧凑形态 ----
const fn ef(
    name: &'static str,
    ret: BuiltinTy,
    params: &'static [BuiltinTy],
    variadic: bool,
    c_result: Option<BuiltinTy>,
) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Func,
        signature: BuiltinSignature::Func {
            ret,
            params,
            variadic,
        },
        injection: Injection::Eager,
        targets: ALL_ARCHS,
        abi_contract: false,
        c_result,
        fold: None,
    }
}

/// Eager 分区里**编译期可折叠**的那一批 (`D3`)：签名与折叠种类同处登记，
/// 宽度仍只来自 `params[0]`。
const fn eff(
    name: &'static str,
    ret: BuiltinTy,
    params: &'static [BuiltinTy],
    c_result: Option<BuiltinTy>,
    fold: BuiltinFold,
) -> BuiltinSymbol {
    BuiltinSymbol {
        fold: Some(fold),
        ..ef(name, ret, params, false, c_result)
    }
}

const fn va_ef(
    name: &'static str,
    ret: BuiltinTy,
    params: &'static [BuiltinTy],
    variadic: bool,
    c_result: Option<BuiltinTy>,
    targets: &'static [Arch],
) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Func,
        signature: BuiltinSignature::Func {
            ret,
            params,
            variadic,
        },
        injection: Injection::Eager,
        targets,
        abi_contract: true,
        c_result,
        fold: None,
    }
}

const fn ps(
    name: &'static str,
    ret: BuiltinTy,
    params: &'static [BuiltinTy],
    variadic: bool,
    targets: &'static [Arch],
) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Func,
        signature: BuiltinSignature::Func {
            ret,
            params,
            variadic,
        },
        injection: Injection::ParserSpecial,
        targets,
        abi_contract: true,
        c_result: None,
        fold: None,
    }
}

const fn od(name: &'static str, ret: BuiltinTy, params: &'static [BuiltinTy]) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Func,
        signature: BuiltinSignature::Func {
            ret,
            params,
            variadic: false,
        },
        injection: Injection::OnDemand,
        targets: ALL_ARCHS,
        abi_contract: false,
        c_result: None,
        fold: None,
    }
}

const fn cr(name: &'static str, ret: BuiltinTy) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Func,
        signature: BuiltinSignature::RetOnly { ret },
        injection: Injection::CAccounting,
        targets: ALL_ARCHS,
        abi_contract: false,
        c_result: Some(ret),
        fold: None,
    }
}

const fn ty(name: &'static str, target: &'static str, array_len: Option<usize>) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Type,
        signature: BuiltinSignature::TypeAlias { target, array_len },
        injection: Injection::Eager,
        targets: ALL_ARCHS,
        abi_contract: false,
        c_result: None,
        fold: None,
    }
}

const fn abi_ty(name: &'static str, targets: &'static [Arch]) -> BuiltinSymbol {
    BuiltinSymbol {
        name,
        kind: BuiltinKind::Type,
        signature: BuiltinSignature::AbiStruct,
        injection: Injection::Eager,
        targets,
        abi_contract: true,
        c_result: None,
        fold: None,
    }
}

/// 变参内建函数名族 —— `va_start(ap, n)` 经预处理后的形态, 后端按**名字**拦截。
///
/// 它们是编译器内建知识而非库函数, 且携带 ABI 契约 (见 `va_list_abi_contract`)。
/// 现状: 只有 x86_64 的 `special/builtins.rs` 里有这些名字的拦截分支, 故
/// `targets = X86_64_ONLY`; aarch64 / riscv64 的 `gen_va_start` 由
/// `emit/expr/call.rs` 分派, 不在该文件里 —— 缺口归属 Step 8。
pub const VA_BUILTIN_FUNCS: &[&str] = &[
    "__builtin_va_start",
    "__builtin_c23_va_start",
    "__builtin_va_end",
    "__builtin_va_copy",
    "__builtin_va_arg",
];

/// 实参位置上是**类型**而不是表达式的内建函数: (名字, 类型实参个数)。
///
/// 这张小表的存在让 C 前端的语法特判不再是「按字符串字面量散落在 parser 里」——
/// 判据来自表 (D3), 具体展开仍由各前端的文法代码负责。
pub const TYPE_ARG_BUILTINS: &[(&str, usize)] =
    &[("__builtin_va_arg", 1), ("__builtin_types_compatible_p", 2)];

/// 唯一一张内置符号表。
pub static BUILTIN_SYMBOLS: &[BuiltinSymbol] = &[
    // ===== 内置类型 (Eager, 形状来自 va_list ABI 契约) =====
    abi_ty(crate::cpp::va_list_abi_contract::VA_LIST_STRUCT_NAME, X86_64_ONLY),
    ty(
        crate::cpp::va_list_abi_contract::VA_LIST_TYPE_NAME,
        crate::cpp::va_list_abi_contract::VA_LIST_STRUCT_NAME,
        Some(1),
    ),
    ty(
        crate::cpp::va_list_abi_contract::GNUC_VA_LIST_TYPE_NAME,
        crate::cpp::va_list_abi_contract::VA_LIST_TYPE_NAME,
        None,
    ),
    // ===== 变参内建函数 (Eager + ABI 契约; va_arg 由 parser 特判, 不注入) =====
    va_ef("__builtin_va_start", Void, &[VaList], true, Some(Void), X86_64_ONLY),
    // C23 `<stdarg.h>` 把 `va_start(...)` 定义成 `__builtin_c23_va_start(__VA_ARGS__)`
    // (gcc/ginclude/stdarg.h:48), 且 `__has_builtin(__builtin_c23_va_start)` 必须为真
    // (gcc/testsuite/c-c++-common/cpp/has-builtin-4.c:13)。它是 `__builtin_va_start`
    // 的 C23 拼写, 语义与 ABI 契约完全相同, 所以签名照抄、不另立一张表。
    va_ef("__builtin_c23_va_start", Void, &[VaList], true, Some(Void), X86_64_ONLY),
    va_ef("__builtin_va_end", Void, &[VaList], false, Some(Void), X86_64_ONLY),
    va_ef("__builtin_va_copy", Void, &[VaList, VaList], false, None, X86_64_ONLY),
    ps("__builtin_va_arg", Void, &[VaList], true, X86_64_ONLY),
    // ===== GCC 语言级内建函数 (Eager) =====
    eff("__builtin_bswap16", UShort, &[UShort], Some(UInt), BuiltinFold::Bswap),
    eff("__builtin_bswap32", UInt, &[UInt], Some(UInt), BuiltinFold::Bswap),
    eff("__builtin_bswap64", ULong, &[ULong], Some(ULong), BuiltinFold::Bswap),
    ef("__builtin_bitreverse8", UChar, &[UChar], false, None),
    ef("__builtin_bitreverse16", UShort, &[UShort], false, None),
    ef("__builtin_bitreverse32", UInt, &[UInt], false, None),
    ef("__builtin_bitreverse64", ULong, &[ULong], false, None),
    ef("__builtin_rotateleft8", UChar, &[UChar, UChar], false, Some(UChar)),
    ef("__builtin_rotateleft16", UShort, &[UShort, UShort], false, Some(UShort)),
    ef("__builtin_rotateleft32", UInt, &[UInt, UInt], false, Some(UInt)),
    ef("__builtin_rotateleft64", ULong, &[ULong, ULong], false, Some(ULong)),
    ef("__builtin_rotateright8", UChar, &[UChar, UChar], false, Some(UChar)),
    ef("__builtin_rotateright16", UShort, &[UShort, UShort], false, Some(UShort)),
    ef("__builtin_rotateright32", UInt, &[UInt, UInt], false, Some(UInt)),
    ef("__builtin_rotateright64", ULong, &[ULong, ULong], false, Some(ULong)),
    eff("__builtin_clz", Int, &[UInt], Some(Int), BuiltinFold::Clz),
    eff("__builtin_clzl", Int, &[ULong], Some(Int), BuiltinFold::Clz),
    eff("__builtin_clzll", Int, &[ULong], Some(Int), BuiltinFold::Clz),
    eff("__builtin_ctz", Int, &[UInt], Some(Int), BuiltinFold::Ctz),
    eff("__builtin_ctzl", Int, &[ULong], Some(Int), BuiltinFold::Ctz),
    eff("__builtin_ctzll", Int, &[ULong], Some(Int), BuiltinFold::Ctz),
    eff("__builtin_ffs", Int, &[Int], Some(Int), BuiltinFold::Ffs),
    eff("__builtin_ffsl", Int, &[Long], Some(Int), BuiltinFold::Ffs),
    eff("__builtin_ffsll", Int, &[LongLong], Some(Int), BuiltinFold::Ffs),
    eff("__builtin_popcount", Int, &[UInt], Some(Int), BuiltinFold::Popcount),
    eff("__builtin_popcountl", Int, &[ULong], Some(Int), BuiltinFold::Popcount),
    eff("__builtin_popcountll", Int, &[ULongLong], Some(Int), BuiltinFold::Popcount),
    eff("__builtin_parity", Int, &[UInt], Some(Int), BuiltinFold::Parity),
    eff("__builtin_parityl", Int, &[ULong], Some(Int), BuiltinFold::Parity),
    eff("__builtin_parityll", Int, &[ULongLong], Some(Int), BuiltinFold::Parity),
    eff("__builtin_clrsb", Int, &[Int], Some(Int), BuiltinFold::Clrsb),
    eff("__builtin_clrsbl", Int, &[Long], Some(Int), BuiltinFold::Clrsb),
    eff("__builtin_clrsbll", Int, &[LongLong], Some(Int), BuiltinFold::Clrsb),
    ef("__builtin_bcmp", Int, &[VoidPtr, VoidPtr, ULong], false, None),
    ef("__builtin_bcopy", Void, &[VoidPtr, VoidPtr, ULong], false, None),
    ef("__builtin_bzero", Void, &[VoidPtr, ULong], false, None),
    ef("__builtin_mempcpy", VoidPtr, &[VoidPtr, VoidPtr, ULong], false, Some(VoidPtr)),
    ef("__builtin_stpcpy", CharPtr, &[CharPtr, CharPtr], false, Some(CharPtr)),
    // glibc `<string.h>` 在 C++ 且 `__OPTIMIZE__` 下提供带 `__asm` 的 inline 重载,
    // 体内直接调下面这些内建 (`string.h:107/250/281/335/366`). 它们必须**注入
    // 名字** (`Eager`) —— 只做 C 返回类型记账 (`cr`) 时 sema 查不到名字, 任何
    // 含 `<string.h>` 的 C++ TU 在 -O2 下都会在 inline 体内报
    // `undeclared identifier: __builtin_memchr` (libcpp 全部 TU 的首错).
    // 形参写 `const *` 是为同时接纳 glibc 的 const / 非 const 两个重载; 返回
    // `char *` 在 const 重载里由隐式限定转换补上 const ([conv.qual]).
    ef("__builtin_memchr", VoidPtr, &[ConstVoidPtr, Int, ULong], false, Some(VoidPtr)),
    ef("__builtin_strchr", CharPtr, &[ConstCharPtr, Int], false, Some(CharPtr)),
    ef("__builtin_strrchr", CharPtr, &[ConstCharPtr, Int], false, Some(CharPtr)),
    ef("__builtin_strstr", CharPtr, &[ConstCharPtr, ConstCharPtr], false, Some(CharPtr)),
    ef(
        "__builtin_strpbrk",
        CharPtr,
        &[ConstCharPtr, ConstCharPtr],
        false,
        Some(CharPtr),
    ),
    // `<strings.h>` 的 C++ inline 重载 (`index` / `rindex`) 走同样的内建。
    ef("__builtin_index", CharPtr, &[ConstCharPtr, Int], false, Some(CharPtr)),
    ef("__builtin_rindex", CharPtr, &[ConstCharPtr, Int], false, Some(CharPtr)),
    ef("__builtin_memcpy_inline", Int, &[VoidPtr, VoidPtr, ULong], false, None),
    ef("__builtin_memset_inline", Int, &[VoidPtr, Int, ULong], false, None),
    ef("__builtin_expect", Long, &[Long, Long], false, Some(Long)),
    ef("__builtin_expect_with_probability", Long, &[Long, Long, Double], false, None),
    ef("__builtin_unreachable", Void, &[], false, None),
    ef("__builtin_trap", Void, &[], false, None),
    ef("__builtin_abort", Void, &[], false, Some(Void)),
    ef("__builtin_debugtrap", Void, &[], false, None),
    ef("__builtin_prefetch", Void, &[VoidPtr], true, None),
    ef("__builtin_constant_p", Int, &[], true, None),
    ef("__builtin_object_size", Long, &[VoidPtr], true, Some(ULong)),
    ef("__builtin_dynamic_object_size", Long, &[VoidPtr], true, None),
    ef("__builtin_choose_expr", Long, &[], true, None),
    ef("__builtin_classify_type", Int, &[], true, None),
    ef("__builtin_types_compatible_p", Int, &[], true, None),
    ef("__builtin_is_constant_evaluated", Bool, &[], false, None),
    ef("__builtin_frame_address", VoidPtr, &[UInt], false, Some(VoidPtr)),
    ef("__builtin_dwarf_cfa", VoidPtr, &[], false, Some(VoidPtr)),
    ef("__builtin_return_address", VoidPtr, &[UInt], false, Some(VoidPtr)),
    ef("__builtin_extract_return_addr", VoidPtr, &[VoidPtr], false, None),
    ef("__builtin_fabs", Double, &[Double], false, None),
    ef("__builtin_fabsf", Float, &[Float], false, None),
    ef("__builtin_fabsl", LongDouble, &[LongDouble], false, None),
    // D166: `__builtin_fabsf128` (作用于 `__float128`) 未登记 → libstdc++ `std_abs.h`
    // 的 `inline constexpr __float128 abs(__float128) { return __builtin_fabsf128(x); }`
    // (errors.ii line 3360) 报 `undeclared identifier: __builtin_fabsf128`。sema 早已把
    // `__float128`/`_Float128` 按 `long double`(CxxType::Float{bits:80}) 建模 (见
    // `sema::extended_float_bits`: 后端无 128 位浮点运算, 只保证尺寸/布局与名字不报错),
    // 故本枚镜像 `__builtin_fabsl` 复用 `LongDouble` 签名——与被调用的 `__float128` 实参/返回
    // 是同一个 `Float{bits:80}`, 类型一致、可解析, 不新增 `BuiltinTy` 变体。
    ef("__builtin_fabsf128", LongDouble, &[LongDouble], false, None),
    ef("__builtin_sqrt", Double, &[Double], false, Some(Double)),
    ef("__builtin_sqrtf", Float, &[Float], false, Some(Float)),
    ef("__builtin_sqrtl", LongDouble, &[LongDouble], false, Some(LongDouble)),
    ef("__builtin_floor", Double, &[Double], false, Some(Double)),
    ef("__builtin_floorf", Float, &[Float], false, Some(Float)),
    ef("__builtin_floorl", LongDouble, &[LongDouble], false, Some(LongDouble)),
    ef("__builtin_ceil", Double, &[Double], false, Some(Double)),
    ef("__builtin_ceilf", Float, &[Float], false, Some(Float)),
    ef("__builtin_ceill", LongDouble, &[LongDouble], false, Some(LongDouble)),
    ef("__builtin_trunc", Double, &[Double], false, Some(Double)),
    ef("__builtin_truncf", Float, &[Float], false, Some(Float)),
    ef("__builtin_truncl", LongDouble, &[LongDouble], false, Some(LongDouble)),
    ef("__builtin_round", Double, &[Double], false, Some(Double)),
    ef("__builtin_roundf", Float, &[Float], false, Some(Float)),
    ef("__builtin_roundl", LongDouble, &[LongDouble], false, Some(LongDouble)),
    ef("__builtin_pow", Double, &[Double, Double], false, Some(Double)),
    ef("__builtin_powf", Float, &[Float, Float], false, Some(Double)),
    ef("__builtin_powl", LongDouble, &[LongDouble, LongDouble], false, Some(LongDouble)),
    ef("__builtin_fmin", Double, &[Double, Double], false, Some(Double)),
    ef("__builtin_fminf", Float, &[Float, Float], false, Some(Float)),
    ef(
        "__builtin_fminl",
        LongDouble,
        &[LongDouble, LongDouble],
        false,
        Some(LongDouble),
    ),
    ef("__builtin_fmax", Double, &[Double, Double], false, Some(Double)),
    ef("__builtin_fmaxf", Float, &[Float, Float], false, Some(Float)),
    ef(
        "__builtin_fmaxl",
        LongDouble,
        &[LongDouble, LongDouble],
        false,
        Some(LongDouble),
    ),
    ef("__builtin_copysign", Double, &[Double, Double], false, Some(Double)),
    ef("__builtin_copysignf", Float, &[Float, Float], false, Some(Float)),
    ef(
        "__builtin_copysignl",
        LongDouble,
        &[LongDouble, LongDouble],
        false,
        Some(LongDouble),
    ),
    ef("__builtin_fma", Double, &[Double, Double, Double], false, Some(Double)),
    ef("__builtin_fmaf", Float, &[Float, Float, Float], false, Some(Float)),
    ef(
        "__builtin_fmal",
        LongDouble,
        &[LongDouble, LongDouble, LongDouble],
        false,
        Some(LongDouble),
    ),
    ef("__builtin_signbit", Int, &[Double], false, None),
    ef("__builtin_signbitf", Int, &[Float], false, None),
    ef("__builtin_signbitl", Int, &[LongDouble], false, None),
    ef("__builtin_isnan", Int, &[Double], false, None),
    ef("__builtin_isfinite", Int, &[Double], false, None),
    ef("__builtin_isinf", Int, &[Double], false, None),
    ef("__builtin_add_overflow", Bool, &[], true, Some(Int)),
    ef("__builtin_sub_overflow", Bool, &[], true, Some(Int)),
    ef("__builtin_mul_overflow", Bool, &[], true, Some(Int)),
    eff("__builtin_abs", Int, &[Int], Some(Int), BuiltinFold::Abs),
    eff("__builtin_labs", Long, &[Long], Some(Int), BuiltinFold::Abs),
    eff("__builtin_llabs", LongLong, &[LongLong], Some(Int), BuiltinFold::Abs),
    // ===== C 前端表达式返回类型记账 (CAccounting: 不进 C++ 管线) =====
    cr("__builtin___clear_cache", Void),
    cr("__builtin___snprintf_chk", Int),
    // GCC 栈分配内建 `__builtin_alloca(n)` (libcpp system.h 把 `alloca` 映射到它)。
    // 用 `ef` 而非 `cr`: Eager 前导把声明拼进**每个** native TU, 使 C++ native
    // 路径的 sema 名字查找能解析它 (`cr` 只服务 C 前端返回类型记账, 不注入名字);
    // `c_result=Some(VoidPtr)` 保留 C 侧宽度记账不变。真实分配由后端 `gen_builtin`
    // 内联 `sub rsp` 完成 (glibc 不导出 alloca 符号, 故不能转发 `call alloca`)。
    ef("__builtin_alloca", VoidPtr, &[ULong], false, Some(VoidPtr)),
    cr("__builtin_clear_padding", Void),
    // `f`/`l` 后缀就是返回宽度（`libm_builtins::result_type` 同源）：`__builtin_expf`
    // 记成 Double 会让 C 前端把 xmm0 里的 f32 当 f64 读，浮点结果静默变形。
    cr("__builtin_exp", Double),
    cr("__builtin_expf", Float),
    cr("__builtin_expl", LongDouble),
    cr("__builtin_fmodf", Float),
    cr("__builtin_fmodl", LongDouble),
    cr("__builtin_fprintf", Int),
    cr("__builtin_ilogb", Int),
    cr("__builtin_ilogbf", Int),
    cr("__builtin_ilogbl", Int),
    cr("__builtin_iseqsig", Int),
    cr("__builtin_iseqsigf", Int),
    cr("__builtin_iseqsigl", Int),
    cr("__builtin_log", Double),
    cr("__builtin_logf", Float),
    cr("__builtin_logl", LongDouble),
    cr("__builtin_memcmp", Int),
    cr("__builtin_memcmp_eq", Int),
    cr("__builtin_memcpy", VoidPtr),
    cr("__builtin_memmove", VoidPtr),
    cr("__builtin_memset", VoidPtr),
    cr("__builtin_modf", Double),
    cr("__builtin_modff", Float),
    cr("__builtin_modfl", LongDouble),
    cr("__builtin_mul_overflow_p", Int),
    cr("__builtin_printf", Int),
    cr("__builtin_setjmp", Int),
    cr("__builtin_sin", Double),
    cr("__builtin_sinf", Float),
    cr("__builtin_sinl", LongDouble),
    cr("__builtin_snprintf", Int),
    cr("__builtin_sprintf", Int),
    cr("__builtin_stack_restore", VoidPtr),
    cr("__builtin_stack_save", VoidPtr),
    cr("__builtin_stpncpy", CharPtr),
    cr("__builtin_strcpy", CharPtr),
    cr("__builtin_strdup", CharPtr),
    cr("__builtin_strlen", ULong),
    cr("__builtin_strncasecmp", Int),
    cr("__builtin_strncat", CharPtr),
    cr("__builtin_strncmp", Int),
    cr("__builtin_strncpy", CharPtr),
    cr("__builtin_strndup", CharPtr),
    cr("__builtin_va_arg_pack", Int),
    cr("__builtin_vsnprintf", Int),
    // ===== 内置 libc 函数 (OnDemand: 名字查找失败时才登记) =====
    // 形参 `const` 逐位照 libc 原型写：`D488` 的指针判据读 `to_cv`，把
    // `strlen (const char *)` 写成 `char *` 会把合法调用问成剥 cv（假拒）。
    od("memcpy", VoidPtr, &[VoidPtr, ConstVoidPtr, ULong]),
    od("memmove", VoidPtr, &[VoidPtr, ConstVoidPtr, ULong]),
    od("memset", VoidPtr, &[VoidPtr, Int, ULong]),
    od("bzero", Void, &[VoidPtr, ULong]),
    od("bcopy", Void, &[ConstVoidPtr, VoidPtr, ULong]),
    od("memcmp", Int, &[ConstVoidPtr, ConstVoidPtr, ULong]),
    od("memchr", VoidPtr, &[ConstVoidPtr, Int, ULong]),
    od("memrchr", VoidPtr, &[ConstVoidPtr, Int, ULong]),
    od("rawmemchr", VoidPtr, &[ConstVoidPtr, Int]),
    od("wmemcpy", WCharPtr, &[WCharPtr, ConstWCharPtr, ULong]),
    od("wmemmove", WCharPtr, &[WCharPtr, ConstWCharPtr, ULong]),
    od("wmemset", WCharPtr, &[WCharPtr, Int, ULong]),
    od("wmemcmp", Int, &[ConstWCharPtr, ConstWCharPtr, ULong]),
    od("strlen", ULong, &[ConstCharPtr]),
    od("strnlen", ULong, &[ConstCharPtr, ULong]),
    od("strcpy", CharPtr, &[CharPtr, ConstCharPtr]),
    od("strncpy", CharPtr, &[CharPtr, ConstCharPtr, ULong]),
    od("stpcpy", CharPtr, &[CharPtr, ConstCharPtr]),
    od("stpncpy", CharPtr, &[CharPtr, ConstCharPtr, ULong]),
    od("strcat", CharPtr, &[CharPtr, ConstCharPtr]),
    od("strncat", CharPtr, &[CharPtr, ConstCharPtr, ULong]),
    od("strcmp", Int, &[ConstCharPtr, ConstCharPtr]),
    od("strncmp", Int, &[ConstCharPtr, ConstCharPtr, ULong]),
    od("strcoll", Int, &[ConstCharPtr, ConstCharPtr]),
    // 这几个在 C++ 里是重载对（`char *` / `const char *`）；单声明取 `const char *`
    // 入口后，两种实参都交得进去，返回值交进 `char *` 时也仍是既有的口径。
    od("strchr", CharPtr, &[ConstCharPtr, Int]),
    od("strrchr", CharPtr, &[ConstCharPtr, Int]),
    od("strchrnul", CharPtr, &[ConstCharPtr, Int]),
    od("strstr", CharPtr, &[ConstCharPtr, ConstCharPtr]),
    od("strpbrk", CharPtr, &[ConstCharPtr, ConstCharPtr]),
    od("strdup", CharPtr, &[ConstCharPtr]),
    od("strndup", CharPtr, &[ConstCharPtr, ULong]),
    od("index", CharPtr, &[ConstCharPtr, Int]),
    od("rindex", CharPtr, &[ConstCharPtr, Int]),
    od("malloc", VoidPtr, &[ULong]),
    // `alloca` 本身也是 libc 符号 (glibc 提供 `alloca`)：on-demand 登记以便
    // 源码直接调用 `alloca(n)` 时能解析 (与 `__builtin_alloca` 后端拦截正交的普通声明路径)。
    od("alloca", VoidPtr, &[ULong]),
    od("calloc", VoidPtr, &[ULong, ULong]),
    od("realloc", VoidPtr, &[VoidPtr, ULong]),
    od("free", Void, &[VoidPtr]),
    od("aligned_alloc", VoidPtr, &[ULong, ULong]),
    od("abort", Void, &[]),
    od("exit", Void, &[Int]),
    // ===== C 前端表达式返回类型记账 (CAccounting: 不进 C++ 管线) =====

    // ===== 内置 libc 函数 (OnDemand: 名字查找失败时才登记) =====
];

/// C 前端 `call_result_type` 的宽度记账与结构化签名**不一致**的条目 —— 唯一登记处。
///
/// 这些条目在 C++ 侧按 `signature` 渲染原型 (GCC 文档签名), 在 C 侧却按另一套类型
/// 记账。差异来自后端拦截序列的实际交付宽度, 不是前端可单方面修正的: 若现在把 C 侧
/// 对齐到真签名, `tests/fixtures/c/*` 的宽度截断路径会跟着变 (「零回归」是硬约束)。
/// 因此 Step 6 把差异**显式化成数据** (原先是 `src/parser.rs` 里的散装 match), 并由
/// [`tests::divergences_are_all_reasoned_and_still_needed`] 钉死「每条有理由、且确实
/// 与签名不一致」—— 后端对齐后即可删除对应条目, 表不会重新长出第二套真源。
pub const C_RESULT_DIVERGENCES: &[(&str, &str)] = &[
    (
        "__builtin_bswap16",
        "C 侧按 unsigned int 记账: x86_64 拦截序列把结果留在 32 位寄存器, 收窄到 16 位会改截断路径",
    ),
    (
        "__builtin_object_size",
        "C 侧按 unsigned long 记账 (size_t), C++ 原型照 GCC 文档写 long",
    ),
    (
        "__builtin_powf",
        "C 侧按 double 记账: 该分支是历史 lump, 与 math_builtin_libm 夹具的现有数值路径绑定",
    ),
    (
        "__builtin_add_overflow",
        "C 侧按 int 记账: 后端把布尔结果发在 32 位寄存器, 收窄成 Type::Bool 会改赋值路径",
    ),
    ("__builtin_sub_overflow", "C 侧按 int 记账, 同 __builtin_add_overflow"),
    ("__builtin_mul_overflow", "C 侧按 int 记账, 同 __builtin_add_overflow"),
    (
        "__builtin_labs",
        "C 侧按 int 记账: 与 builtins_misc 夹具的现有宽度一致, 对齐到 long 需同时验后端",
    ),
    ("__builtin_llabs", "C 侧按 int 记账, 同 __builtin_labs"),
];

/// 按名字查表 (全分区)。
pub fn lookup(name: &str) -> Option<&'static BuiltinSymbol> {
    // 表 <200 条且线性扫, 只在名字查找失败的路径上被调用, 不建索引。
    BUILTIN_SYMBOLS.iter().find(|s| s.name == name)
}

/// `D3`: 折叠时按哪个宽度做截断。`Long`/`ULong` 是 LP64/ILP32 那一问 —— 规则只有这一处，
/// C 侧常量求值不再自己按名字判宽度。
impl BuiltinTy {
    /// 该类型在编译期折叠里占的位数；非整数（含指针/浮点/`Void`）交回 `None`。
    pub const fn const_fold_bits(self) -> Option<u32> {
        let long_bits = if cfg!(target_pointer_width = "64") { 64 } else { 32 };
        match self {
            BuiltinTy::Bool | BuiltinTy::Char | BuiltinTy::SChar | BuiltinTy::UChar => Some(8),
            BuiltinTy::Short | BuiltinTy::UShort => Some(16),
            BuiltinTy::Int | BuiltinTy::UInt => Some(32),
            BuiltinTy::Long | BuiltinTy::ULong => Some(long_bits),
            BuiltinTy::LongLong | BuiltinTy::ULongLong => Some(64),
            _ => None,
        }
    }
}

/// `D3`: 「这一枚内置函数在编译期能折成哪种运算、按几位折」那一问的**唯一**出口。
/// 名字、元数、宽度全部来自本表：条目把 `fold` 记上、第一个参数的类型给出宽度。
pub fn const_fold(name: &str) -> Option<(BuiltinFold, u32)> {
    let entry = lookup(name)?;
    let fold = entry.fold?;
    let BuiltinSignature::Func {
        params, variadic, ..
    } = entry.signature
    else {
        return None;
    };
    if variadic || params.len() != 1 {
        return None;
    }
    let bits = params[0].const_fold_bits()?;
    Some((fold, bits))
}

/// 按名字查 **OnDemand** 分区的内置 libc 函数签名。
///
/// 必须只覆盖 OnDemand: 若把 `__builtin_*` 也返回, sema 的「查找失败才登记」会把
/// 本该由前导/后端拦截处理的符号当成普通库函数登记, 静默改变名字查找结果。
pub fn lookup_on_demand(name: &str) -> Option<&'static BuiltinSymbol> {
    BUILTIN_SYMBOLS
        .iter()
        .find(|s| s.injection == Injection::OnDemand && s.name == name)
}

/// OnDemand 分区的 [`BuiltinFunc`] 视图 (供 `builtins.rs` 的兼容 API 使用)。
///
/// 视图由表**派生**, 不是第二份数据: 表里只有一个字面量。
pub fn on_demand_funcs() -> &'static [BuiltinFunc] {
    static VIEW: std::sync::OnceLock<Vec<BuiltinFunc>> = std::sync::OnceLock::new();
    VIEW.get_or_init(|| {
        BUILTIN_SYMBOLS
            .iter()
            .filter(|s| s.injection == Injection::OnDemand)
            .filter_map(|s| match s.signature {
                BuiltinSignature::Func {
                    ret,
                    params,
                    variadic,
                } => Some(BuiltinFunc {
                    name: s.name,
                    ret,
                    params,
                    variadic,
                }),
                _ => None,
            })
            .collect()
    })
}

/// Eager 分区的全部条目, 按表内顺序 (顺序 = 前导声明顺序 = 符号 id 分配顺序,
/// 因此新增/删除条目必须显式考虑它 —— 这正是 D4 要建模的东西)。
pub fn eager_entries() -> Vec<&'static BuiltinSymbol> {
    BUILTIN_SYMBOLS
        .iter()
        .filter(|s| s.injection == Injection::Eager)
        .collect()
}

/// Eager 分区里的函数名字 (与 [`VA_BUILTIN_FUNCS`] 一起构成后端拦截校验的范围)。
pub fn eager_func_names() -> Vec<&'static str> {
    eager_entries()
        .into_iter()
        .filter(|s| s.kind == BuiltinKind::Func)
        .map(|s| s.name)
        .collect()
}

/// 携带 ABI 契约的条目 (`kind == Func` 部分即变参内建族)。
pub fn abi_contract_names() -> Vec<&'static str> {
    BUILTIN_SYMBOLS
        .iter()
        .filter(|s| s.abi_contract)
        .map(|s| s.name)
        .collect()
}

/// C 前端 `call_result_type`: 该内建调用的结果类型; `None` = 不特殊处理。
pub fn c_call_result_type(name: &str) -> Option<crate::ast::Type> {
    let sym = lookup(name)?;
    sym.c_result.and_then(|t| t.to_c())
}

/// `__has_builtin` 的判据: 表里有条目 (除 OnDemand 的普通 libc 名), 或只在
/// 名字层面被识别 (`C_NAME_ONLY_BUILTINS`)。
///
/// `__builtin_` 前缀是**必须**的一半: 表里同时登记了 `va_list` 的别名与结构体名
/// (`__gnuc_va_list` / `__dcc_sysv_va_list`), 它们是类型而不是内建函数名 —— C 前端
/// 原先的 `matches!` 名单也不含它们, 去掉前缀就等于顺手放宽 `__has_builtin` 的语义。
/// 未登记的名字 (含未知 `__builtin_*`) 一律答 0, 与合一前一致。
pub fn is_gcc_builtin_name(name: &str) -> bool {
    match lookup(name) {
        Some(s) => s.injection != Injection::OnDemand && name.starts_with("__builtin_"),
        None => C_NAME_ONLY_BUILTINS.contains(&name),
    }
}

/// 该内建的实参里有几个**类型** (C/C++ 前端据此走语法特判)。
pub fn type_arg_arity(name: &str) -> Option<usize> {
    TYPE_ARG_BUILTINS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, k)| *k)
}

/// 前端特判判据: 该内建是「先表达式实参、后 `k` 个类型实参」的形状。
pub fn takes_type_args(name: &str, k: usize) -> bool {
    type_arg_arity(name) == Some(k)
}

/// 由 Eager 分区渲染出的前导源文本 —— `builtin_decls_prelude::prelude_source()`
/// 的唯一内容来源 (Step 6 完成判据: 不再有手写原型文本)。
pub fn render_eager_decls() -> String {
    let mut s = String::new();
    for sym in eager_entries() {
        match sym.signature {
            BuiltinSignature::AbiStruct => {
                // 结构体形状 (字段名 + 偏移) 由 ABI 契约模块给出, 表只负责「它是条目」
                s.push_str(&crate::cpp::va_list_abi_contract::render_struct_text(sym.name));
            },
            BuiltinSignature::TypeAlias { target, array_len } => {
                s.push_str("typedef ");
                s.push_str(target);
                match array_len {
                    Some(n) => s.push_str(&format!(" {}[{}];\n", sym.name, n)),
                    None => s.push_str(&format!(" {};\n", sym.name)),
                }
            },
            BuiltinSignature::Func {
                ret,
                params,
                variadic,
            } => {
                s.push_str(ret.c_text());
                s.push(' ');
                s.push_str(sym.name);
                s.push_str(" (");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    s.push_str(p.c_text());
                }
                if variadic {
                    if !params.is_empty() {
                        s.push_str(", ");
                    }
                    s.push_str("...");
                }
                s.push_str(");\n");
            },
            // 结构性非法: Eager 条目必须能渲染成声明, 由 table_violations 拦下
            BuiltinSignature::RetOnly { .. } => {
                debug_assert!(false, "Eager 条目 {0} 的签名是 RetOnly, 无法渲染", sym.name);
            },
        }
    }
    s
}

/// 表的**结构校验** (Step 6 要求): 返回全部违规条目, 空 = 通过。
///
/// 不变量:
///  1. 每条都有非空合法名字、`kind`、`injection`、非空且去重的 `targets`;
///  2. `kind` 与 `signature` 形态互相吻合 (`Type` ↔ `TypeAlias`/`AbiStruct`,
///     `Func` ↔ `Func`/`RetOnly`);
///  3. `abi_contract = true` 的条目必须在 `va_list_abi_contract` 里有形状记录
///     (结构体条目按名字查, 函数条目按 `targets` 查 per-arch 支持) —— 不许静默漏;
///  4. `c_result` 与签名返回类型不一致的条目必须在 [`C_RESULT_DIVERGENCES`] 里有理由;
///  5. `CAccounting` 条目的 `c_result` 必须等于其 `RetOnly` 返回类型, `OnDemand`
///     条目不得参与 C 宽度记账。
pub fn table_violations() -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for s in BUILTIN_SYMBOLS {
        if s.name.is_empty() || !is_plain_identifier(s.name) {
            v.push(format!("{0}: 名字为空或不是合法标识符", s.name));
        }
        if seen.contains(&s.name) {
            v.push(format!("{}: 名字在表里重复出现", s.name));
        }
        seen.push(s.name);
        if s.targets.is_empty() {
            v.push(format!("{}: targets 为空 (没有任何目标会注入该符号)", s.name));
        }
        let mut t = s.targets.to_vec();
        t.sort_by_key(|a| format!("{:?}", a));
        t.dedup();
        if t.len() != s.targets.len() {
            v.push(format!("{}: targets 有重复项", s.name));
        }
        let sig_matches_kind = matches!(
            (&s.kind, &s.signature),
            (BuiltinKind::Type, BuiltinSignature::TypeAlias { .. })
                | (BuiltinKind::Type, BuiltinSignature::AbiStruct)
                | (BuiltinKind::Func, BuiltinSignature::Func { .. })
                | (BuiltinKind::Func, BuiltinSignature::RetOnly { .. })
        );
        if !sig_matches_kind {
            v.push(format!("{0}: kind={1:?} 与签名形态 {2:?} 不吻合", s.name, s.kind, s.signature));
        }
        if s.abi_contract && crate::cpp::va_list_abi_contract::shape_for_symbol(s.name).is_none() {
            v.push(format!(
                "{0}: abi_contract=true 但 va_list_abi_contract 里没有对应的形状记录",
                s.name
            ));
        }
        if !s.abi_contract
            && s.injection == Injection::Eager
            && matches!(s.signature, BuiltinSignature::RetOnly { .. })
        {
            v.push(format!("{}: Eager 条目必须有可渲染的函数原型", s.name));
        }
        match (s.kind, s.c_result) {
            (BuiltinKind::Func, Some(cr)) => {
                if let Some(ret) = func_ret_of(&s.signature) {
                    if ret != cr {
                        match C_RESULT_DIVERGENCES.iter().find(|(n, _)| *n == s.name) {
                            Some((_, why)) if !why.is_empty() => {},
                            Some(_) => v.push(format!(
                                "{0}: c_result 与签名不一致, 登记的理由却是空",
                                s.name
                            )),
                            None => v.push(format!(
                                "{0}: c_result={1:?} 与结构化签名的返回类型 {2:?} 不一致, \
                                 且未在 C_RESULT_DIVERGENCES 登记理由",
                                s.name, cr, ret
                            )),
                        }
                    }
                }
            },
            (BuiltinKind::Func, None) => {},
            (BuiltinKind::Type, Some(_)) => {
                v.push(format!("{}: 类型条目不该有 c_result", s.name));
            },
            (BuiltinKind::Type, None) => {},
        }
        if s.injection == Injection::OnDemand && s.c_result.is_some() {
            v.push(format!("{}: OnDemand (普通 libc) 条目不参与 C 宽度记账", s.name));
        }
        if s.injection == Injection::CAccounting {
            let want = match s.signature {
                BuiltinSignature::RetOnly { ret } => Some(ret),
                _ => None,
            };
            if s.c_result != want || want.is_none() {
                v.push(format!("{}: CAccounting 条目必须是 RetOnly 且与 c_result 一致", s.name));
            }
        }
    }
    v
}

/// 结构化签名的返回类型 (非函数条目返回 None)。
fn func_ret_of(sig: &BuiltinSignature) -> Option<BuiltinTy> {
    match sig {
        BuiltinSignature::Func { ret, .. } => Some(*ret),
        BuiltinSignature::RetOnly { ret } => Some(*ret),
        _ => None,
    }
}

/// 名字是否是纯 `[A-Za-z_][A-Za-z0-9_]*` 标识符。
fn is_plain_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_alphabetic() => {},
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `D3` 的形状件 + 判据件: 编译期折叠的**名字 / 元数 / 宽度**只在本表一处。
    ///  * 每一条登记了 `fold` 的条目都必须经 `const_fold` 问得到，且宽度就是第一个参数的宽度
    ///    （「条目写了 fold 但签名不是单参数整数」会当场红 —— 那正是静默按 32 位折 64 位的形状）。
    ///  * 折叠的种类恰好七种、条目恰好二十一枚（增删折叠内建必须同时改判据，不许只改一处）。
    ///  * C 侧求值端**一个字面量名字都不许出现**，且只经一座 `const_fold` 问 —— 这就是 D2/D4
    ///    立的「物理删除名单 + 派生 + 穷尽断言」三步里的第一步。
    #[test]
    fn d3_const_fold_knowledge_lives_only_in_the_table() {
        let mut folded = 0usize;
        let mut kinds = std::collections::BTreeSet::new();
        for entry in BUILTIN_SYMBOLS {
            let Some(fold) = entry.fold else { continue };
            folded += 1;
            kinds.insert(fold);
            let (asked, bits) = const_fold(entry.name)
                .unwrap_or_else(|| panic!("D3: 条目 {} 登记了 fold 却问不到", entry.name));
            assert_eq!(asked, fold, "D3: {} 的折叠种类必须与条目一致", entry.name);
            let BuiltinSignature::Func {
                params, variadic, ..
            } = entry.signature
            else {
                panic!("D3: {} 登记了 fold 却不是函数签名", entry.name);
            };
            assert!(!variadic && params.len() == 1, "D3: {} 的元数必须是 1 且非变参", entry.name);
            assert_eq!(
                Some(bits),
                params[0].const_fold_bits(),
                "D3: {} 的宽度只能来自第一个参数，不许另算",
                entry.name
            );
        }
        assert_eq!(folded, 24, "D3: 可折叠条目应恰好 24 枚, 实得 {}", folded);
        assert_eq!(kinds.len(), 8, "D3: 折叠种类应恰好 8 种, 实得 {}", kinds.len());
        // 元数不符时不得凭空折叠（`const_fold` 交回 None ⇒ 求值端原样不当常量）。
        assert!(const_fold("__builtin_va_start").is_none(), "D3: 变参/非折叠条目不许有折叠种类");
        assert!(const_fold("__builtin_strlen").is_none(), "D3: 表里没有的名字不许折叠");

        let cfe = crate::const_eval::CONST_EVAL_SOURCE;
        let code = cfe.split("\n#[cfg(test)]\nmod tests").next().unwrap_or(cfe);
        assert_eq!(
            code.matches(concat!("\"", "__builtin_")).count(),
            0,
            "D3: C 侧求值端不许再列内置函数名字面量（那是第三套知识本体）"
        );
        // 两座入口（编译期常量求值 / 前端见到字面量实参）共问同一座表，运算本体只有一份。
        assert_eq!(
            code.matches(concat!("const_fold(", "name)")).count(),
            2,
            "D3: 折叠那一问在 C 侧只许两座入口，且都问表"
        );
        assert_eq!(
            code.matches(concat!("fn apply_", "fold(")).count(),
            1,
            "D3: 折叠算术只许一份实现"
        );
        // C **前端**同样不再按名字列算术: 旧这里有 abs / bswap / popcount 三段字面量名单，
        // 其中 `__builtin_bswap16` 把 16 位的量交给 `u64::swap_bytes` ⇒ 实测交出
        // `0x3412_0000_0000_0000` 而 g++ 是 `13330`（静默错值）。
        let parser = crate::parser::PARSER_SOURCE;
        let pcode = parser.split("\n#[cfg(test)]").next().unwrap_or(parser);
        // 前端不许留任何折叠**算术** —— 宽度算错就是静默错值，实测 `__builtin_bswap16 (0x1234)`
        // 交出 `0x3412_0000_0000_0000` 而 g++ 是 `13330`。
        for arith in [
            "swap_bytes()",
            "count_ones()",
            "wrapping_abs()",
            "trailing_zeros()",
            "leading_zeros()",
        ] {
            assert_eq!(
                pcode.matches(arith).count(),
                0,
                "D3: C 前端不许自己算折叠（`{arith}` 那一枚是宽度错值的来源）"
            );
        }
        // 三处**调用点**、同一个实现: 字面量实参那一档, 以及 `parse_aligned_expr`
        // 里 clz/ctz 与 ilog2 两处 —— 它们过去各自按宽度抄一份位运算, 现在统一
        // 问这张表 (宽度语义只有一源)。
        assert_eq!(
            pcode.matches(concat!("fold_int_intr", "insic(")).count(),
            3,
            "D3: 折叠只许经同一个表驱动入口 (字面量档 + 对齐求值的两处)"
        );
        // `D629`: 折出来的字面量的**类型**也取自同一张表（两处：`call_result_type` 与折叠那一格），
        // 硬写 `int_t()` 会把 64 位的折叠结果降成 32 位再参与比较。
        assert_eq!(
            pcode.matches(concat!("c_call_result_", "type(")).count(),
            2,
            "D629: 折叠结果的类型只许问那张表，且使用点是两处"
        );
    }

    #[test]
    fn table_is_structurally_valid() {
        let v = table_violations();
        assert!(v.is_empty(), "内置符号表结构校验失败 ({} 条):\n{}", v.len(), v.join("\n"));
    }

    #[test]
    fn names_are_unique() {
        let mut seen: Vec<&str> = Vec::new();
        for s in BUILTIN_SYMBOLS {
            assert!(!seen.contains(&s.name), "duplicate builtin entry: {}", s.name);
            seen.push(s.name);
        }
    }

    #[test]
    fn divergences_are_all_reasoned_and_still_needed() {
        for (name, why) in C_RESULT_DIVERGENCES {
            assert!(!why.is_empty(), "{name}: 偏离登记必须有理由");
            let s = lookup(name)
                .unwrap_or_else(|| panic!("{name}: 偏离登记的名字不在表里, 必须删除该条"));
            let cr = s
                .c_result
                .unwrap_or_else(|| panic!("{name}: 表条目已不参与 C 记账, 偏离登记必须删除"));
            let ret = match s.signature {
                BuiltinSignature::Func { ret, .. } | BuiltinSignature::RetOnly { ret } => ret,
                ref other => panic!("{name}: 签名形态 {other:?} 不该有偏离登记"),
            };
            assert_ne!(
                cr, ret,
                "{name}: c_result={cr:?} 与签名 {ret:?} 已相同 —— 后端已对齐, 该偏离登记必须删除"
            );
        }
        // 反向: 表里所有「c_result 与签名不同」的条目都必须登记在此
        let unregistered: Vec<&str> = BUILTIN_SYMBOLS
            .iter()
            .filter(|s| {
                if let (Some(cr), Some(ret)) = (
                    s.c_result,
                    match s.signature {
                        BuiltinSignature::Func { ret, .. } => Some(ret),
                        _ => None,
                    },
                ) {
                    cr != ret
                } else {
                    false
                }
            })
            .filter(|s| !C_RESULT_DIVERGENCES.iter().any(|(n, _)| *n == s.name))
            .map(|s| s.name)
            .collect();
        assert!(
            unregistered.is_empty(),
            "以下条目的 C 记账与签名不一致却没有登记理由: {unregistered:?}"
        );
    }

    #[test]
    fn abi_contract_entries_have_shapes() {
        let missing: Vec<&str> = abi_contract_names()
            .into_iter()
            .filter(|n| crate::cpp::va_list_abi_contract::shape_for_symbol(n).is_none())
            .collect();
        assert!(
            missing.is_empty(),
            "abi_contract=true 的条目缺少 per-arch 形状记录: {missing:?}"
        );
    }

    #[test]
    fn va_builtin_family_is_exactly_the_contract_entries() {
        let mut from_table: Vec<&str> = BUILTIN_SYMBOLS
            .iter()
            .filter(|s| s.abi_contract && s.kind == BuiltinKind::Func)
            .map(|s| s.name)
            .collect();
        from_table.sort();
        let mut expect: Vec<&str> = VA_BUILTIN_FUNCS.to_vec();
        expect.sort();
        assert_eq!(from_table, expect, "变参内建族与 VA_BUILTIN_FUNCS 名单分叉");
    }

    #[test]
    fn type_arg_builtins_are_in_the_table() {
        for (name, arity) in TYPE_ARG_BUILTINS {
            assert!(lookup(name).is_some(), "{name} 不在表里, 类型实参特判名单已漂移");
            assert_eq!(type_arg_arity(name), Some(*arity));
        }
    }

    #[test]
    fn renderer_emits_every_eager_func_with_its_own_signature() {
        let src = render_eager_decls();
        for s in eager_entries() {
            match s.signature {
                BuiltinSignature::Func {
                    ret,
                    params,
                    variadic,
                } => {
                    let mut want = String::from(ret.c_text());
                    want.push(' ');
                    want.push_str(s.name);
                    want.push_str(" (");
                    let ps: Vec<&str> = params.iter().map(|p| p.c_text()).collect();
                    want.push_str(&ps.join(", "));
                    if variadic {
                        if !ps.is_empty() {
                            want.push_str(", ");
                        }
                        want.push_str("...");
                    }
                    want.push_str(");");
                    assert!(src.contains(&want), "渲染结果里没有 {want}");
                },
                BuiltinSignature::TypeAlias { target, .. } => {
                    assert!(src.contains(target), "{0} 的别名目标 {1} 未出现", s.name, target);
                },
                BuiltinSignature::AbiStruct => {
                    assert!(
                        src.contains(&format!("struct {0}", s.name)),
                        "前导缺少 ABI 结构体 {0}",
                        s.name
                    );
                },
                BuiltinSignature::RetOnly { .. } => unreachable!(),
            }
        }
    }

    #[test]
    fn c_accounting_covers_the_builtins_c_parser_knows() {
        // C 前端可见集合 = 表里 c_result=Some 的条目; 这里钉死几条最有代表性的宽度
        for (name, want) in [
            ("__builtin_sqrtf", Float),
            ("__builtin_fmal", LongDouble),
            ("__builtin_bswap16", UInt),
            ("__builtin_object_size", ULong),
            ("__builtin_stpcpy", CharPtr),
            ("__builtin_strlen", ULong),
        ] {
            let ty = c_call_result_type(name).unwrap_or_else(|| panic!("{name} 无 C 记账"));
            assert_eq!(ty, want.to_c().unwrap(), "{name} 的 C 记账与表不一致");
        }
        // 表里有、但 C 前端从不特殊处理的名字必须继续返回 None (否则隐式声明的
        // 返回类型会从 int 平移成表里的类型, 那是行为变更而不是合一)
        for name in [
            "__builtin_bitreverse8",
            "__builtin_memcpy_inline",
            "__builtin_prefetch",
        ] {
            assert!(lookup(name).is_some(), "{name} 应仍在表里");
        }
    }

    #[test]
    fn has_builtin_covers_the_table() {
        for s in BUILTIN_SYMBOLS {
            if s.injection == Injection::OnDemand || s.kind == BuiltinKind::Type {
                continue;
            }
            assert!(is_gcc_builtin_name(s.name), "{} 应从内置符号表可查", s.name);
        }
        assert!(!is_gcc_builtin_name("__builtin_definitely_not_a_thing"));
        assert!(!is_gcc_builtin_name("memcpy"));
        assert!(is_gcc_builtin_name("__sync_fetch_and_add"), "__sync_* 名单必须保留");
    }

    /// `__has_builtin` 的**另一半**判据 (D3: C 侧名单合一后不得顺手放宽):
    /// 表里的 `va_list` 别名与结构体名不是「内建函数名」, 必须继续答 0;
    /// 未登记的名字 (含未知 `__builtin_*`) 也答 0 —— 与合一前的 `matches!` 名单一致。
    #[test]
    fn has_builtin_does_not_leak_type_names_or_unknown_names() {
        use crate::cpp::va_list_abi_contract as va;
        assert!(
            is_gcc_builtin_name(va::VA_LIST_TYPE_NAME),
            "{0} 必须仍被识别",
            va::VA_LIST_TYPE_NAME
        );
        assert!(!is_gcc_builtin_name(va::GNUC_VA_LIST_TYPE_NAME), "类型别名不是内建函数名");
        assert!(!is_gcc_builtin_name(va::VA_LIST_STRUCT_NAME), "ABI 结构体名不是内建函数名");
        assert!(!is_gcc_builtin_name("__builtin_totally_unknown_xyz"));
        assert!(!is_gcc_builtin_name("malloc"), "OnDemand 的普通 libc 名不是内建");
    }

    /// 答案集合的规模钉 (合一前 = C 侧名单 266 个名字): 表新增/删除条目会改变
    /// `__has_builtin` 的语义, 必须显式改这个数字并说明理由, 不许静默发生。
    #[test]
    fn has_builtin_answer_set_size_is_pinned() {
        let mut answered: Vec<&str> = BUILTIN_SYMBOLS
            .iter()
            .filter(|s| s.injection != Injection::OnDemand && s.name.starts_with("__builtin_"))
            .map(|s| s.name)
            .chain(C_NAME_ONLY_BUILTINS.iter().copied())
            .collect();
        answered.sort_unstable();
        answered.dedup();
        for n in &answered {
            assert!(is_gcc_builtin_name(n), "{n} 在派生集合里却答 0");
        }
        let table_side = BUILTIN_SYMBOLS
            .iter()
            .filter(|s| s.injection != Injection::OnDemand && s.name.starts_with("__builtin_"))
            .count();
        assert_eq!(
            answered.len(),
            table_side + C_NAME_ONLY_BUILTINS.len(),
            "表侧与名字名单出现了重叠, C_NAME_ONLY_BUILTINS 必须只收表里没有的名字"
        );
        assert_eq!(
            answered.len(),
            294,
            "合一前 C 侧名单是 266 个名字, 合一后是 {} (266 + 25 个「C 前端早已按内建处理却漏登记」\
             的名字, 见 has_builtin_widenings_are_exactly_the_c_accounted_names, 再加 1 个 \
             `__builtin_c23_va_start` —— 它是 C23 `<stdarg.h>` 里 `va_start` 的真实展开名 \
             (gcc/ginclude/stdarg.h:48), 且 gcc 明确要求 `__has_builtin` 答 1 \
             (gcc/testsuite/c-c++-common/cpp/has-builtin-4.c:13), 属向真值收敛而非分叉; \
             再加 D166 的 1 个 `__builtin_fabsf128` —— libstdc++ `std_abs.h` 作用于 \
             `__float128` 的内建 (errors.ii line 3360), 真 GCC 认它、`__has_builtin` 答 1); \
             数字变了就说明内置知识又分叉了",
            answered.len()
        );
    }

    /// 合一带来的**唯一**语义差: 25 个真 GCC 内建从「`__has_builtin` 答 0」变成答 1。
    /// 它们全部是合一前 `src/parser.rs::call_result_type` 已经按宽度记账处理过的名字,
    /// 即 C 前端本来就认识、只是 preproc 的名单漏了 —— 冻结在这里, 新增 C 记账必须
    /// 同步登记, 否则上一条规模测试会失败。
    #[test]
    fn has_builtin_widenings_are_exactly_the_c_accounted_names() {
        const WIDENED: &[&str] = &[
            "__builtin___snprintf_chk",
            "__builtin_ceil",
            "__builtin_ceilf",
            "__builtin_clear_padding",
            "__builtin_floor",
            "__builtin_floorf",
            "__builtin_ilogb",
            "__builtin_ilogbf",
            "__builtin_ilogbl",
            "__builtin_iseqsig",
            "__builtin_iseqsigf",
            "__builtin_iseqsigl",
            "__builtin_labs",
            "__builtin_llabs",
            "__builtin_memcmp_eq",
            "__builtin_pow",
            "__builtin_powf",
            "__builtin_powl",
            "__builtin_round",
            "__builtin_roundf",
            "__builtin_stack_restore",
            "__builtin_stack_save",
            "__builtin_strdup",
            "__builtin_strndup",
            "__builtin_vsnprintf",
            // 这条的**理由不同**: 前 25 条是「C 前端早已按内建处理、preproc 名单漏登记」;
            // `__builtin_c23_va_start` 是合一后**新加**的条目, 依据是 GCC 15 真值
            // (`__has_builtin` 必须答 1, has-builtin-4.c:13)。放在这里是为了让
            // 「相对 HEAD 的语义差集」仍然是一张可穷尽核对的表, 而不是散落两处的例外。
            "__builtin_c23_va_start",
        ];
        for name in WIDENED {
            let s = lookup(name).unwrap_or_else(|| panic!("{name}: 不在表里, 名单已漂移"));
            assert!(
                s.c_result.is_some(),
                "{name}: 不在 C 记账里, 凭什么出现在 __has_builtin 的扩集合"
            );
            assert!(is_gcc_builtin_name(name), "{name} 必须答 1");
        }
        assert_eq!(WIDENED.len(), 26);
    }

    /// C 记账的**穷尽**判据 (取代抽样): 表里每条 `c_result` 都必须被 C 前端原样取到,
    /// `c_result = None` 的条目必须取不到 —— 前端 `call_result_type` 现在只查这一张表,
    /// 所以「表答不了」就等于「回落到被调表达式自身的类型」, 那是合一前的既有行为。
    #[test]
    fn c_accounting_is_the_whole_source_of_truth_for_call_result_type() {
        let mut accounted = 0usize;
        for s in BUILTIN_SYMBOLS {
            match s.c_result {
                Some(cr) => {
                    accounted += 1;
                    let want = cr
                        .to_c()
                        .unwrap_or_else(|| panic!("{0}: c_result={cr:?} 降不到 C 类型", s.name));
                    assert_eq!(
                        c_call_result_type(s.name),
                        Some(want),
                        "{0}: 前端查到的宽度与表不符",
                        s.name
                    );
                },
                None => assert_eq!(
                    c_call_result_type(s.name),
                    None,
                    "{0}: 表里无记账却答出了类型",
                    s.name
                ),
            }
        }
        // 合一前 C 侧巨型 match 覆盖 126 个名字: 115 个纯宽度记账 (进表) + 11 个
        // 复数/向量特判 (留在前端, 见下面那条测试)。第 116 条是合一之后按 GCC 15
        // 真值补登记的 `__builtin_c23_va_start` (C23 stdarg.h 的展开名, 结果 void),
        // 它不在旧 match 的 126 个名字里 —— 旧前端根本不认识这个名字。
        // 122 = 116 + 6: glibc `<string.h>`/`<strings.h>` 的 C++ inline 重载体内
        // 调用的 `__builtin_strchr` / `__builtin_strrchr` / `__builtin_strstr` /
        // `__builtin_strpbrk` / `__builtin_index` / `__builtin_rindex`。它们从
        // `CAccounting`（只记账）升为 `Eager`（注入名字）—— 不注入时 sema 在
        // inline 体内报 undeclared；`c_result` 仍保留，C 侧记账逐字不变
        // （`__builtin_memchr` 原就是 cr，只是换了注入类别，不计入增量）。
        // 131 = 123 + 8: rotateleft/rotateright 的 8/16/32/64 四个宽度此前只有
        // 签名没有 C 记账，前端报 W1015 后按 int 收结果；DCC_INT32 下 64 位
        // 循环移位结果被 int→宽整型的补齐 `movsxd` 截断（实测 rc=24）。
        assert_eq!(accounted, 131, "C 记账条目数变了, 每一处都是 C 前端的结果宽度变更");
    }

    /// 前端**保留**的 11 个特判名字不允许被表抢先回答: 复数族的结果是 `_Complex T`
    /// (由名字后缀决定), 向量族的结果由实参决定, 表里都没有建模 —— 一旦有条目带
    /// `c_result`, 查表优先就会把它们改写成普通类型, 那是行为变更。
    #[test]
    fn parser_special_result_names_must_not_be_shadowed_by_the_table() {
        const RETAINED: &[&str] = &[
            "__builtin_cpow",
            "__builtin_cpowf",
            "__builtin_cpowl",
            "__builtin_cexpi",
            "__builtin_cexpif",
            "__builtin_cexpil",
            "__builtin_conj",
            "__builtin_conjf",
            "__builtin_conjl",
            "__builtin_shufflevector",
            "__builtin_convertvector",
        ];
        for name in RETAINED {
            assert_eq!(
                c_call_result_type(name),
                None,
                "{name}: 表里出现了 c_result, 会盖掉 src/parser.rs 的复数/向量特判"
            );
        }
        // `__has_builtin` 侧同样不许顺手改: 向量族合一前就在名单里 (答 1), 复数族
        // 从来不在这个名单里 (只在表达式的返回类型记账里) —— 逐个钉住。
        for name in ["__builtin_shufflevector", "__builtin_convertvector"] {
            assert!(is_gcc_builtin_name(name), "{name}: 合一前 __has_builtin 答 1");
        }
        for name in ["__builtin_cpow", "__builtin_conj", "__builtin_cexpi"] {
            assert!(!is_gcc_builtin_name(name), "{name}: 合一前 __has_builtin 答 0, 不得放宽");
        }
    }

    #[test]
    fn on_demand_view_matches_table() {
        let funcs = on_demand_funcs();
        assert!(!funcs.is_empty());
        for f in funcs {
            let s = lookup_on_demand(f.name).expect("OnDemand 条目");
            match s.signature {
                BuiltinSignature::Func { ret, params, .. } => {
                    assert_eq!(ret, f.ret);
                    assert_eq!(params, f.params);
                },
                other => panic!("{}: OnDemand 分区签名形态异常 {other:?}", f.name),
            }
        }
        // 常见 libc 符号可查, 而 __builtin_* / printf 不在这一分区
        assert!(lookup_on_demand("memcpy").is_some());
        assert!(lookup_on_demand("__builtin_memcpy").is_none());
        assert!(lookup_on_demand("printf").is_none());
    }
}

/// 只在名字层面被 `__has_builtin` 识别的 GCC 内建 (签名未建模, 因此不在此表里)。
///
/// 这张名单**只是名字集合**: 它不定义任何返回类型/参数, 所以不构成第二套签名真源。
/// 一旦某个名字的结构化签名被登记进 [`BUILTIN_SYMBOLS`], 它就必须从名单里删除
/// (由 [`tests::has_builtin_covers_the_table`] 与结构校验共同保证不重复)。
const C_NAME_ONLY_BUILTINS: &[&str] = &[
    "__builtin_malloc",
    "__builtin_free",
    "__builtin_offsetof",
    "__builtin_strcmp",
    "__builtin_strcat",
    "__builtin_nonzero_p",
    "__builtin_mul_loop",
    "__builtin_overflow_p",
    "__builtin_add_overflow_p",
    "__builtin_sub_overflow_p",
    "__builtin_apply",
    "__builtin_return",
    "__builtin_preserve_access_index",
    "__builtin_btf_type_id",
    "__builtin_has_attribute",
    "__builtin_isdigit",
    "__builtin_warning",
    "__builtin_counted_by_ref",
    "__builtin_alloca_uninitialized",
    "__builtin_assume_aligned",
    "__builtin_call_with_static_chain",
    "__builtin_huge_val",
    "__builtin_huge_valf",
    "__builtin_huge_vall",
    "__builtin_inf",
    "__builtin_inff",
    "__builtin_infl",
    "__builtin_nan",
    "__builtin_nanf",
    "__builtin_nanl",
    "__builtin_isnanf",
    "__builtin_isnanl",
    "__builtin_isinff",
    "__builtin_isinfl",
    "__builtin_finite",
    "__builtin_finitef",
    "__builtin_finitel",
    "__builtin_isunordered",
    "__builtin_fpclassify",
    "__builtin_FILE",
    "__builtin_LINE",
    "__builtin_FUNCTION",
    "__builtin_FUNCSIG",
    "__builtin_PRETTY_FUNCTION",
    "__builtin_apply_args",
    "__builtin_strcasecmp",
    "__builtin_strnlen",
    "__builtin_strspn",
    "__builtin_strcspn",
    "__builtin_strcasestr",
    "__sync_fetch_and_add",
    "__sync_fetch_and_sub",
    "__sync_fetch_and_or",
    "__sync_fetch_and_and",
    "__sync_fetch_and_xor",
    "__sync_fetch_and_nand",
    "__sync_add_and_fetch",
    "__sync_sub_and_fetch",
    "__sync_or_and_fetch",
    "__sync_and_and_fetch",
    "__sync_xor_and_fetch",
    "__sync_nand_and_fetch",
    "__sync_bool_compare_and_swap",
    "__sync_val_compare_and_swap",
    "__sync_lock_test_and_set",
    "__sync_lock_release",
    "__sync_synchronize",
    "__builtin_longjmp",
    "__builtin_speculation_safe_value",
    "__builtin_addc",
    "__builtin_subc",
    "__builtin_unwind_init",
    "__builtin_putc",
    "__builtin_putchar",
    "__builtin_puts",
    "__builtin_exit",
    "__builtin_fputs",
    "__builtin_uabs",
    "__builtin_isfinitef",
    "__builtin_isfinitel",
    "__builtin_isgreater",
    "__builtin_isgreaterequal",
    "__builtin_isless",
    "__builtin_islessequal",
    "__builtin_islessgreater",
    "__builtin_issignaling",
    "__builtin_issignalingf",
    "__builtin_issignalingl",
    "__builtin_nans",
    "__builtin_nansf",
    "__builtin_nansl",
    "__builtin_fputc",
    "__builtin_fwrite",
    "__builtin_fread",
    "__builtin_ulabs",
    "__builtin_ullabs",
    "__builtin_nansf128",
    "__builtin_nansf64",
    "__builtin_nansf32",
    "__builtin_nansf16",
    "__builtin_nansf64x",
    "__builtin_nansf32x",
    "__builtin_nansf128x",
    "__builtin_nanf128",
    "__builtin_nanf64",
    "__builtin_nanf32",
    "__builtin_nanf16",
    "__builtin_nanf64x",
    "__builtin_nanf32x",
    "__builtin_nanf128x",
    "__builtin_issignalingf128",
    "__builtin_issignalingf64",
    "__builtin_issignalingf32",
    "__builtin_issignalingf16",
    "__builtin_issignalingf64x",
    "__builtin_issignalingf32x",
    "__builtin_issignalingf128x",
    "__builtin_isfinitef128",
    "__builtin_isfinitef64",
    "__builtin_isfinitef32",
    "__builtin_isfinitef16",
    "__builtin_shuffle",
    "__builtin_shufflevector",
    "__builtin_convertvector",
    "__builtin_clear_cache",
    "__builtin_cpu_supports",
    "__builtin_cpu_init",
    "__builtin_shl_overflow",
    "__builtin_shr_overflow",
];

#[cfg(test)]
mod name_only_tests {
    use super::*;

    /// 名单只是「名字集合」, 不允许与主表重叠 —— 否则同一条内置符号就有两处定义,
    /// Step 6 的合一目标 (全仓仅一处定义内置签名) 会被静默破坏。
    #[test]
    fn name_only_list_does_not_shadow_the_table() {
        let dup: Vec<&str> = C_NAME_ONLY_BUILTINS
            .iter()
            .filter(|n| lookup(n).is_some())
            .copied()
            .collect();
        assert!(
            dup.is_empty(),
            "以下名字已在内置符号表里有结构化条目, 必须从 C_NAME_ONLY_BUILTINS 删除: {dup:?}"
        );
        let bad: Vec<&str> = C_NAME_ONLY_BUILTINS
            .iter()
            .filter(|n| !is_plain_identifier(n))
            .copied()
            .collect();
        assert!(bad.is_empty(), "名字集合里有非法标识符: {bad:?}");
    }

    /// D166: `__builtin_fabsf128`（libstdc++ `std_abs.h` 作用于 `__float128` 的内建，
    /// errors.ii line 3360）修前不在内置符号表里 → C++ native 后端报
    /// `undeclared identifier: __builtin_fabsf128`。本牙钉住它已登记为 Eager 内建
    /// 函数（sema 据此注册原型、解析调用）、`__has_builtin` 答 1，且签名与被调用的
    /// `__float128`（sema 建模为 `Float{bits:80}` = `LongDouble`）一致。不新增 `BuiltinTy`
    /// 变体——与 sema `extended_float_bits` 将 `__float128` 按 long double 建模的既有简化同构。
    #[test]
    fn fabsf128_is_registered_eager_builtin() {
        assert!(is_gcc_builtin_name("__builtin_fabsf128"), "__has_builtin 应答 1");
        let s = lookup("__builtin_fabsf128").expect("__builtin_fabsf128 应已登记入表");
        assert_eq!(s.kind, BuiltinKind::Func);
        assert_ne!(s.injection, Injection::OnDemand, "必须走 Eager 注册、非按需");
        match &s.signature {
            BuiltinSignature::Func {
                ret,
                params,
                variadic,
            } => {
                assert_eq!(
                    *ret,
                    BuiltinTy::LongDouble,
                    "返回应建模为 LongDouble（=__float128 布局档）"
                );
                assert_eq!(params.len(), 1, "形参个数应为 1");
                assert_eq!(params[0], BuiltinTy::LongDouble, "形参应镜像 __builtin_fabsl");
                assert!(!*variadic, "__builtin_fabsf128 非变参");
            },
            other => panic!("__builtin_fabsf128 应是 Func 签名, 实际: {other:?}"),
        }
    }
}
