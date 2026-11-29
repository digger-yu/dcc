//! 内置符号**注入机制** (怎么进 TU) —— 「是什么」的部分已搬到
//! [`crate::cpp::builtin_symbols`] 与 [`crate::cpp::va_list_abi_contract`]。
//!
//! # 本模块只剩两件事
//!
//! - [`prelude_source`]: 由内置符号表的 **Eager 分区** 渲染出前导源文本
//!   (方案 Step 6 的完成判据: 这里不再有任何手写原型字面量);
//! - [`decls`]: 用同一个 C++ 解析器把文本变成 `Vec<CppDecl>`, native 管线在建模前
//!   拼到 TU 声明序列最前面。
//!
//! # 为什么仍要「拼文本再解析」而不是直接构造 `CppDecl`
//!
//! GCC 把 `__builtin_va_list` 编译成内建 AST 节点; dcc 复用同一条 C++ 声明文法,
//! 使类登记 / ABI 布局 / 类型降级 / 调用点发射全部走既有机制, 不需要在 sema 里为
//! 内置名字开查找特例。文本只是**可读视图**, 真源是表里的结构化签名。
//!
//! 这同时解决两类真实头文件失败:
//!  - `typedef __builtin_va_list va_list;` (glibc `<stdarg.h>` 原文) 被解析成
//!    `MangleType::Class("__builtin_va_list")`, sema 查不到类符号 →
//!    `unknown class type: __builtin_va_list`;
//!  - `__builtin_bswap16(x)` 之类的内建调用在 C++ 里没有隐式函数声明, 直接
//!    `undeclared identifier: __builtin_bswap16` —— 而它是 glibc `<sys/byteorder.h>`
//!    `__bswap_16` 宏展开后的形态, 只要包含系统头文件就必然遇到。
//!
//! # 注入策略是数据, 不是文件位置 (方案 §0.3 D4)
//!
//! eager (前导无条件拼进每个 TU, 会改变符号 id 分配与栈槽账) 与 OnDemand
//! (名字查找失败才登记) 现在由 `BuiltinSymbol::injection` 建模: 本模块只消费
//! `Injection::Eager` 分区, libc 那批 `Injection::OnDemand` 条目由 sema 惰性登记,
//! C 前端的 `Injection::CAccounting` 条目根本不进 C++ 管线。
//!
//! # Eager 注入点的顺序敏感性 (owner 文件, 本步不动)
//!
//! `src/cpp/native.rs` 的 `lower_decls_native` 把 [`decls`] 拼在 TU 声明最前面。
//! 因为是 eager 注入, 任何一条 eager 条目的**增删或换序**都会平移后续符号的
//! SymbolId / ClassId —— 这正是测试里 `user_struct_count()` 要排除
//! `VA_LIST_STRUCT_NAME` 的原因。表里的顺序即前导顺序。类登记、ABI 布局、类型降级、
//! 调用点发射全部走既有机制; `__builtin_*` 函数的**代码生成**由后端按名字拦截
//! (`src/codegen/*/special/builtins.rs`), 这里只负责让名字查找通过。
//!
//! # 与后端 ABI 的耦合点
//!
//! va_list 结构体的**名字**与**字段偏移**不是自由的: 唯一记录处是
//! [`crate::cpp::va_list_abi_contract`], 由 `src/parser.rs` 的类型展开、`src/ir.rs`
//! 的 `ValueType::Aggregate{name}` 判据与三个后端的 `gen_va_start` 共同消费;
//! 一致性测试住在那个模块里 (D3 合一之后 C 前端不再有手写副本)。
//!
//! 内置函数原型的**名字集合**也必须与后端拦截表同源: 声明一个后端不认识的
//! `__builtin_xxx` 会变成链接期的 undefined symbol。单元测试
//! [`every_declared_builtin_is_emitted_by_some_backend`] 钉死后端拦截集合 ——
//! 它**只**扫三个后端的 `src/codegen/{x86_64,aarch64,riscv64}/special/builtins.rs`,
//! 不把 C 前端 (`src/parser.rs` / `src/preproc.rs`) 算作"后端", 否则 C++ 侧的表
//! 只要被 C 侧文本提到就算通过, 校验形同虚设 (方案 §0.3 D3/D6)。

use crate::cpp::builtin_symbols::{self, BuiltinKind};
use crate::cpp::parser::CppDecl;
use crate::cpp::parser::CppParser;

// 这三个名字常量是 ABI 契约的一部分, 定义在契约模块; 这里 re-export 保持既有
// 调用点 (`src/cpp/native.rs` 用 `builtin_decls_prelude::VA_LIST_STRUCT_NAME`) 不变。
pub use crate::cpp::va_list_abi_contract::{
    GNUC_VA_LIST_TYPE_NAME, VA_LIST_STRUCT_NAME, VA_LIST_TYPE_NAME,
};

/// `__builtin_va_start` 等变参内建函数的名字 (定义在内置符号表)。
///
/// 它们同样是编译器内建知识: 源码里 `va_start(ap, last)` 经预处理展开成
/// `__builtin_va_start(ap, last)`, 而 C++ 没有隐式函数声明, 未声明即
/// `undeclared identifier`。后端按**名字**拦截这些调用并就地生成取参序列, 所以
/// 这里只需要声明出让 sema 的名字查找通过。
///
/// 现状 (方案 §0.3 D6 + Step 8): 只有 x86_64 的 `special/builtins.rs` 按字面量拦截
/// 这四个名字, 故表里的 `targets = X86_64_ONLY` (由契约模块
/// `va_family_targets_match_backend_interception` 钉死)。一致性测试的判据是
/// "至少一个后端", 所以多后端缺失不会让它失败。
pub use crate::cpp::builtin_symbols::VA_BUILTIN_FUNCS;

/// 内置符号前导的源文本: **完全由内置符号表的 Eager 分区渲染**。
///
/// 文本形态与原手写版一致 (内置类型 + 内置函数原型), 但没有任何一条签名写在这里:
/// `struct __dcc_sysv_va_list` 来自 ABI 契约的字段表, `typedef` 来自表里的
/// `TypeAlias` 条目, 原型来自表里的 `Func` 条目 (返回类型 + 参数类型 + 是否变参)。
/// 返回类型决定表达式结果的宽度记账, 因此表使用 GCC 文档的准确签名
/// (`__builtin_expect` 返 `long`, `__builtin_clz` 返 `int`,
/// `__builtin_bswap16` 收/返 `unsigned short` ...), 不能统一降格成 `int`。

/// 该名字是否是 va_list / 变参内建符号 (供错误信息与特性判定使用)。
pub fn is_va_builtin_name(name: &str) -> bool {
    name == VA_LIST_TYPE_NAME
        || name == GNUC_VA_LIST_TYPE_NAME
        || name == VA_LIST_STRUCT_NAME
        || VA_BUILTIN_FUNCS.contains(&name)
}

/// 内置符号前导的源文本: 内置类型 + Eager 分区里的全部函数原型。
///
/// `__builtin_va_list` 必须是**单元素数组**而不是裸结构体: SysV AMD64 规定
/// `va_list` 作为函数形参时按指针传递 (数组退化), `va_start` 在调用者帧里则是
/// 24 字节对象。C 前端用 `ArraySize::Const(1)` 表达同一件事, 这里用
/// `typedef <struct> __builtin_va_list[1]` 走 C++ 自己的数组 typedef 通道。
pub fn prelude_source() -> String {
    builtin_symbols::render_eager_decls()
}

/// 把 [`prelude_source`] 解析成声明序列, 供 native 管线拼接。
///
/// 解析失败是编译器自身的 bug (前导文本由表渲染), 因此这里不做降级:
/// 返回 `None` 时调用方保持原有行为, 但对应的单元测试会立刻失败。
pub fn decls() -> Option<Vec<CppDecl>> {
    let src = prelude_source();
    let mut parser = CppParser::new(src.as_bytes(), "<builtin-decls-prelude>");
    parser.parse_top_level().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 前导必须能被 C++ 解析器完整吃下 (一条 Opaque 都不允许), 否则"注入内置
    /// 类型"这件事本身就是静默失败的。
    #[test]
    fn prelude_parses_without_opaque_decls() {
        let decls = decls().expect("内置类型前导解析失败");
        assert!(
            !decls.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "前导里出现了未识别的声明: {:?}",
            decls
        );
        // 条数必须与表的 Eager 分区一一对应: 少一条就意味着渲染器漏了某个签名形态
        assert_eq!(
            decls.len(),
            builtin_symbols::eager_entries().len(),
            "前导声明数与 Eager 分区条目数不符"
        );
    }

    /// 内置符号表的**结构校验** (方案 Step 6): 每条都有 `kind` 与 `injection`,
    /// 形态互相吻合, `abi_contract=true` 的条目必须有 per-arch 形状记录。
    #[test]
    fn builtin_table_entries_are_structurally_valid() {
        let v = builtin_symbols::table_violations();
        assert!(v.is_empty(), "内置符号表结构校验失败 ({} 条):\n{}", v.len(), v.join("\n"));
    }

    /// 名字集合必须与**自己渲染出来的文本**一致 —— 表/契约改了名而文本没跟着变
    /// 会让校验静默失效。
    #[test]
    fn prelude_names_agree_with_their_own_source_text() {
        let src = prelude_source();
        assert!(src.contains(VA_LIST_STRUCT_NAME), "前导缺少 {VA_LIST_STRUCT_NAME}");
        assert!(src.contains(VA_LIST_TYPE_NAME), "前导缺少 {VA_LIST_TYPE_NAME}");
        assert!(src.contains(GNUC_VA_LIST_TYPE_NAME), "前导缺少 {GNUC_VA_LIST_TYPE_NAME}");
        // 前导里不允许出现表外的函数原型 (手写文本回潮的早期信号)
        let mut foreign: Vec<String> = Vec::new();
        for line in src
            .lines()
            .filter(|l| l.contains('(') && l.trim_end().ends_with(';'))
        {
            let decl = line.split('(').next().unwrap_or("").trim();
            let ident = decl
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("")
                .to_string();
            if ident.is_empty() || builtin_symbols::lookup(&ident).is_none() {
                foreign.push(line.to_string());
            }
        }
        assert!(foreign.is_empty(), "前导里有表外条目的原型: {foreign:?}");
    }

    /// 前导声明的**类型条目**必须真的来自 Eager 分区, 且 ABI 结构体的字段来自契约。
    #[test]
    fn eager_types_partition_matches_contract() {
        let eager_types: Vec<&str> = builtin_symbols::eager_entries()
            .iter()
            .filter(|s| s.kind == BuiltinKind::Type)
            .map(|s| s.name)
            .collect();
        assert!(eager_types.contains(&VA_LIST_STRUCT_NAME));
        assert!(eager_types.contains(&VA_LIST_TYPE_NAME));
        assert!(eager_types.contains(&GNUC_VA_LIST_TYPE_NAME));
        let src = prelude_source();
        for f in crate::cpp::va_list_abi_contract::canonical().fields {
            assert!(src.contains(f.name), "前导缺少契约字段 {}", f.name);
        }
    }

    /// 后端拦截表可能用**前缀匹配**覆盖一族同姓名字 (而不是逐个写字符串字面量),
    /// 例如 x86_64 的 `n.starts_with("__builtin_rotateleft")` 一条 arm 同时处理
    /// 8/16/32/64 四个宽度。这里显式登记这些前缀, 并在测试里要求前缀本身确实
    /// 以 `starts_with("<前缀>")` 的形式出现在某个后端源码里 —— 否则就是"表放宽了
    /// 而后端根本没接"。
    const BACKEND_PREFIX_INTERCEPTS: &[&str] = &["__builtin_rotateleft", "__builtin_rotateright"];

    /// 「普通 libc 符号、无需后端拦截」白名单 —— 每条**必须**写明理由。
    ///
    /// 准入判据: 该名字既不是编译器内建知识、后端也确实不该拦截它, 降级成一次
    /// 普通 `call` 后链接期符号真实存在。当前为空: 收紧后端集合 (方案 §0.3 D3/D6,
    /// 不再把 `src/parser.rs` / `src/preproc.rs` 当后端) 之后, Eager 分区与
    /// [`VA_BUILTIN_FUNCS`] 的每条名字都由字面量或前缀 arm 命中, 无需白名单。
    /// 新增条目若走这条路必须在此登记理由, 不允许靠放宽 `backends` 搜索范围蒙过。
    const LIBC_FALLTHROUGH_BUILTINS: &[&str] = &[];

    /// 表里声明的每一个 `__builtin_xxx` 都必须至少被一个后端按名字拦截。
    ///
    /// 否则 native 路径会把一个「前端认为合法、后端不会特殊处理」的调用降级成
    /// 普通的 `call __builtin_xxx`, 到链接期才爆 undefined symbol —— 比在前端
    /// 直接报 unsupported 难查得多。后端拦截表是字符串形式, 这里直接扫源码。
    ///
    /// 后端集合**只**包含三个 `special/builtins.rs`。曾经的版本把 `../parser.rs`
    /// 与 `../preproc.rs` (C 前端的另一套真源, 方案 §0.3 D3) 也算作"后端", 于是
    /// C++ 侧的表只要被 C 侧文本提到就通过, 等于没校验。
    #[test]
    fn every_declared_builtin_is_emitted_by_some_backend() {
        let backends: &[&str] = &[
            include_str!("../codegen/x86_64/special/builtins.rs"),
            include_str!("../codegen/aarch64/special/builtins.rs"),
            include_str!("../codegen/riscv64/special/builtins.rs"),
        ];

        // 先证实登记的前缀拦截确实存在, 防止前缀表变成一张空头放行证
        let mut unverified_prefixes: Vec<String> = Vec::new();
        for prefix in BACKEND_PREFIX_INTERCEPTS {
            let needle = format!("starts_with(\"{prefix}\")");
            if !backends.iter().any(|src| src.contains(&needle)) {
                unverified_prefixes.push(prefix.to_string());
            }
        }
        assert!(
            unverified_prefixes.is_empty(),
            "前缀拦截登记 {unverified_prefixes:?} 在后端源码里找不到对应的 \
             starts_with(\"<前缀>\") 分支, 必须删掉登记或补后端"
        );

        let mut uncovered: Vec<&str> = Vec::new();
        // 校验范围 = Eager 分区的函数条目 + 变参内建族 (与前导实际注入的名字一致)
        let names: Vec<&str> = builtin_symbols::eager_func_names()
            .into_iter()
            .chain(VA_BUILTIN_FUNCS.iter().copied())
            .collect();
        for name in names {
            if LIBC_FALLTHROUGH_BUILTINS.contains(&name) {
                continue;
            }
            let needle = format!("\"{name}\"");
            let hit_literal = backends.iter().any(|src| src.contains(&needle));
            let hit_prefix = BACKEND_PREFIX_INTERCEPTS
                .iter()
                .any(|p| name.starts_with(*p));
            if !hit_literal && !hit_prefix {
                uncovered.push(name);
            }
        }
        assert!(
            uncovered.is_empty(),
            "内置函数表里的 {uncovered:?} 没有任何后端按名字拦截, 必须从表中移除或补后端"
        );
    }
}
