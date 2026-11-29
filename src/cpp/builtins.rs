//! C/C++ 内置 **libc 函数**的兼容门面 —— 真源已搬到
//! [`crate::cpp::builtin_symbols`] (方案 §2.2 Step 6, 消除 D2)。
//!
//! # 为什么需要这一层
//!
//! GCC/Clang 默认 (`-fbuiltin`) 把一批 C 标准库函数当作 **语言级内置符号**:
//! 即使源文件没有 `#include <string.h>` / `<stdlib.h>`, 也可以直接调用
//! `memcpy` / `memset` / `strlen` / `malloc` ...
//!
//! C 路径靠 "隐式函数声明" 蒙混过关 (C89 规则), 但 C++ 早已删除隐式声明,
//! 因此 dcc++ 的 stdlib 头 (如 `<ranges>`) 里直接写 `memcpy(...)` 时,
//! native pipeline 的 sema 会以 `undeclared identifier: memcpy` 硬失败。
//! 真实 libstdc++ 之所以能编过, 是因为 `<ranges>` 传递包含了 `<cstring>`,
//! 而 `<cstring>` 又依赖 GCC 的 builtin 声明。
//!
//! # 设计
//!
//! - 本模块**没有数据表**, 只有查询函数: 那批签名是内置符号表里
//!   `injection = OnDemand` 的分区, 字面量全仓只有一份 (`builtin_symbols.rs`)。
//!   旧的 `BUILTIN_LIBC_FUNCS` 静态切片因此不复存在 —— 静态量无法从表派生,
//!   改由 [`on_demand_funcs`] 用 `OnceLock` 一次性构造只读视图。
//! - 注入时机是 **惰性的**: 只有当普通名字查找彻底失败时才查这张表并把符号
//!   登记进 **全局作用域** (见 `Sema::declare_builtin_if_known`)。
//!   这样显式声明 (例如 `<cstring>` 里的 `extern "C"` 原型) 永远优先,
//!   不会与真实声明产生重复符号, 也不会平移已有符号的 SymbolId。
//! - 表里的签名与 C 标准 (以及 `src/cpp/stdlib/headers/cstring`、`cstdlib`)
//!   保持一致; 若二者不一致, 以本表 + 头文件共同遵循的 C 标准为准。
#![allow(dead_code)]

pub use crate::cpp::builtin_symbols::{BuiltinFunc, BuiltinTy};

pub use crate::cpp::builtin_symbols::{BuiltinSignature, Injection};

/// 按名字查内置函数签名 (只覆盖 OnDemand 分区)。
///
/// 必须**只**看 OnDemand: `__builtin_*` 那批属于前导 / 后端拦截, 若这里也命中,
/// sema 的「查找失败才登记」会把它们登记成普通库函数。
/// 类型集合与 `CxxType` 保持映射 (const 限定不参与 dcc 的类型区分)。
pub fn lookup(name: &str) -> Option<&'static BuiltinFunc> {
    on_demand_funcs().iter().find(|b| b.name == name)
}

/// 该名字是否属于内置库函数。
pub fn is_builtin(name: &str) -> bool {
    lookup(name).is_some()
}

/// OnDemand 分区的只读视图 (原 `BUILTIN_LIBC_FUNCS` 的等价物, 由表派生)。
pub fn on_demand_funcs() -> &'static [BuiltinFunc] {
    crate::cpp::builtin_symbols::on_demand_funcs()
}

/// 把 [`BuiltinFunc`] 展成 `CxxType::Function`。
///
/// 变参的 `...` 必须作为形参表末尾的 [`CxxType::Ellipsis`] 进去: 类型层没有
/// 这一项, 下游 (调用点的默认促升 / 外部原型的发射) 就只能猜, 而猜错过 D67。
pub fn cxx_signature(b: &BuiltinFunc) -> crate::cpp::sema::CxxType {
    use crate::cpp::sema::{CxxType, IntKind};
    let mut params: Vec<CxxType> = b.params.iter().map(|p| p.to_cxx()).collect();
    if b.variadic {
        params.push(CxxType::Ellipsis);
    }
    CxxType::Function {
        ret: Box::new(b.ret.to_cxx()),
        params,
        is_const: false,
        is_volatile: false,
        ref_qual: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpp::builtin_symbols::BUILTIN_SYMBOLS;
    use crate::cpp::sema::IntKind;
    use BuiltinTy::*;

    #[test]
    fn table_has_unique_names() {
        let mut seen: Vec<&str> = Vec::new();
        for b in on_demand_funcs() {
            assert!(!seen.contains(&b.name), "duplicate builtin entry: {}", b.name);
            seen.push(b.name);
            assert!(!b.name.is_empty());
        }
    }

    #[test]
    fn memory_builtins_are_registered_with_libc_signatures() {
        // 形参的 const 是原型的一部分（`D488` 的指针判据读 `to_cv`）：源缓冲
        // `const void *` / 源串 `const char *`，目的缓冲才是非 const。
        let memcpy = lookup("memcpy").expect("memcpy builtin");
        assert_eq!(memcpy.ret, VoidPtr);
        assert_eq!(memcpy.params, &[VoidPtr, ConstVoidPtr, ULong]);

        let memset = lookup("memset").expect("memset builtin");
        assert_eq!(memset.ret, VoidPtr);
        assert_eq!(memset.params, &[VoidPtr, Int, ULong]);

        let memmove = lookup("memmove").expect("memmove builtin");
        assert_eq!(memmove.params, &[VoidPtr, ConstVoidPtr, ULong]);

        let strlen = lookup("strlen").expect("strlen builtin");
        assert_eq!(strlen.ret, ULong);
        assert_eq!(strlen.params, &[ConstCharPtr]);
    }

    #[test]
    fn unknown_names_are_not_builtins() {
        assert!(!is_builtin("my_custom_function"));
        assert!(lookup("__builtin_memcpy").is_none());
        assert!(lookup("printf").is_none());
    }

    #[test]
    fn cxx_signature_round_trip() {
        let b = lookup("memcmp").unwrap();
        let ty = cxx_signature(b);
        match ty {
            crate::cpp::sema::CxxType::Function { ret, params, .. } => {
                assert_eq!(
                    *ret,
                    crate::cpp::sema::CxxType::Integer {
                        bits: 32,
                        signed: true,
                                            kind: IntKind::canonical(32, true),
                    }
                );
                assert_eq!(params.len(), 3);
                assert_eq!(
                    params[0],
                    crate::cpp::sema::CxxType::ptr_cv(
                        crate::cpp::mangle::CvBits::CONST,
                        Box::new(crate::cpp::sema::CxxType::Void)
                    )
                );
                assert_eq!(
                    params[2],
                    crate::cpp::sema::CxxType::Integer {
                        bits: 64,
                        signed: false,
                                            kind: IntKind::canonical(64, false),
                    }
                );
            },
            other => panic!("expected Function type, got {:?}", other),
        }
    }

    /// 派生视图必须与表完全一致 (杜绝"视图自己长出一条签名")。
    #[test]
    fn view_is_pure_derivation_of_the_table() {
        let from_table: Vec<BuiltinFunc> = BUILTIN_SYMBOLS
            .iter()
            .filter(|s| s.injection == Injection::OnDemand)
            .map(|s| match s.signature {
                BuiltinSignature::Func {
                    ret,
                    params,
                    variadic,
                } => BuiltinFunc {
                    name: s.name,
                    ret,
                    params,
                    variadic,
                },
                _ => panic!("OnDemand 分区必须是 Func 签名"),
            })
            .collect();
        assert_eq!(from_table.len(), on_demand_funcs().len());
        for (a, b) in from_table.iter().zip(on_demand_funcs()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.ret, b.ret);
            assert_eq!(a.params, b.params);
            // 变参身份也是知识的一部分: 旧视图把它 `..` 掉了, 于是从表到
            // `CxxType` 的一跳永远不可能知道谁是变参 (D67)。
            assert_eq!(a.variadic, b.variadic, "{} 的变参位与表分叉", a.name);
        }
    }

    /// 表里的变参知识必须能落到**类型层** (`CxxType::Ellipsis`)。
    ///
    /// 这一条是 D67 的地基: 调用点的默认参数促升只认类型表末尾的 `...`,
    /// 所以「签名里写了 variadic」必须等价于「类型表里有 Ellipsis」。
    #[test]
    fn variadic_builtin_signature_reaches_the_type_layer() {
        use crate::cpp::sema::{fixed_param_count, params_end_with_ellipsis, CxxType, IntKind};
        let mk = |variadic: bool| BuiltinFunc {
            name: "t",
            ret: BuiltinTy::Int,
            params: &[BuiltinTy::CharPtr],
            variadic,
        };
        let variadic_ty = cxx_signature(&mk(true));
        let params = match &variadic_ty {
            CxxType::Function { params, .. } => params,
            other => panic!("期望函数类型, 得到 {other:?}"),
        };
        assert!(params_end_with_ellipsis(params), "variadic 没落到类型层的 `...`");
        // `...` 不占形参位: 固定形参仍是那一个 `char*`。
        assert_eq!(fixed_param_count(params), 1);
        // 非变参的一侧不许凭空长出 `...`。
        let plain_ty = cxx_signature(&mk(false));
        let CxxType::Function { params: plain, .. } = &plain_ty else {
            panic!("期望函数类型")
        };
        assert!(!params_end_with_ellipsis(plain));
        assert_eq!(fixed_param_count(plain), 1);
        assert!(!plain_ty.is_variadic_fn());
        assert!(variadic_ty.is_variadic_fn());
    }

    /// stdlib 头里的 `extern "C"` 原型必须与 builtin 表一致, 否则同一个
    /// 符号会有两套签名。这里对最常用的一批做静态守卫。
    #[test]
    fn builtin_table_agrees_with_cstring_header() {
        let header = include_str!("stdlib/headers/cstring");
        for name in ["memcpy", "memmove", "strcmp", "strlen", "memset", "memcmp"] {
            assert!(header.contains(name), "<cstring> 头缺少 builtin 同名声明: {}", name);
            assert!(is_builtin(name), "builtin 表缺少 {}", name);
        }
    }
}
