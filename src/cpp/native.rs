//! C++ 原生后端桥接: `cpp::Sema → abi_layout → lower_ir → ast::Program`
//!
//! 目标: 让 `run_cpp_driver` 在 `--cxx-native=on|auto` 模式下,
//! 直接把 C++ 声明降到现有 dcc C 主流水线 (`ir::lower` → 优化 →
//! `codegen::emit`), 不再经过 legacy `Lower::lower_to_c` 临时 `.c` 中转.
//!
//! 桥接阶段 (Stage 3) 覆盖的子集:
//!   - free function
//!   - 普通 class (无继承 / 无虚函数) 作为 aggregate 进入 IR
//!   - 成员函数 / 构造函数 / 析构函数 (带显式 this 形参)
//!   - 引用类型 (T&) 在 ABI 层降级为指针
//!
//! 不支持的特性 (会返回 `Err` 让 auto-mode 回退 legacy):
//!   - 异常
//!   - namespace / using
//!   - Dependent / MemberPointer 类型

use std::collections::{HashMap, HashSet};

use crate::ast;
use crate::cpp::abi_layout::{AbiCalculator, ClassAbi, ItaniumAbiCalculator};
use crate::cpp::feature_matrix::{CppFeature, CppPath};
use crate::cpp::hir::HirTranslationUnit;
use crate::cpp::lower_ir::{symbol_link_name, IrLowerer, LowerIrError, LowerIrOutput};
use crate::cpp::mangle::{MangleType, TplSegment};
use crate::cpp::parser::{
    ClassDecl, CppBody, CppDecl, CppExpr, CppStmt, DeclSpec, InitDeclarator, TemplateArgs,
};
use crate::cpp::sema::{
    params_end_with_ellipsis, Access, ClassId, CxxLinkage, CxxSymbol, CxxSymbolKind, CxxType, Sema,
    SymbolId,
};
use crate::cpp::template::{
    instantiated_class_name, is_instance_class_name, nested_instance_name, substitute_body,
    substitute_decl, TemplateRegistry,
};
use crate::diagnostics::Span;
use crate::ssa;

/// 模板实例化扫描的产出: `(改写后的原始声明, [(实例化点, 实例化声明)])`.
type InstantiatedDecls = (Vec<CppDecl>, Vec<(usize, InstPoint, CppDecl)>);

/// 一个模板实例的**实例化点** ([temp.point]/1): 触发它的那次使用在 TU 声明树里
/// 的词法位置。
///
/// `top` 是使用点所在**顶层声明**在 `filter_template_decls` 之后序列里的下标
/// (与 `TemplateRegistry::anchors` 同一坐标系: 只数非模板顶层声明);
/// `ns` 是当使用点落在命名空间体内时, 从该顶层声明往内的逐段
/// `(命名空间名, 使用点在该体内的下标)`。只描述**纯命名空间链**: 一旦穿过
/// 类体 / `extern "C"` 块 / `export` 块这类不能容纳独立类定义的词法层,
/// 链就在该处截断 (实例退回按 `top` 落位, 与截断前的旧行为一致)。
///
/// 为什么需要它 (本类型的存在理由): 实例声明过去**只**按「模板定义锚点」落位
/// (M51)。命名空间里的模板, 其定义锚点就是那个 `CppDecl::Namespace` 顶层声明
/// 的下标 —— 合并循环把实例插在该命名空间声明**之前**, 于是命名空间体内排在
/// 模板之前的所有类型定义 (class / struct / enum) 在实例类体被 sema 处理时还
/// 只是 `register_classes_deep` 留下的**不完整占位符**。受害形状是一切「按值
/// 使用命名空间内类型」的实例成员: `T items[N];` / `T one;` / `T m;`, 它们都
/// 要求实参类型完整才能定尺寸, 实测报 `invalid use of incomplete type 'context'`
/// (libcpp `lex.cc`: 全局模板 `semi_embedded_vec` 在 `namespace bidi` 内以
/// `semi_embedded_vec<context, 16> vec;` 使用)。定义锚点还保证「实例体依赖的
/// 名字已在模板定义点之前出现」, 所以取 `max(定义锚点, 使用点)`: 既守住 C++
/// 「定义先于使用」, 又让实例落在它真正的实例化点。
#[derive(Clone, Debug, Default)]
struct InstPoint {
    /// 使用点所在的顶层声明下标 (`filter_template_decls` 后的坐标系)
    top: usize,
    /// 命名空间链: (命名空间名, 使用点在该体内的下标), 由外向内
    ns: Vec<(String, usize)>,
    /// D307: 这条请求点是不是落在一个**函数体**里。
    ///
    /// 它是「请求来自体」这件事的唯一真源, 因为两条收集路 (引用收集器
    /// [`collect_template_refs_from_body`] 与重写走查器 [`TplResolver::body`]) 都
    /// 只在自己的体入口置这一位, 不必各自再造一个标志位。
    ///
    /// 为什么要分这一位: [temp.inst]/8 + D303 —— 实例的**成员体**在全部顶层声明
    /// 之后才构建, 体里那次使用不参与「声明之前要能定尺寸」这条约束; 而体的模板
    /// 实参可能正是包围类自己的嵌套实体 ([temp.local]/1), 于是这枚请求的实例必须
    /// 落在包围类**之后**。顶层/签名里的请求没有这条自由度, 照旧在前。
    from_body: bool,
}

/// 桥接入口错误
#[derive(Debug, Clone)]
pub enum NativeError {
    /// HIR/Sema 阶段不支持的 C++ 特性 (auto-mode 应 fallback legacy)
    Unsupported(String),
    /// 内部不一致 (owner class 缺失等)
    Internal(String),
}

impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NativeError::Unsupported(s) => write!(f, "native backend unsupported: {}", s),
            NativeError::Internal(s) => write!(f, "native backend internal error: {}", s),
        }
    }
}

impl std::convert::From<LowerIrError> for NativeError {
    fn from(e: LowerIrError) -> Self {
        match e {
            LowerIrError::Unsupported(s) => NativeError::Unsupported(s),
            LowerIrError::Internal(s) => NativeError::Internal(s),
        }
    }
}

/// 桥接结果: 已生成的可走 C 主流水线的 ast::Program
pub struct NativeLowered {
    pub prog: ast::Program,
    pub vtables: Vec<(String, Vec<crate::cpp::lower_ir::VTableEntry>)>,
    pub rodata: Vec<String>,
}

// === Stage 8: 模板实例化 ===

/// 模板函数实例化后的 C 名字: `identity<int>` -> `__dcc_tplfn_identity_<cand>_int`
///
/// M51: 必须带重载候选下标 `cand`: 同名同实参的两个候选 (如带 `requires`
/// 的那个和不带的那个) 推导结果完全一样, 不带下标会让它们撞同一个符号,
/// 重载选择结果错 (g++ 交叉验证时发现).
fn tplfn_c_name(name: &str, cand: usize, args: &[MangleType]) -> String {
    use crate::cpp::template::type_key;
    let keys: Vec<String> = args.iter().map(type_key).collect();
    // 名字是**规范名** (可能带命名空间, 如 `std::print`), 而这里要的是一个 C
    // 标识符: `::` 必须展平 (与 `template::instantiated_class_name` 同一规则),
    // 否则产出 `__dcc_tplfn_std::print_...` 这种非法符号。
    let flat = name.replace("::", "_");
    format!("__dcc_tplfn_{}_{}_{}", flat, cand, keys.join("_"))
}

/// D114: 成员别名链解析的深度上界。递进只沿「别名 -> 目标」一条路走, 环 (`A -> B -> A`)
/// 与过长链在一律保留原名 —— 保留即交给依赖判定保守拦下, **绝不无限展开也绝不猜**。
const ALIAS_RESOLVE_DEPTH: u8 = 8;

/// 从声明列表中收集所有模板声明, 构建 TemplateRegistry.
///
/// M51: 同时记录每个模板/概念的**定义锚点** = 其前面存活的 (不会被
/// `filter_template_decls` 剔除的) 顶层声明个数. 实例化出来的类/函数必须
/// 插回定义点之后: C++ 要求类定义先于使用, 而实例化类体里又会出现源码中
/// 在模板**之前**声明的类型 (如 `std::vector` 头里 `extern "C"` 块内的
/// `struct dccpp_vector;`). 把所有实例无条件排在最前会让他们找不到.
///
/// D204: `pub(crate)` 只为测试可见 —— 「省略默认实参 vs 写全实参必须算同一个特化」
/// 这类身份判据要问的就是**这张表本身**, 而 Step 0 的填充规则 (命名空间前缀、
/// 定义锚点、前置声明默认实参并入) 没有任何测试替身可以复制。
pub(crate) fn collect_templates(decls: &[CppDecl]) -> TemplateRegistry {
    let mut reg = TemplateRegistry::default();
    let mut live = 0usize;
    for d in decls {
        collect_templates_from_decl(d, live, "", &mut reg);
        if !is_template_like_decl(d) {
            live += 1;
        }
    }
    reg
}

/// 发射项的 (类别标签, 名字) —— 诊断专用。非 `Class` 的发射项同样要有可读身份,
/// 否则「哪一条边把锚点抬上去的」在 `DCC_TPL_DEBUG` 里根本看不见。
fn decl_kind_name(d: &CppDecl) -> (&'static str, String) {
    match d {
        CppDecl::Class(c) => ("class", c.name.clone()),
        CppDecl::FreeFn { name, .. } => ("fn", name.clone()),
        CppDecl::Namespace { name, .. } => ("namespace", name.clone().unwrap_or_default()),
        CppDecl::Typedef { name, .. } => ("typedef", name.clone()),
        CppDecl::Template { decl, .. } => (
            "template",
            template_entity_name(decl).unwrap_or_default(),
        ),
        CppDecl::PartialSpec { .. } => ("partialspec", String::new()),
        CppDecl::FullSpec { class, .. } => ("fullspec", class.name.clone()),
        _ => ("other", String::new()),
    }
}

/// 会被 `filter_template_decls` 从输出声明序列中剔除的模板声明
fn is_template_like_decl(d: &CppDecl) -> bool {
    matches!(
        d,
        CppDecl::Template { .. } | CppDecl::PartialSpec { .. } | CppDecl::Concept { .. }
    )
}

/// 取模板实体名 (类模板 / 函数模板)
fn template_entity_name(d: &CppDecl) -> Option<String> {
    match d {
        CppDecl::Class(c) => Some(c.name.clone()),
        CppDecl::FreeFn { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// 递归从单个声明中收集模板
///
/// `ns_prefix` 是当前所在的**限定前缀** (命名空间 / 外层类, `::` 连接, 可为空)。
/// 它有两个用途: 模板名按源码书写形态登记 (`std::vector` 与 `vector` 是两个键,
/// 使用点写哪个就查哪个), 普通类的编译期常量表同理 (`<type_traits>` 里的
/// `true_type` 要靠它折 `is_pointer<T*>::value`)。
fn collect_templates_from_decl(
    d: &CppDecl,
    anchor: usize,
    ns_prefix: &str,
    reg: &mut TemplateRegistry,
) {
    /// 拼接限定前缀 (`""` + `"std"` = `"std"`, `"std"` + `"vector"` = `"std::vector"`)
    fn join_prefix(prefix: &str, name: &str) -> String {
        if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}::{name}")
        }
    }
    /// D268: 一条模板**声明**的登记名 = 声明身份 (`声明命名空间链 :: 模板名`)。
    ///
    /// 与 `register_with_prefix` 同一判据 (`name` 自己已带 `::` 时说明书写点就是
    /// 限定名, 如类外显式特化 `template <> struct wi::int_traits<X> {}`, 不再叠加
    /// 前缀), 目的是「一条声明 = 一条记录 = 一个实体」: 使用点无论写裸名还是限定名,
    /// 都经 `TemplateRegistry::canonical_name` 归到这一条, 实例类名与缓存 key 因此
    /// 与书写形态无关。
    fn declared_template_name(prefix: &str, name: &str) -> String {
        if prefix.is_empty() || name.contains("::") {
            name.to_string()
        } else {
            join_prefix(prefix, name)
        }
    }
    match d {
        CppDecl::Template {
            params,
            decl,
            requires,
            ..
        } => {
            // M51: `template <typename T> concept Integral = ...;` 的实体是
            // Concept: 它不是可实例化模板 (`decl_from` 不认它), 但约束体必须
            // 进入概念表, 否则使用点的 `requires Integral<T>` 永远查不到定义.
            if let CppDecl::Concept { name, body_text } = &**decl {
                let names: Vec<String> = params.params.iter().map(|p| p.name.clone()).collect();
                reg.register_concept(name, &names, body_text);
                reg.set_anchor(name, anchor);
                return;
            }
            // M53: 别名模板 (`template <...> using X = T;`, [temp.alias]) 既不是
            // 类模板也不是函数模板: 使用点已在 parser 类型解析处展开成目标类型,
            // 这里若再注册, 就得到一个永远实例化不出类体的伪类模板
            // (`__dcc_template_enable_if_t_...`).
            if let CppDecl::Typedef { name, target } = &**decl {
                // D101: 区分"别名模板"与"类模板的前置声明". 后者的体是自指占位
                // `Typedef { target: Class(X), name: X }` (与 sema / register_alias_template
                // 同一判据): 它没有类体可实例化, 不能 `register` 成类模板, 但它确实
                // 声明了一个类模板 —— 记下末段裸名 + 元数 + 命名空间前缀, 供 sema
                // convert_type 在元数合法且无跨命名空间歧义时把 `X<args>` 特化登记
                // 成不完整类 (详见 `FwdClassTemplate`). 真正的别名模板不记.
                if matches!(target, MangleType::Class(t) if t == name) {
                    // D204: 前置声明的类模板**从不** `register` (上面那条分支), 所以它的
                    // 形参名只能在这里记下 —— 形参名是依赖名 ([temp.dep.type]), 实参折叠
                    // 绝不能把它归一成某个同名的命名空间类型 (`gcc/wide-int.h:427` 的
                    // `template <typename T> struct int_traits;` 正是「只有前置声明的主模板」
                    // 这一形)。
                    reg.note_formal_names(params.params.iter().map(|p| p.name.clone()));
                    // 变参形参使元数区间向两端开放: 最少 0、最多不限。
                    let has_pack = params.params.iter().any(|p| p.is_pack);
                    let required = if has_pack {
                        0
                    } else {
                        params.params.iter().filter(|p| p.default.is_none()).count()
                    };
                    let total = if has_pack { usize::MAX } else { params.params.len() };
                    // D106: 记下前置声明上的默认模板实参 (形参名 -> 默认), 供后续
                    // 定义 `register` 时并回形参表 (见 `FwdClassTemplate::defaults`)。
                    let defaults: Vec<(String, MangleType)> = params
                        .params
                        .iter()
                        .filter_map(|p| p.default.clone().map(|d| (p.name.clone(), d)))
                        .collect();
                    reg.fwd_class_templates
                        .entry(name.clone())
                        .or_default()
                        .note(ns_prefix, required, total, defaults);
                }
                return;
            }
            // 模板名按**限定形态**补登记一份: 注册表主键是不带前缀的短名
            // (`parser::parse_template_decl` 的既有口径), 而 `std::is_pointer<…>`
            // 这类使用点写的是限定名; 两个键指向同一条模板声明才不会出现
            // 「短名能实例化、限定名不能」的分裂。
            reg.register_with_prefix(ns_prefix, params, requires, decl);
            if let Some(n) = template_entity_name(decl) {
                reg.set_anchor(&n, anchor);
                if !ns_prefix.is_empty() {
                    reg.set_anchor(&join_prefix(ns_prefix, &n), anchor);
                }
            }
            // 递归收集嵌套模板
            let inner_prefix = match &**decl {
                CppDecl::Class(c) => join_prefix(ns_prefix, &c.name),
                _ => ns_prefix.to_string(),
            };
            collect_templates_from_decl(decl, anchor, &inner_prefix, reg);
        },
        CppDecl::Concept { name, body_text } => {
            // 无模板头的裸概念 (形式上合法, 无自变量可绑定)
            reg.register_concept(name, &[], body_text);
            reg.set_anchor(name, anchor);
        },
        CppDecl::PartialSpec {
            params,
            pattern_text,
            decl,
        } => {
            if let CppDecl::Class(c) = &**decl {
                let names: Vec<String> = params.params.iter().map(|p| p.name.clone()).collect();
                // D268 [basic.link]/2-3: 一条偏特化声明在声明作用域里只引入**一个**
                // 实体, 登记表也必须只有**一条**记录。旧版按书写形态登记两份
                // (裸名 + 限定名), 而 `pick_partial` 查的是规范名 —— 裸名那份永远
                // 查不到, 却仍向 `declared_prefixes_of` 投出一票 `""` (全局), 把
                // 「唯一非空前缀」这条归一判据打成歧义, 于是同一特化的两种书写
                // 各自算出不同的实例名。锚点仍两份都记 (`anchor_of` 自带归一,
                // 双记只是历史调用方的便利, 不参与类型身份)。
                reg.register_partial(
                    declared_template_name(ns_prefix, &c.name),
                    &names,
                    pattern_text.clone(),
                    decl,
                );
                reg.set_anchor(&c.name, anchor);
                if !ns_prefix.is_empty() {
                    let q = join_prefix(ns_prefix, &c.name);
                    reg.set_anchor(&q, anchor);
                }
            }
        },
        // G13: Collect full specializations
        CppDecl::FullSpec {
            specific_args,
            has_body,
            class,
        } => {
            // D201: [temp.spec]/6 允许「先声明显式特化、之后再定义」。声明形态
            // (`template<> class allocator<void>;`, 替身头 `bits/memoryfwd.h:66`)
            // **不是实体**: 它的 `class.members` 恒空, 一旦进了 `full_specs`,
            // `find_full_spec` 就会把它当成真特化体命中 —— `allocator<void>`
            // 静默退化成 1 字节空类 (错值而非错码)。既不注册、也不 `set_anchor`
            // (锚点按主模板名记账, 声明点通常远早于定义点, 记下会把实例化插入点
            // 一起提前)。后到的定义体照常只注册一枚, 于是「同一条特化只有一个
            // 定义」是结构性的, 不需要第二份合并真源。
            if !*has_body {
                return;
            }
            // D268 [basic.link]/2-3 + [temp.spec]/4: 与偏特化同一条判据 —— 一条显式
            // 特化声明只引入一个实体, 因此只登记**一条**记录, 名字取声明身份
            // (`声明命名空间链 :: 模板名`), 不再按使用点书写形态补登记第二份。
            // 双记是 `wi::int_traits<T>` 与 `int_traits<T>` 分裂成两枚类实体的直接
            // 成因: 两份记录都能被 `find_full_spec` 命中 (取决于使用点怎么写),
            // 各自的实例名 `__dcc_template_wi_int_traits_*` /
            // `__dcc_template_int_traits_*` 于是同时存在, 而派生实例的基类子句只
            // 会引用其中一枚 —— 另一枚从未发射 → `base class '…' not found`
            // (实测 generator 18/34 TU 首错, 真源 `gcc/wide-int.h:1744`)。
            reg.register_full(
                declared_template_name(ns_prefix, &class.name),
                specific_args.clone(),
                class,
            );
            reg.set_anchor(&class.name, anchor);
            if !ns_prefix.is_empty() {
                let q = join_prefix(ns_prefix, &class.name);
                reg.set_anchor(&q, anchor);
            }
        },
        CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
            let inner = match name {
                Some(n) => join_prefix(ns_prefix, n),
                // 匿名命名空间不引入可书写的限定前缀
                None => ns_prefix.to_string(),
            };
            for d in body {
                collect_templates_from_decl(d, anchor, &inner, reg);
            }
        },
        // D168: `extern "C"` / `extern "C++"` 块与 Namespace 同路递归下降。
        // libstdc++ 头几乎整份包在 `extern "C++" { namespace std { ... } }` 里,
        // 缺本臂时块内**全部**类模板不进注册表 (实测语料仅剩块外 2 枚), 依赖
        // 别名到 sema 才具体化的 `integral_constant<bool, N>` 便无人实例化 →
        // `unknown class type: __dcc_template_integral_constant_bool_n1`
        // (errors.ii 首错)。与 D167 `filter_template_decls` 的 `RawExternC`
        // 递归是同一处「extern-C 块未下降」遗漏的两半, 形状与 Namespace 完全一致。
        CppDecl::RawExternC(_text, inner) => {
            for d in inner {
                collect_templates_from_decl(d, anchor, ns_prefix, reg);
            }
        },
        CppDecl::Class(c) => {
            // 普通 (非模板) 类的编译期常量表: 模板实参位置的 `Cls::value`
            // 靠它折叠 (见 `TemplateRegistry::fold_args`)。
            reg.index_plain_class(ns_prefix, c);
            let inner = join_prefix(ns_prefix, &c.name);
            for m in &c.members {
                // 类体内的 typedef 是**依赖名** (`enable_if` 里的 `typedef T type;`
                // 含义随实例实参变化), 不能当全局别名登记: 收进全局表后所有
                // `X::type` 共用一个目标类型, [temp.deduct]/8 的“依赖名是否存在”
                // 判据反而失真。名字本身已由 `collect_member_names` 记录。
                if matches!(m, CppDecl::Typedef { .. }) {
                    continue;
                }
                collect_templates_from_decl(m, anchor, &inner, reg);
            }
        },
        // typedef / using 别名: 记下名字 → 目标类型, 供常量折叠和成员查找展开
        // 继承链 (`: true_type` 里的 `true_type` 不是类名, 见
        // `TemplateRegistry::type_aliases`)。
        CppDecl::Typedef { name, target } => {
            reg.index_type_alias(ns_prefix, name, target);
        },
        _ => {},
    }
}

/// 重命名模板函数实例化后的函数名
fn rename_tpl_fn_inst(decl: &CppDecl, name: &str, cand: usize, args: &[MangleType]) -> CppDecl {
    let new_name = tplfn_c_name(name, cand, args);
    match decl {
        CppDecl::FreeFn {
            ret,
            name: _,
            params,
            body,
            is_noexcept,
            trailing_ret_type,
            is_static,
            is_inline: _,
        } => CppDecl::FreeFn {
            ret: ret.clone(),
            name: new_name,
            params: params.clone(),
            body: body.clone(),
            is_noexcept: *is_noexcept,
            trailing_ret_type: trailing_ret_type.clone(),
            // D-LINKAGE: 单态化出来的模板函数**必然**是模糊链接 ([temp.inst]/1
            // + [basic.link]/6: 函数模板的特化有 vague linkage), 与源模板有没有写
            // `inline` 无关 —— g++ 对 `template<class T> T tpl(T)` 实例发 `W`。
            // dcc 实测 (两个 TU 各 `#include` 同一头再各调一次) 在改前发的是两个
            // 强 `T __dcc_tplfn_tpl_helper_0_int` => `multiple definition`。
            // `static` 源模板的内部链接仍然优先 (sema 的 linkage 合并取 Internal)。
            is_static: *is_static,
            is_inline: true,
        },
        // D251: 静态成员函数模板的单态化产物是**一个函数实体** ([basic.def.outside]/1 +
        // [temp.inst]/1); 静态成员本来没有 `this` ([class.static.data]/1), 所以按顶层
        // FreeFn 发出即可被 sema 与链接层照常处理。这里 `is_static` 取 false: 成员声明上
        // 的 `static` 说的是「无 this」, 不是内部链接 —— 模板特化是模糊链接
        // ([temp.spec]/6 + [basic.link]/6), 与上面 FreeFn 支同一判据。
        CppDecl::MemberFn {
            ret,
            params,
            body,
            is_noexcept,
            ..
        } => CppDecl::FreeFn {
            ret: ret.clone(),
            name: new_name,
            params: params.clone(),
            body: body.clone(),
            is_noexcept: *is_noexcept,
            trailing_ret_type: None,
            is_static: false,
            is_inline: true,
        },
        other => other.clone(),
    }
}

/// 扫描声明中的模板类型引用 + 调用点模板实参推导, 产出实例化声明.
///
/// M51 重写要点:
/// 1. **工作表**: 旧实现每轮重新全量扇描 `all_decls` (含已实例化结果),
///    n 层嵌套模板就是 O(n^3~n^4) (解析超深嵌套模板时表现为挂起).
///    现在每个声明恰好出队一次, 类型树也只走一遍 → 线性.
/// 2. **隐式实参推导**: `identity(42)` 这类没有显式模板实参的调用也要触发
///    函数模板实例化 (旧实现只认 `foo<int>(...)`, 于是 concept / SFINAE
///    夹具全栽在 "undeclared identifier").
///
/// 返回 `(改写后的原始声明, [(定义锚点, 实例化声明)])`: 调用点被改写成单态化
/// 后的 C 链接名, 因此**原始声明列表也必须递回** (不只是实例化结果).
fn instantiate_templates_from_decls(
    reg: &mut TemplateRegistry,
    decls: &[CppDecl],
) -> Result<InstantiatedDecls, NativeError> {
    // D112: 预收集本 TU 全体模板形参名 (依赖类型的单一真源, [temp.dep]),
    // 供 `fn_call_site` 判定实参是否仍是裸形参。必须在 `reg` 被搬进结构体前算。
    // m-3 返工: 一并收集偏特 (partials) 的形参名，去掉「只靠 primary 偶然覆盖」。
    let dep_params: HashSet<String> = reg
        .templates
        .iter()
        .flat_map(|t| t.param_names.iter().cloned())
        .chain(
            reg.partials
                .iter()
                .flat_map(|p| p.param_names.iter().cloned()),
        )
        .collect();
    // D195: 别名表在实例化循环外建一次 (它只描述源声明, 不随实例增长)。
    let mut alias_map = HashMap::new();
    collect_scope_typedefs(decls, &mut alias_map);
    let aliases = std::rc::Rc::new(alias_map);
    let mut r = TplResolver {
        reg,
        env: TplEnv::from_decls(decls),
        seen_class: HashSet::new(),
        seen_fn: HashSet::new(),
        fn_slot: HashMap::new(),
        out: Vec::new(),
        deps: Vec::new(),
        current_out: None,
        pending: Vec::new(),
        caps: Vec::new(),
        rewritten: Vec::with_capacity(decls.len()),
        in_template_body: false,
        body_local_types: Vec::new(),
        no_match: None,
        dep_params,
        point: InstPoint::default(),
        in_class_ctx: false,
        current_is_class: false,
        after: Vec::new(),
        body_derived: false,
        aliases,
        // 工作表初值: 每个顶层声明带上它的**使用点下标** (`collect_templates`
        // 的 `live` 同一坐标系: 只数非模板顶层声明, 才与 `filter_template_decls`
        // 之后的序列对齐)。
        queue: {
            let mut q = Vec::with_capacity(decls.len());
            let mut live = 0usize;
            for decl in decls {
                q.push(QueueItem {
                    in_template_body: matches!(decl, CppDecl::Template { .. }),
                    decl: decl.clone(),
                    out_index: None,
                    point: InstPoint {
                        top: live,
                        ns: Vec::new(),
                        from_body: false,
                    },
                });
                if !is_template_like_decl(decl) {
                    live += 1;
                }
            }
            q
        }
        .into(),
    };
    let dbg_tpl_refs = std::env::var("DCC_TPL_DEBUG").is_ok();
    while let Some(mut item) = r.queue.pop_front() {
        r.in_template_body = item.in_template_body;
        // M53: 处理某实例期间新发现的实例都**被它依赖** (调用方 → 被调方),
        // 记一条边, 供 emit_order 做后序拓扑 (见该函数注释).
        r.current_out = item.out_index;
        // D307: 本项的语境决定新实例的边方向 (类的成员体在最后才构建 ⇒ 反向边)。
        r.current_is_class = matches!(item.decl, CppDecl::Class(_));
        // D307: `item.point.from_body` 描述的是「谁**第一次**要求了这枚实例」, 不是
        // 这一项自己的使用点性质, 所以每一项都必须按**顶层声明**重新起算 —— 否则一枚
        // 在别人体里被请求到的实例类, 它自己**字段类型**的布局请求也会被当成来自体,
        // 把字段拉到它自己之后 (`invalid use of incomplete type '__dcc_template_mid_int'
        // (字段 'm' of __dcc_template_top_int …)`, 实测 `top<int> t;` 在 `main` 体里)。
        // 与 D288 在下面清 `in_class_ctx` 同一手法, 同一个理由。
        item.point.from_body = false;
        // D308: 类实例的成员体里那个依赖型块作用域类, 必须在**两条收集器看见这个体
        // 之前**就按本实例的实参重造并改名 (见该函数注释: 改名之后 `vec<U′, …>` 那次
        // 请求才不再被 D264 的「块作用域类型不属于本 TU」判据挡掉, 而它又必须先在
        // 包围类这一遍里完成布局)。
        if let CppDecl::Class(cc) = &mut item.decl {
            if is_instance_class_name(&cc.name) {
                recreate_instance_block_scope_classes(cc);
            }
        }
        r.pending.clear();
        r.after.clear();
        // 本项自身的实例化点: 项内**任何**使用点 (调用点推导 / 嵌套实例) 都
        // 属于这一层, 命名空间链由下面两个走查器在各自递归里逐段补上。
        r.point = item.point.clone();
        // 1) 类模板引用 (内层先于外层, 见 collect_template_refs_from_type 后序);
        // 已入过表的 key 整棵子树跳过, 避免深嵌套类型被反复全量展开
        let mut sink = RefSink {
            point: item.point.clone(),
            aliases: r.aliases.clone(),
            alias_depth: 0,
            vars: vec![HashMap::new()],
            local_ty_scopes: vec![Vec::new()],
            items: Vec::new(),
        };
        collect_template_refs_from_decl(&item.decl, &r.seen_class, &mut sink);
        let mut refs = std::mem::take(&mut sink.items);
        // D269: 类外成员定义的限定前缀 `Tpl<实参>::m` 也是一个完整性使用点
        // (见 [`outside_class_prefix_ref`])。它走 sink 之外的这条路, 因为实参文本
        // 只有注册表能换成与使用点同一份编码; 去重与 D264 的块作用域类型守卫都在
        // `instantiate_class_ref` 里, 与收集器推的引用完全同法。
        let outside_ref = outside_class_prefix_ref(r.reg, &item.decl);
        if dbg_tpl_refs {
            if let CppDecl::MemberFn { class, .. } = &item.decl {
                eprintln!(
                    "[tpl] d269-probe class={class:?} ref={:?}",
                    outside_ref.as_ref().map(|(n, a)| TemplateRegistry::key_for(n, a))
                );
            }
        }
        if let Some((name, args)) = outside_ref {
            if !r.seen_class.contains(&TemplateRegistry::key_for(&name, &args)) {
                refs.push((name, args, item.point.clone()));
            }
        }
        // D264: 上面那条 walk 见过的块作用域类型名, 现在交给「调用点推导」那一路
        // (`r.decl` 在下面, 它不经 `push_ref`, 看不见这批名字)。非模板项必须清空,
        // 否则上一个项的名字会把这一项**真实**的实例化请求错误跳过。
        r.body_local_types = if item.in_template_body {
            sink.flatten_local_types()
        } else {
            Vec::new()
        };
        // #43 的判据: 「落位边缺失」的唯一上游就是「这一项**收集到几条**类引用」。
        // 函数模板实例的体是 `v->space (n)` 时, 引用要从形参表 (`enter_fn_scope`) 里
        // 拿到 `v` 的类型才生得了 —— 先确认这一项到底进没进 FreeFn 臂、进了几条。
        if dbg_tpl_refs {
            let (k, nm) = decl_kind_name(&item.decl);
            // #43: n=0 的两种成因必须分开 —— 「体根本没带进来」与「带了体但一条引用
            // 都没收集到」是完全不同的修法 (前者在实例化产物里, 后者在收集端的臂里)。
            let body_info = match &item.decl {
                CppDecl::FreeFn { body, .. } => format!(
                    "is_decl={} stmts={}",
                    body.is_decl,
                    body.stmts.len()
                ),
                _ => String::new(),
            };
            eprintln!(
                "[tpl] refs item#{} {} {} n={} {}",
                item.out_index.map(|v| v.to_string()).unwrap_or_else(|| "src".to_string()),
                k,
                nm,
                refs.len(),
                body_info
            );
        }
        for (name, args, point) in refs {
            r.point = point;
            r.instantiate_class_ref(&name, &args);
        }
        // D239: 基类子句所指的实例必须是**本项的依赖**, 即使它早已实例化过。
        // `collect_template_refs_from_*` 对已入表的 key 整棵子树跳过 (M51 为深嵌套
        // `Wrap<…>` 加的复杂度短路) —— 那条短路本该只省掉「再实例化一遍」, 却把
        // **依赖边**一起省掉了: `emit_order` 完全按 `deps` 排「被依赖者在前」, 少了
        // 这条边就会排出
        //   out#56  __dcc_template_auto_vec_p_char_n0   bases=[vec]
        //   out#120 __dcc_template_vec_p_char_va_heap_vl_ptr
        // (实测 `genattr.cc` + `DCC_D239_TRACE`), 于是 sema 按序构建派生类时基类还
        // 只有前置符号 ⇒ `base class '…' is incomplete` (generator 21/26 TU 首错)。
        // 名字换算仍走 `instance_class_name` 这一条真源 (与使用点/实例命名同源)。
        {
            let mut base_inst_idx: Vec<usize> = Vec::new();
            if let CppDecl::Class(c) = &item.decl {
                for b in &c.bases {
                    let Some(args) = &b.template_args else { continue };
                    let Some(nm) = r.reg.instance_class_name(&b.name, args) else {
                        continue;
                    };
                    if let Some(idx) = r
                        .out
                        .iter()
                        .position(|(_, _, d)| matches!(d, CppDecl::Class(cc) if cc.name == nm))
                    {
                        if idx != r.current_out.unwrap_or(usize::MAX) && !base_inst_idx.contains(&idx)
                        {
                            base_inst_idx.push(idx);
                        }
                    }
                }
            }
            if item.out_index.is_some() {
                // D239: 依赖边 (实例派生自实例)。
                for idx in base_inst_idx {
                    if !r.pending.contains(&idx) {
                        r.pending.push(idx);
                    }
                }
            } else {
                // D244: 原生类派生自某个模板实例时, 那个实例**必须落在这个原生类之前**
                // —— 它不是实例, 没有 `deps` 可挂, 只能记一条「落位上界」, 由
                // `finalize_out` 连同它的被依赖者一起上提 (见 `TplResolver::caps`)。
                for idx in base_inst_idx {
                    r.caps.push((idx, item.point.top));
                }
            }
        }
        // 2) 函数模板调用 (显式实参 + 隐式推导), 就地改写被调名
        r.point = item.point.clone();
        // D288: 每一项的走查都从**顶层**开始, 上一项留下的完整类上下文位必须清零,
        // 否则顶层声明里的调用会被误判成类体内的调用而延后落位。
        r.in_class_ctx = false;
        r.decl(&mut item.decl);
        if let Some(i) = item.out_index {
            r.deps[i].append(&mut r.pending);
            // D307: 反向边 —— 体里请求到的那枚实例**依赖包围类** (它的模板实参可能
            // 正是这个类的嵌套实体 / 成员别名), 所以包围类必须先发射。
            for j in std::mem::take(&mut r.after) {
                if j != i && !r.deps[j].contains(&i) {
                    r.deps[j].push(i);
                }
            }
            r.out[i].2 = item.decl;
        } else {
            r.rewritten.push(item.decl);
        }
    }
    r.current_out = None;
    // M51: 全部候选被剔除的调用点 = 硬错误 (不能像以前那样静默漏过).
    if let Some(msg) = r.no_match.take() {
        return Err(NativeError::Unsupported(msg));
    }
    // G12/M52: 参数包摊平失败 = 硬错误. 它不能伪装成"候选集为空 (SFINAE)",
    // 也不能默默丢掉实例 (那会在下游变成莫名的未定义符号).
    if let Some(msg) = r.reg.pack_expand_error.take() {
        return Err(NativeError::Unsupported(format!("parameter pack expansion failed: {msg}")));
    }
    let out = r.finalize_out();
    Ok((r.rewritten, out))
}

/// M53: 把 `out` 按依赖边 (`deps[cur] = cur 依赖的实例下标`) 排成
/// **被依赖者在前** 的发射序列, 并把每个实例的锚点收紧为
/// "自身与全部传递依赖里最小的锚点", 使下游那条按锚点的稳定排序
/// 不会把调用方重新排到被调方之前.
/// 诊断用: 在 `n` 的被依赖者里找出把锚点抬到 `want` 的那一枚 (`finalize_out` 的
/// `raise#` 行需要指名道姓, 只知道「抬到 473」看不出是谁抬的)。
fn best_child(n: usize, deps: &[Vec<usize>], eff: &[usize], want: usize) -> usize {
    deps[n]
        .iter()
        .copied()
        .find(|&c| eff[c] == want)
        .unwrap_or(usize::MAX)
}

fn emit_order(out_len: usize, deps: &[Vec<usize>]) -> Vec<usize> {
    // 0 = white (未访问), 1 = gray (在栈上), 2 = black (已发射)
    let mut state = vec![0u8; out_len];
    let mut order = Vec::with_capacity(out_len);
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for root in 0..out_len {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        stack.push((root, 0));
        while let Some((node, child_i)) = stack.pop() {
            if let Some(&child) = deps.get(node).and_then(|d| d.get(child_i)) {
                stack.push((node, child_i + 1));
                // gray 后端 = 环 (互相递归的模板), 忽略该回边保证终止
                if state[child] == 0 {
                    state[child] = 1;
                    stack.push((child, 0));
                }
            } else if state[node] != 2 {
                state[node] = 2;
                order.push(node);
            }
        }
    }
    order
}

/// 工作表一项: 声明 + (若是实例化结果) 它在 `out` 里的下标
struct QueueItem {
    decl: CppDecl,
    out_index: Option<usize>,
    /// 本项是否是一个原始模板声明 (体里名字仍是形参)
    in_template_body: bool,
    /// 本项 own 的实例化点 (顶层下标 + 命名空间链)
    point: InstPoint,
}

/// D107: 直接基类的源形态 —— (基类名, 可选模板实参)。
///
/// 基类名保留源码里写的名字 (`"Base"`); 当基类是**类模板特化**
/// (`struct D : Base<int>`) 时实参一并记下, 供守卫用 `reg.instance_class_name`
/// 换算成成员名表实际的实例化键 (见 [`TplEnv::class_bases`])。
type ClassBaseRef = (String, Option<Vec<MangleType>>);

/// D295: 一条成员运算符候选 (`op 的 mangle 编码名`, `this` 的 const 位, 形参数,
/// 返回类型)。编码名取 `Operator::encode_name()` (与注册侧符号名同一真源:
/// `format!("operator{}", op.encode_name())`), 所以 `[]` 是 `"ix"`。
/// 形参数含隐式 `this` 之外的全部形参 (成员运算符的 `operator[] (unsigned int)` = 1)。
type ClassOpEntry = (&'static str, bool, usize, MangleType);

/// 调用点模板实参推导所需的轻量类型环境.
///
/// sema 是类型信息的唯一真源, 但函数模板的隐式实例化必须发生在 sema **之前**
/// (native 后端是 AST 级单态化), 所以这里只重建"从实参类型反推模板形参"
/// 必需的那部分名字: 全局变量 / 函数返回类型 / 作作用域内局部变量与形参 /
/// 当前类数据成员. 推不出类型就不做隐式实例化 (退回给 sema 按普通名字查找).
struct TplEnv {
    /// 顶层 (含 namespace) 变量名 -> 类型
    globals: HashMap<String, MangleType>,
    /// 已有非模板函数名 -> 形参个数: 命中则不做模板推导,
    /// 让 sema 的常规重载决议接手 (非模板函数优先于模板)
    plain_fns: HashSet<String>,
    /// 函数名 -> 返回类型 (供嵌套调用 `identity(f(1))` 的实参类型推导)
    fn_ret: HashMap<String, MangleType>,
    /// 类名 -> 数据成员名 -> 类型
    class_fields: HashMap<String, HashMap<String, MangleType>>,
    /// M53: 类名 -> 成员函数名 -> 返回类型
    ///
    /// 与 `fn_ret` 同源但按类分名: 实例化类里 `Holder<int>::get` 的返回类型
    /// 是 `int`. 有了它, 嵌套函数模板调用才能把 `id(h.get())` 这种
    /// **“实参本身是成员调用”** 的形态推出实参类型 (之前返回 None 而
    /// 静默不实例化, 最后变成 sema 的 `undeclared identifier: id`).
    class_mfns: HashMap<String, HashMap<String, MangleType>>,
    /// D295 [over.sub]/1 + [over.match.oper]/3.2: 类名 -> 该类**成员运算符**的候选表
    /// (`(op 的 mangle 编码名, this 的 const 位, 形参数, 返回类型)`)。
    ///
    /// 「类类型的下标 `E1[E2]` 就是 `E1.operator[](E2)`」这一条在**类型推导通道**里
    /// 原先无处可查: `class_mfns` 只收 `MemberFn` (按成员函数名建键), 运算符那条
    /// `CppDecl::OperatorFn` 整条不进任何表, 于是 `infer_expr_ty` 的下标臂对类类型
    /// 一律返回 `None` (D284 的「不猜」), 实参推不出 ⇒ 模板实参推导静默跳过 ⇒
    /// sema 只剩裸模板名 ⇒ `'fits_shwi_p' not found in qualified name`
    /// (真源 `gcc/rtl.h:2420` 的 `CONST_POLY_INT_COEFFS (x)[i]`, 被下标的
    /// `trailing_wide_ints<NUM_POLY_INT_COEFFS>` 用
    /// `gcc/wide-int.h:1782-1783` 的两枚 `operator[]` 取元素; generator 18/34 TU)。
    /// `None` 只许在**判不出唯一答案**时给出: 两枚 cv 版返回类型不同而调用点对象
    /// cv 又不可见时, 猜一边就是静默错类型。
    class_ops: HashMap<String, Vec<ClassOpEntry>>,
    /// D107: 类名 -> 该类**类体引入的全部成员名** (数据成员 / 成员函数 /
    /// 成员函数模板 / 嵌套类名).
    ///
    /// 这是非限定调用守卫的**单一真源** (不能用 `class_mfns` 侧写: 它只收
    /// `MemberFn`、不含成员函数模板与数据成员, 会漏捣同族静默错值。见
    /// [`fn_call_site`] 的 D107 注释)。由 [`index_class`] 单点填充。
    ///
    /// **短类名局限**: 键是 `c.name` 短名, 同短名不同作用域的类 (`OuterA::Inner`
    /// 与 `OuterB::Inner`、`a::S` 与 `b::S`) 共用一个键; [`index_class`] 因而用**并集**
    /// (extend 而非覆盖) 保证守卫宁多勿漏、绝不静默劫持。代价是同短名兄弟类里本应
    /// 命中全局模板的非限定调用会被误交棒 sema (保守假阴性/过度抑制, 非静默错值)。
    /// 彻底精确需 parser 透传限定路径 (与 D101/D106 同根的系统性局限、独立站), 已登记 §0.3。
    class_member_names: HashMap<String, HashSet<String>>,
    /// D107: 类名 -> 直接基类 (基类名 + 可选模板实参) 列表。非限定名字查找沿
    /// 继承链上溯, 基类同名成员同样遮蔽外层函数模板。由 [`index_class`] 填充。
    /// 存 `template_args` 是因为**类模板特化作基类** (`struct D : Base<int>`,
    /// gcc `wide-int.h` 一族现场) 的成员名表按**实例化名**建键, 源形态基名
    /// (`"Base"`) 命不中; 守卫用 `reg.instance_class_name` 把 (基名, 实参) 换算成
    /// 实例化键后再上栈。
    class_bases: HashMap<String, Vec<ClassBaseRef>>,
    /// D114: 类名 -> (成员别名 (typedef / using) 名 -> 其目标类型, `None` = 冲突不可解析)。
    ///
    /// [temp.dep]/3: 在类模板 `hash_table<Descriptor>` 的定义里, 成员别名
    /// `value_type` (`hash-table.h:376 typedef typename Descriptor::value_type
    /// value_type;`) 是**当前实例的成员**, 其目标在模板实参代入前不是具体类型。
    /// 更关键的是本后端的单态化只替换**模板形参名** (`Descriptor` -> 具体类),
    /// 原先从不替换「类自身成员别名」这类间接依赖名 —— 于是实例 `__dcc_template_
    /// hash_table_...` 的成员体里 `std::move (x)` (`x : value_type`) 推得的实参
    /// 仍是裸别名名 `Class("value_type")`, 被拿去单态化会产出签名含该裸名的伪
    /// 实体 `__dcc_tplfn_std_move_<cand>_value_type`; 而它按**被调模板锚点**插回
    /// 声明流 (早于提供该别名的实例类), sema 在全局作用域解析不到成员别名,
    /// 只能报 `unknown class type: value_type` (GCC generator 组件 19/26 的首错)。
    ///
    /// 本表是这张墙**单一真源的两条出路**:
    ///   1. 目标**已具体** (`struct S { using vt = int; }` -> `Some(Int)`) 就沿本表
    ///      把裸别名名**折成具体类型**再单态化 ([`TplResolver::resolve_member_aliases`]),
    ///      既不产出裸名伪实体, 也**不抑制** 那类本来就能正常实例化的调用 (若只做
    ///      「判依赖 -> 交棒 sema」会把 `id (v)` 也一起拦掉 = 回归);
    ///   2. 目标仍**不可解析** (`value_type` -> `Descriptor::value_type`, 形参未代入)
    ///      才落回 [`Self::type_is_dependent`] 的第二依赖源, 保守不单态化。
    ///
    /// 与 `class_member_names` 同一 posture: 键是**短类名**、同名多作用域类用**并集**,
    /// 但并集只到「名字 -> 目标」这一层: 同一短名下同名别名给出**不同**目标时无法判定
    /// 该用哪个, 直接置 `None` (不可解析) —— 于是它走出路 2 被保守抑制, 宁可不实例化
    /// 也**绝不静默取错另一个类的别名目标**。由 [`index_class`] 单点填充。
    /// 彻底精确需 parser 透传限定路径 (与 D101/D106/D107 同根的系统性局限、独立站)。
    ///
    /// **不覆盖清单** (登记不进的形态 → 折不动 → 退到保守抑制那一条, 绝不 bake)：
    ///   - 函数体内**局部类**的别名 (整条声明被上游降级 `OpaqueStmt`，根本到不了这里);
    ///   - `seed` 不走查未实例化模板体, 故只有类模板**本体**及其嵌套类经
    ///     [`index_class_typedefs_only`] 进表 (偏特/全特类体只在实例化后经 `index_class` 补)。
    class_typedefs: HashMap<String, HashMap<String, Option<MangleType>>>,
    /// D285 [dcl.typedef]/1: TU/命名空间作用域的 `typedef 目标 别名;` → 目标类型。
    ///
    /// 为什么单开一张表 (与上面的 `class_typedefs` 不同源不同键): 那些表全部按**书写名**
    /// 建键, 而 typedef 名与目标类型是同一个类型、两个拼法。GCC `gcc/rtl.h` 的
    /// `typedef struct rtx_def * rtx;` 让形参 `rtx ref` 的类型登记成 `Class("rtx")`,
    /// 于是 `ref->u.fld[N].rt_rtx` 在 `class_fields` 里没有 `rtx` 这个键 —— 整条链推不出
    /// 类型。实测后果不是「报不出来」而是**静默选错重载**: D279 的形参可行性筛在推不出
    /// 类型的位置不否决, 于是 `as_a <rtx> (ref->u.fld[0].rt_rtx)` 选中
    /// `machmode.h` 的 `as_a (machine_mode)`, 返回值变成空指针
    /// (`/tmp/d284/s1.cpp`: g++ 7 / dcc 5)。
    typedefs: HashMap<String, MangleType>,
    /// D114 (CodeReview M1 返工): 本 TU 内**全部成员别名短名**的并集 (不分属哪个类)。
    ///
    /// 为何需要它: [`TplResolver::member_alias_status`] 对**裸名**只能沿「当前类作用域链」
    /// 上溯 (非限定名查找语义), 而调用点在**全局/命名空间作用域**时链是空的 —— 于是
    /// `tpl_id (s.v)` (`v : S::vt`) 这类「实参类型是某个类的成员别名、但调用点不在该类
    /// 体内」的形状两边都不拦: 既折不动、也不判依赖, 裸别名名照旧被 bake 进伪实体签名
    /// (与 D114 原症状同一根因、只是另一个调用点形状)。本表把「这个名字在本 TU 里确实
    /// 是某个类的成员别名」做成 TU 级事实: 裸名链上未命中但在此集内 → [`AliasStatus::Unresolvable`]
    /// (判依赖、保守交棒 sema), 而不是当成「不是别名」照常 bake。只会把「bake」变成「抑制」,
    /// 不改任何现已正确的路径; 代价是同名全局类可能遭保守假阴性 (sema 有完整类型表, 仍能正解)。
    alias_names: HashSet<String>,
    /// 块作作用域栈
    scopes: Vec<HashMap<String, MangleType>>,
    /// 当前成员函数所属类 (None = 自由函数 / 全局上下文)
    class: Option<String>,
}

/// D295: 登记成员运算符候选时, 把它的**返回类型**沿限定链折成目标类型。
///
/// 现场 (`/tmp/d295/r1.cpp` 复现 GCC `gcc/wide-int.h:1777+1782-1783`): 同一个
/// `operator[]` 的 cv 两版, 非 const 版写 TU typedef (`trailing_wide_int` → `SW`),
/// const 版写**实例自己的成员别名** (`typename ints<N>::const_reference`)。
/// [dcl.typedef]/1: 别名与它命名的是同一个类型, 所以「两种书写」不是歧义;
/// 但查询侧 [`member_operator_ret`] 只有 `TplEnv`, 它的 `fold_typedef` 只认 TU 作用域
/// typedef, 吃不动成员别名链 —— 于是把同一个类型当成两个候选而放弃, 下标推不出元素
/// 类型 (真源 18 只 TU 停在 `wi::fits_shwi_p (CONST_POLY_INT_COEFFS (x)[i])`)。
///
/// 折的唯一真源是 [`TemplateRegistry::resolve_type_chain`] (限定依赖名取类型, D212),
/// 本处只是**在注册表还在手边的时刻**问它一次; 折不动 (seed 侧没有注册表、实例未进
/// `inst_cache`、目标仍含形参名) 就原样登记, 查询侧照旧保守放弃 —— 宁可推不出,
/// 绝不猜一个类型进来 (与 D284/D285 同一口径)。
fn fold_operator_ret(
    env: &TplEnv,
    reg: Option<&TemplateRegistry>,
    ret: &MangleType,
) -> MangleType {
    let Some(reg) = reg else {
        return ret.clone();
    };
    let mut cur = ret.clone();
    for _ in 0..ALIAS_RESOLVE_DEPTH {
        let (name, args, tail) = match &cur {
            MangleType::TplMember { name, args, tail } => (name.clone(), args.clone(), tail.clone()),
            _ => break,
        };
        match reg.resolve_type_chain(&name, &args, &tail) {
            Some(target) => cur = env.fold_typedef(&target),
            None => break,
        }
    }
    cur
}

/// M53: 把一个类声明的字段 / 成员函数返回类型索引进环境.
/// `seed` (原始声明) 与 `instantiate_class_ref` (实例化产物) 以前各自写
/// 一遂字段循环, 现在收敛到这里, 避免两边行为漂移.
fn index_class(env: &mut TplEnv, c: &crate::cpp::parser::ClassDecl, reg: Option<&TemplateRegistry>) {
    let mut fields = HashMap::new();
    let mut mfns = HashMap::new();
    // D295: 本类的成员运算符候选 (见 `TplEnv::class_ops`)。
    let mut ops: Vec<ClassOpEntry> = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    // D114: 本类类体引入的成员别名名 -> 目标类型 (依赖判定与解析的共同真源, 见
    // `TplEnv::class_typedefs`)。
    let mut tds: HashMap<String, MangleType> = HashMap::new();
    for m in &c.members {
        match m {
            CppDecl::MemberVar { name, ty, .. } => {
                fields.insert(name.clone(), ty.clone());
            },
            CppDecl::MemberFn { name, ret, .. } => {
                mfns.insert(name.clone(), ret.clone());
            },
            // D295 [over.sub]/1: 成员运算符以前不进任何表, 于是「类类型的下标」在
            // 推导通道里无路可走。`class: None` 是自由运算符, 与本类无关。
            //
            // 返回类型在**登记时**就沿限定链折一次 (见 [`fold_operator_ret`]): 查询侧
            // (`member_operator_ret`) 只有 `TplEnv`, 拿不到注册表, 而「实例自己的成员
            // 别名」这条链的唯一真源是 `TemplateRegistry::resolve_type_chain`。
            CppDecl::OperatorFn {
                class,
                op,
                params,
                ret,
                is_const,
                ..
            } if class.is_some() => {
                ops.push((
                    op.encode_name(),
                    *is_const,
                    params.len(),
                    fold_operator_ret(env, reg, ret),
                ));
            },
            // D107: 成员函数模板同样遮蔽外层同名函数, 必须进守卫的名字集合;
            // 否则成员体内非限定调用它会被自由模板劫持。注意其**两种 AST 形状**:
            //   - 写在类体内的 `template<..> RET f(..)` 经顶层 parse_decl_list
            //     解析, 存成 `Template { decl: FreeFn }` (无 class 注入);
            //   - 写在类外的 `template<..> RET C::f(..)` 由 parser 并回类体,
            //     存成 `Template { decl: MemberFn }`。
            // 两者都是本类的成员函数模板, 都要收进 mfns / 守卫名集合。
            CppDecl::Template { decl, .. } => {
                match &**decl {
                    CppDecl::MemberFn { name, ret, .. } | CppDecl::FreeFn { name, ret, .. } => {
                        mfns.insert(name.clone(), ret.clone());
                    },
                    _ => {},
                }
                // 嵌套类模板: 递归登记内层类自身 (使内层作用域的守卫可命中).
                if let CppDecl::Class(nested) = &**decl {
                    index_class(env, nested, reg);
                }
            },
            // D107: 嵌套具类同样递归登记 (否则内层类作用域的非限定调用因
            // `class_member_names` 无内层键而守卫失效, 墙以另一形状重现).
            CppDecl::Class(nested) => {
                index_class(env, nested, reg);
            },
            _ => {},
        }
        // 类体引入的任何可被非限定引用拦截的名字 (含数据成员 / 嵌套类名 /
        // 成员函数模板) 统一收入集合, 作为守卫单一真源。
        if let Some(n) = member_intro_name(m) {
            names.insert(n);
        }
        // D114: 成员别名名单独成表 (依赖判定与解析的共同真源, 见 `TplEnv::class_typedefs`)。
        // 类体内 `typedef ... value_type;` / `using iterator = ...;` (alias-declaration)
        // 都走 `Typedef`; `using Base::value_type;` (using-declaration) 走 `Using` ——
        // 它把名字引入本类作用域但**目标在另一个类里**, 本表拿不到目标, 以 `None`
        // (不可解析) 显式登记 (CodeReview m2 返工: 不登就会「不是别名」论, 裸名被 bake)。
        if let CppDecl::Typedef { name, target } = m {
            // 同类体内同名别名重复引入 (含嵌套类递归 index 后的并集) 按「后写覆盖」即可:
            // 真正的**跨作用域**冲突在下方并集处统一置 None。
            tds.insert(name.clone(), target.clone());
        }
        if let CppDecl::Using {
            is_namespace: false,
            path,
        } = m
        {
            if let Some(last) = path.last() {
                merge_class_typedef(env, &c.name, last, None);
            }
        }
    }
    env.class_fields.insert(c.name.clone(), fields);
    env.class_mfns.insert(c.name.clone(), mfns);
    // D295: 与 `class_mfns` 同一层、同一按类建键的口径。短名局限 (D107 记过) 在这里
    // 是**安全方向**的: 两个同短名类给出不同返回类型时, 查询侧的「全等才取」判据会
    // 直接放弃 (宁可不推), 不会挑一边 = 静默错类型。
    env.class_ops.insert(c.name.clone(), ops);
    // D107 (三轮 CodeReview Blocker): 本表按**短类名**建键, 而同短名的不同作用域
    // 类 (`OuterA::Inner` 与 `OuterB::Inner`、`a::S` 与 `b::S`) 在 parser 里都携
    // 短名 (`env.class` 也只是短名, 守卫无从区分二者)。若直接 `insert` 覆盖, 后写
    // 一份会把先写那份的成员名集合整段擦掉 -> 守卫在真正需要遮蔽的那份类上看不
    // 到该成员名 -> 同名全局函数模板劫持 = **静默错值** (踩红线)。守卫起点 `env.class`
    // 只有短名, 要**精确**区分必须靠 parser 透传限定路径 (与 D101/D106 同根的
    // 「parser 剥前缀系统性局限」、独立站), 本处先以**并集**消除静默错值: `extend` 而非
    // 覆盖, 只会让遮蔽名集合变大 -> 更多非限定调用交棒 sema (当前类真有该成员则 sema
    // 正确解析、拿则干净硬错), **绝不产生静默错值**, 安侧。残留不精确 (同短名
    // 兄弟类里本应命中全局模板的非限定调用被误交棒 = 保守假阴性/过度抑制) 已登记 §0.3。
    env.class_member_names
        .entry(c.name.clone())
        .or_default()
        .extend(names);
    // D114: 同上一条并集 posture (短类名共用键时宁多勿漏, 绝不覆盖)；但**同名别名给出
    // 不同目标**时并集无法判定该用哪个, 取 `None` (不可解析) 使其退到保守抑制那一条,
    // 绝不静默取另一个类的别名目标 (那会直接是静默错类型)。登记细则见
    // [`merge_class_typedef`] (与 [`index_class_typedefs_only`] 同一真源)。
    for (n, t) in tds {
        merge_class_typedef(env, &c.name, &n, Some(&t));
    }
    let base_refs: Vec<ClassBaseRef> = c
        .bases
        .iter()
        .map(|b| (b.name.clone(), b.template_args.clone()))
        .collect();
    // 同理并集: 同名多作用域类的基类链合并只会让守卫沿链上溯**多**命中几个名字,
    // 仍是安侧 (多做交棒、不会漏遮蔽); `name_hidden_by_current_class` 的 `seen` 自然吸重。
    env.class_bases
        .entry(c.name.clone())
        .or_default()
        .extend(base_refs);
}

/// D114: 成员别名并集登记的**单一真源** (由 [`index_class`] 与
/// [`index_class_typedefs_only`] 共用, 避免两处 posture 漂移)。
///
/// 同短名的不同作用域类 (`OuterA::Inner` 与 `OuterB::Inner`) 共用一个键, 故
/// 同名别名给出**不同**目标时无法判定该用哪个 -> 置 `None` (不可解析), 让它退到
/// 保守抑制那一条; 绝不静默取另一个类的别名目标 (那会直接是静默错类型)。
///
/// `target = None` 也是**显式登记**的一种: 类体内的 using-声明 (`using Base::value_type;`)
/// 把名字引入本类作用域但目标在另一个类里, 本表拿不到 -> 登 `None` 使其被**判依赖**,
/// 而不是被当成「不是别名」照常 bake (CodeReview m2 返工)。
///
/// 无论目标是什么, 别名**短名**都同时进 [`TplEnv::alias_names`] (TU 级事实, 见其文档)。
fn merge_class_typedef(
    env: &mut TplEnv,
    class_name: &str,
    alias_name: &str,
    target: Option<&MangleType>,
) {
    let slot = env
        .class_typedefs
        .entry(class_name.to_string())
        .or_default();
    let incoming = target.cloned();
    match slot.get(alias_name) {
        // 同目标重登记: 幂等, 不动。
        Some(cur) if *cur == incoming => {},
        // 首次登记。
        None => {
            slot.insert(alias_name.to_string(), incoming);
        },
        // 目标不同 (或已被冲突置 None): 保守不可解析。
        Some(_) => {
            slot.insert(alias_name.to_string(), None);
        },
    }
    env.alias_names.insert(alias_name.to_string());
}

/// D114: 只登记「类 (含嵌套类) 的成员别名表」而不填其它任何表。与 [`index_class`]
/// 拆开的原因见 [`TplEnv::seed`] 里的 D114 注释 (不能顺带扩大 D107 守卫的遮蔽集)。
fn index_class_typedefs_only(env: &mut TplEnv, c: &crate::cpp::parser::ClassDecl) {
    for m in &c.members {
        match m {
            CppDecl::Typedef { name, target } => {
                merge_class_typedef(env, &c.name, name, Some(target));
            },
            // CodeReview m2: using-声明形态与 `index_class` 同口径登记为不可解析。
            CppDecl::Using {
                is_namespace: false,
                path,
            } => {
                if let Some(last) = path.last() {
                    merge_class_typedef(env, &c.name, last, None);
                }
            },
            CppDecl::Class(nested) => index_class_typedefs_only(env, nested),
            CppDecl::Template { decl, .. } => {
                if let CppDecl::Class(nested) = &**decl {
                    index_class_typedefs_only(env, nested);
                }
            },
            _ => {},
        }
    }
}

/// D114 (CodeReview M3 防御护栏): 一个类型是否**结构地**出现某个模板形参名 ——
/// 整名命中 (`Class("T")`) 或限定名**首段**命中 (`Class("T::vt")`) 都算。
/// 与 [`TplResolver::type_is_dependent`] 的形参那一条同源, 但**不查别名表**
/// (否则会递归回 [`TplResolver::member_alias_status`]) —— 只回答「名字里还带着形参」。
///
/// 两个用途:
///   1. 折叠前先挡住依赖名 ([`TplResolver::resolve_member_aliases`]) —— 否则「首段是形参」
///      的限定名 `T::vt` 可能被当成「头段短名 `T` 是某个同名具体类」而静默折成那个类
///      的别名目标 = 静默错类型 (踩红线; 别名表按短名建键, 无法区分形参名与同名类);
///   2. 链上聚合时跳过**未代入**的模板别名目标
///      ([`TplResolver::member_alias_status`], CodeReview M2)。
///
/// 写成接受 `dep_params` 的自由函数 (而非方法) 以便直接单测判据本身。
fn mentions_dep_param(dep_params: &HashSet<String>, t: &MangleType) -> bool {
    let hit = |n: &str| {
        let bare = crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n);
        dep_params.contains(bare)
            || bare
                .split("::")
                .next()
                .is_some_and(|head| dep_params.contains(head))
    };
    match t {
        MangleType::Class(n) => hit(n),
        MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
            mentions_dep_param(dep_params, to)
        },
        MangleType::Array(inner, _)
        | MangleType::ArrayDyn(inner, _)
        | MangleType::Complex(inner) => mentions_dep_param(dep_params, inner),
        MangleType::Template { args, .. } => args.iter().any(|a| mentions_dep_param(dep_params, a)),
        // D169/D212: 成员实参表同样可能提及外层形参 (`__conditional<T>::template
        // type<K, V>` 的 K/V), 不查就会把含依赖成员实参的类型误判成非依赖。
        MangleType::TplMember { .. } => {
            // 单一口径 `tpl_all_args`: 链上**每一段**的实参表都要查。
            t.tpl_all_args()
                .into_iter()
                .flatten()
                .any(|a| mentions_dep_param(dep_params, a))
        },
        MangleType::Function { ret, params } => {
            mentions_dep_param(dep_params, ret)
                || params.iter().any(|p| mentions_dep_param(dep_params, p))
        },
        MangleType::VariadicPack(items) => items.iter().any(|i| mentions_dep_param(dep_params, i)),
        _ => false,
    }
}

/// D107: 取一个类体成员向类作用域**引入**的非限定可引用名 (供守卫单一真源).
/// 覆盖数据成员 / 成员函数 / 成员函数模板 (类内 `Template{FreeFn}` 与类外
/// `Template{MemberFn}` 两种形状) / 嵌套类 / 嵌套类模板; 构造/析构/转换
/// 运算符不靠非限定 Ident 调用, 此处不展开。
fn member_intro_name(m: &CppDecl) -> Option<String> {
    match m {
        CppDecl::MemberVar { name, .. } | CppDecl::MemberFn { name, .. } => Some(name.clone()),
        CppDecl::Class(c) => Some(c.name.clone()),
        CppDecl::Template { decl, .. } => match &**decl {
            CppDecl::MemberFn { name, .. } | CppDecl::FreeFn { name, .. } => Some(name.clone()),
            CppDecl::Class(c) => Some(c.name.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// M53: 从表达式类型取出“所属类名” (实例化后的 C 链接名).
fn class_owner_of(t: &MangleType) -> Option<String> {
    match t {
        // D224: 声明子写成 elaborated-type-specifier (`union nested` / `struct S`) 时,
        // `parse_mangle_type` 把 tag 前缀**原样带进** `Class` 的键 (那是 B4 有意的:
        // 下游要靠它区分「首次引入的不完整 tag」与「未声明的名字」)。但这一层的类表
        // (`TplEnv::class_fields` / `class_mfns` / `class_member_names`, 由 `index_class`
        // 按 `ClassDecl.name` 建键) 用的是**裸类名** —— 同一个类的两个书写形态必须是
        // 同一个键, 否则字段查找整条链断在这里。实测 GCC `rtx_def` 的
        // `union u { rtunion fld[8]; } u;` 让 `(insn)->u.fld[7].rt_rtx` 查不到 `fld`,
        // 于是该表达式在模板调用点推不出类型, 整个 `safe_as_a` / `as_a` / `dyn_cast`
        // 一族候选全灭 (generator 组件 18/26 TU 的统一首错)。
        // 裸名↔带 tag 的归一真源是 `sema::elaborated_tag_name` (与 D114 的
        // `resolve_member_aliases` 同一处用法), 不在这里另写一份前缀切分。
        MangleType::Class(n) => {
            Some(crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n.as_str()).to_string())
        }
        MangleType::Template { name, args } => Some(instantiated_class_name(name, args)),
        _ => None,
    }
}

impl TplEnv {
    fn from_decls(decls: &[CppDecl]) -> Self {
        let mut env = TplEnv {
            globals: HashMap::new(),
            plain_fns: HashSet::new(),
            fn_ret: HashMap::new(),
            class_fields: HashMap::new(),
            class_typedefs: HashMap::new(),
            typedefs: HashMap::new(),
            alias_names: HashSet::new(),
            class_mfns: HashMap::new(),
            class_ops: HashMap::new(),
            class_member_names: HashMap::new(),
            class_bases: HashMap::new(),
            scopes: Vec::new(),
            class: None,
        };
        for d in decls {
            env.seed(d);
        }
        env
    }

    /// 收录一个声明里的名字/类型 (不进入模板体: 模板体里的类型还是形参)
    fn seed(&mut self, d: &CppDecl) {
        match d {
            CppDecl::GlobalVar { name, ty, .. } => {
                self.globals.insert(name.clone(), ty.clone());
            },
            CppDecl::FreeFn {
                name, ret, params, ..
            } => {
                self.plain_fns.insert(name.clone());
                self.fn_ret.insert(name.clone(), ret.clone());
                let _ = params;
            },
            CppDecl::Class(c) => {
                // seed 侧只有 `TplEnv`, 没有注册表: 此刻根本还没有实例, 成员别名链
                // 也无从折 (`resolve_type_chain` 按实例键查)。传 `None` = 运算符返回
                // 类型原样登记, 由真正实例化时那次 `index_class` 折。
                index_class(self, c, None);
            },
            // D285: 别名目标必须进表 (判据与实测后果见 `TplEnv::typedefs`)。
            CppDecl::Typedef { name, target } => {
                self.typedefs.insert(name.clone(), target.clone());
            },
            // D114: **类模板**的嵌套类同样得登记成员别名。`seed` 原先只走顶层
            // `Class`/`Namespace`, 一个 `template<..> class hash_map { struct hash_entry
            // { typedef hash_entry value_type; }; }` 落在 `_ => {}` 里被整个跳过,
            // 于是 `hash_entry::value_type` 在别名表里无键可查 -> 折不动。
            // 这里**只**补 `class_typedefs`、不走 [`index_class`]: 后者会同时填
            // `class_member_names` (D107 非限定调用守卫的真源), 把未实例化模板体里的
            // `hash`/`equal`/`remove` 这类常见名字加进遮蔽集会让大量本来能正常命中的
            // 自由模板调用被误交棒 sema (过度抑制 = 回归)。别名表则不存在这个风险:
            // 它只在「当前类链 / 显式限定头」上查, 目标仍含形参名的会退回依赖判定。
            CppDecl::Template { decl, .. } => {
                if let CppDecl::Class(c) = &**decl {
                    index_class_typedefs_only(self, c);
                }
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                for inner in body {
                    self.seed(inner);
                }
            },
            // D168: `extern "C"` / `extern "C++"` 块与 Namespace 同路下降 (libstdc++
            // 整份包头在块内; 与 collect_templates / filter_template_decls 的
            // `RawExternC` 臂同源同形)。
            CppDecl::RawExternC(_text, inner) => {
                for d in inner {
                    self.seed(d);
                }
            },
            _ => {},
        }
    }

    /// D285 [dcl.typedef]/1: 把一个**书写形态**折成它真正的类型 (沿 TU 作用域的
    /// typedef 链, 深度上界 `ALIAS_RESOLVE_DEPTH`; 环 / 超长链 / 不是别名 → 原样返回,
    /// 即「推不出」, 绝不猜)。
    ///
    /// 只在「这个名字在类表里没有键」时折叠: 合法程序里同一个名字不可能既是类名又是
    /// 别名, 而登记顺序可能让它看起来两者皆是 —— 类那一侧是更安全的键 (折错就是拿
    /// 别的类的成员去配, 那是静默错值那一类)。
    fn fold_typedef(&self, t: &MangleType) -> MangleType {
        let mut cur = t.clone();
        for _ in 0..ALIAS_RESOLVE_DEPTH {
            let n = match &cur {
                MangleType::Class(n) => crate::cpp::sema::elaborated_tag_name(n)
                    .unwrap_or(n.as_str())
                    .to_string(),
                _ => return cur,
            };
            if self.class_fields.contains_key(&n) || self.class_mfns.contains_key(&n) {
                return cur;
            }
            match self.typedefs.get(&n) {
                Some(target) => cur = target.clone(),
                None => return cur,
            }
        }
        cur
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn declare(&mut self, name: String, ty: MangleType) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<MangleType> {
        for sc in self.scopes.iter().rev() {
            if let Some(t) = sc.get(name) {
                return Some(t.clone());
            }
        }
        if let Some(cls) = &self.class {
            if let Some(t) = self.class_fields.get(cls).and_then(|m| m.get(name)) {
                return Some(t.clone());
            }
        }
        self.globals.get(name).cloned()
    }
}

/// 模板实例化工作表状态 (扫描 + 改写共用一份作作用域环境)
struct TplResolver<'a> {
    reg: &'a mut TemplateRegistry,
    env: TplEnv,
    /// 已入过工作表的**类**实例化 key (保证终止 + 子树短路)
    seen_class: HashSet<String>,
    /// 已入过工作表的**函数**实例化 key
    ///
    /// M51: 两类 key 分开存放: `key_for` 只看 "名字+实参", 同名同类参的
    /// 类模板与函数模板 (如 `struct hash<T>` 与 `hash<T>()`) 共用一个集合
    /// 会让后者被静吞掉 → 调用点找不到符号.
    seen_fn: HashSet<String>,
    /// D255: `fn_inst_key` → 该实例在 `out` 里的下标。`seen_fn` 短路只证明「实例已建」,
    /// 而落位约束 (cap + 依赖边) 属于**本次请求点** ⇒ 去重时必须能从 key 找回那枚实例。
    /// (类侧同一事实由 `instantiate_class_ref` 的去重支按名定位承载。)
    fn_slot: HashMap<String, usize>,
    /// 输出: (实例化点锚点, 实例化点, 实例化声明)
    out: Vec<(usize, InstPoint, CppDecl)>,
    /// M53: `deps[i]` = `out[i]` 这个实例**依赖**的实例下标 (它调用了谁 /
    /// 它的成员用了哪个类模板). 发射时必须被依赖者先于依赖者.
    deps: Vec<Vec<usize>>,
    /// M53: 当前正在出队处理的项在 `out` 里的下标 (None = 原始声明)
    current_out: Option<usize>,
    /// M53: 本轮 `current_out` 期间新发现的实例下标暂存
    pending: Vec<usize>,
    /// D244: 「实例 i 必须落在顶层下标 ≤ cap 的位置」的约束 (i, cap)。
    ///
    /// 来源是**原生**(非模板)类声明的基类子句: [class.derived]/1 要求基类在派生类
    /// 定义处已完整, 而那派生类的下标与模板的「定义锚点 / 首个请求点」无关 ——
    /// 实测 `gcc/vec.h`: `auto_vec<char*,0>` 的实例按其锚点落在 611, 而消费它的
    /// `auto_string_vec` 在 593, 于是合并后的声明流里派生类 (637) 排在基类 (655)
    /// 之前, sema 报 `base class '__dcc_template_auto_vec_p_char_n0' is incomplete`
    /// (generator 21/34 TU 榜首)。`seen_class` 的短路又把更早那次请求整棵子树跳过,
    /// 所以实例的落位点根本不知道有这个更早的消费者。
    caps: Vec<(usize, usize)>,
    /// 改写后的原始顶层声明 (与入参顺序一致)
    rewritten: Vec<CppDecl>,
    /// 待处理声明 (原始 + 新实例化出来的)
    queue: std::collections::VecDeque<QueueItem>,
    /// 当前正在走的数据是否来自**未实例化的模板体** (形参还是 T)
    ///
    /// 模板体内对依赖名字的调用在形参未定之前必然推不出实参, 不能据此
    /// 报"无匹配函数" (那是实例化点才成立的结论).
    in_template_body: bool,
    /// D264 [local.classes]: 当前项的**体里**引入的块作用域类型名 (展平)。
    ///
    /// 引用收集那一路已在 [`RefSink::push_ref`] 里挡住; 这一份是给「调用点推导」
    /// (`TplResolver::decl` 走的路, 不经 push_ref) 用的同一判据。
    body_local_types: Vec<String>,
    /// 候选集被全部剔除的调用点 (首个) —— 等价于 g++ 的
    /// "no matching function for call to ...", 必须硬报错而不是静默漏过.
    no_match: Option<String>,
    /// D112: 本 TU 全体模板形参名集合。命中即为**依赖类型** ([temp.dep]):
    /// 未实例化模板 (含被 parser 并回类体、走查器认作普通类成员的偏特类外
    /// 定义 `vec<T,va_heap,vl_ptr>::reverse`) 体里的调用, 其推得实参仍是裸形参
    /// `T`, 对它单态化会得到签名含裸形参的伪实体 (`__dcc_tplfn_std_swap_T` 形参
    /// `T&`), 下游 sema 只能报 `unknown class type: T`。此类调用必须保持未解析
    /// (不改写、不发实例), 留待外层模板以真正实参实例化时再单态化; 从不实例化
    /// 则本就是死代码 —— 与既有「推不出实参类型即保守不改写」同向, 绝不静默错值。
    dep_params: HashSet<String>,
    /// 当前使用点的**实例化点** (见 [`InstPoint`])。由工作表主循环在每个项 /
    /// 每个类模板引用前设置, `decl` 走查器在下降进命名空间体时逐段延长。
    point: InstPoint,
    /// D288: 当前走查是否**位于某个类体之内** (由 [`TplResolver::decl`] 的
    /// `CppDecl::Class` 臂置位, 嵌套类不重复置位)。
    ///
    /// 本类型存在的理由 = [class.mem]/7: 类在它自己的**成员函数体**里视为已完整
    /// (complete-class context), 所以体里那次使用要到「包围类之后」才发生 ⇒ 它请求
    /// 的函数特化必须落在**这个类之后**, 否则实例体里的 `a.v` 撞上
    /// `invalid use incomplete type` (实测 `wi::operator==` 里调 `maybe_ne (*this, o)`)。
    /// 而调用点只需要**声明**, 所以这一位同时触发 [`TplResolver::ensure_fn_instance`]
    /// 里的「使用点纯声明孪生体」—— 定义晚到, 名字先就位。
    in_class_ctx: bool,
    /// D307: `current_out` 那一项是不是**类**实例。函数实例的体是第 2 遍就地构建的,
    /// 它体里用到的类必须照旧在前 —— 反向边只属于类实例的体。
    ///
    /// 「请求来自体」这一半不在这里, 它是 [`InstPoint::from_body`] (两条收集路各自
    /// 的体入口唯一置位), 于是判据只有一个真源:
    /// [`TplResolver::class_request_from_body`]。
    current_is_class: bool,
    /// D307: 本轮发现的「必须落在包围类**之后**」的实例下标; 与 `pending` (在前) 反向。
    after: Vec<usize>,
    /// D307: 仅包住 [`TplResolver::push_out`] 的一次调用, 声明「这次产出是体里发出的
    /// 类实例请求」, 让 push_out 把边记进 `after` 而不是 `pending`。
    body_derived: bool,
    /// D195: 作用域级别名表 (`T` -> 目标类型), 供引用走查器穿透别名。共享一份,
    /// 每个队列项的 `RefSink` 只 `clone` 一个 `Rc`。
    aliases: std::rc::Rc<HashMap<String, MangleType>>,
}

/// D114: 一个名字作为**成员别名**的三态判定 —— 「能不能折成具体类型」与「是不是
/// 依赖名」这两条判定**必须共用同一个谓词** ([`TplResolver::member_alias_status`]),
/// 否则会出现「依赖判定说不认、别名解析本应能折」这种两边都不拦的漏洞 (静默产出
/// 签名含裸别名名的伪实体 = 踩红线)。
///
/// 三态不能压成布尔: `Unresolvable` (是别名但目标冲突/不可得) 与 `NotAnAlias`
/// (根本不是别名, 是普通类名) 的下游处置完全不同 —— 前者必须保守判依赖交棒 sema,
/// 后者是正常的具体类型, 照常单态化。
enum AliasStatus {
    /// 当前作用域链 / 限定头里根本没有这个别名名 -> 不是别名。
    NotAnAlias,
    /// 确实是别名, 但目标不可确定 (同名别名并集冲突、链上多层给出不同目标)。
    Unresolvable,
    /// 确实是别名, 且目标已确定。
    Resolved(MangleType),
}

impl<'a> TplResolver<'a> {
    /// D307: 本次类实例请求是不是从「某枚**类实例**的成员体」里发出来的。
    ///
    /// 三个条件缺一即回到旧路径:
    /// - `point.from_body`: 只有在走查函数体时才可能成立 (两位收集端各自在体入口置);
    /// - `current_is_class`: 包围者必须是**类**实例 —— 自由函数/函数模板实例的体
    ///   是第 2 遍就地构建的, 它用到的类照旧要排在这个函数之前 (D246 那条边);
    /// - `current_out.is_some()`: 反向边需要一个明确的「包围者」终点, 顶层请求
    ///   (`current_out == None`) 没有包围者, 只能记 cap。
    fn class_request_from_body(&self) -> bool {
        self.point.from_body && self.current_is_class && self.current_out.is_some()
    }

    /// 把一个新的实例化声明收进 `out`, 并登记“当前正在处理的实例 依赖 它”这条边.
    ///
    /// M53: 出队一项 (某个已产出的实例) 时, 它体内又发现了新实例 —— 那都是它的
    /// 被调方 / 成员类型, 必须排在它前面, 否则下游 sema 会在线性扫到调用点时
    /// 报 `undeclared identifier: __dcc_tplfn_xxx`.
    fn push_out(&mut self, point: InstPoint, decl: CppDecl) -> usize {
        let idx = self.out.len();
        if self.current_out.is_some_and(|cur| cur != idx) {
            // D307: `body_derived` 只包住类实例那一条产出路 —— 体的构建在最后,
            // 而体的实参可能叫得出包围类的嵌套实体, 所以这枚实例要落在包围类**之后**。
            if self.body_derived {
                self.after.push(idx);
            } else {
                self.pending.push(idx);
            }
        }
        // D247: **首次请求点同时是落位上界**。`point.top` 是
        // `max(模板定义锚点, 使用点)` —— 一条下界; 而它作为「谁第一个要求这枚实例」
        // 的那个使用点, 也是一条上界: [class.derived]/1、[basic.scope.namespace] 都
        // 只要求实例在它被使用的地方**之前**完整, 落在使用点之后就是
        // `invalid use of incomplete type`。
        // 缺了这条上界时, 后面的两条会把实例推过它自己的第一个消费者 (实测
        // `gcc/machmode.h` + 生成的 `insn-modes.h`: `poly_int<1, unsigned short>`
        // 首次请求在 `mode_size_inline` (顶层 472), 却被 D242 的依赖上传抬到 527
        // (它的成员 `poly_int<1, unsigned long>` 首次请求在 517), 再由第二个消费者
        // `mode_nunits_inline` (473) 的 D246 cap 拉回 473 —— 恰好落在自己的第一个
        // 消费者**之后** 1 格, generator 24/34 TU 的榜首错误就是这么来的)。
        // 上界沿依赖边下传 (`finalize_out` 的 D244 那段), 所以被依赖者一起提前,
        // 「依赖者不早于被依赖者」不会被这条 cap 破坏。
        //
        // D307: 体里发出的请求**不记 cap**。cap 说的是「消费者在它自己那一格就要
        // 能用」, 而成员体的构建排在全部顶层声明之后 ([temp.inst]/8 + D303 的 drain),
        // 这个前提不成立; 记了反而把这枚实例按回包围类之前 —— 正是本条反向边要消除
        // 的方向 (它的下界改由 `after` 那条反向依赖边给出)。
        if !self.body_derived {
            self.caps.push((idx, point.top));
        }
        self.out.push((point.top, point, decl));
        self.deps.push(Vec::new());
        idx
    }

    /// 按依赖边重排 `out`, 返回最终 (锚点, 实例化点, 声明) 序列.
    fn finalize_out(&mut self) -> Vec<(usize, InstPoint, CppDecl)> {
        let dbg_tpl = std::env::var("DCC_TPL_DEBUG").is_ok();
        let order = emit_order(self.out.len(), &self.deps);
        let mut eff: Vec<usize> = self.out.iter().map(|(a, _, _)| *a).collect();
        // 命名空间链内的落位下标同样要按依赖收紧 (同一容器里的两个实例若互为
        // 依赖, 被依赖者的体内下标必须不大于依赖者), 否则下面按体内下标的稳定
        // 排序会把调用方排到被调方之前 —— 与 `top` 那条收紧完全同构。
        let mut eff_local: Vec<usize> = self
            .out
            .iter()
            .map(|(_, p, _)| p.ns.first().map(|(_, l)| *l).unwrap_or(usize::MAX))
            .collect();
        // order 是后序 (被依赖者在前), 正向扫一遍把**依赖侧的锚点**上传到依赖者,
        // 使下游那条按锚点的稳定排序不可能把它们倒过来。
        // D242: 方向必须是 **max**, 原来的 min 只堵住了「依赖者锚点晚于被依赖者」
        // 那一半, 而另一半照样坏 —— 实测 gcc/vec.h: `auto_vec` 定义在顶层 602, 它派生自
        // `vec<T, va_heap>` (省略的第三实参补成 `vl_ptr`), 而那枚偏特化体在 611,
        // 于是基类实例落 611、派生实例落 602 —— 按锚点排序把派生类放在基类**之前**,
        // sema 随即报 `base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is
        // incomplete (派生类 '__dcc_template_auto_vec_p_char_n0')` (generator 3/34 TU)。
        // [class.derived]/1 要求基类在派生类定义处**已完整**, 这条边只能靠
        // 「依赖者不早于被依赖者」成立; min 上传反而会把依赖者拉到被依赖者之前的槽位,
        // 修不好这一形。体内下标 (`eff_local`) 同构处理。
        for &n in &order {
            let mut max_child = 0usize;
            let mut max_local = 0usize;
            for &c in &self.deps[n] {
                if eff[c] > max_child {
                    max_child = eff[c];
                }
                // `usize::MAX` = 被依赖者**没有**命名空间链 (落顶层), 它对「体内下标」
                // 这条边没有约束力, 不能把它当成一个很大的体内下标传上来。
                if eff_local[c] != usize::MAX && eff_local[c] > max_local {
                    max_local = eff_local[n].max(eff_local[c]);
                }
            }
            if max_child > eff[n] {
                // 「谁把我抬到这一格」只能从这条边看出来: 依赖者的锚点由被依赖者的
                // 锚点取下界, 而被压下去的 cap 不参与这一轮 (cap 在上传**之后**才应用),
                // 所以一格的上抬可能来自一枚后来被 cap 拉回的子项 (#42 的形状)。
                if dbg_tpl {
                    let c = best_child(n, &self.deps, &eff, max_child);
                    let (k, nm) = decl_kind_name(&self.out[c].2);
                    eprintln!(
                        "[tpl] raise#{} eff {}->{} by child#{} {} {}",
                        n,
                        eff[n],
                        max_child,
                        c,
                        k,
                        nm
                    );
                }
                eff[n] = max_child;
            }
            if max_local > eff_local[n] {
                eff_local[n] = max_local;
            }
        }
        // D244: 落位**上界**。原生类派生自模板实例时, 那个实例必须落在该原生类之前
        // ([class.derived]/1 的完整性要求), 而上界既不是模板的定义锚点也不是首个请求点
        // —— 实测 `gcc/vec.h` 里 `auto_vec<char*,0>` 按锚点落在 611, 消费它的原生类
        // `auto_string_vec` 在更前面, 合并后声明流里派生类 (637) 反而先于基类 (655),
        // 报 `base class '__dcc_template_auto_vec_p_char_n0' is incomplete`
        // (generator 21/34 TU 榜首)。
        // 上界要沿依赖边**下传**给被依赖者: 只压派生实例自己会把它自己的基类留在后面,
        // 等于把同一堵墙挪高一格。`order` 是后序 (被依赖者在前), 逆序扫即为
        // 「依赖者先定, 被依赖者后收」。
        let caps = std::mem::take(&mut self.caps);
        let mut cap: Vec<usize> = vec![usize::MAX; self.out.len()];
        for (i, c) in caps {
            if i < cap.len() && c < cap[i] {
                cap[i] = c;
            }
        }
        for &n in order.iter().rev() {
            for &c in &self.deps[n] {
                if cap[n] < cap[c] {
                    cap[c] = cap[n];
                }
            }
        }
        for i in 0..eff.len() {
            if cap[i] < eff[i] {
                eff[i] = cap[i];
            }
        }
        let mut slots: Vec<Option<(usize, InstPoint, CppDecl)>> = std::mem::take(&mut self.out)
            .into_iter()
            .map(Some)
            .collect();
        // D250: 同锚点桶内的先后, 类实例排在函数实例之前。
        // 实例化图里 `vec<T,A,vl_embed>`(类) 与 `vec_safe_space<T,A>`(函数) 是**互相**
        // 依赖的: 函数体要用到类的成员, 类的成员函数又要调那个函数。`emit_order` 对回边
        // 只能任选一边 (实测选出来的是「函数在前」, 于是类的定义晚于用到它的函数体,
        // `invalid use of incomplete type`, generator 23/34 TU 榜首)。
        // 这一边其实有确定的对错: 函数实例的体是**晚检查**的 (sema pass 3, 此时全部声明
        // 都已登记), 而类定义的成员在它就座的那一格就要能量尺寸 ([class]/2)。所以
        // 「类在前、函数在后」不是权衡, 是 [temp.inst]/2 加上检查时机共同要求的定序。
        // 主键仍是锚点 (跨锚点的相对次序不变), 第三键是后序位置 (deps 拓扑保留)。
        let class_rank = |n: usize| -> u8 {
            if matches!(slots[n].as_ref().map(|t| &t.2), Some(CppDecl::Class(_))) {
                0
            } else {
                1
            }
        };
        let mut emit_seq: Vec<(usize, (usize, u8, usize))> = order
            .iter()
            .enumerate()
            .map(|(pos, &n)| (n, (eff[n], class_rank(n), pos)))
            .collect();
        emit_seq.sort_by(|a, b| a.1.cmp(&b.1));
        let mut slot_ids: Vec<usize> = Vec::with_capacity(emit_seq.len());
        let mut out: Vec<(usize, InstPoint, CppDecl)> = Vec::with_capacity(emit_seq.len());
        for (n, _) in emit_seq {
            let (_, mut p, d) = slots[n]
                .take()
                .expect("emit_order 返回的下标互不重复");
            // 收紧到更早的顶层锚点后, 链不能一概作废: 链描述的是「这个实体属于哪个
            // 词法作用域」, 而这条归属由 C++ 规则决定 ([basic.scope.namespace]:
            // 显式特化是它所限定的那个命名空间的成员), 与落在哪个顶层下标无关。
            // 实测 gcc/wide-int.h 的 `namespace wi` 被重开多次, 基类实例
            // `int_traits<wide_int_storage>` 带链沉进 `wi` 体内, 派生实例
            // `int_traits<trailing_wide_int_storage>` 却因锚点上收被清链、落到顶层 ——
            // 顶层的非限定查找命中不了 `wi` 体内的基类, 于是
            // `base class '…' not found` (generator 24/34 TU 的榜首错误)。
            // 保留链是否安全由 `merge_instantiated` 的闸门逐段校验 (`is_named_namespace_at`:
            // 落位槽必须是**同名**命名空间声明, 否则退回顶层落位 —— 与作废时的旧行为
            // 一致), 所以绝不会把声明塞进错作用域; 体内下标与 `top` 同构地按依赖收紧
            // (`eff_local`), 同桶内靠稳定排序保持被依赖者在前。
            if let Some((_, local)) = p.ns.first_mut() {
                *local = eff_local[n];
            }
            slot_ids.push(n);
            out.push((eff[n], p, d));
        }
        // 实例发射序的常驻诊断 (`DCC_TPL_DEBUG`): 「谁在谁的基类之后被发出」只能从
        // `out` 的终序看出来, 而它错一次就是一整片 TU 的 `base class '…' is
        // incomplete` (D239 的定位全靠这一行)。
        // 无基类的实例也必须打: `base class '…' not found` 的正解正是「那个基类的
        // 实例根本没被发出」, 只列有基类的类会把这条证据筛掉 (D238 同类的诊断教训)。
        // 基类打印带上实参 (`name<a,b>`): 实参决定它指向哪个实例, 只有名字看不出
        // 「基类子句还写着主模板名 + 实参」这一层。
        // 还要打**落位作用域链** (`ns=[wi@12]`): 实例按锚点插回声明流的哪一层, 决定
        // 它在 sema 符号表里的可见作用域 —— 基类实例沉进 `wi` 体内、派生类留在顶层
        // 时, 顶层的非限定查找就命中不了它 (`base class '…' not found`)。
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            // 锚点的坐标系是「`filter_template_decls` 之后」(与 `collect_templates` 的
            // `live` 同口径: 只数非模板顶层声明), 所以这里必须先按同一判据过滤再取第 a
            // 条 —— 直接索引 `rewritten` 会把锚点读成未过滤下标, 打出来的「这条锚点是
            // 什么」全是错位的那一条 (D243/D244 当时只能另开 `DCC_DECL_ORDER` 才看清
            // 真实落位; #42 要判的正是「锚点 473 到底钉在哪条声明上」)。
            let filtered: Vec<&CppDecl> = self
                .rewritten
                .iter()
                .filter(|d| !is_template_like_decl(d))
                .collect();
            let at = |a: usize| -> String {
                filtered
                    .get(a)
                    .map(|d| match d {
                        CppDecl::Class(c) => format!("class {}", c.name),
                        CppDecl::Template { decl, .. } => {
                            format!("template {}", template_entity_name(decl).unwrap_or_default())
                        }
                        CppDecl::PartialSpec { decl, .. } => {
                            format!("partialspec {}", template_entity_name(decl).unwrap_or_default())
                        }
                        CppDecl::FullSpec { class, .. } => format!("fullspec {}", class.name),
                        CppDecl::Namespace { name, .. } => {
                            format!("namespace {}", name.clone().unwrap_or_default())
                        }
                        CppDecl::FreeFn { name, .. } => format!("fn {}", name),
                        CppDecl::Typedef { name, .. } => format!("typedef {}", name),
                        _ => String::from("(other)"),
                    })
                    .unwrap_or_else(|| "<out of range>".to_string())
            };
            // `DCC_TPL_NAMES=a,b`: 把原始顶层声明里名字含这些子串的项连下标一起打。
            // 实例发射序里看不见**原生**声明, 而「基类实例排在派生原生类之前还是之后」
            // 恰恰要拿两者对齐才能判 (D243 的 `auto_string_vec` 就是这么定位的)。
            if let Ok(filter) = std::env::var("DCC_TPL_NAMES") {
                for a in 0..self.rewritten.len() {
                    let s = at(a);
                    if filter.split(',').any(|f| !f.is_empty() && s.contains(f)) {
                        eprintln!("[tpl] top#{} {}", a, s);
                    }
                }
            }
            // `slot` 是该项在 `self.out` 里的原始槽号 —— `raise#` 行用的就是这套
            // 编号, 而 `emit#` 是按锚点排序后的**终序**, 两者不同源 (读诊断时必须
            // 靠 slot 对齐, 否则「谁抬我」这条边会指向完全不相干的一项)。
            for (i, ((anchor, pt, d), &slot)) in
                out.iter().zip(slot_ids.iter()).enumerate()
            {
                // 非 Class 的发射项 (函数模板实例等) 也要打: `anchor` 是被依赖者
                // 上**最先**被读到的量 (D242 的 max_child 上传), 只列类会把「谁把
                // 我抬到这一格」这条边彻底藏起来 (#42 的 473 就是这么丢的)。
                let (kind, name) = decl_kind_name(d);
                if !matches!(d, CppDecl::Class(_)) && std::env::var("DCC_TPL_DEBUG_ALL").is_err()
                {
                    continue;
                }
                let capv = if cap[slot] == usize::MAX {
                    String::from("none")
                } else {
                    cap[slot].to_string()
                };
                eprintln!(
                    "[tpl] emit#{} slot={} anchor={}@{} top={} cap={} ns=[{}] kind={} {}",
                    i,
                    slot,
                    anchor,
                    at(*anchor),
                    pt.top,
                    capv,
                    pt.ns
                        .iter()
                        .map(|(n, l)| format!("{}@{}", n, l))
                        .collect::<Vec<_>>()
                        .join(","),
                    kind,
                    name
                );
                if let CppDecl::Class(c) = d {
                    eprintln!(
                        "[tpl]      #{} members={} bases=[{}]",
                        // 成员数入诊断: `base class '…' is incomplete` 有两种相反成因 ——
                        // 发射/登记顺序排在派生类之后, 或发出来的那枚**体是空的**
                        // (前置声明被当成模板体)。这一列把后者排除掉。
                        i,
                        c.members.len(),
                        c.bases
                            .iter()
                            .map(|b| match &b.template_args {
                                Some(args) => format!(
                                    "{}<{}>",
                                    b.name,
                                    args.iter()
                                        .map(crate::cpp::template::mangle_type_to_text)
                                        .collect::<Vec<_>>()
                                        .join(",")
                                ),
                                None => b.name.clone(),
                            })
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                }
            }
        }
        out
    }

    /// 本次使用点的实例化位置: `max(模板定义锚点, 使用点顶层下标)`。
    ///
    /// 取 max 的两半各守一条 C++ 规则:
    /// * **不早于定义锚点** (M51): 实例体里引用的名字至少在模板定义点之前出现过,
    ///   否则 sema 连前向声明都还没登记;
    /// * **不早于使用点** (本次修复): 实例必须在「它自己需要完整性的那些实参类型」
    ///   之后落地 —— 只按定义锚点落位会把命名空间内的实参类型 (如
    ///   `namespace bidi { struct context {…}; }`) 留在实例**之后**, 于是按值成员
    ///   `T items[N];` / `T one;` 撞上 `invalid use of incomplete type`。
    /// 命名空间链只在**使用点胜出**时有效 (链是相对使用点那个顶层声明记的);
    /// 定义锚点更靠后时链作废, 退回顶层落位。
    fn inst_point(&self, def_anchor: usize) -> InstPoint {
        if self.point.top >= def_anchor {
            self.point.clone()
        } else {
            InstPoint {
                top: def_anchor,
                ns: Vec::new(),
                from_body: self.point.from_body,
            }
        }
    }

    /// [`TplResolver::fn_inst_point`] 的**顶层轴**投影 —— `caps` 只描述顶层锚点
    /// (命名空间体内下标由 `finalize_out` 的 `eff_local` 那条同构收紧), 所以这里的
    /// 判据必须与 `fn_inst_point` 落在同一坐标轴上: 有链时后移发生在体内下标那一轴,
    /// 顶层锚点不动; 无链时才动 `top`。
    fn eff_fn_top(&self) -> usize {
        if self.in_class_ctx && self.point.ns.is_empty() {
            self.point.top + 1
        } else {
            self.point.top
        }
    }

    /// D288: **函数**特化的实例化点 = 完整类上下文里再后移一格。
    ///
    /// [class.mem]/7 把成员函数体算作「类已完整」的上下文, 所以体里那次使用发生在
    /// 包围类**之后** ([temp.point]/1 的 POI 跟着使用点走)。类实例不走这条路:
    /// 类在被使用的**那一格**就要能定尺寸, 提前才是对的, 延后反而残缺。
    ///
    /// 「后移一格」落在哪一轴上由链决定: 使用点在命名空间体内时, 包围类是**那个容器
    /// 的第 k 条**, 于是后移的是 `ns[0].local` 而不是顶层 `top` —— 顶层锚点一旦 +1,
    /// `merge_instantiated` 的 `is_named_namespace_at` 闸门就不再命中, 实例会掉到
    /// 命名空间**外面**去, 而它的形参类型 (`wi` 的限定拼写) 只在 `N` 里解析得到。
    /// 无链时 (源类就在顶层) 才动 `top`。
    fn fn_inst_point(&self, def_anchor: usize) -> InstPoint {
        if !self.in_class_ctx {
            return self.inst_point(def_anchor);
        }
        let mut raised = self.point.clone();
        match raised.ns.first_mut() {
            Some((_, local)) => *local += 1,
            None => raised.top += 1,
        }
        if raised.top >= def_anchor {
            raised
        } else {
            // 定义锚点更靠后: 链是相对使用点记的, 这时作废 (与 `inst_point` 同规)
            InstPoint {
                top: def_anchor,
                ns: Vec::new(),
                from_body: raised.from_body,
            }
        }
    }

    /// 实例化一个类模板引用; 已处理过 / 名字不是类模板时跳过,
    /// **已知类模板实例化失败** 报硬错误 (见函数尾的 M52 注释).
    /// D264 [local.classes]: 这批实参提到了本项**体里**引入的块作用域类型名吗?
    ///
    /// 命中即不生成实例 —— 与 [`RefSink::push_ref`] 同一条判据, 只是这条路
    /// (`TplResolver::decl` 的调用点推导) 不经那个入口。
    fn refs_body_local_type(&self, args: &[MangleType]) -> bool {
        if !self.in_template_body {
            return false;
        }
        args.iter()
            .any(|a| crate::cpp::template::type_mentions_name(a, &self.body_local_types))
    }

    fn instantiate_class_ref(&mut self, name: &str, args: &[MangleType]) {
        // 名字先归一: `vector<int>` 与 `std::vector<int>` 是同一个类型, 必须得到
        // 同一个实例名与同一个去重 key (否则同一个类体会被发两次)。
        let canon = self.reg.canonical_name(name);
        let name = canon.as_str();
        // [temp.arg.nontype]: 实参表里的依赖常量子式 (`is_pointer<T*>::value`) 必须先
        // 折成 `NonType`, 否则它既匹配不到 `enable_if<true, T>` 这类偏特化, 又把整棵
        // 子式编码进实例名。key / 实例名 / typedef 展开三处都从同一份折叠后实参出发。
        // D203: 折叠依赖常量子式 + 补齐**省略的默认实参**一起做完 (`normalize_template_id`
        // 是这一步的唯一入口), key / 实例名 / typedef 展开三处才从同一份实参表出发。
        let folded = self.reg.normalize_template_id(name, args);
        let args = folded.as_slice();
        // D264: 实参里有本项体内的块作用域类型名 ⇒ 这个特化不属于本 TU, 不生成。
        if self.refs_body_local_type(args) {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] skip-body-local-inst class {}", name);
            }
            return;
        }
        if std::env::var("DCC_D196_DEBUG").is_ok() {
            eprintln!("[d196-inst] {} <{:?}>", name, args);
        }
        let key = TemplateRegistry::key_for(name, args);
        if !self.seen_class.insert(key.clone()) {
            // D246: 短路只该省「再实例化一遍」, 落位约束要留下 —— 与
            // `collect_template_refs_from_type` 那条 `done` 短路配套 (那边补推引用,
            // 这里接住并记 cap), 由 `finalize_out` 连同被依赖者一起上提。
            if let Some(idx) = self
                .reg
                .instance_class_name(name, args)
                .or_else(|| Some(self.reg.declared_instance_name(name, args)))
                .and_then(|nm| {
                    self.out
                        .iter()
                        .position(|(_, _, d)| matches!(d, CppDecl::Class(cc) if cc.name == nm))
                })
            {
                // #43 的定位点: 去重支**进没进**、进来了那枚实例定位得到吗、`current_out`
                // 是不是 None (消费方是源声明 ⇒ 只能记落位上界, 记不了依赖边)。
                // 三种落空长得一模一样而根因不同, 只能把这三量一起打出来。
                // (`DCC_D196_DEBUG` 那边只打「进了 `instantiate_class_ref`」, 看不出
                // 是哪条支路, 曾因此把这条墙误判成「搜索落空」。)
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!(
                        "[tpl] dedup key={} idx={} current_out={:?} point.top={}",
                        key,
                        idx,
                        self.current_out,
                        self.point.top
                    );
                }
                // D307: 请求来自类实例的成员体时, 连「落位上界」都不记 —— cap 说的是
                // 「消费者在它自己那一格就要能用」, 而体的构建排在全部顶层声明之后,
                // 记了反而把被用者拉到包围类之前 (正是本站那条反向边要消除的方向)。
                if self.class_request_from_body() {
                    if let Some(cur) = self.current_out {
                        if idx != cur && !self.after.contains(&idx) {
                            self.after.push(idx);
                        }
                    }
                    return;
                }
                self.caps.push((idx, self.point.top));
                // D246: 消费者自己也是实例化产物 (函数模板实例的体里用到了那枚类) 时,
                // cap 只压得动**锚点**, 压不动同锚点桶内的先后 —— 那一层由 `deps` +
                // 后序稳定排序决定。两条都要: 实测 vl_embed 实例的锚点被压到 602 之后,
                // 使用它的 `__dcc_tplfn_vec_safe_space_…` 与之同锚点, 仍排在前面。
                // (D239 给基类子句补的就是这条边, 但那时只看 `Class` 项的 `bases`。)
                if let Some(cur) = self.current_out {
                    if idx != cur && !self.pending.contains(&idx) {
                        self.pending.push(idx);
                    }
                }
            }
            return;
        }
        let anchor = self.reg.anchor_of(name);
        if let Some(inst) = self.reg.instantiate_class(name, args) {
            // 实例化产物里可能残留「形参作限定前缀」的依赖类型 (见
            // `bind_dependent_qualifier`), 按模板形参名→实参再绑定一次。
            let tpl_params = self
                .reg
                .find(name)
                .map(|t| t.param_names.clone())
                .unwrap_or_default();
            let inst = if tpl_params.is_empty() {
                inst
            } else {
                bind_dependent_names(&inst, &tpl_params, args)
            };
            // 把实例化类的字段类型登记进环境: 后续成员访问实参要推类型
            if let CppDecl::Class(c) = &inst {
                index_class(&mut self.env, c, Some(&self.reg));
                // D282: 实例类的成员模板也要进候选表 (键 = 实例类名::成员名), 否则
                // `is_a_helper<rtx_expr_list *>::cast (p)` 这一类「实例自己的成员模板」
                // 在调用点无人认领。判据与覆盖面见
                // `TemplateRegistry::register_instance_member_templates`。
                let name = c.name.clone();
                self.reg.register_instance_member_templates(&name, c);
            }
            let point = self.inst_point(anchor);
            // D307: 请求来自类实例的成员体 ⇒ 走反向边 (包围类在前)。
            self.body_derived = self.class_request_from_body();
            let out_idx = self.push_out(point.clone(), inst.clone());
            self.body_derived = false;
            self.queue.push_back(QueueItem {
                decl: inst,
                out_index: Some(out_idx),
                in_template_body: false,
                point,
            });
            return;
        }
        // M52: 已知类模板的**实例化失败**过去被静默丢弃 (`instantiate_class` 返回
        // None 就什么也不做), 下游只能在 sema 里报一句语焉不详的
        // `unknown class type: __dcc_template_fm_int_int`, 或直接降级成 Opaque.
        // 现在就地报硬错误 (g++ 同位置: "template argument deduction/substitution
        // failed"). 名字在注册表里根本不存在时仍静默跳过 —— 那是模板模板形参
        // 之类的占位引用, 不是失败; 未实例化的模板体里形参仍是 `T`, 同理.
        if self.no_match.is_none() && !self.in_template_body && self.reg.find(name).is_some() {
            let keys: Vec<String> = args.iter().map(crate::cpp::template::type_key).collect();
            self.no_match = Some(format!(
                "template argument deduction/substitution failed for class template \
                 '{name}<{}>'",
                keys.join(", ")
            ));
        }
    }

    /// 确保 `name<args>` 的函数模板实例已产出 (去重 + 入工作表)
    ///
    /// M51: `idx` 是重载集里选定的**候选下标**. 它必须参与去重 key 和实例
    /// C 名: 同名同实参的不同候选 (约束版 vs 无约束版) 是两个不同的函数.
    fn ensure_fn_instance(&mut self, name: &str, idx: usize, args: &[MangleType]) {
        // D264: 同 `instantiate_class_ref` —— 实参含本项体内的块作用域类型名时,
        // 这个函数特化也不属于本 TU。
        if self.refs_body_local_type(args) {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!("[tpl] skip-body-local-inst fn {}#{}", name, idx);
            }
            return;
        }
        let canon = self.reg.canonical_name(name);
        let name = canon.as_str();
        let folded = self.reg.fold_args(args);
        let args = folded.as_slice();
        let key = TemplateRegistry::fn_inst_key(idx, name, args);
        if !self.seen_fn.insert(key.clone()) {
            // D255: 函数侧的去重短路**只该省掉「再实例化一遍」**, 落位约束必须留下。
            // 此前它整条 `return`, 于是同一实例被第二次请求时 (消费者是另一枚实例,
            // 或另一个源声明) 既记不到 cap, 也记不到 `deps` 边 —— `emit_order` 完全按
            // `deps` 排「被依赖者先出」, 同锚点桶内又只看后序, 实测 `genattr.cc`:
            //   slot#108 `__dcc_tplfn_va_heap_reserve_399_p_char` (首个请求点建的)
            //   slot#147 `__dcc_tplfn_vec_safe_reserve_416_p_char_va_heap` (体里调用它)
            // 二者锚点同为 2556, 终序排出 emit#66(调用方) 早于 emit#70(被调方),
            // 降级即报 `undeclared identifier: __dcc_tplfn_va_heap_reserve_399_p_char`
            // (generator 23/34 TU 榜首)。类侧同一事实由 D246/D247 承载, 这里是补齐另一半。
            let hit = self.fn_slot.get(&key).copied();
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] fndedup key={} slot={:?} current_out={:?} top={} eff_top={}",
                    key,
                    hit,
                    self.current_out,
                    self.point.top,
                    self.eff_fn_top()
                );
            }
            if let Some(slot) = hit {
                // D288: cap 必须与**定义的实际落位**同判据 —— 用未后移的 `point.top`
                // 会把这枚实例重新按回包围类**之前**, 等于把本条修复撤销。
                self.caps.push((slot, self.eff_fn_top()));
                if let Some(cur) = self.current_out {
                    if slot != cur && !self.pending.contains(&slot) {
                        self.pending.push(slot);
                    }
                }
            }
            return;
        }
        let anchor = self.reg.anchor_of(name);
        // #44: 选定候选的**来源**必须能看出来 —— 类内声明 (`is_decl`) 与类外定义是同一个
        // 模板实体的两行 AST, 若注册表里两者都在而推导取了声明那一枚, 产出的就是
        // 「有引用无定义」的符号 (`nm` 里 `U`), 编译能过链接必炸。候选条数一起打,
        // 用来判指纹是否把同一个实体登记了两次。
        if std::env::var("DCC_TPL_DEBUG").is_ok() {
            let cands = self
                .reg
                .templates
                .iter()
                .enumerate()
                .filter(|(_, t)| t.name == name)
                .map(|(i, t)| match &t.decl {
                    // #44: 两条同名候选的**登记名**与 AST 里的 (class, name) 必须一起打 ——
                    // 只打 `is_decl` 会把「同一实体两条候选」与「两条不同名的候选」混成一样
                    // (实测把候选按类型并起来反而让 `heap::reserve` 整条消失, 就是因为
                    //  幸存的那条登记的是**不带类前缀**的裸名)。
                    CppDecl::FreeFn {
                        body, name, ..
                    } => format!(
                        "{}:fn(reg={} name={} is_decl={})",
                        i,
                        t.name,
                        name,
                        body.is_decl
                    ),
                    CppDecl::MemberFn {
                        class,
                        name,
                        body,
                        ..
                    } => format!(
                        "{}:mf(reg={} class={} name={} is_decl={})",
                        i, t.name, class, name, body.is_decl
                    ),
                    other => format!(
                        "{}:{}(reg={})",
                        i,
                        decl_kind_name(other).0,
                        t.name
                    ),
                })
                .collect::<Vec<_>>()
                .join(",");
            eprintln!("[tpl] fninst name={} idx={} cands=[{}]", name, idx, cands);
        }
        if let Some(inst) = self.reg.instantiate_fn_at(idx, name, args) {
            let renamed = rename_tpl_fn_inst(&inst, name, idx, args);
            if let CppDecl::FreeFn { ret, name: rn, .. } = &renamed {
                self.env.fn_ret.insert(rn.clone(), ret.clone());
            }
            // `DCC_TPL_BODY=<子串>`: 打出实例化后的**函数体 AST**。sema 的报错只说
            // 「这个标识符不是值」, 看不出替换后表达式究竟塌成了什么形状 (依赖名没代入
            // / 限定链被截断, 是两种完全不同的修法), 没有这一步只能整文件二分。
            if let Ok(f) = std::env::var("DCC_TPL_BODY") {
                if let CppDecl::FreeFn { body, name: rn, .. } = &renamed {
                    if f.split(',').any(|p| !p.is_empty() && rn.contains(p)) {
                        eprintln!("[tpl-body] {} {:#?}", rn, body.stmts);
                    }
                }
            }
            let point = self.fn_inst_point(anchor);
            let out_idx = self.push_out(point.clone(), renamed.clone());
            self.fn_slot.insert(key, out_idx);
            // D288: 定义落在包围类**之后**, 而使用点在类体里 —— 调用只需要声明
            // ([dcl.fct]/6 的完整性要求只在定义上)。于是在原始使用点补一枚
            // 「纯声明孪生体」: 声明 + 定义是同一实体的两条声明, sema 端由
            // `find_fn_redeclaration` 合并 (与普通 C++ 原型 + 定义完全同形),
            // 符号身份与发射记账都不变。
            // 判据是**位置**而非「在类体里」: 只有定义确实排在本次请求点之后才需要
            // 这枚前置声明 (比较两轴: 顶层锚点 + 容器体内下标, 与 `fn_inst_point`
            // 的后移同一坐标)。孪生体留在原始请求点, 与定义同容器, 作用域不会分叉。
            let def_after_use = (point.top, point.ns.first().map(|(_, l)| *l))
                > (self.point.top, self.point.ns.first().map(|(_, l)| *l));
            if self.in_class_ctx && def_after_use {
                let mut fwd = renamed.clone();
                if let CppDecl::FreeFn { body, .. } = &mut fwd {
                    *body = CppBody {
                        stmts: Vec::new(),
                        is_decl: true,
                    };
                }
                self.push_out(self.point.clone(), fwd);
            }
            self.queue.push_back(QueueItem {
                decl: renamed,
                out_index: Some(out_idx),
                in_template_body: false,
                point,
            });
        }
    }

    /// D114/D107: 当前类作用域链的**单一真源**遍历 —— 从 `env.class` 出发,
    /// 沿 `class_bases` 上溯、`seen` 防环; 基类若为类模板特化 (`D : Base<int>`,
    /// gcc `wide-int.h` 一族现场) 额外用 `reg.instance_class_name` 把
    /// (基名, 实参) 换算成实例化键 (成员名表 / 成员别名表按实例化名建键,
    /// 源形态基名命不中)。自由函数 / 全局上下文返空 (无当前类)。
    fn current_class_chain(&self) -> Vec<String> {
        class_scope_chain(&self.env, Some(self.reg))
    }

    /// D282 [class.member.lookup]/2: 从一枚**实例类**出发, 沿基类链找「哪个类把
    /// `member` 登记成了成员模板」, 返回**拥有它的那个类名**。
    ///
    /// 只认**实例名**: 源 AST 里那条 `reinterpret_is_a_helper::cast` 的函数类型还带着
    /// 裸形参 `T` (`is-a.h:176` 的返回类型就是 `T`), 拿它当候选会实例化出一个返回
    /// 未代入 `T` 的函数 —— 那不是这一枚调用点要的实体。基类 (名, 实参) → 实例名的
    /// 换算与 D107/D114 的 `class_scope_chain` 走同一座桥 (`reg.instance_class_name`)。
    ///
    ///  breadth-first: 派生类遮蔽基类 ([class.member.lookup]/1), 近的先答。
    fn member_template_owner_via_bases(&self, class_name: &str, member: &str) -> Option<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(class_name.to_string());
        while let Some(c) = queue.pop_front() {
            if !seen.insert(c.clone()) {
                continue;
            }
            if c != class_name && self.reg.has_template_named(&format!("{c}::{member}")) {
                return Some(c);
            }
            if let Some(bases) = self.env.class_bases.get(&c) {
                for (bname, bargs) in bases {
                    if let Some(args) = bargs {
                        if let Some(inst) = self.reg.instance_class_name(bname, args) {
                            queue.push_back(inst);
                        }
                    }
                }
            }
        }
        None
    }

    /// D107: 名字 `name` 在当前类作用域 (含沿直接基类链上溯) 是否被某个
    /// 成员遮蔽。真源是 `class_member_names` (由 `index_class` 单点填充, 数据
    /// 成员/成员函数/成员函数模板/嵌套类名全收)；命中则说明这是一个非限定
    /// 成员引用, 不得进入自由函数模板单态化。链遍历见 [`Self::current_class_chain`]。
    fn name_hidden_by_current_class(&self, name: &str) -> bool {
        self.current_class_chain().iter().any(|c| {
            self.env
                .class_member_names
                .get(c)
                .is_some_and(|s| s.contains(name))
        })
    }

    /// D114 (CodeReview M3 防御护栏): 一个类型里是否**结构地**出现本 TU 某个模板形参名
    /// (整名命中或限定名**首段**命中)。与 [`Self::type_is_dependent`] 的形参那一条同源,
    /// 但**不查别名表** (否则会递归回 `member_alias_status`)。细则见 [`mentions_dep_param`]。
    #[inline]
    fn mentions_dep_param(&self, t: &MangleType) -> bool {
        mentions_dep_param(&self.dep_params, t)
    }

    /// D114: 把类型里出现的「成员别名名」沿 [`TplEnv::class_typedefs`] 折成具体目标
    /// 类型 (传递, 带上界防环)。这是本站根因的**第一条出路**: 别名目标已经具体时,
    /// 调用点就该拿到真正的具体类型去单态化, 而不是拿着裸别名名产生下游无人能解析的
    /// 伪实体, 也不是「一律判依赖 -> 交棒 sema」那样把本来能正常实例化的调用一起拦掉。
    ///
    /// 限定依赖名有三层真源, 本函数按形取用、不自拼副本:
    ///   - 裸名 (`value_type`): 在当前类作用域链 `alias_scope` 上查 (非限定名查找语义);
    ///   - 限定名 `C::x` (平粘类名): 按 (短类名, 末段) 查 [`TplEnv::class_typedefs`];
    ///   - 限定名规范形态 `TplMember{模板名, 实例, 成员}`: 走已有的
    ///     [`TemplateRegistry::instance_typedef`] (M55: `enable_if<B,T>::type` /
    ///     `iterator_traits<P>::value_type` 就这么展开)。
    ///
    /// 折不动的一律**原样保留** (不是别名 / 目标不可解析 / 实例未进 `inst_cache` /
    /// 超出深度), 由紧随的 [`Self::type_is_dependent`] 接手。本函数绝不猜测、
    /// 绝不返回近似类型: 多折一步错值 = 踩红线。
    fn resolve_member_aliases(
        &self,
        t: &MangleType,
        alias_scope: &[String],
        budget: u8,
    ) -> MangleType {
        if budget == 0 {
            return t.clone();
        }
        let next = budget - 1;
        let sub = |x: &MangleType| self.resolve_member_aliases(x, alias_scope, next);
        match t {
            MangleType::Class(n) => {
                let bare = crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n);
                // CodeReview M3: 依赖名**不得进折叠**。本函数在调用点是**先折后判**的,
                // 一旦折成功形参名就被洗掉、随后的依赖判定再也看不见; 而别名表按**短名**
                // 建键, `T::vt` 的头段 `T` 可能与某个同名具体类`T` 共用一个键 -> 静默拿到
                // 那个类的别名目标 = 静默错类型 (踩红线)。当前因 `decl()` 不走查未实例化
                // 模板体而不可达, 但 D112 既定方向随时可能激活它 —— 这里先按构造挡住。
                if self.mentions_dep_param(t) {
                    return t.clone();
                }
                match self.member_alias_status(bare, alias_scope) {
                    // 折一次后继续递进 (别名指向另一个别名)
                    AliasStatus::Resolved(target) => {
                        self.resolve_member_aliases(&target, alias_scope, next)
                    },
                    // D223 [difflib]/1: typedef 名就是它所命名之类型的**同义词**,
                    // 不是一个新的类型 —— 模板实参推导 ([temp.deduct.call]) 比的是类型,
                    // 所以 `typedef struct rtx_def * rtx;` 声明的 `rtx tmp` 必须以
                    // `Pointer(rtx_def)` 的身份参与 `U *p` 的匹配。过去这里只认
                    // **成员**别名 (`C::x`), TU 级 typedef 一律原样返回, 于是 GCC
                    // is-a.h 一族 (`safe_as_a <rtx_expr_list *> (tmp)` / 纯隐式
                    // `dyn_cast <T> (rtx)`) 的推导拿到的键是裸别名 `Class("rtx")`,
                    // 与 `Pointer(U)` 永不合一 -> 候选全灭 (实测 generator 19/26)。
                    // 表本身 (D195 的 `aliases`, 由 `collect_scope_typedefs` 建) 只收
                    // 「目标 != 自己名字」的 typedef, 自指不入表, 加上预算递进无环。
                    AliasStatus::NotAnAlias | AliasStatus::Unresolvable => match
                        self.aliases
                            .get(n.as_str())
                            .or_else(|| self.aliases.get(bare))
                        {
                            Some(target) => {
                                self.resolve_member_aliases(&target.clone(), alias_scope, next)
                            },
                            None => t.clone(),
                        },
                }
            },
            MangleType::Pointer { to_cv, to } => MangleType::ptr_cv(*to_cv, Box::new(sub(to))),
            MangleType::Reference { to_cv, to } => MangleType::lref_cv(*to_cv, Box::new(sub(to))),
            MangleType::Array(inner, n) => MangleType::Array(Box::new(sub(inner)), *n),
            MangleType::ArrayDyn(inner, sz) => {
                MangleType::ArrayDyn(Box::new(sub(inner)), sz.clone())
            },
            MangleType::Complex(inner) => MangleType::Complex(Box::new(sub(inner))),
            MangleType::Template { name, args } => MangleType::Template {
                name: name.clone(),
                args: args.iter().map(sub).collect(),
            },
            MangleType::TplMember { name, args, tail } => {
                // 限定依赖名的**规范形态**就是一条 `TplMember` 链 (头段 = 实例化键,
                // 链尾 = 由外到内的每个限定链接), 而「沿链取类型」早已有真源 ——
                // [`TemplateRegistry::resolve_type_chain`] 逐链接下钻已实例化的类体,
                // 一次拿到最终目标。此前这里只走 `instance_typedef` 的**两段**形态,
                // 于是三段以上的链永远折不动 (D212)。
                match self.reg.resolve_type_chain(name, args, tail) {
                    Some(target) => self.resolve_member_aliases(&target, alias_scope, next),
                    None => MangleType::tpl_chain(
                        name.clone(),
                        args.iter().map(sub).collect(),
                        tail.iter()
                            .map(|l| {
                                TplSegment::with_args(
                                    l.name.clone(),
                                    l.args.iter().map(sub).collect(),
                                )
                            })
                            .collect(),
                    ),
                }
            },
            MangleType::Function { ret, params } => MangleType::Function {
                ret: Box::new(sub(ret)),
                params: params.iter().map(sub).collect(),
            },
            MangleType::VariadicPack(items) => {
                MangleType::VariadicPack(items.iter().map(sub).collect())
            },
            other => other.clone(),
        }
    }

    /// D114: 名 `bare` 作为**成员别名**的三态判定 —— 「能不能折」与「是不是依赖」
    /// 两条判定的共同真源 (两者必须共用一个谓词, 否则会出现「判定说不是别名、
    /// 解析却本应能折」这种两边都不拦的漏洞)。
    ///
    /// 限定名按**末段**查 (表键是短类名): `a::Conf::value_type` 用 (头段短名 `Conf`,
    /// 末段 `value_type`)。这一层不精确 (跨 namespace 的同短名类共用一个键) 由
    /// [`merge_class_typedef`] 的冲突置 `None` 兜住 —— 目标不同就一律不可解析, 只有
    /// 目标相同才折得出, 因此这里不会把限定头弄错就静默拿到另一个类的别名目标。
    fn member_alias_status(&self, bare: &str, alias_scope: &[String]) -> AliasStatus {
        if let Some(pos) = bare.rfind("::") {
            let (head, tail) = (&bare[..pos], &bare[pos + 2..]);
            // 头段可能仍是限定名 (`a::Conf` / `Outer::Inner`), 表按短类名建键 -> 取末段
            let head_short = match head.rfind("::") {
                Some(p) => &head[p + 2..],
                None => head,
            };
            return match self
                .env
                .class_typedefs
                .get(head_short)
                .and_then(|m| m.get(tail))
            {
                Some(Some(t)) => AliasStatus::Resolved(t.clone()),
                Some(None) => AliasStatus::Unresolvable,
                // 头段类根本没进表 (函数体内局部类 / 未实例化偏特体等不覆盖形态):
                // 若末段名在本 TU 里**确实是某个类的成员别名**, 就不敢断言「这不是别名」
                // —— 同一个短名可能属于另一个未登记的类, 拼不拼得对无法判定 -> 保守不可解析。
                None if self.env.alias_names.contains(tail) => AliasStatus::Unresolvable,
                None => AliasStatus::NotAnAlias,
            };
        }
        // 裸名: 沿当前类作用域链上溯 (非限定名查找语义), 多层都给目标时要一致
        let mut found: Option<MangleType> = None;
        let mut saw_conflict = false;
        for c in alias_scope {
            match self.env.class_typedefs.get(c).and_then(|m| m.get(bare)) {
                // 该类没有这个成员别名: 沿链继续上溯
                None => {},
                // 有, 但并集时发现跨作用域同名给出不同目标 -> 不可解析
                Some(None) => saw_conflict = true,
                Some(Some(t)) => {
                    // CodeReview M2 返工: **未代入**的模板别名目标必须跳过。派生于类模板时
                    // (`struct derived : base_d<int>`, 链 = [derived, base_d, base_d_int])
                    // 模板**源**键 `base_d` 存的是未代入的 `Class("D")`, 与实例键 `base_d_int`
                    // 的 `Int` 截然不同 -> 旧实现当成冲突置不可解析, 把 libstdc++ 最高频的
                    // 「继承来的成员别名」一整族误抑。它本来也折不动 (是依赖名), 跳过它对
                    // 任何现已正确的路径无影响 (不会把原本 Resolved 的东西改成不 Resolved)。
                    if self.mentions_dep_param(t) {
                        continue;
                    }
                    if let Some(prev) = &found {
                        // 链上多层同名且目标不同: 同样不可解析 (目标相同则幂等)
                        if prev != t {
                            return AliasStatus::Unresolvable;
                        }
                    } else {
                        found = Some(t.clone());
                    }
                },
            }
        }
        if saw_conflict {
            return AliasStatus::Unresolvable;
        }
        match found {
            Some(t) => AliasStatus::Resolved(t),
            // CodeReview M1 返工: 链上未命中, 但该短名在本 TU 里**确是某个类的成员别名**
            // (`tpl_id (s.v)` 在全局作用域、`v : S::vt`) -> 不可解析, 而不是「不是别名」。
            // 否则两条判定会**两边都不拦** (调用点链为空时既折不动、也不判依赖),
            // 裸别名名照旧被 bake 进伪实体签名 = D114 原症状在非成员调用点原样存活。
            None if self.env.alias_names.contains(bare) => AliasStatus::Unresolvable,
            None => AliasStatus::NotAnAlias,
        }
    }

    /// D112: 一个类型 (含指针/引用/数组/模板实参/函数签名等嵌套位置) 是否
    /// **依赖** —— 即其里出现本 TU 某个模板形参名 (`T`/`_Tp`/...)。[temp.dep]:
    /// 形参名在模板被真正实参代入前不是具体类型, 对它的调用不能单态化。
    ///
    /// D114 扩第二条正交来源 ([temp.dep]/3「当前实例的成员」): 裸名是**成员别名**
    /// (`hash_table::value_type`) 时同样依赖 —— 包含两种未命中情形 (共用
    /// [`Self::member_alias_status`] 三态谓词): 当前类链上某类有该别名, 以及链上未命中
    /// 但该短名在本 TU 里确是某个类的成员别名 (调用点在全局/命名空间作用域, 见
    /// [`TplEnv::alias_names`])。本后端单态化
    /// 只替换模板形参名、原先不替换类自身成员别名, 这类裸名在实例体内依旧未代入;
    /// 而单态化产物按**被调模板锚点**插回声明流、早于提供该别名的实例类, sema 在
    /// 全局作用域解析不到成员别名 → `unknown class type: value_type`。保守不单态化
    /// (交棒 sema 在类作用域内解析) 宁可过度抑制, 绝不产出签名含裸别名名的伪实体。
    ///
    /// 注: 调用点已经先跑过 [`Self::resolve_member_aliases`] —— 能折成具体类型的别名
    /// 到不了本判定 (因此不会把 `id (v)` (`v : S::vt`, `vt = int`) 这类本来可正常
    /// 实例化的调用误拦); 这里只命中真正折不动的 (依赖目标 / 并集冲突 / 超深度)。
    ///
    /// `alias_scope` = 当前类作用域链 ([`Self::current_class_chain`], 全局上下文为空);
    /// 由调用点算一次、随递归透传, 不在每个 `Class` 节点重走链 (避免大图二次开销)。
    fn type_is_dependent(&self, t: &MangleType, alias_scope: &[String]) -> bool {
        match t {
            MangleType::Class(n) => {
                let bare = crate::cpp::sema::elaborated_tag_name(n).unwrap_or(n);
                if self.dep_params.iter().any(|p| p == bare) {
                    return true;
                }
                // D114: 限定名的**首段**是模板形参 (`Descriptor::value_type`) 同样是依赖名。
                if let Some(pos) = bare.find("::") {
                    let head = &bare[..pos];
                    if self.dep_params.iter().any(|p| p == head) {
                        return true;
                    }
                }
                // 与 [`Self::resolve_member_aliases`] 共用同一个三态谓词: 只要该名**确实是**
                // 成员别名 (无论是 Unresolvable 冲突, 还是 Resolved 但解析预算耗尽后原名
                // 残留), 都判依赖 —— 两边口径不一致就会漏出签名含裸别名名的伪实体。
                !matches!(self.member_alias_status(bare, alias_scope), AliasStatus::NotAnAlias)
            },
            MangleType::Pointer { to, .. } | MangleType::Reference { to, .. } => {
                self.type_is_dependent(to, alias_scope)
            },
            MangleType::Array(inner, _) | MangleType::ArrayDyn(inner, _) => {
                self.type_is_dependent(inner, alias_scope)
            },
            MangleType::Complex(inner) => self.type_is_dependent(inner, alias_scope),
            MangleType::Template { args, .. } => {
                args.iter().any(|a| self.type_is_dependent(a, alias_scope))
            },
            // D169/D212: 链上每一段的实参表都参与依赖性判断
            // (与 mentions_dep_param 同一口径: `tpl_all_args`)。
            MangleType::TplMember { .. } => t
                .tpl_all_args()
                .into_iter()
                .flatten()
                .any(|a| self.type_is_dependent(a, alias_scope)),
            MangleType::Function { ret, params } => {
                self.type_is_dependent(ret, alias_scope)
                    || params
                        .iter()
                        .any(|p| self.type_is_dependent(p, alias_scope))
            },
            MangleType::VariadicPack(items) => {
                items.iter().any(|i| self.type_is_dependent(i, alias_scope))
            },
            // M-2 返工: NtExpr 操作数可含 Class(形参名)，与同 TU 其它三处依赖遍历对齐。
            MangleType::NtExpr(_, operands) => operands
                .iter()
                .any(|o| self.type_is_dependent(o, alias_scope)),
            _ => false,
        }
    }

    /// D112: 实参表 (已代入的模板实参 / 推得的调用实参类型) 是否含依赖项。
    /// D114: `alias_scope` 为当前类作用域链 (成员别名依赖来源), 由调用点算一次。
    fn any_arg_dependent(&self, args: &[MangleType], alias_scope: &[String]) -> bool {
        args.iter().any(|a| self.type_is_dependent(a, alias_scope))
    }

    /// 处理一个调用点: 把被调模板名改写为单态化后的 C 链接名
    /// `args`: 调用点的实参列表 (D111: 可变, 用于补齐被省略的尾部默认实参)。
    /// `is_call`: 是否真正的函数调用位 (`Call` 分支 = true; 而 `TemplateIdent` 作
    /// **值**用时 = false, 此时绝不能补默认实参 —— 那会把一个取址/函数指针值变成调用)。
    fn fn_call_site(&mut self, f: &mut CppExpr, args: &mut Vec<CppExpr>, is_call: bool) {
        // D107: 非限定调用——无显式实参的 `foo(...)` (Ident) 或有显式模板实参的
        // `foo<int>(...)` (TemplateIdent)——命中当前类 (含沿非依赖基类链上溯) 的
        // 成员名时, 必须先交给 sema 的成员解析, 绝不能进入下面的自由函数模板单态化
        // 路径。C++ [class.member.lookup]: 非限定名字查找在类作用域即命中成员并
        // 停止, 外层/全局同名函数模板 (gcc wide-int.h 的 `wi::signop::sign_mask
        // (const T&)` 与成员 `sign_mask()` 同名) 被成员遮蔽、根本不进候选集。
        // 否则既会误入模板推导后假报 `no matching function`, 更会把成员调用劫持成
        // 自由模板的**静默错值**。真源是 `class_member_names` (数据成员/成员函数/
        // 成员函数模板/嵌套类全收), 不能用 `class_mfns` 侧写 (漏成员模板与数据成员)。
        // 限定名 `ns::foo()` 由调用者显式指定作用域、语义绕过类成员查找, 不守卫。
        let called = match &*f {
            CppExpr::Ident(n) => Some(n.clone()),
            CppExpr::TemplateIdent { name, .. } => Some(name.clone()),
            _ => None,
        };
        if let Some(called) = called {
            if self.name_hidden_by_current_class(&called) {
                if std::env::var("DCC_TPL_DEBUG").is_ok() {
                    eprintln!(
                        "[tpl] d107-guard name={} class={:?}",
                        called, self.env.class
                    );
                }
                return;
            }
        }
        // D114: 当前类作用域链 (成员别名依赖判定的真源作用域), 本调用点只算一次、
        // 随参数递归透传。全局上下文 (非成员函数体) 为空 不打开第二条依赖源。
        let alias_scope = self.current_class_chain();
        // (a) 显式模板实参 `foo<int>(x)`
        if let CppExpr::TemplateIdent { name, args: targs } = &*f {
            let (name, targs) = (name.clone(), targs.clone());
            // 候选不可行 (约束不满足等) -> 不改写, 并记录"无匹配函数"
            //
            // D222 [temp.arg.explicit]/3: 显式实参表**可以只给前缀** —— 没写出来的
            // 尾部形参照常从调用实参推导。`safe_as_a <rtx_expr_list *> (tmp)` 对
            // `template <typename T, typename U> T safe_as_a (U *p)` 正是这一形态
            // (GCC 全树的 `as_a` / `dyn_cast` / `is_a` / `XCT` 一族都这么写), 过去
            // 「实参数 < 形参数」直接落进 no_match, 实测 generator 19/26 例卡在此。
            // 先走既有全元数路径 (它同时管默认实参与 `requires`), 解不动才带前缀重推。
            // D279 [over.match.viable]/1: 调用点的候选必须**能用形参表接收实参**。
            // 之前这里只问模板形参元数, 于是同名重载里形参完全不同的一支会被选中
            // (见 `TemplateRegistry::normalize_args_for_call` 的注释与 /tmp/d278/o1.cpp)。
            // 实参类型推不出来就退化成 `None`, 该位置不参与否决 —— 与下面
            // 前缀重推分支同样的保守口径。
            let mut known_arg_tys: Vec<Option<MangleType>> = Vec::with_capacity(args.len());
            if is_call {
                for a in args.iter() {
                    known_arg_tys.push(match infer_expr_ty(a, &self.env) {
                        Some(t) => Some(self.resolve_member_aliases(
                            &t,
                            &alias_scope,
                            ALIAS_RESOLVE_DEPTH,
                        )),
                        None => None,
                    });
                }
            }
            let mut resolved = if is_call {
                self.reg
                    .normalize_args_for_call(&name, &targs, &known_arg_tys)
            } else {
                self.reg.normalize_args(&name, &targs)
            };
            // D279 的判据只能筛掉「两侧类型都知道且确定不兼容」的候选。哪个位置的
            // 类型推不出来, 就必须看得见 (否则「选错重载」与「筛不动」在现场分不开,
            // 而这两者的修法完全不同)。
            if std::env::var("DCC_TPL_DEBUG").is_ok()
                && is_call
                && known_arg_tys.iter().any(|t| t.is_none())
            {
                eprintln!(
                    "[tpl] d279-blind name={} targs=[{}] 推不出类型的实参={}",
                    name,
                    targs
                        .iter()
                        .map(crate::cpp::template::type_key)
                        .collect::<Vec<_>>()
                        .join(","),
                    args.iter()
                        .enumerate()
                        .filter(|(i, _)| known_arg_tys[*i].is_none())
                        .map(|(_, a)| {
                            let s = format!("{a:?}");
                            s.chars().take(220).collect::<String>()
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                );
            }
            let mut dbg_arg_keys = String::new();
            if resolved.is_none() && !targs.is_empty() {
                let mut arg_tys: Vec<MangleType> = Vec::with_capacity(args.len());
                let mut inferable = true;
                for a in args.iter() {
                    match infer_expr_ty(a, &self.env) {
                        // D223: 与隐式路径 (下面 (b) 支) 同一件事 —— 实参类型必须先沿
                        // 别名表折成具体类型再进推导, 否则 `typedef B * bptr; bptr b;`
                        // 的 `b` 以裸别名 `Class("bptr")` 的身份去配 `U *`, 永不合一。
                        Some(t) => arg_tys.push(self.resolve_member_aliases(
                            &t,
                            &alias_scope,
                            ALIAS_RESOLVE_DEPTH,
                        )),
                        None => {
                            inferable = false;
                            break;
                        },
                    }
                }
                if inferable {
                    if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                        dbg_arg_keys = arg_tys
                            .iter()
                            .map(crate::cpp::template::type_key)
                            .collect::<Vec<_>>()
                            .join(",");
                    }
                    resolved = self.reg.normalize_args_partial(&name, &targs, &arg_tys);
                } else if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                    // D223 排查: 显式实参分支的推导**必须**先拿到每个调用实参的类型。
                    // 走到这里说明某个实参表达式推不出类型, 保守不实例化 (与隐式支
                    // 同向), 但代价是本例随后被记成「候选全灭」。
                    eprintln!(
                        "[tpl] {name}: 显式前缀分支实参类型推导失败 (targs={:?} 实参={})",
                        targs,
                        args.iter()
                            .map(|a| {
                                let s = format!("{a:?}");
                                s.chars().take(300).collect::<String>()
                            })
                            .collect::<Vec<_>>()
                            .join(" | ")
                    );
                }
            }
            let Some((idx, resolved)) = resolved else {
                if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                    eprintln!(
                        "[tpl] {name}: 显式实参表无候选 (targs={} 实参={})",
                        targs
                            .iter()
                            .map(crate::cpp::template::type_key)
                            .collect::<Vec<_>>()
                            .join(","),
                        dbg_arg_keys
                    );
                }
                self.note_no_match(&name, &targs);
                return;
            };
            let (idx, resolved) = (idx, resolved);
            // D114: 先把实参里的成员别名折成具体类型, 再做依赖判定。
            let resolved: Vec<MangleType> = resolved
                .iter()
                .map(|t| self.resolve_member_aliases(t, &alias_scope, ALIAS_RESOLVE_DEPTH))
                .collect();
            // D112: 显式模板实参本身依赖 (`vec<T>::f<T>()` 里写 `T`) —— 同样不能
            // 单态化, 保持未解析交棒后续真正实例化。
            if self.any_arg_dependent(&resolved, &alias_scope) {
                return;
            }
            // D111(M-1): 显式模板实参 `foo<int>(x)` 也可省带默认值的尾部形参。补齐只在
            // **安全**时进行 —— 形参表不含变参包、且被省略的恰是尾部连续段、且这段形参全部带
            // Some(已解析默认)。省略了一个无默认/默认不可补齐的形参 = 非法调用, 干净拒绝,
            // **绝不改写成缺参调用** (否则被调方读垃圾 -> 静默错值; `normalize_args` 只校验
            // 模板形参元数、**不校验函数声明符形参元数**, 故此处必须自守, 不能声称已被 deduce/normalize 保证)。
            if is_call {
                let (nparams, has_pack) = match &self.reg.templates[idx].decl {
                    CppDecl::FreeFn { params, .. } => (
                        params.len(),
                        params
                            .iter()
                            .any(|(_, t)| matches!(t, MangleType::VariadicPack(_))),
                    ),
                    _ => (0, false),
                };
                if !has_pack && args.len() < nparams {
                    let d = &self.reg.templates[idx].fn_param_defaults;
                    if d.len() != nparams || d[args.len()..].iter().any(|x| x.is_none()) {
                        self.note_no_match(&name, &targs);
                        return;
                    }
                    // 上方守卫已确证该段全 `Some`, 用 `flatten` 直取 (语义不变)。
                    for e in d[args.len()..].iter().flatten() {
                        args.push(e.clone());
                    }
                }
            }
            // 实例名与候选下标都由**规范名**得出: 调用点重写出的 C 链接名必须与
            // `ensure_fn_instance` 产出的定义名一字不差。
            let canon = self.reg.canonical_name(&name);
            let name = canon.as_str();
            self.ensure_fn_instance(name, idx, &resolved);
            *f = CppExpr::Ident(tplfn_c_name(name, idx, &resolved));
            return;
        }
        // (c) D282 [temp.decls]/1.2 + [temp.inst]/1: 被调名是**某一枚类模板实例自己的
        // 成员模板** —— 书写形态 `CppExpr::TplStaticAccess`, 真源
        // `gcc/is-a.h:176` 的 `reinterpret_is_a_helper::cast` 经
        // `gcc/is-a.h:253` 的 `safe_as_a <T> (U *p) { return is_a_helper<T>::cast (p); }`
        // 到达调用点。类形参在实例化那一步已经折掉 (候选来自
        // `TemplateRegistry::register_instance_member_templates`, 键是**实例类名**),
        // 这里只剩成员模板自己的 `U` 要从实参推 —— 与 (b) 里 D251 的
        // `va_heap::reserve` 是同一套机制: 按全限定名问候选表, 命中就单态化并把被调名
        // 换成实例 C 名 (静态成员无 `this`, 直调正确, 见 D270 的同一判据)。
        //
        // 四条出口一律**原样交回**既有路径, 且绝不 `note_no_match`: 非调用形态 /
        // 实例类还没登记 / 候选表里没有这个成员 (= 「只声明不定义」的成员模板, 它的
        // 实体在类外特化那一行, 归 sema 的 D270+D281 类作用域那条路) / 某个实参推不出
        // 类型。在这里报「无匹配函数」会把合法书写判死。
        if let CppExpr::TplStaticAccess {
            name: tname,
            args: targs,
            member,
        } = &*f
        {
            if !is_call {
                return;
            }
            let (tname, targs, member) = (tname.clone(), targs.clone(), member.clone());
            // D203: 实参表先归一, 得到的 key 才与实例化时登记的那个类一致。
            let folded = self.reg.normalize_template_id(&tname, &targs);
            let Some(class_name) = self.reg.instance_class_name(&tname, &folded) else {
                return;
            };
            let mut qname = format!("{class_name}::{member}");
            // D282 第二半 [class.member.lookup]/2: 成员模板可能定义在**基类**里 ——
            // `is_a_helper<T>` 的 `cast` 就来自依赖基类 `reinterpret_is_a_helper<T>`
            // (`gcc/is-a.h:172-197`)。基类若是模板实例, 候选键就是**那枚基实例**的名字:
            // 实体归属于定义它的类, 不按派生名再登记一份 (同一函数两枚实例正是 D268
            // 钉住的「一特化一实体」红线)。找不到就原样交回既有路径。
            if !self.reg.has_template_named(&qname) {
                match self.member_template_owner_via_bases(&class_name, &member) {
                    Some(owner) => qname = format!("{owner}::{member}"),
                    None => return,
                }
            }
            let mut arg_tys: Vec<MangleType> = Vec::with_capacity(args.len());
            for a in args.iter() {
                // D223: 与上面两支同法 —— 别名必须先折成具体类型再去推, 否则
                // `typedef B * bptr` 的实参以裸别名身份永不与 `U *` 合一。
                match infer_expr_ty(a, &self.env) {
                    Some(t) => arg_tys.push(self.resolve_member_aliases(
                        &t,
                        &alias_scope,
                        ALIAS_RESOLVE_DEPTH,
                    )),
                    None => return,
                }
            }
            let Some((idx, resolved)) = self.reg.deduce_for_call(&qname, &arg_tys) else {
                return;
            };
            let canon = self.reg.canonical_name(&qname);
            let qname = canon.as_str();
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] d282 member-template call {} idx={} args={}",
                    qname,
                    idx,
                    arg_tys
                        .iter()
                        .map(crate::cpp::template::type_key)
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            self.ensure_fn_instance(qname, idx, &resolved);
            *f = CppExpr::Ident(tplfn_c_name(qname, idx, &resolved));
            return;
        }
        // (b) 隐式实参推导 `identity(42)` / `std::print(fmt, args...)`
        //
        // M52: **限定名被调** 之前整个漏掉 —— namespace 里的函数模板按短名
        // 登记在注册表, 而调用点是 `QualifiedAccess(["std"], "print")`;
        // 不改写成单态化后的 C 名, 就会把模板名留给 sema 的 QualifiedAccess
        // 查找 (那里只认 Function/Variable 符号, 模板名查不到), 报
        // "'print' not found in qualified name" —— 整条 `namespace std` 的
        // 变参接口 (print/println/format/format_to) 因此不可用.
        // 限定路径必须是 namespace: `Foo::bar()` 这种类静态成员不在此列
        // (类名会在 class_fields / 类模板表里出现, 直接排除).
        let name = match &*f {
            CppExpr::Ident(n) => n.clone(),
            CppExpr::QualifiedAccess(path, n) => {
                if path.is_empty() {
                    return;
                }
                // D251: 限定名里出现**类**时原先一律早退 (判据见上面 M52 注释), 这一条
                // 把「静态成员函数模板的限定调用」也挡在推导之外: `va_heap::reserve (v, n)`
                // ([basic.lookup.qual]/1 + [temp.decls]/1.2) 走不到单态化, 而 sema 的限定
                // 查找只认 Function/Variable 符号 ⇒ `'reserve' not found in qualified name`
                // (GCC gcc/vec.h:282/304/1973, generator 23/34 TU 榜首)。
                // 现在按**全限定名**问注册表: 只有 `heap::reserve` 确实登记成模板才进推导,
                // 其余类限定调用 (普通静态成员、非模板) 保持旧行为交回 sema, 不扩权。
                let qname = format!("{}::{}", path.join("::"), n);
                let path_has_class = path.iter().any(|p| self.env.class_fields.contains_key(p));
                if path_has_class && self.reg.has_template_named(&qname) {
                    qname
                } else if path
                    .iter()
                    .any(|p| self.env.class_fields.contains_key(p) || self.reg.has_template_named(p))
                {
                    return;
                } else {
                    n.clone()
                }
            },
            _ => return,
        };
        // NOTE(D107): 非限定调用命中当前类成员的遮蔽判定已上移到 fn_call_site
        // 头部统一守卫 (对 Ident 与 TemplateIdent 同判, 真源 class_member_names,
        // 含成员函数模板/数据成员/嵌套类/沿基类链)。此处不再重复侧写。
        //
        // 已知局限 (诚实登记, 不声称有兜底): 守卫只做「名字是否被成员遮蔽」这一件事,
        // 命中即交棒 sema。而 sema **当前也不做成员侧重载集/元数可行性决议**——若类内
        // 只有 `gg()` 而调用写成 `gg(3)`, 交棒后被 sema 静默按 0 参发成员调用 (得 -1),
        // g++ 则是硬错 (`no matching function`)。这不是劫持成自由模板错值 (劫持会得到
        // 全局 `gg` 的 200, 已由守卫消除), 而是「对非法调用过度宽容」——另一条失败轴。
        // 在守卫里塞廉价元数粗筛反而会因**重载/默认参/可变参**而误硬拒合法代码 (如类内
        // 同时有 `m()` 与 `m(int)`), 属负收益; 彻底修需在 sema 侧做成员候选可行性决议,
        // 独立成站 (见收敛计划 §0.3 登记)。
        if !self.reg.has_template_named(&name) || self.env.plain_fns.contains(&name) {
            // 非模板名 / 已有同名普通函数: 让 sema 的常规重载决议接手
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                eprintln!(
                    "[tpl] b-skip name={} tpl={} plain={}",
                    name,
                    self.reg.has_template_named(&name),
                    self.env.plain_fns.contains(&name)
                );
            }
            return;
        }
        let mut tys: Vec<MangleType> = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            match infer_expr_ty(a, &self.env) {
                Some(t) => tys.push(t),
                // 推不出某个实参类型: 不做隐式实例化 (保守, 也不能据此报无匹配)
                None => {
                    if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                        eprintln!("[tpl] {name}: 实参类型推导失败 arg#{i} {a:?} got={tys:?}");
                    }
                    return;
                },
            }
        }
        // D114: 推得的实参类型里可能是**当前类的成员别名** (`x : value_type`)。先沿
        // `class_typedefs` 折成具体类型再推导, 让 `std::move (x)` 绑定到 `T = int`
        // 而不是 `T = value_type` —— 后者会产出签名含裸别名名、下游无人能解析的
        // 伪实体 (本站根因)。折不动的 (依赖目标 / 并集冲突 / 超深度) 原样保留,
        // 由紧随的依赖判定保守拦下。
        for t in tys.iter_mut() {
            *t = self.resolve_member_aliases(t, &alias_scope, ALIAS_RESOLVE_DEPTH);
        }
        let Some((idx, resolved)) = self.reg.deduce_for_call(&name, &tys) else {
            if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                eprintln!(
                    "[tpl] {name}: 全部候选推导/约束失败 (args={:?})",
                    tys.iter()
                        .map(crate::cpp::template::type_key)
                        .collect::<Vec<_>>()
                );
            }
            self.note_no_match(&name, &tys);
            return;
        };
        // M-1 返工: 守卫前置于任何 AST 变更 (D111 push) 之前，恢复「bail=零副作用」不变式。
        // 同时检查 tys (推得且已折开别名) 与 resolved (代入后模板实参)。
        let resolved: Vec<MangleType> = resolved
            .iter()
            .map(|t| self.resolve_member_aliases(t, &alias_scope, ALIAS_RESOLVE_DEPTH))
            .collect();
        if self.any_arg_dependent(&tys, &alias_scope)
            || self.any_arg_dependent(&resolved, &alias_scope)
        {
            return;
        }
        // D111(M-1): 补齐被省略尾部形参的缺省实参 —— 与 deduce(B-1 已逐参保证省略段
        // 带 Some 默认、且仅对非包模板放宽) 同一不变式: 只在「无变参包 且 省略的是尾部
        // 连续段 且该段全 Some」时逐位补齐; 含包时不用 args.len() 倒推槽位 (会错补)。仅真调用 (is_call) 补。
        if is_call {
            let (nparams, has_pack) = match &self.reg.templates[idx].decl {
                // D251: 成员函数模板与自由函数模板同一条补齐默认实参的规则 (两支都有
                // 同类型的 `params`)。
                CppDecl::FreeFn { params, .. } | CppDecl::MemberFn { params, .. } => (
                    params.len(),
                    params
                        .iter()
                        .any(|(_, t)| matches!(t, MangleType::VariadicPack(_))),
                ),
                _ => (0, false),
            };
            if !has_pack && args.len() < nparams {
                let d = &self.reg.templates[idx].fn_param_defaults;
                if d.len() == nparams && d[args.len()..].iter().all(|x| x.is_some()) {
                    // 上方守卫已确证该段全 `Some`, 用 `flatten` 直取 (语义不变)。
                    for e in d[args.len()..].iter().flatten() {
                        args.push(e.clone());
                    }
                }
            }
        }
        let canon = self.reg.canonical_name(&name);
        let name = canon.as_str();
        self.ensure_fn_instance(name, idx, &resolved);
        *f = CppExpr::Ident(tplfn_c_name(name, idx, &resolved));
    }

    /// M51: 记录一个"全部候选被剔除"的调用点.
    ///
    /// C++ 的 SFINAE 只作用于**候选集构造**: 单个候选替换失败是静默的,
    /// 但所有候选都不可行就是普通的"无匹配函数"硬错误 (g++ 同义).
    /// 两个门控:
    ///   - 未实例化的模板体里形参还是 T, 推不出实参不意味着重载集为空;
    ///   - 类模板名在调用位置是临时量构造/函数式转换, 不是函数调用.
    fn note_no_match(&mut self, name: &str, args: &[MangleType]) {
        if self.in_template_body || self.no_match.is_some() {
            return;
        }
        if !self.reg.only_fn_templates_named(name) {
            return;
        }
        let keys: Vec<String> = args.iter().map(crate::cpp::template::type_key).collect();
        self.no_match = Some(format!(
            "no matching function for call to '{name}({})': all template candidates \
             were excluded by substitution failure or unsatisfied constraints",
            keys.join(", ")
        ));
    }

    fn decl(&mut self, d: &mut CppDecl) {
        match d {
            CppDecl::FreeFn { params, body, .. } => {
                let prev = self.env.class.take();
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.env.class = prev;
            },
            CppDecl::MemberFn {
                class,
                params,
                body,
                ..
            } => {
                let prev = self.env.class.replace(class.clone());
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.env.class = prev;
            },
            // D287: 运算符函数此前**没有重写臂** (落进 `_ => {}`), 于是体里的模板
            // 调用永不经 `fn_call_site` —— `tree.h` 的 `bool operator== (const rtx
            // &)` 里 `maybe_ne (...)` 就这样直落 sema 报 `undeclared identifier`。
            // 收集侧早在 D199 就有本臂, 重写侧漏掉是同一函数的两半只做了一半。
            // `class: Option`: 成员运算符 Some(类名), 非成员运算符 None —— 后者是
            // 自由函数, 作用域规则同 `FreeFn` (`take`, 不是 `replace`)。
            CppDecl::OperatorFn {
                class,
                params,
                body,
                ..
            } => {
                let prev = match class {
                    Some(c) => self.env.class.replace(c.clone()),
                    None => self.env.class.take(),
                };
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(body);
                self.env.pop_scope();
                self.env.class = prev;
            },
            CppDecl::Ctor {
                class,
                params,
                inits,
                body,
                ..
            } => {
                let prev = self.env.class.replace(class.clone());
                self.env.push_scope();
                for (n, t) in params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                for entry in inits.iter_mut() {
                    for e in &mut entry.args {
                        self.expr(e);
                    }
                }
                self.body(body);
                self.env.pop_scope();
                self.env.class = prev;
            },
            CppDecl::Dtor { class, body, .. } => {
                let prev = self.env.class.replace(class.clone());
                self.body(body);
                self.env.class = prev;
            },
            CppDecl::Class(c) => {
                let prev = self.env.class.replace(c.name.clone());
                // D288: 类体是完整类上下文 ([class.mem]/7) —— 嵌套类不重复置位,
                // 因为要后移的只是「最外层那个顶层声明之后」这一格。
                let prev_ctx = std::mem::replace(&mut self.in_class_ctx, true);
                for m in c.members.iter_mut() {
                    self.decl(m);
                }
                self.in_class_ctx = prev_ctx;
                self.env.class = prev;
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                for inner in body.iter_mut() {
                    self.decl(inner);
                }
            },
            // D168: extern "C"/"C++" 块体与 Namespace 同路重写/实例化驱动 ——
            // libstdc++ 几乎整份头包在 `extern "C++" { ... }` 里, 缺本臂则块内
            // 类模板既不实例化也不替换, 残留的 template-id 引用直落 sema
            // 报 `unknown class type: __dcc_template_integral_constant_bool_n1`。
            CppDecl::RawExternC(_text, inner) => {
                for d in inner.iter_mut() {
                    self.decl(d);
                }
            },
            CppDecl::GlobalVar { ty, name, init, .. } => {
                if let Some(e) = init {
                    self.expr(e);
                }
                let (n, t) = (name.clone(), ty.clone());
                self.env.globals.insert(n, t);
            },
            _ => {},
        }
    }

    fn body(&mut self, b: &mut CppBody) {
        // D307: 这座漏斗是重写走查器一侧「请求来自函数体」的唯一置位点 —— 与收集端的
        // `collect_template_refs_from_body` 同法, 共同写 `InstPoint::from_body` 这
        // 一位 (反向落位边的判据, 见该字段注释)。
        let prev_body = std::mem::replace(&mut self.point.from_body, true);
        self.env.push_scope();
        for s in b.stmts.iter_mut() {
            self.stmt(s);
        }
        self.env.pop_scope();
        self.point.from_body = prev_body;
    }

    fn stmt(&mut self, s: &mut CppStmt) {
        match s {
            CppStmt::Expr(e)
            | CppStmt::CoAwait(e)
            | CppStmt::CoYield(e)
            | CppStmt::Throw(Some(e)) => self.expr(e),
            CppStmt::Return(Some(e)) | CppStmt::CoReturn(Some(e)) => self.expr(e),
            CppStmt::If { cond, then, els } | CppStmt::IfConstexpr { cond, then, els } => {
                self.expr(cond);
                self.body(then);
                if let Some(b) = els {
                    self.body(b);
                }
            },
            CppStmt::While { cond, body } => {
                self.expr(cond);
                self.body(body);
            },
            CppStmt::DoWhile { body, cond } => {
                self.body(body);
                self.expr(cond);
            },
            CppStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                self.env.push_scope();
                if let Some(i) = init {
                    self.stmt(i);
                }
                if let Some(c) = cond {
                    self.expr(c);
                }
                if let Some(st) = step {
                    self.stmt(st);
                }
                self.body(body);
                self.env.pop_scope();
            },
            CppStmt::Block(b) => self.body(b),
            CppStmt::ThisMember(_, inner) => self.stmt(inner),
            CppStmt::Labeled { stmt, .. } => self.stmt(stmt),
            CppStmt::LocalVar { ty, name, init, .. }
            | CppStmt::StaticLocal { ty, name, init, .. } => {
                if let Some(e) = init {
                    self.expr(e);
                }
                let (n, t) = (name.clone(), ty.clone());
                self.env.declare(n, t);
            },
            CppStmt::LocalVarList { spec, declarators } => {
                // 一条声明里的每个 declarator 都必须各自登记名字与类型, 不能只认
                // 第一个 —— 否则 `int a = 0, b = 1;` 里的 `b` 在后续查找中失踪。
                // 类型是共享 decl-specifier 叠加**它自己的** `*`/`&`/`[N]` 层级。
                for d in declarators.iter_mut() {
                    if let Some(e) = &mut d.init {
                        self.expr(e);
                    }
                }
                let declared: Vec<(String, MangleType)> = declarators
                    .iter()
                    .map(|d| (d.name.clone(), d.full_ty(spec)))
                    .collect();
                for (n, t) in declared {
                    self.env.declare(n, t);
                }
            },
            CppStmt::Try { body, catches } => {
                self.body(body);
                for c in catches.iter_mut() {
                    if let (Some(t), Some(n)) = (&c.ty, &c.name) {
                        self.env.push_scope();
                        self.env.declare(n.clone(), t.clone());
                        self.body(&mut c.body);
                        self.env.pop_scope();
                    } else {
                        self.body(&mut c.body);
                    }
                }
            },
            CppStmt::Switch { expr, arms, .. } => {
                self.expr(expr);
                for (_, b) in arms.iter_mut() {
                    self.body(b);
                }
            },
            CppStmt::StructuredBinding {
                names, ty, init, ..
            } => {
                self.expr(init);
                let t = ty.clone();
                for n in names.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
            },
            CppStmt::Decl(d) => self.decl(d),
            _ => {},
        }
    }

    fn expr(&mut self, e: &mut CppExpr) {
        match e {
            CppExpr::Call(f, args) => {
                for a in args.iter_mut() {
                    self.expr(a);
                }
                // 先尝试把被调名当模板调用解析/改写, 再递归 callee 子表达式
                // (处理 `f(g(1))` 与 `obj.method()` 内嵌调用)
                self.fn_call_site(f, args, true);
                self.expr(f);
            },
            CppExpr::BinOp(_, l, r) => {
                self.expr(l);
                self.expr(r);
            },
            CppExpr::UnaryOp(_, x) | CppExpr::Ref(x) | CppExpr::AddrOf(x) => self.expr(x),
            CppExpr::Member(o, _) | CppExpr::PtrMember(o, _) => self.expr(o),
            CppExpr::MemberStar(o, _) | CppExpr::PtrMemberStar(o, _) => self.expr(o),
            CppExpr::Cast(_, inner)
            | CppExpr::StaticCast { expr: inner, .. }
            | CppExpr::ConstCast { expr: inner, .. }
            | CppExpr::ReinterpretCast { expr: inner, .. }
            | CppExpr::DynamicCast { expr: inner, .. }
            | CppExpr::Delete(inner)
            | CppExpr::DeleteArr(inner)
            | CppExpr::Noexcept(inner)
            | CppExpr::Typeid(inner) => self.expr(inner),
            CppExpr::New(_, args) | CppExpr::InitList(args) | CppExpr::Comma(args) => {
                for a in args.iter_mut() {
                    self.expr(a);
                }
            },
            CppExpr::NewArr { count, .. } => self.expr(count),
            CppExpr::PlacementNew { ptr, args, .. } => {
                self.expr(ptr);
                for a in args.iter_mut() {
                    self.expr(a);
                }
            },
            CppExpr::TypedInitList { elems, .. } => {
                for a in elems.iter_mut() {
                    self.expr(a);
                }
            },
            CppExpr::MultiIndex(obj, idxs) => {
                self.expr(obj);
                for i in idxs.iter_mut() {
                    self.expr(i);
                }
            },
            CppExpr::Ternary {
                cond, then, els, ..
            } => {
                self.expr(cond);
                self.expr(then);
                self.expr(els);
            },
            CppExpr::OpCall { args, .. } => {
                for a in args.iter_mut() {
                    self.expr(a);
                }
            },
            CppExpr::Lambda(lam) => {
                let prev = self.env.class.take();
                self.env.push_scope();
                for (n, t) in lam.params.iter() {
                    self.env.declare(n.clone(), t.clone());
                }
                self.body(&mut lam.body);
                self.env.pop_scope();
                self.env.class = prev;
            },
            // D71: **template-id 出现在非调用位**（作函数指针值 / 取址 / 赋值或
            // 初始化的 RHS / 作实参传给非模板函数等）。调用位由 `Call` 分支经
            // `fn_call_site` 把被调模板名单态化并改写成 C 链接名；但 `foo<T>` 作
            // **值**用时不走 `Call`，原样留给 sema 的 `TemplateIdent` 分支，那里只
            // 按普通 Ident `lookup_unqualified` 查具体函数符号 —— 函数模板名从未作
            // 普通符号登记，查不中 → `undeclared template identifier`（libcpp
            // `identifiers.cc` 首错 `alloc_node<cpp_hashnode>` 赋给函数指针字段）。
            // 复用同一套单态化 + 改写逻辑（显式模板实参已完备，无需调用实参，
            // 故传空 `args`）：命中注册表即产出实例并改写为 `Ident(C 名)`；
            // `normalize_args` 无匹配时保持原样交回 sema（与改前行为一致，
            // 绝不把已成功的路径变坏 —— 值位 template-id 此前一律失败）。
            CppExpr::TemplateIdent { .. } => {
                let mut no_args: Vec<CppExpr> = Vec::new();
                self.fn_call_site(e, &mut no_args, false);
            },
            _ => {},
        }
    }
}

/// 推导表达式的类型 (仅供模板实参推导).
/// 覆盖常量/变量/取址/解引用/转型/嵌套调用等常见形态; 推不出返回 None.
/// D114/D107 + D258: 当前类作用域链的**单一真源**遍历 (自由函数版, 见
/// [`TplResolver::current_class_chain`]) —— 从 `env.class` 出发, 沿 `class_bases`
/// 上溯、`seen` 防环。`reg` 只在把「派生自类模板特化」的基类名换算成实例化键时用到
/// (GCC `wide-int.h` 一族现场); 只有 `env` 的调用方 (如 `infer_expr_ty`) 传 `None`,
/// 它查的键是源形态类名。自由函数 / 全局上下文返空 (无当前类)。
fn class_scope_chain(env: &TplEnv, reg: Option<&TemplateRegistry>) -> Vec<String> {
    let start = match &env.class {
        Some(c) => c.clone(),
        None => return Vec::new(),
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut stack = vec![start];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        out.push(c.clone());
        if let Some(bases) = env.class_bases.get(&c) {
            for (bname, bargs) in bases {
                stack.push(bname.clone());
                if let Some(args) = bargs {
                    if let Some(inst) = reg.and_then(|r| r.instance_class_name(bname, args)) {
                        stack.push(inst);
                    }
                }
            }
        }
    }
    out
}

fn infer_expr_ty(e: &CppExpr, env: &TplEnv) -> Option<MangleType> {
    match e {
        CppExpr::IntLit(v) => Some(if *v > i32::MAX as i64 || *v < i32::MIN as i64 {
            MangleType::Long
        } else {
            MangleType::Int
        }),
        CppExpr::FloatLit(t) => {
            let lt = t.to_ascii_lowercase();
            Some(if lt.ends_with('f') {
                MangleType::Float
            } else {
                MangleType::Double
            })
        },
        CppExpr::StrLit(_) | CppExpr::StrConcat(_) => {
            Some(MangleType::ptr(Box::new(MangleType::Char)))
        },
        CppExpr::Ident(n) => env.lookup(n),
        // D225 [class.this]: `this` 是**指针** prvalue ("pointer to cv T"), 不是 T 本身。
        // 过去这里返回按值的 `Class(当前类)`, 于是 `this->fld` 这条链在
        // `PtrMember` 的 `match bt { Pointer{..} => .., _ => None }` 上直接落空 ——
        // **类体内**内联成员函数里凡是 `this->…` 进模板调用实参位置的都推不出类型
        // (实测 GCC `rtx_jump_insn::jump_target ()` 的
        // `safe_as_a <rtx_code_label *> (((this)->u.fld[7]).rt_rtx)`, generator
        // 18/26 TU 的当前首错)。`ThisMember` 是另一条支 (非限定 `x` 直接命中成员),
        // 它按成员名查本类字段, 不经这个类型, 因此本处改动不影响它。
        // cv 位不在这里补: `TplEnv::class` 只记类名, const/volatile 的隐式对象参数
        // 信息由签名一侧承担, 指针本体身份先修对。
        CppExpr::This => env.class.clone().map(|c| MangleType::ptr(Box::new(MangleType::Class(c)))),
        CppExpr::ThisMember(m) => env
            .class
            .as_ref()
            .and_then(|c| env.class_fields.get(c))
            .and_then(|m2| m2.get(m))
            .cloned(),
        CppExpr::Member(o, m) | CppExpr::PtrMember(o, m) => {
            // D292 诊断补口: 这条链原先只在 `field_of` 内部打「类表键求错」的 miss,
            // 而**对象表达式本身推不出类型**时静默 `?` 返回 —— 于是真源
            // (`gcc/rtl.h` 的 `x->u.cpi.coeffs[i]`) 只剩一句 `实参类型推导失败`,
            // 看不出断在哪一层。两层都记账, 才能区分「名字查不到 / 层数不对」。
            let Some(bt) = infer_expr_ty(o, env) else {
                if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                    eprintln!("[tpl] mem-miss layer=object field={} obj={:?}", m, o);
                }
                return None;
            };
            let obj = member_object_ty(bt);
            let got = field_of(&obj, m, env);
            if got.is_none() && std::env::var_os("DCC_TPL_DEBUG").is_some() {
                eprintln!(
                    "[tpl] mem-miss layer=field field={} obj_type={}",
                    m,
                    crate::cpp::template::type_key(&obj)
                );
            }
            got
        },
        // D284 [expr.sub]/1: `a[i]` **就是** `*((a)+(i))` —— 元素类型只由 `a` 决定,
        // 下标不参与。少这一臂时 GCC `rtl.h` 的 `u.fld[N].rt_rtx` 一族 (RTX_FIELD /
        // XEXP / RTVEC_ELT 展开出来的「联合数组下标再取成员」) 整条链推不出类型,
        // 而 D279 的形参可行性筛在推不出类型的位置**不否决** (宁可不剪也不误剪),
        // 于是 `as_a <rtx_insn *> (…)` 选中 `machmode.h` 的 `as_a (machine_mode)`,
        // 它体里的 `T::includes_p` 拿 `T = rtx_insn *` 去限定名查找 —— 实测这正是
        // D282 之后 generator 榜首 18 只 TU 的停在点 (`/tmp/d283` 的 d279-blind 行)。
        // 非数组/指针 (重载了 `operator[]` 的类) 一律 None, 与缺臂时同行为: 不猜。
        CppExpr::BinOp(crate::cpp::parser::BinOpKind::Index, base, _) => {
            let bt = env.fold_typedef(&infer_expr_ty(base, env)?);
            match peel_refs(bt) {
                MangleType::Array(inner, _) => Some(*inner),
                MangleType::Pointer { to, .. } => Some(*to),
                // D295 [over.sub]/1: 类类型的下标是成员运算符调用, 元素类型 =
                // `operator[]` 的返回类型。D298: 选哪一枚由**被下标对象的 cv** 决定
                // (真源 `const_rtx x` 的 `x->u.cpi.coeffs[i]` 两版返回不同类型, 只能靠
                // 这一位选对); cv 看不出来时退回「候选全等才答」([`member_operator_ret`])。
                other => member_operator_ret(
                    &other,
                    crate::cpp::mangle::Operator::Index.encode_name(),
                    1,
                    env,
                    object_is_const(env, base),
                )
                .or_else(|| {
                    // D292 诊断补口: 被下标的对象**推得出类型但不是数组/指针**时,
                    // 整条链在日志里毫无痕迹 (上面两层只在断链时才说话)。真源
                    // `gcc/rtl.h:2420` 的 `CONST_POLY_INT_COEFFS (x)[i]` 就是这么停在
                    // 「系数数组」那一层, 看不出是字段类型记错了还是下标层丢了。
                    if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                        eprintln!(
                            "[tpl] index-miss got={}",
                            crate::cpp::template::type_key(&other)
                        );
                    }
                    None
                }),
            }
        },
        // D302 [meta.unary.trait]/1: 谓词的结果是编译期 `bool` 常量, 与实参是哪个类型
        // 无关 (值才是判据, 类型恒定)。
        CppExpr::TypeTrait { .. } => Some(MangleType::Bool),
        CppExpr::Ref(x) => infer_expr_ty(x, env).map(|t| MangleType::lref(Box::new(t))),
        CppExpr::AddrOf(x) => infer_expr_ty(x, env).map(|t| MangleType::ptr(Box::new(t))),
        CppExpr::Cast(t, _)
        | CppExpr::StaticCast { ty: t, .. }
        | CppExpr::ConstCast { ty: t, .. }
        | CppExpr::ReinterpretCast { ty: t, .. }
        | CppExpr::DynamicCast { ty: t, .. }
        | CppExpr::TypeidType(t) => Some(t.clone()),
        CppExpr::TypedInitList { ty, .. } => Some(ty.clone()),
        CppExpr::Call(f, _) => match &**f {
            CppExpr::Ident(n) => {
                if let Some(t) = env.fn_ret.get(n) {
                    return Some(t.clone());
                }
                // D258 [basic.lookup.unqual]/1: 成员函数体里的**非限定调用**带隐含 `this`
                // —— GCC `gcc/vec.h:342` 的 `vec_destruct (v->address (), v->length ())`
                // 在实例体里写成 `address ()` 时, 它是成员调用而不是全局调用。此前这里只看
                // `fn_ret` (全局函数表) ⇒ 实参类型推不出来 ⇒ 候选被 [temp.deduct] 判死 ⇒
                // 调用点名字不改写 ⇒ `undeclared identifier: vec_destruct`
                // (实测 D257 之后 generator 榜首)。
                class_scope_chain(env, None)
                    .iter()
                    .find_map(|c| env.class_mfns.get(c).and_then(|m| m.get(n.as_str())).cloned())
            }
            // M53: 成员调用 `h.get()` / `p->get()` 也是函数模板实参的常见形态.
            // 之前只当 None 回去, 使 `id(h.get())` 整个调用点不被实例化.
            // D259: 对象类型经 `member_object_ty` 归一 (引用层任意多, 再吃一层指针),
            // `vec<T> *&v` 的 `v->address ()` 以前在这里被判成「不是指针」而推不出。
            CppExpr::Member(obj, m) | CppExpr::PtrMember(obj, m) => {
                let bt = infer_expr_ty(obj, env)?;
                // D285: 同 `field_of` —— 对象的拼写可能是 typedef 名。
                let owner = class_owner_of(&member_object_ty(env.fold_typedef(&bt)))?;
                trace_owner_miss(env, &owner, m);
                env.class_mfns.get(&owner)?.get(m.as_str()).cloned()
            },
            CppExpr::QualifiedAccess(_, n) => env.fn_ret.get(n.as_str()).cloned(),
            _ => None,
        },
        CppExpr::UnaryOp(op, x) => match op {
            crate::cpp::parser::UnaryOpKind::Not | crate::cpp::parser::UnaryOpKind::LNot => {
                Some(MangleType::Bool)
            },
            crate::cpp::parser::UnaryOpKind::Deref => {
                let t = infer_expr_ty(x, env)?;
                match peel_refs(t) {
                    MangleType::Pointer { to: inner, .. } => Some(*inner),
                    _ => None,
                }
            },
            _ => infer_expr_ty(x, env),
        },
        CppExpr::BinOp(op, l, _r) => match op {
            crate::cpp::parser::BinOpKind::EqEq
            | crate::cpp::parser::BinOpKind::Ne
            | crate::cpp::parser::BinOpKind::Lt
            | crate::cpp::parser::BinOpKind::Gt
            | crate::cpp::parser::BinOpKind::Le
            | crate::cpp::parser::BinOpKind::Ge
            | crate::cpp::parser::BinOpKind::LAnd
            | crate::cpp::parser::BinOpKind::LOr => Some(MangleType::Bool),
            // `a[i]` 的元素类型 = 基类型解引用
            crate::cpp::parser::BinOpKind::Index => {
                let t = peel_refs(infer_expr_ty(l, env)?);
                let hit = match &t {
                    MangleType::Pointer { to: inner, .. } => Some((**inner).clone()),
                    MangleType::Array(inner, _) => Some((**inner).clone()),
                    MangleType::ArrayDyn(inner, _) => Some((**inner).clone()),
                    _ => None,
                };
                if hit.is_none() && std::env::var_os("DCC_TPL_DEBUG").is_some() {
                    eprintln!(
                        "[tpl] index_of miss: 基类型={}",
                        crate::cpp::template::type_key(&t)
                    );
                }
                hit
            },
            _ => infer_expr_ty(l, env),
        },
        CppExpr::Ternary { then, .. } => infer_expr_ty(then, env),
        CppExpr::Comma(v) => v.last().and_then(|x| infer_expr_ty(x, env)),
        CppExpr::Sizeof(_) => Some(MangleType::Ulong),
        CppExpr::TemplateIdent { name, args } => Some(MangleType::Template {
            name: name.clone(),
            args: args.clone(),
        }),
        _ => None,
    }
}

/// 剥掉**任意层**引用 ([dcl.ref]/1: 引用不是新对象, 是所指对象的别名; 表达式先做
/// 引用调整, 所以 `T *`、`T *&`、`T * const &` 三种书写指的是同一个对象)。
///
/// 要剥几层由类型的形状决定, 写死一层就会在「引用到指针」这类声明上断掉:
/// GCC `gcc/vec.h:342` 的 `va_heap::release (vec<T, va_heap, vl_embed> *&v)` 里
/// `v->address ()` 以前被判成「不是指针」, 实参类型推不出 ⇒ `vec_destruct` 的调用点
/// 不改写 ⇒ `undeclared identifier: vec_destruct` (实测 D259 之后 generator 榜首)。
/// 与 D254 同一口径。
fn peel_refs(t: MangleType) -> MangleType {
    let mut t = t;
    loop {
        match t {
            MangleType::Reference { to, .. } => t = *to,
            other => break other,
        }
    }
}

/// 成员访问的**对象**类型归一: 先剥引用层, 再吃一层指针。
///
/// 指针层对 `.` 也剥: `(*p).m` / `p[0].m` 的对象类型同样是指针, 与 M53 旧的
/// 「`.|->` 合并、剥一层」行为一致, 不新增误接受。类类型的 `->` 只有走
/// `operator->` 才合法 (未实现), 交回原类型让类表判定。
fn member_object_ty(ty: MangleType) -> MangleType {
    match peel_refs(ty) {
        MangleType::Pointer { to, .. } => *to,
        other => other,
    }
}

/// D259 诊断: 「对象类型 → 类表键」这一步断掉时打印**求得的键**与**同子串的已有键**。
/// 成员访问推不出类型有两种病因相反的表现: 实例类根本没进表 (登记缺口), 与类在表里
/// 但键的**拼法**不同 (任务 #39 的拼写依赖 key)。前者要补登记, 后者要统一身份,
/// 只看 `推导失败` 无法区分, 所以把键名与候选一起打出来。
fn trace_owner_miss(env: &TplEnv, owner: &str, member: &str) {
    if std::env::var_os("DCC_TPL_DEBUG").is_none() {
        return;
    }
    if env.class_fields.contains_key(owner) || env.class_mfns.contains_key(owner) {
        return;
    }
    let mut alike: Vec<&String> = env
        .class_fields
        .keys()
        .chain(env.class_mfns.keys())
        .filter(|k| k.contains(owner))
        .take(6)
        .collect();
    alike.sort();
    eprintln!(
        "[tpl] owner-miss member={} owner={} alike={:?}",
        member, owner, alike
    );
}

/// D295: 「一个成员名要在哪些类里找」的**单一真源** —— 本类 + 沿
/// [`TplEnv::class_bases`] 上溯的传递闭包 ([class.member.lookup]/1)。
///
/// 抽出来的理由: 字段查找 (`field_of`, D224) 原先自带一份栈遍历, 而成员运算符查找
/// ( [`member_operator_ret`]) 是同一条名字查找的另一类成员 —— 两处各写一份遍历,
/// 基类表的读法就会分叉 (D170 反复踩过的「两条通道各持半套规则」)。
fn class_lookup_chain(env: &TplEnv, owner: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut stack = vec![owner.to_string()];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if let Some(bases) = env.class_bases.get(&c) {
            for (bname, _bargs) in bases {
                stack.push(bname.clone());
            }
        }
        out.push(c);
    }
    out
}

/// D298 [over.match.viable]/1 + [over.match.best]/2: 「被下标的那个对象是不是 const」——
/// 它决定 `E[I]` 该选哪一枚成员 `operator[]` (const 对象不能绑非 const 的隐式对象参数,
/// 非 const 对象两枚都可行而非 const 版更优)。
///
/// **三态, `None` 只许在看不出来时给出**, 调用方据此退回「候选全等才答」。把 `None`
/// 当成 `Some(false)` 会让 const 对象选到非 const 版 —— 实测 `arr<2>` 两版返回不同类型时
/// 错选直接给出另一个值 (`/tmp/d298/r2.cpp`: g++ `201 101`), 正是这道判据要挡的静默错类型。
///
/// 本层能看见的 cv 只有两条来路, 都是「经由指针/引用」的: `MangleType` 的顶层 cv 挂在
/// 指针/引用上 (`to_cv`, D87/D276), 而**对象自身的顶层 cv** (`const arr<2> c;`) 在这一层
/// 根本没有表示 (§0.3 cv-on-leaves 缺口, 独立站)。所以真源 `const_rtx x` 的
/// `x->u.cpi.coeffs[i]` 走得通 (const 从指针所指进来), `const arr<2> c; c[0]` 走不通
/// (如实 `None`, 仍由 sema 那一层管)。`volatile` 同样如实 `None`: 成员运算符的 `this`
/// 只建模了 const 位 (D293 记的残留)。
fn object_is_const(env: &TplEnv, obj: &CppExpr) -> Option<bool> {
    match obj {
        // `p->m` 就是 `(*p).m` ([expr.ref]/4): 所在对象的 cv = 所指的 cv。
        CppExpr::PtrMember(base, _) => {
            let bt = env.fold_typedef(&infer_expr_ty(base, env)?);
            referent_is_const(&bt)
        },
        // `o.m`: 成员的 cv 跟着它所在的对象 ([expr.ref]/1 的左值性质), 一路上溯到
        // 那个看得见 cv 的层 (指针/引用) 为止; 上溯到裸对象就 `None`。
        CppExpr::Member(base, _) => object_is_const(env, base),
        // `*p`: 剥一层间接后看所指。
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Deref, p) => {
            let bt = env.fold_typedef(&infer_expr_ty(p, env)?);
            referent_is_const(&bt)
        },
        // `a[i]` / `p[i]` ([expr.sub]/1 给出的是左值): 元素的 cv 来自数组/所指那一层。
        CppExpr::BinOp(crate::cpp::parser::BinOpKind::Index, base, _) => {
            let bt = peel_refs(env.fold_typedef(&infer_expr_ty(base, env)?));
            if matches!(bt, MangleType::Pointer { .. }) {
                referent_is_const(&bt)
            } else {
                object_is_const(env, base)
            }
        },
        // 引用变量就是被引用对象 ([dcl.ref]/1): `const T &r; r.m` 的 `m` 是 const。
        CppExpr::Ident(n) => match env.lookup(n)? {
            t @ MangleType::Reference { .. } => referent_is_const(&t),
            _ => None,
        },
        _ => None,
    }
}

/// 一个**指针/引用类型**的所指是否 `const` (非指针/引用 = 看不出来)。`volatile` 一律
/// `None` —— 本层的成员运算符候选只有 const 一位可判 (见 [`object_is_const`])。
fn referent_is_const(t: &MangleType) -> Option<bool> {
    let cv = match t {
        MangleType::Pointer { to_cv, .. } | MangleType::Reference { to_cv, .. } => *to_cv,
        _ => return None,
    };
    if cv.is_volatile {
        return None;
    }
    Some(cv.is_const)
}

/// D295 [over.sub]/1 + [over.match.oper]/3.2: 类类型 `E1[E2]` 就是
/// `E1.operator[](E2)` —— 元素类型是那个成员运算符的**返回类型**。
///
/// 候选筛两步, 顺序固定:
///
/// 1. **定候选集**: 沿基类链在**第一层声明这个名字的作用域**停下来 ([class.member.lookup]/1,
///    派生类的同名声明屏蔽基类的), 再**按对象的 cv 筛可行集** (判据来自 [`object_is_const`]):
///    对象确是 const ⇒ 只有 `operator[] const` 可行 ([over.match.viable]/1: 非 const 的
///    隐式对象参数 `X&` 绑不上 const 对象); 对象确**非** const ⇒ 两枚都可行, 非 const 版
///    更优 ([over.match.best]/2 走同一族排序), 非 const 版不存在时才用 const 版;
///    对象 cv **看不出来** ⇒ 不筛 (保持全候选)。
/// 2. **折掉别名后必须全等才答** ([dcl.typedef]/1)。cv 两版返回*不同*类型而第 1 步又
///    筛不出唯一一枚时, 挑一边就是静默错类型 —— 与 D284 在下标臂上「不猜」同一口径:
///    宁可少一枚实例化候选 (回到那条诚实硬错), 不许凭猜测塞一枚错的进来。
///    GCC 现场正是这一形: `trailing_wide_int` 与 `WIDE_INT_REF_FOR(trailing_wide_int_storage)`
///    是两个不同的类 (`gcc/wide-int.h:1777+1782-1783`), 只有第 1 步给出 const 才能答。
///
/// 折别名在先则是 [dcl.typedef]/1: 两种书写是同一个类型, 不折就把它们当成两个候选,
/// 这一条曾把答案整个挡掉 (`trailing_wide_int` 与 `const_reference` 同指一个类型)。
fn member_operator_ret(
    bt: &MangleType,
    op: &'static str,
    arity: usize,
    env: &TplEnv,
    obj_const: Option<bool>,
) -> Option<MangleType> {
    let owner = class_owner_of(bt)?;
    // 第 1 步: 定候选集。(类, op, arity, 返回类型) 里带上 cv 位, 好让「非 const 版优先、
    // 没有再退 const 版」这条偏序一次算完, 而不是逐类各自决定。
    //
    // [class.member.lookup]/1: 沿基类链找这个名字, **在第一层声明它的作用域停下来** ——
    // 派生类里的同名声明屏蔽基类里的那些。把整条链的候选汇在一起 (改前的写法) 会让
    // 「派生类只有非 const 版 + 基类有 const 版」在 const 对象上越过屏蔽去答基类那一枚,
    // 而 g++ 在那里是硬错 (`passing 'const box' as 'this' argument discards qualifiers`) ——
    // 那是静默接受非法程序, 比少推一枚实例化候选严重。
    let mut viable: Vec<(bool, MangleType)> = Vec::new();
    let mut declared = false;
    for c in class_lookup_chain(env, &owner) {
        let entries = match env.class_ops.get(&c) {
            Some(v) => v,
            None => continue,
        };
        let mut here = false;
        for (o, is_const, n, ret) in entries {
            if *o != op || *n != arity {
                continue;
            }
            here = true;
            // [dcl.typedef]/1: 别名与它命名的是同一个类型, 所以两版 `operator[]`
            // 一个写 `trailing_wide_int`、一个写 `const_reference` 时**不是歧义** ——
            // 先按别名折成具体类型再比 (与 D285 的字段查找、D291 的实参身份同一
            // 判据; 不折就把两种书写当成两个候选类型, 结果是本格整个推不出)。
            let ret = env.fold_typedef(ret);
            match obj_const {
                // 对象确是 const: 非 const 版的隐式对象参数 `X&` 绑不上它 ([over.match.viable]/1)。
                Some(true) => {
                    if *is_const {
                        viable.push((true, ret));
                    }
                },
                // 对象确**非** const: 两枚都可行 (非 const 版更优, 见下面那步)。
                // cv 看不出来: 不筛, 交给第 2 步的全等判据。
                Some(false) | None => viable.push((*is_const, ret)),
            }
        }
        if here {
            declared = true;
            break;
        }
    }
    if !declared && std::env::var_os("DCC_TPL_DEBUG").is_some() {
        eprintln!(
            "[tpl] op-ret miss: op={} arity={} owner={}",
            op, arity, owner
        );
    }
    if declared
        && viable.is_empty()
        && std::env::var_os("DCC_TPL_DEBUG").is_some()
    {
        // 名字找到了, 但这一层的每一枚都被 cv 筛掉了 —— 程序本身非法 (g++ 报丢限定符)。
        // 本层如实弃答, 不猜。
        eprintln!(
            "[tpl] op-ret cv-infeasible: op={} arity={} owner={} obj_const={:?}",
            op, arity, owner, obj_const
        );
    }
    // 「非 const 版优先」在这一层落进可行集: 对象非 const 且存在非 const 版时,
    // 把 const 版那条筛掉 (它们返回不同类型时, 选错 = 静默错值)。
    if obj_const == Some(false) && viable.iter().any(|(c, _)| !*c) {
        viable.retain(|(c, _)| !*c);
    }
    let mut found: Option<MangleType> = None;
    for (_c, ret) in viable {
        match &found {
            None => found = Some(ret),
            // 同一字段在两条基类路径上类型不同 = 歧义, 不猜 (宁可推不出)
            Some(prev) if prev != &ret => {
                if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                    eprintln!(
                        "[tpl] op-ret ambiguous: op={} arity={} owner={} obj_cv={:?} 已得={} 又得={}",
                        op,
                        arity,
                        owner,
                        obj_const,
                        crate::cpp::template::type_key(prev),
                        crate::cpp::template::type_key(&ret)
                    );
                }
                return None;
            }
            Some(_) => {}
        }
    }
    found
}

/// 取类类型的字段类型 (`bt` 可以是 Class / Template / 已实例化名)
fn field_of(bt: &MangleType, field: &str, env: &TplEnv) -> Option<MangleType> {
    // D285: 对象的**拼写**可能是 typedef 名 (`rtx` = `struct rtx_def *`), 而类表按目标
    // 类名建键, 不折就在这一步断链。折出来是指针/引用时要把对象层再吃一次 —— 调用方
    // 拿到的是「别名名」, 它按值那一层已经剥过 (`member_object_ty`), 别名目标却可能
    // 本身是指针 (`p->m` 的 `p : rtx`)。只在**折叠改变了类型**时吃, 否则会多剥一层。
    let folded = env.fold_typedef(bt);
    let bt = &match folded {
        MangleType::Pointer { .. } | MangleType::Reference { .. } if &folded != bt => {
            member_object_ty(folded)
        },
        other => other,
    };
    let owner = match class_owner_of(bt) {
        Some(o) => o,
        // D292: 对象类型**不是类/特化** (Opaque / Auto / 未折的别名…) 时也必须有记录,
        // 否则「哪一层断的」在日志里彻底隐形。
        None => {
            if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                eprintln!(
                    "[tpl] field_of no-class-key: bt={} field={}",
                    crate::cpp::template::type_key(bt),
                    field
                );
            }
            return None;
        },
    };
    trace_owner_miss(env, &owner, field);
    // D224: 被访问的成员可能**只存在于基类**里 —— GCC 的
    // `struct rtx_insn : public rtx_def` 没有任何自有成员, `(insn)->u` 的 `u` 全部来自
    // 基类 ([class.member.lookup]/1: 非限定成员名先在派生类里找, 再沿基类链上溯)。
    // 过去这里只看本类键, 于是该表达式类型推不出 → `safe_as_a` / `as_a` / `dyn_cast`
    // 一族候选全灭 (generator 18/26 TU 的统一首错的第二半)。
    // 遍历真源是 [`class_lookup_chain`] (`TplEnv::class_bases` 那张表, 与 D114 的
    // `current_class_chain` 同源); 成员运算符查询共用同一条链。
    let chain = class_lookup_chain(env, &owner);
    let mut found: Option<MangleType> = None;
    for c in &chain {
        if let Some(f) = env.class_fields.get(c).and_then(|m| m.get(field)) {
            match &found {
                None => found = Some(f.clone()),
                // 同一字段在两条基类路径上类型不同 = 歧义, 不猜 (宁可推不出)
                Some(prev) if prev != f => {
                    if std::env::var_os("DCC_TPL_DEBUG").is_some() {
                        eprintln!("[tpl] field_of ambiguous: field={} in {} / {}", field, c, chain.len());
                    }
                    return None;
                },
                Some(_) => {},
            }
        }
    }
    if found.is_none() && std::env::var_os("DCC_TPL_DEBUG").is_some() {
        eprintln!(
            "[tpl] field_of miss: bt={} field={} 查过的类={:?}",
            crate::cpp::template::type_key(bt),
            field,
            chain
        );
    }
    found
}

/// 模板引用走查器的**去向**: 产出表 + 当前使用点的实例化位置。
///
/// 各 `collect_template_refs_from_*` 只把它原样往下传, 唯一改动 `point.ns` 的
/// 地方是跨过命名空间边界 (见 `RefSink::enter_ns_child` / `leave_ns_child`),
/// 于是每一条产出的引用都自带**它自己**那条使用点路径 —— 这是「按实例化点落位」
/// (见 [`InstPoint`]) 能精确到命名空间体内位置的原因。
struct RefSink {
    /// 当前使用点 (top 由触发它的顶层声明给定, ns 随下降逐段延长)
    point: InstPoint,
    /// D195: 顶层 / 命名空间级 typedef·using 别名 → 目标类型 (共享, 每 TU 建一次)。
    ///
    /// 别名只是**另一个名字**, 完整性要求穿透到目标: `T v;` 要求 `T` 的目标
    /// 完整。D195 把别名行的实例化推迟之后, 若不顺着别名再走一遍, 被推迟的
    /// 实例化就永远等不到它真正的完整性使用点 (`wide_int` 全是这么用的)。
    aliases: std::rc::Rc<std::collections::HashMap<String, MangleType>>,
    /// D195: 别名链展开深度, 防自指别名 (`typedef A B;` 且 B 的目标又含 A) 递归。
    alias_depth: usize,
    /// 是否在命名空间**链**上 (一旦穿过类体 / `extern "C"` 块 / `export` 块,
    /// 链就不再描述可容纳独立类定义的词法层 —— 清空, 实例退回顶层落位)
    items: Vec<(String, Vec<MangleType>, InstPoint)>,
    /// D199: 当前**词法可见**的「名字 → 声明类型」表 (所在函数的形参 + 已走过的
    /// 局部声明)。收集器是纯句法走查, 看不见类型; 而「成员访问 / `sizeof(表达式)`」
    /// 这两类完整性使用点的类型就藏在被访问的那个**对象名**的声明里
    /// (`x.len` 要求 `x` 的类型完整)。没有这张表, 只经由引用/指针形参被用到的
    /// 特化 (`int f (const wide_int_ref &x) { return x.len; }`) 永远不会进工作表 ——
    /// 实测 24/26 只 generator TU 与 `gcc/cp` 的同一首错就是这么来的
    /// (`invalid use of incomplete type
    /// '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'`, 触发点是
    /// `gcc/wide-int.h:1289` `wide_int_storage::from` 体里的 `x.len` / `x.val`)。
    /// 按函数进入/退出 (见 [`RefSink::enter_fn_scope`]), 与 [basic.scope.hiding] 一致。
    ///
    /// 存的是**作用域栈**而不是单张表: 成员访问的使用点可以在声明它的那个块之外
    /// (循环体、嵌套块), 所以查名字必须沿栈由内向外看 ([basic.scope.block]);
    /// 出块时整层丢弃, 于是同名变量在相邻块里换类型也不会互相污染。
    vars: Vec<HashMap<String, MangleType>>,
    /// D264 [local.classes]: 每层词法作用域里**块作用域引入的类型名** (体里的
    /// `struct U {…};` / `enum E {…}`), 与 [`Self::vars`] 同进同出
    /// (见 [`RefSink::push_var_scope`])。
    ///
    /// 存在的理由: 引用实参里出现这样一个名字时, 该实例化请求**不属于本 TU** ——
    /// 那个名字只在它所在的那个模板体 (以及该体的每一个实例化) 里有意义。
    /// `gcc/vec.h:1387` 的 `typedef vec<U, A, vl_embed> vec_embedded;` 正是这一形
    /// 状: 为它生成 `__dcc_template_vec_U_va_heap_vl_embed` 会要求 `U` 的布局,
    /// 而 `U` 的 `char data[sizeof (T)];` 在 `T` 不在场的情况下根本无值可折。
    /// g++ 在这个体未被实例化时两者都不生成 —— 不生成才是真值。
    local_ty_scopes: Vec<Vec<String>>,
}

impl RefSink {
    fn push_ref(&mut self, name: &str, args: &[MangleType]) {
        // D264 [local.classes] + [temp.inst]: 实参提到**块作用域类型名**的引用不是
        // 本 TU 的使用点。那个名字随它所在的体一起存在 (或被 `filter_template_decls`
        // 挡在语义层之外), 为它生成实例就会要求它的布局 —— 而模板体里它的布局可能
        // 依赖尚未绑定的形参 (`struct alignas (T) U { char data[sizeof (T)]; };`)。
        // 不生成 = g++ 在同一位置的作为 (体未实例化时什么都不产出)。
        if self.local_types_hit(args) {
            if std::env::var("DCC_TPL_DEBUG").is_ok() {
                let keys: Vec<String> = args
                    .iter()
                    .map(crate::cpp::template::type_key)
                    .collect();
                eprintln!(
                    "[tpl] skip-body-local {}<{}> (块作用域类型, 不属于本 TU)",
                    name,
                    keys.join(", ")
                );
            }
            return;
        }
        self.items
            .push((name.to_string(), args.to_vec(), self.point.clone()));
    }

    /// D264: 本层往外的可见块作用域类型名里, 有没有被这批实参提到的。
    fn local_types_hit(&self, args: &[MangleType]) -> bool {
        // 热路径: 只有本项**确实见过**块作用域类型定义时才摊平一次。
        if !self.local_ty_scopes.iter().any(|s| !s.is_empty()) {
            return false;
        }
        let flat: Vec<String> = self.local_ty_scopes.iter().flatten().cloned().collect();
        args.iter()
            .any(|a| crate::cpp::template::type_mentions_name(a, &flat))
    }

    /// D264: 记下本层引入的块作用域类型名 ([basic.scope.block] 内它与同名全局类型
    /// 互相遮蔽, 所以只在声明它的那一层及其内层可见)。
    fn declare_local_type(&mut self, name: &str) {
        if !name.is_empty() {
            if let Some(top) = self.local_ty_scopes.last_mut() {
                top.push(name.to_string());
            }
        }
    }

    /// D264: 展平当前所有层里可见的块作用域类型名, 交给 [`TplResolver`] 在
    /// 「调用点推导」那条路上用同一条判据 (`r.decl` 阶段不走 [`Self::push_ref`])。
    fn flatten_local_types(&self) -> Vec<String> {
        self.local_ty_scopes
            .iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// 压一层词法作用域 (函数体 = 形参层, 复合语句 = 局部层)。
    fn push_var_scope(&mut self, initial: Vec<(String, MangleType)>) {
        let mut m = HashMap::new();
        for (n, t) in initial {
            if !n.is_empty() {
                m.insert(n, t);
            }
        }
        self.vars.push(m);
        // D264: 块作用域类型名与变量名共用同一条作用域链 —— 同生同灭, 否则
        // 出块之后的引用会被块里的名字错误跳过 (那是漏实例化)。
        self.local_ty_scopes.push(Vec::new());
    }

    fn pop_var_scope(&mut self) {
        self.vars.pop();
        self.local_ty_scopes.pop();
    }

    /// 声明一个本层可见的名字 (局部变量 / 形参)。
    fn declare_var(&mut self, name: &str, ty: &MangleType) {
        if !name.is_empty() {
            if let Some(top) = self.vars.last_mut() {
                top.insert(name.to_string(), ty.clone());
            }
        }
    }

    /// 沿作用域栈由内向外查名字 ([basic.scope.block] / [basic.scope.hiding])。
    fn lookup_var(&self, name: &str) -> Option<MangleType> {
        self.vars.iter().rev().find_map(|s| s.get(name).cloned())
    }

    /// 进入一个函数/构造/析构体的词法层: 形参名遮蔽外层一切同名, 离开时整层还原。
    /// 顶层 `GlobalVar` 的名字不需要进来 —— 它们自己的臂已按 `Complete` 收集过类型,
    /// 成员访问那次只是重复命中 `done` 短路, 无副作用。
    fn enter_fn_scope(&mut self, params: &[(String, MangleType)]) {
        self.push_var_scope(params.to_vec());
    }

    fn leave_fn_scope(&mut self) {
        self.pop_var_scope();
    }

    /// 进入命名空间的一个子声明: 压上 `(命名空间名, 子声明在该体内的下标)`。
    fn enter_ns_child(&mut self, ns: &str, local: usize) {
        self.point.ns.push((ns.to_string(), local));
    }

    fn leave_ns_child(&mut self) {
        self.point.ns.pop();
    }

    /// 穿过不能容纳独立类定义的词法层 (类体 / extern 块 / export 块):
    /// 记录并清空链, 离开时恢复。
    fn suspend_ns_chain(&mut self) -> Vec<(String, usize)> {
        std::mem::take(&mut self.point.ns)
    }

    fn resume_ns_chain(&mut self, saved: Vec<(String, usize)>) {
        self.point.ns = saved;
    }
}

/// D195: 某个类型位置是否**要求完整类型**。
///
/// [temp.inst]/2: 类模板特化只在类型被「要求完整」的地方才被隐式实例化
/// (定义对象、`sizeof`、成员访问、基类子句、按值形参…)。typedef/using 目标、
/// 指针/引用所指、纯声明 (无体) 的返回/形参都**不**触发实例化。
///
/// 这不是学术洁癖, 而是 `gcc/wide-int.h` 的形状: `:336` 只前向声明
/// `class wide_int_storage;`, `:343` 就是 `typedef generic_wide_int
/// <wide_int_storage> wide_int;`, 而那个类的定义要到 `:1125`。g++ 在 `:343`
/// 不实例化 (基类此时不完整也不报错), dcc 此前在收集阶段把它当使用点强行
/// 实例化, 于是 generator 24/26、gcc/cp 大部分 TU 首错都是
/// `base class 'wide_int_storage' is incomplete`。
///
/// `Deferred` 位置的引用因此**不进工作表** (也不进 `seen_class`), 留给后面
/// 真正要求完整性的使用点按标准语义实例化。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Complete,
    Deferred,
}

/// D195→D199: 一条**函数声明**的完整性画像: `(返回类型, 按值形参表)`。
///
/// 判据只有一个: 这条声明是不是**定义** ([dcl.fct]/6 + [temp.inst]/2)。
///   * 定义 —— 函数体要构造返回对象、要按值拷贝/销毁形参, 两者都必须能量尺寸
///     ⇒ `Complete`, 特化在这里被隐式实例化;
///   * 纯声明 —— 既不要求返回类型完整, 也不要求按值形参完整 ⇒ `Deferred`。
///
/// g++ 15.3 逐条实测 (见夹具 `d199_completeness_def_vs_decl.cpp` 的 12 行
/// oracle 表, 用「实例化必报错」的 `bad<N> : inc<N>` 形状区分实例化与否):
/// `bad<1> f();` / `void h(bad<1> a);` 接受且不实例化;
/// `bad<1> f() { return bad<1>(); }` / `void h(bad<1> a) {}` 则实例化并报错。
///
/// 两条历史偏差都由「判据取错位置」引起, 现在在这里一次收口:
/// 1. 旧版返回类型**无条件** `Deferred` (注释写的是「返回类型无论声明还是定义
///    都不要求」)。但 [dcl.fct]/6 的完整性要求恰恰在**定义**上, 于是
///    `answer<1> g() { return answer<1>(); }` 这种「函数定义按值返回特化」的
///    实例永远不进工作表 —— 而 sema 端 `build_function` 对定义本来就要求返回
///    类型完整 (`src/cpp/sema.rs` 的 `require_complete_type(&ret_ty)`),
///    两端口径不一致就得到 D184/D199 的那一墙:
///    `invalid use of incomplete type '__dcc_template_*'`。`gcc/wide-int.h`
///    里成百条 `inline wide_int_ref get_range (...) { ... }` **定义**全是这个
///    形状, 这就是 generator 24/26 与整个 `gcc/` mainline 的首错。
/// 2. 旧版形参用 `body.stmts.is_empty()` 当「是否定义」的代理 —— 空体定义
///    (`void h(answer<1> a) {}`) 因此被误判成声明而推迟, 同上错位。
///    `CppBody::is_decl` 才是解析端给出的唯一真源, 且与 sema 端同一个位。
///
/// 注意与 [`MangleType::Function`] 的区别: 函数**类型** (`void cb(bad<1>)`、
/// `typedef bad<1> (*fp)(bad<1>)`) 无论出现在声明还是定义里都不要求签名类型
/// 完整 (实测 g++ 三条全接受), 那条走它自己的臂, 不在这里。
fn fn_needs(body: &CppBody) -> (Need, Need) {
    if body.is_decl {
        (Need::Deferred, Need::Deferred)
    } else {
        (Need::Complete, Need::Complete)
    }
}

/// 函数类声明 (自由函数 / 成员函数 / 运算符函数) 的唯一收集口径:
/// 签名按 [`fn_needs`] 判定, 然后下钻函数体。三条臂过去各写各的
/// (运算符函数干脆没有臂, 落进 `_ => {}` 整体不收集 —— GCC 的
/// `wide-int.h` 里 `operator-`/`operator+` 全是按值返回, 那些实例就这样
/// 静默丢了), 现在一律走这里, 完整性规则只此一处。
fn collect_fn_signature_and_body(
    ret: &MangleType,
    params: &[(String, MangleType)],
    body: &CppBody,
    done: &HashSet<String>,
    out: &mut RefSink,
) {
    let (ret_need, param_need) = fn_needs(body);
    collect_template_refs_from_type(ret, done, out, ret_need);
    for (_, t) in params {
        collect_template_refs_from_type(t, done, out, param_need);
    }
    // D199: 体要在**有形参名**的词法环境里走查 —— `x.len` 这类完整性使用点靠
    // `RefSink::vars` 才知道 `x` 声明的是什么类型 (见该字段的注释)。
    out.enter_fn_scope(params);
    collect_template_refs_from_body(body, done, out);
    out.leave_fn_scope();
}

/// D195: 收集**词法作用域级** (顶层与命名空间体内) 的 typedef / using 别名 → 目标类型。
///
/// 只收这一层: 类体内的成员别名 (`struct X { typedef T type; }`) 裸名高度重名,
/// 按裸名建表会把两个不相干的别名当成同一个类型 —— 那是静默错值, 宁可不穿透。
/// 头文件被 include 两次时的同名别名取先到的一条 (目标相同, 无差别)。
fn collect_scope_typedefs(decls: &[CppDecl], out: &mut HashMap<String, MangleType>) {
    for d in decls {
        match d {
            CppDecl::Typedef { target, name } => {
                if !matches!(target, MangleType::Class(n) if n == name) {
                    out.entry(name.clone()).or_insert_with(|| target.clone());
                }
            },
            CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
                collect_scope_typedefs(body, out);
            },
            _ => {},
        }
    }
}

/// D269: 类外成员定义 `Tpl<实参>::m` 的限定前缀 → 那个特化的实例化请求。
///
/// [basic.def.outside]/2: 定义一个成员要求它所属的类**已经定义**; 对类模板特化
/// 而言那就是「此刻把它实例化出来」(g++ 正是在这里隐式实例化)。此前只有显式特化的
/// **声明**会推引用 (D204 的 `CppDecl::FullSpec` 臂), 于是「主模板里只写成员原型 +
/// 定义在类外 + 全 TU 没有别的使用点」这一形状 —— `gcc/is-a.h:196` 声明
/// `template <typename U> static inline bool test (U *p);`, 定义在
/// `gcc/gimple.h:964` 的 `is_a_helper <gasm *>::test` —— 在 sema 那一刻查不到实例类:
/// `out-of-line member 'test': unknown class 'is_a_helper<int *>'`。
///
/// 实参文本必须换成与使用点**同一份**编码, 否则同一个特化会得到两个实体 (D170 红线);
/// 唯一真源是 [`TemplateRegistry::written_spec_args`] (sema 查同名特化用的就是它)。
fn outside_class_prefix_ref(
    reg: &TemplateRegistry,
    d: &CppDecl,
) -> Option<(String, Vec<MangleType>)> {
    let (class, body) = match d {
        CppDecl::MemberFn { class, body, .. } => (class, body),
        CppDecl::Ctor { class, body, .. } => (class, body),
        CppDecl::Dtor { class, body, .. } => (class, body),
        CppDecl::OperatorFn { class, body, .. } => (class.as_ref()?, body),
        _ => return None,
    };
    // 纯声明不要求完整类型 ([temp.inst]/2), 与 `fn_needs` 同一判据。
    if body.is_decl {
        return None;
    }
    let seg = *crate::cpp::template::split_qualified_depth0(class).last()?;
    let (base, args_text) = crate::cpp::template::split_template_id_segment(seg);
    let args_text = args_text?;
    let args = reg.written_spec_args(base, args_text)?;
    if args.is_empty() {
        return None;
    }
    Some((base.to_string(), args))
}

/// 从声明中收集所有模板类型引用 (类模板)
fn collect_template_refs_from_decl(
    d: &CppDecl,
    done: &HashSet<String>,
    out: &mut RefSink,
) {
    match d {
        CppDecl::GlobalVar { ty, init, .. } => {
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            // 初始化式里的模板实例 (`int a = is_pointer<int*>::value;`) 同样是**使用点**:
            // 不走表达式遍历就不会触发实例化, sema 随后找不到那个类符号,
            // 只能报 `undeclared tpl static access: value`。
            if let Some(e) = init {
                collect_template_refs_from_expr(e, done, out);
            }
        },
        CppDecl::FreeFn {
            ret, params, body, ..
        } => {
            // D199: 返回类型与按值形参的完整性都由「声明 vs 定义」这一个判据决定,
            // 见 `fn_needs`。旧版把返回类型无条件 `Deferred`, 正是
            // `answer<1> g() { return answer<1>(); }` 那一墙的根因。
            collect_fn_signature_and_body(ret, params, body, done, out);
        },
        CppDecl::Class(c) => {
            if std::env::var("DCC_D196_DEBUG").is_ok() {
                eprintln!(
                    "[d196-class] {} members={}",
                    c.name,
                    c.members
                        .iter()
                        .map(|m| match m {
                            CppDecl::MemberVar { name, init, .. } => {
                                format!("{}:{:?}", name, init.as_ref().map(|e| format!("{:?}", e)).unwrap_or_default())
                            },
                            other => format!("{:?}", std::mem::discriminant(other)),
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                );
            }
            // 基类中的模板引用
            for base in &c.bases {
                if let Some(args) = &base.template_args {
                    out.push_ref(&base.name, args);
                }
            }
            // 类体内的使用点不能把实例落在类体里 (那会变成嵌套类), 链在此截断。
            let saved = out.suspend_ns_chain();
            for m in &c.members {
                collect_template_refs_from_decl(m, done, out);
            }
            out.resume_ns_chain(saved);
        },
        CppDecl::MemberVar { ty, init, .. } => {
            // 非静态数据成员决定类的大小, 必然要求完整类型。
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            // D196: 类内**静态成员初值**也是一个使用点 ([class.static.data]/5 的
            // 常量要在本类被看见时就有值)。不收集它, 只出现在初值里的特化就永远不会
            // 被实例化 —— `static const int v = traits<box<T>>::s;` 里的
            // `traits<box<int>>` 正是这种引用 (GCC `gcc/wide-int.h:835-838` 的
            // `is_sign_extended` / `needs_write_val_arg` 全是这个形状), sema 随后
            // 既找不到实例类也折不出常量, 只能在 `box<int>::v` 的使用点报
            // `identifier '__dcc_template_box_int' is not a value`。
            // 与 `GlobalVar` 臂同一口径: 初值里的模板 id 走表达式遍历。
            //
            // 依赖形态不会在这里漏成噪声: 源模板体 (`CppDecl::Template`) 根本不进本
            // 收集器 (上面 `Template` 无臂, 落 `_ => {}`), 能走到这里的只有代入实参
            // 之后的实例声明, 其初值里的 `TplStaticAccess` 实参已是具体类型。
            if let Some(e) = init {
                if std::env::var("DCC_D196_DEBUG").is_ok() {
                    eprintln!("[d196-collect] MemberVar init={:?}", e);
                }
                collect_template_refs_from_expr(e, done, out);
            }
        },
        // D204 ([temp.spec]/1 + [basic.def.outside]/1, 站点 `gcc/wide-int.h:2061` 声明
        // `:2079` 定义): **显式特化的声明点自己就是一个使用点**。特化体里的成员可以
        // 只在类内写原型、把定义写在类外的限定名 `Ns::Tpl<Arg>::m` 上 —— 那条定义
        // 要求这个类实体**此刻已经存在**。此前只有别处的使用点才驱动单态化, 于是
        // 实例类按「使用点锚点」落到类外定义之后: 定义那一刻它只有名字、没有成员表
        // (`register_classes_deep` 的前向登记), 定义被挂到一张空成员表上, 类体随后
        // 构建时又把那张表整个重建 —— 两条声明各落一半, 使用点于是报
        // `identifier '__dcc_template_…' is not a value (登记的类别是 class)`;
        // 若全 TU 没有别的使用点, 连类外定义本身都找不到那个类
        // (`out-of-line member '…': unknown class 'wi::int_traits<wi :: hwi_with_prec>'`)。
        // 实测这是 25/34 只 generator、38/41 只 gcc/cp、11/11 只 gcc/c 首错的同一条根因。
        // 现在把锚点钉在特化声明之后 (声明先于任何类外定义是 [temp.expl.spec] 的要求),
        // 于是「声明在类内 / 定义在类外」与「就地定义」两种书写落到同一个类实体。
        // `has_body == false` (D201: `template<> class allocator<void>;`) 不是实体,
        // 依旧不推 —— 与 `collect_templates_from_decl` 的 FullSpec 臂同一判据。
        CppDecl::FullSpec {
            class,
            specific_args,
            has_body: true,
        } => {
            if !done.contains(&TemplateRegistry::key_for(&class.name, specific_args)) {
                out.push_ref(&class.name, specific_args);
            }
        },
        CppDecl::MemberFn {
            ret, params, body, ..
        } => {
            // D199: 与自由函数同口径 (类内声明的返回/按值形参不要求完整,
            // 类外定义要求) —— 见 `fn_needs`。
            collect_fn_signature_and_body(ret, params, body, done, out);
        },
        // D199: 运算符函数此前**没有臂** (落进 `_ => {}`, 连函数体都不收集),
        // 于是 `wide_int_ref operator- (const wide_int_ref&)` 这类按值返回的
        // 定义既不实例化返回类型也不下钻体 —— 与 FreeFn/MemberFn 同一规则。
        CppDecl::OperatorFn {
            ret, params, body, ..
        } => {
            collect_fn_signature_and_body(ret, params, body, done, out);
        },
        CppDecl::Ctor {
            params,
            inits,
            body,
            ..
        } => {
            // 构造函数没有返回类型, 形参表仍按「声明 vs 定义」判定。
            let (_, param_need) = fn_needs(body);
            for (_, t) in params {
                collect_template_refs_from_type(t, done, out, param_need);
            }
            out.enter_fn_scope(params);
            // 构造初始化列表的实参 (`X() : v(is_pointer<int*>::value) {}`)
            for i in inits {
                for a in &i.args {
                    collect_template_refs_from_expr(a, done, out);
                }
            }
            collect_template_refs_from_body(body, done, out);
            out.leave_fn_scope();
        },
        CppDecl::Dtor { body, .. } => {
            // 析构没有形参, 但仍要开一层干净词法环境 (体内的局部声明只在本层可见)。
            out.enter_fn_scope(&[]);
            collect_template_refs_from_body(body, done, out);
            out.leave_fn_scope();
        },
        CppDecl::Typedef { target, .. } => {
            // D195: 别名只是给类型起名, 不要求完整类型 ([temp.inst]/2) ——
            // 这里若照样实例化, `typedef generic_wide_int<wide_int_storage> wide_int;`
            // 就会在基类还不完整的行上实例化它 (见 `Need` 的注释)。
            collect_template_refs_from_type(target, done, out, Need::Deferred);
        },
        CppDecl::Namespace { name, body } | CppDecl::InlineNamespace { name, body } => {
            // 命名空间是可容纳独立类定义的**词法层**: 把使用点在体内的下标
            // (与 `filter_template_decls` 同口径 —— 模板声明不占位) 压进链,
            // 让实例落回它真正的实例化点。匿名命名空间没有可书写的名字,
            // 维持顶层落位。
            let ns = match name.as_deref() {
                Some(n) => n.to_string(),
                None => String::new(),
            };
            let mut local = 0usize;
            for inner in body {
                if !ns.is_empty() {
                    out.enter_ns_child(&ns, local);
                }
                collect_template_refs_from_decl(inner, done, out);
                if !ns.is_empty() {
                    out.leave_ns_child();
                }
                if !is_template_like_decl(inner) {
                    local += 1;
                }
            }
        },
        // D168: 与 Namespace 同路 (extern "C++" 块内的模板引用也要被收集驱动)。
        // 但 `extern "C"` 块会把落进来的声明推成 C 链接, 实例类绝不能落进去
        // —— 链在此截断 (见 `suspend_ns_chain`)。
        CppDecl::RawExternC(_, inner) | CppDecl::ExportBlock(inner) => {
            let saved = out.suspend_ns_chain();
            for d in inner {
                collect_template_refs_from_decl(d, done, out);
            }
            out.resume_ns_chain(saved);
        },
        _ => {},
    }
}

/// 从类型中收集模板引用
///
/// M51: **后序** (先进内层实参, 再推自己): 保证 `Wrap<Wrap<int>>` 的实例化
/// 顺序上内层先于外层 —— `__dcc_template_Wrap_Wrap_int` 有一个类类型字段,
/// sema 必须先看到字段类型的定义.
///
/// M51: `done` = 已入过工作表的实例化 key 集. 命中时**整棵子树跳过**:
/// 一个实例被登记过, 说明它的内层实参在同一轮后序遍历里也已全部登记
/// (后序保证子先于父), 再走一遍只会重复克隆 O(d) 的实参树并重算 key.
/// 没有这个短路, `Wrap<...>` 899 层嵌套会让每个实例的字段类型 (仍是一棵
/// O(d) 的原始 `Template` 树) 被反复全量展开, 复杂度从 O(n²) 退化到 O(n³).
fn collect_template_refs_from_type(
    ty: &MangleType,
    done: &HashSet<String>,
    out: &mut RefSink,
    need: Need,
) {
    match ty {
        MangleType::Template { name, args } => {
            // D195: 不要求完整类型的位置 (别名目标 / 指针所指 / 声明的返回类型…)
            // 不触发隐式实例化, 整棵子树跳过 —— 内层实参只在外层真被实例化时才要。
            // 必须先于 `done` 判: 否则「已实例化过 + 不要求完整」这一组会因 D246
            // 补推一条引用, 把根本不要求完整的指针目标也变成落位约束。
            if need == Need::Deferred {
                return;
            }
            if done.contains(&TemplateRegistry::key_for(name, args)) {
                // D246: M51 的短路该省的是「再展开一遍 O(d) 实参子树」, 不是这条
                // 引用本身 —— 直接 `return` 会把「这个已发出的实例必须早于本使用点」
                // 的次序约束一起丢掉: 派生实例自己不再入队, 也不挂依赖边/落位上界,
                // 于是 sema 走到使用点时那枚类还只是前向占位。实测
                // `invalid use of incomplete type '__dcc_template_vec_p_char_va_heap_vl_embed'`
                // (触发声明是实例化出来的函数 `__dcc_tplfn_vec_safe_space_…`,
                // generator 23/34 TU 榜首)。
                // 这里**只补推这一层** (不递归内层子树), 复杂度与 M51 的初衷一致。
                out.push_ref(name, args);
                return;
            }
            for a in args {
                collect_template_refs_from_type(a, done, out, need);
            }
            out.push_ref(name, args);
        },
        MangleType::Pointer { to: t, .. } | MangleType::Reference { to: t, .. } => {
            // 指针/引用永远不需要所指类型完整 ([basic.types]/4)。
            collect_template_refs_from_type(t, done, out, Need::Deferred)
        },
        // 数组元素要求完整类型, 但数组类型自己只是别名目标时沿用外层判定。
        MangleType::Array(t, _) => collect_template_refs_from_type(t, done, out, need),
        // [dcl.array]/5: `Deferred` 边界是一个**显式**边界表达式 (例如
        // `int globals[traits<int>::s + 2]`), 它的值要靠类模板特化的成员常量 ——
        // 不触发实例化, sema 那边就永远查不到值 (旧代码在这里连维度都直接丢掉,
        // 于是这个对象被静默编成 4 字节)。依赖边界 `Dep` 仍不触发 (它要的是实参)。
        MangleType::ArrayDyn(t, sz) => {
            collect_template_refs_from_type(t, done, out, need);
            if let Some(b) = sz.deferred() {
                collect_template_refs_from_expr(&b.expr, done, out);
            }
        },
        MangleType::Function { ret, params } => {
            // D199: 函数**类型** (不是函数声明) 的签名永不要求完整类型 ——
            // `void f(void cb(bad<1>));`、`typedef bad<1> (*fp)(bad<1>);`、
            // 甚至定义里的 `void f(bad<1> (*cb)(bad<1>)) {}` 三条 g++ 全部接受
            // 且不实例化。旧代码把外层 `need` 透传给形参, 在「定义 = Complete」
            // 的新口径下会把签名类型误升级成要求完整 (过度纠正), 这里显式封口。
            collect_template_refs_from_type(ret, done, out, Need::Deferred);
            for p in params {
                collect_template_refs_from_type(p, done, out, Need::Deferred);
            }
        },
        MangleType::TplMember { name, args, tail } => {
            // 限定成员类型 (`__conditional<C>::type`) 的**解析本身**就要有实例类,
            // 与完整性要求无关, 故这一支不受 `need` 抑制。
            if done.contains(&TemplateRegistry::key_for(name, args)) {
                return;
            }
            for a in args {
                collect_template_refs_from_type(a, done, out, need);
            }
            // D169/D212: 链上**每个**链接自己的实参表都可能引用需要实例化的类模板
            // (`__conditional<C>::template type<vector<int>, X>` /
            // `traits<C>::init_cast<vector<int>>::type`), 不递进就漏开实例化。
            for l in tail {
                for a in &l.args {
                    collect_template_refs_from_type(a, done, out, Need::Complete);
                }
            }
            out.push_ref(name, args);
        },
        // [temp.dep.constexpr]: 依赖非类型子式的操作数可能引用类模板
        // (`enable_if<!is_pointer<T>::value, int>`), 不递进就会漏开实例化。
        MangleType::NtExpr(_, operands) => {
            for a in operands {
                collect_template_refs_from_type(a, done, out, Need::Complete);
            }
        },
        // D195: **别名穿透** —— `T v;` 里 `T` 若是 `typedef G<A> T;`, 要求完整的是
        // `G<A>` 本身。D195 不再在别名声明处实例化, 于是完整性使用点必须顺着别名
        // 表再走一层, 否则被推迟的实例化永远等不到触发它的点 (`gcc/wide-int.h`
        // 的 `wide_int` 全是这个形状)。深度上限只防自指别名。
        MangleType::Class(n) => {
            let target = out.aliases.get(n.as_str()).cloned();
            if let Some(target) = target {
                if out.alias_depth < 8 {
                    out.alias_depth += 1;
                    collect_template_refs_from_type(&target, done, out, need);
                    out.alias_depth -= 1;
                }
            }
        },
        _ => {},
    }
}

/// 从函数体中收集模板类型引用
fn collect_template_refs_from_body(
    body: &CppBody,
    done: &HashSet<String>,
    out: &mut RefSink,
) {
    // D307: 体的入口就是「这条请求来自体」这件事在收集端的唯一置位点 ——
    // `push_ref` 原样带上 `out.point`, 所以每条体里产出的引用自带这个标记,
    // 不需要在外面再猜一次 (见 [`InstPoint::from_body`])。
    let prev_body = std::mem::replace(&mut out.point.from_body, true);
    for stmt in &body.stmts {
        collect_template_refs_from_stmt(stmt, done, out);
    }
    out.point.from_body = prev_body;
}

/// 从语句中收集模板类型引用
fn collect_template_refs_from_stmt(
    s: &CppStmt,
    done: &HashSet<String>,
    out: &mut RefSink,
) {
    match s {
        // D199: 局部变量声明要把**名字**记进词法表 —— 它是体内成员访问使用点
        // (`FIXED_WIDE_INT (N) result; result.set_len (result.write_val (...))`) 唯一
        // 的类型来源。没有这一步, 只有形参能被解析, 体里现场定义的特化对象就仍然
        // 只能靠它自己的类型位置 (那本来已按 `Complete` 收集), 而其后续 `.` 访问
        // 走不到任何使用点。
        CppStmt::LocalVar { ty, name, init, .. } | CppStmt::StaticLocal { ty, name, init, .. } => {
            out.declare_var(name, ty);
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            if let Some(e) = init {
                collect_template_refs_from_expr(e, done, out);
            }
        },
        // D260 [dcl.typedef]/1: 块作用域别名声明的目标类型是一个**使用点** ——
        // `typedef std::pair<mem_location *, mem_usage *> mem_pair_t;` 若不在这里
        // 登记, 该特化永远不会进实例化工作表, 后面的 `const mem_pair_t f` 只能撞上
        // incomplete/unknown。别名不引入对象, 所以不进词法变量表。
        CppStmt::Typedef { names } => {
            for (_, ty) in names {
                collect_template_refs_from_type(ty, done, out, Need::Complete);
            }
        },
        CppStmt::LocalVarList { .. } => {
            // 共享的 decl-specifier 只出现一次, 但每个 declarator 的**类型与名字**
            // 各不相同。统一走 `as_local_var_stmts` 归约 (与下游同一真源), 于是不必
            // 在这里重写一遍「哪个 declarator 是指针 / 数组」的规则, 也不会漏登记名字。
            for one in s.as_local_var_stmts().unwrap_or_default() {
                collect_template_refs_from_stmt(&one, done, out);
            }
        },
        CppStmt::Expr(e) | CppStmt::Return(Some(e)) => {
            collect_template_refs_from_expr(e, done, out);
        },
        CppStmt::If { cond, then, els } => {
            collect_template_refs_from_expr(cond, done, out);
            collect_template_refs_from_body(then, done, out);
            if let Some(e) = els {
                collect_template_refs_from_body(e, done, out);
            }
        },
        CppStmt::While { cond, body } => {
            collect_template_refs_from_expr(cond, done, out);
            collect_template_refs_from_body(body, done, out);
        },
        CppStmt::For {
            init,
            cond,
            step,
            body,
        } => {
            // D199: `for` 的 init 声明有自己的作用域 ([stmt.select]/1), 出循环即失效。
            out.push_var_scope(Vec::new());
            if let Some(i) = init {
                collect_template_refs_from_stmt(i, done, out);
            }
            if let Some(c) = cond {
                collect_template_refs_from_expr(c, done, out);
            }
            if let Some(s) = step {
                collect_template_refs_from_stmt(s, done, out);
            }
            collect_template_refs_from_body(body, done, out);
            out.pop_var_scope();
        },
        // D199: 复合语句是一层词法作用域, 块内声明的名字出了块就不可见 ——
        // 不弹层会让后一个块里同名不同类型的变量查到一个错ing的类型, 那正是
        // 「静默错值」的形状, 所以按块进出。
        CppStmt::Block(b) => {
            out.push_var_scope(Vec::new());
            collect_template_refs_from_body(b, done, out);
            out.pop_var_scope();
        },
        // D264 [local.classes]: 体里的**类/枚举定义**引入的是一个块作用域类型名,
        // 它自己**不是**使用点 —— 定义留在体内时, 它的成员类型仍是这个体的形参的
        // 函数 (`sizeof (T)`), 按 TU 的口径去收集引用会要求一个尚未实例化的布局。
        // 因此记名字、不递归 (`struct U { V v; };` 里 `V` 的实例化要等这个体被
        // 实例化时由实例自己的引用收集负责)。
        CppStmt::Decl(CppDecl::Class(c)) => out.declare_local_type(&c.name),
        CppStmt::Decl(CppDecl::Enum { name, .. }) => out.declare_local_type(name),
        CppStmt::Decl(d) => collect_template_refs_from_decl(d, done, out),
        _ => {},
    }
}

/// 从表达式中收集模板类型引用
fn collect_template_refs_from_expr(
    e: &CppExpr,
    done: &HashSet<String>,
    out: &mut RefSink,
) {
    match e {
        CppExpr::Cast(ty, inner) | CppExpr::StaticCast { ty, expr: inner } => {
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            collect_template_refs_from_expr(inner, done, out);
        },
        CppExpr::Call(f, args) => {
            collect_template_refs_from_expr(f, done, out);
            for a in args {
                collect_template_refs_from_expr(a, done, out);
            }
        },
        // D249: **子表达式承载位**必须全部下钻。收集端的契约是「凡要求完整性的使用点
        // 都要长成一条引用」(D195/D199/D239/D244/D246/D247 同一条规则), 而 `match` 缺一条
        // 臂就落进 `_ => {}` —— 那条使用点**静默不存在**, 既不开实例化也不产生落位边。
        // 实测 GCC `gcc/vec.h:676` 的 `return v ? v->space (nelems) : nelems == 0;`:
        // 整个函数体就是一条三元, `v->space` 因此从没被走到
        // (`DCC_TPL_MEMACCESS` 打遍全 TU 都没有 `ident=v` 这一行), 于是
        // `vec<char*, va_heap, vl_embed>` 与用它的那个函数实例之间没有依赖边, 同锚点桶里
        // 消费者排在生产者之前 ⇒ `invalid use of incomplete type` (generator 23/34 TU 榜首)。
        CppExpr::Ternary { cond, then, els } => {
            for x in [cond, then, els] {
                collect_template_refs_from_expr(x, done, out);
            }
        },
        // 转换: `static_cast`/C 转按值目标类型要能量尺寸 (与既有 `Cast`/`StaticCast` 臂
        // 同一口径); `dynamic_cast` 两侧类都必须完整 ([expr.dynamic.cast]);
        // `const_cast`/`reinterpret_cast` 只改指针/引用的 cv, 不要求目标完整
        // ([expr.const.cast]) ⇒ 目标按 `Deferred`, 但操作数照样下钻。
        CppExpr::DynamicCast { ty, expr } => {
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            collect_template_refs_from_expr(expr, done, out);
        },
        CppExpr::ConstCast { ty, expr } | CppExpr::ReinterpretCast { ty, expr } => {
            collect_template_refs_from_type(ty, done, out, Need::Deferred);
            collect_template_refs_from_expr(expr, done, out);
        },
        CppExpr::InitList(elems) => {
            for x in elems {
                collect_template_refs_from_expr(x, done, out);
            }
        },
        CppExpr::MultiIndex(base, idxs) => {
            collect_template_refs_from_expr(base, done, out);
            for x in idxs {
                collect_template_refs_from_expr(x, done, out);
            }
        },
        // 成员指针访问 `o.*m` / `o->*m`: 左操作数是对象/指针, 与 `.`/`->` 同理下钻。
        CppExpr::MemberStar(x, _) | CppExpr::PtrMemberStar(x, _) => {
            collect_template_refs_from_expr(x, done, out);
        },
        CppExpr::Noexcept(x) | CppExpr::Typeid(x) => {
            collect_template_refs_from_expr(x, done, out);
        },
        CppExpr::OpCall { args, .. } => {
            for x in args {
                collect_template_refs_from_expr(x, done, out);
            }
        },
        // `new (p) T(...)`: 构造 `T` 的对象存储已在手, 但 `T` 必须完整才能构造
        // ([expr.new]/9); `delete p` / `delete[] p` 同理要求所指类完整
        // ([expr.delete]/7), 所指类型只能从被删**名字**的声明拿 (与 `->` 那条臂同法)。
        CppExpr::PlacementNew { ptr, ty, args } => {
            collect_template_refs_from_expr(ptr, done, out);
            collect_template_refs_from_type(&MangleType::Class(ty.clone()), done, out, Need::Complete);
            for x in args {
                collect_template_refs_from_expr(x, done, out);
            }
        },
        CppExpr::Delete(x) | CppExpr::DeleteArr(x) => {
            if let CppExpr::Ident(n) = &**x {
                if let Some(MangleType::Pointer { to, .. }) = out.lookup_var(n) {
                    collect_template_refs_from_type(&to, done, out, Need::Complete);
                }
            }
            collect_template_refs_from_expr(x, done, out);
        },
        // D257 [expr.pseudo]: `dst->~T ()` 要按 `T` 的析构排版 ⇒ 所命名的类要求完整
        // (与 `delete` 同一判据); 标量 `T` 走这条臂只是多一个无副作用的引用候选。
        CppExpr::PseudoDtor { obj, ty, .. } => {
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            collect_template_refs_from_expr(obj, done, out);
        },
        // 模板名用作值 (多是被调名 `f<Args>(...)`): 这是**函数模板**, 由改写端
        // (`r.decl` 的 `fn_call_site`) 负责实例化, 不能推进类引用工作表 —— 否则会撞上
        // `instantiate_class_ref` 的 M52「已知模板名却实例化不出类」硬错误 (实测把
        // genattr/genconditions 从原有墙挪成了 `template argument deduction/substitution
        // failed`)。这里只把实参类型按 `Deferred` 下钻: 作为函数模板实参本身不要求完整。
        CppExpr::TemplateIdent { args, .. } => {
            for a in args {
                collect_template_refs_from_type(a, done, out, Need::Deferred);
            }
        },
        CppExpr::New(_, args) => {
            for a in args {
                collect_template_refs_from_expr(a, done, out);
            }
        },
        CppExpr::NewArr { count, .. } => {
            collect_template_refs_from_expr(count, done, out);
        },
        CppExpr::BinOp(_, l, r) => {
            collect_template_refs_from_expr(l, done, out);
            collect_template_refs_from_expr(r, done, out);
        },
        CppExpr::UnaryOp(_, x) | CppExpr::Ref(x) | CppExpr::AddrOf(x) => {
            collect_template_refs_from_expr(x, done, out);
        },
        // D199: **成员访问 = 完整性使用点** ([temp.inst]/2 的用法表: 「access to a
        // member required for an incomplete class is ill-formed」)。
        //
        // 这是本机制的第二个触发通道, 也是 24/26 只 generator TU 与 `gcc/cp` 那一墙
        // 的真正来源: 被访问的对象是**引用/指针形参**, 于是它从未出现在任何「要求
        // 完整类型」的类型位置上 ——
        //   wide-int.h:1442  template <int N>
        //                    inline FIXED_WIDE_INT (N)
        //                    fixed_wide_int_storage <N>::from (const wide_int_ref &x, signop sgn)
        //                    { ... x.len ... x.val ... x.precision ... }
        //   `const wide_int_ref &` 是引用 ⇒ [basic.types]/4 ⇒ 收集端天然 `Deferred`
        //   (D195 的契约, 不能改), 而 `x.len` 要求 `wide_int_ref` 的目标
        //   `generic_wide_int<wide_int_ref_storage<false>>` **完整** ⇒ 必须在这里触发
        //   隐式实例化。指针成员访问 (`p->m`) 同一个理由, 解一层指针即可。
        //
        // 类型来自被访问对象**名字**的声明 ([basic.lookup.unqual] 的词法查找, 见
        // [`RefSink::vars`]), 因为表达式树上没有类型信息; 名字查不到就什么都不做
        // —— 宁可少一个实例化候选 (那会回到今天这条诚实硬错), 也不许凭猜测把一个
        // 无关特化塞进工作表 (那是静默错值的形状)。
        CppExpr::Member(o, _) | CppExpr::PtrMember(o, _) => {
            if let CppExpr::Ident(n) = &**o {
                if std::env::var("DCC_TPL_MEMACCESS").is_ok() {
                    // #43: 「函数实例的体不贡献引用」断在哪一层 —— 体根本没走到这条臂,
                    // 还是走到而 `lookup_var` 没命中形参名? 两者的修法完全不同。
                    eprintln!(
                        "[tpl] maccess {} ident={} lookup={:?}",
                        if matches!(e, CppExpr::PtrMember(..)) {
                            "->"
                        } else {
                            "."
                        },
                        n,
                        out.lookup_var(n)
                    );
                }
                if let Some(declared) = out.lookup_var(n) {
                    // D254: 层的剥离要按 [expr.ref]/4 的**实际**形态来, 不是「一层引用/指针」:
                    // GCC 全树把向量句柄写成引用套指针 (`vec<T, va_heap, vl_embed> *&v`,
                    // `gcc/vec.h:304`), 于是 `v->space (n)` 的声明类型是
                    // `Reference{Pointer{Template<vec>}}`。旧判据只配 `Pointer` 一支,
                    // 引用套指针时既不剥引用也不剥指针, 收进去的是「引用」本身
                    // (`Reference` 按 D195 是 `Deferred` 使用点) ⇒ 所指类**从不**被要求完整,
                    // 既不开实例化也不长度落位边。
                    // 判据: `.` 先剥尽引用层 ([expr.ref]/4 的 lhs 是 glvalue), 剩下的对象类型
                    // 按 Complete; `->` 剥尽引用层后再剥**一层指针** (解引用), 所指类按 Complete。
                    let peel_refs = |mut t: MangleType| -> MangleType {
                        loop {
                            match t {
                                MangleType::Reference { to, .. } => t = *to,
                                other => break other,
                            }
                        }
                    };
                    let base = peel_refs(declared.clone());
                    let target = match e {
                        CppExpr::PtrMember(..) => match base {
                            MangleType::Pointer { to, .. } => Some(*to),
                            _ => Some(declared),
                        },
                        _ => Some(base),
                    };
                    if let Some(t) = target {
                        collect_template_refs_from_type(&t, done, out, Need::Complete);
                    }
                }
            }
            collect_template_refs_from_expr(o, done, out);
        },
        CppExpr::TypedInitList { ty, elems } => {
            collect_template_refs_from_type(ty, done, out, Need::Complete);
            for e in elems {
                collect_template_refs_from_expr(e, done, out);
            }
        },
        // D195: `sizeof(T)` / `typeid(T)` **要求完整类型** ([temp.inst]/2 的用法表),
        // 类型操作数必须参与实例化收集。此前只有别的使用点 (定义对象 / 基类子句)
        // 会触发实例化, 于是「仅在 sizeof 里出现的特化」永远不完整 —— 实测
        // `sizeof(G<int>)` 单独一条就报 `invalid use of incomplete type
        // '__dcc_template_G_int'`。
        CppExpr::Sizeof(arg) => match arg {
            crate::cpp::parser::SizeofArg::Type(t) => {
                collect_template_refs_from_type(t, done, out, Need::Complete)
            }
            crate::cpp::parser::SizeofArg::Expr(x) => collect_template_refs_from_expr(x, done, out),
            crate::cpp::parser::SizeofArg::Pack(_) => {},
        },
        CppExpr::TypeidType(t) => collect_template_refs_from_type(t, done, out, Need::Complete),
        // D249: 这条臂原先带 `!done.contains(key)` 守卫, 与 D246 在类型收集端废掉的
        // 那条短路同形 —— 短路该省的只是「再实例化一遍」, 不是这条**引用本身**:
        // 引用还要负责长成落位上界与依赖边 (`instantiate_class_ref` 的去重支)。
        CppExpr::TplStaticAccess { name, args, .. } => {
            out.push_ref(name, args);
        },
        _ => {},
    }
}

/// 将声明中的模板类型替换为实例化后的类名
/// 例如: `Foo<int>` -> `__dcc_template_Foo_int`
fn replace_template_types_in_decls(decls: &[CppDecl], reg: &TemplateRegistry) -> Vec<CppDecl> {
    decls
        .iter()
        .map(|d| replace_template_types_in_decl(d, reg))
        .collect()
}

/// 替换单个声明中的模板类型
fn replace_template_types_in_decl(d: &CppDecl, reg: &TemplateRegistry) -> CppDecl {
    match d {
        CppDecl::GlobalVar {
            ty,
            name,
            init,
            is_static,
            is_volatile,
            is_const,
        } => CppDecl::GlobalVar {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_static: *is_static,
            is_volatile: *is_volatile,
            is_const: *is_const,
        },
        CppDecl::FreeFn {
            ret,
            name,
            params,
            body,
            is_noexcept,
            trailing_ret_type,
            is_static,
            is_inline,
        } => CppDecl::FreeFn {
            ret: replace_template_type(ret, reg),
            name: name.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            body: replace_template_types_in_body(body, reg),
            is_noexcept: *is_noexcept,
            trailing_ret_type: trailing_ret_type
                .as_ref()
                .map(|t| replace_template_type(t, reg)),
            // D-LINKAGE: 链接性属于**声明本身**, 类型替换不得丢弃它
            // (丢了就把 `static inline` 变回强符号, 本函数改写的是同一条声明)。
            is_static: *is_static,
            // D175: 同理 `inline` 位必须原样带过。本函数对**整个 TU 的每一条声明**
            // 都跑 (见 [`lower_decls_native`] 里的
            // `replace_template_types_in_decls(&all_decls, ..)`), 它只是把类型树里的
            // 模板引用换成实例名 —— **不是**实例化本身。在这里写死 `is_inline: true`
            // 等于把 TU 里所有自由函数都判成模糊链接 (普通外部链接函数被发成 `W`,
            // 与「全都改成 weak 不是本问题的解」同一条禁令)。真正的实例化产物由
            // `template::substitute_decl` / [`rename_tpl_fn_inst`] 打上隐式 inline,
            // 那里跑的就只有实例化出来的声明。
            is_inline: *is_inline,
        },
        CppDecl::Class(c) => {
            let new_bases = c
                .bases
                .iter()
                .map(|base| {
                    if let Some(args) = &base.template_args {
                        // D268: 基类子句的实例名与引用点必须**同一条算路**。旧版兜底
                        // 直接 `instantiated_class_name(基类子句书写的名字, 实参)`,
                        // 不经注册表的声明身份 —— 于是 `: int_traits<char>` (裸名) 与
                        // 使用点 `wi::int_traits<char>` (限定名) 算出两枚不同的类名,
                        // 其中一枚从来没有对应的发射类, sema 在基类子句上撞
                        // `base class '…' not found`。缓存命中那一路本来就经
                        // `instance_class_name` (已归一), 兜底这一路补齐同一判据,
                        // 「同源」由结构保证而不是靠两次查表恰好对上。
                        let new_name = reg
                            .instance_class_name(&base.name, args)
                            .unwrap_or_else(|| reg.declared_instance_name(&base.name, args));
                        crate::cpp::parser::BaseSpec {
                            name: new_name,
                            template_args: None,
                            ..base.clone()
                        }
                    } else {
                        base.clone()
                    }
                })
                .collect();
            CppDecl::Class(ClassDecl {
                name: c.name.clone(),
                align: Vec::new(),
                is_struct: c.is_struct,
                is_union: c.is_union,
                bases: new_bases,
                members: c
                    .members
                    .iter()
                    .map(|m| replace_template_types_in_decl(m, reg))
                    .collect(),
                member_access: c.member_access.clone(),
            })
        },
        CppDecl::MemberVar {
            ty,
            name,
            is_mutable,
            is_volatile,
            is_const,
            is_static,
            init,
            bit_width,
            align,
        } => CppDecl::MemberVar {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            is_mutable: *is_mutable,
            is_volatile: *is_volatile,
            is_const: *is_const,
            is_static: *is_static,
            init: init.clone(),
            // 位宽必须**原样透传**: 这一遍只换类型, 把位域换成普通成员就等于
            // 悄悄改掉了布局 (见 `BitWidth`)。
            bit_width: bit_width.clone(),
            // D256: `alignas (T)` 里的 `T` 也是类型, 跟着这一遍一起代入; 原样透传
            // 会把依赖形参带进实例类体, 语义层换算不出类型就只能报一条假错。
            align: align
                .iter()
                .map(|a| match a {
                    crate::cpp::parser::AlignSpec::Type(t) => {
                        crate::cpp::parser::AlignSpec::Type(replace_template_type(
                            &t.clone(),
                            reg,
                        ))
                    },
                    other => other.clone(),
                })
                .collect(),
        },
        CppDecl::MemberFn {
            class,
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
            is_inline,
        } => CppDecl::MemberFn {
            class: class.clone(),
            ret: replace_template_type(ret, reg),
            name: name.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            body: replace_template_types_in_body(body, reg),
            is_virtual: *is_virtual,
            is_override: *is_override,
            is_const: *is_const,
            is_final: *is_final,
            is_noexcept: *is_noexcept,
            is_volatile: *is_volatile,
            is_friend: *is_friend,
            is_static: *is_static,
            // D175: 类型替换不改链接性 (见上面 FreeFn 臂的同一依据)。
            is_inline: *is_inline,
        },
        CppDecl::Ctor {
            class,
            params,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline,
        } => CppDecl::Ctor {
            class: class.clone(),
            params: params
                .iter()
                .map(|(n, t)| (n.clone(), replace_template_type(t, reg)))
                .collect(),
            inits: inits
                .iter()
                .map(|i| crate::cpp::parser::CppCtorInit {
                    name: i.name.clone(),
                    args: i
                        .args
                        .iter()
                        .map(|e| replace_template_types_in_expr(e, reg))
                        .collect(),
                    braces: i.braces,
                })
                .collect(),
            body: replace_template_types_in_body(body, reg),
            is_virtual: *is_virtual,
            is_explicit: *is_explicit,
            is_noexcept: *is_noexcept,
            // D175: 类型替换不改链接性 (见上面 FreeFn 臂的同一依据)。
            is_inline: *is_inline,
        },
        CppDecl::Dtor {
            class,
            body,
            is_virtual,
            is_noexcept,
            is_inline,
            is_defaulted,
        } => CppDecl::Dtor {
            class: class.clone(),
            body: replace_template_types_in_body(body, reg),
            is_virtual: *is_virtual,
            is_noexcept: *is_noexcept,
            // D175: 类型替换不改链接性 (见上面 FreeFn 臂的同一依据)。
            is_inline: *is_inline,
            // D302: `= default` 是函数**声明**的性质, 类型替换不改它。
            is_defaulted: *is_defaulted,
        },
        CppDecl::Typedef { target, name } => CppDecl::Typedef {
            target: replace_template_type(target, reg),
            name: name.clone(),
        },
        CppDecl::Namespace { name, body } => CppDecl::Namespace {
            name: name.clone(),
            body: replace_template_types_in_decls(body, reg),
        },
        // D160: inline namespace 体同样需要模板类型替换 (与 Namespace 同路)。
        CppDecl::InlineNamespace { name, body } => CppDecl::InlineNamespace {
            name: name.clone(),
            body: replace_template_types_in_decls(body, reg),
        },
        // D168: extern "C"/"C++" 块体同样需要替换 (字段 0 原文交 lower 再发射,
        // 不变; 只对字段 1 已解析块体递归, 与 D167 filter 同形)。
        CppDecl::RawExternC(text, inner) => {
            CppDecl::RawExternC(text.clone(), replace_template_types_in_decls(inner, reg))
        },
        // 模板声明本身保留（会被过滤掉），但内部不替换
        other => other.clone(),
    }
}

/// 把类型里的**依赖限定名前缀**绑定到模板实参。
///
/// `typedef typename Iter::value_type value_type;` 在模板体里被 parser 存成整体
/// 限定名 `MangleType::Class("Iter::value_type")`。形参会作为前缀残留在实例类体里,
/// 导致 `traits<MyIt>::value_type` / `std::iterator_traits<It>::reference` 这类
/// 「模板成员 typedef」在 sema 里解析不出来 (报 unknown class type)。
///
/// 规则是通用的：仅当限定名的**首段**等于某个模板形参名，且对应实参是类类型时，
/// 把首段换成实参类名 (`Iter::value_type` → `MyIt::value_type`)；其它限定名
/// (`std::X` 等) 原样保留。不按任何具体类型名/夹具名特判。两条规则的真源是
/// `template::substitute_type`（D114 后它已覆盖「整名」与「限定名首段」两形，
/// 并在实参是类模板时给出 `TplMember` 规范形态），本函数只多留一条它没有的
/// `TplMember` 空实参规则。
fn bind_dependent_qualifier(ty: &MangleType, params: &[String], args: &[MangleType]) -> MangleType {
    match ty {
        // D114 去重: 「形参整名代入」与「限定名首段代入」这两条规则的**单一真源**是
        // `template::substitute_type`。此处曾各持一份 `rebind_prefix` 副本, 两份在
        // 「实参类名带 elaborated 前缀」时口径不同 (副本留 `struct Foo::Inner`,
        // 真源去前缀后再拼), 漂移会导致同一个依赖限定名在两条路径下得到不同实例名。
        // 本函数只保留真源**没有**的那条独有规则: 下面的 `TplMember` 空实参形态。
        MangleType::Class(_) => crate::cpp::template::substitute_type(ty, params, args),
        MangleType::TplMember { name, args: ta, tail } => {
            // `Param::member` 的 TplMember 形态 (args 为空): 展开成实参类的嵌套名。
            // D169: 仅当**所有**链接都不带实参表时才能塌成 `Class(实参类名::成员…)` ——
            // 带实参表时目标是**成员别名模板 / 成员类模板**, 必须保留结构交给真源
            // `resolve_type_chain` 展开。
            // D212: 塌的时候把**整条链**按 `::` 拼回去 (旧模型只有末段, 中间段会丢)。
            if ta.is_empty() && tail.iter().all(|l| l.args.is_empty()) {
                if let Some(idx) = params.iter().position(|p| p == name) {
                    if let Some(MangleType::Class(an)) = args.get(idx) {
                        // CodeReview m1: 与已委派出去的 `substitute_type` 同一口径 ——
                        // 先剔 elaborated 前缀再拼, 否则同一个依赖限定名走两条路会得到
                        // `Foo::m` / `struct Foo::m` 两种实例名 (正是本函数去重要消除的漂移)。
                        let an_bare = crate::cpp::sema::elaborated_tag_name(an).unwrap_or(an);
                        let joined = tail
                            .iter()
                            .map(|l| l.name.as_str())
                            .collect::<Vec<_>>()
                            .join("::");
                        return MangleType::Class(format!("{an_bare}::{joined}"));
                    }
                }
            }
            MangleType::tpl_chain(
                name.clone(),
                ta.iter()
                    .map(|a| bind_dependent_qualifier(a, params, args))
                    .collect(),
                tail.iter()
                    .map(|l| TplSegment::with_args(
                        l.name.clone(),
                        l.args
                            .iter()
                            .map(|a| bind_dependent_qualifier(a, params, args))
                            .collect(),
                    ))
                    .collect(),
            )
        },
        // D87: 依赖限定符折叠也不得丢所指 cv (与 `replace_template_type` 同一口径)。
        MangleType::Pointer { to_cv, to: t } => {
            MangleType::ptr_cv(*to_cv, Box::new(bind_dependent_qualifier(t, params, args)))
        },
        MangleType::Reference { to_cv, to: t } => {
            MangleType::lref_cv(*to_cv, Box::new(bind_dependent_qualifier(t, params, args)))
        },
        MangleType::Array(t, n) => {
            MangleType::Array(Box::new(bind_dependent_qualifier(t, params, args)), *n)
        },
        MangleType::ArrayDyn(t, sz) => {
            MangleType::ArrayDyn(Box::new(bind_dependent_qualifier(t, params, args)), sz.clone())
        },
        MangleType::Template { name, args: ta } => MangleType::Template {
            name: name.clone(),
            args: ta
                .iter()
                .map(|a| bind_dependent_qualifier(a, params, args))
                .collect(),
        },
        // D105: 函数类型的 ret 与 params 都递归回绑依赖限定前缀（与
        // `replace_template_type` 同口径），否则未实例化类模板内 `typedef Ret Name(T);`
        // 形参里的 `T::x` 在此漏绑、残留未绑定的 `Class("T::x")`。
        MangleType::Function { ret, params: fp } => MangleType::Function {
            ret: Box::new(bind_dependent_qualifier(ret, params, args)),
            params: fp
                .iter()
                .map(|p| bind_dependent_qualifier(p, params, args))
                .collect(),
        },
        other => other.clone(),
    }
}

/// D308 [local.classes] + [temp.local]/1: 一枚**类实例**的成员体里那个「布局依赖模板
/// 形参」的块作用域类定义, 在这里按本实例的实参重造成包围类自己的嵌套实体。
///
/// 前半 D264 已经摆好: parser 看见 `struct alignas (T) U { char data[sizeof (T)]; };`
/// 的布局依赖形参, 就**没有**把它拉平到 TU 作用域 (见 `src/cpp/parser.rs` 的 D264 分叉
/// —— 拉平之后 `T` 根本不在它的作用域里), 而是留在本体里当 `CppStmt::Decl`。代入实参
/// 之后走到这里的都是实例, 它的布局已经**有值** (`sizeof (int)`), 缺的只是「谁把它
/// 变成一个登记过的实体」。此前无人做, 于是 sema 在语句构建处报硬错
/// (`a block-scope definition (class 'U') reached statement building`, 实测 13 只
/// generator TU 的榜首, 真源 `gcc/vec.h:1387`)。
///
/// 为什么**必须**改名 (红线所在): 同一个 `U` 在 `vec<int, …>` 与 `vec<char *, …>` 里是
/// 两个不同的类型, 布局不同。按源短名登记成一个 TU 实体, 两枚实例就共用它, 而模板实参
/// 身份 (`TemplateRegistry::key_for` → `type_key`) 也随之塌成同一枚特化 = 静默错布局。
/// 名字因此走唯一真源 [`nested_instance_name`]: 与 D115 给实例嵌套类起名同一编码器,
/// 前缀就是所属实例名 ⇒ 天然按实例区分、天然唯一。
///
/// 为什么落点是**包围类的嵌套成员** (而不是「等体被构建时再说」): 重造出的实体必须在
/// 「需要它完整性的那个人」之前就已经构建。`vec<U′, A, vl_embed>` 的
/// `alignas (T) … m_vecpfx` (`gcc/vec.h:655`) 在**它的类构建**那一遍就要问
/// `alignof (U′)`, 而类构建在第 2 遍、成员体在第 3 遍 (D303 的 drain) —— 让 U′ 随体一起
/// 构建就永远晚一步。挂进包围类则随包围类一起在第 2 遍构建; 第 3 遍里那次
/// `vec<U′, …>` 请求由 D307 落在包围类**之后**, 两边同序, 不需要第三条规则。
///
/// 被取走的语句换成 [`CppDecl::Empty`] —— 与 D261 的「定义已前置, 该语句本身不产出
/// 代码」同一个出口, 不是把这条定义丢掉。
fn recreate_instance_block_scope_classes(c: &mut ClassDecl) {
    let mut nested: Vec<CppDecl> = Vec::new();
    for m in c.members.iter_mut() {
        let body = match m {
            // 与重写走查器 (`TplResolver::decl`) 同一组带体的臂 —— 少一臂就是又一处
            // 「收集侧有、重写侧没有」(D287 的教训)。
            CppDecl::MemberFn { body, .. }
            | CppDecl::OperatorFn { body, .. }
            | CppDecl::Ctor { body, .. }
            | CppDecl::Dtor { body, .. } => body,
            _ => continue,
        };
        let mut defs = Vec::new();
        take_block_class_defs(&mut body.stmts, &mut defs);
        for def in defs {
            let CppDecl::Class(inner) = &def else { continue };
            let short = inner.name.clone();
            let flat = nested_instance_name(&c.name, &short);
            // 定义本体: 改名 + 体内对短名的自引用一起换 (M51 注入名同一 posture)。
            nested.push(substitute_decl(&def, &[], &[], Some(&flat)));
            // 使用者: 这条体里剩余对短名的**类型**引用换成平名。
            let rewritten = substitute_body(body, &[short], &[MangleType::Class(flat)]);
            *body = rewritten;
        }
    }
    if !nested.is_empty() {
        // 前置: 定义必须先于本类里用到它的那些成员 (D43 同一条登记顺序要求)。
        c.members.splice(0..0, nested);
    }
}

/// 递归收出一条语句序列里的块作用域**类定义**, 并把该语句就地换成
/// [`CppStmt::Decl(CppDecl::Empty)`] 占位。走查范围与 [`TplResolver::stmt`] 的臂严格
/// 对齐 —— 漏一层就等于让那一层里的定义继续撞 sema 的硬错。
///
/// 块作用域 `enum` 不在这一站: 它有自己那条墙 (台账 #59), 本站不顺手猜一套定义。
fn take_block_class_defs(stmts: &mut [CppStmt], out: &mut Vec<CppDecl>) {
    for s in stmts.iter_mut() {
        match s {
            CppStmt::Decl(CppDecl::Class(_)) => {
                if let CppStmt::Decl(d) = std::mem::replace(s, CppStmt::Decl(CppDecl::Empty)) {
                    out.push(d);
                }
            },
            CppStmt::Block(b) => take_block_class_defs(&mut b.stmts, out),
            CppStmt::If { then, els, .. } | CppStmt::IfConstexpr { then, els, .. } => {
                take_block_class_defs(&mut then.stmts, out);
                if let Some(e) = els {
                    take_block_class_defs(&mut e.stmts, out);
                }
            },
            CppStmt::While { body, .. } | CppStmt::DoWhile { body, .. } => {
                take_block_class_defs(&mut body.stmts, out);
            },
            CppStmt::For { init, body, .. } => {
                if let Some(i) = init {
                    take_block_class_defs(std::slice::from_mut(&mut **i), out);
                }
                take_block_class_defs(&mut body.stmts, out);
            },
            CppStmt::RangeFor { body, .. } => take_block_class_defs(&mut body.stmts, out),
            CppStmt::Switch { arms, .. } => {
                for (_, b) in arms.iter_mut() {
                    take_block_class_defs(&mut b.stmts, out);
                }
            },
            CppStmt::Try { body, catches } => {
                take_block_class_defs(&mut body.stmts, out);
                for c in catches.iter_mut() {
                    take_block_class_defs(&mut c.body.stmts, out);
                }
            },
            CppStmt::ThisMember(_, inner)
            | CppStmt::ExternDecl(inner)
            | CppStmt::Labeled { stmt: inner, .. } => {
                take_block_class_defs(std::slice::from_mut(&mut **inner), out);
            },
            _ => {},
        }
    }
}

/// 递归遍历声明的**签名级**类型字段，应用 [`bind_dependent_qualifier`]。
/// 只在类模板实例化产出上做这一次修正，函数体内部由 template.rs 的形参替换负责。
fn bind_dependent_names(decl: &CppDecl, params: &[String], args: &[MangleType]) -> CppDecl {
    let b = |t: &MangleType| bind_dependent_qualifier(t, params, args);
    let bp = |ps: &[(String, MangleType)]| -> Vec<(String, MangleType)> {
        ps.iter().map(|(n, t)| (n.clone(), b(t))).collect()
    };
    match decl {
        CppDecl::Typedef { target, name } => CppDecl::Typedef {
            target: b(target),
            name: name.clone(),
        },
        CppDecl::MemberVar {
            ty,
            name,
            is_mutable,
            is_volatile,
            is_const,
            is_static,
            init,
            bit_width,
            align,
        } => CppDecl::MemberVar {
            ty: b(ty),
            name: name.clone(),
            is_mutable: *is_mutable,
            is_volatile: *is_volatile,
            is_const: *is_const,
            is_static: *is_static,
            init: init.clone(),
            // 同上: 类型替换一遍**不得**丢位宽, 否则布局层看到的位域变成整字节成员。
            bit_width: bit_width.clone(),
            // D256: `alignas (T)` 的依赖实参在这里换成具体类型 (`gcc/vec.h:655` 的
            // `alignas (T)` 代入 `char *`), 语义层才问得出对齐。
            align: align
                .iter()
                .map(|a| match a {
                    crate::cpp::parser::AlignSpec::Type(t) => {
                        crate::cpp::parser::AlignSpec::Type(b(t))
                    },
                    other => other.clone(),
                })
                .collect(),
        },
        CppDecl::GlobalVar {
            ty,
            name,
            init,
            is_static,
            is_volatile,
            is_const,
        } => CppDecl::GlobalVar {
            ty: b(ty),
            name: name.clone(),
            init: init.clone(),
            is_static: *is_static,
            is_volatile: *is_volatile,
            is_const: *is_const,
        },
        CppDecl::FreeFn {
            ret,
            name,
            params: ps,
            body,
            is_noexcept,
            trailing_ret_type,
            is_static,
            is_inline,
        } => CppDecl::FreeFn {
            ret: b(ret),
            name: name.clone(),
            params: bp(ps),
            body: body.clone(),
            is_noexcept: *is_noexcept,
            trailing_ret_type: trailing_ret_type.as_ref().map(&b),
            // D-LINKAGE: 纯类型改写, 链接性必须原样带过 (丢了就等于把声明降级
            // 成外部强符号)。
            is_static: *is_static,
            is_inline: *is_inline,
        },
        CppDecl::MemberFn {
            class,
            ret,
            name,
            params: ps,
            body,
            is_virtual,
            is_override,
            is_final,
            is_const,
            is_noexcept,
            is_volatile,
            is_friend,
            is_static,
            is_inline,
        } => CppDecl::MemberFn {
            class: class.clone(),
            ret: b(ret),
            name: name.clone(),
            params: bp(ps),
            body: body.clone(),
            is_virtual: *is_virtual,
            is_override: *is_override,
            is_final: *is_final,
            is_const: *is_const,
            is_noexcept: *is_noexcept,
            is_volatile: *is_volatile,
            is_friend: *is_friend,
            is_static: *is_static,
            is_inline: *is_inline,
        },
        CppDecl::Ctor {
            class,
            params: ps,
            inits,
            body,
            is_virtual,
            is_explicit,
            is_noexcept,
            is_inline,
        } => CppDecl::Ctor {
            class: class.clone(),
            params: bp(ps),
            inits: inits.clone(),
            body: body.clone(),
            is_virtual: *is_virtual,
            is_explicit: *is_explicit,
            is_noexcept: *is_noexcept,
            is_inline: *is_inline,
        },
        CppDecl::OperatorFn {
            class,
            op,
            params: ps,
            body,
            ret,
            is_unary,
            is_static,
            is_inline,
            is_const,
        } => CppDecl::OperatorFn {
            class: class.clone(),
            op: op.clone(),
            params: bp(ps),
            body: body.clone(),
            ret: b(ret),
            is_unary: *is_unary,
            is_static: *is_static,
            is_inline: *is_inline,
            is_const: *is_const,
        },
        CppDecl::Class(c) => CppDecl::Class(ClassDecl {
            name: c.name.clone(),
            align: Vec::new(),
            is_struct: c.is_struct,
            is_union: c.is_union,
            bases: c.bases.clone(),
            members: c
                .members
                .iter()
                .map(|m| bind_dependent_names(m, params, args))
                .collect(),
            member_access: c.member_access.clone(),
        }),
        CppDecl::AnonAggr {
            is_union,
            members,
            name,
        } => CppDecl::AnonAggr {
            is_union: *is_union,
            members: members
                .iter()
                .map(|m| bind_dependent_names(m, params, args))
                .collect(),
            name: name.clone(),
        },
        CppDecl::Namespace { name, body } => CppDecl::Namespace {
            name: name.clone(),
            body: body
                .iter()
                .map(|d| bind_dependent_names(d, params, args))
                .collect(),
        },
        // D168: extern "C"/"C++" 块体同样绑定依赖名 (与 Namespace 同路)。
        CppDecl::RawExternC(text, inner) => CppDecl::RawExternC(
            text.clone(),
            inner
                .iter()
                .map(|d| bind_dependent_names(d, params, args))
                .collect(),
        ),
        // D160: inline namespace 体同样绑定依赖名 (与 Namespace 同路)。
        CppDecl::InlineNamespace { name, body } => CppDecl::InlineNamespace {
            name: name.clone(),
            body: body
                .iter()
                .map(|d| bind_dependent_names(d, params, args))
                .collect(),
        },
        other => other.clone(),
    }
}

/// 替换类型中的模板引用
fn replace_template_type(ty: &MangleType, reg: &TemplateRegistry) -> MangleType {
    match ty {
        MangleType::Template { name, args } => {
            // D203 / [temp.arg.nontype]: 折叠依赖常量子式 + 补齐省略的默认实参, 一次
            // 到位 (`normalize_template_id`)。省略式 `rs<false>` 与完整式 `rs<false,true>`
            // 必须是**同一个**实例名: 名字就地重算而实参表没补齐, 同一个类就会有两个
            // 实体名 —— 一个有类体、一个只有壳 (实测 `member 'len' not found` 与
            // `base class '..._n0' not found` 两条同一缺陷的不同报错)。
            let folded = reg.normalize_template_id(name, args);
            let args = folded.as_slice();
            // 检查是否是已实例化的类模板
            //
            // M52: 类名必须取自**缓存里的实例声明** (`instance_class_name`),
            // 不能就地用调用点实参重算: 省略默认尾部形参的 `fm<int,int>` 会算出
            // 与登记名不一致的 `__dcc_template_fm_int_int`, 替换静默失效.
            if let Some(inst_name) = reg.instance_class_name(name, args) {
                // 替换为实例化后的类名
                return MangleType::Class(inst_name);
            }
            // 未实例化，递归替换参数后保留
            let new_args: Vec<MangleType> =
                args.iter().map(|a| replace_template_type(a, reg)).collect();
            MangleType::Template {
                name: name.clone(),
                args: new_args,
            }
        },
        // D87: 折叠必须保持类型身份不变 —— 所指 cv 是身份的一部分。旧写法用
        // `ptr`/`lref` 重建, 把 `const S *` 折成 `S *`: 本函数对**每个 TU 的每一条
        // 声明**都跑 (上面的 `replace_template_types_in_decls`), 所以即使无模板的
        // 自由函数重载也在这里丢了 cv, 与选错支/同名的两个症状同一个根。
        MangleType::Pointer { to_cv, to: t } => {
            MangleType::ptr_cv(*to_cv, Box::new(replace_template_type(t, reg)))
        },
        MangleType::Reference { to_cv, to: t } => {
            MangleType::lref_cv(*to_cv, Box::new(replace_template_type(t, reg)))
        },
        MangleType::TplMember { name, args, tail } => {
            // 先按**常量**试折: `is_pointer<int*>::value` 是值而不是类型,
            // 把它当成嵌套类名折成 `Class("实例::value")` 只能得到一个不存在的类。
            if let MangleType::NonType(v) = reg.fold_constant(ty) {
                return MangleType::NonType(v);
            }
            // 模板成员访问：先替换模板类名
            //
            // M55: 嵌套 **typedef 成员** (`enable_if<B,T>::type`) 必须展开成别名
            // 的目标类型: 早前无条件折成 `Class("<实例名>::type")`, 而那个“类”
            // 根本不存在, 下游只能报 `unknown class type: ..._enable_if_...::type`。
            //
            // 实参表先折叠 (`enable_if<is_pointer<T*>::value,int>::type` 的首实参
            // 是个常量子式), 折叠后的 key 才与实例化时登记的一致。
            // D203: 实参表先归一 (折叠依赖常量子式 + 补齐省略的默认实参), 归一后的
            // key 才与实例化时登记的一致: `enable_if<is_pointer<T*>::value,int>` 的首
            // 实参是个常量子式, 而 `wide_int_ref_storage<false>` 少写了一个带默认的实参。
            let folded = reg.normalize_template_id(name, args);
            let args = folded.as_slice();
            // D212: 整条链一次交给**唯一**真源 `resolve_type_chain` —— 它逐链接下钻
            // 已实例化的类体 (别名 → 目标, 嵌套类 / 成员类模板 → 那一层类体),
            // 因此 2 段 (`X<args>::type`) 与 N 段 (`X<args>::Y<as>::type`) 走的是同
            // 一条规则, 不存在「两段特判 + 其余落空」。链上每段的实参表由真源自己
            // `fold_args` 归一 ([temp.arg.nontype]), 与头段同一口径。
            if let Some(target) = reg.resolve_type_chain(name, args, tail) {
                // 目标自身仍可能是模板引用 (`typedef A<T> type;`) -> 递归展开
                return replace_template_type(&target, reg);
            }
            // 折不动的既有形态: **单段**且不带实参的 `X<Args>::name` 可能是实例类里的
            // 嵌套**类**, 而「实例名::成员」这一拼写 sema 的 `Class` 臂 (
            // `resolve_nested_type_name`) 认得。保持 D212 之前的行为不变; 多段链绝不
            // 走这一支 —— 拼文本名字会绕过真源, 得到一个从未存在的类。
            if tail.len() == 1 && tail[0].args.is_empty() {
                if let Some(inst) = reg.instance_class_name(name, args) {
                    return MangleType::Class(format!("{}::{}", inst, tail[0].name));
                }
            }
            let new_args: Vec<MangleType> =
                args.iter().map(|a| replace_template_type(a, reg)).collect();
            let new_tail: Vec<TplSegment> = tail
                .iter()
                .map(|l| {
                    TplSegment::with_args(
                        l.name.clone(),
                        l.args.iter().map(|a| replace_template_type(a, reg)).collect(),
                    )
                })
                .collect();
            MangleType::tpl_chain(name.clone(), new_args, new_tail)
        },
        // [temp.dep.constexpr]: 依赖非类型子式。操作数先递归展开 (内层可能本身就是
        // 一个能折的 `X<Args>::member`), 然后整棵试折 —— 叶子全成常量时子式就得到
        // `NonType`, 否则保留结构 (下一次实例化代入更多实参后再折)。
        MangleType::NtExpr(op, operands) => {
            let new_ops: Vec<MangleType> = operands
                .iter()
                .map(|a| replace_template_type(a, reg))
                .collect();
            reg.fold_constant(&MangleType::NtExpr(*op, new_ops))
        },
        // D105: 函数类型的 ret 与 params 都要递归替换（否则模板内 `typedef Ret Name(T);`
        // 实例化后 ret 随 spec.ty 被替换、params 里的依赖 T 却不替换，ret/params 身份不对称）。
        MangleType::Function { ret, params } => MangleType::Function {
            ret: Box::new(replace_template_type(ret, reg)),
            params: params
                .iter()
                .map(|p| replace_template_type(p, reg))
                .collect(),
        },
        other => other.clone(),
    }
}

/// 替换函数体中的模板类型
fn replace_template_types_in_body(body: &CppBody, reg: &TemplateRegistry) -> CppBody {
    CppBody {
        stmts: body
            .stmts
            .iter()
            .map(|s| replace_template_types_in_stmt(s, reg))
            .collect(),
        is_decl: body.is_decl,
    }
}

/// 替换语句中的模板类型
fn replace_template_types_in_stmt(s: &CppStmt, reg: &TemplateRegistry) -> CppStmt {
    match s {
        // D260: 第三条替换路 (`replace_template_*`) 与 `substitute_stmt` /
        // `bind_dependent_names` 同判 —— 别名目标里的形参名必须一并代入, 漏一条路
        // 就会留下一个谁也折不回去的 `T` (D256 的同一课)。
        CppStmt::Typedef { names } => CppStmt::Typedef {
            names: names
                .iter()
                .map(|(n, ty)| (n.clone(), replace_template_type(ty, reg)))
                .collect(),
        },
        CppStmt::LocalVar {
            ty,
            name,
            init,
            is_volatile,
            is_const,
        } => CppStmt::LocalVar {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_volatile: *is_volatile,
            is_const: *is_const,
        },
        CppStmt::StaticLocal {
            ty,
            name,
            init,
            is_volatile,
            is_const,
        } => CppStmt::StaticLocal {
            ty: replace_template_type(ty, reg),
            name: name.clone(),
            init: init
                .as_ref()
                .map(|e| replace_template_types_in_expr(e, reg)),
            is_volatile: *is_volatile,
            is_const: *is_const,
        },
        CppStmt::LocalVarList { spec, declarators } => {
            // 只替换共享的 decl-specifier 类型部分; 每个 declarator 的 `*`/`&`/`[N]`
            // 层级结构原样保留 (它们是声明符的一部分, 不携带模板名)。
            CppStmt::LocalVarList {
                spec: DeclSpec {
                    ty: replace_template_type(&spec.ty, reg),
                    is_static: spec.is_static,
                    is_volatile: spec.is_volatile,
                    is_const: spec.is_const,
                },
                declarators: declarators
                    .iter()
                    .map(|d| InitDeclarator {
                        layers: d.layers.clone(),
                        array_dims: d.array_dims.clone(),
                        fn_params: d.fn_params.clone(),
                        name: d.name.clone(),
                        init: d
                            .init
                            .as_ref()
                            .map(|e| replace_template_types_in_expr(e, reg)),
                        bit_width: d.bit_width.clone(),
                    })
                    .collect(),
            }
        },
        CppStmt::Expr(e) => CppStmt::Expr(replace_template_types_in_expr(e, reg)),
        CppStmt::Return(e) => {
            CppStmt::Return(e.as_ref().map(|x| replace_template_types_in_expr(x, reg)))
        },
        CppStmt::If { cond, then, els } => CppStmt::If {
            cond: replace_template_types_in_expr(cond, reg),
            then: Box::new(replace_template_types_in_body(then, reg)),
            els: els
                .as_ref()
                .map(|x| Box::new(replace_template_types_in_body(x, reg))),
        },
        CppStmt::While { cond, body } => CppStmt::While {
            cond: replace_template_types_in_expr(cond, reg),
            body: Box::new(replace_template_types_in_body(body, reg)),
        },
        CppStmt::For {
            init,
            cond,
            step,
            body,
        } => CppStmt::For {
            init: init
                .as_ref()
                .map(|x| Box::new(replace_template_types_in_stmt(x, reg))),
            cond: cond
                .as_ref()
                .map(|x| replace_template_types_in_expr(x, reg)),
            step: step
                .as_ref()
                .map(|x| Box::new(replace_template_types_in_stmt(x, reg))),
            body: Box::new(replace_template_types_in_body(body, reg)),
        },
        CppStmt::Block(b) => CppStmt::Block(replace_template_types_in_body(b, reg)),
        CppStmt::Decl(d) => CppStmt::Decl(replace_template_types_in_decl(d, reg)),
        other => other.clone(),
    }
}

/// D209/D212: 判据 —— 这个被调名是不是「某个类模板实例的**类型成员**」, 是则给出它
/// 展开后的类型 ([expr.type.conv] 的函数式转换 / 临时量构造一侧)。
///
/// 只认 `TplStaticAccess{name, args, member}` —— parser 对 `A<B>::m` 的规范形态
/// (表达式真源, 见 `CppParser::static_access_through_alias_target`)。展开一律走
/// `TemplateRegistry::resolve_type_chain` 这座**唯一**的真源 (与
/// `replace_template_type` 的 `MangleType::TplMember` 臂同一个调用、同一套实参
/// 归一顺序), 目标自身仍是模板引用时 (`typedef A<T> type;`) 再递归展开一次。
///
/// 因此「`S(args)` 直接写类名」与「`A<B>::m(args)` 写类型成员」两条写法不可能
/// 各得一套语义: 后者在这里就塌成前者的同形节点。
///
/// D212 (G3): **非模板**类作用域的同一形态 (`outer::l (v)`, `l` 是 `outer` 里的
/// typedef) 不在这里处理 —— 注册表只持有模板实例的类体, 普通类的成员表在 sema 的
/// 符号表里。那一形由 Sema 的 `Call` 臂与 `Ident` 臂共用同一个
/// 「callee 是个类型 → 函数式转换 / 临时量构造」出口 (见
/// `Sema::functional_cast_or_temporary`), 两条写法必然落在同一条语义上。
///
/// 返回 None 的两种情形都**必须**保持原诊断不变: `m` 是值成员 (静态常量 / 枚举量
/// / 静态函数) —— 那仍是普通成员访问; 或实例还没登记 (依赖名, 交回原路径)。
fn called_type_member_name(f: &CppExpr, reg: &TemplateRegistry) -> Option<MangleType> {
    let (name, args, member) = match f {
        CppExpr::TplStaticAccess { name, args, member } => (name.clone(), args.clone(), member),
        _ => return None,
    };
    // D203: 实参表先归一 (折叠依赖常量子式 + 补齐省略的默认实参), 归一后的 key
    // 才与实例化时登记的一致 —— 与 `replace_template_type` 同一顺序, 不可省略。
    let folded = reg.normalize_template_id(&name, &args);
    let target = reg.resolve_type_chain(&name, folded.as_slice(), &[TplSegment::new(member)])?;
    Some(replace_template_type(&target, reg))
}

/// 替换表达式中的模板类型
fn replace_template_types_in_expr(e: &CppExpr, reg: &TemplateRegistry) -> CppExpr {
    match e {
        // D302: 第三条替换路也要认类型谓词的**类型**操作数 (D260 的同一教训:
        // 漏一条路就留下一个谁也折不回去的 `T`)。
        CppExpr::TypeTrait { k, ty } => CppExpr::TypeTrait {
            k: *k,
            ty: replace_template_type(ty, reg),
        },
        CppExpr::Cast(ty, inner) => CppExpr::Cast(
            replace_template_type(ty, reg),
            Box::new(replace_template_types_in_expr(inner, reg)),
        ),
        CppExpr::StaticCast { ty, expr } => CppExpr::StaticCast {
            ty: replace_template_type(ty, reg),
            expr: Box::new(replace_template_types_in_expr(expr, reg)),
        },
        CppExpr::ConstCast { ty, expr } => CppExpr::ConstCast {
            ty: replace_template_type(ty, reg),
            expr: Box::new(replace_template_types_in_expr(expr, reg)),
        },
        CppExpr::ReinterpretCast { ty, expr } => CppExpr::ReinterpretCast {
            ty: replace_template_type(ty, reg),
            expr: Box::new(replace_template_types_in_expr(expr, reg)),
        },
        CppExpr::DynamicCast { ty, expr } => CppExpr::DynamicCast {
            ty: replace_template_type(ty, reg),
            expr: Box::new(replace_template_types_in_expr(expr, reg)),
        },
        CppExpr::TypeidType(ty) => CppExpr::TypeidType(replace_template_type(ty, reg)),
        CppExpr::Call(f, args) => {
            // D209: [expr.type.conv] —— 被调名是 `A<B>::m` 而 `m` 是**类型成员**
            // (typedef / 成员别名) 时, 这条语法**不是函数调用**, 而是临时量构造
            // (m 折出类类型) 或函数式转换 (折出非类类型)。
            //
            // 为什么必须在**这里**分流: `TplStaticAccess` 的本函数既有改写 (下面
            // `CppExpr::TplStaticAccess` 臂) 只建模「值成员」一形 —— 它把
            // `A<B>::m` 折成 `Member(Ident(实例名), m)`, 于是 `A<B>::m (x)` 到
            // Sema 手里成了「以类名为被调值的调用」, 只能报
            // `identifier '__dcc_template_…' is not a value (登记的类别是 class)`。
            // GCC 树里这条正是 24 只 generator 与 23 只 gcc/cp TU 的公共首错
            // (`generic_wide_int::from` / `wi::int_traits<…>::type ()`),
            // poly-int.h 的构造器初值列表也死在它上面。
            //
            // 换算只用**已有**的类型通道, 不新增第四条语义路径:
            //   类类型   -> `Ident(类名)` / `TemplateIdent{名,实参}`, 即 Sema `Call`
            //              臂已经认的两形, 与源码直接写 `S(args)` 完全同形,
            //              故必然落进同一个 `build_class_temporary` (构造器选择、
            //              临时槽发射的单一真源)。
            //   非类类型 -> `Cast(ty, x)` / 零实参值初始化 `Cast(ty, 0)`, 与 D60
            //              的 `long(x)` / `long()` 同一节点真源。
            //   成员实参表非空 (目标是**成员别名模板**) / 折不出类型 / 实参多于 1
            //   个标量转换 → 原样落回下面的普通调用路径, 诊断与今天一致 (绝不静默)。
            if let Some(ty) = called_type_member_name(f, reg) {
                let args2: Vec<CppExpr> = args
                    .iter()
                    .map(|a| replace_template_types_in_expr(a, reg))
                    .collect();
                // 类类型 (含类模板实例): 被调名换成该类型本身, 实参原样带走 ——
                // 这正是 Sema `Call` 臂的 `Ident` / `TemplateIdent` 两形。
                let callee = match &ty {
                    MangleType::Class(n) => CppExpr::Ident(n.clone()),
                    MangleType::Template { name, args: ta } => CppExpr::TemplateIdent {
                        name: name.clone(),
                        args: ta.clone(),
                    },
                    // 非类 (标量) 类型: [expr.type.conv]/2 与 D60 的 `long(x)` /
                    // `long()` 完全同义, 直接产出既有 `Cast` 节点 (零实参 = 值初始化)。
                    scalar => {
                        return match args2.len() {
                            0 => CppExpr::Cast(scalar.clone(), Box::new(CppExpr::IntLit(0))),
                            1 => CppExpr::Cast(
                                scalar.clone(),
                                Box::new(args2.into_iter().next().unwrap()),
                            ),
                            // `T(a, b)`: 标量函数式转换至多一个实参, 非法形态 ——
                            // 原样交回普通调用路径, 由 Sema 如实报错 (不静默)。
                            _ => {
                                return CppExpr::Call(
                                    Box::new(replace_template_types_in_expr(f, reg)),
                                    args2,
                                )
                            },
                        };
                    },
                };
                return CppExpr::Call(Box::new(callee), args2);
            }
            CppExpr::Call(
                Box::new(replace_template_types_in_expr(f, reg)),
                args.iter()
                    .map(|a| replace_template_types_in_expr(a, reg))
                    .collect(),
            )
        },
        CppExpr::BinOp(op, l, r) => CppExpr::BinOp(
            *op,
            Box::new(replace_template_types_in_expr(l, reg)),
            Box::new(replace_template_types_in_expr(r, reg)),
        ),
        CppExpr::UnaryOp(op, x) => {
            CppExpr::UnaryOp(*op, Box::new(replace_template_types_in_expr(x, reg)))
        },
        CppExpr::Ref(x) => CppExpr::Ref(Box::new(replace_template_types_in_expr(x, reg))),
        CppExpr::AddrOf(x) => CppExpr::AddrOf(Box::new(replace_template_types_in_expr(x, reg))),
        CppExpr::Member(o, s) => {
            CppExpr::Member(Box::new(replace_template_types_in_expr(o, reg)), s.clone())
        },
        CppExpr::PtrMember(o, s) => {
            CppExpr::PtrMember(Box::new(replace_template_types_in_expr(o, reg)), s.clone())
        }
        // D257: `~T ()` 里 `T` 写在**类型位**上, 与 `PlacementNew` 同一判据;
        // 漏掉这条臂会把裸形参名 `T` 带进实例体, 语义层只能报一句假错。
        CppExpr::PseudoDtor { obj, ty, is_arrow } => CppExpr::PseudoDtor {
            obj: Box::new(replace_template_types_in_expr(obj, reg)),
            ty: replace_template_type(&ty.clone(), reg),
            is_arrow: *is_arrow,
        },
        CppExpr::TypedInitList { ty, elems } => CppExpr::TypedInitList {
            ty: replace_template_type(ty, reg),
            elems: elems
                .iter()
                .map(|x| replace_template_types_in_expr(x, reg))
                .collect(),
        },
        CppExpr::TplStaticAccess { name, args, member } => {
            // 模板静态成员访问：替换为实例化类的成员访问
            if let Some(class_name) = reg.instance_class_name(name, args) {
                CppExpr::Member(Box::new(CppExpr::Ident(class_name)), member.clone())
            } else {
                e.clone()
            }
        },
        CppExpr::TemplateIdent { name, args } => {
            // 模板标识：可能是函数模板调用，也可能是类模板构造
            // 1) 类模板实例: 缓存键就是 name<args>
            if let Some(class_name) = reg.instance_class_name(name, args) {
                // 类模板：替换为实例化后的类名（用于构造函数调用）
                return CppExpr::Ident(class_name);
            }
            // 2) 函数模板实例: 键里带候选下标, 反查已实例化的那个候选
            // (本阶段手上只有 name+args, 没有推导时的候选信息)
            match reg.cached_fn_candidate(name, args) {
                Some(idx) => CppExpr::Ident(tplfn_c_name(name, idx, args)),
                None => e.clone(),
            }
        },
        other => other.clone(),
    }
}

/// 过滤掉模板声明（Template / PartialSpec / Concept 等），只保留普通声明.
/// 需递归进入 namespace / export 块: 否则 `namespace std { template<class M>
/// class lock_guard {...} }` 里的未实例化模板类体会交给 Sema, 其模板参数
/// 类型 (如 `M`) 无法解析.
///
/// D167: `extern "C"` / `extern "C++"` 块 (`RawExternC`) 同样必须递归。libstdc++
/// 几乎整份头文件都包在 `extern "C++" { namespace std { ... } }` 里, 早先这一路
/// 缺失使块内**未实例化**的类模板 (如 `integral_constant`) 漏过滤、直落 `build_decl`
/// 递归进主模板类体, 其成员 `static constexpr _Tp value` 的类型是裸模板形参
/// `Class("_Tp")`, `convert_type` 只能报 `unknown class type: _Tp` (硬错) —— 正是本
/// 函数 doc 头一句描述的失效形态, 只是此前只对 namespace / export 兑现。字段 0 是
/// 交 `lower` 原样再发射的 extern "C" 原文, 保持不变; 只对字段 1 (已解析块体) 过滤。
fn filter_template_decls(decls: &[CppDecl]) -> Vec<CppDecl> {
    decls
        .iter()
        .filter(|d| {
            !matches!(
                d,
                CppDecl::Template { .. } | CppDecl::PartialSpec { .. } | CppDecl::Concept { .. }
            )
        })
        .map(|d| match d {
            CppDecl::Namespace { name, body } => CppDecl::Namespace {
                name: name.clone(),
                body: filter_template_decls(body),
            },
            // D160: inline namespace 体同样需过滤模板声明 (与 Namespace 同路)。
            CppDecl::InlineNamespace { name, body } => CppDecl::InlineNamespace {
                name: name.clone(),
                body: filter_template_decls(body),
            },
            CppDecl::ExportBlock(inner) => CppDecl::ExportBlock(filter_template_decls(inner)),
            // D167: extern "C" / "C++" 块体同路递归过滤模板 (保留字段 0 的原文供
            // `lower` 再发射), 否则 `extern "C++" { namespace std { template<...> … } }`
            // 里的未实例化类模板会漏过滤、在 sema 撞 `unknown class type: <形参名>`。
            CppDecl::RawExternC(text, inner) => {
                CppDecl::RawExternC(text.clone(), filter_template_decls(inner))
            },
            other => other.clone(),
        })
        .collect()
}

/// 调试用: 一条声明的简短标签 (DCC_DECL_ORDER)。
fn decl_label(d: &CppDecl) -> String {
    use CppDecl::*;
    match d {
        Class(c) => format!("Class({})", c.name),
        Namespace { name, body } => format!(
            "Ns({:?})[{}]",
            name,
            body.iter().map(decl_label).collect::<Vec<_>>().join(";")
        ),
        InlineNamespace { name, body } => format!(
            "INs({:?})[{}]",
            name,
            body.iter().map(decl_label).collect::<Vec<_>>().join(";")
        ),
        RawExternC(_, inner) => {
            format!("ExtC[{}]", inner.iter().map(decl_label).collect::<Vec<_>>().join(";"))
        },
        ExportBlock(inner) => {
            format!("Export[{}]", inner.iter().map(decl_label).collect::<Vec<_>>().join(";"))
        },
        GlobalVar { name, .. } => format!("GVar({})", name),
        FreeFn { name, .. } => format!("Fn({})", name),
        Template { decl, .. } => format!("Tpl<{}>", decl_label(decl)),
        CppDecl::Opaque(t) => format!("Opaque({})", t.trim().to_string().replace(' ', "_")),
        _ => String::from("_"),
    }
}

/// 合并声明: 把实例化声明按**实例化点**插回原始 (已剔除模板声明的) 序列。
///
/// 顶层那条循环是 M51 的原样: 锚点 `a` 的实例插在 `decls[a]` **之前** (= 紧跟在
/// 它的实例化点声明之前)。新增的是「下沉」: 使用点在某个**具名命名空间体内**时,
/// 实例插进那个命名空间的体内、使用点声明之前 —— 仅当 `decls[a]` 正是该链首段
/// 所命名的命名空间时才成立, 否则退回顶层落位 (与修复前行为逐字一致)。
///
/// 为什么必须下沉: sema 是把 `CppDecl::Namespace` 当作**一条顶层声明**处理的
/// (`build_decl` 进命名空间作用域后按序构建其成员)。所以插在命名空间声明之前
/// = 排在命名空间体内一切定义之前 —— 实例类体里那些按值使用命名空间内类型的
/// 成员 (`T items[N];` / `T one;`) 在 sema 的 `require_complete_type` 眼里还是
/// 只有 `register_classes_deep` 登记过的**不完整占位类**, 报
/// `invalid use of incomplete type`。下沉把「定义先于使用」这条 C++ 规则在
/// 正确的词法层兑现, 与命名空间无关的形状 (模板与使用点都在顶层) 走原路。
/// `decls[a]` 是否正是名为 `name` 的命名空间声明 (`merge_instantiated` 的下沉闸门)。
///
/// 下沉只在链首段与落位槽**逐字对上**时才做: 槽位是别的声明 (类 / 自由函数 /
/// 匿名或不同名的命名空间 / extern 块) 就说明这条链不描述一个能容纳独立类定义的
/// 词法层, 退回顶层落位 —— 保持修复前的行为, 绝不把声明塞进错误的可见作用域。
fn is_named_namespace_at(decls: &[CppDecl], a: usize, name: &str) -> bool {
    matches!(
        decls.get(a),
        Some(CppDecl::Namespace { name: n, .. })
            | Some(CppDecl::InlineNamespace { name: n, .. })
            if n.as_deref() == Some(name)
    )
}

fn merge_instantiated(
    decls: Vec<CppDecl>,
    items: Vec<(usize, InstPoint, CppDecl)>,
) -> Vec<CppDecl> {
    use std::collections::{HashMap, VecDeque};
    // 1. 分流: 能下沉的按「目标容器的顶层下标」分组, 其余留在本层。
    let mut own: VecDeque<(usize, InstPoint, CppDecl)> = VecDeque::with_capacity(items.len());
    let mut descend: HashMap<usize, Vec<(usize, InstPoint, CppDecl)>> = HashMap::new();
    for (a, pt, d) in items {
        // 先只**读**实例化点做决定, 再把声明 move 进对应的桶 (两条臂互斥)。
        let sink = match pt.ns.first() {
            Some((name, local)) if is_named_namespace_at(&decls, a, name) => Some((
                *local,
                InstPoint {
                    top: *local,
                    ns: pt.ns[1..].to_vec(),
                    from_body: pt.from_body,
                },
            )),
            _ => None,
        };
        match sink {
            Some((local, child)) => descend.entry(a).or_default().push((local, child, d)),
            None => own.push_back((a, pt, d)),
        }
    }
    // 2. 本层按锚点稳排插入 (own 已按锚点排好, 组内顺序 = 产生顺序 = 依赖顺序)。
    let mut out: Vec<CppDecl> = Vec::with_capacity(decls.len() + own.len());
    for (i, d) in decls.into_iter().enumerate() {
        loop {
            match own.front() {
                Some((a, _, _)) if *a <= i => {
                    let (_, _, dd) = own.pop_front().expect("front 已确认");
                    out.push(dd);
                },
                _ => break,
            }
        }
        // 3. 收到下沉实例的命名空间: 递归重排它的体内声明。
        let d = match descend.remove(&i) {
            Some(mut kids) => {
                kids.sort_by_key(|(a, _, _)| *a);
                match d {
                    CppDecl::Namespace { name, body } => CppDecl::Namespace {
                        name,
                        body: merge_instantiated(body, kids),
                    },
                    CppDecl::InlineNamespace { name, body } => CppDecl::InlineNamespace {
                        name,
                        body: merge_instantiated(body, kids),
                    },
                    other => other,
                }
            },
            None => d,
        };
        out.push(d);
    }
    for (_, _, d) in own {
        out.push(d);
    }
    out
}

/// 把 C++ 顶层声明通过原生路径降级为 ast::Program.
///
/// 流程:
/// 0. 模板收集 + 实例化 (Stage 8)
/// 1. `Sema` 构建 HIR + 收集符号表
/// 2. 两阶段 ABI 计算: 先注册所有 class + method, 再 compute
/// 3. `IrLowerer` 产出 SSA 函数 + vtable 数据
/// 4. 把每个 SSA 函数 `rebuild_block` 回 ast::Block, 组装 FuncDecl
/// 5. 为每个 class 生成 `Decl::StructDef`, 名字/字段顺序与 `lower_type` 一致
/// 6. 把 vtable 数据降级为 `Decl::Var` (extern 数组) 占位 (Stage 5 完整发射)
pub fn lower_decls_native(decls: &[CppDecl]) -> Result<NativeLowered, NativeError> {
    // 语言级内置类型 (`__builtin_va_list` 等) 以普通声明的形式拼在最前面:
    // GCC 把这些编译成内建 AST 节点, dcc 则复用同一条 C++ 声明文法, 使类登记 /
    // ABI 布局 / 类型降级都走既有机制, 不需要在 sema 里为内置名字开查找特例。
    let mut prelude_decls;
    let decls: &[CppDecl] = match crate::cpp::builtin_decls_prelude::decls() {
        Some(p) => {
            prelude_decls = p;
            prelude_decls.extend_from_slice(decls);
            &prelude_decls
        },
        // 前导是本模块的常量文本, 解析不了属于内部错误; 此时保持原有行为
        // (内置类型退化为未知类名), 而不是让整份编译崩在这里。
        None => decls,
    };
    // M52: C++20 协程 —— 在通用管线之前把协程重写为普通函数 + 状态机.
    // 只有 TU 里确实出现 co_await / co_yield / co_return 时才介入, 否则零影响.
    let coro_decls;
    let decls: &[CppDecl] = if crate::cpp::coroutine_lower::tu_has_coroutine(decls) {
        match crate::cpp::coroutine_lower::lower_coroutines(decls) {
            Ok(d) => {
                coro_decls = d;
                &coro_decls
            },
            Err(e) => return Err(NativeError::Unsupported(e)),
        }
    } else {
        decls
    };
    // Step 0: 收集模板并实例化 (Stage 8)
    let mut reg = collect_templates(decls);
    let (rewritten, instantiated) = instantiate_templates_from_decls(&mut reg, decls)?;

    // 合并声明: 实例化声明 + 原始声明（过滤掉模板声明）
    let filtered = filter_template_decls(&rewritten);
    // M51: 实例化声明按"实例化点锚点"插回定义点之后, 而不是无条件排在最前.
    // 锚点保证 C++ 的"定义先于使用" (实例化类体里引用的前置声明 / 外部类型
    // 已在模板定义点之前出现过); 把实例全排最前会让那些依赖还没被 sema 登记
    // (`std::vector<int>` 报 "unknown class type: dccpp_vector").
    // 稳排同锚点保持产生顺序 = 依赖顺序 (内层模板先于外层).
    // D172: 锚点取 `max(定义锚点, 使用点)`, 并且使用点在命名空间体内时**下沉**
    // 进那个体内 —— 详见 `merge_instantiated` / [`InstPoint`]。
    let mut inst = instantiated;
    inst.sort_by_key(|(a, _, _)| *a);
    if std::env::var("DCC_DECL_ORDER").is_ok() {
        eprintln!(
            "[INST] {:?}",
            inst.iter()
                .map(|(a, p, d)| (*a, p.ns.clone(), decl_label(d)))
                .collect::<Vec<_>>()
        );
    }
    let all_decls = merge_instantiated(filtered, inst);
    if std::env::var("DCC_DECL_ORDER").is_ok() {
        eprintln!(
            "[ORDER] {}",
            all_decls
                .iter()
                .map(decl_label)
                .collect::<Vec<_>>()
                .join(" | ")
        );
    }
    let all_decls = replace_template_types_in_decls(&all_decls, &reg);

    // Step 1: 构建 Sema + HIR
    let mut sema = Sema::new();
    // Stage 8.1/8.4/8.5: 把 Stage 8 之前的 `collect_templates` 注册表迁入 sema,
    // 让 sema 成为模板元信息的单一真源 (`sema.templates`)。这一步只是
    // 搬迁对象, 不再做一遍注册 —— 后续 `register_template_decl` 等新方法
    // 用来在 parser 走完时统一登记。
    sema.templates = std::mem::take(&mut reg);
    if let Err(e) = sema.build_hir_from_decls(&all_decls) {
        return Err(NativeError::Unsupported(e));
    }
    // Debug: DCC_CXX_HIR_DUMP=path 时把 HIR 翻译单元 dump 出来
    if let Ok(p) = std::env::var("DCC_CXX_HIR_DUMP") {
        let _ = std::fs::write(&p, format!("{:#?}\n", sema.hir()));
    }
    // 先克隆符号表 (sema.into_hir 只消费 hir, 但 clone 更简洁安全)
    let symbols: Vec<CxxSymbol> = sema.symbols().to_vec();
    // M54: 全局对象的静态初始化式 (按 SymbolId 索引) 必须在 `into_hir` 前取出。
    let global_inits = sema.global_var_inits().clone();
    // 收集所有类的基类信息 (用于 ABI 布局)
    let (class_bases, class_virtual_bases): (
        HashMap<ClassId, Vec<ClassId>>,
        HashMap<ClassId, Vec<ClassId>>,
    ) = collect_class_bases(&sema, &symbols);
    // Step 2: 计算 ABI (两阶段: 先全部注册, 再 compute)
    let abi_map: HashMap<ClassId, ClassAbi> =
        build_class_abis(&sema, &symbols, &class_bases, &class_virtual_bases)?;
    // Debug: DCC_CXX_ABI_DUMP=path 时把 ABI 布局表 dump 出来
    if let Ok(p) = std::env::var("DCC_CXX_ABI_DUMP") {
        let mut s = String::new();
        for (cid, abi) in &abi_map {
            s.push_str(&format!("class {:?} -> {:#?}\n", cid, abi));
        }
        let _ = std::fs::write(&p, s);
    }
    let hir: HirTranslationUnit = sema.into_hir();

    // Step 3: lower HIR -> SSA
    let mut lowerer = IrLowerer::new(&hir, &symbols);
    for (cid, abi) in &abi_map {
        lowerer.register_abi(*cid, abi.clone());
    }
    lowerer.lower()?;
    let output: LowerIrOutput = lowerer.finish();

    // Step 4 + 5: SSA 函数 + struct 定义 -> ast::Program
    let prog = build_program(&output, &abi_map, &hir, &symbols, &global_inits)?;
    // Debug: DCC_CXX_IR_DUMP=path 时把最终 ast::Program dump 出来
    if let Ok(p) = std::env::var("DCC_CXX_IR_DUMP") {
        let _ = std::fs::write(&p, format!("{:#?}\n", prog));
    }

    // Step 6: vtable 数据暂作 rodata 记号, Stage 5 完整发射.
    Ok(NativeLowered {
        prog,
        vtables: output.vtables,
        rodata: output.rodata,
    })
}

// === ABI 计算 (两阶段) ===

/// 从 Sema 中收集每个类的直接基类列表（非虚基类和虚基类分开）。
/// 返回 (non_virtual_bases, virtual_bases)。
///
/// D200: `pub(crate)` 的原因是**布局只有一份**: `Sema` 折叠数组边界/`static_assert`
/// 里的 `sizeof(类)` / `offsetof(类, 字段)` 时也需要同样的布局表, 而它**必须**走
/// 与发射端同一个喂入函数 —— 各处自己拼一份字段/基类清单, 就是「常量里算的偏移」
/// 与「代码里读的偏移」漂移的诞生地 (`scripts/cpp_abi_layout_gcc_diff.sh` 逐条抓的
/// 正是这类静默错值)。
pub(crate) fn collect_class_bases(
    sema: &Sema,
    symbols: &[CxxSymbol],
) -> (HashMap<ClassId, Vec<ClassId>>, HashMap<ClassId, Vec<ClassId>>) {
    let mut non_virtual = HashMap::new();
    let mut virtual_bases = HashMap::new();
    for sym in symbols {
        if !matches!(sym.kind, CxxSymbolKind::Class) {
            continue;
        }
        let cid = ClassId::from(sym.id);
        let mut nv_bases = Vec::new();
        let mut v_bases = Vec::new();
        if let Some(info) = sema.get_class_info(cid) {
            for base in &info.bases {
                if base.is_virtual {
                    v_bases.push(base.class);
                } else {
                    nv_bases.push(base.class);
                }
            }
        }
        non_virtual.insert(cid, nv_bases);
        virtual_bases.insert(cid, v_bases);
    }
    (non_virtual, virtual_bases)
}

/// D200: 同样是 `pub(crate)` —— 常量折叠 (`sizeof(类)`) 在**布局存在之前**够不着尺寸,
/// 而它要的表和发射要的是**同一张**。sema 侧按需调用时传的是**当时的符号表前缀**;
/// 这是安全的, 因为 [expr.sizeof] 要求完整类型, 而一个完整类的字段/基类子树在它的
/// 类体结束前就必须完整 ([class.mem]), 所以「此刻已登记的类」集合对被查类而言是闭包。
/// 调用点另外拒绝正在定义中的包围类 (`Sema::current_class`), 那条闭包前提不成立的
/// 形态在标准里本就是 ill-formed。
pub(crate) fn build_class_abis(
    sema: &Sema,
    symbols: &[CxxSymbol],
    class_bases: &HashMap<ClassId, Vec<ClassId>>,
    class_virtual_bases: &HashMap<ClassId, Vec<ClassId>>,
) -> Result<HashMap<ClassId, ClassAbi>, NativeError> {
    let mut calc = ItaniumAbiCalculator::new();

    // 第一遍: 注册所有 class (含基类), 即使基类也先注册避免 compute 递归失败
    for sym in symbols {
        if !matches!(sym.kind, CxxSymbolKind::Class) {
            continue;
        }
        let cid = ClassId::from(sym.id);
        let mut fields: Vec<(String, CxxType)> = Vec::new();
        // 与 `fields` 同序同长的位域表 ([class.bit]): 布局层的位域位置按**位置**索引,
        // 因为匿名位域 (`int : 3;`, parser 给 `__bf_pad_N` 占位名) 一个类里可出现多次。
        let mut field_bits: Vec<Option<crate::cpp::abi_layout::BitFieldMeta>> = Vec::new();
        // D256: 与 `fields` 同序的 `alignas` 要求表 ([dcl.attr.alignment]), 同样按
        // 位置索引 —— 一次遍历同时构造, 不会与字段表错开下标。
        let mut field_aligns: Vec<Vec<crate::cpp::abi_layout::AlignReq>> = Vec::new();
        for s2 in symbols {
            if s2.owner == Some(sym.id)
                && matches!(s2.kind, CxxSymbolKind::Field | CxxSymbolKind::Variable)
                && !s2.name.is_empty()
                // D199: [class.mem]/7 —— 子对象只由**非静态**数据成员构成。静态数据
                // 成员有独立存储, 一个字节都不占对象; 漏掉这一判就把 `static const bool`
                // 排成普通字段 (`struct {static const bool b; long v;}` 实测 g++=8 /
                // dcc=16), 而 GCC 的 `generic_wide_int` 每个都带两个这种成员。
                && !s2.is_static
                // 虚基子对象句柄 (`__vb_<Base>`) 是 sema 为"取虚基子对象地址"
                // 登记的合成符号, 不代表真实数据成员: 子对象由布局层的
                // virtual_bases 列表放到尾部, 不能当成普通字段再排一次。
                && !crate::cpp::abi_layout::is_vbase_subobject_field(&s2.name)
            {
                fields.push((s2.name.clone(), s2.ty.clone()));
                field_bits.push(sema.bitfield_of(s2.id));
                field_aligns.push(sema.declared_aligns_of(s2.id));
            }
        }
        let bases = class_bases.get(&cid).cloned().unwrap_or_default();
        let virtual_bases = class_virtual_bases.get(&cid).cloned().unwrap_or_default();
        // 是否多态 (自身/继承有虚函数): 决定 vptr / vtable / typeinfo 是否发射。
        let has_virtual = sema
            .get_class_info(cid)
            .map(|info| !info.virtual_methods.is_empty())
            .unwrap_or(false);
        // 真实类名是 RTTI/vtable 符号 mangle 的唯一来源, 必须注册;
        // 否则退回 `Class{id}` (TU 局部下标), 跨 TU 不稳定, weak 符号无法合并。
        calc.register_class_with_name(
            cid,
            &sym.name,
            bases,
            virtual_bases,
            fields,
            has_virtual,
            // `union` 与 `struct` 的字段布局完全不同 ([class.union]), 这个标记
            // 只能从声明带来, 不能由布局结果反推。
            sema.get_class_info(cid)
                .map(|i| i.is_union)
                .unwrap_or(false),
        );
        // ABI 符号 (_ZTV/_ZTI/_ZTS) 必须用**限定**名: `ns::Widget` 的 typeinfo
        // 是 `_ZTIN2ns6WidgetE`, 不是 `_ZTI6Widget` (后者会和全局 `Widget` 撞
        // 符号, 也无法与 g++ 产物互操作)。简单名继续供布局层合成 `__vb_Base`
        // 这类与 sema 协商的内部标识。
        calc.register_class_mangle_name(cid, sema.qualified_class_name(cid));
        calc.set_class_field_bits(cid, field_bits);
        calc.set_class_field_aligns(cid, field_aligns);
    }

    // 第二遍: 注册方法 (需要 class 已经注册好; 现在补充 has_virtual / method 列表)
    // 注: ItaniumAbiCalculator::register_method 会修改 has_virtual, 必须在 register_class 之后
    for sym in symbols {
        if !matches!(
            sym.kind,
            CxxSymbolKind::Method | CxxSymbolKind::Constructor | CxxSymbolKind::Destructor
        ) {
            continue;
        }
        let Some(owner_sym_id) = sym.owner else {
            continue;
        };
        let cid = ClassId::from(owner_sym_id);
        let is_virtual = sema
            .get_class_info(cid)
            .map(|info| info.virtual_methods.iter().any(|vm| vm.symbol == sym.id))
            .unwrap_or(false);
        // `owner_class` 在布局层只用来识别「同一条虚槽」(重写的基方法属于哪个
        // 子对象)。当本类的 `virtual_methods` 条目已被重写者顶掉时, 该条目的
        // `overrides` 指向的其实是**自己**, 这时必须回落到本类 cid。
        let owner_class = sema
            .get_class_info(cid)
            .and_then(|info| {
                info.virtual_methods
                    .iter()
                    .find(|vm| vm.symbol == sym.id)
                    .and_then(|vm| vm.overrides)
            })
            .filter(|base_method| *base_method != sym.id)
            .and_then(|base_method| symbols.iter().find(|s| s.id == base_method))
            .and_then(|base_sym| base_sym.owner)
            .map(ClassId::from)
            .unwrap_or(cid);
        // 实现符号的**声明类**: 就是符号自己的 owner。布局层拿不到符号表,
        // 而虚基链 vftable 算 this 调整时需要它 (登记类 / 被覆写基类都不能
        // 回答「函数体按哪个子对象布局访问 this」)。
        let declared_in = sym.owner.map(ClassId::from);
        // 布局层用**方法名**识别「同一条虚槽」: 析构函数在每个类里叫 `~C`,
        // 但沿继承链它是同一个槽 (Itanium: 一个对象只有一个析构)。传规范名 `~`
        // 下去, `collect_virtual_methods` 才能把派生类析构识别为基类析构的重写;
        // 否则 `_ZTV<D>` 的析构槽永远留着基类实现 (`delete (B*)d` 不销毁派生)。
        // vtable 里存的**实现符号**仍由 `symbol_link_name` 按真实符号名给出。
        let layout_method_name = if matches!(sym.kind, CxxSymbolKind::Destructor) {
            "~".to_string()
        } else {
            sym.name.clone()
        };
        calc.register_method_with_decl(
            cid,
            layout_method_name,
            // vtable slot 里存的是函数符号地址, 必须用后端真正发射的名字
            // (成员函数为 `<Class>_<method>`, 见 lower_ir::symbol_link_name),
            // 用裸方法名会让不同类的同名虚函数指向同一个符号。
            symbol_link_name(symbols, sym),
            is_virtual,
            owner_class,
            declared_in,
        );
    }

    // 第三遍: compute (顺序无关, 因为已注册所有依赖)
    let mut abis = HashMap::new();
    for sym in symbols {
        if !matches!(sym.kind, CxxSymbolKind::Class) {
            continue;
        }
        let cid = ClassId::from(sym.id);
        let abi = calc.compute_class(cid);
        abis.insert(cid, abi);
    }
    Ok(abis)
}

// === Program 组装 ===

/// 从 `CxxType` 里收集全部类 id (跟过指针/引用/数组/成员指针)。
///
/// `throw D;` / `catch (B&)` / `dynamic_cast<D*>` 给出的类型经常是类类型的
/// 指针或引用, 而需要的 typeinfo 是**那个类**的。
fn class_ids_in_type(ty: &CxxType, out: &mut Vec<ClassId>) {
    match ty {
        CxxType::Class(cid) => out.push(*cid),
        CxxType::Pointer { to: inner, .. }
        | CxxType::LValueRef { to: inner, .. }
        | CxxType::RValueRef { to: inner, .. }
        | CxxType::Array(inner, _) => class_ids_in_type(inner, out),
        CxxType::MemberPointer { member, .. } => class_ids_in_type(member, out),
        CxxType::Function { ret, params, .. } => {
            class_ids_in_type(ret, out);
            for p in params {
                class_ids_in_type(p, out);
            }
        },
        _ => {},
    }
}

/// 本 TU 真正需要发射 `_ZTI`/`_ZTS` 的类集合 (Itanium ABI 的按需发射)。
///
/// 旧行为是「布局表里每个类都发一份 weak typeinfo」, 后果是**每个** native TU
/// 都随身携带所有声明过的类的 RTTI, 包括从没 `typeid`/`throw`/`catch`/虚调用
/// 用到过的类 (实测 `int main(){}` 也会导出 typeinfo 符号)。按 ABI 重新定义
/// 需求集合:
///
/// 种子:
///  1. **多态类** (自身或继承链上有虚函数, 即 `has_virtual_functions` /
///     `needs_vptr`): 它的 vtable 首槽就是 `_ZTI<C>`, `typeid(*p)` 与
///     `dynamic_cast` 都从那里读;
///  2. 被 `typeid(T)` 静态路径、`dynamic_cast` 的源/目标类型、`throw` 表达式
///     类型、`catch` 参数类型引用的类: 异常匹配与类型比较以 `_ZTI<C>` 地址为
///     关键字 (在哪个 TU 用就在哪个 TU 发 weak 定义, 与 g++ 一致 —— 否则跨 TU
///     `catch` 会找不到任何定义方)。
///
/// 传递闭包: 上面每个类的**基类链**也必须发 —— `Derived` 的 typeinfo 形态是
/// `__si_class_type_info`, 第二槽就是 `_ZTIBase`; 基类自身可以完全没有虚函数
/// (`class B{}; class D : B { virtual void f(); };`) 因而不是种子, 但引用真实
/// 存在。递归展开到不动点。
fn collect_rtti_needed(
    hir: &HirTranslationUnit,
    abi_map: &HashMap<ClassId, ClassAbi>,
) -> HashSet<ClassId> {
    let mut needed: HashSet<ClassId> = HashSet::new();
    // 种子 1: 布局层判定为多态 / 需要 vptr 的类
    for (cid, abi) in abi_map {
        if abi.has_virtual_functions || abi.needs_vptr || !abi.virtual_bases.is_empty() {
            needed.insert(*cid);
        }
    }
    // 种子 2: 表达式 / 语句里显式用到类型信息的类
    let mut seeds: Vec<ClassId> = Vec::new();
    for e in &hir.exprs {
        match &e.kind {
            crate::cpp::hir::HirExprKind::TypeInfoRef(cid) => seeds.push(*cid),
            crate::cpp::hir::HirExprKind::DynamicCast { src, dst, .. } => {
                class_ids_in_type(src, &mut seeds);
                class_ids_in_type(dst, &mut seeds);
            },
            crate::cpp::hir::HirExprKind::Throw { ty, .. } => class_ids_in_type(ty, &mut seeds),
            _ => {},
        }
    }
    for s in &hir.stmts {
        if let crate::cpp::hir::HirStmtKind::Try { handlers, .. } = &s.kind {
            for h in handlers {
                if !h.is_catch_all {
                    class_ids_in_type(&h.param_ty, &mut seeds);
                }
            }
        }
    }
    needed.extend(seeds.into_iter());
    // 基类闭包: 每条 typeinfo 都会引用它的基类 typeinfo
    let mut frontier: Vec<ClassId> = needed.iter().copied().collect();
    while let Some(cid) = frontier.pop() {
        let Some(abi) = abi_map.get(&cid) else {
            continue;
        };
        for b in abi
            .bases
            .iter()
            .map(|b| b.base)
            .chain(abi.virtual_bases.iter().map(|v| v.base))
        {
            if needed.insert(b) {
                frontier.push(b);
            }
        }
    }
    needed
}

fn build_program(
    output: &LowerIrOutput,
    abi_map: &HashMap<ClassId, ClassAbi>,
    hir: &HirTranslationUnit,
    symbols: &[CxxSymbol],
    global_inits: &HashMap<SymbolId, CppExpr>,
) -> Result<ast::Program, NativeError> {
    let mut prog = ast::Program {
        decls: Vec::new(),
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };

    // 先发射 struct 定义 (Decl::StructDef), 名字与字段顺序与 lower_type 一致
    let mut emitted_structs: HashSet<String> = HashSet::new();
    for sym in symbols {
        if !matches!(sym.kind, CxxSymbolKind::Class) {
            continue;
        }
        let cid = ClassId::from(sym.id);
        let Some(abi) = abi_map.get(&cid) else {
            continue;
        };
        let name = sym.name.clone();
        if emitted_structs.contains(&name) {
            continue;
        }
        emitted_structs.insert(name.clone());

        // 收集展平字段 (基类在前, 自身字段在后; 与 lower_ir::lower_class_type 保持一致)
        let fields = collect_flat_struct_fields(cid, abi, abi_map, symbols)?;
        let struct_def = ast::Decl::StructDef(ast::StructDef {
            name: ast::Ident {
                name,
                span: dummy_span(),
            },
            fields,
            is_union: false,
            span: dummy_span(),
        });
        prog.decls.push(struct_def);
    }

    // 静态存储对象 (函数局部 `static` 对象 / `__cxa_guard` 变量, 以及命名空间
    // 作用域的全局对象): 发成真实定义。没有它们时 `&__dcc_static_guard_0`
    // 只是未声明标识符, C 前端按隐式 int 局部处理, `__cxa_guard_acquire`
    // 收到未初始化栈槽 => SIGSEGV。全局对象同理: 不在这里发定义, 其存储
    // 只能由 C 后端从引用处隐式推导 (实测 `int g[10]` 只分到 4 字节)。
    //
    // `is_static: true` (内部链接) + 无初始化器 (.bss 零初始化, 正是 C++
    // 静态存储的零初始化要求, 也让 guard 初值为「未初始化」态)。不用 weak
    // 外部链接: 头文件里的 inline 函数会在多个 TU 各生成一份同名
    // `__dcc_static_<n>`, 弱符号外部链接会把不同流对象合并成同一个。
    // M54: 全局 / 命名空间作用域对象的**静态初值**表 (链接名 -> 初始化式)。
    //
    // `LowerIrOutput::static_objects` 只有名字与类型, 初值在 sema 侧被丢弃过
    // (旧代码 `let _ = init_id;`), 后果是 `int ga = 7;` 落在 .bss 读到 0。
    // 这里按符号把链接名 (`ga` / `ns_a`) 与初始化式对上, 发射时附上。
    // 同一链接名有多条声明 (`extern int g;` 在前, `int g = 5;` 在后) 时取
    // **第一个带初值**的那条 —— 无初值的声明不参与登记, 不会覆盖真初值。
    //
    // D192: 折叠用的布局上下文在此建**一份** —— `sizeof(class)` / `offsetof(class, f)`
    // 的尺寸真源是刚算完的 `abi_map`, parse 期还不存在它 (见 [`StaticInitLayout`])。
    let layout = StaticInitLayout::new(abi_map, hir, symbols);
    let mut obj_inits: HashMap<String, &CppExpr> = HashMap::new();
    for sym in symbols {
        if !matches!(sym.kind, CxxSymbolKind::Variable) {
            continue;
        }
        if sym.linkage_name.is_none() {
            continue;
        }
        let Some(e) = global_inits.get(&sym.id) else {
            continue;
        };
        obj_inits.entry(symbol_link_name(symbols, sym)).or_insert(e);
    }
    for so in &output.static_objects {
        // M54: 「有初值但发不出来」绝不能退化成零初始化 —— 那会让 `int ga = 7;`
        // 这类源码静默读到 0, 是比编译失败严重得多的错误。parser 侧已把
        // constexpr 调用（含聚合初值里的每一项）折成字面量, 布局侧 (D192) 已把
        // `sizeof` / `offsetof` 折成常量, 仍然折不成的形态（真正的运行期动态初始化,
        // 需要 .init_array）在此显式报错。
        let raw_init = obj_inits.get(&so.name).copied();
        let init = match raw_init {
            Some(e) => {
                let folded = cpp_static_initializer(e, &so.ty, symbols, &layout);
                if folded.is_none() {
                    return Err(NativeError::Unsupported(format!(
                        "global object '{}' has a static initializer that is not \
                         representable at link time (dynamic initialization is not \
                         emitted); refusing to silently zero-initialize it",
                        so.name
                    )));
                }
                folded
            },
            None => None,
        };
        // D190 (未完成的半边, 已回退): 这里曾把命名空间作用域对象的绑定改成
        // 由 `CxxSymbol::linkage` 决定 (`External` ⇒ 强 `D`, `Vague` ⇒ `V`)。定义侧
        // 单独翻是**错**的: 引用侧仍会在 C 后端替引用者凭空分配一份本地 .bss
        // (`extern int g;` 的引用没发 `U` 外部引用), 于是同一个变量在一个程序里
        // 出现「定义侧 D + 引用侧另一份定义」⇒ 装载期 abort, 实测
        // `cpp_abi_gcc_cross_check` 全部夹具 dcc=-3。要修就得两侧一起修:
        // 声明 (无定义) 发 `is_extern` 声明 + 引用落成 `U` + 区分「定义/仅声明」
        // (D190 行的完整修法)。当前保持旧形状: 内部链接 + 无初值 .bss 零初始化。
        prog.decls.push(ast::Decl::Var(ast::VarDecl {
            name: ast::Ident {
                name: so.name.clone(),
                span: dummy_span(),
            },
            ty: so.ty.clone(),
            init,
            span: dummy_span(),
            is_extern: false,
            is_static: true,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: Vec::new(),
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: ast::QualifierFlags::NONE,
            addr_space: ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }));
    }

    // 再发射函数 (FuncDecl): SSA -> ast::Block -> FuncDecl
    //
    // D175: **链接性的唯一消费点**。真源是 sema 每个符号上的 `CxxSymbol::linkage`
    // ([basic.link]/3、/5、/6 + [dcl.fct.spec]/4 + [class.member.functions]/1 +
    // [temp.inst]/1, 声明与定义已在 `build_function` 里 `join` 过一次), 这里只做
    // 「链接名 -> 链接性」的一次投影, 由 `build_func_decl` 翻成 `ast::FuncDecl` 的
    // `is_static` / `is_weak`, 再由 ELF 层落成 `st_bind`
    // (`src/codegen/x86_64/elf/symbols.rs:87-95`: local / weak / global)。
    //
    // WHY 按链接名建表而不是按 `SymbolId`: `output.functions` 是 lower_ir 的产物,
    // 那里已经按 `symbol_link_name` 把符号**摊平成了字符串符号名** (vtable 槽、
    // 调用点、外部声明用的都是这个坐标), 到这里已经没有 `SymbolId` 可查。
    // 同名多条目 (重载摊平后同名 / 声明与定义各登记一次) 用 `join` 合并, 偏序
    // Internal > Vague > External 使合并与登记顺序无关 ([basic.link]/6)。
    //
    // WHY 必须来自 sema 而不是在这里反推: 反推只能看「名字/是不是成员」, 而
    //   * `static inline f()` 与 `inline f()` 的链接名**一模一样**, 前者的名字
    //     绝不能进链接视图 ([basic.link]/3);
    //   * 「类体内定义的成员函数」(隐式 inline => `W`) 与「类体外定义的成员
    //     函数」(外部链接 => `T`) 都是成员, g++ 实测两种绑定不同。
    // 老代码正是在这里写死 `is_static: false` + 用 `is_member` 猜 weak, 于是
    // 头文件里的 `static inline` 在每个 TU 各发一份强 `T` —— 两个 TU 相链即
    // `multiple definition` (实测 libcpp 13 只 .o 里 66 个符号如此)。
    let mut fn_linkage: HashMap<String, CxxLinkage> = HashMap::new();
    for sym in symbols {
        if !matches!(
            sym.kind,
            CxxSymbolKind::Function
                | CxxSymbolKind::Method
                | CxxSymbolKind::Constructor
                | CxxSymbolKind::Destructor
        ) {
            continue;
        }
        match fn_linkage.entry(symbol_link_name(symbols, sym)) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let merged = e.get().join(sym.linkage);
                e.insert(merged);
            },
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(sym.linkage);
            },
        }
    }
    // 成员函数 / 构造 / 析构的名字集: 无符号表条目的**合成**函数 (vtable thunk、
    // 变体壳之类) 靠它兜底 —— 类体内定义 = 隐式 inline = 模糊链接。
    let member_fns: HashSet<String> = symbols
        .iter()
        .filter(|s| {
            matches!(
                s.kind,
                CxxSymbolKind::Method | CxxSymbolKind::Constructor | CxxSymbolKind::Destructor
            )
        })
        .map(|s| symbol_link_name(symbols, s))
        .collect();
    for func in &output.functions {
        let decl = build_func_decl(func, &member_fns, &fn_linkage)?;
        prog.decls.push(decl);
    }

    // 命名空间作用域类对象的动态初始化: 每个 `HirGlobalInit` 的初始化函数地址
    // 放进 `.init_array` (一个条目一个变量, 与 g++ 的
    // `.init_array.<symbol>` 形态一致), 由 libc 在 `main` 之前依次调用。
    // 没有这一步时全局对象虽然定义了存储, 构造函数却从不执行。
    let init_fn_ty = ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::Void)));
    for (idx, gi) in hir.global_inits.iter().enumerate() {
        let Some(fn_sym) = symbols.get(gi.function.0) else {
            continue;
        };
        let fn_name = symbol_link_name(symbols, fn_sym);
        let arr_ty = ast::Type::Array(
            Box::new(ast::QualType::new(init_fn_ty.clone())),
            ast::ArraySize::Const(1),
        );
        let entry = ast::Expr::AddrOf {
            e: Box::new(ast::Expr::Ident {
                name: ast::Ident {
                    name: fn_name,
                    span: dummy_span(),
                },
                span: dummy_span(),
                ty: init_fn_ty.clone(),
            }),
            span: dummy_span(),
            ty: init_fn_ty.clone(),
        };
        prog.decls.push(ast::Decl::Var(ast::VarDecl {
            name: ast::Ident {
                name: format!("__dcc_init_array_{idx}"),
                span: dummy_span(),
            },
            ty: arr_ty.clone(),
            init: Some(ast::Expr::InitList {
                inits: vec![ast::InitItem::Expr(entry)],
                span: dummy_span(),
                ty: arr_ty,
            }),
            span: dummy_span(),
            is_extern: false,
            is_static: false,
            section: Some(".init_array".to_string()),
            alignment: Some(8),
            is_weak: false,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: Vec::new(),
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: ast::QualifierFlags::NONE,
            addr_space: ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }));
    }

    // vtable / vbtable 真实数据 (Stage 5/7): lower_ir 已按布局层的组件顺序
    // (vbase offsets → offset-to-top → typeinfo → 虚函数) 算好 entry 列表,
    // 这里发射成静态指针数组。vptr 存的是 `符号地址 + address_point`,
    // 所以数组下标 0 就是 vtable 起点。
    //
    // 必须 weak: 同一 class 的定义会出现在多个 TU (头文件里的内联定义),
    // strong 定义会 multiple definition; Itanium 就是把 vtable/typeinfo
    // 作为 weak(Comdat) 符号发射的。
    let slot_ty = ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::UChar)));
    for (name, entries) in &output.vtables {
        let inits: Vec<ast::InitItem> = entries
            .iter()
            .map(|e| {
                let expr = match e {
                    crate::cpp::lower_ir::VTableEntry::Int(v) => ast::Expr::Int {
                        v: *v as i128,
                        span: dummy_span(),
                        ty: ast::Type::LongLong,
                    },
                    crate::cpp::lower_ir::VTableEntry::SymAddr(sym) => ast::Expr::AddrOf {
                        e: Box::new(ast::Expr::Ident {
                            name: ast::Ident {
                                name: sym.clone(),
                                span: dummy_span(),
                            },
                            span: dummy_span(),
                            ty: slot_ty.clone(),
                        }),
                        span: dummy_span(),
                        ty: slot_ty.clone(),
                    },
                };
                ast::InitItem::Expr(expr)
            })
            .collect();
        let arr_ty = ast::Type::Array(
            Box::new(ast::QualType::new(slot_ty.clone())),
            ast::ArraySize::Const(inits.len().max(1)),
        );
        prog.decls.push(weak_static_var(
            name,
            arr_ty.clone(),
            ast::Expr::InitList {
                inits,
                span: dummy_span(),
                ty: arr_ty,
            },
        ));
    }

    // RTTI: 按 Itanium ABI 发射每个类的 typeinfo 对象与其名字字符串 (均 weak)。
    // vtable 的 TypeInfo slot 指向 `_ZTI<C>`, `typeid(T)` 静态路径也引用同一符号
    // —— 二者相等是 typeid 比较的根。
    //
    // typeinfo 对象的**首槽 (vptr) 不再是 0**: 布局层 (`RttiLayout::typeinfo_words`)
    // 按 `__class_type_info` / `__si_class_type_info` / `__vmi_class_type_info`
    // 三种具体形态给出完整槽序列, vptr 指向本 TU 发射的 `type_info` 虚表, 使
    // libstdc++ 的 `__dynamic_cast` / `__do_catch` 对 dcc 产物发起的虚调用有合法
    // 落点 (否则 `*(ti+0)=0` 直接空指针解引用)。
    let mut emitted_rtti: HashSet<String> = HashSet::new();
    let mut abi_cids: Vec<ClassId> = abi_map.keys().copied().collect();
    abi_cids.sort_by_key(|c| c.0);
    // 只发射本 TU 确实需要的 typeinfo (见 [`collect_rtti_needed`])。
    let rtti_needed = collect_rtti_needed(hir, abi_map);
    // 本 TU 发射的 RTTI 相关符号定义 (供区分「外部引用」与「本地定义」)。
    let mut rtti_defs: HashSet<String> = HashSet::new();
    // 被 typeinfo 对象/虚表引用、但本 TU 不定义的外部符号 (基类 `_ZTI`、
    // libstdc++ 导出的 type_info 虚槽实现)。逐个发成 weak **声明**:
    // 链到 libstdc++ 时解析为真实现, 纯 gcc 链入时 weak 未定义解析为 0
    // (不会因 undefined reference 断链)。
    let mut rtti_refs: Vec<String> = Vec::new();
    let mut used_ti_kinds: Vec<crate::cpp::abi_layout::TypeInfoKind> = Vec::new();
    // 类 -> `_ZTI` 符号: 优先取布局层结果 (带命名空间前缀), 基类未在本 TU
    // 登记布局时按类名现算同一编码。
    let ti_symbol = |cid: ClassId| -> String {
        if let Some(a) = abi_map.get(&cid) {
            return a.rtti.typeinfo_symbol.clone();
        }
        match symbols.get(cid.0) {
            Some(s) => crate::cpp::mangle::mangle_typeinfo(&s.name),
            None => String::new(),
        }
    };
    // `&sym` 形态的初始化项: 与 vtable 发射一致, 把符号当作 `unsigned char`
    // 对象取地址, 得到槽类型 `unsigned char*`, 避免与真实类型冲突。
    let addr_init = |sym: String| -> ast::InitItem {
        ast::InitItem::Expr(ast::Expr::AddrOf {
            e: Box::new(ast::Expr::Ident {
                name: ast::Ident {
                    name: sym,
                    span: dummy_span(),
                },
                span: dummy_span(),
                ty: slot_ty.clone(),
            }),
            span: dummy_span(),
            ty: slot_ty.clone(),
        })
    };
    for cid in abi_cids {
        let Some(abi) = abi_map.get(&cid) else {
            continue;
        };
        // 按需发射: 非多态且本 TU 从未 `typeid`/`throw`/`catch`/`dynamic_cast`
        // 用到它 (也不在任何被用到类的基类链上) 时, 不发 `_ZTI`/`_ZTS`。
        if !rtti_needed.contains(&cid) {
            continue;
        }
        let ti_sym = abi.rtti.typeinfo_symbol.clone();
        let nm_sym = abi.rtti.typeinfo_name_symbol.clone();
        if emitted_rtti.contains(&ti_sym) {
            continue;
        }
        emitted_rtti.insert(ti_sym.clone());
        emitted_rtti.insert(nm_sym.clone());
        rtti_defs.insert(ti_sym.clone());
        rtti_defs.insert(nm_sym.clone());
        // typeinfo 名字字符串: `_ZTS` + mangled 编码, 内容就是该编码
        let encoding = nm_sym.strip_prefix("_ZTS").unwrap_or(nm_sym.as_str());
        let mut bytes = encoding.as_bytes().to_vec();
        bytes.push(0);
        let str_ty = ast::Type::Array(
            Box::new(ast::QualType::new(ast::Type::Char)),
            ast::ArraySize::Const(bytes.len()),
        );
        prog.decls.push(weak_static_var(
            &nm_sym,
            str_ty.clone(),
            ast::Expr::String {
                data: bytes,
                span: dummy_span(),
                ty: str_ty,
            },
        ));
        // typeinfo 对象: 槽序列由布局层单一真源给出。
        if !used_ti_kinds.contains(&abi.rtti.kind) {
            used_ti_kinds.push(abi.rtti.kind);
        }
        let mut inits: Vec<ast::InitItem> = Vec::new();
        for word in abi.rtti.typeinfo_words(ti_symbol) {
            match word {
                crate::cpp::abi_layout::TypeInfoWord::VTable(sym) => {
                    inits.push(addr_init(sym.to_string()))
                },
                crate::cpp::abi_layout::TypeInfoWord::Name(sym) => inits.push(addr_init(sym)),
                crate::cpp::abi_layout::TypeInfoWord::BaseTypeInfo(sym) => {
                    if !sym.is_empty() {
                        rtti_refs.push(sym.clone());
                    }
                    inits.push(addr_init(sym));
                },
                crate::cpp::abi_layout::TypeInfoWord::Const(v) => {
                    inits.push(ast::InitItem::Expr(ast::Expr::Int {
                        v: v as i128,
                        span: dummy_span(),
                        ty: ast::Type::LongLong,
                    }))
                },
            }
        }
        let ti_arr = ast::Type::Array(
            Box::new(ast::QualType::new(slot_ty.clone())),
            ast::ArraySize::Const(inits.len().max(1)),
        );
        prog.decls.push(weak_static_var(
            &ti_sym,
            ti_arr.clone(),
            ast::Expr::InitList {
                inits,
                span: dummy_span(),
                ty: ti_arr,
            },
        ));
    }

    // zero-cost EH: 非类 `throw`/`catch` 类型 (基本类型、指针、枚举) 的 typeinfo。
    //
    // 布局层 (`ClassAbi::rtti`) 只能给出**类**类型的 `_ZTI`; 但 `throw 1;` 要传
    // `_ZTIi`, `catch (int)` 的类型表项也要指它。基本类型在 Itanium 里就是
    // `__class_type_info` 形态的两字对象 (vptr + `__name`), 没有基类字;
    // `__class_type_info::__do_catch` 只比 `__name` 字符串, 所以这一份与 g++ 发的
    // `_ZTIi` 在异常匹配上等价。同样必须 weak: 多个 TU 都会引用它。
    for bi in &output.builtin_typeinfos {
        if emitted_rtti.contains(&bi.typeinfo_symbol) {
            continue;
        }
        emitted_rtti.insert(bi.typeinfo_symbol.clone());
        emitted_rtti.insert(bi.name_symbol.clone());
        rtti_defs.insert(bi.typeinfo_symbol.clone());
        rtti_defs.insert(bi.name_symbol.clone());
        // `_ZTS<enc>`: 内容就是编码本身 (补 NUL), 与类路径同一形状。
        let mut bytes = bi.encoding.as_bytes().to_vec();
        bytes.push(0);
        let str_ty = ast::Type::Array(
            Box::new(ast::QualType::new(ast::Type::Char)),
            ast::ArraySize::Const(bytes.len()),
        );
        prog.decls.push(weak_static_var(
            &bi.name_symbol,
            str_ty.clone(),
            ast::Expr::String {
                data: bytes,
                span: dummy_span(),
                ty: str_ty,
            },
        ));
        // vptr 需要 `__class_type_info` 虚表: 登记 kind, 由下面统一发射。
        let class_kind = crate::cpp::abi_layout::TypeInfoKind::Class;
        if !used_ti_kinds.contains(&class_kind) {
            used_ti_kinds.push(class_kind);
        }
        let inits = vec![
            addr_init(class_kind.vtable_symbol().to_string()),
            addr_init(bi.name_symbol.clone()),
        ];
        let ti_arr = ast::Type::Array(
            Box::new(ast::QualType::new(slot_ty.clone())),
            ast::ArraySize::Const(inits.len()),
        );
        prog.decls.push(weak_static_var(
            &bi.typeinfo_symbol,
            ti_arr.clone(),
            ast::Expr::InitList {
                inits,
                span: dummy_span(),
                ty: ti_arr,
            },
        ));
    }

    // `type_info` 虚表: 每种被用到的具体形态发一张 weak 虚表, 9 个槽逐个指向
    // libstdc++ 导出的真实实现 (`__do_dyncast` / `__do_catch` / `__do_upcast` ...)。
    //
    // 为何用 dcc 私有符号名而不是标准的 `_ZTVN10__cxxabiv1...`: 实测把同名 weak
    // 定义放进可执行文件会 **interpose** 掉 libstdc++ 的表 (整个进程的 type_info
    // 对象 vptr 都会指向可执行文件里那份), 一旦槽值有偏差就会连带弄坏
    // `catch (std::exception&)` 等标准异常匹配。私有名 + 标准槽序 + 引用标准实现,
    // 既让 dcc 产物自洽, 又与 libstdc++ 零冲突。
    for kind in used_ti_kinds {
        let vt_sym = kind.vtable_symbol();
        if emitted_rtti.contains(vt_sym) {
            continue;
        }
        emitted_rtti.insert(vt_sym.to_string());
        rtti_defs.insert(vt_sym.to_string());
        let mut slot_inits: Vec<ast::InitItem> = Vec::new();
        for slot in kind.slot_symbols() {
            rtti_refs.push(slot.to_string());
            slot_inits.push(addr_init(slot.to_string()));
        }
        let vt_arr_ty = ast::Type::Array(
            Box::new(ast::QualType::new(slot_ty.clone())),
            ast::ArraySize::Const(slot_inits.len()),
        );
        prog.decls.push(weak_static_var(
            vt_sym,
            vt_arr_ty.clone(),
            ast::Expr::InitList {
                inits: slot_inits,
                span: dummy_span(),
                ty: vt_arr_ty,
            },
        ));
    }

    // 上面引用到的外部符号: 未被本 TU 定义的逐个补一条 weak 声明。
    rtti_refs.sort();
    rtti_refs.dedup();
    for sym in rtti_refs {
        if emitted_rtti.contains(&sym) || rtti_defs.contains(&sym) {
            continue;
        }
        emitted_rtti.insert(sym.clone());
        prog.decls.push(ast::Decl::Var(ast::VarDecl {
            name: ast::Ident {
                name: sym.clone(),
                span: dummy_span(),
            },
            ty: ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::UChar))),
            init: None,
            span: dummy_span(),
            is_extern: true,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: true,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: Vec::new(),
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: ast::QualifierFlags::NONE,
            addr_space: ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }));
    }

    // 兜底: `rodata` 里出现但尚未发射定义的 typeinfo 符号 (布局未登记的类)
    // 仍发成 weak **声明**: 多 TU 下可被其它 TU 的 weak 定义合并,
    // 不会引入 strong 引用导致 multiple definition / 无法解析。
    for sym in &output.rodata {
        if !(sym.starts_with("_ZTI") || sym.starts_with("_ZTS")) {
            continue;
        }
        if emitted_rtti.contains(sym.as_str()) {
            continue;
        }
        emitted_rtti.insert(sym.clone());
        prog.decls.push(ast::Decl::Var(ast::VarDecl {
            name: ast::Ident {
                name: sym.clone(),
                span: dummy_span(),
            },
            ty: ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::UChar))),
            init: None,
            span: dummy_span(),
            is_extern: true,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: true,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: Vec::new(),
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: ast::QualifierFlags::NONE,
            addr_space: ast::AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }));
    }

    // 发射外部函数符号声明（operator new/delete `_Znwm`/`_ZdlPv`、`__cxa_*`、
    // `dccpp_*` runtime glue 等）。这些名字**全部是函数**，必须发成函数**声明**。
    //
    // 历史实现发成 `extern unsigned char sym;` 的 `Decl::Var` 占位，后果是:
    //   * de-SSA 后 `Operand::FnAddr(n)` 变成 `Expr::Ident{n}`，而同名 `Decl::Var`
    //     使 C 前端把 callee 判为“函数指针变量”，生成
    //     `mov sym(%rip),%rax; call *%r11` 的 load + 间接调用 —— 读到的不是函数
    //     地址而是函数体前 8 字节，跳转即 SIGSEGV;
    //   * 目标文件里同时出现 `OBJECT UND` 与 `FUNC DEFINED` 同名符号，污染链接。
    //
    // 原型优先级: 符号表里已有的声明 (stdlib 头 `extern "C"` 原型 / 用户声明)
    //   → 查不到时用 `void* f(...)` 变参兜底原型 (x86-64 SysV 下整型/指针参数
    //   位置与返回值寄存器完全一致)。不按任何夹具/符号名特判。
    let emitted_funcs: HashSet<String> = output.functions.iter().map(|f| f.name.clone()).collect();
    for sym in &output.external_symbols {
        if emitted_funcs.contains(sym.as_str()) {
            // 本 TU 已经发射过同名函数，不重复声明
            continue;
        }
        prog.decls.push(build_extern_func_decl(sym, symbols));
    }
    let _ = hir; // 当前未直接读 (已通过 lower_ir 用过), 保留参数便于扩展

    // zero-cost EH 的 `DW.ref.<sym>` 间接槽。
    //
    // LSDA 类型表与 FDE 的 personality 字段都是 `DW_EH_PE_pcrel | DW_EH_PE_indirect`,
    // 即表项存的是**槽的地址**, 由槽再指向真正的 typeinfo / 函数。这既是 g++ 的
    // 默认形态 (让引用别的 DSO 里的 `std::bad_alloc` 等 typeinfo 能在链接期解析),
    // 也保证与 g++ 产物混合链接时同名 weak 槽合并到同一处。
    //
    // 形状用「单元素指针数组 + InitList」而不是 `void* p = &f;`: 前者与已经跑通的
    // vtable / `.init_array` 发射共用同一条实现路径, 产出的就是 `.quad <sym>` +
    // `R_X86_64_64`, 字节上与 g++ 的 `.quad` 完全一致。
    for slot in &output.eh_ref_slots {
        let Some(target) = slot.strip_prefix("DW.ref.") else {
            continue;
        };
        if target.is_empty() || emitted_rtti.contains(slot) {
            continue;
        }
        emitted_rtti.insert(slot.clone());
        let slot_ptr_ty = ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::UChar)));
        let inits = vec![addr_init(target.to_string())];
        let arr_ty = ast::Type::Array(
            Box::new(ast::QualType::new(slot_ptr_ty.clone())),
            ast::ArraySize::Const(1),
        );
        prog.decls.push(weak_static_var(
            slot,
            arr_ty.clone(),
            ast::Expr::InitList {
                inits,
                span: dummy_span(),
                ty: arr_ty,
            },
        ));
    }
    Ok(prog)
}

/// 与 lower_ir::lower_class_type 一致的字段展平顺序.
///
/// 展平规则本身不在此重算: 直接查询布局层 `ClassAbi::flatten_fields`
/// (含虚基共享子对象的静态偏移与 `__vb_` 句柄字段), 本函数只补类型。
fn collect_flat_struct_fields(
    cid: ClassId,
    abi: &ClassAbi,
    abi_map: &HashMap<ClassId, ClassAbi>,
    symbols: &[CxxSymbol],
) -> Result<Vec<ast::Field>, NativeError> {
    let mut out = Vec::new();
    for fl in abi.flatten_fields(abi_map) {
        let field_ty =
            lookup_field_type(fl.owner, &fl.name, symbols, abi_map).unwrap_or(ast::Type::Int);
        out.push(ast::Field {
            name: fl.name.clone(),
            ty: field_ty,
            offset: fl.offset as usize,
            // 位域随字段表一起发射: C 后端 `Type::layout_struct_with_pack` 会对这张表
            // **重算**偏移, 而它用的就是布局层同一份 `BitFieldCursor` —— 位宽在这里
            // 丢掉的话, 重算结果就与 `offsetof` 折出来的常量不一致 (成员读落错位置)。
            bit_width: fl.bit_width,
            bit_offset: fl.bit_offset,
            quals: ast::QualifierFlags::NONE,
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        });
    }
    let _ = cid;
    Ok(out)
}

/// 在符号表里查字段类型 (owner == cid, name == f.name).
fn lookup_field_type(
    cid: ClassId,
    name: &str,
    symbols: &[CxxSymbol],
    abi_map: &HashMap<ClassId, ClassAbi>,
) -> Option<ast::Type> {
    let owner_sym = cid.as_symbol();
    symbols
        .iter()
        .find(|s| s.owner == Some(owner_sym) && s.name == name)
        .and_then(|s| cxx_ty_to_ast_ty(&s.ty, abi_map))
}

/// CxxType -> ast::Type 的最小子集映射 (与 lower_ir::lower_type 保持一致).
/// 失败时返回 None, 让 fallback 兜底.
///
/// class 字段类型必须借助已算好的布局表 (`abi_map`) 才能降级成 `ast::Type::Struct`,
/// 否则 `lower_type` 会因查不到 ABI 而失败, 字段被静默退化成 `Int`。
fn cxx_ty_to_ast_ty(ty: &CxxType, abi_map: &HashMap<ClassId, ClassAbi>) -> Option<ast::Type> {
    // 复用 lower_ir 的 lower_type: 构造一个临时 lowerer 并注册全部类布局。
    let hir = HirTranslationUnit::default();
    let symbols: Vec<CxxSymbol> = Vec::new();
    let mut lowerer = IrLowerer::new(&hir, &symbols);
    for (cid, abi) in abi_map {
        lowerer.register_abi(*cid, abi.clone());
    }
    lowerer.lower_type(ty).ok()
}

// === FuncDecl 组装 ===

fn build_func_decl(
    func: &ssa::Function,
    member_fns: &HashSet<String>,
    fn_linkage: &HashMap<String, CxxLinkage>,
) -> Result<ast::Decl, NativeError> {
    let name = func.name.clone();
    let is_member = member_fns.contains(&name);
    let ret_ty = func.ret_ty.clone();

    // D175: **链接性 -> `st_bind`** —— 三个值与 ELF 绑定一对一
    // (`src/codegen/x86_64/elf/symbols.rs:87-95`: `is_static`→STB_LOCAL、
    // `is_weak`→STB_WEAK、否则 STB_GLOBAL), 所以这里只需要按 `CxxLinkage` 拆位,
    // 后端不需要任何额外判断。
    //
    // 表里没有 = 这个符号名不是 sema 登记的实体 (合成产物: 全局初始化函数、
    // 变体壳): 退回「成员函数必在类体内定义 => 隐式 inline => 模糊链接」, 与
    // 改动前的 `is_weak: is_member` 逐位一致, 因此本次改动不会挪动任何一条
    // 「sema 无从判断链接性」的产物的绑定。
    let linkage = fn_linkage.get(&name).copied().unwrap_or(if is_member {
        CxxLinkage::Vague
    } else {
        CxxLinkage::External
    });
    // WHY `is_inline` 保持 `false` 而只用 `is_weak`: `ast::FuncDecl.is_inline` 在
    // C 侧 carries C99/GNU89 的 **inline 语义** (影响「未使用则不发定义」等等),
    // 那是 C 前端自己的规则; C++ 的模糊链接已经由 sema 判完, 这里只表达「发成
    // weak 定义」这一件事。两个 ELF 写者都把 `is_weak`/`is_inline` 同样折成
    // STB_WEAK, 但 `rel_symbols.rs:345` 先判 `is_weak||is_inline` 再判 `is_static`,
    // 因此**内部链接必须两位都不置**才能拿到 STB_LOCAL —— 这不是笔误而是硬约束。
    let (f_is_static, f_is_weak) = match linkage {
        // 内部链接: 本 TU 私有。绝不能发成 weak/global —— 那会把 A 的调用接到
        // B 的实现上 (静默错值, 比链接失败更坏, 见 `CxxLinkage::Internal` 注释)。
        CxxLinkage::Internal => (true, false),
        // 模糊链接: 允许多 TU 各发一份相同定义, 链接器任选其一。
        CxxLinkage::Vague => (false, true),
        // 外部链接: 本 TU 唯一强定义。
        CxxLinkage::External => (false, false),
    };

    // SSA -> AST: 重建参数列表
    //
    // B3: C++ 前端用名为 `...` 的**伪形参**表达 C 风格变参
    // (`parse_param_list` 里 `params.push(("...".into(), Void))`)。它必须在这里
    // 翻成 `ast::FuncDecl.is_variadic`, 否则同时错两处:
    //   1. 后端序言不 spill rdi..r9 / xmm0..7 → reg save area 是空的,
    //      `va_arg` 从 gp_offset 读回 0 (整串变参全错);
    //   2. `variadic_named_gp` 把这个伪形参当成真参数, gp_offset 初值多算 8,
    //      连第一个变参的位置都偏一格。
    let mut params = Vec::new();
    let mut is_variadic = false;
    for p in &func.params {
        if p.base == "..." {
            is_variadic = true;
            continue;
        }
        params.push(ast::Param {
            ty: p.ty.clone(),
            name: Some(ast::Ident {
                name: p.base.clone(),
                span: dummy_span(),
            }),
            span: dummy_span(),
            quals: ast::QualifierFlags::NONE,
            vla_dim: None,
        });
    }

    // SSA -> AST: 函数体
    let body = ssa::rebuild_block(func);
    if std::env::var("DCC_DUMP_CPP_AST").is_ok() {
        eprintln!(
            "=== rebuilt {} ===\n{}\n--- AST ---\n{:?}",
            name,
            crate::ssa::dump_function(func),
            body
        );
    }

    // ast::FuncDecl 没有 Default, 需逐字段构造.
    // Stage 3 仅生成最小必要字段; 其他属性使用默认值.
    let func_decl = ast::FuncDecl {
        ret_ty,
        name: ast::Ident {
            name,
            span: dummy_span(),
        },
        params,
        body: Some(body),
        span: dummy_span(),
        is_extern: false,
        is_static: f_is_static,
        section: None,
        alignment: None,
        // D175: 见上面 `linkage` 的三条映射 (模糊链接 => weak 定义)。
        is_weak: f_is_weak,
        visibility: None,
        is_unused: false,
        is_cold: func.is_cold,
        is_hot: func.is_hot,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_variadic,
        is_constructor: false,
        is_destructor: false,
        alias_name: None,
        is_nested: false,
        upvars: Vec::new(),
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: Vec::new(),
        target_clones: Vec::new(),
        returns_nonnull: false,
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: true,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: func.is_noreturn,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    };
    Ok(ast::Decl::Func(func_decl))
}

fn dummy_span() -> Span {
    Span::point("<native>", 1, 1)
}

/// 发射一个 weak 定义的全局静态对象 (vtable / typeinfo / 名字字符串)。
///
/// Itanium ABI 把 vtable / typeinfo 作为 COMDAT(weak) 对象发射: 多个 TU
/// 包含同一类定义时链接器只保留一份, 不会 multiple definition。
fn weak_static_var(name: &str, ty: ast::Type, init: ast::Expr) -> ast::Decl {
    ast::Decl::Var(ast::VarDecl {
        name: ast::Ident {
            name: name.to_string(),
            span: dummy_span(),
        },
        ty,
        init: Some(init),
        span: dummy_span(),
        is_extern: false,
        is_static: false,
        section: None,
        alignment: Some(8),
        is_weak: true,
        visibility: None,
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: Vec::new(),
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: ast::QualifierFlags::NONE,
        addr_space: ast::AddrSpace::None,
        tls_model: None,
        asm_label: None,
    })
}

/// D192: 把链接期初值里的 `sizeof` / `offsetof` 折成常量所需的**布局上下文**。
///
/// WHY 需要它: 类尺寸与字段偏移只存在于布局层 (`ClassAbi`), 而布局要等
/// `build_class_abis` 算完才存在 —— parse 期连 `struct S` 有多大都不知道, 所以
/// `cpp_const_eval` 的 sizeof 表对 class 只能返回 `None`。后果是 libcpp 收敛与
/// `scripts/cpp_abi_layout_gcc_diff.sh` 整张对拍表都需要的
/// `const unsigned long LP[] = { sizeof(cpp_options), offsetof(cpp_options, cplusplus), ... };`
/// 在 `cpp_static_initializer` 里折不出来, 被调用方按「不可链接期表示」拒收
/// (`native.rs` 静态对象循环, 见那里的 fail-loud 注释)。
///
/// 本结构**只做名字→类型**这一件事: 尺寸与偏移一律转交
/// [`IrLowerer::size_of_cxx_type`] / [`IrLowerer::offset_of_class_member`] ——
/// 那正是运行期 `sizeof` (`HirExprKind::SizeOf`) 与 `&obj.f` 成员寻址共用的同一条
/// 算式, 于是「初值里写的偏移」与「代码里读的偏移」不可能各算一份而漂移。在这里
/// 再写一份布局数学, 就是静默错偏移的诞生地。
struct StaticInitLayout<'a> {
    /// 借真源用: 注册了本 TU 全部 `ClassAbi` 与符号表的 lowerer。
    /// `build_program` 里只建**一份** (尺寸/偏移查询按 class 数量摊销)。
    lowerer: IrLowerer<'a>,
}

impl<'a> StaticInitLayout<'a> {
    fn new(
        abi_map: &HashMap<ClassId, ClassAbi>,
        hir: &'a HirTranslationUnit,
        symbols: &'a [CxxSymbol],
    ) -> Self {
        let mut lowerer = IrLowerer::new(hir, symbols);
        for (cid, abi) in abi_map {
            lowerer.register_abi(*cid, abi.clone());
        }
        Self { lowerer }
    }

    /// `sizeof` 的两种实参形态 ([expr.sizeof]/1: 结果是字节数, 类型为 `size_t`)。
    fn sizeof_value(&self, arg: &crate::cpp::parser::SizeofArg) -> Option<i128> {
        use crate::cpp::parser::SizeofArg as S;
        match arg {
            S::Type(t) => self.size_of_mangle(t),
            S::Expr(e) => self.size_of_expr(e),
            // `sizeof...(pack)` 由模板单态化替成字面量; 走到这里说明包大小未知,
            // 折成任何数字都是猜。
            S::Pack(_) => None,
        }
    }

    /// `offsetof(T, f)` ([cmacro]/4)。结果类型 `size_t` 由 sema 决定, 这里只给值。
    ///
    /// `f` 是**基类**字段时也正确: `ClassAbi::flatten_fields` 的展平表里就带着
    /// 继承来的字段 (与 `&o.f` 的寻址同一张表); `T` 是 typedef 别名时由
    /// [`Self::ty_of_name`] 展开到真实的 `CxxType::Class`。
    fn offset_of(&self, ty: &MangleType, member: &str) -> Option<i128> {
        let cxx = self.class_ty_of_mangle(ty)?;
        self.lowerer
            .offset_of_class_member(&cxx, member)
            .ok()
            .map(i128::from)
    }

    /// 聚合类型位置的 MangleType → CxxType (class / union / typedef 别名 / 模板实例)。
    ///
    /// `Template` 的候选顺序与 sema `convert_type` 的同名臂一致: 实例化名优先,
    /// 再退裸名 (替身头里手写的实例结构体走后者)。其余形态 (`TplMember` 的依赖
    /// 成员别名、`Auto`/`DecltypeAuto` 占位) 在本阶段没有可靠展开路径 → `None`,
    /// 由调用方保持显式报错。
    fn class_ty_of_mangle(&self, ty: &MangleType) -> Option<CxxType> {
        match ty {
            MangleType::Class(name) => self.ty_of_name(name),
            MangleType::Template { name, args } => self
                .ty_of_name(&instantiated_class_name(name, args))
                .or_else(|| self.ty_of_name(name)),
            _ => None,
        }
    }

    /// 类型名 → 可求尺寸的 `CxxType`。
    ///
    /// 名字规则**不在这里重写**: 走 sema 的类型符号解析
    /// ([`Sema::resolve_type_symbol_by_name`], Class / TypeAlias / Enum 三 kind,
    /// 限定名按末段回查) —— 运行期代码里的 `sizeof(S)` 与 `&s.f` 用的就是它,
    /// 两处各查一份的话, 同名不同类型时初值会算到**另一个**类身上。
    /// 另外剥掉 parser 为 legacy C 输出塑进类名的 elaborated-type-specifier 前缀
    /// (`sizeof(struct S)` → `S`, [dcl.type.elab], 与 sema `convert_type` 同处理)。
    fn ty_of_name(&self, name: &str) -> Option<CxxType> {
        let bare = crate::cpp::sema::elaborated_tag_name(name).unwrap_or(name);
        Sema::resolve_type_symbol_by_name(self.lowerer.symbols, bare)
    }

    /// `sizeof(T)`: 结构 (标量宽度 / 指针 / 数组 `元素 × 边界`) 用 parse 期同一张
    /// 表, 只是把表里 `_ => None` 那一格交给布局层 ([`cpp_const_eval::sizeof_mangle_type_with`]
    /// 的 `complete` 回调), 于是两个语境的能力面**只有一处定义**, 不会各写一份
    /// 宽度而漂移。
    fn size_of_mangle(&self, ty: &MangleType) -> Option<i128> {
        // 不完整类型没有 sizeof ([basic.types])。未定边界数组在 `lower_type` 里按
        // C 的退化规则变成指针 (8 字节), 折成 8 就是把非法程序静默算错; 闸门与
        // parse 期折叠共用同一个 `CppParser::array_bounds_known`。
        if !crate::cpp::parser::CppParser::array_bounds_known(ty) {
            return None;
        }
        crate::cpp::cpp_const_eval::sizeof_mangle_type_with(ty, &mut |t| {
            self.class_ty_of_mangle(t)
                .and_then(|c| self.cxx_ty_size(&c))
        })
    }

    /// `sizeof e` / `sizeof (e)` —— 只覆盖操作数类型能从符号表**唯一**解析的形态:
    /// 具名全局对象、限定名、下标、解引用、成员访问。其余 (函数调用结果、依赖模板
    /// 参数的表达式) 拿不到类型, 返回 `None` 交调用方显式报错。
    fn size_of_expr(&self, e: &CppExpr) -> Option<i128> {
        self.cxx_ty_size(&self.expr_cxx_ty(e)?)
    }

    fn expr_cxx_ty(&self, e: &CppExpr) -> Option<CxxType> {
        use crate::cpp::parser::{BinOpKind as B, UnaryOpKind as U};
        match e {
            // 歧义策略沿用 `resolve_global_var`: 多个不同链接名的同名变量 → 不折。
            CppExpr::Ident(n) | CppExpr::QualifiedAccess(_, n) => {
                resolve_global_var(self.lowerer.symbols, n).map(|s| s.ty.clone())
            },
            CppExpr::Member(base, field) | CppExpr::PtrMember(base, field) => {
                let base_ty = self.expr_cxx_ty(base)?;
                self.lowerer.member_cxx_type(&base_ty, field)
            },
            CppExpr::BinOp(B::Index, base, _) => {
                element_or_pointee(self.expr_cxx_ty(base)?)
            },
            CppExpr::MultiIndex(base, idxs) => {
                let mut ty = self.expr_cxx_ty(base)?;
                for _ in 0..idxs.len() {
                    ty = element_or_pointee(ty)?;
                }
                Some(ty)
            },
            CppExpr::UnaryOp(U::Deref, p) => element_or_pointee(self.expr_cxx_ty(p)?),
            // 括号/转换不改变类型 ([expr.prim.paren] / 常量转换)。
            CppExpr::Cast(_, inner) | CppExpr::StaticCast { expr: inner, .. } => {
                self.expr_cxx_ty(inner)
            },
            _ => None,
        }
    }

    /// 一个**完整对象类型**的字节数。
    fn cxx_ty_size(&self, ty: &CxxType) -> Option<i128> {
        if cxx_ty_has_unknown_bound(ty) {
            return None;
        }
        self.lowerer.size_of_cxx_type(ty).ok().map(i128::from)
    }
}

/// 类型是否含**未定边界的数组**层 ([basic.types]: 不完整数组没有大小)。
/// `sizeof` 的两侧语境 (parse 期用 MangleType、链接期用 CxxType) 各自守这一条,
/// 因为同一事实到这两个类型表示上是两种形状 (parser 用 `n == 0` 编码, 符号表用
/// `Array(_, None)`), 但都不允许把它折成 `0` 或退化后的指针宽度。
fn cxx_ty_has_unknown_bound(ty: &CxxType) -> bool {
    match ty {
        CxxType::Array(_, None) => true,
        CxxType::Array(inner, Some(_)) => cxx_ty_has_unknown_bound(inner),
        _ => false,
    }
}

/// `a[i]` / `*p` 的**元素或所指**类型 ([expr.sub] / [expr.unary.op])。
fn element_or_pointee(ty: CxxType) -> Option<CxxType> {
    match ty {
        CxxType::Array(inner, _) | CxxType::Complex(inner) => Some(*inner),
        CxxType::Pointer { to, .. }
        | CxxType::LValueRef { to, .. }
        | CxxType::RValueRef { to, .. } => Some(*to),
        _ => None,
    }
}

/// M54/D36: 把一个初始化式表达式折成链接期**整型常量** (`i128`)。
///
/// 与 `cpp_static_initializer` 的标量分支同构, 但只求整数值（不附 `ty`）,
/// 供算术两侧递归求值。覆盖: 整字面量、到非-class 标量别名的函数式 cast
/// `location_t(x)`、常量转换 `Cast`/`StaticCast`、一元负、整数二元算术（见
/// `apply_const_binop`）、D192 的 `sizeof` / `offsetof`（见 [`StaticInitLayout`]）。
/// 其余（真函数调用/成员访问/数组下标）返回 `None`。
fn const_init_int(e: &CppExpr, symbols: &[CxxSymbol], layout: &StaticInitLayout) -> Option<i128> {
    match e {
        CppExpr::IntLit(v) => Some(*v as i128),
        // D192: `sizeof(S) - 1` / `(unsigned long)sizeof(S) << 3` 这类**算术里**
        // 的 sizeof: 折叠能力必须与顶层初值一致, 否则同一个形状在 `InitList` 的
        // 一项里能折、嵌进 `BinOp` 就判「不可表示」(两个语境能力不一致是本族的
        // 典型形状)。
        CppExpr::Sizeof(arg) => layout.sizeof_value(arg),
        CppExpr::Offsetof { ty, member } => layout.offset_of(ty, member),
        CppExpr::Cast(_, inner) | CppExpr::StaticCast { expr: inner, .. } => {
            const_init_int(inner, symbols, layout)
        },
        // 到非-class 标量类型的 typedef 别名 (`typedef uint64_t location_t;`) 的
        // 函数式 cast: 剥掉 cast 折内层（与 `cpp_static_initializer` 的 Call 臂同源）。
        CppExpr::Call(callee, args) if args.len() == 1 => {
            if let CppExpr::Ident(name) = callee.as_ref() {
                let scalar_alias = symbols.iter().any(|s| {
                    s.name == *name
                        && matches!(s.kind, CxxSymbolKind::TypeAlias)
                        && !matches!(s.ty, CxxType::Class(_))
                });
                if scalar_alias {
                    return const_init_int(&args[0], symbols, layout);
                }
            }
            None
        },
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Neg, inner) => {
            Some(-const_init_int(inner, symbols, layout)?)
        },
        CppExpr::BinOp(op, l, r) => {
            let lv = const_init_int(l, symbols, layout)?;
            let rv = const_init_int(r, symbols, layout)?;
            apply_const_binop(*op, lv, rv)
        },
        _ => None,
    }
}

/// 对两个链接期整型常量施加算术/位运算。移位量限 [0,128)。非算术类
/// (比较/逻辑/赋值/下标) 一律返回 `None`。用 wrapping 语义避免常量溢出 panic。
fn apply_const_binop(op: crate::cpp::parser::BinOpKind, l: i128, r: i128) -> Option<i128> {
    use crate::cpp::parser::BinOpKind as B;
    Some(match op {
        B::Add => l.wrapping_add(r),
        B::Sub => l.wrapping_sub(r),
        B::Mul => l.wrapping_mul(r),
        B::Div => {
            if r == 0 {
                return None;
            }
            l.wrapping_div(r)
        },
        B::Mod => {
            if r == 0 {
                return None;
            }
            l.wrapping_rem(r)
        },
        B::Shl => {
            if r < 0 || r >= 128 {
                return None;
            }
            l.wrapping_shl(r as u32)
        },
        B::Shr => {
            if r < 0 || r >= 128 {
                return None;
            }
            l.wrapping_shr(r as u32)
        },
        B::And => l & r,
        B::Or => l | r,
        B::Xor => l ^ r,
        _ => return None,
    })
}

/// M54: 把一条全局变量的 C++ 初始化式转成 C 后端可接受的**静态初始化器**。
///
/// 只覆盖**链接期可表示**的常量形态：整/浮点/字符串字面量、`&具名全局对象`、
/// `&arr[k]` / `arr + k`、数组名到指针的衰减、大括号聚合初值（数组/结构体逐元素
/// 递归）。parser 已把 constexpr 函数调用等常量表达式折成字面量，因此这里不再做
/// 求值 —— 折不成的形态一律返回 `None`，调用方保持零初始化（不猜值）。
/// 动态初始化（需 `.init_array`）与类构造器调用仍属未建模项。
fn cpp_static_initializer(
    e: &CppExpr,
    ty: &ast::Type,
    symbols: &[CxxSymbol],
    layout: &StaticInitLayout,
) -> Option<ast::Expr> {
    let span = dummy_span();
    match e {
        CppExpr::IntLit(v) => Some(ast::Expr::Int {
            v: *v as i128,
            span,
            ty: ty.clone(),
        }),
        // D192: `sizeof(T)` / `offsetof(T, f)` 折成链接期整数常量 ([expr.sizeof],
        // [cmacro]/4)。为什么必须在**这里**折而不是在 parse 期: 类尺寸与字段偏移
        // 只存在于布局层 (`ClassAbi`), 而布局要到 `build_class_abis` 才算得出来,
        // parse 期连 `struct S` 有多大都不知道 (见 `cpp_const_eval::
        // sizeof_mangle_type_with` 的 `complete` 回调)。libcpp 的
        // `const unsigned long LP[] = { sizeof(cpp_options), ... }` 与
        // `scripts/cpp_abi_layout_gcc_diff.sh` 的整张表都卡在这两个臂上。
        // 折不动的形态 (依赖类型 / 名字有歧义 / 不完整类型) 保持 `None`, 由调用方
        // 报「不可链接期表示」—— 绝不退化成零初始化。
        CppExpr::Sizeof(arg) => Some(ast::Expr::Int {
            v: layout.sizeof_value(arg)?,
            span,
            ty: ty.clone(),
        }),
        CppExpr::Offsetof { ty: agg, member } => Some(ast::Expr::Int {
            v: layout.offset_of(agg, member)?,
            span,
            ty: ty.clone(),
        }),
        CppExpr::FloatLit(text) => {
            let fc = parse_float_initializer(text, ty)?;
            Some(ast::Expr::Float {
                c: fc,
                span,
                ty: ty.clone(),
            })
        },
        CppExpr::StrLit(s) => Some(string_literal_init_expr(std::slice::from_ref(s))),
        // 相邻字符串字面量拼接 (`const char *s = "a" "b";`) 与单个字面量同义。
        CppExpr::StrConcat(parts) => Some(string_literal_init_expr(parts)),
        CppExpr::InitList(items) | CppExpr::TypedInitList { elems: items, .. } => {
            let mut inits = Vec::with_capacity(items.len());
            for (i, it) in items.iter().enumerate() {
                let elem_ty = aggregate_element_ty(ty, i).unwrap_or(ast::Type::Int);
                inits.push(ast::InitItem::Expr(cpp_static_initializer(it, &elem_ty, symbols, layout)?));
            }
            Some(ast::Expr::InitList {
                inits,
                span,
                ty: ty.clone(),
            })
        },
        CppExpr::AddrOf(inner) => static_addr_initializer(inner, ty, symbols),
        // 初值上的常量转换：去掉 cast 节点后形状不变（宽度由对象类型决定），
        // 因此可逐层剥开。其余形态（函数调用 / 成员访问 …）不建模。
        CppExpr::Cast(_, inner) | CppExpr::StaticCast { expr: inner, .. } => {
            cpp_static_initializer(inner, ty, symbols, layout)
        },
        // [expr.type.conv]/2 函数式 cast 的静态初值形态: 剥掉 cast 后
        // 折 inner。callee 必须是一个**到非-class 型**的 TypeAlias
        // (`typedef uint64_t location_t;` 等), 且只有一个实参。
        // libcpp 里 `location_t LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES
        // = location_t(1342177280)<<31;` 卡在此形态。
        // class 名不折 (临时量构造需运行期), 函数名不折 (真动态初始化)。
        CppExpr::Call(callee, args) if args.len() == 1 => {
            if let CppExpr::Ident(name) = callee.as_ref() {
                let scalar_alias = symbols.iter().any(|s| {
                    s.name == *name
                        && matches!(s.kind, CxxSymbolKind::TypeAlias)
                        && !matches!(s.ty, CxxType::Class(_))
                });
                if scalar_alias {
                    return cpp_static_initializer(&args[0], ty, symbols, layout);
                }
            }
            None
        },
        // M54/D36: 常量整数算术 (`location_t(0x50000000) << 31` 等)。纯字面量算术
        // parser 已折成 `IntLit`；但只要某一操作数是**函数式 cast** `location_t(...)`
        // (Call)，parser 无法把整个算术折成字面量, 于是 `<< 31` 以
        // `BinOp(Shl, Call, IntLit)` 形态送到这里。两侧各经 `const_init_int` 折成
        // 整数后按运算符求值, 结果作为 `ast::Expr::Int` 链接期常量初值。
        // 排除 Add：指针算术 `arr + k` 由下面专门分支先占（guard 失败则跳到它）。
        CppExpr::BinOp(op, l, r) if !matches!(*op, crate::cpp::parser::BinOpKind::Add) => {
            let lv = const_init_int(l, symbols, layout)?;
            let rv = const_init_int(r, symbols, layout)?;
            let v = apply_const_binop(*op, lv, rv)?;
            Some(ast::Expr::Int {
                v,
                span,
                ty: ty.clone(),
            })
        },
        // M54: 数组名衰减成指针 (`int *q = garr;`) —— 词法上初值只是一个 `Ident`,
        // 能不能当地址用取决于被引用对象是不是**数组**：标量对象的“值”不是链接期
        // 常量, 必须落到调用方的不支持路径 (绝不静默零初始化)。
        // D62: 函数名同样在这个 `Ident` 位置衰减成**函数指针**
        // (`{ do_define, ... }` 的 handler 槽), 与数组衰减同属链接期可重定位地址。
        CppExpr::Ident(name) => {
            if named_object_is_array(name, symbols) {
                static_addr_from_base(name, 0, ty, symbols)
            } else {
                function_addr_initializer(name, ty, symbols)
            }
        },
        // M54: 指针常量算术 (`int *r = garr + 2;` / `arr + 2` / `2 + arr`)，偏移以
        // 元素为单位, 折成 `arr + 常量` 的地址初值交回 `static_addr_from_base`。
        CppExpr::BinOp(crate::cpp::parser::BinOpKind::Add, l, r) => {
            let (base, off) = match (l.as_ref(), r.as_ref()) {
                (CppExpr::Ident(n), CppExpr::IntLit(k)) => (n.as_str(), *k),
                (CppExpr::IntLit(k), CppExpr::Ident(n)) => (n.as_str(), *k),
                // 非「数组名 + 常量」形态: 尝试作整数常量加法（如
                // `(location_t(1)<<16) + (location_t(2)<<8)`），两侧各折成整数后相加。
                _ => {
                    let lv = const_init_int(l, symbols, layout)?;
                    let rv = const_init_int(r, symbols, layout)?;
                    let v = apply_const_binop(crate::cpp::parser::BinOpKind::Add, lv, rv)?;
                    return Some(ast::Expr::Int {
                        v,
                        span,
                        ty: ty.clone(),
                    });
                },
            };
            if !named_object_is_array(base, symbols) {
                return None;
            }
            static_addr_from_base(base, off, ty, symbols)
        },
        // M54: 负浮点常量 (`double nd = -2.25;`) —— 词法上的 `FloatLit` 不带
        // 符号, `-2.25` 是 `UnaryOp(Neg, FloatLit)`, 整型那一侧由 parser 的常量
        // 折叠处理, 浮点这一侧只能在这里折进常数位模式; 不接就整个初值判为
        // 不可表示 (宁可报错也绝不静默归零)。
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Neg, inner) => {
            let fc = match inner.as_ref() {
                CppExpr::FloatLit(text) => parse_float_initializer(text, ty)?,
                _ => return None,
            };
            let negated = match fc {
                ast::FloatConst::F32(v) => ast::FloatConst::F32(-v),
                ast::FloatConst::F64(v) => ast::FloatConst::F64(-v),
                ast::FloatConst::LongDouble(b) => {
                    ast::FloatConst::LongDouble(crate::float80::negate(b))
                },
            };
            Some(ast::Expr::Float {
                c: negated,
                span,
                ty: ty.clone(),
            })
        },
        _ => None,
    }
}

/// 把**一个或多个**（拼接的）字符串字面量源文本解码成带 `\0` 的初值字节，
/// 并包成 `Expr::String`。
///
/// `StrLit` 存的是**已去引号、未解转义**的源文本；静态初值要的是真实字节
/// （与 C 前端一致，末尾补 `\0`）。指针初值与数组初值共用这一份字节真源。
fn string_literal_init_expr(parts: &[String]) -> ast::Expr {
    let span = dummy_span();
    let mut data = Vec::new();
    for p in parts {
        data.extend_from_slice(&crate::cpp::const_text::decode_string_escapes(p));
    }
    data.push(0);
    ast::Expr::String {
        data,
        span,
        ty: ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::Char))),
    }
}

/// `&<基对象>` 形态的静态地址初值：`&x` / `&arr[k]` / `&*p`。
///
/// 与顶层的数组衰减分支共用同一份“基对象 + 元素偏移”发射逻辑（偏移以**元素**
/// 为单位，链接期由 `R_X86_64_64` 的 addend 承担字节偏移）。
fn static_addr_initializer(
    inner: &CppExpr,
    ty: &ast::Type,
    symbols: &[CxxSymbol],
) -> Option<ast::Expr> {
    match inner {
        // `&x` / `&arr`: 任意变量取址 (标量也可, 与数组衰减不同)。
        // D62: `&func` 与裸函数名 `func` 同值, 都衰减成函数指针 —— 变量解析
        // 拿不到时退到函数解析 (发射名走 `symbol_link_name` 真源)。
        CppExpr::Ident(name) => match static_addr_from_base(name, 0, ty, symbols) {
            Some(e) => Some(e),
            None => function_addr_initializer(name, ty, symbols),
        },
        // `&arr[k]`：下标只接常量偏移，否则不是链接期可表示量。
        CppExpr::BinOp(crate::cpp::parser::BinOpKind::Index, base, idx) => {
            let (CppExpr::Ident(name), CppExpr::IntLit(k)) = (base.as_ref(), idx.as_ref()) else {
                return None;
            };
            static_addr_from_base(name, *k, ty, symbols)
        },
        // `&*p` 与 `p` 同值（p 本身必须是链接期地址，否则不接）。
        CppExpr::UnaryOp(crate::cpp::parser::UnaryOpKind::Deref, sub) => {
            static_addr_initializer(sub, ty, symbols)
        },
        _ => None,
    }
}

/// 以具名对象 `base` 为基、向后偏移 `off` 个元素，发射 `Expr::AddrOf` 初值。
///
/// 目标类型 `ty` 必须是指针（初值类型就是指针），其指向类型当作元素宽度真源：
/// `ast::Type::Ptr(elem)` -> `&base[off]` 的字节偏移 = `off * sizeof(elem)`。
fn static_addr_from_base(
    base: &str,
    off: i64,
    ty: &ast::Type,
    symbols: &[CxxSymbol],
) -> Option<ast::Expr> {
    let span = dummy_span();
    let link = global_variable_link_name(symbols, base)?;
    let pointee = match ty {
        ast::Type::Ptr(q) => q.base.clone(),
        _ => ast::Type::Void,
    };
    let ident = ast::Expr::Ident {
        name: ast::Ident {
            name: link,
            span: span.clone(),
        },
        span: span.clone(),
        ty: pointee.clone(),
    };
    let addressed = if off == 0 {
        ident
    } else {
        ast::Expr::Index {
            arr: Box::new(ident),
            idx: Box::new(ast::Expr::Int {
                v: i128::from(off),
                span: span.clone(),
                ty: ast::Type::Int,
            }),
            span: span.clone(),
            ty: pointee,
        }
    };
    Some(ast::Expr::AddrOf {
        e: Box::new(addressed),
        span,
        ty: ty.clone(),
    })
}

/// 名字引用的全局对象是否数组类型（数组名在初值里衰减为首元素地址）。
///
/// 解析规则与链接名取值共用 [`resolve_global_var`] 这一份真源：先按名字定位到
/// **唯一**符号，再看它的类型，避免拿另一个命名空间里同名对象的数组性来配本
/// 作用域对象的地址。
fn named_object_is_array(name: &str, symbols: &[CxxSymbol]) -> bool {
    matches!(resolve_global_var(symbols, name), Some(s) if matches!(s.ty, CxxType::Array(..)))
}

/// D62: 函数名在初值语境衰减成函数指针 (`{ do_define, ... }` 的 handler 槽)。
///
/// 发射名走 [`symbol_link_name`] 这一份真源, 与函数定义/调用侧完全一致
/// (文件作用域自由函数无重载对手时就是源名 `do_define`, 有对手时带签名后缀);
/// 本函数不自立第二套命名规则。形态与 `.init_array` 条目同源: `Expr::AddrOf` 一个
/// 以发射链接名为 `Ident` 的函数, 链接期落 `R_X86_64_64` 重定位。
fn function_addr_initializer(
    name: &str,
    ty: &ast::Type,
    symbols: &[CxxSymbol],
) -> Option<ast::Expr> {
    let sym = resolve_global_fn(symbols, name)?;
    let link = symbol_link_name(symbols, sym);
    let span = dummy_span();
    Some(ast::Expr::AddrOf {
        e: Box::new(ast::Expr::Ident {
            name: ast::Ident {
                name: link,
                span: span.clone(),
            },
            span: span.clone(),
            ty: ty.clone(),
        }),
        span,
        ty: ty.clone(),
    })
}

/// 按源名解析出**唯一**的全局函数符号 (D62: 函数指针静态初值用)。
///
/// 与 [`resolve_global_var`] 同源: 先按名字定位到唯一 `Function` 符号, 发射名
/// 交 [`symbol_link_name`] (真源), 本函数不复刻命名规则。多个**不同发射名**的同名
/// 重载视为歧义 -> `None` (不知道取哪一个函数地址, 绝不随便挑一个)。
fn resolve_global_fn<'a>(symbols: &'a [CxxSymbol], name: &str) -> Option<&'a CxxSymbol> {
    let mut cands = symbols
        .iter()
        .filter(|s| matches!(s.kind, CxxSymbolKind::Function) && s.name == name);
    let first = cands.next()?;
    if cands.any(|s| symbol_link_name(symbols, s) != symbol_link_name(symbols, first)) {
        return None;
    }
    Some(first)
}

/// 聚合类型（`ty` 是数组/结构体/联合体）的第 `i` 个位置元素类型。
fn aggregate_element_ty(ty: &ast::Type, i: usize) -> Option<ast::Type> {
    match ty {
        ast::Type::Array(elem, _) => Some(elem.base.clone()),
        ast::Type::Struct(_, fields, _, _) | ast::Type::Union(_, fields, _, _) => {
            fields.get(i).map(|f| f.ty.clone())
        },
        _ => Some(ty.clone()),
    }
}

/// 静态初始化里的浮点字面量文本 -> `FloatConst`。
///
/// 解析失败一律返回 `None`（不发初值），绝不拿 `0.0` 当成真值。
///
/// 解码规则**不在这里复制** —— 十进制 / 十六进制 ([lex.fcon]) / `'` 数字分隔符 / 类型
/// 后缀均走 [`crate::cpp::const_text::float_literal_value`] 真源。旧实现在这里自己判
/// `0x` 前缀再 `parse::<f64>()`, 于是 `1'000.25` 这类**合法**文本在全局初值上解不出 →
/// 报 “not representable at link time”, 而同一字面量在局部语境算得对（两个语境能力
/// 不一致是本族的典型形状）。`long double` 必须拿原始文本走 80 位直接舍入, 不经
/// f64 中转 (否则丢尾数)。
fn parse_float_initializer(text: &str, ty: &ast::Type) -> Option<ast::FloatConst> {
    // 旧实现容忍整数后缀 u/U 出现在浮点文本上 (不是 [lex.fcon] 的合法后缀), 保留这份
    // 宽容以免改动解锁面; 标准后缀 f/F/l/L 由真源自行剥除。
    let trimmed = text.trim_end_matches(['u', 'U']);
    match ty {
        ast::Type::Float => {
            crate::cpp::const_text::float_literal_value_f32(trimmed).map(ast::FloatConst::F32)
        },
        // 80 位 `long double` 的全局初值: 必须发 `FloatConst::LongDouble`, 否则
        // 一个 16 字节的存储栌里只写了 8 字节的 double 位模式, 读回来是 0/nan
        // (实测 `long double g_ld = 1.5L;` 打印 0.000000 / g++ 1.500000)。
        ast::Type::LongDouble => crate::float80::from_decimal(trimmed)
            .map(ast::FloatConst::LongDouble)
            .or_else(|| {
                crate::cpp::const_text::float_literal_value(trimmed)
                    .map(|v| ast::FloatConst::LongDouble(crate::float80::from_f64(v)))
            }),
        _ => crate::cpp::const_text::float_literal_value(trimmed).map(ast::FloatConst::F64),
    }
}

/// 按源名（`ga` / 命名空间变量的末段名）解析出**唯一**的全局变量符号。
///
/// 链接名规则的真源仍是 sema 的 `compute_linkage_name`（命名空间变量是 `ns_a`），
/// 本函数只**读**符号表结果，不再复刻那份前缀拼接 —— 避免第二套命名规则。
/// 名字在多个命名空间里重叠时视为歧义，返回 `None`。名字解析与类型判定必须
/// 共用这一份真源，否则 `int *p = arr;` 可能拿**另一个**同名对象的地址。
fn resolve_global_var<'a>(symbols: &'a [CxxSymbol], name: &str) -> Option<&'a CxxSymbol> {
    let is_var = |s: &CxxSymbol| matches!(s.kind, CxxSymbolKind::Variable);
    // 链接名本身就等于所写名字（文件作用域变量）时直接命中。
    if let Some(s) = symbols
        .iter()
        .find(|s| is_var(s) && s.linkage_name.as_deref() == Some(name))
    {
        return Some(s);
    }
    let mut cands = symbols.iter().filter(|s| is_var(s) && s.name == name);
    let first = cands.next()?;
    // 多个不同链接名的同名变量：不知道指哪一个 -> 不折叠。
    if cands.any(|s| s.linkage_name != first.linkage_name) {
        return None;
    }
    Some(first)
}

/// 按源名取其**发射用链接名**（[`resolve_global_var`] 的薄封装）。
fn global_variable_link_name(symbols: &[CxxSymbol], name: &str) -> Option<String> {
    resolve_global_var(symbols, name)?.linkage_name.clone()
}

/// 外部函数声明参数的“ABI 安全”类型映射。
///
/// 指针/引用/数组/类类型统一按 `void*` 声明: 在 x86-64 SysV 下它们与整型参数
/// 一样走 GP 寄存器，宽度相同，因此既不改变调用序列，也不依赖尚未注册的类 ABI
/// (避开 `cxx_ty_to_ast_ty` 对 Class 类型会失败的问题)。
fn extern_param_ast_type(ty: &CxxType) -> ast::Type {
    match ty {
        CxxType::Bool => ast::Type::Bool,
        CxxType::Integer { bits, signed } => match (bits, signed) {
            (8, true) => ast::Type::SChar,
            (8, false) => ast::Type::UChar,
            (16, true) => ast::Type::Short,
            (16, false) => ast::Type::UShort,
            (32, true) => ast::Type::Int,
            (32, false) => ast::Type::UInt,
            (64, true) => ast::Type::Long,
            (64, false) => ast::Type::ULong,
            _ => ast::Type::Long,
        },
        CxxType::Float { bits: 32 } => ast::Type::Float,
        CxxType::Float { .. } => ast::Type::Double,
        _ => ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::Void))),
    }
}

/// `ast::FuncDecl` 未派生 `Default`, 提供一份全中性值的模板给函数声明使用
/// (字段展开走 functional update, 避免重复 60 行字面量)。
fn blank_func_decl() -> ast::FuncDecl {
    ast::FuncDecl {
        ret_ty: ast::Type::Void,
        name: ast::Ident {
            name: String::new(),
            span: dummy_span(),
        },
        params: Vec::new(),
        body: None,
        span: dummy_span(),
        is_extern: true,
        is_static: false,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        is_cold: false,
        is_hot: false,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_variadic: false,
        is_constructor: false,
        is_destructor: false,
        alias_name: None,
        is_nested: false,
        upvars: Vec::new(),
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: Vec::new(),
        target_clones: Vec::new(),
        returns_nonnull: false,
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: true,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    }
}

/// 为一个外部符号构造 C 链接的**函数声明** (`body: None`)。
///
/// 原型从符号表 (单一真源) 取；取不到时用 `void* f(...)` 变参兜底原型，
/// 保证 callee 被识别为函数而得到直接 `call`，而不是函数指针间接调用。
fn build_extern_func_decl(name: &str, symbols: &[CxxSymbol]) -> ast::Decl {
    use crate::cpp::builtins::{self, BuiltinTy};

    // 1) 符号表里的显式声明 (stdlib 头 extern "C" 原型 / 用户声明 / 内置表)
    //    成员函数名在符号表里是裸方法名, 链接名是 `<Class>_<method>`:
    //    两侧都要能命中, 否则外部成员函数声明会退化成 `void* f(...)`。
    let proto = symbols.iter().find(|s| {
        matches!(
            s.kind,
            CxxSymbolKind::Function | CxxSymbolKind::Method | CxxSymbolKind::Destructor
        ) && (s.name == name
            || s.linkage_name.as_deref() == Some(name)
            || symbol_link_name(symbols, s) == name)
    });
    // 变参身份与形参表都从 callee 的**类型** (单一真源) 取。旧写法是
    // `is_variadic = params.is_empty()`, 即拿「形参个数」去猜「有没有 `...`」:
    // `int printf(const char*, ...)` 有一个形参 → 被判成不是变参 (D67 的另一半),
    // 而 `void f()` 这种真零形参原型反而被判成变参 (float 实参被错误地促升)。
    let (ret_ty, params, is_variadic) = match proto {
        Some(s) => match &s.ty {
            CxxType::Function { ret, params, .. } => {
                let r = if matches!(**ret, CxxType::Void) {
                    ast::Type::Void
                } else {
                    extern_param_ast_type(ret)
                };
                (
                    r,
                    // `...` 不是形参也不是一种 ast 类型: 把它发进原型会让后端把
                    // **第一个变参**按指针分类 (落到 GP 而非 XMM 槽)。
                    params
                        .iter()
                        .filter(|p| !matches!(**p, CxxType::Ellipsis))
                        .map(extern_param_ast_type)
                        .collect::<Vec<_>>(),
                    params_end_with_ellipsis(params),
                )
            },
            // 符号存在但类型不是函数: 无真可取, 保持旧行为 (`void* f(...)` 兜底)
            _ => (ast::Type::Void, Vec::new(), true),
        },
        // 2) 内置 libc 函数表 (memcpy/malloc/... 单一真源)
        None if builtins::is_builtin(name) => {
            let bf = builtins::lookup(name).expect("is_builtin");
            let conv = |t: BuiltinTy| extern_param_ast_type(&t.to_cxx());
            (
                conv(bf.ret),
                bf.params.iter().copied().map(conv).collect::<Vec<_>>(),
                bf.variadic,
            )
        },
        // 3) 兜底: `void* f(...)` —— 这个兜底原型按构造就是变参的
        None => (ast::Type::Ptr(Box::new(ast::QualType::new(ast::Type::Void))), Vec::new(), true),
    };
    let ast_params: Vec<ast::Param> = params
        .iter()
        .map(|t| ast::Param {
            ty: t.clone(),
            name: None,
            span: dummy_span(),
            quals: ast::QualifierFlags::NONE,
            vla_dim: None,
        })
        .collect();
    let func_decl = ast::FuncDecl {
        ret_ty,
        name: ast::Ident {
            name: name.to_string(),
            span: dummy_span(),
        },
        params: ast_params,
        body: None,
        span: dummy_span(),
        is_extern: true,
        is_static: false,
        is_variadic,
        is_old_style: false,
        ..blank_func_decl()
    };
    ast::Decl::Func(func_decl)
}

// === Feature detection (Stage 10) ===

/// 递归扫描声明列表，检测使用到的所有 C++ 特性。
/// 用于 auto-mode 下判断是否可以走 native path，以及输出诊断信息。
pub fn detect_features(decls: &[CppDecl]) -> HashSet<CppFeature> {
    let mut features = HashSet::new();
    for d in decls {
        detect_features_from_decl(d, &mut features);
    }
    features
}

/// 从单个声明中检测特性
fn detect_features_from_decl(d: &CppDecl, features: &mut HashSet<CppFeature>) {
    match d {
        CppDecl::FreeFn {
            ret, params, body, ..
        } => {
            features.insert(CppFeature::FreeFunction);
            detect_features_from_type(ret, features);
            for (_, t) in params {
                detect_features_from_type(t, features);
            }
            detect_features_from_body(body, features);
        },
        CppDecl::MemberFn {
            ret,
            params,
            body,
            is_virtual,
            ..
        } => {
            features.insert(CppFeature::MemberFunction);
            if *is_virtual {
                features.insert(CppFeature::VirtualFunction);
                features.insert(CppFeature::VPtrInit);
            }
            detect_features_from_type(ret, features);
            for (_, t) in params {
                detect_features_from_type(t, features);
            }
            detect_features_from_body(body, features);
        },
        CppDecl::Ctor { params, body, .. } => {
            features.insert(CppFeature::CtorDtor);
            for (_, t) in params {
                detect_features_from_type(t, features);
            }
            detect_features_from_body(body, features);
        },
        CppDecl::Dtor {
            body, is_virtual, ..
        } => {
            features.insert(CppFeature::CtorDtor);
            if *is_virtual {
                features.insert(CppFeature::VirtualFunction);
                features.insert(CppFeature::VPtrInit);
            }
            detect_features_from_body(body, features);
        },
        CppDecl::Class(c) => {
            features.insert(CppFeature::PlainClass);
            // 检查继承
            let has_base = !c.bases.is_empty();
            let has_virtual_base = c.bases.iter().any(|b| b.is_virtual);
            if has_virtual_base {
                features.insert(CppFeature::VirtualInheritance);
                // diamond 检测：只有当存在被多路径共享的虚基时才标记
                // 仅检查本层：若同一虚基类在 c.bases 中出现 ≥2 次，直接视为 diamond
                let mut vb_count: std::collections::HashMap<&str, usize> =
                    std::collections::HashMap::new();
                for b in &c.bases {
                    if b.is_virtual {
                        *vb_count.entry(b.name.as_str()).or_insert(0) += 1;
                    }
                }
                let has_diamond_in_self = vb_count.values().any(|&n| n >= 2);
                // 跨层 diamond 需要完整继承图分析；此处保守只在本层重复时标记
                // 跨层 diamond 由 can_compile_native 进一步判断
                if has_diamond_in_self {
                    features.insert(CppFeature::DiamondVirtualInheritance);
                }
            }
            if has_base {
                features.insert(CppFeature::NonVirtualInheritance);
                features.insert(CppFeature::BaseCtorOrder);
            }
            // 检查成员
            for m in &c.members {
                detect_features_from_decl(m, features);
            }
            // 检查是否有虚函数（用于 vptr 初始化）
            let has_virtual_method = c.members.iter().any(|m| {
                matches!(
                    m,
                    CppDecl::MemberFn {
                        is_virtual: true,
                        ..
                    } | CppDecl::Dtor {
                        is_virtual: true,
                        ..
                    }
                )
            });
            if has_virtual_method {
                features.insert(CppFeature::ThisAdjustThunk);
            }
        },
        CppDecl::Namespace { body, .. } | CppDecl::InlineNamespace { body, .. } => {
            features.insert(CppFeature::Namespace);
            for inner in body {
                detect_features_from_decl(inner, features);
            }
        },
        // D168: extern "C"/"C++" 块体同样参与特性探测 (与 Namespace 同路递归,
        // 但块本身不是 namespace, 不插 Namespace 特性)。
        CppDecl::RawExternC(_text, inner) => {
            for d in inner {
                detect_features_from_decl(d, features);
            }
        },
        CppDecl::Using { .. } | CppDecl::UsingEnum { .. } => {
            features.insert(CppFeature::Namespace);
        },
        CppDecl::OperatorFn {
            body, ret, params, ..
        } => {
            features.insert(CppFeature::OperatorOverload);
            detect_features_from_type(ret, features);
            for (_, t) in params {
                detect_features_from_type(t, features);
            }
            detect_features_from_body(body, features);
        },
        CppDecl::Template { decl, .. } => {
            // 根据内部声明类型判断是函数模板还是类模板
            match &**decl {
                CppDecl::Class(_) => {
                    features.insert(CppFeature::ClassTemplate);
                },
                CppDecl::FreeFn { .. } | CppDecl::MemberFn { .. } => {
                    features.insert(CppFeature::FunctionTemplate);
                },
                _ => {},
            }
            detect_features_from_decl(decl, features);
        },
        CppDecl::PartialSpec { .. } => {
            features.insert(CppFeature::PartialSpecialization);
        },
        CppDecl::Concept { .. } => {
            features.insert(CppFeature::Concept);
        },
        CppDecl::Module { .. } | CppDecl::Import { .. } | CppDecl::PrivateFragment => {
            features.insert(CppFeature::Module);
        },
        CppDecl::ExportBlock(body) => {
            features.insert(CppFeature::Module);
            for inner in body {
                detect_features_from_decl(inner, features);
            }
        },
        CppDecl::GlobalVar { ty, init, .. } => {
            detect_features_from_type(ty, features);
            if let Some(e) = init {
                detect_features_from_expr(e, features);
            }
        },
        CppDecl::MemberVar { ty, .. } => {
            detect_features_from_type(ty, features);
        },
        CppDecl::Typedef { target, .. } => {
            detect_features_from_type(target, features);
        },
        CppDecl::AnonAggr { members, .. } => {
            for m in members {
                detect_features_from_decl(m, features);
            }
        },
        CppDecl::InheritingCtor { .. } => {
            features.insert(CppFeature::NonVirtualInheritance);
        },
        _ => {},
    }
}

/// 从类型中检测特性
fn detect_features_from_type(ty: &MangleType, features: &mut HashSet<CppFeature>) {
    match ty {
        MangleType::Reference { .. } => {
            features.insert(CppFeature::ReferenceType);
        },
        MangleType::Template { args, .. } => {
            features.insert(CppFeature::ClassTemplate);
            for a in args {
                detect_features_from_type(a, features);
            }
        },
        MangleType::Pointer { to: t, .. } | MangleType::Reference { to: t, .. } => {
            detect_features_from_type(t, features);
        },
        MangleType::TplMember { args, .. } => {
            features.insert(CppFeature::ClassTemplate);
            for a in args {
                detect_features_from_type(a, features);
            }
        },
        MangleType::NtExpr(_, operands) => {
            features.insert(CppFeature::ClassTemplate);
            for a in operands {
                detect_features_from_type(a, features);
            }
        },
        _ => {},
    }
}

/// 从函数体中检测特性
fn detect_features_from_body(body: &CppBody, features: &mut HashSet<CppFeature>) {
    for stmt in &body.stmts {
        detect_features_from_stmt(stmt, features);
    }
}

/// 从语句中检测特性
fn detect_features_from_stmt(s: &CppStmt, features: &mut HashSet<CppFeature>) {
    match s {
        CppStmt::Expr(e) | CppStmt::Return(Some(e)) => {
            detect_features_from_expr(e, features);
        },
        CppStmt::If { cond, then, els } => {
            detect_features_from_expr(cond, features);
            detect_features_from_body(then, features);
            if let Some(e) = els {
                detect_features_from_body(e, features);
            }
        },
        CppStmt::IfConstexpr { cond, then, els } => {
            detect_features_from_expr(cond, features);
            detect_features_from_body(then, features);
            if let Some(e) = els {
                detect_features_from_body(e, features);
            }
        },
        CppStmt::While { cond, body } => {
            detect_features_from_expr(cond, features);
            detect_features_from_body(body, features);
        },
        CppStmt::For {
            init,
            cond,
            step,
            body,
        } => {
            if let Some(i) = init {
                detect_features_from_stmt(i, features);
            }
            if let Some(c) = cond {
                detect_features_from_expr(c, features);
            }
            if let Some(s) = step {
                detect_features_from_stmt(s, features);
            }
            detect_features_from_body(body, features);
        },
        CppStmt::Block(b) => detect_features_from_body(b, features),
        CppStmt::ThisMember(_, stmt) => {
            detect_features_from_stmt(stmt, features);
        },
        CppStmt::LocalVar { ty, init, .. } => {
            detect_features_from_type(ty, features);
            if let Some(e) = init {
                detect_features_from_expr(e, features);
            }
        },
        CppStmt::StaticLocal { ty, init, .. } => {
            features.insert(CppFeature::StaticInitGuard);
            detect_features_from_type(ty, features);
            if let Some(e) = init {
                detect_features_from_expr(e, features);
            }
        },
        CppStmt::LocalVarList { spec, declarators } => {
            if spec.is_static {
                features.insert(CppFeature::StaticInitGuard);
            }
            detect_features_from_type(&spec.ty, features);
            for d in declarators {
                if let Some(e) = &d.init {
                    detect_features_from_expr(e, features);
                }
            }
        },
        CppStmt::Try { body, catches } => {
            features.insert(CppFeature::Exception);
            features.insert(CppFeature::DtorCleanup);
            detect_features_from_body(body, features);
            for c in catches {
                detect_features_from_body(&c.body, features);
            }
        },
        CppStmt::Throw(_) => {
            features.insert(CppFeature::Exception);
        },
        CppStmt::Switch { expr, arms, .. } => {
            detect_features_from_expr(expr, features);
            for (_, body) in arms {
                detect_features_from_body(body, features);
            }
        },
        CppStmt::CoAwait(_) | CppStmt::CoYield(_) | CppStmt::CoReturn(_) => {
            features.insert(CppFeature::Coroutine);
        },
        CppStmt::Decl(d) => detect_features_from_decl(d, features),
        _ => {},
    }
}

/// 从表达式中检测特性
fn detect_features_from_expr(e: &CppExpr, features: &mut HashSet<CppFeature>) {
    match e {
        CppExpr::Typeid(_) | CppExpr::TypeidType(_) => {
            features.insert(CppFeature::TypeId);
        },
        CppExpr::DynamicCast { expr, .. } => {
            features.insert(CppFeature::DynamicCast);
            detect_features_from_expr(expr, features);
        },
        CppExpr::New(_, _)
        | CppExpr::NewArr { .. }
        | CppExpr::PlacementNew { .. }
        | CppExpr::Delete(_)
        | CppExpr::DeleteArr(_) => {
            features.insert(CppFeature::NewDelete);
        },
        CppExpr::InitList(_) | CppExpr::TypedInitList { .. } => {
            features.insert(CppFeature::InitializerList);
        },
        CppExpr::Call(f, args) => {
            detect_features_from_expr(f, features);
            for a in args {
                detect_features_from_expr(a, features);
            }
        },
        CppExpr::BinOp(_, l, r) => {
            detect_features_from_expr(l, features);
            detect_features_from_expr(r, features);
        },
        CppExpr::UnaryOp(_, x) | CppExpr::Ref(x) | CppExpr::AddrOf(x) => {
            detect_features_from_expr(x, features);
        },
        CppExpr::Member(o, _)
        | CppExpr::PtrMember(o, _)
        | CppExpr::MemberStar(o, _)
        | CppExpr::PtrMemberStar(o, _) => {
            detect_features_from_expr(o, features);
        },
        CppExpr::Cast(ty, inner)
        | CppExpr::StaticCast { ty, expr: inner }
        | CppExpr::ConstCast { ty, expr: inner }
        | CppExpr::ReinterpretCast { ty, expr: inner } => {
            detect_features_from_type(ty, features);
            detect_features_from_expr(inner, features);
        },
        CppExpr::TemplateIdent { args, .. } => {
            features.insert(CppFeature::FunctionTemplate);
            for a in args {
                detect_features_from_type(a, features);
            }
        },
        CppExpr::TplStaticAccess { args, .. } => {
            features.insert(CppFeature::ClassTemplate);
            for a in args {
                detect_features_from_type(a, features);
            }
        },
        CppExpr::OpCall { args, .. } => {
            features.insert(CppFeature::OperatorOverload);
            for a in args {
                detect_features_from_expr(a, features);
            }
        },
        CppExpr::Ternary { cond, then, els } => {
            detect_features_from_expr(cond, features);
            detect_features_from_expr(then, features);
            detect_features_from_expr(els, features);
        },
        CppExpr::Comma(elems) => {
            for e in elems {
                detect_features_from_expr(e, features);
            }
        },
        CppExpr::MultiIndex(obj, idxs) => {
            detect_features_from_expr(obj, features);
            for i in idxs {
                detect_features_from_expr(i, features);
            }
        },
        CppExpr::Lambda(_) => {
            // lambda 暂不单独作为 feature，降级为普通函数处理
        },
        // `sizeof` 只有类型形态需要扫特性: `sizeof...(包)` 不含类型,
        // `sizeof(表达式)` 的表达式也不在此递归。
        CppExpr::Sizeof(crate::cpp::parser::SizeofArg::Type(t)) => {
            detect_features_from_type(t, features);
        },
        _ => {},
    }
}

/// 检查声明列表是否可以全部走 native path。
/// 返回 Ok(()) 表示所有使用到的特性都已支持，
/// 返回 Err(Vec<CppFeature>) 列出不支持的特性。
pub fn can_compile_native(decls: &[CppDecl]) -> Result<(), Vec<CppFeature>> {
    let features = detect_features(decls);
    let mut unsupported: Vec<CppFeature> = features
        .iter()
        .copied()
        .filter(|f| !f.native_supported())
        .collect();
    // 按 name 排序，保证输出稳定
    unsupported.sort_by_key(|f| f.name());
    if unsupported.is_empty() {
        Ok(())
    } else {
        Err(unsupported)
    }
}

// === Feature gating 辅助 ===

/// 检查一组声明是否全部走 native path 可行 (auto-mode 用作 fallback 决策).
/// 不支持特性 (虚函数/模板/异常/...) 任一出现 -> 返回 false.
pub fn native_supported(decls: &[CppDecl]) -> Result<(), NativeError> {
    // Stage 10: 复用 can_compile_native 的检测结果
    match can_compile_native(decls) {
        Ok(()) => Ok(()),
        Err(unsupported) => {
            let names: Vec<&str> = unsupported.iter().map(|f| f.name()).collect();
            Err(NativeError::Unsupported(format!("unsupported features: {}", names.join(", "))))
        },
    }
}

/// 当前 native path 标识 (用于 verbose 输出)
pub fn current_path() -> CppPath {
    CppPath::Native
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpp::mangle::CvBits;
    use crate::cpp::parser::CppParser;

    /// 统计降级产物里的**用户** struct/union 定义数。
    ///
    /// native 管线会给每个 TU 拼上语言级内置类型前导 (目前是
    /// `__dcc_sysv_va_list`, 见 [`crate::cpp::builtin_decls_prelude`]), 它不是用户
    /// 代码的产物。类数量断言必须只算用户声明, 否则内置类型一进前导就会
    /// 把「1 个类」变成「2 个类」这种与语义无关的漂移。
    fn user_struct_count(out: &NativeLowered) -> usize {
        out.prog
            .decls
            .iter()
            .filter(|d| match d {
                ast::Decl::StructDef(sd) => {
                    sd.name.name != crate::cpp::builtin_decls_prelude::VA_LIST_STRUCT_NAME
                },
                _ => false,
            })
            .count()
    }

    /// 走**真实编译入口**把源码降到 native 产物: parser → `lower_decls_native`
    /// (Step 0 `collect_templates` 填充 `sema.templates.fwd_class_templates` →
    /// 实例化 → 过滤 → `sema.build_hir_from_decls`)。与 sema 单测里的 `hir_of_src`
    /// 区别: 后者只跑裸 `Sema::new()` + `build_hir_from_decls`, 不经 Step 0,
    /// 因此 `fwd_class_templates` 恒空、前置声明类模板守卫根本不触发。
    /// 凡断言依赖模板注册表 (`fwd_class_templates` 等) 的用例必须走本入口。
    fn native_hir_of_src(src: &str) -> Result<(), String> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        lower_decls_native(&decls)
            .map(|_| ())
            .map_err(|e| format!("{e}"))
    }

    /// D107: 走真实入口把源码降到 native 产物, 返回其中**所有函数定义名**
    /// (供符号名断言)。反「自由模板劫持」的牙: 被劫持时调用点会被改写成
    /// 单态化后的自由模板符号 `__dcc_tplfn_<name>_<cand>_<args>`; 守卫生效时该
    /// 符号**绝不出现** (成员调用交 sema 解析成成员链接名, 或干净硬错)。仅断言
    /// 成功/失败不足以区分这两种结局, 故必须看产物里的符号名。
    fn native_fn_names_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        Ok(out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect())
    }

    /// D175: 走真实入口把源码降级, 返回每个**函数定义**的 ELF 绑定档 (按名字)。
    ///
    /// 判据直接取 `ast::FuncDecl` 的三个位旗, 与 x86_64 ELF 写者
    /// (`src/codegen/x86_64/elf/symbols.rs:87-95`) 的 `st_bind` 决策**同一份真源**:
    /// `is_static` => `LOCAL`、`is_weak`/`is_inline` => `WEAK`、否则 `GLOBAL`。
    /// 之所以在 native 层测而不是只看 sema 的 `CxxLinkage`: 本站的缺陷恰好是
    /// 「sema 判完了但发射端不消费」—— 只测符号会全绿而产物照旧是强 `T`。
    fn d175_bindings_of_src(src: &str) -> Vec<(String, &'static str)> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("lower");
        out.prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) if f.body.is_some() => Some((
                    f.name.name.clone(),
                    if f.is_static {
                        "LOCAL"
                    } else if f.is_weak || f.is_inline {
                        "WEAK"
                    } else {
                        "GLOBAL"
                    },
                )),
                _ => None,
            })
            .collect()
    }

    /// D175 的一个名字 => 绑定 (`LOCAL`/`WEAK`/`GLOBAL`)。
    ///
    /// 同名多条 (重载摊平后仍同名) 时必须给同一个答案, 否则发射端就只能任选一个
    /// —— 这条断言同时是「链接性在符号表里已合并」的牙。
    fn d175_binding(bindings: &[(String, &'static str)], name: &str) -> &'static str {
        let hits: Vec<_> = bindings
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, b)| *b)
            .collect();
        assert!(
            !hits.is_empty(),
            "`{name}` 没有被发射成函数定义: {bindings:?}"
        );
        for b in &hits {
            assert_eq!(*b, hits[0], "`{name}` 的多条定义绑定不一致: {hits:?}");
        }
        hits[0]
    }

    /// D224 判据 A: 字段的类类型写成 **elaborated-type-specifier** 时, 与注册表的裸类名
    /// 是同一个类。`union u { … } inst;` 这一成员的类型键是 `Class("union u")`, 而
    /// `index_class` 按 `ClassDecl.name` 建键 —— 过去两者不合一, 整条
    /// `x->u.fld[7].rt_rtx` 在模板调用点推不出类型。
    #[test]
    fn d224_elaborated_tag_member_type_still_finds_its_fields() {
        let src = "\
union rtunion { struct rtx_def *rt_rtx; long rtl_int; };
struct rtx_def;
template <typename T, typename U> inline T safe_as_a (U *p) { return p ? (T) p : (T) 0; }
struct B {};
struct H6 { union nested { rtunion fld[8]; } u; };
B *g(H6 *x) { return safe_as_a <B *> (x->u.fld[7].rt_rtx); }
";
        native_hir_of_src(src).expect("内联聚合成员链上的字段必须查得到");
    }

    /// D224 判据 B: 成员只存在于**基类**时, 非限定成员访问沿基类链上溯
    /// ([class.member.lookup]/1)。GCC 的 `rtx_insn : public rtx_def` 一个自有成员都没有。
    #[test]
    fn d224_inherited_member_is_found_through_the_base_chain() {
        let src = "\
union rtunion { struct rtx_def *rt_rtx; long rtl_int; };
struct rtx_def { int code; union u { rtunion fld[8]; long hwint[8]; } u; };
struct rtx_insn : public rtx_def { int iid; };
template <typename T, typename U> inline T safe_as_a (U *p) { return p ? (T) p : (T) 0; }
struct B : rtx_def {};
B *g(rtx_insn *insn) { return safe_as_a <B *> (((insn)->u.fld[7]).rt_rtx); }
";
        native_hir_of_src(src).expect("继承来的成员必须能在基类里查到");
    }

    /// D225 判据: `this` 是**指针** ([class.this])。类体内内联成员函数里
    /// `this->u.fld[7].rt_rtx` 这类链作模板调用实参时, 过去 `This` 按值返回当前类,
    /// `PtrMember` 的 `Pointer{..}` 匹配落空 → 实参类型推不出 → 候选全灭
    /// (GCC `rtx_jump_insn::jump_target ()` 的 `safe_as_a <rtx_code_label *>` 形态)。
    #[test]
    fn d225_this_pointer_chain_infers_inside_a_member_function() {
        let src = "\
union rtunion { struct rtx_def *rt_rtx; long rtl_int; };
struct rtx_def { int code; union u { rtunion fld[8]; } u; };
struct rtx_insn : public rtx_def {};
template <typename T, typename U> inline T safe_as_a (U *p) { return p ? (T) p : (T) 0; }
struct B : rtx_def {};
struct jump : rtx_insn {
  B *target () const { return safe_as_a <B *> (((this)->u.fld[7]).rt_rtx); }
};
";
        native_hir_of_src(src).expect("this->… 链在成员函数里必须推得出类型");
    }

    /// D232 判据: 类体里的 `enum E {…}` 是**成员类型名** ([dcl.enum]/2), 与 typedef 同
    /// 一地位 —— 限定形式 `typename C<T>::E (x)` 是 [expr.type.conv] 的函数式转换,
    /// 不是函数调用。GCC `machmode.h` 的 `mode_traits<T>::from_int` 正是嵌套 enum,
    /// 过去类型成员查找只认 typedef, 于是 `dyn_cast` 一族报
    /// `identifier '__dcc_template_mode_traits_…' is not a value`。
    #[test]
    fn d232_nested_enum_member_is_a_type_for_qualified_functional_cast() {
        let src = "\
enum machine_mode { VOIDmode, MAX_MACHINE_MODE };
template<typename T> struct mode_traits { enum from_int { dummy = MAX_MACHINE_MODE }; };
template<> struct mode_traits<machine_mode> { typedef machine_mode from_int; };
class scalar_int_mode {
public:
  typedef mode_traits<scalar_int_mode>::from_int from_int;
  scalar_int_mode () {}
  scalar_int_mode (from_int m) : m_mode (machine_mode (m)) {}
  static bool includes_p (machine_mode) { return true; }
  machine_mode mode () const { return m_mode; }
private:
  machine_mode m_mode;
};
template<typename T>
T my_dyn_cast (machine_mode m)
{
  if (T::includes_p (m))
    return T (typename mode_traits<T>::from_int (m));
  return T ();
}
scalar_int_mode f (machine_mode m) { return my_dyn_cast<scalar_int_mode> (m); }
";
        native_hir_of_src(src).expect("限定嵌套 enum 必须能作函数式转换的目标类型");
    }

    /// D235 [difflib]/1 + [temp.arg.type]: 成员 typedef 与它的目标是**同一个类型**,
    /// 所以它必须参与模板实参的身份判定。GCC `gcc/vec.h:448` 的
    /// `template<typename T, typename A = va_heap, typename L = typename A::default_layout>
    ///  class vec;` 在 `A` 绑到 `va_heap` 后代入成 `va_heap::default_layout`, 而
    /// `struct va_heap { typedef vl_ptr default_layout; }` (`:286`) 说它就是 `vl_ptr`。
    /// 不查这张表, `vec<char*>` 的实例键停在别名上, 偏特化
    /// `vec<T, va_heap, vl_ptr>` 永不匹配 —— 症状是
    /// `base class '__dcc_template_vec_p_char_va_heap_va_heap_default_layout' is
    /// incomplete` (实测 generator 16/26 TU 首错)。
    #[test]
    fn d235_member_typedef_default_argument_is_resolved_before_spec_matching() {
        let src = "\
struct vl_embed {};
struct vl_ptr {};
struct va_heap { typedef vl_ptr default_layout; };
template<typename T, typename A = va_heap, typename L = typename A::default_layout> struct vec;
template<typename T> struct vec<T, va_heap, vl_ptr> { int ptr_only; };
class auto_vec_char : public vec<char *> {
public:
  int f () { return ptr_only; }
};
int g (auto_vec_char *p) { return p->f (); }
";
        native_hir_of_src(src)
            .expect("成员 typedef 的限定名必须折成它的目标类型再算实例身份");
    }

    /// D236 [class.name]/2 + [temp.names]/1: 注入类名**只在没有实参表时**指本特化;
    /// 写成 `vec<…>` 是 template-id, 指主模板。旧实现在实例化偏特化时把基类模板名
    /// `vec` 也换成「本特化的实例名」, 于是那句
    /// `struct vec<T, va_heap, vl_ptr> : public vec<T, va_heap, vl_embed>` 的基类被算成
    /// 双层前缀的 `__dcc_template___dcc_template_vec_p_char_va_heap_vl_ptr_p_char_va_heap_vl_embed`
    /// —— 一个从未定义的实体 (`base class '…' not found`, 实测 /tmp/d233/v3.cpp;
    /// 默认实参写成裸 `vl_ptr` 也复现, 故与 D235 无因果关系)。
    #[test]
    fn d236_base_template_id_is_not_renamed_to_the_derived_instance_name() {
        let src = "\
struct vl_embed {};
struct vl_ptr {};
struct va_heap { typedef vl_ptr default_layout; };
template<typename T, typename A = va_heap, typename L = vl_ptr> struct vec;
template<typename T> struct vec<T, va_heap, vl_ptr> : public vec<T, va_heap, vl_embed> { int ptr_only; };
template<typename T> struct vec<T, va_heap, vl_embed> { int embed_only; };
class auto_vec_char : public vec<char *> {
public:
  int f () { return ptr_only + this->embed_only; }
};
int g (auto_vec_char *p) { return p->f (); }
";
        native_hir_of_src(src)
            .expect("偏特化体里 `vec<…>` 基类必须按主模板重新求实例, 不能叠两层前缀");
    }

    /// D237 [temp.deduct.call]/1-2: 参与推导的是**表达式的类型**, 左值的那是它所指
    /// 对象的类型 (引用只是别名)。形参不是引用而实参声明成引用时, 不剥掉实参的首层
    /// 引用就推不出任何绑定, 候选全体被当成「替换失败」剔除 —— GCC `gcc/vec.h:676`
    /// 的 `vec_safe_space (const vec<T, A, vl_embed> *v, …)` 被 `:715` 里声明为
    /// `vec<T, A, vl_embed> *&` 的 `v` 调用, 实测 generator 22/26 TU 首错
    /// `no matching function for call to 'vec_safe_space(r_p_t_vec_p_char_heap_vl_embed, uint)'`
    /// (最小复现 `/tmp/d233/cv5.cpp`, 不含 `const` 也复现, 故与 cv 限定无关)。
    #[test]
    fn d237_deduction_strips_argument_reference_for_non_reference_parameter() {
        let src = "\
struct vl_embed {};
struct heap {};
template<typename T, typename A = heap, typename L = vl_embed> class vec {
public:
  unsigned space (unsigned n) { return n; }
};
template<typename T, typename A> unsigned callee (vec<T, A, vl_embed> *v) { return v ? 1u : 0u; }
template<typename T, typename A> unsigned caller (vec<T, A, vl_embed> *&v) { return callee (v); }
unsigned r (vec<char *, heap> *&v) { return caller (v); }
";
        native_hir_of_src(src)
            .expect("值形参 + 引用实参: 必须剥掉实参首层引用再推 T/A");
    }

    /// D240 判据: GCC `gcc/wide-int.h` 的 `namespace wi` 被**重开**多次, 显式特化
    /// 分别写在不同的块里, 一个派生自另一个 (`:1745` 派生自 `:1163`), 而使用点在
    /// 很远的全局位置 (`:835` 一类)。使用点让派生实例的顶层锚点被依赖关系**上收**,
    /// 旧处置是「锚点变了就作废命名空间链」, 于是派生实例落到顶层、基类实例仍沉在
    /// `wi` 体内 —— 顶层的非限定查找命中不了它, 报
    /// `base class '…' not found` (generator 24/34 TU 的榜首)。链记的是实体**属于哪个
    /// 作用域** ([basic.scope.namespace]), 与落在哪个下标无关; 能否按链下沉由
    /// `merge_instantiated` 的闸门逐段校验, 不满足自然退回顶层, 所以这里不该清链。
    /// 端到端差分 (手工 `/tmp/d233/it5.cpp`): g++ 与 dcc 同为 `256 1 7 42 4 0`
    /// (继承来的静态量、基类字段偏移、sizeof 全部一致)。
    #[test]
    fn d240_hoisted_anchor_keeps_the_instance_namespace_chain() {
        let src = "\
struct wide_int_storage { int len; };
struct trailing_wide_int_storage { int x; };
namespace wi { template <typename T> struct int_traits; }
namespace wi { template <> struct int_traits<wide_int_storage> { static const int precision = 256; int base_field; }; }
namespace wi { template <> struct int_traits<trailing_wide_int_storage> : public int_traits<wide_int_storage> {}; }
struct filler1 { int f; };
struct filler2 { int f; };
int g (wi::int_traits<trailing_wide_int_storage> *t) { return t->precision; }
";
        native_hir_of_src(src)
            .expect("锚点上收不得改变实例所属命名空间: 基类与派生类必须在同一作用域");
    }

    /// D249 判据: 三元运算符里的成员访问**也是**完整性使用点。
    /// 端到端形状取自 GCC `gcc/vec.h:676` `return v ? v->space (nelems) : nelems == 0;`
    /// —— 函数体只有这一条三元, 收集端缺 `Ternary` 臂时 `v->space` 整个被跳过:
    /// 既不开 `Vec<T>` 的实例化, 也不长出「消费者 → 类实例」的落位边, sema 于是在
    /// 实例体里报 `invalid use of incomplete type` (generator 23/34 TU 榜首)。
    #[test]
    fn d249_member_access_inside_ternary_drives_instantiation() {
        let src = "\
template <typename T> struct Vec {
  T *data;
  int space (int n) const { return n; }
};
template <typename T>
int safe_space (Vec<T> *v, int n) { return v ? v->space (n) : n == 0; }
int use_it (Vec<int> *p) { return safe_space (p, 3); }
";
        native_hir_of_src(src).expect("三元里的 v->space 必须触发 Vec<int> 的实例化");
    }

    /// D247 判据: **首次请求点既是落位下界也是上界**。实例的锚点取
    /// `max(模板定义锚点, 使用点)` 只保证「不早于」; 而 D242 会把锚点按依赖边**上抬**
    /// 到被依赖者的锚点, 一旦被依赖者是被**更晚**那条声明首次请求的 (工作表先扫完
    /// 源声明、再回头处理实例, 所以完全可能), 依赖者就会被抬到自己的第一个消费者
    /// 之后 —— [class]/2 要求成员类型在类定义处已完整, 于是
    /// `invalid use of incomplete type` (实测 GCC `insn-modes.h` 的 `mode_size_inline`
    /// 与 `poly_int<1, unsigned short>`, generator 24/34 TU 的榜首)。
    /// 上界必须来自**首次请求**那一次: 后续使用点各自记 cap 是不够的 (它们都更晚)。
    #[test]
    fn d247_first_request_point_caps_the_raised_anchor() {
        let src = "\
template <typename T> struct Q { int x; };
template <typename T> struct P { Q<T> q; };
struct C1 { P<int> p; };
struct C2 { Q<int> qq; };
int probe (C1 *c, C2 *d) { return c->p.q.x + d->qq.x; }
";
        native_hir_of_src(src)
            .expect("被依赖者的晚请求点不得把依赖者抬到它自己的首个消费者之后");
    }

    /// D234 判据 (端到端): GCC `gcc/optabs-tree.h` 的
    /// `struct stringop_algs { const struct stringop_strategy {…} size [4]; }` ——
    /// 内联聚合定义作成员声明的类型主体, 声明符带数组层。旧 parser 只吃第一个名字,
    /// 整条降级 Opaque; 修好后必须能降级并且**布局与 g++ 一致** (手工差分
    /// `/tmp/d233/lay1.cpp`: g++ 与 dcc 同为 `4 8 56 0 4 20 44 52 0`)。
    #[test]
    fn d234_inline_aggregate_array_member_lowers() {
        let src = "\
struct stringop_algs {
  const int unknown_size;
  const struct stringop_strategy {
    int max;
  } size[4];
};
int probe (stringop_algs *p, int i) { return p->size[i].max; }
";
        native_hir_of_src(src).expect("内联聚合 + 数组声明符的成员必须能降级");
    }

    /// D233 [dcl.typedef]/1: 「`typedef X X;` 是空声明」的判据是**作用域同一性**,
    /// 不是拼写相同。`typedef mode_traits<scalar_mode>::from_int from_int;` 的链解析
    /// 结果按 D212/D232 的登记约定就是键 `Class("from_int")` —— 与别名同名, 旧判据
    /// 据此把它当自指前向声明丢掉, 引用点 `scalar_mode::from_int (v)` 于是报
    /// `'from_int' not found in qualified name` (GCC `gcc/machmode.h:486`,
    /// 实测 generator 19/26 TU 的首错; 牙: 把 `Sema::build_class_member` 的
    /// `self_forward_decl` 退回 `t == name` 一支即翻红)。
    #[test]
    fn d233_member_typedef_named_like_its_target_is_registered() {
        let src = "\
enum machine_mode { VOIDmode, MAX_MACHINE_MODE };
template<typename T> struct mode_traits { enum from_int { dummy = MAX_MACHINE_MODE }; };
class scalar_mode {
public:
  typedef mode_traits<scalar_mode>::from_int from_int;
  scalar_mode () {}
};
auto b (int v) { return scalar_mode::from_int (v); }
";
        native_hir_of_src(src).expect("别名与目标同名但住在别的类作用域时仍须登记");
    }

    /// D233 的另一半: 真正被 C++ 禁止的自指形态 (`class X { typedef struct X X; }`,
    /// g++ 报 `‘X::X’ has the same name as the class in which it is declared`) 必须
    /// 继续被跳过, 否则本类作用域里同名符号会既有类别名又有别名。
    #[test]
    fn d233_self_forward_declaring_member_typedef_is_still_skipped() {
        let src = "\
class X {
public:
  typedef struct X X;
  int v;
};
int f () { X a; a.v = 1; return a.v; }
";
        native_hir_of_src(src).expect("自指前向声明形态不能因新判据变成硬错误");
    }

    /// **验收面全表**: 三档链接性各走一遍真实降级, 绑定必须一对一。
    ///
    /// 缺陷 (D175 本体): `native.rs` 把 `is_inline` 解构出来后就丢弃, 并在
    /// `build_func_decl` 里把 `is_static`/`is_inline` 写死成 `false`、用
    /// 「是不是成员」猜 weak —— 于是头文件里的 `static inline` 与 `inline` 在每个
    /// TU 各发一份强 `T`, `scripts/dcc_link_gate.sh` 的 G1/G2/G4 全红 (实测 libcpp
    /// 13 只 .o 里 66 个符号如此, 两只真 TU 相链 56 个 multiple definition)。
    /// 修法: 链接性由 sema 的 `CxxSymbol::linkage` 一处定, `build_program` 投影成
    /// 「链接名 => 链接性」表交给 `build_func_decl`, 后者只做一对一映射。
    /// 牙: 把 `build_func_decl` 的 `f_is_static`/`f_is_weak` 写回 `false`/`is_member`
    ///     —— 下面每一行都会翻红。
    #[test]
    fn d175_linkage_maps_one_to_one_onto_elf_binding() {
        let src = "\
static int internal_helper(int x) { return x + 1; }
inline int vague_inline(int y) { return y * 2; }
static inline int both(int z) { return z; }
int external_fn(int w) { return w; }
constexpr int cx(int v) { return v; }
struct S {
  int m() { return 1; }
  int dm();
};
int S::dm() { return 2; }
";
        let b = d175_bindings_of_src(src);
        assert_eq!(
            d175_binding(&b, "internal_helper"),
            "LOCAL",
            "内部链接必须是 STB_LOCAL —— 发成 WEAK/GLOBAL 等于把 A 的调用接到 B 的实现"
        );
        assert_eq!(d175_binding(&b, "vague_inline"), "WEAK");
        assert_eq!(
            d175_binding(&b, "both"),
            "LOCAL",
            "`static inline` 归内部链接, 不许被 `inline` 升成 weak"
        );
        assert_eq!(
            d175_binding(&b, "external_fn"),
            "GLOBAL",
            "普通外部链接函数不得被拖成 weak (那会放过真正的重复定义)"
        );
        assert_eq!(d175_binding(&b, "cx"), "WEAK", "constexpr 隐式 inline");
        // 成员走 C 侧的降级名 `类名_成员名` (`S::m` → `S_m`), 不是源语言里的裸名。
        assert_eq!(d175_binding(&b, "S_m"), "WEAK", "类体内定义隐式 inline");
        assert_eq!(d175_binding(&b, "S_dm"), "GLOBAL", "类体外定义没有隐式 inline");
    }

    /// D175: 模板实例化 ([temp.inst]/1) 的产物是模糊链接, 而**普通函数不受影响**。
    ///
    /// 缺陷的两面都在这条里:
    ///   1. 实例化产物过去发强 `T` —— 两个 TU 各自单态化同一个模板即
    ///      `multiple definition of __dcc_tplfn_*`;
    ///   2. 类型替换遍 `replace_template_types_in_decl` 对**整个 TU 的每一条声明**
    ///      都跑, 一度在里面写死 `is_inline: true`, 等于把 TU 里所有普通函数都
    ///      判成模糊链接 (与「全都改成 weak 不是解」同一条禁令)。
    /// 修法: 隐式 inline 只在实例化真源打 (`template::substitute_decl` /
    /// [`rename_tpl_fn_inst`]), 类型替换遍原样带过这一位。
    /// 牙: 把 `replace_template_types_in_decl` 的 `is_inline: *is_inline` 改回
    ///     `true` => `external_fn` 那行翻红; 撤 `substitute_decl` 的 `true`
    ///     => 实例翻红。
    #[test]
    fn d175_template_instantiation_is_vague_without_inflating_normal_functions() {
        let src = "\
template <class T> T tpl_helper(T x) { return x; }
template <class T> struct Box {
  T v;
  T get() { return v; }
};
int external_fn(int w) { return w; }
int use_tpl(int a) { Box<int> b; b.v = a; return tpl_helper(b.get()); }
";
        let b = d175_bindings_of_src(src);
        let inst = b
            .iter()
            .filter(|(n, _)| n.starts_with("__dcc_tplfn_"))
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            !inst.is_empty(),
            "本夹具必须真的单态化出函数模板实例, 否则这条断言是空测: {b:?}"
        );
        for (n, bind) in &inst {
            assert_eq!(*bind, "WEAK", "函数模板实例 `{n}` 是特化实体 => 模糊链接");
        }
        assert_eq!(
            d175_binding(&b, "external_fn"),
            "GLOBAL",
            "实例化的模糊链接性不得外溢到同 TU 的普通函数"
        );
        // 实例类体内定义的成员 (同样来自 `substitute_decl`) 也必须是 WEAK。
        let box_member = b
            .iter()
            .filter(|(n, _)| n.contains("Box_int") && n.contains("_get"))
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            !box_member.is_empty(),
            "类模板实例的成员定义应当被发射 (名字里应含实例名): {b:?}"
        );
        for (n, bind) in &box_member {
            assert_eq!(*bind, "WEAK", "类模板实例成员 `{n}` => 模糊链接");
        }
    }

    /// D175: 合成产物 (命名空间作用域对象的动态初始化函数) 没有链接。
    ///
    /// g++ 对同一份代码发的是 `t _GLOBAL__sub_I_gs`。它是**本 TU 合成**的实体,
    /// 发成强 `T` 时两个 TU 只要各自有同名对象就 `multiple definition`; 而对象本身
    /// 是内部链接时, 强符号还会把 A 的初始化接到 B 的对象上 (静默错值)。
    #[test]
    fn d175_global_dynamic_init_function_has_no_linkage() {
        let src = "\
struct S { int v; S() : v(7) {} ~S() {} };
S gs;
";
        let b = d175_bindings_of_src(src);
        let inits: Vec<_> = b
            .iter()
            .filter(|(n, _)| n.starts_with("__dcc_global_init_"))
            .cloned()
            .collect();
        assert!(
            !inits.is_empty(),
            "类类型的全局对象必须发动态初始化函数, 否则这条断言是空测: {b:?}"
        );
        for (n, bind) in &inits {
            assert_eq!(
                *bind, "LOCAL",
                "`{n}` 是本 TU 合成的初始化函数, 不该进链接视图 (g++: `t _GLOBAL__sub_I_gs`)"
            );
        }
    }


    /// 按值定义仍必须硬拒; 指针/引用放行。同时验证非塔缩: 两个只差特化实参的
    /// 重载签名不得塔缩成同一个函数 (否则本例会因重复定义而硬错)。
    #[test]
    fn fwd_class_template_typedef_accepted_but_stays_incomplete() {
        // typedef + 指针、以及靠特化实参区分的重载: 必须接受 (不塔缩)。
        native_hir_of_src(
            "template<typename T> struct m;\n\
             typedef m<int> mi;\n\
             typedef m<long> ml;\n\
             int f(mi*);\nint f(ml*);\n\
             mi* a; ml* b;\n\
             int g() { return 0; }",
        )
        .expect("前置声明类模板的特化 typedef/指针/重载应放行且非塔缩");
        // 对不完整特化按值定义必须硬拒 (不得静默给出 size=1)。
        let e =
            native_hir_of_src("template<typename T> struct m;\nint f() { m<int> x; return 0; }")
                .expect_err("对不完整类模板特化按值定义必须报错");
        assert!(e.contains("incomplete"), "实得: {e}");
    }

    /// D101 M-1: 前置声明类模板的特化写错**实参个数**时不得被静默接受。
    /// `mode` 只有一个形参, `mode<int,long>` 元数非法 (g++: wrong number of
    /// template arguments), 必须维持干净硬错 (不能只按名字兜底放行)。
    #[test]
    fn fwd_class_template_wrong_arity_is_rejected() {
        let e = native_hir_of_src(
            "template<typename T> struct mode;\ntypedef mode<int,long> bad;\nbad* p;",
        )
        .expect_err("前置类模板特化元数非法必须报错");
        assert!(e.contains("unknown class type"), "实得: {e}");
        // 带默认尾部形参时 `mm<char>` 元数合法, 必须放行。
        native_hir_of_src(
            "template<typename T, typename U = int> struct mm;\ntypedef mm<char> mc;\nmc* p;",
        )
        .expect("默认尾部形参下合法元数的 typedef/指针应放行");
    }

    /// D101 M-2: 同一裸名在**不同命名空间**各前置声明一个类模板时, 其特化不得
    /// 塔成同一 ClassId (静默错类型身份). 与既有「已定义」跨命名空间同裸名模板
    /// 一致地维持干净拒绝 (后者本就是 parser 剥前缀的系统性局限, 非 D101 新引入)。
    #[test]
    fn fwd_class_template_cross_namespace_same_name_is_not_merged() {
        let e = native_hir_of_src(
            "namespace a { template<typename T> class X; }\n\
             namespace b { template<typename T> class X; }\n\
             void consume(b::X<int>*);\n\
             int main(){ a::X<int>* p = 0; consume(p); return 0; }",
        )
        .expect_err("跨命名空间同裸名的前置类模板特化不得被静默合并");
        assert!(e.contains("unknown class type"), "实得: {e}");
    }

    /// D106: 类模板的**默认模板实参只写在前置声明、定义里省略**
    /// (GCC `wide-int.h` 惯用法: `template<bool SE, bool HDP = true> class
    /// wide_int_ref_storage;` 带默认, 定义省略) 时, 少给实参的使用点
    /// (`wide_int_ref_storage<false>`) 必须被接受 —— 前置声明走 D101 自指占位
    /// 分支从不 `register`, 若其默认不并回定义的形参表就会凑不齐形参、误报
    /// deduction 失败。同时锁非塔缩: `w<false>`(默认补 true) 与 `w<true>` 必须是
    /// 不同特化, 靠它们区分的重载不得塌成同一签名。
    #[test]
    fn fwd_class_template_default_arg_merged_from_forward_decl() {
        // 前置声明带默认、定义省略默认: `w<false>` 少给实参必须放行 (靠默认补齐)。
        native_hir_of_src(
            "template<bool SE, bool HDP = true> struct w;\n\
             template<bool SE, bool HDP> struct w { int x; };\n\
             int f() { w<false> o; o.x = 1; return o.x; }",
        )
        .expect("前置声明带默认、定义省略默认时少实参特化必须放行 (D106)");
        // 非塔缩身份锁: 两个重载只差特化实参, 少给实参靠默认补齐。
        native_hir_of_src(
            "template<bool SE, bool HDP = true> struct w;\n\
             template<bool SE, bool HDP> struct w { int x; };\n\
             int pick(w<false>*); int pick(w<true>*);",
        )
        .expect("少实参特化与另一实参特化的重载不得塌缩成同一签名");
    }

    /// D106 护栏 (1): 默认并回只针对合法元数。定义形参表有 2 个, 使用点给
    /// 3 个实参超出上界, 必须维持干净硬错 (g++: wrong number of template
    /// arguments), 不得因默认并回而放宽。
    #[test]
    fn fwd_class_template_default_merge_keeps_arity_guard() {
        let e = native_hir_of_src(
            "template<bool SE, bool HDP = true> struct w;\n\
             template<bool SE, bool HDP> struct w { int x; };\n\
             int f() { w<false, true, false> o; }",
        )
        .expect_err("实参个数超出形参上界必须报错");
        assert!(e.contains("deduction"), "实得: {e}");
    }

    /// D106 护栏 (2): `a::W` 的默认绝不得串味到同名 `b::W` 的定义 (后者无默认,
    /// `b::W<false>` 元数非法)。`fwd_class_templates` 只按末段裸名建键, 同裸名
    /// 跳命名空间时 `unambiguous()` 为假 -> `apply_fwd_defaults` 不并默认, 维持
    /// 干净硬错 (而非静默代入 `a::W` 的默认把 `b::W<false>` 错接受)。
    #[test]
    fn fwd_class_template_default_not_carried_across_namespaces() {
        let e = native_hir_of_src(
            "namespace a { template<bool SE, bool HDP = true> struct W; template<bool SE, bool HDP> struct W{int x;}; }\n\
             namespace b { template<bool SE, bool HDP> struct W; template<bool SE, bool HDP> struct W{int x;}; }\n\
             int f(){ b::W<false> o; }",
        )
        .expect_err("跳命名空间同裸名: a 的默认实参不得串味到 b 的定义");
        assert!(e.contains("unknown class type"), "实得: {e}");
    }

    /// D107: 类成员函数体内**非限定调用**同名成员时, 若本 TU 另有一个同名
    /// 全局/命名空间**函数模板** (`gcc/wide-int.h` 的 `wi::signop::sign_mask
    /// (const T&)` 与成员 `sign_mask()` 同名), 不得被 `fn_call_site` 的自由模板
    /// 单态化路径劫持。C++ [class.member.lookup]: 非限定名字查找在类作用域即
    /// 命中成员并停止, 外层同名模板被遮蔽。必须放行 (交 sema 成员解析)。
    #[test]
    fn unqualified_member_call_not_hijacked_by_same_name_global_template() {
        // 普通 struct: 成员体内非限定调用同名成员, 外层有竞争全局模板。
        native_hir_of_src(
            "template<typename T> int collision(const T&);\n\
             struct S { int collision() const; int pick() const; };\n\
             int S::collision() const { return -1; }\n\
             int S::pick() const { return collision(); }",
        )
        .expect("非限定成员调用不得被同名全局函数模板劫持 (D107)");
        // 类模板 + 类外定义 (复刻 wide-int 形状): `elt` 内非限定调 `sign_mask()`。
        native_hir_of_src(
            "namespace ns { namespace signop { template<typename T> int sign_mask(const T&); } }\n\
             template<typename storage> class gw { public: int sign_mask() const; int elt(unsigned i) const; };\n\
             template<typename storage> int gw<storage>::sign_mask() const { return -1; }\n\
             template<typename storage> int gw<storage>::elt(unsigned i) const { if(i>=1u) return sign_mask(); return 0; }\n\
             struct st{};\n\
             int run(){ gw<st> x; return x.elt(5); }",
        )
        .expect("类模板类外定义成员的非限定调用不得被同名命名空间模板劫持 (D107)");
    }

    /// D107 护栏: 守卫只作用于非限定 `Ident` 调用; 显式限定名 `ns::tmpl<int>(x)`
    /// 由调用者指定作用域、语义绕过类成员查找, 仍必须走模板单态化 (不得过度抑制)。
    #[test]
    fn qualified_template_call_inside_member_still_monomorphizes() {
        native_hir_of_src(
            "namespace ns2 { template<typename T> int tmpl(T x) { return (int)x * 3; } }\n\
             struct S { int via_qual(int x) const { return ns2::tmpl<int>(x); } };",
        )
        .expect("限定名函数模板调用仍应走模板单态化 (D107 护栏)");
    }

    /// D107 负例: 当前类**无同名成员**、只有外层一个需要 1 参的全局函数模板被
    /// 0 参非限定调用时, 仍必须维持干净硬错 (守卫是精确绕行而非一刀切抑制)。
    #[test]
    fn unqualified_call_with_no_member_still_errors() {
        let e = native_hir_of_src(
            "template<typename T> int sign_mask(const T&);\n\
             struct S { int elt(unsigned i) const { if(i>=1u) return sign_mask(); return 0; } };",
        )
        .expect_err("无同名成员时 0 参调用需 1 参的模板必须报错");
        assert!(e.contains("no matching function"), "实得: {e}");
    }

    /// D107 验牙 (1): **元数匹配的** 0 参竞争全局模板 (t7 形状) —— 这是唯一能把
    /// 成员调用真正劫持成**静默错值**的形态 (全局模板带默认形参 `T=int`、与
    /// 成员同为零参 -> 无守卫时 `deduce_for_call` 能推出实例并劫持)。
    /// 守卫生效时: 普通成员 `collision()` 被 sema 正确解析, 产物里**绝不出现**
    /// 自由模板单态化符号 `__dcc_tplfn_collision_*` (被劫持才会多出它)。
    #[test]
    fn d107_teeth_regular_member_emits_no_free_template_symbol() {
        let names = native_fn_names_of_src(
            "template<typename T = int> int collision() { return 999; }\n\
             struct S { int collision() const { return -1; } int pick() const { return collision(); } };\n\
             int run(){ S s; return s.pick(); }",
        )
        .expect("普通成员被同名零参全局模板遮蔽应放行且解析成功 (D107)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_collision")),
            "非限定成员调用被自由模板劫持, 产物混入单态化符号: {names:?}"
        );
    }

    /// D107 验牙 (2): CodeReview Blocker 同族 —— 成员函数模板 (类内 `Template{FreeFn}`)
    /// 与数据成员被同名 0 参全局模板遮蔽时, **绝不得静默劫持成错值** (即产物里
    /// 不得出现自由模板单态化符号 `__dcc_tplfn_<name>_*`)。当前 sema 尚未解析成员
    /// 函数模板的非限定调用, 会干净硬错 (安全侧); 无论 Ok 还是 Err, 都不得出现
    /// 劫持符号 —— 这条锁死「零静默错值」红线, 与 p1/p2 的接受度局限正交。
    #[test]
    fn d107_teeth_member_template_and_datamember_never_hijacked() {
        for (name, src) in [
            // 成员函数模板被同名**元数匹配**全局模板遮蔽 (p1/p2 族): 无守卫时
            // `f(7)` 会因全局 `f(T)` 推得出 `int` 而被劫持成 `__dcc_tplfn_f_*` (错值 107)。
            (
                "f",
                "template<typename T> int f(T x) { return 107 + (int)x; }\n\
                 struct S { template<typename U> int f(U x) const { return -1; } int g() const { return f(7); } };\n\
                 int run(){ S s; return s.g(); }",
            ),
            // 数据成员遮蔽同名全局模板: `cnt` 是 int, `cnt(1)` 在 g++ 是硬错;
            // 不得被自由模板劫持成 200 的静默错值。
            (
                "cnt",
                "template<typename T> int cnt(const T& x) { return 200 + (int)x; }\n\
                 struct S { int cnt; int g() { return cnt(1); } };\n\
                 int run(){ S s{5}; return s.g(); }",
            ),
        ] {
            match native_fn_names_of_src(src) {
                Ok(names) => assert!(
                    !names.iter().any(|n| n.starts_with(&format!("__dcc_tplfn_{name}_"))),
                    "[{name}] 被自由模板劫持成错值: {names:?}"
                ),
                // 干净硬错 = 安全侧 (无错值), 可接受。
                Err(_) => {},
            }
        }
    }

    /// D107 验牙 (3): CodeReview Major 2/1 —— 基类成员与嵌套类成员被同名全局
    /// 模板遮蔽时, 守卫须沿 `class_bases` 上溯 / 递归登记的嵌套类命中, 交 sema
    /// 正确解析成成员, 产物不得混入劫持符号 `__dcc_tplfn_*`。竞争全局模板一律带
    /// **默认形参 `T=int`** (与成员同为零参), 使「去掉守卫后」`deduce_for_call` 能
    /// 真的推出实例并劫持成静默错值 —— 这样 `starts_with` 断言才真的有牙
    /// (三轮 CodeReview Warning: 无默认形的旧写法撤守卫只会得到硬错、符号本不出现、断言恒真)。
    #[test]
    fn d107_teeth_base_and_nested_member_shadow() {
        // 继承基类成员: `Der::elt` 内非限定 `sign_mask()` 命中基类 `Base::sign_mask()`。
        let names = native_fn_names_of_src(
            "template<typename T = int> int sign_mask() { return 200; }\n\
             struct Base { int sign_mask() const { return -1; } };\n\
             struct Der : Base { int elt(unsigned i) const { if(i>=1u) return sign_mask(); return 0; } };\n\
             int run(){ Der d; return d.elt(5); }",
        )
        .expect("基类成员遮蔽同名全局模板应放行 (D107 Major 2)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_sign_mask")),
            "基类成员调用被自由模板劫持: {names:?}"
        );
        // 嵌套类: `Inner::g` 内非限定 `nm()` 命中 `Inner::nm()`, 外层同名全局模板遮蔽。
        let names = native_fn_names_of_src(
            "template<typename T = int> int nm() { return 200; }\n\
             struct Outer { struct Inner { int nm() const { return -1; } int g() const { return nm(); } } };\n\
             int run(){ Outer::Inner i; return i.g(); }",
        )
        .expect("嵌套类成员遮蔽同名全局模板应放行 (D107 Major 1)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_nm")),
            "嵌套类成员调用被自由模板劫持: {names:?}"
        );
        // **类模板特化作基类** (`struct Der : Base<int>`, gcc `wide-int.h` 一族现场):
        // 成员名表按实例化名建键, 守卫必须用 `instance_class_name` 把源形态基名换算
        // 成实例化键才能命中。锁住二轮 CodeReview 揪出的 Blocker 回归 (无该修复时
        // `gm()` 被同名零参全局模板劫持成 `__dcc_tplfn_gm_*`, 静默错值 200)。
        let names = native_fn_names_of_src(
            "template<typename T = int> int gm() { return 200; }\n\
             template<typename U> struct Base { int gm() const { return -1; } };\n\
             struct Der : Base<int> { int h() const { return gm(); } };\n\
             int run(){ Der d; return d.h(); }",
        )
        .expect("非依赖的类模板特化基类成员也应遮蔽同名全局模板 (D107 Major 2)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_gm")),
            "类模板特化基类成员被自由模板劫持成静默错值: {names:?}"
        );
    }

    /// D107 验牙 (4): 三轮 CodeReview Blocker —— `class_member_names` / `class_bases`
    /// 按**短类名**建键, 同短名但不同作用域的两个类 (`OuterA::Inner` 与 `OuterB::Inner`、
    /// `a::S` 与 `b::S`) 若后写覆盖前写, 守卫会在真正需要遮蔽的那份类上看不到
    /// 成员名 -> 同名零参全局模板劫持成静默错值。现 `index_class` 改用**并集**
    /// (`entry().or_default().extend()`) 而非覆盖。两例均需产物里**不出现**
    /// `__dcc_tplfn_nm` 劫持符号 (撤并集改回覆盖则先写那份被擦、符号重现翻红)。
    #[test]
    fn d107_teeth_same_short_name_across_scopes_not_overwritten() {
        // 跨不同外层类的嵌套同名类: OuterB::Inner 后定义, 不得擦掉 OuterA::Inner 的名集合。
        let names = native_fn_names_of_src(
            "template<typename T = int> int nm() { return 200; }\n\
             struct OuterA { struct Inner { int nm() const { return -1; } int g() const { return nm(); } } };\n\
             struct OuterB { struct Inner { int q() const { return 0; } } };\n\
             int run(){ OuterA::Inner i; return i.g(); }",
        )
        .expect("同短名嵌套类跨外层不应互相擦除守卫真源 (D107 三轮 Blocker)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_nm")),
            "OuterA::Inner::g 的非限定 nm() 被同短名 OuterB::Inner 覆盖守卫真源后劫持成错值: {names:?}"
        );
        // 跳命名空间同名类: b::S 后定义, 不得擦掉 a::S 的名集合。
        let names = native_fn_names_of_src(
            "template<typename T = int> int nm() { return 200; }\n\
             namespace a { struct S { int nm() const { return -1; } int g() const { return nm(); } }; }\n\
             namespace b { struct S { int q() const { return 0; } }; }\n\
             int run(){ a::S i; return i.g(); }",
        )
        .expect("同短名类跳命名空间不应互相擦除守卫真源 (D107 三轮 Blocker)");
        assert!(
            !names.iter().any(|n| n.starts_with("__dcc_tplfn_nm")),
            "a::S::g 的非限定 nm() 被同短名 b::S 覆盖守卫真源后劫持成错值: {names:?}"
        );
    }

    /// D109: 模板**非类型形参默认值**允许依赖 / 限定常量表达式 (GCC `coretypes.h:175-181`
    /// 的 `bitmap_view` 前置声明 `bool has_constant_size = Traits::has_constant_size`)。
    /// 旧实现非类型默认只经 `parse_non_type_value`(字面量专用), 遇限定名落 `Err` →
    /// 整条声明沿顶层容错降级 `CppDecl::Opaque` → sema 硬报 `unsupported opaque
    /// declaration` → 阻塞整个 TU。修法: 非字面量默认复用模板**实参**位置真源
    /// `parse_nt_expr_template_arg`(按结构保留 `TplMember`), 字面量保留既有快路。
    #[test]
    fn d109_nttp_qualified_default_not_downgraded_to_opaque() {
        // ① 真实触发形状 (coretypes.h 逐字): 限定名 NTTP 默认的前置声明必须能降到 native。
        //    撤路由 (回旧 parser) 则本句 Err 含 `opaque` —— 这是 D109 翻牙锚。
        native_hir_of_src(
            "template<typename T> struct array_traits;\n\
             template<typename T, typename Traits = array_traits<T>,\n\
                      bool has_constant_size = Traits::has_constant_size> class bitmap_view;\n\
             int probe() { return 0; }",
        )
        .expect("限定名非类型形参默认的模板前置声明不得降级 Opaque (D109)");
        // ② 依赖默认 + 全显式实参实例化取成员: 解析期按结构保留、显式代入后折叠取成员。
        native_hir_of_src(
            "template<typename T> struct sized { static const bool has_constant_size = true; };\n\
             template<typename T, typename Traits = sized<T>, bool c = Traits::has_constant_size>\n\
             struct view { static const int kind = 40 + (int)c; };\n\
             int probe() { return view<int, sized<int>, true>::kind; }",
        )
        .expect("依赖非类型默认在全显式实参下应可解析并取成员 (D109)");
        // ③ 字面量非类型默认走既有快路 (`at_non_type_literal` 判定), 零回归。
        native_hir_of_src(
            "template<typename T, bool C = true, int N = 42> struct w;\n\
             int probe() { return 0; }",
        )
        .expect("字面量非类型形参默认仍走快路、零回归 (D109)");
        // ④ 以字面量开头、但后面还有运算符的常量式默认 (`= 1 + 1`) —— CodeReview Major
        //    揪出的判据残口: 旧路由只看首 token 会误走快路只吃掉 `1`、残式 `+ 1` 降级
        //    Opaque。补齐与实参位置同款合取 `&& !at_const_expr_nttp_start()` 后送入真源。
        native_hir_of_src(
            "template<typename T, int N = 1 + 1, int M = 8 * 1024> struct w;\n\
             int probe() { return 0; }",
        )
        .expect("字面量开头的常量式非类型默认必须送入真源、不降级 Opaque (D109 Major)");
    }

    /// D109 护栏: 非类型形参默认 `= f()` 是函数调用、不是常量表达式 ([temp.arg.nontype])。
    /// 修法只放行合法依赖常量式, 非常量式必须保持**干净硬错** (降级 Opaque 或解析错均可),
    /// 绝不静默接受成 0 / 错值 —— 守零静默错值红线。
    #[test]
    fn d109_nttp_non_constant_default_stays_hard_error() {
        let e = native_hir_of_src(
            "int f();\n\
             template<typename T, bool B = f()> struct w;\n\
             int probe() { return 0; }",
        )
        .expect_err("非常量表达式非类型形参默认必须保持干净硬错 (D109 护栏)");
        assert!(
            e.contains("opaque")
                || e.contains("non-type")
                || e.contains("template argument")
                || e.contains("constant-expression")
                || e.contains("parse"),
            "非常量默认应干净硬错 (非静默), 实得: {e}"
        );
    }

    /// D110: decl-specifier **以 `typename` 起始** + 限定名 (nested-name-specifier)
    /// 返回类型的**函数** —— GCC `wide-int.h:602` 的 `wi::bit_not`（宏 `UNARY_FUNCTION`
    /// 展开为 `template <typename T> typename wi::binary_traits<T, T>::result_type
    /// bit_not (const T &)`）。旧 `parse_decl` 顶层「自由函数 vs 带类型变量」前瞻扫描
    /// 在「Ident 紧跟 `::`」这段 nested-name-specifier 前缀**不推进游标** → 停在首段
    /// `ns`/`wi`, name_pos 落错、名后是 `::` 而非 `(`, 整条既不像函数也不落变量分支 →
    /// 沿顶层容错降级 `CppDecl::Opaque` → sema 硬报 `unsupported opaque declaration` →
    /// 阻塞整个 TU（generator 探针 top-1 `bit_not` 曾 24 枚）。修法: Ident 分支补一条
    /// 「紧跟 `::` 即视为限定名前缀段、跳过本段」判据, 让游标越过整条限定链落到真正的
    /// declarator 名。触发三条件合取: `typename` 起始 + 限定返回 + 函数 declarator。
    #[test]
    fn d110_typename_qualified_return_fn_not_downgraded_to_opaque() {
        // ① 真实触发形状 (p16, 非依赖): **顶层**普通函数 + `typename` 起始限定返回类型。
        //    declarator 必须在**文件作用域** —— 命名空间体内成员走另一条本就正常的路径、
        //    不经此顶层前瞻支。撤修法 (回旧 parser) 则本句 Err 含 `opaque` —— D110 翻牙锚。
        native_hir_of_src(
            "namespace ns { struct X { typedef int result_type; }; }\n\
             typename ns::X::result_type f();\n\
             int probe() { return 0; }",
        )
        .expect("typename 起始 + 顶层限定非依赖返回类型的函数不得降级 Opaque (D110)");
        // ② 真实触发形状 (p14, template-id 限定): 顶层普通函数 + `typename` 限定模板返回。
        native_hir_of_src(
            "namespace ns { template<typename T> struct traits { typedef int result_type; }; }\n\
             typename ns::traits<int>::result_type q();\n\
             int probe() { return 0; }",
        )
        .expect("typename 起始 + 顶层限定 template-id 返回类型的函数不得降级 Opaque (D110)");
        // ③ 真实形状 (bit_not, 依赖): 顶层函数模板 + `typename` 限定依赖返回类型
        //    (`template <typename T> typename wi::binary_traits<T, T>::result_type bit_not (const T &)`)。
        native_hir_of_src(
            "namespace wi { template<typename T> struct binary_traits { typedef T result_type; }; }\n\
             template<typename T> typename wi::binary_traits<T, T>::result_type bit_not(const T& x) { return x; }\n\
             int probe() { return 0; }",
        )
        .expect("typename 起始 + 顶层限定依赖返回类型的函数模板不得降级 Opaque (D110)");
        // ④ 零回归对照: 同一 `typename` 限定类型落在**形参位** (p18 修前修后均 PASS),
        //    旧 parser 本就走对分支 (形参解析、非本站前瞻路径), 修后照旧放行。
        native_hir_of_src(
            "namespace ns { struct X { typedef int result_type; }; }\n\
             void use(ns::X::result_type p);\n\
             int probe() { return 0; }",
        )
        .expect("限定 typename 类型在形参位应照常放行、零回归 (D110)");
        // ⑤ CodeReview Blocker 锁牙: 「类型关键字起始 + 限定名的类外 / 命名空间限定静态
        //    数据成员定义」(`int Foo::bar = 0;` / `int ns::x = 5;`) 不得被本站 Ident-`::` 推进支
        //    误伤而反降级 Opaque —— 修法必须像 D11 template-id 分支那样先停首段交回类外
        //    定义识别路径 (撤守卫回无判据的 `j+=1;continue` 则本两句同报 opaque)。
        native_hir_of_src(
            "struct Foo { static int bar; };\n\
             int Foo::bar = 0;\n\
             int probe() { return 0; }",
        )
        .expect("类外静态数据成员定义不得被 D110 推进支反降级 Opaque (CodeReview Blocker 锁牙)");
        native_hir_of_src(
            "namespace ns { extern int x; }\n\
             int ns::x = 5;\n\
             int probe() { return 0; }",
        )
        .expect(
            "命名空间限定静态数据成员定义不得被 D110 推进支反降级 Opaque (CodeReview Blocker 锁牙)",
        );
    }

    /// D111: 函数模板**声明符**带默认值的尾部形参 (`signop sgn = SIGNED`) 被调用点**省略**
    /// (GCC `wide-int.h:2224` 的 `wi::neg_p(xi)` 只给 1 个实参)。旧 `deduce_args` 元数闸门
    /// 不看函数形参默认, 把这条 g++ 完全合法的少实参调用判成 `no matching function` 硬拒
    /// (generator 探针 top-1 `neg_p` 曾 24 枚)。
    ///
    /// 修法: parser `parse_param_list` 尝试解析默认表达式, 仅「安全叶子」随 `fn_param_defaults`
    /// 携带到 `TemplateDecl`; `deduce_args` 只在**被省略的每个尾部形参都是已解析默认**时放宽
    /// 元数, 且 native `fn_call_site` 单态化改写时把缺省实参**补齐** (保证值正确、不静默错值)。
    #[test]
    fn d111_defaulted_trailing_fn_param_call_is_deduced_not_rejected() {
        // ① 隐式推导 + 少给带默认尾形参 (neg_p 真实调用形, branch (b)): 撤修法则报
        //    `no matching function` → 本句翻红 (D111 翻牙锚)。
        native_hir_of_src(
            "enum signop { SIGNED, UNSIGNED };\n\
             template<typename T> T widen(const T& x, signop sgn = SIGNED) {\n\
                 if (sgn == SIGNED) return x * 2; return x + 100;\n\
             }\n\
             int probe() { return widen(20); }",
        )
        .expect(
            "函数模板少给带默认尾形参 (隐式推导) 必须可推导、不得报 no matching function (D111)",
        );
        // ② 显式模板实参 + 少给带默认尾形参 (branch (a))。
        native_hir_of_src(
            "enum signop { SIGNED, UNSIGNED };\n\
             template<typename T> T widen(const T& x, signop sgn = SIGNED) {\n\
                 if (sgn == SIGNED) return x * 2; return x + 100;\n\
             }\n\
             long probe() { return widen<long>(5); }",
        )
        .expect("函数模板少给带默认尾形参 (显式模板实参) 必须可推导、不得报 no matching function (D111)");
        // ③ 反向锁牙 (防过度放宽): 尾形参**无默认**、调用少给实参, g++ 硬错, dcc 也必须
        //    维持 no matching function —— 若闸门对无默认少实参也放宽就是静默错值。
        native_hir_of_src(
            "template<typename T> T f(const T& x, int s) { return x + s; }\n\
             int probe() { return f(20); }",
        )
        .expect_err("无默认尾形参的少实参调用必须仍硬拒 (D111 防过度放宽锁牙)");
        // ④ 反向锁牙 (防安全叶子守卫失效): 默认表达式**引用本函数形参** (`int b = a`) 时,
        //    在调用点原样补齐会把被调方形参名当调用方变量 -> 静默错值, 故 parser 必须将其
        //    判为不可解析默认 (None) -> deduce 不放宽 -> 仍硬拒。
        native_hir_of_src(
            "template<typename T> T f(const T& a, T b = a) { return a + b; }\n\
             int probe() { return f(20); }",
        )
        .expect_err("引用形参的默认实参不得被当作可补齐默认 (D111 安全叶子守卫锁牙)");
        // ⑤ CodeReview Blocker B-1 锁牙 (防静默错值): 形参表含**变参包**且其后非包形参
        //    **无默认**、被调用点省略 (`g()` 对 `T... pack, int tail`)。旧 deduce 元数 gate
        //    遇包整体旁路、循环内 continue 不校验即放行 -> native 补不出 tail -> 读垃圾静默错
        //    值; 修后 deduce 对含包模板的省略一律剔除候选 -> 与 g++ 同为干净硬拒。
        native_hir_of_src(
            "template<typename... T> int g(T... pack, int tail) { (void)sizeof...(pack); return tail * 10; }\n\
             int probe() { return g(); }",
        )
        .expect_err("含变参包时省略无默认尾形参必须硬拒、绝不放宽到静默错值 (D111 B-1 锁牙)");
        // ⑥ CodeReview Blocker B-2 锁牙 (防静默错值): 默认表达式**引用本模板非类型形参名**
        //    (`template<int N> ... int b = N`)。旧安全叶子只排除「本函数形参名」、把 `N` 当裸
        //    Ident 携带到调用点、由调用方作用域求值 (若调用方恰有同名 `N` 就取错值)。修后
        //    parser 排除 cur_nttp_names、且非编译期常量 Ident 一律折不成字面量 -> 记 None 硬拒。
        native_hir_of_src(
            "template<int N> int pick(int a, int b = N) { return a * 10 + b; }\n\
             int probe() { return pick<7>(1); }",
        )
        .expect_err("默认引用模板非类型形参名不得携带到调用点求值 (D111 B-2 锁牙)");
    }

    /// D112 机制一: 类内成员 typedef / using 别名 (`using iterator = T*;`、别名链
    /// `using alias2 = value_type;`) 被**非静态数据成员**的类型引用。旧 `build_class_members`
    /// 把成员 typedef 迟至第 3 遍登记, 而数据成员在第 1 遍就 `convert_type` 解析, 于是
    /// `iterator m_base;` 查不到 `iterator` → `unknown class type: iterator` (GCC `vec.h:2424`
    /// `array_slice<T>::iterator m_base;`, generator 探针曾现 top-1 `unknown class type: T`)。
    ///
    /// 修法: 仿 D20/D31 在数据成员遍前加 pass0c, 前置登记被数据成员类型引用的成员 typedef
    /// (别名链迭代到不动点), best-effort、不重复 push、绝不静默错值。
    #[test]
    fn d112_member_typedef_used_as_data_member_type_is_registered_before_fields() {
        // ① 非模板类: 成员别名 (含别名链) 作数据成员类型。撤 pass0c 则 build_class_members
        //    报 `unknown class type` → 本句翻红 (D112 翻牙锚)。
        native_hir_of_src(
            "struct H { using vt = int; using pt = int*; using al = vt;\n\
                 vt a; pt p; al b; };\n\
             int probe() { return 0; }",
        )
        .expect("成员别名 (含别名链) 作数据成员类型必须在字段遍前登记 (D112 机制一)");
        // ② 模板类真形 (对应 GCC vec.h array_slice<T>): 成员别名 `iterator = T*` 作数据
        //    成员类型, 且该类型参与成员函数体求值。
        native_hir_of_src(
            "template<typename T> struct slice {\n\
                 using value_type = T; using iterator = T*;\n\
                 iterator m_base; value_type m_val;\n\
                 T get() const { return *m_base + m_val; }\n\
             };\n\
             int probe() { return 0; }",
        )
        .expect("模板类成员别名 (T*) 作数据成员类型必须可解析 (D112 机制一 vec.h 真形)");
        // ③ 零回归对照: 成员别名只作**函数返回类型** (pass3 本就能解析, 非本站数据成员路径),
        //    修前修后均放行, 不得因 pass0c 前置登记而回归。
        native_hir_of_src(
            "struct R { using vt = int; vt f() { return 0; } };\n\
             int probe() { return 0; }",
        )
        .expect("成员别名作函数返回类型照常放行、零回归 (D112)");
    }

    /// D87: 只差首参**所指 const** 的两个重载, 在 sema 的类型层就必须是两个类型值。
    ///
    /// 这一条打的是「parser → convert_type → 符号表」整条桥: 解析器给了 cv 但
    /// 符号表拿不到, 后面选错支与同名重复定义就都救不回来。
    #[test]
    fn d87_overloads_differ_by_pointee_cv_in_the_symbol_table() {
        // 夹具 `p1.cpp` 的逐字形状 (含 libc 原型与调用点) —— 本缺陷的真实现场就有
        // 调用点, 只写两个定义不足以跨过完整管线。
        let src = b"extern \"C\" int printf(const char *, ...);\n\
                    struct S { unsigned used; };\n\
                    inline unsigned g(const S *s) { return s->used; }\n\
                    inline unsigned g(S *s) { return s->used + 1u; }\n\
                    static S so;\n\
                    int main() { S *p = &so; return (int)g(p); }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("hir");
        let gs: Vec<&CxxSymbol> = sema
            .symbols()
            .iter()
            .filter(|s| s.name == "g" && s.kind == CxxSymbolKind::Function)
            .collect();
        assert_eq!(gs.len(), 2, "两支 g 都得在符号表里");
        let cv_of = |s: &CxxSymbol| match &s.ty {
            CxxType::Function { params, .. } => match &params[0] {
                CxxType::Pointer { to_cv, .. } => *to_cv,
                other => panic!("g 的首参不是指针: {other:?}"),
            },
            other => panic!("g 的符号类型不是 Function: {other:?}"),
        };
        assert_eq!(
            gs.iter().map(|s| cv_of(s)).collect::<Vec<_>>(),
            vec![CvBits::CONST, CvBits::NONE],
            "两支 g 在符号表里必须是两个不同的类型值 (按声明顺序: const 支、非 const 支)"
        );
        // 类型身份分家必须一直带到链接名: 同名两个定义 = 链接期 multiple definition。
        let n0 = crate::cpp::lower_ir::symbol_link_name(sema.symbols(), gs[0]);
        let n1 = crate::cpp::lower_ir::symbol_link_name(sema.symbols(), gs[1]);
        assert_ne!(n0, n1, "只差所指 cv 的两支不得修饰出同一个链接名");
        // 发射层走的是同一个真源: 最终 IR 里的两个函数定义也必须分家。
        let mut p2 = CppParser::new(src, "test.cpp");
        let decls2 = p2.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls2).expect("native lower");
        let emitted: Vec<String> = out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) if f.name.name.starts_with('g') => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(emitted.len(), 2, "两支 g 的定义都得发射: {emitted:?}");
        assert_ne!(emitted[0], emitted[1], "发射名未分家: {emitted:?} (应为 {n0}/{n1})");
    }

    #[test]
    fn lower_free_function_native() {
        let src = b"int add(int a, int b) { return a + b; }\n\
int main() { return add(1, 2); }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("native lower");
        // 至少应该有 add 和 main 两个函数 + 没有额外 struct
        let fn_count = out
            .prog
            .decls
            .iter()
            .filter(|d| matches!(d, ast::Decl::Func(_)))
            .count();
        assert_eq!(fn_count, 2);
    }

    /// D67: 外部函数声明的变参身份必须来自**类型层**, 不是「形参个数」的猜测。
    ///
    /// 旧写法 `is_variadic = params.is_empty()` 在两个方向上都是反的:
    /// `int e_var(const char*, ...)` 有一个形参 → 判成非变参; `int e_zero()`
    /// 零个形参 → 判成变参 (非变参调用的 float 实参会被错误促升)。
    #[test]
    fn extern_decl_variadic_comes_from_the_type_layer() {
        let src = b"extern \"C\" int e_var(const char *fmt, ...);\n\
                    extern \"C\" int e_zero();\n\
                    extern \"C\" int e_one(float f);\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let mut sema = Sema::new();
        sema.build_hir_from_decls(&decls).expect("hir");
        let symbols = sema.symbols();
        let decl_of = |name: &str| match build_extern_func_decl(name, symbols) {
            ast::Decl::Func(f) => f,
            other => panic!("{name}: 期望函数声明, 实得 {other:?}"),
        };

        let var = decl_of("e_var");
        assert!(var.is_variadic, "`const char*, ...` 必须是变参");
        assert_eq!(var.params.len(), 1, "`...` 不得作为形参进原型");
        let zero = decl_of("e_zero");
        assert!(!zero.is_variadic, "零形参原型不是变参");
        assert_eq!(zero.params.len(), 0);
        let one = decl_of("e_one");
        assert!(!one.is_variadic, "单形参非变参原型不是变参");
        assert_eq!(one.params.len(), 1);
    }

    /// D62: 全局聚合静态初值必须能表示 `dtable` 形状 —— handler 槽是函数名
    /// 衰减出的 `AddrOf`(指向发射名 `do_x`), length 槽是 parser 已折的
    /// `sizeof "x" - 1` = 1。旧行为: 一个成员不可表示就整个聚合被拒。
    #[test]
    fn d62_agg_static_init_fnptr_and_string_sizeof_are_representable() {
        let src = b"typedef int (*handler)(int);\n\
                    struct S { handler h; unsigned short len; };\n\
                    int do_x(int x) { return x + 1; }\n\
                    static const S t[] = { { do_x, sizeof \"x\" - 1 } };\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("dtable 形状应可链接期表示");
        // 取全局 `t` 的定义初值: InitList[ struct ] -> struct InitList[ handler, len ]。
        let t_init = out
            .prog
            .decls
            .iter()
            .find_map(|d| match d {
                ast::Decl::Var(v) if v.name.name == "t" => v.init.clone(),
                _ => None,
            })
            .expect("应有全局 t");
        let elem0 = match &t_init {
            ast::Expr::InitList { inits, .. } => inits,
            other => panic!("t 初值应为 InitList, 实得 {other:?}"),
        };
        let struct_fields = match &elem0[0] {
            ast::InitItem::Expr(ast::Expr::InitList { inits, .. }) => inits,
            other => panic!("t[0] 应为结构体 InitList, 实得 {other:?}"),
        };
        // handler 槽: AddrOf(Ident "do_x") —— 发射名就是源名 (文件作用域无重载对手)。
        match &struct_fields[0] {
            ast::InitItem::Expr(ast::Expr::AddrOf { e, .. }) => match e.as_ref() {
                ast::Expr::Ident { name, .. } => {
                    assert_eq!(name.name, "do_x", "函数指针槽必须指向 do_x 的发射名")
                },
                other => panic!("AddrOf 内层应为 Ident, 实得 {other:?}"),
            },
            other => panic!("handler 槽应为 AddrOf, 实得 {other:?}"),
        }
        // length 槽: parser 把 `sizeof "x" - 1` 折成字面量 1。
        match &struct_fields[1] {
            ast::InitItem::Expr(ast::Expr::Int { v, .. }) => {
                assert_eq!(*v, 1, "sizeof \"x\" - 1 应折成 1")
            },
            other => panic!("length 槽应为 Int 字面量, 实得 {other:?}"),
        }
    }

    /// D62 护栏: 名字解析不出唯一目标时 **绝不猜** —— 两个不同发射名的同名
    /// 重载 (`do_x(int)` / `do_x(char)`) 作为函数指针初值是歧义的, 必须仍
    /// 拒收 (报不可表示), 不能随手挑一个地址发出去。
    #[test]
    fn d62_ambiguous_fnptr_overload_refuses_static_init() {
        let src = b"typedef int (*handler)(int);\n\
                    struct S { handler h; };\n\
                    int do_x(int x) { return x; }\n\
                    int do_x(char c) { return c; }\n\
                    static const S t[] = { { do_x } };\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let err = lower_decls_native(&decls)
            .err()
            .expect("歧义函数名初值必须被拒 (绝不猜一个地址)");
        assert!(
            matches!(&err, NativeError::Unsupported(m) if m.contains("not representable")),
            "应为 not-representable 拒收, 实得 {err:?}"
        );
    }

    // === D192: 链接期 `sizeof` / `offsetof` 折叠 ([expr.sizeof] / [cmacro]/4) ===

    /// 把初值里所有**整数常量**按书写序摊平 (数组/结构体逐层展开)。
    fn d192_init_ints(init: &ast::Expr) -> Vec<i128> {
        match init {
            ast::Expr::Int { v, .. } => vec![*v],
            ast::Expr::InitList { inits, .. } => inits
                .iter()
                .map(|it| match it {
                    ast::InitItem::Expr(e) | ast::InitItem::Designated { value: e, .. } => e,
                })
                .flat_map(d192_init_ints)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// 走真实入口编译, 取全局 `name` 的链接期初值常量表。
    ///
    /// 期望值一律取自 **g++** (同一段源码在 g++ 下把表读出来比对), 不是按心算写死:
    /// 这张表存在的意义就是「dcc 算出的尺寸 == g++ 算出的尺寸」。
    fn d192_fold(src: &str, name: &str) -> Vec<i128> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().unwrap_or_else(|e| panic!("parse: {e:?}"));
        let out = lower_decls_native(&decls)
            .unwrap_or_else(|e| panic!("{name}: 初值应可链接期表示, 实得 {e}"));
        let init = out
            .prog
            .decls
            .iter()
            .find_map(|d| match d {
                ast::Decl::Var(v) if v.name.name == name => v.init.clone(),
                _ => None,
            })
            .unwrap_or_else(|| panic!("应有全局 {name}"));
        d192_init_ints(&init)
    }

    /// 期望初值**折不出来** (fail-loud 契约): 必须报 not-representable, 绝不零初始化。
    fn d192_refuses(src: &str) {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().unwrap_or_else(|e| panic!("parse: {e:?}"));
        let err = lower_decls_native(&decls)
            .err()
            .expect("折不出来的 sizeof 必须被拒 (绝不静默零初始化)");
        assert!(
            matches!(&err, NativeError::Unsupported(m) if m.contains("not representable")),
            "应为 not-representable 拒收, 实得 {err:?}"
        );
    }

    /// D192 主案: 全局表的元素是 `sizeof(类)`。
    ///
    /// 旧行为: parse 期的 sizeof 表只认标量 (类布局那时还不存在), 于是
    /// `unsigned long A[] = { sizeof(S) };` 在 `cpp_static_initializer` 返回 `None`,
    /// 被调用方按「不可链接期表示」**拖死整个 TU** —— libcpp 的
    /// `scripts/cpp_abi_layout_gcc_diff.sh` 全部输入都是这个形状。
    #[test]
    fn d192_sizeof_class_folds_into_link_time_init() {
        let v = d192_fold(
            "struct S { int a; char b; long c; };\n\
             unsigned long A[] = { sizeof(S) };\n",
            "A",
        );
        assert_eq!(v, vec![16], "g++: sizeof(S)={{int,char,long}} = 16");
    }

    /// 同一条尺寸必须与**运行期** `sizeof` (`HirExprKind::SizeOf`) 一致: 两者共用
    /// `IrLowerer::size_of_cxx_type`, 这里锁住 union 那一支 —— `ast::Type` 从字段
    /// 推出来的 union 尺寸不含尾部补齐, 布局层含 (g++ 16 / 字段推 9)。
    ///
    /// 数组元素是 union 时也要按**对象尺寸**乘 (`sizeof u_arr` = 3×16), 而不是
    /// 按字段推出的 3×9; 类型位置的 `union U` 是 elaborated-type-specifier
    /// ([dcl.type.elab]), 名字解析要先剥掉关键字。
    #[test]
    fn d192_sizeof_union_uses_layout_not_field_sum() {
        let v = d192_fold(
            "union U { char c[9]; long l; };\n\
             U u_arr[3];\n\
             unsigned long A[] = { sizeof(U), sizeof(union U), sizeof u_arr };\n",
            "A",
        );
        assert_eq!(v, vec![16, 16, 48], "g++: sizeof(U)=16, sizeof(U[3])=48");
    }

    /// typedef 别名的类、枚举 (无 Enum 变体, 由类型符号解析到底层整数)。
    #[test]
    fn d192_sizeof_typedef_class_and_enum() {
        let v = d192_fold(
            "typedef struct { int a; char b; long c; } T;\n\
             enum E { EA, EB };\n\
             unsigned long A[] = { sizeof(T), sizeof(E) };\n",
            "A",
        );
        assert_eq!(v, vec![16, 4], "g++: sizeof(T)=16, sizeof(E)=4");
    }

    /// `offsetof`: 基类字段 (展平布局) 与 typedef 别名两种形态。
    #[test]
    fn d192_offsetof_base_field_and_typedef_alias() {
        let v = d192_fold(
            "struct B { int x; long y; };\n\
             struct D : B { char c; };\n\
             typedef D DA;\n\
             unsigned long A[] = { offsetof(D, y), offsetof(DA, y), sizeof(D), offsetof(struct B, x) };\n",
            "A",
        );
        assert_eq!(v, vec![8, 8, 24, 0], "g++: offsetof(D,y)=8, sizeof(D)=24");
    }

    /// 数组层: 已知边界 (含嵌套) 与「元素是类」的数组; 指针 (含指向类)。
    ///
    /// 元素个数取自**符号表里的对象类型** (`sizeof s_arr` / `sizeof m`) 与 typedef
    /// 别名 (`sizeof SA`), 而不是类型位置的 `S[3]` —— 后者是带数组声明符的
    /// type-id, `parse_mangle_type` 只吃 elaborated `struct Tag` 而无法消费 `[3]`,
    /// 整条初值在 parse 期就落空 (与 D192 的折叠无关, 属解析器的 type-id 缺口)。
    #[test]
    fn d192_sizeof_nested_array_and_pointer_to_class() {
        let v = d192_fold(
            "struct S { int a; char b; long c; };\n\
             typedef S SA[3];\n\
             int m[3][4];\n\
             S s_arr[3];\n\
             S *p;\n\
             unsigned long A[] = { sizeof(m), sizeof s_arr, sizeof(SA), sizeof(p), sizeof(S*), sizeof(char*) };\n",
            "A",
        );
        assert_eq!(v, vec![48, 48, 48, 8, 8, 8], "g++: 三层数组都是 48");
    }

    /// 标量/字符串的 parse 期折叠**必须保持** (本任务只补 class 那一格, 不能把
    /// 已经能折的形态改成不折 —— 那会让今天的 libcpp 语料重新卡在别处)。
    #[test]
    fn d192_scalar_sizeof_still_folds_at_parse_time() {
        let v = d192_fold(
            "unsigned long A[] = { sizeof(int), sizeof(long), sizeof(long double), sizeof(int*), sizeof \"abc\" };\n",
            "A",
        );
        assert_eq!(v, vec![4, 8, 16, 8, 4], "g++: LP64 标量宽度 + 字符串含 \\0");
    }

    /// sizeof 嵌在**算术**里: 折叠能力必须与顶层初值一致 (const_init_int 那一路)。
    #[test]
    fn d192_sizeof_inside_arithmetic_folds() {
        let v = d192_fold(
            "struct S { int a; char b; long c; };\n\
             unsigned long A[] = { sizeof(S) - 1, sizeof(S) + 1, (unsigned long)sizeof(S) << 3, offsetof(S, c) * 2 };\n",
            "A",
        );
        assert_eq!(v, vec![15, 17, 128, 16]);
    }

    /// sizeof 嵌在**嵌套聚合**初值里: `aggregate_element_ty` 递推的字段/元素类型
    /// 决定发射宽度, 表项必须是 8 字节槽 (值本身由布局层给出)。
    #[test]
    fn d192_sizeof_inside_nested_aggregate_init() {
        let v = d192_fold(
            "struct S { int a; char b; long c; };\n\
             struct W { unsigned long n; char pad; };\n\
             const W tabs[] = { { sizeof(S), 0 }, { offsetof(S, c), 0 } };\n",
            "tabs",
        );
        assert_eq!(v, vec![16, 0, 8, 0]);
    }

    /// `sizeof 表达式` ([expr.sizeof]/1 的第二形): 全局对象本体、它的成员、
    /// 下标/解引用 —— 类型从符号表唯一解析得到时才折。
    ///
    /// 对象声明用 `extern`: 命名空间作用域的**类对象定义**要走运行期构造
    /// (`register_global_dynamic_init` → `.init_array`), 那是另一个未建模项, 会把
    /// 本用例拖到与 sizeof 折叠无关的报错点上。
    #[test]
    fn d192_sizeof_of_expr_operands_from_symbol_table() {
        let v = d192_fold(
            "struct S { int a; char b; long c; };\n\
             extern S g_s;\n\
             extern S g_arr[4];\n\
             S *g_p;\n\
             unsigned long A[] = { sizeof g_s, sizeof g_s.c, sizeof g_arr[1], sizeof *g_p, sizeof g_p->c };\n",
            "A",
        );
        assert_eq!(v, vec![16, 8, 16, 16, 8], "g++: S=16, S::c=8");
    }

    /// fail-loud 边界: 操作数类型**拿不到** (函数调用结果) 时仍按不可表示拒收,
    /// 不猜宽度。g++ 接受 `sizeof f()` (=4), dcc 目前把这条留给「类型可解析」之外
    /// 的形态 —— 宁可整条初值报错, 也不能发一个猜出来的数。
    #[test]
    fn d192_unresolvable_sizeof_operand_still_refuses() {
        d192_refuses(
            "int f();\n\
             unsigned long A[] = { sizeof(f()) };\n",
        );
    }

    #[test]
    fn lower_plain_class_native() {
        // Stage 3 基础: class 定义 + 成员函数 + 构造函数 (框架验证)
        // 隐式 this->field 访问和 sizeof(class) 留到 Stage 4,
        // 这里只验证 struct + 函数签名走通
        let src = b"\
class Point {\n\
public:\n\
    int x;\n\
    int y;\n\
    Point() {}\n\
    int dummy() { return 42; }\n\
};\n\
int global = 0;\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("native lower");
        // 应该有 1 个 struct (Point)
        let struct_count = user_struct_count(&out);
        assert_eq!(struct_count, 1);
        // 至少 2 个函数 (ctor + dummy = 2)
        let fn_count = out
            .prog
            .decls
            .iter()
            .filter(|d| matches!(d, ast::Decl::Func(_)))
            .count();
        assert!(fn_count >= 2, "expected at least 2 functions, got {}", fn_count);
    }

    #[test]
    fn lower_single_inheritance_native() {
        // Stage 4: 单继承 - 验证基类字段被展平到派生类 struct
        let src = b"\
class Base {\n\
public:\n\
    int b;\n\
};\n\
class Derived : public Base {\n\
public:\n\
    int d;\n\
    Derived() {}\n\
};\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 2 个 struct (Base + Derived)
        let struct_count = user_struct_count(&out);
        assert_eq!(struct_count, 2);

        // 找到 Derived 的 struct 定义，验证包含基类字段 b
        let derived_struct = out.prog.decls.iter().find_map(|d| match d {
            ast::Decl::StructDef(sd) if sd.name.name == "Derived" => Some(sd),
            _ => None,
        });
        assert!(derived_struct.is_some(), "Derived struct not found");
        let sd = derived_struct.unwrap();
        // Derived 应该有 2 个字段: b (from Base) + d (自己)
        assert_eq!(sd.fields.len(), 2);
        assert_eq!(sd.fields[0].name, "b");
        assert_eq!(sd.fields[0].offset, 0);
        assert_eq!(sd.fields[1].name, "d");
        assert_eq!(sd.fields[1].offset, 4);
    }

    #[test]
    fn lower_multiple_inheritance_native() {
        // Stage 4: 多重非虚继承 - 验证两个基类都被展平
        let src = b"\
class A {\n\
public:\n\
    int a;\n\
};\n\
class B {\n\
public:\n\
    double b;\n\
};\n\
class C : public A, public B {\n\
public:\n\
    int c;\n\
    C() {}\n\
};\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("native lower");

        // 找到 C 的 struct 定义
        let c_struct = out.prog.decls.iter().find_map(|d| match d {
            ast::Decl::StructDef(sd) if sd.name.name == "C" => Some(sd),
            _ => None,
        });
        assert!(c_struct.is_some(), "C struct not found");
        let sd = c_struct.unwrap();
        // C 应该有 3 个字段: a (from A) + b (from B) + c (自己)
        assert_eq!(sd.fields.len(), 3);
        assert_eq!(sd.fields[0].name, "a");
        assert_eq!(sd.fields[0].offset, 0);
        assert_eq!(sd.fields[1].name, "b");
        // B 对齐到 8 字节，所以 b 的 offset 是 8
        assert_eq!(sd.fields[1].offset, 8);
        assert_eq!(sd.fields[2].name, "c");
        assert_eq!(sd.fields[2].offset, 16);
    }

    #[test]
    fn native_supported_allows_non_virtual_inheritance() {
        // Stage 4: 非虚继承应该被 native_supported 接受
        let src = b"\
class Base { int x; };\n\
class Derived : public Base { int y; };\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "non-virtual inheritance should be supported");
    }

    #[test]
    fn lower_virtual_class_builds_vtable() {
        let src = b"\
class Base {\n\
public:\n\
    virtual int value() { return 1; }\n\
    Base() {}\n\
};\n\
class Derived : public Base {\n\
public:\n\
    int value() override { return 2; }\n\
    Derived() {}\n\
};\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");
        assert_eq!(out.vtables.len(), 2);
        assert!(out.vtables.iter().all(|(_, entries)| entries.len() >= 3));
        assert!(out
            .vtables
            .iter()
            .flat_map(|(_, entries)| entries)
            // vtable 槽里是成员函数的**链接名** (`<Class>_<method>`,
            // 见 lower_ir::symbol_link_name), 不是源语言裸名 `value`。
            .any(|entry| matches!(entry, crate::cpp::lower_ir::VTableEntry::SymAddr(name) if name.ends_with("value"))));
    }

    #[test]
    fn native_supported_allows_virtual_inheritance() {
        // Stage 6: 虚继承应该被 native_supported 接受
        let src = b"\
class Base { int x; };\n\
class Derived : public virtual Base { int y; };\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "virtual inheritance should be supported in Stage 6");
    }

    #[test]
    fn lower_virtual_inheritance_native() {
        // Stage 6: 简单虚继承 - 验证类能正确 lowering
        let src = b"\
class Base {\n\
public:\n\
    virtual int value() { return 1; }\n\
    int x;\n\
    Base() {}\n\
};\n\
class Derived : public virtual Base {\n\
public:\n\
    int y;\n\
    Derived() {}\n\
};\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 2 个 struct (Base + Derived)
        let struct_count = user_struct_count(&out);
        assert_eq!(struct_count, 2);

        // 找到 Derived 的 struct 定义
        let derived_struct = out.prog.decls.iter().find_map(|d| match d {
            ast::Decl::StructDef(sd) if sd.name.name == "Derived" => Some(sd),
            _ => None,
        });
        assert!(derived_struct.is_some(), "Derived struct not found");
        let sd = derived_struct.unwrap();

        // Derived 应该包含基类字段 x (virtual base) 和自己的字段 y
        // 注意: 虚基类字段在末尾
        let has_x = sd.fields.iter().any(|f| f.name == "x");
        let has_y = sd.fields.iter().any(|f| f.name == "y");
        assert!(has_x, "Derived should have field x (from virtual Base)");
        assert!(has_y, "Derived should have field y");

        // vtable 应该有 vbase offset 条目
        assert!(!out.vtables.is_empty());
    }

    #[test]
    fn lower_diamond_virtual_inheritance_native() {
        // Stage 6: 菱形虚继承
        let src = b"\
class A {\n\
public:\n\
    virtual void foo() {}\n\
    int a;\n\
    A() {}\n\
};\n\
class B : public virtual A {\n\
public:\n\
    int b;\n\
    B() {}\n\
};\n\
class C : public virtual A {\n\
public:\n\
    int c;\n\
    C() {}\n\
};\n\
class D : public B, public C {\n\
public:\n\
    int d;\n\
    D() {}\n\
};\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 4 个 struct (A, B, C, D)
        let struct_count = user_struct_count(&out);
        assert_eq!(struct_count, 4);

        // 找到 D 的 struct 定义
        let d_struct = out.prog.decls.iter().find_map(|d| match d {
            ast::Decl::StructDef(sd) if sd.name.name == "D" => Some(sd),
            _ => None,
        });
        assert!(d_struct.is_some(), "D struct not found");
        let sd = d_struct.unwrap();

        // D 应该包含字段: b (from B), c (from C), d (自己), a (from virtual A)
        let has_a = sd.fields.iter().any(|f| f.name == "a");
        let has_b = sd.fields.iter().any(|f| f.name == "b");
        let has_c = sd.fields.iter().any(|f| f.name == "c");
        let has_d = sd.fields.iter().any(|f| f.name == "d");
        assert!(has_a, "D should have field a (from virtual A)");
        assert!(has_b, "D should have field b (from B)");
        assert!(has_c, "D should have field c (from C)");
        assert!(has_d, "D should have field d");

        // 验证 vtable 存在
        assert!(!out.vtables.is_empty());
    }

    // === Stage 7: RTTI 测试 ===

    #[test]
    fn native_supported_allows_typeid() {
        // Stage 7: typeid 应该被 native_supported 接受
        let src = b"\
class Foo { int x; };\n\
void test() { typeid(Foo); }\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "typeid should be supported in Stage 7");
    }

    #[test]
    fn native_supported_allows_dynamic_cast() {
        // Stage 7: dynamic_cast 应该被 native_supported 接受
        let src = b"\
class Base { virtual void foo() {} };\n\
class Derived : public Base {};\n\
void test(Base* b) { dynamic_cast<Derived*>(b); }\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "dynamic_cast should be supported in Stage 7");
    }

    #[test]
    fn lower_typeid_emits_typeinfo_symbol() {
        // 验证 typeid 表达式会生成 typeinfo 符号（在 rodata 中）
        let src = b"\
class Foo {\n\
public:\n\
    virtual void bar() {}\n\
    Foo() {}\n\
};\n\
void* test() {\n\
    void* p = (void*)typeid(Foo);\n\
    return p;\n\
}\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // rodata 中应该有 _ZTI 开头的 typeinfo 符号
        let has_typeinfo = out.rodata.iter().any(|s| s.starts_with("_ZTI"));
        assert!(has_typeinfo, "should have typeinfo symbol in rodata");

        // 验证程序里声明了 typeinfo 符号: 布局已登记的类会直接发射 **weak
        // 定义** (`_ZTI3Foo` 作为可合并的弱符号对象), 只有布局未登记的类才
        // 落到 `_ZTI*` extern 兜底声明。两者都能满足多 TU weak 链接。
        let has_typeinfo_decl = out.prog.decls.iter().any(|d| match d {
            ast::Decl::Var(vd) => vd.name.name.starts_with("_ZTI") && (vd.is_extern || vd.is_weak),
            _ => false,
        });
        assert!(
            has_typeinfo_decl,
            "should declare the typeinfo symbol (weak definition or extern)"
        );
    }

    #[test]
    fn lower_dynamic_cast_polymorphic() {
        // 验证多态类型的 dynamic_cast 能正确 lowering
        let src = b"\
class Base {\n\
public:\n\
    virtual int value() { return 1; }\n\
    Base() {}\n\
};\n\
class Derived : public Base {\n\
public:\n\
    int value() override { return 2; }\n\
    Derived() {}\n\
};\n\
Derived* test(Base* b) {\n\
    return dynamic_cast<Derived*>(b);\n\
}\n\
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有函数（test + 构造函数等）
        let fn_count = out
            .prog
            .decls
            .iter()
            .filter(|d| matches!(d, ast::Decl::Func(_)))
            .count();
        assert!(fn_count >= 1, "should have at least test function");

        // rodata 中应该有 typeinfo 符号（src 和 dst 两个）
        let typeinfo_count = out.rodata.iter().filter(|s| s.starts_with("_ZTI")).count();
        assert!(typeinfo_count >= 2, "should have at least 2 typeinfo symbols (src and dst)");
    }

    // === Stage 8: 模板测试 ===

    #[test]
    fn native_supported_allows_templates() {
        // Stage 8: 模板声明应该被 native_supported 接受
        let src = b"\
template <typename T> class Box { public: T value; };
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "templates should be supported in Stage 8");
    }

    #[test]
    fn lower_class_template_simple() {
        // Stage 8: 简单类模板实例化（从变量声明触发）
        let src = b"\
template <typename T>
struct Box {
    T value;
};
int test() {
    Box<int> b;
    b.value = 42;
    return b.value;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有实例化的模板类 struct
        let has_template_class = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name.starts_with("__dcc_template_Box"),
            _ => false,
        });
        assert!(has_template_class, "should have instantiated template class");

        // 应该有 test 函数
        let has_test_fn = out.prog.decls.iter().any(|d| match d {
            ast::Decl::Func(fd) => fd.name.name == "test",
            _ => false,
        });
        assert!(has_test_fn, "should have test function");
    }

    #[test]
    fn lower_class_template_global_var() {
        // Stage 8: 从全局变量触发类模板实例化
        let src = b"\
template <typename T>
struct Pair {
    T first;
    T second;
};
Pair<int> global_pair;
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有实例化的模板类 struct
        let has_template_class = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name.starts_with("__dcc_template_Pair"),
            _ => false,
        });
        assert!(has_template_class, "should have instantiated Pair<int> class");
    }

    #[test]
    fn lower_class_template_multiple_params() {
        // Stage 8: 多类型参数的类模板
        let src = b"\
template <typename T, typename U>
struct Tuple2 {
    T first;
    U second;
};
Tuple2<int, double> global_tuple;
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有实例化的模板类 struct
        let has_template_class = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name.starts_with("__dcc_template_Tuple2"),
            _ => false,
        });
        assert!(has_template_class, "should have instantiated Tuple2<int, double> class");
    }

    #[test]
    fn lower_class_template_inheritance() {
        // Stage 8: 模板基类的继承
        let src = b"\
template <typename T>
class Base {
public:
    T base_value;
};
class Derived : public Base<int> {
public:
    int derived_value;
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 Derived struct
        let has_derived = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name == "Derived",
            _ => false,
        });
        assert!(has_derived, "should have Derived class");

        // 应该有实例化的 Base<int> class
        let has_base = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name.starts_with("__dcc_template_Base"),
            _ => false,
        });
        assert!(has_base, "should have instantiated Base<int> class");
    }

    #[test]
    fn lower_function_template_explicit() {
        // Stage 8: 显式指定模板实参的函数模板调用
        let src = b"\
template <typename T>
T identity(T x) {
    return x;
}
int test() {
    return identity<int>(42);
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有函数（test + 实例化的 identity<int>）
        let fn_count = out
            .prog
            .decls
            .iter()
            .filter(|d| matches!(d, ast::Decl::Func(_)))
            .count();
        assert!(fn_count >= 2, "should have at least 2 functions (test + identity<int>)");
    }

    /// 收集函数体顶层 `return <整型字面量>` 的值 (不递归: 实例化后的成员体就一条 return).
    fn returned_int_literals(f: &ast::FuncDecl) -> Vec<i128> {
        let mut out = Vec::new();
        let body = match f.body.as_ref() {
            Some(b) => b,
            None => return out,
        };
        for item in &body.items {
            if let ast::BlockItem::Stmt(ast::Stmt::Return {
                val: Some(ast::Expr::Int { v, .. }),
                ..
            }) = item
            {
                out.push(*v);
            }
        }
        out
    }

    #[test]
    fn lower_non_type_param_substituted_in_member_body() {
        // M53 任务 2: `template <int N> struct S { int n() const { return N; } }` ——
        // 实例化时非类型形参必须在**成员函数体**里被替换成实参值.
        // 旧行为: 体内 `N` 解析成 undeclared identifier (形参环里没有 NTTP),
        // 整条成员函数静默丢弃.
        let src = b"\
template <int N>
struct S {
    int n() const { return N; }
};
int test() {
    S<7> s;
    return s.n();
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());
        let out = lower_decls_native(&decls).expect("native lower");

        let has_inst_class = out.prog.decls.iter().any(|d| match d {
            ast::Decl::StructDef(sd) => sd.name.name.starts_with("__dcc_template_S"),
            _ => false,
        });
        assert!(has_inst_class, "S<7> 应实例化成 __dcc_template_S_*");

        let inst_fn = out
            .prog
            .decls
            .iter()
            .find_map(|d| match d {
                // 成员函数链接名 = `<实例类>_<方法名><重载后缀>`: `int n() const`
                // 的重载身份含 const 限定, 后缀就是 `_K` (见
                // `lower_ir::overload_signature`), 所以这里用包含匹配而非后缀匹配。
                ast::Decl::Func(f)
                    if f.name.name.starts_with("__dcc_template_S")
                        && f.name.name.contains("_n") =>
                {
                    Some(f)
                },
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "实例化类成员的函数应存在, got {:?}",
                    out.prog
                        .decls
                        .iter()
                        .filter_map(|d| match d {
                            ast::Decl::Func(f) => Some(f.name.name.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                )
            });
        assert_eq!(
            returned_int_literals(inst_fn),
            vec![7],
            "成员体里的 `return N;` 必须被替换为 `return 7;`"
        );
    }

    #[test]
    fn lower_nested_function_template_call_instantiates_both_layers() {
        // M53 任务 5: 实参**本身**是待实例化的函数模板调用 (`pick(pick(5))`).
        // 实例化工作表得递归下钻调用表达式, 否则内层调用停在原处 ->
        // 链接期 undefined 的 `__dcc_tplfn_pick_*`. 无模块的单个普通 TU 同样适用.
        let src = b"\
template <typename T>
T pick(T x) {
    return x;
}
long both() {
    return pick(pick(5)) + pick(pick(7L));
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());
        let out = lower_decls_native(&decls).expect("native lower");

        let names: Vec<String> = out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        let pick_instances: Vec<&String> = names
            .iter()
            .filter(|n| n.starts_with("__dcc_tplfn_pick_"))
            .collect();
        assert!(
            pick_instances.iter().any(|n| n.ends_with("_int")),
            "内层 pick<int> 实例必须被发射: {:?}",
            pick_instances
        );
        assert!(
            pick_instances.iter().any(|n| n.ends_with("_long")),
            "外层 pick<long> 实例必须被发射: {:?}",
            pick_instances
        );
    }

    #[test]
    fn d71_template_id_used_as_value_instantiates() {
        // D71: `foo<T>` 作**函数指针值** (非调用位) 也必须被单态化并改写成 C 链接名。
        // 此前 native walker 只在 `Call` 分支处理 template-id, 值位的 `TemplateIdent`
        // 原样落到 sema 的普通标识符查找 -> `undeclared template identifier`。
        // 本例仅以值方式使用函数模板 (赋给函数指针字段再间接调用), 断言 lowering
        // 仍产出对应特化实例函数。
        let src = b"\
template <typename Node>
static int alloc_node(int *table) {
    table[0] = (int)sizeof(Node);
    return table[0];
}
struct ht { int (*fn)(int*); };
int use_ptr() {
    ht t;
    int a[4] = {0,0,0,0};
    t.fn = alloc_node<char>;
    return t.fn(a);
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());
        let out = lower_decls_native(&decls).expect("native lower");
        let names: Vec<String> = out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.contains("alloc_node") && n.contains("char")),
            "值位 alloc_node<char> 必须产出实例函数: {:?}",
            names
        );
    }

    #[test]
    fn d71_template_id_never_used_emits_no_instance() {
        // 反护栏: 声明了函数模板但从不以 template-id 使用 (既无调用位也无值位) 时,
        // 不应凭空产出实例 —— 证明 D71 的值位改写只在真正出现 template-id 值时
        // 触发, 不扩大实例发射面。
        let src = b"\
template <typename Node>
static int unused_fn(int *table) {
    return (int)sizeof(Node);
}
int caller() { return 1; }
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());
        let out = lower_decls_native(&decls).expect("native lower");
        let names: Vec<String> = out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        assert!(
            !names.iter().any(|n| n.contains("unused_fn")),
            "未使用的函数模板不应凭空产出实例: {:?}",
            names
        );
    }

    // === Stage 9: 异常处理测试 ===

    #[test]
    fn native_supported_allows_exception() {
        // Stage 9: 异常 (throw/catch) 应该被 native_supported 接受
        let src = b"\
void test() {
    try {
        throw 1;
    } catch (int x) {
    }
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let result = native_supported(&decls);
        assert!(result.is_ok(), "exceptions should be supported in Stage 9");
    }

    #[test]
    fn lower_try_catch_simple() {
        // 简单的 try/catch 语句 lowering
        let src = b"\
int test() {
    int result = 0;
    try {
        throw 42;
    } catch (int e) {
        result = e;
    }
    return result;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 test 函数
        let has_test_fn = out.prog.decls.iter().any(|d| match d {
            ast::Decl::Func(fd) => fd.name.name == "test",
            _ => false,
        });
        assert!(has_test_fn, "should have test function");
    }

    #[test]
    fn lower_throw_expression() {
        // throw 表达式 lowering（无 catch，直接 throw）
        let src = b"\
void test() {
    throw 1;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        // 应该有 test 函数
        let has_test_fn = out.prog.decls.iter().any(|d| match d {
            ast::Decl::Func(fd) => fd.name.name == "test",
            _ => false,
        });
        assert!(has_test_fn, "should have test function");
    }

    #[test]
    fn lower_multiple_catch_handlers() {
        // 多个 catch handler
        let src = b"\
int test(int code) {
    int result = 0;
    try {
        if (code == 1) {
            throw 1;
        } else {
            throw 2;
        }
    } catch (int e) {
        result = e;
    } catch (...) {
        result = 99;
    }
    return result;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(native_supported(&decls).is_ok());

        let out = lower_decls_native(&decls).expect("native lower");

        let has_test_fn = out.prog.decls.iter().any(|d| match d {
            ast::Decl::Func(fd) => fd.name.name == "test",
            _ => false,
        });
        assert!(has_test_fn, "should have test function");
    }

    // === Stage 10: Feature detection 测试 ===

    #[test]
    fn detect_features_free_function() {
        let src = b"int add(int a, int b) { return a + b; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::FreeFunction));
        assert!(!features.contains(&CppFeature::PlainClass));
    }

    #[test]
    fn detect_features_plain_class() {
        let src = b"\
class Point {
public:
    int x;
    int y;
    int get_x() { return x; }
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::PlainClass));
        assert!(features.contains(&CppFeature::MemberFunction));
    }

    #[test]
    fn detect_features_virtual_function() {
        let src = b"\
class Base {
public:
    virtual int value() { return 1; }
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::VirtualFunction));
        assert!(features.contains(&CppFeature::VPtrInit));
    }

    #[test]
    fn detect_features_virtual_inheritance() {
        let src = b"\
class Base { int x; };
class Derived : public virtual Base { int y; };
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::VirtualInheritance));
        assert!(features.contains(&CppFeature::NonVirtualInheritance));
    }

    #[test]
    fn detect_features_namespace() {
        let src = b"\
namespace foo {
    int bar() { return 42; }
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Namespace));
    }

    #[test]
    fn detect_features_using_decl() {
        let src = b"using std::vector;\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Namespace));
    }

    #[test]
    fn detect_features_typeid() {
        let src = b"\
#include <typeinfo>
void test() { typeid(int); }
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::TypeId));
    }

    #[test]
    fn detect_features_dynamic_cast() {
        let src = b"\
class Base { virtual void foo() {} };
class Derived : public Base {};
void test(Base* b) { dynamic_cast<Derived*>(b); }
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::DynamicCast));
    }

    #[test]
    fn detect_features_exception() {
        let src = b"\
void test() {
    try {
        throw 1;
    } catch (int e) {
    }
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Exception));
        assert!(features.contains(&CppFeature::DtorCleanup));
    }

    #[test]
    fn detect_features_template_class() {
        let src = b"\
template <typename T>
class Box {
public:
    T value;
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::ClassTemplate));
    }

    #[test]
    fn detect_features_template_function() {
        let src = b"\
template <typename T>
T identity(T x) { return x; }
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::FunctionTemplate));
    }

    #[test]
    fn detect_features_new_delete() {
        let src = b"\
void test() {
    int* p = new int(42);
    delete p;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::NewDelete));
    }

    #[test]
    fn detect_features_initializer_list() {
        // 使用 return {a, b} 形式的初始化列表来触发 InitializerList 特性检测
        // 这种语法在 C++ 中作为函数返回值的列表初始化
        let src = b"\
struct Point {
    int x;
    int y;
};
Point make_point(int a, int b) {
    return {a, b};
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(
            features.contains(&CppFeature::InitializerList),
            "expected InitializerList feature, got: {:?}",
            features.iter().map(|f| f.name()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn detect_features_static_local() {
        let src = b"\
int& counter() {
    static int c = 0;
    return c;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::StaticInitGuard));
    }

    #[test]
    fn detect_features_coroutine() {
        let src = b"\
#include <coroutine>
void test() {
    co_return;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Coroutine));
    }

    #[test]
    fn detect_features_concept() {
        let src = b"\
template <typename T>
concept Addable = requires(T a, T b) { a + b; };
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Concept));
    }

    #[test]
    fn detect_features_module() {
        let src = b"module foo;\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        let features = detect_features(&decls);
        assert!(features.contains(&CppFeature::Module));
    }

    #[test]
    fn can_compile_native_simple() {
        let src = b"int add(int a, int b) { return a + b; }\n";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    #[test]
    fn can_compile_native_with_class() {
        let src = b"\
class Point {
public:
    int x;
    int y;
    Point() {}
    int sum() { return x + y; }
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    #[test]
    fn can_compile_native_with_virtual() {
        let src = b"\
class Base {
public:
    virtual int value() { return 1; }
    Base() {}
};
class Derived : public Base {
public:
    int value() override { return 2; }
    Derived() {}
};
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    /// namespace: sema 已支持作用域内名字查找与 `ns_fn` 形式 linkage name,
    /// native 后端可直接编译。
    #[test]
    fn can_compile_native_ok_for_namespace() {
        let src = b"\
namespace foo {
    int bar() { return 42; }
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    /// new/delete: native 后端按 Itanium ABI 调用 operator new / operator delete,
    /// 链接期由 C++ 运行时提供实现。
    #[test]
    fn can_compile_native_ok_for_new_delete() {
        let src = b"\
void test() {
    int* p = new int;
    delete p;
}
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    /// concept: 仅作为约束声明参与重载决议, 不生成任何代码, native 后端可直接编译。
    #[test]
    fn can_compile_native_ok_for_concept() {
        let src = b"\
template <typename T>
concept Foo = true;
";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse");
        assert!(can_compile_native(&decls).is_ok());
    }

    // ===== Stage 8: 模板实参位置的依赖常量表达式 / SFINAE / 规范名 =====

    /// 收集测试源码的模板注册表 (与真实管道同一个 `collect_templates`)。
    fn registry_of(src: &[u8]) -> TemplateRegistry {
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse top level");
        for d in &decls {
            if let CppDecl::Opaque(text) = d {
                panic!("夹具里有声明被降级成 Opaque: {text:?}");
            }
        }
        collect_templates(&decls)
    }

    /// D201: [temp.spec]/6 —— 显式特化的**声明**不是实体, 绝不能进 `full_specs`。
    ///
    /// 为什么必须看注册表而不是只看「编译过」: 声明形态的 `class.members` 恒空,
    /// 一旦注册, `find_full_spec` 会把它当成真特化体命中, `allocator<void>`
    /// 就静默退化成 1 字节的空类 —— 错值而不是错码 (红线级)。
    /// 替身头 `bits/memoryfwd.h:66` 的 `template<> class allocator<void>;`
    /// 正是这个形状, 每份拉 `<new>`/`<type_traits>` 的 GCC C++ TU 都会命中。
    #[test]
    fn d201_full_spec_declaration_without_body_is_not_registered() {
        let reg = registry_of(
            b"template<typename T> struct allocator { long w; }; \
              template<> struct allocator<void>; \
              int x;",
        );
        assert!(
            reg.full_specs.is_empty(),
            "只有声明的显式特化不得注册: {:?}",
            reg.full_specs.iter().map(|e| &e.name).collect::<Vec<_>>()
        );
        assert!(
            reg.find_full_spec("allocator", &[MangleType::Void]).is_none(),
            "声明形态不可被 find_full_spec 命中 (否则空类体会顶替真正的定义)"
        );
    }

    /// D201: 「先声明、后定义」合并成**同一个实体** ([temp.spec]/6 +
    /// [basic.link]/6) —— 注册表里恰好一枚, 且命中的是带定义体的那一枚。
    #[test]
    fn d201_full_spec_declared_then_defined_registers_exactly_one_definition() {
        let reg = registry_of(
            b"template<typename T> struct alloc { long w; }; \
              template<> struct alloc<void>; \
              template<> struct alloc<void> { int w; }; \
              int x;",
        );
        assert_eq!(reg.full_specs.len(), 1, "声明 + 定义只能合并出一个实体");
        let e = reg
            .find_full_spec("alloc", &[MangleType::Void])
            .expect("定义体必须可被命中");
        assert_eq!(
            e.class.members.len(),
            1,
            "命中的必须是定义体 (int w), 而不是声明形态的空类体"
        );
    }

    /// D201: 书写序无关 —— 定义在前、声明在后同样只留一枚 ([temp.spec]/6)。
    #[test]
    fn d201_full_spec_defined_then_declared_registers_exactly_one_definition() {
        let reg = registry_of(
            b"template<typename T> struct alloc { long w; }; \
              template<> struct alloc<void> { int w; }; \
              template<> struct alloc<void>; \
              int x;",
        );
        assert_eq!(reg.full_specs.len(), 1, "后补的声明不得变成第二枚实体");
        let e = reg
            .find_full_spec("alloc", &[MangleType::Void])
            .expect("定义体必须可被命中");
        assert_eq!(e.class.members.len(), 1, "后补的声明不得遮蔽定义体");
    }

    /// D201: 走**真实编译入口**时, 声明形态既不出符号、也不多出类定义 ——
    /// 「合并为一个定义」必须在产物层同样成立, 不只在注册表层。
    ///
    /// 反「静默空类」的牙也在这里: 若声明形态被误注册, `alloc<void>` 会按**空类**
    /// instantiate, 定义体的 `int w` 整个丢失 —— 表现不是错码而是错值
    /// (`sizeof` 从 4 变 1、取不到成员), 所以必须比字段而不是比「编不编得过」。
    #[test]
    fn d201_full_spec_declaration_emits_no_extra_definition() {
        let with_decl = "template<typename T> struct alloc { long w; };\n\
                         template<> struct alloc<void>;\n\
                         template<> struct alloc<void> { int w; };\n\
                         alloc<void> a;\n\
                         int main() { return a.w; }\n";
        let without_decl = "template<typename T> struct alloc { long w; };\n\
                            template<> struct alloc<void> { int w; };\n\
                            alloc<void> a;\n\
                            int main() { return a.w; }\n";
        let lower = |src: &str| {
            let mut p = CppParser::new(src.as_bytes(), "t.cpp");
            let decls = p.parse_top_level().expect("parse");
            lower_decls_native(&decls).expect("native 管线必须通过")
        };
        let fields = |out: &NativeLowered| -> Vec<(String, usize)> {
            out.prog
                .decls
                .iter()
                .filter_map(|d| match d {
                    ast::Decl::StructDef(sd)
                        if sd.name.name
                            != crate::cpp::builtin_decls_prelude::VA_LIST_STRUCT_NAME =>
                    {
                        Some((sd.name.name.clone(), sd.fields.len()))
                    },
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let a = lower(with_decl);
        let b = lower(without_decl);
        assert_eq!(
            user_struct_count(&a),
            user_struct_count(&b),
            "多写一句特化**声明**不得多出一份类定义"
        );
        assert_eq!(fields(&a), fields(&b), "定义体的字段必须原样保留, 不被空声明顶替");
        assert_eq!(
            native_fn_names_of_src(with_decl).expect("函数符号集"),
            native_fn_names_of_src(without_decl).expect("函数符号集"),
            "声明形态不得新增/改名为第二枚函数符号"
        );
    }

    const TRAITS_SRC: &[u8] = b"\
struct true_type { enum { value = 1 }; };
struct false_type { enum { value = 0 }; };
template<typename T> struct is_pointer : false_type {};
template<typename T> struct is_pointer<T*> : true_type {};
template<typename T, typename U> struct is_same : false_type {};
template<typename T> struct is_same<T,T> : true_type {};
template<bool B, typename T = void> struct enable_if {};template<typename T> struct enable_if<true, T> { typedef T type; };
";

    #[test]
    fn fold_folds_trait_constant_inherited_from_base() {
        // [temp.arg.nontype]: `is_pointer<int*>::value` 是继承来的常量, 必须折成
        // NonType(1); 非指针实例则沿基类链拿到 0。
        let reg = registry_of(TRAITS_SRC);
        let args = vec![MangleType::tpl_member("is_pointer", vec![MangleType::ptr(Box::new(MangleType::Int))], crate::cpp::mangle::TplSegment::new("value"))];
        assert_eq!(reg.fold_args(&args), vec![MangleType::NonType(1)]);
        let args_np = vec![MangleType::tpl_member("is_pointer", vec![MangleType::Int], crate::cpp::mangle::TplSegment::new("value"))];
        assert_eq!(reg.fold_args(&args_np), vec![MangleType::NonType(0)]);
    }

    #[test]
    fn fold_resolves_value_through_typedef_alias_chain() {
        // traits 的取值链可以穿过 **typedef 别名** 与 **非类型形参代入**:
        // ```cpp
        // template<typename T, T v> struct integral_constant { static const T value = v; };
        // typedef integral_constant<bool, true> true_type;
        // template<typename T> struct is_pointer<T*> : true_type {};
        // ```
        // `true_type` 不是类名而是别名, `value` 的初值又是个裸形参名, 两者都要能
        // 展开, 否则整个 `<type_traits>` 惯用法在实参折叠里都是 0。
        let reg = registry_of(
            b"\
template<typename T, T v> struct integral_constant {
  static const T value = v;
  typedef T value_type;
};
typedef integral_constant<bool, true> true_type;
typedef integral_constant<bool, false> false_type;
template<typename T> struct is_pointer : false_type {};
template<typename T> struct is_pointer<T*> : true_type {};
",
        );
        let ptr = MangleType::tpl_member("is_pointer", vec![MangleType::ptr(Box::new(MangleType::Int))], crate::cpp::mangle::TplSegment::new("value"));
        assert_eq!(reg.fold_constant(&ptr), MangleType::NonType(1));
        let nonptr = MangleType::tpl_member("is_pointer", vec![MangleType::Int], crate::cpp::mangle::TplSegment::new("value"));
        assert_eq!(reg.fold_constant(&nonptr), MangleType::NonType(0));
        // 直接取别名指向的实例常量: `integral_constant<int, 42>::value`
        let ic = MangleType::tpl_member("integral_constant", vec![MangleType::Int, MangleType::NonType(42)], crate::cpp::mangle::TplSegment::new("value"));
        assert_eq!(reg.fold_constant(&ic), MangleType::NonType(42));
    }

    #[test]
    fn fold_leaves_typedef_member_alone_as_a_type() {
        // `X<Args>::type` 是**类型**而不是值: 不能被当成常量折掉 (否则 enable_if
        // 的别名展开就失去了目标类型)。
        let reg = registry_of(TRAITS_SRC);
        let args = vec![MangleType::tpl_member("enable_if", vec![MangleType::NonType(1), MangleType::Int], crate::cpp::mangle::TplSegment::new("type"))];
        let folded = reg.fold_args(&args);
        assert!(
            matches!(&folded[0], MangleType::TplMember { tail, .. } if tail.last().map(|s| s.name.as_str()) == Some("type")),
            "typedef 成员被误折成常量: {folded:?}"
        );
    }

    #[test]
    fn fold_negated_and_composed_dependent_subexpressions() {
        // [temp.dep.constexpr]: `!is_pointer<int*>::value` -> 0,
        // `is_same<int,int>::value || is_same<int,long>::value` -> 1。
        let reg = registry_of(TRAITS_SRC);
        use crate::cpp::mangle::NtOp;
        let is_ptr = |arg: MangleType| MangleType::tpl_member("is_pointer", vec![arg], crate::cpp::mangle::TplSegment::new("value"));
        let neg = vec![MangleType::NtExpr(            NtOp::LNot,
            vec![is_ptr(MangleType::ptr(Box::new(MangleType::Int)))],
        )];
        assert_eq!(reg.fold_args(&neg), vec![MangleType::NonType(0)]);
        let same_ii = MangleType::tpl_member("is_same".to_string(), vec![MangleType::Int, MangleType::Int], crate::cpp::mangle::TplSegment::new("value".to_string()));        let same_il = MangleType::tpl_member("is_same".to_string(), vec![MangleType::Int, MangleType::Long], crate::cpp::mangle::TplSegment::new("value".to_string()));
        let either = vec![MangleType::NtExpr(NtOp::Lor, vec![same_ii, same_il])];
        assert_eq!(reg.fold_args(&either), vec![MangleType::NonType(1)]);
    }

    #[test]
    fn enable_if_partial_spec_is_selected_by_folded_arg() {
        // 折叠后的实参参与实例化: `enable_if<is_pointer<int*>::value, int>` 必须
        // 命中偏特化 `enable_if<true, T>` 并拿到 `typedef int type`。
        let mut reg = registry_of(TRAITS_SRC);
        let args = vec![
            MangleType::tpl_member("is_pointer".to_string(), vec![MangleType::ptr(Box::new(MangleType::Int))], crate::cpp::mangle::TplSegment::new("value".to_string())),
            MangleType::Int,
        ];
        let inst = reg.instantiate_class("enable_if", &args).expect("实例化");
        let CppDecl::Class(c) = &inst else {
            panic!("期望类实例, 得到 {inst:?}")
        };
        assert_eq!(c.name, "__dcc_template_enable_if_n1_int");
        // 未折叠的实参表也必须得到同一个实例 (折叠是入口的必做步骤)
        assert_eq!(reg.instance_typedef("enable_if", &args, "type", &[]), Some(MangleType::Int));
        assert_eq!(            reg.instance_class_name("enable_if", &args),
            Some("__dcc_template_enable_if_n1_int".to_string())
        );
    }

    #[test]
    fn sfinae_drops_candidate_whose_nested_name_is_missing() {
        // [temp.deduct]/8: 两个 `pick` 候选只用返回类型里的依赖名区别。
        // 指针实参选到 `is_pointer` 为真的那个, 非指针实参选到取反那个 ——
        // 另一个候选必须被**静默剔除**, 而不是拉去报 unknown class type。
        let src: &[u8] = b"\
struct true_type { enum { value = 1 }; };
struct false_type { enum { value = 0 }; };
template<typename T> struct is_pointer : false_type {};
template<typename T> struct is_pointer<T*> : true_type {};
template<bool B, typename T = void> struct enable_if {};
template<typename T> struct enable_if<true, T> { typedef T type; };

template<typename T> typename enable_if<is_pointer<T>::value, int>::type pick(T) { return 1; }
template<typename T> typename enable_if<!is_pointer<T>::value, int>::type pick(T) { return 2; }
";
        let reg = registry_of(src);
        // 候选下标是注册表主表的全局位置 (前面还有 traits 模板), 按重载集自己取
        let picks: Vec<usize> = reg
            .candidates_named("pick")
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(picks.len(), 2, "两个 pick 候选应全部在候选集里: {picks:?}");
        let ptr_arg = MangleType::ptr(Box::new(MangleType::Int));
        let (idx_ptr, _) = reg
            .deduce_for_call("pick", &[ptr_arg])
            .expect("指针候选可选");
        let (idx_val, _) = reg
            .deduce_for_call("pick", &[MangleType::Int])
            .expect("非指针候选可选");
        assert_ne!(idx_ptr, idx_val, "SFINAE 没有剔除不可行候选 (两个实参选了同一个)");
        assert_eq!(idx_ptr, picks[0], "指针实参应选到 is_pointer 为真的那个候选");
        assert_eq!(idx_val, picks[1], "非标量实参应选到取反子式为真的那个候选");
    }

    #[test]
    fn canonical_name_unifies_qualified_and_short_spellings() {
        // `namespace std` 里的模板按限定名登记, 而短名使用点必须拿到同一个规范名
        // (同一个实例名 / 同一个缓存 key)。
        let src: &[u8] = b"\
namespace std {
template<typename T> struct wrapper { T v; };
}
";
        let reg = registry_of(src);
        assert_eq!(reg.canonical_name("std::wrapper"), "std::wrapper");
        assert_eq!(reg.canonical_name("wrapper"), "std::wrapper");
        assert!(reg.has_template_named("wrapper"));
        // 完全不认识的名字不得被误归一
        assert_eq!(reg.canonical_name("other::wrapper"), "other::wrapper");
    }

    #[test]
    fn canonical_name_does_not_merge_different_namespaces() {
        // 两个命名空间里各有一个 `vector`: 短名使用点本身不明确, 不能猜。
        let src: &[u8] = b"\
namespace a { template<typename T> struct vector { T v; }; }
namespace b { template<typename T> struct vector { T v; }; }
";
        let reg = registry_of(src);
        assert_eq!(reg.canonical_name("vector"), "vector");
        assert_eq!(reg.canonical_name("a::vector"), "a::vector");
    }

    // ===== D114: 成员别名作函数模板实参 (不得把裸别名名 bake 进实例签名) =====

    /// 走 Stage-8 实例化的**真实入口** (`collect_templates` +
    /// `instantiate_templates_from_decls`), 返回 (改写后的原始声明, 实例化声明)。
    /// D114 的验牙必须看**产出的符号名与签名**本身, 而不是只看编没编过。
    fn instantiated_of(src: &[u8]) -> InstantiatedDecls {
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().expect("parse top level");
        for d in &decls {
            if let CppDecl::Opaque(text) = d {
                panic!("夹具里有声明被降级成 Opaque: {text:?}");
            }
        }
        let mut reg = collect_templates(&decls);
        instantiate_templates_from_decls(&mut reg, &decls).expect("instantiate")
    }

    /// 收集 Stage-8 产出的全部 `__dcc_tplfn_*` 自由函数: (符号名, 签名字符串)。
    /// 签名 = `type_key(ret)` + 各 `type_key(param)`, 用来看**有没有裸成员别名名
    /// 被 bake 进实例签名** (D114 的牙)。
    fn tplfn_sigs(inst: &[(usize, InstPoint, CppDecl)]) -> Vec<(String, String)> {
        use crate::cpp::template::type_key;
        let mut out = Vec::new();
        for (_, _, d) in inst {
            if let CppDecl::FreeFn {
                name, ret, params, ..
            } = d
            {
                if !name.starts_with("__dcc_tplfn_") {
                    continue;
                }
                let mut sig = type_key(ret);
                for (_, t) in params {
                    sig.push('|');
                    sig.push_str(&type_key(t));
                }
                out.push((name.clone(), sig));
            }
        }
        out
    }

    /// GCC `hash-table.h:376/:887` 真形（成员别名目标本身是个依赖限定名）。
    ///
    /// 末尾必须有个使用点: `table` 是类模板, 不拿实参实例化它就没有实例体可走,
    /// 也就根本没有 `tpl_move (x)` 这个调用点可验。
    const D114_DEPENDENT_ALIAS_SRC: &[u8] = b"\
template <typename T> struct traits { typedef T value_type; };
template <typename Descriptor> class table {
public:
  typedef typename Descriptor::value_type value_type;
  value_type entries[4];
  void collide ();
};
template <typename T> T tpl_move (T& x) { T t = x; return t; }
template <typename Descriptor> void table<Descriptor>::collide () {
  value_type x = entries[0];
  value_type *q = &entries[1];
  *q = tpl_move (x);
}
int main () { table<traits<int>> t; t.collide (); return 0; }
";

    #[test]
    fn d114_member_alias_arg_is_folded_to_concrete_type_not_baked_as_bare_name() {
        // 本站根因的正反两面同一钉:
        //   反面 —— 实例签名里不得出现裸成员别名名 (`value_type`); 旧行为会产出
        //     `__dcc_tplfn_std_move_<cand>_value_type` 这种下游无人能解析的伪实体
        //     (它按被调模板锚点插回声明流, 早于提供该别名的实例类)。
        //   正面 —— 必须真的**折到具体类型并实例化** (`tpl_move<int>`); 若只做
        //     「一律判依赖 -> 不实例化」这一面, 下一条断言会翻红 (过度抑制)。
        let (_, inst) = instantiated_of(D114_DEPENDENT_ALIAS_SRC);
        let sigs = tplfn_sigs(&inst);
        for (name, sig) in &sigs {
            assert!(
                !sig.contains("value_type") && !name.ends_with("_value_type"),
                "D114: 伪实体签名里残留裸成员别名名: name={name} sig={sig}"
            );
        }
        assert!(
            sigs.iter()
                .any(|(n, s)| n.contains("tpl_move") && s.contains("int")),
            "D114: `tpl_move (x)` (`x : value_type`) 应被折成 `int` 并实例化, 实际产物: {sigs:?}"
        );
    }

    #[test]
    fn d114_concrete_member_alias_call_is_not_over_suppressed() {
        // 目标**已具体**的成员别名 (含两跳别名链 `vt2 -> vt -> int`) 不得被依赖判定
        // 拦掉: 拦了就等于把本来能正常实例化的调用交棒给不做函数模板解析的 sema。
        let src: &[u8] = b"\
struct S {
  using vt = int;
  using vt2 = vt;
  vt v;
  vt2 w;
  int f () { vt x = v; return tpl_id (x); }
  int g () { vt2 y = w; return tpl_thr (y); }
};
template <typename T> T tpl_id (const T& x) { return x + 1; }
template <typename T> T tpl_thr (const T& x) { return x + 3; }
";
        let (_, inst) = instantiated_of(src);
        let sigs = tplfn_sigs(&inst);
        assert!(
            sigs.iter()
                .any(|(n, s)| n.contains("tpl_id") && s.contains("int")),
            "D114: `tpl_id (x)` (`x : vt`, `vt = int`) 应实例化成 tpl_id<int>, 实际: {sigs:?}"
        );
        assert!(
            sigs.iter()
                .any(|(n, s)| n.contains("tpl_thr") && s.contains("int")),
            "D114: 两跳别名链 `vt2 -> vt -> int` 应被传递地折到底, 实际: {sigs:?}"
        );
        for (name, sig) in &sigs {
            assert!(
                !sig.contains("|vt")
                    && !sig.starts_with("vt")
                    && !name.ends_with("_vt")
                    && !name.ends_with("_vt2"),
                "D114: 别名链未折净, 签名残留裸别名名: name={name} sig={sig}"
            );
        }
    }

    #[test]
    fn d114_short_name_alias_conflict_is_never_silently_guessed() {
        // 同短名的两个类 (`a::Conf` 与 `b::Conf`) 对同名别名给出**不同**目标时,
        // 并集表无法判定该用哪个 -> 必须置成不可解析并保守不单态化。若有人为了
        // 「能编过」而取第一个命中的目标, 这里会得到另一个类的别名类型 = 静默错值。
        let src: &[u8] = b"\
namespace a { struct Conf { typedef int value_type; }; }
namespace b { struct Conf { typedef long value_type; }; }
template <typename Descriptor> class table {
public:
  typedef typename Descriptor::value_type value_type;
  void collide ();
};
template <typename T> T tpl_move (T& x) { T t = x; return t; }
template <typename Descriptor> void table<Descriptor>::collide () {
  value_type y = 0;
  y = tpl_move (y);
}
int main () { table<a::Conf> t; t.collide (); return 0; }
";
        let (_, inst) = instantiated_of(src);
        let sigs = tplfn_sigs(&inst);
        // 先确证**本例真的走到了** `collide` 实例体 (否则下面两条都是空过)。
        assert!(
            inst.iter().any(|(_, _, d)| match d {
                CppDecl::Class(c) => c.name.contains("table"),
                _ => false,
            }),
            "D114: 夹具里的 `table<a::Conf>` 未被实例化, 本例根本没走到调用点"
        );
        // 既不得产出含裸别名名的伪实体……
        for (name, sig) in &sigs {
            assert!(
                !sig.contains("value_type") && !name.ends_with("_value_type"),
                "D114: 冲突场景下仍 bake 了裸别名名: name={name} sig={sig}"
            );
        }
        // ……也不得猜一个具体类型静默实例化 (`int` / `long` 哪个都不对)。
        assert!(
            !sigs.iter().any(|(n, _)| n.contains("tpl_move")),
            "D114: 同短名别名目标冲突时必须保守抑制, 不得猜测目标: {sigs:?}"
        );
    }

    #[test]
    fn d114_alias_at_nonmember_call_site_is_suppressed_not_baked() {
        // CodeReview M1 返工锁牙: 调用点在**全局作用域** (类链为空) 时, 实参类型
        // `Class("wt")` 沿链上溯不到所属类 (native 递过来的类型只带别名短名、不带
        // owner), 因此**折不动**。旧行为把它当成「不是别名」照常单态化 ->
        // 产出 `__dcc_tplfn_tpl_one_<cand>_wt` 这种伪实体 (实测预修报
        // `unknown class type: wt`)。现在必须走 TU 级别名名全集判依赖、保守交棒。
        //
        // 同一个源里放两个形状避免空过: 类体内那条 (链上能命中) **必须**真的
        // 折成 `int` 并实例化 —— 它证明走查确实跑到了、且别名表不空。
        let src: &[u8] = b"\
template <typename X> X tpl_one (const X& x) { return x + 1; }
struct InCls {
  using vt = int;
  vt v;
  int m () { vt a = v; return tpl_one (a); }
};
struct AtGlobal {
  using wt = int;
  wt w;
};
int g (AtGlobal t) { wt b = t.w; return tpl_one (b); }
";
        let (_, inst) = instantiated_of(src);
        let sigs = tplfn_sigs(&inst);
        assert!(
            sigs.iter()
                .any(|(n, s)| n.contains("tpl_one") && s.contains("int")),
            "D114: 类体内调用点 (`a : vt`, `vt = int`) 应折成 int 并实例化 (否则本例空过): {sigs:?}"
        );
        for (name, sig) in &sigs {
            assert!(
                !name.ends_with("_wt") && !sig.contains("|wt") && !sig.starts_with("wt"),
                "D114: 全局作用域调用点把裸别名名 bake 进了伪实体签名: name={name} sig={sig}"
            );
        }
    }

    #[test]
    fn d114_member_alias_inherited_from_class_template_is_folded() {
        // CodeReview M2 返工锁牙: 派生于类模板 (`struct derived : base_d<int>`) 时,
        // 链上同时有模板**源**键 `base_d` (目标未代入, `Class("D")`) 与实例键
        // `base_d_int` (目标 `Int`)。旧实现把两者当成冲突置不可解析 ->
        // 整个「继承来的成员别名」族被过度抑制 (实测预修报
        // `undeclared identifier: tpl_two`)。现在必须跳过依赖目标、把 `value_type`
        // 真的折成 `int` 并实例化 (g++ 对同形接受)。
        let src: &[u8] = b"\
template <typename D> struct base_d { typedef D value_type; };
template <typename X> X tpl_two (const X& x) { return x + 1; }
struct derived : base_d<int> { int run (int x); };
int derived::run (int x) { value_type a = x; return tpl_two (a); }
";
        let (_, inst) = instantiated_of(src);
        let sigs = tplfn_sigs(&inst);
        assert!(
            sigs.iter()
                .any(|(n, s)| n.contains("tpl_two") && s.contains("int")),
            "D114: 继承自类模板的 `value_type` 应被折成 int 并实例化, 实际: {sigs:?}"
        );
        for (name, sig) in &sigs {
            assert!(
                !name.ends_with("_value_type") && !sig.contains("value_type"),
                "D114: 继承别名链未折净, 签名残留裸别名名: name={name} sig={sig}"
            );
        }
    }

    #[test]
    fn d114_mentions_dep_param_blocks_dependent_qualified_names() {
        // CodeReview M3 防御护栏的判据本身。别名表按**短名**建键, 因此
        // `Class("T::vt")` 的头段 `T` 与某个同名具体类共用一个键时, 折叠会
        // **静默拿到那个类的别名目标** = 静默错类型。折叠前必须先挡住依赖名。
        let mut dp = HashSet::new();
        dp.insert("T".to_string());
        dp.insert("_It".to_string());
        // 整名 / 限定名首段命中都算依赖
        assert!(mentions_dep_param(&dp, &MangleType::Class("T".to_string())));
        assert!(mentions_dep_param(&dp, &MangleType::Class("T::vt".to_string())));
        assert!(mentions_dep_param(&dp, &MangleType::Class("struct T::vt".to_string())));
        assert!(mentions_dep_param(&dp, &MangleType::Class("T::_It::x".to_string())));
        // 嵌套位置 (指针/引用/数组/模板实参/函数签名) 一样要看穿
        assert!(mentions_dep_param(
            &dp,
            &MangleType::ptr(Box::new(MangleType::Class("_It::reference".to_string(),)))
        ));
        assert!(mentions_dep_param(
            &dp,
            &MangleType::Template {
                name: "vec".to_string(),
                args: vec![MangleType::Class("T".to_string())],
            }
        ));
        // 反向护栏: 不是形参的限定头 (`std::X`) 不得被误拦, 否则所有限定名都折不动
        assert!(!mentions_dep_param(&dp, &MangleType::Class("std::iterator_traits".to_string())));
        assert!(!mentions_dep_param(
            &dp,
            &MangleType::Class("traits_int::value_type".to_string())
        ));
        assert!(!mentions_dep_param(&dp, &MangleType::Int));
        // 空集 = 非模板上下文, 一律不依赖
        let empty = HashSet::new();
        assert!(!mentions_dep_param(&empty, &MangleType::Class("T::vt".to_string())));
    }

    /// D167: `extern "C"` / `extern "C++"` 块 (`RawExternC`) 内的**未实例化**类模板
    /// 必须被 `filter_template_decls` 递归剔除, 而不是漏过滤后直落 `build_decl`
    /// 去急建主模板类体。libstdc++ 几乎整份头都包在 `extern "C++" { namespace std
    /// { ... } }` 里: 修法之前这条递归缺失, `integral_constant` 的静态成员
    /// `static constexpr _Tp value` 类型是裸模板形参 `Class("_Tp")`, `convert_type`
    /// 只能硬报 `unknown class type: _Tp` (E0500)。反牙: 把 `filter_template_decls`
    /// 的 `RawExternC` 臂删掉, 下面两个形状都会重新在 sema 撞该硬错。
    #[test]
    fn d167_raw_extern_c_block_templates_are_filtered_not_built() {
        // 形状一 (语料真实形态): extern "C++" 套 namespace std 套模板类。
        native_hir_of_src(
            "extern \"C++\" {\n\
             namespace std {\n\
             template<typename _Tp, _Tp __v>\n\
             struct integral_constant { static constexpr _Tp value = __v; };\n\
             }\n\
             }\n",
        )
        .expect("D167: extern \"C++\" 内未实例化类模板应被过滤, 不得在 sema 撞 unknown class type");
        // 形状二 (最裸形): 无内层 namespace, 直接 extern "C++" 套模板类 —— 同一递归臂。
        native_hir_of_src(
            "extern \"C++\" {\n\
             template<typename _Tp, _Tp __v>\n\
             struct integral_constant { static constexpr _Tp value = __v; };\n\
             }\n",
        )
        .expect("D167: 裸 extern \"C++\" 内未实例化类模板同样应被过滤");
    }

    /// D168: `extern "C"` / `extern "C++"` 块内的类模板必须被模板注册表
    /// **收集并实例化驱动**, 而不只是被过滤 —— libstdc++ 几乎整份头包在
    /// `extern "C++" { namespace std { ... } }` 里, 修法之前 `collect_templates_from_decl`
    /// 与 TplResolver 的 seed/decl/收集引用/替换/绑依赖名/特性探测六处遍历都不降
    /// `RawExternC` 块体 (实测 errors.ii 语料的模板注册表只剩块外 2 枚), 块内
    /// 实例化链 `integral_constant<bool, N>` 无人合成 → sema 硬报
    /// `unknown class type: __dcc_template_integral_constant_bool_n1`。
    /// 反牙: 删掉 `collect_templates_from_decl` 的 `RawExternC` 臂 (或 TplResolver::decl
    /// 的同名臂), 下面两形都重新硬错。
    #[test]
    fn d168_extern_cxx_block_class_template_instantiates() {
        // 形一 (语料真实形态): 块内成员别名 ::type 解析到块内类模板的实例,
        // 实例必须由 Step 0 合成 (别名链 integral_constant<bool,true>::type)。
        native_hir_of_src(
            "extern \"C++\" {\n\
             namespace std {\n\
             template<typename _Tp, _Tp __v> struct integral_constant {\n\
               static constexpr _Tp value = __v;\n\
               using type = integral_constant<_Tp, __v>;\n\
             };\n\
             }\n\
             }\n\
             typename std::integral_constant<bool, true>::type g;\n\
             int main() { return g.value; }\n",
        )
        .expect("D168: extern \"C++\" 块内类模板应被收集实例化, ::type 解析到实例");
        // 形二 (最裸形, extern "C"): 块内模板类的字段/成员函数在实例化后完整可用。
        native_hir_of_src(
            "extern \"C\" {\n\
             namespace ns {\n\
             template<typename T> struct box { T v; T get() { return v; } };\n\
             }\n\
             }\n\
             int main() { ns::box<int> b; b.v = 42; return b.get(); }\n",
        )
        .expect("D168: extern \"C\" 块内模板实例化后成员应可用");
    }

    /// D169 反牙: 类模板成员**别名模板**的限定引用 `Tpl<Args>:: [template]
    /// member<MArgs>` 必须被解析 (非降级 Opaque) 并在真源 `instance_typedef`
    /// 按位代入成员实参表。旧 parser 只吃 `::` 后裸 ident: `::template` 撞上
    /// expect_ident 硬错、`::type<I, E>` 的实参表不被消费, 整条 `using
    /// __conditional_t = ...` 降级 Opaque (errors.ii 首错)。
    /// 反牙: 把 `parse_tpl_member_tail_after_cc` 换回裸 ident 版 (不吞
    /// `template` 关键字、不读成员实参表), 形一/形二都重新硬错。
    #[test]
    fn d169_member_alias_template_reference_resolves() {
        // 形一 (真源层): 主模板成员别名 `template<typename _Tp, typename> using
        // type = _Tp` (第二形参未命名), 按位代入后 `cond<true>::template
        // type<X, Y>` 必须归约到首实参 X。registry_of 自带 Opaque 守卫: parser
        // 不消费 `::template type<X, Y>` 就在此处 panic。
        let mut reg = registry_of(
            b"\
template<bool C> struct cond {
  template<typename _Tp, typename> using type = _Tp;
};
",
        );
        let args = [MangleType::NonType(1)];
        reg.instantiate_class("cond", &args)
            .expect("cond<true> 实例化");
        let margs = [
            MangleType::Class("X".to_string()),
            MangleType::Class("Y".to_string()),
        ];
        assert_eq!(
            reg.instance_typedef("cond", &args, "type", &margs),
            Some(MangleType::Class("X".to_string())),
            "D169: 成员别名模板必须按位归约到首实参"
        );
        // 形二 (真源层, 未命名形参在前的交换形): `template<typename, typename _Up>
        // using type = _Up` 归约到次实参 Y (位置配对, 与形参命名无关)。
        let mut reg2 = registry_of(
            b"\
template<bool C> struct cond2 {
  template<typename, typename _Up> using type = _Up;
};
",
        );
        reg2.instantiate_class("cond2", &args)
            .expect("cond2<true> 实例化");
        assert_eq!(
            reg2.instance_typedef("cond2", &args, "type", &margs),
            Some(MangleType::Class("Y".to_string())),
            "D169: 未命名形参占位下位置配对必须取到次实参"
        );
        // 形三 (全流水线, 语料形态): 别名模板目标经 `::template` 引用成员模板,
        // 使用点 `ct<true, int, char>` 完整走通 parser→实例化→替换→lower。
        native_hir_of_src(
            "template<bool C> struct cond {\n\
             template<typename _Tp, typename> using type = _Tp;\n\
             };\n\
             template<bool C, typename I, typename E>\n\
             using ct = typename cond<C>::template type<I, E>;\n\
             ct<true, int, char> x;\n\
             int main() { return sizeof(x) > 0; }\n",
        )
        .expect("D169: 别名模板目标的 ::template 成员引用应全流水线走通");
        // 形四 (无 `template` 关键字的同行省略形, v_c 取证发现同样缺口):
        // `cond<true>::pick<X, Y>` 不带消歧关键字也必须解析并展开。
        native_hir_of_src(
            "template<typename A, typename B> struct pick { using value = A; };\n\
             template<bool> struct cond { template<typename X, typename Y> using t = X; };\n\
             template<typename X, typename Y> using p2 = typename cond<true>::t<X, Y>;\n\
             p2<int, char> z;\n\
             int main() { return sizeof(z) > 0; }\n",
        )
        .expect("D169: 不带 template 关键字的成员模板引用同样应走通");
    }

    /// D170 反牙: 全特化实参表必须与使用点同一真源编码。
    /// 旧 `parse_template_args_text_list` 经文本缓冲 + `parse_mangle_type_from_str`
    /// 把非基本类型词一律塌成 `Class(文本)`: `template<> struct cond<false>` 登记
    /// `Class("false")` (key="false") 而使用点得 `NonType(0)` (key="n0"),
    /// `find_full_spec` 的 type_key 精确比对永不命中 ⇒ 全特化形同不存在,
    /// `cond<false>::type` **静默拿主模板目标 (错值而非错码)**。int/指针形同根。
    /// 反牙: 把 `parse_template_args_text_list` 改回文本版, 四形全红。
    #[test]
    fn d170_full_specialization_nttp_literals_match_use_site() {
        // 形一 (真源层, bool): `cond<false>` 实例必须取到全特化体 (type=long)。
        let mut reg = registry_of(
            b"\
template<bool C> struct cond { using type = int; };
template<> struct cond<false> { using type = long; };
",
        );
        let inst = reg
            .instantiate_class("cond", &[MangleType::NonType(0)])
            .expect("cond<false> 实例化");
        let CppDecl::Class(c) = &inst else {
            panic!("期望类实例, 得到 {inst:?}")
        };
        let t = c
            .members
            .iter()
            .find_map(|m| match m {
                CppDecl::Typedef { name, target } if name == "type" => Some(target.clone()),
                _ => None,
            })
            .expect("实例类应带 typedef type");
        assert_eq!(t, MangleType::Long, "D170: bool 全特化必须命中特化体");
        // 形二 (真源层, int): `ci<0>` 同样命中 (文本版塌 Class("0"))。
        let mut reg2 = registry_of(
            b"\
template<int N> struct ci { using type = int; };
template<> struct ci<0> { using type = long; };
",
        );
        let inst2 = reg2
            .instantiate_class("ci", &[MangleType::NonType(0)])
            .expect("ci<0> 实例化");
        let CppDecl::Class(c2) = &inst2 else {
            panic!("期望类实例, 得到 {inst2:?}")
        };
        assert!(
            c2.members.iter().any(|m| matches!(
                m,
                CppDecl::Typedef { name, target } if name == "type" && *target == MangleType::Long
            )),
            "D170: int 全特化必须命中特化体, 得到 {c2:?}"
        );
        // 形三 (全流水线, 语料消费形): `typename cond<false>::type` 经
        // TplResolver 实例化驱动＋instance_typedef 展开到特化体目标。
        native_hir_of_src(
            "template<bool C> struct cond {\n\
             using type = int;\n\
             };\n\
             template<> struct cond<false> { using type = long; };\n\
             typename cond<true>::type a;\n\
             typename cond<false>::type b;\n\
             int main() { return (int)(sizeof(a) + sizeof(b)); }\n",
        )
        .expect("D170: bool 全特化消费链应全流水线走通");
        // 形四 (非基本类型实参 `int*`): 文本版把 `int*` 塔成 Class 丢信息,
        // 真源版指针实参精确命中特化 (sizeof 差异: 特化=8, 主模板=4)。
        native_hir_of_src(
            "template<typename T> struct w { using type = int; };\n\
             template<> struct w<int*> { using type = long; };\n\
             typename w<int*>::type v;\n\
             int main() { return (int)sizeof(v); }\n",
        )
        .expect("D170: 指针实参全特化应命中特化体");
    }

    /// D171 反牙: [dcl.spec.auto] `auto` 函数声明符形态必须在 parser 层被接受。
    /// 旧 `parse_free_fn` 把 `auto` 与 static/inline 同列「剥离即遗忘」, 于是
    /// 声明符首段 `f` 被 `parse_mangle_type` 当返回类型吞掉, `expect_ident`
    /// 撞 `(` 失败 → 整条降级 `CppDecl::Opaque` (sema 硬报 `unsupported opaque
    /// declaration`, 语料 errors.ii line 7866 `__or_fn` 首错)。修法: spec 循环
    /// 收下 `saw_auto` → ret 编码成 `Auto` 叶子 (`*`/`&` 修饰按层套回), sema
    /// 顶层/freeFn 臂用 `trailing_ret_type.unwrap_or(ret)` 取真实返回类型;
    /// 无 trailing 的推导形从「误诊 Opaque」改判**干净拒绝** (绝不静默登错签名)。
    /// 反牙: 把 `saw_auto` 臂改回剥离即遗忘 → 形一/二/三/五全红 (Opaque)。
    #[test]
    fn d171_auto_function_declarator_forms() {
        // 形一 (parser 层): `auto f(int) -> char;` 必须产 FreeFn{ret=Auto,
        // trailing=Some(Char)}, 零 Opaque 降级。
        let mut p = CppParser::new(b"auto f(int) -> char;\n", "t.cpp");
        let decls = p.parse_top_level().expect("D171 形一: parse 不应报错");
        assert!(
            !decls.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "D171 形一: auto 函数原型不得降级 Opaque: {decls:?}"
        );
        let found = decls.iter().find_map(|d| match d {
            CppDecl::FreeFn {
                ret,
                trailing_ret_type,
                ..
            } => Some((ret, trailing_ret_type)),
            _ => None,
        });
        match found {
            Some((MangleType::Auto, Some(MangleType::Char))) => {},
            other => panic!("D171 形一: 期望 ret=Auto + trailing=Char, 得到 {other:?}"),
        }
        // 形二 (全流水线, 定义 + trailing): 返回类型取 trailing 真身, 可被调用。
        native_hir_of_src(
            "auto f() -> int { return 7; }\n\
             int main() { return f(); }\n",
        )
        .expect("D171 形二: 定义 + trailing 返回类型应全流水线走通");
        // 形三 (模板包裹的语料原形, v_a 同形): pack 包裹的 auto 原型声明。
        native_hir_of_src(
            "struct A {};\n\
             template<typename _Tp, typename...> using ft = _Tp;\n\
             template<typename... Ts> auto f(int) -> ft<A, Ts...>;\n\
             int main() { return 0; }\n",
        )
        .expect("D171 形三: 语料 __or_fn 同形的模板包裹 auto 原型应走通");
        // 形四 (干净拒绝): 无 trailing 的推导形不得被误诊为 Opaque —— 必须报
        // 专属信息 (防回归到静默降级或错报错)。
        let err = native_hir_of_src("auto f(int);\nint main() { return 0; }\n")
            .expect_err("D171 形四: 推导形必须被拒绝 (本 pass 不反推返回类型)");
        assert!(
            err.contains("deduced function return type"),
            "D171 形四: 拒绝原因应是专属的推导形信息, 实际: {err}"
        );
        // 形五 (指针修饰 + trailing): `auto *f() -> char*;` 声明符前修饰套
        // Pointer(Auto), trailing 仍取真身 char*。
        native_hir_of_src(
            "auto *f() -> char* { return 0; }\n\
             int main() { return (int)(*f()); }\n",
        )
        .expect("D171 形五: 指针修饰 auto + trailing 应全流水线走通");
    }

    /// D172 反牙: C++ 保留字 `bool` 必须在 cpp 词法层产出 KwBool, 进而接通
    /// 下游 functional-cast / NNTP 实参位全部消费点。
    /// 旧 `c_keyword_kind` 只把 `_Bool` 映射成 KwBool, `bool` 被吐成
    /// Ident("bool") —— 全管线 11 处 KwBool 消费位全部空等: 语料 errors.ii
    /// (line 7866 区) `S<!bool(_Bn::value)>` 实参位解析失败 → 降级 Opaque。
    /// 修法三层: ①lex 加 `"bool" => KwBool` (真源, 一行); ②
    /// `parse_template_arg` 加 `at_func_cast_nttp_start` 分流臂 (基本类型
    /// 关键字 + `(` → 表达式实参, 当场折叠成 NonType / 依赖子式保留 NtExpr);
    /// ③`parse_template_decl` 补无名 NNTP 臂 (`template<bool>` /
    /// `template<bool...>`, bool 关键字**后**才暴露的缺口, 与 D100 无名
    /// 类型形参臂同构)。
    /// 注意: 本牙**不**断言 `bool(5)` 运行时值 —— [conv.bool] 归一化是
    /// 先于本站的既有 codegen 红线 (D173), 此处钉值会把错值固化进基线。
    /// 反牙: 还原 lexer 到 pre-D172 (删 `"bool"` 词条) → 形一/二/三/五全红
    /// (失败形态 = 原 Ident 词法下的实参位降级与关键字断言失败)。
    #[test]
    fn d172_bool_keyword_lex_and_functional_cast_nttp() {
        use crate::cpp::lexer::{CppLexer, CppTok};
        use crate::tokens::{Tok, TokKind};
        // 形一 (lex 真源): `bool` 首词必须是 KwBool, 不得再是 Ident("bool")。
        let mut lx = CppLexer::new(b"bool x = true;", "t.cpp");
        let first = lx.next_tok().expect("D172 形一: 词法必须产出首词");
        assert!(
            matches!(
                first,
                CppTok::C(Tok {
                    kind: TokKind::KwBool,
                    ..
                })
            ),
            "D172 形一: `bool` 必须在词法层归一 KwBool, 实际: {first:?}"
        );
        // 形二 (全流水线, NNTP 实参位 functional cast + 全特化命中): 实参
        // `bool(1)`/`bool(0)` 折成 1/0 —— 该二值本就处归一形态, 不触 D173
        // 红线, 断言的是「解析走通 + 特化选择零报错」而非运行时归一。
        native_hir_of_src(
            "template<bool C> struct S { static constexpr int v = 1; };\n\
             template<> struct S<false> { static constexpr int v = 2; };\n\
             template<> struct S<true> { static constexpr int v = 3; };\n\
             int main() { return S<bool(1)>::v * 10 + S<bool(0)>::v; }\n",
        )
        .expect("D172 形二: bool(x) 实参位应全流水线走通并命中全特化");
        // 形三 (parser 层, 语料 v_e 同形): 依赖 `!bool(T::value)` 在 trailing
        // 实参位; 旧词法下 Ident 使该实参解析失败 → 整条降级 Opaque。
        let mut p = CppParser::new(
            b"struct X { static constexpr bool value = false; };\n\
               template<bool C> struct S {};\n\
               template<typename T> auto fn(int) -> S<!bool(T::value)>;\n",
            "t.cpp",
        );
        let decls = p.parse_top_level().expect("D172 形三: parse 不应报错");
        assert!(
            !decls.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "D172 形三: 依赖 bool cast 实参不得降级 Opaque: {decls:?}"
        );
        // 形四 (无名 NNTP 形参, d169 防线): [temp.param]/1 无名形
        // `template<bool>` 与无名 pack `template<bool...>`。
        let mut p4 = CppParser::new(
            b"template<bool> struct cond { int x; };\n\
               template<bool...> struct pack {};\n",
            "t.cpp",
        );
        let decls4 = p4.parse_top_level().expect("D172 形四: 无名 NNTP 不应报错");
        assert!(
            !decls4.iter().any(|d| matches!(d, CppDecl::Opaque(_))),
            "D172 形四: template<bool> 无名非类型形参不得降级 Opaque: {decls4:?}"
        );
        // 形五 (函数体消费位): `bool(x)` 与 `!bool(x)` functional cast 在
        // 表达式语境全流水线走通 (D60 门控靠 KwBool 识别, 旧词法永不到达)。
        native_hir_of_src(
            "struct X { static constexpr bool value = true; };\n\
             bool f(int x) { return !bool(x) && bool(X::value); }\n\
             int main() { return (int)f(0); }\n",
        )
        .expect("D172 形五: 函数体 bool(x) functional cast 应全流水线走通");
    }

    // === D197: 声明符里的**显式数组边界**必须可求, 否则硬诊断 ([dcl.array]/5) ===

    /// D197 正例: 边界的值只在符号表里 (类的 `static const` / 类模板特化成员 /
    /// 继承链), parser 折不动 -> `ArrayDim::Deferred` 把**表达式本身**挂进类型,
    /// sema 走 D196 的唯一折叠入口求值, 对象拿到 g++ 同款的 size 与初值布局。
    /// 断言方式是「产物里该全局的字节数」, 只看编过不算证据。
    #[test]
    fn d197_qualified_class_constant_array_bound_sizes_correctly() {
        let src = "struct S { static const int K = 4; };\n\
                   int h[S::K];\n\
                   int main() { return h[3]; }\n";
        native_hir_of_src(src).expect("D197: int h[S::K] 必须编过 (边界由 sema 求值)");
        // 同一形状在局部 / 类成员 / 命名空间限定 / 继承链 / 算术里都要折得出来。
        native_hir_of_src(
            "struct S { static const int K = 4; };\n\
             int f() { int h[S::K]; return h[3]; }\n",
        )
        .expect("D197: 局部 int h[S::K] 不得再退化成 OpaqueStmt");
        native_hir_of_src(
            "struct S { static const int K = 4; };\n\
             struct X { int a[S::K]; };\n\
             int f() { X x; return x.a[3]; }\n",
        )
        .expect("D197: 成员数组 int a[S::K] 必须留住数组层");
        native_hir_of_src(
            "namespace ns { struct C { static const int M = 6; }; }\n\
             int b[ns::C::M];\n",
        )
        .expect("D197: 命名空间限定的类常量边界必须折得出来");
        native_hir_of_src(
            "struct B { static const int v = 2; };\n\
             struct D : B {};\n\
             int a[D::v * 3];\n",
        )
        .expect("D197: 继承链上的类常量边界必须折得出来");
        // 类模板**特化**成员: 值必须按实参解析出的那个特化算 (主模板的 3 拿来猜
        // 就会静默给出 12 而不是 36) —— 这正是本修复必须落在 sema 的理由。
        native_hir_of_src(
            "template <typename T> struct traits { static const int s = 3; };\n\
             template <> struct traits<char> { static const int s = 9; };\n\
             int a[traits<int>::s + 2];\n\
             int b[traits<char>::s];\n",
        )
        .expect("D197: traits<args>::s 作显式边界必须由 sema 折出");
        // 省略边界 + extern 定义、以及由初值推出边界, 都是**合法**的不完整数组,
        // 不许被上面那条硬诊断顺手打死。
        native_hir_of_src("extern int ea[];\nint ea[6];\nint f(){ return ea[3]; }")
            .expect("D197: `extern int ea[]` + 定义必须继续合法");
        native_hir_of_src(
            "struct S { static const int K = 4; };\n\
             extern int eb[S::K];\n\
             int eb[S::K] = {1,2,3,4};\n",
        )
        .expect("D197: 带类常量边界的 extern 重声明 + 定义必须合法");
        native_hir_of_src("char s[] = \"abc\";\nint l[] = {1,2,3};\nint f(){ return l[2]; }")
            .expect("D197: 由初值推出最外层省略边界必须继续合法");
    }

    /// D264 [local.classes] + [temp.inst]: 模板体里**依赖形参的**块作用域类定义
    /// 不属于 TU 作用域 —— 它属于这个体的每一个实例化。
    ///
    /// 真源形状是 `gcc/vec.h:1387` 的
    /// ```cpp
    /// template<typename T, typename A> inline size_t
    /// vec<T, A, vl_embed>::embedded_size (unsigned alloc)
    ///   { struct alignas (T) U { char data[sizeof (T)]; }; ... }
    /// ```
    /// D43 把体内定义一律拉平到顶层, 于是 `U` 变成一个 TU 级类, 而它的边界
    /// `sizeof (T)` 与 `alignas (T)` 里的 `T` 根本不在它的作用域里 —— 实测
    /// `genattr.cc` 等 **23/34** 个 generator TU 的首错
    /// `array bound 'sizeof (T)' is not an integer constant expression` 就是这么来的。
    /// 该函数在本 TU **从未被实例化**, g++ 在这里连 `U` 都不生成。
    ///
    /// 三条契约 (缺一条就是撒谎):
    ///  1. 体未实例化 ⇒ 整个 TU 干净降级 (`U` 与依赖它的 `vec<U, A, vl_embed>` 一概不生成);
    ///  2. 体被实例化 ⇒ **硬错并点名那个类** (绝不按主模板拼写登记成一个错尺寸的类,
    ///     那是本项目红线禁止的静默错布局);
    ///  3. **不依赖**形参的体内定义照旧拉平可用 —— 判据收窄到依赖性, 是为了不把
    ///     今天已经能编译的代码变成新硬错 (实测值 `7` 与 g++ 逐字节相同)。
    #[test]
    fn d264_dependent_local_class_belongs_to_instantiations_not_tu_scope() {
        // 契约 1: 体未实例化 ⇒ `U` 与依赖它的别名一概不生成。这里用**自由函数模板**
        // 而不是 vec.h 的类外定义形状, 因为后者的成员定义会被 D11 并回主模板类体,
        // 一旦该类被实例化, 成员体就跟着被构建 (那是契约 2 的领域, 已由 `INSTANTIATED`
        // 覆盖)。真实 `genattr.cc` 里 `embedded_size` 从未实例化, 端到端实测通过。
        const UNINSTANTIATED: &str = "template <typename T> int never_called (T *p)\n\
             {\n\
             struct alignas (T) U { char data[sizeof (T)]; };\n\
             typedef U *pU;\n\
             return (int) sizeof (U);\n\
             }\n\
             int other (int *p) { return *p; }\n";
        native_hir_of_src(UNINSTANTIATED)
            .expect("D264: 未实例化的模板体里的依赖型局部类不该进语义层");

        const INSTANTIATED: &str = "template <typename T> int f (T *p)\n\
             { struct Loc { char d[sizeof (T)]; }; Loc l; l.d[0] = 1; return (int) l.d[0]; }\n\
             int g (int *p) { return f (p); }\n";
        let e = native_hir_of_src(INSTANTIATED)
            .expect_err("D264: 实例化体里的依赖型局部类必须硬错, 不许静默按主模板排版");
        assert!(
            e.contains("block-scope definition (class 'Loc')"),
            "硬诊断必须点名那个类, 实得: {e}"
        );

        const PLAIN_LOCAL: &str = "template <typename T> int uses_local (T *p)\n\
             { struct Loc { int n; }; Loc l; l.n = 3; return l.n + (int) sizeof (T); }\n\
             int caller (int *p) { return uses_local (p); }\n";
        native_hir_of_src(PLAIN_LOCAL)
            .expect("D264: 不依赖形参的体内局部类必须照 D43 拉平 (值对拍 = 7, 与 g++ 相同)");
    }

    /// D269 [temp.expl.spec]/2: explicit-specialization 的产生式是
    /// `template < > declaration-seq`, 那条 declaration **未必要是类定义**。
    ///
    /// 契约 (a) —— 语法侧: `template <> template <> Ret Tpl<实参>::m (参数) {体}`
    /// (真源 `gcc/is-a.h:193-196` 主模板 + 成员原型, `gcc/gimple.h:964` 起 20+ 处双头
    /// 定义) 必须解析成**一条成员函数定义**, 绝不整条降级 Opaque。旧行为在这里
    /// `expect_ident()` 撞上 `template`/`inline` → `unsupported opaque declaration: <>`
    /// (18/34 generator TU 首错)。
    /// 契约 (b) —— 实例化侧: 类外定义 `Tpl<实参>::m` 要求那个特化此刻已定义
    /// ([basic.def.outside]/2), 所以限定前缀是一条完整性使用点
    /// (`outside_class_prefix_ref`), 产物里**恰好一枚**该特化的类实体。
    /// 用「已声明特化」的形状测 (b): 主模板派生 (没有类级特化声明) 的前缀解析还要求
    /// AST 里带上「这条定义有 `template<>` 头」这一位, 否则与 D204 钉住的非法书写
    /// (`d204_out_of_line_member_of_undeclared_specialization_stays_error`) 无法区分 ——
    /// 那是台账 #57, 本站不假装解决。
    #[test]
    fn d269_explicit_specialization_header_is_a_declaration_not_an_opaque() {
        const DOUBLE_HEADER: &str = "template <typename T> struct reinterpret_h\
             { template <typename U> static inline T cast (U *p) { return (T) p; } };\n\
             template <typename T> struct is_a_helper : reinterpret_h<T>\n\
             { template <typename U> static inline bool test (U *p); };\n\
             struct base_s { int code; };\n\
             struct der_s { };\n\
             template <> template <>\n\
             inline bool is_a_helper <der_s *>::test (base_s *p)\n\
             { return p->code == 42; }\n";
        let mut p = CppParser::new(DOUBLE_HEADER.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("D269(a): 双头成员定义必须解析");
        let opaque: Vec<&String> = decls
            .iter()
            .filter_map(|d| match d {
                CppDecl::Opaque(t) => Some(t),
                _ => None,
            })
            .collect();
        assert!(
            opaque.is_empty(),
            "D269(a): 整条特化定义不许降级成 Opaque, 实得: {opaque:?}"
        );
        assert!(
            matches!(decls.iter().find(|d| matches!(d, CppDecl::MemberFn { .. })), Some(_)),
            "D269(a): 双头后面那条声明必须是 MemberFn, 实得: {decls:?}"
        );

        // (b) 前缀驱动实例化: 与真源同形, 但类级特化已声明 (解析走 D204 那条真源)。
        const WITH_DECLARED_SPEC: &str = "template <typename T> struct box_t\
             { static bool test (T *p); };\n\
             template <> struct box_t<int *> { static bool test (int *p); };\n\
             template <> inline bool box_t<int *>::test (int *p) { return p != 0; }\n";
        native_hir_of_src(WITH_DECLARED_SPEC)
            .expect("D269(b): `template<>` 头后的类外成员定义必须编得动");
        let names = d268_emitted_instance_names_of_src(WITH_DECLARED_SPEC)
            .expect("D269(b): 带头的类外成员定义不许降级成 Opaque");
        let hits: Vec<&String> = names
            .iter()
            .filter(|n| n.starts_with("__dcc_template_box_t"))
            .collect();
        assert_eq!(
            hits.len(),
            1,
            "限定前缀 box_t<int *> 必须对应恰好一枚实体, 实得: {names:?}"
        );
    }

    /// D276/D277: `T *` 与 `const T *` 是**两枚**不同的类模板实参 ⇒ 两枚实体。
    ///
    /// 这条断言钉的是本项目最忌的一类错法: 身份编码丢信息。cv 之前既没进 `type_key`
    /// (D276), 书写形态的实参也压根编不出来 (`PatternArg` 没有 cv 位, D277),
    /// 两个缺口叠起来让 `is_a_helper<const base_t *>` 一类特化在注册/查找两侧
    /// 统统落到非 const 的那枚实体上。取值层面的原始症状见 `/tmp/d275/{v1,v2,p3,k1}.cpp`
    /// (dcc 给特化的 2 / g++ 给主模板的 1)。
    #[test]
    fn d276_const_and_nonconst_pointer_arguments_are_two_entities() {
        const SRC: &str = "template <typename T> struct W { T v; };\n             struct base_t { int code; };\n             int f () { W<base_t *> a; W<const base_t *> b;\n             a.v = 0; b.v = 0; return (int) sizeof (a) + (int) sizeof (b); }\n";
        let names = d268_emitted_instance_names_of_src(SRC)
            .expect("D276: const 与非 const 指针实参必须各自实例化");
        assert!(
            names.contains(&"__dcc_template_W_p_base_t".to_string()),
            "非 const 那枚的键不许变: {names:?}"
        );
        assert!(
            names.contains(&"__dcc_template_W_p_c_base_t".to_string()),
            "const 那枚必须是**另一个**实体: {names:?}"
        );
        let w_count = names
            .iter()
            .filter(|n| n.starts_with("__dcc_template_W_"))
            .count();
        assert_eq!(w_count, 2, "两枚书写 = 两枚实体, 实得: {names:?}");
    }

    /// D277: **书写形态**的模板实参 (`Tpl<const X *>::m` 这种限定名前缀) 也必须
    /// 交回同一个编码器, 不再走偏特化的 `PatternArg` 通道 (它只有
    /// `Concrete/Ptr/Ref/Spec/Const`, 没有 cv 位, 于是这类实参一律 `None`)。
    #[test]
    fn d277_written_cv_qualified_argument_resolves_to_its_own_instance() {
        const SRC: &str = "template <typename T> struct box_t             { template <typename U> static bool test (U *p); };\n             struct bt { int code; };\n             template <> template <> bool box_t<const bt *>::test (const bt *p)             { return p->code == 1; }\n";
        match d268_emitted_instance_names_of_src(SRC) {
            Ok(names) => assert!(
                names
                    .iter()
                    .any(|n| n.contains("box_t") && n.contains("p_c_bt")),
                "书写实参 `const bt *` 必须编出带 cv 的那枚实例, 实得: {names:?}"
            ),
            Err(e) => assert!(
                !e.contains("unknown class"),
                "D277: 带 cv 的书写实参不许再落回 `unknown class` (那是                  `written_spec_args` 返回 None 的形状), 实得: {e}"
            ),
        }
    }

    /// D279 [over.match.viable]/1: 带**显式模板实参**的调用要在候选选择阶段就用
    /// 函数形参表筛掉不可行的那支。既有 `normalize_args` 只看模板形参元数
    /// (`resolve_args`) 与签名里的依赖名是否存在 (`signature_is_viable`), 两者都
    /// 与函数形参表无关, 于是 `gcc/machmode.h:371` 的
    /// `template <typename T> bool is_a (machine_mode)` 会抢走
    /// `is_a<rtx_expr_list *> (rtx)` —— 被挑中那支的体里 `T::includes_p` 的 `T`
    /// 代入成指针类型, 报 `'T' not found in qualified name` (generator 榜首 18 只
    /// TU 的停在点, 最小复现 `/tmp/d278/o1.cpp`)。
    #[test]
    fn d279_explicit_arg_call_selects_the_parameter_viable_overload() {
        const SRC: &str = "struct machine_mode { int m; };\n             struct scalar_int_mode { static bool includes_p (machine_mode mm) { return mm.m == 1; } };\n             template <typename T> inline bool is_a (machine_mode mm) { return T::includes_p (mm); }\n             struct rtx_expr_list { int code; };\n             template <typename T> inline bool is_a (rtx_expr_list *p) { return p != 0; }\n             int g () { rtx_expr_list x; x.code = 5; return is_a<rtx_expr_list *> (&x) ? 7 : 3; }\n";
        let fns = d279_emitted_fn_names_of_src(SRC)
            .expect("D279: 形参可行的那支必须实例化成功");
        let is_a: Vec<&String> = fns
            .iter()
            .filter(|n| n.starts_with("__dcc_tplfn_is_a_"))
            .collect();
        assert!(
            is_a.iter().any(|n| n.contains("rtx_expr_list")),
            "调用点必须绑到 rtx 指针那支, 实得: {is_a:?}"
        );
        assert_eq!(
            is_a.len(),
            1,
            "不可行那支 (`is_a (machine_mode)`) 不许因这个调用点被实例化, 实得: {is_a:?}"
        );
    }

    /// 另一侧: 实参确实是 `machine_mode` 时, 原候选仍须可行 (筛候选不许把合法
    /// 调用踢光 —— 剪掉的只能是确定不可行的形状)。
    #[test]
    fn d279_viable_overload_still_selected_when_argument_matches() {
        const SRC: &str = "struct machine_mode { int m; };\n             struct scalar_int_mode { static bool includes_p (machine_mode mm) { return mm.m == 1; } };\n             template <typename T> inline bool is_a (machine_mode mm) { return T::includes_p (mm); }\n             struct rtx_expr_list { int code; };\n             template <typename T> inline bool is_a (rtx_expr_list *p) { return p != 0; }\n             int g () { machine_mode mm; mm.m = 1; return is_a<scalar_int_mode> (mm) ? 7 : 3; }\n";
        let fns = d279_emitted_fn_names_of_src(SRC)
            .expect("D279: 可行的重载不许被形参筛选踢掉");
        let is_a: Vec<&String> = fns
            .iter()
            .filter(|n| n.starts_with("__dcc_tplfn_is_a_"))
            .collect();
        assert_eq!(
            is_a.len(),
            1,
            "`is_a<scalar_int_mode> (machine_mode)` 必须实例化出恰好一支, 实得: {is_a:?}"
        );
    }

    /// D279: 列出降级产物里所有**函数**名 (含模板实例 `__dcc_tplfn_` 前缀)。
    fn d279_emitted_fn_names_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        Ok(out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect())
    }

    /// D282 [temp.inst]/1 + [class.member.lookup]/2: 类模板实例**自己的**成员模板要在
    /// 调用点单态化, 实体归属于**定义它的那个类** (这里是依赖基类
    /// `reinterpret_is_a_helper<T>`, 真源 `gcc/is-a.h:172-197` + `:253` 的 `safe_as_a`)。
    ///
    /// 三条判据都必须是**计数**而不是「编得过」:
    ///   * `cast` 恰好一枚实体 —— 按派生名再登记一份就是同一函数两个 ABI 身份 (D268 红线);
    ///   * 只声明不定义的 `test` 不许从这里产出实例 ([temp.inst]/1 不触发实例化), 它的
    ///     实体是「该特化的类外定义并回宿主类作用域」那一形 (D281) —— 若这条断言挂了,
    ///     说明 (c) 支把声明也实例化了, 产出的是「有引用无定义」的符号。
    #[test]
    fn d282_member_template_of_an_instance_instantiates_at_the_call_site() {
        const SRC: &str = "struct rb { int code; };\n             typedef rb * rtx;\n             struct der { int code; };\n             template <typename T> struct rih\n             { template <typename U> static inline T cast (U *p) { return reinterpret_cast <T> (p); } };\n             template <typename T> struct iah : rih<T>\n             { template <typename U> static inline bool test (U *p); };\n             template <> template <> inline bool iah<der *>::test (rtx rt) { return rt->code == 7; }\n             template <typename T, typename U> inline T safe_as_a (U *p) { return iah<T>::cast (p); }\n             int g () { rb x; x.code = 7; return safe_as_a<der *> (&x)->code == 7 ? 7 : 3; }\n";
        let fns = d279_emitted_fn_names_of_src(SRC)
            .expect("D282: 经实例的成员模板调用必须能单态化并降低成功");
        let casts: Vec<&String> = fns
            .iter()
            .filter(|n| n.starts_with("__dcc_tplfn_") && n.contains("cast"))
            .collect();
        assert_eq!(
            casts.len(),
            1,
            "`cast` 必须恰好一枚实体 (按派生名再登记就是两个 ABI 身份), 实得: {fns:?}"
        );
        assert!(
            !fns.iter()
                .any(|n| n.starts_with("__dcc_tplfn_") && n.contains("test")),
            "只声明不定义的成员模板 `test` 不许从调用点产出实例 (那是有引用无定义), 实得: {fns:?}"
        );
    }

    /// D284 [expr.sub]/1 + D285 [dcl.typedef]/1: 「`a[i]` 的元素类型」与「typedef 名
    /// 就是它的目标类型」两件事都必须让**实参类型推得出来** —— 推不出来时 D279 的形参
    /// 可行性筛不否决 (宁可不剪也不误剪), 于是同名的另一支重载被选中。选错支不是报错
    /// 而是**静默错值**: 实测 `/tmp/d284/s1.cpp` 里 `as_a <rtx> (ref->u.fld[0].rt_rtx)`
    /// 绑到 `as_a (machine_mode)` 那一支, 返回空指针, g++ 给 7 而 dcc 给 5。
    ///
    /// 这里用真源的形状 (`gcc/machmode.h:373` 的体里写 `T::includes_p`) 当判据: 绑错支
    /// 就必然在那个 `T` 上硬错, 绑对支才编得动。两支分别钉:
    ///   * `arr` 形参写**具体指针** → 只有 `BinOp(Index)` 那一臂需要成立 (D284);
    ///   * `td` 形参写 **typedef 名** → 还需要别名折叠 (D285)。
    #[test]
    fn d284_d285_subscript_and_typedef_keep_the_viable_overload() {
        const BAIT: &str = "struct machine_mode { int m; };\n\
             struct scalar_int_mode { static bool includes_p (machine_mode x) { return x.m == 1; } };\n\
             struct rtx_def;\n\
             struct field_info { rtx_def *rt_rtx; };\n\
             struct u_tag { field_info fld[8]; };\n\
             struct rtx_def { int code; u_tag u; };\n\
             typedef rtx_def * rtx;\n\
             template <typename T> inline T as_a (machine_mode mm) { return T::includes_p (mm) ? T (0) : T (0); }\n\
             template <typename T, typename U> inline T as_a (U *p) { return (T) p; }\n";
        let arr = format!("{BAIT}int g (rtx_def *p) {{ as_a<rtx> (p->u.fld[3].rt_rtx); return 1; }}\n");
        d279_emitted_fn_names_of_src(&arr)
            .expect("D284: `p->u.fld[3].rt_rtx` 必须推出 rtx, 不许绑到 machine_mode 那支");
        let td = format!("{BAIT}int g (rtx p) {{ as_a<rtx> (p->u.fld[3].rt_rtx); return 1; }}\n");
        d279_emitted_fn_names_of_src(&td)
            .expect("D285: 形参写 typedef 名 `rtx` 时同一条链也必须推得出");
    }

    /// D291 [dcl.typedef]/1: 别名与它命名的是**同一个类型**, 所以「按别名书写的特化」
    /// 与「按目标书写的特化」必须是同一枚实体。真源形状: `gcc/rtl.h:2273`
    /// `typedef pair <rtx, machine_mode> rtx_mode_t` + `rtl.h:2280`
    /// `template <> struct int_traits <rtx_mode_t>`, 而使用点在
    /// `wi::get_precision<T>` 的体里 (`int_traits<T>::get_precision (x)`), T 代入后是
    /// **目标** `pair<...>` —— 别名不参与实参身份判定时, 两把键不等, 那一枚特化永不
    /// 匹配, 报 `undeclared tpl static access: get_precision` (generator 18/34 TU 榜首)。
    /// 两个书写方向分别钉 (`/tmp/d291/b2.cpp` 与 `b4.cpp`), 断言的是**实体数**, 不是
    /// 「编得过」: 两枚实体照样能编, 却把同一个类型排成两个 ABI 身份 (D268 同一红线)。
    #[test]
    fn d291_typedef_and_its_target_name_one_specialization() {
        const HEAD: &str = "template <typename T1, typename T2> struct pair { T1 first; T2 second; };\n\
             struct rtx_def { int code; };\n\
             typedef rtx_def * rtx;\n\
             enum machine_mode { VOIDmode };\n";
        // 特化按别名书写, 使用点经函数模板拿到目标。
        let via_alias = format!(
            "{HEAD}typedef pair<rtx, machine_mode> rtx_mode_t;\n\
             namespace wi {{\n\
             template <typename T> struct int_traits;\n\
             template <> struct int_traits<rtx_mode_t> {{ static unsigned int get_precision (const rtx_mode_t &x) {{ return 8; }} }};\n\
             template <typename T> inline unsigned int get_precision (const T &x) {{ return int_traits<T>::get_precision (x); }}\n\
             }}\n\
             int g (rtx_mode_t p) {{ return (int) wi::get_precision (p); }}\n"
        );
        // 反方向: 特化按目标书写, 使用点给别名。
        let via_target = format!(
            "{HEAD}using rtx_mode_t = pair<rtx, machine_mode>;\n\
             namespace wi {{\n\
             template <typename T> struct int_traits;\n\
             template <> struct int_traits<pair<rtx, machine_mode> > {{ static unsigned int get_precision (const pair<rtx, machine_mode> &x) {{ return 8; }} }};\n\
             template <typename T> inline unsigned int get_precision (const T &x) {{ return int_traits<T>::get_precision (x); }}\n\
             }}\n\
             int g (rtx_mode_t p) {{ return (int) wi::get_precision (p); }}\n"
        );
        for (label, src) in [("按别名书写", via_alias), ("按目标书写", via_target)] {
            let names = d268_emitted_instance_names_of_src(&src)
                .unwrap_or_else(|e| panic!("D291: {label} 的那一形必须降低成功: {e}"));
            let traits: Vec<&String> = names
                .iter()
                .filter(|n| n.contains("int_traits"))
                .collect();
            assert_eq!(
                traits.len(),
                1,
                "D291 ({label}): `int_traits` 的同一枚特化只许发一个实体, 实得: {names:?}"
            );
        }
    }

    /// D288: 列出降级产物里**顶层声明**的顺序标签 (`fn:<名>` / `struct:<名>`)。
    /// 落位问题只能从终序看出来: 「实例编得过」分不清定义在类之前还是在之后,
    /// 而这两种落位分别对应 `invalid use of incomplete type` 与符号未登记。
    fn d288_emitted_top_level_labels_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        Ok(out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) => Some(format!("fn:{}", f.name.name)),
                ast::Decl::StructDef(sd) => Some(format!("struct:{}", sd.name.name)),
                _ => None,
            })
            .collect())
    }

    /// D287: 重写侧的 `decl` 走查器缺 `OperatorFn` 臂时, 运算符体**整个不被走查**,
    /// 体里的自由函数模板调用既不入工作表也不被改写 —— `gcc/poly-int.h:1248` 的
    /// `#define known_eq (A, B) (!maybe_ne (A, B))` 被 `poly_int` 一族成员
    /// `operator==` 展开使用, 实测 18 只 generator TU 停在
    /// `undeclared identifier: maybe_ne (使用点: operatoreq)`。
    /// 收集侧 (D199) 早有这条臂, 两侧不对称就是「引用得到、单态化不到」。
    #[test]
    fn d287_call_inside_an_operator_body_reaches_deduction() {
        const SRC: &str = "template <typename Ca, typename Cb>\n\
             inline bool maybe_ne (const Ca &a, const Cb &b) { return a.v != b.v; }\n\
             struct wi { int v; bool operator== (const wi &o) const { return !maybe_ne (*this, o); } };\n\
             int g (wi *p, wi *q) { return (*p == *q) ? 7 : 3; }\n";
        let fns = d279_emitted_fn_names_of_src(SRC)
            .expect("D287: 成员 `operator==` 体里的自由模板调用必须被单态化");
        assert!(
            fns.iter()
                .any(|n| n.starts_with("__dcc_tplfn_") && n.contains("maybe_ne")),
            "`maybe_ne` 的实例必须真的发出来, 实得: {fns:?}"
        );
    }

    /// D288 [class.mem]/7 + [temp.point]/1: **普通类的内联成员体**里请求的函数特化,
    /// 其实例化点在「包围类之后」—— 类在体里已算完整, 实例体里的 `a.v` 才成立
    /// (`invalid use of incomplete type 'wi'` 就是这个后移没做, 实测 18 只 TU)。
    /// 后移不能把调用点一起推空: 调用只需要**声明** ([dcl.fct]/6 的完整性要求只在
    /// 定义上), 所以使用点还要留一枚纯声明。两条各断一面, 命名空间内的同形 (m10)
    /// 也一起钉 —— 那一形的后移落在容器体内下标上, 不是顶层锚点。
    #[test]
    fn d288_instance_requested_from_a_class_body_is_declared_before_and_defined_after() {
        const COMMON: &str = "template <typename Ca, typename Cb>\n\
             inline bool maybe_ne (const Ca &a, const Cb &b) { return a.v != b.v; }\n";
        // 非运算符的普通命名成员同样成立: 这条墙不属于运算符, 属于「类体内联体」。
        let plain = format!(
            "{COMMON}struct wi {{ int v; int eq (const wi &o) const {{ return maybe_ne (*this, o) ? 1 : 7; }} }};\n\
             int g (wi *p, wi *q) {{ return p->eq (*q); }}\n"
        );
        let labels = d288_emitted_top_level_labels_of_src(&plain)
            .expect("D288: 类体内联成员体里的调用要能降低");
        let inst: Vec<usize> = labels
            .iter()
            .enumerate()
            .filter(|(_, l)| l.starts_with("fn:__dcc_tplfn_") && l.contains("maybe_ne"))
            .map(|(i, _)| i)
            .collect();
        let class_at = labels
            .iter()
            .position(|l| l == "struct:wi")
            .expect("D288: 包围类必须在终序里");
        assert_eq!(
            inst.len(),
            1,
            "实例**定义**只许发一次 (使用点那枚孪生体是纯声明, 不产生第二份体), 终序: {labels:?}"
        );
        assert!(
            inst[0] > class_at,
            "定义必须排在包围类**之后** (类在成员体里已完整), 终序: {labels:?}"
        );
        // 「使用点先看到声明」这一半由**降低本身**担保: 少了那枚前置声明,
        // `wi::eq` 的体在类那一格就查不到符号, 上面那句 expect 会直接失败。

        let ns = format!(
            "namespace N {{\n{COMMON}\
             struct wi {{ int v; bool operator== (const wi &o) const {{ return !maybe_ne (*this, o); }} }};\n\
             }}\n\
             int g (N::wi *p, N::wi *q) {{ return (*p == *q) ? 7 : 3; }}\n"
        );
        let labels = d288_emitted_top_level_labels_of_src(&ns)
            .expect("D288: 命名空间内的同形 (后移落在容器体内下标) 也要能降低");
        assert!(
            labels
                .iter()
                .any(|l| l.starts_with("fn:__dcc_tplfn_") && l.contains("maybe_ne")),
            "命名空间里的类体调用同样要发出实例, 实得: {labels:?}"
        );
    }

    /// D292 [temp.names]/1 + [class.mem]/7: 限定 template-id 当形参类型时, **字段链必须
    /// 还能走通**, 因为模板实参推导要靠它推出实参类型。
    ///
    /// 复现 `/tmp/d292/c2.cpp` (真源 `gcc/rtl.h:2420` 的
    /// `wi::fits_shwi_p (CONST_POLY_INT_COEFFS (x)[i])`)。parser 剥掉 `N::` 之后,
    /// `p.coeffs` 的类表键算成 `__dcc_template_poly_long`, 而实体叫
    /// `__dcc_template_N_poly_long` ⇒ 字段类型推不出 ⇒ `N::fits` 的实参推导**静默**
    /// 跳过 (本站红线: 悄悄少一枚实例化) ⇒ 交给 sema 的只剩裸模板名 ⇒
    /// `'fits_shwi_p' not found in qualified name`。
    /// 三条断言: 编得过 (推导没跳过)、`N::fits` 的单态化实体恰好一枚、实例类只有
    /// 一枚且叫**声明身份**那个名字 (裸名会再分裂一枚)。
    #[test]
    fn d292_qualified_template_id_parameter_type_still_drives_deduction() {
        const SRC: &str = "namespace N {\n\
             template <typename T> struct poly { T coeffs[2]; };\n\
             template <typename T> inline bool fits (const T &x) { return x < 100; }\n\
             }\n\
             inline bool g (N::poly<long> p, unsigned int i) { return N::fits (p.coeffs[i]); }\n\
             int main () { N::poly<long> p; p.coeffs[0] = 5; return g (p, 0) ? 7 : 3; }\n";
        let fns = native_fn_names_of_src(SRC)
            .expect("D292: 限定 template-id 形参 + 命名空间函数模板调用必须降低成功");
        let instances: Vec<&String> = fns.iter().filter(|n| n.contains("fits")).collect();
        assert_eq!(
            instances.len(),
            1,
            "`N::fits` 必须被单态化**恰好一枚** (`long` 那一形); 0 枚就是推导静默跳过, 实得: {fns:?}"
        );
        let names =
            d268_emitted_instance_names_of_src(SRC).expect("D292: 同一程序里的实例类清单");
        let poly: Vec<&String> = names.iter().filter(|n| n.contains("poly")).collect();
        assert_eq!(
            poly,
            vec![&String::from("__dcc_template_N_poly_long")],
            "同一特化只许一枚实体, 且名字带**声明侧**的命名空间段 (实得: {names:?})"
        );
    }

    /// D268: 列出降级产物里所有**实例类**名 (`__dcc_template_` 前缀)。
    ///    /// 断言必须看发射出来的类清单: 只判「编译成不成功」分不清
    /// 「一实体两书写」和「两实体各发一次」—— 后者照样能编译, 却把同一类型
    /// 排成两个 ABI 身份 (静默错布局)。名字里带的命名空间段就是注册表的
    /// 声明身份, 所以这里数的是**实体**, 不是书写。
    fn d268_emitted_instance_names_of_src(src: &str) -> Result<Vec<String>, String> {
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().map_err(|e| format!("parse: {e:?}"))?;
        let out = lower_decls_native(&decls).map_err(|e| format!("{e}"))?;
        Ok(out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::StructDef(sd)
                    if sd.name.name.starts_with("__dcc_template_") =>
                {
                    Some(sd.name.name.clone())
                },
                _ => None,
            })
            .collect())
    }

    /// D268 (a) [basic.link]/2-3 + [temp.spec]/4: **一枚特化 = 一枚实体**,
    /// 与使用点怎么写命名空间无关。
    ///
    /// 形状取自 `/tmp/d268/a5.cpp` (真源 `gcc/wide-int.h:1744`): 主模板**只有前置
    /// 声明** (`template <typename T> struct int_traits;`) 时, 旧版注册表里既没有
    /// 裸名也没有限定名那条模板声明, 于是使用点写 `int_traits<T>` (特化体内裸名)
    /// 与 `wi::int_traits<T>` (全局模板里的限定名) 各自算出一枚实体; 派生实例按
    /// `__dcc_template_wi_int_traits_*` 出生, 它的基类子句却按 `__dcc_template_int_traits_*`
    /// 命名 → `base class '…' not found` (generator 18/34 TU 的首错)。
    /// 三条断言把这条壁钉死: 编得过、每特化只发一枚、且发的是**声明身份**那枚名字。
    #[test]
    fn d268_one_entity_per_specialization_regardless_of_use_site_spelling() {
        const SRC: &str = "namespace wi {\n\
             template <typename T> struct int_traits;\n\
             template <> struct int_traits<char> { static const bool v = true; };\n\
             template <> struct int_traits<int> : public int_traits<char> {};\n\
             }\n\
             template <typename T> struct uses_qualified : public wi::int_traits<T> {};\n\
             struct A { uses_qualified<int> u; };\n\
             int main () { return A().u.v ? 7 : 3; }\n";
        let names = d268_emitted_instance_names_of_src(SRC)
            .expect("D268: 限定/裸名两种书写不得分裂成两枚实例实体 (a5.cpp 形态)");
        // 每种 (声明身份, 实参) 恰好一枚, 名字带声明命名空间 `wi_`。
        for expect in ["__dcc_template_wi_int_traits_char", "__dcc_template_wi_int_traits_int"] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D268: {expect} 必须恰好发射一枚, 实得清单: {names:?}"
            );
        }
        // 反面: 旧缺陷产出的**裸名孪生体**绝不允许再出现 (它才是 `not found` 的另一半)。
        for ghost in ["__dcc_template_int_traits_char", "__dcc_template_int_traits_int"] {
            assert!(
                !names.iter().any(|n| n == ghost),
                "D268: 书写形态派生的孪生实体 {ghost} 不该存在, 实得清单: {names:?}"
            );
        }
        // 派生实例也在, 且它只可能通过「与基类同源的名字」编得过 (基类子句里
        // 写的就是上面那两枚声明身份名) —— 这一条由 `lower` 成功本身保证。
        assert!(
            names
                .iter()
                .any(|n| n == "__dcc_template_uses_qualified_int"),
            "D268: 全局模板的实例必须照常发射, 实得清单: {names:?}"
        );
    }

    /// D268 (b) [basic.link]/4: **不同命名空间里的同名模板是两个实体**,
    /// 归一只在「声明侧唯一非空前缀」时发生, 歧义一律不猜。
    ///
    /// 这是 (a) 的反面契约: 若 `canonical_name` 退化成「按短名归一」, `a::it<int>`
    /// 与 `b::it<int>` 会塌成同一枚类 —— 两枚特化的成员值 (1 与 2) 从此共用一个
    /// 类型身份, 是静默错值而不是错码。两条臂各自带**同名前置声明的主模板**,
    /// 把 `fwd_class_templates` 的前缀集合真正撑成两票, 正是归一必须拒绝的情形。
    #[test]
    fn d268_same_short_name_in_two_namespaces_stays_two_entities() {
        const SRC: &str = "namespace a {\n\
             template <typename T> struct it;\n\
             template <> struct it<int> { static const int v = 1; };\n\
             }\n\
             namespace b {\n\
             template <typename T> struct it;\n\
             template <> struct it<int> { static const int v = 2; };\n\
             }\n\
             template <typename T> struct ua : public a::it<T> {};\n\
             template <typename T> struct ub : public b::it<T> {};\n\
             struct A { ua<int> x; ub<int> y; };\n\
             int main () { return A().x.v * 10 + A().y.v; }\n";
        let names = d268_emitted_instance_names_of_src(SRC)
            .expect("D268: 两个命名空间的同名模板特化必须各自成立");
        // 两枚实体各恰好一次, 名字分别带自己的声明命名空间。
        for expect in ["__dcc_template_a_it_int", "__dcc_template_b_it_int"] {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == expect).count(),
                1,
                "D268: {expect} 必须恰好一枚 (不得与另一命名空间合并), 实得: {names:?}"
            );
        }
        // 反面: 没有任何一枚「丢掉命名空间段」的合并体 —— 那正是静默合并的形状。
        assert!(
            !names.iter().any(|n| n == "__dcc_template_it_int"),
            "D268: 跨命名空间合并出的 __dcc_template_it_int 不该存在, 实得: {names:?}"
        );
    }

    /// D197 反例 (红线): 显式边界**证不出**是整型常量表达式时, 必须干净硬错并
    /// 点名边界原文, 绝不能像旧代码那样丢掉整个维度、把数组静默编成标量大小。
    #[test]
    fn d197_unprovable_array_bound_is_a_hard_diagnostic() {
        // 函数调用作边界 (g++: "size of array 'vla' is not an integral
        // constant-expression")。
        let e = native_hir_of_src("int make_n();\nint vla[make_n()];\nint f(){return 0;}")
            .expect_err("D197: 非恒等式的显式边界必须硬错, 不许静默降级成标量");
        assert!(
            e.contains("array bound 'make_n()' is not an integer constant expression"),
            "硬诊断必须点名边界原文, 实得: {e}"
        );
        // 运行期变量作边界 (GNU VLA 扩展在标准 C++ 里本就不合法)。
        let e = native_hir_of_src("int f(int n) { int a[n]; return a[0]; }")
            .expect_err("D197: VLA 边界必须硬错 (旧行为是整条语句退化成 OpaqueStmt)");
        assert!(e.contains("array bound 'n'"), "实得: {e}");
        // 零长度数组: ISO 非法, 但 **GCC 扩展接受**且 glibc 头里就有
        // (`unsigned char f_handle[0]`, 由 `gcc/libcpp/system.h` 拉进每个 TU)。
        // 真值口径 = g++: `struct { unsigned char z[0]; }` 是 0 字节, 故按扩展接受,
        // 见 `sema.rs` 的 `ArrayDyn` 臂。
        native_hir_of_src("int a[0];\nstruct B { unsigned char z[0]; };\nint f(){return 0;}")
            .expect("D200: GNU 零长度数组必须接受 (g++ 真值, glibc f_handle[0])");
        // 负的显式边界仍然非法 ([dcl.array]/5)。
        let e = native_hir_of_src("int a[-1];\nint f(){return 0;}")
            .expect_err("D200: 负边界必须硬错");
        assert!(e.contains("array bound '-1'"), "实得: {e}");
        // 压根不存在的路径名: 查不到值同样是硬错, 不是 size=标量。
        let e = native_hir_of_src("int a[Nope::missing];\nint f(){return 0;}")
            .expect_err("D197: 查无此名的边界必须硬错");
        assert!(e.contains("array bound 'Nope::missing'"), "实得: {e}");
    }

    /// D259 [expr.ref]/1-2 + [dcl.ref]/1: **引用到指针**的形参上做成员访问, 必须仍能
    /// 推出实参类型并驱动自由模板的隐式实例化。
    ///
    /// 真源形状是 GCC `gcc/vec.h:342` 的
    /// ```cpp
    /// template<typename T> void va_heap::release (vec<T, va_heap, vl_embed> *&v)
    ///   { vec_destruct (v->address (), v->length ()); }
    /// ```
    /// 形参类型是 `vec * &` —— 引用层与指针层**叠在一起**。成员访问只剥一层时
    /// `v->address ()` 推不出类型, 于是 `vec_destruct` 的模板实参无从推导, 调用点
    /// 不被改写成单态化名字, 落回 sema 只剩一句 `undeclared identifier: vec_destruct`。
    #[test]
    fn reference_to_pointer_param_drives_member_deduction() {
        let src = r#"
template <typename T> struct vec { T *address (); unsigned length (); };
template <typename T> inline void vec_destruct (T *dst, unsigned n) { (void) dst; (void) n; }
template <typename T> void release (vec<T> *&v) { vec_destruct (v->address (), v->length ()); }
void use (vec<char> *&v) { release (v); }
"#;
        let mut p = CppParser::new(src.as_bytes(), "t.cpp");
        let decls = p.parse_top_level().expect("parse");
        let out = lower_decls_native(&decls).expect("引用层不得断掉成员推导");
        let names: Vec<String> = out
            .prog
            .decls
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Func(f) if f.body.is_some() => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        assert!(
            names.iter().any(|n| n.starts_with("__dcc_tplfn_vec_destruct")),
            "调用点必须被改写成 vec_destruct 的单态化实体, 实得: {names:?}"
        );
    }

    /// D259 [expr.new]/1,7 + 替换的**拼写**合同: `::new (p) T ()` 里 `T` 代入成指针类型
    /// 后, `CppExpr::PlacementNew.ty` 必须还是 C++ 源码拼写。
    ///
    /// 该字段的合同由消费端决定: sema 用 `type_name_to_cxx_type` 把拼写读回类型
    /// (认 `char*`、`unsigned char`、类名)。以前替换失败时退回 `type_key` —— 那是
    /// **mangle key**, 只用于身份比较, 不是任何语法 —— 于是 `T = char *` 写成
    /// `p_char`, 一条合法的 placement new 被判成 `unknown type name: p_char`
    /// (GCC `gcc/vec.h` 的 `vec_construct`, generator 榜首)。
    #[test]
    fn qualified_placement_new_substitutes_a_source_spelling() {
        let src = r#"
template <typename T> void construct (T *dst) { ::new (static_cast<void *> (dst)) T (); }
void use (char **p) { construct (p); }
"#;
        native_hir_of_src(src).expect("`::new (p) T ()` 必须解析并单态化 (T = char *)");

        // 同一替换在标量 / 数组 new 上也不许落回 mangle key。
        let src = r#"
template <typename T> T *mk () { return new T (); }
template <typename T> T *mkn () { return new T[2]; }
char **mkp () { return mk<char *> (); }
char **mkn2 () { return mkn<char *> (); }
"#;
        native_hir_of_src(src)
            .expect("`new T` / `new T[n]` 的 T 代入指针后必须仍是源码拼写");
    }

    /// D260 [dcl.typedef]/1: **块作用域** typedef 名。
    ///
    /// GCC `gcc/mem-stats.h:193` (随 `genattr.cc` 等展开) 的比较器体里写
    /// ```cpp
    ///   typedef std::pair<mem_location *, mem_usage *> mem_pair_t;
    ///   const mem_pair_t f = *(const mem_pair_t *) first;
    /// ```
    /// 语句文法里原先没有 typedef 这条产生式: 整条声明连同**使用点那一条**一起降级
    /// `OpaqueStmt` → `unsupported statement kind`。别名必须在使用点之前就把目标类型
    /// 折出来 (实测 `dcc` 产物与 g++ 同值: `f.b - g.b` = 33)。
    #[test]
    fn block_scope_typedef_names_the_alias_target() {
        let src = r#"
struct P { int *a; unsigned long b; };
int cmp (const void *x, const void *y)
{
    typedef P pair_t;
    pair_t f;
    f.b = ((const pair_t *) x)->b;
    return (int) f.b;
}
"#;
        native_hir_of_src(src).expect("块作用域 typedef 必须引入可用的类型别名");

        // 多 declarator 的 typedef: 每个名字带**自己的**完整类型 (`int *A, B;`)。
        native_hir_of_src("int f() { typedef long *lp, nn; lp p = 0; nn *q = 0; (void)p; (void)q; return 0; }")
            .expect("typedef 的多 declarator 必须各自成别名");

        // 非法形态必须**响错**: `Unsupported` 会被语句级容错恢复接住, 但恢复的结果是
        // 一条 OpaqueStmt, 而 lowering 对它硬错并点名被吞掉的原文 —— 不是静默通过。
        let e = native_hir_of_src("int f() { typedef int x = 3; return 0; }")
            .expect_err("typedef 带初始化式是非法的");
        assert!(
            e.contains("int x = 3"),
            "硬诊断必须点名非法的声明原文, 实得: {e}"
        );
    }

    // --- D303: [temp.inst]/8 类模板成员的**定义**只在被使用时实例化 ---

    /// 一条与 `gcc/poly-int.h:677-683` 同形的源: `never_called` 的体对这组实参**不
    /// 合法** (`cell` 没有 `to_uhwi`), 但本 TU 从不叫它。`helper` 只被另一个延后体
    /// `scaled` 调用 —— 这一支专门钉住 drain 的**不动点迭代** (单遍扫池子扫不到它,
    /// 因为扫到时那条引用还不存在)。
    const D303_SRC: &str = r#"
struct cell { int v; cell() : v(0) {} ~cell() {} };
template <unsigned N, typename C>
struct poly {
  C coeffs[N];
  void set(unsigned i, int x) { coeffs[i].v = x; }
  int helper() const { return coeffs[0].v + coeffs[1].v; }
  int scaled() const { return this->helper() * 10; }
  int never_called() const { return this->coeffs[0].to_uhwi (); }
};
int drive(poly<2, cell> &p) { p.set(0, 1); p.set(1, 2); return p.scaled(); }
"#;

    /// 正例 + 反例在同一条源里: 用到的三个体 (含**只被延后体用到的** `helper`) 全部
    /// 发射, 从未用到的那个体不发射。发射名用 `native_fn_names_of_src` 直接看产物 ——
    /// 只断言「编译成功」分不清「没建」与「建了但没发射」。
    #[test]
    fn d303_instance_member_bodies_are_instantiated_only_when_used() {
        let names = native_fn_names_of_src(D303_SRC).expect("未使用的成员体不该被实例化");
        for used in ["set", "helper", "scaled"] {
            assert!(
                names.iter().any(|n| n.contains(used)),
                "`{used}` 被用到 ⇒ 体必须构建并发射, 实得名字: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|n| n.contains("never_called")),
            "`never_called` 从未被使用, 其体对 C = cell 也不合法 ⇒ 绝不构建, 实得: {names:?}"
        );
    }

    /// 反护栏: 上面那句「不构建」的理由必须是**未使用**, 而不是「这个成员被忽略了」。
    /// 同一份源只多一句调用, 那个体就必须被构建 —— 并且对它这组实参的不合法处**如实
    /// 硬错**并点名对象类型与成员名 (修复前整个 TU 无论用不用都撞在这一句上)。
    #[test]
    fn d303_calling_the_member_instantiates_its_body_and_reports_honestly() {
        let e = native_hir_of_src(&format!("{}\nint use_it(poly<2, cell> &p) {{ return p.never_called(); }}\n", D303_SRC))
            .expect_err("被调用的成员体必须实例化; 它对这组实参不合法, 就该报错");
        assert!(
            e.contains("to_uhwi"),
            "诊断必须点名那个够不着的成员, 实得: {e}"
        );
    }

    /// 虚成员是「即使没人调用也必须构建」的那一类: vtable 槽需要它的定义
    /// ([class.virtual] 的 key function 规则), 而槽位是布局层记账, 不经 `add_expr`
    /// 这个登记漏斗。实测 g++ 对同一份源同样发射 `W poly_v<int>::tag() const`
    /// (`/tmp/d303/p6.cpp`), 所以这一支不是dcc 的额外负担, 而是同一条规则。
    #[test]
    fn d303_virtual_member_body_is_built_even_when_never_called() {
        let names = native_fn_names_of_src(
            "template<typename C> struct poly_v { C v; virtual int tag() const { return 4; } };\n\
             int make_one() { poly_v<int> x; x.v = 1; return x.v; }",
        )
        .expect("创建对象就要发 vtable, vtable 槽要虚成员的定义");
        assert!(
            names.iter().any(|n| n.contains("tag")),
            "本 TU 从不叫 `tag`, 它的体仍须构建, 实得: {names:?}"
        );
    }

    /// 构造/析构同属「隐式使用, HIR 里只有 ClassId 没有符号引用」的一类: 只创建对象、
    /// 从不调用任何成员, 用户写的 ctor/dtor 体也必须构建 (否则 `live` 观察点就是静默
    /// 错值)。与交叉夹具 `member_body_instantiated_only_when_used.cpp` 的
    /// `live=1 / live_after=0` 同一判据, 这里在符号层再钉一遍。
    #[test]
    fn d303_ctor_and_dtor_bodies_of_an_instance_are_always_built() {
        let names = native_fn_names_of_src(
            "struct cell { int v; cell() : v(0) {} ~cell() {} };\n\
             int live_count;\n\
             template <typename C> class guarded { public: C v; guarded() { ++live_count; } ~guarded() { --live_count; } int never() const { return this->v.to_uhwi(); } };\n\
             int make() { guarded<cell> g; return live_count; }",
        )
        .expect("实例的 ctor/dtor 体须一律构建");
        assert!(
            names.iter().any(|n| n.contains("guarded") && n.contains("ctor")),
            "用户写的实例构造体必须发射, 实得: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.contains("guarded") && n.contains("dtor")),
            "用户写的实例析构体必须发射, 实得: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.contains("never")),
            "同类的未使用成员体仍不该被碰, 实得: {names:?}"
        );
    }

    /// D307 [temp.local]/1 + [temp.inst]/8: **类实例的成员体**里请求到的另一枚类实例,
    /// 若它的模板实参正是包围类自己的嵌套实体, 它必须落在包围类**之后**。
    ///
    /// 复现 `/tmp/d307/d307a.cpp` (即 `/tmp/d305/w3.cpp` 加一个 `main`)。判据不是
    /// 「编得过」而是**终序**: 成员体的构建排在全部顶层声明之后 ([temp.inst]/8 +
    /// D303 的 drain), 所以这条请求没有「必须在前」的自由度; 而 `holder<Inner>` 的
    /// 定义要求 `Inner` 完整, `Inner` 又是 `box<int>` 的嵌套类 —— 把 holder 排前面
    /// 就撞 `invalid use of incomplete type '__dcc_template_box_int_Inner'`。
    #[test]
    fn d307_instance_class_requested_from_a_member_body_lands_after_its_owner() {
        const SRC: &str = "template<typename T> struct holder { T x; };\n\
             template<typename T> struct box { struct Inner { int v; }; int f(); };\n\
             template<typename T> int box<T>::f() { holder<Inner> h; h.x.v = 5; return h.x.v; }\n\
             int use(box<int>& b) { return b.f(); }\n";
        let labels = d288_emitted_top_level_labels_of_src(SRC)
            .expect("D307: 成员体里以包围类嵌套类为实参的请求要能降低");
        let owner = labels
            .iter()
            .position(|l| l == "struct:__dcc_template_box_int")
            .expect("包围类必须在终序里");
        let requested = labels
            .iter()
            .position(|l| l.starts_with("struct:__dcc_template_holder_"))
            .expect("holder 实例必须真的发射");
        assert!(
            requested > owner,
            "体里请求的 holder 必须排在包围类**之后** (实参是它的嵌套类), 终序: {labels:?}"
        );
    }

    /// 反护栏 (爆炸半径界定): 后移只属于**体**。同一枚包围类, 它的**字段类型**是布局
    /// 使用点 (`top<int>` 的 `mid<T> m`), 被请求者必须照旧留在包围类**之前**,
    /// 否则 `sizeof` 无从算起。这一条钉住「`from_body` 按项归零」这一步 ——
    /// 队列项自己的 `point.from_body` 说的是「谁第一次要求了这枚实例」, 不是这一项
    /// 的使用点性质; 忘了归零就会把字段类型也拉到它自己之后。
    #[test]
    fn d307_class_layout_use_point_still_lands_before_its_consumer() {
        const SRC: &str = "template<typename T> struct leaf { T v; };\n\
             template<typename T> struct mid { leaf<T> a; int n; };\n\
             template<typename T> struct top { mid<T> m; };\n\
             int make() { top<int> t; t.m.a.v = 7; t.m.n = 3; return t.m.a.v + t.m.n; }\n";
        let labels = d288_emitted_top_level_labels_of_src(SRC)
            .expect("D307: 字段类型的布局请求照旧要能降低");
        let mid = labels
            .iter()
            .position(|l| l == "struct:__dcc_template_mid_int")
            .expect("mid 实例必须真的发射");
        let consumer = labels
            .iter()
            .position(|l| l == "struct:__dcc_template_top_int")
            .expect("top 实例必须真的发射");
        assert!(
            mid < consumer,
            "字段 `mid<T> m` 是布局使用点 ⇒ mid 必须在 top**之前**, 终序: {labels:?}"
        );
    }

    /// 反护栏 (另一半方向): **函数**模板实例的体在第 2 遍就地构建, 它体里用到的类
    /// 必须先完整 (D246 那条边)。这条与上一条合起来把 `from_body` 的反向作用域
    /// 夹在「类实例的成员体」这一格里, 不多不少。
    #[test]
    fn d307_function_instance_body_still_completes_through_classes_before_it() {
        const SRC: &str = "template<typename T> struct payload { T* self; int twice() const { return self->tag * 2; } };\n\
             struct host { int tag; };\n\
             template<typename T> int drive(T* p) { payload<T> q; q.self = p; return q.twice(); }\n\
             int make(host* h) { return drive(h); }\n";
        let labels = d288_emitted_top_level_labels_of_src(SRC)
            .expect("D307: 函数模板实例体里的类请求照旧要能降低");
        let payload = labels
            .iter()
            .position(|l| l.starts_with("struct:__dcc_template_payload_"))
            .expect("payload 实例必须真的发射");
        let caller = labels
            .iter()
            .position(|l| l.starts_with("fn:__dcc_tplfn_") && l.contains("drive"))
            .expect("drive 的单态化实体必须真的发射");
        assert!(
            payload < caller,
            "函数实例的体就地构建 ⇒ 它用到的类必须在它**之前**, 终序: {labels:?}"
        );
    }

    /// D308 [local.classes] + [temp.local]/1: 一枚**类实例**的成员体里那个「布局依赖
    /// 形参」的块作用域类, 按本实例的实参重造成包围类自己的嵌套实体 —— 而且每一枚
    /// 实例各有其一。
    ///
    /// 断的是**实体名**而不是「编得过」: 把 `U` 登记成一枚 TU 级 `struct:U` 也让编译
    /// 通过, 但那是让 `holderT<char>` 与 `holderT<big>` 共用同一份布局 = 静默错值
    /// (本站红线)。反护栏同时钉住那个短名不许出现。
    /// 修复前的形状: sema 在语句构建处硬错
    /// `a block-scope definition (class 'U') reached statement building (使用点: probe)`
    /// —— 实测 13 只 generator TU 的榜首 (`gcc/vec.h:1387`)。
    #[test]
    fn d308_block_class_of_an_instance_is_recreated_per_instantiation() {
        const SRC: &str = "struct big { char b[7]; };\n\
             template<typename T> struct holderT { static int probe(); };\n\
             template<typename T> int holderT<T>::probe() { struct U { char data[sizeof (T)]; }; U u; u.data[0] = 1; return (int)sizeof (U) + u.data[0]; }\n\
             int drive() { return holderT<char>::probe() + holderT<big>::probe(); }\n";
        let labels = d288_emitted_top_level_labels_of_src(SRC)
            .expect("D308: 实例成员体里的依赖型块作用域类必须被重造并发射");
        for want in [
            "struct:__dcc_template_holderT_char_U",
            "struct:__dcc_template_holderT_big_U",
        ] {
            assert!(
                labels.iter().any(|l| l == want),
                "每枚实例要有**自己的**局部类实体 (名字来自 `nested_instance_name`), 缺 {want}, 终序: {labels:?}"
            );
        }
        assert!(
            !labels.iter().any(|l| l == "struct:U"),
            "局部类不许按源短名塌成一枚 TU 级实体 (两枚实例共用一份布局 = 静默错值), 终序: {labels:?}"
        );
    }
}
