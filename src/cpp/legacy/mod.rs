//! Legacy C++ lowering 子模块
//!
//! 拆分: 把 lower.rs 按职责拆分为多个子模块，行为保持不变。
//!
//! 子模块:
//! - runtime:       typedef / runtime prologue / extern 声明
//! - layout:        struct 布局与成员表模拟 (继承展开、前缀补齐、前置声明)
//! - expr:          C 表达式与语句形态降级 (成员访问、ctor/dtor 调用点、new/delete)
//! - name_flatten:  限定名 `A::b` 到 C 标识符的文本展平
//! - template_text: 模板定义剥离与 `X<Args>` 用法的字符串级实例化
//! - decl_cleanup:  顶层声明区清理 (属性、存储类、重复定义、泄漏语句)
//! - text_scan:     字节级 C 文本扫描原语 (字符串/注释/标识符/关键字)
//!
//! ## Step 2 (债务 D1) 之后: 这里只剩**文本**入口
//!
//! 本模块提供稳定的文本入口 `lower_to_c`, 封装
//! `cpp::lower::Lower::lower_decls` + `Lower::finish`, 把 C++ 声明降到 C 源码字符串。
//! 它**不再是编译路径**: 原先 driver 会把它输出的 C 文本交宿主 `cc -c` 编成 `.o`
//! (E0504), 那条借宿主编译器的落地代码与配套 runtime 拼接
//! (`lower_to_c_with_runtime`) 已整体删除, 因此"legacy 编过"不再有任何证据价值
//! (原收敛方案 §0.3 D1 / §3 Step 2，该文档已退役；结论见
//! `docs/cpp_native_gcc_ledger_local.md` 的 D1)。
//! lower.rs 的实现可逐步迁入 `expr` / `layout` / `runtime` 子模块, 但本入口的签名保持稳定。
//!
//! 现在唯一的调用方是 native/legacy **实体集合对照**测试
//! (`tests/common/harness/cpp_frontend.rs` 的 `lower_both`), 用来检查 native 认下的
//! 实体集合与 legacy 文本里的实体集合是否一致 —— 该用途不产出任何目标文件。
//!
//! 注意: native 路径 (sema → hir → abi_layout → lower_ir) 是唯一 C++ 后端。

pub mod decl_cleanup;
pub mod expr;
pub mod layout;
pub mod name_flatten;
pub mod runtime;
pub mod template_text;
pub mod text_scan;

use std::collections::HashMap;

use crate::cpp::cpp_const_eval::ConstexprFunction;
use crate::cpp::lower::Lower;
use crate::cpp::parser::CppDecl;

/// Legacy lowering 入口: 把 C++ 声明列表降到完整 C 源码字符串.
///
/// 只有 native/legacy 实体对照测试调用它 (见模块头 Step 2 段); driver 的任何
/// 产物路径都不再经过这里, 输出的文本也不会交给任何编译器。
///
/// - 接受完整 C++ AST (`&[CppDecl]`) 与 constexpr 函数表, 经
///   `cpp::lower::Lower` 降级.
/// - 输出纯 C 源码字符串 (仅用于文本级对照).
/// - 保留 `Lower::lower_decls` 的公共 API, 因此这里只是
///   薄封装, 不复制实现.
///
/// 错误以 `Err(String)` 返回, 让对照测试能报出可读的失败原因.
pub fn lower_to_c(
    decls: &[CppDecl],
    constexpr_fns: HashMap<String, ConstexprFunction>,
) -> Result<String, String> {
    let mut lower = Lower::with_constexpr_fns(constexpr_fns);
    lower.lower_decls(decls);
    Ok(lower.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_to_c_smoke_plain_class() {
        let src = b"class Counter { public: Counter() { } };";
        let mut p = crate::cpp::parser::CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let constexpr_fns = p.into_constexpr_fns();
        let c = lower_to_c(&decls, constexpr_fns).unwrap();
        assert!(c.contains("struct Counter"), "got: {c}");
        assert!(c.contains("_ZN7CounterC1Ev"), "got: {c}");
    }

    #[test]
    fn dump_lower_to_c_output_for_inspection() {
        let src = b"struct Counter { Counter() : v(0) {} int v; };\n\
                    int main() { Counter c; return c.v; }\n";
        let mut p = crate::cpp::parser::CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let constexpr_fns = p.into_constexpr_fns();
        let c = lower_to_c(&decls, constexpr_fns).unwrap();
        eprintln!("==begin lower_to_c==\n{}\n==end==", c);
    }
}
